//! The optional DataFusion backend: lowering a [`LogicalPlan`] onto DataFusion.
//!
//! Two backends, one IR. This module is the only one allowed to know DataFusion
//! (besides the existing adapter plan in [`crate::execution_plan`]), and it is
//! gated behind the `backend-datafusion` feature so a build without DataFusion is
//! a supported configuration rather than an accident.
//!
//! # What lowering means here
//!
//! The plan's time-aware nodes become DataFusion operators, and everything else
//! becomes ordinary relational nodes DataFusion can optimise:
//!
//! | Plan node | Becomes |
//! |---|---|
//! | scan of a selector | a table scan whose filter DataFusion may push down |
//! | instant lookup / range window | a custom operator, not a window function |
//! | group aggregate | an aggregate, with grouping order preserved |
//! | binary join | a join with the cardinality check done by us |
//!
//! The one rule that matters: **the window operands must not be rewritten into
//! ordinary column expressions**. A general-purpose optimiser does not know that
//! `(t - range, t]` is open on the left, and a plan that looks equivalent will
//! return a different number at the boundary.
//!
//! # Status
//!
//! Skeleton (Jira TSDB-12). [`Lowerer::lower`] refuses with
//! [`Error::Unsupported`] until TSDB-50 lands.
//!
//! | Item | Owner |
//! |---|---|
//! | [`LoweredPlan`] | TSDB-50 |
//! | [`Lowerer`] | TSDB-50 … TSDB-53 |
//! | memory pool wiring | TSDB-54 |
//! | parity with the native backend | TSDB-55 |

use std::fmt;

use crate::error::Result;
use crate::error::Error;
use crate::plan::LogicalPlan;

/// A plan lowered onto DataFusion's physical operators.
///
/// Opaque until TSDB-50; it will hold the `Arc<dyn ExecutionPlan>` plus anything the
/// caller needs to explain it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LoweredPlan {
    /// How many partitions the plan will run with; zero before lowering.
    pub partitions: usize,
}

impl LoweredPlan {
    /// An empty lowering result for `partitions` partitions.
    ///
    /// Placeholder only: a real plan comes from [`Lowerer::lower`].
    pub fn empty(partitions: usize) -> Self {
        Self { partitions }
    }
}

/// Lowers a logical plan onto DataFusion.
#[derive(Debug, Default, Clone, Copy)]
pub struct Lowerer;

impl Lowerer {
    /// Lowers one plan.
    ///
    /// # Errors
    ///
    /// [`Error::Unsupported`] until TSDB-50 lands. A plan that cannot be lowered
    /// must fail here rather than silently falling back to the native runtime:
    /// "which backend ran this query" has to be answerable.
    pub fn lower(&self, plan: &LogicalPlan) -> Result<LoweredPlan> {
        let _ = plan;
        Err(Error::placeholder("Lowerer::lower", "TSDB-50 … TSDB-53"))
    }
}

impl fmt::Display for LoweredPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "LoweredPlan(<not built: TSDB-50>, {} partitions)",
            self.partitions
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantics::{AnalyzedQuery, QueryParams};
    use crate::syntax::Expr;

    fn plan() -> LogicalPlan {
        LogicalPlan::empty(AnalyzedQuery {
            params: QueryParams::instant(0, 300_000),
            expr: Expr::placeholder("up"),
            ty: crate::semantics::types::Type::vector(),
            selectors: Vec::new(),
        })
    }

    #[test]
    fn lowering_refuses_before_the_mapping_exists() {
        let error = Lowerer.lower(&plan()).unwrap_err();
        assert!(error.is_unsupported(), "{error}");
        assert!(error.to_string().contains("TSDB-50"), "{error}");
    }

    #[test]
    fn an_empty_lowering_reports_its_partition_count() {
        let lowered = LoweredPlan::empty(4);
        assert_eq!(lowered.partitions, 4);
        assert_eq!(
            lowered.to_string(),
            "LoweredPlan(<not built: TSDB-50>, 4 partitions)"
        );
    }
}
