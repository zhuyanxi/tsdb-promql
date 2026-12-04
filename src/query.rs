//! Query entry point: parse, plan the reads, evaluate.
//!
//! ```no_run
//! # fn main() -> Result<(), tsdb_promql::Error> {
//! use std::sync::Arc;
//! use tsdb_blockset::{BlockCatalog, BlockSet};
//! use tsdb_promql::query::{execute, Query, QueryResult};
//! use tsdb_promql::source::BlockSetSource;
//!
//! let set = Arc::new(BlockSet::new(BlockCatalog::open_default(
//!     "/var/lib/prometheus".as_ref(),
//! )?)?);
//! let source = BlockSetSource::new(&set);
//! let query = Query::instant("rate(http_requests_total[5m])", 1_700_000_000_000);
//! match execute(&query, &source)? {
//!     QueryResult::Vector(samples) => println!("{} series", samples.len()),
//!     other => println!("{other:?}"),
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Instant versus range
//!
//! An instant query evaluates once, at `start`. A range query evaluates at every
//! step in `[start, end]` and stitches the per-step vectors into a matrix, with
//! gaps where a series had no value at a step — the same shape Prometheus
//! returns, so a differential test can compare them directly.
//!
//! # What is refused
//!
//! A range query of a range-vector expression is invalid in Prometheus
//! ("invalid expression type range vector for range query") and is rejected
//! here. So is a step of zero or a query with more than
//! [`MAX_RANGE_POINTS`] steps, which is Prometheus' own limit.

use std::collections::HashMap;

use promql_rs::ast::Expr;
use tsdb_blockset::{Labels, Sample};

use crate::error::{Error, Result};
use crate::eval::{EvalOptions, Evaluator};
use crate::hints::DEFAULT_LOOKBACK_MS;
use crate::parse::parse_expression;
use crate::source::SeriesSource;
use crate::value::{InstantSample, RangeSeries, Value};

/// Prometheus' limit on the number of points a range query may produce.
pub const MAX_RANGE_POINTS: i64 = 11_000;

/// A parsed-ready query: text plus the time grid to evaluate it on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    /// The PromQL expression.
    pub expression: String,
    /// First evaluation timestamp, milliseconds since the epoch.
    pub start_ms: i64,
    /// Last evaluation timestamp, milliseconds since the epoch.
    pub end_ms: i64,
    /// Step between evaluations, milliseconds. Zero means "instant query".
    pub step_ms: i64,
    /// Lookback delta for instant selectors.
    pub lookback_ms: i64,
}

impl Query {
    /// A query evaluated at one timestamp.
    pub fn instant(expression: impl Into<String>, at_ms: i64) -> Self {
        Self {
            expression: expression.into(),
            start_ms: at_ms,
            end_ms: at_ms,
            step_ms: 0,
            lookback_ms: DEFAULT_LOOKBACK_MS,
        }
    }

    /// A query evaluated at `start, start+step, ... , end`.
    pub fn range(
        expression: impl Into<String>,
        start_ms: i64,
        end_ms: i64,
        step_ms: i64,
    ) -> Self {
        Self {
            expression: expression.into(),
            start_ms,
            end_ms,
            step_ms,
            lookback_ms: DEFAULT_LOOKBACK_MS,
        }
    }

    /// Replaces the lookback delta.
    pub fn with_lookback(mut self, lookback_ms: i64) -> Self {
        self.lookback_ms = lookback_ms;
        self
    }

    /// True when the query evaluates at a single timestamp.
    pub fn is_instant(&self) -> bool {
        self.step_ms <= 0 || self.start_ms == self.end_ms
    }

    /// Number of evaluation steps.
    pub fn steps(&self) -> i64 {
        if self.is_instant() {
            1
        } else {
            (self.end_ms - self.start_ms) / self.step_ms + 1
        }
    }

    fn validate(&self) -> Result<()> {
        if self.start_ms > self.end_ms {
            return Err(Error::InvalidQuery(format!(
                "query start {} is after its end {}",
                self.start_ms, self.end_ms
            )));
        }
        if self.lookback_ms <= 0 {
            return Err(Error::InvalidQuery(
                "lookback delta must be positive".into(),
            ));
        }
        if !self.is_instant() {
            if self.step_ms <= 0 {
                return Err(Error::InvalidQuery("step must be positive".into()));
            }
            if self.steps() > MAX_RANGE_POINTS {
                return Err(Error::Resource(format!(
                    "query would produce more than {MAX_RANGE_POINTS} points; increase the step"
                )));
            }
        }
        Ok(())
    }

    fn timestamps(&self) -> Vec<i64> {
        if self.is_instant() {
            return vec![self.start_ms];
        }
        let mut out = Vec::with_capacity(self.steps() as usize);
        let mut ts = self.start_ms;
        while ts <= self.end_ms {
            out.push(ts);
            ts += self.step_ms;
        }
        out
    }
}

/// The result of a query.
#[derive(Debug, Clone, PartialEq)]
pub enum QueryResult {
    /// A single number.
    Scalar(f64),
    /// One sample per series at the evaluation timestamp.
    Vector(Vec<InstantSample>),
    /// One series of points, for a range query or a range-vector expression.
    Matrix(Vec<RangeSeries>),
}

impl QueryResult {
    /// Number of series (1 for a scalar).
    pub fn len(&self) -> usize {
        match self {
            QueryResult::Scalar(_) => 1,
            QueryResult::Vector(samples) => samples.len(),
            QueryResult::Matrix(series) => series.len(),
        }
    }

    /// True when no series matched.
    pub fn is_empty(&self) -> bool {
        match self {
            QueryResult::Scalar(_) => false,
            QueryResult::Vector(samples) => samples.is_empty(),
            QueryResult::Matrix(series) => series.is_empty(),
        }
    }
}

impl From<Value> for QueryResult {
    fn from(value: Value) -> Self {
        match value {
            Value::Scalar(value) => QueryResult::Scalar(value),
            Value::Vector(samples) => QueryResult::Vector(samples),
            Value::Matrix(series) => QueryResult::Matrix(series),
        }
    }
}

/// Parses and evaluates `query` against `source`.
pub fn execute<'a, S: SeriesSource<'a>>(query: &Query, source: &'a S) -> Result<QueryResult> {
    query.validate()?;
    let expr = parse_expression(&query.expression)?;
    let options = EvalOptions {
        lookback_ms: query.lookback_ms,
    };
    let mut evaluator = Evaluator::new(source, options, query.start_ms, query.end_ms);

    if query.is_instant() {
        let value = evaluator.eval(&expr, query.start_ms)?;
        ensure_unique(&value)?;
        return Ok(value.into());
    }

    // Range query: one vector per step, stitched into a matrix.
    let mut series: HashMap<Labels, Vec<Sample>> = HashMap::new();
    for ts in query.timestamps() {
        let value = evaluator.eval(&expr, ts)?;
        ensure_unique(&value)?;
        match value {
            Value::Scalar(value) => {
                series
                    .entry(Labels::empty())
                    .or_default()
                    .push(Sample::float(ts, value));
            }
            Value::Vector(samples) => {
                for sample in samples {
                    series
                        .entry(sample.labels)
                        .or_default()
                        .push(Sample {
                            timestamp: ts,
                            value: sample.value,
                        });
                }
            }
            Value::Matrix(_) => {
                return Err(Error::InvalidQuery(
                    "invalid expression type \"range vector\" for range query, must be scalar or \
                     instant vector"
                        .into(),
                ))
            }
        }
    }

    let mut out: Vec<RangeSeries> = series
        .into_iter()
        .map(|(labels, points)| RangeSeries { labels, points })
        .collect();
    out.sort_by(|a, b| a.labels.cmp(&b.labels));
    Ok(QueryResult::Matrix(out))
}

/// Rejects a vector that holds two samples with the same label set.
///
/// Prometheus makes this an error rather than picking one: two samples with equal
/// labels are two different series collapsed into one, which silently loses data.
/// The corpus relies on it — `label_replace` that rewrites two series into the
/// same label set is expected to fail, and so is `sum by (__name__)` over samples
/// whose name was dropped.
fn ensure_unique(value: &Value) -> Result<()> {
    match value {
        Value::Vector(samples) if samples.len() > 1 => {
            let mut seen = std::collections::HashSet::with_capacity(samples.len());
            for sample in samples {
                if !seen.insert(sample.labels.to_string()) {
                    return Err(Error::InvalidQuery(format!(
                        "vector cannot contain metrics with the same labels: {}",
                        sample.labels
                    )));
                }
            }
            Ok(())
        }
        Value::Matrix(series) if series.len() > 1 => {
            let mut seen = std::collections::HashSet::with_capacity(series.len());
            for item in series {
                if !seen.insert(item.labels.to_string()) {
                    return Err(Error::InvalidQuery(format!(
                        "matrix cannot contain series with the same labels: {}",
                        item.labels
                    )));
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Parses a query without evaluating it, for validation and explain output.
pub fn parse(query: &Query) -> Result<Expr> {
    query.validate()?;
    parse_expression(&query.expression)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_instant_query_has_one_step() {
        let query = Query::instant("up", 1_000);
        assert!(query.is_instant());
        assert_eq!(query.steps(), 1);
        assert_eq!(query.timestamps(), vec![1_000]);
    }

    #[test]
    fn a_range_query_steps_inclusively() {
        let query = Query::range("up", 0, 300, 100);
        assert!(!query.is_instant());
        assert_eq!(query.steps(), 4);
        assert_eq!(query.timestamps(), vec![0, 100, 200, 300]);
    }

    #[test]
    fn a_query_with_more_points_than_the_limit_is_refused() {
        let query = Query::range("up", 0, MAX_RANGE_POINTS * 1000, 1000);
        let error = query.validate().unwrap_err();
        assert!(matches!(error, Error::Resource(_)), "{error}");
    }

    #[test]
    fn an_inverted_range_is_refused() {
        let query = Query::range("up", 10, 5, 1);
        assert!(matches!(
            query.validate().unwrap_err(),
            Error::InvalidQuery(_)
        ));
    }

    #[test]
    fn a_non_positive_lookback_is_refused() {
        let query = Query::instant("up", 0).with_lookback(0);
        assert!(matches!(
            query.validate().unwrap_err(),
            Error::InvalidQuery(_)
        ));
    }
}
