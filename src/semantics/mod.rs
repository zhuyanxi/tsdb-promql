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
//! [`Error::Unsupported`] until the owning ticket lands.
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

use crate::error::{Error, Result};
use crate::syntax::Expr;

pub mod aggregate;
pub mod labels;
pub mod matching;
pub mod signatures;
pub mod time;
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
/// One selector, with what a reader needs to fetch it.
///
/// The span is the selector's own byte range, so an explain listing can be checked
/// against the query text rather than trusted.
#[derive(Debug, Clone, PartialEq)]
pub struct SelectorPlan {
    /// The selector as written, name already a matcher.
    pub selector: crate::syntax::matcher::Selector,
    /// Where it sits in the query.
    pub span: crate::syntax::Span,
    /// Instant vector, or range vector when it feeds a `[…]`.
    pub ty: types::Type,
    /// The window it reads, with the width that decided it.
    pub window: time::Window,
    /// The half-open range to read.
    pub range: time::PhysicalRange,
}

/// A query that passed analysis, with what the planner and explain output need.
#[derive(Debug, Clone, PartialEq)]
pub struct AnalyzedQuery {
    /// The parameters it was analysed against.
    pub params: QueryParams,
    /// The expression it came from, kept for error messages and explain output.
    pub expr: Expr,
    /// What the expression evaluates to.
    pub ty: types::Type,
    /// Every selector, in source order, with its physical read range.
    pub selectors: Vec<SelectorPlan>,
}

/// A selector rendered the way it was written, for explain output.
fn matcher_text(selector: &crate::syntax::matcher::Selector) -> String {
    // Reuses the expression printer: a selector is also an expression.
    crate::syntax::expr::Expr::new(
        crate::syntax::expr::ExprKind::VectorSelector(selector.clone()),
        crate::syntax::Span::new(0, 0),
    )
    .to_string()
}

impl AnalyzedQuery {
    /// A human-readable account of the analysis.
    ///
    /// The point is that every number here can be checked against the query text: the
    /// selector as written, the range it will read, and the type it produces.
    pub fn explain(&self) -> String {
        let mut out = format!(
            "{} ({})\n  over {}..{} step {}ms, lookback {}ms\n",
            self.expr,
            self.ty,
            self.params.start_ms,
            self.params.end_ms,
            self.params.step_ms,
            self.params.lookback_ms
        );
        if self.selectors.is_empty() {
            out.push_str("  no selectors\n");
        }
        for selector in &self.selectors {
            out.push_str(&format!(
                "  {} [{}..{}] reads [{}, {}) as {}\n",
                matcher_text(&selector.selector),
                selector.span.start,
                selector.span.end,
                selector.range.mint,
                selector.range.maxt,
                selector.ty
            ));
        }
        out
    }
}

/// The semantic analyzer.
#[derive(Debug, Default, Clone, Copy)]
pub struct Analyzer;

impl Analyzer {
    /// Analyses one expression against one set of query parameters.
    ///
    /// # Errors
    ///
    /// [`Error::Semantic`] for a type error, an invalid grouping, a vector-matching
    /// rule, or a read range that no `i64` millisecond can hold — all reported before
    /// any data is read. [`Error::Unsupported`] only for a construct the grammar
    /// deliberately refuses (the experimental selector modifiers).
    pub fn analyze(&self, expr: &Expr, params: QueryParams) -> Result<AnalyzedQuery> {
        // Type inference is the first pass; the aggregation rules run over the same tree
        // (TSDB-31), and the selector time ranges follow (TSDB-33).
        let ty = types::infer(expr, signatures::standard())?;
        validate_aggregates(expr)?;
        validate_matching(expr)?;
        let mut selectors = Vec::new();
        collect_selectors(expr, params, WalkContext::default(), &mut selectors)?;
        Ok(AnalyzedQuery {
            params,
            expr: expr.clone(),
            ty,
            selectors,
        })
    }
}

/// Runs [`matching::validate`] on every binary expression in the tree.
/// What encloses a selector while the walk is running.
///
/// `offset`/`@` come from the nearest [`Modified`] node; `widen_ms` is the sum of the
/// ranges of every subquery above, because each of them evaluates the inner expression
/// over its own grid.
#[derive(Debug, Clone, Copy, Default)]
struct WalkContext {
    offset_ms: i64,
    at: Option<crate::syntax::expr::At>,
    widen_ms: i64,
    /// The window a matrix selector gives its child, in place of the lookback.
    window_ms: Option<i64>,
}

/// Collects one [`SelectorPlan`] per selector.
fn collect_selectors(expr: &Expr, params: QueryParams, context: WalkContext, out: &mut Vec<SelectorPlan>) -> Result<()> {
    use crate::syntax::expr::ExprKind;
    match &expr.kind {
        ExprKind::VectorSelector(selector) => {
            let window = context.window_ms.unwrap_or(params.lookback_ms);
            let range = time::windowed_range(
                params,
                context.offset_ms,
                context.at,
                window,
                context.widen_ms,
            )?;
            out.push(SelectorPlan {
                selector: selector.clone(),
                span: expr.span,
                ty: match context.window_ms {
                    Some(_) => types::Type::matrix(),
                    None => types::Type::vector(),
                },
                window: match context.window_ms {
                    Some(range_ms) => time::Window::Range { range_ms },
                    None => time::Window::Instant {
                        lookback_ms: params.lookback_ms,
                    },
                },
                range,
            });
            Ok(())
        }
        ExprKind::Matrix(matrix) => collect_selectors(
            &matrix.expr,
            params,
            WalkContext {
                window_ms: Some(matrix.range_ms),
                ..context
            },
            out,
        ),
        ExprKind::Subquery(subquery) => collect_selectors(
            &subquery.expr,
            params,
            WalkContext {
                widen_ms: context.widen_ms.saturating_add(subquery.range_ms),
                window_ms: None,
                ..context
            },
            out,
        ),
        ExprKind::Modified(modified) => {
            // `offset`/`@` are only meaningful on something that reads a window.
            let inner = types::infer(&modified.expr, signatures::standard())?;
            if inner.value == crate::syntax::ValueType::Scalar
                || inner.value == crate::syntax::ValueType::String
            {
                return Err(Error::Semantic(format!(
                    "`offset`/`@` must be preceded by a vector selector, a range selector or a subquery, not {inner}"
                )));
            }
            collect_selectors(
                &modified.expr,
                params,
                WalkContext {
                    offset_ms: modified.offset_ms.unwrap_or(context.offset_ms),
                    at: modified.at.or(context.at),
                    ..context
                },
                out,
            )
        }
        ExprKind::Paren(inner) => collect_selectors(inner, params, context, out),
        ExprKind::Unary(unary) => collect_selectors(&unary.expr, params, context, out),
        ExprKind::Binary(binary) => {
            collect_selectors(&binary.lhs, params, context, out)?;
            collect_selectors(&binary.rhs, params, context, out)
        }
        ExprKind::Call(call) => {
            for argument in &call.args {
                collect_selectors(argument, params, context, out)?;
            }
            Ok(())
        }
        ExprKind::Aggregate(aggregate) => {
            if let Some(param) = &aggregate.param {
                collect_selectors(param, params, context, out)?;
            }
            collect_selectors(&aggregate.expr, params, context, out)
        }
        _ => Ok(()),
    }
}

fn validate_matching(expr: &Expr) -> Result<()> {
    match &expr.kind {
        crate::syntax::expr::ExprKind::Binary(binary) => {
            let lhs = types::infer(&binary.lhs, signatures::standard())?.value;
            let rhs = types::infer(&binary.rhs, signatures::standard())?.value;
            matching::validate(binary, lhs, rhs)?;
            validate_matching(&binary.lhs)?;
            validate_matching(&binary.rhs)
        }
        crate::syntax::expr::ExprKind::Unary(unary) => validate_matching(&unary.expr),
        crate::syntax::expr::ExprKind::Paren(inner) => validate_matching(inner),
        crate::syntax::expr::ExprKind::Call(call) => {
            for argument in &call.args {
                validate_matching(argument)?;
            }
            Ok(())
        }
        crate::syntax::expr::ExprKind::Aggregate(aggregate) => {
            if let Some(param) = &aggregate.param {
                validate_matching(param)?;
            }
            validate_matching(&aggregate.expr)
        }
        crate::syntax::expr::ExprKind::Matrix(matrix) => validate_matching(&matrix.expr),
        crate::syntax::expr::ExprKind::Subquery(subquery) => validate_matching(&subquery.expr),
        crate::syntax::expr::ExprKind::Modified(modified) => validate_matching(&modified.expr),
        _ => Ok(()),
    }
}

/// Runs [`aggregate::validate`] on every aggregation in the tree.
fn validate_aggregates(expr: &Expr) -> Result<()> {
    match &expr.kind {
        crate::syntax::expr::ExprKind::Aggregate(aggregate) => {
            aggregate::validate(aggregate, signatures::standard())?;
            if let Some(param) = &aggregate.param {
                validate_aggregates(param)?;
            }
            validate_aggregates(&aggregate.expr)
        }
        crate::syntax::expr::ExprKind::Unary(unary) => validate_aggregates(&unary.expr),
        crate::syntax::expr::ExprKind::Binary(binary) => {
            validate_aggregates(&binary.lhs)?;
            validate_aggregates(&binary.rhs)
        }
        crate::syntax::expr::ExprKind::Paren(inner) => validate_aggregates(inner),
        crate::syntax::expr::ExprKind::Call(call) => {
            for argument in &call.args {
                validate_aggregates(argument)?;
            }
            Ok(())
        }
        crate::syntax::expr::ExprKind::Matrix(matrix) => validate_aggregates(&matrix.expr),
        crate::syntax::expr::ExprKind::Subquery(subquery) => validate_aggregates(&subquery.expr),
        crate::syntax::expr::ExprKind::Modified(modified) => validate_aggregates(&modified.expr),
        _ => Ok(()),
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

    fn analysed(text: &str) -> AnalyzedQuery {
        let expr = crate::syntax::parser::parse(text).expect("parses");
        Analyzer
            .analyze(&expr, QueryParams::instant(600_000, 300_000))
            .unwrap_or_else(|error| panic!("{text}: {error}"))
    }

    #[test]
    fn every_selector_gets_its_read_range_and_type() {
        let query = analysed("sum by (job) (rate(x[5m]))");
        assert_eq!(query.selectors.len(), 1);
        let selector = &query.selectors[0];
        assert_eq!(selector.selector.metric_name(), Some("x"));
        assert_eq!(selector.ty, types::Type::matrix(), "it feeds a range");
        // (600000 - 5m, 600000] as a half-open range.
        assert_eq!(selector.range.mint, 300_001);
        assert_eq!(selector.range.maxt, 600_001);
    }

    #[test]
    fn a_pinned_time_and_an_offset_both_reach_the_range() {
        let query = analysed("x @ 100 offset 5m");
        // `@` pins at 100 s, `offset` shifts back 5 m: the window ends at -200 s.
        assert_eq!(query.selectors[0].range.maxt, -199_999);
        assert_eq!(query.selectors[0].range.mint, -499_999);
    }

    #[test]
    fn an_enclosing_subquery_widens_the_range() {
        let query = analysed("rate(x[5m])[1h:5m]");
        // The subquery's hour is added to the left bound of the selector inside it.
        assert_eq!(query.selectors[0].range.mint, 600_000 - 300_000 - 3_600_000 + 1);
        assert_eq!(query.selectors[0].range.maxt, 600_001);
    }

    #[test]
    fn every_selector_of_a_wider_expression_is_listed() {
        let query = analysed("a + b * sum by (job) (rate(c[5m]))");
        let names: Vec<&str> = query
            .selectors
            .iter()
            .filter_map(|selector| selector.selector.metric_name())
            .collect();
        assert_eq!(names, vec!["a", "b", "c"], "in source order");
    }

    #[test]
    fn offset_on_something_without_a_window_is_refused() {
        // The last of the "looser" cases from the upstream fixture: `1 offset 1d`.
        let expr = crate::syntax::parser::parse("1 offset 1d").expect("parses");
        let error = Analyzer
            .analyze(&expr, QueryParams::instant(0, 300_000))
            .unwrap_err();
        assert_eq!(error.category(), crate::error::Category::Semantic, "{error}");
        assert!(error.to_string().contains("must be preceded by"), "{error}");
    }

    #[test]
    fn explain_lists_what_can_be_checked_against_the_text() {
        let query = analysed("sum by (job) (rate(x[5m]))");
        let text = query.explain();
        assert!(text.contains("instant vector<float>"), "{text}");
        assert!(text.contains("x [19..20]"), "{text}");
        assert!(text.contains("[300001, 600001)"), "{text}");
    }

    #[test]
    fn twenty_selectors_analyse_within_a_millisecond() {
        let text = (0..20).map(|i| format!("m{i}")).collect::<Vec<_>>().join(" + ");
        let expr = crate::syntax::parser::parse(&text).expect("parses");
        let start = std::time::Instant::now();
        let query = Analyzer
            .analyze(&expr, QueryParams::instant(600_000, 300_000))
            .expect("analyses");
        let elapsed = start.elapsed();
        assert_eq!(query.selectors.len(), 20);
        assert!(
            elapsed < std::time::Duration::from_millis(1),
            "20 selectors took {elapsed:?}"
        );
    }

    #[test]
    fn analysis_validates_the_aggregations_it_walks_past() {
        // `sum(topk(NaN, x))` is well typed and still wrong; the nesting is the point.
        let expr = crate::syntax::parser::parse("sum(topk(NaN, x))").expect("parses");
        let error = Analyzer
            .analyze(&expr, QueryParams::instant(0, 300_000))
            .unwrap_err();
        assert_eq!(error.to_string(), "invalid query: Parameter value is NaN");

        let expr = crate::syntax::parser::parse("sum by (job) (rate(x[5m]))").expect("parses");
        assert!(Analyzer
            .analyze(&expr, QueryParams::instant(0, 300_000))
            .is_ok());
    }

    #[test]
    fn analysis_returns_the_type_it_inferred() {
        let expr = crate::syntax::parser::parse("sum(rate(x[5m]))").expect("parses");
        let analyzed = Analyzer
            .analyze(&expr, QueryParams::instant(0, 300_000))
            .expect("analyses");
        assert_eq!(analyzed.ty, types::Type::vector());
        assert_eq!(analyzed.expr.to_string(), "sum(rate(x[5m]))");
    }

    #[test]
    fn analysis_refuses_a_placeholder() {
        // A tree the parser could not build has no type; the analyzer says so instead of
        // guessing one.
        let expr = Expr::placeholder("rate(x[5m])");
        let error = Analyzer
            .analyze(&expr, QueryParams::instant(0, 300_000))
            .unwrap_err();
        assert!(error.is_unsupported(), "{error}");
    }
}
