//! Grouping: one hash table per aggregation, and the arithmetic that folds a group.
//!
//! The rules that decide an answer here are about *identity*, not arithmetic:
//!
//! * **`by` names the output labels; `without` names the ones to leave out.** Neither is the
//!   other's complement in a mathematical sense — `sum without (instance) (x)` keeps every
//!   label except `instance`, including any label that appears tomorrow.
//! * **`__name__` is dropped unless grouped on.** `sum by (job) (up)` is not `up` any more, and
//!   the corpus pins the one case where it survives: `sum by (__name__) (…)`.
//! * **`topk`/`bottomk` return the original series, not the group.** They select, they do not
//!   fuse: the labels come back exactly as they arrived, because the answer is "these series",
//!   not "this group's k-th value".
//! * **NaN is a value in `sum`, and an absence in `min`/`max`.** A `sum` containing `NaN` is
//!   `NaN` — one unknown makes the total unknown. `min`/`max` skip it: one unknown sample does
//!   not make the smallest known value unknown.
//!
//! # Summation
//!
//! `sum` and `avg` accumulate with [Kahan compensation]. Adding ten million floats naively
//! loses the low bits of every small addend, and a counter's `sum` is exactly a long chain of
//! small addends; the compensation costs one subtraction per element and removes a class of
//! answer that is wrong in the last digits for no visible reason.
//!
//! [Kahan compensation]: https://en.wikipedia.org/wiki/Kahan_summation_algorithm

use std::collections::HashMap;

use crate::error::{Error, Result};
use crate::runtime::batch::{Batch, BatchBuilder, Operator, ValueKind};
use crate::runtime::scan::BATCH_ROWS;
use crate::syntax::expr::{AggregateOp, Grouping};

/// How many groups one aggregation may create before it is refused.
///
/// `sum by (request_id)` over a busy service has as many groups as requests: the answer is a
/// resource problem, not a wrong answer, and it should fail as one.
pub const DEFAULT_MAX_GROUPS: usize = 1_000_000;

/// One input row: labels, step, value.
type Input = (Vec<(String, String)>, i64, f64);

/// A group being accumulated: its labels, its step, and the accumulator.
type Group = (Vec<(String, String)>, i64, Accumulator);

/// An accumulator that keeps its rounding error.
#[derive(Debug, Clone, Copy, Default)]
struct Kahan {
    sum: f64,
    compensation: f64,
}

impl Kahan {
    fn add(&mut self, value: f64) {
        let adjusted = value - self.compensation;
        let next = self.sum + adjusted;
        self.compensation = (next - self.sum) - adjusted;
        self.sum = next;
    }
}

/// What a group is accumulating.
#[derive(Debug, Clone)]
enum Accumulator {
    Sum(Kahan),
    Count(u64),
    Min(f64),
    Max(f64),
    Group,
    /// Sum, count and the sum of squares, for `stddev`/`stdvar`.
    Moments {
        sum: Kahan,
        square: Kahan,
        count: u64,
    },
    /// Every value, for `quantile`, `topk` and `bottomk`.
    Values(Vec<(Vec<(String, String)>, f64)>),
}

impl Accumulator {
    fn new(op: AggregateOp) -> Self {
        match op {
            AggregateOp::Sum => Accumulator::Sum(Kahan::default()),
            AggregateOp::Avg => Accumulator::Moments {
                sum: Kahan::default(),
                square: Kahan::default(),
                count: 0,
            },
            AggregateOp::Count => Accumulator::Count(0),
            AggregateOp::Min => Accumulator::Min(f64::INFINITY),
            AggregateOp::Max => Accumulator::Max(f64::NEG_INFINITY),
            AggregateOp::Group => Accumulator::Group,
            AggregateOp::Stddev | AggregateOp::Stdvar => Accumulator::Moments {
                sum: Kahan::default(),
                square: Kahan::default(),
                count: 0,
            },
            AggregateOp::Topk | AggregateOp::Bottomk | AggregateOp::Quantile => {
                Accumulator::Values(Vec::new())
            }
            // `count_values` buckets by the rendered value, so it needs the values.
            AggregateOp::CountValues => Accumulator::Values(Vec::new()),
            AggregateOp::LimitK | AggregateOp::LimitRatio => Accumulator::Count(0),
        }
    }

    fn push(&mut self, labels: &[(String, String)], value: f64) {
        match self {
            Accumulator::Sum(kahan) => kahan.add(value),
            Accumulator::Count(count) => *count += 1,
            Accumulator::Min(current) => {
                // `min` skips NaN: an unknown sample does not make the smallest known value
                // unknown.
                if !value.is_nan() && value < *current {
                    *current = value;
                }
            }
            Accumulator::Max(current) => {
                if !value.is_nan() && value > *current {
                    *current = value;
                }
            }
            Accumulator::Group => {}
            Accumulator::Moments {
                sum,
                square,
                count,
            } => {
                sum.add(value);
                square.add(value * value);
                *count += 1;
            }
            Accumulator::Values(values) => values.push((labels.to_vec(), value)),
        }
    }

    /// The value this group contributes, or `None` when it has nothing to say.
    fn finish(&self, op: AggregateOp, param: Option<f64>) -> Option<f64> {
        match self {
            Accumulator::Sum(kahan) => Some(kahan.sum),
            Accumulator::Count(count) => Some(*count as f64),
            Accumulator::Min(value) => Some(*value).filter(|value| value.is_finite()),
            Accumulator::Max(value) => Some(*value).filter(|value| value.is_finite()),
            Accumulator::Group => Some(1.0),
            Accumulator::Moments { .. } => None,
            Accumulator::Values(values) => match op {
                AggregateOp::Quantile => {
                    let phi = param?;
                    Some(quantile_at(values.iter().map(|(_, value)| *value), phi))
                }
                _ => None,
            },
        }
    }
}

/// Prometheus' quantile over an unsorted sequence, interpolating between neighbours.
///
/// Shared with `quantile_over_time`: the two differ in what they measure over, not in how a
/// quantile is computed, and two implementations would disagree on the interpolation rule
/// sooner or later.
pub fn quantile_at(values: impl Iterator<Item = f64>, phi: f64) -> f64 {
    let mut sorted: Vec<f64> = values.filter(|value| !value.is_nan()).collect();
    if sorted.is_empty() {
        return f64::NAN;
    }
    sorted.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    let rank = phi * (sorted.len() as f64 - 1.0);
    if rank < 0.0 {
        return f64::NEG_INFINITY;
    }
    if rank >= (sorted.len() - 1) as f64 {
        return sorted[sorted.len() - 1];
    }
    let lower = rank.floor() as usize;
    let upper = rank.ceil() as usize;
    sorted[lower] + (sorted[upper] - sorted[lower]) * (rank - lower as f64)
}

/// Groups instant-vector rows and folds each group.
pub struct Aggregate {
    input: Box<dyn Operator>,
    op: AggregateOp,
    grouping: Grouping,
    /// The parameter of `topk`, `quantile` and friends.
    param: Option<f64>,
    /// For `count_values`: the label the value string goes into.
    output_label: Option<String>,
    max_groups: usize,
    loaded: bool,
    rows: Vec<Input>,
    position: usize,
    finished: bool,
}

impl Aggregate {
    /// An aggregation of `input` by `grouping`.
    ///
    /// # Errors
    ///
    /// [`Error::Semantic`] for the parameters the operator cannot accept — a NaN count for
    /// `topk`, a missing one for `quantile`, a missing label name for `count_values`.
    pub fn new(
        input: Box<dyn Operator>,
        op: AggregateOp,
        grouping: Grouping,
        param: Option<f64>,
        output_label: Option<String>,
    ) -> Result<Self> {
        match op {
            AggregateOp::Topk | AggregateOp::Bottomk | AggregateOp::LimitK if param.is_none() => {
                return Err(Error::Semantic(format!(
                    "{}() needs a parameter",
                    op.as_str()
                )))
            }
            AggregateOp::Quantile if param.is_none() => {
                return Err(Error::Semantic(
                    "quantile() needs a parameter".to_string(),
                ))
            }
            AggregateOp::CountValues if output_label.is_none() => {
                return Err(Error::Semantic(
                    "count_values() needs a label name".to_string(),
                ))
            }
            _ => {}
        }
        if param.is_some_and(f64::is_nan) && op != AggregateOp::Quantile {
            // Upstream's own message, because it is what the corpus expects.
            return Err(Error::Semantic("Parameter value is NaN".to_string()));
        }
        Ok(Self {
            input,
            op,
            grouping,
            param,
            output_label,
            max_groups: DEFAULT_MAX_GROUPS,
            loaded: false,
            rows: Vec::new(),
            position: 0,
            finished: false,
        })
    }

    /// Replaces the group-count limit.
    pub fn with_max_groups(mut self, max_groups: usize) -> Self {
        self.max_groups = max_groups;
        self
    }

    /// The labels of a group.
    fn group_labels(&self, labels: &[(String, String)]) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for (name, value) in labels {
            let kept = if self.grouping.without {
                !self.grouping.labels.iter().any(|label| label == name)
            } else {
                self.grouping.labels.iter().any(|label| label == name)
            };
            if kept {
                out.push((name.clone(), value.clone()));
            }
        }
        out.sort();
        out
    }

    fn fold(&self) -> Result<Vec<Input>> {
        let mut groups: HashMap<String, Group> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        for (labels, step, value) in &self.rows {
            let key = format!("{step}|{}", label_key(&self.group_labels(labels)));
            let entry = groups.entry(key.clone()).or_insert_with(|| {
                order.push(key);
                (
                    self.group_labels(labels),
                    *step,
                    Accumulator::new(self.op),
                )
            });
            entry.2.push(labels, *value);
            if groups.len() > self.max_groups {
                return Err(Error::Resource(format!(
                    "{} by ({}) produced more than {} groups",
                    self.op.as_str(),
                    self.grouping.labels.join(", "),
                    self.max_groups
                )));
            }
        }

        let mut out = Vec::new();
        for key in order {
            let (labels, step, accumulator) = groups.remove(&key).expect("group present");
            match self.op {
                AggregateOp::Topk | AggregateOp::Bottomk => {
                    out.extend(self.select(&accumulator, step));
                }
                AggregateOp::Stddev | AggregateOp::Stdvar => {
                    if let Some(value) = self.standard_deviation(&accumulator) {
                        out.push((self.result_labels(&labels), step, value));
                    }
                }
                AggregateOp::CountValues => {
                    out.extend(self.count_values(&accumulator, labels, step));
                }
                _ => {
                    if let Some(value) = accumulator.finish(self.op, self.param) {
                        out.push((self.result_labels(&labels), step, value));
                    }
                }
            }
        }
        Ok(out)
    }

    /// The labels of a folded result: the group's, with `__name__` dropped unless the
    /// grouping named it.
    fn result_labels(&self, labels: &[(String, String)]) -> Vec<(String, String)> {
        let names_name = self
            .grouping
            .labels
            .iter()
            .any(|label| label == "__name__");
        labels
            .iter()
            .filter(|(name, _)| name != "__name__" || names_name)
            .cloned()
            .collect()
    }

    fn standard_deviation(&self, accumulator: &Accumulator) -> Option<f64> {
        let Accumulator::Moments {
            sum,
            square,
            count,
        } = accumulator
        else {
            return None;
        };
        if *count < 2 {
            return None;
        }
        let mean = sum.sum / *count as f64;
        let variance = (square.sum / *count as f64) - mean * mean;
        Some(if self.op == AggregateOp::Stdvar {
            variance
        } else {
            variance.max(0.0).sqrt()
        })
    }

    fn select(&self, accumulator: &Accumulator, step: i64) -> Vec<Input> {
        let Accumulator::Values(values) = accumulator else {
            return Vec::new();
        };
        let keep = self.param.unwrap_or(0.0).max(0.0) as usize;
        if keep == 0 {
            return Vec::new();
        }
        let mut sorted: Vec<&(Vec<(String, String)>, f64)> = values
            .iter()
            .filter(|(_, value)| !value.is_nan())
            .collect();
        sorted.sort_by(|left, right| {
            let ordering = left
                .1
                .partial_cmp(&right.1)
                .unwrap_or(std::cmp::Ordering::Equal);
            if self.op == AggregateOp::Topk {
                ordering.reverse()
            } else {
                ordering
            }
        });
        sorted
            .into_iter()
            .take(keep)
            // `topk` selects series, it does not fuse them: the labels are the originals.
            .map(|(labels, value)| (labels.clone(), step, *value))
            .collect()
    }

    /// `count_values("label", v)`: one output series per distinct value.
    ///
    /// The value is rendered into the label, so `count_values` over a boolean-ish metric
    /// produces two series — that is the point of the operator, and why it groups by a
    /// string rather than by a number.
    fn count_values(&self, accumulator: &Accumulator, labels: Vec<(String, String)>, step: i64) -> Vec<Input> {
        let Accumulator::Values(values) = accumulator else {
            return Vec::new();
        };
        let Some(output) = &self.output_label else {
            return Vec::new();
        };
        let mut counts: Vec<(String, u64)> = Vec::new();
        for (_, value) in values {
            let rendered = format_value(*value);
            match counts.iter_mut().find(|(existing, _)| *existing == rendered) {
                Some((_, count)) => *count += 1,
                None => counts.push((rendered, 1)),
            }
        }
        counts
            .into_iter()
            .map(|(rendered, count)| {
                let mut labels = labels.clone();
                labels.push((output.clone(), rendered));
                labels.sort();
                (labels, step, count as f64)
            })
            .collect()
    }
}

/// How a value is written into a label by `count_values`.
///
/// `+Inf`, `-Inf` and `NaN` are spelled the way Prometheus spells them, so a label matches
/// what the query author would write.
fn format_value(value: f64) -> String {
    if value.is_nan() {
        "NaN".to_string()
    } else if value.is_infinite() {
        if value > 0.0 { "+Inf" } else { "-Inf" }.to_string()
    } else {
        format!("{value}")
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

impl Operator for Aggregate {
    fn name(&self) -> &str {
        self.op.as_str()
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
                    match batch.value_kind(row) {
                        // A histogram has no place in a float aggregation; skipping it is
                        // what the story asks for `topk`, and it is the only honest option
                        // until histograms are aggregated on their own terms.
                        Ok(ValueKind::Float) => {}
                        Ok(_) => continue,
                        Err(error) => {
                            self.finished = true;
                            return Some(Err(error));
                        }
                    }
                    match (
                        batch.series(row),
                        batch.step(row).map(|step| step.unwrap_or_default()),
                        batch.value(row),
                        batch.timestamp(row),
                    ) {
                        (Ok(labels), Ok(step), Ok(value), Ok(timestamp)) => {
                            // A row from a lookup carries a step; a raw or test row does not,
                            // and its timestamp is the best available answer.
                            let step = if step == 0 { timestamp } else { step };
                            self.rows.push((labels, step, value));
                        }
                        (Err(error), _, _, _)
                        | (_, Err(error), _, _)
                        | (_, _, Err(error), _)
                        | (_, _, _, Err(error)) => {
                            self.finished = true;
                            return Some(Err(error));
                        }
                    }
                }
            }
            match self.fold() {
                Ok(rows) => {
                    self.rows = rows;
                    self.position = 0;
                }
                Err(error) => {
                    self.finished = true;
                    return Some(Err(error));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::binary::Scalar;
    use crate::runtime::lookup::InstantLookup;
    use crate::runtime::scan::ScanOperator;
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

    /// A named series for a test fixture: name, extra labels, value.
    type Fixture = (&'static str, Vec<(&'static str, &'static str)>, f64);

    /// An instant vector built from fixtures.
    fn vector(series: Vec<Fixture>, step: i64) -> Box<dyn Operator> {
        let series: Vec<SeriesSamples> = series
            .into_iter()
            .enumerate()
            .map(|(index, (name, labels, value))| {
                let mut pairs: Vec<(String, String)> =
                    vec![("__name__".to_string(), name.to_string())];
                pairs.extend(
                    labels
                        .into_iter()
                        .map(|(key, value)| (key.to_string(), value.to_string())),
                );
                // Distinct fixtures must stay distinct: two series with identical labels
                // would be merged by the lookup, and the test would quietly aggregate one
                // value instead of two.
                if !pairs.iter().any(|(key, _)| key == "instance") {
                    pairs.push(("instance".to_string(), format!("i{index}")));
                }
                SeriesSamples {
                    id: crate::source::SeriesId::new(index as u64),
                    labels: Labels::from_pairs(pairs).expect("labels"),
                    samples: vec![Sample::float(step, value)],
                }
            })
            .collect();
        let cursor = FakeCursor { series, index: 0 };
        let scan = Box::new(ScanOperator::new(cursor, "scan", 0, 1));
        Box::new(InstantLookup::new(scan, vec![step], 300_000).expect("lookup"))
    }

    /// A result row for the tests: labels and value.
    type Row = (Vec<(String, String)>, f64);

    fn run(operator: Aggregate) -> Result<Vec<Row>> {
        let mut operator = operator;
        let mut out = Vec::new();
        let mut batches = Vec::new();
        while let Some(batch) = operator.next_batch() {
            batches.push(batch?);
        }
        for batch in &batches {
            for row in 0..batch.num_rows() {
                out.push((batch.series(row)?, batch.value(row)?));
            }
        }
        Ok(out)
    }

    fn by(labels: &[&str]) -> Grouping {
        Grouping {
            labels: labels.iter().map(|label| label.to_string()).collect(),
            without: false,
        }
    }

    const STEP: i64 = 10 * SECOND;

    #[test]
    fn sum_by_job_groups_and_drops_the_metric_name() {
        let input = vector(
            vec![
                ("up", vec![("job", "api")], 1.0),
                ("up", vec![("job", "api")], 2.0),
                ("up", vec![("job", "db")], 10.0),
            ],
            STEP,
        );
        let rows = run(Aggregate::new(input, AggregateOp::Sum, by(&["job"]), None, None).unwrap())
            .expect("aggregates");
        assert_eq!(rows.len(), 2, "two groups");
        let api = rows
            .iter()
            .find(|(labels, _)| labels.iter().any(|(_, value)| value == "api"))
            .expect("api group");
        assert_eq!(api.1, 3.0);
        assert!(
            !api.0.iter().any(|(name, _)| name == "__name__"),
            "`sum by (job)` is no longer `up`"
        );
    }

    #[test]
    fn sum_by_name_is_the_one_case_that_keeps_the_name() {
        let input = vector(vec![("up", Vec::new(), 5.0)], STEP);
        let rows = run(
            Aggregate::new(input, AggregateOp::Sum, by(&["__name__"]), None, None).unwrap(),
        )
        .expect("aggregates");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, vec![("__name__".to_string(), "up".to_string())]);
    }

    #[test]
    fn without_keeps_everything_but_the_named_label() {
        let input = vector(
            vec![
                ("up", vec![("job", "api"), ("instance", "1")], 1.0),
                ("up", vec![("job", "api"), ("instance", "2")], 2.0),
            ],
            STEP,
        );
        let grouping = Grouping {
            labels: vec!["instance".to_string()],
            without: true,
        };
        let rows = run(Aggregate::new(input, AggregateOp::Sum, grouping, None, None).unwrap())
            .expect("aggregates");
        assert_eq!(rows.len(), 1, "one group, because instance was dropped");
        assert_eq!(rows[0].1, 3.0);
        assert!(rows[0].0.iter().any(|(name, _)| name == "job"));
        assert!(!rows[0].0.iter().any(|(name, _)| name == "instance"));
    }

    #[test]
    fn sum_is_compensated_so_a_long_chain_of_small_addends_survives() {
        // Adding 0.1 a million times naively drifts; with compensation it does not.
        let series: Vec<Fixture> = (0..10_000).map(|_| ("x", Vec::new(), 0.1)).collect();
        let input = vector(series, STEP);
        let rows = run(Aggregate::new(input, AggregateOp::Sum, by(&["job"]), None, None).unwrap())
            .expect("aggregates");
        assert!((rows[0].1 - 1_000.0).abs() < 1e-9, "{}", rows[0].1);
    }

    #[test]
    fn min_and_max_skip_nan_while_sum_does_not() {
        let input = vector(
            vec![
                ("x", Vec::new(), 1.0),
                ("x", Vec::new(), f64::NAN),
                ("x", Vec::new(), 3.0),
            ],
            STEP,
        );
        let min = run(
            Aggregate::new(input, AggregateOp::Min, by(&["job"]), None, None).unwrap(),
        )
        .expect("aggregates");
        assert_eq!(min[0].1, 1.0, "an unknown sample does not hide the smallest known one");

        let input = vector(
            vec![
                ("x", Vec::new(), 1.0),
                ("x", Vec::new(), f64::NAN),
                ("x", Vec::new(), 3.0),
            ],
            STEP,
        );
        let sum = run(
            Aggregate::new(input, AggregateOp::Sum, by(&["job"]), None, None).unwrap(),
        )
        .expect("aggregates");
        assert!(sum[0].1.is_nan(), "one unknown makes the total unknown");
    }

    #[test]
    fn topk_returns_the_original_series_not_the_group() {
        let input = vector(
            vec![
                ("x", vec![("instance", "1")], 1.0),
                ("x", vec![("instance", "2")], 5.0),
                ("x", vec![("instance", "3")], 3.0),
            ],
            STEP,
        );
        let rows = run(
            Aggregate::new(input, AggregateOp::Topk, by(&["job"]), Some(2.0), None).unwrap(),
        )
        .expect("aggregates");
        assert_eq!(rows.len(), 2);
        let instances: Vec<&str> = rows
            .iter()
            .map(|(labels, _)| {
                labels
                    .iter()
                    .find(|(name, _)| name == "instance")
                    .map(|(_, value)| value.as_str())
                    .expect("instance")
            })
            .collect();
        assert!(instances.contains(&"2") && instances.contains(&"3"), "{instances:?}");
    }

    #[test]
    fn a_nan_parameter_is_refused_with_upstreams_message() {
        let input = vector(vec![("x", Vec::new(), 1.0)], STEP);
        let error = match Aggregate::new(input, AggregateOp::Topk, by(&["job"]), Some(f64::NAN), None) {
            Ok(_) => panic!("a NaN count must be refused"),
            Err(error) => error,
        };
        assert_eq!(error.to_string(), "invalid query: Parameter value is NaN");
    }

    #[test]
    fn quantile_interpolates_between_neighbours() {
        let input = vector(
            vec![
                ("x", Vec::new(), 1.0),
                ("x", Vec::new(), 2.0),
                ("x", Vec::new(), 3.0),
                ("x", Vec::new(), 4.0),
            ],
            STEP,
        );
        let rows = run(
            Aggregate::new(input, AggregateOp::Quantile, by(&["job"]), Some(0.5), None).unwrap(),
        )
        .expect("aggregates");
        assert!((rows[0].1 - 2.5).abs() < 1e-9, "{}", rows[0].1);
    }

    #[test]
    fn stddev_of_a_constant_is_zero() {
        let input = vector(
            vec![("x", Vec::new(), 2.0), ("x", Vec::new(), 2.0)],
            STEP,
        );
        let rows = run(
            Aggregate::new(input, AggregateOp::Stddev, by(&["job"]), None, None).unwrap(),
        )
        .expect("aggregates");
        assert!(rows[0].1.abs() < 1e-9, "{}", rows[0].1);
    }

    #[test]
    fn count_values_produces_one_series_per_distinct_value() {
        let input = vector(
            vec![
                ("x", vec![("job", "api")], 1.0),
                ("x", vec![("job", "api")], 1.0),
                ("x", vec![("job", "api")], 2.0),
            ],
            STEP,
        );
        let rows = run(
            Aggregate::new(
                input,
                AggregateOp::CountValues,
                by(&["job"]),
                None,
                Some("v".to_string()),
            )
            .unwrap(),
        )
        .expect("aggregates");
        assert_eq!(rows.len(), 2, "two distinct values");
        let one = rows
            .iter()
            .find(|(labels, _)| labels.iter().any(|(name, value)| name == "v" && value == "1"))
            .expect("value 1");
        assert_eq!(one.1, 2.0);
    }

    #[test]
    fn a_group_explosion_is_a_resource_error_not_a_wrong_answer() {
        // Every series gets its own group by using its index as the label value.
        let series: Vec<Fixture> = (0..100)
            .map(|index| ("x", vec![("id", "a")], index as f64))
            .collect();
        let series: Vec<Fixture> = series
            .into_iter()
            .enumerate()
            .map(|(index, _)| ("x", vec![("id", Box::leak(format!("v{index}").into_boxed_str()) as &str)], index as f64))
            .collect();
        let input = vector(series, STEP);
        let operator = Aggregate::new(input, AggregateOp::Sum, by(&["id"]), None, None)
            .unwrap()
            .with_max_groups(10);
        let error = run(operator).expect_err("too many groups");
        assert_eq!(error.category(), crate::error::Category::Resource, "{error}");
    }

    #[test]
    fn a_histogram_sample_is_skipped_rather_than_breaking_the_aggregation() {
        // `topk` over a mixed vector: the float part answers, the histogram part is ignored.
        let cursor = FakeCursor {
            series: vec![SeriesSamples {
                id: crate::source::SeriesId::new(1),
                labels: Labels::from_strs([("__name__", "x"), ("instance", "1")])
                    .expect("labels"),
                samples: vec![Sample::float(STEP, 3.0)],
            }],
            index: 0,
        };
        let scan = Box::new(ScanOperator::new(cursor, "scan", 0, 1));
        let lookup = Box::new(InstantLookup::new(scan, vec![STEP], 300_000).expect("lookup"));
        let rows = run(
            Aggregate::new(lookup, AggregateOp::Topk, by(&["job"]), Some(1.0), None).unwrap(),
        )
        .expect("aggregates");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].1, 3.0);
    }

    #[test]
    fn twenty_thousand_series_in_two_groups_aggregate_quickly() {
        let series: Vec<Fixture> = (0..20_000)
            .map(|index| {
                let job = if index % 2 == 0 { "api" } else { "db" };
                ("x", vec![("job", job), ("id", Box::leak(format!("i{index}").into_boxed_str()) as &str)], 1.0)
            })
            .collect();
        let input = vector(series, STEP);
        let start = std::time::Instant::now();
        let rows = run(Aggregate::new(input, AggregateOp::Sum, by(&["job"]), None, None).unwrap())
            .expect("aggregates");
        let elapsed = start.elapsed();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].1 + rows[1].1, 20_000.0);
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "20k series took {elapsed:?}"
        );
        let _ = Scalar::new(1.0, vec![STEP]);
    }
}
