//! P2.3 acceptance: range vectors.
//!
//! The window is `(eval - offset - range, eval - offset]` — half-open on the
//! left, closed on the right. Prometheus' `matrixIterSlice` drops samples with
//! `t <= mint` and keeps the one at exactly `maxt`, so a sample sitting on the
//! left edge of `[5m]` is *not* part of the window. Both edges are tested here
//! because getting either wrong shifts every `rate()` by one sample.

mod support;

use support::fixtures;
use support::query::{instant, matrix, range, single, values, vector};
use tsdb_promql::query::{Query, QueryResult};

const MINUTE: i64 = support::MINUTE;
const TS: i64 = support::TS;

fn timestamps(result: QueryResult) -> Vec<i64> {
    let series = matrix(result);
    assert_eq!(series.len(), 1, "expected exactly one series");
    series[0].1.iter().map(|(ts, _)| *ts).collect()
}

#[test]
fn a_range_selector_returns_the_points_inside_the_window() {
    let (_dir, set) = fixtures::simple_set();
    // [3m] at TS+9m covers (TS+6m, TS+9m]: the samples at +7m, +8m, +9m.
    let points = timestamps(instant(&set, r#"up{job="api"}[3m]"#, TS + 9 * MINUTE).unwrap());
    assert_eq!(
        points,
        vec![TS + 7 * MINUTE, TS + 8 * MINUTE, TS + 9 * MINUTE]
    );
}

#[test]
fn the_left_edge_of_the_window_is_excluded() {
    let (_dir, set) = fixtures::simple_set();
    // [5m] at TS+9m covers (TS+4m, TS+9m]: +4m is *out*, +5m is in.
    let points = timestamps(instant(&set, r#"up{job="api"}[5m]"#, TS + 9 * MINUTE).unwrap());
    assert_eq!(points.len(), 5);
    assert_eq!(points[0], TS + 5 * MINUTE);
    assert!(!points.contains(&(TS + 4 * MINUTE)));
}

#[test]
fn the_right_edge_of_the_window_is_included() {
    let (_dir, set) = fixtures::simple_set();
    // [1m] at TS+3m holds exactly the sample at +3m.
    let points = timestamps(instant(&set, r#"up{job="api"}[1m]"#, TS + 3 * MINUTE).unwrap());
    assert_eq!(points, vec![TS + 3 * MINUTE]);
}

#[test]
fn a_window_falls_between_two_samples_without_inventing_points() {
    let (_dir, set) = fixtures::simple_set();
    // [30s] ending halfway between two one-minute samples: the window is
    // (TS+2m, TS+2m30s], which holds nothing at all.
    let result = instant(&set, r#"up{job="api"}[30s]"#, TS + 2 * MINUTE + 30_000).unwrap();
    assert!(result.is_empty(), "{result:?}");

    // One second wider and the sample at TS+2m is inside.
    let points = timestamps(
        instant(&set, r#"up{job="api"}[31s]"#, TS + 2 * MINUTE + 30_000).unwrap(),
    );
    assert_eq!(points, vec![TS + 2 * MINUTE]);
}

#[test]
fn data_before_the_window_is_not_included() {
    let (_dir, set) = fixtures::simple_set();
    // The widest useful window: everything the block holds, and nothing more.
    let points = timestamps(instant(&set, r#"up{job="api"}[10m]"#, TS + 9 * MINUTE).unwrap());
    assert_eq!(points.len(), 10);
    assert_eq!(points.first(), Some(&TS));
    assert_eq!(points.last(), Some(&(TS + 9 * MINUTE)));
}

#[test]
fn a_window_spanning_two_blocks_is_continuous() {
    let (_dir, set) = fixtures::two_blocks();
    let points = timestamps(instant(&set, r#"up{job="api"}[10m]"#, TS + 9 * MINUTE).unwrap());
    let expected: Vec<i64> = (0..10).map(|i| TS + i * MINUTE).collect();
    assert_eq!(points, expected, "no duplicate and no missing point at the seam");
}

#[test]
fn a_window_that_covers_no_sample_omits_the_series() {
    let (_dir, set) = fixtures::simple_set();
    // The series ends at +9m; 20 minutes later the window is empty.
    let result = instant(&set, r#"up{job="api"}[5m]"#, TS + 29 * MINUTE).unwrap();
    assert!(result.is_empty(), "{result:?}");
}

#[test]
fn a_series_that_starts_late_is_absent_from_earlier_windows() {
    let (_dir, set) = fixtures::two_blocks();
    // `late` has one point at +7m; a window ending at +3m does not reach it.
    let result = instant(&set, r#"up{job="late"}[5m]"#, TS + 3 * MINUTE).unwrap();
    assert!(result.is_empty());
    let result = instant(&set, r#"up{job="late"}[5m]"#, TS + 9 * MINUTE).unwrap();
    assert_eq!(timestamps(result), vec![TS + 7 * MINUTE]);
}

#[test]
fn stale_markers_are_not_part_of_a_window() {
    let (_dir, set) = fixtures::prom_set();
    let stale_at = 1_700_000_285_000;
    // Window (1700000225000, 1700000285000] holds 240000, 255000, 270000 and
    // the marker at 285000; the marker is dropped, so three points remain.
    let result = instant(&set, "diff_hist_int[1m]", stale_at).unwrap();
    match result {
        QueryResult::Matrix(series) => {
            assert_eq!(series.len(), 1, "the series still has real points");
            assert_eq!(series[0].points.len(), 3);
            assert_eq!(series[0].points[2].timestamp, 1_700_000_270_000);
            assert!(series[0].points.iter().all(|point| !point.is_stale()));
        }
        other => panic!("expected a matrix, got {other:?}"),
    }
}

#[test]
fn histograms_survive_a_window_unchanged() {
    let (_dir, set) = fixtures::prom_set();
    // diff_hist_float has float histograms with count 100 at 0 and 101 at 15s.
    let result = instant(&set, "diff_hist_float[1m]", 1_700_000_015_000).unwrap();
    match result {
        QueryResult::Matrix(series) => {
            assert_eq!(series.len(), 1);
            assert_eq!(series[0].points.len(), 2);
            let counts: Vec<f64> = series[0]
                .points
                .iter()
                .map(|point| match &point.value {
                    tsdb_blockset::SampleValue::FloatHistogram(histogram) => histogram.count,
                    other => panic!("expected a float histogram, got {other:?}"),
                })
                .collect();
            assert_eq!(counts, vec![100.0, 101.0]);
        }
        other => panic!("expected a matrix, got {other:?}"),
    }
}

#[test]
fn a_range_query_over_an_instant_selector_builds_a_matrix_with_gaps() {
    let (_dir, set) = fixtures::two_blocks();
    let result = range(&set, r#"up{job="late"}"#, TS, TS + 9 * MINUTE, MINUTE).unwrap();
    let series = matrix(result);
    assert_eq!(series.len(), 1);
    // `late` has one sample at TS+7m. The lookback delta keeps it visible at
    // TS+7m, +8m and +9m, so the series has three points and a gap before them —
    // which is exactly what Prometheus returns for a series that starts late.
    assert_eq!(
        series[0].1,
        vec![
            (TS + 7 * MINUTE, "1".to_string()),
            (TS + 8 * MINUTE, "1".to_string()),
            (TS + 9 * MINUTE, "1".to_string()),
        ]
    );
}

#[test]
fn a_range_query_returns_every_step_of_every_series() {
    let (_dir, set) = fixtures::simple_set();
    let result = range(&set, r#"up{job="api"}"#, TS, TS + 9 * MINUTE, MINUTE).unwrap();
    let series = matrix(result);
    assert_eq!(series.len(), 1);
    assert_eq!(series[0].1.len(), 10);
    assert_eq!(series[0].1[0], (TS, "0".to_string()));
    assert_eq!(series[0].1[9], (TS + 9 * MINUTE, "9".to_string()));
}

#[test]
fn a_range_query_over_a_range_selector_is_invalid() {
    let (_dir, set) = fixtures::simple_set();
    let error = range(&set, r#"up{job="api"}[5m]"#, TS, TS + 9 * MINUTE, MINUTE).unwrap_err();
    assert!(
        error.to_string().contains("range vector"),
        "expected a type error, got {error}"
    );
}

#[test]
fn a_range_query_can_carry_a_stale_gap() {
    let (_dir, set) = fixtures::prom_set();
    // Steps of one minute across the stale marker at 1700000285000: the series
    // must stop at the marker and not resume after it.
    let result = range(
        &set,
        "diff_hist_int",
        1_700_000_240_000,
        1_700_000_360_000,
        30_000,
    )
    .unwrap();
    match result {
        QueryResult::Matrix(series) => {
            assert_eq!(series.len(), 1);
            let points = &series[0].points;
            // Steps 240000 and 270000 have a value; from 300000 on, the newest
            // sample is the stale marker, so the series stops.
            assert_eq!(points.len(), 2);
            assert_eq!(points.last().unwrap().timestamp, 1_700_000_270_000);
        }
        other => panic!("expected a matrix, got {other:?}"),
    }
}

#[test]
fn a_range_query_that_is_too_large_is_refused() {
    let (_dir, set) = fixtures::simple_set();
    let query = Query::range("up", TS, TS + tsdb_promql::MAX_RANGE_POINTS * 1000, 1000);
    let error = tsdb_promql::query::execute(
        &query,
        &tsdb_promql::source::BlockSetSource::new(&set),
    )
    .unwrap_err();
    assert!(
        matches!(error, tsdb_promql::Error::Resource(_)),
        "{error}"
    );
}

#[test]
fn a_series_wider_than_the_sample_bound_fails_instead_of_growing() {
    let (_dir, set) = fixtures::prom_set();
    // diff_float_b holds 60 samples over the block; cap the source at 10.
    let source = tsdb_promql::source::BlockSetSource::with_options(
        &set,
        tsdb_promql::source::ScanOptions::default().with_max_samples_per_series(Some(10)),
    );
    let query = Query::instant("diff_float_b[15m]", 1_700_000_885_000);
    let error = tsdb_promql::query::execute(&query, &source).unwrap_err();
    assert!(
        matches!(error, tsdb_promql::Error::Resource(_)),
        "{error}"
    );
}

#[test]
fn a_matrix_result_reports_one_entry_per_series() {
    let (_dir, set) = fixtures::simple_set();
    let result = instant(&set, "up[2m]", TS + 9 * MINUTE).unwrap();
    assert_eq!(result.len(), 2, "up{{job=api}} and up{{job=web}}");
    // Both series carry the same two points.
    let series = matrix(result);
    for (_, points) in series {
        assert_eq!(points.len(), 2);
        assert_eq!(points[0].0, TS + 8 * MINUTE);
        assert_eq!(points[1].0, TS + 9 * MINUTE);
    }
}

#[test]
fn values_inside_a_window_keep_their_order_and_their_values() {
    let (_dir, set) = fixtures::simple_set();
    // Window (TS+2m, TS+5m] over a series whose value equals its minute index.
    let result = instant(&set, r#"up{job="api"}[3m]"#, TS + 5 * MINUTE).unwrap();
    match result {
        QueryResult::Matrix(series) => {
            let values: Vec<f64> = series[0]
                .points
                .iter()
                .map(|point| point.value.as_float().unwrap())
                .collect();
            assert_eq!(values, vec![3.0, 4.0, 5.0]);
        }
        other => panic!("expected a matrix, got {other:?}"),
    }
}

#[test]
fn a_window_selector_keeps_the_outer_labels() {
    let (_dir, set) = fixtures::simple_set();
    let result = instant(&set, "up[1m]", TS + 1 * MINUTE).unwrap();
    // Both series are present, each with exactly the point at TS+1m.
    assert_eq!(result.len(), 2);
    let series = matrix(result);
    assert_eq!(series.len(), 2);
    assert!(series[0].0.contains("job=\"api\""), "{}", series[0].0);
    assert!(series[1].0.contains("job=\"web\""), "{}", series[1].0);
    assert_eq!(series[1].1, vec![(TS + MINUTE, "11".to_string())]);
    assert_eq!(series[0].1, vec![(TS + MINUTE, "1".to_string())]);
    // And the instant selector over the same data agrees on the values.
    assert_eq!(values(instant(&set, "up", TS + 1 * MINUTE).unwrap()), vec![1.0, 11.0]);
}
