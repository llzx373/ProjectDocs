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

use projectdocs_core::{CoalesceScope, Document};

use crate::caret::{Caret, Grid, Motion, Select, TextSource};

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

/// 编辑器：光标 + 数据源的组合。
///
/// 它**不持有** `Document` —— 数据源由调用方按需借出（`&mut dyn TextSource`）。
/// 这样 `app.rs` 可以在同一个函数里既改文档又查行号，而不必把 `Document`
/// 的所有权交给一个长期存在的结构体（那会让 `run.opened.doc` 的借用变得很别扭）。
pub struct Editor {
    /// 当前光标（`anchor` / `head` / 保列目标）。
    pub caret: Caret,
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
            eol,
            readonly,
        }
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
        let before = self.caret;
        let mut src = DocSource::new(doc);
        // `PageUp/PageDown` 先展开成 N 次上下移动 —— 这样「翻页保列」与「连按 ↑↓
        // 保列」是同一段代码（`caret::motion_sequence` 的注释）。
        let seq = crate::caret::motion_sequence(motion, grid.page_rows);
        for m in seq {
            self.caret = crate::caret::move_caret(&mut src, self.caret, m, select, page);
        }
        self.caret.clamp(src.len());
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
            moved: self.caret != before,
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
        let plan = crate::indent::body_tab(self.caret, style);
        // 只读检查必须在**断开批次之前**：否则一次被拒绝的按键也会改掉撤销栈的分组，
        // 用户下一次可用的 `Ctrl+Z` 就会撤错东西。
        if self.readonly {
            return EditOutcome::Rejected {
                reason: "只读文档：不能缩进（去掉 --readonly 重新打开）",
            };
        }
        doc.break_undo_batch();
        // `insert` 会按 `bytes.len()` 自己算新 `head`；而 `plan.caret` 是同一条公式
        // （`start + len`）的**唯一**来源，两者不一致就说明其中一处算错了。
        debug_assert_eq!(plan.caret, plan.start + plan.bytes.len() as u64);
        self.insert(doc, &plan.bytes)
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
                reason: "只读文档：不能减少缩进（去掉 --readonly 重新打开）",
            };
        }
        let mut src = DocSource::new(doc);
        // 行号查不出来（没有索引、极早期状态）时什么都不做。见 `apply_edit` 的注释：
        // 猜一个行首就是把缩进删进正文。
        let Some(line) = src.line_of(self.caret.head) else {
            return EditOutcome::Unchanged;
        };
        let Some(line_start) = src.line_start(line) else {
            return EditOutcome::Unchanged;
        };
        // 只读行首那一窗字节（`row_at` 内部把 `want` 钳到 `ROW_READ`）。
        let row = src.row_at(line);
        let doc = src.document_mut();
        let Some(plan) = crate::indent::body_shift_tab(self.caret, line_start, &row.text, style)
        else {
            // 顶格行：没有可剪的缩进 —— 不是「被拒绝」，是没事可做。
            return EditOutcome::Unchanged;
        };
        let deleted = plan.end - plan.start;
        // 反缩进整段自成一个撤销单元（理由同 `indent`）。
        doc.break_undo_batch();
        // 走 `replace` 而不是 `delete`：两者对纯删除等价，但 `replace` 的偏移语义
        // 是「删除后的坐标系」，将来若把反缩进扩成「删一级、补回剩下的半级」，
        // 这里不需要换调用。
        if let Err(e) = doc.replace(plan.start, plan.end, &plan.bytes) {
            return reject(&e);
        }
        doc.end_edit();
        // 光标按 `indent::body_shift_tab` 算出的落点走（它已经处理了「在缩进里
        // 就夹到新行首」这一支），选区随之收拢 —— 与 `Editor::backspace` 一致。
        self.caret = Caret::at(plan.caret);
        EditOutcome::Replaced {
            start: plan.start,
            inserted: plan.bytes.len() as u64,
            deleted,
        }
    }

    /// 光标所在行（`None` = 查不出，调用方按「不用滚」处理）。
    pub fn caret_line(&mut self, doc: &mut Document) -> Option<u64> {
        let mut src = DocSource::new(doc);
        src.line_of(self.caret.head)
    }

    /// 全选。
    pub fn select_all(&mut self, doc: &mut Document) -> Moved {
        let before = self.caret;
        let len = doc.len();
        self.caret = Caret {
            anchor: 0,
            head: len,
            goal: None,
        };
        doc.break_undo_batch();
        Moved {
            moved: self.caret != before,
            needs_scroll: false,
        }
    }

    /// 在光标处插入一段字节（`WM_CHAR` 的字符、或 `Enter` 的换行）。
    ///
    /// 有选区时**先替换选区**（这是所有编辑器的行为：选中一段再打字 = 覆盖）。
    pub fn insert(&mut self, doc: &mut Document, bytes: &[u8]) -> EditOutcome {
        // 编辑路径需要「查光标在哪个字符边界」时用 `doc` 当数据源。不额外借一份
        // `DocSource`：那个结构的价值是「把上层要的长度钳到一窗」，而插入/删除
        // 只需要三个偏移（选区两端 + 光标），不读字节。
        let _ = &doc;
        if bytes.is_empty() {
            return EditOutcome::Unchanged;
        }
        if self.readonly {
            return EditOutcome::Rejected {
                reason: "只读文档：不能编辑（去掉 --readonly 重新打开）",
            };
        }
        let (start, end) = match self.caret.selection() {
            Some((a, b)) => (a, b),
            None => (self.caret.head, self.caret.head),
        };
        let deleted = end - start;
        // `replace` 语义：先删选区再插新字节（无选区时等价于 insert）。
        // 撤销批次：**纯插入**用 `Typing`，**覆盖选区**用 `None`（那是一次
        // 「删除 + 插入」，不该与前后输入合并成一个单元）。
        if deleted > 0 {
            doc.break_undo_batch();
        } else {
            doc.coalesce_next(CoalesceScope::Typing);
        }
        if let Err(e) = doc.replace(start, end, bytes) {
            return reject(&e);
        }
        doc.end_edit();
        self.caret = Caret::at(start + bytes.len() as u64);
        EditOutcome::Replaced {
            start,
            inserted: bytes.len() as u64,
            deleted,
        }
    }

    /// 退格：有选区删选区，否则删光标左边一个字符（跨行时连行尾一起删）。
    pub fn backspace(&mut self, doc: &mut Document) -> EditOutcome {
        let mut src = DocSource::new(doc);
        if self.readonly {
            return EditOutcome::Rejected {
                reason: "只读文档：不能删除（去掉 --readonly 重新打开）",
            };
        }
        let (start, end) = match self.caret.selection() {
            Some((a, b)) => (a, b),
            None => {
                let prev = self.prev_offset(&mut src);
                eprintln!("BS2 prev={prev} head={} line_start0={:?} line_of_prev={:?}", self.caret.head,
                    src.line_start(0), src.line_of(prev));
                (prev, self.caret.head)
            }
        };
        if start >= end {
            // 文档首按退格：什么都不做（**不是** Rejected —— 这不是拒绝，是没事可做）。
            self.caret = Caret::at(start.min(src.len()));
            return EditOutcome::Unchanged;
        }
        doc.coalesce_next(CoalesceScope::Deleting);
        if let Err(e) = doc.delete(start, end) {
            return reject(&e);
        }
        doc.end_edit();
        self.caret = Caret::at(start);
        EditOutcome::Replaced {
            start,
            inserted: 0,
            deleted: end - start,
        }
    }

    /// `Delete`：有选区删选区，否则删光标右边一个字符（跨行时连行尾一起删）。
    pub fn delete_forward(&mut self, doc: &mut Document) -> EditOutcome {
        let mut src = DocSource::new(doc);
        if self.readonly {
            return EditOutcome::Rejected {
                reason: "只读文档：不能删除（去掉 --readonly 重新打开）",
            };
        }
        let (start, end) = match self.caret.selection() {
            Some((a, b)) => (a, b),
            None => {
                let next = self.next_offset(&mut src);
                (self.caret.head, next)
            }
        };
        if start >= end {
            return EditOutcome::Unchanged;
        }
        doc.coalesce_next(CoalesceScope::Deleting);
        if let Err(e) = doc.delete(start, end) {
            return reject(&e);
        }
        doc.end_edit();
        self.caret = Caret::at(start);
        EditOutcome::Replaced {
            start,
            inserted: 0,
            deleted: end - start,
        }
    }

    /// 撤销一个单元，光标落到被撤销区间的起点（P3 的 `undo` 返回值就是为这个准备的）。
    pub fn undo(&mut self, doc: &mut Document) -> EditOutcome {
        if self.readonly {
            return EditOutcome::Rejected {
                reason: "只读文档：不能撤销（去掉 --readonly 重新打开）",
            };
        }
        match doc.undo() {
            Ok(Some((start, _len))) => {
                let len_now = doc.len();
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
                reason: "只读文档：不能重做（去掉 --readonly 重新打开）",
            };
        }
        match doc.redo() {
            Ok(Some((start, len))) => {
                let len_now = doc.len();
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

    /// 光标左边那个字符的起点（跨行时 = 上一行行尾，**不含行尾字节**）。
    ///
    /// # 为什么不直接用 `move_caret(.. CharLeft, Move)` 的返回值
    ///
    /// `move_caret` 的**输出**是 `Caret`，不是偏移。带 `Select::Move` 时它会把
    /// `anchor` 收拢到 `head` —— 想拿「新偏移」就得读 `head`，而那要多一层解引用；
    /// 更要紧的是：`CharLeft` 的输出**等于**「锚点从 `head` 开始的选区左端」。
    /// 用选区两端表达这件事，探针就与「用户按 ← 会走到哪」共用同一个判据
    /// （P4b 里真实踩过：探针自己算，于是连续退格只生效一次）。
    fn prev_offset(&mut self, src: &mut dyn TextSource) -> u64 {
        let probe = Caret {
            anchor: self.caret.head,
            head: self.caret.head,
            goal: None,
        };
        crate::caret::move_caret(src, probe, Motion::CharLeft, Select::Extend, &crate::caret::Page::Contiguous).start()
    }

    /// 光标右边那个字符的终点（跨行时 = 下一行行首，**跳过行尾字节**）。
    fn next_offset(&mut self, src: &mut dyn TextSource) -> u64 {
        let probe = Caret {
            anchor: self.caret.head,
            head: self.caret.head,
            goal: None,
        };
        crate::caret::move_caret(src, probe, Motion::CharRight, Select::Extend, &crate::caret::Page::Contiguous).end()
    }

    /// 选区内容（用于 `Ctrl+C` / `Ctrl+X`）。
    ///
    /// 按**窗口**逐块读（每块 ≤ [`crate::caret::ROW_READ`]），所以「复制 1 GiB 选区」
    /// 在**读**这一侧仍然是一窗一窗来的；返回 `Vec` 会用掉与选区等量的内存 ——
    /// 那是剪贴板本身的极限，不是本函数的缺陷。
    ///
    /// 返回 `None` = 没有选区。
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
}

impl<'a> DocSource<'a> {
    /// 借用一份文档。
    pub fn new(doc: &'a mut Document) -> Self {
        Self {
            doc,
            bytes_read: 0,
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

impl TextSource for DocSource<'_> {
    fn len(&self) -> u64 {
        self.doc.len()
    }

    fn line_of(&mut self, offset: u64) -> Option<u64> {
        self.doc.line_of_offset(offset)
    }

    fn line_start(&mut self, line: u64) -> Option<u64> {
        self.doc.offset_of_line(line)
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


















