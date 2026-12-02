//! Range query benchmarks: `rate()` over a window, at many steps.

#[path = "common/mod.rs"]
mod common;

use tsdb_promql::query::{execute, Query};
use tsdb_promql::source::BlockSetSource;

fn main() {
    let (series, samples) = common::dataset_size();
    let (dir, set) = common::dataset(series, samples);
    println!(
        "# Range query\n\n{series} series x {samples} one-minute samples, one block ({}).",
        dir.path().display()
    );
    let source = BlockSetSource::new(&set);
    let last = common::TS + (samples as i64 - 1) * common::MINUTE;

    common::header(&format!("range query, {series} series"));
    for expression in [
        "http_requests_total",
        "rate(http_requests_total[5m])",
        "increase(http_requests_total[1h])",
    ] {
        let steps = 10;
        let start = last - steps * common::MINUTE;
        let stats = common::measure(10, || {
            let result = execute(
                &Query::range(expression, start, last, common::MINUTE),
                &source,
            )
            .expect("query");
            std::hint::black_box(result);
        });
        println!("{}", stats.row(&format!("{expression} ({} steps)", steps + 1)));
    }

    // A single-step query over a wide window, which is what a Grafana panel
    // usually does: cheap in steps, expensive in samples.
    common::header("wide window, one step");
    for window in ["5m", "30m", "1h"] {
        let expression = format!("rate(http_requests_total[{window}])");
        let stats = common::measure(10, || {
            let result = execute(&Query::instant(&expression, last), &source).expect("query");
            std::hint::black_box(result);
        });
        println!("{}", stats.row(&expression));
    }
}
