//! The logical plan: PromQL as a time-aware relational program.
//!
//! This is the crate's single semantic carrier. Both execution backends consume
//! the same nodes, so "what `rate` means" is decided once and rendered twice
//! (`docs/research-promql-engine.md`, decision D2).
//!
//! The nodes are deliberately *not* plain relational algebra. Two of them have no
//! equivalent in a general-purpose engine and would be silently mis-planned if
//! they were expressed as one:
//!
//! * an **instant lookup** reads `(t - lookback, t]` per step, and a sample exactly
//!   one lookback old is invisible;
//! * a **range window** reads `(t - range, t]`, drops stale markers inside the
//!   window but keeps the gap they leave.
//!
//! Everything else — grouping, joins for binary operators, label rewrites — can
//! lower onto ordinary operators, which is what makes the DataFusion backend
//! feasible at all.
//!
//! # Status
//!
//! Skeleton (Jira TSDB-12). [`LogicalPlan`] is opaque until TSDB-34 gives it the
//! node set; [`Planner::plan`] refuses with
//! [`Error::Unsupported`] until TSDB-35.
//!
//! | Item | Owner |
//! |---|---|
//! | [`LogicalPlan`] | TSDB-34 |
//! | [`Planner`] | TSDB-35 |
//! | [`LogicalPlan::explain`] | TSDB-39 |
//!
//! # What this module must never do
//!
//! Depend on `arrow`, `datafusion`, the runtime or the block layer. A plan is a
//! description, and a description that needs an executor to be understood is not a
//! plan.

use std::fmt;

use crate::error::Result;
use crate::error::Error;
use crate::semantics::AnalyzedQuery;

/// A PromQL query, described rather than executed.
///
/// Opaque until TSDB-34: the node set (`Scan`, `InstantLookup`, `RangeWindow`,
/// `Extrapolate`, `GroupAggregate`, `BinaryJoin`, `LabelRewrite`, …) is that
/// ticket's design, and half of it here would be rewritten rather than extended.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct LogicalPlan {
    /// The query it came from, kept so explain output can name the source.
    pub query: AnalyzedQuery,
}

impl LogicalPlan {
    /// A plan for `query` with no nodes.
    ///
    /// Placeholder only: a real plan is built by [`Planner::plan`], which will
    /// refuse to return a plan whose root does not produce the query's value type.
    pub fn empty(query: AnalyzedQuery) -> Self {
        Self { query }
    }

    /// Renders the plan for humans and for snapshot tests.
    ///
    /// # Errors
    ///
    /// [`Error::Unsupported`] until TSDB-39 lands; the text format is part of the
    /// contract, so it is not improvised here.
    pub fn explain(&self) -> Result<String> {
        Err(Error::placeholder("LogicalPlan::explain", "TSDB-39"))
    }
}

impl fmt::Display for LogicalPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // A stable, obviously-incomplete rendering; `explain()` is the real one.
        write!(f, "LogicalPlan(<not built: TSDB-34>) for {}", self.query.params)
    }
}

/// Builds a [`LogicalPlan`] from an analysed query.
#[derive(Debug, Default, Clone, Copy)]
pub struct Planner;

impl Planner {
    /// Plans one analysed query.
    ///
    /// # Errors
    ///
    /// [`Error::Unsupported`] until TSDB-35 lands. Afterwards: invalid plans are a
    /// bug, not a user error — the analyzer is responsible for rejecting queries.
    pub fn plan(&self, query: &AnalyzedQuery) -> Result<LogicalPlan> {
        let _ = query;
        Err(Error::placeholder(
            "Planner::plan",
            "TSDB-35 (and TSDB-34 for the nodes)",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantics::QueryParams;
    use crate::syntax::Expr;

    fn analysed() -> AnalyzedQuery {
        AnalyzedQuery {
            params: QueryParams::instant(1_700_000_000_000, 300_000),
            expr: Expr::placeholder("rate(http_requests_total[5m])"),
            ty: crate::semantics::types::Type::vector(),
            selectors: Vec::new(),
        }
    }

    #[test]
    fn planning_refuses_before_the_node_set_exists() {
        let error = Planner.plan(&analysed()).unwrap_err();
        assert!(error.is_unsupported(), "{error}");
        assert!(error.to_string().contains("TSDB-35"), "{error}");
    }

    #[test]
    fn a_placeholder_plan_renders_stably_and_says_it_is_not_built() {
        let plan = LogicalPlan::empty(analysed());
        assert_eq!(
            plan.to_string(),
            "LogicalPlan(<not built: TSDB-34>) for instant at 1700000000000ms"
        );
        assert!(plan.explain().is_err());
    }
}
