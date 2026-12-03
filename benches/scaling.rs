//! High cardinality: how cost grows with the number of series.
//!
//! The other benchmarks answer "how fast is this query" at one size. This one
//! answers "what does size cost", which is the question a capacity plan actually
//! needs — and the one a single 1000-series table cannot answer.
//!
//! Each size builds its own block set (same shape as `common::dataset`: one
//! metric, one block, 60 one-minute samples, three samples per chunk), so the
//! only variable between rows is the series count.
//!
//! ```sh
//! TSDB_BENCH_SCALING="1000,5000,20000" cargo bench --bench scaling
//! ```
//!
//! # What the derived columns mean
//!
//! * `us/series` — median latency divided by series count. **Flat** means the
//!   cost is linear in series, which is the good case; growing means something
//!   superlinear (allocation, hashing, cache misses) is in the path.
//! * `scan series/s` — how fast the adapter alone hands series out, without the
//!   evaluator. It separates "reading got slower" from "evaluating got slower".
//! * `paged P50 ms` — the same scan through [`PagedCursor`], which is what the
//!   DataFusion plan uses because `execute` needs a `'static` stream. The gap
//!   between this column and `instant P50` is the measured price of gap G3.
//! * `rss MiB` — resident size after the queries, dominated by mapped block
//!   pages at these sizes.

#[path = "common/mod.rs"]
mod common;

use std::time::Duration;

use tsdb_promql::query::{execute, Query};
use tsdb_promql::source::{BlockSetSource, PagedCursor, ScanOptions, SeriesCursor, SeriesSource};

/// Series counts to sweep, from `TSDB_BENCH_SCALING` or a default ladder.
fn sizes() -> Vec<usize> {
    if common::under_cargo_test() {
        // One rung, two sizes: enough to walk the whole code path.
        return vec![20, 40];
    }
    let default = "1000,2000,5000,10000,20000";
    let raw = std::env::var("TSDB_BENCH_SCALING").unwrap_or_else(|_| default.to_string());
    let mut sizes: Vec<usize> = raw
        .split(',')
        .filter_map(|item| item.trim().parse().ok())
        .collect();
    sizes.sort_unstable();
    sizes.dedup();
    assert!(!sizes.is_empty(), "TSDB_BENCH_SCALING parsed to nothing");
    sizes
}

fn runs_for(series: usize) -> usize {
    if common::under_cargo_test() {
        return 2;
    }
    // Ten runs of a 40 ms query is 400 ms; ten runs of a 800 ms query is 8 s and
    // would dominate the sweep. Fewer samples where each one is expensive.
    if series >= 20_000 {
        5
    } else if series >= 10_000 {
        7
    } else if series >= 5_000 {
        10
    } else {
        // At 1000 series a query is a couple of milliseconds, so it takes more
        // runs to get a median that is not dominated by one page fault.
        20
    }
}

fn main() {
    let samples = std::env::var("TSDB_BENCH_SAMPLES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(60usize);
    let sizes = sizes();
    let largest = *sizes.last().expect("at least one size");
    println!(
        "# High cardinality\n\nOne metric, one block, {samples} one-minute samples per series, \
         three samples per chunk."
    );
    println!("\n| series | instant P50 ms | rate P50 ms | sum by P50 ms | us/series | scan series/s | samples/s | paged P50 ms | RSS MiB |");
    println!("|---:|---:|---:|---:|---:|---:|---:|---:|---:|");

    for series in &sizes {
        let row = measure_size(*series, samples);
        println!(
            "| {series} | {:.2} | {:.2} | {:.2} | {:.2} | {:.0} | {:.0} | {:.1} | {:.1} |",
            ms(row.instant),
            ms(row.rate),
            ms(row.sum_by),
            row.micros_per_series,
            row.scan_series_per_second,
            row.samples_per_second,
            ms(row.paged),
            row.rss_mib
        );
    }

    page_sweep(largest, samples);

    println!(
        "\n`us/series` flat across the ladder means the per-query cost is linear in series count. \
         `scan series/s` separates the adapter from the evaluator; `paged P50` is the same scan \
         through the cursor the DataFusion plan must use, so the gap to `instant P50` is the \
         measured price of gap G3."
    );
}

/// How the paged cursor's page size trades re-walk cost against held memory.
///
/// The cursor re-opens the series set per page and skips what it already emitted,
/// so its cost is `O(n^2 / page)`. A bigger page costs memory (one page of series
/// is held before any batch is emitted) and buys back the walk. Measured only at
/// the largest size, where the difference is worth seeing.
fn page_sweep(series: usize, samples: usize) {
    let (_dir, set) = common::dataset(series, samples);
    let last = common::TS + (samples as i64 - 1) * common::MINUTE;
    let hints = tsdb_promql::hints::SelectHints::instant(last, last).with_lookback(3_600_000);

    println!("\n## Paged cursor page size ({series} series)\n");
    println!("| page series | P50 ms | rows | RSS MiB |");
    println!("|---:|---:|---:|---:|");

    for page in [64usize, 256, 1024, 4096] {
        let stats = common::measure(5, || {
            let mut cursor = PagedCursor::new(
                std::sync::Arc::clone(&set),
                Vec::new(),
                hints,
                page,
                ScanOptions::default(),
            )
            .expect("paged cursor");
            let mut rows = 0usize;
            while let Some(item) = cursor.next_series().expect("series") {
                rows += item.samples.len();
            }
            std::hint::black_box(rows);
        });
        println!(
            "| {page} | {:.1} | {} | {:.1} |",
            ms(stats.median),
            series * samples,
            common::rss_kb().map(|kb| kb as f64 / 1024.0).unwrap_or(f64::NAN)
        );
    }
}

struct Row {
    instant: Duration,
    rate: Duration,
    sum_by: Duration,
    paged: Duration,
    micros_per_series: f64,
    scan_series_per_second: f64,
    samples_per_second: f64,
    rss_mib: f64,
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

fn measure_size(series: usize, samples: usize) -> Row {
    let (_dir, set) = common::dataset(series, samples);
    let last = common::TS + (samples as i64 - 1) * common::MINUTE;
    let source = BlockSetSource::new(&set);
    let runs = runs_for(series);

    // Warm the page cache before the first measured run: at 20 000 series the
    // first query would otherwise pay for every page fault in the block.
    let _ = execute(&Query::instant("http_requests_total", last), &source).expect("warm-up");

    let instant = common::measure(runs, || {
        let result = execute(&Query::instant("http_requests_total", last), &source)
            .expect("instant");
        std::hint::black_box(result);
    })
    .median;

    let rate = common::measure(runs, || {
        let result = execute(&Query::instant("rate(http_requests_total[5m])", last), &source)
            .expect("rate");
        std::hint::black_box(result);
    })
    .median;

    let sum_by = common::measure(runs, || {
        let result = execute(
            &Query::instant("sum by (job) (http_requests_total)", last),
            &source,
        )
        .expect("sum by");
        std::hint::black_box(result);
    })
    .median;

    // The adapter alone: enumerate every series and read its samples.
    let mut scanned = 0usize;
    let scan = common::measure(runs, || {
        let mut cursor = source
            .scan(&[], tsdb_promql::hints::SelectHints::instant(last, last).with_lookback(3_600_000))
            .expect("scan");
        let mut rows = 0usize;
        while let Some(item) = cursor.next_series().expect("series") {
            rows += item.samples.len();
        }
        scanned = rows;
        std::hint::black_box(rows);
    })
    .median;
    let scan_series_per_second = series as f64 / scan.as_secs_f64();

    // The same read through the paged cursor: this is the DataFusion path, and
    // the difference from `scan` is the metadata re-walk G3 describes.
    let matchers: Vec<tsdb_blockset::LabelMatcher> = Vec::new();
    let hints = tsdb_promql::hints::SelectHints::instant(last, last).with_lookback(3_600_000);
    let paged = common::measure(runs.min(5), || {
        let mut cursor = PagedCursor::new(
            std::sync::Arc::clone(&set),
            matchers.clone(),
            hints,
            256,
            ScanOptions::default(),
        )
        .expect("paged cursor");
        let mut rows = 0usize;
        while let Some(item) = cursor.next_series().expect("series") {
            rows += item.samples.len();
        }
        std::hint::black_box(rows);
    })
    .median;

    Row {
        instant,
        rate,
        sum_by,
        paged,
        micros_per_series: instant.as_secs_f64() * 1e6 / series as f64,
        scan_series_per_second,
        samples_per_second: scanned as f64 / scan.as_secs_f64(),
        rss_mib: common::rss_kb().map(|kb| kb as f64 / 1024.0).unwrap_or(f64::NAN),
    }
}
