# 设置页面规划（草案）

> 状态：**P1–P6 已实现**（每阶段独立提交、均有单测 / 像素 / 文档一致性测试与全量回归）；
> 本阶段刻意留下的缺口见 §9「非目标」里的「本阶段明确留下的缺口」表。
>
> P2 交付：`settings.txt` 的**原子写回**（`settings_store`，失败回滚）、设置项的
> **类型 schema**（`settings_schema`：开关 / 整数区间 / 枚举 / 文本，含范围校验与
> 应用时机），以及 13 个键的编辑 —— 立即生效：`theme` / `wrap` /
> `mouse_wheel_lines` / `caret_blink_ms` / `show_line_numbers` / `scrollbar.width`；
> 重启生效：`show_status_bar` / `font.size` / `font.line_height` / `font.family`；
> 下次打开：`indent.style` / `indent.width`；下次保存：`convert_limit_mb`。
> `←→` 改值、`Backspace` 恢复默认、即时写盘、失败不生效；字体族走白名单
> （等宽字体），避免比例字体把列宽假设打破。启动时只读一次 `settings.txt`
> （≤ 64 KiB），首帧即按设置排版。
>
> P1 的交付范围：`Ctrl+,` 打开自绘模态页（`settings_page` +
> `view::draw_settings_panel`），按 9 个分类列出「键 / 当前值 / 来源（环境变量 /
> 设置文件 / 默认值 / 当前会话 / 内置常量 / 未接线）」、顶部搜索（键名 / 值 /
> 说明 / 分类名）、分类列带匹配数、底部说明行；**打开那一刻拍快照**。

## 1. 目标

一般文本编辑器需要的设置都能在图形界面里找到、修改、立即看到效果，并且：

- **可发现**：按类别分组、可搜索；
- **可解释**：每一项有默认值、当前值和一句“它影响什么”；
- **可撤销**：改错能恢复默认 / 重置整组；
- **可持久化**：写入 `%LOCALAPPDATA%\ProjectDocs\settings.txt`，启动时读；
- **不破坏启动预算**：设置读取在首帧之后，或在首帧前只读一个小文件（目标 < 1 ms）。

## 2. 信息架构

左侧分类，右侧表单；顶部搜索框（按设置名/关键字过滤）。底部“恢复本页默认”、
“取消”、“应用”。设置立即预览，点“应用”才落盘（与 VS Code 的“即时保存”二选一；
建议**即时保存 + 顶部提示“已保存”**，减少“取消”语义）。

分类：

1. 外观
2. 编辑器
3. 文件与编码
4. 保存与备份
5. 搜索
6. 标签与工作区
7. 文件树 / 大纲 / 预览
8. 键位
9. 高级 / 性能

## 3. 设置项清单

### 3.1 外观

| 键 | 类型 | 默认 | 说明 |
|---|---|---|---|
| `theme` | 枚举：dark/light/solarized-dark/high-contrast/monokai | dark | 启动主题 |
| `ui_scale` | 百分比 / 自动 | 自动 | 100%–200%，自动跟随 DPI |
| `font.family` | 字符串 | Consolas | 正文字体；等宽校验 |
| `font.size` | 整数 8–32 | 11 | 正文字号 |
| `font.line_height` | 整数 | 字体默认 | 行高倍数 1.0–2.0 |
| `tab_width` | 整数 1–16 | 4 | 制表位宽度（显示） |
| `show_line_numbers` | bool | true | 行号槽 |
| `show_status_bar` | bool | true | 状态栏 |
| `show_toolbar` | bool | true | 工具栏（modern chrome） |
| `caret_blink` | bool | true | 光标闪烁 |
| `caret_blink_ms` | 整数 200–2000 | 530 | 闪烁周期 |
| `scrollbar.width` | 整数 8–24 | 14 | 自绘滚动条宽度 |
| `minimap` | bool | false | 预留；当前无实现，置灰 |

### 3.2 编辑器

| 键 | 类型 | 默认 | 说明 |
|---|---|---|---|
| `indent.style` | 枚举 tab/spaces | 按语言 | Tab 键插入什么 |
| `indent.width` | 整数 1–16 | 4 | 空格缩进宽度 |
| `auto_indent` | bool | true | Enter 自动缩进（**2026-12-08 已接线**：设置页可改、立即生效、写回 `settings.txt`；关掉后 `Enter` 只换行） |
| `wrap` | bool | false | 软换行 |
| `wrap_column` | 整数 / 窗口 | 窗口 | 固定列宽时生效 |
| `highlight_current_line` | bool | true | 当前行底色 |
| `match_brackets` | bool | true | C19 已接线：有界视口词法配对，立即生效 |
| `multi_cursor_limit` | 整数 1–10000 | 10000 | 多光标上限 |
| `undo_group_ms` | 整数 0–2000 | 0 | 连续输入合批窗口 |
| `mouse_wheel_lines` | 整数 1–20 | 3 | 滚轮一格行数 |
| `shift_wheel_horizontal` | bool | true | Shift+滚轮水平滚动 |
| `drag_autoscroll` | bool | true | 拖选到边缘自动滚动 |

### 3.3 文件与编码

| 键 | 类型 | 默认 | 说明 |
|---|---|---|---|
| `default_encoding` | 枚举 | UTF-8 | 新文件/无 BOM 的默认 |
| `default_eol` | 枚举 LF/CRLF/CR | 按平台 | 新文件 |
| `save_encoding_target` | 枚举 auto/UTF-8/BOM/UTF-16LE/BE | auto | 保存转码目标 |
| `save_eol_target` | 枚举 auto/LF/CRLF/CR | auto | 保存行尾目标 |
| `convert_limit_mb` | 整数 1–4096 | 1024 | 转码上限 |
| `detect_encoding` | bool | true | 打开时识别 |
| `large_file_tier` | 枚举自动/完整/视口/结构/文本 | 自动 | 覆盖档位决策 |
| `long_line_limit` | 整数 | 5120 | 单行显示列上限 |
| `trim_trailing_whitespace_on_save` | bool | false | 保存前清理 |
| `ensure_final_newline` | bool | false | 保存时补最后换行 |

### 3.4 保存与备份

| 键 | 类型 | 默认 | 说明 |
|---|---|---|---|
| `auto_save` | 枚举 off/after_delay/on_focus_lost | off | 自动保存 |
| `auto_save_ms` | 整数 200–60000 | 1000 | 延迟 |
| `backup_on_exit` | bool | true | 未保存内容写备份 |
| `backup_keep_days` | 整数 1–365 | 30 | 备份保留 |
| `atomic_replace` | bool | true | 全量写用临时文件 + 原子替换 |
| `write_ahead_log` | bool | false | 等长原位写前日志 |
| `confirm_quit_with_unsaved` | bool | true | 关窗确认 |
| `save_on_close_tab` | 枚举 ask/always/never | ask | 关标签语义 |

### 3.5 搜索

| 键 | 类型 | 默认 | 说明 |
|---|---|---|---|
| `search.default_case_sensitive` | bool | false | 新搜索默认 |
| `search.default_whole_word` | bool | false | |
| `search.default_regex` | bool | false | |
| `search.context_lines` | 整数 0–5 | 0 | 结果上下文 |
| `search.max_hits` | 整数 100–1000000 | 默认上限 | |
| `search.project_max_files` | 整数 100–50000 | 2000 | 链式查询预算 |
| `search.project_max_bytes` | MiB | 1 | 单文件扫描上限 |

### 3.6 标签与工作区

| 键 | 类型 | 默认 | 说明 |
|---|---|---|---|
| `tabs.show_single` | bool | false | 单文档是否显示标签 |
| `tabs.max_visible` | 整数 1–20 | 动态 | 溢出策略 |
| `tabs.close_button` | 枚举 always/active/hover | active | |
| `restore_session` | bool | false | 启动恢复上次标签/光标 |
| `recent.max` | 整数 1–50 | 30 | 最近文件条数 |
| `window.remember_geometry` | bool | true | 记忆位置/尺寸 |

### 3.7 侧栏 / 大纲 / 预览

| 键 | 类型 | 默认 | 说明 |
|---|---|---|---|
| `sidebar.width` | 整数 120–600 | 220 | 文件树宽度 |
| `sidebar.show_hidden` | bool | false | 隐藏文件 |
| `tree.respect_gitignore` | bool | true | |
| `tree.refresh_on_activate` | bool | true | 切回窗口刷新 |
| `outline.max_bytes` | MiB | 1 | 大纲解析上限 |
| `preview.sync_scroll` | bool | true | 正文 ↔ 预览同步（4.4 单向；切片 G2 起 WebView 引擎双向） |
| `preview.width` | 整数 240–1200 | 480 | |
| `preview.engine` | 枚举 `auto` / `webview` / `native` | `auto` | **切片 G**：预览引擎；`auto` = 运行时可用且文档未超阈值时用 WebView2 |
| `preview.web_max_mb` | 整数 1–64 | 8 | **切片 G**：WebView 的字节阈值；超过回退自绘预览 |
| `preview.web_max_lines` | 整数 10000–2000000 | 200000 | **切片 G**：WebView 的行数阈值；与字节阈值任一超出即回退 |

### 3.8 键位

| 键 | 类型 | 默认 | 说明 |
|---|---|---|---|
| `keymap.preset` | 枚举 default/vscode/sublime | default | 预设 |
| `keymap.custom` | 映射表 | 空 | 命令 → 组合键；冲突检测 |

第一阶段只展示并允许**查看/重置**；自定义键位需要冲突检测与持久化，放第二阶段。

### 3.9 高级 / 性能

| 键 | 类型 | 默认 | 说明 |
|---|---|---|---|
| `perf.index_threads` | 整数 1–64 | 8 | 后台索引线程 |
| `perf.index_sidecar` | bool | true | 侧车缓存 |
| `perf.open_eager` | bool | 自动 | 打开顺序 |
| `perf.scroll_margin` | 整数 0–200 | 默认 | 预排版行数 |
| `debug.chrome_mode` | 枚举 classic/modern | modern | 需重启 |
| `debug.startup_trace` | bool | false | 启动诊断 |

## 4. 存储格式

`%LOCALAPPDATA%\ProjectDocs\settings.json`：

```json
{
  "version": 1,
  "appearance": { "theme": "dark", "font": { "family": "Consolas", "size": 11 } },
  "editor": { "wrap": false, "tab_width": 4 },
  "files": { "convert_limit_mb": 1024 }
}
```

规则：

- **未知键保留**（向前兼容）：读入后保留原始 JSON，写回时不丢未知字段；
- **类型错误**：回落默认值并在设置页标红，不阻止启动；
- **版本迁移**：`version` 升级时逐版迁移，失败则备份旧文件并回落默认；
- **原子写**：临时文件 + `ReplaceFileW`；与 `save` 同一条纪律；
- **路径**：只写 `%LOCALAPPDATA%`，失败静默（设置不是启动阻塞项）。

## 5. 应用时机

| 类别 | 时机 |
|---|---|
| 主题 / 字体 / 行高 / 滚动条宽 | 立即重排 + 重绘 |
| 制表位 / 行号 / 状态栏 / 工具栏 | 立即重排 |
| 缩进 / 换行 / 搜索默认 | 下一次操作 |
| 编码 / EOL 目标 | 下一次保存 |
| 自动保存 | 立即重新调度 |
| 键位 | 立即重建键表（第二阶段） |
| chrome 模式 / 索引线程 | 下次启动（标注“需重启”） |

## 6. 界面与交互

- 自绘窗口（与主窗一致，不新建 Win32 对话框类），模态；
- 左侧 220 px 分类列表，右侧滚动表单；
- 每项：标签、控件、默认值按钮、简短说明；
- 顶部搜索：过滤后只显示匹配项，分类自动展开；
- 底部：`恢复本页默认` / `全部重置` / 关闭；
- 键盘：`Ctrl+,` 打开；`Esc` 关闭；`Tab` 在控件间移动；`Enter` 应用文本输入；
- 非法输入：控件红边 + 行内错误，不写盘。

## 7. 分阶段交付

1. **P1 只读设置页**：读取现有环境变量/设置文件，展示值与来源；无写入。
   **✅ 已实现**：`crates/shell/src/settings_page.rs`（纯逻辑：收集 / 过滤 / 分类 /
   滚动 / 几何 / 收键）与 `view::draw_settings_panel`（像素验收 3 条）；`Ctrl+,`
   打开、`Esc` 关闭；页面开着时字符与快捷键不进正文。
2. **P2 外观与编辑器**：主题、字体、行高、Tab、行号、状态栏、换行、滚轮。
   **✅ 已实现**：存储（原子写回 + 失败回滚）、schema（类型 / 范围 / 应用时机）与
   13 个键（立即生效：`theme` / `wrap` / `mouse_wheel_lines` / `caret_blink_ms` /
   `show_line_numbers` / `scrollbar.width`；重启生效：`show_status_bar` /
   `font.size` / `font.line_height` / `font.family`；下次打开：`indent.style` /
   `indent.width`；下次保存：`convert_limit_mb`）。
3. **P3 文件/编码/保存**：转码目标、上限、自动保存、备份。
   **✅ 已实现**：`save_encoding_target` / `save_eol_target`（新缓冲默认保存格式，
   下次打开）、`convert_limit_mb`、`backup_on_exit` / `backup_keep_days`、
   `trim_trailing_whitespace_on_save` / `ensure_final_newline`、
   `auto_save`（off / after_delay / on_focus_lost）/ `auto_save_ms`（立即生效）。
4. **P4 搜索/侧栏/标签**。
   **✅ 已实现（20 项；切片 G 后又加 3 项预览键，`auto_indent` 接线后页面现在共 58 项可改（F2-3 加了 `tree.sort` / `tree.sort_dirs_first`））**：`recent.max`（最近文件条数）、`tree.refresh_on_activate`
   （切回窗口刷新文件树）、`search.default_case_sensitive` / `default_whole_word` /
   `default_regex`（新搜索默认值）、`tabs.close_button`（关闭格时机）、
   `sidebar.width`（侧栏宽度）、`preview.width`（预览宽度，范围由规划的 240–1200
   收窄为 240–900 —— 引擎的 `MAX_PANEL_WIDTH` 就是 900）、`preview.sync_scroll`
   （正文滚动带动预览）、`search.max_hits`（单文档搜索保留的命中上限）、
   `tabs.show_single`（单文档也显示标签槽位）、`tabs.max_visible`（可见槽位上限）、
   `window.remember_geometry`（退出记住窗口位置 / 尺寸）与 `restore_session`
   （启动恢复上次的标签；**光标位置暂不恢复**）、`search.context_lines`
   （结果列表上下各几行上下文）、`search.project_max_files` /
   `search.project_max_bytes`（链式查询预算）、`tree.respect_gitignore`
   （遍历遵守 `.gitignore`）、`outline.max_bytes`（大纲解析上限）与
   `sidebar.show_hidden`（文件树显示隐藏文件）已接入 —— **P4 全部交付**。
5. **P5 键位自定义**（含冲突检测）。
   **✅ 已实现（三步）**：`crates/shell/src/keymap.rs` 交付纯逻辑 —— 16 个可重绑命令
   的清单、组合键解析 / 显示、自定义键位串解析（`ctrl+shift+p=quick_open;...`）、
   冲突检测与如实的问题清单。`keymap.custom` 已进 schema（文本、允许空串、需重启），
   `run_window` 装进进程级表，`app::key_ops` 在硬编码分派**之前**查它，设置页在
   「键位」分类里**只读**显示摘要（条数 / 写错行 / 冲突）。`keymap.preset`
   （default / vscode）也已接线：vscode 组把标签切换改成 `Ctrl+PageDown` /
   `Ctrl+PageUp` 并取消 `Ctrl+Tab`（其余键位两套一致，页面说明如实写明）。
   页面内编辑自定义键位（缺文本输入控件）列入 §9 的缺口表。
6. **P6 设置文件迁移、未知键保留、导入/导出**。
   **✅ 已实现（两步）**：`version` 字段 + `migrate`（0 → 1，只做加法、不降级；
   `load_at` 读入时在内存里补版本）；`merge_into`（导入覆盖同名键、未提到的键保留、
   未知键原样导入并计数、已知键的非法值跳过并报原因）；`--export-settings <路径>` /
   `--import-settings <路径>`（在 `args::parse` 之前处理，不打开窗口；两个都给 = 先合并
   再导出）；**`Ctrl+Backspace` 全部恢复默认**（只删设置文件里的已知键，注释 /
   未知键 / `version` 保留，状态栏确认，页面关闭以便下一次按新值重读）。
   页面内的导入/导出按钮与 JSON 格式列入 §9 的缺口表。

每阶段独立提交；P1 之前先加 `settings` 模块与 schema 测试（解析/默认/未知键保留）。

## 8. 测试计划

- schema：默认值、非法值回落、未知键保留、版本迁移；
- 应用时机：改主题立即生效、转码目标只影响下一次保存；
- 持久化：原子写、只读目录失败静默、重启读回；
- 还原：单页恢复默认、全部重置；
- 启动预算：设置读取在首帧后，T3 不回归；
- 视觉：设置页像素测试 4 条（分类 / 选中 / 搜索行 / 选中行的「行数少于容量时空白区不残留」）；
- 键位：冲突检测与重置（P5）。

## 9. 非目标（本阶段）

- 插件/扩展设置；
- 云同步；
- 每语言独立设置（可作为 P6 之后）；
- 设置搜索的模糊匹配（先用子串）。

**本阶段明确留下、且有理由的缺口**（都已写进对应阶段的「尚未做」）：

| 缺口 | 理由 |
|---|---|
| 页面内编辑 `keymap.custom`（文本） | 页面还没有文本输入控件；P2 的 `Kind::Text` 就写着「下一个值 = 原值」。加输入框是独立一步（光标 / 选区 / IME 都要重做一遍），不属于设置需求本身 |
| 页面内的导入 / 导出按钮 | CLI 的两个开关已经覆盖「两个文件之间搬设置」；自绘页面加按钮要同时做「系统打开/保存对话框的返回值处理」与「错误态」，与 P1 的模态页职责混在一起不值得 |
| JSON 格式（`settings.json`） | 现有 `settings.txt` 平铺格式与原子写、未知键保留、注释保留都验证过；换 JSON 要重做一遍解析/迁移测试，收益只是「看起来像 VS Code」 |
| `keymap.preset` 更细的差异 | 两套预设只在标签切换上真的不同；硬造更多差异会让文档说谎。要更细的自定义用 `keymap.custom` |
| `restore_session` 的光标位置 | 光标要按字节偏移存、还要在文件被外部改短时夹回；先交付「标签恢复」并如实标注 |

## 10. 一致性验收（代码 ⇄ 文档）

当前 **53 个 schema 键**，其中 **52 个可以在页面上直接改**（`keymap.custom` 是文本，
页面只读显示摘要、在设置文件里改）。下面两条守卫测试把「文档 / 页面 / schema」钉在
一起，任何一边多一个或少一个都会红。

P1–P4 与 P5/P6 的主要步骤落地后，**每一个 schema 键**都被下面两条守卫测试覆盖，
不再依赖「记得加页面行 / 记得加文案」：

| 守卫 | 位置 | 挡住什么 |
|---|---|---|
| `every_schema_key_is_listed_and_displays_its_default` | `settings_page::tests` | 新增 Spec 却忘了加页面行；`display_value` 缺分支；默认值解析不了；可改行数与 schema 键数不一致 |
| `only_schema_backed_items_are_editable` | 同上 | 页面出现没有 schema 的「可改」行（写通道会拒） |
| `apply_labels_are_stable` | `settings_schema::tests` | 应用时机标签与 `Apply` 不一致 |

验收矩阵（按应用时机分组；每组的代表测试见「验证」列）：

| 时机 | 键 | 验证 |
|---|---|---|
| 立即生效 | `theme` / `wrap` / `mouse_wheel_lines` / `caret_blink_ms` / `show_line_numbers` / `scrollbar.width` / `backup_on_exit` / `backup_keep_days` / `trim_trailing_whitespace_on_save` / `ensure_final_newline` / `auto_save` / `auto_save_ms` / `recent.max` / `tree.refresh_on_activate` / `search.default_*` / `tabs.close_button` / `sidebar.width` / `preview.width` / `preview.sync_scroll` / `preview.engine` / `preview.web_max_mb` / `preview.web_max_lines` / `search.max_hits` / `tabs.show_single` / `tabs.max_visible` / `tree.respect_gitignore` / `outline.max_bytes` / `sidebar.show_hidden` / `window.remember_geometry` / `search.context_lines` / `search.project_max_files` / `search.project_max_bytes` / `print.paper` / `print.margins` / `print.font_size` / `print.header` / `print.footer` / `print.line_numbers` | 每个键一条「页面改值 → 全局立即变 → 落盘」的 app 级测试（`settings_edit_*_applies_immediately`；打印六项由 `print_settings_map_every_key_from_the_settings_file` 与 `apply_labels_are_stable` 覆盖；预览三项由 `apply_labels_are_stable` 与应用层 `reopen_preview_if_open` 覆盖） |
| 重启生效 | `show_status_bar` / `font.size` / `font.line_height` / `font.family` / `restore_session` / `keymap.custom` | 页面标「需重启」+ `startup_prefs` 测试 |
| 下次打开 | `indent.style` / `indent.width` / `save_encoding_target` / `save_eol_target` | `save_format::defaults_from_settings` 测试 |
| 下次保存 | `convert_limit_mb` | `resolve_convert_limit*` 测试 |

CLI（不经过页面）：`--export-settings` / `--import-settings` 由 `settings::cli` 的
4 条测试覆盖；全部重置（`Ctrl+Backspace`）由 `reset_all_deletes_known_*` 覆盖。