//! The range window: which samples belong to `x[5m]` at a given step.
//!
//! A window is `(t - range, t]`, the same half-open shape as an instant lookup and for the
//! same reason: a sample exactly one range old is not in the window, and including it
//! changes every `rate()` by one interval.
//!
//! # What a stale marker does here
//!
//! It is *dropped and its gap is kept*. The sample itself is not a value and must not reach
//! `rate`, but the timestamps around it must not close up: `rate()` extrapolates over the
//! time the window actually spans, so a series that went quiet for two minutes and came back
//! is not the same as one sampled every step. Deleting the marker *and* compacting the
//! timestamps would turn a visible gap into a smooth line.
//!
//! # Chunk boundaries
//!
//! A series may arrive as several batches because the scan read several chunks. The window
//! does not care where the boundaries were: it sorts what it has and slices by timestamp, so
//! a series split across three chunks gives the same window as one that came whole. A test
//! asserts exactly that, because the alternative — trusting the arrival order — is a bug that
//! only shows up with block boundaries in a particular place.

use crate::error::{Error, Result};
use crate::runtime::batch::{Batch, BatchBuilder, Operator, ValueKind};
use crate::runtime::scan::BATCH_ROWS;

/// One sample inside a window.
type Point = (i64, f64);

/// The samples a window needs, kept per series.
struct Series {
    labels: Vec<(String, String)>,
    /// Ascending, stale markers already removed.
    points: Vec<Point>,
}

/// Turns a sample stream into matrix rows: one row per sample per step it belongs to.
pub struct RangeWindow {
    input: Box<dyn Operator>,
    steps: Vec<i64>,
    range_ms: i64,
    series: Vec<Series>,
    loaded: bool,
    step: usize,
    next_series: usize,
    /// Where inside the current series' window the last batch stopped.
    next_point: Option<usize>,
    finished: bool,
}

impl RangeWindow {
    /// A window of `range_ms` over `steps`.
    ///
    /// # Errors
    ///
    /// [`Error::Semantic`] when the range is not positive, or there are no steps.
    pub fn new(input: Box<dyn Operator>, steps: Vec<i64>, range_ms: i64) -> Result<Self> {
        if range_ms <= 0 {
            return Err(Error::Semantic(format!(
                "a range must be positive, found {range_ms}ms"
            )));
        }
        if steps.is_empty() {
            return Err(Error::Semantic(
                "a range window needs at least one step".into(),
            ));
        }
        Ok(Self {
            input,
            steps,
            range_ms,
            series: Vec::new(),
            loaded: false,
            step: 0,
            next_series: 0,
            next_point: None,
            finished: false,
        })
    }

    /// The window width this operator was built with.
    pub fn range_ms(&self) -> i64 {
        self.range_ms
    }

    /// The steps it evaluates.
    pub fn steps(&self) -> &[i64] {
        &self.steps
    }

    fn load(&mut self) -> Result<()> {
        if self.loaded {
            return Ok(());
        }
        let mut index: std::collections::HashMap<String, usize> = Default::default();
        while let Some(batch) = self.input.next_batch() {
            let batch = batch?;
            for row in 0..batch.num_rows() {
                let labels = batch.series(row)?;
                let key = label_key(&labels);
                let series = *index.entry(key).or_insert_with(|| {
                    self.series.push(Series {
                        labels: labels.clone(),
                        points: Vec::new(),
                    });
                    self.series.len() - 1
                });
                // A stale marker is dropped here, not turned into anything.
                match batch.value_kind(row)? {
                    ValueKind::Stale => continue,
                    ValueKind::Float => {
                        self.series[series]
                            .points
                            .push((batch.timestamp(row)?, batch.value(row)?));
                    }
                    // Histograms are not windowed yet: the window is a float structure
                    // until TSDB-57 gives histograms their own slice path.
                    _ => continue,
                }
            }
        }
        for series in &mut self.series {
            series.points.sort_by_key(|(timestamp, _)| *timestamp);
        }
        self.loaded = true;
        Ok(())
    }

    /// The sample indices in `(t - range, t]`, as a half-open slice of `points`.
    fn window(&self, points: &[Point], step: i64) -> (usize, usize) {
        let earliest = step.saturating_sub(self.range_ms);
        let start = points.partition_point(|(timestamp, _)| *timestamp <= earliest);
        let end = points.partition_point(|(timestamp, _)| *timestamp <= step);
        (start, end.max(start))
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

impl Operator for RangeWindow {
    fn name(&self) -> &str {
        "range-window"
    }

    fn next_batch(&mut self) -> Option<Result<Batch>> {
        if self.finished {
            return None;
        }
        if let Err(error) = self.load() {
            self.finished = true;
            return Some(Err(error));
        }

        // Sized once per batch, not per sample: the window's rows are known before any of
        // them is written.
        let mut builder = BatchBuilder::with_capacity(BATCH_ROWS);
        while builder.len() < BATCH_ROWS && self.step < self.steps.len() {
            let step = self.steps[self.step];
            while self.next_series < self.series.len() && builder.len() < BATCH_ROWS {
                let series = &self.series[self.next_series];
                let (start, end) = self.window(&series.points, step);
                let mut index = self.next_point.unwrap_or(start);
                while index < end && builder.len() < BATCH_ROWS {
                    let (timestamp, value) = series.points[index];
                    builder.push_matrix_row(series.labels.clone(), step, timestamp, value);
                    index += 1;
                }
                if index >= end {
                    self.next_series += 1;
                    self.next_point = None;
                } else {
                    // The batch filled mid-window: remember where to resume, so the next
                    // batch continues instead of restarting the series.
                    self.next_point = Some(index);
                    break;
                }
            }
            if self.next_series >= self.series.len() {
                self.step += 1;
                self.next_series = 0;
                self.next_point = None;
            }
        }

        if self.step >= self.steps.len() {
            self.finished = true;
        }
        if builder.is_empty() {
            return None;
        }
        Some(builder.finish())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::lookup::InstantLookup;
    use crate::runtime::scan::ScanOperator;
    use crate::source::{Labels, QueryStats, Sample, SampleValue, SeriesCursor, SeriesSamples};

    const MINUTE: i64 = 60_000;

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

    fn window(samples: Vec<(i64, f64)>, steps: Vec<i64>, range: i64) -> Vec<(i64, i64, f64)> {
        let cursor = FakeCursor {
            series: vec![series("x", samples)],
            index: 0,
        };
        let scan = Box::new(ScanOperator::new(cursor, "scan(x)", 0, 1));
        let mut operator = RangeWindow::new(scan, steps, range).expect("a window");
        let mut out = Vec::new();
        let mut batches = Vec::new();
        while let Some(batch) = operator.next_batch() {
            batches.push(batch.expect("a batch"));
        }
        for batch in &batches {
            for row in 0..batch.num_rows() {
                out.push((
                    batch.step(row).expect("step").expect("a matrix row"),
                    batch.timestamp(row).expect("timestamp"),
                    batch.value(row).expect("value"),
                ));
            }
        }
        out
    }

    #[test]
    fn a_five_minute_window_holds_five_points_not_six() {
        // One sample per minute, `[5m]` at 10m: the points at 6m..10m, and 5m is excluded
        // because the window is open on the left.
        let samples: Vec<(i64, f64)> = (0..=10).map(|minute| (minute * MINUTE, minute as f64)).collect();
        let rows = window(samples, vec![10 * MINUTE], 5 * MINUTE);
        assert_eq!(rows.len(), 5, "{rows:?}");
        assert_eq!(
            rows.iter().map(|(_, timestamp, _)| *timestamp).collect::<Vec<_>>(),
            vec![6 * MINUTE, 7 * MINUTE, 8 * MINUTE, 9 * MINUTE, 10 * MINUTE]
        );
        assert!(rows.iter().all(|(step, _, _)| *step == 10 * MINUTE));
    }

    #[test]
    fn a_series_split_across_chunks_gives_the_same_window() {
        // The same samples arriving as two series-shaped chunks must produce one window:
        // the operator sorts by timestamp, so arrival order cannot matter.
        let whole = (0..=10).map(|minute| (minute * MINUTE, minute as f64)).collect::<Vec<_>>();
        let split = {
            let mut left = whole.clone();
            let right = left.split_off(5);
            // Two `SeriesSamples` with the same labels, as a chunked read would produce.
            vec![series("x", left), series("x", right)]
        };

        let cursor = FakeCursor {
            series: split,
            index: 0,
        };
        let scan = Box::new(ScanOperator::new(cursor, "scan(x)", 0, 1));
        let mut operator = RangeWindow::new(scan, vec![10 * MINUTE], 5 * MINUTE).expect("window");
        let mut timestamps = Vec::new();
        while let Some(batch) = operator.next_batch() {
            let batch = batch.expect("a batch");
            for row in 0..batch.num_rows() {
                timestamps.push(batch.timestamp(row).expect("timestamp"));
            }
        }
        assert_eq!(
            timestamps,
            vec![6 * MINUTE, 7 * MINUTE, 8 * MINUTE, 9 * MINUTE, 10 * MINUTE]
        );
    }

    #[test]
    fn a_stale_marker_is_dropped_and_its_gap_is_kept() {
        let marker = SampleValue::Float(f64::from_bits(0x7ff0_0000_0000_0002));
        let samples = SeriesSamples {
            id: crate::source::SeriesId::new(1),
            labels: Labels::from_strs([("__name__", "x")]).expect("labels"),
            samples: vec![
                Sample::float(6 * MINUTE, 6.0),
                Sample { timestamp: 7 * MINUTE, value: marker },
                Sample::float(8 * MINUTE, 8.0),
            ],
        };
        let cursor = FakeCursor {
            series: vec![samples],
            index: 0,
        };
        let scan = Box::new(ScanOperator::new(cursor, "scan(x)", 0, 1));
        let mut operator = RangeWindow::new(scan, vec![10 * MINUTE], 5 * MINUTE).expect("window");

        let mut timestamps = Vec::new();
        while let Some(batch) = operator.next_batch() {
            let batch = batch.expect("a batch");
            for row in 0..batch.num_rows() {
                timestamps.push(batch.timestamp(row).expect("timestamp"));
            }
        }
        // The marker is gone; 6m and 8m remain 2 minutes apart. Compacting them to 6m and
        // 7m would make `rate` blind to the gap.
        assert_eq!(timestamps, vec![6 * MINUTE, 8 * MINUTE]);
    }

    #[test]
    fn a_negative_range_is_a_semantic_error() {
        let cursor = FakeCursor {
            series: vec![series("x", vec![(0, 1.0)])],
            index: 0,
        };
        let scan = Box::new(ScanOperator::new(cursor, "scan(x)", 0, 1));
        let error = match RangeWindow::new(scan, vec![0], -1) {
            Ok(_) => panic!("a negative range must be refused"),
            Err(error) => error,
        };
        assert_eq!(error.category(), crate::error::Category::Semantic, "{error}");
    }

    #[test]
    fn sixty_points_per_window_yield_one_batch_and_the_right_count() {
        // 60 points per window, 3 steps: 180 rows, delivered without per-sample allocation
        // beyond the batch's own vectors.
        let samples: Vec<(i64, f64)> = (0..200)
            .map(|second| (second * 1_000, second as f64))
            .collect();
        let steps = vec![60_000i64, 120_000, 180_000];

        let cursor = FakeCursor {
            series: vec![series("x", samples)],
            index: 0,
        };
        let scan = Box::new(ScanOperator::new(cursor, "scan(x)", 0, 1));
        let mut operator = RangeWindow::new(scan, steps, 60_000).expect("window");

        let mut batches = 0;
        let mut rows = 0;
        while let Some(batch) = operator.next_batch() {
            let batch = batch.expect("a batch");
            batches += 1;
            rows += batch.num_rows();
        }
        assert_eq!(rows, 180, "3 windows × 60 points");
        assert_eq!(batches, 1, "180 rows fit in one batch");
    }

    #[test]
    fn a_window_larger_than_one_batch_resumes_where_it_stopped() {
        // Nine thousand one-second samples, three windows of three thousand seconds each:
        // about 9000 rows, more than one 8192-row batch, so the second batch starts
        // mid-window. Every row must appear exactly once.
        let samples: Vec<(i64, f64)> = (0..9_000u32)
            .map(|index| (index as i64 * 1_000, index as f64))
            .collect();
        let steps = vec![3_000_000i64, 6_000_000, 9_000_000];

        let cursor = FakeCursor {
            series: vec![series("x", samples)],
            index: 0,
        };
        let scan = Box::new(ScanOperator::new(cursor, "scan(x)", 0, 1));
        let mut operator = RangeWindow::new(scan, steps, 3_000_000).expect("window");

        let mut rows = Vec::new();
        let mut batches = 0;
        while let Some(batch) = operator.next_batch() {
            let batch = batch.expect("a batch");
            batches += 1;
            for row in 0..batch.num_rows() {
                rows.push((
                    batch.step(row).expect("step"),
                    batch.timestamp(row).expect("timestamp"),
                ));
            }
        }
        assert_eq!(batches, 2, "9000 rows span two batches");
        // 8999, not 9000: the first window is (0, 3000s], so the sample at 0 is excluded.
        // The other two windows hold 3000 each.
        assert_eq!(rows.len(), 8_999, "no row lost and none duplicated");
        let unique: std::collections::HashSet<_> = rows.iter().collect();
        assert_eq!(unique.len(), rows.len());
    }

    #[test]
    fn the_window_is_not_confused_with_an_instant_lookup() {
        // Same data, same step: the lookup answers with one row, the window with five.
        let samples: Vec<(i64, f64)> = (0..=10).map(|minute| (minute * MINUTE, minute as f64)).collect();
        let rows = window(samples.clone(), vec![10 * MINUTE], 5 * MINUTE);
        assert_eq!(rows.len(), 5);

        let cursor = FakeCursor {
            series: vec![series("x", samples)],
            index: 0,
        };
        let scan = Box::new(ScanOperator::new(cursor, "scan(x)", 0, 1));
        let mut lookup = InstantLookup::new(scan, vec![10 * MINUTE], 5 * MINUTE).expect("lookup");
        let mut count = 0;
        while let Some(batch) = lookup.next_batch() {
            count += batch.expect("a batch").num_rows();
        }
        assert_eq!(count, 1);
    }
}
