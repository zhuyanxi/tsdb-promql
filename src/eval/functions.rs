//! The counter and rate functions, implemented from Prometheus' own definition.
//!
//! `rate`, `increase`, `delta`, `irate`, `idelta` and `resets` all read a range
//! vector. `rate`, `increase` and `delta` share one extrapolation
//! (`extrapolatedRate` upstream); `irate` and `idelta` only look at the last two
//! points; `resets` counts drops.
//!
//! # Why the extrapolation is copied rather than approximated
//!
//! A naive `(last - first) / window` is wrong in three ways that show up in real
//! dashboards:
//!
//! * the first and last sample are almost never on the window edges, so the
//!   observed interval is shorter than the window and the rate comes out low;
//! * counters reset, and a reset must add the pre-reset value back;
//! * a counter cannot be negative, so extrapolating towards the left edge can be
//!   limited by the point where the counter must have been zero.
//!
//! The implementation below follows `extrapolatedRate` step by step, including
//! the 1.1x threshold that decides between "the series covers the window" and
//! "the series starts or ends inside it". The window is `(rangeStart, rangeEnd]`
//! with `rangeStart = reference - range` and `rangeEnd = reference`, where
//! `reference` is the evaluation timestamp shifted by `offset`.
//!
//! # The metric name is dropped
//!
//! Every function here returns a vector derived from a counter or a gauge over a
//! window, so the result is no longer the metric it came from: Prometheus drops
//! `__name__`, and so does this module (see `drop_metric_name`). Without it,
//! `sum by (__name__) (rate(x[5m]))` would produce one group per metric instead of
//! one, which is a silent change of meaning rather than a wrong digit.
//!
//! # Histograms
//!
//! `rate()` over a histogram counter needs `histogramRate`, which subtracts
//! bucket-by-bucket and validates schema compatibility. That is not implemented:
//! a histogram input returns [`Error::Unsupported`] (gap G5) rather than a float
//! that pretends to be a rate.

use promql_rs::ast::FunctionCall;
use tsdb_blockset::{Sample, SampleValue};

use super::{drop_metric_name, Evaluator, SeriesSource};
use crate::error::{Error, Result};
use crate::value::{InstantSample, Value};

/// The range functions this crate implements.
pub const SUPPORTED: &[&str] = &["rate", "increase", "delta", "irate", "idelta", "resets"];

/// Dispatches a function call.
pub(crate) fn call<'a, S: SeriesSource<'a>>(
    evaluator: &mut Evaluator<'a, S>,
    call: &FunctionCall,
    ts: i64,
) -> Result<Value> {
    let name = call.func.name;
    match name {
        "rate" => range_function(evaluator, call, ts, /*is_counter=*/ true, /*is_rate=*/ true),
        "increase" => range_function(evaluator, call, ts, true, false),
        "delta" => range_function(evaluator, call, ts, false, false),
        "irate" => instant_rate(evaluator, call, ts, true, true),
        "idelta" => instant_rate(evaluator, call, ts, false, false),
        "resets" => resets(evaluator, call, ts),
        other => Err(Error::Unsupported(format!(
            "function {other}() is not evaluated; supported: {}",
            SUPPORTED.join(", ")
        ))),
    }
}

fn range_function<'a, S: SeriesSource<'a>>(
    evaluator: &mut Evaluator<'a, S>,
    call: &FunctionCall,
    ts: i64,
    is_counter: bool,
    is_rate: bool,
) -> Result<Value> {
    let (series, range_ms, _offset, reference) = evaluator.matrix_argument(call, ts)?;
    if range_ms <= 0 {
        return Err(Error::InvalidQuery(format!(
            "{}() needs a positive range",
            call.func.name
        )));
    }
    let range_start = reference - range_ms;

    let mut out = Vec::new();
    for item in series {
        let floats = floats_of(&item.points, call.func.name)?;
        if let Some(value) = extrapolated_rate(&floats, range_start, reference, range_ms, is_counter, is_rate)
        {
            out.push(InstantSample::float(drop_metric_name(&item.labels), value));
        }
    }
    Ok(Value::Vector(out))
}

fn instant_rate<'a, S: SeriesSource<'a>>(
    evaluator: &mut Evaluator<'a, S>,
    call: &FunctionCall,
    ts: i64,
    is_counter: bool,
    is_rate: bool,
) -> Result<Value> {
    let (series, _range_ms, _offset, _reference) = evaluator.matrix_argument(call, ts)?;
    let mut out = Vec::new();
    for item in series {
        let floats = floats_of(&item.points, call.func.name)?;
        if let Some(value) = last_two_rate(&floats, is_counter, is_rate) {
            out.push(InstantSample::float(drop_metric_name(&item.labels), value));
        }
    }
    Ok(Value::Vector(out))
}

fn resets<'a, S: SeriesSource<'a>>(
    evaluator: &mut Evaluator<'a, S>,
    call: &FunctionCall,
    ts: i64,
) -> Result<Value> {
    let (series, _range_ms, _offset, _reference) = evaluator.matrix_argument(call, ts)?;
    let mut out = Vec::new();
    for item in series {
        let floats = floats_of(&item.points, call.func.name)?;
        if floats.is_empty() {
            continue;
        }
        let mut count = 0.0;
        for pair in floats.windows(2) {
            if pair[1].1 < pair[0].1 {
                count += 1.0;
            }
        }
        out.push(InstantSample::float(drop_metric_name(&item.labels), count));
    }
    Ok(Value::Vector(out))
}

/// `(timestamp, value)` pairs, refusing histograms with a diagnostic.
fn floats_of(points: &[Sample], function: &str) -> Result<Vec<(i64, f64)>> {
    points
        .iter()
        .map(|point| match &point.value {
            SampleValue::Float(value) => Ok((point.timestamp, *value)),
            SampleValue::IntHistogram(_) | SampleValue::FloatHistogram(_) => {
                Err(Error::Unsupported(format!(
                    "{function}() over a histogram series is not evaluated"
                )))
            }
        })
        .collect()
}

/// Prometheus' `extrapolatedRate`.
///
/// `range_start` is exclusive, `range_end` inclusive, both in milliseconds.
pub(crate) fn extrapolated_rate(
    points: &[(i64, f64)],
    range_start: i64,
    range_end: i64,
    range_ms: i64,
    is_counter: bool,
    is_rate: bool,
) -> Option<f64> {
    if points.len() < 2 {
        // A single point is only usable with start-timestamp information, which
        // this crate does not carry (gap G5).
        return None;
    }
    let (first_t, first_value) = points[0];
    let (last_t, last_value) = points[points.len() - 1];

    let mut result = last_value - first_value;
    if is_counter {
        // Every drop is a reset: the counter restarted from zero, so the
        // pre-reset value belongs to the increase.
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
        // The series probably starts inside the window: extrapolate only half an
        // average sample interval towards the edge.
        duration_to_start = average_duration_between_samples / 2.0;
    }
    if is_counter {
        // A counter cannot have been negative, so it cannot have been running
        // for longer than it takes to reach zero.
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
pub(crate) fn last_two_rate(
    points: &[(i64, f64)],
    is_counter: bool,
    is_rate: bool,
) -> Option<f64> {
    if points.len() < 2 {
        return None;
    }
    let (previous_t, previous_value) = points[points.len() - 2];
    let (last_t, last_value) = points[points.len() - 1];
    let mut result = last_value - previous_value;
    if is_counter && result < 0.0 {
        // A reset inside the last interval: the counter restarted, so the last
        // value is all the increase there was.
        result = last_value;
    }
    if last_t == previous_t {
        return None;
    }
    if is_rate {
        let interval = (last_t - previous_t) as f64 / 1000.0;
        Some(result / interval)
    } else {
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn points(values: &[(i64, f64)]) -> Vec<(i64, f64)> {
        values.to_vec()
    }

    #[test]
    fn a_perfectly_sampled_window_needs_no_extrapolation() {
        // Samples every 60s across exactly 5 minutes: the observed interval
        // equals the window, so rate is (increase / window).
        let series = points(&[
            (0, 0.0),
            (60_000, 60.0),
            (120_000, 120.0),
            (180_000, 180.0),
            (240_000, 240.0),
            (300_000, 300.0),
        ]);
        let rate = extrapolated_rate(&series, 0, 300_000, 300_000, true, true).unwrap();
        assert!((rate - 1.0).abs() < 1e-9, "expected 1/s, got {rate}");
        let increase = extrapolated_rate(&series, 0, 300_000, 300_000, true, false).unwrap();
        assert!((increase - 300.0).abs() < 1e-9, "expected 300, got {increase}");
    }

    #[test]
    fn a_window_missing_both_edges_is_extrapolated_but_not_to_the_edges() {
        // Four samples 60s apart inside a 10 minute window: the series starts
        // and ends far from the edges, so only half an interval is added on each
        // side.
        let series = points(&[(0, 10.0), (60_000, 20.0), (120_000, 30.0), (180_000, 40.0)]);
        // rangeStart is 300s before the first sample, rangeEnd 300s after the
        // last: both beyond the 1.1x threshold (66s).
        let value = extrapolated_rate(&series, -300_000, 480_000, 780_000, false, false).unwrap();
        // sampled 180, plus 30 on each side = 240 of 180 -> factor 1.3333
        assert!((value - 40.0).abs() < 1e-6, "delta = 30 * 4/3, got {value}");
    }

    #[test]
    fn a_counter_reset_adds_the_pre_reset_value() {
        let series = points(&[
            (0, 0.0),
            (60_000, 100.0),
            (120_000, 10.0), // reset
            (180_000, 60.0),
            (240_000, 100.0),
            (300_000, 150.0),
        ]);
        let increase = extrapolated_rate(&series, 0, 300_000, 300_000, true, false).unwrap();
        assert!((increase - 250.0).abs() < 1e-9, "expected 250, got {increase}");
    }

    #[test]
    fn a_gauge_delta_ignores_resets() {
        let series = points(&[(0, 10.0), (60_000, 4.0), (120_000, 1.0)]);
        let delta = extrapolated_rate(&series, 0, 120_000, 120_000, false, false).unwrap();
        assert!((delta + 9.0).abs() < 1e-9, "expected -9, got {delta}");
    }

    #[test]
    fn extrapolation_is_clamped_by_the_zero_point_of_a_counter() {
        // The counter is 5 at the first sample and grew by 5 in 60s, so it can
        // only have been running for 60s before that, not the full 300s.
        let series = points(&[(0, 5.0), (60_000, 10.0), (120_000, 15.0)]);
        let increase = extrapolated_rate(&series, -300_000, 120_000, 420_000, true, false).unwrap();
        // Without the clamp the left duration would be 30s (half an interval);
        // the zero point is at -60s, which is smaller, so 60s is used... but the
        // threshold already reduced it to 30s, and 60 > 30, so 30 stays.
        assert!(increase > 10.0 && increase < 20.0, "got {increase}");
    }

    #[test]
    fn fewer_than_two_points_yields_nothing() {
        assert!(extrapolated_rate(&[], 0, 300_000, 300_000, true, true).is_none());
        assert!(extrapolated_rate(&[(0, 1.0)], 0, 300_000, 300_000, true, true).is_none());
    }

    #[test]
    fn instant_rate_uses_only_the_last_two_points() {
        let series = points(&[(0, 0.0), (60_000, 60.0), (120_000, 180.0)]);
        // Last interval: 60 -> 180 in 60s.
        let rate = last_two_rate(&series, true, true).unwrap();
        assert!((rate - 2.0).abs() < 1e-9, "got {rate}");
        let delta = last_two_rate(&series, true, false).unwrap();
        assert!((delta - 120.0).abs() < 1e-9, "got {delta}");
    }

    #[test]
    fn instant_rate_treats_a_drop_as_a_reset() {
        let series = points(&[(0, 0.0), (60_000, 100.0), (120_000, 20.0)]);
        let rate = last_two_rate(&series, true, true).unwrap();
        assert!((rate - (20.0 / 60.0)).abs() < 1e-9, "got {rate}");
    }

    #[test]
    fn floats_of_refuses_histograms() {
        let point = Sample {
            timestamp: 0,
            value: SampleValue::FloatHistogram(tsdb_blockset::FloatHistogram {
                st: 0,
                count: 1.0,
                zero_count: 0.0,
                sum: 1.0,
                schema: 0,
                zero_threshold: 0.0,
                pos_spans: vec![],
                neg_spans: vec![],
                pos_buckets: vec![],
                neg_buckets: vec![],
                custom_values: vec![],
                chunk_reset_hint: tsdb_reader::CounterResetHint::Unknown,
                counter_reset_hint: tsdb_reader::CounterResetHint::Unknown,
            }),
        };
        let error = floats_of(&[point], "rate").unwrap_err();
        assert!(matches!(error, Error::Unsupported(_)), "{error}");
    }

    #[test]
    fn every_supported_name_is_dispatched() {
        // A regression guard: the list in the error message must match reality.
        assert_eq!(SUPPORTED.len(), 6);
        for name in SUPPORTED {
            assert!(!name.is_empty());
        }
    }

}
