# P2.0 Technical baseline

> Status: **decided**. This document is the input for every later task in
> `tsdb-promql-task-list.md` (P2.1–P2.7). It records the pinned versions, what
> the upstream crates actually provide, the decision that follows from that, and
> the compatibility gaps that are accepted for now.

## 1. Pinned versions

| Crate | Version | Why exactly this one |
|---|---|---|
| `tsdb-reader` | `=0.3.0` | The version `tsdb-blockset 0.1.1` re-exports types from. A different one is an API change here. |
| `tsdb-blockset` | `=0.1.1` | The version whose `Definition of Done` the task list requires. |
| `promql-rs` | `=0.1.1` (candidate replacement under evaluation: `docs/parser-decision.md`) | Latest published version; parser only (see §2). |
| `arrow` | `=60.2.0` | The version `datafusion 56.0.0` resolves to, so the graph holds exactly one Arrow. |
| `datafusion` | `=56.0.0` | Requires `arrow ^60.1.0`; no default features, so the scan plan only pulls the physical-plan traits. |

Verified resolved tree (`Cargo.lock`): one `arrow 60.2.0`, one `datafusion
56.0.0`, `tsdb-reader 0.3.0`, `tsdb-blockset 0.1.1`, `promql-rs 0.1.1`.

**Upgrade policy.** All five are exact pins (`=`), not ranges. Upgrading is a
reviewed change that must:

1. rebuild and re-run the full suite (`cargo test --all-targets`);
2. regenerate the conformance report (`P2.7`) and diff it against the committed
   one — a change in the pass/fail counts is either a fix or a regression, never
   "expected";
3. for `tsdb-reader`/`tsdb-blockset`, wait for a matching release pair, because
   `tsdb-blockset` re-exports `tsdb-reader`'s `LabelMatcher`, `MatchType`,
   `TimeRange`, `Span` and `CounterResetHint`;
4. for `arrow`, move `datafusion` in the same commit or not at all.

### 1.3 Feature flags

The compiler layers introduced by Jira TSDB-12 are behind additive feature flags.
The flags encode the dependency direction, so Cargo enforces it before the CI check
(TSDB-13) exists:

| Feature | Turns on | Depends on |
|---|---|---|
| `skeleton` (default) | `syntax`, `semantics`, `plan`, `runtime` | — |
| `syntax` | lexer/parser/AST contract | — |
| `semantics` | types, labels, time, signatures | `syntax` |
| `plan` | logical IR + planner | `semantics` |
| `runtime` | native vectorized executor | `plan` |
| `backend-datafusion` | DataFusion lowering | `plan` (not `runtime`) |

`--no-default-features` reproduces the pre-TSDB-12 crate exactly (the same 312
tests and the same corpus numbers). The layers currently contain contracts and
placeholders only: each entry point returns `Error::Unsupported` naming the Jira item
that fills it in, so a build with the flags on adds types and typed refusals, never
behaviour.

Cargo enforces the *positive* half of the direction (a layer cannot be built without
the one it sits on). The *negative* half — `syntax` must not reach for `arrow`,
`runtime` must not reach for `datafusion`, no layer may import the legacy
`promql-rs` AST — is checked by `tests/boundaries.rs` (TSDB-13), which runs as part
of `cargo test --all-targets` and reports the file, the line, the reason and the fix
for each violation. An override is written `// boundary-allow: <reason>` on the line,
and a reason shorter than eight characters is itself a violation.

### 1.4 Error categories

Every failure carries a `Category` naming the stage that refused it, and a stable
code that does not change when the message does:

| Category | Code | Raised when |
|---|---|---|
| `Parse` | `E_PARSE` | the text is not PromQL |
| `Semantic` | `E_SEMANTIC` | it parses but is invalid: type, grouping, selector, arguments |
| `Plan` | `E_PLAN` | valid query, but lowering it failed (a compiler bug or a refused combination) |
| `Execution` | `E_EXECUTION` | the plan ran and the data, a batch or a conversion failed |
| `Resource` | `E_RESOURCE` | a configured bound was exceeded; retrying with a larger bound may work |
| `Cancelled` | `E_CANCELLED` | the caller stopped the query |
| `Unsupported` | `E_UNSUPPORTED` | this build refuses that construct on purpose |

`Unsupported` is the only category that is not a pipeline stage: it is a verdict, and
it can be raised from any stage. The conformance runner counts it as *skipped* rather
than *failed*, which is why the distinction has to survive in the error type and not
just in a message prefix.

`Error::category()` is total — every variant maps to exactly one category, and the
unit test that pins the mapping stops compiling when a variant is added. Foreign
failures keep their own variant (`BlockSet`, `Arrow`, `DataFusion`) because the cause
matters for recovery, but they all report `Execution` as their category; a cancelled
read reports `Cancelled`, because the caller asked for it and nothing is wrong.

## 2. What `promql-rs 0.1.1` actually is

Researched from the published crate, not from its README:

```text
promql-rs-0.1.1/
├── src/ast.rs        425 lines  — expression tree
├── src/function.rs   359 lines  — a static table of 68 function signatures
├── src/parser.rs     475 lines  — pest grammar → AST
├── src/promql.pest              — the grammar
└── src/lib.rs          6 lines  — `pub mod ast; pub mod function; pub mod parser;`
```

Dependencies: `pest`, `pest_derive`, `lazy_static`. There is **no** engine, **no**
`SeriesSource` trait, **no** DataFusion integration, **no** Arrow types, and
**no** conformance harness. The crate description is literally "A PromQL parser".

This contradicts the premise of the task list ("复用 `promql-rs` 的 Parser /
Engine", "实现 `promql-rs` 的 `SeriesSource` Adapter", "运行所选版本已有的
Prometheus Conformance 测试"). The premise does not hold for any published
version of the crate.

### 2.1 Parser coverage, measured

Probed with `examples/probe.rs` against 0.1.1. Parses correctly:

* vector selectors, all four match operators, metric name + `{...}`;
* matrix selectors `up[5m]`, offsets (`offset 1h30m`), `@ <ts>` / `@ start()` /
  `@ end()`, subqueries `rate(up[5m:1m])`;
* aggregations with `by`/`without` in both positions, `topk`, `count_values`,
  `quantile`;
* binary operators including `bool`, `on(...)`, `ignoring(...)`,
  `group_left(...)`;
* number literals `1e3`, `0x10`, `Inf`, `NaN`, `-Inf`;
* 68 function names, including `histogram_quantile`, `rate`, `increase`,
  `irate`, `delta`, `resets`, `*_over_time`.

Rejected or broken at 0.1.1:

| Input | Behaviour | Consequence |
|---|---|---|
| `time()`, `pi()` (any zero-argument function) | **panics** — `Option::unwrap()` on `None` in `parse_function_call` | a library must never panic on input; guarded, see G1 |
| `foo:bar:baz` | parse error | recording-rule metric names are unsupported |
| `up{"job"="api"}` | parse error | quoted label names are unsupported |
| `up offset -5m` | parse error | negative offsets are unsupported |

## 3. Decisions

### D1 — `promql-rs` is used as a **parser only**; the evaluation layer is a
bounded reference evaluator in this crate

Alternatives considered:

| Option | Verdict |
|---|---|
| Upstream contribution (add an engine to `promql-rs`) | Correct long-term, but out of scope for this crate and blocks P2.2–P2.5 on an unreviewed upstream change. Not rejected, deferred. |
| Maintain a fork with an engine | Same cost as writing the evaluator, plus a permanent merge burden for P2.x. Rejected for now. |
| Use a different crate with an engine | No Rust crate in the surveyed set pairs a PromQL engine with DataFusion and a `SeriesSource` seam. Rejected: it would mean adopting a whole query server. |
| **Write a bounded evaluator here** | **Chosen.** The task list's §1.2 forbids "一套完整的 PromQL Engine" *unless* an explicit evaluation says otherwise; this is that evaluation. |

Scope of the deviation, stated plainly:

* the evaluator covers the subset P2.2–P2.5 ask about (instant selector, range
  vector, `rate`/`increase`/`delta`, aggregations) and **refuses everything else
  with `Error::Unsupported`** rather than approximating it;
* it is a *reference* implementation: correct and inspectable, not
  latency-optimised;
* the adapter — the actual deliverable of P2.1 — is independent of it. The
  evaluator consumes `SeriesSource`, so replacing it with a real engine touches
  [`src/query`] and nothing else.

### D2 — the physical read range is computed once, in `hints`

Prometheus' windows are `(t-range, t]` and `(t-lookback, t]`; `TimeRange` is
`[start, end)`. The translation is `min = start - offset - window + 1`,
`max = end - offset + 1`, with saturating arithmetic. It lives in exactly one
function, is unit-tested at both edges, and is never re-derived downstream.

### D3 — three Arrow schemas, not one

Float samples, integer histograms and float histograms cannot share a column
without converting one of them, and the task list forbids converting integer
histogram counts to `f64`. A batch is therefore homogeneous. Stale markers stay
the reserved NaN payload in the float schema — the same representation the TSDB
uses — so no side-channel column is needed.

### D4 — series are never split across partitions

A partition owns whole series (round-robin or contiguous). Splitting a series
would give each partition half of a `rate()` window, which produces a wrong
number rather than an error.

### D5 — `SelectHints` are *time hints*, not PromQL semantics

The adapter converts a hint into a byte-level read range and stops there.
`lookback` and `range` are widths, not evaluation logic: nothing in the adapter
decides that a series is "stale", which sample is "the last one", or how
`rate()` extrapolates. Those belong to the evaluator.

## 4. The `tsdb-blockset` data contract vs. what an engine needs

| Engine requirement | `tsdb-blockset` provision | Status |
|---|---|---|
| stable series identity within a query | `LogicalSeries::id()` → `SeriesId`, allocated per query | ✅ |
| complete label set | `LogicalSeries::labels()` → canonical `Labels` | ✅ |
| ordered samples | `SampleStream::next_sample`, k-way merge by timestamp | ✅ |
| one stream per series across blocks | `MergedSeriesSet`, same label set merges | ✅ |
| timestamps as stored | `Sample::timestamp: i64` ms, no snapping | ✅ |
| float / int histogram / float histogram | `SampleValue` enum, integer counts preserved | ✅ |
| stale markers | `Sample::is_stale()`, payload preserved | ✅ |
| lazy iteration | `next()` / `next_sample()` per step | ✅ |
| cancellation | `Cancellation::check()` per step | ✅ |
| error propagation | `Error` propagated, never swallowed | ✅ |
| **owned (`'static`) cursors** | iterators borrow the `BlockSet` | ❌ **G3** |
| **per-series sample bounds** | none | ⚠️ added by this crate |
| **histogram series in fixtures** | the test writer now encodes `ENC_HISTOGRAM` chunks, verified by round-trip | ✅ **G4 closed** |

The contract is sufficient. The one real gap is that `MergedSeriesSet<'a>`
borrows the block set, which cannot satisfy DataFusion's `'static` stream; see
G3 for the chosen bridge.

## 5. Known gaps (accepted, tracked)

| Id | Gap | Impact | Mitigation |
|---|---|---|---|
| **G1** | `promql-rs` panics on zero-argument functions | a query could abort the process | every parse goes through `catch_unwind`; returns `Error::Parse`. Regression test in `tests/baseline_parser.rs` |
| **G2** | `promql-rs` regex dialect (grammar-level) and `tsdb-reader`'s `regex` crate are not RE2 | exotic expressions may match differently than Prometheus | documented; the anchored semantics are shared, tests cover the common operators |
| **G3** | no owned cursor in `tsdb-blockset`; DataFusion needs `'static` | the DataFusion scan re-opens a series set per page, so its cost is `O(series^2 / page)`: measured **20.7x slower than the adapter at 20 000 series** (988 ms vs 48 ms), and each extra partition multiplies the metadata walk (8 partitions = 2.4x the wall clock of 1) | `PagedCursor` with a 1024-series default page (2.7x better than 256 at 20k, +10 MiB); one partition until the cursor is owned; correctness pinned by a page-size-invariance test. Real fix: owned cursors upstream (`docs/performance.md` §5.2) |
| **G4** | ~~the test block writer emits float chunks only~~ **closed**: `tests/support/histogram.rs` writes integer histogram chunks (bit-level encoder written against the decoder), `tests/histogram_writer.rs` round-trips them, and float histograms still come from `tests/data/prom-block` | float-histogram chunks are still not writable (`ENC_FLOAT_HISTOGRAM`); nothing in the corpus needed them for *loading* | `docs/compatibility.md` §5.4 records what the data layer now supports and what it still refuses |
| **G5** | binary operators, subqueries, `@` evaluation and most functions are not evaluated | those queries fail with `Error::Unsupported`. Measured on the official corpus: 2130 of 2569 cases are refused (histogram arithmetic and parser syntax dominate), and the 439 that run agree with Prometheus 433 times | documented in `docs/compatibility.md` §5, including the 5 divergences; parser still accepts more than the evaluator supports |
| **G6** | no spill; aggregation is in-memory | high-cardinality aggregation is bounded by memory, not by disk | documented; the evaluator is a reference implementation |
| **G7** | `absent`, `sort`, `label_replace` etc. are parsed but not evaluated | same as G5 | same as G5 |

## 6. Minimal parse example

`examples/parse.rs` parses an expression without touching any block, and
`cargo run --example parse -- 'sum(rate(x[5m])) by (job)'` prints the AST. This
is the "smallest runnable Parser example" the task asks for; the Engine half of
that acceptance item is covered by D1 and lands with P2.2.
