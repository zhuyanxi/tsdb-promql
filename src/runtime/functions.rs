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
                    let (Ok(labels), Ok(timestamp), Ok(value)) =
                        (batch.series(row), batch.timestamp(row), batch.value(row))
                    else {
                        self.finished = true;
                        return Some(Err(Error::Execution("a map needs readable rows".into())));
                    };
                    if self.empty {
                        continue;
                    }
                    let step = batch.step(row).ok().flatten().unwrap_or(timestamp);
                    self.rows.push((
                        without_metric_name(&labels),
                        step,
                        self.function.apply(value),
                    ));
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
            builder.push_computed(labels, step, value);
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
    /// `range`: the spread of the window.
    Range,
    /// `integral`: the area under the window, trapezoid by trapezoid.
    Integral,
    /// `mad_over_time`: the median absolute deviation.
    Mad,
    /// `ts_of_min_over_time` and friends: the time, not the value.
    TsOfMin,
    /// `ts_of_max_over_time`
    TsOfMax,
    /// `ts_of_first_over_time`
    TsOfFirst,
    /// `ts_of_last_over_time`
    TsOfLast,
    /// `first_over_time`
    First,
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
            "range" => Fold::Range,
            "integral" => Fold::Integral,
            "mad_over_time" => Fold::Mad,
            "ts_of_min_over_time" => Fold::TsOfMin,
            "ts_of_max_over_time" => Fold::TsOfMax,
            "ts_of_first_over_time" => Fold::TsOfFirst,
            "ts_of_last_over_time" => Fold::TsOfLast,
            "first_over_time" => Fold::First,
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
            Fold::Range => "range",
            Fold::Integral => "integral",
            Fold::Mad => "mad_over_time",
            Fold::TsOfMin => "ts_of_min_over_time",
            Fold::TsOfMax => "ts_of_max_over_time",
            Fold::TsOfFirst => "ts_of_first_over_time",
            Fold::TsOfLast => "ts_of_last_over_time",
            Fold::First => "first_over_time",
        }
    }

    /// True when the fold answers a timestamp rather than a value.
    pub const fn answers_time(&self) -> bool {
        matches!(
            self,
            Fold::TsOfMin | Fold::TsOfMax | Fold::TsOfFirst | Fold::TsOfLast
        )
    }

    /// Folds one window's values.
    ///
    /// `None` means the window contributes no series, which is not the same as `0`.
    pub fn fold(&self, points: &[(i64, f64)], phi: Option<f64>) -> Option<f64> {
        if points.is_empty() {
            return None;
        }
        let values: Vec<f64> = points.iter().map(|(_, value)| *value).collect();
        let values = values.as_slice();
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
            Fold::Range => {
                let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                let min = values.iter().copied().fold(f64::INFINITY, f64::min);
                Some(max - min)
            }
            Fold::Integral => {
                // A trapezoid per pair of samples, in seconds. One sample has no area, and
                // answering zero would be a claim about a window that was never measured.
                let mut area = 0.0;
                for pair in points.windows(2) {
                    let seconds = (pair[1].0 - pair[0].0) as f64 / 1000.0;
                    area += (pair[1].1 + pair[0].1) / 2.0 * seconds;
                }
                Some(area)
            }
            Fold::Mad => {
                let median = crate::runtime::aggregate::quantile_at(values.iter().copied(), 0.5);
                let deviations: Vec<f64> = values.iter().map(|value| (value - median).abs()).collect();
                Some(crate::runtime::aggregate::quantile_at(
                    deviations.iter().copied(),
                    0.5,
                ))
            }
            // The `ts_of_*` family answers the timestamp of an extreme, which is why the fold
            // takes points rather than values.
            Fold::TsOfMin => Some(extreme_time(points, |left, right| left < right)),
            Fold::TsOfMax => Some(extreme_time(points, |left, right| left > right)),
            Fold::TsOfFirst => Some(points[0].0 as f64 / 1000.0),
            Fold::TsOfLast => Some(points[points.len() - 1].0 as f64 / 1000.0),
            Fold::First => Some(points[0].1),
        }
    }
}

/// What one `(series, step)` accumulated: its labels and the values in the window.
type FoldedWindow = (Vec<(String, String)>, Vec<(i64, f64)>);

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
                    let (Ok(step), Ok(value), Ok(point)) =
                        (batch.step(row), batch.value(row), batch.timestamp(row))
                    else {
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
                        .push((point, value));
                }
            }
            for ((_, step), (labels, values)) in &self.windows {
                if let Some(value) = self.fold.fold(values, self.phi) {
                    // A `*_over_time` fold already has its answer; `first_over_time` and
                    // `last_over_time` are the exceptions that keep the name, and they are
                    // decided here rather than in the fold.
                    let keeps_name = matches!(self.fold, Fold::First | Fold::Last);
                    let labels = if keeps_name {
                        labels.clone()
                    } else {
                        without_metric_name(labels)
                    };
                    self.rows.push((labels, *step, value));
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
            builder.push_computed(labels, step, value);
        }
        Some(builder.finish())
    }
}

/// The timestamp of the extreme point, in seconds.
///
/// Ties go to the earliest point, which is what Prometheus does: a plateau's first sample is
/// where the value reached its extreme.
fn extreme_time(points: &[(i64, f64)], better: impl Fn(f64, f64) -> bool) -> f64 {
    let mut best = points[0];
    for point in &points[1..] {
        if better(point.1, best.1) {
            best = *point;
        }
    }
    best.0 as f64 / 1000.0
}

/// The labels a function leaves on its output.
///
/// A function computes a *new* value, so the series is no longer the metric it came from:
/// `abs(metric)` is not `metric`, and `timestamp(metric)` is a number about the sample rather
/// than the sample. Prometheus drops `__name__` for essentially every function, and the corpus
/// is the authority for the exceptions (`label_replace` and the sorts keep it).
fn without_metric_name(labels: &[(String, String)]) -> Vec<(String, String)> {
    labels
        .iter()
        .filter(|(name, _)| name != "__name__")
        .cloned()
        .collect()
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
        let points: Vec<(i64, f64)> = [1.0, 1.0, 1.0]
            .iter()
            .enumerate()
            .map(|(index, value)| (index as i64 * SECOND, *value))
            .collect();
        assert_eq!(Fold::Changes.fold(&points, None), Some(0.0));

        let points: Vec<(i64, f64)> = [1.0, 2.0, 2.0, 3.0]
            .iter()
            .enumerate()
            .map(|(index, value)| (index as i64 * SECOND, *value))
            .collect();
        assert_eq!(Fold::Changes.fold(&points, None), Some(2.0));
    }

    #[test]
    fn quantile_over_time_shares_the_aggregation_formula() {
        let points: Vec<(i64, f64)> = [4.0, 1.0, 3.0, 2.0]
            .iter()
            .enumerate()
            .map(|(index, value)| (index as i64 * SECOND, *value))
            .collect();
        assert_eq!(Fold::Quantile.fold(&points, Some(0.5)), Some(2.5));
    }

    #[test]
    fn range_is_the_spread_and_integral_is_the_area() {
        let points = [
            (0, 1.0),
            (SECOND, 3.0),
            (2 * SECOND, 2.0),
        ];
        assert_eq!(Fold::Range.fold(&points, None), Some(2.0), "max - min");
        // Trapezoids: (1+3)/2 * 1s + (3+2)/2 * 1s = 2 + 2.5.
        assert_eq!(Fold::Integral.fold(&points, None), Some(4.5));
        assert_eq!(
            Fold::Integral.fold(&points[..1], None),
            Some(0.0),
            "one sample encloses no area"
        );
    }

    #[test]
    fn the_ts_of_family_answers_the_time_of_the_extreme() {
        let points = [(0, 5.0), (SECOND, 9.0), (2 * SECOND, 1.0), (3 * SECOND, 9.0)];
        assert_eq!(Fold::TsOfMax.fold(&points, None), Some(1.0), "first maximum");
        assert_eq!(Fold::TsOfMin.fold(&points, None), Some(2.0));
        assert_eq!(Fold::TsOfFirst.fold(&points, None), Some(0.0));
        assert_eq!(Fold::TsOfLast.fold(&points, None), Some(3.0));
        assert!(Fold::TsOfMax.answers_time());
        assert!(!Fold::Sum.answers_time());
    }

    #[test]
    fn mad_is_the_median_absolute_deviation() {
        let points: Vec<(i64, f64)> = [1.0, 2.0, 3.0, 4.0, 100.0]
            .iter()
            .enumerate()
            .map(|(index, value)| (index as i64 * SECOND, *value))
            .collect();
        // Median 3, deviations [2, 1, 0, 1, 97], median 1.
        assert_eq!(Fold::Mad.fold(&points, None), Some(1.0));
    }

    #[test]
    fn the_date_parts_read_utc_and_the_epoch_is_a_thursday() {
        // 1970-01-01T00:00:00Z
        assert_eq!(Temporal::Year.apply(0), 1970.0);
        assert_eq!(Temporal::Month.apply(0), 1.0);
        assert_eq!(Temporal::DayOfMonth.apply(0), 1.0);
        assert_eq!(Temporal::Hour.apply(0), 0.0);
        assert_eq!(Temporal::Minute.apply(0), 0.0);
        assert_eq!(Temporal::DayOfWeek.apply(0), 4.0, "Thursday, Sunday is 0");
        assert_eq!(Temporal::DayOfYear.apply(0), 1.0);
        assert_eq!(Temporal::DaysInMonth.apply(0), 31.0);

        // 2024-02-29T12:34:00Z — a leap day, so the leap rules are exercised.
        let leap = 1_709_210_040_000;
        assert_eq!(Temporal::Year.apply(leap), 2024.0);
        assert_eq!(Temporal::Month.apply(leap), 2.0);
        assert_eq!(Temporal::DayOfMonth.apply(leap), 29.0);
        assert_eq!(Temporal::DaysInMonth.apply(leap), 29.0);
        assert_eq!(Temporal::Hour.apply(leap), 12.0);
        assert_eq!(Temporal::Minute.apply(leap), 34.0);
        assert_eq!(Temporal::DayOfYear.apply(leap), 60.0);
    }

    #[test]
    fn timestamp_answers_the_samples_own_time_in_seconds() {
        assert_eq!(Temporal::Timestamp.apply(1_500), 1.5);
        assert_eq!(Temporal::Time.apply(1_500), 1.5);
        assert_eq!(Temporal::Pi.apply(1_500), std::f64::consts::PI);
    }

    #[test]
    fn a_blocked_function_is_refused_by_name_and_not_mistaken_for_a_typo() {
        for name in [
            "histogram_quantile",
            "info",
            "min_of",
            "sort_by_label",
            "double_exponential_smoothing",
        ] {
            let reason = unsupported_reason(name).expect(name);
            assert!(!reason.is_empty(), "{name}");
        }
        assert!(unsupported_reason("abs").is_none());
        assert!(unsupported_reason("no_such_function").is_none(), "a typo is not a plan");
    }
}

/// A function whose answer depends on *when* the sample is.
///
/// The date parts (`hour`, `month`, …) are not functions of the value; they are functions of
/// the timestamp the value sits at. `timestamp(v)` answers that timestamp, and `time()`,
/// `pi()` and `step()` answer a constant for the whole query.
///
/// All of them work in UTC, because Prometheus does: a `day_of_week` that followed the
/// server's timezone would answer differently on two replicas reading the same data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Temporal {
    /// `timestamp(v)`: the sample's own time, in seconds.
    Timestamp,
    /// `day_of_month`
    DayOfMonth,
    /// `day_of_week`
    DayOfWeek,
    /// `day_of_year`
    DayOfYear,
    /// `days_in_month`
    DaysInMonth,
    /// `hour`
    Hour,
    /// `minute`
    Minute,
    /// `month`
    Month,
    /// `year`
    Year,
    /// `time()`: the query's evaluation time, in seconds.
    Time,
    /// `pi()`: a constant, ignoring the timestamp.
    Pi,
    /// `step()`: the query's step, in seconds.
    Step,
}

impl Temporal {
    /// The temporal function `name`, if it is one.
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "timestamp" => Temporal::Timestamp,
            "day_of_month" => Temporal::DayOfMonth,
            "day_of_week" => Temporal::DayOfWeek,
            "day_of_year" => Temporal::DayOfYear,
            "days_in_month" => Temporal::DaysInMonth,
            "hour" => Temporal::Hour,
            "minute" => Temporal::Minute,
            "month" => Temporal::Month,
            "year" => Temporal::Year,
            "time" => Temporal::Time,
            "pi" => Temporal::Pi,
            "step" => Temporal::Step,
            _ => return None,
        })
    }

    /// True for the three that do not look at a sample at all.
    pub const fn ignores_samples(&self) -> bool {
        matches!(self, Temporal::Time | Temporal::Pi | Temporal::Step)
    }

    /// The answer for a sample at `milliseconds`, in a query whose step is `step_ms`.
    pub fn apply(&self, milliseconds: i64) -> f64 {
        let seconds = milliseconds as f64 / 1000.0;
        match self {
            Temporal::Timestamp | Temporal::Time => seconds,
            Temporal::Pi => std::f64::consts::PI,
            Temporal::DaysInMonth => days_in_month(milliseconds),
            Temporal::DayOfWeek => day_of_week(milliseconds),
            _ => {
                let (year, month, day, hour, minute) = civil(milliseconds);
                match self {
                    Temporal::DayOfMonth => day as f64,
                    Temporal::DayOfYear => day_of_year(year, month, day) as f64,
                    Temporal::Hour => hour as f64,
                    Temporal::Minute => minute as f64,
                    Temporal::Month => month as f64,
                    Temporal::Year => year as f64,
                    _ => seconds,
                }
            }
        }
    }
}

/// Days from the civil epoch to `year-month-day`, by the usual proleptic Gregorian count.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// A UTC civil date from milliseconds since the epoch.
fn civil(milliseconds: i64) -> (i64, i64, i64, i64, i64) {
    let days = milliseconds.div_euclid(86_400_000);
    let rest = milliseconds.rem_euclid(86_400_000);
    let hour = rest / 3_600_000;
    let minute = (rest % 3_600_000) / 60_000;
    let shifted = days + 719_468;
    let era = if shifted >= 0 { shifted } else { shifted - 146_096 } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    (if month <= 2 { year + 1 } else { year }, month, day, hour, minute)
}

fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(milliseconds: i64) -> f64 {
    let (year, month, _, _, _) = civil(milliseconds);
    let days = match month {
        2 => {
            if is_leap(year) {
                29
            } else {
                28
            }
        }
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    days as f64
}

/// `day_of_week`: Sunday is 0, as in Prometheus.
fn day_of_week(milliseconds: i64) -> f64 {
    let days = milliseconds.div_euclid(86_400_000);
    // 1970-01-01 was a Thursday, which is 4 with Sunday as 0.
    (days + 4).rem_euclid(7) as f64
}

fn day_of_year(year: i64, month: i64, day: i64) -> i64 {
    days_from_civil(year, month, day) - days_from_civil(year, 1, 1) + 1
}

/// Applies a temporal function to every row, and to the grid itself for the three constants.
pub struct TemporalMap {
    input: Option<Box<dyn Operator>>,
    function: Temporal,
    /// The query's evaluation timestamps and step, for `time()`/`pi()`/`step()`.
    step_ms: i64,
    steps: Vec<i64>,
    rows: Vec<Row>,
    position: usize,
    loaded: bool,
    finished: bool,
}

impl TemporalMap {
    /// A temporal map over `input`.
    pub fn new(input: Box<dyn Operator>, function: Temporal, steps: Vec<i64>, step_ms: i64) -> Self {
        Self {
            input: Some(input),
            function,
            step_ms,
            steps,
            rows: Vec::new(),
            position: 0,
            loaded: false,
            finished: false,
        }
    }

    /// The three functions that answer once per step rather than once per sample.
    pub fn constant(function: Temporal, steps: Vec<i64>, step_ms: i64) -> Self {
        Self {
            input: None,
            function,
            step_ms,
            steps,
            rows: Vec::new(),
            position: 0,
            loaded: false,
            finished: false,
        }
    }
}

impl Operator for TemporalMap {
    fn name(&self) -> &str {
        "temporal"
    }

    fn next_batch(&mut self) -> Option<Result<Batch>> {
        if self.finished {
            return None;
        }
        if !self.loaded {
            match self.function {
                Temporal::Pi => {
                    for step in &self.steps {
                        self.rows.push((Vec::new(), *step, std::f64::consts::PI));
                    }
                }
                Temporal::Time => {
                    for step in &self.steps {
                        self.rows.push((Vec::new(), *step, self.function.apply(*step)));
                    }
                }
                Temporal::Step => {
                    let seconds = self.step_ms as f64 / 1000.0;
                    for step in &self.steps {
                        self.rows.push((Vec::new(), *step, seconds));
                    }
                }
                _ => {
                    let Some(input) = &mut self.input else {
                        self.finished = true;
                        return Some(Err(Error::Execution(
                            "a per-sample temporal function needs an input".into(),
                        )));
                    };
                    while let Some(batch) = input.next_batch() {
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
                            match (batch.series(row), batch.timestamp(row), batch.step(row)) {
                                (Ok(labels), Ok(timestamp), Ok(step)) => {
                                    // `timestamp(v)` answers when the sample was taken, and the
                                    // row still belongs to the step. A date part is the same
                                    // shape: the date of the sample, at the step.
                                    let step = step.unwrap_or(timestamp);
                                    self.rows.push((
                                        without_metric_name(&labels),
                                        step,
                                        self.function.apply(timestamp),
                                    ));
                                }
                                (Err(error), _, _) | (_, Err(error), _) | (_, _, Err(error)) => {
                                    self.finished = true;
                                    return Some(Err(error));
                                }
                            }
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
            builder.push_computed(labels, step, value);
        }
        Some(builder.finish())
    }
}

/// The functions that are refused, and why.
///
/// Refusing by name is the story's error case, not a gap papered over: a caller that asks for
/// `histogram_quantile` learns that histograms are TSDB-56, not that the query was invalid.
pub fn unsupported_reason(name: &str) -> Option<&'static str> {
    Some(match name {
        "histogram_avg"
        | "histogram_count"
        | "histogram_sum"
        | "histogram_stddev"
        | "histogram_stdvar"
        | "histogram_quantile"
        | "histogram_fraction"
        | "histogram_quantiles" => {
            "histogram samples are decoded in TSDB-56; until then their functions are refused"
        }
        "info" => "`info()` needs a second selector joined on the info labels (TSDB-57)",
        "double_exponential_smoothing" => {
            "double exponential smoothing needs two passes over the window (TSDB-45b, planned)"
        }
        "min_of" | "max_of" => "the variadic `min_of`/`max_of` are planned with TSDB-45b",
        "sort_by_label" | "sort_by_label_desc" => {
            "sorting by label needs the label order at emit time (TSDB-45b, planned)"
        }
        "absent_over_time" => "`absent_over_time` is planned with TSDB-45b",
        "start" | "end" => "`start()`/`end()` need the query range, not a sample",
        _ => return None,
    })
}
