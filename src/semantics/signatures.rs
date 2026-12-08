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

#[path = "signatures_table.rs"]
mod table;

use table::ENTRIES as TABLE;

/// Which sample kinds a function is known to accept.
///
/// Evidence-based: `FloatOnly` means the corpus has no histogram case for the function,
/// not that it cannot take one. A function that silently accepted a histogram would return
/// floats that pretend to be bucket counts, so the distinction is eventually enforced — but
/// only where there is evidence to enforce it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleSupport {
    /// Only float samples.
    FloatOnly,
    /// Floats and both histogram kinds.
    FloatAndHistogram,
}

/// How many arguments a function accepts, following upstream's `Variadic` field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variadic {
    /// Exactly `arguments.len()` arguments.
    Fixed,
    /// One fewer than `arguments.len()` at least, plus at most `max_extra`.
    Bounded {
        /// How many extra arguments the function accepts.
        max_extra: usize,
    },
    /// One fewer than `arguments.len()` at least, with no upper bound.
    Unbounded,
}

/// What a function accepts and returns.
#[derive(Debug, Clone, Copy)]
pub struct Signature {
    /// The name as written in a query.
    pub name: &'static str,
    /// The fixed argument types, in order.
    pub arguments: &'static [ValueType],
    /// How the argument count varies.
    pub variadic: Variadic,
    /// The type of the result.
    pub result: ValueType,
    /// True when the function drops `__name__` from its result.
    ///
    /// The consequence is not cosmetic: `sum by (__name__)` groups on it, so getting
    /// this backwards changes the meaning of a query without changing any digit.
    pub drops_metric_name: bool,
    /// Which sample kinds the function is known to accept.
    pub samples: SampleSupport,
    /// True when the function needs an experimental flag to be enabled.
    pub experimental: bool,
}

impl Signature {
    /// Checks the number of arguments.
    ///
    /// # Errors
    ///
    /// [`Error::Semantic`] naming the function and the count it expects.
    pub fn check_arity(&self, name: &str, count: usize) -> Result<()> {
        let declared = self.arguments.len();
        // Upstream's minimum for a variadic function is one fewer than declared: the last
        // declared type describes the arguments that may repeat.
        let minimum = match self.variadic {
            Variadic::Fixed => declared,
            _ => declared.saturating_sub(1),
        };
        let accepted = match self.variadic {
            Variadic::Fixed => count == declared,
            Variadic::Bounded { max_extra } => count >= minimum && count <= minimum + max_extra,
            Variadic::Unbounded => count >= minimum,
        };
        if accepted {
            return Ok(());
        }
        let expected = match self.variadic {
            Variadic::Fixed => declared.to_string(),
            Variadic::Bounded { max_extra } => {
                format!("between {minimum} and {max_extra} plus {minimum}")
            }
            Variadic::Unbounded => format!("at least {minimum}"),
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
        for (index, found) in actual.iter().enumerate().take(self.arguments.len()) {
            let expected = self.arguments[index];
            if expected != *found {
                return Err(Error::Semantic(format!(
                    "{name}() argument {} is {found}, expected {expected}",
                    index + 1
                )));
            }
        }
        // Extra arguments take the type of the last declared one, as upstream does.
        if let (Some(tail), false) = (self.arguments.last(), self.arguments.is_empty()) {
            for (index, found) in actual.iter().enumerate().skip(self.arguments.len()) {
                if *found != *tail {
                    return Err(Error::Semantic(format!(
                        "{name}() argument {} is {found}, expected {tail}",
                        index + 1
                    )));
                }
            }
        }
        Ok(())
    }
}

/// A lookup table of signatures.
#[derive(Debug)]
pub struct Signatures {
    entries: &'static [Signature],
}

impl Signatures {
    /// A table over a fixed slice, which must be sorted by name.
    pub const fn new(entries: &'static [Signature]) -> Self {
        Self { entries }
    }

    /// The signature of `name`, if the table has it.
    ///
    /// A binary search: at most seven comparisons for 91 entries, no allocation. A
    /// perfect hash would save six of them and cost a dependency.
    pub fn lookup(&self, name: &str) -> Option<&'static Signature> {
        let lowered = name.to_ascii_lowercase();
        self.entries
            .binary_search_by(|signature| signature.name.cmp(lowered.as_str()))
            .ok()
            .map(|index| &self.entries[index])
    }

    /// True when a name missing from the table means "does not exist" rather than
    /// "not described yet".
    ///
    /// The table is complete as of TSDB-28, so an unknown name is an unknown function.
    pub const fn is_complete(&self) -> bool {
        true
    }

    /// How many functions the table describes.
    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when the table is empty.
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Every signature, for tests and for the coverage matrix (TSDB-66).
    pub const fn entries(&self) -> &'static [Signature] {
        self.entries
    }
}

static STANDARD: Signatures = Signatures::new(TABLE);

/// The shared table.
pub fn standard() -> &'static Signatures {
    &STANDARD
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_has_every_function_upstream_has() {
        // The acceptance criterion: a missing entry fails the build of the test, not a
        // query months later.
        assert_eq!(standard().len(), 91, "upstream has 91 functions");
        assert!(standard().is_complete());
    }

    #[test]
    fn entries_are_sorted_so_the_lookup_can_be_a_binary_search() {
        let names = standard().entries().iter().map(|entry| entry.name);
        let mut sorted: Vec<_> = standard().entries().iter().map(|entry| entry.name).collect();
        sorted.sort_unstable();
        assert_eq!(names.collect::<Vec<_>>(), sorted);
    }

    #[test]
    fn a_signature_is_found_case_insensitively_and_missing_ones_are_none() {
        assert!(standard().lookup("rate").is_some());
        assert!(standard().lookup("RATE").is_some());
        assert!(standard().lookup("no_such_function").is_none());
    }

    #[test]
    fn the_types_come_from_upstream() {
        let rate = standard().lookup("rate").expect("rate");
        assert_eq!(rate.arguments, &[ValueType::RangeVector]);
        assert_eq!(rate.result, ValueType::InstantVector);
        assert_eq!(rate.variadic, Variadic::Fixed, "rate takes exactly one argument");

        let scalar = standard().lookup("scalar").expect("scalar");
        assert_eq!(scalar.arguments, &[ValueType::InstantVector]);
        assert_eq!(scalar.result, ValueType::Scalar);

        let time = standard().lookup("time").expect("time");
        assert!(time.arguments.is_empty());
        assert_eq!(time.result, ValueType::Scalar);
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
    fn an_unbounded_signature_accepts_extra_arguments_of_its_tail_type() {
        // `label_join` declares four types and `Variadic: -1`: at least three arguments,
        // no upper bound, and the extras take the last declared type.
        let join = standard().lookup("label_join").expect("label_join");
        assert_eq!(join.arguments.len(), 4);
        assert_eq!(join.variadic, Variadic::Unbounded);
        assert!(join.check_arity("label_join", 2).is_err(), "minimum is three");
        assert!(join.check_arity("label_join", 3).is_ok());
        assert!(join.check_arity("label_join", 60).is_ok());

        assert!(join
            .check_arguments("label_join", &[ValueType::InstantVector, ValueType::String, ValueType::String])
            .is_ok());
        // An extra argument must still be a string.
        assert!(join
            .check_arguments(
                "label_join",
                &[ValueType::InstantVector, ValueType::String, ValueType::String, ValueType::Scalar]
            )
            .is_err());
    }

    #[test]
    fn a_bounded_signature_has_a_maximum() {
        // `round(v)` and `round(v, 5)` are both valid; `round(v, 5, 1)` is not.
        let round = standard().lookup("round").expect("round");
        assert_eq!(round.variadic, Variadic::Bounded { max_extra: 1 });
        assert!(round.check_arity("round", 1).is_ok());
        assert!(round.check_arity("round", 2).is_ok());
        let error = round.check_arity("round", 3).unwrap_err();
        assert!(error.to_string().contains("between"), "{error}");
    }

    #[test]
    fn argument_types_are_checked_by_position() {
        let clamp = standard().lookup("clamp").expect("clamp");
        let error = clamp
            .check_arguments(
                "clamp",
                &[ValueType::InstantVector, ValueType::String, ValueType::Scalar],
            )
            .unwrap_err();
        assert!(error.to_string().contains("argument 2"), "{error}");
        assert!(error.to_string().contains("scalar"), "{error}");
    }

    #[test]
    fn the_name_dropping_rule_has_both_ends_pinned() {
        // `sum_over_time` transforms the value, so the name goes; `last_over_time`
        // returns the sample as it was, so the name stays. Both are corpus-proven, and
        // getting either backwards changes what `sum by (__name__)` groups on.
        assert!(standard().lookup("rate").expect("rate").drops_metric_name);
        assert!(standard().lookup("sum_over_time").expect("sum_over_time").drops_metric_name);
        assert!(!standard().lookup("last_over_time").expect("last_over_time").drops_metric_name);
        assert!(!standard().lookup("sort").expect("sort").drops_metric_name);
        assert!(!standard().lookup("label_replace").expect("label_replace").drops_metric_name);
        assert!(!standard().lookup("info").expect("info").drops_metric_name);
    }

    #[test]
    fn histogram_support_is_recorded_where_the_corpus_shows_it() {
        let rate = standard().lookup("rate").expect("rate");
        assert_eq!(rate.samples, SampleSupport::FloatAndHistogram);
        let abs = standard().lookup("abs").expect("abs");
        assert_eq!(abs.samples, SampleSupport::FloatOnly);
    }

    #[test]
    fn the_experimental_flag_comes_from_upstream() {
        assert!(standard().lookup("mad_over_time").expect("mad_over_time").experimental);
        assert!(!standard().lookup("rate").expect("rate").experimental);
    }
}
