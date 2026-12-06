# 研究报告：从查询适配器到独立的 PromQL 编译器与执行引擎

> 目标读者：项目负责人与技术评审。
> 结论先行：**这次重构的难点不在"写一个 PromQL 引擎"，而在"同时拥有两条执行后端而不产生语义分叉"**。
> 报告中每个数字都来自本仓库的实测（`docs/conformance.md`、`docs/performance.md`、
> `target/official-conformance.json`），外部系统的事实标注了来源与获取时间。

---

## 0. 结论摘要

1. **起点是错的，不是差的。** 今天的 `tsdb-promql` 有三层职责混在一个 crate 里：语义（PromQL
   该算什么）、表示（Arrow/块怎么读）、执行（谁在什么时候算什么）。它依赖的 `promql-rs 0.1.1`
   只提供 AST，且测出 930/2569 例解析失败；引擎与适配器共享同一个 `Value` 结构，导致"换后端"
   等于重写。
2. **目标形态应该是一个编译器，加两个可替换的执行后端。** 一次查询的生命周期固定为
   `文本 → AST → 语义分析 → 逻辑计划 → 物理计划 → 执行 → Arrow 流`。DataFusion 只出现在
   最后两步的一侧，`tsdb-promql` 的语义与中间表示必须在没有 DataFusion 时也成立。
3. **最难的一条边界不是 Arrow，是值模型。** 直方图无法穿过以 `Float64` 为值列的接缝
   （`prometheus-community/promql-rs` 正是因此只有 2/876 的直方图通过率）。选一个能同时承载
   `float` / `int histogram` / `float histogram` 的 Arrow 表示，是第一个必须拍板的技术决定。
4. **一致性要靠机器守住。** 我们已经有一套能跑官方语料 2569 例、按 phase 解释 `load`/`clear`
   的 harness，以及 6 个已量化的分歧。重构期间它必须是"每次提交都跑"的门禁，而不是事后验证。
5. **工程量估计：11 个 Epic + 71 个执行事项，共 360 点。** 其中 190 点排在 S0–S7
   （8 个双周 Sprint，抵达 M2「原生引擎可用」），170 点属于 M3–M6，明确未排期。见
   `docs/task-backlog.md` 与 `docs/task-backlog.csv`。

---

## 1. 起点：今天的 `tsdb-promql` 是什么

### 1.1 现状度量

| 维度 | 数值 | 来源 |
|---|---|---|
| 生产代码 | 5,397 行（`src/`），其中 `conformance.rs` 2,092 行是工具而非引擎 | `wc -l src` |
| 求值器 | 1,008 行（`src/eval/`），单文件模块 + 四个函数子模块 | 同上 |
| 测试与基准 | 6,921 行（`tests/` + `benches/`） | 同上 |
| 支持函数 | **53 / 91**（Prometheus 3.x 的 `promql/parser/functions.go`） | 差集计算，见 §5.1 |
| 官方语料 | 2569 例，433 通过 / 6 分歧 / 2130 拒绝，全枚举 | `docs/compatibility.md` §5 |
| 高基数性能 | 2.4 µs/序列/instant 查询；20 000 序列 47.6 ms | `docs/performance.md` §5 |

### 1.2 结构性缺陷（重构的真实动因）

这四条不是"代码不够好"，而是**分层错了**，靠增量优化解决不了：

1. **AST 归外部所有。** `promql-rs` 的 `Expr` 是唯一中间表示，语义分析没有落脚点：
   "这个函数要不要丢 `__name__`" 这类规则只能写在求值器里（`eval/functions/mod.rs`），
   而不是写在一个独立的分析阶段。
2. **值模型被 Arrow 和求值器共同决定。** `Value::{Scalar, Vector, Matrix}` 既服务求值，
   又被直接转成 `RecordBatch`（`sample_adapter.rs` 633 行）。换后端 = 改值模型 = 改所有东西。
3. **时间语义散落在四处。** `hints.rs` 算物理区间、`eval/mod.rs` 算 lookback、`query.rs` 算步长网格、
   `conformance.rs` 又算一遍（`parse_test_file` 里的 phase 模型）。同一套"窗口是 `(t-range, t]`"
   的规则被复述了四次，任何一次改动都可能只改对三处。
4. **DataFusion 不是可选项，是隐藏的必选项。** `TsdbScanExec` 直接实现 `ExecutionPlan`，
   于是"不用 DataFusion"这件事在今天的代码里无法表达。

### 1.3 一次查询今天怎么走

```
PromQL 文本
  → promql-rs 解析（catch_unwind 兜 panic）
  → Evaluator::data() 按 selector 读块（hints 自算物理区间）
  → 逐条序列求值（series-at-a-time）
  → Value → ImmediateAdapter → RecordBatch
  → 或 TsdbScanExec 走 DataFusion 计划
  → QueryResult
```

问题在于中间的 `Evaluator` 同时知道：AST 形状、块读取、窗口语义、函数实现、聚合实现、
错误分类。它是 5,397 行里最难替换的一块，而重构要换的正是它。

---

## 2. 目标架构

### 2.1 分层与依赖方向

```
                    ┌──────────────────────────────────────────┐
   text ──────────► │ syntax    lexer · parser · AST · errors  │
                    └───────────────┬──────────────────────────┘
                                    ▼
                    ┌──────────────────────────────────────────┐
                    │ semantics  types · labels · time ranges  │
                    │            function signatures · checks  │
                    └───────────────┬──────────────────────────┘
                                    ▼
                    ┌──────────────────────────────────────────┐
                    │ plan (logical IR)  · optimizer rules     │
                    └───────┬──────────────────────┬───────────┘
                            ▼                      ▼
              ┌───────────────────────┐   ┌──────────────────────┐
              │ runtime (native)      │   │ backend-datafusion   │
              │ vectorized operators  │   │ Lowering → ExecutionPlan
              └───────────┬───────────┘   └──────────┬───────────┘
                          └──────────┬───────────────┘
                                     ▼
                    ┌──────────────────────────────────────────┐
                    │ source  SeriesSource trait + blockset impl│
                    └───────────────┬──────────────────────────┘
                                    ▼
                          Arrow RecordBatch stream
```

**依赖方向铁律**（可由 CI 机械检查）：

* `syntax` 不得依赖 `arrow`、`datafusion`、`tsdb-*`；
* `semantics` 只依赖 `syntax`；
* `plan` 只依赖 `semantics`；
* `runtime` 依赖 `plan` + `arrow` + `source`，**不依赖 `datafusion`**；
* `backend-datafusion` 依赖 `plan` + `datafusion`，**不依赖 `runtime`**；
* `source` 是唯一触碰 `tsdb-blockset` 的模块。

### 2.2 六个核心资产的职责

| 资产 | 输入 → 输出 | 不做什么 |
|---|---|---|
| **Parser / AST** | 文本 → `Expr`（含位置区间、原始字面量） | 不解析语义、不做类型检查、不访问数据 |
| **Semantic Analyzer** | `Expr` + 查询参数（time, step, lookback） → `AnalyzedExpr` | 不选后端、不碰 Arrow |
| **Logical Planner** | `AnalyzedExpr` → `LogicalPlan`（时间感知的关系代数） | 不决定并行度、不决定物理算子 |
| **Functions & Operators** | 语义定义（签名）+ 运行时实现（两套） | 签名只有一份，实现可以两份 |
| **Execution Engine** | `LogicalPlan` → `PhysicalPlan` → `Stream<RecordBatch>` | 不解释 PromQL 语义 |
| **Conformance** | `.test` / 差分 / 快照 → 报告 | 不承诺"通过即兼容" |

关键设计：**函数签名与语义是单一定义，实现是两处**。签名表描述 `rate` 接受
`matrix` 返回 `vector`、会丢 `__name__`、在直方图上要求 bucket 可相减；原生实现与
DataFusion 实现都必须遵守它，而"遵守"由一致性测试检出来，而不是靠代码评审。

### 2.3 一次查询的目标生命周期

```
1  parse        text → Expr
2  analyze      Expr + (start, end, step, lookback) → AnalyzedExpr
                   · 类型检查、函数签名匹配
                   · 每个 selector 的物理时间区间（含 offset/@/subquery）
                   · 标签规则（丢名、重复 label set、absent 的标签来源）
3  plan         AnalyzedExpr → LogicalPlan
                   · Scan(selector, range, projection)
                   · InstantLookup(window) / RangeWindow(range)
                   · Extrapolate(rate|increase|delta)
                   · GroupAggregate(op, grouping, param)
                   · BinaryJoin(op, matching, cardinality)
                   · LabelRewrite(label_replace|label_join)
4  optimize     · 选择器剪枝（时间下推、标签投影裁剪）
                · 步长网格折叠、常量折叠
                · 聚合下推（能在扫描端做的分组先做）
5  physical     native: 算子 DAG + 并行度     |  DataFusion: 计划映射 + 规则
6  execute      Stream<RecordBatch>（统一出口）
```

`LogicalPlan` 必须**自带时间维度**：PromQL 不是纯关系代数，`InstantLookup` 与
`RangeWindow` 是带窗口语义的算子，把它们降成普通 join + 窗口函数会丢掉语义（尤其是
"窗口左开右闭"与"lookback 恰好等于区间时不可见"这两条，我们各写过一次测试才定住）。

---

## 3. 同类系统研究

### 3.1 Prometheus（参考语义，不是参考实现）

* 引擎是 **series-at-a-time**：一个 selector 展开成序列后逐条推进，每个 step 取窗口内的点。
* 语义集中在 `promql/engine.go`：`getTimeRangesForSelector`（选择器区间）、
  `rangeEval`（逐 step 求值）、`extrapolatedRate`（外推）、`matrixIterSlice`（窗口切片）。
* **它没有 LogicalPlan。** AST 直接被引擎递归解释，优化只有"选区裁剪"和"无用标签删除"。
* 对我们的启示：语义必须照抄它的**定义**（我们已用 433 个通过用例验证），但结构可以完全不同；
  照抄结构会得到它的性能上限（单核、无 spill）。

### 3.2 VictoriaMetrics / MetricsQL（语义扩展的代价）

* MetricsQL 是 PromQL 的超集：自动处理计数器重置、`keep_metric_names`、rollup 函数族、
  更宽松的 `rate`。它证明了"语义可以扩展"，也证明了**扩展即不兼容**：同一个
  `rate(foo[5m])` 在边界条件上给出不同数字。
* 对我们的启示：**兼容目标只能是 Prometheus**。MetricsQL 的正确做法是"同一 IR 上的另一套
  函数定义"，而不是修改基础语义（这也是 `plan` 与 `functions` 分离的原因）。

### 3.3 prometheus-community/promql-rs（DataFusion 路线的前车）

2026-12-04 读取其 `main@4c2c530`：引擎把 PromQL 编成 DataFusion 计划，store 实现
`SeriesSource::select → Arc<dyn ExecutionPlan>`，行格式为
`labels: Struct<…>, samples: List<Struct<timestamp, value: Float64>>, block_start, block_end, series_id`。

* 一致性：core **790/1056（74.8%）**，原生直方图 **2/876**，子查询 **0/79**。
* 缺失清单里包含 `topk`、`bottomk`、`quantile`、`count_values`、`scalar` —— 我们已经通过的 54 个用例。
* **它的接缝值列是 `Float64`**，直方图跨不过去。这是它的直方图通过率 2/876 的结构性原因。

对我们的启示有三条，都很具体：
1. **DataFusion 能承载 PromQL**（它做到了 74.8% 的 core），所以"可选后端"不是幻想；
2. **接缝选错会锁死一类类型**（float-only 接缝 = 直方图永远进不来）；
3. **把引擎交给 DataFusion 的代价是语义边界变模糊**：它的 `topk` 缺失说明聚合语义没有
   被当成一等公民，而是"能下推就下推、下推不了就缺着"。

### 3.4 GreptimeDB `promql-parser`（AST 移植的样本）

* crates.io 上 `promql-parser 0.11.1`（118 万下载）是 GreptimeTeam 的移植，与社区仓库同名但不同源。
* 启示：**同名不等于同源**，依赖必须查 `repository` 字段，而非 crate 名。

### 3.5 DataFusion 56（可选后端的实际能力面）

本机源码核对（`datafusion-physical-plan-56.0.0/src/execution_plan.rs`）：

* `ExecutionPlan: Any + Debug + Send + Sync`，必须提供 `properties() -> Arc<PlanProperties>`、
  `children()`、`with_new_children()`、`execute(partition, Arc<TaskContext>) -> SendableRecordBatchStream`。
* 内存：`datafusion-execution::memory_pool::{MemoryPool, MemoryConsumer}`；磁盘：`DiskManager`。
* 优化器：`datafusion-optimizer` 的规则集（谓词下推、投影裁剪、常量折叠、连接重排等）可被
  我们复用，但**只能作用于"关系部分"**——PromQL 的时间语义必须先被我们降成显式的算子，
  否则优化器会把窗口当成普通列处理。

结论：DataFusion 提供的是"关系执行 + 内存/并行基础设施"，不是"PromQL 执行"。这正是我们希望
的分工，代价是我们必须自己承担：窗口语义、序列身份、步长网格、标签语义。

### 3.6 列式执行的其他参照（为什么现在不做 codegen）

* Velox / DuckDB 的向量化 + morsel 驱动并行是当前工业界的上限；
* ClickHouse 的向量化聚合、Doris 的 pipeline 执行都证明"批大小 + 并行度"比"代码生成"更早
  带来收益；
* 我们的实测也支持这个判断：当前瓶颈是**每序列固定开销**（2.4 µs/序列）而不是算术吞吐。

因此路线是：**先向量化 + 分区并行 + 内存核算，codegen 留作 M6 之后的可选项**（写进风险登记册，
不作为承诺）。

---

## 4. 关键决策（ADR 摘要）

### D1 自研 Parser 与 AST（决定：自研）

* 备选：继续用 `promql-rs`（930/2569 解析失败，2023 年后无发布）；换
  `prometheus-community/promql-parser`（git 依赖，`parse_series_desc` 尚不支持 `{{...}}`，
  且 AST 归外部所有）。
* 理由：AST 是语义分析唯一的输入，也是<b>我们自己要长期演进</b>的资产。外部 AST 让
  "哪些函数丢 `__name__`"这类规则无处安放（见 §1.2 第 1 条）。
* 代价：需要自己实现词法、优先级、错误恢复与位置区间；上游 `promql/parser` 的语法测试
  是现成的对照集（`promql-parser/upstream/` 与 `scripts/gen-conformance` 均以它为准）。
* 验收：用官方语料的 763 条表达式 + 上游 parser 测试做对照，解析成功率 ≥ 99%。

### D2 单一语义 IR，两条后端（决定：采纳）

* 备选：两套独立实现（原生一套、DataFusion 一套，各自解析）——立刻语义分叉。
* 理由：分叉的代价已经在 `docs/compatibility.md` §5.2 显露：连"丢不丢 `__name__`"这种规则
  都能让两个实现相差 6 个用例。
* 做法：`LogicalPlan` 是唯一语义载体；DataFusion 后端只做 `LogicalPlan → ExecutionPlan` 映射。

### D3 值模型与 Arrow 表示（**待定，需 spike**）

三个候选：

| 方案 | 形状 | 优点 | 缺点 |
|---|---|---|---|
| A. 值列 `Float64` + 两个直方图列 + `kind` 判别列 | 3 列并列，按 kind 取其一 | DataFusion 对 NULL 友好；无需 Union | 行宽变大；需要一致性约束 |
| B. Arrow `Union<Float64, Struct<hist>>` | 单列 | 语义最贴 | DataFusion 对 Union 支持弱，算子需特判 |
| C. 行内 `List<Struct<ts, kind, float, hist>>` | 单列嵌套 | 与原格式接近 | 无法列式过滤，压缩差 |

* 倾向 **A**：`kind: UInt8`（0=float, 1=int hist, 2=float hist）+ `value: Float64` +
  `hist: Struct<…>`（仅 kind≠0 时有值）。理由：DataFusion 与 Arrow 对"可空列"的支持远好于 Union。
* 需要 spike 验证：在 20 000 序列 × 5 步的聚合上，A 与 B 的耗时与内存差多少（目标 < 10%）。

### D4 执行模型（决定：pull 流 + 混合粒度）

* 统一出口是 `Stream<Item = Result<RecordBatch>>`（与 DataFusion 一致，便于两后端互换）。
* 粒度：**扫描与逐点函数按批（跨序列）**，**窗口函数与聚合按序列/分组**。
  依据：我们的实测显示每序列有约 2.4 µs 的固定开销，纯 series-at-a-time 会把它乘以序列数。
* 并行：按序列哈希分区；输出按标签排序以保证确定性（Prometheus 的输出顺序是标签序）。

### D5 时间语义集中（决定：单一模块 + 单一测试集）

窗口、lookback、staleness、`offset`、`@`、subquery 的规则全部落在 `semantics::time`，
并由一组"边界表"测试驱动：左开右闭、恰好等于 lookback 不可见、`@ start()` 的边界、
subquery 的 step 对齐。今天这些规则分散在四个文件（`hints.rs`/`eval`/`query.rs`/`conformance.rs`）。

### D6 内存与 spill（决定：先核算，后 spill）

* M3 前：每算子显式 `MemoryConsumer`（可选接入 DataFusion 的池），超限即报错（今天的
  `max_series` / `max_samples_per_series` 的推广）。
* M5：聚合与范围窗口支持 spill 到 `DiskManager`。
* 依据：`docs/performance.md` §4.4 的实测——`rate(x[1h])` 峰值 27.8 MiB 只为产出 0.5 MiB 结果，
  即"窗口物化"是内存的主因；不解决它，加并行只会放大峰值。

### D7 一致性策略（决定：四道门禁）

1. **语料**：官方 2569 例，按 phase 解释，输出 pass/fail/skip 与原因分类（已有）；
2. **差分**：同一查询同时打到本引擎与真 Prometheus（HTTP），逐值比对，允许 1e-6 相对误差；
3. **计划快照**：给定查询，`LogicalPlan` 渲染成稳定文本并入库（类似上游的 plan-pin），
   优化器改动必须是显式 diff；
4. **模糊测试**：对 parser 做语法变异，保证"不 panic、要么解析要么报位置"。

### D8 兼容目标（决定：Prometheus 3.x，不含 MetricsQL）

参照 §3.2。实验性语法（`promql-duration-expr`、`promql-extended-range-selectors`、
`promql-binop-fill-modifiers`、`promql-experimental-functions`）作为 flag 支持，默认关闭。

---

## 5. 语义清单（要做对的东西）

### 5.1 函数与算子覆盖

* Prometheus 3.x 共 **91 个函数**（`promql/parser/functions.go`，2026-12-05 取得）。
* 我们已实现 **53 个**，缺 **38 个**：
  `absent_over_time`、`day_of_month`、`day_of_week`、`day_of_year`、`days_in_month`、
  `double_exponential_smoothing`、`end`、`first_over_time`、`histogram_avg`、`histogram_count`、
  `histogram_fraction`、`histogram_quantile`、`histogram_quantiles`、`histogram_stddev`、
  `histogram_stdvar`、`histogram_sum`、`hour`、`info`、`integral`、`mad_over_time`、`max_of`、
  `min_of`、`minute`、`month`、`pi`、`range`、`sort_by_label`、`sort_by_label_desc`、`start`、
  `start_timestamp`、`step`、`time`、`timestamp`、`ts_of_first_over_time`、`ts_of_last_over_time`、
  `ts_of_max_over_time`、`ts_of_min_over_time`、`year`。
* 算子：一元 `+ -`、二元算术/比较/集合（`and or unless`）、`bool` 修饰、`on/ignoring`、
  `group_left/group_right`、`offset`、`@`、subquery。**二元与集合算子今天全部缺失**（语料 308 例）。

### 5.2 标签规则（已实测，必须继承）

| 规则 | 出处 |
|---|---|
| 计算值的函数丢 `__name__`（含 `__type__`/`__unit__`） | 语料 73 例的反证 |
| `last_over_time` 是唯一保留名字的函数 | `functions.test` |
| 向量内不得出现重复 label set | `label_replace`/`sum by (__name__)` 的 `expect fail` |
| `absent()` 只取 `=` 匹配、跳过重复名与 `__` 前缀 | `absent(...{job=a,job=b,foo=c})` |
| `label_replace` 目标名须合法、源名只做查表 | `label_replace(..., "\xff", ...)` |
| `quantile` 的 NaN 排序在**前** | `quantile` 的 0.2/0.8 对照 |

### 5.3 时间与窗口（边界表）

| 构造 | 语义 | 我们踩过的坑 |
|---|---|---|
| range selector | `(t-range, t]` | 左边界差一个点，`rate` 全错 |
| instant lookback | `(t-lookback, t]`，恰好等于 lookback 不可见 | 语料 `up` 在 14m/15m 的对照 |
| stale marker | 让序列消失；窗口内被丢弃 | Kahan/NaN 混淆过一次 |
| `offset` / `@` | 先定参考时刻再开窗 | 与 subquery 组合时的顺序 |
| subquery | 内层 grid 由 `[range:step]` 决定，与外层 step 无关 | 尚未实现 |

### 5.4 浮点边界（已实测）

`sum`/`avg` 用补偿求和；`avg` 先除后加（1e308 不溢出）；`clamp*` 的 NaN 边界使全结果为 NaN；
`scalar()` 只数浮点；`topk/bottomk` 忽略直方图；`sort` 稳定、NaN 位置固定。

### 5.5 直方图

* 表示：int（`u64` 计数、`i64` 桶）与 float（`f64` 计数）两种，chunk 编码不同（2 / 3）。
* 运算：`histogram_quantile` 需要 `rate()` 后的桶相减与 schema 兼容校验；
  `histogram_count/sum/avg/stddev/stdvar` 只需读字段。
* 数据层已具备：测试写入器能产出 `ENC_HISTOGRAM`（往返 12 项测试），
  但**结果比较层仍只认浮点**，这是 M4 的工作。

---

## 6. 与今天的关系：可复用、需改造、须重写

| 现有模块 | 行数 | 处置 | 理由 |
|---|---:|:---:|---|
| `conformance.rs` | 2,092 | **拆分保留** | phase 模型 + `.test` 解释器是资产；把"报告"与"解释器"拆到 `promql-conformance` |
| `source.rs` + `schema.rs` + `sample_adapter.rs` | 1,280 | **改造** | 变成 `source` crate 的 `SeriesSource` 实现；Arrow 表示按 D3 改 |
| `hints.rs` | 229 | **删除** | 物理区间由 semantics 产出，后端不再自算 |
| `matcher_adapter.rs` | 236 | **重写** | 新 AST 的 matcher 类型；正则锚定规则保留为测试 |
| `eval/**` | 1,008 | **重写** | 语义迁到 `semantics`，实现迁到 `runtime`，函数签名迁到 `functions` |
| `execution_plan.rs` | 450 | **重写为后端之一** | 变成 `backend-datafusion` 的 lowering |
| `query.rs` | 338 | **拆解** | 步长网格 → `semantics::grid`；结果类型 → `plan`/`runtime` |
| `value.rs` | — | **重写** | `Value` 不再是执行结构，而是 IR 的类型标记 |
| `tests/support/*`（写入器） | ~1,600 | **保留** | 能写 float/int-histogram chunk 的测试块写入器，语料 harness 依赖它 |
| `docs/conformance.md` + `compatibility.md` | — | **保留并扩表** | 兼容性声明本身是资产 |

净效果：**约 4,300 行被重写或删除，1,600 行直接复用，2,092 行拆分复用**。

---

## 7. 风险登记册

| # | 风险 | 概率 | 影响 | 缓解 |
|---|---|---|---|---|
| R1 | 两后端语义漂移 | 高 | 高 | D2 + 四道门禁（D7）；同一 IR；差分测试进 CI |
| R2 | Arrow 值模型选错，直方图再次被锁死 | 中 | 高 | D3 先做 spike（20k 序列的 A/B 对比）再定 |
| R3 | 范围扩大（MetricsQL/多租户/联邦） | 高 | 中 | 明确"只兼容 Prometheus"，其余进 backlog 而不进主干 |
| R4 | 优化器与时间语义冲突（把窗口当列） | 中 | 高 | 时间算子是一等算子；优化规则只作用于关系部分 |
| R5 | 内存峰值随并行放大 | 中 | 高 | D6 先核算后 spill；并行度受内存预算约束 |
| R6 | 官方语料随上游变动（版本漂移） | 高 | 低 | 语料不入库、记录 commit、报告带版本号 |
| R7 | DataFusion 56 → 57+ 的 API 变化 | 中 | 中 | 后端单独 crate、单独 CI job；升级作为独立事项 |
| R8 | 自研 parser 的语法覆盖不足 | 中 | 高 | 上游 parser 测试集 + 语料 763 条对照；模糊测试 |
| R9 | 重建期的功能倒退（现有 433 例） | 高 | 中 | 旧实现保留到 M3 末，双跑对照后再删 |

---

## 8. 里程碑（对应任务清单的 Sprint）

| 里程碑 | 内容 | 出口判据 |
|---|---|---|
| **M0 骨架** | 模块边界、CI 门禁、错误分类、feature 开关 | `cargo test --all-targets` + 边界检查通过；空后端能编译 |
| **M1 前端** | lexer/parser/AST + 语义分析 + 逻辑计划 | 763 条表达式解析 ≥ 99%；语义检查覆盖 §5.2/5.3 全部规则 |
| **M2 原生引擎** | 选择器、窗口、函数、聚合、二元算子 | 语料通过数 ≥ 现有 433；`topk/quantile/count_values/scalar` 不回退 |
| **M3 DataFusion 后端** | lowering + 并行 + 内存池 | 与原生后端在同一语料上差异 ≤ 1%；两后端可一键切换 |
| **M4 直方图与子查询** | 直方图运算、结果比较、subquery | 直方图类用例通过率从 2% 提升到 ≥ 60%；subquery 从 0 到 ≥ 50% |
| **M5 性能与内存** | spill、并行调度、批大小 | 20k 序列 instant ≤ 30 ms（今天 47.6）；峰值内存 ≤ 结果 20× |
| **M6 打磨** | CLI、explain、库 API 稳定、文档 | 兼容性声明与语料报告自动生成 |

---

## 9. 参考资料（按取得时间）

1. 本仓库实测：`docs/compatibility.md` §5、`docs/performance.md` §4–5、`target/official-conformance.json`（2026-12-04）。
2. `prometheus/prometheus`：`promql/engine.go`、`promql/parser/{ast,functions,parse}.go`；
   `functions.go` 于 2026-12-05 取得（91 个函数）。
3. `prometheus-community/promql-rs` `main@4c2c530`：`docs/series-source.md`、
   `promql-conformance/testdata/prometheus/UNSUPPORTED.md`（core 790/1056、直方图 2/876、子查询 0/79）、
   `promql-parser/README.md`（入口点与 feature flags）。
4. `datafusion 56.0.0` 本地源码：`physical-plan/src/execution_plan.rs`（trait 形状）、
   `execution/src/memory_pool/mod.rs`（`MemoryPool`/`MemoryConsumer`）。
5. VictoriaMetrics MetricsQL 文档（语义扩展与兼容代价）。
6. `docs/parser-decision.md`：候选解析器评估与判定门槛（本仓库）。
