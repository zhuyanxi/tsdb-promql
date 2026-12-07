//! Semantic analysis: types, labels, time ranges and function signatures.
//!
//! This is the layer that turns a *parsed* expression into an *understood* one. It
//! is where PromQL's opinions live, and it is deliberately separate from both the
//! parser and the engine because those opinions are exactly what was scattered
//! across four files before the refactor (`docs/research-promql-engine.md` §1.2):
//!
//! * which functions drop `__name__` (measured: every value function, except
//!   `last_over_time`);
//! * which selectors may produce a duplicate label set, and that a vector may not
//!   contain one;
//! * what physical `[mint, maxt)` a selector reads once `offset`, `@` and the step
//!   grid are resolved;
//! * what type a call returns, and therefore what may appear where.
//!
//! # Status
//!
//! Skeleton (Jira TSDB-12). The signatures below are the contract the planner and
//! both backends will be written against; every operation refuses with
//! [`Error::Unsupported`](crate::Error::Unsupported) until the owning ticket lands.
//!
//! | Item | Owner |
//! |---|---|
//! | [`types`] | TSDB-27 |
//! | [`signatures`] | TSDB-28 (started here) |
//! | [`Analyzer::analyze`] | TSDB-27 … TSDB-33 |
//! | [`time`] | TSDB-29 |
//!
//! # What this module must never do
//!
//! Read data, allocate batches, or depend on `arrow`, `datafusion` or the block
//! layer. Analysis has to be answerable from the expression and the query
//! parameters alone — that property is what makes it testable without a store.

use std::fmt;

use crate::error::Result;
use crate::syntax::Expr;

pub mod signatures;
pub mod types;

/// The query-level parameters analysis needs, and nothing else.
///
/// Prometheus calls the same thing an `EvalStmt`: a grid of steps plus the
/// lookback that decides how old a sample may be. Keeping it a plain value means
/// the analyzer can be called from a test without a clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueryParams {
    /// First evaluation timestamp, milliseconds since the epoch, inclusive.
    pub start_ms: i64,
    /// Last evaluation timestamp, milliseconds, inclusive.
    pub end_ms: i64,
    /// Distance between steps, milliseconds; zero for an instant query.
    pub step_ms: i64,
    /// How old a sample may be and still answer an instant lookup, milliseconds.
    pub lookback_ms: i64,
}

impl QueryParams {
    /// An instant query: one step, so `step_ms` is zero.
    pub const fn instant(at_ms: i64, lookback_ms: i64) -> Self {
        Self {
            start_ms: at_ms,
            end_ms: at_ms,
            step_ms: 0,
            lookback_ms,
        }
    }

    /// A range query over `start..=end` at `step`.
    pub const fn range(start_ms: i64, end_ms: i64, step_ms: i64, lookback_ms: i64) -> Self {
        Self {
            start_ms,
            end_ms,
            step_ms,
            lookback_ms,
        }
    }

    /// True when the query has a single step.
    pub const fn is_instant(&self) -> bool {
        self.step_ms == 0
    }

    /// Number of steps on the grid, or zero when the grid is invalid.
    ///
    /// An instant query is one step only if its start and end agree; a `step_ms` of
    /// zero with a span between them describes no grid at all, and saying "one
    /// step" would hide a caller bug behind a plausible number.
    pub fn steps(&self) -> usize {
        if self.step_ms == 0 {
            return usize::from(self.start_ms == self.end_ms);
        }
        if self.step_ms < 0 || self.end_ms < self.start_ms {
            return 0;
        }
        ((self.end_ms - self.start_ms) / self.step_ms + 1).max(0) as usize
    }
}

/// An expression plus everything analysis established about it.
///
/// Opaque until TSDB-27 defines the node set; the planner will consume it and
/// nothing else, which is what keeps PromQL semantics out of the backends.
#[derive(Debug, Clone, PartialEq)]
pub struct AnalyzedQuery {
    /// The parameters it was analysed against.
    pub params: QueryParams,
    /// The expression it came from, kept for error messages and explain output.
    pub expr: Expr,
    /// What the expression evaluates to.
    pub ty: types::Type,
}

/// The semantic analyzer.
#[derive(Debug, Default, Clone, Copy)]
pub struct Analyzer;

impl Analyzer {
    /// Analyses one expression against one set of query parameters.
    ///
    /// # Errors
    ///
    /// [`Error::Unsupported`](crate::Error::Unsupported) until TSDB-33 lands. Afterwards: type
    /// errors, invalid groupings, and the label rules, all reported before any
    /// data is read.
    pub fn analyze(&self, expr: &Expr, params: QueryParams) -> Result<AnalyzedQuery> {
        // Type inference is the first analysis pass; the label rules, the selector time
        // ranges and the grouping checks follow (TSDB-29 … TSDB-33).
        let ty = types::infer(expr, signatures::standard())?;
        Ok(AnalyzedQuery {
            params,
            expr: expr.clone(),
            ty,
        })
    }
}

/// Time semantics: the one place windows, lookback, `offset`, `@` and the step
/// grid are allowed to be expressed.
///
/// Prometheus' rules are short and easy to get subtly wrong, which is why they get
/// their own module and their own boundary tests (TSDB-29):
///
/// * a range selector reads `(t - range, t]` — open on the left, closed on the
///   right, so a sample exactly `range` old is *not* in the window;
/// * an instant lookup reads `(t - lookback, t]` for the same reason;
/// * `offset` shifts the reference time, `@` pins it, and `@` is applied first.
pub mod time {
    use super::QueryParams;
    use crate::error::{Error, Result};

    /// The physical half-open time range one selector must read.
    ///
    /// Returning `(mint, maxt)` rather than a `Range` keeps the left-open rule
    /// visible at the boundary instead of hiding it in a type that reads as
    /// inclusive.
    ///
    /// # Errors
    ///
    /// [`Error::Unsupported`] until TSDB-29 lands.
    pub fn physical_range(
        params: QueryParams,
        offset_ms: i64,
        range_ms: Option<i64>,
    ) -> Result<(i64, i64)> {
        let _ = (params, offset_ms, range_ms);
        Err(Error::placeholder(
            "semantics::time::physical_range",
            "TSDB-29",
        ))
    }
}

impl fmt::Display for QueryParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_instant() {
            write!(f, "instant at {}ms", self.start_ms)
        } else {
            write!(
                f,
                "range {}ms..{}ms step {}ms",
                self.start_ms, self.end_ms, self.step_ms
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_instant_query_has_one_step_and_no_grid() {
        let params = QueryParams::instant(1_700_000_000_000, 300_000);
        assert!(params.is_instant());
        assert_eq!(params.steps(), 1);
        assert_eq!(params.to_string(), "instant at 1700000000000ms");
    }

    #[test]
    fn a_range_query_counts_its_steps_inclusively() {
        let params = QueryParams::range(0, 4 * 60_000, 60_000, 300_000);
        assert!(!params.is_instant());
        assert_eq!(params.steps(), 5, "0, 1, 2, 3 and 4 minutes");
        assert_eq!(params.to_string(), "range 0ms..240000ms step 60000ms");
    }

    #[test]
    fn an_invalid_grid_does_not_pretend_to_have_steps() {
        let backwards = QueryParams::range(60_000, 0, 60_000, 300_000);
        assert_eq!(backwards.steps(), 0);
        let zero_step = QueryParams::range(0, 60_000, 0, 300_000);
        assert_eq!(zero_step.steps(), 0);
    }

    #[test]
    fn analysis_refuses_before_the_node_set_exists() {
        let expr = Expr::placeholder("rate(x[5m])");
        let error = Analyzer
            .analyze(&expr, QueryParams::instant(0, 300_000))
            .unwrap_err();
        assert!(error.is_unsupported(), "{error}");
        assert!(error.to_string().contains("TSDB-27"), "{error}");
    }

    #[test]
    fn the_time_range_refuses_before_the_rule_is_implemented() {
        let error = time::physical_range(QueryParams::instant(0, 300_000), 0, Some(300_000))
            .unwrap_err();
        assert!(error.is_unsupported(), "{error}");
        assert!(error.to_string().contains("TSDB-29"), "{error}");
    }
}
