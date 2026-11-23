//! 文档的**片段序列**（片段树）。
//!
//! # 结构取舍：本阶段用 `Vec` + 前缀和，不是平衡树
//!
//! SPEC §5.1 把「为什么选片段树而不是连续缓冲/绳索」讲透了：只有「引用不可变来源」
//! 才能让**打开是 O(1)**。但「片段树」里的**树**是编辑阶段（R2）才需要的东西——
//! 只有当片段数随编辑增长到成千上万、且要求 O(log n) 的插入/偏移查询时，平衡树
//! （红黑或 AVL，节点缓存子树字节数）才值得它的复杂度。
//!
//! 本阶段只读，片段数恒为 1。因此这里用 `Vec<Piece>` + 前缀和：
//!
//! | 操作 | `Vec` + 前缀和 | 平衡树 |
//! |---|---|---|
//! | 打开 | **O(1)** | O(1) |
//! | `chunks(range)` | O(log n + k)（二分定位） | O(log n + k) |
//! | 编辑（拆分/合并）| O(n) | O(log n) |
//!
//! **无痛换树的约束**：所有查询只经 [`PieceTree::chunks`] / [`PieceTree::total_bytes`] /
//! [`PieceTree::piece_count`]，内部字段一律私有，不暴露 `&[Piece]`。
//! `chunks()` 返回的是**值**（[`PieceRef`]，12 字节），不借用内部容器 —— 换成平衡树时
//! 迭代器可以改成按需下降，调用方一行都不用改。
//!
//! # 单片上限 4 GiB（SPEC §5.3）
//!
//! `Piece::len` 是 `u32`，所以一段超过 4 GiB 的区间必须由多个片段表示。
//! [`PieceTree::push_piece`] 负责自动拆分，调用方不需要知道这个上限存在。
//! 注意：1 GiB 的测试文件仍然只有 1 个片段；只有 > 4 GiB 的文件才会在打开时
//! 产生多个片段 —— 而那个拆分是 O(片段数) 的，与文件大小无关（4 GiB 一个片段，
//! 即使 1 TB 也只有 256 个片段）。

use crate::ids::ByteOffset;

/// 片段的来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    /// 未修改的原文件。
    Original,
    /// 追加式修改缓冲（R2 起使用）。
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
}

impl Piece {
    /// 片段在来源中的结束偏移（不含）。
    #[inline]
    pub const fn end(&self) -> ByteOffset {
        self.offset + self.len as ByteOffset
    }
}

/// 一次查询得到的一段：`(来源, 来源内偏移, 长度)`。
///
/// 刻意用**值**返回而不是 `&Piece`：调用方只该知道「这段字节从哪来」，
/// 不该知道内部怎么存（这样才能把 `Vec` 换成平衡树）。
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

/// 片段序列。
///
/// 不变量（`normalize` 维持）：
/// 1. `pieces` 非空时，每个 `len > 0`；
/// 2. 相邻片段不同源、或同源但偏移不连续（否则应已合并，SPEC §6.2）；
/// 3. `total_bytes == Σ len`，由 `prefix` 缓存。
#[derive(Debug, Clone, Default)]
pub struct PieceTree {
    pieces: Vec<Piece>,
    /// `prefix[i] = Σ pieces[0..i].len`。长度 `pieces.len() + 1`。
    ///
    /// `pub(crate)`：R4 的行索引要按片段边界切分扫描（一个 L1 区间可能横跨
    /// 多个片段），而它只需要读这张表，不需要**改**片段序列 —— 所以放开可见性
    /// 到 crate 内，而不是给 `PieceTree` 加一个只会被索引用到的公开方法。
    pub(crate) prefix: Vec<u64>,
}

impl PieceTree {
    /// 建一棵只含一个指向原文件全文的片段树，**O(1)**（片段数只与文件大小的
    /// 4 GiB 粒度有关，与内容无关）。
    pub fn open_whole(len: u64) -> Self {
        let mut tree = Self::default();
        let mut offset = 0u64;
        while offset < len {
            let take = (len - offset).min(MAX_PIECE_LEN);
            tree.push_piece(Piece {
                source: Source::Original,
                offset,
                len: take as u32,
            });
            offset += take;
        }
        tree.normalize();
        tree
    }

    /// 建一棵空树。
    pub fn empty() -> Self {
        Self::default()
    }

    /// 文档总字节数。
    #[inline]
    pub fn total_bytes(&self) -> u64 {
        self.prefix.last().copied().unwrap_or(0)
    }

    /// 片段数。
    #[inline]
    pub fn piece_count(&self) -> usize {
        self.pieces.len()
    }

    /// 是否为空文档。
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.pieces.is_empty()
    }

    /// 把 `[start, end)` 切成 `(来源, 偏移, 长度)` 序列，**不复制任何字节**。
    ///
    /// 区间按 `total_bytes` 裁剪：`end` 超出末尾时截到末尾，`start >= end` 时为空。
    /// 这是读取的唯一入口 —— 渲染、索引、搜索都从这里拿到「要读哪些段」。
    pub fn chunks(&self, start: ByteOffset, end: ByteOffset) -> Chunks<'_> {
        let total = self.total_bytes();
        let start = start.min(total);
        let end = end.min(total);
        if start >= end {
            return Chunks {
                tree: self,
                index: self.pieces.len(),
                pos: start,
                end: start,
            };
        }
        // 二分定位：在「片段起点」数组 `prefix[..n]` 上找最后一个 `<= start` 的下标，
        // 即覆盖 `start` 的片段。
        //
        // 注意不能对包含末尾哨兵的整个 `prefix` 做 `partition_point(|p| p <= start)`：
        // `prefix[0] == 0` 会让 `start == 0` 命中下标 1（首个片段的终点），差一位。
        // 这里显式排除哨兵，再取「最后一个 <= start」的位置。
        let n = self.pieces.len();
        let starts = &self.prefix[..n];
        // `partition_point` 返回第一个 `> start` 的下标；减 1 得到覆盖 start 的片段。
        // `starts[0] == 0 <= start` 恒成立，所以减 1 不会下溢。
        let index = starts.partition_point(|&p| p <= start) - 1;
        Chunks {
            tree: self,
            index,
            pos: start,
            end,
        }
    }

    /// 追加一个片段，必要时拆分（单片 ≤ 4 GiB）并合并（SPEC §6.2）。
    ///
    /// 合并规则：**若新片段与前一片段同源且偏移连续，则合并。**
    /// 这是编辑阶段不碎片化的唯一保障（R2 会大量走这条路径）。
    pub fn push_piece(&mut self, piece: Piece) -> &mut Self {
        let mut offset = piece.offset;
        let mut remaining = piece.len as u64;
        while remaining > 0 {
            let take = remaining.min(MAX_PIECE_LEN);
            let p = Piece {
                source: piece.source,
                offset,
                len: take as u32,
            };
            self.push_raw(p);
            offset += take;
            remaining -= take;
        }
        self
    }

    /// 追加一个不拆分的片段（内部用；长度必须已 ≤ 4 GiB）。
    ///
    /// 维护 `prefix`：`prefix[i]` 是第 i 个片段的**起始文档偏移**，
    /// 另有一个末尾哨兵 `prefix[pieces.len()] == total_bytes`。
    fn push_raw(&mut self, piece: Piece) {
        if piece.len == 0 {
            return;
        }
        if self.prefix.is_empty() {
            self.prefix.push(0);
        }
        let acc = *self.prefix.last().expect("prefix 至少有一个元素");
        let next = acc + piece.len as u64;
        if let Some(last) = self.pieces.last_mut() {
            if can_merge(last, &piece) {
                last.len += piece.len;
                // 末尾哨兵右移；片段起点不变，故无需改中间项。
                *self.prefix.last_mut().expect("prefix 与 pieces 同步") = next;
                return;
            }
        }
        // 新片段起点 = 当前末尾哨兵值。
        self.pieces.push(piece);
        self.prefix.push(next);
    }

    /// 规范化：合并可合并的相邻片段，丢掉空片段。
    ///
    /// 幂等：`normalize(normalize(x)) == normalize(x)`。单测覆盖。
    pub fn normalize(&mut self) -> &mut Self {
        if self.pieces.len() < 2 && self.pieces.iter().all(|p| p.len > 0) {
            return self;
        }
        let pieces = std::mem::take(&mut self.pieces);
        self.prefix.clear();
        for p in pieces {
            self.push_raw(p);
        }
        self
    }

    /// 遍历全部片段（诊断用：确认片段序列的形状，不暴露内部容器）。
    pub fn all_pieces(&self) -> impl Iterator<Item = PieceRef> + '_ {
        self.pieces.iter().map(|p| PieceRef {
            source: p.source,
            offset: p.offset,
            len: p.len,
        })
    }
}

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

/// [`PieceTree::chunks`] 的迭代器。
///
/// 隐含假设：`Vec` 版本下 `index` 前的片段不再变化（只读阶段成立）。换成平衡树时
/// 这里改成「按需下降」，对外签名不变。
pub struct Chunks<'a> {
    tree: &'a PieceTree,
    /// 当前片段下标。
    index: usize,
    /// 当前读取位置（文档坐标）。
    pos: u64,
    /// 区间终点（文档坐标）。
    end: u64,
}

impl Iterator for Chunks<'_> {
    type Item = PieceRef;

    fn next(&mut self) -> Option<PieceRef> {
        if self.pos >= self.end {
            return None;
        }
        let piece = *self.tree.pieces.get(self.index)?;
        // `prefix[i]` 是第 i 个片段的起始文档偏移（见 `push_raw`）。
        let piece_start = *self.tree.prefix.get(self.index)?;
        let piece_end = piece_start + piece.len as u64;
        debug_assert!(
            self.pos >= piece_start && self.pos <= piece_end,
            "游标 {pos} 越出片段 [{piece_start},{piece_end})",
            pos = self.pos
        );

        let local = self.pos - piece_start;
        let take = (piece.len as u64 - local).min(self.end - self.pos);
        debug_assert!(take > 0, "空片段不该出现在规范化后的树里");

        let out = PieceRef {
            source: piece.source,
            offset: piece.offset + local,
            // take ≤ piece.len ≤ u32::MAX，转换安全
            len: take as u32,
        };
        self.pos += take;
        if self.pos >= piece_end {
            self.index += 1;
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(tree: &PieceTree, start: u64, end: u64) -> Vec<(Source, u64, u32)> {
        tree.chunks(start, end)
            .map(|p| (p.source, p.offset, p.len))
            .collect()
    }

    #[test]
    fn open_whole_is_one_piece_for_normal_files() {
        for len in [0u64, 1, 8 * 1024 * 1024, 1 << 30] {
            let t = PieceTree::open_whole(len);
            assert_eq!(t.total_bytes(), len);
            // 1 GiB 仍是一片：单片上限 4 GiB 之内
            assert_eq!(t.piece_count(), if len == 0 { 0 } else { 1 }, "len={len}");
        }
    }

    #[test]
    fn open_whole_splits_above_4gib() {
        // 10 GiB → 3 片（4 + 4 + 2）；这是「与文件大小无关」里唯一与大小有关的那部分，
        // 但它按 4 GiB 步进，即使 1 TB 也只有 256 片。
        let len = 10 * (1u64 << 30);
        let t = PieceTree::open_whole(len);
        assert_eq!(t.total_bytes(), len);
        assert_eq!(t.piece_count(), 3);
        let lens: Vec<u32> = t.all_pieces().map(|p| p.len).collect();
        assert_eq!(
            lens,
            vec![u32::MAX, u32::MAX, (len - 2 * MAX_PIECE_LEN) as u32]
        );
        // 片段起点必须严格衔接
        let mut expect = 0u64;
        for p in t.all_pieces() {
            assert_eq!(p.offset, expect);
            expect += p.len as u64;
        }
        assert_eq!(expect, len);
    }

    #[test]
    fn chunks_cover_the_requested_range_exactly() {
        let t = PieceTree::open_whole(1000);
        let got = collect(&t, 100, 250);
        assert_eq!(got, vec![(Source::Original, 100, 150)]);

        // 全量
        let got = collect(&t, 0, 1000);
        assert_eq!(got, vec![(Source::Original, 0, 1000)]);

        // 越界被裁剪
        let got = collect(&t, 990, 5000);
        assert_eq!(got, vec![(Source::Original, 990, 10)]);

        // 反向 / 空区间
        assert!(collect(&t, 500, 500).is_empty());
        assert!(collect(&t, 600, 500).is_empty());
        assert!(collect(&t, 2000, 3000).is_empty());
    }

    #[test]
    fn chunks_across_pieces_are_aligned_without_copying() {
        let mut t = PieceTree::open_whole(0);
        t.push_piece(Piece {
            source: Source::Original,
            offset: 0,
            len: 100,
        });
        t.push_piece(Piece {
            source: Source::Add,
            offset: 0,
            len: 50,
        });
        t.push_piece(Piece {
            source: Source::Original,
            offset: 100,
            len: 100,
        });
        assert_eq!(t.total_bytes(), 250);
        assert_eq!(t.piece_count(), 3);

        // 跨三个片段取 120 字节，起点落在第一个片段内
        let got = collect(&t, 80, 200);
        assert_eq!(
            got,
            vec![
                (Source::Original, 80, 20),  // 第一片剩下 20
                (Source::Add, 0, 50),        // 整个第二片
                (Source::Original, 100, 50), // 第三片取前 50
            ]
        );
        // 总长必须等于请求长度（不重不漏）
        let sum: u64 = got.iter().map(|(_, _, l)| *l as u64).sum();
        assert_eq!(sum, 120);
    }

    #[test]
    fn push_piece_merges_contiguous_same_source() {
        let mut t = PieceTree::open_whole(0);
        t.push_piece(Piece {
            source: Source::Original,
            offset: 0,
            len: 10,
        });
        t.push_piece(Piece {
            source: Source::Original,
            offset: 10, // 连续
            len: 10,
        });
        assert_eq!(t.piece_count(), 1, "同源连续应合并（SPEC §6.2）");
        assert_eq!(t.total_bytes(), 20);

        // 同源但不连续 → 不合并
        t.push_piece(Piece {
            source: Source::Original,
            offset: 100,
            len: 5,
        });
        assert_eq!(t.piece_count(), 2);

        // 不同源但偏移看起来连续 → 不合并（来源不同就是不同来源）
        t.push_piece(Piece {
            source: Source::Add,
            offset: 0,
            len: 5,
        });
        assert_eq!(t.piece_count(), 3);
    }

    #[test]
    fn push_piece_splits_oversized_pieces() {
        let mut t = PieceTree::open_whole(0);
        t.push_piece(Piece {
            source: Source::Add,
            offset: 7,
            len: 5, // 只有 5 字节，无法构造真正的 >4 GiB 输入
        });
        assert_eq!(t.total_bytes(), 5);
        // 真实拆分由 open_whole 覆盖（见 open_whole_splits_above_4gib）；
        // 这里验证「拆分点的偏移是连续的」，即拆分不改变字节序列。
        let mut t = PieceTree::open_whole(0);
        let big = 3 * MAX_PIECE_LEN;
        let mut offset = 0u64;
        while offset < big {
            let take = (big - offset).min(MAX_PIECE_LEN);
            t.push_piece(Piece {
                source: Source::Original,
                offset,
                len: take as u32,
            });
            offset += take;
        }
        assert_eq!(t.total_bytes(), big);
        assert_eq!(t.piece_count(), 3);
        let starts: Vec<u64> = t.all_pieces().map(|p| p.offset).collect();
        assert_eq!(starts, vec![0, MAX_PIECE_LEN, 2 * MAX_PIECE_LEN]);
    }

    #[test]
    fn empty_pieces_are_ignored() {
        let mut t = PieceTree::open_whole(0);
        t.push_piece(Piece {
            source: Source::Original,
            offset: 0,
            len: 0,
        });
        assert_eq!(t.piece_count(), 0);
        assert!(t.is_empty());
        assert_eq!(t.total_bytes(), 0);
    }

    #[test]
    fn normalize_is_idempotent_and_merges() {
        // 人为制造碎片：`push_raw` 会在 push 时就尝试合并，所以要构造「可合并但
        // 当时不可合并」的局面 —— 先分别 push 三个不连续的片段，再把中间那个的
        // 偏移改成与前一个连续，然后 normalize。
        let mut t = PieceTree::open_whole(0);
        t.push_raw(Piece {
            source: Source::Original,
            offset: 0,
            len: 4,
        });
        t.push_raw(Piece {
            source: Source::Original,
            offset: 100, // 不连续 → 不合并
            len: 4,
        });
        t.push_raw(Piece {
            source: Source::Add,
            offset: 0,
            len: 4,
        });
        assert_eq!(t.piece_count(), 3);
        assert_eq!(t.total_bytes(), 12);

        // 直接改内部状态模拟编辑留下的碎片（`tests` 模块可以访问私有字段）。
        t.pieces[1].offset = 4; // 现在与第一片同源且连续
        assert_eq!(t.piece_count(), 3, "改字段本身不会触发合并");

        t.normalize();
        assert_eq!(t.piece_count(), 2, "前两片应合并");
        assert_eq!(t.total_bytes(), 12);

        t.normalize();
        assert_eq!(t.piece_count(), 2, "normalize 必须幂等");
        assert_eq!(t.total_bytes(), 12);
        // 合并后第一片的长度是 8，偏移从 4 起
        let first = t.all_pieces().next().unwrap();
        assert_eq!((first.offset, first.len), (0, 8));
    }

    #[test]
    fn chunks_iterator_handles_boundaries() {
        let mut t = PieceTree::open_whole(0);
        t.push_piece(Piece {
            source: Source::Original,
            offset: 0,
            len: 10,
        });
        t.push_piece(Piece {
            source: Source::Add,
            offset: 0,
            len: 10,
        });
        // 起点正好在片段边界
        let got = collect(&t, 10, 15);
        assert_eq!(got, vec![(Source::Add, 0, 5)]);
        // 终点正好在片段边界
        let got = collect(&t, 5, 10);
        assert_eq!(got, vec![(Source::Original, 5, 5)]);
        // 整棵树
        let got = collect(&t, 0, 20);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], (Source::Original, 0, 10));
        assert_eq!(got[1], (Source::Add, 0, 10));
    }

    #[test]
    fn total_bytes_matches_prefix_sum_on_many_pieces() {
        let mut t = PieceTree::open_whole(0);
        let mut expect = 0u64;
        for i in 0..50u32 {
            t.push_piece(Piece {
                source: if i % 2 == 0 {
                    Source::Original
                } else {
                    Source::Add
                },
                offset: u64::from(i) * 100,
                len: 100,
            });
            expect += 100;
            assert_eq!(t.total_bytes(), expect);
        }
        assert_eq!(t.piece_count(), 50);
        // 逐片取，长度总和必须等于总字节
        let sum: u64 = t.chunks(0, t.total_bytes()).map(|p| p.len as u64).sum();
        assert_eq!(sum, expect);
    }
}
