# ProjectDocs

一个启动极快、**打开时间与文件大小无关**的文本编辑器。面向"AI 生成代码、人来阅读和修改"的工作流。

## 核心主张

> **打开一个文件的时间应当与文件大小无关。**

这条约束推导出整个架构：

- 打开只建**结构**，不读内容
- 索引在**后台**建，可随时打断
- 任何需要读完整文件的操作都**可取消、有进度**

## 当前状态

**阶段一（只读浏览，R0–R8）、阶段二（编辑与高亮，P0–P9）、阶段三（项目与 Markdown，
批次 0–4）与阶段四（编辑体验 + 可编程接口，批次 0–2 + 1.1a–d）都已交付并验收；
阶段五批次 1（正则搜索 + 捕获组）、批次 2（多光标 / 列选择）、批次 3（软换行 × 折叠光标/命中合成）、批次 4（滚动 / refollow 合成）与批次 5（自绘 UI 像素验收）也已交付。**
阶段四交付了 T3 根因修复、文档对齐、14+2 份语法定义、另存为换编码、实时重载、IME 定位、
**软换行完整接线**与**可编程接口四项**（`--diff` / 全量替换预览 / 行区间读写 / 选区管道）。
阶段五批次 1 交付了零依赖 RE2 子集（`Alt+E` / `--regex`）与 `$1` / `\u \l \U \L`；
批次 2 交付了多光标 / 列选择（`Ctrl+Alt+↑↓` / `Ctrl+D` / `Ctrl+Shift+L` / `Alt+拖动`）；
批次 3 交付了软换行 × 折叠的**可见段表合成**（光标上下 + 鼠标命中）；
批次 4 把**滚轮 / Page 步长与 refollow** 也接到同一张表；
批次 5 用**内存 DIB + `draw_frame`** 把自绘 UI 画成真像素再断言。
完整的实测与偏差归因见
[phase-1/RESULTS.md](research/phase-1/RESULTS.md)、
[phase-2/RESULTS.md](research/phase-2/RESULTS.md)、
[phase-3/RESULTS-phase-3.md](research/phase-3/RESULTS-phase-3.md)、
[phase-4/RESULTS-phase-4.md](research/phase-4/RESULTS-phase-4.md) 与
[phase-5/RESULTS-regex.md](research/phase-5/RESULTS-regex.md)、
[phase-5/RESULTS-multicursor.md](research/phase-5/RESULTS-multicursor.md)（**数字以那几份为准**）。
下一阶段的候选见 [phase-4/PLAN.md §9](research/phase-4/PLAN.md)。

### 现在能干什么

- **打开任意大小的文本文件**：1 GiB 实测 **189 µs** 出首屏（与 8 MiB 的 179 µs 同量级）；
- **编辑**：光标、选区、键盘（方向键/Home/End/PgUp/PgDn/回车/退格/Delete/`Tab`）、
  鼠标（单击定位、双击选词、三击选行、拖动扩选）、剪贴板（`Ctrl+C/X/V`）；
  **单键 88 µs**（1 GiB，NFR-1.5 预算 16 ms，余量 96×）；
- **撤销 / 重做**（`Ctrl+Z` / `Ctrl+Y`）：连续输入合批（敲 5000 字 = 1 个撤销单元），
  光标移动断开批次；撤销回到保存点时 `*` 自动消失；
- **保存**（`Ctrl+S`）：三档策略 —— 等长改动**原位写只写改动字节**
  （1 GiB 文件改 1 字节 = 写 **1** 字节），长度变化**全量重写 + `ReplaceFileW` 原子替换**
  （1 GiB 1.88 s）；全程有进度、可 `Esc` 取消；峰值额外内存 **4.19 MB**，与文件大小无关；
- **另存为**（`Ctrl+Shift+S`）：系统对话框；另存之后标题栏/状态栏/下次 `Ctrl+S` 全部跟随；
- **未保存确认**：关窗时正文区三选一面板（`S` / `N` / `Esc`），保存失败**不退出**；
- **崩溃备份**（NFR-2.1）：带未保存改动退出时写到 `%LOCALAPPDATA%\ProjectDocs\backup\`，
  下次打开同名文件时提示恢复；
- **搜索 / 替换**（`Ctrl+F` / `Ctrl+H`）：三层（可见区同步 / 光标附近 / 全文件后台流式），
  **1 GiB 无命中扫完 436 ms**、有命中的首结果 **1.7 ms**（NFR-1.7 预算 1 s）、
  取消延迟 **0.49 ms**；`F3` 下一处、`Shift+F3` 上一处、大小写/全词可切、
  **`Alt+R` 只在选区里搜**、全部替换是**一个**撤销单元；
- **正则搜索 / 替换**（`Alt+E`，FR-3.3 / FR-3.6）：零依赖 RE2 子集 —— 字面量、`.`、
  字符类、`* + ? {n,m}`（含懒惰）、`|`、`(...)`、`^ $ \b \B \A \z`、`\d \w \s`；
  语法错误报**字节位置**。替换支持 `$0` / `$1`–`$99` / `${n}` 与 `\u \l \U \L \E`，
  预览与执行走同一条展开规则。1 GiB 首结果按模式 **15–216 ms**；单处匹配上界 1 MiB；
- **多光标 / 列选择**（FR-2.3）：`Ctrl+Alt+↑/↓` 上下加同列光标、`Ctrl+D` 加下一处、
  `Ctrl+Shift+D` 跳过一处、`Ctrl+Shift+L` 选中当前选区 / 词的所有出现、
  `Ctrl+单击` 加光标、`Alt+拖动` 列选择（每行一个光标）；所有光标一起打字 / 删除 /
  缩进 / 复制剪切，**一次按键 = 一个撤销单元**；`Esc` 先收起多光标。
- **语法高亮**（Fast Layer）：**47 份声明式定义**的结构色，逐行状态机 + 稀疏检查点
  （每 256 行）+ 回扫上限 256 行；**一屏 26 行 48 µs**（预算 8 ms，余量 167×），
  37 KB 与 7.4 MB 源码同量级；**5 套主题 + `F6` 热切换**；
- **四档降级 + 状态栏**：完整/视口/结构/纯文本，打开时一次决定、`--tier` 可手动切回；
- **超长行保护**：单行 100 MB → 纯文本档，首屏 **1429 µs**、跳进去 **119 µs**；
- **自动换行**（`--wrap` / `Alt+Z`）：按**列**折行（CJK 2 列、Tab 制表位、不拆宽字符）；
  光标 / 选区 / 鼠标命中 / 当前行高亮 / 行号槽 / 滚动 / Up-Down / 高亮全部走**视觉行**映射；
   **关掉时逐字节等价**（与 1.1 之前完全相同）。`--wrap-probe` 无屏幕验收；
   **与折叠同时开着时**，Up/Down/PageUp/Down/加光标/鼠标命中/**滚轮与 Page 步长**
   都走 `compose_visible_rows` 合成的**可见段表**；`refollow` 的可见性判断也读同一张表；
- **多文档 + 标签栏**：`editor a.txt b.txt` 各占一个标签，`Ctrl+Tab` 切换、`Ctrl+W` 关闭，
  切标签不丢光标 / 选区 / 滚动位置；
- **项目导航**：**文件树**（`Ctrl+B`，**启动读目录 0 次**）、**快速打开**
  （`Ctrl+P`，20 万文件 3 字符 **max 11.5 ms**）、**链式查询**（`文件:行` / `@符号` / `#文本`）、
  **最近文件**（按工作区隔离、零配置）、**项目级搜索**（`Ctrl+Shift+F`，遵守 `.gitignore`，
  20 万文件**首结果 120 ms**、取消 **267 µs**）；
- **Markdown**：结构色 + 围栏内嵌高亮 + **粗体/斜体**（`Context` 仍是 1 字节）+
  **大纲侧栏**（`Ctrl+Shift+O`）+ **按标题折叠** + **自绘预览**（`Ctrl+Shift+V`，
  大文档滚动读量**恒定 75,776 B**）+ **预览跟随正文滚动**（单向）；
- **`--diff <a> <b>`**（阶段四 2.1）：行级统一 diff 到 stdout，不开窗口，成功即退出 0；
  **1 GiB vs 1 GiB 峰值额外内存 2 MiB**（相同文件与只改一字节都是）——先做字节级
  前后缀裁剪，中间段才建行表。`--json` 给同一份 diff + 统计；中间段超过 12M 行时
  `degraded:true`（**不假装比较过**），输出超过 16 MiB 时 `truncated:true`；
- **全量替换预览**（阶段四 2.2）：替换条里按 **`Alt+P`** 生成真 hunk（复用 2.1 的
  `Hunk` / `DiffLine` 模型），写成一份只读 `*.diff` 标签页 —— 滚动、搜索、`Diff`
  高亮、只读标记全部复用现有标签栏。命令行同一能力：
  `--preview-replace --find <模式> --replace-with <文本> <文件>`，**不写文件**；
  没有可见差异时不生成空文件；
- **行区间读写**（阶段四 2.3）：`--lines a:b` 把第 a–b 行写到 stdout、
  `--replace a:b --with-file|--with-text` 把那几行换掉并保存。新模块
  `crates/core/src/lines.rs`（`<文件>.pdlines` **细粒度行锚点**，步长 48 KiB）
  让「按行号定位」只读一个步长；`end_edit_without_undo` 让一次性改写**零读全文**。
  **1 GiB 改第 100 万行实测：定位读 98,424 B（预算 128 KiB）、等长改写只写 120 B、
  文档读 0 B**；
- **选区管道**（阶段四 2.4，FR-7.2 / FR-7.3）：`--select a:b` 只输出选区；
  `--pipe-range a:b --pipe "<命令>"` 把选区喂给命令、输出到 stdout（**默认不写文件**）；
  加 `--in-place` 才把输出**替换选区**并保存。命令走
  `Command::new(程序).args(参数)`，**不经过 shell**（`|` `>` `&&` 只是参数）；
  `--pipe-cmd` 可重复、参数原样传递；
- 阶段一的全部能力：滚动（123 µs/帧、每帧读 128 KiB 且与大小无关）、`Ctrl+G` 跳转到行、
  `Ctrl+End` 跳到末尾、编码/换行/语言识别、命令行 `文件:行:列`、`--wait`、`--json`、
  `--startuptime`。

### 现在不能干什么（**如实列出，不是待办承诺**）

> **完整的决策清单**分三处：阶段二的在
> [phase-2/RESULTS.md §17](research/phase-2/RESULTS.md)、
> 阶段三的在 [RESULTS-phase-3.md §6](research/phase-3/RESULTS-phase-3.md)、
> 阶段四的在 [RESULTS-phase-4.md §5](research/phase-4/RESULTS-phase-4.md)；
> 下一阶段的候选在 [phase-4/PLAN.md §9](research/phase-4/PLAN.md)。
> 下面只是摘要；**逐行状态见下面的「已实现 vs 未实现」表**。

- **主题导入标准格式**（FR-4.4 后半句）：5 套内置已有，但要解析 `.json` tokenColors /
  `.tmTheme` 还没做；
- **HTML / XML 标签名着色**：`<div>` 的 `div` 是默认色，只着色属性字符串与注释；
- **2 个变体回落纯文本**（**Assembly**（助记符不是关键字，见「语法高亮」行的说明）/ **PlainText**）；
- **正则的进阶语法**：反向引用 / 环视 / Unicode 属性类 / 非 ASCII 字符类，以及可匹配
  空串的模式（如 `a*`）**明确拒绝并报位置**；单处匹配最长 **1 MiB**；
- **`@符号` 不是真符号索引**（是轻量模式索引，不区分作用域、会被注释/字符串骗到）；
  **`#文本` 有上界**（2000 文件 × 1 MiB，撞界标截断）；
- **多光标的原生边界**：最多 **10,000** 个光标；`Ctrl+Shift+L` / `Ctrl+D` 的模式
  （选区或词）最长 **4096 字节**；**撤销会收起多光标**（撤销栈只记文档，不记光标集）；
  列选择按**缓冲行 / 屏幕列**算，软换行开着时不按视觉段拆；额外光标只画光标条，
  不画当前行竖线；
- **落盘模式**真正落盘（FR-1.7）：只做检测（> 2 GiB 显示 `[落盘模式]`）；
- **正文绘制的折叠视觉**：`Viewport.rows` 仍是连续缓冲行窗口；折叠的**绘制**隐藏
  仍走原有路径（本批只合成光标、命中、滚轮/Page 步长与 refollow 的可见性）；
- **预览 ↔ 正文双向同步**：只做单向，反向映射要读全文；
- **像素验收的边界**：`view/pixel_tests.rs` 是**合成帧 + 内存 DIB** 的自动断言
  （标签栏 / 树 / 浮层 / 结果列表 / 大纲 / 预览 / 光标 / 状态栏）；它不是窗口合成
  （无 DWM / 遮挡 / 多显示器），也不是 golden image（字形随字体版本变，不做逐像素
  比对），人眼验收仍只在既有截图证据里；

> **编辑成本的现状（如实记录，已定案不是缺陷）**：片段树的编辑是 **O(片段数)**，
> P2 的事务把晚期单键成本从 **192 µs 压到 24 µs**（3000 片段，低 8 倍），但**没有
> 改变复杂度**。不过它被两件事挡住：① 片段数只随**编辑次数**涨，不随文件大小涨
> （打开 1 GiB 文件时是 1 片）；② **保存会把片段数清零** —— `Ctrl+S` 成功后片段树
> 换回「单片段指向新文件」，与刚打开时的形状完全相同。
> 所以必须在**一次保存之前**把同一个文件改到**十几万次**才可能有感知
> （复跑：3,000 片 25 µs / 12,000 片 101 µs / 24,000 片 170 µs，预算 16 ms）。
> **这条不列为缺陷**，只保留 `benches/edit` 的硬断言当护栏。详见
> [phase-2/RESULTS.md §13.5](research/phase-2/RESULTS.md)。

> **`offset_of_line` 的现状（如实记录）**：编辑后的行号由片段树自己数 ——
> 命中片段边界读 0 字节，落在一片中间只读 `[0, offset)`。但**打开后第一次查询
> 仍要数到目标行为止**（与建索引同一笔账，只是发生在查询时）。详见
> [phase-2/RESULTS.md §13.2](research/phase-2/RESULTS.md)。

> **启动 T1 的口径（如实记录）**：本机 2026-11-24 傍晚的复跑里，`startup` 的
> T1 p50 是 **44–53 ms**（`t1_us_min` 35.7–38.8 ms），而阶段一在空闲机器上是
> **38.4 ms**。差异在 `window_shown`（系统合成延迟，从 20 ms 涨到 33.6 ms），
> 不在我们的代码里 —— 同一批复跑的 `open`/`keystroke`/`scroll` 全部无变化。
> 判据请看 `t1_us_min` 或空闲机器上的 p50。详见
> [phase-2/RESULTS.md §13.3](research/phase-2/RESULTS.md)。

### 阶段二实测（P9 现场复跑，与 RESULTS §12 的验收表同口径）

| 指标 | SPEC 目标 | 实测 | 状态 |
|---|---|---|---|
| 按键 → 屏幕更新（8 MiB） | ≤ 16 ms | **80 µs**（max 146 µs） | ✅ 200× 余量 |
| 按键 → 屏幕更新（1 GiB） | ≤ 16 ms | **88 µs**（max 167 µs） | ✅ 96× 余量 |
| 全文搜索 1 GB 出首结果 | ≤ 1 s | **1.7 ms**（有命中，P7）；`-Bench` 用的 `needle` 无命中 → 扫完 **436 ms** | ✅（口径见 [§13.4](research/phase-2/RESULTS.md)） |
| 视口高亮一屏 26 行 | ≤ 8 ms | **48 µs**（max 152 µs） | ✅ 167× 余量 |
| 高亮不影响输入 | — | `keystroke` 88 µs（P7 是 87–90 µs，无回归） | ✅ |
| 保存等长档写出字节 | 只写改动 | 1 GiB 改 1 字节 → **1 字节** | ✅ |
| 保存峰值额外内存 | 与文件大小无关 | **4,194,740 B**（8 MiB 与 1 GiB 相同） | ✅ |
| 保存全量重写（1 GiB） | — | **1.88 s**（257 段） | ✅ 有进度、可取消 |
| 搜索取消延迟 | NFR-2.4 | **0.49 ms**（预算 200 ms） | ✅ 400× 余量 |
| 四档降级 / 状态栏 | 可手动切换 | 四档 19/19/19/0 µs；`--tier` 可切 | ✅ |
| 超长行（单行 100 MB） | 不着色但状态推进 | `plain` 档；首屏 **1429 µs**、跳进 **119 µs** | ✅ |
| 打开 1 GiB 首屏 | < 5 ms（阶段一） | **189 µs** | ✅ |
| 滚动帧 p50 | ≤ 8 ms | **123 µs**；每帧 **131,072 B** | ✅ |
| 启动 T1 | ≤ 60 ms | p50 **44–53 ms** / min **35.7–38.8 ms** | ⚠️ 见 [§13.3](research/phase-2/RESULTS.md) |
| 扫描吞吐 8 线程 | > 30 GB/s（热缓存） | **4.923 GB/s**（冷读盘，加速 2.71×） | ⚠️ 与阶段一同因 |
| 测试 | 全绿、零警告 | **866 passed / 0 failed** | ✅ |

`.\run.ps1 -Verify` 一条命令可复跑构建零警告 + 全部测试 + 10 项基准硬断言（含 T3）。

### 阶段四实测（数字以 [RESULTS-phase-4.md](research/phase-4/RESULTS-phase-4.md) 为准）

| 指标 | SPEC 目标 | 实测 | 状态 |
|---|---|---|---|
| T3 冷启动 → 可输入（1 GiB） | ≤ 120 ms（NFR-1.2） | **47,233 / 67,833 µs**（两次收尾 `-Verify`；批次 0 为 43–50 ms） | ✅ |
| T3（8 MiB） | ≤ 120 ms | 45–53 ms | ✅ 同量级 |
| 软换行探针（100 行 × 127 列 @80） | 有超宽行时视觉行必须真的多出来 | **100 缓冲行 / 200 视觉行 / 折 100 次** | ✅ |
| `--diff` 1 GiB vs 1 GiB 峰值额外内存 | ≤ 8 MiB | **2,097,152 B**（相同 / 只改一字节同值） | ✅ |
| 行区间定位读量（1 GiB 第 100 万行） | ≤ 128 KiB | **98,424 B** | ✅ |
| 等长改写写出字节 | == 改动字节 | **120 B** | ✅ |
| 文档读量（`end_edit_without_undo`） | 0 B | **0 B** | ✅ |
| 测试 / 基准 / 自查 | 全绿、零警告 | **1528 passed / 0 failed**；15 个基准；`-Verify` 10 项全过 | ✅ |

### 阶段五实测（数字以 [phase-5/RESULTS-*.md](research/phase-5/) 为准）

| 指标（1 GiB `s1g.bin`） | 实测 | 状态 |
|---|---|---|
| 正则 `^abcdefghij` 首结果 | **15,078 µs** | ✅ |
| 正则 `abcdefghij` 首结果 | **42,997 µs** | ✅ |
| 正则 `abc[a-z]+j` 首结果 | **122,020 µs** | ✅ |
| 正则 `a.*z` 首结果 | **218,049 µs** | ✅ |
| 正则 `(a)\w+` 首结果（捕获组慢路径） | **244,047 µs** | ✅ |
| 正则 `a.*@` 无命中全扫 | **599,685 µs**（读 2,146,435,072 B） | ✅ 必需字节预筛 |
| 多光标 / 列选择 | 19 条新测试（18 条 shell + 1 条 conformance）：插入 / 删除 / 缩进 / 撤销单元 / 合并 / 全选 / 列选择 | ✅ |
| 软换行 × 折叠（光标/命中） | 5 条新测试（2 visual + 2 app + 1 conformance）：可见段表 / 上下移动 / 点击命中 | ✅ |
| 软换行 × 折叠（滚动/refollow） | 1 条新 scroll 测试 + 扩展 app / conformance：`ToPosition` / 滚轮步长 / 跟随落点 | ✅ |
| 自绘 UI 像素验收 | **10 条新测试**：`CreateDIBSection` + `draw_frame`，覆盖标签栏 / 树 / 浮层 / 结果 / 大纲 / 预览 / 光标 / 状态栏 / 五主题；抓到并修复「行号槽 / 正文覆盖 chrome」的真 bug | ✅ |
| 测试 | **1609 passed / 0 failed** | ✅ |

### 已实现 vs 未实现

> **这张表的判据**：每一行的状态都对着代码核过一遍，不是抄上一版的。
> 阶段三交付后本表**曾整整落后一个阶段**（多主题 / `Tab` / Markdown 强调 / 预览 /
> 大纲 / 折叠 / 文件树 / 快速打开 / 项目搜索 / 选区搜索十条仍写着「未实现」），
> 现在由 `crates/conformance` 的文档一致性测试守着，再落后就会红 ——
> 判据是「README 标了 ❌/⚠️ 的能力名，不得出现在阶段三交付总表里」。

| 能力 | 状态 | 说明 |
|---|---|---|
| 打开任意大小文件（分段映射 + 片段树） | ✅ **已实现** | 1 GiB 首屏 **189 µs**（P9），映射耗时与文件大小无关 |
| 首屏渲染（GDI `ExtTextOutW`，CJK / Tab / emoji） | ✅ **已实现** | 25 行正文 + 行号 + 状态栏 |
| 滚动（滚轮 / 键盘 / 滚动条） | ✅ **已实现** | 帧 p50 123 µs；每帧读 128 KiB 且与文件大小无关 |
| 跳转到行（`Ctrl+G`、`文件:行:列`） | ✅ **已实现** | 两者走同一条路径；无索引时显示 `≈` |
| 跳到末尾（`Ctrl+End`） | ✅ **已实现** | 反向切行，**36 µs**，读 64 KiB |
| 稀疏两级行索引 + 后台并行 + 侧车 | ✅ **已实现** | 1 GiB **231 ms**（冷侧车，P9）/ 6.8 ms（侧车命中）；索引内存 400 字节 |
| 编码识别（UTF-8/BOM/UTF-16/GB18030/Latin-1） | ✅ **已实现** | 只读前 1 MiB；非 UTF-8 会解码后再排版 |
| 换行识别（LF/CRLF/CR/混合主导） | ✅ **已实现** | 在**解码后**的文本上判（UTF-16 的 CRLF） |
| 语言识别（58 个变体） | ✅ **已实现** | 扩展名 → 文件名 → shebang → 首行正则 → 启发式。**认得 58 种，着色的 56 种**（**47 份独立定义** + 9 个借用别人的定义表）；剩下 **2 个回落纯文本**。见下方「2 个变体回落纯文本」与「语法高亮」两行 |
| 四档降级（完整/视口/结构/纯文本） | ✅ **已实现** | 打开时一次决定、永不提升；状态栏明示 |
| 超长行保护（单行 100 MB） | ✅ **已实现** | 首屏 **1429 µs**，截断在视口右缘，行号正确推进 |
| 二进制检测 / 只读打开 | ✅ **已实现** | `[二进制]` / `[只读]` 标记 |
| **命令行 `文件:行:列` 定位** | ✅ **已实现（R8）** | 走 `Ctrl+G` 同一条路径 |
| **`--wait`（阻塞到窗口关闭）** | ✅ **已实现（R8）** | 供外部工具 / AI 接口调用 |
| **`--json`（机器可读输出）** | ✅ **已实现（R8）** | 一行 JSON 到 stdout，退出码照旧 |
| **`--startuptime`** | ✅ **已实现** | 人读走 stderr，`--json` 时并成一行 |
| **片段树（平衡树，P1 已换）** | ✅ **已实现（P1）** | 语义零变化；编辑成本仍是 O(片段数)，见 [编辑成本现状](research/phase-2/RESULTS.md) |
| **数据层编辑（insert/delete/replace + 事务）** | ✅ **已实现（P2）** | 事务把晚期单键成本从 192 µs 压到 **24 µs**（3000 片，低 8×）；界面已由 P4b 接上 |
| 界面上的编辑（光标 / 按键 / 鼠标 / 输入） | ✅ **已实现（P4b）** | 方向键/Home/End/PgUp/PgDn/回车/退格/Delete、单击定位、双击选词、三击选行、拖动扩选；单键 p50 **88 µs**（1 GiB）/ **80 µs**（8 MiB）、每键读 **128 KiB**，与文件大小无关 |
| 撤销 / 重做 | ✅ **已实现（P3 数据层 / P4b 界面）** | `Ctrl+Z` / `Ctrl+Y`；一个撤销单元 = 一个已提交事务，连续输入合批、光标移动断开批次 |
| 编辑后的行号 | ✅ **已实现（P3）** | 片段树自己数（`line_of_offset`），不依赖全量索引 |
| 剪贴板（复制 / 剪切 / 粘贴） | ✅ **已实现（P4b）** | `Ctrl+C/X/V`；只在按键路径上访问剪贴板，启动耗时不受影响 |
| 保存（`Ctrl+S`，分层策略 + 原子替换） | ✅ **已实现（P5）** | 等长 → 原位写只写改动字节（1 GiB 改 1 字节 = 写 **1 字节**，**253,958 µs**，其中绝大部分是 `FlushFileBuffers`）；长度变化 → 全量重写 + `ReplaceFileW` 原子替换（1 GiB **1.88 s**，257 段）；峰值额外内存 **4,194,740 B**，与文件大小无关 |
| 保存的进度与取消 | ✅ **已实现（P5）** | 后台线程保存，状态栏 `保存中 42%`，`Esc` 取消；取消后目标文件不变、无残留临时文件 |
| 保存失败处理 | ✅ **已实现（P5）** | 磁盘空间预检（报「还差多少」）、只读拒绝、权限/路径错误；**不静默失败**，文档保持 dirty |
| 另存为（`Ctrl+Shift+S`） | ✅ **已实现（P6）** | 系统对话框 `GetSaveFileNameW`，**只在按键路径上**；另存后 `path()`/标题栏/状态栏/下次 `Ctrl+S` 全部跟随；跨卷/换目录自动升级成全量档；撤销栈清空（理由见 CHANGELOG）。隐藏开关 `--save-as <路径>` 走同一条路 |
| 关窗时的未保存确认 | ✅ **已实现（P6）** | 正文区三选一面板 `S 保存并退出 / N 不保存退出 / Esc 取消`；保存失败**不退出**；保存进行中关窗则等它完成。决策抽成可单测的 `close::decide`，不测 Win32 |
| 崩溃不丢数据（NFR-2.1） | ✅ **已实现（P6）** | 退出时把未保存内容写到 `%LOCALAPPDATA%\ProjectDocs\backup\`，文件名含原文件名+时间戳；下次打开同名文件时提示恢复（恢复动作 = 打开备份文件）。清理规则见 CHANGELOG |
| 标题栏 `*` 脏标记 | ✅ **已实现（P5/P6）** | `* ProjectDocs — <路径>`，保存后去掉；撤销回到保存点时也跟着去掉 |
| **语法高亮** | ✅ **已实现（P8 + 批次 0.5 + 0.6）** | 新 crate `crates/highlight`（纯 Rust、零 C 依赖、零启动成本）。**47 份声明式定义**（关键字/类型/字符串/注释/数字/函数名/元信息/Markdown 标记）；逐行状态机 + **稀疏检查点每 256 行** + **回扫上限 256 行**（超了就降级，绝不扫全文件）；单行 **500 µs** 预算（超了降级并在状态栏记 `⏱N`）；必含字符预筛省 **98%**；按 `Tier` 四档（完整/视口/结构/纯文本）。**一屏 26 行 48 µs，37 KB 与 7.4 MB 源码同量级** —— 着色成本只与「一屏多少行」有关。绘制按颜色区间分次 `SetTextColor`+`ExtTextOutW`（典型 **3 次/行**，不是逐字符）。**短板**：HTML 标签名未做、**Assembly 刻意不做**（助记符不是关键字，见上面那一行）、Haskell `{- -}` 与 Julia `#= =#` 的**嵌套**块注释未做（按「不嵌套」降级，与 Rust 三层块注释同一类偏差）；见下面一行 |
| **搜索 / 替换** | ✅ **已实现（P7）** | 三层：可见区（同步，微秒）/ 光标附近一屏（同步，毫秒）/ 全文件（后台线程 + 流式 + 可取消）。`Ctrl+F` 查找、`Ctrl+H` 替换；`Enter`/`F3` 下一处、`Shift+Enter`/`Shift+F3` 上一处、`Esc` 关闭（搜索中先取消）。大小写 / 全词可切（`Alt+C` / `Alt+W`）。**1 GiB 首结果 1.7 ms**（有命中）、扫完 **436 ms**（无命中，2.46 GB/s）/ 2.5 s（3500 万处命中）、取消延迟 **0.49 ms**、扫的字节数 = 文件大小。替换从后往前应用，**全部替换是一个撤销单元**。**正则未实现**（FR-3.3 是 P1），输入元字符会明确报「暂不支持正则」；替换预览只给前 K 处片段，**全量 diff 未实现** |
| **选区范围内搜索**（FR-3.5） | ✅ **已实现（批次 0.5）** | 搜索条里 `Alt+R` 开关。三条范围规则写死在 `search_panel::range` 且各有单测：开着 + 选区有效 → 只搜那一段（**快照**）；开着 + 选区已失效 → **降级成全文档并如实标注原因**（而不是悄悄搜不到）；关着 → 全文档 |
| **`Tab` 插入缩进**（FR-2.6） | ✅ **已实现（批次 0.2）** | 四种模式行为各自明确（正文 / `Ctrl+G` 输入条 / 搜索条 / 关窗面板）；按语言用 Tab 还是空格，`PDC_INDENT` 可覆盖；`keystroke` 无回归 |
| **多主题**（FR-4.4 前半句） | ✅ **已实现（批次 0.4）** | **5 套**：`dark`（默认，VS Code Dark+）/ `light` / `solarized-dark` / `high-contrast` / `monokai`。`F6` 热切换（循环），`PDC_THEME=<名>` 设启动默认值。11 个编译期颜色常量改成帧首取值；**5×20 项 BGR 断言**每套都跑（批次 2.1 加的 `tree_bg` / `tree_fg` / `tree_error_fg` 曾漏在断言表外，阶段六批次 −1 补齐，并由 `every_ui_colour_field_is_covered_by_the_bgr_assertion` 守着「字段数与断言表长度必须相等」） |
| **Markdown 强调（粗体 / 斜体）** | ✅ **已实现（批次 0.3）** | `**b**` / `*i*` / `***bi***` / 跨行强调各有测试；`Context` **仍是 1 字节**（编译期断言钉住）。**视觉上靠颜色区分** —— 正文只有一支 `lfWeight=400`，真粗体字形留后续 |
| **Markdown 大纲**（FR-5.4） | ✅ **已实现（批次 4.1）** | `Ctrl+Shift+O` 侧栏标题树，点击跳转。纯文本解析、**启动零新增解析**（`outline::OUTLINE_READS` 断言启动增量为 0）；读有上界（1 MiB / 2000 标题）并**如实标截断** |
| **Markdown 按标题折叠**（FR-5.3） | ✅ **已实现（批次 4.2）** | 显示行 ↔ 缓冲行的坐标映射；**不折叠时逐字节等价**（这条是硬断言）；六条坐标系测试 |
| **Markdown 自绘预览**（FR-5.5） | ✅ **已实现（批次 4.3）** | `Ctrl+Shift+V`。5 种块（标题/段落/列表/代码块/表格）分块渲染，**GDI 自绘、不嵌 WebView**（守住零 C 依赖与启动预算）。**不进首帧路径**；大文档滚动读量**恒定 75,776 B**（2.5 MB 与 39.9 MB 同值） |
| **预览 ↔ 正文滚动同步**（批次 4.4） | ✅ **已实现（单向）** | 正文滚动 → 预览跟随视口顶行的块。**只算相对位移、不读全文**，所以读量与文档大小无关。反向同步未做（见下方） |
| **文件树**（FR-6.1） | ✅ **已实现（批次 2.1）** | `Ctrl+B`，懒加载。**启动读目录 0 次**（`filetree::FS_READS` 断言，且被亲手造红复现过）；展开一个目录 0.68–0.80 ms（1000 文件） |
| **快速打开**（FR-6.2） | ✅ **已实现（批次 2.2）** | `Ctrl+P` 模糊匹配。20 万文件里输 3 字符 **max 11.5 ms**（预算 100 ms）；清单按需构建、**不碰启动路径** |
| **链式查询**（`文件:行` / `@符号` / `#文本`） | ⚠️ **部分实现（批次 2.3）** | `文件:行` **完整**；`#文本` 有上界（2000 文件 × 1 MiB，撞界标截断）；`@符号` 是**轻量模式索引**，不是真符号索引（不区分作用域、会被注释/字符串骗到）。三种写法各有单测 |
| **最近文件**（FR-6.3） | ✅ **已实现（批次 2.4）** | 按工作区隔离、**零配置可用**（不写配置文件也能工作，三条边界各有测试）；启动零 IO 新增（`recent::RECENT_READS`） |
| **项目级搜索**（FR-3.7） | ✅ **已实现（批次 3）** | `Ctrl+Shift+F`。遵守 `.gitignore`（注释/否定/尾 `/`/`**`/字符类/逐级合并/CRLF 全支持，27 条测试）；20 万文件**首结果 120 ms**（预算 1 s）、取消延迟 **max 267 µs**；结果列表自绘 + 虚拟化 + 点击导航 |
| **多文档 + 标签栏**（批次 1） | ✅ **已实现（批次 1.1 / 1.2）** | `editor a.txt b.txt` 各占一个标签；`Ctrl+Tab` / `Ctrl+Shift+Tab` 切换、`Ctrl+W` 关闭、单击切标签。**切标签不丢光标/选区/滚动位置**；每文件独立索引/撤销/侧车 |
| **选区管道**（`--select` / `--pipe`） | ✅ **已实现（批次 2.4，FR-7.2 / FR-7.3）** | `--select a:b` 输出选区；`--pipe-range a:b --pipe "<命令>"` 把选区喂给命令、输出到 stdout（**默认不写文件**）；`--in-place` 才写回（走 2.3 的同一条保存路径）。命令走 `Command::new(程序).args(参数)`，**不经过 shell**；`--pipe-cmd` 可重复、参数原样传递。`--json` 一行给 in/out 字节数、定位读量、`strategy` / `bytes_written` |
| **行区间读写**（`--lines` / `--replace`） | ✅ **已实现（批次 2.3）** | `--lines a:b <文件>` 写到 stdout；`--replace a:b <文件> --with-file|--with-text` 改完保存。定位走 `crates/core/src/lines.rs` 的 `.pdlines` 细粒度行锚点（**步长 48 KiB**、1 GiB 21,847 条），**只读一个步长**；改写走 `Document::end_edit_without_undo`（**不压撤销单元、不读全文**）+ 分层保存。**1 GiB 第 100 万行实测：定位读 98,424 B ≤ 128 KiB、等长写 120 B == 改动字节、文档读 0 B**；变长改写如实报 `rewrite`（1 GiB 全量）。侧车三项信任（len + mtime + 首 1 MiB 哈希），改完即失效 |
| **`--diff`（差异对比）** | ✅ **已实现（批次 2.1）** | `--diff <a> <b>` 输出行级统一 diff（`---` / `+++` / `@@` / `-+ ` 行）到 stdout，不开窗口，**成功即退出 0**（文件相同也是 0；差异由输出表达）。核心在 `crates/core/src/diff.rs`：字节级前后缀裁剪 + 中间段行表 + 小段 Myers / 大段前瞻贪心；**1 GiB vs 1 GiB 峰值额外内存 2 MiB**（相同与只改一字节都是）。`--json` 一行给 `identical` / `added` / `removed` / `hunks` / `bytes_read` / `table_bytes` / `unified_diff`。**如实边界**：中间段超过 12M 行 `degraded:true`（不假装逐行比较）；输出超过 16 MiB `truncated:true`。全量替换预览仍属 2.2 |
| 另存为时**换编码 / 换行符**（FR-2.8 后半段） | ✅ **已实现（批次 1.4）** | `--save-as <目标> --encoding <名> [--eol <名>]`，**永远是全量重写**（换编码后每个字节的含义都变，原位写不成立）。6 种编码（utf8/utf8bom/utf16le/utf16be/gb18030/latin1）+ 3 种换行。**语义是「导出」**：原文件不动、编辑器不接管目标（内存里的字节仍是源编码，接管会让下次 `Ctrl+S` 写坏它），要接着编辑就重新打开。分块转码，峰值内存与文件大小无关；Latin-1 的有损替换**如实计数**。交互式 `Ctrl+Shift+S` 仍只换路径（下拉框属于自绘 UI，另一批） |
| **HTML / XML 标签名着色** | ❌ **未实现** | 只着色属性字符串与注释；`<div>` 的 `div` 是默认色 |
| **2 个变体回落纯文本** | ❌ **未实现（部分刻意）** | 落到 `DEF_PLAIN` 的 2 个：**Assembly** / **PlainText**。**Assembly 是有意的**：x86/ARM 的助记符不是关键字（`mov`/`ldr`/`xor` 有几百条且随指令集增长），用「标识符 → 关键字表」这条判据会得到一张枚举不完的表加大量错色，所以宁可不着色。另有 9 个**借用**别人的表：Scala / Groovy / Gradle → Java、Dart / Swift → TS、ObjC → C、Dockerfile → Shell、Jsonc → Json、Scss → Css。**批次 0.5 已补齐 14 份**：Haskell / Elixir / Erlang / Clojure / Nim / Julia / R / LaTeX / Fortran / Matlab / Ada / VimScript / Protobuf / GraphQL。**批次 0.6 补了 2 份**：**Log**（行首时间戳 + 级别词）/ **Csv**（引号字段） |
| **Rust 块注释三层以上** | ⚠️ **已知偏差** | `Context` 只编码 2 层（为保 1 字节 O(1)），第三层会提前结束。真实代码里极少 |
| **自动换行**（软换行） | ✅ **已实现（批次 1.1a–d）** | 折行层 `crates/text/src/wrap.rs` 按**列**切视觉行（CJK 2 列、Tab 制表位；不拆宽字符；5120 列上界仍生效）。`RenderedRow` 携带 `seg` / `seg_index` / `start_col` / `offset` 四个坐标字段；`caret::VisualRow` 是「缓冲行 ⇄ 视觉行」的唯一映射。**已接线**：光标矩形 / 鼠标命中 / 选区 / 当前行高亮 / 行号槽（续行不重复画号）/ 滚轮与 PageUp/Down（按视觉行）/ Up/Down（跨续行保**视觉列**）/ 高亮（按缓冲行扫一次，区间按字节切到各段）/ `Ctrl+End`。**开关**：`--wrap`（列宽 = 窗口正文列数）、`--wrap-columns N`（隐含启用）、运行时 `Alt+Z`。**关掉时逐字节等价**（一条缓冲行一段，与 1.1 之前完全相同）。`--wrap-probe` 无屏幕实测：100 行 ×127 列 @80 → **100 缓冲行 / 200 视觉行 / 折 100 次**，且断言每段铺满缓冲行、段号与 `start_col` 连续。**已知边界**：与折叠同时开着时，`caret_page_now` / `translate_scroll_composed` / `composed_follow_target` 共用 `compose_visible_rows` 的可见段表（上下移动、加光标、点击、滚轮/Page、refollow 都按它）；**正文绘制**仍用连续缓冲行窗口（见「不能干什么」） |
| **IME 合成串渲染** | ✅ **已实现（批次 1.3）** | `WM_CHAR` 只收可打印字符（**不丢字符、不吞字符**，这条本来就成立）；本批次补上**候选框 / 合成串定位**：`paint` 每帧用 `AppState::caret_px` 算出「光标下一行」，经 `ImmSetCompositionWindow`（**客户区**坐标）与 `ImmSetCandidateWindow`（**屏幕**坐标，`ClientToScreen` 转一次）贴上去。定位算术（`composition_point` / `candidate_point`）是纯函数、7 条单测；光标不可见时不干预（交给系统）。**上屏的字符本来就对 —— 缺的只是位置**，所以没动输入路径 |
| **多光标 / 列选择**（FR-2.3） | ✅ **已实现（阶段五批次 2）** | `Editor` 用「主光标 + `extras`」模型（`normalize_cursors` 排序 / 去重 / 合并重叠选区）。`Ctrl+Alt+↑/↓` 加同列光标、`Ctrl+D` 加下一处、`Ctrl+Shift+D` 跳过一处、`Ctrl+Shift+L` 选中所有出现（选区或词，whole-word，最多 1 万处）、`Ctrl+单击` 加光标、`Alt+拖动` 列选择（每行一个光标）。插入 / 退格 / Delete / 缩进 / 反缩进 / 复制剪切对全部光标生效；多光标删除先合并重叠区间、再从后往前，**一次按键一个撤销单元**。绘制走 `caret_pixel` 的同一条坐标链；状态栏显示 `· N 个光标` |
| **正则搜索**（FR-3.3） | ✅ **已实现（阶段五批次 1）** | 零依赖 RE2 子集（`crates/core/src/regex.rs`，单遍无锚 Pike VM）：字面量 / `.` / 字符类 / `* + ? {n,m}`（含懒惰）/ `\|` / `(...)` / `^ $ \b \B \A \z` / `\d \w \s`；语法错误报**字节位置**。**不支持**反向引用 / 环视 / Unicode 属性类 / 非 ASCII 字符类；可匹配空串的模式被拒绝；单处匹配 ≤ **1 MiB**。开关：搜索条 `Alt+E`、命令行 `--regex`。1 GiB 首结果按模式 **15–216 ms**（`^abcdefghij` / `a.*z`）；无命中的 1 GiB 全扫约 **1.4 s**（`a.*@`，必需字节预筛后不再跑 VM） |
| **替换的全量 diff 预览**（FR-3.6） | ✅ **已实现（批次 2.2）** | 替换条里 `Alt+P`：按命中窗口生成真 hunk（与 `--diff` 共用 `Hunk` / `DiffLine`），写成**只读 `*.diff` 标签页**（滚动 / 搜索 / Diff 高亮 / 只读标记全部复用标签栏）。命令行 `--preview-replace --find … --replace-with … <文件>` 走同一条核心路径，**不写文件**、成功退出 0。没有可见差异时不生成空文件 |
| **替换的捕获组与 `\u \l \U \L`**（FR-3.6 后半） | ✅ **已实现（阶段五批次 1）** | 正则模式下 `$0` / `$1`–`$99` / `${n}`、`$$` 字面量 `$`；`\u \l` 修饰下一个字符、`\U \L` 到 `\E`。合法 UTF-8 用 Unicode 大小写（`ä`→`Ä`），非法字节退化为 ASCII。替换与预览（`Alt+P` / `--preview-replace`）用**同一条**展开规则；全部替换仍是一个撤销单元 |
| **预览 ↔ 正文双向同步** | ❌ **未实现（刻意）** | 只做正文 → 预览单向。反向映射要「预览的块 → 正文的绝对行」，那要读全文，会让「读量与文档大小无关」失守。阶段三 PLAN 原文：「只做单向也不影响交付」 |
| **实时重载**（文件被外部修改） | ✅ **已实现（批次 1.2）** | FR-1.8。用**指纹比对**（`len` + `mtime` 纳秒 + 是否存在）而不是 `ReadDirectoryChangesW` —— 后者要常驻目录句柄 + 一条阻塞线程，与「启动不新增 IO / 空闲不烧 CPU」冲突。检查挂在**消息间隙**上，`Watch::poll` 每 1 秒才真 `stat` 一次（空闲成本 = 一次 `Instant::elapsed`）。**干净文档自动重载**（「AI 写完、人看」的关键），**脏文档只提示**（`Ctrl+R` 按两次确认，自动重载会丢改动）；文件消失也提示。自己 `Ctrl+S` / 另存为之后 **rebless** 基线（否则每次保存都报「被外部改动」的假警报）。`--reload-probe --mutate none\|equal\|append\|delete` 可在无屏幕下造红（`equal` 等长覆写是靠 mtime 抓的唯一证据）|
| **落盘模式**（超内存阈值写临时文件） | ❌ **未实现** | FR-1.7：**只做了检测**（> 2 GiB 显示 `[落盘模式]`），没有真正落盘 |
| **主题导入标准格式**（FR-4.4 后半句） | ❌ **未实现** | 要解析 `.json` tokenColors / `.tmTheme`。5 套内置已交付；未排期 |
| **自绘 UI 的像素验收** | ✅ **已实现（阶段五批次 5）** | `crates/shell/src/view/pixel_tests.rs` 用 `CreateDIBSection` 把合成 `Frame` 画进内存 DIB，再读 BGRA：标签栏底色 / 活动标签 / 脏标记 / 文字墨迹、文件树底色 / 分隔线 / 行墨迹、快速打开输入条 / 浮层 / 选中条（含空候选）、结果列表、大纲、预览代码块、主 / 额外光标、状态栏、五套主题。**边界**：合成帧 + `draw_frame`，不是窗口合成或人眼验收；不做 golden glyph 逐像素比对 |

### 阶段一三条硬指标的实测

| 指标 | SPEC 目标 | 实测 | 状态 |
|---|---|---|---|
| 打开 1 GiB → 首屏 | < 5 ms | **0.174 ms** | ✅ |
| 打开 1 GiB → 全索引 | ≤ 400 ms | **167–213 ms**（冷侧车，8 线程；页缓存差异） | ✅ |
| 1 GiB 索引内存 | < 50 MB | **400 字节** | ✅ |
| 冷启动 → 首帧（T1，进程内） | ≤ 60 ms | **38.4 ms** | ✅ |
| 滚动帧 p50 | ≤ 8 ms | **101–123 µs**（P1 复跑 101 µs） | ✅ |
| 进程启动地板（跨进程） | < 20 ms | **13.0 ms** | ✅ |
| 单行 100 MB 不卡死 | — | 首屏 **1.432 ms** | ✅ |
| 滚动帧 **max** | ≤ 8 ms | **37.5 ms** | ⚠️ 跨 64 MiB 区间的首帧，见 [RESULTS §3.2](research/phase-1/RESULTS.md#32-滚动-frame_us_max--375-ms--8-ms取舍非缺陷) |
| 扫描吞吐 8 线程 | > 30 GB/s | **5.42 GB/s** | ⚠️ 该目标指「数据在内存」，见 [RESULTS §3.3](research/phase-1/RESULTS.md#33-扫描吞吐-542-gbs-vs-spec-73-的-345-gbs环境问题spec-口径已限定) |
| 1 TiB 全范围游走 | 附录 A 记 3.86 s | **24.9 s** | ⚠️ 每步跨 1 GiB 窗口，见 [RESULTS §3.4](research/phase-1/RESULTS.md#34-1-tib-全范围游走-249-s-vs-附录-a-的-386-s新发现需说明) |


<details>
<summary><b>各轮实测记录（R3–R7，保留作历史对照 —— <b>数字以 RESULTS.md 为准</b>）</b></summary>

> **阅读提示**：本折叠区是 R3–R7 当时的实测记录，用来追溯「为什么这么设计」。
> **当前有效的数字都在 [RESULTS.md](research/phase-1/RESULTS.md)**；两处不一致时以它为准
> （R8 复跑重新测了同一批指标，原因通常是页缓存状态不同，见 RESULTS §1 的逐项说明）。

R7 的结论：**超长行保护与四档降级 —— 状态栏明示档位，100 MB 的单行也不卡死**。

| 指标 | 结果 | 判据 |
|---|---:|---|
| 1 GiB（`s1g.bin`）档位 | **结构** | SPEC §8.2：≥ 200 MB ✓ |
| 8 MiB（`s8m.bin`）档位 | **完整** | < 20 MB 且 < 30 万行 ✓ |
| 档位判定耗时 | **0 µs** | 纯函数，不读文件 ✓ |
| 单行 200 万字符：打开+首屏 | **1,459 µs** | < 50 ms ✓ |
| 同上：跳进长行 / PageDown | **125 / 124 µs**（各 128 KiB） | < 50 ms 且与行长无关 ✓ |
| 单行 100 MB：打开+首屏 | **1,566 µs** | SPEC §11 阶段一 ✓ |

> **两个真 bug 是在做超长行验收时被逼出来的**（详见 [CHANGELOG](CHANGELOG.md)）：
> ① `next_char` 是对剩余字节整段调 `from_utf8` 的 **O(n²)** 实现，64 KiB 单行窗口要
> **70.9 ms** —— 也就是说「单行 100 MB 不卡死」在 R7 之前其实**不成立**，只是没有测试
> 碰过这种形状；改成定长校验后 **602 µs**（118×），并与标准库 300 组随机字节逐串对拍。
> ② 状态栏容量估算偏小 4 倍（`26` vs 实测 `71` 码元），加了第八段档位之后被截成 `[…`，
> NFR-3.4 直接失守 —— 重新标定并让「纯文本」语言段不再重复出现在末段。

R5 的结论：**能真正浏览 1 GiB 文件**，**滚动帧 150 µs**（目标 ≤ 8 ms），
**每帧只读 128 KiB**、与文件大小无关。

| 指标 | 1 GiB | 8 MiB | 目标 |
|---|---:|---:|---|
| 滚动帧 p50（`scroll --runs 100`） | **150 µs** | **126 µs** | ≤ 8 ms ✓ |
| 滚动帧 p90 | 214 µs | 153 µs | — |
| **每帧读取量 p50** | **131,072 B** | **131,072 B** | ≤ 128 KiB 且与大小无关 ✓ |
| 跳到最后一行（`--jump-end`） | **61 µs** | — | < 5 ms ✓ |
| 跳到末尾读量 | 65,536 B | — | ≤ 64 KiB ✓ |

> **「与文件大小无关」的直接证据**就是那张表的 `bytes_read_per_frame_p50`：
> 1 GiB 与 8 MiB 报出**同一个数**（131,072 B = 128 KiB）。帧耗时会被缓存与调度影响，
> 但「这一帧读了几个字节」是一个硬事实 —— 谁把读取写成 `read_range(0, len)`，
> 这个数字会立刻变成文件大小。
>
> **如实归因**：`frame_us_max` 的 41 ms 不是稳态 —— 它是**跨入新的 64 MiB L1 区间
> 的那一帧**（一次性建好该区间的 1 MiB 细锚点）。用户跨过 64 MiB 需要按 15,000 次
> PageDown，所以「首帧稍慢、之后每帧 150 µs」是正确的取舍；反过来（每帧都扫
> 64 MiB）才是不可接受的。详见 [CHANGELOG](CHANGELOG.md) 里的 R5 条目。

R4 的索引结论（它是 R5 的前提）：1 GiB 全索引 **226 ms**（≤ 400 ms）、
索引内存 **400 字节**、侧车命中 **1.6 ms**、首帧比索引早 116 ms。

实测（当时，`bw` 各 3 轮 / `open` 各 10 次）：

| 线程数 | 1 GiB 索引 p50 | 吞吐 | 加速比 |
|---|---:|---:|---:|
| 1 | 1,200 ms | 0.90 GB/s | 1.00× |
| 2 | 637 ms | 1.69 GB/s | 1.88× |
| 4 | 362 ms | 2.97 GB/s | 3.32× |
| **8** | **226 ms** | **4.74 GB/s** | **5.30×** |
| 16 | 170 ms | 6.32 GB/s | 7.07× |

> **索引绝不阻塞首帧**（NFR-2.4）。实测 trace：`index_background_start` 在
> **14,998 µs**，`first_frame_committed` 在 **65,137 µs**，索引在 **181,929 µs**
> 才完成 —— 首帧比索引早 116 ms。侧车命中时索引在打开路径上就绪
> （`index_sidecar_hit` 1.7 ms，仍在首帧之前）。

R3 的实测（保留作对照）：8 MiB 首屏布局 128 µs、1 GiB 150 µs —— 文件大 128 倍，
布局只多 1.2 倍，因为两者都只读 64 KiB。

> **R3 对 T1 的观察**：R3 的首帧要画 25 行正文 + 25 个行号（R2 只有一行自检文字），
> 但 `first_paint` 的 delta 仍在 **11–15 ms**，与 R2 的 **10–13 ms** 同档 —— GDI 的
> `ExtTextOutW` 每行约 0.084 ms（[GDI-ASSESSMENT §3.2](research/gui-mode/GDI-ASSESSMENT.md)），
> 25 行约 2 ms，被冷启字形栅格化掩盖了。T1 的波动主要来自 `window_shown`（26–42 ms，
> 系统合成延迟），不是正文渲染。

R2 的结论（`SW_SHOWNOACTIVATE` 与 T1）：`SW_SHOW` ≈ 100–110 ms vs
`SW_SHOWNOACTIVATE` ≈ 9–14 ms（差 10 倍）；两种启动顺序 T1 p50 只差 0.5 ms。

</details>

截图（肉眼验收）：

| 截图 | 验证什么 |
|---|---|
| [p4-edit-smoke.png](research/gui-mode/data/shots/p4-edit-smoke.png) | **P4b 编辑** —— 光标（第 3 行行首 2 px 竖条）、当前行高亮带、选区深蓝底（`#264F78`）、状态栏 `行 3, 列 15 · 选中 28 字`、中文/emoji/Tab 对齐（998×569，本机 200% DPI） |
| [p4-edit-readonly.png](research/gui-mode/data/shots/p4-edit-readonly.png) | **P4b** —— `--readonly` 打开：状态栏 `[只读]`，编辑被拒绝 |
| [p8-highlight-rust.png](research/gui-mode/data/shots/p8-highlight-rust.png) | **P8 语法高亮** —— Rust：注释绿、关键字蓝、类型青、`#[derive]` 品红、函数名亮青 |
| [p8-highlight-markdown.png](research/gui-mode/data/shots/p8-highlight-markdown.png) | **P8** —— Markdown：标题/引用/列表/**任务框**/表格/行内代码 |
| [p8-highlight-1g.png](research/gui-mode/data/shots/p8-highlight-1g.png) | **P8** —— **1 GiB** 的 `.rs`：与 446 字节样例**画面完全相同**（着色与文件大小无关） |
| [r7-s1g-structural.png](research/gui-mode/data/shots/r7-s1g-structural.png) | 1 GiB → 状态栏 `[结构]`（`s1g.bin — 1,073,741,824 字节 · UTF-8 · LF · 8,947,849行 · 行 1 · **结构**`）|
| [r7-s8m-full.png](research/gui-mode/data/shots/r7-s8m-full.png) | 8 MiB → 状态栏 `[完整]` |
| [r7-longline-2m.png](research/gui-mode/data/shots/r7-longline-2m.png) | 单行 **200 万字符**：第 4 行被截断在视口右缘、不卡死、状态栏 `[纯文本]` |
| [r7-longline-truncated.png](research/gui-mode/data/shots/r7-longline-truncated.png) | 单行 **100 MB**：1 行 × 40 万列被截断，仍能画出首屏 |
| [r5-mid-5m.png](research/gui-mode/data/shots/r5-mid-5m.png) | 1 GiB 跳到**第 5,000,000 行**：行号槽 `5000000`–`5000011` |
| [r5-end.png](research/gui-mode/data/shots/r5-end.png) | `Ctrl+End` 跳到**末尾**：行号 `8947834`–`8947845` |
| [r4-index-done.png](research/gui-mode/data/shots/r4-index-done.png) | 1 GiB 文件，索引完成后回填 `共 8,947,840 行` |
| [r3-cjk-width.png](research/gui-mode/data/shots/r3-cjk-width.png) | CJK 宽度 / Tab / emoji / 长行裁剪 |

> **P6（另存为 / 未保存确认 / 崩溃备份）没有截图** —— 这三件事都不在「一帧画面
> 能证明」的范围内：另存为会弹系统对话框（自动化无法点掉，改用 `--save-as` 扫描
> 同一条代码路径），未保存确认与备份由 39 条单测覆盖（`close` / `recovery` /
> `savedialog`）。如实记录，不用一张看不出差别的图充数。
> P7（搜索替换）同理：搜索条是正文区顶部的一行，`p4-edit-smoke.png` 已经展示了
> 同一条「自绘输入条」通道的样子。


> R7 的截图用 [shot-window.ps1](research/gui-mode/shot-window.ps1)（只截编辑器**窗口矩形**）。
> 截整屏的 `shot.ps1` 这几次被别的窗口抢了前台，状态栏被盖住 —— 同一个缺陷也让
> 「状态栏文字画了但没截到」看起来像 bug（`PDC_DEBUG_VIEW=1` 报 `status_units=64
> status_w=901px`，说明字是画了的，只是那次合成还没落屏）。

R3 的实测（保留作对照）：8 MiB 首屏布局 128 µs、1 GiB 150 µs —— 文件大 128 倍，
布局只多 1.2 倍，因为两者都只读 64 KiB。

> **T1 口径的最终结论（R8 定案）**：T1 = **`main` 第一行 → 首帧被 DWM 接受**，
> 实测 **38.4 ms**（20 个新进程的 p50），目标 ≤ 60 ms。**「进程创建 → 首帧提交」
> （T2）是另一个量**：进程启动地板 13.0 ms（`probe`，跨进程实测）+ T1 ≈ **51 ms**，
> 目标 ≤ 80 ms。两者都达标，但**不能混用一把尺子**。
> 详细推导：[RESULTS §3.1](research/phase-1/RESULTS.md#31-启动指标t1--t2--t3-的口径不成立口径问题已修订-spec)。
>
> **T3（可输入）曾超预算 9 倍，现已达标**：`main` →「窗口已显示 + 首帧已提交 +
> 编辑器已建 + 启动路径再无阻塞工作」，目标 ≤ 120 ms。
>
> | | 1 GiB | 8 MiB |
> |---|---|---|
> | 修复前（阶段三） | p50 **1055 ms** | ~13 ms |
> | **修复后（阶段四 §3）** | **43–50 ms** | **45–53 ms** |
>
> **两个尺寸现在同一量级 —— 「与文件大小无关」这条主张在启动路径上也成立了。**
>
> 这 1 秒的来源曾被**两次猜错**（先猜 `finalize_t1`，实测只有 **4.48 ms**；再猜
> `main` 的显式代码，也不是）。真正的原因是 `app.rs` 建 `Editing` 时那一行
> `doc.offset_of_line(top_line)`：打开后片段行数未知，它回退到**按 I/O 数行**，
> 于是把整个 1 GiB 扫了一遍去回答一个**它本来就知道的答案**（`top_line == 0`）。
> 实测 **1,056,855 µs**，≈0.97 ms/MB —— 与当年记的梯度逐字节吻合。
> 修法是直接给 0（打开路径上 `top_line` 恒为 0，四条论证 + `debug_assert` 守着）。
> 完整取证与三条被排除的解释：**[T3-INVESTIGATION.md](research/phase-4/T3-INVESTIGATION.md)**。
>
> 这条缺陷从登记到定位**跨了一整个阶段**，原因值得记：阶段三量的是 T3 的
> **绝对值**梯度，然后去**首帧之前**找线性项 —— 而它在首帧**之后**。把「T3 − T1
> 净增量」当成被测量重新扫一遍，才一次打点就钉死在那一行。

截图（肉眼验收，见 [research/gui-mode/data/shots/](research/gui-mode/data/shots/)）：

| 截图 | 验证什么 |
|---|---|
| [r3-1gib-first-screen.png](research/gui-mode/data/shots/r3-1gib-first-screen.png) | 1 GiB 文件首屏：真实文本、行号 1–25、状态栏 `1,073,741,824 字节 · 行 1` |
| [r3-cjk-width.png](research/gui-mode/data/shots/r3-cjk-width.png) | CJK 宽度（每字 2 列）、Tab 制表位（4 列）、emoji、长行裁剪、深色主题 |

## 快捷键

全部输入都走 `app::ScrollOp` 邮箱 —— 窗口过程只查表、投邮箱，真正的动作发生在
主线程的消息间隙（P6 已验证这条路径不会和 `wnd_proc` 抢状态）。

| 键 | 作用 | 备注 |
|---|---|---|
| `Ctrl+Z` / `Ctrl+Y` | 撤销 / 重做 | 一个撤销单元 = 一个已提交事务；连续输入合批、光标移动断开批次 |
| `Ctrl+S` / `Ctrl+Shift+S` | 保存 / 另存为 | 保存有进度、可 `Esc` 取消；另存为弹系统对话框 |
| `Ctrl+F` / `Ctrl+H` | 搜索 / 替换 | 同 `Ctrl+G` 输入条通道（正文区顶部自绘，零新窗口类） |
| `Ctrl+G` | 跳转到行 | 输入条在正文区顶部 |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | 复制 / 剪切 / 粘贴 | 只在按键路径上访问剪贴板 |
| `Ctrl+A` | 全选 | |
| `Ctrl+Alt+↑` / `Ctrl+Alt+↓` | 在主光标上 / 下方加一个同列光标 | 折叠 / 软换行时按可见行；到顶 / 底不重复加 |
| `Ctrl+D` / `Ctrl+Shift+D` | 加下一处匹配 / 跳过一个匹配 | 没有选区时先选中光标下的词 |
| `Ctrl+Shift+L` | 选中所有出现 | 当前选区或词；最多 1 万处 |
| `Ctrl+单击` / `Alt+拖动` | 加一个光标 / 列选择 | 列选择每行一个光标 |
| `Tab` / `Shift+Tab` | 插入缩进 / 反缩进 | 按识别出的语言决定 Tab 还是空格；`PDC_INDENT` 可覆盖（批次 0.2） |
| `Ctrl+↑` / `Ctrl+↓` | 视口首行 / 末行 | 与 `Home` / `End`（行首尾）不同 |
| `Ctrl+Home` / `Ctrl+End` | 文档首 / 末 | `Ctrl+End` 走反向切行，36 µs、读 64 KiB |
| `Home` / `End` | 行首 / 行尾 | |
| `←/→/↑/↓`（可加 `Shift`） | 移动光标 / 扩选 | `Ctrl+←/→` 按词移动 |
| `PgUp` / `PgDn` | 上下翻页 | |
| `Enter` | 换行（按文件的 EOL 风格） | |
| `Backspace` / `Delete` | 退格 / 删除 | 退格会整条吃掉 CRLF |
| `Alt+C` / `Alt+W` / `Alt+E` | （搜索条里）大小写 / 全词 / 正则 | 只在搜索条开着时生效；`Alt+E` 是 FR-3.3 |
| `Alt+R` / `Alt+P` | （搜索条里）仅在选区 / 全量替换预览 | `Alt+P` 只在替换条里 |
| `Esc` | 关闭输入条 / 先收起多光标 / 取消保存 | 搜索还在跑时先取消（再按一次才关闭） |
| **`Ctrl+B`** | **文件树侧栏开 / 关** | 懒加载，**启动读目录 0 次**（2.1） |
| **`Ctrl+P`** | **快速打开浮层** | 模糊匹配 + `文件:行` / `@符号` / `#文本` 链式查询（2.2 / 2.3） |
| **`Ctrl+Shift+F`** | **项目级搜索** | 遵守 `.gitignore`；与文件树、大纲**互斥**（同一条垂直通道，3.2） |
| **`Ctrl+Shift+O`** | **Markdown 大纲侧栏** | 标题树，点击跳转（4.1） |
| **`Ctrl+Shift+V`** | **Markdown 自绘预览开 / 关** | 与正文滚动**单向**同步（4.3 / 4.4） |
| **`F6`** | **循环切换主题** | 5 套：dark / light / solarized-dark / high-contrast / monokai（0.4）；`PDC_THEME` 设启动默认 |
| **`Ctrl+Tab` / `Ctrl+Shift+Tab`** | **下一个 / 上一个标签** | 不丢光标、选区、滚动位置（1.2） |
| **`Ctrl+W`** | **关闭当前标签** | 有未保存改动时先问；最后一个标签关不掉 |

**鼠标**：单击定位光标、双击选词、三击选行、按住拖动扩选、滚轮滚动。

**关窗时的三选一面板**（有未保存改动时出现）：

| 键 | 作用 |
|---|---|
| `S` | 保存并退出 |
| `N` | 不保存退出（**仍会写一份崩溃备份**） |
| `Esc` | 取消，回到文档 |

**搜索条 / 替换条里**（搜索条是**第三级**模式拦截：关窗面板 > 输入条 > 搜索条）：

| 键 | 作用 |
|---|---|
| `Enter` / `F3` | 下一处 |
| `Shift+Enter` / `Shift+F3` | 上一处 |
| `Alt+C` / `Alt+W` | 切换「大小写敏感」/「全词」 |
| `Alt+R` | 切换「**仅在选区**」（FR-3.5）。选区失效时**降级成全文档并标注原因** |
| `Alt+P` | **全量替换预览**（2.2）：打开只读 `*.diff` 标签页 |
| `Tab` | 在「查找」/「替换为」之间切换（替换条） |
| `Ctrl+Enter` | 替换当前这处（替换条） |
| `Alt+Enter` | **全部替换**（替换条；一个撤销单元） |
| `Esc` | 关闭并回正文；**搜索还在跑时先取消**（再按一次才关闭） |

搜索条开着时，**除上表之外的按键一律被吞掉**（不会漏进正文）——
与 `Ctrl+G` 输入条、关窗面板同一条纪律。

**快速打开浮层里**（`Ctrl+P`）：

| 键 | 作用 |
|---|---|
| 直接打字 | 模糊匹配候选；`文件:行` / `@符号` / `#文本` 三种链式写法各有判据 |
| `↑` / `↓` | 在候选里移动 |
| `Enter` / 单击 | 打开选中的那一个（`文件:行` 会跳到那一行） |
| `Esc` | 关闭浮层 |

**文件树 / 大纲侧栏里**：单击行选中、单击箭头或双用途行展开/收起、拖动滚动条；
`Ctrl+B` / `Ctrl+Shift+O` 再按一次收起（与项目搜索结果三选一，同一条垂直通道）。
**键盘导航（方向键在树里上下走）未做** —— 记在阶段三 L21。

## 文档

| 文档 | 内容 |
|---|---|
| [research/phase-1/RESULTS.md](research/phase-1/RESULTS.md) | **阶段一成果汇编** — R1–R8 实测表、与 SPEC 的偏差归因、可复跑说明 |
| [research/phase-2/RESULTS.md](research/phase-2/RESULTS.md) | **阶段二成果汇编** — P0–P9 实测表（验收总表 / 未实现清单 / 12 条定量断言的诚实性抽查 / 阶段二 bug 总表 / 可复跑命令）。**阶段二的数字以它为准** |
| [research/phase-3/PLAN.md](research/phase-3/PLAN.md) | **阶段三（上）计划** — 已拍板决策、批次分解（开工包 / 多文档 / 文件树 / 项目搜索 / Markdown 自绘预览）、待定项与「明确不做」清单。**这是计划，不是成果** |
| [research/phase-3/RESULTS.md](research/phase-3/RESULTS.md) | **阶段三批次 0 成果** — 开工包六项实测（含 search 假断言的造红/变绿、T3 的 1055 ms 超预算与它的归因纠错）、遗留清单、并行 agent 的流程教训。**批次 0 的数字以它为准** |
| [research/phase-3/RESULTS-batch-1.md](research/phase-3/RESULTS-batch-1.md) | **阶段三批次 1 成果** — 多文档模型：`Documents` 容器 + `active` 间接层、标签栏、每文件独立索引/侧车。含「5 文档互不干扰」与「1.3 的假断言」两条方法论记录 |
| [research/phase-3/RESULTS-batch-2.md](research/phase-3/RESULTS-batch-2.md) | **阶段三批次 2 成果** — 文件树 + 快速打开 + 链式查询 + 最近文件。含「启动零目录读取」那条能红的断言与它被实测造红的证据、20 万文件 3 字符 8 ms 的口径 |
| [research/phase-3/RESULTS-batch-3.md](research/phase-3/RESULTS-batch-3.md) | **阶段三批次 3 成果** — 项目级搜索：`.gitignore` 解析、结果列表虚拟化、**三份扫描实现收敛成两份**（含为什么不该合成一份）。首结果 120 ms、取消延迟 267 µs |
| [research/phase-3/RESULTS-1.3.md](research/phase-3/RESULTS-1.3.md) | **阶段三批次 1.3 细部核实** — 每文件独立索引 / 侧车 / 撤销。含那条被抓出来的假断言（「关闭耗时 < 100 ms」与「`Drop` 也置标志」） |
| [research/phase-3/RESULTS-2.2.md](research/phase-3/RESULTS-2.2.md) | **阶段三批次 2.2 细部核实** — 快速打开的口径与 20 万文件实测的取数方式 |
| [research/phase-3/RESULTS-phase-3.md](research/phase-3/RESULTS-phase-3.md) | **阶段三总汇编** — 五批交付总表、与计划的偏差归因（**T3 超预算 9 倍且根因未定位**）、三条方法论收获、并行流程事故的复盘。**阶段三的数字以它为准** |
| [research/phase-4/PLAN.md](research/phase-4/PLAN.md) | **阶段四计划** — 欠账清单（T3 字段 bug / README 与 `--help` 对账 / 探针假判据 / 15 个语言变体）、编辑体验（自动换行 / 实时重载 / IME / 换编码）、可编程接口（`--diff` / 行区间读写 / `--pipe`），以及一条**并行的 T3 独立调查**。**这是计划，不是成果** |
| [research/phase-4/T3-INVESTIGATION.md](research/phase-4/T3-INVESTIGATION.md) | **T3 根因调查（已定位）** — 超预算 9 倍的那 1 秒**不在**消息派发、**不在**诊断输出、**不在**索引线程，而是 `app.rs:5316` 的 `offset_of_line` 在首帧之后扫完了整个文件（实测 **1,056,855 µs**）。含排除 A/B/C 三个解释的实测与一处测量陷阱 |
| [research/phase-4/RESULTS-batch-0.md](research/phase-4/RESULTS-batch-0.md) | **阶段四批次 0 成果** — 七项欠账清偿：`t3_us` 恒 0、探针的 0 命中判据、README/`--help` 对账 + 7 条一致性测试、语法定义 31 → 47、T3 从 1055 ms 到 43–50 ms。含三套语言计数口径的对账与三处如实记录的已知缺口 |
| [research/phase-4/RESULTS-batch-1.md](research/phase-4/RESULTS-batch-1.md) | **阶段四批次 1 成果** — 编辑体验四项：另存为换编码（流式转码，27+10 单测）、实时重载（指纹比对，12 单测）、IME 定位（7 单测），以及**只交付了折行层 + 探针而没接实时编辑器**的软换行（缺视觉行映射，接了会把光标画错行）。含 Transcode 首版四个真 bug 与一条环境问题 |
| [research/phase-4/RESULTS-batch-2.md](research/phase-4/RESULTS-batch-2.md) | **阶段四批次 2 成果** — 可编程接口四项：`--diff`（1 GiB vs 1 GiB 峰值 2 MiB）、全量替换预览（`Alt+P` 只读 diff 标签页 + `--preview-replace`）、行区间读写（1 GiB 改第 100 万行**读 98,424 B / 写 120 B / 文档读 0 B**）、选区管道（`--select` / `--pipe`，不经过 shell）。含 4 条真 bug 与「按行设步长」那条方法论记录 |
| [research/phase-4/RESULTS-phase-4.md](research/phase-4/RESULTS-phase-4.md) | **阶段四总汇编** — 三批 + T3 调查的交付总表、验收总表（T3 47,233–67,833 µs / `--diff` 峰值 2 MiB / 行区间读写 98,424 B 与 120 B）、偏差归因、15 条真 bug 与收尾时两个环境问题、下一阶段候选。**阶段四的数字以它为准** |
| [research/phase-5/RESULTS-regex.md](research/phase-5/RESULTS-regex.md) | **阶段五批次 1 成果** — 正则搜索 + 捕获组：零依赖 RE2 子集（单遍无锚 Pike VM）、`Alt+E` / `--regex`、`$1` / `${n}` / `\u \l \U \L`、1 GiB 首结果 15–244 ms、无命中全扫 0.6 s。含支持的语法、7 条真 bug、如实边界与可复跑命令 |
| [research/phase-5/RESULTS-multicursor.md](research/phase-5/RESULTS-multicursor.md) | **阶段五批次 2 成果** — 多光标 / 列选择：主光标 + `extras` 模型、排序/去重/合并、`Ctrl+Alt+↑↓` / `Ctrl+D` / `Ctrl+Shift+L`、`Alt+拖动` 列选择、多光标编辑一个撤销单元、绘制与状态栏。含 15 条 editor 测试、2 条 caret 测试、1 条键位测试、1 条 conformance 测试与如实边界 |
| [research/phase-5/RESULTS-wrap-fold.md](research/phase-5/RESULTS-wrap-fold.md) | **阶段五批次 3 成果** — 软换行 × 折叠合成：`compose_visible_rows` 把折叠可见行按 `layout_line` 展开成可见段表；`caret_page_now` 上下移动、`hit_folded_wrap` 鼠标命中都读同一张表。含 2 条 visual 测试、2 条 app 测试、1 条 conformance 测试；滚动/跟随由批次 4 接续 |
| [research/phase-5/RESULTS-scroll-fold.md](research/phase-5/RESULTS-scroll-fold.md) | **阶段五批次 4 成果** — 滚动 / refollow 合成：`ScrollRequest::ToPosition` + `translate_scroll_composed` 把滚轮/Page 步长按可见段表算；`composed_follow_target` 让 refollow 用同一张表决定顶行/顶段。含 1 条 scroll 测试、扩展 app/conformance 与「正文绘制仍连续」的如实边界 |
| [research/phase-5/RESULTS-ui-pixels.md](research/phase-5/RESULTS-ui-pixels.md) | **阶段五批次 5 成果** — 自绘 UI 像素验收：`CreateDIBSection` + `draw_frame` 在内存 DIB 里真画一帧，读 BGRA 断言 10 组组件颜色/墨迹；抓到并修复「行号槽盖住标签栏 / 快速打开 / 全窗预览」的真 bug。含边界（合成帧、非 golden、非窗口合成） |
| [SPEC.md](SPEC.md) | **需求与设计说明书** — 需求、架构、数据模型、性能设计、实施计划（§11 / §13 已按阶段二–五实测修订，修订处标了「修订」） |
| [CHANGELOG.md](CHANGELOG.md) | **变更记录** — R0–R9 / P0–P9 与阶段四、阶段五各批的完整变更，含「现在能干什么 / 不能干什么」一览 |
| [GUI-DEV-MODE.md](research/gui-mode/GUI-DEV-MODE.md) | **GUI 开发模式调查报告** — 选型结论、本机启动实测、待验项、开工建议 |
| [Q-INVESTIGATION.md](research/gui-mode/Q-INVESTIGATION.md) | **自建 UI 未决问题实测** — 推翻 2 条第一阶段结论，新增 WARP 路径 |
| [LEFTOVERS.md](research/gui-mode/LEFTOVERS.md) | **遗留问题实测** — 字形回退与 WARP 接管；原生 Win32 决策记录 |
| [research/gui-mode/README.md](research/gui-mode/README.md) | 测量口径与一键复跑说明 |

## 行索引（R4）

`crates/core/src/index.rs` —— 两级稀疏锚点（SPEC §5.2）：

| 级别 | 步长 | 何时建立 | 1 GiB 条目数 | 单次查询要扫 |
|---|---|---|---|---|
| **L1** | 64 MiB | 后台全量扫描 | 16 + 1 哨兵 | ≤ 64 MiB |
| **L2** | 1 MiB | 用户访问到该区域时按需（`ensure_l2`） | 单区 64 | ≤ 1 MiB |

**行号是全局绝对行号**（不是区域相对行号）—— 这一点写在 `Anchor` 的文档、`merge_prefix_sums`
的注释与 `l2_anchors_carry_absolute_line_numbers` 单测里各一遍，因为它是两级合并时
唯一真正容易写错的地方。

**并行**：每个任务扫一个 L1 区间，只产出 `(区间起点, 区间内行尾数)`；收敛后主线程按区间
顺序做**前缀和**得到绝对行号。区间之间唯一的耦合是「前一个区间末尾的裸 `\\r` 是否与后一个
区间首字节的 `\\n` 构成 CRLF」，由 `EolCounter` 的跨块状态处理 ——
`parallel_and_sequential_agree` 与 `chunked_scan_matches_single_pass` 把切点压在 `\\r\\n`
中间逐字节对拍。

**取消**：`Arc<AtomicBool>`，每个 4 MiB 步检查一次（1 GiB 最坏响应几毫秒）。
取消后保留已完成部分，`complete = false`，行号变估算（`≈ N 行`）。

**侧车** `.pdindex`（`crates/core/src/indexfile.rs`）：56 字节头（魔数 `PDCIDX01` +
版本 + `file_len` + `mtime`(i128 纳秒) + 首 1 MiB 的 FNV-1a + `line_count` +
`anchor_count`）+ 锚点数组。三项全匹配（len + mtime + 首 1 MiB 哈希）才信任，否则
**静默重建**；写入用临时文件 + 原子 rename。哈希**只读首 1 MiB** —— 打开路径不得读更多。

**基准**（每个只回答一个问题，SPEC §13）：

| bin | 回答什么 |
|---|---|
| `gen` | 能不能秒级造出指定大小/行密度的测试文件？ |
| `open` | 打开要多久？与文件大小有关吗？（映射 / 首屏 / 全索引） |
| `bw` | 扫描吞吐与线程扩展性 —— SPEC §7.3 的直接验证 |
| `probe` | 进程启动地板有多高？（**跨进程**实测） |
| `tb2` | 超大文件（1 TiB 稀疏）偏移运算与窗口滑动是否仍与 32 位无关 |
| `scroll` | 滚动每帧多久、读多少字节？（「滚动不读全文」的唯一直接证据） |
| `edit` | 编辑成本随**片段数**还是随**文件大小**增长？（txn = 生产路径 / raw = 旧路径） |
| `startup` | 真启动一次 editor，T1（main → 首帧提交）是多少？ |
| `tier` | 这个文件被判到哪一档？超长行会不会卡死？ |
| `keystroke` | 一次按键（插入→提交→跟随→重排一屏）多久、读多少字节？8 MiB 与 1 GiB 必须同一量级（NFR-1.5） |
| `save` | 保存要多久、峰值额外内存多少、等长档是否真的只写改动字节？（NFR-2.2 / §6.3） |
| `search` | 1 GB 里搜一个词组：多久出首结果（NFR-1.7 的 1 s）、多久扫完、扫了多少字节、取消延迟？ |
| `highlight` | 一屏 26 行着色多久（≤ 8 ms？）、回扫 256 行代价、四档各是多少？（§8.1 / §8.2） |
| `diff` | 比较两个文件要多久、**峰值额外内存多少**？1 GiB vs 1 GiB 的上界是多少？（2.1） |
| `lines` | 1 GiB 改第 100 万行**读多少字节、写多少字节**？（2.3：读 ≤ 128 KiB、写 == 改动字节） |

```powershell
# 一把梭：全部 15 个 bin（30+ 行 JSON），结果落 benchdata\results\<stamp>.json
.\run.ps1 -Bench
.\run.ps1 -BenchOnly open,scroll

# 提交前自查：构建零警告 + 全部测试 + 10 项基准硬断言
.\run.ps1 -Verify

# 或者逐个跑
cargo run --release -p projectdocs-benches --bin bw -- --path benchdata/s1g.bin --threads 1,2,4,8,16
cargo run --release -p projectdocs-benches --bin open -- --path benchdata/s1g.bin --runs 30
cargo run --release -p projectdocs-benches --bin scroll -- --path benchdata/s1g.bin --runs 100
cargo run --release -p projectdocs-benches --bin scroll -- --path benchdata/s1g.bin --jump-end
cargo run --release -p projectdocs-benches --bin probe --self-runs 20
cargo run --release -p projectdocs-benches --bin tb2 -- --path benchdata/tb-1tib.bin
cargo run --release -p projectdocs-benches --bin startup -- --path benchdata/s1g.bin --runs 20
cargo run --release -p projectdocs-benches --bin tier -- --path benchdata/s1g.bin   # → structural
cargo run --release -p projectdocs-benches --bin tier -- --path benchdata/longline100m.txt --longline
cargo run --release -p projectdocs-benches --bin keystroke -- --path benchdata/s1g.bin --keys 300
cargo run --release -p projectdocs-benches --bin save -- --path benchdata/s1g.bin --runs 7
cargo run --release -p projectdocs-benches --bin search -- --path benchdata/s1g.bin --pattern abcdefghij --mode stream
cargo run --release -p projectdocs-benches --bin highlight -- --path crates/highlight/src/scan.rs --runs 30
```

`scroll` 的输出里 **`bytes_read_per_frame_p50` 是「滚动不读全文」的唯一直接证据**：
1 GiB 与 8 MiB 必须报出同一个数（131,072 B）。基准内部还有一条 `assert`——
任何一帧超过 128 KiB 就直接失败，而不是只把数字印出来让人扫一眼。

`tb2` 用 **NTFS 稀疏文件**（`FSCTL_SET_SPARSE` + `set_len`）造逻辑 1 TiB、占盘约 128 KiB 的
文件。**注意**：本机实测「直接 `set_len(1 TiB)`」会报 `os error 112 磁盘空间不足` ——
NTFS 不会自动把 `SetEndOfFile` 的结果标成稀疏，必须先打 `FSCTL_SET_SPARSE`。
这就是 SPEC 里「如果本机稀疏文件占盘很大，如实报告」那条的具体落点。

`editor --no-index` 不建索引（给基准与「只想看文字」的场景）。

`editor --tier <full|viewport|structural|plain>` 手动指定降级档位（SPEC §8.2：用户可手动切换，
这是**唯一**能把档位定到自动判定之外的途径）。自动判定在打开时一次性完成、之后永不改变 ——
状态栏末段就是它（`[完整]` / `[视口]` / `[结构]` / `[纯文本]`）。

**R5 的隐藏选项**（截图验收用，不进 `--help`）：`--goto-line <N>`（等价于按 `Ctrl+G`
输入 N 回车）与 `--goto-end`（等价于 `Ctrl+End`）。两者走的都是真实路径 ——
用它截出来的图才证明得了键盘操作能用。

**P6 的隐藏选项**：`--save-as <路径>` —— 打开后立刻另存到该路径，**不弹对话框**。
它走的是与 `Ctrl+Shift+S` **同一条保存路径**（区别只有「路径从哪来」），
所以自动化与截图演示的是同一段代码。自动化里没有人能点掉一个模态窗口，
这也是它必须存在的原因。

**P6 进 `--help` 的开关**：`--quit-without-save` —— 关窗时不问「要保存吗」。
它会丢掉尚未保存的改动（本仓库仍然写一份崩溃备份），所以帮助里写明风险。
给脚本与基准用 —— 它们不能卡在一个对话框上。

**批次 1.2 的隐藏选项**：`--reload-probe <文件> [--mutate none|equal|append|delete]` ——
外部改动检测的无屏幕实测。它自己制造一种改动（等长覆写 / 追加 / 删除），再用
**生产用的同一个判据函数**（`reload::Watch::compare`）判「变了没有」并退出非零
当判定不符期望。`--mutate equal` 是「我们比了 mtime 而不只是比了 len」的唯一证据。

**批次 1.4 的转换导出**（进 `--help`）：`--save-as <目标> --encoding <名> [--eol <名>]` ——
按指定编码 / 换行导出，不开窗口。见上面「转换导出」一节。

## 技术栈

- **语言**：Rust（stable，MSVC 工具链）
- **平台**：Windows 10/11 x64 优先，架构预留跨平台
- **依赖原则**：纯 Rust，零 C 依赖
- **GUI 开发模式**：**自建 UI Shell**（结论见[调查报告](research/gui-mode/GUI-DEV-MODE.md)）

## 关键设计决策

| 决策 | 选择 | 理由 |
|---|---|---|
| 文档结构 | 分段映射 + 片段树 | 唯一能实现 O(1) 打开的结构 |
| 行索引 | 两级稀疏锚点 + 侧车持久化（**R4：后台并行、可取消**） | 1 TB 文件索引仅 262 KB；1 GiB 实测 400 字节 |
| 偏移类型 | 全系统 `u64` | 32 位整数在 1 TB 上会截断成 1 |
| 高亮 | 视口级逐行状态机 | 成本与文件大小解耦 |
| 高亮失败保护 | 每行 500 µs 预算，超时降级 | 高亮绝不能拖慢输入 |
| 大文件保存 | 等长原位写 / 区间复制 / 全量重写 | 按改动规模分层 |
| 扩展方式 | 外部命令管道 | 零启动成本 |
| **GUI 形态** | **自建 Shell，不采用现成 GUI 框架** | 所有现成编辑器控件都强制持有连续字符串与自有行模型，与片段树冲突 |
| **窗口** | **原生 Win32**（已决定，放弃 winit 的跨平台便利） | 建窗+可见 原生 31.64 ms vs winit 189.50 ms；winit 达不到 T1 ≤ 60 ms |
| **窗口显示命令** | **`SW_SHOWNOACTIVATE`**，不抢前台 | R2 实测同序列只换显示命令：`SW_SHOW` ≈ 100–110 ms，`SW_SHOWNOACTIVATE` ≈ 9–14 ms（差 10 倍）。激活要等前台窗口让出前台权 + DWM 重排 z 序。编辑器由命令行拉起，不需要抢前台 |
| **文本栈** | `fontique` + `skrifa`（`harfrust` 整形） | 实测首次「找字体+回退+解析」8.75 ms；CJK 回退可靠但**必须显式按 script 调 `set_fallbacks`** |
| **启动策略** | 分层：先像素（GDI），后 GPU 上下文；首帧图形路径优先 **WARP** | 硬件设备创建 265.52 ms，WARP 只要 5.39 ms（49 倍） |
| **滚动重绘（R5）** | GDI 无纹理平移 → 正文区整片重画，但**只重画正文区 + 行号槽**，状态栏只在文字变了时才脏 | GDI-ASSESSMENT §3.3：`ExtTextOutW` 26 行 ≈ 2.2 ms，在 8 ms 内；整窗 `InvalidateRect(None)` 会让 DWM 合成整个客户区（每帧闪烁） |
| **滚动查偏移（R5）** | `locate_line_cached`：L1 二分 + **L2 细锚点**，跨入新 64 MiB 区间时一次性建好该区间的细锚点 | 没有 L2 时每帧要从 64 MiB 的 L1 锚点扫到目标行 —— 实测 **78 ms/帧**（超标 10 倍）；有 L2 后 **150 µs** |
| **跳转到末尾（R5）** | 从文件尾读 ≤ 64 KiB，`memrchr` **反向**切行 | 正向数行 = 全文扫描 = 分钟级操作，正是「打开 O(1)」要消灭的东西。实测 61 µs |

## 四条铁律

1. **高亮是纯装饰** — 类型系统强制，不得参与任何编辑决策
2. **打开只建结构，不读内容**
3. **降级可逆、分级、可见**
4. **AI 接口优先于插件系统**

## 不做什么

- 语言服务器（语义分析交给 AI）
- 启动时全项目索引
- 多人实时协作 / CRDT
- 终端模拟器、内嵌浏览器
- 图灵完备的配置语言

## 开发路线

| 阶段 | 内容 | 周期 |
|---|---|---|
| 一 | 只读浏览：分段映射 + 片段树 + 稀疏索引 + 渲染 | 2–3 周 |
| 二 | 编辑与高亮：修改缓冲 + 撤销 + 保存 + 三层搜索 | 3–4 周 |
| 三（上） | **已完成**：开工包 + 多文档模型 + 文件树/快速打开 + 项目搜索 + Markdown 自绘预览 | 5–7 周 |
| 四 | **已完成**：编辑体验（软换行 / 实时重载 / IME / 换编码）+ 可编程接口（`--diff` / 全量替换预览 / 行区间读写 / 选区管道）+ T3 修复 | 3–4 周 |
| 五 | **进行中**：批次 1（正则搜索 + 捕获组）、批次 2（多光标 / 列选择）、批次 3（软换行 × 折叠光标/命中）、批次 4（滚动 / refollow 合成）与批次 5（自绘 UI 像素验收）已完成；候选：主题导入、正文绘制的折叠视觉 | — |

详见 [SPEC.md](SPEC.md#11-分阶段交付) 与 **阶段三计划**
[research/phase-3/PLAN.md](research/phase-3/PLAN.md)（含已拍板决策、批次分解、
待定项与「明确不做」清单）；成果与偏差归因见
[research/phase-3/RESULTS-phase-3.md](research/phase-3/RESULTS-phase-3.md)。
阶段四的计划见 [research/phase-4/PLAN.md](research/phase-4/PLAN.md)，
成果与偏差归因见
[research/phase-4/RESULTS-phase-4.md](research/phase-4/RESULTS-phase-4.md)；
下一阶段的候选在 [PLAN.md §9](research/phase-4/PLAN.md)。

## 环境要求

| 项 | 版本 |
|---|---|
| Rust | stable（1.80+）|
| 目标三元组 | `x86_64-pc-windows-msvc` |
| 操作系统 | Windows 10 1809+ / Windows 11 |

`rust-toolchain.toml` 只钉 `channel = "stable"`，不钉小版本——避免本机没装那个具体版本时
`cargo` 直接拒绝工作。`rust-version = "1.80"` 写在 `[workspace.package]` 里，才是真正的下限约束。

## 构建与运行

### 一键脚本

```powershell
.\run.ps1 -Build                  # cargo build --release（产物在仓库根 target\release\）
.\run.ps1 -Test                   # cargo test --workspace
.\run.ps1 -Verify                 # 提交前自查：构建零警告 + 全部测试 + 10 项基准硬断言
.\run.ps1 -Open benchdata\s1g.bin # 弹出窗口并打开该文件（肉眼验收入口）
.\run.ps1 -Open sample\hello.md   # 小样例：CJK 宽度 / Tab / emoji / 长行裁剪
.\run.ps1 -Probe startup          # T1（main → 首帧提交）跨进程测量，两种启动顺序各 20 次
.\run.ps1 -Bench                  # 跑全部 15 个基准，结果落 benchdata\results\<stamp>.json
.\run.ps1 -BenchOnly open,scroll  # 只跑指定的几个基准
.\run.ps1 -Run --version          # 运行 editor，参数原样透传
.\run.ps1 -Run --startuptime --version
.\run.ps1 -Run --startuptime benchdata\s1g.bin   # 打开文件并看各阶段耗时
```

脚本会显式设置 `CARGO_TARGET_DIR` 指向**仓库根**的 `target/`，所以无论从哪个目录调用，
产物位置都一致。

### 命令行接口（R8，SPEC §9.2 全量落地）

```
editor <文件>[:行[:列]]     打开并定位（行 1 基；列被解析并记录，只读阶段无光标）
editor --diff <a> <b>       行级统一 diff 到 stdout（不开窗口；成功即退出 0）
editor --wait <文件>        阻塞到窗口关闭才退出（供外部工具 / AI 接口调用）
editor --json ...           所有诊断输出改成一行 JSON 到 stdout
editor --startuptime        输出各阶段耗时（人读走 stderr；--json 时并成一行）
```

**退出码**（`--help` 里也是这张表）：

| 码 | 含义 |
|---|---|
| 0 | 正常（含 `--help` / `--version` / 关窗退出 / `--diff` 跑完） |
| 1 | 打开/读取失败（不存在、是目录、无读取权限、打开后被改动……） |
| 2 | 参数错误（未知选项、缺少取值、`--diff` 操作数个数不对） |
| 3 | 保留（曾表示「未实现的功能」；阶段四 2.1 起没有命令使用） |
| 4 | 窗口创建失败（平台层错误；环境问题而非用法问题） |

```powershell
# 定位：命令行与 Ctrl+G 走**同一条路径**，所以能用一个就一定能用另一个
editor sample\hello.md:12:3            # 跳到第 12 行（--json 的 located_line 会报 12）
editor C:\tmp\a.txt:12:3               # 盘符里的冒号不会被误当成行号分隔符

# 机器可读：一行 JSON 到 stdout，退出码照旧
editor --json --startuptime benchdata\s1g.bin --quit-after-first-frame
{"probe":"editor","ok":true,"exit_code":0,"path":"benchdata\\s1g.bin",
 "file_bytes":1073741824,"map_us":115,...,"tier":"structural","encoding":"UTF-8",
 "eol":"LF","language":"纯文本","window":true,"t1_us":33858,...,"located_line":0}

# --diff：统一 diff 到 stdout，摘要到 stderr；成功退出 0
editor --diff a.txt b.txt
editor --json --diff a.txt b.txt    # 一行 JSON（含 unified_diff / added / removed / 内存量）

# --preview-replace：全部替换会变成什么样（不写文件）
editor --preview-replace --find TODO --replace-with DONE a.txt
editor --json --preview-replace --find TODO --replace-with "" a.txt   # 空串 = 删除

# 行区间读写：1 GiB 里改第 100 万行，读 ≤ 128 KiB、等长只写改动字节
editor --lines 1000000:1000005 a.txt                      # 把那几行写到 stdout
editor --replace 1000000:1000000 a.txt --with-text "改好了"  # 换掉那一行并保存
editor --json --replace 1000000:1000000 a.txt --with-file new.txt

# 选区管道：选区 → 命令 → stdout（默认不写文件），--in-place 才写回
editor --select 2:3 a.txt
editor --pipe-range 2:3 --pipe "cmd /c sort" a.txt
editor --pipe-range 2:3 --pipe-cmd cmd --pipe-cmd /c --pipe-cmd sort --in-place a.txt

# --wait：进程在窗口关闭前不退出（脚本里用 Start-Process -PassThru 验证）
$p = Start-Process editor -ArgumentList '--json','--wait','sample\hello.md' -PassThru
$p.HasExited   # → False（窗口还开着）
$p.CloseMainWindow(); $p.WaitForExit(); $p.HasExited   # → True
```

**`--wait` 的诚实说明**：它的行为与不带 `--wait` 时**相同**（消息循环退出 = 窗口关闭）。
差别在于**契约**：不带时退出意味着「程序跑完了」，带时退出意味着「用户看完了」。
它不跟踪修改、不返回选中文本 —— 那是阶段二的 AI 接口。

**`--help` 里的「未实现」**：阶段四 2.1 之后**没有未实现的命令行选项**（`--diff` 已落地，
退出码 3 保留为历史编号）。帮助里的「还没有的功能」一节只列非命令行能力（正则搜索、
多光标、落盘模式等），由 `UNIMPLEMENTED_FEATURES` 常量渲染并与本 README 对拍。
一份写着支持、跑起来却做不到的帮助比没有帮助更坏。

### 启动顺序（R2 起，**顺序本身是需求**）

```
DPI 感知 → RegisterClassW → CreateWindowExW(不可见) → 【映射首屏 + 建 Document
        + 行切分 + 布局一屏】→ ShowWindow → 首帧 GDI（FillRect + 逐行 ExtTextOutW
        + 行号 + 状态栏）→ DwmFlush → 消息循环
```

`PDC_LAYER=eager`（缺省，上面这个顺序，依 SPEC §6.1）与 `PDC_LAYER=lazy`（先显示再映射，
依调研报告的 T1 口径）都能跑；本机实测两者 T1 p50 只差 0.5 ms（52.5 vs 53.0 ms），
说明「把打开放进首帧路径」的代价测不出来。

> `--startuptime` 的报告写 **stderr**（各阶段 elapsed 与 delta，单位 µs），stdout 保持干净，
> 脚本可直接解析 `--version`。窗口路径下它在**首帧提交之后**输出，含
> `dpi_aware / window_class / window_created / window_shown / first_paint /
> first_frame_committed`，末尾一行是 `T1 <µs>` 与状态栏的绘制事实（码元数 / 像素宽度）；
> 短路径（`--version` 等）仍在退出前输出。打开一个大文件时，`map_open` 与 `doc_ready`
> 之间只差 1–2 µs —— 那正是「建片段树是 O(1)」的直接证据。

### 手动命令

```powershell
$env:CARGO_HOME = "C:\Users\<you>\AppData\Local\Temp\pdc"
cargo build --release
cargo test --workspace
cargo run -p projectdocs-shell --release -- --version
cargo run -p projectdocs-shell --release -- --startuptime --version
```

### 打开耗时基准（R1 起的核心回归）

```powershell
# 1. 造测试文件（benchdata/ 已被 .gitignore 排除，不要提交）
cargo run --release -p projectdocs-benches --bin gen -- --path benchdata/s8m.bin --bytes 8388608 --line-width 80
cargo run --release -p projectdocs-benches --bin gen -- --path benchdata/s1g.bin --bytes 1073741824 --line-width 120

# 2. 测打开：各 30 次，输出一行 JSON（p50 / min）
cargo run --release -p projectdocs-benches --bin open -- --path benchdata/s8m.bin --runs 30
cargo run --release -p projectdocs-benches --bin open -- --path benchdata/s1g.bin --runs 30
```

**判据**：两个文件的 `map_us` / `total_us` 必须**同量级**（≤ 500 µs 为合格，且 1 GiB 不得
显著慢于 8 MiB）。`open` 在打开路径之外什么都不做（不建索引、不数行、不读全文）。

### 本机构建（网络受限）

本机直连 crates.io 会 **DNS 失败**，必须走本地代理 `http://127.0.0.1:7890`。
cargo 的代理配置只从 **`$CARGO_HOME/config.toml`**（或工作目录下的 `.cargo/config.toml`）读取，
因此做法是**把配置放进一个独立的 `CARGO_HOME`**，而不是提交进仓库：

```powershell
# 1. 建一个专用 CARGO_HOME（示例路径，可自选）
$env:CARGO_HOME = "C:\Users\<you>\AppData\Local\Temp\pdc"

# 2. 把示例配置拷进去
New-Item -ItemType Directory -Force $env:CARGO_HOME
Copy-Item .hidden\cargo-config.toml (Join-Path $env:CARGO_HOME 'config.toml')

# 3. 之后所有 cargo 命令都在这个 shell 里跑
cargo build --release
```

示例配置内容（提交在 [.hidden/cargo-config.toml](.hidden/cargo-config.toml)）：

```toml
[http]
proxy = "http://127.0.0.1:7890"
```

**为什么不提交到仓库根的 `.cargo/config.toml`**：cargo 只认 `.cargo/config.toml`，
一旦提交，所有克隆这个仓库的人（包括 CI 和其他机器）都会被强制走一个他们没有的代理，
而且 cargo 不会回退到直连。把网络环境留在 `CARGO_HOME` 里，仓库本身保持网络中立。

> `.hidden/` 已被 git 正常追踪（已验证 `git check-ignore -v .hidden/cargo-config.toml` 不命中它），
> 所以示例配置可以直接提交在这里。

## 目录结构

```
ProjectDocs/
├── Cargo.toml              # [workspace] + [workspace.package] + release profile
├── rust-toolchain.toml     # channel = "stable"
├── run.ps1                 # 一键 Build / Run / Test / Verify / Probe / Bench
├── sample/hello.md         # 肉眼验收用的 2 KB 样例（CJK / Tab / emoji / 长行）
├── .hidden/cargo-config.toml  # 受限网络下的 cargo 代理示例
├── crates/
│   ├── core/               # projectdocs-core：分段映射 / 片段树 / Document / 偏移类型 / 编辑事务 / 撤销 / 分层保存 / 三层搜索 / 启动追踪
│   ├── text/               # projectdocs-text：行切分（memchr）/ 字宽表 / Tab / UTF-8 流式解码 / 行布局 / 首屏视图 / 四档降级（tier）/ 超长行（longline）
│   ├── highlight/          # projectdocs-highlight：Fast Layer 语法高亮（47 份声明式定义 / 逐行状态机 / 稀疏检查点 / 四档）
│   ├── platform/           # projectdocs-platform：原生 Win32 最小封装（非 Windows 为存根）
│   ├── shell/              # projectdocs-shell：bin `editor`，GDI 渲染（ExtTextOutW 逐行）+ 光标/键盘/保存/搜索面板
│   ├── testutil/           # 测试临时目录收归仓库内（仅测试用）
│   └── conformance/        # **文档一致性测试**（P9）：读 README/SPEC/run.ps1 断言集合与计数
└── benches/                # projectdocs-benches：[[bin]] gen / open / bw / probe / tb2 / scroll / edit /
                            #   startup / tier / keystroke / save / search / highlight / diff / lines（15 个）
```

依赖方向：`core ← text ← shell`、`core ← text ← highlight ← shell`、`core ← text ← benches`、
`core ← platform ← shell`。`conformance` **不依赖任何本地 crate**（只读文件、数个数）。
`core` 不依赖任何本地 crate，第三方依赖只有 `memmap2`（文件映射，SPEC 附录 B）与
`rayon`（并行建索引）；`text` 另加 `memchr`（行切分的 SIMD 扫描）与 `encoding_rs`（解码）；
`highlight` **零第三方依赖**（NFR-4.1）；
`shell` 在 Windows 上用 `windows` crate 直接调 GDI。

**排版为什么在 `text` 而不在 `shell`**：`layout` / `view` 需要宽度表、Tab 制表位与 UTF-8
解码，这些都在 `text`；放进 `shell` 会让 `shell` 成为唯一能做排版的地方，基准就测不到
「首屏布局」的纯 CPU 成本（`benches/open` 现测 94 µs @ 1 GiB）。附带结果是
`shell/view.rs` 里**没有任何字符循环**——它只负责把 `(x, y, &[u16])` 交给 GDI。

## 许可

待定。





