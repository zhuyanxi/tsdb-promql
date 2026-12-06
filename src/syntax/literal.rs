//! Literal values: what the text of a number or a duration actually means.
//!
//! The lexer (`super::lexer`) decides that `5m` is a duration and `0x1f` is a number;
//! this module decides that the first is 300000 milliseconds and the second is 31.0.
//! Keeping the two apart is what lets the parser hold raw spans for error messages
//! while still handing the engine ready values.
//!
//! # Durations
//!
//! A duration is `(<digits><unit>)+` with units `ms s m h d w y`, so `1h30m` and
//! `20s500ms` are both valid. Arithmetic is checked: a duration that would overflow
//! `i64` milliseconds is an error rather than a wrapped number, because a wrapped
//! window silently selects the wrong samples.
//!
//! Prometheus only allows these units in PromQL. `5x` is therefore an error that
//! names `x`, not a number followed by an identifier.
//!
//! # Strings
//!
//! Go's `strconv.Unquote` is the reference, because that is what Prometheus calls:
//! `"…"` interprets escapes, `` `…` `` does not and may span lines, and a
//! single-quoted literal is not PromQL at all. The escape table is therefore Go's:
//! `\a \b \f \n \r \t \v \\ \"`, `\xNN`, `\NNN` (octal), `\uNNNN` and
//! `\UNNNNNNNN`.
//!
//! **Bytes above 0x7f.** Go strings are byte strings, so `"\xff"` is one invalid
//! UTF-8 byte. This crate's labels and text are `String`, which cannot hold that. The
//! decoder maps the byte to the code point U+00NN instead, so the byte survives to the
//! place that judges it — a label name like `"\xff"` is rejected by the label rule,
//! which is exactly what Prometheus does, and a label *value* keeps a one-byte-per-byte
//! identity instead of being silently dropped. The alternative, refusing the escape,
//! would turn a semantic error into a parse error and lose that distinction.
//!
//! # Numbers
//!
//! Decimal (`1`, `1.5`, `.5`, `1e-9`), hexadecimal (`0x1f`, parsed as an integer like
//! upstream), and the three special spellings `Inf`, `+Inf`, `-Inf`, `NaN`. A finite
//! spelling that overflows `f64` (`1e999`) is an error: upstream's `strconv`
//! reports a range error, and answering `+Inf` would turn a typo into a query that
//! matches everything.

use crate::error::{Error, Result};

/// Duration units, in milliseconds. `ms` first so it is never read as `m` + `s`.
const UNITS: &[(&str, i64)] = &[
    ("ms", 1),
    ("s", 1_000),
    ("m", 60_000),
    ("h", 3_600_000),
    ("d", 86_400_000),
    ("w", 604_800_000),
    ("y", 31_536_000_000),
];

/// Parses a duration into milliseconds.
///
/// # Errors
///
/// [`Error::Parse`] when the text is empty, has a missing or unknown unit, or does
/// not fit in an `i64` of milliseconds.
pub fn parse_duration(text: &str) -> Result<i64> {
    let text = text.trim();
    if text.is_empty() {
        return Err(parse_error("a duration cannot be empty"));
    }
    if text.starts_with('-') {
        return Err(parse_error(format!(
            "a duration is unsigned; {text:?} is a subtraction, not a literal"
        )));
    }
    if !text.starts_with(|character: char| character.is_ascii_digit()) {
        return Err(parse_error(format!(
            "a duration starts with a digit, not {text:?}"
        )));
    }

    let mut total: i64 = 0;
    let mut rest = text;
    while !rest.is_empty() {
        let digits_end = rest
            .find(|character: char| !character.is_ascii_digit())
            .unwrap_or(rest.len());
        if digits_end == 0 {
            return Err(parse_error(format!(
                "expected a number in {rest:?}"
            )));
        }
        let value: i64 = rest[..digits_end]
            .parse()
            .map_err(|_| parse_error(format!("{text:?} does not fit in a duration")))?;
        let unit_rest = &rest[digits_end..];
        let Some((unit, millis)) = UNITS
            .iter()
            .find(|(unit, _)| unit_rest.starts_with(unit))
        else {
            return Err(unknown_unit(unit_rest, text));
        };
        total = value
            .checked_mul(*millis)
            .and_then(|scaled| total.checked_add(scaled))
            .ok_or_else(|| parse_error(format!("{text:?} is longer than a duration can be")))?;
        rest = &unit_rest[unit.len()..];
    }
    Ok(total)
}

/// Names what followed the digits, so `5x` says `x` rather than "invalid duration".
fn unknown_unit(rest: &str, whole: &str) -> Error {
    let unit: String = rest.chars().take_while(|c| c.is_alphanumeric()).collect();
    if unit.is_empty() {
        parse_error(format!("{whole:?} ends without a unit"))
    } else {
        parse_error(format!(
            "unknown duration unit {unit:?} in {whole:?}; expected one of ms, s, m, h, d, w, y"
        ))
    }
}

/// Decodes a quoted string literal, as Go's `strconv.Unquote` does.
///
/// The input is the token's text with its quotes, exactly as the lexer produced it.
///
/// # Errors
///
/// [`Error::Parse`] for a single-quoted literal, an unterminated literal, a newline
/// inside a double-quoted literal, an unknown escape, a malformed hex or octal escape,
/// or a `\u` value that is not a Unicode scalar (a surrogate, or above `0x10FFFF`).
pub fn parse_string(text: &str) -> Result<String> {
    if let Some(body) = text.strip_prefix('`') {
        let Some(body) = body.strip_suffix('`') else {
            return Err(parse_error("unterminated raw string"));
        };
        // Go discards carriage returns in raw literals so that a file saved with CRLF
        // behaves like one saved with LF.
        return Ok(body.replace('\r', ""));
    }
    if text.starts_with('\'') {
        return Err(parse_error(
            "single-quoted strings are not valid PromQL; use double quotes or backticks",
        ));
    }
    let Some(body) = text.strip_prefix('"') else {
        return Err(parse_error(format!("{text:?} is not a string literal")));
    };
    let Some(body) = body.strip_suffix('"') else {
        return Err(parse_error("unterminated string literal"));
    };

    let mut out = String::with_capacity(body.len());
    let mut characters = body.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '\n' | '\r' => {
                return Err(parse_error(
                    "a newline inside a double-quoted string; use \\n or a raw string",
                ))
            }
            '\\' => {
                let Some(escape) = characters.next() else {
                    // The only way here is a body ending in an unpaired backslash, which
                    // means the `"` we stripped as the closing quote was escaped: the
                    // literal is unterminated, not malformed.
                    return Err(parse_error(
                        "unterminated string literal: the closing quote is escaped",
                    ));
                };
                out.push(decode_escape(escape, &mut characters)?);
            }
            other => out.push(other),
        }
    }
    Ok(out)
}

/// Decodes the character after a backslash.
fn decode_escape<I>(escape: char, rest: &mut std::iter::Peekable<I>) -> Result<char>
where
    I: Iterator<Item = char>,
{
    let simple = match escape {
        'a' => Some('\u{7}'),
        'b' => Some('\u{8}'),
        'f' => Some('\u{c}'),
        'n' => Some('\n'),
        'r' => Some('\r'),
        't' => Some('\t'),
        'v' => Some('\u{b}'),
        '\\' => Some('\\'),
        '"' => Some('"'),
        _ => None,
    };
    if let Some(decoded) = simple {
        return Ok(decoded);
    }
    match escape {
        // `\xNN` and octal escapes are bytes; see the module docs for the mapping.
        'x' => Ok(byte_char(take_hex(rest, 2, "\\x")?)?),
        '0'..='7' => {
            let mut octal = String::from(escape);
            for _ in 0..2 {
                match rest.peek() {
                    Some(next) if ('0'..='7').contains(next) => {
                        octal.push(*next);
                        rest.next();
                    }
                    _ => return Err(parse_error(format!("octal escape \\{octal} needs three digits"))),
                }
            }
            let value = u32::from_str_radix(&octal, 8)
                .map_err(|_| parse_error(format!("\\{octal} is not an octal escape")))?;
            if value > 0xFF {
                return Err(parse_error(format!("octal escape \\{octal} is above 255")));
            }
            Ok(byte_char(value)?)
        }
        'u' => unicode_char(take_hex(rest, 4, "\\u")?),
        'U' => unicode_char(take_hex(rest, 8, "\\U")?),
        other => Err(parse_error(format!("unknown escape \\{other}"))),
    }
}

fn take_hex<I>(rest: &mut std::iter::Peekable<I>, count: usize, prefix: &str) -> Result<u32>
where
    I: Iterator<Item = char>,
{
    let mut digits = String::with_capacity(count);
    for _ in 0..count {
        match rest.next() {
            Some(next) if next.is_ascii_hexdigit() => digits.push(next),
            Some(next) => {
                return Err(parse_error(format!(
                    "{prefix}{digits}{next} is not a hex escape"
                )))
            }
            None => return Err(parse_error(format!("{prefix}{digits} is cut short"))),
        }
    }
    u32::from_str_radix(&digits, 16)
        .map_err(|_| parse_error(format!("{prefix}{digits} is not a hex escape")))
}

/// A byte as a code point: ASCII stays ASCII, a high byte becomes U+00NN.
///
/// This is the one place where Go's byte string and this crate's UTF-8 text disagree;
/// the module docs explain why it is a mapping rather than an error.
fn byte_char(byte: u32) -> Result<char> {
    match byte {
        0..=0xFF => Ok(char::from(byte as u8)),
        other => Err(parse_error(format!(
            "escape produces {other}, which is not a byte"
        ))),
    }
}

fn unicode_char(value: u32) -> Result<char> {
    char::from_u32(value)
        .ok_or_else(|| parse_error(format!("\\u{value:04X} is not a Unicode scalar value")))
}

/// Parses a number into `f64`.
///
/// Accepts decimal, exponent, hexadecimal and the special spellings.
///
/// # Errors
///
/// [`Error::Parse`] when the text is empty, is not a number, or overflows `f64`.
pub fn parse_number(text: &str) -> Result<f64> {
    let text = text.trim();
    if text.is_empty() {
        return Err(parse_error("a number cannot be empty"));
    }

    // Special spellings, case-insensitive like upstream's `strconv.ParseFloat`.
    let lowered = text.to_ascii_lowercase();
    let special = match lowered.strip_prefix(['+', '-']) {
        Some(rest) => (rest, lowered.starts_with('-')),
        None => (lowered.as_str(), false),
    };
    match special {
        ("inf" | "infinity", negative) => {
            return Ok(if negative { f64::NEG_INFINITY } else { f64::INFINITY })
        }
        ("nan", _) => return Ok(f64::NAN),
        _ => {}
    }

    // Hexadecimal is an integer upstream: `0x1f` is 31, not a float literal.
    let (body, negative) = match text.strip_prefix('-') {
        Some(rest) => (rest, true),
        None => (text.strip_prefix('+').unwrap_or(text), false),
    };
    if let Some(hex) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        let value = i64::from_str_radix(hex, 16)
            .map_err(|_| parse_error(format!("{text:?} is not a hexadecimal number")))?;
        let value = value as f64;
        // Preserve the sign of a negative zero: `-0x0` is still negative zero.
        return Ok(if negative { -value } else { value });
    }

    let value: f64 = text
        .parse()
        .map_err(|_| parse_error(format!("{text:?} is not a number")))?;
    // A finite spelling that lands on infinity is an overflow, not a large number.
    if value.is_infinite() {
        return Err(parse_error(format!("{text:?} overflows f64")));
    }
    Ok(value)
}

fn parse_error(message: impl Into<String>) -> Error {
    Error::Parse(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_add_up_across_units() {
        assert_eq!(parse_duration("20s500ms").unwrap(), 20_500);
        assert_eq!(parse_duration("1h30m").unwrap(), 5_400_000);
        assert_eq!(parse_duration("1y").unwrap(), 31_536_000_000);
        assert_eq!(parse_duration("5ms").unwrap(), 5, "ms is not m followed by s");
        assert_eq!(parse_duration("0s").unwrap(), 0);
    }

    #[test]
    fn a_duration_without_a_unit_is_rejected() {
        let error = parse_duration("5").unwrap_err();
        assert!(error.is_parse(), "{error}");
        assert!(error.to_string().contains("without a unit"), "{error}");
    }

    #[test]
    fn an_unknown_unit_is_named() {
        let error = parse_duration("5x").unwrap_err();
        assert!(error.is_parse(), "{error}");
        let message = error.to_string();
        assert!(message.contains("\"x\""), "{message}");
        assert!(message.contains("ms, s, m, h, d, w, y"), "{message}");
    }

    #[test]
    fn an_overflow_is_an_error_not_a_wrapped_window() {
        let error = parse_duration("1000000000y").unwrap_err();
        assert!(error.is_parse(), "{error}");
        assert!(error.to_string().contains("longer than"), "{error}");
    }

    #[test]
    fn decimal_and_hex_numbers_both_parse() {
        assert_eq!(parse_number("0x1f").unwrap(), 31.0);
        assert_eq!(parse_number("0X10").unwrap(), 16.0);
        assert_eq!(parse_number("1e-9").unwrap(), 1e-9);
        assert_eq!(parse_number(".5").unwrap(), 0.5);
        assert_eq!(parse_number("1.").unwrap(), 1.0);
        assert_eq!(parse_number("+1.5").unwrap(), 1.5);
        assert_eq!(parse_number("-2").unwrap(), -2.0);
    }

    #[test]
    fn special_values_parse_in_any_case() {
        assert!(parse_number("Inf").unwrap().is_infinite());
        assert_eq!(parse_number("inf").unwrap(), f64::INFINITY);
        assert_eq!(parse_number("-Inf").unwrap(), f64::NEG_INFINITY);
        assert_eq!(parse_number("+Infinity").unwrap(), f64::INFINITY);
        assert!(parse_number("NaN").unwrap().is_nan());
        assert!(parse_number("nan").unwrap().is_nan());
    }

    #[test]
    fn an_overflowing_number_is_rejected() {
        let error = parse_number("1e999").unwrap_err();
        assert!(error.is_parse(), "{error}");
        assert!(error.to_string().contains("overflows"), "{error}");
    }

    #[test]
    fn garbage_is_rejected_rather_than_guessed() {
        for text in ["", "   ", "abc", "1.2.3", "5x"] {
            assert!(parse_number(text).is_err(), "{text:?} should not parse");
        }
    }

    #[test]
    fn a_duration_expression_is_not_a_literal() {
        // `(1+2)m` is the duration-expression extension (TSDB-65), off by default:
        // with the flag closed it must fail here rather than be evaluated silently.
        let error = parse_duration("(1+2)m").unwrap_err();
        assert!(error.is_parse(), "{error}");
        assert!(error.to_string().contains("starts with a digit"), "{error}");
    }
}

#[cfg(test)]
mod string_tests {
    use super::*;

    #[test]
    fn escapes_produce_the_characters_go_produces() {
        assert_eq!(parse_string(r#""a\nb""#).unwrap(), "a\nb");
        assert_eq!(parse_string(r#""a\tb""#).unwrap(), "a\tb");
        assert_eq!(parse_string(r#""\\""#).unwrap(), "\\");
        assert_eq!(parse_string(r#""\"""#).unwrap(), "\"");
        assert_eq!(parse_string(r#""\a\b\f\v""#).unwrap(), "\u{7}\u{8}\u{c}\u{b}");
    }

    #[test]
    fn a_raw_string_does_not_interpret_escapes() {
        let text = "`a\\nb`";
        assert_eq!(parse_string(text).unwrap(), "a\\nb");
        // Raw strings may contain double quotes, and may span lines.
        assert_eq!(parse_string("`say \"hi\"`").unwrap(), "say \"hi\"");
        assert_eq!(parse_string("`line1\nline2`").unwrap(), "line1\nline2");
        // Go discards carriage returns in raw literals.
        assert_eq!(parse_string("`a\r\nb`").unwrap(), "a\nb");
    }

    #[test]
    fn a_single_quoted_string_is_rejected_by_name() {
        let error = parse_string("'abc'").unwrap_err();
        assert!(error.is_parse(), "{error}");
        assert!(error.to_string().contains("single-quoted"), "{error}");
    }

    #[test]
    fn a_high_byte_survives_as_its_own_code_point() {
        // Go would produce one invalid UTF-8 byte; we keep its identity as U+00FF so
        // the label rule can reject it, which is what the corpus expects to happen.
        let decoded = parse_string(r#""\xff""#).unwrap();
        assert_eq!(decoded.chars().count(), 1);
        assert_eq!(decoded.chars().next().unwrap(), '\u{ff}');
        assert!(!decoded.is_ascii(), "the byte is above 0x7f");
    }

    #[test]
    fn unicode_escapes_are_scalar_values() {
        assert_eq!(parse_string(r#""o\u0308""#).unwrap(), "o\u{308}");
        assert_eq!(parse_string(r#""\U0001F600""#).unwrap(), "\u{1F600}");
        let surrogate = parse_string(r#""\uD800""#).unwrap_err();
        assert!(surrogate.is_parse(), "{surrogate}");
        assert!(surrogate.to_string().contains("Unicode scalar"), "{surrogate}");
    }

    #[test]
    fn octal_escapes_are_bytes() {
        assert_eq!(parse_string(r#""\101""#).unwrap(), "A");
        assert_eq!(parse_string(r#""\377""#).unwrap(), "\u{ff}");
        assert!(parse_string(r#""\400""#).is_err(), "above 255");
    }

    #[test]
    fn broken_escapes_say_what_is_wrong() {
        let unknown = parse_string(r#""\q""#).unwrap_err();
        assert!(unknown.to_string().contains("unknown escape"), "{unknown}");

        let short = parse_string(r#""\x1""#).unwrap_err();
        assert!(short.to_string().contains("cut short"), "{short}");

        // A literal cannot end in a bare backslash: it would escape the closing quote,
        // which makes the literal unterminated rather than malformed.
        let escaped_end = parse_string("\"abc\\\"").unwrap_err();
        assert!(escaped_end.to_string().contains("unterminated"), "{escaped_end}");

        let newline = parse_string("\"a\nb\"").unwrap_err();
        assert!(newline.to_string().contains("newline"), "{newline}");
    }

    #[test]
    fn a_non_literal_is_not_silently_accepted() {
        assert!(parse_string("abc").is_err());
        assert!(parse_string("\"abc").is_err(), "unterminated");
        assert!(parse_string("`abc").is_err(), "unterminated raw string");
    }

    #[test]
    fn a_token_decodes_through_the_same_table() {
        let tokens = crate::syntax::lexer::scan(r#"label_replace(x, "d", "\xff", "s", "(.*)")"#)
            .expect("scan");
        let strings: Vec<&crate::syntax::Token> = tokens
            .iter()
            .filter(|token| token.kind == crate::syntax::TokenKind::String)
            .collect();
        // `label_replace(x, "d", "\xff", "s", "(.*)")` has four string arguments.
        assert_eq!(strings[1].string().unwrap(), "\u{ff}");
        assert_eq!(strings[2].string().unwrap(), "s");
        assert_eq!(strings[3].string().unwrap(), "(.*)");
    }
}
