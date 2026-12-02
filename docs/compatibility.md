# PromQL compatibility statement

> **Read this before claiming compatibility.** `tsdb-promql` implements a
> *subset* of PromQL. Queries outside the subset fail with
> `Error::Unsupported`, never with a wrong answer. The statement below is the
> contract; `docs/baseline.md` explains why the subset exists (decision D1) and
> `docs/conformance.md` (generated with the conformance runner) records which
> official test cases pass today.

## 1. Statement

**Partially compatible, for the specific surface listed in §2.** Not "PromQL
compatible". A query that parses is not a query that works: `promql-rs` accepts
far more syntax than this crate evaluates, so the parser is not evidence of
support.

## 2. Supported

### Selectors

| Feature | Status | Notes |
|---|---|---|
| `metric` | ✅ | becomes `__name__="metric"` |
| `{label="v"}`, `!=`, `=~`, `!~` | ✅ | fully anchored regex, missing label = `""` |
| `{__name__=~"..."}` | ✅ | |
| `offset <duration>` | ✅ | shifts both window edges |
| `@ <timestamp>`, `@ start()`, `@ end()` | ✅ | pins the selector's evaluation time |
| `metric[5m]` | ✅ | window `(t-range, t]` |
| selector as a standalone instant query | ✅ | returns a vector |
| range selector as an instant query | ✅ | returns a matrix |

### Functions

| Function | Status | Notes |
|---|---|---|
| `rate()` | ✅ | full extrapolation, counter-reset correction, zero-point clamp |
| `increase()` | ✅ | same extrapolation, not divided by the window |
| `delta()` | ✅ | gauge variant, resets not corrected |
| `irate()`, `idelta()` | ✅ | last two samples only |
| `resets()` | ✅ | counts drops |
| every other function in `promql-rs`' table (63 of 68) | ❌ | `Error::Unsupported` |
| `time()`, `pi()` | ❌ | `promql-rs` panics on zero-argument calls; the guard returns a parse error (G1) |

### Aggregations

| Feature | Status |
|---|---|
| `sum`, `avg`, `min`, `max`, `count`, `group`, `stddev`, `stdvar` | ✅ |
| `quantile(φ, v)` | ✅ |
| `count_values("label", v)` | ✅ |
| `topk(k, v)`, `bottomk(k, v)` | ✅ |
| `by (...)`, `without (...)`, including `without` dropping `__name__` | ✅ |
| aggregating histogram samples | ❌ `Error::Unsupported` |

### Values and time

| Feature | Status | Notes |
|---|---|---|
| float samples | ✅ | bit-for-bit, including `NaN`/`±Inf` |
| stale markers | ✅ | absents the series; dropped from windows |
| integer histograms | ✅ read, ❌ computed | `.count` etc. survive to the result; no function/aggregation over them |
| float histograms | ✅ read, ❌ computed | same |
| lookback delta | ✅ | default 5m, configurable per query |
| range query (`start`, `end`, `step`) | ✅ | 11 000 point limit |
| `offset` inside a range query | ✅ | |
| subqueries `[5m:1m]` | ❌ | `Error::Unsupported` |
| binary operators (`+ - * / % ^ == != > < >= <= and or unless atan2`) | ❌ | `Error::Unsupported` |
| `bool` modifier | ❌ | part of binary operators |
| unary `-` on floats | ✅ | on histograms ❌ |
| scalar expressions in a range query | ✅ | yields the `{}` series |

## 3. Known divergences inside the supported surface

| Id | Divergence | Effect |
|---|---|---|
| G2 | regex dialect is the `regex` crate, not RE2 | a pattern using RE2-only syntax may be rejected; patterns accepted by both behave the same because anchoring rules match |
| G5 | `rate()` with a single sample in the window | returns nothing, because start-timestamp support is absent; Prometheus can compute a value when the chunk carries a start time |
| G6 | aggregations are in-memory, no spill | a very high-cardinality aggregation uses memory proportional to the group count |
| G8 | `@` on a *range* selector read range | the read is narrowed to the pinned instant, so a range query with `@` reads the same window for every step (correct, but the block read is not widened either) |

Nothing in this table silently changes a number: G5 omits a series, G6 fails
loudly on allocation, G2 rejects or matches exactly as the `regex` crate says,
G8 only affects *how much* is read.

## 4. Not implemented at all

* recording rules, alerting rules, `ALERTS`/`ALERTS_FOR_STATE`;
* Prometheus HTTP API (`/api/v1/query`, `/api/v1/query_range`);
* subqueries, `absent`, `absent_over_time`, `label_replace`, `label_join`,
  `histogram_quantile`, all `*_over_time` functions;
* native-histogram arithmetic (`histogram_quantile` over a rate, `sum` of
  histograms, `histogram_count`, `histogram_sum`);
* anything requiring start timestamps (`.st` of a histogram sample is carried,
  but not used for extrapolation).

Each of these returns an error naming the construct, so a caller can map it to
its own "not supported yet" path instead of showing an empty graph.

## 5. How the statement is kept honest

* `tests/conformance.rs` runs `.test` files (Prometheus' own format) through the
  evaluator and writes a machine-readable report with pass / fail / skip counts;
* `docs/conformance.md` is generated from that report and committed
  (`UPDATE_CONFORMANCE=1 cargo test --test conformance`), so a change in the
  supported surface shows up as a diff; the test fails when it is stale;
* every row above that says ✅ has at least one test that would fail if the
  behaviour changed, and every row that says ❌ has a test asserting the error.
