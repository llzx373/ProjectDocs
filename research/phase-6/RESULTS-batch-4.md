# 阶段六批次 4 成果 —— 自绘工具栏（FR-8.6）

**日期**：2026-11-26
**范围**：`--chrome=modern` 的第二条自绘带（菜单栏之下、正文之上）。
**结论**：八个按钮、三态 + 已开态、路径条、三档收缩全部落地；工具按钮与菜单项
共用 `commands::Command` / `CommandContext` / `dispatch_command`，
「同源」由一条同时展开菜单与工具栏的测试钉住。

---

## 1. 交付物

| 文件 | 状态 | 内容 |
|---|---|---|
| `crates/shell/src/toolbar.rs` | **新** | 八个按钮的常量宽度、16×16 图标折线、`layout` 收缩、命中；零 Win32 |
| `crates/shell/src/view.rs` | 改 | `ToolbarStrip`、`draw_toolbar`、`FrameStats::toolbar_h` / `toolbar_buttons_drawn` |
| `crates/shell/src/app.rs` | 改 | `toolbar_ctx` / `toolbar_path` 镜像、`publish_toolbar_ctx`、`toolbar_click`、hover / pressed、`WM_LBUTTONUP` 清理、`WM_SIZE` 全窗失效 |
| `crates/shell/src/chrome_mode.rs` | 改 | `Modern::rows()` = `ChromeRows::ALL` |
| `crates/shell/src/view/chrome_pixel_tests.rs` | 改 | 工具栏三态 / 路径条 / 收缩两条像素测试 |
| `.hidden/shot.ps1` | 改 | 未保存标题 `* ProjectDocs` 也能截图 |

---

## 2. 逐条验收（FR-8.6.1–8.6.8）

| # | 判据 | 证据 |
|---|---|---|
| 8.6.1 | 八个按钮、四组、三处分隔线 | `toolbar::BUTTONS` 长度 8，`group_start` 3 个；`eight_buttons_in_four_groups_with_positive_label_widths` |
| 8.6.2 | 16×16 几何图标 + 中文标签；宽度常量 | `Icon::strokes()` 每个 ≥ 2 段、全部落在 `0..=16`；像素测试断言每个按钮矩形有墨迹。宽度来自 `label_width` 常量表，不调 GDI |
| 8.6.3 | 普通 / hover / 按下 / 禁用 | 像素测试：hover 底 = `chrome_hover_bg`；按下底 = `chrome_active_bg`；禁用按钮里出现 `chrome_fg_disabled` 且**不出现** `chrome_fg` |
| 8.6.4 | 开关项「已开」= 菜单勾选 | `toggle_buttons_and_menu_checkmarks_read_the_same_context` 同时展开六张菜单，逐项比对 `row.checked == commands::checked(...)`；像素测试断言文件树按钮铺 `chrome_active_bg` |
| 8.6.5 | 点击 = 菜单项同一条派发 | `toolbar_click` → `dispatch_command`；真窗口点击「保存」后文件长度 907 → 908、mtime 更新；点击「换行」后状态栏出现「自动换行: 开」 |
| 8.6.6 | 右端完整路径、`DT_PATH_ELLIPSIS`、disabled 色 | `draw_toolbar` 的路径条分支；宽窗截图 `toolbar-wide-1600.png` 可见路径条（窄窗口按设计省略到文件名 / 消失） |
| 8.6.7 | 先挤路径条，再从右端整按钮让出，无重叠、不切半按钮 | `path_chip_disappears_before_any_button_does`：1024 / 700 / 650 / 500 四档断言；`layout_never_overlaps_and_keeps_every_visible_button_inside` 九档宽度 |
| 8.6.8 | 文字标签始终显示（`label_w > 0`） | 同一组单测；任何可见按钮的矩形都从 `button.width` 来，而 `button.width = 2*6+16+4+label_w` |

---

## 3. 真窗口取证（192 DPI，窗口 1024×640）

| 截图 | 断言 |
|---|---|
| `data/shots/toolbar-hover.png` | 指针停在「换行」上，按钮铺 hover 底；其余按钮正常 |
| `data/shots/toolbar-wrap-on.png` | 点击「换行」后：状态栏 `自动换行: 开 (Alt+Z 关闭)`，按钮铺已开底 |
| `data/shots/toolbar-undo-enabled.png` | 正文插入一个 `x` 后：`撤销` 由灰变白；`重做` 仍灰 |
| `data/shots/toolbar-save.png` | 点击「保存」后：状态栏 `已保存（长度有变化，需整份重写: 3.8 ms）`；磁盘 907 → 908 字节 |
| `data/shots/toolbar-wide-1600.png` | 1600 px 宽：八个按钮全在 + 右侧路径条；标题 / 菜单 / 工具栏 / 正文 / 状态栏无重叠 |

`--chrome-probe --chrome=modern --client 1024x640 --scale 2.0 --tabs 3`：

```json
{"chrome":"modern","scale":2,"client":[1024,640],
 "status_h":68,"title_h":60,"menu_h":48,"toolbar_h":60,"chrome_h":168,
 "body":{"top":168,"h":404,"rows":10},"overlaps":false,"ok":true}
```

窄窗 1024 px @ 192 DPI = 512 逻辑像素：八个按钮的常量宽度合计 543 + 分隔线 27，
放不下，于是按 FR-8.6.7 从右端让出「项目搜索」→ 7 个按钮；路径条也随之消失。
1600 px 宽时八个按钮 + 路径条全部出现。

---

## 4. 本批次抓到并修掉的缺陷

### 4.1 窗口变大后旧内容残留（既有缺陷）

`SetWindowPos` 把 1024×640 拉到 1600×900 后，截图里出现**两套窗口控件**
和**两条状态栏**：系统只失效了新暴露的 L 形区域，`WM_PAINT` 的裁剪区也只有
那一块；我们的绘制按新客户区重排，但旧像素没被覆盖。

修法：`WM_SIZE` 末尾补一次全窗 `InvalidateRect(Some(hwnd), None, false)`
（不立刻 `UpdateWindow`，让同一次 `WM_PAINT` 合并）。重跑同一序列，窗口
正确重排（`data/shots/toolbar-wide-1600.png`）。

### 4.2 脏文档截图永远找不到窗口（开发工具）

`.hidden/shot.ps1` 的窗口过滤只接受标题以 `ProjectDocs` 开头；未保存时标题是
`* ProjectDocs — …`。修：先 `TrimStart('*',' ')` 再判。

---

## 5. 测试

```text
cargo test --release -p projectdocs-shell
  886 passed / 0 failed / 1 ignored        （批次 3 后 876，本批 +10）

cargo test --workspace
  1715 passed / 0 failed

cargo test -p projectdocs-conformance
  20 passed / 0 failed
```

新增 10 条：

- `toolbar::tests` **8 条**（按钮表 / 菜单同源 / 图标边界 / 不重叠 /
  路径条先消失 / 无文档 / 命中 / `MIN_WIDTH`）；
- `view::chrome_pixel_tests` **2 条**（三态与路径条 / 收缩）。

---

## 6. 边界与明确没做

| 项 | 说明 |
|---|---|
| tooltip | 本阶段不做（PLAN §6）；文字标签始终显示就是替代 |
| 工具栏键盘焦点 | 按钮只响应鼠标；键盘用户走菜单 / 快捷键（同一批命令） |
| 只留图标 | **永不做**（FR-8.6.8）；窄到放不下就整按钮让出 |
| 自定义 / 图标主题 | 本阶段零配置 |
| 真窗口合成验收 | 截图是 GDI 窗口截图，不是 golden glyph 逐像素比对 |
| 1024 px @ 200% DPI | 逻辑宽 512，只能显示 7 个按钮；这是收缩顺序的正确结果，不是截断 |
