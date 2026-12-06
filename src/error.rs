//! The error type of the adapter and of the reference evaluator.
//!
//! Three concerns are kept apart because callers react to them differently:
//!
//! * *query* problems — the expression is invalid or uses a feature this crate
//!   does not implement. Nothing was read, nothing was silently approximated.
//! * *storage* problems — `tsdb-blockset` or Arrow failed. Rethought as
//!   data/config problems one layer down and forwarded unchanged.
//! * *resource* problems — a configured bound was hit. The query was correct
//!   but too large; the caller may raise the bound and retry.
//!
//! A missing feature is always an error, never an empty result: a PromQL engine
//! that silently returns "no data" for `quantile_over_time` would be worse than
//! one that refuses the query.

/// Result alias used throughout the crate.
pub type Result<T> = std::result::Result<T, Error>;

/// Everything the adapter, the plan and the evaluator can fail with.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// `tsdb-blockset` rejected the request or failed while reading.
    #[error(transparent)]
    BlockSet(#[from] tsdb_blockset::Error),

    /// An Arrow operation failed while building a batch.
    #[error("arrow error: {0}")]
    Arrow(#[from] arrow::error::ArrowError),

    /// DataFusion rejected the execution plan.
    #[error("datafusion error: {0}")]
    DataFusion(#[from] datafusion::error::DataFusionError),

    /// `promql-rs` could not parse the expression.
    #[error("promql parse error: {0}")]
    Parse(String),

    /// The expression parsed but is not valid PromQL (for example a selector
    /// whose matchers all match the empty string).
    #[error("invalid query: {0}")]
    InvalidQuery(String),

    /// The expression uses a feature this crate does not implement.
    ///
    /// Carries what was asked for, so a caller can report "unsupported: subquery"
    /// instead of a generic failure. See `docs/compatibility.md` for the list.
    #[error("unsupported PromQL feature: {0}")]
    Unsupported(String),

    /// A value could not be represented in the target type.
    ///
    /// The adapter never rounds silently: converting an integer histogram to
    /// floats, or a timestamp that does not fit, fails here.
    #[error("conversion error: {0}")]
    Conversion(String),

    /// A configured resource bound was exceeded.
    #[error("resource limit exceeded: {0}")]
    Resource(String),

    /// The query was cancelled through a [`tsdb_blockset::Cancellation`] flag.
    #[error("query cancelled")]
    Cancelled,
}

impl Error {
    /// True when the failure is "this crate cannot do that yet" rather than
    /// "the data or the request is broken".
    ///
    /// Used by the conformance runner to classify a failing test as a known
    /// gap instead of a regression.
    pub fn is_unsupported(&self) -> bool {
        matches!(self, Error::Unsupported(_))
    }

    /// The standard "skeleton placeholder" error, naming the ticket that fills it in.
    ///
    /// Every unimplemented layer of the compiler uses this one constructor, so a
    /// caller (and an integration test) can tell "the compiler is not built yet"
    /// apart from "your query is wrong" without matching on message text.
    #[cfg(feature = "syntax")]
    pub(crate) fn placeholder(item: &str, ticket: &str) -> Self {
        Error::Unsupported(format!(
            "{item} is a skeleton placeholder (Jira {ticket}); \
             the compiler layer that fills it in is not built yet"
        ))
    }

    /// True when the query was cancelled, in which case the caller normally
    /// stops the whole query instead of recording a failure.
    pub fn is_cancelled(&self) -> bool {
        matches!(
            self,
            Error::Cancelled | Error::BlockSet(tsdb_blockset::Error::Cancelled)
        )
    }
}
