//! ProjectDocs 核心基础设施。
//!
//! 这里是全系统其余部分要共用、且必须**一次定死**的约定与结构：
//!
//! - [`ids`]：跨模块的偏移/行号类型。全系统统一 `u64`，禁止 `usize` 出现在跨模块接口（SPEC §5.3）。
//! - [`trace`]：零依赖的启动耗时记录器，`--startuptime` 的数据来源（SPEC §11「贯穿全程」）。
//! - [`error`]：手写的 `CoreError`。刻意不引 `thiserror`，因为启动路径要付每一个依赖的代价。
//! - [`map`]：`SegmentedMap` —— 只读原文件的滑动窗口映射（SPEC §5.1 / §5.4）。
//! - [`piece`]：`PieceTree` —— 引用不可变来源的片段序列，打开 O(1)（SPEC §5.1）。
//! - [`document`]：`Document` —— 前两者的组合，把「打开时间与文件大小无关」变成代码（SPEC §6.1）。
//!
//! # R1 的唯一承诺
//!
//! > 打开一个文件的时间与文件大小无关。
//!
//! 这条承诺的可执行形式是 [`document::Document::open`]：它只做 `stat` → 映射首窗口 →
//! 建单片段序列，**不读全文、不建行索引、不统计行数**（SPEC §6.1 硬约束）。
//! 打开路径期间的所有 trace 标记名以 `&'static str` 常量导出
//! （[`map::TRACE_MAP_OPEN`]、[`document::TRACE_DOC_READY`]、
//! [`document::TRACE_FIRST_SCREEN_SCAN`]），shell 只负责传入 `&mut StartupTrace` ——
//! 本 crate 因此**不依赖 shell**，方向始终是 `shell → core`。

pub mod document;
pub mod error;
pub mod ids;
pub mod map;
pub mod piece;
pub mod trace;

pub use document::{
    Document, OpenOptions, FIRST_SCREEN_BYTES, TRACE_DOC_READY, TRACE_FIRST_SCREEN_SCAN,
};
pub use error::CoreError;
pub use ids::{BufferId, ByteOffset, LineNo};
pub use map::{SegmentedMap, WindowSlice, ALIGN, TRACE_MAP_OPEN, WINDOW_SIZE};
pub use piece::{Piece, PieceRef, PieceTree, Source};
pub use trace::StartupTrace;
