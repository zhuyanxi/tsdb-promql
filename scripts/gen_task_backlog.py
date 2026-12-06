#!/usr/bin/env python3
"""Generates docs/task-backlog.md and docs/task-backlog.csv from scripts/stories_data.py.

This used to carry its own item list, which meant the summary and the detailed
stories could disagree. They now read the same data: one source, two renderings.
`docs/task-stories.md` renders the same stories in full; this file renders the
scannable view plus the Jira import file.
"""

import csv
import io
import pathlib
import sys
from collections import OrderedDict

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

from stories_data import EPICS, STORIES  # noqa: E402

# A component label per epic, so the import file still carries something a Jira
# board can filter on. Kept in one place to stay consistent with the epic list.
COMPONENTS = {
    "EP1": "foundation",
    "EP2": "syntax",
    "EP3": "semantics",
    "EP4": "plan",
    "EP5": "runtime",
    "EP6": "backend-datafusion",
    "EP7": "value-model",
    "EP8": "functions",
    "EP9": "conformance",
    "EP10": "performance",
    "EP11": "api",
}

PRIORITY_RANK = {"Highest": 0, "High": 1, "Medium": 2, "Low": 3}

CSV_FIELDS = [
    "Issue Key", "Issue Type", "Summary", "Epic Name", "Description",
    "Acceptance Criteria", "Priority", "Story Points", "Epic Link", "Epic",
    "Sprint", "Labels", "Depends On", "Status",
]


def stories_of(epic: str):
    """Stories of one epic, ordered by key so the table is stable across runs."""
    return sorted(
        (story for story in STORIES if story.epic == epic),
        key=lambda story: int(story.key.split("-")[1].rstrip("ab")),
    )


def acceptance(story) -> list:
    """Every acceptance criterion, in template order, with its category."""
    out = []
    for label, items in (
        ("正常流程", story.normal),
        ("边界条件", story.edge),
        ("异常与权限", story.error),
        ("非功能要求", story.nfr),
    ):
        out.extend(f"{label}: {item}" for item in items)
    return out


def render_markdown() -> str:
    out = []
    add = out.append

    done = [story for story in STORIES if story.done]
    total_points = sum(story.points for story in STORIES)

    add("# tsdb-promql 任务清单（Jira 最佳实践）")
    add("")
    add("> 生成方式：`scripts/gen_task_backlog.py` 从 `scripts/stories_data.py` 渲染，"
        "与 `docs/task-stories.md` 共用同一份数据（改内容请改数据，不要手改表格）。")
    add("> 调研依据见 `docs/research-promql-engine.md`。")
    add("> **详细版（用户故事 / 四类验收标准 / 范围 / 依赖）见 `docs/task-stories.md`**，"
        "本文是汇总视图与 Jira 导入源。")
    add("")
    add(f"**进度：{len(done)} / {len(STORIES)} 个事项已完成"
        f"（{sum(story.points for story in done)} / {total_points} 点）。**")
    add("")

    add("## 1. 怎么用这份清单")
    add("")
    add("| 项 | 约定 |")
    add("|---|---|")
    add("| 层级 | Epic → Story / Task / Spike。Story 有验收标准，Task 是工程动作，Spike 有时间盒 |")
    add("| 估算 | Fibonacci：1/2/3/5/8/13 点；1 点 ≈ 半天，13 点须再拆 |")
    add("| 优先级 | Highest（阻塞里程碑）/ High（本里程碑内）/ Medium（可延后一个 Sprint）/ Low |")
    add("| 状态 | Backlog → Ready → In Progress → In Review → Done；已完成事项在 CSV 中为 Done |")
    add("| Sprint | S0–S7 为已承诺的两个月窗口；`backlog` 表示尚未排期 |")
    add("| 标签 | 每个 Epic 一个组件标签（见 §2）；详细领域标签在故事正文里 |")
    add("| 依赖 | `Depends On` 列；在 Jira 中应建成 *is blocked by* 链接（见 §5） |")
    add("| Done | ✅ 表示验收标准已在 main 上核对通过并附提交号；⬜ 表示未完成 |")
    add("")

    add("### 1.1 Definition of Ready")
    add("")
    add("- 输入与输出明确（数据结构或可观察行为）；")
    add("- 验收标准可被机器判定（测试、门禁、报告字段）；")
    add("- 依赖项已完成或同 Sprint 内可完成；")
    add("- 估算 ≤13 点，且已识别风险与回退路径。")
    add("")
    add("### 1.2 Definition of Done")
    add("")
    add("- 代码合并到 main，CI 全绿（test / clippy / rustdoc / 边界守卫 / 语料门禁）；")
    add("- 新增或修改的行为有测试，且测试在无网络环境下可跑；")
    add("- 若改变了支持面，`docs/compatibility.md` 或语料报告随之更新；")
    add("- 若改变了性能特征，`docs/performance.md` 有对应数字；")
    add("- 无 TODO 遗留，或遗留项已建 Jira 事项并链接。")
    add("")

    add("## 2. Epic 总览")
    add("")
    add("| Epic | 名称 | 组件标签 | 目标 | 出口判据 | 事项 | 点数 | 已完成 |")
    add("|---|---|---|---|---|---:|---:|---:|")
    for epic_key, (name, goal, exit_criteria) in EPICS.items():
        items = stories_of(epic_key)
        points = sum(story.points for story in items)
        finished = sum(1 for story in items if story.done)
        add(
            f"| {epic_key} | {name} | `{COMPONENTS[epic_key]}` | {goal} | {exit_criteria} | "
            f"{len(items)} | {points} | {finished} |"
        )
    add(f"| **合计** | | | | | **{len(STORIES)}** | **{total_points}** | **{len(done)}** |")
    add("")

    add("## 3. Sprint 计划")
    add("")
    add("| Sprint | 事项 | 点数 | 里程碑出口 |")
    add("|---|---|---:|---|")
    milestones = {
        "S0": "M0 骨架：边界守卫与错误分类可用",
        "S1": "语法骨架可解析基础查询",
        "S2": "语法完整 + 语料解析门禁",
        "S3": "语义与 conformance crate",
        "S4": "语义 golden + 逻辑 IR",
        "S5": "计划构建 + 剪枝 + 批协议",
        "S6": "扫描/窗口/外推内核",
        "S7": "聚合/二元 + 函数迁移（M2 出口）",
    }
    by_sprint: OrderedDict = OrderedDict()
    for story in STORIES:
        by_sprint.setdefault(story.sprint, []).append(story)
    for sprint in [f"S{i}" for i in range(8)]:
        items = by_sprint.get(sprint, [])
        if not items:
            continue
        keys = ", ".join(sorted((story.key for story in items),
                                key=lambda key: int(key.split("-")[1].rstrip("ab"))))
        add(f"| {sprint} | {keys} | {sum(story.points for story in items)} | {milestones[sprint]} |")
    backlog = by_sprint.get("backlog", [])
    add(f"| backlog | {len(backlog)} 项（见 §4） | {sum(story.points for story in backlog)} | M3–M6 |")
    add("")
    scheduled = sum(story.points for story in STORIES if story.sprint != "backlog")
    add(f"已排期点数：**{scheduled}**；未排期点数：**{total_points - scheduled}**。")
    add("")
    add("> 排期假设：S0–S7 共 8 个双周 Sprint，每 Sprint 24–26 点（一名工程师 + 助手）。")
    add("> 未排期部分不是『以后再说』，而是明确的 M3–M6 工作，排在 S7 之后按同一节奏推进。")
    add("")

    add("## 4. 事项明细")
    add("")
    add("验收标准原文（四类 Given–When–Then）在 `docs/task-stories.md`；此表只保留可扫描字段。")
    add("")
    for epic_key, (name, _, _) in EPICS.items():
        items = stories_of(epic_key)
        add(f"### {epic_key} · {name}")
        add("")
        add("| Key | 类型 | 摘要 | 优先级 | 点 | Sprint | 依赖 | Done |")
        add("|---|---|---|---|---:|---|---|---|")
        for story in items:
            deps = ", ".join(story.deps) if story.deps else "—"
            mark = "✅" if story.done else "⬜"
            add(
                f"| {story.key} | {story.kind} | {story.title} | {story.priority} | "
                f"{story.points} | {story.sprint} | {deps} | {mark} |"
            )
        add("")

    add("## 5. Jira 导入说明")
    add("")
    add("- 用 `docs/task-backlog.csv`，列名已对齐 Jira 的 CSV 导入字段（`Issue Key` 留空则由 Jira 生成，")
    add("  本文件里的 Key 仅用于交叉引用与依赖表达）。")
    add("- `Epic Link` 填 Epic 的 Key；导入时先把 11 个 Epic 建好，或用 `Epic Name` 列建立关联。")
    add("- 依赖：CSV 中的 `Depends On` 不是 Jira 原生列。两种做法：")
    add("  1) 用 Jira 的 *CSV 导入 → 映射字段 → 链接* 功能，把该列映射为 *is blocked by*；")
    add("  2) 导入后用一次性脚本按该列建链接（Key 已稳定，脚本可重复执行）。")
    add("- `Sprint` 列导入为文本字段或映射到已有 Sprint；未排期事项保持空值即进入 Backlog。")
    add("- `Status` 列对已完成事项写 `Done`，其余写 `Backlog`；若目标 Jira 的工作流没有同名状态，")
    add("  导入前把该列清空，让 Jira 使用默认初始状态。")
    add("- 建议给每个 Epic 建一个 Version 或 Component，便于在路线图上按里程碑过滤。")
    add("")

    add("## 6. 与调研报告的对应关系")
    add("")
    add("| 调研结论 | 落地事项 |")
    add("|---|---|")
    add("| D1 自研 Parser/AST | EP2 全部（TSDB-17 … TSDB-26） |")
    add("| D2 单一语义 IR + 两后端 | EP3、EP4、EP6，尤其 TSDB-34、TSDB-50、TSDB-55 |")
    add("| D3 值模型待定 | TSDB-56（先 spike）、TSDB-57 |")
    add("| D4 pull 流 + 混合粒度 | TSDB-40、TSDB-48 |")
    add("| D5 时间语义集中 | TSDB-29、TSDB-42、TSDB-43 |")
    add("| D6 先核算后 spill | TSDB-75、TSDB-76 |")
    add("| D7 四道门禁 | EP9 全部（TSDB-67 … TSDB-72） |")
    add("| R9 重建期功能倒退 | S7 出口以「语料通过数不低于 433」判定 |")
    add("")
    return "\n".join(out)


def render_csv() -> str:
    """Two-pass import format: epics first, then stories referencing them."""
    stream = io.StringIO()
    writer = csv.DictWriter(stream, fieldnames=CSV_FIELDS, lineterminator="\n")
    writer.writeheader()

    for epic_key, (name, goal, exit_criteria) in EPICS.items():
        writer.writerow({
            "Issue Key": "",
            "Issue Type": "Epic",
            "Summary": f"{epic_key}: {name}",
            "Epic Name": f"{epic_key}: {name}",
            "Description": f"{goal}\n\nExit criteria: {exit_criteria}",
            "Acceptance Criteria": exit_criteria,
            "Priority": "",
            "Story Points": "",
            "Epic Link": "",
            "Epic": epic_key,
            "Sprint": "",
            "Labels": f"epic,{COMPONENTS[epic_key]}",
            "Depends On": "",
            "Status": "",
        })

    for story in STORIES:
        labels = [COMPONENTS[story.epic]]
        if story.kind == "Spike":
            labels.append("spike")
        if story.done:
            labels.append("done")
        writer.writerow({
            "Issue Key": "",
            "Issue Type": story.kind,
            "Summary": f"[{story.key}] {story.title}",
            "Epic Name": "",
            "Description": (
                f"{story.background}\n\n"
                f"As {story.role}, I want {story.want}, so that {story.so_that}."
            ),
            "Acceptance Criteria": "\n".join(f"- {line}" for line in acceptance(story)),
            "Priority": story.priority,
            "Story Points": story.points,
            "Epic Link": story.epic,
            "Epic": story.epic,
            "Sprint": "" if story.sprint == "backlog" else story.sprint,
            "Labels": ",".join(labels),
            "Depends On": " ".join(story.deps),
            "Status": "Done" if story.done else "Backlog",
        })
    return stream.getvalue()


def main() -> None:
    root = pathlib.Path(__file__).resolve().parent.parent
    (root / "docs/task-backlog.md").write_text(render_markdown())
    (root / "docs/task-backlog.csv").write_text(render_csv())
    done = sum(1 for story in STORIES if story.done)
    print(
        f"wrote docs/task-backlog.md and docs/task-backlog.csv: "
        f"{len(STORIES)} items, {sum(story.points for story in STORIES)} points, {done} done"
    )


if __name__ == "__main__":
    main()
