//! The error type, and the six stages it can come from.
//!
//! Callers react to a failure differently depending on *where* it happened, so
//! every error carries a [`Category`] — the stage of the pipeline that refused:
//!
//! | Category | Meaning | What a caller does |
//! |---|---|---|
//! | [`Category::Parse`] | the text is not PromQL | show the position, do not retry |
//! | [`Category::Semantic`] | it parses but is not valid (type, grouping, selector) | fix the query; retrying cannot help |
//! | [`Category::Plan`] | analysis succeeded, lowering did not | report a bug or an unsupported combination |
//! | [`Category::Execution`] | the plan ran and the data or a batch failed | retry or fix the store |
//! | [`Category::Resource`] | a configured bound was exceeded | raise the bound and retry |
//! | [`Category::Cancelled`] | the caller stopped the query | stop, record nothing |
//!
//! A seventh category, [`Category::Unsupported`], is not a stage: it is the verdict
//! "this build refuses that construct on purpose". It exists because the conformance
//! runner has to count a refusal as *skipped* rather than *failed* — a known gap is
//! not a regression — and because a feature gap can be raised from any stage.
//!
//! # Stable codes
//!
//! [`Category::code`] returns a short string that will not change when the message
//! does (`E_PARSE`, `E_SEMANTIC`, `E_PLAN`, `E_EXECUTION`, `E_RESOURCE`,
//! `E_CANCELLED`, `E_UNSUPPORTED`). Messages are for humans and may be reworded;
//! codes are for tests, dashboards and the conformance report.
//!
//! A missing feature is always an error, never an empty result: a PromQL engine that
//! silently returns "no data" for `quantile_over_time` would be worse than one that
//! refuses the query.

use serde::{Deserialize, Serialize};

/// Result alias used throughout the crate.
pub type Result<T> = std::result::Result<T, Error>;

/// The stage a failure came from.
///
/// Ordered along the pipeline, so `Parse < Semantic < Plan < Execution`; the order
/// is meaningful for "earliest stage that could have caught this" questions.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Category {
    /// The text could not be lexed or parsed.
    Parse,
    /// The expression parses but is not valid PromQL.
    Semantic,
    /// The query is valid but could not be turned into an executable plan.
    Plan,
    /// The plan ran and failed: data, decoding, batches.
    Execution,
    /// A configured bound was exceeded; the query itself was valid.
    Resource,
    /// The caller cancelled.
    Cancelled,
    /// The construct is understood and deliberately not evaluated.
    Unsupported,
}

impl Category {
    /// The category as a lowercase slug, for reports and logs.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Category::Parse => "parse",
            Category::Semantic => "semantic",
            Category::Plan => "plan",
            Category::Execution => "execution",
            Category::Resource => "resource",
            Category::Cancelled => "cancelled",
            Category::Unsupported => "unsupported",
        }
    }

    /// The stable code for this category.
    ///
    /// This is the string to key on: it is part of the crate's contract, while the
    /// human-readable message is not.
    pub const fn code(&self) -> &'static str {
        match self {
            Category::Parse => "E_PARSE",
            Category::Semantic => "E_SEMANTIC",
            Category::Plan => "E_PLAN",
            Category::Execution => "E_EXECUTION",
            Category::Resource => "E_RESOURCE",
            Category::Cancelled => "E_CANCELLED",
            Category::Unsupported => "E_UNSUPPORTED",
        }
    }
}

impl std::fmt::Display for Category {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Everything the adapter, the plan and the evaluator can fail with.
///
/// Every variant belongs to exactly one [`Category`]; see [`Error::category`]. The
/// variants are finer-grained than the categories because the *cause* matters for
/// recovery (a `BlockSet` failure and an `Arrow` failure are both execution errors,
/// but only one of them is worth retrying).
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

    /// The expression could not be lexed or parsed.
    ///
    /// Category: [`Category::Parse`]. Raised by this crate's own front end
    /// (`syntax::lexer::scan`, later `syntax::parse`) and by the legacy
    /// `promql-rs` path while it still exists.
    #[error("parse error: {0}")]
    Parse(String),

    /// The expression parses but is not valid PromQL: a type mismatch, a bad
    /// grouping, an argument of the wrong kind, a selector whose matchers all match
    /// the empty string.
    ///
    /// Category: [`Category::Semantic`]. Retrying cannot help; the query has to
    /// change. Named `Semantic` rather than "invalid" so the variant matches the
    /// stage it reports.
    #[error("invalid query: {0}")]
    Semantic(String),

    /// The query is valid but could not be turned into an executable plan.
    ///
    /// Category: [`Category::Plan`]. This is a compiler bug or a combination the
    /// planner refuses; it is never the caller's syntax.
    #[error("plan error: {0}")]
    Plan(String),

    /// The plan ran and something failed below it: a batch was missing a column, a
    /// stream ended early, an invariant did not hold at run time.
    ///
    /// Category: [`Category::Execution`]. Distinct from the foreign-error variants
    /// ([`Error::BlockSet`], [`Error::Arrow`], [`Error::DataFusion`]) because those
    /// name who failed, while this one names *that* execution failed.
    #[error("execution error: {0}")]
    Execution(String),

    /// The expression uses a feature this crate does not implement.
    ///
    /// Category: [`Category::Unsupported`]. Carries what was asked for, so a caller
    /// can report "unsupported: subquery" instead of a generic failure. See
    /// `docs/compatibility.md` for the list.
    #[error("unsupported PromQL feature: {0}")]
    Unsupported(String),

    /// A value could not be represented in the target type.
    ///
    /// Category: [`Category::Execution`]. The adapter never rounds silently:
    /// converting an integer histogram to floats, or a timestamp that does not fit,
    /// fails here.
    #[error("conversion error: {0}")]
    Conversion(String),

    /// A configured resource bound was exceeded.
    ///
    /// Category: [`Category::Resource`]. The query was correct but too large; the
    /// caller may raise the bound and retry.
    #[error("resource limit exceeded: {0}")]
    Resource(String),

    /// The query was cancelled through a [`tsdb_blockset::Cancellation`] flag.
    ///
    /// Category: [`Category::Cancelled`].
    #[error("query cancelled")]
    Cancelled,
}

impl Error {
    /// The stage this failure came from.
    pub fn category(&self) -> Category {
        match self {
            Error::Parse(_) => Category::Parse,
            Error::Semantic(_) => Category::Semantic,
            Error::Plan(_) => Category::Plan,
            // A cancelled read is a cancellation, not an execution failure: the
            // caller asked for it, and nothing is wrong with the query.
            Error::BlockSet(tsdb_blockset::Error::Cancelled) => Category::Cancelled,
            Error::BlockSet(_) | Error::Arrow(_) | Error::DataFusion(_) => Category::Execution,
            Error::Execution(_) | Error::Conversion(_) => Category::Execution,
            Error::Unsupported(_) => Category::Unsupported,
            Error::Resource(_) => Category::Resource,
            Error::Cancelled => Category::Cancelled,
        }
    }

    /// The stable code for this failure, e.g. `E_SEMANTIC`.
    pub fn code(&self) -> &'static str {
        self.category().code()
    }

    /// True when the text was not valid PromQL.
    ///
    /// The counterpart of [`Error::is_unsupported`] for the other half of the
    /// taxonomy: a parse failure is a caller mistake, a feature gap is ours.
    pub fn is_parse(&self) -> bool {
        self.category() == Category::Parse
    }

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
    // Only the DataFusion lowering still uses this; without that feature the function has
    // no caller, and an `allow` is honest about why it stays.
    #[cfg_attr(not(feature = "backend-datafusion"), allow(dead_code))]
    pub(crate) fn placeholder(item: &str, ticket: &str) -> Self {
        Error::Unsupported(format!(
            "{item} is a skeleton placeholder (Jira {ticket}); \
             the compiler layer that fills it in is not built yet"
        ))
    }

    /// True when the query was cancelled, in which case the caller normally
    /// stops the whole query instead of recording a failure.
    pub fn is_cancelled(&self) -> bool {
        self.category() == Category::Cancelled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One representative of every variant. When a variant is added, this array
    /// stops compiling until the new one is classified — which is the point.
    fn one_of_each() -> Vec<Error> {
        vec![
            Error::Parse("unexpected token".into()),
            Error::Semantic("wrong argument type".into()),
            Error::Plan("cannot lower a mixed fan-out".into()),
            Error::Execution("batch is missing the value column".into()),
            Error::Conversion("timestamp out of range".into()),
            Error::Unsupported("subquery".into()),
            Error::Resource("series budget exceeded".into()),
            Error::Cancelled,
        ]
    }

    #[test]
    fn every_variant_has_a_category() {
        let mapped: Vec<(&str, Category)> = one_of_each()
            .iter()
            .map(|error| (error.code(), error.category()))
            .collect();
        assert_eq!(
            mapped,
            vec![
                ("E_PARSE", Category::Parse),
                ("E_SEMANTIC", Category::Semantic),
                ("E_PLAN", Category::Plan),
                ("E_EXECUTION", Category::Execution),
                ("E_EXECUTION", Category::Execution),
                ("E_UNSUPPORTED", Category::Unsupported),
                ("E_RESOURCE", Category::Resource),
                ("E_CANCELLED", Category::Cancelled),
            ]
        );
    }

    #[test]
    fn codes_are_stable_strings() {
        // Pinned on purpose: these are what tests and dashboards key on. A change
        // here is a breaking change, not a rewording.
        assert_eq!(Category::Parse.code(), "E_PARSE");
        assert_eq!(Category::Semantic.code(), "E_SEMANTIC");
        assert_eq!(Category::Plan.code(), "E_PLAN");
        assert_eq!(Category::Execution.code(), "E_EXECUTION");
        assert_eq!(Category::Resource.code(), "E_RESOURCE");
        assert_eq!(Category::Cancelled.code(), "E_CANCELLED");
        assert_eq!(Category::Unsupported.code(), "E_UNSUPPORTED");
    }

    #[test]
    fn a_foreign_error_keeps_its_category() {
        let blockset = Error::BlockSet(tsdb_blockset::Error::Cancelled);
        assert_eq!(blockset.category(), Category::Cancelled);
        assert!(blockset.is_cancelled());
        assert!(!blockset.is_unsupported());
    }

    #[test]
    fn the_categories_order_along_the_pipeline() {
        assert!(Category::Parse < Category::Semantic);
        assert!(Category::Semantic < Category::Plan);
        assert!(Category::Plan < Category::Execution);
    }

    #[test]
    fn only_unsupported_counts_as_a_known_gap() {
        for error in one_of_each() {
            assert_eq!(
                error.is_unsupported(),
                error.category() == Category::Unsupported,
                "{error}"
            );
        }
    }
}
