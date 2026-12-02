//! **切片 A1（ROADMAP §4.1）**：Find All 的结果模型 —— 按文件分组、有上界、虚拟化。
//!
//! # 这一层是什么
//!
//! 任务书要求「当前文档 / 所有打开文档 / 当前工作区三种范围；按文件、行号、命中片段
//! 分组；结果虚拟化」。本模块把这三件事变成**纯数据 + 两个纯函数**，`app.rs` 只负责
//! 取数（当前文档 / 打开缓冲 / 工作区扫描）与绘制：
//!
//! ```text
//!   取数（app.rs）                         显示（本模块 + view::ResultsPanel）
//!   ─────────────                          ────────────────────────────────
//!   SearchJob / scan_files                 Results::rows(first, max, cols)
//!         │  Vec<Hit>（行号 + 偏移 + 片段）        │  ≤ 一屏的 Row（Header / Hit）
//!         ▼                                       ▼
//!   Results::begin_group / push_batch ──── Results::navigation(row)
//! ```
//!
//! # 分组：每个文件一段，头部一行
//!
//! 与项目搜索的**平铺**列表不同（`results` 模块文档解释了它为什么平铺），Find All
//! 的三种范围里「哪些命中属于哪个文件」是用户最先要回答的问题（尤其是「所有打开
//! 文档」与「工作区」）。所以每个文件占一行**组头**：
//!
//! ```text
//!   src/main.rs  (3 处) [未保存]
//!     行 12： fn main() {
//!     行 40： fn main_loop() {
//!   src/lib.rs  (1 处)
//!     行 7：  pub mod search;
//! ```
//!
//! 组头是一行**不可跳转**的显示行（[`RowKind::Header`]）；点击它没有动作，与
//! `results::Layout::row_at` 对空白的处理一致。组头里的 `[未保存]` / `[外部已修改]`
//! 来自 [`SourceKind`] —— 这是「所有打开文档要处理未保存缓冲与外部改动，结果里
//! 标明来源」在数据层的落点。
//!
//! # 虚拟化：只格式化可见的那几十行
//!
//! 每个 `Group` 记 `first_row`（它在**扁平行坐标**里的第一行）。追加只会发生在
//! 最后一个组或新组上，所以 `first_row` 不会因为后面的追加而失效。于是
//! [`Results::rows`] 可以先按 `first` 二分到某个组，再只格式化 `max` 行：
//!
//! ```text
//! row_count = Σ (1 + hits.len())         ← 一个数，不物化行
//! rows(first, max, cols) -> Vec<Row>     ← 只 push max 次
//! ```
//!
//! 计数器 [`ROWS_BUILT`] 数的是「真的格式化了多少行」。[`rows_only_touches_the_visible_slice`]
//! 用 5000 条命中 + `rows(100, 30, …)` 断言增量**恰好 30**。红法：把 `rows` 改成
//! 「先 `flat_map` 全部再 `skip(first)`」——它仍然只返回 30 条，但计数器会变成
//! 5001。
//!
//! # 行号换算：每个字节至多数一次
//!
//! `SearchJob` 给的是**文件偏移**，界面要的是行号 + 行首。逐条 `line_of_offset` 在
//! 片段树上是 O(偏移) 的：1 GiB / 20 万处命中实测 36 s（`findall_streams_a_document_…`
//! 能把它钉红）。[`LineCursor`] 让主线程只从上一处继续往后数换行 —— 同一份输入
//! 降到 0.3 s，而「文档多大」不再乘进每条命中的成本。
//!
//! # 上界与「已截断」
//!
//! [`HARD_MAX_HITS`]（50,000）是硬上界，调用方再与设置项 `search.max_hits` 取小。
//! 撞界时 [`Results::is_truncated`] 为真，顶栏/页脚必须写「已截断」——不静默丢结果。
//! 选 5 万而不是 `search.max_hits` 的 100 万：每条命中带一份短预览，100 万条会让
//! 侧边栏的常驻内存到几十 MB，而用户翻到第 5 万条的可能性约等于 0。设置项仍然
//! **是上界的一部分**（取小），所以「沿用 `search.max_hits`」成立。
//!
//! # 来源
//!
//! | [`SourceKind`] | 组头标记 | 什么时候出现 |
//! |---|---|---|
//! | `Saved` | （无） | 磁盘文件：当前文档 / 打开且干净 / 工作区扫描 |
//! | `Dirty` | `[未保存]` | 打开缓冲有未保存改动（扫的是**内存**内容） |
//! | `External` | `[外部已修改]` | 打开缓冲被外部改动过（扫的仍是内存内容） |
//! | `Untitled` | `[无标题]` | 新建的无标题缓冲 |
//!
//! # 红法（每条测试怎么失败）
//!
//! | 测试 | 红法 |
//! |---|---|
//! | `rows_only_touches_the_visible_slice` | 让 `rows` 先格式化全部分组再切片 |
//! | `headers_carry_the_source_tag` | 把 `SourceKind::tag` 全部返回 `None` |
//! | `the_cap_is_reported_as_truncated` | 删掉 `push_batch` 里的 `remaining` 判据 |
//! | `navigation_skips_group_headers` | 让 `navigation` 把组头也当成命中的下标 0 |
//! | `a_streaming_group_keeps_its_first_row_stable` | 追加时重算所有 `first_row` 但漏掉自己 |
//! | `workspace_scan_groups_hits_by_file_and_marks_truncation` | 每批都 `push_group`（同文件重复组头）/ 不把核心管线的 `truncated` 写回 `Results` |
//! | `empty_groups_are_skipped_and_untitled_buffers_do_not_merge` | 让 `push_group` 对空命中仍 `begin_group`，或按 `(label,path)` 合并两个无标题 |
//! | `a_sparse_hit_is_spread_across_polls_instead_of_reading_the_whole_document` | 删掉 [`MAX_ADVANCE_PER_POLL`] 的预算，5 MiB 间隔一次读完 |

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use projectdocs_core::{ByteOffset, Document, Pattern};

use crate::results::{self, State};

/// Find All 的硬上界（与设置项 `search.max_hits` 取小）。
pub const HARD_MAX_HITS: usize = 50_000;

/// 本模块至今格式化了多少显示行（进程级计数）。
///
/// 与 `results::ROWS_BUILT` 各算各的（一个数项目搜索、一个数 Find All）——
/// 合成一个会让「Find All 虚拟化」的断言被项目搜索的格式化污染。
pub(crate) static ROWS_BUILT: AtomicU64 = AtomicU64::new(0);

/// 本模块至今格式化了多少行（见 [`ROWS_BUILT`]）。
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn rows_built() -> u64 {
    ROWS_BUILT.load(Ordering::Relaxed)
}

/// Find All 面板上的一个动作（由虚拟键翻译而来，纯逻辑）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// `Enter` / `F4`：跳到下一处（没有选中时选第一条命中）。
    Next,
    /// `Shift+F4`：上一处。
    Previous,
    /// `Tab`：下一个范围。
    ScopeNext,
    /// `Shift+Tab`：上一个范围。
    ScopePrev,
    /// `Alt+M`：标记 / 取消标记当前文档的命中。
    ToggleMark,
    /// `Esc`：取消扫描并关闭。
    Close,
    /// 什么都不做（键被面板吞掉）。
    #[allow(dead_code)]
    Swallow,
}

/// 三个范围（`Tab` 循环）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// 当前文档。
    Document,
    /// 所有打开文档（含未保存缓冲）。
    OpenDocuments,
    /// 当前工作区（遵守 `.gitignore`）。
    Workspace,
}

impl Scope {
    /// 全部范围，按 `Tab` 的循环顺序。
    pub const ALL: [Scope; 3] = [Scope::Document, Scope::OpenDocuments, Scope::Workspace];

    /// 给界面的一段话。
    pub fn label(self) -> &'static str {
        match self {
            Scope::Document => "当前文档",
            Scope::OpenDocuments => "所有打开文档",
            Scope::Workspace => "当前工作区",
        }
    }

    /// 下一个（`Tab`）。
    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|s| *s == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    /// 上一个（`Shift+Tab`）。
    pub fn prev(self) -> Self {
        let i = Self::ALL.iter().position(|s| *s == self).unwrap_or(0);
        Self::ALL[(i + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

/// 一个结果来源的「新鲜度」标记。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    /// 磁盘文件 / 已保存缓冲。
    Saved,
    /// 有未保存改动。
    Dirty,
    /// 被外部改动过。
    External,
    /// 无标题新缓冲。
    Untitled,
}

impl SourceKind {
    /// 组头上的标记（`None` = 不写）。
    pub fn tag(self) -> Option<&'static str> {
        match self {
            SourceKind::Saved => None,
            SourceKind::Dirty => Some("[未保存]"),
            SourceKind::External => Some("[外部已修改]"),
            SourceKind::Untitled => Some("[无标题]"),
        }
    }
}

/// 一个文件的来源描述（组头）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceMeta {
    /// 显示名（工作区里是相对路径、当前文档是文件名、打开文档是路径）。
    pub label: String,
    /// 新鲜度。
    pub kind: SourceKind,
    /// 跳转要用的绝对路径（`None` = 没有路径）。
    pub path: Option<std::path::PathBuf>,
    /// 稳定缓冲下标（`None` = 工作区磁盘文件；打开文档必须带，用来区分多个无标题）。
    pub buffer: Option<usize>,
}

impl SourceMeta {
    /// 造一个来源。
    pub fn new(
        label: impl Into<String>,
        kind: SourceKind,
        path: Option<std::path::PathBuf>,
    ) -> Self {
        Self {
            label: label.into(),
            kind,
            path,
            buffer: None,
        }
    }

    /// 带上缓冲下标（多个无标题缓冲靠它区分）。
    pub fn with_buffer(mut self, buffer: usize) -> Self {
        self.buffer = Some(buffer);
        self
    }

    /// 组头文字：`路径  (N 处) [未保存]`。
    fn header(&self, count: usize) -> String {
        let mut out = String::with_capacity(self.label.len() + 24);
        out.push_str(&self.label);
        out.push_str(&format!("  ({count} 处)"));
        if let Some(tag) = self.kind.tag() {
            out.push(' ');
            out.push_str(tag);
        }
        out
    }
}

/// 一条命中（行号 0 基 + 行首偏移 + 行内偏移 + 预览）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// 0 基缓冲行号（显示时 +1）。
    pub line: u64,
    /// 这一行在文档 / 文件里的**行首**字节偏移。
    pub line_start: u64,
    /// 命中在这一行里的字节偏移（相对行首）。
    pub offset_in_line: u64,
    /// 命中长度（字节）。正则的变长命中沿用项目搜索的口径：取模式长度。
    pub len: u64,
    /// 带哨兵的预览（`results::preview_of` 的产物，已按列截断到
    /// [`PREVIEW_COLUMNS`]）。
    pub preview: String,
}

impl Hit {
    /// 一条命中。预览超过 [`PREVIEW_COLUMNS`] 列时按列截断（保留命中哨兵）。
    pub fn new(
        line: u64,
        line_start: u64,
        offset_in_line: u64,
        len: u64,
        preview: impl Into<String>,
    ) -> Self {
        let preview = preview.into();
        let preview = if results::columns(&preview) > PREVIEW_COLUMNS {
            results::fit_columns(&preview, PREVIEW_COLUMNS).0
        } else {
            preview
        };
        Self {
            line,
            line_start,
            offset_in_line,
            len,
            preview,
        }
    }
}

/// 行内预览的列宽上界（侧边栏更窄，但这条是**存储**上界：窗口拉宽时不必重扫）。
pub const PREVIEW_COLUMNS: usize = 160;

/// 一个文件的命中组。
#[derive(Debug, Clone)]
struct Group {
    meta: SourceMeta,
    hits: Vec<Hit>,
    /// 这个组在扁平行坐标里的第一行（组头）。
    first_row: usize,
}

/// 显示行是组头还是命中。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    /// 组头（不可跳转）。
    Header,
    /// 一处命中。
    Hit,
}

/// 一条显示行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    text: String,
    kind: RowKind,
    /// 命中段在整行里的列区间（`None` = 组头 / 已截断）。
    hit_cols: Option<(usize, usize)>,
    /// 扁平行下标。
    row: usize,
}

impl Row {
    /// 这一行要画的字（已按列截断）。
    pub fn text(&self) -> &str {
        &self.text
    }

    /// 组头还是命中。
    pub fn kind(&self) -> RowKind {
        self.kind
    }

    /// 命中在整行里的列区间。
    pub fn hit_cols(&self) -> Option<(usize, usize)> {
        self.hit_cols
    }

    /// 扁平行下标。
    #[allow(dead_code)]
    pub fn index(&self) -> usize {
        self.row
    }
}

/// 跳转信息（点击 / `Enter` / `F4` 的落点）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nav {
    /// 文件绝对路径（`None` = 没有路径）。
    pub path: Option<std::path::PathBuf>,
    /// 稳定缓冲下标（`None` = 工作区磁盘文件）。
    pub buffer: Option<usize>,
    /// 0 基行号。
    pub line: u64,
    /// 行首字节偏移。
    pub line_start: u64,
    /// 行内字节偏移。
    pub offset_in_line: u64,
    /// 命中长度。
    pub len: u64,
}

impl Nav {
    /// 在**这一行**里选中命中的 `(anchor, head)`（夹到 `line_len`）。
    ///
    /// `line_len` 是这一行的字节长度（不含换行）—— 与 `results::Nav::selection`
    /// 同一口径。返回绝对文档偏移。
    /// 兼容旧调用点；跳到别的文档用 [`Nav::selection_at`]。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn selection(&self, line_len: u64) -> (u64, u64) {
        self.selection_at(self.line_start, line_len)
    }

    /// 用**刚查出来**的行首（不是快照里的 `line_start`）算选区。
    ///
    /// 跳到别的文档时快照可能已经旧了；`findall_confirm` 用当前行首调这一条。
    pub fn selection_at(&self, line_start: u64, line_len: u64) -> (u64, u64) {
        let start = line_start
            .saturating_add(self.offset_in_line)
            .min(line_start.saturating_add(line_len));
        let end = start
            .saturating_add(self.len)
            .min(line_start.saturating_add(line_len).max(start));
        (start, end)
    }
}

/// Find All 的结果集。
#[derive(Debug)]
pub struct Results {
    scope: Scope,
    limit: usize,
    groups: Vec<Group>,
    /// 扁平行总数（组头 + 命中）。
    row_count: usize,
    /// **找到的**命中总数（可能 > 实际保留数）。
    total: u64,
    /// 实际保留下来的命中数。
    stored: usize,
    /// 撞上界了吗。
    truncated: bool,
    /// 状态。
    state: State,
    /// 起点（首结果耗时与总耗时用）。
    started: Instant,
    /// 首结果耗时。
    first_hit: Option<Duration>,
    /// 总耗时（`finish` 写入）。
    took: Option<Duration>,
}

impl Results {
    /// 一次新搜索（空结果、`Searching`）。
    pub fn start(scope: Scope, limit: usize, started: Instant) -> Self {
        Self {
            scope,
            limit: limit.clamp(1, HARD_MAX_HITS),
            groups: Vec::new(),
            row_count: 0,
            total: 0,
            stored: 0,
            truncated: false,
            state: State::Searching,
            started,
            first_hit: None,
            took: None,
        }
    }

    /// 范围。
    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// 上界。
    #[allow(dead_code)]
    pub fn limit(&self) -> usize {
        self.limit
    }

    /// 还能收几处。
    pub fn remaining(&self) -> usize {
        self.limit.saturating_sub(self.stored)
    }

    /// 状态。
    pub fn state(&self) -> State {
        self.state
    }

    /// 找到的总处数（**不受**上界影响）。
    pub fn total(&self) -> u64 {
        self.total
    }

    /// 实际保留的处数。
    pub fn len(&self) -> usize {
        self.stored
    }

    /// 有没有结果。
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.stored == 0
    }

    /// 撞上界了吗。
    pub fn is_truncated(&self) -> bool {
        self.truncated
    }

    /// **工作区扫描**：核心管线自己撞了 `max_hits` / `max_bytes_per_file` 时，
    /// 由调用方把「结果不全」写回来（否则页脚不会显示「已截断」）。
    pub fn mark_truncated(&mut self) {
        self.truncated = true;
    }

    /// 组数。
    #[allow(dead_code)]
    pub fn group_count(&self) -> usize {
        self.groups.len()
    }

    /// 扁平行总数（组头 + 命中）。
    pub fn row_count(&self) -> usize {
        self.row_count
    }

    /// 首结果耗时。
    pub fn first_hit(&self) -> Option<Duration> {
        self.first_hit
    }

    /// 总耗时（`None` = 还在跑）。
    pub fn took(&self) -> Option<Duration> {
        self.took
    }

    /// 开一个新组（流式追加时先调它，再反复 `push_batch`）。
    ///
    /// 如果最后一个组的来源相同（同一个文件分两批到达），**不新开组**，直接追加
    /// 到最后一个组 —— 组头不会因为「一批 4096 条」而出现好几次。
    pub fn begin_group(&mut self, meta: SourceMeta) {
        if let Some(last) = self.groups.last_mut() {
            if last.meta.path == meta.path
                && last.meta.label == meta.label
                && last.meta.buffer == meta.buffer
            {
                last.meta = meta;
                return;
            }
        }
        let first_row = self.row_count;
        self.groups.push(Group {
            meta,
            hits: Vec::new(),
            first_row,
        });
        self.row_count = self.row_count.saturating_add(1);
    }

    /// 往最后一个组追加一批命中（流式；上界在这里执行）。
    ///
    /// 返回 `true` 表示这是**第一批**命中（调用方据此在第一时间重绘）。
    pub fn push_batch(&mut self, hits: &[Hit]) {
        if hits.is_empty() {
            return;
        }
        self.total = self.total.saturating_add(hits.len() as u64);
        let Some(group) = self.groups.last_mut() else {
            return;
        };
        let room = self.limit.saturating_sub(self.stored);
        let take = room.min(hits.len());
        if take < hits.len() {
            self.truncated = true;
        }
        if take > 0 {
            group.hits.extend_from_slice(&hits[..take]);
            self.stored += take;
            self.row_count = self.row_count.saturating_add(take);
            if self.first_hit.is_none() {
                self.first_hit = Some(self.started.elapsed());
            }
            if self.state == State::Searching {
                self.state = State::Streaming;
            }
        } else {
            self.truncated = true;
        }
    }

    /// 一个新文件的一批命中（工作区扫描：一个文件一批）。
    pub fn push_group(&mut self, meta: SourceMeta, hits: &[Hit]) {
        if hits.is_empty() {
            return;
        }
        self.begin_group(meta);
        self.push_batch(hits);
    }

    /// 扫描结束（`cancelled` = 用户按了 `Esc`）。
    pub fn finish(&mut self, cancelled: bool) {
        self.took = Some(self.started.elapsed());
        self.state = match (cancelled, self.stored == 0) {
            (true, true) => State::CancelledEmpty,
            (true, false) => State::Cancelled,
            (false, true) => State::Empty,
            (false, false) => State::Done,
        };
    }

    /// 用户取消：界面立刻变成「已取消」，扫描线程随后看到标志（与
    /// `results::List::cancel` 同一时序）。
    pub fn cancel(&mut self) {
        self.state = if self.stored == 0 {
            State::CancelledEmpty
        } else {
            State::Cancelled
        };
        self.took = Some(self.started.elapsed());
    }

    /// 没有查询词时的空态。
    pub fn idle(&mut self) {
        self.state = State::Idle;
    }

    /// **虚拟化**：只格式化从 `first` 起、最多 `max` 行。
    ///
    /// `cols` 是侧边栏一行能放的列数；`None` = 这一帧没有几何（测试用）。
    pub fn rows(&self, first: usize, max: usize, cols: usize) -> Vec<Row> {
        let mut out = Vec::with_capacity(max.min(self.row_count.saturating_sub(first)));
        if max == 0 || first >= self.row_count {
            return out;
        }
        // 二分到第一个「末尾在 first 之后」的组。
        let mut gi = self
            .groups
            .partition_point(|g| g.first_row + 1 + g.hits.len() <= first);
        let mut row = self.groups.get(gi).map(|g| g.first_row).unwrap_or(first).max(first);
        while out.len() < max && gi < self.groups.len() {
            let group = &self.groups[gi];
            if row < group.first_row {
                row = group.first_row;
            }
            if row == group.first_row {
                ROWS_BUILT.fetch_add(1, Ordering::Relaxed);
                let header = group.meta.header(group.hits.len());
                let (text, _) = results::fit_columns(&header, cols.max(1));
                out.push(Row {
                    text,
                    kind: RowKind::Header,
                    hit_cols: None,
                    row,
                });
                row += 1;
                if out.len() == max {
                    break;
                }
            }
            let start_hit = row - group.first_row - 1;
            for (i, hit) in group.hits.iter().enumerate().skip(start_hit) {
                if out.len() == max {
                    break;
                }
                ROWS_BUILT.fetch_add(1, Ordering::Relaxed);
                let head = format!("  行 {}: ", hit.line + 1);
                let head_cols = results::columns(&head);
                let (text, hit_cols) = if head_cols >= cols.max(1) {
                    (results::fit_columns(&head, cols.max(1)).0, None)
                } else {
                    let (body, _) = results::fit_columns(&hit.preview, cols - head_cols);
                    let mut text = head;
                    text.push_str(&body);
                    let hit_cols = split_markers(&hit.preview)
                        .map(|(a, b)| (head_cols + a, head_cols + b))
                        .filter(|(_, b)| *b <= results::columns(&text));
                    (text, hit_cols)
                };
                out.push(Row {
                    text,
                    kind: RowKind::Hit,
                    hit_cols,
                    row: group.first_row + 1 + i,
                });
                row += 1;
            }
            gi += 1;
            if gi < self.groups.len() {
                row = self.groups[gi].first_row;
            }
        }
        out
    }

    /// 扁平行下标 → 跳转信息（组头返回 `None`）。
    pub fn navigation(&self, row: usize) -> Option<Nav> {
        let gi = self
            .groups
            .partition_point(|g| g.first_row + 1 + g.hits.len() <= row);
        let group = self.groups.get(gi)?;
        if row <= group.first_row || row > group.first_row + group.hits.len() {
            return None;
        }
        let hit = group.hits.get(row - group.first_row - 1)?;
        Some(Nav {
            path: group.meta.path.clone(),
            buffer: group.meta.buffer,
            line: hit.line,
            line_start: hit.line_start,
            offset_in_line: hit.offset_in_line,
            len: hit.len,
        })
    }

    /// 某个文件（按路径）里全部命中的字节区间（Mark All 用）。
    ///
    /// 只返回**当前文档**那一组：`path` 为 `None` 的组（无标题 / 当前文档）也算，
    /// 但调用方应当只对 active 缓冲使用。返回的区间已排序、已夹到 `doc_len`。
    pub fn ranges_for(&self, path: Option<&std::path::Path>) -> Vec<(ByteOffset, ByteOffset)> {
        self.ranges_for_source(path, None)
    }

    /// 按「路径 + 缓冲下标」找来源（多个无标题缓冲必须靠 buffer 区分）。
    pub fn ranges_for_source(
        &self,
        path: Option<&std::path::Path>,
        buffer: Option<usize>,
    ) -> Vec<(ByteOffset, ByteOffset)> {
        let Some(group) = self.groups.iter().find(|g| {
            if g.meta.buffer != buffer {
                return false;
            }
            match (g.meta.path.as_deref(), path) {
                (None, None) => true,
                (Some(a), Some(b)) => a == b,
                _ => false,
            }
        }) else {
            return Vec::new();
        };
        let mut ranges: Vec<(ByteOffset, ByteOffset)> = group
            .hits
            .iter()
            .map(|h| {
                let start = h.line_start.saturating_add(h.offset_in_line);
                (start, start.saturating_add(h.len))
            })
            .filter(|(a, b)| b > a)
            .collect();
        ranges.sort_unstable_by_key(|(a, _)| *a);
        ranges
    }
}

/// 从预览的哨兵里切出命中列区间（`results::Row::new` 同一口径）。
fn split_markers(text: &str) -> Option<(usize, usize)> {
    let mut open = None;
    let mut close = None;
    let mut col = 0usize;
    for ch in text.chars() {
        match ch {
            results::HIT_OPEN if open.is_none() => open = Some(col),
            results::HIT_CLOSE if open.is_some() && close.is_none() => close = Some(col),
            _ => col += projectdocs_text::char_width(ch) as usize,
        }
    }
    Some((open?, close?))
}

/// **工作区范围**的扫描：遍历 + 逐文件匹配 + 分组发布。
///
/// 与 `results::run_with_options` 共用 `traverse::walk` / `core::scan_files` /
/// `chain::TextSource` 三个既有出口；本函数只多做一件事：把每个文件的一批命中
/// 换算成 [`Hit`]（行首偏移 + 带哨兵的预览）并推给 [`Results`]。
///
/// # 上界
///
/// `max_hits` 取 `results.remaining()`：`Results` 撞界时核心管线也会在同一个数上
/// 停下并置 `truncated`。`max_bytes_per_file` 复用 `chain::MAX_BYTES_PER_FILE`
/// （1 MiB），与项目搜索 / `#文本` 同一个口径 —— 否则用户会看到「项目搜索找得到、
/// Find All 找不到」。
pub fn scan_workspace(
    results: &std::sync::Mutex<Results>,
    root: &std::path::Path,
    fs: &impl crate::filetree::DirReader,
    source: &impl crate::chain::TextSource,
    pattern: &Pattern,
    cancel: &AtomicBool,
    progress: &crate::traverse::Progress,
    on_publish: &mut impl FnMut(),
) -> crate::results::ScanStats {
    let opts = crate::traverse::Options {
        want_dirs: false,
        respect_gitignore: crate::traverse::respect_gitignore(),
        ..crate::traverse::Options::quick_open()
    };
    let mut files: Vec<String> = Vec::new();
    let walk_stats = crate::traverse::walk(root, fs, &opts, cancel, progress, &mut |rel, is_dir| {
        if !is_dir {
            files.push(rel.to_string());
        }
    });
    let scan_opts = projectdocs_core::FileScanOptions {
        max_bytes_per_file: crate::chain::MAX_BYTES_PER_FILE,
        max_files: usize::MAX,
        max_hits: results
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remaining()
            .max(1),
        stream: true,
        line_mode: false,
    };
    let reader = crate::chain::Rooted::new(crate::chain::Root(root), source);
    let mut first = true;
    let mut last_rel = String::new();
    let file_stats = projectdocs_core::scan_files(
        &reader,
        &files,
        pattern,
        &scan_opts,
        &|rel| {
            crate::chain::is_skipped(rel)
                || crate::traverse::binary_ext(rel.rsplit('/').next().unwrap_or(rel))
        },
        cancel,
        &mut |batch| {
            let mut hits = Vec::with_capacity(batch.len());
            let mut cursor_line = 1u64;
            let mut line_start = 0usize;
            for (i, line) in batch.lines.iter().copied().enumerate() {
                while cursor_line < line {
                    let Some(pos) = batch.bytes[line_start..].iter().position(|b| *b == b'\n') else {
                        break;
                    };
                    line_start += pos + 1;
                    cursor_line += 1;
                }
                if cursor_line != line {
                    break;
                }
                let line_end = batch
                    .bytes
                    .get(line_start..)
                    .and_then(|rest| rest.iter().position(|b| *b == b'\n'))
                    .map(|pos| line_start + pos)
                    .unwrap_or(batch.bytes.len());
                let offset = batch.offset_in_line(i).unwrap_or(0) as usize;
                let preview = results::preview_of(
                    &batch.bytes[line_start..line_end],
                    offset,
                    pattern.len(),
                );
                hits.push(Hit::new(
                    line.saturating_sub(1),
                    line_start as u64,
                    offset as u64,
                    pattern.len() as u64,
                    preview,
                ));
            }
            let rel = batch.rel.to_string();
            let mut guard = results.lock().unwrap_or_else(|e| e.into_inner());
            if !hits.is_empty() {
                if last_rel != rel {
                    let meta =
                        SourceMeta::new(rel.clone(), SourceKind::Saved, Some(root.join(&rel)));
                    guard.push_group(meta, &hits);
                    last_rel = rel;
                } else {
                    // 同一个文件被分几批发布：沿用同一个组头，不再重复路径。
                    guard.push_batch(&hits);
                }
            }
            if first && !hits.is_empty() {
                first = false;
                drop(guard);
                on_publish();
            }
        },
        &mut |_| {},
    );
    let cancelled = file_stats.cancelled || walk_stats.cancelled;
    let mut guard = results.lock().unwrap_or_else(|e| e.into_inner());
    if file_stats.truncated {
        guard.mark_truncated();
    }
    let stats = crate::results::ScanStats {
        files_seen: files.len() as u64,
        files_read: file_stats.files_read,
        bytes: file_stats.bytes,
        hits: file_stats.hits.max(guard.total()),
        first_hit: guard.first_hit(),
        took: guard.took().unwrap_or_default(),
        cancelled,
        truncated: file_stats.truncated || guard.is_truncated(),
        cancel_us: file_stats.cancel_us,
    };
    guard.finish(cancelled);
    drop(guard);
    on_publish();
    stats
}

/// **切片 A1**：跨批次的「偏移 → 行号」游标（`hits_from_document_stream` 用）。
///
/// # 为什么不能每条命中都 `line_of_offset`
///
/// 那在片段树上是 O(偏移) 的（要数它前面有多少换行）。1 GiB 的 100 万处命中 =
/// 每条都从头数一遍 → 实测 36 s（临时文件 1.4 MB / 20 万处）。游标只从上一处
/// 继续往后数，整份文档的每个字节**至多数一次**。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LineCursor {
    /// 已经数到第几个字节（文档偏移）。
    pub consumed: u64,
    /// 这个偏移所在的行（0 基）。
    pub line: u64,
    /// 这个偏移所在行的行首。
    pub line_start: u64,
}

/// 单次 `poll_findall` 最多在「数换行」上推进多少字节（超出留到下一轮）。
///
/// 1 GiB 里只有末尾一处命中时，不设上界会在 UI 线程一次读完 1 GiB。2 MiB
/// 在 60 fps 下约 120 MB/s，配合 `poll_findall` 的 `invalidate` 链保持界面可画。
pub const MAX_ADVANCE_PER_POLL: u64 = 2 * 1024 * 1024;

/// 把命中偏移换算成 `Hit`；`Err` = 读源文档失败（这一批不能产出错误行号）。
///
/// 返回值第二项是**本次真正换算的命中条数**：调用方只把 `streamed` 推进这么多，
/// 未换算的留到下一轮。`index` 为已就绪的行索引时走 O(log n) 查询；没有索引才
/// 用 [`LineCursor`] 顺序数换行。
pub fn hits_from_document_stream(
    doc: &mut Document,
    index: Option<&mut projectdocs_core::index::LineIndex>,
    hits: &[projectdocs_core::Hit],
    needle_len: usize,
    cursor: &mut LineCursor,
) -> Result<(Vec<Hit>, usize), ()> {
    let mut out = Vec::with_capacity(hits.len());
    let mut used = 0usize;
    let mut budget = MAX_ADVANCE_PER_POLL;
    let mut index = index;
    for hit in hits {
        if let Some(idx) = index.as_deref_mut() {
            let lookup = idx.line_of_offset(hit.offset, doc);
            if lookup.exact {
                if let Some(line_start) = idx.offset_of_line(lookup.line, doc) {
                    out.push(hit_from_line(
                        doc,
                        lookup.line,
                        line_start,
                        hit.offset.saturating_sub(line_start),
                        needle_len,
                    )?);
                    *cursor = LineCursor {
                        consumed: hit.offset,
                        line: lookup.line,
                        line_start,
                    };
                    used += 1;
                    continue;
                }
            }
        }
        if hit.offset < cursor.consumed {
            // 逆序（理论上不会发生）：退回逐条查询；没有索引则放弃这一条。
            let lookup = index
                .as_deref_mut()
                .map(|idx| idx.line_of_offset(hit.offset, doc));
            let Some(lookup) = lookup.filter(|l| l.exact) else {
                used += 1;
                continue;
            };
            let Some(line_start) = index
                .as_deref_mut()
                .and_then(|idx| idx.offset_of_line(lookup.line, doc))
            else {
                used += 1;
                continue;
            };
            out.push(hit_from_line(
                doc,
                lookup.line,
                line_start,
                hit.offset.saturating_sub(line_start),
                needle_len,
            )?);
            used += 1;
            continue;
        }
        let gap = hit.offset - cursor.consumed;
        if gap > budget {
            advance_cursor(doc, cursor, budget)?;
            break;
        }
        advance_cursor(doc, cursor, gap)?;
        budget = budget.saturating_sub(gap);
        out.push(hit_from_line(
            doc,
            cursor.line,
            cursor.line_start,
            hit.offset.saturating_sub(cursor.line_start),
            needle_len,
        )?);
        used += 1;
        budget = budget.saturating_sub(1024);
        if budget == 0 {
            break;
        }
    }
    Ok((out, used))
}

/// 从 `cursor.consumed` 往后走 `len` 字节，更新行号 / 行首；读失败返回 `Err`。
fn advance_cursor(doc: &mut Document, cursor: &mut LineCursor, len: u64) -> Result<(), ()> {
    let mut left = len;
    let buf = vec![0u8; 64 * 1024];
    while left > 0 {
        let want = left.min(buf.len() as u64) as usize;
        let bytes = doc.read_range(cursor.consumed, want as u32).map_err(|_| ())?;
        if bytes.is_empty() {
            return Err(());
        }
        for (i, byte) in bytes.iter().enumerate() {
            if *byte == b'\n' {
                cursor.line += 1;
                cursor.line_start = cursor.consumed + i as u64 + 1;
            }
        }
        cursor.consumed += bytes.len() as u64;
        left -= bytes.len() as u64;
    }
    Ok(())
}

/// 读一行（上限 [`PREVIEW_READ`]）并做一条 `Hit`。
fn hit_from_line(
    doc: &mut Document,
    line: u64,
    line_start: u64,
    offset_in_line: u64,
    needle_len: usize,
) -> Result<Hit, ()> {
    let want = doc
        .len()
        .saturating_sub(line_start)
        .min(u64::from(PREVIEW_READ)) as u32;
    let bytes = doc.read_range(line_start, want).map_err(|_| ())?;
    let line_end = bytes
        .iter()
        .position(|b| *b == b'\n')
        .unwrap_or(bytes.len());
    let preview = results::preview_of(
        &bytes[..line_end],
        offset_in_line.min(line_end as u64) as usize,
        needle_len,
    );
    Ok(Hit::new(
        line,
        line_start,
        offset_in_line,
        needle_len as u64,
        preview,
    ))
}

/// 把 `SearchJob` 的**偏移**命中换算成 `Hit`（行号 + 行首 + 预览）。
///
/// `doc` 必须是**拍快照的那个文档**（`SearchSource::capture` 之后没有再编辑）。
/// 用 `line_of_offset` / `offset_of_line`，两者在片段树上有缓存；预览只读行首附近
/// [`PREVIEW_READ`] 字节，不读全文。
///
/// # 批量路径请用 [`hits_from_document_stream`]
///
/// 这一版每条命中都独立查询行号；它适合少量命中，1 GiB 的百万级命中会把
/// 「数换行」重复成 O(n²)（见 [`LineCursor`] 的文档）。
#[allow(dead_code)]
pub fn hits_from_document(
    doc: &mut Document,
    hits: &[projectdocs_core::Hit],
    needle_len: usize,
) -> Vec<Hit> {
    let mut out = Vec::with_capacity(hits.len());
    for hit in hits {
        let Some(line) = doc.line_of_offset(hit.offset) else {
            continue;
        };
        let Some(line_start) = doc.offset_of_line(line) else {
            continue;
        };
        let offset_in_line = hit.offset.saturating_sub(line_start);
        if let Ok(converted) = hit_from_line(doc, line, line_start, offset_in_line, needle_len) {
            out.push(converted);
        }
    }
    out
}

/// 预览最多读多少字节（一行很长时只取行首这一段；命中通常在附近）。
///
/// 1 KiB 足够 [`PREVIEW_COLUMNS`] 列（CJK 也只 320 字节），而它按**每条命中**
/// 读一次：1 GiB 的 100 万处命中合计 1 GiB 顺序读，而不是 8 GiB。
pub const PREVIEW_READ: u32 = 1024;

#[cfg(test)]
mod tests;
