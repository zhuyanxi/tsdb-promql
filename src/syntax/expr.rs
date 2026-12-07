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

/// The kinds of expression this crate can hold today.
///
/// Calls, aggregations, range selectors and subqueries arrive with TSDB-22; until
/// then the parser refuses them with [`Error::Unsupported`](crate::Error::Unsupported)
/// rather than inventing a node.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum ExprKind {
    /// A number literal, already parsed to `f64`.
    Number(f64),
    /// A vector selector, with the metric name already a matcher.
    VectorSelector(Selector),
    /// `+x`, `-x`.
    Unary(UnaryExpr),
    /// `a + b`, `a or b`, …
    Binary(BinaryExpr),
    /// `(x)`, kept as a node so the source shape survives into explain output.
    Paren(Box<Expr>),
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
            ExprKind::VectorSelector(selector) => f.write_str(&format_selector(selector)),
            ExprKind::Unary(unary) => {
                write!(f, "{}{}", unary.op.as_str(), operand(&unary.expr, precedence::POWER))
            }
            ExprKind::Binary(binary) => fmt_binary(f, binary),
            ExprKind::Paren(inner) => write!(f, "({inner})"),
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
