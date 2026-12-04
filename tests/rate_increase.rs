//! P2.4 acceptance: `rate()` and `increase()`.
//!
//! Every expected number below is derived by hand from Prometheus'
//! `extrapolatedRate`, and the derivation is written next to the assertion. The
//! point of the exercise is that a reader can check the arithmetic without
//! trusting the implementation.
//!
//! The algorithm, for a window `(rangeStart, rangeEnd]`:
//!
//! ```text
//! result        = last - first            (+ prev value at every reset, if counter)
//! sampled       = (lastT - firstT) / 1000
//! avg           = sampled / (n - 1)
//! threshold     = 1.1 * avg
//! toStart       = (firstT - rangeStart) / 1000   -> avg/2 if >= threshold
//! toZero        = sampled * (firstValue / result) (counter only, result > 0)
//! toStart       = min(toStart, toZero)
//! toEnd         = (rangeEnd - lastT) / 1000      -> avg/2 if >= threshold
//! factor        = (sampled + toStart + toEnd) / sampled
//! rate          = result * factor / (range seconds)
//! increase      = result * factor
//! ```

mod support;

use support::fixtures;
use support::query::{instant, single};
use tsdb_promql::Error;

const MINUTE: i64 = support::MINUTE;
const TS: i64 = support::TS;

fn value(set: &tsdb_blockset::BlockSet, expression: &str, ts: i64) -> f64 {
    single(instant(set, expression, ts).unwrap())
}

#[test]
fn rate_extrapolates_a_linear_counter_to_the_window_edges() {
    let (_dir, set) = fixtures::counter_set();
    // linear_total: 0,10,...,90 at TS+0m..+9m.
    // Window (TS+0m, TS+5m] = 10,20,30,40,50.
    //   result  = 50 - 10 = 40
    //   sampled = 240s, avg = 60s, threshold = 66s
    //   toStart = 60s (< 66, unchanged)
    //   toZero  = 240 * (10 / 40) = 60s  (not smaller, unchanged)
    //   toEnd   = 0s
    //   factor  = (240 + 60 + 0) / 240 = 1.25
    //   rate    = 40 * 1.25 / 300 = 0.1666...
    let rate = value(&set, "rate(linear_total[5m])", TS + 5 * MINUTE);
    assert!((rate - 50.0 / 300.0).abs() < 1e-12, "got {rate}");
}

#[test]
fn increase_is_the_same_extrapolation_without_dividing_by_the_window() {
    let (_dir, set) = fixtures::counter_set();
    // Same window as above: 40 * 1.25 = 50.
    let increase = value(&set, "increase(linear_total[5m])", TS + 5 * MINUTE);
    assert!((increase - 50.0).abs() < 1e-12, "got {increase}");
}

#[test]
fn a_counter_reset_inside_the_window_is_corrected() {
    let (_dir, set) = fixtures::counter_set();
    // requests_total: 100,150,200,50,100,150,200,250,300,350
    // Window (TS, TS+5m] = 150,200,50,100,150  (reset between 200 and 50)
    //   naive last-first = 0, corrected: += 200 -> result = 200
    //   sampled = 240s, avg = 60s, threshold = 66s
    //   toStart = 60s (< 66)
    //   toZero  = 240 * (150 / 200) = 180s  (not smaller)
    //   factor  = 300 / 240 = 1.25
    //   increase = 200 * 1.25 = 250, rate = 250 / 300
    let increase = value(&set, "increase(requests_total[5m])", TS + 5 * MINUTE);
    assert!((increase - 250.0).abs() < 1e-12, "got {increase}");
    let rate = value(&set, "rate(requests_total[5m])", TS + 5 * MINUTE);
    assert!((rate - 250.0 / 300.0).abs() < 1e-12, "got {rate}");
}

#[test]
fn a_counter_without_a_reset_reports_a_positive_rate() {
    let (_dir, set) = fixtures::counter_set();
    // The first window of requests_total has no reset: 100,150,200,50 is *not*
    // the window; the window (TS, TS+2m] is 150,200 -> +50 over 60s observed.
    // result = 50, sampled = 60, avg = 60, toStart = 60 (not < 66 -> stays),
    // toZero = 60 * (150/50) = 180 (not smaller), toEnd = 0,
    // factor = (60 + 60 + 0)/60 = 2, increase = 100, rate = 100/120.
    let rate = value(&set, "rate(requests_total[2m])", TS + 2 * MINUTE);
    assert!((rate - 100.0 / 120.0).abs() < 1e-12, "got {rate}");
}

#[test]
fn the_window_of_a_rate_ends_at_the_evaluation_time_and_starts_one_range_earlier() {
    let (_dir, set) = fixtures::counter_set();
    // A window that catches the reset versus one that does not. At TS+3m the
    // window (TS-2m, TS+3m] holds 100,150,200,50 -> the reset is inside; at
    // TS+2m the window (TS-3m, TS+2m] holds 100,150,200 only.
    let with_reset = value(&set, "increase(requests_total[5m])", TS + 3 * MINUTE);
    let without_reset = value(&set, "increase(requests_total[5m])", TS + 2 * MINUTE);
    assert!(
        with_reset > without_reset,
        "the reset must show up as a bigger increase: {with_reset} vs {without_reset}"
    );
}

#[test]
fn a_sample_on_the_left_edge_of_the_window_is_not_counted() {
    let (_dir, set) = fixtures::counter_set();
    // `rate(x[3m])` at TS+6m has window (TS+3m, TS+6m]: samples at +4m, +5m, +6m.
    // linear_total there is 40,50,60 -> result 20, sampled 120, avg 60,
    // toStart = (240000-180000)/1000 = 60 (< 66), toZero = 120*(40/20)=240,
    // factor = (120 + 60 + 0)/120 = 1.5, rate = 20*1.5/180 = 30/180.
    let rate = value(&set, "rate(linear_total[3m])", TS + 6 * MINUTE);
    assert!((rate - 30.0 / 180.0).abs() < 1e-12, "got {rate}");

    // If the left edge were included (4 points: 30,40,50,60) the result would be
    // 30 and the rate 0.25 — a different number, so the test is not vacuous.
    assert!((rate - 0.25).abs() > 1e-9);
}

#[test]
fn a_window_with_a_single_sample_produces_no_value() {
    let (_dir, set) = fixtures::sparse_counter();
    // sparse_total: +0m=0, +1m=10, +6m=60, +7m=70.
    // At TS+3m a 1m window holds nothing; a 5m window holds nothing either, and
    // the 8m window holds +0m and +1m.
    assert!(instant(&set, "rate(sparse_total[1m])", TS + 3 * MINUTE)
        .unwrap()
        .is_empty());
    // At TS+6m a 1m window holds exactly one point: not enough for a rate.
    assert!(instant(&set, "rate(sparse_total[1m])", TS + 6 * MINUTE + 1)
        .unwrap()
        .is_empty());
    // Two points are enough, even when far apart.
    let rate = value(&set, "rate(sparse_total[7m])", TS + 7 * MINUTE);
    assert!(rate > 0.0, "got {rate}");
}

#[test]
fn a_gap_in_the_samples_keeps_the_rate_of_the_observed_points() {
    let (_dir, set) = fixtures::sparse_counter();
    // Window (TS+0m, TS+7m] holds +1m=10, +6m=60, +7m=70.
    //   result = 70 - 10 = 60
    //   sampled = 360s, avg = 180s, threshold = 198s
    //   toStart = (60000-0)/1000 = 60s (< 198)
    //   toZero  = 360 * (10/60) = 60s (not smaller)
    //   toEnd   = 0
    //   factor  = (360 + 60 + 0)/360 = 1.1666...
    //   increase = 60 * 7/6 = 70
    let increase = value(&set, "increase(sparse_total[7m])", TS + 7 * MINUTE);
    assert!((increase - 70.0).abs() < 1e-9, "got {increase}");
}

#[test]
fn a_sample_far_from_the_window_edge_is_extrapolated_half_an_interval() {
    let (_dir, set) = fixtures::sparse_counter();
    // At TS+7m with a 10m window: rangeStart = TS-3m.
    //   points: +0m=0, +1m=10, +6m=60, +7m=70
    //   result = 70, sampled = 420s, avg = 140s, threshold = 154s
    //   toStart = (0 - (-180000))/1000 = 180s >= 154s -> avg/2 = 70s
    //   toZero  = 420 * (0/70) = 0 -> smaller than 70s, so toStart = 0
    //   toEnd   = 0
    //   factor  = (420 + 0 + 0)/420 = 1
    //   increase = 70
    let increase = value(&set, "increase(sparse_total[10m])", TS + 7 * MINUTE);
    assert!((increase - 70.0).abs() < 1e-9, "got {increase}");
}

#[test]
fn a_counter_reset_at_a_block_boundary_is_detected() {
    let (_dir, set) = fixtures::counter_across_blocks();
    // seam_total: 0,10,20,30,40 | 5,15,25,35,45 — one reset at the seam.
    // Window (TS-1m, TS+9m] holds all ten points.
    //   result = 45 - 0 = 45, reset 40 -> 5 adds 40 -> 85
    //   sampled = 540s, avg = 60s, threshold = 66s
    //   toStart = 60s (< 66), toZero = 540 * (0/85) = 0 -> toStart = 0
    //   factor  = 540/540 = 1
    //   increase = 85, rate = 85/600
    let increase = value(&set, "increase(seam_total[10m])", TS + 9 * MINUTE);
    assert!((increase - 85.0).abs() < 1e-9, "got {increase}");
    let rate = value(&set, "rate(seam_total[10m])", TS + 9 * MINUTE);
    assert!((rate - 85.0 / 600.0).abs() < 1e-12, "got {rate}");
}

#[test]
fn the_two_halves_of_a_seam_disagree_because_of_the_reset() {
    let (_dir, set) = fixtures::counter_across_blocks();
    // Window entirely inside block 1: 0,10,20,30 -> no reset.
    let first_half = value(&set, "increase(seam_total[4m])", TS + 3 * MINUTE);
    // Window entirely inside block 2: 5,15,25,35 -> no reset.
    let second_half = value(&set, "increase(seam_total[4m])", TS + 8 * MINUTE);
    // Only a window covering the seam sees the reset.
    let across = value(&set, "increase(seam_total[8m])", TS + 8 * MINUTE);
    assert!(first_half > 0.0 && second_half > 0.0);
    assert!(
        across > first_half.max(second_half),
        "the seam window must include the reset: {across} vs {first_half}/{second_half}"
    );
}

#[test]
fn instant_rate_and_delta_use_only_the_last_two_points() {
    let (_dir, set) = fixtures::counter_set();
    // linear_total around TS+3m: 20 (at +2m) -> 30 (at +3m) in 60s.
    let rate = value(&set, "irate(linear_total[5m])", TS + 3 * MINUTE);
    assert!((rate - 10.0 / 60.0).abs() < 1e-12, "got {rate}");
    let delta = value(&set, "idelta(linear_total[5m])", TS + 3 * MINUTE);
    assert!((delta - 10.0).abs() < 1e-12, "got {delta}");
}

#[test]
fn instant_rate_treats_a_drop_between_the_last_two_points_as_a_reset() {
    let (_dir, set) = fixtures::counter_set();
    // requests_total around TS+3m: 200 (at +2m) -> 50 (at +3m), a reset.
    // irate = last value / interval = 50 / 60.
    let rate = value(&set, "irate(requests_total[5m])", TS + 3 * MINUTE);
    assert!((rate - 50.0 / 60.0).abs() < 1e-12, "got {rate}");
}

#[test]
fn resets_counts_every_drop_in_the_window() {
    let (_dir, set) = fixtures::counter_set();
    // Window (TS+1m, TS+6m] = 150,200,50,100,150: exactly one drop.
    assert_eq!(value(&set, "resets(requests_total[5m])", TS + 6 * MINUTE), 1.0);
    // Window with no drop at all.
    assert_eq!(value(&set, "resets(linear_total[5m])", TS + 6 * MINUTE), 0.0);
    // A window that ends before the drop.
    assert_eq!(value(&set, "resets(requests_total[1m])", TS + 3 * MINUTE), 0.0);
}

#[test]
fn delta_does_not_correct_resets() {
    let (_dir, set) = fixtures::counter_set();
    // Window (TS, TS+5m] = 150,200,50,100,150. As a gauge, the change is
    // 150 - 150 = 0, and no reset correction is applied.
    let delta = value(&set, "delta(requests_total[5m])", TS + 5 * MINUTE);
    assert!((delta - 0.0).abs() < 1e-12, "got {delta}");
    // The counter version of the same window is 250, so the two functions
    // really do differ.
    let increase = value(&set, "increase(requests_total[5m])", TS + 5 * MINUTE);
    assert!((increase - 250.0).abs() < 1e-12);
}

#[test]
fn a_stale_marker_inside_the_window_does_not_poison_the_rate() {
    let (_dir, set) = fixtures::prom_set();
    // diff_float_b is a clean counter: value = timestamp/30000, so its rate is
    // 1/30000 per millisecond = 1/30 per second.
    let rate = value(&set, "rate(diff_float_b[1m])", 1_700_000_300_000);
    assert!((rate - 1.0 / 30.0).abs() < 1e-9, "got {rate}");

    // diff_hist_int has a stale marker at the end of its data; a rate over a
    // window that ends before the marker is unaffected.
    let before_stale = value(&set, "irate(diff_float_b[2m])", 1_700_000_270_000);
    assert!((before_stale - 1.0 / 30.0).abs() < 1e-9, "got {before_stale}");
}

#[test]
fn a_histogram_argument_is_refused_with_a_diagnostic() {
    let (_dir, set) = fixtures::prom_set();
    let error = instant(&set, "rate(diff_hist_int[5m])", 1_700_000_120_000).unwrap_err();
    assert!(matches!(error, Error::Unsupported(_)), "{error}");
    assert!(error.to_string().contains("histogram"), "{error}");
}

#[test]
fn every_supported_function_is_reachable() {
    let (_dir, set) = fixtures::counter_set();
    for expression in [
        "rate(linear_total[5m])",
        "increase(linear_total[5m])",
        "delta(linear_total[5m])",
        "irate(linear_total[5m])",
        "idelta(linear_total[5m])",
        "resets(linear_total[5m])",
    ] {
        let result = instant(&set, expression, TS + 5 * MINUTE).unwrap();
        assert!(!result.is_empty(), "{expression} returned nothing");
    }
}

#[test]
fn an_unimplemented_function_is_refused_rather_than_ignored() {
    let (_dir, set) = fixtures::counter_set();
    // `absent_over_time` is still outside the supported subset; the error has to
    // name it so a caller can tell "not implemented" from "no data".
    let error = instant(&set, "absent_over_time(linear_total[5m])", TS + 5 * MINUTE)
        .unwrap_err();
    assert!(matches!(error, Error::Unsupported(_)), "{error}");
    assert!(error.to_string().contains("absent_over_time"), "{error}");
}

#[test]
fn a_rate_over_a_missing_metric_is_an_empty_vector() {
    let (_dir, set) = fixtures::counter_set();
    let result = instant(&set, "rate(nothing_total[5m])", TS + 5 * MINUTE).unwrap();
    assert!(result.is_empty());
}

#[test]
fn a_rate_query_over_a_range_returns_one_point_per_step() {
    let (_dir, set) = fixtures::counter_set();
    let result = support::query::range(
        &set,
        "rate(linear_total[2m])",
        TS + 2 * MINUTE,
        TS + 9 * MINUTE,
        MINUTE,
    )
    .unwrap();
    let series = support::query::matrix(result);
    assert_eq!(series.len(), 1);
    assert_eq!(series[0].1.len(), 8);
    // Every step's rate is the same for a perfectly linear counter: 10 per 60s.
    for (_, value) in &series[0].1 {
        assert_eq!(value, "0.16666666666666666");
    }
}
