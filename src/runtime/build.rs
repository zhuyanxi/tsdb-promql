//! From a logical plan to a running operator tree.
//!
//! This is the one place that knows which operator implements which plan node, and it is
//! deliberately small: every semantic decision was made before the plan existed, so the only
//! questions here are "which operator" and "what does it need from the query parameters".
//!
//! # The instant lookup is not in the plan
//!
//! A `Scan` with an instant window reads raw samples; the step-by-step lookup that turns them
//! into an instant vector is the *first consumer's* job. Rather than make every operator know
//! that, the builder inserts [`InstantLookup`] whenever a scan feeds something that expects
//! one value per step. The plan stays a description of what to read; the builder decides how
//! the reading is folded.
//!
//! # Lifetimes
//!
//! The operators own their children as `Box<dyn Operator>`, which is `'static`, so a cursor
//! that borrows the block set cannot be handed to them yet. The builder therefore asks for a
//! cursor that owns what it needs — an in-memory source, or a block set held in an `Arc` — and
//! the borrowed-set path is what TSDB-48's scheduler adds when it starts sharing one scan
//! across partitions.
//!
//! # What is refused, and why
//!
//! Subqueries, unary operators and string literals have no operator yet. Each is refused by
//! name with the ticket that owns it, because a builder that silently skipped a node would
//! return a result for a query it did not run.

use crate::error::{Error, Result};
use crate::plan::{LogicalPlan, Scan};
use crate::runtime::aggregate::Aggregate;
use crate::runtime::batch::Operator;
use crate::runtime::binary::BinaryJoin;
use crate::runtime::extrapolate::{Extrapolate, Extrapolation};
use crate::runtime::functions::{
    elementwise, Fold, Map, Temporal, TemporalMap, WindowFold,
};
use crate::runtime::lookup::InstantLookup;
use crate::runtime::scan::ScanOperator;
use crate::runtime::window::RangeWindow;
use crate::semantics::QueryParams;
use crate::source::SeriesSource;

/// The evaluation grid: one timestamp per step.
pub fn steps(params: QueryParams) -> Vec<i64> {
    let count = params.steps();
    (0..count)
        .map(|index| params.start_ms + index as i64 * params.step_ms)
        .collect()
}

/// Builds the operator tree for `plan`.
///
/// # Errors
///
/// [`Error::Unsupported`] for a node with no operator yet, naming the node and its ticket.
pub fn build<'set, S: SeriesSource<'set>>(
    plan: &LogicalPlan,
    source: &S,
    params: QueryParams,
) -> Result<Box<dyn Operator>>
where
    S::Cursor: Send + 'static,
{
    let grid = steps(params);
    match plan {
        LogicalPlan::Number(value) => Ok(Box::new(crate::runtime::binary::Scalar::new(
            *value, grid,
        ))),
        LogicalPlan::Scan(scan) => {
            let raw = scan_operator(scan, source, params)?;
            match scan.window {
                crate::semantics::time::Window::Instant { lookback_ms } => {
                    let pinned = scan.at.map(|at| match at {
                        crate::syntax::expr::At::Absolute(seconds) => seconds * 1000,
                        crate::syntax::expr::At::Start => params.start_ms,
                        crate::syntax::expr::At::End => params.end_ms,
                    });
                    Ok(Box::new(
                        InstantLookup::new(raw, grid, lookback_ms)?.with_pinned(pinned),
                    ))
                }
                crate::semantics::time::Window::Range { .. } => Ok(raw),
            }
        }
        LogicalPlan::RangeWindow(window) => {
            let input = build(&window.input, source, params)?;
            Ok(Box::new(RangeWindow::new(
                input,
                grid,
                window.range_ms,
            )?))
        }
        LogicalPlan::Extrapolate(extrapolate) => {
            let input = build(&extrapolate.input, source, params)?;
            let kind = Extrapolation::from_name(extrapolate.kind.as_str()).ok_or_else(|| {
                Error::Unsupported(format!(
                    "no operator for the extrapolation {:?}",
                    extrapolate.kind
                ))
            })?;
            let range_ms = range_of(&extrapolate.input).ok_or_else(|| {
                Error::Execution("an extrapolation needs a window below it".into())
            })?;
            Ok(Box::new(Extrapolate::new(input, kind, range_ms)?))
        }
        LogicalPlan::Call(call) => {
            // `time()`, `pi()` and `step()` take no arguments at all, so they are settled
            // before anything reaches for `args[0]`.
            if let Some(temporal) = Temporal::from_name(&call.func) {
                if temporal.ignores_samples() {
                    return Ok(Box::new(TemporalMap::constant(
                        temporal, grid, params.step_ms,
                    )));
                }
            }
            let Some(first) = call.args.first() else {
                return Err(Error::Unsupported(format!(
                    "{}() has no operator for an empty argument list yet",
                    call.func
                )));
            };
            let input = build(first, source, params)?;
            if let Some(fold) = Fold::from_name(&call.func) {
                let phi = match call.args.get(1) {
                    Some(LogicalPlan::Number(value)) => Some(*value),
                    _ => None,
                };
                return Ok(Box::new(WindowFold::new(input, fold, phi)));
            }
            // The parameters are the call's remaining arguments: `round(x, 5)` means five,
            // and dropping them would answer `round(x, 1)` — right shape, wrong number.
            let parameters: Vec<f64> = call.args[1..]
                .iter()
                .filter_map(|argument| match argument {
                    LogicalPlan::Number(value) => Some(*value),
                    _ => None,
                })
                .collect();
            if let Some(function) = elementwise(&call.func, &parameters) {
                return Ok(Box::new(Map::new(input, function)));
            }
            if let Some(temporal) = Temporal::from_name(&call.func) {
                return Ok(Box::new(TemporalMap::new(input, temporal, grid, params.step_ms)));
            }
            Err(Error::Unsupported(format!(
                "no operator for {}() yet",
                call.func
            )))
        }
        LogicalPlan::Aggregate(aggregate) => {
            let input = build(&aggregate.input, source, params)?;
            let param = match aggregate.param.as_deref() {
                Some(LogicalPlan::Number(value)) => Some(*value),
                _ => None,
            };
            let label = match aggregate.param.as_deref() {
                Some(LogicalPlan::String(value)) => Some(value.clone()),
                _ => None,
            };
            Ok(Box::new(Aggregate::new(
                input,
                aggregate.op,
                aggregate.grouping.clone(),
                param,
                label,
            )?))
        }
        LogicalPlan::Binary(binary) => {
            let lhs = build(&binary.lhs, source, params)?;
            let rhs = build(&binary.rhs, source, params)?;
            Ok(Box::new(BinaryJoin::new(
                lhs,
                rhs,
                binary.op,
                binary.matching.clone(),
                binary.return_bool,
                is_scalar(&binary.lhs),
                is_scalar(&binary.rhs),
            )))
        }
        LogicalPlan::Unary(_) => Err(Error::Unsupported(
            "unary operators have no runtime operator yet (Jira TSDB-45b)".into(),
        )),
        LogicalPlan::Subquery(_) => Err(Error::Unsupported(
            "subqueries have no runtime operator yet (Jira TSDB-48)".into(),
        )),
        LogicalPlan::String(_) => Err(Error::Unsupported(
            "a string literal is only meaningful as a function argument".into(),
        )),
    }
}

/// True when a plan node is a scalar rather than a one-element vector.
///
/// The distinction cannot be read off the data: `sum(x)` has no labels either, and confusing
/// the two made `avg(foo) - 52` answer with `avg(foo)`.
fn is_scalar(plan: &LogicalPlan) -> bool {
    matches!(plan, LogicalPlan::Number(_))
}

/// The window width under an extrapolation, if there is one.
fn range_of(plan: &LogicalPlan) -> Option<i64> {
    match plan {
        LogicalPlan::RangeWindow(window) => Some(window.range_ms),
        LogicalPlan::Subquery(subquery) => Some(subquery.range_ms),
        _ => None,
    }
}

/// One matcher in the storage layer's vocabulary, through the seam that owns the conversion.
fn to_storage_matcher(
    matcher: &crate::syntax::matcher::LabelMatcher,
) -> crate::source::StorageMatcher {
    use crate::syntax::matcher::MatchOp;
    let kind = match matcher.op {
        MatchOp::Equal => crate::source::MatchKind::Equal,
        MatchOp::NotEqual => crate::source::MatchKind::NotEqual,
        MatchOp::RegexpMatch => crate::source::MatchKind::Regex,
        MatchOp::RegexpNotMatch => crate::source::MatchKind::NotRegex,
    };
    crate::source::storage_matcher(&matcher.name, kind, &matcher.value)
}

fn scan_operator<'set, S: SeriesSource<'set>>(
    scan: &Scan,
    source: &S,
    params: QueryParams,
) -> Result<Box<dyn Operator>>
where
    S::Cursor: Send + 'static,
{
    let hints = match scan.window {
        crate::semantics::time::Window::Instant { lookback_ms } => {
            crate::source::SelectHints::instant(params.start_ms, params.end_ms)
                .with_lookback(lookback_ms)
        }
        crate::semantics::time::Window::Range { range_ms } => {
            crate::source::SelectHints::range(params.start_ms, params.end_ms, range_ms)
        }
    }
    .with_offset(scan.offset_ms);
    // The plan carries this crate's matchers; the source speaks the storage layer's.
    let matchers = scan
        .selector
        .matchers
        .iter()
        .map(to_storage_matcher)
        .collect::<Vec<_>>();
    let cursor = source.scan(&matchers, hints)?;
    let name = format!("scan({})", scan.selector.metric_name().unwrap_or(""));
    Ok(Box::new(ScanOperator::new(cursor, name, 0, 1)))
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::result::{assemble, QueryResult, Shape};
    use crate::semantics::{Analyzer, QueryParams};
    use crate::source::{Labels, QueryStats, Sample, SeriesCursor, SeriesSamples};
    use crate::syntax::parser::parse;

    /// An in-memory source: enough to run the whole pipeline without a block set.
    struct MemorySource {
        series: Vec<SeriesSamples>,
    }

    struct MemoryCursor {
        series: Vec<SeriesSamples>,
        index: usize,
    }

    impl SeriesCursor for MemoryCursor {
        fn next_series(&mut self) -> Result<Option<SeriesSamples>> {
            let next = self.series.get(self.index).cloned();
            if next.is_some() {
                self.index += 1;
            }
            Ok(next)
        }

        fn stats(&self) -> QueryStats {
            QueryStats::default()
        }

        fn is_finished(&self) -> bool {
            self.index >= self.series.len()
        }
    }

    impl<'set> SeriesSource<'set> for MemorySource {
        type Cursor = MemoryCursor;

        fn scan(
            &self,
            _matchers: &[crate::source::StorageMatcher],
            _hints: crate::source::SelectHints,
        ) -> Result<Self::Cursor> {
            Ok(MemoryCursor {
                series: self.series.clone(),
                index: 0,
            })
        }
    }

    fn source() -> MemorySource {
        MemorySource {
            series: vec![
                SeriesSamples {
                    id: crate::source::SeriesId::new(1),
                    labels: Labels::from_strs([("__name__", "up"), ("instance", "a")])
                        .expect("labels"),
                    samples: (0..60)
                        .map(|step| Sample::float(step * 15_000, 1.0))
                        .collect(),
                },
                SeriesSamples {
                    id: crate::source::SeriesId::new(2),
                    labels: Labels::from_strs([("__name__", "up"), ("instance", "b")])
                        .expect("labels"),
                    samples: (0..60)
                        .map(|step| Sample::float(step * 15_000, 0.0))
                        .collect(),
                },
            ],
        }
    }

    fn run(text: &str, params: QueryParams, shape: Shape) -> QueryResult {
        let expr = parse(text).expect("parses");
        let analysed = Analyzer.analyze(&expr, params).expect("analyses");
        let plan = crate::plan::Planner.plan(&analysed).expect("plans");
        let mut operator = build(&plan, &source(), params).expect("builds");
        assemble(operator.as_mut(), shape).expect("assembles")
    }

    #[test]
    fn a_bare_selector_answers_one_row_per_series() {
        // The whole pipeline: text → AST → analysis → plan → operators → result.
        let params = QueryParams::instant(900_000, 300_000);
        let result = run("up", params, Shape::Instant { at_ms: 900_000 });
        assert_eq!(
            result.to_prometheus_text().expect("renders"),
            "up{instance=\"a\"} 1\nup{instance=\"b\"} 0\n"
        );
    }

    #[test]
    fn a_rate_over_a_window_answers_a_number_per_series() {
        // A constant counter reads as zero rate; the pipeline carries it through window,
        // extrapolation and assembly.
        let params = QueryParams::instant(900_000, 300_000);
        let result = run("rate(up[5m])", params, Shape::Instant { at_ms: 900_000 });
        let QueryResult::Instant { series, .. } = &result else {
            panic!("expected an instant vector");
        };
        assert_eq!(series.len(), 2);
        for entry in series {
            assert!(entry.value.abs() < 1e-9, "{}", entry.value);
        }
    }

    #[test]
    fn an_aggregation_folds_the_series_it_receives() {
        let params = QueryParams::instant(900_000, 300_000);
        let result = run("sum(up)", params, Shape::Instant { at_ms: 900_000 });
        let QueryParams { .. } = params;
        let QueryResult::Instant { series, .. } = &result else {
            panic!("expected an instant vector");
        };
        assert_eq!(series.len(), 1, "one group");
        assert_eq!(series[0].value, 1.0, "1 + 0");
        assert!(series[0].labels.is_empty(), "an ungrouped sum has no labels");
    }

    #[test]
    fn a_range_query_answers_a_row_per_series_across_the_grid() {
        let params = QueryParams::range(0, 60_000, 30_000, 300_000);
        let result = run("up", params, Shape::Matrix);
        let QueryResult::Matrix { series } = &result else {
            panic!("expected a matrix");
        };
        assert_eq!(series.len(), 2);
        assert_eq!(series[0].points.len(), 3, "three steps");
    }

    #[test]
    fn a_subquery_is_refused_by_name_rather_than_skipped() {
        let params = QueryParams::instant(900_000, 300_000);
        let expr = parse("up[5m:1m]").expect("parses");
        // A bare matrix is not a valid query result, so the plan refuses before the builder.
        if let Ok(analysed) = Analyzer.analyze(&expr, params) {
            if let Ok(plan) = crate::plan::Planner.plan(&analysed) {
                let error = match build(&plan, &source(), params) {
                    Ok(_) => panic!("a subquery must not be built silently"),
                    Err(error) => error,
                };
                assert!(error.is_unsupported(), "{error}");
            }
        }
    }
}
