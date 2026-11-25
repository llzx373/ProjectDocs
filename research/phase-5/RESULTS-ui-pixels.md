# 阶段五批次 5 成果：自绘 UI 的像素验收

> **这份文档是成果。** 批次 4（滚动 / refollow 合成）见
> [RESULTS-scroll-fold.md](RESULTS-scroll-fold.md)。
>
> 基线：`c34dc12`。终态：`cargo test --workspace` **1609 passed / 0 failed**、
> `cargo build --release` 零警告。

---

## 0. 一句话

**自绘 UI 不再只验到数据层**：`view/pixel_tests.rs` 在内存 DIB 里真跑一遍
`draw_frame`，再读回 BGRA，断言标签栏、文件树、快速打开、结果列表、大纲、
预览、光标、状态栏与五套主题的**颜色块与墨迹**。不需要窗口、截图工具或人眼。

---

## 1. 为什么不是「打开窗口截屏」

| 方案 | 问题 |
|---|---|
| 真窗口 + `PrintWindow` / 截图 | 要窗口、要前台、受 DWM / 遮挡 / 多显示器影响；CI 不可复跑 |
| golden image 逐像素比对 | 字形随字体版本 / ClearType 变，换台机器就红；维护成本大于收益 |
| **内存 DIB + `draw_frame`** | 走生产绘制函数；只依赖 GDI；断言颜色块与「有没有墨迹」；`cargo test` 直接跑 |

本批次选第三种。它证明的是 **`draw_frame` 这一层把 `Frame` 变成像素**；
`app::paint` 把 `AppState` 交给 `Frame` 的那一步仍由 `PDC_DEBUG_*` / `FrameStats`
守着。两层合起来才是完整的视觉验收。

---

## 2. 实现

```text
Frame（合成） ──► draw_frame(hdc, w, h, scale, &frame)
                         │
                         ▼
                  CreateDIBSection（32 bpp，自上而下）
                         │
                         ▼
                  GdiFlush + 读 BGRA
                         │
                         ▼
          at(x, y) / ink(rect, background) 断言
```

`Canvas` 负责建内存 DC + DIB、选入位图、读像素、`Drop` 时还原并删除；
`rgb()` 把 GDI 的 `COLORREF`（`0x00BBGGRR`）转成画布像素（`0x00RRGGBB`）。
读像素前调用 `GdiFlush`，否则 GDI 的批处理会让断言读到旧值。

---

## 3. 覆盖

| 组件 | 断言 |
|---|---|
| 标签栏 | 整条 `tabbar_bg`；活动标签 `tab_active_bg`；非活动标签 `tabbar_bg`；脏标记 `●` 有墨迹；标题有墨迹 |
| 文件树 | 面板 `tree_bg`；右缘 1 px `current_line_edge`；行字/箭头有墨迹；右侧回到正文 `bg` |
| 快速打开 | 输入条 `prompt_bg` + 底部 `prompt_edge`；浮层 `tab_active_bg`；选中行 `selection_bg`；候选文字有墨迹；**空候选时输入条仍可见** |
| 结果列表 | 面板 `tree_bg`；右缘分隔线；选中行 `selection_bg`；结果文字有墨迹；右侧回到正文 `bg` |
| 大纲 | 顶栏 `gutter_bg`；行 `tree_bg`；行字有墨迹；右缘分隔线 |
| 预览 | 顶栏 `gutter_bg`；左缘分隔线；代码块 `gutter_bg` 底框；代码文字有墨迹 |
| 光标 | 主光标 + 两个额外光标都等于 `caret_fg`；光标外仍是 `bg` |
| 状态栏 | 整条 `status_bg`；状态文字有墨迹；`status_units > 0` |
| 五套主题 | 每一套的正文底与状态栏底都等于自己的 `ui.bg` / `ui.status_bg` |

测试文件：`crates/shell/src/view/pixel_tests.rs`（**10 条**）；
conformance：`crates/conformance/tests/docs.rs::custom_ui_pixels_are_drawn_into_a_dib_and_asserted`。

> **全量验证**：`run.ps1 -Verify` 通过 —— **1609 passed / 0 failed**、release
> 零警告、10 项基准硬断言全过、T3 **65,278 µs**（预算 120 ms）。

---

## 4. 真 bug：行号槽盖住 chrome

第一版像素测试在标签栏、快速打开、预览三处立刻变红。根因是 `draw_frame` 里：

```rust
// 行号槽底色（全高的一条竖带）
fill(hdc, &res.gutter_bg, RECT { left, top: 0, right: gutter_x, bottom: body_h });
```

它画在标签栏 / 快速打开 / 预览**之后**，又覆盖 `y = 0 .. body_h` 的全高，于是：

- 标签栏最左边 `gutter_w` 那一段被刷成 `gutter_bg`（活动标签的左边一截没了）；
- 快速打开的输入条 / 候选左段被刷成 `gutter_bg`；
- 预览**整窗模式**（`panel.left == 0`）时，正文行号槽把预览左缘整列刷掉。

修法两处：

1. `gutter_top`：有标签栏时从 `tab_h` 起；快速打开时从 `popup.bottom`
   （空候选时取 `input.bottom`）起 —— 不再盖住 chrome。
2. `body_visible = content_right > left`：预览整窗模式没有正文可画，整个正文块
   （含行号槽）跳过。

同一根因还有第三处：`cover` 只按 `popup.bottom` 跳过正文，空候选时 `popup` 是
空矩形，正文会从输入条底下画上来。修法是 `bottom = max(popup.bottom, input.bottom)`；
`quick_input_stays_visible_when_there_are_no_candidates` 同时断言输入条底色与
`stats.text_rows == 0`。

> 这条 bug 在数据层不可见：`tabs: drawn=2`、`tree: rows_drawn=N` 都是对的，
> 只有真的读像素才会发现「画出来了，但被后画的矩形盖住了」。

---

## 5. 如实边界

| 项 | 现状 | 为什么 |
|---|---|---|
| 合成帧 | `Frame` 由测试直接构造 | 本批次验的是 `draw_frame`；`AppState → Frame` 那一层仍由 `PDC_DEBUG_*` / `FrameStats` 守着 |
| 不是窗口合成 | DIB 里没有 DWM / 遮挡 / 多显示器 / IME 候选窗 | 那些不是 `draw_frame` 的职责；真窗口验收仍靠既有截图 |
| 不是 golden image | 只断言颜色块与「有墨迹」 | 字形随字体版本 / ClearType 变；逐像素比对会变成换机器就红 |
| 五套主题只验底色 | 语法色 / 每套组件的完整像素矩阵未逐一跑 | 主题色表本身由既有 BGR / 可见性单测守着；这里只加一条「画出来的底确实是那套色」 |
| GDI 依赖 | 需要 Windows + GDI | 与 `view.rs` 本身相同的平台前提；不会在非 Windows 构建 |

---

## 6. 可复跑

```powershell
cargo test -p projectdocs-shell --bins --offline view::pixel_tests
cargo test -p projectdocs-conformance --offline custom_ui_pixels
```

全部 10 条在 0.1 s 内跑完（本机 0.08 s），可以直接放进 `-Verify` 的
`cargo test --workspace`。
