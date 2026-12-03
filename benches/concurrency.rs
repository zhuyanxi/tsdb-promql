//! Concurrency and memory: the half of the benchmark matrix that latency tables
//! cannot answer.
//!
//! Three questions, each measured rather than argued:
//!
//! 1. **Does concurrency help or hurt?** Per-query P50/P95/P99 and throughput at
//!    1, 2, 4 and 8 client threads over one shared [`BlockSet`].
//! 2. **Do partitions shorten the wall clock?** The DataFusion scan executed over
//!    1, 2, 4 and 8 partitions, with the rows checked to stay identical.
//! 3. **Does the Arrow batch size matter?** 1, 16, 64 and 256 series per batch.
//!
//! Memory is a separate binary (`benches/memory.rs`): a counting allocator is a
//! shared atomic on every allocation, and installing it here made eight threads
//! slower than one for reasons unrelated to the query path.
//!
//! # What the numbers cannot show
//!
//! There is no spill and no memory pool in this crate (gap G6), so there is
//! nothing to sweep for "memory limit". The guards that exist
//! (`max_series`, `max_samples_per_series`) turn a runaway query into an error
//! instead of a bigger allocation; their *cost* is zero and their *effect* is a
//! failed query, which is a correctness property, not a performance one.

#[path = "common/mod.rs"]
mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use datafusion::execution::TaskContext;
use datafusion::physical_plan::ExecutionPlan;
use futures::StreamExt;
use tsdb_promql::execution_plan::{Projection, TsdbScanExec};
use tsdb_promql::hints::SelectHints;
use tsdb_promql::partition::PartitionScheme;
use tsdb_promql::query::{execute, Query};
use tsdb_promql::source::{BlockSetSource, ScanOptions};

// ---------------------------------------------------------------------------
// Workloads
// ---------------------------------------------------------------------------

/// The query mix a dashboard produces: mostly cheap instants, some rates.
fn query_at(step: usize, last: i64) -> Query {
    match step % 4 {
        0 => Query::instant("http_requests_total", last),
        1 => Query::instant(r#"http_requests_total{job="api"}"#, last),
        2 => Query::instant("rate(http_requests_total[5m])", last),
        _ => Query::range(
            "sum by (job) (rate(http_requests_total[5m]))",
            last - 10 * common::MINUTE,
            last,
            common::MINUTE,
        ),
    }
}

fn main() {
    let (series, samples) = common::dataset_size();
    let (dir, set) = common::dataset(series, samples);
    let last = common::TS + (samples as i64 - 1) * common::MINUTE;
    println!(
        "# Concurrency and memory\n\n{series} series x {samples} one-minute samples, one block ({}).",
        dir.path().display()
    );

    concurrency_sweep(&set, last);
    partition_sweep(&set, last);
    batch_size_sweep(&set, last);
}

fn concurrency_sweep(set: &Arc<tsdb_blockset::BlockSet>, last: i64) {
    // 200 requests per level, so P99 has 2 samples behind it and the throughput
    // numbers are stable enough to compare. A shorter run would make P99 noise.
    let requests = if common::under_cargo_test() { 8 } else { 200 };
    let thread_levels: &[usize] = if common::under_cargo_test() {
        &[1, 2]
    } else {
        &[1, 2, 4, 8]
    };

    common::title("concurrent queries (same BlockSet, one per thread)");
    println!(
        "| threads | P50 ms | P95 ms | P99 ms | max ms | requests/s | CPU % | RSS delta MiB |"
    );
    println!("|---:|---:|---:|---:|---:|---:|---:|---:|");

    for &threads in thread_levels {
        // Warm the page cache once at this thread count: the first level would
        // otherwise pay for every later level's I/O.
        warm_up(set, last, threads);

        let rss_before = common::rss_kb();
        let cpu_before = common::cpu_seconds();
        let wall = Instant::now();
        let mut timings: Vec<Duration> = Vec::with_capacity(requests);

        std::thread::scope(|scope| {
            let per_thread = requests / threads;
            let mut handles = Vec::with_capacity(threads);
            for thread_index in 0..threads {
                let set = Arc::clone(set);
                handles.push(scope.spawn(move || {
                    let source = BlockSetSource::new(&set);
                    let mut local = Vec::with_capacity(per_thread);
                    for request in 0..per_thread {
                        let step = thread_index * per_thread + request;
                        let started = Instant::now();
                        let result = execute(&query_at(step, last), &source).expect("query");
                        local.push(started.elapsed());
                        std::hint::black_box(result);
                    }
                    local
                }));
            }
            for handle in handles {
                timings.extend(handle.join().expect("thread"));
            }
        });

        let elapsed = wall.elapsed();
        let cpu_after = common::cpu_seconds();
        let rss_after = common::rss_kb();
        let (p50, p95, p99) = common::percentiles(&mut timings);
        let max = timings.last().copied().unwrap_or_default();
        let throughput = timings.len() as f64 / elapsed.as_secs_f64();
        let cpu = match (cpu_before, cpu_after) {
            (Some(before), Some(after)) => {
                format!("{:.0}", (after - before) / elapsed.as_secs_f64() * 100.0)
            }
            _ => "n/a".to_string(),
        };
        let rss_delta = match (rss_before, rss_after) {
            (Some(before), Some(after)) => format!(
                "{:+.1}",
                (after as f64 - before as f64) / 1024.0
            ),
            _ => "n/a".to_string(),
        };
        println!(
            "| {threads} | {:.3} | {:.3} | {:.3} | {:.3} | {throughput:.1} | {cpu} | {rss_delta} |",
            p50.as_secs_f64() * 1000.0,
            p95.as_secs_f64() * 1000.0,
            p99.as_secs_f64() * 1000.0,
            max.as_secs_f64() * 1000.0
        );
    }
}

fn warm_up(set: &Arc<tsdb_blockset::BlockSet>, last: i64, threads: usize) {
    let source = BlockSetSource::new(set);
    for step in 0..threads {
        let _ = execute(&query_at(step, last), &source).expect("warm-up query");
    }
}

fn partition_sweep(set: &Arc<tsdb_blockset::BlockSet>, last: i64) {
    common::title("DataFusion scan over P partitions (one thread per partition)");
    println!("| partitions | wall ms | rows | rows/s |");
    println!("|---:|---:|---:|---:|");

    let hints = SelectHints::range(last - 10 * common::MINUTE, last, common::MINUTE)
        .with_lookback(5 * common::MINUTE);

    // The row count is pinned across partition counts: a partition scheme that
    // loses or duplicates a series would show up here as well as in the tests.
    let mut reference_rows = None;
    let partition_levels: &[usize] = if common::under_cargo_test() { &[1, 2] } else { &[1, 2, 4, 8] };
    for &partitions in partition_levels {
        let plan = TsdbScanExec::try_new(
            Arc::clone(set),
            Vec::new(),
            hints,
            Projection::Float,
            PartitionScheme::new(partitions),
            256,
            8192,
            ScanOptions::default(),
        )
        .expect("plan");

        // Warm-up, then the measured run.
        let _ = scan_rows(&plan, partitions);
        let started = Instant::now();
        let rows = scan_rows(&plan, partitions);
        let elapsed = started.elapsed();

        match reference_rows {
            None => reference_rows = Some(rows),
            Some(expected) => assert_eq!(rows, expected, "partition count changed the row count"),
        }
        println!(
            "| {partitions} | {:.3} | {rows} | {:.0} |",
            elapsed.as_secs_f64() * 1000.0,
            rows as f64 / elapsed.as_secs_f64()
        );
    }
}

/// Executes every partition on its own thread and returns the row count.
fn scan_rows(plan: &TsdbScanExec, partitions: usize) -> usize {
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(partitions);
        for partition in 0..partitions {
            handles.push(scope.spawn(move || {
                let context = Arc::new(TaskContext::default());
                let stream = plan.execute(partition, context).expect("execute");
                futures::executor::block_on(async {
                    let mut stream = stream;
                    let mut rows = 0;
                    while let Some(batch) = stream.next().await {
                        rows += batch.expect("batch").num_rows();
                    }
                    rows
                })
            }));
        }
        handles
            .into_iter()
            .map(|handle| handle.join().expect("partition thread"))
            .sum()
    })
}

fn batch_size_sweep(set: &Arc<tsdb_blockset::BlockSet>, last: i64) {
    common::title("Arrow batch size (series per batch)");
    println!("| series/batch | wall ms | batches | rows |");
    println!("|---:|---:|---:|---:|");

    let hints = SelectHints::instant(last, last).with_lookback(5 * common::MINUTE);
    let batch_levels: &[usize] = if common::under_cargo_test() { &[1, 64] } else { &[1, 16, 64, 256] };
    for &batch_series in batch_levels {
        let plan = TsdbScanExec::try_new(
            Arc::clone(set),
            Vec::new(),
            hints,
            Projection::Float,
            PartitionScheme::new(1),
            256,
            8192,
            ScanOptions::default(),
        )
        .expect("plan")
        .with_batch_series(batch_series);

        let context = Arc::new(TaskContext::default());
        let started = Instant::now();
        let (batches, rows) = futures::executor::block_on(async {
            let mut stream = plan.execute(0, context).expect("execute");
            let mut batches = 0;
            let mut rows = 0;
            while let Some(batch) = stream.next().await {
                let batch = batch.expect("batch");
                batches += 1;
                rows += batch.num_rows();
            }
            (batches, rows)
        });
        let elapsed = started.elapsed();
        println!(
            "| {batch_series} | {:.3} | {batches} | {rows} |",
            elapsed.as_secs_f64() * 1000.0
        );
    }
}
