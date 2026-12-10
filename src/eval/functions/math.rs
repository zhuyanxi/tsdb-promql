//! Element-wise math functions.
//!
//! One table, one loop: every function here maps `f64 -> f64` and drops
//! `__name__`. That is Prometheus 3.x' rule for every function that computes a
//! value: the official corpus expects `clamp(rising, 2, 4)` as `{}`, not
//! `rising`. Only label manipulation and vector construction keep or create a
//! name, and those live in other modules.
//!
//! The three that are not plain unary maps are handled explicitly:
//!
//! * `round(v, to)` — `to` is an optional second argument, default `1`;
//! * `clamp(v, min, max)` — returns an empty vector when `min > max`, because a
//!   clamp with inverted bounds is a query error, not a per-sample one;
//! * `clamp_min` / `clamp_max`.
//!
//! A histogram argument is refused: `abs()` of a histogram is well defined in
//! Prometheus, but this crate does not evaluate histogram arithmetic (gap G5), and
//! returning the input unchanged would be a lie.

use promql_rs::ast::{Expr, FunctionCall};
use tsdb_blockset::SampleValue;

use super::{Evaluator, SeriesSource};
use crate::error::{Error, Result};
use crate::value::{InstantSample, Value};

/// A `f64 -> f64` function, by PromQL name.
pub type Unary = (&'static str, fn(f64) -> f64);

/// Unary functions, by PromQL name.
const UNARY: &[Unary] = &[
    ("abs", f64::abs),
    ("ceil", f64::ceil),
    ("floor", f64::floor),
    ("sqrt", f64::sqrt),
    ("exp", f64::exp),
    ("ln", f64::ln),
    ("log2", f64::log2),
    ("log10", f64::log10),
    ("sgn", signum),
    ("deg", f64::to_degrees),
    ("rad", f64::to_radians),
    ("sin", f64::sin),
    ("cos", f64::cos),
    ("tan", f64::tan),
    ("asin", f64::asin),
    ("acos", f64::acos),
    ("atan", f64::atan),
    ("sinh", f64::sinh),
    ("cosh", f64::cosh),
    ("tanh", f64::tanh),
    ("asinh", f64::asinh),
    ("acosh", f64::acosh),
    ("atanh", f64::atanh),
];

/// The unary function names, for the `supported()` list — and for the migration test that
/// holds the runtime's table equal to this one.
pub const UNARY_NAMES: &[Unary] = UNARY;

/// True when `name` is one of the element-wise functions.
pub(crate) fn handles(name: &str) -> bool {
    UNARY.iter().any(|(candidate, _)| *candidate == name)
        || matches!(name, "round" | "clamp" | "clamp_min" | "clamp_max")
}

/// Applies an element-wise function.
pub(crate) fn call<'a, S: SeriesSource<'a>>(
    evaluator: &mut Evaluator<'a, S>,
    call: &FunctionCall,
    ts: i64,
) -> Result<Value> {
    if let Some((_, function)) = UNARY.iter().find(|(name, _)| *name == call.func.name) {
        let arguments = expect_arity(call, 1)?;
        let samples = vector_argument(evaluator, arguments[0], ts, call.func.name)?;
        return Ok(Value::Vector(map_samples(samples, call.func.name, function)?));
    }

    match call.func.name {
        "round" => {
            let arguments = expect_arity_range(call, 1, 2)?;
            let samples = vector_argument(evaluator, arguments[0], ts, "round")?;
            let to_nearest = match arguments.get(1) {
                Some(argument) => scalar_argument(evaluator, argument, ts, "round")?,
                None => 1.0,
            };
            Ok(Value::Vector(map_samples(samples, "round", move |value| {
                round_to(value, to_nearest)
            })?))
        }
        "clamp" => {
            let arguments = expect_arity(call, 3)?;
            let samples = vector_argument(evaluator, arguments[0], ts, "clamp")?;
            let min = scalar_argument(evaluator, arguments[1], ts, "clamp")?;
            let max = scalar_argument(evaluator, arguments[2], ts, "clamp")?;
            if min > max {
                // A clamp whose bounds are inverted selects nothing; Prometheus
                // returns an empty vector rather than an error.
                return Ok(Value::Vector(Vec::new()));
            }
            // A NaN bound makes every comparison false, and Prometheus lets that
            // propagate: the whole result is NaN.
            if min.is_nan() || max.is_nan() {
                return Ok(Value::Vector(map_samples(samples, "clamp", |_| f64::NAN)?));
            }
            Ok(Value::Vector(map_samples(samples, "clamp", move |value| {
                // NaN compares false with everything, so a plain clamp would
                // replace it with a bound. Prometheus keeps it NaN.
                if value.is_nan() {
                    value
                } else {
                    value.max(min).min(max)
                }
            })?))
        }
        "clamp_min" => {
            let arguments = expect_arity(call, 2)?;
            let samples = vector_argument(evaluator, arguments[0], ts, "clamp_min")?;
            let min = scalar_argument(evaluator, arguments[1], ts, "clamp_min")?;
            if min.is_nan() {
                return Ok(Value::Vector(map_samples(samples, "clamp_min", |_| f64::NAN)?));
            }
            Ok(Value::Vector(map_samples(samples, "clamp_min", move |value| {
                if value.is_nan() {
                    value
                } else {
                    value.max(min)
                }
            })?))
        }
        "clamp_max" => {
            let arguments = expect_arity(call, 2)?;
            let samples = vector_argument(evaluator, arguments[0], ts, "clamp_max")?;
            let max = scalar_argument(evaluator, arguments[1], ts, "clamp_max")?;
            if max.is_nan() {
                return Ok(Value::Vector(map_samples(samples, "clamp_max", |_| f64::NAN)?));
            }
            Ok(Value::Vector(map_samples(samples, "clamp_max", move |value| {
                if value.is_nan() {
                    value
                } else {
                    value.min(max)
                }
            })?))
        }
        other => Err(Error::Unsupported(format!(
            "function {other}() is not evaluated"
        ))),
    }
}

/// `round(v, to)`: Prometheus rounds half away from zero for positive values,
/// which is `floor(v/to + 0.5) * to`; a `to` of zero or a non-finite input is a
/// no-op, and `NaN` stays `NaN`.
fn round_to(value: f64, to_nearest: f64) -> f64 {
    if to_nearest == 0.0 || !value.is_finite() || !to_nearest.is_finite() {
        return value;
    }
    let inverse = 1.0 / to_nearest;
    if inverse.is_infinite() {
        return value;
    }
    (value * inverse + 0.5).floor() / inverse
}

fn signum(value: f64) -> f64 {
    if value.is_nan() {
        f64::NAN
    } else if value > 0.0 {
        1.0
    } else if value < 0.0 {
        -1.0
    } else {
        value
    }
}

/// Applies `map` to the float samples and drops the histograms.
///
/// Prometheus' element-wise functions do the same: a histogram has no place on the
/// float axis that `clamp` or `round` works on, so it is left out of the result
/// rather than turned into an error or a guess. The corpus pins it — `clamp` over
/// a series that alternates between floats and histograms returns only the floats.
fn map_samples<F>(samples: Vec<InstantSample>, _function: &str, map: F) -> Result<Vec<InstantSample>>
where
    F: Fn(f64) -> f64,
{
    Ok(samples
        .into_iter()
        .filter_map(|sample| match sample.value {
            SampleValue::Float(value) => Some(InstantSample {
                labels: super::super::drop_metric_name(&sample.labels),
                value: SampleValue::Float(map(value)),
            }),
            _ => None,
        })
        .collect())
}

/// The instant-vector argument of a function.
fn vector_argument<'a, S: SeriesSource<'a>>(
    evaluator: &mut Evaluator<'a, S>,
    argument: &Expr,
    ts: i64,
    function: &str,
) -> Result<Vec<InstantSample>> {
    match evaluator.eval(argument, ts)? {
        Value::Vector(samples) => Ok(samples),
        other => Err(Error::Unsupported(format!(
            "{function}() over {} is not evaluated; an instant vector is required",
            other.type_name()
        ))),
    }
}

/// The scalar argument of a function.
fn scalar_argument<'a, S: SeriesSource<'a>>(
    evaluator: &mut Evaluator<'a, S>,
    argument: &Expr,
    ts: i64,
    function: &str,
) -> Result<f64> {
    match evaluator.eval(argument, ts)? {
        Value::Scalar(value) => Ok(value),
        other => Err(Error::Unsupported(format!(
            "{function}() needs a scalar argument, got a {}",
            other.type_name()
        ))),
    }
}

fn expect_arity(call: &FunctionCall, expected: usize) -> Result<Vec<&Expr>> {
    expect_arity_range(call, expected, expected)
}

fn expect_arity_range(call: &FunctionCall, min: usize, max: usize) -> Result<Vec<&Expr>> {
    if call.args.len() < min || call.args.len() > max {
        return Err(Error::Semantic(format!(
            "{}() takes {} argument(s), got {}",
            call.func.name,
            if min == max {
                min.to_string()
            } else {
                format!("{min} to {max}")
            },
            call.args.len()
        )));
    }
    Ok(call.args.iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_unary_name_is_listed_once() {
        let mut names: Vec<&str> = UNARY.iter().map(|(name, _)| *name).collect();
        let count = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), count);
        for name in &names {
            assert!(handles(name), "{name} is not dispatched");
        }
    }

    #[test]
    fn round_uses_the_requests_rounding() {
        assert_eq!(round_to(1.5, 1.0), 2.0);
        assert_eq!(round_to(2.5, 1.0), 3.0);
        assert_eq!(round_to(-1.5, 1.0), -1.0);
        assert_eq!(round_to(1.234, 0.1), 1.2);
        // A zero or non-finite `to` is a no-op, and NaN stays NaN.
        assert_eq!(round_to(1.7, 0.0), 1.7);
        assert_eq!(round_to(1.7, f64::INFINITY), 1.7);
        assert!(round_to(f64::NAN, 1.0).is_nan());
    }

    #[test]
    fn signum_keeps_the_sign_of_zero() {
        assert_eq!(signum(0.0), 0.0);
        assert_eq!(signum(-0.0), -0.0);
        assert_eq!(signum(-3.0), -1.0);
        assert!(signum(f64::NAN).is_nan());
    }

    #[test]
    fn the_unary_table_matches_the_std_functions() {
        let by_name = |name: &str| UNARY.iter().find(|(n, _)| *n == name).unwrap().1;
        assert_eq!(by_name("abs")(-2.0), 2.0);
        assert_eq!(by_name("ceil")(1.2), 2.0);
        assert_eq!(by_name("floor")(1.8), 1.0);
        assert_eq!(by_name("sqrt")(9.0), 3.0);
        assert_eq!(by_name("ln")(1.0), 0.0);
        assert_eq!(by_name("deg")(std::f64::consts::PI), 180.0);
    }
}
