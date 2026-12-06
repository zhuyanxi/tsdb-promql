//! Runs the official Prometheus `promqltest/testdata` corpus and reports where
//! the gaps actually are.
//!
//! This is a measurement tool, not a test: it answers "how much of Prometheus'
//! own suite does this crate reproduce", with the numerator and the denominator
//! both stated. It refuses to guess — a file that cannot be parsed is reported as
//! unparsed with its `eval` count, so the coverage number cannot be inflated by
//! silently dropping the hard files.
//!
//! ```sh
//! # point it at a Prometheus checkout
//! PROMQL_CONFORMANCE_DIR=/path/to/prometheus/promql/promqltest/testdata \
//!   cargo run --release --example official_conformance
//! ```
//!
//! Writes `target/official-conformance.json` (every case) and prints a summary
//! with the failure and skip reasons grouped by cause.

#[path = "../tests/support/mod.rs"]
mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use support::conformance::block_sets_for;
use tsdb_promql::conformance::{parse_test_file, run_file, ConformanceReport, Status};
use tsdb_promql::source::BlockSetSource;

fn main() {
    let Some(dir) = std::env::args().nth(1).or_else(|| {
        std::env::var("PROMQL_CONFORMANCE_DIR").ok()
    }) else {
        eprintln!(
            "usage: official_conformance <testdata dir>\n       \
             or set PROMQL_CONFORMANCE_DIR"
        );
        std::process::exit(2);
    };
    let dir = PathBuf::from(dir);
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", dir.display()))
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            (path.extension()? == "test").then_some(path)
        })
        .collect();
    files.sort();
    if files.is_empty() {
        eprintln!("{}: no .test files", dir.display());
        std::process::exit(2);
    }

    let mut parsed_reports = Vec::new();
    let mut unparsed: Vec<(String, String, usize)> = Vec::new();
    let mut per_file: Vec<(String, ConformanceReport)> = Vec::new();
    let mut total_evals = 0usize;

    for path in &files {
        let name = file_name(path);
        let text = std::fs::read_to_string(path).expect("read test file");
        total_evals += count_evals(&text);

        let file = match parse_test_file(&name, &text) {
            Ok(file) => file,
            Err(error) => {
                unparsed.push((name, error.to_string(), count_evals(&text)));
                continue;
            }
        };
        let sets = match block_sets_for(&file) {
            Ok(sets) => sets,
            Err(error) => {
                unparsed.push((name, format!("cannot build blocks: {error}"), count_evals(&text)));
                continue;
            }
        };
        let sources: Vec<BlockSetSource<'_>> = sets
            .iter()
            .map(|(_, set)| BlockSetSource::new(set))
            .collect();
        let report = run_file(&file, &sources);
        let summary = ConformanceReport::new(vec![report.clone()]);
        per_file.push((name, summary));
        parsed_reports.push(report);
    }

    let report = ConformanceReport::new(parsed_reports);

    // ---- summary
    println!("# Official PromQL conformance\n");
    println!(
        "{} files, {} parsed, {} unparsed; {} `eval` blocks in the corpus.\n",
        files.len(),
        files.len() - unparsed.len(),
        unparsed.len(),
        total_evals
    );
    println!("| Passed | Failed | Skipped | Cases run | Coverage |");
    println!("|---:|---:|---:|---:|---:|");
    println!(
        "| {} | {} | {} | {} | {:.1}% |",
        report.summary.passed,
        report.summary.failed,
        report.summary.skipped,
        report.summary.total,
        report.summary.total as f64 / total_evals as f64 * 100.0
    );

    // ---- per file
    println!("\n## Per file\n");
    println!("| File | Parsed | Passed | Failed | Skipped | Used |");
    println!("|---|---|---:|---:|---:|---:|");
    for (name, summary) in &per_file {
        println!(
            "| `{name}` | yes | {} | {} | {} | {} |",
            summary.summary.passed, summary.summary.failed, summary.summary.skipped, summary.summary.total
        );
    }
    for (name, reason, evals) in &unparsed {
        println!("| `{name}` | **no** | - | - | - | {evals} not run ({}) |", short(reason));
    }

    // ---- which stage refused, before which reason
    println!("\n## Non-passing cases by cause\n");
    println!("| Cause | Cases |");
    println!("|---|---:|");
    for (category, count) in &report.categories {
        println!("| {category} | {count} |");
    }

    // ---- where the gap is
    let skips = group_by_cause(&report, Status::Skipped);
    let failures = group_by_cause(&report, Status::Failed);

    println!("\n## Why cases were skipped\n");
    println!("| Cause | Cases |");
    println!("|---|---:|");
    for (cause, count) in &skips {
        println!("| {cause} | {count} |");
    }

    println!("\n## Why cases failed\n");
    println!("| Cause | Cases |");
    println!("|---|---:|");
    if failures.is_empty() {
        println!("| none | 0 |");
    }
    for (cause, count) in &failures {
        println!("| {} | {count} |", escape(cause));
    }

    // ---- unparsed files
    if !unparsed.is_empty() {
        println!("\n## Files that could not be parsed\n");
        println!("| File | Reason |");
        println!("|---|---|");
        for (name, reason, _) in &unparsed {
            println!("| `{name}` | {} |", escape(&short(reason)));
        }
    }

    // ---- machine-readable
    let json = serde_json::json!({
        "corpus": {
            "files": files.len(),
            "parsed": files.len() - unparsed.len(),
            "unparsed": unparsed.len(),
            "eval_blocks": total_evals,
        },
        "summary": report.summary,
        "files": report.files,
        "unparsed": unparsed.iter().map(|(name, reason, evals)| serde_json::json!({
            "file": name,
            "reason": reason,
            "eval_blocks": evals,
        })).collect::<Vec<_>>(),
    });
    // The expressions the pinned parser rejects, one per line: the input for
    // evaluating a replacement parser (`docs/parser-decision.md` §6).
    let failures: Vec<String> = report
        .files
        .iter()
        .flat_map(|file| file.cases.iter())
        .filter(|case| {
            case.status == Status::Skipped
                && case
                    .reason
                    .as_deref()
                    .is_some_and(|reason| reason.starts_with("promql-rs cannot parse"))
        })
        .map(|case| {
            case.case
                .split_once(": ")
                .map(|(_, expression)| expression)
                .unwrap_or(&case.case)
                .to_string()
        })
        .collect();
    let unique: std::collections::BTreeSet<&String> = failures.iter().collect();
    let unparsable = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/parser-failures.txt");
    std::fs::write(
        &unparsable,
        unique
            .iter()
            .map(|expression| expression.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .expect("write parser failures");
    println!("parser failures: {} unique expressions -> {}", unique.len(), unparsable.display());

    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/official-conformance.json");
    std::fs::write(&target, serde_json::to_string_pretty(&json).expect("serialise"))
        .expect("write report");
    println!("\nwritten {}", target.display());
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("?")
        .to_string()
}

/// Number of `eval` blocks, used as the denominator for coverage.
fn count_evals(text: &str) -> usize {
    text.lines()
        .filter(|line| {
            let line = line.trim_start();
            line.starts_with("eval ") || line.starts_with("eval_fail ") || line.starts_with("eval_")
        })
        .count()
}

/// Groups case reasons by cause, most frequent first.
fn group_by_cause(report: &ConformanceReport, status: Status) -> Vec<(String, usize)> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for file in &report.files {
        for case in &file.cases {
            if case.status != status {
                continue;
            }
            let reason = case.reason.as_deref().unwrap_or("no reason");
            *counts.entry(category(reason)).or_default() += 1;
        }
    }
    let mut rows: Vec<(String, usize)> = counts.into_iter().collect();
    rows.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    rows
}

/// Collapses a reason into a stable category, so 300 different function names do
/// not become 300 rows.
fn category(reason: &str) -> String {
    if reason.starts_with("promql-rs cannot parse") {
        return "promql-rs cannot parse the syntax".to_string();
    }
    if let Some(rest) = reason.strip_prefix("unsupported PromQL feature: function ") {
        let name = rest.split(['(', ' ']).next().unwrap_or(rest);
        return format!("function `{name}()` not implemented");
    }
    if reason.starts_with("unsupported PromQL feature: binary operator") {
        return "binary operators not implemented".to_string();
    }
    if reason.starts_with("unsupported PromQL feature: subquery") {
        return "subqueries not implemented".to_string();
    }
    if reason.contains("histogram") {
        return "native histograms (data or expectation)".to_string();
    }
    if reason.starts_with("expected") || reason.starts_with("missing series") {
        return format!("value mismatch: {}", short(reason));
    }
    short(reason)
}

fn short(text: &str) -> String {
    let first_line = text.lines().next().unwrap_or("");
    if first_line.chars().count() > 90 {
        let mut out: String = first_line.chars().take(90).collect();
        out.push('…');
        out
    } else {
        first_line.to_string()
    }
}

fn escape(text: &str) -> String {
    text.replace('|', "\\|")
}
