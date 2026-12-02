//! Builds a block set out of a parsed `.test` file.
//!
//! The runner in `tsdb_promql::conformance` deliberately knows nothing about
//! blocks: it takes a `SeriesSource`. This module supplies the other half, so a
//! `.test` file can be turned into real on-disk blocks and queried end to end.
//!
//! Timestamps are used **as written**: `load 1m` with `0+10x10` produces samples
//! at 0, 60000, ... and `eval instant at 5m` evaluates at 300000. Shifting them
//! would mean rewriting every expectation in the file, which is exactly the kind
//! of translation that hides a bug.

#![allow(dead_code)]

use std::sync::Arc;

use tsdb_blockset::BlockSet;
use tsdb_promql::conformance::{parse_label_set, TestFile};
use tsdb_promql::Result;

use super::fixtures::open;
use super::{write_block, BlockSpec, SeriesSpec, TempDir};

/// Writes one block holding every series of the file and opens it.
///
/// One block per file on purpose: the `.test` format has no notion of blocks, so
/// a file that needs a block seam says so in `docs/compatibility.md` terms and is
/// covered by the block-level tests instead.
pub fn block_set_for(file: &TestFile) -> Result<(TempDir, Arc<BlockSet>)> {
    let dir = TempDir::new("conformance");
    let mut min_time = i64::MAX;
    let mut max_time = i64::MIN;
    let mut series_specs: Vec<SeriesSpec> = Vec::new();

    for series in &file.series {
        let pairs = parse_label_set(&series.selector)?;
        let rendered: Vec<(&str, &str)> = pairs
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let samples: Vec<(i64, f64)> = series.samples.clone();
        for (timestamp, _) in &samples {
            min_time = min_time.min(*timestamp);
            max_time = max_time.max(*timestamp);
        }
        series_specs.push(SeriesSpec::new(&rendered, &samples));
    }

    if series_specs.is_empty() {
        return Err(tsdb_promql::Error::InvalidQuery(format!(
            "{}: nothing to load",
            file.name
        )));
    }

    // The block range is half-open, so the last sample needs one more
    // millisecond. A negative min is legal (a file may load at -5m) and the
    // writer accepts it.
    let spec = BlockSpec::new(
        "01ZZZZZZZZZZZZZZZZZZZZZZZZ",
        min_time,
        max_time.saturating_add(1),
    )
    .series(series_specs[0].clone());
    let mut spec = spec;
    for series in series_specs.into_iter().skip(1) {
        spec.push_series(series);
    }

    write_block(dir.path(), &spec);
    let set = open(dir.path())?;
    Ok((dir, set))
}
