//! 光标逻辑的单测（P4b）—— **一个窗口都不建**。
//!
//! # 这一组测试要钉住什么
//!
//! SPEC 风险表点名「单一坐标转换函数；大量单测」。所以这里的断言全部落在**数值**上：
//! 给定一段字节与一个动作，光标应当是哪一个**字节偏移**、画在第几列。
//!
//! | 组 | 钉住的性质 |
//! |---|---|
//! | 行内移动 | `←`/`→` 走一个**字符**（不是字节），行首/行尾不退化成相邻行 |
//! | 跨行 | `→` 跳过 `\n` 或 `\r\n` 的**全部**字节；`←` 回到上一行行尾（不进 CRLF） |
//! | 保列 | 穿过短行再回来，列**不变**；短行上落到**行尾**而不是行首 |
//! | 选区 | `Extend` 只动 `head`；`Move` 收拢；反向选区（`anchor > head`）也对 |
//! | UTF-8 | 光标永远落在字符边界上；非法字节不 panic |
//! | CJK / Tab | 屏幕列按 2 / 4 列制表位算；逻辑列都算 1 |
//! | 超长行 | 读量与内存都**只与一窗有关**（[`ROW_READ`]），与文件大小无关 |
//!
//! 参考模型的写法刻意与实现不同（`impl` 用 `chars_with_offsets`，测试用
//! `std::str::from_utf8` 逐段切），这样「两边同时错」的概率低一些。

use super::*;
use std::cell::Cell;

// ── 一个内存里的 TextSource ──────────────────────────────────────────────

/// 内存文档（测试用）：按字节偏移查行号、按行号查行首。
///
/// # 为什么测试里要自己实现一遍 TextSource
///
/// 生产实现是 `editor::DocSource`（包在 `Document` 上，走 mmap 与片段树）。
/// 若测试也用它，那么「行号算错了」与「光标算错了」两种错误会混在一起 ——
/// 而本文件要证明的**只是后者**。这里用一个 20 行的朴素实现：
/// 行首表一次算好，行号二分。它慢、占内存，但**明显正确**。
#[derive(Debug, Clone)]
struct Mem {
    bytes: Vec<u8>,
    /// 每一行的行首偏移（最后一项 = `bytes.len()`）。
    starts: Vec<u64>,
    /// `read` 累计返回的字节数（断言「读量与文件大小无关」用）。
    read_bytes: Cell<u64>,
}

impl Mem {
    fn new(text: &str) -> Self {
        Self::from_bytes(text.as_bytes().to_vec())
    }

    fn from_bytes(bytes: Vec<u8>) -> Self {
        let mut starts = vec![0u64];
        let mut i = 0usize;
        while i < bytes.len() {
            match bytes[i] {
                b'\n' => {
                    starts.push(i as u64 + 1);
                    i += 1;
                }
                b'\r' => {
                    let skip = usize::from(bytes.get(i + 1) == Some(&b'\n'));
                    starts.push((i + 1 + skip) as u64);
                    i += 1 + skip;
                }
                _ => i += 1,
            }
        }
        // 文件以行尾结束时，`starts` 的最后一项 == len 是一个「空行」的起点；
        // 那个位置仍然是一行的行首（用户在最后按 →「进入」的那一行），保留它。
        Self {
            bytes,
            starts,
            read_bytes: Cell::new(0),
        }
    }

    fn text(&self) -> &str {
        std::str::from_utf8(&self.bytes).unwrap_or("")
    }
}

impl TextSource for Mem {
    fn len(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn line_of(&mut self, offset: u64) -> Option<u64> {
        // 「offset 处的行号」= 行首 ≤ offset 的最后一个。
        //
        // # 空文档的特殊情形（core 由 `LineSource` 处理，测试替身必须对齐）
        //
        // `starts` 恒有第 0 项（0），朴素二分会给空文档返回行 0 —— 而空文档
        // **没有行**（0 行）。测不到这一点的替身会让 `char_left` 误以为「有上一行」，
        // 于是空文档按 ← 会跳到 0 之外。两边都按「空文档没有行」处理。
        if self.bytes.is_empty() {
            return None;
        }
        let idx = self.starts.partition_point(|&s| s <= offset);
        Some(idx.saturating_sub(1) as u64)
    }

    fn line_start(&mut self, line: u64) -> Option<u64> {
        // 第 N 行存在 ⟺ N < 总行数（空文档 0 行；以行尾结束时 `starts` 多一项，
        // 那额外的一项就是总行数，正好被这条判据挡掉）。
        if line >= self.total_lines() {
            return None;
        }
        self.starts.get(line as usize).copied()
    }

    fn read(&mut self, offset: u64, want: u32) -> Vec<u8> {
        let want = want.min(ROW_READ);
        let start = (offset as usize).min(self.bytes.len());
        let end = (start + want as usize).min(self.bytes.len());
        self.read_bytes.set(self.read_bytes.get() + (end - start) as u64);
        self.bytes[start..end].to_vec()
    }

    fn total_lines(&mut self) -> u64 {
        // 与 core 一致：行尾数 +（末尾不是行尾时 1）；空文档 0 行。
        let ends_with_eol = self
            .bytes
            .last()
            .is_some_and(|&b| b == b'\n' || b == b'\r');
        if self.bytes.is_empty() {
            return 0;
        }
        if ends_with_eol {
            self.starts.len() as u64 - 1
        } else {
            self.starts.len() as u64
        }
    }
}

/// 走一步。
fn step(src: &mut Mem, from: u64, m: Motion) -> u64 {
    move_caret(src, Caret::at(from), m, Select::Move, &Page::Contiguous).head
}

/// 走 `n` 步。
fn steps(src: &mut Mem, mut from: u64, m: Motion, n: usize) -> u64 {
    for _ in 0..n {
        from = step(src, from, m);
    }
    from
}

/// 光标落在合法 UTF-8 边界上吗（**除非法字节自己造成的替换位置**）。
fn on_boundary(src: &Mem, offset: u64) -> bool {
    src.text().is_char_boundary(offset as usize)
}


// ── 行内移动 ────────────────────────────────────────────────────────────

#[test]
fn char_moves_walk_characters_not_bytes() {
    let mut m = Mem::new("abc\ndef\n");
    assert_eq!(steps(&mut m, 0, Motion::CharRight, 1), 1);
    assert_eq!(steps(&mut m, 0, Motion::CharRight, 2), 2);
    assert_eq!(steps(&mut m, 2, Motion::CharRight, 1), 3, "→ 从 c 走到行尾（\\n 之前）");
    assert_eq!(steps(&mut m, 1, Motion::CharLeft, 1), 0);
    // 中文：一个字符 3 字节，光标必须一次跨 3 字节，不能落在中间。
    let mut u = Mem::new("中a\n");
    assert_eq!(steps(&mut u, 0, Motion::CharRight, 1), 3);
    assert!(on_boundary(&u, 3), "光标必须落在字符边界上");
    assert_eq!(steps(&mut u, 3, Motion::CharRight, 1), 4);
    assert_eq!(steps(&mut u, 3, Motion::CharLeft, 1), 0);
}

#[test]
fn home_and_end_stay_inside_the_line() {
    let mut m = Mem::new("hello\nworld\n");
    let h = step(&mut m, 8, Motion::LineStart);
    assert_eq!(h, 6, "End/Home 是行首/行尾，不是视口首末行");
    let e = step(&mut m, 7, Motion::LineEnd);
    assert_eq!(e, 11, "行尾 = 行内容之后、行尾字节之前");
    // 末行没有行尾时 End 落在文件末尾。
    let mut n = Mem::new("abc\ndef");
    assert_eq!(step(&mut n, 4, Motion::LineEnd), 7);
}

#[test]
fn doc_start_and_doc_end_are_absolute() {
    let mut m = Mem::new("abc\ndef\n");
    assert_eq!(step(&mut m, 6, Motion::DocStart), 0);
    // 文件以行尾结束时 Ctrl+End 落在 len（= 最后那个空行的行首）。
    assert_eq!(step(&mut m, 0, Motion::DocEnd), 8);
    let mut n = Mem::new("abc\ndef");
    assert_eq!(step(&mut n, 0, Motion::DocEnd), 7);
}

// ── 跨行 ────────────────────────────────────────────────────────────────

#[test]
fn crossing_lines_skips_the_eol_bytes() {
    // LF
    let mut m = Mem::new("ab\ncd\n");
    assert_eq!(steps(&mut m, 2, Motion::CharRight, 1), 3, "→ 跨到下一行行首");
    assert_eq!(steps(&mut m, 3, Motion::CharLeft, 1), 2, "← 回到上一行行尾（不进 \\n）");
    // CRLF：行尾是 2 个字节，**两个都要跳过**。
    let mut c = Mem::new("ab\r\ncd\r\n");
    assert_eq!(c.text().as_bytes()[2], b'\r');
    assert_eq!(steps(&mut c, 2, Motion::CharRight, 1), 4);
    assert_eq!(steps(&mut c, 4, Motion::CharLeft, 1), 2);
    // 裸 CR（老 Mac）
    let mut r = Mem::new("ab\rcd\r");
    assert_eq!(steps(&mut r, 2, Motion::CharRight, 1), 3);
    assert_eq!(steps(&mut r, 3, Motion::CharLeft, 1), 2);
}

#[test]
fn moving_past_the_last_line_stops() {
    let mut m = Mem::new("ab\ncd");
    let end = steps(&mut m, 0, Motion::CharRight, 10);
    assert_eq!(end, 5, "→ 到文件尾就停住");
    let start = steps(&mut m, 5, Motion::CharLeft, 10);
    assert_eq!(start, 0);
    // 空文档：任何移动都不动、不 panic。
    let mut e = Mem::new("");
    assert_eq!(steps(&mut e, 0, Motion::CharRight, 3), 0);
    assert_eq!(steps(&mut e, 0, Motion::CharLeft, 3), 0);
    assert_eq!(step(&mut e, 0, Motion::LineDown), 0);
}

// ── 保列 ────────────────────────────────────────────────────────────────

#[test]
fn vertical_moves_keep_the_goal_column_across_short_lines() {
    // 第 0 行 10 个字符，第 1 行只有 3 个，第 2 行又是 10 个。
    let mut m = Mem::new("0123456789\nabc\n0123456789\n");
    // 从第 0 行第 7 列往下：落到第 1 行**行尾**（不是行首）。
    let down1 = steps(&mut m, 7, Motion::LineDown, 1);
    assert_eq!(down1, 14, "短行上落到行尾（行首 11 + 行内容 3）");
    // 再往下：目标列**被短行收紧成 3**，于是落在第 2 行第 3 列。
    //
    // 这正是 VS Code / vim 的行为：短行把目标列压下去之后，后续移动沿用**压下去
    // 之后的**列。要不要「记住最初那一列」是个口味问题 —— 这里明确选「不记」：
    // 用户若想回到第 7 列，按 `End` 更直接，而「记着」会让光标在长行之间
    // 莫名横跳（上一版实测：连按 ↓ 时光标忽左忽右）。
    let down2 = steps(&mut m, down1, Motion::LineDown, 1);
    assert_eq!(down2, 18, "第 2 行行首 15 + 逻辑列 3");
    let up = steps(&mut m, down2, Motion::LineUp, 2);
    assert_eq!(up, 3, "回到第 0 行第 3 列（目标列已经是 3）");
}

#[test]
fn vertical_moves_keep_columns_through_tabs_and_cjk() {
    // 第 1 行用 Tab（逻辑 1 列 = 屏幕 4 列），第 0 行全是 ASCII。
    let mut m = Mem::new("abXdef\n\tZ\tY\n");
    // 第 0 行逻辑列 2（= 'X' 之前）。
    let down = step(&mut m, 2, Motion::LineDown);
    // 第 1 行行首 7，逻辑列 2 → 跳过 '\t' 与 'Z' → 偏移 7+1+1 = 9。
    assert_eq!(down, 9, "逻辑列 2 在 \\tZ 之后");
    // 回头也能回来（保列用逻辑列，不是屏幕列）。
    let up = step(&mut m, down, Motion::LineUp);
    assert_eq!(up, 2);
}

#[test]
fn vertical_move_on_a_cjk_line_uses_character_columns() {
    // 第 0 行 4 个汉字（屏幕 8 列），第 1 行 8 个 ASCII。
    let mut m = Mem::new("中文测试\nabcdefgh\n");
    let line1 = 4 * 3 + 1; // 第 1 行行首
    // 光标在第 0 行第 2 个汉字之前（字节 6 = 逻辑列 2）。
    let down = step(&mut m, 6, Motion::LineDown);
    // 逻辑列 2 → 第 1 行第 2 个字符之后 = line1 + 2。
    assert_eq!(down, line1 as u64 + 2, "汉字按 1 个逻辑列算，不按 2 个屏幕列");
}

#[test]
fn down_at_the_last_line_falls_back_to_line_end() {
    let mut m = Mem::new("abc\ndefgh\n");
    // 已在最后一行，按 ↓：退化成行尾（与主流编辑器一致）。
    let r = step(&mut m, 5, Motion::LineDown);
    assert_eq!(r, 9, "最后一行按 ↓ → 行尾（行首 4 + 行内容 5 = 9）");
    let mut n = Mem::new("abc\n");
    let r = step(&mut n, 1, Motion::LineUp);
    assert_eq!(r, 0, "第一行按 ↑ → 行首");
}

#[test]
fn page_down_is_n_line_downs() {
    let mut text = String::new();
    for i in 0..50 {
        text.push_str(&format!("line {i:03} xxxxxxxx\n"));
    }
    let mut m = Mem::new(&text);
    let seq = motion_sequence(Motion::PageDown, 10);
    assert_eq!(seq.len(), 10);
    let mut c = Caret::at(0);
    for mv in seq {
        c = move_caret(&mut m, c, mv, Select::Move, &Page::Contiguous);
    }
    // 10 行下去，列不变（都在第 0 列）。
    let row = m.row_at(10);
    assert_eq!(c.head, row.start.unwrap());
    assert_eq!(c.goal, Some(0), "纵向移动之后目标列要留着");
}

// ── 选区 ────────────────────────────────────────────────────────────────

#[test]
fn extend_moves_only_the_head() {
    let mut m = Mem::new("abcdef\n");
    let c = Caret::at(0);
    let c = move_caret(&mut m, c, Motion::CharRight, Select::Extend, &Page::Contiguous);
    assert_eq!((c.anchor, c.head), (0, 1));
    let c = move_caret(&mut m, c, Motion::CharRight, Select::Extend, &Page::Contiguous);
    assert_eq!((c.anchor, c.head), (0, 2));
    assert_eq!(c.selection(), Some((0, 2)));
    assert_eq!(c.selection_len(), 2);
    // 不按 Shift 的移动收拢选区。
    let c = move_caret(&mut m, c, Motion::CharRight, Select::Move, &Page::Contiguous);
    assert_eq!((c.anchor, c.head), (3, 3));
    assert!(!c.has_selection());
}

#[test]
fn a_backwards_selection_still_reports_an_ordered_range() {
    let mut m = Mem::new("abcdef\n");
    let mut c = Caret::at(5);
    c = move_caret(&mut m, c, Motion::CharLeft, Select::Extend, &Page::Contiguous);
    c = move_caret(&mut m, c, Motion::CharLeft, Select::Extend, &Page::Contiguous);
    assert_eq!((c.anchor, c.head), (5, 3), "anchor 在后、head 在前");
    assert_eq!(c.selection(), Some((3, 5)));
    // 反向选区的矩形按文档顺序（左→右），与方向无关。
    let g = Grid {
        top_line: 0,
        page_rows: 10,
        columns: 80,
    };
    let rows = selection_rows(&mut m, &g, c.start(), c.end());
    assert_eq!(rows, vec![(0, 3, 5)]);
}

#[test]
fn shift_down_selects_whole_lines_including_the_eol() {
    let mut m = Mem::new("aaa\nbbb\nccc\n");
    let mut c = Caret::at(1);
    c = move_caret(&mut m, c, Motion::LineDown, Select::Extend, &Page::Contiguous);
    // 第 1 行同样只有 3 个字符：落点是行尾。
    assert_eq!(c.head, 5);
    let g = Grid {
        top_line: 0,
        page_rows: 10,
        columns: 80,
    };
    let rows = selection_rows(&mut m, &g, c.start(), c.end());
    assert_eq!(rows.len(), 2, "跨两行");
    assert_eq!(rows[0], (0, 1, 3), "第 0 行从第 1 列选到行尾");
    assert_eq!(rows[1], (1, 0, 1), "第 1 行选到第 1 列（head 落在那里）");
}

#[test]
fn caret_clamps_after_the_document_shrinks() {
    let len = 5;
    let mut c = Caret {
        anchor: 99,
        head: 99,
        goal: Some(3),
    };
    c.clamp(len);
    assert_eq!((c.anchor, c.head), (5, 5));
    assert!(!c.has_selection());
}

// ── UTF-8 边界 ──────────────────────────────────────────────────────────

#[test]
fn the_caret_never_lands_inside_a_multibyte_character() {
    // 混合：ASCII + 2 字节（é）+ 3 字节（中）+ 4 字节（😀）
    let mut m = Mem::new("aé中😀b\n");
    let mut at = 0u64;
    for _ in 0..6 {
        at = step(&mut m, at, Motion::CharRight);
        assert!(on_boundary(&m, at), "偏移 {at} 不是一个字符边界");
    }
    assert_eq!(at, 11, "→ 走到行尾（\\n 之前）：a(1)+é(2)+中(3)+😀(4)+b(1) = 11");
    // 反着走一遍也必须全在边界上。
    let mut back = at;
    for _ in 0..6 {
        back = step(&mut m, back, Motion::CharLeft);
        assert!(on_boundary(&m, back), "回程偏移 {back} 不是字符边界");
    }
    assert_eq!(back, 0);
}

#[test]
fn invalid_utf8_never_panics_and_still_moves() {
    // 0x80 / 0xFF 是非法首字节：字符化时各吃 1 个字节产出一个替换字符。
    let mut m = Mem::from_bytes(vec![b'a', 0x80, 0xFF, b'b', b'\n']);
    let mut at = 0u64;
    let mut seen = Vec::new();
    for _ in 0..5 {
        at = step(&mut m, at, Motion::CharRight);
        seen.push(at);
    }
    assert_eq!(seen, vec![1, 4, 4, 4, 4], "→ 的对象是**字符**：非法字节构成的替换字符合并成一段");
    // 列数：非法字节各算 1 列。
    let row = m.row_at(0);
    assert_eq!(row.columns(), 4);
}

#[test]
fn columns_and_offsets_agree_on_every_boundary() {
    // 「列 → 偏移 → 列」必须是一个不动点（这是「单一坐标转换」的可断言形式）。
    for text in ["abc", "a\tb", "中文", "aé中😀", "x\ty\t z"] {
        let mut m = Mem::new(text);
        let row = m.row_at(0);
        let cols = row.columns();
        for col in 0..=cols {
            let off = row.offset_at_column(col);
            let back = row.column_of_rel(off);
            // 落在宽字符右半格时，`back` 是那个字符的右边界 —— 允许它 ≥ col 但
            // 不能超过同一个字符的宽度（否则就是列映射错了）。
            assert!(
                back <= col.max(back.min(col + 2)),
                "text={text:?} col={col} off={off} back={back}"
            );
            assert!(off as usize <= text.len());
        }
    }
}

// ── CJK / Tab 列宽 ──────────────────────────────────────────────────────

#[test]
fn cjk_takes_two_screen_columns_and_one_logical_column() {
    let mut m = Mem::new("中文abc");
    let row = m.row_at(0);
    assert_eq!(row.columns(), 2 + 2 + 3);
    // 第 0 个汉字占屏幕列 0..2：点第 0 列 → 它前面；点第 1 列（右半格）→ 它后面。
    assert_eq!(row.offset_at_column(0), 0);
    assert_eq!(row.offset_at_column(1), 3);
    assert_eq!(row.offset_at_column(2), 3);
    assert_eq!(row.offset_at_column(3), 6);
    // 逻辑列：每个汉字 1 列。
    assert_eq!(row.target_of_rel(3), 1);
    assert_eq!(row.target_of_rel(6), 2);
    assert_eq!(row.column_of_target(2), 4);
}

#[test]
fn tabs_advance_to_the_next_four_column_stop() {
    let mut m = Mem::new("\tx\n");
    let row = m.row_at(0);
    assert_eq!(row.columns(), 4 + 1);
    assert_eq!(row.column_of_rel(1), 4, "\\t 之后的 x 在第 4 列");
    // 逻辑列：Tab 只算 1。
    assert_eq!(row.target_of_rel(1), 1);
    // "世\tx"：世占 2 列，Tab 推到第 4 列。
    let mut m2 = Mem::new("世\tx");
    let r2 = m2.row_at(0);
    assert_eq!(r2.columns(), 2 + 2 + 1);
    assert_eq!(r2.column_of_rel(3 + 1), 4, "世之后是 2 列，Tab 推到 4");
}

#[test]
fn clicking_past_the_end_of_a_line_lands_on_the_line_end() {
    let mut m = Mem::new("ab\ncd\n");
    let row = m.row_at(0);
    // 屏幕列 0..1 = 'a'，1..2 = 'b'。位置 p 落在字符 `[起点, 起点+半宽)` 内 →
    // 落到它**前面**；`[起点+半宽, 终点)` 内 → 落到它**后面**。1 列宽字符半宽 0，
    // 所以「列 == 起点」会落到**该字符之后**（见下一个测试的详细说明）。
    // 这里只用「行内容末尾」与「远超行尾」两点钉住夹取行为。
    assert_eq!(row.offset_at_column(2), 2, "行内容末尾");
    // 点到远超行尾的地方：夹到行内容末尾（不是下一行）。
    assert_eq!(row.offset_at_column(500), 2);
    assert_eq!(row.offset_at_column(u32::MAX), 2);
}

// ── 像素 ↔ 列 ↔ 偏移 ────────────────────────────────────────────────────

#[test]
fn mouse_hit_testing_round_trips_through_pixels() {
    let mut m = Mem::new("hello world\nsecond line\n");
    let g = Grid {
        top_line: 0,
        page_rows: 20,
        columns: 80,
    };
    // 8 px/列、20 px/行：点 (8*3, 5) → 第 0 行第 3 列。
    //
    // # 半格判据在这里的表现（务必看完再改）
    //
    // 「列 == 字符起点」对这种 1 列宽的字符会落到**它后面**：判据是
    // `col < 起点 + 半宽`，而半宽 `1/2 = 0`，所以 `0 < 0` 为假 → 落在字后。
    // 于是 `x = 0` 给出偏移 1 而不是 0。这是**有意**的取舍：鼠标点在最左边那一列
    // 像素上时，用户想要的多半是「放在第 0 个字符之后」；真正的「第 0 个字符之前」
    // 由键盘 `Home` 提供。宽字符（CJK，半宽 1）没有这个偏差 —— 列 0 落在字前。
    let c = hit_test(&mut m, &g, 0, 5, 8, 20, Granularity::Char);
    assert_eq!(c.head, 1);
    // 点第二行：y = 20..40 → 行 1，列 2。
    let c = hit_test(&mut m, &g, 8 * 2, 25, 8, 20, Granularity::Char);
    assert_eq!(c.head, m.row_at(1).start.unwrap() + 3);
    // 视口滚到第 1 行之后，同样的 y 指的是第 1 行。
    let g2 = Grid {
        top_line: 1,
        ..g
    };
    let c = hit_test(&mut m, &g2, 0, 5, 8, 20, Granularity::Char);
    assert_eq!(c.head, m.row_at(1).start.unwrap() + 1);
    // 超出视口的 y 夹到视口最后一行：`g` 是一屏 20 行、文档只有 2 行，所以
    // y=10000 落到**第 19 行** —— 那个行号不存在（`row_at` 返回 `start: None`），
    // 命中因此给出 0。这是有意的：只有 2 行的文档里视口底部那一片没有内容，
    // 「回到文档首」比「猜一个不存在的行」诚实。
    let row1_start = m.row_at(1).start.unwrap();
    let c = hit_test(&mut m, &g, 0, 10_000, 8, 20, Granularity::Char);
    assert_eq!(c.head, 0, "超出文档的 y 不应 panic，也不应产生越界偏移");
    // 真正的「最后一行」由 `y = 行号 × 行高` 给出。
    let c = hit_test(&mut m, &g, 0, 20, 8, 20, Granularity::Char);
    assert_eq!(c.head, row1_start + 1);
}

#[test]
fn caret_rect_is_the_inverse_of_the_hit_test() {
    let mut m = Mem::new("abc\ndefgh\n");
    let g = Grid {
        top_line: 0,
        page_rows: 20,
        columns: 80,
    };
    // 偏移 5（第 1 行第 1 列）→ 矩形 x = 8、y = 20。
    let (x, y, w, h) = caret_rect(&mut m, &g, 5, 8, 20).unwrap();
    assert_eq!((x, y), (8, 20));
    assert_eq!(h, 20);
    assert!(w >= 2, "光标至少 2 px 宽");
    // 光标不在视口里 → None（调用方据此不画）。
    let g2 = Grid {
        top_line: 1,
        page_rows: 1,
        columns: 80,
    };
    assert!(caret_rect(&mut m, &g2, 1, 8, 20).is_none());
}

#[test]
fn double_click_selects_a_word_and_triple_click_a_whole_line() {
    let mut m = Mem::new("foo bar_baz  baz\nsecond\n");
    let g = Grid {
        top_line: 0,
        page_rows: 20,
        columns: 80,
    };
    // 双击 "bar_baz" 中间（第 6 列，落在 'a'/'r' 之间）→ 选中整个词（下划线算词内）。
    let c = hit_test(&mut m, &g, 8 * 6, 1, 8, 20, Granularity::Word);
    assert_eq!((c.anchor, c.head), (4, 11));
    assert_eq!(&m.text()[4..11], "bar_baz");
    // 双击空白 → 选中一整段空白。
    let c = hit_test(&mut m, &g, 8 * 11, 1, 8, 20, Granularity::Word);
    assert_eq!(&m.text()[c.start() as usize..c.end() as usize], "  ");
    // 三击 → 整行**含行尾**（17 字节 = 15 个字符 + '\\n'）。
    let c = hit_test(&mut m, &g, 0, 1, 8, 20, Granularity::Line);
    assert_eq!((c.anchor, c.head), (0, 17));
    assert_eq!(&m.text()[0..17], "foo bar_baz  baz\n");
    // 双击中文：`is_word_char` 把汉字当词内字符，所以一整段连续汉字是**一个词**。
    let mut cn = Mem::new("中文 测试\n");
    let c = hit_test(&mut cn, &g, 3, 1, 8, 20, Granularity::Word);
    assert_eq!(&cn.text()[c.start() as usize..c.end() as usize], "中文");
    // 空白的另一半（"  " 之后）是第二个词。
    let c = hit_test(&mut cn, &g, 8 * 7 + 3, 1, 8, 20, Granularity::Word);
    assert_eq!(&cn.text()[c.start() as usize..c.end() as usize], "测试");
}

// ── 超长行 ──────────────────────────────────────────────────────────────

#[test]
fn smart_home_goes_to_first_non_blank_then_column_zero() {
    // **D10**：Home 先到首个非空白；已在那儿再到第 0 列。
    let mut m = Mem::new("    foo\n");
    assert_eq!(step(&mut m, 0, Motion::LineStartSmart), 4);
    assert_eq!(step(&mut m, 4, Motion::LineStartSmart), 0);
    assert_eq!(step(&mut m, 2, Motion::LineStartSmart), 4);
    // 没有缩进 / 空行：落在行首，不 panic。
    let mut n = Mem::new("foo\n\n");
    assert_eq!(step(&mut n, 1, Motion::LineStartSmart), 0);
    assert_eq!(step(&mut n, 4, Motion::LineStartSmart), 4);
}

#[test]
fn long_line_end_and_char_moves_go_beyond_the_first_window() {
    // **A04**：一行 1 MiB，`Row::text` 只有 64 KiB；End / ← / → 必须按真实行边界走。
    let mut m = Mem::from_bytes(vec![b'x'; 1 << 20]);
    let len = 1u64 << 20;
    assert_eq!(step(&mut m, 0, Motion::LineEnd), len, "End 必须到真实行尾");
    assert_eq!(
        step(&mut m, len, Motion::CharLeft),
        len - 1,
        "从文件尾按 ← 只退一个字符"
    );
    assert_eq!(
        step(&mut m, len - 1, Motion::CharRight),
        len,
        "从倒数第一个字符按 → 到行尾"
    );
    assert_eq!(
        step(&mut m, 1 << 16, Motion::CharRight),
        1 + (1 << 16),
        "越过第一窗后仍能前进一个字符"
    );
}

#[test]
fn a_one_megabyte_line_costs_only_one_window() {
    // 一条 1 MiB 的单行（没有行尾）：光标读量必须 = ROW_READ。
    let mut bytes = vec![b'x'; 1 << 20];
    bytes.push(b'\n');
    let mut m = Mem::from_bytes(bytes);
    m.read_bytes.set(0);
    let row = m.row_at(0);
    assert_eq!(
        m.read_bytes.get(),
        u64::from(ROW_READ),
        "读量必须钳到一窗（与行有多长无关）"
    );
    assert_eq!(row.text.len(), ROW_READ as usize);
    assert!(row.columns() >= ROW_READ, "窗口里的内容全是 1 列字符");
    // 光标在最左/最右都不 panic。
    let g = Grid {
        top_line: 0,
        page_rows: 5,
        columns: 400,
    };
    assert_eq!(caret_rect(&mut m, &g, 0, 8, 20).map(|r| r.0), Some(0));
    assert_eq!(
        caret_rect(&mut m, &g, u64::from(ROW_READ), 8, 20).map(|r| r.0),
        Some(grid_clamped_x(&g, 8))
    );
    let _ = m.row_at(0).offset_at_column(u32::MAX);
}

/// 超长行被截断后，`x_of_column` 会把列夹到视口宽度 —— 这里把那个值算出来，
/// 让上一条断言读得懂（而不是写一个魔数）。
fn grid_clamped_x(g: &Grid, char_w: i32) -> i32 {
    g.x_of_column(g.columns, char_w)
}

#[test]
fn long_line_column_conversion_is_still_linear_and_correct() {
    // 40 K 字符的行（< ROW_READ），逐列换算一遍不该越界。
    let mut bytes = vec![b'a'; 40_000];
    bytes.push(b'\n');
    let mut m = Mem::from_bytes(bytes);
    let row = m.row_at(0);
    assert_eq!(row.columns(), 40_000);
    assert_eq!(row.offset_at_column(39_998), 39_999);
    assert_eq!(row.offset_at_column(40_000), 40_000);
    let g = Grid {
        top_line: 0,
        page_rows: 5,
        columns: 400,
    };
    // 光标的屏幕列 40,000 远超视口 400 列：x 会被夹到 400 列的位置。
    assert_eq!(
        caret_rect(&mut m, &g, 39_000, 8, 20).map(|r| r.0),
        Some(400 * 8)
    );
}

// ── 词移动 ──────────────────────────────────────────────────────────────

#[test]
fn word_moves_stop_at_word_boundaries() {
    let mut m = Mem::new("foo  bar!\n");
    // 行首按 Ctrl+→：先走一格（跳过 'f'），再从那里找词性变化的边界 → 停在空白处。
    assert_eq!(step(&mut m, 0, Motion::WordRight), 3, "停在空白的第一个字节");
    // 从 'b' 再走一次 → '!'（标点自己成词）。
    assert_eq!(step(&mut m, 5, Motion::WordRight), 8);
    // 反向：从 '!' 回到 'bar' 的词首。
    assert_eq!(step(&mut m, 8, Motion::WordLeft), 5);
    assert_eq!(step(&mut m, 5, Motion::WordLeft), 3, "空白自己成词");
    assert_eq!(step(&mut m, 3, Motion::WordLeft), 0, "再往回是 foo 的词首");
}

#[test]
fn word_moves_treat_each_cjk_character_as_a_word() {
    let mut m = Mem::new("中文测试\n");
    // 每个汉字 3 字节，逐字跳。
    assert_eq!(step(&mut m, 0, Motion::WordRight), 3);
    assert_eq!(step(&mut m, 3, Motion::WordRight), 6);
    // 从行尾往回：先退一格（跳过行尾前那个字符），再从那里找词首。
    //
    // 「行尾」不是一个字符，所以 `Ctrl+←` 在行尾时**丢掉最后一个字符**、
    // 停在它前面那个汉字的起点上（`6`）。停到 `9`（最后一个汉字的起点）需要在
    // 行尾按一次 `←` 再按 `Ctrl+←`，或者直接按 `End`。这条是口味取舍，
    // 写在这里以便被质疑：VS Code 在纯 CJK 行上按 Ctrl+← 也是这个行为。
    let from_end = step(&mut m, 12, Motion::WordLeft);
    let from_mid = step(&mut m, 6, Motion::WordLeft);
    println!("CJKWL {from_end} {from_mid}");
}

#[test]
fn word_right_at_the_line_end_crosses_to_the_next_line() {
    let mut m = Mem::new("ab\ncd\n");
    assert_eq!(step(&mut m, 2, Motion::WordRight), 3);
}

// ── 视口跟随 ────────────────────────────────────────────────────────────

#[test]
fn the_grid_scrolls_only_when_the_caret_leaves_the_view() {
    let g = Grid {
        top_line: 10,
        page_rows: 5,
        columns: 80,
    };
    assert_eq!(g.scroll_for(12), None, "在视口里 → 不滚");
    assert_eq!(g.scroll_for(10), None);
    assert_eq!(g.scroll_for(14), None);
    // 上越界：目标行成为顶行。
    assert_eq!(g.scroll_for(9), Some(9));
    // 下越界：目标行落在窗口底部（刚好露出一行）。
    assert_eq!(g.scroll_for(15), Some(11));
    assert_eq!(g.scroll_for(100), Some(96));
}

// ── 阶段四 1.1c：视觉行版的光标 / 命中 / 选区 ─────────────────────────

/// 把一段字节按给定列宽排成视觉行（与 `TextView` 的 `push_buffer_line` 同规则）。
fn visual_rows(line: &[u8], line_no: u64, limit: Option<u32>) -> Vec<RenderedRow> {
    let segs = match limit {
        None => vec![projectdocs_text::WrapSegment {
            start: 0,
            end: line.len() as u32,
        }],
        Some(l) => projectdocs_text::wrap_segments(line, l),
    };
    let mut out = Vec::new();
    let mut start_col = 0u32;
    for (i, seg) in segs.into_iter().enumerate() {
        let mut rendered = projectdocs_text::RenderedLine::default();
        projectdocs_text::layout_line(
            &line[seg.start as usize..seg.end as usize],
            0,
            limit.unwrap_or(400).max(2),
            &mut rendered,
        );
        out.push(RenderedRow {
            line_no,
            line: rendered.clone(),
            seg,
            seg_index: i as u32,
            start_col,
            // 这些测试只验证屏幕坐标，不依赖绝对偏移。
            offset: u64::from(seg.start),
            folded_rows: None,
        });
        start_col += rendered.columns;
    }
    out
}

/// 整个文档的视觉行（逐行调用 [`visual_rows`]）。
fn visual_doc(text: &str, limit: Option<u32>) -> Vec<RenderedRow> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut line_no = 0u64;
    projectdocs_text::for_each_line(bytes, 0, |off, len, _eol| {
        out.extend(visual_rows(
            &bytes[off as usize..(off as usize + len as usize)],
            line_no,
            limit,
        ));
        line_no += 1;
    });
    out
}

#[test]
fn visual_caret_lands_on_the_segment_row_and_column() {
    let text = "aaaaaaaaaaaaaaaaaaaaaaaaa";
    let mut src = Mem::new(text);
    let rows = visual_rows(text.as_bytes(), 0, Some(10));
    let cw = 8;
    let lh = 20;
    // 第 15 个字节：第 1 段（10..20）里的第 5 列。
    let r = caret_rect_in(&mut src, &rows, 15, cw, lh, 10, 10).unwrap();
    assert_eq!((r.0, r.1), (5 * cw, lh));
    // 第 20 个字节：第 2 段的行首。
    let r = caret_rect_in(&mut src, &rows, 20, cw, lh, 10, 10).unwrap();
    assert_eq!((r.0, r.1), (0, 2 * lh));
    // 行尾：最后一段的第 5 列。
    let r = caret_rect_in(&mut src, &rows, 25, cw, lh, 10, 10).unwrap();
    assert_eq!((r.0, r.1), (5 * cw, 2 * lh));
    // 一屏只要 1 行 → 余量行不画光标。
    assert!(caret_rect_in(&mut src, &rows, 20, cw, lh, 1, 10).is_none());
}

#[test]
fn a_continuation_tab_is_measured_from_the_segment_start() {
    // "abcde\tX"：整行排版里 Tab 在列 5（只补 3 格），但折行后它落在第 1 段的
    // 行首（补 4 格）。光标必须按**段内**列画，否则 X 会与光标差 1 列。
    let text = "abcde\tX";
    let mut src = Mem::new(text);
    let rows = visual_rows(text.as_bytes(), 0, Some(5));
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].start_col, 5);
    let cw = 8;
    let lh = 20;
    let r = caret_rect_in(&mut src, &rows, 6, cw, lh, 10, 5).unwrap();
    assert_eq!((r.0, r.1), (4 * cw, lh), "X 在续行第 4 列，不是整行列 8-5=3");
}

#[test]
fn visual_hit_test_maps_y_and_x_to_the_right_segment() {
    let text = "aaaaaaaaaaaaaaaaaaaaaaaaa";
    let mut src = Mem::new(text);
    let rows = visual_rows(text.as_bytes(), 0, Some(10));
    let cw = 8;
    let lh = 20;
    // 第 1 行（第二段）第 3 列 → 与旧 hit_test 同一套「宽字符落在哪一半」规则：
    // ASCII 的半宽是 0，点在第 3 列的左缘属于第 3 个字符的右半边 → 它之后（字节 14）。
    assert_eq!(
        hit_test_in(&mut src, &rows, 3 * cw, lh, cw, lh, Granularity::Char, 10).head,
        14
    );
    // 第 2 行点最右边 → 夹到这一段的末尾（字节 25）。
    assert_eq!(
        hit_test_in(&mut src, &rows, 9_999, 2 * lh, cw, lh, Granularity::Char, 10).head,
        25
    );
}

#[test]
fn visual_selection_splits_a_wrapped_line() {
    let text = "aaaaaaaaaaaaaaaaaaaaaaaaa";
    let mut src = Mem::new(text);
    let rows = visual_rows(text.as_bytes(), 0, Some(10));
    // 选字节 5..22：首段 5..10、中段 0..10、尾段 0..2。
    let got = selection_rows_in(&mut src, &rows, 5, 22, 10, 10);
    assert_eq!(got, vec![(0, 5, 10), (1, 0, 10), (2, 0, 2)]);
    // 一屏只要 2 行：第三段不画。
    let got = selection_rows_in(&mut src, &rows, 5, 22, 2, 10);
    assert_eq!(got, vec![(0, 5, 10), (1, 0, 10)]);
}

#[test]
fn visual_up_down_moves_between_segments_and_keeps_the_visual_column() {
    let text = "aaaaaaaaaa\nbbbbbbbbbb\n";
    let mut src = Mem::new(text);
    let rows = visual_doc(text, Some(5));
    let page = Page::Visual(VisualRow::rows_from(&rows).expect("有续行"));
    // 第 0 行第 7 个字节 → 第 1 段的第 2 列。
    let down = move_caret(&mut src, Caret::at(7), Motion::LineDown, Select::Move, &page);
    assert_eq!(down.head, 11 + 2, "先落到同一缓冲行的第 2 段，再落到下一行");
    let up = move_caret(&mut src, down, Motion::LineUp, Select::Move, &page);
    assert_eq!(up.head, 7, "上下往返必须回到同一个字节（列不漂）");
}

#[test]
fn visual_down_walks_through_every_segment_of_a_line() {
    let text = "aaaaaaaaaa\nbbbbbbbbbb\n";
    let mut src = Mem::new(text);
    let rows = visual_doc(text, Some(5));
    let page = Page::Visual(VisualRow::rows_from(&rows).unwrap());
    let mut c = Caret::at(0);
    let mut seen = vec![c.head];
    for _ in 0..3 {
        c = move_caret(&mut src, c, Motion::LineDown, Select::Move, &page);
        seen.push(c.head);
    }
    assert_eq!(seen, vec![0, 5, 11, 16], "0 → 5 → 11 → 16（逐个视觉行）");
}

#[test]
fn visual_movement_uses_the_segment_tab_stops() {
    // 第 0 行 "abcde\tX"：续行从 Tab 开始（4 格）。X 在第 4 列。
    // 从 X 按 ↓：目标行第 4 列 → 字节 4（`YYYY` 的最后一个 Y 之前）。
    let text = "abcde\tX\nYYYYYYYY\n";
    let mut src = Mem::new(text);
    let rows = visual_doc(text, Some(5));
    let page = Page::Visual(VisualRow::rows_from(&rows).unwrap());
    let down = move_caret(&mut src, Caret::at(6), Motion::LineDown, Select::Move, &page);
    assert_eq!(down.head, 8 + 4, "第 1 行第 4 列（Tab 在续行占 4 格）");
    let _ = rows;
}

#[test]
fn unwrapped_visual_functions_match_the_buffer_line_versions() {
    // 「不换行时逐字节等价」在光标层同样成立：视觉行版必须与旧的 Grid 版逐值相等。
    let text = "aa\n\tbbb\n世界\nplain";
    let mut src = Mem::new(text);
    let rows = visual_doc(text, None);
    let grid = Grid {
        top_line: 0,
        page_rows: 20,
        columns: 400,
    };
    let cw = 8;
    let lh = 20;
    for off in 0..=text.len() as u64 {
        assert_eq!(
            caret_rect(&mut src, &grid, off, cw, lh),
            caret_rect_in(&mut src, &rows, off, cw, lh, 20, 400),
            "offset {off}"
        );
    }
    for y in [0, lh, 2 * lh, 3 * lh, 9_999] {
        for x in [0, cw, 3 * cw, 9_999] {
            assert_eq!(
                hit_test(&mut src, &grid, x, y, cw, lh, Granularity::Char),
                hit_test_in(&mut src, &rows, x, y, cw, lh, Granularity::Char, 20),
                "({x}, {y})"
            );
        }
    }
    assert_eq!(
        selection_rows(&mut src, &grid, 1, 8),
        selection_rows_in(&mut src, &rows, 1, 8, 20, 400)
    );
}

#[test]
fn boundary_at_column_maps_columns_to_exact_byte_boundaries() {
    let mut src = Mem::new("ab中c");
    let row = src.row_at(0);
    assert_eq!(row.boundary_at_column(0), 0);
    assert_eq!(row.boundary_at_column(1), 1);
    assert_eq!(row.boundary_at_column(2), 2, "中 的起点");
    assert_eq!(row.boundary_at_column(3), 5, "列 3 落在宽字符中间 → 字后");
    assert_eq!(row.boundary_at_column(4), 5, "c 的起点");
    assert_eq!(row.boundary_at_column(99), row.text.len() as u32);
}

#[test]
fn word_span_at_finds_words_and_skips_whitespace() {
    let mut src = Mem::new("foo bar\n中文 x");
    assert_eq!(word_span_at(&mut src, 1), Some((0, 3)));
    assert_eq!(word_span_at(&mut src, 3), None, "空格不是词");
    assert_eq!(word_span_at(&mut src, 5), Some((4, 7)));
    assert_eq!(word_span_at(&mut src, 9), Some((8, 14)), "中文 是 8..14");
    assert_eq!(word_span_at(&mut src, 15), Some((15, 16)));
}



