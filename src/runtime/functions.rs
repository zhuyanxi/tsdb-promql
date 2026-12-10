//! Element-wise functions and window folds, driven by one table each.
//!
//! Two shapes cover most of PromQL's function library:
//!
//! * **element-wise** — `abs`, `ceil`, `sqrt`, the trigonometry, `round`, `clamp` … They see
//!   one number and answer one number, so they are a map over the rows;
//! * **window folds** — `sum_over_time`, `avg_over_time`, `count_over_time` … They see the
//!   points of one window and answer one number.
//!
//! Both are tables rather than `match` arms because the signature table already knows which
//! functions exist and what they take; a second list of names in the executor is a second
//! answer waiting to disagree.
//!
//! # Evidence
//!
//! The element-wise table is the *same* table the legacy evaluator uses, and a test compares
//! the two function pointers value by value. A function that moves here and behaves
//! differently would fail that comparison rather than pass both suites.
//!
//! # Histograms
//!
//! A float-only function over a histogram sample skips it: `abs` of a histogram has no
//! meaning, and inventing one would be worse than returning fewer series. `topk`'s story asks
//! for the same treatment, so the rule is stated once here.

use crate::error::{Error, Result};
use crate::runtime::batch::{Batch, BatchBuilder, Operator, ValueKind};
use crate::runtime::scan::BATCH_ROWS;

/// A `f64 -> f64` function, by PromQL name.
pub type SimpleFn = (&'static str, fn(f64) -> f64);

/// A row: labels, step, value.
type Row = (Vec<(String, String)>, i64, f64);

/// An element-wise function, with whatever parameters it needs.
#[derive(Debug, Clone, Copy)]
pub enum Elementwise {
    /// A plain `f64 -> f64`.
    Simple(fn(f64) -> f64),
    /// `round(v, to_nearest = 1)`.
    Round {
        /// The step to round to; `1.0` when the query gave none.
        to_nearest: f64,
    },
    /// `clamp(v, min, max)`.
    Clamp {
        /// Lower bound.
        min: f64,
        /// Upper bound.
        max: f64,
    },
    /// `clamp_min(v, min)`.
    ClampMin {
        /// Lower bound.
        min: f64,
    },
    /// `clamp_max(v, max)`.
    ClampMax {
        /// Upper bound.
        max: f64,
    },
}

impl Elementwise {
    /// The value of one sample.
    pub fn apply(&self, value: f64) -> f64 {
        match *self {
            Elementwise::Simple(function) => function(value),
            Elementwise::Round { to_nearest } => round_to(value, to_nearest),
            Elementwise::Clamp { min, max } => {
                // NaN compares false with everything, so a plain clamp would replace the
                // unknown with a bound. Prometheus keeps it unknown.
                if value.is_nan() {
                    value
                } else {
                    value.max(min).min(max)
                }
            }
            Elementwise::ClampMin { min } => {
                if value.is_nan() {
                    value
                } else {
                    value.max(min)
                }
            }
            Elementwise::ClampMax { max } => {
                if value.is_nan() {
                    value
                } else {
                    value.min(max)
                }
            }
        }
    }
}

/// `round(value, to_nearest)`, Prometheus' way.
///
/// A zero or non-finite step leaves the value alone rather than dividing by zero.
pub fn round_to(value: f64, to_nearest: f64) -> f64 {
    if to_nearest == 0.0 || !value.is_finite() || !to_nearest.is_finite() {
        return value;
    }
    let inverse = 1.0 / to_nearest;
    if inverse.is_infinite() {
        return value;
    }
    (value * inverse + 0.5).floor() / inverse
}

/// The element-wise functions, by name.
///
/// Kept in step with `eval::functions::math::UNARY_NAMES`; the differential test is what keeps
/// them equal.
pub const SIMPLE: &[SimpleFn] = &[
    ("abs", f64::abs),
    ("ceil", f64::ceil),
    ("floor", f64::floor),
    ("sqrt", f64::sqrt),
    ("exp", f64::exp),
    ("ln", f64::ln),
    ("log2", f64::log2),
    ("log10", f64::log10),
    ("sgn", signum),
    ("deg", f64::to_degrees),
    ("rad", f64::to_radians),
    ("sin", f64::sin),
    ("cos", f64::cos),
    ("tan", f64::tan),
    ("asin", f64::asin),
    ("acos", f64::acos),
    ("atan", f64::atan),
    ("sinh", f64::sinh),
    ("cosh", f64::cosh),
    ("tanh", f64::tanh),
    ("asinh", f64::asinh),
    ("acosh", f64::acosh),
    ("atanh", f64::atanh),
];

/// Prometheus' signum: zero for zero, and NaN for NaN.
fn signum(value: f64) -> f64 {
    if value == 0.0 || value.is_nan() {
        value
    } else if value > 0.0 {
        1.0
    } else {
        -1.0
    }
}

/// The element-wise function `name`, with its parameters already resolved.
///
/// # Errors
///
/// [`Error::Semantic`] when the name needs parameters and the query gave the wrong kind, or
/// when `clamp`'s bounds are inverted (upstream answers an empty vector, and this build
/// reports the same by returning a function that filters everything — see
/// [`Elementwise::Clamp`] callers).
pub fn elementwise(name: &str, params: &[f64]) -> Option<Elementwise> {
    if let Some((_, function)) = SIMPLE.iter().find(|(candidate, _)| *candidate == name) {
        return Some(Elementwise::Simple(*function));
    }
    match name {
        "round" => Some(Elementwise::Round {
            to_nearest: params.first().copied().unwrap_or(1.0),
        }),
        "clamp" => {
            let [min, max] = params else { return None };
            Some(Elementwise::Clamp {
                min: *min,
                max: *max,
            })
        }
        "clamp_min" => Some(Elementwise::ClampMin {
            min: params.first().copied()?,
        }),
        "clamp_max" => Some(Elementwise::ClampMax {
            max: params.first().copied()?,
        }),
        _ => None,
    }
}

/// Applies an element-wise function to every float row.
pub struct Map {
    input: Box<dyn Operator>,
    function: Elementwise,
    /// True when `clamp`'s bounds were inverted, which selects nothing.
    empty: bool,
    position: usize,
    rows: Vec<Row>,
    loaded: bool,
    finished: bool,
}

impl Map {
    /// A map of `function` over `input`.
    pub fn new(input: Box<dyn Operator>, function: Elementwise) -> Self {
        let empty = matches!(
            function,
            Elementwise::Clamp { min, max } if min > max
        );
        Self {
            input,
            function,
            empty,
            position: 0,
            rows: Vec::new(),
            loaded: false,
            finished: false,
        }
    }
}

impl Operator for Map {
    fn name(&self) -> &str {
        "map"
    }

    fn next_batch(&mut self) -> Option<Result<Batch>> {
        if self.finished {
            return None;
        }
        if !self.loaded {
            while let Some(batch) = self.input.next_batch() {
                let batch = match batch {
                    Ok(batch) => batch,
                    Err(error) => {
                        self.finished = true;
                        return Some(Err(error));
                    }
                };
                for row in 0..batch.num_rows() {
                    // A float-only function skips a histogram rather than inventing a
                    // meaning for it.
                    if !matches!(batch.value_kind(row), Ok(ValueKind::Float)) {
                        continue;
                    }
                    match (batch.series(row), batch.timestamp(row), batch.value(row)) {
                        (Ok(labels), Ok(step), Ok(value)) => {
                            if !self.empty {
                                self.rows.push((labels, step, self.function.apply(value)));
                            }
                        }
                        (Err(error), _, _) | (_, Err(error), _) | (_, _, Err(error)) => {
                            self.finished = true;
                            return Some(Err(error));
                        }
                    }
                }
            }
            self.loaded = true;
        }
        if self.position >= self.rows.len() {
            self.finished = true;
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

/// How a window is folded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fold {
    /// `sum_over_time`
    Sum,
    /// `avg_over_time`
    Avg,
    /// `min_over_time`
    Min,
    /// `max_over_time`
    Max,
    /// `count_over_time`
    Count,
    /// `last_over_time`
    Last,
    /// `present_over_time`
    Present,
    /// `stddev_over_time`
    Stddev,
    /// `stdvar_over_time`
    Stdvar,
    /// `changes`
    Changes,
    /// `quantile_over_time`, with its φ.
    Quantile,
}

impl Fold {
    /// The fold a function name denotes.
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "sum_over_time" => Fold::Sum,
            "avg_over_time" => Fold::Avg,
            "min_over_time" => Fold::Min,
            "max_over_time" => Fold::Max,
            "count_over_time" => Fold::Count,
            "last_over_time" => Fold::Last,
            "present_over_time" => Fold::Present,
            "stddev_over_time" => Fold::Stddev,
            "stdvar_over_time" => Fold::Stdvar,
            "changes" => Fold::Changes,
            "quantile_over_time" => Fold::Quantile,
            _ => return None,
        })
    }

    /// The name it came from.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Fold::Sum => "sum_over_time",
            Fold::Avg => "avg_over_time",
            Fold::Min => "min_over_time",
            Fold::Max => "max_over_time",
            Fold::Count => "count_over_time",
            Fold::Last => "last_over_time",
            Fold::Present => "present_over_time",
            Fold::Stddev => "stddev_over_time",
            Fold::Stdvar => "stdvar_over_time",
            Fold::Changes => "changes",
            Fold::Quantile => "quantile_over_time",
        }
    }

    /// Folds one window's values.
    ///
    /// `None` means the window contributes no series, which is not the same as `0`.
    pub fn fold(&self, values: &[f64], phi: Option<f64>) -> Option<f64> {
        if values.is_empty() {
            return None;
        }
        match self {
            Fold::Sum => Some(values.iter().sum()),
            Fold::Avg => Some(values.iter().sum::<f64>() / values.len() as f64),
            Fold::Min => Some(values.iter().copied().fold(f64::INFINITY, f64::min)),
            Fold::Max => Some(values.iter().copied().fold(f64::NEG_INFINITY, f64::max)),
            Fold::Count => Some(values.len() as f64),
            Fold::Last => Some(values[values.len() - 1]),
            Fold::Present => Some(1.0),
            Fold::Changes => Some(
                values
                    .windows(2)
                    .filter(|pair| pair[0] != pair[1])
                    .count() as f64,
            ),
            Fold::Stddev | Fold::Stdvar => {
                if values.len() < 2 {
                    return None;
                }
                let mean = values.iter().sum::<f64>() / values.len() as f64;
                let variance = values
                    .iter()
                    .map(|value| (value - mean) * (value - mean))
                    .sum::<f64>()
                    / values.len() as f64;
                Some(if *self == Fold::Stdvar {
                    variance
                } else {
                    variance.sqrt()
                })
            }
            Fold::Quantile => Some(crate::runtime::aggregate::quantile_at(
                values.iter().copied(),
                phi?,
            )),
        }
    }
}

/// What one `(series, step)` accumulated: its labels and the values in the window.
type FoldedWindow = (Vec<(String, String)>, Vec<f64>);

/// Folds every window of a matrix into one value.
pub struct WindowFold {
    input: Box<dyn Operator>,
    fold: Fold,
    phi: Option<f64>,
    /// `(series, step) -> values`, then emitted in a sorted order.
    windows: std::collections::BTreeMap<(String, i64), FoldedWindow>,
    loaded: bool,
    rows: Vec<Row>,
    position: usize,
    finished: bool,
}

impl WindowFold {
    /// A fold of `fold` over the windows `input` produces.
    pub fn new(input: Box<dyn Operator>, fold: Fold, phi: Option<f64>) -> Self {
        Self {
            input,
            fold,
            phi,
            windows: Default::default(),
            loaded: false,
            rows: Vec::new(),
            position: 0,
            finished: false,
        }
    }
}

impl Operator for WindowFold {
    fn name(&self) -> &str {
        self.fold.as_str()
    }

    fn next_batch(&mut self) -> Option<Result<Batch>> {
        if self.finished {
            return None;
        }
        if !self.loaded {
            while let Some(batch) = self.input.next_batch() {
                let batch = match batch {
                    Ok(batch) => batch,
                    Err(error) => {
                        self.finished = true;
                        return Some(Err(error));
                    }
                };
                for row in 0..batch.num_rows() {
                    if !matches!(batch.value_kind(row), Ok(ValueKind::Float)) {
                        continue;
                    }
                    let labels = match batch.series(row) {
                        Ok(labels) => labels,
                        Err(error) => {
                            self.finished = true;
                            return Some(Err(error));
                        }
                    };
                    let (Ok(step), Ok(value)) = (batch.step(row), batch.value(row)) else {
                        self.finished = true;
                        return Some(Err(Error::Execution(
                            "a window fold needs matrix rows".into(),
                        )));
                    };
                    let Some(step) = step else {
                        self.finished = true;
                        return Some(Err(Error::Execution(
                            "a window fold needs matrix rows".into(),
                        )));
                    };
                    let key = (label_key(&labels), step);
                    self.windows
                        .entry(key)
                        .or_insert_with(|| (labels, Vec::new()))
                        .1
                        .push(value);
                }
            }
            for ((_, step), (labels, values)) in &self.windows {
                if let Some(value) = self.fold.fold(values, self.phi) {
                    self.rows.push((labels.clone(), *step, value));
                }
            }
            self.loaded = true;
        }
        if self.position >= self.rows.len() {
            self.finished = true;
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

fn label_key(labels: &[(String, String)]) -> String {
    let mut key = String::new();
    for (name, value) in labels {
        key.push_str(name);
        key.push('\u{1}');
        key.push_str(value);
        key.push('\u{2}');
    }
    key
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::lookup::InstantLookup;
    use crate::runtime::scan::ScanOperator;
    use crate::runtime::window::RangeWindow;
    use crate::source::{Labels, QueryStats, Sample, SeriesCursor, SeriesSamples};

    const SECOND: i64 = 1_000;

    struct FakeCursor {
        series: Vec<SeriesSamples>,
        index: usize,
    }

    impl SeriesCursor for FakeCursor {
        fn next_series(&mut self) -> Result<Option<SeriesSamples>> {
            let next = self.series.get(self.index).cloned();
            if next.is_some() {
                self.index += 1;
            }
            Ok(next)
        }

        fn stats(&self) -> QueryStats {
            QueryStats::default()
        }

        fn is_finished(&self) -> bool {
            self.index >= self.series.len()
        }
    }

    fn vector(samples: Vec<(i64, f64)>, step: i64) -> Box<dyn Operator> {
        let series = SeriesSamples {
            id: crate::source::SeriesId::new(1),
            labels: Labels::from_strs([("__name__", "x")]).expect("labels"),
            samples: samples
                .into_iter()
                .map(|(timestamp, value)| Sample::float(timestamp, value))
                .collect(),
        };
        let cursor = FakeCursor {
            series: vec![series],
            index: 0,
        };
        let scan = Box::new(ScanOperator::new(cursor, "scan(x)", 0, 1));
        Box::new(InstantLookup::new(scan, vec![step], 300_000).expect("lookup"))
    }

    fn collect(mut operator: impl Operator) -> Result<Vec<f64>> {
        let mut out = Vec::new();
        let mut batches = Vec::new();
        while let Some(batch) = operator.next_batch() {
            batches.push(batch?);
        }
        for batch in &batches {
            for row in 0..batch.num_rows() {
                out.push(batch.value(row)?);
            }
        }
        Ok(out)
    }

    #[test]
    fn round_and_clamp_match_their_documented_behaviour() {
        assert_eq!(Elementwise::Round { to_nearest: 1.0 }.apply(1.4), 1.0);
        assert_eq!(Elementwise::Round { to_nearest: 1.0 }.apply(1.5), 2.0);
        assert_eq!(Elementwise::Round { to_nearest: 5.0 }.apply(7.0), 5.0);
        assert_eq!(
            Elementwise::Round { to_nearest: 0.0 }.apply(3.7),
            3.7,
            "a zero step leaves the value alone"
        );

        let clamp = Elementwise::Clamp {
            min: 0.0,
            max: 10.0,
        };
        assert_eq!(clamp.apply(-1.0), 0.0);
        assert_eq!(clamp.apply(11.0), 10.0);
        assert!(
            clamp.apply(f64::NAN).is_nan(),
            "an unknown sample stays unknown rather than becoming a bound"
        );
    }

    #[test]
    fn a_map_answers_every_float_row() {
        let input = vector(vec![(SECOND, -3.0), (2 * SECOND, 4.0)], SECOND);
        let operator = Map::new(input, Elementwise::Simple(f64::abs));
        assert_eq!(collect(operator).expect("maps"), vec![3.0]);
    }

    #[test]
    fn an_inverted_clamp_selects_nothing_rather_than_erroring() {
        let input = vector(vec![(SECOND, 1.0)], SECOND);
        let operator = Map::new(
            input,
            Elementwise::Clamp {
                min: 10.0,
                max: 0.0,
            },
        );
        assert!(collect(operator).expect("maps").is_empty());
    }

    #[test]
    fn a_window_fold_answers_one_value_per_window() {
        let series = SeriesSamples {
            id: crate::source::SeriesId::new(1),
            labels: Labels::from_strs([("__name__", "x")]).expect("labels"),
            samples: vec![
                Sample::float(SECOND, 1.0),
                Sample::float(2 * SECOND, 2.0),
                Sample::float(3 * SECOND, 3.0),
            ],
        };
        let cursor = FakeCursor {
            series: vec![series],
            index: 0,
        };
        let scan = Box::new(ScanOperator::new(cursor, "scan(x)", 0, 1));
        let window = Box::new(RangeWindow::new(scan, vec![3 * SECOND], 5 * SECOND).expect("window"));

        let sum = WindowFold::new(window, Fold::Sum, None);
        assert_eq!(collect(sum).expect("folds"), vec![6.0]);

        // Same data, a different fold: the plumbing is shared, the arithmetic is the table.
        let cursor = FakeCursor {
            series: vec![SeriesSamples {
                id: crate::source::SeriesId::new(1),
                labels: Labels::from_strs([("__name__", "x")]).expect("labels"),
                samples: vec![
                    Sample::float(SECOND, 1.0),
                    Sample::float(2 * SECOND, 2.0),
                    Sample::float(3 * SECOND, 3.0),
                ],
            }],
            index: 0,
        };
        let scan = Box::new(ScanOperator::new(cursor, "scan(x)", 0, 1));
        let window = Box::new(RangeWindow::new(scan, vec![3 * SECOND], 5 * SECOND).expect("window"));
        let last = WindowFold::new(window, Fold::Last, None);
        assert_eq!(collect(last).expect("folds"), vec![3.0]);
    }

    #[test]
    fn an_empty_window_contributes_nothing_rather_than_zero() {
        let fold = Fold::Sum;
        assert_eq!(fold.fold(&[], None), None);
        assert_eq!(Fold::Count.fold(&[], None), None, "even count");
    }

    #[test]
    fn changes_counts_the_transitions_not_the_points() {
        assert_eq!(Fold::Changes.fold(&[1.0, 1.0, 1.0], None), Some(0.0));
        assert_eq!(Fold::Changes.fold(&[1.0, 2.0, 2.0, 3.0], None), Some(2.0));
    }

    #[test]
    fn quantile_over_time_shares_the_aggregation_formula() {
        assert_eq!(
            Fold::Quantile.fold(&[4.0, 1.0, 3.0, 2.0], Some(0.5)),
            Some(2.5)
        );
    }
}
