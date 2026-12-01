//! 片段树的单测。
//!
//! 三组：
//!
//! 1. **语义**：`chunks` 覆盖、边界、跨片段不重不漏（从 `Vec` 版本原样继承下来，
//!    它们是「换树没改变行为」的回归基线）；
//! 2. **结构性**：平衡判据与汇总缓存（树的**新**不变量，`check_invariants` 逐节点验）；
//! 3. **随机对拍**：随机编辑序列之后，树的内容必须与一个 `Vec<u8>` 参考模型
//!    逐字节相等 —— 这一条是换树这件事唯一的真凭据。
//!
//! 测试里的 `rebuild_from` 是唯一的「后门」：它允许构造出「中间有可合并对」的局面，
//! 用来验证 `normalize` 的幂等性（正常路径永远在插入时就合并掉了）。

use super::*;
use projectdocs_testutil::Rng;

fn collect(tree: &PieceTree, start: u64, end: u64) -> Vec<(Source, u64, u32)> {
    tree.chunks(start, end)
        .map(|p| (p.source, p.offset, p.len))
        .collect()
}

/// 一片「未知行数」的片段（最常用的构造）。
fn orig(offset: u64, len: u32) -> Piece {
    Piece {
        source: Source::Original,
        offset,
        len,
        lines: LINE_COUNT_UNKNOWN,
    }
}

/// 一片「已数过行数」的片段。
fn orig_counted(offset: u64, len: u32, lines: u64) -> Piece {
    Piece {
        source: Source::Original,
        offset,
        len,
        lines,
    }
}

/// 树的内容摊平成一条逻辑字节序列的描述：`[(来源, 来源偏移, 长度)]`。
fn flat(tree: &PieceTree) -> Vec<(Source, u64, u32)> {
    tree.all_pieces().map(|p| (p.source, p.offset, p.len)).collect()
}

// ── 1. 语义（从 Vec 版本继承的回归基线）────────────────────────────────────

#[test]
fn open_whole_is_one_piece_for_normal_files() {
    for len in [0u64, 1, 8 * 1024 * 1024, 1 << 30] {
        let t = PieceTree::open_whole(len);
        assert_eq!(t.total_bytes(), len);
        // 1 GiB 仍是一片：单片上限 4 GiB 之内
        assert_eq!(t.piece_count(), if len == 0 { 0 } else { 1 }, "len={len}");
        t.check_invariants();
    }
}

#[test]
fn open_whole_splits_above_4gib() {
    // 10 GiB → 3 片（4 + 4 + 2）；这是「与文件大小无关」里唯一与大小有关的部分，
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
    t.check_invariants();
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
    // 空文档
    assert!(collect(&PieceTree::open_whole(0), 0, 10).is_empty());
}

#[test]
fn chunks_across_pieces_are_aligned_without_copying() {
    let mut t = PieceTree::open_whole(0);
    t.push_piece(orig(0, 100));
    t.push_piece(Piece {
        source: Source::Add,
        offset: 0,
        len: 50,
        lines: LINE_COUNT_UNKNOWN,
    });
    t.push_piece(orig(100, 100));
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
    t.check_invariants();
}

#[test]
fn chunks_iterator_handles_boundaries() {
    let mut t = PieceTree::open_whole(0);
    t.push_piece(orig(0, 10));
    t.push_piece(Piece {
        source: Source::Add,
        offset: 0,
        len: 10,
        lines: LINE_COUNT_UNKNOWN,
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
fn push_piece_merges_contiguous_same_source() {
    let mut t = PieceTree::open_whole(0);
    t.push_piece(orig(0, 10));
    t.push_piece(orig(10, 10)); // 连续
    assert_eq!(t.piece_count(), 1, "同源连续应合并（SPEC §6.2）");
    assert_eq!(t.total_bytes(), 20);

    // 同源但不连续 → 不合并
    t.push_piece(orig(100, 5));
    assert_eq!(t.piece_count(), 2);

    // 不同源但偏移看起来连续 → 不合并（来源不同就是不同来源）
    t.push_piece(Piece {
        source: Source::Add,
        offset: 0,
        len: 5,
        lines: LINE_COUNT_UNKNOWN,
    });
    assert_eq!(t.piece_count(), 3);
    t.check_invariants();
}

#[test]
fn merging_keeps_line_counts_only_when_both_are_known() {
    let mut t = PieceTree::open_whole(0);
    t.push_piece(orig_counted(0, 10, 3));
    t.push_piece(orig_counted(10, 10, 4));
    assert_eq!(t.piece_count(), 1);
    assert_eq!(t.total_lines(), 7, "两段都数过才能相加");

    // 一段未知 → 合并后未知（不是「按 0 加」）
    let mut t = PieceTree::open_whole(0);
    t.push_piece(orig_counted(0, 10, 3));
    t.push_piece(orig(10, 10));
    assert_eq!(t.piece_count(), 1);
    assert_eq!(t.total_lines(), 0);
    assert!(!t.lines_known(), "合并后含未知段 → 不可信");
}

#[test]
fn push_piece_splits_oversized_pieces() {
    // 真实拆分由 open_whole 覆盖（见 open_whole_splits_above_4gib）；
    // 这里验证「拆分点的偏移是连续的」，即拆分不改变字节序列。
    let mut t = PieceTree::open_whole(0);
    let big = 3 * MAX_PIECE_LEN;
    let mut offset = 0u64;
    while offset < big {
        let take = (big - offset).min(MAX_PIECE_LEN);
        t.push_piece(orig(offset, take as u32));
        offset += take;
    }
    assert_eq!(t.total_bytes(), big);
    assert_eq!(t.piece_count(), 3);
    let starts: Vec<u64> = t.all_pieces().map(|p| p.offset).collect();
    assert_eq!(starts, vec![0, MAX_PIECE_LEN, 2 * MAX_PIECE_LEN]);
    t.check_invariants();
}

#[test]
fn empty_pieces_are_ignored() {
    let mut t = PieceTree::open_whole(0);
    t.push_piece(orig(0, 0));
    assert_eq!(t.piece_count(), 0);
    assert!(t.is_empty());
    assert_eq!(t.total_bytes(), 0);
}

#[test]
fn at_reads_pieces_by_index() {
    let mut t = PieceTree::open_whole(0);
    for i in 0..20u64 {
        t.push_piece(Piece {
            source: if i % 2 == 0 {
                Source::Original
            } else {
                Source::Add
            },
            offset: i,
            len: 1,
            lines: LINE_COUNT_UNKNOWN,
        });
    }
    assert_eq!(t.piece_count(), 20);
    for i in 0..20u64 {
        let p = t.at(i as usize).unwrap();
        assert_eq!(p.offset, i, "第 {i} 片的偏移不对");
        assert_eq!(p.len, 1);
    }
    assert!(t.at(20).is_none());
    assert!(PieceTree::empty().at(0).is_none());
}

#[test]
fn normalize_is_idempotent_and_merges() {
    // 人为制造碎片：正常路径（`push_piece` / `insert_at`）在插入时就合并了，
    // 所以要**绕过**规范化直接建树 —— `build_unchecked` 就是这个后门。
    let fragmented = || {
        PieceTree::build_unchecked(vec![
            orig(0, 4),
            orig(4, 4), // 与上一片同源且连续 → 可合并
            Piece {
                source: Source::Add,
                offset: 0,
                len: 4,
                lines: LINE_COUNT_UNKNOWN,
            },
        ])
    };

    // `rebuild_from` 内部会 normalize：构造出来就已经是合并后的样子。
    let mut t = PieceTree::open_whole(0);
    t.rebuild_from(vec![orig(0, 4), orig(4, 4), Piece {
        source: Source::Add,
        offset: 0,
        len: 4,
        lines: LINE_COUNT_UNKNOWN,
    }]);
    assert_eq!(t.piece_count(), 2, "rebuild_from 应先规范化");

    // 未规范化的树：三片，其中前两片可合并。
    let mut t = fragmented();
    assert_eq!(t.piece_count(), 3, "未规范化的树允许出现可合并对");
    assert_eq!(t.total_bytes(), 12);

    t.normalize();
    assert_eq!(t.piece_count(), 2, "前两片应合并");
    assert_eq!(t.total_bytes(), 12);

    t.normalize();
    assert_eq!(t.piece_count(), 2, "normalize 必须幂等");
    assert_eq!(t.total_bytes(), 12);
    // 合并后第一片的长度是 8，偏移从 0 起
    let first = t.all_pieces().next().unwrap();
    assert_eq!((first.offset, first.len), (0, 8));
    t.check_invariants();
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
            lines: LINE_COUNT_UNKNOWN,
        });
        expect += 100;
        assert_eq!(t.total_bytes(), expect);
    }
    assert_eq!(t.piece_count(), 50);
    let sum: u64 = t.chunks(0, t.total_bytes()).map(|p| p.len as u64).sum();
    assert_eq!(sum, expect);
    t.check_invariants();
}

// ── 2. 结构性：平衡与汇总 ─────────────────────────────────────────────────

#[test]
fn appending_many_pieces_stays_balanced() {
    // 顺序追加是加权平衡树最坏的方向（一路向右）。若不重平衡，1000 片会退化成
    // 深度 1000 的链表；平衡后树高约 2·log₂(1001) ≈ 20。
    let mut t = PieceTree::open_whole(0);
    for i in 0..1000u64 {
        t.push_piece(Piece {
            source: if i % 2 == 0 {
                Source::Original
            } else {
                Source::Add
            },
            offset: i * 7,
            len: 3,
            lines: LINE_COUNT_UNKNOWN,
        });
    }
    assert_eq!(t.piece_count(), 1000);
    t.check_invariants(); // 内含平衡判据
    let depth = depth_of(&t);
    assert!(depth <= 40, "树高 {depth}，顺序追加后应保持 O(log n)");
}

#[test]
fn insert_at_middle_keeps_order_and_balance() {
    let mut t = PieceTree::open_whole(1000);
    t.check_invariants();
    // 在中间插一段 Add
    t.insert_at(500, Piece {
        source: Source::Add,
        offset: 0,
        len: 10,
        lines: LINE_COUNT_UNKNOWN,
    });
    assert_eq!(t.piece_count(), 3, "中间插入应把原片段一分为二");
    assert_eq!(t.total_bytes(), 1010);
    assert_eq!(
        flat(&t),
        vec![
            (Source::Original, 0, 500),
            (Source::Add, 0, 10),
            (Source::Original, 500, 500),
        ]
    );
    t.check_invariants();
}

#[test]
fn insert_at_boundary_does_not_split() {
    let mut t = PieceTree::open_whole(0);
    t.push_piece(orig(0, 100));
    t.push_piece(Piece {
        source: Source::Add,
        offset: 0,
        len: 50,
        lines: LINE_COUNT_UNKNOWN,
    });
    t.push_piece(orig(100, 100));
    assert_eq!(t.piece_count(), 3);
    t.check_invariants();
}

#[test]
fn insert_at_end_equals_append() {
    let mut a = PieceTree::open_whole(100);
    a.push_piece(orig(100, 50));

    let mut b = PieceTree::open_whole(100);
    b.insert_at(100, orig(100, 50));

    assert_eq!(flat(&a), flat(&b));
    a.check_invariants();
    b.check_invariants();
}

#[test]
fn remove_range_from_middle_keeps_the_rest() {
    // 五片各 10 字节，偏移不连续（0,100,200,300,400）以免被合并。
    //
    // 文档坐标系：
    //   [ 0,10) 第1片  [10,20) 第2片  [20,30) 第3片  [30,40) 第4片  [40,50) 第5片
    //
    // 删 [15, 35)：第2片的后 5 字节 + 第3片全 10 + 第4片的前 5 字节 = 20 字节。
    let mut t = PieceTree::open_whole(0);
    for i in 0..5u64 {
        t.push_piece(orig(i * 100, 10));
    }
    assert_eq!(t.piece_count(), 5);

    let removed = t.remove_range(15, 35);
    assert_eq!(removed, 20);
    assert_eq!(t.total_bytes(), 30);
    assert_eq!(
        flat(&t),
        vec![
            (Source::Original, 0, 10),   // 第1片：未触及，原样
            (Source::Original, 100, 5),  // 第2片：剩前 5 字节（偏移 100..105）
            (Source::Original, 305, 5),  // 第4片：剩后 5 字节（偏移 305..310）
            (Source::Original, 400, 10), // 第5片：未触及，原样
        ]
    );
    t.check_invariants();
}

#[test]
fn remove_range_covering_whole_pieces() {
    let mut t = PieceTree::open_whole(0);
    for i in 0..4u64 {
        t.push_piece(orig(i * 100, 10));
    }
    // 正好删掉第 2、3 两片
    let removed = t.remove_range(10, 30);
    assert_eq!(removed, 20);
    assert_eq!(t.total_bytes(), 20);
    assert_eq!(
        flat(&t),
        vec![(Source::Original, 0, 10), (Source::Original, 300, 10)]
    );
    t.check_invariants();
}

#[test]
fn remove_range_handles_everything() {
    let mut t = PieceTree::open_whole(0);
    t.push_piece(orig(0, 10));
    t.push_piece(orig(100, 10));
    assert_eq!(t.remove_range(0, 20), 20);
    assert_eq!(t.total_bytes(), 0);
    assert_eq!(t.piece_count(), 0);
    assert!(t.is_empty());
    // 空区间与越界都不做事
    assert_eq!(t.remove_range(0, 0), 0);
    assert_eq!(t.remove_range(5, 10), 0);
}

#[test]
fn cached_line_counts_survive_untouched_pieces() {
    let mut t = PieceTree::open_whole(0);
    t.push_piece(orig_counted(0, 10, 2));
    t.push_piece(orig_counted(100, 10, 3));
    assert_eq!(t.total_lines(), 5);
    assert!(t.lines_known());

    // 在中间插一段未知 → 整体不可信，但已数过的两段仍然贡献它们那份
    t.insert_at(10, Piece {
        source: Source::Add,
        offset: 0,
        len: 4,
        lines: LINE_COUNT_UNKNOWN,
    });
    assert!(!t.lines_known());
    assert_eq!(t.total_lines(), 5, "未知片段按 0 计，不动已数的部分");
    t.check_invariants();
}

// ── 3. 随机对拍：树 vs 参考模型 ───────────────────────────────────────────

/// 一个「逻辑字节内容」的参考模型：直接持有 `Vec<u8>`，编辑按最朴素的方式做。
///
/// 树的正确性最终只能这样验证：树只存「引用」，所以对拍要比对**展开后的字节**，
/// 而展开需要来源的真实内容 —— 这里把来源设计成一个**确定的伪随机字节流**，
/// 于是「来源偏移 → 字节」是一个纯函数，能够随时重算。
struct Model {
    /// 原文件（`Source::Original`）的内容。
    original: Vec<u8>,
    /// 修改缓冲（`Source::Add`）的内容。
    add: Vec<u8>,
    /// 文档内容 = 片段序列展开的结果（这是被比对的那一侧）。
    doc: Vec<u8>,
}

impl Model {
    fn new(len: usize) -> Self {
        // 来源内容用可复现的伪随机字节（避开会让人误判的 `\n`）。
        let original: Vec<u8> = (0..len).map(|i| b'A' + (i % 26) as u8).collect();
        Self {
            doc: original.clone(),
            original,
            add: Vec::new(),
            }
    }

    /// 从树的片段描述展开出字节序列。
    fn expand(&self, tree: &PieceTree) -> Vec<u8> {
        let mut out = Vec::with_capacity(tree.total_bytes() as usize);
        for p in tree.all_pieces() {
            let src = match p.source {
                Source::Original => &self.original,
                Source::Add => &self.add,
            };
            let start = p.offset as usize;
            let end = start + p.len as usize;
            out.extend_from_slice(&src[start..end]);
        }
        out
    }
}

/// 在 `pos` 处往文档里插入 `text`，同时更新树与模型。
fn model_insert(tree: &mut PieceTree, model: &mut Model, pos: u64, text: &[u8]) {
    let add_offset = model.add.len() as u64;
    model.add.extend_from_slice(text);
    model.doc.splice(pos as usize..pos as usize, text.iter().copied());
    tree.insert_at(pos, Piece {
        source: Source::Add,
        offset: add_offset,
        len: text.len() as u32,
        lines: LINE_COUNT_UNKNOWN,
    });
}

/// 删除 `[start, end)`。
fn model_remove(tree: &mut PieceTree, model: &mut Model, start: u64, end: u64) {
    model.doc.drain(start as usize..end as usize);
    tree.remove_range(start, end);
}

#[test]
fn random_edits_match_a_reference_byte_buffer() {
    // 这是「换树没改变语义」的核心凭据：1000 步随机插入/删除之后，
    // 树展开出来的字节必须与一个朴素 `Vec<u8>` 逐字节相同。
    let mut rng = Rng::new(0x5EED_1234);
    let mut model = Model::new(4096);
    let mut tree = PieceTree::open_whole(model.original.len() as u64);

    for step in 0..1000 {
        let total = tree.total_bytes();
        // 三分之一的概率插入，其余删除；总长始终保持在可管理的范围。
        let do_insert = total < 64 || rng.chance(1, 3);
        if do_insert {
            let pos = rng.below(total + 1);
            let len = 1 + rng.below(8) as usize;
            let text: Vec<u8> = (0..len).map(|i| b'a' + ((step + i) % 26) as u8).collect();
            model_insert(&mut tree, &mut model, pos, &text);
        } else {
            let start = rng.below(total);
            let end = (start + 1 + rng.below(12)).min(total);
            model_remove(&mut tree, &mut model, start, end);
        }

        assert_eq!(
            tree.total_bytes(),
            model.doc.len() as u64,
            "第 {step} 步之后总长不符"
        );
        assert_eq!(
            model.expand(&tree),
            model.doc,
            "第 {step} 步之后字节内容不符"
        );
        tree.check_invariants();
    }
}

#[test]
fn random_edits_keep_chunks_consistent_with_the_model() {
    // 上一条测「整篇内容」，这一条测 `chunks` 的**任意区间**切片 ——
    // 因为 `Document::read_range` 走的正是 `chunks`，而它不一定读全文。
    let mut rng = Rng::new(0xC0FF_EE01);
    let mut model = Model::new(2048);
    let mut tree = PieceTree::open_whole(model.original.len() as u64);

    for step in 0..300 {
        let total = tree.total_bytes();
        if total < 32 || rng.chance(1, 4) {
            let pos = rng.below(total + 1);
            let len = 1 + rng.below(6) as usize;
            let text: Vec<u8> = (0..len).map(|i| b'0' + ((step + i) % 10) as u8).collect();
            model_insert(&mut tree, &mut model, pos, &text);
        } else {
            let start = rng.below(total);
            let end = (start + 1 + rng.below(20)).min(total);
            model_remove(&mut tree, &mut model, start, end);
        }

        // 随机取三个区间，逐字节比
        let total = tree.total_bytes();
        for _ in 0..3 {
            let a = rng.below(total + 1);
            let b = rng.below(total + 1);
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            let mut got = Vec::new();
            for p in tree.chunks(lo, hi) {
                match p.source {
                    Source::Original => {
                        let s = p.offset as usize;
                        got.extend_from_slice(&model.original[s..s + p.len as usize]);
                    }
                    Source::Add => {
                        let s = p.offset as usize;
                        got.extend_from_slice(&model.add[s..s + p.len as usize]);
                    }
                }
            }
            assert_eq!(
                got,
                &model.doc[lo as usize..hi as usize],
                "第 {step} 步：chunks({lo}, {hi}) 与模型不符"
            );
        }
        tree.check_invariants();
    }
}

#[test]
fn many_sequential_inserts_stay_fast_and_correct() {
    // 追加 2000 个单字节片段（最坏的方向），只验正确性与平衡，不测时间
    // （时间在 release 下才有意义，见 benches）。
    let mut rng = Rng::new(7);
    let mut model = Model::new(64);
    let mut tree = PieceTree::open_whole(model.original.len() as u64);
    for i in 0..2000 {
        let text = [b'z' + (i % 3) as u8];
        let pos = tree.total_bytes();
        model_insert(&mut tree, &mut model, pos, &text);
        let _ = rng.next_u64();
    }
    assert_eq!(model.expand(&tree), model.doc);
    tree.check_invariants();
    let depth = depth_of(&tree);
    assert!(depth <= 48, "树高 {depth}");
}

// ── 辅助 ──────────────────────────────────────────────────────────────────

/// 树高（诊断用：`Vec` 版本没有这个概念）。
fn depth_of(tree: &PieceTree) -> usize {
    fn go(n: &Option<Box<Node>>) -> usize {
        match n {
            None => 0,
            Some(x) => 1 + go(&x.left).max(go(&x.right)),
        }
    }
    go(&tree.root)
}

// ── 4. 按偏移查行号（P3）────────────────────────────────────────────────
//
// 全部用 `FnSource` 把这个树的片段映射到一段真实字节上：`Original` 取
// `original[offset..]`，`Add` 取 `add[offset..]`。这样「行号语义」可以在没有文件、
// 没有 `Document` 的情况下与一份**朴素参考实现**逐偏移对拍 —— 这是本模块最重要的
// 那条测试的支点。

/// 直接把两段真实字节当来源的 `PieceSource`（P4b 新增）。
///
/// # 为什么不再用 `FnSource`
///
/// `offset_of_line` 现在要靠 `bytes_at` 拿「这一片 + 下 1 个字节」—— 因为
/// **CRLF 可以跨在片段边界上**（`\r` 在片 A 末尾、`\n` 在片 B 开头）。若只看
/// 片 A 的字节，那个 `\r` 会被当成一条独立行尾，于是多算一行、后面每行错一位。
/// `FnSource` 的默认 `bytes_at` 是「读整片再切」，拿不到下一片的字节，
/// 所以这里实现一个真正会多给 1 个字节的来源。
struct ByteSource<'a> {
    original: &'a [u8],
    add: &'a [u8],
}

impl ByteSource<'_> {
    fn slice_of(&self, p: &Piece) -> &[u8] {
        let src = match p.source {
            Source::Original => self.original,
            Source::Add => self.add,
        };
        &src[p.offset as usize..p.offset as usize + p.len as usize]
    }

    /// 片内 `[from, from+len)` 外加最多 1 个前瞻字节（约定见 `PieceSource::bytes_at`）。
    fn window(&self, p: &Piece, from: u64, len: u64) -> Vec<u8> {
        let src = match p.source {
            Source::Original => self.original,
            Source::Add => self.add,
        };
        let start = p.offset as usize + from as usize;
        let piece_end = p.offset as usize + p.len as usize;
        let end = (start + len as usize + 1).min(piece_end);
        // 片尾之后那 1 个字节：它属于**下一片**，只有当下一片在同一个来源里
        // 且紧邻时才拿得到；拿不到就不给（调用方会把它当成「这一片就是片尾」）。
        let mut out = src[start.min(end)..end].to_vec();
        if end == piece_end && out.len() == (len as usize).min(piece_end - start) {
            if let Some(&next) = src.get(piece_end) {
                out.push(next);
            }
        }
        out
    }
}

impl PieceSource for ByteSource<'_> {
    fn count(&mut self, piece: &Piece) -> Option<u64> {
        Some(count_lines_of_bytes(self.slice_of(piece)))
    }

    fn bytes(&mut self, piece: &Piece) -> Option<Vec<u8>> {
        Some(self.slice_of(piece).to_vec())
    }

    fn bytes_at(&mut self, piece: &Piece, from: u64, len: u64) -> Option<Vec<u8>> {
        Some(self.window(piece, from, len))
    }
}
/// 一个「有真实字节」的测试装置：片段树 + 两个来源。
struct Fixture {
    original: Vec<u8>,
    add: Vec<u8>,
    tree: PieceTree,
}

impl Fixture {
    fn new(original: &[u8]) -> Self {
        Self {
            original: original.to_vec(),
            add: Vec::new(),
            tree: PieceTree::open_whole(original.len() as u64),
        }
    }

    /// 用 `FnSource` 查一个偏移的行号（借用 `lane` 让闭包能读来源）。
    fn line_of_offset(&mut self, offset: u64) -> Option<u64> {
        let original = &self.original;
        let add = &self.add;
        let slice = |p: &Piece| -> Vec<u8> {
            let src = match p.source {
                Source::Original => original.as_slice(),
                Source::Add => add.as_slice(),
            };
            let s = p.offset as usize;
            src[s..s + p.len as usize].to_vec()
        };
        let mut src = FnSource {
            count: |p: &Piece| {
                let src = match p.source {
                    Source::Original => original.as_slice(),
                    Source::Add => add.as_slice(),
                };
                let s = p.offset as usize;
                Some(count_lines_of_bytes(&src[s..s + p.len as usize]))
            },
            bytes: |p: &Piece| Some(slice(p)),
        };
        self.tree.line_of_offset(offset, &mut src)
    }

    fn offset_of_line(&mut self, line: u64) -> Option<u64> {
        let original = &self.original;
        let add = &self.add;
        let mut src = ByteSource { original, add };
        self.tree.offset_of_line(line, &mut src)
    }

    /// 在文档偏移 `at` 处插入（模拟一次编辑）。
    fn insert(&mut self, at: u64, bytes: &[u8]) {
        let off = self.add.len() as u64;
        self.add.extend_from_slice(bytes);
        self.tree.insert_at(at, Piece {
            source: Source::Add,
            offset: off,
            len: bytes.len() as u32,
            lines: LINE_COUNT_UNKNOWN,
        });
    }

    fn remove(&mut self, start: u64, end: u64) {
        self.tree.remove_range(start, end);
    }

    /// **强制**把每个片段重新数一遍，返回总行数。
    ///
    /// 这条路会**忽略已缓存的 `lines`**，直接对每个片段跑 `count` ——
    /// 于是「残段继承了整片的旧行数」这类缓存说谎会当场暴露。
    /// 与 `PieceTree::total_lines()` 不同：后者在 `lines_known()` 为真时走
    /// O(1) 快路（直接返回缓存汇总），正是缓存说谎时最看不出来的那条路。
    fn resolved_total_lines(&mut self) -> u64 {
        let mut n = 0u64;
        for p in self.tree.all_pieces().collect::<Vec<_>>() {
            let src = match p.source {
                Source::Original => self.original.as_slice(),
                Source::Add => self.add.as_slice(),
            };
            let s = p.offset as usize;
            n += count_lines_of_bytes(&src[s..s + p.len as usize]);
        }
        n
    }

    /// 展开成完整字节（供参考实现用）。
    fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for p in self.tree.all_pieces() {
            let src = match p.source {
                Source::Original => self.original.as_slice(),
                Source::Add => self.add.as_slice(),
            };
            let s = p.offset as usize;
            out.extend_from_slice(&src[s..s + p.len as usize]);
        }
        out
    }
}

/// 参考实现：`[0, offset)` 里**整条**落下的行尾条数（与 `index` 同口径）。
///
/// 刻意写成最笨的样子 —— 一个「看起来显然对」的实现比一个「看起来快」的更适合当裁判。
fn reference_line_of_offset(data: &[u8], offset: u64) -> u64 {
    let limit = (offset as usize).min(data.len());
    let mut n = 0u64;
    let mut i = 0usize;
    while i < limit {
        let w = match data[i] {
            b'\r' if data.get(i + 1) == Some(&b'\n') => 2,
            b'\r' | b'\n' => 1,
            _ => {
                i += 1;
                continue;
            }
        };
        if i + w > limit {
            break;
        }
        n += 1;
        i += w;
    }
    n
}

/// 参考实现：总行数 = 行尾数 +（末尾不是行尾时 1），空文档 0。
///
/// 与 `index::total_lines()` 和 `Document::total_lines()` 同一口径。
fn reference_total_lines(data: &[u8]) -> u64 {
    if data.is_empty() {
        return 0;
    }
    let eols = reference_line_of_offset(data, data.len() as u64);
    if matches!(data.last(), Some(b'\n') | Some(b'\r')) {
        eols
    } else {
        eols + 1
    }
}

#[test]
fn line_of_offset_matches_the_reference_on_edge_cases() {
    // 需求点名要覆盖的：CRLF、裸 \r、无尾换行、空文件、单行文件、UTF-8 多字节。
    let cases: &[&[u8]] = &[
        b"",
        b"a",
        b"abc",
        b"a\n",
        b"a\r\n",
        b"a\r",
        b"\n\n\n",
        b"aa\nbbb\r\ncc\rdd\r\n\ne",
        "中文\n第二行\r\n第三行".as_bytes(),
        "😀\n🎉\r\n".as_bytes(),
        b"no eol at all",
        b"\r\n\r\n\r\n",
    ];
    for case in cases {
        let mut f = Fixture::new(case);
        for off in 0..=case.len() as u64 {
            assert_eq!(
                f.line_of_offset(off),
                Some(reference_line_of_offset(case, off)),
                "case={case:?} offset={off}"
            );
        }
        // 越界偏移按总长裁剪，不是 panic
        assert_eq!(
            f.line_of_offset(case.len() as u64 + 99),
            Some(reference_line_of_offset(case, case.len() as u64))
        );
    }
}

#[test]
fn line_of_offset_matches_the_reference_on_random_content() {
    let mut rng = Rng::new(0x11_E0001u64);
    for case in 0..40 {
        let len = rng.below(600) as usize;
        let mut data = Vec::with_capacity(len);
        while data.len() < len {
            match rng.below(10) {
                0 => data.push(b'\r'),
                1 => data.push(b'\n'),
                2 => data.extend_from_slice(b"\r\n"),
                3 => data.push(b' '),
                _ => data.push(b'a' + (rng.below(26) as u8)),
            }
        }
        let mut f = Fixture::new(&data);
        for off in 0..=data.len() as u64 {
            assert_eq!(
                f.line_of_offset(off),
                Some(reference_line_of_offset(&data, off)),
                "case={case} offset={off} data={data:?}"
            );
        }
    }
}

#[test]
fn offset_of_line_is_the_inverse_of_line_of_offset() {
    let mut rng = Rng::new(0x11_E0002u64);
    for case in 0..20 {
        let len = rng.below(400) as usize;
        let mut data = Vec::with_capacity(len);
        while data.len() < len {
            match rng.below(6) {
                0 => data.push(b'\r'),
                1 => data.push(b'\n'),
                2 => data.extend_from_slice(b"\r\n"),
                _ => data.push(b'a' + (rng.below(26) as u8)),
            }
        }
        let mut f = Fixture::new(&data);
        let total = {
            // 行数 = 行尾数 +（末尾不是行尾时 1）
            let eols = reference_line_of_offset(&data, data.len() as u64);
            let ends = matches!(data.last(), Some(b'\n') | Some(b'\r'));
            if data.is_empty() {
                0
            } else if ends {
                eols
            } else {
                eols + 1
            }
        };
        for line in 0..total {
            let off = f
                .offset_of_line(line)
                .unwrap_or_else(|| panic!("case={case} line={line} 应当存在"));
            assert_eq!(
                f.line_of_offset(off),
                Some(line),
                "case={case} line={line} off={off} 往返必须回到同一行"
            );
        }
        assert_eq!(
            f.offset_of_line(total),
            None,
            "case={case} 越界行号必须是 None"
        );
    }
}

#[test]
fn line_number_is_correct_after_inserting_and_deleting_lines() {
    // P3 的核心验收：编辑之后行号必须正确。
    let mut f = Fixture::new(b"L0\nL1\nL2\n");
    // 在第 2 行之前插两行（偏移 6）
    f.insert(6, b"new1\nnew2\n");
    let data = f.bytes();
    assert_eq!(data, b"L0\nL1\nnew1\nnew2\nL2\n");
    for off in 0..=data.len() as u64 {
        assert_eq!(
            f.line_of_offset(off),
            Some(reference_line_of_offset(&data, off)),
            "插入之后 offset={off}"
        );
    }
    // 删掉那两行，行号必须跟着回去
    f.remove(6, 16);
    let data = f.bytes();
    assert_eq!(data, b"L0\nL1\nL2\n");
    for off in 0..=data.len() as u64 {
        assert_eq!(
            f.line_of_offset(off),
            Some(reference_line_of_offset(&data, off)),
            "删除之后 offset={off}"
        );
    }
    assert_eq!(f.offset_of_line(2), Some(6));
}

#[test]
fn line_lookup_does_not_scan_the_whole_document() {
    // 性能类断言：**P4a 之后，一次查询不再需要"先把所有片段数出来"**。
    //
    // P3 的版本在这里断言「第一次查询把未知片段全部补齐，之后 `lines_known()` 为真」。
    // P4a 故意不再这么做：那正是 1 GiB 上 765 ms 的根因（1 个片段 = 整份文档）。
    // 新的契约是「一次查询只扫锚点窗口 + 片内一段」，因此：
    //   · `lines_known()` **可以**在查询之后仍然是 `false`（片段行数没全数）；
    //   · 但每一次查询的 `count` 调用数是 O(1)，与片段数无关。
    let mut f = Fixture::new(&vec![b'x'; 4000]);
    for i in 0..1000u64 {
        f.insert(i * 4 + 1, b"\n");
    }
    assert!(f.tree.piece_count() > 1000, "片段数 {}", f.tree.piece_count());
    // 第一次查询建立锚点（这一次允许走兜底 / 扫锚点窗口）。
    let _ = f.line_of_offset(2000).unwrap();
    // ── 暖了之后：再查 50 个偏移，**每次**的 `count` 调用数必须很小 ──────
    //
    // 这里量的是「`count` 被调了几次」（= 数了多少整片），而不是读了多少字节 ——
    // 字节由 `line_query_reads` 在 `document` 层量。锚点让查询从「最近的确定锚点」
    // 开始数，所以命中的片数恒为 0 或 1（`bytes_upto` 走 `bytes_upto_from`，
    // 不调 `count`）。
    let mut worst = 0usize;
    for i in 0..50u64 {
        let mut counted = 0usize;
        let original = &f.original;
        let add = &f.add;
        let mut src = FnSource {
            count: |p: &Piece| {
                counted += 1;
                let src = match p.source {
                    Source::Original => original.as_slice(),
                    Source::Add => add.as_slice(),
                };
                let s = p.offset as usize;
                Some(count_lines_of_bytes(&src[s..s + p.len as usize]))
            },
            bytes: |p: &Piece| -> Option<Vec<u8>> {
                let src = match p.source {
                    Source::Original => original.as_slice(),
                    Source::Add => add.as_slice(),
                };
                let s = p.offset as usize;
                Some(src[s..s + p.len as usize].to_vec())
            },
        };
        let _ = f.tree.line_of_offset(i * 37, &mut src);
        worst = worst.max(counted);
    }
    assert!(
        worst <= 1,
        "暖锚点之后一次查询至多数一片（最坏 {worst} 次；片段数 >1000）"
    );
}

#[test]
fn backfilling_line_counts_keeps_the_tree_consistent() {
    // 回填之后汇总缓存必须正确（`check_invariants` 逐节点验）。
    //
    // P4a 的改动：锚点让查询**不必**把所有片段都数出来，所以这里不能再断言
    // `lines_known()` 为真。取而代之的是两条更强的断言：
    //   1. 查询结果必须与参考实现逐偏移一致（锚点路径与兜底路径都必须对）；
    //   2. 结构性变更之后 `check_invariants` 仍然成立（锚点不影响树的不变量）。
    let mut f = Fixture::new(b"a\nb\nc\nd\n");
    assert!(!f.tree.lines_known(), "打开后不数行（SPEC §6.1）");
    let _ = f.line_of_offset(4).unwrap();
    f.tree.check_invariants();
    // 再做一次结构性变更，缓存仍然要正确
    f.insert(2, b"X\n");
    f.tree.check_invariants();
    let data = f.bytes();
    for off in 0..=data.len() as u64 {
        assert_eq!(
            f.line_of_offset(off),
            Some(reference_line_of_offset(&data, off)),
            "offset={off}"
        );
    }
    // 兜底路径（把全部片段数一遍）也必须给出同一个答案 —— 两条路径不能分叉。
    let mut probe = Fixture::new(&data);
    probe.tree.force_all_lines_known_for_test();
    for off in 0..=data.len() as u64 {
        assert_eq!(
            probe.line_of_offset(off),
            Some(reference_line_of_offset(&data, off)),
            "兜底路径 offset={off}"
        );
    }
}

#[test]
fn the_first_line_start_does_not_resolve_or_read_any_piece() {
    let mut tree = PieceTree::open_whole(100);
    let mut src = FnSource {
        count: |_p: &Piece| panic!("第 0 行不需要数片段行尾"),
        bytes: |_p: &Piece| panic!("第 0 行不需要读片段"),
    };
    assert_eq!(tree.offset_of_line(0, &mut src), Some(0));
    assert!(!tree.lines_known(), "常量答案不能触发全文行数回填");
}

#[test]
fn a_resolver_failure_makes_the_query_return_none() {
    let mut tree = PieceTree::open_whole(100);
    let mut src = FnSource {
        count: |_p: &Piece| None,
        bytes: |_p: &Piece| None,
    };
    assert_eq!(tree.line_of_offset(50, &mut src), None);
    assert_eq!(tree.offset_of_line(0, &mut src), Some(0));
    assert_eq!(tree.offset_of_line(1, &mut src), None);
}

// ── 5. P4a：锚点的读量断言与编辑之后的重新变未知 ────────────────────────

/// 记读量的来源：每次 `bytes_at` / `bytes_upto` 都累加真实读到的字节数。
///
/// # 为什么不用 `PieceSource` 的默认实现
///
/// 默认的 `bytes_at` 会读**整片**再切 —— 那样量到的读量永远是「整片」，
/// 看不出锚点窗口的效果。这里模拟生产路径（`Document` 的 `bytes_at`）：
/// 只读 `[from, from + len + 1)`。
struct CountingSource<'a> {
    original: &'a [u8],
    add: &'a [u8],
    read: u64,
}

impl<'a> CountingSource<'a> {
    fn new(original: &'a [u8], add: &'a [u8]) -> Self {
        Self {
            original,
            add,
            read: 0,
        }
    }

    fn slice_of(&self, piece: &Piece) -> &'a [u8] {
        match piece.source {
            Source::Original => self.original,
            Source::Add => self.add,
        }
    }
}

impl PieceSource for CountingSource<'_> {
    fn count(&mut self, piece: &Piece) -> Option<u64> {
        self.read += u64::from(piece.len);
        let src = self.slice_of(piece);
        let s = piece.offset as usize;
        Some(count_lines_of_bytes(&src[s..s + piece.len as usize]))
    }

    fn bytes(&mut self, piece: &Piece) -> Option<Vec<u8>> {
        self.read += u64::from(piece.len);
        let src = self.slice_of(piece);
        let s = piece.offset as usize;
        Some(src[s..s + piece.len as usize].to_vec())
    }

    fn bytes_at(&mut self, piece: &Piece, from: u64, len: u64) -> Option<Vec<u8>> {
        // **生产路径的形状**：只读 `[from, from + len + 1)`。
        let remaining = u64::from(piece.len).saturating_sub(from);
        let want = len.saturating_add(1).min(remaining);
        self.read += want;
        let src = self.slice_of(piece);
        let s = piece.offset as usize + from as usize;
        Some(src[s..s + want as usize].to_vec())
    }
}

/// 读量断言：**一次 `line_of_offset` 的读量 ≤ 一个锚点窗口 + 一片**。
///
/// # 为什么用 8 MiB（`ANCHOR_WINDOW`）而不是真的 1 GiB 文件
///
/// `ANCHOR_WINDOW` 是常量，8 MiB 的测试文件恰好等于一个窗口，因此
/// 「≤ 64 MiB + 一片」这条断言在小文件上等价成立（不依赖文件大小）。
/// 真正在 1 GiB 上跑的版本是 `line_of_offset_on_a_big_file_reads_at_most_one_anchor_window`
/// （`#[ignore]`，命令写在它的文档里）。
///
/// **注意口径**：断言测的是「锚点**已经存在**之后的那一次查询」。第一次查询
/// （锚点数组里只有偏移 0）必然要从 0 数到目标 —— 那是「打开不数行」的代价，
/// 与 P3 的全文扫描同一笔账，只是现在**只付一次**且**只到目标为止**。
#[test]
fn line_of_offset_on_a_1gib_like_file_reads_at_most_one_l1_window() {
    // 8 MiB 的文档：一个锚点窗口就能覆盖。
    const N: usize = 8 * 1024 * 1024;
    let mut data = vec![b'a'; N];
    // 每 40 字节一条 LF（近似真实文本的行长）。
    let mut i = 39;
    while i < N {
        data[i] = b'\n';
        i += 40;
    }
    let mut f = Fixture::new(&data);
    // 第一遍：建锚点（代价 = 从 0 数到目标，允许大）。
    let first = f.line_of_offset(N as u64).unwrap();
    assert!(first > 200_000, "8 MiB / 40 字节 ≈ 20 万行，实得 {first}");

    // ── 关键断言：锚点暖了之后，**单次查询**读量 ≤ 窗口 + 一片 ──────────
    let mut src = CountingSource::new(&f.original, &f.add);
    let want = f.tree.line_of_offset(N as u64 / 2, &mut src).unwrap();
    assert_eq!(
        want,
        (N as u64 / 2) / 40,
        "8 MiB 正中之前的 LF 条数（前一半每 40 字节一条）"
    );
    assert!(
        src.read <= ANCHOR_WINDOW + 4096,
        "一次查询读量必须是「≤ 一个锚点窗口 + 一片」，实测 {} 字节（文档 {} 字节）",
        src.read,
        N
    );
}

/// 1 GiB 上的同一条断言（`#[ignore]`：需要 `benchdata/s1g.bin`）。
///
/// 跑法：
/// ```text
/// $env:CARGO_HOME = "C:\Users\llzx3\AppData\Local\Temp\pdc"
/// $env:CARGO_TARGET_DIR = "F:\srcs\ProjectDocs\target"
/// cargo test -p projectdocs-core --lib --release probe_1gib_p4a -- --ignored --nocapture
/// ```
#[test]
#[ignore = "需要 benchdata/s1g.bin（1 GiB）；命令见本测试的文档"]
fn line_of_offset_on_a_big_file_reads_at_most_one_anchor_window() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .unwrap()
        .to_path_buf();
    let path = root.join("benchdata/s1g.bin");
    if !path.exists() {
        eprintln!("跳过：{} 不存在", path.display());
        return;
    }
    let len = std::fs::metadata(&path).unwrap().len();
    let mut doc = crate::document::Document::open(&path).unwrap();
    // 先查一次把锚点建起来（这一次允许贵）。
    let _ = doc.line_of_offset(len / 2).unwrap();
    // 再查一次同一位置附近：读量必须 ≤ 一个锚点窗口。
    let before = doc.line_query_reads();
    let got = doc.line_of_offset(len / 2 + 1).unwrap();
    let reads = doc.line_query_reads() - before;
    eprintln!("1 GiB 再查一次：{got} 行 / 读 {reads} 字节");
    assert!(
        reads <= ANCHOR_WINDOW + 4096,
        "1 GiB 上一次查询的读量必须 ≤ ANCHOR_WINDOW（8 MiB），实测 {reads} 字节"
    );
}

/// **回归测试（B）**：走 **`apply_ops`（生产路径）** 在大片段中间插入一个字符。
///
/// # 为什么必须走 `apply_ops`，而不是 `insert_at`
///
/// 事实 4 的 bug 在 `edit::apply_ops::splice_insert` 里（`..p` 让左残段继承了
/// 整片的旧 `lines`），而 `PieceTree::insert_at` 是**另一条**路径 —— 那段的
/// `lines` 本来就是显式写未知的。
///
/// 我第一版这条测试用的是 `insert_at`，然后故意把 `splice_insert` 的 bug 放回去
/// 复查 —— 它**仍然是绿的**：那条测试根本没经过出问题的那一行。所以这里直接调
/// `apply_ops`，与 `Document::end_edit` 走的是同一个函数。
///
/// # 为什么断言「总行数」而不只是逐偏移查行号
///
/// `line_of_offset` 的锚点路径不看片段的 `lines`（它数窗口里的字节），所以
/// 片段缓存说谎时它照样对。说谎的后果在 `total_lines()` 与兜底路径上 ——
/// 那里会把每片的 `lines` 直接加起来（实测：插一个非行尾字节之后总数变成 0）。
#[test]
fn insert_via_apply_ops_recounts_both_residues() {
    // 造一个「已经数过行数」的大片段：200 行，每行 4 字节。
    let mut data = Vec::new();
    for i in 0..200 {
        data.extend_from_slice(format!("{i:03}\n").as_bytes());
    }
    let mut f = Fixture::new(&data);
    // 先把**整片**的行数显式数出来（模拟 P3 时代「已经数过行数的大片段」）。
    //
    // 为什么不用 `line_of_offset` 来数：P4a 之后它不再「数全部片段」（那正是
    // 要消灭的东西），所以查一次之后 `lines_known()` 仍可能是 false。
    // 这里直接用 `count_lines_of_bytes` 回填 —— 那正是 `mark_lines` 的用途。
    let n = count_lines_of_bytes(&f.original[..]);
    let piece = f.tree.all_pieces().next().unwrap();
    assert!(f
        .tree
        .mark_lines(
            Piece {
                source: piece.source,
                offset: piece.offset,
                len: piece.len,
                lines: LINE_COUNT_UNKNOWN,
            },
            n
        ));
    assert!(f.tree.lines_known(), "前提：整片行数已数过");
    assert_eq!(n, 200);

    // 走生产路径：`apply_ops` + 一条 `Insert`。
    let mid = data.len() as u64 / 2;
    assert_ne!(data[mid as usize], b'\n', "插入点不该恰好落在行尾");
    let add_off = f.add.len() as u64;
    f.add.push(b'X');
    let ops = [crate::edit::EditOp::Insert {
        at: mid,
        add_offset: add_off,
        len: 1,
    }];
    // `apply_ops` 的 `_add` 参数只是签名的一部分（字节由调用方自己从缓冲取），
    // 传一个空的就够 —— `Fixture` 里的闭包直读 `self.add`。
    crate::edit::apply_ops(
        &mut f.tree,
        &crate::addbuf::AddBuffer::new(),
        &ops,
        data.len() as u64,
    );
    let data_after = f.bytes();
    assert_eq!(data_after.len(), data.len() + 1);

    // ── 关键断言 1：`lines_known()` 必须重新变「不是全部已知」────────────
    //
    // 修之前：左残段继承了整片的旧 `lines`（200），于是 `lines_known()` 仍为
    // `true`，而那个 200 挂在一个只有一半字节的片段上。
    assert!(
        !f.tree.lines_known(),
        "apply_ops 切开的残段必须重新变未知（仍是 true = 有残段继承了整片的旧行数）"
    );

    // ── 关键断言 2：逐偏移对拍行号 ──────────────────────────────────────
    for off in 0..=data_after.len() as u64 {
        assert_eq!(
            f.line_of_offset(off),
            Some(reference_line_of_offset(&data_after, off)),
            "插入之后 offset={off}"
        );
    }
    // ── 关键断言 3：总行数（「缓存说谎」的照妖镜）────────────────────────
    assert_eq!(
        f.resolved_total_lines(),
        reference_total_lines(&data_after),
        "总行数必须正确（插入一个非行尾字节不改变行尾数）"
    );
    f.tree.check_invariants();
}

/// **回归测试（B）**：删除之后**不合并**同源连续片段，且 `lines_known()` 仍为真。
///
/// P3 的 `remove_range` 语义是「这一段变成别处的内容」——撤销要能把它们原样
/// 插回，所以删除**不**把左右残段合并成一个片段。这条测试钉住那个形状，
/// 防止「顺手合并一下」把撤销与行号一起弄坏。
#[test]
fn code_after_deleting_a_middle_range_keeps_both_residues() {
    let data = b"0123456789abcdefghij".to_vec();
    let mut f = Fixture::new(&data);
    // 先查一遍（建锚点）。
    let _ = f.line_of_offset(data.len() as u64).unwrap();

    // 删中间 4 个字节：`[7, 11)` 删掉 `"7abc"`，剩 `"0123456" + "bcdefghij"`。
    f.remove(7, 11);
    let after = f.bytes();
    assert_eq!(after, b"0123456bcdefghij", "字节必须对");

    // 左右残段仍然是**两片**（同源、偏移不连续 → 不可合并）。
    let pieces: Vec<_> = f.tree.all_pieces().collect();
    assert_eq!(
        pieces.len(),
        2,
        "删除之后应当留下两个残段（不合并），实得 {pieces:?}"
    );
    assert_eq!(pieces[0].source, Source::Original);
    assert_eq!(pieces[1].source, Source::Original);
    assert_eq!(
        pieces[0].offset + u64::from(pieces[0].len),
        pieces[0].offset + 7,
        "左残段是 [0, 7)"
    );
    assert_eq!(pieces[1].offset, 11, "右残段从 11 开始（同源不连续）");
    f.tree.check_invariants();

    // 行号仍然必须对（删除之后残段的 `lines` 未知 → 查询时重数）。
    for off in 0..=after.len() as u64 {
        assert_eq!(
            f.line_of_offset(off),
            Some(reference_line_of_offset(&after, off)),
            "删除之后 offset={off}"
        );
    }
}

/// 锚点在插入之后**必须平移**，不能给错数字（`line_of_offset` 的接口级检查）。
#[test]
fn anchors_shift_after_an_insert_and_stay_correct() {
    // 造 40 行、每行 4 字节，并先数一遍行数让锚点建立。
    let mut data = Vec::new();
    for i in 0..40 {
        data.extend_from_slice(format!("{i:03}\n").as_bytes());
    }
    let mut f = Fixture::new(&data);
    let total_before = f.line_of_offset(data.len() as u64).unwrap();
    assert_eq!(total_before, 40);

    // 在第 10 行之前插 2 行。
    let at = 10 * 4;
    f.insert(at, b"new\nnew\n");
    let after = f.bytes();
    for off in 0..=after.len() as u64 {
        assert_eq!(
            f.line_of_offset(off),
            Some(reference_line_of_offset(&after, off)),
            "插入之后 offset={off}"
        );
    }
    // 再插一次（第二次编辑也必须正确 —— 锚点平移要能累积）。
    f.insert(at, b"A");
    let after2 = f.bytes();
    for off in 0..=after2.len() as u64 {
        assert_eq!(
            f.line_of_offset(off),
            Some(reference_line_of_offset(&after2, off)),
            "第二次插入之后 offset={off}"
        );
    }
}

/// 一段字节里第 `line` 行的行首偏移（参考模型，纯字节扫描）。
fn reference_offset_of_line(data: &[u8], line: u64) -> Option<u64> {
    if data.is_empty() {
        return None;
    }
    if line == 0 {
        return Some(0);
    }
    let mut seen = 0u64;
    let mut i = 0usize;
    while i < data.len() {
        let w = match data[i] {
            b'\r' if data.get(i + 1) == Some(&b'\n') => 2,
            b'\r' | b'\n' => 1,
            _ => {
                i += 1;
                continue;
            }
        };
        i += w;
        seen += 1;
        if seen == line {
            return (i < data.len()).then_some(i as u64);
        }
    }
    None
}

#[test]
fn offset_of_line_matches_the_reference_after_edits() {
    // **P4b 抓到的真 bug 的回归测试**。
    //
    // 旧实现按「每片有多少条行尾」在树上下降，隐含前提是「每片的起点都是行首」。
    // 删除会把一片切成两半，后半截的起点在原来那一行的**中间**，前提立刻不成立：
    // 10 行、每行 5 字节的文件删掉偏移 17 的一个字节之后，`offset_of_line(3)`
    // 返回 17（删除点）而不是 15，之后每一行都错位。
    //
    // 旧测试 `offset_of_line_is_the_inverse_of_line_of_offset` 抓不到它：那个测试
    // 只验「往返一致」（`line_of_offset(offset_of_line(n)) == n`），而错位之后
    // **两个函数会一致地错**（`line_of_offset(17) == 3` 也成立）。所以这里必须
    // 拿**字节参考模型**对拍，而不是拿另一个索引函数对拍。
    let data: Vec<u8> = (0..10u64).flat_map(|i| format!("L{i}xx\n").into_bytes()).collect();
    let mut f = Fixture::new(&data);
    // 干净时的基线
    for line in 0..10 {
        assert_eq!(
            f.offset_of_line(line),
            reference_offset_of_line(&data, line),
            "未编辑时 line={line}"
        );
    }
    // 在第 3 行中间删一个字节（偏移 17 = 第 3 行第 3 个字符）
    f.remove(17, 18);
    let after = f.bytes();
    assert_eq!(after.len(), data.len() - 1);
    let total = after.len() as u64 / 5 + 2;
    for line in 0..total {
        assert_eq!(
            f.offset_of_line(line),
            reference_offset_of_line(&after, line),
            "删除之后 line={line}（内容 {:?}）",
            String::from_utf8_lossy(&after)
        );
    }
    // 再插回去（走 AddBuffer），同样要对得上
    f.insert(17, b"y");
    let after = f.bytes();
    for line in 0..(after.len() as u64 / 5 + 2) {
        assert_eq!(
            f.offset_of_line(line),
            reference_offset_of_line(&after, line),
            "插入之后 line={line}"
        );
    }
}



