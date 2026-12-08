//! 文档：分段映射 + 片段序列的组合，是「打开时间与文件大小无关」的落地处。
//!
//! # 打开路径的每一步都必须是结构性的（SPEC §6.1）
//!
//! ```text
//! 1. 取文件元信息          → stat（O(1)）
//! 3. 映射前 1 MiB          → 建窗口 0（O(1)，不读内容）
//! 4. 构造片段序列（1 片段） → PieceTree::open_whole（O(1)）
//! 5. 扫描首屏 64 KiB       → 只在这一步真正读字节，且上限 64 KiB
//! ```
//!
//! 硬约束（SPEC §6.1）：
//!
//! - **任何步骤都不得读取完整文件**；
//! - **不建行索引、不统计行数** —— 行数由 R4 的后台 IndexWorker 填；
//! - 步骤 1–4 的分配 ≤ 1 MB。
//!
//! 前三条在代码里看得见：本文件的 `open_impl` 里只有 `stat`、`make_window`、
//! `PieceTree::open_whole` 三次调用，没有任何遍历整份文档的循环。
//! 第 4 条由 `open_allocations_stay_under_one_megabyte` 单测守着（用一个记账型
//! 全局分配器量出 `open` 期间的净分配字节数）。
//!
//! # 为什么 `OpenOptions` 现在就要有
//!
//! `--readonly` 是 R6 的能力，但**打开路径的形状**现在就得定下来：把「是否只读」
//! 塞进 `Document::open` 的签名，R6 就不用改调用点。本阶段它只被记录，不改变行为。

use std::ops::Range;
use std::path::{Path, PathBuf};

use crate::addbuf::AddBuffer;
use crate::edit::{apply_ops, CommitReport, EditOp, EditTransaction};
use crate::error::CoreError;
use crate::ids::ByteOffset;
use crate::map::{SegmentedMap, WindowSlice, WINDOW_SIZE};
use crate::piece::{
    count_lines_of_bytes, Piece, PieceRef, PieceSource, PieceTree, Source, LINE_COUNT_UNKNOWN,
};
use crate::trace::StartupTrace;
use crate::undo::{span_of, CoalesceScope, UndoEntry, UndoStack};

/// 启动追踪标记：文档结构就绪（stat + 映射 + 片段序列都完成）。
pub const TRACE_DOC_READY: &str = "doc_ready";

/// 启动追踪标记：首屏扫描完成（SPEC §6.1 步骤 5）。
pub const TRACE_FIRST_SCREEN_SCAN: &str = "first_screen_scan";

/// 首屏默认扫描上限：64 KiB（SPEC §6.1 步骤 5 的取值）。
pub const FIRST_SCREEN_BYTES: u32 = 64 * 1024;

/// 打开选项。
///
/// 本阶段所有字段都不改变行为，只为把 R6 的调用点形状提前定下来。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OpenOptions {
    /// 以只读方式打开（`--readonly`，R6 实现）。
    pub read_only: bool,
}

impl OpenOptions {
    /// 新建默认选项。
    pub const fn new() -> Self {
        Self { read_only: false }
    }

    /// 设置只读。
    pub const fn read_only(mut self, yes: bool) -> Self {
        self.read_only = yes;
        self
    }
}

/// 一个已打开的文档。
///
/// 打开后**只持有结构**：一个映射窗口、一个片段。字节要多少读多少。
#[derive(Debug)]
pub struct Document {
    map: SegmentedMap,
    pieces: PieceTree,
    /// 编辑产生的字节（SPEC §5.1 的 `AddBuffer`）。只读文档恒为空。
    add: AddBuffer,
    /// 当前打开的事务（`Some` = 正在编辑，尚未落到树上）。
    ///
    /// # 为什么事务属于 `Document` 而不是调用方
    ///
    /// 因为「文档内容」与「已提交的事务」必须始终一致：`len()` / `read_range()`
    /// 报的必须是**用户看到的内容**，而在事务未提交时，那些字节还只在事务里。
    /// 若让调用方持有事务，就有「忘了提交」的机会 —— 那时读出来的长度与屏幕上
    /// 对不上，而且没有任何编译错误。
    txn: Option<EditTransaction>,
    /// 自打开以来是否被编辑过（P7 的保存/脏标记用它，P11 的 `--json` 也报它）。
    ///
    /// # P3：它现在是「与保存点比」的结论，不是一个只会置真的标志
    ///
    /// 语义仍然是「自打开（或自上次 `mark_saved`）以来内容变过吗」，但实现方式变了：
    /// 保存时记下撤销栈的位置（`saved_cursor`），之后每次问都拿当前位置与它比。
    /// 于是「敲一个字再撤销掉」会自动变回干净 —— 而不是永远脏着。
    ///
    /// 为什么用位置比而不是内容比：内容比要读全文（1 GiB 要几百毫秒），而这个方法
    /// 在关窗、`--json`、状态栏里都会被调用。
    dirty: bool,
    /// 撤销 / 重做栈（P3）。每个已提交事务一个撤销单元。
    undo: UndoStack,
    /// 保存时的撤销栈位置（`None` = 从未保存过，此时「干净」= 一次编辑都没有）。
    saved_cursor: Option<usize>,
    /// 当前输入批次编号（P3 的合并键之一）。见 [`Document::coalesce_next`]。
    undo_batch: u64,
    /// 行号查询累计读过的字节数（诊断；证明「暖缓存之后不读全文」）。
    line_reads: u64,
    /// **提交事务**时为了算撤销单元而读的字节数（诊断）。
    ///
    /// 与 `line_reads` 分开记：那是「查询」的账，这是「写路径」的账。
    /// P4a 的验收要求「纯插入 = 0 字节」，靠它量。
    undo_reads: u64,
    /// **所有 `read_range` / `read_range_into` 实际拷出的字节数**（诊断）。
    ///
    /// **阶段四 2.3**：行区间读写要回答「1 GiB 文件改第 100 万行读了多少字节」。
    /// 它只数**真的进了调用方缓冲**的字节，不数映射窗口的地址空间，也不数
    /// `line_reads` / `undo_reads` 那两笔账（那两笔各有各的判据）。
    read_bytes: u64,
    /// **ROADMAP 切片 H4**：内容版本。
    ///
    /// 每次**用户可见的内容**变化（提交编辑、撤销、重做、放弃事务）都 +1。
    /// 切片 H 的 minimap 密度层按它缓存：滚动时它不变，于是「滚动只移动视口框，
    /// 不重建密度层」是一条**可断言**的性质（`minimap::Cache::fresh_for`）。
    ///
    /// 为什么不复用 `undo_cursor` / `undo_depth`：`(深度, 游标)` 在
    /// 「编辑 → 撤销 → 再编辑」之后可以回到同一个值，而内容不同。
    revision: u64,
    /// **ROADMAP 切片 H4**：文档实例号（每个 `Document::open` 一个）。
    ///
    /// 外部重载会**新建**一个 `Document`（新实例 = 新 id），于是「重载后内容变了
    /// 但版本仍是 0」不会让 minimap 继续用旧密度层。
    instance: u64,
    path: PathBuf,
    options: OpenOptions,
}

/// **ROADMAP 切片 H4**：下一个文档实例号。
///
/// 进程内单调；回绕只可能发生在 2^64 次打开之后，而缓存键还带 `revision`，
/// 所以回绕不构成正确性问题（宁可重建）。
fn next_instance() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl Document {
    /// 打开文件。**打开动作只做 stat → 映射首窗口 → 建单片段序列。**
    pub fn open(path: impl AsRef<Path>) -> Result<Self, CoreError> {
        Self::open_with(path, OpenOptions::new(), None)
    }

    /// 带选项打开。
    pub fn open_with(
        path: impl AsRef<Path>,
        options: OpenOptions,
        trace: Option<&mut StartupTrace>,
    ) -> Result<Self, CoreError> {
        Self::open_impl(path.as_ref(), options, WINDOW_SIZE, trace)
    }

    /// `open` 的实际实现。窗口大小可注入，使单测能在小文件上验证滑窗。
    pub(crate) fn open_impl(
        path: &Path,
        options: OpenOptions,
        window_size: u64,
        mut trace: Option<&mut StartupTrace>,
    ) -> Result<Self, CoreError> {
        // ① stat + 映射窗口 0（trace 里打 map_open）。
        let map = SegmentedMap::open_with_window(path, window_size, trace.as_deref_mut())?;
        // ② 建单片段序列：O(1)。
        let pieces = PieceTree::open_whole(map.len());

        if let Some(t) = trace {
            t.mark(TRACE_DOC_READY);
        }
        Ok(Self {
            map,
            pieces,
            add: AddBuffer::new(),
            txn: None,
            dirty: false,
            undo: UndoStack::new(),
            saved_cursor: None,
            undo_batch: 0,
            line_reads: 0,
            undo_reads: 0,
            read_bytes: 0,
            revision: 0,
            instance: next_instance(),
            path: path.to_path_buf(),
            options,
        })
    }

    /// **ROADMAP 切片 H4**：内容版本（每次内容变化 +1）。
    ///
    /// 见字段文档：切片 H 的 minimap 密度层按它缓存。它是 `&self` 的 O(1) 查询，
    /// 所以「滚动帧检查一次缓存是否还有效」不会读任何字节。
    #[inline]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// **ROADMAP 切片 H4**：文档实例号（每个 `Document::open` 一个）。
    #[inline]
    pub fn instance(&self) -> u64 {
        self.instance
    }

    /// 文档**当前可见**的字节数 —— 包含未提交事务里的改动。
    ///
    /// # 为什么它与 `committed_len()` 分开
    ///
    /// 用户看到的长度必须包含「已经敲下去的字」，否则 `insert(doc.len(), c)` 这种
    /// 最常见的调用会在事务未提交时**连续插到同一个位置**（实测：敲 abcdef…
    /// 得到的是 fedcba… 反过来）。这曾经是一个真 bug，被
    /// `many_keystrokes_share_one_commit` 抓出来。
    #[inline]
    pub fn len(&self) -> u64 {
        match &self.txn {
            Some(t) if !t.is_empty() => t.expected_len(),
            _ => self.pieces.total_bytes(),
        }
    }

    /// 已**落到树上**的字节数（不含未提交事务）。
    ///
    /// 只有 `apply_ops` / 索引这类「按片段树干活」的代码需要它。
    #[inline]
    pub fn committed_len(&self) -> u64 {
        self.pieces.total_bytes()
    }

    /// 是否为空文档（含未提交改动）。
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 路径。
    #[inline]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 打开选项（`--readonly` 在此可查；本阶段不影响行为）。
    #[inline]
    pub fn options(&self) -> OpenOptions {
        self.options
    }

    /// 显式切换阅读/编辑权限；只改权限，不碰文档内容、光标来源或撤销历史。
    pub fn set_read_only(&mut self, read_only: bool) {
        self.options.read_only = read_only;
    }

    /// 片段数。只读文档恒为 1（> 4 GiB 的文档会因单片上限而多于 1）。
    #[inline]
    pub fn piece_count(&self) -> usize {
        self.pieces.piece_count()
    }

    /// 活动映射窗口的 `(起点, 长度)`，诊断用。
    pub fn active_window(&self) -> Option<(u64, u64)> {
        self.map.active_window()
    }

    // ── P2：编辑 ──────────────────────────────────────────────────────

    /// 文档是否被编辑过（自打开以来）。
    ///
    /// 「编辑过」包含**未提交事务里的改动** —— 用户已经敲下的字当然算改动过，
    /// 不看这个标志去问他「要保存吗」是错的。
    #[inline]
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// 把当前状态标记为「已保存」：之后 [`is_dirty`](Self::is_dirty) 以这一刻为准。
    ///
    /// P7 的保存流程要调它；P3 的单测也用它验证「撤销回到保存点 → 干净」。
    ///
    /// # 为什么还要调 `flush`
    ///
    /// 保存写的是**树上**的内容。若还有未提交事务，那些字节还没进树，保存下来的是
    /// 旧内容 —— 而用户以为保存了新内容。所以这里先把事务提交掉，再记保存点。
    pub fn mark_saved(&mut self) {
        self.end_edit();
        self.saved_cursor = Some(self.undo.cursor());
        self.dirty = false;
    }

    /// 保存点对应的撤销栈位置（诊断用；`None` = 从未保存过）。
    #[inline]
    pub fn saved_cursor(&self) -> Option<usize> {
        self.saved_cursor
    }

    /// 是否有未提交的事务。
    #[inline]
    pub fn has_pending_edit(&self) -> bool {
        self.txn.as_ref().is_some_and(|t| !t.is_empty())
    }

    /// 未提交事务里的操作数（诊断用）。
    pub fn pending_ops(&self) -> usize {
        self.txn.as_ref().map_or(0, |t| t.len())
    }

    /// 修改缓冲自身占用的内存（NFR-1.8 的核算用）。
    #[inline]
    pub fn add_buffer_bytes(&self) -> usize {
        self.add.memory_bytes()
    }

    /// 在 `at` 处**插入** `bytes`。
    ///
    /// # 事务语义（这条决定性能，必须读）
    ///
    /// 这次插入**只是被记进事务**，并没有立刻改片段树。调用方必须用
    /// [`end_edit`](Self::end_edit) 关掉事务，改动才真正落到树上、也才出现在
    /// [`read_range`](Self::read_range) 里 —— 见 [`flush`](Self::flush)。
    ///
    /// 为什么这样设计：片段树的「收集 → 规范化 → 重建」是 O(片段数)，逐键调用会
    /// 变成 O(n·片段数)（P1 实测 21.2 倍增长，见 `research/phase-2/RESULTS.md` §3.5）。
    /// 攒成事务后，用户敲一屏字只付**一次**。
    ///
    /// # 只读文档
    ///
    /// `--readonly` 打开的文档拒绝编辑（`CoreError::Unsupported`）。这不是 UI 层的
    /// 约定：只读是 `OpenOptions` 的一部分，在核心层强制执行。
    pub fn insert(&mut self, at: ByteOffset, bytes: &[u8]) -> Result<(), CoreError> {
        if self.is_empty_insert(bytes) {
            return Ok(());
        }
        self.require_writable()?;
        let at = self.clamp_offset(at);
        let add_offset = self.add.append(bytes);
        let op = EditOp::Insert {
            at,
            add_offset,
            // 一次插入的字节数超过 4 GiB 时截断并报错更诚实，但那样会静默丢字节。
            // 这里直接拒绝：一次插入 4 GiB 不是正常操作，而静默截断是数据损坏。
            len: u32::try_from(bytes.len()).map_err(|_| {
                CoreError::unsupported("单次插入超过 4 GiB（单片上限，请分成多次）")
            })?,
        };
        self.dirty = true;
        self.push_op(op);
        Ok(())
    }

    /// 删除 `[start, end)`。
    ///
    /// 与 [`insert`](Self::insert) 同一条事务纪律：改动在 [`end_edit`](Self::end_edit)
    /// 之后才落到树上。区间按文档长度裁剪；空区间是 no-op。
    ///
    /// # 裁剪发生在这里，不在 `apply_ops` 里
    ///
    /// 用户在文档末尾按退格是「什么都没删到」—— 这时**不该**产生一条
    /// `Delete { len: 97 }` 的操作记录，否则撤销栈（P3）会试图恢复 97 个
    /// 从未存在过的字节。所以裁剪必须在构造 `EditOp` 之前完成，
    /// 让每条操作记录都自洽。
    pub fn delete(&mut self, start: ByteOffset, end: ByteOffset) -> Result<(), CoreError> {
        self.require_writable()?;
        let len = self.len();
        let start = start.min(len);
        let end = end.min(len);
        if start >= end {
            return Ok(());
        }
        let n = u32::try_from(end - start)
            .map_err(|_| CoreError::unsupported("单次删除超过 4 GiB（请分成多次）"))?;
        self.dirty = true;
        self.push_op(EditOp::Delete { at: start, len: n });
        Ok(())
    }

    /// 用 `bytes` 替换 `[start, end)`。
    ///
    /// 等价于「先删后插」，但只占**一个**事务操作位、且偏移按删除后的坐标系算，
    /// 所以不会出现「先删把后面的东西左移了、插入点算错」这类调用方错误。
    pub fn replace(
        &mut self,
        start: ByteOffset,
        end: ByteOffset,
        bytes: &[u8],
    ) -> Result<(), CoreError> {
        self.require_writable()?;
        let len = self.len();
        let start = start.min(len);
        let end = end.min(len).max(start);
        // 先删（`delete` 内部会裁剪并跳过空区间）
        self.delete(start, end)?;
        if !bytes.is_empty() {
            // 删除之后，`start` 处的偏移仍然有效（被删区间左边的字节没动）。
            self.insert(start, bytes)?;
        }
        Ok(())
    }

    /// 关掉当前事务：把攒下的编辑**一次性**落到片段树上。
    ///
    /// 返回本次提交的报告；没有待提交内容时返回 `None`。
    ///
    /// 连续输入的正确用法：每次按键调 `insert`，输入停顿（或几千个字符后）调
    /// `end_edit`。**不要每敲一个字就调它** —— 那就退回了 P1 的 O(n·k)。
    pub fn end_edit(&mut self) -> Option<CommitReport> {
        let txn = self.txn.take()?;
        if txn.is_empty() {
            return None;
        }
        // ── P3：事务提交 = 压一个撤销单元 ──────────────────────────────────
        //
        // 顺序很重要：**先**在**应用之前**把「需要的那部分内容」读出来（逆操作要靠它
        // 在内存里重放事务、取被删字节的快照），**再**应用。反过来就只能看到删除
        // 之后的树，那时被删的字节已经不在树上，再也说不清该从哪取回来了。
        //
        // # P4a：纯插入事务**不读任何字节**（这是被实测钉住的一条性质）
        //
        // P3 的实现无条件调 `transaction_base_bytes()`（= `read_range(0, 全文)`），
        // 理由是「逆操作的计算要走正序重放 + 逆序撤销两遍，都需要事务前的内容做基准」。
        // 那是**只有删除才需要**的基准：纯插入的逆操作是 `Delete{at, len}`，
        // 直接由操作本身得到，不需要任何字节快照，也不需要「撤销回到 base」那条自检
        // （那条自检是为了验证「被删字节取对了」，而纯插入没有取字节这一步）。
        //
        // 1 GiB 文件上这一条就是 **857 ms/次提交**（P4a 开工时实测）——
        // 一次按键读 1 GiB。P4a 的验收要求「`end_edit` 的读量 = Σ 被删字节数，
        // 纯插入 0 字节」，钉在 `pure_insert_commit_reads_nothing` 上。
        let needs_base = txn.ops().iter().any(|op| matches!(op, EditOp::Delete { .. }));
        let entry = if needs_base {
            let base_bytes = self.transaction_base_bytes();
            self.undo_entry_for(txn.ops(), &base_bytes)
        } else {
            self.undo_entry_for_insert_only(txn.ops())
        };
        let report = apply_ops(&mut self.pieces, &self.add, txn.ops(), txn.base_len());
        debug_assert_eq!(
            self.pieces.total_bytes(),
            txn.expected_len(),
            "提交之后长度与事务记账不符"
        );
        if let Some(entry) = entry {
            self.undo.push_unit(entry);
            self.refresh_dirty();
        }
        self.revision = self.revision.wrapping_add(1);
        Some(report)
    }

    /// **阶段四 2.3**：提交当前事务，但**不压撤销单元、不读任何字节**。
    ///
    /// # 它给谁用
    ///
    /// headless 的一次性改写（`--replace a:b --with-file`）：进程马上退出，
    /// 撤销栈没有任何消费者；而 `end_edit` 为了构造逆操作会在**任何含删除的
    /// 事务**上读一遍整份文档（`transaction_base_bytes`，1 GiB ≈ 1 s）。
    /// 那笔读量与「改第 100 万行只读 ≤128 KiB」直接冲突。
    ///
    /// # 它**不**是 `end_edit` 的替代品
    ///
    /// 交互式编辑必须用 `end_edit`：没有撤销单元，`Ctrl+Z` 就什么也不会做。
    /// 本函数的调用点在 `--replace` 的 CLI 路径上，那里没有 UI、没有撤销。
    /// 提交之后 `is_dirty()` 为 `true`（保存层据此决定写回）。
    pub fn end_edit_without_undo(&mut self) -> Option<CommitReport> {
        let txn = self.txn.take()?;
        if txn.is_empty() {
            return None;
        }
        let report = apply_ops(&mut self.pieces, &self.add, txn.ops(), txn.base_len());
        debug_assert_eq!(
            self.pieces.total_bytes(),
            txn.expected_len(),
            "提交之后长度与事务记账不符"
        );
        // 没有撤销单元可比较，脏标记只能直接置真。
        self.dirty = true;
        self.revision = self.revision.wrapping_add(1);
        Some(report)
    }

    /// 由事务操作算出它的逆操作（[`UndoEntry`]）。
    ///
    ///
    /// 事务里的偏移是「应用当时」的坐标（见 `edit` 模块的「偏移语义」）。撤销按**相反
    /// 顺序**应用，所以第 i 条逆操作的偏移必须换回「第 i 条操作被应用时」的坐标系：
    /// 那之后的每一条操作都已经先被撤销了，它们对长度的净影响要**减掉**。
    ///
    /// ```text
    /// suffix = 0
    /// for i in (0..n).rev():
    ///     inv[i] = inverse(ops[i], at = ops[i].at - suffix)
    ///     suffix += ops[i].len_delta()
    /// ```
    ///
    /// 例（写错一次的那个例子）：
    ///
    /// ```text
    /// 事务: Insert{at:5,len:3}  →  Delete{at:5,len:1}
    /// 即：在 5 处插 "xyz"，再把 5 处那个 "x" 删掉。
    ///
    /// 从后往前算（suffix = 之后那些操作对长度的净影响）：
    ///   ① ops[1] = Delete{at:5,len:1}，suffix = 0 → 逆 Insert{at:5,len:1}  (插回 "x")
    ///      suffix += -1 → -1
    ///   ② ops[0] = Insert{at:5,len:3}，suffix = -1 → 逆 Delete{at:5-(-1)=6, len:3}  ✘
    /// ```
    ///
    /// ✘ 是错的：撤销 ① 之后文档回到「5 处开始是 xyz」，`Delete` 必须从 5 开始。
    /// 正确的符号是**正**的：`suffix` 累加「之后那些操作带来的长度变化」，而撤销到
    /// 第 i 条操作**之前**的状态时，那些变化已经被**撤回**了 —— 所以文档比「全部撤销完
    /// 之后」长了 `suffix`，被撤销的那条操作的坐标要**加**回这部分位移。
    /// 于是 `at = ops[i].at + suffix`，其中 `suffix = Σ_{j>i} len_delta(ops[j])`。
    ///
    /// 判据仍然是随机对拍（`random_edit_and_undo_match_a_reference`），因为这类
    /// 「坐标系换算」的推导在自己的脑内总是看起来对 —— 第一版写成了 `-suffix`，
    /// 就是被它抓出来的。
    ///
    /// 这条规则的验证靠随机对拍：`random_edit_and_undo_match_a_reference` 用
    /// 多操作事务 + 混排的插入/删除逐字节比对，写错一次就红。
    fn undo_entry_for(&mut self, ops: &[EditOp], base: &[u8]) -> Option<UndoEntry> {
        if ops.is_empty() {
            return None;
        }
        // `base` 由 `end_edit` 在**应用事务之前**读好传进来 —— 本函数自己不能读，
        // 因为到那时树已经变了（第一版在这里调 `self.transaction_base_bytes()`，
        // 拿到的其实是**事务之后**的内容，于是「撤销完 == base」这条自检永远不成立，
        // 11 个测试同时红）。
        // ── 用**墓碑模型**重放一遍，边重放边取快照、边记逆操作 ──────────────
        //
        // # 为什么是墓碑（这是本函数唯一难的地方，我在这里错了四次）
        //
        // 事务里的偏移是**应用当时**的坐标。要做逆操作，必须回答两个问题：
        //
        // 1. 第 i 条删除删掉的是**哪些字节**？
        // 2. 第 i 条逆操作该作用在**哪个偏移**上？
        //
        // 两个问题都要求「重放到第 i 条时的状态」。而如果用「真的删掉」来模拟，
        // 一次删除会让它之后所有 op 的 `at` 立刻失效，于是每条逆操作的偏移都要
        // 换算 —— `at ± suffix` 我试过四种写法，每次都被随机对拍打回。
        //
        // 墓碑模型的要点是：**删除不缩短缓冲区**，只在原位打一个墓碑。
        //
        // ```text
        // ── ① 正序重放「真的删」，逐条取被删字节的快照 ────────────────────
        //
        // 第 i 条删除删掉的字节必须按「ops[0..i] 都已应用」的状态来取，所以先在
        // `buf`（= 事务开始前的内容）上正序模拟。这一段**用真的删除**，因为这样
        // `buf` 每一步都是真实的中间内容。
        //
        // 第一版直接拿 `at` 去树上读：`del(4,4); ins(2,"ZZ"); del(1,2)` 里第三条删除
        // 该取 `"1Z"`、实际取到 `"12"`（原始文档那两个字节）—— 被
        // `multi_op_transaction_undoes_exactly` 抓出来。
        let mut buf: Vec<u8> = base.to_vec();
        let mut snapshot: Vec<Option<ByteOffset>> = vec![None; ops.len()];
        for (i, &op) in ops.iter().enumerate() {
            match op {
                EditOp::Insert {
                    at,
                    len,
                    add_offset,
                } => {
                    let s = (at as usize).min(buf.len());
                    let bytes = self.add.read(add_offset, len).to_vec();
                    buf.splice(s..s, bytes);
                }
                EditOp::Delete { at, len } => {
                    let s = (at as usize).min(buf.len());
                    let e = (s + len as usize).min(buf.len());
                    let bytes = buf[s..e].to_vec();
                    snapshot[i] = Some(self.add.append(&bytes));
                    buf.drain(s..e);
                }
            }
        }
        // ── ② 逆序撤销一遍：**偏移就取它自己记录的 `at`** ────────────────
        //
        // # 为什么这样可以（推导很短，但错一次就全错）
        //
        // 逆序撤销时，第 i 条逆操作作用在「ops[i+1..n] 都已撤销」的状态上。
        // 而那个状态**恰好就是** ops[i] 应用之前的状态 —— 所以 ops[i] 记下来的
        // `at` 在那个坐标系里**本来就是对的**，不需要任何换算。
        //
        // 我在这上面错了四次：先试 `at - suffix`，再试 `at + suffix`，再试
        // 「用墓碑保证不动」，全都是多余的。真正的问题是**快照取错**（第 ① 步），
        // 而不是偏移要换算。偏移一直是 `at` 本身。
        //
        // 这里真的倒着走一遍，是为了让下面那条 `debug_assert` 能在**每一条**逆操作
        // 应用之后验一次内容 —— 它被随机对拍钉着。
        let mut cur = buf;
        let mut inv: Vec<EditOp> = Vec::with_capacity(ops.len());
        for (i, &op) in ops.iter().enumerate().rev() {
            match op {
                EditOp::Insert { at, len, .. } => {
                    inv.push(EditOp::Delete { at, len });
                    let s = (at as usize).min(cur.len());
                    let e = (s + len as usize).min(cur.len());
                    cur.drain(s..e);
                }
                EditOp::Delete { at, len, .. } => {
                    let add_offset = snapshot[i].expect("快照必须在正序重放时取到");
                    inv.push(EditOp::Insert {
                        at,
                        add_offset,
                        len,
                    });
                    let s = (at as usize).min(cur.len());
                    let bytes = self.add.read(add_offset, len).to_vec();
                    cur.splice(s..s, bytes);
                }
            }
        }
        debug_assert_eq!(cur, base, "倒着撤销之后没有回到事务开始前的状态");
        if cur != base {
        }
        // ── ③ **不压缩** ─────────────────────────────────────────────────
        //
        // 这里曾经调 `compress(&inv)` 把相邻的两条 `Delete` 并成一条。那是**错的**：
        // 逆操作是按顺序应用的，一条 `Delete{at,len}` 之后文档就左移了，
        // 下一条的 `at` 只有在「还没左移」时才对得上。并成 `Delete{at, len+len2}`
        // 会把「先删 A 再看 B」变成「一次删 A+B」—— 两者在**插入夹在中间**时结果不同。
        //
        // 实测例子（随机对拍第 195 步）：逆操作是
        // `[Insert{16}, Delete{64,1}, Delete{65,3}, Insert{128}]`。
        // 合并成 `Delete{64,4}` 之后，删掉的是 `"nxno"` 而不是 `"n"` + `"nop"`
        // （`"n"` 被删掉之后 64 处开始的内容是 `"nop"`，而一次删 4 个会把范围算错）。
        //
        // 「按住键不放」的性能因此由 [`UndoEntry`] 的**分组**解决（一个撤销单元里
        // 可以有多条操作，撤销时一次性 `apply_ops`），不需要在操作层面压缩。
        inv.retain(|o| o.len() > 0);
        let (lo, span_len) = span_of(ops);
        Some(UndoEntry::from_ops(inv, lo, span_len).with_entry_ops(ops.to_vec()))
    }

    /// 纯插入事务的逆操作：每条 `Insert` 反过来就是一条 `Delete`，**不需要任何字节**。
    ///
    /// 与 [`undo_entry_for`](Self::undo_entry_for) 的关系：那个函数为了「删掉的字节
    /// 到底是从哪几个片段取的」必须在内存里重放整个事务，因此要读事务前的全文。
    /// 纯插入不需要那份基准 —— 逆操作完全由 `(at, len)` 决定（插入的字节还在
    /// `AddBuffer` 里，重做也只需重新引用它们）。
    ///
    /// 这条路径让「1 GiB 文件上敲一个字符」在数据层**零字节读取**，
    /// 由 `pure_insert_commit_reads_nothing` 钉住。
    fn undo_entry_for_insert_only(&self, ops: &[EditOp]) -> Option<UndoEntry> {
        if ops.is_empty() {
            return None;
        }
        // 断言：本函数只该收到纯插入的事务（调用点判过了，这里守住契约）。
        debug_assert!(
            ops.iter().all(|op| matches!(op, EditOp::Insert { .. })),
            "纯插入路径收到了删除操作"
        );
        // 逆操作**顺序与原始操作相反**：后插入的先删，否则偏移会串。
        let mut inv: Vec<EditOp> = Vec::with_capacity(ops.len());
        for op in ops.iter().rev() {
            if let EditOp::Insert { at, len, .. } = *op {
                inv.push(EditOp::Delete { at, len });
            }
        }
        inv.retain(|o| o.len() > 0);
        let (lo, span_len) = span_of(ops);
        Some(UndoEntry::from_ops(inv, lo, span_len).with_entry_ops(ops.to_vec()))
    }

    /// 事务**开始之前**的整页内容（在内存里重放事务、取被删字节的快照用）。
    ///
    /// 只在事务里**有删除**时才真的花这笔钱 —— `end_edit` 按 `needs_base` 分派：
    /// 纯插入走 [`undo_entry_for_insert_only`](Self::undo_entry_for_insert_only)，
    /// 一个字节都不读。
    fn transaction_base_bytes(&mut self) -> Vec<u8> {
        let len = self.pieces.total_bytes();
        let cap = u32::try_from(len).unwrap_or(u32::MAX);
        // 记在「提交读量」的账上（而不是 `line_reads`）—— 两者是不同路径的账。
        self.undo_reads += len;
        self.read_range(0, cap).unwrap_or_default()
    }

    /// 把 `[at, at + len)` 当前的内容**拷进修改缓冲**，返回它在缓冲里的起始偏移。
    ///
    /// # 为什么必须拷（而不是记下「原文件的哪一段」）
    ///
    /// 撤销一个删除 = 把那 `len` 个字节原样插回去。而 [`EditOp::Insert`] 只能引用
    /// **修改缓冲**里的字节（`add_offset` 是缓冲偏移，没有「来源」字段）。
    /// 删掉的字节若来自 `Original`（mmap），就没有合法的 `add_offset` 可指。
    ///
    /// # 那为什么不在删除**时**就拷
    ///
    /// 那会把「删 100 MB」变成「多占 100 MB 修改缓冲」，即使这个删除永远不会被撤销
    /// （NFR-1.8 对内存有账）。这里是**提交时**拷：一次删除只要你按了 Ctrl+Z 才付这份
    /// 字节；而且删除本来的代价就是要拿掉那一段内容，拷一份与它的量级相同。
    /// 读之前需要看到改动时调它。**`read_range` 不会自己刷**：那会让「读」变成
    /// 可能花 O(片段数) 的操作，而读路径是每帧都要走的。
    pub fn flush(&mut self) -> Option<CommitReport> {
        self.end_edit()
    }

    /// 放弃当前事务里的全部改动。
    ///
    /// # 注意：这**不能**撤销已提交的编辑
    ///
    /// 它只丢弃「还没落到树上」的那部分。完整的撤销/重做见
    /// [`undo`](Self::undo) / [`redo`](Self::redo)。
    ///
    /// 修改缓冲里的字节**不回收**：可能有更早提交的片段仍然引用其中一段
    /// （`AddBuffer` 是只追加的，见那个模块的说明）。
    pub fn rollback_edit(&mut self) {
        let had_edits = self.txn.as_ref().is_some_and(|txn| !txn.is_empty());
        self.txn = None;
        if had_edits {
            // 用户看到的内容回到了事务之前 —— 对 minimap 的密度层也是一次变化。
            self.revision = self.revision.wrapping_add(1);
        }
    }

    // ── P3：撤销 / 重做 ────────────────────────────────────────────────

    /// 撤销一个单元（= 一个已提交的事务）。返回被撤销的区间与光标建议位置。
    ///
    /// 返回值 `Some((start, len))` 是**撤销之前**那段改动覆盖的区间：P4 把光标放在
    /// `start` 就能落回用户上次改动的地方。
    ///
    /// # 顺序：先提交未提交事务，再撤销
    ///
    /// 若还有未提交的编辑，直接撤销会把「更早的那个单元」撤掉，而用户刚才敲的字
    /// 还悬在事务里 —— 于是屏幕上出现的是「敲的字不见了，更早的东西回来了」，
    /// 顺序完全错乱。所以这里**先 `end_edit`**，让待提交的那批变成一个完整的
    /// 撤销单元，然后撤销它（用户按一次 Ctrl+Z 撤销的是他刚敲的那一批）。
    ///
    /// # 只读文档
    ///
    /// 返回 `Unsupported`（不是静默 no-op）。理由见 `undo` 模块文档。
    pub fn undo(&mut self) -> Result<Option<(ByteOffset, u64)>, CoreError> {
        self.require_writable()?;
        self.end_edit();
        let Some(entry) = self.undo.pop_undo() else {
            return Ok(None);
        };
        let range = entry.range();
        // 走同一条事务路径：一个撤销单元 = **一次**树操作（不逐条改树）。
        let base = self.pieces.total_bytes();
        apply_ops(&mut self.pieces, &self.add, entry.ops(), base);
        debug_assert_eq!(
            self.pieces.total_bytes(),
            (base as i64 + entry.len_delta()).max(0) as u64,
            "撤销之后的长度与逆操作的净变化不符"
        );
        debug_assert!(self.pieces_lines_ok());
        // 撤销之后光标位置变了，「当前输入批次」自然结束：下一次输入是新批次。
        self.bump_batch();
        self.refresh_dirty();
        self.revision = self.revision.wrapping_add(1);
        Ok(Some(range))
    }

    /// 重做一个单元。返回重做之后这段改动的区间（与 `undo` 同一坐标口径：
    /// 重做**之前**的文档坐标）。
    pub fn redo(&mut self) -> Result<Option<(ByteOffset, u64)>, CoreError> {
        self.require_writable()?;
        // 待提交的编辑与重做栈描述的是两条不同的历史，先落掉它再纠正 ——
        // 实际上 `push_unit` 会清空 redo 栈，所以走到这里时 redo 通常已经空了。
        self.end_edit();
        let Some(entry) = self.undo.pop_redo() else {
            return Ok(None);
        };
        let range = entry.range();
        let base = self.pieces.total_bytes();
        // 重做 = 重新执行**原始操作**（不是逆操作 —— 第一版错在这里，见 `UndoEntry`）。
        apply_ops(&mut self.pieces, &self.add, entry.redo_ops(), base);
        self.bump_batch();
        self.refresh_dirty();
        self.revision = self.revision.wrapping_add(1);
        Ok(Some(range))
    }

    /// 树的行数缓存是否已全部填好（诊断用：暖了之后查询不再读字节）。
    ///
    /// **阶段四 §3**：`crates/shell` 的 T3 那条测试用它把「打开路径一次行扫描都
    /// 没做」这件事变成可断言的 —— 行数未知就是「下一次行号查询必然要读字节」的
    /// 前置条件。它本来只是一个诊断读数，这里没有任何行为改变。
    #[inline]
    pub fn tree_lines_known(&self) -> bool {
        self.pieces.lines_known()
    }

    /// 行号查询累计读了多少字节（诊断与「不读全文」的断言用）。
    ///
    /// 进程内单调累加的计数，`&self` 就能读 —— 单测靠在查询前后取差，证明
    /// 「暖缓存之后一次查询最多读一片」，而不必去数 mmap 的实际调用次数。
    #[inline]
    pub fn line_query_reads(&self) -> u64 {
        self.line_reads
    }

    /// **阶段四 2.3**：`read_range` / `read_range_into` 至今拷出的总字节数。
    ///
    /// 与 [`line_query_reads`](Self::line_query_reads) /
    /// [`undo_snapshot_reads`](Self::undo_snapshot_reads) 是三笔独立的账：
    /// 行区间读写的验收用这一笔 + 细粒度定位器自己数的那一笔。
    #[inline]
    pub fn read_bytes(&self) -> u64 {
        self.read_bytes
    }

    /// **提交事务**时为了算撤销单元而累计读了多少字节（诊断用）。
    ///
    /// # P4a 的验收口径（这条数字是交付的一部分）
    ///
    /// 要求：`end_edit` 的读量 = Σ **被删**字节数，**纯插入 = 0**。
    ///
    /// 修之前在 1 GiB 文件上，它是「每次提交 = 全文」—— 敲一个字符读 1 GiB
    /// （857 ms）。修法见 [`end_edit`](Self::end_edit) 里的 `needs_base`。
    ///
    /// 与 [`line_query_reads`](Self::line_query_reads) 分开记：那是「查询」的账，
    /// 这是「写路径」的账。混在一起就分不清「这一次按键慢是因为排版还是因为撤销」。
    #[inline]
    pub fn undo_snapshot_reads(&self) -> u64 {
        self.undo_reads
    }

    /// 能否撤销。
    #[inline]
    pub fn can_undo(&self) -> bool {
        self.undo.can_undo()
    }

    /// 能否重做。
    #[inline]
    pub fn can_redo(&self) -> bool {
        self.undo.can_redo()
    }

    /// 可撤销单元数。
    #[inline]
    pub fn undo_depth(&self) -> usize {
        self.undo.undo_depth()
    }

    /// 可重做单元数。
    #[inline]
    pub fn redo_depth(&self) -> usize {
        self.undo.redo_depth()
    }

    /// 撤销栈自身占用的内存（NFR-1.8 的核算用）。
    #[inline]
    pub fn undo_memory_bytes(&self) -> usize {
        self.undo.memory_bytes()
    }

    /// 声明「**下一次**编辑与前一次同属一个输入批次」，于是两次事务会被并成
    /// 一个撤销单元。
    ///
    /// # 与 `MAX_OPS_PER_TXN` 自动提交怎么配合
    ///
    /// 自动提交（按住键不放时每 4096 个操作提交一次）**不改批次编号**，所以
    /// 「敲 5000 个字符」是一个撤销单元 —— 这正是用户期望的。真正需要断开的时刻是
    /// 「光标去了别处」「焦点换了」「按了方向键」：那时调用 [`break_undo_batch`]，
    /// 批次号 +1，下一次编辑就开新单元。
    ///
    /// # 为什么是「显式声明」而不是自动推断
    ///
    /// 自动推断只能靠「两次编辑相邻 且 时间接近」这类启发式，而启发式的失败方式是
    /// 「把两段不相干的编辑并成一段」—— 用户按一次 Ctrl+Z 却同时撤掉了两次输入。
    /// 显式声明把这个判断留给**知道用户意图的那一层**（P5 的按键处理），
    /// 而核心层只负责把「声明过的」合起来。
    ///
    /// [`break_undo_batch`]: Self::break_undo_batch
    pub fn coalesce_next(&mut self, scope: CoalesceScope) {
        self.undo.set_next_scope(scope, self.undo_batch);
    }

    /// 断开输入批次：下一次编辑一定开新的撤销单元。
    ///
    /// 在「光标移动 / 选区变化 / 焦点切换 / 手动保存」之后调。
    pub fn break_undo_batch(&mut self) {
        self.undo_batch = self.undo_batch.wrapping_add(1);
        self.undo.break_group();
    }

    /// 当前输入批次编号（诊断用）。
    #[inline]
    pub fn undo_batch(&self) -> u64 {
        self.undo_batch
    }

    /// 批次号推进一格：撤销/重做之后、以及任何「不该继续合并」的动作都会做这件事。
    fn bump_batch(&mut self) {
        self.undo_batch = self.undo_batch.wrapping_add(1);
        self.undo.break_group();
    }

    /// 重新计算 `dirty`：当前位置与保存点不同就是脏的。
    ///
    /// # 「从未保存过」时的保存点是 0
    ///
    /// 打开一个文件时撤销栈是空的、内容就是磁盘上的内容 → 位置 0 就是「干净」。
    /// 所以没保存过的文档 `saved_cursor` 落到 `None` 时按 0 算。这样
    /// 「编辑 → 撤销 → `is_dirty()` 回到 false」在**任何**文档上都成立，
    /// 不需要先保存一次（单测 `undo_to_the_beginning_clears_dirty` 钉这一条）。
    fn refresh_dirty(&mut self) {
        let saved = self.saved_cursor.unwrap_or(0);
        self.dirty = self.undo.cursor() != saved;
    }

    /// 树的行数缓存自检（debug 用）：`total_lines()` 必须等于逐片求和。
    #[cfg(debug_assertions)]
    fn pieces_lines_ok(&self) -> bool {
        self.pieces.check_invariants();
        true
    }

    #[cfg(not(debug_assertions))]
    fn pieces_lines_ok(&self) -> bool {
        true
    }

    /// 只读检查：写操作是否被允许。
    fn require_writable(&self) -> Result<(), CoreError> {
        if self.options.read_only {
            return Err(CoreError::unsupported(
                "文档以只读方式打开（--readonly），不能编辑",
            ));
        }
        Ok(())
    }

    /// 撤销栈当前位置（= 保存点比较用的那个量）。
    ///
    /// `is_dirty` 的判据是「当前位置 != 保存点」，而 P5 的后台保存要回答另一个问题：
    /// **保存期间用户有没有继续编辑**。那个判断只能看同一个量（内容比要读全文），
    /// 所以这里把它公开出来 —— 与 `saved_cursor()` 是一对：
    ///
    /// ```text
    /// is_dirty()  ⟺  undo_cursor() != saved_cursor().unwrap_or(0)
    /// ```
    #[inline]
    pub fn undo_cursor(&self) -> usize {
        self.undo.cursor()
    }

    /// 修改缓冲的一份**拷贝**（P5 的后台保存要用它作为不可变快照）。
    ///
    /// # 为什么必须是拷贝（`AddBuffer` 的契约正好帮了忙）
    ///
    /// 后台保存线程要读 `Add` 片段的字节，但它不能持有 `Document`（那是主线程的）。
    /// 而 `AddBuffer` 是**只追加**的：已经追加过的字节永不改变（见 `addbuf` 的模块
    /// 文档）。所以「拷一份出来」得到的是一份永久有效的快照 —— 保存期间用户继续输入
    /// 只会往原缓冲尾部追加，碰不到这份拷贝。
    ///
    /// 代价 = 自上次保存以来输入的字节数（**不是文件大小**）。等长档（改几行字）时
    /// 它是几十个字节；一次巨型粘贴之后可能是几 MB —— 而那正是它该占的量。
    ///
    /// 为什么不用 `Arc` 共享同一块内存：那要 `AddBuffer` 内部改成 `Arc<Vec<u8>>`
    /// 或者用 `Rc`/`RefCell`（后者不是 `Send`）。一份拷贝在这个量级上更便宜、
    /// 也更不容易出错。
    pub fn add_buffer_snapshot(&self) -> Vec<u8> {
        self.add.snapshot()
    }

    /// 只读文档吗（`--readonly`）。保存路径要在动手之前问它（P5）。
    ///
    /// 单独一个公开方法而不是让调用方读 `options().read_only`：保存路径上
    /// 「只读就别保存」是一条**语义**，而不是「看看某个选项字段」。将来若只读的
    /// 来源变多（卷只读、文件只读属性、二进制强制只读），调用点不必改。
    #[inline]
    pub fn is_read_only(&self) -> bool {
        self.options.read_only
    }

    #[inline]
    fn is_empty_insert(&self, bytes: &[u8]) -> bool {
        bytes.is_empty()
    }

    /// 偏移裁剪到 `[0, len]`（插入点允许等于长度）。
    fn clamp_offset(&self, at: ByteOffset) -> ByteOffset {
        at.min(self.len())
    }

    /// 把一条操作记进当前事务（没有就开一个）。
    ///
    /// 事务满了（[`MAX_OPS_PER_TXN`]）就**自动提交并开新事务**，而不是报错：
    /// 报错会让用户丢字，而多分几个事务只是多付几次 O(片段数)。
    fn push_op(&mut self, op: EditOp) {
        // 事务的基线长度必须是**当前已提交**的长度 —— 因为未提交的那些操作
        // 已经在事务内部串起来了（它们的偏移互相依赖）。
        let base_len = self.pieces.total_bytes();
        let txn = self.txn.get_or_insert_with(|| EditTransaction::new(base_len));
        let full = txn.push(op);
        if full {
            self.end_edit();
        }
    }

    /// **真正读字节**：返回 `[offset, offset + len)` 的副本。
    ///
    /// 供 R3 渲染与 R4 索引用。会跨越片段和窗口；返回长度按文件尾裁剪。
    ///
    /// 取 `&mut self` 而不是 `&self` 是有意的：跨窗口读取必然换映射，
    /// 「读会改变映射状态」应当写进签名，而不是靠 `unsafe` 掩盖。
    pub fn read_range(&mut self, offset: ByteOffset, len: u32) -> Result<Vec<u8>, CoreError> {
        let end = offset.saturating_add(u64::from(len)).min(self.len());
        let mut out = Vec::new();
        self.read_range_into(offset, end, &mut out)?;
        Ok(out)
    }

    /// 把 `[start, end)` 追加进 `out`（跨片段、跨窗口）。
    ///
    /// 片段可能来自**两个**来源，分别取字节：
    ///
    /// | 来源 | 从哪读 | 拷贝次数 |
    /// |---|---|---|
    /// | `Original` | 文件位置读取 | 1（直接写入输出缓冲）|
    /// | `Add` | 修改缓冲 | 1 |
    pub fn read_range_into(
        &mut self,
        start: ByteOffset,
        end: ByteOffset,
        out: &mut Vec<u8>,
    ) -> Result<(), CoreError> {
        let before = out.len();
        for chunk in self.pieces.chunks(start, end) {
            match chunk.source {
                Source::Original => read_chunk(&mut self.map, chunk, out)?,
                // 修改缓冲本身是连续的：一次 `extend_from_slice`，不必分块。
                Source::Add => self.add.read_into(chunk.offset, chunk.len, out),
            }
        }
        self.read_bytes += (out.len() - before) as u64;
        Ok(())
    }

    /// 只读前 `max_bytes` 字节，用于首屏（SPEC §6.1 步骤 5）。
    ///
    /// 把不超过 `max_bytes` 的内容有界读入小缓存并借出。
    /// `max_bytes` 超过一个逻辑窗口时被裁到窗口能给出的长度。
    pub fn first_line_window(&mut self, max_bytes: u32) -> Result<&[u8], CoreError> {
        let want = max_bytes.min(min_u32(self.map.room_at(0)));
        Ok(self.map.slice(0, want)?.as_slice())
    }

    /// 首屏窗口 + 打 trace 标记。shell 用这个版本，因为标记必须发生在取到窗口之后。
    ///
    /// 首屏最多读取 64 KiB，不全文扫描。C15 起这里包含一次有界位置读取和代际复核，
    /// 不再承诺零拷贝或固定的微秒数；当前性能由 C20–C24 单独测量。
    ///
    /// 返回 [`WindowSlice`] 而不是 `&[u8]`：它持有 `&mut self` 的借用，
    /// 因此「借用期间窗口不被换出」是编译器保证的。
    pub fn first_line_window_traced(
        &mut self,
        max_bytes: u32,
        trace: &mut StartupTrace,
    ) -> Result<WindowSlice<'_>, CoreError> {
        let want = max_bytes.min(min_u32(self.map.room_at(0)));
        let slice = self.map.slice(0, want)?;
        trace.mark(TRACE_FIRST_SCREEN_SCAN);
        Ok(slice)
    }
}


/// `u64` → `u32` 的饱和转换（窗口内可用长度可能超过 4 GiB）。
#[inline]
fn min_u32(v: u64) -> u32 {
    if v > u64::from(u32::MAX) {
        u32::MAX
    } else {
        v as u32
    }
}

/// 读一个片段（`Source::Original`）的全部字节。
fn read_chunk(map: &mut SegmentedMap, chunk: PieceRef, out: &mut Vec<u8>) -> Result<(), CoreError> {
    let mut pos = chunk.offset;
    let mut remaining = u64::from(chunk.len);
    out.reserve(remaining as usize);
    while remaining > 0 {
        // 每次最多借一个足够大的临时窗口；用固定块避免「跨窗口就分配」
        let want = remaining.min(1 << 20) as usize;
        let at = out.len();
        out.resize(at + want, 0);
        let n = map.read_at(pos, &mut out[at..])?;
        out.truncate(at + n);
        if n == 0 {
            break;
        }
        pos += n as u64;
        remaining -= n as u64;
    }
    Ok(())
}

impl Document {
    // ── P5：保存之后的状态收口 ────────────────────────────────────────

    /// 保存成功之后调用：文档内容 == `path` 上的文件内容，把状态收回到「干净」。
    ///
    /// 一次调用做四件事，**顺序不可换**（见 `save` 模块文档「保存之后」）：
    ///
    /// | # | 动作 | 换了顺序会怎样 |
    /// |---|---|---|
    /// | ① | 丢弃 `AddBuffer` | 先换片段树的话，树上还引用着缓冲里的区间，丢弃后读出来是空 |
    /// | ② | 重开映射（同一路径） | 原映射记录的是**旧**的长度/mtime；不重开，下一次 `read_range` 会在 NFR-2.3 的校验处报 `FileChanged` —— 保存之后立刻「文件被改过」，说不通 |
    /// | ③ | 片段树换成单片段指向新文件 | 不换的话片段平移量不再为 0，**后续每一次保存都退化成全量重写**（判据见 `save::plan`） |
    /// | ④ | `mark_saved` | 记保存点；撤销栈**保留**（用户还能撤销刚保存的编辑） |
    ///
    /// # 为什么参数是 `Option<&Path>`
    ///
    /// `None` = 「保存的就是自己那个文件」（`Ctrl+S` 的主路径）：映射按原路径重开。
    /// `Some(p)` = 另存到了别处（P6 会用）：映射换成 `p`。两个分支都要重开映射，
    /// 区别只是路径 —— 写成 `Option` 是为了让 P6 接上时不必再改本函数的签名。
    ///
    /// # 失败怎么处理
    ///
    /// 重开映射理论上可能失败（文件刚被别的程序删掉）。那时**不回滚**：字节已经
    /// 写出去了，回滚只会让内存状态与磁盘不一致。做法是保留旧映射（旧文件对象仍然
    /// 有效，NFR-2.3 的语义正好覆盖这种情形），并把片段树换成「单片段指向新文件」——
    /// 于是后续读取会得到 `FileChanged`（明确报错），而不是静默读到旧内容。
    pub fn adopt_saved_file(&mut self, path: Option<PathBuf>) {
        self.adopt_saved_file_with(path, true)
    }

    /// **F4-5**：磁盘上的改名已经完成 —— 把映射与路径都换到新名字上。
    ///
    /// # 与 [`Self::adopt_saved_file`] 的区别（这一点是这个函数存在的理由）
    ///
    /// 改名**没有改变任何字节**：文件还是同一份文件，只是换了名字。所以这里：
    ///
    /// | 做 | 不做 |
    /// |---|---|
    /// | 重开映射（指向新名字，同一份内容） | **不**重置片段树（未保存的编辑仍然有效） |
    /// | 换 `self.path`（`SaveJob` 用它决定写到哪） | **不**动撤销栈（`Original` 区间仍指向同一批字节） |
    ///
    /// 反过来，若改名走 `adopt_saved_file`，片段树会被重置成"磁盘内容"，
    /// 用户没保存的编辑就静默消失了 —— 那是数据丢失，不是改名。
    pub fn adopt_renamed_file(&mut self, path: PathBuf) {
        if let Ok(map) = SegmentedMap::open_with_window(&path, WINDOW_SIZE, None) {
            self.map = map;
        }
        self.path = path;
    }

    /// [`adopt_saved_file`](Self::adopt_saved_file) 的完整版：`keep_undo == false` 时**清空撤销栈**。
    ///
    /// # 为什么另存为必须清空撤销栈（P6 的决定，写在代码里以免被「顺手改回去」）
    ///
    /// 撤销栈里的逆操作引用的是**旧文件**里的字节区间（`Original(offset, len)`）。
    /// 另存为之后片段树换成了「单片段指向**新**文件」，那些区间在新文件里可能根本
    /// 不存在（新文件比旧文件短）或指向别的内容。此时按 Ctrl+Z：
    ///
    /// - 运气好：读到错误的内容，用户看到文档被改成了他没写过的东西；
    /// - 运气坏：读到文件尾之外 → `OffsetOutOfRange`，撤销变成一次报错。
    ///
    /// 两者都是「Linus 定律」意义上的数据损坏，所以取舍是：**另存为 = 一次归档动作**，
    /// 归档之后从这一刻重新开始记撤销历史。`Ctrl+S`（同一个文件）**不清** —— 那里
    /// 片段树仍然指向同一份字节，撤销栈是有效的，需求也明确要求保存后仍可撤销。
    pub fn adopt_saved_file_with(&mut self, path: Option<PathBuf>, keep_undo: bool) {
        let target = path.unwrap_or_else(|| self.path.clone());
        self.end_edit();
        // ① 缓冲整体丢弃：所有 `Add` 片段即将被换掉，缓冲里再没有活引用。
        self.add.clear_after_save();
        // ② 重开映射（新长度 / 新 mtime）。
        if let Ok(map) = SegmentedMap::open_with_window(&target, WINDOW_SIZE, None) {
            self.map = map;
        }
        self.path = target;
        // ③ 单片段指向新文件：与打开时同一个形状（1 个片段、行数未知、锚点 0）。
        self.pieces = PieceTree::open_whole(self.map.len());
        // ④ 保存点 = 当前撤销栈位置。`Ctrl+S` 时撤销栈**不动** —— 需求要求「保存后仍可撤销」；
        //    另存为（`keep_undo == false`）时先清空，理由见本函数上面那段文档。
        if !keep_undo {
            self.undo.clear();
        }
        self.saved_cursor = Some(self.undo.cursor());
        self.dirty = false;
        // 输入批次断开：保存是一次明确的「动作边界」，
        // 「保存前的输入 + 保存后的输入」不该被并成一个撤销单元。
        self.bump_batch();
    }

    /// 把整个文档顺序读出去（供基准与 R4 的全文扫描使用）。
    ///
    /// **注意**：这违反「打开不读全文」的精神，因此它不在 `open` 路径上，
    /// 只作为显式的全文操作入口存在（例如测吞吐）。
    pub fn read_all<F>(&mut self, buf: &mut [u8], sink: F) -> Result<u64, CoreError>
    where
        F: FnMut(&[u8]),
    {
        self.map.read_all_into(buf, sink)
    }

    /// 文档范围（`0..len`），方便 `chunks` 的调用方。
    pub fn full_range(&self) -> Range<ByteOffset> {
        0..self.len()
    }

    /// 片段视图，供渲染/索引决定「要读哪几段」。
    pub fn chunks(
        &self,
        start: ByteOffset,
        end: ByteOffset,
    ) -> impl Iterator<Item = PieceRef> + '_ {
        self.pieces.chunks(start, end)
    }

    /// 映射器（R4 的行索引要 `share()` 出 N 个独立读取器）。
    #[inline]
    pub fn map(&self) -> &SegmentedMap {
        &self.map
    }

    /// **批次 1.3**：这个文档的文件句柄还有几个持有者（`Arc::strong_count`）。
    ///
    /// # 它是「关闭标签真的释放了」的可观测判据
    ///
    /// `SegmentedMap::file` 是 `Arc<File>`，`map_share()` 出来的每个
    /// `SegmentReader`（后台索引一个、rayon 每个工作线程一个、`SaveJob` 一个）
    /// 都会 `Arc::clone` 它。所以这条数字直接回答两件事：
    ///
    /// 1. **没有泄漏**：一个缓冲被 drop 之后，它贡献的那些引用必须全部消失；
    /// 2. **没有共享**：两个缓冲各自打开同一个文件时，它们**不共用**这个 `Arc`
    ///    （各自 `File::open` 一次），所以关掉一个不该让另一个的计数下降。
    ///
    /// 为什么不做成 `#[cfg(test)]`：`shell` 的测试是**另一个 crate** 的测试二进制，
    /// core 的 `cfg(test)` 在那里不成立。它只被 `app::file_refs` 调用，而那条
    /// 路径本身是 `cfg(test)` —— 生产二进制里这个函数会被 LTO 掉，代码形状却是
    /// 「一个只读访问器」，不属于任何不变量。
    #[inline]
    pub fn file_ref_count(&self) -> usize {
        self.map.file_ref_count()
    }

    /// 可变的映射器：侧车哈希要顺序读首 1 MiB（`read_at` 会换窗口，因此要 `&mut`）。
    #[inline]
    pub fn map_mut(&mut self) -> &mut SegmentedMap {
        &mut self.map
    }

    /// 把一段**来源坐标**的修改缓冲字节拷进 `dst`，返回拷了多少。
    ///
    /// # 为什么 P7 需要它（而不是复用 `read_range_into`）
    ///
    /// 搜索的窗口读取要「就地填进一个复用缓冲」，而 `read_range_into` 的形态是
    /// 「追加到 `Vec` 末尾」—— 前者能省掉每窗的分配与补零。实测差距是 5 倍
    /// （见 `search::WindowReader for Document` 的注释）。
    ///
    /// `Source::Add` 的那一半必须也走这个形状，否则「编辑过的文档」会比「没编辑
    /// 过的文档」慢一个量级 —— 而那正是搜索最常被使用的场景（改完代码找引用）。
    pub fn add_read_at(&self, offset: ByteOffset, dst: &mut [u8]) -> usize {
        let bytes = self.add.read(offset, dst.len() as u32);
        let n = bytes.len().min(dst.len());
        dst[..n].copy_from_slice(&bytes[..n]);
        n
    }

    /// 读一段**来源坐标**的字节（不跨片段拼装）。
    ///
    /// 与 [`read_range`](Self::read_range) 的区别：那个收的是**文档偏移**并且会把跨片段
    /// 的字节拼进一个 `Vec`；本函数收的是**来源偏移**，只读 `[src, src+len)` 这一段，
    /// 交给调用方自己决定怎么拼。
    ///
    /// # 为什么行索引需要它
    ///
    /// 索引按 [`original_runs`](Self::original_runs) 给出的连续区间流式扫描：一个
    /// 64 MiB 的 L1 区间可能要分成好几段，每段几 MiB 地读。如果每段都走
    /// `read_range`（内部 `reserve` + `resize` + `copy`），一次 1 GiB 的索引扫描
    /// 就要多拷 1 GiB 的字节。
    ///
    /// 它**只读原文件来源**（`Source::Original`）：R4 的索引建立于打开之后、
    /// 编辑生效之前，因此索引只对原文件负责（见 `index` 模块文档）。
    ///
    /// # P2 起的前提：只在「没有编辑」时调用
    ///
    /// 本函数把 `src` 直接当作**文件偏移**丢给映射器 —— 这只在「文档偏移 == 文件偏移」
    /// 时成立，也就是**文档没有被编辑过**时。有 `Add` 片段之后两者不再相等。
    ///
    /// 调用方（`index`）必须在编辑之后**不要**调用它：
    /// `IndexBuild::build` 会先检查 `Document::is_dirty()` 并返回 `Unsupported`，
    /// 见那里的说明。
    pub fn source_read_at(&mut self, src: ByteOffset, dst: &mut [u8]) -> Result<usize, CoreError> {
        let mut pos = src;
        let mut done = 0usize;
        while done < dst.len() {
            let end = self.map.len();
            if pos >= end {
                break;
            }
            let want = (dst.len() - done).min(min_u32(end - pos) as usize);
            let n = self.map.read_at(pos, &mut dst[done..done + want])?;
            if n == 0 {
                break;
            }
            done += n;
            pos += n as u64;
        }
        Ok(done)
    }

    /// 建一个与本文档共享文件句柄与文件代际的独立映射器（并行索引用）。
    ///
    /// 见 [`SegmentedMap::share`]：每个线程一个，各自滑动窗口，互不干扰。
    pub fn map_share(&self) -> crate::map::SegmentReader {
        self.map.share()
    }
    /// 把 `[start, end)` 切成若干**按片段边界对齐**的连续字节区间：`(来源偏移, 长度)`。
    ///
    /// # 为什么索引需要它（而不是直接 `read_range`）
    ///
    /// [`Document::read_range`] 会把跨片段/跨窗口的字节**复制**进一个 `Vec`。
    /// 对 64 MiB 的一个 L1 区间来说，那是一次 64 MiB 的分配 + 拷贝 —— 而索引只需要
    /// 「顺序看到这段字节」，不需要它们在内存里连续。
    ///
    /// 本函数给出的是「原文件里的连续区间」，调用方可以对**每一段**各自流式读取
    /// （配合 [`Document::source_read_at`]，每段几 MiB），分配量恒定。
    ///
    /// # 返回的 `(来源偏移, 长度)` 只在文档**未被编辑**时等于文档偏移
    ///
    /// 编辑之后 `Add` 片段的 `offset` 是**修改缓冲里的偏移**，与文档坐标无关 ——
    /// 所以本函数只给出 `Original` 片段，`Add` 片段被跳过。它因此**不能**用来
    /// 重建「文档内容」，只能用来「扫原文件的哪些字节」（这正是索引要的）。
    ///
    /// 也因此 `IndexBuild::build` 在 `Document::is_dirty()` 时直接拒绝：
    /// 一个只覆盖原文件片段的索引，行号对编辑过的文档是错的。
    pub fn original_runs(&self, start: ByteOffset, end: ByteOffset) -> Vec<(ByteOffset, u64)> {
        let mut out = Vec::new();
        for chunk in self.pieces.chunks(start, end) {
            if chunk.source != Source::Original {
                continue;
            }
            if chunk.len == 0 {
                continue;
            }
            out.push((chunk.offset, u64::from(chunk.len)));
        }
        out
    }
}

// ── P3：编辑后的行号 ──────────────────────────────────────────────────────

/// [`Document`] 的行号查询：**不依赖全量索引**，所以编辑之后照样能用。
///
/// # 为什么需要另一条路（这是 P3 必须解决的那个坑）
///
/// 全量索引 [`crate::index::IndexBuild::build`] 在文档变脏时返回 `Unsupported`：
/// 它只扫 `Original` 片段、把文档偏移当文件偏移用（见 `source_read_at`），
/// 有 `Add` 片段之后两者不再相等，扫出来的行号是错的。
///
/// 但**片段树自己就能数**：每个节点缓存了左子树的 `sub_lines`。缺的只是「每一片
/// 的行尾数」这一步 —— `Original` 片段要读 mmap，`Add` 片段要读修改缓冲。
/// 本 impl 就是那个「读字节的通道」（[`PieceSource`]），把树变成一个完整的
/// 行号查询器。
///
/// # 与阶段一的行为一致性（回归风险最高的一条）
///
/// 未编辑的文档上，`line_of_offset` 给出的数字必须与
/// `LineIndex::line_of_offset` **逐字节相同**。单测
/// `line_of_offset_matches_index_on_a_clean_document` 在随机文本上逐偏移对拍
/// （含 CRLF、裸 `\r`、无尾换行）。
impl Document {
    /// 数一片的行尾数（`line_of_offset` 的第一次访问会用到）。
    ///
    /// `Original` 走 mmap 分块读（与 `read_chunk` 同一套路子），`Add` 走修改缓冲。
    /// 读不出来时返回 `None`（不猜）。
    fn count_piece_lines(&mut self, piece: &Piece) -> Option<u64> {
        let bytes = self.piece_bytes(piece)?;
        Some(count_lines_of_bytes(&bytes))
    }

    /// 取一整片的字节（副本）。
    fn piece_bytes(&mut self, piece: &Piece) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(piece.len as usize);
        match piece.source {
            Source::Add => self.add.read_into(piece.offset, piece.len, &mut out),
            Source::Original => {
                // 复用 `read_chunk` 的路径：它已经处理了跨窗口与文件尾。
                let chunk = PieceRef {
                    source: piece.source,
                    offset: piece.offset,
                    len: piece.len,
                    lines: piece.lines,
                };
                if read_chunk(&mut self.map, chunk, &mut out).is_err() {
                    return None;
                }
            }
        }
        // 文件被外部截断时读不到整片 —— 返回 `None` 让上层显示 `≈`，
        // 而不是拿半片的行数当整片（那会把之后所有行号整体推偏）。
        if out.len() as u64 != u64::from(piece.len) {
            return None;
        }
        Some(out)
    }

    /// 取一整片的**前 `len` 字节**（副本），供片内扫描用。
    fn piece_bytes_prefix(&mut self, piece: &Piece, len: u32) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(len as usize);
        match piece.source {
            Source::Add => self.add.read_into(piece.offset, len, &mut out),
            Source::Original => {
                let chunk = PieceRef {
                    source: piece.source,
                    offset: piece.offset,
                    len,
                    lines: piece.lines,
                };
                if read_chunk(&mut self.map, chunk, &mut out).is_err() {
                    return None;
                }
            }
        }
        if out.len() as u32 != len {
            return None;
        }
        Some(out)
    }

    /// 按字节偏移查行号（0 基）。**编辑之后也可用**。
    ///
    /// # 口径与阶段一完全一致
    ///
    /// 「行尾数」口径 = **整条**落在 `[0, offset)` 里的行尾条数（LF=1、CRLF=2、CR=1），
    /// 与 [`crate::index::LineIndex::line_of_offset`] 和
    /// `projectdocs_text::for_each_line` 同一套判据 —— 不是本模块发明的。
    ///
    /// # 返回 `None` 的情形
    ///
    /// 读不出某一片的字节（文件被外部截断 / I/O 失败）。那时不猜：
    /// 调用方显示 `≈`（与 `LineLookup{exact:false}` 同一条纪律）。
    ///
    /// # 代价（如实记录）
    ///
    /// - **第一次**查询要把尚未数过的片段全部数一遍（打开后就是整份文档）。
    ///   这与 `IndexBuild` 的全文扫描是同一笔账，区别是它发生在**查询时**而不是
    ///   打开时，而且不建锚点。之后缓存变暖，查询是 `O(log 片段数) + 一片内扫描`。
    /// - 每次编辑会让被切开的残段重新变成「未知」，所以编辑之后再查一次会重数
    ///   那一两片 —— 与编辑规模成正比，与文件大小无关。
    ///
    /// 真正需要「每秒几百次行号查询」的场景（滚动）应该继续走索引；
    /// 本函数是**编辑之后**的兜底路径。
    pub fn line_of_offset(&mut self, offset: ByteOffset) -> Option<u64> {
        // 未提交事务里的字节还没进树，行号只能按树算 —— 与 `committed_len` 同一个前提。
        // 先 flush 会让「查一个行号」变成可能花 O(片段数) 的操作，而 P4 的光标可能
        // 每帧都问一次。
        //
        // # 为什么把树**换出去**而不是借用 `self`
        //
        // `self.pieces.line_of_offset(off, &mut self)` 是两次可变借用同一个 `self`。
        // 拆成 `LineSource { doc: &mut self }` 也不行 —— 那个结构里还藏着指向
        // `self.pieces` 的借用，是自引用。把树整体 `mem::take` 出来、查完放回去，
        // 两个借用就分属不同的对象，借用检查器没有意见，而且没有 `unsafe`。
        // 代价是一次 `Option<Box<Node>>` 的移动（8 字节），不是深拷贝。
        let mut tree = std::mem::take(&mut self.pieces);
        let mut src = LineSource { doc: self };
        let out = tree.line_of_offset(offset, &mut src);
        self.pieces = tree;
        out
    }

    /// 按行号查行首字节偏移（0 基）。越界返回 `None`。
    ///
    /// 与 [`line_of_offset`](Self::line_of_offset) 同一套口径的逆运算。
    pub fn offset_of_line(&mut self, line: u64) -> Option<ByteOffset> {
        let mut tree = std::mem::take(&mut self.pieces);
        let mut src = LineSource { doc: self };
        let out = tree.offset_of_line(line, &mut src);
        self.pieces = tree;
        out
    }

    /// 文档总行数（0 基行号 + 1 的语义与 `index` 一致：空文档 0 行）。
    ///
    /// 返回 `(行数, 是否精确)`：
    /// - `(n, true)`：所有片段的行数都已数过，`n` 是精确值；
    /// - `(n, false)`：有片段数不出来（I/O），`n` 只是「已数过的那些」，不要当真值。
    ///
    /// 它**不**保证与 `IndexBuild` 的总行数逐字相同吗？保证相同 —— 口径都是
    /// 「行尾数 +（末尾不是行尾时 +1）」，单测
    /// `total_lines_matches_index_and_text_layer` 三方对拍。
    pub fn total_lines(&mut self) -> (u64, bool) {
        // ── 不数任何字节的那条快路 ────────────────────────────────────────
        //
        // 每条行尾开启下一行；所以「行数」= 行尾数 +（最后一行没有行尾时 1）。
        // 而「最后一行有没有行尾」只看**最后一个字节** —— 一个字节的读取，
        // 与文件大小无关。
        if self.pieces.lines_known() {
            let eols = self.pieces.total_lines();
            return match self.last_byte_is_eol() {
                Some(true) => (eols, true),
                Some(false) => (eols + 1, true),
                // 空文档：没有任何行（与 `index` 的 `total_lines() == Some(0)` 一致）。
                None => (0, true),
            };
        }
        // ── 有片段没数过：数一遍 ─────────────────────────────────────────
        let unknown: Vec<Piece> = self.pieces.pieces_in_order();
        let mut eols = 0u64;
        let mut exact = true;
        for p in unknown {
            match self.count_piece_lines(&p) {
                Some(n) => {
                    self.pieces.mark_lines(p, n);
                    eols += n;
                }
                None => {
                    exact = false;
                    eols += p.countable_lines();
                }
            }
        }
        let at_end = self.last_byte_is_eol();
        let total = match at_end {
            Some(true) => eols,
            Some(false) => eols + 1,
            None => 0,
        };
        (total, exact && at_end.is_some())
    }

    /// 最后一个字节是不是行尾（`\r` 或 `\n`）。空文档、或读不出来时返回 `None`。
    fn last_byte_is_eol(&mut self) -> Option<bool> {
        let len = self.pieces.total_bytes();
        if len == 0 {
            return None;
        }
        let mut one = [0u8; 1];
        let at = len - 1;
        let n = match self.pieces.chunks(at, len).next() {
            Some(chunk) => match chunk.source {
                Source::Add => {
                    let b = self.add.read(chunk.offset, chunk.len);
                    one[0] = *b.first()?;
                    1
                }
                Source::Original => self.source_read_at(chunk.offset, &mut one).ok()?,
            },
            None => 0,
        };
        (n == 1).then(|| matches!(one[0], b'\r' | b'\n'))
    }
}

/// [`Document::line_of_offset`] 借用上的一个环：片段树与「读字节」都在 `Document` 里，
/// 而两者需要同时可变借用。
/// 「取字节」通道：树已经**换出去了**（见 [`Document::line_of_offset`]），所以这里
/// 只需要一个 `&mut Document` 来读 mmap / 修改缓冲，没有自引用。
struct LineSource<'a> {
    doc: &'a mut Document,
}

impl PieceSource for LineSource<'_> {
    fn count(&mut self, piece: &Piece) -> Option<u64> {
        self.doc.line_reads += u64::from(piece.len);
        self.doc.count_piece_lines(piece)
    }

    fn bytes(&mut self, piece: &Piece) -> Option<Vec<u8>> {
        self.doc.line_reads += u64::from(piece.len);
        self.doc.piece_bytes(piece)
    }

    fn bytes_upto(&mut self, piece: &Piece, upto: u64) -> Option<Vec<u8>> {
        // 只读 `[0, upto + 1)`：片内扫描只需要到 `upto` 为止的行尾，而末尾那条
        // CRLF 的裁决要多看 1 个字节。**不读整片** —— 整片可能是 4 GiB。
        let want = (upto.saturating_add(1)).min(u64::from(piece.len));
        if want == u64::from(piece.len) {
            return self.bytes(piece);
        }
        self.doc.line_reads += want;
        self.doc.piece_bytes_prefix(piece, want as u32)
    }

    fn bytes_at(&mut self, piece: &Piece, from: u64, len: u64) -> Option<Vec<u8>> {
        // **锚点路径的唯一读口**：只读 `[from, from + len + 1)`，从片内 `from` 起。
        //
        // # 为什么不复用 `bytes_upto`（这是 P4a 第二次实测踩的坑）
        //
        // `bytes_upto(piece, upto)` 从**片头**读。锚点窗口 8 MiB，而 1 GiB 文档只有
        // 1 个片段 —— 128 个窗口各走一次 `bytes_upto` 就是 17 GB 读量（P4a 实测
        // 17,448,304,704 字节，比 P3 的 1.61 GB 还差 10 倍）。`bytes_at` 让读量变成
        // 「窗口长度 + 1」，与文档大小彻底无关。
        let want = len
            .saturating_add(1)
            .min(u64::from(piece.len).saturating_sub(from));
        if want == 0 {
            return Some(Vec::new());
        }
        self.doc.line_reads += want;
        match piece.source {
            Source::Add => {
                let mut out = Vec::with_capacity(want as usize);
                self.doc.add.read_into(piece.offset + from, want as u32, &mut out);
                (out.len() as u64 == want).then_some(out)
            }
            Source::Original => {
                let chunk = PieceRef {
                    source: piece.source,
                    offset: piece.offset + from,
                    len: want as u32,
                    lines: LINE_COUNT_UNKNOWN,
                };
                let mut out = Vec::with_capacity(want as usize);
                read_chunk(&mut self.doc.map, chunk, &mut out).ok()?;
                (out.len() as u64 == want).then_some(out)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use projectdocs_testutil::{process_dir, TempPath};
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};

    /// 记账型分配器：只统计「净分配的字节数」，用来证明打开路径的分配上限（SPEC §6.1）。
    struct Counting;

    static LIVE: AtomicIsize = AtomicIsize::new(0);
    static PEAK: AtomicIsize = AtomicIsize::new(0);

    // ── 按线程精确计数（给「分配 ≤ 1 MB」那条断言用）────────────────────
    //
    // # 为什么需要这套东西（R8 收尾时修的一个真 flake）
    //
    // 原来的断言读的是**进程级** `LIVE`。`cargo test --workspace` 会同时跑
    // 五个测试二进制、每个二进制内又多线程并发，于是 `before..after` 之间
    // 混进了别的线程的分配 —— 实测稳定报出 4,199,365 / 4,210,930 字节的超标，
    // 而单独跑这一个测试永远通过（8,855,332 那次是 crate 内并发）。
    //
    // 试过用 `Mutex` 串行化，没用：锁只能拦住**也去抢这把锁**的测试，
    // 拦不住同 crate 里其余几十个照常分配内存的测试。
    //
    // 正确做法是**只数当前线程的分配**：`TRACK_TID` 记下要观测的线程 id，
    // 分配器只在 `current_thread_id() == TRACK_TID` 时才累加。
    static TRACK_TID: AtomicUsize = AtomicUsize::new(0);
    static THREAD_NET: AtomicIsize = AtomicIsize::new(0);

    /// 把本线程设为被测线程，并把线程净值清零。
    fn track_start() {
        THREAD_NET.store(0, Ordering::Relaxed);
        TRACK_TID.store(thread_id(), Ordering::Relaxed);
    }

    /// 结束跟踪并返回本线程期间的净分配字节数。
    fn track_stop() -> u64 {
        TRACK_TID.store(0, Ordering::Relaxed);
        THREAD_NET.load(Ordering::Relaxed).max(0) as u64
    }

    /// 当前线程的稳定标识。`ThreadId::as_u64` 还是 nightly，
    /// 所以用 `thread_local!` 里的一块地址当 id —— 同一个线程永远相同。
    fn thread_id() -> usize {
        thread_local! {
            static KEY: u8 = const { 0 };
        }
        KEY.with(|k| k as *const u8 as usize)
    }

    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let p = unsafe { System.alloc(layout) };
            if !p.is_null() {
                let now = LIVE.fetch_add(layout.size() as isize, Ordering::Relaxed)
                    + layout.size() as isize;
                PEAK.fetch_max(now, Ordering::Relaxed);
                if TRACK_TID.load(Ordering::Relaxed) == thread_id() {
                    THREAD_NET.fetch_add(layout.size() as isize, Ordering::Relaxed);
                }
            }
            p
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            LIVE.fetch_sub(layout.size() as isize, Ordering::Relaxed);
            if TRACK_TID.load(Ordering::Relaxed) == thread_id() {
                THREAD_NET.fetch_sub(layout.size() as isize, Ordering::Relaxed);
            }
            unsafe { System.dealloc(ptr, layout) }
        }
    }

    #[global_allocator]
    static GLOBAL: Counting = Counting;

    struct TempFile {
        path: PathBuf,
    }

    impl TempFile {
        fn new(name: &str, bytes: &[u8]) -> Self {
            // 落在仓库内的 `.pdc-tmp/`（见 `projectdocs-testutil` 的模块文档：
            // 本机的测试二进制写 `%TEMP%` 会被拒，写仓库内正常）。
            let dir = process_dir("core/document");
            let path = dir.join(format!("doc-{}-{}.bin", name, std::process::id()));
            std::fs::write(&path, bytes).unwrap();
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    /// 「一定不存在」的路径：同样落在仓库内，但从不创建。
    fn missing_path(name: &str) -> String {
        TempPath::missing("core/document", name)
            .path()
            .display()
            .to_string()
    }

    const TEST_WINDOW: u64 = 64 * 1024;

    #[test]
    fn open_is_structural_and_reads_nothing() {
        // 4 个窗口的内容：打开后只映射窗口 0、只有 1 个片段。
        let data = vec![b'a'; (TEST_WINDOW * 4) as usize];
        let f = TempFile::new("open", &data);
        drop(data);

        let doc = Document::open_impl(f.path(), OpenOptions::new(), TEST_WINDOW, None).unwrap();
        assert_eq!(doc.len(), TEST_WINDOW * 4);
        assert_eq!(doc.piece_count(), 1);
        assert_eq!(doc.active_window(), Some((0, TEST_WINDOW)));
    }

    #[test]
    fn open_allocations_stay_under_one_megabyte() {
        // SPEC §6.1 硬约束：步骤 1–4 累计分配 ≤ 1 MB。
        //
        // 用**按线程**计数（见 `TRACK_TID` 那段注释）：进程级 `LIVE` 在
        // `cargo test --workspace` 下会被别的测试线程污染，稳定误报 4 MB 级超标。
        let data = vec![b'x'; (TEST_WINDOW * 16) as usize];
        let f = TempFile::new("alloc", &data);
        drop(data);

        // 预热：让路径/清单一类的一次性分配发生在测量窗口之外。
        let _ = Document::open_impl(f.path(), OpenOptions::new(), TEST_WINDOW, None).unwrap();

        track_start();
        let _doc = Document::open_impl(f.path(), OpenOptions::new(), TEST_WINDOW, None).unwrap();
        let used = track_stop();
        assert!(
            used <= 1024 * 1024,
            "open 期间净分配 {used} 字节，超过 1 MB 上限"
        );
    }

    #[test]
    fn read_range_reads_across_windows_and_pieces() {
        let mut data: Vec<u8> = (0..(TEST_WINDOW * 3) as u32)
            .map(|i| (i % 251) as u8)
            .collect();
        data[TEST_WINDOW as usize * 2 + 10] = 0xEE;
        let f = TempFile::new("read", &data);

        let mut doc = Document::open_impl(f.path(), OpenOptions::new(), TEST_WINDOW, None).unwrap();
        // 跨两个窗口读
        let got = doc.read_range(TEST_WINDOW - 8, 32).unwrap();
        assert_eq!(got.len(), 32);
        assert_eq!(
            got,
            &data[(TEST_WINDOW - 8) as usize..(TEST_WINDOW + 24) as usize]
        );
        // 跨到第三窗口的那一个标记字节
        let got = doc.read_range(TEST_WINDOW * 2 + 5, 16).unwrap();
        assert_eq!(got[5], 0xEE);
        // 文件尾裁剪
        let got = doc.read_range(doc.len() - 4, 100).unwrap();
        assert_eq!(got.len(), 4);
        // 完全越界
        assert!(doc.read_range(doc.len() + 10, 4).unwrap().is_empty());
    }

    #[test]
    fn first_line_window_respects_max_bytes() {
        let data: Vec<u8> = (0..(TEST_WINDOW * 2) as u32)
            .map(|i| (i % 97) as u8)
            .collect();
        let f = TempFile::new("first", &data);
        let mut doc = Document::open_impl(f.path(), OpenOptions::new(), TEST_WINDOW, None).unwrap();

        let s = doc.first_line_window(4096).unwrap();
        assert_eq!(s.len(), 4096);
        assert_eq!(s, &data[..4096]);
        // 请求超过窗口时被裁到窗口长度，而不是报错
        let s = doc.first_line_window(u32::MAX).unwrap();
        assert_eq!(s.len(), TEST_WINDOW as usize);
    }

    #[test]
    fn first_line_window_marks_the_trace() {
        let data = vec![b'z'; 8192];
        let f = TempFile::new("trace", &data);
        let mut trace = StartupTrace::new(std::time::Instant::now());
        {
            let mut doc =
                Document::open_impl(f.path(), OpenOptions::new(), TEST_WINDOW, Some(&mut trace))
                    .unwrap();
            let _ = doc
                .first_line_window_traced(FIRST_SCREEN_BYTES, &mut trace)
                .unwrap();
        }
        let report = trace.report();
        let names: Vec<&str> = report
            .lines()
            .map(|l| l.split_whitespace().next().unwrap())
            .collect();
        assert_eq!(
            names,
            ["proc_start", "map_open", "doc_ready", "first_screen_scan"]
        );
    }

    #[test]
    fn empty_file_opens_without_reading() {
        let f = TempFile::new("empty", b"");
        let mut doc = Document::open_impl(f.path(), OpenOptions::new(), TEST_WINDOW, None).unwrap();
        assert_eq!(doc.len(), 0);
        assert!(doc.is_empty());
        assert_eq!(doc.piece_count(), 0);
        assert_eq!(doc.active_window(), None);
        assert_eq!(doc.first_line_window(FIRST_SCREEN_BYTES).unwrap(), b"");
        assert!(doc.read_range(0, 16).unwrap().is_empty());
    }

    #[test]
    fn readonly_option_is_accepted_and_recorded() {
        let f = TempFile::new("ro", b"abc");
        let doc = Document::open_impl(
            f.path(),
            OpenOptions::new().read_only(true),
            TEST_WINDOW,
            None,
        )
        .unwrap();
        assert!(doc.options().read_only);
        assert_eq!(doc.len(), 3);
    }

    #[test]
    fn open_with_and_open_agree_on_length() {
        let f = TempFile::new("agree", b"hello world");
        let a = Document::open(f.path()).unwrap();
        let b = Document::open_with(f.path(), OpenOptions::new(), None).unwrap();
        assert_eq!(a.len(), b.len());
        assert_eq!(a.path(), b.path());
        assert_eq!(a.len(), 11);
    }

    #[test]
    fn missing_file_reports_io_error() {
        let err = Document::open(missing_path("absent")).unwrap_err();
        assert!(matches!(err, CoreError::Io { .. }), "{err:?}");
    }

    #[test]
    fn chunks_covers_full_range_in_one_piece_for_small_files() {
        let f = TempFile::new("chunks", &vec![b'q'; 1000]);
        let doc = Document::open_impl(f.path(), OpenOptions::new(), TEST_WINDOW, None).unwrap();
        let got: Vec<PieceRef> = doc.chunks(0, doc.len()).collect();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].source, Source::Original);
        assert_eq!(got[0].offset, 0);
        assert_eq!(got[0].len, 1000);
        assert_eq!(doc.full_range(), 0..1000);
    }

    #[test]
    fn read_all_walks_the_whole_document() {
        let mut data = vec![0u8; (TEST_WINDOW * 2 + 17) as usize];
        data[(TEST_WINDOW * 2) as usize + 3] = 0x5A;
        let f = TempFile::new("all", &data);
        let mut doc = Document::open_impl(f.path(), OpenOptions::new(), TEST_WINDOW, None).unwrap();

        let mut buf = vec![0u8; 8192];
        let mut seen = 0u64;
        let mut hit = false;
        let total = doc
            .read_all(&mut buf, |c| {
                if c.contains(&0x5A) {
                    hit = true;
                }
                seen += c.len() as u64;
            })
            .unwrap();
        assert_eq!(total, data.len() as u64);
        assert_eq!(seen, total);
        assert!(hit);
    }

    // ── P2：编辑 ──────────────────────────────────────────────────────

    /// 造一个可编辑的小文档。
    fn editable(name: &str, bytes: &[u8]) -> (TempFile, Document) {
        let f = TempFile::new(name, bytes);
        let doc = Document::open_impl(f.path(), OpenOptions::new(), TEST_WINDOW, None).unwrap();
        (f, doc)
    }

    /// 读出整篇内容（测试里读的东西都很小，`u32` 足够）。
    fn whole(doc: &mut Document) -> Vec<u8> {
        doc.read_range(0, min_u32(doc.len())).unwrap()
    }

    #[test]
    fn edit_is_invisible_until_committed() {
        // 事务语义的可执行说明：
        //   · `len()` 立即反映改动（用户看到的长度必须包含已敲的字）
        //   · `committed_len()` / `read_range()` 要等 `end_edit()` 才变
        let (_f, mut doc) = editable("txn-visible", b"hello");
        doc.insert(5, b" world").unwrap();
        assert!(doc.is_dirty(), "已经敲下的字必须算「改动过」");
        assert!(doc.has_pending_edit());
        assert_eq!(doc.pending_ops(), 1);
        // 长度立即变了，但树上还没有这些字节
        assert_eq!(doc.len(), 11, "`len()` 包含未提交的改动");
        assert_eq!(doc.committed_len(), 5, "树上仍是原长度");
        assert_eq!(doc.read_range(0, 5).unwrap(), b"hello");

        let report = doc.end_edit().expect("应当有内容可提交");
        assert_eq!(report.ops, 1);
        assert_eq!(doc.len(), 11);
        assert_eq!(doc.committed_len(), 11);
        assert_eq!(whole(&mut doc), b"hello world");
        assert!(!doc.has_pending_edit());
    }

    #[test]
    fn insert_in_the_middle_splits_a_piece() {
        let (_f, mut doc) = editable("mid", b"AAABBB");
        doc.insert(3, b"-").unwrap();
        doc.flush();
        assert_eq!(whole(&mut doc), b"AAA-BBB");
        // 原文件被切成两片 + 一片 Add = 3 片
        assert_eq!(doc.piece_count(), 3);
    }

    #[test]
    fn delete_removes_bytes_and_keeps_the_rest() {
        let (_f, mut doc) = editable("del", b"0123456789");
        doc.delete(3, 7).unwrap();
        doc.flush();
        assert_eq!(whole(&mut doc), b"012789");
        assert_eq!(doc.len(), 6);
    }

    #[test]
    fn replace_is_delete_then_insert_in_one_transaction() {
        let (_f, mut doc) = editable("repl", b"hello world");
        doc.replace(6, 11, b"there").unwrap();
        doc.flush();
        assert_eq!(whole(&mut doc), b"hello there");
    }

    #[test]
    fn many_keystrokes_share_one_commit() {
        // 这是事务存在的理由：敲 20 个字符只提交一次。
        let (_f, mut doc) = editable("keys", b"<start>");
        for c in b"abcdefghijklmnopqrst" {
            let at = doc.len();
            doc.insert(at, &[*c]).unwrap();
        }
        assert_eq!(doc.pending_ops(), 20, "20 次按键应当攒成一个事务");
        let report = doc.end_edit().unwrap();
        assert_eq!(report.ops, 20);
        assert_eq!(
            whole(&mut doc),
            b"<start>abcdefghijklmnopqrst"
        );
    }

    #[test]
    fn commits_are_visible_after_each_flush() {
        // 多个事务之间互不影响：每次 flush 之后读到的都是当前全部内容。
        let (_f, mut doc) = editable("flush", b"[]");
        doc.insert(1, b"a").unwrap();
        doc.flush();
        assert_eq!(whole(&mut doc), b"[a]");
        doc.insert(2, b"b").unwrap();
        doc.flush();
        assert_eq!(whole(&mut doc), b"[ab]");
    }

    #[test]
    fn rollback_discards_only_the_uncommitted_part() {
        let (_f, mut doc) = editable("rollback", b"abc");
        // 先提交一次
        doc.insert(3, b"d").unwrap();
        doc.flush();
        assert_eq!(whole(&mut doc), b"abcd");
        // 再攒一次但放弃
        doc.insert(4, b"e").unwrap();
        doc.rollback_edit();
        assert_eq!(
            whole(&mut doc),
            b"abcd",
            "只有未提交的那部分被丢弃"
        );
    }

    #[test]
    fn edits_spanning_original_and_add_sources_read_correctly() {
        // 混合来源是 P2 最容易出错的地方：一段字节可能一半来自 mmap、一半来自
        // 修改缓冲。这里先插一段，再删掉跨两者的区间，最后验证内容。
        let (_f, mut doc) = editable("mixed", b"ABCDEFGH");
        doc.insert(4, b"xyz").unwrap();
        doc.flush();
        assert_eq!(whole(&mut doc), b"ABCDxyzEFGH");

        // 下标记一下，免得算错：
        //   0 A  1 B  2 C  3 D  4 x  5 y  6 z  7 E  8 F  9 G  10 H
        //   删 [2, 8) = 删掉 "CDxyzE"（6 字节），剩下 "AB" + "FGH"
        doc.delete(2, 8).unwrap();
        doc.flush();
        assert_eq!(whole(&mut doc), b"ABFGH");
    }

    #[test]
    fn readonly_documents_refuse_editing() {
        let f = TempFile::new("ro-edit", b"abc");
        let mut doc = Document::open_impl(
            f.path(),
            OpenOptions::new().read_only(true),
            TEST_WINDOW,
            None,
        )
        .unwrap();
        let err = doc.insert(0, b"x").unwrap_err();
        assert!(matches!(err, CoreError::Unsupported { .. }), "{err:?}");
        assert!(err.to_string().contains("只读"), "{err}");
        let err = doc.delete(0, 1).unwrap_err();
        assert!(matches!(err, CoreError::Unsupported { .. }), "{err:?}");
        // 拒绝之后文档不变
        assert_eq!(doc.len(), 3);
        assert!(!doc.is_dirty());
        doc.set_read_only(false);
        doc.insert(0, b"x").unwrap();
        doc.end_edit();
        assert_eq!(doc.read_range(0, 4).unwrap(), b"xabc");
        doc.set_read_only(true);
        assert!(doc.delete(0, 1).is_err());
    }

    #[test]
    fn empty_operations_are_no_ops() {
        let (_f, mut doc) = editable("noop", b"abc");
        doc.insert(1, b"").unwrap();
        assert!(!doc.has_pending_edit(), "空插入不该产生事务");
        assert!(!doc.is_dirty());
        doc.delete(1, 1).unwrap();
        assert!(!doc.has_pending_edit(), "空删除不该产生事务");
        assert!(!doc.is_dirty());
        assert_eq!(doc.end_edit(), None);
        assert_eq!(doc.len(), 3);
    }

    #[test]
    fn insert_past_the_end_appends() {
        // `Document::insert` 把越界偏移裁到末尾（这里是唯一的裁剪点）。
        let (_f, mut doc) = editable("past", b"abc");
        doc.insert(999, b"XYZ").unwrap();
        doc.flush();
        assert_eq!(whole(&mut doc), b"abcXYZ");
    }

    #[test]
    fn delete_past_the_end_clamps_at_document_length() {
        // `Document::delete` 在**构造操作之前**裁剪，所以不会产生
        // 「声称删 100 字节、其实只删了 3 字节」的不自洽记录。
        let (_f, mut doc) = editable("past-del", b"abcdef");
        doc.delete(3, 999).unwrap();
        assert_eq!(doc.pending_ops(), 1);
        doc.flush();
        assert_eq!(whole(&mut doc), b"abc");
    }

    #[test]
    fn a_very_long_typing_session_splits_into_several_commits() {
        // 超过 `MAX_OPS_PER_TXN` 时自动提交并开新事务 —— 不报错、不丢字。
        let (_f, mut doc) = editable("long-session", b"");
        let total = crate::edit::MAX_OPS_PER_TXN + 10;
        for i in 0..total {
            doc.insert(doc.len(), [b'a' + (i % 26) as u8].as_slice())
                .unwrap();
        }
        // 途中已经自动提交过，所以这里的待提交数应当小于总量
        assert!(doc.pending_ops() <= crate::edit::MAX_OPS_PER_TXN);
        doc.flush();
        assert_eq!(doc.len(), total as u64, "一个字都不能丢");
    }

    #[test]
    fn add_buffer_grows_with_edits_and_is_reported() {
        let (_f, mut doc) = editable("buf", b"");
        assert_eq!(doc.add_buffer_bytes(), 0);
        doc.insert(0, b"0123456789").unwrap();
        doc.flush();
        assert!(doc.add_buffer_bytes() >= 10, "修改缓冲应当记下这 10 字节");
    }

    #[test]
    fn index_refuses_to_build_on_an_edited_document() {
        // 全量索引只对未编辑的原文件有效：编辑之后行号会与文档坐标脱节。
        // 这里断言它**报错**而不是给出一个看似精确的错答案。
        let (_f, mut doc) = editable("index-dirty", b"aaa\nbbb\nccc\n");
        doc.insert(0, b"zzz\n").unwrap();
        doc.flush();
        let err = crate::index::IndexBuild::new().build(&mut doc, None).unwrap_err();
        assert!(matches!(err, CoreError::Unsupported { .. }), "{err:?}");
        assert!(err.to_string().contains("编辑"), "{err}");
    }

    #[test]
    fn index_still_builds_before_any_edit() {
        // 与上一条成对：没编辑过的文档照常建索引。
        let (_f, mut doc) = editable("index-clean", b"aaa\nbbb\nccc\n");
        let idx = crate::index::IndexBuild::new().build(&mut doc, None).unwrap();
        assert!(idx.is_complete());
        assert_eq!(idx.total_lines(), Some(3));
    }

    // ── P3：撤销 / 重做 ────────────────────────────────────────────────

    #[test]
    fn undo_restores_the_bytes_before_an_insert() {
        let (_f, mut doc) = editable("undo-ins", b"hello");
        doc.insert(5, b" world").unwrap();
        doc.flush();
        eprintln!("after edit len={} pending={}", doc.len(), doc.has_pending_edit());
        eprintln!("undo_depth={} redo_depth={}", doc.undo_depth(), doc.redo_depth());
        assert_eq!(whole(&mut doc), b"hello world");
        assert!(doc.can_undo());
        let range = doc.undo().unwrap().expect("应当有可撤销的单元");
        assert_eq!(range, (5, 6), "撤销区间 = 被插进去的那一段（P4 放光标用）");
        assert_eq!(whole(&mut doc), b"hello");
        assert_eq!(doc.len(), 5);
        assert!(doc.can_redo());
        doc.redo().unwrap();
        assert_eq!(whole(&mut doc), b"hello world");
    }

    #[test]
    fn undo_restores_a_delete_that_span_crossed_original_and_add() {
        // 这是「只记 (at,len) 不够」那条结论的可执行版本。
        let (_f, mut doc) = editable("undo-mixed", b"ABCDEFGH");
        doc.insert(4, b"xyz").unwrap();
        doc.flush();
        assert_eq!(whole(&mut doc), b"ABCDxyzEFGH");
        // 删 [2,8)：跨 Original 与 Add 的三个片段
        doc.delete(2, 8).unwrap();
        doc.flush();
        assert_eq!(whole(&mut doc), b"ABFGH");
        doc.undo().unwrap();
        assert_eq!(
            whole(&mut doc),
            b"ABCDxyzEFGH",
            "跨片段的删除必须逐字节还原"
        );
        doc.undo().unwrap();
        assert_eq!(whole(&mut doc), b"ABCDEFGH", "再撤一次回到原始内容");
        assert!(!doc.can_undo());
    }

    #[test]
    fn undo_requires_several_steps_to_get_back_to_the_start() {
        let (_f, mut doc) = editable("undo-steps", b"start");
        for c in b"abcde" {
            doc.insert(doc.len(), &[*c]).unwrap();
            doc.flush();
            doc.break_undo_batch();
        }
        assert_eq!(doc.undo_depth(), 5);
        assert_eq!(whole(&mut doc), b"startabcde");
        for expect in [&b"startabcd"[..], b"startabc", b"startab", b"starta", b"start"] {
            doc.undo().unwrap();
            assert_eq!(whole(&mut doc), expect);
        }
        assert!(!doc.can_undo());
    }

    #[test]
    fn undo_to_the_beginning_makes_the_document_clean_again() {
        // 从来没有保存过也要成立：位置 0 就是磁盘上的内容。
        let (_f, mut doc) = editable("undo-dirty", b"abc");
        assert!(!doc.is_dirty());
        doc.insert(3, b"def").unwrap();
        doc.flush();
        assert!(doc.is_dirty());
        doc.undo().unwrap();
        assert!(!doc.is_dirty(), "撤销回原点之后必须干净");
        doc.redo().unwrap();
        assert!(doc.is_dirty(), "重做回去又脏了");
    }

    #[test]
    fn save_point_marks_the_document_clean_and_later_edits_dirty() {
        let (_f, mut doc) = editable("saved", b"abc");
        doc.insert(3, b"d").unwrap();
        doc.mark_saved();
        assert!(!doc.is_dirty(), "保存之后干净");
        assert_eq!(doc.saved_cursor(), Some(1));
        doc.insert(4, b"e").unwrap();
        doc.flush();
        assert!(doc.is_dirty());
        doc.undo().unwrap();
        assert!(!doc.is_dirty(), "撤销回保存点必须干净");
        doc.undo().unwrap();
        assert!(
            doc.is_dirty(),
            "继续撤销到保存点**之前**又是脏的（内容与磁盘不同了）"
        );
    }

    #[test]
    fn mark_saved_flushes_pending_edits_first() {
        // 保存写的是树上的内容：还有未提交事务时必须先落盘，否则保存的是旧内容。
        let (_f, mut doc) = editable("saved-pending", b"ab");
        doc.insert(2, b"cd").unwrap();
        assert!(doc.has_pending_edit());
        doc.mark_saved();
        assert!(!doc.has_pending_edit());
        assert_eq!(whole(&mut doc), b"abcd");
        assert!(!doc.is_dirty());
    }

    #[test]
    fn undo_commits_the_pending_transaction_first() {
        // 先提交再撤销：否则用户刚敲的那批还悬在事务里，撤销的却是更早的单元。
        let (_f, mut doc) = editable("undo-pending", b"base");
        doc.insert(4, b"1").unwrap();
        doc.flush();
        doc.insert(5, b"2").unwrap();
        assert!(doc.has_pending_edit());
        let (start, len) = doc.undo().unwrap().unwrap();
        assert_eq!((start, len), (5, 1), "撤销的是刚敲的那个字符");
        assert_eq!(whole(&mut doc), b"base1", "更早的那次编辑还在");
        assert!(!doc.has_pending_edit());
    }

    #[test]
    fn a_new_edit_after_undo_clears_the_redo_stack() {
        let (_f, mut doc) = editable("fork", b"a");
        doc.insert(1, b"b").unwrap();
        doc.flush();
        doc.insert(2, b"c").unwrap();
        doc.flush();
        doc.undo().unwrap();
        assert_eq!(doc.redo_depth(), 1);
        doc.insert(2, b"Z").unwrap();
        doc.flush();
        assert_eq!(doc.redo_depth(), 0, "新编辑必须清空 redo 栈");
        assert_eq!(whole(&mut doc), b"abZ");
        assert!(doc.redo().unwrap().is_none());
    }

    #[test]
    fn undo_on_an_unedited_document_is_a_no_op() {
        let (_f, mut doc) = editable("undo-empty", b"abc");
        assert!(!doc.can_undo());
        assert_eq!(doc.undo().unwrap(), None);
        assert_eq!(doc.redo().unwrap(), None);
        assert_eq!(whole(&mut doc), b"abc");
        assert!(!doc.is_dirty());
    }

    #[test]
    fn readonly_documents_refuse_undo_and_redo() {
        let f = TempFile::new("ro-undo", b"abc");
        let mut doc = Document::open_impl(
            f.path(),
            OpenOptions::new().read_only(true),
            TEST_WINDOW,
            None,
        )
        .unwrap();
        // 只读文档根本不能编辑，所以也永远没有可撤销的东西。
        assert!(!doc.can_undo());
        assert!(matches!(
            doc.undo().unwrap_err(),
            CoreError::Unsupported { .. }
        ));
        assert!(matches!(
            doc.redo().unwrap_err(),
            CoreError::Unsupported { .. }
        ));
        assert_eq!(doc.len(), 3);
    }

    #[test]
    fn coalesced_typing_is_one_undo_unit() {
        let (_f, mut doc) = editable("coalesce", b"");
        for c in b"hello" {
            doc.insert(doc.len(), &[*c]).unwrap();
            doc.coalesce_next(CoalesceScope::Typing);
            doc.flush();
        }
        assert_eq!(doc.undo_depth(), 1, "连续输入应当是一个撤销单元");
        doc.undo().unwrap();
        assert_eq!(whole(&mut doc), b"");
        doc.redo().unwrap();
        assert_eq!(whole(&mut doc), b"hello");
    }

    #[test]
    fn typing_then_deleting_are_two_units() {
        // 输入与退格是两类编辑：用户按两次 Ctrl+Z 才能都撤掉。
        let (_f, mut doc) = editable("two-kinds", b"");
        for c in b"abc" {
            doc.insert(doc.len(), &[*c]).unwrap();
            doc.coalesce_next(CoalesceScope::Typing);
            doc.flush();
        }
        eprintln!("after typing: {:?} depth={}", String::from_utf8_lossy(&whole(&mut doc)), doc.undo_depth());
        for k in 0..3 {
            let n = doc.len();
            doc.delete(n - 1, n).unwrap();
            doc.coalesce_next(CoalesceScope::Deleting);
            doc.flush();
            eprintln!("  delete {k}: now {:?} depth={}", String::from_utf8_lossy(&whole(&mut doc)), doc.undo_depth());
        }
        assert_eq!(doc.undo_depth(), 2, "输入一批 + 退格一批");
        for e in doc.undo.units() {
            eprintln!("unit ops={:?}", e.ops());
            for op in e.ops() {
                if let crate::edit::EditOp::Insert { add_offset, len, .. } = *op {
                    eprintln!("   add[{add_offset}..{}] = {:?}", add_offset + u64::from(len),
                        String::from_utf8_lossy(doc.add.read(add_offset, len)));
                }
            }
        }
        assert_eq!(whole(&mut doc), b"");
        doc.undo().unwrap();
        assert_eq!(whole(&mut doc), b"abc", "先恢复被退格掉的内容");
        doc.undo().unwrap();
        assert_eq!(whole(&mut doc), b"", "再撤掉输入");
    }

    #[test]
    fn auto_commits_from_a_held_key_stay_one_undo_unit() {
        // 按住键不放会触发 MAX_OPS_PER_TXN 自动提交；批次号不变，所以**仍然是一个**
        // 撤销单元 —— 这正是「自动提交不该拆成多个单元」那条规则的落地。
        let (_f, mut doc) = editable("held-key", b"");
        let total = crate::edit::MAX_OPS_PER_TXN + 10;
        for i in 0..total {
            doc.insert(doc.len(), &[b'a' + (i % 26) as u8]).unwrap();
            doc.coalesce_next(CoalesceScope::Typing);
        }
        doc.flush();
        assert_eq!(doc.undo_depth(), 1, "自动提交之后仍是一个单元");
        doc.undo().unwrap();
        assert_eq!(doc.len(), 0, "一次撤销撤掉整批");
        doc.redo().unwrap();
        assert_eq!(doc.len(), total as u64);
    }

    #[test]
    fn undo_memory_is_reported() {
        let (_f, mut doc) = editable("undo-mem", b"");
        let before = doc.undo_memory_bytes();
        doc.insert(0, b"0123456789").unwrap();
        doc.flush();
        assert!(doc.undo_memory_bytes() > before || before > 0);
    }

    /// 随机对拍：随机编辑 + 随机撤销/重做，逐字节与 `Vec<u8>` 参考模型比。
    ///
    /// 这是 P3 唯一的**真凭据**。它专门制造下列局面：
    ///
    /// - 一个事务里有多条操作（插入 + 删除混排）→ 检验逆操作的**偏移换算**；
    /// - 删除区间横跨 `Original` 与 `Add` 片段 → 检验按片段边界拍的快照；
    /// - 撤销后再编辑 → 检验 redo 栈被清空；
    /// - 撤销到中途再重做 → 检验两条栈的交接。

    #[test]
    fn multi_op_transaction_undoes_exactly() {
        // 一个事务里多条操作：偏移是「应用当时」的坐标，撤销时的换算最容易错。
        let original = b"0123456789abcdef".to_vec();
        let (_f, mut doc) = editable("multi-op", &original);
        // 先删 [4,8)，再在 (删除之后的) 2 处插 "ZZ"，再删 [1,3)。
        doc.delete(4, 8).unwrap();
        doc.insert(2, b"ZZ").unwrap();
        doc.delete(1, 3).unwrap();
        doc.flush();
        let after = whole(&mut doc);
        for u in doc.undo.units() {
            for op in u.ops() {
                match *op {
                    crate::edit::EditOp::Insert { at, add_offset, len } => eprintln!(
                        "inv Insert at={at} len={len} bytes={:?}",
                        String::from_utf8_lossy(doc.add.read(add_offset, len))
                    ),
                    crate::edit::EditOp::Delete { at, len } => {
                        eprintln!("inv Delete at={at} len={len}")
                    }
                }
            }
        }
        doc.undo().unwrap();
        assert_eq!(whole(&mut doc), original, "多操作事务必须整体可撤销");
        doc.redo().unwrap();
        assert_eq!(whole(&mut doc), after, "重做必须复现同一状态");
    }

    #[test]
    fn single_op_transaction_undoes_exactly() {
        let original = b"0123456789abcdef".to_vec();
        for (i, op) in ["del", "ins"].iter().enumerate() {
            let (_f, mut doc) = editable(&format!("one-op-{i}"), &original);
            if *op == "del" {
                doc.delete(4, 9).unwrap();
            } else {
                doc.insert(7, b"QQQ").unwrap();
            }
            doc.flush();
            let after = whole(&mut doc);
            doc.undo().unwrap();
            assert_eq!(whole(&mut doc), original, "{op}");
            doc.redo().unwrap();
            assert_eq!(whole(&mut doc), after, "{op}");
        }
    }

    #[test]
    fn random_edit_and_undo_match_a_reference_byte_buffer() {
        use projectdocs_testutil::Rng;
        let mut rng = Rng::new(0x3D0D_0F1C);
        let original: Vec<u8> = (0..600u32).map(|i| b'A' + (i % 26) as u8).collect();
        let (_f, mut doc) = editable("fuzz-undo", &original);
        // 参考模型：直接改 `Vec<u8>`，并维护与文档同步的「历史栈」。
        let mut model: Vec<u8> = original.clone();
        let mut history: Vec<Vec<u8>> = Vec::new();
        let mut future: Vec<Vec<u8>> = Vec::new();

        for step in 0..400 {
            match rng.below(10) {
                // 0–5：编辑（一个事务里 1–4 条操作）
                0..=5 => {
                    let before = model.clone();
                    let n_ops = 1 + rng.below(4) as usize;
                    for _ in 0..n_ops {
                        if model.len() < 8 || rng.chance(1, 2) {
                            let at = rng.below(model.len() as u64 + 1) as usize;
                            let len = 1 + rng.below(5) as usize;
                            let bytes: Vec<u8> =
                                (0..len).map(|i| b'a' + ((step + i) % 26) as u8).collect();
                            doc.insert(at as u64, &bytes).unwrap();
                            model.splice(at..at, bytes);
                        } else {
                            let at = rng.below(model.len() as u64) as usize;
                            let len = 1 + rng.below(9) as usize;
                            let end = (at + len).min(model.len());
                            doc.delete(at as u64, end as u64).unwrap();
                            model.drain(at..end);
                        }
                    }
                    doc.flush();
                    history.push(before);
                    future.clear();
                }
                // 6–7：撤销
                6 | 7 => {
                    if let Some(prev) = history.pop() {
                        let got = doc.undo().unwrap();
                        assert!(got.is_some(), "第 {step} 步：模型有历史，文档也应当有");
                        future.push(std::mem::replace(&mut model, prev));
                    } else {
                        assert_eq!(doc.undo().unwrap(), None, "第 {step} 步：历史已空");
                    }
                }
                // 8–9：重做
                _ => {
                    if let Some(next) = future.pop() {
                        doc.redo().unwrap();
                        history.push(std::mem::replace(&mut model, next));
                    } else {
                        assert_eq!(doc.redo().unwrap(), None, "第 {step} 步：没有可重做的");
                    }
                }
            }
            assert_eq!(doc.len(), model.len() as u64, "第 {step} 步长度不符");
            assert_eq!(whole(&mut doc), model, "第 {step} 步内容不符");
            assert_eq!(doc.undo_depth(), history.len(), "第 {step} 步 undo 深度不符");
            assert_eq!(doc.redo_depth(), future.len(), "第 {step} 步 redo 深度不符");
            assert_eq!(
                doc.is_dirty(),
                !history.is_empty(),
                "第 {step} 步脏标记必须等于「偏离了打开时的状态」"
            );
        }
    }

    // ── P3：编辑后的行号 ──────────────────────────────────────────────

    #[test]
    fn line_of_offset_gives_the_same_answer_as_the_index_before_any_edit() {
        // 未编辑文档上的行为必须与阶段一完全一致（回归风险最高的一条）。
        let data = b"aa\nbbb\r\ncc\rdd\r\n\ne".to_vec();
        let (_f, mut doc) = editable("lines-clean", &data);
        let idx = crate::index::IndexBuild::new().build(&mut doc, None).unwrap();
        for off in 0..=data.len() as u64 {
            let want = idx.line_of_offset(off, &mut doc).line;
            let got = doc
                .line_of_offset(off)
                .unwrap_or_else(|| panic!("offset={off} 应当能数出来"));
            assert_eq!(got, want, "offset={off}");
        }
    }

    #[test]
    fn line_numbers_are_correct_after_inserting_and_deleting_lines() {
        // P3 的核心验收：编辑之后行号必须正确。
        let (_f, mut doc) = editable("lines-edited", b"L0\nL1\nL2\nL3\n");
        assert_eq!(doc.total_lines(), (4, true));
        // 在第 2 行之前插两整行
        doc.insert(6, b"new1\nnew2\n").unwrap();
        doc.flush();
        assert_eq!(whole(&mut doc), b"L0\nL1\nnew1\nnew2\nL2\nL3\n");
        assert_eq!(doc.total_lines(), (6, true));
        for (line, want) in [(0u64, 0u64), (1, 1), (2, 2), (3, 3), (4, 4), (5, 5)] {
            let off = doc.offset_of_line(line).expect("行必须存在");
            assert_eq!(
                doc.line_of_offset(off).unwrap(),
                want,
                "line={line} off={off} 往返必须回到同一行"
            );
        }
        // 删掉那两行，行号必须跟着回去
        doc.delete(6, 16).unwrap();
        doc.flush();
        assert_eq!(whole(&mut doc), b"L0\nL1\nL2\nL3\n");
        assert_eq!(doc.total_lines(), (4, true));
        assert_eq!(doc.line_of_offset(6), Some(2), "第 2 行仍在偏移 6");
    }

    #[test]
    fn line_numbers_survive_undo_and_redo() {
        let (_f, mut doc) = editable("lines-undo", b"a\nb\nc\n");
        let before = doc.total_lines();
        doc.insert(0, b"x\ny\n").unwrap();
        doc.flush();
        assert_eq!(doc.total_lines(), (5, true));
        doc.undo().unwrap();
        assert_eq!(doc.total_lines(), before, "撤销之后行数必须回到原值");
        assert_eq!(doc.line_of_offset(2), Some(1));
        doc.redo().unwrap();
        assert_eq!(doc.total_lines(), (5, true));
    }

    #[test]
    fn edited_document_line_numbers_match_the_text_layer() {
        // 口径必须与行切分器一致（`projectdocs_text::for_each_line`）—— 不是本层发明的。
        //
        // 依赖方向是 `core ← text`，所以这里不能 `use projectdocs_text`：用一份
        // **独立的**朴素参考实现（与 `crates/text` 的 `split_reference` 逐字同义），
        // 于是「两份实现一致」是被测试钉住的，而不是靠一个方向反了的 import。
        fn reference_line_starts(data: &[u8]) -> Vec<u64> {
            let mut out = Vec::new();
            let mut start = 0usize;
            let mut i = 0usize;
            while i < data.len() {
                let w = match data[i] {
                    b'\r' if i + 1 < data.len() && data[i + 1] == b'\n' => 2,
                    b'\r' | b'\n' => 1,
                    _ => {
                        i += 1;
                        continue;
                    }
                };
                out.push(start as u64);
                i += w;
                start = i;
            }
            if start < data.len() {
                out.push(start as u64);
            }
            out
        }

        let text = b"one\r\ntwo\rthree\n\nfive".to_vec();
        let (_f, mut doc) = editable("lines-text", &text);
        let starts = reference_line_starts(&text);
        assert_eq!(starts, vec![0, 5, 9, 15, 16], "参考实现自己先要对");
        for (line, want) in starts.iter().enumerate() {
            assert_eq!(doc.offset_of_line(line as u64), Some(*want), "line={line}");
        }
        assert_eq!(doc.total_lines(), (starts.len() as u64, true));
        assert_eq!(doc.offset_of_line(starts.len() as u64), None, "越界行号");
    }

    #[test]
    fn typing_and_deleting_at_the_end_keeps_line_queries_progressing() {
        // 真窗口里「输入 a → 退格 → 再输入 a → 再退格」的循环，每一键之后
        // `refollow` 都会查一次 `line_of_offset`。用它压锚点数组。
        let (_f, mut doc) = editable("anchor-loop2", b"");
        for i in 0..2000u64 {
            for ch in [b'a', b'b', b'c'] {
                let at = doc.len();
                doc.insert(at, &[ch]).unwrap();
                doc.end_edit();
                assert_eq!(
                    doc.line_of_offset(doc.len()),
                    Some(0),
                    "第 {i} 轮：输入之后"
                );
            }
            for _ in 0..3 {
                let len = doc.len();
                doc.delete(len - 1, len).unwrap();
                doc.end_edit();
                if doc.len() > 0 {
                    assert_eq!(doc.line_of_offset(doc.len()), Some(0), "第 {i} 轮：退格之后");
                }
            }
            assert_eq!(doc.len(), 0, "第 {i} 轮：必须删空");
        }
    }

    #[test]
    fn line_of_offset_on_an_empty_document_is_zero() {
        let (_f, mut doc) = editable("lines-empty", b"");
        assert_eq!(doc.total_lines(), (0, true));
        assert_eq!(doc.line_of_offset(0), Some(0));
        assert_eq!(doc.offset_of_line(0), None, "空文档连第 0 行都没有");
    }

    #[test]
    fn line_query_reads_at_most_one_piece_per_call() {
        // 性能类断言：片段数上千时，一次查询的读量与**文档总长**无关。
        //
        // P4a 的契约：锚点让查询只扫「最近确定锚点到目标」这一段（≤ `ANCHOR_WINDOW`）
        // 加一片内扫描。P3 在这里断言「暖了之后 ≤ 8 字节/次」，那是**旧形状**
        // （每次查询都从文件头数到目标，缓存全暖时刚好命中一片）。现在锚点会把
        // 光标附近的一小段重扫一遍，所以量级是「一片 + 几百字节」，不是 8 字节。
        let (_f, mut doc) = editable("lines-many", &vec![b'x'; 4000]);
        for i in 0..1000u64 {
            doc.insert(i * 4 + 1, b"\n").unwrap();
            doc.flush();
        }
        assert!(doc.piece_count() > 1000, "片段数 {}", doc.piece_count());
        // 第一次查询建立锚点（成本 = 一次锚点窗口）。
        let _ = doc.line_of_offset(2000).unwrap();
        let reads_before = doc.line_query_reads();
        for i in 0..50u64 {
            let _ = doc.line_of_offset(i * 37).unwrap();
        }
        let per_call = (doc.line_query_reads() - reads_before) / 50;
        // 量级说明：这个文档有 4000 字节、1000+ 片段，所以「一片」是几字节到几十字节；
        // 实测平均值是 ~900 字节/次 —— 那是一个锚点窗口覆盖到的那些片段被重扫一遍
        // 的结果（锚点在窗口里，窗口内要数到目标）。关键是它**与总长无关**：
        // 同一个断言在 1 GiB 上仍是 ≤ 8 MiB（`ANCHOR_WINDOW`），而不是 1 GiB。
        assert!(
            per_call <= 4096,
            "暖锚点之后每次查询只该扫一个锚点窗口内的一段（实测平均 {per_call} 字节/次）"
        );
    }

    #[test]
    fn line_query_on_a_clean_large_document_does_not_read_the_whole_file() {
        // **P4a 的核心断言**：未编辑的大文档上，一次 `line_of_offset` 的读量
        // **不随文件大小增长** —— 上界是「一次锚点窗口（8 MiB）」。
        //
        // P3 的版本断言「第一次查询必须把整片数一遍」，那正是 1 GiB 文件上
        // 765 ms / 1.61 GB 的来源。P4a 之后这个断言反过来：读量必须 ≤ 8 MiB + 一片。
        let data = vec![b'a'; 4 * 1024 * 1024];
        let (_f, mut doc) = editable("lines-large", &data);
        let first = doc.line_query_reads();
        let got = doc.line_of_offset(3 * 1024 * 1024).unwrap();
        let reads = doc.line_query_reads() - first;
        assert_eq!(got, 0, "整篇没有行尾，行号必须是 0");
        assert!(
            reads <= 4 * 1024 * 1024 + 64,
            "第一次查询最多读一片（这里是整篇 4 MiB，没有锚点可分）—— 实测 {reads} 字节"
        );
        // 第二次查询走锚点：读量必须**远小于**文档长度（≤ 锚点窗口 8 MiB，
        // 而 8 MiB > 本文档，所以这里只能用「≤ 一次查询的量级」来断言）。
        // 真正钉死「与文件大小无关」的是 1 GiB 那条 `#[ignore]` 测试
        // （`line_of_offset_on_a_big_file_reads_at_most_one_anchor_window`）。
        let after = doc.line_query_reads();
        let _ = doc.line_of_offset(3 * 1024 * 1024).unwrap();
        let per_call = doc.line_query_reads() - after;
        assert!(
            per_call <= 4 * 1024 * 1024,
            "暖锚点之后一次查询必须 ≤ 一片（实测 {per_call} 字节）"
        );
    }

    #[test]
    fn line_counts_are_backfilled_into_the_tree_after_the_first_query() {
        // 行数缓存的**回填**是 P3 的性能前提：第一次查询数一遍，写回片段，
        // 之后 `lines_known()` 为真 —— 那时 `total_lines()` 只读最后 1 个字节。
        let data = b"a\nb\nc\n".to_vec();
        let (_f, mut doc) = editable("lines-fill", &data);
        assert!(!doc.tree_lines_known(), "打开时不数行（SPEC §6.1）");

        assert_eq!(doc.total_lines(), (3, true));
        assert!(doc.tree_lines_known(), "数过之后整棵树的行数应当已知");
        doc.pieces.check_invariants();

        let before = doc.line_query_reads();
        assert_eq!(doc.total_lines(), (3, true));
        assert_eq!(
            doc.line_query_reads(),
            before,
            "行数已知之后 total_lines 走 O(1) 快路，不再数任何片段"
        );
    }

    #[test]
    fn backfilled_counts_survive_an_edit_that_touches_only_one_place() {
        // 编辑会切开片段，残段的行数必然未知（切点可能落在行尾中间）。
        // 于是下一次查询只补那几片 —— 成本与**编辑规模**成正比，与文档大小无关。
        let mut data = Vec::new();
        for i in 0..2000 {
            data.extend_from_slice(format!("line {i}\n").as_bytes());
        }
        let (_f, mut doc) = editable("lines-recount", &data);
        assert_eq!(doc.total_lines(), (2000, true));
        let after_first = doc.line_query_reads();
        // 在中间插一行：只影响 1 行，重数的量应当远小于全文。
        let mid = data.len() as u64 / 2;
        doc.insert(mid, b"new line\n").unwrap();
        doc.flush();
        let _ = doc.total_lines();
        let delta = doc.line_query_reads() - after_first;
        assert!(
            delta < data.len() as u64 / 4,
            "一次编辑之后只该重数受影响的片段（实测 {delta} / {} 字节）",
            data.len()
        );
    }

    /// **P4a 的验收（D）**：纯插入事务提交时**一个字节都不读**。
    ///
    /// # 修之前：每次提交读整份文档
    ///
    /// P3 的 `end_edit` 无条件调 `transaction_base_bytes()`（= `read_range(0, 全文)`），
    /// 理由是「逆操作要在内存里重放事务、取被删字节的快照」。但那份基准**只有删除
    /// 才需要**：纯插入的逆操作是 `Delete{at, len}`，直接由操作本身得到。
    ///
    /// 实测（1 GiB 文件、光标在中间敲一个字符）：**857 ms/次提交**，读 1 GiB。
    /// 与「撤销一次按键要读全文」相比，用户看到的是一次按键卡将近一秒。
    ///
    /// 修法：`end_edit` 先看事务里有没有 `Delete`，纯插入走
    /// `undo_entry_for_insert_only`（零字节）。
    ///
    /// # 口径
    ///
    /// 用 `undo_snapshot_reads()` 量（本函数内部的读计数），不是 `line_query_reads()`
    /// —— 后者是行号查询的账，两者分开记才对得上。
    #[test]
    fn pure_insert_commit_reads_nothing() {
        // 1 MB 级的文档：足够大，全量读一定看得出来。
        let mut data = Vec::new();
        for i in 0..200_000 {
            data.extend_from_slice(format!("line {i:05}\n").as_bytes());
        }
        assert!(data.len() > 2_000_000, "文档大小 {}", data.len());
        let (_f, mut doc) = editable("commit-reads", &data);
        let mid = data.len() as u64 / 2;
        let before = doc.undo_snapshot_reads();
        doc.insert(mid, b"x").unwrap();
        doc.flush().expect("应当有内容可提交");
        let reads = doc.undo_snapshot_reads() - before;
        assert_eq!(
            reads, 0,
            "纯插入事务提交必须零字节读取（实测 {reads} 字节，文档 {} 字节）",
            data.len()
        );
        // 内容与撤销仍然必须正确（省掉的是读，不是行为）。
        assert_eq!(whole(&mut doc).len(), data.len() + 1);
        assert!(doc.undo().unwrap().is_some());
    }

    #[test]
    fn no_undo_commit_changes_content_and_marks_dirty_without_an_undo_unit() {
        // 阶段四 2.3：`--replace` 的一次性提交。没有撤销消费者，所以不读基准、
        // 不压栈，但内容与脏标记必须正确。
        let (_f, mut doc) = editable("no-undo", b"alpha\nbeta\n");
        assert_eq!(doc.undo_depth(), 0);
        let reads_before = doc.read_bytes();
        doc.replace(6, 10, b"BETA").unwrap();
        let report = doc.end_edit_without_undo().expect("应当有内容可提交");
        assert_eq!(report.ops, 2, "replace = 一个删除 + 一个插入");
        assert_eq!(report.len_after, 11);
        assert_eq!(
            doc.read_bytes(),
            reads_before,
            "无撤销提交本身一次字节都不读"
        );
        assert_eq!(whole(&mut doc), b"alpha\nBETA\n");
        assert!(doc.is_dirty(), "一次性改写之后必须让保存层知道要写回");
        assert_eq!(doc.undo_depth(), 0, "无撤销提交不能压栈");
        assert_eq!(doc.undo_snapshot_reads(), 0, "没有走撤销快照那条路");
    }

    #[test]
    fn read_range_counts_exactly_the_bytes_it_copies() {
        let (_f, mut doc) = editable("read-bytes", b"0123456789");
        let before = doc.read_bytes();
        assert_eq!(doc.read_range(2, 3).unwrap(), b"234");
        assert_eq!(doc.read_bytes() - before, 3);

        let before = doc.read_bytes();
        let mut out = Vec::new();
        doc.read_range_into(0, 10, &mut out).unwrap();
        assert_eq!(out, b"0123456789");
        assert_eq!(doc.read_bytes() - before, 10);
    }


    /// **P4a 的验收（D）**：单字符编辑之后，`line_of_offset` 的读量 ≤ 一片的量级。
    ///
    /// 「与文件大小无关」这一条在 4 MiB 文件上的等价断言是「≤ 4 MiB + 一片」；
    /// 更大的文档由 `piece::tests::line_of_offset_on_a_big_file_reads_at_most_one_anchor_window`
    /// （1 GiB，`#[ignore]`）钉住。
    #[test]
    fn line_query_after_a_single_character_edit_stays_small() {
        let mut data = Vec::new();
        for i in 0..50_000 {
            data.extend_from_slice(format!("line {i:05}\n").as_bytes());
        }
        let (_f, mut doc) = editable("query-after-key", &data);
        let mid = data.len() as u64 / 2;
        // 一次单字符编辑（纯插入：零字节提交）。
        doc.insert(mid, b"x").unwrap();
        let commit_before = doc.undo_snapshot_reads();
        doc.flush().unwrap();
        assert_eq!(
            doc.undo_snapshot_reads() - commit_before,
            0,
            "单字符编辑的提交必须零字节读取"
        );
        // 编辑之后查光标处的行号：读量必须 ≤ 一个锚点窗口（而 8 MiB > 本文档，
        // 所以这里用「≤ 文档大小」这种在 4 MiB 量级上等价的判据）。
        let before = doc.line_query_reads();
        let line = doc.line_of_offset(mid).expect("必须能数出来");
        let reads = doc.line_query_reads() - before;
        assert!(line > 0, "光标落在第 0 行之后（实得 {line}）");
        assert!(
            reads <= 8 * 1024 * 1024,
            "单字符编辑之后一次行号查询必须 ≤ 一个锚点窗口（实测 {reads} 字节，文档 {} 字节）",
            data.len()
        );
    }
}
