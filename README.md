# tsdb-promql

PromQL over immutable Prometheus TSDB blocks, in Rust.

`tsdb-promql` is the third crate of a stack: [`tsdb-reader`](https://crates.io/crates/tsdb-reader)
reads one block, [`tsdb-blockset`](https://crates.io/crates/tsdb-blockset) presents
many blocks as one logical data set, and this crate exposes that data set to a
PromQL engine as a `SeriesSource`, in Arrow batches, behind a DataFusion scan.

```text
PromQL AST ──► SeriesSource ──► BlockSet ──► SampleStream
     │              │                             │
 matchers +     lazy, cancel,              Arrow RecordBatch
 time range     error-propagating                 │
     │                                            ▼
     └────────────► DataFusion ExecutionPlan ──► evaluation
```

## What it does

* converts a PromQL selector into a matcher list and a physical read range,
  including Prometheus' half-open window `(t-range, t]`;
* streams series and samples out of `tsdb-blockset` lazily, without materialising
  the whole result;
* converts samples into three lossless Arrow schemas (float, integer histogram,
  float histogram), keeping integer counts above 2^53 exact and stale markers
  recognisable;
* provides a DataFusion `ExecutionPlan` whose partitions never split a series;
* evaluates a documented PromQL subset — instant selectors, range vectors,
  aggregations, the counter family, `*_over_time`, element-wise math,
  `label_replace`/`label_join`, `absent`/`scalar`/`vector`/`sort` — and
  **refuses everything else with a named error**;
* runs Prometheus `.test` files and emits a machine-readable conformance report.

## What it does not do

No scraping, no alerting, no rules, no HTTP API, no writes, and no full PromQL
engine. Histogram *data* is read, written by the test fixtures and carried through
to Arrow; histogram *arithmetic* is not implemented. `docs/compatibility.md` lists
the supported surface and the gaps; `docs/conformance.md` is the measured verdict
for each one.

## Example

```rust
use std::sync::Arc;
use tsdb_blockset::{BlockCatalog, BlockSet};
use tsdb_promql::query::{execute, Query, QueryResult};
use tsdb_promql::source::BlockSetSource;

let set = Arc::new(BlockSet::new(BlockCatalog::open_default(
    "/var/lib/prometheus".as_ref(),
)?)?);
let source = BlockSetSource::new(&set);

let query = Query::instant("rate(http_requests_total[5m])", 1_700_000_000_000);
if let QueryResult::Vector(samples) = execute(&query, &source)? {
    for sample in samples {
        println!("{} {:?}", sample.labels, sample.value);
    }
}
# Ok::<(), tsdb_promql::Error>(())
```

As a DataFusion scan:

```rust,no_run
# use std::sync::Arc;
# use tsdb_blockset::{BlockCatalog, BlockSet};
# use tsdb_promql::execution_plan::{Projection, TsdbScanExec};
# use tsdb_promql::hints::SelectHints;
# use tsdb_promql::partition::PartitionScheme;
# use tsdb_promql::source::ScanOptions;
# fn main() -> Result<(), tsdb_promql::Error> {
let set = Arc::new(BlockSet::new(BlockCatalog::open_default("/data".as_ref())?)?);
let plan = TsdbScanExec::try_new(
    set,
    Vec::new(),
    SelectHints::range(1_700_000_000_000, 1_700_000_900_000, 900_000),
    Projection::Float,
    PartitionScheme::new(4),
    256,   // series per page (see gap G3)
    8192,  // row cap per batch
    ScanOptions::default(),
)?;
# let _ = plan;
# Ok(())
# }
```

## Pinned dependencies

| Crate | Version |
|---|---|
| `tsdb-reader` | `=0.3.0` |
| `tsdb-blockset` | `=0.1.1` |
| `promql-rs` | `=0.1.1` |
| `arrow` | `=60.2.0` |
| `datafusion` | `=56.0.0` |

Exact pins on purpose: `tsdb-blockset` re-exports `tsdb-reader` types, and Arrow
must match what DataFusion resolves to. `docs/baseline.md` records the upgrade
procedure.

## Documents

| File | Contents |
|---|---|
| `docs/baseline.md` | P2.0: version matrix, what `promql-rs` actually provides, decisions D1–D5, known gaps G1–G7 |
| `docs/compatibility.md` | the PromQL subset that works, the divergences inside it, what is refused, and the measured result against Prometheus' own suite |
| `docs/conformance.md` | generated from the `.test` suite: pass / fail / skip per case |
| `docs/research-promql-engine.md` | 从适配器走向独立编译器的深度调研：分层、决策、风险与里程碑 |
| `tests/data/` | 外部参照数据：上游 parser 用例（含 commit 与 sha256）与 763 条语料表达式门禁 |
| `docs/task-stories.md` | 71 个事项的详细用户故事：验收标准（Given–When–Then）、范围、依赖、Done 状态与执行顺序 |
| `docs/task-backlog.md` | 11 个 Epic + 71 个事项，含验收标准、依赖与 Sprint 计划（`docs/task-backlog.csv` 可直接导入 Jira） |
| `docs/parser-decision.md` | whether to replace the pinned parser with `prometheus-community/promql-rs`: what it is, what it costs, and the experiment that decides |
| `docs/performance.md` | measured latency, concurrency, partition and batch-size effects, the high-cardinality curve, heap vs RSS, and what is not measured |

## Tests

```sh
cargo test --all-targets          # unit, integration, doctests
cargo bench                       # the numbers in docs/performance.md
cargo bench --bench concurrency   # P50/P95/P99, throughput, CPU, RSS under load
cargo bench --bench memory        # Rust heap vs RSS vs mapped block pages
cargo bench --bench scaling       # latency vs series count, 1k to 20k
UPDATE_CONFORMANCE=1 cargo test --test conformance   # regenerate docs/conformance.md
# run the official Prometheus corpus and print where the gaps are
cargo run --release --example official_conformance -- \
  /path/to/prometheus/promql/promqltest/testdata
```

## License

MIT. The block under `tests/data/prom-block` is test data from the `tsdb-reader`
crate, also MIT.
