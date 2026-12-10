//! The runtime's function tables must agree with the legacy evaluator's (TSDB-45a).
//!
//! The runtime is the path that replaces `eval`, so it may not *depend* on it —
//! `tests/boundaries.rs` enforces that. But "the same function answers the same way in both
//! paths" is exactly the property the migration story asks for, and comparing the two tables
//! is the only way to check it without running the corpus twice.
//!
//! An integration test is the right home: it can see both, while neither has to see the other.

#![cfg(feature = "runtime")]

use tsdb_promql::eval::functions::math::UNARY_NAMES;
use tsdb_promql::runtime::functions::elementwise;

/// The inputs every comparison runs through.
///
/// Chosen to cover the interesting regions of the real line: negative, zero (including
/// negative zero), fractions, large values, and the two that are not numbers.
const INPUTS: &[f64] = &[
    -2.5,
    -1.0,
    -0.0,
    0.0,
    0.5,
    1.0,
    2.0,
    10.0,
    f64::NAN,
    f64::INFINITY,
];

#[test]
fn every_legacy_elementwise_function_exists_in_the_runtime() {
    for (name, _) in UNARY_NAMES {
        assert!(
            elementwise(name, &[]).is_some(),
            "{name} is in the legacy table but the runtime cannot apply it"
        );
    }
}

#[test]
fn every_elementwise_function_answers_the_same_way_in_both_paths() {
    for (name, legacy) in UNARY_NAMES {
        let Some(tsdb_promql::runtime::functions::Elementwise::Simple(current)) =
            elementwise(name, &[])
        else {
            panic!("{name}: the runtime entry is not a simple function");
        };
        for value in INPUTS {
            let expected = legacy(*value);
            let actual = current(*value);
            let same = (expected.is_nan() && actual.is_nan()) || expected == actual;
            assert!(same, "{name}({value}): legacy {expected}, runtime {actual}");
        }
    }
}
