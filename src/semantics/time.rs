//! Time semantics: the one place windows, lookback, `offset` and `@` are expressed.
//!
//! Prometheus' rules are short and easy to get subtly wrong, which is why they live in
//! one module with their own boundary tests:
//!
//! | Expression | Samples used at reference time `t` |
//! |---|---|
//! | `m` | the newest sample in `(t - lookback, t]` |
//! | `m[5m]` | every sample in `(t - 5m, t]` |
//! | `m offset 1h` | the same, with `t` replaced by `t - 1h` |
//! | `m @ 100` | the same, with `t` replaced by 100 s |
//!
//! Both windows are **open on the left and closed on the right**. That is not a detail:
//! a sample exactly one lookback old is invisible, and a sample exactly one range old is
//! not in the window. Getting it wrong inflates `rate()` by one sample at every step,
//! which looks like a rounding difference until it does not.
//!
//! # From windows to a read range
//!
//! Storage takes a half-open `[mint, maxt)`. The union of the windows of every reference
//! time in `[first, last]` is `(first - window, last]`, which as half-open is:
//!
//! ```text
//! mint = first - window + 1
//! maxt = last  + 1
//! ```
//!
//! One interval covers the whole grid, so eleven steps read one contiguous span rather
//! than eleven overlapping ones. The `+1`/`-1` pair is exact for millisecond timestamps:
//! no sample in any window is missing, and none outside every window is read.
//!
//! # Where `@` and `offset` differ
//!
//! `@` replaces the reference time; `offset` shifts it. They compose in that order, so
//! `m @ 100 offset 5m` reads at `95` — not at `100`, and not at `105`.

use crate::error::{Error, Result};
use crate::semantics::QueryParams;
use crate::syntax::expr::At;

/// How wide a selector's window is, and why.
///
/// The distinction is not cosmetic: an instant lookup keeps the newest sample inside the
/// lookback, while a range selector keeps *every* sample inside its range. A planner that
/// conflates them reads the wrong amount of data and returns a plausible answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Window {
    /// A bare selector: `(t - lookback, t]`.
    Instant {
        /// The query's lookback delta.
        lookback_ms: i64,
    },
    /// `x[5m]`: `(t - range, t]`.
    Range {
        /// The width of the range selector.
        range_ms: i64,
    },
}

impl Window {
    /// The width in milliseconds.
    pub const fn width_ms(&self) -> i64 {
        match self {
            Window::Instant { lookback_ms } => *lookback_ms,
            Window::Range { range_ms } => *range_ms,
        }
    }

    /// True for a range selector.
    pub const fn is_range(&self) -> bool {
        matches!(self, Window::Range { .. })
    }
}

/// A half-open read range `[mint, maxt)` in milliseconds.
///
/// A named type rather than a tuple because the left edge is open: a caller who reads
/// `(mint, maxt)` as inclusive gets the boundary wrong, and the compiler cannot stop them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhysicalRange {
    /// First millisecond to read, inclusive.
    pub mint: i64,
    /// Last millisecond to read, exclusive.
    pub maxt: i64,
}

impl PhysicalRange {
    /// True when the range covers no millisecond at all.
    pub const fn is_empty(&self) -> bool {
        self.mint >= self.maxt
    }

    /// How many milliseconds the range covers.
    pub const fn width_ms(&self) -> i64 {
        self.maxt.saturating_sub(self.mint)
    }
}

/// The reference times a selector is evaluated at, before `offset` is applied.
///
/// `@` collapses the grid to a single moment; without it the query's own steps are used.
fn reference_times(params: QueryParams, at: Option<At>) -> Result<(i64, i64)> {
    let (first, last) = match at {
        Some(At::Absolute(milliseconds)) => (milliseconds, milliseconds),
        Some(At::Start) => (params.start_ms, params.start_ms),
        Some(At::End) => (params.end_ms, params.end_ms),
        None => (params.start_ms, params.end_ms),
    };
    if last < first {
        return Err(Error::Semantic(format!(
            "the evaluation grid ends before it starts ({first}ms..{last}ms)"
        )));
    }
    Ok((first, last))
}

/// The read range of one selector.
///
/// `window_ms` is the lookback for an instant selector and the range for a range
/// selector; `at` is the selector's `@`, if it has one.
///
/// # Errors
///
/// [`Error::Semantic`] when the window is not positive, the grid is inverted, or the
/// arithmetic leaves the range an `i64` millisecond can hold.
pub fn selector_range(
    params: QueryParams,
    offset_ms: i64,
    at: Option<At>,
    window_ms: i64,
) -> Result<PhysicalRange> {
    windowed_range(params, offset_ms, at, window_ms, 0)
}

/// The read range of a selector that sits inside `widen_ms` of enclosing subqueries.
///
/// A subquery evaluates its inner expression over its own grid, so every level above a
/// selector adds that subquery's range to the left bound. The general form is
///
/// ```text
/// mint = first - window - widen + 1
/// maxt = last  + 1
/// ```
///
/// and both [`selector_range`] (`widen = 0`) and [`subquery_range`]
/// (`window = lookback, widen = range`) are special cases of it.
///
/// # Errors
///
/// As [`selector_range`].
pub fn windowed_range(
    params: QueryParams,
    offset_ms: i64,
    at: Option<At>,
    window_ms: i64,
    widen_ms: i64,
) -> Result<PhysicalRange> {
    if window_ms <= 0 {
        return Err(Error::Semantic(format!(
            "a read window must be positive, found {window_ms}ms"
        )));
    }
    if widen_ms < 0 {
        return Err(Error::Semantic(format!(
            "an enclosing range cannot be negative, found {widen_ms}ms"
        )));
    }
    let (first, last) = reference_times(params, at)?;
    // `@` sets the reference, `offset` shifts it: the order matters.
    let first = shifted(first, offset_ms)?;
    let last = shifted(last, offset_ms)?;
    Ok(PhysicalRange {
        mint: first
            .checked_sub(window_ms)
            .and_then(|start| start.checked_sub(widen_ms))
            .and_then(|start| start.checked_add(1))
            .ok_or_else(|| too_far(first, window_ms.saturating_add(widen_ms)))?,
        maxt: last.checked_add(1).ok_or_else(|| too_far(last, window_ms))?,
    })
}

/// The read range of a subquery's inner expression.
///
/// A subquery evaluates its inner expression over its own grid — `[t - range, t]` in
/// steps — and each of those inner evaluations reads its own lookback window. So the
/// outer bound is widened by the range *and* the lookback, while the right bound stays
/// where the last outer evaluation is.
///
/// # Errors
///
/// As [`selector_range`], plus an inverted or non-positive subquery range.
pub fn subquery_range(
    params: QueryParams,
    offset_ms: i64,
    at: Option<At>,
    range_ms: i64,
    lookback_ms: i64,
) -> Result<PhysicalRange> {
    if range_ms <= 0 {
        return Err(Error::Semantic(format!(
            "a subquery range must be positive, found {range_ms}ms"
        )));
    }
    windowed_range(params, offset_ms, at, lookback_ms, range_ms)
}

fn shifted(time: i64, offset_ms: i64) -> Result<i64> {
    time.checked_sub(offset_ms).ok_or_else(|| {
        Error::Semantic(format!(
            "the offset {offset_ms}ms moves the evaluation time {time}ms out of range"
        ))
    })
}

fn too_far(time: i64, window_ms: i64) -> Error {
    Error::Semantic(format!(
        "a {window_ms}ms window around {time}ms is not a representable time range"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantics::QueryParams;

    const LOOKBACK: i64 = 300_000;
    const MINUTE: i64 = 60_000;

    fn instant(at_ms: i64) -> QueryParams {
        QueryParams::instant(at_ms, LOOKBACK)
    }

    #[test]
    fn an_instant_window_is_open_on_the_left() {
        // `at 14m`, lookback 5m: the window is (9m, 14m], so 9m itself is excluded.
        let range = selector_range(instant(14 * MINUTE), 0, None, LOOKBACK).unwrap();
        assert_eq!(range.mint, 9 * MINUTE + 1, "the left edge is excluded");
        assert_eq!(range.maxt, 14 * MINUTE + 1, "the right edge is included");
        assert_eq!(range.width_ms(), LOOKBACK);
    }

    #[test]
    fn a_grid_reads_one_contiguous_span() {
        // Eleven steps over ten minutes: one interval, not eleven overlapping ones.
        let params = QueryParams::range(0, 10 * MINUTE, MINUTE, LOOKBACK);
        let range = selector_range(params, 0, None, LOOKBACK).unwrap();
        assert_eq!(range.mint, -LOOKBACK + 1);
        assert_eq!(range.maxt, 10 * MINUTE + 1);
        assert_eq!(range.width_ms(), 10 * MINUTE + LOOKBACK);
    }

    #[test]
    fn a_range_selector_uses_its_own_window() {
        let params = QueryParams::range(0, 10 * MINUTE, MINUTE, LOOKBACK);
        let range = selector_range(params, 0, None, 5 * MINUTE).unwrap();
        assert_eq!(range.mint, -5 * MINUTE + 1);
        assert_eq!(range.maxt, 10 * MINUTE + 1);
    }

    #[test]
    fn an_offset_shifts_the_reference_time() {
        let plain = selector_range(instant(14 * MINUTE), 0, None, LOOKBACK).unwrap();
        let offset = selector_range(instant(14 * MINUTE), 5 * MINUTE, None, LOOKBACK).unwrap();
        assert_eq!(offset.mint, plain.mint - 5 * MINUTE);
        assert_eq!(offset.maxt, plain.maxt - 5 * MINUTE);

        // A negative offset looks forward.
        let ahead = selector_range(instant(14 * MINUTE), -5 * MINUTE, None, LOOKBACK).unwrap();
        assert_eq!(ahead.mint, plain.mint + 5 * MINUTE);
    }

    #[test]
    fn an_at_pins_the_reference_and_ignores_the_grid() {
        // A range query evaluated with `@ 100` reads the window around 100 s once.
        let params = QueryParams::range(0, 10 * MINUTE, MINUTE, LOOKBACK);
        let range = selector_range(params, 0, Some(At::Absolute(100_000)), LOOKBACK).unwrap();
        assert_eq!(range.mint, 100_000 - LOOKBACK + 1);
        assert_eq!(range.maxt, 100_001);
        assert_eq!(range.width_ms(), LOOKBACK, "one window, not eleven");
    }

    #[test]
    fn at_and_offset_compose_in_that_order() {
        // `@ 100 offset 5s` reads at 95 s: `@` pins the time, `offset` shifts it back.
        // The corpus pins the direction: `metric @ 100 offset 50s` over a `0+1x1000`
        // series loaded every 10s is expected to be 5, the value at 50 s.
        let range =
            selector_range(instant(0), 5_000, Some(At::Absolute(100_000)), LOOKBACK).unwrap();
        assert_eq!(range.maxt, 95_000 + 1);
        assert_eq!(range.mint, 95_000 - LOOKBACK + 1);
    }

    #[test]
    fn start_and_end_are_the_query_bounds() {
        let params = QueryParams::range(1_000, 2_000, 100, LOOKBACK);
        let at_start = selector_range(params, 0, Some(At::Start), LOOKBACK).unwrap();
        assert_eq!(at_start.maxt, 1_001);
        let at_end = selector_range(params, 0, Some(At::End), LOOKBACK).unwrap();
        assert_eq!(at_end.maxt, 2_001);
    }

    #[test]
    fn a_subquery_widens_by_its_range_and_the_inner_lookback() {
        // `x[5m:1m]` at 10m: inner evaluations cover 5m..10m, each reading 5m back.
        let params = instant(10 * MINUTE);
        let range = subquery_range(params, 0, None, 5 * MINUTE, LOOKBACK).unwrap();
        assert_eq!(range.mint, 10 * MINUTE - 5 * MINUTE - LOOKBACK + 1);
        assert_eq!(range.maxt, 10 * MINUTE + 1);
    }

    #[test]
    fn a_zero_window_is_refused() {
        let error = selector_range(instant(0), 0, None, 0).unwrap_err();
        assert_eq!(error.category(), crate::error::Category::Semantic, "{error}");
        assert!(error.to_string().contains("must be positive"), "{error}");
    }

    #[test]
    fn a_time_beyond_the_representable_range_is_refused() {
        // `@` is parsed from seconds into milliseconds; a value that saturates is a
        // query nobody meant, and the arithmetic says so rather than wrapping.
        let error = selector_range(instant(0), 0, Some(At::Absolute(i64::MAX)), LOOKBACK)
            .unwrap_err();
        assert_eq!(error.category(), crate::error::Category::Semantic, "{error}");

        let error = selector_range(instant(i64::MIN + 10), 0, None, LOOKBACK).unwrap_err();
        assert!(error.to_string().contains("representable"), "{error}");
    }

    #[test]
    fn an_inverted_grid_is_refused() {
        let params = QueryParams::range(1_000, 500, 100, LOOKBACK);
        let error = selector_range(params, 0, None, LOOKBACK).unwrap_err();
        assert!(error.to_string().contains("ends before it starts"), "{error}");
    }

    #[test]
    fn twenty_thousand_selectors_stay_under_a_millisecond() {
        let params = QueryParams::range(0, 10 * MINUTE, MINUTE, LOOKBACK);
        let start = std::time::Instant::now();
        let mut total = 0i64;
        for index in 0..20_000 {
            let range =
                selector_range(params, index % 3_600_000, None, LOOKBACK).expect("a range");
            total += range.width_ms();
        }
        let elapsed = start.elapsed();
        // Each read covers the grid span plus one lookback, not just the lookback.
        assert_eq!(total, 20_000 * (10 * MINUTE + LOOKBACK));
        // The criterion is one millisecond for 20k selectors, which is a release
        // number: unoptimised builds are several times slower and CI runs them. The
        // strict bound applies where it means something, and the loose one still catches
        // a change that makes the arithmetic pathological.
        if cfg!(debug_assertions) {
            assert!(
                elapsed < std::time::Duration::from_millis(100),
                "20k selectors took {elapsed:?} in a debug build"
            );
        } else {
            assert!(
                elapsed < std::time::Duration::from_millis(1),
                "20k selectors took {elapsed:?}, budget is 1ms"
            );
        }
    }
}
