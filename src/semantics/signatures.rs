//! Function signatures: the one declaration both backends and the analyzer read.
//!
//! A signature says what a function accepts, what it returns, and — by omission — what
//! it cannot do. `rate` takes a range vector and returns an instant vector; that single
//! sentence is what makes `rate(x)` a type error and `rate(x[5m])` valid, in the analyzer
//! and in both execution paths.
//!
//! # This table is not finished
//!
//! Prometheus has 91 functions; this table describes the ones whose signatures are
//! unambiguous, which is enough for inference to work and for the analyzer to reject the
//! obvious mistakes. TSDB-28 completes it and adds the per-function facts that are not
//! about types at all (which functions drop `__name__`, which require a histogram, which
//! are gated behind a flag).
//!
//! While it is incomplete, a name the table does not have is reported as
//! [`Error::Unsupported`] with TSDB-28's number, not as an unknown function: the
//! difference matters, because a type error is a verdict and a gap is not.
//! [`Signatures::is_complete`] is the switch: when TSDB-28 flips it, the same code path
//! starts rejecting unknown names.

use crate::error::{Error, Result};
use crate::syntax::ValueType;

/// What a function accepts and returns.
#[derive(Debug, Clone, Copy)]
pub struct Signature {
    /// The name as written in a query.
    pub name: &'static str,
    /// Argument types, in order.
    pub arguments: &'static [ValueType],
    /// The type of the result.
    pub result: ValueType,
    /// True when the function accepts any number of trailing arguments.
    pub variadic: bool,
}

impl Signature {
    /// Checks the number of arguments.
    ///
    /// # Errors
    ///
    /// [`Error::Semantic`] naming the function and the count it expects.
    pub fn check_arity(&self, name: &str, count: usize) -> Result<()> {
        let fixed = self.arguments.len();
        let accepted = if self.variadic { count >= fixed } else { count == fixed };
        if accepted {
            return Ok(());
        }
        let expected = if self.variadic {
            format!("at least {fixed}")
        } else {
            fixed.to_string()
        };
        Err(Error::Semantic(format!(
            "{name}() takes {expected} argument(s), found {count}"
        )))
    }

    /// Checks the argument types.
    ///
    /// # Errors
    ///
    /// [`Error::Semantic`] naming the position and what was expected.
    pub fn check_arguments(&self, name: &str, actual: &[ValueType]) -> Result<()> {
        for (index, (expected, found)) in self.arguments.iter().zip(actual).enumerate() {
            if expected != found {
                return Err(Error::Semantic(format!(
                    "{name}() argument {} is {found}, expected {expected}",
                    index + 1
                )));
            }
        }
        Ok(())
    }
}

/// A lookup table of signatures.
#[derive(Debug)]
pub struct Signatures {
    entries: &'static [Signature],
    /// False while TSDB-28 is still filling the table in.
    complete: bool,
}

impl Signatures {
    /// A table over a fixed slice.
    pub const fn new(entries: &'static [Signature], complete: bool) -> Self {
        Self { entries, complete }
    }

    /// The signature of `name`, if the table has it.
    pub fn lookup(&self, name: &str) -> Option<&'static Signature> {
        self.entries
            .iter()
            .find(|signature| signature.name.eq_ignore_ascii_case(name))
    }

    /// True when a name missing from the table means "does not exist" rather than
    /// "not described yet".
    pub const fn is_complete(&self) -> bool {
        self.complete
    }

    /// How many functions the table describes.
    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when the table is empty.
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

const VECTOR: ValueType = ValueType::InstantVector;
const MATRIX: ValueType = ValueType::RangeVector;
const SCALAR: ValueType = ValueType::Scalar;
const STRING: ValueType = ValueType::String;

/// The signatures this crate knows today.
///
/// Deliberately only the ones where the shape is not in doubt: counter functions,
/// `*_over_time`, the scalar/vector converters, the math functions and the label
/// functions. Anything that would need a guess (the `histogram_*` family, `info`, the
/// experimental functions) waits for TSDB-28 rather than being guessed wrong here.
const ENTRIES: &[Signature] = &[
    // Counter and delta functions: one range vector in, one instant vector out.
    sig("rate", &[MATRIX], VECTOR),
    sig("irate", &[MATRIX], VECTOR),
    sig("increase", &[MATRIX], VECTOR),
    sig("delta", &[MATRIX], VECTOR),
    sig("idelta", &[MATRIX], VECTOR),
    sig("resets", &[MATRIX], VECTOR),
    sig("changes", &[MATRIX], VECTOR),
    sig("deriv", &[MATRIX], VECTOR),
    // `*_over_time`: same shape.
    sig("sum_over_time", &[MATRIX], VECTOR),
    sig("avg_over_time", &[MATRIX], VECTOR),
    sig("min_over_time", &[MATRIX], VECTOR),
    sig("max_over_time", &[MATRIX], VECTOR),
    sig("count_over_time", &[MATRIX], VECTOR),
    sig("last_over_time", &[MATRIX], VECTOR),
    sig("present_over_time", &[MATRIX], VECTOR),
    sig("stddev_over_time", &[MATRIX], VECTOR),
    sig("stdvar_over_time", &[MATRIX], VECTOR),
    // Converters.
    sig("scalar", &[VECTOR], SCALAR),
    sig("vector", &[SCALAR], VECTOR),
    // No arguments at all.
    sig("time", &[], SCALAR),
    sig("pi", &[], SCALAR),
    // Element-wise math on an instant vector.
    sig("abs", &[VECTOR], VECTOR),
    sig("ceil", &[VECTOR], VECTOR),
    sig("floor", &[VECTOR], VECTOR),
    sig("sqrt", &[VECTOR], VECTOR),
    sig("exp", &[VECTOR], VECTOR),
    sig("ln", &[VECTOR], VECTOR),
    sig("log2", &[VECTOR], VECTOR),
    sig("log10", &[VECTOR], VECTOR),
    sig("timestamp", &[VECTOR], VECTOR),
    sig("sort", &[VECTOR], VECTOR),
    sig("sort_desc", &[VECTOR], VECTOR),
    sig("absent", &[VECTOR], VECTOR),
    // Clamping takes two scalars after the vector.
    sig("clamp", &[VECTOR, SCALAR, SCALAR], VECTOR),
    sig("clamp_min", &[VECTOR, SCALAR], VECTOR),
    sig("clamp_max", &[VECTOR, SCALAR], VECTOR),
    sig("round", &[VECTOR, SCALAR], VECTOR),
    // Label rewriting: a vector, then strings.
    sig("label_replace", &[VECTOR, STRING, STRING, STRING, STRING], VECTOR),
    Signature {
        name: "label_join",
        arguments: &[VECTOR, STRING, STRING],
        result: VECTOR,
        variadic: true,
    },
];

const fn sig(name: &'static str, arguments: &'static [ValueType], result: ValueType) -> Signature {
    Signature {
        name,
        arguments,
        result,
        variadic: false,
    }
}

static STANDARD: Signatures = Signatures::new(ENTRIES, false);

/// The shared table.
pub fn standard() -> &'static Signatures {
    &STANDARD
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signature_is_found_case_insensitively() {
        assert!(standard().lookup("rate").is_some());
        assert!(standard().lookup("RATE").is_some());
        assert!(standard().lookup("no_such_function").is_none());
    }

    #[test]
    fn arity_is_checked_and_explained() {
        let rate = standard().lookup("rate").expect("rate");
        assert!(rate.check_arity("rate", 1).is_ok());
        let error = rate.check_arity("rate", 2).unwrap_err();
        assert!(error.to_string().contains("takes 1 argument"), "{error}");

        let time = standard().lookup("time").expect("time");
        assert!(time.check_arity("time", 0).is_ok());
        let error = time.check_arity("time", 1).unwrap_err();
        assert!(error.to_string().contains("takes 0 argument"), "{error}");
    }

    #[test]
    fn a_variadic_signature_accepts_trailing_arguments() {
        let join = standard().lookup("label_join").expect("label_join");
        assert!(join.check_arity("label_join", 3).is_ok());
        assert!(join.check_arity("label_join", 6).is_ok());
        assert!(join.check_arity("label_join", 2).is_err());
    }

    #[test]
    fn argument_types_are_checked_by_position() {
        let clamp = standard().lookup("clamp").expect("clamp");
        let error = clamp
            .check_arguments("clamp", &[VECTOR, STRING, SCALAR])
            .unwrap_err();
        assert!(error.to_string().contains("argument 2"), "{error}");
        assert!(error.to_string().contains("scalar"), "{error}");
    }

    #[test]
    fn the_table_says_it_is_incomplete() {
        // Until TSDB-28 flips this, a missing name is a gap rather than a verdict.
        assert!(!standard().is_complete());
        assert!(standard().len() >= 30, "only {} entries", standard().len());
    }
}
