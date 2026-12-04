//! Label-manipulating functions: `label_replace` and `label_join`.
//!
//! These are the only functions here that rewrite a label set, and the only ones
//! that take string arguments. Two rules decide whether the result still matches
//! a series:
//!
//! * the **regex is anchored** — `label_replace(v, "d", "$1", "s", "a")` matches
//!   only the exact value `a`, not `api`. Prometheus wraps the expression in
//!   `^(?:...)$`; so does this module.
//! * a **missing source label is the empty string**, and an **empty replacement
//!   deletes the destination label**. `label_replace` is therefore a way to drop
//!   a label as well as to add one, and getting the empty case wrong leaves a
//!   label with an empty value that then breaks series identity.
//!
//! `__name__` is a label like any other here: `label_replace(v, "__name__", ...)`
//! renames the metric, which is a documented use.

use promql_rs::ast::{Expr, FunctionCall};
use regex::Regex;
use tsdb_blockset::Labels;

use super::{Evaluator, SeriesSource};
use crate::error::{Error, Result};
use crate::value::{InstantSample, Value};

/// True when `name` is handled here.
pub(crate) fn handles(name: &str) -> bool {
    matches!(name, "label_replace" | "label_join")
}

/// Applies `label_replace` or `label_join`.
pub(crate) fn call<'a, S: SeriesSource<'a>>(
    evaluator: &mut Evaluator<'a, S>,
    call: &FunctionCall,
    ts: i64,
) -> Result<Value> {
    match call.func.name {
        "label_replace" => label_replace(evaluator, call, ts),
        "label_join" => label_join(evaluator, call, ts),
        other => Err(Error::Unsupported(format!(
            "function {other}() is not evaluated"
        ))),
    }
}

fn label_replace<'a, S: SeriesSource<'a>>(
    evaluator: &mut Evaluator<'a, S>,
    call: &FunctionCall,
    ts: i64,
) -> Result<Value> {
    if call.args.len() != 5 {
        return Err(Error::InvalidQuery(format!(
            "label_replace() takes 5 arguments, got {}",
            call.args.len()
        )));
    }
    let destination = label_argument(&call.args[1], "label_replace", "destination label")?;
    let replacement = string_argument(&call.args[2], "label_replace", "replacement")?;
    // The source is only looked up, so any string is acceptable — the corpus
    // uses "nonexistent-src" and expects the series to pass through untouched.
    let source = string_argument(&call.args[3], "label_replace", "source label")?;
    let pattern = string_argument(&call.args[4], "label_replace", "regex")?;
    // Fully anchored, like Prometheus: the whole value must match.
    let regex = Regex::new(&format!("^(?:{pattern})$")).map_err(|error| {
        Error::InvalidQuery(format!("label_replace(): invalid regex {pattern:?}: {error}"))
    })?;

    let samples = vector_argument(evaluator, &call.args[0], ts, "label_replace")?;
    let mut out = Vec::with_capacity(samples.len());
    for sample in samples {
        let value = sample.labels.get(&source).unwrap_or("");
        let mut labels = sample.labels.clone();
        if let Some(captures) = regex.captures(value) {
            let mut expanded = String::new();
            captures.expand(&replacement, &mut expanded);
            labels = set_label(&labels, &destination, &expanded)?;
        }
        out.push(InstantSample {
            labels,
            value: sample.value,
        });
    }
    Ok(Value::Vector(out))
}

fn label_join<'a, S: SeriesSource<'a>>(
    evaluator: &mut Evaluator<'a, S>,
    call: &FunctionCall,
    ts: i64,
) -> Result<Value> {
    // Three arguments is legal: joining nothing yields the empty string, which
    // then deletes the destination label.
    if call.args.len() < 3 {
        return Err(Error::InvalidQuery(format!(
            "label_join() takes at least 3 arguments, got {}",
            call.args.len()
        )));
    }
    let destination = label_argument(&call.args[1], "label_join", "destination label")?;
    let separator = string_argument(&call.args[2], "label_join", "separator")?;
    let mut sources = Vec::with_capacity(call.args.len() - 3);
    for argument in &call.args[3..] {
        // Sources are lookups, not declarations.
        sources.push(string_argument(argument, "label_join", "source label")?);
    }

    let samples = vector_argument(evaluator, &call.args[0], ts, "label_join")?;
    let mut out = Vec::with_capacity(samples.len());
    for sample in samples {
        let joined = sources
            .iter()
            .map(|name| sample.labels.get(name).unwrap_or(""))
            .collect::<Vec<_>>()
            .join(&separator);
        let labels = set_label(&sample.labels, &destination, &joined)?;
        out.push(InstantSample {
            labels,
            value: sample.value,
        });
    }
    Ok(Value::Vector(out))
}

/// Sets or removes one label, keeping the set canonical.
///
/// An empty value deletes the label: Prometheus treats "replace with nothing" as
/// "drop it", which is what makes `label_replace` usable for filtering.
fn set_label(labels: &Labels, name: &str, value: &str) -> Result<Labels> {
    let pairs = labels
        .iter()
        .filter(|(existing, _)| *existing != name)
        .map(|(existing, existing_value)| (existing.to_string(), existing_value.to_string()))
        .chain(
            (!value.is_empty()).then(|| (name.to_string(), value.to_string())),
        );
    Labels::from_pairs(pairs).map_err(Error::BlockSet)
}

/// True when `name` is a classic label name.
///
/// The rule is `[a-zA-Z_][a-zA-Z0-9_]*`, deliberately narrower than "a Rust
/// identifier": the corpus asserts that `label_replace(v, "\xff", ...)` and an
/// empty name both fail, and a non-ASCII name would end up in a label set that can
/// no longer be compared with anything. The UTF-8 name syntax Prometheus 3.x adds
/// is a *selector* feature and is not used with `label_replace`.
fn valid_label_name(name: &str) -> bool {
    let mut characters = name.chars();
    match characters.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn label_argument(argument: &Expr, function: &str, role: &str) -> Result<String> {
    let name = string_argument(argument, function, role)?;
    if !valid_label_name(&name) {
        return Err(Error::InvalidQuery(format!(
            "{function}(): {name:?} is not a valid label name ({role})"
        )));
    }
    Ok(name)
}

fn string_argument(argument: &Expr, function: &str, role: &str) -> Result<String> {
    // The corpus writes arguments as `(("dst"))`; parentheses are syntax, not a
    // different kind of argument.
    let mut argument = argument;
    while let Expr::ParenExpr(paren) = argument {
        argument = &paren.expr;
    }
    match argument {
        Expr::StringLiteral(literal) => Ok(literal.value.clone()),
        other => Err(Error::InvalidQuery(format!(
            "{function}() needs a string literal as its {role}, got {}",
            super::super::type_of(other)
        ))),
    }
}

fn vector_argument<'a, S: SeriesSource<'a>>(
    evaluator: &mut Evaluator<'a, S>,
    argument: &Expr,
    ts: i64,
    function: &str,
) -> Result<Vec<InstantSample>> {
    match evaluator.eval(argument, ts)? {
        Value::Vector(samples) => Ok(samples),
        other => Err(Error::Unsupported(format!(
            "{function}() over {} is not evaluated; an instant vector is required",
            other.type_name()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(pairs: &[(&str, &str)]) -> Labels {
        Labels::from_strs(pairs.iter().copied()).unwrap()
    }

    #[test]
    fn an_empty_value_removes_the_label() {
        let input = labels(&[("__name__", "up"), ("job", "api"), ("zone", "eu")]);
        let output = set_label(&input, "zone", "").unwrap();
        assert_eq!(output, labels(&[("__name__", "up"), ("job", "api")]));
    }

    #[test]
    fn an_existing_label_is_replaced_not_duplicated() {
        let input = labels(&[("__name__", "up"), ("job", "api")]);
        let output = set_label(&input, "job", "web").unwrap();
        assert_eq!(output, labels(&[("__name__", "up"), ("job", "web")]));
    }

    #[test]
    fn renaming_the_metric_goes_through_the_name_label() {
        let input = labels(&[("__name__", "up"), ("job", "api")]);
        let output = set_label(&input, "__name__", "down").unwrap();
        assert_eq!(output.metric_name(), Some("down"));
    }

    #[test]
    fn only_valid_label_names_are_accepted() {
        assert!(valid_label_name("job"));
        assert!(valid_label_name("_private"));
        assert!(valid_label_name("__name__"));
        assert!(valid_label_name("job2"));
        assert!(!valid_label_name(""));
        assert!(!valid_label_name("2job"));
        assert!(!valid_label_name("my-name"));
        assert!(!valid_label_name("with space"));
        assert!(!valid_label_name("\u{ff}"), "non-ASCII is not a classic name");
        assert!(!valid_label_name("über"));
    }

    #[test]
    fn the_regex_is_anchored() {
        let regex = Regex::new("^(?:api)$").unwrap();
        assert!(regex.captures("api").is_some());
        assert!(regex.captures("xapi").is_none(), "anchored at the start");
        assert!(regex.captures("apix").is_none(), "anchored at the end");
    }

    #[test]
    fn captures_expand_into_the_replacement() {
        let regex = Regex::new("^(?:a(.*))$").unwrap();
        let mut expanded = String::new();
        regex.captures("api").unwrap().expand("x$1", &mut expanded);
        assert_eq!(expanded, "xpi");
    }
}
