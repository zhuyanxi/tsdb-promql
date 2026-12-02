//! P2.2 acceptance: instant selectors.
//!
//! The expected values are hand-computed from Prometheus' rules, not captured
//! from this implementation:
//!
//! * an instant selector yields the newest sample with `t <= eval - offset`;
//! * the lookback window is `(eval - offset - lookback, eval - offset]`, so a
//!   sample exactly one lookback old is *not* used;
//! * a stale marker makes the series absent;
//! * a `!=`/`!~` matcher keeps series that have the label, and treats a missing
//!   label as the empty string.

mod support;

use support::fixtures;
use support::query::{instant, labels_of, single, values, vector};
use tsdb_blockset::BlockSet;
use tsdb_promql::Error;

const MINUTE: i64 = support::MINUTE;
const TS: i64 = support::TS;

#[test]
fn a_selector_returns_the_newest_sample_at_or_before_the_evaluation_time() {
    let (_dir, set) = fixtures::simple_set();

    assert_eq!(
        vector(instant(&set, r#"up{job="api"}"#, TS + 3 * MINUTE).unwrap()),
        vec![("__name__=\"up\",job=\"api\"".to_string(), "3".to_string())]
    );
    // web values are offset by ten, which catches a mix-up of the two series.
    assert_eq!(
        vector(instant(&set, r#"up{job="web"}"#, TS + 3 * MINUTE).unwrap()),
        vec![("__name__=\"up\",job=\"web\"".to_string(), "13".to_string())]
    );
}

#[test]
fn the_evaluation_time_between_two_samples_selects_the_earlier_one() {
    let (_dir, set) = fixtures::simple_set();
    // 90 seconds after TS: the newest sample is still the one at TS+1m.
    let result = instant(&set, r#"up{job="api"}"#, TS + MINUTE + 30_000).unwrap();
    assert_eq!(single(result), 1.0);
}

#[test]
fn lookback_ends_exactly_five_minutes_after_the_last_sample() {
    let (_dir, set) = fixtures::simple_set();
    // Last sample is at TS+9m.
    let last = TS + 9 * MINUTE;

    // Exactly five minutes later: outside the window (open on the left).
    assert!(instant(&set, r#"up{job="api"}"#, last + 5 * MINUTE)
        .unwrap()
        .is_empty());
    // One millisecond earlier: still inside.
    assert_eq!(
        single(instant(&set, r#"up{job="api"}"#, last + 5 * MINUTE - 1).unwrap()),
        9.0
    );
    // And at the sample itself.
    assert_eq!(single(instant(&set, r#"up{job="api"}"#, last).unwrap()), 9.0);
}

#[test]
fn a_custom_lookback_changes_the_window() {
    let (_dir, set) = fixtures::simple_set();
    let last = TS + 9 * MINUTE;
    let query = tsdb_promql::query::Query::instant(r#"up{job="api"}"#, last + 10 * MINUTE)
        .with_lookback(11 * MINUTE);
    let result = tsdb_promql::query::execute(
        &query,
        &tsdb_promql::source::BlockSetSource::new(&set),
    )
    .unwrap();
    assert_eq!(single(result), 9.0);
}

#[test]
fn all_four_matcher_operators_select_the_same_series_as_prometheus_would() {
    let (_dir, set) = fixtures::simple_set();
    let at = TS;

    assert_eq!(
        labels_of(instant(&set, r#"up{job="api"}"#, at).unwrap()),
        vec!["__name__=\"up\",job=\"api\""]
    );
    assert_eq!(
        labels_of(instant(&set, r#"up{job!="api"}"#, at).unwrap()),
        vec!["__name__=\"up\",job=\"web\""]
    );
    // `=~` is fully anchored: "a" must not match "api".
    assert!(instant(&set, r#"up{job=~"a"}"#, at).unwrap().is_empty());
    assert_eq!(
        labels_of(instant(&set, r#"up{job=~"a.+"}"#, at).unwrap()),
        vec!["__name__=\"up\",job=\"api\""]
    );
    assert_eq!(
        labels_of(instant(&set, r#"up{job!~"a.*"}"#, at).unwrap()),
        vec!["__name__=\"up\",job=\"web\""]
    );
}

#[test]
fn a_missing_label_matches_the_empty_string() {
    let (_dir, set) = fixtures::simple_set();
    let at = TS;
    // No series has `zone`, so `zone=""` keeps everything and `zone!=""` keeps
    // nothing.
    assert_eq!(instant(&set, r#"up{zone=""}"#, at).unwrap().len(), 2);
    assert!(instant(&set, r#"up{zone!=""}"#, at).unwrap().is_empty());
    // The same rule with a regex.
    assert_eq!(instant(&set, r#"up{zone=~".*"}"#, at).unwrap().len(), 2);
    assert!(instant(&set, r#"up{zone=~".+"}"#, at).unwrap().is_empty());
}

#[test]
fn an_unknown_metric_yields_an_empty_vector_not_an_error() {
    let (_dir, set) = fixtures::simple_set();
    let result = instant(&set, "no_such_metric", TS).unwrap();
    assert!(result.is_empty());
    assert_eq!(result, tsdb_promql::query::QueryResult::Vector(Vec::new()));
}

#[test]
fn a_series_that_starts_late_is_absent_before_its_first_sample() {
    let (_dir, set) = fixtures::two_blocks();
    // `up{job="late"}` has one sample at TS+7m.
    assert!(instant(&set, r#"up{job="late"}"#, TS + 2 * MINUTE)
        .unwrap()
        .is_empty());
    assert_eq!(
        single(instant(&set, r#"up{job="late"}"#, TS + 7 * MINUTE).unwrap()),
        1.0
    );
}

#[test]
fn a_selector_reads_across_a_block_boundary() {
    let (_dir, set) = fixtures::two_blocks();

    // TS+4m is the last sample of block 1, TS+5m the first of block 2.
    assert_eq!(single(instant(&set, r#"up{job="api"}"#, TS + 4 * MINUTE).unwrap()), 4.0);
    assert_eq!(single(instant(&set, r#"up{job="api"}"#, TS + 5 * MINUTE).unwrap()), 5.0);
    // Just before the boundary the earlier block answers.
    assert_eq!(
        single(instant(&set, r#"up{job="api"}"#, TS + 5 * MINUTE - 1).unwrap()),
        4.0
    );
}

#[test]
fn a_stale_marker_hides_the_series() {
    let (_dir, set) = fixtures::prom_set();
    // `diff_hist_int` gets a stale marker at 1700000285000; the sample before it
    // is at 1700000270000.
    let stale_at = 1_700_000_285_000;

    let before = instant(&set, "diff_hist_int", stale_at - 1).unwrap();
    assert_eq!(before.len(), 1, "the series is there before the marker");

    let at_marker = instant(&set, "diff_hist_int", stale_at).unwrap();
    assert!(
        at_marker.is_empty(),
        "a stale marker means the series ended: {at_marker:?}"
    );

    // And it stays absent for as long as the marker is the newest sample.
    let after = instant(&set, "diff_hist_int", stale_at + 60_000).unwrap();
    assert!(after.is_empty(), "{after:?}");
}

#[test]
fn an_integer_histogram_survives_the_selector_unchanged() {
    let (_dir, set) = fixtures::prom_set();
    let result = instant(&set, "diff_hist_int", 1_700_000_000_000).unwrap();
    match result {
        tsdb_promql::query::QueryResult::Vector(samples) => {
            assert_eq!(samples.len(), 1);
            match &samples[0].value {
                tsdb_blockset::SampleValue::IntHistogram(histogram) => {
                    // The exact value written by Prometheus: above 2^53.
                    assert_eq!(histogram.count, 1_152_921_504_606_846_976);
                    assert!(histogram.count > (1u64 << 53));
                    assert_eq!(histogram.pos_counts.len(), 3);
                }
                other => panic!("expected an integer histogram, got {other:?}"),
            }
        }
        other => panic!("expected a vector, got {other:?}"),
    }
}

#[test]
fn a_tombstone_removes_samples_before_the_selector_sees_them() {
    let (_dir, set) = fixtures::prom_set();
    // `diff_float_a` has a tombstone over [1700000150000, 1700000195000]-ish,
    // which removes the samples that would otherwise be at those timestamps.
    // At 1700000045000 the value is 1.5; the next surviving sample is 11.5 at
    // 1700000345000 (the gap proves the tombstone was applied by the reader).
    assert_eq!(single(instant(&set, "diff_float_a", 1_700_000_045_000).unwrap()), 1.5);
    assert_eq!(
        single(instant(&set, "diff_float_a", 1_700_000_345_000).unwrap()),
        11.5
    );
    // Inside the deleted interval the selector falls back to the last surviving
    // sample (4.5 at 1700000135000), not to a value from the tombstoned range.
    let inside = instant(&set, "diff_float_a", 1_700_000_150_000).unwrap();
    assert_eq!(single(inside), 4.5);
    // The tombstoned sample itself is gone: 1700000150000 held 5.0.
    assert_ne!(single(instant(&set, "diff_float_a", 1_700_000_150_000).unwrap()), 5.0);
}

#[test]
fn offset_shifts_the_selection_window() {
    let (_dir, set) = fixtures::simple_set();
    // `offset 3m` at TS+6m looks at TS+3m, whose value is 3.
    assert_eq!(
        single(instant(&set, r#"up{job="api"} offset 3m"#, TS + 6 * MINUTE).unwrap()),
        3.0
    );
    // The lookback is applied after the offset, so far past the data the series
    // is still absent.
    assert!(instant(&set, r#"up{job="api"} offset 30m"#, TS + 6 * MINUTE)
        .unwrap()
        .is_empty());
}

#[test]
fn the_at_modifier_pins_the_evaluation_time() {
    let (_dir, set) = fixtures::simple_set();
    let at_seconds = (TS + 2 * MINUTE) / 1000;
    let expression = format!(r#"up{{job="api"}} @ {at_seconds}"#);
    // Evaluated at TS+9m, but `@` sends the selector back to TS+2m.
    assert_eq!(single(instant(&set, &expression, TS + 9 * MINUTE).unwrap()), 2.0);
}

#[test]
fn a_selector_is_read_once_per_query_not_once_per_step() {
    let (_dir, set) = fixtures::simple_set();
    let source = tsdb_promql::source::BlockSetSource::new(&set);
    let expression = tsdb_promql::parse::parse_expression(r#"up{job="api"}"#).unwrap();
    let mut evaluator = tsdb_promql::eval::Evaluator::new(
        &source,
        tsdb_promql::eval::EvalOptions::default(),
        TS,
        TS + 9 * MINUTE,
    );
    for step in 0..10 {
        evaluator.eval(&expression, TS + step * MINUTE).unwrap();
    }
    assert_eq!(evaluator.scans(), 1, "the selector must be cached");
}

#[test]
fn a_selector_that_matches_nothing_is_still_only_read_once() {
    let (_dir, set) = fixtures::simple_set();
    let source = tsdb_promql::source::BlockSetSource::new(&set);
    let expression = tsdb_promql::parse::parse_expression("nothing_here").unwrap();
    let mut evaluator = tsdb_promql::eval::Evaluator::new(
        &source,
        tsdb_promql::eval::EvalOptions::default(),
        TS,
        TS + 4 * MINUTE,
    );
    for step in 0..5 {
        evaluator.eval(&expression, TS + step * MINUTE).unwrap();
    }
    assert_eq!(evaluator.scans(), 1);
}

#[test]
fn a_matcher_that_only_matches_the_empty_string_is_an_error() {
    let (_dir, set) = fixtures::simple_set();
    let error = instant(&set, r#"{job=""}"#, TS).unwrap_err();
    assert!(matches!(error, Error::InvalidQuery(_)), "{error}");
}

#[test]
fn values_of_all_four_series_are_reported_independently() {
    let (_dir, set) = fixtures::simple_set();
    // No matcher at all: every series in the block.
    let all = values(instant(&set, "{__name__=~\".+\"}", TS + 1 * MINUTE).unwrap());
    assert_eq!(all, vec![200.0, 1.0, 11.0], "counter, then up api/web");

    // A different metric name selects one series.
    assert_eq!(
        single(instant(&set, "http_requests_total", TS + 1 * MINUTE).unwrap()),
        200.0
    );
}

#[test]
fn an_empty_block_set_answers_with_an_empty_vector() {
    let dir = support::TempDir::new("empty");
    let set = BlockSet::new(
        tsdb_blockset::BlockCatalog::open_default(dir.path()).unwrap(),
    )
    .unwrap();
    let result = instant(&set, "up", TS).unwrap();
    assert!(result.is_empty());
}
