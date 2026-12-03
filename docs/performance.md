# Performance

> Measured with `cargo bench` on the development machine, not extrapolated from a
> microbenchmark. Read the caveats in §6 before quoting any number: this is a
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
* Five binaries: `selector`, `range_query`, `aggregation`, `concurrency` and
  `memory`. The last two answer questions the latency tables cannot.
* RSS and CPU time are read from the kernel (`proc_pidinfo` on macOS,
  `/proc` on Linux, `getrusage` on both) instead of shelling out to `ps`, so the
  measurement does not depend on a subprocess being allowed.
* **`memory` is a separate binary on purpose.** Needing a counting
  `GlobalAlloc` means a shared atomic on every allocation, and installing that in
  the concurrency benchmark made eight threads look 2.4x *slower* than one. That
  was the counter, not the query path: the same sweep without it scales. Keeping
  the two measurements apart is what makes both of them true.

## 2. Data set

1000 series x 60 one-minute samples in one block, two `job` values and 1000
`instance` values. Every series is a monotonic counter, so `rate()` never has to
apply a reset correction. Machine: 10 cores, macOS, release profile.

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

## 4. Concurrency and memory

### 4.1 Concurrent queries

200 requests over one shared `BlockSet`, one thread per client, mixed workload
(plain selector, label-filtered selector, `rate`, and a 11-step `sum by` range
query). CPU is the *process* CPU time divided by wall time, so 200% means two
cores busy.

| threads | P50 ms | P95 ms | P99 ms | max ms | requests/s | CPU % | RSS delta MiB |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 2.290 | 7.241 | 7.533 | 8.442 | 312.4 | 100 | +6.5 |
| 2 | 3.614 | 12.537 | 14.155 | 14.411 | 383.0 | 199 | +8.6 |
| 4 | 3.668 | 11.200 | 11.644 | 13.035 | 791.9 | 394 | +12.1 |
| 8 | 4.914 | 20.449 | 29.810 | 30.615 | 974.5 | 728 | +22.0 |

Two runs agreed within 4% on throughput, so the shape is stable.

* Throughput grows **3.1x from 1 to 8 threads with 7.3 cores busy** — the work is
  CPU-bound, not I/O-bound, because every query walks all matched series and
  decodes their chunks. Concurrency buys CPU, it does not overlap disk.
* Latency degrades as expected under saturation: P50 2.1x, P99 4.0x at 8 threads.
  P95/P99 at 1 thread (7.2 ms against a 2.3 ms median) show the mixed workload's
  range query, not jitter.
* RSS grows about 2.7 MiB per additional thread: each query materialises its own
  window (gap G6), so memory is concurrency x window, not a shared cache.

### 4.2 Partition count

The DataFusion scan executed over P partitions, one thread per partition, with the
row count asserted identical across P.

| partitions | wall ms @1 000 series | wall ms @20 000 series | rows |
|---:|---:|---:|---:|
| 1 | 4.662 | 813.5 | 11 000 / 220 000 |
| 2 | 6.166 | 1 337.3 | identical |
| 4 | 7.437 | 1 472.6 | identical |
| 8 | 11.066 | 1 929.5 | identical |

The penalty is **2.4x at both sizes**, which fits the model: the metadata walk is
`O(P x series)` while the sample read is `O(series)`, so the ratio is set by the
partition count, not by the data size.

**Partitions currently make the scan slower, and the reason is gap G3.** Each
partition re-opens the series set and re-walks the metadata for its share, so the
metadata cost is `O(P x series)`, and that dominates a 4.7 ms scan. Until
`tsdb-blockset` exposes an owned cursor, **run one partition**; the number is
recorded here so the next person does not have to rediscover it, and it is the
measurement that motivates fixing G3 rather than a reason to hide the option.

### 4.3 Arrow batch size

| series/batch | wall ms | batches | rows |
|---:|---:|---:|---:|
| 1 | 5.369 | 1000 | 5000 |
| 16 | 3.925 | 63 | 5000 |
| 64 | 4.143 | 16 | 5000 |
| 256 | 3.825 | 4 | 5000 |

One series per batch costs ~40% more than any larger size (1000 batch
allocations); from 16 upwards the difference is inside noise. The default of 64
sits in the flat region for a reason.

### 4.4 Memory

Rust heap from a counting allocator, RSS from the kernel. `heap before` / `heap
after` bracket each phase; `peak` is the high-water mark during it.

| Phase | heap before MiB | heap after MiB | peak MiB | RSS MiB |
|---|---:|---:|---:|---:|
| before any query | 0.0 | 0.0 | - | 10.2 |
| index mapped, one instant query (1000 series) | 0.0 | 0.5 | 2.3 | 13.5 |
| `rate(x[1h])`, 1000 series (result holds 0.5 MiB) | 0.0 | 0.5 | **27.8** | 41.7 |
| result dropped | 0.0 | 0.0 | - | 41.7 |
| `sum by (job) (rate(x[5m]))`, 11 steps (2 series) | 0.0 | 0.0 | 5.6 | 47.5 |
| guard: `max_samples_per_series = 10` on a 1h window | 0.0 | 0.0 | 0.0 | 47.5 |

* **The index is mapped, not read**: after the first query the heap is 0.5 MiB
  while RSS is 13.5 MiB. That 13 MiB is mmap'd block pages, which no allocator
  counter can see — which is why the two numbers are reported separately.
* **Peak is set by the window, not by the answer**: `rate(x[1h])` peaks at
  27.8 MiB of heap to produce a 0.5 MiB result. 1000 series x 60 samples in the
  window is the materialisation gap G6 describes, and it is the number that would
  decide whether a query can run at all.
* **RSS never shrinks**: after the result is dropped the heap returns to 0.0 MiB
  but RSS stays at 41.7 MiB, because the allocator keeps the pages for the next
  query. Steady state, not a leak — but it does mean "RSS after a query" is a
  high-water mark and should not be read as "memory in use".
* **The only memory limit is a guard**: `max_samples_per_series = 10` turns a 1h
  window into an error at 0.0 MiB peak. There is no pool and no spill (G6), so a
  "memory limit" has nothing to throttle; it can only refuse the query.

## 5. High cardinality

One metric, one block, 60 one-minute samples per series, three samples per chunk.
Each size builds its own block set, so the only variable between rows is the
series count.

![Instant query latency against series count](scaling.svg)

### 5.1 The curve

| series | instant P50 ms | rate P50 ms | sum by P50 ms | us/series | scan series/s | samples/s | paged P50 ms | RSS MiB |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 000 | 2.21 | 2.38 | 2.28 | 2.21 | 122 748 | 7 364 862 | 9.9 | 19.4 |
| 2 000 | 5.05 | 5.50 | 5.16 | 2.53 | 121 614 | 7 296 829 | 25.3 | 27.9 |
| 5 000 | 12.00 | 13.78 | 12.67 | 2.40 | 123 888 | 7 433 271 | 96.0 | 51.7 |
| 10 000 | 26.55 | 30.28 | 27.50 | 2.65 | 121 687 | 7 301 202 | 341.9 | 93.7 |
| 20 000 | 47.63 | 55.13 | 49.81 | 2.38 | 125 586 | 7 535 158 | 987.8 | 187.7 |

These are medians from one run per size. Across runs the 1 000-series row moves
by about ±0.3 ms and the 20 000-series row by ±1 ms; `us/series` stays in
2.2–2.7 in every run, so the conclusions below are not run-to-run artefacts.

* **The curve is linear.** `us/series` stays between 2.2 and 2.7 across a 20x
  range in cardinality, so there is no quadratic term, no hashing cliff and no
  allocator blow-up in the query path. 20 000 series cost 47.6 ms; the rule of
  thumb is **~2.4 us per series per instant query**, i.e. ~0.24 s at 100 000
  series and ~2.4 s at 1 000 000.
* **The adapter is the cost, and it is equally flat**: 122k–126k series/s,
  7.3–7.5M samples/s, unchanged from 1 000 to 20 000 series. Throughput per
  sample does not degrade, so the reader is not the thing that breaks first.
* **`rate()` costs ~13% more than a plain selector** (55.1 vs 47.6 ms at 20 000),
  which is what an extra pass over the points should cost; the extrapolation is
  not a hidden multiplier.
* **`sum by (job)` costs about the same as no aggregation** (49.8 vs 47.6 ms):
  grouping 20 000 series into two groups is free next to decoding them.
* **RSS grows ~9 KB per series** (19.4 MiB at 1 000 to 187.7 MiB at 20 000),
  which is mapped index and touched chunk pages, not heap.

### 5.2 The paged cursor is the thing that breaks

`paged P50` is the same scan through `PagedCursor`, which the DataFusion plan
must use because `execute` needs a `'static` stream (gap G3). The gap widens with
cardinality:

| series | adapter (borrowed) | DataFusion (paged, 256) | ratio |
|---:|---:|---:|---:|
| 1 000 | 2.21 ms | 9.9 ms | 4.5x |
| 2 000 | 5.05 ms | 25.3 ms | 5.0x |
| 5 000 | 12.00 ms | 96.0 ms | 8.0x |
| 10 000 | 26.55 ms | 341.9 ms | 12.9x |
| 20 000 | 47.63 ms | 987.8 ms | **20.7x** |

That is the `O(n^2 / page)` shape of "re-open the series set and skip what was
already emitted". Part of it can be bought back by a bigger page:

| page series | P50 ms @20 000 series | RSS MiB |
|---:|---:|---:|
| 64 | 3 412.9 | 143.1 |
| 256 | 984.3 | 143.1 |
| 1 024 | 366.9 | 153.8 |
| 4 096 | 208.4 | 185.3 |

**Action taken:** `TsdbScanExec::new` now defaults to a 1024-series page instead
of 256 — 2.7x faster at 20 000 series for ~10 MiB more resident memory. The
remaining 4.4x gap (208 ms against 47.6 ms) is the part a page size cannot fix:
it needs an owned cursor in `tsdb-blockset`, which is gap G3, and this table is
the measurement that justifies it.

### 5.3 Concurrency at high cardinality

Same 200-request mixed workload as §4.1, at 20 000 series:

| threads | P50 ms | P95 ms | P99 ms | max ms | requests/s | CPU % |
|---:|---:|---:|---:|---:|---:|---:|
| 1 | 50.7 | 240.8 | 245.7 | 255.4 | 10.9 | 100 |
| 2 | 78.3 | 350.9 | 377.2 | 518.9 | 14.6 | 192 |
| 4 | 84.1 | 349.1 | 397.7 | 418.7 | 28.4 | 392 |
| 8 | 106.9 | 503.5 | 536.0 | 546.8 | 41.8 | 761 |

* Throughput scales 3.8x on 7.6 cores — the same efficiency as at 1 000 series,
  so high cardinality does **not** make concurrency worse per core.
* **The tail is the range query.** P50 is 50.7 ms but P95 is 240.8 ms, because a
  quarter of the workload is an 11-step `sum by (job) (rate(...))` that
  re-evaluates all 20 000 series at every step. At 1 000 series the same mix gave
  P50 2.3 ms / P95 7.2 ms; the ratio blows up because the per-step work is
  proportional to cardinality.
* Capacity rule of thumb: for a 20 000-series metric, budget ~50 ms per instant
  query and ~250 ms per 11-step range query per core, and expect ~11 queries/s
  per core.
* The RSS deltas in this table are per level and dominated by first-touch page
  faults, so they are not additive and not a per-thread cost.

## 6. Caveats — read before quoting

1. **The evaluator materialises each selector's window** (gap G6). Memory grows
   with *series x samples in the window*, not with the result size. That is why
   the 1h window is 5–10x the 5m window: it reads 60 samples per series instead of
   five. A production engine streams per step; this one does not.
2. **No spill, no internal parallelism.** Aggregations are in-memory and a single
   query is single-threaded. The DataFusion plan exposes partitions, but nothing
   in this crate schedules them: the partition benchmark spawns one thread per
   partition itself, which is what a caller would have to do.
3. **One block only.** Cross-block merging, overlap resolution and tombstone
   handling are `tsdb-blockset`'s cost and are not isolated by these numbers.
4. **Not a comparison with Prometheus.** There is no side-by-side here; the
   numbers say what this crate costs, not whether it is competitive.
5. **20 000 synthetic series is not a production block.** §5 measures the curve
   up to 20 000 series and it is linear, but the fixture has one block, one
   metric, uniform labels and 60 samples per series. Many blocks, long histories,
   tombstones and skewed label sets are not covered — see §7.
6. **CPU percentage is process-wide**, so a 8-thread run at 728% could be seven
   cores fully busy or a few cores plus scheduler steal. It distinguishes
   "parallel" from "serial"; it is not a utilisation report.

## 7. What is still open

| Item | Status |
|---|---|
| Instant selector latency | measured (§3.1) |
| Range vector latency and samples/s | measured (§3.2, §3.3) |
| Rate/increase latency | measured (§3.2) |
| Aggregation latency | measured (§3.4) |
| Concurrent queries: P50/P95/P99, throughput, CPU, RSS | measured (§4.1) |
| Arrow batch size | measured (§4.3, flat from 16) |
| Partition count | measured (§4.2) — and currently negative, see G3 |
| Rust heap vs RSS vs mapped pages | measured (§4.4) |
| Scaling in block count | **not measured** — the dataset is one block |
| Scaling in series count | measured to 20 000 series (§5.1) |
| DataFusion memory pool / spill | **not applicable** — no pool, no spill (G6) |
| Real high-cardinality data | partly: 20 000 synthetic series are measured (§5), but a production-shaped 1M-series block is **not** |
| Sub-linear selector pruning | **not applicable yet** — the cost is linear, so there is nothing to prune |

These are recorded as open rather than approximated: a benchmark table that
silently covers half the question is worse than one that says which half.

## 8. Reproducing

```sh
cargo bench                                    # every table above
cargo bench --bench concurrency                # §4.1-4.3
cargo bench --bench memory                     # §4.4
cargo bench --bench scaling                    # §5, the whole ladder
TSDB_BENCH_SCALING="1000,100000" cargo bench --bench scaling   # a custom ladder
TSDB_BENCH_SERIES=20000 TSDB_BENCH_SAMPLES=120 cargo bench   # a heavier set
```

`cargo test --all-targets` also executes the `harness = false` benchmarks, so it
doubles as a smoke test that the bench code paths still work. Under test the
benchmarks detect the missing `--bench` argument and run a 20-series slice instead
of the real sweep, so the whole suite stays under 10 seconds; the real numbers
only come from `cargo bench`.
