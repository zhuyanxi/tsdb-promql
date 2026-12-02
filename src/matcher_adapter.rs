//! Translating a PromQL selector into the matcher list `tsdb-blockset` takes.
//!
//! This is a pure syntax-to-syntax mapping: no series is read, no label value is
//! compared here. Two things do need thought, though.
//!
//! ## The metric name is a matcher
//!
//! PromQL keeps the metric name in `VectorSelector::metric` while the remaining
//! label constraints live in `label_matchers`. At the storage layer there is no
//! such distinction — `__name__` is an ordinary label — so the name is turned
//! into `__name__="<metric>"` and prepended. Keeping it separate would make the
//! index scan miss the most selective matcher it has.
//!
//! `{__name__="up"}` and `up` therefore produce the same matcher list, which the
//! tests pin down.
//!
//! ## "Matches the empty string" decides validity
//!
//! Prometheus refuses a selector in which *every* matcher matches the empty
//! string (`{job=""}`), because such a selector is almost always a typo and it
//! can only be answered by scanning all series. The rule depends on the matcher
//! kind, not on the value: `job!=""` does **not** match the empty string, so it
//! is a valid selector on its own.
//!
//! ## Regex anchoring
//!
//! `=~` and `!~` are fully anchored in both Prometheus and `tsdb-reader`, so the
//! expression is forwarded verbatim. Re-anchoring it here (the classic
//! `^(?:...)$` wrapper) would break expressions that already contain `^`/`$`
//! and is unnecessary. The regex *dialect* is a real difference — Prometheus
//! uses RE2, `tsdb-reader` uses the `regex` crate — and is recorded as a known
//! gap in `docs/compatibility.md`.

use promql_rs::ast::{LabelMatcher as PromMatcher, MatchOp, VectorSelector};
use tsdb_blockset::{LabelMatcher, MatchType};

use crate::error::{Error, Result};

/// The matcher list a selector compiles to, ready for
/// [`tsdb_blockset::SelectRequest`].
///
/// An empty list means "every series", which is what `{__name__=~".+"}` also
/// means once the regex has been evaluated; the list is kept empty instead of
/// being replaced by the all-series key so that
/// [`tsdb_blockset::SelectRequest::all_series`] semantics apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectorMatchers {
    /// The matchers, metric name first when the selector named one.
    pub matchers: Vec<LabelMatcher>,
}

impl SelectorMatchers {
    /// Wraps a matcher list, rejecting the selectors Prometheus rejects.
    pub fn new(matchers: Vec<LabelMatcher>) -> Result<Self> {
        let selector = Self { matchers };
        selector.validate()?;
        Ok(selector)
    }

    /// True when no matcher constrains anything, i.e. every series is selected.
    pub fn is_all_series(&self) -> bool {
        self.matchers.is_empty()
    }

    /// Applies Prometheus' "at least one matcher must not match the empty
    /// string" rule.
    ///
    /// A metric name always satisfies it, because a metric name is never empty.
    pub fn validate(&self) -> Result<()> {
        if self.matchers.is_empty() {
            return Ok(());
        }
        let mut any_restrictive = false;
        for matcher in &self.matchers {
            if !matches_empty(matcher)? {
                any_restrictive = true;
                break;
            }
        }
        if !any_restrictive {
            return Err(Error::InvalidQuery(
                "vector selector must contain at least one non-empty matcher".into(),
            ));
        }
        Ok(())
    }
}

/// Compiles the matchers of a vector selector.
///
/// The selector's `offset` and `at` are *not* handled here: they change which
/// time range is read, not which series match, so they belong to
/// [`crate::hints`].
pub fn matchers_from_selector(selector: &VectorSelector) -> Result<SelectorMatchers> {
    let mut matchers = Vec::with_capacity(selector.label_matchers.len() + 1);
    if !selector.metric.is_empty() {
        matchers.push(LabelMatcher::equal("__name__", selector.metric.clone()));
    }
    for matcher in &selector.label_matchers {
        matchers.push(convert_matcher(matcher)?);
    }
    SelectorMatchers::new(matchers)
}

/// Converts one PromQL matcher into the storage-level matcher.
pub fn convert_matcher(matcher: &PromMatcher) -> Result<LabelMatcher> {
    let match_type = match matcher.op {
        MatchOp::Equal => MatchType::Equal,
        MatchOp::NotEqual => MatchType::NotEqual,
        MatchOp::Regex => MatchType::Regex,
        MatchOp::NNotRegex => MatchType::NotRegex,
    };
    Ok(LabelMatcher::new(
        matcher.name.clone(),
        match_type,
        matcher.value.clone(),
    ))
}

/// True when this matcher also matches a *missing* label, which Prometheus
/// treats as the empty string.
///
/// Used both for the selector validity rule and by the evaluator, which has to
/// decide whether a merged series with a dropped label still matches.
pub fn matches_empty(matcher: &LabelMatcher) -> Result<bool> {
    matcher
        .matches("")
        .map_err(|error| Error::InvalidQuery(format!("matcher {matcher}: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use promql_rs::parser;

    fn selector(expression: &str) -> VectorSelector {
        match parser::parse(expression).expect("parses") {
            promql_rs::ast::Expr::VectorSelector(selector) => selector,
            other => panic!("expected a vector selector, got {other:?}"),
        }
    }

    #[test]
    fn the_metric_name_becomes_a_name_matcher() {
        let matchers = matchers_from_selector(&selector("http_requests_total")).unwrap();
        assert_eq!(
            matchers.matchers,
            vec![LabelMatcher::equal("__name__", "http_requests_total")]
        );
    }

    #[test]
    fn an_explicit_name_matcher_and_a_bare_name_agree() {
        let bare = matchers_from_selector(&selector("up")).unwrap();
        let explicit = matchers_from_selector(&selector(r#"{__name__="up"}"#)).unwrap();
        assert_eq!(bare, explicit);
    }

    #[test]
    fn all_four_operators_map_one_to_one() {
        let matchers = matchers_from_selector(&selector(
            r#"up{job="api", instance!="a", env=~"prod|stage", pod!~"x-.*"}"#,
        ))
        .unwrap();
        let by_name = |name: &str| {
            matchers
                .matchers
                .iter()
                .find(|m| m.name == name)
                .unwrap_or_else(|| panic!("{name} missing"))
                .clone()
        };
        assert_eq!(by_name("job").match_type, MatchType::Equal);
        assert_eq!(by_name("instance").match_type, MatchType::NotEqual);
        assert_eq!(by_name("env").match_type, MatchType::Regex);
        assert_eq!(by_name("pod").match_type, MatchType::NotRegex);
        // The regex is forwarded unanchored and unwrapped.
        assert_eq!(by_name("env").value, "prod|stage");
    }

    #[test]
    fn the_name_matcher_comes_first() {
        let matchers = matchers_from_selector(&selector(r#"up{job="api"}"#)).unwrap();
        assert_eq!(matchers.matchers[0].name, "__name__");
        assert_eq!(matchers.matchers[1].name, "job");
    }

    #[test]
    fn a_selector_that_only_matches_the_empty_string_is_rejected() {
        // Prometheus rejects these: they can only be answered by a full scan.
        for expression in [r#"{job=""}"#, r#"{job=~".*"}"#, r#"{job!~".+"}"#] {
            let error = matchers_from_selector(&selector(expression)).unwrap_err();
            assert!(
                matches!(error, Error::InvalidQuery(_)),
                "{expression}: {error}"
            );
        }
    }

    #[test]
    fn one_non_empty_matcher_makes_the_selector_valid() {
        // job!="" does not match a missing label...
        assert!(matchers_from_selector(&selector(r#"{job!=""}"#)).is_ok());
        // ...and neither does a metric name, which is never empty.
        assert!(matchers_from_selector(&selector(r#"up{job=~".*"}"#)).is_ok());
    }

    #[test]
    fn a_missing_label_is_the_empty_string_for_every_operator() {
        let cases = [
            (r#"{job=""}"#, true),
            (r#"{job!=""}"#, false),
            (r#"{job=~".*"}"#, true),
            (r#"{job=~".+"}"#, false),
            (r#"{job!~".*"}"#, false),
            (r#"{job!~".+"}"#, true),
        ];
        for (expression, expected) in cases {
            let selector = selector(expression);
            let matcher = convert_matcher(&selector.label_matchers[0]).unwrap();
            assert_eq!(
                matches_empty(&matcher).unwrap(),
                expected,
                "{expression} on a missing label"
            );
        }
    }

    #[test]
    fn an_invalid_regex_is_reported_as_an_invalid_query() {
        let selector = selector(r#"{job=~"a["}"#);
        let matcher = convert_matcher(&selector.label_matchers[0]).unwrap();
        let error = matches_empty(&matcher).unwrap_err();
        assert!(matches!(error, Error::InvalidQuery(_)), "{error}");
    }
}
