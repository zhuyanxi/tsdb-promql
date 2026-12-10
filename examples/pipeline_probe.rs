//! Measures how many corpus cases the **new** pipeline can answer (TSDB-49 follow-up).
//!
//! `official_conformance` runs the legacy evaluator. This probe runs the pipeline that was
//! built over the last ten tickets — parse, analyse, plan, build operators, assemble — over the
//! same corpus, and reports the three outcomes separately:
//!
//! * **pass** — the new pipeline ran and produced the expected values;
//! * **wrong** — it ran and produced something else (the dangerous case: it looks like a pass
//!   until it is compared);
//! * **still blocked** — it refused, with the reason grouped by cause.
//!
//! The data comes from the test files' `load` blocks directly, in memory, because the new
//! runtime's operators own their cursors (`Box<dyn Operator>` is `'static`) and a cursor that
//! borrows a block set is what TSDB-48 adds.
//!
//! ```sh
//! cargo run --release --example pipeline_probe -- <testdata dir> [--all]
//! ```
//!
//! `--all` measures every case; the default measures only the cases the legacy path skipped,
//! which is the number worth knowing: how much of the unexplored corpus the new pipeline
//! already answers.
//!
//! Every wrong case is written to `target/wrong.tsv` with its file, line, expression and the
//! difference, so a pass over the bucket starts from data. The first cluster analysed that way
//! is written up in `docs/finding-instant-sample-time.md`.

#[path = "../tests/support/mod.rs"]
mod support;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use tsdb_promql::conformance::{
    parse_test_file, CaseKind, Expected, FixtureSample, Phase, TestCase, TestFile,
};
use tsdb_promql::runtime::result::{QueryResult, Shape};
use tsdb_promql::runtime::Executor;
use tsdb_promql::semantics::{Analyzer, QueryParams};
use tsdb_promql::source::{
    Labels, QueryStats, Sample, SeriesCursor, SeriesSamples, SeriesSource,
};
use tsdb_promql::syntax::parser::parse;

/// An in-memory source: the test file's `load` block, already parsed.
struct MemorySource {
    series: Vec<SeriesSamples>,
}

struct MemoryCursor {
    series: Vec<SeriesSamples>,
    index: usize,
}

impl SeriesCursor for MemoryCursor {
    fn next_series(&mut self) -> tsdb_promql::Result<Option<SeriesSamples>> {
        let next = self.series.get(self.index).cloned();
        if next.is_some() {
            self.index += 1;
        }
        Ok(next)
    }

    fn stats(&self) -> QueryStats {
        QueryStats::default()
    }

    fn is_finished(&self) -> bool {
        self.index >= self.series.len()
    }
}

impl<'set> SeriesSource<'set> for MemorySource {
    type Cursor = MemoryCursor;

    fn scan(
        &self,
        matchers: &[tsdb_promql::source::StorageMatcher],
        hints: tsdb_promql::source::SelectHints,
    ) -> tsdb_promql::Result<Self::Cursor> {
        if let Some(matcher) = matchers
            .iter()
            .find(|matcher| matcher.match_type.is_regex())
        {
            // Regex matching is the crate's business and this probe does not implement it.
            // Refusing keeps the case out of the "wrong" bucket, where it would look like a
            // product bug rather than a measurement gap.
            return Err(tsdb_promql::Error::Unsupported(format!(
                "the probe's in-memory source does not evaluate regex matcher {}",
                matcher.name
            )));
        }
        let series = self
            .series
            .iter()
            .filter(|series| {
                matchers.iter().all(|matcher| {
                    let value: &str = series
                        .labels
                        .iter()
                        .find(|(name, _)| *name == matcher.name)
                        .map(|(_, value)| value)
                        .unwrap_or_default();
                    match matcher.match_type {
                        tsdb_blockset::MatchType::Equal => value == matcher.value,
                        tsdb_blockset::MatchType::NotEqual => value != matcher.value,
                        // Regex kinds were refused above; `false` here keeps the filter
                        // total without pretending to match.
                        tsdb_blockset::MatchType::Regex | tsdb_blockset::MatchType::NotRegex => {
                            false
                        }
                    }
                })
            })
            .cloned()
            .collect();
        let _ = hints;
        Ok(MemoryCursor { series, index: 0 })
    }
}

/// Builds the source for one phase.
///
/// # Errors
///
/// A reason string when the phase carries data this build cannot read: a native histogram, or
/// a selector the parser will not accept.
fn source_of(phase: &Phase) -> std::result::Result<MemorySource, String> {
    if let Some(reason) = &phase.unsupported {
        return Err(reason.clone());
    }
    let mut series = Vec::new();
    for (index, entry) in phase.series.iter().enumerate() {
        let mut labels: Vec<(String, String)> = Vec::new();
        let parsed = parse(&entry.selector).map_err(|error| format!("selector: {error}"))?;
        let tsdb_promql::syntax::expr::ExprKind::VectorSelector(selector) = &parsed.kind else {
            return Err(format!("not a selector: {}", entry.selector));
        };
        for matcher in &selector.matchers {
            labels.push((matcher.name.clone(), matcher.value.clone()));
        }
        let mut samples = Vec::new();
        for (offset, sample) in &entry.samples {
            match sample {
                FixtureSample::Float(value) => {
                    samples.push(Sample::float(*offset, *value));
                }
                FixtureSample::Histogram(_) => {
                    return Err("native histogram sample".to_string());
                }
            }
        }
        labels.sort();
        series.push(SeriesSamples {
            id: tsdb_promql::source::SeriesId::new(index as u64),
            labels: Labels::from_pairs(labels).map_err(|error| error.to_string())?,
            samples,
        });
    }
    Ok(MemorySource { series })
}

enum Outcome {
    Pass,
    Wrong(String),
    Blocked(String),
}

/// Runs one case through the new pipeline.
/// Why the legacy path skipped this case, if it did.
///
/// The same two checks `conformance::run_case` makes, stated here rather than reached for:
/// a reason that travels with the case or with its phase outranks everything.
fn blocked_reason(file: &TestFile, case: &TestCase) -> Option<String> {
    if let Some(reason) = &case.unsupported {
        return Some(reason.clone());
    }
    file.phases
        .get(case.phase)
        .and_then(|phase| phase.unsupported.clone())
}

fn run_case(file: &TestFile, case: &TestCase) -> Outcome {
    if let Some(reason) = blocked_reason(file, case) {
        return Outcome::Blocked(reason);
    }
    let phase = &file.phases[case.phase];
    let source = match source_of(phase) {
        Ok(source) => source,
        Err(reason) => return Outcome::Blocked(reason),
    };

    let expression = parse(&case.expression)
        .map_err(|error| error.to_string())
        .map(|expr| match case.kind {
            CaseKind::Instant { at_ms } => (expr, QueryParams::instant(at_ms, 300_000), at_ms),
            CaseKind::Range {
                start_ms,
                end_ms,
                step_ms,
            } => (
                expr,
                QueryParams::range(start_ms, end_ms, step_ms, 300_000),
                end_ms,
            ),
        });
    let (expression, params, at_ms) = match expression {
        Ok(parts) => parts,
        Err(reason) => return Outcome::Blocked(reason),
    };
    if case.expect_fail {
        // A case that must fail is settled by the analyser, not by the executor.
        return match Analyzer.analyze(&expression, params) {
            Err(_) => Outcome::Pass,
            Ok(_) => Outcome::Wrong("expected the query to fail, but it analysed".to_string()),
        };
    }
    let shape = match case.kind {
        CaseKind::Instant { .. } => Shape::Instant { at_ms },
        CaseKind::Range { .. } => Shape::Matrix,
    };
    let result = Analyzer
        .analyze(&expression, params)
        .map_err(|error| error.to_string())
        .and_then(|analysed| {
            Executor
                .execute_query(&analysed, &source, shape)
                .map_err(|error| error.to_string())
        });
    match result {
        Ok(result) => compare(&result, case, at_ms),
        Err(reason) => Outcome::Blocked(reason),
    }
}

/// Compares a result against the case's expectations, label by label.
fn compare(result: &QueryResult, case: &TestCase, at_ms: i64) -> Outcome {
    let mut actual: BTreeMap<String, Vec<Option<f64>>> = BTreeMap::new();
    match result {
        QueryResult::Instant { series, .. } => {
            for entry in series {
                actual.insert(canonical(&entry.labels), vec![Some(entry.value)]);
            }
        }
        QueryResult::Matrix { series } => {
            for entry in series {
                let mut column = Vec::new();
                let CaseKind::Range {
                    start_ms,
                    end_ms,
                    step_ms,
                } = case.kind
                else {
                    return Outcome::Wrong("a matrix from an instant query".to_string());
                };
                let mut step = start_ms;
                let mut index = 0;
                while step <= end_ms {
                    let value = entry
                        .points
                        .iter()
                        .find(|(timestamp, _)| *timestamp == step)
                        .map(|(_, value)| *value);
                    let _ = index;
                    column.push(value);
                    index += 1;
                    step += step_ms;
                }
                actual.insert(canonical(&entry.labels), column);
            }
        }
        QueryResult::Scalar { value, .. } => {
            actual.insert("{}".to_string(), vec![Some(*value)]);
        }
    }
    let _ = at_ms;

    let mut expected: BTreeMap<String, Vec<Option<f64>>> = BTreeMap::new();
    for (labels, expectation) in &case.expected {
        match expectation {
            Expected::Value(value) => {
                expected.insert(labels.clone(), vec![Some(*value)]);
            }
            Expected::Series(values) => {
                expected.insert(labels.clone(), values.clone());
            }
        }
    }

    if actual == expected {
        return Outcome::Pass;
    }
    let missing: Vec<&String> = expected.keys().filter(|key| !actual.contains_key(*key)).collect();
    let extra: Vec<&String> = actual.keys().filter(|key| !expected.contains_key(*key)).collect();
    if missing.is_empty() && extra.is_empty() {
        Outcome::Wrong("values differ".to_string())
    } else {
        Outcome::Wrong(format!(
            "{} missing, {} unexpected",
            missing.len(),
            extra.len()
        ))
    }
}

fn canonical(labels: &[(String, String)]) -> String {
    labels
        .iter()
        .map(|(name, value)| format!("{name}=\"{value}\""))
        .collect::<Vec<_>>()
        .join(",")
}

fn main() {
    let mut arguments = std::env::args().skip(1);
    let Some(dir) = arguments.next().or_else(|| std::env::var("PROMQL_CONFORMANCE_DIR").ok())
    else {
        eprintln!("usage: pipeline_probe <testdata dir> [--all] [--report <json>]");
        std::process::exit(2);
    };
    let all = std::env::args().any(|argument| argument == "--all");
    let report_path = std::env::args()
        .position(|argument| argument == "--skipped")
        .and_then(|index| std::env::args().nth(index + 1))
        .unwrap_or_else(|| "target/skipped.tsv".to_string());
    let skipped = skipped_from_report(&report_path);
    if skipped.is_empty() && !all {
        eprintln!(
            "{report_path}: no skipped cases; write it from the conformance report, or pass --all"
        );
        std::process::exit(2);
    }
    let dir = PathBuf::from(dir);
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("read the testdata directory")
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            (path.extension()? == "test").then_some(path)
        })
        .collect();
    files.sort();

    let mut totals: HashMap<&str, usize> = HashMap::new();
    let mut blocked_by_cause: BTreeMap<String, usize> = BTreeMap::new();
    let mut wrong_examples: Vec<String> = Vec::new();
    let mut wrong_dump: Vec<String> = Vec::new();
    let mut passed_examples: Vec<String> = Vec::new();
    let mut considered = 0usize;

    for path in &files {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let text = std::fs::read_to_string(path).expect("read a test file");
        let Ok(file) = parse_test_file(&name, &text) else {
            continue;
        };
        for case in &file.cases {
            if !all
                && !skipped.contains(&(name.clone(), case.expression.clone()))
                && !skipped.iter().any(|(file, case_text)| {
                    file == &name && case_text.ends_with(&case.expression)
                })
            {
                continue;
            }
            considered += 1;
            match run_case(&file, case) {
                Outcome::Pass => {
                    *totals.entry("pass").or_insert(0) += 1;
                    if passed_examples.len() < 10 {
                        passed_examples.push(format!("{name}:{} {}", case.line, case.expression));
                    }
                }
                Outcome::Wrong(reason) => {
                    *totals.entry("wrong").or_insert(0) += 1;
                    if wrong_examples.len() < 10 {
                        wrong_examples
                            .push(format!("{name}:{} {} — {reason}", case.line, case.expression));
                    }
                    wrong_dump.push(format!("{name}\t{}\t{}\t{reason}", case.line, case.expression));
                }
                Outcome::Blocked(reason) => {
                    *totals.entry("blocked").or_insert(0) += 1;
                    *blocked_by_cause.entry(cause_of(&reason)).or_insert(0) += 1;
                }
            }
        }
    }

    println!(
        "pipeline probe ({})",
        if all {
            "every case"
        } else {
            "cases the legacy path skipped"
        }
    );
    println!("considered: {considered}");
    for key in ["pass", "wrong", "blocked"] {
        println!("  {key:8} {}", totals.get(key).copied().unwrap_or(0));
    }
    if !passed_examples.is_empty() {
        println!("\nnow passing, by example:");
        for example in &passed_examples {
            println!("  {example}");
        }
    }
    if !wrong_examples.is_empty() {
        println!("\nwrong, by example:");
        for example in &wrong_examples {
            println!("  {example}");
        }
    }
    let dump_path = "target/wrong.tsv";
    if std::fs::write(dump_path, wrong_dump.join("\n") + "\n").is_ok() {
        println!("\nevery wrong case written to {dump_path}");
    }
    println!("\nblocked, by cause:");
    let mut causes: Vec<(String, usize)> = blocked_by_cause.into_iter().collect();
    causes.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    for (cause, count) in causes.iter().take(12) {
        println!("  {count:5}  {cause}");
    }
}

/// The cases the legacy path reported as skipped, as `(file, expression)`.
///
/// Read from a tab-separated file rather than parsed out of the conformance JSON: the JSON is
/// a report for humans, and writing a second parser for it inside a measurement tool would
/// give the crate a schema it does not need. `target/skipped.tsv` is produced with one line of
/// Python from the report, and this reads it.
fn skipped_from_report(path: &str) -> std::collections::HashSet<(String, String)> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Default::default();
    };
    text.lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(file, case)| (file.trim().to_string(), case.trim().to_string()))
        .collect()
}

/// A coarse cause for a blocked case, for grouping.
fn cause_of(reason: &str) -> String {
    let reason = reason.to_ascii_lowercase();
    if reason.contains("histogram") {
        return "native histogram data or expectation".to_string();
    }
    if reason.contains("unsupported") && reason.contains("()") {
        return format!("refused: {}", reason.split_whitespace().take(6).collect::<Vec<_>>().join(" "));
    }
    if reason.contains("parse") || reason.contains("expected") {
        return "parse".to_string();
    }
    if reason.contains("unsupported") {
        return "refused by the analyser or builder".to_string();
    }
    "other".to_string()
}
