//! Aggregation rules: what the parameter must be, and what the result keeps.
//!
//! Two things about an aggregation are decidable without any data:
//!
//! * **the parameter's type** — `topk(5, x)` takes a scalar, `count_values("code", x)`
//!   takes a *string* that has to be a usable label name;
//! * **whether the metric name survives** — it does only when the grouping names it,
//!   `sum by (__name__) (x)`. `sum(x)` and `sum without (job) (x)` both drop it, because
//!   the result is no longer one series of that metric.
//!
//! # What is *not* an error
//!
//! `quantile(1.5, x)` looks wrong and is not: Prometheus answers `+Inf` (and warns), and
//! the corpus shows `histogram_quantile(-1, …)` expecting `-Inf` with a warning. Rejecting
//! it would refuse a query upstream answers, so the range is left alone. The story's
//! acceptance criterion said otherwise and was corrected.
//!
//! A NaN parameter is different: `topk(NaN, x)` is an evaluation error upstream
//! (`Parameter value is NaN`), so a *constant* NaN is refused here, at analysis time.
//! A non-constant parameter — `topk(scalar(foo), x)` — can only be judged when it is
//! evaluated, and that stays the evaluator's job.

use crate::error::{Error, Result};
use crate::semantics::signatures::Signatures;
use crate::semantics::types::{self, Type};
use crate::syntax::expr::{AggregateExpr, AggregateOp, Expr, ExprKind, Grouping};
use crate::syntax::ValueType;

/// Checks an aggregation's parameter and grouping.
///
/// The inner expression's type is checked by [`types::infer`], which every caller runs
/// first; this only adds the rules that are about the aggregation itself.
///
/// # Errors
///
/// [`Error::Semantic`] when the parameter is the wrong type, is a constant NaN where that
/// is an error, or names a label that could not exist.
pub fn validate(aggregate: &AggregateExpr, signatures: &Signatures) -> Result<()> {
    validate_grouping(&aggregate.grouping)?;

    let Some(param) = &aggregate.param else {
        return Ok(());
    };
    let param_type = types::infer(param, signatures)?;

    // `count_values` takes the label name to write counts into; the rest take numbers.
    let expected = if aggregate.op == AggregateOp::CountValues {
        ValueType::String
    } else {
        ValueType::Scalar
    };
    if param_type.value != expected {
        return Err(Error::Semantic(format!(
            "{}() needs a {expected} parameter, found {}",
            aggregate.op.as_str(),
            param_type.value
        )));
    }

    if aggregate.op == AggregateOp::CountValues {
        // The parameter *is* a label name, so it has to pass the same rule every other
        // label name does — `count_values("a\xc5z", v)` is in the corpus as a failure.
        if let Some(name) = literal_string(param) {
            crate::semantics::labels::validate_label_name(name)?;
        }
    }

    if let Some(value) = literal_number(param) {
        if value.is_nan() && rejects_nan(aggregate.op) {
            return Err(Error::Semantic("Parameter value is NaN".into()));
        }
    }

    Ok(())
}

/// True when the aggregation's result keeps `__name__`.
///
/// Only `by (__name__)` does: the name becomes a group label rather than a metric name,
/// which is what `sum by (__name__) (x)` is for. `without (__name__)` removes it like any
/// other unlisted label.
pub fn keeps_metric_name(grouping: &Grouping) -> bool {
    !grouping.without && grouping.labels.iter().any(|label| label == "__name__")
}

fn validate_grouping(grouping: &Grouping) -> Result<()> {
    for label in &grouping.labels {
        crate::semantics::labels::validate_label_name(label)?;
    }
    // A label may appear once; `by (a, a)` is a typo, not a request.
    crate::semantics::labels::check_unique(grouping.labels.iter().map(String::as_str))
}

/// The operators whose NaN parameter is an error rather than a value.
///
/// `topk`/`bottomk`/`limitk`/`limit_ratio` choose a number of series, and NaN is not a
/// number of series. The corpus pins all four (`Parameter value is NaN`).
fn rejects_nan(op: AggregateOp) -> bool {
    matches!(
        op,
        AggregateOp::Topk | AggregateOp::Bottomk | AggregateOp::LimitK | AggregateOp::LimitRatio
    )
}

fn literal_number(expr: &Expr) -> Option<f64> {
    match &unparenthesised(expr).kind {
        ExprKind::Number(value) => Some(*value),
        _ => None,
    }
}

fn literal_string(expr: &Expr) -> Option<&str> {
    match &unparenthesised(expr).kind {
        ExprKind::String(value) => Some(value.as_str()),
        _ => None,
    }
}

fn unparenthesised(expr: &Expr) -> &Expr {
    expr.unparenthesised()
}

/// The type an aggregation produces, with the sample kind of its input.
///
/// Always an instant vector: an aggregation answers one series per group. The sample kind
/// comes from the input, because `sum` over histograms is a histogram sum.
pub fn result_type(aggregate: &AggregateExpr, signatures: &Signatures) -> Result<Type> {
    let inner = types::infer(&aggregate.expr, signatures)?;
    let sample = inner.sample.unwrap_or(types::SampleType::Float);
    Ok(Type {
        value: ValueType::InstantVector,
        sample: Some(sample),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantics::signatures::standard;
    use crate::syntax::parser::parse;

    fn validate_text(input: &str) -> Result<()> {
        let expr = parse(input).expect("parses");
        let ExprKind::Aggregate(aggregate) = &expr.kind else {
            panic!("expected an aggregate: {input}");
        };
        // The type rules run first, as `analyze` does.
        types::infer(&expr, standard())?;
        validate(aggregate, standard())
    }

    fn error_of(input: &str) -> Error {
        validate_text(input).expect_err(input)
    }

    #[test]
    fn a_well_formed_aggregation_passes() {
        for input in [
            "sum(x)",
            "sum by (job) (x)",
            "sum without (instance) (x)",
            "topk(5, x)",
            "bottomk(3, x)",
            r#"count_values("code", x)"#,
            "quantile(0.9, x)",
        ] {
            assert!(validate_text(input).is_ok(), "{input}");
        }
    }

    #[test]
    fn a_nan_parameter_is_the_error_upstream_reports() {
        // The corpus: `topk(NaN, non_existent)` expects `fail msg: Parameter value is NaN`.
        for input in ["topk(NaN, x)", "bottomk(NaN, x)", "limitk(NaN, x)", "limit_ratio(NaN, x)"] {
            let error = error_of(input);
            assert_eq!(error.to_string(), "invalid query: Parameter value is NaN", "{input}");
        }
    }

    #[test]
    fn a_quantile_outside_the_unit_interval_is_not_an_error() {
        // Prometheus answers +Inf and warns; the corpus has `histogram_quantile(-1, …)`
        // expecting `-Inf`. The story said this was an error, and the story was wrong.
        assert!(validate_text("quantile(1.5, x)").is_ok());
        assert!(validate_text("quantile(-0.5, x)").is_ok());
        assert!(validate_text("quantile(NaN, x)").is_ok(), "NaN quantile answers NaN");
    }

    #[test]
    fn count_values_takes_a_label_name_not_a_number() {
        let error = error_of(r#"count_values(5, x)"#);
        assert!(error.to_string().contains("needs a string parameter"), "{error}");

        let error = error_of(r#"count_values("a-b", x)"#);
        assert!(error.to_string().contains("not allowed"), "{error}");
    }

    #[test]
    fn a_grouping_label_must_be_a_usable_name() {
        // The parser accepts a quoted name; the rule that judges names runs here.
        let error = error_of("sum by (\"a b\") (x)");
        assert!(error.to_string().contains("not allowed"), "{error}");

        let error = error_of("sum by (job, job) (x)");
        assert!(error.to_string().contains("more than once"), "{error}");
    }

    #[test]
    fn only_by_name_keeps_the_metric_name() {
        let by_name = parse("sum by (__name__) (x)").expect("parses");
        let ExprKind::Aggregate(aggregate) = &by_name.kind else {
            panic!("expected an aggregate");
        };
        assert!(keeps_metric_name(&aggregate.grouping));

        for text in ["sum(x)", "sum by (job) (x)", "sum without (__name__) (x)"] {
            let expr = parse(text).expect("parses");
            let ExprKind::Aggregate(aggregate) = &expr.kind else {
                panic!("expected an aggregate");
            };
            assert!(!keeps_metric_name(&aggregate.grouping), "{text}");
        }
    }

    #[test]
    fn the_result_carries_the_input_sample_kind() {
        let expr = parse("sum by (job) (x)").expect("parses");
        let ExprKind::Aggregate(aggregate) = &expr.kind else {
            panic!("expected an aggregate");
        };
        let ty = result_type(aggregate, standard()).expect("a type");
        assert_eq!(ty.value, ValueType::InstantVector);
        assert_eq!(ty.sample, Some(types::SampleType::Float));
    }

    #[test]
    fn a_hundred_groupings_validate_quickly() {
        let start = std::time::Instant::now();
        for index in 0..100 {
            let text = format!("sum by (label_{index}) (x)");
            assert!(validate_text(&text).is_ok());
        }
        let elapsed = start.elapsed();
        // Parsing dominates, and the budget is generous: the check itself is a few
        // string comparisons.
        assert!(
            elapsed < std::time::Duration::from_millis(50),
            "100 aggregations took {elapsed:?}"
        );
    }
}
