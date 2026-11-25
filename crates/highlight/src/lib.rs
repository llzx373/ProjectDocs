//! ProjectDocs **Fast Layer 语法高亮**（SPEC §8）。
//!
//! # 一句话
//!
//! 声明式语法表（`&'static`）+ 逐行状态机 + 稀疏检查点 —— 纯 Rust、零 IO、
//! 零启动成本。它给「一屏的行」产出「一屏的颜色区间」，而**不改动排版结果**。
//!
//! # 模块地图（按数据流排）
//!
//! | 模块 | 干什么 | 谁调用 |
//! |---|---|---|
//! | [`syntax`] | 语法定义的类型（`Style` / `Context` / `Definition`）| 全部 |
//! | [`langs`] | 45 种语言的定义表 + `Lang → &'static Definition` | [`engine`] |
//! | [`state`] | `LineState` + 稀疏检查点 + 回扫规划 | [`engine`] |
//! | [`scan`] | **逐行状态机**（首字节派发 + 预筛）| [`engine`] |
//! | [`budget`] | 500 µs 预算 + 降级计数 | [`engine`] |
//! | [`attach`] | 字节 ↔ 码元的映射（与 `layout_line` 同规则）| [`engine`] |
//! | [`spans`] | 颜色区间（码元下标 + 样式）| [`engine`] / 绘制层 |
//! | [`tier`] | 四档在引擎里的参数（回扫预算 / 样式集）| [`engine`] |
//! | [`theme`] | 5 套内置**语法色**调色板（每套 13 色）| 绘制层 |
//! | [`engine`] | 把上面全部串起来：一屏进、一屏出 | `crates/shell` |
//!
//! # 三条硬约束（都能在代码里找到执行点）
//!
//! 1. **不改排版**：`crates/text` 一个字节都没动过（除了只新增的
//!    `RenderedLine::unit_starts` 之外）。颜色是**旁路**数据 ——
//!    见 [`spans`] 的模块文档。
//! 2. **成本与文件大小无关**：本 crate 没有 `Document`、没有 `read_range`、
//!    没有任何「按文件大小循环」的地方。回扫上限 256 行是硬常量
//!    （[`state::MAX_BACKTRACK`]）。
//! 3. **打开不付钱**：语法表全是 `&'static`（[`langs::definition`] 是一次
//!    `match`）。`Engine::new` 不分配任何东西（`BTreeMap` 与 `Vec` 都是惰性长的）。
//!
//! # 用法
//!
//! ```no_run
//! use projectdocs_highlight::{Engine, LineIn, Style};
//! use projectdocs_text::{Lang, Tier};
//!
//! let mut engine = Engine::new(Lang::Rust, Tier::Full);
//! let lines: Vec<&[u8]> = vec![b"fn main() {", b"    let s = \"hi\";", b"}"];
//! let rows: Vec<LineIn<'_>> = lines
//!     .iter()
//!     .enumerate()
//!     .map(|(i, b)| LineIn {
//!         line_no: i as u64,
//!         bytes: b,
//!         unit_count: b.len() as u16, // ASCII 行：码元数 == 字节数
//!         is_long: false,
//!     })
//!     .collect();
//! // 回扫用 `read`；这里所有行都在 `rows` 里，所以它一次都不会被调用。
//! let out = engine.highlight_screen(0, &rows, |_| None);
//! assert_eq!(out.len(), 3);
//! // `fn` 是关键字 → 至少一个颜色区间。
//! assert!(out[0].coloured());
//! ```

#![forbid(unsafe_code)]

pub mod attach;
pub mod budget;
pub mod engine;
pub mod langs;
pub mod scan;
pub mod spans;
pub mod state;
pub mod syntax;
pub mod theme;
pub mod tier;

#[cfg(test)]
mod tests;

pub use budget::{Decision, Degrades, LINE_BUDGET_US};
pub use engine::{colour, Engine, LineIn, LineOut, MAX_SCAN_BYTES};
pub use langs::{definition, DISTINCT_LANGUAGES};
pub use spans::{Run, Spans, StyleSet};
pub use state::{Checkpoint, Checkpoints, LineState, CHECKPOINT_INTERVAL, MAX_BACKTRACK};
pub use syntax::{Context, Definition, Style};
pub use theme::Colours;
pub use tier::Profile;
/// `Tier`（降级档位）来自 `projectdocs-text`；这里再导出一次，让高亮的调用方
/// 不必同时 `use` 两个 crate 的同名类型。
pub use projectdocs_text::Tier;
