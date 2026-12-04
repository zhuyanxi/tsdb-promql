//! Builds block sets out of a parsed `.test` file, one per phase.
//!
//! The runner in `tsdb_promql::conformance` deliberately knows nothing about
//! blocks: it takes one `SeriesSource` per phase. This module supplies the other
//! half, so a `.test` file can be turned into real on-disk blocks and queried end
//! to end.
//!
//! Timestamps are used **as written**: `load 1m` with `0+10x10` produces samples
//! at 0, 60000, ... and `eval instant at 5m` evaluates at 300000. Shifting them
//! would mean rewriting every expectation in the file, which is exactly the kind
//! of translation that hides a bug.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::Arc;

use tsdb_blockset::BlockSet;
use tsdb_promql::conformance::{parse_label_set, TestFile};
use tsdb_promql::Result;

use super::fixtures::open;
use super::{write_block, BlockSpec, SeriesSpec, TempDir};

/// Series of one phase, merged by canonical label set.
type MergedSeries = std::collections::BTreeMap<Vec<(String, String)>, Vec<(i64, f64)>>;

/// One block set per phase, in file order.
///
/// A phase with no series gets an empty directory, which opens as an empty block
/// set: `clear` followed by `eval` must see no data, not an error.
pub fn block_sets_for(file: &TestFile) -> Result<Vec<(TempDir, Arc<BlockSet>)>> {
    let mut out = Vec::with_capacity(file.phases.len());
    for (index, phase) in file.phases.iter().enumerate() {
        let dir = TempDir::new(&format!("phase{index}"));
        if phase.series.is_empty() {
            let set = open(dir.path())?;
            out.push((dir, set));
            continue;
        }

        // `load` appends to the store, so two load blocks in one phase can name
        // the same series twice. A TSDB has one record per label set, so the
        // samples are merged here; writing two records would make the index
        // non-ascending and the block unreadable.
        let mut merged: MergedSeries = BTreeMap::new();
        for series in &phase.series {
            let pairs = parse_label_set(&series.selector)?;
            merged
                .entry(pairs)
                .or_default()
                .extend(series.samples.iter().copied());
        }

        let mut min_time = i64::MAX;
        let mut max_time = i64::MIN;
        let mut series_specs: Vec<SeriesSpec> = Vec::new();
        for (pairs, mut samples) in merged {
            // A label set defined twice in the same phase: Prometheus' test
            // storage keeps the later sample for a duplicated timestamp, so the
            // last one wins here too (`dedup_by_key` would keep the first).
            samples.sort_by_key(|(timestamp, _)| *timestamp);
            let mut deduped: Vec<(i64, f64)> = Vec::with_capacity(samples.len());
            for (timestamp, value) in samples {
                match deduped.last_mut() {
                    Some((last, last_value)) if *last == timestamp => *last_value = value,
                    _ => deduped.push((timestamp, value)),
                }
            }
            let samples = deduped;
            let rendered: Vec<(&str, &str)> = pairs
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_str()))
                .collect();
            for (timestamp, _) in &samples {
                min_time = min_time.min(*timestamp);
                max_time = max_time.max(*timestamp);
            }
            series_specs.push(SeriesSpec::new(&rendered, &samples));
        }

        let mut spec = BlockSpec::new(
            &format!("01TESTPHASE{index:013}"),
            min_time,
            max_time.saturating_add(1),
        );
        for series in series_specs {
            spec.push_series(series);
        }
        write_block(dir.path(), &spec);
        let set = open(dir.path())?;
        out.push((dir, set));
    }
    Ok(out)
}
