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
