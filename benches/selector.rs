//! Instant selector benchmarks: how long it takes to answer "one sample per
//! series" as the series count grows.

#[path = "common/mod.rs"]
mod common;

use tsdb_blockset::LabelMatcher;
use tsdb_promql::hints::SelectHints;
use tsdb_promql::query::{execute, Query};
use tsdb_promql::source::BlockSetSource;

fn main() {
    let (series, samples) = common::dataset_size();
    let (dir, set) = common::dataset(series, samples);
    println!(
        "# Instant selector\n\n{series} series x {samples} one-minute samples, one block ({}).",
        dir.path().display()
    );

    let last = common::TS + (samples as i64 - 1) * common::MINUTE;
    let source = BlockSetSource::new(&set);

    common::header(&format!("instant selector, {series} series"));
    for expression in [
        "http_requests_total",
        r#"http_requests_total{job="api"}"#,
        r#"http_requests_total{job=~"api|web"}"#,
        r#"http_requests_total{instance="host-1"}"#,
    ] {
        let stats = common::measure(20, || {
            let result = execute(&Query::instant(expression, last), &source).expect("query");
            std::hint::black_box(result);
        });
        println!("{}", stats.row(expression));
    }

    // The adapter without the evaluator, to separate the two costs.
    common::header("selector via the SeriesSource directly");
    let matchers = vec![LabelMatcher::equal("__name__", "http_requests_total")];
    let hints = SelectHints::instant(last, last);
    let stats = common::measure(20, || {
        use tsdb_promql::source::{SeriesCursor, SeriesSource};
        let mut cursor = source.scan(&matchers, hints).expect("scan");
        let mut seen = 0usize;
        while let Some(series) = cursor.next_series().expect("series") {
            seen += series.samples.len();
        }
        std::hint::black_box(seen);
    });
    println!("{}", stats.row("scan all series + read samples"));
}
