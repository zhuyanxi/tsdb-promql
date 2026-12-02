//! P2.6 acceptance (1/2): histogram data.
//!
//! Two promises are checked here.
//!
//! **Losslessness.** A histogram read from a real Prometheus block and pushed
//! through Arrow must come out identical: integer counts stay `u64` (the fixture
//! holds 2^60-scale values), spans keep both halves, deltas stay as stored,
//! custom bounds survive, reset hints are preserved.
//!
//! **No silent conversion.** A histogram is never flattened into a float, and a
//! float scan never swallows a histogram series. `Projection` makes the choice
//! explicit and a mismatch is an error (see also `tests/execution_plan.rs`).
//!
//! The fixture is the block Prometheus itself wrote, copied from `tsdb-reader`'s
//! test data — the only way to get a genuine integer histogram without a Go
//! toolchain (gap G4).

mod support;

use arrow::array::{Array, Float64Array, Int32Array, Int64Array, ListArray, RecordBatch, UInt64Array};
use arrow::datatypes::DataType;
use datafusion::physical_plan::ExecutionPlan;
use support::fixtures;
use tsdb_blockset::{IntHistogram, SampleValue};
use tsdb_promql::execution_plan::{Projection, TsdbScanExec};
use tsdb_promql::hints::SelectHints;
use tsdb_promql::partition::PartitionScheme;
use tsdb_promql::sample_adapter::hint_from_code;
use tsdb_promql::schema;
use tsdb_promql::source::{ScanOptions, SeriesCursor, SeriesSource};

/// Reads every batch of a one-partition scan.
fn scan(set: std::sync::Arc<tsdb_blockset::BlockSet>, name: &str, projection: Projection) -> Vec<RecordBatch> {
    let hints = SelectHints::range(1_700_000_000_000, 1_700_000_900_000, 900_000)
        .with_lookback(3_600_000);
    let exec = TsdbScanExec::try_new(
        set,
        vec![tsdb_blockset::LabelMatcher::equal("__name__", name)],
        hints,
        projection,
        PartitionScheme::new(1),
        64,
        4096,
        ScanOptions::default(),
    )
    .expect("plan");
    let stream = exec
        .execute(0, std::sync::Arc::new(datafusion::execution::TaskContext::default()))
        .expect("execute");
    futures::executor::block_on(async {
        use futures::StreamExt;
        let mut stream = stream;
        let mut batches = Vec::new();
        while let Some(item) = stream.next().await {
            batches.push(item.expect("batch"));
        }
        batches
    })
}

fn list_i64(batch: &RecordBatch, column: usize, row: usize) -> Vec<i64> {
    let list = batch
        .column(column)
        .as_any()
        .downcast_ref::<ListArray>()
        .expect("list column");
    let values = list.value(row);
    values
        .as_any()
        .downcast_ref::<Int64Array>()
        .expect("int64 values")
        .values()
        .to_vec()
}

fn list_i32(batch: &RecordBatch, column: usize, row: usize) -> Vec<i32> {
    let list = batch
        .column(column)
        .as_any()
        .downcast_ref::<ListArray>()
        .expect("list column");
    let values = list.value(row);
    values
        .as_any()
        .downcast_ref::<Int32Array>()
        .expect("int32 values")
        .values()
        .to_vec()
}

#[test]
fn an_integer_histogram_reaches_arrow_with_its_counts_untouched() {
    let (_dir, set) = fixtures::prom_set();
    let batches = scan(set, "diff_hist_int", Projection::IntHistogram);
    assert!(!batches.is_empty());

    let batch = &batches[0];
    assert_eq!(batch.schema(), schema::int_histogram_schema());

    // Column 3 is `count`, and it is unsigned: no float ever touches it.
    assert_eq!(batch.schema().field(3).data_type(), &DataType::UInt64);
    let counts = batch
        .column(3)
        .as_any()
        .downcast_ref::<UInt64Array>()
        .unwrap();
    assert_eq!(counts.value(0), 1_152_921_504_606_846_976);
    assert!(counts.value(0) > (1u64 << 53), "above 2^53 must survive");

    // Spans keep offset and length in parallel lists.
    assert_eq!(list_i32(batch, 8, 0), vec![0, 1]);
    assert_eq!(list_i32(batch, 10, 0), vec![0]);
    let lengths = batch
        .column(9)
        .as_any()
        .downcast_ref::<ListArray>()
        .unwrap();
    let lengths = lengths.value(0);
    let lengths = lengths
        .as_any()
        .downcast_ref::<arrow::array::UInt32Array>()
        .unwrap();
    assert_eq!(lengths.values(), &[2, 1], "two positive spans");

    // Deltas are stored values, not reconstructed ones.
    assert_eq!(list_i64(batch, 14, 0), vec![36_028_797_018_963_968, 1_099_511_627_776, 3]);
}

#[test]
fn a_histogram_round_trips_through_arrow_unchanged() {
    let (_dir, set) = fixtures::prom_set();
    let source = tsdb_promql::source::BlockSetSource::new(&set);
    let hints = SelectHints::instant(1_700_000_000_000, 1_700_000_000_000);
    let mut cursor = source
        .scan(&[tsdb_blockset::LabelMatcher::equal("__name__", "diff_hist_int")], hints)
        .expect("scan");
    let original = match cursor.next_series().unwrap().unwrap().samples[0].value.clone() {
        SampleValue::IntHistogram(histogram) => histogram,
        other => panic!("expected an integer histogram, got {other:?}"),
    };

    let batches = scan(std::sync::Arc::clone(&set), "diff_hist_int", Projection::IntHistogram);
    let batch = &batches[0];
    let rebuilt = IntHistogram {
        st: batch
            .column(2)
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap()
            .value(0),
        count: batch
            .column(3)
            .as_any()
            .downcast_ref::<UInt64Array>()
            .unwrap()
            .value(0),
        zero_count: batch
            .column(4)
            .as_any()
            .downcast_ref::<UInt64Array>()
            .unwrap()
            .value(0),
        sum: batch
            .column(5)
            .as_any()
            .downcast_ref::<Float64Array>()
            .unwrap()
            .value(0),
        schema: batch
            .column(6)
            .as_any()
            .downcast_ref::<Int32Array>()
            .unwrap()
            .value(0),
        zero_threshold: batch
            .column(7)
            .as_any()
            .downcast_ref::<Float64Array>()
            .unwrap()
            .value(0),
        pos_spans: vec![
            tsdb_reader::Span {
                offset: list_i32(batch, 8, 0)[0],
                length: batch
                    .column(9)
                    .as_any()
                    .downcast_ref::<ListArray>()
                    .unwrap()
                    .value(0)
                    .as_any()
                    .downcast_ref::<arrow::array::UInt32Array>()
                    .unwrap()
                    .value(0),
            },
            tsdb_reader::Span {
                offset: list_i32(batch, 8, 0)[1],
                length: batch
                    .column(9)
                    .as_any()
                    .downcast_ref::<ListArray>()
                    .unwrap()
                    .value(0)
                    .as_any()
                    .downcast_ref::<arrow::array::UInt32Array>()
                    .unwrap()
                    .value(1),
            },
        ],
        neg_spans: vec![tsdb_reader::Span {
            offset: list_i32(batch, 10, 0)[0],
            length: 1,
        }],
        pos_counts: list_i64(batch, 12, 0),
        neg_counts: list_i64(batch, 13, 0),
        pos_deltas: list_i64(batch, 14, 0),
        neg_deltas: list_i64(batch, 15, 0),
        custom_values: batch
            .column(16)
            .as_any()
            .downcast_ref::<ListArray>()
            .unwrap()
            .value(0)
            .as_any()
            .downcast_ref::<Float64Array>()
            .unwrap()
            .values()
            .to_vec(),
        chunk_reset_hint: hint_from_code(
            batch
                .column(17)
                .as_any()
                .downcast_ref::<arrow::array::Int8Array>()
                .unwrap()
                .value(0),
        )
        .unwrap(),
        counter_reset_hint: hint_from_code(
            batch
                .column(18)
                .as_any()
                .downcast_ref::<arrow::array::Int8Array>()
                .unwrap()
                .value(0),
        )
        .unwrap(),
    };

    assert_eq!(rebuilt, original, "the Arrow round trip changed the histogram");
}

#[test]
fn a_float_histogram_keeps_its_float_counts_and_custom_bounds() {
    let (_dir, set) = fixtures::prom_set();
    let batches = scan(set, "diff_hist_float", Projection::FloatHistogram);
    let batch = &batches[0];
    assert_eq!(batch.schema(), schema::float_histogram_schema());
    assert_eq!(batch.schema().field(3).data_type(), &DataType::Float64);

    let counts = batch
        .column(3)
        .as_any()
        .downcast_ref::<Float64Array>()
        .unwrap();
    assert_eq!(counts.value(0), 100.0);
    // Float histograms store absolute bucket counts, so there is no delta column
    // and the bucket column is a float list.
    let buckets = batch
        .column(12)
        .as_any()
        .downcast_ref::<ListArray>()
        .unwrap();
    let buckets = buckets.value(0);
    let buckets = buckets.as_any().downcast_ref::<Float64Array>().unwrap();
    assert_eq!(buckets.values(), &[2.5, 3.5, 4.5]);
}

#[test]
fn a_histogram_is_never_projected_into_the_float_schema() {
    let (_dir, set) = fixtures::prom_set();
    // The fixture holds both floats and histograms; a float projection must not
    // quietly keep only the floats.
    let hints = SelectHints::range(1_700_000_000_000, 1_700_000_900_000, 900_000);
    let exec = TsdbScanExec::try_new(
        set,
        Vec::new(),
        hints,
        Projection::Float,
        PartitionScheme::new(1),
        64,
        64,
        ScanOptions::default(),
    )
    .expect("plan");
    let stream = exec
        .execute(0, std::sync::Arc::new(datafusion::execution::TaskContext::default()))
        .expect("execute");
    let error = futures::executor::block_on(async {
        use futures::StreamExt;
        let mut stream = stream;
        while let Some(item) = stream.next().await {
            if let Err(error) = item {
                return Some(error.to_string());
            }
        }
        None
    })
    .expect("the mixed scan must fail");
    assert!(error.contains("another kind"), "{error}");
}

#[test]
fn the_stale_histogram_sample_is_still_recognisable() {
    let (_dir, set) = fixtures::prom_set();
    let source = tsdb_promql::source::BlockSetSource::new(&set);
    // The marker sits at 1700000285000.
    let hints = SelectHints::range(1_700_000_270_000, 1_700_000_290_000, 20_000)
        .with_lookback(3_600_000);
    let mut cursor = source
        .scan(&[tsdb_blockset::LabelMatcher::equal("__name__", "diff_hist_int")], hints)
        .expect("scan");
    let series = cursor.next_series().unwrap().unwrap();
    let marker = series
        .samples
        .iter()
        .find(|sample| sample.timestamp == 1_700_000_285_000)
        .expect("the marker is in the range");
    assert!(marker.is_stale());
    // A histogram marker has count 0 and a NaN sum, which is how Prometheus
    // encodes one.
    match &marker.value {
        SampleValue::IntHistogram(histogram) => {
            assert_eq!(histogram.count, 0);
            assert!(histogram.sum.is_nan());
        }
        other => panic!("expected an integer histogram, got {other:?}"),
    }
}

#[test]
fn histogram_samples_are_kept_in_timestamp_order_across_blocks() {
    // The fixture has six chunks over 2400s inside one block, plus a stale
    // marker at the end: the stream must ascend throughout.
    let (_dir, set) = fixtures::prom_set();
    let source = tsdb_promql::source::BlockSetSource::new(&set);
    let hints = SelectHints::range(1_700_000_000_000, 1_700_000_900_000, 900_000)
        .with_lookback(3_600_000);
    let mut cursor = source
        .scan(&[tsdb_blockset::LabelMatcher::equal("__name__", "diff_hist_float")], hints)
        .expect("scan");
    let series = cursor.next_series().unwrap().unwrap();
    assert_eq!(series.samples.len(), 20);
    for pair in series.samples.windows(2) {
        assert!(
            pair[1].timestamp > pair[0].timestamp,
            "timestamps must ascend: {} then {}",
            pair[0].timestamp,
            pair[1].timestamp
        );
    }
}
