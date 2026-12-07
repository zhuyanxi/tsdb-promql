//! Vector selectors: a metric name, a matcher list, or both.
//!
//! PromQL lets a selector be written three ways — `api`, `{job="x"}`, `api{job="x"}`
//! — and means the same thing by all of them once the name becomes a `__name__`
//! matcher. This module does that normalisation at the syntax level, so the semantic
//! layer and both backends see one shape.
//!
//! # Which rules live here, and which do not
//!
//! Here, because they are decidable from the tokens alone:
//!
//! * a selector with no matchers at all (`{}`) is rejected — there is nothing to
//!   constrain, and Prometheus rejects it too;
//! * a label name may not contain `:`, which is legal in a *metric* name only;
//! * a matcher value is decoded through `parse_string`, so escapes are handled once.
//!
//! Not here: the rule that at least one matcher must **not** match the empty string
//! (`{job=""}`, `{job=~".*"}`). Deciding it for `=~`/`!~` needs a regex engine, and
//! this layer is deliberately free of dependencies. That rule belongs to the semantic
//! layer (TSDB-30), which already owns the "matches the empty string" judgement for
//! `tsdb-blockset` matchers. Splitting it this way is why `{job=""}` parses and is
//! then refused with a semantic error, and the two layers are tested for it.

use crate::error::{Error, Result};
use crate::syntax::literal::parse_string;
use crate::syntax::{SyntaxError, Token, TokenKind};

/// The four matchers PromQL has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MatchOp {
    /// `=`
    Equal,
    /// `!=`
    NotEqual,
    /// `=~`
    RegexpMatch,
    /// `!~`
    RegexpNotMatch,
}

impl MatchOp {
    /// The operator as written.
    pub const fn as_str(&self) -> &'static str {
        match self {
            MatchOp::Equal => "=",
            MatchOp::NotEqual => "!=",
            MatchOp::RegexpMatch => "=~",
            MatchOp::RegexpNotMatch => "!~",
        }
    }

    /// The matcher operator a token represents, if it is one.
    pub fn from_token(kind: TokenKind) -> Option<Self> {
        match kind {
            TokenKind::Assign => Some(MatchOp::Equal),
            TokenKind::NotEqual => Some(MatchOp::NotEqual),
            TokenKind::RegexpMatch => Some(MatchOp::RegexpMatch),
            TokenKind::RegexpNotMatch => Some(MatchOp::RegexpNotMatch),
            _ => None,
        }
    }

    /// True when the value is a regular expression rather than a literal.
    pub const fn is_regexp(&self) -> bool {
        matches!(self, MatchOp::RegexpMatch | MatchOp::RegexpNotMatch)
    }
}

/// One `name<op>"value"` constraint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelMatcher {
    /// Which label.
    pub name: String,
    /// How it is compared.
    pub op: MatchOp,
    /// What it is compared against, already unescaped.
    pub value: String,
}

/// A vector selector: the matcher list, with the metric name already synthesised.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Selector {
    /// Constraints, `__name__` first when the selector named a metric.
    pub matchers: Vec<LabelMatcher>,
}

impl Selector {
    /// The metric name, when the selector pins one exactly.
    ///
    /// `None` for `{job="x"}` and for `{__name__=~"api.*"}`: a regex does not name one
    /// metric, and pretending otherwise would let a caller skip the matcher.
    pub fn metric_name(&self) -> Option<&str> {
        self.matchers.iter().find_map(|matcher| {
            (matcher.name == "__name__" && matcher.op == MatchOp::Equal)
                .then_some(matcher.value.as_str())
        })
    }
}

/// Parses a selector from the start of `tokens`, reporting how many it used.
///
/// Consuming a prefix rather than the whole slice is what lets the expression grammar
/// (TSDB-21) call this in the middle of a larger expression: `api{job="x"} offset 5m`
/// returns two tokens unconsumed, and the grammar carries on with `offset`.
///
/// # Errors
///
/// [`Error::Parse`] with the position of the problem: an unterminated or empty
/// selector, a repeated label name, a missing operator or value, a stray token, or a
/// matcher value whose escapes do not decode.
pub fn parse_selector(tokens: &[Token]) -> Result<(Selector, usize)> {
    let mut index = 0usize;

    let metric = match tokens.first() {
        Some(token) if token.kind == TokenKind::Identifier => {
            index = 1;
            Some(token.text.clone())
        }
        _ => None,
    };

    let mut matchers: Vec<LabelMatcher> = Vec::new();
    if let Some(name) = &metric {
        matchers.push(LabelMatcher {
            name: "__name__".to_string(),
            op: MatchOp::Equal,
            value: name.clone(),
        });
    }

    let open = match tokens.get(index) {
        Some(token) if token.kind == TokenKind::LeftBrace => token,
        _ if metric.is_some() => return Ok((Selector { matchers }, index)),
        Some(token) => return Err(unexpected(token, "a metric name or `{`")),
        None => return Err(Error::Parse("expected a selector, found end of input".into())),
    };

    index += 1;

    // `{}` with no metric name has nothing to constrain; `api{}` is fine.
    if tokens.get(index).map(|token| token.kind) == Some(TokenKind::RightBrace) {
        if matchers.is_empty() {
            return Err(SyntaxError::at(
                "a vector selector needs at least one matcher",
                open.span,
            )
            .into());
        }
        return Ok((Selector { matchers }, index + 1));
    }

    loop {
        let name_token = tokens
            .get(index)
            .ok_or_else(|| unterminated(open))?;

        // `{"some.metric"}` selects a metric whose name cannot be written bare: a string
        // where a label name would go is shorthand for `__name__="…"`.
        if name_token.kind == TokenKind::String {
            let value = parse_string(&name_token.text).map_err(|error| {
                SyntaxError::at(error.to_string(), name_token.span)
            })?;
            index += 1;
            matchers.push(LabelMatcher {
                name: "__name__".to_string(),
                op: MatchOp::Equal,
                value,
            });
            match tokens.get(index).map(|token| token.kind) {
                Some(TokenKind::Comma) => {
                    index += 1;
                    if tokens.get(index).map(|token| token.kind) == Some(TokenKind::RightBrace) {
                        return Ok((Selector { matchers }, index + 1));
                    }
                    continue;
                }
                Some(TokenKind::RightBrace) => return Ok((Selector { matchers }, index + 1)),
                Some(_) => return Err(unexpected(&tokens[index], "`,` or `}`")),
                None => return Err(unterminated(open)),
            }
        }

        // Keywords are legal label names: `step{offset="1s"}`, `sum without(and, by)`.
        if !matches!(name_token.kind, TokenKind::Identifier | TokenKind::Keyword) {
            return Err(unexpected(name_token, "a label name"));
        }
        if name_token.text.contains(':') {
            return Err(SyntaxError::at(
                format!(
                    "label name {:?} is not valid: colons are only allowed in metric names",
                    name_token.text
                ),
                name_token.span,
            )
            .into());
        }
        index += 1;

        let operator = tokens.get(index).ok_or_else(|| unterminated(open))?;
        let Some(op) = MatchOp::from_token(operator.kind) else {
            return Err(unexpected(
                operator,
                "a matcher operator (=, !=, =~, !~)",
            ));
        };
        index += 1;

        let value_token = tokens.get(index).ok_or_else(|| unterminated(open))?;
        if value_token.kind != TokenKind::String {
            return Err(unexpected(value_token, "a quoted matcher value"));
        }
        let value = parse_string(&value_token.text).map_err(|error| {
            // Re-point the decode error at the literal it came from: the decoder sees
            // only a string, not where in the query it started.
            SyntaxError::at(error.to_string(), value_token.span)
        })?;
        index += 1;

        matchers.push(LabelMatcher {
            name: name_token.text.clone(),
            op,
            value,
        });

        match tokens.get(index).map(|token| token.kind) {
            Some(TokenKind::Comma) => {
                index += 1;
                // A trailing comma has no matcher after it, which the next iteration
                // would report as "expected a label name" at the closing brace; naming
                // it here is more direct.
                if tokens.get(index).map(|token| token.kind) == Some(TokenKind::RightBrace) {
                    // A trailing comma is allowed: upstream accepts `{a="b",}`.
                    return Ok((Selector { matchers }, index + 1));
                }
            }
            Some(TokenKind::RightBrace) => return Ok((Selector { matchers }, index + 1)),
            Some(_) => {
                // The token is there but is neither a separator nor the end.
                return Err(unexpected(&tokens[index], "`,` or `}`"));
            }
            None => return Err(unterminated(open)),
        }
    }
}

/// Parses a selector that must be the whole input.
///
/// A convenience for callers that have no larger expression to continue with — tests,
/// and the corpus gate that will replace `promql-rs` (TSDB-25).
///
/// # Errors
///
/// As [`parse_selector`], plus a trailing-token error when the selector does not use
/// the whole input.
pub fn parse_selector_text(text: &str) -> Result<Selector> {
    let tokens = crate::syntax::lexer::scan(text)?;
    let (selector, consumed) = parse_selector(&tokens)?;
    if let Some(token) = tokens.get(consumed) {
        return Err(SyntaxError::at(
            format!("unexpected {:?} after the selector", token.text),
            token.span,
        )
        .into());
    }
    Ok(selector)
}

fn unexpected(token: &Token, expected: &str) -> Error {
    SyntaxError::at(
        format!("expected {expected}, found {:?}", token.text),
        token.span,
    )
    .into()
}

fn unterminated(open: &Token) -> Error {
    SyntaxError::at("unterminated selector: missing `}`", open.span).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(text: &str) -> Selector {
        parse_selector_text(text).unwrap_or_else(|error| panic!("{text}: {error}"))
    }

    fn error_for(text: &str) -> Error {
        parse_selector_text(text).expect_err(text)
    }

    #[test]
    fn a_bare_name_becomes_a_name_matcher() {
        let selector = parsed("api");
        assert_eq!(selector.matchers.len(), 1);
        assert_eq!(selector.matchers[0].name, "__name__");
        assert_eq!(selector.matchers[0].value, "api");
        assert_eq!(selector.metric_name(), Some("api"));
    }

    #[test]
    fn a_name_and_matchers_combine_name_first() {
        let selector = parsed(r#"api{job="x"}"#);
        assert_eq!(selector.matchers.len(), 2);
        assert_eq!(selector.matchers[0].name, "__name__");
        assert_eq!(selector.matchers[1].name, "job");
        assert_eq!(selector.metric_name(), Some("api"));
    }

    #[test]
    fn all_four_operators_survive() {
        let selector = parsed(r#"{a="1",b!="2",c=~"3.*",d!~"4"}"#);
        let ops: Vec<MatchOp> = selector.matchers.iter().map(|m| m.op).collect();
        assert_eq!(
            ops,
            vec![
                MatchOp::Equal,
                MatchOp::NotEqual,
                MatchOp::RegexpMatch,
                MatchOp::RegexpNotMatch
            ]
        );
        assert_eq!(selector.matchers[0].op.as_str(), "=");
        assert_eq!(selector.matchers[3].op.as_str(), "!~");
    }

    #[test]
    fn a_name_without_matchers_is_fine_but_an_empty_selector_is_not() {
        assert_eq!(parsed("api{}").matchers.len(), 1, "the name is a matcher");
        let error = error_for("{}");
        assert!(error.is_parse(), "{error}");
        assert!(error.to_string().contains("at least one matcher"), "{error}");
    }

    #[test]
    fn a_repeated_label_name_is_legal_and_both_matchers_apply() {
        // Prometheus evaluates `{handler="/foo", handler="/bar"}` as an ordinary
        // selector; the two matchers simply both have to hold, which for distinct
        // values means the selector matches nothing. Refusing it here was wrong, and
        // the corpus has evals that depend on it.
        let selector = parsed(r#"{handler="/foo", handler="/bar"}"#);
        assert_eq!(selector.matchers.len(), 2);
        assert_eq!(selector.matchers[0].value, "/foo");
        assert_eq!(selector.matchers[1].value, "/bar");
    }

    #[test]
    fn an_explicit_name_matcher_adds_to_the_metric_name() {
        let selector = parsed(r#"api{__name__="other"}"#);
        assert_eq!(selector.matchers.len(), 2);
        assert_eq!(selector.metric_name(), Some("api"));
    }

    #[test]
    fn an_unterminated_selector_points_at_the_brace() {
        let error = error_for(r#"{job="x""#);
        assert!(error.to_string().contains("missing `}`"), "{error}");
        assert!(error.to_string().contains("0..1"), "should point at `{{`: {error}");
    }

    #[test]
    fn a_trailing_comma_is_allowed() {
        // Upstream accepts `{a="1",}`; refusing it would reject valid queries.
        let selector = parsed(r#"{a="1",}"#);
        assert_eq!(selector.matchers.len(), 1);
    }

    #[test]
    fn a_quoted_string_is_a_metric_name() {
        // `{"some.metric"}` names a metric that cannot be written bare.
        let selector = parsed(r#"{"some.metric"}"#);
        assert_eq!(selector.metric_name(), Some("some.metric"));
        assert_eq!(selector.matchers.len(), 1);
    }

    #[test]
    fn a_keyword_is_a_legal_label_name() {
        let selector = parsed(r#"step{offset="1s"}"#);
        assert_eq!(selector.matchers.len(), 2);
        assert_eq!(selector.matchers[1].name, "offset");
    }

    #[test]
    fn a_missing_operator_or_value_is_named() {
        let error = error_for("{a}");
        assert!(error.to_string().contains("a matcher operator"), "{error}");
        let error = error_for("{a=1}");
        assert!(error.to_string().contains("quoted matcher value"), "{error}");
    }

    #[test]
    fn a_missing_comma_is_rejected() {
        let error = error_for(r#"{a="1" b="2"}"#);
        assert!(error.to_string().contains("`,` or `}`"), "{error}");
    }

    #[test]
    fn a_colon_is_a_metric_name_character_only() {
        assert_eq!(parsed("job:rate:5m").metric_name(), Some("job:rate:5m"));
        let error = error_for(r#"{a:b="1"}"#);
        assert!(error.to_string().contains("colons are only allowed"), "{error}");
    }

    #[test]
    fn a_matcher_value_is_unescaped_once() {
        let selector = parsed(r#"{path="a\nb",name="\u00ff"}"#);
        assert_eq!(selector.matchers[0].value, "a\nb");
        assert_eq!(selector.matchers[1].value, "\u{ff}");
    }

    #[test]
    fn a_broken_value_escape_points_at_the_literal() {
        let error = error_for(r#"{a="\q"}"#);
        assert!(error.is_parse(), "{error}");
        assert!(error.to_string().contains("unknown escape"), "{error}");
    }

    #[test]
    fn a_selector_matching_only_the_empty_string_is_left_to_the_semantic_layer() {
        // Deciding this needs a regex engine for `=~`, which the syntax layer does not
        // have; the rule is enforced in TSDB-30. The parse has to succeed so that the
        // refusal arrives with a semantic error, not a parse one.
        assert_eq!(parsed(r#"{job=""}"#).matchers.len(), 1);
        assert_eq!(parsed(r#"{job=~".*"}"#).matchers.len(), 1);
    }

    #[test]
    fn only_the_selector_is_consumed() {
        let tokens = crate::syntax::lexer::scan(r#"api{job="x"} offset 5m"#).expect("scan");
        let (selector, consumed) = parse_selector(&tokens).expect("parses");
        assert_eq!(selector.metric_name(), Some("api"));
        assert_eq!(consumed, 6, "api, brace, name, operator, value, brace");
        assert_eq!(tokens[consumed].text, "offset");
    }

    #[test]
    fn a_thousand_matchers_parse_in_one_pass() {
        // The NFR is linear time. The implementation inserts into a set and walks the
        // tokens once, so the test only has to show it does not fall over on size.
        let mut text = String::from("{");
        for index in 0..1000 {
            if index > 0 {
                text.push(',');
            }
            text.push_str(&format!("l{index}=\"{index}\""));
        }
        text.push('}');
        let selector = parsed(&text);
        assert_eq!(selector.matchers.len(), 1000);
    }
}
