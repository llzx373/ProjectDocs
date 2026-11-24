# ProjectDocs

一个启动极快、**打开时间与文件大小无关**的文本编辑器。面向"AI 生成代码、人来阅读和修改"的工作流。

## 核心主张

> **打开一个文件的时间应当与文件大小无关。**

这条约束推导出整个架构：

- 打开只建**结构**，不读内容
- 索引在**后台**建，可随时打断
- 任何需要读完整文件的操作都**可取消、有进度**

## 当前状态

**R7 已落地：超长行保护与四档降级 —— 状态栏明示档位，100 MB 的单行也不卡死**。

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

R5 的结论保持不变：**能真正浏览 1 GiB 文件**，**滚动帧 150 µs**（目标 ≤ 8 ms），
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

R4 的索引结论保持不变（它是 R5 的前提）：1 GiB 全索引 **226 ms**（≤ 400 ms）、
索引内存 **400 字节**、侧车命中 **1.6 ms**、首帧比索引早 116 ms。

实测（本机，`bw` 各 3 轮 / `open` 各 10 次）：

| 线程数 | 1 GiB 索引 p50 | 吞吐 | 加速比 |
|---|---:|---:|---:|
| 1 | 1,200 ms | 0.90 GB/s | 1.00× |
| 2 | 637 ms | 1.69 GB/s | 1.88× |
| 4 | 362 ms | 2.97 GB/s | 3.32× |
| **8** | **226 ms** | **4.74 GB/s** | **5.30×** |
| 16 | 170 ms | 6.32 GB/s | 7.07× |

| 指标 | 数值 | 目标 |
|---|---|---|
| 1 GiB 全索引（8 线程） | **226 ms** | ≤ 400 ms ✓ |
| 侧车命中（`.pdindex`） | **1.6 ms** | < 5 ms ✓ |
| 1 GiB 索引内存 | **400 字节**（17 锚点 × 16 B） | 12 KB 级 ✓ |
| 首屏布局（1 GiB） | 113 µs | < 5 ms ✓ |
| 打开路径读取 | 65,536 B + 侧车首 1 MiB | 上限不变 ✓ |

> **索引绝不阻塞首帧**（NFR-2.4）。实测 trace：`index_background_start` 在
> **14,998 µs**，`first_frame_committed` 在 **65,137 µs**，索引在 **181,929 µs**
> 才完成 —— 首帧比索引早 116 ms。侧车命中时索引在打开路径上就绪
> （`index_sidecar_hit` 1.7 ms，仍在首帧之前）。
>
> **关于 226 ms vs SPEC 的 29 ms/GB**：SPEC §7.3 的 34.5 GB/s 是「数据已在内存」的
> 数字。实测 8 线程只有 4.74 GB/s，瓶颈是**冷读盘 + 页错误**（本机固态盘顺序读约
> 1 GB/s，单线程 1.2 s 也印证了这一点），不是算法。热缓存下 16 线程能到 6.3 GB/s。
> 这个差距如实报告，见 [CHANGELOG](CHANGELOG.md)。

截图（肉眼验收）：

| 截图 | 验证什么 |
|---|---|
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

| 目标 | 数值 | 状态 |
|---|---|---|
| 打开 1 GB → 首屏 | < 5 ms | **已验证（R1：映射 + 首屏窗口 ≈ 0.11 ms；R3：布局再 +0.09 ms）** |
| 首屏布局与文件大小无关 | 同量级 | **已验证（8 MiB 128 µs vs 1 GiB 150 µs）** |
| 打开 1 GB → 全索引就绪 | ≤ 400 ms | **已验证 226 ms（R4，8 线程）** |
| 1 GB 文件内存占用 | < 50 MB | **已验证 400 字节索引（R4）** |
| 冷启动 → 首帧 | ≤ 80 ms | **⚠ 需重新定义**，见下 |
| 按键 → 屏幕更新 | ≤ 16 ms | 设计目标 |

> **首帧目标已发现口径问题**：本机实测「进程创建 → 首帧提交」的地板是 **47.98 ms**（分层启动：GDI 先出像素），
> 其中主要是建窗与 DWM 合成成本，与图形框架选谁无关；D3D11 设备创建另需 **241 ms**，且不能阻塞首帧。
> 80 ms 不是「留给业务的预算」，而是总预算。修订建议见 [GUI-DEV-MODE.md](research/gui-mode/GUI-DEV-MODE.md#61-修订-spec-的启动指标)。

> **R3 对 T1 的观察**：R3 的首帧要画 25 行正文 + 25 个行号（R2 只有一行自检文字），
> 但 `first_paint` 的 delta 仍在 **11–15 ms**，与 R2 的 **10–13 ms** 同档 —— GDI 的
> `ExtTextOutW` 每行约 0.084 ms（[GDI-ASSESSMENT §3.2](research/gui-mode/GDI-ASSESSMENT.md)），
> 25 行约 2 ms，被冷启字形栅格化掩盖了。T1 的波动主要来自 `window_shown`（26–42 ms，
> 系统合成延迟），不是正文渲染。

截图（肉眼验收，见 [research/gui-mode/data/shots/](research/gui-mode/data/shots/)）：

| 截图 | 验证什么 |
|---|---|
| [r3-1gib-first-screen.png](research/gui-mode/data/shots/r3-1gib-first-screen.png) | 1 GiB 文件首屏：真实文本、行号 1–25、状态栏 `1,073,741,824 字节 · 行 1` |
| [r3-cjk-width.png](research/gui-mode/data/shots/r3-cjk-width.png) | CJK 宽度（每字 2 列）、Tab 制表位（4 列）、emoji、长行裁剪、深色主题 |

## 文档

| 文档 | 内容 |
|---|---|
| [SPEC.md](SPEC.md) | **需求与设计说明书** — 需求、架构、数据模型、性能设计、实施计划 |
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

**基准**：

```powershell
# 扫描吞吐与线程扩展性（SPEC §7.3 的直接验证）
cargo run --release -p projectdocs-benches --bin bw -- --path benchdata/s1g.bin --threads 1,2,4,8,16

# 打开成本 + 冷索引 + 侧车命中
cargo run --release -p projectdocs-benches --bin open -- --path benchdata/s1g.bin --runs 10

# R5：连续滚动 100 帧（每帧 3 行）—— 报每帧耗时与**每帧读取量**
cargo run --release -p projectdocs-benches --bin scroll -- --path benchdata/s1g.bin --runs 100
cargo run --release -p projectdocs-benches --bin scroll -- --path benchdata/s8m.bin --runs 100

# R5：跳到最后一行
cargo run --release -p projectdocs-benches --bin scroll -- --path benchdata/s1g.bin --jump-end

# R7：档位决策与超长行保护（SPEC §8.2 / §8.3）
cargo run --release -p projectdocs-benches --bin tier -- --path benchdata/s1g.bin   # → structural
cargo run --release -p projectdocs-benches --bin tier -- --path benchdata/s8m.bin   # → full
cargo run --release -p projectdocs-benches --bin tier -- --path benchdata/longline2m.txt --longline
```

`scroll` 的输出里 **`bytes_read_per_frame_p50` 是「滚动不读全文」的唯一直接证据**：
1 GiB 与 8 MiB 必须报出同一个数（131,072 B）。基准内部还有一条 `assert`——
任何一帧超过 128 KiB 就直接失败，而不是只把数字印出来让人扫一眼。

`editor --no-index` 不建索引（给基准与「只想看文字」的场景）。

`editor --tier <full|viewport|structural|plain>` 手动指定降级档位（SPEC §8.2：用户可手动切换，
这是**唯一**能把档位定到自动判定之外的途径）。自动判定在打开时一次性完成、之后永不改变 ——
状态栏末段就是它（`[完整]` / `[视口]` / `[结构]` / `[纯文本]`）。

**R5 的隐藏选项**（截图验收用，不进 `--help`）：`--goto-line <N>`（等价于按 `Ctrl+G`
输入 N 回车）与 `--goto-end`（等价于 `Ctrl+End`）。两者走的都是真实路径 ——
用它截出来的图才证明得了键盘操作能用。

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
.\run.ps1 -Run --version          # 运行 editor，参数原样透传
.\run.ps1 -Run --startuptime --version
.\run.ps1 -Run --startuptime benchdata\s1g.bin   # 打开文件并看各阶段耗时
```

脚本会显式设置 `CARGO_TARGET_DIR` 指向**仓库根**的 `target/`，所以无论从哪个目录调用，
产物位置都一致。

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
└── benches/                # projectdocs-benches：[[bin]] gen / open / probe / startup / bw / scroll / tier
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





