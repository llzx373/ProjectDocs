//! 撤销 / 重做栈（SPEC FR-2.2）。
//!
//! # 撤销单元 = 一个已提交的事务（这条决定了整个模块的形状）
//!
//! P2 已经把「用户的一次输入批次」切成了一个 [`crate::edit::EditTransaction`]
//! （见 `edit` 的模块文档）。P3 **不引入第二套分组逻辑**：栈里存的就是「事务里那串
//! `EditOp` 的逆操作」，压栈的时机是 [`crate::document::Document::end_edit`] 真正
//! 提交的那一刻。
//!
//! # 逆操作怎么表示（本模块最重要的一个取舍）
//!
//! | 操作 | 逆操作 | 为什么 |
//! |---|---|---|
//! | `Insert { at, add_offset, len }` | `Delete { at, len }` | 那 `len` 字节还在 `AddBuffer` 里，删掉就回到原状 |
//! | `Delete { at, len }` | **若干条** `Insert` | 被删的字节可能横跨多个片段（`Original` 与 `Add` 都有），一个 `(at, len)` 说不清「从哪个来源的哪个偏移取回」 |
//!
//! ## 被否决的方案一：只记 `(at, len)`
//!
//! 这是 P2 在 [`EditOp::Delete`] 的文档里留下的设想（「撤销时重新引用同一区间即可」）。
//! 它在「删的是一整片、且那片恰好完整留在原地」时成立，但**插入会把它打破**：
//!
//! ```text
//! 原文件 "ABCDEFGH"
//! ① 在 4 处插 "xyz"  → "ABCDxyzEFGH"
//! ② 删 [2, 8)（跨 Original 与 Add，共 6 字节）
//! ```
//!
//! 撤销第 ② 步时，被删的 `CDxyzE` 分散在**三片**里（`Original[2,4)`、`Add[0,3)`、
//! `Original[4,5)`）。只记 `(2, 6)` 无法回答「从哪取回这 6 个字节」—— 它们在任何一个
//! 来源里都**不是连续存在**的。这一条有单测 `undo_of_a_delete_across_original_and_add`。
//!
//! ## 被否决的方案二：撤销时把被删内容拷进 `AddBuffer`
//!
//! 这个方案是**正确**的（把 `CDxyzE` 追加进修改缓冲得到一段连续新区间，逆操作就是
//! 一条 `Insert`），但它付了一份本可省掉的**字节副本**：删 100 MB 就多占 100 MB 修改
//! 缓冲，而 NFR-1.8 对内存是有账的。而且它必须发生在删除**之后**（此时才轮得到撤销），
//! 于是「撤销」这个读动作变成了一次写动作。
//!
//! ## 采用的方案：删除时按片段边界拍快照
//!
//! `AddBuffer` **只追加不覆写**（见 [`crate::addbuf`] 的模块文档），所以「被删区间在
//! 删除那一刻的每一片」此后**永远有效**。于是删除时把这次删除切过的每一片记成一条
//! [`RemovedSpan`]（来源 + 来源偏移 + 长度），撤销时按顺序折成**若干条 `Insert`**
//! 引用回同一批区间 —— **零拷贝**。
//!
//! 代价只有元数据：一次删除多存几片（`RemovedSpan` 24 字节）。这与 P1 选片段树的理由
//! 是同一个：**引用不可变来源**比复制字节便宜，而「只追加」本来就是为撤销准备的。
//!
//! ## 被否决的方案三：把快照推迟到撤销那一刻
//!
//! 「等到真要撤销时再去树上找那几片」不成立：那时它们**已经被删掉了**，树上只剩删除
//! 后的样子，信息已经丢失。必须在删除**发生之前**拍。
//!
//! # 一个撤销单元 = 一次树操作
//!
//! [`UndoStack::pop_undo`] 交出的是一整段 `Vec<EditOp>`，由 `Document` 交给同一条
//! [`crate::edit::apply_ops`] 事务路径一次性落到树上。**绝不逐条改树** —— 那会把 P2
//! 刚还掉的 `O(n·k)` 债重新借回来（见 `edit` 模块文档的实测数字）。
//!
//! # 分组：同类连续编辑合并，与 `MAX_OPS_PER_TXN` 自动提交如何共存
//!
//! 用户敲 30 个字符不该是 30 次撤销。分组是**显式**的，由调用方声明：
//!
//! ```text
//! doc.insert(a, b"x")?;  doc.coalesce_next(CoalesceScope::Typing);
//! doc.insert(b, b"y")?;  doc.coalesce_next(CoalesceScope::Typing);
//! doc.end_edit();        // → 两次事务合成 **一个** 撤销单元
//! ```
//!
//! 合并键在**压栈时**算：栈顶单元的键 == 新单元的键 → 并入栈顶，否则新开单元。
//! 默认（没声明 `coalesce_next`）的键是 `None`，于是**每个事务都是独立单元** ——
//! 保守的默认：粘贴一次、撤销一次。
//!
//! 键里带一个**批次编号**（[`crate::document::Document`] 维护，`break_undo_batch`
//! 把它 +1），这就是「自动提交不变成多个撤销单元」的确定性规则：
//!
//! | 情形 | 单元数 |
//! |---|---|
//! | 敲 5000 个字符（途中 `MAX_OPS_PER_TXN` 自动提交过一次） | **1** |
//! | 中间挪了光标（`break_undo_batch`） | 2 |
//! | 中间撤销过一次 | 2（撤销之后再输入属于**新**批次） |
//! | 先输入、再按退格（同属 `Typing`，同批次） | 1 |
//! | 先输入、再换个位置输入但忘了 `coalesce_next` | 2（默认不合并） |
//!
//! # 保存点
//!
//! 撤销栈只负责**报出它现在的位置**（[`UndoStack::cursor`]）；「与保存时那个位置比」
//! 由 `Document` 做（`Document::saved_cursor`）。于是「撤销回到未修改状态时
//! `is_dirty()` 必须回到 `false`」是一句比较，而不是一次内容比对。
//!
//! # 只读文档
//!
//! `--readonly` 文档的 `undo()` / `redo()` **拒绝**（`Unsupported`），而不是静默
//! no-op：`Ctrl+Z` 是用户认为「我刚才那下生效了」的动作，静默吞掉比报错更坏。
//! 与 P2 的 `insert`/`delete` 在只读文档上同样报错是同一条纪律。只读文档永远不会有
//! 撤销单元（它的编辑在 `Document::insert` 就被拒了），所以 `can_undo()` 恒为 `false`。

use crate::edit::EditOp;
use crate::ids::ByteOffset;
use crate::piece::{Piece, Source};

/// 一次删除切过的**一片**被删字节：`Source` 里的 `[offset, offset + len)`。
///
/// 它能成立的前提是 `AddBuffer` 只追加不覆写 —— 旧区间永远有效，撤销直接引用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemovedSpan {
    /// 字节来自哪里。
    pub source: Source,
    /// 在来源中的起始偏移。
    pub offset: ByteOffset,
    /// 长度。
    pub len: u32,
}

/// 编辑类别：**只有类别相同的相邻编辑才会并成一个撤销单元**。
///
/// 为什么用一个枚举而不是让调用方随便传字符串：类别是撤销体验的契约，
/// 它决定了用户按几次 `Ctrl+Z` 才能回到某个状态。散落的字符串会让「连续输入」
/// 与「连续退格」被误认为同一类（并成一段之后，用户按一次 Ctrl+Z 就同时撤掉了
/// 输入与退格，那不是他想要的）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoalesceScope {
    /// 连续输入字符 / 粘贴。
    Typing,
    /// 连续删除（退格、Delete）。
    Deleting,
    /// **P7**：「替换全部」那一批。
    ///
    /// # 为什么需要它（而不是复用 `Typing`）
    ///
    /// `search::replace_all` 会把 N 处替换记进**一个**事务；它要的是「这一批是
    /// 一个撤销单元」这个结论，而不是「与前后输入合并」。用一个独立类别有三个好处：
    ///
    /// 1. **不可能与打字合并**：用户「替换全部 → 立刻打字 → Ctrl+Z」应当只撤掉
    ///    刚打的字，而不是把整次替换一起撤掉（替换 1000 处不是「一个字符」）；
    /// 2. **语义在类型上可见**：读 `coalesce_next(CoalesceScope::Replacing)` 的人
    ///    立刻知道这是批量替换，不必去猜为什么「替换」用了 `Typing`；
    /// 3. 撤销栈的合并键多了第三种取值，**不需要**改合并算法 —— 合并键本来就只比
    ///    `(类别, 批次)`。
    Replacing,
}

impl CoalesceScope {
    /// 撤销栈内部使用的稳定标识。
    #[inline]
    const fn tag(self) -> &'static str {
        match self {
            Self::Typing => "typing",
            Self::Deleting => "deleting",
            Self::Replacing => "replacing",
        }
    }
}

/// 合并键：两个撤销单元的键相等才允许并成一个。
///
/// `scope` 是编辑类别（`None` = 不可合并），`batch` 是输入批次编号。**两个字段都相等**
/// 才合并 —— 只比 `scope` 会把「上次输入、中间插了一段别的东西、这次又输入」串成一段，
/// 于是中间那段编辑被吞掉。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CoalesceKey {
    scope: &'static str,
    batch: u64,
}

/// 一次事务的逆操作 + 这次撤销涉及的区间。
///
/// # 重做用的是**原始操作**，不是逆操作
///
/// 撤销单元里同时存两串：
///
/// | 字段 | 内容 | 谁用 |
/// |---|---|---|
/// | `undo_ops` | 逆操作（按应用顺序） | [`UndoStack::pop_undo`] |
/// | `entry_ops` | **原始**事务操作（按应用顺序） | [`UndoStack::pop_redo`] |
///
/// 只有逆操作是不够的：重做要重新执行「用户当时做的那些事」。把逆操作当重做用
/// 是**第一版写错的地方** —— 撤销一个 `Insert` 之后重做会再执行一次 `Delete`，
/// 于是 `apply_ops` 的越界断言当场抓住它（`删除区间 [5,11) 越界`），
/// 被 `undo_restores_the_bytes_before_an_insert` 抓出来。
///
/// 存两串的代价是每个单元多一份 `EditOp`（24 字节/条），换来的是「重做」不需要
/// 在撤销时反向推导一遍（那样还得再存一次原操作，或者依赖「撤销之后树的样子」，
/// 而那是不可靠的）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoEntry {
    /// 逆操作（撤销用）。
    undo_ops: Vec<EditOp>,
    /// 原始操作（重做用）。
    entry_ops: Vec<EditOp>,
    range_start: ByteOffset,
    range_len: u64,
}

impl UndoEntry {
    /// 由一串逆操作与区间直接构造（`Document` 用；`ops` 必须已按应用顺序排好）。
    ///
    /// `entry_ops` 为空表示「这个单元不能重做」—— 只有显式的 [`UndoEntry::with_entry_ops`]
    /// 才会填上原始操作。`Document` 总是填，所以正经路径都能重做。
    pub fn from_ops(ops: Vec<EditOp>, range_start: ByteOffset, range_len: u64) -> Self {
        Self {
            undo_ops: ops,
            entry_ops: Vec::new(),
            range_start,
            range_len,
        }
    }

    /// 带上原始操作（重做用）。返回 `self` 以便链式构造。
    pub fn with_entry_ops(mut self, ops: Vec<EditOp>) -> Self {
        self.entry_ops = ops;
        self
    }

    /// 撤销用的逆操作（**按数组顺序应用**）。
    #[inline]
    pub fn ops(&self) -> &[EditOp] {
        &self.undo_ops
    }

    /// 重做用的原始操作（**按数组顺序应用**）。为空表示不可重做。
    #[inline]
    pub fn redo_ops(&self) -> &[EditOp] {
        &self.entry_ops
    }

    /// 这次撤销涉及的区间 `[start, start + len)`（撤销**之前**的文档坐标）。
    ///
    /// # P4 光标的用法
    ///
    /// 撤销之后把光标放在 `start` 即可落回「上次改动的地方」。一次事务里改了几处时
    /// 返回的是它们的**最小覆盖**（见 [`span_of`]）—— 光标落在覆盖区间的起点，
    /// 而不是「随便挑一处」。
    #[inline]
    pub fn range(&self) -> (ByteOffset, u64) {
        (self.range_start, self.range_len)
    }

    /// 撤销时该把光标放回哪里（= [`range`](Self::range) 的起点）。
    #[inline]
    pub fn cursor_after(&self) -> ByteOffset {
        self.range_start
    }

    /// 逆操作条数。
    #[inline]
    pub fn len(&self) -> usize {
        self.undo_ops.len()
    }

    /// 是否没有任何逆操作（合并之后可能发生：两次编辑互相抵销）。
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.undo_ops.is_empty()
    }

    /// 这次撤销让文档长度变化多少（= 原事务 `delta` 的相反数）。
    pub fn len_delta(&self) -> i64 {
        self.undo_ops.iter().map(EditOp::len_delta).sum()
    }

    /// 每条 `Insert` 的引用是否都落在给定的修改缓冲长度之内。
    ///
    /// 自检用：越界说明拍快照那一步算错了，而越界引用会在撤销时读到空切片 ——
    /// 静默丢字节。所以宁可让测试在这里红。
    pub fn add_refs_are_within(&self, add_len: u64) -> bool {
        self.undo_ops.iter().all(|op| match *op {
            EditOp::Insert { add_offset, len, .. } => add_offset + u64::from(len) <= add_len,
            EditOp::Delete { .. } => true,
        })
    }
}

/// 撤销 / 重做栈。
///
/// 两个 `Vec<UndoEntry>`：`done` 是「可以撤销的（从旧到新）」，`undone` 是
/// 「可以重做的（**末项是最先要重做的那个**）」。
#[derive(Debug, Default)]
pub struct UndoStack {
    done: Vec<UndoEntry>,
    undone: Vec<UndoEntry>,
    /// `done` 末项压栈时用的键（`None` = 不可合并，或栈是空的）。
    tail_key: Option<CoalesceKey>,
    /// 预先声明的「下一个单元要用的键」；只有调用方声明过 `coalesce_next` 才有值。
    next_key: Option<CoalesceKey>,
}

impl UndoStack {
    /// 新建空栈。
    pub fn new() -> Self {
        Self::default()
    }

    /// 可撤销的单元数。
    #[inline]
    pub fn undo_depth(&self) -> usize {
        self.done.len()
    }

    /// 可重做的单元数。
    #[inline]
    pub fn redo_depth(&self) -> usize {
        self.undone.len()
    }

    /// 能否撤销。
    #[inline]
    pub fn can_undo(&self) -> bool {
        !self.done.is_empty()
    }

    /// 能否重做。
    #[inline]
    pub fn can_redo(&self) -> bool {
        !self.undone.is_empty()
    }

    /// 当前位置：已压入的单元总数。保存点用它判断「回到保存时那个位置了吗」。
    ///
    /// # 为什么一个整数就够
    ///
    /// 一次撤销让位置**减一**、一次重做**加一**、一次新编辑**清空 redo 并加一**。
    /// 于是「位置相等」当且仅当「从保存点出发的撤销/重做正好抵消回同一状态」——
    /// 因为新编辑会清掉 redo，不存在两条不同的历史路径共享同一个位置而内容不同。
    #[inline]
    pub fn cursor(&self) -> usize {
        self.done.len()
    }

    /// 下一次压栈会被并进栈顶吗（诊断与测试用）。
    pub fn will_coalesce(&self) -> bool {
        match (self.next_key, self.tail_key) {
            (Some(n), Some(t)) => n == t,
            _ => false,
        }
    }

    /// 声明「接下来这次编辑属于某个批次」，给下一次压栈用。
    ///
    /// 合并靠的是「与栈顶的键相同」，而不是记住一整段：所以压栈一次之后它就作废，
    /// 调用方每次编辑都要重新声明（`Document::coalesce_next` 就是这么做的）。
    /// 这样「忘了声明」只影响那一次编辑，不会把后面所有编辑都卷进同一个单元。
    pub fn set_next_scope(&mut self, scope: CoalesceScope, batch: u64) {
        self.next_key = Some(CoalesceKey {
            scope: scope.tag(),
            batch,
        });
    }

    /// 显式断开合并：下一次压栈一定开新单元。
    ///
    /// 顺带清掉 `tail_key` —— 否则「先正确地形成了单元 A，再 break，再压一个同键单元」
    /// 会被并回 A（`break` 的目的正是防止这种合并）。
    pub fn break_group(&mut self) {
        self.next_key = None;
        self.tail_key = None;
    }

    /// 压入一个撤销单元。返回 `true` 表示**并入了栈顶**（而不是新开了一个单元）。
    ///
    /// # 为什么新编辑要清空 redo 栈
    ///
    /// 一旦分叉，redo 栈里描述的是**另一条历史**。留着它，用户按 `Ctrl+Y` 就会得到一个
    /// 从未存在过的文档状态 —— 那是数据错乱，不是便利。
    pub fn push_unit(&mut self, entry: UndoEntry) -> bool {
        self.undone.clear();
        let key = self.next_key.take();
        if entry.is_empty() {
            // 逆操作被抵销光了（「插一个字符 + 删掉同一个字符」并成一个单元就会这样）。
            // 压一个空单元会让用户按 Ctrl+Z 看起来什么都没发生 —— 比不压更糟。
            // 但键要保留：这一段输入还没结束，下一次编辑仍应并进同一批（若栈顶还在）。
            self.tail_key = key;
            return false;
        }
        let merge = match (key, self.tail_key) {
            (Some(new), Some(tail)) => new == tail,
            _ => false,
        };
        if merge {
            if let Some(top) = self.done.last_mut() {
                merge_entries(top, &entry);
                self.tail_key = key;
                return true;
            }
        }
        self.tail_key = key;
        self.done.push(entry);
        false
    }

    /// 弹出下一个要撤销的单元（**不**自己应用到树上；调用方走 `apply_ops`），
    /// 并把它挪到重做栈。
    ///
    /// 返回 `None` 表示没有可撤销的东西。
    pub fn pop_undo(&mut self) -> Option<UndoEntry> {
        let entry = self.done.pop()?;
        self.undone.push(entry.clone());
        // 撤销打断合并的连续性：撤销之后再输入是**新**的批次。
        self.tail_key = None;
        self.next_key = None;
        Some(entry)
    }

    /// 弹出下一个要重做的单元，并把它挪回撤销栈。
    pub fn pop_redo(&mut self) -> Option<UndoEntry> {
        let entry = self.undone.pop()?;
        self.done.push(entry.clone());
        self.tail_key = None;
        self.next_key = None;
        Some(entry)
    }

    /// 栈里的单元（从旧到新）。**只给测试与诊断用** —— 生产代码只该通过
    /// `pop_undo` / `pop_redo` 与栈交互，否则「一个单元 = 一次树操作」就没人保证了。
    pub fn units(&self) -> &[UndoEntry] {
        &self.done
    }

    /// 丢掉全部历史（保存后重开、或重新加载时用）。
    pub fn clear(&mut self) {
        self.done.clear();
        self.undone.clear();
        self.tail_key = None;
        self.next_key = None;
    }

    /// 栈自身与它持有的逆操作的堆占用（NFR-1.8 的核算用）。
    pub fn memory_bytes(&self) -> usize {
        let entries = self.done.capacity() + self.undone.capacity();
        let ops: usize = self
            .done
            .iter()
            .chain(self.undone.iter())
            .map(|e| e.undo_ops.capacity() + e.entry_ops.capacity())
            .sum();
        entries * std::mem::size_of::<UndoEntry>() + ops * std::mem::size_of::<EditOp>()
    }
}

/// 把 `new` 并进 `top`：操作串接、区间取并。
///
/// # 顺序：`new` 的逆操作必须在前，但**组内**顺序要反过来
///
/// `undo_ops` 是**按应用顺序**存的一串（[`UndoStack::pop_undo`] 之后直接交给
/// `apply_ops`）。合并的关键在于「交错」：
///
/// ```text
/// 单元 A: 插 "a" at 0   → 逆 [Delete{at:0,len:1}]
/// 单元 B: 插 "b" at 1   → 逆 [Delete{at:1,len:1}]
/// 文档 "ab"  → 撤销 B 得 "a" → 撤销 A 得 "a" ？不对。
///
/// 正确顺序：[Delete{at:1}, Delete{at:0}]   ← B 的在前，A 的在后
/// ```
///
/// **这是交错，不是简单拼接**：A 的第二条逆操作要排在 B 的第一条逆操作之后，
/// 但 A 内部的顺序保持。之所以能做到，是因为每个单元内部的逆操作已经从后往前排好，
/// 所以「A 内部顺序 + B 整体插在 A 前面」就是整体等价的逆序。
///
/// 第一版把 `new` 整体追加在**后**，撤销时先撤 A 再撤 B —— 偏移全错
/// （`coalesced_units_undo_in_reverse_order` 抓出来）。第二版把 `new` 整体放在**前**，
/// 但 A 内部的多条逆操作仍然是「旧的新」顺序，于是「连按三次退格」撤回来是
/// `aaa` 而不是 `abc`（`typing_then_deleting_are_two_units` 抓出来）。
///
/// # 重做正好相反
///
/// 重做 = 重新执行原始操作，顺序是「先 A 后 B」，各单元内部照原顺序。
/// 所以 `entry_ops` 是**直接拼接**（A 在前）。
fn merge_entries(top: &mut UndoEntry, new: &UndoEntry) {
    // 撤销：新单元整体在前（它后做、先撤）；各自内部已是逆序。
    let mut ops = Vec::with_capacity(new.undo_ops.len() + top.undo_ops.len());
    ops.extend_from_slice(&new.undo_ops);
    ops.extend_from_slice(&top.undo_ops);
    top.undo_ops = ops;
    // 重做：老单元在前（它先做、先重做）。
    let mut redos = Vec::with_capacity(top.entry_ops.len() + new.entry_ops.len());
    redos.extend_from_slice(&top.entry_ops);
    redos.extend_from_slice(&new.entry_ops);
    top.entry_ops = redos;
    let start = top.range_start.min(new.range_start);
    let end = (top.range_start + top.range_len).max(new.range_start + new.range_len);
    top.range_start = start;
    top.range_len = end - start;
}

/// 为一个**插入**构造逆操作：一条 `Delete`。
///
/// 插入的字节仍在修改缓冲里（只追加不覆写），所以逆操作不需要知道 `add_offset`。
pub fn inverse_of_insert(at: ByteOffset, len: u32) -> UndoEntry {
    UndoEntry {
        undo_ops: vec![EditOp::Delete { at, len }],
        // 原始操作就是那次插入 —— 带上它这个单元才能重做。`add_offset` 没传进来
        // （见上），所以用 0 占位是**错的**；因此这里**不填** entry_ops。
        entry_ops: Vec::new(),
        range_start: at,
        range_len: u64::from(len),
    }
}

/// 为一个**删除**构造逆操作：若干条 `Insert`（按文档顺序），区间 `[at, at + len)`。
///
/// `spans` 必须**按文档顺序**给出这次删除切过的每一片（见 [`spans_for_delete`]），
/// 且长度之和必须等于 `len`。这不变量由 `debug_assert` 当场验：它对不上就说明快照
/// 与操作记录不一致，而那种不一致只会在**撤销之后**表现为内容错乱。
pub fn inverse_of_delete(at: ByteOffset, len: u32, spans: &[RemovedSpan]) -> UndoEntry {
    debug_assert_eq!(
        spans.iter().map(|s| u64::from(s.len)).sum::<u64>(),
        u64::from(len),
        "被删片段的长度之和与删除长度不符（快照错了）"
    );
    let mut acc = at;
    let mut ops = Vec::with_capacity(spans.len());
    for s in spans {
        ops.push(EditOp::Insert {
            // 每一片都插在「上一片插完之后」的位置：这样按顺序应用就能还原原始字节序。
            at: acc,
            add_offset: s.offset,
            len: s.len,
        });
        acc += u64::from(s.len);
    }
    UndoEntry {
        undo_ops: ops,
        entry_ops: Vec::new(),
        range_start: at,
        range_len: u64::from(len),
    }
}

/// 把一串操作里**相邻且真的能接上**的同类操作合并，产出更少的操作。
///
/// # ⚠️ 生产路径**不再使用它**（这条读之前请先看）
///
/// `Document::undo_entry_for` 曾经调它把相邻的两条 `Delete` 并成一条。那是**错的**：
/// 逆操作按顺序应用，一条 `Delete{at,len}` 之后文档就左移了，于是「先删 A 再看 B」
/// 与「一次删 A+B」在**插入夹在中间**时结果不同。
///
/// 实测反例（随机对拍第 195 步）：逆操作是
/// `[Insert{16}, Delete{64,1}, Delete{65,3}, Insert{128}]`；合并成 `Delete{64,4}`
/// 之后删掉的是 `"nxno"` 而不是 `"n"` + `"nop"`。
///
/// 「按住键不放」的性能因此改由 [`UndoStack`] 的**分组**解决（一个单元里可以有多条
/// 操作，撤销时一次性 `apply_ops`）—— 那本来就在，压缩是多余的。
///
/// 这个函数留着是因为它对**纯同类、无交错**的序列（例如「一串连续的
/// `Delete{at}, Delete{at+1}, Delete{at+2}`，中间没有 `Insert`」）仍然正确，
/// 而将来的写合并（SPEC §6.2 提到的「同类型操作合并」）大概会需要它。
/// 单测 `compress_merges_adjacent_deletes` 与
/// `compress_merges_inserts_only_when_the_add_buffer_is_contiguous_too` 钉着它的语义。
///
/// # 为什么曾经以为需要它
///
/// 「按住键不放」会产生上百条单字节操作。若不合并，一次撤销要跑上百步
/// `apply_ops` 的模拟循环。**但那不是瓶颈** —— 一次 `apply_ops` 的成本主要是一次
/// O(片段数) 的摊平与重建，几百步模拟只是小头。
pub fn compress(ops: &[EditOp]) -> Vec<EditOp> {
    let mut out: Vec<EditOp> = Vec::with_capacity(ops.len());
    for &op in ops {
        match (out.last().copied(), op) {
            (
                Some(EditOp::Insert {
                    at,
                    add_offset,
                    len,
                }),
                EditOp::Insert {
                    at: at2,
                    add_offset: ao2,
                    len: len2,
                },
            ) if at + u64::from(len) == at2
                && add_offset + u64::from(len) == ao2
                && u64::from(len) + u64::from(len2) <= u32::MAX as u64 =>
            {
                if let Some(EditOp::Insert { len: l, .. }) = out.last_mut() {
                    *l += len2;
                    continue;
                }
            }
            (Some(EditOp::Delete { at, len }), EditOp::Delete { at: at2, len: len2 })
                if at + u64::from(len) == at2
                    && u64::from(len) + u64::from(len2) <= u32::MAX as u64 =>
            {
                if let Some(EditOp::Delete { len: l, .. }) = out.last_mut() {
                    *l += len2;
                    continue;
                }
            }
            _ => {}
        }
        out.push(op);
    }
    out
}

/// 一串操作涉及范围的最小覆盖 `[min(at), max(at+len))`。
pub fn span_of(ops: &[EditOp]) -> (ByteOffset, u64) {
    let mut start = ByteOffset::MAX;
    let mut end = 0u64;
    for op in ops {
        let (at, len) = match *op {
            EditOp::Insert { at, len, .. } | EditOp::Delete { at, len } => (at, u64::from(len)),
        };
        start = start.min(at);
        end = end.max(at + len);
    }
    if start == ByteOffset::MAX {
        (0, 0)
    } else {
        (start, end - start)
    }
}

/// 把一次删除切过的片段拍成 [`RemovedSpan`]。
///
/// `pieces` 是删除**之前**的完整片段序列（[`crate::piece::PieceTree::pieces_in_order`]），
/// `start`/`end` 是文档坐标。每一片都完整落在 `[start, end)` 内 —— 边界被切开时按需要
/// 截短（`offset` 相应推进）。空片段（理论上不存在）被跳过。
pub fn spans_for_delete(pieces: &[Piece], start: ByteOffset, end: ByteOffset) -> Vec<RemovedSpan> {
    let mut out = Vec::new();
    if start >= end {
        return out;
    }
    let mut acc = 0u64;
    for p in pieces {
        let p_start = acc;
        let p_end = acc + u64::from(p.len);
        acc = p_end;
        if p_end <= start || p_start >= end {
            continue;
        }
        let lo = start.max(p_start);
        let hi = end.min(p_end);
        let skip = (lo - p_start) as u32;
        out.push(RemovedSpan {
            source: p.source,
            offset: p.offset + u64::from(skip),
            len: (hi - lo) as u32,
        });
    }
    out
}

#[cfg(test)]
mod tests;
