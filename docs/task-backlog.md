# tsdb-promql 任务清单（Jira 最佳实践）

> 生成方式：与 `docs/task-backlog.csv` 同源，改动请改生成器而不是手改表格。
> 调研依据见 `docs/research-promql-engine.md`。
> **详细版（用户故事 / 验收标准 / 范围 / 依赖）见 `docs/task-stories.md`**，同一批事项按执行顺序排列。

## 1. 怎么用这份清单

| 项 | 约定 |
|---|---|
| 层级 | Epic → Story / Task / Spike。Story 有验收标准，Task 是工程动作，Spike 有时间盒 |
| 估算 | Fibonacci：1/2/3/5/8/13 点；1 点 ≈ 半天，13 点须再拆 |
| 优先级 | Highest（阻塞里程碑）/ High（本里程碑内）/ Medium（可延后一个 Sprint）/ Low |
| 状态 | Backlog → Ready → In Progress → In Review → Done（导入时统一置 Backlog） |
| Sprint | S0–S7 为已承诺的两个月窗口；`backlog` 表示尚未排期 |
| 标签 | 组件名（syntax/semantics/plan/runtime/…）+ 领域名（time/labels/histogram/…） |
| 依赖 | `Depends On` 列；在 Jira 中应建成 *is blocked by* 链接（见 §5 导入说明） |

### 1.1 Definition of Ready（进入 Sprint 前）

- 有明确的输入与输出（数据结构或可观察行为）；
- 验收标准可被机器判定（测试、门禁、报告字段）；
- 依赖项已完成或同 Sprint 内可完成；
- 估算 ≤13 点，且已识别风险与回退路径。

### 1.2 Definition of Done（每个事项）

- 代码合并到 main，CI 全绿（test / clippy / docs / 边界守卫 / 语料门禁）；
- 新增或修改的行为有测试，且测试在无网络环境下可跑；
- 若改变了支持面，`docs/compatibility.md` 或语料报告随之更新；
- 若改变了性能特征，`docs/performance.md` 有对应数字；
- 无 TODO 遗留，或遗留项已建 Jira 事项并链接。

## 2. Epic 总览

| Epic | 名称 | 目标 | 出口判据 | 事项 | 点数 |
|---|---|---|---|---:|---:|
| EP1 | Foundations: boundaries, CI guardrails, error taxonomy | 把项目从单 crate 适配器改成分层编译器，并用 CI 机械守住依赖方向。 | syntax 不依赖 arrow/datafusion；错误分类统一；空后端可编译。 | 5 | 13 |
| EP2 | Syntax front-end: lexer, parser, AST | 自研词法/语法与 AST，覆盖 Prometheus 3.x 语法，含位置与错误恢复。 | 763 条语料表达式解析 ≥99%；上游 parser 测试集通过。 | 10 | 37 |
| EP3 | Semantics: types, labels, time ranges | 把散落在求值器里的语义规则收进独立阶段：类型、标签、时间、签名。 | 规则表逐条有测试；语义错误与解析错误可区分。 | 7 | 41 |
| EP4 | Logical plan and optimizer | 定义时间感知的逻辑 IR，并做选择器剪枝、折叠与安全下推。 | 计划渲染稳定；快照测试守护每一次优化改动。 | 6 | 34 |
| EP5 | Native runtime: vectorized operators | 不依赖 DataFusion 的向量化执行：扫描、窗口、外推、函数、聚合、二元算子。 | 语料通过数不低于现有 433；20k 序列 instant ≤30ms。 | 11 | 71 |
| EP6 | DataFusion backend (optional) | 把同一逻辑 IR 降为 ExecutionPlan，复用 DF 的关系优化、并行与内存池。 | 两后端同语料差异 ≤1%；可一键切换。 | 6 | 36 |
| EP7 | Value model and native histograms | 选定能承载 float 与两种直方图的 Arrow 表示，并实现直方图运算与比较。 | 直方图用例通过率 ≥60%；位级保真测试通过。 | 6 | 39 |
| EP8 | Functions and operators parity | 补齐 91 个函数的语义与实现，并维护算子覆盖矩阵。 | 91/91 有签名；实现在两后端一致。 | 5 | 26 |
| EP9 | Conformance and differential testing | 四道门禁：官方语料、差分、计划快照、模糊测试。 | 每次提交自动跑；报告带语料版本与原因分类。 | 6 | 26 |
| EP10 | Performance and memory | 分层基准、内存核算、spill 与批大小调优。 | 峰值内存 ≤ 结果 20×；spill 可验证。 | 5 | 24 |
| EP11 | Public API, CLI and documentation | 稳定库 API、CLI/REPL、explain 与兼容性声明。 | 对外 API 有 semver 承诺；文档自动生成。 | 4 | 13 |
| **合计** | | | | **71** | **360** |

## 3. Sprint 计划

| Sprint | 事项 | 点数 | 里程碑出口 |
|---|---|---:|---|
| S0 | TSDB-12, TSDB-13, TSDB-14, TSDB-15, TSDB-16, TSDB-56 | 18 | M0 骨架：边界与 CI 守卫可用 |
| S1 | TSDB-17, TSDB-18, TSDB-19, TSDB-20, TSDB-24 | 19 | 语法骨架可解析基础查询 |
| S2 | TSDB-21, TSDB-22, TSDB-23, TSDB-25, TSDB-26, TSDB-27, TSDB-70 | 25 | 语法完整 + 语料解析门禁 |
| S3 | TSDB-28, TSDB-29, TSDB-30, TSDB-67 | 26 | 语义与 conformance crate |
| S4 | TSDB-31, TSDB-32, TSDB-33, TSDB-34 | 23 | 语义 golden + 逻辑 IR |
| S5 | TSDB-35, TSDB-36, TSDB-37, TSDB-39, TSDB-40 | 26 | 计划构建 + 剪枝 + 批协议 |
| S6 | TSDB-41, TSDB-42, TSDB-43, TSDB-44 | 26 | 扫描/窗口/外推内核 |
| S7 | TSDB-45a, TSDB-46, TSDB-47, TSDB-49 | 27 | 聚合/二元 + 函数迁移（M2 出口） |
| backlog | 32 项（见下） | 170 | M3–M6 |

已排期点数：**190**；未排期点数：**170**。

> 排期假设：S0–S7 共 8 个双周 Sprint，每 Sprint 24–26 点（一名工程师 + 助手）。
> 未排期部分不是『以后再说』，而是明确的 M3–M6 工作，排在 S7 之后按同一节奏推进。

## 4. 事项明细

### EP1 · Foundations: boundaries, CI guardrails, error taxonomy

| Key | 类型 | 摘要 | 验收标准 | 点 | 优先级 | Sprint | 依赖 |
|---|---|---|---|---:|---|---|---|
| TSDB-12 | Task | 建立模块骨架与 feature 开关 | · cargo build 在 --no-default-features 下只剩 syntax+semantics+plan+source<br>· 每个模块有 README 说明输入输出与不做什么 | 3 | Highest | S0 | — |
| TSDB-13 | Task | CI 边界守卫：禁止反向依赖 | · 脚本在 CI 中运行，人为加一条违规依赖会失败<br>· 违规信息给出行号与建议替代路径 | 2 | Highest | S0 | TSDB-12 |
| TSDB-14 | Task | 统一错误分类 | · 每类错误有独立 variant 与文档<br>· 语料报告能按类别统计，而不是只有一句字符串 | 3 | Highest | S0 | TSDB-12 |
| TSDB-15 | Task | 可观测性骨架 | · 一次查询可拿到算子级明细<br>· 关闭采样时开销 <1% | 3 | Medium | S0 | TSDB-12 |
| TSDB-16 | Spike | 单 crate 模块 vs 多 crate 工作区（时间盒 2 天） | · 产出一页 ADR，含明确的取舍结论 | 2 | High | S0 | — |

### EP2 · Syntax front-end: lexer, parser, AST

| Key | 类型 | 摘要 | 验收标准 | 点 | 优先级 | Sprint | 依赖 |
|---|---|---|---|---:|---|---|---|
| TSDB-17 | Story | 词法骨架与 token 集 | · 覆盖 PromQL 全部 token 类别，含 DURATION/NUMBER/STRING/LAND/LOR/LUNLESS<br>· 非法字符返回位置准确的错误 | 5 | Highest | S1 | TSDB-14 |
| TSDB-18 | Story | 数字与时长字面量 | · `20s500ms` 解析为 20500ms，`0x1f` 为 31<br>· 时长表达式（1+2)m 在 flag 关闭时报错 | 3 | Highest | S1 | TSDB-17 |
| TSDB-19 | Story | 字符串与转义（Go 语义） | · `"\xff"` 得到 0xFF 字节；单引号字符串报 parse error<br>· `raw` 不转义、可含反引号 | 3 | Highest | S1 | TSDB-17 |
| TSDB-20 | Story | 标签匹配器与 metric name 合成 | · {job="api"} 与 api{job="api"} 产生等价 AST<br>· 全空匹配器（如 {job=""}）被拒绝 | 3 | Highest | S1 | TSDB-17 |
| TSDB-21 | Story | 表达式优先级与结合性 | · `-1^2`、`1+2*3`、`a or b and c` 的树形与 Prometheus 一致<br>· 优先级表有表驱动测试 | 5 | Highest | S2 | TSDB-20 |
| TSDB-22 | Story | 聚合、函数调用、子查询、@/offset 语法 | · by/without 出现在聚合前后两种写法均解析<br>· @ 与 offset 的任意顺序解析出同一 AST | 5 | Highest | S2 | TSDB-21 |
| TSDB-23 | Story | 位置区间与多错误恢复 | · 错误信息含行列与出错片段<br>· 一次输入可返回 ≥2 条独立错误 | 3 | High | S2 | TSDB-22 |
| TSDB-24 | Task | 上游 parser 测试集对照 harness | · fixture 记录上游 commit<br>· 不一致条目以『我们宽松/我们拒绝』分类 | 5 | Highest | S1 | TSDB-22 |
| TSDB-25 | Task | 语料 763 条表达式解析门禁 | · CI 中失败会阻断<br>· 未通过条目输出位置与原因 | 2 | Highest | S2 | TSDB-24 |
| TSDB-26 | Task | parser 模糊测试 | · 连续 10 万次变异无 panic<br>· 失败样本自动最小化并入库 | 3 | Medium | S2 | TSDB-23 |

### EP3 · Semantics: types, labels, time ranges

| Key | 类型 | 摘要 | 验收标准 | 点 | 优先级 | Sprint | 依赖 |
|---|---|---|---|---:|---|---|---|
| TSDB-27 | Story | 类型系统与样本种类 | · 每个 AST 节点可推导出类型<br>· 类型错误在分析期而非执行期报出 | 5 | Highest | S2 | TSDB-22 |
| TSDB-28 | Story | 函数签名表（91 项） | · 91 个函数全部有条目，缺项导致编译失败<br>· 丢名标记与语料实测一致（rate/last_over_time 等） | 8 | Highest | S3 | TSDB-27 |
| TSDB-29 | Story | 选择器物理时间区间 | · 与 Prometheus `getTimeRangesForSelector` 的边界用例逐条一致<br>· range query 的每个 selector 只读一次 | 8 | Highest | S3 | TSDB-27 |
| TSDB-30 | Story | 标签规则集中化 | · `docs/compatibility.md` §5.2 六条规则各有一条测试<br>· 规则表可被文档生成器读取 | 5 | Highest | S3 | TSDB-27 |
| TSDB-31 | Story | 聚合与分组校验 | · topk(NaN,...) 报错，quantile(φ>1) 报错<br>· 基数超限产生 Resource 类错误 | 5 | Highest | S4 | TSDB-30 |
| TSDB-32 | Story | 二元算子语义 | · 两侧标签集的匹配矩阵有表驱动测试<br>· 结果标签规则与 Prometheus 一致 | 5 | Highest | S4 | TSDB-30 |
| TSDB-33 | Task | 语义 golden 测试集 | · 每条规则至少一个正例与一个反例<br>· 新增规则必须同时新增用例 | 5 | Highest | S4 | TSDB-29, TSDB-30 |

### EP4 · Logical plan and optimizer

| Key | 类型 | 摘要 | 验收标准 | 点 | 优先级 | Sprint | 依赖 |
|---|---|---|---|---:|---|---|---|
| TSDB-34 | Story | LogicalPlan IR 定义 | · 每个节点有 schema 与语义说明<br>· IR 不依赖 Arrow 与 DataFusion | 8 | Highest | S4 | TSDB-29 |
| TSDB-35 | Story | AST → LogicalPlan 构建器 | · 所有语料查询都能产出计划或被明确拒绝<br>· 计划节点数与 AST 规模的比值可解释（无隐藏复制） | 8 | Highest | S5 | TSDB-34 |
| TSDB-36 | Story | 选择器剪枝与投影裁剪 | · 对 {job="api"} 的查询读取序列数下降 ≥40%（20k 数据集）<br>· 剪枝前后结果逐值一致 | 5 | High | S5 | TSDB-35 |
| TSDB-37 | Story | 步长网格折叠与常量折叠 | · 常量表达式在计划期求值<br>· 折叠后结果不变（差分测试） | 5 | High | S5 | TSDB-35 |
| TSDB-38 | Story | 安全聚合下推 | · 下推集合有明确白名单<br>· 关闭下推后结果完全一致 | 5 | Medium | backlog | TSDB-35 |
| TSDB-39 | Task | 计划渲染与快照测试 | · 优化器规则改动必须修改快照并通过评审<br>· 渲染含选择器时间区间与分区数 | 3 | High | S5 | TSDB-35 |

### EP5 · Native runtime: vectorized operators

| Key | 类型 | 摘要 | 验收标准 | 点 | 优先级 | Sprint | 依赖 |
|---|---|---|---|---:|---|---|---|
| TSDB-40 | Story | 批格式与流协议 | · schema 与 base 表一致且有文档<br>· 流中错误可携带算子上下文 | 5 | Highest | S5 | TSDB-34 |
| TSDB-41 | Story | Scan 算子与分区 | · 分区数变化不改变结果<br>· 20k 序列扫描吞吐 ≥120k 序列/s | 8 | Highest | S6 | TSDB-40 |
| TSDB-42 | Story | InstantLookup 算子 | · lookback 边界表逐条通过（含恰好等于 lookback 不可见）<br>· stale 之后的 step 不产生行 | 5 | Highest | S6 | TSDB-41 |
| TSDB-43 | Story | RangeWindow 算子 | · 窗口两端各有一条边界测试<br>· 跨块序列的窗口与单块一致 | 5 | Highest | S6 | TSDB-41 |
| TSDB-44 | Story | 外推内核（rate/increase/delta 共用） | · 与现有 21 条 rate 测试一致<br>· 内核为纯函数，可单测 | 8 | Highest | S6 | TSDB-43 |
| TSDB-45a | Story | 函数内核迁移（现有 53 项） | · 53 项全部通过原有用例<br>· 不再有函数内直接读块 | 8 | Highest | S7 | TSDB-44, TSDB-57 |
| TSDB-45b | Story | 函数新增（38 项缺失） | · 算子覆盖矩阵显示 91/91<br>· 每项至少一条语料或单测 | 8 | High | backlog | TSDB-45a, TSDB-63 |
| TSDB-46 | Story | 聚合内核 | · sum/avg 的补偿求和与 1e308 用例通过<br>· topk 忽略直方图样本 | 8 | Highest | S7 | TSDB-42 |
| TSDB-47 | Story | 二元与集合算子内核 | · 语料二元类用例通过率 ≥80%<br>· 左侧顺序与标签规则与 Prometheus 一致 | 8 | Highest | S7 | TSDB-46 |
| TSDB-48 | Story | 并行调度与确定性输出 | · 8 线程吞吐 ≥3×（相对单线程）<br>· 同一查询两次运行输出逐字节一致 | 5 | High | backlog | TSDB-47 |
| TSDB-49 | Story | 结果组装三形态 | · 三种形态各有一条端到端测试<br>· gap 与空结果可区分 | 3 | Highest | S7 | TSDB-46 |

### EP6 · DataFusion backend (optional)

| Key | 类型 | 摘要 | 验收标准 | 点 | 优先级 | Sprint | 依赖 |
|---|---|---|---|---:|---|---|---|
| TSDB-50 | Story | LogicalPlan → ExecutionPlan 骨架 | · feature 关闭时零 DF 依赖<br>· 一条 instant 查询可端到端执行 | 8 | High | backlog | TSDB-39 |
| TSDB-51 | Story | Scan 表提供者 | · DF 计划中出现我们的 Scan 节点<br>· 统计信息（行数估计）可被优化器使用 | 5 | High | backlog | TSDB-50 |
| TSDB-52 | Story | 窗口算子的 DF 表达 | · 窗口语义在 DF 路径与原生路径一致<br>· 计划快照显示窗口算子未被拆解 | 8 | High | backlog | TSDB-51 |
| TSDB-53 | Story | 聚合与二元算子映射 | · 聚合结果标签与原生一致<br>· 二元算子的 cardinality 校验仍由我们完成 | 5 | High | backlog | TSDB-52 |
| TSDB-54 | Story | 内存池与并行接入 | · 超预算触发可读错误而非 OOM<br>· 分区数受预算约束 | 5 | Medium | backlog | TSDB-53 |
| TSDB-55 | Task | 后端一致性 harness | · 语料全量双跑，差异 ≤1%<br>· 差异样本自动落盘并归类 | 5 | Highest | backlog | TSDB-53 |

### EP7 · Value model and native histograms

| Key | 类型 | 摘要 | 验收标准 | 点 | 优先级 | Sprint | 依赖 |
|---|---|---|---|---:|---|---|---|
| TSDB-56 | Spike | Arrow 值模型 A/B/C 实测（时间盒 3 天） | · 三方案在同一基准上各出一组数字<br>· 给出推荐并写入 ADR（含放弃理由） | 5 | Highest | S0 | — |
| TSDB-57 | Story | 值模型落地 | · stale 的 0x7ff0...0002 位模式在往返后不变<br>· 直方图行不经过 f64 | 8 | Highest | backlog | TSDB-56, TSDB-40 |
| TSDB-58 | Story | 直方图读取与转换 | · 与 tests/data/prom-block 的真实直方图逐字段一致<br>· 2^60 计数不变 | 5 | Highest | backlog | TSDB-57 |
| TSDB-59 | Story | 直方图运算内核 | · histograms.test 的 rate/sum 类用例通过<br>· schema 不兼容时报错而非猜测 | 13 | Highest | backlog | TSDB-58, TSDB-44 |
| TSDB-60 | Story | 直方图结果比较层 | · 期望值为直方图的用例从 skip 变为 pass/fail<br>· 比较报告能指出哪个桶不同 | 5 | Highest | backlog | TSDB-57 |
| TSDB-61 | Task | stale/NaN/Inf 位级保证测试 | · 四层各有断言<br>· 出现过一次『把 stale 当普通 NaN』的回归用例 | 3 | Highest | backlog | TSDB-57 |

### EP8 · Functions and operators parity

| Key | 类型 | 摘要 | 验收标准 | 点 | 优先级 | Sprint | 依赖 |
|---|---|---|---|---:|---|---|---|
| TSDB-62 | Story | 日期时间函数族（9 项） | · 与 Prometheus 的 UTC 语义一致<br>· 时间戳向下取整规则有测试 | 5 | High | backlog | TSDB-45a |
| TSDB-63 | Story | histogram_* 函数族（8 项） | · histogram_quantile 的插值与边界与上游一致<br>· 空桶与单桶边界有测试 | 8 | Highest | backlog | TSDB-59 |
| TSDB-64 | Story | 其余函数（8 项） | · 每项有语料或单测<br>· 实验性的按 flag 关闭 | 5 | Medium | backlog | TSDB-45a |
| TSDB-65 | Story | 实验语法 flag 四组 | · flag 关闭时对应语法报错<br>· flag 打开后语料实验类用例可跑 | 5 | Medium | backlog | TSDB-62 |
| TSDB-66 | Task | 算子覆盖矩阵自动生成 | · 矩阵随代码变化自动更新<br>· 缺实现/不一致会显红 | 3 | High | backlog | TSDB-63 |

### EP9 · Conformance and differential testing

| Key | 类型 | 摘要 | 验收标准 | 点 | 优先级 | Sprint | 依赖 |
|---|---|---|---|---:|---|---|---|
| TSDB-67 | Task | conformance 拆为独立 crate | · 解释器可被外部用作库<br>· 报告 JSON schema 有版本号 | 5 | Highest | S3 | TSDB-12 |
| TSDB-68 | Task | 报告分类升级 | · 每类有计数与代表用例<br>· 分类变化会在报告中体现 | 3 | Highest | backlog | TSDB-67 |
| TSDB-69 | Story | 差分 harness（对真 Prometheus） | · 可配置 Prometheus 版本与语料子集<br>· 差异输出查询、期望、实际、位置 | 8 | High | backlog | TSDB-55 |
| TSDB-70 | Task | 语料版本与 provenance | · 两次运行报告可在语料未变时完全一致<br>· 语料变更会让报告显式变化 | 2 | Highest | S2 | TSDB-67 |
| TSDB-71 | Task | 兼容性文档自动生成 | · 文档不手写数字<br>· 过期的数字会导致 CI 失败 | 3 | High | backlog | TSDB-68 |
| TSDB-72 | Task | property 测试 | · 每类至少 3 个性质<br>· 失败样本自动最小化 | 5 | Medium | backlog | TSDB-42 |

### EP10 · Performance and memory

| Key | 类型 | 摘要 | 验收标准 | 点 | 优先级 | Sprint | 依赖 |
|---|---|---|---|---:|---|---|---|
| TSDB-73 | Task | 分层微基准 | · 每层有 p50/p95 与外部可比口径<br>· 基准结果入库为历史曲线 | 5 | High | backlog | TSDB-49 |
| TSDB-74 | Task | 20k 序列回归基准进 CI | · 超过门限即失败并给出对比<br>· 波动容忍 ±15% | 3 | High | backlog | TSDB-73 |
| TSDB-75 | Story | 内存核算 | · 超限产生 Resource 错误<br>· 算子级内存可查询 | 5 | High | backlog | TSDB-46 |
| TSDB-76 | Story | spill（聚合与范围窗口） | · 强制低预算跑通 20k×11 步聚合<br>· spill 与不 spill 结果一致 | 8 | Medium | backlog | TSDB-75 |
| TSDB-77 | Task | 批大小与并行度调优报告 | · 报告含推荐配置与拐点<br>· 结论可复现 | 3 | Low | backlog | TSDB-76 |

### EP11 · Public API, CLI and documentation

| Key | 类型 | 摘要 | 验收标准 | 点 | 优先级 | Sprint | 依赖 |
|---|---|---|---|---:|---|---|---|
| TSDB-78 | Story | 稳定库 API | · API 有 semver 承诺与迁移指南<br>· 示例覆盖 instant/range/scalar | 5 | High | backlog | TSDB-55 |
| TSDB-79 | Story | CLI/REPL | · `promql query --dir ... 'rate(x[5m])'` 可用<br>· 支持 --explain 与 --json | 3 | Medium | backlog | TSDB-78 |
| TSDB-80 | Task | explain 输出 | · explain 输出含每个 selector 的 [mint,maxt)<br>· 与计划快照一致 | 3 | High | backlog | TSDB-39 |
| TSDB-81 | Task | 兼容性声明与发布 checklist | · 声明与语料报告同源<br>· 发布前 checklist 全部勾选 | 2 | Highest | backlog | TSDB-71 |

## 5. Jira 导入说明

- 用 `docs/task-backlog.csv`，列名已对齐 Jira 的 CSV 导入字段（`Issue Key` 留空则由 Jira 生成，
  本文件里的 Key 仅用于交叉引用与依赖表达）。
- `Epic Link` 填 Epic 的 Key；导入时先把 11 个 Epic 建好，或用 `Epic Name` 列建立关联。
- 依赖：CSV 中的 `Depends On` 不是 Jira 原生列。两种做法：
  1) 用 Jira 的 *CSV 导入 → 映射字段 → 链接* 功能，把该列映射为 *is blocked by*；
  2) 导入后用一次性脚本按该列建链接（Key 已稳定，脚本可重复执行）。
- `Sprint` 列导入为文本字段或映射到已有的 Sprint；未排期事项保持空值即进入 Backlog。
- 建议给每个 Epic 建一个 Version 或 Component，便于在路线图上按里程碑过滤。

## 6. 与调研报告的对应关系

| 调研结论 | 落地事项 |
|---|---|
| D1 自研 Parser/AST | EP2 全部 |
| D2 单一语义 IR + 两后端 | EP3、EP4、EP6，尤其 TSDB-50、TSDB-55 |
| D3 值模型待定 | TSDB-56（先 spike）、TSDB-57 |
| D4 pull 流 + 混合粒度 | TSDB-40、TSDB-48 |
| D5 时间语义集中 | TSDB-29、TSDB-42、TSDB-43 |
| D6 先核算后 spill | TSDB-75、TSDB-76 |
| D7 四道门禁 | EP9 全部 |
| R9 重建期功能倒退 | S7 出口以「语料通过数不低于 433」判定 |
