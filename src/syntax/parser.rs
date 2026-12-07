//! The expression grammar: precedence climbing over the token stream.
//!
//! One function per level of the precedence table, driven by numbers rather than by a
//! cascade of functions, so the table in [`super::expr::precedence`] is the only place
//! the levels exist. Two rules need care and have tests of their own:
//!
//! * **`^` associates to the right**, so `2^3^2` is `2^(3^2)`, not `(2^3)^2`.
//! * **unary `+`/`-` binds like `*`**, which is upstream's `%prec MUL`. The operand is
//!   therefore parsed at `POWER`, giving `-a^b` = `-(a^b)` and `-a*b` = `(-a)*b`. The
//!   second one looks like a detail until it changes the answer for `-a % b`.
//!
//! # What is not parsed yet
//!
//! Function calls, aggregations, range selectors and `offset`/`@` are TSDB-22's work.
//! They are refused with [`Error::Unsupported`] rather than
//! a syntax error, because the text is valid PromQL that this build cannot read yet —
//! the difference matters to the conformance runner, which counts an unsupported case
//! as skipped and a syntax error as a failure.
//!
//! # Depth
//!
//! Recursion is bounded by [`MAX_DEPTH`]. A 100-layer expression parses; a pathological
//! one gets an error naming the limit instead of a stack overflow, which would take the
//! caller's process down with it.

use crate::error::{Error, Result};
use crate::syntax::expr::{
    precedence, BinaryExpr, BinaryOp, Expr, ExprKind, UnaryExpr, UnaryOp,
};
use crate::syntax::lexer;
use crate::syntax::literal::parse_number;
use crate::syntax::matcher::parse_selector;
use crate::syntax::{Span, SyntaxError, Token, TokenKind};

/// How deep an expression may nest before the parser refuses it.
///
/// Prometheus has no limit and lets the stack decide; this crate cannot afford a crash
/// in a library, so the limit is explicit. 200 is far past any hand-written query and
/// still well inside a default stack.
pub const MAX_DEPTH: usize = 200;

/// Parses one PromQL expression.
///
/// # Errors
///
/// [`Error::Parse`] with a position for malformed input, and
/// [`Error::Unsupported`] for syntax that is valid PromQL but not implemented yet
/// (function calls, aggregations, range selectors, `offset`, `@`, bare strings).
pub fn parse(input: &str) -> Result<Expr> {
    let tokens = lexer::scan(input)?;
    if tokens.is_empty() {
        return Err(Error::Parse("expected an expression, found an empty query".into()));
    }
    let mut parser = Parser {
        tokens: &tokens,
        index: 0,
        depth: 0,
    };
    let expr = parser.expression(precedence::OR)?;
    parser.expect_end()?;
    Ok(expr)
}

struct Parser<'t> {
    tokens: &'t [Token],
    index: usize,
    depth: usize,
}

impl<'t> Parser<'t> {
    fn peek(&self) -> Option<&'t Token> {
        self.tokens.get(self.index)
    }

    fn next(&mut self) -> Option<&'t Token> {
        let token = self.tokens.get(self.index);
        if token.is_some() {
            self.index += 1;
        }
        token
    }

    /// Parses operators that bind at least as tightly as `min_precedence`.
    fn expression(&mut self, min_precedence: u8) -> Result<Expr> {
        self.enter()?;
        let mut lhs = self.unary()?;
        while let Some((op, precedence)) = self.peek_binary() {
            if precedence < min_precedence {
                break;
            }
            self.next();
            // Right-associative operators recurse at their own level so a chain groups
            // to the right; left-associative ones bump by one so it groups to the left.
            let next_min = if op.is_right_associative() {
                precedence
            } else {
                precedence + 1
            };
            let rhs = self.expression(next_min)?;
            let span = Span::new(lhs.span.start, rhs.span.end);
            lhs = Expr::new(
                ExprKind::Binary(BinaryExpr {
                    op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                }),
                span,
            );
        }
        self.leave();
        Ok(lhs)
    }

    fn unary(&mut self) -> Result<Expr> {
        let op = match self.peek().map(|token| token.kind) {
            Some(TokenKind::Plus) => Some(UnaryOp::Plus),
            Some(TokenKind::Minus) => Some(UnaryOp::Minus),
            _ => None,
        };
        let Some(op) = op else {
            return self.primary();
        };
        let operator = self.next().expect("peeked");
        // Unary binds like `*`, so its operand stops before `*`, `/`, `%`, `atan2` but
        // takes `^` with it.
        let operand = self.expression(precedence::POWER)?;
        let span = Span::new(operator.span.start, operand.span.end);
        Ok(Expr::new(
            ExprKind::Unary(UnaryExpr {
                op,
                expr: Box::new(operand),
            }),
            span,
        ))
    }

    fn primary(&mut self) -> Result<Expr> {
        let token = self
            .peek()
            .ok_or_else(|| Error::Parse("expected an expression, found the end of the query".into()))?;

        match token.kind {
            TokenKind::Number => {
                let token = self.next().expect("peeked");
                let value = parse_number(&token.text)
                    .map_err(|error| SyntaxError::at(error.to_string(), token.span))?;
                Ok(Expr::new(ExprKind::Number(value), token.span))
            }
            TokenKind::String => Err(unsupported_at(
                token,
                "a bare string literal",
                "TSDB-22",
            )),
            TokenKind::LeftParen => {
                let open = self.next().expect("peeked");
                let inner = self.expression(precedence::OR)?;
                match self.peek().map(|token| token.kind) {
                    Some(TokenKind::RightParen) => {
                        let close = self.next().expect("peeked");
                        Ok(Expr::new(
                            ExprKind::Paren(Box::new(inner)),
                            Span::new(open.span.start, close.span.end),
                        ))
                    }
                    _ => Err(SyntaxError::at(
                        "missing `)` for this `(`",
                        open.span,
                    )
                    .into()),
                }
            }
            TokenKind::Keyword => Err(unsupported_at(token, "a keyword here", "TSDB-22")),
            TokenKind::Identifier | TokenKind::LeftBrace => {
                let start = self.index;
                let (selector, consumed) = parse_selector(&self.tokens[start..])?;
                let token = self.next().expect("peeked");
                // Consume what the selector used; it does not know about this parser.
                self.index = start + consumed;
                let span = Span::new(token.span.start, self.tokens[self.index - 1].span.end);
                let span = if consumed == 1 { token.span } else { span };
                self.reject_unimplemented_suffix()?;
                Ok(Expr::new(ExprKind::VectorSelector(selector), span))
            }
            _ => Err(SyntaxError::at(
                format!("expected an expression, found {:?}", token.text),
                token.span,
            )
            .into()),
        }
    }

    /// Refuses the suffixes that belong to TSDB-22, by name.
    ///
    /// A generic "unexpected token" would be misleading: `rate(x[5m])` is valid PromQL
    /// that this build cannot read yet, not a mistake by the caller.
    fn reject_unimplemented_suffix(&self) -> Result<()> {
        let Some(token) = self.peek() else {
            return Ok(());
        };
        match token.kind {
            TokenKind::LeftParen => Err(unsupported_at(token, "a function call", "TSDB-22")),
            TokenKind::LeftBracket => Err(unsupported_at(token, "a range selector", "TSDB-22")),
            TokenKind::At => Err(unsupported_at(token, "an `@` modifier", "TSDB-22")),
            // `smoothed`, `anchored` and the `fill` modifiers extend a selector; they
            // are TSDB-22's, and naming them keeps a valid query out of the syntax-error
            // bucket.
            TokenKind::Identifier => match token.text.to_ascii_lowercase().as_str() {
                "smoothed" | "anchored" | "fill" | "fill_left" | "fill_right" => {
                    Err(unsupported_at(token, "a selector modifier", "TSDB-22"))
                }
                _ => Ok(()),
            },
            TokenKind::Keyword => match token.text.to_ascii_lowercase().as_str() {
                "offset" => Err(unsupported_at(token, "an `offset` modifier", "TSDB-22")),
                "bool" => Err(unsupported_at(token, "a `bool` modifier", "TSDB-22")),
                "by" | "without" => Err(unsupported_at(token, "an aggregation", "TSDB-22")),
                "on" | "ignoring" | "group_left" | "group_right" => {
                    Err(unsupported_at(token, "a vector-matching modifier", "TSDB-22"))
                }
                _ => Ok(()),
            },
            _ => Ok(()),
        }
    }

    fn peek_binary(&self) -> Option<(BinaryOp, u8)> {
        let token = self.peek()?;
        let op = match token.kind {
            TokenKind::Plus => BinaryOp::Add,
            TokenKind::Minus => BinaryOp::Sub,
            TokenKind::Star => BinaryOp::Mul,
            TokenKind::Slash => BinaryOp::Div,
            TokenKind::Percent => BinaryOp::Mod,
            TokenKind::Caret => BinaryOp::Pow,
            TokenKind::Equal => BinaryOp::Eql,
            TokenKind::NotEqual => BinaryOp::Neq,
            TokenKind::Greater => BinaryOp::Gtr,
            TokenKind::Less => BinaryOp::Lss,
            TokenKind::GreaterEqual => BinaryOp::Gte,
            TokenKind::LessEqual => BinaryOp::Lte,
            TokenKind::Keyword => match token.text.to_ascii_lowercase().as_str() {
                "and" => BinaryOp::And,
                "or" => BinaryOp::Or,
                "unless" => BinaryOp::Unless,
                "atan2" => BinaryOp::Atan2,
                _ => return None,
            },
            // The bitwise operators are identifiers, not keywords: `bitand` is also a
            // legal metric name, and only the parser's position knows which it is.
            TokenKind::Identifier => match token.text.to_ascii_lowercase().as_str() {
                "bitand" => BinaryOp::BitAnd,
                "bitor" => BinaryOp::BitOr,
                "bitxor" => BinaryOp::BitXor,
                _ => return None,
            },
            _ => return None,
        };
        Some((op, op.precedence()))
    }

    fn expect_end(&self) -> Result<()> {
        match self.peek() {
            Some(token) => Err(SyntaxError::at(
                format!("unexpected {:?} after the expression", token.text),
                token.span,
            )
            .into()),
            None => Ok(()),
        }
    }

    fn enter(&mut self) -> Result<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            let span = self.peek().map(|token| token.span).unwrap_or_default();
            return Err(SyntaxError::at(
                format!("expression nests deeper than {MAX_DEPTH} levels"),
                span,
            )
            .into());
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth -= 1;
    }
}

fn unsupported_at(token: &Token, what: &str, ticket: &str) -> Error {
    Error::Unsupported(format!(
        "{what} at bytes {}..{} is not parsed yet (Jira {ticket})",
        token.span.start, token.span.end
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::matcher::MatchOp;

    fn parsed(text: &str) -> Expr {
        parse(text).unwrap_or_else(|error| panic!("{text}: {error}"))
    }

    fn error(text: &str) -> Error {
        parse(text).expect_err(text)
    }

    #[test]
    fn multiplication_binds_tighter_than_addition() {
        let expr = parsed("1+2*3");
        assert_eq!(expr.to_string(), "1 + 2 * 3");
        let ExprKind::Binary(add) = &expr.kind else {
            panic!("expected a binary node, got {expr:?}");
        };
        assert_eq!(add.op, BinaryOp::Add);
        assert_eq!(add.rhs.binary_operator(), Some(BinaryOp::Mul));
    }

    #[test]
    fn unary_minus_applies_to_the_power_expression() {
        // `-1^2` is `-(1^2)`, which is -1; `(-1)^2` would be 1.
        let expr = parsed("-1^2");
        assert_eq!(expr.to_string(), "-1 ^ 2");
        let ExprKind::Unary(unary) = &expr.kind else {
            panic!("expected a unary node, got {expr:?}");
        };
        assert_eq!(unary.op, UnaryOp::Minus);
        assert_eq!(unary.expr.binary_operator(), Some(BinaryOp::Pow));
    }

    #[test]
    fn unary_binds_like_multiplication() {
        // `-a*b` groups as `(-a)*b`, not `-(a*b)`: they differ for `%` and `atan2`.
        let expr = parsed("x*-2");
        assert_eq!(expr.to_string(), "x * -2");

        let expr = parsed("-x%2");
        assert_eq!(expr.to_string(), "-x % 2");
        let ExprKind::Binary(remainder) = &expr.kind else {
            panic!("expected a binary node, got {expr:?}");
        };
        assert_eq!(remainder.op, BinaryOp::Mod);
        assert!(matches!(remainder.lhs.kind, ExprKind::Unary(_)));
    }

    #[test]
    fn set_operators_group_by_their_own_precedence() {
        let expr = parsed("a or b and c");
        assert_eq!(expr.to_string(), "a or b and c");
        let ExprKind::Binary(or) = &expr.kind else {
            panic!("expected `or` at the root, got {expr:?}");
        };
        assert_eq!(or.op, BinaryOp::Or);
        assert_eq!(or.rhs.binary_operator(), Some(BinaryOp::And));
    }

    #[test]
    fn power_associates_to_the_right() {
        let expr = parsed("2^3^2");
        assert_eq!(expr.to_string(), "2 ^ 3 ^ 2");
        let ExprKind::Binary(pow) = &expr.kind else {
            panic!("expected `^` at the root, got {expr:?}");
        };
        assert_eq!(pow.lhs.to_string(), "2", "left side is a single operand");
        assert_eq!(pow.rhs.binary_operator(), Some(BinaryOp::Pow));
    }

    #[test]
    fn subtraction_associates_to_the_left() {
        let expr = parsed("1-2-3");
        assert_eq!(expr.to_string(), "1 - 2 - 3");
        let ExprKind::Binary(sub) = &expr.kind else {
            panic!("expected `-` at the root, got {expr:?}");
        };
        assert_eq!(sub.rhs.to_string(), "3", "right side must not be `2 - 3`");
    }

    #[test]
    fn parentheses_override_the_table() {
        let expr = parsed("(1+2)*3");
        assert_eq!(expr.to_string(), "(1 + 2) * 3");
        assert_eq!(expr.binary_operator(), Some(BinaryOp::Mul));
    }

    #[test]
    fn comparisons_bind_looser_than_arithmetic() {
        let expr = parsed("1+2 > 3*4");
        assert_eq!(expr.to_string(), "1 + 2 > 3 * 4");
        assert_eq!(expr.binary_operator(), Some(BinaryOp::Gtr));
    }

    #[test]
    fn atan2_binds_like_multiplication() {
        let expr = parsed("x atan2 y * 2");
        assert_eq!(expr.to_string(), "x atan2 y * 2");
        let ExprKind::Binary(mul) = &expr.kind else {
            panic!("expected `*` at the root, got {expr:?}");
        };
        assert_eq!(mul.op, BinaryOp::Mul);
        assert_eq!(mul.lhs.binary_operator(), Some(BinaryOp::Atan2));
    }

    #[test]
    fn selectors_and_numbers_mix() {
        let expr = parsed(r#"api{job="x"} / 2"#);
        assert_eq!(expr.to_string(), r#"api{job="x"} / 2"#);
        let ExprKind::Binary(div) = &expr.kind else {
            panic!("expected `/`, got {expr:?}");
        };
        assert!(matches!(div.lhs.kind, ExprKind::VectorSelector(_)));
    }

    #[test]
    fn a_missing_operand_points_at_the_end() {
        let error = error("1+");
        assert!(error.is_parse(), "{error}");
        assert!(error.to_string().contains("end of the query"), "{error}");
    }

    #[test]
    fn a_missing_closing_parenthesis_points_at_the_open_one() {
        let error = error("(1 + 2");
        assert!(error.is_parse(), "{error}");
        assert!(error.to_string().contains("missing `)`"), "{error}");
    }

    #[test]
    fn an_empty_query_is_a_parse_error() {
        assert!(error("").is_parse());
        assert!(error("   ").is_parse());
    }

    #[test]
    fn a_hundred_levels_parse_but_a_pathological_one_is_refused() {
        let deep = format!("{}1{}", "(".repeat(100), ")".repeat(100));
        assert_eq!(parsed(&deep).to_string().chars().filter(|c| *c == '(').count(), 100);

        let too_deep = format!("{}1{}", "(".repeat(MAX_DEPTH + 5), ")".repeat(MAX_DEPTH + 5));
        let error = error(&too_deep);
        assert!(error.is_parse(), "{error}");
        assert!(error.to_string().contains("nests deeper"), "{error}");
    }

    #[test]
    fn unimplemented_constructs_are_unsupported_not_syntax_errors() {
        // Valid PromQL this build cannot read yet: a skip, not a failure.
        for text in [
            "rate(x[5m])",
            "x[5m]",
            "sum by (job) (x)",
            "x offset 5m",
            "x @ 100",
            "x > bool 1",
            r#""abc""#,
        ] {
            let error = parse(text).expect_err(text);
            assert!(error.is_unsupported(), "{text}: {error}");
            assert!(error.to_string().contains("TSDB-22"), "{text}: {error}");
        }
    }

    #[test]
    fn a_matcher_value_decodes_inside_an_expression() {
        let expr = parsed(r#"{path="a\nb"} == {path="a\nb"}"#);
        let ExprKind::Binary(compare) = &expr.kind else {
            panic!("expected a comparison, got {expr:?}");
        };
        let ExprKind::VectorSelector(selector) = &compare.lhs.kind else {
            panic!("expected a selector, got {expr:?}");
        };
        assert_eq!(selector.matchers[0].op, MatchOp::Equal);
        assert_eq!(selector.matchers[0].value, "a\nb");
    }

    #[test]
    fn the_bitwise_operators_bind_like_multiplication() {
        // Upstream's table puts BITAND/BITOR/BITXOR on the `*` level, so
        // `1 + 6 bitand 3 * 2 ^ 3` is `1 + ((6 bitand 3) * (2^3))`.
        let expr = parsed("1 + 6 bitand 3 * 2 ^ 3");
        assert_eq!(expr.to_string(), "1 + 6 bitand 3 * 2 ^ 3");
        let ExprKind::Binary(add) = &expr.kind else {
            panic!("expected `+` at the root, got {expr:?}");
        };
        assert_eq!(add.op, BinaryOp::Add);
        let ExprKind::Binary(mul) = &add.rhs.kind else {
            panic!("expected `*` on the right, got {expr:?}");
        };
        assert_eq!(mul.lhs.binary_operator(), Some(BinaryOp::BitAnd));
        assert_eq!(mul.rhs.binary_operator(), Some(BinaryOp::Pow));
    }

    #[test]
    fn a_bitwise_word_is_still_a_metric_name_in_operand_position() {
        // `bitand` is a legal metric name; only the position decides which it is.
        let expr = parsed("bitand{b=\"1\"} bitand 3");
        assert_eq!(expr.to_string(), "bitand{b=\"1\"} bitand 3");
        let ExprKind::Binary(op) = &expr.kind else {
            panic!("expected a binary node, got {expr:?}");
        };
        assert_eq!(op.op, BinaryOp::BitAnd);
        assert!(matches!(op.lhs.kind, ExprKind::VectorSelector(_)));

        assert!(matches!(parsed("bitand").kind, ExprKind::VectorSelector(_)));
    }

    #[test]
    fn a_stray_token_after_the_expression_is_reported() {
        let error = error("1 2");
        assert!(error.is_parse(), "{error}");
        assert!(error.to_string().contains("after the expression"), "{error}");
    }
}
