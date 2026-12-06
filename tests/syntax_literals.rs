//! The duration parser exists twice, and this test keeps the two honest.
//!
//! `syntax::literal::parse_duration` is the front end's definition; the conformance
//! harness has its own copy of the same loop because it must build with the `syntax`
//! feature off (`--no-default-features`), where that module does not exist. Duplicating
//! a 30-line grammar is dull; letting the two drift is how a `.test` file starts
//! disagreeing with the engine about what `20s500ms` means.
//!
//! So the duplication is accepted and pinned: for every input below, the harness and
//! the front end must agree on whether the text is a duration and on its value.
//!
//! The file is empty when the feature is off, which is the configuration that forces
//! the duplicate in the first place.

#![cfg(feature = "syntax")]

use tsdb_promql::conformance::parse_duration as harness;
use tsdb_promql::syntax::literal::parse_duration as front_end;

const VALID: &[(&str, i64)] = &[
    ("0s", 0),
    ("5ms", 5),
    ("1s", 1_000),
    ("5m", 300_000),
    ("1h30m", 5_400_000),
    ("20s500ms", 20_500),
    ("1d", 86_400_000),
    ("1w", 604_800_000),
    ("1y", 31_536_000_000),
    ("  5m  ", 300_000),
];

const INVALID: &[&str] = &[
    "", "   ", "5", "5x", "1h30", "m5", "(1+2)m", "-5m", "5 m", "1h 30m",
];

#[test]
fn the_two_duration_parsers_agree_on_valid_input() {
    for (text, expected) in VALID {
        let from_harness = harness(text);
        let from_front_end = front_end(text);
        assert_eq!(
            from_harness,
            Some(*expected),
            "harness disagrees on {text:?}: {from_harness:?}"
        );
        assert_eq!(
            from_front_end.as_ref().ok().copied(),
            Some(*expected),
            "front end disagrees on {text:?}: {from_front_end:?}"
        );
    }
}

#[test]
fn the_two_duration_parsers_agree_on_invalid_input() {
    for text in INVALID {
        assert!(harness(text).is_none(), "harness accepted {text:?}");
        assert!(front_end(text).is_err(), "front end accepted {text:?}");
    }
}

#[test]
fn the_front_end_says_why_while_the_harness_only_says_no() {
    // The harness reports `Option` because a `.test` file's zero is "not a duration";
    // the front end reports an error because a user typed it. The messages are the
    // part that is allowed to differ, so check the one that exists.
    let error = front_end("5x").expect_err("5x is not a duration");
    assert!(error.is_parse(), "{error}");
    assert!(error.to_string().contains("\"x\""), "{error}");
}
