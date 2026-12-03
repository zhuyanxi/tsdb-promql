//! A DataFusion `ExecutionPlan` over a block set.
//!
//! This is the leaf of a physical plan: it has no children, it produces
//! `RecordBatch`es in one of the schemas from [`crate::schema`], and it declares
//! the two properties a downstream operator is allowed to rely on.
//!
//! # The contract this plan declares
//!
//! * **partitioning** — `UnknownPartitioning(n)`. Partition `p` owns whole
//!   series ([`crate::partition`]), so the union of the partitions is the whole
//!   result and no series is computed twice.
//! * **ordering** — within a partition, batches follow the series order of the
//!   block set (ascending label set) and, inside a series, ascending timestamp.
//!   The plan therefore declares `series_id` ascending, which is what a
//!   downstream `rate()` or `sum by (...)` needs to keep a series contiguous.
//! * **boundedness** — `Bounded`: the input is a fixed set of immutable blocks.
//!
//! # One sample kind per plan
//!
//! A batch has one schema, so a plan projects one sample kind
//! ([`Projection`]). When the scan meets a series of a different kind it fails
//! with [`Error::Unsupported`] instead of dropping it or converting it: a float
//! column cannot carry an integer histogram without losing precision, and
//! silently skipping the series would make `sum()` return a plausible wrong
//! number.
//!
//! # Blocking reads
//!
//! `execute` returns a stream whose `poll_next` reads from disk (mmap'd pages,
//! decoded chunks). That is deliberate: it keeps the plan usable from a plain
//! `futures` executor and from tests without a runtime. A production deployment
//! should poll this stream from a blocking-friendly context (for example
//! `spawn_blocking` per partition), because a poll can take a disk read's worth
//! of time. This is the reason the plan is not advertised as "async I/O".

use std::fmt;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use arrow::datatypes::SchemaRef;
use datafusion::error::{DataFusionError, Result as DfResult};
use datafusion::execution::{SendableRecordBatchStream, TaskContext};
use datafusion::physical_expr::equivalence::EquivalenceProperties;
use datafusion::physical_plan::execution_plan::{Boundedness, EmissionType};
use datafusion::physical_plan::stream::RecordBatchStreamAdapter;
use datafusion::physical_plan::{
    DisplayAs, DisplayFormatType, ExecutionPlan, Partitioning, PlanProperties,
};
use futures::Stream;
use tsdb_blockset::{BlockSet, LabelMatcher, QueryStats};

use crate::error::{Error, Result};
use crate::hints::SelectHints;
use crate::partition::PartitionScheme;
use crate::sample_adapter::{SampleBatch, SampleBatchBuilder};
use crate::schema;
use crate::source::{PagedCursor, ScanOptions, SeriesCursor};

/// Which sample kind a scan produces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Projection {
    /// Float samples, including stale markers.
    #[default]
    Float,
    /// Native integer histograms.
    IntHistogram,
    /// Native float histograms.
    FloatHistogram,
}

impl Projection {
    /// The Arrow schema of a batch of this kind.
    pub fn schema(&self) -> SchemaRef {
        match self {
            Projection::Float => schema::sample_schema(),
            Projection::IntHistogram => schema::int_histogram_schema(),
            Projection::FloatHistogram => schema::float_histogram_schema(),
        }
    }

    fn matches(&self, batch: &SampleBatch) -> bool {
        matches!(
            (self, batch),
            (Projection::Float, SampleBatch::Float(_))
                | (Projection::IntHistogram, SampleBatch::IntHistogram(_))
                | (Projection::FloatHistogram, SampleBatch::FloatHistogram(_))
        )
    }
}

/// A scan over one selector's series in a block set.
///
/// [`Self::new`] uses the defaults measured to be worth having: the float
/// projection, one partition (partitions currently cost more than they save,
/// gap G3) and a page of 1024 series.
#[derive(Debug)]
pub struct TsdbScanExec {
    set: Arc<BlockSet>,
    matchers: Vec<LabelMatcher>,
    hints: SelectHints,
    projection: Projection,
    partitions: PartitionScheme,
    page_series: usize,
    batch_series: usize,
    max_rows: usize,
    options: ScanOptions,
    properties: Arc<PlanProperties>,
}

impl TsdbScanExec {
    /// Builds a scan with the measured defaults: float projection, one
    /// partition, 1024 series per page, 8192 rows per batch.
    ///
    /// The page size is not arbitrary. The paged cursor walks the series
    /// metadata once per page (gap G3), so its cost is `O(series^2 / page)`:
    /// at 20 000 series a 1024-series page is 2.6x faster than 256 for ~10 MiB
    /// more resident memory (`docs/performance.md` §5.2).
    pub fn new(
        set: Arc<BlockSet>,
        matchers: Vec<LabelMatcher>,
        hints: SelectHints,
        options: ScanOptions,
    ) -> Result<Self> {
        Self::try_new(
            set,
            matchers,
            hints,
            Projection::Float,
            PartitionScheme::new(1),
            1024,
            8192,
            options,
        )
    }

    /// Builds a scan with every knob exposed.
    ///
    /// `page_series` is how many series a partition materialises before the
    /// underlying series set is re-opened (see gap G3); `batch_series` and
    /// `max_rows` bound how much one `RecordBatch` carries.
    #[allow(clippy::too_many_arguments)]
    pub fn try_new(
        set: Arc<BlockSet>,
        matchers: Vec<LabelMatcher>,
        hints: SelectHints,
        projection: Projection,
        partitions: PartitionScheme,
        page_series: usize,
        max_rows: usize,
        options: ScanOptions,
    ) -> Result<Self> {
        // An invalid regex must fail when the plan is built, not at the first
        // poll: a plan that is accepted but never runs is a bug report waiting
        // to happen.
        crate::source::select_request(&matchers, hints)?;
        // Contiguous partitioning needs the number of series to cut the range,
        // and a streaming scan does not know it before the last series has been
        // emitted. Round-robin assigns by index alone, so it is the only scheme
        // this plan can honour without a counting pass.
        if partitions.strategy() != crate::partition::PartitionStrategy::RoundRobin {
            return Err(Error::InvalidQuery(
                "TsdbScanExec supports round-robin partitioning only; contiguous partitioning \
                 needs a series count that a streaming scan does not have"
                    .into(),
            ));
        }
        let schema = projection.schema();
        let eq = EquivalenceProperties::new(Arc::clone(&schema));
        let properties = Arc::new(PlanProperties::new(
            eq,
            Partitioning::UnknownPartitioning(partitions.partitions()),
            EmissionType::Incremental,
            Boundedness::Bounded,
        ));
        Ok(Self {
            set,
            matchers,
            hints,
            projection,
            partitions,
            page_series: page_series.max(1),
            // One series per batch would mean one tiny batch per series; 64 keeps
            // a batch large enough to be worth passing downstream while staying
            // far below the row cap for a normal window.
            batch_series: 64,
            max_rows: max_rows.max(1),
            options,
            properties,
        })
    }

    /// Overrides how many series one `RecordBatch` may carry.
    pub fn with_batch_series(mut self, batch_series: usize) -> Self {
        self.batch_series = batch_series.max(1);
        self
    }

    /// The matchers this scan applies.
    pub fn matchers(&self) -> &[LabelMatcher] {
        &self.matchers
    }

    /// The time hints this scan was built from.
    pub fn hints(&self) -> SelectHints {
        self.hints
    }

    /// The sample kind this scan produces.
    pub fn projection(&self) -> Projection {
        self.projection
    }

    /// The partition scheme in use.
    pub fn partition_scheme(&self) -> PartitionScheme {
        self.partitions
    }
}

impl DisplayAs for TsdbScanExec {
    fn fmt_as(&self, _t: DisplayFormatType, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "TsdbScanExec: matchers={}, range=[{}, {}), projection={:?}, partitions={}",
            self.matchers.len(),
            self.hints.start_ms - self.hints.window_ms() - self.hints.offset_ms,
            self.hints.end_ms - self.hints.offset_ms,
            self.projection,
            self.partitions.partitions()
        )
    }
}

impl ExecutionPlan for TsdbScanExec {
    fn name(&self) -> &str {
        "TsdbScanExec"
    }

    fn properties(&self) -> &Arc<PlanProperties> {
        &self.properties
    }

    fn children(&self) -> Vec<&Arc<dyn ExecutionPlan>> {
        Vec::new()
    }

    fn apply_expressions(
        &self,
        _f: &mut dyn FnMut(
            &Arc<dyn datafusion::physical_expr::PhysicalExpr>,
        ) -> DfResult<datafusion::common::tree_node::TreeNodeRecursion>,
    ) -> DfResult<datafusion::common::tree_node::TreeNodeRecursion> {
        // A leaf with no predicate: there is nothing to rewrite.
        Ok(datafusion::common::tree_node::TreeNodeRecursion::Continue)
    }

    #[allow(deprecated)]
    fn with_new_children(
        self: Arc<Self>,
        children: Vec<Arc<dyn ExecutionPlan>>,
    ) -> DfResult<Arc<dyn ExecutionPlan>> {
        if children.is_empty() {
            Ok(self)
        } else {
            Err(DataFusionError::Plan(format!(
                "TsdbScanExec is a leaf and takes no children, got {}",
                children.len()
            )))
        }
    }

    fn execute(
        &self,
        partition: usize,
        _context: Arc<TaskContext>,
    ) -> DfResult<SendableRecordBatchStream> {
        let schema = self.projection.schema();
        if partition >= self.partitions.partitions() {
            return Err(DataFusionError::Plan(format!(
                "partition {partition} is out of range, the plan has {}",
                self.partitions.partitions()
            )));
        }
        let cursor = PagedCursor::new(
            Arc::clone(&self.set),
            self.matchers.clone(),
            self.hints,
            self.page_series,
            self.options.clone(),
        )
        .map_err(to_df_error)?;
        let iter = ScanBatchIter {
            cursor,
            projection: self.projection,
            scheme: self.partitions,
            partition,
            batch_series: self.batch_series,
            max_rows: self.max_rows,
            series_index: 0,
            pending: std::collections::VecDeque::new(),
            finished: false,
        };
        let stream = BatchStream { iter };
        Ok(Box::pin(RecordBatchStreamAdapter::new(schema, stream)))
    }
}

fn to_df_error(error: Error) -> DataFusionError {
    match error {
        Error::BlockSet(inner) => DataFusionError::External(Box::new(inner)),
        Error::Arrow(inner) => DataFusionError::ArrowError(Box::new(inner), None),
        Error::DataFusion(inner) => inner,
        other => DataFusionError::Execution(other.to_string()),
    }
}

/// Turns cursor output into batches, one series group at a time.
struct ScanBatchIter {
    cursor: PagedCursor,
    projection: Projection,
    scheme: PartitionScheme,
    partition: usize,
    batch_series: usize,
    max_rows: usize,
    /// Global index of the last series pulled from the cursor.
    series_index: usize,
    pending: std::collections::VecDeque<SampleBatch>,
    finished: bool,
}

impl ScanBatchIter {
    /// Counters for the series this partition consumed.
    fn stats(&self) -> QueryStats {
        self.cursor.stats()
    }

    fn next_batch(&mut self) -> Result<Option<arrow::array::RecordBatch>> {
        loop {
            if let Some(batch) = self.pending.pop_front() {
                return Ok(Some(batch.batch().clone()));
            }
            if self.finished {
                return Ok(None);
            }

            let mut builder = SampleBatchBuilder::with_capacity(self.max_rows.min(1024));
            let mut series_in_batch = 0usize;
            let mut rows = 0usize;
            let mut saw_other_kind = false;

            while series_in_batch < self.batch_series && rows < self.max_rows {
                let series = match self.cursor.next_series()? {
                    Some(series) => series,
                    None => {
                        self.finished = true;
                        break;
                    }
                };
                let index = self.series_index;
                self.series_index += 1;
                // A series is never split across partitions, so a partition that
                // does not own it simply does not emit it.
                if !self.scheme.owns(self.partition, index, usize::MAX) {
                    continue;
                }
                for sample in &series.samples {
                    builder.push(series.id_u64(), sample)?;
                }
                series_in_batch += 1;
                rows += series.samples.len();
            }

            let batches = builder.finish()?;
            for batch in batches {
                if self.projection.matches(&batch) {
                    self.pending.push_back(batch);
                } else if batch.num_rows() > 0 {
                    saw_other_kind = true;
                }
            }
            if saw_other_kind {
                return Err(Error::Unsupported(format!(
                    "the scan projects {:?} samples but the selector matched a series of another \
                     kind; build a plan with the matching Projection",
                    self.projection
                )));
            }
            if self.pending.is_empty() && self.finished {
                return Ok(None);
            }
        }
    }
}

/// The stream handed to DataFusion.
struct BatchStream {
    iter: ScanBatchIter,
}

impl Stream for BatchStream {
    type Item = DfResult<arrow::array::RecordBatch>;

    fn poll_next(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        match this.iter.next_batch() {
            Ok(Some(batch)) => Poll::Ready(Some(Ok(batch))),
            Ok(None) => Poll::Ready(None),
            Err(error) => Poll::Ready(Some(Err(to_df_error(error)))),
        }
    }
}

impl fmt::Debug for ScanBatchIter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScanBatchIter")
            .field("projection", &self.projection)
            .field("partition", &self.partition)
            .field("series_index", &self.series_index)
            .field("pending", &self.pending.len())
            .field("stats", &self.stats())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_projection_has_its_own_schema() {
        assert_eq!(Projection::Float.schema(), schema::sample_schema());
        assert_eq!(
            Projection::IntHistogram.schema(),
            schema::int_histogram_schema()
        );
        assert_eq!(
            Projection::FloatHistogram.schema(),
            schema::float_histogram_schema()
        );
    }

    #[test]
    fn a_projection_only_accepts_its_own_kind() {
        let float = SampleBatch::Float(arrow::array::RecordBatch::new_empty(
            schema::sample_schema(),
        ));
        assert!(Projection::Float.matches(&float));
        assert!(!Projection::IntHistogram.matches(&float));
    }
}
