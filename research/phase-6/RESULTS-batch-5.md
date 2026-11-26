# 阶段六批次 5 成果 —— 标签拖拽排序（FR-8.12）

**日期**：2026-11-27
**范围**：`--chrome=modern` 的标签可按下拖动排序；2 px 落点竖线；`Esc` /
拖出标题行 / 窗口失活取消；释放后 `active` 跟着**文件**而不是下标。
**结论**：拖拽是纯状态机 + `Documents::move_buffer`，没有撕离窗口。

---

## 1. 逐条验收

| # | 判据 | 证据 |
|---|---|---|
| 8.12.1 | 按下后移动超过 **4 逻辑像素**才进入拖动 | `Drag::update` 阈值 `(4.0*scale).round()`；`drag_needs_four_logical_pixels_before_it_reorders` |
| 8.12.2 | 目标槽位左缘 2 px 竖线（`selection_bg`），不移动标签 | `Drag::indicator_x` + `draw_tab_strip`；像素测试 `dragging_a_tab_paints_a_two_pixel_insertion_line`；截图 `drag-indicator.png` |
| 8.12.3 | 释放 = `Documents::move_buffer(from,to)`；`active` 跟随被拖文件 | `move_buffer_reorders_files_and_keeps_the_active_document`（5 个缓冲内容指纹 + 活动路径）与 `dropping_a_tab_reorders_the_documents_and_keeps_the_active_file` |
| 8.12.4 | `Esc` / 拖出标题行 / 窗口失焦取消 | `DragUpdate::Cancel`；`handle_key` 在菜单层之前拦截，只放 `Esc`；`WM_ACTIVATE` 投 `CancelTabDrag`；`dragging_swallows_every_key_except_escape` |
| 8.12.5 | 不撕离窗口 | 没有新窗口 / OLE 路径；`Drag` 只有 from/insert 两个索引 |
| 8.12.6 | 拖动期间不画 hover / 关闭格 | `dragging` 时 `show_close=false`；像素测试断言活动标签关闭格无墨迹 |

补充：

- 未过阈值 = 普通点击：`Drag::active` 仍为 `false`，`TabDragDrop` 只清状态，
  不调用 `move_buffer`（`drag_needs_four_logical_pixels_before_it_reorders`）。
- 插入位置按**槽位中心**判定（左半边插到该槽前，右半边插到后）；最右槽右边
  = 末尾。`insert` 是 `0..=n` 的插入位，落手时按
  `to = insert > from ? insert-1 : insert` 换成最终下标。

---

## 2. 真窗口取证（192 DPI，1024×640，a/b/c 三个标签）

| 截图 | 断言 |
|---|---|
| `data/shots/drag-indicator.png` | 拖 a 到 b/c 之间：b 与 c 之间一条 2 px 蓝竖线；所有关闭格消失 |
| `data/shots/drag-reordered.png` | 松手后顺序变成 **b / c / a**，活动仍是 a（a 的关闭格回来） |

真实鼠标序列：`SetCursorPos(100,30)` → 左键按下 → 逐步到 300/700 →
松开；调试日志（临时）显示 `start from=0`、`Active`、`drop insert=3`。

---

## 3. 设计取舍

| 项 | 说明 |
|---|---|
| 激活发生在按下，不在松手 | 与批次 1.2 的单击语义一致；拖动期间用户已经看到目标标签的正文。重排只改顺序，不改活动文件 |
| `move_buffer` 的 `to` 是最终下标 | `remove + insert` 的直接语义；拖拽状态机负责把「插入位」换算成它。`swap` 实现会让 4 个以上标签的顺序错（计划里点名的造红方式） |
| 拖动期间键盘 | 只认 `Esc`。必须排在菜单层 / `F10` / `Alt+助记` 之前，否则拖到一半能打开菜单 |
| 取消条件 | 指针 y 离开 `TabLayout::bar`；`Esc`；`WM_ACTIVATE` 的 `WA_INACTIVE`。没有额外计时器 |
| Classic | 不进入拖动（`chrome_click` 只在 modern 的 `Hit::Tabs` 里启动） |

---

## 4. 测试

```text
cargo test --release -p projectdocs-shell
  901 passed / 0 failed / 1 ignored        （批次 2 后 894，本批 +7）
```

新增 7 条：

- `tabbar`：4 px 阈值 / 拖出标题行取消 / 指示线位置（3 条）；
- `documents`：5 个缓冲重排后内容指纹与活动文件不变（1 条）；
- `app`：`TabDragDrop` 真的重排并保持活动文件（1 条）、拖动期间只放 `Esc`
  （1 条）；
- `view` 像素：2 px 指示线 + 拖动期间不画关闭格（1 条）。
