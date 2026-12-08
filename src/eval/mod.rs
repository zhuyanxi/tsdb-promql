//! The reference evaluator: the PromQL subset this crate implements.
//!
//! See `docs/baseline.md` decision **D1** for why this exists at all
//! (`promql-rs 0.1.1` is a parser with no engine) and `docs/compatibility.md`
//! for the exact surface. Two rules shape the code:
//!
//! 1. **Every supported construct is implemented from Prometheus' own
//!    definition**, not from an approximation. `rate()` is the extrapolation
//!    Prometheus performs, including the counter-reset correction and the
//!    zero-point clamp; the range window is `(t-range, t]`, matching
//!    `matrixIterSlice`.
//! 2. **Everything else is refused.** An unrecognised function, a binary
//!    operator or a subquery returns [`Error::Unsupported`] naming the
//!    construct. A query that cannot be answered must not come back empty.
//!
//! # Two-phase evaluation
//!
//! A query is evaluated in two phases, because a range query evaluates the same
//! expression at many timestamps:
//!
//! ```text
//! phase 1  walk the AST, collect every selector, read each one once from the
//!          SeriesSource into memory (keyed by matchers + time hints)
//! phase 2  evaluate the AST at each step against that in-memory data
//! ```
//!
//! This trades memory for a bounded number of scans: the alternative — reading
//! per step — re-reads the same chunks `steps` times. The memory is the same
//! window Prometheus materialises per selector, and it is bounded by the query
//! range, which is why it is acceptable in a reference implementation. It is
//! also the reason this is not a production engine (gap G6).

pub mod aggregate;
pub mod functions;

use std::collections::HashMap;

use promql_rs::ast::{
    AggregateExpr, AtModifier, BinaryExpr, Expr, FunctionCall, MatrixSelector, NumberLiteral,
    UnaryOp, VectorSelector,
};
use tsdb_blockset::{LabelMatcher, Labels, Sample, SampleValue};

use crate::error::{Error, Result};
use crate::hints::{SelectHints, SelectKind, DEFAULT_LOOKBACK_MS};
use crate::matcher_adapter::matchers_from_selector;
use crate::source::{SeriesCursor, SeriesSource, SeriesSamples};
use crate::value::{InstantSample, RangeSeries, Value};

/// Knobs that change evaluation, not the expression.
#[derive(Debug, Clone, Copy)]
pub struct EvalOptions {
    /// Lookback delta for instant selectors, milliseconds.
    pub lookback_ms: i64,
}

impl Default for EvalOptions {
    fn default() -> Self {
        Self {
            lookback_ms: DEFAULT_LOOKBACK_MS,
        }
    }
}

/// The data one selector needs, read once.
#[derive(Debug, Clone)]
pub(crate) struct SeriesData {
    pub(crate) labels: Labels,
    pub(crate) samples: Vec<Sample>,
}

impl SeriesData {
    /// The last sample at or before `reference`, if it is still inside the
    /// lookback window.
    fn last_at_or_before(&self, reference: i64, lookback_ms: i64) -> Option<&Sample> {
        let index = self
            .samples
            .partition_point(|sample| sample.timestamp <= reference);
        if index == 0 {
            return None;
        }
        let sample = &self.samples[index - 1];
        // Strictly greater: a sample exactly `lookback` old is already outside
        // the window, matching `vectorSelectorSingle`.
        if sample.timestamp <= reference - lookback_ms {
            return None;
        }
        Some(sample)
    }

    /// Samples in `(start, end]`.
    fn window(&self, start: i64, end: i64) -> &[Sample] {
        let from = self.samples.partition_point(|sample| sample.timestamp <= start);
        let to = self.samples.partition_point(|sample| sample.timestamp <= end);
        if from >= to {
            &[]
        } else {
            &self.samples[from..to]
        }
    }
}

/// The identity of one selector's data within a query.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SelectorKey {
    matchers: Vec<LabelMatcher>,
    hints: SelectHints,
}

/// Evaluates expressions against a [`SeriesSource`].
pub struct Evaluator<'a, S: SeriesSource<'a>> {
    source: &'a S,
    options: EvalOptions,
    query_start: i64,
    query_end: i64,
    loaded: HashMap<SelectorKey, Vec<SeriesData>>,
    /// Selectors read so far, for statistics and tests.
    scans: usize,
}

impl<'a, S: SeriesSource<'a>> Evaluator<'a, S> {
    /// Builds an evaluator for one query range.
    ///
    /// `query_start` / `query_end` are needed by `@ start()` and `@ end()`.
    pub fn new(
        source: &'a S,
        options: EvalOptions,
        query_start: i64,
        query_end: i64,
    ) -> Self {
        Self {
            source,
            options,
            query_start,
            query_end,
            loaded: HashMap::new(),
            scans: 0,
        }
    }

    /// Number of scans performed so far; one per distinct selector.
    pub fn scans(&self) -> usize {
        self.scans
    }

    /// Evaluates `expr` at `ts`.
    pub fn eval(&mut self, expr: &Expr, ts: i64) -> Result<Value> {
        match expr {
            Expr::NumberLiteral(NumberLiteral { value }) => Ok(Value::Scalar(*value)),
            Expr::ParenExpr(paren) => self.eval(&paren.expr, ts),
            Expr::UnaryExpr(unary) => {
                let value = self.eval(&unary.rhs, ts)?;
                match unary.op {
                    UnaryOp::Pos => Ok(value),
                    UnaryOp::Neg => negate(value),
                }
            }
            Expr::VectorSelector(selector) => self.eval_vector_selector(selector, ts),
            Expr::MatrixSelector(selector) => {
                let series = self.eval_matrix_selector(selector, ts)?;
                Ok(Value::Matrix(series))
            }
            Expr::FunctionCall(call) => self.eval_function(call, ts),
            Expr::AggregateExpr(aggregate) => self.eval_aggregate(aggregate, ts),
            Expr::BinaryExpr(binary) => Err(unsupported_binary(binary)),
            Expr::SubqueryExpr(_) => Err(Error::Unsupported(
                "subquery expressions are not evaluated".into(),
            )),
            Expr::StringLiteral(_) => Err(Error::Unsupported(
                "string literals are only valid as function arguments".into(),
            )),
        }
    }

    // ---------------------------------------------------------------- selectors

    fn eval_vector_selector(&mut self, selector: &VectorSelector, ts: i64) -> Result<Value> {
        let (lookup, reference) = self.lookup(selector, ts, SelectKind::Instant)?;
        let lookback = self.options.lookback_ms;
        let data = self.data(&lookup)?;

        let mut out = Vec::with_capacity(data.len());
        for series in data {
            let Some(sample) = series.last_at_or_before(reference, lookback) else {
                continue;
            };
            // A stale marker means "this series ended here"; the series is
            // absent, not zero.
            if sample.is_stale() {
                continue;
            }
            out.push(InstantSample {
                labels: series.labels.clone(),
                value: sample.value.clone(),
            });
        }
        Ok(Value::Vector(out))
    }

    fn eval_matrix_selector(
        &mut self,
        selector: &MatrixSelector,
        ts: i64,
    ) -> Result<Vec<RangeSeries>> {
        let inner = match selector.vector_selector.as_ref() {
            Expr::VectorSelector(inner) => inner,
            other => {
                return Err(Error::Unsupported(format!(
                    "a range selector over {} is not evaluated",
                    type_of(other)
                )))
            }
        };
        let window = selector.range.as_millis() as i64;
        let (lookup, reference) = self.lookup(inner, ts, SelectKind::Range { window_ms: window })?;
        let data = self.data(&lookup)?;
        let start = reference - window;

        let mut out = Vec::with_capacity(data.len());
        for series in data {
            let points: Vec<Sample> = series
                .window(start, reference)
                // Prometheus drops stale markers from a matrix selector as well;
                // they are series boundaries, not data points.
                .iter()
                .filter(|sample| !sample.is_stale())
                .cloned()
                .collect();
            if points.is_empty() {
                continue;
            }
            out.push(RangeSeries {
                labels: series.labels.clone(),
                points,
            });
        }
        Ok(out)
    }

    /// Builds the cache key for a selector and returns the timestamp its windows
    /// are anchored at.
    ///
    /// The `@` modifier overrides the evaluation timestamp and narrows the read
    /// range to that one instant; `offset` shifts both window edges back.
    fn lookup(
        &self,
        selector: &VectorSelector,
        ts: i64,
        kind: SelectKind,
    ) -> Result<(SelectorKey, i64)> {
        let reference = match selector.at {
            AtModifier::None => ts,
            AtModifier::Start => self.query_start,
            AtModifier::End => self.query_end,
            AtModifier::Timestamp(seconds) => (seconds as i64)
                .checked_mul(1000)
                .ok_or_else(|| Error::Semantic(format!("@ {seconds} is out of range")))?,
        };
        let offset = selector.offset.as_millis() as i64;

        let matchers = matchers_from_selector(selector)?.matchers;
        // The read range covers every step of the query that uses this selector,
        // unless `@` pins it to one instant.
        let (start_ms, end_ms) = if selector.at == AtModifier::None {
            (self.query_start, self.query_end)
        } else {
            (reference, reference)
        };
        let hints = SelectHints {
            start_ms,
            end_ms,
            lookback_ms: self.options.lookback_ms,
            offset_ms: offset,
            kind,
        };
        Ok((
            SelectorKey {
                matchers,
                hints,
            },
            reference - offset,
        ))
    }

    /// Reads a selector's series once and reuses the result for every step.
    ///
    /// Bounds are enforced by the source; an empty result is cached too, so a
    /// selector that matches nothing is not re-scanned at every step.
    fn data(&mut self, key: &SelectorKey) -> Result<&[SeriesData]> {
        if !self.loaded.contains_key(key) {
            let mut cursor = self.source.scan(&key.matchers, key.hints)?;
            let mut series = Vec::new();
            while let Some(SeriesSamples {
                labels, samples, ..
            }) = cursor.next_series()?
            {
                series.push(SeriesData { labels, samples });
            }
            self.scans += 1;
            self.loaded.insert(key.clone(), series);
        }
        Ok(&self.loaded[key])
    }

    // --------------------------------------------------------------- functions

    fn eval_function(&mut self, call: &FunctionCall, ts: i64) -> Result<Value> {
        functions::call(self, call, ts)
    }

    /// Evaluates the first matrix argument of a range function.
    pub(crate) fn matrix_argument(
        &mut self,
        call: &FunctionCall,
        ts: i64,
    ) -> Result<(Vec<RangeSeries>, i64, i64, i64)> {
        let Some(argument) = call.args.first() else {
            return Err(Error::Semantic(format!(
                "{}() needs one range-vector argument",
                call.func.name
            )));
        };
        self.matrix_argument_at(call.func.name, argument, ts)
    }

    /// Evaluates one specific argument as a range vector.
    ///
    /// Needed by functions whose range vector is not the first argument, such as
    /// `quantile_over_time(phi, v)`.
    pub(crate) fn matrix_argument_at(
        &mut self,
        function: &str,
        argument: &Expr,
        ts: i64,
    ) -> Result<(Vec<RangeSeries>, i64, i64, i64)> {
        match argument {
            Expr::MatrixSelector(selector) => {
                let inner = match selector.vector_selector.as_ref() {
                    Expr::VectorSelector(inner) => inner,
                    other => {
                        return Err(Error::Unsupported(format!(
                            "a range selector over {} is not evaluated",
                            type_of(other)
                        )))
                    }
                };
                let series = self.eval_matrix_selector(selector, ts)?;
                let range = selector.range.as_millis() as i64;
                let offset = inner.offset.as_millis() as i64;
                let reference = ts - offset;
                Ok((series, range, offset, reference))
            }
            other => Err(Error::Unsupported(format!(
                "{}() over {} is not evaluated; only a range selector is supported",
                function,
                type_of(other)
            ))),
        }
    }

    // ------------------------------------------------------------ aggregations

    fn eval_aggregate(&mut self, aggregate: &AggregateExpr, ts: i64) -> Result<Value> {
        aggregate::evaluate(self, aggregate, ts)
    }

    /// Evaluates an instant-vector argument, which is what an aggregation takes.
    pub(crate) fn vector_argument(
        &mut self,
        aggregate: &AggregateExpr,
        ts: i64,
    ) -> Result<Vec<InstantSample>> {
        match self.eval(&aggregate.expr, ts)? {
            Value::Vector(samples) => Ok(samples),
            other => Err(Error::Unsupported(format!(
                "aggregating a {} is not evaluated",
                other.type_name()
            ))),
        }
    }
}

fn unsupported_binary(binary: &BinaryExpr) -> Error {
    Error::Unsupported(format!(
        "binary operator {:?} between {} and {} is not evaluated",
        binary.op,
        type_of(&binary.lhs),
        type_of(&binary.rhs)
    ))
}

/// A short human-readable name for an expression, used in diagnostics.
pub(crate) fn type_of(expr: &Expr) -> &'static str {
    match expr {
        Expr::AggregateExpr(_) => "an aggregation",
        Expr::BinaryExpr(_) => "a binary expression",
        Expr::FunctionCall(_) => "a function call",
        Expr::MatrixSelector(_) => "a range selector",
        Expr::SubqueryExpr(_) => "a subquery",
        Expr::NumberLiteral(_) => "a number",
        Expr::ParenExpr(_) => "a parenthesised expression",
        Expr::StringLiteral(_) => "a string",
        Expr::UnaryExpr(_) => "a unary expression",
        Expr::VectorSelector(_) => "a vector selector",
    }
}

/// True for the `__`-prefixed pseudo-labels; see `semantics::labels` for the rule.
fn is_pseudo_label(name: &str) -> bool {
    name.starts_with("__")
}

/// Drops `__name__` from a label set.
///
/// Prometheus drops the metric name whenever an operation changes what the value
/// *means*: `rate()` of a counter is no longer "http_requests_total", and `-x` is
/// not the metric either. Keeping the name would make two different series look
/// like one metric with two values, and it is what `sum without (...)` and
/// `sum by (__name__)` then group on.
pub(crate) fn drop_metric_name(labels: &Labels) -> Labels {
    // Prometheus' `__`-prefixed labels are pseudo-labels: `__name__`, `__type__`,
    // `__unit__`. Dropping the name drops all of them together, which the corpus
    // pins: `+metric` keeps `__type__`, `-metric` does not.
    //
    // The rule's home is `semantics::labels`, but this module builds without that
    // feature, so the predicate is spelled out here and the two are held together by a
    // test in tests/label_rules.rs rather than by a dependency that would not compile.
    if !labels.iter().any(|(name, _)| is_pseudo_label(name)) {
        return labels.clone();
    }
    Labels::from_pairs(
        labels
            .iter()
            .filter(|(name, _)| !is_pseudo_label(name))
            .map(|(name, value)| (name.to_string(), value.to_string())),
    )
    .unwrap_or_else(|_| labels.clone())
}

fn negate(value: Value) -> Result<Value> {
    match value {
        Value::Scalar(value) => Ok(Value::Scalar(-value)),
        Value::Vector(samples) => samples
            .into_iter()
            .map(|sample| match sample.value {
                SampleValue::Float(value) => Ok(InstantSample {
                    labels: drop_metric_name(&sample.labels),
                    value: SampleValue::Float(-value),
                }),
                _ => Err(Error::Unsupported(
                    "negating a histogram sample is not evaluated".into(),
                )),
            })
            .collect::<Result<Vec<_>>>()
            .map(Value::Vector),
        other => Err(Error::Unsupported(format!(
            "negating a {} is not evaluated",
            other.type_name()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_lookback_is_five_minutes() {
        assert_eq!(EvalOptions::default().lookback_ms, 300_000);
    }

    #[test]
    fn a_window_excludes_its_left_edge_and_includes_its_right_edge() {
        let series = SeriesData {
            labels: Labels::from_strs([("__name__", "up")]).unwrap(),
            samples: vec![
                Sample::float(10, 1.0),
                Sample::float(20, 2.0),
                Sample::float(30, 3.0),
            ],
        };
        assert_eq!(series.window(10, 30).len(), 2, "(10, 30] holds 20 and 30");
        assert_eq!(series.window(9, 29).len(), 2, "(9, 29] holds 10 and 20");
        assert!(series.window(30, 99).is_empty());
    }

    #[test]
    fn the_lookback_window_is_open_on_the_left() {
        let series = SeriesData {
            labels: Labels::from_strs([("__name__", "up")]).unwrap(),
            samples: vec![Sample::float(100, 1.0)],
        };
        // Exactly lookback old: outside.
        assert!(series.last_at_or_before(100 + 300_000, 300_000).is_none());
        // One millisecond younger: inside.
        assert!(series
            .last_at_or_before(100 + 300_000 - 1, 300_000)
            .is_some());
        // Before the sample: nothing.
        assert!(series.last_at_or_before(99, 300_000).is_none());
    }
}
