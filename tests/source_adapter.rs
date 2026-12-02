//! P2.1 acceptance: the `SeriesSource` adapter.
//!
//! The tests fall into three groups:
//!
//! * **equivalence** — what the source returns is exactly what `tsdb-blockset`
//!   returns for the same request, so the adapter adds no semantics of its own;
//! * **contract** — matcher semantics, the physical range, series identity,
//!   ordering, cross-block merging and value fidelity;
//! * **behaviour under stress** — laziness, cancellation, error propagation and
//!   page-size invariance (gap G3).

mod support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use support::fixtures;
use tsdb_blockset::{Cancellation, LabelMatcher, SelectRequest, TimeRange};
use tsdb_promql::hints::SelectHints;
use tsdb_promql::source::{BlockSetSource, ScanOptions, SeriesCursor, SeriesSource, SeriesSamples};
use tsdb_promql::Error;

fn drain(source: &BlockSetSource<'_>, matchers: &[LabelMatcher], hints: SelectHints) -> Vec<SeriesSamples> {
    let mut cursor = source.scan(matchers, hints).expect("scan");
    let mut series = Vec::new();
    while let Some(item) = cursor.next_series().expect("next series") {
        series.push(item);
    }
    series
}

fn eq_name(value: &str) -> LabelMatcher {
    LabelMatcher::equal("__name__", value)
}

#[test]
fn the_source_returns_exactly_what_the_block_set_returns() {
    let (_dir, set) = fixtures::simple_set();
    let hints = SelectHints::instant(support::TS + 9 * support::MINUTE, support::TS + 9 * support::MINUTE);
    let matchers = vec![eq_name("up")];

    // Reference: the block set directly.
    let request = SelectRequest::new(matchers.clone(), hints.physical_range()).unwrap();
    let mut reference = set.select(&request).unwrap();
    let mut expected = Vec::new();
    while let Some(series) = reference.next().unwrap() {
        let mut stream = reference.samples(&series);
        let mut samples = Vec::new();
        while let Some(sample) = stream.next_sample().unwrap() {
            samples.push(sample);
        }
        expected.push((series.id(), series.labels().clone(), samples));
    }

    let actual: Vec<_> = drain(&BlockSetSource::new(&set), &matchers, hints)
        .into_iter()
        .map(|series| (series.id, series.labels, series.samples))
        .collect();

    assert_eq!(actual, expected);
    assert_eq!(actual.len(), 2, "up{{job=api}} and up{{job=web}}");
}

#[test]
fn all_four_matchers_are_applied_with_prometheus_rules() {
    let (_dir, set) = fixtures::simple_set();
    let hints = SelectHints::instant(support::TS, support::TS);
    let source = BlockSetSource::new(&set);

    let names = |matchers: &[LabelMatcher]| {
        drain(&source, matchers, hints)
            .iter()
            .map(|series| series.labels.to_string())
            .collect::<Vec<_>>()
    };

    // `=` on a label.
    assert_eq!(
        names(&[eq_name("up"), LabelMatcher::equal("job", "api")]),
        vec!["__name__=\"up\",job=\"api\"".to_string()]
    );
    // `!=` on a label.
    assert_eq!(
        names(&[eq_name("up"), LabelMatcher::not_equal("job", "api")]),
        vec!["__name__=\"up\",job=\"web\"".to_string()]
    );
    // `=~`, fully anchored: "a" does not match "api".
    assert!(names(&[eq_name("up"), LabelMatcher::regex("job", "a")]).is_empty());
    assert_eq!(
        names(&[eq_name("up"), LabelMatcher::regex("job", "a.*")]),
        vec!["__name__=\"up\",job=\"api\"".to_string()]
    );
    // `!~`.
    assert_eq!(
        names(&[eq_name("up"), LabelMatcher::not_regex("job", "a.*")]),
        vec!["__name__=\"up\",job=\"web\"".to_string()]
    );
}

#[test]
fn a_missing_label_is_treated_as_the_empty_string() {
    let (_dir, set) = fixtures::simple_set();
    // The web series has an existing label set; `zone` exists on none of them.
    let hints = SelectHints::instant(support::TS, support::TS);
    let source = BlockSetSource::new(&set);

    // Matches everything with no `zone` at all.
    let missing = drain(
        &source,
        &[eq_name("up"), LabelMatcher::equal("zone", "")],
        hints,
    );
    assert_eq!(missing.len(), 2);

    // `!=""` requires the label to exist and be non-empty.
    let present = drain(
        &source,
        &[eq_name("up"), LabelMatcher::not_equal("zone", "")],
        hints,
    );
    assert!(present.is_empty());
}

#[test]
fn samples_outside_the_physical_range_are_not_read() {
    let (_dir, set) = fixtures::simple_set();
    let source = BlockSetSource::new(&set);

    // Only the window of an instant selector at the last sample: lookback is
    // five minutes, so exactly the samples at +5m .. +9m are inside.
    let end = support::TS + 9 * support::MINUTE;
    let series = drain(&source, &[eq_name("up")], SelectHints::instant(end, end));
    let api = series
        .iter()
        .find(|series| series.labels.get("job") == Some("api"))
        .expect("api series");
    let timestamps: Vec<i64> = api.samples.iter().map(|s| s.timestamp).collect();
    assert_eq!(
        timestamps,
        vec![
            support::TS + 5 * support::MINUTE,
            support::TS + 6 * support::MINUTE,
            support::TS + 7 * support::MINUTE,
            support::TS + 8 * support::MINUTE,
            support::TS + 9 * support::MINUTE,
        ]
    );
}

#[test]
fn the_exclusive_end_of_the_physical_range_is_never_emitted() {
    let (_dir, set) = fixtures::simple_set();
    let source = BlockSetSource::new(&set);
    // Ask for a range that stops exactly at the sample at +3m: the range is
    // [.., +3m+1), so that sample is included, the one at +4m is not.
    let hints = SelectHints::range(support::TS, support::TS + 3 * support::MINUTE, 0);
    let series = drain(&source, &[eq_name("up")], hints);
    let api = series
        .iter()
        .find(|series| series.labels.get("job") == Some("api"))
        .expect("api series");
    let last = api.samples.last().unwrap();
    assert_eq!(last.timestamp, support::TS + 3 * support::MINUTE);
}

#[test]
fn series_identity_is_unique_and_stable_within_a_scan() {
    let (_dir, set) = fixtures::two_blocks();
    let hints = SelectHints::instant(support::TS + 9 * support::MINUTE, support::TS + 9 * support::MINUTE);
    let series = drain(&BlockSetSource::new(&set), &[], hints);

    let mut ids: Vec<u64> = series.iter().map(|s| s.id_u64()).collect();
    assert_eq!(ids.len(), series.len());
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), series.len(), "ids must be unique");

    // The same label set appears in both blocks but is one series with one id.
    let late: Vec<&SeriesSamples> = series
        .iter()
        .filter(|s| s.labels.get("job") == Some("late"))
        .collect();
    assert_eq!(late.len(), 1);
    assert_eq!(late[0].samples.len(), 1);
}

#[test]
fn a_series_spanning_two_blocks_is_one_ordered_stream() {
    let (_dir, set) = fixtures::two_blocks();
    let end = support::TS + 9 * support::MINUTE;
    let series = drain(
        &BlockSetSource::new(&set),
        &[eq_name("up"), LabelMatcher::equal("job", "api")],
        SelectHints::instant(end, end).with_lookback(60 * support::MINUTE),
    );
    assert_eq!(series.len(), 1, "one logical series across two blocks");
    let timestamps: Vec<i64> = series[0].samples.iter().map(|s| s.timestamp).collect();
    let expected: Vec<i64> = (0..10)
        .map(|i| support::TS + i * support::MINUTE)
        .collect();
    assert_eq!(timestamps, expected, "samples ascend across the block seam");
    // And the values are the ones written, not a reordering of them.
    let values: Vec<f64> = series[0]
        .samples
        .iter()
        .map(|s| s.value.as_float().unwrap())
        .collect();
    assert_eq!(values, (0..10).map(|i| i as f64).collect::<Vec<_>>());
}

#[test]
fn the_scan_stops_early_when_the_series_bound_is_reached() {
    let (_dir, set) = fixtures::simple_set();
    let options = ScanOptions::default().with_max_series(Some(1));
    let source = BlockSetSource::with_options(&set, options);
    let mut cursor = source
        .scan(&[], SelectHints::instant(support::TS, support::TS))
        .expect("scan");

    assert!(cursor.next_series().unwrap().is_some());
    let error = cursor.next_series().unwrap_err();
    assert!(matches!(error, Error::Resource(_)), "{error}");
}

#[test]
fn cancellation_is_observed_per_series() {
    let (_dir, set) = fixtures::simple_set();
    let cancel = Cancellation::new();
    // Cancel from another thread as soon as the first series is handed out.
    let seen = Arc::new(AtomicUsize::new(0));
    let options = ScanOptions::default().with_cancellation(cancel.clone());
    let source = BlockSetSource::with_options(&set, options);
    let mut cursor = source
        .scan(&[], SelectHints::instant(support::TS, support::TS))
        .expect("scan");

    let first = cursor.next_series().expect("first series");
    assert!(first.is_some());
    seen.fetch_add(1, Ordering::Relaxed);
    cancel.cancel();

    let error = cursor.next_series().unwrap_err();
    assert!(error.is_cancelled(), "{error}");
    assert_eq!(seen.load(Ordering::Relaxed), 1);
}

#[test]
fn a_read_failure_fails_the_scan_instead_of_returning_less_data() {
    let (_dir, set) = fixtures::one_good_one_broken_postings();
    // The range must cover both blocks, otherwise the broken one is never opened
    // and the test would pass for the wrong reason.
    let error = BlockSetSource::new(&set)
        .scan(
            &[],
            SelectHints::range(support::TS, support::TS + 10 * support::MINUTE, 0),
        )
        .err()
        .expect("a block without a label space must not be skipped silently");
    assert!(matches!(error, Error::BlockSet(_)), "{error}");
    assert!(
        error.to_string().contains("0100000000000000000000000A"),
        "the failing block must be named: {error}"
    );
}

#[test]
fn a_block_rejected_while_opening_is_reported_not_hidden() {
    let (_dir, set) = fixtures::one_good_one_corrupt();
    // The catalog drops the garbage block and says why; the query then answers
    // from the readable block only.
    assert_eq!(set.blocks().len(), 1);
    let ignored = set.ignored();
    assert_eq!(ignored.len(), 1, "the rejected block is accounted for");
    assert!(!ignored[0].reason.to_string().is_empty());

    let series = drain(
        &BlockSetSource::new(&set),
        &[],
        SelectHints::instant(support::TS, support::TS),
    );
    assert_eq!(series.len(), 1);
}

#[test]
fn an_empty_range_reads_no_block_and_returns_no_series() {
    let (_dir, set) = fixtures::simple_set();
    let source = BlockSetSource::new(&set);
    let hints = SelectHints::range(support::TS, support::TS - support::MINUTE, 0);
    assert!(hints.physical_range().is_empty());

    let mut cursor = source.scan(&[], hints).expect("scan");
    assert!(cursor.next_series().unwrap().is_none());
    assert!(cursor.is_finished());
    assert_eq!(cursor.stats().blocks_opened, 0);
}

#[test]
fn statistics_add_up_across_a_scan() {
    let (_dir, set) = fixtures::simple_set();
    let hints = SelectHints::instant(support::TS + 9 * support::MINUTE, support::TS + 9 * support::MINUTE);
    let mut cursor = BlockSetSource::new(&set).scan(&[], hints).expect("scan");
    let mut series = 0;
    let mut samples = 0;
    while let Some(item) = cursor.next_series().unwrap() {
        series += 1;
        samples += item.samples.len();
    }
    let stats = cursor.stats();
    assert_eq!(stats.series_emitted, series as u64);
    assert_eq!(stats.blocks_opened, 1);
    // Three series, five samples each inside the lookback window.
    assert_eq!(series, 3);
    assert_eq!(samples, 15);
    assert!(stats.is_complete());
}

/// Gap G3: the DataFusion-facing cursor re-opens the series set per page, so a
/// page size must not change *what* comes out.
#[test]
fn page_size_does_not_change_the_result() {
    use tsdb_promql::hints::SelectHints;
    use tsdb_promql::source::PagedCursor;

    let (_dir, set) = fixtures::two_blocks();
    let hints = SelectHints::instant(support::TS + 9 * support::MINUTE, support::TS + 9 * support::MINUTE)
        .with_lookback(60 * support::MINUTE);

    let collect = |page: usize| {
        let mut cursor = PagedCursor::new(
            Arc::clone(&set),
            Vec::new(),
            hints,
            page,
            ScanOptions::default(),
        )
        .unwrap();
        let mut out = Vec::new();
        while let Some(series) = cursor.next_series().unwrap() {
            out.push((series.id_u64(), series.labels.to_string(), series.samples));
        }
        out
    };

    let one = collect(1);
    let three = collect(3);
    let many = collect(100);
    assert_eq!(one, three);
    assert_eq!(one, many);
    assert_eq!(one.len(), 3, "api, late and web");
}

/// The Prometheus-written block carries integer histograms, float histograms and
/// stale markers. Reading it proves the adapter does not flatten them.
#[test]
fn a_prometheus_block_keeps_histograms_and_stale_markers() {
    let (_dir, set) = fixtures::prom_set();
    let source = BlockSetSource::new(&set);
    // The block covers [1700000000000, 1700000900000).
    let hints = SelectHints::range(1_700_000_000_000, 1_700_000_900_000, 900_000)
        .with_lookback(3_600_000);
    let series = drain(&source, &[], hints);

    let by_name = |name: &str| {
        series
            .iter()
            .find(|s| s.labels.metric_name() == Some(name))
            .unwrap_or_else(|| panic!("{name} missing"))
    };

    let int = by_name("diff_hist_int");
    let int_stale = int.samples.iter().filter(|s| s.is_stale()).count();
    assert_eq!(int_stale, 1, "the fixture closes the series with a marker");
    let biggest = int
        .samples
        .iter()
        .filter_map(|s| match &s.value {
            tsdb_blockset::SampleValue::IntHistogram(histogram) => Some(histogram.count),
            _ => None,
        })
        .max()
        .expect("integer histograms");
    assert!(
        biggest > (1u64 << 53),
        "counts above 2^53 must survive, got {biggest}"
    );

    let float = by_name("diff_hist_float");
    assert!(float
        .samples
        .iter()
        .any(|s| matches!(s.value, tsdb_blockset::SampleValue::FloatHistogram(_))));

    let plain = by_name("diff_float_a");
    assert!(plain.samples.iter().any(|s| s.value.as_float().is_some()));
}

/// The source never re-implements block selection: what it reads is what the
/// block set's selector chose.
#[test]
fn the_adapter_reads_exactly_the_selected_blocks() {
    let (_dir, set) = fixtures::two_blocks();
    let hints = SelectHints::instant(support::TS + 2 * support::MINUTE, support::TS + 2 * support::MINUTE);
    let request = SelectRequest::new(Vec::new(), hints.physical_range()).unwrap();
    let expected = set.matched_blocks(&request).unwrap().len();

    let mut cursor = BlockSetSource::new(&set).scan(&[], hints).unwrap();
    while cursor.next_series().unwrap().is_some() {}
    assert_eq!(cursor.stats().blocks_selected, expected);
    assert_eq!(expected, 1, "only the first block covers that window");
}

/// A request whose regex does not compile fails without touching a block.
#[test]
fn an_invalid_regex_fails_at_scan_time() {
    let (_dir, set) = fixtures::simple_set();
    let source = BlockSetSource::new(&set);
    let error = source
        .scan(
            &[LabelMatcher::regex("job", "a[")],
            SelectHints::instant(support::TS, support::TS),
        )
        .err()
        .expect("an invalid regex must not be accepted");
    assert!(matches!(error, Error::BlockSet(_)), "{error}");
    assert_eq!(set.active_queries(), 0, "no query slot is leaked");
}

#[test]
fn the_time_range_is_half_open_at_both_edges() {
    // A direct check of the translation the source relies on, at the range level
    // rather than through samples.
    let hints = SelectHints::instant(support::TS, support::TS + 4 * support::MINUTE);
    let range: TimeRange = hints.physical_range();
    assert!(range.contains(support::TS));
    assert!(!range.contains(support::TS + 5 * support::MINUTE));
    assert!(!range.contains(support::TS - 5 * support::MINUTE));
    assert!(range.contains(support::TS - 5 * support::MINUTE + 1));
}
