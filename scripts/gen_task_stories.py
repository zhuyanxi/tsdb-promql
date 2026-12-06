#!/usr/bin/env python3
"""Renders docs/task-stories.md from scripts/stories_data.py.

The document order is the execution order: a topological sort of the dependency
graph, with priority (then key) as the tie-break. Anyone reading top to bottom reads
the order the work can actually be done in.
"""

import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

from stories_data import EPICS, STORIES  # noqa: E402

PRIORITY_RANK = {"Highest": 0, "High": 1, "Medium": 2, "Low": 3}

TEMPLATE_NOTE = """\
每个故事按同一模板写：用户故事 / 背景 / 验收标准（正常、边界、异常、非功能）/ 范围 /
参考资料与依赖。验收标准用 Given–When–Then，且必须能被机器判定：测试、门禁或报告字段。
"""


def execution_order() -> list:
    """Topological order with a documented tie-break."""
    by_key = {story.key: story for story in STORIES}
    missing = {
        dep
        for story in STORIES
        for dep in story.deps
        if dep not in by_key
    }
    if missing:
        raise SystemExit(f"dependencies reference unknown keys: {sorted(missing)}")

    remaining = {story.key: set(story.deps) for story in STORIES}
    ordered = []
    while remaining:
        ready = [key for key, deps in remaining.items() if not deps]
        if not ready:
            raise SystemExit(f"dependency cycle among: {sorted(remaining)}")
        ready.sort(key=lambda key: (PRIORITY_RANK[by_key[key].priority], int(key.split("-")[1].rstrip("ab")), key))
        key = ready[0]
        ordered.append(by_key[key])
        del remaining[key]
        for deps in remaining.values():
            deps.discard(key)
    return ordered


def render_story(index: int, story) -> str:
    out = []
    add = out.append
    add(f"### {index}. {story.key} · {story.title}")
    add("")
    add("| 类型 | Epic | 优先级 | 故事点 | Sprint | 前置依赖 | Done |")
    add("|---|---|---|---:|---|---|---|")
    deps = ", ".join(f"#{dep}" for dep in story.deps) if story.deps else "—"
    if story.done:
        done = "✅ 已完成" + (f"（`{story.commit}`）" if story.commit else "")
    else:
        done = "⬜ 未完成"
    add(
        f"| {story.kind} | {story.epic} | {story.priority} | {story.points} | "
        f"{story.sprint} | {deps} | {done} |"
    )
    add("")
    add("#### 1. 用户故事")
    add("")
    add(f"- **作为**：{story.role}")
    add(f"- **我希望**：{story.want}")
    add(f"- **以便于**：{story.so_that}")
    add("")
    add("#### 2. 背景说明")
    add("")
    add(story.background)
    add("")

    add("#### 3. 验收标准 (Acceptance Criteria)")
    add("")
    box = "[x]" if story.done else "[ ]"
    for label, items in (
        ("正常流程", story.normal),
        ("边界条件", story.edge),
        ("异常与权限", story.error),
        ("非功能要求", story.nfr),
    ):
        for item in items:
            add(f"- {box} **{label}**：{item}")
    add("")

    add("#### 4. 范围界定")
    add("")
    add("**包含 (In Scope)**")
    for item in story.in_scope:
        add(f"- {item}")
    add("")
    add("**不包含 (Out of Scope)**")
    for item in story.out_scope:
        add(f"- {item}")
    add("")

    add("#### 5. 参考资料与依赖")
    add("")
    add("- **UI/原型链接**：本项目为引擎与库，无 UI；对应的可观察产物是测试、基准与报告。")
    if story.docs:
        add("- **关联文档/API**：" + "；".join(story.docs))
    add(
        "- **前置依赖**："
        + (f"需先完成 {', '.join('#' + dep for dep in story.deps)}" if story.deps else "无")
    )
    add("")
    return "\n".join(out)


def main() -> None:
    root = pathlib.Path(__file__).resolve().parent.parent
    ordered = execution_order()
    done = [story for story in ordered if story.done]
    total_points = sum(story.points for story in ordered)
    done_points = sum(story.points for story in done)

    out = []
    add = out.append
    add("# tsdb-promql 详细任务故事（Jira Story 模板）")
    add("")
    add("> 由 `scripts/gen_task_stories.py` 从 `scripts/stories_data.py` 生成；"
        "与 `docs/task-backlog.md`、`docs/task-backlog.csv` 是同一份数据的三种渲染，"
        "本文是详细版。改内容请改数据，不要手改本文。")
    add("> 调研依据：`docs/research-promql-engine.md`。")
    add("")
    add(f"**进度：{len(done)} / {len(ordered)} 个事项已完成（{done_points} / {total_points} 点）。**")
    add("")
    add("## 1. 怎么读这份文档")
    add("")
    add(TEMPLATE_NOTE)
    add("")
    add("| 约定 | 说明 |")
    add("|---|---|")
    add("| 顺序 | 正文按**执行顺序**排列：依赖图拓扑序，同层内 Highest → High → Medium → Low，再按 Key |")
    add("| 角色 | 查询引擎开发者、平台/存储开发者、SRE/容量负责人、数据分析师（终端用户）、测试工程师、项目负责人 |")
    add("| 估算 | Fibonacci 1/2/3/5/8/13；1 点 ≈ 半天，13 点须再拆 |")
    add("| Sprint | S0–S7 为已承诺的八个双周窗口；`backlog` 表示尚未排期（M3–M6） |")
    add("| Done | ✅ 表示验收标准已在 main 上核对通过，并附提交号；⬜ 表示未开始或未验收 |")
    add("| 勾选框 | 已完成事项的验收标准勾选；未完成事项全部留空，避免‘看起来做了’ |")
    add("")
    add("### 1.1 Definition of Ready")
    add("")
    add("- 输入与输出明确（数据结构或可观察行为）；")
    add("- 验收标准可被机器判定；")
    add("- 依赖已完成或同 Sprint 内可完成；")
    add("- 估算 ≤13 点，风险与回退路径已识别。")
    add("")
    add("### 1.2 Definition of Done")
    add("")
    add("- 合并到 main，CI 全绿（test / clippy / rustdoc / 边界守卫 / 语料门禁）；")
    add("- 新增或修改的行为有测试，且测试无需网络；")
    add("- 支持面变化时，`docs/compatibility.md` 或语料报告同步更新；")
    add("- 性能特征变化时，`docs/performance.md` 有对应数字；")
    add("- 无遗留 TODO，或已建 Jira 事项并链接。")
    add("")

    add("## 2. 执行顺序总表")
    add("")
    add("| # | Key | 类型 | 摘要 | 优先级 | 点 | Sprint | 依赖 | Done |")
    add("|---:|---|---|---|---|---:|---|---|---|")
    for index, story in enumerate(ordered, start=1):
        deps = ", ".join(story.deps) if story.deps else "—"
        mark = "✅" if story.done else "⬜"
        add(
            f"| {index} | {story.key} | {story.kind} | {story.title} | {story.priority} | "
            f"{story.points} | {story.sprint} | {deps} | {mark} |"
        )
    add("")

    add("### 2.1 按 Sprint 的负载")
    add("")
    add("| Sprint | 事项 | 点数 |")
    add("|---|---|---:|")
    loads: dict[str, list] = {}
    for story in ordered:
        loads.setdefault(story.sprint, []).append(story)
    for sprint in [f"S{i}" for i in range(8)] + ["backlog"]:
        items = loads.get(sprint, [])
        if not items:
            continue
        add(
            f"| {sprint} | {len(items)} 项：{', '.join(story.key for story in items)} | "
            f"{sum(story.points for story in items)} |"
        )
    add("")

    add("## 3. 故事明细（按执行顺序）")
    add("")
    for index, story in enumerate(ordered, start=1):
        add(render_story(index, story))
    add("---")
    add("")
    add("## 4. 与其它文档的关系")
    add("")
    add("| 文档 | 用途 |")
    add("|---|---|")
    add("| `docs/task-backlog.md` | 汇总视图（Epic 总览 + 事项表 + 导入说明） |")
    add("| `docs/task-backlog.csv` | Jira 导入文件（Epic 行 + 事项行） |")
    add("| `docs/research-promql-engine.md` | 架构、决策 D1–D8、风险 R1–R9 |")
    add("| `docs/compatibility.md` | 支持面与已知分歧（数字由语料报告产生） |")
    add("")

    (root / "docs/task-stories.md").write_text("\n".join(out))
    print(f"wrote docs/task-stories.md: {len(ordered)} stories, {total_points} points, {len(done)} done")


if __name__ == "__main__":
    main()
