#!/usr/bin/env python3
"""Generates docs/task-backlog.md and docs/task-backlog.csv from one source list."""

import csv
import pathlib
from collections import OrderedDict

EPICS = [
    ("EP1", "Foundations: boundaries, CI guardrails, error taxonomy",
     "把项目从单 crate 适配器改成分层编译器，并用 CI 机械守住依赖方向。",
     "syntax 不依赖 arrow/datafusion；错误分类统一；空后端可编译。"),
    ("EP2", "Syntax front-end: lexer, parser, AST",
     "自研词法/语法与 AST，覆盖 Prometheus 3.x 语法，含位置与错误恢复。",
     "763 条语料表达式解析 ≥99%；上游 parser 测试集通过。"),
    ("EP3", "Semantics: types, labels, time ranges",
     "把散落在求值器里的语义规则收进独立阶段：类型、标签、时间、签名。",
     "规则表逐条有测试；语义错误与解析错误可区分。"),
    ("EP4", "Logical plan and optimizer",
     "定义时间感知的逻辑 IR，并做选择器剪枝、折叠与安全下推。",
     "计划渲染稳定；快照测试守护每一次优化改动。"),
    ("EP5", "Native runtime: vectorized operators",
     "不依赖 DataFusion 的向量化执行：扫描、窗口、外推、函数、聚合、二元算子。",
     "语料通过数不低于现有 433；20k 序列 instant ≤30ms。"),
    ("EP6", "DataFusion backend (optional)",
     "把同一逻辑 IR 降为 ExecutionPlan，复用 DF 的关系优化、并行与内存池。",
     "两后端同语料差异 ≤1%；可一键切换。"),
    ("EP7", "Value model and native histograms",
     "选定能承载 float 与两种直方图的 Arrow 表示，并实现直方图运算与比较。",
     "直方图用例通过率 ≥60%；位级保真测试通过。"),
    ("EP8", "Functions and operators parity",
     "补齐 91 个函数的语义与实现，并维护算子覆盖矩阵。",
     "91/91 有签名；实现在两后端一致。"),
    ("EP9", "Conformance and differential testing",
     "四道门禁：官方语料、差分、计划快照、模糊测试。",
     "每次提交自动跑；报告带语料版本与原因分类。"),
    ("EP10", "Performance and memory",
     "分层基准、内存核算、spill 与批大小调优。",
     "峰值内存 ≤ 结果 20×；spill 可验证。"),
    ("EP11", "Public API, CLI and documentation",
     "稳定库 API、CLI/REPL、explain 与兼容性声明。",
     "对外 API 有 semver 承诺；文档自动生成。"),
]

# key, epic, type, summary, description, [acceptance], points, priority, sprint, labels, deps
ITEMS = [
    # ---------------- EP1 ----------------
    ("TSDB-12", "EP1", "Task", "建立模块骨架与 feature 开关",
     "按 syntax/semantics/plan/runtime/source/backend-datafusion/conformance 建模块，DataFusion 后端置于 feature 之后。",
     ["cargo build 在 --no-default-features 下只剩 syntax+semantics+plan+source",
      "每个模块有 README 说明输入输出与不做什么"], 3, "Highest", "S0", "foundation", []),
    ("TSDB-13", "EP1", "Task", "CI 边界守卫：禁止反向依赖",
     "写一个检查脚本，解析 use 语句，断言 syntax 不引用 arrow/datafusion/tsdb-*，runtime 不引用 datafusion。",
     ["脚本在 CI 中运行，人为加一条违规依赖会失败",
      "违规信息给出行号与建议替代路径"], 2, "Highest", "S0", "foundation,ci", ["TSDB-12"]),
    ("TSDB-14", "EP1", "Task", "统一错误分类",
     "把 Parse/Semantic/Plan/Exec/Resource/Cancel 五类分开，并提供 is_unsupported/is_cancelled 与稳定错误码。",
     ["每类错误有独立 variant 与文档",
      "语料报告能按类别统计，而不是只有一句字符串"], 3, "Highest", "S0", "foundation", ["TSDB-12"]),
    ("TSDB-15", "EP1", "Task", "可观测性骨架",
     "每算子记录耗时、行数、峰值内存，输出结构体供基准与排查使用。",
     ["一次查询可拿到算子级明细",
      "关闭采样时开销 <1%"], 3, "Medium", "S0", "observability", ["TSDB-12"]),
    ("TSDB-16", "EP1", "Spike", "单 crate 模块 vs 多 crate 工作区（时间盒 2 天）",
     "对比编译时长、依赖隔离强度、发布成本，给出建议并记录理由。",
     ["产出一页 ADR，含明确的取舍结论"], 2, "High", "S0", "foundation,spike", []),

    # ---------------- EP2 ----------------
    ("TSDB-17", "EP2", "Story", "词法骨架与 token 集",
     "实现数字、时长、字符串、标识符、标签、运算符、关键字的 token 化，输出带位置区间的 token 流。",
     ["覆盖 PromQL 全部 token 类别，含 DURATION/NUMBER/STRING/LAND/LOR/LUNLESS",
      "非法字符返回位置准确的错误"], 5, "Highest", "S1", "syntax", ["TSDB-14"]),
    ("TSDB-18", "EP2", "Story", "数字与时长字面量",
     "支持 1h30m、20s500ms、hex、Inf/NaN、负指数；时长保留原始文本。",
     ["`20s500ms` 解析为 20500ms，`0x1f` 为 31",
      "时长表达式（1+2)m 在 flag 关闭时报错"], 3, "Highest", "S1", "syntax", ["TSDB-17"]),
    ("TSDB-19", "EP2", "Story", "字符串与转义（Go 语义）",
     "按 Go 规则处理 \\xNN、\\n、`raw`；单引号在默认 flag 下拒绝（与 Prometheus 一致）。",
     ["`\"\\xff\"` 得到 0xFF 字节；单引号字符串报 parse error",
      "`raw` 不转义、可含反引号"], 3, "Highest", "S1", "syntax", ["TSDB-17"]),
    ("TSDB-20", "EP2", "Story", "标签匹配器与 metric name 合成",
     "解析 {k=\"v\"} 四种运算符，裸指标名合成 __name__ 匹配器，保留原始顺序。",
     ["{job=\"api\"} 与 api{job=\"api\"} 产生等价 AST",
      "全空匹配器（如 {job=\"\"}）被拒绝"], 3, "Highest", "S1", "syntax", ["TSDB-17"]),
    ("TSDB-21", "EP2", "Story", "表达式优先级与结合性",
     "实现一元/二元/比较/集合运算符的优先级与右结合幂运算。",
     ["`-1^2`、`1+2*3`、`a or b and c` 的树形与 Prometheus 一致",
      "优先级表有表驱动测试"], 5, "Highest", "S2", "syntax", ["TSDB-20"]),
    ("TSDB-22", "EP2", "Story", "聚合、函数调用、子查询、@/offset 语法",
     "支持 sum by(...) 两种修饰位、topk(k,v)、[5m:1m]、@ start()/end()/数值、offset 顺序。",
     ["by/without 出现在聚合前后两种写法均解析",
      "@ 与 offset 的任意顺序解析出同一 AST"], 5, "Highest", "S2", "syntax", ["TSDB-21"]),
    ("TSDB-23", "EP2", "Story", "位置区间与多错误恢复",
     "每个节点带字节区间；解析失败后继续扫描，返回多个错误。",
     ["错误信息含行列与出错片段",
      "一次输入可返回 ≥2 条独立错误"], 3, "High", "S2", "syntax", ["TSDB-22"]),
    ("TSDB-24", "EP2", "Task", "上游 parser 测试集对照 harness",
     "把 Prometheus `promql/parser` 的语法测试转成 JSON fixture 并逐条比对。",
     ["fixture 记录上游 commit",
      "不一致条目以『我们宽松/我们拒绝』分类"], 5, "Highest", "S1", "syntax,conformance", ["TSDB-22"]),
    ("TSDB-25", "EP2", "Task", "语料 763 条表达式解析门禁",
     "把 target/parser-failures.txt 作为输入，断言解析成功率 ≥99%。",
     ["CI 中失败会阻断",
      "未通过条目输出位置与原因"], 2, "Highest", "S2", "syntax,conformance", ["TSDB-24"]),
    ("TSDB-26", "EP2", "Task", "parser 模糊测试",
     "随机变异语料表达式，断言不 panic、要么解析要么给出位置。",
     ["连续 10 万次变异无 panic",
      "失败样本自动最小化并入库"], 3, "Medium", "S2", "syntax,testing", ["TSDB-23"]),

    # ---------------- EP3 ----------------
    ("TSDB-27", "EP3", "Story", "类型系统与样本种类",
     "定义 Scalar/Vector/Matrix/String 与 float/int-histogram/float-histogram，提供 value_type()。",
     ["每个 AST 节点可推导出类型",
      "类型错误在分析期而非执行期报出"], 5, "Highest", "S2", "semantics", ["TSDB-22"]),
    ("TSDB-28", "EP3", "Story", "函数签名表（91 项）",
     "单一签名表：参数类型、返回类型、是否丢 __name__、直方图约束、是否实验性。",
     ["91 个函数全部有条目，缺项导致编译失败",
      "丢名标记与语料实测一致（rate/last_over_time 等）"], 8, "Highest", "S3", "semantics,functions", ["TSDB-27"]),
    ("TSDB-29", "EP3", "Story", "选择器物理时间区间",
     "按 grid、offset、@、subquery 计算 [mint, maxt)，左开右闭规则集中在一处。",
     ["与 Prometheus `getTimeRangesForSelector` 的边界用例逐条一致",
      "range query 的每个 selector 只读一次"], 8, "Highest", "S3", "semantics,time", ["TSDB-27"]),
    ("TSDB-30", "EP3", "Story", "标签规则集中化",
     "丢名集合、重复 label set 报错、absent 的标签来源、label_replace 的目标名校验。",
     ["`docs/compatibility.md` §5.2 六条规则各有一条测试",
      "规则表可被文档生成器读取"], 5, "Highest", "S3", "semantics,labels", ["TSDB-27"]),
    ("TSDB-31", "EP3", "Story", "聚合与分组校验",
     "by/without 的标签合法性、topk/quantile 的参数、分组基数上限。",
     ["topk(NaN,...) 报错，quantile(φ>1) 报错",
      "基数超限产生 Resource 类错误"], 5, "Highest", "S4", "semantics,aggregate", ["TSDB-30"]),
    ("TSDB-32", "EP3", "Story", "二元算子语义",
     "cardinality（one-to-one/many-to-one）、on/ignoring、group_left/right、bool 修饰。",
     ["两侧标签集的匹配矩阵有表驱动测试",
      "结果标签规则与 Prometheus 一致"], 5, "Highest", "S4", "semantics,binary", ["TSDB-30"]),
    ("TSDB-33", "EP3", "Task", "语义 golden 测试集",
     "把 §5.2/§5.3/§5.4 的规则写成表驱动测试，输出可读快照。",
     ["每条规则至少一个正例与一个反例",
      "新增规则必须同时新增用例"], 5, "Highest", "S4", "semantics,testing", ["TSDB-29", "TSDB-30"]),

    # ---------------- EP4 ----------------
    ("TSDB-34", "EP4", "Story", "LogicalPlan IR 定义",
     "Scan/InstantLookup/RangeWindow/Extrapolate/GroupAggregate/BinaryJoin/LabelRewrite + step grid。",
     ["每个节点有 schema 与语义说明",
      "IR 不依赖 Arrow 与 DataFusion"], 8, "Highest", "S4", "plan", ["TSDB-29"]),
    ("TSDB-35", "EP4", "Story", "AST → LogicalPlan 构建器",
     "把分析后的 AST 降为计划，保持时间语义显式。",
     ["所有语料查询都能产出计划或被明确拒绝",
      "计划节点数与 AST 规模的比值可解释（无隐藏复制）"], 8, "Highest", "S5", "plan", ["TSDB-34"]),
    ("TSDB-36", "EP4", "Story", "选择器剪枝与投影裁剪",
     "时间下推到 Scan、只读需要的标签列、避免整块解码。",
     ["对 {job=\"api\"} 的查询读取序列数下降 ≥40%（20k 数据集）",
      "剪枝前后结果逐值一致"], 5, "High", "S5", "plan,optimizer", ["TSDB-35"]),
    ("TSDB-37", "EP4", "Story", "步长网格折叠与常量折叠",
     "合并相邻 step、折叠纯标量表达式、消除未使用的列。",
     ["常量表达式在计划期求值",
      "折叠后结果不变（差分测试）"], 5, "High", "S5", "plan,optimizer", ["TSDB-35"]),
    ("TSDB-38", "EP4", "Story", "安全聚合下推",
     "把可下推的聚合（单指标、无二元依赖）推到 Scan 之后，其余留给上层。",
     ["下推集合有明确白名单",
      "关闭下推后结果完全一致"], 5, "Medium", "backlog", "plan,optimizer", ["TSDB-35"]),
    ("TSDB-39", "EP4", "Task", "计划渲染与快照测试",
     "逻辑/物理计划渲染为稳定文本，入库为快照。",
     ["优化器规则改动必须修改快照并通过评审",
      "渲染含选择器时间区间与分区数"], 3, "High", "S5", "plan,testing", ["TSDB-35"]),

    # ---------------- EP5 ----------------
    ("TSDB-40", "EP5", "Story", "批格式与流协议",
     "定义 RecordBatch schema 约定（标签、时间、值、id）与 Stream 出口错误语义。",
     ["schema 与 base 表一致且有文档",
      "流中错误可携带算子上下文"], 5, "Highest", "S5", "runtime,arrow", ["TSDB-34"]),
    ("TSDB-41", "EP5", "Story", "Scan 算子与分区",
     "SeriesSource → 批流，按序列哈希分区，保证同序列不跨分区。",
     ["分区数变化不改变结果",
      "20k 序列扫描吞吐 ≥120k 序列/s"], 8, "Highest", "S6", "runtime,scan", ["TSDB-40"]),
    ("TSDB-42", "EP5", "Story", "InstantLookup 算子",
     "实现 lookback（左开右闭）、stale 消失、按 step 取值。",
     ["lookback 边界表逐条通过（含恰好等于 lookback 不可见）",
      "stale 之后的 step 不产生行"], 5, "Highest", "S6", "runtime,time", ["TSDB-41"]),
    ("TSDB-43", "EP5", "Story", "RangeWindow 算子",
     "实现 (t-range, t] 切片、跨 chunk 连续、窗口内 stale 丢弃。",
     ["窗口两端各有一条边界测试",
      "跨块序列的窗口与单块一致"], 5, "Highest", "S6", "runtime,time", ["TSDB-41"]),
    ("TSDB-44", "EP5", "Story", "外推内核（rate/increase/delta 共用）",
     "把 1.1× 阈值、零值夹取、reset 修正实现为共享内核，供两后端调用。",
     ["与现有 21 条 rate 测试一致",
      "内核为纯函数，可单测"], 8, "Highest", "S6", "runtime,functions", ["TSDB-43"]),
    ("TSDB-45a", "EP5", "Story", "函数内核迁移（现有 53 项）",
     "把已实现的函数迁到新运行时，签名驱动、两后端共用实现。",
     ["53 项全部通过原有用例",
      "不再有函数内直接读块"], 8, "Highest", "S7", "runtime,functions", ["TSDB-44", "TSDB-57"]),
    ("TSDB-45b", "EP5", "Story", "函数新增（38 项缺失）",
     "补齐 91 项中的缺口，优先日期时间与 histogram_* 家族。",
     ["算子覆盖矩阵显示 91/91",
      "每项至少一条语料或单测"], 8, "High", "backlog", "runtime,functions", ["TSDB-45a", "TSDB-63"]),
    ("TSDB-46", "EP5", "Story", "聚合内核",
     "hash 分组、topk/bottomk 堆、quantile/count_values，含 Kahan 与 NaN 规则。",
     ["sum/avg 的补偿求和与 1e308 用例通过",
      "topk 忽略直方图样本"], 8, "Highest", "S7", "runtime,aggregate", ["TSDB-42"]),
    ("TSDB-47", "EP5", "Story", "二元与集合算子内核",
     "算术/比较/and-or-unless、on/ignoring、group 修饰、bool。",
     ["语料二元类用例通过率 ≥80%",
      "左侧顺序与标签规则与 Prometheus 一致"], 8, "Highest", "S7", "runtime,binary", ["TSDB-46"]),
    ("TSDB-48", "EP5", "Story", "并行调度与确定性输出",
     "分区并行、按标签排序输出、取消传播。",
     ["8 线程吞吐 ≥3×（相对单线程）",
      "同一查询两次运行输出逐字节一致"], 5, "High", "backlog", "runtime,parallel", ["TSDB-47"]),
    ("TSDB-49", "EP5", "Story", "结果组装三形态",
     "instant vector / range matrix / scalar 的统一组装与序列化。",
     ["三种形态各有一条端到端测试",
      "gap 与空结果可区分"], 3, "Highest", "S7", "runtime", ["TSDB-46"]),

    # ---------------- EP6 ----------------
    ("TSDB-50", "EP6", "Story", "LogicalPlan → ExecutionPlan 骨架",
     "只在 feature 打开时编译；映射 Scan 与最基本的过滤。",
     ["feature 关闭时零 DF 依赖",
      "一条 instant 查询可端到端执行"], 8, "High", "backlog", "backend-df", ["TSDB-39"]),
    ("TSDB-51", "EP6", "Story", "Scan 表提供者",
     "把分区扫描包装成 DataFusion 可识别的表/计划，绑定 schema。",
     ["DF 计划中出现我们的 Scan 节点",
      "统计信息（行数估计）可被优化器使用"], 5, "High", "backlog", "backend-df", ["TSDB-50"]),
    ("TSDB-52", "EP6", "Story", "窗口算子的 DF 表达",
     "InstantLookup/RangeWindow 以自定义算子或 UDF 接入，不被优化器打散。",
     ["窗口语义在 DF 路径与原生路径一致",
      "计划快照显示窗口算子未被拆解"], 8, "High", "backlog", "backend-df", ["TSDB-51"]),
    ("TSDB-53", "EP6", "Story", "聚合与二元算子映射",
     "GroupAggregate/BinaryJoin 映射到 DF 聚合与 join，保持标签语义。",
     ["聚合结果标签与原生一致",
      "二元算子的 cardinality 校验仍由我们完成"], 5, "High", "backlog", "backend-df", ["TSDB-52"]),
    ("TSDB-54", "EP6", "Story", "内存池与并行接入",
     "接入 DF 的 MemoryPool/TaskContext，按内存预算限制并行度。",
     ["超预算触发可读错误而非 OOM",
      "分区数受预算约束"], 5, "Medium", "backlog", "backend-df,memory", ["TSDB-53"]),
    ("TSDB-55", "EP6", "Task", "后端一致性 harness",
     "同一查询在两后端执行，逐值比对（1e-6）。",
     ["语料全量双跑，差异 ≤1%",
      "差异样本自动落盘并归类"], 5, "Highest", "backlog", "backend-df,conformance", ["TSDB-53"]),

    # ---------------- EP7 ----------------
    ("TSDB-56", "EP7", "Spike", "Arrow 值模型 A/B/C 实测（时间盒 3 天）",
     "对 20k 序列 × 5 步的聚合，比较 3 列判别式 / Union / 嵌套 List 的耗时与内存。",
     ["三方案在同一基准上各出一组数字",
      "给出推荐并写入 ADR（含放弃理由）"], 5, "Highest", "S0", "arrow,histogram,spike", []),
    ("TSDB-57", "EP7", "Story", "值模型落地",
     "按 ADR 实现 kind + value + histogram 列的编码与解码，覆盖 NaN/±Inf/stale 位级保真。",
     ["stale 的 0x7ff0...0002 位模式在往返后不变",
      "直方图行不经过 f64"], 8, "Highest", "backlog", "arrow,histogram", ["TSDB-56", "TSDB-40"]),
    ("TSDB-58", "EP7", "Story", "直方图读取与转换",
     "int/float 直方图从 chunk 到批的双向转换，spans 与桶对齐。",
     ["与 tests/data/prom-block 的真实直方图逐字段一致",
      "2^60 计数不变"], 5, "Highest", "backlog", "histogram", ["TSDB-57"]),
    ("TSDB-59", "EP7", "Story", "直方图运算内核",
     "rate（桶相减+schema 校验）、sum/count/avg/stddev/stdvar。",
     ["histograms.test 的 rate/sum 类用例通过",
      "schema 不兼容时报错而非猜测"], 13, "Highest", "backlog", "histogram,functions", ["TSDB-58", "TSDB-44"]),
    ("TSDB-60", "EP7", "Story", "直方图结果比较层",
     "语料 harness 支持期望值为 {{...}} 的比对。",
     ["期望值为直方图的用例从 skip 变为 pass/fail",
      "比较报告能指出哪个桶不同"], 5, "Highest", "backlog", "histogram,conformance", ["TSDB-57"]),
    ("TSDB-61", "EP7", "Task", "stale/NaN/Inf 位级保证测试",
     "跨解析、计划、执行、序列化四层验证特殊浮点不被规范化。",
     ["四层各有断言",
      "出现过一次『把 stale 当普通 NaN』的回归用例"], 3, "Highest", "backlog", "testing,arrow", ["TSDB-57"]),

    # ---------------- EP8 ----------------
    ("TSDB-62", "EP8", "Story", "日期时间函数族（9 项）",
     "day_of_month/week/year、days_in_month、hour、minute、month、year、time、pi。",
     ["与 Prometheus 的 UTC 语义一致",
      "时间戳向下取整规则有测试"], 5, "High", "backlog", "functions", ["TSDB-45a"]),
    ("TSDB-63", "EP8", "Story", "histogram_* 函数族（8 项）",
     "quantile/fraction/count/sum/avg/stddev/stdvar/quantiles。",
     ["histogram_quantile 的插值与边界与上游一致",
      "空桶与单桶边界有测试"], 8, "Highest", "backlog", "functions,histogram", ["TSDB-59"]),
    ("TSDB-64", "EP8", "Story", "其余函数（8 项）",
     "sort_by_label(_desc)、info、min_of、max_of、mad_over_time、integral、double_exponential_smoothing。",
     ["每项有语料或单测",
      "实验性的按 flag 关闭"], 5, "Medium", "backlog", "functions", ["TSDB-45a"]),
    ("TSDB-65", "EP8", "Story", "实验语法 flag 四组",
     "duration-expr、extended-range-selectors、binop-fill-modifiers、experimental-functions。",
     ["flag 关闭时对应语法报错",
      "flag 打开后语料实验类用例可跑"], 5, "Medium", "backlog", "syntax,semantics", ["TSDB-62"]),
    ("TSDB-66", "EP8", "Task", "算子覆盖矩阵自动生成",
     "91 函数 × 两后端 × 语料用例数，生成文档与 CI 断言。",
     ["矩阵随代码变化自动更新",
      "缺实现/不一致会显红"], 3, "High", "backlog", "functions,docs", ["TSDB-63"]),

    # ---------------- EP9 ----------------
    ("TSDB-67", "EP9", "Task", "conformance 拆为独立 crate",
     "把 .test 解释器（phase 模型）与报告生成分开，两者都能独立测试。",
     ["解释器可被外部用作库",
      "报告 JSON schema 有版本号"], 5, "Highest", "S3", "conformance", ["TSDB-12"]),
    ("TSDB-68", "EP9", "Task", "报告分类升级",
     "按 parse/semantic/plan/exec/resource 五级归类，替代单一字符串前缀。",
     ["每类有计数与代表用例",
      "分类变化会在报告中体现"], 3, "Highest", "backlog", "conformance", ["TSDB-67"]),
    ("TSDB-69", "EP9", "Story", "差分 harness（对真 Prometheus）",
     "同一查询同时打到本地引擎与 Prometheus HTTP，逐值比对。",
     ["可配置 Prometheus 版本与语料子集",
      "差异输出查询、期望、实际、位置"], 8, "High", "backlog", "conformance,differential", ["TSDB-55"]),
    ("TSDB-70", "EP9", "Task", "语料版本与 provenance",
     "记录语料 commit、文件哈希、生成时间，写入报告。",
     ["两次运行报告可在语料未变时完全一致",
      "语料变更会让报告显式变化"], 2, "Highest", "S2", "conformance", ["TSDB-67"]),
    ("TSDB-71", "EP9", "Task", "兼容性文档自动生成",
     "从语料报告生成 compatibility.md 的支持矩阵与通过率。",
     ["文档不手写数字",
      "过期的数字会导致 CI 失败"], 3, "High", "backlog", "conformance,docs", ["TSDB-68"]),
    ("TSDB-72", "EP9", "Task", "property 测试",
     "时间窗口单调性、等价查询（offset 改写）、聚合顺序无关性。",
     ["每类至少 3 个性质",
      "失败样本自动最小化"], 5, "Medium", "backlog", "testing", ["TSDB-42"]),

    # ---------------- EP10 ----------------
    ("TSDB-73", "EP10", "Task", "分层微基准",
     "parse/plan/scan/window/func/agg 各层独立基准，替换单一端到端数字。",
     ["每层有 p50/p95 与外部可比口径",
      "基准结果入库为历史曲线"], 5, "High", "backlog", "performance", ["TSDB-49"]),
    ("TSDB-74", "EP10", "Task", "20k 序列回归基准进 CI",
     "把现有 scaling bench 的门限写进 CI（≤30ms instant）。",
     ["超过门限即失败并给出对比",
      "波动容忍 ±15%"], 3, "High", "backlog", "performance,ci", ["TSDB-73"]),
    ("TSDB-75", "EP10", "Story", "内存核算",
     "每算子接入 MemoryConsumer，按预算限制并上报。",
     ["超限产生 Resource 错误",
      "算子级内存可查询"], 5, "High", "backlog", "memory", ["TSDB-46"]),
    ("TSDB-76", "EP10", "Story", "spill（聚合与范围窗口）",
     "超预算时落盘到 DiskManager 并复读，结果保持一致。",
     ["强制低预算跑通 20k×11 步聚合",
      "spill 与不 spill 结果一致"], 8, "Medium", "backlog", "memory", ["TSDB-75"]),
    ("TSDB-77", "EP10", "Task", "批大小与并行度调优报告",
     "给出批大小、分区数、内存预算的三维权衡表。",
     ["报告含推荐配置与拐点",
      "结论可复现"], 3, "Low", "backlog", "performance", ["TSDB-76"]),

    # ---------------- EP11 ----------------
    ("TSDB-78", "EP11", "Story", "稳定库 API",
     "Query/Prepared/Explain/Result 四件套，含错误类型与取消。",
     ["API 有 semver 承诺与迁移指南",
      "示例覆盖 instant/range/scalar"], 5, "High", "backlog", "api", ["TSDB-55"]),
    ("TSDB-79", "EP11", "Story", "CLI/REPL",
     "查询、解释计划、表格输出、从块目录读取。",
     ["`promql query --dir ... 'rate(x[5m])'` 可用",
      "支持 --explain 与 --json"], 3, "Medium", "backlog", "cli", ["TSDB-78"]),
    ("TSDB-80", "EP11", "Task", "explain 输出",
     "逻辑计划、物理计划、选择器区间三者可读。",
     ["explain 输出含每个 selector 的 [mint,maxt)",
      "与计划快照一致"], 3, "High", "backlog", "api,plan", ["TSDB-39"]),
    ("TSDB-81", "EP11", "Task", "兼容性声明与发布 checklist",
     "写明支持矩阵、已知分歧、缺口与版本策略。",
     ["声明与语料报告同源",
      "发布前 checklist 全部勾选"], 2, "Highest", "backlog", "docs,release", ["TSDB-71"]),
]

FIELD_ORDER = [
    "Issue Key", "Issue Type", "Summary", "Epic Name", "Description", "Acceptance Criteria",
    "Priority", "Story Points", "Epic Link", "Epic", "Sprint", "Labels", "Depends On", "Status",
]


def render_markdown() -> str:
    epic_points = OrderedDict((key, 0) for key, *_ in EPICS)
    epic_counts = OrderedDict((key, 0) for key, *_ in EPICS)
    for item in ITEMS:
        epic_points[item[1]] += item[6]
        epic_counts[item[1]] += 1

    sprint_points = OrderedDict()
    sprint_items = OrderedDict()
    for item in ITEMS:
        sprint = item[8]
        sprint_points[sprint] = sprint_points.get(sprint, 0) + item[6]
        sprint_items.setdefault(sprint, []).append(item[0])

    out = []
    add = out.append
    add("# tsdb-promql 任务清单（Jira 最佳实践）\n")
    add("> 生成方式：与 `docs/task-backlog.csv` 同源，改动请改生成器而不是手改表格。")
    add("> 调研依据见 `docs/research-promql-engine.md`。")
    add("> **详细版（用户故事 / 验收标准 / 范围 / 依赖）见 `docs/task-stories.md`**，"
        "同一批事项按执行顺序排列。\n")

    add("## 1. 怎么用这份清单\n")
    add("| 项 | 约定 |")
    add("|---|---|")
    add("| 层级 | Epic → Story / Task / Spike。Story 有验收标准，Task 是工程动作，Spike 有时间盒 |")
    add("| 估算 | Fibonacci：1/2/3/5/8/13 点；1 点 ≈ 半天，13 点须再拆 |")
    add("| 优先级 | Highest（阻塞里程碑）/ High（本里程碑内）/ Medium（可延后一个 Sprint）/ Low |")
    add("| 状态 | Backlog → Ready → In Progress → In Review → Done（导入时统一置 Backlog） |")
    add("| Sprint | S0–S7 为已承诺的两个月窗口；`backlog` 表示尚未排期 |")
    add("| 标签 | 组件名（syntax/semantics/plan/runtime/…）+ 领域名（time/labels/histogram/…） |")
    add("| 依赖 | `Depends On` 列；在 Jira 中应建成 *is blocked by* 链接（见 §5 导入说明） |\n")

    add("### 1.1 Definition of Ready（进入 Sprint 前）\n")
    add("- 有明确的输入与输出（数据结构或可观察行为）；")
    add("- 验收标准可被机器判定（测试、门禁、报告字段）；")
    add("- 依赖项已完成或同 Sprint 内可完成；")
    add("- 估算 ≤13 点，且已识别风险与回退路径。\n")

    add("### 1.2 Definition of Done（每个事项）\n")
    add("- 代码合并到 main，CI 全绿（test / clippy / docs / 边界守卫 / 语料门禁）；")
    add("- 新增或修改的行为有测试，且测试在无网络环境下可跑；")
    add("- 若改变了支持面，`docs/compatibility.md` 或语料报告随之更新；")
    add("- 若改变了性能特征，`docs/performance.md` 有对应数字；")
    add("- 无 TODO 遗留，或遗留项已建 Jira 事项并链接。\n")

    add("## 2. Epic 总览\n")
    add("| Epic | 名称 | 目标 | 出口判据 | 事项 | 点数 |")
    add("|---|---|---|---|---:|---:|")
    for key, name, goal, exit_criteria in EPICS:
        add(f"| {key} | {name} | {goal} | {exit_criteria} | {epic_counts[key]} | {epic_points[key]} |")
    total_points = sum(epic_points.values())
    total_items = sum(epic_counts.values())
    add(f"| **合计** | | | | **{total_items}** | **{total_points}** |\n")

    add("## 3. Sprint 计划\n")
    add("| Sprint | 事项 | 点数 | 里程碑出口 |")
    add("|---|---|---:|---|")
    milestones = {
        "S0": "M0 骨架：边界与 CI 守卫可用",
        "S1": "语法骨架可解析基础查询",
        "S2": "语法完整 + 语料解析门禁",
        "S3": "语义与 conformance crate",
        "S4": "语义 golden + 逻辑 IR",
        "S5": "计划构建 + 剪枝 + 批协议",
        "S6": "扫描/窗口/外推内核",
        "S7": "聚合/二元 + 函数迁移（M2 出口）",
    }
    for sprint in ["S0", "S1", "S2", "S3", "S4", "S5", "S6", "S7"]:
        keys = sprint_items.get(sprint, [])
        add(f"| {sprint} | {', '.join(keys)} | {sprint_points.get(sprint, 0)} | {milestones[sprint]} |")
    backlog_keys = sprint_items.get("backlog", [])
    add(f"| backlog | {len(backlog_keys)} 项（见下） | {sprint_points.get('backlog', 0)} | M3–M6 |\n")
    add(f"已排期点数：**{sum(v for k, v in sprint_points.items() if k != 'backlog')}**；"
        f"未排期点数：**{sprint_points.get('backlog', 0)}**。\n")
    add("> 排期假设：S0–S7 共 8 个双周 Sprint，每 Sprint 24–26 点（一名工程师 + 助手）。")
    add("> 未排期部分不是『以后再说』，而是明确的 M3–M6 工作，排在 S7 之后按同一节奏推进。\n")

    add("## 4. 事项明细\n")
    for key, name, _, _ in EPICS:
        add(f"### {key} · {name}\n")
        add("| Key | 类型 | 摘要 | 验收标准 | 点 | 优先级 | Sprint | 依赖 |")
        add("|---|---|---|---|---:|---|---|---|")
        for item in ITEMS:
            if item[1] != key:
                continue
            k, _, kind, summary, _desc, ac, points, priority, sprint, _labels, deps = item
            ac_text = "<br>".join(f"· {line}" for line in ac)
            dep_text = ", ".join(deps) if deps else "—"
            add(f"| {k} | {kind} | {summary} | {ac_text} | {points} | {priority} | {sprint} | {dep_text} |")
        add("")

    add("## 5. Jira 导入说明\n")
    add("- 用 `docs/task-backlog.csv`，列名已对齐 Jira 的 CSV 导入字段（`Issue Key` 留空则由 Jira 生成，")
    add("  本文件里的 Key 仅用于交叉引用与依赖表达）。")
    add("- `Epic Link` 填 Epic 的 Key；导入时先把 11 个 Epic 建好，或用 `Epic Name` 列建立关联。")
    add("- 依赖：CSV 中的 `Depends On` 不是 Jira 原生列。两种做法：")
    add("  1) 用 Jira 的 *CSV 导入 → 映射字段 → 链接* 功能，把该列映射为 *is blocked by*；")
    add("  2) 导入后用一次性脚本按该列建链接（Key 已稳定，脚本可重复执行）。")
    add("- `Sprint` 列导入为文本字段或映射到已有的 Sprint；未排期事项保持空值即进入 Backlog。")
    add("- 建议给每个 Epic 建一个 Version 或 Component，便于在路线图上按里程碑过滤。\n")

    add("## 6. 与调研报告的对应关系\n")
    add("| 调研结论 | 落地事项 |")
    add("|---|---|")
    add("| D1 自研 Parser/AST | EP2 全部 |")
    add("| D2 单一语义 IR + 两后端 | EP3、EP4、EP6，尤其 TSDB-50、TSDB-55 |")
    add("| D3 值模型待定 | TSDB-56（先 spike）、TSDB-57 |")
    add("| D4 pull 流 + 混合粒度 | TSDB-40、TSDB-48 |")
    add("| D5 时间语义集中 | TSDB-29、TSDB-42、TSDB-43 |")
    add("| D6 先核算后 spill | TSDB-75、TSDB-76 |")
    add("| D7 四道门禁 | EP9 全部 |")
    add("| R9 重建期功能倒退 | S7 出口以「语料通过数不低于 433」判定 |")
    add("")
    return "\n".join(out)


def render_csv() -> str:
    """Two-pass import format: epics first, then stories referencing them.

    Jira assigns keys on import, so the `Epic Link` column carries this document's
    EP keys; the import note explains the remap. `Epic` keeps the same value as
    text so nothing is lost if a team prefers a component-based grouping.
    """
    import io

    stream = io.StringIO()
    writer = csv.DictWriter(stream, fieldnames=FIELD_ORDER, lineterminator="\n")
    writer.writeheader()

    for key, name, goal, exit_criteria in EPICS:
        writer.writerow({
            "Issue Key": "",
            "Issue Type": "Epic",
            "Summary": f"{key}: {name}",
            "Epic Name": f"{key}: {name}",
            "Description": f"{goal}\n\nExit criteria: {exit_criteria}",
            "Acceptance Criteria": exit_criteria,
            "Priority": "",
            "Story Points": "",
            "Epic Link": "",
            "Epic": key,
            "Sprint": "",
            "Labels": "epic",
            "Depends On": "",
            "Status": "Backlog",
        })

    for item in ITEMS:
        key, epic, kind, summary, desc, ac, points, priority, sprint, labels, deps = item
        writer.writerow({
            "Issue Key": "",
            "Issue Type": kind,
            "Summary": f"[{key}] {summary}",
            "Epic Name": "",
            "Description": desc,
            "Acceptance Criteria": "\n".join(f"- {line}" for line in ac),
            "Priority": priority,
            "Story Points": points,
            "Epic Link": epic,
            "Epic": epic,
            "Sprint": "" if sprint == "backlog" else sprint,
            "Labels": labels,
            "Depends On": " ".join(deps),
            "Status": "Backlog",
        })
    return stream.getvalue()


def main() -> None:
    root = pathlib.Path(__file__).resolve().parent.parent
    (root / "docs/task-backlog.md").write_text(render_markdown())
    (root / "docs/task-backlog.csv").write_text(render_csv())
    print("wrote docs/task-backlog.md and docs/task-backlog.csv")
    print("items:", len(ITEMS), "points:", sum(item[6] for item in ITEMS))


if __name__ == "__main__":
    main()
