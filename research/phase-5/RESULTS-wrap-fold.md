# 阶段五批次 3 成果：软换行 × 折叠合成

> **这份文档是成果。** 批次 1 见 [RESULTS-regex.md](RESULTS-regex.md)，批次 2 见
> [RESULTS-multicursor.md](RESULTS-multicursor.md)。
>
> **后续（批次 4）**：滚动与 `refollow` 已合成，见
> [RESULTS-scroll-fold.md](RESULTS-scroll-fold.md)；本文 §5 的「滚动/跟随仍未合成」
> 边界已作废，只剩「正文绘制」仍是连续窗口。
>
> 基线：`d6acf9d`（批次 2 收尾）。终态：`cargo test --workspace` **1597 passed /
> 0 failed**、`cargo build --release` 零警告。

---

## 0. 一句话

**两张映射表合成了**：折叠给出「这一屏有哪些缓冲行」，软换行给出「一个缓冲行占
几个视觉行」；`compose_visible_rows` 把它们展开成一张**可见段表**，光标上下移动
与鼠标命中都读它。被折叠的行不出现，一条折成三段的行按三个屏幕行参与 ↓/↑。

---

## 1. 问题：两张表各自都对，一起用就错

| 状态 | 旧路径 | 症状 |
|---|---|---|
| 只有折叠 | `Page::Visible(可见缓冲行)` | 正常 |
| 只有软换行 | `Page::Visual(视口视觉行)` | 正常 |
| **折叠 + 软换行** | 旧代码优先 `Page::Visible` | ↓ 把一条折成三段的可见行当成**一行**，一次跳过三段；点击也只按「一行一段」映射 |

旧 README 的「不能干什么」写的就是这条边界。

---

## 2. 合成：`compose_visible_rows`

```text
Folds::page_targets(top, n)  ──▶ [缓冲行 0, 缓冲行 2, 缓冲行 3, …]
                                      │  每行按 wrap 列宽切段
                                      ▼
visual::compose_visible_rows ──▶ [VisualRow { line, seg_start, seg_end,
                                             start_col, columns }, …]
```

- 输入是**已经跳过折叠块**的可见缓冲行（`page_targets`），所以隐藏行从源头就不在表里；
- 每行用 `projectdocs_text::wrap_segments` 切段；
- 每段用 `layout_line(seg, 0, …)` **真排一遍**算列数 —— Tab 在续行从 0 重算，
  与 `TextView` 的排版同一条规则；`start_col` 是前面各段列数之和；
- 输出与 `caret::VisualRow` 完全同构，于是 `move_caret` 的纵向算法**一行没改**。

`caret_page_now` 的新优先级：

```text
折叠 + 软换行 → Page::Visual(compose_visible_rows(...))
折叠          → Page::Visible(page_targets)
软换行        → Page::Visual(视口视觉行)
都没有        → Page::Contiguous
```

---

## 3. 接线

| 入口 | 改动 |
|---|---|
| `↑` / `↓` / `PageUp` / `PageDown` | `caret_page_now` 给出合成表；`move_caret` 的 `visual_position_of` / `visual_goal_of` 直接消费 |
| `Ctrl+Alt+↑/↓` 加光标 | 与移动共用同一个 `page`（`apply_edit` 的 `page` 计算扩展到这两个键） |
| 鼠标单击 / 双击 / 三击 / 拖动 | `hit_folded_wrap`：屏幕行 → 合成表的第 k 段 → `Row::offset_in(seg_start, seg_end, 段内列)` → 字节；词/行粒度再扩成选区 |
| 列选择 `Alt+拖动` | 使用字符粒度的合成命中拿锚点/头 |
| 绘制 | **本批不改** `Viewport.rows` 的构造；合成表只服务光标与命中 |

`hit_current` 是鼠标的三条互斥分派：折叠+软换行 → `hit_folded_wrap`；只有折叠 →
旧的 `plane + 单行网格`；只有软换行 / 都没有 → `hit_test_in`。

---

## 4. 测试

| 位置 | 条数 | 覆盖 |
|---|---:|---|
| `crates/shell/src/visual/tests.rs` | **2** | 合成表跳过折叠行、按 3 列展开；`move_caret` 在合成表上 ↓/↑ 保段内列 |
| `crates/shell/src/app.rs` | **2** | `caret_page_now` 在真实 `WindowRun` 上给出 `Page::Visual`；`hit_folded_wrap` 把 4 个屏幕行映射到正确的字节 |
| `crates/conformance/tests/docs.rs` | **1** | 代码 / README / SPEC 三处对拍「已合成」 |
| 全部既有测试 | — | 只有折叠 / 只有软换行 / 都没有三条旧路径全部保留 |

workspace 从 **1592** 到 **1597**（+5）。

> **测试并行**：两条 app 测试都持有 `outline::outline_reads_lock` —— 它们会调
> `outline::read_file`，而 `OUTLINE_READS` 是进程级计数器；不拿锁就会和启动路径
> 那条「为大纲读了 0 次」的断言抢跑（第一次 `-Verify` 抓到的并行干扰，不是产品 bug）。

---

## 5. 如实边界

> **批次 4 更新**：下表前两行（滚动步长 / `refollow` 可见性）已由批次 4 合成；
> 现在只剩「正文绘制」仍是连续缓冲行窗口。

| 项 | 现状 | 为什么 |
|---|---|---|
| 滚动步长（滚轮 / Page） | 仍按折叠的**显示行**算，不按合成段 | `translate_scroll` 的输入是「显示行」；把 wrap 段数接进去要另一张滚动表，本批未做 |
| `refollow` 的可见性判断 | 仍读 `Viewport.rows`（连续缓冲行窗口） | 与绘制同一条旧路径；本批只改「谁算下一行」与「点在哪」 |
| 正文绘制 | `Viewport.rows` 仍是连续缓冲行窗口 | 合成表不参与绘制构造；折叠的视觉隐藏/绘制是另一条路径 |
| 非 UTF-8 文档 | 合成表按 `Row.text`（原始字节）切段 | 光标/字节口径本来就是字节；非 UTF-8 的显示解码在 `TextView` 里，合成表不重复解码 |
| 性能 | 每次纵向移动读 ≤ `page_rows + 2` 行、每行 ≤ 64 KiB | 与「按键成本与文件大小无关」同一条上界；没有新增全文读取 |

**没有新增真 bug。** 测试过程中确认了一个**既有鼠标语义**：`offset_at_column`
对窄字符的列 0 会落到字符**之后**（`adv/2 == 0`）。点击测试按这个既有语义写，
而不是为了测试好看去改鼠标行为。

---

## 6. 可复跑

```powershell
cargo test -p projectdocs-shell --bins --offline visual::tests
cargo test -p projectdocs-shell --bins --offline app::tests::fold_plus_wrap
```

手工验收（需要窗口）：

```text
1. 打开一个 Markdown 文件，Ctrl+Shift+O 打开大纲，折起一节
2. Alt+Z 打开软换行（或 --wrap-columns 40）
3. 光标放在折叠头下一行，连按 ↓：跳过被折的正文，按续行逐段走
4. 点击折叠头之后的可见行：落点与屏幕上的字对齐
```
