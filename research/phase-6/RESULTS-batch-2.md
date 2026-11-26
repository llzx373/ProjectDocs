# 阶段六批次 2 成果 —— 多标签页迁入标题行（FR-8.3 / 8.3a）

**日期**：2026-11-26
**范围**：`--chrome=modern` 的标题行现在是完整的标签条：关闭格、中键、
`Ctrl+1…9`、标签右键菜单、溢出列表、单文档活动标题单元。
**结论**：标签左缘在 `1 → 2 → 1` 之间不跳；关闭格只对活动 / hover 的标签
出现且可点；右键菜单的「复制 / 关闭」作用于**右键那个标签**，不是当前标签。

---

## 1. 逐条验收

| # | 判据 | 证据 |
|---|---|---|
| 8.3.1 | 单文档不分配槽位 | `layout_in_active(n=1)` 返回空布局；`modern_layout_has_no_slot_for_a_single_document_but_has_a_close_cell` |
| 8.3.2 | 等宽 72–220、间隙 2、边距 | 既有 `tabbar` 单测（本批未改宽度算法） |
| 8.3.3 | 活动标签底色 | 像素测试既有 + 本批修正「滚动窗口下 active > slots.len() 时找不到活动槽」的 `slot_i = active - first` |
| 8.3.4 | 左侧脏标记固定格 | 既有 `TAB_DIRTY_SLOT` |
| 8.3.5 | 右侧 16 px 关闭格，活动 / hover 才显示 | `close` 向量 + `hit_test_with`；`close_cells_are_only_hit_for_active_or_hovered_tabs`；像素截图 `tab-hover-close.png` |
| 8.3.6 | 点关闭格 = 走未保存确认链 | `request_close_tab_at`；单测 `closing_a_non_active_tab_keeps_the_active_document` |
| 8.3.7 | 中键关标签 | `WM_MBUTTONDOWN` → `MiddleClick`；截图 `tab-middle-click.png`（三项关中间后剩 a/c） |
| 8.3.8 | 双击标签不关 | 双击仍只走 `activate_document`（切换幂等），没有关闭分支 |
| 8.3.9 | 标签右键菜单 | `TAB_CONTEXT_MENU` + 复用 `PopupLayout`；截图 `tab-context-menu.png`；三个菜单项 |
| 8.3.10 | 活动标签始终可见 | `the_active_tab_is_always_inside_the_scrolled_window` 三宽度 × 三活动下标 |
| 8.3.11 | 溢出钮 + 标签列表 | `overflow_rect` → `TAB_LIST_MENU`；截图 `tab-overflow-list.png`；列表项 = 文件名 + `●`（活动 / 脏） |
| 8.3.12 | `Ctrl+1…9` | `key_ops` 单测 `ctrl_digits_activate_the_nth_tab_and_nine_means_last`；`ActivateTab` 在 `run_op` 解析 `usize::MAX` |
| 8.3.13 | 打不开的标签保留标记 | 既有 `refresh_tabs` 行为未改 |
| 8.3a.1 | 单文档无槽位 / 无溢出 | 同上 |
| 8.3a.2 | 活动标题单元，左缘与多文档第一个标签同 x | 像素测试 `single_title_unit_does_not_jump_when_a_second_tab_opens` |
| 8.3a.3 | 单文档关闭格与多文档活动关闭格同 x | 同一像素测试 + `single_close_rect`（按「两个标签时第一个槽宽」算） |
| 8.3a.4 | 复用标签绘制 | `draw_tab_close_cell` / 同一 `draw_tab_strip` 路径（单文档仍单独铺满底，但格子/文字/关闭格共用 helper） |
| 8.3a.5 | 单文档 `Ctrl+1/9/Tab` 无动作 | `ActivateTab` 在目标 == 当前时直接返回；`cycle_tab` 既有 `len <= 1` 判据 |
| 8.3a.6 | 单文档无右键 / 溢出 | `open_tab_context` 的布局没有槽位 → 不打开；`has_overflow` 判 `n_docs > 1` |
| 8.3a.7 | `1 → 2 → 1` 标题不跳 | 上述像素测试 |

---

## 2. 真窗口取证（192 DPI，1024×640）

| 截图 | 断言 |
|---|---|
| `data/shots/tabs-close-active.png` | 三个标签；活动标签右侧有 `×` |
| `data/shots/tab-hover-close.png` | hover 非活动 a 后，a 的关闭格出现；活动 c 仍有关闭格 |
| `data/shots/tab-context-menu.png` | 右键标签 b：`关闭标签 Ctrl+W / 复制文件名 / 复制完整路径` |
| `data/shots/tab-middle-click.png` | 中键标签 b 后只剩 a / c，活动仍是 c |
| `data/shots/tab-overflow-list.png` | 640 px 宽、20 个标签：两个槽位 + `▾`；列表按可用高度显示末尾 12 项，活动 `f20` 带 `●` |
| `data/shots/single-title-close.png` | 单文档：`hello.md` + 靠左的关闭格（不贴窗口右边） |

---

## 3. 本批的取舍 / 边界

| 项 | 说明 |
|---|---|
| 溢出列表只显示末尾 N 项 | 窗口高度装不下 20 项，且 PLAN §6 明确不做滚动菜单。实现取「活动标签在末尾」的窗口，前面的标签用 `Ctrl+1…8` 直达。没有画「…」分隔——这是下一批可以补的视觉提示 |
| 单文档关闭格 | 最后一个标签不可关（I1），点击后状态栏提示「这是最后一个标签」；关闭格仍显示，因为它是标签的固定结构 |
| 经典模式 | `--chrome=classic` 的标签绘制一行未改，也没有关闭格（本批只改 modern 标题行） |
| 脏标签中键 | 先切到目标标签再走未保存确认面板；用户会看到视图切过去——这是为了让「保存 / 不保存」仍然只面对当前文档 |
| `Ctrl+1…9` 在输入模式 | 与 `Ctrl+Tab` 一样被三层模式拦截吞掉 |

---

## 4. 测试

```text
cargo test --release -p projectdocs-shell
  894 passed / 0 failed / 1 ignored        （批次 4 后 886，本批 +8）

cargo test --workspace
  1723 passed / 0 failed
```

新增 8 条：

- `tabbar`：单文档无槽 + 关闭格 / 关闭格只在活动或 hover 可点 / 关闭格右对齐 /
  活动标签在滚动窗口内（4 条）；
- `menu`：标签右键与溢出列表是动态 popup（1 条）；
- `app`：`Ctrl+1…9` 键位（1 条）、关非活动标签保持活动文档（1 条）；
- `view` 像素：单文档标题不跳 + 关闭格同 x（1 条）。
