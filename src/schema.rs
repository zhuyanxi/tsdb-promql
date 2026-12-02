//! The Arrow contract of the adapter.
//!
//! Every batch that leaves this crate has one of the three schemas below. They
//! are the interface between the adapter, the DataFusion scan plan and the
//! reference evaluator, and they are deliberately *lossless*: nothing that the
//! TSDB stores is coerced while it is being moved into Arrow.
//!
//! # Why three schemas and not one
//!
//! A float sample and an integer histogram cannot share a column without
//! converting one of them. Prometheus itself keeps them in different chunk
//! encodings for the same reason, and the task list forbids converting integer
//! histogram counts to `f64` (values above 2^53 would round). So a batch is
//! homogeneous:
//!
//! | Schema | Sample kind | Value columns |
//! |---|---|---|
//! | [`sample_schema`] | float, including stale markers | `value: Float64` |
//! | [`int_histogram_schema`] | native integer histogram | `count/zero_count: UInt64`, `pos_counts/neg_deltas: List<Int64>` |
//! | [`float_histogram_schema`] | native float histogram | `count/zero_count: Float64`, `pos_buckets: List<Float64>` |
//!
//! A series is homogeneous in practice (Prometheus rejects mixing float and
//! histogram samples in one series), so a reader picks the schema once per
//! series. Should a malformed block mix them, [`crate::sample_adapter`] fails
//! with [`crate::Error::Conversion`] instead of silently splitting the series.
//!
//! # Stale markers
//!
//! A stale marker is a float sample whose value is the reserved NaN payload
//! `0x7ff0000000000002`. It is stored in `value` bit for bit, so
//! `SampleValue::is_stale` still recognises it after a round trip through
//! Arrow. Nothing in the schema flags it separately: Prometheus does not either,
//! and a separate boolean column would be a second source of truth.
//!
//! # Timestamps
//!
//! `timestamp` is `Int64` milliseconds since the Unix epoch, the same unit and
//! range the TSDB uses. `Timestamp(Millisecond, None)` would be more idiomatic
//! for Arrow consumers but adds a timezone/unit conversion layer that PromQL
//! does not have; the unit is documented here and enforced by construction.

use std::sync::Arc;

use arrow::datatypes::{DataType, Field, Schema, SchemaRef};

/// Column holding the query-scoped series id (`tsdb_blockset::SeriesId`).
pub const COL_SERIES_ID: &str = "series_id";
/// Column holding the sample timestamp in milliseconds since the Unix epoch.
pub const COL_TIMESTAMP: &str = "timestamp";
/// Column holding a float sample value (or a stale marker).
pub const COL_VALUE: &str = "value";
/// Column holding a histogram bucket start timestamp.
pub const COL_START_TIMESTAMP: &str = "start_timestamp";
/// Column holding the number of observations in a histogram.
pub const COL_COUNT: &str = "count";
/// Column holding the number of observations inside the zero bucket.
pub const COL_ZERO_COUNT: &str = "zero_count";
/// Column holding the sum of the observed values.
pub const COL_SUM: &str = "sum";
/// Column holding the histogram bucket schema (resolution exponent).
pub const COL_SCHEMA: &str = "schema";
/// Column holding the width of the zero bucket.
pub const COL_ZERO_THRESHOLD: &str = "zero_threshold";
/// Column holding the offsets of the populated positive bucket runs.
pub const COL_POS_SPAN_OFFSETS: &str = "pos_span_offsets";
/// Column holding the lengths of the populated positive bucket runs.
pub const COL_POS_SPAN_LENGTHS: &str = "pos_span_lengths";
/// Column holding the offsets of the populated negative bucket runs.
pub const COL_NEG_SPAN_OFFSETS: &str = "neg_span_offsets";
/// Column holding the lengths of the populated negative bucket runs.
pub const COL_NEG_SPAN_LENGTHS: &str = "neg_span_lengths";
/// Column holding absolute positive bucket counts.
pub const COL_POS_COUNTS: &str = "pos_counts";
/// Column holding absolute negative bucket counts.
pub const COL_NEG_COUNTS: &str = "neg_counts";
/// Column holding the stored positive bucket deltas.
pub const COL_POS_DELTAS: &str = "pos_deltas";
/// Column holding the stored negative bucket deltas.
pub const COL_NEG_DELTAS: &str = "neg_deltas";
/// Column holding float positive bucket counts.
pub const COL_POS_BUCKETS: &str = "pos_buckets";
/// Column holding float negative bucket counts.
pub const COL_NEG_BUCKETS: &str = "neg_buckets";
/// Column holding the custom bucket bounds of a custom-bucketed histogram.
pub const COL_CUSTOM_VALUES: &str = "custom_values";
/// Column holding the chunk-level counter reset hint.
pub const COL_CHUNK_RESET_HINT: &str = "chunk_reset_hint";
/// Column holding the per-sample counter reset hint.
pub const COL_COUNTER_RESET_HINT: &str = "counter_reset_hint";

fn series_id_field() -> Field {
    Field::new(COL_SERIES_ID, DataType::UInt64, false)
}

fn timestamp_field() -> Field {
    Field::new(COL_TIMESTAMP, DataType::Int64, false)
}

/// Schema of a float sample batch.
///
/// ```text
/// series_id: UInt64
/// timestamp: Int64      // ms since epoch
/// value:     Float64    // stale marker == the reserved NaN payload
/// ```
pub fn sample_schema() -> SchemaRef {
    Arc::new(Schema::new(vec![
        series_id_field(),
        timestamp_field(),
        Field::new(COL_VALUE, DataType::Float64, false),
    ]))
}

/// Schema of an integer-histogram sample batch.
///
/// `count`, `zero_count`, the bucket counts and the deltas stay integers; only
/// `sum` and `zero_threshold` are floats, exactly as Prometheus stores them.
pub fn int_histogram_schema() -> SchemaRef {
    Arc::new(Schema::new(int_histogram_fields()))
}

/// Schema of a float-histogram sample batch.
pub fn float_histogram_schema() -> SchemaRef {
    Arc::new(Schema::new(float_histogram_fields()))
}

fn int_histogram_fields() -> Vec<Field> {
    vec![
        series_id_field(),
        timestamp_field(),
        Field::new(COL_START_TIMESTAMP, DataType::Int64, false),
        Field::new(COL_COUNT, DataType::UInt64, false),
        Field::new(COL_ZERO_COUNT, DataType::UInt64, false),
        Field::new(COL_SUM, DataType::Float64, false),
        Field::new(COL_SCHEMA, DataType::Int32, false),
        Field::new(COL_ZERO_THRESHOLD, DataType::Float64, false),
        list_field(COL_POS_SPAN_OFFSETS, DataType::Int32),
        list_field(COL_POS_SPAN_LENGTHS, DataType::UInt32),
        list_field(COL_NEG_SPAN_OFFSETS, DataType::Int32),
        list_field(COL_NEG_SPAN_LENGTHS, DataType::UInt32),
        list_field(COL_POS_COUNTS, DataType::Int64),
        list_field(COL_NEG_COUNTS, DataType::Int64),
        list_field(COL_POS_DELTAS, DataType::Int64),
        list_field(COL_NEG_DELTAS, DataType::Int64),
        list_field(COL_CUSTOM_VALUES, DataType::Float64),
        Field::new(COL_CHUNK_RESET_HINT, DataType::Int8, false),
        Field::new(COL_COUNTER_RESET_HINT, DataType::Int8, false),
    ]
}

fn float_histogram_fields() -> Vec<Field> {
    vec![
        series_id_field(),
        timestamp_field(),
        Field::new(COL_START_TIMESTAMP, DataType::Int64, false),
        Field::new(COL_COUNT, DataType::Float64, false),
        Field::new(COL_ZERO_COUNT, DataType::Float64, false),
        Field::new(COL_SUM, DataType::Float64, false),
        Field::new(COL_SCHEMA, DataType::Int32, false),
        Field::new(COL_ZERO_THRESHOLD, DataType::Float64, false),
        list_field(COL_POS_SPAN_OFFSETS, DataType::Int32),
        list_field(COL_POS_SPAN_LENGTHS, DataType::UInt32),
        list_field(COL_NEG_SPAN_OFFSETS, DataType::Int32),
        list_field(COL_NEG_SPAN_LENGTHS, DataType::UInt32),
        list_field(COL_POS_BUCKETS, DataType::Float64),
        list_field(COL_NEG_BUCKETS, DataType::Float64),
        list_field(COL_CUSTOM_VALUES, DataType::Float64),
        Field::new(COL_CHUNK_RESET_HINT, DataType::Int8, false),
        Field::new(COL_COUNTER_RESET_HINT, DataType::Int8, false),
    ]
}

fn list_field(name: &str, element: DataType) -> Field {
    Field::new(
        name,
        DataType::List(Arc::new(Field::new("item", element, true))),
        false,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn float_samples_use_three_columns() {
        let schema = sample_schema();
        assert_eq!(schema.fields().len(), 3);
        assert_eq!(schema.field(0).name(), COL_SERIES_ID);
        assert_eq!(schema.field(1).data_type(), &DataType::Int64);
        assert_eq!(schema.field(2).data_type(), &DataType::Float64);
        // A batch with nulls would let a broken reader drop a sample silently.
        assert!(schema.fields().iter().all(|f| !f.is_nullable()));
    }

    #[test]
    fn integer_histograms_keep_integer_counts() {
        let schema = int_histogram_schema();
        let count = schema.field_with_name(COL_COUNT).unwrap();
        assert_eq!(count.data_type(), &DataType::UInt64);
        let zero = schema.field_with_name(COL_ZERO_COUNT).unwrap();
        assert_eq!(zero.data_type(), &DataType::UInt64);
        let deltas = schema.field_with_name(COL_POS_DELTAS).unwrap();
        match deltas.data_type() {
            DataType::List(item) => assert_eq!(item.data_type(), &DataType::Int64),
            other => panic!("expected a list of i64, got {other}"),
        }
        // The sum of a histogram is a float in Prometheus, and stays one.
        assert_eq!(
            schema.field_with_name(COL_SUM).unwrap().data_type(),
            &DataType::Float64
        );
    }

    #[test]
    fn float_histograms_use_float_counts_and_no_deltas() {
        let schema = float_histogram_schema();
        assert_eq!(
            schema.field_with_name(COL_COUNT).unwrap().data_type(),
            &DataType::Float64
        );
        assert!(schema.field_with_name(COL_POS_BUCKETS).is_ok());
        // A float histogram stores absolute counts, so there are no deltas.
        assert!(schema.field_with_name(COL_POS_DELTAS).is_err());
    }

    #[test]
    fn the_three_schemas_are_distinguishable() {
        assert_ne!(sample_schema(), int_histogram_schema());
        assert_ne!(int_histogram_schema(), float_histogram_schema());
        assert_ne!(sample_schema(), float_histogram_schema());
    }
}
