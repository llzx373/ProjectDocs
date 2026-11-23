# 变更记录

本项目的所有重要变更记录于此文件。

格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)。

## [未发布]

### 新增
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

### 待办/待验
- 首帧指标口径需重新定义（80 ms 是总预算，非业务预算），见调查报告 §6.1
- 240 ms 设备创建的原因未定位（三个候选假设）
- winit `set_visible(true)` 比原生 `ShowWindow` 贵约 70 ms，原因未定位

