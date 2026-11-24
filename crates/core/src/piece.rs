//! 文档的**片段序列**：一棵以「不可变来源的区间引用」为元素的平衡树。
//!
//! # 为什么是树（SPEC §5.1 / §6.2）
//!
//! SPEC §5.1 把「为什么选片段树而不是连续缓冲/绳索」讲透了：只有「引用不可变来源」
//! 才能让**打开是 O(1)** —— 打开时整棵树只有 1 个片段，指向整个原文件。
//!
//! R1 的实现是 `Vec<Piece>` + 前缀和数组，够用，因为那时片段数**恒为 1**。
//! 编辑一开工，这个形状就不够用了：`Vec` 版本每按一次键都要把插入点之后所有片段的
//! 前缀和重写一遍。
//!
//! # 形状：按节点数平衡的二叉搜索树
//!
//! 每个节点缓存**左子树的两个汇总**，这是两类查询都能 O(log n) 的前提：
//!
//! | 汇总 | 类型 | 用途 |
//! |---|---|---|
//! | `sub_bytes` | `u64` | 文档偏移 → 片段 |
//! | `sub_lines` | `u64` | 行号 → 文档偏移（P3 起用） |
//!
//! 存「左子树」而不是「整棵子树」的汇总，是为了让 [`Node::total_bytes`] 一次算完：
//! `sub_bytes + 自身 + 右子树`。
//!
//! # 平衡：**重建**，不是旋转（这条必须看）
//!
//! [`PieceTree::insert_at`] 与 [`PieceTree::remove_range`] 走的都是同一条路：
//!
//! ```text
//! 收集全部片段 → 改那一条序列 → normalize_pieces → build_balanced（中点递归）
//! ```
//!
//! 因此**每次结构性变更是 O(k)**（k = 当前片段数），不是 O(log n)。
//!
//! 这是本阶段（P1）**已知且经过测量的取舍**，不是疏忽：
//!
//! - k 与**文件大小无关**（1 GiB 文件打开后 k = 1）。所以「打开/读取与文件大小无关」
//!   这条核心主张完全不受影响 —— `benches/open` 复跑仍是 183 µs；
//! - 中点递归建出的树天然满足「左右子树节点数最多差 1」，树高 `⌈log₂(k+1)⌉`，
//!   由 [`PieceTree::check_invariants`] 逐节点验；
//! - 正确性只依赖一个循环。本模块尝试过「就地拆分 + 局部删 + 旋转」的增量写法，
//!   在行尾数缓存与删除下标上各错了一次 —— 两次都是单测抓出来的，不是推导出来的。
//!
//! **代价有实测数字**：`benches/edit` 在 1 GiB 文件上做 2000 次编辑（片段数涨到
//! 3000），第 N 次编辑从 9 µs 涨到 197 µs（**21.9 倍**）。也就是说在「片段数上万」
//! 之前，单次编辑仍远低于 NFR-1.5 的 16 ms；但它是线性增长的，迟早会撞线。
//!
//! **P3 开工前必须先解决它**：逐键编辑的 O(k) 修复方案是把同一事务内的多次编辑
//! 累积起来、结束时规范化一次（用户敲 10 个字符只付一次 O(k)），而不是先去做旋转。
//! 若那时实测仍不够，再引入增量路径 —— `check_invariants` 与 `benches/edit`
//! 就是为那一天准备的度量工具。
//!
//! # 对外契约（R1 定下的，继续遵守）
//!
//! 所有查询只经 [`PieceTree::chunks`] / [`PieceTree::total_bytes`] /
//! [`PieceTree::piece_count`] / [`PieceTree::at`]，节点结构一律私有。
//! `chunks()` 返回**值**（[`PieceRef`]，12 字节），不借用内部容器 ——
//! 所以从 `Vec` 换到树，`document.rs` 与 `index.rs` 的调用点一行都没改。
//!
//! # 单片上限 4 GiB（SPEC §5.3）
//!
//! `Piece::len` 是 `u32`，所以一段超过 4 GiB 的区间必须由多个片段表示。
//! [`PieceTree::push_piece`] 负责自动拆分，调用方不需要知道这个上限存在。
//! 1 GiB 的测试文件仍然只有 1 个片段；只有 > 4 GiB 的文件才会在打开时产生多个片段
//! —— 那个拆分是 O(片段数) 的，与文件大小无关（10 GiB 只有 3 片）。
//!
//! # 不变量
//!
//! 1. 每个片段的 `len > 0`（空片段不入树）；
//! 2. **相邻片段不同源，或同源但偏移不连续**（否则应已合并，见 [`can_merge`]）；
//! 3. 每个节点的 `sub_bytes` / `sub_lines` 等于其左子树的真值；
//! 4. 每个节点的左右子树节点数都不超过总量的 3/4（见 [`DELTA`]）。
//!
//! 后两条由 [`PieceTree::check_invariants`] 自检；测试在每个结构性操作后调用它。

use crate::ids::ByteOffset;

/// 片段的来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    /// 未修改的原文件。
    Original,
    /// 追加式修改缓冲（P2 起使用）。
    Add,
}

/// 一个片段：`Source` 中的 `[offset, offset + len)`。
///
/// `offset` 是 `u64`（SPEC §5.3：全系统偏移统一 `u64`），`len` 是 `u32`
/// （单片上限 4 GiB，超出由 [`PieceTree::push_piece`] 自动拆分）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Piece {
    /// 来源。
    pub source: Source,
    /// 在来源中的起始偏移。
    pub offset: ByteOffset,
    /// 长度（≤ 4 GiB）。
    pub len: u32,
    /// 片段内部**已确认**的行尾数；[`LINE_COUNT_UNKNOWN`] 表示还没数过。
    ///
    /// 为什么缓存它：行号 ↔ 偏移的查询（P3 起每个按键都要用）不必为了知道
    /// 「左边有多少行」而扫描片段内容。`u64` 而不是 `u32`：单片可以到 4 GiB，
    /// 极端情况下（全是 `\n`）能有 40 亿条行尾，超出 `u32`。
    ///
    /// `Original` 片段在打开时是**未知的**（SPEC §6.1：打开不读内容），
    /// 所以它是 [`LINE_COUNT_UNKNOWN`]；索引建完后由 `Document` 回填。
    pub lines: u64,
}

impl Piece {
    /// 片段在来源中的结束偏移（不含）。
    #[inline]
    pub const fn end(&self) -> ByteOffset {
        self.offset + self.len as ByteOffset
    }

    /// 行尾数是否已知。
    #[inline]
    pub const fn lines_known(&self) -> bool {
        self.lines != LINE_COUNT_UNKNOWN
    }

    /// 供树汇总用的行尾数：未知时按 **0** 计。
    ///
    /// # 为什么按 0 而不是按字节数估
    ///
    /// 估算会让同一个偏移算出**两个不同的行号**（估一次、数一次），而 `u64` 行号一旦
    /// 偏了就是静默的几十万行错误（R5 踩过：`offset_of_line` 差 1 就让整屏错位）。
    /// 所以未知就是 0，并且 [`PieceTree::lines_known`] 会如实报 `false` ——
    /// 调用方据此降级为「估算行号」并显示 `≈`，与 R4 的 `LineLookup{exact:false}` 同口径。
    #[inline]
    pub const fn countable_lines(&self) -> u64 {
        if self.lines == LINE_COUNT_UNKNOWN {
            0
        } else {
            self.lines
        }
    }
}

/// 「本片段的 `lines` 还没有被数过」。
///
/// 用一个**不可能被数出来**的值当哨兵：`u64::MAX` 条行尾需要 16 EB 的片段，
/// 而单片上限是 4 GiB。所以它不会与真实值混淆。
pub const LINE_COUNT_UNKNOWN: u64 = u64::MAX;

/// 一次查询得到的一段：`(来源, 来源内偏移, 长度)`。
///
/// 刻意用**值**返回而不是 `&Piece`：调用方只该知道「这段字节从哪来」，
/// 不该知道内部怎么存。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PieceRef {
    /// 来源。
    pub source: Source,
    /// 在来源中的起始偏移。
    pub offset: ByteOffset,
    /// 长度。
    pub len: u32,
}

impl PieceRef {
    /// 结束偏移（不含）。
    #[inline]
    pub const fn end(&self) -> ByteOffset {
        self.offset + self.len as ByteOffset
    }
}

/// 单片长度上限：4 GiB（SPEC §5.3，`Piece::len` 是 `u32`）。
pub const MAX_PIECE_LEN: u64 = u32::MAX as u64;

/// 平衡判据的容差参数：`DELTA = 3` 即「任一子树的**节点数** ≤ 总量的 3/4」。
///
/// 判据按节点数而不是字节数：本模块靠 `build_balanced` 的中点递归建树，
/// 它保证的是「左右子树节点数最多差 1」。片段长度可以相差几百万倍，按字节判会
/// 让一棵完全正确的树报错（实测踩过：`left=1932 total=2403`，但树高仍是 O(log n)）。
///
/// `#[cfg(debug_assertions)]`：唯一用它在 [`check_node`] 里验平衡，而那是 debug-only。
/// 留在 release 只会得到一条「未使用」警告，并让人误以为平衡判据还在运行时跑。
#[cfg(debug_assertions)]
const DELTA: u64 = 3;

// ── 节点 ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
struct Node {
    piece: Piece,
    /// **左子树**的字节数（不是整棵子树 —— 这样 [`Node::total_bytes`] 能一次算完）。
    sub_bytes: u64,
    /// **左子树**的行尾数。
    sub_lines: u64,
    left: Option<Box<Node>>,
    right: Option<Box<Node>>,
}

impl Node {
    fn new(piece: Piece) -> Self {
        Self {
            piece,
            sub_bytes: 0,
            sub_lines: 0,
            left: None,
            right: None,
        }
    }

    /// 子树总字节数。
    #[inline]
    fn total_bytes(&self) -> u64 {
        self.sub_bytes + u64::from(self.piece.len) + total_bytes(&self.right)
    }

    /// 子树总行尾数。
    #[inline]
    fn total_lines(&self) -> u64 {
        self.sub_lines + self.piece.countable_lines() + total_lines(&self.right)
    }

    /// 重算 `sub_bytes` / `sub_lines`。**任何子指针变化之后必须调用**。
    fn refresh(&mut self) {
        self.sub_bytes = total_bytes(&self.left);
        self.sub_lines = total_lines(&self.left);
    }

    /// 子树节点数。
    fn count(&self) -> usize {
        1 + node_count(&self.left) + node_count(&self.right)
    }
}

#[inline]
fn total_bytes(n: &Option<Box<Node>>) -> u64 {
    n.as_ref().map_or(0, |x| x.total_bytes())
}

#[inline]
fn total_lines(n: &Option<Box<Node>>) -> u64 {
    n.as_ref().map_or(0, |x| x.total_lines())
}

#[inline]
fn node_count(n: &Option<Box<Node>>) -> usize {
    n.as_ref().map_or(0, |x| x.count())
}

// ── 树 ────────────────────────────────────────────────────────────────────

/// 片段序列：一棵缓存在左子树字节数 / 行尾数的平衡二叉搜索树。
///
/// 空文档是**空树**（`root == None`），不是「一个零长片段的树」——
/// 零长片段会让 `chunks` 与 `piece_count` 两处都要特殊处理。
#[derive(Clone, Default)]
pub struct PieceTree {
    root: Option<Box<Node>>,
}

impl PieceTree {
    /// 建一棵只含指向原文件全文的片段树。
    ///
    /// 片段数只与文件大小的 4 GiB 粒度有关（10 GiB → 3 片，1 TiB → 256 片），
    /// 与内容无关。打开路径的这一步**不读任何字节**：`len` 来自 `stat`。
    pub fn open_whole(len: u64) -> Self {
        let mut tree = Self::default();
        let mut offset = 0u64;
        while offset < len {
            let take = (len - offset).min(MAX_PIECE_LEN);
            tree.append_raw(Piece {
                source: Source::Original,
                offset,
                len: take as u32,
                lines: LINE_COUNT_UNKNOWN,
            });
            offset += take;
        }
        tree
    }

    /// 建一棵空树。
    pub fn empty() -> Self {
        Self::default()
    }

    /// 文档总字节数。
    #[inline]
    pub fn total_bytes(&self) -> u64 {
        total_bytes(&self.root)
    }

    /// 片段数。
    #[inline]
    pub fn piece_count(&self) -> usize {
        node_count(&self.root)
    }

    /// 是否为空文档。
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    /// 全部片段的行尾数是否都已数过（决定行号是否精确）。
    ///
    /// 打开后立刻是 `false`（SPEC §6.1：打开不读内容）。
    pub fn lines_known(&self) -> bool {
        Self::all_known(&self.root)
    }

    fn all_known(n: &Option<Box<Node>>) -> bool {
        match n {
            None => true,
            Some(node) => {
                node.piece.lines_known()
                    && Self::all_known(&node.left)
                    && Self::all_known(&node.right)
            }
        }
    }

    /// 整个序列的行尾数（未知片段按 0 计）。
    #[inline]
    pub fn total_lines(&self) -> u64 {
        total_lines(&self.root)
    }

    /// 读第 `index` 个片段（0 基）。越界返回 `None`。
    ///
    /// 存在的理由：**让测试能验证树的序列语义**（第 i 个片段是什么）。
    /// 复杂度 O(log n)，与 `chunks` 同一个下降规程。
    pub fn at(&self, index: usize) -> Option<PieceRef> {
        let mut cur = self.root.as_deref();
        let mut want = index;
        loop {
            let node = cur?;
            let left = node_count(&node.left);
            if want < left {
                cur = node.left.as_deref();
            } else if want == left {
                return Some(PieceRef {
                    source: node.piece.source,
                    offset: node.piece.offset,
                    len: node.piece.len,
                });
            } else {
                want -= left + 1;
                cur = node.right.as_deref();
            }
        }
    }

    /// 遍历全部片段（诊断与测试用）。
    pub fn all_pieces(&self) -> AllPieces<'_> {
        let mut stack = Vec::with_capacity(16);
        push_left_spine(&mut stack, self.root.as_deref());
        AllPieces { stack }
    }

    /// 把 `[start, end)` 切成 `(来源, 偏移, 长度)` 序列，**不复制任何字节**。
    ///
    /// 区间按 `total_bytes` 裁剪：`end` 超出末尾时截到末尾，`start >= end` 时为空。
    /// 这是读取的唯一入口 —— 渲染、索引、搜索都从这里拿到「要读哪些段」。
    ///
    /// 复杂度 `O(log n + k)`（`k` = 命中的片段数）。
    pub fn chunks(&self, start: ByteOffset, end: ByteOffset) -> Chunks<'_> {
        let total = self.total_bytes();
        let start = start.min(total);
        let end = end.min(total);
        if start >= end {
            return Chunks::done_iter();
        }
        // 下降定位：`remaining` 是 `start` 相对当前子树起点的偏移。
        let mut remaining = start;
        let mut cur = self.root.as_deref();
        let mut stack: Vec<&Node> = Vec::with_capacity(16);
        let node = loop {
            let Some(node) = cur else {
                // `start < total_bytes` 保证到不了这里（防御性返回空）。
                return Chunks::done_iter();
            };
            let left_bytes = node.sub_bytes;
            let piece_end = left_bytes + u64::from(node.piece.len);
            if remaining < left_bytes {
                stack.push(node);
                cur = node.left.as_deref();
            } else if remaining < piece_end {
                break node;
            } else {
                remaining -= piece_end;
                cur = node.right.as_deref();
            }
        };
        let local = remaining - node.sub_bytes;
        // 迭代顺序：本片段 → 其右子树 → 栈里往上走的祖先（及其右子树）。
        stack.push(node);
        Chunks {
            stack,
            local,
            pos: start,
            end,
        }
    }

    /// 追加一个片段到**末尾**，必要时拆分（单片 ≤ 4 GiB）并合并（SPEC §6.2）。
    ///
    /// 合并规则：**若新片段与前一片段同源且偏移连续，则合并。**
    pub fn push_piece(&mut self, piece: Piece) -> &mut Self {
        let mut offset = piece.offset;
        let mut remaining = u64::from(piece.len);
        while remaining > 0 {
            let take = remaining.min(MAX_PIECE_LEN);
            // 拆分时行尾数无法均分：只有**完整保留原值**的最后一段能继承它。
            let lines = if remaining == take {
                piece.lines
            } else {
                LINE_COUNT_UNKNOWN
            };
            self.append_raw(Piece {
                source: piece.source,
                offset,
                len: take as u32,
                lines,
            });
            offset += take;
            remaining -= take;
        }
        self
    }

    /// 在末尾追加一个片段，并尝试与前邻合并。
    fn append_raw(&mut self, piece: Piece) {
        if piece.len == 0 {
            return;
        }
        // 与前邻合并（只在「末尾追加」这一条路径上做，成本 O(1) 摊到总长上）。
        let merged = self.last_piece_mut().filter(|prev| can_merge(prev, &piece));
        if let Some(prev) = merged {
            prev.lines = if prev.lines_known() && piece.lines_known() {
                prev.lines + piece.lines
            } else {
                LINE_COUNT_UNKNOWN
            };
            prev.len += piece.len;
            refresh_all(&mut self.root);
            return;
        }
        let pieces: Vec<Piece> = self.all_pieces_full().chain([piece]).collect();
        *self = Self::build_balanced(&pieces);
    }

    /// 末尾那个片段（可变）。O(log n)。
    fn last_piece_mut(&mut self) -> Option<&mut Piece> {
        let mut cur = self.root.as_mut()?;
        loop {
            if cur.right.is_none() {
                return Some(&mut cur.piece);
            }
            cur = cur.right.as_mut()?;
        }
    }

    /// 在文档偏移 `pos` 处**插入**一个片段（`pos` 必须落在片段边界上，或等于总长）。
    ///
    /// 复杂度 O(k)（k = 片段数）—— 见模块文档的「平衡：重建，不是旋转」。
    /// 追加是它在 `pos == total_bytes` 时的特例，走同一条路径而不是两份实现：
    /// 分两份迟早有一份先烂。
    ///
    /// # 合并
    ///
    /// 插入后由 [`normalize_pieces`] 统一合并（**唯一的合并实现**）。第一版在
    /// 这里就地做了「改左邻长度 + 删右邻」，行尾数由另一条分支算，结果与
    /// `normalize` 的口径不一致（合并后行数丢了）—— 单测抓出来的。
    pub fn insert_at(&mut self, pos: ByteOffset, piece: Piece) -> &mut Self {
        debug_assert!(piece.len > 0, "空片段不该入树");
        debug_assert!(pos <= self.total_bytes(), "插入点越界：{pos} > {}", self.total_bytes());
        let pieces: Vec<Piece> = {
            let mut out: Vec<Piece> = Vec::with_capacity(self.piece_count() + 2);
            let mut acc = 0u64;
            let mut inserted = false;
            for p in self.all_pieces_full() {
                let p_start = acc;
                let p_end = acc + u64::from(p.len);
                acc = p_end;
                if !inserted && pos == p_start {
                    out.push(piece);
                    inserted = true;
                }
                if !inserted && p_start < pos && pos < p_end {
                    // 落在片段内部：一分为二，缝里插新片段。
                    let local = (pos - p_start) as u32;
                    out.push(Piece {
                        len: local,
                        lines: LINE_COUNT_UNKNOWN,
                        ..p
                    });
                    out.push(piece);
                    out.push(Piece {
                        offset: p.offset + u64::from(local),
                        len: p.len - local,
                        lines: LINE_COUNT_UNKNOWN,
                        ..p
                    });
                    inserted = true;
                } else {
                    out.push(p);
                }
            }
            if !inserted {
                // `pos == total_bytes`：追加。
                out.push(piece);
            }
            out
        };
        *self = Self::build_balanced(&normalize_pieces(pieces));
        self
    }

    /// 把 `[start, end)` 从序列里**删除**。返回被删掉的字节数（区间按总长裁剪）。
    ///
    /// 复杂度 O(k)。见模块文档。用「收集 → 重建」而不是「逐个原地删」，理由是：
    /// 后者要求「删掉一段之后，后面所有偏移立刻失效」这条修正处处正确，极易错一位
    /// （本模块第一版就错了：删 5 片里的 20 字节，结果总长少了 25）。一次收集 +
    /// 一次重建，**正确性只依赖一个循环**。
    pub fn remove_range(&mut self, start: ByteOffset, end: ByteOffset) -> u64 {
        let total = self.total_bytes();
        let start = start.min(total);
        let end = end.min(total);
        if start >= end {
            return 0;
        }
        let removed = end - start;
        let mut out: Vec<Piece> = Vec::with_capacity(self.piece_count());
        let mut pos = 0u64;
        for p in self.all_pieces_full() {
            let p_start = pos;
            let p_end = pos + u64::from(p.len);
            pos = p_end;
            if p_end <= start || p_start >= end {
                // 完全不在删除区间内：原样保留。
                out.push(p);
                continue;
            }
            // 左残段：区间起点之前的字节。
            if p_start < start {
                out.push(Piece {
                    len: (start - p_start) as u32,
                    // 切点可能落在行尾中间 —— 残段的行尾数不可信。
                    lines: LINE_COUNT_UNKNOWN,
                    ..p
                });
            }
            // 右残段：区间终点之后的字节。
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
        // 重建后相邻残段可能变得可合并（例如删掉的正好是中间那段 Add），
        // 交给 `normalize_pieces` 一并处理。
        *self = Self::build_balanced(&normalize_pieces(out));
        removed
    }

    /// 规范化：合并所有可合并的相邻片段，丢掉空片段。幂等。
    ///
    /// O(n)。`insert_at` / `remove_range` 内部已经调过它，所以这个公开入口留给
    /// 「编辑事务结束」这类需要显式收口的场合。
    pub fn normalize(&mut self) -> &mut Self {
        let pieces: Vec<Piece> = self.all_pieces_full().collect();
        *self = Self::build_balanced(&normalize_pieces(pieces));
        self
    }

    /// 中序遍历出**完整** `Piece`（含 `lines`）。
    fn all_pieces_full(&self) -> AllPiecesFull<'_> {
        let mut stack = Vec::with_capacity(16);
        push_left_spine(&mut stack, self.root.as_deref());
        AllPiecesFull { stack }
    }

    /// 由一条**已规范化**的片段序列建一棵平衡树。O(n)。
    ///
    /// 用「中点递归」而不是逐个插入：逐个插入是 O(n log n)，中点法是 O(n)
    /// 且天然平衡（左右子树节点数最多差 1）。
    fn build_balanced(pieces: &[Piece]) -> Self {
        Self {
            root: balanced_from(pieces),
        }
    }

    /// 按文档顺序摊平全部片段（含 `lines`）。O(k)。
    ///
    /// 供 [`crate::edit::apply_ops`] 用：一次事务只摊平**一次**、重建**一次**，
    /// 而不是逐条编辑各付一次 —— 那正是 P1 留下的 O(n·k) 债。
    pub fn pieces_in_order(&self) -> Vec<Piece> {
        self.all_pieces_full().collect()
    }

    /// 用一条新序列**整体替换**内容（规范化 + 中点重建各一次）。O(k)。
    ///
    /// 调用方保证 `pieces` 的字节顺序就是文档顺序；本函数会做规范化（合并相邻的
    /// 同源连续片段），所以传进来「该合的没合」也没关系。
    pub fn replace_all(&mut self, pieces: Vec<Piece>) {
        *self = Self::build_balanced(&normalize_pieces(pieces));
    }

    /// 结构性自检：汇总正确 + 平衡判据成立 + 相邻片段不可合并。
    ///
    /// 只在 `debug_assertions` 下真的检查（release 里是空函数）。
    /// **所有单测**在每个结构性操作之后调它；生产代码不调（成本 O(n)）。
    #[cfg(debug_assertions)]
    pub fn check_invariants(&self) {
        let (bytes, lines, _nodes, _last) = check_node(&self.root);
        debug_assert_eq!(bytes, self.total_bytes(), "根汇总与 total_bytes 不符");
        debug_assert_eq!(lines, self.total_lines(), "根汇总与 total_lines 不符");
    }

    /// release 下的空实现，让调用点不必写 `cfg`。
    #[cfg(not(debug_assertions))]
    pub fn check_invariants(&self) {}

    /// 供测试构造「中间有可合并对」的局面（绕过 `normalize`）。
    #[cfg(test)]
    fn rebuild_from(&mut self, pieces: Vec<Piece>) {
        *self = Self::build_balanced(&normalize_pieces(pieces));
    }

    /// 供测试直接建一棵**未规范化**的树（验证 `normalize` 真的在合并）。
    #[cfg(test)]
    fn build_unchecked(pieces: Vec<Piece>) -> Self {
        Self::build_balanced(&pieces)
    }
}

impl std::fmt::Debug for PieceTree {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PieceTree")
            .field("pieces", &self.piece_count())
            .field("bytes", &self.total_bytes())
            .field("lines", &self.total_lines())
            .field("lines_known", &self.lines_known())
            .finish()
    }
}

// ── 迭代器 ────────────────────────────────────────────────────────────────

/// [`PieceTree::all_pieces`] 的迭代器（只给 `PieceRef`）。
pub struct AllPieces<'a> {
    stack: Vec<&'a Node>,
}

impl Iterator for AllPieces<'_> {
    type Item = PieceRef;

    fn next(&mut self) -> Option<PieceRef> {
        let n = self.stack.pop()?;
        push_left_spine(&mut self.stack, n.right.as_deref());
        Some(PieceRef {
            source: n.piece.source,
            offset: n.piece.offset,
            len: n.piece.len,
        })
    }
}

/// [`PieceTree::all_pieces_full`] 的迭代器（带 `lines`）。
struct AllPiecesFull<'a> {
    stack: Vec<&'a Node>,
}

impl Iterator for AllPiecesFull<'_> {
    type Item = Piece;

    fn next(&mut self) -> Option<Piece> {
        let n = self.stack.pop()?;
        push_left_spine(&mut self.stack, n.right.as_deref());
        Some(n.piece)
    }
}

/// 把 `node` 及其左子树全部压栈（中序遍历的标准起手）。
fn push_left_spine<'a>(stack: &mut Vec<&'a Node>, mut node: Option<&'a Node>) {
    while let Some(n) = node {
        stack.push(n);
        node = n.left.as_deref();
    }
}

/// [`PieceTree::chunks`] 的迭代器。
pub struct Chunks<'a> {
    /// 中序栈。栈顶是下一个要产出的节点（或下一个还要往上走的祖先）。
    stack: Vec<&'a Node>,
    /// 栈顶节点内「从哪开始取」的局部偏移（只有第一个非 0）。
    local: u64,
    /// 当前文档位置。
    pos: u64,
    /// 区间终点（文档坐标）。
    end: u64,
}

impl Chunks<'_> {
    fn done_iter() -> Self {
        Self {
            stack: Vec::new(),
            local: 0,
            pos: 0,
            end: 0,
        }
    }
}

impl Iterator for Chunks<'_> {
    type Item = PieceRef;

    fn next(&mut self) -> Option<PieceRef> {
        if self.pos >= self.end {
            return None;
        }
        let n = self.stack.pop()?;
        let local = std::mem::take(&mut self.local);

        let piece_remaining = u64::from(n.piece.len) - local;
        let take = piece_remaining.min(self.end - self.pos);
        debug_assert!(take > 0, "空片段不该出现在树里");

        // 弹出本节点后：压它的右子树的左脊（中序后继）。
        push_left_spine(&mut self.stack, n.right.as_deref());

        let out = PieceRef {
            source: n.piece.source,
            offset: n.piece.offset + local,
            // take ≤ piece.len ≤ u32::MAX，转换安全。
            len: take as u32,
        };
        self.pos += take;
        debug_assert!(
            take == piece_remaining || self.pos >= self.end,
            "片段取了一半却还没到区间终点"
        );
        Some(out)
    }
}

// ── 规范化与自检 ──────────────────────────────────────────────────────────

/// 相邻两个片段能否合并（SPEC §6.2 的合并规则）。
#[inline]
fn can_merge(prev: &Piece, next: &Piece) -> bool {
    prev.source == next.source
        && prev.len > 0
        && next.len > 0
        // 偏移连续，且合并后不超过单片上限
        && prev.offset + prev.len as u64 == next.offset
        && (prev.len as u64 + next.len as u64) <= MAX_PIECE_LEN
}

/// 合并所有可合并的相邻片段、丢掉空片段。返回新序列（不建树）。
///
/// **本模块唯一的合并实现。** 插入/删除都经它，所以两条路径不可能给出不同答案。
fn normalize_pieces(pieces: Vec<Piece>) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::with_capacity(pieces.len());
    for p in pieces {
        if p.len == 0 {
            continue;
        }
        match out.last_mut() {
            Some(prev) if can_merge(prev, &p) => {
                // 两段都数过行尾才认总数，否则未知。
                prev.lines = if prev.lines_known() && p.lines_known() {
                    prev.lines + p.lines
                } else {
                    LINE_COUNT_UNKNOWN
                };
                prev.len += p.len;
            }
            _ => out.push(p),
        }
    }
    out
}

/// 中点递归建平衡树。
fn balanced_from(pieces: &[Piece]) -> Option<Box<Node>> {
    if pieces.is_empty() {
        return None;
    }
    let mid = pieces.len() / 2;
    let mut node = Node::new(pieces[mid]);
    node.left = balanced_from(&pieces[..mid]);
    node.right = balanced_from(&pieces[mid + 1..]);
    node.refresh();
    Some(Box::new(node))
}

/// 全树重算汇总（只在前邻合并时调用：那一步改了某片段的长度，它的祖先缓存全失效）。
fn refresh_all(node: &mut Option<Box<Node>>) {
    let Some(n) = node.as_mut() else {
        return;
    };
    refresh_all(&mut n.left);
    refresh_all(&mut n.right);
    n.refresh();
}

/// 递归自检：返回 `(子树字节数, 子树行尾数, 子树节点数, 最后一片)`。
#[cfg(debug_assertions)]
fn check_node(node: &Option<Box<Node>>) -> (u64, u64, u64, Option<Piece>) {
    let Some(n) = node else {
        return (0, 0, 0, None);
    };
    assert!(n.piece.len > 0, "空片段不该入树");
    let (lb, ll, lb_nodes, l_last) = check_node(&n.left);
    let (rb, rl, rb_nodes, r_last) = check_node(&n.right);
    assert_eq!(n.sub_bytes, lb, "缓存 sub_bytes 与左子树不符");
    assert_eq!(n.sub_lines, ll, "缓存 sub_lines 与左子树不符");

    // 相邻片段不可合并（不变量 2）。
    if let Some(prev) = l_last {
        assert!(!can_merge(&prev, &n.piece), "可合并的相邻片段出现在左边界");
    }
    if let Some(first) = first_piece(&n.right) {
        assert!(!can_merge(&n.piece, &first), "可合并的相邻片段出现在右边界");
    }

    let total_nodes = lb_nodes + 1 + rb_nodes;
    // 平衡判据按**节点数**：`build_balanced` 的中点递归保证「左右节点数最多差 1」。
    assert!(
        lb_nodes * 4 <= total_nodes * DELTA + 1,
        "左子树过重：left={lb_nodes} total={total_nodes}"
    );
    assert!(
        rb_nodes * 4 <= total_nodes * DELTA + 1,
        "右子树过重：right={rb_nodes} total={total_nodes}"
    );

    let last = r_last.or(Some(n.piece));
    (
        lb + u64::from(n.piece.len) + rb,
        ll + n.piece.countable_lines() + rl,
        total_nodes,
        last,
    )
}

#[cfg(debug_assertions)]
fn first_piece(node: &Option<Box<Node>>) -> Option<Piece> {
    let mut cur = node.as_deref();
    loop {
        let n = cur?;
        if n.left.is_none() {
            return Some(n.piece);
        }
        cur = n.left.as_deref();
    }
}

#[cfg(test)]
mod tests;
