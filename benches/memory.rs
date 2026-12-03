//! Memory: what the block set and the evaluator actually cost.
//!
//! **This is a separate binary on purpose.** Measuring heap bytes needs a global
//! allocator, and a counter shared by all threads is itself a contention point —
//! installing it in the concurrency benchmark made eight threads slower than one
//! for reasons that had nothing to do with the query path. Latency and heap
//! accounting are therefore measured apart.
//!
//! Three numbers, and the difference between them is the interesting part:
//!
//! | Number | Source | What it contains |
//! |---|---|---|
//! | Rust heap | a counting `GlobalAlloc` | `Vec`s, `RecordBatch`es, label sets, results |
//! | Peak heap | the same, high-water mark | the largest the heap ever got |
//! | RSS | the kernel (`proc_pidinfo` / `/proc`) | heap + mmap'd block pages + allocator slack |
//!
//! Heap minus RSS is the part no allocator can see, which is exactly the part a
//! reader is asked about when it says "memory grows".

#[path = "common/mod.rs"]
mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use tsdb_promql::query::{execute, Query};
use tsdb_promql::source::{BlockSetSource, ScanOptions};

/// Counts live Rust heap bytes so they can be reported apart from RSS.
struct Counting;

static HEAP_CURRENT: AtomicUsize = AtomicUsize::new(0);
static HEAP_PEAK: AtomicUsize = AtomicUsize::new(0);

impl Counting {
    fn add(bytes: usize) {
        let current = HEAP_CURRENT.fetch_add(bytes, Ordering::Relaxed) + bytes;
        HEAP_PEAK.fetch_max(current, Ordering::Relaxed);
    }

    fn sub(bytes: usize) {
        HEAP_CURRENT.fetch_sub(bytes, Ordering::Relaxed);
    }
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            Counting::add(layout.size());
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        Counting::sub(layout.size());
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let moved = unsafe { System.realloc(pointer, layout, new_size) };
        if !moved.is_null() {
            if new_size >= layout.size() {
                Counting::add(new_size - layout.size());
            } else {
                Counting::sub(layout.size() - new_size);
            }
        }
        moved
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn heap_mib() -> f64 {
    HEAP_CURRENT.load(Ordering::Relaxed) as f64 / (1024.0 * 1024.0)
}

fn peak_mib() -> f64 {
    HEAP_PEAK.load(Ordering::Relaxed) as f64 / (1024.0 * 1024.0)
}

fn reset_peak() {
    HEAP_PEAK.store(HEAP_CURRENT.load(Ordering::Relaxed), Ordering::Relaxed);
}

fn rss_mib() -> String {
    match common::rss_kb() {
        Some(kb) => format!("{:.1}", kb as f64 / 1024.0),
        None => "n/a".to_string(),
    }
}

fn main() {
    let (series, samples) = common::dataset_size();
    let (dir, set) = common::dataset(series, samples);
    let last = common::TS + (samples as i64 - 1) * common::MINUTE;
    println!(
        "# Memory\n\n{series} series x {samples} one-minute samples, one block ({}).",
        dir.path().display()
    );
    if common::under_cargo_test() {
        println!("(smoke run under `cargo test --all-targets`; no numbers to read)");
    }
    println!(
        "\n`heap before` and `heap after` bracket the phase; `peak` is the high-water mark during it,\nwhich is the number that decides whether a query can run at all."
    );

    println!("\n## Phases\n");
    println!("| Phase | heap before MiB | heap after MiB | peak MiB | RSS MiB |");
    println!("|---|---:|---:|---:|---:|");
    println!(
        "| before any query | {:.1} | {:.1} | - | {} |",
        heap_mib(),
        heap_mib(),
        rss_mib()
    );

    let source = BlockSetSource::new(&set);

    // 1. Mapping the index. This is the block set's own cost and it is mostly
    //    mmap, so RSS should move and the heap should barely move.
    let before = heap_mib();
    reset_peak();
    let first = execute(&Query::instant("http_requests_total", last), &source).expect("query");
    let result_series = first.len();
    let heap_after_first = heap_mib();
    let rss_after_first = rss_mib();
    println!(
        "| index mapped, one instant query ({result_series} series) | {before:.1} | {:.1} | {:.1} | {} |",
        heap_mib(),
        peak_mib(),
        rss_mib()
    );
    drop(first);

    // 2. A wide window: the evaluator materialises every sample of the window,
    //    so this is heap, not mmap.
    let before = heap_mib();
    reset_peak();
    let wide = execute(&Query::instant("rate(http_requests_total[1h])", last), &source)
        .expect("wide query");
    let wide_peak = peak_mib();
    let wide_after = heap_mib();
    println!(
        "| `rate(x[1h])` ({result_series} series, result holds {wide_after:.1} MiB) | {before:.1} | \
         {wide_after:.1} | {wide_peak:.1} | {} |",
        rss_mib()
    );
    drop(wide);
    let after_drop = heap_mib();
    println!(
        "| result dropped | {after_drop:.1} | {after_drop:.1} | - | {} |",
        rss_mib()
    );

    // 3. A range query over the same window: eleven evaluations, one read.
    let before = heap_mib();
    reset_peak();
    let range = execute(
        &Query::range(
            "sum by (job) (rate(http_requests_total[5m]))",
            last - 10 * common::MINUTE,
            last,
            common::MINUTE,
        ),
        &source,
    )
    .expect("range query");
    let range_series = range.len();
    println!(
        "| `sum by (job) (rate(x[5m]))`, 11 steps ({range_series} series) | {before:.1} | {:.1} | \
         {:.1} | {} |",
        heap_mib(),
        peak_mib(),
        rss_mib()
    );
    drop(range);

    // 4. A guard that fires: the bound turns the query into an error instead of
    //    a bigger allocation, which is the only "memory limit" this crate has.
    let guarded = BlockSetSource::with_options(
        &set,
        ScanOptions::default().with_max_samples_per_series(Some(10)),
    );
    let before = heap_mib();
    reset_peak();
    let guarded_result = execute(&Query::instant("http_requests_total[1h]", last), &guarded);
    println!(
        "| guard: `max_samples_per_series = 10` on a 1h window | {before:.1} | {:.1} | {:.1} | {} |",
        heap_mib(),
        peak_mib(),
        rss_mib()
    );

    println!("\n## Reading\n");
    println!(
        "- After the first query the heap is at {heap_after_first:.1} MiB while RSS is at \
         {rss_after_first}: the difference is the mmap'd block index and allocator slack, and no \
         allocator counter can see it."
    );
    println!(
        "- `rate(x[1h])` peaks at {wide_peak:.1} MiB of heap for a result that holds only \
         {wide_after:.1} MiB. The evaluator materialises the whole window (gap G6), so the peak \
         is set by series x samples-in-window, not by the size of the answer."
    );
    println!(
        "- After the result is dropped the heap returns to {after_drop:.1} MiB. RSS does not \
         shrink, because the allocator keeps the pages for the next query: steady state, not a \
         leak."
    );
    match &guarded_result {
        Ok(_) => println!("- The sample bound did NOT fire, which is a bug."),
        Err(error) => println!(
            "- The sample bound fires as an error (`{error}`), so a runaway query stops instead \
             of growing the heap."
        ),
    }
}
