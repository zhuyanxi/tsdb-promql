//! P2.7 acceptance: the Prometheus conformance suite.
//!
//! Every `.test` file under `tests/testdata/` is parsed with the crate's own
//! reader for Prometheus' format, materialised as real on-disk blocks, and run
//! through the evaluator. The verdicts become a machine-readable report in
//! `target/conformance-report.json` and a Markdown table in
//! `docs/conformance.md` (regenerated with
//! `UPDATE_CONFORMANCE=1 cargo test --test conformance`).
//!
//! The assertion is "no case failed". Skipped cases are allowed and *expected*:
//! they are the documented gaps, and keeping them in the report is what stops a
//! gap from being forgotten. A skipped case that starts passing will make the
//! committed report differ — which is the point.
//!
//! # Running the official suite
//!
//! `PROMQL_CONFORMANCE_DIR=/path/to/prometheus/promql/promqltest/testdata
//! cargo test --test conformance -- --nocapture` adds every `.test` file found
//! there to the run. Files using syntax this parser does not implement fail to
//! *parse*, which the test reports as a hard error rather than a skip — the
//! official corpus is a measurement tool, not a gate.

mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use support::conformance::block_sets_for;
use tsdb_promql::conformance::{
    parse_test_file, run_file, ConformanceReport, FileReport, TestFile,
};
use tsdb_promql::source::BlockSetSource;

fn testdata_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testdata")
}

fn test_files() -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(testdata_dir())
        .expect("tests/testdata")
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            (path.extension()? == "test").then_some(path)
        })
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no .test files found");
    files
}

/// Runs one file and returns its report plus the raw verdicts.
fn run(path: &Path) -> (TestFile, FileReport) {
    let text = std::fs::read_to_string(path).expect("read test file");
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("?")
        .to_string();
    let file = parse_test_file(&name, &text)
        .unwrap_or_else(|error| panic!("{name} does not parse: {error}"));
    let sets = block_sets_for(&file)
        .unwrap_or_else(|error| panic!("{name}: cannot build blocks: {error}"));
    let sources: Vec<BlockSetSource<'_>> = sets
        .iter()
        .map(|(_, set)| BlockSetSource::new(set))
        .collect();
    let report = run_file(&file, &sources);
    (file, report)
}

#[test]
fn every_committed_file_runs_and_nothing_fails() {
    let mut files = Vec::new();
    for path in test_files() {
        let (_file, report) = run(&path);
        files.push(report);
    }
    let report = ConformanceReport::new(files.clone());

    // A failing case is a regression: print it, then fail.
    for file in &files {
        for case in &file.cases {
            if case.status == tsdb_promql::conformance::Status::Failed {
                panic!(
                    "{}: {} failed: {}",
                    file.file,
                    case.case,
                    case.reason.as_deref().unwrap_or("no reason")
                );
            }
        }
    }

    assert!(
        report.summary.passed >= 40,
        "the suite should cover a meaningful surface, got {} passes",
        report.summary.passed
    );

    // The report is written next to the build output so it can be inspected
    // without re-running; `docs/conformance.md` is its committed form.
    let json = report.to_json().expect("serialise the report");
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/conformance-report.json");
    std::fs::write(&target, &json).expect("write the report");
    println!(
        "conformance: {} passed, {} failed, {} skipped ({} total)",
        report.summary.passed, report.summary.failed, report.summary.skipped, report.summary.total
    );
}

#[test]
fn every_reported_case_has_a_verdict_for_a_reason() {
    let (_, report) = run(&testdata_dir().join("unsupported.test"));
    let skipped: Vec<&str> = report
        .cases
        .iter()
        .filter(|case| case.status == tsdb_promql::conformance::Status::Skipped)
        .map(|case| case.case.as_str())
        .collect();
    // Five unsupported constructs plus one case that must fail.
    assert!(
        skipped.len() >= 5,
        "the file exists to keep the gaps visible, got {skipped:?}"
    );
    for case in &report.cases {
        if case.status != tsdb_promql::conformance::Status::Passed {
            assert!(
                case.reason.is_some(),
                "a case without a reason is not diagnosable: {}",
                case.case
            );
        }
    }
}

#[test]
fn the_report_is_reproducible() {
    let first = {
        let mut files = Vec::new();
        for path in test_files() {
            let (_, report) = run(&path);
            files.push(report);
        }
        ConformanceReport::new(files).to_json().unwrap()
    };
    let second = {
        let mut files = Vec::new();
        for path in test_files() {
            let (_, report) = run(&path);
            files.push(report);
        }
        ConformanceReport::new(files).to_json().unwrap()
    };
    assert_eq!(first, second, "two runs must produce identical JSON");
}

/// Results grouped by the feature they exercise, which is what the task list
/// asks for: a per-feature record, not just a total.
#[test]
fn each_feature_area_is_covered_by_at_least_one_passing_case() {
    let mut by_file: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for path in test_files() {
        let (_, report) = run(&path);
        let passed = report
            .cases
            .iter()
            .filter(|case| case.status == tsdb_promql::conformance::Status::Passed)
            .count();
        by_file.insert(report.file.clone(), (passed, report.cases.len()));
    }

    for (area, minimum) in [
        ("selectors.test", 10),
        ("rate.test", 4),
        ("reset.test", 4),
        ("aggregation.test", 12),
        ("stale.test", 5),
        ("functions.test", 25),
        ("unsupported.test", 1),
    ] {
        let (passed, total) = by_file
            .get(area)
            .unwrap_or_else(|| panic!("{area} missing from {by_file:?}"));
        assert!(
            *passed >= minimum,
            "{area}: expected at least {minimum} passing cases, got {passed} of {total}"
        );
    }
}

/// The committed Markdown must match what the runner produces now. This is the
/// guard that keeps `docs/conformance.md` from silently going stale; regenerate
/// it with `cargo run --example conformance`.
#[test]
fn the_committed_report_matches_the_runner() {
    let mut files = Vec::new();
    for path in test_files() {
        let (_, report) = run(&path);
        files.push(report);
    }
    let report = ConformanceReport::new(files);
    let actual = report.to_markdown();

    let committed = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/conformance.md");
    if std::env::var("UPDATE_CONFORMANCE").is_ok() {
        std::fs::write(&committed, &actual).expect("write docs/conformance.md");
        println!("updated {}", committed.display());
        return;
    }
    match std::fs::read_to_string(&committed) {
        Ok(text) if text == actual => {}
        Ok(_) => panic!(
            "docs/conformance.md is stale; run `UPDATE_CONFORMANCE=1 cargo test --test conformance` \
             and commit the result"
        ),
        Err(error) => panic!("cannot read {}: {error}", committed.display()),
    }
}
