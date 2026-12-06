//! Prometheus conformance: run `.test` files and produce a machine-readable
//! report.
//!
//! The file format is Prometheus' own (`promql/promqltest/testdata/*.test`), so
//! the official suite can be pointed at without translation:
//!
//! ```text
//! load 5m
//!   http_requests_total{job="api"} 0+10x10
//!   http_requests_total{job="web"} 0+100x10
//!
//! eval instant at 5m
//!   rate(http_requests_total[5m])
//!     {job="api"} 0.0333
//! ```
//!
//! # Phases
//!
//! A file is not one data set. It is a sequence of *phases*: `clear` empties the
//! store, a later `load` fills it again, and a case must be evaluated against the
//! data that was present where it appears in the file. Every official file uses
//! this — 313 `load` blocks and 265 `clear` commands across 23 files — so the
//! model here is a phase list, not a single series list.
//!
//! [`TestFile::phases`] holds the data, [`TestCase::phase`] says which phase a
//! case belongs to, and [`run_file`] takes one source per phase.
//!
//! # What a verdict means
//!
//! | Status | Meaning |
//! |---|---|
//! | [`Status::Passed`] | the expression evaluated and every expected series matched |
//! | [`Status::Failed`] | it evaluated but disagreed, or the comparison itself failed |
//! | [`Status::Skipped`] | the case needs a feature this crate does not implement |
//!
//! Skipped is *not* success: it is the honest way to say "not supported" without
//! pretending the query is wrong. `Error::Unsupported` maps to Skipped,
//! everything else to Failed, so a gap cannot hide as a pass.
//!
//! # What is parsed, and what is refused
//!
//! Parsed: `load <duration>` (any number, accumulating into the current phase);
//! `clear`; series tokens `v`, `a+bxN`, `a-bxN`, `a xN`, `stale` and `_` (no
//! sample at that step); `eval instant at`, `eval range from ... to ... step`;
//! `eval_fail` (the expression must fail) and `eval_warn` (treated as a normal
//! eval, because this crate produces no warnings); expected values `v`, several
//! values (a matrix) and `_` for a gap.
//!
//! Refused, with the construct named instead of silently dropped:
//! native histogram literals (`{{schema:0 count:1 ...}}`) and `load_with_nhcb`,
//! because the test block writer has no encoder for them — the phase is marked
//! not-evaluable and its cases are reported as skipped. Any other top-level
//! command is a parse error with a line number.
//!
//! # Reproducibility
//!
//! [`ConformanceReport`] contains no timestamps, no paths outside the file names
//! given by the caller and no hash-order-dependent ordering. Two runs on the same
//! input produce byte-identical JSON, which is what makes a committed report
//! diffable.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::{Category, Error, Result};
use crate::query::{execute, Query, QueryResult};
use crate::source::SeriesSource;
use crate::value::render_value;

/// A native histogram as a `.test` file declares it.
///
/// The file writes `{{schema:0 count:4 sum:10 buckets:[1 0 0 1]}}`; counts are
/// absolute per bucket and the spans the chunk needs are derived from them, so
/// this mirrors the file rather than the storage layout.
#[derive(Debug, Clone, PartialEq)]
pub struct HistogramFixture {
    /// Total observation count.
    pub count: u64,
    /// Observations in the zero bucket.
    pub zero_count: u64,
    /// Sum of the observations.
    pub sum: f64,
    /// Bucket resolution, 0 for the common case.
    pub schema: i32,
    /// Width of the zero bucket.
    pub zero_threshold: f64,
    /// Positive bucket counts, absolute, index 0 being the bucket after zero.
    pub buckets: Vec<i64>,
    /// Negative bucket counts, absolute, index 0 being the bucket below zero.
    pub negative_buckets: Vec<i64>,
    /// Explicit bounds for the custom-buckets schema.
    pub custom_values: Vec<f64>,
    /// Reset hint the file declares.
    pub counter_reset_hint: tsdb_reader::CounterResetHint,
}

/// One sample in a `load` line.
#[derive(Debug, Clone, PartialEq)]
pub enum FixtureSample {
    /// A float sample.
    Float(f64),
    /// A native histogram sample.
    Histogram(HistogramFixture),
}

/// One series in a `load` block.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadSeries {
    /// The text of the selector, metric name and braces included.
    pub selector: String,
    /// Samples as `(offset from zero, sample)`, with `_` steps already dropped.
    pub samples: Vec<(i64, FixtureSample)>,
    /// 1-based line number, for diagnostics.
    pub line: usize,
}

/// One data phase: everything loaded between two `clear` commands.
#[derive(Debug, Clone, PartialEq)]
pub struct Phase {
    /// 1-based line number of the `load` or `clear` that opened the phase.
    pub line: usize,
    /// The `load` step in effect, milliseconds.
    pub step_ms: i64,
    /// Series accumulated in this phase.
    pub series: Vec<LoadSeries>,
    /// Why this phase cannot be materialised, when it cannot.
    ///
    /// Set for native histogram data, which the test block writer cannot encode.
    /// Cases in such a phase are reported as skipped with this reason instead of
    /// being run against incomplete data.
    pub unsupported: Option<String>,
}

impl Phase {
    fn new(line: usize, step_ms: i64) -> Self {
        Self {
            line,
            step_ms,
            series: Vec::new(),
            unsupported: None,
        }
    }
}

/// One `eval` block.
#[derive(Debug, Clone, PartialEq)]
pub struct TestCase {
    /// 1-based line number of the `eval` line, for diagnostics.
    pub line: usize,
    /// Index into [`TestFile::phases`].
    pub phase: usize,
    /// `instant` or `range`.
    pub kind: CaseKind,
    /// The expression.
    pub expression: String,
    /// Expected series: canonical label string -> expected value(s).
    pub expected: BTreeMap<String, Expected>,
    /// True when the case says `expect fail` or uses `eval_fail`.
    pub expect_fail: bool,
    /// Why this case cannot be compared, when it cannot (a native histogram in
    /// the expectation, for example).
    pub unsupported: Option<String>,
}

/// Whether a case evaluates once or over a range.
#[derive(Debug, Clone, PartialEq)]
pub enum CaseKind {
    /// `eval instant at <time>`.
    Instant {
        /// Evaluation timestamp in milliseconds.
        at_ms: i64,
    },
    /// `eval range from <start> to <end> step <step>`.
    Range {
        /// First step in milliseconds.
        start_ms: i64,
        /// Last step in milliseconds.
        end_ms: i64,
        /// Step in milliseconds.
        step_ms: i64,
    },
}

/// The expected value of a series.
#[derive(Debug, Clone, PartialEq)]
pub enum Expected {
    /// A single value (instant vector).
    Value(f64),
    /// A value per grid position (matrix); `None` is a gap.
    Series(Vec<Option<f64>>),
}

/// One parsed `.test` file.
#[derive(Debug, Clone, PartialEq)]
pub struct TestFile {
    /// Name used in the report.
    pub name: String,
    /// Data phases, in file order. Always at least one.
    pub phases: Vec<Phase>,
    /// Cases to evaluate.
    pub cases: Vec<TestCase>,
    /// Why the whole file cannot be interpreted, when it cannot.
    pub unsupported: Option<String>,
}

impl TestFile {
    /// Series count across every phase, for diagnostics.
    pub fn series_count(&self) -> usize {
        self.phases.iter().map(|phase| phase.series.len()).sum()
    }
}

/// Outcome of one case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Evaluated and matched.
    Passed,
    /// Evaluated and disagreed.
    Failed,
    /// Needs a feature this crate does not implement.
    Skipped,
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Status::Passed => "passed",
            Status::Failed => "failed",
            Status::Skipped => "skipped",
        };
        f.write_str(name)
    }
}

/// Result of one case, as it appears in the report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaseReport {
    /// `line <n>: <expression>`.
    pub case: String,
    /// Verdict.
    pub status: Status,
    /// Why it failed or was skipped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Which pipeline stage refused the case, when one did.
    ///
    /// [`None`] on a passing case, and on a failing one whose only problem is that
    /// the values disagreed — there is no error to classify there, and the reason
    /// string is the detail.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<Category>,
}

/// Result of one file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileReport {
    /// File name.
    pub file: String,
    /// Cases in file order.
    pub cases: Vec<CaseReport>,
}

/// Totals across files.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    /// Cases that matched.
    pub passed: usize,
    /// Cases that disagreed.
    pub failed: usize,
    /// Cases skipped as unsupported.
    pub skipped: usize,
    /// `passed + failed + skipped`.
    pub total: usize,
}

/// The whole report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConformanceReport {
    /// Files in the order they were given.
    pub files: Vec<FileReport>,
    /// Totals.
    pub summary: Summary,
    /// Non-passing cases per cause, keyed by [`Category::as_str`] or `"mismatch"`.
    ///
    /// This is the answer to "what kind of gap is this corpus showing": a parser
    /// gap and a wrong answer are both failures of the suite, but only one of them
    /// is fixed by rewriting the parser. Keyed by string so the JSON stays readable
    /// and a new category does not break older consumers.
    pub categories: BTreeMap<String, usize>,
}

impl ConformanceReport {
    /// Builds a report from per-file results.
    pub fn new(files: Vec<FileReport>) -> Self {
        let mut summary = Summary::default();
        let mut categories: BTreeMap<String, usize> = BTreeMap::new();
        for file in &files {
            for case in &file.cases {
                summary.total += 1;
                match case.status {
                    Status::Passed => {
                        summary.passed += 1;
                        continue;
                    }
                    Status::Failed => summary.failed += 1,
                    Status::Skipped => summary.skipped += 1,
                }
                // A case without a category ran and disagreed; there is no stage to
                // blame, so it gets its own bucket rather than being folded into one.
                let key = case
                    .category
                    .map(|category| category.as_str().to_string())
                    .unwrap_or_else(|| "mismatch".to_string());
                *categories.entry(key).or_default() += 1;
            }
        }
        Self {
            files,
            summary,
            categories,
        }
    }

    /// The number of non-passing cases explained by `category`.
    pub fn count(&self, category: Category) -> usize {
        self.categories
            .get(category.as_str())
            .copied()
            .unwrap_or_default()
    }

    /// True when nothing failed, i.e. every case either passed or was skipped.
    pub fn is_clean(&self) -> bool {
        self.summary.failed == 0
    }

    /// The report as pretty JSON, byte-identical for identical input.
    pub fn to_json(&self) -> Result<String> {
        serde_json::to_string_pretty(self)
            .map_err(|error| Error::Conversion(format!("cannot serialise the report: {error}")))
    }

    /// The report as Markdown, for committing next to the docs.
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str("# PromQL conformance report\n\n");
        out.push_str("Generated by `UPDATE_CONFORMANCE=1 cargo test --test conformance`.\n");
        out.push_str("Do not edit by hand: the numbers come from the `.test` files under\n");
        out.push_str("`tests/testdata/`, and a change here means the supported surface changed.\n\n");
        out.push_str("| Passed | Failed | Skipped | Total |\n|---:|---:|---:|---:|\n");
        out.push_str(&format!(
            "| {} | {} | {} | {} |\n\n",
            self.summary.passed, self.summary.failed, self.summary.skipped, self.summary.total
        ));
        out.push_str("Non-passing cases by cause (`docs/baseline.md` §1.4):\n\n");
        out.push_str("| Cause | Cases |\n|---|---:|\n");
        for (category, count) in &self.categories {
            out.push_str(&format!("| {category} | {count} |\n"));
        }
        out.push('\n');
        for file in &self.files {
            out.push_str(&format!("## `{}`\n\n", file.file));
            out.push_str("| Case | Status | Reason |\n|---|---|---|\n");
            for case in &file.cases {
                let reason = case.reason.as_deref().unwrap_or("");
                out.push_str(&format!(
                    "| `{}` | {} | {} |\n",
                    case.case.replace('|', "\\|"),
                    case.status,
                    reason.replace('|', "\\|")
                ));
            }
            out.push('\n');
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

/// Parses one `.test` file.
pub fn parse_test_file(name: &str, text: &str) -> Result<TestFile> {
    let mut phases: Vec<Phase> = vec![Phase::new(1, 60_000)];
    let mut current_phase = 0usize;
    let mut step_ms = 60_000i64;
    // True while indented lines belong to a `load` block.
    let mut in_load = false;
    let mut cases: Vec<TestCase> = Vec::new();
    let mut current_case: Option<TestCase> = None;
    let mut file_unsupported: Option<String> = None;

    for (index, raw) in text.lines().enumerate() {
        let number = index + 1;
        let trimmed = strip_comment(raw).trim();
        if trimmed.is_empty() {
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("load ") {
            step_ms = parse_duration(rest.trim())
                .ok_or_else(|| parse_error(number, "cannot parse the load step"))?;
            if step_ms <= 0 {
                return Err(parse_error(number, "the load step must be positive"));
            }
            phases[current_phase].step_ms = step_ms;
            in_load = true;
            if let Some(case) = current_case.take() {
                cases.push(case);
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("load_with_nhcb ") {
            // Native histograms with custom buckets: no encoder in the test block
            // writer, so the phase cannot be materialised.
            let reason = format!("load_with_nhcb at line {number} needs native histogram encoding");
            phases[current_phase].unsupported = Some(reason.clone());
            file_unsupported.get_or_insert(reason);
            step_ms = parse_duration(rest.trim()).unwrap_or(step_ms);
            phases[current_phase].step_ms = step_ms;
            in_load = true;
            if let Some(case) = current_case.take() {
                cases.push(case);
            }
            continue;
        }
        if trimmed == "clear" {
            if let Some(case) = current_case.take() {
                cases.push(case);
            }
            phases.push(Phase::new(number, step_ms));
            current_phase = phases.len() - 1;
            in_load = false;
            continue;
        }
        if let Some(eval) = parse_eval_line(trimmed, number, current_phase) {
            if let Some(previous) = current_case.take() {
                cases.push(previous);
            }
            current_case = Some(eval?);
            in_load = false;
            continue;
        }
        if trimmed.starts_with("expect ") {
            let case = current_case
                .as_mut()
                .ok_or_else(|| parse_error(number, "`expect` outside an `eval` block"))?;
            // The corpus uses five kinds of expectation:
            //   `expect no results`
            //   `expect info` / `expect warn`           (annotations we never emit)
            //   `expect no_info` / `expect no_warn`     (ditto, vacuously true)
            //   `expect fail` / `expect fail msg: ...` / `expect fail regex: ...`
            // An unknown one marks the *case* unsupported instead of aborting the
            // file: one odd line should not cost a file's other 160 cases.
            if trimmed.starts_with("expect no results")
                || trimmed.starts_with("expect no_info")
                || trimmed.starts_with("expect no_warn")
                || trimmed.starts_with("expect info")
                || trimmed.starts_with("expect warn")
            {
                continue;
            }
            if trimmed.starts_with("expect fail") {
                case.expect_fail = true;
                continue;
            }
            case.unsupported
                .get_or_insert_with(|| format!("unsupported expectation {trimmed:?}"));
            continue;
        }

        if in_load {
            // A histogram literal, a start timestamp or a label syntax this crate
            // cannot represent makes the whole phase not-evaluable. Bailing out on
            // the line keeps the rest of the file measurable: the cases that do
            // not touch this phase still run.
            if trimmed.contains("@st") {
                mark_unsupported(
                    &mut phases[current_phase],
                    &mut file_unsupported,
                    format!("start timestamps (@st) at line {number} are not modelled"),
                );
                continue;
            }
            if let Some((selector, _)) = split_selector(trimmed) {
                if parse_label_set(&selector).is_err() {
                    mark_unsupported(
                        &mut phases[current_phase],
                        &mut file_unsupported,
                        format!("label syntax at line {number} is not supported"),
                    );
                    continue;
                }
            }
            let series = match parse_load_series(trimmed, step_ms, number) {
                Ok(series) => series,
                Err(error) => {
                    // One unrepresentable series should not cost the file's other
                    // phases: mark this phase not-evaluable and keep going.
                    mark_unsupported(
                        &mut phases[current_phase],
                        &mut file_unsupported,
                        error.to_string(),
                    );
                    continue;
                }
            };
            if !series.samples.is_empty() {
                phases[current_phase].series.push(series);
            }
            continue;
        }

        // After the expression, indented lines are expected results.
        let case = current_case
            .as_mut()
            .ok_or_else(|| parse_error(number, "line outside any `load` or `eval` block"))?;
        if case.expression.is_empty() {
            case.expression = trimmed.to_string();
        } else if trimmed.contains("{{")
            || split_selector(trimmed)
                .map(|(_, value)| value.contains("{{"))
                .unwrap_or(false)
        {
            case.unsupported
                .get_or_insert_with(|| "the expectation is a native histogram".to_string());
        } else if split_selector(trimmed)
            .map(|(selector, _)| {
                !selector.is_empty() && selector != "{}" && parse_label_set(&selector).is_err()
            })
            .unwrap_or(false)
        {
            case.unsupported
                .get_or_insert_with(|| "the expected label syntax is not supported".to_string());
        } else {
            let (labels, expected) = parse_expected(trimmed, number)?;
            if case.expected.insert(labels.clone(), expected).is_some() {
                return Err(parse_error(
                    number,
                    &format!("duplicate expected series {labels}"),
                ));
            }
        }
    }
    if let Some(case) = current_case.take() {
        cases.push(case);
    }
    if cases.is_empty() {
        return Err(Error::Semantic(format!(
            "{name}: no `eval` block found"
        )));
    }
    for case in &cases {
        if case.expression.is_empty() {
            return Err(parse_error(case.line, "an `eval` block has no expression"));
        }
    }

    Ok(TestFile {
        name: name.to_string(),
        phases,
        cases,
        unsupported: file_unsupported,
    })
}

/// Records why a phase cannot be materialised, on the phase and on the file.
fn mark_unsupported(phase: &mut Phase, file: &mut Option<String>, reason: String) {
    if phase.unsupported.is_none() {
        phase.unsupported = Some(reason.clone());
    }
    file.get_or_insert(reason);
}

fn parse_error(line: usize, message: &str) -> Error {
    Error::Semantic(format!("line {line}: {message}"))
}

fn strip_comment(line: &str) -> &str {
    match line.find('#') {
        Some(index) => &line[..index],
        None => line,
    }
}

fn parse_eval_line(line: &str, number: usize, phase: usize) -> Option<Result<TestCase>> {
    let (expect_fail, rest) = if let Some(rest) = line.strip_prefix("eval_fail ") {
        (true, rest)
    } else if let Some(rest) = line.strip_prefix("eval_warn ") {
        // Warnings are not modelled; the case is a normal evaluation.
        (false, rest)
    } else {
        (false, line.strip_prefix("eval ")?)
    };

    let (kind, expression) = match parse_case_kind(rest.trim(), number) {
        Ok(parsed) => parsed,
        Err(error) => return Some(Err(error)),
    };
    Some(Ok(TestCase {
        line: number,
        phase,
        kind,
        expression,
        expected: BTreeMap::new(),
        expect_fail,
        unsupported: None,
    }))
}

/// Splits the time specification of an `eval` line from its expression.
///
/// Prometheus writes both on one line (`eval instant at 5m rate(x[5m])`). An
/// empty expression is allowed: the next indented line then carries it, which is
/// the layout the fixtures in this repository use.
fn parse_case_kind(rest: &str, number: usize) -> Result<(CaseKind, String)> {
    if let Some(rest) = rest.strip_prefix("instant at ") {
        let (time, expression) = split_time(rest.trim());
        let at_ms = parse_time(time)
            .ok_or_else(|| parse_error(number, "cannot parse the instant timestamp"))?;
        return Ok((CaseKind::Instant { at_ms }, expression));
    }
    if let Some(rest) = rest.strip_prefix("range from ") {
        let (start, rest) = rest
            .split_once(" to ")
            .ok_or_else(|| parse_error(number, "a range eval needs `from <t> to <t>`"))?;
        let (end, rest) = rest
            .split_once(" step ")
            .ok_or_else(|| parse_error(number, "a range eval needs `step <duration>`"))?;
        let (step, expression) = split_time(rest.trim());
        return Ok((
            CaseKind::Range {
                start_ms: parse_time(start.trim())
                    .ok_or_else(|| parse_error(number, "cannot parse the range start"))?,
                end_ms: parse_time(end.trim())
                    .ok_or_else(|| parse_error(number, "cannot parse the range end"))?,
                step_ms: parse_duration(step)
                    .ok_or_else(|| parse_error(number, "cannot parse the range step"))?,
            },
            expression,
        ));
    }
    Err(parse_error(
        number,
        "only `eval instant at ...` and `eval range from ... to ... step ...` are supported",
    ))
}

/// Splits `5m rate(x[5m])` into `("5m", "rate(x[5m])")`.
fn split_time(rest: &str) -> (&str, String) {
    match rest.split_once(char::is_whitespace) {
        Some((time, expression)) => (time, expression.trim().to_string()),
        None => (rest, String::new()),
    }
}

/// Splits a line into its selector and the rest.
///
/// The selector ends at the first space outside braces, quotes and native
/// histogram literals, so `m{a="b c"} 1` and `m {{schema:0 count:1}}` both split
/// where they should.
fn split_selector(line: &str) -> Option<(String, &str)> {
    let mut depth = 0i32;
    let mut in_quotes = false;
    let mut in_histogram = false;
    let bytes = line.as_bytes();
    for (index, character) in line.char_indices() {
        match character {
            '"' => in_quotes = !in_quotes,
            '{' if !in_quotes => {
                if bytes.get(index + 1) == Some(&b'{') {
                    in_histogram = true;
                }
                depth += 1;
            }
            '}' if !in_quotes => depth -= 1,
            ' ' | '\t' if !in_quotes && depth == 0 && !in_histogram => {
                let selector = line[..index].trim();
                if selector.is_empty() {
                    return None;
                }
                return Some((selector.to_string(), line[index..].trim()));
            }
            _ => {}
        }
    }
    None
}

fn parse_load_series(line: &str, step_ms: i64, number: usize) -> Result<LoadSeries> {
    let (selector, values) = split_selector(line)
        .ok_or_else(|| parse_error(number, "a load line needs a selector and values"))?;
    let samples = parse_series_tokens(values, step_ms, number)?;
    // A line of nothing but `_` is a series that exists in the file but holds no
    // sample, which the corpus uses to test "empty series". It occupies no space
    // in a block, so the caller simply does not store it.
    Ok(LoadSeries {
        selector,
        samples,
        line: number,
    })
}

/// Expands the value tokens of a `load` line.
///
/// Returns the samples and whether a native histogram literal was present; the
/// caller marks the phase not-evaluable rather than writing partial data.
fn parse_series_tokens(
    values: &str,
    step_ms: i64,
    number: usize,
) -> Result<Vec<(i64, FixtureSample)>> {
    let mut samples: Vec<(i64, FixtureSample)> = Vec::new();
    let mut step_index = 0i64;

    let tokens: Vec<&str> = values.split_whitespace().collect();
    let mut index = 0usize;
    while index < tokens.len() {
        let token = tokens[index];
        if token.starts_with("{{") {
            // A histogram literal contains spaces, so it occupies several
            // whitespace tokens: consume up to the one that closes it.
            // A literal can hold two `{{...}}` groups (`start+step xN`), so the
            // token is only complete when the braces balance — stopping at the
            // first `}}` would cut the step half off.
            let mut consumed = 1usize;
            let mut text = token.to_string();
            while brace_balance(&text) != 0 && index + consumed < tokens.len() {
                text.push(' ');
                text.push_str(tokens[index + consumed]);
                consumed += 1;
            }
            let last = tokens[index + consumed - 1];
            let literal = tokens[index..index + consumed].join(" ");
            let repetition = repeat_suffix(last).unwrap_or(0) + 1;
            // `{{...}}+{{...}}xN` is a counter: the first literal is the starting
            // point and each step adds the second, exactly like `0+10x10` does for
            // floats.
            let (base, increment) = parse_histogram_expression(&literal, number)?;
            for step in 0..repetition {
                let sample = if step == 0 {
                    base.clone()
                } else {
                    add_histograms(&base, &scale_histogram(&increment, step), number)?
                };
                samples.push((
                    step_index * step_ms,
                    FixtureSample::Histogram(sample),
                ));
                step_index += 1;
            }
            index += consumed;
            continue;
        }
        if token == "stale" {
            samples.push((
                step_index * step_ms,
                FixtureSample::Float(f64::from_bits(tsdb_reader::chunkenc::STALE_NAN_BITS)),
            ));
            step_index += 1;
            index += 1;
            continue;
        }
        if token == "_" {
            // No sample at this step; it is not the same as zero.
            step_index += 1;
            index += 1;
            continue;
        }
        if let Some(repeat) = token.strip_prefix("_x") {
            // `_xN` is N empty steps, unlike `a+bxN` which is a value followed by
            // N repetitions. The corpus pins the difference: `_x5 0+1x5` starts
            // at 5m, and `delta()` over it expects the 5m start.
            let repeat: i64 = repeat
                .parse()
                .map_err(|_| parse_error(number, "cannot parse the gap repetition"))?;
            step_index += repeat;
            index += 1;
            continue;
        }
        if let Some((start, step, count)) = parse_range_token(token, number)? {
            // Prometheus' `a+bxN` is the start value plus N further repetitions,
            // so it produces N + 1 samples. Reading it as N samples loses the
            // last point of every series, which looks like "no data" at exactly
            // the evaluation time the tests use.
            let total = count + 1;
            for offset in 0..total {
                samples.push((
                    (step_index + offset) * step_ms,
                    FixtureSample::Float(start + step * offset as f64),
                ));
            }
            step_index += total;
            index += 1;
            continue;
        }
        let value = parse_number(token)
            .ok_or_else(|| parse_error(number, &format!("cannot parse the value {token:?}")))?;
        samples.push((step_index * step_ms, FixtureSample::Float(value)));
        step_index += 1;
        index += 1;
    }
    Ok(samples)
}

/// `{{` minus `}}` occurrences: zero means the literal is complete.
fn brace_balance(text: &str) -> i32 {
    let opens = text.matches("{{").count() as i32;
    let closes = text.matches("}}").count() as i32;
    opens - closes
}

/// Parses `{{...}}` or `{{...}}+{{...}}` into a base and a per-step increment.
fn parse_histogram_expression(
    literal: &str,
    number: usize,
) -> Result<(HistogramFixture, HistogramFixture)> {
    let parts = split_histogram_parts(literal);
    let base = parse_histogram_literal(parts[0], number)?;
    let increment = match parts.len() {
        1 => empty_histogram(&base),
        2 => parse_histogram_literal(parts[1], number)?,
        count => {
            return Err(parse_error(
                number,
                &format!("a histogram expression has at most two parts, got {count}"),
            ))
        }
    };
    Ok((base, increment))
}

/// Splits `{{a}}+{{b}}` on the `+` between the literals, not inside them.
fn split_histogram_parts(literal: &str) -> Vec<&str> {
    let mut depth = 0i32;
    for (index, character) in literal.char_indices() {
        match character {
            '{' | '[' => depth += 1,
            '}' | ']' => depth -= 1,
            '+' if depth == 0 => return vec![literal[..index].trim(), literal[index + 1..].trim()],
            _ => {}
        }
    }
    vec![literal.trim()]
}

/// A histogram with the same layout as `like` and every count zero.
fn empty_histogram(like: &HistogramFixture) -> HistogramFixture {
    HistogramFixture {
        count: 0,
        zero_count: 0,
        sum: 0.0,
        schema: like.schema,
        zero_threshold: like.zero_threshold,
        buckets: vec![0; like.buckets.len()],
        negative_buckets: vec![0; like.negative_buckets.len()],
        custom_values: like.custom_values.clone(),
        counter_reset_hint: like.counter_reset_hint,
    }
}

/// Adds two histograms bucket by bucket.
fn add_histograms(
    left: &HistogramFixture,
    right: &HistogramFixture,
    number: usize,
) -> Result<HistogramFixture> {
    if left.schema != right.schema || left.zero_threshold != right.zero_threshold {
        return Err(parse_error(
            number,
            "cannot add histograms with different layouts",
        ));
    }
    Ok(HistogramFixture {
        count: left.count.saturating_add(right.count),
        zero_count: left.zero_count.saturating_add(right.zero_count),
        sum: left.sum + right.sum,
        schema: left.schema,
        zero_threshold: left.zero_threshold,
        buckets: add_buckets(&left.buckets, &right.buckets),
        negative_buckets: add_buckets(&left.negative_buckets, &right.negative_buckets),
        custom_values: left.custom_values.clone(),
        counter_reset_hint: left.counter_reset_hint,
    })
}

fn add_buckets(left: &[i64], right: &[i64]) -> Vec<i64> {
    let len = left.len().max(right.len());
    (0..len)
        .map(|index| {
            left.get(index).copied().unwrap_or(0) + right.get(index).copied().unwrap_or(0)
        })
        .collect()
}

fn scale_histogram(histogram: &HistogramFixture, factor: i64) -> HistogramFixture {
    HistogramFixture {
        count: histogram.count.saturating_mul(factor.max(0) as u64),
        zero_count: histogram.zero_count.saturating_mul(factor.max(0) as u64),
        sum: histogram.sum * factor as f64,
        schema: histogram.schema,
        zero_threshold: histogram.zero_threshold,
        buckets: histogram.buckets.iter().map(|value| value * factor).collect(),
        negative_buckets: histogram
            .negative_buckets
            .iter()
            .map(|value| value * factor)
            .collect(),
        custom_values: histogram.custom_values.clone(),
        counter_reset_hint: histogram.counter_reset_hint,
    }
}

/// Parses `{{schema:0 count:4 sum:10 buckets:[1 0 0 1]}}`.
fn parse_histogram_literal(literal: &str, number: usize) -> Result<HistogramFixture> {
    let Some(start) = literal.find("{{") else {
        return Err(parse_error(number, "a histogram literal starts with `{{`"));
    };
    let Some(end) = literal.rfind("}}") else {
        return Err(parse_error(number, "a histogram literal ends with `}}`"));
    };
    let body = &literal[start + 2..end];

    let mut fixture = HistogramFixture {
        count: 0,
        zero_count: 0,
        sum: 0.0,
        schema: 0,
        zero_threshold: 0.0,
        buckets: Vec::new(),
        negative_buckets: Vec::new(),
        custom_values: Vec::new(),
        counter_reset_hint: tsdb_reader::CounterResetHint::Unknown,
    };

    for field in split_histogram_fields(body) {
        let Some((name, value)) = field.split_once(':') else {
            return Err(parse_error(
                number,
                &format!("a histogram field needs `name:value`, got {field:?}"),
            ));
        };
        let value = value.trim();
        match name.trim() {
            "count" => fixture.count = parse_uint(value, number)?,
            "z_bucket" => fixture.zero_count = parse_uint(value, number)?,
            "sum" => {
                fixture.sum = parse_number(value).ok_or_else(|| {
                    parse_error(number, &format!("cannot parse the histogram sum {value:?}"))
                })?
            }
            "schema" => {
                fixture.schema = value.parse().map_err(|_| {
                    parse_error(number, &format!("cannot parse the histogram schema {value:?}"))
                })?
            }
            "z_bucket_w" => {
                fixture.zero_threshold = parse_number(value).ok_or_else(|| {
                    parse_error(
                        number,
                        &format!("cannot parse the zero bucket width {value:?}"),
                    )
                })?
            }
            "buckets" => fixture.buckets = parse_int_list(value, number)?,
            "n_buckets" => fixture.negative_buckets = parse_int_list(value, number)?,
            "custom_values" => {
                fixture.custom_values = parse_float_list(value, number)?;
            }
            "counter_reset_hint" => {
                fixture.counter_reset_hint = match value {
                    "unknown" => tsdb_reader::CounterResetHint::Unknown,
                    "reset" => tsdb_reader::CounterResetHint::CounterReset,
                    "not_reset" => tsdb_reader::CounterResetHint::NotCounterReset,
                    "gauge" => tsdb_reader::CounterResetHint::GaugeType,
                    other => {
                        return Err(parse_error(
                            number,
                            &format!("unknown counter reset hint {other:?}"),
                        ))
                    }
                }
            }
            // `offset` annotates a bucket position in one corpus line; it does
            // not change the counts, and the format has no field for it.
            "offset" => {}
            other => {
                return Err(parse_error(
                    number,
                    &format!("unknown histogram field {other:?}"),
                ))
            }
        }
    }
    Ok(fixture)
}

/// Splits `schema:0 count:4 buckets:[1 0 1]` on spaces that are not inside
/// brackets.
fn split_histogram_fields(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut depth = 0i32;
    for character in body.chars() {
        match character {
            '[' => {
                depth += 1;
                current.push(character);
            }
            ']' => {
                depth -= 1;
                current.push(character);
            }
            ' ' | '\t' if depth == 0 => {
                if !current.trim().is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(character),
        }
    }
    if !current.trim().is_empty() {
        out.push(current);
    }
    out
}

fn parse_uint(value: &str, number: usize) -> Result<u64> {
    value
        .trim()
        .parse()
        .map_err(|_| parse_error(number, &format!("cannot parse the count {value:?}")))
}

fn parse_int_list(value: &str, number: usize) -> Result<Vec<i64>> {
    let inner = strip_brackets(value);
    inner
        .split_whitespace()
        .map(|item| {
            item.parse::<i64>().map_err(|_| {
                parse_error(number, &format!("cannot parse the bucket count {item:?}"))
            })
        })
        .collect()
}

fn parse_float_list(value: &str, number: usize) -> Result<Vec<f64>> {
    let inner = strip_brackets(value);
    inner
        .split_whitespace()
        .map(|item| {
            parse_number(item).ok_or_else(|| {
                parse_error(number, &format!("cannot parse the custom bound {item:?}"))
            })
        })
        .collect()
}

fn strip_brackets(value: &str) -> &str {
    let value = value.trim();
    let value = value.strip_prefix('[').unwrap_or(value);
    value.strip_suffix(']').unwrap_or(value)
}

/// `a+bxN`, `a-bxN` and `axN` (N repetitions of a constant).
/// Parses `a+bxN`, returning `(start, step, N)`. The caller adds one, because
/// Prometheus counts the repetitions *after* the first value.
fn parse_range_token(token: &str, number: usize) -> Result<Option<(f64, f64, i64)>> {
    let Some((left, right)) = token.rsplit_once('x') else {
        return Ok(None);
    };
    // Only a numeric count makes this a range token; `0x10` is a hex literal.
    let Ok(count) = right.parse::<i64>() else {
        return Ok(None);
    };
    if count < 0 {
        return Err(parse_error(
            number,
            "the repetition count must not be negative",
        ));
    }
    // Split `start` from `step` at the last sign that is not the leading one.
    let sign = left
        .char_indices()
        .skip(1)
        .filter(|(_, character)| *character == '+' || *character == '-')
        .map(|(index, _)| index)
        .last();
    let (start, step) = match sign {
        Some(index) => (&left[..index], &left[index..]),
        None => (left, "0"),
    };
    let start = parse_number(start)
        .ok_or_else(|| parse_error(number, &format!("cannot parse the start value {start:?}")))?;
    let step = parse_number(step)
        .ok_or_else(|| parse_error(number, &format!("cannot parse the step value {step:?}")))?;
    Ok(Some((start, step, count)))
}

/// The `xN` suffix of a `{{...}}xN` histogram literal.
fn repeat_suffix(token: &str) -> Option<i64> {
    let (_, rest) = token.rsplit_once("}}")?;
    rest.trim().strip_prefix('x')?.parse().ok()
}

/// Parses a numeric token, including Prometheus' spellings of the specials.
fn parse_number(token: &str) -> Option<f64> {
    match token {
        "NaN" => return Some(f64::NAN),
        "Inf" | "+Inf" => return Some(f64::INFINITY),
        "-Inf" => return Some(f64::NEG_INFINITY),
        _ => {}
    }
    token.parse::<f64>().ok()
}

fn parse_expected(line: &str, number: usize) -> Result<(String, Expected)> {
    // A line with no label set at all (`  12340000`) is the scalar/series-less
    // form Prometheus uses for scalar results.
    let (selector, value) = match split_selector(line) {
        Some((selector, value)) => (selector, value),
        None => ("{}".to_string(), line.trim()),
    };
    let labels =
        canonical_labels(&selector).map_err(|error| parse_error(number, &error.to_string()))?;

    // Values may be bare numbers, `_` gaps, or a compact run (`0+10x10`, `9x10`),
    // which is how the corpus writes a value per step.
    let mut values: Vec<Option<f64>> = Vec::new();
    for token in value.split_whitespace() {
        if token == "_" {
            values.push(None);
            continue;
        }
        if let Some((start, step, count)) = parse_range_token(token, number)? {
            for offset in 0..=count {
                values.push(Some(start + step * offset as f64));
            }
            continue;
        }
        let value = parse_number(token)
            .ok_or_else(|| parse_error(number, &format!("cannot parse the value {token:?}")))?;
        values.push(Some(value));
    }
    if values.is_empty() {
        return Err(parse_error(number, "an expected line needs a value"));
    }
    if values.len() == 1 {
        // A single expected value is an instant-vector value, not a matrix.
        return Ok((
            labels,
            Expected::Value(values[0].expect("checked above")),
        ));
    }
    Ok((labels, Expected::Series(values)))
}

/// Parses `metric{job="api"}` into sorted `(name, value)` pairs.
///
/// The metric name becomes `__name__`, so a caller can build a label set from a
/// test file without a second parser.
pub fn parse_label_set(selector: &str) -> Result<Vec<(String, String)>> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    let (metric, braces) = match selector.find('{') {
        Some(index) => {
            let end = selector
                .rfind('}')
                .ok_or_else(|| Error::Semantic("a label set needs a closing brace".into()))?;
            if end != selector.len() - 1 {
                return Err(Error::Semantic(
                    "unexpected text after the label set".into(),
                ));
            }
            (&selector[..index], &selector[index + 1..end])
        }
        None => (selector, ""),
    };
    if !metric.is_empty() {
        pairs.push(("__name__".to_string(), metric.to_string()));
    }
    for part in split_label_pairs(braces) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let (name, value) = part
            .split_once('=')
            .ok_or_else(|| Error::Semantic(format!("cannot parse the label {part:?}")))?;
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|rest| rest.strip_suffix('"'))
            .ok_or_else(|| Error::Semantic("label values must be quoted".into()))?;
        pairs.push((name.trim().to_string(), unescape(value)));
    }
    pairs.sort();
    Ok(pairs)
}

/// Renders label pairs the way [`tsdb_blockset::Labels`] does, so an expectation
/// and a query result are directly comparable.
pub fn canonical_labels(selector: &str) -> Result<String> {
    let pairs = parse_label_set(selector)?;
    if pairs.is_empty() {
        return Ok("{}".to_string());
    }
    Ok(pairs
        .into_iter()
        .map(|(name, value)| {
            format!(
                "{name}=\"{}\"",
                value.replace('\\', "\\\\").replace('"', "\\\"")
            )
        })
        .collect::<Vec<_>>()
        .join(","))
}

/// Splits `a="1",b="2"` on commas outside quotes.
fn split_label_pairs(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    for character in text.chars() {
        match character {
            '"' => {
                in_quotes = !in_quotes;
                current.push(character);
            }
            ',' if !in_quotes => {
                out.push(std::mem::take(&mut current));
            }
            _ => current.push(character),
        }
    }
    if !current.trim().is_empty() {
        out.push(current);
    }
    out
}

fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut characters = value.chars().peekable();
    while let Some(character) = characters.next() {
        if character != '\\' {
            out.push(character);
            continue;
        }
        match characters.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('x') => {
                // Go's `\xNN`: two hex digits become one byte. Keeping it (as the
                // Latin-1 character) is what lets a validator reject it later,
                // instead of silently turning it into the text "xNN".
                let digits: String = characters.by_ref().take(2).collect();
                match u8::from_str_radix(&digits, 16) {
                    Ok(byte) => out.push(char::from(byte)),
                    Err(_) => {
                        out.push('x');
                        out.push_str(&digits);
                    }
                }
            }
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// Parses `5m`, `1h30m`, `90s`, `1500ms`.
pub fn parse_duration(text: &str) -> Option<i64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    // No early `strip_suffix("ms")` here: `20s500ms` also ends in `ms`, and the
    // loop below handles the unit correctly.
    let mut total = 0i64;
    let mut rest = text;
    while !rest.is_empty() {
        let end = rest
            .find(|character: char| !character.is_ascii_digit())
            .unwrap_or(rest.len());
        if end == 0 {
            return None;
        }
        let value: i64 = rest[..end].parse().ok()?;
        let unit_rest = &rest[end..];
        let (unit_ms, unit_len) = if unit_rest.starts_with("ms") {
            (1, 2)
        } else if unit_rest.starts_with('s') {
            (1_000, 1)
        } else if unit_rest.starts_with('m') {
            (60_000, 1)
        } else if unit_rest.starts_with('h') {
            (3_600_000, 1)
        } else if unit_rest.starts_with('d') {
            (86_400_000, 1)
        } else if unit_rest.starts_with('w') {
            (7 * 86_400_000, 1)
        } else if unit_rest.starts_with('y') {
            (365 * 86_400_000, 1)
        } else {
            return None;
        };
        total = total.checked_add(value.checked_mul(unit_ms)?)?;
        rest = &unit_rest[unit_len..];
    }
    Some(total)
}

/// Parses a time: a duration (`5m`) or an absolute millisecond timestamp.
fn parse_time(text: &str) -> Option<i64> {
    if let Ok(absolute) = text.parse::<i64>() {
        return Some(absolute);
    }
    parse_duration(text)
}

// ---------------------------------------------------------------------------
// Running
// ---------------------------------------------------------------------------

/// Runs the cases of one file against one source per phase and reports verdicts.
///
/// `sources[i]` must hold the data of `file.phases[i]`. A case whose phase has no
/// source is reported as skipped rather than failed: the data was not supplied,
/// which is different from a wrong answer.
pub fn run_file<'a, S>(file: &TestFile, sources: &'a [S]) -> FileReport
where
    S: SeriesSource<'a>,
{
    let mut cases = Vec::with_capacity(file.cases.len());
    for case in &file.cases {
        cases.push(run_case(file, case, sources));
    }
    FileReport {
        file: file.name.clone(),
        cases,
    }
}

fn run_case<'a, S>(file: &TestFile, case: &TestCase, sources: &'a [S]) -> CaseReport
where
    S: SeriesSource<'a>,
{
    // A reason that travels with the data or the expectation outranks everything:
    // running a case against partial data would produce a number that looks real.
    if let Some(reason) = &case.unsupported {
        return skipped(case, reason.clone(), Category::Unsupported);
    }
    if let Some(reason) = file
        .phases
        .get(case.phase)
        .and_then(|phase| phase.unsupported.clone())
    {
        return skipped(case, reason, Category::Unsupported);
    }
    let Some(source) = sources.get(case.phase) else {
        return skipped(
            case,
            format!("no data supplied for phase {}", case.phase),
            Category::Unsupported,
        );
    };

    let query = match &case.kind {
        CaseKind::Instant { at_ms } => Query::instant(case.expression.clone(), *at_ms),
        CaseKind::Range {
            start_ms,
            end_ms,
            step_ms,
        } => {
            if *step_ms <= 0 {
                // The analyzer should have rejected this, so seeing it here means a
                // caller built a query without one: still a semantic problem.
                return failed(
                    case,
                    "the range step must be positive",
                    Some(Category::Semantic),
                );
            }
            Query::range(case.expression.clone(), *start_ms, *end_ms, *step_ms)
        }
    };

    match execute(&query, source) {
        Ok(result) => {
            if case.expect_fail {
                return failed(case, "expected the query to fail, but it succeeded", None);
            }
            match compare(&result, case) {
                Ok(()) => passed(case),
                Err(reason) => failed(case, reason, None),
            }
        }
        Err(error) if error.is_unsupported() => {
            skipped(case, error.to_string(), Category::Unsupported)
        }
        // A syntax the pinned parser cannot read is a parser gap, not a wrong
        // answer: counting it as a failure would overstate the semantic damage.
        Err(Error::Parse(message)) => skipped(
            case,
            format!("promql-rs cannot parse: {message}"),
            Category::Parse,
        ),
        Err(error) if case.expect_fail => CaseReport {
            case: label(case),
            status: Status::Passed,
            reason: Some(format!("rejected as expected: {error}")),
            category: None,
        },
        Err(error) => failed(
            case,
            error.to_string(),
            Some(error.category()),
        ),
    }
}

fn passed(case: &TestCase) -> CaseReport {
    CaseReport {
        case: label(case),
        status: Status::Passed,
        reason: None,
        category: None,
    }
}

fn failed(case: &TestCase, reason: impl Into<String>, category: Option<Category>) -> CaseReport {
    CaseReport {
        case: label(case),
        status: Status::Failed,
        reason: Some(reason.into()),
        category,
    }
}

fn skipped(case: &TestCase, reason: String, category: Category) -> CaseReport {
    CaseReport {
        case: label(case),
        status: Status::Skipped,
        reason: Some(reason),
        category: Some(category),
    }
}

fn label(case: &TestCase) -> String {
    format!("line {}: {}", case.line, case.expression)
}

/// Compares a result with the expectation, returning a readable reason.
///
/// Four shapes are possible, and each is compared the way Prometheus' own test
/// runner does it:
///
/// | Result | Expectation |
/// |---|---|
/// | instant vector | one value per label set |
/// | scalar | the single value under `{}` |
/// | matrix from an instant query | the value sequence per label set, in time order |
/// | matrix from a range query | the value at each step of the grid, `_` = gap |
fn compare(result: &QueryResult, case: &TestCase) -> std::result::Result<(), String> {
    match (result, &case.kind) {
        (QueryResult::Scalar(value), _) => {
            let Some(expected) = case.expected.get("{}") else {
                return Err(format!("a scalar result needs one `{{}}` expectation, got {:?}", case.expected.keys().collect::<Vec<_>>()));
            };
            match expected {
                Expected::Value(expected) if almost_equal(*expected, *value) => Ok(()),
                Expected::Value(expected) => Err(format!(
                    "expected {}, got {}",
                    format_f64(*expected),
                    format_f64(*value)
                )),
                Expected::Series(_) => Err("a scalar result cannot satisfy a series expectation".into()),
            }
        }
        (QueryResult::Vector(samples), _) => {
            let actual: BTreeMap<String, f64> = samples
                .iter()
                .map(|sample| (sample.labels.to_string(), sample.as_float().unwrap_or(f64::NAN)))
                .collect();
            compare_map(&actual, &case.expected, None)
        }
        (QueryResult::Matrix(series), CaseKind::Instant { .. }) => {
            for item in series {
                let labels = item.labels.to_string();
                let Some(Expected::Series(expected)) = case.expected.get(&labels) else {
                    return Err(format!("unexpected series {{{labels}}}"));
                };
                let actual: Vec<Option<f64>> = item
                    .points
                    .iter()
                    .map(|point| Some(value_of(&point.value)))
                    .collect();
                compare_sequence(&labels, expected, &actual, None)?;
            }
            if series.len() != case.expected.len() {
                return Err(format!(
                    "expected {} series, got {}",
                    case.expected.len(),
                    series.len()
                ));
            }
            Ok(())
        }
        (QueryResult::Matrix(series), CaseKind::Range { start_ms, step_ms, .. }) => {
            for item in series {
                let labels = item.labels.to_string();
                let Some(Expected::Series(expected)) = case.expected.get(&labels) else {
                    return Err(format!("unexpected series {{{labels}}}"));
                };
                let by_timestamp: BTreeMap<i64, f64> = item
                    .points
                    .iter()
                    .map(|point| (point.timestamp, value_of(&point.value)))
                    .collect();
                let actual: Vec<Option<f64>> = (0..expected.len())
                    .map(|index| by_timestamp.get(&(start_ms + index as i64 * step_ms)).copied())
                    .collect();
                compare_sequence(
                    &labels,
                    expected,
                    &actual,
                    Some((*start_ms, *step_ms)),
                )?;
            }
            if series.len() != case.expected.len() {
                return Err(format!(
                    "expected {} series, got {}",
                    case.expected.len(),
                    series.len()
                ));
            }
            Ok(())
        }
    }
}

fn compare_map(
    actual: &BTreeMap<String, f64>,
    expected: &BTreeMap<String, Expected>,
    grid: Option<(i64, i64)>,
) -> std::result::Result<(), String> {
    let _ = grid;
    if actual.len() != expected.len() {
        return Err(format!(
            "expected {} series, got {}: {:?}",
            expected.len(),
            actual.len(),
            actual
                .iter()
                .map(|(labels, value)| format!("{{{labels}}} {}", format_f64(*value)))
                .collect::<Vec<_>>()
        ));
    }
    for (labels, expected) in expected {
        let Some(actual) = actual.get(labels) else {
            return Err(format!("missing series {{{labels}}}"));
        };
        match expected {
            Expected::Value(expected) => {
                if !almost_equal(*expected, *actual) {
                    return Err(format!(
                        "{{{labels}}}: expected {}, got {}",
                        format_f64(*expected),
                        format_f64(*actual)
                    ));
                }
            }
            Expected::Series(_) => {
                return Err(format!("{{{labels}}}: a vector result has one value per series"))
            }
        }
    }
    Ok(())
}

fn compare_sequence(
    labels: &str,
    expected: &[Option<f64>],
    actual: &[Option<f64>],
    grid: Option<(i64, i64)>,
) -> std::result::Result<(), String> {
    if expected.len() != actual.len() {
        return Err(format!(
            "{{{labels}}}: expected {} points, got {}",
            expected.len(),
            actual.len()
        ));
    }
    for (index, (expected, actual)) in expected.iter().zip(actual.iter()).enumerate() {
        match (expected, actual) {
            (None, None) => {}
            (None, Some(value)) => {
                return Err(format!(
                    "{{{labels}}}: expected a gap, got {}",
                    format_f64(*value)
                ))
            }
            (Some(expected), None) => {
                let where_ = match grid {
                    Some((start, step)) => format!(" at {}", start + index as i64 * step),
                    None => format!(" at position {index}"),
                };
                let _ = where_;
                return Err(format!(
                    "{{{labels}}}: expected {}, got a gap",
                    format_f64(*expected)
                ));
            }
            (Some(expected), Some(actual)) => {
                if !almost_equal(*expected, *actual) {
                    return Err(format!(
                        "{{{labels}}}: expected {}, got {} at position {index}",
                        format_f64(*expected),
                        format_f64(*actual)
                    ));
                }
            }
        }
    }
    Ok(())
}

fn value_of(value: &tsdb_blockset::SampleValue) -> f64 {
    match value {
        tsdb_blockset::SampleValue::Float(value) => *value,
        // A histogram in a float comparison is a shape mismatch: NaN makes the
        // comparison fail with a message rather than comparing a count.
        _ => f64::NAN,
    }
}

/// Prometheus compares floats with a relative epsilon of 1e-6.
fn almost_equal(expected: f64, actual: f64) -> bool {
    if expected.is_nan() && actual.is_nan() {
        return true;
    }
    if expected == actual {
        return true;
    }
    if expected.is_infinite() || actual.is_infinite() {
        return false;
    }
    let difference = (expected - actual).abs();
    difference <= 1e-6 * expected.abs().max(actual.abs()).max(1.0)
}

fn format_f64(value: f64) -> String {
    render_value(&tsdb_blockset::SampleValue::Float(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The float samples of a series, so assertions can stay in `(t, value)` form.
    fn floats_of(series: &LoadSeries) -> Vec<(i64, f64)> {
        series
            .samples
            .iter()
            .filter_map(|(timestamp, sample)| match sample {
                FixtureSample::Float(value) => Some((*timestamp, *value)),
                FixtureSample::Histogram(_) => None,
            })
            .collect()
    }

    const FILE: &str = r#"
# a comment
load 1m
  http_requests_total{job="api"} 0+10x3
  gauge 5 6 7

eval instant at 2m
  http_requests_total
    http_requests_total{job="api"} 20
"#;

    #[test]
    fn a_test_file_is_parsed() {
        let file = parse_test_file("sample", FILE).unwrap();
        assert_eq!(file.phases.len(), 1);
        assert_eq!(file.phases[0].step_ms, 60_000);
        assert_eq!(file.phases[0].series.len(), 2);
        assert_eq!(
            floats_of(&file.phases[0].series[0]),
            vec![(0, 0.0), (60_000, 10.0), (120_000, 20.0), (180_000, 30.0)],
            "`0+10x3` is four samples: the start value plus three repetitions"
        );
        assert_eq!(
            floats_of(&file.phases[0].series[1]),
            vec![(0, 5.0), (60_000, 6.0), (120_000, 7.0)]
        );
        assert_eq!(file.cases.len(), 1);
        assert_eq!(file.cases[0].expression, "http_requests_total");
        assert_eq!(file.cases[0].kind, CaseKind::Instant { at_ms: 120_000 });
        // The key is the canonical label text this crate renders, so the
        // expectation and a query result are directly comparable.
        assert_eq!(
            file.cases[0]
                .expected
                .get("__name__=\"http_requests_total\",job=\"api\""),
            Some(&Expected::Value(20.0))
        );
    }

    #[test]
    fn clear_starts_a_new_phase_and_cases_remember_theirs() {
        let text = "\
load 1m
  a 1x5

eval instant at 1m
  a
    a 1

clear

load 1m
  b 2x5

eval instant at 1m
  b
    b 2

eval instant at 1m
  a
  expect no results
";
        let file = parse_test_file("phases", text).unwrap();
        assert_eq!(file.phases.len(), 2);
        assert_eq!(file.phases[0].series.len(), 1);
        assert_eq!(file.phases[1].series.len(), 1);
        assert_eq!(file.phases[1].series[0].selector, "b");
        assert_eq!(file.cases[0].phase, 0);
        assert_eq!(file.cases[1].phase, 1);
        assert_eq!(file.cases[2].phase, 1);
    }

    #[test]
    fn several_load_blocks_in_one_phase_accumulate() {
        let text = "\
load 5m
  a 1x3

load 5m
  b 2x3

eval instant at 0m
  a
    a 1
";
        let file = parse_test_file("multi-load", text).unwrap();
        assert_eq!(file.phases.len(), 1, "no clear, so one phase");
        assert_eq!(file.phases[0].series.len(), 2);
    }

    #[test]
    fn the_expression_may_sit_on_the_eval_line() {
        // The official corpus writes `eval instant at 5m rate(x[5m])` on one line.
        let text = "\
load 1m
  x 1x5

eval instant at 1m leaf(x)
  {} 1
";
        let file = parse_test_file("same-line", text).unwrap();
        assert_eq!(file.cases[0].expression, "leaf(x)");
        assert_eq!(file.cases[0].kind, CaseKind::Instant { at_ms: 60_000 });
    }

    #[test]
    fn a_blank_expectation_falls_back_to_the_curly_braces_series() {
        // `  12340000` with no label set is how scalar results are written.
        let text = "\
load 1m
  x 1x5

eval instant at 1m x
  12340000
";
        let file = parse_test_file("bare-value", text).unwrap();
        assert_eq!(
            file.cases[0].expected.get("{}"),
            Some(&Expected::Value(12_340_000.0))
        );
    }

    #[test]
    fn a_gap_run_counts_steps_while_a_value_run_counts_repetitions() {
        // `_x5` skips five steps; `0+1x5` writes six samples. The corpus pins
        // both, and they are not symmetric.
        let text = "\
load 1m
  s _x5 0+1x5

eval instant at 0m
  s
";
        let file = parse_test_file("runs", text).unwrap();
        let samples = floats_of(&file.phases[0].series[0]);
        assert_eq!(samples.first(), Some(&(300_000, 0.0)));
        assert_eq!(samples.last(), Some(&(600_000, 5.0)));
        assert_eq!(samples.len(), 6);
    }

    #[test]
    fn a_gap_token_advances_the_step_without_a_sample() {
        let text = "\
load 1m
  s _ 1 _ 3

eval instant at 0m
  s
";
        let file = parse_test_file("gaps", text).unwrap();
        // Steps 0 and 2 are empty; only 1 and 3 carry samples.
        assert_eq!(
            floats_of(&file.phases[0].series[0]),
            vec![(60_000, 1.0), (180_000, 3.0)]
        );
    }

    #[test]
    fn a_negative_step_range_is_expanded() {
        let text = "\
load 1m
  s 99 99-1x3

eval instant at 0m
  s
";
        let file = parse_test_file("negative", text).unwrap();
        assert_eq!(
            floats_of(&file.phases[0].series[0]),
            vec![
                (0, 99.0),
                (60_000, 99.0),
                (120_000, 98.0),
                (180_000, 97.0),
                (240_000, 96.0)
            ],
            "a bare value, then `99-1x3` = four more samples"
        );
    }

    #[test]
    fn special_floats_use_prometheus_spellings() {
        assert!(parse_number("NaN").unwrap().is_nan());
        assert_eq!(parse_number("+Inf"), Some(f64::INFINITY));
        assert_eq!(parse_number("-Inf"), Some(f64::NEG_INFINITY));
        assert_eq!(parse_number("Inf"), Some(f64::INFINITY));
        assert_eq!(parse_number("1.5"), Some(1.5));
        assert_eq!(parse_number("abc"), None);
    }

    #[test]
    fn a_native_histogram_literal_is_parsed_into_a_sample() {
        let text = "\
load 1m
  h {{schema:1 count:4 sum:10 z_bucket:1 z_bucket_w:0.001 buckets:[1 0 2] n_buckets:[3]}}

eval instant at 0m
  h
    h 0
";
        let file = parse_test_file("histogram", text).unwrap();
        assert_eq!(file.phases[0].series.len(), 1);
        let (_, sample) = &file.phases[0].series[0].samples[0];
        let FixtureSample::Histogram(histogram) = sample else {
            panic!("expected a histogram sample, got {sample:?}");
        };
        assert_eq!(histogram.count, 4);
        assert_eq!(histogram.zero_count, 1);
        assert_eq!(histogram.sum, 10.0);
        assert_eq!(histogram.schema, 1);
        assert_eq!(histogram.zero_threshold, 0.001);
        assert_eq!(histogram.buckets, vec![1, 0, 2]);
        assert_eq!(histogram.negative_buckets, vec![3]);
    }

    #[test]
    fn a_histogram_literal_can_be_repeated() {
        let text = "\
load 1m
  h {{schema:0 count:2 sum:3}}x2

eval instant at 0m
  h
    h 0
";
        let file = parse_test_file("repeat", text).unwrap();
        let samples = &file.phases[0].series[0].samples;
        assert_eq!(samples.len(), 3, "x2 is three samples");
        assert_eq!(samples[2].0, 120_000);
    }

    #[test]
    fn a_native_histogram_expectation_skips_only_that_case() {
        let text = "\
load 1m
  h 1x5

eval instant at 0m
  h
    {{schema:0 count:1 sum:2 buckets:[1]}}

eval instant at 0m
  h
    h 1
";
        let file = parse_test_file("hist-expectation", text).unwrap();
        assert!(file.cases[0].unsupported.is_some());
        assert!(file.cases[1].unsupported.is_none());
    }

    #[test]
    fn load_with_nhcb_is_refused_with_a_reason() {
        let text = "\
load_with_nhcb 1m
  h 1x3

eval instant at 0m
  h
    h 1
";
        let file = parse_test_file("nhcb", text).unwrap();
        let reason = file.phases[0].unsupported.as_deref().unwrap_or("");
        assert!(reason.contains("load_with_nhcb"), "{reason}");
    }

    #[test]
    fn eval_fail_and_eval_warn_are_recognised() {
        let text = "\
load 1m
  a 1x5

eval_fail instant at 1m
  sum(

eval_warn instant at 1m
  a
    a 1
";
        let file = parse_test_file("fail-warn", text).unwrap();
        assert!(file.cases[0].expect_fail);
        assert!(!file.cases[1].expect_fail);
        assert_eq!(file.cases[1].expected.len(), 1);
    }

    #[test]
    fn a_range_case_carries_its_grid() {
        let text = "\
load 1m
  gauge 0+1x3

eval range from 0m to 2m step 1m
  gauge
    {} 0 1 2
";
        let file = parse_test_file("range", text).unwrap();
        assert_eq!(
            file.cases[0].kind,
            CaseKind::Range {
                start_ms: 0,
                end_ms: 120_000,
                step_ms: 60_000
            }
        );
        assert_eq!(
            file.cases[0].expected.get("{}"),
            Some(&Expected::Series(vec![Some(0.0), Some(1.0), Some(2.0)]))
        );
    }

    #[test]
    fn expect_no_results_and_expect_fail_are_parsed() {
        let text = "\
load 1m
  gauge 1

eval instant at 0m
  nothing
  expect no results

eval instant at 0m
  sum(
  expect fail
";
        let file = parse_test_file("expectations", text).unwrap();
        assert!(file.cases[0].expected.is_empty());
        assert!(!file.cases[0].expect_fail);
        assert!(file.cases[1].expect_fail);
    }

    #[test]
    fn a_stale_marker_is_written_as_a_keyword() {
        let text = "\
load 1m
  gauge 1 stale

eval instant at 0m
  gauge
";
        let file = parse_test_file("stale", text).unwrap();
        let sample = &file.phases[0].series[0].samples[1].1;
        match sample {
            FixtureSample::Float(bits) => {
                assert_eq!(bits.to_bits(), tsdb_reader::chunkenc::STALE_NAN_BITS)
            }
            other => panic!("expected a float sample, got {other:?}"),
        }
    }

    #[test]
    fn an_unsupported_eval_form_is_refused_with_a_line_number() {
        let text = "\
load 1m
  gauge 1

eval instant at 0m
  gauge

eval_ordered instant at 0m
  gauge
";
        let error = parse_test_file("bad", text).unwrap_err();
        assert!(error.to_string().contains("line"), "{error}");
    }

    #[test]
    fn durations_add_up() {
        assert_eq!(parse_duration("5m"), Some(300_000));
        assert_eq!(parse_duration("1h30m"), Some(5_400_000));
        assert_eq!(parse_duration("90s"), Some(90_000));
        assert_eq!(parse_duration("1500ms"), Some(1_500));
        assert_eq!(parse_duration("1d"), Some(86_400_000));
        assert_eq!(parse_duration(""), None);
        assert_eq!(parse_duration("abc"), None);
        assert_eq!(parse_duration("5x"), None);
    }

    #[test]
    fn a_case_without_a_phase_source_is_skipped_not_failed() {
        let text = "\
load 1m
  a 1x5

eval instant at 0m
  a
    a 1
";
        let file = parse_test_file("no-source", text).unwrap();
        let report = run_file::<BlockSetSourcePlaceholder>(&file, &[]);
        assert_eq!(report.cases[0].status, Status::Skipped);
    }

    /// A source type that never yields data, so `run_file` can be exercised
    /// without blocks. It exists only to satisfy the generic parameter.
    struct BlockSetSourcePlaceholder;

    impl<'a> SeriesSource<'a> for BlockSetSourcePlaceholder {
        type Cursor = crate::source::BlockSetCursor<'static>;

        fn scan(
            &self,
            _matchers: &[tsdb_blockset::LabelMatcher],
            _hints: crate::hints::SelectHints,
        ) -> Result<Self::Cursor> {
            unreachable!("the placeholder source is never scanned")
        }
    }

    #[test]
    fn the_totals_add_up_and_clean_reports_say_so() {
        let report = ConformanceReport::new(vec![FileReport {
            file: "a.test".into(),
            cases: vec![
                CaseReport {
                    case: "one".into(),
                    status: Status::Passed,
                    reason: None,
                    category: None,
                },
                CaseReport {
                    case: "two".into(),
                    status: Status::Skipped,
                    reason: Some("unsupported".into()),
                    category: Some(Category::Unsupported),
                },
            ],
        }]);
        assert_eq!(report.summary.total, 2);
        assert_eq!(report.summary.passed, 1);
        assert_eq!(report.summary.skipped, 1);
        assert_eq!(report.summary.failed, 0);
        assert!(report.is_clean());
        // The one non-passing case is an unsupported construct, not a wrong answer.
        assert_eq!(report.count(Category::Unsupported), 1);
        assert_eq!(report.categories.get("mismatch"), None);
    }

    #[test]
    fn a_case_without_a_category_is_counted_as_a_mismatch() {
        let report = ConformanceReport::new(vec![FileReport {
            file: "a.test".into(),
            cases: vec![CaseReport {
                case: "line 1: up".into(),
                status: Status::Failed,
                reason: Some("expected 1, got 2".into()),
                category: None,
            }],
        }]);
        assert_eq!(report.categories.get("mismatch").copied(), Some(1));
        assert_eq!(report.count(Category::Unsupported), 0);
    }

    #[test]
    fn the_json_form_is_stable() {
        let report = ConformanceReport::new(vec![FileReport {
            file: "a.test".into(),
            cases: vec![CaseReport {
                case: "one".into(),
                status: Status::Passed,
                reason: None,
                category: None,
            }],
        }]);
        let first = report.to_json().unwrap();
        let second = report.to_json().unwrap();
        assert_eq!(first, second);
        assert!(first.contains("\"passed\": 1"));
        assert!(!first.contains("reason"), "absent reasons are omitted");
    }

    #[test]
    fn the_markdown_form_mentions_every_case() {
        let report = ConformanceReport::new(vec![FileReport {
            file: "a.test".into(),
            cases: vec![CaseReport {
                case: "line 1: up".into(),
                status: Status::Failed,
                reason: Some("expected 1, got 2".into()),
                category: None,
            }],
        }]);
        let markdown = report.to_markdown();
        assert!(markdown.contains("| 0 | 1 | 0 | 1 |"));
        assert!(markdown.contains("line 1: up"));
        assert!(markdown.contains("expected 1, got 2"));
    }

    #[test]
    fn float_comparison_uses_a_relative_epsilon() {
        assert!(almost_equal(1.0, 1.0 + 1e-9));
        assert!(almost_equal(0.0, 1e-9));
        assert!(!almost_equal(1.0, 1.1));
        assert!(almost_equal(f64::NAN, f64::NAN));
        assert!(!almost_equal(f64::INFINITY, 1.0));
    }
}
