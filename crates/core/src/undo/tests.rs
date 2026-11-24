//! `UndoStack` 与逆操作的纯单测（不碰 `Document`）。
//!
//! 三组：
//!
//! 1. **逆操作的形状**：`Insert` 的逆是 `Delete`；`Delete` 的逆是「按片段边界拍出来的
//!    若干 `Insert`」—— 后者是本模块存在的理由（见模块文档的被否决方案一）；
//! 2. **栈语义**：合并、redo 清空、depth、保存点位置；
//! 3. **边界**：空单元、`break_group`、压缩。

use super::*;

/// 一片「未数过行数」的原文件片段。
fn orig(offset: u64, len: u32) -> Piece {
    Piece {
        source: Source::Original,
        offset,
        len,
        lines: crate::piece::LINE_COUNT_UNKNOWN,
    }
}

/// 一片来自修改缓冲的片段。
fn add(offset: u64, len: u32) -> Piece {
    Piece {
        source: Source::Add,
        offset,
        len,
        lines: crate::piece::LINE_COUNT_UNKNOWN,
    }
}

// ── 1. 逆操作的形状 ─────────────────────────────────────────────────────

#[test]
fn inverse_of_insert_is_a_delete() {
    let e = inverse_of_insert(10, 5);
    assert_eq!(e.ops(), &[EditOp::Delete { at: 10, len: 5 }]);
    assert_eq!(e.range(), (10, 5), "撤销区间就是被插进去的那一段");
    assert_eq!(e.cursor_after(), 10, "P4 的光标放回插入点");
}

#[test]
fn spans_of_a_delete_inside_one_piece_is_one_span() {
    // 一整片 100 字节，删它的 [20, 30)。
    let pieces = vec![orig(0, 100)];
    let spans = spans_for_delete(&pieces, 20, 30);
    assert_eq!(
        spans,
        vec![RemovedSpan {
            source: Source::Original,
            offset: 20,
            len: 10
        }]
    );
    let e = inverse_of_delete(20, 10, &spans);
    assert_eq!(
        e.ops(),
        &[EditOp::Insert {
            at: 20,
            add_offset: 20,
            len: 10
        }]
    );
}

#[test]
fn spans_of_a_delete_across_original_and_add_are_three() {
    // 这正是「只记 (at, len) 不够」的那个局面（模块文档方案一的例子）：
    //   文档 = Original[0,4) + Add[0,3) + Original[4,8)，即 "ABCD" "xyz" "EFGH"
    //   删 [2, 8) = "CD" + "xyz" + "E" → 三片，横跨两个来源。
    let pieces = vec![orig(0, 4), add(0, 3), orig(4, 4)];
    let spans = spans_for_delete(&pieces, 2, 8);
    assert_eq!(
        spans,
        vec![
            RemovedSpan {
                source: Source::Original,
                offset: 2,
                len: 2
            },
            RemovedSpan {
                source: Source::Add,
                offset: 0,
                len: 3
            },
            RemovedSpan {
                source: Source::Original,
                offset: 4,
                len: 1
            },
        ],
        "被删的 6 字节散落在三片里 —— 一个 (at,len) 说不清它们从哪来"
    );
    let e = inverse_of_delete(2, 6, &spans);
    assert_eq!(e.len(), 3, "逆操作必须是三条 Insert，各引用一段");
    assert_eq!(
        e.ops(),
        &[
            EditOp::Insert {
                at: 2,
                add_offset: 2,
                len: 2
            },
            EditOp::Insert {
                at: 4,
                add_offset: 0,
                len: 3
            },
            EditOp::Insert {
                at: 7,
                add_offset: 4,
                len: 1
            },
        ],
        "插回位置必须按文档顺序向右推进，否则字节序会乱"
    );
}

#[test]
fn spans_are_empty_for_an_empty_or_inverted_range() {
    let pieces = vec![orig(0, 10)];
    assert!(spans_for_delete(&pieces, 5, 5).is_empty());
    assert!(spans_for_delete(&pieces, 7, 3).is_empty());
    assert!(inverse_of_delete(5, 0, &[]).is_empty());
}

#[test]
fn span_of_covers_all_operations() {
    let ops = [
        EditOp::Insert {
            at: 30,
            add_offset: 0,
            len: 5,
        },
        EditOp::Delete { at: 10, len: 2 },
    ];
    assert_eq!(span_of(&ops), (10, 25), "[10, 35)");
    assert_eq!(span_of(&[]), (0, 0));
}

// ── 2. 栈语义 ───────────────────────────────────────────────────────────

/// 一个最简单元：在 `at` 处插入了 `len` 字节（逆操作是删掉它们）。
fn unit(at: u64, len: u32) -> UndoEntry {
    inverse_of_insert(at, len)
}

#[test]
fn push_and_pop_move_between_the_two_stacks() {
    let mut s = UndoStack::new();
    assert!(!s.can_undo() && !s.can_redo());
    s.push_unit(unit(0, 1));
    s.push_unit(unit(5, 2));
    assert_eq!((s.undo_depth(), s.redo_depth()), (2, 0));
    assert_eq!(s.cursor(), 2);

    let e = s.pop_undo().unwrap();
    assert_eq!(e.range(), (5, 2), "后压的先弹（LIFO）");
    assert_eq!((s.undo_depth(), s.redo_depth()), (1, 1));
    assert_eq!(s.cursor(), 1);

    let e = s.pop_redo().unwrap();
    assert_eq!(e.range(), (5, 2));
    assert_eq!((s.undo_depth(), s.redo_depth()), (2, 0));
    assert_eq!(s.cursor(), 2);

    s.pop_undo();
    s.pop_undo();
    assert!(!s.can_undo());
    assert_eq!(s.pop_undo(), None);
}

#[test]
fn a_new_edit_clears_the_redo_stack() {
    // 分叉之后 redo 描述的是另一条历史：留着会让 Ctrl+Y 给出一个从未存在过的文档。
    let mut s = UndoStack::new();
    s.push_unit(unit(0, 1));
    s.push_unit(unit(2, 1));
    s.pop_undo();
    assert_eq!(s.redo_depth(), 1);
    s.push_unit(unit(9, 1));
    assert_eq!(s.redo_depth(), 0, "新编辑必须清空 redo");
    assert_eq!(s.undo_depth(), 2);
}

#[test]
fn coalesce_merges_only_with_the_same_key() {
    let mut s = UndoStack::new();
    s.set_next_scope(CoalesceScope::Typing, 0);
    assert!(!s.push_unit(unit(0, 1)), "第一个单元只能新建");
    s.set_next_scope(CoalesceScope::Typing, 0);
    assert!(s.push_unit(unit(1, 1)), "同键应并入栈顶");
    s.set_next_scope(CoalesceScope::Deleting, 0);
    assert!(!s.push_unit(unit(5, 1)), "不同类别应新开单元");
    s.set_next_scope(CoalesceScope::Deleting, 1);
    assert!(!s.push_unit(unit(6, 1)), "不同批次应新开单元");
    assert_eq!(s.undo_depth(), 3);
}

#[test]
fn coalesced_units_undo_in_reverse_order() {
    let mut s = UndoStack::new();
    s.set_next_scope(CoalesceScope::Typing, 0);
    s.push_unit(unit(0, 1));
    s.set_next_scope(CoalesceScope::Typing, 0);
    s.push_unit(unit(1, 1));
    let e = s.pop_undo().unwrap();
    assert_eq!(e.len(), 2);
    // 后做的先撤：倒序是 1 处的删除在前，0 处在后。
    assert_eq!(
        e.ops(),
        &[
            EditOp::Delete { at: 1, len: 1 },
            EditOp::Delete { at: 0, len: 1 }
        ]
    );
    // 区间取并：覆盖 [0, 2)
    assert_eq!(e.range(), (0, 2));
}

#[test]
fn break_group_prevents_the_next_merge() {
    let mut s = UndoStack::new();
    s.set_next_scope(CoalesceScope::Typing, 0);
    s.push_unit(unit(0, 1));
    s.break_group();
    s.set_next_scope(CoalesceScope::Typing, 0);
    assert!(!s.push_unit(unit(1, 1)), "break 之后必须新开单元");
    assert_eq!(s.undo_depth(), 2);
}

#[test]
fn an_empty_unit_is_not_pushed() {
    // 逆操作被抵销光了（「插一个字符再删掉它」并成一个单元）。压一个空单元会让
    // 用户按 Ctrl+Z 看起来什么都没发生 —— 比不压更糟。
    let mut s = UndoStack::new();
    assert!(!s.push_unit(inverse_of_delete(0, 0, &[])));
    assert_eq!(s.undo_depth(), 0);
    assert!(!s.can_undo());
}

#[test]
fn undo_and_redo_break_the_coalescing_chain() {
    let mut s = UndoStack::new();
    s.set_next_scope(CoalesceScope::Typing, 0);
    s.push_unit(unit(0, 1));
    s.pop_undo();
    // 撤销之后再输入是**新**批次：即便键看起来相同也不能并回去。
    s.set_next_scope(CoalesceScope::Typing, 0);
    assert!(!s.push_unit(unit(1, 1)));
    assert_eq!(s.undo_depth(), 1);
}

#[test]
fn cursor_tracks_position_for_the_save_point() {
    let mut s = UndoStack::new();
    s.push_unit(unit(0, 1));
    s.push_unit(unit(1, 1));
    let saved = s.cursor();
    assert_eq!(saved, 2);
    s.pop_undo();
    assert_ne!(s.cursor(), saved, "撤销之后位置变了 → 脏");
    s.pop_redo();
    assert_eq!(s.cursor(), saved, "重做回去 → 又干净了");
}

#[test]
fn memory_bytes_grows_with_history() {
    let mut s = UndoStack::new();
    let empty = s.memory_bytes();
    for i in 0..100 {
        s.push_unit(unit(i, 1));
    }
    assert!(s.memory_bytes() > empty);
}

// ── 3. 压缩 ─────────────────────────────────────────────────────────────

#[test]
fn compress_merges_adjacent_deletes() {
    let ops = [
        EditOp::Delete { at: 0, len: 1 },
        EditOp::Delete { at: 1, len: 1 },
        EditOp::Delete { at: 2, len: 1 },
    ];
    assert_eq!(compress(&ops), vec![EditOp::Delete { at: 0, len: 3 }]);
}

#[test]
fn compress_merges_inserts_only_when_the_add_buffer_is_contiguous_too() {
    let contiguous = [
        EditOp::Insert {
            at: 0,
            add_offset: 100,
            len: 1,
        },
        EditOp::Insert {
            at: 1,
            add_offset: 101,
            len: 1,
        },
    ];
    assert_eq!(
        compress(&contiguous),
        vec![EditOp::Insert {
            at: 0,
            add_offset: 100,
            len: 2
        }],
        "文档偏移与缓冲偏移都连续 → 可以并成一次插入"
    );

    let non_contiguous = [
        EditOp::Insert {
            at: 0,
            add_offset: 100,
            len: 1,
        },
        EditOp::Insert {
            at: 1,
            add_offset: 500,
            len: 1,
        },
    ];
    assert_eq!(
        compress(&non_contiguous).len(),
        2,
        "缓冲里不连续就**不能**并 —— EditOp::Insert 只认一段连续区间"
    );
}

#[test]
fn compress_does_not_merge_across_a_gap_or_across_kinds() {
    let gap = [
        EditOp::Delete { at: 0, len: 1 },
        EditOp::Delete { at: 5, len: 1 },
    ];
    assert_eq!(compress(&gap).len(), 2);

    let mixed = [
        EditOp::Delete { at: 0, len: 1 },
        EditOp::Insert {
            at: 0,
            add_offset: 0,
            len: 1,
        },
    ];
    assert_eq!(compress(&mixed).len(), 2);
}

#[test]
fn add_refs_are_checked_against_the_buffer_length() {
    let e = inverse_of_delete(
        0,
        3,
        &[RemovedSpan {
            source: Source::Add,
            offset: 5,
            len: 3,
        }],
    );
    assert!(e.add_refs_are_within(8), "引用 [5,8) 落在长度 8 的缓冲里");
    assert!(!e.add_refs_are_within(7), "缓冲只有 7 字节时引用越界");
}
