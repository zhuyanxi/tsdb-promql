//! The panic-safe front door to `promql-rs`.
//!
//! `promql-rs 0.1.1` panics instead of returning an error for at least one class
//! of input: a zero-argument function call such as `time()` or `pi()` reaches
//! `pairs.next().unwrap()` in `parse_function_call` and unwraps `None`. A query
//! string is untrusted input — it comes from a user, a dashboard, a rule file —
//! so a panic there would take down whatever thread evaluates queries.
//!
//! Every parse in this crate therefore goes through [`parse_expression`], which
//! catches the unwind and turns it into [`Error::Parse`]. This is a deliberate
//! compatibility shim, not a substitute for the upstream fix; gap G1 in
//! `docs/baseline.md` tracks it.
//!
//! Requires a panic strategy of `unwind` (the Rust default). With
//! `panic = "abort"` the guard cannot work and the comment on
//! [`parse_expression`] says so.

use std::panic::{catch_unwind, AssertUnwindSafe};

use promql_rs::ast::Expr;

use crate::error::{Error, Result};

/// Parses a PromQL expression, converting a parser panic into an error.
///
/// Returns [`Error::Parse`] for syntax errors *and* for the upstream panic, with
/// a message that says which of the two happened.
///
/// ```rust
/// use tsdb_promql::parse::parse_expression;
///
/// assert!(parse_expression("sum(rate(http_requests_total[5m])) by (job)").is_ok());
/// assert!(parse_expression("sum(").is_err());
/// // Upstream panics on zero-argument functions; the guard returns an error.
/// assert!(parse_expression("time()").is_err());
/// ```
pub fn parse_expression(source: &str) -> Result<Expr> {
    if source.trim().is_empty() {
        return Err(Error::Parse("empty expression".into()));
    }
    match catch_unwind(AssertUnwindSafe(|| promql_rs::parser::parse(source))) {
        Ok(Ok(expr)) => Ok(expr),
        Ok(Err(error)) => Err(Error::Parse(first_line(&error.message))),
        Err(payload) => Err(Error::Parse(format!(
            "promql-rs panicked while parsing this expression: {}",
            panic_message(payload)
        ))),
    }
}

/// The first line of a pest error, which is the only part that is readable.
fn first_line(message: &str) -> String {
    message
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or(message)
        .trim()
        .to_string()
}

fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "unknown panic payload".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_valid_expression_parses() {
        let expr = parse_expression("up").unwrap();
        assert!(matches!(expr, Expr::VectorSelector(_)));
    }

    #[test]
    fn a_syntax_error_is_an_error_not_a_panic() {
        let error = parse_expression("sum(").unwrap_err();
        assert!(matches!(error, Error::Parse(_)), "{error}");
    }

    #[test]
    fn an_empty_expression_is_rejected_before_the_parser_sees_it() {
        assert!(matches!(parse_expression("   ").unwrap_err(), Error::Parse(_)));
    }

    #[test]
    fn zero_argument_functions_do_not_take_the_process_down() {
        // Upstream unwraps `None` here; the guard converts it.
        for expression in ["time()", "pi()"] {
            let error = parse_expression(expression).unwrap_err();
            assert!(matches!(error, Error::Parse(_)), "{expression}: {error}");
            assert!(
                error.to_string().contains("panicked"),
                "{expression}: {error}"
            );
        }
    }
}
