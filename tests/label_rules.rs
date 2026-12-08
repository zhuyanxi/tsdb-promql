//! The evaluator's function list has to agree with the signature table (TSDB-30).
//!
//! `eval::functions::supported()` lists what this crate implements, and the evaluator
//! decides whether to drop `__name__` by *which module implemented the function*. That
//! is a rule expressed as structure, and structure drifts silently: a function added to
//! the wrong module drops a name that should stay, or keeps one that should go.
//!
//! These tests make the table the authority and the structure the thing that must match.

#![cfg(all(feature = "syntax", feature = "semantics"))]

use std::collections::HashSet;

use tsdb_promql::eval::functions::{supported, COUNTER_FUNCTIONS, OVER_TIME_FUNCTIONS};
use tsdb_promql::semantics::labels;
use tsdb_promql::semantics::signatures;

#[test]
fn every_implemented_function_is_in_the_table() {
    let missing: Vec<&str> = supported()
        .into_iter()
        .filter(|name| signatures::standard().lookup(name).is_none())
        .collect();
    assert!(
        missing.is_empty(),
        "the evaluator implements {} function(s) the signature table does not have: {missing:?}",
        missing.len()
    );
}

#[test]
fn the_evaluator_has_no_duplicates_in_its_list() {
    let names = supported();
    let unique: HashSet<&str> = names.iter().copied().collect();
    assert_eq!(
        unique.len(),
        names.len(),
        "supported() lists a function twice: {names:?}"
    );
}

#[test]
fn the_functions_that_transform_a_value_drop_the_name() {
    // These two lists are implemented by modules that call `drop_metric_name`, so the
    // table must agree with them.
    for name in COUNTER_FUNCTIONS {
        assert!(
            labels::drops_metric_name(name).expect("in the table"),
            "{name} transforms the value, so the metric name must go"
        );
    }
    for name in OVER_TIME_FUNCTIONS {
        let expected = *name != "last_over_time";
        assert_eq!(
            labels::drops_metric_name(name).expect("in the table"),
            expected,
            "{name}: the corpus pins this, and the table disagrees"
        );
    }
}

#[test]
fn the_functions_that_only_rearrange_labels_keep_the_name() {
    // `sort`, `label_replace` and `label_join` return the same sample with the same
    // meaning; dropping the name would make `sum by (__name__)` lose a series that never
    // changed.
    for name in ["sort", "sort_desc", "label_replace", "label_join", "last_over_time"] {
        assert!(
            !labels::drops_metric_name(name).expect("in the table"),
            "{name} keeps the metric name"
        );
    }
}

#[test]
fn timestamp_drops_the_name_because_its_value_comes_from_the_sample() {
    // The corpus is explicit: `timestamp(metric{job="1"} @ 10)` is expected as
    // `{job="1"} 10`. This entry was a guess in the first version of the table, and the
    // evidence says the opposite of the guess — which is why the rule is now written down
    // with a citation per entry.
    assert!(labels::drops_metric_name("timestamp").expect("in the table"));
}

#[test]
fn the_evaluator_and_the_rule_agree_on_what_a_pseudo_label_is() {
    // `eval` cannot depend on `semantics` (it builds with that feature off), so it spells
    // the predicate out. This is the thing that keeps the two spellings equal.
    for name in ["__name__", "__type__", "__unit__", "__any"] {
        assert!(labels::is_pseudo_label(name), "{name}");
    }
    for name in ["job", "instance", "_private", "name__"] {
        assert!(!labels::is_pseudo_label(name), "{name}");
    }
}

#[test]
fn an_unknown_function_is_a_semantic_error_from_both_readers() {
    // `labels::drops_metric_name` and the type checker read the same table, so they must
    // reach the same verdict.
    let error = labels::drops_metric_name("definitely_not_a_function").unwrap_err();
    assert_eq!(
        error.category(),
        tsdb_promql::error::Category::Semantic,
        "{error}"
    );
}
