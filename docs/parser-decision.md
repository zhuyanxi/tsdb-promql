# Decision record: replacing `promql-rs 0.1.1` with `prometheus-community/promql-rs`

> Status: **evaluation complete, decision pending one experiment**. Nothing in
> `Cargo.toml` changed. This file records what the candidate is, what it costs, and
> the single measurement that settles the choice.

## 1. Why this came up

The pinned parser (`promql-rs 0.1.1`, June 2023) is a pest grammar with no engine.
Measured against the official corpus it cannot parse 930 of 2569 cases (36%), it
panics on zero-argument functions (`time()`, `pi()`), and it rejects `foo:bar`
metric names. Three years without a release is a real risk for a dependency that
sits on the parse path of every query.

`prometheus-community/promql-rs` is a different project with the same name: a
workspace of four crates, actively developed, Apache-2.0.

## 2. What the candidate actually is (verified 2026-12-04)

| Fact | Value |
|---|---|
| Repository | `github.com/prometheus-community/promql-rs`, branch `main` |
| Latest commit at evaluation | `4c2c530` "engine: compile regex matchers as NewFastRegexMatcher does (#108)" |
| Activity | PRs #100–#108 inside the recent history; parser and engine both moving |
| Crates | `promql-parser` (grammar + AST), `promql-engine` (evaluation), `promql-common` (`Duration`), `promql-conformance` (corpus harness) |
| Published on crates.io | **No.** `promql-engine` / `promql-common` do not exist there; the published `promql-parser 0.11.1` is GreptimeTeam's unrelated crate. Adoption means a **git dependency pinned by rev** |
| License | Apache-2.0 (vendored Prometheus sources keep their headers) |
| MSRV | `rust-version = "1.95"`; this machine runs 1.99.1 |
| DataFusion | `datafusion = "56.0.0"` — **the same version we pin** |
| Arrow | reached only through `datafusion::arrow`, so no second Arrow in the graph |
| Parser shape | `parse_expr`, `parse_metric_selector`, `parse_series_desc`, `parse_metric`, `Parser::new(ParserOptions)`, `parse_duration_seconds` |
| Parser origin | structural hand-port of upstream `promql/parser`, vendored with SHA-256 provenance and a sync tool (`promql-sync`) |

The parser's AST is a faithful mirror of `ast.go`: `Aggregate`, `Binary`, `Call`,
`MatrixSelector`, `NumberLiteral`, `Paren`, `StringLiteral`, `Subquery`, `Unary`,
`VectorSelector`, plus `StepInvariant` and `Duration`. It also exposes
`Expr::value_type()`, which our evaluator currently infers by hand.

## 3. What the engine does and does not do

From the project's own `UNSUPPORTED.md` (generated, not hand-written):

| Category | Passing |
|---|---|
| Core | **790 / 1056 (74.8%)** |
| Native histograms | 2 / 876 |
| Subqueries | 0 / 79 |
| Experimental (flag-gated) | 67 / 541 |
| All but flag-gated | 792 / 2011 (39.4%) |

Its named missing features include several this crate already implements and
passes: `topk` (19 evals), `quantile` (9), `bottomk` (7), `count_values` (6),
`scalar` (1), `quantile_over_time` (12) — about 54 core evals where a swap would be
a **regression**, not a gain.

Two numbers matter more than the total:

* **native histograms: 2 of 876.** The engine's raw seam carries
  `samples: List<Struct<timestamp, value: Float64>>` — floats only. A histogram
  cannot cross that boundary, so adopting the engine today would strand the data
  layer built in the previous round.
* **subqueries: 0 of 79.** Same as us, so no loss and no gain.

## 4. Fit against our code

### 4.1 The engine's store contract

`SeriesSource::select(&self, session, matchers, hints) -> DFResult<Arc<dyn ExecutionPlan>>`,
where each returned row is one chunk of one series in one time block:

```text
labels       Struct<{name}: Utf8View, …>          one field per label name, sorted
samples      List<Struct<timestamp: Timestamp(ms), value: Float64>>
block_start  Timestamp(ms)
block_end    Timestamp(ms)          exclusive
series_id    UInt64
```

This is close to what `TsdbScanExec` already emits, and *simpler* in two ways: the
engine computes the physical time range (window, `offset`, `@`) and passes it in,
so `src/hints.rs` disappears; and partitioning is expressed on the returned plan, so
our partition bookkeeping goes too. `SelectorTable` turns the result into an
ordinary DataFusion scan.

Estimated adapter: **300–500 lines plus tests**, replacing roughly
`execution_plan.rs` (900) + `hints.rs` + `query.rs`'s grid logic.

### 4.2 The parser alone

`parse_metric_selector` would replace `matcher_adapter.rs` outright, and
`parse_duration_seconds` would replace our `parse_duration`. `parse_series_desc`
would replace the series-line parser we hand-wrote for the corpus — **but not yet**
for histogram literals: the crate's own test asserts
`parse_series_desc("metric {{schema:1 sum:3 count:2}}").is_err()`. We would keep our
series parser regardless.

Cost of a parser-only swap: every AST match in `src/eval/**` is rewritten against
the new node names (`Aggregate.grouping`, `Call.func.name`, `Expr::Paren`, …). It is
mechanical, but it touches every function, the aggregation code and `query.rs` —
roughly 2,500 lines of careful edit with the corpus as the referee.

### 4.3 What we could not verify today

`index.crates.io` is unreachable from this machine right now (`CONNECT tunnel
failed, response 502`; a direct request to `index.crates.io/config.json` returns
nothing, while `raw.githubusercontent.com` works). The candidate's crates are not
published, and its dependencies (`lrpar`, `lrlex`, `cfgrammar`) are not in the local
cache, so **a compile-level and parse-level spike is blocked by the network**, not
by the design. Everything above is from the sources, which are on disk at
`~/.cargo/git/checkouts/promql-rs-*/4c2c530`.

## 5. Options

| | A. Parser only | B. Parser + engine | C. Keep both, contribute upstream |
|---|---|---|---|
| What changes | `src/parse.rs`, `matcher_adapter.rs`, all AST matches in `eval` | above, minus the evaluator; `eval/` is deleted and the store is rewired | nothing locally; file the gaps we measured |
| Gains | real grammar, `@`/subquery/UTF-8 syntax, better errors, `parse_metric_selector` | binary operators (308 corpus cases), a maintained executor, explain output, prepared queries | none directly |
| Loses | nothing but our own parser glue | `topk`/`bottomk`/`quantile`/`count_values`/`scalar` (~54 core evals), native-histogram seam (float-only) | none |
| Cost | medium (AST rewrite across `eval`) | high (rewrite + re-verify everything; our 433 corpus passes must be re-earned) | low |
| Risk | our 433 passes are re-verified by the corpus, so a regression is visible | as above, plus an unpublished `0.1.0` dependency and a float-only seam | our engine diverges further from upstream |

## 6. Recommendation

**Option A first, Option B only after upstream closes the float-only seam and the
aggregation gaps.** The reasoning is not "the new project is worse" — it is better
positioned (DataFusion-native, upstream-tracked grammar, active) — it is that
swapping the *engine* today would trade 308 binary-operator cases for ~54
aggregation cases we already pass, and would strand the histogram layer. Those are
the wrong trades at this point in the project.

The experiment that should settle it, once the registry is reachable:

1. Add a git dependency pinned to a rev, `dev-dependencies` only, in a scratch
   binary.
2. Run the 763 unique expressions the current parser rejects (extracted with
   `PROMQL_CONFORMANCE_DIR=... cargo run --release --example official_conformance`
   then `jq`) through `promql_parser::parse_expr`, and count how many parse.
   **Gate: ≥ 90% of the 930 parse-level failures must parse, otherwise Option A is
   not worth the AST rewrite.**
3. Diff the two parsers on the 6 single-quote `expect fail` cases: the new lexer's
   grammar accepts `'...'` and `` `...` `` as STRING tokens, so it may be as lenient
   as the old one. If it is, our "we accept what Prometheus rejects" divergence
   stays and must be fixed locally either way.
4. Only then decide, with the number in hand.

## 7. What would change the recommendation

* Upstream publishing to crates.io, which removes the git-pin risk.
* Upstream widening the raw seam to native histograms — that is the one change that
  would make Option B attractive, because it would let the block layer feed it.
* The parse-level experiment failing the 90% gate, which would mean the 930 failures
  are not grammar-shaped and no parser swap helps.
