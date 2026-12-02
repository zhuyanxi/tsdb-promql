//! Fixtures shared by the integration tests.
//!
//! Two kinds of data are used, on purpose:
//!
//! * blocks written by [`super::write_block`] — timestamps and labels chosen by
//!   the test, which is what block-boundary and merge tests need;
//! * the block Prometheus itself wrote (`tests/data/prom-block`) — the only way
//!   to get real integer histograms with counts above 2^53, float histograms and
//!   stale markers out of a real index without a Go toolchain.
//!
//! ```text
//! TS        = 2023-11-14T22:13:20Z, the usual block start
//! MINUTE    = 60_000 ms
//! ```

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tsdb_promql::Result;
use tsdb_blockset::{BlockCatalog, BlockSet};

use super::{write_block, BlockSpec, SeriesSpec, TempDir, MINUTE, TS};

/// A block set opened from `root` with default policies.
pub fn open(root: &Path) -> Result<Arc<BlockSet>> {
    let catalog = BlockCatalog::open_default(root)?;
    Ok(Arc::new(BlockSet::new(catalog)?))
}

/// Three series over ten one-minute samples in a single block.
///
/// ```text
/// up{job="api"}                       0 1 2 3 4 5 6 7 8 9
/// up{job="web"}                       10 11 ... 19
/// http_requests_total{job="api"}      100 200 ... 1000
/// ```
pub fn simple_set() -> (TempDir, Arc<BlockSet>) {
    let dir = TempDir::new("simple");
    let up_api: Vec<(i64, f64)> = (0..10).map(|i| (TS + i * MINUTE, i as f64)).collect();
    let up_web: Vec<(i64, f64)> = (0..10).map(|i| (TS + i * MINUTE, 10.0 + i as f64)).collect();
    let total: Vec<(i64, f64)> = (0..10)
        .map(|i| (TS + i * MINUTE, 100.0 * (i + 1) as f64))
        .collect();

    let spec = BlockSpec::new("01AAAAAAAAAAAAAAAAAAAAAAAA", TS, TS + 10 * MINUTE)
        .series(SeriesSpec::new(
            &[("__name__", "up"), ("job", "api")],
            &up_api,
        ))
        .series(SeriesSpec::new(
            &[("__name__", "up"), ("job", "web")],
            &up_web,
        ))
        .series(SeriesSpec::new(
            &[("__name__", "http_requests_total"), ("job", "api")],
            &total,
        ));
    write_block(dir.path(), &spec);
    let set = open(dir.path()).expect("open simple set");
    (dir, set)
}

/// The same three metrics split over two adjacent blocks, plus one series that
/// exists only in the second block.
///
/// Block 1 covers `[TS, TS+5m)`, block 2 covers `[TS+5m, TS+10m)`; the samples
/// of a series are contiguous across the boundary, so a correct merge produces
/// the same stream as one block would.
pub fn two_blocks() -> (TempDir, Arc<BlockSet>) {
    let dir = TempDir::new("two_blocks");
    let first: Vec<(i64, f64)> = (0..5).map(|i| (TS + i * MINUTE, i as f64)).collect();
    let second: Vec<(i64, f64)> = (5..10).map(|i| (TS + i * MINUTE, i as f64)).collect();

    let block_one = BlockSpec::new("01BBBBBBBBBBBBBBBBBBBBBBBB", TS, TS + 5 * MINUTE)
        .series(SeriesSpec::new(
            &[("__name__", "up"), ("job", "api")],
            &first,
        ))
        .series(SeriesSpec::new(
            &[("__name__", "up"), ("job", "web")],
            &first,
        ));
    let block_two = BlockSpec::new(
        "01CCCCCCCCCCCCCCCCCCCCCCCC",
        TS + 5 * MINUTE,
        TS + 10 * MINUTE,
    )
    .series(SeriesSpec::new(
        &[("__name__", "up"), ("job", "api")],
        &second,
    ))
    .series(SeriesSpec::new(
        &[("__name__", "up"), ("job", "web")],
        &second,
    ))
    .series(SeriesSpec::new(
        &[("__name__", "up"), ("job", "late")],
        &[(
            TS + 7 * MINUTE,
            1.0,
        )],
    ));
    write_block(dir.path(), &block_one);
    write_block(dir.path(), &block_two);
    let set = open(dir.path()).expect("open two-block set");
    (dir, set)
}

/// A set with one readable block and one whose index is garbage.
///
/// The garbage block is rejected by the catalog, so the set has one queryable
/// block and one [`tsdb_blockset::IgnoredBlock`] with a reason. That is
/// `tsdb-blockset`'s policy, not this crate's: what matters here is that the
/// adapter surfaces the fact instead of pretending the block never existed.
pub fn one_good_one_corrupt() -> (TempDir, Arc<BlockSet>) {
    let dir = TempDir::new("corrupt");
    let good: Vec<(i64, f64)> = (0..5).map(|i| (TS + i * MINUTE, i as f64)).collect();
    write_block(
        dir.path(),
        &BlockSpec::new("01DDDDDDDDDDDDDDDDDDDDDDDD", TS, TS + 5 * MINUTE)
            .series(SeriesSpec::new(
                &[("__name__", "up"), ("job", "api")],
                &good,
            )),
    );
    write_block(
        dir.path(),
        &BlockSpec::new(
            "01EEEEEEEEEEEEEEEEEEEEEEEE",
            TS + 5 * MINUTE,
            TS + 10 * MINUTE,
        )
        .series(SeriesSpec::new(
            &[("__name__", "up"), ("job", "api")],
            &good,
        ))
        .corrupt_index(),
    );
    let set = open(dir.path()).expect("open corrupt set");
    (dir, set)
}

/// A set with one readable block and one whose label space is missing, so the
/// failure happens while reading rather than while opening the block.
///
/// This is the shape of a real read error: the block is queryable, the lookup
/// is not, and the error must reach the caller with the block named.
pub fn one_good_one_broken_postings() -> (TempDir, Arc<BlockSet>) {
    let dir = TempDir::new("broken_postings");
    let good: Vec<(i64, f64)> = (0..5).map(|i| (TS + i * MINUTE, i as f64)).collect();
    write_block(
        dir.path(),
        &BlockSpec::new("01FFFFFFFFFFFFFFFFFFFFFFFF", TS, TS + 5 * MINUTE)
            .series(SeriesSpec::new(
                &[("__name__", "up"), ("job", "api")],
                &good,
            )),
    );
    write_block(
        dir.path(),
        &BlockSpec::new(
            "0100000000000000000000000A",
            TS + 5 * MINUTE,
            TS + 10 * MINUTE,
        )
        .series(SeriesSpec::new(
            &[("__name__", "up"), ("job", "api")],
            &good,
        ))
        .without_postings(),
    );
    let set = open(dir.path()).expect("the blocks open, only lookups fail");
    (dir, set)
}


/// Two counters over ten one-minute samples.
///
/// ```text
/// requests_total{job="api"}  100 150 200  50 100 150 200 250 300 350   (reset at +3m)
/// linear_total{job="api"}      0  10  20  30  40  50  60  70  80  90
/// ```
///
/// The reset makes `requests_total` the interesting case: a naive
/// `last - first` says the counter *fell* by 50 in the window, while the true
/// increase is 200.
pub fn counter_set() -> (TempDir, Arc<BlockSet>) {
    let dir = TempDir::new("counter");
    let requests: Vec<(i64, f64)> = [100.0, 150.0, 200.0, 50.0, 100.0, 150.0, 200.0, 250.0, 300.0, 350.0]
        .iter()
        .enumerate()
        .map(|(i, value)| (TS + i as i64 * MINUTE, *value))
        .collect();
    let linear: Vec<(i64, f64)> = (0..10)
        .map(|i| (TS + i * MINUTE, 10.0 * i as f64))
        .collect();

    let spec = BlockSpec::new("01JJJJJJJJJJJJJJJJJJJJJJJJ", TS, TS + 10 * MINUTE)
        .series(SeriesSpec::new(
            &[("__name__", "requests_total"), ("job", "api")],
            &requests,
        ))
        .series(SeriesSpec::new(
            &[("__name__", "linear_total"), ("job", "api")],
            &linear,
        ));
    write_block(dir.path(), &spec);
    let set = open(dir.path()).expect("open counter set");
    (dir, set)
}

/// A counter whose samples span two blocks, with a reset exactly at the seam.
///
/// ```text
/// block 1 [TS, TS+5m)      0 10 20 30 40
/// block 2 [TS+5m, TS+10m)  5 15 25 35 45     <- reset between 40 and 5
/// ```
///
/// A merge that loses the seam either misses the reset or invents a second one.
pub fn counter_across_blocks() -> (TempDir, Arc<BlockSet>) {
    let dir = TempDir::new("counter_blocks");
    let first: Vec<(i64, f64)> = (0..5).map(|i| (TS + i * MINUTE, 10.0 * i as f64)).collect();
    let second: Vec<(i64, f64)> = (5..10)
        .map(|i| (TS + i * MINUTE, 10.0 * i as f64 - 45.0))
        .collect();
    // i=5 -> 5, i=6 -> 15, ..., i=9 -> 45.

    write_block(
        dir.path(),
        &BlockSpec::new("01KKKKKKKKKKKKKKKKKKKKKKKK", TS, TS + 5 * MINUTE).series(
            SeriesSpec::new(&[("__name__", "seam_total"), ("job", "api")], &first),
        ),
    );
    write_block(
        dir.path(),
        &BlockSpec::new(
            "01LLLLLLLLLLLLLLLLLLLLLLLL",
            TS + 5 * MINUTE,
            TS + 10 * MINUTE,
        )
        .series(SeriesSpec::new(
            &[("__name__", "seam_total"), ("job", "api")],
            &second,
        )),
    );
    let set = open(dir.path()).expect("open seam set");
    (dir, set)
}

/// A counter with a hole in the middle: samples at +0m, +1m, +6m, +7m.
///
/// A window that only covers the hole holds a single point, which is not enough
/// for `rate()`.
pub fn sparse_counter() -> (TempDir, Arc<BlockSet>) {
    let dir = TempDir::new("sparse");
    let samples = vec![
        (TS, 0.0),
        (TS + MINUTE, 10.0),
        (TS + 6 * MINUTE, 60.0),
        (TS + 7 * MINUTE, 70.0),
    ];
    write_block(
        dir.path(),
        &BlockSpec::new("01MMMMMMMMMMMMMM0000000000", TS, TS + 8 * MINUTE)
            .series(SeriesSpec::new(
                &[("__name__", "sparse_total"), ("job", "api")],
                &samples,
            )),
    );
    let set = open(dir.path()).expect("open sparse set");
    (dir, set)
}


/// Four series of one metric with constant, distinct values for the ten-minute
/// span, plus one series of a second metric.
///
/// ```text
/// node_load{job="api", instance="a"} = 1
/// node_load{job="api", instance="b"} = 2
/// node_load{job="web", instance="c"} = 4
/// node_load{job="web", instance="d"} = 8
/// node_load_other{job="api", instance="a"} = 100
/// ```
///
/// Constant values make an instant aggregation at any step predictable without
/// involving the lookback logic that P2.2 already covers.
pub fn aggregation_set() -> (TempDir, Arc<BlockSet>) {
    let dir = TempDir::new("aggregation");
    let constant = |value: f64| -> Vec<(i64, f64)> {
        (0..10).map(|i| (TS + i * MINUTE, value)).collect()
    };

    let spec = BlockSpec::new("01NNNNNNNNNNNNNNNNNNNNNNNN", TS, TS + 10 * MINUTE)
        .series(SeriesSpec::new(
            &[("__name__", "node_load"), ("job", "api"), ("instance", "a")],
            &constant(1.0),
        ))
        .series(SeriesSpec::new(
            &[("__name__", "node_load"), ("job", "api"), ("instance", "b")],
            &constant(2.0),
        ))
        .series(SeriesSpec::new(
            &[("__name__", "node_load"), ("job", "web"), ("instance", "c")],
            &constant(4.0),
        ))
        .series(SeriesSpec::new(
            &[("__name__", "node_load"), ("job", "web"), ("instance", "d")],
            &constant(8.0),
        ))
        .series(SeriesSpec::new(
            &[
                ("__name__", "node_load_other"),
                ("job", "api"),
                ("instance", "a"),
            ],
            &constant(100.0),
        ));
    write_block(dir.path(), &spec);
    let set = open(dir.path()).expect("open aggregation set");
    (dir, set)
}


/// A float series that ends with a Prometheus stale marker.
///
/// ```text
/// up{job="api"}  0 1 2 STALE          (one sample per minute)
/// up{job="web"}  10 11 12 13 14       (keeps going)
/// ```
///
/// A stale marker is a float sample whose value is the reserved NaN payload, so
/// the block writer produces a real one; the reader has to hand it over
/// untouched for the marker to be recognisable.
pub fn float_stale_set() -> (TempDir, Arc<BlockSet>) {
    let dir = TempDir::new("float_stale");
    let stale = f64::from_bits(tsdb_reader::chunkenc::STALE_NAN_BITS);
    let api = vec![
        (TS, 0.0),
        (TS + MINUTE, 1.0),
        (TS + 2 * MINUTE, 2.0),
        (TS + 3 * MINUTE, stale),
    ];
    let web: Vec<(i64, f64)> = (0..5)
        .map(|i| (TS + i * MINUTE, 10.0 + i as f64))
        .collect();
    let spec = BlockSpec::new("01PPPPPPPPPPPPPPPPPPPPPPPP", TS, TS + 5 * MINUTE)
        .series(SeriesSpec::new(
            &[("__name__", "up"), ("job", "api")],
            &api,
        ))
        .series(SeriesSpec::new(
            &[("__name__", "up"), ("job", "web")],
            &web,
        ));
    write_block(dir.path(), &spec);
    let set = open(dir.path()).expect("open stale set");
    (dir, set)
}

/// Three blocks holding the same three series, one minute apart.
///
/// Used for the identity guarantee: one label set must produce one series and
/// one id per query, no matter how many blocks contribute.
pub fn three_blocks() -> (TempDir, Arc<BlockSet>) {
    let dir = TempDir::new("three_blocks");
    for (index, ulid) in [
        "01QQQQQQQQQQQQQQQQQQQQQQQ0",
        "01QQQQQQQQQQQQQQQQQQQQQQQ1",
        "01QQQQQQQQQQQQQQQQQQQQQQQ2",
    ]
    .iter()
    .enumerate()
    {
        let start = TS + index as i64 * 3 * MINUTE;
        let samples: Vec<(i64, f64)> = (0..3)
            .map(|i| (start + i * MINUTE, (index as i64 * 3 + i) as f64))
            .collect();
        let mut spec = BlockSpec::new(ulid, start, start + 3 * MINUTE);
        for job in ["api", "web", "extra"] {
            spec.push_series(SeriesSpec::new(
                &[("__name__", "up"), ("job", job)],
                &samples,
            ));
        }
        write_block(dir.path(), &spec);
    }
    let set = open(dir.path()).expect("open three-block set");
    (dir, set)
}

/// Path of the block Prometheus wrote, copied from `tsdb-reader`'s test data.
///
/// It holds `diff_float_a`, `diff_float_b`, `diff_hist_int` and
/// `diff_hist_float`, integer histograms with `2^60`-scale counts, float
/// histograms, stale markers and a tombstone interval, over
/// `[1700000000000, 1700000900000)`.
pub fn prom_block() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/prom-block/01M70C8VV61N5H5VWXB17HQQ1S")
}

/// Opens `tests/data/prom-block` as a one-block set.
pub fn prom_set() -> (TempDir, Arc<BlockSet>) {
    let dir = TempDir::new("prom");
    let target = dir.path().join("01M70C8VV61N5H5VWXB17HQQ1S");
    copy_dir(&prom_block(), &target);
    let set = open(dir.path()).expect("open prometheus block");
    (dir, set)
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("create block dir");
    for entry in std::fs::read_dir(from).expect("read fixture block") {
        let entry = entry.expect("fixture entry");
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).expect("copy fixture file");
        }
    }
}
