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
pub mod extrapolate;
pub mod functions;
pub mod lookup;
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
    /// [`Error::Unsupported`] until TSDB-41 … TSDB-49 land. The eventual error set
    /// is the execution half of TSDB-14: cancellation, resource limits and backend
    /// failures must be distinguishable, not stringly-typed.
    pub fn execute(&self, plan: &LogicalPlan) -> Result<QueryOutput> {
        let _ = plan;
        Err(Error::placeholder("Executor::execute", "TSDB-41 … TSDB-49"))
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
    fn execution_refuses_before_the_operators_exist() {
        let error = Executor.execute(&plan()).unwrap_err();
        assert!(error.is_unsupported(), "{error}");
        assert!(error.to_string().contains("TSDB-41"), "{error}");
    }

    #[test]
    fn an_empty_output_reports_its_step_count() {
        let output = QueryOutput::empty(3);
        assert_eq!(output.steps, 3);
        assert_eq!(output.to_string(), "QueryOutput(<not built: TSDB-40>, 3 steps)");
    }
}
