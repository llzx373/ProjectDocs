//! **编辑器接线层**：把「按键 / 鼠标」翻译成「文档编辑 + 光标移动 + 撤销批次」。
//!
//! # 这一层解决什么问题
//!
//! `caret`（纯几何）与 `Document`（纯数据）之间缺一段**策略**：
//!
//! - 用户按 `Backspace` 时，要删的是「选区」还是「光标左边那个字符」？
//! - 连续敲 20 个字符，撤销时应当**一次撤掉整批**，还是一次撤一个字？
//! - 只读文档上按 `x`，是静默无效、还是给一条提示？
//! - 编辑之后光标应当跟着走，还是留在原地？
//!
//! 这四条都不属于 `caret`（它不该知道撤销栈）也不属于 `Document`（它不该知道
//! 「用户按了哪个键」）。所以它们全部落在本模块，并且**只走一条路径**：
//!
//! ```text
//! Editor::insert / backspace / delete_forward / undo / redo ...
//!     → Document::{insert, delete, replace, undo, redo} + coalesce_next
//!     → Document::end_edit()            ← 立刻提交（每键一个事务）
//!     → Caret 跟着走                      ← 用 EditOutcome 里的新偏移
//! ```
//!
//! # 为什么每次按键都 `end_edit()`，而不是「等输入停顿再提交」
//!
//! P2 的注释说「不要每敲一个字就 `end_edit`」（那是 O(n·片段数)）。但 P4a 已经把
//! 这条成本拆开了：**纯插入事务提交时不读任何字节**（`needs_base = false`），
//! 只有事务里出现 `Delete` 才需要基准快照。所以「每键提交」现在的代价是
//! 「一次片段树重建 / 按键」—— 那是 `benches/keystroke` 直接量出来的数
//! （要求 `key_us_max ≤ 16_000`）。
//!
//! **为什么必须每键提交**：`WM_PAINT` 与 `TextView::locate_view` 读的都是**树上**的
//! 内容（`read_range` 不会看到未提交的事务）。不提交就画不出刚敲的那个字 ——
//! 用户会看到「打字没反应」。这一条是 P4b 的硬约束，不是可选的优化。
//!
//! 想保留「一批输入 = 一个撤销单元」的语义，靠 [`Document::coalesce_next`]：
//! 提交只影响**树**，撤销单元的合并由 `CoalesceScope` + 批次号决定，两者无关。
//!
//! # 只读文档
//!
//! `Document::insert` 会返回 `CoreError::Unsupported`。本模块**不吞掉它**：
//! 返回 [`EditOutcome::Rejected`] 并带上原因，让 `app.rs` 把原因写进状态栏。
//! 「静默无效」是 P4b 明确禁止的行为（需求原文：「不能静默无效」）。

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use projectdocs_core::{CoalesceScope, Document, Pattern, SearchOptions};

use crate::caret::{Caret, Grid, Motion, Select, TextSource};

/// 「选中所有匹配」允许的最大模式长度（选区 / 词）。超过它就放弃，不把整段
/// 巨型选区当搜索模式。
const MAX_OCCURRENCE_BYTES: u64 = 4096;
/// 「选中所有匹配」最多生成多少个光标（1 万个已经远超可用性）。
pub(crate) const MAX_CURSORS: usize = 10_000;
/// 列选择最多跨多少行（Alt+拖动一般只在一屏内；这个上界防的是脚本化滥用）。
const MAX_BLOCK_LINES: u64 = 10_000;
/// **切片 D2**：一次行操作最多读写多少字节（块 + 每个邻居行）。
///
/// 行操作要把整块读进内存（排序 / 去重天生如此），所以必须有一个上界：8 MiB 是
/// 「一次能改完、用户也看得完」的量级；超了就拒绝并给原因，而不是把 1 GiB 读进来
/// 再排一遍（那会卡死窗口，且没有撤销的余量）。
pub(crate) const MAX_LINEOP_BYTES: u64 = 8 * 1024 * 1024;

/// 一次编辑的结果（`app.rs` 据此决定重绘哪些区域）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditOutcome {
    /// 什么都没发生（例如在文档首按退格、或 `Delete` 没有选区）。
    Unchanged,
    /// 文档变了：脏区必须重画正文区；状态栏的位置段也可能要改。
    Replaced {
        /// 改动区间（文档坐标，改动**之后**的坐标）。
        ///
        /// 用于两件事：① 判断光标是否需要滚动到可见；② 诊断/基准报告。
        start: u64,
        /// 插入的字节数（删除时为 0）。
        inserted: u64,
        /// 删除的字节数（纯插入时为 0）。
        deleted: u64,
    },
    /// **被拒绝**（只读文档、二进制档……）：`reason` 是给状态栏的一句话。
    ///
    /// 它和 `Unchanged` 是两件事：前者要显示提示，后者什么都不用做。
    Rejected {
        /// 给用户看的原因（简体中文，一句话）。
        reason: &'static str,
    },
}

/// 光标移动类动作的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moved {
    /// 光标是否动了（没动就不必重绘）。
    pub moved: bool,
    /// 光标是否离开了视口（`app.rs` 据此决定要不要 `ToLine`）。
    pub needs_scroll: bool,
}

/// **C02**：把剪贴板文本的行尾统一成当前文档的 EOL。
///
/// `Document` 只应有一种行尾；从浏览器/别的编辑器粘贴来的 CRLF 混进 LF 文档会
/// 让「一行」在保存后变成两种字节，后续按行操作全部对不齐。`\r\n`、裸 `\r`、
/// `\n` 都归一成 `eol`，其它字节原样保留。
pub fn normalize_paste(bytes: &[u8], eol: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + bytes.len() / 16);
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\r' => {
                i += if bytes.get(i + 1) == Some(&b'\n') { 2 } else { 1 };
                out.extend_from_slice(eol);
            }
            b'\n' => {
                i += 1;
                out.extend_from_slice(eol);
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    out
}

/// 编辑器：光标 + 数据源的组合。
///
/// 它**不持有** `Document` —— 数据源由调用方按需借出（`&mut dyn TextSource`）。
/// 这样 `app.rs` 可以在同一个函数里既改文档又查行号，而不必把 `Document`
/// 的所有权交给一个长期存在的结构体（那会让 `run.opened.doc` 的借用变得很别扭）。
pub struct Editor {
    /// 当前光标（`anchor` / `head` / 保列目标）。
    ///
    /// **多光标（FR-2.3）**：它始终是「主光标」；额外光标在 [`Editor::extras`]。
    /// 单光标时 `extras` 为空，所有既有行为逐字节不变。
    pub caret: Caret,
    /// 额外光标（主光标之外）。不变量：已排序、互不重叠、不包含主光标。
    ///
    /// 为什么不是 `Vec<Caret>` 加一个 `primary: usize`：`caret` 字段被 `app.rs`
    /// 的 30 多处直接读写（滚动、IME、状态栏、搜索快照），把它改成索引会让每一处
    /// 都要先解引用一次。主光标留在原地、额外光标旁挂，旧调用点一行不用改。
    pub extras: Vec<Caret>,
    /// 文档的换行风格（`\r\n` 还是 `\n`）。
    ///
    /// 从 `conformance.eol` 读出来，**在整个会话里不变**（检测只在打开时做一次）。
    /// `Enter` 插的就是它 —— 需求原文：「按文档的换行符风格插入」。
    pub eol: &'static [u8],
    /// 只读标记（`--readonly`）。编辑路径先看它，再动文档。
    pub readonly: bool,
}

impl Editor {
    /// 新建编辑器：光标在 `offset`，无选区。
    pub fn new(offset: u64, eol: &'static [u8], readonly: bool) -> Self {
        Self {
            caret: Caret::at(offset),
            extras: Vec::new(),
            eol,
            readonly,
        }
    }

    /// 光标总数（主光标恒为 1）。
    pub fn cursor_count(&self) -> usize {
        1 + self.extras.len()
    }

    /// 主光标 + 额外光标（主光标在第一个）。
    pub fn all_carets(&self) -> Vec<Caret> {
        let mut out = Vec::with_capacity(1 + self.extras.len());
        out.push(self.caret);
        out.extend_from_slice(&self.extras);
        out
    }

    /// 排序、去重、合并重叠选区，并让主光标保持在原来的 `head` 附近。
    ///
    /// 判据：
    /// - 起点相同的完全相同的 Caret 去重；
    /// - `next.start < last.end` 的两个**选区**合并成一个（否则一次编辑会删两遍）；
    /// - 主光标 = 包含原 `head` 的那个合并结果，没有则取起点最近的一个。
    pub fn normalize_cursors(&mut self) {
        let old_head = self.caret.head;
        let mut all = self.all_carets();
        all.sort_by_key(|c| (c.start(), c.end(), c.head));
        let mut merged: Vec<Caret> = Vec::with_capacity(all.len());
        for c in all {
            if let Some(last) = merged.last_mut() {
                if c.start() < last.end() {
                    let start = last.start().min(c.start());
                    let end = last.end().max(c.end());
                    *last = Caret {
                        anchor: start,
                        head: end,
                        goal: None,
                    };
                    continue;
                }
                if c.start() == last.start() && c.end() == last.end() {
                    continue;
                }
            }
            merged.push(c);
        }
        let primary = merged
            .iter()
            .position(|c| c.start() <= old_head && old_head <= c.end())
            .or_else(|| {
                merged
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, c)| c.start().abs_diff(old_head))
                    .map(|(i, _)| i)
            })
            .unwrap_or(0);
        self.caret = merged[primary];
        self.extras = merged
            .into_iter()
            .enumerate()
            .filter(|(i, _)| *i != primary)
            .map(|(_, c)| c)
            .collect();
    }

    /// 用一组光标替换当前光标集（会规范化；主光标是参数里的 `primary`）。
    pub fn set_carets(&mut self, primary: Caret, extras: Vec<Caret>) {
        self.caret = primary;
        self.extras = extras;
        self.normalize_cursors();
    }

    /// 把 `c` 设为新的主光标，旧主光标降为额外光标。
    pub fn add_caret_as_primary(&mut self, c: Caret) {
        let old = self.caret;
        self.extras.push(old);
        self.caret = c;
        self.normalize_cursors();
    }

    /// 清掉额外光标（主光标不动）。返回之前有没有额外光标。
    pub fn clear_extra_cursors(&mut self) -> bool {
        if self.extras.is_empty() {
            return false;
        }
        self.extras.clear();
        self.normalize_cursors();
        true
    }

    /// 光标位置（= `head`）。
    pub fn offset(&self) -> u64 {
        self.caret.head
    }

    /// 有选区吗。
    pub fn has_selection(&self) -> bool {
        self.caret.has_selection()
    }

    /// 移动光标（**不碰文档**）。
    ///
    /// 移动之后调 `break_undo_batch`：用户「移开光标再打字」应当开一个新的撤销单元，
    /// 否则 `Ctrl+Z` 会把两段不相干的输入一起撤掉（P3 的文档写明这是调用方的责任）。
    ///
    /// **批次 4.2**：它是 [`Editor::move_to_in`] 的缺省形态（`Page::Contiguous`）。
    /// 生产路径现在全部走 `move_to_in`（键盘移动要可见行表），所以这个薄包装只剩
    /// 测试与「不关心折叠的调用点」用。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn move_to(
        &mut self,
        doc: &mut Document,
        motion: Motion,
        select: Select,
        grid: &Grid,
    ) -> Moved {
        self.move_to_in(doc, motion, select, grid, &crate::caret::Page::Contiguous)
    }

    /// **批次 4.2**：带「一屏可见行表」的移动。
    ///
    /// [`Editor::move_to`] 是它的缺省形态（`Page::Contiguous`），于是所有既有调用点
    /// （鼠标、滚轮、搜索确认……）一字未改 —— **折叠只在一条路径上生效**：
    /// 键盘移动（`app::apply_edit` 的 `EditKey::Move`）。这一条取舍写在
    /// `app::move_caret_key` 的文档里。
    pub fn move_to_in(
        &mut self,
        doc: &mut Document,
        motion: Motion,
        select: Select,
        grid: &Grid,
        page: &crate::caret::Page,
    ) -> Moved {
        let mut all = self.all_carets();
        let mut moved = false;
        let mut src = DocSource::new(doc);
        // `PageUp/PageDown` 先展开成 N 次上下移动 —— 这样「翻页保列」与「连按 ↑↓
        // 保列」是同一段代码（`caret::motion_sequence` 的注释）。
        let seq = crate::caret::motion_sequence(motion, grid.page_rows);
        for c in all.iter_mut() {
            for m in &seq {
                let next = crate::caret::move_caret(&mut src, *c, *m, select, page);
                if next != *c {
                    moved = true;
                }
                *c = next;
            }
            c.clamp(src.len());
        }
        // 主光标保持在 `all[0]`；规范化会把落在同一位置的光标合并。
        self.caret = all[0];
        self.extras = all[1..].to_vec();
        self.normalize_cursors();
        let line = src.line_of(self.caret.head);
        let doc = src.document_mut();
        // 光标移动之后**必然**断开撤销批次。
        //
        // 判据是「执行了一个移动动作」，**不是**「位置变了」。曾经写成
        // `if head != before.head`，于是 `End` 在行尾按（位置不变）不会断开批次 ——
        // 用户「先打字、按 End、再打字」得到**一个**撤销单元，Ctrl+Z 把两段
        // 一起撤掉（`moving_the_caret_breaks_the_undo_batch` 抓到的）。
        // 任何移动意图都应开启新批次，哪怕它正好落在原地。
        doc.break_undo_batch();
        let needs_scroll = match line.and_then(|l| grid.scroll_for(l)) {
            Some(top) => top != grid.top_line,
            None => false,
        };
        Moved {
            moved,
            needs_scroll,
        }
    }

    /// 插入一级缩进（`Tab`，FR-2.6）。
    ///
    /// # 为什么它**不是** `Typing` 撤销批次
    ///
    /// [`Editor::insert`] 对纯插入调 `coalesce_next(CoalesceScope::Typing)`，于是
    /// 「连续打字」合成一个撤销单元。缩进不属于打字：用户按 `Tab`、写一行、再按
    /// `Tab`，`Ctrl+Z` 应当先撤掉**最后一个缩进**，而不是把三件事一起撤掉。
    /// 所以这里先 `break_undo_batch()`，让它自成一个单元，再走 `insert`。
    ///
    /// 其余语义与 [`Editor::insert`] 完全一致（有选区先替换、只读拒绝、立刻
    /// `end_edit`），因为**它调的就是** `insert`：本项目只有一条写路径。
    pub fn indent(&mut self, doc: &mut Document, style: crate::indent::IndentStyle) -> EditOutcome {
        if self.readonly {
            return EditOutcome::Rejected {
                reason: "只读文档：不能缩进（用 --edit 或 文件 > 允许编辑 解锁）",
            };
        }
        // **A07**：有选区时按**被选区覆盖的每一行**缩进，而不是把整个选区替换成
        // 一级缩进（`body_tab` 的旧语义）。选中三行按 Tab 必须得到三行各缩进一级、
        // 文字一个不少。
        if self.all_carets().iter().any(|c| c.selection().is_some()) {
            if let Some(outcome) = self.indent_selected_lines(doc, style) {
                return outcome;
            }
        }
        let plan = crate::indent::body_tab(self.caret, style);
        doc.break_undo_batch();
        // `insert` 会按 `bytes.len()` 自己算新 `head`；而 `plan.caret` 是同一条公式
        // （`start + len`）的**唯一**来源，两者不一致就说明其中一处算错了。
        debug_assert_eq!(plan.caret, plan.start + plan.bytes.len() as u64);
        self.insert(doc, &plan.bytes)
    }

    /// 选区覆盖的所有行首（去重、升序）。没有选区时返回空（调用方走插入路径）。
    fn selected_line_starts(&mut self, doc: &mut Document) -> Vec<u64> {
        let carets = self.all_carets();
        let mut src = DocSource::new(doc);
        let mut starts = Vec::new();
        for c in &carets {
            let Some((anchor, head)) = c.selection() else {
                continue;
            };
            let last = if head > anchor { head - 1 } else { anchor };
            let Some(first_line) = src.line_of(anchor) else {
                continue;
            };
            let Some(last_line) = src.line_of(last) else {
                continue;
            };
            for line in first_line..=last_line {
                if let Some(start) = src.line_start(line) {
                    starts.push(start);
                }
            }
        }
        starts.sort_unstable();
        starts.dedup();
        starts
    }

    /// 多行选区缩进：每行行首插入一级缩进，文字保持；一个事务、一个撤销单元。
    fn indent_selected_lines(
        &mut self,
        doc: &mut Document,
        style: crate::indent::IndentStyle,
    ) -> Option<EditOutcome> {
        let starts = self.selected_line_starts(doc);
        if starts.is_empty() {
            return None;
        }
        let bytes = style.unit();
        let carets = self.all_carets();
        doc.break_undo_batch();
        for start in starts.iter().rev() {
            if let Err(err) = doc.replace(*start, *start, &bytes) {
                return Some(reject(&err));
            }
        }
        doc.end_edit();
        let shift = |p: u64| {
            let n = starts.iter().filter(|&&s| s <= p).count() as u64;
            p + n * bytes.len() as u64
        };
        let mut new_carets = Vec::with_capacity(carets.len());
        for c in &carets {
            new_carets.push(Caret {
                anchor: shift(c.anchor),
                head: shift(c.head),
                goal: c.goal,
            });
        }
        self.caret = new_carets[0];
        self.extras = new_carets[1..].to_vec();
        self.normalize_cursors();
        Some(EditOutcome::Replaced {
            start: starts[0],
            inserted: bytes.len() as u64 * starts.len() as u64,
            deleted: 0,
        })
    }

    /// 减少当前行行首的一级缩进（`Shift+Tab`，FR-2.6）。
    ///
    /// # 取舍（与 `crate::indent::body_shift_tab` 的文档一致）
    ///
    /// 只作用于**光标所在行**，不支持跨多行块的缩进/反缩进；只剪行首那一段连续
    /// 空白，最多一级；行首没有空白时返回 `Unchanged`（不是 `Rejected`）。
    ///
    /// # 为什么自己调 `doc.replace` 而不是 `Editor::backspace` 循环 N 次
    ///
    /// N 次退格 = N 个事务 = N 个撤销单元，用户按一次 `Shift+Tab` 之后要按 4 次
    /// `Ctrl+Z` 才回到原样。「一次用户动作 = 一个撤销单元」这条纪律只能由一个
    /// **事务**保证，所以这里是一次 `replace(start, end, &[])` + 一次 `end_edit`。
    pub fn outdent(
        &mut self,
        doc: &mut Document,
        style: crate::indent::IndentStyle,
    ) -> EditOutcome {
        if self.readonly {
            return EditOutcome::Rejected {
                reason: "只读文档：不能减少缩进（用 --edit 或 文件 > 允许编辑 解锁）",
            };
        }
        // **A07**：多行选区逐行反缩进；单行/无选区仍走下面的原路径。
        if self.all_carets().iter().any(|c| c.selection().is_some()) {
            if let Some(outcome) = self.outdent_selected_lines(doc, style) {
                return outcome;
            }
        }
        self.normalize_cursors();
        let carets = self.all_carets();
        let mut src = DocSource::new(doc);
        // 每一行最多一个缩进编辑；同一行上的多个光标共用它。
        let mut edits: Vec<(u64, u64, Vec<u8>)> = Vec::new();
        // 每个光标自己那一行的 `(行首, 剪掉多少)`。
        let mut own: Vec<Option<(u64, u64)>> = Vec::with_capacity(carets.len());
        for c in &carets {
            let Some(line) = src.line_of(c.head) else {
                own.push(None);
                continue;
            };
            let Some(line_start) = src.line_start(line) else {
                own.push(None);
                continue;
            };
            let row = src.row_at(line);
            let Some(plan) =
                crate::indent::body_shift_tab(*c, line_start, &row.text, style)
            else {
                own.push(None);
                continue;
            };
            let cut = plan.end - plan.start;
            own.push(Some((line_start, cut)));
            if !edits.iter().any(|(s, _, _)| *s == plan.start) {
                edits.push((plan.start, plan.end, plan.bytes.clone()));
            }
        }
        let doc = src.document_mut();
        if edits.is_empty() {
            return EditOutcome::Unchanged;
        }
        // 必须按位置**从后往前**应用：主光标不一定在第一个，`all_carets` 的顺序
        // 不是位置顺序（主光标 + 按位置排序的 extras）。
        edits.sort_by_key(|(s, _, _)| *s);
        doc.break_undo_batch();
        let mut inserted = 0u64;
        let mut deleted = 0u64;
        for (s, e, bytes) in edits.iter().rev() {
            if let Err(err) = doc.replace(*s, *e, bytes) {
                return reject(&err);
            }
            inserted += bytes.len() as u64;
            deleted += e - s;
        }
        doc.end_edit();
        // 新光标：先按自己那一行左移一级（在缩进里则夹到新行首），再减去**更早
        // 那些行**的缩进量。多光标反缩进与单光标一样收拢选区。
        let earlier_cuts = |p: u64, own_start: Option<u64>| -> u64 {
            edits
                .iter()
                .filter(|(s, e, _)| Some(*s) != own_start && *e <= p)
                .map(|(s, e, _)| e - s)
                .sum()
        };
        let mut new_carets = Vec::with_capacity(carets.len());
        for (c, o) in carets.iter().zip(own.iter()) {
            let mut np = c.head;
            let mut own_start = None;
            if let Some((s, cut)) = o {
                own_start = Some(*s);
                np = if c.head >= s + cut {
                    c.head - cut
                } else {
                    *s
                };
            }
            np = np.saturating_sub(earlier_cuts(c.head, own_start));
            new_carets.push(Caret::at(np));
        }
        let primary = new_carets[0];
        self.caret = primary;
        self.extras = new_carets[1..].to_vec();
        self.normalize_cursors();
        EditOutcome::Replaced {
            start: primary.head,
            inserted,
            deleted,
        }
    }

    /// 多行选区反缩进：每行行首剪掉一级（没有缩进的行跳过）。
    fn outdent_selected_lines(
        &mut self,
        doc: &mut Document,
        style: crate::indent::IndentStyle,
    ) -> Option<EditOutcome> {
        let starts = self.selected_line_starts(doc);
        if starts.is_empty() {
            return None;
        }
        let carets = self.all_carets();
        let mut src = DocSource::new(doc);
        let mut edits: Vec<(u64, u64)> = Vec::new();
        for start in &starts {
            let Some(line) = src.line_of(*start) else {
                continue;
            };
            let row = src.row_at(line);
            if let Some(plan) =
                crate::indent::body_shift_tab(Caret::at(*start), *start, &row.text, style)
            {
                edits.push((plan.start, plan.end));
            }
        }
        if edits.is_empty() {
            return Some(EditOutcome::Unchanged);
        }
        edits.sort_unstable();
        edits.dedup();
        let doc = src.document_mut();
        doc.break_undo_batch();
        let mut deleted = 0u64;
        for (start, end) in edits.iter().rev() {
            if let Err(err) = doc.replace(*start, *end, &[]) {
                return Some(reject(&err));
            }
            deleted += end - start;
        }
        doc.end_edit();
        let shift_back = |p: u64| {
            let mut q = p;
            for (start, end) in &edits {
                if p >= *end {
                    q = q.saturating_sub(end - start);
                } else if p > *start {
                    q = *start;
                }
            }
            q
        };
        let mut new_carets = Vec::with_capacity(carets.len());
        for c in &carets {
            new_carets.push(Caret {
                anchor: shift_back(c.anchor),
                head: shift_back(c.head),
                goal: c.goal,
            });
        }
        self.caret = new_carets[0];
        self.extras = new_carets[1..].to_vec();
        self.normalize_cursors();
        Some(EditOutcome::Replaced {
            start: edits[0].0,
            inserted: 0,
            deleted,
        })
    }

    /// **D11**：`Alt+↑/↓` 把当前行与相邻行交换（整行含 EOL）。
    ///
    /// 只处理单光标。最后一行可能没有 EOL：交换时按「哪一行在文件尾」决定
    /// 结果末尾是否带行尾，不能把 EOF 变成多一个空行。
    ///
    /// **切片 D2** 起它只是 [`Editor::line_op`] 的薄包装：交换行的实现（跨行选区、
    /// 混合 EOL、撤销单元）与其它七种行操作**同一份代码**，不再有第二份「交换两行」
    /// 的算术。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn move_line(&mut self, doc: &mut Document, up: bool) -> EditOutcome {
        self.line_op(
            doc,
            if up {
                crate::lineops::LineOp::MoveUp
            } else {
                crate::lineops::LineOp::MoveDown
            },
            None,
        )
    }

    /// **切片 D2**：一次行操作 —— 复制 / 删除 / 上下移动 / 排序 / 去重 / trim /
    /// 大小写 / 注释切换。
    ///
    /// # 一条写路径，一个撤销单元
    ///
    /// 全部八种操作都由 [`crate::lineops::plan`] 算成**一个** `(start, end, bytes)`，
    /// 这里只做三件事：读几何（一块 + 两个邻居）、一次 `doc.replace`、一次
    /// `end_edit`。所以「每个命令一个撤销单元」不是靠调用方记性，而是靠形状：
    /// 本函数里 `replace` 只出现一次。
    ///
    /// # 几何怎么取（读量）
    ///
    /// 读的是**光标覆盖的行块** + 至多两行邻居：块的上界是
    /// [`MAX_LINEOP_BYTES`]。超过就拒绝（而不是把 1 GiB 读进内存再排序）——
    /// 上界写着、撞界有可见原因，才叫「有界」。
    ///
    /// # 光标
    ///
    /// 每个光标按 [`crate::lineops::Plan::carets`] 平移；选区在行操作之后**收拢成
    /// 光标**（块内容变了，保留原来的选区长度没有意义）。这一点写在 FEATURES
    /// 「不能干什么」里。
    pub fn line_op(
        &mut self,
        doc: &mut Document,
        op: crate::lineops::LineOp,
        comment: Option<&str>,
    ) -> EditOutcome {
        if self.readonly {
            return EditOutcome::Rejected {
                reason: "只读文档：不能改行（用 --edit 或 文件 > 允许编辑 解锁）",
            };
        }
        if op == crate::lineops::LineOp::ToggleComment && comment.is_none() {
            return EditOutcome::Rejected {
                reason: "这个语言没有行注释前缀",
            };
        }
        self.normalize_cursors();
        let carets = self.all_carets();
        let mut src = DocSource::new(doc);
        let len = src.len();
        // ① 每个光标覆盖哪些行（选区跨行时含每一行；`head` 落在下一行行首时
        //    **不含**那一行 —— 与 `selected_line_starts` 的既有口径一致）。
        let mut first_line = u64::MAX;
        let mut last_line = 0u64;
        for c in &carets {
            let (a, b) = match c.selection() {
                Some((a, b)) => (a, b),
                None => (c.head, c.head),
            };
            let last_probe = if b > a { b - 1 } else { a };
            let (Some(l0), Some(l1)) = (src.line_of(a), src.line_of(last_probe)) else {
                return EditOutcome::Unchanged;
            };
            first_line = first_line.min(l0);
            last_line = last_line.max(l1);
        }
        if first_line == u64::MAX {
            return EditOutcome::Unchanged;
        }
        let Some(start) = src.line_start(first_line) else {
            return EditOutcome::Unchanged;
        };
        let end = src.line_start(last_line + 1).unwrap_or(len);
        if end <= start {
            return EditOutcome::Unchanged;
        }
        if end - start > MAX_LINEOP_BYTES {
            return EditOutcome::Rejected {
                reason: "选中的行超过 8 MiB，行操作有上界（先用搜索缩小范围）",
            };
        }
        let bytes = read_span(&mut src, start, end);
        // ② 两个邻居各读一行（同样有上界）。
        let read_line = |src: &mut DocSource<'_>, line: u64| -> Option<crate::lineops::Neighbour> {
            let s = src.line_start(line)?;
            // 最后一行没有「下一行的行首」—— 它的行尾就是文件长度（与 `line_op`
            // 主块同一条口径）。漏了这条会让「把倒数第二行往下移」静默无效。
            let e = src.line_start(line + 1).unwrap_or(len).min(len);
            if e <= s || e - s > MAX_LINEOP_BYTES {
                return None;
            }
            Some(crate::lineops::Neighbour {
                start: s,
                bytes: read_span(src, s, e),
            })
        };
        let prev = if first_line > 0 {
            read_line(&mut src, first_line - 1)
        } else {
            None
        };
        let next = if src.line_start(last_line + 1).is_some() {
            read_line(&mut src, last_line + 1)
        } else {
            None
        };
        let geometry = crate::lineops::Geometry {
            start,
            end,
            bytes,
            eol: self.eol.to_vec(),
            prev,
            next,
            carets: carets.iter().map(|c| c.head).collect(),
        };
        let doc = src.document_mut();
        let plan = match crate::lineops::plan(op, &geometry, comment) {
            crate::lineops::Outcome::Unchanged => return EditOutcome::Unchanged,
            crate::lineops::Outcome::Refused(reason) => return EditOutcome::Rejected { reason },
            crate::lineops::Outcome::Plan(plan) => plan,
        };
        doc.break_undo_batch();
        if let Err(err) = doc.replace(plan.start, plan.end, &plan.bytes) {
            return reject(&err);
        }
        doc.end_edit();
        let len_now = doc.len();
        let new_carets: Vec<Caret> = plan
            .carets
            .iter()
            .map(|p| Caret::at((*p).min(len_now)))
            .collect();
        self.caret = new_carets.first().copied().unwrap_or(Caret::at(plan.start));
        self.extras = new_carets.iter().skip(1).copied().collect();
        self.normalize_cursors();
        EditOutcome::Replaced {
            start: plan.start,
            inserted: plan.bytes.len() as u64,
            deleted: plan.end - plan.start,
        }
    }

    /// **切片 D3**：`Enter` —— 换行 + 自动缩进（每个光标按自己那一行算）。
    ///
    /// # 与 `insert(doc, eol)` 的唯一差别
    ///
    /// 插入的字节由 [`crate::autoindent::plan`] 给出（`EOL` + 缩进，括号后再加一级，
    /// 括号对之间还会多插一段让闭括号落回基缩进）。插入本身仍然是一个事务：
    /// `break_undo_batch` → 从后往前逐光标 `replace` → 一次 `end_edit`。
    /// 所以**一次 `Enter` = 一个撤销单元**，多光标下也是。
    ///
    /// # 它不碰的四件事（验收原文）
    ///
    /// | 东西 | 为什么不会被碰 |
    /// |---|---|
    /// | IME | 上屏走 `insert_committed_text` → `Editor::insert`，不经过这里 |
    /// | 粘贴 | `Ctrl+V` 是 `EditKey::Paste` → `insert`，不经过这里 |
    /// | 软换行 / 折叠 | 它们改的是「可见行映射」，本函数只产出字节 |
    /// | 多光标语义 | 每个光标各算各的缩进，但写进同一个事务 |
    pub fn newline(&mut self, doc: &mut Document, style: crate::indent::IndentStyle) -> EditOutcome {
        if self.readonly {
            return EditOutcome::Rejected {
                reason: "只读文档：不能换行（用 --edit 或 文件 > 允许编辑 解锁）",
            };
        }
        self.normalize_cursors();
        let carets = self.all_carets();
        let eol = self.eol;
        // 文件以 EOL 结尾且光标停在文件尾时，光标落在**虚拟空行**上：
        // `line_of(len)` 会报出这一行，但 `offset_of_line` 按读文件口径只承认
        // 真实存在的行，返回 `None`。把虚拟行号交给 DocSource，下面的行首与
        // 行文本查询才会把这里当成「文件长度处的一条空行」，而不是跳过本次
        // 编辑（否则首次换行产生文件尾 EOL 之后，再按 Enter 就完全没反应）。
        let doc_len = doc.len();
        let has_caret_at_eof = carets.iter().any(|c| {
            c.selection().map(|(a, _)| a).unwrap_or(c.head) == doc_len
        });
        let tail_line = if has_caret_at_eof && document_ends_with_eol(doc) {
            doc.line_of_offset(doc_len)
        } else {
            None
        };
        let mut src = DocSource::with_tail(doc, tail_line);
        // ① 每个光标算一份编辑（**在原始文档上**算：从后往前改不会影响更早
        //    那些光标所在行的行首空白）。
        //
        // **选区先删再插**（与 `insert` 同一条语义：选中一段再按 `Enter` = 换行
        // 覆盖它，而不是在选区末尾补一个换行）。删除与插入在**同一个**事务里，
        // 所以「一次 `Enter` = 一个撤销单元」不受影响。
        //
        // 插入点取**选区起点**：删掉选区之后那里就是光标该在的位置，缩进也按
        // 那一行的行首空白算（跨行选区时按起点所在行 —— 那一行是用户开始选的地方）。
        let mut edits: Vec<(u64, u64, Vec<u8>, u64)> = Vec::with_capacity(carets.len());
        for c in &carets {
            let (at, selection_end) = match c.selection() {
                Some((a, b)) => (a, b),
                None => (c.head, c.head),
            };
            let Some(line) = src.line_of(at) else {
                continue;
            };
            let Some(line_start) = src.line_start(line) else {
                continue;
            };
            let row = src.row_at(line);
            let rel = (at.saturating_sub(line_start) as usize).min(row.text.len());
            let indent_len = row
                .text
                .iter()
                .take_while(|&&b| b == b' ' || b == b'\t')
                .count();
            // 行首到插入点那一段（`rel` 已夹到行内）。
            let before = &row.text[..rel];
            // 「光标之后第一个非空白字节」——有选区时看的是**选区之后**（选区会被删掉）。
            let next_non_space = if selection_end > at {
                let after = (selection_end.saturating_sub(line_start) as usize).min(row.text.len());
                if src.line_of(selection_end) == Some(line) && after >= rel {
                    row.text[after..]
                        .iter()
                        .copied()
                        .find(|b| *b != b' ' && *b != b'\t')
                } else {
                    // 选区跨行：删除后会与下一行拼在一起，「闭括号回退」不再适用。
                    None
                }
            } else {
                row.text[rel..]
                    .iter()
                    .copied()
                    .find(|b| *b != b' ' && *b != b'\t')
            };
            let plan = crate::autoindent::plan_with(
                crate::autoindent::enabled(),
                &crate::autoindent::Context {
                    line_indent: &row.text[..indent_len],
                    before_caret: before,
                    next_non_space,
                    style,
                    eol,
                },
            );
            edits.push((at, selection_end, plan.bytes, plan.caret));
        }
        if edits.is_empty() {
            return EditOutcome::Unchanged;
        }
        let doc = src.document_mut();
        // ② 一个事务：从后往前改（高位编辑不影响低位光标），一次 `end_edit`。
        edits.sort_by_key(|(at, _, _, _)| *at);
        doc.break_undo_batch();
        for (at, end, bytes, _) in edits.iter().rev() {
            if let Err(err) = doc.replace(*at, *end, bytes) {
                return reject(&err);
            }
        }
        doc.end_edit();
        let len_now = doc.len();
        // ③ 每个光标的新位置 = 自己的插入点 + 自己的光标落点 + 所有**更低**编辑的
        //    净位移（与 `Editor::insert` 的多光标公式同一条）。
        let mut positions = Vec::with_capacity(edits.len());
        let mut shift = 0i64;
        for (at, end, bytes, caret) in &edits {
            positions.push((*at as i64 + shift + *caret as i64).max(0) as u64);
            shift += bytes.len() as i64 - (*end as i64 - *at as i64);
        }
        let mut primary_index = 0usize;
        // 主光标在 `carets[0]`；`edits` 是按位置排序的，所以要把下标找回来。
        if let Some(p) = edits
            .iter()
            .position(|(at, _, _, _)| *at == carets[0].selection().map(|(a, _)| a).unwrap_or(carets[0].head))
        {
            primary_index = p;
        }
        let primary = Caret::at(positions[primary_index].min(len_now));
        let extras = positions
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != primary_index)
            .map(|(_, p)| Caret::at((*p).min(len_now)))
            .collect();
        self.caret = primary;
        self.extras = extras;
        self.normalize_cursors();
        let first = edits.first().map(|(at, _, _, _)| *at).unwrap_or(0);
        let inserted: u64 = edits.iter().map(|(_, _, b, _)| b.len() as u64).sum();
        let deleted: u64 = edits.iter().map(|(at, end, _, _)| end - at).sum();
        EditOutcome::Replaced {
            start: first,
            inserted,
            deleted,
        }
    }

    /// 光标所在行（`None` = 查不出，调用方按「不用滚」处理）。
    pub fn caret_line(&mut self, doc: &mut Document) -> Option<u64> {
        let mut src = DocSource::new(doc);
        src.line_of(self.caret.head)
    }

    /// 全选（并清掉额外光标：`Ctrl+A` 的语义是「整个文档一处选区」）。
    pub fn select_all(&mut self, doc: &mut Document) -> Moved {
        let before = self.caret;
        let had_extras = !self.extras.is_empty();
        let len = doc.len();
        self.extras.clear();
        self.caret = Caret {
            anchor: 0,
            head: len,
            goal: None,
        };
        doc.break_undo_batch();
        Moved {
            moved: self.caret != before || had_extras,
            needs_scroll: false,
        }
    }

    /// 在光标处插入一段字节（`WM_CHAR` 的字符、或 `Enter` 的换行）。
    ///
    /// 有选区时**先替换选区**（这是所有编辑器的行为：选中一段再打字 = 覆盖）。
    /// 多光标时按**从后往前**逐处替换，全部记进**一个**事务 —— 一次按键是一整个
    /// 撤销单元，而不是 N 个。
    pub fn insert(&mut self, doc: &mut Document, bytes: &[u8]) -> EditOutcome {
        if bytes.is_empty() {
            return EditOutcome::Unchanged;
        }
        if self.readonly {
            return EditOutcome::Rejected {
                reason: "只读文档：不能编辑（用 --edit 或 文件 > 允许编辑 解锁）",
            };
        }
        self.normalize_cursors();
        let carets = self.all_carets();
        let n = carets.len();
        let mut edits: Vec<(usize, u64, u64)> = carets
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let (s, e) = c.selection().unwrap_or((c.head, c.head));
                (i, s, e)
            })
            .collect();
        // `replace` 语义：先删选区再插新字节（无选区时等价于 insert）。
        // 撤销批次：**纯插入**用 `Typing`，**覆盖选区**用 `None`（那是一次
        // 「删除 + 插入」，不该与前后输入合并成一个单元）。
        let any_selection = edits.iter().any(|(_, s, e)| s < e);
        if any_selection {
            doc.break_undo_batch();
        } else {
            doc.coalesce_next(CoalesceScope::Typing);
        }
        // 从后往前：高位编辑不会移动低位编辑的起点。
        edits.sort_by(|a, b| b.1.cmp(&a.1));
        let mut inserted = 0u64;
        let mut deleted = 0u64;
        for (_, s, e) in &edits {
            if let Err(err) = doc.replace(*s, *e, bytes) {
                return reject(&err);
            }
            inserted += bytes.len() as u64;
            deleted += e - s;
        }
        doc.end_edit();
        // 每处的新光标 = 自己那个起点 + 本次插入长度 + **所有更低起点**编辑的净位移。
        //
        // 低位插入会把高位光标整体右移，低位「替换选区」则可能左移；只加自己的
        // 插入长度会让除最低那个之外的光标全部落在插入字符**之前**，下一次输入
        // 就把字序写反（`multi_cursor_second_keystroke_keeps_order` 抓的就是它）。
        let mut positions = vec![0u64; n];
        let mut ascending = edits.clone();
        ascending.sort_by_key(|(_, s, _)| *s);
        let mut shift = 0i64;
        for (i, s, e) in &ascending {
            let at = *s as i64 + bytes.len() as i64 + shift;
            positions[*i] = at.max(0) as u64;
            shift += bytes.len() as i64 - (*e as i64 - *s as i64);
        }
        self.caret = Caret::at(positions[0]);
        self.extras = positions[1..].iter().map(|p| Caret::at(*p)).collect();
        self.normalize_cursors();
        let start = edits
            .iter()
            .find(|(i, _, _)| *i == 0)
            .map(|(_, s, _)| *s)
            .unwrap_or(0);
        EditOutcome::Replaced {
            start,
            inserted,
            deleted,
        }
    }

    /// 退格：有选区删选区，否则删光标左边一个字符（跨行时连行尾一起删）。
    pub fn backspace(&mut self, doc: &mut Document) -> EditOutcome {
        self.delete_carets(doc, false, false, false)
    }

    /// `Delete`：有选区删选区，否则删光标右边一个字符（跨行时连行尾一起删）。
    pub fn delete_forward(&mut self, doc: &mut Document) -> EditOutcome {
        self.delete_carets(doc, true, false, false)
    }

    /// **D07**：`Ctrl+Backspace` —— 删左边一个词。
    pub fn delete_word_left(&mut self, doc: &mut Document) -> EditOutcome {
        self.delete_carets(doc, false, false, true)
    }

    /// **D07**：`Ctrl+Delete` —— 删右边一个词。
    pub fn delete_word_right(&mut self, doc: &mut Document) -> EditOutcome {
        self.delete_carets(doc, true, false, true)
    }

    /// **C01**：只删有选区的那几处。没有选区的光标**不删字符**。
    ///
    /// 剪切（`Ctrl+X`）是「复制选区 + 删除选区」；若它退化成 `backspace`，
    /// 多光标里那个零宽光标会额外吃掉左边一个字符。
    pub fn delete_selection(&mut self, doc: &mut Document) -> EditOutcome {
        self.delete_carets(doc, false, true, false)
    }

    /// 多光标删除的**唯一实现**（`backspace` / `Delete` / 剪切共用）。
    ///
    /// 先按**原始文档**给每个光标算一个删除区间，再把重叠区间合并，最后从后往前
    /// 删除。合并是必须的：两个光标如果选中了重叠的两段，逐条删会把中间的字节
    /// 删两遍（第二遍删到的是别人的内容）。
    fn delete_carets(
        &mut self,
        doc: &mut Document,
        forward: bool,
        selection_only: bool,
        word: bool,
    ) -> EditOutcome {
        if self.readonly {
            return EditOutcome::Rejected {
                reason: "只读文档：不能删除（用 --edit 或 文件 > 允许编辑 解锁）",
            };
        }
        self.normalize_cursors();
        let carets = self.all_carets();
        let mut src = DocSource::new(doc);
        let len = src.len();
        let mut ranges: Vec<Option<(u64, u64)>> = Vec::with_capacity(carets.len());
        for c in &carets {
            let r = match c.selection() {
                Some((a, b)) => Some((a, b)),
                None if selection_only => None,
                None => {
                    let probe = Caret {
                        anchor: c.head,
                        head: c.head,
                        goal: None,
                    };
                    if forward {
                        let motion = if word {
                            Motion::WordRight
                        } else {
                            Motion::CharRight
                        };
                        let next = crate::caret::move_caret(
                            &mut src,
                            probe,
                            motion,
                            Select::Extend,
                            &crate::caret::Page::Contiguous,
                        )
                        .end();
                        Some((c.head, next))
                    } else {
                        let motion = if word {
                            Motion::WordLeft
                        } else {
                            Motion::CharLeft
                        };
                        let prev = crate::caret::move_caret(
                            &mut src,
                            probe,
                            motion,
                            Select::Extend,
                            &crate::caret::Page::Contiguous,
                        )
                        .start();
                        Some((prev, c.head))
                    }
                }
            };
            let ranged = r.map(|(a, b)| {
                let (s, e) = (a.min(len), b.min(len));
                (s < e).then_some((s, e))
            });
            ranges.push(ranged.unwrap_or(None));
        }
        let doc = src.document_mut();
        let mut sorted: Vec<(u64, u64)> = ranges.iter().flatten().copied().collect();
        sorted.sort_unstable();
        let mut merged: Vec<(u64, u64)> = Vec::new();
        for (s, e) in sorted {
            if let Some(last) = merged.last_mut() {
                if s < last.1 {
                    last.1 = last.1.max(e);
                    continue;
                }
            }
            merged.push((s, e));
        }
        if merged.is_empty() {
            // 文档首按退格 / 文档末按 `Delete`：什么都不做（**不是** Rejected）。
            self.caret.clamp(len);
            for c in &mut self.extras {
                c.clamp(len);
            }
            self.normalize_cursors();
            return EditOutcome::Unchanged;
        }
        doc.coalesce_next(CoalesceScope::Deleting);
        let mut deleted = 0u64;
        for (s, e) in merged.iter().rev() {
            if let Err(err) = doc.delete(*s, *e) {
                return reject(&err);
            }
            deleted += e - s;
        }
        doc.end_edit();
        // 每个原光标的新位置：有删除区间的落到合并后那一段的起点；没有的留在原地。
        // **还要减去它前面所有删除的长度** —— 高位删除不会影响低位起点，但低位
        // 删除会让高位光标整体左移（与插入相反）。
        let shift_before = |at: u64| -> u64 {
            merged
                .iter()
                .filter(|(s, _)| *s < at)
                .map(|(s, e)| e - s)
                .sum()
        };
        let mut positions = Vec::with_capacity(carets.len());
        for (i, r) in ranges.iter().enumerate() {
            let at = match r {
                Some((s, _)) => merged
                    .iter()
                    .find(|(a, b)| a <= s && s < b)
                    .map(|(a, _)| *a)
                    .unwrap_or(*s),
                None => carets[i].head.min(len),
            };
            positions.push(at.saturating_sub(shift_before(at)));
        }
        self.caret = Caret::at(positions[0]);
        self.extras = positions[1..].iter().map(|p| Caret::at(*p)).collect();
        self.normalize_cursors();
        EditOutcome::Replaced {
            start: positions[0],
            inserted: 0,
            deleted,
        }
    }

    /// 多光标「选中所有匹配」用的模式：有选区用选区，没有选区用光标下的词。
    ///
    /// 返回 `(Pattern, from_word)`。选区超过 [`MAX_OCCURRENCE_BYTES`] 时返回 `None`
    /// —— 把一个整段 1 GiB 的选区当搜索模式不是这个功能要解决的问题。
    fn occurrence_pattern(&mut self, doc: &mut Document) -> Option<(Pattern, bool)> {
        let (start, end, from_word) = match self.caret.selection() {
            Some((a, b)) => (a, b, false),
            None => {
                let mut src = DocSource::new(doc);
                let (a, b) = crate::caret::word_span_at(&mut src, self.caret.head)?;
                (a, b, true)
            }
        };
        if end <= start || end - start > MAX_OCCURRENCE_BYTES as u64 {
            return None;
        }
        let mut src = DocSource::new(doc);
        let bytes = read_span(&mut src, start, end);
        let options = SearchOptions {
            case_sensitive: true,
            // **C09**：Ctrl+D 的第二次起仍按整词匹配。只按选区字面量匹配时，
            // `foo` 会命中 `foobar` 的前三个字节，加出一个错位的多光标。
            whole_word: true,
            regex: false,
        };
        Pattern::new(&bytes, options).ok().map(|p| (p, from_word))
    }

    /// `Ctrl+Shift+L`：把当前选区（或光标下的词）的所有出现都变成光标。
    ///
    /// 返回光标总数（1 = 只有主光标；0 = 没找到可用的词 / 选区太大）。
    pub fn select_all_occurrences(&mut self, doc: &mut Document) -> usize {
        let Some((pattern, _)) = self.occurrence_pattern(doc) else {
            return 0;
        };
        let hits = projectdocs_core::search_all(
            doc,
            &pattern,
            Arc::new(AtomicBool::new(false)),
        )
        .0;
        if hits.is_empty() {
            return 0;
        }
        let old_head = self.caret.head;
        let carets: Vec<Caret> = hits
            .into_iter()
            .take(MAX_CURSORS)
            .map(|h| Caret {
                anchor: h.offset,
                head: h.end(),
                goal: None,
            })
            .collect();
        let primary = carets
            .iter()
            .position(|c| c.start() <= old_head && old_head <= c.end())
            .unwrap_or(0);
        let primary_caret = carets[primary];
        let extras = carets
            .into_iter()
            .enumerate()
            .filter(|(i, _)| *i != primary)
            .map(|(_, c)| c)
            .collect();
        self.set_carets(primary_caret, extras);
        self.cursor_count()
    }

    /// `Ctrl+D`：把下一处出现加成光标；没有选区时先把光标下的词选中。
    ///
    /// 返回值 = 这次真的做了什么（选中词也算）。
    pub fn add_next_occurrence(&mut self, doc: &mut Document) -> bool {
        if self.caret.selection().is_none() {
            let mut src = DocSource::new(doc);
            let Some((a, b)) = crate::caret::word_span_at(&mut src, self.caret.head) else {
                return false;
            };
            drop(src);
            self.caret = Caret {
                anchor: a,
                head: b,
                goal: None,
            };
            self.normalize_cursors();
            return true;
        }
        let Some((pattern, _)) = self.occurrence_pattern(doc) else {
            return false;
        };
        let hits = projectdocs_core::search_all(
            doc,
            &pattern,
            Arc::new(AtomicBool::new(false)),
        )
        .0;
        let existing = self.all_carets();
        let primary_start = self.caret.start();
        let is_new = |h: &projectdocs_core::Hit| {
            !existing
                .iter()
                .any(|c| c.start() == h.offset && c.end() == h.end())
        };
        let next = hits
            .iter()
            .filter(|h| h.offset > primary_start && is_new(h))
            .min_by_key(|h| h.offset)
            .or_else(|| hits.iter().filter(|h| is_new(h)).min_by_key(|h| h.offset));
        let Some(hit) = next else {
            return false;
        };
        self.add_caret_as_primary(Caret {
            anchor: hit.offset,
            head: hit.end(),
            goal: None,
        });
        true
    }

    /// `Ctrl+Shift+D`：跳过一个匹配。
    ///
    /// - 已有多个光标时：把主光标之后（按位置）的**下一个**光标移出集合；
    /// - 只有一个光标时：把选区（或词）移到下一处出现（不增加光标数）。
    pub fn skip_next_occurrence(&mut self, doc: &mut Document) -> bool {
        if !self.extras.is_empty() {
            let primary_end = self.caret.end();
            let mut victim: Option<(usize, u64)> = None;
            for (i, c) in self.extras.iter().enumerate() {
                if c.start() >= primary_end
                    && victim.is_none_or(|(_, at)| c.start() < at)
                {
                    victim = Some((i, c.start()));
                }
            }
            if victim.is_none() {
                // 回绕：取位置最靠前的额外光标。
                victim = self
                    .extras
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, c)| c.start())
                    .map(|(i, c)| (i, c.start()));
            }
            if let Some((i, _)) = victim {
                self.extras.remove(i);
                self.normalize_cursors();
                return true;
            }
            return false;
        }
        let Some((pattern, _)) = self.occurrence_pattern(doc) else {
            return false;
        };
        // 「跳过当前这一处」：有选区用选区终点；没有选区要先算出光标下那个词的
        // 终点，否则光标停在词首时会把**当前**词选中（而不是下一处）。
        let from = match self.caret.selection() {
            Some((_, b)) => b,
            None => {
                let mut src = DocSource::new(doc);
                crate::caret::word_span_at(&mut src, self.caret.head)
                    .map(|(_, b)| b)
                    .unwrap_or(self.caret.head)
            }
        };
        let hits = projectdocs_core::search_all(
            doc,
            &pattern,
            Arc::new(AtomicBool::new(false)),
        )
        .0;
        let next = hits
            .iter()
            .filter(|h| h.offset >= from)
            .min_by_key(|h| h.offset)
            .or_else(|| hits.first());
        let Some(hit) = next else {
            return false;
        };
        self.caret = Caret {
            anchor: hit.offset,
            head: hit.end(),
            goal: None,
        };
        self.extras.clear();
        true
    }

    /// `Ctrl+Alt+↑/↓`：在主光标上方 / 下方加一个同列光标。
    pub fn add_cursor_vertical(
        &mut self,
        doc: &mut Document,
        down: bool,
        page: &crate::caret::Page,
    ) -> bool {
        let mut src = DocSource::new(doc);
        let Some(line_before) = src.line_of(self.caret.head) else {
            return false;
        };
        let probe = Caret::at(self.caret.head);
        let motion = if down { Motion::LineDown } else { Motion::LineUp };
        let mut moved =
            crate::caret::move_caret(&mut src, probe, motion, Select::Move, page);
        moved.clamp(src.len());
        // 第一行再向上 / 最后一行再向下时，`move_caret` 会退化成「到行首/行尾」——
        // 那不是「加一个光标」，是不该发生的动作。
        let line_after = src.line_of(moved.head);
        drop(src);
        if line_after == Some(line_before) {
            return false;
        }
        if moved == self.caret || self.all_carets().iter().any(|c| *c == moved) {
            return false;
        }
        self.add_caret_as_primary(moved);
        true
    }

    /// 列选择：在 `[a_line, b_line]` 的每一行、同一组屏幕列上各放一个光标。
    ///
    /// 列是**屏幕列**（与绘制同一套 `char_w` / tab 规则），不是字节。行号是缓冲行
    /// —— 软换行开着时「列」仍是缓冲行的列，不按视觉段拆（与 `caret` 的其余口径
    /// 一致；已知边界写在 FEATURES）。
    pub fn set_block_selection(
        &mut self,
        doc: &mut Document,
        a_line: u64,
        a_col: u32,
        b_line: u64,
        b_col: u32,
    ) -> bool {
        let (l0, l1) = (a_line.min(b_line), a_line.max(b_line));
        let (c0, c1) = (a_col.min(b_col), a_col.max(b_col));
        if l1.saturating_sub(l0) > MAX_BLOCK_LINES as u64 {
            return false;
        }
        let mut src = DocSource::new(doc);
        let mut carets = Vec::new();
        let mut primary = None;
        for line in l0..=l1 {
            let Some(line_start) = src.line_start(line) else {
                continue;
            };
            let row = src.row_at(line);
            let a = u64::from(row.boundary_at_column(c0));
            let b = u64::from(row.boundary_at_column(c1));
            let c = Caret {
                anchor: line_start + a,
                head: line_start + b,
                goal: None,
            };
            if line == a_line {
                primary = Some(c);
            }
            carets.push(c);
        }
        let Some(primary) = primary.or_else(|| carets.first().copied()) else {
            return false;
        };
        let extras = carets.into_iter().filter(|c| *c != primary).collect();
        self.set_carets(primary, extras);
        true
    }

    /// 所有光标的多选区内容（复制 / 剪切用）。
    ///
    /// 单个选区时与 [`Editor::selection_bytes`] 逐字节相同；多个选区之间用 `\n`
    /// 连接（与 VS Code 的「复制多光标」同一形状）。返回 `None` = 没有任何选区。
    pub fn selection_bytes_all(&mut self, doc: &mut Document) -> Option<Vec<u8>> {
        let mut ranges: Vec<(u64, u64)> = self
            .all_carets()
            .iter()
            .filter_map(|c| c.selection())
            .collect();
        if ranges.is_empty() {
            return None;
        }
        // 按文档位置排序：主光标可能在最后，复制出来的文本不应以它开头。
        ranges.sort_unstable();
        let mut src = DocSource::new(doc);
        let mut out = Vec::new();
        for (i, (s, e)) in ranges.iter().enumerate() {
            if i > 0 {
                out.push(b'\n');
            }
            out.extend_from_slice(&read_span(&mut src, *s, *e));
        }
        Some(out)
    }

    /// 撤销一个单元，光标落到被撤销区间的起点（P3 的 `undo` 返回值就是为这个准备的）。
    pub fn undo(&mut self, doc: &mut Document) -> EditOutcome {
        if self.readonly {
            return EditOutcome::Rejected {
                reason: "只读文档：不能撤销（用 --edit 或 文件 > 允许编辑 解锁）",
            };
        }
        match doc.undo() {
            Ok(Some((start, _len))) => {
                let len_now = doc.len();
                self.extras.clear();
                self.caret = Caret::at(start.min(len_now));
                EditOutcome::Replaced {
                    start,
                    inserted: 0,
                    // 撤销是「反向的那次改动」：长度变化可能为正（撤掉删除）。
                    // 这里报的是**被撤销区间原来的长度**，供诊断使用。
                    deleted: _len,
                }
            }
            Ok(None) => EditOutcome::Unchanged,
            Err(e) => reject(&e),
        }
    }

    /// 重做一个单元。
    pub fn redo(&mut self, doc: &mut Document) -> EditOutcome {
        if self.readonly {
            return EditOutcome::Rejected {
                reason: "只读文档：不能重做（用 --edit 或 文件 > 允许编辑 解锁）",
            };
        }
        match doc.redo() {
            Ok(Some((start, len))) => {
                let len_now = doc.len();
                self.extras.clear();
                self.caret = Caret::at((start + len).min(len_now));
                EditOutcome::Replaced {
                    start,
                    inserted: len,
                    deleted: 0,
                }
            }
            Ok(None) => EditOutcome::Unchanged,
            Err(e) => reject(&e),
        }
    }

    /// 选区内容（用于 `Ctrl+C` / `Ctrl+X`）。
    ///
    /// 按**窗口**逐块读（每块 ≤ [`crate::caret::ROW_READ`]），所以「复制 1 GiB 选区」
    /// 在**读**这一侧仍然是一窗一窗来的；返回 `Vec` 会用掉与选区等量的内存 ——
    /// 那是剪贴板本身的极限，不是本函数的缺陷。
    ///
    /// 返回 `None` = 没有选区。**多光标请用 [`Editor::selection_bytes_all`]**；
    /// 这个单数版本保留给「只要主选区」的调用点与既有测试。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn selection_bytes(&mut self, doc: &mut Document) -> Option<Vec<u8>> {
        let mut src = DocSource::new(doc);
        let (start, end) = self.caret.selection()?;
        Some(read_span(&mut src, start, end))
    }
}

/// 把核心层的错误翻译成 `Rejected`（只读 / 不支持的编辑）。
fn reject(e: &projectdocs_core::CoreError) -> EditOutcome {
    use projectdocs_core::CoreError;
    match e {
        CoreError::Unsupported { .. } => EditOutcome::Rejected {
            reason: "只读文档，不能编辑",
        },
        _ => EditOutcome::Rejected {
            reason: "编辑失败（底层读写错误，撤销栈未变）",
        },
    }
}

/// 按块读一段区间（每块一窗，所以「复制 1 GiB 选区」会真的分配 1 GiB ——
/// 那是剪贴板本身的极限，不是本函数的缺陷；但**读**是按窗口来的，不会一次
/// 请求整段）。
pub fn read_span(src: &mut dyn TextSource, start: u64, end: u64) -> Vec<u8> {
    let total = end.saturating_sub(start);
    let mut out = Vec::with_capacity(total.min(1 << 20) as usize);
    let mut at = start;
    while at < end {
        let want = (end - at).min(u64::from(crate::caret::ROW_READ)) as u32;
        let chunk = src.read(at, want);
        if chunk.is_empty() {
            break;
        }
        at += chunk.len() as u64;
        out.extend_from_slice(&chunk);
    }
    out
}

/// `Document` → [`TextSource`] 的适配器。
///
/// # 这里是「定位光标绝不读全文」的**唯一执行点**
///
/// [`DocSource::read`] 把调用方要的长度**硬钳到 [`ROW_READ`]**：不管上面有多少层
/// 传下来一个 `u64::MAX`，`Document::read_range` 最多只会被请求一窗。
/// 上界写在最靠近文件的那一层，是「成本与文件大小无关」这条性质唯一可靠的守卫
/// （P4a 的教训：写在调用方会被下一处调用点绕过）。
pub struct DocSource<'a> {
    doc: &'a mut Document,
    /// 累计读了多少字节（`benches/keystroke` 的 `bytes_read_per_key` 取自这里）。
    pub bytes_read: u64,
    /// 文件尾虚拟空行的行号（`None` = 这次调用不认为有虚拟行）。
    ///
    /// 由编辑/光标路径按**光标当前行**设置（不扫全文）；滚动、合成行表、搜索等
    /// 读文件口径的路径保持 `None`，行为不变。
    tail_line: Option<u64>,
}

impl<'a> DocSource<'a> {
    /// 借用一份文档。
    pub fn new(doc: &'a mut Document) -> Self {
        Self {
            doc,
            bytes_read: 0,
            tail_line: None,
        }
    }

    /// 借用文档，并告诉它「文件尾的虚拟空行是第 `line` 行」。
    pub fn with_tail(doc: &'a mut Document, line: Option<u64>) -> Self {
        Self {
            doc,
            bytes_read: 0,
            tail_line: line,
        }
    }

    /// 底层文档的**可变**引用 —— 给 `Editor::insert(doc, bytes)` 这类
    /// 「同时需要数据源（只读）与文档（写）」的调用点用。
    ///
    /// # 为什么需要它
    ///
    /// `DocSource` **持有** `&mut Document`，所以调用点必须先把可变借用取回来
    /// 才能调 `Editor` 的编辑方法 —— 那是安全的（`DocSource` 与 `Document` 是
    /// 同一块内存，只是借用检查器看不到），也是本项目里唯一允许这样做的位置。
    ///
    /// # 为什么没有配套的只读 `document()`
    ///
    /// 起先有一对 `document()` / `document_mut()`。但只读那个没有任何调用点
    /// （借用检查器报 `never used`），而留着一个没人用的 `&self` 版本只会让人
    /// 以为「可以只读地借出去、然后继续用 `self`」—— 那恰恰是借用规则不允许的。
    pub fn document_mut(&mut self) -> &mut Document {
        self.doc
    }
}

/// 文档最后一个字节是不是行尾（`\n` / `\r`，CRLF 看 `\n`）。
///
/// 只读**一个字节**，与文件大小无关。UTF-16 等编码的尾部不是 ASCII 行尾，
/// 返回 `false`（不猜编码；那些文档的编辑面不补文件尾虚拟行）。
pub(crate) fn document_ends_with_eol(doc: &mut Document) -> bool {
    if doc.len() == 0 {
        return false;
    }
    doc.read_range(doc.len() - 1, 1)
        .map(|b| b.first().is_some_and(|&c| c == b'\n' || c == b'\r'))
        .unwrap_or(false)
}

impl TextSource for DocSource<'_> {
    fn len(&self) -> u64 {
        self.doc.len()
    }

    fn line_of(&mut self, offset: u64) -> Option<u64> {
        if offset == self.doc.len() {
            if let Some(line) = self.tail_line {
                return Some(line);
            }
        }
        self.doc.line_of_offset(offset)
    }

    fn line_start(&mut self, line: u64) -> Option<u64> {
        // **空文档修复**：`Document` 的行口径是「空文档 0 行」（与索引、`--json`
        // 一致），但**编辑面**上它有一条可落脚的空行 —— 否则 `caret_rect_in`
        // 会在 `row.start?` 处直接返回 `None`，光标就永远画不出来。
        //
        // 只回答第 0 行，且只在真的 0 字节时；其它情况走真实行首。
        if line == 0 && self.doc.len() == 0 {
            return Some(0);
        }
        // 文件尾的虚拟空行：行号由调用方从光标当前行给出（`with_tail`），
        // 先于 `offset_of_line` 判断 —— 后者在文件尾会走 `ensure_all_lines`，
        // 白白扫一遍；这里只读最后一个字节确认它确实以行尾结束。
        if self.tail_line == Some(line) && line > 0 && document_ends_with_eol(self.doc) {
            return Some(self.doc.len());
        }
        if let Some(start) = self.doc.offset_of_line(line) {
            return Some(start);
        }
        None
    }

    fn read(&mut self, offset: u64, want: u32) -> Vec<u8> {
        // **唯一的上界**：一窗。见 `DocSource` 的文档。
        let want = want.min(crate::caret::ROW_READ);
        if want == 0 {
            return Vec::new();
        }
        match self.doc.read_range(offset, want) {
            Ok(bytes) => {
                self.bytes_read += bytes.len() as u64;
                bytes
            }
            Err(_) => Vec::new(),
        }
    }

    fn total_lines(&mut self) -> u64 {
        self.doc.total_lines().0
    }
}

#[cfg(test)]
mod tests;

















