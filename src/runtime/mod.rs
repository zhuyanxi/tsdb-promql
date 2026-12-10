//! The native execution runtime: vectorized operators over Arrow batches.
//!
//! This is the backend that exists so the project does not *need* DataFusion. It
//! consumes a [`LogicalPlan`] and nothing else, which means it cannot reinterpret
//! PromQL: every semantic decision was made before this module runs.
//!
//! # Shape
//!
//! Every operator is a pull-based stream: `execute` returns something a caller can
//! poll for batches until it ends. That is the same shape DataFusion uses, so the
//! two backends can be swapped behind one API (decision D4), and it is why the
//! result type here is a stream rather than a `Vec`.
//!
//! # Status
//!
//! The batch format and the operator contract are defined ([`batch`]); [`Executor::execute`]
//! still refuses, because no operator reads a block yet (TSDB-41 … TSDB-49).
//!
//! | Item | Owner |
//! |---|---|
//! | [`batch`] — schema, `Batch`, `Operator`, `drain` | TSDB-40 |
//! | [`QueryOutput`] | TSDB-40 … TSDB-50 |
//! | [`Executor`] | TSDB-41 … TSDB-49 |
//!
//! # What this module must never do
//!
//! Depend on `datafusion`. `arrow` is expected (it is the batch format), and the
//! block layer is reached only through [`crate::source`], never directly.

pub mod aggregate;
pub mod batch;
pub mod binary;
pub mod build;
pub mod extrapolate;
pub mod functions;
pub mod lookup;
pub mod result;
pub mod scan;
pub mod window;

use std::fmt;

use crate::error::Result;
use crate::error::Error;
use crate::plan::LogicalPlan;

/// The result of one query, in the shape the caller asked for.
///
/// Opaque until TSDB-40: the three PromQL result shapes (instant vector, range
/// matrix, scalar) and their Arrow representation are that ticket's decision, and
/// the value model behind them is still open (TSDB-56).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct QueryOutput {
    /// Number of steps the query evaluated; zero before execution.
    pub steps: usize,
}

impl QueryOutput {
    /// An empty result for a query with `steps` steps.
    ///
    /// Placeholder only: a real result comes from [`Executor::execute`].
    pub fn empty(steps: usize) -> Self {
        Self { steps }
    }
}

/// Runs a logical plan.
#[derive(Debug, Default, Clone, Copy)]
pub struct Executor;

impl Executor {
    /// Executes one plan and returns its result.
    ///
    /// # Errors
    ///
    /// [`Error::Unsupported`]: this entry point has no data source, so it cannot run
    /// anything. Use [`Executor::execute_query`], which takes one.
    pub fn execute(&self, plan: &LogicalPlan) -> Result<QueryOutput> {
        let _ = plan;
        Err(Error::Unsupported(
            "execution needs a series source; call `execute_query(analysed, source, shape)`"
                .into(),
        ))
    }

    /// Runs a query end to end: plan, build the operators, drain them, assemble the result.
    ///
    /// This is the pipeline the whole crate exists for, and it is four lines long because
    /// every decision was made earlier: the analyzer rejected what could be rejected, the
    /// planner decided what to read, and the builder chose the operators.
    ///
    /// # Errors
    ///
    /// Whatever planning, building, reading or assembling raises — in that order, so a
    /// caller can tell a bad query from a broken block.
    pub fn execute_query<'set, S: crate::source::SeriesSource<'set>>(
        &self,
        query: &crate::semantics::AnalyzedQuery,
        source: &S,
        shape: result::Shape,
    ) -> Result<result::QueryResult>
    where
        S::Cursor: Send + 'static,
    {
        let plan = crate::plan::Planner.plan(query)?;
        let mut operator = build::build(&plan, source, query.params)?;
        result::assemble(operator.as_mut(), shape)
    }
}

impl fmt::Display for QueryOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "QueryOutput(<not built: TSDB-40>, {} steps)", self.steps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantics::{Analyzer, QueryParams};
    use crate::plan::Planner;

    fn plan() -> LogicalPlan {
        let expr = crate::syntax::parser::parse("sum(up)").expect("parses");
        let analysed = Analyzer
            .analyze(&expr, QueryParams::range(0, 120_000, 60_000, 300_000))
            .expect("analyses");
        Planner.plan(&analysed).expect("plans")
    }

    #[test]
    fn the_source_free_entry_point_says_where_to_go() {
        // `execute(plan)` cannot run anything: a plan describes what to read, and reading
        // needs a source. The message names the entry point that has one.
        let error = Executor.execute(&plan()).unwrap_err();
        assert!(error.is_unsupported(), "{error}");
        assert!(error.to_string().contains("execute_query"), "{error}");
    }

    #[test]
    fn an_empty_output_reports_its_step_count() {
        let output = QueryOutput::empty(3);
        assert_eq!(output.steps, 3);
        assert_eq!(output.to_string(), "QueryOutput(<not built: TSDB-40>, 3 steps)");
    }
}
