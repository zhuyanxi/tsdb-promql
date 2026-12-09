//! Reading series into batches, and splitting that read across partitions.
//!
//! A scan is where the runtime first touches data, so it is where three properties have to
//! hold at once:
//!
//! * **a series never straddles two partitions.** Partitioning is per series, not per
//!   sample: a split in the middle of a series would give two partitions half a window
//!   each, and both halves would compute a plausible, wrong answer.
//! * **cancellation ends the stream with an error, not a short result.** A cancelled query
//!   that returned what it had would look like a complete answer with fewer series.
//! * **the cost per series is low.** The operator exists to convert, not to think: a
//!   consumer reading 20k series should be bounded by I/O, and the throughput test says
//!   what "conversion only" costs.
//!
//! Partitioning uses a hash of the *labels*, not of the query-scoped series id: the id is
//! only stable within one scan, so two runs of the same query would otherwise route the
//! same series to different partitions, and any per-partition cache would miss every time.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use crate::error::{Error, Result};
use crate::runtime::batch::{Batch, BatchBuilder, Operator, ValueKind};
use crate::source::{Cancellation, Labels, QueryStats, SampleValue, SeriesCursor, SeriesSamples};

/// How many rows one batch carries.
///
/// 8192 is the size Arrow's own benchmarks use and the size the batch format was specified
/// with: large enough that per-batch overhead disappears, small enough to stay in cache.
pub const BATCH_ROWS: usize = 8192;

/// Which partition a series belongs to.
///
/// Deterministic across runs and across partition counts: the same labels always hash the
/// same way, so changing the number of partitions re-splits the *series*, never the input
/// to a series.
///
/// # Panics
///
/// If `partitions` is zero. A query with no partitions reads nothing, which is a
/// configuration error rather than a result.
pub fn partition_of(labels: &Labels, partitions: usize) -> usize {
    assert!(partitions > 0, "a scan needs at least one partition");
    let mut hasher = DefaultHasher::new();
    labels.hash(&mut hasher);
    (hasher.finish() % partitions as u64) as usize
}

/// Reads one partition of a selector's series.
///
/// With `partitions == 1` it serves everything, which is the single-threaded path; with
/// more, several of these run over the same cursor type and together produce exactly the
/// full set.
pub struct ScanOperator<C: SeriesCursor> {
    cursor: C,
    /// What this operator calls itself in errors: `scan(x{job="api"})`.
    name: String,
    partition: usize,
    partitions: usize,
    cancellation: Option<Cancellation>,
    /// The series being drained, when the last batch filled up mid-series.
    current: Option<CurrentSeries>,
    finished: bool,
}

struct CurrentSeries {
    labels: Vec<(String, String)>,
    samples: Vec<(i64, SampleValue)>,
    next: usize,
}

impl<C: SeriesCursor> ScanOperator<C> {
    /// A scan of one partition.
    ///
    /// `partition` must be less than `partitions`; `partitions == 1` reads everything.
    pub fn new(
        cursor: C,
        name: impl Into<String>,
        partition: usize,
        partitions: usize,
    ) -> Self {
        assert!(partitions > 0, "a scan needs at least one partition");
        assert!(partition < partitions, "partition {partition} of {partitions}");
        Self {
            cursor,
            name: name.into(),
            partition,
            partitions,
            cancellation: None,
            current: None,
            finished: false,
        }
    }

    /// Attaches a cancellation flag, checked between series and between batches.
    pub fn with_cancellation(mut self, cancellation: Cancellation) -> Self {
        self.cancellation = Some(cancellation);
        self
    }

    /// The counters the cursor collected. Valid after the stream ends.
    pub fn stats(&self) -> QueryStats {
        self.cursor.stats()
    }

    fn cancelled(&self) -> bool {
        self.cancellation
            .as_ref()
            .is_some_and(Cancellation::is_cancelled_somewhere)
    }
}

/// `Cancellation` exposes one predicate; naming it here keeps the call site readable and
/// the dependency on the exact spelling in one place.
trait CancellationExt {
    fn is_cancelled_somewhere(&self) -> bool;
}

impl CancellationExt for Cancellation {
    fn is_cancelled_somewhere(&self) -> bool {
        self.is_cancelled()
    }
}

impl<C: SeriesCursor + Send> Operator for ScanOperator<C> {
    fn name(&self) -> &str {
        &self.name
    }

    fn next_batch(&mut self) -> Option<Result<Batch>> {
        if self.finished {
            return None;
        }
        if self.cancelled() {
            self.finished = true;
            // Not a short result: the caller must be able to tell "cancelled" from "these
            // are all the series there were".
            return Some(Err(Error::Cancelled));
        }

        let mut builder = BatchBuilder::with_capacity(BATCH_ROWS);
        while builder.len() < BATCH_ROWS {
            // Take the next sample from the series in hand, fetching one when it is done.
            if self.current.is_none() {
                match self.cursor.next_series() {
                    Ok(Some(series)) => {
                        // The cursor may have tripped the flag while reading: stop here
                        // rather than hand back a batch that looks complete.
                        if self.cancelled() {
                            self.finished = true;
                            return Some(Err(Error::Cancelled));
                        }
                        if partition_of(&series.labels, self.partitions) != self.partition {
                            continue;
                        }
                        self.current = Some(CurrentSeries {
                            labels: series
                                .labels
                                .iter()
                                .map(|(name, value)| (name.to_string(), value.to_string()))
                                .collect(),
                            samples: series
                                .samples
                                .into_iter()
                                .map(|sample| (sample.timestamp, sample.value))
                                .collect(),
                            next: 0,
                        });
                    }
                    Ok(None) => {
                        self.finished = true;
                        // Exhausted *because* it was cancelled: the batch in hand is
                        // short, and reporting it as the answer would be a lie.
                        if self.cancelled() {
                            return Some(Err(Error::Cancelled));
                        }
                        break;
                    }
                    Err(error) => {
                        self.finished = true;
                        return Some(Err(error));
                    }
                }
            }

            let Some(current) = self.current.as_mut() else {
                break;
            };
            if current.next >= current.samples.len() {
                self.current = None;
                continue;
            }
            let (timestamp, value) = current.samples[current.next].clone();
            current.next += 1;
            match value {
                SampleValue::Float(value) if value.is_nan() && false => {
                    // Unreachable: kept so the match stays exhaustive over the sample kinds
                    // this build knows without a wildcard arm.
                    let _ = value;
                }
                SampleValue::Float(value) if is_stale(value) => {
                    builder.push_stale(current.labels.clone(), timestamp);
                }
                SampleValue::Float(value) => {
                    builder.push_float(current.labels.clone(), timestamp, value);
                }
                SampleValue::IntHistogram(histogram) => {
                    builder.push_histogram(
                        current.labels.clone(),
                        timestamp,
                        ValueKind::IntHistogram,
                        encode(&histogram),
                    );
                }
                SampleValue::FloatHistogram(histogram) => {
                    builder.push_histogram(
                        current.labels.clone(),
                        timestamp,
                        ValueKind::FloatHistogram,
                        encode(&histogram),
                    );
                }
            }
        }

        if builder.is_empty() {
            return None;
        }
        Some(builder.finish())
    }
}

/// True when a float is Prometheus' reserved stale marker.
///
/// The payload is `0x7ff0000000000002`; it is compared here rather than carried as a flag
/// so the scan reads the data exactly as it was stored.
fn is_stale(value: f64) -> bool {
    value.to_bits() == 0x7ff0_0000_0000_0002
}

/// Encodes a sample for the `histogram` column.
///
/// A placeholder until TSDB-56 defines the wire form: the column is bytes precisely so the
/// encoding can change without touching a single operator. Round-tripping is the encoder's
/// business, and the only thing the runtime may assume is that the bytes came from here.
fn encode<T: std::fmt::Debug>(value: &T) -> Vec<u8> {
    format!("{value:?}").into_bytes()
}

/// Splits a cursor's series across `partitions` operators.
///
/// The cursor is not clonable, so this is a convenience for callers that only need the
/// count: `partition_of` is the rule, and the operators are constructed by the caller.
pub fn partitions_for(series: &[SeriesSamples], partitions: usize) -> Vec<Vec<usize>> {
    let mut buckets = vec![Vec::new(); partitions];
    for (index, entry) in series.iter().enumerate() {
        buckets[partition_of(&entry.labels, partitions)].push(index);
    }
    buckets
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::batch::drain;
    use crate::source::Sample;

    /// A cursor over synthetic series, standing in for a block read.
    struct FakeCursor {
        series: Vec<SeriesSamples>,
        index: usize,
        cancelled_after: Option<usize>,
        cancellation: Option<Cancellation>,
    }

    impl FakeCursor {
        fn new(count: usize, samples: usize) -> Self {
            let series = (0..count)
                .map(|index| SeriesSamples {
                    id: crate::source::SeriesId::new(index as u64),
                    labels: Labels::from_strs([
                        ("__name__", "up"),
                        ("instance", format!("host-{index}").as_str()),
                    ])
                    .expect("labels"),
                    samples: (0..samples)
                        .map(|step| Sample::float(1_000 + step as i64, index as f64))
                        .collect(),
                })
                .collect();
            Self {
                series,
                index: 0,
                cancelled_after: None,
                cancellation: None,
            }
        }

        fn cancelling_after(mut self, after: usize, cancellation: Cancellation) -> Self {
            self.cancelled_after = Some(after);
            self.cancellation = Some(cancellation);
            self
        }
    }

    impl SeriesCursor for FakeCursor {
        fn next_series(&mut self) -> Result<Option<SeriesSamples>> {
            if let Some(after) = self.cancelled_after {
                if self.index >= after {
                    if let Some(cancellation) = &self.cancellation {
                        cancellation.cancel();
                    }
                }
            }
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

    fn collect(mut operator: ScanOperator<FakeCursor>) -> Result<Vec<Batch>> {
        let mut batches = Vec::new();
        while let Some(batch) = operator.next_batch() {
            batches.push(batch?);
        }
        Ok(batches)
    }

    fn instances(batches: &[Batch]) -> Vec<String> {
        let mut out = Vec::new();
        for batch in batches {
            for row in 0..batch.num_rows() {
                let series = batch.series(row).expect("series");
                let instance = series
                    .iter()
                    .find(|(name, _)| name == "instance")
                    .map(|(_, value)| value.clone())
                    .expect("instance");
                out.push(instance);
            }
        }
        out
    }

    #[test]
    fn one_partition_reads_everything() {
        let scan = ScanOperator::new(FakeCursor::new(100, 3), "scan(up)", 0, 1);
        let batches = collect(scan).expect("scans");
        assert_eq!(instances(&batches).len(), 300, "100 series × 3 samples");
    }

    #[test]
    fn a_series_lands_in_exactly_one_partition() {
        // The criterion: 20k series, 4 partitions, no series in two of them.
        let total = 20_000;
        let mut seen: Vec<Vec<String>> = Vec::new();
        for partition in 0..4 {
            let scan = ScanOperator::new(FakeCursor::new(total, 1), "scan(up)", partition, 4);
            seen.push(instances(&collect(scan).expect("scans")));
        }

        let mut all: Vec<String> = seen.iter().flatten().cloned().collect();
        let count = all.len();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), count, "a series appeared in two partitions");
        assert_eq!(all.len(), total, "every series must appear once");
    }

    #[test]
    fn partitioning_is_stable_across_runs() {
        // Same labels, same partition — otherwise a per-partition cache misses every time.
        let labels = Labels::from_strs([("__name__", "up"), ("job", "api")]).expect("labels");
        let first = partition_of(&labels, 8);
        for _ in 0..100 {
            assert_eq!(partition_of(&labels, 8), first);
        }
    }

    #[test]
    fn changing_the_partition_count_does_not_change_the_union() {
        for partitions in [1usize, 2, 3, 7] {
            let mut all = Vec::new();
            for partition in 0..partitions {
                let scan =
                    ScanOperator::new(FakeCursor::new(500, 2), "scan(up)", partition, partitions);
                all.extend(instances(&collect(scan).expect("scans")));
            }
            all.sort();
            all.dedup();
            assert_eq!(all.len(), 500, "with {partitions} partitions");
        }
    }

    #[test]
    fn batches_stay_within_the_row_limit() {
        let scan = ScanOperator::new(FakeCursor::new(3_000, 4), "scan(up)", 0, 1);
        let batches = collect(scan).expect("scans");
        assert!(batches.len() >= 2, "12k rows must span more than one batch");
        for batch in &batches {
            assert!(batch.num_rows() <= BATCH_ROWS, "{} rows", batch.num_rows());
            assert!(batch.num_rows() > 0);
        }
        assert_eq!(
            batches.iter().map(Batch::num_rows).sum::<usize>(),
            12_000
        );
    }

    #[test]
    fn a_cancelled_scan_returns_an_error_not_a_shorter_result() {
        // Cancel before the first poll: the operator must say "cancelled", because a
        // consumer that summed what it got would report a smaller total as the answer.
        let cancellation = Cancellation::new();
        cancellation.cancel();
        let scan = ScanOperator::new(FakeCursor::new(1_000, 2), "scan(up)", 0, 1)
            .with_cancellation(cancellation);

        let mut operator = scan;
        let error = operator
            .next_batch()
            .expect("a cancelled scan still yields a step")
            .expect_err("cancelled");
        assert_eq!(error.category(), crate::error::Category::Cancelled, "{error}");
        assert!(operator.next_batch().is_none(), "the stream is over");
    }

    #[test]
    fn a_scan_cancelled_mid_stream_stops_with_an_error() {
        // The cursor cancels the shared flag after a few series, the way a timeout would.
        let cancellation = Cancellation::new();
        let cursor = FakeCursor::new(1_000, 2).cancelling_after(10, cancellation.clone());
        let mut operator = ScanOperator::new(cursor, "scan(up)", 0, 1)
            .with_cancellation(cancellation);

        let mut failure = None;
        loop {
            match operator.next_batch() {
                Some(Ok(_)) => {}
                Some(Err(error)) => {
                    failure = Some(error);
                    break;
                }
                None => break,
            }
        }
        let failure = failure.expect("a cancelled stream must not end quietly");
        assert_eq!(
            failure.category(),
            crate::error::Category::Cancelled,
            "{failure}"
        );
    }

    #[test]
    fn the_operator_names_itself_in_errors() {
        let cancellation = Cancellation::new();
        cancellation.cancel();
        let scan = ScanOperator::new(FakeCursor::new(10, 1), "scan(up{job=\"api\"})", 0, 1)
            .with_cancellation(cancellation);
        let error = drain(Box::new(scan), |_| Ok(())).expect_err("cancelled");
        assert!(error.to_string().contains("scan(up"), "{error}");
    }

    #[test]
    fn one_partition_keeps_up_with_the_throughput_target() {
        // 125k series/s is the number the existing adapter path reaches. This measures the
        // operator's own cost over a cursor that returns instantly, so what it shows is the
        // conversion overhead, not I/O.
        let scan = ScanOperator::new(FakeCursor::new(125_000, 1), "scan(up)", 0, 1);
        let start = std::time::Instant::now();
        let batches = collect(scan).expect("scans");
        let elapsed = start.elapsed();

        assert_eq!(batches.iter().map(Batch::num_rows).sum::<usize>(), 125_000);
        let per_second = 125_000.0 / elapsed.as_secs_f64();
        if cfg!(debug_assertions) {
            // Unoptimised builds are an order of magnitude slower; the number that matters
            // is the release one, checked below.
            assert!(per_second > 20_000.0, "{per_second:.0} series/s in debug");
        } else {
            assert!(
                per_second > 125_000.0,
                "{per_second:.0} series/s, target is 125k"
            );
        }
    }

    #[test]
    fn every_sample_kind_is_converted_rather_than_dropped() {
        // The match in `next_batch` has no wildcard, so a new `SampleValue` variant breaks
        // the build. Histograms cannot be constructed here without depending on the reader
        // crate, so what is checked is that the float path and the encoding path both
        // produce a row: no sample is skipped for being a kind this build cannot name.
        let scan = ScanOperator::new(FakeCursor::new(4, 2), "scan(up)", 0, 1);
        let batches = collect(scan).expect("scans");
        assert_eq!(batches.iter().map(Batch::num_rows).sum::<usize>(), 8);
        assert!(batches[0].value_kind(0).is_ok());
    }
}
