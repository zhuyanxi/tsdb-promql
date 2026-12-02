//! Aggregation operators.
//!
//! Implemented: `sum`, `avg`, `min`, `max`, `count`, `group`, `stddev`,
//! `stdvar`, `quantile`, `count_values`, `topk`, `bottomk`, each with `by` and
//! `without`.
//!
//! # Grouping labels
//!
//! Prometheus' rules, which the tests pin down:
//!
//! * no modifier — everything collapses into one group with no labels;
//! * `by (a, b)` — the result carries exactly `a` and `b`, if the input had
//!   them; a listed label that no series has is simply absent;
//! * `without (a)` — the result carries every label except `a` **and except
//!   `__name__`**, because a sum over several metrics is no longer any one of
//!   them. Dropping the name is not cosmetic: keeping it would produce one group
//!   per metric and silently change what `sum without (instance)` means.
//!
//! `topk` / `bottomk` are the exception: they *select* series rather than
//! combine them, so the output keeps the selected series' own labels (grouping
//! only decides which k are picked per group).
//!
//! # Histograms
//!
//! Aggregating histograms means adding bucket by bucket with schema checks; it
//! is not implemented and returns [`Error::Unsupported`] (gap G5). Returning the
//! series unchanged would be wrong for `sum`, and dropping it would be worse.

use std::collections::HashMap;

use promql_rs::ast::{AggregateExpr, AggregateModifier, AggregateOp, Expr};
use tsdb_blockset::{Labels, SampleValue};

use super::{Evaluator, SeriesSource};
use crate::error::{Error, Result};
use crate::value::{InstantSample, Value};

/// Evaluates an aggregation at `ts`.
pub(crate) fn evaluate<'a, S: SeriesSource<'a>>(
    evaluator: &mut Evaluator<'a, S>,
    aggregate: &AggregateExpr,
    ts: i64,
) -> Result<Value> {
    let samples = evaluator.vector_argument(aggregate, ts)?;
    let modifier = &aggregate.modifier;

    match &aggregate.op {
        AggregateOp::Topk | AggregateOp::Bottomk => {
            let k = parameter(evaluator, aggregate, ts)?;
            let k = k as usize;
            let largest = matches!(aggregate.op, AggregateOp::Topk);
            Ok(Value::Vector(select_top(samples, modifier, k, largest)))
        }
        AggregateOp::CountValues => {
            let name = match aggregate.param.as_deref() {
                Some(Expr::StringLiteral(literal)) => literal.value.clone(),
                _ => {
                    return Err(Error::InvalidQuery(
                        "count_values() needs a label name as its first argument".into(),
                    ))
                }
            };
            count_values(samples, modifier, &name)
        }
        AggregateOp::Quantile => {
            let phi = parameter(evaluator, aggregate, ts)?;
            combine(samples, modifier, |values| {
                Ok(Some(quantile(values, phi)?))
            })
        }
        op => {
            combine(samples, modifier, move |values| reduce(op, values))
        }
    }
}

/// The numeric parameter of `topk`, `bottomk` or `quantile`.
fn parameter<'a, S: SeriesSource<'a>>(
    evaluator: &mut Evaluator<'a, S>,
    aggregate: &AggregateExpr,
    ts: i64,
) -> Result<f64> {
    let Some(param) = aggregate.param.as_deref() else {
        return Err(Error::InvalidQuery(format!(
            "{:?} needs a parameter",
            aggregate.op
        )));
    };
    match evaluator.eval(param, ts)? {
        Value::Scalar(value) => Ok(value),
        other => Err(Error::Unsupported(format!(
            "{:?} needs a scalar parameter, got a {}",
            aggregate.op,
            other.type_name()
        ))),
    }
}

/// Groups, reduces, and rebuilds the label sets.
fn combine<F>(samples: Vec<InstantSample>, modifier: &AggregateModifier, reduce: F) -> Result<Value>
where
    F: Fn(&[f64]) -> Result<Option<f64>>,
{
    let mut groups: HashMap<Labels, Vec<f64>> = HashMap::new();
    for sample in samples {
        let value = match sample.value {
            SampleValue::Float(value) => value,
            _ => {
                return Err(Error::Unsupported(
                    "aggregating a histogram sample is not evaluated".into(),
                ))
            }
        };
        groups
            .entry(group_labels(&sample.labels, modifier))
            .or_default()
            .push(value);
    }

    let mut out = Vec::with_capacity(groups.len());
    for (labels, values) in groups {
        if let Some(value) = reduce(&values)? {
            out.push(InstantSample::float(labels, value));
        }
    }
    // Deterministic output, so tests and users see a stable order.
    out.sort_by(|a, b| a.labels.cmp(&b.labels));
    Ok(Value::Vector(out))
}

fn reduce(op: &AggregateOp, values: &[f64]) -> Result<Option<f64>> {
    if values.is_empty() {
        return Ok(None);
    }
    let value = match op {
        AggregateOp::Sum => values.iter().sum(),
        AggregateOp::Avg => {
            // Prometheus accumulates a running mean; the plain mean is the same
            // value up to floating-point rounding.
            let sum: f64 = values.iter().sum();
            sum / values.len() as f64
        }
        AggregateOp::Min => values.iter().copied().reduce(f64::min).unwrap(),
        AggregateOp::Max => values.iter().copied().reduce(f64::max).unwrap(),
        AggregateOp::Count => values.len() as f64,
        AggregateOp::Group => 1.0,
        AggregateOp::Stddev => variance(values).sqrt(),
        AggregateOp::Stdvar => variance(values),
        other => {
            return Err(Error::Unsupported(format!(
                "aggregation {other:?} is not evaluated"
            )))
        }
    };
    Ok(Some(value))
}

/// Population variance, in one pass (Welford), so a large group does not
/// accumulate catastrophic cancellation.
fn variance(values: &[f64]) -> f64 {
    let mut count = 0.0;
    let mut mean = 0.0;
    let mut m2 = 0.0;
    for value in values {
        count += 1.0;
        let delta = value - mean;
        mean += delta / count;
        m2 += delta * (value - mean);
    }
    if count == 0.0 {
        f64::NAN
    } else {
        m2 / count
    }
}

/// Linear-interpolation quantile, the definition Prometheus uses for
/// `quantile()` and `histogram_quantile()`'s φ.
fn quantile(values: &[f64], phi: f64) -> Result<f64> {
    if values.is_empty() {
        return Ok(f64::NAN);
    }
    if phi.is_nan() {
        return Ok(f64::NAN);
    }
    if phi < 0.0 {
        return Ok(f64::NEG_INFINITY);
    }
    if phi > 1.0 {
        return Ok(f64::INFINITY);
    }
    let mut sorted: Vec<f64> = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let rank = phi * (sorted.len() - 1) as f64;
    let lower = rank.floor() as usize;
    let upper = rank.ceil() as usize;
    if lower == upper {
        return Ok(sorted[lower]);
    }
    let weight = rank - lower as f64;
    Ok(sorted[lower] * (1.0 - weight) + sorted[upper] * weight)
}

/// `topk` / `bottomk`: pick `k` samples per group, keep their own labels.
fn select_top(
    samples: Vec<InstantSample>,
    modifier: &AggregateModifier,
    k: usize,
    largest: bool,
) -> Vec<InstantSample> {
    if k == 0 {
        return Vec::new();
    }
    let mut groups: HashMap<Labels, Vec<InstantSample>> = HashMap::new();
    for sample in samples {
        groups
            .entry(group_labels(&sample.labels, modifier))
            .or_default()
            .push(sample);
    }

    let mut out = Vec::new();
    for (_, mut group) in groups {
        group.sort_by(|a, b| {
            let left = a.as_float().unwrap_or(f64::NAN);
            let right = b.as_float().unwrap_or(f64::NAN);
            let ordering = right
                .partial_cmp(&left)
                .unwrap_or(std::cmp::Ordering::Equal);
            // Ties are broken by labels so the result does not depend on hash
            // order.
            if ordering == std::cmp::Ordering::Equal {
                a.labels.cmp(&b.labels)
            } else if largest {
                ordering
            } else {
                ordering.reverse()
            }
        });
        out.extend(group.into_iter().take(k));
    }
    out.sort_by(|a, b| a.labels.cmp(&b.labels));
    out
}

/// `count_values("label", v)`: one output series per distinct value per group.
fn count_values(
    samples: Vec<InstantSample>,
    modifier: &AggregateModifier,
    name: &str,
) -> Result<Value> {
    let mut groups: HashMap<Labels, HashMap<String, f64>> = HashMap::new();
    for sample in samples {
        let value = match sample.value {
            SampleValue::Float(value) => value,
            _ => {
                return Err(Error::Unsupported(
                    "count_values() over a histogram sample is not evaluated".into(),
                ))
            }
        };
        // Prometheus formats the value with the shortest round-trip form, so
        // "1" and not "1.0".
        let key = format!("{value}");
        *groups
            .entry(group_labels(&sample.labels, modifier))
            .or_default()
            .entry(key)
            .or_insert(0.0) += 1.0;
    }

    let mut out = Vec::new();
    for (base, values) in groups {
        for (value, count) in values {
            let mut pairs: Vec<(String, String)> = base
                .iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect();
            pairs.push((name.to_string(), value));
            let labels = Labels::from_pairs(pairs)?;
            out.push(InstantSample::float(labels, count));
        }
    }
    out.sort_by(|a, b| a.labels.cmp(&b.labels));
    Ok(Value::Vector(out))
}

/// The label set an aggregation groups by.
pub(crate) fn group_labels(labels: &Labels, modifier: &AggregateModifier) -> Labels {
    match modifier {
        AggregateModifier::None => Labels::empty(),
        AggregateModifier::By(names) => Labels::from_pairs(
            labels
                .iter()
                .filter(|(name, _)| names.iter().any(|wanted| wanted == name))
                .map(|(name, value)| (name.to_string(), value.to_string())),
        )
        .unwrap_or_else(|_| Labels::empty()),
        AggregateModifier::Without(names) => Labels::from_pairs(
            labels
                .iter()
                .filter(|(name, _)| *name != "__name__" && !names.iter().any(|dropped| dropped == name))
                .map(|(name, value)| (name.to_string(), value.to_string())),
        )
        .unwrap_or_else(|_| Labels::empty()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use promql_rs::ast::AggregateModifier;

    fn labels(pairs: &[(&str, &str)]) -> Labels {
        Labels::from_strs(pairs.iter().copied()).unwrap()
    }

    #[test]
    fn no_modifier_collapses_every_label() {
        let input = labels(&[("__name__", "up"), ("job", "api")]);
        assert_eq!(group_labels(&input, &AggregateModifier::None), Labels::empty());
    }

    #[test]
    fn by_keeps_exactly_the_listed_labels() {
        let input = labels(&[("__name__", "up"), ("job", "api"), ("instance", "a:1")]);
        let grouped = group_labels(
            &input,
            &AggregateModifier::By(vec!["job".to_string()]),
        );
        assert_eq!(grouped, labels(&[("job", "api")]));
    }

    #[test]
    fn without_drops_the_metric_name_too() {
        let input = labels(&[("__name__", "up"), ("job", "api"), ("instance", "a:1")]);
        let grouped = group_labels(
            &input,
            &AggregateModifier::Without(vec!["instance".to_string()]),
        );
        assert_eq!(grouped, labels(&[("job", "api")]));
    }

    #[test]
    fn a_listed_label_the_series_lacks_is_simply_absent() {
        let input = labels(&[("__name__", "up")]);
        let grouped = group_labels(&input, &AggregateModifier::By(vec!["job".to_string()]));
        assert!(grouped.is_empty());
    }

    #[test]
    fn variance_is_the_population_variance() {
        let values = [2.0, 4.0, 4.0, 4.0, 5.0, 5.0, 7.0, 9.0];
        // mean 5, population variance 4.
        assert!((variance(&values) - 4.0).abs() < 1e-12);
    }

    #[test]
    fn a_single_value_has_zero_variance() {
        assert_eq!(variance(&[3.0]), 0.0);
    }

    #[test]
    fn quantiles_interpolate_between_neighbours() {
        let values = [1.0, 2.0, 3.0, 4.0];
        assert!((quantile(&values, 0.0).unwrap() - 1.0).abs() < 1e-12);
        assert!((quantile(&values, 1.0).unwrap() - 4.0).abs() < 1e-12);
        assert!((quantile(&values, 0.5).unwrap() - 2.5).abs() < 1e-12);
        assert!(quantile(&values, f64::NAN).unwrap().is_nan());
        assert_eq!(quantile(&values, -0.1).unwrap(), f64::NEG_INFINITY);
        assert_eq!(quantile(&values, 1.1).unwrap(), f64::INFINITY);
    }

    #[test]
    fn reducing_an_empty_group_yields_nothing() {
        assert!(reduce(&AggregateOp::Sum, &[]).unwrap().is_none());
    }

    #[test]
    fn min_and_max_ignore_nan_unless_everything_is_nan() {
        assert_eq!(reduce(&AggregateOp::Min, &[f64::NAN, 2.0]).unwrap(), Some(2.0));
        assert_eq!(reduce(&AggregateOp::Max, &[f64::NAN, 2.0]).unwrap(), Some(2.0));
        assert!(reduce(&AggregateOp::Min, &[f64::NAN]).unwrap().unwrap().is_nan());
        // sum propagates NaN, like Prometheus.
        assert!(reduce(&AggregateOp::Sum, &[f64::NAN, 1.0])
            .unwrap()
            .unwrap()
            .is_nan());
    }

    #[test]
    fn count_and_group_are_constant_per_group() {
        assert_eq!(reduce(&AggregateOp::Count, &[5.0, 6.0, 7.0]).unwrap(), Some(3.0));
        assert_eq!(reduce(&AggregateOp::Group, &[5.0, 6.0]).unwrap(), Some(1.0));
    }
}
