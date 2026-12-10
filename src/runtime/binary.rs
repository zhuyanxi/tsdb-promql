//! Binary and set operators over instant vectors.
//!
//! This is where "two series are the same series" is decided, and every rule below is one a
//! query author relies on without seeing it:
//!
//! * **matching keys.** `on(...)` matches on exactly those labels; `ignoring(...)` matches on
//!   everything else; neither matches on everything except `__name__`. The default is the
//!   third, which is why `a / b` does not try to divide two different metrics that happen to
//!   share every label but the name.
//! * **cardinality.** A one-to-one match demands one series per key on both sides. When one
//!   side is allowed to be many (`group_left`/`group_right`), the *other* side must still be
//!   unique — otherwise the answer would depend on iteration order, and the crate refuses
//!   rather than picks.
//! * **labels of the result.** `on(...)` reduces the result to the matched labels, because
//!   the others are not part of the match and keeping them would let two different answers
//!   claim the same identity. `ignoring(...)` keeps the left side's labels. A comparison
//!   without `bool` keeps the left series as it was — it filters, it does not compute.
//! * **`bool`.** `a > bool 0` is a value (0 or 1); `a > 0` is a filter. The modifier changes
//!   the shape of the answer, not just the number.
//!
//! # What this does not do yet
//!
//! Histograms are not joined: a histogram operand returns [`Error::Unsupported`] rather than
//! arithmetic on encoded bytes. That is TSDB-56's join semantics, and pretending a histogram
//! supports `+` would produce a number that means nothing.

use std::collections::HashMap;

use crate::error::{Error, Result};
use crate::runtime::batch::{Batch, BatchBuilder, Operator, ValueKind};
use crate::runtime::scan::BATCH_ROWS;
use crate::syntax::expr::{BinaryOp, Cardinality, VectorMatching};

/// One series at one step: labels, step, value.
type Row = (Vec<(String, String)>, i64, f64);

/// A result row: the labels the operator decided on, and the value.
type ResultRow = (Vec<(String, String)>, f64);

/// A scalar: one value per step, with no labels.
///
/// PromQL scalars are not series, so they cannot come from a scan. They exist as their own
/// operator because a vector-scalar operation needs exactly one value per step, and encoding
/// one as a label-less series would make it indistinguishable from `sum(nothing)`.
pub struct Scalar {
    value: f64,
    steps: Vec<i64>,
    position: usize,
}

impl Scalar {
    /// A scalar evaluated at each of `steps`.
    pub fn new(value: f64, steps: Vec<i64>) -> Self {
        Self {
            value,
            steps,
            position: 0,
        }
    }
}

impl Operator for Scalar {
    fn name(&self) -> &str {
        "scalar"
    }

    fn next_batch(&mut self) -> Option<Result<Batch>> {
        if self.position >= self.steps.len() {
            return None;
        }
        let mut builder = BatchBuilder::with_capacity(BATCH_ROWS);
        while self.position < self.steps.len() && builder.len() < BATCH_ROWS {
            let step = self.steps[self.position];
            self.position += 1;
            builder.push_computed(Vec::new(), step, self.value);
        }
        Some(builder.finish())
    }
}

/// Applies a binary operator to two instant-vector streams.
pub struct BinaryJoin {
    lhs: Box<dyn Operator>,
    rhs: Box<dyn Operator>,
    op: BinaryOp,
    matching: VectorMatching,
    return_bool: bool,
    /// Whether each side is a scalar, decided by the plan.
    ///
    /// Not guessed from "the rows have no labels": `sum(x)` also has no labels, and treating
    /// it as a scalar made `avg(foo) - 52` answer with the aggregation's own value instead of
    /// the difference. The plan knows which nodes are scalars; the operator asks.
    lhs_scalar: bool,
    rhs_scalar: bool,
    /// Steps in ascending order, filled on load.
    steps: Vec<i64>,
    loaded: bool,
    position: (usize, usize),
    finished: bool,
    /// Rows for the current step, computed in one go.
    pending: Vec<Row>,
}

impl BinaryJoin {
    /// A join of `lhs` and `rhs`.
    pub fn new(
        lhs: Box<dyn Operator>,
        rhs: Box<dyn Operator>,
        op: BinaryOp,
        matching: VectorMatching,
        return_bool: bool,
        lhs_scalar: bool,
        rhs_scalar: bool,
    ) -> Self {
        Self {
            lhs,
            rhs,
            op,
            matching,
            return_bool,
            lhs_scalar,
            rhs_scalar,
            steps: Vec::new(),
            loaded: false,
            position: (0, 0),
            finished: false,
            pending: Vec::new(),
        }
    }

    fn load(&mut self) -> Result<()> {
        if self.loaded {
            return Ok(());
        }
        let mut sides: [Vec<Row>; 2] = [Vec::new(), Vec::new()];
        for (index, operator) in [&mut self.lhs, &mut self.rhs].into_iter().enumerate() {
            while let Some(batch) = operator.next_batch() {
                let batch = batch?;
                for row in 0..batch.num_rows() {
                    match batch.value_kind(row)? {
                        ValueKind::Float => {}
                        other => {
                            return Err(Error::Unsupported(format!(
                                "binary operators over {other:?} are not implemented yet \
                                 (Jira TSDB-56)"
                            )))
                        }
                    }
                    // The step, not the sample time: a join aligns series *at steps*.
                    let step = batch
                        .step(row)?
                        .unwrap_or_else(|| batch.timestamp(row).unwrap_or_default());
                    sides[index].push((batch.series(row)?, step, batch.value(row)?));
                }
            }
        }
        let [lhs, rhs] = sides;
        let mut steps: Vec<i64> = lhs.iter().chain(rhs.iter()).map(|row| row.1).collect();
        steps.sort_unstable();
        steps.dedup();
        self.steps = steps;

        // One hash build per join, reused for every step: the keys do not depend on the step.
        let mut rhs_by_key: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, (labels, _, _)) in rhs.iter().enumerate() {
            rhs_by_key
                .entry(self.match_key(labels))
                .or_default()
                .push(index);
        }
        let unique_rhs: HashMap<&str, &usize> = rhs_by_key
            .iter()
            .filter(|(_, indices)| indices.len() == 1)
            .map(|(key, indices)| (key.as_str(), &indices[0]))
            .collect();

        self.pending.clear();
        for step in &self.steps {
            let left: Vec<&Row> = lhs.iter().filter(|row| row.1 == *step).collect();
            let right: Vec<&Row> = rhs.iter().filter(|row| row.1 == *step).collect();
            let rows = self.join_step(&left, &right, &rhs_by_key, &unique_rhs)?;
            self.pending.extend(rows.into_iter().map(|(labels, value)| (labels, *step, value)));
        }
        self.loaded = true;
        Ok(())
    }

    /// The labels a series is matched on.
    fn match_key(&self, labels: &[(String, String)]) -> String {
        let mut key = String::new();
        for (name, value) in labels {
            let matched = if self.matching.on {
                self.matching.labels.iter().any(|label| label == name)
            } else {
                !self.matching.labels.iter().any(|label| label == name) && name != "__name__"
            };
            if matched {
                key.push_str(name);
                key.push('\u{1}');
                key.push_str(value);
                key.push('\u{2}');
            }
        }
        key
    }

    fn join_step(
        &self,
        left: &[&Row],
        right: &[&Row],
        rhs_by_key: &HashMap<String, Vec<usize>>,
        unique_rhs: &HashMap<&str, &usize>,
    ) -> Result<Vec<ResultRow>> {
        if matches!(self.op, BinaryOp::And | BinaryOp::Or | BinaryOp::Unless) {
            return Ok(self.set_step(left, right, rhs_by_key));
        }
        if self.lhs_scalar || self.rhs_scalar {
            return self.scalar_step(left, right, self.lhs_scalar);
        }

        let mut out = Vec::new();
        let mut seen: HashMap<String, usize> = HashMap::new();
        for row in left {
            let key = self.match_key(&row.0);
            let matches = rhs_by_key.get(&key).map(Vec::as_slice).unwrap_or(&[]);
            if matches.is_empty() {
                continue;
            }
            match self.matching.card {
                Cardinality::OneToOne => {
                    if matches.len() > 1 {
                        return Err(Error::Semantic(format!(
                            "many-to-many matching is not allowed: {} series match on {}; \
                             use `group_left` or `group_right`",
                            matches.len(),
                            self.match_description()
                        )));
                    }
                    if seen.insert(key.clone(), 1).is_some() {
                        return Err(Error::Semantic(
                            "found duplicate series for the match group on the left side of \
                             the operator; use `group_left` or aggregate first"
                                .to_string(),
                        ));
                    }
                    let other = right[matches[0]];
                    if let Some(value) = self.apply(row.2, other.2) {
                        out.push((self.result_labels(&row.0, Some(&other.0)), value));
                    }
                }
                Cardinality::ManyToOne => {
                    // `group_left`: several left series may match one right series, so the
                    // right side has to be unique for the key.
                    let Some(index) = unique_rhs.get(key.as_str()) else {
                        return Err(Error::Semantic(
                            "found duplicate series for the match group on the right side of \
                             a `group_left` join"
                                .to_string(),
                        ));
                    };
                    let other = right[**index];
                    if let Some(value) = self.apply(row.2, other.2) {
                        out.push((self.result_labels(&row.0, Some(&other.0)), value));
                    }
                }
                Cardinality::OneToMany => {
                    // `group_right`: the right side may be many, so every match contributes.
                    for index in matches {
                        let other = right[*index];
                        if let Some(value) = self.apply(row.2, other.2) {
                            out.push((self.result_labels(&row.0, Some(&other.0)), value));
                        }
                    }
                }
            }
        }
        Ok(out)
    }

    fn scalar_step(
        &self,
        left: &[&Row],
        right: &[&Row],
        lhs_scalar: bool,
    ) -> Result<Vec<ResultRow>> {
        let (vector, scalar) = if lhs_scalar {
            (right, left.first().map(|row| row.2))
        } else {
            (left, right.first().map(|row| row.2))
        };
        let Some(scalar) = scalar else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for row in vector {
            let (value, keep) = if lhs_scalar {
                (self.apply(scalar, row.2), true)
            } else {
                (self.apply(row.2, scalar), true)
            };
            let _ = keep;
            if let Some(value) = value {
                // A vector-scalar operation keeps the vector's labels, name dropped for
                // arithmetic and kept for a comparison.
                out.push((self.result_labels(&row.0, None), value));
            }
        }
        Ok(out)
    }

    fn set_step(
        &self,
        left: &[&Row],
        right: &[&Row],
        rhs_by_key: &HashMap<String, Vec<usize>>,
    ) -> Vec<ResultRow> {
        let mut out = Vec::new();
        match self.op {
            BinaryOp::And => {
                for row in left {
                    if rhs_by_key.contains_key(&self.match_key(&row.0)) {
                        out.push((row.0.clone(), row.2));
                    }
                }
            }
            BinaryOp::Unless => {
                for row in left {
                    if !rhs_by_key.contains_key(&self.match_key(&row.0)) {
                        out.push((row.0.clone(), row.2));
                    }
                }
            }
            BinaryOp::Or => {
                let mut seen: std::collections::HashSet<String> = Default::default();
                for row in left {
                    seen.insert(self.match_key(&row.0));
                    out.push((row.0.clone(), row.2));
                }
                for row in right {
                    if !seen.contains(&self.match_key(&row.0)) {
                        out.push((row.0.clone(), row.2));
                    }
                }
            }
            _ => unreachable!("only set operators reach here"),
        }
        out
    }

    /// Applies the operator, or returns `None` when a comparison filtered the row out.
    fn apply(&self, lhs: f64, rhs: f64) -> Option<f64> {
        use BinaryOp::*;
        let comparison = is_comparison(self.op);
        if comparison && !self.return_bool {
            let keep = match self.op {
                Eql => lhs == rhs,
                Neq => lhs != rhs,
                Gtr => lhs > rhs,
                Lss => lhs < rhs,
                Gte => lhs >= rhs,
                Lte => lhs <= rhs,
                _ => unreachable!(),
            };
            return keep.then_some(lhs);
        }
        if comparison && self.return_bool {
            let outcome = match self.op {
                Eql => lhs == rhs,
                Neq => lhs != rhs,
                Gtr => lhs > rhs,
                Lss => lhs < rhs,
                Gte => lhs >= rhs,
                Lte => lhs <= rhs,
                _ => unreachable!(),
            };
            return Some(if outcome { 1.0 } else { 0.0 });
        }
        Some(match self.op {
            Add => lhs + rhs,
            Sub => lhs - rhs,
            Mul => lhs * rhs,
            Div => lhs / rhs,
            Mod => lhs % rhs,
            Pow => lhs.powf(rhs),
            Atan2 => lhs.atan2(rhs),
            BitAnd => ((lhs as i64) & (rhs as i64)) as f64,
            BitOr => ((lhs as i64) | (rhs as i64)) as f64,
            BitXor => ((lhs as i64) ^ (rhs as i64)) as f64,
            // The trim operators are for histograms and never apply to floats.
            TrimLower | TrimUpper | And | Or | Unless | Eql | Neq | Gtr | Lss | Gte | Lte => {
                f64::NAN
            }
        })
    }

    /// The labels of the result row.
    ///
    /// `on(...)` keeps only the matched labels: the others took no part in the match, and
    /// keeping them would let two results claim one identity. `ignoring(...)` and the default
    /// keep the left labels. A comparison without `bool` keeps the left series as it was,
    /// name included, because it filtered rather than computed.
    fn result_labels(
        &self,
        lhs: &[(String, String)],
        rhs: Option<&Vec<(String, String)>>,
    ) -> Vec<(String, String)> {
        let comparison = is_comparison(self.op);
        let keep_name = comparison && !self.return_bool;
        let mut out: Vec<(String, String)> = Vec::new();
        for (name, value) in lhs {
            if name == "__name__" && !keep_name && self.matching.on {
                continue;
            }
            if self.matching.on && !self.matching.labels.iter().any(|label| label == name) {
                continue;
            }
            if !self.matching.on
                && name != "__name__"
                && self.matching.labels.iter().any(|label| label == name)
            {
                continue;
            }
            if name == "__name__" && !keep_name && !comparison {
                continue;
            }
            out.push((name.clone(), value.clone()));
        }
        if let Some(rhs) = rhs {
            for label in &self.matching.include {
                if let Some((_, value)) = rhs.iter().find(|(name, _)| name == label) {
                    if let Some(existing) = out.iter_mut().find(|(name, _)| name == label) {
                        existing.1 = value.clone();
                    } else {
                        out.push((label.clone(), value.clone()));
                    }
                }
            }
            // A `group_right` result takes its identity from the right side.
            if self.matching.card == Cardinality::OneToMany {
                if let Some((_, value)) = rhs.iter().find(|(name, _)| name == "__name__") {
                    if keep_name {
                        out.push(("__name__".to_string(), value.clone()));
                    }
                }
            }
        }
        out.sort();
        out
    }

    fn match_description(&self) -> String {
        if self.matching.labels.is_empty() {
            "all labels".to_string()
        } else {
            format!(
                "{} ({})",
                if self.matching.on { "on" } else { "ignoring" },
                self.matching.labels.join(", ")
            )
        }
    }
}

/// True for the six comparison operators, which filter or answer 0/1.
fn is_comparison(op: BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::Eql
            | BinaryOp::Neq
            | BinaryOp::Gtr
            | BinaryOp::Lss
            | BinaryOp::Gte
            | BinaryOp::Lte
    )
}

impl Operator for BinaryJoin {
    fn name(&self) -> &str {
        self.op.as_str()
    }

    fn next_batch(&mut self) -> Option<Result<Batch>> {
        if self.finished {
            return None;
        }
        if let Err(error) = self.load() {
            self.finished = true;
            return Some(Err(error));
        }
        if self.position.0 >= self.pending.len() {
            self.finished = true;
            return None;
        }
        let mut builder = BatchBuilder::with_capacity(BATCH_ROWS);
        while self.position.0 < self.pending.len() && builder.len() < BATCH_ROWS {
            let (labels, step, value) = self.pending[self.position.0].clone();
            self.position.0 += 1;
            builder.push_computed(labels, step, value);
        }
        Some(builder.finish())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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

    fn multi(series: Vec<Fixture>, step: i64) -> Box<dyn Operator> {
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

    fn rows(mut operator: BinaryJoin) -> Result<Vec<ResultRow>> {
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

    fn matching(labels: &[&str], on: bool, card: Cardinality) -> VectorMatching {
        VectorMatching {
            labels: labels.iter().map(|label| label.to_string()).collect(),
            on,
            card,
            include: Vec::new(),
        }
    }

    #[test]
    fn division_by_on_job_aligns_on_the_job() {
        let lhs = multi(
            vec![("requests", vec![("job", "api")], 10.0)],
            10 * SECOND,
        );
        let rhs = multi(vec![("capacity", vec![("job", "api")], 4.0)], 10 * SECOND);
        let join = BinaryJoin::new(
            lhs,
            rhs,
            BinaryOp::Div,
            matching(&["job"], true, Cardinality::OneToOne),
            false,
            false,
            false,
        );
        let rows = rows(join).expect("joins");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].1, 2.5);
        assert_eq!(
            rows[0].0,
            vec![("job".to_string(), "api".to_string())],
            "`on` reduces the result to the matched labels"
        );
    }

    #[test]
    fn an_empty_side_gives_an_empty_result_not_an_error() {
        let lhs = multi(vec![("requests", vec![("job", "api")], 10.0)], 10 * SECOND);
        let rhs = multi(Vec::new(), 10 * SECOND);
        let join = BinaryJoin::new(
            lhs,
            rhs,
            BinaryOp::Add,
            matching(&["job"], true, Cardinality::OneToOne),
            false,
            false,
            false,
        );
        assert!(rows(join).expect("joins").is_empty());
    }

    #[test]
    fn a_greater_than_bool_zero_yields_zero_or_one_and_keeps_the_labels() {
        let lhs = multi(
            vec![
                ("up", vec![("instance", "a")], 1.0),
                ("up", vec![("instance", "b")], 0.0),
            ],
            10 * SECOND,
        );
        let rhs = Box::new(Scalar::new(0.0, vec![10 * SECOND]));
        let join = BinaryJoin::new(lhs, rhs, BinaryOp::Gtr, VectorMatching::default(), true, false, true);
        let mut rows = rows(join).expect("joins");
        rows.sort_by(|left, right| left.0.cmp(&right.0));
        assert_eq!(rows.len(), 2);
        // Sorted by labels, so instance "a" (value 1) comes first.
        assert_eq!(rows[0].1, 1.0, "1 > 0 is true");
        assert_eq!(rows[1].1, 0.0, "0 > 0 is false");
        assert!(
            rows[0].0.iter().any(|(name, _)| name == "__name__"),
            "a bool comparison keeps the series identity"
        );
    }

    #[test]
    fn a_comparison_without_bool_filters_and_keeps_the_left_labels() {
        let lhs = multi(
            vec![
                ("up", vec![("instance", "a")], 1.0),
                ("up", vec![("instance", "b")], 0.0),
            ],
            10 * SECOND,
        );
        let rhs = Box::new(Scalar::new(0.0, vec![10 * SECOND]));
        let join = BinaryJoin::new(lhs, rhs, BinaryOp::Gtr, VectorMatching::default(), false, false, true);
        let rows = rows(join).expect("joins");
        assert_eq!(rows.len(), 1, "only the series above zero survives");
        assert_eq!(rows[0].1, 1.0, "the value is the left one, not a boolean");
        assert!(rows[0].0.iter().any(|(name, _)| name == "__name__"));
    }

    #[test]
    fn a_many_to_one_match_without_group_left_is_refused() {
        // Two right-hand series for one key: whichever we picked would be an accident.
        let lhs = multi(vec![("a", vec![("job", "api")], 1.0)], 10 * SECOND);
        // Two right-hand series with the same `job` but different `instance`: with
        // `on(job)` they collide, which is what the rule is about.
        let rhs = multi(
            vec![
                ("b", vec![("job", "api"), ("instance", "1")], 2.0),
                ("b", vec![("job", "api"), ("instance", "2")], 3.0),
            ],
            10 * SECOND,
        );
        let join = BinaryJoin::new(
            lhs,
            rhs,
            BinaryOp::Div,
            matching(&["job"], true, Cardinality::OneToOne),
            false,
            false,
            false,
        );
        let error = rows(join).expect_err("duplicate series");
        assert_eq!(error.category(), crate::error::Category::Semantic, "{error}");
        assert!(error.to_string().contains("group_left"), "{error}");
    }

    #[test]
    fn group_left_joins_several_left_series_onto_one_right_series() {
        let lhs = multi(
            vec![
                ("a", vec![("job", "api"), ("instance", "1")], 10.0),
                ("a", vec![("job", "api"), ("instance", "2")], 20.0),
            ],
            10 * SECOND,
        );
        let rhs = multi(vec![("b", vec![("job", "api")], 2.0)], 10 * SECOND);
        let join = BinaryJoin::new(
            lhs,
            rhs,
            BinaryOp::Div,
            matching(&["job"], true, Cardinality::ManyToOne),
            false,
            false,
            false,
        );
        let rows = rows(join).expect("joins");
        assert_eq!(rows.len(), 2);
        let mut values: Vec<f64> = rows.iter().map(|(_, value)| *value).collect();
        values.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(values, vec![5.0, 10.0]);
    }

    #[test]
    fn a_label_less_vector_is_not_a_scalar() {
        // `avg(foo) - 52`: the aggregation has no labels and is still a vector. Treating it as
        // a scalar answered with `avg(foo)`'s own value, which is right in shape and wrong in
        // value — the corpus caught it.
        let lhs = multi(Vec::new(), 10 * SECOND); // an empty vector stands in for `avg(foo)`
        let rhs = Box::new(Scalar::new(52.0, vec![10 * SECOND]));
        let join = BinaryJoin::new(
            lhs,
            rhs,
            BinaryOp::Sub,
            VectorMatching::default(),
            false,
            false, // a vector, despite having no labels
            true,
        );
        assert!(rows(join).expect("joins").is_empty(), "an empty vector minus a scalar is empty");

        // The scalar on the left and a vector on the right still subtracts element-wise.
        let lhs = Box::new(Scalar::new(52.0, vec![10 * SECOND]));
        let rhs = multi(vec![("foo", Vec::new(), 10.0)], 10 * SECOND);
        let join = BinaryJoin::new(
            lhs,
            rhs,
            BinaryOp::Sub,
            VectorMatching::default(),
            false,
            true,
            false,
        );
        let rows = rows(join).expect("joins");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].1, 42.0);
    }

    #[test]
    fn the_default_match_ignores_the_metric_name() {
        // `a / b` with identical labels but different names must still match: the name is
        // not part of the identity for matching.
        let lhs = multi(vec![("a", vec![("job", "api")], 10.0)], 10 * SECOND);
        let rhs = multi(vec![("b", vec![("job", "api")], 2.0)], 10 * SECOND);
        let join = BinaryJoin::new(
            lhs,
            rhs,
            BinaryOp::Div,
            VectorMatching::default(),
            false,
            false,
            false,
        );
        let rows = rows(join).expect("joins");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].1, 5.0);
        assert!(
            !rows[0].0.iter().any(|(name, _)| name == "__name__"),
            "arithmetic drops the name"
        );
    }

    #[test]
    fn and_keeps_the_left_series_that_have_a_match() {
        let lhs = multi(
            vec![
                ("a", vec![("job", "api")], 1.0),
                ("a", vec![("job", "db")], 2.0),
            ],
            10 * SECOND,
        );
        let rhs = multi(vec![("b", vec![("job", "api")], 9.0)], 10 * SECOND);
        let join = BinaryJoin::new(
            lhs,
            rhs,
            BinaryOp::And,
            matching(&["job"], true, Cardinality::OneToOne),
            false,
            false,
            false,
        );
        let rows = rows(join).expect("joins");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].1, 1.0, "the left value, unchanged");
        assert!(rows[0].0.iter().any(|(name, _)| name == "__name__"));
    }

    #[test]
    fn or_adds_the_right_series_that_have_no_match() {
        let lhs = multi(vec![("a", vec![("job", "api")], 1.0)], 10 * SECOND);
        let rhs = multi(
            vec![
                ("b", vec![("job", "api")], 9.0),
                ("b", vec![("job", "db")], 8.0),
            ],
            10 * SECOND,
        );
        let join = BinaryJoin::new(
            lhs,
            rhs,
            BinaryOp::Or,
            matching(&["job"], true, Cardinality::OneToOne),
            false,
            false,
            false,
        );
        let rows = rows(join).expect("joins");
        assert_eq!(rows.len(), 2, "one left series plus one unmatched right series");
    }

    #[test]
    fn a_ten_thousand_by_ten_thousand_join_builds_one_hash_table() {
        // The criterion is "hash built once, probes linear": 10k × 10k matching rows must not
        // degrade to 100M comparisons.
        let make = |prefix: &'static str, count: usize| -> Box<dyn Operator> {
            let step = 10 * SECOND;
            let series: Vec<SeriesSamples> = (0..count)
                .map(|index| SeriesSamples {
                    id: crate::source::SeriesId::new(index as u64),
                    labels: Labels::from_strs([
                        ("__name__", prefix),
                        // The same id space on both sides, so every series has a partner.
                        ("id", Box::leak(format!("x{index}").into_boxed_str()) as &str),
                    ])
                    .expect("labels"),
                    samples: vec![Sample::float(step, index as f64)],
                })
                .collect();
            let cursor = FakeCursor { series, index: 0 };
            let scan = Box::new(ScanOperator::new(cursor, "scan", 0, 1));
            Box::new(InstantLookup::new(scan, vec![step], 300_000).expect("lookup"))
        };

        let start = std::time::Instant::now();
        let join = BinaryJoin::new(
            make("a", 10_000),
            make("b", 10_000),
            BinaryOp::Add,
            matching(&["id"], true, Cardinality::OneToOne),
            false,
            false,
            false,
        );
        let rows = rows(join).expect("joins");
        let elapsed = start.elapsed();

        assert_eq!(rows.len(), 10_000, "one result per matched id");
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "10k × 10k took {elapsed:?}; a nested loop would be far slower"
        );
    }
}
