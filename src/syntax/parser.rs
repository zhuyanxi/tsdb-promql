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
    precedence, AggregateExpr, AggregateOp, At, BinaryExpr, BinaryOp, Call, Cardinality, Expr,
    ExprKind, Grouping, MatrixExpr, ModifiedExpr, SubqueryExpr, UnaryExpr, UnaryOp,
    VectorMatching,
};
use crate::syntax::lexer;
use crate::syntax::literal::{parse_duration, parse_number, parse_string};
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
    let output = parse_with_errors(input);
    let ParseOutput { expr, failures } = output;
    // The original error, not its rendering: `Unsupported` has to stay `Unsupported`,
    // or a flag-gated construct would be reported as a mistake by the caller.
    if let Some(failure) = failures.into_iter().next() {
        return Err(failure.error);
    }
    expr.ok_or_else(|| Error::Parse("expected an expression, found nothing to parse".into()))
}

/// One failure, with the span it points at.
struct Failure {
    error: Error,
    span: Option<Span>,
}

impl Failure {
    fn to_syntax_error(&self) -> SyntaxError {
        SyntaxError {
            message: self.error.to_string(),
            span: self.span,
        }
    }
}

/// What a parse produced: an expression, a list of failures, or both.
///
/// "Both" happens exactly when the input had more than one independent problem: recovery
/// keeps parsing so the caller can see all of them at once, and the tree built in the
/// meantime contains [`ExprKind::Error`] nodes. Such a tree is **not** a successful parse
/// — [`ParseOutput::expr`] is `None` whenever there is any failure, so a caller cannot
/// accidentally use a half-built tree.
#[derive(Debug)]
pub struct ParseOutput {
    expr: Option<Expr>,
    failures: Vec<Failure>,
}

impl std::fmt::Debug for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Failure")
            .field("error", &self.error.to_string())
            .field("span", &self.span)
            .finish()
    }
}

impl ParseOutput {
    /// The expression, when the input parsed without failures.
    pub fn expr(&self) -> Option<&Expr> {
        self.expr.as_ref()
    }

    /// Every failure, as a positioned syntax error, in source order.
    pub fn errors(&self) -> Vec<SyntaxError> {
        self.failures
            .iter()
            .map(Failure::to_syntax_error)
            .collect()
    }

    /// The first failure, which is the one a single-error API reports.
    pub fn first_error(&self) -> Option<SyntaxError> {
        self.failures.first().map(Failure::to_syntax_error)
    }

    /// True when the input parsed.
    pub fn is_ok(&self) -> bool {
        self.failures.is_empty()
    }

    /// How many failures were found.
    pub fn len(&self) -> usize {
        self.failures.len()
    }

    /// True when nothing failed.
    pub fn is_empty(&self) -> bool {
        self.failures.is_empty()
    }
}

/// Parses, recovering from errors so that every one is reported.
///
/// A lexer failure is reported as a single error: without tokens there is nothing to
/// recover *to*, and guessing would produce errors that do not exist in the input.
pub fn parse_with_errors(input: &str) -> ParseOutput {
    let tokens = match lexer::scan(input) {
        Ok(tokens) => tokens,
        Err(error) => {
            return ParseOutput {
                expr: None,
                failures: vec![Failure {
                    error,
                    span: None,
                }],
            }
        }
    };
    if tokens.is_empty() {
        return ParseOutput {
            expr: None,
            failures: vec![Failure {
                error: Error::Parse("expected an expression, found an empty query".into()),
                span: None,
            }],
        };
    }

    let mut parser = Parser {
        tokens: &tokens,
        index: 0,
        depth: 0,
        failures: Vec::new(),
    };
    let expr = match parser.expression(precedence::OR) {
        Ok(expr) => expr,
        // `primary` recovers, so this only fires when the failure is above it.
        Err(error) => {
            parser.record(error);
            parser.skip_to_end();
            Expr::new(ExprKind::Error, Span::new(0, input.len() as u32))
        }
    };
    if let Err(error) = parser.expect_end() {
        parser.record(error);
    }

    let failures = parser
        .failures
        .into_iter()
        .map(|mut failure| {
            let length = input.len() as u32;
            if let Some(span) = failure.span {
                failure.span = Some(Span::new(span.start.min(length), span.end.min(length)));
            }
            failure
        })
        .collect::<Vec<_>>();
    ParseOutput {
        expr: if failures.is_empty() { Some(expr) } else { None },
        failures,
    }
}

struct Parser<'t> {
    tokens: &'t [Token],
    index: usize,
    depth: usize,
    /// Failures so far. `primary` records here before recovering.
    failures: Vec<Failure>,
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
            let (return_bool, matching) = self.binary_modifiers(op)?;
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
                    return_bool,
                    matching,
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

    /// Parses one operand, recovering from a syntax error instead of aborting.
    ///
    /// The failure is recorded, the parser skips to where an expression can resume, and
    /// an [`ExprKind::Error`] node takes the place of what could not be built. That is
    /// what makes a second, independent error in the same input visible.
    fn primary(&mut self) -> Result<Expr> {
        let recorded_before = self.failures.len();
        let span = self.current_span();
        match self.primary_inner() {
            Ok(expr) => Ok(expr),
            Err(error) => {
                // Deeper parsers (matcher, literals) may have recorded their own error;
                // record only if nobody did, so one failure produces one error.
                if self.failures.len() == recorded_before {
                    self.record(error);
                }
                self.recover();
                Ok(Expr::new(ExprKind::Error, span))
            }
        }
    }

    fn primary_inner(&mut self) -> Result<Expr> {
        let token = self.peek().ok_or_else(|| {
            Error::Parse("expected an expression, found the end of the query".into())
        })?;

        let base = match token.kind {
            TokenKind::Number => {
                let token = self.next().expect("peeked");
                let value = parse_number(&token.text)
                    .map_err(|error| SyntaxError::at(error.to_string(), token.span))?;
                Expr::new(ExprKind::Number(value), token.span)
            }
            TokenKind::String => {
                let token = self.next().expect("peeked");
                let value = parse_string(&token.text)
                    .map_err(|error| SyntaxError::at(error.to_string(), token.span))?;
                Expr::new(ExprKind::String(value), token.span)
            }
            TokenKind::Duration => {
                let token = self.next().expect("peeked");
                let milliseconds = parse_duration(&token.text)
                    .map_err(|error| SyntaxError::at(error.to_string(), token.span))?;
                Expr::new(ExprKind::Duration(milliseconds), token.span)
            }
            TokenKind::LeftParen => {
                let open = self.next().expect("peeked");
                let inner = self.expression(precedence::OR)?;
                match self.peek().map(|token| token.kind) {
                    Some(TokenKind::RightParen) => {
                        let close = self.next().expect("peeked");
                        Expr::new(
                            ExprKind::Paren(Box::new(inner)),
                            Span::new(open.span.start, close.span.end),
                        )
                    }
                    _ => return Err(missing_paren(open)),
                }
            }
            TokenKind::Keyword => return Err(unsupported_at(token, "a keyword here", "TSDB-22")),
            TokenKind::LeftBrace => self.selector_expression()?,
            TokenKind::Identifier => {
                if let Some(op) = AggregateOp::from_name(&token.text) {
                    if self.starts_aggregation() {
                        // Falls through to `postfix`, because `sum(x)[5m:]` is a
                        // subquery over an aggregation.
                        let aggregate = self.aggregate(op)?;
                        return self.postfix(aggregate);
                    }
                }
                if self.peek_at(1).map(|token| token.kind) == Some(TokenKind::LeftParen) {
                    self.call()?
                } else {
                    self.selector_expression()?
                }
            }
            _ => {
                return Err(SyntaxError::at(
                    format!("expected an expression, found {:?}", token.text),
                    token.span,
                )
                .into())
            }
        };

        self.postfix(base)
    }

    /// A selector, with the metric name already a matcher.
    fn selector_expression(&mut self) -> Result<Expr> {
        let start = self.index;
        let (selector, consumed) = parse_selector(&self.tokens[start..])?;
        let first = &self.tokens[start];
        let span = if consumed == 1 {
            first.span
        } else {
            Span::new(first.span.start, self.tokens[start + consumed - 1].span.end)
        };
        self.index = start + consumed;
        Ok(Expr::new(ExprKind::VectorSelector(selector), span))
    }

    /// `name(arg, ...)`, including the zero-argument form.
    fn call(&mut self) -> Result<Expr> {
        let name = self.next().expect("peeked");
        let open = self.next().expect("peeked");
        let mut args = Vec::new();
        if self.peek().map(|token| token.kind) == Some(TokenKind::RightParen) {
            let close = self.next().expect("peeked");
            return Ok(Expr::new(
                ExprKind::Call(Call {
                    func: name.text.clone(),
                    args,
                }),
                Span::new(name.span.start, close.span.end),
            ));
        }
        loop {
            args.push(self.expression(precedence::OR)?);
            match self.peek().map(|token| token.kind) {
                Some(TokenKind::Comma) => {
                    self.next();
                }
                Some(TokenKind::RightParen) => {
                    let close = self.next().expect("peeked");
                    return Ok(Expr::new(
                        ExprKind::Call(Call {
                            func: name.text.clone(),
                            args,
                        }),
                        Span::new(name.span.start, close.span.end),
                    ));
                }
                _ => return Err(missing_paren(open)),
            }
        }
    }

    /// `sum by (a) (x)`, `sum(x) by (a)`, `topk(5, x)`.
    fn aggregate(&mut self, op: AggregateOp) -> Result<Expr> {
        let name = self.next().expect("peeked");
        let grouping_before = self.grouping()?;
        let open = self
            .next()
            .ok_or_else(|| missing_paren(name))?;
        if open.kind != TokenKind::LeftParen {
            return Err(unexpected(open, "`(` after the aggregation"));
        }

        let mut param = None;
        let mut expr;
        if op.takes_parameter() {
            param = Some(Box::new(self.expression(precedence::OR)?));
            match self.peek().map(|token| token.kind) {
                Some(TokenKind::Comma) => {
                    self.next();
                }
                _ => {
                    return Err(SyntaxError::at(
                        format!(
                            "{}() takes a parameter and an expression, separated by a comma",
                            op.as_str()
                        ),
                        name.span,
                    )
                    .into())
                }
            }
        }
        expr = self.expression(precedence::OR)?;
        // A second argument means the caller used a form this operator does not have.
        if self.peek().map(|token| token.kind) == Some(TokenKind::Comma) {
            return Err(SyntaxError::at(
                format!("{}() takes {} argument(s)", op.as_str(), op.expected_arguments()),
                name.span,
            )
            .into());
        }
        let close = match self.peek() {
            Some(token) if token.kind == TokenKind::RightParen => self.next().expect("peeked"),
            _ => return Err(missing_paren(open)),
        };

        let grouping_after = self.grouping()?;
        let grouping = match (grouping_before.labels.is_empty(), grouping_after.labels.is_empty()) {
            (false, false) => {
                return Err(SyntaxError::at(
                    "grouping specified twice: use `by`/`without` before or after the arguments",
                    name.span,
                )
                .into())
            }
            (_, false) => grouping_after,
            _ => grouping_before,
        };
        let _ = &mut expr;
        Ok(Expr::new(
            ExprKind::Aggregate(AggregateExpr {
                op,
                grouping,
                param,
                expr: Box::new(expr),
            }),
            Span::new(name.span.start, close.span.end),
        ))
    }

    /// True when the aggregate name is followed by something an aggregation can take.
    fn starts_aggregation(&self) -> bool {
        match self.peek_at(1).map(|token| token.kind) {
            Some(TokenKind::LeftParen) => true,
            Some(TokenKind::Keyword) => self
                .peek_at(1)
                .map(|token| matches!(token.text.to_ascii_lowercase().as_str(), "by" | "without"))
                .unwrap_or(false),
            _ => false,
        }
    }

    /// `by (a, b)` / `without (a, b)`, or the empty grouping when neither is present.
    fn grouping(&mut self) -> Result<Grouping> {
        let without = match self.peek() {
            Some(token) if token.kind == TokenKind::Keyword => {
                match token.text.to_ascii_lowercase().as_str() {
                    "by" => false,
                    "without" => true,
                    _ => return Ok(Grouping::default()),
                }
            }
            _ => return Ok(Grouping::default()),
        };
        let keyword = self.next().expect("peeked");
        let open = match self.next() {
            Some(token) if token.kind == TokenKind::LeftParen => token,
            Some(token) => return Err(unexpected(token, "`(` after by/without")),
            None => return Err(missing_paren(keyword)),
        };
        let labels = self.label_names()?;
        match self.peek() {
            Some(token) if token.kind == TokenKind::RightParen => {
                self.next();
            }
            _ => return Err(missing_paren(open)),
        }
        Ok(Grouping { labels, without })
    }

    /// A comma-separated list of label names, up to the closing parenthesis.
    fn label_names(&mut self) -> Result<Vec<String>> {
        let mut labels = Vec::new();
        if self.peek().map(|token| token.kind) == Some(TokenKind::RightParen) {
            return Ok(labels);
        }
        loop {
            let token = match self.next() {
                // Quoted label names (UTF-8 names, TSDB-22's lexer accepts them) and
                // keywords (`sum without(and, by)` are names, not operators) are legal.
                Some(token)
                    if matches!(
                        token.kind,
                        TokenKind::Identifier | TokenKind::Keyword | TokenKind::String
                    ) =>
                {
                    token
                }
                Some(token) => return Err(unexpected(token, "a label name")),
                None => return Err(Error::Parse("expected a label name".into())),
            };
            let name = if token.kind == TokenKind::String {
                parse_string(&token.text)
                    .map_err(|error| SyntaxError::at(error.to_string(), token.span))?
            } else {
                token.text.clone()
            };
            labels.push(name);
            match self.peek().map(|token| token.kind) {
                Some(TokenKind::Comma) => {
                    self.next();
                    // A trailing comma before `)` is allowed.
                    if self.peek().map(|token| token.kind) == Some(TokenKind::RightParen) {
                        return Ok(labels);
                    }
                }
                Some(TokenKind::RightParen) => return Ok(labels),
                _ => {
                    return Err(match self.peek() {
                        Some(token) => unexpected(token, "`,` or `)`"),
                        None => Error::Parse("expected `)`".into()),
                    })
                }
            }
        }
    }

    /// Postfix modifiers: `[range]`, `[range:step]`, `offset <duration>`, `@ <time>`.
    fn postfix(&mut self, mut expr: Expr) -> Result<Expr> {
        let mut offset_ms: Option<i64> = None;
        let mut at: Option<At> = None;
        let start = expr.span.start;
        let mut end = expr.span.end;
        while let Some(token) = self.peek() {
            match token.kind {
                TokenKind::LeftBracket => {
                    let open = self.next().expect("peeked");
                    let range_ms = self.duration("a range")?;
                    if matches!(expr.kind, ExprKind::Subquery(_)) {
                        return Err(SyntaxError::at(
                            "a subquery may not be nested directly in another subquery",
                            open.span,
                        )
                        .into());
                    }
                    if self.peek().map(|token| token.kind) == Some(TokenKind::Colon) {
                        self.next();
                        let step_ms = match self.peek().map(|token| token.kind) {
                            Some(TokenKind::Duration) => Some(self.duration("a step")?),
                            _ => None,
                        };
                        let close = self.close_bracket(open)?;
                        end = close.span.end;
                        expr = Expr::new(
                            ExprKind::Subquery(SubqueryExpr {
                                expr: Box::new(expr),
                                range_ms,
                                step_ms,
                            }),
                            Span::new(start, end),
                        );
                        continue;
                    }
                    if !matches!(self.peek().map(|token| token.kind), Some(TokenKind::RightBracket)) {
                        // `[1h/2]`, `[30:10]` and friends are the duration-expression
                        // extension; the flag is TSDB-65's.
                        if let Some(token) = self.peek() {
                            if matches!(
                                token.kind,
                                TokenKind::Plus
                                    | TokenKind::Minus
                                    | TokenKind::Star
                                    | TokenKind::Slash
                                    | TokenKind::Percent
                                    | TokenKind::Caret
                            ) {
                                return Err(unsupported_at(
                                    token,
                                    "a duration expression",
                                    "TSDB-65",
                                ));
                            }
                        }
                    }
                    let close = self.close_bracket(open)?;
                    if matches!(expr.kind, ExprKind::Modified(_)) {
                        return Err(SyntaxError::at(
                            "a range must come before `offset`/`@`, not after: write `x[5m] offset 1m`",
                            open.span,
                        )
                        .into());
                    }
                    if !matches!(expr.kind, ExprKind::VectorSelector(_)) {
                        return Err(SyntaxError::at(
                            "ranges are only allowed for vector selectors",
                            open.span,
                        )
                        .into());
                    }
                    end = close.span.end;
                    expr = Expr::new(
                        ExprKind::Matrix(MatrixExpr {
                            expr: Box::new(expr),
                            range_ms,
                        }),
                        Span::new(start, end),
                    );
                }
                TokenKind::Keyword if token.text.eq_ignore_ascii_case("offset") => {
                    let keyword = self.next().expect("peeked");
                    if offset_ms.is_some() {
                        return Err(SyntaxError::at(
                            "`offset` may only be given once",
                            keyword.span,
                        )
                        .into());
                    }
                    let negative = match self.peek().map(|token| token.kind) {
                        Some(TokenKind::Minus) => {
                            self.next();
                            true
                        }
                        Some(TokenKind::Plus) => {
                            self.next();
                            false
                        }
                        _ => false,
                    };
                    let value = self.duration("an offset")?;
                    offset_ms = Some(if negative { -value } else { value });
                }
                // The experimental selector modifiers extend an expression, so they are
                // recognised here and refused by name rather than as stray tokens.
                TokenKind::Identifier
                    if matches!(
                        token.text.to_ascii_lowercase().as_str(),
                        "smoothed" | "anchored" | "fill" | "fill_left" | "fill_right"
                    ) =>
                {
                    return Err(unsupported_at(token, "a selector modifier", "TSDB-65"))
                }
                TokenKind::At => {
                    let operator = self.next().expect("peeked");
                    if at.is_some() {
                        return Err(SyntaxError::at(
                            "`@` may only be given once",
                            operator.span,
                        )
                        .into());
                    }
                    at = Some(self.at_modifier()?);
                }
                _ => break,
            }
            end = self.tokens[self.index - 1].span.end;
        }

        if offset_ms.is_none() && at.is_none() {
            return Ok(expr);
        }
        Ok(Expr::new(
            ExprKind::Modified(ModifiedExpr {
                expr: Box::new(expr),
                offset_ms,
                at,
            }),
            Span::new(start, end),
        ))
    }

    /// `@ 100`, `@ start()`, `@ end()`.
    fn at_modifier(&mut self) -> Result<At> {
        let token = self
            .peek()
            .ok_or_else(|| Error::Parse("`@` needs a timestamp or start()/end()".into()))?;
        let negative = match token.kind {
            TokenKind::Minus => {
                self.next();
                true
            }
            _ => false,
        };
        let token = self
            .peek()
            .ok_or_else(|| Error::Parse("`@` needs a timestamp or start()/end()".into()))?;
        if token.kind == TokenKind::Number {
            let token = self.next().expect("peeked");
            let seconds = parse_number(&token.text)
                .map_err(|error| SyntaxError::at(error.to_string(), token.span))?;
            if !seconds.is_finite() {
                return Err(SyntaxError::at(
                    "`@` needs a finite timestamp",
                    token.span,
                )
                .into());
            }
            let milliseconds = (seconds * 1000.0).round() as i64;
            return Ok(At::Absolute(if negative { -milliseconds } else { milliseconds }));
        }
        if token.kind == TokenKind::Duration {
            // `@ 100s` and `@ 1m40s` are accepted, and mean the timestamp the duration
            // spells; only a bare number is seconds.
            let token = self.next().expect("peeked");
            let milliseconds =
                parse_duration(&token.text).map_err(|error| SyntaxError::at(error.to_string(), token.span))?;
            return Ok(At::Absolute(if negative { -milliseconds } else { milliseconds }));
        }
        if token.kind == TokenKind::Identifier {
            let name = token.text.to_ascii_lowercase();
            if name == "start" || name == "end" {
                let token = self.next().expect("peeked");
                // `start`/`end` are used as functions here, so the parentheses must be
                // there: `@ start` alone is not PromQL.
                for expected in [TokenKind::LeftParen, TokenKind::RightParen] {
                    match self.peek() {
                        Some(next) if next.kind == expected => {
                            self.next();
                        }
                        _ => {
                            return Err(SyntaxError::at(
                                format!("`@ {}()` needs empty parentheses", name),
                                token.span,
                            )
                            .into())
                        }
                    }
                }
                return Ok(if name == "start" { At::Start } else { At::End });
            }
        }
        Err(SyntaxError::at(
            "`@` needs a timestamp or start()/end()",
            token.span,
        )
        .into())
    }

    fn duration(&mut self, what: &str) -> Result<i64> {
        match self.peek() {
            Some(token) if token.kind == TokenKind::Duration => {
                let token = self.next().expect("peeked");
                parse_duration(&token.text)
                    .map_err(|error| SyntaxError::at(error.to_string(), token.span).into())
            }
            // A bare number or an arithmetic expression where a duration belongs is the
            // duration-expression extension (`promql-duration-expr`), which is TSDB-65's
            // flag. Calling it a syntax error would make a valid-but-gated query look
            // like a mistake by the caller.
            Some(token)
                if matches!(
                    token.kind,
                    TokenKind::Number
                        | TokenKind::Identifier
                        | TokenKind::LeftParen
                        | TokenKind::Minus
                ) =>
            {
                Err(unsupported_at(token, "a duration expression", "TSDB-65"))
            }
            Some(token) => Err(unexpected(token, what)),
            None => Err(Error::Parse(format!("expected {what}"))),
        }
    }

    fn close_bracket(&mut self, open: &Token) -> Result<&'t Token> {
        match self.peek() {
            Some(token) if token.kind == TokenKind::RightBracket => Ok(self.next().expect("peeked")),
            _ => Err(SyntaxError::at("missing `]` for this `[`", open.span).into()),
        }
    }

    /// Records one error, with the span the message already carries when it has one.
    ///
    /// The parser's own errors are built as `SyntaxError`s with a span; errors that come
    /// back from the matcher or a literal have already been turned into `Error::Parse`,
    /// whose text names the bytes. The span is then the token the failure started at,
    /// which is still inside the right construct.
    fn record(&mut self, error: Error) {
        // The message names the bytes when the inner parser knew them; otherwise the
        // failure points at the token it started from.
        let text = error.to_string();
        let span = text
            .rsplit_once("(at bytes ")
            .and_then(|(_, rest)| rest.strip_suffix(')'))
            .and_then(|range| range.split_once(".."))
            .and_then(|(start, end)| Some(Span::new(start.parse().ok()?, end.parse().ok()?)))
            .or_else(|| Some(self.current_span()));
        // The span is structured from here on, so keeping the textual copy would print
        // the position twice.
        let message = match text.rsplit_once(" (at bytes ") {
            Some((head, tail)) if tail.ends_with(')') => head.to_string(),
            _ => text.clone(),
        };
        let error = match error {
            Error::Parse(_) => Error::Parse(without_category_prefix(&message).to_string()),
            other => other,
        };
        self.failures.push(Failure { error, span });
    }

    fn current_span(&self) -> Span {
        self.peek()
            .map(|token| token.span)
            .unwrap_or_else(|| {
                self.tokens
                    .last()
                    .map(|token| token.span)
                    .unwrap_or_default()
            })
    }

    fn skip_to_end(&mut self) {
        self.index = self.tokens.len();
    }

    /// Advances to the next place an expression could resume.
    ///
    /// Closing brackets are consumed: they belong to the construct that just failed, and
    /// stopping inside it would make the enclosing parse report a second, invented error
    /// about an unbalanced bracket instead of looking for the next real one. The skip
    /// stops at a comma (an argument list continues) or a binary operator (the enclosing
    /// expression continues), so `foo{a=} + bar{b=}` reports two errors rather than one
    /// plus a cascade.
    fn recover(&mut self) {
        let mut moved = false;
        while let Some(token) = self.peek() {
            if token.kind == TokenKind::Comma || self.peek_binary().is_some() {
                break;
            }
            self.next();
            moved = true;
        }
        if !moved {
            self.next();
        }
    }

    fn peek_at(&self, ahead: usize) -> Option<&'t Token> {
        self.tokens.get(self.index + ahead)
    }

    /// `bool`, `on(...)`, `ignoring(...)`, `group_left(...)`, `group_right(...)`.
    ///
    /// Upstream requires `bool` first, then the matching modifier; the order is not a
    /// stylistic preference, it is the grammar.
    fn binary_modifiers(&mut self, op: BinaryOp) -> Result<(bool, VectorMatching)> {
        let mut matching = VectorMatching::one_to_one();
        let mut return_bool = false;

        if let Some(token) = self.peek() {
            if token.kind == TokenKind::Keyword && token.text.eq_ignore_ascii_case("bool") {
                if !matches!(
                    op.precedence(),
                    precedence::COMPARISON
                ) {
                    return Err(SyntaxError::at(
                        "`bool` is only allowed on comparison operators",
                        token.span,
                    )
                    .into());
                }
                self.next();
                return_bool = true;
            }
        }

        let mut saw_matching_clause = false;
        if let Some(token) = self.peek() {
            if token.kind == TokenKind::Keyword {
                match token.text.to_ascii_lowercase().as_str() {
                    "on" | "ignoring" => {
                        let keyword = self.next().expect("peeked");
                        matching.on = keyword.text.eq_ignore_ascii_case("on");
                        let open = match self.next() {
                            Some(token) if token.kind == TokenKind::LeftParen => token,
                            Some(token) => return Err(unexpected(token, "`(` after on/ignoring")),
                            None => return Err(missing_paren(keyword)),
                        };
                        matching.labels = self.label_names()?;
                        match self.peek() {
                            Some(token) if token.kind == TokenKind::RightParen => {
                                self.next();
                            }
                            _ => return Err(missing_paren(open)),
                        }
                        saw_matching_clause = true;
                    }
                    _ => {}
                }
            }
        }

        if let Some(token) = self.peek() {
            if token.kind == TokenKind::Keyword {
                match token.text.to_ascii_lowercase().as_str() {
                    "group_left" | "group_right" => {
                        let keyword = self.next().expect("peeked");
                        // Upstream's grammar only allows `group_*` after `on()` or
                        // `ignoring()`: a grouping modifier with no matching clause has
                        // nothing to group against.
                        if !saw_matching_clause {
                            return Err(SyntaxError::at(
                                "`group_left`/`group_right` need `on(...)` or `ignoring(...)` first",
                                keyword.span,
                            )
                            .into());
                        }
                        matching.card = if keyword.text.eq_ignore_ascii_case("group_left") {
                            Cardinality::ManyToOne
                        } else {
                            Cardinality::OneToMany
                        };
                        if self.peek().map(|token| token.kind) == Some(TokenKind::LeftParen) {
                            let open = self.next().expect("peeked");
                            matching.include = self.label_names()?;
                            match self.peek() {
                                Some(token) if token.kind == TokenKind::RightParen => {
                                    self.next();
                                }
                                _ => return Err(missing_paren(open)),
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        // `fill(...)` comes after the group modifier, so it is checked once at the end.
        if let Some(token) = self.peek() {
            if token.kind == TokenKind::Identifier
                && matches!(
                    token.text.to_ascii_lowercase().as_str(),
                    "fill" | "fill_left" | "fill_right"
                )
            {
                return Err(unsupported_at(token, "a `fill` modifier", "TSDB-65"));
            }
        }

        Ok((return_bool, matching))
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
            TokenKind::TrimLower => BinaryOp::TrimLower,
            TokenKind::TrimUpper => BinaryOp::TrimUpper,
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

fn unexpected(token: &Token, expected: &str) -> Error {
    SyntaxError::at(
        format!("expected {expected}, found {:?}", token.text),
        token.span,
    )
    .into()
}

fn missing_paren(open: &Token) -> Error {
    SyntaxError::at("missing `)` for this `(`", open.span).into()
}

/// Removes the category prefix an inner parser already added.
///
/// Wrapping sites turn an `Error` into a `SyntaxError` with `error.to_string()`, which
/// reads `parse error: …`. Presenting that again would say it twice; the category is
/// carried by the error type, not by the text.
fn without_category_prefix(message: &str) -> &str {
    let mut rest = message;
    while let Some(stripped) = rest.strip_prefix("parse error: ") {
        rest = stripped;
    }
    rest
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

    fn error_for(text: &str) -> Error {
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
        let error = error_for("1+");
        assert!(error.is_parse(), "{error}");
        assert!(error.to_string().contains("end of the query"), "{error}");
    }

    #[test]
    fn a_missing_closing_parenthesis_points_at_the_open_one() {
        let error = error_for("(1 + 2");
        assert!(error.is_parse(), "{error}");
        assert!(error.to_string().contains("missing `)`"), "{error}");
    }

    #[test]
    fn an_empty_query_is_a_parse_error() {
        assert!(error_for("").is_parse());
        assert!(error_for("   ").is_parse());
    }

    #[test]
    fn a_hundred_levels_parse_but_a_pathological_one_is_refused() {
        let deep = format!("{}1{}", "(".repeat(100), ")".repeat(100));
        assert_eq!(parsed(&deep).to_string().chars().filter(|c| *c == '(').count(), 100);

        let too_deep = format!("{}1{}", "(".repeat(MAX_DEPTH + 5), ")".repeat(MAX_DEPTH + 5));
        let error = error_for(&too_deep);
        assert!(error.is_parse(), "{error}");
        assert!(error.to_string().contains("nests deeper"), "{error}");
    }

    #[test]
    fn only_the_experimental_selector_modifiers_are_still_unsupported() {
        // Valid PromQL this build cannot read yet: a skip, not a failure. Everything
        // else in the grammar now parses.
        for text in ["x smoothed", "y anchored", "z fill 0", "w fill_left 1"] {
            let error = parse(text).expect_err(text);
            assert!(error.is_unsupported(), "{text}: {error}");
            assert!(error.to_string().contains("TSDB-65"), "{text}: {error}");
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
    fn an_aggregation_keeps_its_grouping() {
        let expr = parsed("sum by (job) (rate(x[5m]))");
        assert_eq!(expr.to_string(), "sum by (job) (rate(x[5m]))");
        let ExprKind::Aggregate(aggregate) = &expr.kind else {
            panic!("expected an aggregate, got {expr:?}");
        };
        assert_eq!(aggregate.op, AggregateOp::Sum);
        assert_eq!(aggregate.grouping.labels, vec!["job".to_string()]);
        assert!(!aggregate.grouping.without);
        assert!(aggregate.param.is_none());
    }

    #[test]
    fn grouping_may_follow_the_arguments_and_means_the_same_thing() {
        // The spans differ because the text does; the shape must not.
        let before = parsed("sum by (job) (x)");
        let after = parsed("sum(x) by (job)");
        assert_eq!(before.to_string(), after.to_string());
        let (ExprKind::Aggregate(a), ExprKind::Aggregate(b)) = (&before.kind, &after.kind) else {
            panic!("expected aggregates");
        };
        assert_eq!(a.op, b.op);
        assert_eq!(a.grouping, b.grouping);
        assert_eq!(a.param, b.param);
        assert_eq!(a.expr.to_string(), b.expr.to_string());
    }

    #[test]
    fn without_and_empty_groupings_survive() {
        let expr = parsed("sum without (instance, pod) (x)");
        let ExprKind::Aggregate(aggregate) = &expr.kind else {
            panic!("expected an aggregate, got {expr:?}");
        };
        assert!(aggregate.grouping.without);
        assert_eq!(aggregate.grouping.labels, vec!["instance", "pod"]);

        // `sum by () (x)` groups everything together; it is legal and means "no labels".
        let expr = parsed("sum by () (x)");
        let ExprKind::Aggregate(aggregate) = &expr.kind else {
            panic!("expected an aggregate, got {expr:?}");
        };
        assert!(aggregate.grouping.labels.is_empty());
    }

    #[test]
    fn an_aggregation_with_a_parameter_splits_its_arguments() {
        let expr = parsed("topk(5, x)");
        assert_eq!(expr.to_string(), "topk(5, x)");
        let ExprKind::Aggregate(aggregate) = &expr.kind else {
            panic!("expected an aggregate, got {expr:?}");
        };
        assert_eq!(aggregate.op, AggregateOp::Topk);
        assert_eq!(aggregate.param.as_ref().expect("param").to_string(), "5");
        assert_eq!(aggregate.expr.to_string(), "x");

        // `quantile` and `count_values` have the same shape.
        assert!(matches!(
            parsed("quantile(0.9, x)").kind,
            ExprKind::Aggregate(_)
        ));
        assert!(matches!(
            parsed(r#"count_values("code", x)"#).kind,
            ExprKind::Aggregate(_)
        ));
    }

    #[test]
    fn a_missing_parameter_separator_is_reported() {
        // `topk(v, 5)` and `topk(5 v)` are both wrong, in different ways.
        let error = error_for("topk(v)");
        assert!(error.is_parse(), "{error}");
        assert!(error.to_string().contains("parameter and an expression"), "{error}");

        let error = error_for("sum(1, 2)");
        assert!(error.is_parse(), "{error}");
        assert!(error.to_string().contains("takes 1 argument"), "{error}");
    }

    #[test]
    fn a_grouping_given_twice_is_refused() {
        let error = error_for("sum by (a) (x) by (b)");
        assert!(error.is_parse(), "{error}");
        assert!(error.to_string().contains("grouping specified twice"), "{error}");
    }

    #[test]
    fn a_zero_argument_call_is_a_call() {
        let expr = parsed("time()");
        assert_eq!(expr.to_string(), "time()");
        let ExprKind::Call(call) = &expr.kind else {
            panic!("expected a call, got {expr:?}");
        };
        assert_eq!(call.func, "time");
        assert!(call.args.is_empty());
    }

    #[test]
    fn arguments_are_separated_and_nested() {
        let expr = parsed(r#"label_replace(up, "dst", "$1", "job", "(.*)")"#);
        let ExprKind::Call(call) = &expr.kind else {
            panic!("expected a call, got {expr:?}");
        };
        assert_eq!(call.args.len(), 5);
        assert_eq!(call.args[1].to_string(), r#""dst""#);
    }

    #[test]
    fn an_unknown_function_still_parses() {
        // Whether the name exists is the semantic layer's question (TSDB-28); the
        // parser's job is the shape. A wrong verdict here would be a parse error for a
        // query Prometheus rejects as unknown — the corpus cares about the difference.
        let expr = parsed("no_such_function(x)");
        assert_eq!(expr.to_string(), "no_such_function(x)");
    }

    #[test]
    fn a_range_selector_attaches_only_to_a_selector() {
        assert_eq!(parsed("x[5m]").to_string(), "x[5m]");
        let error = error_for("(x)[5m]");
        assert!(error.is_parse(), "{error}");
        assert!(error.to_string().contains("only allowed for vector selectors"), "{error}");
    }

    #[test]
    fn a_subquery_may_wrap_any_expression() {
        assert_eq!(parsed("x[5m:1m]").to_string(), "x[5m:1m]");
        assert_eq!(parsed("x[5m:]").to_string(), "x[5m:]");
        // A subquery over a call is what makes `rate(x[5m])[1h:5m]` legal.
        assert_eq!(
            parsed("rate(x[5m])[1h:5m]").to_string(),
            "rate(x[5m])[1h:5m]"
        );
    }

    #[test]
    fn at_and_offset_are_recorded_regardless_of_order() {
        let at_first = parsed("x @ 100 offset 5m");
        let offset_first = parsed("x offset 5m @ 100");
        assert_eq!(at_first, offset_first, "order must not change the tree");

        assert_eq!(at_first.to_string(), "x offset 5m @ 100");
        let ExprKind::Modified(modified) = &at_first.kind else {
            panic!("expected a modified node, got {at_first:?}");
        };
        assert_eq!(modified.offset_ms, Some(300_000));
        assert_eq!(modified.at, Some(At::Absolute(100_000)));
    }

    #[test]
    fn start_and_end_mark_the_query_bounds() {
        assert_eq!(parsed("x @ start()").to_string(), "x @ start()");
        assert_eq!(parsed("x @ end()").to_string(), "x @ end()");
        let error = error_for("x @ start");
        assert!(error.to_string().contains("empty parentheses"), "{error}");
    }

    #[test]
    fn a_negative_offset_looks_forward() {
        let expr = parsed("x offset -5m");
        let ExprKind::Modified(modified) = &expr.kind else {
            panic!("expected a modified node, got {expr:?}");
        };
        assert_eq!(modified.offset_ms, Some(-300_000));
        assert_eq!(expr.to_string(), "x offset -5m");
    }

    #[test]
    fn a_modifier_may_only_be_given_once() {
        for text in ["x offset 5m offset 1m", "x @ 1 @ 2"] {
            let error = error_for(text);
            assert!(error.is_parse(), "{text}: {error}");
            assert!(error.to_string().contains("only be given once"), "{text}: {error}");
        }
    }

    #[test]
    fn the_bool_modifier_turns_a_filter_into_a_value() {
        let expr = parsed("x > bool 1");
        let ExprKind::Binary(binary) = &expr.kind else {
            panic!("expected a binary node, got {expr:?}");
        };
        assert!(binary.return_bool);
        assert_eq!(binary.op, BinaryOp::Gtr);
    }

    #[test]
    fn bool_is_refused_on_a_non_comparison() {
        let error = error_for("x + bool 1");
        assert!(error.is_parse(), "{error}");
        assert!(error.to_string().contains("only allowed on comparison"), "{error}");
    }

    #[test]
    fn vector_matching_modifiers_are_recorded() {
        let expr = parsed("a / on(job) b");
        let ExprKind::Binary(binary) = &expr.kind else {
            panic!("expected a binary node, got {expr:?}");
        };
        assert!(binary.matching.on);
        assert_eq!(binary.matching.labels, vec!["job".to_string()]);

        let expr = parsed("a / ignoring(instance) group_left(code) b");
        let ExprKind::Binary(binary) = &expr.kind else {
            panic!("expected a binary node, got {expr:?}");
        };
        assert!(!binary.matching.on);
        assert_eq!(binary.matching.labels, vec!["instance".to_string()]);
        assert_eq!(
            binary.matching.card,
            Cardinality::ManyToOne,
            "group_left means many on the left, as upstream names it"
        );
        assert_eq!(binary.matching.include, vec!["code".to_string()]);
    }

    #[test]
    fn a_group_modifier_without_parentheses_names_no_labels() {
        let expr = parsed("a * on(job) group_right b");
        let ExprKind::Binary(binary) = &expr.kind else {
            panic!("expected a binary node, got {expr:?}");
        };
        assert_eq!(binary.matching.card, Cardinality::OneToMany, "group_right");
        assert!(binary.matching.include.is_empty());
    }

    #[test]
    fn a_group_modifier_needs_a_matching_clause_first() {
        // Upstream's grammar only allows `group_*` after `on()`/`ignoring()`: there is
        // nothing to group against otherwise.
        for text in ["a * group_left(b) c", "a * group_right c"] {
            let error = error_for(text);
            assert!(error.is_parse(), "{text}: {error}");
            assert!(
                error.to_string().contains("need `on(...)` or `ignoring(...)`"),
                "{text}: {error}"
            );
        }
        assert!(parse("a * on() group_left c").is_ok(), "an empty on() is legal");
    }

    #[test]
    fn a_duration_is_a_value_too() {
        // `number_duration_literal` is an expression upstream, so this is a scalar.
        // Durations print normalised, like upstream's `model.Duration.String()`:
        // `60m` and `1h` are the same value and print the same way.
        assert_eq!(
            parsed("predict_linear(x[60m], 50m)").to_string(),
            "predict_linear(x[1h], 50m)"
        );
        assert!(matches!(parsed("1 + 5m").kind, ExprKind::Binary(_)));
    }

    #[test]
    fn the_histogram_trim_operators_are_comparisons() {
        assert_eq!(parsed("cbh </ 13").to_string(), "cbh </ 13");
        assert_eq!(parsed("cbh >/ 13").to_string(), "cbh >/ 13");
        let expr = parsed("cbh </ 13");
        let ExprKind::Binary(binary) = &expr.kind else {
            panic!("expected a binary node, got {expr:?}");
        };
        assert_eq!(binary.op, BinaryOp::TrimLower);
        assert_eq!(binary.op.precedence(), precedence::COMPARISON);
    }

    #[test]
    fn two_independent_errors_are_both_reported() {
        // TSDB-23: one bad matcher used to hide the second one.
        let output = parse_with_errors("foo{a=} + bar{b=}");
        assert!(!output.is_ok());
        assert_eq!(output.len(), 2, "{:?}", output.errors());
        let spans: Vec<_> = output
            .errors()
            .iter()
            .filter_map(|error| error.span)
            .collect();
        assert_eq!(spans, vec![Span::new(6, 7), Span::new(16, 17)]);
        assert!(
            output.expr().is_none(),
            "a tree with error nodes is never a successful parse"
        );
    }

    #[test]
    fn an_error_at_the_end_still_has_a_position() {
        let output = parse_with_errors("1+");
        assert_eq!(output.len(), 1);
        let span = output.errors()[0].span.expect("a span");
        assert_eq!(span.start, 1, "points at the operator that has no operand");
        assert!(span.end <= 2, "and never past the input");
    }

    #[test]
    fn a_valid_expression_spans_the_whole_input_it_used() {
        let expr = parsed("sum by (job) (rate(x[5m]))");
        let tokens = crate::syntax::lexer::scan("sum by (job) (rate(x[5m]))").expect("scan");
        assert_eq!(expr.span.start, tokens.first().expect("first").span.start);
        assert_eq!(expr.span.end, tokens.last().expect("last").span.end);
    }

    #[test]
    fn positions_are_bytes_not_characters() {
        // `请求数` is three characters and nine bytes, so the `}` that fails sits at byte
        // 12 — character 4 would be the answer if positions counted characters.
        let output = parse_with_errors("请求数{a=}");
        let error = &output.errors()[0];
        assert_eq!(error.span.expect("a span").start, 12, "{error}");
    }

    #[test]
    fn a_span_past_the_end_is_clamped() {
        // The clamp runs on every failure, so an inner parser that reports a range
        // beyond the input cannot point outside it.
        let output = parse_with_errors("foo{a=}");
        for error in output.errors() {
            let span = error.span.expect("a span");
            assert!(span.end <= "foo{a=}".len() as u32);
        }
    }

    #[test]
    fn a_hundred_errors_stay_small() {
        // The NFR is 100KB of error text for 100 errors. The real point is that recovery
        // terminates and does not multiply one mistake into a cascade.
        let input = (0..100).map(|_| "a{x=}").collect::<Vec<_>>().join(" + ");
        let output = parse_with_errors(&input);
        let total: usize = output.errors().iter().map(|error| error.to_string().len()).sum();
        assert_eq!(output.len(), 100, "{:?}", output.errors().first());
        assert!(total < 100_000, "{total} bytes of error text");
    }

    #[test]
    fn the_single_error_api_reports_the_first_and_keeps_the_category() {
        // `parse` is the API everything else uses; it must not turn an `Unsupported` into
        // a parse error just because there is a list behind it now.
        let error = parse("x smoothed").expect_err("unsupported");
        assert!(error.is_unsupported(), "{error}");

        let error = parse("foo{a=} + bar{b=}").expect_err("two errors");
        assert!(error.is_parse(), "{error}");
        assert_eq!(parse_with_errors("foo{a=} + bar{b=}").len(), 2);
    }

    #[test]
    fn a_stray_token_after_the_expression_is_reported() {
        let error = error_for("1 2");
        assert!(error.is_parse(), "{error}");
        assert!(error.to_string().contains("after the expression"), "{error}");
    }
}
