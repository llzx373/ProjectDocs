# ProjectDocs

一个启动极快、**打开时间与文件大小无关**的文本编辑器。面向"AI 生成代码、人来阅读和修改"的工作流。

## 核心主张

> **打开一个文件的时间应当与文件大小无关。**

这条约束推导出整个架构：

- 打开只建**结构**，不读内容
- 索引在**后台**建，可随时打断
- 任何需要读完整文件的操作都**可取消、有进度**

## 当前状态

**阶段一（只读浏览）已完成并验收 —— R0–R8。** 现在这个二进制能做的事：
打开任意大小的文本文件（1 GiB 实测 174 µs 出首屏）、滚动、跳转到行、
跳到末尾、按 Ctrl+G 精确跳转、识别编码/换行/语言、四档降级、
**命令行 `文件:行:列` 精确定位**、`--wait`、`--json`。

**阶段二（编辑与高亮）进行中。P0–P8 完成：能编辑、能撤销、能保存、能搜索替换，也能语法高亮了。**

- **P0**：测试临时目录收归仓库内（`.pdc-tmp/`），把 `cargo test --workspace`
  从 141 个假红变成 **462 个全绿**；
- **P1**：`PieceTree` 从 `Vec` + 前缀和换成平衡树。语义零变化（随机对拍为证），
  读路径零回归；
- **P2**：**数据层能编辑** —— `AddBuffer`（追加式修改缓冲）+ `EditTransaction`
  （一个事务 = 一次树操作）+ `Document::insert/delete/replace`；
- **P3**：**数据层能撤销** —— `UndoStack`（一个撤销单元 = 一个已提交事务）+
  保存点；以及**编辑后的行号** —— `PieceTree::line_of_offset` 让文档变脏之后仍能
  回答「这是第几行」（全量索引在那一刻是不可用的）；
- **P4a/P4b**：界面能编辑 —— 光标、鼠标、键盘、视口跟随、剪贴板、撤销全部接通；
- **P5**：**能保存了** —— `Ctrl+S` 写回文件。三种策略（等长原位写 / 全量重写
  + 原子替换 / 跨卷兜底），全量档有进度、可 `Esc` 取消，**1 GiB 改 1 个字节只写
  1 个字节**，标题栏用 `*` 标脏。

> **编辑成本的现状（如实记录）**：片段树的编辑是 **O(片段数)**，P2 的事务把
> 晚期单键成本从 **186 µs 压到 29 µs**（3000 片段，低 6.4 倍），但**没有改变
> 复杂度**：12000 片段时 148 µs，曲线仍是线性的。目前有 100× 余量，
> 片段数到 100 万时会撞 16 ms。详见 [phase-2/RESULTS.md](research/phase-2/RESULTS.md)。

> **P3 的两个已知代价（如实记录）**：① 每次提交事务要把整页内容读进内存来算逆操作，
> 所以**大文件上的一次编辑是一次全量读**（1 GiB → 1 GiB），P4 接光标前必须先修；
> ② 编辑会让被切开的残段重新变成「行数未知」，所以编辑之后第一次查行号要重数那一两片。
> 详见 [phase-2/RESULTS.md §5.6](research/phase-2/RESULTS.md)。

**「保存」这件事在 P6 收尾了。** 编辑全部接通（光标、鼠标、键盘、视口跟随、剪贴板、
撤销重做），按 `Ctrl+S` 写回文件：等长改动走**原位写**（1 GiB 文件上改 1 个字节
只发 1 个 1 字节的写，实测 249 ms —— 其中绝大部分是 `FlushFileBuffers`），
长度变化走**全量重写 + 原子替换**（1 GiB 实测 1.78 s，有进度、可 `Esc` 取消）。
保存失败（磁盘满 / 只读 / 无权限）会在状态栏明确报错并让文档保持 dirty；
标题栏用 `*` 标脏，保存后去掉。

**P6 补上了三件事**：

1. **另存为（`Ctrl+Shift+S`）**：系统对话框选路径，另存之后文档就「属于」新文件了
   ——标题栏、状态栏文件名、下一次 `Ctrl+S` 全部跟着走。另存到别的目录/别的盘时
   自动升成全量档（原位写会覆盖目标里无关的字节，那会写出拼接品）。
2. **关窗时的未保存确认**：正文区顶部一张三选一面板（`S` / `N` / `Esc`），
   保存失败**不会**退出，保存进行中关窗则等它完成。
3. **崩溃不丢数据（NFR-2.1）**：带着未保存改动退出时，内容会写到
   `%LOCALAPPDATA%\ProjectDocs\backup\`，下次打开同名文件时提示恢复。

**P7 接上了搜索与替换（三层，SPEC §6.4）**：`Ctrl+F` 搜索、`Ctrl+H` 替换，
两条都复用 `Ctrl+G` 输入条那条通道（正文区顶部一行、自绘、零新窗口类）。
三层的分工是**成本**的分工 —— 可见区（同步，微秒，打字即见）、光标附近一屏
（同步，毫秒，就近找下一处）、全文件（后台线程 + 流式 + 每 1 MiB 查一次取消）。
1 GiB 上首结果 **1.7 ms**（NFR-1.7 要求 ≤ 1 s）、取消延迟 **0.51 ms**。
替换**从后往前**应用（否则偏移会漂），并且**全部替换是一个撤销单元** ——
按一次 `Ctrl+Z` 回到替换前的全部内容。

**P8 接上了语法高亮（Fast Layer，SPEC §8）**：新 crate `crates/highlight`，
纯 Rust、零 C 依赖、零启动成本。**26 份声明式定义**做「结构色」——
关键字、类型、字符串、注释、数字、函数名、元信息，加上 Markdown 的
标题/列表/引用/代码围栏/表格/任务框。核心是**逐行状态机 + 稀疏检查点**：

- 状态 `LineState` 是 **1 字节**（`Copy + Eq`），所以检查点是一张
  「每 256 行一个」的稀疏表，**不是**每行一份；
- 跳到第 10000 行时命中第 9984 行的检查点 → 只扫 16 行；
  没有检查点时**回扫上限 256 行**，再远就**降级不着色**，绝不扫全文件；
- 必含字符预筛：一行里没有触发字符就不进状态机（**38 ns vs 2284 ns，省 98%**），
  但状态仍然正确推进；
- 单行 **500 µs** 预算，超了降级成纯文本并在状态栏记 `⏱N`。

**结果是「一屏 26 行 20–53 µs，446 字节与 1 GiB 文件相同」** ——
着色成本只与「一屏多少行」有关，与文件大小无关。绘制按颜色区间分次
`SetTextColor` + `ExtTextOutW`（典型 **3 次/行**，不是逐字符），
`RenderedLine` 一字节没改（SPEC §7.2「颜色与字形位置分离」）。

> **P8 的短板（如实记录）**：Markdown 的 `**粗体**`/`*斜体*` **未做**
> （要「成对标记」的匹配机器）；HTML/XML 的**标签名未做**（只着色属性
> 字符串与注释）；15 个语言变体回落纯文本；Rust 块注释**三层以上**会提前
> 一层结束（`Context` 只编码 2 层，为保 1 字节 O(1)）；只有 **1 套**主题
> （FR-4.4 的 5 套是 P1）。全部列在
> [phase-2/RESULTS.md §11.8](research/phase-2/RESULTS.md)。

见 [phase-2/RESULTS.md §8](research/phase-2/RESULTS.md) 与 [§9](research/phase-2/RESULTS.md)（P6）、
[§10](research/phase-2/RESULTS.md)（P7）、[§11](research/phase-2/RESULTS.md)（P8）。
完整的「能干什么 / 不能干什么」见下表，阶段一实测数字见
[phase-1/RESULTS.md](research/phase-1/RESULTS.md)。

### 已实现 vs 未实现

| 能力 | 状态 | 说明 |
|---|---|---|
| 打开任意大小文件（分段映射 + 片段树） | ✅ **已实现** | 1 GiB 首屏 174 µs，映射耗时与文件大小无关 |
| 首屏渲染（GDI `ExtTextOutW`，CJK / Tab / emoji） | ✅ **已实现** | 25 行正文 + 行号 + 状态栏 |
| 滚动（滚轮 / 键盘 / 滚动条） | ✅ **已实现** | 帧 p50 123 µs；每帧读 128 KiB 且与文件大小无关 |
| 跳转到行（`Ctrl+G`、`文件:行:列`） | ✅ **已实现** | 两者走同一条路径；无索引时显示 `≈` |
| 跳到末尾（`Ctrl+End`） | ✅ **已实现** | 反向切行，55 µs，读 64 KiB |
| 稀疏两级行索引 + 后台并行 + 侧车 | ✅ **已实现** | 1 GiB 213–226 ms；索引内存 400 字节 |
| 编码识别（UTF-8/BOM/UTF-16/GB18030/Latin-1） | ✅ **已实现** | 只读前 1 MiB；非 UTF-8 会解码后再排版 |
| 换行识别（LF/CRLF/CR/混合主导） | ✅ **已实现** | 在**解码后**的文本上判（UTF-16 的 CRLF） |
| 语言识别（30+ 语言 + Markdown） | ✅ **已实现** | 扩展名 → 文件名 → shebang → 首行正则 → 启发式 |
| 四档降级（完整/视口/结构/纯文本） | ✅ **已实现** | 打开时一次决定、永不提升；状态栏明示 |
| 超长行保护（单行 100 MB） | ✅ **已实现** | 首屏 1.5 ms，截断在视口右缘，行号正确推进 |
| 二进制检测 / 只读打开 | ✅ **已实现** | `[二进制]` / `[只读]` 标记 |
| **命令行 `文件:行:列` 定位** | ✅ **已实现（R8）** | 走 `Ctrl+G` 同一条路径 |
| **`--wait`（阻塞到窗口关闭）** | ✅ **已实现（R8）** | 供外部工具 / AI 接口调用 |
| **`--json`（机器可读输出）** | ✅ **已实现（R8）** | 一行 JSON 到 stdout，退出码照旧 |
| **`--startuptime`** | ✅ **已实现** | 人读走 stderr，`--json` 时并成一行 |
| **`--diff`（差异对比）** | ❌ **未实现** | **阶段三**。现在会明确报错并退出 **3**（不假装实现） |
| **片段树（平衡树，P1 已换）** | ✅ **已实现（P1）** | 语义零变化；编辑成本仍是 O(片段数)，见 [编辑成本现状](research/phase-2/RESULTS.md) |
| **数据层编辑（insert/delete/replace + 事务）** | ✅ **已实现（P2）** | 事务把晚期单键成本压低 6.4×；界面未接 |
| 界面上的编辑（光标 / 按键 / 鼠标 / 输入） | ✅ **已实现（P4b）** | 方向键/Home/End/PgUp/PgDn/回车/退格/Delete、单击定位、双击选词、三击选行、拖动扩选；单键 p50 **83 µs**、每键读 **128 KiB**，与文件大小无关 |
| 撤销 / 重做 | ✅ **已实现（P3 数据层 / P4b 界面）** | `Ctrl+Z` / `Ctrl+Y`；一个撤销单元 = 一个已提交事务，连续输入合批、光标移动断开批次 |
| 编辑后的行号 | ✅ **已实现（P3）** | 片段树自己数（`line_of_offset`），不依赖全量索引 |
| 剪贴板（复制 / 剪切 / 粘贴） | ✅ **已实现（P4b）** | `Ctrl+C/X/V`；只在按键路径上访问剪贴板，启动耗时不受影响 |
| 保存（`Ctrl+S`，分层策略 + 原子替换） | ✅ **已实现（P5）** | 等长 → 原位写只写改动字节（1 GiB 改 1 字节 = 写 1 字节，249 ms）；长度变化 → 全量重写 + `ReplaceFileW` 原子替换（1 GiB 1.78 s）；峰值额外内存 **4.19 MB**，与文件大小无关 |
| 保存的进度与取消 | ✅ **已实现（P5）** | 后台线程保存，状态栏 `保存中 42%`，`Esc` 取消；取消后目标文件不变、无残留临时文件 |
| 保存失败处理 | ✅ **已实现（P5）** | 磁盘空间预检（报「还差多少」）、只读拒绝、权限/路径错误；**不静默失败**，文档保持 dirty |
| 另存为（`Ctrl+Shift+S`） | ✅ **已实现（P6）** | 系统对话框 `GetSaveFileNameW`，**只在按键路径上**；另存后 `path()`/标题栏/状态栏/下次 `Ctrl+S` 全部跟随；跨卷/换目录自动升级成全量档；撤销栈清空（理由见 CHANGELOG）。隐藏开关 `--save-as <路径>` 走同一条路 |
| 关窗时的未保存确认 | ✅ **已实现（P6）** | 正文区三选一面板 `S 保存并退出 / N 不保存退出 / Esc 取消`；保存失败**不退出**；保存进行中关窗则等它完成。决策抽成可单测的 `close::decide`，不测 Win32 |
| 崩溃不丢数据（NFR-2.1） | ✅ **已实现（P6）** | 退出时把未保存内容写到 `%LOCALAPPDATA%\ProjectDocs\backup\`，文件名含原文件名+时间戳；下次打开同名文件时提示恢复（恢复动作 = 打开备份文件）。清理规则见 CHANGELOG |
| 标题栏 `*` 脏标记 | ✅ **已实现（P5/P6）** | `* ProjectDocs — <路径>`，保存后去掉；撤销回到保存点时也跟着去掉 |
| **语法高亮** | ✅ **已实现（P8）** | 新 crate `crates/highlight`（纯 Rust、零 C 依赖、零启动成本）。**26 份声明式定义**（关键字/类型/字符串/注释/数字/函数名/元信息/Markdown 标记）；逐行状态机 + **稀疏检查点每 256 行** + **回扫上限 256 行**（超了就降级，绝不扫全文件）；单行 **500 µs** 预算（超了降级并在状态栏记 `⏱N`）；必含字符预筛省 **98%**；按 `Tier` 四档（完整/视口/结构/纯文本）。**一屏 26 行 20–53 µs，446 字节与 1 GiB 文件相同** —— 着色成本只与「一屏多少行」有关。绘制按颜色区间分次 `SetTextColor`+`ExtTextOutW`（典型 **3 次/行**，不是逐字符）。**短板**：Markdown 的 `**粗体**`/`*斜体*` 未做、HTML 标签名未做、15 个语言变体回落纯文本、只有 1 套主题；见 [P8 报告](research/phase-2/RESULTS.md) |
| **搜索 / 替换** | ✅ **已实现（P7）** | 三层：可见区（同步，微秒）/ 光标附近一屏（同步，毫秒）/ 全文件（后台线程 + 流式 + 可取消）。`Ctrl+F` 查找、`Ctrl+H` 替换；`Enter`/`F3` 下一处、`Shift+Enter`/`Shift+F3` 上一处、`Esc` 关闭（搜索中先取消）。大小写 / 全词可切（`Alt+C` / `Alt+W`）。**1 GiB 首结果 1.7 ms**、扫完 0.41 s（无命中）/ 2.5 s（3500 万处命中）、取消延迟 **0.51 ms**、扫的字节数 = 文件大小。替换从后往前应用，**全部替换是一个撤销单元**。**正则未实现**（FR-3.3 是 P1），输入元字符会明确报「暂不支持正则」；替换预览只给前 K 处片段，**全量 diff 未实现** |
| 另存为时**换编码 / 换行符**（FR-2.8 的后半段） | ❌ 未实现 | 只做到「另存到新路径」，转换层未写 |
| 多光标 / 列选择 | ❌ 未实现 | 阶段三 |
| Markdown 预览 / 大纲 / 折叠 | ❌ 未实现 | 阶段三 |
| 文件树 / 快速打开 / 项目搜索 | ❌ 未实现 | 阶段三 |
| **实时重载**（文件被外部修改） | ❌ 未实现 | FR-1.8，独立需求 |
| **落盘模式**（超内存阈值写临时文件） | ❌ 未实现 | FR-1.7：**只做了检测**（> 2 GiB 显示 `[落盘模式]`），没有真正落盘 |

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
| `Ctrl+G` | 跳转到行 | 输入条在正文区顶部（自绘，零新窗口类） |
| `Ctrl+F` | **搜索** | 同上一条通道；三层搜索的第一层立刻出结果 |
| `Ctrl+H` | **替换** | 替换条（两个输入框，`Tab` 切换） |
| `Ctrl+S` / `Ctrl+Shift+S` | 保存 / 另存为 | P5 / P6 |
| `Ctrl+Z` / `Ctrl+Y` | 撤销 / 重做 | 一个撤销单元 = 一个已提交事务 |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | 复制 / 剪切 / 粘贴 | |
| `Ctrl+A` | 全选 | |
| `Ctrl+↑` / `Ctrl+↓` | 视口首行 / 末行 | 与 `Home` / `End`（行首尾）不同 |
| `Ctrl+Home` / `Ctrl+End` | 文档首 / 末 | |

**搜索条 / 替换条里**（搜索条是**第三级**模式拦截：关窗面板 > 输入条 > 搜索条）：

| 键 | 作用 |
|---|---|
| `Enter` / `F3` | 下一处 |
| `Shift+Enter` / `Shift+F3` | 上一处 |
| `Alt+C` / `Alt+W` | 切换「大小写敏感」/「全词」 |
| `Tab` | 在「查找」/「替换为」之间切换（替换条） |
| `Ctrl+Enter` | 替换当前这处（替换条） |
| `Alt+Enter` | **全部替换**（替换条；一个撤销单元） |
| `Esc` | 关闭并回正文；**搜索还在跑时先取消**（再按一次才关闭） |

搜索条开着时，**除上表之外的按键一律被吞掉**（不会漏进正文）——
与 `Ctrl+G` 输入条、关窗面板同一条纪律。

## 文档

| 文档 | 内容 |
|---|---|
| [research/phase-1/RESULTS.md](research/phase-1/RESULTS.md) | **阶段一成果汇编** — R1–R8 实测表、与 SPEC 的偏差归因、可复跑说明。**数字以它为准** |
| [SPEC.md](SPEC.md) | **需求与设计说明书** — 需求、架构、数据模型、性能设计、实施计划 |
| [CHANGELOG.md](CHANGELOG.md) | **变更记录** — R0–R8 的完整变更，含「现在能干什么 / 不能干什么」一览 |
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
| `startup` | 真启动一次 editor，T1（main → 首帧提交）是多少？ |
| `tier` | 这个文件被判到哪一档？超长行会不会卡死？ |

```powershell
# 一把梭：全部八个，结果落 benchdata\results\<stamp>.json
.\run.ps1 -Bench
.\run.ps1 -BenchOnly open,scroll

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
| 三 | 项目与 Markdown：文件树 + 快速打开 + 预览 | 4–6 周 |

详见 [SPEC.md](SPEC.md#11-分阶段交付)。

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
.\run.ps1 -Open benchdata\s1g.bin # 弹出窗口并打开该文件（肉眼验收入口；R3 起显示真实文本首屏）
.\run.ps1 -Open sample\hello.md   # 小样例：CJK 宽度 / Tab / emoji / 长行裁剪
.\run.ps1 -Probe startup          # T1（main → 首帧提交）跨进程测量，两种启动顺序各 20 次
.\run.ps1 -Bench                  # 跑全部基准，结果落 benchdata\results\<stamp>.json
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
editor --diff <a> <b>       ❌ 未实现（阶段三）→ 明确报错，退出码 3
editor --wait <文件>        阻塞到窗口关闭才退出（供外部工具 / AI 接口调用）
editor --json ...           所有诊断输出改成一行 JSON 到 stdout
editor --startuptime        输出各阶段耗时（人读走 stderr；--json 时并成一行）
```

**退出码**（`--help` 里也是这张表）：

| 码 | 含义 |
|---|---|
| 0 | 正常（含 `--help` / `--version` / 关窗退出） |
| 1 | 打开失败（不存在、是目录、无读取权限、打开后被改动……） |
| 2 | 参数错误（未知选项、缺少取值、`--diff` 操作数个数不对） |
| 3 | 未实现的功能（当前只有 `--diff`） |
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

# --wait：进程在窗口关闭前不退出（脚本里用 Start-Process -PassThru 验证）
$p = Start-Process editor -ArgumentList '--json','--wait','sample\hello.md' -PassThru
$p.HasExited   # → False（窗口还开着）
$p.CloseMainWindow(); $p.WaitForExit(); $p.HasExited   # → True
```

**`--wait` 的诚实说明**：它的行为与不带 `--wait` 时**相同**（消息循环退出 = 窗口关闭）。
差别在于**契约**：不带时退出意味着「程序跑完了」，带时退出意味着「用户看完了」。
它不跟踪修改、不返回选中文本 —— 那是阶段二的 AI 接口。

**`--help` 里刻意写明的「未实现」**：`--diff` 单列一节并标出退出码 3，
另有「本阶段还没有的功能」一节点名正则搜索、预览、实时重载、落盘模式。
一份写着支持、跑起来却给 3 的帮助比没有帮助更坏。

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
├── run.ps1                 # 一键 Build / Run / Test / Probe
├── sample/hello.md         # 肉眼验收用的 2 KB 样例（CJK / Tab / emoji / 长行）
├── .hidden/cargo-config.toml  # 受限网络下的 cargo 代理示例
├── crates/
│   ├── core/               # projectdocs-core：分段映射 / 片段树 / Document / 偏移类型 / 启动追踪
│   ├── text/               # projectdocs-text：行切分（memchr）/ 字宽表 / Tab / UTF-8 流式解码 / 行布局 / 首屏视图 / 四档降级（tier）/ 超长行（longline）
│   ├── platform/           # projectdocs-platform：原生 Win32 最小封装（非 Windows 为存根）
│   └── shell/              # projectdocs-shell：bin `editor`，GDI 渲染（ExtTextOutW 逐行）
└── benches/                # projectdocs-benches：[[bin]] gen / open / bw / probe / tb2 / scroll / startup / tier
```

依赖方向：`core ← text ← shell`、`core ← text ← benches`、`core ← platform ← shell`。
`core` 不依赖任何本地 crate，第三方依赖只有 `memmap2`（文件映射，SPEC 附录 B）；
`text` 另加 `memchr`（行切分的 SIMD 扫描，**只有它用**）；
`shell` 在 Windows 上用 `windows` crate 直接调 GDI。

**排版为什么在 `text` 而不在 `shell`**：`layout` / `view` 需要宽度表、Tab 制表位与 UTF-8
解码，这些都在 `text`；放进 `shell` 会让 `shell` 成为唯一能做排版的地方，基准就测不到
「首屏布局」的纯 CPU 成本（`benches/open` 现测 94 µs @ 1 GiB）。附带结果是
`shell/view.rs` 里**没有任何字符循环**——它只负责把 `(x, y, &[u16])` 交给 GDI。

## 许可

待定。





