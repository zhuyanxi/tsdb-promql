# tsdb-promql 开发任务清单

> **目标**：在 `tsdb-reader` 和 `tsdb-blockset` 已完成并稳定的前提下，复用 `promql-rs` 的 Parser / Engine，实现 PromQL 与 BlockSet 的适配，使 Prometheus 历史 TSDB Block 可以通过 PromQL 查询。
>
> **开发顺序**：本项目在 `tsdb-blockset` 达到其 Definition of Done 后启动。不要在 `tsdb-reader` 或 `tsdb-blockset` 中实现 PromQL 语义。

## 1. 职责边界

### 1.1 tsdb-promql 负责

- 评估、固定并集成兼容版本的 `promql-rs` Parser 和 Engine。
- 将 PromQL 查询请求转换为底层 Matcher 和物理读取时间范围。
- 实现 `promql-rs` 的 `SeriesSource` Adapter。
- 将 `tsdb-blockset` 输出的数据转换为 Engine 所需的数据结构和 DataFusion Physical Plan。
- 验证 Instant Selector、Range Vector、Rate、Increase、Aggregation 等 PromQL 行为。
- 管理查询执行所需的分区、排序、Series Identity、资源限制和错误传播。
- 运行 Prometheus 官方 PromQL Conformance 测试，并记录兼容性差距。

### 1.2 tsdb-promql 不负责

- 重新实现 Prometheus TSDB Block 格式读取；由 `tsdb-reader` 负责。
- 重新实现多 Block Catalog、Selector 和 Merge；由 `tsdb-blockset` 负责。
- 自行开发一套 PromQL Parser 或完整的 PromQL Engine，除非经过明确的技术评估与决策。
- 在 Adapter 中重复实现 Rate、Increase、Lookback Delta、Staleness 或 Aggregation 语义。
- 写入、修改或 Compaction Prometheus Block。
- 默认承担完整 Prometheus Server 的 Scrape、Alerting、Rules 或 HTTP API 职责。

### 1.3 前置条件

- [ ] `tsdb-reader` 已通过其数据格式正确性与差分测试。
- [ ] `tsdb-blockset` 已达到其 Definition of Done。
- [ ] `tsdb-blockset` 公共 API 已稳定，支持 Matcher、TimeRange、逻辑 Series 身份和有序 Samples。
- [ ] 已确认 `promql-rs`、DataFusion 和 Arrow 的兼容版本组合。
- [ ] 已记录所选 `promql-rs` 版本的 PromQL Conformance 基线和已知缺失功能。

---

## 2. 目标 Crate 结构

以下为建议结构，具体模块可随 `promql-rs` 的接口调整：

```text
tsdb-promql/
├── Cargo.toml
├── src/
│   ├── lib.rs
│   ├── source.rs             # SeriesSource 实现
│   ├── matcher_adapter.rs    # PromQL Matcher 转换
│   ├── hints.rs              # SelectHints / TimeRange 转换
│   ├── schema.rs             # Arrow Schema 与数据类型映射
│   ├── execution_plan.rs     # DataFusion ExecutionPlan
│   ├── partition.rs          # 分区与 Series 分配
│   ├── sample_adapter.rs     # TSDB Sample 到 Engine 输入数据
│   ├── query.rs              # 查询入口与执行上下文
│   └── error.rs
├── tests/
│   ├── instant_selector.rs
│   ├── range_vector.rs
│   ├── rate_increase.rs
│   ├── aggregation.rs
│   ├── histogram.rs
│   ├── stale_markers.rs
│   ├── cross_block.rs
│   └── conformance.rs
└── benches/
    ├── selector.rs
    ├── range_query.rs
    └── aggregation.rs
```

---

## 3. 开发任务

### P2.0. 技术基线与兼容性评估

**目标**：确定依赖版本、Engine 能力和集成边界，避免在 Adapter 开发中被上游接口变化或缺失功能阻塞。

- [ ] 检查 `promql-rs` 当前 Parser、Engine、`SeriesSource` 和 Conformance 实现。
- [ ] 固定 `promql-rs`、DataFusion、Arrow 的兼容版本，并记录版本升级策略。
- [ ] 运行所选版本已有的 Prometheus Conformance 测试，生成基线报告。
- [ ] 列出当前未支持的 PromQL 语法、函数、Histogram 语义和时间语义。
- [ ] 判断缺失能力应通过上游贡献、维护 Fork 还是暂不支持解决。
- [ ] 确认 `tsdb-blockset` 的数据契约能满足 Engine 对 Series ID、Labels、时间顺序、分区和数据类型的要求。
- [ ] 建立最小可运行的 Parser + Engine 示例，不接入真实 TSDB 数据。

**验收标准**：有锁定版本的依赖清单、Conformance 基线报告、已知限制列表和最小运行示例。

### P2.1. 实现 promql-rs SeriesSource Adapter

**目标**：把 `tsdb-blockset` 适配成 `promql-rs` 可以查询的数据源。

- [ ] 实现 `SeriesSource` Trait。
- [ ] 将 PromQL Label Matcher 转换为 `tsdb-reader` / `tsdb-blockset` 使用的 Matcher。
- [ ] 正确处理 `=`, `!=`, `=~`, `!~`，包括缺失 Label 的空字符串匹配语义。
- [ ] 将 Engine 的 `SelectHints` 转换为底层物理 `TimeRange`。
- [ ] 明确 `SelectHints` 各时间字段和窗口提示的含义，避免错误地把 PromQL 语义重复放到底层。
- [ ] 调用 `BlockSet` 选择相关 Block、查询 Series 并消费 Sample Stream。
- [ ] 将 Series Labels、逻辑 Series ID 和 Samples 转换为 Engine 所需的 Arrow Schema / RecordBatch。
- [ ] 构造 DataFusion `ExecutionPlan`，保证分区和排序契约。
- [ ] 正确传播底层读取错误、查询取消和资源释放信号。
- [ ] 避免 Adapter 将整个查询的全部 Series / Samples 一次性物化到内存。

**验收标准**：针对固定 Fixture，Engine 能通过 `SeriesSource` 查询到与 `tsdb-blockset` 输出一致的数据；执行计划的 Schema、分区和顺序满足所选 `promql-rs` 版本要求。

### P2.2. Instant Selector 集成

**目标**：使 PromQL Instant Selector 能通过 Adapter 读取历史 TSDB 数据。

- [ ] 支持单一 Metric Selector。
- [ ] 支持精确、负向和正则 Label Matcher。
- [ ] 验证指定 Evaluation Timestamp 下的数据选择。
- [ ] 验证 Lookback Delta 由 PromQL Engine 按其语义处理，Adapter 只提供必要的物理数据。
- [ ] 验证 Stale Marker 的传递与 Engine 的 Staleness 行为。
- [ ] 验证不同 Block 边界附近的 Instant Selector 结果。
- [ ] 验证空结果、Series 不存在和部分数据缺失的行为。

**验收标准**：Instant Selector 的结果与参考 Prometheus 在相同数据、Evaluation Timestamp 和配置下保持一致。

### P2.3. Range Vector 集成

**目标**：使 Range Vector 能获取正确时间窗口内的历史 Samples。

- [ ] 支持 `[duration]` Range Vector。
- [ ] 验证查询窗口的开始和结束边界语义。
- [ ] 验证查询范围跨越多个 Block 时，BlockSet 返回连续、正确的 Samples。
- [ ] 验证窗口前后有额外数据时不会错误纳入窗口结果。
- [ ] 验证 Stale Marker、缺失样本和 Histogram 数据的传递。
- [ ] 验证长时间范围和高基数查询的流式执行与内存行为。

**验收标准**：Range Vector 在不同窗口长度、Block 边界及数据类型下，与参考 Prometheus 的结果一致。

### P2.4. Rate / Increase 集成

**目标**：验证 Engine 对 Counter 类型 Range Vector 的计算，并确保 Adapter 不破坏其输入数据。

- [ ] 验证 `rate()`。
- [ ] 验证 `increase()`。
- [ ] 验证 Counter Reset 检测。
- [ ] 验证样本缺失、稀疏采样和窗口边缘外推。
- [ ] 验证 Stale Marker 对计算结果的影响。
- [ ] 验证查询跨越多个 Block 时的计算结果。
- [ ] 验证 Histogram Counter / Native Histogram 相关函数（以 Engine 支持范围为准）。
- [ ] 对 Engine 尚未支持的语义形成明确缺口记录，不在 Adapter 中自行实现一套不同语义。

**验收标准**：所选 `promql-rs` 版本支持的 `rate()` / `increase()` 场景与参考 Prometheus 一致；底层 Sample 时间戳和值没有因转换而损失精度或改变语义。

### P2.5. Aggregation 集成

**目标**：验证 PromQL 聚合算子在 BlockSet 数据源上的执行正确性。

- [ ] 验证 `sum`、`avg`、`min`、`max`、`count` 等基础聚合。
- [ ] 验证 `by` 和 `without` 分组。
- [ ] 验证 `topk`、`bottomk` 等需要排序或选择的算子（以 Engine 支持范围为准）。
- [ ] 验证聚合输入跨越多个 Block 时的结果。
- [ ] 验证 Histogram 聚合与数据类型转换。
- [ ] 验证高基数聚合时的内存和 Spill / 资源策略（取决于 DataFusion 与 Engine 能力）。
- [ ] 验证多分区执行不会重复计算或遗漏 Series。

**验收标准**：受支持的聚合场景与参考 Prometheus 一致；分区执行结果与单分区结果一致。

### P2.6. PromQL 数据语义与高级类型适配

**目标**：确保 TSDB 原始数据能够无损或按 Prometheus 规则正确转换为 PromQL Engine 输入。

- [ ] 定义 Float Sample、Integer Histogram、Float Histogram 和 Stale Marker 的 Arrow / Engine 表示。
- [ ] 保留整数 Histogram 的整数精度，禁止未经明确语义转换就转成 Float64。
- [ ] 正确传递 Histogram Schema、Spans、Buckets、Count、Zero Count、Sum 和 Reset Hint 等所需字段。
- [ ] 明确 Engine 对不同 Histogram 类型的支持范围及转换要求。
- [ ] 验证 Series Identity 在一个逻辑查询范围内稳定。
- [ ] 验证同一个 Series 的数据在 Engine 要求的逻辑 Block / Partition 中连续、有序。
- [ ] 验证查询范围扩展、Offset、Subquery 等高级时间语义由 Engine 处理；Adapter 只根据接口提示提供必要数据。
- [ ] 为不支持的数据类型或语义返回明确错误，不得静默丢弃。

**验收标准**：样本类型、数值精度、时间戳、Series Identity 和数据顺序满足 Engine 契约；不支持的类型有可诊断错误。

### P2.7. Prometheus PromQL Conformance 与回归测试

**目标**：验证整个 `tsdb-promql` 组合系统的查询语义，而不仅是 Adapter 能否返回数据。

- [ ] 集成 `promql-rs` 已有的 Prometheus Conformance 测试资源。
- [ ] 运行 Prometheus 官方 PromQL Conformance 测试集或对应兼容测试工具。
- [ ] 对未通过测试分类：Parser、Engine 语义、SeriesSource、BlockSet、数据类型或测试环境。
- [ ] 对每个已支持功能建立固定回归测试。
- [ ] 为 Instant Selector、Range Vector、Rate、Increase、Aggregation、Histogram、Staleness、Subquery 和跨 Block 边界分别记录结果。
- [ ] 生成机器可读的 Conformance 报告，记录通过数、失败数、跳过数和失败原因。
- [ ] 明确产品兼容性声明：完全兼容、部分兼容或限定功能兼容，不得仅因基础查询通过就宣称完整 PromQL 兼容。

**验收标准**：Conformance 报告可重复生成；所有声明支持的语义都有对应测试；已知不支持功能有明确记录。

---

## 4. 关键设计约束

### 4.1 Adapter 只做转换和执行计划构造

`tsdb-promql` 不应该重做 `tsdb-blockset` 的 Block 选择、Series 合并和 Chunk 合并，也不应该复制一套 PromQL 时间语义。

建议数据路径：

```text
PromQL AST / Engine
       |
       v
TsdbSeriesSource
       |
       +---- Matcher / SelectHints 转换
       |
       v
BlockSet
       |
       v
Logical Series / Ordered Sample Stream
       |
       v
Arrow RecordBatch
       |
       v
DataFusion ExecutionPlan
       |
       v
promql-rs Engine Evaluation
       |
       v
PromQL Result
```

### 4.2 不要把 PromQL 语义下沉到 Reader / BlockSet

| 语义或功能 | 所属层 |
|---|---|
| Index / Postings / Label Matcher 基础查询 | `tsdb-reader` |
| 单 Block Chunk / Sample 读取 | `tsdb-reader` |
| 多 Block 选择和 Series 合并 | `tsdb-blockset` |
| 逻辑 Series 身份与有序 Sample 流 | `tsdb-blockset` |
| PromQL AST / Matcher 语义转换 | `tsdb-promql` / `promql-rs` |
| Lookback Delta / Staleness Evaluation | PromQL Engine |
| Rate / Increase | PromQL Engine |
| PromQL Aggregation / Binary Operators | PromQL Engine / DataFusion 执行集成 |
| PromQL Conformance 测试 | `tsdb-promql/tests` |

### 4.3 内存与并发

- [ ] 通过惰性读取和 Arrow RecordBatch 批次化处理数据。
- [ ] 为单查询和并发查询定义资源上限。
- [ ] 明确 DataFusion 分区与 Series 分配规则，避免同一 Series 被重复或乱序计算。
- [ ] 支持查询取消并释放 Block Reader、Iterator、mmap 和执行计划相关资源。
- [ ] 分别观测 Rust Heap、RSS、文件映射页、DataFusion 内存和 Spill 情况。
- [ ] 使用真实高基数数据评估，不以小型 Fixture 推断生产内存表现。

---

## 5. 测试与 Benchmark

### 5.1 集成正确性

- [ ] 对相同 TSDB Blocks、PromQL 表达式、Evaluation Timestamp 和查询配置，与参考 Prometheus 进行结果差分。
- [ ] 覆盖单 Block 和跨多个 Block。
- [ ] 覆盖 Block 时间边界、Range Vector 窗口边界和 Lookback 场景。
- [ ] 覆盖 Float、Histogram、Stale Marker 和 Tombstones。
- [ ] 覆盖 Matcher 的四种操作及缺失 Label 语义。
- [ ] 覆盖并发查询和取消查询。

### 5.2 性能测试

- [ ] Instant Selector 的端到端延迟。
- [ ] Range Vector 的端到端延迟和 Samples/s。
- [ ] Rate / Increase 的端到端延迟。
- [ ] 不同聚合算子的延迟和吞吐量。
- [ ] 不同 Block 数量、Series 基数和时间范围下的查询性能。
- [ ] 并发查询下的 P50 / P95 / P99、RSS 和 CPU。
- [ ] Arrow 批次大小、DataFusion 分区数和内存限制的影响。

---

## 6. 最终完成定义（Definition of Done）

- [ ] 依赖版本、Engine 基线和已知限制有文档记录。
- [ ] `SeriesSource` Adapter 可以稳定调用 `tsdb-blockset`。
- [ ] Adapter 输出满足 DataFusion / `promql-rs` 的 Schema、分区、排序和 Series Identity 契约。
- [ ] Instant Selector 和 Range Vector 的目标场景通过差分测试。
- [ ] `rate()`、`increase()` 和目标 Aggregation 场景通过差分测试。
- [ ] Histogram、Stale Marker 和时间边界语义经过验证。
- [ ] Prometheus PromQL Conformance 报告可重复生成。
- [ ] 已支持与未支持的 PromQL 功能有清晰列表。
- [ ] 并发、取消、错误传播和内存限制经过测试。
- [ ] 有端到端 Benchmark 和性能报告。
- [ ] `tsdb-reader` 与 `tsdb-blockset` 不需要引入 PromQL、DataFusion 或 Arrow 依赖。

---

## 7. 与 tsdb-blockset 的阶段关系

`tsdb-promql` 依赖 `tsdb-blockset` 的稳定契约。建议按以下顺序推进：

1. 完成 `tsdb-blockset` 的 Block Catalog、Block Selector、Multi-Block Matcher Query。
2. 完成 Logical Series Identity、Series Merge、Chunk / Sample Merge。
3. 完成 Overlap / Compaction 策略、并发和资源管理。
4. 通过与 Prometheus Go TSDB Querier 的差分测试。
5. 冻结 `tsdb-blockset` 第一版公共 API。
6. 再开始本文档中的 P2.0 至 P2.7。

**原则：`tsdb-promql` 适配 `tsdb-blockset`，而不是为了某个 PromQL Engine 的内部类型改变 `tsdb-blockset` 的基础职责。**
