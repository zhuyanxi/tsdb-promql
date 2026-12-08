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
| `sum/avg/min/max/count/last/stddev/stdvar/present_over_time()` | ✅ | one value per series from its window |
| `changes()` | ✅ | `NaN -> NaN` is not a change |
| `quantile_over_time(phi, v)` | ✅ | linear interpolation |
| `deriv()`, `predict_linear(v, t)` | ✅ | least-squares fit, per second |
| `abs`, `ceil`, `floor`, `sqrt`, `exp`, `ln`, `log2`, `log10`, `sgn` | ✅ | |
| `round(v[, to])`, `clamp(v, min, max)`, `clamp_min`, `clamp_max` | ✅ | `clamp` with `min > max` returns nothing; `NaN` stays `NaN` |
| `sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `sinh`, `cosh`, `tanh`, `asinh`, `acosh`, `atanh`, `deg`, `rad` | ✅ | |
| `label_replace(v, dst, repl, src, re)` | ✅ | anchored regex, `$1` expansion, empty result deletes the label, destination name validated |
| `label_join(v, dst, sep, src...)` | ✅ | |
| `absent(v)`, `scalar(v)`, `vector(s)`, `sort(v)`, `sort_desc(v)` | ✅ | |
| `timestamp()`, `absent_over_time()`, `holt_winters()`, `histogram_*` | ❌ | `Error::Unsupported` |
| every other function in `promql-rs`' table | ❌ | `Error::Unsupported` |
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

### Which functions drop `__name__`

Measured against the corpus, Prometheus 3.x drops the metric name (and the other
`__`-prefixed pseudo-labels such as `__type__` / `__unit__`) in **every function
that computes a value** — the counter family, `*_over_time`, element-wise math,
`deriv`, `predict_linear`. The exceptions are the ones that do not compute a
value: `label_replace`, `label_join`, `last_over_time` (which returns the last
sample as it was), `sort`, `vector`, `absent`.

A vector may not contain two samples with the same label set; that is an error, not
a silent merge, because it means two series were collapsed into one.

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
| Refused with a named reason | 2130 | 82.9% |
| **Evaluated** | **439** | 17.1% |
| Matched Prometheus exactly | 433 | **98.6% of evaluated** |
| Diverged | 6 | 1.4% of evaluated |

The 17.1% is the honest headline, and the number to quote is the last one: **when
this crate can run a case, it agrees with Prometheus 433 times out of 439.** The
rest are refusals, not wrong answers. Two rounds moved it: the function batch
(183 -> 295, §5.5) and the native-histogram data layer (295 -> 433, §5.4).

### 5.1 Why 2130 cases are still refused

| Cause | Cases |
|---|---:|
| `promql-rs` cannot parse the syntax | 930 |
| native histograms: arithmetic or expectation | 514 |
| binary operators | 308 |
| `histogram_quantile` / `histogram_count` / `histogram_sum` | 132 |
| `absent_over_time`, `timestamp`, `sum_over_time` over a subquery | 74 |
| `expect ordered` / `expect string` / other verdict forms | 24 |
| `@st`, quoted metric names, subqueries | 148 |

The histogram entry is now about **arithmetic and expectations**, not data: since
§5.4 the fixtures can hold native histograms, so 1451 previously untouchable cases
became reachable and 138 of them pass. What remains is `histogram_quantile` (72),
`histogram_count` / `histogram_sum` (60), and cases whose *expected* value is a
histogram literal (the comparison layer only speaks floats).

### 5.2 The six divergences

All six live in `name_label_dropping.test` and they are one difference, not six:
Prometheus drops `__name__` **lazily**, so a function inside `label_replace` can
still read it, and an aggregation can still group on it. This crate drops the name
**eagerly**, at the point the value is computed.

| Case | Prometheus | This crate |
|---|---|---|
| `label_replace(rate({env="1"}[10m]), "my_name", "rate_$1", "__name__", ...)` | `__name__` is still visible inside `rate()`, so it produces two distinct series | the name is already gone, so both series collapse and the query fails with "vector cannot contain metrics with the same labels" |
| the same with `label_join`, `__name__` as destination | same | same |
| `sum by (__name__) (rate({env="1"}[10m]))` | **fails**: the aggregation partitions on the not-yet-dropped name, then two series collide | returns one group |
| `label_replace(sum by (__name__) (...), ...)` | group carries `__name__="metric_total"` | group has no name |

Which is right? Prometheus' own test file says it is testing an *"accidental side
effect of delayed `__name__` label dropping"*, and its documentation says the name
is dropped by these functions. Eager dropping cannot produce the duplicate-label
errors, but it also cannot reproduce the two cases that rely on the name still
being there. Emulating the leak would mean carrying a hidden label through
evaluation — a much larger change than the behaviour is worth — so this stays a
documented divergence rather than a bug.

#### Which functions keep the metric name

The six cases above are about *when* the name is dropped. This is about *who* drops it,
and the signature table's `drops_metric_name` is where the answer lives. Every entry of
the keep-list cites its evidence:

| Keeps `__name__` | Evidence |
|---|---|
| `sort`, `sort_desc` | `sort(http_requests)` → `http_requests{…}` |
| `label_join` | `label_join(testmetric, …)` → `testmetric{…}` |
| `last_over_time` | `last_over_time({__name__=~"data…"}[2m])` → `data{type="numbers"} 3` |
| `info` | `info(metric)` → `metric{…}` |
| `label_replace` | rewrites a label, not the sample |
| `sort_by_label`, `sort_by_label_desc` | same family as `sort` |

Everything else drops it. `timestamp` was on the keep-list as a guess and the corpus
refutes it (`timestamp(metric{job="1"} @ 10)` → `{job="1"} 10`); the value is derived from
the sample, so the name goes, exactly like `rate`.

Aggregations (`avg`, `group`, `stddev`, `stdvar`, …) also drop the name, and they are not
in this table because an aggregation is not a function — that rule is TSDB-31's.

Earlier versions of this table also listed two `type_and_unit` cases and a
`-{job="api"}` case; both are fixed: metadata labels are now dropped together with
the metric name, and a duplicate label set is an error.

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
5. **Every value function drops `__name__`**, not just the counter family: the
   corpus expected `clamp(rising, 2, 4)` as `{}` and `sum_over_time(metric[100s])`
   as `{job="1"}`. The previous rule kept the name for `*_over_time` and math.
6. `last_over_time()` is the exception: it returns the last sample untouched, name
   included.
7. `clamp()` (and `clamp_min` / `clamp_max`) must let `NaN` through instead of
   snapping it to a bound; `NaN` compares false with everything.
8. `absent()` drops a label whose name appears in more than one matcher, and skips
   every `__`-prefixed name, instead of failing to build the label set.
9. A vector may not contain two samples with the same label set. This crate used to
   return them and let a downstream consumer silently keep one.
10. `label_replace`'s **destination** must be a valid label name (the source is
    only a lookup, so any string is fine), and the corpus' `\xff` destination must
    be rejected.

### 5.4 The native-histogram data layer

The test block writer could only produce float chunks, so any `.test` phase with a
`{{schema:0 count:4 ...}}` sample was marked not-evaluable — 1451 of 2569 cases
could not even be attempted. The writer now encodes `ENC_HISTOGRAM` chunks
(`tests/support/histogram.rs`, `tests/support/bits.rs`), verified by reading the
result back with the real decoder in `tests/histogram_writer.rs`:

* counts stay `u64` (a 2^60 count round-trips exactly, which is the reason not to
  store histograms as floats);
* the delta-of-delta scheme is reproduced faithfully, including the detail that
  the decoder accumulates **twice** (field → `dod` → `delta`), so the encoder
  writes the change of the change;
* each chunk carries one layout, and a series that switches schema, threshold or
  kind starts a new chunk — otherwise the chunks overlap in time, which the reader
  rejects;
* float and histogram samples of the same series coexist in one block, in time
  order, because the index stores chunk references in file order.

What this does **not** give you: histogram *arithmetic*. `rate()` over a histogram
counter, `sum()` of histograms and `histogram_quantile()` are still refused, and a
case whose expected value is a histogram literal is still skipped because the
comparison layer speaks floats. That is gap G5, and it is the next piece of work —
the data is now real, the maths is not.

Fixing the data also exposed four evaluation rules that only matter once histograms
are present:

| Rule | Why |
|---|---|
| `clamp*` returns `NaN` for every sample when a bound is `NaN` | `NaN` compares false with everything, so a plain clamp would pick a bound instead |
| `scalar()` counts only float samples | a vector with one float and one histogram still has "one float in it", so it yields that value |
| `topk` / `bottomk` ignore histogram samples | there is no order on a float axis, so Prometheus drops them instead of inventing one |
| element-wise maths skips histograms | `clamp` over a series that alternates between kinds returns only the floats |

Two smaller ones: `label_join` takes three arguments (joining nothing deletes the
label), and `quantile` sorts `NaN` **first**, which is Go's `sort.Float64Slice`
order — sorting NaN last gives the same numbers at the opposite quantiles.

Adding `*_over_time`, `label_replace` / `label_join`, the element-wise functions and
`absent` / `scalar` / `vector` / `sort` took the corpus from 183 to 295 passes,
188 to 301 evaluated cases, and introduced one new divergence class (§5.2).

### 5.5 The function batch

Adding `*_over_time`, `label_replace` / `label_join`, the element-wise functions and
`absent` / `scalar` / `vector` / `sort` took the corpus from 183 to 295 passes (188
to 301 evaluated cases) and introduced one new divergence class (§5.2).

### 5.6 Reproducing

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
