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
//! - [`index`]：`LineIndex` / `IndexBuild` —— 稀疏两级行索引，后台并行、可取消（SPEC §5.2）。
//! - [`indexfile`]：`.pdindex` 侧车持久化，三项信任条件（SPEC §5.2）。
//! - [`addbuf`]：`AddBuffer` —— 追加式修改缓冲，编辑字节的不可变来源（SPEC §5.1）。
//! - [`edit`]：`EditTransaction` —— 一串编辑攒起来、结束时一次落到树上（SPEC §6.2）。
//! - [`undo`]：`UndoStack` —— 撤销/重做，**每个已提交事务一个撤销单元**（SPEC FR-2.2）。
//! - [`save`]：`save` —— **分层保存**（SPEC §6.3）：等长时原位写、长度变化时整份重写
//!   并原子替换，全程有进度、可取消（FR-2.7 / NFR-2.2）。
//!
//! # P3：撤销/重做与编辑后的行号
//!
//! 这两件事是一起做的，因为它们卡在同一个地方：**全量索引在文档变脏时不可用**
//! （[`index::IndexBuild::build`] 明确返回 `Unsupported`）。于是
//!
//! | 需求 | 落地位置 | 不依赖索引的理由 |
//! |---|---|---|
//! | 撤销/重做 | [`undo::UndoStack`] + [`document::Document::undo`] | 逆操作只引用 `AddBuffer` 里那些**永不改变**的区间 |
//! | 编辑后的行号 | [`piece::PieceTree::line_of_offset`] | 树自带 `sub_lines` 缓存，缺的只是「数一片」 |
//!
//! 撤销不引入第二套分组逻辑：P2 的事务边界就是撤销单元，自动提交（`MAX_OPS_PER_TXN`）
//! 由「输入批次编号」吸收，于是「按住键敲 5000 个字」是一个单元。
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
//!
//! # R4 的补账
//!
//! 打开 O(1) 的代价是「不知道有多少行」。R4 用 [`index::LineIndex`] 补上：
//! 索引在**后台**建（[`index::IndexBuild`]，rayon 并行、每 4 MiB 检查一次取消），
//! 建成的结果可以写进 `.pdindex` 侧车（[`indexfile`]），下次打开**只读首 1 MiB**
//! 就能信任它。打开路径仍然只碰 64 KiB + 侧车首 1 MiB（NFR-2.4）。

pub mod addbuf;
// **阶段四 2.1**：行级文件差异（`--diff` 与替换预览共用 hunk / 统一 diff 模型）。
// 与 UI 无关：只有字节、偏移、行号，全部判据都可以在没有窗口的地方逐项对拍。
pub mod diff;
pub mod document;
pub mod edit;
pub mod error;
pub mod ids;
pub mod index;
pub mod indexfile;
// **阶段四 2.3**：细粒度行锚点（`.pdlines`）—— 「按行号定位」只读 ≤ 一个步长。
// 与 `index` 各算各的账：`index` 回答「偏移 → 行号」，本模块回答「行号 → 偏移」。
pub mod lines;
pub mod map;
pub mod piece;
// **FR-3.3 / FR-3.6**：零依赖的 RE2 子集（Pike VM，线性时间、带捕获组）。
// 与 UI 无关：只有字节、偏移与捕获槽；搜索层把它当成「可变的长度」的一条匹配通道。
pub mod regex;
pub mod save;
// **P7**：三层搜索 + 替换（SPEC §6.4 / FR-3.1·3.2·3.4·3.6）。与 UI 无关 ——
// 只有字节、偏移与「命中」；全部判据都可以在没有窗口的情况下逐字节对拍。
pub mod search;
pub mod trace;
pub mod undo;

pub use addbuf::AddBuffer;
pub use diff::{
    diff_files, diff_lines, split_lines, DiffLine, DiffOptions, DiffScope, FileDiff, Hunk, Line,
    LineKind, DEFAULT_CONTEXT, DEFAULT_LOOKAHEAD, DEFAULT_MAX_OUTPUT_BYTES, DEFAULT_MAX_OUTPUT_LINES,
    DEFAULT_MAX_TABLE_LINES,
};
pub use document::{
    Document, OpenOptions, FIRST_SCREEN_BYTES, TRACE_DOC_READY, TRACE_FIRST_SCREEN_SCAN,
};
pub use edit::{apply_ops, CommitReport, EditOp, EditTransaction, MAX_OPS_PER_TXN};
pub use error::CoreError;
pub use ids::{BufferId, ByteOffset, LineNo};
pub use save::{
    cross_volume_strategy, human_bytes, plan, save, save_as, save_to_path, CancelFlag, SaveError,
    SaveOptions, SaveOutcome, SavePlan, SaveReport, SaveStrategy, SidecarDisposition, WritePiece,
    WRITE_CHUNK,
};
pub use index::{
    last_lines, Anchor, ChunkResult, IndexBuild, LineEstimate, LineIndex, LineLookup, LinePosition,
    TailWindow, L1_STEP, L2_STEP, QUERY_CHUNK, READ_CHUNK, TAIL_MAX_WINDOWS, TAIL_WINDOW,
};
pub use indexfile::{IndexFileHeader, IndexTrust, SIDECAR_EXT};
pub use lines::{
    build as build_line_anchors, load as load_line_anchors, offset_of_line as line_offset,
    read_line_range, save as save_line_anchors, Anchor as LineAnchor, LineAnchors, LINE_ANCHOR_STEP,
    LINES_EXT, READ_CAP,
};
pub use search::{
    count_hits, expand_replacement, find_hits_in_bytes, is_word_byte, join_rel, looks_binary, pick,
    preview_replace, preview_replace_diff, replace_all, replace_hits, replace_hits_pattern,
    replace_in_bytes, scan_files, search_all, search_around, search_last, search_visible, ByteHitSet,
    FileHits, FileReader, FileScanOptions, FileScanStats, Hit, HitSink, Pattern, PatternError,
    Predicate, PreviewItem, ReplacePreview, ReplaceReport, Search, SearchJob, SearchOptions,
    SearchOutcome, SearchSource, Searcher, Window, WindowReader, PREVIEW_MAX_HUNKS,
    PREVIEW_SNIPPET_BYTES, PREVIEW_WINDOW_BYTES, PREDICATE_REACH, RING_RADIUS, VISIBLE_CAP, WINDOW,
};
pub use map::{SegmentReader, SegmentedMap, WindowSlice, ALIGN, TRACE_MAP_OPEN, WINDOW_SIZE};
pub use piece::{
    count_lines_of_bytes, FnSource, Piece, PieceRef, PieceSource, PieceTree, Source,
    LINE_COUNT_UNKNOWN, MAX_PIECE_LEN,
};
pub use regex::{Context as RegexContext, Regex, RegexError, MAX_MATCH as REGEX_MAX_MATCH};
pub use trace::StartupTrace;
pub use undo::{
    compress, inverse_of_delete, inverse_of_insert, span_of, spans_for_delete, CoalesceScope,
    RemovedSpan, UndoEntry, UndoStack,
};
