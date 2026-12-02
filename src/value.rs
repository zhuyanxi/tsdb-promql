//! The three PromQL value types and the samples they carry.
//!
//! PromQL has exactly three value types — scalar, instant vector, range vector —
//! and this module mirrors them one to one, so an expression's type is never
//! guessed. A fourth, `String`, exists in the grammar but is only ever a
//! function argument in Prometheus; evaluating to it is refused, see
//! [`crate::Error::Unsupported`].
//!
//! Samples keep the TSDB's own representation ([`SampleValue`]) instead of being
//! flattened to `f64`: a histogram has to reach `histogram_quantile` (and any
//! future arithmetic) as a histogram, and a stale marker has to stay
//! recognisable until the selector that reads it decides what to do.

use std::fmt;

use tsdb_blockset::{Labels, Sample, SampleValue};

/// One series' value at a single evaluation timestamp.
#[derive(Debug, Clone, PartialEq)]
pub struct InstantSample {
    /// The series labels, canonical order.
    pub labels: Labels,
    /// The value. Every sample of one vector shares the evaluation timestamp,
    /// so it is not stored per sample.
    pub value: SampleValue,
}

impl InstantSample {
    /// A float-valued sample.
    pub fn float(labels: Labels, value: f64) -> Self {
        Self {
            labels,
            value: SampleValue::Float(value),
        }
    }

    /// The value as `f64`, when it is a float sample.
    pub fn as_float(&self) -> Option<f64> {
        self.value.as_float()
    }
}

/// One series' points over a time window.
#[derive(Debug, Clone, PartialEq)]
pub struct RangeSeries {
    /// The series labels, canonical order.
    pub labels: Labels,
    /// Points in ascending timestamp order.
    pub points: Vec<Sample>,
}

impl RangeSeries {
    /// Number of points.
    pub fn len(&self) -> usize {
        self.points.len()
    }

    /// True when the window held no point.
    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }
}

/// A PromQL value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// A single number, evaluated at the query timestamp.
    Scalar(f64),
    /// One sample per matching series.
    Vector(Vec<InstantSample>),
    /// A window of points per matching series.
    Matrix(Vec<RangeSeries>),
}

impl Value {
    /// The PromQL name of this value's type.
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Scalar(_) => "scalar",
            Value::Vector(_) => "instant vector",
            Value::Matrix(_) => "range vector",
        }
    }

    /// Number of series (or 1 for a scalar).
    pub fn len(&self) -> usize {
        match self {
            Value::Scalar(_) => 1,
            Value::Vector(samples) => samples.len(),
            Value::Matrix(series) => series.len(),
        }
    }

    /// True when the value carries no series at all.
    pub fn is_empty(&self) -> bool {
        match self {
            Value::Scalar(_) => false,
            Value::Vector(samples) => samples.is_empty(),
            Value::Matrix(series) => series.is_empty(),
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Scalar(value) => write!(f, "{value}"),
            Value::Vector(samples) => {
                write!(f, "{{")?;
                for (i, sample) in samples.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{} {}", sample.labels, render_value(&sample.value))?;
                }
                write!(f, "}}")
            }
            Value::Matrix(series) => {
                write!(f, "{{")?;
                for (i, series) in series.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{} x{}", series.labels, series.points.len())?;
                }
                write!(f, "}}")
            }
        }
    }
}

/// Renders a sample value the way Prometheus prints it in a test file.
pub fn render_value(value: &SampleValue) -> String {
    match value {
        SampleValue::Float(value) => {
            if value.is_nan() {
                "NaN".to_string()
            } else if value.is_infinite() {
                if *value > 0.0 {
                    "+Inf".to_string()
                } else {
                    "-Inf".to_string()
                }
            } else {
                // Rust's `Display` for f64 is the shortest representation that
                // round-trips, which is what Prometheus prints too (`3`, not
                // `3.0`), so expected values can be copied from a test file.
                format!("{value}")
            }
        }
        SampleValue::IntHistogram(histogram) => format!("{{count:{}}}", histogram.count),
        SampleValue::FloatHistogram(histogram) => format!("{{count:{}}}", histogram.count),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tsdb_blockset::Sample;

    #[test]
    fn a_scalar_is_never_empty() {
        let value = Value::Scalar(0.0);
        assert_eq!(value.len(), 1);
        assert!(!value.is_empty());
        assert_eq!(value.type_name(), "scalar");
    }

    #[test]
    fn an_empty_vector_is_empty() {
        let value = Value::Vector(Vec::new());
        assert!(value.is_empty());
        assert_eq!(value.type_name(), "instant vector");
        let value = Value::Matrix(Vec::new());
        assert!(value.is_empty());
        assert_eq!(value.type_name(), "range vector");
    }

    #[test]
    fn floats_render_like_prometheus_prints_them() {
        assert_eq!(render_value(&SampleValue::Float(1.0)), "1");
        assert_eq!(render_value(&SampleValue::Float(1.5)), "1.5");
        assert_eq!(render_value(&SampleValue::Float(-2.25)), "-2.25");
        assert_eq!(render_value(&SampleValue::Float(f64::NAN)), "NaN");
        assert_eq!(render_value(&SampleValue::Float(f64::INFINITY)), "+Inf");
        assert_eq!(
            render_value(&SampleValue::Float(f64::NEG_INFINITY)),
            "-Inf"
        );
    }

    #[test]
    fn an_instant_sample_can_carry_a_float() {
        let labels = Labels::from_strs([("__name__", "up")]).unwrap();
        let sample = InstantSample::float(labels.clone(), 1.0);
        assert_eq!(sample.as_float(), Some(1.0));
        assert_eq!(sample.labels, labels);
    }

    #[test]
    fn a_range_series_reports_its_shape() {
        let labels = Labels::from_strs([("__name__", "up")]).unwrap();
        let series = RangeSeries {
            labels,
            points: vec![Sample::float(1, 1.0), Sample::float(2, 2.0)],
        };
        assert_eq!(series.len(), 2);
        assert!(!series.is_empty());
    }
}
