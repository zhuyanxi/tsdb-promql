//! Shared setup for the benchmarks.
//!
//! Every benchmark builds its own block set, so the numbers cover the whole
//! path the task list asks about: block open, index lookup, chunk decode, merge
//! and evaluation. Sizes are read from the environment so the same binary can
//! measure a fixture and a realistic data set:
//!
//! ```sh
//! TSDB_BENCH_SERIES=20000 TSDB_BENCH_SAMPLES=120 cargo bench
//! ```

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tsdb_blockset::{BlockCatalog, BlockSet};

/// One minute in milliseconds.
pub const MINUTE: i64 = 60_000;
/// Base timestamp: 2023-11-14T22:13:20Z.
pub const TS: i64 = 1_700_000_000_000;

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A directory that removes itself on drop.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    /// Creates a uniquely named directory under the system temp dir.
    pub fn new(tag: &str) -> Self {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "tsdb-promql-bench-{tag}-{}-{unique}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    /// Path of the directory.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Series and samples-per-series, from the environment.
pub fn dataset_size() -> (usize, usize) {
    let series = std::env::var("TSDB_BENCH_SERIES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1_000);
    let samples = std::env::var("TSDB_BENCH_SAMPLES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(60);
    (series, samples)
}

/// Builds a block set with `series` series of `samples` one-minute samples.
///
/// Values are `job_index * 1000 + sample_index` so a counter reset never happens
/// by accident and an aggregation over the result is easy to sanity check.
pub fn dataset(series: usize, samples: usize) -> (TempDir, Arc<BlockSet>) {
    let dir = TempDir::new("dataset");
    // The block writer is shared with the tests: a benchmark on fake blocks
    // would measure the fake, not the reader.
    #[path = "../../tests/support/mod.rs"]
    mod support;
    let specs: Vec<support::SeriesSpec> = (0..series)
        .map(|index| {
            let samples: Vec<(i64, f64)> = (0..samples)
                .map(|step| {
                    (
                        TS + step as i64 * MINUTE,
                        (index as f64) * 1000.0 + step as f64,
                    )
                })
                .collect();
            support::SeriesSpec::new(
                &[
                    ("__name__", "http_requests_total"),
                    ("job", if index % 2 == 0 { "api" } else { "web" }),
                    ("instance", &format!("host-{index}")),
                ],
                &samples,
            )
        })
        .collect();

    let mut spec = support::BlockSpec::new(
        "01BENCH0000000000000000001",
        TS,
        TS + samples as i64 * MINUTE,
    );
    for item in specs {
        spec.push_series(item);
    }
    support::write_block(dir.path(), &spec);

    let catalog = BlockCatalog::open_default(dir.path()).expect("catalog");
    let set = Arc::new(BlockSet::new(catalog).expect("block set"));
    (dir, set)
}

/// Statistics of a repeated measurement.
#[derive(Debug, Clone, Copy)]
pub struct Stats {
    /// Number of runs.
    pub runs: usize,
    /// Fastest run.
    pub min: Duration,
    /// Median run.
    pub median: Duration,
    /// 95th percentile.
    pub p95: Duration,
    /// Slowest run.
    pub max: Duration,
}

impl Stats {
    /// Formats the statistics in milliseconds for a report table.
    pub fn row(&self, label: &str) -> String {
        format!(
            "| {label} | {:.3} | {:.3} | {:.3} | {:.3} | {} |",
            self.min.as_secs_f64() * 1000.0,
            self.median.as_secs_f64() * 1000.0,
            self.p95.as_secs_f64() * 1000.0,
            self.max.as_secs_f64() * 1000.0,
            self.runs
        )
    }
}

/// Runs `body` `runs` times (after one warm-up) and summarises the timings.
pub fn measure<F: FnMut()>(runs: usize, mut body: F) -> Stats {
    // One warm-up run: the first query pays for page-cache misses and lazy
    // allocations that no later run pays again.
    body();
    let mut timings = Vec::with_capacity(runs);
    for _ in 0..runs {
        let started = Instant::now();
        body();
        timings.push(started.elapsed());
    }
    timings.sort();
    let median = timings[timings.len() / 2];
    let p95 = timings[(timings.len() * 95 / 100).min(timings.len() - 1)];
    Stats {
        runs,
        min: timings[0],
        median,
        p95,
        max: *timings.last().unwrap(),
    }
}

/// Prints the table header the report uses.
pub fn header(title: &str) {
    println!("\n## {title}\n");
    println!("| Case | min ms | p50 ms | p95 ms | max ms | runs |");
    println!("|---|---:|---:|---:|---:|---:|");
}
