//! From decoded TSDB samples to Arrow `RecordBatch`es.
//!
//! The conversion is intentionally dumb: it moves values, it does not interpret
//! them. In particular it never
//!
//! * converts an integer histogram count to `f64` (values above 2^53 would
//!   round, and the task list forbids the loss);
//! * turns a stale marker into a plain `NaN` (the reserved payload is what makes
//!   it a marker);
//! * changes a timestamp (no snapping to a step, no timezone).
//!
//! A [`SampleBatchBuilder`] collects rows for **all three** schemas at once and
//! emits one batch per schema that has rows. That way a page that mixes a float
//! series with a histogram series loses nothing and the caller does not have to
//! pre-partition by kind. Rows of a single series are never split across batches
//! by the builder itself; ordering inside a series is preserved because rows are
//! appended in the order the cursor produced them.

use std::sync::Arc;

use arrow::array::{
    ArrayBuilder, ArrayRef, Float64Builder, Int32Builder, Int64Builder, Int8Builder,
    ListBuilder, RecordBatch, UInt32Builder, UInt64Builder,
};
use arrow::datatypes::SchemaRef;
use tsdb_blockset::{FloatHistogram, IntHistogram, Sample, SampleValue};
use tsdb_reader::CounterResetHint;

use crate::error::{Error, Result};
use crate::schema;

/// One batch, tagged with the schema it uses.
#[derive(Debug, Clone)]
pub enum SampleBatch {
    /// Float samples, including stale markers.
    Float(RecordBatch),
    /// Native integer histograms.
    IntHistogram(RecordBatch),
    /// Native float histograms.
    FloatHistogram(RecordBatch),
}

impl SampleBatch {
    /// The batch, whichever schema it uses.
    pub fn batch(&self) -> &RecordBatch {
        match self {
            SampleBatch::Float(batch)
            | SampleBatch::IntHistogram(batch)
            | SampleBatch::FloatHistogram(batch) => batch,
        }
    }

    /// The schema of the batch.
    pub fn schema(&self) -> SchemaRef {
        self.batch().schema()
    }

    /// Number of rows.
    pub fn num_rows(&self) -> usize {
        self.batch().num_rows()
    }
}

/// Builds [`SampleBatch`]es out of cursor output.
#[derive(Debug, Default)]
pub struct SampleBatchBuilder {
    float: FloatRows,
    int_histogram: IntHistogramRows,
    float_histogram: FloatHistogramRows,
    rows: usize,
}

impl SampleBatchBuilder {
    /// A builder sized for roughly `capacity` rows.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            float: FloatRows::with_capacity(capacity),
            int_histogram: IntHistogramRows::default(),
            float_histogram: FloatHistogramRows::default(),
            rows: 0,
        }
    }

    /// Number of rows collected so far, across all three schemas.
    pub fn len(&self) -> usize {
        self.rows
    }

    /// True when nothing has been pushed yet.
    pub fn is_empty(&self) -> bool {
        self.rows == 0
    }

    /// Appends one sample of one series.
    pub fn push(&mut self, series_id: u64, sample: &Sample) -> Result<()> {
        if sample.timestamp == i64::MIN {
            // `i64::MIN` is not a valid timestamp and cannot be converted to
            // any narrower type, so it is rejected instead of being clamped.
            return Err(Error::Conversion(format!(
                "series {series_id}: timestamp {} is out of range",
                sample.timestamp
            )));
        }
        match &sample.value {
            SampleValue::Float(value) => self
                .float
                .push(series_id, sample.timestamp, *value),
            SampleValue::IntHistogram(histogram) => {
                self.int_histogram
                    .push(series_id, sample.timestamp, histogram);
            }
            SampleValue::FloatHistogram(histogram) => {
                self.float_histogram
                    .push(series_id, sample.timestamp, histogram);
            }
        }
        self.rows += 1;
        Ok(())
    }

    /// Builds the batches and resets the builder.
    ///
    /// One batch per schema that collected rows, in the fixed order float,
    /// integer histogram, float histogram.
    pub fn finish(&mut self) -> Result<Vec<SampleBatch>> {
        let mut batches = Vec::with_capacity(3);
        if !self.float.is_empty() {
            batches.push(SampleBatch::Float(RecordBatch::try_new(
                schema::sample_schema(),
                self.float.finish_arrays(),
            )?));
        }
        if !self.int_histogram.is_empty() {
            batches.push(SampleBatch::IntHistogram(RecordBatch::try_new(
                schema::int_histogram_schema(),
                self.int_histogram.finish_arrays(),
            )?));
        }
        if !self.float_histogram.is_empty() {
            batches.push(SampleBatch::FloatHistogram(RecordBatch::try_new(
                schema::float_histogram_schema(),
                self.float_histogram.finish_arrays(),
            )?));
        }
        self.rows = 0;
        Ok(batches)
    }
}

#[derive(Debug, Default)]
struct FloatRows {
    series_id: UInt64Builder,
    timestamp: Int64Builder,
    value: Float64Builder,
}

impl FloatRows {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            series_id: UInt64Builder::with_capacity(capacity),
            timestamp: Int64Builder::with_capacity(capacity),
            value: Float64Builder::with_capacity(capacity),
        }
    }

    fn is_empty(&self) -> bool {
        self.series_id.len() == 0
    }

    fn push(&mut self, series_id: u64, timestamp: i64, value: f64) {
        self.series_id.append_value(series_id);
        self.timestamp.append_value(timestamp);
        // Bit-for-bit, so a stale marker survives.
        self.value.append_value(value);
    }

    fn finish_arrays(&mut self) -> Vec<ArrayRef> {
        vec![
            Arc::new(self.series_id.finish()),
            Arc::new(self.timestamp.finish()),
            Arc::new(self.value.finish()),
        ]
    }
}

#[derive(Debug, Default)]
struct IntHistogramRows {
    series_id: UInt64Builder,
    timestamp: Int64Builder,
    start_timestamp: Int64Builder,
    count: UInt64Builder,
    zero_count: UInt64Builder,
    sum: Float64Builder,
    schema: Int32Builder,
    zero_threshold: Float64Builder,
    pos_span_offsets: ListBuilder<Int32Builder>,
    pos_span_lengths: ListBuilder<UInt32Builder>,
    neg_span_offsets: ListBuilder<Int32Builder>,
    neg_span_lengths: ListBuilder<UInt32Builder>,
    pos_counts: ListBuilder<Int64Builder>,
    neg_counts: ListBuilder<Int64Builder>,
    pos_deltas: ListBuilder<Int64Builder>,
    neg_deltas: ListBuilder<Int64Builder>,
    custom_values: ListBuilder<Float64Builder>,
    chunk_reset_hint: Int8Builder,
    counter_reset_hint: Int8Builder,
}

impl IntHistogramRows {
    fn is_empty(&self) -> bool {
        self.series_id.len() == 0
    }

    fn push(&mut self, series_id: u64, timestamp: i64, histogram: &IntHistogram) {
        self.series_id.append_value(series_id);
        self.timestamp.append_value(timestamp);
        self.start_timestamp.append_value(histogram.st);
        self.count.append_value(histogram.count);
        self.zero_count.append_value(histogram.zero_count);
        self.sum.append_value(histogram.sum);
        self.schema.append_value(histogram.schema);
        self.zero_threshold.append_value(histogram.zero_threshold);
        for span in &histogram.pos_spans {
            self.pos_span_offsets.values().append_value(span.offset);
            self.pos_span_lengths.values().append_value(span.length);
        }
        self.pos_span_offsets.append(true);
        self.pos_span_lengths.append(true);
        for span in &histogram.neg_spans {
            self.neg_span_offsets.values().append_value(span.offset);
            self.neg_span_lengths.values().append_value(span.length);
        }
        self.neg_span_offsets.append(true);
        self.neg_span_lengths.append(true);
        for value in &histogram.pos_counts {
            self.pos_counts.values().append_value(*value);
        }
        self.pos_counts.append(true);
        for value in &histogram.neg_counts {
            self.neg_counts.values().append_value(*value);
        }
        self.neg_counts.append(true);
        for value in &histogram.pos_deltas {
            self.pos_deltas.values().append_value(*value);
        }
        self.pos_deltas.append(true);
        for value in &histogram.neg_deltas {
            self.neg_deltas.values().append_value(*value);
        }
        self.neg_deltas.append(true);
        for value in &histogram.custom_values {
            self.custom_values.values().append_value(*value);
        }
        self.custom_values.append(true);
        self.chunk_reset_hint.append_value(hint_code(histogram.chunk_reset_hint));
        self.counter_reset_hint
            .append_value(hint_code(histogram.counter_reset_hint));
    }

    fn finish_arrays(&mut self) -> Vec<ArrayRef> {
        vec![
            Arc::new(self.series_id.finish()),
            Arc::new(self.timestamp.finish()),
            Arc::new(self.start_timestamp.finish()),
            Arc::new(self.count.finish()),
            Arc::new(self.zero_count.finish()),
            Arc::new(self.sum.finish()),
            Arc::new(self.schema.finish()),
            Arc::new(self.zero_threshold.finish()),
            Arc::new(self.pos_span_offsets.finish()),
            Arc::new(self.pos_span_lengths.finish()),
            Arc::new(self.neg_span_offsets.finish()),
            Arc::new(self.neg_span_lengths.finish()),
            Arc::new(self.pos_counts.finish()),
            Arc::new(self.neg_counts.finish()),
            Arc::new(self.pos_deltas.finish()),
            Arc::new(self.neg_deltas.finish()),
            Arc::new(self.custom_values.finish()),
            Arc::new(self.chunk_reset_hint.finish()),
            Arc::new(self.counter_reset_hint.finish()),
        ]
    }
}

#[derive(Debug, Default)]
struct FloatHistogramRows {
    series_id: UInt64Builder,
    timestamp: Int64Builder,
    start_timestamp: Int64Builder,
    count: Float64Builder,
    zero_count: Float64Builder,
    sum: Float64Builder,
    schema: Int32Builder,
    zero_threshold: Float64Builder,
    pos_span_offsets: ListBuilder<Int32Builder>,
    pos_span_lengths: ListBuilder<UInt32Builder>,
    neg_span_offsets: ListBuilder<Int32Builder>,
    neg_span_lengths: ListBuilder<UInt32Builder>,
    pos_buckets: ListBuilder<Float64Builder>,
    neg_buckets: ListBuilder<Float64Builder>,
    custom_values: ListBuilder<Float64Builder>,
    chunk_reset_hint: Int8Builder,
    counter_reset_hint: Int8Builder,
}

impl FloatHistogramRows {
    fn is_empty(&self) -> bool {
        self.series_id.len() == 0
    }

    fn push(&mut self, series_id: u64, timestamp: i64, histogram: &FloatHistogram) {
        self.series_id.append_value(series_id);
        self.timestamp.append_value(timestamp);
        self.start_timestamp.append_value(histogram.st);
        self.count.append_value(histogram.count);
        self.zero_count.append_value(histogram.zero_count);
        self.sum.append_value(histogram.sum);
        self.schema.append_value(histogram.schema);
        self.zero_threshold.append_value(histogram.zero_threshold);
        for span in &histogram.pos_spans {
            self.pos_span_offsets.values().append_value(span.offset);
            self.pos_span_lengths.values().append_value(span.length);
        }
        self.pos_span_offsets.append(true);
        self.pos_span_lengths.append(true);
        for span in &histogram.neg_spans {
            self.neg_span_offsets.values().append_value(span.offset);
            self.neg_span_lengths.values().append_value(span.length);
        }
        self.neg_span_offsets.append(true);
        self.neg_span_lengths.append(true);
        for value in &histogram.pos_buckets {
            self.pos_buckets.values().append_value(*value);
        }
        self.pos_buckets.append(true);
        for value in &histogram.neg_buckets {
            self.neg_buckets.values().append_value(*value);
        }
        self.neg_buckets.append(true);
        for value in &histogram.custom_values {
            self.custom_values.values().append_value(*value);
        }
        self.custom_values.append(true);
        self.chunk_reset_hint.append_value(hint_code(histogram.chunk_reset_hint));
        self.counter_reset_hint
            .append_value(hint_code(histogram.counter_reset_hint));
    }

    fn finish_arrays(&mut self) -> Vec<ArrayRef> {
        vec![
            Arc::new(self.series_id.finish()),
            Arc::new(self.timestamp.finish()),
            Arc::new(self.start_timestamp.finish()),
            Arc::new(self.count.finish()),
            Arc::new(self.zero_count.finish()),
            Arc::new(self.sum.finish()),
            Arc::new(self.schema.finish()),
            Arc::new(self.zero_threshold.finish()),
            Arc::new(self.pos_span_offsets.finish()),
            Arc::new(self.pos_span_lengths.finish()),
            Arc::new(self.neg_span_offsets.finish()),
            Arc::new(self.neg_span_lengths.finish()),
            Arc::new(self.pos_buckets.finish()),
            Arc::new(self.neg_buckets.finish()),
            Arc::new(self.custom_values.finish()),
            Arc::new(self.chunk_reset_hint.finish()),
            Arc::new(self.counter_reset_hint.finish()),
        ]
    }
}

/// The `i8` code of a reset hint, matching the TSDB's own 2-bit values.
fn hint_code(hint: CounterResetHint) -> i8 {
    match hint {
        CounterResetHint::Unknown => 0,
        CounterResetHint::CounterReset => 1,
        CounterResetHint::NotCounterReset => 2,
        CounterResetHint::GaugeType => 3,
    }
}

/// Reads a reset hint back out of its `i8` code.
pub fn hint_from_code(code: i8) -> Result<CounterResetHint> {
    match code {
        0 => Ok(CounterResetHint::Unknown),
        1 => Ok(CounterResetHint::CounterReset),
        2 => Ok(CounterResetHint::NotCounterReset),
        3 => Ok(CounterResetHint::GaugeType),
        other => Err(Error::Conversion(format!(
            "unknown counter reset hint code {other}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow::array::{Array, Float64Array, Int64Array, ListArray, UInt64Array};
    use tsdb_reader::{chunkenc::STALE_NAN_BITS, Span};

    fn int_histogram(count: u64) -> IntHistogram {
        IntHistogram {
            st: 0,
            count,
            zero_count: 1,
            sum: 12.5,
            schema: 2,
            zero_threshold: 0.001,
            pos_spans: vec![Span {
                offset: 0,
                length: 2,
            }],
            neg_spans: vec![],
            pos_counts: vec![3, 4],
            neg_counts: vec![],
            pos_deltas: vec![3, 1],
            neg_deltas: vec![],
            custom_values: vec![],
            chunk_reset_hint: CounterResetHint::Unknown,
            counter_reset_hint: CounterResetHint::NotCounterReset,
        }
    }

    fn float_histogram() -> FloatHistogram {
        FloatHistogram {
            st: 0,
            count: 1.5,
            zero_count: 0.5,
            sum: 3.25,
            schema: -1,
            zero_threshold: 0.01,
            pos_spans: vec![Span {
                offset: 1,
                length: 1,
            }],
            neg_spans: vec![],
            pos_buckets: vec![1.0],
            neg_buckets: vec![],
            custom_values: vec![0.5, 1.0],
            chunk_reset_hint: CounterResetHint::GaugeType,
            counter_reset_hint: CounterResetHint::GaugeType,
        }
    }

    #[test]
    fn float_samples_round_trip_bit_for_bit() {
        let mut builder = SampleBatchBuilder::default();
        builder.push(1, &Sample::float(10, 1.5)).unwrap();
        builder.push(2, &Sample::float(20, -2.5)).unwrap();
        let batches = builder.finish().unwrap();
        assert_eq!(batches.len(), 1);
        let batch = batches[0].batch();
        assert_eq!(batch.num_rows(), 2);
        assert_eq!(batch.schema(), schema::sample_schema());

        let ids = batch
            .column(0)
            .as_any()
            .downcast_ref::<UInt64Array>()
            .unwrap();
        assert_eq!(ids.values(), &[1, 2]);
        let timestamps = batch
            .column(1)
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap();
        assert_eq!(timestamps.values(), &[10, 20]);
        let values = batch
            .column(2)
            .as_any()
            .downcast_ref::<Float64Array>()
            .unwrap();
        assert_eq!(values.values(), &[1.5, -2.5]);
    }

    #[test]
    fn a_stale_marker_keeps_its_payload() {
        let mut builder = SampleBatchBuilder::default();
        let stale = Sample::float(1, f64::from_bits(STALE_NAN_BITS));
        builder.push(0, &stale).unwrap();
        let batches = builder.finish().unwrap();
        let values = batches[0]
            .batch()
            .column(2)
            .as_any()
            .downcast_ref::<Float64Array>()
            .unwrap();
        assert_eq!(values.value(0).to_bits(), STALE_NAN_BITS);
        // And is still recognisable after the round trip.
        let decoded = SampleValue::Float(values.value(0));
        assert!(decoded.is_stale());
    }

    #[test]
    fn an_integer_histogram_keeps_exact_counts() {
        // 2^60 does not survive a conversion to f64.
        let count = 1u64 << 60;
        let mut builder = SampleBatchBuilder::default();
        let sample = Sample {
            timestamp: 7,
            value: SampleValue::IntHistogram(int_histogram(count)),
        };
        builder.push(3, &sample).unwrap();
        let batches = builder.finish().unwrap();
        assert!(matches!(batches[0], SampleBatch::IntHistogram(_)));
        let batch = batches[0].batch();
        assert_eq!(batch.schema(), schema::int_histogram_schema());
        let counts = batch
            .column(3)
            .as_any()
            .downcast_ref::<UInt64Array>()
            .unwrap();
        assert_eq!(counts.value(0), count);
        let zero_counts = batch
            .column(4)
            .as_any()
            .downcast_ref::<UInt64Array>()
            .unwrap();
        assert_eq!(zero_counts.value(0), 1);

        // Spans keep both halves.
        let offsets = batch
            .column(8)
            .as_any()
            .downcast_ref::<ListArray>()
            .unwrap();
        let offsets = offsets.value(0);
        let offsets = offsets
            .as_any()
            .downcast_ref::<arrow::array::Int32Array>()
            .unwrap();
        assert_eq!(offsets.values(), &[0]);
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
        assert_eq!(lengths.values(), &[2]);

        // Deltas are preserved as stored.
        let deltas = batch
            .column(14)
            .as_any()
            .downcast_ref::<ListArray>()
            .unwrap();
        let deltas = deltas.value(0);
        let deltas = deltas
            .as_any()
            .downcast_ref::<arrow::array::Int64Array>()
            .unwrap();
        assert_eq!(deltas.values(), &[3, 1]);
    }

    #[test]
    fn a_float_histogram_keeps_float_counts() {
        let mut builder = SampleBatchBuilder::default();
        builder
            .push(
                4,
                &Sample {
                    timestamp: 1,
                    value: SampleValue::FloatHistogram(float_histogram()),
                },
            )
            .unwrap();
        let batches = builder.finish().unwrap();
        assert!(matches!(batches[0], SampleBatch::FloatHistogram(_)));
        let batch = batches[0].batch();
        let counts = batch
            .column(3)
            .as_any()
            .downcast_ref::<Float64Array>()
            .unwrap();
        assert_eq!(counts.value(0), 1.5);
        let custom = batch
            .column(14)
            .as_any()
            .downcast_ref::<ListArray>()
            .unwrap();
        let custom = custom.value(0);
        let custom = custom
            .as_any()
            .downcast_ref::<Float64Array>()
            .unwrap();
        assert_eq!(custom.values(), &[0.5, 1.0]);
    }

    #[test]
    fn a_mixed_page_yields_one_batch_per_kind() {
        let mut builder = SampleBatchBuilder::default();
        builder.push(0, &Sample::float(1, 1.0)).unwrap();
        builder
            .push(
                1,
                &Sample {
                    timestamp: 1,
                    value: SampleValue::IntHistogram(int_histogram(2)),
                },
            )
            .unwrap();
        builder.push(2, &Sample::float(2, 2.0)).unwrap();
        let batches = builder.finish().unwrap();
        assert_eq!(batches.len(), 2);
        assert_eq!(batches[0].num_rows(), 2, "two float rows");
        assert_eq!(batches[1].num_rows(), 1, "one histogram row");
        // The builder is reusable after finish.
        assert!(builder.is_empty());
    }

    #[test]
    fn an_empty_builder_produces_no_batch() {
        let mut builder = SampleBatchBuilder::default();
        assert!(builder.finish().unwrap().is_empty());
    }

    #[test]
    fn reset_hints_round_trip() {
        for hint in [
            CounterResetHint::Unknown,
            CounterResetHint::CounterReset,
            CounterResetHint::NotCounterReset,
            CounterResetHint::GaugeType,
        ] {
            assert_eq!(hint_from_code(hint_code(hint)).unwrap(), hint);
        }
        assert!(hint_from_code(9).is_err());
    }
}
