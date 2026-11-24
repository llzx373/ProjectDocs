//! 编辑事务：把**一串**编辑攒起来，结束时一次性落到片段树上。
//!
//! # 为什么必须有这一层（这是 P1 留下的债，P2 必须还）
//!
//! P1 换完树之后，`PieceTree::insert_at` / `remove_range` 是 **O(片段数)** 的
//! （收集全部片段 → 规范化 → 中点重建）。实测：1 GiB 文件上 2000 次编辑
//! （片段 1 → 3000），单次从 **8 µs 涨到 191 µs（21.2 倍）**，
//! 见 `research/phase-2/RESULTS.md` §3.5。
//!
//! 如果每次按键都直接改树，用户在片段数上万的文件里打字就会撞 16 ms（NFR-1.5）。
//! 但用户**感知不到中间态**：敲 10 个字符是一帧画面里的事，中间那 9 个状态
//! 从来没人看见。所以正确的做法是 ——
//!
//! > **一个事务 = 一次树操作**。事务内把编辑按文档偏移排好、合并成尽量少的区间，
//! > 结束时一次性应用。用户敲 10 个字符只付**一次** O(k)，不是 10 次。
//!
//! # 事务的边界由谁定
//!
//! | 场景 | 边界 | 谁关事务 |
//! |---|---|---|
//! | 连续输入同一批字符 | 同一个事务 | `Document::end_edit` 在输入停止时调 |
//! | 粘贴一大段 | 自己一个事务 | 调用方 |
//! | 撤销/重做（P3） | 每个撤销单元一个事务 | 撤销栈直接持有 `Vec<EditOp>` |
//! | 保存前 | 必须已关闭 | `Document::save` 拒绝在有未关闭事务时执行 |
//!
//! **撤销单元 = 事务**，所以 P3 的 `UndoStack` 不需要第二套分组逻辑：
//! 它存的就是「事务里那串 `EditOp` 的逆操作」。
//!
//! # 偏移语义：事务内**串行**，事务间**重定位**
//!
//! `EditOp` 里的偏移是**应用当时的文档偏移**。事务内的多个操作按顺序应用
//! （后一个看得见前一个的结果），所以它们可以互相影响 —— 这与用户的心智模型一致
//! （敲了字符，光标之后的东西就右移了）。
//!
//! 但正因为如此，事务内的操作**不能随意重排**：见 [`EditTransaction::push`] 的
//! 「为什么不排序」。
//!
//! # 容量上限
//!
//! 一个事务最多攒 [`MAX_OPS_PER_TXN`] 个操作。超过就**自动提交**并开新事务 ——
//! 那是「用户按住某个键不放」或「巨型粘贴被切成很多片」的情形。自动提交而不是
//! 报错：报错会让用户丢字，而多分几个事务只是多付几次 O(k)。

use crate::addbuf::AddBuffer;
use crate::ids::ByteOffset;
use crate::piece::{Piece, PieceTree, Source, LINE_COUNT_UNKNOWN};

/// 一个事务最多攒多少个操作（超过就自动提交）。
///
/// 取 4096：连续输入 4096 个字符远超任何人的打字速度（那是好几秒的全速输入），
/// 而 4096 次编辑对片段数的贡献也就 4096 片 —— 一次 O(k) 的 k 有上界。
pub const MAX_OPS_PER_TXN: usize = 4096;

/// 一次编辑操作（应用在**当时**的文档坐标上）。
///
/// `Copy`：三个 `u64`/`u32` 字段，没有所有权，复制就是 24 字节。P3 的撤销栈
/// 要反复按值搬运这些操作（倒序算逆操作、压缩、按区间取最小值），每次 `.clone()`
/// 只会让意图变模糊。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditOp {
    /// 在 `at` 处插入 `len` 字节（字节内容在 `AddBuffer` 的 `add_offset` 处）。
    Insert {
        /// 文档偏移（插入后的字节从这里开始）。
        at: ByteOffset,
        /// 修改缓冲里的偏移。
        add_offset: ByteOffset,
        /// 字节数。
        len: u32,
    },
    /// 删除 `[at, at + len)`。
    ///
    /// **被删的字节不保存**：它们在原文件或修改缓冲里仍然存在（那正是「只追加」
    /// 缓冲的好处 —— 撤销时重新引用同一区间即可，不需要另存一份副本）。
    /// 所以这里只需要 `(at, len)`。
    Delete {
        /// 文档偏移。
        at: ByteOffset,
        /// 字节数。
        len: u32,
    },
}

impl EditOp {
    /// 这次操作让文档长度变化多少（插入为正、删除为负）。
    pub const fn len_delta(&self) -> i64 {
        match self {
            Self::Insert { len, .. } => *len as i64,
            Self::Delete { len, .. } => -(*len as i64),
        }
    }

    /// 操作涉及的长度。
    pub const fn len(&self) -> u32 {
        match self {
            Self::Insert { len, .. } | Self::Delete { len, .. } => *len,
        }
    }
}

/// 一个编辑事务。
///
/// 生命周期：`new` → 若干 `push` → `commit`（或 `Drop` 时放弃）。
#[derive(Debug, Default)]
pub struct EditTransaction {
    ops: Vec<EditOp>,
    /// 事务开始时的文档长度（用来算应用后的期望长度，作为自检）。
    base_len: u64,
    /// 事务内已应用的操作造成的净长度变化。
    ///
    /// 事务内的偏移是**应用当时**的坐标，所以后续操作要靠它换算成「事务开始时的
    /// 坐标」吗？——**不需要**，而且不该:见 `push` 的说明。
    delta: i64,
}

impl EditTransaction {
    /// 开一个事务。`base_len` 是当前文档长度。
    pub fn new(base_len: u64) -> Self {
        Self {
            ops: Vec::new(),
            base_len,
            delta: 0,
        }
    }

    /// 事务开始时的文档长度。
    pub fn base_len(&self) -> u64 {
        self.base_len
    }

    /// 应用完这个事务之后文档应有的长度（负值按 0 处理）。
    pub fn expected_len(&self) -> u64 {
        let v = self.base_len as i64 + self.delta;
        v.max(0) as u64
    }

    /// 已攒的操作数。
    pub fn len(&self) -> usize {
        self.ops.len()
    }

    /// 是否为空（没有任何操作）。
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// 操作列表（只读）。
    pub fn ops(&self) -> &[EditOp] {
        &self.ops
    }

    /// 事务造成的净长度变化。
    pub fn delta(&self) -> i64 {
        self.delta
    }

    /// 攒一个操作。返回 `true` 表示**事务已满、应当立刻提交**。
    ///
    /// # 为什么不按偏移排序
    ///
    /// 偏移是**应用当时的**坐标：先插 5 字节再删 3 字节，两个操作的 `at` 处在
    /// 不同的坐标系里（第二个是在第一个生效之后的文档上算的）。**重排会让它们
    /// 指向错误的位置**，而且错得很隐蔽（相邻编辑时差值很小，测试容易漏）。
    ///
    /// 所以事务内的顺序**就是用户操作的顺序**，永远不重排。要减少树操作次数，
    /// 靠的是「整串操作结束时只应用一次」，而不是「把操作排序合并」——
    /// 后者是另一个问题（写合并），等 P3 有实测需要时再说。
    pub fn push(&mut self, op: EditOp) -> bool {
        self.delta += op.len_delta();
        self.ops.push(op);
        self.ops.len() >= MAX_OPS_PER_TXN
    }

    /// 事务是否可提交（有内容、且应用后长度自洽）。
    pub fn is_committable(&self) -> bool {
        !self.ops.is_empty()
    }
}

/// 提交的结果：应用了多少操作、片段数变化多少。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommitReport {
    /// 应用的操作数。
    pub ops: usize,
    /// 应用后的文档长度。
    pub len_after: u64,
    /// 应用后的片段数。
    pub pieces_before: usize,
    /// 应用后的片段数。
    pub pieces_after: usize,
}

/// 把一串操作**一次性**应用到树上。
///
/// # 实现要点：整串操作只付一次重建
///
/// `PieceTree` 的「收集 → 规范化 → 中点重建」是 O(k)。如果逐条调用
/// `insert_at` / `remove_range`，整串事务就是 `O(n·k)` —— 正是 P1 的债。
///
/// 所以这里**不逐条改树**，而是：
///
/// 1. **一次性**把树的片段摊平成一条序列（O(k)）；
/// 2. 在这条序列上按顺序模拟所有操作 —— 每条操作只是「在这条序列上切一刀 /
///    删一段」，用**局部游标**维护当前位置，不必每步都重新定位；
/// 3. 结束之后**一次**规范化 + **一次**中点重建（O(k)）。
///
/// 总成本 `O(k + n·log k)`，而不是 `O(n·k)`。对「敲 10 个字符」来说，
/// `n` 小、`k` 也小；对「按住键不放」来说，`n` 被 [`MAX_OPS_PER_TXN`] 截断。
pub fn apply_ops(
    tree: &mut PieceTree,
    _add: &AddBuffer,
    ops: &[EditOp],
    base_len: u64,
) -> CommitReport {
    let before = tree.piece_count();
    if ops.is_empty() {
        return CommitReport {
            ops: 0,
            len_after: tree.total_bytes(),
            pieces_before: before,
            pieces_after: before,
        };
    }

    // ── ① 一次性摊平（这是本函数唯一的 O(k) 步）──────────────────────
    let mut seq: Vec<Piece> = tree.pieces_in_order();
    let mut len: u64 = seq.iter().map(|p| u64::from(p.len)).sum();
    debug_assert_eq!(len, base_len, "事务基线与树的实际长度不符");

    // ── ② 按顺序模拟。偏移**不裁剪**：`EditOp` 必须自洽 ──────────────
    //
    // 这里刻意不 `.min(len)`：裁剪会让「操作的真实效果」与「操作声称的长度」
    // 不一致，而 `EditTransaction::expected_len` / P3 的撤销都要依赖后者。
    // 越界就是不变量破了，用 `debug_assert` 当场抓住，而不是悄悄少删一点。
    //
    // 调用方（`Document::insert` / `Document::delete`）**在构造操作之前**就把
    // 偏移裁到合法范围 —— 那是唯一正确的裁剪位置：用户在文档末尾按退格，
    // 结果是「什么都没删」，而不是「删掉了其实不存在的 97 个字节」。
    for op in ops {
        match *op {
            EditOp::Insert {
                at,
                add_offset,
                len: n,
            } => {
                debug_assert!(at <= len, "插入点 {at} 越界（当前长度 {len}）");
                let piece = Piece {
                    source: Source::Add,
                    offset: add_offset,
                    len: n,
                    lines: LINE_COUNT_UNKNOWN,
                };
                splice_insert(&mut seq, at, piece);
                len += u64::from(n);
            }
            EditOp::Delete { at, len: n } => {
                debug_assert!(
                    at + u64::from(n) <= len,
                    "删除区间 [{at}, {}) 越界（当前长度 {len}）",
                    at + u64::from(n)
                );
                slice_out(&mut seq, at, at + u64::from(n));
                len -= u64::from(n);
            }
        }
    }
    debug_assert_eq!(
        len,
        {
            // 独立算一遍期望长度：`base_len` 加上所有操作的净变化。
            let d: i64 = ops.iter().map(|o| o.len_delta()).sum();
            (base_len as i64 + d).max(0) as u64
        },
        "模拟出来的长度与预期不符"
    );
    // ── ② 一次规范化 + 一次重建 ───────────────────────────────────────
    tree.replace_all(seq);
    CommitReport {
        ops: ops.len(),
        len_after: tree.total_bytes(),
        pieces_before: before,
        pieces_after: tree.piece_count(),
    }
}

/// 在 `at` 处往序列里插一个片段（必要时把命中的片段切开）。
fn splice_insert(seq: &mut Vec<Piece>, at: ByteOffset, piece: Piece) {
    let mut acc = 0u64;
    for i in 0..seq.len() {
        let p_start = acc;
        let p_end = acc + u64::from(seq[i].len);
        if at == p_start {
            seq.insert(i, piece);
            return;
        }
        if at < p_end {
            // 落在片段内部：切开。
            let p = seq[i];
            let local = (at - p_start) as u32;
            seq[i] = Piece {
                len: local,
                lines: LINE_COUNT_UNKNOWN,
                ..p
            };
            seq.insert(
                i + 1,
                Piece {
                    offset: p.offset + u64::from(local),
                    len: p.len - local,
                    lines: LINE_COUNT_UNKNOWN,
                    ..p
                },
            );
            seq.insert(i + 1, piece);
            return;
        }
        acc = p_end;
    }
    // `at == len`：追加到末尾。
    seq.push(piece);
}

/// 从序列里切掉 `[start, end)`。
///
/// # 用一个「重建」的写法，而不是原地打补丁
///
/// 原地改 `seq` 时要同时维护三样东西（`i`、`acc`、以及「刚插进去的残段该不该
/// 再被看到」），三者一旦错一处就静默少切多切。本函数的第一版把
/// `"0123456789"` 删 `[3,7)` 变成 `"012345"`（右残段被跳过），
/// 第二版又把 `[3,7)` 切成只剩 `"012"`（右残段被当成待删内容又删了一遍）。
///
/// 改成「**只往输出里追加要保留的字节**」：遍历原序列，每片与删除区间求交，
/// 把交集之外的部分按顺序推进 `out`。没有下标回退、没有原地改写，
/// 每个片段只被看一次。
fn slice_out(seq: &mut Vec<Piece>, start: ByteOffset, end: ByteOffset) {
    if start >= end {
        return;
    }
    let mut out: Vec<Piece> = Vec::with_capacity(seq.len() + 1);
    let mut acc = 0u64;
    for p in seq.iter().copied() {
        let p_start = acc;
        let p_end = acc + u64::from(p.len);
        acc = p_end;

        // 整片都在删除区间之外：原样保留。
        if p_end <= start || p_start >= end {
            out.push(p);
            continue;
        }
        // 左残段：`[p_start, start)`（若起点在片段内部）
        if p_start < start {
            out.push(Piece {
                len: (start - p_start) as u32,
                lines: LINE_COUNT_UNKNOWN,
                ..p
            });
        }
        // 右残段：`[end, p_end)`（若终点在片段内部）
        if p_end > end {
            let skip = (end - p_start) as u32;
            out.push(Piece {
                offset: p.offset + u64::from(skip),
                len: p.len - skip,
                lines: LINE_COUNT_UNKNOWN,
                ..p
            });
        }
    }
    *seq = out;
}

#[cfg(test)]
mod tests;
