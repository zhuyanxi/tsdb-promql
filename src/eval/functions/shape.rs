//! Functions that change the *shape* of a vector rather than its values.
//!
//! * `absent(v)` — one synthetic series when nothing matched;
//! * `scalar(v)` — a scalar from a single-sample vector;
//! * `vector(s)` — a one-sample vector from a scalar;
//! * `sort(v)` / `sort_desc(v)` — ordering.
//!
//! `absent()` is the interesting one: its whole purpose is to turn "no data" into
//! an alertable "one", so it must derive its labels from the selector. Prometheus
//! copies the equality matchers (`job="api"`) and drops everything else, which is
//! what lets an alert say *which* target is missing. A non-selector argument gets
//! no labels, because there is nothing to copy.

use promql_rs::ast::{Expr, FunctionCall, MatchOp};
use tsdb_blockset::Labels;

use super::{Evaluator, SeriesSource};
use crate::error::{Error, Result};
use crate::value::{InstantSample, Value};

/// True when `name` is handled here.
pub(crate) fn handles(name: &str) -> bool {
    matches!(name, "absent" | "scalar" | "vector" | "sort" | "sort_desc")
}

/// Applies one of the shape functions.
pub(crate) fn call<'a, S: SeriesSource<'a>>(
    evaluator: &mut Evaluator<'a, S>,
    call: &FunctionCall,
    ts: i64,
) -> Result<Value> {
    match call.func.name {
        "absent" => absent(evaluator, call, ts),
        "scalar" => scalar(evaluator, call, ts),
        "vector" => vector(evaluator, call, ts),
        "sort" => sort(evaluator, call, ts, false),
        "sort_desc" => sort(evaluator, call, ts, true),
        other => Err(Error::Unsupported(format!(
            "function {other}() is not evaluated"
        ))),
    }
}

fn absent<'a, S: SeriesSource<'a>>(
    evaluator: &mut Evaluator<'a, S>,
    call: &FunctionCall,
    ts: i64,
) -> Result<Value> {
    let Some(argument) = call.args.first() else {
        return Err(Error::InvalidQuery(
            "absent() takes one argument".into(),
        ));
    };
    match evaluator.eval(argument, ts)? {
        Value::Vector(samples) if samples.is_empty() => {
            // The labels come from the selector's equality matchers, so an alert
            // can name what is missing.
            let labels = equality_labels(argument, ts);
            Ok(Value::Vector(vec![InstantSample::float(labels, 1.0)]))
        }
        Value::Vector(_) => Ok(Value::Vector(Vec::new())),
        other => Err(Error::Unsupported(format!(
            "absent() over {} is not evaluated; an instant vector is required",
            other.type_name()
        ))),
    }
}

/// The `label="value"` matchers of a vector selector, as a label set.
///
/// `__name__` is excluded: `absent(up{job="api"})` yields `{job="api"}`, not a
/// series pretending to be `up`.
fn equality_labels(argument: &Expr, _ts: i64) -> Labels {
    let Expr::VectorSelector(selector) = argument else {
        return Labels::empty();
    };
    let mut pairs: Vec<(String, String)> = Vec::new();
    for matcher in &selector.label_matchers {
        if matcher.op != MatchOp::Equal {
            continue;
        }
        // `__name__` is not a label an alert should carry, and `__`-prefixed
        // labels are metadata Prometheus does not return at all.
        if matcher.name.starts_with("__") {
            continue;
        }
        // A label named twice (`job="a", job="b"`) cannot become one label set;
        // Prometheus drops it rather than picking a winner.
        if selector
            .label_matchers
            .iter()
            .filter(|other| other.name == matcher.name)
            .count()
            > 1
        {
            continue;
        }
        pairs.push((matcher.name.clone(), matcher.value.clone()));
    }
    Labels::from_pairs(pairs).unwrap_or_else(|_| Labels::empty())
}

fn scalar<'a, S: SeriesSource<'a>>(
    evaluator: &mut Evaluator<'a, S>,
    call: &FunctionCall,
    ts: i64,
) -> Result<Value> {
    let Some(argument) = call.args.first() else {
        return Err(Error::InvalidQuery("scalar() takes one argument".into()));
    };
    match evaluator.eval(argument, ts)? {
        Value::Scalar(value) => Ok(Value::Scalar(value)),
        // `scalar()` looks only at float samples: a histogram is not a value it
        // can report, so a vector with one float and one histogram still yields
        // that float. With zero or two floats the answer is NaN, so a dashboard
        // shows "no value" rather than an error.
        Value::Vector(samples) => {
            let mut floats = samples
                .iter()
                .filter_map(|sample| sample.as_float());
            match (floats.next(), floats.next()) {
                (Some(value), None) => Ok(Value::Scalar(value)),
                _ => Ok(Value::Scalar(f64::NAN)),
            }
        }
        other => Err(Error::Unsupported(format!(
            "scalar() over {} is not evaluated",
            other.type_name()
        ))),
    }
}

fn vector<'a, S: SeriesSource<'a>>(
    evaluator: &mut Evaluator<'a, S>,
    call: &FunctionCall,
    ts: i64,
) -> Result<Value> {
    let Some(argument) = call.args.first() else {
        return Err(Error::InvalidQuery("vector() takes one argument".into()));
    };
    match evaluator.eval(argument, ts)? {
        Value::Scalar(value) => Ok(Value::Vector(vec![InstantSample::float(
            Labels::empty(),
            value,
        )])),
        other => Err(Error::Unsupported(format!(
            "vector() over {} is not evaluated; a scalar is required",
            other.type_name()
        ))),
    }
}

fn sort<'a, S: SeriesSource<'a>>(
    evaluator: &mut Evaluator<'a, S>,
    call: &FunctionCall,
    ts: i64,
    descending: bool,
) -> Result<Value> {
    let Some(argument) = call.args.first() else {
        return Err(Error::InvalidQuery(format!(
            "{}() takes one argument",
            call.func.name
        )));
    };
    let mut samples = match evaluator.eval(argument, ts)? {
        Value::Vector(samples) => samples,
        other => {
            return Err(Error::Unsupported(format!(
                "{}() over {} is not evaluated; an instant vector is required",
                call.func.name,
                other.type_name()
            )))
        }
    };
    samples.sort_by(|left, right| {
        let left = left.as_float().unwrap_or(f64::NAN);
        let right = right.as_float().unwrap_or(f64::NAN);
        let order = left
            .partial_cmp(&right)
            .unwrap_or(std::cmp::Ordering::Equal);
        if descending {
            order.reverse()
        } else {
            order
        }
    });
    Ok(Value::Vector(samples))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::parse_expression;

    #[test]
    fn equality_matchers_become_absent_labels() {
        let expr = parse_expression(r#"up{job="api", instance=~"a.*", zone="eu"}"#).unwrap();
        let labels = equality_labels(&expr, 0);
        assert_eq!(labels.get("job"), Some("api"));
        assert_eq!(labels.get("zone"), Some("eu"));
        // A regex matcher cannot be turned into a single value, and the name is
        // not a label the alert should carry.
        assert_eq!(labels.get("instance"), None);
        assert_eq!(labels.metric_name(), None);
    }

    #[test]
    fn a_non_selector_argument_gives_no_labels() {
        let expr = parse_expression("rate(up[5m])").unwrap();
        assert!(equality_labels(&expr, 0).is_empty());
    }
}
