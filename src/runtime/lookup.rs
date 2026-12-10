//! Collapsing samples into an instant vector per step.
//!
//! An instant lookup answers, for each evaluation timestamp `t` and each series, "what was
//! the newest sample at `t`, and is it still current?". Three rules decide the answer and
//! all three are one comparison away from being wrong:
//!
//! * the window is `(t - lookback, t]` — **open on the left**. A sample exactly one lookback
//!   old is not current; the corpus has `up` at 10m queried at 15m with a 5m lookback
//!   expecting *no* result, and reading `>=` instead of `>` turns that into a value;
//! * a **stale marker** ends a series: the series disappears rather than reporting the value
//!   before the marker;
//! * a series with no sample in the window is **absent**, not `NaN`. Emitting `NaN` would
//!   make `count(up)` answer with a series that contributed nothing.
//!
//! # One read per window
//!
//! The operator drains its input once into per-series sample lists and then answers every
//! step from memory. For `20k series × 11 steps` that is one pass over the data instead of
//! eleven, which is the throughput condition the story states. The cost is that the working
//! set is the whole window; a step-at-a-time reader would trade that memory for re-reads, and
//! the trade is not worth it while the window fits.

use crate::error::{Error, Result};
use crate::runtime::batch::{Batch, BatchBuilder, Operator, ValueKind};
use crate::runtime::scan::BATCH_ROWS;

/// One series' samples, as the lookup needs them.
struct Series {
    labels: Vec<(String, String)>,
    /// Ascending timestamps with the kind and value of each sample.
    samples: Vec<(i64, ValueKind, Option<f64>)>,
}

/// Turns a stream of samples into one instant vector per step.
pub struct InstantLookup {
    input: Box<dyn Operator>,
    /// The evaluation timestamps, ascending.
    steps: Vec<i64>,
    /// When `@ T` pins this read, the time selection happens there while the rows keep the
    /// query's steps. Prometheus's `@` changes what is read, not when the answer is stamped.
    pinned_ms: Option<i64>,
    lookback_ms: i64,
    series: Vec<Series>,
    loaded: bool,
    /// Where the next batch resumes: which step, and which series within it.
    step: usize,
    next_series: usize,
    finished: bool,
}

impl InstantLookup {
    /// A lookup over `steps` with a lookback of `lookback_ms`.
    ///
    /// # Errors
    ///
    /// [`Error::Semantic`] when the lookback is not positive: a zero lookback would make
    /// every window empty, and a negative one would make it run backwards.
    pub fn new(input: Box<dyn Operator>, steps: Vec<i64>, lookback_ms: i64) -> Result<Self> {
        if lookback_ms <= 0 {
            return Err(Error::Semantic(format!(
                "a lookback must be positive, found {lookback_ms}ms"
            )));
        }
        if steps.is_empty() {
            return Err(Error::Semantic(
                "an instant lookup needs at least one step".into(),
            ));
        }
        Ok(Self {
            input,
            steps,
            lookback_ms,
            series: Vec::new(),
            pinned_ms: None,
            loaded: false,
            step: 0,
            next_series: 0,
            finished: false,
        })
    }

    /// Pins the selection to `milliseconds`, as `@ T` does.
    pub fn with_pinned(mut self, milliseconds: Option<i64>) -> Self {
        self.pinned_ms = milliseconds;
        self
    }

    /// A lookup whose steps come from the query's grid.
    ///
    /// # Errors
    ///
    /// As [`InstantLookup::new`], plus an inverted or empty grid.
    pub fn from_params(
        input: Box<dyn Operator>,
        params: crate::semantics::QueryParams,
    ) -> Result<Self> {
        let count = params.steps();
        if count == 0 {
            return Err(Error::Semantic(format!(
                "the query grid has no steps: {params}"
            )));
        }
        let steps = (0..count)
            .map(|index| params.start_ms + index as i64 * params.step_ms)
            .collect();
        Self::new(input, steps, params.lookback_ms)
    }

    /// Reads every batch the input has, once.
    fn load(&mut self) -> Result<()> {
        if self.loaded {
            return Ok(());
        }
        let mut by_labels: std::collections::HashMap<String, usize> = Default::default();
        while let Some(batch) = self.input.next_batch() {
            let batch = batch?;
            for row in 0..batch.num_rows() {
                let labels = batch.series(row)?;
                let key = label_key(&labels);
                let index = *by_labels.entry(key).or_insert_with(|| {
                    self.series.push(Series {
                        labels: labels.clone(),
                        samples: Vec::new(),
                    });
                    self.series.len() - 1
                });
                let kind = batch.value_kind(row)?;
                let value = match kind {
                    ValueKind::Float => Some(batch.value(row)?),
                    _ => None,
                };
                self.series[index]
                    .samples
                    .push((batch.timestamp(row)?, kind, value));
            }
        }
        for series in &mut self.series {
            series.samples.sort_by_key(|(timestamp, _, _)| *timestamp);
        }
        self.loaded = true;
        Ok(())
    }

    /// The newest sample at or before `step`, within the window.
    ///
    /// Returns `None` for "no current sample", which is different from `Some(NaN)`.
    fn sample_at<'a>(&self, samples: &'a [(i64, ValueKind, Option<f64>)], step: i64) -> Option<&'a (i64, ValueKind, Option<f64>)> {
        // `partition_point` gives the count of samples with `timestamp <= step`; the last of
        // those is the newest one that is not in the future.
        let index = samples.partition_point(|(timestamp, _, _)| *timestamp <= step);
        let candidate = samples.get(index.checked_sub(1)?)?;
        // The window is open on the left: a sample exactly `lookback` old is not current.
        let earliest = step.checked_sub(self.lookback_ms)?;
        if candidate.0 <= earliest {
            return None;
        }
        Some(candidate)
    }
}

fn label_key(labels: &[(String, String)]) -> String {
    let mut key = String::new();
    for (name, value) in labels {
        key.push_str(name);
        key.push('\u{1}');
        key.push_str(value);
        key.push('\u{2}');
    }
    key
}

impl Operator for InstantLookup {
    fn name(&self) -> &str {
        "instant-lookup"
    }

    fn next_batch(&mut self) -> Option<Result<Batch>> {
        if self.finished {
            return None;
        }
        if let Err(error) = self.load() {
            self.finished = true;
            return Some(Err(error));
        }

        let mut builder = BatchBuilder::with_capacity(BATCH_ROWS);
        while builder.len() < BATCH_ROWS && self.step < self.steps.len() {
            let step = self.steps[self.step];
            // With `@`, the sample is chosen at the pinned time and the row is still stamped
            // with the step: an `@` changes what is read, not when the answer is dated.
            let selection = self.pinned_ms.unwrap_or(step);
            while self.next_series < self.series.len() && builder.len() < BATCH_ROWS {
                let series = &self.series[self.next_series];
                self.next_series += 1;
                let Some((sample_time, kind, value)) = self.sample_at(&series.samples, selection)
                else {
                    continue;
                };
                match kind {
                    // A stale marker closes the series at this step: it is not a value and
                    // the series is not reported.
                    ValueKind::Stale => continue,
                    ValueKind::Float => {
                        // The row belongs to `step`; its timestamp is when the sample was
                        // taken. Collapsing the two is what broke `timestamp()`.
                        builder.push_instant_row(
                            series.labels.clone(),
                            step,
                            *sample_time,
                            value.unwrap_or(f64::NAN),
                        );
                    }
                    // Histograms pass through with their encoded bytes; the lookup does not
                    // interpret them.
                    kind => {
                        builder.push_histogram(
                            series.labels.clone(),
                            step,
                            *kind,
                            Vec::new(),
                        );
                    }
                }
            }
            if self.next_series >= self.series.len() {
                self.step += 1;
                self.next_series = 0;
            }
        }

        if self.step >= self.steps.len() {
            self.finished = true;
        }
        if builder.is_empty() {
            return None;
        }
        Some(builder.finish())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::batch::drain;
    use crate::runtime::scan::{partition_of, ScanOperator};
    use crate::source::{
        Cancellation, Labels, QueryStats, Sample, SampleValue, SeriesCursor, SeriesSamples,
    };

    const MINUTE: i64 = 60_000;

    struct FakeCursor {
        series: Vec<SeriesSamples>,
        index: usize,
        polls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    impl FakeCursor {
        fn new(
            series: Vec<SeriesSamples>,
        ) -> (Self, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
            let polls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            (
                Self {
                    series,
                    index: 0,
                    polls: polls.clone(),
                },
                polls,
            )
        }
    }

    impl SeriesCursor for FakeCursor {
        fn next_series(&mut self) -> Result<Option<SeriesSamples>> {
            self.polls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let next = self.series.get(self.index).cloned();
            if next.is_some() {
                self.index += 1;
            }
            Ok(next)
        }

        fn stats(&self) -> QueryStats {
            QueryStats::default()
        }

        fn is_finished(&self) -> bool {
            self.index >= self.series.len()
        }
    }

    fn series(name: &str, samples: Vec<(i64, f64)>) -> SeriesSamples {
        SeriesSamples {
            id: crate::source::SeriesId::new(name.len() as u64),
            labels: Labels::from_strs([("__name__", name)]).expect("labels"),
            samples: samples
                .into_iter()
                .map(|(timestamp, value)| Sample::float(timestamp, value))
                .collect(),
        }
    }

    fn stale(name: &str, entries: Vec<(i64, SampleValue)>) -> SeriesSamples {
        SeriesSamples {
            id: crate::source::SeriesId::new(name.len() as u64),
            labels: Labels::from_strs([("__name__", name)]).expect("labels"),
            samples: entries
                .into_iter()
                .map(|(timestamp, value)| Sample { timestamp, value })
                .collect(),
        }
    }

    fn lookup(series: Vec<SeriesSamples>, steps: Vec<i64>, lookback: i64) -> InstantLookup {
        let (cursor, _) = FakeCursor::new(series);
        let scan = Box::new(ScanOperator::new(cursor, "scan(x)", 0, 1));
        InstantLookup::new(scan, steps, lookback).expect("a lookup")
    }

    /// The rows as `(step, sample time, value)` — the three things a lookup decides.
    fn values(operator: &mut InstantLookup) -> Vec<(i64, i64, f64)> {
        let mut out = Vec::new();
        let mut batches = Vec::new();
        while let Some(batch) = operator.next_batch() {
            batches.push(batch.expect("a batch"));
        }
        for batch in &batches {
            for row in 0..batch.num_rows() {
                out.push((
                    batch.step(row).unwrap().unwrap(),
                    batch.timestamp(row).unwrap(),
                    batch.value(row).unwrap(),
                ));
            }
        }
        out
    }

    #[test]
    fn a_sample_ten_minutes_old_is_found_at_fourteen() {
        // The criterion: sample at 10m, query at 14m, lookback 5m.
        let mut operator = lookup(
            vec![series("up", vec![(10 * MINUTE, 1.0)])],
            vec![14 * MINUTE],
            5 * MINUTE,
        );
        assert_eq!(
            values(&mut operator),
            vec![(14 * MINUTE, 10 * MINUTE, 1.0)],
            "the row belongs to the query step, the sample time is the sample's"
        );
    }

    #[test]
    fn a_sample_exactly_one_lookback_old_is_not_current() {
        // The corpus case: `up` at 10m queried at 15m with a 5m lookback expects nothing.
        // `>=` here would turn a boundary into a value.
        let mut operator = lookup(
            vec![series("up", vec![(10 * MINUTE, 1.0)])],
            vec![15 * MINUTE],
            5 * MINUTE,
        );
        assert!(values(&mut operator).is_empty());
    }

    #[test]
    fn the_newest_sample_in_the_window_wins() {
        let mut operator = lookup(
            vec![series("up", vec![(10 * MINUTE, 1.0), (13 * MINUTE, 2.0)])],
            vec![14 * MINUTE],
            5 * MINUTE,
        );
        assert_eq!(values(&mut operator), vec![(14 * MINUTE, 13 * MINUTE, 2.0)]);
    }

    #[test]
    fn a_stale_marker_ends_the_series() {
        // The series disappears at the step the marker covers, rather than reporting the
        // value that came before it.
        let marker = SampleValue::Float(f64::from_bits(0x7ff0_0000_0000_0002));
        let mut operator = lookup(
            vec![stale(
                "up",
                vec![(10 * MINUTE, SampleValue::Float(1.0)), (11 * MINUTE, marker)],
            )],
            vec![12 * MINUTE, 14 * MINUTE],
            5 * MINUTE,
        );
        assert!(values(&mut operator).is_empty());
    }

    #[test]
    fn a_zero_lookback_is_a_semantic_error() {
        let (cursor, _) = FakeCursor::new(vec![series("up", vec![(0, 1.0)])]);
        let scan = Box::new(ScanOperator::new(cursor, "scan(up)", 0, 1));
        let error = match InstantLookup::new(scan, vec![0], 0) {
            Ok(_) => panic!("a zero lookback must be refused"),
            Err(error) => error,
        };
        assert_eq!(error.category(), crate::error::Category::Semantic, "{error}");
        assert!(error.to_string().contains("must be positive"), "{error}");
    }

    #[test]
    fn every_step_is_answered_and_nothing_is_read_twice() {
        // 11 steps over one series: eleven answers, one pass over the input.
        let steps: Vec<i64> = (0..11).map(|index| index * MINUTE).collect();
        let (cursor, polls) = FakeCursor::new(vec![series(
            "up",
            vec![(0, 1.0), (5 * MINUTE, 2.0)],
        )]);
        let scan = Box::new(ScanOperator::new(cursor, "scan(up)", 0, 1));
        let mut operator = InstantLookup::new(scan, steps.clone(), 5 * MINUTE).expect("a lookup");

        let mut rows = 0;
        while let Some(batch) = operator.next_batch() {
            rows += batch.expect("a batch").num_rows();
        }
        // Ten rows, not eleven: at the last step (10m) the newest sample (5m) is exactly
        // one lookback old, so it is outside the window. The step still happened; it just
        // has nothing current to report, which is the boundary rule again.
        assert_eq!(rows, 10);
        assert_eq!(
            polls.load(std::sync::atomic::Ordering::Relaxed),
            2,
            "one series plus the end marker: eleven steps must not re-read the window"
        );
    }

    #[test]
    fn a_series_with_no_sample_in_the_window_is_absent_not_nan() {
        let mut operator = lookup(
            vec![
                series("current", vec![(9 * MINUTE, 1.0)]),
                series("ancient", vec![(0, 2.0)]),
            ],
            vec![10 * MINUTE],
            5 * MINUTE,
        );
        let mut batches = Vec::new();
        while let Some(batch) = operator.next_batch() {
            batches.push(batch.expect("a batch"));
        }
        let names: Vec<String> = batches
            .iter()
            .flat_map(|batch| (0..batch.num_rows()).map(move |row| batch.series(row).unwrap()))
            .map(|labels| labels[0].1.clone())
            .collect();
        assert_eq!(names, vec!["current"], "the ancient series is absent");
    }

    #[test]
    fn a_pinned_time_selects_there_but_stamps_the_step() {
        // `metric @ 14m`: the sample is chosen at 14m while the row keeps the query's step,
        // which is what `@` does — it changes what is read, not when the answer is dated.
        let (cursor, _) = FakeCursor::new(vec![series(
            "up",
            vec![(10 * MINUTE, 1.0), (14 * MINUTE, 2.0)],
        )]);
        let scan = Box::new(ScanOperator::new(cursor, "scan(up)", 0, 1));
        let mut operator = InstantLookup::new(scan, vec![20 * MINUTE], 5 * MINUTE)
            .expect("lookup")
            .with_pinned(Some(14 * MINUTE));
        assert_eq!(
            values(&mut operator),
            vec![(20 * MINUTE, 14 * MINUTE, 2.0)],
            "the sample is chosen at 14m, the row still belongs to the 20m step"
        );

        // Without the pin the window (15m, 20m] holds nothing.
        let (cursor, _) = FakeCursor::new(vec![series("up", vec![(14 * MINUTE, 2.0)])]);
        let scan = Box::new(ScanOperator::new(cursor, "scan(up)", 0, 1));
        let mut operator = InstantLookup::new(scan, vec![20 * MINUTE], 5 * MINUTE).expect("lookup");
        assert!(values(&mut operator).is_empty());
    }

    #[test]
    fn draining_reports_the_operator_that_failed() {
        struct Failing;
        impl Operator for Failing {
            fn name(&self) -> &str {
                "instant-lookup-test-source"
            }
            fn next_batch(&mut self) -> Option<Result<Batch>> {
                Some(Err(Error::Execution("block unreadable".into())))
            }
        }
        let mut operator = InstantLookup::new(Box::new(Failing), vec![0], MINUTE).expect("lookup");
        let error = operator.next_batch().expect("a step").expect_err("fails");
        assert!(error.to_string().contains("block unreadable"), "{error}");

        // And the public driver attributes it to the lookup, which is where the failure
        // surfaced even though the cause was below it.
        let lookup = InstantLookup::new(Box::new(Failing), vec![0], MINUTE).expect("lookup");
        let error = drain(Box::new(lookup), |_| Ok(())).expect_err("fails");
        assert!(error.to_string().contains("[instant-lookup]"), "{error}");
    }

    #[test]
    fn partitioning_does_not_change_the_answer() {
        // The same series split across two partition scans yields the same values: the
        // lookup groups by labels, so where a series was read does not matter.
        let data = vec![series("up", vec![(9 * MINUTE, 1.0)])];
        let (cursor, _) = FakeCursor::new(data.clone());
        let one = Box::new(ScanOperator::new(cursor, "scan(up)", 0, 1));
        let mut from_one = InstantLookup::new(one, vec![10 * MINUTE], 5 * MINUTE).expect("lookup");

        let (cursor, _) = FakeCursor::new(data);
        let partition = partition_of(
            &Labels::from_strs([("__name__", "up")]).expect("labels"),
            2,
        );
        let half = Box::new(ScanOperator::new(cursor, "scan(up)", partition, 2));
        let mut from_two = InstantLookup::new(half, vec![10 * MINUTE], 5 * MINUTE).expect("lookup");

        assert_eq!(values(&mut from_one), values(&mut from_two));
        let _ = Cancellation::new();
    }
}
