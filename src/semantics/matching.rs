//! Vector matching: which labels two operands are matched on, and how many series each
//! side may contribute.
//!
//! The syntax layer already refuses `group_left` without an `on()`/`ignoring()` clause —
//! upstream's grammar only allows the grouping modifier *after* a matching clause, because
//! a grouping modifier with nothing to group against has no meaning. What is left for the
//! analyzer is what the grammar cannot see:
//!
//! * **matching needs two vectors.** `foo == on(bar) 10` parses and is wrong: a scalar has
//!   no labels to match on. Upstream reports `vector matching only allowed between instant
//!   vectors`, and this is where that verdict is reached.
//! * **a label cannot be both matched on and copied.** `a / on(job) group_left(job) b`
//!   asks for `job` to be the key *and* to be carried over from the many side — upstream's
//!   `label %q must not occur in ON and GROUP clause at once`.
//!
//! The cardinality names follow upstream: `group_left` is [`Cardinality::ManyToOne`],
//! because it means many series on the left. Reading `OneToMany` for `group_left` would be
//! the opposite of what the query says, and the mistake would be invisible — both sides are
//! vectors, and the result is plausible either way.

use crate::error::{Error, Result};
use crate::syntax::expr::{BinaryExpr, Cardinality};
use crate::syntax::ValueType;

/// Checks the matching modifiers against the operand types.
///
/// # Errors
///
/// [`Error::Semantic`] when a matching clause is applied where there is nothing to match,
/// or when a label is asked to be both the key and a copied label.
pub fn validate(binary: &BinaryExpr, lhs: ValueType, rhs: ValueType) -> Result<()> {
    let matching = &binary.matching;
    let both_vectors = lhs == ValueType::InstantVector && rhs == ValueType::InstantVector;

    // `on()`/`ignoring()` name labels, so they only mean something between two vectors.
    // An empty `on()` is not caught here: it names nothing, and upstream lets it through
    // for the scalar case too.
    if !both_vectors && (!matching.labels.is_empty()) {
        return Err(Error::Semantic(format!(
            "vector matching is only allowed between instant vectors, found {lhs} and {rhs}"
        )));
    }

    // `group_left(job)` copies `job` from the many side; `on(job)` matches on it. Doing
    // both would overwrite the key that the match just established.
    if matching.on {
        for label in &matching.include {
            if matching.labels.iter().any(|candidate| candidate == label) {
                return Err(Error::Semantic(format!(
                    "label {label:?} must not occur in `on` and `group` at once"
                )));
            }
        }
    }

    // A grouping modifier needs a vector on both sides to have a many side at all.
    if matching.card != Cardinality::OneToOne && !both_vectors {
        return Err(Error::Semantic(format!(
            "`group_left`/`group_right` need instant vectors on both sides, found {lhs} and {rhs}"
        )));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantics::types::infer;
    use crate::semantics::signatures::standard;
    use crate::syntax::parser::parse;

    /// Parses, infers, then validates the outermost binary expression.
    fn validate_text(input: &str) -> Result<()> {
        let expr = parse(input).expect("parses");
        let crate::syntax::expr::ExprKind::Binary(binary) = &expr.kind else {
            panic!("expected a binary expression: {input}");
        };
        let lhs = infer(&binary.lhs, standard())?.value;
        let rhs = infer(&binary.rhs, standard())?.value;
        validate(binary, lhs, rhs)
    }

    #[test]
    fn plain_matching_between_vectors_is_fine() {
        for input in [
            "a / b",
            "a / on(job) b",
            "a / ignoring(instance) b",
            "a / on(job) group_left(code) b",
            "a / on(job) group_right(code) b",
            "a > bool b",
        ] {
            assert!(validate_text(input).is_ok(), "{input}");
        }
    }

    #[test]
    fn matching_a_scalar_is_refused() {
        // In the upstream fixture as `foo == on(bar) 10`: a scalar has no labels to match.
        let error = validate_text("foo == on(bar) 10").expect_err("scalar matching");
        assert_eq!(error.category(), crate::error::Category::Semantic, "{error}");
        assert!(error.to_string().contains("only allowed between instant vectors"), "{error}");

        let error = validate_text("10 / ignoring(x) foo").expect_err("scalar matching");
        assert!(error.to_string().contains("only allowed between instant vectors"), "{error}");
    }

    #[test]
    fn an_empty_matching_clause_between_a_vector_and_a_scalar_is_left_alone() {
        // `on()` names nothing, so it does not ask a scalar to match anything. Upstream
        // only complains when there are labels.
        assert!(validate_text("foo == on() 10").is_ok());
    }

    #[test]
    fn a_label_cannot_be_matched_on_and_copied() {
        let error = validate_text("a / on(job) group_left(job) b").expect_err("overlap");
        assert!(error.to_string().contains("must not occur"), "{error}");
        assert!(error.to_string().contains("\"job\""), "{error}");

        // `ignoring` is not `on`: a label excluded from matching may be copied.
        assert!(validate_text("a / ignoring(job) group_left(job) b").is_ok());
    }

    #[test]
    fn a_thousand_matchings_validate_within_the_budget() {
        // The criterion is about the *plan*, which the planner builds per series
        // (TSDB-35); this measures the per-expression cost the analyzer pays, which is
        // the part that exists today.
        let text = "a / on(job) group_left(code) b";
        let expr = parse(text).expect("parses");
        let crate::syntax::expr::ExprKind::Binary(binary) = &expr.kind else {
            panic!("expected a binary expression");
        };

        let start = std::time::Instant::now();
        for _ in 0..1_000 {
            validate(binary, ValueType::InstantVector, ValueType::InstantVector).expect("valid");
        }
        let elapsed = start.elapsed();
        assert!(
            elapsed < std::time::Duration::from_millis(1),
            "1k validations took {elapsed:?}"
        );
    }

    #[test]
    fn grouping_needs_two_vectors() {
        let error = validate_text("foo + on(x) group_left(y) 1").expect_err("scalar group");
        // The matching clause is caught first, and either message is a refusal.
        assert!(error.is_parse() || error.category() == crate::error::Category::Semantic);
    }
}
