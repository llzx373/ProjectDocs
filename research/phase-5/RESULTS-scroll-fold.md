# 阶段五批次 4 成果：滚动 / refollow 合成

> **这份文档是成果。** 批次 3（光标/命中合成）见
> [RESULTS-wrap-fold.md](RESULTS-wrap-fold.md)。
>
> 基线：`12c7131`（批次 3 收尾）。终态：`cargo test --workspace` **1598 passed /
> 0 failed**、`cargo build --release` 零警告。

---

## 0. 一句话

**滚轮 / Page 不再按「显示缓冲行」跳**：折叠 + 软换行时，滚动步长按
`compose_visible_rows` 的**可见段表**算；`refollow` 也用同一张表判断光标可见性
并决定新的 `(top_line, top_seg)`。滚动层仍然只有一个执行点。

---

## 1. 旧问题

| 路径 | 旧行为 | 症状 |
|---|---|---|
| `translate_scroll` 的 `Lines/Page` | `top_screen = folds.screen_of(top_line)`，步长单位是**显示缓冲行** | 软换行开着时一行可能占 3 段，滚一格 3 行实际跳过 9 段；落点 `ToLine` 把 `top_seg` 归零 |
| `refollow` 的可见性 | `visual::Map::row_of` 读 `Viewport.rows`（连续缓冲行） | 光标在折叠可见的续行上时，可能被判成「不可见」或滚到错误的行 |

---

## 2. 滚动：`ToPosition { line, seg }`

`ScrollRequest` 新增：

```rust
ToPosition { line: u64, seg: u32 }
```

`scroll()` 直接把它交给既有的 `jump_to_position` —— 滚动层仍然只有一个
「跳到某行某段」的实现，没有第二条路径。

`translate_scroll_composed` 只在「折叠 + 软换行」时接管：

```text
当前 (top_line, top_seg)
        │
        ├─ Folds::page_targets(top, page_rows + 2)
        ├─ compose_visible_rows(..., wrap)
        ├─ 找到当前段在表里的下标 i
        └─ i ± (n × WHEEL_LINES | p × page_rows)
                │
                └─ 表内 → ToPosition { rows[target].line, rows[target].seg_index }
                   表外 → None（退回旧的「按显示缓冲行」路径）
```

- `ToLine(L)`：被折叠 → `ToPosition { 折叠头, 0 }` + `Span`（状态栏解释）；
  可见 → `ToPosition { L, 0 }`。
- `ToEnd` / 出表 / 没有折叠：原样交给旧路径。
- 没有精确索引时 `jump_to_position` 仍按既有纪律把 `seg` 夹成 `0` ——
  **不假装能定位到段**。

---

## 3. refollow：同一张表的可见性

`composed_follow_target(rows, line, rel, page_rows, top, top_seg)`：

- `composed_row` 找到 `(line, rel)` 落在合成表哪一段（段尾属于下一段，行尾取最后一段）；
- 在屏幕内 → 保持 `(top, top_seg)`；
- 超出底部 → 把光标段滚到**最后一行**（与旧 `row + 1 - page_rows` 一致）；
- 找不到（光标在表外）→ `None`，调用方退回按缓冲行滚。

`refollow` 在借出 `doc` 之前取好 `fold_targets` / `wrap`，借出之后用
`compose_visible_rows` 建表并调用上面的函数。只有折叠 / 只有软换行 / 都没有时
仍走各自原有分支。

---

## 4. 测试

| 位置 | 条数 | 覆盖 |
|---|---:|---|
| `crates/shell/src/scroll/tests.rs` | **1** | `ToPosition` 落在指定折行段（有精确索引） |
| `crates/shell/src/app.rs` | 扩展 | `translate_scroll` 的 `Lines(1)` → `ToPosition{3,1}`；`ToLine` 被折 → 折叠头 + Span；`composed_follow_target` 的三条分支 |
| `crates/conformance/tests/docs.rs` | 扩展 | 代码 / README / SPEC 三处对拍「滚动与 refollow 已合成」 |
| 全部既有测试 | — | 只有折叠 / 只有软换行 / 都没有三条旧路径保留 |

workspace 从 **1597** 到 **1598**。

> **测试口径**：`ToPosition` 的第一版测试没有建索引，`position_of_line` 的
> `exact=false` 会把 `seg` 夹成 0 —— 那不是 bug，是既有纪律。测试改成有索引，
> 断言真实段号。
>
> **全量验证**：`run.ps1 -Verify` 通过 —— **1598 passed / 0 failed**、release
> 零警告、10 项基准硬断言全过、T3 **56,878 µs**（预算 120 ms）。

---

## 5. 如实边界

| 项 | 现状 | 为什么 |
|---|---|---|
| 正文绘制 | `Viewport.rows` 仍是**连续缓冲行**窗口 | 折叠的视觉隐藏/绘制是另一条路径；本批只合成「算哪一行 / 段」 |
| 向上滚出合成表 | 退回旧的「按显示缓冲行」路径，`top_seg = 0` | 合成表从当前顶行起摊；向上再取前一行要另一张表，本批不做 |
| `Page(±1)` 向下出表 | 同上 | 与上一条对称 |
| 非 UTF-8 文档 | 合成表按 `Row.text`（原始字节）切段 | 与批次 3 同一条字节口径；显示解码在 `TextView` 里 |
| 无精确索引 | `ToPosition` 的 `seg` 夹成 0 | 既有 `jump_to_position` 纪律；不把第 3 段画成第 0 段 |
| 每次滚动的读量 | 最坏 `(page_rows + 2) × 64 KiB`，与文件大小无关，但**不保证** ≤128 KiB | 合成表要按每条可见缓冲行切段；典型行很小，滚动基准不含折叠+换行 |

---

## 6. 可复跑

```powershell
cargo test -p projectdocs-shell --bins --offline scroll::tests::to_position
cargo test -p projectdocs-shell --bins --offline app::tests::fold_plus_wrap_composes
cargo test -p projectdocs-conformance --offline
```

手工验收（需要窗口）：

```text
1. Markdown 折起一节 + Alt+Z 打开软换行
2. 滚轮向下：每次按 3 个**可见段**走（不是 3 个缓冲行）
3. 光标放在折叠头下方，按 End / 输入：视口跟随到正确的续行段
```
