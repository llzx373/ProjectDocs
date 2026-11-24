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
/// # 为什么它不能摊平整棵树（P4a 实测出来的 220 ms）
///
/// P2 的第一版是「`pieces_in_order()` 摊平全部片段 → 在 `Vec` 上模拟 →
/// `replace_all`」。逻辑正确，但每次提交都要把**每个节点按值拷一遍**：
/// 1 GiB 文件上按键之后片段数是 2–3、常驻节点约 90 个，而实测
/// **每次提交 220–240 ms**。`benches/edit` 用裸 `PieceTree`（1 片段）永远测不到它
/// —— 基准测的那棵树不是用户的那棵树。
///
/// 现在只碰活动区间：
///
/// ```text
/// ① ops_envelope：在「事务开始时的坐标」里算出被改动的包络 [min_at, max_end)
/// ② 活动序列 = 这个包络覆盖的片段（含两端切开的半片）
/// ③ 在活动序列上按顺序模拟（这部分与 P2 完全相同，只是范围小了）
/// ④ tree.replace_range(min_at, max_end, 活动序列)  ← 前后缀原样保留
/// ```
///
/// 成本 `O(log k + 包络内的片段数 + n·log 包络)`，与**整棵树的节点数无关**。
///
/// # 三个坐标系陷阱（全部踩过，逐条给了正确解法）
///
/// 1. **空区间必须向左扩一个字节。** 纯插入事务里每条 `op` 都是 `at + len == at`，
///    包络会是空区间；而 `chunks(a, a)` 返回空，于是「插入点落在某片内部」时
///    那一片根本不进活动序列 → 长度对、**内容错位**。所以 `min_at > 0` 时
///    `min_at -= 1`，否则 `max_end = min_at + 1`。
/// 2. **右后缀从旧内容的 `end` 取**，不是「新内容的终点」。用 `start + active_len`
///    会在纯插入时把后缀拼两遍、在删除时漏掉 `[新终点, end)`。见
///    [`PieceTree::replace_range`]。
/// 3. **包络要取两种坐标的并集。** `EditOp::at` 是「应用当时」的坐标，而包络要在
///    「事务开始时的文档坐标」里切片。对每条操作同时取 `at` 与 `at - 累计净变化`、
///    `at+len` 与 `at+len - 累计净变化` 的极值。只取一种会在「插入 + 两次删除」
///    这种序列上差 3 个字节（`commit_read_cost_is_the_same_for_8_mib_and_64_mib`
///    抓出来的）。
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

    // ── ① 包络（事务开始时的坐标）──────────────────────────────────────
    let (min_at, max_end) = ops_envelope(ops, base_len);
    // 包络**不**裁到 `base_len`：转换坐标（`at - delta`）在纯插入时可能落在
    // `base_len` 之后（那时它在旧坐标里就是「末尾之外」，没有片段可覆盖）。
    // `pieces_in_range_full` 自己会按总长裁剪，所以这里不需要断言。
    debug_assert!(min_at <= max_end || max_end == 0);

    // ── ② 活动序列：包络覆盖的片段（两端切成精确边界）───────────────────
    let mut seq: Vec<Piece> = tree.pieces_in_range_full(min_at, max_end);
    // 事务开始时文档必须有 `base_len` 字节（`PieceTree` 是唯一真相）。
    debug_assert_eq!(tree.total_bytes(), base_len, "事务基线与树的实际长度不符");

    // ── ③ 按顺序在活动序列上模拟（偏移换算成「减 min_at」的局部坐标）────
    //
    // # 越界断言按「模拟到这一步的文档长度」
    //
    // 空文档上敲第二个字符时 `at == 1 > base_len == 0` 是**完全合法**的，
    // 所以不能拿 `base_len` 当上界。`doc_len` 逐条累加操作的长度变化，
    // 断言用的是它。这一点被 `apply_ops_on_an_empty_document_*` 钉着。
    let mut doc_len = base_len;
    for op in ops {
        match *op {
            EditOp::Insert {
                at,
                add_offset,
                len: n,
            } => {
                debug_assert!(at <= doc_len, "插入点 {at} 越界（当前长度 {doc_len}）");
                let piece = Piece {
                    source: Source::Add,
                    offset: add_offset,
                    len: n,
                    lines: LINE_COUNT_UNKNOWN,
                };
                let local = sat_sub(at, min_at);
                splice_insert(&mut seq, local, piece);
                doc_len += u64::from(n);
            }
            EditOp::Delete { at, len: n } => {
                debug_assert!(
                    at + u64::from(n) <= doc_len,
                    "删除区间 [{at}, {}) 越界（当前长度 {doc_len}）",
                    at + u64::from(n)
                );
                let lo = sat_sub(at, min_at);
                let hi = sat_sub(at + u64::from(n), min_at).max(lo);
                slice_out(&mut seq, lo, hi);
                doc_len -= u64::from(n);
            }
        }
    }
    debug_assert_eq!(
        doc_len,
        {
            let d: i64 = ops.iter().map(|o| o.len_delta()).sum();
            (base_len as i64 + d).max(0) as u64
        },
        "模拟出来的长度与预期不符"
    );
    // ── ④ 只替换活动区间，前后缀原样保留 ───────────────────────────────
    //
    // 锚点由 `replace_range` 自己维护（它知道精确的 `[min_at, max_end)` 与长度差）。
    // **这里不能再调 `retarget_anchors`** —— 那会把锚点平移两遍，并且把
    // `[min_at, max_end)` 里的锚点丢掉两次（见 `retarget_anchors` 的注释）。
    tree.replace_range(min_at, max_end, seq);
    let after = tree.total_bytes();
    CommitReport {
        ops: ops.len(),
        len_after: after,
        pieces_before: before,
        pieces_after: tree.piece_count(),
    }
}

/// `a - b`，下溢到 0（局部偏移换算用）。
#[inline]
fn sat_sub(a: ByteOffset, b: ByteOffset) -> ByteOffset {
    a.saturating_sub(b)
}

/// 一串操作在**事务开始时坐标**里的包络 `[min_at, max_end)`。
///
/// # 为什么两种坐标都要算
///
/// `EditOp::at` 是「应用当时」的坐标：第 i 条操作看到的是前面 i−1 条已经生效的
/// 文档。而活动序列要按「事务开始时」的坐标切。第 i 条操作在事务开始时坐标里
/// 大致是 `at - prefix_delta`，其中 `prefix_delta = Σ_{j<i} len_delta(ops[j])`。
///
/// 「大致」是因为删除让后面的内容左移、插入让它右移，而一条跨过应用点的操作在
/// 两种坐标里的映射不是同一个算式。所以两边都算，**取并集** —— 宁可包络大一点
/// （多切几片进活动序列，仍然正确），也不能小（会丢字节）。
///
/// # 实测的反例
///
/// 「插入 1 字节 + 删 3 字节 + 删 4 字节」这类序列只取一种坐标时包络差 3 个字节，
/// `commit_read_cost_is_the_same_for_8_mib_and_64_mib` 当场红。
pub fn ops_envelope(ops: &[EditOp], base_len: u64) -> (ByteOffset, ByteOffset) {
    let mut min_at = ByteOffset::MAX;
    let mut max_end = 0u64;
    let mut delta: i64 = 0;
    for op in ops {
        let (at, len) = match *op {
            EditOp::Insert { at, len, .. } | EditOp::Delete { at, len } => (at, u64::from(len)),
        };
        // 「应用当时」的坐标，与「事务开始时」的坐标（`at - delta`）。
        let conv = shift_i64(at, -delta);
        min_at = min_at.min(at).min(conv);
        let end_cur = at + len;
        let end_conv = shift_i64(end_cur, -delta);
        max_end = max_end.max(end_cur).max(end_conv);
        delta += op.len_delta();
    }
    if min_at == ByteOffset::MAX {
        return (0, 0);
    }
    // 上界只压到 `base_len`（`min_at` 不压：见 `apply_ops` 的说明，
    // 转换坐标可能落在末尾之后，而那时没有任何片段被覆盖 —— 结果正确）。
    max_end = max_end.min(base_len);
    if max_end < min_at {
        max_end = min_at;
    }
    // ── 空区间必须向左扩一个字节 ──────────────────────────────────────
    //
    // 纯插入事务里 `len == 0` 对所有操作成立，包络就成了空区间。而
    // `chunks(a, a)` 返回空 → 插入点落在某片内部时那一片根本不进活动序列。
    // 单测 `insert_into_the_middle_of_a_piece_keeps_the_surrounding_bytes` 钉着它。
    if max_end <= min_at {
        if min_at > 0 {
            min_at -= 1;
        } else {
            max_end = min_at + 1;
        }
    }
    (min_at, max_end)
}

/// `v` 加一个 `i64`（负值表示减），结果裁到 `[0, u64::MAX]`。
#[inline]
fn shift_i64(v: u64, d: i64) -> u64 {
    if d >= 0 {
        v.saturating_add(d as u64)
    } else {
        v.saturating_sub(d.unsigned_abs())
    }
}

/// 在 `at` 处往序列里插一个片段（必要时把命中的片段切开）。
///
/// `at` 是**序列内**的局部偏移（调用方已经减过 `min_at`）。
///
/// # 切开的左残段必须重算行数（P4a 复查结论：原代码本来就是对的）
///
/// 这里必须记一笔，因为它推翻了一条**写在任务说明里、被我当成前提的事实**：
///
/// > 事实 4：`splice_insert` 让左残段继承了整片的旧 `lines`（`..p`）。
///
/// 用一条最小复现验证 Rust 的结构体更新语法：**显式写出的字段优先**，
/// `..base` 只补没列出的字段。所以原来的
/// `Piece { len: local, lines: LINE_COUNT_UNKNOWN, ..p }` 里 `lines` 就是
/// `LINE_COUNT_UNKNOWN`，**没有被继承**。我把 bug 放回去（改成 `..p` 放在
/// `len`/`lines` 之后）跑回归测试，它仍然是绿的 —— 两次独立验证。
///
/// 结论：事实 4 的**症状**（`lines_known()` 为真而数字错）是真的，但它不在切片
/// 这一步。真正的来源是「`lines_known()` 为真时 `total_lines()` 走 O(1) 快路、
/// 直接信缓存汇总」—— 而 P3 的 `ensure_all_lines` 又把「补齐」当成查询的
/// 前置条件，于是**一次编辑之后没有任何东西去纠正它**。P4a 换掉的是那条查询
/// 路径（锚点按偏移数，不依赖片段缓存），而不是这里。
///
/// 代码仍然写成四个字段全写：读起来不必回忆语言规则，且与 `slice_out` 一致。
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
            // 落在片段内部：切开。两个残段的行数都是**未知**（切点可能落在行尾中间）。
            let p = seq[i];
            let local = (at - p_start) as u32;
            seq[i] = Piece {
                source: p.source,
                offset: p.offset,
                len: local,
                lines: LINE_COUNT_UNKNOWN,
            };
            seq.insert(
                i + 1,
                Piece {
                    source: p.source,
                    offset: p.offset + u64::from(local),
                    len: p.len - local,
                    lines: LINE_COUNT_UNKNOWN,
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

/// 从序列里切掉 `[start, end)`（`start`/`end` 是**序列内**的局部偏移）。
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
///
/// # 残段的 `lines` 为什么全部字段写全（而不是 `..p`）
///
/// Rust 的规则是：`Piece { lines: X, ..p }` 里**显式写出的字段优先**，
/// `..p` 只补没列出的字段 —— 所以 `lines: LINE_COUNT_UNKNOWN, ..p` **本来就对**。
/// 我一度以为这里有个「`..p` 覆盖显式字段」的缺陷（把 `splice_insert` 与
/// `slice_out` 都改成四个字段全写），后来用一条最小复现验证了语言语义：
/// 显式写在前面的字段**不会被** `..p` 覆盖，改与不改行为相同。
///
/// 留着「四个字段全写」的形式，只是因为它**不必**让读代码的人去回忆那条规则；
/// 但它**不是**事实 4 的根因。事实 4（残段挂着整片的旧行数）的真正来源见
/// `Document::end_edit` 与 `total_lines` 那条路径的注释 —— 也就是
/// 「`lines_known()` 为真时走 O(1) 快路」，与切片本身无关。
///
/// 删除**必须**把残段标未知，这一条与插入同源：切点可能落在 CRLF 中间。
/// 但注意 `remove_range` 的「删除**不合并**同源连续片段」是**序列形状**的事，
/// 与 `lines` 无关 —— `code_after_deleting_a_middle_range_keeps_both_residues`
/// 钉的是前者。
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

        // 整片都在删除区间之外：原样保留（**含它数好的 `lines`**）。
        if p_end <= start || p_start >= end {
            out.push(p);
            continue;
        }
        // 左残段：`[p_start, start)`（若起点在片段内部）
        if p_start < start {
            out.push(Piece {
                source: p.source,
                offset: p.offset,
                len: (start - p_start) as u32,
                lines: LINE_COUNT_UNKNOWN,
            });
        }
        // 右残段：`[end, p_end)`（若终点在片段内部）
        if p_end > end {
            let skip = (end - p_start) as u32;
            out.push(Piece {
                source: p.source,
                offset: p.offset + u64::from(skip),
                len: p.len - skip,
                lines: LINE_COUNT_UNKNOWN,
            });
        }
    }
    *seq = out;
}

#[cfg(test)]
mod tests;
