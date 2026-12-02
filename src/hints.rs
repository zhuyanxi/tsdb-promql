//! Turning the time part of a PromQL query into a physical read range.
//!
//! `tsdb-blockset` deliberately knows nothing about PromQL: it takes a
//! *physical* [`TimeRange`] and never widens it. This module is the only place
//! that computes such a range, and it is therefore the place where the time
//! semantics of a selector are stated exactly once.
//!
//! # The three windows
//!
//! | Expression | Samples Prometheus uses at evaluation time `t` |
//! |---|---|
//! | `m` (instant) | the last sample in `(t-offset-lookback, t-offset]` |
//! | `m[5m]` (range) | every sample in `(t-offset-5m, t-offset]` |
//! | `m offset 1h` | the same windows shifted back by `1h` |
//!
//! Both windows are **half-open on the left and closed on the right**. That is
//! not a detail: Prometheus' `matrixIterSlice` drops samples with
//! `t <= mint` and keeps one at exactly `maxt`, so a sample sitting on the left
//! edge of `[5m]` is *not* part of the window. Getting this wrong inflates
//! `rate()` by counting one extra sample at every step.
//!
//! # From closed windows to a half-open range
//!
//! [`TimeRange`] is `[min, max)`. The union of the windows of every evaluation
//! timestamp in `[start, end]` is `(start - offset - window, end - offset]`,
//! which as a half-open range is:
//!
//! ```text
//! min = start - offset - window + 1
//! max = end   - offset + 1
//! ```
//!
//! The `+1`/`-1` pair is exact for millisecond timestamps, so no sample that
//! belongs to a window is missing and none outside every window is read. The
//! arithmetic saturates instead of wrapping; a timestamp at `i64::MIN` or
//! `i64::MAX` is not reachable from a real query (it is ~292 million years).

use tsdb_blockset::TimeRange;

/// Prometheus' default lookback delta: 5 minutes.
pub const DEFAULT_LOOKBACK_MS: i64 = 5 * 60 * 1000;

/// What the selector looks like, which decides the width of the read window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SelectKind {
    /// `metric` / `metric offset 1h`: only the newest sample is needed.
    Instant,
    /// `metric[5m]`: every sample in the range is needed.
    Range {
        /// Width of the range selector in milliseconds.
        window_ms: i64,
    },
}

/// The time hints of one selector.
///
/// `end_ms` is the last evaluation timestamp of the enclosing query, not the
/// end of the read window: the window is derived from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SelectHints {
    /// First evaluation timestamp, milliseconds since the epoch.
    pub start_ms: i64,
    /// Last evaluation timestamp, milliseconds since the epoch.
    pub end_ms: i64,
    /// Lookback delta for instant selectors, milliseconds.
    pub lookback_ms: i64,
    /// `offset` in milliseconds, subtracted from both ends.
    pub offset_ms: i64,
    /// Instant or range selector.
    pub kind: SelectKind,
}

impl SelectHints {
    /// Hints for an instant selector over the evaluation range `[start, end]`.
    pub fn instant(start_ms: i64, end_ms: i64) -> Self {
        Self {
            start_ms,
            end_ms,
            lookback_ms: DEFAULT_LOOKBACK_MS,
            offset_ms: 0,
            kind: SelectKind::Instant,
        }
    }

    /// Hints for a range selector with a `window_ms` wide range.
    pub fn range(start_ms: i64, end_ms: i64, window_ms: i64) -> Self {
        Self {
            start_ms,
            end_ms,
            lookback_ms: DEFAULT_LOOKBACK_MS,
            offset_ms: 0,
            kind: SelectKind::Range { window_ms },
        }
    }

    /// Sets the lookback delta.
    pub fn with_lookback(mut self, lookback_ms: i64) -> Self {
        self.lookback_ms = lookback_ms;
        self
    }

    /// Sets the `offset` modifier.
    pub fn with_offset(mut self, offset_ms: i64) -> Self {
        self.offset_ms = offset_ms;
        self
    }

    /// Width of the window one evaluation reads, in milliseconds.
    pub fn window_ms(&self) -> i64 {
        match self.kind {
            SelectKind::Instant => self.lookback_ms,
            SelectKind::Range { window_ms } => window_ms,
        }
    }

    /// The half-open physical range that covers every window in `[start, end]`.
    ///
    /// Returns an empty range when the query selects nothing, for example when
    /// `start` is after `end`; `tsdb-blockset` then returns no block without
    /// opening any.
    pub fn physical_range(&self) -> TimeRange {
        if self.start_ms > self.end_ms || self.window_ms() < 0 || self.offset_ms < 0 {
            return TimeRange::new(0, 0);
        }
        // min = start - offset - window + 1, max = end - offset + 1.
        let lower = self
            .start_ms
            .saturating_sub(self.offset_ms)
            .saturating_sub(self.window_ms());
        // Only add the "+1" when the subtraction did not saturate: at the floor
        // of the timestamp domain the window is already clipped, and adding one
        // would turn a one-millisecond range into an empty one.
        let min = if lower == i64::MIN {
            i64::MIN
        } else {
            lower.saturating_add(1)
        };
        let max = self
            .end_ms
            .saturating_sub(self.offset_ms)
            .saturating_add(1);
        if max <= min {
            return TimeRange::new(0, 0);
        }
        TimeRange::new(min, max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_instant_selector_reads_one_lookback_window() {
        let hints = SelectHints::instant(1_000_000, 1_000_000);
        // (1000000-300000, 1000000] -> [700001, 1000001)
        assert_eq!(hints.physical_range(), TimeRange::new(700_001, 1_000_001));
    }

    #[test]
    fn a_range_selector_reads_its_window_and_ignores_lookback() {
        let hints = SelectHints::range(1_000_000, 1_000_000, 300_000).with_lookback(60_000);
        assert_eq!(hints.physical_range(), TimeRange::new(700_001, 1_000_001));
        assert_eq!(hints.window_ms(), 300_000);
    }

    #[test]
    fn the_offset_shifts_the_whole_window() {
        let hints = SelectHints::range(2_000_000, 2_000_000, 300_000).with_offset(3_600_000);
        // (2000000-3600000-300000, 2000000-3600000]
        assert_eq!(
            hints.physical_range(),
            TimeRange::new(2_000_000 - 3_600_000 - 300_000 + 1, 2_000_000 - 3_600_000 + 1)
        );
    }

    #[test]
    fn a_multi_step_query_covers_every_step() {
        let hints = SelectHints::range(1_000_000, 1_600_000, 300_000);
        let range = hints.physical_range();
        // The first step's window starts the range, the last step's end closes it.
        assert_eq!(range.min_time, 700_001);
        assert_eq!(range.max_time, 1_600_001);
    }

    #[test]
    fn the_left_edge_of_a_window_is_excluded() {
        let hints = SelectHints::range(0, 0, 60_000);
        let range = hints.physical_range();
        // A sample at exactly -60000 is *not* read, one at -59999 is.
        assert!(!range.contains(-60_000));
        assert!(range.contains(-59_999));
        assert!(range.contains(0));
    }

    #[test]
    fn the_right_edge_of_a_window_is_included() {
        let hints = SelectHints::instant(0, 0).with_lookback(60_000);
        let range = hints.physical_range();
        // A sample at exactly 0 is part of the window.
        assert!(range.contains(0));
        assert!(!range.contains(1));
    }

    #[test]
    fn inverted_or_negative_hints_select_nothing() {
        assert!(SelectHints::instant(10, 5).physical_range().is_empty());
        assert!(SelectHints::range(0, 0, -1).physical_range().is_empty());
        assert!(SelectHints::instant(0, 0).with_offset(-1)
            .physical_range()
            .is_empty());
    }

    #[test]
    fn extremes_saturate_instead_of_wrapping() {
        // The window reaches below i64::MIN, so only the timestamp at the floor
        // itself is inside it.
        let hints = SelectHints::instant(i64::MIN, i64::MIN);
        let range = hints.physical_range();
        assert_eq!(range.min_time, i64::MIN);
        assert_eq!(range.max_time, i64::MIN + 1);
        assert!(!range.is_empty());
        assert!(range.contains(i64::MIN));

        let hints = SelectHints::instant(i64::MAX, i64::MAX);
        let range = hints.physical_range();
        assert_eq!(range.max_time, i64::MAX);
    }
}
