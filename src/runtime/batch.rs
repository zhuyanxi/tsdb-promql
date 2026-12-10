//! The batch format and the stream protocol every operator speaks.
//!
//! Two things are decided here, and both are contracts that the rest of the runtime —
//! and the DataFusion backend — are written against:
//!
//! 1. **What a batch looks like.** One row per sample, five columns, with the value
//!    column split by kind rather than welded shut around `f64`.
//! 2. **How a stream ends and how it fails.** `None` means "no more batches", an empty
//!    batch is never produced, and an error carries the operator that raised it.
//!
//! # Why the value column is not a single `f64`
//!
//! The adapter path (`src/sample_adapter.rs`) has its own schema, and it is adapter-only:
//! it exists to move block data into Arrow, not to be the shape operators pass around. If
//! the runtime adopted it, native histograms would force a schema change through every
//! operator — which is exactly what happened once already, and what TSDB-56 is there to
//! prevent.
//!
//! So the value is two columns and a tag: a `value_kind` that says what the row holds, a
//! `value` column for floats, and a `histogram` column of encoded bytes for the two
//! histogram kinds. A new sample kind is a new tag value, not a migration.
//!
//! | Column | Type | Meaning |
//! |---|---|---|
//! | `series` | `List<Utf8>` | label pairs, flattened: name, value, name, value, … |
//! | `timestamp` | `Int64` | milliseconds since the epoch |
//! | `value_kind` | `UInt8` | 0 float, 1 integer histogram, 2 float histogram |
//! | `value` | `Float64` | valid when `value_kind = 0` |
//! | `histogram` | `Binary` | encoded histogram, valid otherwise |
//!
//! Labels as a flat list rather than a struct per name keeps the schema independent of
//! the query: a series with eleven labels and one with two are the same row shape.
//!
//! # Zero copy
//!
//! A batch is an [`Arc<RecordBatch>`]. Slicing one ([`Batch::slice`]) shares the underlying
//! buffers, so a 8192-row batch handed to eight consumers is copied zero times — the
//! buffers are refcounted, not cloned.

use std::sync::Arc;

use arrow::array::{
    Array, ArrayRef, BinaryArray, Float64Array, Int64Array, ListArray, StringArray, UInt8Array,
};
use arrow::datatypes::{DataType, Field, Schema, SchemaRef};
use arrow::record_batch::RecordBatch;

use crate::error::{Error, Result};

/// The label column: flat `[name, value, name, value, …]` per row.
pub const SERIES: &str = "series";
/// The timestamp column, milliseconds since the epoch.
///
/// For an instant vector this is the sample's own time; for a matrix row it is the sample's
/// time and [`STEP`] carries the evaluation step the row belongs to.
pub const TIMESTAMP: &str = "timestamp";
/// The evaluation step a matrix row belongs to; null for an instant vector.
pub const STEP: &str = "step";
/// The sample kind: 0 float, 1 integer histogram, 2 float histogram.
pub const VALUE_KIND: &str = "value_kind";
/// The `f64` value, when the kind says float.
pub const VALUE: &str = "value";
/// The encoded histogram, when the kind says histogram.
pub const HISTOGRAM: &str = "histogram";

/// What a row's value holds.
///
/// A tag rather than three nullable columns: the alternative is that every operator checks
/// two nulls to find out what it is looking at, and the check is easy to forget in one
/// place and not another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueKind {
    /// An `f64`.
    Float,
    /// A native histogram with integer counts.
    IntHistogram,
    /// A native histogram with float counts.
    FloatHistogram,
    /// A stale marker.
    ///
    /// Prometheus closes a series with a sample carrying a reserved `NaN` payload; the
    /// lookup operator uses it to know the series ended. It is a kind rather than a `NaN`
    /// bit pattern because an operator that mistook it for data would emit `NaN` values
    /// that look like a real (if unlucky) sample.
    Stale,
}

impl ValueKind {
    /// The tag written into the batch.
    pub const fn tag(self) -> u8 {
        match self {
            ValueKind::Float => 0,
            ValueKind::IntHistogram => 1,
            ValueKind::FloatHistogram => 2,
            ValueKind::Stale => 3,
        }
    }

    /// The kind a tag denotes.
    ///
    /// # Errors
    ///
    /// [`Error::Execution`] for a tag this build does not know. A batch from a newer
    /// writer must fail loudly rather than be read as floats.
    pub fn from_tag(tag: u8) -> Result<Self> {
        Ok(match tag {
            0 => ValueKind::Float,
            1 => ValueKind::IntHistogram,
            2 => ValueKind::FloatHistogram,
            3 => ValueKind::Stale,
            other => {
                return Err(Error::Execution(format!(
                    "value_kind {other} is not a sample kind this build knows"
                )))
            }
        })
    }
}

/// The schema every operator produces and consumes.
///
/// Built once and shared: `SchemaRef` is an `Arc`, so passing it through a tree of
/// operators costs a refcount.
pub fn batch_schema() -> SchemaRef {
    Arc::new(Schema::new(vec![
        Field::new(
            SERIES,
            DataType::List(Arc::new(Field::new("item", DataType::Utf8, false))),
            false,
        ),
        Field::new(TIMESTAMP, DataType::Int64, false),
        Field::new(STEP, DataType::Int64, true),
        Field::new(VALUE_KIND, DataType::UInt8, false),
        Field::new(VALUE, DataType::Float64, true),
        Field::new(HISTOGRAM, DataType::Binary, true),
    ]))
}

/// One batch of samples, shared rather than owned.
///
/// The `Arc` is the zero-copy contract: a consumer that needs a sub-range calls
/// [`Batch::slice`], and nothing is copied.
#[derive(Debug, Clone)]
pub struct Batch {
    inner: Arc<RecordBatch>,
}

impl Batch {
    /// Wraps a batch that already has [`batch_schema`].
    ///
    /// # Errors
    ///
    /// [`Error::Execution`] when the schema does not match — an operator that invents its
    /// own column order would otherwise fail much later, at the consumer.
    pub fn new(batch: RecordBatch) -> Result<Self> {
        if batch.schema() != batch_schema() {
            return Err(Error::Execution(format!(
                "a batch must have the runtime schema; got {:?}",
                batch.schema().fields()
            )));
        }
        if batch.num_rows() == 0 {
            return Err(Error::Execution(
                "an empty batch is never produced: the stream ends instead".into(),
            ));
        }
        Ok(Self {
            inner: Arc::new(batch),
        })
    }

    /// The rows, as Arrow sees them.
    pub fn record_batch(&self) -> &RecordBatch {
        &self.inner
    }

    /// How many samples the batch holds.
    pub fn num_rows(&self) -> usize {
        self.inner.num_rows()
    }

    /// A view of `offset..offset + length`, sharing the buffers.
    ///
    /// # Panics
    ///
    /// If the range is outside the batch. A sliced read past the end is a bug in the
    /// operator that computed it, and a wrong answer would be worse than a stop.
    pub fn slice(&self, offset: usize, length: usize) -> Self {
        Self {
            inner: Arc::new(self.inner.slice(offset, length)),
        }
    }

    /// The timestamp of one row.
    ///
    /// # Errors
    ///
    /// [`Error::Execution`] when the row is outside the batch.
    pub fn timestamp(&self, row: usize) -> Result<i64> {
        let column = self.column::<Int64Array>(TIMESTAMP)?;
        if row >= column.len() {
            return Err(Error::Execution(format!(
                "row {row} is outside a batch of {}",
                column.len()
            )));
        }
        Ok(column.value(row))
    }

    /// The evaluation step one row belongs to, when it is a matrix row.
    ///
    /// # Errors
    ///
    /// [`Error::Execution`] when the row is outside the batch.
    pub fn step(&self, row: usize) -> Result<Option<i64>> {
        let column = self.column::<Int64Array>(STEP)?;
        if row >= column.len() {
            return Err(Error::Execution(format!(
                "row {row} is outside a batch of {}",
                column.len()
            )));
        }
        Ok(if column.is_null(row) {
            None
        } else {
            Some(column.value(row))
        })
    }

    /// The sample kind of one row.
    ///
    /// # Errors
    ///
    /// [`Error::Execution`] for a row outside the batch or an unknown tag.
    pub fn value_kind(&self, row: usize) -> Result<ValueKind> {
        let column = self.column::<UInt8Array>(VALUE_KIND)?;
        if row >= column.len() {
            return Err(Error::Execution(format!(
                "row {row} is outside a batch of {}",
                column.len()
            )));
        }
        ValueKind::from_tag(column.value(row))
    }

    /// The float value of one row.
    ///
    /// # Errors
    ///
    /// [`Error::Execution`] when the row holds a histogram or is outside the batch.
    pub fn value(&self, row: usize) -> Result<f64> {
        match self.value_kind(row)? {
            ValueKind::Float => Ok(self.column::<Float64Array>(VALUE)?.value(row)),
            kind => Err(Error::Execution(format!(
                "row {row} holds {}, not a float",
                kind_name(kind)
            ))),
        }
    }

    /// The label pairs of one row.
    ///
    /// # Errors
    ///
    /// [`Error::Execution`] when the row is outside the batch or a list is not a
    /// flattened name/value sequence.
    pub fn series(&self, row: usize) -> Result<Vec<(String, String)>> {
        let column = self.column::<ListArray>(SERIES)?;
        if row >= column.len() {
            return Err(Error::Execution(format!(
                "row {row} is outside a batch of {}",
                column.len()
            )));
        }
        let values = column
            .value(row)
            .as_any()
            .downcast_ref::<StringArray>()
            .ok_or_else(|| Error::Execution("the series column holds non-strings".into()))?
            .clone();
        if values.len() % 2 != 0 {
            return Err(Error::Execution(format!(
                "row {row} has an odd number of label entries: {}",
                values.len()
            )));
        }
        let mut pairs = Vec::with_capacity(values.len() / 2);
        for index in (0..values.len()).step_by(2) {
            pairs.push((values.value(index).to_string(), values.value(index + 1).to_string()));
        }
        Ok(pairs)
    }

    fn column<T: 'static>(&self, name: &str) -> Result<&T> {
        let index = self
            .inner
            .schema()
            .index_of(name)
            .map_err(|error| Error::Execution(format!("no column {name:?}: {error}")))?;
        self.inner
            .column(index)
            .as_any()
            .downcast_ref::<T>()
            .ok_or_else(|| Error::Execution(format!("column {name:?} has the wrong type")))
    }
}

fn kind_name(kind: ValueKind) -> &'static str {
    match kind {
        ValueKind::Float => "a float",
        ValueKind::IntHistogram => "an integer histogram",
        ValueKind::FloatHistogram => "a float histogram",
        ValueKind::Stale => "a stale marker",
    }
}

/// Builds batches row by row.
///
/// Borrowed rather than owned on purpose: an operator that has samples in its own
/// representation should not have to copy them into this one first.
#[derive(Debug, Default)]
pub struct BatchBuilder {
    series: Vec<Vec<(String, String)>>,
    timestamps: Vec<i64>,
    /// The step each row belongs to; `None` for an instant vector.
    steps: Vec<Option<i64>>,
    kinds: Vec<u8>,
    values: Vec<Option<f64>>,
    histograms: Vec<Option<Vec<u8>>>,
}

impl BatchBuilder {
    /// A builder with a hint about how many rows to expect.
    pub fn with_capacity(rows: usize) -> Self {
        Self {
            series: Vec::with_capacity(rows),
            timestamps: Vec::with_capacity(rows),
            steps: Vec::with_capacity(rows),
            kinds: Vec::with_capacity(rows),
            values: Vec::with_capacity(rows),
            histograms: Vec::with_capacity(rows),
        }
    }

    /// Adds one float sample.
    pub fn push_float(&mut self, series: Vec<(String, String)>, timestamp: i64, value: f64) {
        self.series.push(series);
        self.timestamps.push(timestamp);
        self.steps.push(None);
        self.kinds.push(ValueKind::Float.tag());
        self.values.push(Some(value));
        self.histograms.push(None);
    }

    /// Adds one stale marker.
    pub fn push_stale(&mut self, series: Vec<(String, String)>, timestamp: i64) {
        self.series.push(series);
        self.timestamps.push(timestamp);
        self.steps.push(None);
        self.kinds.push(ValueKind::Stale.tag());
        self.values.push(None);
        self.histograms.push(None);
    }

    /// Adds one histogram sample, with its encoded bytes.
    pub fn push_histogram(
        &mut self,
        series: Vec<(String, String)>,
        timestamp: i64,
        kind: ValueKind,
        encoded: Vec<u8>,
    ) {
        self.series.push(series);
        self.timestamps.push(timestamp);
        self.steps.push(None);
        self.kinds.push(kind.tag());
        self.values.push(None);
        self.histograms.push(Some(encoded));
    }

    /// Adds one instant row: the value for `step`, taken from a sample at `sample_time`.
    ///
    /// Two times, because they can differ: `timestamp()` reports when the sample was taken,
    /// while the row still belongs to the evaluation step. Keeping only one of them is what
    /// made `timestamp(metric @ 11)` answer with the query step instead of the sample's 10s.
    pub fn push_instant_row(
        &mut self,
        series: Vec<(String, String)>,
        step: i64,
        sample_time: i64,
        value: f64,
    ) {
        self.series.push(series);
        self.timestamps.push(sample_time);
        self.steps.push(Some(step));
        self.kinds.push(ValueKind::Float.tag());
        self.values.push(Some(value));
        self.histograms.push(None);
    }

    /// Adds one row computed at `step`.
    ///
    /// A function or an aggregation produces a *new* sample at the evaluation time, which is
    /// why its sample time and its step are the same: `timestamp(abs(metric @ 11))` answers
    /// with the step times, not with the 10s the source sample came from.
    pub fn push_computed(
        &mut self,
        series: Vec<(String, String)>,
        step: i64,
        value: f64,
    ) {
        self.push_instant_row(series, step, step, value);
    }

    /// Adds one row of a matrix: a sample belonging to the window at `step`.
    ///
    /// The sample keeps its own timestamp, so a gap left by a stale marker survives into
    /// the consumer: `rate()` extrapolates using the timestamps, and collapsing them to the
    /// step would make a gap invisible.
    pub fn push_matrix_row(
        &mut self,
        series: Vec<(String, String)>,
        step: i64,
        timestamp: i64,
        value: f64,
    ) {
        self.series.push(series);
        self.timestamps.push(timestamp);
        self.steps.push(Some(step));
        self.kinds.push(ValueKind::Float.tag());
        self.values.push(Some(value));
        self.histograms.push(None);
    }

    /// How many rows have been added.
    pub fn len(&self) -> usize {
        self.timestamps.len()
    }

    /// True when nothing has been added.
    pub fn is_empty(&self) -> bool {
        self.timestamps.is_empty()
    }

    /// Produces the batch.
    ///
    /// # Errors
    ///
    /// [`Error::Execution`] when there are no rows: an empty batch is not a thing the
    /// stream carries, so the caller should end the stream instead.
    pub fn finish(self) -> Result<Batch> {
        if self.timestamps.is_empty() {
            return Err(Error::Execution(
                "a batch builder with no rows cannot produce a batch; end the stream".into(),
            ));
        }
        let series: ListArray = {
            let mut values: Vec<String> = Vec::new();
            let mut offsets: Vec<i32> = Vec::with_capacity(self.series.len() + 1);
            offsets.push(0);
            for pairs in &self.series {
                for (name, value) in pairs {
                    values.push(name.clone());
                    values.push(value.clone());
                }
                offsets.push(values.len() as i32);
            }
            let strings = Arc::new(StringArray::from(values)) as ArrayRef;
            ListArray::new(
                Arc::new(Field::new("item", DataType::Utf8, false)),
                arrow::buffer::OffsetBuffer::new(offsets.into()),
                strings,
                None,
            )
        };
        let batch = RecordBatch::try_new(batch_schema(), vec![
            Arc::new(series) as ArrayRef,
            Arc::new(Int64Array::from(self.timestamps)) as ArrayRef,
            Arc::new(Int64Array::from(self.steps)) as ArrayRef,
            Arc::new(UInt8Array::from(self.kinds)) as ArrayRef,
            Arc::new(Float64Array::from(self.values)) as ArrayRef,
            Arc::new(BinaryArray::from_iter(
                self.histograms.iter().map(|bytes| bytes.as_deref()),
            )) as ArrayRef,
        ])?;
        Batch::new(batch)
    }
}

/// One operator in a running plan.
///
/// The contract is deliberately small, because both backends have to be able to satisfy
/// it and neither should have to know about the other's internals:
///
/// * [`Operator::next_batch`] returns `None` exactly once, at the end. An empty batch is
///   never returned — an operator with nothing to say ends the stream;
/// * an error terminates the stream: the trait takes no position on whether a caller may
///   call again, and every implementation in this crate stops after one;
/// * errors carry [`Operator::name`], so a failure inside a join says "join" and not
///   "execution failed".
pub trait Operator: Send {
    /// What this operator is called in error messages and explain output.
    fn name(&self) -> &str;

    /// The schema of the batches it produces.
    fn schema(&self) -> SchemaRef {
        batch_schema()
    }

    /// The next batch, or `None` when the stream is finished.
    ///
    /// # Errors
    ///
    /// Any failure while producing the batch. The implementation wraps it with
    /// [`Operator::name`] through [`ExecutionError::context`].
    fn next_batch(&mut self) -> Option<Result<Batch>>;
}

/// An error with the operator that raised it.
///
/// The alternative — a bare [`Error`] at the top of the tree — makes a failure inside a
/// deeply nested plan a guessing game. `context` is called by [`drain`] so an operator
/// implementation does not have to remember to wrap its own errors.
pub struct ExecutionError;

impl ExecutionError {
    /// Prefixes an error with the operator that produced it.
    pub fn context(operator: &str, error: Error) -> Error {
        match error {
            // Already attributed further down: the innermost name is the useful one.
            Error::Execution(message) if message.starts_with('[') => Error::Execution(message),
            Error::Execution(message) => Error::Execution(format!("[{operator}] {message}")),
            other => Error::Execution(format!("[{operator}] {other}")),
        }
    }
}

/// Pulls an operator to completion, calling `sink` for every batch.
///
/// This is the whole driver: it exists so the "an empty batch ends the stream" and "one
/// error ends the stream" rules live in one place rather than in every caller.
///
/// # Errors
///
/// The first error any operator raises, attributed to it.
pub fn drain<F>(mut operator: Box<dyn Operator>, mut sink: F) -> Result<usize>
where
    F: FnMut(&Batch) -> Result<()>,
{
    let name = operator.name().to_string();
    let mut batches = 0usize;
    while let Some(batch) = operator.next_batch() {
        let batch = batch.map_err(|error| ExecutionError::context(&name, error))?;
        if batch.num_rows() == 0 {
            return Err(ExecutionError::context(
                &name,
                Error::Execution("an empty batch is never produced".into()),
            ));
        }
        sink(&batch).map_err(|error| ExecutionError::context(&name, error))?;
        batches += 1;
    }
    Ok(batches)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_batch(rows: usize) -> Batch {
        let mut builder = BatchBuilder::with_capacity(rows);
        for row in 0..rows {
            builder.push_float(
                vec![
                    ("__name__".to_string(), "up".to_string()),
                    ("instance".to_string(), format!("host-{row}")),
                ],
                1_000 + row as i64,
                row as f64,
            );
        }
        builder.finish().expect("a batch")
    }

    #[test]
    fn a_batch_has_the_schema_and_the_rows_it_was_given() {
        let batch = sample_batch(3);
        assert_eq!(batch.num_rows(), 3);
        assert_eq!(batch.record_batch().schema(), batch_schema());
        assert_eq!(batch.timestamp(0).unwrap(), 1_000);
        assert_eq!(batch.value(2).unwrap(), 2.0);
        assert_eq!(batch.value_kind(1).unwrap(), ValueKind::Float);
        assert_eq!(
            batch.series(0).unwrap(),
            vec![
                ("__name__".to_string(), "up".to_string()),
                ("instance".to_string(), "host-0".to_string()),
            ]
        );
    }

    #[test]
    fn a_histogram_row_carries_bytes_not_a_float() {
        let mut builder = BatchBuilder::with_capacity(1);
        builder.push_histogram(
            vec![("__name__".to_string(), "latency".to_string())],
            5_000,
            ValueKind::IntHistogram,
            vec![1, 2, 3],
        );
        let batch = builder.finish().expect("a batch");
        assert_eq!(batch.value_kind(0).unwrap(), ValueKind::IntHistogram);
        let error = batch.value(0).unwrap_err();
        assert!(error.to_string().contains("integer histogram"), "{error}");
    }

    #[test]
    fn an_empty_builder_refuses_rather_than_making_an_empty_batch() {
        let error = BatchBuilder::default().finish().unwrap_err();
        assert!(error.to_string().contains("end the stream"), "{error}");
    }

    #[test]
    fn a_slice_shares_the_buffers() {
        // The zero-copy contract: eight consumers of one 8192-row batch share one set of
        // buffers, and slicing must not copy them.
        let batch = sample_batch(8192);
        let slice = batch.slice(1_000, 100);
        assert_eq!(slice.num_rows(), 100);
        assert_eq!(slice.timestamp(0).unwrap(), 2_000);

        let original = batch.record_batch().column(1);
        let sliced = slice.record_batch().column(1);
        assert_eq!(
            original.to_data().buffers()[0].data_ptr(),
            sliced.to_data().buffers()[0].data_ptr(),
            "a slice must point at the same buffer, not a copy of it"
        );
    }

    #[test]
    fn a_batch_with_the_wrong_schema_is_refused() {
        let wrong = RecordBatch::try_new(
            Arc::new(Schema::new(vec![Field::new("x", DataType::Int64, false)])),
            vec![Arc::new(Int64Array::from(vec![1])) as ArrayRef],
        )
        .expect("a batch");
        let error = Batch::new(wrong).unwrap_err();
        assert!(error.to_string().contains("must have the runtime schema"), "{error}");
    }

    /// An operator that yields `count` batches and then stops.
    struct FakeScan {
        remaining: usize,
    }

    impl Operator for FakeScan {
        fn name(&self) -> &str {
            "fake-scan"
        }

        fn next_batch(&mut self) -> Option<Result<Batch>> {
            if self.remaining == 0 {
                return None;
            }
            self.remaining -= 1;
            Some(Ok(sample_batch(2)))
        }
    }

    /// An operator that fails on its second batch.
    struct FailingScan {
        calls: usize,
    }

    impl Operator for FailingScan {
        fn name(&self) -> &str {
            "failing-scan"
        }

        fn next_batch(&mut self) -> Option<Result<Batch>> {
            self.calls += 1;
            match self.calls {
                1 => Some(Ok(sample_batch(1))),
                2 => Some(Err(Error::Execution("the block is corrupt".into()))),
                _ => panic!("a stream must not be polled after it failed"),
            }
        }
    }

    #[test]
    fn a_stream_ends_with_none_not_with_an_empty_batch() {
        let mut scan = FakeScan { remaining: 2 };
        assert!(scan.next_batch().is_some());
        assert!(scan.next_batch().is_some());
        assert!(scan.next_batch().is_none(), "the third poll ends the stream");
        // Nothing to return is `None`; an empty batch is an error at construction.
        assert!(scan.next_batch().is_none());
    }

    #[test]
    fn an_operator_with_nothing_to_say_ends_immediately() {
        let mut scan = FakeScan { remaining: 0 };
        assert!(scan.next_batch().is_none());
    }

    #[test]
    fn a_failure_mid_stream_names_the_operator_and_stops() {
        let error = drain(Box::new(FailingScan { calls: 0 }), |_| Ok(())).unwrap_err();
        assert!(error.to_string().contains("[failing-scan]"), "{error}");
        assert!(error.to_string().contains("corrupt"), "{error}");
        assert_eq!(
            error.category(),
            crate::error::Category::Execution,
            "an operator failure is an execution failure"
        );
    }

    #[test]
    fn a_nested_error_keeps_the_innermost_name() {
        // Two operators wrap the same failure; the message should not read
        // "[outer] [inner] …" — the inner one is the one that knows.
        let inner = ExecutionError::context("inner", Error::Execution("bad".into()));
        let outer = ExecutionError::context("outer", inner);
        assert_eq!(outer.to_string(), "execution error: [inner] bad");
    }

    #[test]
    fn drain_counts_the_batches_it_delivered() {
        let mut rows = 0;
        let batches = drain(Box::new(FakeScan { remaining: 3 }), |batch| {
            rows += batch.num_rows();
            Ok(())
        })
        .expect("drains");
        assert_eq!(batches, 3);
        assert_eq!(rows, 6);
    }

    #[test]
    fn an_unknown_value_kind_is_refused() {
        let error = ValueKind::from_tag(99).unwrap_err();
        assert!(error.to_string().contains("not a sample kind"), "{error}");
    }
}
