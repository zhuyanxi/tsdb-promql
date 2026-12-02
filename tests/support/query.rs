//! Helpers shared by the query tests.
//!
//! Assertions are written against Prometheus' own text form (`1`, `1.5`,
//! `+Inf`) so an expected result can be copied from a Prometheus test file
//! without translation.

#![allow(dead_code)]

use tsdb_blockset::BlockSet;
use tsdb_promql::query::{execute, Query, QueryResult};
use tsdb_promql::value::{render_value, InstantSample};
use tsdb_promql::Result;

/// Runs an instant query at `ts`.
pub fn instant(set: &BlockSet, expression: &str, ts: i64) -> Result<QueryResult> {
    execute(&Query::instant(expression, ts), &tsdb_promql::source::BlockSetSource::new(set))
}

/// Runs a range query.
pub fn range(
    set: &BlockSet,
    expression: &str,
    start: i64,
    end: i64,
    step: i64,
) -> Result<QueryResult> {
    execute(
        &Query::range(expression, start, end, step),
        &tsdb_promql::source::BlockSetSource::new(set),
    )
}

/// `(labels, value)` pairs of a vector result, sorted by labels.
pub fn vector(result: QueryResult) -> Vec<(String, String)> {
    match result {
        QueryResult::Vector(samples) => sorted(samples),
        other => panic!("expected an instant vector, got {other:?}"),
    }
}

fn sorted(mut samples: Vec<InstantSample>) -> Vec<(String, String)> {
    samples.sort_by(|a, b| a.labels.cmp(&b.labels));
    samples
        .into_iter()
        .map(|sample| (sample.labels.to_string(), render_value(&sample.value)))
        .collect()
}

/// Numeric values of a vector, sorted by labels, ignoring which series they came
/// from. Useful when the labels are already checked.
pub fn values(result: QueryResult) -> Vec<f64> {
    match result {
        QueryResult::Vector(samples) => {
            let mut samples = samples;
            samples.sort_by(|a, b| a.labels.cmp(&b.labels));
            samples
                .into_iter()
                .map(|sample| sample.as_float().expect("float sample"))
                .collect()
        }
        QueryResult::Scalar(value) => vec![value],
        other => panic!("expected an instant vector or scalar, got {other:?}"),
    }
}

/// One series' rendered points as `(timestamp, value)`.
pub fn matrix(result: QueryResult) -> Vec<(String, Vec<(i64, String)>)> {
    match result {
        QueryResult::Matrix(mut series) => {
            series.sort_by(|a, b| a.labels.cmp(&b.labels));
            series
                .into_iter()
                .map(|series| {
                    (
                        series.labels.to_string(),
                        series
                            .points
                            .iter()
                            .map(|point| (point.timestamp, render_value(&point.value)))
                            .collect(),
                    )
                })
                .collect()
        }
        other => panic!("expected a matrix, got {other:?}"),
    }
}

/// The single numeric value of a one-series result.
pub fn single(result: QueryResult) -> f64 {
    let values = values(result);
    assert_eq!(values.len(), 1, "expected exactly one series");
    values[0]
}

/// The labels of a vector result.
pub fn labels_of(result: QueryResult) -> Vec<String> {
    vector(result).into_iter().map(|(labels, _)| labels).collect()
}
