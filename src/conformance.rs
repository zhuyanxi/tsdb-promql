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
//! # What a verdict means
//!
//! | Status | Meaning |
//! |---|---|
//! | [`Status::Passed`] | the expression evaluated and every expected series matched |
//! | [`Status::Failed`] | it evaluated but disagreed, or the comparison itself failed |
//! | [`Status::Skipped`] | the expression needs a feature this crate does not implement |
//!
//! Skipped is *not* success: it is the honest way to say "not supported" without
//! pretending the query is wrong. `Error::Unsupported` maps to Skipped,
//! everything else to Failed, so a gap cannot hide as a pass.
//!
//! # Reproducibility
//!
//! [`ConformanceReport`] contains no timestamps, no paths outside the file names
//! given by the caller and no hash-order-dependent ordering. Two runs on the same
//! input produce byte-identical JSON, which is what makes the committed report
//! diffable.
//!
//! # Supported subset of the file format
//!
//! * `load <duration>` with `metric{label="value"} <series>` lines;
//! * series forms `a+bxN`, `a-bxN`, `v1 v2 v3`, and `stale` for a marker;
//! * `eval instant at <time>` and `eval range from <t> to <t> step <s>`;
//! * `expect no results` and `expect fail`;
//! * `#` comments and blank lines.
//!
//! Anything else (`@`, `subquery`, `expect ordered`, label-set matchers in the
//! expected block) is rejected with a parse error naming the line, so an
//! unsupported *file* fails loudly instead of being silently skipped.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::query::{execute, Query, QueryResult};
use crate::source::SeriesSource;
use crate::value::render_value;

/// One series in a `load` block.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadSeries {
    /// The text between the metric name and the values, including braces.
    pub selector: String,
    /// Samples as `(offset from zero, value)`.
    pub samples: Vec<(i64, f64)>,
}

/// One `eval` block.
#[derive(Debug, Clone, PartialEq)]
pub struct TestCase {
    /// 1-based line number of the `eval` line, for diagnostics.
    pub line: usize,
    /// `instant` or `range`.
    pub kind: CaseKind,
    /// The expression.
    pub expression: String,
    /// Expected series: label string without braces -> rendered value.
    pub expected: BTreeMap<String, Expected>,
    /// True when the case says `expect fail`.
    pub expect_fail: bool,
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
    /// Step of the `load` block.
    pub load_step_ms: i64,
    /// Series to load.
    pub series: Vec<LoadSeries>,
    /// Cases to evaluate.
    pub cases: Vec<TestCase>,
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
}

impl ConformanceReport {
    /// Builds a report from per-file results.
    pub fn new(files: Vec<FileReport>) -> Self {
        let mut summary = Summary::default();
        for file in &files {
            for case in &file.cases {
                summary.total += 1;
                match case.status {
                    Status::Passed => summary.passed += 1,
                    Status::Failed => summary.failed += 1,
                    Status::Skipped => summary.skipped += 1,
                }
            }
        }
        Self { files, summary }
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
    let mut load_step_ms = 60_000;
    let mut series: Vec<LoadSeries> = Vec::new();
    let mut cases: Vec<TestCase> = Vec::new();
    let mut current: Option<TestCase> = None;
    let mut in_load = false;
    let mut load_step_seen = false;

    let lines: Vec<&str> = text.lines().collect();
    let mut index = 0;
    while index < lines.len() {
        let raw = lines[index];
        let line = strip_comment(raw);
        index += 1;

        if line.trim().is_empty() {
            continue;
        }
        let trimmed = line.trim();

        if trimmed.starts_with("load ") {
            // A second `load` block in one file is legal Prometheus but not
            // supported here; refusing is better than merging silently.
            if load_step_seen {
                return Err(parse_error(index, "only one `load` block per file is supported"));
            }
            load_step_ms = parse_duration(trimmed["load ".len()..].trim())
                .ok_or_else(|| parse_error(index, "cannot parse the load step"))?;
            if load_step_ms <= 0 {
                return Err(parse_error(index, "the load step must be positive"));
            }
            load_step_seen = true;
            in_load = true;
            continue;
        }

        if trimmed.starts_with("eval ") {
            if let Some(case) = current.take() {
                cases.push(case);
            }
            in_load = false;
            let case = parse_eval(trimmed, index)?;
            current = Some(case);
            continue;
        }

        if trimmed.starts_with("expect ") {
            let case = current
                .as_mut()
                .ok_or_else(|| parse_error(index, "`expect` outside an `eval` block"))?;
            match trimmed {
                "expect no results" => {}
                "expect fail" => case.expect_fail = true,
                other => {
                    return Err(parse_error(
                        index,
                        &format!("unsupported expectation {other:?}"),
                    ))
                }
            }
            continue;
        }

        if in_load {
            series.push(parse_load_series(trimmed, load_step_ms, index)?);
            continue;
        }

        // Inside an `eval` block: either the expression (first line) or an
        // expected result line.
        let case = current
            .as_mut()
            .ok_or_else(|| parse_error(index, "line outside any `load` or `eval` block"))?;
        if case.expression.is_empty() {
            case.expression = trimmed.to_string();
        } else {
            let (labels, expected) = parse_expected(trimmed, &case.kind, index)?;
            if case.expected.insert(labels.clone(), expected).is_some() {
                return Err(parse_error(
                    index,
                    &format!("duplicate expected series {labels}"),
                ));
            }
        }
    }
    if let Some(case) = current.take() {
        cases.push(case);
    }
    if cases.is_empty() {
        return Err(Error::InvalidQuery(format!(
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
        load_step_ms,
        series,
        cases,
    })
}

fn parse_error(line: usize, message: &str) -> Error {
    Error::InvalidQuery(format!("line {line}: {message}"))
}

fn strip_comment(line: &str) -> &str {
    match line.find('#') {
        Some(index) => &line[..index],
        None => line,
    }
}

fn parse_eval(line: &str, number: usize) -> Result<TestCase> {
    let rest = line["eval ".len()..].trim();
    let kind = if let Some(rest) = rest.strip_prefix("instant at ") {
        let at_ms = parse_time(rest.trim())
            .ok_or_else(|| parse_error(number, "cannot parse the instant timestamp"))?;
        CaseKind::Instant { at_ms }
    } else if let Some(rest) = rest.strip_prefix("range from ") {
        // `range from <start> to <end> step <step>`
        let (start, rest) = rest
            .split_once(" to ")
            .ok_or_else(|| parse_error(number, "a range eval needs `from <t> to <t>`"))?;
        let (end, step) = rest
            .split_once(" step ")
            .ok_or_else(|| parse_error(number, "a range eval needs `step <duration>`"))?;
        CaseKind::Range {
            start_ms: parse_time(start.trim())
                .ok_or_else(|| parse_error(number, "cannot parse the range start"))?,
            end_ms: parse_time(end.trim())
                .ok_or_else(|| parse_error(number, "cannot parse the range end"))?,
            step_ms: parse_duration(step.trim())
                .ok_or_else(|| parse_error(number, "cannot parse the range step"))?,
        }
    } else {
        return Err(parse_error(
            number,
            "only `eval instant at ...` and `eval range from ... to ... step ...` are supported",
        ));
    };
    Ok(TestCase {
        line: number,
        kind,
        expression: String::new(),
        expected: BTreeMap::new(),
        expect_fail: false,
    })
}

fn parse_load_series(line: &str, step_ms: i64, number: usize) -> Result<LoadSeries> {
    // `metric{...} <values>` or `metric <values>`: split at the first space that
    // is not inside braces or quotes.
    let mut depth = 0;
    let mut in_quotes = false;
    let mut split = None;
    for (index, character) in line.char_indices() {
        match character {
            '"' => in_quotes = !in_quotes,
            '{' if !in_quotes => depth += 1,
            '}' if !in_quotes => depth -= 1,
            ' ' | '\t' if !in_quotes && depth == 0 => {
                split = Some(index);
                break;
            }
            _ => {}
        }
    }
    let Some(split) = split else {
        return Err(parse_error(number, "a load line needs a selector and values"));
    };
    let selector = line[..split].trim().to_string();
    let values = line[split..].trim();

    let samples = if values.contains('x') && values.contains('+') || values.contains("-") && values.contains('x') {
        parse_series_form(values, step_ms, number)?
    } else {
        parse_value_list(values, step_ms, number)?
    };
    if samples.is_empty() {
        return Err(parse_error(number, "a load line needs at least one sample"));
    }
    Ok(LoadSeries { selector, samples })
}

/// `start+step x count` and `start-step x count`, the compact forms.
fn parse_series_form(values: &str, step_ms: i64, number: usize) -> Result<Vec<(i64, f64)>> {
    let (range, count) = values
        .split_once('x')
        .ok_or_else(|| parse_error(number, "cannot parse the series notation"))?;
    let count: usize = count
        .trim()
        .parse()
        .map_err(|_| parse_error(number, "the sample count must be an integer"))?;
    let range = range.trim();
    // Find the sign that separates the start value from the step, skipping the
    // leading one (a negative start value).
    let (start, step) = if let Some(index) = range[1..].find(['+', '-']) {
        let index = index + 1;
        let start = &range[..index];
        let step = &range[index..];
        (start, step)
    } else {
        (range, "0")
    };
    let start: f64 = start
        .trim()
        .parse()
        .map_err(|_| parse_error(number, "cannot parse the start value"))?;
    let step: f64 = step
        .trim()
        .parse()
        .map_err(|_| parse_error(number, "cannot parse the step value"))?;
    Ok((0..count)
        .map(|index| (index as i64 * step_ms, start + step * index as f64))
        .collect())
}

fn parse_value_list(values: &str, step_ms: i64, number: usize) -> Result<Vec<(i64, f64)>> {
    let mut out = Vec::new();
    for (index, token) in values.split_whitespace().enumerate() {
        let value = if token == "stale" {
            f64::from_bits(tsdb_reader::chunkenc::STALE_NAN_BITS)
        } else {
            token.parse::<f64>().map_err(|_| {
                parse_error(number, &format!("cannot parse the sample value {token:?}"))
            })?
        };
        out.push((index as i64 * step_ms, value));
    }
    Ok(out)
}

fn parse_expected(line: &str, kind: &CaseKind, number: usize) -> Result<(String, Expected)> {
    // `metric{job="api"} <value>`, `{job="api"} <value>` or `{} <value>`.
    let (selector, value) = split_selector(line)
        .ok_or_else(|| parse_error(number, "an expected line needs a selector and a value"))?;
    let labels = canonical_labels(&selector)
        .map_err(|error| parse_error(number, &error.to_string()))?;

    // One bare number is an instant-vector value; anything else (several
    // numbers, or a `_` gap) is a matrix expectation, which both an instant
    // query over `x[5m]` and a range query can produce.
    let tokens: Vec<&str> = value.split_whitespace().collect();
    if tokens.is_empty() {
        return Err(parse_error(number, "an expected line needs a value"));
    }
    if tokens.len() == 1 && tokens[0] != "_" {
        let value: f64 = tokens[0]
            .parse()
            .map_err(|_| parse_error(number, &format!("cannot parse the value {:?}", tokens[0])))?;
        let _ = kind;
        return Ok((labels, Expected::Value(value)));
    }

    // A matrix expectation lists values in step order; `_` marks a gap.
    // Timestamps are not written down: Prometheus compares matrices positionally
    // on the step grid, and so does this runner.
    let mut values = Vec::with_capacity(tokens.len());
    for token in tokens {
        if token == "_" {
            values.push(None);
            continue;
        }
        let value: f64 = token
            .parse()
            .map_err(|_| parse_error(number, &format!("cannot parse the value {token:?}")))?;
        values.push(Some(value));
    }
    Ok((labels, Expected::Series(values)))
}

/// Splits an expected line into its selector and the value part.
///
/// The selector ends at the first space outside braces and quotes, so
/// `metric{a="b c"} 1` is split correctly.
fn split_selector(line: &str) -> Option<(String, &str)> {
    let mut depth = 0;
    let mut in_quotes = false;
    for (index, character) in line.char_indices() {
        match character {
            '"' => in_quotes = !in_quotes,
            '{' if !in_quotes => depth += 1,
            '}' if !in_quotes => depth -= 1,
            ' ' | '\t' if !in_quotes && depth == 0 => {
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
                .ok_or_else(|| Error::InvalidQuery("a label set needs a closing brace".into()))?;
            if end != selector.len() - 1 {
                return Err(Error::InvalidQuery(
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
        let (name, value) = part.split_once('=').ok_or_else(|| {
            Error::InvalidQuery(format!("cannot parse the label {part:?}"))
        })?;
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|rest| rest.strip_suffix('"'))
            .ok_or_else(|| Error::InvalidQuery("label values must be quoted".into()))?;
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
    let mut characters = value.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            out.push(character);
            continue;
        }
        match characters.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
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
    if let Some(value) = text.strip_suffix("ms") {
        return value.trim().parse::<i64>().ok();
    }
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

/// Runs the cases of one file against a source and reports the verdicts.
///
/// The caller owns the data: the runner only turns cases into queries, so a test
/// harness can build blocks however it likes.
pub fn run_file<'a, S>(file: &TestFile, source: &'a S) -> FileReport
where
    S: SeriesSource<'a>,
{
    let mut cases = Vec::with_capacity(file.cases.len());
    for case in &file.cases {
        cases.push(run_case(case, source));
    }
    FileReport {
        file: file.name.clone(),
        cases,
    }
}

fn run_case<'a, S>(case: &TestCase, source: &'a S) -> CaseReport
where
    S: SeriesSource<'a>,
{
    let query = match &case.kind {
        CaseKind::Instant { at_ms } => Query::instant(case.expression.clone(), *at_ms),
        CaseKind::Range {
            start_ms,
            end_ms,
            step_ms,
        } => {
            if *step_ms <= 0 {
                return CaseReport {
                    case: label(case),
                    status: Status::Failed,
                    reason: Some("the range step must be positive".into()),
                };
            }
            Query::range(case.expression.clone(), *start_ms, *end_ms, *step_ms)
        }
    };

    match execute(&query, source) {
        Ok(result) => {
            if case.expect_fail {
                return CaseReport {
                    case: label(case),
                    status: Status::Failed,
                    reason: Some("expected the query to fail, but it succeeded".into()),
                };
            }
            match compare(&result, case) {
                Ok(()) => CaseReport {
                    case: label(case),
                    status: Status::Passed,
                    reason: None,
                },
                Err(reason) => CaseReport {
                    case: label(case),
                    status: Status::Failed,
                    reason: Some(reason),
                },
            }
        }
        Err(error) if error.is_unsupported() => CaseReport {
            case: label(case),
            status: Status::Skipped,
            reason: Some(error.to_string()),
        },
        Err(error) => {
            if case.expect_fail {
                CaseReport {
                    case: label(case),
                    status: Status::Passed,
                    reason: Some(format!("rejected as expected: {error}")),
                }
            } else {
                CaseReport {
                    case: label(case),
                    status: Status::Failed,
                    reason: Some(error.to_string()),
                }
            }
        }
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
        assert_eq!(file.load_step_ms, 60_000);
        assert_eq!(file.series.len(), 2);
        assert_eq!(
            file.series[0].samples,
            vec![(0, 0.0), (60_000, 10.0), (120_000, 20.0)]
        );
        assert_eq!(
            file.series[1].samples,
            vec![(0, 5.0), (60_000, 6.0), (120_000, 7.0)]
        );
        assert_eq!(file.cases.len(), 1);
        assert_eq!(file.cases[0].expression, "http_requests_total");
        assert_eq!(
            file.cases[0].kind,
            CaseKind::Instant { at_ms: 120_000 }
        );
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
        let sample = file.series[0].samples[1].1;
        assert_eq!(sample.to_bits(), tsdb_reader::chunkenc::STALE_NAN_BITS);
    }

    #[test]
    fn a_second_load_block_is_refused_rather_than_merged() {
        let text = "\
load 1m
  gauge 1

load 2m
  gauge 2

eval instant at 0m
  gauge
";
        let error = parse_test_file("two-loads", text).unwrap_err();
        assert!(error.to_string().contains("only one"), "{error}");
    }

    #[test]
    fn an_unsupported_eval_form_is_refused_with_a_line_number() {
        let text = "\
load 1m
  gauge 1

eval instant at 0m
  gauge

eval_fail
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
    fn the_totals_add_up_and_clean_reports_say_so() {
        let report = ConformanceReport::new(vec![FileReport {
            file: "a.test".into(),
            cases: vec![
                CaseReport {
                    case: "one".into(),
                    status: Status::Passed,
                    reason: None,
                },
                CaseReport {
                    case: "two".into(),
                    status: Status::Skipped,
                    reason: Some("unsupported".into()),
                },
            ],
        }]);
        assert_eq!(report.summary.total, 2);
        assert_eq!(report.summary.passed, 1);
        assert_eq!(report.summary.skipped, 1);
        assert_eq!(report.summary.failed, 0);
        assert!(report.is_clean());
    }

    #[test]
    fn the_json_form_is_stable() {
        let report = ConformanceReport::new(vec![FileReport {
            file: "a.test".into(),
            cases: vec![CaseReport {
                case: "one".into(),
                status: Status::Passed,
                reason: None,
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
