#!/usr/bin/env python3
"""Story data for docs/task-stories.md.

One entry per Jira issue, in the template the team agreed on:

    用户故事 / 背景 / 验收标准（四类）/ 范围 / 参考资料与依赖

`done` and `commit` are facts about the repository, not plans: an item is only Done
here when the commit that closed it exists on main.
"""

from dataclasses import dataclass, field
from typing import List, Optional


@dataclass
class Story:
    key: str
    epic: str
    kind: str
    title: str
    role: str
    want: str
    so_that: str
    background: str
    normal: List[str]
    edge: List[str]
    error: List[str]
    nfr: List[str]
    in_scope: List[str]
    out_scope: List[str]
    docs: List[str] = field(default_factory=list)
    deps: List[str] = field(default_factory=list)
    points: int = 0
    priority: str = "Medium"
    sprint: str = "backlog"
    done: bool = False
    commit: Optional[str] = None


EPICS = {
    "EP1": ("Foundations: boundaries, CI guardrails, error taxonomy",
            "把项目从单 crate 适配器改成分层编译器，并用 CI 机械守住依赖方向。",
            "三种配置可编译；边界守卫与错误分类在 CI 中生效。"),
    "EP2": ("Syntax front-end: lexer, parser, AST",
            "自研词法/语法与 AST，覆盖 Prometheus 3.x 语法，含位置与错误恢复。",
            "763 条语料表达式解析 ≥99%；上游 parser 测试集通过。"),
    "EP3": ("Semantics: types, labels, time ranges",
            "把散落在求值器里的语义规则收进独立阶段：类型、标签、时间、签名。",
            "规则表逐条有测试；语义错误与解析错误可区分。"),
    "EP4": ("Logical plan and optimizer",
            "定义时间感知的逻辑 IR，并做选择器剪枝、折叠与安全下推。",
            "计划渲染稳定；快照测试守护每一次优化改动。"),
    "EP5": ("Native runtime: vectorized operators",
            "不依赖 DataFusion 的向量化执行：扫描、窗口、外推、函数、聚合、二元算子。",
            "语料通过数不低于现有 433；20k 序列 instant ≤30ms。"),
    "EP6": ("DataFusion backend (optional)",
            "把同一逻辑 IR 降为 ExecutionPlan，复用 DF 的关系优化、并行与内存池。",
            "两后端同语料差异 ≤1%；可一键切换。"),
    "EP7": ("Value model and native histograms",
            "选定能承载 float 与两种直方图的 Arrow 表示，并实现直方图运算与比较。",
            "直方图用例通过率 ≥60%；位级保真测试通过。"),
    "EP8": ("Functions and operators parity",
            "补齐 91 个函数的语义与实现，并维护算子覆盖矩阵。",
            "91/91 有签名；实现在两后端一致。"),
    "EP9": ("Conformance and differential testing",
            "四道门禁：官方语料、差分、计划快照、模糊测试。",
            "每次提交自动跑；报告带语料版本与原因分类。"),
    "EP10": ("Performance and memory",
            "分层基准、内存核算、spill 与批大小调优。",
            "峰值内存 ≤ 结果 20×；spill 可验证。"),
    "EP11": ("Public API, CLI and documentation",
            "稳定库 API、CLI/REPL、explain 与兼容性声明。",
            "对外 API 有 semver 承诺；文档自动生成。"),
}

STORIES: List[Story] = []


def add(**kwargs) -> None:
    STORIES.append(Story(**kwargs))


# ---------------------------------------------------------------- EP1 基础
add(
    key="TSDB-12", epic="EP1", kind="Task", title="建立模块骨架与 feature 开关",
    role="查询引擎开发者",
    want="在现有 crate 里按 syntax/semantics/plan/runtime/backend-datafusion 建好模块骨架与 feature 开关",
    so_that="后续每个里程碑都能在稳定的目录与依赖方向下落代码，而不是边写边搬",
    background=(
        "重构前的 src/ 有 5,397 行，语义、Arrow 表示与执行混在同一层；"
        "`promql-rs` 的 AST 是唯一中间表示，规则无处安放。调研报告 D1/D2 要求先固定分层，"
        "再谈实现，否则‘独立编译器’会在三个月内退化成口号。"
    ),
    normal=[
        "Given 默认 feature，When 执行 `cargo build`，Then `compiled_layers()` 返回 [syntax, semantics, plan, runtime]",
        "Given 任一层的占位入口，When 调用它，Then 返回 `Error::Unsupported` 且消息含 Jira 号",
    ],
    edge=[
        "Given `--no-default-features`，When 构建并跑测试，Then 行为与改造前逐字一致（312 测试）",
        "Given 只开 `backend-datafusion`，When 构建，Then 不编译 runtime 且不报错",
    ],
    error=[
        "Given 缺少某层依赖，When 打开上层 feature，Then Cargo 直接拒绝，而不是运行时才发现",
    ],
    nfr=[
        "Given 三种配置，When `cargo doc` 与 `cargo clippy -D warnings`，Then 零告警",
    ],
    in_scope=["五个模块目录与入口", "feature 图与默认值", "占位错误约定", "`compiled_layers()`"],
    out_scope=["任何真实解析或执行逻辑", "工作区拆分（见 TSDB-16）"],
    docs=["`docs/research-promql-engine.md` §2", "`docs/baseline.md` §1.3"],
    points=3, priority="Highest", sprint="S0", done=True, commit="b5ce3bd",
)

add(
    key="TSDB-13", epic="EP1", kind="Task", title="CI 边界守卫：禁止反向依赖",
    role="查询引擎开发者",
    want="用机器检查每个分层模块是否 import 了它不该看见的东西",
    so_that="依赖方向由构建系统强制，而不是靠代码评审时的自觉",
    background=(
        "Cargo 的 feature 图只能保证正向依赖（上层编译需要下层），无法表达负向约束："
        "syntax 不该看见 arrow，runtime 不该看见 datafusion。没有守卫时，一次‘先这么写’"
        "就会把分层破掉，而这类回退在评审里极难发现。"
    ),
    normal=[
        "Given 任意受管模块，When 其代码引用了白名单外的路径，Then `cargo test --all-targets` 失败并指出 file:line",
        "Given 违规发生在行内路径（非 use），When 运行守卫，Then 同样被抓到",
    ],
    edge=[
        "Given 模块文档里提到 datafusion，When 扫描，Then 不判违规（注释先被去除）",
        "Given 字符串字面量含 `arrow::`，When 扫描，Then 不判违规（字符串内容被屏蔽）",
    ],
    error=[
        "Given `// boundary-allow:` 未写理由或理由过短，When 扫描，Then 以 boundary-allow 违规失败",
    ],
    nfr=[
        "Given 全库扫描，When 运行守卫，Then 耗时 <1s 且不依赖网络",
    ],
    in_scope=["白名单规则表", "注释/字符串净化", "违规消息含 why 与 fix", "豁免带理由"],
    out_scope=["检查外部 crate 的传递依赖", "许可证与供应链审计"],
    docs=["`tests/boundaries.rs`", "`docs/baseline.md` §1.3"],
    deps=["TSDB-12"], points=2, priority="Highest", sprint="S0", done=True, commit="a2523a1",
)

add(
    key="TSDB-14", epic="EP1", kind="Task", title="统一错误分类与稳定错误码",
    role="查询引擎开发者",
    want="把 Parse/Semantic/Plan/Execution/Resource/Cancelled 六类错误分开，并给每类稳定错误码",
    so_that="调用方能按阶段决定重试或修复，语料报告也能按‘谁拒绝的’统计而不是一句话字符串",
    background=(
        "改造前所有查询问题都塞在 `InvalidQuery` 里，语料只能按 reason 字符串前缀分类。"
        "分类表跑出来后发现：2,136 个未通过用例里真正语义差异只有 4 例，"
        "其余是解析缺口（930）与有意拒绝（1,200）——这个结论直接决定了后续投入顺序。"
    ),
    normal=[
        "Given 任一错误，When 读取 `category()` 与 `code()`，Then 得到唯一类别与 `E_*` 码",
        "Given 语料运行，When 生成报告，Then 报告含按类别的计数表",
    ],
    edge=[
        "Given `BlockSet(Cancelled)`，When 取类别，Then 为 Cancelled 而非 Execution",
        "Given 用例跑过但值不一致，When 聚合，Then 归入 mismatch 而不是某个阶段",
    ],
    error=[
        "Given 新增一个 Error 变体但未归类，When 编译，Then 失败（代表样本数组不完整）",
    ],
    nfr=[
        "Given 改写错误消息，When 运行测试，Then 错误码保持不变",
    ],
    in_scope=["Category 枚举与 code()", "`InvalidQuery`→`Semantic`", "报告按类别聚合"],
    out_scope=["按错误码做 HTTP 映射（本 crate 无 HTTP 层）", "国际化消息"],
    docs=["`docs/baseline.md` §1.4", "`src/error.rs`"],
    deps=["TSDB-12"], points=3, priority="Highest", sprint="S0", done=True, commit="6c97175",
)

add(
    key="TSDB-15", epic="EP1", kind="Task", title="可观测性骨架",
    role="SRE / 容量负责人",
    want="每次查询都能拿到算子级的耗时、行数与峰值内存",
    so_that="性能回归能定位到算子，而不是只看端到端一个数字",
    background=(
        "现有基准只有端到端数字（20k 序列 instant 47.6ms），无法回答‘慢在扫描还是聚合’。"
        "调研报告 D4 的混合粒度执行需要这项数据才能验证。"
    ),
    normal=[
        "Given 一条已执行查询，When 读取查询统计，Then 得到每算子的耗时/行数/峰值内存",
        "Given 关闭采样，When 执行，Then 统计结构为空且不报错",
    ],
    edge=["Given 算子数为 0，When 读取统计，Then 返回空表而非 panic"],
    error=["Given 统计收集器内部失败，When 执行查询，Then 查询仍成功，仅丢失统计"],
    nfr=["Given 采样开启，When 跑 20k 序列基准，Then 额外开销 <1%"],
    in_scope=["算子级统计结构", "与 Executor 的接线点", "关闭开关"],
    out_scope=["Prometheus 指标导出", "分布式追踪"],
    docs=["`docs/research-promql-engine.md` §4 D4"],
    deps=["TSDB-12"], points=3, priority="Medium", sprint="S0",
)

add(
    key="TSDB-16", epic="EP1", kind="Spike", title="单 crate 模块 vs 多 crate 工作区（时间盒 2 天）",
    role="查询引擎开发者",
    want="用两天时间对比两种组织方式的编译时长、依赖隔离与发布成本",
    so_that="在接口冻结前决定是否拆工作区，避免后期大搬迁",
    background=(
        "调研报告建议先单 crate、接口稳定后再拆。但 DataFusion 后端与 conformance 工具"
        "可能需要独立发布，这一判断需要数据而不是偏好。"
    ),
    normal=[
        "Given 同一份代码的两种组织，When 全量编译，Then 给出 clean build 与增量编译时长对比",
        "Given 关闭 DataFusion，When 编译最小 crate，Then 记录依赖树规模差",
    ],
    edge=["Given 工作区方案，When 修改 syntax，Then 记录需要重编译的 crate 数"],
    error=["Given 拆分导致循环依赖，When 尝试，Then 记录该环并给出规避方案"],
    nfr=["Given 结论，When 落笔，Then 附数据表与明确的推荐"],
    in_scope=["两种方案的实验分支", "编译/发布/依赖三项对比"],
    out_scope=["实际执行拆分（结论为‘拆’时另开事项）"],
    docs=["`docs/research-promql-engine.md` §2.1"],
    points=2, priority="High", sprint="S0",
)


# ---------------------------------------------------------------- EP2 语法前端
add(
    key="TSDB-17", epic="EP2", kind="Story", title="词法骨架与 token 集",
    role="查询引擎开发者",
    want="把 PromQL 文本切分成带位置区间的 token 流",
    so_that="语法层能在稳定输入上工作，错误也能指向具体字节",
    background=(
        "`promql-rs` 的 pest 文法在 930/2569 个语料用例上失败，且对零参函数直接 panic。"
        "自研前端的第一块是词法：它决定了后续所有错误信息的质量。"
    ),
    normal=[
        "Given `rate(x[5m])`，When 词法分析，Then 得到标识符/括号/矩阵/时长的 token 序列",
        "Given `1h30m`，When 词法分析，Then 产出单个 DURATION token 而非三段",
    ],
    edge=[
        "Given UTF-8 指标名，When 词法分析，Then 按字节推进且位置不回退",
        "Given 8 位十六进制转义 `\\xff`，When 词法分析，Then 保留字节值而非三字符文本",
    ],
    error=[
        "Given 非法字符 `?`，When 词法分析，Then 返回 `Span` 指向该字节",
    ],
    nfr=[
        "Given 1 KB 查询，When 词法分析，Then <20µs（单核）",
    ],
    in_scope=["token 类别表", "位置区间", "时长与数字的合并规则"],
    out_scope=["语法树构建（TSDB-21）", "语义校验"],
    docs=["`docs/research-promql-engine.md` §5.1", "上游 `promql/parser/lex.go`"],
    deps=["TSDB-14"], points=5, priority="Highest", sprint="S1", done=True, commit="fba8f68",
)

add(
    key="TSDB-18", epic="EP2", kind="Story", title="数字与时长字面量",
    role="查询引擎开发者",
    want="正确解析 PromQL 的数字与时长写法，包括复合时长与特殊浮点",
    so_that="`20s500ms`、`0x1f`、`Inf` 这类写法不会在解析阶段被误判",
    background=(
        "现有 `parse_duration` 曾因提前 `strip_suffix(\"ms\")` 而把 `20s500ms` 解析失败，"
        "导致两个语料文件整体不可跑；这类 bug 只有在边界用例上才暴露。"
    ),
    normal=[
        "Given `20s500ms`，When 解析时长，Then 得到 20500ms",
        "Given `0x1f`，When 解析数字，Then 得到 31",
    ],
    edge=[
        "Given `Inf`/`NaN`/`-Inf`，When 解析数字，Then 得到对应浮点值",
        "Given `1e-9` 与 `.5`，When 解析数字，Then 均合法",
    ],
    error=[
        "Given `5x`，When 解析时长，Then 报错并指出未知单位",
    ],
    nfr=["Given 时长表达式 flag 关闭，When 输入 `(1+2)m`，Then 报 parse 错误而非静默求值"],
    in_scope=["数字/时长字面量", "特殊浮点拼写", "原始文本保留"],
    out_scope=["时长表达式求值（TSDB-65）"],
    docs=["`docs/compatibility.md` §5.3"],
    deps=["TSDB-17"], points=3, priority="Highest", sprint="S1", done=True, commit="a6ab15a",
)

add(
    key="TSDB-19", epic="EP2", kind="Story", title="字符串与转义（Go 语义）",
    role="查询引擎开发者",
    want="按 Go 的规则解析双引号、反引号与转义序列，并拒绝单引号字符串",
    so_that="`label_replace` 的正则与替换串能拿到正确字节，行为与 Prometheus 一致",
    background=(
        "语料里有 6 个 `expect fail` 用例依赖‘单引号必须被拒绝’，而旧解析器放过了它们，"
        "成为已知分歧之一（`docs/compatibility.md` §5.2）。"
    ),
    normal=[
        "Given `\"a\\nb\"`，When 解析字符串，Then 得到含换行的值",
        "Given 反引号字符串，When 解析，Then 不做转义且可含双引号",
    ],
    edge=["Given `\"\\xff\"`，When 解析，Then 得到 0xFF 字节；作为标签名时后续校验拒绝"],
    error=["Given `'abc'`，When 解析，Then 报 parse 错误并指出单引号位置"],
    nfr=["Given 含 `\\u` 转义，When 解析，Then 与 Go `strconv.Unquote` 行为一致"],
    in_scope=["三种引号形态", "转义表", "错误位置"],
    out_scope=["正则编译（由函数层负责）"],
    docs=["`docs/compatibility.md` §5.2", "`src/conformance.rs` 的 `unescape`"],
    deps=["TSDB-17"], points=3, priority="Highest", sprint="S1", done=True, commit="b35e3e7",
)

add(
    key="TSDB-20", epic="EP2", kind="Story", title="标签匹配器与 metric name 合成",
    role="查询引擎开发者",
    want="把 `{k=\"v\"}` 与裸指标名解析成统一的匹配器列表",
    so_that="选择器在语法层就只有一个形态，语义层不必再区分两种写法",
    background=(
        "`api{job=\"x\"}` 与 `{__name__=\"api\",job=\"x\"}` 在 Prometheus 里等价；"
        "旧实现靠字符串拼接转换，容易在转义与顺序上出错。"
    ),
    normal=[
        "Given `api{job=\"x\"}`，When 解析，Then AST 含 `__name__=\"api\"` 与 `job=\"x\"` 两个匹配器",
        "Given `{job!=\"x\"}`，When 解析，Then 保留否定运算符",
    ],
    edge=[
        "Given 空标签集 `{}`，When 解析，Then 报错（至少一个匹配器不能为空串）",
        "Given 重复标签 `{handler=\"/a\",handler=\"/b\"}`，When 解析，Then **合法**（两个匹配器同时生效）—— 上游允许，语料有正例",
    ],
    error=["Given 未闭合花括号，When 解析，Then 报错并指向起始位置",
           "Given 标签名含 `:`，When 解析，Then 报错（冒号只属指标名）"],
    nfr=["Given 1,000 个匹配器，When 解析，Then 保持线性时间"],
    in_scope=["四种匹配运算符", "`__name__` 合成", "重复与空匹配器校验"],
    out_scope=["正则编译与锚定（TSDB-30）"],
    docs=["`src/matcher_adapter.rs`（现有规则的来源）"],
    deps=["TSDB-17"], points=3, priority="Highest", sprint="S1", done=True, commit="415fc29",
)

add(
    key="TSDB-21", epic="EP2", kind="Story", title="表达式优先级与结合性",
    role="查询引擎开发者",
    want="按 Prometheus 的优先级表构建一元/二元/比较/集合表达式的语法树",
    so_that="`-1^2`、`a or b and c` 这类表达式不会因优先级错误而算错",
    background=(
        "优先级错误不会报错，只会算错——这是最贵的一类 bug。语料里 `operators.test` 有 214 个用例"
        "专门盯这件事。"
    ),
    normal=[
        "Given `1+2*3`，When 解析，Then 树形为 `1+(2*3)`",
        "Given `-1^2`，When 解析，Then 一元负号作用于 `1^2`",
    ],
    edge=["Given `a or b and c`，When 解析，Then `and` 结合更紧", "Given `2^3^2`，When 解析，Then 右结合"],
    error=["Given 缺少右操作数 `1+`，When 解析，Then 报错并指向末尾"],
    nfr=["Given 深度 100 的嵌套，When 解析，Then 不栈溢出（显式深度上限）"],
    in_scope=["优先级表", "结合性", "一元运算符", "括号"],
    out_scope=["类型检查（TSDB-27）"],
    docs=["上游 `promql/parser/parse.go` 的 precedence 表"],
    deps=["TSDB-20"], points=5, priority="Highest", sprint="S2", done=True, commit="93bf865",
)

add(
    key="TSDB-22", epic="EP2", kind="Story", title="聚合、函数调用、子查询、@/offset 语法",
    role="查询引擎开发者",
    want="解析 `sum by (x)`、`topk(5,v)`、`x[5m:1m]`、`@ 100`、`offset 5m` 及其组合",
    so_that="语料里 308 个二元/子查询相关用例至少能进入分析阶段",
    background=(
        "旧解析器在 `eval instant at ...` 与表达式同行、`@` 与 `offset` 顺序、"
        "subquery 步长这些写法上大量失败，是 930 个解析缺口的主要来源之一。"
    ),
    normal=[
        "Given `sum by (job) (rate(x[5m]))`，When 解析，Then 聚合节点带分组",
        "Given `x[5m:1m] @ 100 offset 5m`，When 解析，Then `@` 与 `offset` 都记录且顺序无关",
    ],
    edge=["Given `sum(x) by (job)`（后置分组），When 解析，Then 得到同一棵树", "Given 无名聚合参数 `topk(v, 5)`，When 解析，Then 报错"],
    error=["Given 未知函数名，When 解析，Then 报 parse 错误而非 panic（旧实现会 panic）"],
    nfr=["Given 零参函数 `time()`，When 解析，Then 正常返回调用节点"],
    in_scope=["聚合两种分组位", "函数调用", "subquery", "`@`/`offset`"],
    out_scope=["子查询执行（TSDB-59 之后）", "实验语法 flag（TSDB-65）"],
    docs=["`docs/compatibility.md` §5.3"],
    deps=["TSDB-21"], points=5, priority="Highest", sprint="S2", done=True, commit="12a89af",
)

add(
    key="TSDB-23", epic="EP2", kind="Story", title="位置区间与多错误恢复",
    role="查询引擎开发者",
    want="每个节点带字节区间，且一次解析能报出多个错误",
    so_that="用户改一次查询能同时看到多处问题，而不是逐个试错",
    background=(
        "旧解析器只返回首条错误，且位置依赖 pest 的内部表示，无法稳定映射到字节偏移。"
        "语料 harness 需要用位置来归类失败。"
    ),
    normal=[
        "Given `sum(x` 与 `1+` 两个错误，When 解析，Then 返回两条带位置的错误",
        "Given 合法表达式，When 解析，Then 每个节点区间的并集覆盖全文",
    ],
    edge=["Given 多字节字符，When 报错，Then 位置按字节而非字符计"],
    error=["Given 错误位置超出文本长度，When 校验，Then 截断到合法范围"],
    nfr=["Given 100 条错误，When 返回，Then 内存 <100KB"],
    in_scope=["区间传播", "错误累积", "位置渲染"],
    out_scope=["错误修复建议"],
    docs=["`src/syntax/mod.rs` 的 `Span`"],
    deps=["TSDB-22"], points=3, priority="High", sprint="S2", done=True, commit="affa0e1",
)

add(
    key="TSDB-24", epic="EP2", kind="Task", title="上游 parser 测试集对照 harness",
    role="查询引擎开发者",
    want="把 Prometheus 的语法测试转成本地 fixture 并逐条比对",
    so_that="语法覆盖率有外部基准，而不是只靠自家用例自我确认",
    background=(
        "自研 parser 最大的风险是‘自认为对了’。上游 `promql/parser` 有现成的正反用例，"
        "转成 JSON 后可逐条比对并分类为‘我们宽松/我们拒绝’。"
    ),
    normal=[
        "Given 上游测试集，When 运行对照，Then 输出通过/不一致清单",
        "Given 不一致条目，When 归类，Then 标注是哪一侧更严格",
    ],
    edge=["Given 上游新增用例，When 同步，Then fixture 记录 commit 与文件哈希"],
    error=["Given fixture 损坏，When 加载，Then 报错并指出条目"],
    nfr=["Given 全量对照，When 运行，Then <5s 且不联网"],
    in_scope=["fixture 格式", "对照脚本", "不一致分类"],
    out_scope=["引擎层一致性（TSDB-67 起）"],
    docs=["`docs/parser-decision.md` §6"],
    deps=["TSDB-22"], points=5, priority="Highest", sprint="S1", done=True, commit="2a8563a",
)

add(
    key="TSDB-25", epic="EP2", kind="Task", title="语料 763 条表达式解析门禁",
    role="查询引擎开发者",
    want="把当前解析失败的 763 条去重表达式作为 CI 门禁，要求 ≥99% 通过",
    so_that="解析覆盖率的提升是可验证的，而不是凭感觉",
    background=(
        "`target/parser-failures.txt` 由 conformance 示例自动导出，是现成的回归集；"
        "它对应 930 个语料用例，是当前最大的单点缺口。"
    ),
    normal=["Given 763 条表达式，When 跑门禁，Then 成功率 ≥99% 才允许合并"],
    edge=["Given 新增失败表达式，When 门禁运行，Then 打印其位置与预期语法"],
    error=["Given 门禁文件缺失，When 运行，Then 明确报错而不是静默通过"],
    nfr=["Given 门禁运行，When CI 执行", "Then 耗时 <10s"],
    in_scope=["门禁脚本", "失败清单", "阈值配置"],
    out_scope=["修复全部失败（按 TSDB-22 等逐步推进）"],
    docs=["`docs/parser-decision.md` §6 第 2 步"],
    deps=["TSDB-24"], points=2, priority="Highest", sprint="S2", done=True, commit="2d9755a",
)

add(
    key="TSDB-26", epic="EP2", kind="Task", title="parser 模糊测试",
    role="测试工程师",
    want="对解析器做语法变异，确认它不 panic 且错误位置合法",
    so_that="用户输入的任意垃圾都不会让服务崩溃",
    background=(
        "旧依赖 `promql-rs` 在 `time()` 与 `pi()` 上直接 panic，只能靠 `catch_unwind` 兜住；"
        "自研解析器必须从一开始就证明‘不会崩’。"
    ),
    normal=["Given 10 万次随机变异，When 运行，Then 无 panic"],
    edge=["Given 超长输入（1MB），When 运行，Then 在深度/长度上限处报错而非 OOM"],
    error=["Given 失败样本，When 最小化，Then 产出可入库的回归用例"],
    nfr=["Given 单次变异，When 运行，Then <1ms"],
    in_scope=["变异器", "最小化", "回归库"],
    out_scope=["语义层模糊测试"],
    docs=["`docs/research-promql-engine.md` §4 D7"],
    deps=["TSDB-23"], points=3, priority="Medium", sprint="S2",
)


# ---------------------------------------------------------------- EP3 语义
add(
    key="TSDB-27", epic="EP3", kind="Story", title="类型系统与样本种类",
    role="查询引擎开发者",
    want="定义 Scalar/Vector/Matrix/String 与三种样本种类，并能从 AST 推导类型",
    so_that="类型错误在分析期报出，而不是运行到一半才发现",
    background=(
        "旧实现把类型塞在 `Value` 里，边算边判；同一个函数在不同调用点重复检查类型，"
        "错误消息也不一致。调研报告 D2 要求语义决策集中一次。"
    ),
    normal=["Given `sum(x)`，When 推导类型，Then vector", "Given `x[5m]`，When 推导，Then matrix"],
    edge=[
        "Given `scalar(x)`，When 推导，Then scalar；而 `scalar(x[5m:1m])` 是**类型错误**（matrix 不是 instant vector）",
        "Given 直方图样本，When 取种类，Then int/float histogram",
    ],
    error=["Given 未知节点，When 推导，Then 返回 Semantic 错误而不是 panic"],
    nfr=["Given 10k 节点树，When 推导，Then <1ms"],
    in_scope=["类型枚举", "样本种类", "推导规则"],
    out_scope=["类型检查的错误消息润色"],
    docs=["`docs/research-promql-engine.md` §5.1"],
    deps=["TSDB-22"], points=5, priority="Highest", sprint="S2", done=True, commit="6747ec7",
)

add(
    key="TSDB-28", epic="EP3", kind="Story", title="函数签名表（91 项）",
    role="查询引擎开发者",
    want="为全部 91 个函数建立单一声明式签名表，标注是否丢 __name__、直方图约束与实验性",
    so_that="两个后端共用同一份语义定义，不可能各自理解函数",
    background=(
        "目前已实现 53/91 个函数，但丢名规则是靠逐个函数手写实现的；"
        "语料用 73 个用例纠正过一次（`clamp` 等应当丢名）。签名表把这类规则变成数据。"
    ),
    normal=["Given 任一函数，When 查签名，Then 得到参数与返回类型", "Given `rate`，When 查丢名标记，Then 为 true"],
    edge=["Given 实验性函数，When 查签名，Then 标记为需 flag", "Given 直方图入参，When 查约束，Then 标明是否支持"],
    error=["Given 签名表缺项，When 编译，Then 失败（表长断言 91）"],
    nfr=["Given 查表，When 运行，Then 二分查找 ≤7 次比较且无分配（91 项）"],
    in_scope=["91 条签名", "丢名标记", "实验性标记"],
    out_scope=["函数实现（EP5/EP8）"],
    docs=["上游 `promql/parser/functions.go`（2026-12-05 取得）"],
    deps=["TSDB-27"], points=8, priority="Highest", sprint="S3", done=True, commit="1b826b3",
)

add(
    key="TSDB-29", epic="EP3", kind="Story", title="选择器物理时间区间",
    role="查询引擎开发者",
    want="一次性算出一个 selector 需要读取的 `[mint, maxt)`，含 grid/offset/@/subquery",
    so_that="时间语义只在一处表达，后端不再各算一遍",
    background=(
        "今天窗口规则分散在 `hints.rs`、`eval/mod.rs`、`query.rs`、`conformance.rs` 四处；"
        "语料里 `up` 在 14m/15m 的边界对照就是被这种分散咬过一次。"
    ),
    normal=[
        "Given instant 查询 `at 14m` 与 lookback 5m，When 计算区间，Then 左端为开区间",
        "Given range 查询 11 步，When 计算，Then 只读一段连续区间",
    ],
    edge=["Given `offset 5m`，When 计算，Then 参考时刻整体后移", "Given `@ 100`，When 计算，Then 参考时刻固定"],
    error=["Given `@` 超出可表示范围，When 计算，Then Semantic 错误"],
    nfr=["Given 20k selector，When 计算，Then <1ms"],
    in_scope=["窗口/ lookback / offset / @ / subquery", "边界表测试"],
    out_scope=["实际读块（source 层）"],
    docs=["`docs/compatibility.md` §5.3", "上游 `getTimeRangesForSelector`"],
    deps=["TSDB-27"], points=8, priority="Highest", sprint="S3", done=True, commit="1ff2822",
)

add(
    key="TSDB-30", epic="EP3", kind="Story", title="标签规则集中化",
    role="查询引擎开发者",
    want="把丢名集合、重复 label set、absent 标签来源、label_replace 目标名校验集中实现",
    so_that="规则只写一次，两后端与测试引用同一份定义",
    background=(
        "`docs/compatibility.md` §5.2 记录的 6 条规则里有 2 条曾让语料出现 73 例失败；"
        "它们现在散落在各函数实现中，改一处容易漏另一处。"
    ),
    normal=["Given `rate(x[5m])`，When 取结果标签，Then 不含 `__name__`", "Given `last_over_time`，When 取标签，Then 保留名字"],
    edge=["Given `__type__`/`__unit__`，When 丢名，Then 一并丢弃", "Given 序列化重复标签，When 校验，Then Semantic 错误"],
    error=["Given `label_replace` 目标名为 `\\xff`，When 校验，Then 拒绝"],
    nfr=["Given 1k 序列，When 应用规则，Then 开销 <5% 查询时间"],
    in_scope=["规则表", "应用点", "§5.2 六条规则的测试"],
    out_scope=["MetricQL 的 `keep_metric_names` 扩展"],
    docs=["`docs/compatibility.md` §5.2"],
    deps=["TSDB-27"], points=5, priority="Highest", sprint="S3", done=True, commit="1cdd60c",
)

add(
    key="TSDB-31", epic="EP3", kind="Story", title="聚合与分组校验",
    role="查询引擎开发者",
    want="在分析期校验 by/without 的标签合法性、topk/quantile 参数与分组基数上限",
    so_that="明显错误的聚合不会进入执行阶段浪费内存",
    background=(
        "语料里有 `topk(NaN,...)` 这类必须失败的用例；旧实现在执行期才 cast，行为不一致。"
    ),
    normal=["Given `sum by (job) (x)`，When 校验，Then 通过", "Given `topk(5, x)`，When 校验，Then 参数为标量"],
    edge=[
        "Given `topk(NaN, x)`，When 校验，Then Semantic 错误（上游消息 `Parameter value is NaN`）",
        "Given `quantile(1.5, x)`，When 校验，Then **通过** —— 上游返回 +Inf 并告警，不是错误",
    ],
    error=["Given 分组标签不存在，When 校验，Then 通过（允许空分组）但记录提示"],
    nfr=["Given 100 个分组，When 校验，Then <1ms"],
    in_scope=["参数类型与范围", "分组合法性", "基数上限配置"],
    out_scope=["运行时基数控制（TSDB-75）"],
    docs=["`src/eval/aggregate.rs` 现有校验"],
    deps=["TSDB-30"], points=5, priority="Highest", sprint="S4", done=True, commit="6df0f32",
)

add(
    key="TSDB-32", epic="EP3", kind="Story", title="二元算子语义",
    role="查询引擎开发者",
    want="定义 cardinality 匹配、on/ignoring、group_left/right 与 bool 修饰的语义",
    so_that="语料里 308 个二元相关用例有明确实现依据，而不是边写边猜",
    background=(
        "二元与集合算子在当前实现里完全缺失（语料统计：binary operators 308 例）。"
        "这是‘能不能用’的分水岭：没有它，`a / b` 都跑不了。"
    ),
    normal=["Given `a / on(job) b`，When 分析，Then 记录匹配标签", "Given `a > bool 0`，When 分析，Then 结果为 0/1"],
    edge=["Given 一对多匹配且未加 `group_left`，When 分析，Then Semantic 错误", "Given 空向量参与集合运算，When 分析，Then 合法"],
    error=["Given 两侧类型不兼容（vector 与 string），When 分析，Then Semantic 错误"],
    nfr=["Given 10k×10k 序列匹配，When 分析，Then 仅做规则校验，不建索引"],
    in_scope=["匹配规则", "分组修饰", "bool 修饰", "结果标签规则"],
    out_scope=["实际 join 实现（TSDB-47）"],
    docs=["上游 `promql/engine.go` 的 `VectorMatching`"],
    deps=["TSDB-30"], points=5, priority="Highest", sprint="S4", done=True, commit="22c67d4",
)

add(
    key="TSDB-33", epic="EP3", kind="Task", title="语义 golden 测试集",
    role="测试工程师",
    want="把 §5.2/§5.3/§5.4 的每条语义规则写成表驱动测试并输出可读快照",
    so_that="规则变更会被测试抓住，而不是靠人记住",
    background=(
        "这些规则已经用血的代价确认过一次（丢名 73 例、窗口边界 2 例、NaN 排序 2 例），"
        "必须固化，否则重写期间会再犯一次。"
    ),
    normal=["Given 每条规则，When 跑测试，Then 至少一个正例与一个反例"],
    edge=["Given 新增规则，When 提交，Then 未补用例则测试失败"],
    error=["Given 快照与实现不符，When 运行，Then 差异以可读形式输出"],
    nfr=["Given 全量 golden，When 运行，Then <2s"],
    in_scope=["规则表驱动", "快照", "覆盖率检查"],
    out_scope=["性能快照（EP10）"],
    docs=["`docs/compatibility.md` §5.2–5.4"],
    deps=["TSDB-29", "TSDB-30"], points=5, priority="Highest", sprint="S4", done=True, commit="35b84ae",
)


# ---------------------------------------------------------------- EP4 逻辑计划
add(
    key="TSDB-34", epic="EP4", kind="Story", title="LogicalPlan IR 定义",
    role="查询引擎开发者",
    want="定义不含 Arrow/DataFusion 的逻辑 IR，其中窗口与查找是一等算子",
    so_that="两个后端消费同一份描述，‘rate 是什么’只决定一次",
    background=(
        "`prometheus-community/promql-rs` 把 PromQL 直接编成 DataFusion 计划，"
        "结果 `topk`/`quantile`/`count_values`/`scalar` 至今缺失——语义没有落脚点的代价。"
    ),
    normal=["Given `rate(x[5m])`，When 建计划，Then 含 Scan + RangeWindow + Extrapolate 三节点"],
    edge=["Given `sum by (job)`，When 建计划，Then 分组信息在节点上而非标签里", "Given 空计划，When 渲染，Then 明确标记未构建"],
    error=["Given 未知算子，When 构造，Then 编译期穷尽检查报错"],
    nfr=["Given 1k 节点的计划，When 克隆，Then 不复制列数据（仅结构）"],
    in_scope=["节点集", "schema 描述", "渲染接口"],
    out_scope=["优化规则（TSDB-36..38）", "物理算子"],
    docs=["`docs/research-promql-engine.md` §2.3"],
    deps=["TSDB-29"], points=8, priority="Highest", sprint="S4", done=True, commit="27665f6",
)

add(
    key="TSDB-35", epic="EP4", kind="Story", title="AST → LogicalPlan 构建器",
    role="查询引擎开发者",
    want="把分析后的表达式降为逻辑计划，并保持时间语义显式",
    so_that="每种 PromQL 构造都有唯一的计划形态，后端不必再解析 AST",
    background=(
        "这是编译器的中枢：它之前是语法与语义，之后是两个后端。它出错会同时污染两条路径。"
    ),
    normal=["Given 语料任一可解析查询，When 建计划，Then 要么产出计划要么给出明确拒绝"],
    edge=["Given 深层嵌套聚合，When 建计划，Then 节点数线性于 AST 规模"],
    error=["Given 未支持构造，When 建计划，Then 返回 Unsupported 并指明构造名"],
    nfr=["Given 1k 查询批量构建，When 运行，Then <10ms/条"],
    in_scope=["全部已支持构造的降级规则", "拒绝清单"],
    out_scope=["优化", "执行"],
    docs=["`docs/research-promql-engine.md` §2.3"],
    deps=["TSDB-34"], points=8, priority="Highest", sprint="S5", done=True, commit="97ac366",
)

add(
    key="TSDB-36", epic="EP4", kind="Story", title="选择器剪枝与投影裁剪",
    role="平台/存储开发者",
    want="把时间区间下推到 Scan，并只读取结果需要的标签列",
    so_that="高基数查询不再为无关序列与无关标签付出解码成本",
    background=(
        "实测 20k 序列 instant 查询 47.6ms、扫描吞吐 12.5 万序列/s；"
        "对 `{job=\"api\"}` 这类选择器，一半序列可以被剪掉。"
    ),
    normal=["Given `{job=\"api\"}`，When 优化，Then 计划只读一半序列"],
    edge=["Given 选择器只用于过滤而不输出，When 优化，Then 该标签列不进入结果"],
    error=["Given 剪枝导致空结果，When 执行，Then 语义与未剪枝一致"],
    nfr=["Given 20k 序列，When 剪枝生效，Then 序列读取数下降 ≥40% 且总耗时下降"],
    in_scope=["时间下推", "标签投影", "等价性测试"],
    out_scope=["索引级 postings 优化（属于 blockset）"],
    docs=["`docs/performance.md` §5"],
    deps=["TSDB-35"], points=5, priority="High", sprint="S5", done=True, commit="27665f6",
)

add(
    key="TSDB-37", epic="EP4", kind="Story", title="步长网格折叠与常量折叠",
    role="查询引擎开发者",
    want="合并重复 step、折叠纯标量表达式、消除未使用列",
    so_that="`1+2` 不会在 11 个 step 上重复计算，重复网格也不会重复读块",
    background=(
        "语料里 `scalar(foo)`、`quantile(scalar(foo), x)` 这类构造会把标量参数每步重算；"
        "现有实现已经踩过一次（需要 `unwrap_parens` 与标量参数求值），说明这类折叠有价值。"
    ),
    normal=["Given `x + 2*3`，When 优化，Then `2*3` 在计划期求值为 6"],
    edge=["Given 两侧 grid 相同且相邻，When 合并，Then 只读一次"],
    error=["Given 折叠后类型改变，When 校验，Then 报内部错误（不应发生）"],
    nfr=["Given 折叠前后，When 差分测试，Then 结果逐值一致"],
    in_scope=["常量折叠", "网格合并", "列裁剪"],
    out_scope=["CSE（公共子表达式消除）"],
    docs=["`src/eval/aggregate.rs` 的标量参数处理"],
    deps=["TSDB-35"], points=5, priority="High", sprint="S5", done=True, commit="e96bde0",
)

add(
    key="TSDB-38", epic="EP4", kind="Story", title="安全聚合下推",
    role="平台/存储开发者",
    want="把可下推的聚合（单指标、无二元依赖）推到 Scan 之后提前做",
    so_that="宽序列集在进入上层前先被压缩，内存峰值下降",
    background=(
        "实测 `rate(x[1h])` 峰值 27.8 MiB 只为产出 0.5 MiB 结果，窗口物化是内存主因；"
        "尽早聚合是最直接的缓解。"
    ),
    normal=["Given `sum by (job)`，When 优化，Then 聚合标记为可下推并在白名单内"],
    edge=["Given 聚合上游有二元算子，When 优化，Then 不下推"],
    error=["Given 下推后结果偏差，When 差分，Then 视为 bug 并回退该规则"],
    nfr=["Given 关闭下推，When 运行，Then 结果完全一致"],
    in_scope=["下推白名单", "开关", "等价性测试"],
    out_scope=["跨块预聚合（属于存储层物化视图）"],
    docs=["`docs/performance.md` §4.4"],
    deps=["TSDB-35"], points=5, priority="Medium", sprint="S5", done=True, commit="09bd07f",
)

add(
    key="TSDB-39", epic="EP4", kind="Task", title="计划渲染与快照测试",
    role="查询引擎开发者",
    want="把逻辑/物理计划渲染成稳定文本并入库为快照",
    so_that="任何优化器改动都必须显式修改快照并通过评审",
    background=(
        "上游社区项目用 plan-pin 守住计划形状；没有它，优化器会悄悄改变执行方式，"
        "而语料值比对可能仍然通过（值对、计划错）。"
    ),
    normal=["Given 一条查询，When 渲染，Then 输出含节点树与每个 selector 的 `[mint,maxt)`"],
    edge=["Given 新增节点，When 渲染，Then 快照 diff 显示增删"],
    error=["Given 快照缺失，When 运行，Then 生成并提示提交"],
    nfr=["Given 渲染，When 重复运行，Then 字节一致"],
    in_scope=["渲染格式", "快照库", "更新开关"],
    out_scope=["可视化"],
    docs=["`docs/research-promql-engine.md` §4 D7"],
    deps=["TSDB-35"], points=3, priority="High", sprint="S5", done=True, commit="64b43c5",
)


# ---------------------------------------------------------------- EP5 原生运行时
add(
    key="TSDB-40", epic="EP5", kind="Story", title="批格式与流协议",
    role="查询引擎开发者",
    want="定义 RecordBatch 的列约定与流式出口的错误语义",
    so_that="两个后端产出可直接比较的批次，调用方只需消费一个 Stream",
    background=(
        "现有 `sample_adapter.rs` 已定义过一套 schema（633 行），但它是适配器专用；"
        "引入直方图后必须重新设计值列（TSDB-56），否则会再次锁死类型。"
    ),
    normal=["Given 一个 Scan，When 拉取，Then 得到符合约定的批次并带 schema"],
    edge=["Given 空结果，When 拉取，Then 立即结束而不是返回空批"],
    error=["Given 流中途失败，When 消费，Then 错误携带算子上下文并终止流"],
    nfr=["Given 批大小 8192 行，When 传输，Then 零拷贝（Arc 共享）"],
    in_scope=["列约定", "错误语义", "批大小配置"],
    out_scope=["值模型细节（TSDB-56/57）"],
    docs=["`docs/research-promql-engine.md` §4 D3/D4", "`src/schema.rs`"],
    deps=["TSDB-34"], points=5, priority="Highest", sprint="S5", done=True, commit="69f770c",
)

add(
    key="TSDB-41", epic="EP5", kind="Story", title="Scan 算子与分区",
    role="平台/存储开发者",
    want="把 SeriesSource 的序列按哈希分区并转为批流，保证同一序列不跨分区",
    so_that="并行执行不破坏序列完整性，结果与单线程一致",
    background=(
        "现有实现已有 partition 方案与实测（8 分区墙钟 2.4×，因为元数据重走）；"
        "新运行时必须把分区代价算清楚，否则并行是个陷阱。"
    ),
    normal=["Given 20k 序列与 4 分区，When 扫描，Then 每序列只出现在一个分区"],
    edge=["Given 1 分区，When 扫描，Then 吞吐不低于现有 12.5 万序列/s"],
    error=["Given 分区中途取消，When 消费，Then 返回 Cancelled 而非部分结果"],
    nfr=["Given 分区数变化，When 跑语料，Then 结果逐值一致"],
    in_scope=["Scan 算子", "分区策略", "取消传播"],
    out_scope=["索引级并行（blockset 内部）"],
    docs=["`docs/performance.md` §4.2"],
    deps=["TSDB-40"], points=8, priority="Highest", sprint="S6", done=True, commit="2f01471",
)

add(
    key="TSDB-42", epic="EP5", kind="Story", title="InstantLookup 算子",
    role="查询引擎开发者",
    want="实现按 step 取值：lookback 左开右闭、stale 后序列消失",
    so_that="instant 查询的语义与 Prometheus 完全一致",
    background=(
        "语料 `up` 在 14m/15m 的对照用例专门盯这条边界；旧实现因为少一个样本点"
        "（`xN` 语义读错）在 930 个用例上出现过‘无数据’。"
    ),
    normal=["Given 样本在 10m、查询 at 14m、lookback 5m，When 取值，Then 得到该样本"],
    edge=["Given at 15m（恰好 5m 前），When 取值，Then 无结果", "Given stale 标记，When 取值，Then 序列消失"],
    error=["Given lookback 为 0，When 取值，Then Semantic 错误"],
    nfr=["Given 20k 序列 × 11 step，When 执行，Then 不重复读取同一窗口"],
    in_scope=["查找算法", "stale 处理", "边界测试"],
    out_scope=["范围窗口（TSDB-43）"],
    docs=["`docs/compatibility.md` §5.3"],
    deps=["TSDB-41"], points=5, priority="Highest", sprint="S6", done=True, commit="90bbbbd",
)

add(
    key="TSDB-43", epic="EP5", kind="Story", title="RangeWindow 算子",
    role="查询引擎开发者",
    want="实现 `(t-range, t]` 切片、跨 chunk 连续与窗口内 stale 丢弃",
    so_that="`rate(x[5m])` 的窗口与 Prometheus 逐点一致",
    background=(
        "窗口左开右闭是已确认的语义；跨块场景在现有测试里覆盖不足，"
        "而生产数据必然跨块。"
    ),
    normal=["Given 窗口 `[5m]`，When 取值，Then 恰好 5 个点（不含左端）"],
    edge=["Given 序列跨 chunk，When 取窗口，Then 与单块结果一致", "Given 窗口内含 stale，When 取值，Then 标记被丢弃但间隔保留"],
    error=["Given 窗口为负值，When 构造，Then Semantic 错误"],
    nfr=["Given 60 个点/窗口，When 取窗口，Then 单次分配"],
    in_scope=["切片算法", "跨块合并", "stale"],
    out_scope=["子查询窗口（TSDB-59 之后）"],
    docs=["`docs/compatibility.md` §5.3"],
    deps=["TSDB-41"], points=5, priority="Highest", sprint="S6", done=True, commit="3a0ad9a",
)

add(
    key="TSDB-44", epic="EP5", kind="Story", title="外推内核（rate/increase/delta 共用）",
    role="查询引擎开发者",
    want="把 1.1× 阈值、零值夹取与 reset 修正实现为纯函数内核",
    so_that="两个后端调用同一份外推逻辑，不会出现一边对一边错",
    background=(
        "现有 21 条 rate 用例与语料的 100+ 外推用例已把这套规则钉住；"
        "内核化是把它从‘实现细节’变成‘可复用资产’。"
    ),
    normal=["Given 窗口覆盖两端，When 外推，Then 因子为 1"],
    edge=["Given 起点距窗口左端 >1.1 个间隔，When 外推，Then 只补半个间隔", "Given 计数器中途归零，When 外推，Then 加回归零前值"],
    error=["Given 窗口内不足 2 点，When 外推，Then 无结果而非 0"],
    nfr=["Given 纯函数，When 单测，Then 无 I/O 依赖"],
    in_scope=["三个函数共用内核", "直方图分支的接口预留"],
    out_scope=["直方图桶相减（TSDB-59）"],
    docs=["`docs/compatibility.md` §5.4"],
    deps=["TSDB-43"], points=8, priority="Highest", sprint="S6", done=True, commit="0c1fb5f",
)

add(
    key="TSDB-45a", epic="EP5", kind="Story", title="函数内核迁移（现有 53 项）",
    role="查询引擎开发者",
    want="把已实现的 53 个函数迁到新运行时，签名驱动、两后端共用",
    so_that="现有 433 个语料通过用例在重构后仍全部通过",
    background=(
        "当前 53 个函数的实现散在 `eval/functions/`，直接依赖旧 `Value`；"
        "迁移必须保持行为不变，否则等于用重构换回归。"
    ),
    normal=["Given 每个已实现函数，When 调用，Then 结果与旧实现一致"],
    edge=["Given 直方图入参，When 调用只支持浮点的函数，Then 按规则跳过或拒绝"],
    error=["Given 参数类型错，When 调用，Then Semantic 错误"],
    nfr=["Given 语料，When 跑，Then 通过数 ≥433 且 0 回归"],
    in_scope=["53 项迁移", "签名驱动调用", "行为对照"],
    out_scope=["新增 38 项（TSDB-45b）"],
    docs=["`docs/compatibility.md` §2"],
    deps=["TSDB-44"], points=8, priority="Highest", sprint="S7", done=True, commit="38c1f9d",
)

add(
    key="TSDB-45b", epic="EP5", kind="Story", title="函数新增（38 项缺失，已实现 21）",
    role="查询引擎开发者",
    want="补齐 91 项签名中尚未实现的 38 个函数",
    so_that="函数覆盖矩阵达到 91/91，语料不再因‘函数未实现’而跳过",
    background=(
        "差集已算清：日期时间 9 项、`histogram_*` 8 项、`ts_of_*`/首末值 5 项、"
        "`info`/`integral`/`mad_over_time`/`min_of`/`max_of`/`sort_by_label*` 等其余项。"
    ),
    normal=["Given 任务清单中的函数，When 调用，Then 与 Prometheus 逐值一致"],
    edge=["Given 空向量入参，When 调用，Then 返回空向量", "Given NaN 入参，When 调用，Then 按规则传播"],
    error=["Given 未实现参数组合，When 调用，Then Unsupported 并注明"],
    nfr=["Given 单项实现，When 提交，Then 至少一条语料或单测覆盖"],
    in_scope=["38 项实现与测试"],
    out_scope=["MetricsQL 扩展函数"],
    docs=["上游 `promql/parser/functions.go`"],
    deps=["TSDB-45a"], points=8, priority="High",
)

add(
    key="TSDB-46", epic="EP5", kind="Story", title="聚合内核",
    role="查询引擎开发者",
    want="实现 hash 分组与 topk/bottomk/quantile/count_values，含 Kahan 与 NaN 规则",
    so_that="聚合类语料（含极端浮点用例）全部通过",
    background=(
        "已经吃过两次亏：`sum` 不补偿会算错 2+8+1e100-1e100，`avg` 先加后除会在 1e308 溢出；"
        "`quantile` 的 NaN 排序位置反一次就全反。"
    ),
    normal=["Given `sum by (job)`，When 聚合，Then 结果按分组输出"],
    edge=["Given `topk(NaN, x)`，When 聚合，Then Semantic 错误", "Given 直方图样本，When topk，Then 忽略而非报错"],
    error=["Given 分组基数超限，When 聚合，Then Resource 错误"],
    nfr=["Given 20k 序列 2 组，When 聚合，Then 与不聚合耗时差 <15%"],
    in_scope=["分组", "k 选择", "quantile/count_values", "数值稳定性"],
    out_scope=["spill（TSDB-76）"],
    docs=["`docs/compatibility.md` §5.4"],
    deps=["TSDB-42"], points=8, priority="Highest", sprint="S7", done=True, commit="b79a492",
)

add(
    key="TSDB-47", epic="EP5", kind="Story", title="二元与集合算子内核",
    role="查询引擎开发者",
    want="实现算术/比较/and-or-unless、on/ignoring、group 修饰与 bool",
    so_that="`a / b`、`a > 0`、`a unless b` 这类最常用的查询不再被拒绝",
    background=(
        "二元算子是当前 308 个语料用例的整块缺口，也是‘能不能当查询引擎用’的分界线。"
    ),
    normal=["Given `a / on(job) b`，When 执行，Then 按 job 对齐并相除"],
    edge=["Given 一侧为空，When 执行，Then 结果为空而不是报错", "Given `a > bool 0`，When 执行，Then 值为 0/1 且标签保留"],
    error=["Given 未加 `group_left` 的一对多，When 执行，Then Semantic 错误"],
    nfr=["Given 10k×10k 匹配，When 执行，Then 哈希构建一次、探测线性"],
    in_scope=["四类算子", "匹配与修饰", "结果标签规则"],
    out_scope=["直方图二元运算"],
    docs=["`docs/research-promql-engine.md` §5.1"],
    deps=["TSDB-46"], points=8, priority="Highest", sprint="S7", done=True, commit="0c10043",
)

add(
    key="TSDB-48", epic="EP5", kind="Story", title="并行调度与确定性输出",
    role="SRE / 容量负责人",
    want="按分区并行执行，输出按标签排序且两次运行逐字节一致",
    so_that="并发不牺牲可复现性，基准与回归才有意义",
    background=(
        "实测 8 线程吞吐 3.8×（相对单线程），但 P95 是 P50 的 4–5 倍；"
        "确定性与尾延迟都要在设计里解决，而不是事后调。"
    ),
    normal=["Given 8 线程，When 执行，Then 吞吐 ≥3× 单线程"],
    edge=["Given 相同查询两次，When 执行，Then 输出逐字节一致"],
    error=["Given 线程 panic，When 执行，Then 转为 Execution 错误而非进程退出"],
    nfr=["Given 内存预算，When 并行，Then 并行度受预算限制"],
    in_scope=["线程池", "排序输出", "panic 隔离"],
    out_scope=["跨机分布式执行"],
    docs=["`docs/performance.md` §4.1"],
    deps=["TSDB-47"], points=5, priority="High",
)

add(
    key="TSDB-49", epic="EP5", kind="Story", title="结果组装三形态",
    role="查询引擎开发者",
    want="统一组装 instant vector / range matrix / scalar 三种结果并支持序列化",
    so_that="调用方拿到的一致是 Prometheus 的三种形态，而不是内部结构",
    background=(
        "语料比较层需要区分‘gap’与‘空结果’，现有 `Expected` 已表达这点；"
        "新运行时必须产出同样的语义粒度。"
    ),
    normal=["Given instant 查询，When 组装，Then 每个 step 一行"],
    edge=["Given 全空窗口，When 组装，Then 结果为空而非全 gap"],
    error=["Given 形态不匹配，When 序列化，Then Semantic 错误"],
    nfr=["Given 100k 行结果，When 序列化，Then 单次分配"],
    in_scope=["三种形态", "gap 语义", "JSON/表格序列化"],
    out_scope=["Arrow IPC 导出（可选）"],
    docs=["`src/value.rs`"],
    deps=["TSDB-46"], points=3, priority="Highest", sprint="S7", done=True, commit="4817cf8",
)


# ---------------------------------------------------------------- EP6 DataFusion 后端
add(
    key="TSDB-50", epic="EP6", kind="Story", title="LogicalPlan → ExecutionPlan 骨架",
    role="查询引擎开发者",
    want="在 feature 打开时把逻辑 IR 降为 DataFusion 计划，关掉时零依赖",
    so_that="DataFusion 是可选后端，而不是隐藏的必选项",
    background=(
        "当前 `TsdbScanExec` 直接实现 `ExecutionPlan`，导致‘不用 DataFusion’在代码里无法表达；"
        "调研报告 D2 要求后端可替换。"
    ),
    normal=["Given feature 关闭，When 编译，Then 依赖树无 datafusion"],
    edge=["Given feature 打开，When 执行一条 instant 查询，Then 端到端成功"],
    error=["Given 无法降级的节点，When 降级，Then 明确报错而不是回退到原生"],
    nfr=["Given 降级，When 运行，Then 不复制数据批次"],
    in_scope=["骨架", "feature 门控", "Scan 映射"],
    out_scope=["窗口算子映射（TSDB-52）"],
    docs=["`datafusion-physical-plan 56` 的 `ExecutionPlan` 契约"],
    deps=["TSDB-39"], points=8, priority="High",
)

add(
    key="TSDB-51", epic="EP6", kind="Story", title="Scan 表提供者",
    role="查询引擎开发者",
    want="把分区扫描包装成 DataFusion 可识别的表，并暴露行数统计",
    so_that="优化器能基于统计做决策，而不是把我们的 Scan 当黑盒",
    background=(
        "上游做法是 `SelectorTable`；我们的分区扫描已经有明确边界，"
        "接上后能复用 DF 的谓词下推与投影裁剪。"
    ),
    normal=["Given 一条计划，When 渲染 DF 计划，Then 出现我们的 Scan 节点"],
    edge=["Given 统计缺失，When 优化，Then 退化但不报错"],
    error=["Given schema 不一致，When 绑定，Then 明确报错"],
    nfr=["Given 20k 序列，When 扫描，Then 与原生 Scan 吞吐差 <10%"],
    in_scope=["表提供者", "统计信息"],
    out_scope=["自定义索引结构"],
    docs=["`docs/research-promql-engine.md` §3.5"],
    deps=["TSDB-50"], points=5, priority="High",
)

add(
    key="TSDB-52", epic="EP6", kind="Story", title="窗口算子的 DF 表达",
    role="查询引擎开发者",
    want="把 InstantLookup/RangeWindow 以自定义算子接入，并阻止优化器把它们打散",
    so_that="DF 路径的窗口语义与原生路径逐值一致",
    background=(
        "通用优化器不知道 `(t-range, t]` 是左开右闭；一旦被改写为普通列表达式，"
        "边界就会悄悄出错——这类错误在值比对上往往表现为‘偶尔差一个点’。"
    ),
    normal=["Given `rate(x[5m])`，When 降级，Then 计划含窗口算子"],
    edge=["Given 优化器规则集，When 应用，Then 窗口算子未被替换"],
    error=["Given 窗口算子无法表达，When 降级，Then 报错并建议用原生后端"],
    nfr=["Given 两后端，When 同查询，Then 差异 0 值（1e-6 内）"],
    in_scope=["算子接入", "计划守卫", "一致性用例"],
    out_scope=["窗口算子的 DF 内部并行"],
    docs=["`docs/research-promql-engine.md` §3.5"],
    deps=["TSDB-51"], points=8, priority="High",
)

add(
    key="TSDB-53", epic="EP6", kind="Story", title="聚合与二元算子映射",
    role="查询引擎开发者",
    want="把 GroupAggregate/BinaryJoin 映射到 DF 聚合与 join，同时保留标签语义",
    so_that="DF 的优化能力（下推、重排）能用在我们已定义好的语义之上",
    background=(
        "上游项目在这块缺失 `topk`/`quantile`/`count_values`，说明‘映射不上的就缺着’是真实风险；"
        "我们要么映射，要么保留原生实现并在降级时拒绝。"
    ),
    normal=["Given `sum by (job)`，When 降级，Then 结果为 DF 聚合且标签正确"],
    edge=["Given `topk`，When 降级，Then 使用自定义聚合而不是 DF 内置"],
    error=["Given cardinality 校验失败，When 降级，Then 由我们返回 Semantic 错误"],
    nfr=["Given 语料，When 跑 DF 后端，Then 差异 ≤1%"],
    in_scope=["聚合映射", "join 映射", "校验归属"],
    out_scope=["DF 原生 topk 语义"],
    docs=["`docs/parser-decision.md` §3"],
    deps=["TSDB-52"], points=5, priority="High",
)

add(
    key="TSDB-54", epic="EP6", kind="Story", title="内存池与并行接入",
    role="SRE / 容量负责人",
    want="接入 DF 的 MemoryPool/TaskContext，并按内存预算限制并行度",
    so_that="超预算时得到可读错误，而不是 OOM 被内核杀掉",
    background=(
        "实测 `rate(x[1h])` 峰值 27.8 MiB/查询；8 线程并发会把峰值直接乘 8。"
        "DF 已提供 `MemoryPool`/`MemoryConsumer`，复用比自己造更稳。"
    ),
    normal=["Given 内存预算 256MiB，When 执行 20k 序列聚合，Then 不超限"],
    edge=["Given 预算极小，When 执行，Then 触发 Resource 错误并说明算子"],
    error=["Given 池分配失败，When 执行，Then 转为 Resource 而非 panic"],
    nfr=["Given 预算变化，When 并行度调整，Then 吞吐随预算单调"],
    in_scope=["池接入", "预算参数", "并行度联动"],
    out_scope=["spill（由 DF 提供，TSDB-76 验证）"],
    docs=["`datafusion-execution 56` 的 `memory_pool`"],
    deps=["TSDB-53"], points=5, priority="Medium",
)

add(
    key="TSDB-55", epic="EP6", kind="Task", title="后端一致性 harness",
    role="测试工程师",
    want="同一查询在原生与 DF 两条路径执行并逐值比对",
    so_that="‘用哪个后端’永远不影响答案，这是可选后端成立的前提",
    background=(
        "两套实现最容易在边界（空窗口、NaN、直方图、重复标签）分叉；"
        "人工比对不现实，必须机器化。"
    ),
    normal=["Given 全语料，When 双跑，Then 差异样本落盘并归类"],
    edge=["Given 某查询仅原生支持，When 双跑，Then 记为 Expected-unsupported 而非失败"],
    error=["Given 一侧崩溃，When 双跑，Then 记录崩溃点与查询"],
    nfr=["Given 双跑，When CI 执行，Then 耗时 <2× 单跑"],
    in_scope=["双跑框架", "差异分类", "CI 集成"],
    out_scope=["性能对比（EP10）"],
    docs=["`docs/research-promql-engine.md` §4 D2"],
    deps=["TSDB-53"], points=5, priority="Highest",
)

# ---------------------------------------------------------------- EP7 值模型与直方图
add(
    key="TSDB-56", epic="EP7", kind="Spike", title="Arrow 值模型 A/B/C 实测（时间盒 3 天）",
    role="查询引擎开发者",
    want="在同一基准上比较三列判别式、Arrow Union、嵌套 List 三种值表示",
    so_that="直方图与浮点能共存，且不会因为一次选型锁死后续所有算子",
    background=(
        "上游项目因接缝只有 `Float64`，直方图通过率停在 2/876；"
        "这是本项目最重要的一次选型，必须用 20k 序列的实测数据定，而不是偏好。"
    ),
    normal=["Given 三种方案，When 跑 20k 序列 × 5 步聚合，Then 各出一组耗时与内存"],
    edge=["Given 混合样本（浮点+直方图），When 过滤，Then 记录各方案的谓词代价"],
    error=["Given 方案在 DF 中不受支持，When 尝试，Then 记录并排除"],
    nfr=["Given 结论，When 落笔，Then 写入 ADR 并给出放弃理由"],
    in_scope=["三方案原型", "基准", "ADR"],
    out_scope=["正式实现（TSDB-57）"],
    docs=["`docs/research-promql-engine.md` §4 D3"],
    points=5, priority="Highest", sprint="S0",
)

add(
    key="TSDB-57", epic="EP7", kind="Story", title="值模型落地",
    role="查询引擎开发者",
    want="按 ADR 实现值列编码与解码，覆盖 NaN/±Inf/stale 位级保真",
    so_that="直方图与特殊浮点不再被悄悄规范化",
    background=(
        "已有教训：stale 的位模式 `0x7ff0...0002` 一旦被当普通 NaN，序列消失时机会错；"
        "直方图计数一旦走 f64，2^60 会丢精度（已用往返测试验证过）。"
    ),
    normal=["Given 浮点样本，When 往返，Then 位模式不变"],
    edge=["Given stale 样本，When 往返，Then 仍是 stale", "Given 2^60 计数直方图，When 往返，Then 精确"],
    error=["Given 不支持的样本种类，When 编码，Then 明确报错"],
    nfr=["Given 批次编码，When 20k×60，Then 编码开销 <10% 总耗时"],
    in_scope=["编码/解码", "三位保真测试"],
    out_scope=["Float histogram 编码器（TSDB-58 附带）"],
    docs=["`docs/research-promql-engine.md` §4 D3", "`tests/histogram_writer.rs`"],
    deps=["TSDB-56", "TSDB-40"], points=8, priority="Highest",
)

add(
    key="TSDB-58", epic="EP7", kind="Story", title="直方图读取与转换",
    role="平台/存储开发者",
    want="把 int/float 直方图从 chunk 转到批，并保持 spans 与桶对齐",
    so_that="真实 Prometheus 块里的直方图能被正确读出，而不只是自家写入器造的",
    background=(
        "`tests/data/prom-block` 是 Prometheus 真实写出的块（含 int/float 直方图与 stale）；"
        "现有 `sample_adapter` 已能读，但新值模型要求重新对齐。"
    ),
    normal=["Given 真实块，When 读取，Then 每个字段与 Prometheus 一致"],
    edge=["Given 稀疏桶（含零桶空档），When 读取，Then 位置不偏移"],
    error=["Given 不支持的 schema（-53 以外未知），When 读取，Then 明确报错"],
    nfr=["Given 100k 直方图样本，When 读取，Then 不经过 f64 中转"],
    in_scope=["两种直方图", "spans 对齐", "取值范围校验"],
    out_scope=["直方图算术（TSDB-59）"],
    docs=["`src/sample_adapter.rs`", "`tests/histogram.rs`"],
    deps=["TSDB-57"], points=5, priority="High",
)

add(
    key="TSDB-59", epic="EP7", kind="Story", title="直方图运算内核",
    role="查询引擎开发者",
    want="实现直方图的 rate（桶相减+schema 校验）与 sum/count/avg/stddev/stdvar",
    so_that="`histograms.test` 与 `native_histograms.test` 的核心用例可跑",
    background=(
        "数据层已就绪（测试写入器能写 `ENC_HISTOGRAM`，往返 12 项通过），"
        "但求值层仍整体拒绝直方图，这是 514 个跳过用例的主体。"
    ),
    normal=["Given 直方图计数器，When rate，Then 桶按差值计算且 sum 一致"],
    edge=["Given schema 不同，When 相减，Then 明确报错", "Given 空桶，When 聚合，Then 保留桶结构"],
    error=["Given 直方图与浮点混算，When 运算，Then Semantic 错误"],
    nfr=["Given 100 桶 × 60 点窗口，When rate，Then 与 Prometheus 逐桶一致"],
    in_scope=["rate", "五个聚合", "schema 校验"],
    out_scope=["histogram_quantile（TSDB-63）"],
    docs=["`docs/compatibility.md` §5.5"],
    deps=["TSDB-58", "TSDB-44"], points=13, priority="Highest",
)

add(
    key="TSDB-60", epic="EP7", kind="Story", title="直方图结果比较层",
    role="测试工程师",
    want="让语料 harness 支持期望值为 `{{...}}` 的比对",
    so_that="直方图用例从‘跳过’变成真的通过或失败",
    background=(
        "当前比较层只认浮点，导致 514 个用例里有相当一部分即使数据正确也只能跳过；"
        "不解决它，直方图实现无法被验证。"
    ),
    normal=["Given 期望值为直方图，When 比较，Then 逐桶比对并在差异处报桶号"],
    edge=["Given 浮点与直方图混在同一结果，When 比较，Then 分别比对"],
    error=["Given 期望值解析失败，When 比较，Then 报该行位置"],
    nfr=["Given 全量语料，When 跑，Then 跳过数下降且无新增误判"],
    in_scope=["比较实现", "差异定位"],
    out_scope=["直方图运算本身"],
    docs=["`src/conformance.rs` 的 `compare`"],
    deps=["TSDB-57"], points=5, priority="Highest",
)

add(
    key="TSDB-61", epic="EP7", kind="Task", title="stale/NaN/Inf 位级保证测试",
    role="测试工程师",
    want="跨解析、计划、执行、序列化四层验证特殊浮点不被规范化",
    so_that="一次‘stale 被当 NaN’的回归会被立刻抓住",
    background=(
        "这类错误不会报错，只会让序列在错误的时刻消失或出现；"
        "而且它跨四层，任何一层用 `f64::to_string` 中转都会破坏位模式。"
    ),
    normal=["Given stale 样本，When 走完四层，Then 位模式不变"],
    edge=["Given -0.0 与 0.0，When 往返，Then 符号保留"],
    error=["Given 某层丢失位模式，When 测试，Then 指出是哪一层"],
    nfr=["Given 测试，When 运行，Then <1s"],
    in_scope=["四层断言", "失败定位"],
    out_scope=["跨语言序列化"],
    docs=["`src/value.rs`", "`tests/histogram_writer.rs`"],
    deps=["TSDB-57"], points=3, priority="Highest",
)


# ---------------------------------------------------------------- EP8 函数与算子覆盖
add(
    key="TSDB-62", epic="EP8", kind="Story", title="日期时间函数族（9 项）",
    role="数据分析师",
    want="用 `day_of_week()`、`hour()`、`days_in_month()` 等函数按时间维度分析指标",
    so_that="‘周末流量是否更低’这类问题可以在 PromQL 里直接问",
    background=(
        "91 项函数里日期时间占 9 项，全部缺失；它们实现简单但对报表类查询影响很大。"
    ),
    normal=["Given 时间戳 2026-12-06T12:34Z，When `hour()`，Then 返回 12"],
    edge=["Given 2 月与闰年，When `days_in_month()`，Then 分别返回 28/29"],
    error=["Given 负数时间戳（1970 前），When 调用，Then 按 UTC 正确处理"],
    nfr=["Given 逐点计算，When 11 步，Then 无额外分配"],
    in_scope=["9 项实现与测试"],
    out_scope=["时区参数（Prometheus 仅 UTC）"],
    docs=["上游 `promql/parser/functions.go`"],
    deps=["TSDB-45a"], points=5, priority="High",
)

add(
    key="TSDB-63", epic="EP8", kind="Story", title="histogram_* 函数族（8 项）",
    role="数据分析师",
    want="用 `histogram_quantile()`、`histogram_fraction()`、`histogram_count()` 等做分位数分析",
    so_that="延迟分位数这类最常见的 SLO 查询能在本引擎跑",
    background=(
        "语料中 `histogram_quantile` 缺 72 例、`histogram_count/sum` 缺 60 例；"
        "上游社区项目也因同样原因缺 90 例，说明这是直方图落地的最后一公里。"
    ),
    normal=["Given 直方图 rate 结果，When histogram_quantile(0.95)，Then 与 Prometheus 一致"],
    edge=["Given 只有零桶，When 求分位，Then 返回零桶边界", "Given φ<0 或 >1，When 调用，Then NaN"],
    error=["Given 非直方图入参，When 调用，Then Semantic 错误"],
    nfr=["Given 100 桶，When 求分位，Then O(桶数) 且无排序"],
    in_scope=["8 项实现", "桶插值", "边界用例"],
    out_scope=["原生直方图之外的自定义桶优化"],
    docs=["`docs/compatibility.md` §5.5"],
    deps=["TSDB-59"], points=8, priority="Highest",
)

add(
    key="TSDB-64", epic="EP8", kind="Story", title="其余函数（8 项）",
    role="数据分析师",
    want="用 `sort_by_label`、`info`、`min_of`/`max_of`、`mad_over_time` 等函数",
    so_that="常见的排序、元数据关联与离群分析不被迫在客户端做",
    background=(
        "剩余 8 项分散但使用频率不低，其中 `info` 涉及标签关联，是唯一有跨序列语义的一个。"
    ),
    normal=["Given 多序列，When `sort_by_label`，Then 按标签序输出"],
    edge=["Given `info` 无匹配元数据，When 调用，Then 序列原样通过"],
    error=["Given 未实现的参数组合，When 调用，Then Unsupported 并注明"],
    nfr=["Given 10k 序列排序，When 执行，Then O(n log n)"],
    in_scope=["8 项实现与测试"],
    out_scope=["`info` 的元数据存储设计（需要新数据源）"],
    docs=["上游 `promql/parser/functions.go`"],
    deps=["TSDB-45a"], points=5, priority="Medium",
)

add(
    key="TSDB-65", epic="EP8", kind="Story", title="实验语法 flag 四组",
    role="查询引擎开发者",
    want="支持 duration-expr、extended-range-selectors、binop-fill-modifiers、experimental-functions",
    so_that="与 Prometheus 的实验特性对齐，且默认不误开",
    background=(
        "语料里 541 个用例属于 flag-gated；上游把四组 flag 做成显式开关，"
        "我们若默认开启会破坏兼容性声明。"
    ),
    normal=["Given flag 关闭，When 使用实验语法，Then Parse 错误"],
    edge=["Given flag 打开，When 运行实验类语料，Then 可跑并被单独统计"],
    error=["Given 未知 flag 名，When 启用，Then 明确报错"],
    nfr=["Given flag 组合，When 构建，Then 不影响默认路径性能"],
    in_scope=["四组 flag", "语料分组统计"],
    out_scope=["flag 对应的全部引擎实现（按项拆分）"],
    docs=["`docs/research-promql-engine.md` §4 D8"],
    deps=["TSDB-62"], points=5, priority="Medium",
)

add(
    key="TSDB-66", epic="EP8", kind="Task", title="算子覆盖矩阵自动生成",
    role="查询引擎开发者",
    want="生成 91 函数 × 两后端 × 语料用例数的矩阵并纳入 CI",
    so_that="‘哪个函数在哪条路径没实现’一眼可见，而不是靠翻代码",
    background=(
        "现在只有一份手写的 `supported()` 列表；它已经与实际实现脱节过一次"
        "（`avg_over_time` 曾出现在‘不支持’却已实现）。"
    ),
    normal=["Given 代码变更，When 生成矩阵，Then 文档与 CI 断言同步更新"],
    edge=["Given 某函数仅在原生后端实现，When 生成，Then 标为部分支持"],
    error=["Given 签名表与实现不一致，When 生成，Then 失败"],
    nfr=["Given 生成，When 运行，Then <2s"],
    in_scope=["矩阵生成器", "CI 断言", "文档输出"],
    out_scope=["性能矩阵（EP10）"],
    docs=["上游 `promql/parser/functions.go`"],
    deps=["TSDB-63"], points=3, priority="High",
)

# ---------------------------------------------------------------- EP9 一致性
add(
    key="TSDB-67", epic="EP9", kind="Task", title="conformance 拆为独立 crate",
    role="测试工程师",
    want="把 `.test` 解释器（phase 模型）与报告生成拆开，两者都能被独立使用",
    so_that="别的项目也能用我们的语料解释器，而我们能独立测试报告逻辑",
    background=(
        "`src/conformance.rs` 已有 2,092 行，混合了解析、执行与报告三种职责；"
        "它是最有价值的工具资产，应该独立存活。"
    ),
    normal=["Given 拆出的解释器，When 作为依赖引入，Then 可解析并执行 `.test`"],
    edge=["Given 空语料目录，When 运行，Then 明确报错"],
    error=["Given 报告 schema 变更，When 读取旧 JSON，Then 给出迁移提示"],
    nfr=["Given 拆分后，When 编译主 crate，Then 不增加依赖"],
    in_scope=["crate 边界", "报告 schema 版本", "迁移"],
    out_scope=["报告 UI"],
    docs=["`src/conformance.rs`"],
    deps=["TSDB-12"], points=5, priority="Highest", sprint="S3",
)

add(
    key="TSDB-68", epic="EP9", kind="Task", title="报告分类升级",
    role="测试工程师",
    want="报告按 parse/semantic/plan/execution/resource 五级归类，替代字符串前缀",
    so_that="缺口类型可被机器聚合，投入顺序有依据",
    background=(
        "TSDB-14 已给出类别枚举与按类别聚合，报告需要把这套分类贯穿到每个用例与汇总表。"
    ),
    normal=["Given 语料运行，When 生成报告，Then 每类有计数与代表用例"],
    edge=["Given 用例无类别（值不一致），When 聚合，Then 归入 mismatch"],
    error=["Given 未知类别，When 序列化，Then 失败而不是写出非法值"],
    nfr=["Given 报告生成，When 运行，Then <1s 额外开销"],
    in_scope=["类别聚合", "markdown/JSON 输出"],
    out_scope=["历史报告对比工具"],
    docs=["`docs/baseline.md` §1.4"],
    deps=["TSDB-67"], points=3, priority="Highest",
)

add(
    key="TSDB-69", epic="EP9", kind="Story", title="差分 harness（对真 Prometheus）",
    role="测试工程师",
    want="同一查询同时打到本引擎与 Prometheus HTTP，逐值比对",
    so_that="‘我们与 Prometheus 一致’这句话有外部证据，而不只是自家语料",
    background=(
        "官方语料覆盖广但不覆盖真实数据分布与并发；差分测试能抓出语料之外的分歧。"
    ),
    normal=["Given 一组查询与时间范围，When 双跑，Then 输出差异清单"],
    edge=["Given Prometheus 版本不同，When 运行，Then 记录版本并要求显式确认"],
    error=["Given 一侧超时，When 运行，Then 记录并继续其余查询"],
    nfr=["Given 1k 查询，When 运行，Then <10 分钟"],
    in_scope=["harness", "版本记录", "差异渲染"],
    out_scope=["CI 常驻（先手动/定时）"],
    docs=["`docs/research-promql-engine.md` §4 D7"],
    deps=["TSDB-55"], points=8, priority="High",
)

add(
    key="TSDB-70", epic="EP9", kind="Task", title="语料版本与 provenance",
    role="测试工程师",
    want="记录语料 commit、文件哈希与生成时间，写进报告",
    so_that="报告数字可与具体语料版本对应，不会被‘上游变了’悄悄影响",
    background=(
        "语料不入库（Apache-2.0 第三方数据），所以版本必须记录在报告里；"
        "否则两次运行的差异无法归因。"
    ),
    normal=["Given 语料未变，When 两次运行，Then 报告除时间戳外完全一致"],
    edge=["Given 语料变更，When 运行，Then 报告显式标注版本差异"],
    error=["Given 无法读取 commit，When 运行，Then 标注 unknown 而不是伪造"],
    nfr=["Given 记录，When 运行，Then 零额外网络调用"],
    in_scope=["provenance 字段", "哈希计算"],
    out_scope=["语料自动下载"],
    docs=["`docs/compatibility.md` §5.4"],
    deps=["TSDB-67"], points=2, priority="Highest", sprint="S2",
)

add(
    key="TSDB-71", epic="EP9", kind="Task", title="兼容性文档自动生成",
    role="查询引擎开发者",
    want="从语料报告生成 compatibility.md 的支持矩阵与通过率",
    so_that="文档里的数字不会与代码脱节",
    background=(
        "`docs/compatibility.md` 现在靠手写维护，§5 的数字每次改动都要手动同步，"
        "已经出现过一次偏差。"
    ),
    normal=["Given 报告，When 生成，Then 支持矩阵与通过率写入文档"],
    edge=["Given 数字与上次不同，When CI 运行，Then 提示需要更新并失败"],
    error=["Given 报告缺失，When 生成，Then 明确报错"],
    nfr=["Given 生成，When 运行，Then 幂等"],
    in_scope=["生成器", "CI 校验"],
    out_scope=["多语言文档"],
    docs=["`docs/compatibility.md` §5"],
    deps=["TSDB-68"], points=3, priority="High",
)

add(
    key="TSDB-72", epic="EP9", kind="Task", title="property 测试",
    role="测试工程师",
    want="验证时间窗口单调性、offset 等价改写、聚合顺序无关性等性质",
    so_that="语料没覆盖到的组合也有人守",
    background=(
        "语料是枚举式的，无法穷尽参数组合；性质测试能覆盖‘把查询改写为等价形式后结果不变’这类不变式。"
    ),
    normal=["Given 随机查询，When 加 offset 后改写，Then 结果一致"],
    edge=["Given 窗口跨 stale，When 改写，Then 仍一致（或明确不适用）"],
    error=["Given 反例，When 最小化，Then 产出可入库用例"],
    nfr=["Given 每类 1000 次，When 运行，Then <60s"],
    in_scope=["三类性质", "最小化"],
    out_scope=["差分测试（TSDB-69）"],
    docs=["`docs/research-promql-engine.md` §4 D7"],
    deps=["TSDB-42"], points=5, priority="Medium",
)


# ---------------------------------------------------------------- EP10 性能与内存
add(
    key="TSDB-73", epic="EP10", kind="Task", title="分层微基准",
    role="SRE / 容量负责人",
    want="把端到端基准拆成 parse/plan/scan/window/func/agg 六层各自计时",
    so_that="性能回归能定位到层，而不是只知道‘变慢了’",
    background=(
        "现有 6 个 bench 都在端到端层；实测显示瓶颈是每序列固定开销（2.4µs/序列），"
        "但没有分层数据来验证这一点。"
    ),
    normal=["Given 每层，When 跑基准，Then 得到 p50/p95 与吞吐"],
    edge=["Given 单层空输入，When 跑，Then 记录基线开销"],
    error=["Given 基准环境缺 RSS 接口，When 跑，Then 降级为仅耗时"],
    nfr=["Given 全量基准，When 运行，Then <5 分钟"],
    in_scope=["六层基准", "历史曲线入库"],
    out_scope=["跨机对比"],
    docs=["`docs/performance.md` §3"],
    deps=["TSDB-49"], points=5, priority="High",
)

add(
    key="TSDB-74", epic="EP10", kind="Task", title="20k 序列回归基准进 CI",
    role="SRE / 容量负责人",
    want="把 20k 序列 instant ≤30ms 写成 CI 门禁",
    so_that="性能不会在无人察觉时退步",
    background=(
        "当前实测 47.6ms；目标 30ms 来自调研报告 M5 的出口判据。"
        "CI 抖动需要容忍带，否则会成为假警报源。"
    ),
    normal=["Given 基准运行，When 超门限，Then CI 失败并给出对比"],
    edge=["Given 机器较慢，When 运行，Then 按相对基线归一化而不是绝对值"],
    error=["Given 基准无法运行，When CI，Then 明确跳过并记录原因"],
    nfr=["Given 波动，When 连续 5 次，Then 判定阈值 ±15%"],
    in_scope=["门禁脚本", "归一化", "基线存储"],
    out_scope=["云上专用基准机"],
    docs=["`docs/performance.md` §5"],
    deps=["TSDB-73"], points=3, priority="High",
)

add(
    key="TSDB-75", epic="EP10", kind="Story", title="内存核算",
    role="SRE / 容量负责人",
    want="每个算子接入 MemoryConsumer 并在超预算时返回 Resource 错误",
    so_that="大查询失败得可控，而不是把进程拖垮",
    background=(
        "`rate(x[1h])` 峰值 27.8 MiB 换 0.5 MiB 结果，说明窗口物化是主因；"
        "没有算子级核算，任何预算都无法执行。"
    ),
    normal=["Given 预算 128MiB，When 执行大查询，Then 在超限算子处返回 Resource"],
    edge=["Given 预算 0，When 执行，Then 立即拒绝而不是分配"],
    error=["Given 核算失败，When 执行，Then 仍返回结果并标记统计不可用"],
    nfr=["Given 核算开启，When 执行，Then 开销 <2%"],
    in_scope=["算子核算", "预算参数", "错误信息含算子名"],
    out_scope=["spill（TSDB-76）"],
    docs=["`docs/research-promql-engine.md` §4 D6"],
    deps=["TSDB-46"], points=5, priority="High",
)

add(
    key="TSDB-76", epic="EP10", kind="Story", title="spill（聚合与范围窗口）",
    role="SRE / 容量负责人",
    want="超预算时把中间结果落盘并在需要时复读",
    so_that="内存预算不再等于查询规模上限",
    background=(
        "20k 序列 × 11 步聚合在低预算下必然超限；不 spill 就只能拒绝，"
        "对容量规划是硬约束。"
    ),
    normal=["Given 预算极小，When 跑 20k×11 聚合，Then 成功且结果一致"],
    edge=["Given 磁盘满，When spill，Then 返回 Resource 而非 panic"],
    error=["Given 复读失败，When 执行，Then 明确报错并清理临时文件"],
    nfr=["Given spill 与不 spill，When 比较，Then 结果逐值一致"],
    in_scope=["聚合 spill", "窗口 spill", "临时文件管理"],
    out_scope=["分布式 spill"],
    docs=["`docs/research-promql-engine.md` §4 D6"],
    deps=["TSDB-75"], points=8, priority="Medium",
)

add(
    key="TSDB-77", epic="EP10", kind="Task", title="批大小与并行度调优报告",
    role="SRE / 容量负责人",
    want="给出批大小、分区数、内存预算的三维权衡表",
    so_that="部署时有推荐配置，而不是让用户自己试",
    background=(
        "实测批大小在 1k 序列时影响 40%，20k 时只有 5%——说明最优值随基数变化，"
        "需要一张表而不是一个常量。"
    ),
    normal=["Given 三个维度的组合，When 跑基准，Then 输出权衡表"],
    edge=["Given 极端组合（批大小 1），When 跑，Then 标注不可用区间"],
    error=["Given 维度越界，When 跑，Then 拒绝并说明范围"],
    nfr=["Given 报告，When 运行，Then 结论可复现（同一脚本）"],
    in_scope=["三维扫描", "推荐配置"],
    out_scope=["自适应运行时调参"],
    docs=["`docs/performance.md` §4.3"],
    deps=["TSDB-76"], points=3, priority="Low",
)

# ---------------------------------------------------------------- EP11 API 与文档
add(
    key="TSDB-78", epic="EP11", kind="Story", title="稳定库 API",
    role="查询引擎开发者（集成方）",
    want="用 Query/Prepared/Explain/Result 四件套驱动引擎，并拿到结构化错误",
    so_that="集成方不必了解内部节点，也能拿到稳定的编译与执行接口",
    background=(
        "现有 API 是适配器形态（`execute(&Query, &Source)`），无法表达‘准备一次、执行多次’，"
        "也无法在不执行的情况下解释计划。"
    ),
    normal=["Given 一条查询，When 准备并执行，Then 得到结果与统计"],
    edge=["Given 同一 PreparedQuery 执行 100 次，When 运行，Then 不重复规划"],
    error=["Given 取消令牌，When 执行，Then 返回 Cancelled"],
    nfr=["Given API 变更，When 发布，Then 遵循 semver 并提供迁移说明"],
    in_scope=["四件套", "错误类型导出", "示例"],
    out_scope=["HTTP/gRPC 服务"],
    docs=["`docs/research-promql-engine.md` §2.2"],
    deps=["TSDB-55"], points=5, priority="High",
)

add(
    key="TSDB-79", epic="EP11", kind="Story", title="CLI/REPL",
    role="数据分析师",
    want="在命令行里对块目录执行查询，并查看计划与结果表格",
    so_that="不写代码也能验证数据与查询，排查时不用起服务",
    background=(
        "当前验证只能靠写测试或用 conformance 示例；一个 CLI 会让手工排查快一个数量级。"
    ),
    normal=["Given 块目录，When `promql query --dir ... 'rate(x[5m])'`，Then 输出表格"],
    edge=["Given 空结果，When 执行，Then 输出空表头而不是报错"],
    error=["Given 目录无块，When 执行，Then 提示目录无效"],
    nfr=["Given 启动，When 执行单查询，Then <200ms 额外开销"],
    in_scope=["query/explain/format 子命令"],
    out_scope=["交互式补全"],
    docs=["`docs/research-promql-engine.md` §8 M6"],
    deps=["TSDB-78"], points=3, priority="Medium",
)

add(
    key="TSDB-80", epic="EP11", kind="Task", title="explain 输出",
    role="查询引擎开发者",
    want="一条命令看到逻辑计划、物理计划与每个 selector 的 `[mint,maxt)`",
    so_that="排查‘为什么读这么多’有直接证据",
    background=(
        "高基数性能问题八成出在选择器区间或剪枝失效；explain 是这类排查的入口。"
    ),
    normal=["Given 一条查询，When explain，Then 输出三部分"],
    edge=["Given 未优化与已优化，When explain，Then 可对比"],
    error=["Given 计划构建失败，When explain，Then 输出到失败节点为止"],
    nfr=["Given explain，When 运行，Then 不读取任何样本"],
    in_scope=["渲染", "CLI/API 接入"],
    out_scope=["图形化"],
    docs=["`docs/research-promql-engine.md` §2.3"],
    deps=["TSDB-39"], points=3, priority="High",
)

add(
    key="TSDB-81", epic="EP11", kind="Task", title="兼容性声明与发布 checklist",
    role="项目负责人",
    want="一份与语料报告同源的兼容性声明与发布前检查表",
    so_that="对外承诺可被验证，发版不再靠记忆",
    background=(
        "`docs/compatibility.md` 已记录支持面与 6 个分歧；发布 checklist 需要把它变成可勾选的动作。"
    ),
    normal=["Given 发布前，When 跑 checklist，Then 每项有可验证命令"],
    edge=["Given 语料版本变化，When 发布，Then 声明自动更新"],
    error=["Given checklist 未全过，When 发布，Then 阻止"],
    nfr=["Given 声明，When 阅读，Then 5 分钟内能判断‘我的查询能不能用’"],
    in_scope=["声明生成", "checklist", "版本策略"],
    out_scope=["对外 SLA"],
    docs=["`docs/compatibility.md`"],
    deps=["TSDB-71"], points=2, priority="Highest",
)
