//! The corpus parse gate (TSDB-25).
//!
//! `tests/data/corpus-parse-gate.json` holds the 763 expressions the official corpus
//! needs and the pinned `promql-rs` parser could not read — taken from
//! `target/parser-failures.txt` on 2026-12-07 and frozen here, because a gate that reads
//! an uncommitted file is not a gate.
//!
//! # What "success" means here
//!
//! Not "every expression parses". A valid expression this build refuses on purpose is a
//! *skip*, not a failure, and pretending otherwise would turn the conformance report into
//! a lie. The gate therefore has two halves:
//!
//! 1. **No expression may produce a syntax error.** Every one must either parse or be
//!    refused with `Unsupported`, naming the ticket that will lift it. A corpus
//!    expression the front end calls malformed is a bug in the front end — that is the
//!    99% target in the story, and today it is 100%.
//! 2. **The number that parses may only go up.** It is 562 today; the constant below is a
//!    ratchet, and fixing a gap means raising it in the same commit.
//!
//! The gate is deliberately not "the corpus still passes": the corpus verdict comes from
//! the conformance runner, which still parses through the legacy path until the swap.
//! This file watches the front end itself.

#![cfg(feature = "syntax")]

use serde_json::Value;
use tsdb_promql::syntax;

/// How many of the 763 expressions the front end parses today.
///
/// Raise this when a gap closes. Lowering it is a regression, and the test will say so.
const PARSED_BASELINE: usize = 562;

/// The size of the frozen set. A shorter file means entries were lost, not fixed.
const EXPRESSION_COUNT: usize = 763;

enum Outcome {
    Parsed,
    Unsupported(String),
    /// A syntax error: the only outcome that is never acceptable.
    Malformed(String),
}

fn load(text: &str) -> Result<Vec<String>, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| format!("gate file is not valid JSON: {error}"))?;
    let declared = value
        .get("provenance")
        .and_then(|provenance| provenance.get("expressions"))
        .and_then(Value::as_u64)
        .ok_or("gate file has no `provenance.expressions`; it cannot say how many it holds")?;
    let expressions = value
        .get("expressions")
        .and_then(Value::as_array)
        .ok_or("gate file has no `expressions` array")?;
    if expressions.is_empty() {
        return Err("gate file has no expressions; an empty gate passes every check".into());
    }
    if expressions.len() as u64 != declared {
        return Err(format!(
            "gate file declares {declared} expressions but holds {}",
            expressions.len()
        ));
    }
    expressions
        .iter()
        .map(|entry| {
            entry
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| "gate file contains a non-string expression".to_string())
        })
        .collect()
}

fn classify(expression: &str) -> Outcome {
    match syntax::parse(expression) {
        Ok(_) => Outcome::Parsed,
        Err(error) if error.is_unsupported() => Outcome::Unsupported(error.to_string()),
        Err(error) => Outcome::Malformed(error.to_string()),
    }
}

fn gate_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/corpus-parse-gate.json")
}

#[test]
fn the_gate_file_is_intact() {
    let text = std::fs::read_to_string(gate_path()).expect("the gate file is committed");
    let expressions = load(&text).expect("gate loads");
    assert_eq!(
        expressions.len(),
        EXPRESSION_COUNT,
        "the frozen set changed size; entries were lost or added without saying why"
    );
}

#[test]
fn no_corpus_expression_is_reported_as_malformed() {
    let text = std::fs::read_to_string(gate_path()).expect("the gate file is committed");
    let expressions = load(&text).expect("gate loads");

    let mut malformed = Vec::new();
    for expression in &expressions {
        if let Outcome::Malformed(reason) = classify(expression) {
            malformed.push((expression, reason));
        }
    }

    assert!(
        malformed.is_empty(),
        "{} of {} corpus expressions are reported as syntax errors. A valid expression \
         this build cannot read must be `Unsupported` (and skipped by the conformance \
         runner), not a mistake by the caller:\n{}",
        malformed.len(),
        expressions.len(),
        malformed
            .iter()
            .map(|(expression, reason)| format!("  {expression:?}\n    -> {reason}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn the_number_that_parses_never_goes_down() {
    let text = std::fs::read_to_string(gate_path()).expect("the gate file is committed");
    let expressions = load(&text).expect("gate loads");

    let mut parsed = 0usize;
    let mut unsupported = 0usize;
    let mut by_ticket: std::collections::BTreeMap<String, usize> = Default::default();
    for expression in &expressions {
        match classify(expression) {
            Outcome::Parsed => parsed += 1,
            Outcome::Unsupported(reason) => {
                unsupported += 1;
                // The message names the ticket that will lift the refusal.
                let ticket = reason
                    .split("Jira ")
                    .nth(1)
                    .map(|rest| rest.trim_end_matches(')').to_string())
                    .unwrap_or_else(|| "unnamed".to_string());
                *by_ticket.entry(ticket).or_default() += 1;
            }
            Outcome::Malformed(_) => {}
        }
    }

    println!(
        "{} frozen expressions: {parsed} parsed, {unsupported} unsupported",
        expressions.len()
    );
    for (ticket, count) in &by_ticket {
        println!("  {count:4} waiting on {ticket}");
    }

    assert!(
        parsed >= PARSED_BASELINE,
        "only {parsed} expressions parse, the baseline is {PARSED_BASELINE}. A grammar \
         change that reduces coverage is a regression even if every case still 'handles' \
         the input."
    );
}

#[test]
fn a_broken_gate_file_is_an_error_not_a_pass() {
    let cases = [
        ("", "JSON"),
        ("{}", "provenance"),
        (r#"{"provenance": {"expressions": 3}}"#, "expressions"),
        (r#"{"provenance": {"expressions": 2}, "expressions": ["1"]}"#, "declares"),
        (
            r#"{"provenance": {"expressions": 1}, "expressions": []}"#,
            "no expressions",
        ),
        (
            r#"{"provenance": {"expressions": 1}, "expressions": [1]}"#,
            "non-string",
        ),
    ];
    for (text, expected) in cases {
        let error = load(text).expect_err(text);
        assert!(
            error.contains(expected),
            "{text:?}: expected {expected:?} in {error:?}"
        );
    }
}

#[test]
fn every_unsupported_expression_names_the_ticket_that_lifts_it() {
    // An `Unsupported` without a ticket is not a skip, it is a shrug: nobody can tell
    // whether it is a flag, a function, or a bug. The gate checks the shape of the
    // message, which is the only contract the refusal has.
    let text = std::fs::read_to_string(gate_path()).expect("the gate file is committed");
    let expressions = load(&text).expect("gate loads");

    for expression in &expressions {
        if let Outcome::Unsupported(reason) = classify(expression) {
            assert!(
                reason.contains("Jira TSDB-"),
                "{expression:?} is unsupported but names no ticket: {reason}"
            );
        }
    }
}
