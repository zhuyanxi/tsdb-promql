# Performance

> Measured with `cargo bench` on the development machine, not extrapolated from a
> microbenchmark. Read the caveats in §4 before quoting any number: this is a
> *reference* evaluator, and several costs below are properties of that choice,
> not of the adapter.

## 1. Method

* `benches/common/mod.rs` writes real TSDB blocks with the same writer the tests
  use, then measures the whole path: block open, index lookup, postings, chunk
  decode, cross-block merge, Arrow conversion (where relevant) and evaluation.
* Each case runs once to warm the page cache, then 10–20 times; the table shows
  min / p50 / p95 / max.
* Results are discarded through `std::hint::black_box`, so nothing is optimised
  away and nothing is measured that a caller would not pay.
* Size is controlled by the environment, so the same binary measures a fixture or
  a realistic data set:
  `TSDB_BENCH_SERIES=20000 TSDB_BENCH_SAMPLES=120 cargo bench`.

## 2. Data set

1000 series x 60 one-minute samples in one block, two `job` values and 1000
`instance` values. Every series is a monotonic counter, so `rate()` never has to
apply a reset correction.

## 3. Results

### 3.1 Instant selector

| Case | min ms | p50 ms | p95 ms | max ms | runs |
|---|---:|---:|---:|---:|---:|
| `http_requests_total` (1000 series) | 2.354 | 2.449 | 3.709 | 3.709 | 20 |
| `http_requests_total{job="api"}` (500) | 1.102 | 1.139 | 1.292 | 1.292 | 20 |
| `http_requests_total{job=~"api\|web"}` (1000) | 2.239 | 2.315 | 2.403 | 2.403 | 20 |
| `http_requests_total{instance="host-1"}` (1) | 0.005 | 0.005 | 0.009 | 0.009 | 20 |
| adapter only: scan + read samples, no evaluation | 2.146 | 2.238 | 2.433 | 2.433 | 20 |

Reading 1000 series costs about 2.2 ms, and the evaluator adds roughly 0.2 ms on
top — the adapter is the cost, which is what a data-source layer should look
like. A single-series lookup is 5 µs: the index does the work, not a scan.

### 3.2 Range query

| Case | min ms | p50 ms | p95 ms | max ms | runs |
|---|---:|---:|---:|---:|---:|
| `http_requests_total`, 11 steps | 4.856 | 5.468 | 5.986 | 5.986 | 10 |
| `rate(http_requests_total[5m])`, 11 steps | 6.585 | 6.987 | 9.719 | 9.719 | 10 |
| `increase(http_requests_total[1h])`, 11 steps | 29.770 | 35.009 | 41.909 | 41.909 | 10 |

### 3.3 One step, widening window

| Case | min ms | p50 ms | p95 ms | max ms | runs |
|---|---:|---:|---:|---:|---:|
| `rate(http_requests_total[5m])` | 2.294 | 2.325 | 2.369 | 2.369 | 10 |
| `rate(http_requests_total[30m])` | 5.709 | 5.878 | 6.737 | 6.737 | 10 |
| `rate(http_requests_total[1h])` | 10.767 | 11.285 | 11.720 | 11.720 | 10 |

Cost scales with samples read, not with series alone: a 1h window over 60 samples
of history reads the whole block.

### 3.4 Aggregation

| Case | min ms | p50 ms | p95 ms | max ms | runs |
|---|---:|---:|---:|---:|---:|
| `sum(...)` | 2.320 | 2.885 | 5.510 | 5.510 | 20 |
| `sum by (job)` | 2.295 | 2.381 | 3.001 | 3.001 | 20 |
| `avg by (job)` | 2.284 | 2.368 | 3.043 | 3.043 | 20 |
| `count by (job)` | 2.289 | 2.347 | 2.491 | 2.491 | 20 |
| `max by (instance)` (1000 groups) | 2.482 | 2.650 | 3.000 | 3.000 | 20 |
| `topk(5, ...)` | 2.273 | 2.326 | 2.607 | 2.607 | 20 |
| `quantile(0.9, ...)` | 2.193 | 2.212 | 2.451 | 2.451 | 20 |
| `sum by (job)` over 11 steps | 4.770 | 4.924 | 5.388 | 5.388 | 10 |
| `topk(5, ...)` over 11 steps | 4.667 | 4.758 | 4.946 | 4.946 | 10 |

Grouping cost is invisible next to the 2.2 ms read: 2 groups and 1000 groups cost
the same, which is what a hash map over 1000 samples should do. A range query
costs about twice a single step because the samples are read once and evaluated
eleven times.

## 4. Caveats — read before quoting

1. **The evaluator materialises each selector's window** (gap G6). Memory grows
   with *series x samples in the window*, not with the result size. That is why
   the 1h window is 5–10x the 5m window: it reads 60 samples per series instead of
   five. A production engine streams per step; this one does not.
2. **No spill, no parallelism.** Aggregations are in-memory and single-threaded.
   The DataFusion plan can be executed per partition, but nothing here schedules
   partitions concurrently.
3. **One block only.** Cross-block merging, overlap resolution and tombstone
   handling are `tsdb-blockset`'s cost and are not isolated by these numbers.
4. **Not a comparison with Prometheus.** There is no side-by-side here; the
   numbers say what this crate costs, not whether it is competitive.
5. **Fixture-sized.** 1000 series is not a high-cardinality production target.
   The task list's "evaluate on real high-cardinality data" item is therefore
   *not* done — see §5.

## 5. What is still open

| Item | Status |
|---|---|
| Instant selector latency | measured |
| Range vector latency and samples/s | measured (latency); samples/s can be derived from the window |
| Rate/increase latency | measured |
| Aggregation latency | measured |
| Scaling in block count, series count, time range | only series count and window width are swept here |
| Concurrent queries: P50/P95/P99, RSS, CPU | **not measured** — needs a load harness |
| Arrow batch size / partition count / memory limit effects | **not measured** |
| Real high-cardinality data | **not measured** |

These are recorded as open rather than approximated: a benchmark table that
silently covers half the question is worse than one that says which half.

## 6. Reproducing

```sh
cargo bench                                   # the numbers above
TSDB_BENCH_SERIES=20000 TSDB_BENCH_SAMPLES=120 cargo bench   # a heavier set
```
