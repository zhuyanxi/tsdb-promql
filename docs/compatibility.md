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

## 5. Measured against the official suite

Corpus: `prometheus/prometheus` at `bdb168c3de14` (2026-12-03), the 23 `.test` files
of `promql/promqltest/testdata`, 2569 `eval` blocks.

| | Cases | Share |
|---|---:|---:|
| Enumerated | 2569 | 100% |
| Refused with a named reason | 2381 | 92.7% |
| **Evaluated** | **188** | 7.3% |
| Matched Prometheus exactly | 183 | **97.3% of evaluated** |
| Diverged | 5 | 2.7% of evaluated |

The 7.3% is the honest headline, and the number to quote is the last one: **when
this crate can run a case, it agrees with Prometheus 183 times out of 188.** The
rest are refusals, not wrong answers.

### 5.1 Why 2381 cases were refused

| Cause | Cases |
|---|---:|
| native histograms (in the data or the expectation) | 1451 |
| `promql-rs` cannot parse the syntax | 504 |
| binary operators | 115 |
| functions not implemented (`sum_over_time`, `label_replace`, `round`, ...) | 158 |
| `expect ordered` / `expect string` / other verdict forms | 33 |
| quoted metric names, `@st`, subqueries, ... | 120 |

Native histograms dominate because the test block writer has no encoder for them:
a phase containing one is marked not-evaluable rather than run against partial
data. 1451 of 2569 cases therefore cannot be attempted at all without an encoder
and histogram arithmetic — that is the single biggest gap, and it is a data-layer
gap, not an evaluator gap.

### 5.2 The five divergences

| Case | What Prometheus does | What this crate does | Verdict |
|---|---|---|---|
| `sum by (__name__) (rate({env="1"}[10m]))` | **fails**: aggregation partitions by the not-yet-dropped name, then two series collide | returns one series | ours, and Prometheus' own comment calls the failure "an accidental side effect of delayed `__name__` label dropping" |
| `-{job="api"}` (two series differing only by name) | **fails**: same duplicate-labelset accident | returns one series | same |
| `-{__name__=~'testmetric1\|testmetric2'}` | **fails**: PromQL has no single-quoted strings | parses (promql-rs is more permissive) | parser leniency; a query that should be rejected is accepted |
| `-http_requests_total{...}` in `type_and_unit.test` | drops the `__type__` / `__unit__` metadata labels from results | keeps them | divergence; stripping metadata labels is not implemented |

Two of the five are cases where **this crate is closer to the documented
semantics than Prometheus is**: eager `__name__` dropping cannot produce the
duplicate label sets that Prometheus' delayed dropping produces. One is a parser
that accepts too much, and two are a missing `__type__`/`__unit__` rule.

### 5.3 What the corpus changed in the code

Measuring found three real bugs and one wrong fixture, all fixed:

1. `a+bxN` was read as N samples; Prometheus means the start value plus N
   repetitions (**N + 1**). Every series was missing its last sample, which read
   as "no data" at exactly the times the tests evaluate.
2. `rate()`, `increase()`, `delta()`, `irate()`, `idelta()`, `resets()` and unary
   `-` did not drop `__name__`. `sum by (__name__) (rate(x[5m]))` then grouped per
   metric instead of once — a silent change of meaning.
3. `sum()` and `avg()` used plain summation. Prometheus compensates the rounding
   error, so `2 + 8 + 1e100 - 1e100` is 10 (not 0), and `avg` divides each value
   by the count before accumulating so that four values near 1e308 average
   without overflowing.
4. `_xN` in a `load` line means N empty steps, while `a+bxN` means N repetitions
   after the first value — the two are not symmetric, and the fixture in this
   repository had encoded the wrong reading of `0+1x10`.

### 5.4 Reproducing

```sh
git clone --depth 1 https://github.com/prometheus/prometheus /tmp/prometheus
cargo run --release --example official_conformance -- \
  /tmp/prometheus/promql/promqltest/testdata
```

Writes `target/official-conformance.json` with every case and prints the tables
above. The corpus itself is not vendored: it is third-party data under the
Apache-2.0 license, and a copy would go stale silently.

## 5. How the statement is kept honest

* `tests/conformance.rs` runs `.test` files (Prometheus' own format) through the
  evaluator and writes a machine-readable report with pass / fail / skip counts;
* `docs/conformance.md` is generated from that report and committed
  (`UPDATE_CONFORMANCE=1 cargo test --test conformance`), so a change in the
  supported surface shows up as a diff; the test fails when it is stale;
* every row above that says ✅ has at least one test that would fail if the
  behaviour changed, and every row that says ❌ has a test asserting the error.
