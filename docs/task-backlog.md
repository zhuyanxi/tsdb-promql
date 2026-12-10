# tsdb-promql 任务清单（Jira 最佳实践）

> 生成方式：`scripts/gen_task_backlog.py` 从 `scripts/stories_data.py` 渲染，与 `docs/task-stories.md` 共用同一份数据（改内容请改数据，不要手改表格）。
> 调研依据见 `docs/research-promql-engine.md`。
> **详细版（用户故事 / 四类验收标准 / 范围 / 依赖）见 `docs/task-stories.md`**，本文是汇总视图与 Jira 导入源。

**进度：34 / 71 个事项已完成（175 / 360 点）。**

## 1. 怎么用这份清单

| 项 | 约定 |
|---|---|
| 层级 | Epic → Story / Task / Spike。Story 有验收标准，Task 是工程动作，Spike 有时间盒 |
| 估算 | Fibonacci：1/2/3/5/8/13 点；1 点 ≈ 半天，13 点须再拆 |
| 优先级 | Highest（阻塞里程碑）/ High（本里程碑内）/ Medium（可延后一个 Sprint）/ Low |
| 状态 | Backlog → Ready → In Progress → In Review → Done；已完成事项在 CSV 中为 Done |
| Sprint | S0–S7 为已承诺的两个月窗口；`backlog` 表示尚未排期 |
| 标签 | 每个 Epic 一个组件标签（见 §2）；详细领域标签在故事正文里 |
| 依赖 | `Depends On` 列；在 Jira 中应建成 *is blocked by* 链接（见 §5） |
| Done | ✅ 表示验收标准已在 main 上核对通过并附提交号；⬜ 表示未完成 |

### 1.1 Definition of Ready

- 输入与输出明确（数据结构或可观察行为）；
- 验收标准可被机器判定（测试、门禁、报告字段）；
- 依赖项已完成或同 Sprint 内可完成；
- 估算 ≤13 点，且已识别风险与回退路径。

### 1.2 Definition of Done

- 代码合并到 main，CI 全绿（test / clippy / rustdoc / 边界守卫 / 语料门禁）；
- 新增或修改的行为有测试，且测试在无网络环境下可跑；
- 若改变了支持面，`docs/compatibility.md` 或语料报告随之更新；
- 若改变了性能特征，`docs/performance.md` 有对应数字；
- 无 TODO 遗留，或遗留项已建 Jira 事项并链接。

## 2. Epic 总览

| Epic | 名称 | 组件标签 | 目标 | 出口判据 | 事项 | 点数 | 已完成 |
|---|---|---|---|---|---:|---:|---:|
| EP1 | Foundations: boundaries, CI guardrails, error taxonomy | `foundation` | 把项目从单 crate 适配器改成分层编译器，并用 CI 机械守住依赖方向。 | 三种配置可编译；边界守卫与错误分类在 CI 中生效。 | 5 | 13 | 3 |
| EP2 | Syntax front-end: lexer, parser, AST | `syntax` | 自研词法/语法与 AST，覆盖 Prometheus 3.x 语法，含位置与错误恢复。 | 763 条语料表达式解析 ≥99%；上游 parser 测试集通过。 | 10 | 37 | 9 |
| EP3 | Semantics: types, labels, time ranges | `semantics` | 把散落在求值器里的语义规则收进独立阶段：类型、标签、时间、签名。 | 规则表逐条有测试；语义错误与解析错误可区分。 | 7 | 41 | 7 |
| EP4 | Logical plan and optimizer | `plan` | 定义时间感知的逻辑 IR，并做选择器剪枝、折叠与安全下推。 | 计划渲染稳定；快照测试守护每一次优化改动。 | 6 | 34 | 6 |
| EP5 | Native runtime: vectorized operators | `runtime` | 不依赖 DataFusion 的向量化执行：扫描、窗口、外推、函数、聚合、二元算子。 | 语料通过数不低于现有 433；20k 序列 instant ≤30ms。 | 11 | 71 | 9 |
| EP6 | DataFusion backend (optional) | `backend-datafusion` | 把同一逻辑 IR 降为 ExecutionPlan，复用 DF 的关系优化、并行与内存池。 | 两后端同语料差异 ≤1%；可一键切换。 | 6 | 36 | 0 |
| EP7 | Value model and native histograms | `value-model` | 选定能承载 float 与两种直方图的 Arrow 表示，并实现直方图运算与比较。 | 直方图用例通过率 ≥60%；位级保真测试通过。 | 6 | 39 | 0 |
| EP8 | Functions and operators parity | `functions` | 补齐 91 个函数的语义与实现，并维护算子覆盖矩阵。 | 91/91 有签名；实现在两后端一致。 | 5 | 26 | 0 |
| EP9 | Conformance and differential testing | `conformance` | 四道门禁：官方语料、差分、计划快照、模糊测试。 | 每次提交自动跑；报告带语料版本与原因分类。 | 6 | 26 | 0 |
| EP10 | Performance and memory | `performance` | 分层基准、内存核算、spill 与批大小调优。 | 峰值内存 ≤ 结果 20×；spill 可验证。 | 5 | 24 | 0 |
| EP11 | Public API, CLI and documentation | `api` | 稳定库 API、CLI/REPL、explain 与兼容性声明。 | 对外 API 有 semver 承诺；文档自动生成。 | 4 | 13 | 0 |
| **合计** | | | | | **71** | **360** | **34** |

## 3. Sprint 计划

| Sprint | 事项 | 点数 | 里程碑出口 |
|---|---|---:|---|
| S0 | TSDB-12, TSDB-13, TSDB-14, TSDB-15, TSDB-16, TSDB-56 | 18 | M0 骨架：边界守卫与错误分类可用 |
| S1 | TSDB-17, TSDB-18, TSDB-19, TSDB-20, TSDB-24 | 19 | 语法骨架可解析基础查询 |
| S2 | TSDB-21, TSDB-22, TSDB-23, TSDB-25, TSDB-26, TSDB-27, TSDB-70 | 25 | 语法完整 + 语料解析门禁 |
| S3 | TSDB-28, TSDB-29, TSDB-30, TSDB-67 | 26 | 语义与 conformance crate |
| S4 | TSDB-31, TSDB-32, TSDB-33, TSDB-34 | 23 | 语义 golden + 逻辑 IR |
| S5 | TSDB-35, TSDB-36, TSDB-37, TSDB-38, TSDB-39, TSDB-40 | 31 | 计划构建 + 剪枝 + 批协议 |
| S6 | TSDB-41, TSDB-42, TSDB-43, TSDB-44 | 26 | 扫描/窗口/外推内核 |
| S7 | TSDB-45a, TSDB-46, TSDB-47, TSDB-49 | 27 | 聚合/二元 + 函数迁移（M2 出口） |
| backlog | 31 项（见 §4） | 165 | M3–M6 |

已排期点数：**195**；未排期点数：**165**。

> 排期假设：S0–S7 共 8 个双周 Sprint，每 Sprint 24–26 点（一名工程师 + 助手）。
> 未排期部分不是『以后再说』，而是明确的 M3–M6 工作，排在 S7 之后按同一节奏推进。

## 4. 事项明细

验收标准原文（四类 Given–When–Then）在 `docs/task-stories.md`；此表只保留可扫描字段。

### EP1 · Foundations: boundaries, CI guardrails, error taxonomy

| Key | 类型 | 摘要 | 优先级 | 点 | Sprint | 依赖 | Done |
|---|---|---|---|---:|---|---|---|
| TSDB-12 | Task | 建立模块骨架与 feature 开关 | Highest | 3 | S0 | — | ✅ |
| TSDB-13 | Task | CI 边界守卫：禁止反向依赖 | Highest | 2 | S0 | TSDB-12 | ✅ |
| TSDB-14 | Task | 统一错误分类与稳定错误码 | Highest | 3 | S0 | TSDB-12 | ✅ |
| TSDB-15 | Task | 可观测性骨架 | Medium | 3 | S0 | TSDB-12 | ⬜ |
| TSDB-16 | Spike | 单 crate 模块 vs 多 crate 工作区（时间盒 2 天） | High | 2 | S0 | — | ⬜ |

### EP2 · Syntax front-end: lexer, parser, AST

| Key | 类型 | 摘要 | 优先级 | 点 | Sprint | 依赖 | Done |
|---|---|---|---|---:|---|---|---|
| TSDB-17 | Story | 词法骨架与 token 集 | Highest | 5 | S1 | TSDB-14 | ✅ |
| TSDB-18 | Story | 数字与时长字面量 | Highest | 3 | S1 | TSDB-17 | ✅ |
| TSDB-19 | Story | 字符串与转义（Go 语义） | Highest | 3 | S1 | TSDB-17 | ✅ |
| TSDB-20 | Story | 标签匹配器与 metric name 合成 | Highest | 3 | S1 | TSDB-17 | ✅ |
| TSDB-21 | Story | 表达式优先级与结合性 | Highest | 5 | S2 | TSDB-20 | ✅ |
| TSDB-22 | Story | 聚合、函数调用、子查询、@/offset 语法 | Highest | 5 | S2 | TSDB-21 | ✅ |
| TSDB-23 | Story | 位置区间与多错误恢复 | High | 3 | S2 | TSDB-22 | ✅ |
| TSDB-24 | Task | 上游 parser 测试集对照 harness | Highest | 5 | S1 | TSDB-22 | ✅ |
| TSDB-25 | Task | 语料 763 条表达式解析门禁 | Highest | 2 | S2 | TSDB-24 | ✅ |
| TSDB-26 | Task | parser 模糊测试 | Medium | 3 | S2 | TSDB-23 | ⬜ |

### EP3 · Semantics: types, labels, time ranges

| Key | 类型 | 摘要 | 优先级 | 点 | Sprint | 依赖 | Done |
|---|---|---|---|---:|---|---|---|
| TSDB-27 | Story | 类型系统与样本种类 | Highest | 5 | S2 | TSDB-22 | ✅ |
| TSDB-28 | Story | 函数签名表（91 项） | Highest | 8 | S3 | TSDB-27 | ✅ |
| TSDB-29 | Story | 选择器物理时间区间 | Highest | 8 | S3 | TSDB-27 | ✅ |
| TSDB-30 | Story | 标签规则集中化 | Highest | 5 | S3 | TSDB-27 | ✅ |
| TSDB-31 | Story | 聚合与分组校验 | Highest | 5 | S4 | TSDB-30 | ✅ |
| TSDB-32 | Story | 二元算子语义 | Highest | 5 | S4 | TSDB-30 | ✅ |
| TSDB-33 | Task | 语义 golden 测试集 | Highest | 5 | S4 | TSDB-29, TSDB-30 | ✅ |

### EP4 · Logical plan and optimizer

| Key | 类型 | 摘要 | 优先级 | 点 | Sprint | 依赖 | Done |
|---|---|---|---|---:|---|---|---|
| TSDB-34 | Story | LogicalPlan IR 定义 | Highest | 8 | S4 | TSDB-29 | ✅ |
| TSDB-35 | Story | AST → LogicalPlan 构建器 | Highest | 8 | S5 | TSDB-34 | ✅ |
| TSDB-36 | Story | 选择器剪枝与投影裁剪 | High | 5 | S5 | TSDB-35 | ✅ |
| TSDB-37 | Story | 步长网格折叠与常量折叠 | High | 5 | S5 | TSDB-35 | ✅ |
| TSDB-38 | Story | 安全聚合下推 | Medium | 5 | S5 | TSDB-35 | ✅ |
| TSDB-39 | Task | 计划渲染与快照测试 | High | 3 | S5 | TSDB-35 | ✅ |

### EP5 · Native runtime: vectorized operators

| Key | 类型 | 摘要 | 优先级 | 点 | Sprint | 依赖 | Done |
|---|---|---|---|---:|---|---|---|
| TSDB-40 | Story | 批格式与流协议 | Highest | 5 | S5 | TSDB-34 | ✅ |
| TSDB-41 | Story | Scan 算子与分区 | Highest | 8 | S6 | TSDB-40 | ✅ |
| TSDB-42 | Story | InstantLookup 算子 | Highest | 5 | S6 | TSDB-41 | ✅ |
| TSDB-43 | Story | RangeWindow 算子 | Highest | 5 | S6 | TSDB-41 | ✅ |
| TSDB-44 | Story | 外推内核（rate/increase/delta 共用） | Highest | 8 | S6 | TSDB-43 | ✅ |
| TSDB-45a | Story | 函数内核迁移（现有 53 项） | Highest | 8 | S7 | TSDB-44 | ✅ |
| TSDB-45b | Story | 函数新增（38 项缺失，已实现 21） | High | 8 | backlog | TSDB-45a | ⬜ |
| TSDB-46 | Story | 聚合内核 | Highest | 8 | S7 | TSDB-42 | ✅ |
| TSDB-47 | Story | 二元与集合算子内核 | Highest | 8 | S7 | TSDB-46 | ✅ |
| TSDB-48 | Story | 并行调度与确定性输出 | High | 5 | backlog | TSDB-47 | ⬜ |
| TSDB-49 | Story | 结果组装三形态 | Highest | 3 | S7 | TSDB-46 | ✅ |

### EP6 · DataFusion backend (optional)

| Key | 类型 | 摘要 | 优先级 | 点 | Sprint | 依赖 | Done |
|---|---|---|---|---:|---|---|---|
| TSDB-50 | Story | LogicalPlan → ExecutionPlan 骨架 | High | 8 | backlog | TSDB-39 | ⬜ |
| TSDB-51 | Story | Scan 表提供者 | High | 5 | backlog | TSDB-50 | ⬜ |
| TSDB-52 | Story | 窗口算子的 DF 表达 | High | 8 | backlog | TSDB-51 | ⬜ |
| TSDB-53 | Story | 聚合与二元算子映射 | High | 5 | backlog | TSDB-52 | ⬜ |
| TSDB-54 | Story | 内存池与并行接入 | Medium | 5 | backlog | TSDB-53 | ⬜ |
| TSDB-55 | Task | 后端一致性 harness | Highest | 5 | backlog | TSDB-53 | ⬜ |

### EP7 · Value model and native histograms

| Key | 类型 | 摘要 | 优先级 | 点 | Sprint | 依赖 | Done |
|---|---|---|---|---:|---|---|---|
| TSDB-56 | Spike | Arrow 值模型 A/B/C 实测（时间盒 3 天） | Highest | 5 | S0 | — | ⬜ |
| TSDB-57 | Story | 值模型落地 | Highest | 8 | backlog | TSDB-56, TSDB-40 | ⬜ |
| TSDB-58 | Story | 直方图读取与转换 | High | 5 | backlog | TSDB-57 | ⬜ |
| TSDB-59 | Story | 直方图运算内核 | Highest | 13 | backlog | TSDB-58, TSDB-44 | ⬜ |
| TSDB-60 | Story | 直方图结果比较层 | Highest | 5 | backlog | TSDB-57 | ⬜ |
| TSDB-61 | Task | stale/NaN/Inf 位级保证测试 | Highest | 3 | backlog | TSDB-57 | ⬜ |

### EP8 · Functions and operators parity

| Key | 类型 | 摘要 | 优先级 | 点 | Sprint | 依赖 | Done |
|---|---|---|---|---:|---|---|---|
| TSDB-62 | Story | 日期时间函数族（9 项） | High | 5 | backlog | TSDB-45a | ⬜ |
| TSDB-63 | Story | histogram_* 函数族（8 项） | Highest | 8 | backlog | TSDB-59 | ⬜ |
| TSDB-64 | Story | 其余函数（8 项） | Medium | 5 | backlog | TSDB-45a | ⬜ |
| TSDB-65 | Story | 实验语法 flag 四组 | Medium | 5 | backlog | TSDB-62 | ⬜ |
| TSDB-66 | Task | 算子覆盖矩阵自动生成 | High | 3 | backlog | TSDB-63 | ⬜ |

### EP9 · Conformance and differential testing

| Key | 类型 | 摘要 | 优先级 | 点 | Sprint | 依赖 | Done |
|---|---|---|---|---:|---|---|---|
| TSDB-67 | Task | conformance 拆为独立 crate | Highest | 5 | S3 | TSDB-12 | ⬜ |
| TSDB-68 | Task | 报告分类升级 | Highest | 3 | backlog | TSDB-67 | ⬜ |
| TSDB-69 | Story | 差分 harness（对真 Prometheus） | High | 8 | backlog | TSDB-55 | ⬜ |
| TSDB-70 | Task | 语料版本与 provenance | Highest | 2 | S2 | TSDB-67 | ⬜ |
| TSDB-71 | Task | 兼容性文档自动生成 | High | 3 | backlog | TSDB-68 | ⬜ |
| TSDB-72 | Task | property 测试 | Medium | 5 | backlog | TSDB-42 | ⬜ |

### EP10 · Performance and memory

| Key | 类型 | 摘要 | 优先级 | 点 | Sprint | 依赖 | Done |
|---|---|---|---|---:|---|---|---|
| TSDB-73 | Task | 分层微基准 | High | 5 | backlog | TSDB-49 | ⬜ |
| TSDB-74 | Task | 20k 序列回归基准进 CI | High | 3 | backlog | TSDB-73 | ⬜ |
| TSDB-75 | Story | 内存核算 | High | 5 | backlog | TSDB-46 | ⬜ |
| TSDB-76 | Story | spill（聚合与范围窗口） | Medium | 8 | backlog | TSDB-75 | ⬜ |
| TSDB-77 | Task | 批大小与并行度调优报告 | Low | 3 | backlog | TSDB-76 | ⬜ |

### EP11 · Public API, CLI and documentation

| Key | 类型 | 摘要 | 优先级 | 点 | Sprint | 依赖 | Done |
|---|---|---|---|---:|---|---|---|
| TSDB-78 | Story | 稳定库 API | High | 5 | backlog | TSDB-55 | ⬜ |
| TSDB-79 | Story | CLI/REPL | Medium | 3 | backlog | TSDB-78 | ⬜ |
| TSDB-80 | Task | explain 输出 | High | 3 | backlog | TSDB-39 | ⬜ |
| TSDB-81 | Task | 兼容性声明与发布 checklist | Highest | 2 | backlog | TSDB-71 | ⬜ |

## 5. Jira 导入说明

- 用 `docs/task-backlog.csv`，列名已对齐 Jira 的 CSV 导入字段（`Issue Key` 留空则由 Jira 生成，
  本文件里的 Key 仅用于交叉引用与依赖表达）。
- `Epic Link` 填 Epic 的 Key；导入时先把 11 个 Epic 建好，或用 `Epic Name` 列建立关联。
- 依赖：CSV 中的 `Depends On` 不是 Jira 原生列。两种做法：
  1) 用 Jira 的 *CSV 导入 → 映射字段 → 链接* 功能，把该列映射为 *is blocked by*；
  2) 导入后用一次性脚本按该列建链接（Key 已稳定，脚本可重复执行）。
- `Sprint` 列导入为文本字段或映射到已有 Sprint；未排期事项保持空值即进入 Backlog。
- `Status` 列对已完成事项写 `Done`，其余写 `Backlog`；若目标 Jira 的工作流没有同名状态，
  导入前把该列清空，让 Jira 使用默认初始状态。
- 建议给每个 Epic 建一个 Version 或 Component，便于在路线图上按里程碑过滤。

## 6. 与调研报告的对应关系

| 调研结论 | 落地事项 |
|---|---|
| D1 自研 Parser/AST | EP2 全部（TSDB-17 … TSDB-26） |
| D2 单一语义 IR + 两后端 | EP3、EP4、EP6，尤其 TSDB-34、TSDB-50、TSDB-55 |
| D3 值模型待定 | TSDB-56（先 spike）、TSDB-57 |
| D4 pull 流 + 混合粒度 | TSDB-40、TSDB-48 |
| D5 时间语义集中 | TSDB-29、TSDB-42、TSDB-43 |
| D6 先核算后 spill | TSDB-75、TSDB-76 |
| D7 四道门禁 | EP9 全部（TSDB-67 … TSDB-72） |
| R9 重建期功能倒退 | S7 出口以「语料通过数不低于 433」判定 |
