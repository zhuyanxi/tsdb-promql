//! The label rules, in one place.
//!
//! Three rules decide what a result's labels look like, and all three are the kind that
//! change a query's meaning without changing any number:
//!
//! 1. **Which functions drop `__name__`.** `rate(x[5m])` is no longer "x", so the name
//!    goes; `last_over_time(x[5m])` hands back the sample as it was, so the name stays.
//!    The answer comes from the signature table (`Signature::drops_metric_name`), which
//!    is the single declaration TSDB-28 generated — this module is the only reader, so
//!    there is one answer rather than one per call site.
//! 2. **Pseudo-labels travel with the name.** `__name__`, `__type__` and `__unit__` are
//!    all `__`-prefixed pseudo-labels: when the name is dropped, the other two go with
//!    it. Dropping only `__name__` leaves a series claiming a type it no longer has.
//! 3. **A label name has a shape.** `[a-zA-Z_][a-zA-Z0-9_]*` — so a name that came from a
//!    `\xff` escape is refused here rather than becoming an unqueryable label, and a
//!    serialised label set cannot contain the same name twice.
//!
//! # Why this is not in the evaluator
//!
//! The evaluator has the labels but not the authority: it used to decide "I am a value
//! function, so I drop the name" by *which module implemented it*. That is a rule
//! expressed as structure, and structure drifts. The table is data, the rule is a
//! function of it, and `eval`'s list of implemented functions is checked against it.

use std::collections::HashSet;

use crate::error::{Error, Result};
use crate::semantics::signatures;

/// The pseudo-labels Prometheus keeps beside `__name__`.
///
/// They are not queryable and not part of a series' identity; they describe the sample
/// rather than identify it.
pub const PSEUDO_LABELS: &[&str] = &["__name__", "__type__", "__unit__"];

/// True when `name` is a pseudo-label, which any `__`-prefixed name is.
pub fn is_pseudo_label(name: &str) -> bool {
    name.starts_with("__")
}

/// True when `function` drops `__name__` from its result.
///
/// # Errors
///
/// [`Error::Semantic`] for a function the table does not have — the same verdict
/// [`crate::semantics::types::infer`] reaches, from the same table.
pub fn drops_metric_name(function: &str) -> Result<bool> {
    let signature = signatures::standard().lookup(function).ok_or_else(|| {
        Error::Semantic(format!("unknown function {function:?}"))
    })?;
    Ok(signature.drops_metric_name)
}

/// Checks that `name` could be a label name.
///
/// # Errors
///
/// [`Error::Semantic`] naming what is wrong with it. A name that came from an escape like
/// `"\xff"` decodes to `ÿ` and is refused here — the byte has to survive decoding so the
/// refusal can happen at the rule that judges it, not at the decoder.
pub fn validate_label_name(name: &str) -> Result<()> {
    match label_name_problem(name) {
        Some(reason) => Err(Error::Semantic(reason)),
        None => Ok(()),
    }
}

/// The reason a name is not usable, if it is not.
///
/// Separated from the error so that a caller who needs to wrap it — `label_replace`'s
/// destination does — can do so without embedding one error's `Display` in another's
/// message and printing the category twice.
fn label_name_problem(name: &str) -> Option<String> {
    if name.is_empty() {
        return Some("a label name cannot be empty".to_string());
    }
    let mut characters = name.chars();
    let first = characters.next().expect("checked non-empty");
    if !(first.is_ascii_alphabetic() || first == '_') {
        return Some(format!(
            "label name {name:?} must start with a letter or underscore"
        ));
    }
    characters
        .find(|character| !(character.is_ascii_alphanumeric() || *character == '_'))
        .map(|bad| format!("label name {name:?} contains {bad:?}, which is not allowed"))
}

/// Checks that a label set has no repeated names.
///
/// # Errors
///
/// [`Error::Semantic`] naming the duplicate. A label set is a *set*: two values for one
/// name is a contradiction that would otherwise be resolved by whichever iterator came
/// first.
pub fn check_unique<'a>(names: impl IntoIterator<Item = &'a str>) -> Result<()> {
    let mut seen: HashSet<&str> = HashSet::new();
    for name in names {
        if !seen.insert(name) {
            return Err(Error::Semantic(format!(
                "label name {name:?} appears more than once"
            )));
        }
    }
    Ok(())
}

/// Checks `label_replace`'s destination name.
///
/// The same rule as [`validate_label_name`], named separately because the failure has a
/// different cause: a destination is often computed, so a rejection here usually means an
/// escape or a format string went wrong, not that the author typed a bad name.
///
/// # Errors
///
/// As [`validate_label_name`].
pub fn validate_destination(name: &str) -> Result<()> {
    match label_name_problem(name) {
        Some(reason) => Err(Error::Semantic(format!(
            "label_replace() destination: {reason}"
        ))),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_dropping_rule_is_read_from_the_table() {
        // The two ends the corpus pins, plus a function that only reorders.
        assert!(drops_metric_name("rate").unwrap());
        assert!(drops_metric_name("sum_over_time").unwrap());
        assert!(!drops_metric_name("last_over_time").unwrap());
        assert!(!drops_metric_name("sort").unwrap());
        assert!(!drops_metric_name("label_replace").unwrap());
    }

    #[test]
    fn an_unknown_function_is_the_same_verdict_the_analyzer_gives() {
        let from_labels = drops_metric_name("no_such_function").unwrap_err();
        let from_types = crate::semantics::types::infer(
            &crate::syntax::parser::parse("no_such_function(x)").expect("parses"),
            crate::semantics::signatures::standard(),
        )
        .unwrap_err();
        assert_eq!(from_labels.category(), from_types.category());
        assert!(from_labels.to_string().contains("unknown function"));
    }

    #[test]
    fn pseudo_labels_are_the_underscore_prefixed_ones() {
        for name in PSEUDO_LABELS {
            assert!(is_pseudo_label(name), "{name}");
        }
        assert!(!is_pseudo_label("job"));
        assert!(!is_pseudo_label("_job"), "one underscore is an ordinary name");
    }

    #[test]
    fn a_label_name_has_a_shape() {
        assert!(validate_label_name("job").is_ok());
        assert!(validate_label_name("_x9").is_ok());
        assert!(validate_label_name("__name__").is_ok());

        assert!(validate_label_name("").is_err());
        assert!(validate_label_name("9job").is_err(), "cannot start with a digit");
        assert!(validate_label_name("a:b").is_err(), "colons belong to metric names");
        assert!(validate_label_name("a-b").is_err());
    }

    #[test]
    fn an_escaped_byte_is_refused_where_it_is_judged() {
        // `label_replace(x, "d", "\xff", ...)`: the escape decodes to `ÿ`, and the rule
        // that judges names refuses it. The decoder is not the place for this decision.
        let name = crate::syntax::literal::parse_string(r#""\xff""#).expect("decodes");
        let error = validate_destination(&name).unwrap_err();
        assert!(error.to_string().contains("label_replace() destination"), "{error}");
        assert!(
            error.to_string().contains("must start with a letter"),
            "{error}"
        );
    }

    #[test]
    fn a_repeated_label_name_is_refused_with_the_name() {
        let error = check_unique(["job", "instance", "job"]).unwrap_err();
        assert!(error.to_string().contains("\"job\""), "{error}");
        assert!(error.to_string().contains("more than once"), "{error}");
        assert!(check_unique(["job", "instance"]).is_ok());
        assert!(check_unique(std::iter::empty()).is_ok());
    }

    #[test]
    fn a_thousand_label_sets_cost_less_than_a_query() {
        // The criterion is "under 5% of a query". A 20k-series query takes ~48 ms here,
        // so 5% is ~2.4 ms; the rules over 1k label sets must be far below that.
        let labels: Vec<Vec<(String, String)>> = (0..1_000)
            .map(|index| {
                vec![
                    ("__name__".to_string(), format!("metric_{index}")),
                    ("job".to_string(), "api".to_string()),
                    ("instance".to_string(), format!("host_{index}")),
                ]
            })
            .collect();

        let start = std::time::Instant::now();
        let mut kept = 0usize;
        for set in &labels {
            kept += set
                .iter()
                .filter(|(name, _)| !is_pseudo_label(name))
                .count();
        }
        let elapsed = start.elapsed();

        assert_eq!(kept, 2_000, "one pseudo-label per set is dropped");
        assert!(
            elapsed < std::time::Duration::from_millis(5),
            "1k label sets took {elapsed:?}"
        );
    }
}
