//! 接线层的单测（P4b）—— 「按键 → 文档 + 光标 + 撤销批次」的语义。
//!
//! 这一组用**真的 `Document`**（落在 `.pdc-tmp/`），因为它要证明的正是
//! 「`Editor` 与 `Document` 的配合」：撤销单元的合并、只读拒绝、提交之后
//! `read_range` 能不能看到新字节。用替身测不到这些。
//!
//! | 组 | 钉住的性质 |
//! |---|---|
//! | 插入 | 光标跟着走；`end_edit` 之后字节真的在树上 |
//! | 退格 / Delete | 跨行时把行尾当普通字节删；文档首/尾是 no-op 而不是报错 |
//! | 选区 | 有选区时插入 = 覆盖；退格 = 删选区 |
//! | 撤销批次 | 连续输入合成**一个**单元；光标移动后断开 |
//! | 只读 | 每个编辑入口都 `Rejected`，且**文档没变** |
//! | 换行 | `Enter` 插的是文档风格（LF / CRLF） |
//! | 读量 | `DocSource::read` 硬钳到一窗（与文件大小无关） |

use super::*;
use crate::caret::{Granularity, Grid, Motion, Select};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

static SEQ: AtomicU32 = AtomicU32::new(0);

/// 一个临时文件 + 它打开的 `Document`。
struct Fixture {
    path: PathBuf,
    doc: Document,
}

impl Fixture {
    fn new(name: &str, bytes: &[u8]) -> Self {
        Self::with_options(name, bytes, projectdocs_core::OpenOptions::new())
    }

    fn readonly(name: &str, bytes: &[u8]) -> Self {
        Self::with_options(
            name,
            bytes,
            projectdocs_core::OpenOptions::new().read_only(true),
        )
    }

    fn with_options(name: &str, bytes: &[u8], options: projectdocs_core::OpenOptions) -> Self {
        let dir = projectdocs_testutil::process_dir("shell/editor");
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("{name}-{}-{n}.txt", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let doc = Document::open_with(&path, options, None).unwrap();
        // 4 MiB 的测试文件在默认 1 GiB 映射窗口里是**单窗口**，与「跨窗口滑动」无关 ——
        // 这里要测的是光标读量，不是映射边界。
        Self { path, doc }
    }

    /// 文档现在的全部字节（**走 `read_range`**，所以只有已提交的内容会出现）。
    fn bytes(&mut self) -> Vec<u8> {
        let len = self.doc.len().min(u64::from(u32::MAX)) as u32;
        self.doc.read_range(0, len).unwrap()
    }

    fn text(&mut self) -> String {
        String::from_utf8_lossy(&self.bytes()).into_owned()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn grid(page_rows: usize) -> Grid {
    Grid {
        top_line: 0,
        page_rows,
        columns: 200,
    }
}

/// 在 `offset` 处建一个编辑器。
fn editor_at(readonly: bool, offset: u64) -> Editor {
    Editor::new(offset, b"\n", readonly)
}

#[test]
fn delete_all_and_retype_stays_stable() {
    let mut f = Fixture::new("delete-all-loop", b"abc\n");
    let mut ed = editor_at(false, 0);
    for i in 0..2000 {
        ed.select_all(&mut f.doc);
        ed.delete_selection(&mut f.doc);
        assert_eq!(f.doc.len(), 0, "第 {i} 轮必须删空");
        ed.insert(&mut f.doc, b"abc\n");
        assert_eq!(ed.offset(), 4, "第 {i} 轮光标");
    }
    assert_eq!(f.text(), "abc\n");
}

#[test]
fn delete_all_then_undo_redo_stays_stable() {
    let mut f = Fixture::new("delete-all-undo", b"abc\n");
    let mut ed = editor_at(false, 0);
    for _ in 0..500 {
        ed.select_all(&mut f.doc);
        ed.delete_selection(&mut f.doc);
        ed.undo(&mut f.doc);
        assert_eq!(f.text(), "abc\n");
        ed.redo(&mut f.doc);
        assert_eq!(f.doc.len(), 0);
    }
}

// ── 插入 ────────────────────────────────────────────────────────────────

#[test]
fn typing_commits_each_key_and_moves_the_caret() {
    let mut f = Fixture::new("typing", b"abc\n");
    let mut ed = editor_at(false, 0);
    let out = ed.insert(&mut f.doc, b"X");
    assert!(matches!(out, EditOutcome::Replaced { inserted: 1, .. }), "{out:?}");
    assert_eq!(ed.offset(), 1, "光标必须跟着插入走");
    // **提交之后** `read_range` 才看得到新字节 —— 这一条决定了「每键必须 end_edit」。
    assert_eq!(f.text(), "Xabc\n");
}

#[test]
fn typing_with_a_selection_replaces_it() {
    let mut f = Fixture::new("replace-sel", b"abcdef\n");
    let mut ed = editor_at(false, 0);
    ed.caret = Caret {
        anchor: 1,
        head: 4,
        goal: None,
    };
    let out = ed.insert(&mut f.doc, b"Z");
    assert!(
        matches!(out, EditOutcome::Replaced { inserted: 1, deleted: 3, .. }),
        "{out:?}"
    );
    assert_eq!(ed.offset(), 2);
    assert!(!ed.has_selection(), "插入之后选区必须收拢");
    assert_eq!(f.text(), "aZef\n");
}

#[test]
fn inserting_an_empty_slice_is_a_no_op() {
    let mut f = Fixture::new("empty-ins", b"abc\n");
    let mut ed = editor_at(false, 1);
    assert_eq!(ed.insert(&mut f.doc, b""), EditOutcome::Unchanged);
    assert_eq!(f.text(), "abc\n");
}

// ── 退格 / Delete ───────────────────────────────────────────────────────

#[test]
fn backspace_deletes_the_character_before_the_caret() {
    let mut f = Fixture::new("bs", b"abc\n");
    let mut ed = editor_at(false, 2);
    let out = ed.backspace(&mut f.doc);
    assert!(matches!(out, EditOutcome::Replaced { deleted: 1, .. }), "{out:?}");
    assert_eq!(ed.offset(), 1);
    assert_eq!(f.text(), "ac\n");
}

#[test]
fn backspace_at_the_start_of_a_line_joins_it_with_the_previous_one() {
    // 行首按退格 = 删掉上一个换行（两行合成一行），这是所有编辑器的行为。
    let mut f = Fixture::new("bs-join", b"abc\ndef\n");
    let mut ed = editor_at(false, 4);
    let out = ed.backspace(&mut f.doc);
    assert!(matches!(out, EditOutcome::Replaced { deleted: 1, .. }), "{out:?}");
    assert_eq!(ed.offset(), 3, "光标落在被删的那个换行的位置");
    assert_eq!(f.text(), "abcdef\n");
}

#[test]
fn backspace_at_the_document_start_does_nothing_and_says_nothing() {
    let mut f = Fixture::new("bs-start", b"abc\n");
    let mut ed = editor_at(false, 0);
    let out = ed.backspace(&mut f.doc);
    assert_eq!(out, EditOutcome::Unchanged, "文档首退格不是「被拒绝」");
    assert!(!f.doc.is_dirty(), "什么都没变，不该变脏");
    assert_eq!(f.text(), "abc\n");
}

#[test]
fn delete_removes_the_character_after_the_caret_and_joins_lines() {
    let mut f = Fixture::new("del", b"abc\ndef\n");
    let mut ed = editor_at(false, 3);
    {
        let out = ed.delete_forward(&mut f.doc);
        assert!(matches!(out, EditOutcome::Replaced { deleted: 1, .. }), "{out:?}");
        assert_eq!(ed.offset(), 3, "光标不动");
    }
    assert_eq!(f.text(), "abcdef\n", "Delete 在行尾删掉换行，两行合并");
    // 在文件尾按 Delete：no-op。
    let mut ed2 = editor_at(false, 7);
    assert_eq!(
        ed2.delete_forward(&mut f.doc),
        EditOutcome::Unchanged
    );
}

#[test]
fn backspace_removes_the_whole_line_break_so_crlf_is_not_split() {
    // CRLF：在第二行行首按退格，必须**两个字节一起**删掉。
    //
    // # 为什么不是「一次吃一个字节」
    //
    // 我一开始写的是「先吃 `\n`、再吃 `\r`」，理由是「光标左边一个字符 = 一个字节」。
    // 那是错的：`\r\n` 是**一条**行尾，退格的本义是「删掉光标左边那个字符」，
    // 而行尾在用户的心里是一个字符。只吃 `\n` 会留下一个裸 `\r` ——
    // 它在那之后会被当成一条独立行尾，文件从「纯 CRLF」变成「混合换行」，
    // 而且屏幕上看不出任何区别（`\r` 不占列）。这类静默的数据损坏比崩溃更糟。
    let mut f = Fixture::new("crlf-join", b"abc\r\ndef\r\n");
    let mut ed = editor_at(false, 5);
    let out = ed.backspace(&mut f.doc);
    assert!(
        matches!(out, EditOutcome::Replaced { deleted: 2, .. }),
        "整条 CRLF 一起删：{out:?}"
    );
    assert_eq!(ed.offset(), 3);
    assert_eq!(f.text(), "abcdef\r\n", "两行合并，没有留下裸 \\r");
}

// ── 选区 ────────────────────────────────────────────────────────────────

#[test]
fn backspace_with_a_selection_deletes_the_whole_selection() {
    let mut f = Fixture::new("bs-sel", b"abcdef\n");
    let mut ed = editor_at(false, 0);
    ed.caret = Caret {
        anchor: 1,
        head: 4,
        goal: None,
    };
    let out = ed.backspace(&mut f.doc);
    assert!(matches!(out, EditOutcome::Replaced { deleted: 3, .. }), "{out:?}");
    assert_eq!(ed.offset(), 1);
    assert_eq!(f.text(), "aef\n");
}

#[test]
fn select_all_covers_the_whole_document() {
    let mut f = Fixture::new("select-all", b"abc\ndef\n");
    let mut ed = editor_at(false, 3);
    let m = ed.select_all(&mut f.doc);
    assert!(m.moved);
    assert_eq!((ed.caret.anchor, ed.caret.head), (0, 8));
    assert_eq!(ed.selection_bytes(&mut f.doc), Some(b"abc\ndef\n".to_vec()));
}

#[test]
fn selection_bytes_reads_exactly_the_selected_span() {
    let mut f = Fixture::new("sel-bytes", b"0123456789\n");
    let mut ed = editor_at(false, 0);
    ed.caret = Caret {
        anchor: 3,
        head: 7,
        goal: None,
    };
    assert_eq!(ed.selection_bytes(&mut f.doc), Some(b"3456".to_vec()));
    // 没有选区时是 `None`（调用方据此「什么都不做」）。
    ed.caret = Caret::at(2);
    assert_eq!(ed.selection_bytes(&mut f.doc), None);
}

// ── 撤销批次 ────────────────────────────────────────────────────────────

#[test]
fn consecutive_typing_is_one_undo_unit() {
    let mut f = Fixture::new("undo-typing", b"\n");
    let mut ed = editor_at(false, 0);
    for ch in b"hello" {
        ed.insert(&mut f.doc, &[*ch]);
    }
    assert_eq!(f.text(), "hello\n");
    assert_eq!(f.doc.undo_depth(), 1, "连续输入必须合成**一个**撤销单元");
    {
        ed.undo(&mut f.doc);
    }
    assert_eq!(f.text(), "\n", "一次 Ctrl+Z 撤掉整批");
    {
        ed.redo(&mut f.doc);
    }
    assert_eq!(f.text(), "hello\n");
    assert_eq!(ed.offset(), 5, "重做之后光标落在改动末尾");
}

#[test]
fn moving_the_caret_breaks_the_undo_batch() {
    let mut f = Fixture::new("undo-break", b"\n");
    let mut ed = editor_at(false, 0);
    {
        ed.insert(&mut f.doc, b"a");
    }
    // 移动一次光标 → 下一次输入开新单元。
    {
        let _ = ed.move_to(&mut f.doc, Motion::LineEnd, Select::Move, &grid(5));
    }
    {
        ed.insert(&mut f.doc, b"b");
    }
    assert_eq!(f.text(), "ab\n");
    assert_eq!(f.doc.undo_depth(), 2, "光标移动之后必须断开批次");
    {
        ed.undo(&mut f.doc);
    }
    assert_eq!(f.text(), "a\n");
}

#[test]
fn deleting_several_times_in_a_row_is_one_undo_unit() {
    let mut f = Fixture::new("undo-del", b"abcdef\n");
    let mut ed = editor_at(false, 6);
    for _ in 0..3 {
        ed.backspace(&mut f.doc);
    }
    assert_eq!(f.text(), "abc\n");
    assert_eq!(f.doc.undo_depth(), 1, "连续删除必须合成一个撤销单元");
    {
        ed.undo(&mut f.doc);
    }
    assert_eq!(f.text(), "abcdef\n", "一次撤销恢复三个字符");
}

#[test]
fn undo_on_an_empty_stack_is_a_no_op() {
    let mut f = Fixture::new("undo-empty", b"abc\n");
    let mut ed = editor_at(false, 0);
    assert_eq!(ed.undo(&mut f.doc), EditOutcome::Unchanged);
    assert_eq!(ed.redo(&mut f.doc), EditOutcome::Unchanged);
}

// ── 只读 ────────────────────────────────────────────────────────────────

#[test]
fn every_edit_path_is_rejected_on_a_readonly_document() {
    let mut f = Fixture::readonly("ro", b"abc\ndef\n");
    assert!(f.doc.options().read_only, "前提：这份文档确实是只读的");
    let mut ed = editor_at(true, 2);
    ed.caret = Caret {
        anchor: 1,
        head: 3,
        goal: None,
    };
    let before = f.bytes();
    let outs = [
        ("insert", {
            ed.insert(&mut f.doc, b"X")
        }),
        ("backspace", {
            ed.backspace(&mut f.doc)
        }),
        ("delete", {
            ed.delete_forward(&mut f.doc)
        }),
        ("undo", {
            ed.undo(&mut f.doc)
        }),
        ("redo", {
            ed.redo(&mut f.doc)
        }),
    ];
    for (name, out) in outs {
        match out {
            EditOutcome::Rejected { reason } => {
                assert!(reason.contains("只读"), "{name} 的提示必须说清是只读：{reason}");
            }
            other => panic!("{name} 在只读文档上必须被拒绝，得到 {other:?}"),
        }
    }
    assert_eq!(f.bytes(), before, "被拒绝的编辑**不允许**改动文档");
    assert!(!f.doc.is_dirty());
}

#[test]
fn the_core_layer_refuses_readonly_editing_even_if_the_flag_is_wrong() {
    // 双保险：即使 `Editor::readonly` 被误设成 `false`，核心层也必须拒绝 ——
    // 这证明「只读」不是 UI 约定而是数据层的事实（`Document` 的文档写着这一条）。
    let mut f = Fixture::readonly("ro2", b"abc\n");
    let mut ed = editor_at(false, 1);
    let out = ed.insert(&mut f.doc, b"X");
    assert!(matches!(out, EditOutcome::Rejected { .. }), "{out:?}");
    assert_eq!(f.text(), "abc\n");
}

// ── 换行 ────────────────────────────────────────────────────────────────

#[test]
fn enter_inserts_the_document_eol_style() {
    // LF 文档
    let mut f = Fixture::new("eol-lf", b"ab\n");
    let mut ed = Editor::new(1, b"\n", false);
    ed.insert(&mut f.doc, ed.eol);
    assert_eq!(f.text(), "a\nb\n");
    // CRLF 文档
    let mut g = Fixture::new("eol-crlf", b"ab\r\n");
    let mut ed = Editor::new(1, b"\r\n", false);
    ed.insert(&mut g.doc, ed.eol);
    assert_eq!(g.text(), "a\r\nb\r\n", "CRLF 文档里 Enter 必须插两个字节");
}

// ── 读量 ────────────────────────────────────────────────────────────────

#[test]
fn doc_source_read_is_hard_clamped_to_one_window() {
    // 200 KiB 的单行：要 4 GiB 也只给一窗。
    let mut data = vec![b'x'; 200 * 1024];
    data.push(b'\n');
    let mut f = Fixture::new("clamp", &data);
    let mut src = DocSource::new(&mut f.doc);
    let got = src.read(0, u32::MAX);
    assert_eq!(got.len() as u32, crate::caret::ROW_READ);
    assert_eq!(src.bytes_read, u64::from(crate::caret::ROW_READ));
}

#[test]
fn a_tail_aware_source_knows_the_virtual_line_at_the_end_of_a_trailing_newline() {
    let mut f = Fixture::new("tail-line", b"a\n");
    let mut src = DocSource::with_tail(&mut f.doc, Some(1));
    assert_eq!(src.line_of(2), Some(1));
    assert_eq!(src.line_start(1), Some(2), "虚拟行首 = 文件长度");
    let row = src.row_at(1);
    assert_eq!(row.start, Some(2));
    assert!(row.text.is_empty());
    // 不传 tail 时行为不变：读文件口径没有第 2 行。
    let mut plain = DocSource::new(&mut f.doc);
    assert_eq!(plain.line_start(1), None);
}

#[test]
fn locating_a_line_in_a_multi_megabyte_document_reads_only_a_window_per_step() {
    // 4 MiB / 100 字节一行的文件：查行号 + 取一行，读量必须与文件大小无关。
    let mut data = Vec::with_capacity(4 << 20);
    let mut i = 0u64;
    while data.len() < (4 << 20) - 200 {
        data.extend_from_slice(format!("L{i:08} ").as_bytes());
        while data.len() % 100 != 99 {
            data.push(b'.');
        }
        data.push(b'\n');
        i += 1;
    }
    let mut f = Fixture::new("big-locate", &data);
    let mut src = DocSource::new(&mut f.doc);
    let line = src.line_of(2 << 20).unwrap();
    assert!(line > 1000, "前提：偏移 2 MiB 落在很后面的一行（{line}）");
    let after_line_of = src.bytes_read;
    let row = src.row_at(line);
    assert!(row.start.is_some());
    assert!(
        src.bytes_read - after_line_of <= u64::from(crate::caret::ROW_READ),
        "取一行最多读一窗，实得 {} 字节",
        src.bytes_read - after_line_of
    );
}

// ── 鼠标命中 → 编辑器 ───────────────────────────────────────────────────

#[test]
fn a_double_click_selection_can_be_copied_verbatim() {
    let mut f = Fixture::new("dbl-copy", b"foo bar baz\n");
    let mut ed = editor_at(false, 0);
    let g = grid(5);
    // 点 "bar" 的第二个字符（'a'）的位置 → 双击选整个词。
    let mut src = DocSource::new(&mut f.doc);
    ed.caret = crate::caret::hit_test(&mut src, &g, 8 * 5, 1, 8, 20, Granularity::Word);
    assert_eq!(ed.selection_bytes(&mut f.doc), Some(b"bar".to_vec()));
}

// ── `Tab` / `Shift+Tab`（0.2，FR-2.6）────────────────────────────────────
//
// 这一组用**真的 `Document`**，因为它要证明的是「插进去的字节真的在树上」
// 与「一次按键 = 一个撤销单元」—— 前者只有 `read_range` 能证，后者只有撤销栈能证。

/// 空格缩进（4 列）。
fn spaces() -> crate::indent::IndentStyle {
    crate::indent::IndentStyle {
        tabs: false,
        width: 4,
    }
}

#[test]
fn tab_commits_four_space_bytes_at_the_caret() {
    // 用户要求的「Tab 用空格时的输出字节」：就这四个 `0x20`，一个都不能多。
    let mut f = Fixture::new("tab-spaces", b"abc\n");
    let mut ed = editor_at(false, 1);
    let out = ed.indent(&mut f.doc, spaces());
    assert!(
        matches!(out, EditOutcome::Replaced { inserted: 4, deleted: 0, .. }),
        "{out:?}"
    );
    assert_eq!(f.bytes(), b"a    bc\n", "是 4 个空格，不是 \\t");
    assert_eq!(ed.offset(), 5, "光标落到缩进之后");
    // 提交之后才看得到 —— 与「每键必须 end_edit」同一条。
    assert!(f.doc.is_dirty());
}

#[test]
fn tab_with_tabs_commits_a_single_tab_byte() {
    // 制表符语言（Makefile）：输出是**一个** `0x09`。
    let mut f = Fixture::new("tab-tab", b"all:\n\t@echo hi\n");
    let mut ed = editor_at(false, 5);
    let out = ed.indent(
        &mut f.doc,
        crate::indent::IndentStyle::for_lang(projectdocs_text::Lang::Makefile),
    );
    assert!(
        matches!(out, EditOutcome::Replaced { inserted: 1, .. }),
        "{out:?}"
    );
    assert_eq!(f.bytes(), b"all:\n\t\t@echo hi\n", "第二行缩进变成两个 \\t");
}

#[test]
fn tab_on_a_single_line_selection_indents_the_line_without_deleting() {
    // **A07**：单行选区也不再替换成一级缩进；文字必须保留。
    let mut f = Fixture::new("tab-sel", b"abcdef\n");
    let mut ed = editor_at(false, 0);
    ed.caret = Caret {
        anchor: 1,
        head: 4,
        goal: None,
    };
    let out = ed.indent(&mut f.doc, spaces());
    assert!(
        matches!(out, EditOutcome::Replaced { inserted: 4, deleted: 0, .. }),
        "{out:?}"
    );
    assert_eq!(f.text(), "    abcdef\n", "选区文字不能消失");
    assert!(ed.has_selection(), "缩进后选区保留");
    assert_eq!((ed.caret.anchor, ed.caret.head), (5, 8));
}

#[test]
fn tab_on_multiline_selection_indents_each_line() {
    // **A07**：三行选区按一次 Tab = 三行各缩进一级，文字一个不少，一个撤销单元。
    let mut f = Fixture::new("tab-multi", b"a\nb\nc\n");
    let mut ed = editor_at(false, 0);
    ed.caret = Caret {
        anchor: 0,
        head: 6,
        goal: None,
    };
    let out = ed.indent(&mut f.doc, spaces());
    assert!(
        matches!(out, EditOutcome::Replaced { inserted: 12, deleted: 0, .. }),
        "{out:?}"
    );
    assert_eq!(f.text(), "    a\n    b\n    c\n");
    ed.undo(&mut f.doc);
    assert_eq!(f.text(), "a\nb\nc\n", "一次 Tab 必须是一个撤销单元");
}

#[test]
fn shift_tab_on_multiline_selection_outdents_each_line() {
    // **A07**：多行 Shift+Tab 每行各剪一级，文字保留、一次撤销。
    let mut f = Fixture::new("shift-tab-multi", b"    a\n    b\n    c\n");
    let mut ed = editor_at(false, 0);
    ed.caret = Caret {
        anchor: 0,
        head: 18,
        goal: None,
    };
    let out = ed.outdent(&mut f.doc, spaces());
    assert!(
        matches!(out, EditOutcome::Replaced { inserted: 0, deleted: 12, .. }),
        "{out:?}"
    );
    assert_eq!(f.text(), "a\nb\nc\n");
    ed.undo(&mut f.doc);
    assert_eq!(f.text(), "    a\n    b\n    c\n");
}

#[test]
fn tab_is_rejected_on_a_readonly_document() {
    let mut f = Fixture::readonly("tab-ro", b"abc\n");
    let mut ed = editor_at(true, 1);
    let out = ed.indent(&mut f.doc, spaces());
    match out {
        EditOutcome::Rejected { reason } => assert!(reason.contains("只读"), "{reason}"),
        other => panic!("只读文档上 Tab 必须被拒绝，得到 {other:?}"),
    }
    assert_eq!(f.text(), "abc\n", "被拒绝的编辑不允许改动文档");
}

#[test]
fn shift_tab_removes_one_level_from_the_current_line() {
    // 用户要求的「Shift+Tab 的反缩进」：8 个空格 → 4 个空格。
    let mut f = Fixture::new("shift-tab", b"        foo\nbar\n");
    let mut ed = editor_at(false, 10); // 光标在 "foo" 里
    let out = ed.outdent(&mut f.doc, spaces());
    assert!(
        matches!(out, EditOutcome::Replaced { inserted: 0, deleted: 4, .. }),
        "{out:?}"
    );
    assert_eq!(f.text(), "    foo\nbar\n", "只剪一级，第二行不动");
    assert_eq!(ed.offset(), 6, "光标随缩进一起左移");
}

#[test]
fn shift_tab_on_an_unindented_line_changes_nothing() {
    let mut f = Fixture::new("shift-tab-noop", b"foo\n");
    let mut ed = editor_at(false, 2);
    let out = ed.outdent(&mut f.doc, spaces());
    assert_eq!(out, EditOutcome::Unchanged, "顶格行：无事可做，不是被拒绝");
    assert_eq!(f.text(), "foo\n");
    assert!(!f.doc.is_dirty());
}

#[test]
fn shift_tab_removes_a_real_tab_byte_on_a_makefile() {
    let mut f = Fixture::new("shift-tab-mk", b"all:\n\t\t@echo hi\n");
    let mut ed = editor_at(false, 8);
    let out = ed.outdent(
        &mut f.doc,
        crate::indent::IndentStyle::for_lang(projectdocs_text::Lang::Makefile),
    );
    assert!(
        matches!(out, EditOutcome::Replaced { deleted: 1, .. }),
        "真 Tab 一级只占 1 个字节：{out:?}"
    );
    assert_eq!(f.bytes(), b"all:\n\t@echo hi\n");
}

#[test]
fn each_tab_is_its_own_undo_unit() {
    // 一次用户动作 = 一个撤销单元：连按两次 `Tab`，`Ctrl+Z` 只该撤掉后一次。
    //
    // 这一条是刻意与「连续打字合成一个单元」**不同**的：缩进不是一个字，
    // 用户要在两行之间各按一次 `Tab` 时，一次 `Ctrl+Z` 撤掉两行是意外的。
    let mut f = Fixture::new("tab-undo", b"x\n");
    let mut ed = editor_at(false, 0);
    ed.indent(&mut f.doc, spaces());
    ed.indent(&mut f.doc, spaces());
    assert_eq!(f.text(), "        x\n");
    ed.undo(&mut f.doc);
    assert_eq!(f.text(), "    x\n", "只撤销最后一次 Tab");
    ed.undo(&mut f.doc);
    assert_eq!(f.text(), "x\n", "再撤一次才回到原样");
}

#[test]
fn outdent_is_one_undo_unit_even_though_it_deletes_four_bytes() {
    // 反缩进删 4 个字节，但它是**一个**事务 —— 一次 `Ctrl+Z` 就该全回来。
    // 若实现成「退格 4 次」，这里会只回来 1 个空格。
    let mut f = Fixture::new("outdent-undo", b"    x\n");
    let mut ed = editor_at(false, 5);
    ed.outdent(&mut f.doc, spaces());
    assert_eq!(f.text(), "x\n");
    ed.undo(&mut f.doc);
    assert_eq!(f.text(), "    x\n", "一次撤销必须整级回来");
}

// ── 多光标（FR-2.3）──────────────────────────────────────────────────────

#[test]
fn backspace_at_eof_on_a_one_megabyte_line_deletes_one_char() {
    // **A04**：1 MiB 单行，光标在文件尾按退格只能删最后一个字符 —— 旧实现会把
    // `(64 KiB, len)` 当成一次删除，整行尾部消失。
    let mut f = Fixture::new("long-line-backspace", &vec![b'x'; 1 << 20]);
    let len = 1u64 << 20;
    let mut ed = editor_at(false, len);
    ed.backspace(&mut f.doc);
    assert_eq!(f.doc.len(), len - 1, "只能少一个字节");
    let text = f.text();
    assert_eq!(text.len(), (len - 1) as usize);
    assert!(text.bytes().all(|b| b == b'x'), "除最后一个字节外内容不变");
}

#[test]
fn multi_cursor_insert_applies_to_every_caret_in_one_undo_unit() {
    let mut f = Fixture::new("multi-insert", b"abc\ndef\n");
    let mut ed = editor_at(false, 0);
    ed.set_carets(Caret::at(0), vec![Caret::at(4)]);
    assert_eq!(ed.cursor_count(), 2);

    let out = ed.insert(&mut f.doc, b"X");
    assert!(
        matches!(out, EditOutcome::Replaced { inserted: 2, deleted: 0, .. }),
        "{out:?}"
    );
    assert_eq!(f.text(), "Xabc\nXdef\n");
    assert_eq!(ed.cursor_count(), 2);
    assert_eq!(ed.caret.head, 1);
    // 第二个光标原在 4（`d` 前）。插入 X 后它在 6（X 之后、d 之前）：
    // 低位插入（0）把高位那段整体右移了 1，不能只用「原起点 + 1」。
    assert_eq!(ed.extras[0].head, 6);

    ed.undo(&mut f.doc);
    assert_eq!(f.text(), "abc\ndef\n", "一次 Ctrl+Z 回到全部替换前");
    assert_eq!(ed.cursor_count(), 1, "撤销收起多光标");
}

#[test]
fn ctrl_d_still_whole_word_after_first_selection() {
    // **C09**：第二次 Ctrl+D 不能把 `foobar` 的前三个字节当成 `foo`。
    let mut f = Fixture::new("ctrl-d-word", b"foo foobar foo\n");
    let mut ed = editor_at(false, 1);
    assert!(ed.add_next_occurrence(&mut f.doc), "第一次选中 foo");
    assert_eq!(ed.caret.selection(), Some((0, 3)));
    assert!(ed.add_next_occurrence(&mut f.doc), "第二次加下一处");
    let starts: Vec<u64> = ed.all_carets().iter().map(|c| c.start()).collect();
    assert!(starts.contains(&11), "必须命中独立的 foo：{starts:?}");
    assert!(!starts.contains(&4), "不能命中 foobar 的前缀：{starts:?}");
}

#[test]
fn paste_normalizes_lf_and_crlf_to_the_document_eol() {
    // **C02**：CRLF 文档粘贴 LF/CRLF/裸 CR，全部变成 CRLF；反向亦然。
    assert_eq!(
        super::normalize_paste(b"a\nb\r\nc\rd", b"\r\n"),
        b"a\r\nb\r\nc\r\nd"
    );
    assert_eq!(
        super::normalize_paste(b"a\r\nb\r\nc", b"\n"),
        b"a\nb\nc"
    );
    assert_eq!(super::normalize_paste(b"no newline", b"\r\n"), b"no newline");
}

#[test]
fn alt_up_down_moves_the_current_line() {
    // **D11**：整行交换；最后一行没有 EOL 时不能多出空行。
    let mut f = Fixture::new("move-line-up", b"aa\nbb\ncc\n");
    let mut ed = editor_at(false, 4);
    ed.move_line(&mut f.doc, true);
    assert_eq!(f.text(), "bb\naa\ncc\n");
    assert_eq!(ed.offset(), 1, "光标跟着行走");

    let mut f = Fixture::new("move-line-down", b"aa\nbb\ncc\n");
    let mut ed = editor_at(false, 4);
    ed.move_line(&mut f.doc, false);
    assert_eq!(f.text(), "aa\ncc\nbb\n");
    assert_eq!(ed.offset(), 7, "光标跟着行走");

    let mut f = Fixture::new("move-line-eof", b"aa\nbb");
    let mut ed = editor_at(false, 4);
    ed.move_line(&mut f.doc, true);
    assert_eq!(f.text(), "bb\naa", "文件尾仍然没有 EOL");
    assert_eq!(ed.offset(), 1);
}

#[test]
fn ctrl_backspace_and_delete_remove_one_word() {
    // **D07**：Ctrl+Backspace 删左边一个词，Ctrl+Delete 删右边一个词。
    let mut f = Fixture::new("word-delete", b"foo bar baz\n");
    let mut ed = editor_at(false, 11); // baz 末尾
    ed.delete_word_left(&mut f.doc);
    assert_eq!(f.text(), "foo bar \n", "删掉 baz，保留前面的空格");
    let mut f = Fixture::new("word-delete-right", b"foo bar baz\n");
    let mut ed = editor_at(false, 4); // bar 开头
    ed.delete_word_right(&mut f.doc);
    assert_eq!(f.text(), "foo  baz\n", "删掉 bar，两侧空格保留");
}

#[test]
fn cut_with_mixed_carets_does_not_delete_unselected_neighbours() {
    // **C01**：一个有选区、一个零宽；剪切只删选区，零宽光标不能吃掉左边字符。
    let mut f = Fixture::new("cut-mixed", b"abcdef\n");
    let mut ed = editor_at(false, 0);
    ed.set_carets(
        Caret {
            anchor: 1,
            head: 3,
            goal: None,
        },
        vec![Caret::at(4)],
    );
    let out = ed.delete_selection(&mut f.doc);
    assert!(
        matches!(out, EditOutcome::Replaced { deleted: 2, .. }),
        "{out:?}"
    );
    assert_eq!(f.text(), "adef\n", "只删 b、c；e 必须留下");
    let mut heads: Vec<u64> = ed.all_carets().iter().map(|c| c.head).collect();
    heads.sort_unstable();
    assert_eq!(heads, vec![1, 2]);
}

#[test]
fn multi_cursor_second_keystroke_keeps_order() {
    // 两光标各打 X 再各打 Y：第二个光标必须停在自己的 X 之后，否则第二键会把
    // Y 插到 X 前面，得到 "XYabc\nYXdef\n"（字序被写反）。
    let mut f = Fixture::new("multi-two-keys", b"abc\ndef\n");
    let mut ed = editor_at(false, 0);
    ed.set_carets(Caret::at(0), vec![Caret::at(4)]);

    ed.insert(&mut f.doc, b"X");
    ed.insert(&mut f.doc, b"Y");
    assert_eq!(f.text(), "XYabc\nXYdef\n", "两个光标处必须是同样的顺序");
    let mut heads: Vec<u64> = ed.all_carets().iter().map(|c| c.head).collect();
    heads.sort_unstable();
    assert_eq!(heads, vec![2, 8], "每个光标都在自己刚插入的 Y 之后");
}

#[test]
fn multi_cursor_backspace_shifts_higher_carets_by_lower_deletions() {
    let mut f = Fixture::new("multi-backspace", b"abcdef");
    let mut ed = editor_at(false, 2);
    ed.set_carets(Caret::at(2), vec![Caret::at(4)]);

    ed.backspace(&mut f.doc);
    assert_eq!(f.text(), "acef");
    let mut heads: Vec<u64> = ed.all_carets().iter().map(|c| c.head).collect();
    heads.sort_unstable();
    assert_eq!(heads, vec![1, 2], "低位删除让高位光标整体左移");

    ed.undo(&mut f.doc);
    assert_eq!(f.text(), "abcdef");
}

#[test]
fn overlapping_selections_merge_and_delete_only_once() {
    let mut f = Fixture::new("multi-merge", b"abcdef");
    let mut ed = editor_at(false, 0);
    ed.set_carets(
        Caret {
            anchor: 1,
            head: 4,
            goal: None,
        },
        vec![Caret {
            anchor: 3,
            head: 5,
            goal: None,
        }],
    );
    ed.normalize_cursors();
    assert_eq!(ed.cursor_count(), 1, "重叠选区先合并");

    ed.delete_forward(&mut f.doc);
    assert_eq!(f.text(), "af");
    assert_eq!(ed.caret.head, 1);
}

#[test]
fn select_all_occurrences_selects_every_literal_hit_and_skip_removes_one() {
    let mut f = Fixture::new("all-occ", b"foo foo foo\n");
    let mut ed = editor_at(false, 1);
    assert_eq!(ed.select_all_occurrences(&mut f.doc), 3);

    let starts: Vec<u64> = ed.all_carets().iter().map(|c| c.start()).collect();
    assert_eq!(starts, vec![0, 4, 8]);
    assert!(ed.all_carets().iter().all(|c| c.end() - c.start() == 3));
    assert_eq!(ed.caret.start(), 0, "主光标停在原光标所在的那一处");

    assert!(ed.skip_next_occurrence(&mut f.doc));
    assert_eq!(ed.cursor_count(), 2, "跳过一个匹配");
}

#[test]
fn ctrl_d_selects_the_word_then_adds_the_next_occurrence() {
    let mut f = Fixture::new("next-occ", b"foo foo foo\n");
    let mut ed = editor_at(false, 1);

    assert!(ed.add_next_occurrence(&mut f.doc));
    assert_eq!(ed.cursor_count(), 1, "第一次只选中光标下的词");
    assert_eq!(ed.caret.selection(), Some((0, 3)));

    assert!(ed.add_next_occurrence(&mut f.doc));
    assert_eq!(ed.cursor_count(), 2);
    assert_eq!(ed.caret.start(), 4);

    assert!(ed.add_next_occurrence(&mut f.doc));
    assert_eq!(ed.cursor_count(), 3);
    assert!(!ed.add_next_occurrence(&mut f.doc), "没有第四处了");
}

#[test]
fn skip_next_occurrence_with_one_caret_moves_to_the_next_hit() {
    let mut f = Fixture::new("skip-one", b"foo foo foo\n");
    // 光标停在**词首**：跳过必须越过当前这一整处，落到 4。
    let mut ed = editor_at(false, 0);
    assert!(ed.skip_next_occurrence(&mut f.doc));
    assert_eq!(ed.cursor_count(), 1);
    assert_eq!(ed.caret.selection(), Some((4, 7)), "跳过当前这一处，落在下一处");
}

#[test]
fn add_cursor_vertical_adds_same_column_and_stops_at_the_edge() {
    let mut f = Fixture::new("vertical", b"abc\ndef\nghi\n");
    let mut ed = editor_at(false, 1);

    assert!(ed.add_cursor_vertical(&mut f.doc, true, &crate::caret::Page::Contiguous));
    assert_eq!(ed.cursor_count(), 2);
    assert_eq!(ed.caret.head, 5, "下一行同一列");

    assert!(ed.add_cursor_vertical(&mut f.doc, true, &crate::caret::Page::Contiguous));
    assert_eq!(ed.cursor_count(), 3);
    assert_eq!(ed.caret.head, 9);

    assert!(!ed.add_cursor_vertical(&mut f.doc, true, &crate::caret::Page::Contiguous));
    assert_eq!(ed.cursor_count(), 3, "最后一行不能再往下加");
    assert!(!ed.add_cursor_vertical(&mut f.doc, false, &crate::caret::Page::Contiguous));
    assert_eq!(ed.cursor_count(), 3, "上一行已经有光标了");
}

#[test]
fn block_selection_puts_one_caret_per_line_and_typing_is_one_undo_unit() {
    let mut f = Fixture::new("block", b"aa\nbb\ncc\n");
    let mut ed = editor_at(false, 0);
    assert!(ed.set_block_selection(&mut f.doc, 0, 0, 2, 0));
    assert_eq!(ed.cursor_count(), 3);
    let ranges: Vec<(u64, u64)> = ed
        .all_carets()
        .iter()
        .map(|c| (c.anchor, c.head))
        .collect();
    assert_eq!(ranges, vec![(0, 0), (3, 3), (6, 6)]);

    ed.insert(&mut f.doc, b"X");
    assert_eq!(f.text(), "Xaa\nXbb\nXcc\n");
    ed.undo(&mut f.doc);
    assert_eq!(f.text(), "aa\nbb\ncc\n", "一次撤销恢复三处");
}

#[test]
fn block_selection_of_a_range_replaces_one_cell_per_line() {
    let mut f = Fixture::new("block-range", b"aa\nbb\ncc\n");
    let mut ed = editor_at(false, 0);
    assert!(ed.set_block_selection(&mut f.doc, 0, 0, 2, 1));
    let ranges: Vec<(u64, u64)> = ed
        .all_carets()
        .iter()
        .map(|c| (c.anchor, c.head))
        .collect();
    assert_eq!(ranges, vec![(0, 1), (3, 4), (6, 7)]);
    ed.insert(&mut f.doc, b"X");
    assert_eq!(f.text(), "Xa\nXb\nXc\n");
}

#[test]
fn selection_bytes_all_joins_multiple_selections_with_newline() {
    let mut f = Fixture::new("all-bytes", b"abc\ndef\n");
    let mut ed = editor_at(false, 0);
    ed.set_carets(
        Caret {
            anchor: 0,
            head: 1,
            goal: None,
        },
        vec![Caret {
            anchor: 4,
            head: 5,
            goal: None,
        }],
    );
    assert_eq!(ed.selection_bytes_all(&mut f.doc), Some(b"a\nd".to_vec()));

    // 主光标在后、额外光标在前：复制顺序仍按文档位置。
    ed.set_carets(
        Caret {
            anchor: 4,
            head: 5,
            goal: None,
        },
        vec![Caret {
            anchor: 0,
            head: 1,
            goal: None,
        }],
    );
    assert_eq!(
        ed.selection_bytes_all(&mut f.doc),
        Some(b"a\nd".to_vec()),
        "多选区复制按文档顺序，不按主光标顺序"
    );

    ed.set_carets(
        Caret {
            anchor: 0,
            head: 1,
            goal: None,
        },
        vec![],
    );
    assert_eq!(ed.selection_bytes_all(&mut f.doc), Some(b"a".to_vec()));
}

#[test]
fn multi_cursor_edit_on_a_readonly_document_is_rejected_and_unchanged() {
    let mut f = Fixture::readonly("multi-ro", b"abc\ndef\n");
    let mut ed = editor_at(true, 0);
    ed.set_carets(Caret::at(0), vec![Caret::at(4)]);
    assert!(matches!(
        ed.insert(&mut f.doc, b"X"),
        EditOutcome::Rejected { .. }
    ));
    assert_eq!(f.text(), "abc\ndef\n");
    assert!(matches!(
        ed.backspace(&mut f.doc),
        EditOutcome::Rejected { .. }
    ));
    assert_eq!(f.text(), "abc\ndef\n");
}

#[test]
fn normalize_keeps_the_primary_near_its_old_head_and_merges_overlaps() {
    let mut ed = editor_at(false, 4);
    ed.extras = vec![
        Caret {
            anchor: 1,
            head: 4,
            goal: None,
        },
        Caret {
            anchor: 3,
            head: 5,
            goal: None,
        },
        Caret::at(4),
    ];
    ed.normalize_cursors();
    assert_eq!(ed.cursor_count(), 1);
    assert_eq!(ed.caret.selection(), Some((1, 5)));
    assert!(ed.caret.start() <= 4 && 4 <= ed.caret.end());
    // 清掉额外光标只保留主光标。
    ed.set_carets(Caret::at(4), vec![Caret::at(1)]);
    assert!(ed.clear_extra_cursors());
    assert_eq!(ed.cursor_count(), 1);
    assert_eq!(ed.caret.head, 4);
}

#[test]
fn moving_moves_every_caret() {
    let mut f = Fixture::new("multi-move", b"abc\ndef\n");
    let mut ed = editor_at(false, 1);
    ed.set_carets(Caret::at(1), vec![Caret::at(5)]);
    ed.move_to_in(
        &mut f.doc,
        Motion::CharRight,
        Select::Move,
        &grid(10),
        &crate::caret::Page::Contiguous,
    );
    let mut heads: Vec<u64> = ed.all_carets().iter().map(|c| c.head).collect();
    heads.sort_unstable();
    assert_eq!(heads, vec![2, 6]);
}

#[test]
fn outdent_applies_from_the_end_even_when_the_primary_is_on_a_later_line() {
    let mut f = Fixture::new("multi-outdent-order", b"    a\n    b\n");
    let mut ed = editor_at(false, 11);
    // 主光标在后一行，额外光标在前一行 —— `edits` 的自然顺序是「后、前」。
    ed.set_carets(Caret::at(11), vec![Caret::at(5)]);
    ed.outdent(&mut f.doc, spaces());
    assert_eq!(f.text(), "a\nb\n", "从后往前删，前一行不会把后一行顶歪");
    let mut heads: Vec<u64> = ed.all_carets().iter().map(|c| c.head).collect();
    heads.sort_unstable();
    assert_eq!(heads, vec![1, 3]);
}

#[test]
fn outdent_applies_to_every_cursor_line_in_one_undo_unit() {
    let mut f = Fixture::new("multi-outdent", b"    a\n    b\n");
    let mut ed = editor_at(false, 5);
    ed.set_carets(Caret::at(5), vec![Caret::at(11)]);
    let out = ed.outdent(&mut f.doc, spaces());
    assert!(
        matches!(out, EditOutcome::Replaced { deleted: 8, .. }),
        "两行各剪 4 个空格：{out:?}"
    );
    assert_eq!(f.text(), "a\nb\n");
    let mut heads: Vec<u64> = ed.all_carets().iter().map(|c| c.head).collect();
    heads.sort_unstable();
    assert_eq!(heads, vec![1, 3], "每行行尾的偏移都跟着左移");

    ed.undo(&mut f.doc);
    assert_eq!(f.text(), "    a\n    b\n", "一次撤销恢复两行缩进");
}












// ══════════════════════════════════════════════════════════════════════════
// 切片 D2 / D3：行操作与自动缩进
// ══════════════════════════════════════════════════════════════════════════

/// **切片 D2**：每种行操作都只压**一个**撤销单元（一次 `Ctrl+Z` 回到原样）。
#[test]
fn every_line_op_is_exactly_one_undo_unit() {
    use crate::lineops::LineOp;
    for op in [
        LineOp::Duplicate,
        LineOp::Delete,
        LineOp::MoveUp,
        LineOp::MoveDown,
        LineOp::Sort,
        LineOp::Dedupe,
        LineOp::Trim,
        LineOp::Upper,
        LineOp::Lower,
        LineOp::ToggleComment,
    ] {
        let mut f = Fixture::new("lineop-undo", b"b  \na\nb\n");
        let mut ed = editor_at(false, 0);
        // 全选整个文档（块 = 三行）。
        ed.caret = Caret {
            anchor: 0,
            head: f.doc.len(),
            goal: None,
        };
        let outcome = ed.line_op(&mut f.doc, op, Some("//"));
        let before = f.text();
        let changed = matches!(outcome, EditOutcome::Replaced { .. });
        ed.undo(&mut f.doc);
        assert_eq!(
            f.text(),
            "b  \na\nb\n",
            "{} 必须一个撤销单元就回到原样（改动过={changed}，现在={:?}）",
            op.label(),
            before
        );
    }
}

/// **切片 D2**：多光标下「一次按键 = 一个撤销单元」对行操作同样成立。
#[test]
fn a_line_op_with_two_cursors_is_still_one_undo_unit() {
    let mut f = Fixture::new("lineop-multi", b"a\nb\nc\nd\n");
    let mut ed = editor_at(false, 0);
    ed.set_carets(Caret::at(2), vec![Caret::at(6)]);
    ed.line_op(&mut f.doc, crate::lineops::LineOp::Duplicate, None);
    // **已写明的边界**：多个光标覆盖的行**合并成一个块**（第 1..3 行），
    // 不是「每个光标各复制一次」—— 见 `lineops` 模块文档「多光标：合并成一个块」。
    assert_eq!(f.text(), "a\nb\nc\nd\nb\nc\nd\n", "块 = 第 1..3 行，整块复制到后面");
    ed.undo(&mut f.doc);
    assert_eq!(f.text(), "a\nb\nc\nd\n", "一次 Ctrl+Z 全部回到原样");
}

/// **切片 D2**：只读文档上行操作全部被拒绝，且文档一个字节都没变。
#[test]
fn every_line_op_is_refused_on_a_readonly_document() {
    use crate::lineops::LineOp;
    for op in [
        LineOp::Duplicate,
        LineOp::Delete,
        LineOp::MoveUp,
        LineOp::MoveDown,
        LineOp::Sort,
        LineOp::Dedupe,
        LineOp::Trim,
        LineOp::Upper,
        LineOp::Lower,
        LineOp::ToggleComment,
    ] {
        let mut f = Fixture::readonly("lineop-ro", b"b\na\n");
        let mut ed = editor_at(true, 0);
        match ed.line_op(&mut f.doc, op, Some("//")) {
            EditOutcome::Rejected { reason } => {
                assert!(reason.contains("只读"), "{} 的原因要说明只读：{reason}", op.label())
            }
            other => panic!("{} 在只读文档上必须被拒绝：{other:?}", op.label()),
        }
        assert_eq!(f.text(), "b\na\n", "{} 不能改字节", op.label());
    }
}

/// **切片 D2**：没有行注释前缀的语言——拒绝并给原因（而不是插一段假注释）。
#[test]
fn toggle_comment_without_a_prefix_is_refused() {
    let mut f = Fixture::new("lineop-noprefix", b"<p>x</p>\n");
    let mut ed = editor_at(false, 0);
    match ed.line_op(&mut f.doc, crate::lineops::LineOp::ToggleComment, None) {
        EditOutcome::Rejected { reason } => assert!(reason.contains("注释"), "{reason}"),
        other => panic!("必须拒绝：{other:?}"),
    }
    assert_eq!(f.text(), "<p>x</p>\n");
}

/// **切片 D2**：跨行选区 —— 选中的每一行都算进块里（不含 `head` 落在行首的那一行）。
#[test]
fn a_selection_spanning_lines_selects_exactly_the_covered_lines() {
    let mut f = Fixture::new("lineop-span", b"aa\nbb\ncc\ndd\n");
    let mut ed = editor_at(false, 0);
    // 从第 1 行行首选到第 3 行行首 → 覆盖第 1、2 行，不含第 3 行。
    ed.caret = Caret {
        anchor: 0,
        head: 6,
        goal: None,
    };
    ed.line_op(&mut f.doc, crate::lineops::LineOp::Upper, None);
    assert_eq!(f.text(), "AA\nBB\ncc\ndd\n", "只改被覆盖的两行");
    ed.undo(&mut f.doc);
    assert_eq!(f.text(), "aa\nbb\ncc\ndd\n");
}

/// **切片 D2**：最后一行没有换行 —— 复制 / 删除 / 移动都不会在文件尾多出空行。
#[test]
fn line_ops_keep_the_missing_final_newline() {
    let mut f = Fixture::new("lineop-eof", b"aa\nbb");
    let mut ed = editor_at(false, 3);
    ed.line_op(&mut f.doc, crate::lineops::LineOp::Duplicate, None);
    assert_eq!(f.text(), "aa\nbb\nbb", "复制末行：文件尾仍然没有换行");

    let mut f = Fixture::new("lineop-eof-del", b"aa\nbb");
    let mut ed = editor_at(false, 3);
    ed.line_op(&mut f.doc, crate::lineops::LineOp::Delete, None);
    assert_eq!(f.text(), "aa", "删末行要连上一行的 EOL 一起删");

    let mut f = Fixture::new("lineop-eof-move", b"aa\nbb");
    let mut ed = editor_at(false, 3);
    ed.line_op(&mut f.doc, crate::lineops::LineOp::MoveUp, None);
    assert_eq!(f.text(), "bb\naa", "上移之后文件尾仍然没有换行");
}

/// **切片 D2**：混合 EOL 的文档里，每行原样保留自己的行尾。
#[test]
fn mixed_eol_lines_keep_their_own_breaks() {
    let mut f = Fixture::new("lineop-eol", b"bb\r\naa\ncc\r\n");
    let mut ed = editor_at(false, 0);
    ed.caret = Caret {
        anchor: 0,
        head: f.doc.len(),
        goal: None,
    };
    ed.line_op(&mut f.doc, crate::lineops::LineOp::Sort, None);
    assert_eq!(f.text(), "aa\nbb\r\ncc\r\n", "排序只换顺序，不改行尾");
}

/// **切片 D2**：行操作之后选区收拢成光标（FEATURES 写明的边界）。
#[test]
fn a_line_op_collapses_the_selection_to_one_caret() {
    let mut f = Fixture::new("lineop-collapse", b"aa\nbb\n");
    let mut ed = editor_at(false, 0);
    ed.caret = Caret {
        anchor: 0,
        head: 6,
        goal: None,
    };
    ed.line_op(&mut f.doc, crate::lineops::LineOp::Duplicate, None);
    assert!(!ed.has_selection(), "行操作之后没有选区");
    assert_eq!(ed.cursor_count(), 1);
}

/// **切片 D3**：`Enter` 复制上一行缩进，并且是**一个**撤销单元。
#[test]
fn enter_auto_indents_and_is_one_undo_unit() {
    let mut f = Fixture::new("autoindent", b"    foo\n");
    let mut ed = editor_at(false, 7); // 行尾
    ed.newline(&mut f.doc, crate::indent::IndentStyle { tabs: false, width: 4 });
    assert_eq!(f.text(), "    foo\n    \n", "新行复制了 4 个空格（原来的文件尾换行还在）");
    assert_eq!(ed.offset(), 12, "光标停在缩进之后");
    ed.undo(&mut f.doc);
    assert_eq!(f.text(), "    foo\n", "一次 Ctrl+Z 回到原样");
}

/// 光标停在文件尾的虚拟空行上时，每次 `Enter` 都必须真的再添一行。
///
/// 回归：`"  foo\n"` 的光标在文件尾（偏移 6）时，`line_of` 报的是第 1 行，
/// 但 `offset_of_line(1)` 按读文件口径返回 `None`；`Editor::newline` 因此把它
/// 当成「查不出行首」直接跳过，文件以换行结尾之后连续回车全都没有反应。
#[test]
fn repeated_enter_at_eof_after_a_trailing_newline_keeps_adding_lines() {
    let style = crate::indent::IndentStyle { tabs: false, width: 4 };
    let mut f = Fixture::new("enter-at-eof-trailing-newline", b"  foo\n");
    let mut ed = editor_at(false, f.doc.len());
    for n in 1..=3u64 {
        let out = ed.newline(&mut f.doc, style);
        assert!(
            matches!(
                out,
                EditOutcome::Replaced {
                    inserted: 1,
                    deleted: 0,
                    ..
                }
            ),
            "第 {n} 次在文件尾按 Enter 必须插入一个换行：{out:?}"
        );
        assert_eq!(
            f.text(),
            format!("  foo\n{}", "\n".repeat(n as usize)),
            "第 {n} 次回车后必须多出一行"
        );
        assert_eq!(ed.offset(), f.doc.len(), "光标必须跟到新的文件尾");
    }
    ed.undo(&mut f.doc);
    assert_eq!(f.text(), "  foo\n\n\n", "一次 Ctrl+Z 只撤掉最后一次回车");

    // CRLF 文档在同一个位置必须继续使用它自己的换行宽度。
    let mut g = Fixture::new("enter-at-eof-crlf", b"a\r\n");
    let mut ed = Editor::new(g.doc.len(), b"\r\n", false);
    for _ in 0..2 {
        let out = ed.newline(&mut g.doc, style);
        assert!(
            matches!(
                out,
                EditOutcome::Replaced {
                    inserted: 2,
                    deleted: 0,
                    ..
                }
            ),
            "CRLF 文档在文件尾回车必须插入 CRLF：{out:?}"
        );
    }
    assert_eq!(g.text(), "a\r\n\r\n\r\n");
    assert_eq!(ed.offset(), g.doc.len());
}

/// **切片 D3**：开括号后多一级；括号对之间闭括号落回基缩进。
#[test]
fn enter_after_an_open_bracket_indents_and_splits_the_pair() {
    let mut f = Fixture::new("autoindent-pair", b"    if x {}\n");
    let mut ed = editor_at(false, 10); // `{` 之后、`}` 之前
    ed.newline(&mut f.doc, crate::indent::IndentStyle { tabs: false, width: 4 });
    assert_eq!(f.text(), "    if x {\n        \n    }\n");
    assert_eq!(ed.offset(), 19, "光标停在中间那一行的末尾");
}

/// **P1（`auto_indent` 接线）**：开关关掉之后，`Enter` 只换行、不带缩进。
///
/// 走的是真实入口 `Editor::newline`（`plan_with` 是它唯一的分支点），所以这条同时
/// 守住「开关关掉 = `Insert` 一条 EOL」与「开着时行为不变」两件事。
#[test]
fn enter_with_auto_indent_off_inserts_a_bare_newline() {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            crate::autoindent::set_enabled(self.0);
        }
    }
    let _restore = Restore(crate::autoindent::enabled());
    let style = crate::indent::IndentStyle {
        tabs: false,
        width: 4,
    };

    // 关掉：`    foo` 行尾按 Enter → 新行**没有**那 4 个空格。
    crate::autoindent::set_enabled(false);
    let mut f = Fixture::new("autoindent-off", b"    foo\n");
    let mut ed = editor_at(false, 7);
    ed.newline(&mut f.doc, style);
    assert_eq!(f.text(), "    foo\n\n", "关掉后不复制行首空白");
    assert_eq!(ed.offset(), 8, "光标落在新行行首");

    // 开着的对照：同一份输入复制 4 个空格。
    crate::autoindent::set_enabled(true);
    let mut g = Fixture::new("autoindent-on", b"    foo\n");
    let mut ed = editor_at(false, 7);
    ed.newline(&mut g.doc, style);
    assert_eq!(g.text(), "    foo\n    \n", "开着时行为不变");
}

/// **切片 D3**：多光标下每个光标按**自己那一行**的缩进，仍然一个撤销单元。
#[test]
fn enter_indents_each_cursor_from_its_own_line_in_one_undo_unit() {
    let mut f = Fixture::new("autoindent-multi", b"  a\n    b\n");
    let mut ed = editor_at(false, 0);
    ed.set_carets(Caret::at(3), vec![Caret::at(9)]);
    ed.newline(&mut f.doc, crate::indent::IndentStyle { tabs: false, width: 4 });
    assert_eq!(f.text(), "  a\n  \n    b\n    \n", "两个光标各按自己的行缩进");
    assert_eq!(ed.cursor_count(), 2, "多光标不因为换行而合并");
    ed.undo(&mut f.doc);
    assert_eq!(f.text(), "  a\n    b\n", "一次 Ctrl+Z 全部回到原样");
}

/// **切片 D3**：只读文档上 `Enter` 被拒绝 —— 与其它编辑动作同一条口径。
#[test]
fn enter_is_refused_on_a_readonly_document() {
    let mut f = Fixture::readonly("autoindent-ro", b"a\n");
    let mut ed = editor_at(true, 1);
    match ed.newline(&mut f.doc, crate::indent::IndentStyle { tabs: false, width: 4 }) {
        EditOutcome::Rejected { reason } => assert!(reason.contains("只读"), "{reason}"),
        other => panic!("必须拒绝：{other:?}"),
    }
    assert_eq!(f.text(), "a\n");
}

/// **切片 D3**：粘贴 / IME 上屏走的是 `insert`，**不**经过自动缩进 ——
/// 所以「粘贴一个换行」只得到一个换行，不会莫名其妙多出缩进。
#[test]
fn paste_and_ime_never_gain_automatic_indentation() {
    let mut f = Fixture::new("autoindent-paste", b"    foo");
    let mut ed = editor_at(false, 7);
    // 粘贴路径 = `normalize_paste` + `insert`（`apply_edit` 的 `EditKey::Paste`）。
    let pasted = super::normalize_paste(b"a\nb", ed.eol);
    ed.insert(&mut f.doc, &pasted);
    assert_eq!(f.text(), "    fooa\nb", "粘贴的行尾不被缩进改写");
}
/// **切片 D3（审查回归修正）**：`Enter` 必须**替换选区**（与 HEAD 的多光标语义一致）。
#[test]
fn enter_replaces_the_selection() {
    // 单光标：选中 `abc` 再按 Enter → 换行**覆盖**它，而不是在后面补一个换行。
    let mut f = Fixture::new("enter-replace", b"abc\n");
    let mut ed = editor_at(false, 0);
    ed.caret = Caret {
        anchor: 0,
        head: 3,
        goal: None,
    };
    ed.newline(&mut f.doc, crate::indent::IndentStyle { tabs: false, width: 4 });
    assert_eq!(f.text(), "\n\n", "选区被换行替换（原文件尾的换行还在）");
    assert_eq!(ed.offset(), 1, "光标在新行行首");
    ed.undo(&mut f.doc);
    assert_eq!(f.text(), "abc\n", "一次 Ctrl+Z 回到原样");

    // 多光标：两处各有选区，一起替换，仍然一个撤销单元。
    let mut f = Fixture::new("enter-replace-multi", b"aaa\nbbb\n");
    let mut ed = editor_at(false, 0);
    ed.set_carets(
        Caret {
            anchor: 0,
            head: 3,
            goal: None,
        },
        vec![Caret {
            anchor: 4,
            head: 7,
            goal: None,
        }],
    );
    ed.newline(&mut f.doc, crate::indent::IndentStyle { tabs: false, width: 4 });
    assert_eq!(f.text(), "\n\n\n\n", "两处选区各换成一个换行（两行之间与文件尾的原换行还在）");
    assert_eq!(ed.cursor_count(), 2, "多光标保持");
    ed.undo(&mut f.doc);
    assert_eq!(f.text(), "aaa\nbbb\n", "一次 Ctrl+Z 两处一起回来");
}

/// **切片 D3（审查回归修正）**：选区跨行时按**起点那一行**的缩进算。
#[test]
fn enter_over_a_multi_line_selection_uses_the_first_line_indent() {
    let mut f = Fixture::new("enter-replace-lines", b"    a\nb\n");
    let mut ed = editor_at(false, 0);
    ed.caret = Caret {
        anchor: 0,
        head: f.doc.len(),
        goal: None,
    };
    ed.newline(&mut f.doc, crate::indent::IndentStyle { tabs: false, width: 4 });
    assert_eq!(f.text(), "\n    ", "整段被替换成 `EOL + 第一行的缩进`");
}
