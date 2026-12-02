//! P2.6 acceptance (2/2): stale markers and series identity.
//!
//! A stale marker is *data*, not a gap: Prometheus writes one when a target
//! disappears so that a query stops reporting its last value. Three places have
//! to agree for that to work, and all three are checked here:
//!
//! 1. the reader must hand the marker over with its reserved NaN payload intact;
//! 2. an instant selector must treat the series as absent (not as `NaN`, and not
//!    as the previous value, which would make a counter look flat and a gauge
//!    look stuck);
//! 3. a range selector must drop the marker and keep the real points.
//!
//! Identity is checked at the same time because both are about "one series, one
//! stream": if three blocks produced three series, a stale marker would only
//! hide one third of the data.

mod support;

use support::fixtures;
use support::query::{instant, labels_of, matrix, range, single, values};
use tsdb_promql::query::QueryResult;
use tsdb_promql::source::{BlockSetSource, SeriesCursor, SeriesSource};
use tsdb_promql::hints::SelectHints;

const MINUTE: i64 = support::MINUTE;
const TS: i64 = support::TS;

#[test]
fn a_float_stale_marker_ends_the_series() {
    let (_dir, set) = fixtures::float_stale_set();
    // up{job="api"} is 0, 1, 2 and then the marker at TS+3m.
    assert_eq!(single(instant(&set, r#"up{job="api"}"#, TS + 2 * MINUTE).unwrap()), 2.0);

    let at_marker = instant(&set, r#"up{job="api"}"#, TS + 3 * MINUTE).unwrap();
    assert!(at_marker.is_empty(), "the marker ends the series: {at_marker:?}");

    // It stays ended for one lookback delta, while the marker is the newest
    // sample. If the marker were treated as a normal sample, this would be NaN.
    assert!(instant(&set, r#"up{job="api"}"#, TS + 7 * MINUTE)
        .unwrap()
        .is_empty());
    // Beyond the lookback the series is absent anyway, but not because of the
    // marker; the observable behaviour is the same.
    assert!(instant(&set, r#"up{job="api"}"#, TS + 20 * MINUTE)
        .unwrap()
        .is_empty());
}

#[test]
fn a_stale_marker_only_affects_its_own_series() {
    let (_dir, set) = fixtures::float_stale_set();
    // `web` keeps going to TS+4m.
    assert_eq!(
        values(instant(&set, "up", TS + 3 * MINUTE).unwrap()),
        vec![13.0],
        "only web is left"
    );
    assert_eq!(labels_of(instant(&set, "up", TS + 3 * MINUTE).unwrap()), vec![
        "__name__=\"up\",job=\"web\"".to_string()
    ]);
}

#[test]
fn a_range_selector_drops_the_marker_but_keeps_the_real_points() {
    let (_dir, set) = fixtures::float_stale_set();
    // Window (TS, TS+3m] over up{job="api"} holds 1, 2 and the marker.
    let result = instant(&set, r#"up{job="api"}[3m]"#, TS + 3 * MINUTE).unwrap();
    let series = matrix(result);
    assert_eq!(series.len(), 1);
    assert_eq!(
        series[0].1,
        vec![(TS + MINUTE, "1".to_string()), (TS + 2 * MINUTE, "2".to_string())],
        "the marker is not a data point"
    );
}

#[test]
fn a_marker_only_window_leaves_no_series() {
    let (_dir, set) = fixtures::float_stale_set();
    // A window that contains only the marker: no point survives, so the series
    // is not part of the matrix at all.
    let result = instant(&set, r#"up{job="api"}[1m]"#, TS + 3 * MINUTE).unwrap();
    assert!(result.is_empty(), "{result:?}");
}

#[test]
fn a_rate_that_ends_at_a_marker_has_no_value() {
    let (_dir, set) = fixtures::float_stale_set();
    // The window (TS, TS+3m] holds 1, 2 and the marker; the marker is dropped,
    // leaving two points, so a rate is still computable from the real samples.
    // This is Prometheus' behaviour: the marker does not invalidate the window.
    let rate = single(instant(&set, r#"rate(up{job="api"}[3m])"#, TS + 3 * MINUTE).unwrap());
    assert!(rate > 0.0, "got {rate}");

    // A window that only holds the marker has no points at all.
    assert!(instant(&set, r#"rate(up{job="api"}[1m])"#, TS + 3 * MINUTE)
        .unwrap()
        .is_empty());
}

#[test]
fn the_marker_payload_survives_the_arrow_round_trip() {
    // The adapter must not normalise a NaN payload: a plain NaN is a value, a
    // stale marker is a signal, and they differ only in the bit pattern.
    let (_dir, set) = fixtures::float_stale_set();
    let source = BlockSetSource::new(&set);
    let hints = SelectHints::instant(TS + 3 * MINUTE, TS + 3 * MINUTE).with_lookback(10 * MINUTE);
    let mut cursor = source
        .scan(&[tsdb_blockset::LabelMatcher::equal("__name__", "up")], hints)
        .expect("scan");
    let mut found_marker = false;
    while let Some(series) = cursor.next_series().unwrap() {
        for sample in &series.samples {
            if sample.is_stale() {
                found_marker = true;
                match &sample.value {
                    tsdb_blockset::SampleValue::Float(value) => {
                        assert_eq!(value.to_bits(), tsdb_reader::chunkenc::STALE_NAN_BITS);
                    }
                    other => panic!("a float marker, got {other:?}"),
                }
            }
        }
    }
    assert!(found_marker, "the marker must be readable from the block");
}

#[test]
fn one_label_set_is_one_series_however_many_blocks_hold_it() {
    let (_dir, set) = fixtures::three_blocks();
    let source = BlockSetSource::new(&set);
    let hints = SelectHints::instant(TS + 8 * MINUTE, TS + 8 * MINUTE).with_lookback(3_600_000);
    let mut cursor = source.scan(&[], hints).expect("scan");

    let mut by_labels: std::collections::HashMap<String, (u64, usize)> =
        std::collections::HashMap::new();
    while let Some(series) = cursor.next_series().unwrap() {
        by_labels.insert(series.labels.to_string(), (series.id_u64(), series.samples.len()));
    }

    assert_eq!(by_labels.len(), 3, "three label sets, not nine");
    for (labels, (id, samples)) in &by_labels {
        assert_eq!(*samples, 9, "{labels} should merge three blocks of three");
        assert!(*id < 3, "ids are allocated per logical series");
    }
    // Ids are unique.
    let mut ids: Vec<u64> = by_labels.values().map(|(id, _)| *id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 3);
}

#[test]
fn a_series_across_three_blocks_is_contiguous_in_time() {
    let (_dir, set) = fixtures::three_blocks();
    let source = BlockSetSource::new(&set);
    let hints = SelectHints::instant(TS + 8 * MINUTE, TS + 8 * MINUTE).with_lookback(3_600_000);
    let mut cursor = source
        .scan(
            &[
                tsdb_blockset::LabelMatcher::equal("__name__", "up"),
                tsdb_blockset::LabelMatcher::equal("job", "api"),
            ],
            hints,
        )
        .expect("scan");
    let series = cursor.next_series().unwrap().unwrap();
    let timestamps: Vec<i64> = series.samples.iter().map(|sample| sample.timestamp).collect();
    let expected: Vec<i64> = (0..9).map(|i| TS + i * MINUTE).collect();
    assert_eq!(timestamps, expected);
    // Values were written as block*3 + index, so they ascend too.
    let values: Vec<f64> = series
        .samples
        .iter()
        .map(|sample| sample.value.as_float().unwrap())
        .collect();
    assert_eq!(values, (0..9).map(|i| i as f64).collect::<Vec<_>>());
}

#[test]
fn a_range_query_over_three_blocks_steps_through_all_of_them() {
    let (_dir, set) = fixtures::three_blocks();
    let result = range(&set, r#"up{job="api"}"#, TS, TS + 8 * MINUTE, MINUTE).unwrap();
    let series = matrix(result);
    assert_eq!(series.len(), 1);
    assert_eq!(series[0].1.len(), 9);
    assert_eq!(series[0].1[8], (TS + 8 * MINUTE, "8".to_string()));
}

#[test]
fn a_stale_marker_in_the_middle_of_a_range_query_leaves_a_gap() {
    let (_dir, set) = fixtures::float_stale_set();
    let result = range(&set, r#"up{job="api"}"#, TS, TS + 4 * MINUTE, MINUTE).unwrap();
    match result {
        QueryResult::Matrix(series) => {
            assert_eq!(series.len(), 1);
            // Steps at TS, +1m, +2m have values; +3m and +4m are after the
            // marker, so they are missing rather than NaN.
            assert_eq!(series[0].points.len(), 3);
            assert_eq!(series[0].points[2].timestamp, TS + 2 * MINUTE);
        }
        other => panic!("expected a matrix, got {other:?}"),
    }
}

#[test]
fn identity_is_scoped_to_one_query_not_persistent() {
    let (_dir, set) = fixtures::three_blocks();
    let read = || {
        let source = BlockSetSource::new(&set);
        let hints =
            SelectHints::instant(TS + 8 * MINUTE, TS + 8 * MINUTE).with_lookback(3_600_000);
        let mut cursor = source.scan(&[], hints).expect("scan");
        let mut map = std::collections::HashMap::new();
        while let Some(series) = cursor.next_series().unwrap() {
            map.insert(series.labels.to_string(), series.id_u64());
        }
        map
    };
    // Two independent queries agree on the mapping because emission order is
    // deterministic; the id itself is documented as query-scoped, not stable
    // across processes.
    assert_eq!(read(), read());
}
