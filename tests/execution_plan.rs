//! P2.1 acceptance: the DataFusion scan plan.
//!
//! What is checked is the contract a downstream operator is allowed to rely on:
//! the schema of the output, that partitions partition *series* (not samples),
//! that a partition's batches carry series in ascending id order, that the union
//! of the partitions equals a single-partition run, and that an unusable request
//! fails at plan time rather than at the first poll.

mod support;

use std::sync::Arc;

use arrow::array::{Array, Float64Array, Int64Array, RecordBatch, UInt64Array};
use datafusion::execution::{SendableRecordBatchStream, TaskContext};
use datafusion::physical_plan::execution_plan::ExecutionPlanProperties;
use datafusion::physical_plan::{ExecutionPlan, Partitioning};
use futures::StreamExt;
use support::fixtures;
use tsdb_blockset::LabelMatcher;
use tsdb_promql::execution_plan::{Projection, TsdbScanExec};
use tsdb_promql::hints::SelectHints;
use tsdb_promql::partition::PartitionScheme;
use tsdb_promql::schema;
use tsdb_promql::source::ScanOptions;
use tsdb_promql::{Error, Result};

fn plan(set: Arc<tsdb_blockset::BlockSet>, partitions: usize) -> TsdbScanExec {
    let hints = SelectHints::instant(
        support::TS + 9 * support::MINUTE,
        support::TS + 9 * support::MINUTE,
    )
    .with_lookback(60 * support::MINUTE);
    TsdbScanExec::try_new(
        set,
        Vec::new(),
        hints,
        Projection::Float,
        PartitionScheme::new(partitions),
        64,
        4096,
        ScanOptions::default(),
    )
    .expect("plan")
}

/// Drains one partition, blocking on the stream with a trivial executor.
fn collect_partition(plan: &TsdbScanExec, partition: usize) -> Result<Vec<RecordBatch>> {
    let context = Arc::new(TaskContext::default());
    let stream: SendableRecordBatchStream = plan
        .execute(partition, context)
        .map_err(|error| Error::InvalidQuery(error.to_string()))?;
    futures::executor::block_on(async move {
        let mut stream = stream;
        let mut batches = Vec::new();
        while let Some(item) = stream.next().await {
            match item {
                Ok(batch) => batches.push(batch),
                Err(error) => return Err(Error::InvalidQuery(error.to_string())),
            }
        }
        Ok(batches)
    })
}

fn rows(batches: &[RecordBatch]) -> Vec<(u64, i64, f64)> {
    let mut out = Vec::new();
    for batch in batches {
        let ids = batch
            .column(0)
            .as_any()
            .downcast_ref::<UInt64Array>()
            .unwrap();
        let timestamps = batch
            .column(1)
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap();
        let values = batch
            .column(2)
            .as_any()
            .downcast_ref::<Float64Array>()
            .unwrap();
        for row in 0..batch.num_rows() {
            out.push((ids.value(row), timestamps.value(row), values.value(row)));
        }
    }
    out
}

#[test]
fn the_plan_declares_its_schema_partitions_and_boundedness() {
    let (_dir, set) = fixtures::simple_set();
    let exec = plan(Arc::clone(&set), 3);

    assert_eq!(exec.name(), "TsdbScanExec");
    assert_eq!(exec.schema(), schema::sample_schema());
    assert!(exec.children().is_empty(), "a scan is a leaf");
    // `ExecutionPlanProperties` is implemented for `&dyn ExecutionPlan`, which is
    // also how DataFusion itself inspects a plan.
    let as_plan: &dyn ExecutionPlan = &exec;
    // `Partitioning` has no `PartialEq` arm for `UnknownPartitioning`, so the
    // variant is matched instead of compared.
    match as_plan.output_partitioning() {
        Partitioning::UnknownPartitioning(count) => assert_eq!(*count, 3),
        other => panic!("expected unknown partitioning, got {other:?}"),
    }
    assert_eq!(
        as_plan.boundedness(),
        datafusion::physical_plan::execution_plan::Boundedness::Bounded
    );
    // The executor's own description mentions what it will read.
    let rendered = datafusion::physical_plan::displayable(&exec)
        .one_line()
        .to_string();
    assert!(rendered.contains("TsdbScanExec"), "{rendered}");
    assert!(rendered.contains("projection=Float"), "{rendered}");
}

#[test]
fn a_single_partition_emits_every_row_in_series_order() {
    let (_dir, set) = fixtures::simple_set();
    let exec = plan(Arc::clone(&set), 1);
    let batches = collect_partition(&exec, 0).expect("collect");

    // Schema of every batch matches the declared one, otherwise DataFusion would
    // reject the stream downstream.
    for batch in &batches {
        assert_eq!(batch.schema(), schema::sample_schema());
    }

    let rows = rows(&batches);
    assert_eq!(rows.len(), 30, "3 series x 10 samples inside the lookback");

    // series_id ascends and never goes back, because a series is not split.
    let mut previous = None;
    for (id, _, _) in &rows {
        if let Some(previous) = previous {
            assert!(*id >= previous, "series ids must not go backwards");
        }
        previous = Some(*id);
    }
    // Timestamps ascend inside each series.
    let mut last_by_series = std::collections::HashMap::new();
    for (id, timestamp, _) in &rows {
        if let Some(previous) = last_by_series.insert(*id, *timestamp) {
            assert!(*timestamp > previous, "timestamps must ascend per series");
        }
    }
}

#[test]
fn partitions_together_equal_one_partition() {
    let (_dir, set) = fixtures::two_blocks();
    let single = {
        let exec = plan(Arc::clone(&set), 1);
        rows(&collect_partition(&exec, 0).expect("collect"))
    };

    for partitions in [2usize, 3, 5] {
        let exec = plan(Arc::clone(&set), partitions);
        let mut all = Vec::new();
        for partition in 0..partitions {
            all.extend(rows(&collect_partition(&exec, partition).expect("collect")));
        }
        // Partition order does not matter; the set of (series, ts, value) does.
        let mut single = single.clone();
        single.sort_by(|a, b| a.partial_cmp(b).unwrap());
        all.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(all, single, "{partitions} partitions must cover the same rows");
    }
}

#[test]
fn a_series_is_never_split_between_two_partitions() {
    let (_dir, set) = fixtures::two_blocks();
    let exec = plan(Arc::clone(&set), 3);

    let mut owners: std::collections::HashMap<u64, Vec<usize>> = std::collections::HashMap::new();
    for partition in 0..3 {
        for (id, _, _) in rows(&collect_partition(&exec, partition).expect("collect")) {
            owners.entry(id).or_default().push(partition);
        }
    }
    for (id, partitions) in owners {
        let mut unique = partitions.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(
            unique.len(),
            1,
            "series {id} appears in partitions {partitions:?}"
        );
    }
}

#[test]
fn an_out_of_range_partition_is_a_plan_error() {
    let (_dir, set) = fixtures::simple_set();
    let exec = plan(Arc::clone(&set), 1);
    match exec.execute(1, Arc::new(TaskContext::default())) {
        Ok(_) => panic!("partition 1 of 1 must be rejected"),
        Err(error) => assert!(error.to_string().contains("out of range"), "{error}"),
    }
}

#[test]
fn contiguous_partitioning_is_refused_with_a_reason() {
    let (_dir, set) = fixtures::simple_set();
    let error = TsdbScanExec::try_new(
        set,
        Vec::new(),
        SelectHints::instant(support::TS, support::TS),
        Projection::Float,
        // Needs a series count the streaming scan does not have.
        tsdb_promql::partition::PartitionScheme::contiguous(2),
        64,
        1024,
        ScanOptions::default(),
    )
    .expect_err("contiguous partitioning must be refused");
    assert!(
        error.to_string().contains("round-robin"),
        "the message must say what to use instead: {error}"
    );
}

#[test]
fn an_invalid_regex_fails_when_the_plan_is_built() {
    let (_dir, set) = fixtures::simple_set();
    let error = TsdbScanExec::try_new(
        set,
        vec![LabelMatcher::regex("job", "a[")],
        SelectHints::instant(support::TS, support::TS),
        Projection::Float,
        PartitionScheme::new(1),
        64,
        1024,
        ScanOptions::default(),
    )
    .expect_err("an invalid regex must not produce a plan");
    assert!(matches!(error, Error::BlockSet(_)), "{error}");
}

#[test]
fn an_empty_result_is_an_empty_stream_not_an_error() {
    let (_dir, set) = fixtures::simple_set();
    let hints = SelectHints::instant(support::TS, support::TS);
    let exec = TsdbScanExec::try_new(
        Arc::clone(&set),
        vec![LabelMatcher::equal("__name__", "does_not_exist")],
        hints,
        Projection::Float,
        PartitionScheme::new(2),
        64,
        1024,
        ScanOptions::default(),
    )
    .expect("plan");

    for partition in 0..2 {
        let batches = collect_partition(&exec, partition).expect("collect");
        assert!(batches.is_empty(), "partition {partition} must be quiet");
    }
}

#[test]
fn the_scan_never_emits_a_batch_of_the_wrong_kind() {
    let (_dir, set) = fixtures::prom_set();
    let hints = SelectHints::range(1_700_000_000_000, 1_700_000_900_000, 900_000)
        .with_lookback(3_600_000);
    let exec = TsdbScanExec::try_new(
        Arc::clone(&set),
        Vec::new(),
        hints,
        Projection::Float,
        PartitionScheme::new(1),
        64,
        64,
        ScanOptions::default(),
    )
    .expect("plan");

    // The fixture holds integer and float histograms as well as floats, and a
    // float projection cannot represent them: the scan must refuse, naming the
    // reason, instead of dropping those series. (The error crosses the
    // DataFusion boundary as a message, so it is checked as one.)
    let error = collect_partition(&exec, 0).expect_err("must refuse");
    let message = error.to_string();
    assert!(message.contains("another kind"), "{message}");
    assert!(message.contains("unsupported"), "{message}");
}

#[test]
fn a_histogram_projection_reads_the_histogram_series() {
    let (_dir, set) = fixtures::prom_set();
    let hints = SelectHints::range(1_700_000_000_000, 1_700_000_900_000, 900_000)
        .with_lookback(3_600_000);
    let exec = TsdbScanExec::try_new(
        Arc::clone(&set),
        vec![LabelMatcher::equal("__name__", "diff_hist_int")],
        hints,
        Projection::IntHistogram,
        PartitionScheme::new(1),
        64,
        4096,
        ScanOptions::default(),
    )
    .expect("plan");
    let batches = collect_partition(&exec, 0).expect("collect");
    assert!(!batches.is_empty(), "the integer histogram series is there");
    let total: usize = batches.iter().map(|batch| batch.num_rows()).sum();
    assert!(total > 1, "several samples expected, got {total}");
    for batch in &batches {
        assert_eq!(batch.schema(), schema::int_histogram_schema());
        // Counts stay u64 all the way to the consumer.
        let counts = batch
            .column(3)
            .as_any()
            .downcast_ref::<arrow::array::UInt64Array>()
            .unwrap();
        assert!(!counts.is_empty());
        let max = counts.iter().flatten().max().unwrap();
        assert!(max > (1u64 << 53), "counts above 2^53 survive, got {max}");
    }
}

#[test]
fn a_cancelled_scan_reports_cancelled_through_the_stream() {
    let (_dir, set) = fixtures::simple_set();
    let cancellation = tsdb_blockset::Cancellation::new();
    cancellation.cancel();
    let options = ScanOptions::default().with_cancellation(cancellation);
    let hints = SelectHints::instant(support::TS, support::TS);
    let exec = TsdbScanExec::try_new(
        Arc::clone(&set),
        Vec::new(),
        hints,
        Projection::Float,
        PartitionScheme::new(1),
        64,
        1024,
        options,
    )
    .expect("plan");

    let error = collect_partition(&exec, 0).expect_err("must be cancelled");
    assert!(error.to_string().contains("cancelled"), "{error}");
}

#[test]
fn the_batch_size_does_not_change_the_rows() {
    let (_dir, set) = fixtures::two_blocks();
    let hints = SelectHints::instant(
        support::TS + 9 * support::MINUTE,
        support::TS + 9 * support::MINUTE,
    )
    .with_lookback(60 * support::MINUTE);

    let build = |batch_series: usize| {
        TsdbScanExec::try_new(
            Arc::clone(&set),
            Vec::new(),
            hints,
            Projection::Float,
            PartitionScheme::new(1),
            2,
            4096,
            ScanOptions::default(),
        )
        .expect("plan")
        .with_batch_series(batch_series)
    };

    let small = rows(&collect_partition(&build(1), 0).expect("collect"));
    let large = rows(&collect_partition(&build(8), 0).expect("collect"));
    assert_eq!(small, large);
}

/// The number of batches a batch-sized plan produces is at least the number of
/// series it pages through, which is the observable form of "does not materialise
/// everything at once".
#[test]
fn batches_are_bounded_by_the_configured_series_count() {
    let (_dir, set) = fixtures::simple_set();
    let hints = SelectHints::instant(support::TS, support::TS);
    let exec = TsdbScanExec::try_new(
        Arc::clone(&set),
        Vec::new(),
        hints,
        Projection::Float,
        PartitionScheme::new(1),
        64,
        4096,
        ScanOptions::default(),
    )
    .expect("plan")
    .with_batch_series(1);

    let batches = collect_partition(&exec, 0).expect("collect");
    assert_eq!(batches.len(), 3, "one batch per series");
    for batch in &batches {
        let ids = batch
            .column(0)
            .as_any()
            .downcast_ref::<UInt64Array>()
            .unwrap();
        let mut unique = ids.values().to_vec();
        unique.dedup();
        assert_eq!(unique.len(), 1, "a batch never mixes two series here");
    }
}
