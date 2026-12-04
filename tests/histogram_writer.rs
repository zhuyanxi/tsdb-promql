//! The block writer can now produce native histograms — this proves it.
//!
//! The encoder in `tests/support/histogram.rs` is written against `tsdb-reader`'s
//! decoder, and this file closes the loop: write a block, open it with the real
//! block set, read the samples back, compare every field.
//!
//! Why it matters: every fixture that needs histograms used to be impossible, so
//! 1451 cases of the official Prometheus corpus could not even be attempted
//! (gap G4). A hand-written encoder that only roughly works would be worse than
//! none — it would produce blocks that decode into plausible but wrong counts.

mod support;

use support::histogram::HistSpec;
use support::{write_block, BlockSpec, SeriesSpec, TempDir};
use tsdb_blockset::{BlockCatalog, BlockSet, SelectRequest, TimeRange};
use tsdb_reader::CounterResetHint;

/// `(timestamp, count, zero count, sum, schema, zero threshold, pos, neg)`.
type DecodedHistogram = (i64, u64, u64, f64, i32, f64, Vec<i64>, Vec<i64>);

fn read_series(set: &BlockSet, name: &str) -> Vec<DecodedHistogram> {
    let request = SelectRequest::metric(name, TimeRange::new(0, i64::MAX / 2)).expect("request");
    let mut series_set = set.select(&request).expect("select");
    let mut out = Vec::new();
    while let Some(series) = series_set.next().expect("series") {
        let mut stream = series_set.samples(&series);
        while let Some(sample) = stream.next_sample().expect("sample") {
            match &sample.value {
                tsdb_blockset::SampleValue::IntHistogram(histogram) => out.push((
                    sample.timestamp,
                    histogram.count,
                    histogram.zero_count,
                    histogram.sum,
                    histogram.schema,
                    histogram.zero_threshold,
                    expand(&histogram.pos_spans, &histogram.pos_counts),
                    expand(&histogram.neg_spans, &histogram.neg_counts),
                )),
                other => panic!("expected an integer histogram, got {other:?}"),
            }
        }
    }
    out
}

/// Expands the span-compacted counts into a flat list, gaps included.
///
/// The chunk stores only the buckets inside spans, so a comparison against a
/// fixture's flat list has to put the zeros back.
fn expand(spans: &[tsdb_reader::Span], counts: &[i64]) -> Vec<i64> {
    let mut out: Vec<i64> = Vec::new();
    // `counts` is indexed by span-relative position, not by absolute bucket, so
    // it needs its own cursor.
    let mut cursor = 0usize;
    let mut position = 0usize;
    for span in spans {
        position += span.offset.max(0) as usize;
        if out.len() < position {
            out.resize(position, 0);
        }
        for _ in 0..span.length as usize {
            out.push(*counts.get(cursor).unwrap_or(&0));
            cursor += 1;
        }
        position += span.length as usize;
    }
    out
}

fn write(specs: &[HistSpec]) -> (TempDir, std::sync::Arc<BlockSet>) {
    let dir = TempDir::new("hist-writer");
    let min = specs.first().map(|s| s.timestamp).unwrap_or(0);
    let max = specs.last().map(|s| s.timestamp).unwrap_or(0);
    let block = BlockSpec::new("01HISTWRITER0000000000001", min, max + 1_000)
        .series(SeriesSpec::histograms(&[("__name__", "h")], specs));
    write_block(dir.path(), &block);
    let catalog = BlockCatalog::open_default(dir.path()).expect("catalog");
    let set = std::sync::Arc::new(BlockSet::new(catalog).expect("block set"));
    (dir, set)
}

#[test]
fn a_single_histogram_round_trips() {
    let spec = HistSpec {
        timestamp: 1_000,
        count: 10,
        zero_count: 2,
        sum: 42.5,
        schema: 0,
        zero_threshold: 0.001,
        buckets: vec![1, 2, 3, 4],
        negative_buckets: vec![5, 6],
        custom_values: Vec::new(),
        counter_reset_hint: CounterResetHint::NotCounterReset,
    };
    let (_dir, set) = write(std::slice::from_ref(&spec));
    let read = read_series(&set, "h");
    assert_eq!(read.len(), 1);

    let (timestamp, count, zero_count, sum, schema, zero_threshold, pos, neg) = &read[0];
    let (timestamp, count, zero_count, sum, schema, zero_threshold) =
        (*timestamp, *count, *zero_count, *sum, *schema, *zero_threshold);
    assert_eq!(timestamp, spec.timestamp);
    assert_eq!(count, spec.count);
    assert_eq!(zero_count, spec.zero_count);
    assert_eq!(sum, spec.sum);
    assert_eq!(schema, spec.schema);
    assert_eq!(zero_threshold, spec.zero_threshold, "threshold is exact");
    assert_eq!(*pos, spec.buckets);
    assert_eq!(*neg, spec.negative_buckets);
}

#[test]
fn counts_above_two_to_the_fifty_three_survive() {
    // The reason histograms are not floats: a `u64` count has to stay a `u64`.
    let count = (1u64 << 60) + 7;
    let spec = HistSpec {
        timestamp: 0,
        count,
        zero_count: 3,
        sum: 1e18,
        schema: 1,
        zero_threshold: 0.0,
        buckets: vec![(1i64 << 60) + 1, 1, (1i64 << 60) + 2],
        negative_buckets: Vec::new(),
        custom_values: Vec::new(),
        counter_reset_hint: CounterResetHint::NotCounterReset,
    };
    let (_dir, set) = write(std::slice::from_ref(&spec));
    let read = read_series(&set, "h");
    assert_eq!(read[0].1, count, "the total observation count is exact");
    assert_eq!(read[0].6, spec.buckets, "bucket counts are exact");
}

#[test]
fn a_counter_that_rises_over_several_samples_round_trips() {
    // This is the case the delta-of-delta scheme exists for: four samples that
    // grow, with the buckets growing too.
    let specs: Vec<HistSpec> = (0..4)
        .map(|index| HistSpec {
            timestamp: 60_000 * index,
            count: 10 + 10 * index as u64,
            zero_count: index as u64,
            sum: 100.0 + 50.0 * index as f64,
            schema: 0,
            zero_threshold: 0.001,
            buckets: vec![1 + index, 2 + 2 * index, 3],
            negative_buckets: vec![index],
            custom_values: Vec::new(),
            counter_reset_hint: CounterResetHint::NotCounterReset,
        })
        .collect();

    let (_dir, set) = write(&specs);
    let read = read_series(&set, "h");
    assert_eq!(read.len(), specs.len(), "every sample is present");
    for (index, spec) in specs.iter().enumerate() {
        let row = &read[index];
        assert_eq!(row.0, spec.timestamp, "sample {index} timestamp");
        assert_eq!(row.1, spec.count, "sample {index} count");
        assert_eq!(row.2, spec.zero_count, "sample {index} zero count");
        assert_eq!(row.3, spec.sum, "sample {index} sum");
        assert_eq!(row.6, spec.buckets, "sample {index} positive buckets");
        assert_eq!(row.7, spec.negative_buckets, "sample {index} negative buckets");
    }
}

#[test]
fn a_counter_reset_is_visible_in_the_counts() {
    // Counts that drop are legal in the data (the reader does not police them);
    // what matters is that the delta scheme reproduces them exactly.
    let specs = vec![
        HistSpec::counter(0, 100, 10.0, &[5, 5]),
        HistSpec::counter(60_000, 5, 1.0, &[1, 0]),
        HistSpec::counter(120_000, 9, 2.0, &[2, 1]),
    ];
    let (_dir, set) = write(&specs);
    let read = read_series(&set, "h");
    let counts: Vec<u64> = read.iter().map(|row| row.1).collect();
    assert_eq!(counts, vec![100, 5, 9]);
}

#[test]
fn sparse_buckets_keep_their_positions() {
    // A zero inside a span is part of the span; a zero *between* spans is an
    // offset. Getting that wrong shifts every bucket after the gap.
    let spec = HistSpec {
        timestamp: 0,
        count: 6,
        zero_count: 0,
        sum: 6.0,
        schema: 0,
        zero_threshold: 0.0,
        buckets: vec![1, 0, 0, 2, 0, 3],
        negative_buckets: Vec::new(),
        custom_values: Vec::new(),
        counter_reset_hint: CounterResetHint::NotCounterReset,
    };
    let (_dir, set) = write(std::slice::from_ref(&spec));
    let read = read_series(&set, "h");
    assert_eq!(read[0].6, vec![1, 0, 0, 2, 0, 3]);
}

#[test]
fn a_chunk_boundary_does_not_disturb_the_values() {
    // The writer splits at `samples_per_chunk`, and each chunk restarts its own
    // layout and delta state; a bug there shows up as a wrong value at the seam.
    let specs: Vec<HistSpec> = (0..7)
        .map(|index| HistSpec {
            timestamp: 15_000 * index,
            count: index as u64 + 1,
            zero_count: 0,
            sum: index as f64,
            schema: 0,
            zero_threshold: 0.0,
            buckets: vec![index + 1],
            negative_buckets: Vec::new(),
            custom_values: Vec::new(),
            counter_reset_hint: CounterResetHint::NotCounterReset,
        })
        .collect();

    let dir = TempDir::new("hist-seam");
    let block = BlockSpec::new("01HISTSEAM0000000000000001", 0, 200_000)
        .chunk_size(3)
        .series(SeriesSpec::histograms(&[("__name__", "h")], &specs));
    write_block(dir.path(), &block);
    let catalog = BlockCatalog::open_default(dir.path()).expect("catalog");
    let set = BlockSet::new(catalog).expect("block set");

    let read = read_series(&set, "h");
    assert_eq!(read.len(), specs.len());
    for (index, spec) in specs.iter().enumerate() {
        assert_eq!(read[index].0, spec.timestamp, "timestamp {index}");
        assert_eq!(read[index].1, spec.count, "count {index}");
        assert_eq!(read[index].6, spec.buckets, "buckets {index}");
    }
}

#[test]
fn float_and_histogram_series_coexist_in_one_block() {
    let dir = TempDir::new("hist-mixed");
    let floats = vec![(0i64, 1.0), (60_000, 2.0)];
    let histograms = vec![HistSpec::counter(0, 3, 3.0, &[1, 2])];
    let block = BlockSpec::new("01HISTMIXED000000000000001", 0, 200_000)
        .series(SeriesSpec::metric("f", &floats))
        .series(SeriesSpec::histograms(&[("__name__", "h")], &histograms));
    write_block(dir.path(), &block);

    let catalog = BlockCatalog::open_default(dir.path()).expect("catalog");
    let set = BlockSet::new(catalog).expect("block set");
    assert_eq!(set.blocks().len(), 1);

    // Both kinds are readable from the same block, which is what a real
    // Prometheus block looks like.
    let request = SelectRequest::all_series(TimeRange::new(0, i64::MAX / 2));
    let mut series_set = set.select(&request).expect("select");
    let mut kinds = Vec::new();
    while let Some(series) = series_set.next().expect("series") {
        let mut stream = series_set.samples(&series);
        while let Some(sample) = stream.next_sample().expect("sample") {
            kinds.push(format!("{:?}", sample.value.kind()));
        }
    }
    kinds.sort();
    assert_eq!(kinds, vec!["Float", "Float", "IntHistogram"]);
}
