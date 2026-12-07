//! The type domain and the inference rules.
//!
//! Two axes, because PromQL has two: what an expression *is* (scalar, instant vector,
//! range vector, string) and what a sample *holds* (float, integer histogram, float
//! histogram). Prometheus conflates them less than it looks — its `ValueType` and
//! `SampleType` are separate types for the same reason: `rate(x[5m])` is a vector either
//! way, but a histogram cannot be divided into one.
//!
//! # What syntax can and cannot decide
//!
//! A selector's sample kind is a property of the *data*, not of the text: `up` may hold
//! floats today and histograms tomorrow. Inference therefore types a selector as
//! [`SampleType::Float`] — the shape every operator accepts — and the storage layer
//! replaces it with the truth when the series are read (TSDB-57/58). A type checker that
//! guessed otherwise would reject queries that are in fact valid.
//!
//! # What the rules reject
//!
//! These are the errors upstream's *parser* reports and this crate's analyzer reports
//! instead; they are the reason a query like `1 and 1` is invalid:
//!
//! * a set operator (`and`, `or`, `unless`) needs instant vectors on both sides;
//! * a comparison between two scalars needs `bool` — otherwise there is nothing to
//!   filter;
//! * `group_left`/`group_right` and `bool` do not apply to set operators;
//! * unary `+`/`-` applies to scalars and vectors, not to strings or range vectors;
//! * arithmetic on a string or a range vector is a type error, not a runtime surprise.

use std::fmt;

use crate::error::{Error, Result};
use crate::semantics::signatures::{self, Signatures};
use crate::syntax::expr::{BinaryOp, ExprKind, UnaryOp};
use crate::syntax::matcher::Selector;
use crate::syntax::{Expr, ValueType};

/// What a sample holds.
///
/// The distinction that makes histograms work: an integer histogram's counts are `u64`
/// and must not pass through `f64` (TSDB-17's round-trip tests exist because of that).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleType {
    /// An ordinary `f64` sample.
    Float,
    /// A native histogram with integer counts.
    IntHistogram,
    /// A native histogram with float counts.
    FloatHistogram,
}

impl SampleType {
    /// True when the sample can be used in arithmetic.
    pub const fn is_float(&self) -> bool {
        matches!(self, SampleType::Float)
    }

    /// The name Prometheus uses in its documentation.
    pub const fn as_str(&self) -> &'static str {
        match self {
            SampleType::Float => "float",
            SampleType::IntHistogram => "int histogram",
            SampleType::FloatHistogram => "float histogram",
        }
    }
}

/// A value type and, for vectors and matrices, the sample kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Type {
    /// Scalar, instant vector, range vector or string.
    pub value: ValueType,
    /// The sample kind, when the value has samples.
    pub sample: Option<SampleType>,
}

impl Type {
    /// A scalar.
    pub const fn scalar() -> Self {
        Self {
            value: ValueType::Scalar,
            sample: None,
        }
    }

    /// A string.
    pub const fn string() -> Self {
        Self {
            value: ValueType::String,
            sample: None,
        }
    }

    /// An instant vector of float samples.
    pub const fn vector() -> Self {
        Self {
            value: ValueType::InstantVector,
            sample: Some(SampleType::Float),
        }
    }

    /// A range vector of float samples.
    pub const fn matrix() -> Self {
        Self {
            value: ValueType::RangeVector,
            sample: Some(SampleType::Float),
        }
    }

    /// True for scalars and instant vectors, the two types arithmetic accepts.
    pub const fn is_numeric(&self) -> bool {
        matches!(self.value, ValueType::Scalar | ValueType::InstantVector)
    }

    /// True for instant vectors.
    pub const fn is_vector(&self) -> bool {
        matches!(self.value, ValueType::InstantVector)
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.value, self.sample) {
            (value, Some(sample)) => write!(f, "{value}<{}>", sample.as_str()),
            (value, None) => write!(f, "{value}"),
        }
    }
}

/// How deep inference may recurse before refusing.
///
/// A long `a + b + c + …` chain is legal and builds a left-deep tree, so the guard is
/// not about pathological input: it is about answering with an error instead of taking
/// the caller's stack down. Prometheus recurses here without a limit.
pub const MAX_TYPE_DEPTH: usize = 256;

/// Infers the type of an expression.
///
/// # Errors
///
/// [`Error::Semantic`] for a type error, and [`Error::Unsupported`] for a function the
/// signature table does not know yet — while the table is incomplete, a missing name
/// means "not described yet" (TSDB-28) rather than "does not exist".
pub fn infer(expr: &Expr, signatures: &Signatures) -> Result<Type> {
    infer_at(expr, signatures, 0)
}

fn infer_at(expr: &Expr, signatures: &Signatures, depth: usize) -> Result<Type> {
    if depth > MAX_TYPE_DEPTH {
        return Err(type_error(format!(
            "the expression is more than {MAX_TYPE_DEPTH} levels deep to type"
        )));
    }
    let depth = depth + 1;
    match &expr.kind {
        ExprKind::Number(_) | ExprKind::Duration(_) => Ok(Type::scalar()),
        ExprKind::String(_) => Ok(Type::string()),
        ExprKind::VectorSelector(_) => Ok(Type::vector()),
        ExprKind::Matrix(_) => Ok(Type::matrix()),
        ExprKind::Subquery(_) => Ok(Type::matrix()),
        ExprKind::Paren(inner) => infer_at(inner, signatures, depth),
        ExprKind::Error => Err(Error::Semantic(
            "the expression contains a node the parser could not build".into(),
        )),
        ExprKind::Placeholder(text) => Err(Error::Unsupported(format!(
            "the type of the placeholder expression {text:?} is unknown (Jira TSDB-27)"
        ))),
        ExprKind::Modified(modified) => infer_at(&modified.expr, signatures, depth),
        ExprKind::Aggregate(aggregate) => {
            let inner = infer_at(&aggregate.expr, signatures, depth)?;
            if !inner.is_vector() {
                return Err(type_error(format!(
                    "{}() aggregates instant vectors, not {inner}",
                    aggregate.op.as_str()
                )));
            }
            Ok(Type::vector())
        }
        ExprKind::Unary(unary) => {
            let operand = infer_at(&unary.expr, signatures, depth)?;
            match unary.op {
                UnaryOp::Plus | UnaryOp::Minus if operand.is_numeric() => Ok(operand),
                UnaryOp::Plus | UnaryOp::Minus => Err(type_error(format!(
                    "unary `{}` applies to scalars and instant vectors, not {operand}",
                    unary.op.as_str()
                ))),
            }
        }
        ExprKind::Binary(binary) => {
            let lhs = infer_at(&binary.lhs, signatures, depth)?;
            let rhs = infer_at(&binary.rhs, signatures, depth)?;
            binary_type(binary.op, binary.return_bool, &binary.matching, lhs, rhs)
        }
        ExprKind::Call(call) => infer_call(call, signatures, depth),
    }
}

fn infer_call(
    call: &crate::syntax::expr::Call,
    signatures: &Signatures,
    depth: usize,
) -> Result<Type> {
    let Some(signature) = signatures.lookup(&call.func) else {
        if signatures.is_complete() {
            return Err(type_error(format!(
                "unknown function {:?}",
                call.func
            )));
        }
        // The table is still being filled in (TSDB-28); a name it does not have is a
        // gap, not a mistake by the caller.
        return Err(Error::Unsupported(format!(
            "the signature of {:?} is not in the table yet (Jira TSDB-28)",
            call.func
        )));
    };

    signature.check_arity(&call.func, call.args.len())?;
    let mut actual = Vec::with_capacity(call.args.len());
    for argument in &call.args {
        actual.push(infer_at(argument, signatures, depth)?.value);
    }
    signature.check_arguments(&call.func, &actual)?;
    check_special_arguments(call)?;
    Ok(match signature.result {
        ValueType::Scalar => Type::scalar(),
        ValueType::InstantVector => Type::vector(),
        ValueType::RangeVector => Type::matrix(),
        ValueType::String => Type::string(),
    })
}

/// The argument rules that are about shape rather than type.
///
/// Only `info()` has one today, and upstream enforces it in `checkAST`: the optional
/// second argument must be *label selectors*, not an arbitrary vector — `info(v, {a="b"} == 1)`
/// is rejected because a computed vector has no labels it could add. Without this rule the
/// signature alone accepts two expressions upstream refuses.
fn check_special_arguments(call: &crate::syntax::expr::Call) -> Result<()> {
    if !call.func.eq_ignore_ascii_case("info") || call.args.len() < 2 {
        return Ok(());
    }
    let selector = match &call.args[1].kind {
        ExprKind::VectorSelector(selector) => selector,
        _ => {
            return Err(type_error(
                "info() takes label selectors as its second argument, not an expression",
            ))
        }
    };
    if selector.metric_name().is_some() {
        return Err(type_error(
            "info()'s second argument must be label selectors only, not a metric name",
        ));
    }
    if selector.matchers.is_empty() {
        return Err(type_error(
            "info()'s second argument needs at least one label matcher",
        ));
    }
    Ok(())
}

fn binary_type(
    op: BinaryOp,
    return_bool: bool,
    matching: &crate::syntax::expr::VectorMatching,
    lhs: Type,
    rhs: Type,
) -> Result<Type> {
    if op.is_set_operator() {
        if !lhs.is_vector() || !rhs.is_vector() {
            return Err(type_error(format!(
                "`{}` needs instant vectors on both sides, found {lhs} and {rhs}",
                op.as_str()
            )));
        }
        if matching.card != crate::syntax::expr::Cardinality::OneToOne {
            return Err(type_error(format!(
                "`group_left`/`group_right` do not apply to `{}`",
                op.as_str()
            )));
        }
        if return_bool {
            return Err(type_error(format!(
                "`bool` does not apply to `{}`",
                op.as_str()
            )));
        }
        return Ok(Type::vector());
    }

    if !lhs.is_numeric() || !rhs.is_numeric() {
        return Err(type_error(format!(
            "`{}` needs scalars or instant vectors, found {lhs} and {rhs}",
            op.as_str()
        )));
    }

    let comparison = op.is_comparison();
    if comparison && lhs.value == ValueType::Scalar && rhs.value == ValueType::Scalar && !return_bool {
        return Err(type_error(format!(
            "comparison `{}` between two scalars needs `bool`: without it there is \
             nothing to filter",
            op.as_str()
        )));
    }

    Ok(if lhs.value == ValueType::Scalar && rhs.value == ValueType::Scalar {
        Type::scalar()
    } else {
        Type::vector()
    })
}

fn type_error(message: impl Into<String>) -> Error {
    Error::Semantic(message.into())
}

/// The type of a selector, for callers that have one but no expression.
pub fn selector_type(_selector: &Selector) -> Type {
    // A selector is an instant vector; its sample kind is a property of the data.
    Type::vector()
}

/// The type of every expression in the tree, for explain output and tests.
///
/// Stops at the first error: a partial list of types for a half-typed tree is not
/// something a caller can act on.
pub fn infer_all(expr: &Expr, signatures: &Signatures) -> Result<Vec<(String, Type)>> {
    let mut out = Vec::new();
    collect(expr, signatures, &mut out)?;
    Ok(out)
}

fn collect(expr: &Expr, signatures: &Signatures, out: &mut Vec<(String, Type)>) -> Result<()> {
    let ty = infer(expr, signatures)?;
    out.push((expr.to_string(), ty));
    match &expr.kind {
        ExprKind::Unary(unary) => collect(&unary.expr, signatures, out)?,
        ExprKind::Binary(binary) => {
            collect(&binary.lhs, signatures, out)?;
            collect(&binary.rhs, signatures, out)?;
        }
        ExprKind::Paren(inner) => collect(inner, signatures, out)?,
        ExprKind::Call(call) => {
            for argument in &call.args {
                collect(argument, signatures, out)?;
            }
        }
        ExprKind::Matrix(matrix) => collect(&matrix.expr, signatures, out)?,
        ExprKind::Subquery(subquery) => collect(&subquery.expr, signatures, out)?,
        ExprKind::Aggregate(aggregate) => {
            if let Some(param) = &aggregate.param {
                collect(param, signatures, out)?;
            }
            collect(&aggregate.expr, signatures, out)?;
        }
        ExprKind::Modified(modified) => collect(&modified.expr, signatures, out)?,
        _ => {}
    }
    Ok(())
}

/// The standard signature table, for callers that have no reason to build their own.
pub fn standard_signatures() -> &'static Signatures {
    signatures::standard()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::parser::parse;

    fn typed(input: &str) -> Result<Type> {
        let expr = parse(input).map_err(|error| Error::Semantic(error.to_string()))?;
        infer(&expr, standard_signatures())
    }

    fn error_of(input: &str) -> Error {
        typed(input).expect_err(input)
    }

    #[test]
    fn the_basics_have_the_types_they_look_like() {
        assert_eq!(typed("1").unwrap(), Type::scalar());
        assert_eq!(typed("x").unwrap(), Type::vector());
        assert_eq!(typed("x[5m]").unwrap(), Type::matrix());
        assert_eq!(typed(r#""abc""#).unwrap(), Type::string());
    }

    #[test]
    fn an_aggregation_of_a_vector_is_a_vector() {
        assert_eq!(typed("sum(x)").unwrap(), Type::vector());
        assert_eq!(typed("sum by (job) (rate(x[5m]))").unwrap(), Type::vector());
    }

    #[test]
    fn a_scalar_function_takes_a_vector_and_returns_a_scalar() {
        assert_eq!(typed("scalar(x)").unwrap(), Type::scalar());

        // A subquery is a range vector, and `scalar()` takes an instant vector. The
        // story's acceptance criterion said `scalar(x[5m:1m])` was valid; upstream's
        // signature says it is not, and the signature wins.
        let error = error_of("scalar(x[5m:1m])");
        assert!(error.to_string().contains("range vector"), "{error}");
    }

    #[test]
    fn a_vector_can_be_built_from_a_scalar() {
        assert_eq!(typed("vector(1)").unwrap(), Type::vector());
        let error = error_of("vector(x)");
        assert!(error.to_string().contains("scalar"), "{error}");
    }

    #[test]
    fn arithmetic_follows_the_scalar_and_vector_rules() {
        assert_eq!(typed("1 + 2").unwrap(), Type::scalar());
        assert_eq!(typed("x + 1").unwrap(), Type::vector());
        assert_eq!(typed("x + y").unwrap(), Type::vector());
        assert_eq!(typed("1 * 2 ^ 3").unwrap(), Type::scalar());
    }

    #[test]
    fn a_comparison_between_scalars_needs_bool() {
        let error = error_of("1 == 1");
        assert_eq!(error.category(), crate::error::Category::Semantic, "{error}");
        assert!(error.to_string().contains("needs `bool`"), "{error}");

        // With `bool` it is a value, so it is fine.
        assert_eq!(typed("1 == bool 1").unwrap(), Type::scalar());
        // Between vectors it is a filter, which is also fine.
        assert_eq!(typed("x == y").unwrap(), Type::vector());
    }

    #[test]
    fn a_set_operator_needs_vectors_on_both_sides() {
        for input in ["1 and 1", "x or 1", "1 unless x"] {
            let error = error_of(input);
            assert_eq!(error.category(), crate::error::Category::Semantic, "{input}: {error}");
            assert!(error.to_string().contains("instant vectors"), "{input}: {error}");
        }
        assert_eq!(typed("x and y").unwrap(), Type::vector());
    }

    #[test]
    fn a_group_modifier_does_not_apply_to_a_set_operator() {
        let error = error_of("x and on(a) group_left(b) y");
        assert!(error.to_string().contains("do not apply"), "{error}");
        assert_eq!(typed("x and on(a) y").unwrap(), Type::vector());
    }

    #[test]
    fn unary_applies_to_numbers_not_to_strings_or_ranges() {
        assert_eq!(typed("-1").unwrap(), Type::scalar());
        assert_eq!(typed("-x").unwrap(), Type::vector());
        let error = error_of(r#"-"abc""#);
        assert!(error.to_string().contains("unary"), "{error}");
        let error = error_of("-x[5m]");
        assert!(error.to_string().contains("unary"), "{error}");
    }

    #[test]
    fn an_aggregation_of_a_scalar_is_rejected() {
        let error = error_of("sum(1)");
        assert!(error.to_string().contains("aggregates instant vectors"), "{error}");
    }

    #[test]
    fn a_known_function_is_checked_for_arity_and_arguments() {
        // `rate` takes a range vector, `scalar` an instant vector.
        assert_eq!(typed("rate(x[5m])").unwrap(), Type::vector());
        let error = error_of("rate(x)");
        assert!(error.to_string().contains("range vector"), "{error}");

        let error = error_of("scalar()");
        assert!(error.to_string().contains("argument"), "{error}");
    }

    #[test]
    fn info_takes_label_selectors_not_expressions() {
        // Upstream enforces this in `checkAST`; the signature alone cannot express it.
        assert!(typed(r#"info(up, {data="x"})"#).is_ok());
        let error = error_of(r#"info(up, {data="x"} == 1)"#);
        assert!(error.to_string().contains("label selectors"), "{error}");
        let error = error_of(r#"info(up, target_info{data="x"})"#);
        assert!(error.to_string().contains("not a metric name"), "{error}");
    }

    #[test]
    fn an_unknown_function_is_now_a_semantic_error() {
        // TSDB-27 staged this as `Unsupported` while the table was incomplete: a missing
        // name meant "not described yet". The table is complete now, so the same code
        // path reports the verdict upstream's parser reaches — an unknown function.
        let error = error_of("no_such_function(x)");
        assert_eq!(error.category(), crate::error::Category::Semantic, "{error}");
        assert!(error.to_string().contains("unknown function"), "{error}");
    }

    #[test]
    fn a_selector_keeps_the_sample_kind_open() {
        // Syntax cannot know whether a series holds floats or histograms; the storage
        // layer decides, so the type says float and the reader replaces it.
        assert_eq!(selector_type(&Selector::default()), Type::vector());
        assert_eq!(Type::vector().sample, Some(SampleType::Float));
    }

    #[test]
    fn the_sample_kinds_are_distinct() {
        assert!(SampleType::Float.is_float());
        assert!(!SampleType::IntHistogram.is_float());
        assert_eq!(SampleType::IntHistogram.as_str(), "int histogram");
        assert_eq!(
            Type {
                value: ValueType::InstantVector,
                sample: Some(SampleType::FloatHistogram)
            }
            .to_string(),
            "instant vector<float histogram>"
        );
    }

    #[test]
    fn every_node_is_classified_without_panicking() {
        // A placeholder is not reachable through the parser, but the analyzer must still
        // answer rather than panic on one.
        let expr = Expr::placeholder("sum(up)");
        let error = infer(&expr, standard_signatures()).expect_err("placeholder");
        assert!(error.is_unsupported(), "{error}");
    }

    #[test]
    fn inferring_a_ten_thousand_node_tree_stays_under_a_millisecond() {
        // A wide tree that actually gets walked: `label_join` is variadic with three
        // fixed arguments, so ten thousand string arguments are all inferred and all
        // type-checked. Depth is two, so this measures per-node cost, not the recursion
        // limit.
        //
        // The first version of this test used `clamp(...)`, which takes exactly three
        // arguments — the arity check returned before a single argument was visited, so
        // it timed the short-circuit and proved nothing.
        let mut arguments = vec![r#"x"#.to_string(), r#""a""#.to_string(), r#""b""#.to_string()];
        arguments.extend(std::iter::repeat_n(r#""c""#.to_string(), 10_000));
        let text = format!("label_join({})", arguments.join(", "));

        let expr = parse(&text).expect("parses");
        let start = std::time::Instant::now();
        let ty = infer(&expr, standard_signatures()).expect("types");
        let elapsed = start.elapsed();

        assert_eq!(ty, Type::vector());
        assert!(
            elapsed < std::time::Duration::from_millis(1),
            "10k nodes took {elapsed:?}"
        );
    }

    #[test]
    fn a_wide_call_does_not_recurse_per_argument() {
        // The stack cost of a call is its argument *depth*, not its argument count.
        let mut arguments = vec![r#"x"#.to_string(), r#""a""#.to_string(), r#""b""#.to_string()];
        arguments.extend(std::iter::repeat_n(r#""c""#.to_string(), 30_000));
        let text = format!("label_join({})", arguments.join(", "));
        let expr = parse(&text).expect("parses");
        // If this overflowed, the test process would abort rather than fail.
        assert_eq!(infer(&expr, standard_signatures()).expect("types"), Type::vector());
    }

    #[test]
    fn a_deep_chain_is_refused_rather_than_overflowing_the_stack() {
        // 10k terms build a 10k-deep left spine. The parser accepts it (precedence
        // climbing is iterative), so inference has to answer without recursing to death.
        let text = (0..10_000).map(|_| "1").collect::<Vec<_>>().join(" + ");
        let expr = parse(&text).expect("parses");
        let error = infer(&expr, standard_signatures()).expect_err("too deep");
        assert!(
            error.to_string().contains("levels deep") || error.to_string().contains("deep"),
            "{error}"
        );
    }
}
