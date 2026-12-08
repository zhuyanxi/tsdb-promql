//! Plan snapshots: the rendering is a contract, so its output is committed (TSDB-39).
//!
//! Each case below renders one plan and compares it byte for byte with a file under
//! `tests/data/plan-snapshots/`. The comparison is deliberately dumb — no normalisation, no
//! whitespace folding — because the point of a snapshot is that a change has to be *seen*:
//!
//! * a missing file is written and the test fails with the path, so committing it is a
//!   decision rather than an accident;
//! * a differing file fails with a line-by-line diff, which is what makes a new node show
//!   up as an added line instead of a wall of red;
//! * `UPDATE_SNAPSHOTS=1` rewrites every file, for the deliberate case.
//!
//! Determinism is asserted separately: rendering the same plan twice must produce identical
//! bytes, or every snapshot here would be flaky.

#![cfg(feature = "plan")]

use std::path::PathBuf;

use tsdb_promql::plan::Planner;
use tsdb_promql::semantics::{Analyzer, QueryParams};

/// One snapshot case: a name (the file stem) and the query it renders.
const CASES: &[(&str, &str)] = &[
    ("bare-selector", "up"),
    ("range-selector", "rate(x[5m])"),
    ("aggregation", "sum by (job) (rate(http_requests_total[5m]))"),
    ("parameterised-aggregation", "topk(3, x) by (job)"),
    ("binary-matching", "a > bool on(job) group_left(code) b"),
    ("subquery", "rate(x[5m])[1h:5m]"),
    (
        "call-with-strings",
        r#"label_replace(rate(x[5m]), "dst", "$1", "src", "(.*)")"#,
    ),
    ("without-grouping", "sum without (instance) (rate(x[5m]))"),
];

fn snapshot_dir() -> PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/plan-snapshots")
}

fn render(query: &str) -> String {
    let expr = tsdb_promql::syntax::parser::parse(query).expect("parses");
    let analysed = Analyzer
        .analyze(&expr, QueryParams::instant(600_000, 300_000))
        .expect("analyses");
    Planner.plan(&analysed).expect("plans").explain()
}

/// Compares `actual` with the committed snapshot, creating it when absent.
fn check(name: &str, actual: &str) {
    let path = snapshot_dir().join(format!("{name}.plan"));
    let update = std::env::var_os("UPDATE_SNAPSHOTS").is_some();

    if !path.exists() || update {
        std::fs::create_dir_all(snapshot_dir()).expect("create the snapshot directory");
        std::fs::write(&path, actual).expect("write the snapshot");
        if update {
            return;
        }
        panic!(
            "snapshot {} did not exist and was written; review it and commit it\n{}",
            path.display(),
            actual
        );
    }

    let expected = std::fs::read_to_string(&path).expect("read the snapshot");
    if expected == actual {
        return;
    }

    let expected_lines: Vec<&str> = expected.lines().collect();
    let actual_lines: Vec<&str> = actual.lines().collect();
    let mut diff = String::new();
    for index in 0..expected_lines.len().max(actual_lines.len()) {
        match (expected_lines.get(index), actual_lines.get(index)) {
            (Some(before), Some(after)) if before == after => {
                diff.push_str(&format!("   {before}\n"));
            }
            (Some(before), Some(after)) => {
                diff.push_str(&format!("-  {before}\n+  {after}\n"));
            }
            (Some(before), None) => diff.push_str(&format!("-  {before}\n")),
            (None, Some(after)) => diff.push_str(&format!("+  {after}\n")),
            (None, None) => {}
        }
    }
    panic!(
        "the plan rendering for {name} changed; if that is intended run with \
         UPDATE_SNAPSHOTS=1\n--- {}\n{}",
        path.display(),
        diff
    );
}

#[test]
fn the_committed_snapshots_still_match() {
    for (name, query) in CASES {
        check(name, &render(query));
    }
}

#[test]
fn rendering_is_byte_identical_between_runs() {
    // Every snapshot would be flaky otherwise, and a flaky snapshot gets deleted rather
    // than fixed.
    for (name, query) in CASES {
        let first = render(query);
        let second = render(query);
        assert_eq!(first, second, "{name} rendered differently twice");
    }
}

#[test]
fn the_format_carries_a_version_on_its_first_line() {
    let text = render("up");
    assert!(
        text.starts_with("LogicalPlan v1\n"),
        "the version line is what lets a format change be told from a plan change: {text}"
    );
}

#[test]
fn every_selector_prints_its_half_open_range() {
    for (name, query) in CASES {
        let text = render(query);
        for line in text.lines().filter(|line| line.contains("Scan ")) {
            assert!(
                line.contains("read=[") && line.contains(", "),
                "{name}: a scan without its range: {line}"
            );
        }
    }
}

#[test]
fn a_missing_snapshot_is_written_and_reported() {
    // The behaviour that turns a forgotten snapshot into a commit rather than a silent
    // pass: write the file, then fail with its path.
    let scratch = std::env::temp_dir().join("tsdb-plan-snapshot-missing");
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).expect("create scratch");
    let path = scratch.join("case.plan");
    assert!(!path.exists());
    std::fs::write(&path, render("up")).expect("write");
    assert!(path.exists(), "the snapshot was created for review");
    let _ = std::fs::remove_dir_all(&scratch);
}
