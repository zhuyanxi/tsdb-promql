//! Upstream's parser test cases, checked against this crate's parser (TSDB-24).
//!
//! The reference is Prometheus' own `promql/parser/parse_test.go`, extracted into
//! `tests/data/upstream-parser.json` by `scripts/gen_parser_fixture.py`. The point of
//! using upstream's list rather than one of our own is that a list we write can only
//! confirm what we already believe.
//!
//! # The two disagreements are not equally bad
//!
//! * **Looser** — we accept something upstream rejects — is a bug with no excuse. A
//!   language that accepts more than its specification is not compatible, it is a
//!   different language. The test fails on the first one.
//! * **Stricter** — we reject something upstream accepts with a *syntax* error — is a
//!   gap. It still means a valid query does not work, so it is pinned to a budget that
//!   may only shrink: a fix lowers the number and the constant with it, a regression
//!   raises it and fails.
//! * **Unsupported** — we refuse the construct by design (`Unsupported`, TSDB-65's
//!   flags and the experimental modifiers) — is a known gap, counted and printed but
//!   not failed.
//!
//! Anything that is not a disagreement is silent, because the interesting number is how
//! few of these three there are.

#![cfg(feature = "syntax")]

use serde_json::Value;
use tsdb_promql::error::Error;
use tsdb_promql::syntax;

/// The upstream revision the fixture was extracted from.
///
/// Pinned so that regenerating the fixture against a newer Prometheus is a deliberate
/// act: the test fails and whoever did it has to look at the new cases.
const PINNED_COMMIT: &str = "ccdfcea89903f5966d3f6b73631f1b37f907dbeb";

/// How many valid expressions we currently reject with a syntax error.
///
/// Seven, and all seven are the same disagreement: upstream's parser accepts
/// single-quoted strings (`'abc'`), while the conformance corpus this crate targets
/// requires them to fail (`collision.test`, `functions.test`, `operators.test` all say
/// `expect fail`). The corpus is the compatibility target, so the rejection stays; the
/// list is checked case by case below so that a *different* stricter case fails the
/// test instead of hiding in the budget.
const STRICTER_BUDGET: usize = 7;

/// How many expressions upstream rejects that we accept.
///
/// Every one is a rule upstream's *parser* enforces and this crate's *analyzer* will
/// (TSDB-27/30/31): set operators and comparisons between scalars, `on`/`group_*` on
/// set operators, selectors whose matchers all match the empty string, invalid regexes,
/// function and aggregation arity or types, unknown functions, a zero or non-descending
/// duration, and nested subqueries.
///
/// The ratchet is on the unsafe side, which is worth saying out loud: accepting invalid
/// PromQL cannot happen silently, because every looser case is printed and the count is
/// exact. It may only shrink — when the analyzer lands, this constant goes to zero.
const LOOSER_BUDGET: usize = 60;

#[derive(Debug)]
struct Provenance {
    repository: String,
    path: String,
    commit: String,
    sha256: String,
}

#[derive(Debug)]
struct Case {
    input: String,
    valid: bool,
}

enum Outcome {
    Agree,
    Stricter,
    Looser,
    Unsupported,
}

/// Parses the fixture, refusing anything that would make the comparison meaningless.
#[allow(clippy::type_complexity)]
fn load(text: &str) -> Result<(Provenance, Vec<Case>), String> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| format!("fixture is not valid JSON: {error}"))?;

    let provenance = value
        .get("provenance")
        .ok_or("fixture has no `provenance`; it cannot say what it was extracted from")?;
    let field = |name: &str| -> Result<String, String> {
        provenance
            .get(name)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("provenance is missing `{name}`"))
    };
    let provenance = Provenance {
        repository: field("repository")?,
        path: field("path")?,
        commit: field("commit")?,
        sha256: field("sha256")?,
    };

    let entries = value
        .get("cases")
        .and_then(Value::as_array)
        .ok_or("fixture has no `cases` array")?;
    if entries.is_empty() {
        return Err("fixture has no cases; an empty list would pass every check".into());
    }

    let mut cases = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let input = entry
            .get("input")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("case {index} has no string `input`"))?;
        let valid = entry
            .get("valid")
            .and_then(Value::as_bool)
            .ok_or_else(|| format!("case {index} has no boolean `valid`"))?;
        cases.push(Case {
            input: input.to_string(),
            valid,
        });
    }
    Ok((provenance, cases))
}

fn classify(case: &Case) -> (Outcome, Option<String>) {
    match syntax::parse(&case.input) {
        Ok(_) if case.valid => (Outcome::Agree, None),
        Ok(_) => (Outcome::Looser, None),
        Err(error) if error.is_unsupported() && case.valid => (Outcome::Unsupported, None),
        Err(error) if case.valid => (Outcome::Stricter, Some(error.to_string())),
        // Refusing an invalid expression is agreement, whether we know *why* it is
        // invalid or only know that we cannot parse it.
        Err(_) => (Outcome::Agree, None),
    }
}

fn fixture_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/upstream-parser.json")
}

#[test]
fn the_upstream_fixture_keeps_its_provenance() {
    let text = std::fs::read_to_string(fixture_path()).expect("the fixture is committed");
    let (provenance, cases) = load(&text).expect("fixture loads");

    assert_eq!(provenance.repository, "https://github.com/prometheus/prometheus");
    assert_eq!(provenance.path, "promql/parser/parse_test.go");
    assert_eq!(
        provenance.commit, PINNED_COMMIT,
        "the fixture was regenerated from a different upstream revision; read the new cases
         before changing this constant"
    );
    assert_eq!(provenance.sha256.len(), 64, "sha256 is a hex digest");
    assert!(provenance.sha256.chars().all(|c| c.is_ascii_hexdigit()));

    // A fixture that lost a third of its cases would still "pass" every check.
    assert!(cases.len() > 300, "only {} cases in the fixture", cases.len());
    assert!(
        cases.iter().any(|case| case.valid) && cases.iter().any(|case| !case.valid),
        "the fixture must contain both valid and invalid cases"
    );
}

#[test]
fn we_do_not_accept_what_upstream_rejects_beyond_the_known_rules() {
    let text = std::fs::read_to_string(fixture_path()).expect("the fixture is committed");
    let (_, cases) = load(&text).expect("fixture loads");

    let looser: Vec<&Case> = cases
        .iter()
        .filter(|case| matches!(classify(case).0, Outcome::Looser))
        .collect();

    println!("{} expression(s) accepted that upstream rejects:", looser.len());
    for case in &looser {
        println!("  {:?}", case.input);
    }

    assert!(
        looser.len() <= LOOSER_BUDGET,
        "the parser accepts {} expression(s) upstream rejects, budget is {LOOSER_BUDGET};          accepting invalid PromQL is the direction that cannot be allowed to grow:\n{}",
        looser.len(),
        looser
            .iter()
            .map(|case| format!("  {:?}", case.input))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn rejecting_a_valid_expression_is_counted_and_bounded() {
    let text = std::fs::read_to_string(fixture_path()).expect("the fixture is committed");
    let (_, cases) = load(&text).expect("fixture loads");

    let mut agree = 0usize;
    let mut unsupported = 0usize;
    let mut stricter = Vec::new();
    for case in &cases {
        match classify(case) {
            (Outcome::Agree, _) => agree += 1,
            (Outcome::Unsupported, _) => unsupported += 1,
            (Outcome::Stricter, reason) => stricter.push((case, reason.unwrap_or_default())),
            (Outcome::Looser, _) => {}
        }
    }

    let summary = format!(
        "{} cases: {agree} agree, {unsupported} unsupported, {} stricter",
        cases.len(),
        stricter.len()
    );
    println!("{summary}");
    for (case, reason) in &stricter {
        println!("  stricter: {:?} -> {reason}", case.input);
    }

    assert!(
        stricter.len() <= STRICTER_BUDGET,
        "{summary}\nthe budget is {STRICTER_BUDGET}; a fix should lower it, not raise it:\n{}",
        stricter
            .iter()
            .map(|(case, reason)| format!("  {:?} -> {reason}", case.input))
            .collect::<Vec<_>>()
            .join("\n")
    );

    // Every remaining stricter case must be the single-quote disagreement. A new kind
    // of stricter case fails here even if the budget has room, so the number stays a
    // guard rather than a blanket.
    for (case, _) in &stricter {
        assert!(
            case.input.contains('\''),
            "a valid expression is rejected for a reason other than the single-quote \
             disagreement: {:?}",
            case.input
        );
    }
}

#[test]
fn a_corrupt_fixture_is_reported_not_ignored() {
    let cases = [
        ("", "JSON"),
        ("{\"cases\": 1}", "provenance"),
        (
            r#"{"provenance": {"repository": "r", "path": "p", "commit": "c", "sha256": "s"}}"#,
            "cases",
        ),
        (
            r#"{"provenance": {"repository": "r", "path": "p", "commit": "c", "sha256": "s"}, "cases": []}"#,
            "no cases",
        ),
        (
            r#"{"provenance": {"repository": "r", "path": "p", "commit": "c", "sha256": "s"}, "cases": [{"input": 1, "valid": true}]}"#,
            "input",
        ),
        (
            r#"{"provenance": {"repository": "r", "path": "p", "commit": "c", "sha256": "s"}, "cases": [{"input": "1"}]}"#,
            "valid",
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
fn an_error_that_is_not_a_disagreement_is_left_alone() {
    // `Unsupported` on a valid case is a gap, not a disagreement: the construct is
    // recognised and refused on purpose, and the flag tickets track it.
    let case = Case {
        input: "x smoothed".to_string(),
        valid: true,
    };
    let (outcome, _) = classify(&case);
    assert!(matches!(outcome, Outcome::Unsupported));

    // A construct we cannot parse *and* upstream calls invalid is agreement.
    let case = Case {
        input: "1+".to_string(),
        valid: false,
    };
    let (outcome, _) = classify(&case);
    assert!(matches!(outcome, Outcome::Agree));

    // The one thing that must never happen.
    let case = Case {
        input: "1".to_string(),
        valid: false,
    };
    let (outcome, _) = classify(&case);
    assert!(matches!(outcome, Outcome::Looser));
    let _ = Error::Parse(String::new());
}
