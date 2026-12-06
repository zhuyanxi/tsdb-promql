//! Lexing, parsing and the AST: the front door of the compiler.
//!
//! One job: **text in, tree out**. Nothing here looks at data, decides what a
//! function means, or knows about Arrow, DataFusion or blocks. That discipline is
//! what lets the parser be tested against Prometheus' own grammar fixtures without
//! a store behind it.
//!
//! # Status
//!
//! This module is the skeleton agreed in Jira TSDB-12: it carries the types and
//! entry points the rest of the compiler plans against, and every operation
//! returns [`Error::Unsupported`] until the ticket named
//! on it is done. A caller can therefore wire the layers together today and get a
//! clean "not implemented" instead of a panic or a wrong answer.
//!
//! | Item | Owner |
//! |---|---|
//! | [`Span`], [`Token`], [`TokenKind`] | TSDB-17 (done) |
//! | [`lexer::scan`] | TSDB-17 (done) |
//! | [`parse`] | TSDB-21 … TSDB-22 |
//! | [`Expr`], [`ValueType`] | TSDB-27 |
//!
//! # What this module must never do
//!
//! Compile against `arrow`, `datafusion`, `tsdb-reader` or `tsdb-blockset`. The
//! boundary check (TSDB-13) fails the build if a `use` of those appears here.

use std::fmt;

use crate::error::{Error, Result};

/// A byte range into the query text, half-open: `start..end`.
///
/// Prometheus reports errors and positions by byte offset, and so does this
/// compiler: it is the only representation that survives UTF-8 without counting
/// characters twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Span {
    /// First byte of the range.
    pub start: u32,
    /// One past the last byte of the range.
    pub end: u32,
}

impl Span {
    /// Builds a span from two byte offsets.
    pub const fn new(start: u32, end: u32) -> Self {
        Self { start, end }
    }

    /// Number of bytes the span covers.
    pub const fn len(&self) -> u32 {
        self.end.saturating_sub(self.start)
    }

    /// True when the span covers no bytes.
    pub const fn is_empty(&self) -> bool {
        self.start >= self.end
    }
}

/// One lexical token, as produced by [`lexer::scan`].
///
/// `text` is the raw slice of the input the token came from, never normalised:
/// the parser decides what `5m` means, and TSDB-19 decides what `"\xff"` decodes
/// to. Keeping the source text means a token can always be printed back exactly as
/// it was written, which is what error messages need.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    /// What kind of token this is.
    pub kind: TokenKind,
    /// The token's original text, never normalised.
    pub text: String,
    /// Where it came from.
    pub span: Span,
}

impl Token {
    /// True when the token is the keyword `word` (case-insensitive, as PromQL is).
    pub fn is_keyword(&self, word: &str) -> bool {
        matches!(self.kind, TokenKind::Keyword)
            && self.text.eq_ignore_ascii_case(word)
    }

    /// This token's numeric value.
    ///
    /// # Errors
    ///
    /// [`Error::Semantic`] when the token is not a number, and [`Error::Parse`] when
    /// its text does not parse — which can only happen for a token the lexer built by
    /// hand, so callers see a clear message either way.
    pub fn number(&self) -> Result<f64> {
        self.expect_kind(TokenKind::Number, "a number")?;
        literal::parse_number(&self.text)
    }

    /// This token's decoded string value.
    ///
    /// # Errors
    ///
    /// [`Error::Semantic`] when the token is not a string, and [`Error::Parse`] when
    /// its escapes or quotes are not valid — see [`literal::parse_string`].
    pub fn string(&self) -> Result<String> {
        self.expect_kind(TokenKind::String, "a string")?;
        literal::parse_string(&self.text)
    }

    /// This token's duration in milliseconds.
    ///
    /// # Errors
    ///
    /// [`Error::Semantic`] when the token is not a duration, and [`Error::Parse`] when
    /// its text does not parse.
    pub fn duration_ms(&self) -> Result<i64> {
        self.expect_kind(TokenKind::Duration, "a duration")?;
        literal::parse_duration(&self.text)
    }

    fn expect_kind(&self, kind: TokenKind, what: &str) -> Result<()> {
        if self.kind == kind {
            return Ok(());
        }
        Err(Error::Semantic(format!(
            "expected {what} at {:?}, found {:?}",
            self.span, self.text
        )))
    }
}

/// The token categories the lexer distinguishes.
///
/// Deliberately smaller than Prometheus' `ItemType`: aggregators (`sum`, `topk`, …)
/// and function names are [`TokenKind::Identifier`] here, because whether a name is
/// an aggregator depends on where it appears, and that is the parser's question
/// (TSDB-21). What the lexer does decide is everything where the *shape* of the text
/// settles it: brackets, operators, numbers versus durations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TokenKind {
    /// A metric name, label name, function or aggregator name.
    Identifier,
    /// One of the words that change the grammar: `and`, `or`, `unless`, `atan2`,
    /// `bool`, `by`, `without`, `on`, `ignoring`, `group_left`, `group_right`,
    /// `offset`.
    Keyword,
    /// A number: decimal, exponent, hex, or `Inf`/`NaN`.
    Number,
    /// A duration such as `5m` or `1h30m`, kept as one token on purpose.
    Duration,
    /// A quoted string, including its quotes; TSDB-19 owns the decoding.
    String,
    /// `(`
    LeftParen,
    /// `)`
    RightParen,
    /// `{`
    LeftBrace,
    /// `}`
    RightBrace,
    /// `[`
    LeftBracket,
    /// `]`
    RightBracket,
    /// `,`
    Comma,
    /// `:`
    Colon,
    /// `+`
    Plus,
    /// `-`
    Minus,
    /// `*`
    Star,
    /// `/`
    Slash,
    /// `%`
    Percent,
    /// `^`
    Caret,
    /// `=`
    Assign,
    /// `==`
    Equal,
    /// `!=`
    NotEqual,
    /// `>`
    Greater,
    /// `<`
    Less,
    /// `>=`
    GreaterEqual,
    /// `<=`
    LessEqual,
    /// `=~`
    RegexpMatch,
    /// `!~`
    RegexpNotMatch,
    /// `@`
    At,
}

pub mod lexer;
pub mod literal;
pub mod matcher;

/// A parse failure, with the position a caller needs to point at the query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxError {
    /// Human-readable reason, in the style of the rest of the crate.
    pub message: String,
    /// Where the failure was detected, when it has a position.
    pub span: Option<Span>,
}

impl SyntaxError {
    /// Builds an error without a position.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            span: None,
        }
    }

    /// Builds an error at a position.
    pub fn at(message: impl Into<String>, span: Span) -> Self {
        Self {
            message: message.into(),
            span: Some(span),
        }
    }
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.span {
            Some(span) if !span.is_empty() => {
                write!(f, "{} (at bytes {}..{})", self.message, span.start, span.end)
            }
            _ => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for SyntaxError {}

impl From<SyntaxError> for Error {
    /// A syntax failure is a [`Category::Parse`](crate::Category::Parse) failure: the
    /// text is not PromQL, and no amount of retrying will change that.
    fn from(error: SyntaxError) -> Self {
        Error::Parse(error.to_string())
    }
}

/// The type a PromQL expression evaluates to.
///
/// This is the same four-way split Prometheus uses, and it is deliberately not the
/// same thing as the *sample* kind (float, integer histogram, float histogram):
/// a `vector` can carry either kind, which is why that distinction lives in the
/// value model (TSDB-56) rather than here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueType {
    /// A single number.
    Scalar,
    /// One sample per series at one instant.
    InstantVector,
    /// A window of samples per series.
    RangeVector,
    /// A string literal.
    String,
}

impl fmt::Display for ValueType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            ValueType::Scalar => "scalar",
            ValueType::InstantVector => "instant vector",
            ValueType::RangeVector => "range vector",
            ValueType::String => "string",
        };
        f.write_str(name)
    }
}

/// A parsed PromQL expression.
///
/// Opaque on purpose: the node set is TSDB-17 … TSDB-22's decision, and a
/// placeholder enum here would be deleted rather than extended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expr {
    /// The span the expression came from, so errors can point at the source.
    pub span: Span,
    /// Text of the expression, kept until the real tree replaces it.
    text: String,
}

impl Expr {
    /// A placeholder expression that carries only its source text.
    ///
    /// This exists so the layers above the parser can be wired together and tested
    /// before the node set lands; it is not part of the parser's eventual API and
    /// will disappear with TSDB-17.
    pub fn placeholder(text: impl Into<String>) -> Self {
        let text = text.into();
        let end = text.len().min(u32::MAX as usize) as u32;
        Self {
            span: Span::new(0, end),
            text,
        }
    }

    /// The expression's original text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The type this expression evaluates to.
    ///
    /// Filled in with the semantic layer (TSDB-27): until then there is no node
    /// set to inspect, so this refuses instead of guessing.
    pub fn value_type(&self) -> Result<ValueType> {
        Err(Error::placeholder("Expr::value_type", "TSDB-27"))
    }
}

/// Parses a PromQL expression.
///
/// # Errors
///
/// [`Error::Unsupported`] until TSDB-17 … TSDB-22 land. Afterwards: a syntax error
/// carrying a [`Span`], which the semantic layer never sees.
pub fn parse(input: &str) -> Result<Expr> {
    let _ = input;
    Err(Error::placeholder("syntax::parse", "TSDB-17 … TSDB-22"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_span_counts_bytes_and_knows_when_it_is_empty() {
        let span = Span::new(3, 7);
        assert_eq!(span.len(), 4);
        assert!(!span.is_empty());
        assert!(Span::new(5, 5).is_empty());
        assert!(Span::new(9, 2).is_empty(), "reversed spans are empty, not negative");
    }

    #[test]
    fn a_syntax_error_points_at_its_position_when_it_has_one() {
        let plain = SyntaxError::new("unexpected end of input");
        assert_eq!(plain.to_string(), "unexpected end of input");

        let placed = SyntaxError::at("unexpected token", Span::new(4, 9));
        assert_eq!(placed.to_string(), "unexpected token (at bytes 4..9)");
    }

    #[test]
    fn a_token_carries_its_literal_value() {
        let tokens = lexer::scan("5m 0x1f 2.5").expect("scan");
        assert_eq!(tokens[0].duration_ms().unwrap(), 300_000);
        assert_eq!(tokens[1].number().unwrap(), 31.0);
        assert_eq!(tokens[2].number().unwrap(), 2.5);
    }

    #[test]
    fn asking_a_token_for_the_wrong_literal_says_so() {
        let tokens = lexer::scan("5m").expect("scan");
        let error = tokens[0].number().unwrap_err();
        assert_eq!(error.category(), crate::error::Category::Semantic, "{error}");
        assert!(error.to_string().contains("expected a number"), "{error}");
    }

    #[test]
    fn parsing_refuses_before_the_lexer_exists() {
        let error = parse("rate(x[5m])").unwrap_err();
        assert!(error.is_unsupported(), "{error}");
        assert!(error.to_string().contains("TSDB-17"), "{error}");
    }

    #[test]
    fn value_types_render_the_way_the_documentation_says() {
        assert_eq!(ValueType::InstantVector.to_string(), "instant vector");
        assert_eq!(ValueType::RangeVector.to_string(), "range vector");
    }
}
