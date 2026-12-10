//! The extrapolation operator: `rate`, `increase`, `delta` and the rest, over windows.
//!
//! The arithmetic is [`crate::kernel::extrapolated_rate`]; this module is the part that
//! groups rows into windows, asks the kernel, and turns "the kernel said nothing" into
//! "the series has no value at this step" rather than `0`.
//!
//! # Why absence matters here
//!
//! A window with fewer than two points has no rate. Reporting `0` would say "the counter did
//! not move", which is a claim about the data; reporting nothing says "there was not enough
//! data", which is the truth. `count(rate(x[5m]))` answers differently in the two cases, and
//! only one of them is right.
//!
//! # What each function asks the kernel for
//!
//! | Function | Counter | Rate | Kernel |
//! |---|---|---|---|
//! | `rate` | yes | yes | `extrapolated_rate` |
//! | `increase` | yes | no | `extrapolated_rate` |
//! | `delta` | no | no | `extrapolated_rate` |
//! | `irate` | yes | yes | `last_two_rate` |
//! | `idelta` | no | no | `last_two_rate` |
//!
//! `resets` and `deriv` are not here: the first counts drops, the second fits a slope, and
//! neither is an extrapolation.

use std::collections::BTreeMap;

use crate::error::{Error, Result};
use crate::kernel;
use crate::runtime::batch::{Batch, BatchBuilder, Operator, ValueKind};
use crate::runtime::scan::BATCH_ROWS;

/// Which extrapolation to compute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extrapolation {
    /// `rate`: per-second increase of a counter.
    Rate,
    /// `increase`: total increase of a counter over the window.
    Increase,
    /// `delta`: change of a gauge.
    Delta,
    /// `irate`: per-second increase over the last two points.
    InstantRate,
    /// `idelta`: change over the last two points.
    InstantDelta,
}

impl Extrapolation {
    /// The function name it stands for.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Extrapolation::Rate => "rate",
            Extrapolation::Increase => "increase",
            Extrapolation::Delta => "delta",
            Extrapolation::InstantRate => "irate",
            Extrapolation::InstantDelta => "idelta",
        }
    }

    /// The function a name denotes, if it is one of these.
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name.to_ascii_lowercase().as_str() {
            "rate" => Extrapolation::Rate,
            "increase" => Extrapolation::Increase,
            "delta" => Extrapolation::Delta,
            "irate" => Extrapolation::InstantRate,
            "idelta" => Extrapolation::InstantDelta,
            _ => return None,
        })
    }

    /// True when the input is a counter, whose drops are resets.
    const fn is_counter(&self) -> bool {
        matches!(
            self,
            Extrapolation::Rate | Extrapolation::Increase | Extrapolation::InstantRate
        )
    }

    /// True when the answer is per second.
    const fn is_rate(&self) -> bool {
        matches!(self, Extrapolation::Rate | Extrapolation::InstantRate)
    }

    /// True for the two-point kernels.
    const fn is_instant(&self) -> bool {
        matches!(self, Extrapolation::InstantRate | Extrapolation::InstantDelta)
    }
}

/// The points of one series inside one window.
type Points = Vec<(i64, f64)>;

/// What one series contributed at one step: its labels and its samples.
type StepWindow = (Vec<(String, String)>, Points);

/// Computes one extrapolation per series per step.
pub struct Extrapolate {
    input: Box<dyn Operator>,
    kind: Extrapolation,
    range_ms: i64,
    /// `series -> step -> window`, keyed so the output order is deterministic.
    windows: BTreeMap<String, BTreeMap<i64, StepWindow>>,
    loaded: bool,
    /// The steps to emit, sorted, and the series order matched to them.
    steps: Vec<i64>,
    series_keys: Vec<String>,
    position: (usize, usize),
    finished: bool,
}

impl Extrapolate {
    /// An extrapolation over the windows its input produces.
    ///
    /// `range_ms` is the width of the window the input was built with; it is what `rate`
    /// divides by.
    ///
    /// # Errors
    ///
    /// [`Error::Semantic`] when the range is not positive.
    pub fn new(input: Box<dyn Operator>, kind: Extrapolation, range_ms: i64) -> Result<Self> {
        if range_ms <= 0 {
            return Err(Error::Semantic(format!(
                "a range must be positive, found {range_ms}ms"
            )));
        }
        Ok(Self {
            input,
            kind,
            range_ms,
            windows: BTreeMap::new(),
            loaded: false,
            steps: Vec::new(),
            series_keys: Vec::new(),
            position: (0, 0),
            finished: false,
        })
    }

    fn load(&mut self) -> Result<()> {
        if self.loaded {
            return Ok(());
        }
        let mut steps: BTreeMap<i64, ()> = BTreeMap::new();
        while let Some(batch) = self.input.next_batch() {
            let batch = batch?;
            for row in 0..batch.num_rows() {
                let labels = batch.series(row)?;
                let key = label_key(&labels);
                let step = batch.step(row)?.ok_or_else(|| {
                    Error::Execution(
                        "an extrapolation needs matrix rows; this batch has no step".into(),
                    )
                })?;
                let entry = self
                    .windows
                    .entry(key)
                    .or_default()
                    .entry(step)
                    .or_insert_with(|| (labels.clone(), Vec::new()));
                if batch.value_kind(row)? == ValueKind::Float {
                    entry.1.push((batch.timestamp(row)?, batch.value(row)?));
                }
                steps.insert(step, ());
            }
        }
        for windows in self.windows.values_mut() {
            for (_, points) in windows.values_mut() {
                points.sort_by_key(|(timestamp, _)| *timestamp);
            }
        }
        self.steps = steps.into_keys().collect();
        self.series_keys = self.windows.keys().cloned().collect();
        self.loaded = true;
        Ok(())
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

impl Operator for Extrapolate {
    fn name(&self) -> &str {
        self.kind.as_str()
    }

    fn next_batch(&mut self) -> Option<Result<Batch>> {
        if self.finished {
            return None;
        }
        if let Err(error) = self.load() {
            self.finished = true;
            return Some(Err(error));
        }

        let mut builder = BatchBuilder::with_capacity(BATCH_ROWS);
        let mut emitted = 0usize;
        while builder.len() < BATCH_ROWS && self.position.0 < self.steps.len() {
            let step = self.steps[self.position.0];
            while self.position.1 < self.series_keys.len() && builder.len() < BATCH_ROWS {
                let key = &self.series_keys[self.position.1];
                let labels = self
                    .windows
                    .get(key)
                    .and_then(|windows| windows.get(&step))
                    .map(|(labels, _)| labels.clone());
                let points = self
                    .windows
                    .get(key)
                    .and_then(|windows| windows.get(&step))
                    .map(|(_, points)| points.clone())
                    .unwrap_or_default();
                self.position.1 += 1;

                let Some(labels) = labels else {
                    continue;
                };
                let value = if self.kind.is_instant() {
                    kernel::last_two_rate(&points, self.kind.is_counter(), self.kind.is_rate())
                } else {
                    kernel::extrapolated_rate(
                        &points,
                        step - self.range_ms,
                        step,
                        self.range_ms,
                        self.kind.is_counter(),
                        self.kind.is_rate(),
                    )
                };
                // No answer is not zero: the series is absent at this step.
                let Some(value) = value else {
                    continue;
                };
                // `rate(x)` is not `x`: the function computed a new value.
                let labels = labels
                    .iter()
                    .filter(|(name, _)| name != "__name__")
                    .cloned()
                    .collect();
                builder.push_computed(labels, step, value);
                emitted += 1;
            }
            if self.position.1 >= self.series_keys.len() {
                self.position = (self.position.0 + 1, 0);
            }
        }

        if self.position.0 >= self.steps.len() {
            self.finished = true;
        }
        let _ = emitted;
        if builder.is_empty() {
            return None;
        }
        Some(builder.finish())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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

    fn series(name: &str, samples: Vec<(i64, f64)>) -> SeriesSamples {
        SeriesSamples {
            id: crate::source::SeriesId::new(name.len() as u64),
            labels: Labels::from_strs([("__name__", name)]).expect("labels"),
            samples: samples
                .into_iter()
                .map(|(timestamp, value)| Sample::float(timestamp, value))
                .collect(),
        }
    }

    /// One series through scan → window → extrapolate.
    fn compute(
        samples: Vec<(i64, f64)>,
        steps: Vec<i64>,
        range_ms: i64,
        kind: Extrapolation,
    ) -> Vec<(i64, f64)> {
        let cursor = FakeCursor {
            series: vec![series("x", samples)],
            index: 0,
        };
        let scan = Box::new(ScanOperator::new(cursor, "scan(x)", 0, 1));
        let window = Box::new(RangeWindow::new(scan, steps, range_ms).expect("window"));
        let mut operator = Extrapolate::new(window, kind, range_ms).expect("extrapolate");
        let mut out = Vec::new();
        let mut batches = Vec::new();
        while let Some(batch) = operator.next_batch() {
            batches.push(batch.expect("a batch"));
        }
        for batch in &batches {
            for row in 0..batch.num_rows() {
                out.push((batch.timestamp(row).unwrap(), batch.value(row).unwrap()));
            }
        }
        out
    }

    #[test]
    fn a_rate_over_a_full_window_is_the_slope_smoothed_by_extrapolation() {
        // The exact arithmetic belongs to the kernel's own tests; what this checks is that
        // the operator hands the kernel the right window and reports what it says.
        let samples: Vec<(i64, f64)> = (0..60)
            .map(|index| ((index + 1) as i64 * SECOND, index as f64))
            .collect();
        let rows = compute(samples, vec![60 * SECOND], 60 * SECOND, Extrapolation::Rate);
        assert_eq!(rows.len(), 1);
        let (step, value) = rows[0];
        assert_eq!(step, 60 * SECOND, "the row is stamped with the step");
        // 59 units over a 60 s window, and a counter that starts at zero cannot have been
        // running before that, so no extrapolation to the left: 59/60.
        assert!((value - 59.0 / 60.0).abs() < 1e-9, "{value}");

        let increase = compute(
            (0..60)
                .map(|index| ((index + 1) as i64 * SECOND, index as f64))
                .collect(),
            vec![60 * SECOND],
            60 * SECOND,
            Extrapolation::Increase,
        );
        let (_, value) = increase[0];
        assert!((value - 59.0).abs() < 1e-9, "{value}");
    }

    #[test]
    fn a_counter_reset_is_added_back() {
        // 0..29 then down to 5: the increase is 5 + 29, because the counter restarted.
        let mut samples: Vec<(i64, f64)> = (0..30)
            .map(|index| ((index + 1) as i64 * SECOND, index as f64))
            .collect();
        samples.push((31 * SECOND, 5.0));
        let rows = compute(samples, vec![31 * SECOND], 31 * SECOND, Extrapolation::Increase);
        let (_, value) = rows[0];
        assert!((value - 34.0).abs() < 1e-6, "{value}");
    }

    #[test]
    fn a_window_with_one_point_has_no_value_rather_than_zero() {
        // The criterion: not enough data is not "the counter did not move".
        let rows = compute(
            vec![(10 * SECOND, 7.0)],
            vec![10 * SECOND],
            5 * SECOND,
            Extrapolation::Rate,
        );
        assert!(rows.is_empty(), "{rows:?}");
    }

    #[test]
    fn a_gauge_delta_does_not_treat_drops_as_resets() {
        // The same data as the counter case: `delta` reports the fall, `increase` does not.
        let samples = vec![(SECOND, 10.0), (2 * SECOND, 4.0), (3 * SECOND, 7.0)];
        let rows = compute(samples, vec![3 * SECOND], 5 * SECOND, Extrapolation::Delta);
        let (_, value) = rows[0];
        // -3 with the window's left extrapolation applied: the series began 3 s into a 5 s
        // window with 1 s between samples, so half an interval is added.
        assert!((value - (-3.75)).abs() < 1e-9, "{value}");
    }

    #[test]
    fn an_instant_rate_uses_only_the_last_two_points() {
        let samples = vec![
            (SECOND, 0.0),
            (2 * SECOND, 100.0),
            (3 * SECOND, 110.0),
        ];
        let rows = compute(samples, vec![3 * SECOND], 5 * SECOND, Extrapolation::InstantRate);
        let (_, value) = rows[0];
        assert!((value - 10.0).abs() < 1e-6, "{value}, not 55");
    }

    #[test]
    fn every_step_gets_its_own_window() {
        // A flat first minute and a rising second: if a step reused the previous window the
        // two answers would look alike.
        let mut samples: Vec<(i64, f64)> = (1..=60).map(|second| (second * SECOND, 1.0)).collect();
        samples.extend((61..=120).map(|second| (second * SECOND, 1.0 + (second - 60) as f64)));

        let rows = compute(
            samples,
            vec![60 * SECOND, 90 * SECOND, 120 * SECOND],
            60 * SECOND,
            Extrapolation::Increase,
        );
        assert_eq!(rows.len(), 3);
        let values: Vec<f64> = rows.iter().map(|(_, value)| *value).collect();
        assert!(values[0].abs() < 1e-6, "a flat minute has no increase: {values:?}");
        assert!(
            (values[1] - 31.0).abs() < 1.5,
            "the second window rises: {values:?}"
        );
        assert!(
            (values[2] - 60.0).abs() < 1.5,
            "the third window rises for a full minute: {values:?}"
        );
    }

    #[test]
    fn a_negative_range_is_a_semantic_error() {
        let cursor = FakeCursor {
            series: vec![series("x", vec![(0, 1.0)])],
            index: 0,
        };
        let scan = Box::new(ScanOperator::new(cursor, "scan(x)", 0, 1));
        let window = Box::new(RangeWindow::new(scan, vec![0], SECOND).expect("window"));
        let error = match Extrapolate::new(window, Extrapolation::Rate, -1) {
            Ok(_) => panic!("a negative range must be refused"),
            Err(error) => error,
        };
        assert_eq!(error.category(), crate::error::Category::Semantic, "{error}");
    }

    #[test]
    fn the_operator_names_itself_after_the_function_it_computes() {
        let cursor = FakeCursor {
            series: vec![series("x", vec![(0, 1.0)])],
            index: 0,
        };
        let scan = Box::new(ScanOperator::new(cursor, "scan(x)", 0, 1));
        let window = Box::new(RangeWindow::new(scan, vec![0], SECOND).expect("window"));
        let operator = Extrapolate::new(window, Extrapolation::InstantDelta, SECOND).expect("op");
        assert_eq!(operator.name(), "idelta");
    }
}
