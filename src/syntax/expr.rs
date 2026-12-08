//! The expression tree, with the precedence rules written down once.
//!
//! PromQL's precedence, loosest first, is upstream's `promql.y` table:
//!
//! | Level | Operators | Associativity |
//! |---|---|---|
//! | 1 | `or` | left |
//! | 2 | `and`, `unless` | left |
//! | 3 | `==`, `!=`, `>`, `<`, `>=`, `<=` | left |
//! | 4 | `+`, `-` | left |
//! | 5 | `*`, `/`, `%`, `atan2`, `bitand`, `bitor`, `bitxor` | left |
//! | 6 | `^` | **right** |
//!
//! Unary `+`/`-` take the precedence of `*`, which is why `-a^b` is `-(a^b)` and
//! `-a*b` is `(-a)*b`. That asymmetry is not obvious, so it has its own tests: getting
//! it wrong changes the value of `-a % b` and `-a ^ b` without any error.
//!
//! `Display` prints with the minimum parentheses needed, so a test can assert the
//! shape of a tree by the text it prints back — `1 + 2 * 3` versus `(1 + 2) * 3`.
//!
//! # Timing modifiers are a wrapper, not a field
//!
//! `x @ 100 offset 5m` and `x offset 5m @ 100` mean the same thing, and Prometheus
//! accepts both orders. Modelling them as a [`ModifiedExpr`] wrapper makes that
//! equality structural: both orders produce one node with the same two fields, so the
//! evaluator cannot accidentally depend on the order they were written in.
//!
//! # What the parser decides, and what it does not
//!
//! Whether a name is an aggregation (`sum`, `topk`) or a function (`rate`) is decided by
//! the token that follows it, but *whether the name exists* is not decided here: the
//! signature table lives in the semantic layer (TSDB-28), and the parser only records
//! what it saw. Aggregate calls are the one place the parser splits arguments, because
//! `topk(5, x)` puts its parameter before the expression and `sum(x)` has no parameter —
//! that is the shape of the call, not its meaning.

use std::fmt;

use crate::syntax::matcher::{MatchOp, Selector};
use crate::syntax::Span;

/// An expression node and the source it came from.
///
/// The span travels with the node rather than living on each variant, so every caller
/// that reports an error can point at the text without matching on the kind first.
#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    /// What the expression is.
    pub kind: ExprKind,
    /// The byte range it covers.
    pub span: Span,
}

/// The kinds of expression this crate can hold.
///
/// Every construct PromQL has is here except the experimental `smoothed`/`anchored`/
/// `fill` selector modifiers, which the parser still refuses as unsupported.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum ExprKind {
    /// A number literal, already parsed to `f64`.
    Number(f64),
    /// A string literal, already unescaped.
    String(String),
    /// A duration used as a value: `predict_linear(x[5m], 50m)`.
    ///
    /// Upstream's grammar has `number_duration_literal` as an expression, so a duration
    /// is a scalar equal to its length in seconds — which is also why `@ 100s` works.
    Duration(i64),
    /// A vector selector, with the metric name already a matcher.
    VectorSelector(Selector),
    /// `+x`, `-x`.
    Unary(UnaryExpr),
    /// `a + b`, `a or b`, …
    Binary(BinaryExpr),
    /// `(x)`, kept as a node so the source shape survives into explain output.
    Paren(Box<Expr>),
    /// `rate(x[5m])`, `time()`.
    Call(Call),
    /// `x[5m]`.
    Matrix(MatrixExpr),
    /// `x[5m:1m]`.
    Subquery(SubqueryExpr),
    /// `sum by (job) (x)`.
    Aggregate(AggregateExpr),
    /// `x offset 5m`, `x @ 100`.
    Modified(ModifiedExpr),
    /// A node the parser could not build.
    ///
    /// Only produced by [`parse_with_errors`](crate::syntax::parser::parse_with_errors),
    /// where recovering from a syntax error means carrying on with something in place of
    /// the broken sub-expression. A tree containing one is never returned as a successful
    /// parse: the errors come with it.
    Error,
    /// Scaffolding: an expression the layers above can hold before the grammar can
    /// produce one. Removed when TSDB-22 replaces those fixtures with parsed queries.
    Placeholder(String),
}

/// A unary operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    /// `+x`
    Plus,
    /// `-x`
    Minus,
}

impl UnaryOp {
    /// The operator as written.
    pub const fn as_str(&self) -> &'static str {
        match self {
            UnaryOp::Plus => "+",
            UnaryOp::Minus => "-",
        }
    }
}

/// A binary operator, with its precedence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    /// `or`
    Or,
    /// `and`
    And,
    /// `unless`
    Unless,
    /// `==`
    Eql,
    /// `!=`
    Neq,
    /// `>`
    Gtr,
    /// `<`
    Lss,
    /// `>=`
    Gte,
    /// `<=`
    Lte,
    /// `+`
    Add,
    /// `-`
    Sub,
    /// `*`
    Mul,
    /// `/`
    Div,
    /// `%`
    Mod,
    /// `atan2`
    Atan2,
    /// `^`
    Pow,
    /// `bitand`
    BitAnd,
    /// `bitor`
    BitOr,
    /// `bitxor`
    BitXor,
    /// `</`
    TrimLower,
    /// `>/`
    TrimUpper,
}

/// Precedence levels, as numbers so they can be compared.
///
/// Exposed because the parser's recursion and `Display`'s parenthesising have to agree
/// on them; two tables would drift.
pub mod precedence {
    /// `or`
    pub const OR: u8 = 1;
    /// `and`, `unless`
    pub const AND: u8 = 2;
    /// comparisons
    pub const COMPARISON: u8 = 3;
    /// `+`, `-`
    pub const ADDITIVE: u8 = 4;
    /// `*`, `/`, `%`, `atan2`, and unary `+`/`-`
    pub const MULTIPLICATIVE: u8 = 5;
    /// `^`
    pub const POWER: u8 = 6;
}

impl BinaryOp {
    /// The operator as written.
    pub const fn as_str(&self) -> &'static str {
        match self {
            BinaryOp::Or => "or",
            BinaryOp::And => "and",
            BinaryOp::Unless => "unless",
            BinaryOp::Eql => "==",
            BinaryOp::Neq => "!=",
            BinaryOp::Gtr => ">",
            BinaryOp::Lss => "<",
            BinaryOp::Gte => ">=",
            BinaryOp::Lte => "<=",
            BinaryOp::Add => "+",
            BinaryOp::Sub => "-",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "/",
            BinaryOp::Mod => "%",
            BinaryOp::Atan2 => "atan2",
            BinaryOp::Pow => "^",
            BinaryOp::BitAnd => "bitand",
            BinaryOp::BitOr => "bitor",
            BinaryOp::BitXor => "bitxor",
            BinaryOp::TrimLower => "</",
            BinaryOp::TrimUpper => ">/",
        }
    }

    /// How tightly this operator binds.
    pub const fn precedence(&self) -> u8 {
        match self {
            BinaryOp::Or => precedence::OR,
            BinaryOp::And | BinaryOp::Unless => precedence::AND,
            BinaryOp::Eql
            | BinaryOp::Neq
            | BinaryOp::Gtr
            | BinaryOp::Lss
            | BinaryOp::Gte
            | BinaryOp::Lte => precedence::COMPARISON,
            BinaryOp::Add | BinaryOp::Sub => precedence::ADDITIVE,
            BinaryOp::Mul
            | BinaryOp::Div
            | BinaryOp::Mod
            | BinaryOp::Atan2
            | BinaryOp::BitAnd
            | BinaryOp::BitOr
            | BinaryOp::BitXor => precedence::MULTIPLICATIVE,
            // The trim operators sit on the comparison level, as upstream's
            // `%left EQLC GTE GTR LSS LTE NEQ TRIM_UPPER TRIM_LOWER` says.
            BinaryOp::TrimLower | BinaryOp::TrimUpper => precedence::COMPARISON,
            BinaryOp::Pow => precedence::POWER,
        }
    }

    /// True for `^`, the only right-associative operator.
    pub const fn is_right_associative(&self) -> bool {
        matches!(self, BinaryOp::Pow)
    }

    /// True when the operator combines two instant vectors set-wise rather than
    /// element-wise; the semantic layer treats these differently.
    pub const fn is_set_operator(&self) -> bool {
        matches!(self, BinaryOp::And | BinaryOp::Or | BinaryOp::Unless)
    }

    /// True for the six comparison operators.
    pub const fn is_comparison(&self) -> bool {
        matches!(
            self,
            BinaryOp::Eql
                | BinaryOp::Neq
                | BinaryOp::Gtr
                | BinaryOp::Lss
                | BinaryOp::Gte
                | BinaryOp::Lte
        )
    }

    /// True when the operator returns a value rather than filtering.
    pub const fn is_arithmetic(&self) -> bool {
        !self.is_comparison() && !self.is_set_operator()
    }
}

/// `op operand`
#[derive(Debug, Clone, PartialEq)]
pub struct UnaryExpr {
    /// The operator.
    pub op: UnaryOp,
    /// What it applies to.
    pub expr: Box<Expr>,
}

/// `lhs op rhs`
#[derive(Debug, Clone, PartialEq)]
pub struct BinaryExpr {
    /// The operator.
    pub op: BinaryOp,
    /// Left operand.
    pub lhs: Box<Expr>,
    /// Right operand.
    pub rhs: Box<Expr>,
    /// True for `> bool`, `== bool`, …: the result is 0 or 1 instead of a filter.
    pub return_bool: bool,
    /// `on`/`ignoring`/`group_*`; the default when unmodified.
    pub matching: VectorMatching,
}

/// A function call: `rate(x[5m])`, `time()`.
///
/// The name is *not* checked against a function table here — that is TSDB-28's job, and
/// it is the reason an unknown function is a semantic error in this crate rather than a
/// parse error. The shape is kept faithfully either way.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    /// The name as written.
    pub func: String,
    /// Arguments in order; empty for `time()`.
    pub args: Vec<Expr>,
}

/// A range selector: `x[5m]`.
///
/// Only a vector selector may carry a range, which the parser enforces: `rate(x[5m])`
/// is legal, `(x)[5m]` is not.
#[derive(Debug, Clone, PartialEq)]
pub struct MatrixExpr {
    /// What is being ranged over.
    pub expr: Box<Expr>,
    /// How far back the window reaches, in milliseconds.
    pub range_ms: i64,
}

/// A subquery: `x[5m:1m]`, or `x[5m:]` with the step left to the engine.
#[derive(Debug, Clone, PartialEq)]
pub struct SubqueryExpr {
    /// The inner expression, which may be anything (a call, a binary expression, …).
    pub expr: Box<Expr>,
    /// The subquery window, in milliseconds.
    pub range_ms: i64,
    /// The inner step, when written; `None` means "same as the outer step".
    pub step_ms: Option<i64>,
}

/// `@` — an absolute evaluation time, or one of the two query-bound markers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum At {
    /// `@ <seconds>`; Prometheus writes this in seconds, not milliseconds.
    Absolute(i64),
    /// `@ start()`
    Start,
    /// `@ end()`
    End,
}

/// A postfix `offset` and/or `@`, in one node regardless of the order written.
#[derive(Debug, Clone, PartialEq)]
pub struct ModifiedExpr {
    /// The expression being shifted.
    pub expr: Box<Expr>,
    /// `offset` in milliseconds; negative offsets look forward.
    pub offset_ms: Option<i64>,
    /// The pinned evaluation time.
    pub at: Option<At>,
}

/// An aggregation: `sum by (job) (x)`, `topk(5, x)`, `count_values("code", x)`.
#[derive(Debug, Clone, PartialEq)]
pub struct AggregateExpr {
    /// Which aggregation.
    pub op: AggregateOp,
    /// Grouping, from `by`/`without` in either position.
    pub grouping: Grouping,
    /// The parameter of `topk`, `bottomk`, `quantile`, `count_values`, `limitk`,
    /// `limit_ratio`; `None` for the others.
    pub param: Option<Box<Expr>>,
    /// What is being aggregated.
    pub expr: Box<Expr>,
}

/// `by (a, b)` or `without (a, b)`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Grouping {
    /// The labels named.
    pub labels: Vec<String>,
    /// True for `without`.
    pub without: bool,
}

/// The aggregation operators Prometheus has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AggregateOp {
    /// `sum`
    Sum,
    /// `avg`
    Avg,
    /// `count`
    Count,
    /// `min`
    Min,
    /// `max`
    Max,
    /// `group`
    Group,
    /// `stddev`
    Stddev,
    /// `stdvar`
    Stdvar,
    /// `topk`
    Topk,
    /// `bottomk`
    Bottomk,
    /// `count_values`
    CountValues,
    /// `quantile`
    Quantile,
    /// `limitk`
    LimitK,
    /// `limit_ratio`
    LimitRatio,
}

impl AggregateOp {
    /// The operator as written.
    pub const fn as_str(&self) -> &'static str {
        match self {
            AggregateOp::Sum => "sum",
            AggregateOp::Avg => "avg",
            AggregateOp::Count => "count",
            AggregateOp::Min => "min",
            AggregateOp::Max => "max",
            AggregateOp::Group => "group",
            AggregateOp::Stddev => "stddev",
            AggregateOp::Stdvar => "stdvar",
            AggregateOp::Topk => "topk",
            AggregateOp::Bottomk => "bottomk",
            AggregateOp::CountValues => "count_values",
            AggregateOp::Quantile => "quantile",
            AggregateOp::LimitK => "limitk",
            AggregateOp::LimitRatio => "limit_ratio",
        }
    }

    /// The aggregation a name denotes, case-insensitively.
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name.to_ascii_lowercase().as_str() {
            "sum" => AggregateOp::Sum,
            "avg" => AggregateOp::Avg,
            "count" => AggregateOp::Count,
            "min" => AggregateOp::Min,
            "max" => AggregateOp::Max,
            "group" => AggregateOp::Group,
            "stddev" => AggregateOp::Stddev,
            "stdvar" => AggregateOp::Stdvar,
            "topk" => AggregateOp::Topk,
            "bottomk" => AggregateOp::Bottomk,
            "count_values" => AggregateOp::CountValues,
            "quantile" => AggregateOp::Quantile,
            "limitk" => AggregateOp::LimitK,
            "limit_ratio" => AggregateOp::LimitRatio,
            _ => return None,
        })
    }

    /// True when the operator takes a parameter before the expression.
    ///
    /// This is the only semantic fact the parser needs, and it needs it to *split the
    /// arguments*, which is syntax: `topk(5, x)` and `sum(x)` are different shapes.
    pub const fn takes_parameter(&self) -> bool {
        matches!(
            self,
            AggregateOp::Topk
                | AggregateOp::Bottomk
                | AggregateOp::CountValues
                | AggregateOp::Quantile
                | AggregateOp::LimitK
                | AggregateOp::LimitRatio
        )
    }

    /// How many arguments the call form must have.
    pub const fn expected_arguments(&self) -> usize {
        if self.takes_parameter() {
            2
        } else {
            1
        }
    }
}

/// How many series each side of a binary expression may match.
///
/// The names follow upstream's `CardManyToOne`/`CardOneToMany` rather than the modifier
/// names, because `group_left` means *many on the left*: reading `OneToMany` for it would
/// be the opposite of what the query says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Cardinality {
    /// The default: one series on each side.
    #[default]
    OneToOne,
    /// `group_left(...)`: the left side may have several series per match.
    ManyToOne,
    /// `group_right(...)`: the right side may have several series per match.
    OneToMany,
}

/// `on(...)`, `ignoring(...)`, `group_left(...)`, `group_right(...)`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VectorMatching {
    /// True for `on`, false for `ignoring` and for the default (all labels).
    pub on: bool,
    /// The labels `on`/`ignoring` name.
    pub labels: Vec<String>,
    /// Which side may fan out.
    pub card: Cardinality,
    /// Labels copied from the many side, in `group_left(...)`/`group_right(...)`.
    pub include: Vec<String>,
}

impl VectorMatching {
    /// The default matching, which is what the operators mean without modifiers.
    pub fn one_to_one() -> Self {
        Self {
            on: false,
            labels: Vec::new(),
            card: Cardinality::OneToOne,
            include: Vec::new(),
        }
    }

    /// True when the modifiers change nothing, so printing can omit them.
    pub fn is_default(&self) -> bool {
        !self.on
            && self.labels.is_empty()
            && self.card == Cardinality::OneToOne
            && self.include.is_empty()
    }
}

impl Expr {
    /// Builds a node.
    pub fn new(kind: ExprKind, span: Span) -> Self {
        Self { kind, span }
    }

    /// A scaffolding expression that carries only its source text.
    ///
    /// Used by the layers above while the grammar cannot produce their fixtures yet;
    /// TSDB-22 replaces those fixtures with parsed expressions and this goes away.
    pub fn placeholder(text: impl Into<String>) -> Self {
        let text = text.into();
        let end = text.len().min(u32::MAX as usize) as u32;
        let span = Span::new(0, end);
        Self {
            kind: ExprKind::Placeholder(text),
            span,
        }
    }

    /// The innermost node, looking through parentheses.
    pub fn unparenthesised(&self) -> &Expr {
        match &self.kind {
            ExprKind::Paren(inner) => inner.unparenthesised(),
            _ => self,
        }
    }

    /// This node's binary operator, if it is one.
    pub fn binary_operator(&self) -> Option<BinaryOp> {
        match &self.kind {
            ExprKind::Binary(binary) => Some(binary.op),
            _ => None,
        }
    }
}

/// Prints with the minimum parentheses, so the text round-trips to the same tree.
impl fmt::Display for Expr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            ExprKind::Number(value) => f.write_str(&format_number(*value)),
            ExprKind::String(value) => write!(f, "\"{}\"", escape(value)),
            ExprKind::Duration(milliseconds) => f.write_str(&format_duration(*milliseconds)),
            ExprKind::VectorSelector(selector) => f.write_str(&format_selector(selector)),
            ExprKind::Unary(unary) => {
                write!(f, "{}{}", unary.op.as_str(), operand(&unary.expr, precedence::POWER))
            }
            ExprKind::Binary(binary) => fmt_binary(f, binary),
            ExprKind::Paren(inner) => write!(f, "({inner})"),
            ExprKind::Call(call) => {
                let args: Vec<String> = call.args.iter().map(|arg| arg.to_string()).collect();
                write!(f, "{}({})", call.func, args.join(", "))
            }
            ExprKind::Matrix(matrix) => write!(f, "{}[{}]", matrix.expr, format_duration(matrix.range_ms)),
            ExprKind::Subquery(subquery) => {
                let step = match subquery.step_ms {
                    Some(step) => format_duration(step),
                    None => String::new(),
                };
                write!(f, "{}[{}:{}]", subquery.expr, format_duration(subquery.range_ms), step)
            }
            ExprKind::Aggregate(aggregate) => fmt_aggregate(f, aggregate),
            ExprKind::Modified(modified) => {
                write!(f, "{}", modified.expr)?;
                if let Some(offset) = modified.offset_ms {
                    write!(f, " offset {}", format_signed_duration(offset))?;
                }
                if let Some(at) = modified.at {
                    match at {
                        // Stored in milliseconds, written in seconds, as PromQL spells it.
                        At::Absolute(milliseconds) => write!(f, " @ {}", format_seconds(milliseconds))?,
                        At::Start => write!(f, " @ start()")?,
                        At::End => write!(f, " @ end()")?,
                    }
                }
                Ok(())
            }
            ExprKind::Error => f.write_str("<error>"),
            ExprKind::Placeholder(text) => f.write_str(text),
        }
    }
}

fn fmt_binary(f: &mut fmt::Formatter<'_>, binary: &BinaryExpr) -> fmt::Result {
    let precedence = binary.op.precedence();
    // A child needs parentheses when it binds more loosely than its parent; on the
    // right-hand side of a left-associative operator it also needs them at *equal*
    // precedence, or `a - (b - c)` would print as `a - b - c`.
    let left_min = precedence;
    let right_min = if binary.op.is_right_associative() {
        precedence
    } else {
        precedence + 1
    };
    write!(
        f,
        "{} {} {}",
        operand(&binary.lhs, left_min),
        binary.op.as_str(),
        operand(&binary.rhs, right_min)
    )
}

/// Prints `expr`, wrapping it in parentheses when its precedence is below `min`.
fn operand(expr: &Expr, min: u8) -> String {
    match &expr.kind {
        ExprKind::Binary(binary) if binary.op.precedence() < min => format!("({expr})"),
        _ => expr.to_string(),
    }
}

fn fmt_aggregate(f: &mut fmt::Formatter<'_>, aggregate: &AggregateExpr) -> fmt::Result {
    let grouping = if aggregate.grouping.labels.is_empty() {
        String::new()
    } else {
        format!(
            " {} ({})",
            if aggregate.grouping.without { "without" } else { "by" },
            aggregate.grouping.labels.join(", ")
        )
    };
    match &aggregate.param {
        Some(param) if grouping.is_empty() => write!(
            f,
            "{}({}, {})",
            aggregate.op.as_str(),
            param,
            aggregate.expr
        ),
        Some(param) => write!(
            f,
            "{}{} ({}, {})",
            aggregate.op.as_str(),
            grouping,
            param,
            aggregate.expr
        ),
        // Without a grouping there is no reason for a space before the arguments.
        None if grouping.is_empty() => {
            write!(f, "{}({})", aggregate.op.as_str(), aggregate.expr)
        }
        None => write!(
            f,
            "{}{} ({})",
            aggregate.op.as_str(),
            grouping,
            aggregate.expr
        ),
    }
}

/// Durations print with the largest unit that divides them exactly.
///
/// `300000` becomes `5m`, not `300000ms`: the tree came from text and should read like
/// it.
fn format_duration(milliseconds: i64) -> String {
    for (unit, factor) in [
        ("y", 31_536_000_000i64),
        ("w", 604_800_000),
        ("d", 86_400_000),
        ("h", 3_600_000),
        ("m", 60_000),
        ("s", 1_000),
    ] {
        if milliseconds != 0 && milliseconds % factor == 0 {
            return format!("{}{unit}", milliseconds / factor);
        }
    }
    format!("{milliseconds}ms")
}

/// Milliseconds as seconds, without a trailing `.0`.
fn format_seconds(milliseconds: i64) -> String {
    if milliseconds % 1000 == 0 {
        format!("{}", milliseconds / 1000)
    } else {
        format!("{}", milliseconds as f64 / 1000.0)
    }
}

fn format_signed_duration(milliseconds: i64) -> String {
    if milliseconds < 0 {
        format!("-{}", format_duration(-milliseconds))
    } else {
        format_duration(milliseconds)
    }
}

fn format_number(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value.is_sign_positive() { "+Inf" } else { "-Inf" }.to_string();
    }
    // `f64`'s Display prints `1` for 1.0 and `1.5` for 1.5, which is what a PromQL
    // literal looks like; only the specials need spelling out.
    value.to_string()
}

fn format_selector(selector: &Selector) -> String {
    // The parser puts the name matcher first, so that is the form to print bare. A
    // selector whose `__name__` matcher came later (or is a regex) keeps the braces.
    let first_is_name = selector
        .matchers
        .first()
        .is_some_and(|matcher| matcher.name == "__name__" && matcher.op == MatchOp::Equal);
    let (prefix, rest) = if first_is_name {
        (selector.matchers[0].value.clone(), &selector.matchers[1..])
    } else {
        (String::new(), &selector.matchers[..])
    };
    if rest.is_empty() {
        return if first_is_name { prefix } else { "{}".to_string() };
    }
    let body: Vec<String> = rest
        .iter()
        .map(|matcher| {
            format!(
                "{}{}\"{}\"",
                matcher.name,
                matcher.op.as_str(),
                escape(&matcher.value)
            )
        })
        .collect();
    format!("{prefix}{{{}}}", body.join(","))
}

fn escape(value: &str) -> String {
    value.chars().flat_map(|character| character.escape_debug()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::matcher::{LabelMatcher, MatchOp};

    fn number(value: f64) -> Expr {
        Expr::new(ExprKind::Number(value), Span::new(0, 0))
    }

    fn binary(op: BinaryOp, lhs: Expr, rhs: Expr) -> Expr {
        Expr::new(
            ExprKind::Binary(BinaryExpr {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                return_bool: false,
                matching: VectorMatching::one_to_one(),
            }),
            Span::new(0, 0),
        )
    }

    #[test]
    fn printing_adds_parentheses_only_where_needed() {
        // 1 + 2 * 3 needs none; (1 + 2) * 3 needs them.
        let a = binary(BinaryOp::Add, number(1.0), binary(BinaryOp::Mul, number(2.0), number(3.0)));
        assert_eq!(a.to_string(), "1 + 2 * 3");

        let b = binary(
            BinaryOp::Mul,
            Expr::new(ExprKind::Paren(Box::new(binary(BinaryOp::Add, number(1.0), number(2.0)))), Span::new(0, 0)),
            number(3.0),
        );
        assert_eq!(b.to_string(), "(1 + 2) * 3");
    }

    #[test]
    fn the_right_side_of_a_left_associative_operator_keeps_its_parentheses() {
        // `a - (b - c)` is not `a - b - c`, so the shape has to survive printing.
        let expr = binary(
            BinaryOp::Sub,
            number(1.0),
            binary(BinaryOp::Sub, number(2.0), number(3.0)),
        );
        assert_eq!(expr.to_string(), "1 - (2 - 3)");
    }

    #[test]
    fn power_is_right_associative_on_paper_too() {
        let expr = binary(BinaryOp::Pow, number(2.0), binary(BinaryOp::Pow, number(3.0), number(2.0)));
        assert_eq!(expr.to_string(), "2 ^ 3 ^ 2", "no parentheses on the right");
    }

    #[test]
    fn a_selector_prints_back_in_the_form_it_was_written() {
        let named = Expr::new(
            ExprKind::VectorSelector(Selector {
                matchers: vec![
                    LabelMatcher {
                        name: "__name__".into(),
                        op: MatchOp::Equal,
                        value: "api".into(),
                    },
                    LabelMatcher {
                        name: "job".into(),
                        op: MatchOp::RegexpMatch,
                        value: "a.*".into(),
                    },
                ],
            }),
            Span::new(0, 0),
        );
        assert_eq!(named.to_string(), r#"api{job=~"a.*"}"#);

        let unnamed = Expr::new(
            ExprKind::VectorSelector(Selector {
                matchers: vec![LabelMatcher {
                    name: "job".into(),
                    op: MatchOp::NotEqual,
                    value: "x".into(),
                }],
            }),
            Span::new(0, 0),
        );
        assert_eq!(unnamed.to_string(), r#"{job!="x"}"#);
    }

    #[test]
    fn special_floats_print_the_way_promql_spells_them() {
        assert_eq!(number(f64::INFINITY).to_string(), "+Inf");
        assert_eq!(number(f64::NEG_INFINITY).to_string(), "-Inf");
        assert_eq!(number(f64::NAN).to_string(), "NaN");
        assert_eq!(number(1.5).to_string(), "1.5");
        assert_eq!(number(1.0).to_string(), "1");
    }

    #[test]
    fn parentheses_can_be_looked_through() {
        let expr = Expr::new(
            ExprKind::Paren(Box::new(Expr::new(
                ExprKind::Paren(Box::new(number(7.0))),
                Span::new(0, 0),
            ))),
            Span::new(0, 0),
        );
        assert!(matches!(expr.unparenthesised().kind, ExprKind::Number(7.0)));
        assert_eq!(expr.to_string(), "((7))");
    }
}
