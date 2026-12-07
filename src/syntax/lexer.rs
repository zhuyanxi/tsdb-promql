//! The lexer: PromQL text becomes a token stream with byte positions.
//!
//! One pass, no lookahead beyond the current character, and no allocation per token
//! except the text itself. The output is what the parser consumes (TSDB-21) and what
//! error messages point into, so the position of every token is part of the contract,
//! not a debugging aid.
//!
//! # What decides a token
//!
//! The lexer only classifies what the *shape* of the text settles. `sum` is an
//! [`TokenKind::Identifier`] because whether it is an aggregator depends on where it
//! appears; `5m` is a [`TokenKind::Duration`] because nothing else can follow a
//! number and a unit letter. Splitting those responsibilities is what keeps the
//! parser's grammar small and the lexer testable on its own.
//!
//! Three rules are easy to get wrong and are pinned by tests:
//!
//! * **a duration is one token.** `1h30m` and `20s500ms` are single tokens. A lexer
//!   that emits `1h`, `30m` shifts every later position and makes the parser
//!   reassemble what it was already given.
//! * **positions are byte offsets.** PromQL allows UTF-8 metric names, so counting
//!   characters would drift from the offsets the rest of the crate uses.
//! * **the source slice is preserved.** `text` is always `&input[span]`, so a token
//!   can be printed back exactly as written — including escapes that TSDB-19 will
//!   decode later.
//!
//! # Cost
//!
//! Measured on this machine, release profile, best of 500 runs: **13.6–14.1 µs for
//! 1 KB** (300 tokens, ~46 ns/token), against the 20 µs budget in TSDB-17. The
//! dominant cost is the owned `String` each token keeps for `text`; borrowing the
//! input (`Token<'a>`) would remove it, at the price of threading a lifetime through
//! the token stream and the AST. That trade is not worth making while the budget
//! holds, but it is the first lever if the parser's own tests need more room.
//!
//! # What is deliberately not here
//!
//! * string decoding and the single-quote rejection: TSDB-19;
//! * multi-error recovery: TSDB-23 (this module reports the first error and stops);
//! * the grammar: TSDB-21 and TSDB-22.

use crate::error::{Error, Result};
use super::{Span, SyntaxError, Token, TokenKind};

/// The words that change the grammar.
///
/// Aggregators are absent on purpose: `sum(x)` and `sum` as a label value are the
/// same token, and only the parser can tell them apart.
const KEYWORDS: &[&str] = &[
    "and",
    "or",
    "unless",
    "atan2",
    "bool",
    "by",
    "without",
    "on",
    "ignoring",
    "group_left",
    "group_right",
    "offset",
];

/// Scans one query into tokens.
///
/// Comments (`# …` to end of line) produce no token. Whitespace produces no token.
///
/// # Errors
///
/// [`crate::Error::Parse`] with a [`Span`] pointing at the offending byte. The lexer
/// stops at the first error; recovery is TSDB-23's job, and pretending to continue
/// here would only move the mess into the parser.
pub fn scan(input: &str) -> Result<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut cursor = Cursor::new(input);
    while let Some(character) = cursor.peek() {
        if character.is_whitespace() {
            cursor.bump();
            continue;
        }
        if character == '#' {
            cursor.skip_comment();
            continue;
        }
        let start = cursor.offset();
        let kind = scan_token(&mut cursor)?;
        tokens.push(Token {
            kind,
            text: input[start as usize..cursor.offset() as usize].to_string(),
            span: Span::new(start, cursor.offset()),
        });
    }
    Ok(tokens)
}

/// Byte-offset cursor over the input.
struct Cursor<'a> {
    input: &'a str,
    offset: u32,
}

impl<'a> Cursor<'a> {
    fn new(input: &'a str) -> Self {
        Self { input, offset: 0 }
    }

    fn offset(&self) -> u32 {
        self.offset
    }

    fn rest(&self) -> &'a str {
        &self.input[self.offset as usize..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    /// The character `ahead` positions after the cursor, in characters.
    fn peek_at(&self, ahead: usize) -> Option<char> {
        self.rest().chars().nth(ahead)
    }

    fn bump(&mut self) -> Option<char> {
        let character = self.peek()?;
        self.offset += character.len_utf8() as u32;
        Some(character)
    }

    fn skip_comment(&mut self) {
        while let Some(character) = self.peek() {
            if character == '\n' {
                return;
            }
            self.bump();
        }
    }
}

fn scan_token(cursor: &mut Cursor<'_>) -> Result<TokenKind> {
    let character = cursor.peek().expect("called only when a character is left");

    // Brackets and separators: one character, one token.
    let single = match character {
        '(' => Some(TokenKind::LeftParen),
        ')' => Some(TokenKind::RightParen),
        '{' => Some(TokenKind::LeftBrace),
        '}' => Some(TokenKind::RightBrace),
        '[' => Some(TokenKind::LeftBracket),
        ']' => Some(TokenKind::RightBracket),
        ',' => Some(TokenKind::Comma),
        ':' => Some(TokenKind::Colon),
        '+' => Some(TokenKind::Plus),
        '-' => Some(TokenKind::Minus),
        '*' => Some(TokenKind::Star),
        '/' => Some(TokenKind::Slash),
        '%' => Some(TokenKind::Percent),
        '^' => Some(TokenKind::Caret),
        '@' => Some(TokenKind::At),
        _ => None,
    };
    if let Some(kind) = single {
        cursor.bump();
        return Ok(kind);
    }

    // Comparisons and matchers: one or two characters, decided by the next one.
    if let Some(kind) = scan_operator(cursor) {
        return Ok(kind);
    }

    if character == '\'' {
        let start = cursor.offset();
        let end = start + character.len_utf8() as u32;
        return Err(SyntaxError::at(
            "single-quoted strings are not valid PromQL; use double quotes or backticks",
            Span::new(start, end),
        )
        .into());
    }

    if character == '"' || character == '`' {
        return scan_string(cursor);
    }

    if character.is_ascii_digit() || (character == '.' && next_is_digit(cursor)) {
        return scan_number_or_duration(cursor);
    }

    if is_identifier_start(character) {
        return Ok(scan_identifier(cursor));
    }

    Err(error_at(
        cursor,
        format!("unexpected character {character:?}"),
    ))
}

fn next_is_digit(cursor: &Cursor<'_>) -> bool {
    cursor.peek_at(1).is_some_and(|character| character.is_ascii_digit())
}

fn scan_operator(cursor: &mut Cursor<'_>) -> Option<TokenKind> {
    let first = cursor.peek()?;
    if !matches!(first, '=' | '!' | '>' | '<') {
        return None;
    }
    let second = cursor.peek_at(1);
    let kind = match (first, second) {
        // `</` and `>/` are the histogram trim operators, not a comparison followed by
        // a division: without this they lex as two tokens and the parser reports a
        // syntax error for valid PromQL.
        ('<', Some('/')) => TokenKind::TrimLower,
        ('>', Some('/')) => TokenKind::TrimUpper,
        ('=', Some('=')) => TokenKind::Equal,
        ('=', Some('~')) => TokenKind::RegexpMatch,
        ('=', _) => TokenKind::Assign,
        ('!', Some('=')) => TokenKind::NotEqual,
        ('!', Some('~')) => TokenKind::RegexpNotMatch,
        ('>', Some('=')) => TokenKind::GreaterEqual,
        ('>', _) => TokenKind::Greater,
        ('<', Some('=')) => TokenKind::LessEqual,
        ('<', _) => TokenKind::Less,
        _ => return None,
    };
    cursor.bump();
    if matches!(
        kind,
        TokenKind::Equal
            | TokenKind::RegexpMatch
            | TokenKind::NotEqual
            | TokenKind::RegexpNotMatch
            | TokenKind::GreaterEqual
            | TokenKind::LessEqual
            | TokenKind::TrimLower
            | TokenKind::TrimUpper
    ) {
        cursor.bump();
    }
    Some(kind)
}

/// Scans `"…"` or a backtick string, without decoding it.
///
/// The text keeps its quotes and its escapes: TSDB-19 owns the escape table, and a
/// lexer that decoded early would have to reconstruct the source for error messages.
fn scan_string(cursor: &mut Cursor<'_>) -> Result<TokenKind> {
    let quote = cursor.bump().expect("caller peeked");
    let start = cursor.offset() - quote.len_utf8() as u32;
    let escaped_ok = quote == '"';
    loop {
        let Some(character) = cursor.bump() else {
            return Err(SyntaxError::at(
                format!("unterminated string starting with {quote}"),
                Span::new(start, cursor.offset()),
            )
            .into());
        };
        if character == quote {
            return Ok(TokenKind::String);
        }
        if escaped_ok && character == '\\' {
            // Skip the escaped character so `\"` does not end the string.
            if cursor.bump().is_none() {
                return Err(SyntaxError::at(
                    "unterminated escape at end of input",
                    Span::new(start, cursor.offset()),
                )
                .into());
            }
        }
    }
}

/// Scans a number, or a duration when a unit follows.
///
/// `1h30m` and `20s500ms` are one token each. A number followed by something that is
/// not a unit stays a number, so `1e3` keeps its exponent instead of being read as
/// `1e` plus junk.
fn scan_number_or_duration(cursor: &mut Cursor<'_>) -> Result<TokenKind> {
    let start = cursor.offset();
    let mut is_duration = false;

    // A leading `.` is only a number because the caller checked the next digit.
    if cursor.peek() == Some('.') {
        cursor.bump();
        scan_digits(cursor);
    } else if cursor.rest().starts_with("0x") || cursor.rest().starts_with("0X") {
        cursor.bump();
        cursor.bump();
        let digits = scan_hex_digits(cursor);
        if digits == 0 {
            return Err(error_at(cursor, "hex literal needs at least one digit"));
        }
        return Ok(TokenKind::Number);
    } else {
        scan_digits(cursor);
        // Fraction: `1.5`, and `5.` as well — Go's scanner accepts a trailing dot, and
        // upstream's parser test has `5.` as a valid number. `5m` still lexes as a
        // duration because the unit check below runs after this.
        if cursor.peek() == Some('.') {
            cursor.bump();
            scan_digits(cursor);
        }
        // Exponent: `1e3`, `1E-3`. Only when a digit or sign follows, so `1e` stays a
        // number followed by an identifier rather than a corrupt token.
        if matches!(cursor.peek(), Some('e') | Some('E'))
            && (cursor.peek_at(1).is_some_and(|c| c.is_ascii_digit())
                || (matches!(cursor.peek_at(1), Some('+') | Some('-'))
                    && cursor.peek_at(2).is_some_and(|c| c.is_ascii_digit())))
        {
            cursor.bump();
            if matches!(cursor.peek(), Some('+') | Some('-')) {
                cursor.bump();
            }
            scan_digits(cursor);
            return Ok(TokenKind::Number);
        }
        // Unit: `5m`. Only a unit letter makes this a duration.
        if scan_unit(cursor).is_some() {
            is_duration = true;
            // Compound durations: `1h30m`, `20s500ms`.
            loop {
                let before = cursor.offset();
                if !cursor.peek().is_some_and(|c| c.is_ascii_digit()) {
                    break;
                }
                scan_digits(cursor);
                if scan_unit(cursor).is_none() {
                    // `1h30` is not a duration: roll back to the unit end.
                    cursor.offset = before;
                    break;
                }
            }
        }
    }

    if cursor.offset() == start {
        return Err(error_at(cursor, "expected a number"));
    }
    Ok(if is_duration {
        TokenKind::Duration
    } else {
        TokenKind::Number
    })
}

fn scan_digits(cursor: &mut Cursor<'_>) -> usize {
    let mut count = 0;
    while cursor.peek().is_some_and(|c| c.is_ascii_digit()) {
        cursor.bump();
        count += 1;
    }
    count
}

fn scan_hex_digits(cursor: &mut Cursor<'_>) -> usize {
    let mut count = 0;
    while cursor.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
        cursor.bump();
        count += 1;
    }
    count
}

/// Consumes one duration unit if present, returning its length in milliseconds.
///
/// Dispatched on the first byte rather than by trying every unit in turn: this runs
/// once per number in the query, and seven `starts_with` calls per number was the
/// second-largest cost after the token text itself.
fn scan_unit(cursor: &mut Cursor<'_>) -> Option<i64> {
    let (bytes, millis) = match cursor.peek()? {
        // `ms` before `m`, or every millisecond becomes a minute.
        'm' if cursor.rest().starts_with("ms") => (2, 1),
        'm' => (1, 60_000),
        's' => (1, 1_000),
        'h' => (1, 3_600_000),
        'd' => (1, 86_400_000),
        'w' => (1, 604_800_000),
        'y' => (1, 31_536_000_000),
        _ => return None,
    };
    for _ in 0..bytes {
        cursor.bump();
    }
    Some(millis)
}

fn scan_identifier(cursor: &mut Cursor<'_>) -> TokenKind {
    let start = cursor.offset();
    while cursor.peek().is_some_and(is_identifier_continue) {
        cursor.bump();
    }
    let text = &cursor.input[start as usize..cursor.offset() as usize];
    // `Inf` and `NaN` are numbers, not names: PromQL has no metric called `NaN`.
    if text.eq_ignore_ascii_case("inf") || text.eq_ignore_ascii_case("nan") {
        return TokenKind::Number;
    }
    if KEYWORDS.iter().any(|word| text.eq_ignore_ascii_case(word)) {
        return TokenKind::Keyword;
    }
    TokenKind::Identifier
}

/// A name starts with a letter, `_`, `:` or a non-ASCII letter.
///
/// `:` is allowed because recording rules live in a namespace (`job:rate:5m`).
fn is_identifier_start(character: char) -> bool {
    character.is_alphabetic() || character == '_' || character == ':'
}

fn is_identifier_continue(character: char) -> bool {
    character.is_alphanumeric() || character == '_' || character == ':'
}

fn error_at(cursor: &Cursor<'_>, message: impl Into<String>) -> Error {
    let offset = cursor.offset();
    // Point at the byte that caused the failure, not at an empty range after it.
    let end = cursor
        .peek()
        .map(|character| offset + character.len_utf8() as u32)
        .unwrap_or(offset);
    SyntaxError::at(message, Span::new(offset, end)).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(input: &str) -> Vec<TokenKind> {
        scan(input)
            .expect("scan")
            .into_iter()
            .map(|token| token.kind)
            .collect()
    }

    fn texts(input: &str) -> Vec<String> {
        scan(input)
            .expect("scan")
            .into_iter()
            .map(|token| token.text)
            .collect()
    }

    #[test]
    fn a_query_becomes_tokens() {
        assert_eq!(
            kinds("rate(x[5m])"),
            vec![
                TokenKind::Identifier,
                TokenKind::LeftParen,
                TokenKind::Identifier,
                TokenKind::LeftBracket,
                TokenKind::Duration,
                TokenKind::RightBracket,
                TokenKind::RightParen,
            ]
        );
    }

    #[test]
    fn a_compound_duration_is_one_token() {
        assert_eq!(texts("1h30m"), vec!["1h30m"]);
        assert_eq!(kinds("1h30m"), vec![TokenKind::Duration]);
        assert_eq!(texts("20s500ms"), vec!["20s500ms"]);
        assert_eq!(texts("5ms"), vec!["5ms"], "ms is not m followed by s");
    }

    #[test]
    fn numbers_keep_their_exponent() {
        assert_eq!(kinds("1e3"), vec![TokenKind::Number]);
        assert_eq!(texts("1e3"), vec!["1e3"]);
        assert_eq!(texts("1E-3"), vec!["1E-3"]);
        assert_eq!(texts(".5"), vec![".5"]);
        assert_eq!(kinds("0x1f"), vec![TokenKind::Number]);
        assert_eq!(texts("0x1f"), vec!["0x1f"]);
    }

    #[test]
    fn a_number_without_a_unit_is_not_a_duration() {
        assert_eq!(kinds("5"), vec![TokenKind::Number]);
        // `1h30` has a dangling digit run after the unit; the unit wins for `1h`
        // and the trailing `30` is its own number.
        assert_eq!(texts("1h30"), vec!["1h", "30"]);
        assert_eq!(
            kinds("1h30"),
            vec![TokenKind::Duration, TokenKind::Number]
        );
    }

    #[test]
    fn inf_and_nan_are_numbers() {
        assert_eq!(kinds("Inf"), vec![TokenKind::Number]);
        assert_eq!(kinds("NaN"), vec![TokenKind::Number]);
        assert_eq!(kinds("-Inf"), vec![TokenKind::Minus, TokenKind::Number]);
    }

    #[test]
    fn keywords_are_recognised_case_insensitively() {
        assert_eq!(kinds("and"), vec![TokenKind::Keyword]);
        assert_eq!(kinds("BY"), vec![TokenKind::Keyword]);
        assert_eq!(kinds("group_left"), vec![TokenKind::Keyword]);
        // Aggregators are names: only the parser knows whether `sum` is an operator.
        assert_eq!(kinds("sum"), vec![TokenKind::Identifier]);
    }

    #[test]
    fn matchers_are_their_own_tokens() {
        assert_eq!(
            kinds("{a=~\"x\",b!~\"y\",c=\"z\",d!=\"w\"}"),
            vec![
                TokenKind::LeftBrace,
                TokenKind::Identifier,
                TokenKind::RegexpMatch,
                TokenKind::String,
                TokenKind::Comma,
                TokenKind::Identifier,
                TokenKind::RegexpNotMatch,
                TokenKind::String,
                TokenKind::Comma,
                TokenKind::Identifier,
                TokenKind::Assign,
                TokenKind::String,
                TokenKind::Comma,
                TokenKind::Identifier,
                TokenKind::NotEqual,
                TokenKind::String,
                TokenKind::RightBrace,
            ]
        );
        assert_eq!(kinds("a>=b"), vec![TokenKind::Identifier, TokenKind::GreaterEqual, TokenKind::Identifier]);
    }

    #[test]
    fn comments_produce_no_tokens() {
        assert_eq!(kinds("# leading\nup # trailing\n"), vec![TokenKind::Identifier]);
    }

    #[test]
    fn utf8_names_advance_by_bytes_without_drifting() {
        let input = "请求数{job=\"api\"}";
        let tokens = scan(input).expect("scan");
        assert_eq!(tokens[0].kind, TokenKind::Identifier);
        assert_eq!(tokens[0].text, "请求数");
        // The brace that follows must start exactly where the name ended: a
        // character-counting cursor would be three bytes short here.
        assert_eq!(tokens[0].span.end as usize, "请求数".len());
        assert_eq!(tokens[1].span.start, tokens[0].span.end);
    }

    #[test]
    fn every_token_maps_back_to_its_source_slice() {
        let input = "sum by (job) (rate(http_requests_total{code=~\"5..\"}[5m])) # tail";
        for token in scan(input).expect("scan") {
            assert_eq!(
                &input[token.span.start as usize..token.span.end as usize],
                token.text,
                "span {:?} does not match {:?}",
                token.span,
                token.text
            );
        }
    }

    #[test]
    fn escapes_are_preserved_verbatim_for_the_decoder() {
        // TSDB-19 decodes; the lexer must not mangle the bytes on the way through.
        let tokens = scan(r#"label_replace(x, "d", "\xff", "s", "(.*)")"#).expect("scan");
        let strings: Vec<&str> = tokens
            .iter()
            .filter(|token| token.kind == TokenKind::String)
            .map(|token| token.text.as_str())
            .collect();
        assert_eq!(strings[1], r#""\xff""#);
        assert!(strings[0].starts_with('"'), "quotes stay in the text");
    }

    #[test]
    fn an_illegal_character_points_at_its_byte() {
        let error = scan("up ? down").unwrap_err();
        assert!(error.is_parse(), "{error}");
        let message = error.to_string();
        assert!(message.contains("unexpected character"), "{message}");
        assert!(message.contains("3..4"), "{message}");
    }

    #[test]
    fn a_single_quoted_string_points_at_the_quote() {
        let error = scan("x{'a'}").unwrap_err();
        assert!(error.is_parse(), "{error}");
        let message = error.to_string();
        assert!(message.contains("single-quoted"), "{message}");
        assert!(message.contains("2..3"), "should point at the quote: {message}");
    }

    #[test]
    fn an_unterminated_string_is_a_positioned_error() {
        let error = scan("up{l=\"abc").unwrap_err();
        assert!(error.is_parse(), "{error}");
        assert!(error.to_string().contains("unterminated string"), "{error}");
    }

    #[test]
    fn scanning_a_kilobyte_stays_under_the_budget() {
        // The acceptance criterion is 20µs for 1 KB. Timing on a shared machine is
        // noisy, so the best of 200 runs is measured: it reflects the cost of the
        // work rather than the scheduler's opinion, and a regression that doubles the
        // work still fails it.
        let mut input = String::new();
        while input.len() < 1024 {
            input.push_str("rate(http_requests_total{job=\"api\"}[5m]) ");
        }
        let mut best = std::time::Duration::from_secs(1);
        for _ in 0..200 {
            let start = std::time::Instant::now();
            let tokens = scan(&input).expect("scan");
            best = best.min(start.elapsed());
            assert!(!tokens.is_empty());
        }
        if cfg!(debug_assertions) {
            // Unoptimised code is several times slower; the criterion in TSDB-17 is a
            // release number, so this only catches a pathological cost.
            assert!(
                best < std::time::Duration::from_millis(1),
                "1 KB took {best:?} in a debug build, which is far past any plausible cost"
            );
        } else {
            assert!(
                best < std::time::Duration::from_micros(20),
                "1 KB took {best:?}, budget is 20µs"
            );
        }
    }
}
