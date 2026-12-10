# 发现：instant 行丢了样本时间，`timestamp()` 因此不可能正确

**状态**：已定位，未修（需要一次模型改动，不是一处补丁）
**证据**：`target/wrong.tsv` 里 13 条 `timestamp(...)` 用例，全部同一个根因

## 现象

`at_modifier.test` 里三条相邻的期望，把规则说尽了：

```
eval range from 0 to 60s step 10s timestamp(metric)
 {} 0 10 20 30 40 50 60          ← 值是样本自己的时间

eval range from 0 to 60s step 10s timestamp(metric @ 11)
 {} 10 10 10 10 10 10 10         ← @ 11 选中的样本在 10s，值恒为 10

eval range from 0 to 60s step 10s timestamp(abs(metric @ 11))
 {} 0 10 20 30 40 50 60          ← abs 产出的是"对齐到步长"的新样本
```

第三条是分界线：`abs()` 之后，样本的时间**变成了步长时间**；而在 `abs()` 之前，样本还带着抓取时间。

## 根因

`InstantLookup` 写行时用的是：

```rust
builder.push_float(labels, step, value);   // timestamp = 评估步，样本时间丢失
```

`step` 既当"这条结果属于哪一步"，又当"这个样本是什么时候采的"。两者在 `timestamp()` 面前必须分开，而现在只有一个字段。

所以 `timestamp(metric)` 得到的永远是步长时间（看第三条的期望，正好是它的行为），而正确值应是第二条里的 10。

## 需要的模型改动

一个 instant 行要同时携带两件事：

| 列 | 含义 | 谁需要 |
|---|---|---|
| `step` | 这条结果属于哪一步 | 组装（矩阵的横轴）、`timestamp()` 的返回值定位 |
| `timestamp` | 这个**样本**是什么时候采的 | `timestamp()`、`@` 的语义核对 |

改动点（按依赖顺序）：

1. `batch.rs`：新增 `push_instant_row(labels, step, sample_time, value)`；
2. `lookup.rs`：用新方法写出样本时间（`sample_at` 已经拿到了它，只是丢掉了）；
3. `result.rs`：instant 组装按 `step == at_ms` 选行；矩阵的横轴用 `step`（`Scalar` 等无 step 的行退回 `timestamp`）；
4. `functions.rs`：`Temporal::Timestamp` 读样本时间、以 `step` 输出；`Map`（`abs` 等）**必须**把输出重新对齐到 `step`——这正是第三条期望的由来；
5. 其余算子现在把 `batch.timestamp` 当作"步"用，改为 `batch.step().unwrap_or(timestamp)`。

## 为什么没有顺手改

这不是一处补丁：`step`/`timestamp` 的语义分裂会穿过六个模块，而每个模块的现有测试都断言 `timestamp == step`。改到一半停下，仓库会比现在更糟——半套模型比旧模型更难判断对错。

## 验收标准

改完后这 13 条应全部通过，且不新增回归：

```sh
cargo run --release --example pipeline_probe -- <testdata> | head -6
# 期望：wrong 至少减少 13；pass 相应增加
cargo test --all-targets
```

同时需要三条新单测，对应上面三行期望：样本时间、`@` 固定后的样本时间、`abs()` 之后重新对齐到步长。
