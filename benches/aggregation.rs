//! Aggregation benchmarks: grouping cost as cardinality and group count change.

#[path = "common/mod.rs"]
mod common;

use tsdb_promql::query::{execute, Query};
use tsdb_promql::source::BlockSetSource;

fn main() {
    let (series, samples) = common::dataset_size();
    let (_dir, set) = common::dataset(series, samples);
    println!(
        "# Aggregation\n\n{series} series x {samples} one-minute samples, one block, \
         two `job` values and {series} `instance` values."
    );
    let source = BlockSetSource::new(&set);
    let last = common::TS + (samples as i64 - 1) * common::MINUTE;

    common::header(&format!("aggregation, {series} series"));
    for expression in [
        "sum(http_requests_total)",
        "sum by (job) (http_requests_total)",
        "avg by (job) (http_requests_total)",
        "count by (job) (http_requests_total)",
        "max by (instance) (http_requests_total)",
        "topk(5, http_requests_total)",
        "quantile(0.9, http_requests_total)",
    ] {
        let stats = common::measure(20, || {
            let result = execute(&Query::instant(expression, last), &source).expect("query");
            std::hint::black_box(result);
        });
        println!("{}", stats.row(expression));
    }

    common::header("aggregation over a range query (11 steps)");
    let start = last - 10 * common::MINUTE;
    for expression in [
        "sum by (job) (http_requests_total)",
        "topk(5, http_requests_total)",
    ] {
        let stats = common::measure(10, || {
            let result = execute(
                &Query::range(expression, start, last, common::MINUTE),
                &source,
            )
            .expect("query");
            std::hint::black_box(result);
        });
        println!("{}", stats.row(expression));
    }
}
