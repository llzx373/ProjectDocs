# 变更记录

本项目的所有重要变更记录于此文件。

格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)。

## [未发布]

### 新增
- **R1：分段映射 + 片段树，打开时间与文件大小解耦**
  - `projectdocs-core::map`：`SegmentedMap` —— `memmap2` 滑动窗口映射（默认 1 GiB 窗口、64 KiB 对齐、预取相邻一个窗口），带 NFR-2.3 元信息校验（`(len, mtime)` 变化 → `CoreError::FileChanged`）
  - `projectdocs-core::piece`：`PieceTree` —— `Vec<Piece>` + 前缀和，`open_whole` 建单片段树 O(1)；`chunks(range)` 不复制字节；`push_piece`/`normalize` 预留 SPEC §6.2 的合并规则
  - `projectdocs-core::document`：`Document::open` 只做 stat → 映射首窗口 → 建单片段树（**不读全文、不建索引、不数行**）；`read_range` / `first_line_window`；`OpenOptions` 为 R6 的 `--readonly` 预留
  - `projectdocs-core` 新增 `--startuptime` 标记常量：`map_open`、`doc_ready`、`first_screen_scan`
  - `projectdocs-shell`：`editor <文件>` 真的打开文件，stderr 报「打开 <path>：<len> 字节，首屏 <n> 字节，耗时 <map_us> µs（映射）/ <total_us> µs（总计）」；打开失败退出码 1
  - `projectdocs-benches`：`gen`（生成指定大小/行密度的测试文件）、`open`（打开成本分解，输出一行 JSON，含 p50/min）
  - `run.ps1 -Bench`：一键 gen + open（8 MiB / 1 GiB）
- **项目骨架：workspace + 可运行的 `editor` 二进制**
  - `projectdocs-core`：`ByteOffset`/`LineNo` 统一 `u64`、`BufferId`、零依赖 `StartupTrace`、手写 `CoreError`
  - `projectdocs-text`：`newline_len`（LF/CRLF/CR 0/1/2）与 `TextStats` 字节统计，零第三方依赖
  - `projectdocs-platform`：原生 Win32 最小封装（窗口类/建窗/显示/消息循环 + DPI 探测），非 Windows 为存根
  - `projectdocs-shell`：`editor` 二进制，支持 `--version`/`-V`/`--help`/`-h`/`--startuptime`（报告写 stderr）
  - `projectdocs-benches`：`probe`（进程内启动地板，输出一行 JSON）
  - `run.ps1`（`-Build`/`-Run`/`-Test`）与 `.hidden/cargo-config.toml`（受限网络代理示例）
- 需求与设计说明书（SPEC.md），包含功能需求、非功能需求、架构设计、实施计划
- 项目 README
- 已验证的技术事实清单（打开成本、索引吞吐、大文件偏移运算等）
- **GUI 开发模式调查报告**（[research/gui-mode/GUI-DEV-MODE.md](research/gui-mode/GUI-DEV-MODE.md)），含选型结论、5 个待验项、第一周 spike 顺序
- **可复跑的启动基准**（[research/gui-mode/probes](research/gui-mode/probes)）：5 个探针 + 一键脚本 + 原始数据
  - 口径：进程创建 → 首帧提交，只算进程内部
  - 本机基线（30 次/探针，中位数）：纯 Win32+GDI 54.4 ms、分层启动（先像素）48.0 ms、winit+D3D11 327.5 ms

### 设计决策
- 文档结构采用分段映射 + 片段树，实现打开时间与文件大小的解耦
- 行索引采用两级稀疏锚点，兼顾内存与查询速度
- 全系统偏移统一为 64 位整数
- 语法高亮按视口处理，并设有每行时间预算与分级降级
- 扩展机制优先采用外部命令管道，避免插件影响启动时间
- **GUI 形态：自建 UI Shell**。生态调查确认所有现成编辑器控件（egui `TextEdit`、iced 文本控件、iced-code-editor、egui_code_editor）都强制持有连续字符串与自有行模型，与片段树冲突；`gpui 0.2.2` 因 7 个依赖在 crates.io 返回 404 而无法解析；Zed 的 `editor` crate 为 GPL-3.0-or-later
- **窗口：`winit` 精确锁 0.30.13**。0.31 仍为 beta（拆分子 crate、`Window`/`ActiveEventLoop` 改 trait、砍掉泛型 user event），且 `egui-winit 0.37` 与 `iced_winit 0.14` 均仍依赖 `^0.30`
- **文本栈：`harfrust` + `skrifa`**，替代已停在 2024-11 的 `rustybuzz`
- **启动策略：分层**。GDI 先出像素，D3D11 上下文延后；设备创建固定消耗约 241 ms（同进程第二次仍需 205 ms）
- **否决 `tree-sitter`**：硬依赖 `cc`（C 编译器），破坏 NFR-4.1
- **否决 `d3d11` crate**：其 `present()` 吞掉 `Err`，设备丢失会被静默忽略

### 第二阶段调查（自建 UI 未决问题）
- **报告**：[Q-INVESTIGATION.md](research/gui-mode/Q-INVESTIGATION.md)，验证 4 个开放问题，其中 2 条结论被推翻
- **探针**：`q2_d3d11_link`（链接方式）、`q3_winit_show` + `q3b_show_internals`（可见化成本）、`q4_devattr`（设备创建归因）、`pe_imports.mjs`（导入表读取）
- **脚本**：`run_q.ps1` 跑开放问题矩阵，与 `run_all.ps1`（基线）分离
- **数据**：`data/q-20261123_221705.*`，15 组 × 30 次

### 被推翻的第一阶段结论
- **设备创建「每次都要付 205 ms」→ 区分场景**：并发创建 **29.70 ms**，释放后重建 **184.88 ms**。真实场景（关窗再开）属于后者
- **`DXGI_ADAPTER_FLAG_SOFTWARE` 把 RTX 3090 标成 software → 撤销**：是探针 vtable 序号错误（用 12，应为 10）读到垃圾，真实值为 `false`

### 第二阶段关键发现
- **WARP 设备创建 5.39 ms vs 硬件 265.52 ms（49 倍）**：为「首帧用 WARP、硬件后台热切换」提供了可行路径
- **winit `set_visible` 的 ~100 ms 已归因**：与主题探测无关（显式 Dark 仍 100.54 ms），约 40 ms 为一次性初始化（同进程第二窗口 38.88 ms），余下每次都要付
- **决定性数据：T1 ≤ 60 ms 只能走原生 Win32**——原生建窗+可见 31.64 ms，winit 路径 189.50 ms
- **D3D11 导入表对首帧无影响**（±3 ms 噪声内），但决定 250 ms 由谁付（static 30.83 vs dynamic 282.14 的设备创建）

### 仍未完成
- 设备创建 265 ms 的**异机复测**（唯一剩下的解释是 NVIDIA 驱动/预览版系统特有）
- **CJK + emoji 字形回退与首次排版耗时**（fontique vs DirectWrite）——自建文本层唯一没有答案的部分
- WARP 首帧方案可行性（swapchain 能否在设备切换时不重建窗口）

### 待办/待验
- 首帧指标口径需重新定义（80 ms 是总预算，非业务预算），见 [GUI-DEV-MODE.md §6.1](research/gui-mode/GUI-DEV-MODE.md)
- ~~设备创建原因未定位~~ → 已定位为硬件驱动实例初始化；待**异机复测**排除「本机驱动特有」
- ~~winit `set_visible` 贵 70 ms 原因未定位~~ → 已归因，见 [Q-INVESTIGATION.md §2](research/gui-mode/Q-INVESTIGATION.md)




