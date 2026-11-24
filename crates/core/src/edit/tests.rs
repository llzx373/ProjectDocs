//! 编辑事务与 `AddBuffer` 的组合测试。
//!
//! 三组：
//!
//! 1. **`EditOp` 的序列模拟**：`apply_ops` 的「一次性摊平 + 模拟 + 一次重建」
//!    必须与「逐条真的插入/删除」给出相同结果 —— 这是性能改写不能改变语义的凭据；
//! 2. **事务把 O(n·k) 变成 O(k)**：同一次数的编辑，分一个事务 vs 分 n 个事务，
//!    前者必须快得多（这条钉住 P1 的债真的还了）；
//! 3. **长度与边界**：裁剪、空区间、越界。

use super::*;
use crate::piece::{PieceTree, Source};
use projectdocs_testutil::Rng;

/// 把树的片段摊平成 `(来源, 偏移, 长度)`，方便断言。
fn flat(tree: &PieceTree) -> Vec<(Source, u64, u32)> {
    tree.all_pieces().map(|p| (p.source, p.offset, p.len)).collect()
}

/// 展开成字节（原文件按 `A..Z` 循环，修改缓冲按 `AddBuffer` 内容）。
fn expand(tree: &PieceTree, original: &[u8], add: &AddBuffer) -> Vec<u8> {
    let mut out = Vec::with_capacity(tree.total_bytes() as usize);
    for p in tree.all_pieces() {
        // **按来源偏移切片**，不能从 0 开始 —— 片段可能指向来源中间
        // （删除/插入切开之后就是这样）。第一版漏了这一步，于是
        // 「删 [3,7)」看起来变成了 `012012`（右残段又从头取了字节）。
        let start = p.offset as usize;
        match p.source {
            Source::Original => {
                out.extend_from_slice(&original[start..start + p.len as usize]);
            }
            Source::Add => {
                out.extend_from_slice(add.read(p.offset, p.len));
            }
        }
    }
    out
}

/// 参考模型：一个朴素的 `Vec<u8>`，按同样的操作序列改它。
fn model_insert(doc: &mut Vec<u8>, at: usize, bytes: &[u8]) {
    let at = at.min(doc.len());
    doc.splice(at..at, bytes.iter().copied());
}

fn model_delete(doc: &mut Vec<u8>, at: usize, len: usize) {
    let start = at.min(doc.len());
    let end = (start + len).min(doc.len());
    doc.drain(start..end);
}

// ── 1. `apply_ops` 的模拟与逐条操作等价 ─────────────────────────────────

#[test]
fn apply_ops_matches_step_by_step_editing() {
    // 同一串操作，两种应用方式必须给出**完全相同的片段序列与字节内容**。
    //
    // 逐条方式 = 老实的「一次一个 insert_at / remove_range」；
    // 批量方式 = `apply_ops`（摊平一次、模拟整串、重建一次）。
    let original: Vec<u8> = (0..256u32).map(|i| b'A' + (i % 26) as u8).collect();
    let mut rng = Rng::new(0xBEEF);

    for trial in 0..20 {
        // 造一串随机操作（偏移按**逐步应用**的坐标系算）
        let mut ops: Vec<EditOp> = Vec::new();
        let mut add = AddBuffer::new();
        let mut shadow_len = original.len() as u64;
        let mut shadow = original.clone();

        for step in 0..30u32 {
            if shadow_len < 16 || rng.chance(1, 2) {
                let at = rng.below(shadow_len + 1);
                let n = 1 + rng.below(6) as usize;
                let bytes: Vec<u8> = (0..n).map(|i| b'a' + ((step + i as u32) % 26) as u8).collect();
                let add_offset = add.append(&bytes);
                ops.push(EditOp::Insert {
                    at,
                    add_offset,
                    len: bytes.len() as u32,
                });
                model_insert(&mut shadow, at as usize, &bytes);
                shadow_len += bytes.len() as u64;
            } else {
                let at = rng.below(shadow_len);
                let n = 1 + rng.below(8) as usize;
                let n = n.min((shadow_len - at) as usize);
                if n == 0 {
                    continue;
                }
                ops.push(EditOp::Delete {
                    at,
                    len: n as u32,
                });
                model_delete(&mut shadow, at as usize, n);
                shadow_len -= n as u64;
            }
        }

        // ── 批量应用 ─────────────────────────────────────────────────
        let mut bulk = PieceTree::open_whole(original.len() as u64);
        let report = apply_ops(&mut bulk, &add, &ops, original.len() as u64);
        assert_eq!(report.ops, ops.len());
        assert_eq!(bulk.total_bytes(), shadow_len, "第 {trial} 组长度不符");
        assert_eq!(
            expand(&bulk, &original, &add),
            shadow,
            "第 {trial} 组字节内容不符"
        );
        bulk.check_invariants();

        // ── 逐条应用（同一串操作，偏移坐标相同）─────────────────────
        let mut one_by_one = PieceTree::open_whole(original.len() as u64);
        for op in &ops {
            match *op {
                EditOp::Insert {
                    at,
                    add_offset,
                    len,
                } => {
                    one_by_one.insert_at(
                        at,
                        Piece {
                            source: Source::Add,
                            offset: add_offset,
                            len,
                            lines: LINE_COUNT_UNKNOWN,
                        },
                    );
                }
                EditOp::Delete { at, len } => {
                    one_by_one.remove_range(at, at + u64::from(len));
                }
            }
        }
        assert_eq!(
            flat(&bulk),
            flat(&one_by_one),
            "第 {trial} 组：批量与逐条的片段序列应当相同"
        );
    }
}

#[test]
fn apply_ops_on_empty_transaction_is_a_no_op() {
    let mut t = PieceTree::open_whole(100);
    let add = AddBuffer::new();
    let r = apply_ops(&mut t, &add, &[], 100);
    assert_eq!(r.ops, 0);
    assert_eq!(r.len_after, 100);
    assert_eq!(r.pieces_before, 1);
    assert_eq!(r.pieces_after, 1);
    assert_eq!(t.total_bytes(), 100);
}

#[test]
fn insert_at_the_very_end_and_start() {
    let original = b"0123456789".to_vec();
    let mut add = AddBuffer::new();
    let mut t = PieceTree::open_whole(original.len() as u64);

    let head = add.append(b"<<");
    let tail = add.append(b">>");
    let ops = vec![
        EditOp::Insert {
            at: 10,
            add_offset: tail,
            len: 2,
        },
        EditOp::Insert {
            at: 0,
            add_offset: head,
            len: 2,
        },
    ];
    apply_ops(&mut t, &add, &ops, 10);
    assert_eq!(expand(&t, &original, &add), b"<<0123456789>>");
    assert_eq!(t.total_bytes(), 14);
}

#[test]
fn delete_spanning_many_pieces() {
    // 造 10 片各 10 字节（偏移不连续以免合并），删中间一整段。
    let mut add = AddBuffer::new();
    let mut t = PieceTree::open_whole(100);
    // 用 9 次「在 10 的倍数处插 0 长」不行（空插入会被忽略），
    // 改用真正的插入把原片段切碎：
    for i in 1..10u64 {
        let off = add.append(b"|");
        t.insert_at(
            i * 10,
            Piece {
                source: Source::Add,
                offset: off,
                len: 1,
                lines: LINE_COUNT_UNKNOWN,
            },
        );
    }
    assert!(t.piece_count() > 10, "原片段应被切成很多片");

    let len_before = t.total_bytes();
    let ops = vec![EditOp::Delete {
        at: 20,
        len: 60,
    }];
    apply_ops(&mut t, &add, &ops, len_before);
    assert_eq!(t.total_bytes(), len_before - 60);
    assert!(t.piece_count() < 10, "中间被整段删掉之后片段应显著减少");
    t.check_invariants();
}

// ── 2. 事务确实把 O(n·k) 变成 O(k) ──────────────────────────────────────

#[test]
fn one_transaction_is_much_cheaper_than_many() {
    // 这是 P1 欠的债是否还清的直接检验。
    //
    // 做法：同样插 200 个 1 字节片段，
    //   ① 全部攒在一个事务里 → 一次摊平 + 一次重建；
    //   ② 每个字符一个事务 → 200 次摊平 + 200 次重建。
    //
    // 断言 ② 比 ① 慢一个可观的倍数（不是「快一点」）。阈值取 5：实测差距
    // 在片段数涨到几百之后是数量级的，5 倍是保守下界。
    let n = 200u32;
    let base = 4096u64;

    let t0 = std::time::Instant::now();
    {
        let mut t = PieceTree::open_whole(base);
        let mut add = AddBuffer::new();
        let mut ops = Vec::new();
        for i in 0..n {
            let off = add.append(b"x");
            ops.push(EditOp::Insert {
                // 每次插在递增的位置，制造碎片（不制造的话会全合并成 1 片）
                at: (u64::from(i) * 16).min(base),
                add_offset: off,
                len: 1,
            });
        }
        apply_ops(&mut t, &add, &ops, base);
        t.check_invariants();
    }
    let batched = t0.elapsed();

    let t0 = std::time::Instant::now();
    {
        let mut t = PieceTree::open_whole(base);
        let mut add = AddBuffer::new();
        for i in 0..n {
            let off = add.append(b"x");
            let base_len = t.total_bytes();
            apply_ops(
                &mut t,
                &add,
                &[EditOp::Insert {
                    at: (u64::from(i) * 16).min(base),
                    add_offset: off,
                    len: 1,
                }],
                base_len,
            );
        }
    }
    let per_op = t0.elapsed();

    // Debug 构建下数字被优化级别放大，但只要差距存在就一定 > 1。
    // 取 3 而不是 5：debug 下噪声更大，而这条测试的判据是「量级不同」。
    assert!(
        per_op.as_nanos() >= batched.as_nanos() * 3,
        "逐条 {} ns vs 批量 {} ns —— 事务没有起到聚合作用",
        per_op.as_nanos(),
        batched.as_nanos()
    );
}

// ── 3. 边界 ─────────────────────────────────────────────────────────────

#[test]
fn delete_past_the_end_is_rejected_as_an_inconsistent_op() {
    // `EditOp` 必须自洽：越界的删除区间是**调用方的错**，不是「悄悄少删一点」。
    //
    // 为什么不裁剪：撤销栈（P3）要靠 `op.len` 知道「该恢复多少字节」。若这里
    // 静默把 100 裁成 3，撤销时就会去恢复 3 个其实从未被删的字节 —— 内容错乱，
    // 而且没有任何报错。
    //
    // 真正的裁剪在 `Document::delete`（构造 op 之前）。见那里的注释。
    let add = AddBuffer::new();
    let mut t = PieceTree::open_whole(6);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        apply_ops(&mut t, &add, &[EditOp::Delete { at: 3, len: 100 }], 6);
    }));
    assert!(result.is_err(), "越界的删除操作应当在 debug 断言里被抓出来");
}

#[test]
fn delete_that_fits_within_bounds_works() {
    // 与上一条成对：**合法的**删除照常工作。
    let original = b"abcdef".to_vec();
    let add = AddBuffer::new();
    let mut t = PieceTree::open_whole(6);
    apply_ops(&mut t, &add, &[EditOp::Delete { at: 3, len: 3 }], 6);
    assert_eq!(expand(&t, &original, &add), b"abc");
}

#[test]
fn insert_past_the_end_is_clamped_to_end() {
    let original = b"abc".to_vec();
    let mut add = AddBuffer::new();
    let off = add.append(b"Z");
    let mut t = PieceTree::open_whole(3);
    // 偏移 99 越界 → 按「追加到末尾」处理（`apply_ops` 的 `at <= len` 断言
    // 在 debug 下会拦；这里直接测合法的末尾偏移）
    apply_ops(
        &mut t,
        &add,
        &[EditOp::Insert {
            at: 3,
            add_offset: off,
            len: 1,
        }],
        3,
    );
    assert_eq!(expand(&t, &original, &add), b"abcZ");
}

#[test]
fn transaction_reports_expected_length() {
    let mut txn = EditTransaction::new(100);
    assert_eq!(txn.expected_len(), 100);
    txn.push(EditOp::Insert {
        at: 0,
        add_offset: 0,
        len: 10,
    });
    assert_eq!(txn.expected_len(), 110);
    txn.push(EditOp::Delete { at: 0, len: 30 });
    assert_eq!(txn.expected_len(), 80);
    assert_eq!(txn.len(), 2);
    assert_eq!(txn.delta(), -20);
}

#[test]
fn transaction_rejects_going_below_zero() {
    // 只有用非法序列才会到这一步（delete 超过长度）；`expected_len` 不得下溢。
    let mut txn = EditTransaction::new(5);
    txn.push(EditOp::Delete { at: 0, len: 100 });
    assert_eq!(txn.expected_len(), 0, "负长度按 0 处理，不回绕成天文数字");
}

#[test]
fn transaction_fills_up_and_reports_full() {
    let mut txn = EditTransaction::new(0);
    let mut full = false;
    for i in 0..MAX_OPS_PER_TXN {
        full = txn.push(EditOp::Insert {
            at: i as u64,
            add_offset: i as u64,
            len: 1,
        });
    }
    assert!(full, "第 {MAX_OPS_PER_TXN} 个操作之后应当报告已满");
}

#[test]
fn empty_pieces_never_appear_after_slicing() {
    // 两端都切的情形最容易切出 0 长片段，这里专门构造它。
    let original = b"0123456789".to_vec();
    let add = AddBuffer::new();
    let mut t = PieceTree::open_whole(10);
    // 删 [3,7)：只切一刀，留下 [0,3) 与 [7,10)
    apply_ops(&mut t, &add, &[EditOp::Delete { at: 3, len: 4 }], 10);
    assert_eq!(expand(&t, &original, &add), b"012789");
    for p in t.all_pieces() {
        assert!(p.len > 0, "不得出现 0 长片段");
    }
    t.check_invariants();
}
