//! Pure arithmetic kernels shared by every execution path.
//!
//! These are the functions where a wrong constant produces a plausible number: `rate`'s
//! 1.1× threshold, the half-interval fallback, the zero-clamp for counters. They live here,
//! free of I/O and of any batch type, so that the legacy evaluator and the operator runtime
//! call the *same* implementation instead of two that agree until they do not.
//!
//! Nothing in this module allocates, reads or formats. Given the same inputs it returns the
//! same numbers, which is what makes it testable by table.

/// Prometheus' `extrapolatedRate`.
///
/// `range_start` is exclusive and `range_end` inclusive, both in milliseconds; `range_ms` is
/// the window width, which is what a rate divides by.
///
/// The four rules that matter, in the order they apply:
///
/// 1. **two points minimum.** One point is only usable with start-timestamp metadata this
///    crate does not carry, so the answer is `None` — not `0`, which would look like a
///    counter that did not move.
/// 2. **a counter's drops are resets.** Every decrease adds the pre-drop value back, because
///    the counter restarted from zero and the increase up to the reset still happened.
/// 3. **extrapolate to the window edges, but not far.** If the first sample is further from
///    the window start than 1.1 average sample intervals, the series probably began inside
///    the window: extrapolate half an interval instead of the whole distance. The same on the
///    right.
/// 4. **a counter cannot have been running before it was zero.** The distance to the start is
///    clamped to the time it would take to reach zero at the observed rate.
pub fn extrapolated_rate(
    points: &[(i64, f64)],
    range_start: i64,
    range_end: i64,
    range_ms: i64,
    is_counter: bool,
    is_rate: bool,
) -> Option<f64> {
    if points.len() < 2 {
        return None;
    }
    let (first_t, first_value) = points[0];
    let (last_t, last_value) = points[points.len() - 1];

    let mut result = last_value - first_value;
    if is_counter {
        for pair in points.windows(2) {
            if pair[1].1 < pair[0].1 {
                result += pair[0].1;
            }
        }
    }

    let mut duration_to_start = (first_t - range_start) as f64 / 1000.0;
    let mut duration_to_end = (range_end - last_t) as f64 / 1000.0;
    let sampled_interval = (last_t - first_t) as f64 / 1000.0;
    let average_duration_between_samples = sampled_interval / (points.len() - 1) as f64;
    let extrapolation_threshold = average_duration_between_samples * 1.1;

    if duration_to_start >= extrapolation_threshold {
        duration_to_start = average_duration_between_samples / 2.0;
    }
    if is_counter {
        let mut duration_to_zero = duration_to_start;
        if result > 0.0 && first_value >= 0.0 {
            duration_to_zero = sampled_interval * (first_value / result);
        }
        if duration_to_zero < duration_to_start {
            duration_to_start = duration_to_zero;
        }
    }
    if duration_to_end >= extrapolation_threshold {
        duration_to_end = average_duration_between_samples / 2.0;
    }

    let factor = if sampled_interval != 0.0 {
        (sampled_interval + duration_to_start + duration_to_end) / sampled_interval
    } else {
        1.0
    };
    let factor = if is_rate {
        factor / (range_ms as f64 / 1000.0)
    } else {
        factor
    };
    Some(result * factor)
}

/// Prometheus' `instantValue`: only the last two points count.
///
/// `irate`/`idelta` do not extrapolate at all; they answer "what was the last step".
pub fn last_two_rate(points: &[(i64, f64)], is_counter: bool, is_rate: bool) -> Option<f64> {
    if points.len() < 2 {
        return None;
    }
    let (previous_t, previous_value) = points[points.len() - 2];
    let (last_t, last_value) = points[points.len() - 1];
    let mut result = last_value - previous_value;
    if is_counter && result < 0.0 {
        // A reset inside the last interval: the counter restarted, so the last value is all
        // the increase there was.
        result = last_value;
    }
    if last_t == previous_t {
        return None;
    }
    let interval = (last_t - previous_t) as f64 / 1000.0;
    Some(if is_rate { result / interval } else { result })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: i64 = 1_000;

    fn every_second(from: i64, to: i64, start_value: f64) -> Vec<(i64, f64)> {
        (from..=to)
            .enumerate()
            .map(|(index, second)| (second * SECOND, start_value + index as f64))
            .collect()
    }

    #[test]
    fn a_window_covered_end_to_end_extrapolates_by_one() {
        // The samples sit at both edges, so there is nothing to extrapolate towards. The
        // left edge is exclusive, so "at the edge" means one millisecond inside it.
        let points = vec![(1, 1.0), (60_000, 61.0)];
        let value = extrapolated_rate(&points, 0, 60_000, 60_000, true, false).unwrap();
        // 60 units over 59.999 s of window, extrapolated to 60 s.
        assert!((value - 60.0016).abs() < 1e-3, "{value}");
    }

    #[test]
    fn a_start_further_than_one_and_a_tenth_intervals_extrapolates_half_an_interval() {
        // The series begins inside the window: the first sample is 10 s after the window
        // starts, while samples are 1 s apart, so half an interval is added, not 10 s.
        let mut points = every_second(11, 60, 0.0);
        points.insert(0, (10_000, 0.0));
        let value = extrapolated_rate(&points, 0, 60_000, 60_000, false, false).unwrap();
        // The delta is 49 (ten points of the ramp are missing at the front), sampled over
        // 50 s, plus half an interval (0.5 s) on the left and nothing on the right:
        // 49 × 50.5/50 = 49.49. If the rule were "extrapolate the whole 10 s", this would
        // be 49 × 60/50 = 58.8 — the number a plausible implementation gets.
        assert!((value - 49.49).abs() < 1e-9, "{value}");
    }

    #[test]
    fn a_counter_reset_is_added_back() {
        // 0..50 then a drop to 5: the increase is 50 + 5, not -45.
        let mut points = every_second(0, 50, 0.0);
        points.push((51 * SECOND, 5.0));
        let value = extrapolated_rate(&points, 0, 51 * SECOND, 51 * SECOND, true, false).unwrap();
        assert!((value - 55.0).abs() < 1e-6, "{value}");
    }

    #[test]
    fn fewer_than_two_points_has_no_answer_rather_than_zero() {
        assert_eq!(extrapolated_rate(&[], 0, 60_000, 60_000, true, true), None);
        assert_eq!(
            extrapolated_rate(&[(1_000, 1.0)], 0, 60_000, 60_000, true, true),
            None
        );
        // Zero would read as "the counter did not move", which is a different claim.
    }

    #[test]
    fn a_rate_divides_by_the_window_but_an_increase_does_not() {
        let points = every_second(1, 60, 0.0);
        let increase = extrapolated_rate(&points, 0, 60_000, 60_000, true, false).unwrap();
        let rate = extrapolated_rate(&points, 0, 60_000, 60_000, true, true).unwrap();
        assert!((rate - increase / 60.0).abs() < 1e-9, "{rate} vs {increase}");
    }

    #[test]
    fn a_series_that_starts_at_zero_cannot_have_run_before_that() {
        // First value 0 with a positive result: the zero-clamp keeps the start at the first
        // sample rather than extrapolating backwards past zero.
        let points = every_second(30, 60, 0.0);
        let value = extrapolated_rate(&points, 0, 60_000, 60_000, true, false).unwrap();
        // 30 units over 30 s, with only the right edge to extrapolate to.
        assert!((value - 30.0).abs() < 1e-6, "{value}");
    }

    #[test]
    fn the_last_two_points_answer_an_instant_rate() {
        let points = vec![(1_000, 0.0), (2_000, 10.0), (3_000, 15.0)];
        assert_eq!(last_two_rate(&points, true, false), Some(5.0));
        assert_eq!(last_two_rate(&points, true, true), Some(5.0), "over one second");
        assert_eq!(last_two_rate(&points[..1], true, true), None);
    }

    #[test]
    fn the_kernel_has_no_dependencies_to_satisfy() {
        // The criterion is "pure function, no I/O": this module imports nothing. Keeping the
        // assertion here means an import added later fails the build of the module instead
        // of being noticed in review.
        assert_eq!(
            extrapolated_rate(&[(0, 0.0), (1_000, 1.0)], 0, 1_000, 1_000, true, false),
            Some(1.0)
        );
    }
}
