# 阶段四成果总汇编 —— 从「能开一个项目」到「一个能用的编辑器」

> **这份文档是整个阶段四的成果与偏差归因。** 计划见 [PLAN.md](PLAN.md)。
> 分批明细：[批次 0](RESULTS-batch-0.md) · [批次 1](RESULTS-batch-1.md) ·
> [批次 2](RESULTS-batch-2.md)；T3 的取证单独成篇：
> [T3-INVESTIGATION.md](T3-INVESTIGATION.md)。
>
> 起止：基线 `9c4cbda`（阶段三收尾）→ 本汇编所在提交，**27 个提交**（不含收尾本身）。
> 终态：`cargo test --workspace` **1528 passed / 0 failed**、
> `cargo build --release` **零警告**、`run.ps1 -Verify` **10 项硬断言全过**
> （T3 **47,233 / 67,833 µs**，两次收尾复跑，均 ≤ 120,000）。基准从 13 个变成
> **15 个**（新增 `diff` / `lines`）。
>
> 前序阶段：[../phase-1/RESULTS.md](../phase-1/RESULTS.md) ·
> [../phase-2/RESULTS.md](../phase-2/RESULTS.md) ·
> [../phase-3/RESULTS-phase-3.md](../phase-3/RESULTS-phase-3.md)

---

## 0. 一句话

**PLAN 排的三批（欠账清偿 / 编辑体验 / 可编程接口）与并行的 T3 调查全部交付，
每批都带着它自己那条「会红」的断言。**

同时，本阶段有四件事**比单个功能更值得记**：

1. **文档与数字重新可以当真。** 批次 0 清掉了 `t3_us` 恒 0、探针在测 0 命中、
   README / `--help` 落后一个阶段这三类「看起来像证据的假数字」，并新增
   7 条 `conformance` 判据把对拍变成每次构建都会跑的事。
2. **T3 从 1055 ms 降到 43–50 ms，靠的是换一个被测量。** 不是猜代码位置，
   而是把「T3 − T1 的净增量」当成被测量重新扫梯度 —— 一次打点就钉死在
   `offset_of_line(top_line)` 那一行。
3. **1.1 在只交付一半时诚实标了 ⚠️。** 折行层与探针先落地、实时接线等视觉行映射，
   同日由 1.1a–d 补完；没有为了「四项全打勾」交一个会把光标画错行的开关。
4. **可编程接口四项都有与文件大小无关的上界。** `--diff` 的峰值额外内存 2 MiB、
   行区间读写的定位读量 98,424 B、等长写 120 B、选区管道默认不写文件。

---

## 1. 交付总表

| 批次 | 内容 | 关键指标 |
|---|---|---|
| **0** | 欠账清偿 7 项 + T3 独立调查 | T3 **1055 ms → 43–50 ms**；`DISTINCT_LANGUAGES` **31 → 47**；7 条文档一致性测试 |
| **1** | 编辑体验 4 项（1.1 由 1.1a–d 补完） | 6 编码 × 3 换行；重载 4 模式；`--wrap-probe` **100/200/折 100**；关掉折行逐字节等价 |
| **2** | 可编程接口 4 项 | `--diff` 1 GiB vs 1 GiB 峰值 **2,097,152 B**；`--lines` 定位读 **98,424 B**、等长写 **120 B**；`--pipe` 不经过 shell |

### 逐项状态

| PLAN 任务 | 状态 | 证据 |
|---|---|---|
| 0.1 修 `--json` 的 `t3_us` 恒 0 | ✅ | 补 `t3_measured`；取值挪到打点之后（`515c8d0`） |
| 0.2 两个探针的「无命中」判据 | ✅ | 查询从清单推出；`--quickopen-probe crates\core\src` 退出 0（`650c5fc`） |
| 0.3 README 能力表逐行对账 | ✅ | 53 行逐条核过 + 7 条一致性测试（`2e86854`） |
| 0.4 `--help` 的未实现清单对账 | ✅ | 改成从 `UNIMPLEMENTED_FEATURES` 常量渲染（`2e86854`） |
| 0.5 14 份语法定义 | ✅ | `DISTINCT_LANGUAGES` **31 → 45**（`039c5c4`） |
| 0.6 `Log` / `Csv` 两份定义 | ✅ | **45 → 47**；两者不再回落 `DEF_PLAIN`（`5de1d8c`） |
| 0.7 `-Verify` 加 T3 硬断言 | ✅ | 先诚实地红，再由 T3 调查变绿（`8584b87`） |
| **T3 调查（不占批次）** | ✅ | 根因在 `app.rs` 建 `Editing` 时的 `offset_of_line(top_line)`；实测 **1,056,855 µs**（`9624c95` / `9a11302` / `b9c36fd`） |
| 1.1 自动换行（软换行） | ✅ | 折行层 + 探针（`c384d26`）→ 视觉行映射与实时接线（`5fc5e33` / `c30a814` / `464e739`） |
| 1.2 实时重载（FR-1.8） | ✅ | 指纹比对（`len` + `mtime` 纳秒 + `exists`）；4 模式探针（`4ba6971`） |
| 1.3 IME 合成串 / 候选框定位 | ✅ | 7 条纯算术单测；客户区 / 屏幕两个原点显式分开（`359dcba`） |
| 1.4 另存为换编码 / 换行符 | ✅ | 6 编码 + 3 换行；流式转码；**命令行** `--save-as`（`a4c00f5`） |
| 2.1 `--diff <a> <b>` | ✅ | 行级统一 diff；成功退出 0；1 GiB vs 1 GiB 峰值 **2 MiB**（`b19089f`） |
| 2.2 全量 diff 预览 | ✅ | `Alt+P` 生成真 hunk 只读标签页；`--preview-replace`（`e747bef`） |
| 2.3 行区间读写 | ✅ | `.pdlines` 48 KiB 步长；定位读 **98,424 B**、等长写 **120 B**（`1aa6356`） |
| 2.4 `--select` / `--pipe` | ✅ | 选区 → 外部命令 → stdout / 写回；默认不写文件（`2c7004d`） |

**没有一项是「计划要 ✅、实际给 ⚠️ 却写成 ✅」的。** 1.1 中途的 ⚠️ 是显式记录在
[批次 1 §5.3](RESULTS-batch-1.md) 里的，同日由 1.1a–d 补完。

---

## 2. 验收总表（阶段四新增的硬指标）

| 指标 | 判据 | 实测 | 判定 |
|---|---|---|---|
| **T3（1 GiB）** | ≤ 120 ms（NFR-1.2） | **47,233 / 67,833 µs**（两次收尾 `-Verify`）；批次 0 为 43–50 ms | ✅ |
| **T3（8 MiB）** | ≤ 120 ms | 45–53 ms | ✅ 与 1 GiB 同量级 |
| `--wrap-probe`（100 行 × 127 列 @80） | 有超宽行时视觉行必须真的多出来 | **100 缓冲行 / 200 视觉行 / 折 100 次**；`segments_ok` 为真 | ✅ |
| 关掉折行 | 与 1.1 之前逐字节等价 | 一条缓冲行一段；单测钉住 | ✅ |
| `--reload-probe` 四模式 | `none` / `equal` / `append` / `delete` 各自判对 | 四模式全部退出 0；`equal` 靠 `mtime` 抓等长覆写 | ✅ |
| 换编码导出 | 目标字节正确、峰值内存与大小无关 | UTF-8 CRLF 30 B → UTF-16LE LF **32 B** / GB18030 LF **21 B** | ✅ |
| `--diff` 峰值额外内存（1 GiB vs 1 GiB） | ≤ 8 MiB（两个 1 MiB 缓冲的量级） | **2,097,152 B**（相同与只改一字节都是） | ✅ |
| `--diff` 耗时（1 GiB vs 1 GiB） | 有界 | 相同 **1,040,022 µs**；只改一字节 **1,242,259 µs** | ✅ |
| 行区间定位读量（1 GiB 第 100 万行） | ≤ 128 KiB | **98,424 B**（起点 + 终点两次） | ✅ |
| 等长改写写出字节 | == 改动字节 | **120 B**（= 那一行） | ✅ |
| `end_edit_without_undo` 文档读量 | 0 B | **0 B** | ✅ |
| `.pdlines` 侧车命中 | 第二次打开明显更快 | **93 ms → 8 ms** | ✅ |
| `--pipe` 安全边界 | 不经过 shell、默认不写文件 | `Command::new(程序).args(参数)`；`|` `>` `&&` 只是参数 | ✅ |
| 测试 | 全绿、零警告 | **1528 passed / 0 failed**；release 零警告 | ✅ |
| `-Verify` | 10 项硬断言 | **10 项全过**，退出码 0 | ✅ |

---

## 3. 与 PLAN 的偏差归因

### 3.1 超出的部分

| 超出项 | 为什么做 | 价值 |
|---|---|---|
| 1.1a–d 当天补完软换行接线 | 批次 1 只交付了折行层 + 探针；视觉行映射一到位就接线 | 用户可见的 `--wrap` / `Alt+Z`，不再是「有层没开关」 |
| 修 `read_line_range` 的右端 | 2.4 的测试在 4 行文件上逼出越界 | `--lines 1:N` 不再少还最后一行 |
| 修 `.pdlines` 侧车从未写成 | 「两次跑都报 `anchors_cached:false`」 | 侧车真的命中（93 ms → 8 ms） |
| 修 `diff` / `lines` 基准不打印 JSON | `conformance` 的「最近报告覆盖全部 bin」变红 | `-Bench` 结果文件不再为空 |
| 测试隔离缺陷（`65eb977`） | 最近文件测试在测「磁盘上还有几条」 | 测试不再依赖执行顺序 |
| 收尾时修复本机 cargo 缓存 | 30 份解压目录只有 `.cargo-ok`，`cargo test` 报 `failed to find ... in path source` | 与批次 1 §4.4 同一类环境问题；删 `registry/src` 后从 31 份完整 `.crate` 重新解压 |
| 修 `run.ps1` 的 T3 说明 | 帮助与注释仍写「第 ⑤ 项已知会红、实测 1055 ms」 | 改成「已修复，现在 47–68 ms；这项再红就是回归」 |

### 3.2 未达 / 只做了一半的

| 项 | 现状 | 归因 |
|---|---|---|
| **软换行 × 折叠的叠加** | 两者同时开着时，Up/Down 仍按**可见缓冲行**走（折叠表优先） | 两张映射表的合成未做；单独开软换行时全部按视觉行走。README 如实登记 |
| **交互式换编码下拉框** | `Ctrl+Shift+S` 仍只换路径；换编码只走 `--save-as --encoding` | 下拉框属于自绘 UI，与 1.4 的转码核心是两件事 |
| **`--diff` 的最小编辑** | 大中间段走前瞻贪心，**不保证最少编辑数** | Myers 的 `O(D²)` 回溯表在十万级改动上要几百 MB；取舍写在 `diff.rs` 的模块文档 |
| **替换预览是快照** | 不随后续编辑自动更新；每簇只读 64 KiB；2000 hunk 上界 | 只读 `*.diff` 标签页的必然结果；README 已写明 |
| **变长改写** | 全量重写（1 GiB 写 1,073,741,706 B） | 等长档「只写改动字节」的前提正是「长度不变」 |
| **行锚点建索引那一遍** | 读全文（1 GiB = 1,073,741,824 B） | 与 `LineIndex` 的全文扫描同一笔账，只发生一次；`index_build_reads` 单列，不计入判据 |
| **`--pipe` 的 shell 语法** | 不支持 `\|` / `>` / `&&` | 刻意：不引 shell 就没有注入面 |
| **`diff --since`** | 未做 | 需要版本快照，属另一条设计 |
| **正则搜索 / 捕获组 / 多光标 / 主题导入 / 落盘模式** | 仍未做 | 本阶段明确不做；列入 §5 的下一阶段候选 |

---

## 4. 本阶段修掉的真 bug

| # | 批次 | 缺陷 | 怎么被发现 | 处置 |
|---|---|---|---|---|
| 1 | 0 | `--json` 的 `t3_us` 恒为 0 | 复跑时 `t3_us` 与 `marks.input_ready` 对不上 | 取值挪到打点之后；补 `t3_measured` |
| 2 | 0 | `--quickopen-probe` 的固定查询 `f1` 恒 0 命中 | `--quickopen-probe crates\core\src` 退出 1 | 查询从清单推出；0 命中变成硬失败 |
| 3 | 0 | 最近文件测试在测「磁盘上还有几条」 | 并行跑时 `left: 3` | 隔离到进程级临时目录 |
| 4 | 0 | README / `--help` 落后一个阶段 | 逐行对账 | 重写能力表；帮助从常量渲染；7 条一致性测试 |
| 5 | 1 | UTF-16 / UTF-8 切块后解码成乱码 | 换编码的块边界测试 | `LineDecoder` 加 carry-over |
| 6 | 1 | GB18030 切块后同一串重复 | 同上 | 解码器与编码器都接住半个字符 |
| 7 | 1 | 空文档转 UTF-16 漏 BOM | `finish` 只在有输出时才 `ensure_bom` | 空文档也写 BOM |
| 8 | 1 | `gb18030_round_trips` 断言写反 | 测试自己红 | 改断言并加「真的换到另一个字符集」的判据 |
| 9 | 1 | 旧 `--wrap-probe` 报 `42/42/0` 并退出 0 | 100 行样本 | 独立参照 + 正向对照；`the_old_budget_cannot_be_green_any_more` |
| 10 | 1 | `wrap_columns == 1` 时汉字被整字吞掉 | 宽字符边界测试 | 段排版用 `max_cols.max(2)` |
| 11 | 1 | `rebuild_viewport` 把行号当字节偏移传 | 第 N 行滚动后编辑 | 显式传 `(top_line, top_offset, top_seg)` |
| 12 | 2 | `--diff` 把一处替换拆成 2 个 hunk（相隔 547 行） | 1 GiB `--mutate` 实测 `hunks: 2` | 代价比较 + Myers（小段）+ 上下文按行 |
| 13 | 2 | `read_line_range` 的右端取「最后一行的行首」 | `--pipe-range 1:4` 在 4 行文件上报越界 | 右端改走 `end_of_line` + 2 条测试 |
| 14 | 2 | `.pdlines` 侧车从来没写成 | 两次跑都报 `anchors_cached:false` | 临时文件名改字符串拼接；写失败打到 stderr |
| 15 | 2 | `--diff` / `--lines` 基准不打印 JSON | `conformance` 的最近报告判据红 | JSON 永远走 stdout，`--json` 只抑制人读摘要 |

> **第 14 条值得单独记**：它被「两次跑都报 `anchors_cached:false`」抓出来。
> 如果只看单次跑的耗时（93 ms），它看起来完全正常 —— **侧车从来不命中，但每一跑
> 都能给出正确答案**。这与阶段二 `search` 的 `needle` 假断言是同一类缺陷：
> 数字在、结论错。

### 4.1 收尾时遇到的两个环境问题（不是代码缺陷，如实记录）

1. **cargo registry 的解压目录全部不完整**：`CARGO_HOME` 下 30 份
   `registry/src/...` 都只有一个 `.cargo-ok`、没有源码，于是 `cargo test` 报
   `failed to find cfg-if v1.0.5 in path source`。`registry/cache` 里的 31 份
   `.crate` 是完整的；删掉整个 `registry/src` 让 cargo 重新解压后恢复。
   这与[批次 1 §4.4](RESULTS-batch-1.md) 记录的 `windows-0.62.2` 解压不完整是同一类问题。
2. **一次并行全量测试的偶发红**：`save::tests::random_edits_and_saves_match_a_reference_byte_buffer`
   在第 107 步报 `ReplaceFileW 错误码 1175 / MoveFileExW 错误码 5`。单跑该测试 **3/3 绿**，
   重跑全量也绿，判定为 Windows 原子替换在并发/杀软扫描下的偶发失败，不是确定性缺陷。
   若再出现，先看是否有其它进程持有目标文件；代码侧的退避重试属于另一条改动。

---

## 5. 遗留清单（供下一阶段决策）

### 5.1 应当优先（用户可见或有明确需求）

> **后续（2026-11-25，阶段五批次 1–2）**：下面第一项 **P1 正则搜索 + 捕获组**与
> 第二项 **P2 多光标 / 列选择**均已交付，见
> [../phase-5/RESULTS-regex.md](../phase-5/RESULTS-regex.md) 与
> [../phase-5/RESULTS-multicursor.md](../phase-5/RESULTS-multicursor.md)。
> 本表保留为阶段四收尾时的判断记录。

| # | 项 | 说明 |
|---|---|---|
| **P1** | **正则搜索**（FR-3.3）+ **捕获组**（FR-3.6 后半） | 编辑面最后一个 P1 功能缺口。零 `regex` 依赖意味着要自己写 RE2 子集；跨块边界、取消、替换预览都要接 |
| P2 | **多光标 / 列选择**（FR-2.3） | 另一个 P1 缺口；要同时动 `caret` / 绘制 / 撤销分组三处 |
| P3 | **软换行 × 折叠合成** | 两个已交付功能的组合边界；README 明写「留待后续批次」 |
| P4 | **主题导入标准格式**（FR-4.4 后半） | 解析 `.json` tokenColors / `.tmTheme`；自包含，但用户可见 |
| P5 | **自绘 UI 的像素验收** | 标签栏 / 树 / 浮层 / 结果列表 / 大纲 / 预览仍只到 `PDC_DEBUG_*` 的数据层 |

### 5.2 小项打包

HTML / XML 标签名着色 · Rust 块注释三层以上 · Markdown 表格对齐 / 任务框切换 ·
自动缩进（回车后）· 折叠 / 树 / 大纲的键盘导航 · 搜索结果列表的分组与并行扫描 ·
`diff --since` · `meta_at_line_start_only` 在 `extend` 派发路径上生效。

### 5.3 明确不做（理由成立）

| 项 | 理由 |
|---|---|
| 落盘模式真正落盘（FR-1.7） | > 2 GiB 仍能打开，只是不落盘；没有真实需求驱动，且判据难造真 |
| 片段树去 O(片段数) | 保存即清零；真实使用碰不到（README 有实测与复跑） |
| 预览 ↔ 正文双向同步 | 反向映射要读全文，会让「读量与文档大小无关」失守 |
| `#文本` / `@符号` 的上界 | 前者是 2000 文件 × 1 MiB 的取舍；后者是轻量模式索引，不是真符号索引 |

---

## 6. 方法论收获

### 6.1 假断言的三种形态（批次 0）

| 形态 | 实例 | 解药 |
|---|---|---|
| 断言永远不测它声称测的东西 | `t3_us` 恒 0；`--quickopen-probe` 在测 0 命中 | 打点后回填 + `t3_measured`；查询从清单推出 |
| 判据被无关因素满足 | 测试在测「磁盘上还有几条」 | 隔离到进程级临时目录 |
| 文档与代码各说各话 | README 十条已交付仍标 ❌；`--help` 四项已做完仍列「没有」 | 跨两份文档对拍 + 从常量渲染 |

**共同点**：一条不会红的断言等于没有断言；而一条**看起来在测、实际在测别的东西**
的断言比没有更坏 —— 它会让人以为已经守住了。

### 6.2 被测量要选净增量（T3）

阶段三量的是 T3 的**绝对值**梯度，然后去首帧**之前**找线性项 —— 而凶手在首帧**之后**。
把「T3 − T1」当成被测量重新扫一遍，1 GiB 上净增量 ≈0.93 ms/MB，一次打点就钉死在
`offset_of_line(top_line)`。**诊断的对象选错，再多的打点也只是在错误的区间里找。**

### 6.3 判据里的单位必须是判据真正关心的量（2.3）

行锚点第一版按「每 6 万行一条」设计，而判据问的是**读多少字节** ——
「6 万行」在不同文件里是 240 KB 到 240 MB。改成「每 48 KiB 一条」后，上界才成为常数；
64 KiB 时实测 131,180 B（超 128 KiB 三个字节），48 KiB 给出 98,424 B。

### 6.4 半成品要诚实标 ⚠️（1.1）

折行层与探针先交付、实时编辑器暂不接线，因为缺视觉行映射时接上去会得到
「光标画在错误行上」的编辑器 —— 比不换行更糟。同日 1.1a–d 补完后再把状态改成 ✅。
**一个诚实标 ⚠️ 的半成品，比一个打了 ✅ 却会在编辑时画错行的开关好。**

### 6.5 计划与成果分开

本阶段沿用了阶段三的体例：`PLAN.md` 一经交付不再改写，实测数字只落
`RESULTS-batch-*.md` 与本文。偏差与「当时为什么那么判断」保留在分册里，
本汇编只做汇总与归因 —— 这样下一个读数的人能分清「计划时的判断」与「事后的事实」。

### 6.6 收尾新增的 3 条判据（各自造红）

| 判据 | 守什么 | 造红实验 |
|---|---|---|
| `readme_states_that_phase_four_is_delivered` | README 的「当前状态」必须写阶段四已交付 | 把 README 里的「阶段四」全改成「第四阶段」→ **红**（`alignment.rs:445`） |
| `spec_has_a_phase_four_section` | SPEC §11 必须有「阶段四」一节，且点名 T3 / `--diff` / 行区间读写 / 选区管道 | 把标题改成「### 第四阶段」→ **红**（`alignment.rs:475`） |
| `readme_cannot_list_does_not_include_delivered_phase_four_features` | README 的「现在不能干什么」不得含阶段四已交付项 | 把「另存为换编码 / 换行符」加回清单 → **红**（`alignment.rs:549`） |

收尾还修了一条既有判据的**取数范围**：`diff_is_documented_as_implemented_and_exit_three_is_reserved`
原先取 README 里第一条含 `--diff` 的表格行，而新增的「阶段四实测」表排在能力表前面，
于是它取到了实测表行。**判据没放宽**，改成取能力表那一行（名字含「差异对比」）——
这与批次 0 记过的「判据对、取数范围错」是同一类现场。

---

## 7. 可复跑

```powershell
# 提交前自查：零警告 + 1528 测试 + 10 项基准硬断言（含 T3）
.\run.ps1 -Verify

# 全部 15 个基准（结果落 benchdata/results/<stamp>.json）
.\run.ps1 -Bench

# 阶段四各项的无屏幕探针
target\release\editor.exe --wrap-probe README.md --wrap-columns 80
target\release\editor.exe --reload-probe a.txt --mutate equal
target\release\editor.exe --save-as out.txt --encoding utf16le --eol lf a.txt
target\release\editor.exe --diff a.txt b.txt
target\release\editor.exe --preview-replace --find TODO --replace-with DONE a.txt
target\release\editor.exe --lines 100:120 a.txt
target\release\editor.exe --select 100:120 a.txt
target\release\editor.exe --pipe-range 100:120 --pipe "cmd /c sort" a.txt

# 单独复跑 diff / lines 的硬断言
.\run.ps1 -BenchOnly diff
.\run.ps1 -BenchOnly lines

# 真启动一次 1 GiB，看 T1 / T3 时间线
target\release\editor.exe --json --startuptime --quit-after-first-message benchdata\s1g.bin
```

---

## 8. 一句话总结这个阶段

**产品从「能开一个项目」变成「一个能用的编辑器」**：编辑体验四项落地，
可编程接口四项给出了与文件大小无关的上界，T3 这个唯一的红灯指标被一行一行地钉死。
而最好的产出仍然是那些**被公开写下来的坏消息** —— 1.1 的半成品、2.1 的降级边界、
2.3 的建索引全文读、以及收尾时那次偶发的原子替换失败：它们让「已交付」这三个字
有可核对的边界。

---

## 附：依据索引

| 内容 | 位置 |
|---|---|
| 阶段四计划与批次分解 | [PLAN.md](PLAN.md) |
| 批次 0 欠账清偿 + T3 | [RESULTS-batch-0.md](RESULTS-batch-0.md) |
| T3 根因取证 | [T3-INVESTIGATION.md](T3-INVESTIGATION.md) |
| 批次 1 编辑体验 | [RESULTS-batch-1.md](RESULTS-batch-1.md) |
| 批次 2 可编程接口 | [RESULTS-batch-2.md](RESULTS-batch-2.md) |
| SPEC 的分阶段交付与性能指标 | [../../SPEC.md](../../SPEC.md) |
| 阶段三收尾（本阶段的输入） | [../phase-3/RESULTS-phase-3.md](../phase-3/RESULTS-phase-3.md) |
