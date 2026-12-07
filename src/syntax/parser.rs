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

    fn primary(&mut self) -> Result<Expr> {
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
                    return Err(unsupported_at(token, "a selector modifier", "TSDB-22"))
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
                        matching.card = if keyword.text.eq_ignore_ascii_case("group_left") {
                            Cardinality::OneToMany
                        } else {
                            Cardinality::ManyToOne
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
        assert_eq!(expr.to_string(), "topk (5, x)");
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
        assert_eq!(binary.matching.card, Cardinality::OneToMany);
        assert_eq!(binary.matching.include, vec!["code".to_string()]);
    }

    #[test]
    fn a_group_modifier_without_parentheses_names_no_labels() {
        let expr = parsed("a * group_right b");
        let ExprKind::Binary(binary) = &expr.kind else {
            panic!("expected a binary node, got {expr:?}");
        };
        assert_eq!(binary.matching.card, Cardinality::ManyToOne);
        assert!(binary.matching.include.is_empty());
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
    fn a_stray_token_after_the_expression_is_reported() {
        let error = error_for("1 2");
        assert!(error.is_parse(), "{error}");
        assert!(error.to_string().contains("after the expression"), "{error}");
    }
}
