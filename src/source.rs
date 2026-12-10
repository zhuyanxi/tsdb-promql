//! The `SeriesSource` adapter: `tsdb-blockset` as something a PromQL engine can
//! pull from.
//!
//! # What a source has to guarantee
//!
//! An evaluator reads series one at a time and needs very little from the source
//! beyond honesty:
//!
//! 1. **identity** — one label set is one series for the whole query, so
//!    `rate()` over a series that spans four blocks sees one stream, not four;
//! 2. **order** — samples of a series ascend by timestamp;
//! 3. **faithfulness** — timestamps, values, histogram kinds and stale markers
//!    arrive unmodified;
//! 4. **laziness** — series are produced on demand; a query that stops after ten
//!    series does not read ten thousand;
//! 5. **error propagation** — a corrupt block fails the query, and cancellation
//!    stops it, instead of being reported as "no data".
//!
//! Points 1–3 are `tsdb-blockset`'s contract (`LogicalSeries`, `SampleStream`);
//! this module does not re-implement them, it only drives them. Points 4–5 are
//! added here, because a source that materialises everything or swallows an
//! error would break the evaluator in ways that look like a logic bug.
//!
//! # Two cursors, one trait
//!
//! [`SeriesCursor`] is deliberately tiny (`next_series` and a statistics
//! snapshot). Two implementations exist:
//!
//! * [`BlockSetCursor`] borrows a [`BlockSet`] and is a straight pass-through to
//!   one live [`MergedSeriesSet`]. This is the fast path used by
//!   [`crate::query`].
//! * [`PagedCursor`] owns an `Arc<BlockSet>` and re-opens a series set per page.
//!   It exists because DataFusion's
//!   [`ExecutionPlan::execute`](datafusion::physical_plan::ExecutionPlan::execute)
//!   hands back a `'static` stream, and `MergedSeriesSet<'a>` borrows the block
//!   set. Re-opening costs a metadata walk per page — never a re-read of
//!   samples — and is recorded as gap G3 in `docs/compatibility.md`.
//!
//! # Memory
//!
//! One series' samples are materialised at a time, capped by
//! [`ScanOptions::max_samples_per_series`]. Nothing accumulates across series:
//! the caller decides the batch granularity. This is the same unit Prometheus
//! materialises for a `[range]` vector, so the bound is meaningful rather than
//! arbitrary.

use std::sync::Arc;

use tsdb_blockset::{BlockSet, LabelMatcher, MergedSeriesSet, SelectRequest};

use crate::error::{Error, Result};
pub use crate::hints::SelectHints;

// The boundary this module exists to hold: everything above it — the runtime, the
// evaluator, the adapters — names these types through `source`, never through
// `tsdb_blockset`. Re-exporting them here is what makes that possible, and
// `tests/boundaries.rs` is what keeps anyone from going around it.
pub use tsdb_blockset::{Cancellation, Labels, QueryStats, Sample, SampleValue, SeriesId};
/// The storage layer's matcher, re-exported so callers above this seam never name
/// `tsdb_blockset` themselves.
pub use tsdb_blockset::LabelMatcher as StorageMatcher;

/// Which comparison a matcher performs, in this crate's vocabulary.
///
/// A local enum rather than the parser's: `source` is compiled without the `syntax` feature,
/// so it cannot name the parser's types, and the storage layer's are none of its business
/// either.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchKind {
    /// `=`
    Equal,
    /// `!=`
    NotEqual,
    /// `=~`
    Regex,
    /// `!~`
    NotRegex,
}

/// Builds a storage matcher without the caller naming the storage layer.
pub fn storage_matcher(name: &str, kind: MatchKind, value: &str) -> StorageMatcher {
    let kind = match kind {
        MatchKind::Equal => tsdb_blockset::MatchType::Equal,
        MatchKind::NotEqual => tsdb_blockset::MatchType::NotEqual,
        MatchKind::Regex => tsdb_blockset::MatchType::Regex,
        MatchKind::NotRegex => tsdb_blockset::MatchType::NotRegex,
    };
    StorageMatcher::new(name.to_string(), kind, value.to_string())
}

/// One series and the samples the query window needs.
///
/// `samples` is ordered by timestamp and covers the physical range of the whole
/// query, not one evaluation window: a range query reuses it for every step.
#[derive(Debug, Clone, PartialEq)]
pub struct SeriesSamples {
    /// Query-scoped id, stable for the lifetime of one scan.
    pub id: SeriesId,
    /// The complete label set, in canonical order.
    pub labels: Labels,
    /// Samples in ascending timestamp order.
    pub samples: Vec<Sample>,
}

impl SeriesSamples {
    /// Stable `u64` form of the id, for the Arrow `series_id` column.
    pub fn id_u64(&self) -> u64 {
        self.id.get()
    }
}

/// How much a scan may read and materialise.
#[derive(Debug, Clone)]
pub struct ScanOptions {
    /// Upper bound on emitted series; `None` means no bound.
    pub max_series: Option<usize>,
    /// Upper bound on samples of a *single* series.
    ///
    /// A series whose window holds more samples than this fails with
    /// [`Error::Resource`] instead of growing without limit. `None` disables the
    /// bound.
    pub max_samples_per_series: Option<usize>,
    /// Cooperative cancellation, checked once per series.
    pub cancellation: Option<Cancellation>,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            max_series: None,
            max_samples_per_series: Some(1_000_000),
            cancellation: None,
        }
    }
}

impl ScanOptions {
    /// Replaces the per-series sample bound.
    pub fn with_max_samples_per_series(mut self, limit: Option<usize>) -> Self {
        self.max_samples_per_series = limit;
        self
    }

    /// Replaces the series bound.
    pub fn with_max_series(mut self, limit: Option<usize>) -> Self {
        self.max_series = limit;
        self
    }

    /// Attaches a cancellation flag.
    pub fn with_cancellation(mut self, cancellation: Cancellation) -> Self {
        self.cancellation = Some(cancellation);
        self
    }
}

/// A lazy cursor over the series a selector matched.
pub trait SeriesCursor {
    /// The next series, or `None` at the end of the result.
    fn next_series(&mut self) -> Result<Option<SeriesSamples>>;

    /// Counters collected so far.
    fn stats(&self) -> QueryStats;

    /// True once the cursor is exhausted.
    fn is_finished(&self) -> bool;
}

/// A source of series samples: the seam between PromQL and the block set.
///
/// The trait exists so the evaluator can be tested against an in-memory source
/// and so a future engine can be pointed at a `BlockSet` without changes.
///
/// The lifetime belongs to the *data*, not to the borrow of the source: a
/// cursor stays valid after the source value itself is gone, which is what makes
/// `let cursor = BlockSetSource::new(&set).scan(..)?;` work. Only the block set
/// has to outlive the cursor.
pub trait SeriesSource<'set> {
    /// The cursor type this source produces.
    type Cursor: SeriesCursor + 'set;

    /// Starts a scan for `matchers` over the windows described by `hints`.
    ///
    /// The physical range is derived from `hints` here, once, so no caller has
    /// to repeat the boundary arithmetic.
    fn scan(&self, matchers: &[LabelMatcher], hints: SelectHints) -> Result<Self::Cursor>;
}

/// A [`SeriesSource`] over a borrowed [`BlockSet`].
///
/// ```no_run
/// # fn main() -> Result<(), tsdb_promql::Error> {
/// use std::sync::Arc;
/// use tsdb_blockset::{BlockCatalog, BlockSet};
/// use tsdb_promql::{hints::SelectHints, source::{BlockSetSource, SeriesCursor, SeriesSource}};
///
/// let set = BlockSet::new(BlockCatalog::open_default("/var/lib/prometheus".as_ref())?)?;
/// let source = BlockSetSource::new(&set);
/// let mut cursor = source.scan(&[], SelectHints::instant(1_700_000_000_000, 1_700_000_000_000))?;
/// while let Some(series) = cursor.next_series()? {
///     println!("{:?}: {} samples", series.labels, series.samples.len());
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct BlockSetSource<'a> {
    set: &'a BlockSet,
    options: ScanOptions,
}

impl<'a> BlockSetSource<'a> {
    /// A source with default scan options.
    pub fn new(set: &'a BlockSet) -> Self {
        Self {
            set,
            options: ScanOptions::default(),
        }
    }

    /// A source with explicit options.
    pub fn with_options(set: &'a BlockSet, options: ScanOptions) -> Self {
        Self { set, options }
    }

    /// The block set behind the source.
    pub fn block_set(&self) -> &'a BlockSet {
        self.set
    }
}

/// Builds the request a scan translates to, so tests and callers can inspect it.
pub fn select_request(matchers: &[LabelMatcher], hints: SelectHints) -> Result<SelectRequest> {
    let range = hints.physical_range();
    if matchers.is_empty() {
        return Ok(SelectRequest::all_series(range));
    }
    SelectRequest::new(matchers.to_vec(), range).map_err(Error::BlockSet)
}

impl<'a> SeriesSource<'a> for BlockSetSource<'a> {
    type Cursor = BlockSetCursor<'a>;

    fn scan(&self, matchers: &[LabelMatcher], hints: SelectHints) -> Result<Self::Cursor> {
        let request = select_request(matchers, hints)?;
        let set = self
            .set
            .select(&request)
            .map_err(Error::BlockSet)?;
        Ok(BlockSetCursor {
            set,
            options: self.options.clone(),
            emitted: 0,
            finished: false,
            stats: QueryStats::default(),
        })
    }
}

/// The pass-through cursor over one live [`MergedSeriesSet`].
pub struct BlockSetCursor<'a> {
    set: MergedSeriesSet<'a>,
    options: ScanOptions,
    emitted: usize,
    finished: bool,
    stats: QueryStats,
}

impl BlockSetCursor<'_> {
    /// Number of series emitted so far.
    pub fn emitted(&self) -> usize {
        self.emitted
    }
}

impl SeriesCursor for BlockSetCursor<'_> {
    fn next_series(&mut self) -> Result<Option<SeriesSamples>> {
        if self.finished {
            return Ok(None);
        }
        if let Some(token) = &self.options.cancellation {
            token.check().map_err(Error::BlockSet)?;
        }
        if let Some(limit) = self.options.max_series {
            if self.emitted >= limit {
                return Err(Error::Resource(format!(
                    "scan matched more than {limit} series"
                )));
            }
        }
        let series = match self.set.next().map_err(Error::BlockSet)? {
            Some(series) => series,
            None => {
                self.finished = true;
                self.stats.merge(&self.set.stats());
                self.stats = QueryStats {
                    series_emitted: self.emitted as u64,
                    ..self.stats
                };
                return Ok(None);
            }
        };

        let mut samples = Vec::new();
        {
            let mut stream = self.set.samples(&series);
            while let Some(sample) = stream.next_sample().map_err(Error::BlockSet)? {
                if let Some(limit) = self.options.max_samples_per_series {
                    if samples.len() >= limit {
                        return Err(Error::Resource(format!(
                            "series {} has more than {limit} samples in the query range",
                            series.labels()
                        )));
                    }
                }
                samples.push(sample);
            }
            self.stats.merge(&stream.stats());
        }

        self.emitted += 1;
        Ok(Some(SeriesSamples {
            id: series.id(),
            labels: series.labels().clone(),
            samples,
        }))
    }

    fn stats(&self) -> QueryStats {
        let mut stats = self.stats;
        let merge = self.set.stats();
        stats.blocks_selected = merge.blocks_selected;
        stats.blocks_opened = merge.blocks_opened;
        stats.series_scanned = merge.series_scanned;
        stats.series_emitted = self.emitted as u64;
        stats.errors = merge.errors;
        stats.overlapping_blocks = merge.overlapping_blocks;
        stats
    }

    fn is_finished(&self) -> bool {
        self.finished
    }
}

impl std::fmt::Debug for BlockSetCursor<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BlockSetCursor")
            .field("emitted", &self.emitted)
            .field("finished", &self.finished)
            .field("blocks", &self.set.block_count())
            .finish()
    }
}

/// A cursor that owns its [`BlockSet`] and re-opens the series set per page.
///
/// Needed for `'static` consumers (DataFusion). See the module docs: the cost is
/// a metadata walk per page, never a re-read of samples.
pub struct PagedCursor {
    set: Arc<BlockSet>,
    matchers: Vec<LabelMatcher>,
    hints: SelectHints,
    page_series: usize,
    /// Index of the next series to emit in the whole result.
    next_index: usize,
    /// Series already materialised but not handed out yet.
    page: std::vec::IntoIter<SeriesSamples>,
    options: ScanOptions,
    emitted: usize,
    finished: bool,
    stats: QueryStats,
}

impl PagedCursor {
    /// Opens a paged cursor.
    ///
    /// `page_series` is clamped to at least one; it is the number of series a
    /// page materialises before the series set is re-opened.
    pub fn new(
        set: Arc<BlockSet>,
        matchers: Vec<LabelMatcher>,
        hints: SelectHints,
        page_series: usize,
        options: ScanOptions,
    ) -> Result<Self> {
        // Validate eagerly: an invalid regex must fail before the first poll.
        select_request(&matchers, hints)?;
        Ok(Self {
            set,
            matchers,
            hints,
            page_series: page_series.max(1),
            next_index: 0,
            page: Vec::new().into_iter(),
            options,
            emitted: 0,
            finished: false,
            stats: QueryStats::default(),
        })
    }

    fn fill_page(&mut self) -> Result<()> {
        let request = select_request(&self.matchers, self.hints)?;
        let mut set = self.set.select(&request).map_err(Error::BlockSet)?;

        // Skip what an earlier page already produced. Only series metadata is
        // walked here; no chunk is decoded for a skipped series.
        for _ in 0..self.next_index {
            if set.next().map_err(Error::BlockSet)?.is_none() {
                self.finished = true;
                return Ok(());
            }
        }

        let mut page = Vec::with_capacity(self.page_series);
        while page.len() < self.page_series {
            if let Some(token) = &self.options.cancellation {
                token.check().map_err(Error::BlockSet)?;
            }
            let series = match set.next().map_err(Error::BlockSet)? {
                Some(series) => series,
                None => {
                    self.finished = true;
                    break;
                }
            };
            let mut samples = Vec::new();
            {
                let mut stream = set.samples(&series);
                while let Some(sample) = stream.next_sample().map_err(Error::BlockSet)? {
                    if let Some(limit) = self.options.max_samples_per_series {
                        if samples.len() >= limit {
                            return Err(Error::Resource(format!(
                                "series {} has more than {limit} samples in the query range",
                                series.labels()
                            )));
                        }
                    }
                    samples.push(sample);
                }
                self.stats.merge(&stream.stats());
            }
            page.push(SeriesSamples {
                id: series.id(),
                labels: series.labels().clone(),
                samples,
            });
            self.next_index += 1;
            if let Some(limit) = self.options.max_series {
                if self.next_index > limit {
                    return Err(Error::Resource(format!(
                        "scan matched more than {limit} series"
                    )));
                }
            }
        }
        self.stats = QueryStats {
            blocks_selected: set.stats().blocks_selected,
            blocks_opened: set.stats().blocks_opened,
            series_scanned: set.stats().series_scanned,
            ..self.stats
        };
        self.page = page.into_iter();
        Ok(())
    }
}

impl SeriesCursor for PagedCursor {
    fn next_series(&mut self) -> Result<Option<SeriesSamples>> {
        if let Some(series) = self.page.next() {
            self.emitted += 1;
            return Ok(Some(series));
        }
        if self.finished {
            return Ok(None);
        }
        self.fill_page()?;
        match self.page.next() {
            Some(series) => {
                self.emitted += 1;
                Ok(Some(series))
            }
            None => Ok(None),
        }
    }

    fn stats(&self) -> QueryStats {
        QueryStats {
            series_emitted: self.emitted as u64,
            ..self.stats
        }
    }

    fn is_finished(&self) -> bool {
        self.finished && self.page.len() == 0
    }
}

impl std::fmt::Debug for PagedCursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PagedCursor")
            .field("emitted", &self.emitted)
            .field("next_index", &self.next_index)
            .field("page_series", &self.page_series)
            .field("finished", &self.finished)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hints::SelectKind;

    #[test]
    fn an_empty_matcher_list_selects_every_series() {
        let request = select_request(&[], SelectHints::instant(1_000, 2_000)).unwrap();
        assert!(request.matchers.is_empty());
        // The physical range still applies.
        assert_eq!(request.time_range.max_time, 2_001);
    }

    #[test]
    fn an_invalid_matcher_fails_before_any_io() {
        let matcher = LabelMatcher::regex("job", "a[");
        let error = select_request(&[matcher], SelectHints::instant(0, 0)).unwrap_err();
        assert!(matches!(error, Error::BlockSet(_)), "{error}");
    }

    #[test]
    fn the_physical_range_comes_from_the_hints() {
        let hints = SelectHints::range(10_000, 20_000, 5_000).with_offset(1_000);
        let request = select_request(&[], hints).unwrap();
        assert_eq!(request.time_range.min_time, 10_000 - 1_000 - 5_000 + 1);
        assert_eq!(request.time_range.max_time, 20_000 - 1_000 + 1);
        assert_eq!(hints.kind, SelectKind::Range { window_ms: 5_000 });
    }

    #[test]
    fn the_default_sample_bound_is_bounded_not_unlimited() {
        let options = ScanOptions::default();
        assert_eq!(options.max_samples_per_series, Some(1_000_000));
        assert!(options.max_series.is_none());
        let options = options.with_max_samples_per_series(None);
        assert!(options.max_samples_per_series.is_none());
    }
}
