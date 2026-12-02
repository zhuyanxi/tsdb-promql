//! P2.5 acceptance: aggregations.
//!
//! The fixture holds constant values 1, 2, 4, 8 for `node_load` and 100 for
//! `node_load_other`, so every expected number below is arithmetic a reader can
//! repeat:
//!
//! ```text
//! sum   = 15        avg = 3.75      min = 1   max = 8
//! count = 4         group = 1
//! stdvar = 7.1875   stddev = 2.68095...
//! sum by (job)          -> api=3, web=12
//! sum without (instance) -> api=3, web=12   (and __name__ is dropped)
//! topk(2) = 8, 4    bottomk(2) = 1, 2
//! quantile(0.5) = (2 + 4) / 2 = 3
//! ```

mod support;

use std::collections::HashMap;

use support::fixtures;
use support::query::{instant, labels_of, range, vector};
use tsdb_promql::query::QueryResult;
use tsdb_promql::Error;

const MINUTE: i64 = support::MINUTE;
const TS: i64 = support::TS;

fn at(expression: &str) -> i64 {
    let _ = expression;
    TS + 5 * MINUTE
}

/// `labels -> value`, for checking grouping without depending on output order.
fn grouped(result: QueryResult) -> HashMap<String, f64> {
    match result {
        QueryResult::Vector(samples) => samples
            .into_iter()
            .map(|sample| (sample.labels.to_string(), sample.as_float().unwrap()))
            .collect(),
        other => panic!("expected a vector, got {other:?}"),
    }
}

#[test]
fn the_basic_reductions_all_agree_with_hand_arithmetic() {
    let (_dir, set) = fixtures::aggregation_set();
    let sum = grouped(instant(&set, "sum(node_load)", at("")).unwrap());
    assert_eq!(sum, HashMap::from([("{}".to_string(), 15.0)]));

    assert_eq!(
        grouped(instant(&set, "avg(node_load)", at("")).unwrap())["{}"],
        3.75
    );
    assert_eq!(
        grouped(instant(&set, "min(node_load)", at("")).unwrap())["{}"],
        1.0
    );
    assert_eq!(
        grouped(instant(&set, "max(node_load)", at("")).unwrap())["{}"],
        8.0
    );
    assert_eq!(
        grouped(instant(&set, "count(node_load)", at("")).unwrap())["{}"],
        4.0
    );
    assert_eq!(
        grouped(instant(&set, "group(node_load)", at("")).unwrap())["{}"],
        1.0
    );
}

#[test]
fn standard_deviation_and_variance_use_the_population_formula() {
    let (_dir, set) = fixtures::aggregation_set();
    // mean = 15/4 = 3.75
    // deviations = -2.75, -1.75, 0.25, 4.25
    // squares    = 7.5625, 3.0625, 0.0625, 18.0625  -> sum 28.75
    // variance   = 28.75 / 4 = 7.1875
    assert_eq!(
        grouped(instant(&set, "stdvar(node_load)", at("")).unwrap())["{}"],
        7.1875
    );
    let stddev = grouped(instant(&set, "stddev(node_load)", at("")).unwrap())["{}"];
    assert!((stddev - 7.1875_f64.sqrt()).abs() < 1e-12, "got {stddev}");
}

#[test]
fn by_keeps_exactly_the_listed_labels() {
    let (_dir, set) = fixtures::aggregation_set();
    let sums = grouped(instant(&set, "sum by (job) (node_load)", at("")).unwrap());
    assert_eq!(
        sums,
        HashMap::from([
            ("job=\"api\"".to_string(), 3.0),
            ("job=\"web\"".to_string(), 12.0),
        ])
    );
    // The modifier may also be written after the expression.
    let postfix = grouped(instant(&set, "sum(node_load) by (job)", at("")).unwrap());
    assert_eq!(postfix, sums);
}

#[test]
fn without_drops_the_metric_name() {
    let (_dir, set) = fixtures::aggregation_set();
    // Summing two different metrics and keeping `__name__` would produce two
    // groups; Prometheus drops it, so the result is one series per job.
    let sums = grouped(
        instant(
            &set,
            "{__name__=~\"node_load.*\"}",
            at(""),
        )
        .unwrap(),
    );
    assert_eq!(sums.len(), 5, "sanity: five series before aggregating");

    let without_instance = grouped(
        instant(&set, "sum without (instance) (node_load)", at("")).unwrap(),
    );
    assert_eq!(
        without_instance,
        HashMap::from([
            ("job=\"api\"".to_string(), 3.0),
            ("job=\"web\"".to_string(), 12.0),
        ])
    );
    assert!(
        without_instance.keys().all(|labels| !labels.contains("__name__")),
        "the metric name must be gone: {without_instance:?}"
    );
}

#[test]
fn summing_two_metrics_without_a_grouping_merges_them() {
    let (_dir, set) = fixtures::aggregation_set();
    // node_load (15) + node_load_other (100) = 115.
    let sum = grouped(
        instant(&set, "sum without (instance) ({__name__=~\"node_load.*\"})", at("")).unwrap(),
    );
    assert_eq!(
        sum,
        HashMap::from([
            ("job=\"api\"".to_string(), 103.0),
            ("job=\"web\"".to_string(), 12.0),
        ])
    );
}

#[test]
fn topk_selects_the_largest_values_and_keeps_their_labels() {
    let (_dir, set) = fixtures::aggregation_set();
    let result = instant(&set, "topk(2, node_load)", at("")).unwrap();
    let values: Vec<f64> = {
        let mut samples = match result {
            QueryResult::Vector(samples) => samples,
            other => panic!("expected a vector, got {other:?}"),
        };
        samples.sort_by(|a, b| a.labels.cmp(&b.labels));
        samples
            .into_iter()
            .map(|sample| sample.as_float().unwrap())
            .collect()
    };
    // Sorted by labels (instance c=4, instance d=8): the two largest values.
    assert_eq!(values, vec![4.0, 8.0]);

    // The selected series keep their own labels: `instance` is not grouped away.
    let labels = labels_of(instant(&set, "topk(2, node_load)", at("")).unwrap());
    assert!(
        labels.iter().all(|labels| labels.contains("instance=")),
        "{labels:?}"
    );
}

#[test]
fn bottomk_selects_the_smallest_values() {
    let (_dir, set) = fixtures::aggregation_set();
    let values = {
        let result = instant(&set, "bottomk(2, node_load)", at("")).unwrap();
        let mut samples = match result {
            QueryResult::Vector(samples) => samples,
            other => panic!("expected a vector, got {other:?}"),
        };
        samples.sort_by(|a, b| a.labels.cmp(&b.labels));
        samples
            .into_iter()
            .map(|sample| sample.as_float().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(values, vec![1.0, 2.0]);
}

#[test]
fn topk_is_applied_per_group() {
    let (_dir, set) = fixtures::aggregation_set();
    // One per job: api -> 2, web -> 8.
    let values = {
        let result = instant(&set, "topk(1, node_load) by (job)", at("")).unwrap();
        let mut samples = match result {
            QueryResult::Vector(samples) => samples,
            other => panic!("expected a vector, got {other:?}"),
        };
        samples.sort_by(|a, b| a.labels.cmp(&b.labels));
        samples
            .into_iter()
            .map(|sample| sample.as_float().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(values, vec![2.0, 8.0]);
}

#[test]
fn a_k_of_zero_selects_nothing() {
    let (_dir, set) = fixtures::aggregation_set();
    assert!(instant(&set, "topk(0, node_load)", at("")).unwrap().is_empty());
}

#[test]
fn quantile_interpolates_between_neighbours() {
    let (_dir, set) = fixtures::aggregation_set();
    // Sorted 1, 2, 4, 8; phi=0.5 -> rank 1.5 -> 2*(1-0.5) + 4*0.5 = 3.
    assert_eq!(
        grouped(instant(&set, "quantile(0.5, node_load)", at("")).unwrap())["{}"],
        3.0
    );
    // phi=0 and phi=1 are the extremes.
    assert_eq!(
        grouped(instant(&set, "quantile(0, node_load)", at("")).unwrap())["{}"],
        1.0
    );
    assert_eq!(
        grouped(instant(&set, "quantile(1, node_load)", at("")).unwrap())["{}"],
        8.0
    );
}

#[test]
fn count_values_creates_one_series_per_distinct_value() {
    let (_dir, set) = fixtures::aggregation_set();
    let counts = grouped(instant(&set, r#"count_values("v", node_load)"#, at("")).unwrap());
    assert_eq!(
        counts,
        HashMap::from([
            ("v=\"1\"".to_string(), 1.0),
            ("v=\"2\"".to_string(), 1.0),
            ("v=\"4\"".to_string(), 1.0),
            ("v=\"8\"".to_string(), 1.0),
        ])
    );
}

#[test]
fn an_aggregation_over_two_blocks_counts_every_series_once() {
    let (_dir, set) = fixtures::two_blocks();
    // At TS+9m: up{api}=9, up{web}=9, up{late}=1 -> sum 19, count 3.
    // (The two-block fixture gives both `up` series the same values, which is
    // enough here: what matters is that a series merged across the seam is
    // counted once.)
    let time = TS + 9 * MINUTE;
    assert_eq!(grouped(instant(&set, "sum(up)", time).unwrap())["{}"], 19.0);
    assert_eq!(grouped(instant(&set, "count(up)", time).unwrap())["{}"], 3.0);
    // The same series merged across the block seam must not be double counted.
    assert_eq!(
        grouped(instant(&set, "count(up{job=\"api\"})", time).unwrap())["{}"],
        1.0
    );
}

#[test]
fn an_aggregation_over_a_range_query_returns_one_point_per_step() {
    let (_dir, set) = fixtures::aggregation_set();
    let result = range(
        &set,
        "sum(node_load)",
        TS,
        TS + 4 * MINUTE,
        MINUTE,
    )
    .unwrap();
    let series = support::query::matrix(result);
    assert_eq!(series.len(), 1);
    assert_eq!(series[0].0, "{}");
    assert_eq!(series[0].1.len(), 5);
    assert!(series[0].1.iter().all(|(_, value)| value == "15"));
}

#[test]
fn an_empty_input_aggregates_to_an_empty_vector() {
    let (_dir, set) = fixtures::aggregation_set();
    for expression in [
        "sum(nothing_here)",
        "avg(nothing_here)",
        "count(nothing_here)",
        "topk(3, nothing_here)",
    ] {
        let result = instant(&set, expression, at("")).unwrap();
        assert!(result.is_empty(), "{expression} should be empty");
    }
}

#[test]
fn aggregating_a_histogram_is_refused() {
    let (_dir, set) = fixtures::prom_set();
    let error = instant(&set, "sum(diff_hist_int)", 1_700_000_120_000).unwrap_err();
    assert!(matches!(error, Error::Unsupported(_)), "{error}");
    assert!(error.to_string().contains("histogram"), "{error}");
}

#[test]
fn an_aggregation_over_a_scalar_is_refused_with_a_diagnostic() {
    let (_dir, set) = fixtures::aggregation_set();
    let error = instant(&set, "sum(1)", at("")).unwrap_err();
    assert!(matches!(error, Error::Unsupported(_)), "{error}");
}

#[test]
fn a_series_bound_turns_a_runaway_aggregation_into_an_error() {
    let (_dir, set) = fixtures::aggregation_set();
    let source = tsdb_promql::source::BlockSetSource::with_options(
        &set,
        tsdb_promql::source::ScanOptions::default().with_max_series(Some(2)),
    );
    let query = tsdb_promql::query::Query::instant("sum(node_load)", at(""));
    let error = tsdb_promql::query::execute(&query, &source).unwrap_err();
    assert!(matches!(error, Error::Resource(_)), "{error}");
}

#[test]
fn all_documented_aggregations_are_reachable() {
    let (_dir, set) = fixtures::aggregation_set();
    let expressions = [
        "sum(node_load)",
        "avg(node_load)",
        "min(node_load)",
        "max(node_load)",
        "count(node_load)",
        "group(node_load)",
        "stddev(node_load)",
        "stdvar(node_load)",
        "topk(2, node_load)",
        "bottomk(2, node_load)",
        "quantile(0.9, node_load)",
        "count_values(\"v\", node_load)",
    ];
    for expression in expressions {
        let result = vector(instant(&set, expression, at("")).unwrap());
        assert!(!result.is_empty(), "{expression} returned nothing");
    }
}
