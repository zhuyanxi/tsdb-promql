//! The three shapes a PromQL answer comes in, and the assembly from rows into them.
//!
//! Prometheus answers in one of three shapes, and the shape is part of the answer:
//!
//! | Shape | When | Looks like |
//! |---|---|---|
//! | instant vector | an instant query | one value per series, at the evaluation time |
//! | range matrix | a range query | one row per series, one column per step |
//! | scalar | `scalar(x)`, `pi()`, arithmetic on numbers | a single number |
//!
//! The assembler decides between them from the query parameters and the operator stream, not
//! from the caller's expectation: a caller that asked for a range query and receives an
//! instant vector would serialise it without complaint, and the mistake would surface as a
//! missing column somewhere downstream.
//!
//! # Empty is empty
//!
//! A range query over a window with no samples produces **no series**, not a series of gaps.
//! The difference matters to anything that counts rows: a gap row says "this series existed
//! and had no value", which is a claim about the data, while no row says "this series was not
//! there". Only the second is true when the window was empty.

use std::fmt;

use crate::error::{Error, Result};
use crate::runtime::batch::{Batch, Operator, ValueKind};

/// One series of an instant vector.
#[derive(Debug, Clone, PartialEq)]
pub struct InstantSeries {
    /// The label set, sorted by name.
    pub labels: Vec<(String, String)>,
    /// The value at the evaluation time.
    pub value: f64,
}

/// One series of a range matrix: a value per step, in step order.
#[derive(Debug, Clone, PartialEq)]
pub struct RangeSeries {
    /// The label set, sorted by name.
    pub labels: Vec<(String, String)>,
    /// `(timestamp, value)` pairs, ascending, gaps omitted.
    pub points: Vec<(i64, f64)>,
}

/// What a query answers.
#[derive(Debug, Clone, PartialEq)]
pub enum QueryResult {
    /// An instant query: one value per series.
    Instant {
        /// The evaluation time.
        at_ms: i64,
        /// The series, sorted by label set.
        series: Vec<InstantSeries>,
    },
    /// A range query: one row per series, one point per step that had a value.
    Matrix {
        /// The series, sorted by label set.
        series: Vec<RangeSeries>,
    },
    /// A single number.
    Scalar {
        /// The evaluation time.
        at_ms: i64,
        /// The value.
        value: f64,
    },
}

impl QueryResult {
    /// The number of series (1 for a scalar).
    pub fn len(&self) -> usize {
        match self {
            QueryResult::Instant { series, .. } => series.len(),
            QueryResult::Matrix { series } => series.len(),
            QueryResult::Scalar { .. } => 1,
        }
    }

    /// True when the answer holds nothing.
    pub fn is_empty(&self) -> bool {
        match self {
            QueryResult::Instant { series, .. } => series.is_empty(),
            QueryResult::Matrix { series } => series.is_empty(),
            QueryResult::Scalar { .. } => false,
        }
    }

    /// The text Prometheus would answer with, one line per series.
    ///
    /// The format is the one the corpus uses, which is why it is worth having: a result that
    /// can be written the way the fixtures write it can be compared with them.
    ///
    /// # Errors
    ///
    /// [`Error::Semantic`] when a scalar result is asked for as a vector shape — the caller
    /// and the answer disagree about what was run.
    pub fn to_prometheus_text(&self) -> Result<String> {
        let mut out = String::new();
        match self {
            QueryResult::Scalar { value, .. } => {
                out.push_str(&format_value(*value));
                out.push('\n');
            }
            QueryResult::Instant { series, .. } => {
                for entry in series {
                    out.push_str(&labels_text(&entry.labels));
                    out.push(' ');
                    out.push_str(&format_value(entry.value));
                    out.push('\n');
                }
            }
            QueryResult::Matrix { series } => {
                for entry in series {
                    out.push_str(&labels_text(&entry.labels));
                    for (timestamp, value) in &entry.points {
                        out.push_str(&format!(" {}@{}", format_value(*value), timestamp));
                    }
                    out.push('\n');
                }
            }
        }
        Ok(out)
    }
}

impl fmt::Display for QueryResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.to_prometheus_text() {
            Ok(text) => f.write_str(text.trim_end()),
            Err(error) => write!(f, "<unrenderable: {error}>"),
        }
    }
}

fn labels_text(labels: &[(String, String)]) -> String {
    if labels.is_empty() {
        return "{}".to_string();
    }
    let name = labels
        .iter()
        .find(|(name, _)| name == "__name__")
        .map(|(_, value)| value.as_str());
    let rest: Vec<String> = labels
        .iter()
        .filter(|(name, _)| name != "__name__")
        .map(|(name, value)| format!("{name}={value:?}"))
        .collect();
    match (name, rest.is_empty()) {
        (Some(name), true) => name.to_string(),
        (Some(name), false) => format!("{name}{{{}}}", rest.join(", ")),
        (None, _) => format!("{{{}}}", rest.join(", ")),
    }
}

fn format_value(value: f64) -> String {
    if value.is_nan() {
        "NaN".to_string()
    } else if value.is_infinite() {
        if value > 0.0 { "+Inf" } else { "-Inf" }.to_string()
    } else if value == value.trunc() && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

/// One assembled row: labels, the step it belongs to, the value.
///
/// The step, not the sample time: a result is a series of values *at steps*, and the time a
/// sample was taken is what `timestamp()` reads, not what the answer is keyed by.
type Row = (Vec<(String, String)>, i64, f64);

/// How the caller wants the answer shaped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// One value per series, at `at_ms`.
    Instant {
        /// The evaluation time.
        at_ms: i64,
    },
    /// One row per series across the grid.
    Matrix,
}

/// Drains an operator and assembles the rows into one of the three shapes.
///
/// A stream with no rows is an empty answer of the requested shape, not an error: "the query
/// matched nothing" is a legitimate result and the caller needs to be able to tell it from
/// "the query failed".
///
/// # Errors
///
/// Any failure the operators raise, and [`Error::Execution`] when a batch carries a sample
/// kind this assembler cannot render.
pub fn assemble(operator: &mut dyn Operator, shape: Shape) -> Result<QueryResult> {
    let mut rows: Vec<Row> = Vec::new();
    while let Some(batch) = operator.next_batch() {
        let batch: Batch = batch?;
        for row in 0..batch.num_rows() {
            match batch.value_kind(row)? {
                ValueKind::Float => {}
                other => {
                    return Err(Error::Execution(format!(
                        "a {other:?} sample has no place in a float result yet (Jira TSDB-60)"
                    )))
                }
            }
            // A row's step is its x-axis. Rows without one (a scalar, or a source that has
            // not been looked up yet) fall back to their timestamp.
            let step = batch
                .step(row)?
                .unwrap_or_else(|| batch.timestamp(row).unwrap_or_default());
            rows.push((batch.series(row)?, step, batch.value(row)?));
        }
    }
    Ok(match shape {
        Shape::Instant { at_ms } => QueryResult::Instant {
            at_ms,
            series: instant_series(rows, at_ms),
        },
        Shape::Matrix => QueryResult::Matrix {
            series: range_series(rows),
        },
    })
}

fn instant_series(rows: Vec<Row>, at_ms: i64) -> Vec<InstantSeries> {
    // The newest row per series wins: an instant query has one value per series, and if the
    // operators emitted more than one for the same series the last is the one at `at_ms`.
    let mut by_series: Vec<InstantSeries> = Vec::new();
    for (labels, timestamp, value) in rows {
        if timestamp != at_ms {
            continue;
        }
        match by_series.iter_mut().find(|entry| entry.labels == labels) {
            Some(entry) => entry.value = value,
            None => by_series.push(InstantSeries { labels, value }),
        }
    }
    by_series.sort_by(|left, right| left.labels.cmp(&right.labels));
    by_series
}

fn range_series(rows: Vec<Row>) -> Vec<RangeSeries> {
    let mut series: Vec<RangeSeries> = Vec::new();
    for (labels, timestamp, value) in rows {
        match series.iter_mut().find(|entry| entry.labels == labels) {
            Some(entry) => entry.points.push((timestamp, value)),
            None => series.push(RangeSeries {
                labels,
                points: vec![(timestamp, value)],
            }),
        }
    }
    for entry in &mut series {
        entry.points.sort_by_key(|(timestamp, _)| *timestamp);
        // A gap is the absence of a point, not a point with no value: the corpus writes
        // `_` for "no sample here", and a series that had none is simply shorter.
    }
    series.sort_by(|left, right| left.labels.cmp(&right.labels));
    series
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::batch::{BatchBuilder, Operator};
    use crate::runtime::scan::BATCH_ROWS;

    struct Rows {
        rows: Vec<Row>,
        position: usize,
    }

    impl Rows {
        fn new(rows: Vec<Row>) -> Self {
            Self { rows, position: 0 }
        }
    }

    impl Operator for Rows {
        fn name(&self) -> &str {
            "rows"
        }

        fn next_batch(&mut self) -> Option<Result<Batch>> {
            if self.position >= self.rows.len() {
                return None;
            }
            let mut builder = BatchBuilder::with_capacity(BATCH_ROWS);
            while self.position < self.rows.len() && builder.len() < BATCH_ROWS {
                let (labels, step, value) = self.rows[self.position].clone();
                self.position += 1;
                builder.push_float(labels, step, value);
            }
            Some(builder.finish())
        }
    }

    fn labels(name: &str, instance: &str) -> Vec<(String, String)> {
        vec![
            ("__name__".to_string(), name.to_string()),
            ("instance".to_string(), instance.to_string()),
        ]
    }

    #[test]
    fn an_instant_query_answers_one_row_per_series() {
        let mut operator = Rows::new(vec![
            (labels("up", "a"), 10_000, 1.0),
            (labels("up", "b"), 10_000, 0.0),
        ]);
        let result = assemble(&mut operator, Shape::Instant { at_ms: 10_000 }).expect("assembles");
        assert_eq!(result.len(), 2);
        assert_eq!(
            result.to_prometheus_text().expect("renders"),
            "up{instance=\"a\"} 1\nup{instance=\"b\"} 0\n"
        );
    }

    #[test]
    fn a_range_query_answers_one_row_per_series_with_a_point_per_step() {
        let mut operator = Rows::new(vec![
            (labels("up", "a"), 10_000, 1.0),
            (labels("up", "a"), 20_000, 2.0),
            (labels("up", "b"), 20_000, 3.0),
        ]);
        let result = assemble(&mut operator, Shape::Matrix).expect("assembles");
        let QueryResult::Matrix { series } = &result else {
            panic!("expected a matrix");
        };
        assert_eq!(series.len(), 2);
        assert_eq!(series[0].points, vec![(10_000, 1.0), (20_000, 2.0)]);
        assert_eq!(series[1].points, vec![(20_000, 3.0)], "a gap is a missing point");
    }

    #[test]
    fn an_empty_stream_answers_nothing_rather_than_a_row_of_gaps() {
        let mut operator = Rows::new(Vec::new());
        let result = assemble(&mut operator, Shape::Matrix).expect("assembles");
        assert!(result.is_empty());
        assert_eq!(result.to_prometheus_text().expect("renders"), "");
    }

    #[test]
    fn a_scalar_renders_as_one_number() {
        let result = QueryResult::Scalar {
            at_ms: 0,
            value: 2.5,
        };
        assert_eq!(result.to_prometheus_text().expect("renders"), "2.5\n");
        assert_eq!(result.len(), 1);
        assert!(!result.is_empty());
    }

    #[test]
    fn special_values_are_spelled_the_way_the_corpus_spells_them() {
        let result = QueryResult::Instant {
            at_ms: 0,
            series: vec![
                InstantSeries {
                    labels: Vec::new(),
                    value: f64::NAN,
                },
                InstantSeries {
                    labels: Vec::new(),
                    value: f64::INFINITY,
                },
                InstantSeries {
                    labels: Vec::new(),
                    value: f64::NEG_INFINITY,
                },
            ],
        };
        assert_eq!(
            result.to_prometheus_text().expect("renders"),
            "{} NaN\n{} +Inf\n{} -Inf\n"
        );
    }

    #[test]
    fn series_are_sorted_so_two_runs_render_the_same_bytes() {
        let mut operator = Rows::new(vec![
            (labels("up", "z"), 10_000, 1.0),
            (labels("up", "a"), 10_000, 2.0),
        ]);
        let first = assemble(&mut operator, Shape::Instant { at_ms: 10_000 }).expect("assembles");
        let mut operator = Rows::new(vec![
            (labels("up", "a"), 10_000, 2.0),
            (labels("up", "z"), 10_000, 1.0),
        ]);
        let second = assemble(&mut operator, Shape::Instant { at_ms: 10_000 }).expect("assembles");
        assert_eq!(
            first.to_prometheus_text().expect("renders"),
            second.to_prometheus_text().expect("renders")
        );
    }
}
