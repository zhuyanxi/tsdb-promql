# tsdb-promql 详细任务故事（Jira Story 模板）

> 由 `scripts/gen_task_stories.py` 从 `scripts/stories_data.py` 生成；与 `docs/task-backlog.md`、`docs/task-backlog.csv` 是同一份数据的三种渲染，本文是详细版。改内容请改数据，不要手改本文。
> 调研依据：`docs/research-promql-engine.md`。

**进度：34 / 71 个事项已完成（175 / 360 点）。**

## 1. 怎么读这份文档

每个故事按同一模板写：用户故事 / 背景 / 验收标准（正常、边界、异常、非功能）/ 范围 /
参考资料与依赖。验收标准用 Given–When–Then，且必须能被机器判定：测试、门禁或报告字段。


| 约定 | 说明 |
|---|---|
| 顺序 | 正文按**执行顺序**排列：依赖图拓扑序，同层内 Highest → High → Medium → Low，再按 Key |
| 角色 | 查询引擎开发者、平台/存储开发者、SRE/容量负责人、数据分析师（终端用户）、测试工程师、项目负责人 |
| 估算 | Fibonacci 1/2/3/5/8/13；1 点 ≈ 半天，13 点须再拆 |
| Sprint | S0–S7 为已承诺的八个双周窗口；`backlog` 表示尚未排期（M3–M6） |
| Done | ✅ 表示验收标准已在 main 上核对通过，并附提交号；⬜ 表示未开始或未验收 |
| 勾选框 | 已完成事项的验收标准勾选；未完成事项全部留空，避免‘看起来做了’ |

### 1.1 Definition of Ready

- 输入与输出明确（数据结构或可观察行为）；
- 验收标准可被机器判定；
- 依赖已完成或同 Sprint 内可完成；
- 估算 ≤13 点，风险与回退路径已识别。

### 1.2 Definition of Done

- 合并到 main，CI 全绿（test / clippy / rustdoc / 边界守卫 / 语料门禁）；
- 新增或修改的行为有测试，且测试无需网络；
- 支持面变化时，`docs/compatibility.md` 或语料报告同步更新；
- 性能特征变化时，`docs/performance.md` 有对应数字；
- 无遗留 TODO，或已建 Jira 事项并链接。

## 2. 执行顺序总表

| # | Key | 类型 | 摘要 | 优先级 | 点 | Sprint | 依赖 | Done |
|---:|---|---|---|---|---:|---|---|---|
| 1 | TSDB-12 | Task | 建立模块骨架与 feature 开关 | Highest | 3 | S0 | — | ✅ |
| 2 | TSDB-13 | Task | CI 边界守卫：禁止反向依赖 | Highest | 2 | S0 | TSDB-12 | ✅ |
| 3 | TSDB-14 | Task | 统一错误分类与稳定错误码 | Highest | 3 | S0 | TSDB-12 | ✅ |
| 4 | TSDB-17 | Story | 词法骨架与 token 集 | Highest | 5 | S1 | TSDB-14 | ✅ |
| 5 | TSDB-18 | Story | 数字与时长字面量 | Highest | 3 | S1 | TSDB-17 | ✅ |
| 6 | TSDB-19 | Story | 字符串与转义（Go 语义） | Highest | 3 | S1 | TSDB-17 | ✅ |
| 7 | TSDB-20 | Story | 标签匹配器与 metric name 合成 | Highest | 3 | S1 | TSDB-17 | ✅ |
| 8 | TSDB-21 | Story | 表达式优先级与结合性 | Highest | 5 | S2 | TSDB-20 | ✅ |
| 9 | TSDB-22 | Story | 聚合、函数调用、子查询、@/offset 语法 | Highest | 5 | S2 | TSDB-21 | ✅ |
| 10 | TSDB-24 | Task | 上游 parser 测试集对照 harness | Highest | 5 | S1 | TSDB-22 | ✅ |
| 11 | TSDB-25 | Task | 语料 763 条表达式解析门禁 | Highest | 2 | S2 | TSDB-24 | ✅ |
| 12 | TSDB-27 | Story | 类型系统与样本种类 | Highest | 5 | S2 | TSDB-22 | ✅ |
| 13 | TSDB-28 | Story | 函数签名表（91 项） | Highest | 8 | S3 | TSDB-27 | ✅ |
| 14 | TSDB-29 | Story | 选择器物理时间区间 | Highest | 8 | S3 | TSDB-27 | ✅ |
| 15 | TSDB-30 | Story | 标签规则集中化 | Highest | 5 | S3 | TSDB-27 | ✅ |
| 16 | TSDB-31 | Story | 聚合与分组校验 | Highest | 5 | S4 | TSDB-30 | ✅ |
| 17 | TSDB-32 | Story | 二元算子语义 | Highest | 5 | S4 | TSDB-30 | ✅ |
| 18 | TSDB-33 | Task | 语义 golden 测试集 | Highest | 5 | S4 | TSDB-29, TSDB-30 | ✅ |
| 19 | TSDB-34 | Story | LogicalPlan IR 定义 | Highest | 8 | S4 | TSDB-29 | ✅ |
| 20 | TSDB-35 | Story | AST → LogicalPlan 构建器 | Highest | 8 | S5 | TSDB-34 | ✅ |
| 21 | TSDB-40 | Story | 批格式与流协议 | Highest | 5 | S5 | TSDB-34 | ✅ |
| 22 | TSDB-41 | Story | Scan 算子与分区 | Highest | 8 | S6 | TSDB-40 | ✅ |
| 23 | TSDB-42 | Story | InstantLookup 算子 | Highest | 5 | S6 | TSDB-41 | ✅ |
| 24 | TSDB-43 | Story | RangeWindow 算子 | Highest | 5 | S6 | TSDB-41 | ✅ |
| 25 | TSDB-44 | Story | 外推内核（rate/increase/delta 共用） | Highest | 8 | S6 | TSDB-43 | ✅ |
| 26 | TSDB-45a | Story | 函数内核迁移（现有 53 项） | Highest | 8 | S7 | TSDB-44 | ✅ |
| 27 | TSDB-46 | Story | 聚合内核 | Highest | 8 | S7 | TSDB-42 | ✅ |
| 28 | TSDB-47 | Story | 二元与集合算子内核 | Highest | 8 | S7 | TSDB-46 | ✅ |
| 29 | TSDB-49 | Story | 结果组装三形态 | Highest | 3 | S7 | TSDB-46 | ✅ |
| 30 | TSDB-56 | Spike | Arrow 值模型 A/B/C 实测（时间盒 3 天） | Highest | 5 | S0 | — | ⬜ |
| 31 | TSDB-57 | Story | 值模型落地 | Highest | 8 | backlog | TSDB-56, TSDB-40 | ⬜ |
| 32 | TSDB-60 | Story | 直方图结果比较层 | Highest | 5 | backlog | TSDB-57 | ⬜ |
| 33 | TSDB-61 | Task | stale/NaN/Inf 位级保证测试 | Highest | 3 | backlog | TSDB-57 | ⬜ |
| 34 | TSDB-67 | Task | conformance 拆为独立 crate | Highest | 5 | S3 | TSDB-12 | ⬜ |
| 35 | TSDB-68 | Task | 报告分类升级 | Highest | 3 | backlog | TSDB-67 | ⬜ |
| 36 | TSDB-70 | Task | 语料版本与 provenance | Highest | 2 | S2 | TSDB-67 | ⬜ |
| 37 | TSDB-16 | Spike | 单 crate 模块 vs 多 crate 工作区（时间盒 2 天） | High | 2 | S0 | — | ⬜ |
| 38 | TSDB-23 | Story | 位置区间与多错误恢复 | High | 3 | S2 | TSDB-22 | ✅ |
| 39 | TSDB-36 | Story | 选择器剪枝与投影裁剪 | High | 5 | S5 | TSDB-35 | ✅ |
| 40 | TSDB-37 | Story | 步长网格折叠与常量折叠 | High | 5 | S5 | TSDB-35 | ✅ |
| 41 | TSDB-39 | Task | 计划渲染与快照测试 | High | 3 | S5 | TSDB-35 | ✅ |
| 42 | TSDB-45b | Story | 函数新增（38 项缺失，已实现 21） | High | 8 | backlog | TSDB-45a | ⬜ |
| 43 | TSDB-48 | Story | 并行调度与确定性输出 | High | 5 | backlog | TSDB-47 | ⬜ |
| 44 | TSDB-50 | Story | LogicalPlan → ExecutionPlan 骨架 | High | 8 | backlog | TSDB-39 | ⬜ |
| 45 | TSDB-51 | Story | Scan 表提供者 | High | 5 | backlog | TSDB-50 | ⬜ |
| 46 | TSDB-52 | Story | 窗口算子的 DF 表达 | High | 8 | backlog | TSDB-51 | ⬜ |
| 47 | TSDB-53 | Story | 聚合与二元算子映射 | High | 5 | backlog | TSDB-52 | ⬜ |
| 48 | TSDB-55 | Task | 后端一致性 harness | Highest | 5 | backlog | TSDB-53 | ⬜ |
| 49 | TSDB-58 | Story | 直方图读取与转换 | High | 5 | backlog | TSDB-57 | ⬜ |
| 50 | TSDB-59 | Story | 直方图运算内核 | Highest | 13 | backlog | TSDB-58, TSDB-44 | ⬜ |
| 51 | TSDB-63 | Story | histogram_* 函数族（8 项） | Highest | 8 | backlog | TSDB-59 | ⬜ |
| 52 | TSDB-62 | Story | 日期时间函数族（9 项） | High | 5 | backlog | TSDB-45a | ⬜ |
| 53 | TSDB-66 | Task | 算子覆盖矩阵自动生成 | High | 3 | backlog | TSDB-63 | ⬜ |
| 54 | TSDB-69 | Story | 差分 harness（对真 Prometheus） | High | 8 | backlog | TSDB-55 | ⬜ |
| 55 | TSDB-71 | Task | 兼容性文档自动生成 | High | 3 | backlog | TSDB-68 | ⬜ |
| 56 | TSDB-81 | Task | 兼容性声明与发布 checklist | Highest | 2 | backlog | TSDB-71 | ⬜ |
| 57 | TSDB-73 | Task | 分层微基准 | High | 5 | backlog | TSDB-49 | ⬜ |
| 58 | TSDB-74 | Task | 20k 序列回归基准进 CI | High | 3 | backlog | TSDB-73 | ⬜ |
| 59 | TSDB-75 | Story | 内存核算 | High | 5 | backlog | TSDB-46 | ⬜ |
| 60 | TSDB-78 | Story | 稳定库 API | High | 5 | backlog | TSDB-55 | ⬜ |
| 61 | TSDB-80 | Task | explain 输出 | High | 3 | backlog | TSDB-39 | ⬜ |
| 62 | TSDB-15 | Task | 可观测性骨架 | Medium | 3 | S0 | TSDB-12 | ⬜ |
| 63 | TSDB-26 | Task | parser 模糊测试 | Medium | 3 | S2 | TSDB-23 | ⬜ |
| 64 | TSDB-38 | Story | 安全聚合下推 | Medium | 5 | S5 | TSDB-35 | ✅ |
| 65 | TSDB-54 | Story | 内存池与并行接入 | Medium | 5 | backlog | TSDB-53 | ⬜ |
| 66 | TSDB-64 | Story | 其余函数（8 项） | Medium | 5 | backlog | TSDB-45a | ⬜ |
| 67 | TSDB-65 | Story | 实验语法 flag 四组 | Medium | 5 | backlog | TSDB-62 | ⬜ |
| 68 | TSDB-72 | Task | property 测试 | Medium | 5 | backlog | TSDB-42 | ⬜ |
| 69 | TSDB-76 | Story | spill（聚合与范围窗口） | Medium | 8 | backlog | TSDB-75 | ⬜ |
| 70 | TSDB-79 | Story | CLI/REPL | Medium | 3 | backlog | TSDB-78 | ⬜ |
| 71 | TSDB-77 | Task | 批大小与并行度调优报告 | Low | 3 | backlog | TSDB-76 | ⬜ |

### 2.1 按 Sprint 的负载

| Sprint | 事项 | 点数 |
|---|---|---:|
| S0 | 6 项：TSDB-12, TSDB-13, TSDB-14, TSDB-56, TSDB-16, TSDB-15 | 18 |
| S1 | 5 项：TSDB-17, TSDB-18, TSDB-19, TSDB-20, TSDB-24 | 19 |
| S2 | 7 项：TSDB-21, TSDB-22, TSDB-25, TSDB-27, TSDB-70, TSDB-23, TSDB-26 | 25 |
| S3 | 4 项：TSDB-28, TSDB-29, TSDB-30, TSDB-67 | 26 |
| S4 | 4 项：TSDB-31, TSDB-32, TSDB-33, TSDB-34 | 23 |
| S5 | 6 项：TSDB-35, TSDB-40, TSDB-36, TSDB-37, TSDB-39, TSDB-38 | 31 |
| S6 | 4 项：TSDB-41, TSDB-42, TSDB-43, TSDB-44 | 26 |
| S7 | 4 项：TSDB-45a, TSDB-46, TSDB-47, TSDB-49 | 27 |
| backlog | 31 项：TSDB-57, TSDB-60, TSDB-61, TSDB-68, TSDB-45b, TSDB-48, TSDB-50, TSDB-51, TSDB-52, TSDB-53, TSDB-55, TSDB-58, TSDB-59, TSDB-63, TSDB-62, TSDB-66, TSDB-69, TSDB-71, TSDB-81, TSDB-73, TSDB-74, TSDB-75, TSDB-78, TSDB-80, TSDB-54, TSDB-64, TSDB-65, TSDB-72, TSDB-76, TSDB-79, TSDB-77 | 165 |

## 3. 故事明细（按执行顺序）

### 1. TSDB-12 · 建立模块骨架与 feature 开关

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Task | EP1 | Highest | 3 | S0 | — | ✅ 已完成（`b5ce3bd`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：在现有 crate 里按 syntax/semantics/plan/runtime/backend-datafusion 建好模块骨架与 feature 开关
- **以便于**：后续每个里程碑都能在稳定的目录与依赖方向下落代码，而不是边写边搬

#### 2. 背景说明

重构前的 src/ 有 5,397 行，语义、Arrow 表示与执行混在同一层；`promql-rs` 的 AST 是唯一中间表示，规则无处安放。调研报告 D1/D2 要求先固定分层，再谈实现，否则‘独立编译器’会在三个月内退化成口号。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given 默认 feature，When 执行 `cargo build`，Then `compiled_layers()` 返回 [syntax, semantics, plan, runtime]
- [x] **正常流程**：Given 任一层的占位入口，When 调用它，Then 返回 `Error::Unsupported` 且消息含 Jira 号
- [x] **边界条件**：Given `--no-default-features`，When 构建并跑测试，Then 行为与改造前逐字一致（312 测试）
- [x] **边界条件**：Given 只开 `backend-datafusion`，When 构建，Then 不编译 runtime 且不报错
- [x] **异常与权限**：Given 缺少某层依赖，When 打开上层 feature，Then Cargo 直接拒绝，而不是运行时才发现
- [x] **非功能要求**：Given 三种配置，When `cargo doc` 与 `cargo clippy -D warnings`，Then 零告警

#### 4. 范围界定

**包含 (In Scope)**
- 五个模块目录与入口
- feature 图与默认值
- 占位错误约定
- `compiled_layers()`

**不包含 (Out of Scope)**
- 任何真实解析或执行逻辑
- 工作区拆分（见 TSDB-16）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/research-promql-engine.md` §2；`docs/baseline.md` §1.3
- **前置依赖**：无

### 2. TSDB-13 · CI 边界守卫：禁止反向依赖

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Task | EP1 | Highest | 2 | S0 | #TSDB-12 | ✅ 已完成（`a2523a1`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：用机器检查每个分层模块是否 import 了它不该看见的东西
- **以便于**：依赖方向由构建系统强制，而不是靠代码评审时的自觉

#### 2. 背景说明

Cargo 的 feature 图只能保证正向依赖（上层编译需要下层），无法表达负向约束：syntax 不该看见 arrow，runtime 不该看见 datafusion。没有守卫时，一次‘先这么写’就会把分层破掉，而这类回退在评审里极难发现。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given 任意受管模块，When 其代码引用了白名单外的路径，Then `cargo test --all-targets` 失败并指出 file:line
- [x] **正常流程**：Given 违规发生在行内路径（非 use），When 运行守卫，Then 同样被抓到
- [x] **边界条件**：Given 模块文档里提到 datafusion，When 扫描，Then 不判违规（注释先被去除）
- [x] **边界条件**：Given 字符串字面量含 `arrow::`，When 扫描，Then 不判违规（字符串内容被屏蔽）
- [x] **异常与权限**：Given `// boundary-allow:` 未写理由或理由过短，When 扫描，Then 以 boundary-allow 违规失败
- [x] **非功能要求**：Given 全库扫描，When 运行守卫，Then 耗时 <1s 且不依赖网络

#### 4. 范围界定

**包含 (In Scope)**
- 白名单规则表
- 注释/字符串净化
- 违规消息含 why 与 fix
- 豁免带理由

**不包含 (Out of Scope)**
- 检查外部 crate 的传递依赖
- 许可证与供应链审计

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`tests/boundaries.rs`；`docs/baseline.md` §1.3
- **前置依赖**：需先完成 #TSDB-12

### 3. TSDB-14 · 统一错误分类与稳定错误码

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Task | EP1 | Highest | 3 | S0 | #TSDB-12 | ✅ 已完成（`6c97175`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：把 Parse/Semantic/Plan/Execution/Resource/Cancelled 六类错误分开，并给每类稳定错误码
- **以便于**：调用方能按阶段决定重试或修复，语料报告也能按‘谁拒绝的’统计而不是一句话字符串

#### 2. 背景说明

改造前所有查询问题都塞在 `InvalidQuery` 里，语料只能按 reason 字符串前缀分类。分类表跑出来后发现：2,136 个未通过用例里真正语义差异只有 4 例，其余是解析缺口（930）与有意拒绝（1,200）——这个结论直接决定了后续投入顺序。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given 任一错误，When 读取 `category()` 与 `code()`，Then 得到唯一类别与 `E_*` 码
- [x] **正常流程**：Given 语料运行，When 生成报告，Then 报告含按类别的计数表
- [x] **边界条件**：Given `BlockSet(Cancelled)`，When 取类别，Then 为 Cancelled 而非 Execution
- [x] **边界条件**：Given 用例跑过但值不一致，When 聚合，Then 归入 mismatch 而不是某个阶段
- [x] **异常与权限**：Given 新增一个 Error 变体但未归类，When 编译，Then 失败（代表样本数组不完整）
- [x] **非功能要求**：Given 改写错误消息，When 运行测试，Then 错误码保持不变

#### 4. 范围界定

**包含 (In Scope)**
- Category 枚举与 code()
- `InvalidQuery`→`Semantic`
- 报告按类别聚合

**不包含 (Out of Scope)**
- 按错误码做 HTTP 映射（本 crate 无 HTTP 层）
- 国际化消息

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/baseline.md` §1.4；`src/error.rs`
- **前置依赖**：需先完成 #TSDB-12

### 4. TSDB-17 · 词法骨架与 token 集

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP2 | Highest | 5 | S1 | #TSDB-14 | ✅ 已完成（`fba8f68`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：把 PromQL 文本切分成带位置区间的 token 流
- **以便于**：语法层能在稳定输入上工作，错误也能指向具体字节

#### 2. 背景说明

`promql-rs` 的 pest 文法在 930/2569 个语料用例上失败，且对零参函数直接 panic。自研前端的第一块是词法：它决定了后续所有错误信息的质量。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given `rate(x[5m])`，When 词法分析，Then 得到标识符/括号/矩阵/时长的 token 序列
- [x] **正常流程**：Given `1h30m`，When 词法分析，Then 产出单个 DURATION token 而非三段
- [x] **边界条件**：Given UTF-8 指标名，When 词法分析，Then 按字节推进且位置不回退
- [x] **边界条件**：Given 8 位十六进制转义 `\xff`，When 词法分析，Then 保留字节值而非三字符文本
- [x] **异常与权限**：Given 非法字符 `?`，When 词法分析，Then 返回 `Span` 指向该字节
- [x] **非功能要求**：Given 1 KB 查询，When 词法分析，Then <20µs（单核）

#### 4. 范围界定

**包含 (In Scope)**
- token 类别表
- 位置区间
- 时长与数字的合并规则

**不包含 (Out of Scope)**
- 语法树构建（TSDB-21）
- 语义校验

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/research-promql-engine.md` §5.1；上游 `promql/parser/lex.go`
- **前置依赖**：需先完成 #TSDB-14

### 5. TSDB-18 · 数字与时长字面量

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP2 | Highest | 3 | S1 | #TSDB-17 | ✅ 已完成（`a6ab15a`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：正确解析 PromQL 的数字与时长写法，包括复合时长与特殊浮点
- **以便于**：`20s500ms`、`0x1f`、`Inf` 这类写法不会在解析阶段被误判

#### 2. 背景说明

现有 `parse_duration` 曾因提前 `strip_suffix("ms")` 而把 `20s500ms` 解析失败，导致两个语料文件整体不可跑；这类 bug 只有在边界用例上才暴露。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given `20s500ms`，When 解析时长，Then 得到 20500ms
- [x] **正常流程**：Given `0x1f`，When 解析数字，Then 得到 31
- [x] **边界条件**：Given `Inf`/`NaN`/`-Inf`，When 解析数字，Then 得到对应浮点值
- [x] **边界条件**：Given `1e-9` 与 `.5`，When 解析数字，Then 均合法
- [x] **异常与权限**：Given `5x`，When 解析时长，Then 报错并指出未知单位
- [x] **非功能要求**：Given 时长表达式 flag 关闭，When 输入 `(1+2)m`，Then 报 parse 错误而非静默求值

#### 4. 范围界定

**包含 (In Scope)**
- 数字/时长字面量
- 特殊浮点拼写
- 原始文本保留

**不包含 (Out of Scope)**
- 时长表达式求值（TSDB-65）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/compatibility.md` §5.3
- **前置依赖**：需先完成 #TSDB-17

### 6. TSDB-19 · 字符串与转义（Go 语义）

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP2 | Highest | 3 | S1 | #TSDB-17 | ✅ 已完成（`b35e3e7`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：按 Go 的规则解析双引号、反引号与转义序列，并拒绝单引号字符串
- **以便于**：`label_replace` 的正则与替换串能拿到正确字节，行为与 Prometheus 一致

#### 2. 背景说明

语料里有 6 个 `expect fail` 用例依赖‘单引号必须被拒绝’，而旧解析器放过了它们，成为已知分歧之一（`docs/compatibility.md` §5.2）。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given `"a\nb"`，When 解析字符串，Then 得到含换行的值
- [x] **正常流程**：Given 反引号字符串，When 解析，Then 不做转义且可含双引号
- [x] **边界条件**：Given `"\xff"`，When 解析，Then 得到 0xFF 字节；作为标签名时后续校验拒绝
- [x] **异常与权限**：Given `'abc'`，When 解析，Then 报 parse 错误并指出单引号位置
- [x] **非功能要求**：Given 含 `\u` 转义，When 解析，Then 与 Go `strconv.Unquote` 行为一致

#### 4. 范围界定

**包含 (In Scope)**
- 三种引号形态
- 转义表
- 错误位置

**不包含 (Out of Scope)**
- 正则编译（由函数层负责）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/compatibility.md` §5.2；`src/conformance.rs` 的 `unescape`
- **前置依赖**：需先完成 #TSDB-17

### 7. TSDB-20 · 标签匹配器与 metric name 合成

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP2 | Highest | 3 | S1 | #TSDB-17 | ✅ 已完成（`415fc29`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：把 `{k="v"}` 与裸指标名解析成统一的匹配器列表
- **以便于**：选择器在语法层就只有一个形态，语义层不必再区分两种写法

#### 2. 背景说明

`api{job="x"}` 与 `{__name__="api",job="x"}` 在 Prometheus 里等价；旧实现靠字符串拼接转换，容易在转义与顺序上出错。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given `api{job="x"}`，When 解析，Then AST 含 `__name__="api"` 与 `job="x"` 两个匹配器
- [x] **正常流程**：Given `{job!="x"}`，When 解析，Then 保留否定运算符
- [x] **边界条件**：Given 空标签集 `{}`，When 解析，Then 报错（至少一个匹配器不能为空串）
- [x] **边界条件**：Given 重复标签 `{handler="/a",handler="/b"}`，When 解析，Then **合法**（两个匹配器同时生效）—— 上游允许，语料有正例
- [x] **异常与权限**：Given 未闭合花括号，When 解析，Then 报错并指向起始位置
- [x] **异常与权限**：Given 标签名含 `:`，When 解析，Then 报错（冒号只属指标名）
- [x] **非功能要求**：Given 1,000 个匹配器，When 解析，Then 保持线性时间

#### 4. 范围界定

**包含 (In Scope)**
- 四种匹配运算符
- `__name__` 合成
- 重复与空匹配器校验

**不包含 (Out of Scope)**
- 正则编译与锚定（TSDB-30）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`src/matcher_adapter.rs`（现有规则的来源）
- **前置依赖**：需先完成 #TSDB-17

### 8. TSDB-21 · 表达式优先级与结合性

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP2 | Highest | 5 | S2 | #TSDB-20 | ✅ 已完成（`93bf865`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：按 Prometheus 的优先级表构建一元/二元/比较/集合表达式的语法树
- **以便于**：`-1^2`、`a or b and c` 这类表达式不会因优先级错误而算错

#### 2. 背景说明

优先级错误不会报错，只会算错——这是最贵的一类 bug。语料里 `operators.test` 有 214 个用例专门盯这件事。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given `1+2*3`，When 解析，Then 树形为 `1+(2*3)`
- [x] **正常流程**：Given `-1^2`，When 解析，Then 一元负号作用于 `1^2`
- [x] **边界条件**：Given `a or b and c`，When 解析，Then `and` 结合更紧
- [x] **边界条件**：Given `2^3^2`，When 解析，Then 右结合
- [x] **异常与权限**：Given 缺少右操作数 `1+`，When 解析，Then 报错并指向末尾
- [x] **非功能要求**：Given 深度 100 的嵌套，When 解析，Then 不栈溢出（显式深度上限）

#### 4. 范围界定

**包含 (In Scope)**
- 优先级表
- 结合性
- 一元运算符
- 括号

**不包含 (Out of Scope)**
- 类型检查（TSDB-27）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：上游 `promql/parser/parse.go` 的 precedence 表
- **前置依赖**：需先完成 #TSDB-20

### 9. TSDB-22 · 聚合、函数调用、子查询、@/offset 语法

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP2 | Highest | 5 | S2 | #TSDB-21 | ✅ 已完成（`12a89af`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：解析 `sum by (x)`、`topk(5,v)`、`x[5m:1m]`、`@ 100`、`offset 5m` 及其组合
- **以便于**：语料里 308 个二元/子查询相关用例至少能进入分析阶段

#### 2. 背景说明

旧解析器在 `eval instant at ...` 与表达式同行、`@` 与 `offset` 顺序、subquery 步长这些写法上大量失败，是 930 个解析缺口的主要来源之一。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given `sum by (job) (rate(x[5m]))`，When 解析，Then 聚合节点带分组
- [x] **正常流程**：Given `x[5m:1m] @ 100 offset 5m`，When 解析，Then `@` 与 `offset` 都记录且顺序无关
- [x] **边界条件**：Given `sum(x) by (job)`（后置分组），When 解析，Then 得到同一棵树
- [x] **边界条件**：Given 无名聚合参数 `topk(v, 5)`，When 解析，Then 报错
- [x] **异常与权限**：Given 未知函数名，When 解析，Then 报 parse 错误而非 panic（旧实现会 panic）
- [x] **非功能要求**：Given 零参函数 `time()`，When 解析，Then 正常返回调用节点

#### 4. 范围界定

**包含 (In Scope)**
- 聚合两种分组位
- 函数调用
- subquery
- `@`/`offset`

**不包含 (Out of Scope)**
- 子查询执行（TSDB-59 之后）
- 实验语法 flag（TSDB-65）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/compatibility.md` §5.3
- **前置依赖**：需先完成 #TSDB-21

### 10. TSDB-24 · 上游 parser 测试集对照 harness

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Task | EP2 | Highest | 5 | S1 | #TSDB-22 | ✅ 已完成（`2a8563a`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：把 Prometheus 的语法测试转成本地 fixture 并逐条比对
- **以便于**：语法覆盖率有外部基准，而不是只靠自家用例自我确认

#### 2. 背景说明

自研 parser 最大的风险是‘自认为对了’。上游 `promql/parser` 有现成的正反用例，转成 JSON 后可逐条比对并分类为‘我们宽松/我们拒绝’。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given 上游测试集，When 运行对照，Then 输出通过/不一致清单
- [x] **正常流程**：Given 不一致条目，When 归类，Then 标注是哪一侧更严格
- [x] **边界条件**：Given 上游新增用例，When 同步，Then fixture 记录 commit 与文件哈希
- [x] **异常与权限**：Given fixture 损坏，When 加载，Then 报错并指出条目
- [x] **非功能要求**：Given 全量对照，When 运行，Then <5s 且不联网

#### 4. 范围界定

**包含 (In Scope)**
- fixture 格式
- 对照脚本
- 不一致分类

**不包含 (Out of Scope)**
- 引擎层一致性（TSDB-67 起）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/parser-decision.md` §6
- **前置依赖**：需先完成 #TSDB-22

### 11. TSDB-25 · 语料 763 条表达式解析门禁

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Task | EP2 | Highest | 2 | S2 | #TSDB-24 | ✅ 已完成（`2d9755a`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：把当前解析失败的 763 条去重表达式作为 CI 门禁，要求 ≥99% 通过
- **以便于**：解析覆盖率的提升是可验证的，而不是凭感觉

#### 2. 背景说明

`target/parser-failures.txt` 由 conformance 示例自动导出，是现成的回归集；它对应 930 个语料用例，是当前最大的单点缺口。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given 763 条表达式，When 跑门禁，Then 成功率 ≥99% 才允许合并
- [x] **边界条件**：Given 新增失败表达式，When 门禁运行，Then 打印其位置与预期语法
- [x] **异常与权限**：Given 门禁文件缺失，When 运行，Then 明确报错而不是静默通过
- [x] **非功能要求**：Given 门禁运行，When CI 执行
- [x] **非功能要求**：Then 耗时 <10s

#### 4. 范围界定

**包含 (In Scope)**
- 门禁脚本
- 失败清单
- 阈值配置

**不包含 (Out of Scope)**
- 修复全部失败（按 TSDB-22 等逐步推进）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/parser-decision.md` §6 第 2 步
- **前置依赖**：需先完成 #TSDB-24

### 12. TSDB-27 · 类型系统与样本种类

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP3 | Highest | 5 | S2 | #TSDB-22 | ✅ 已完成（`6747ec7`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：定义 Scalar/Vector/Matrix/String 与三种样本种类，并能从 AST 推导类型
- **以便于**：类型错误在分析期报出，而不是运行到一半才发现

#### 2. 背景说明

旧实现把类型塞在 `Value` 里，边算边判；同一个函数在不同调用点重复检查类型，错误消息也不一致。调研报告 D2 要求语义决策集中一次。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given `sum(x)`，When 推导类型，Then vector
- [x] **正常流程**：Given `x[5m]`，When 推导，Then matrix
- [x] **边界条件**：Given `scalar(x)`，When 推导，Then scalar；而 `scalar(x[5m:1m])` 是**类型错误**（matrix 不是 instant vector）
- [x] **边界条件**：Given 直方图样本，When 取种类，Then int/float histogram
- [x] **异常与权限**：Given 未知节点，When 推导，Then 返回 Semantic 错误而不是 panic
- [x] **非功能要求**：Given 10k 节点树，When 推导，Then <1ms

#### 4. 范围界定

**包含 (In Scope)**
- 类型枚举
- 样本种类
- 推导规则

**不包含 (Out of Scope)**
- 类型检查的错误消息润色

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/research-promql-engine.md` §5.1
- **前置依赖**：需先完成 #TSDB-22

### 13. TSDB-28 · 函数签名表（91 项）

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP3 | Highest | 8 | S3 | #TSDB-27 | ✅ 已完成（`1b826b3`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：为全部 91 个函数建立单一声明式签名表，标注是否丢 __name__、直方图约束与实验性
- **以便于**：两个后端共用同一份语义定义，不可能各自理解函数

#### 2. 背景说明

目前已实现 53/91 个函数，但丢名规则是靠逐个函数手写实现的；语料用 73 个用例纠正过一次（`clamp` 等应当丢名）。签名表把这类规则变成数据。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given 任一函数，When 查签名，Then 得到参数与返回类型
- [x] **正常流程**：Given `rate`，When 查丢名标记，Then 为 true
- [x] **边界条件**：Given 实验性函数，When 查签名，Then 标记为需 flag
- [x] **边界条件**：Given 直方图入参，When 查约束，Then 标明是否支持
- [x] **异常与权限**：Given 签名表缺项，When 编译，Then 失败（表长断言 91）
- [x] **非功能要求**：Given 查表，When 运行，Then 二分查找 ≤7 次比较且无分配（91 项）

#### 4. 范围界定

**包含 (In Scope)**
- 91 条签名
- 丢名标记
- 实验性标记

**不包含 (Out of Scope)**
- 函数实现（EP5/EP8）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：上游 `promql/parser/functions.go`（2026-12-05 取得）
- **前置依赖**：需先完成 #TSDB-27

### 14. TSDB-29 · 选择器物理时间区间

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP3 | Highest | 8 | S3 | #TSDB-27 | ✅ 已完成（`1ff2822`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：一次性算出一个 selector 需要读取的 `[mint, maxt)`，含 grid/offset/@/subquery
- **以便于**：时间语义只在一处表达，后端不再各算一遍

#### 2. 背景说明

今天窗口规则分散在 `hints.rs`、`eval/mod.rs`、`query.rs`、`conformance.rs` 四处；语料里 `up` 在 14m/15m 的边界对照就是被这种分散咬过一次。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given instant 查询 `at 14m` 与 lookback 5m，When 计算区间，Then 左端为开区间
- [x] **正常流程**：Given range 查询 11 步，When 计算，Then 只读一段连续区间
- [x] **边界条件**：Given `offset 5m`，When 计算，Then 参考时刻整体后移
- [x] **边界条件**：Given `@ 100`，When 计算，Then 参考时刻固定
- [x] **异常与权限**：Given `@` 超出可表示范围，When 计算，Then Semantic 错误
- [x] **非功能要求**：Given 20k selector，When 计算，Then <1ms

#### 4. 范围界定

**包含 (In Scope)**
- 窗口/ lookback / offset / @ / subquery
- 边界表测试

**不包含 (Out of Scope)**
- 实际读块（source 层）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/compatibility.md` §5.3；上游 `getTimeRangesForSelector`
- **前置依赖**：需先完成 #TSDB-27

### 15. TSDB-30 · 标签规则集中化

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP3 | Highest | 5 | S3 | #TSDB-27 | ✅ 已完成（`1cdd60c`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：把丢名集合、重复 label set、absent 标签来源、label_replace 目标名校验集中实现
- **以便于**：规则只写一次，两后端与测试引用同一份定义

#### 2. 背景说明

`docs/compatibility.md` §5.2 记录的 6 条规则里有 2 条曾让语料出现 73 例失败；它们现在散落在各函数实现中，改一处容易漏另一处。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given `rate(x[5m])`，When 取结果标签，Then 不含 `__name__`
- [x] **正常流程**：Given `last_over_time`，When 取标签，Then 保留名字
- [x] **边界条件**：Given `__type__`/`__unit__`，When 丢名，Then 一并丢弃
- [x] **边界条件**：Given 序列化重复标签，When 校验，Then Semantic 错误
- [x] **异常与权限**：Given `label_replace` 目标名为 `\xff`，When 校验，Then 拒绝
- [x] **非功能要求**：Given 1k 序列，When 应用规则，Then 开销 <5% 查询时间

#### 4. 范围界定

**包含 (In Scope)**
- 规则表
- 应用点
- §5.2 六条规则的测试

**不包含 (Out of Scope)**
- MetricQL 的 `keep_metric_names` 扩展

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/compatibility.md` §5.2
- **前置依赖**：需先完成 #TSDB-27

### 16. TSDB-31 · 聚合与分组校验

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP3 | Highest | 5 | S4 | #TSDB-30 | ✅ 已完成（`6df0f32`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：在分析期校验 by/without 的标签合法性、topk/quantile 参数与分组基数上限
- **以便于**：明显错误的聚合不会进入执行阶段浪费内存

#### 2. 背景说明

语料里有 `topk(NaN,...)` 这类必须失败的用例；旧实现在执行期才 cast，行为不一致。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given `sum by (job) (x)`，When 校验，Then 通过
- [x] **正常流程**：Given `topk(5, x)`，When 校验，Then 参数为标量
- [x] **边界条件**：Given `topk(NaN, x)`，When 校验，Then Semantic 错误（上游消息 `Parameter value is NaN`）
- [x] **边界条件**：Given `quantile(1.5, x)`，When 校验，Then **通过** —— 上游返回 +Inf 并告警，不是错误
- [x] **异常与权限**：Given 分组标签不存在，When 校验，Then 通过（允许空分组）但记录提示
- [x] **非功能要求**：Given 100 个分组，When 校验，Then <1ms

#### 4. 范围界定

**包含 (In Scope)**
- 参数类型与范围
- 分组合法性
- 基数上限配置

**不包含 (Out of Scope)**
- 运行时基数控制（TSDB-75）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`src/eval/aggregate.rs` 现有校验
- **前置依赖**：需先完成 #TSDB-30

### 17. TSDB-32 · 二元算子语义

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP3 | Highest | 5 | S4 | #TSDB-30 | ✅ 已完成（`22c67d4`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：定义 cardinality 匹配、on/ignoring、group_left/right 与 bool 修饰的语义
- **以便于**：语料里 308 个二元相关用例有明确实现依据，而不是边写边猜

#### 2. 背景说明

二元与集合算子在当前实现里完全缺失（语料统计：binary operators 308 例）。这是‘能不能用’的分水岭：没有它，`a / b` 都跑不了。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given `a / on(job) b`，When 分析，Then 记录匹配标签
- [x] **正常流程**：Given `a > bool 0`，When 分析，Then 结果为 0/1
- [x] **边界条件**：Given 一对多匹配且未加 `group_left`，When 分析，Then Semantic 错误
- [x] **边界条件**：Given 空向量参与集合运算，When 分析，Then 合法
- [x] **异常与权限**：Given 两侧类型不兼容（vector 与 string），When 分析，Then Semantic 错误
- [x] **非功能要求**：Given 10k×10k 序列匹配，When 分析，Then 仅做规则校验，不建索引

#### 4. 范围界定

**包含 (In Scope)**
- 匹配规则
- 分组修饰
- bool 修饰
- 结果标签规则

**不包含 (Out of Scope)**
- 实际 join 实现（TSDB-47）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：上游 `promql/engine.go` 的 `VectorMatching`
- **前置依赖**：需先完成 #TSDB-30

### 18. TSDB-33 · 语义 golden 测试集

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Task | EP3 | Highest | 5 | S4 | #TSDB-29, #TSDB-30 | ✅ 已完成（`35b84ae`） |

#### 1. 用户故事

- **作为**：测试工程师
- **我希望**：把 §5.2/§5.3/§5.4 的每条语义规则写成表驱动测试并输出可读快照
- **以便于**：规则变更会被测试抓住，而不是靠人记住

#### 2. 背景说明

这些规则已经用血的代价确认过一次（丢名 73 例、窗口边界 2 例、NaN 排序 2 例），必须固化，否则重写期间会再犯一次。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given 每条规则，When 跑测试，Then 至少一个正例与一个反例
- [x] **边界条件**：Given 新增规则，When 提交，Then 未补用例则测试失败
- [x] **异常与权限**：Given 快照与实现不符，When 运行，Then 差异以可读形式输出
- [x] **非功能要求**：Given 全量 golden，When 运行，Then <2s

#### 4. 范围界定

**包含 (In Scope)**
- 规则表驱动
- 快照
- 覆盖率检查

**不包含 (Out of Scope)**
- 性能快照（EP10）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/compatibility.md` §5.2–5.4
- **前置依赖**：需先完成 #TSDB-29, #TSDB-30

### 19. TSDB-34 · LogicalPlan IR 定义

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP4 | Highest | 8 | S4 | #TSDB-29 | ✅ 已完成（`27665f6`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：定义不含 Arrow/DataFusion 的逻辑 IR，其中窗口与查找是一等算子
- **以便于**：两个后端消费同一份描述，‘rate 是什么’只决定一次

#### 2. 背景说明

`prometheus-community/promql-rs` 把 PromQL 直接编成 DataFusion 计划，结果 `topk`/`quantile`/`count_values`/`scalar` 至今缺失——语义没有落脚点的代价。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given `rate(x[5m])`，When 建计划，Then 含 Scan + RangeWindow + Extrapolate 三节点
- [x] **边界条件**：Given `sum by (job)`，When 建计划，Then 分组信息在节点上而非标签里
- [x] **边界条件**：Given 空计划，When 渲染，Then 明确标记未构建
- [x] **异常与权限**：Given 未知算子，When 构造，Then 编译期穷尽检查报错
- [x] **非功能要求**：Given 1k 节点的计划，When 克隆，Then 不复制列数据（仅结构）

#### 4. 范围界定

**包含 (In Scope)**
- 节点集
- schema 描述
- 渲染接口

**不包含 (Out of Scope)**
- 优化规则（TSDB-36..38）
- 物理算子

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/research-promql-engine.md` §2.3
- **前置依赖**：需先完成 #TSDB-29

### 20. TSDB-35 · AST → LogicalPlan 构建器

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP4 | Highest | 8 | S5 | #TSDB-34 | ✅ 已完成（`97ac366`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：把分析后的表达式降为逻辑计划，并保持时间语义显式
- **以便于**：每种 PromQL 构造都有唯一的计划形态，后端不必再解析 AST

#### 2. 背景说明

这是编译器的中枢：它之前是语法与语义，之后是两个后端。它出错会同时污染两条路径。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given 语料任一可解析查询，When 建计划，Then 要么产出计划要么给出明确拒绝
- [x] **边界条件**：Given 深层嵌套聚合，When 建计划，Then 节点数线性于 AST 规模
- [x] **异常与权限**：Given 未支持构造，When 建计划，Then 返回 Unsupported 并指明构造名
- [x] **非功能要求**：Given 1k 查询批量构建，When 运行，Then <10ms/条

#### 4. 范围界定

**包含 (In Scope)**
- 全部已支持构造的降级规则
- 拒绝清单

**不包含 (Out of Scope)**
- 优化
- 执行

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/research-promql-engine.md` §2.3
- **前置依赖**：需先完成 #TSDB-34

### 21. TSDB-40 · 批格式与流协议

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP5 | Highest | 5 | S5 | #TSDB-34 | ✅ 已完成（`69f770c`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：定义 RecordBatch 的列约定与流式出口的错误语义
- **以便于**：两个后端产出可直接比较的批次，调用方只需消费一个 Stream

#### 2. 背景说明

现有 `sample_adapter.rs` 已定义过一套 schema（633 行），但它是适配器专用；引入直方图后必须重新设计值列（TSDB-56），否则会再次锁死类型。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given 一个 Scan，When 拉取，Then 得到符合约定的批次并带 schema
- [x] **边界条件**：Given 空结果，When 拉取，Then 立即结束而不是返回空批
- [x] **异常与权限**：Given 流中途失败，When 消费，Then 错误携带算子上下文并终止流
- [x] **非功能要求**：Given 批大小 8192 行，When 传输，Then 零拷贝（Arc 共享）

#### 4. 范围界定

**包含 (In Scope)**
- 列约定
- 错误语义
- 批大小配置

**不包含 (Out of Scope)**
- 值模型细节（TSDB-56/57）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/research-promql-engine.md` §4 D3/D4；`src/schema.rs`
- **前置依赖**：需先完成 #TSDB-34

### 22. TSDB-41 · Scan 算子与分区

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP5 | Highest | 8 | S6 | #TSDB-40 | ✅ 已完成（`2f01471`） |

#### 1. 用户故事

- **作为**：平台/存储开发者
- **我希望**：把 SeriesSource 的序列按哈希分区并转为批流，保证同一序列不跨分区
- **以便于**：并行执行不破坏序列完整性，结果与单线程一致

#### 2. 背景说明

现有实现已有 partition 方案与实测（8 分区墙钟 2.4×，因为元数据重走）；新运行时必须把分区代价算清楚，否则并行是个陷阱。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given 20k 序列与 4 分区，When 扫描，Then 每序列只出现在一个分区
- [x] **边界条件**：Given 1 分区，When 扫描，Then 吞吐不低于现有 12.5 万序列/s
- [x] **异常与权限**：Given 分区中途取消，When 消费，Then 返回 Cancelled 而非部分结果
- [x] **非功能要求**：Given 分区数变化，When 跑语料，Then 结果逐值一致

#### 4. 范围界定

**包含 (In Scope)**
- Scan 算子
- 分区策略
- 取消传播

**不包含 (Out of Scope)**
- 索引级并行（blockset 内部）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/performance.md` §4.2
- **前置依赖**：需先完成 #TSDB-40

### 23. TSDB-42 · InstantLookup 算子

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP5 | Highest | 5 | S6 | #TSDB-41 | ✅ 已完成（`90bbbbd`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：实现按 step 取值：lookback 左开右闭、stale 后序列消失
- **以便于**：instant 查询的语义与 Prometheus 完全一致

#### 2. 背景说明

语料 `up` 在 14m/15m 的对照用例专门盯这条边界；旧实现因为少一个样本点（`xN` 语义读错）在 930 个用例上出现过‘无数据’。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given 样本在 10m、查询 at 14m、lookback 5m，When 取值，Then 得到该样本
- [x] **边界条件**：Given at 15m（恰好 5m 前），When 取值，Then 无结果
- [x] **边界条件**：Given stale 标记，When 取值，Then 序列消失
- [x] **异常与权限**：Given lookback 为 0，When 取值，Then Semantic 错误
- [x] **非功能要求**：Given 20k 序列 × 11 step，When 执行，Then 不重复读取同一窗口

#### 4. 范围界定

**包含 (In Scope)**
- 查找算法
- stale 处理
- 边界测试

**不包含 (Out of Scope)**
- 范围窗口（TSDB-43）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/compatibility.md` §5.3
- **前置依赖**：需先完成 #TSDB-41

### 24. TSDB-43 · RangeWindow 算子

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP5 | Highest | 5 | S6 | #TSDB-41 | ✅ 已完成（`3a0ad9a`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：实现 `(t-range, t]` 切片、跨 chunk 连续与窗口内 stale 丢弃
- **以便于**：`rate(x[5m])` 的窗口与 Prometheus 逐点一致

#### 2. 背景说明

窗口左开右闭是已确认的语义；跨块场景在现有测试里覆盖不足，而生产数据必然跨块。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given 窗口 `[5m]`，When 取值，Then 恰好 5 个点（不含左端）
- [x] **边界条件**：Given 序列跨 chunk，When 取窗口，Then 与单块结果一致
- [x] **边界条件**：Given 窗口内含 stale，When 取值，Then 标记被丢弃但间隔保留
- [x] **异常与权限**：Given 窗口为负值，When 构造，Then Semantic 错误
- [x] **非功能要求**：Given 60 个点/窗口，When 取窗口，Then 单次分配

#### 4. 范围界定

**包含 (In Scope)**
- 切片算法
- 跨块合并
- stale

**不包含 (Out of Scope)**
- 子查询窗口（TSDB-59 之后）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/compatibility.md` §5.3
- **前置依赖**：需先完成 #TSDB-41

### 25. TSDB-44 · 外推内核（rate/increase/delta 共用）

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP5 | Highest | 8 | S6 | #TSDB-43 | ✅ 已完成（`0c1fb5f`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：把 1.1× 阈值、零值夹取与 reset 修正实现为纯函数内核
- **以便于**：两个后端调用同一份外推逻辑，不会出现一边对一边错

#### 2. 背景说明

现有 21 条 rate 用例与语料的 100+ 外推用例已把这套规则钉住；内核化是把它从‘实现细节’变成‘可复用资产’。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given 窗口覆盖两端，When 外推，Then 因子为 1
- [x] **边界条件**：Given 起点距窗口左端 >1.1 个间隔，When 外推，Then 只补半个间隔
- [x] **边界条件**：Given 计数器中途归零，When 外推，Then 加回归零前值
- [x] **异常与权限**：Given 窗口内不足 2 点，When 外推，Then 无结果而非 0
- [x] **非功能要求**：Given 纯函数，When 单测，Then 无 I/O 依赖

#### 4. 范围界定

**包含 (In Scope)**
- 三个函数共用内核
- 直方图分支的接口预留

**不包含 (Out of Scope)**
- 直方图桶相减（TSDB-59）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/compatibility.md` §5.4
- **前置依赖**：需先完成 #TSDB-43

### 26. TSDB-45a · 函数内核迁移（现有 53 项）

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP5 | Highest | 8 | S7 | #TSDB-44 | ✅ 已完成（`38c1f9d`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：把已实现的 53 个函数迁到新运行时，签名驱动、两后端共用
- **以便于**：现有 433 个语料通过用例在重构后仍全部通过

#### 2. 背景说明

当前 53 个函数的实现散在 `eval/functions/`，直接依赖旧 `Value`；迁移必须保持行为不变，否则等于用重构换回归。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given 每个已实现函数，When 调用，Then 结果与旧实现一致
- [x] **边界条件**：Given 直方图入参，When 调用只支持浮点的函数，Then 按规则跳过或拒绝
- [x] **异常与权限**：Given 参数类型错，When 调用，Then Semantic 错误
- [x] **非功能要求**：Given 语料，When 跑，Then 通过数 ≥433 且 0 回归

#### 4. 范围界定

**包含 (In Scope)**
- 53 项迁移
- 签名驱动调用
- 行为对照

**不包含 (Out of Scope)**
- 新增 38 项（TSDB-45b）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/compatibility.md` §2
- **前置依赖**：需先完成 #TSDB-44

### 27. TSDB-46 · 聚合内核

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP5 | Highest | 8 | S7 | #TSDB-42 | ✅ 已完成（`b79a492`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：实现 hash 分组与 topk/bottomk/quantile/count_values，含 Kahan 与 NaN 规则
- **以便于**：聚合类语料（含极端浮点用例）全部通过

#### 2. 背景说明

已经吃过两次亏：`sum` 不补偿会算错 2+8+1e100-1e100，`avg` 先加后除会在 1e308 溢出；`quantile` 的 NaN 排序位置反一次就全反。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given `sum by (job)`，When 聚合，Then 结果按分组输出
- [x] **边界条件**：Given `topk(NaN, x)`，When 聚合，Then Semantic 错误
- [x] **边界条件**：Given 直方图样本，When topk，Then 忽略而非报错
- [x] **异常与权限**：Given 分组基数超限，When 聚合，Then Resource 错误
- [x] **非功能要求**：Given 20k 序列 2 组，When 聚合，Then 与不聚合耗时差 <15%

#### 4. 范围界定

**包含 (In Scope)**
- 分组
- k 选择
- quantile/count_values
- 数值稳定性

**不包含 (Out of Scope)**
- spill（TSDB-76）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/compatibility.md` §5.4
- **前置依赖**：需先完成 #TSDB-42

### 28. TSDB-47 · 二元与集合算子内核

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP5 | Highest | 8 | S7 | #TSDB-46 | ✅ 已完成（`0c10043`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：实现算术/比较/and-or-unless、on/ignoring、group 修饰与 bool
- **以便于**：`a / b`、`a > 0`、`a unless b` 这类最常用的查询不再被拒绝

#### 2. 背景说明

二元算子是当前 308 个语料用例的整块缺口，也是‘能不能当查询引擎用’的分界线。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given `a / on(job) b`，When 执行，Then 按 job 对齐并相除
- [x] **边界条件**：Given 一侧为空，When 执行，Then 结果为空而不是报错
- [x] **边界条件**：Given `a > bool 0`，When 执行，Then 值为 0/1 且标签保留
- [x] **异常与权限**：Given 未加 `group_left` 的一对多，When 执行，Then Semantic 错误
- [x] **非功能要求**：Given 10k×10k 匹配，When 执行，Then 哈希构建一次、探测线性

#### 4. 范围界定

**包含 (In Scope)**
- 四类算子
- 匹配与修饰
- 结果标签规则

**不包含 (Out of Scope)**
- 直方图二元运算

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/research-promql-engine.md` §5.1
- **前置依赖**：需先完成 #TSDB-46

### 29. TSDB-49 · 结果组装三形态

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP5 | Highest | 3 | S7 | #TSDB-46 | ✅ 已完成（`4817cf8`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：统一组装 instant vector / range matrix / scalar 三种结果并支持序列化
- **以便于**：调用方拿到的一致是 Prometheus 的三种形态，而不是内部结构

#### 2. 背景说明

语料比较层需要区分‘gap’与‘空结果’，现有 `Expected` 已表达这点；新运行时必须产出同样的语义粒度。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given instant 查询，When 组装，Then 每个 step 一行
- [x] **边界条件**：Given 全空窗口，When 组装，Then 结果为空而非全 gap
- [x] **异常与权限**：Given 形态不匹配，When 序列化，Then Semantic 错误
- [x] **非功能要求**：Given 100k 行结果，When 序列化，Then 单次分配

#### 4. 范围界定

**包含 (In Scope)**
- 三种形态
- gap 语义
- JSON/表格序列化

**不包含 (Out of Scope)**
- Arrow IPC 导出（可选）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`src/value.rs`
- **前置依赖**：需先完成 #TSDB-46

### 30. TSDB-56 · Arrow 值模型 A/B/C 实测（时间盒 3 天）

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Spike | EP7 | Highest | 5 | S0 | — | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：在同一基准上比较三列判别式、Arrow Union、嵌套 List 三种值表示
- **以便于**：直方图与浮点能共存，且不会因为一次选型锁死后续所有算子

#### 2. 背景说明

上游项目因接缝只有 `Float64`，直方图通过率停在 2/876；这是本项目最重要的一次选型，必须用 20k 序列的实测数据定，而不是偏好。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 三种方案，When 跑 20k 序列 × 5 步聚合，Then 各出一组耗时与内存
- [ ] **边界条件**：Given 混合样本（浮点+直方图），When 过滤，Then 记录各方案的谓词代价
- [ ] **异常与权限**：Given 方案在 DF 中不受支持，When 尝试，Then 记录并排除
- [ ] **非功能要求**：Given 结论，When 落笔，Then 写入 ADR 并给出放弃理由

#### 4. 范围界定

**包含 (In Scope)**
- 三方案原型
- 基准
- ADR

**不包含 (Out of Scope)**
- 正式实现（TSDB-57）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/research-promql-engine.md` §4 D3
- **前置依赖**：无

### 31. TSDB-57 · 值模型落地

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP7 | Highest | 8 | backlog | #TSDB-56, #TSDB-40 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：按 ADR 实现值列编码与解码，覆盖 NaN/±Inf/stale 位级保真
- **以便于**：直方图与特殊浮点不再被悄悄规范化

#### 2. 背景说明

已有教训：stale 的位模式 `0x7ff0...0002` 一旦被当普通 NaN，序列消失时机会错；直方图计数一旦走 f64，2^60 会丢精度（已用往返测试验证过）。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 浮点样本，When 往返，Then 位模式不变
- [ ] **边界条件**：Given stale 样本，When 往返，Then 仍是 stale
- [ ] **边界条件**：Given 2^60 计数直方图，When 往返，Then 精确
- [ ] **异常与权限**：Given 不支持的样本种类，When 编码，Then 明确报错
- [ ] **非功能要求**：Given 批次编码，When 20k×60，Then 编码开销 <10% 总耗时

#### 4. 范围界定

**包含 (In Scope)**
- 编码/解码
- 三位保真测试

**不包含 (Out of Scope)**
- Float histogram 编码器（TSDB-58 附带）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/research-promql-engine.md` §4 D3；`tests/histogram_writer.rs`
- **前置依赖**：需先完成 #TSDB-56, #TSDB-40

### 32. TSDB-60 · 直方图结果比较层

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP7 | Highest | 5 | backlog | #TSDB-57 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：测试工程师
- **我希望**：让语料 harness 支持期望值为 `{{...}}` 的比对
- **以便于**：直方图用例从‘跳过’变成真的通过或失败

#### 2. 背景说明

当前比较层只认浮点，导致 514 个用例里有相当一部分即使数据正确也只能跳过；不解决它，直方图实现无法被验证。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 期望值为直方图，When 比较，Then 逐桶比对并在差异处报桶号
- [ ] **边界条件**：Given 浮点与直方图混在同一结果，When 比较，Then 分别比对
- [ ] **异常与权限**：Given 期望值解析失败，When 比较，Then 报该行位置
- [ ] **非功能要求**：Given 全量语料，When 跑，Then 跳过数下降且无新增误判

#### 4. 范围界定

**包含 (In Scope)**
- 比较实现
- 差异定位

**不包含 (Out of Scope)**
- 直方图运算本身

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`src/conformance.rs` 的 `compare`
- **前置依赖**：需先完成 #TSDB-57

### 33. TSDB-61 · stale/NaN/Inf 位级保证测试

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Task | EP7 | Highest | 3 | backlog | #TSDB-57 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：测试工程师
- **我希望**：跨解析、计划、执行、序列化四层验证特殊浮点不被规范化
- **以便于**：一次‘stale 被当 NaN’的回归会被立刻抓住

#### 2. 背景说明

这类错误不会报错，只会让序列在错误的时刻消失或出现；而且它跨四层，任何一层用 `f64::to_string` 中转都会破坏位模式。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given stale 样本，When 走完四层，Then 位模式不变
- [ ] **边界条件**：Given -0.0 与 0.0，When 往返，Then 符号保留
- [ ] **异常与权限**：Given 某层丢失位模式，When 测试，Then 指出是哪一层
- [ ] **非功能要求**：Given 测试，When 运行，Then <1s

#### 4. 范围界定

**包含 (In Scope)**
- 四层断言
- 失败定位

**不包含 (Out of Scope)**
- 跨语言序列化

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`src/value.rs`；`tests/histogram_writer.rs`
- **前置依赖**：需先完成 #TSDB-57

### 34. TSDB-67 · conformance 拆为独立 crate

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Task | EP9 | Highest | 5 | S3 | #TSDB-12 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：测试工程师
- **我希望**：把 `.test` 解释器（phase 模型）与报告生成拆开，两者都能被独立使用
- **以便于**：别的项目也能用我们的语料解释器，而我们能独立测试报告逻辑

#### 2. 背景说明

`src/conformance.rs` 已有 2,092 行，混合了解析、执行与报告三种职责；它是最有价值的工具资产，应该独立存活。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 拆出的解释器，When 作为依赖引入，Then 可解析并执行 `.test`
- [ ] **边界条件**：Given 空语料目录，When 运行，Then 明确报错
- [ ] **异常与权限**：Given 报告 schema 变更，When 读取旧 JSON，Then 给出迁移提示
- [ ] **非功能要求**：Given 拆分后，When 编译主 crate，Then 不增加依赖

#### 4. 范围界定

**包含 (In Scope)**
- crate 边界
- 报告 schema 版本
- 迁移

**不包含 (Out of Scope)**
- 报告 UI

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`src/conformance.rs`
- **前置依赖**：需先完成 #TSDB-12

### 35. TSDB-68 · 报告分类升级

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Task | EP9 | Highest | 3 | backlog | #TSDB-67 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：测试工程师
- **我希望**：报告按 parse/semantic/plan/execution/resource 五级归类，替代字符串前缀
- **以便于**：缺口类型可被机器聚合，投入顺序有依据

#### 2. 背景说明

TSDB-14 已给出类别枚举与按类别聚合，报告需要把这套分类贯穿到每个用例与汇总表。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 语料运行，When 生成报告，Then 每类有计数与代表用例
- [ ] **边界条件**：Given 用例无类别（值不一致），When 聚合，Then 归入 mismatch
- [ ] **异常与权限**：Given 未知类别，When 序列化，Then 失败而不是写出非法值
- [ ] **非功能要求**：Given 报告生成，When 运行，Then <1s 额外开销

#### 4. 范围界定

**包含 (In Scope)**
- 类别聚合
- markdown/JSON 输出

**不包含 (Out of Scope)**
- 历史报告对比工具

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/baseline.md` §1.4
- **前置依赖**：需先完成 #TSDB-67

### 36. TSDB-70 · 语料版本与 provenance

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Task | EP9 | Highest | 2 | S2 | #TSDB-67 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：测试工程师
- **我希望**：记录语料 commit、文件哈希与生成时间，写进报告
- **以便于**：报告数字可与具体语料版本对应，不会被‘上游变了’悄悄影响

#### 2. 背景说明

语料不入库（Apache-2.0 第三方数据），所以版本必须记录在报告里；否则两次运行的差异无法归因。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 语料未变，When 两次运行，Then 报告除时间戳外完全一致
- [ ] **边界条件**：Given 语料变更，When 运行，Then 报告显式标注版本差异
- [ ] **异常与权限**：Given 无法读取 commit，When 运行，Then 标注 unknown 而不是伪造
- [ ] **非功能要求**：Given 记录，When 运行，Then 零额外网络调用

#### 4. 范围界定

**包含 (In Scope)**
- provenance 字段
- 哈希计算

**不包含 (Out of Scope)**
- 语料自动下载

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/compatibility.md` §5.4
- **前置依赖**：需先完成 #TSDB-67

### 37. TSDB-16 · 单 crate 模块 vs 多 crate 工作区（时间盒 2 天）

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Spike | EP1 | High | 2 | S0 | — | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：用两天时间对比两种组织方式的编译时长、依赖隔离与发布成本
- **以便于**：在接口冻结前决定是否拆工作区，避免后期大搬迁

#### 2. 背景说明

调研报告建议先单 crate、接口稳定后再拆。但 DataFusion 后端与 conformance 工具可能需要独立发布，这一判断需要数据而不是偏好。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 同一份代码的两种组织，When 全量编译，Then 给出 clean build 与增量编译时长对比
- [ ] **正常流程**：Given 关闭 DataFusion，When 编译最小 crate，Then 记录依赖树规模差
- [ ] **边界条件**：Given 工作区方案，When 修改 syntax，Then 记录需要重编译的 crate 数
- [ ] **异常与权限**：Given 拆分导致循环依赖，When 尝试，Then 记录该环并给出规避方案
- [ ] **非功能要求**：Given 结论，When 落笔，Then 附数据表与明确的推荐

#### 4. 范围界定

**包含 (In Scope)**
- 两种方案的实验分支
- 编译/发布/依赖三项对比

**不包含 (Out of Scope)**
- 实际执行拆分（结论为‘拆’时另开事项）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/research-promql-engine.md` §2.1
- **前置依赖**：无

### 38. TSDB-23 · 位置区间与多错误恢复

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP2 | High | 3 | S2 | #TSDB-22 | ✅ 已完成（`affa0e1`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：每个节点带字节区间，且一次解析能报出多个错误
- **以便于**：用户改一次查询能同时看到多处问题，而不是逐个试错

#### 2. 背景说明

旧解析器只返回首条错误，且位置依赖 pest 的内部表示，无法稳定映射到字节偏移。语料 harness 需要用位置来归类失败。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given `sum(x` 与 `1+` 两个错误，When 解析，Then 返回两条带位置的错误
- [x] **正常流程**：Given 合法表达式，When 解析，Then 每个节点区间的并集覆盖全文
- [x] **边界条件**：Given 多字节字符，When 报错，Then 位置按字节而非字符计
- [x] **异常与权限**：Given 错误位置超出文本长度，When 校验，Then 截断到合法范围
- [x] **非功能要求**：Given 100 条错误，When 返回，Then 内存 <100KB

#### 4. 范围界定

**包含 (In Scope)**
- 区间传播
- 错误累积
- 位置渲染

**不包含 (Out of Scope)**
- 错误修复建议

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`src/syntax/mod.rs` 的 `Span`
- **前置依赖**：需先完成 #TSDB-22

### 39. TSDB-36 · 选择器剪枝与投影裁剪

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP4 | High | 5 | S5 | #TSDB-35 | ✅ 已完成（`27665f6`） |

#### 1. 用户故事

- **作为**：平台/存储开发者
- **我希望**：把时间区间下推到 Scan，并只读取结果需要的标签列
- **以便于**：高基数查询不再为无关序列与无关标签付出解码成本

#### 2. 背景说明

实测 20k 序列 instant 查询 47.6ms、扫描吞吐 12.5 万序列/s；对 `{job="api"}` 这类选择器，一半序列可以被剪掉。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given `{job="api"}`，When 优化，Then 计划只读一半序列
- [x] **边界条件**：Given 选择器只用于过滤而不输出，When 优化，Then 该标签列不进入结果
- [x] **异常与权限**：Given 剪枝导致空结果，When 执行，Then 语义与未剪枝一致
- [x] **非功能要求**：Given 20k 序列，When 剪枝生效，Then 序列读取数下降 ≥40% 且总耗时下降

#### 4. 范围界定

**包含 (In Scope)**
- 时间下推
- 标签投影
- 等价性测试

**不包含 (Out of Scope)**
- 索引级 postings 优化（属于 blockset）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/performance.md` §5
- **前置依赖**：需先完成 #TSDB-35

### 40. TSDB-37 · 步长网格折叠与常量折叠

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP4 | High | 5 | S5 | #TSDB-35 | ✅ 已完成（`e96bde0`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：合并重复 step、折叠纯标量表达式、消除未使用列
- **以便于**：`1+2` 不会在 11 个 step 上重复计算，重复网格也不会重复读块

#### 2. 背景说明

语料里 `scalar(foo)`、`quantile(scalar(foo), x)` 这类构造会把标量参数每步重算；现有实现已经踩过一次（需要 `unwrap_parens` 与标量参数求值），说明这类折叠有价值。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given `x + 2*3`，When 优化，Then `2*3` 在计划期求值为 6
- [x] **边界条件**：Given 两侧 grid 相同且相邻，When 合并，Then 只读一次
- [x] **异常与权限**：Given 折叠后类型改变，When 校验，Then 报内部错误（不应发生）
- [x] **非功能要求**：Given 折叠前后，When 差分测试，Then 结果逐值一致

#### 4. 范围界定

**包含 (In Scope)**
- 常量折叠
- 网格合并
- 列裁剪

**不包含 (Out of Scope)**
- CSE（公共子表达式消除）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`src/eval/aggregate.rs` 的标量参数处理
- **前置依赖**：需先完成 #TSDB-35

### 41. TSDB-39 · 计划渲染与快照测试

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Task | EP4 | High | 3 | S5 | #TSDB-35 | ✅ 已完成（`64b43c5`） |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：把逻辑/物理计划渲染成稳定文本并入库为快照
- **以便于**：任何优化器改动都必须显式修改快照并通过评审

#### 2. 背景说明

上游社区项目用 plan-pin 守住计划形状；没有它，优化器会悄悄改变执行方式，而语料值比对可能仍然通过（值对、计划错）。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given 一条查询，When 渲染，Then 输出含节点树与每个 selector 的 `[mint,maxt)`
- [x] **边界条件**：Given 新增节点，When 渲染，Then 快照 diff 显示增删
- [x] **异常与权限**：Given 快照缺失，When 运行，Then 生成并提示提交
- [x] **非功能要求**：Given 渲染，When 重复运行，Then 字节一致

#### 4. 范围界定

**包含 (In Scope)**
- 渲染格式
- 快照库
- 更新开关

**不包含 (Out of Scope)**
- 可视化

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/research-promql-engine.md` §4 D7
- **前置依赖**：需先完成 #TSDB-35

### 42. TSDB-45b · 函数新增（38 项缺失，已实现 21）

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP5 | High | 8 | backlog | #TSDB-45a | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：补齐 91 项签名中尚未实现的 38 个函数
- **以便于**：函数覆盖矩阵达到 91/91，语料不再因‘函数未实现’而跳过

#### 2. 背景说明

差集已算清：日期时间 9 项、`histogram_*` 8 项、`ts_of_*`/首末值 5 项、`info`/`integral`/`mad_over_time`/`min_of`/`max_of`/`sort_by_label*` 等其余项。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 任务清单中的函数，When 调用，Then 与 Prometheus 逐值一致
- [ ] **边界条件**：Given 空向量入参，When 调用，Then 返回空向量
- [ ] **边界条件**：Given NaN 入参，When 调用，Then 按规则传播
- [ ] **异常与权限**：Given 未实现参数组合，When 调用，Then Unsupported 并注明
- [ ] **非功能要求**：Given 单项实现，When 提交，Then 至少一条语料或单测覆盖

#### 4. 范围界定

**包含 (In Scope)**
- 38 项实现与测试

**不包含 (Out of Scope)**
- MetricsQL 扩展函数

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：上游 `promql/parser/functions.go`
- **前置依赖**：需先完成 #TSDB-45a

### 43. TSDB-48 · 并行调度与确定性输出

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP5 | High | 5 | backlog | #TSDB-47 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：SRE / 容量负责人
- **我希望**：按分区并行执行，输出按标签排序且两次运行逐字节一致
- **以便于**：并发不牺牲可复现性，基准与回归才有意义

#### 2. 背景说明

实测 8 线程吞吐 3.8×（相对单线程），但 P95 是 P50 的 4–5 倍；确定性与尾延迟都要在设计里解决，而不是事后调。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 8 线程，When 执行，Then 吞吐 ≥3× 单线程
- [ ] **边界条件**：Given 相同查询两次，When 执行，Then 输出逐字节一致
- [ ] **异常与权限**：Given 线程 panic，When 执行，Then 转为 Execution 错误而非进程退出
- [ ] **非功能要求**：Given 内存预算，When 并行，Then 并行度受预算限制

#### 4. 范围界定

**包含 (In Scope)**
- 线程池
- 排序输出
- panic 隔离

**不包含 (Out of Scope)**
- 跨机分布式执行

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/performance.md` §4.1
- **前置依赖**：需先完成 #TSDB-47

### 44. TSDB-50 · LogicalPlan → ExecutionPlan 骨架

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP6 | High | 8 | backlog | #TSDB-39 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：在 feature 打开时把逻辑 IR 降为 DataFusion 计划，关掉时零依赖
- **以便于**：DataFusion 是可选后端，而不是隐藏的必选项

#### 2. 背景说明

当前 `TsdbScanExec` 直接实现 `ExecutionPlan`，导致‘不用 DataFusion’在代码里无法表达；调研报告 D2 要求后端可替换。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given feature 关闭，When 编译，Then 依赖树无 datafusion
- [ ] **边界条件**：Given feature 打开，When 执行一条 instant 查询，Then 端到端成功
- [ ] **异常与权限**：Given 无法降级的节点，When 降级，Then 明确报错而不是回退到原生
- [ ] **非功能要求**：Given 降级，When 运行，Then 不复制数据批次

#### 4. 范围界定

**包含 (In Scope)**
- 骨架
- feature 门控
- Scan 映射

**不包含 (Out of Scope)**
- 窗口算子映射（TSDB-52）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`datafusion-physical-plan 56` 的 `ExecutionPlan` 契约
- **前置依赖**：需先完成 #TSDB-39

### 45. TSDB-51 · Scan 表提供者

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP6 | High | 5 | backlog | #TSDB-50 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：把分区扫描包装成 DataFusion 可识别的表，并暴露行数统计
- **以便于**：优化器能基于统计做决策，而不是把我们的 Scan 当黑盒

#### 2. 背景说明

上游做法是 `SelectorTable`；我们的分区扫描已经有明确边界，接上后能复用 DF 的谓词下推与投影裁剪。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 一条计划，When 渲染 DF 计划，Then 出现我们的 Scan 节点
- [ ] **边界条件**：Given 统计缺失，When 优化，Then 退化但不报错
- [ ] **异常与权限**：Given schema 不一致，When 绑定，Then 明确报错
- [ ] **非功能要求**：Given 20k 序列，When 扫描，Then 与原生 Scan 吞吐差 <10%

#### 4. 范围界定

**包含 (In Scope)**
- 表提供者
- 统计信息

**不包含 (Out of Scope)**
- 自定义索引结构

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/research-promql-engine.md` §3.5
- **前置依赖**：需先完成 #TSDB-50

### 46. TSDB-52 · 窗口算子的 DF 表达

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP6 | High | 8 | backlog | #TSDB-51 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：把 InstantLookup/RangeWindow 以自定义算子接入，并阻止优化器把它们打散
- **以便于**：DF 路径的窗口语义与原生路径逐值一致

#### 2. 背景说明

通用优化器不知道 `(t-range, t]` 是左开右闭；一旦被改写为普通列表达式，边界就会悄悄出错——这类错误在值比对上往往表现为‘偶尔差一个点’。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given `rate(x[5m])`，When 降级，Then 计划含窗口算子
- [ ] **边界条件**：Given 优化器规则集，When 应用，Then 窗口算子未被替换
- [ ] **异常与权限**：Given 窗口算子无法表达，When 降级，Then 报错并建议用原生后端
- [ ] **非功能要求**：Given 两后端，When 同查询，Then 差异 0 值（1e-6 内）

#### 4. 范围界定

**包含 (In Scope)**
- 算子接入
- 计划守卫
- 一致性用例

**不包含 (Out of Scope)**
- 窗口算子的 DF 内部并行

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/research-promql-engine.md` §3.5
- **前置依赖**：需先完成 #TSDB-51

### 47. TSDB-53 · 聚合与二元算子映射

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP6 | High | 5 | backlog | #TSDB-52 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：把 GroupAggregate/BinaryJoin 映射到 DF 聚合与 join，同时保留标签语义
- **以便于**：DF 的优化能力（下推、重排）能用在我们已定义好的语义之上

#### 2. 背景说明

上游项目在这块缺失 `topk`/`quantile`/`count_values`，说明‘映射不上的就缺着’是真实风险；我们要么映射，要么保留原生实现并在降级时拒绝。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given `sum by (job)`，When 降级，Then 结果为 DF 聚合且标签正确
- [ ] **边界条件**：Given `topk`，When 降级，Then 使用自定义聚合而不是 DF 内置
- [ ] **异常与权限**：Given cardinality 校验失败，When 降级，Then 由我们返回 Semantic 错误
- [ ] **非功能要求**：Given 语料，When 跑 DF 后端，Then 差异 ≤1%

#### 4. 范围界定

**包含 (In Scope)**
- 聚合映射
- join 映射
- 校验归属

**不包含 (Out of Scope)**
- DF 原生 topk 语义

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/parser-decision.md` §3
- **前置依赖**：需先完成 #TSDB-52

### 48. TSDB-55 · 后端一致性 harness

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Task | EP6 | Highest | 5 | backlog | #TSDB-53 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：测试工程师
- **我希望**：同一查询在原生与 DF 两条路径执行并逐值比对
- **以便于**：‘用哪个后端’永远不影响答案，这是可选后端成立的前提

#### 2. 背景说明

两套实现最容易在边界（空窗口、NaN、直方图、重复标签）分叉；人工比对不现实，必须机器化。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 全语料，When 双跑，Then 差异样本落盘并归类
- [ ] **边界条件**：Given 某查询仅原生支持，When 双跑，Then 记为 Expected-unsupported 而非失败
- [ ] **异常与权限**：Given 一侧崩溃，When 双跑，Then 记录崩溃点与查询
- [ ] **非功能要求**：Given 双跑，When CI 执行，Then 耗时 <2× 单跑

#### 4. 范围界定

**包含 (In Scope)**
- 双跑框架
- 差异分类
- CI 集成

**不包含 (Out of Scope)**
- 性能对比（EP10）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/research-promql-engine.md` §4 D2
- **前置依赖**：需先完成 #TSDB-53

### 49. TSDB-58 · 直方图读取与转换

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP7 | High | 5 | backlog | #TSDB-57 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：平台/存储开发者
- **我希望**：把 int/float 直方图从 chunk 转到批，并保持 spans 与桶对齐
- **以便于**：真实 Prometheus 块里的直方图能被正确读出，而不只是自家写入器造的

#### 2. 背景说明

`tests/data/prom-block` 是 Prometheus 真实写出的块（含 int/float 直方图与 stale）；现有 `sample_adapter` 已能读，但新值模型要求重新对齐。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 真实块，When 读取，Then 每个字段与 Prometheus 一致
- [ ] **边界条件**：Given 稀疏桶（含零桶空档），When 读取，Then 位置不偏移
- [ ] **异常与权限**：Given 不支持的 schema（-53 以外未知），When 读取，Then 明确报错
- [ ] **非功能要求**：Given 100k 直方图样本，When 读取，Then 不经过 f64 中转

#### 4. 范围界定

**包含 (In Scope)**
- 两种直方图
- spans 对齐
- 取值范围校验

**不包含 (Out of Scope)**
- 直方图算术（TSDB-59）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`src/sample_adapter.rs`；`tests/histogram.rs`
- **前置依赖**：需先完成 #TSDB-57

### 50. TSDB-59 · 直方图运算内核

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP7 | Highest | 13 | backlog | #TSDB-58, #TSDB-44 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：实现直方图的 rate（桶相减+schema 校验）与 sum/count/avg/stddev/stdvar
- **以便于**：`histograms.test` 与 `native_histograms.test` 的核心用例可跑

#### 2. 背景说明

数据层已就绪（测试写入器能写 `ENC_HISTOGRAM`，往返 12 项通过），但求值层仍整体拒绝直方图，这是 514 个跳过用例的主体。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 直方图计数器，When rate，Then 桶按差值计算且 sum 一致
- [ ] **边界条件**：Given schema 不同，When 相减，Then 明确报错
- [ ] **边界条件**：Given 空桶，When 聚合，Then 保留桶结构
- [ ] **异常与权限**：Given 直方图与浮点混算，When 运算，Then Semantic 错误
- [ ] **非功能要求**：Given 100 桶 × 60 点窗口，When rate，Then 与 Prometheus 逐桶一致

#### 4. 范围界定

**包含 (In Scope)**
- rate
- 五个聚合
- schema 校验

**不包含 (Out of Scope)**
- histogram_quantile（TSDB-63）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/compatibility.md` §5.5
- **前置依赖**：需先完成 #TSDB-58, #TSDB-44

### 51. TSDB-63 · histogram_* 函数族（8 项）

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP8 | Highest | 8 | backlog | #TSDB-59 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：数据分析师
- **我希望**：用 `histogram_quantile()`、`histogram_fraction()`、`histogram_count()` 等做分位数分析
- **以便于**：延迟分位数这类最常见的 SLO 查询能在本引擎跑

#### 2. 背景说明

语料中 `histogram_quantile` 缺 72 例、`histogram_count/sum` 缺 60 例；上游社区项目也因同样原因缺 90 例，说明这是直方图落地的最后一公里。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 直方图 rate 结果，When histogram_quantile(0.95)，Then 与 Prometheus 一致
- [ ] **边界条件**：Given 只有零桶，When 求分位，Then 返回零桶边界
- [ ] **边界条件**：Given φ<0 或 >1，When 调用，Then NaN
- [ ] **异常与权限**：Given 非直方图入参，When 调用，Then Semantic 错误
- [ ] **非功能要求**：Given 100 桶，When 求分位，Then O(桶数) 且无排序

#### 4. 范围界定

**包含 (In Scope)**
- 8 项实现
- 桶插值
- 边界用例

**不包含 (Out of Scope)**
- 原生直方图之外的自定义桶优化

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/compatibility.md` §5.5
- **前置依赖**：需先完成 #TSDB-59

### 52. TSDB-62 · 日期时间函数族（9 项）

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP8 | High | 5 | backlog | #TSDB-45a | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：数据分析师
- **我希望**：用 `day_of_week()`、`hour()`、`days_in_month()` 等函数按时间维度分析指标
- **以便于**：‘周末流量是否更低’这类问题可以在 PromQL 里直接问

#### 2. 背景说明

91 项函数里日期时间占 9 项，全部缺失；它们实现简单但对报表类查询影响很大。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 时间戳 2026-12-06T12:34Z，When `hour()`，Then 返回 12
- [ ] **边界条件**：Given 2 月与闰年，When `days_in_month()`，Then 分别返回 28/29
- [ ] **异常与权限**：Given 负数时间戳（1970 前），When 调用，Then 按 UTC 正确处理
- [ ] **非功能要求**：Given 逐点计算，When 11 步，Then 无额外分配

#### 4. 范围界定

**包含 (In Scope)**
- 9 项实现与测试

**不包含 (Out of Scope)**
- 时区参数（Prometheus 仅 UTC）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：上游 `promql/parser/functions.go`
- **前置依赖**：需先完成 #TSDB-45a

### 53. TSDB-66 · 算子覆盖矩阵自动生成

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Task | EP8 | High | 3 | backlog | #TSDB-63 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：生成 91 函数 × 两后端 × 语料用例数的矩阵并纳入 CI
- **以便于**：‘哪个函数在哪条路径没实现’一眼可见，而不是靠翻代码

#### 2. 背景说明

现在只有一份手写的 `supported()` 列表；它已经与实际实现脱节过一次（`avg_over_time` 曾出现在‘不支持’却已实现）。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 代码变更，When 生成矩阵，Then 文档与 CI 断言同步更新
- [ ] **边界条件**：Given 某函数仅在原生后端实现，When 生成，Then 标为部分支持
- [ ] **异常与权限**：Given 签名表与实现不一致，When 生成，Then 失败
- [ ] **非功能要求**：Given 生成，When 运行，Then <2s

#### 4. 范围界定

**包含 (In Scope)**
- 矩阵生成器
- CI 断言
- 文档输出

**不包含 (Out of Scope)**
- 性能矩阵（EP10）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：上游 `promql/parser/functions.go`
- **前置依赖**：需先完成 #TSDB-63

### 54. TSDB-69 · 差分 harness（对真 Prometheus）

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP9 | High | 8 | backlog | #TSDB-55 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：测试工程师
- **我希望**：同一查询同时打到本引擎与 Prometheus HTTP，逐值比对
- **以便于**：‘我们与 Prometheus 一致’这句话有外部证据，而不只是自家语料

#### 2. 背景说明

官方语料覆盖广但不覆盖真实数据分布与并发；差分测试能抓出语料之外的分歧。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 一组查询与时间范围，When 双跑，Then 输出差异清单
- [ ] **边界条件**：Given Prometheus 版本不同，When 运行，Then 记录版本并要求显式确认
- [ ] **异常与权限**：Given 一侧超时，When 运行，Then 记录并继续其余查询
- [ ] **非功能要求**：Given 1k 查询，When 运行，Then <10 分钟

#### 4. 范围界定

**包含 (In Scope)**
- harness
- 版本记录
- 差异渲染

**不包含 (Out of Scope)**
- CI 常驻（先手动/定时）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/research-promql-engine.md` §4 D7
- **前置依赖**：需先完成 #TSDB-55

### 55. TSDB-71 · 兼容性文档自动生成

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Task | EP9 | High | 3 | backlog | #TSDB-68 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：从语料报告生成 compatibility.md 的支持矩阵与通过率
- **以便于**：文档里的数字不会与代码脱节

#### 2. 背景说明

`docs/compatibility.md` 现在靠手写维护，§5 的数字每次改动都要手动同步，已经出现过一次偏差。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 报告，When 生成，Then 支持矩阵与通过率写入文档
- [ ] **边界条件**：Given 数字与上次不同，When CI 运行，Then 提示需要更新并失败
- [ ] **异常与权限**：Given 报告缺失，When 生成，Then 明确报错
- [ ] **非功能要求**：Given 生成，When 运行，Then 幂等

#### 4. 范围界定

**包含 (In Scope)**
- 生成器
- CI 校验

**不包含 (Out of Scope)**
- 多语言文档

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/compatibility.md` §5
- **前置依赖**：需先完成 #TSDB-68

### 56. TSDB-81 · 兼容性声明与发布 checklist

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Task | EP11 | Highest | 2 | backlog | #TSDB-71 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：项目负责人
- **我希望**：一份与语料报告同源的兼容性声明与发布前检查表
- **以便于**：对外承诺可被验证，发版不再靠记忆

#### 2. 背景说明

`docs/compatibility.md` 已记录支持面与 6 个分歧；发布 checklist 需要把它变成可勾选的动作。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 发布前，When 跑 checklist，Then 每项有可验证命令
- [ ] **边界条件**：Given 语料版本变化，When 发布，Then 声明自动更新
- [ ] **异常与权限**：Given checklist 未全过，When 发布，Then 阻止
- [ ] **非功能要求**：Given 声明，When 阅读，Then 5 分钟内能判断‘我的查询能不能用’

#### 4. 范围界定

**包含 (In Scope)**
- 声明生成
- checklist
- 版本策略

**不包含 (Out of Scope)**
- 对外 SLA

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/compatibility.md`
- **前置依赖**：需先完成 #TSDB-71

### 57. TSDB-73 · 分层微基准

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Task | EP10 | High | 5 | backlog | #TSDB-49 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：SRE / 容量负责人
- **我希望**：把端到端基准拆成 parse/plan/scan/window/func/agg 六层各自计时
- **以便于**：性能回归能定位到层，而不是只知道‘变慢了’

#### 2. 背景说明

现有 6 个 bench 都在端到端层；实测显示瓶颈是每序列固定开销（2.4µs/序列），但没有分层数据来验证这一点。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 每层，When 跑基准，Then 得到 p50/p95 与吞吐
- [ ] **边界条件**：Given 单层空输入，When 跑，Then 记录基线开销
- [ ] **异常与权限**：Given 基准环境缺 RSS 接口，When 跑，Then 降级为仅耗时
- [ ] **非功能要求**：Given 全量基准，When 运行，Then <5 分钟

#### 4. 范围界定

**包含 (In Scope)**
- 六层基准
- 历史曲线入库

**不包含 (Out of Scope)**
- 跨机对比

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/performance.md` §3
- **前置依赖**：需先完成 #TSDB-49

### 58. TSDB-74 · 20k 序列回归基准进 CI

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Task | EP10 | High | 3 | backlog | #TSDB-73 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：SRE / 容量负责人
- **我希望**：把 20k 序列 instant ≤30ms 写成 CI 门禁
- **以便于**：性能不会在无人察觉时退步

#### 2. 背景说明

当前实测 47.6ms；目标 30ms 来自调研报告 M5 的出口判据。CI 抖动需要容忍带，否则会成为假警报源。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 基准运行，When 超门限，Then CI 失败并给出对比
- [ ] **边界条件**：Given 机器较慢，When 运行，Then 按相对基线归一化而不是绝对值
- [ ] **异常与权限**：Given 基准无法运行，When CI，Then 明确跳过并记录原因
- [ ] **非功能要求**：Given 波动，When 连续 5 次，Then 判定阈值 ±15%

#### 4. 范围界定

**包含 (In Scope)**
- 门禁脚本
- 归一化
- 基线存储

**不包含 (Out of Scope)**
- 云上专用基准机

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/performance.md` §5
- **前置依赖**：需先完成 #TSDB-73

### 59. TSDB-75 · 内存核算

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP10 | High | 5 | backlog | #TSDB-46 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：SRE / 容量负责人
- **我希望**：每个算子接入 MemoryConsumer 并在超预算时返回 Resource 错误
- **以便于**：大查询失败得可控，而不是把进程拖垮

#### 2. 背景说明

`rate(x[1h])` 峰值 27.8 MiB 换 0.5 MiB 结果，说明窗口物化是主因；没有算子级核算，任何预算都无法执行。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 预算 128MiB，When 执行大查询，Then 在超限算子处返回 Resource
- [ ] **边界条件**：Given 预算 0，When 执行，Then 立即拒绝而不是分配
- [ ] **异常与权限**：Given 核算失败，When 执行，Then 仍返回结果并标记统计不可用
- [ ] **非功能要求**：Given 核算开启，When 执行，Then 开销 <2%

#### 4. 范围界定

**包含 (In Scope)**
- 算子核算
- 预算参数
- 错误信息含算子名

**不包含 (Out of Scope)**
- spill（TSDB-76）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/research-promql-engine.md` §4 D6
- **前置依赖**：需先完成 #TSDB-46

### 60. TSDB-78 · 稳定库 API

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP11 | High | 5 | backlog | #TSDB-55 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：查询引擎开发者（集成方）
- **我希望**：用 Query/Prepared/Explain/Result 四件套驱动引擎，并拿到结构化错误
- **以便于**：集成方不必了解内部节点，也能拿到稳定的编译与执行接口

#### 2. 背景说明

现有 API 是适配器形态（`execute(&Query, &Source)`），无法表达‘准备一次、执行多次’，也无法在不执行的情况下解释计划。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 一条查询，When 准备并执行，Then 得到结果与统计
- [ ] **边界条件**：Given 同一 PreparedQuery 执行 100 次，When 运行，Then 不重复规划
- [ ] **异常与权限**：Given 取消令牌，When 执行，Then 返回 Cancelled
- [ ] **非功能要求**：Given API 变更，When 发布，Then 遵循 semver 并提供迁移说明

#### 4. 范围界定

**包含 (In Scope)**
- 四件套
- 错误类型导出
- 示例

**不包含 (Out of Scope)**
- HTTP/gRPC 服务

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/research-promql-engine.md` §2.2
- **前置依赖**：需先完成 #TSDB-55

### 61. TSDB-80 · explain 输出

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Task | EP11 | High | 3 | backlog | #TSDB-39 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：一条命令看到逻辑计划、物理计划与每个 selector 的 `[mint,maxt)`
- **以便于**：排查‘为什么读这么多’有直接证据

#### 2. 背景说明

高基数性能问题八成出在选择器区间或剪枝失效；explain 是这类排查的入口。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 一条查询，When explain，Then 输出三部分
- [ ] **边界条件**：Given 未优化与已优化，When explain，Then 可对比
- [ ] **异常与权限**：Given 计划构建失败，When explain，Then 输出到失败节点为止
- [ ] **非功能要求**：Given explain，When 运行，Then 不读取任何样本

#### 4. 范围界定

**包含 (In Scope)**
- 渲染
- CLI/API 接入

**不包含 (Out of Scope)**
- 图形化

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/research-promql-engine.md` §2.3
- **前置依赖**：需先完成 #TSDB-39

### 62. TSDB-15 · 可观测性骨架

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Task | EP1 | Medium | 3 | S0 | #TSDB-12 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：SRE / 容量负责人
- **我希望**：每次查询都能拿到算子级的耗时、行数与峰值内存
- **以便于**：性能回归能定位到算子，而不是只看端到端一个数字

#### 2. 背景说明

现有基准只有端到端数字（20k 序列 instant 47.6ms），无法回答‘慢在扫描还是聚合’。调研报告 D4 的混合粒度执行需要这项数据才能验证。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 一条已执行查询，When 读取查询统计，Then 得到每算子的耗时/行数/峰值内存
- [ ] **正常流程**：Given 关闭采样，When 执行，Then 统计结构为空且不报错
- [ ] **边界条件**：Given 算子数为 0，When 读取统计，Then 返回空表而非 panic
- [ ] **异常与权限**：Given 统计收集器内部失败，When 执行查询，Then 查询仍成功，仅丢失统计
- [ ] **非功能要求**：Given 采样开启，When 跑 20k 序列基准，Then 额外开销 <1%

#### 4. 范围界定

**包含 (In Scope)**
- 算子级统计结构
- 与 Executor 的接线点
- 关闭开关

**不包含 (Out of Scope)**
- Prometheus 指标导出
- 分布式追踪

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/research-promql-engine.md` §4 D4
- **前置依赖**：需先完成 #TSDB-12

### 63. TSDB-26 · parser 模糊测试

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Task | EP2 | Medium | 3 | S2 | #TSDB-23 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：测试工程师
- **我希望**：对解析器做语法变异，确认它不 panic 且错误位置合法
- **以便于**：用户输入的任意垃圾都不会让服务崩溃

#### 2. 背景说明

旧依赖 `promql-rs` 在 `time()` 与 `pi()` 上直接 panic，只能靠 `catch_unwind` 兜住；自研解析器必须从一开始就证明‘不会崩’。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 10 万次随机变异，When 运行，Then 无 panic
- [ ] **边界条件**：Given 超长输入（1MB），When 运行，Then 在深度/长度上限处报错而非 OOM
- [ ] **异常与权限**：Given 失败样本，When 最小化，Then 产出可入库的回归用例
- [ ] **非功能要求**：Given 单次变异，When 运行，Then <1ms

#### 4. 范围界定

**包含 (In Scope)**
- 变异器
- 最小化
- 回归库

**不包含 (Out of Scope)**
- 语义层模糊测试

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/research-promql-engine.md` §4 D7
- **前置依赖**：需先完成 #TSDB-23

### 64. TSDB-38 · 安全聚合下推

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP4 | Medium | 5 | S5 | #TSDB-35 | ✅ 已完成（`09bd07f`） |

#### 1. 用户故事

- **作为**：平台/存储开发者
- **我希望**：把可下推的聚合（单指标、无二元依赖）推到 Scan 之后提前做
- **以便于**：宽序列集在进入上层前先被压缩，内存峰值下降

#### 2. 背景说明

实测 `rate(x[1h])` 峰值 27.8 MiB 只为产出 0.5 MiB 结果，窗口物化是内存主因；尽早聚合是最直接的缓解。

#### 3. 验收标准 (Acceptance Criteria)

- [x] **正常流程**：Given `sum by (job)`，When 优化，Then 聚合标记为可下推并在白名单内
- [x] **边界条件**：Given 聚合上游有二元算子，When 优化，Then 不下推
- [x] **异常与权限**：Given 下推后结果偏差，When 差分，Then 视为 bug 并回退该规则
- [x] **非功能要求**：Given 关闭下推，When 运行，Then 结果完全一致

#### 4. 范围界定

**包含 (In Scope)**
- 下推白名单
- 开关
- 等价性测试

**不包含 (Out of Scope)**
- 跨块预聚合（属于存储层物化视图）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/performance.md` §4.4
- **前置依赖**：需先完成 #TSDB-35

### 65. TSDB-54 · 内存池与并行接入

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP6 | Medium | 5 | backlog | #TSDB-53 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：SRE / 容量负责人
- **我希望**：接入 DF 的 MemoryPool/TaskContext，并按内存预算限制并行度
- **以便于**：超预算时得到可读错误，而不是 OOM 被内核杀掉

#### 2. 背景说明

实测 `rate(x[1h])` 峰值 27.8 MiB/查询；8 线程并发会把峰值直接乘 8。DF 已提供 `MemoryPool`/`MemoryConsumer`，复用比自己造更稳。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 内存预算 256MiB，When 执行 20k 序列聚合，Then 不超限
- [ ] **边界条件**：Given 预算极小，When 执行，Then 触发 Resource 错误并说明算子
- [ ] **异常与权限**：Given 池分配失败，When 执行，Then 转为 Resource 而非 panic
- [ ] **非功能要求**：Given 预算变化，When 并行度调整，Then 吞吐随预算单调

#### 4. 范围界定

**包含 (In Scope)**
- 池接入
- 预算参数
- 并行度联动

**不包含 (Out of Scope)**
- spill（由 DF 提供，TSDB-76 验证）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`datafusion-execution 56` 的 `memory_pool`
- **前置依赖**：需先完成 #TSDB-53

### 66. TSDB-64 · 其余函数（8 项）

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP8 | Medium | 5 | backlog | #TSDB-45a | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：数据分析师
- **我希望**：用 `sort_by_label`、`info`、`min_of`/`max_of`、`mad_over_time` 等函数
- **以便于**：常见的排序、元数据关联与离群分析不被迫在客户端做

#### 2. 背景说明

剩余 8 项分散但使用频率不低，其中 `info` 涉及标签关联，是唯一有跨序列语义的一个。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 多序列，When `sort_by_label`，Then 按标签序输出
- [ ] **边界条件**：Given `info` 无匹配元数据，When 调用，Then 序列原样通过
- [ ] **异常与权限**：Given 未实现的参数组合，When 调用，Then Unsupported 并注明
- [ ] **非功能要求**：Given 10k 序列排序，When 执行，Then O(n log n)

#### 4. 范围界定

**包含 (In Scope)**
- 8 项实现与测试

**不包含 (Out of Scope)**
- `info` 的元数据存储设计（需要新数据源）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：上游 `promql/parser/functions.go`
- **前置依赖**：需先完成 #TSDB-45a

### 67. TSDB-65 · 实验语法 flag 四组

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP8 | Medium | 5 | backlog | #TSDB-62 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：查询引擎开发者
- **我希望**：支持 duration-expr、extended-range-selectors、binop-fill-modifiers、experimental-functions
- **以便于**：与 Prometheus 的实验特性对齐，且默认不误开

#### 2. 背景说明

语料里 541 个用例属于 flag-gated；上游把四组 flag 做成显式开关，我们若默认开启会破坏兼容性声明。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given flag 关闭，When 使用实验语法，Then Parse 错误
- [ ] **边界条件**：Given flag 打开，When 运行实验类语料，Then 可跑并被单独统计
- [ ] **异常与权限**：Given 未知 flag 名，When 启用，Then 明确报错
- [ ] **非功能要求**：Given flag 组合，When 构建，Then 不影响默认路径性能

#### 4. 范围界定

**包含 (In Scope)**
- 四组 flag
- 语料分组统计

**不包含 (Out of Scope)**
- flag 对应的全部引擎实现（按项拆分）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/research-promql-engine.md` §4 D8
- **前置依赖**：需先完成 #TSDB-62

### 68. TSDB-72 · property 测试

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Task | EP9 | Medium | 5 | backlog | #TSDB-42 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：测试工程师
- **我希望**：验证时间窗口单调性、offset 等价改写、聚合顺序无关性等性质
- **以便于**：语料没覆盖到的组合也有人守

#### 2. 背景说明

语料是枚举式的，无法穷尽参数组合；性质测试能覆盖‘把查询改写为等价形式后结果不变’这类不变式。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 随机查询，When 加 offset 后改写，Then 结果一致
- [ ] **边界条件**：Given 窗口跨 stale，When 改写，Then 仍一致（或明确不适用）
- [ ] **异常与权限**：Given 反例，When 最小化，Then 产出可入库用例
- [ ] **非功能要求**：Given 每类 1000 次，When 运行，Then <60s

#### 4. 范围界定

**包含 (In Scope)**
- 三类性质
- 最小化

**不包含 (Out of Scope)**
- 差分测试（TSDB-69）

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/research-promql-engine.md` §4 D7
- **前置依赖**：需先完成 #TSDB-42

### 69. TSDB-76 · spill（聚合与范围窗口）

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP10 | Medium | 8 | backlog | #TSDB-75 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：SRE / 容量负责人
- **我希望**：超预算时把中间结果落盘并在需要时复读
- **以便于**：内存预算不再等于查询规模上限

#### 2. 背景说明

20k 序列 × 11 步聚合在低预算下必然超限；不 spill 就只能拒绝，对容量规划是硬约束。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 预算极小，When 跑 20k×11 聚合，Then 成功且结果一致
- [ ] **边界条件**：Given 磁盘满，When spill，Then 返回 Resource 而非 panic
- [ ] **异常与权限**：Given 复读失败，When 执行，Then 明确报错并清理临时文件
- [ ] **非功能要求**：Given spill 与不 spill，When 比较，Then 结果逐值一致

#### 4. 范围界定

**包含 (In Scope)**
- 聚合 spill
- 窗口 spill
- 临时文件管理

**不包含 (Out of Scope)**
- 分布式 spill

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/research-promql-engine.md` §4 D6
- **前置依赖**：需先完成 #TSDB-75

### 70. TSDB-79 · CLI/REPL

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Story | EP11 | Medium | 3 | backlog | #TSDB-78 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：数据分析师
- **我希望**：在命令行里对块目录执行查询，并查看计划与结果表格
- **以便于**：不写代码也能验证数据与查询，排查时不用起服务

#### 2. 背景说明

当前验证只能靠写测试或用 conformance 示例；一个 CLI 会让手工排查快一个数量级。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 块目录，When `promql query --dir ... 'rate(x[5m])'`，Then 输出表格
- [ ] **边界条件**：Given 空结果，When 执行，Then 输出空表头而不是报错
- [ ] **异常与权限**：Given 目录无块，When 执行，Then 提示目录无效
- [ ] **非功能要求**：Given 启动，When 执行单查询，Then <200ms 额外开销

#### 4. 范围界定

**包含 (In Scope)**
- query/explain/format 子命令

**不包含 (Out of Scope)**
- 交互式补全

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/research-promql-engine.md` §8 M6
- **前置依赖**：需先完成 #TSDB-78

### 71. TSDB-77 · 批大小与并行度调优报告

| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |
|---|---|---|---:|---|---|---|
| Task | EP10 | Low | 3 | backlog | #TSDB-76 | ⬜ 未完成 |

#### 1. 用户故事

- **作为**：SRE / 容量负责人
- **我希望**：给出批大小、分区数、内存预算的三维权衡表
- **以便于**：部署时有推荐配置，而不是让用户自己试

#### 2. 背景说明

实测批大小在 1k 序列时影响 40%，20k 时只有 5%——说明最优值随基数变化，需要一张表而不是一个常量。

#### 3. 验收标准 (Acceptance Criteria)

- [ ] **正常流程**：Given 三个维度的组合，When 跑基准，Then 输出权衡表
- [ ] **边界条件**：Given 极端组合（批大小 1），When 跑，Then 标注不可用区间
- [ ] **异常与权限**：Given 维度越界，When 跑，Then 拒绝并说明范围
- [ ] **非功能要求**：Given 报告，When 运行，Then 结论可复现（同一脚本）

#### 4. 范围界定

**包含 (In Scope)**
- 三维扫描
- 推荐配置

**不包含 (Out of Scope)**
- 自适应运行时调参

#### 5. 参考资料与依赖

- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。
- **关联文档/API**：`docs/performance.md` §4.3
- **前置依赖**：需先完成 #TSDB-76

---

## 4. 与其它文档的关系

| 文档 | 用途 |
|---|---|
| `docs/task-backlog.md` | 汇总视图（Epic 总览 + 事项表 + 导入说明） |
| `docs/task-backlog.csv` | Jira 导入文件（Epic 行 + 事项行） |
| `docs/research-promql-engine.md` | 架构、决策 D1–D8、风险 R1–R9 |
| `docs/compatibility.md` | 支持面与已知分歧（数字由语料报告产生） |
