use super::*;
use crate::layout::{layout_line, RenderedLine};

/// 把若干段拼回原文（逐段取 `bytes[start..end]`），用于验证「覆盖正确」。
fn rejoin(bytes: &[u8], segs: &[Segment]) -> Vec<u8> {
    let mut out = Vec::new();
    for s in segs {
        out.extend_from_slice(&bytes[s.start as usize..s.end as usize]);
    }
    out
}

/// 一个段排成视觉行之后的列数。
fn seg_columns(bytes: &[u8], s: &Segment) -> u32 {
    let mut r = RenderedLine::default();
    layout_line(&bytes[s.start as usize..s.end as usize], 0, u32::MAX, &mut r);
    r.columns
}

#[test]
fn wide_enough_returns_one_segment_covering_the_whole_line() {
    // **关掉换行逐字节等价的落点**：宽度够 → 恰好一段，覆盖整行。
    let line = b"hello world";
    let segs = segments(line, 80);
    assert_eq!(segs.len(), 1);
    assert_eq!(segs[0], Segment { start: 0, end: 11 });
}

#[test]
fn an_empty_line_is_one_empty_segment() {
    let segs = segments(b"", 80);
    assert_eq!(segs, vec![Segment { start: 0, end: 0 }]);
}

#[test]
fn a_long_ascii_line_breaks_at_the_column_limit() {
    // 40 个 'a'，宽度 10 → 4 段，每段 10 字节。
    let line = vec![b'a'; 40];
    let segs = segments(&line, 10);
    assert_eq!(segs.len(), 4);
    for s in &segs {
        assert_eq!(s.len(), 10, "每段 10 列 = 10 个 ASCII 字符");
    }
    assert_eq!(rejoin(&line, &segs), line, "拼回去必须等于原文");
    // 首尾相接。
    for w in segs.windows(2) {
        assert_eq!(w[0].end, w[1].start);
    }
}

#[test]
fn cjk_breaks_by_columns_not_chars() {
    // 10 个汉字 = 20 列。宽度 6 → 每行最多 3 个汉字（6 列）。
    let line = "世界世界世界世界世界".as_bytes(); // 10 个汉字
    let segs = segments(line, 6);
    // 每段 3 个汉字（6 列），最后一段 1 个（第 10 个）。
    let counts: Vec<u32> = segs.iter().map(|s| s.len() as u32 / 3).collect(); // 每个汉字 3 字节
    assert_eq!(counts, vec![3, 3, 3, 1], "每行最多 3 个汉字");
    assert_eq!(rejoin(line, &segs), line);
}

#[test]
fn a_wide_char_is_never_split_across_lines() {
    // 宽度 3：一个汉字占 2 列，放得下 1 个（剩 1 列放不下第二个 2 列汉字）。
    let line = "世界".as_bytes();
    let segs = segments(line, 3);
    assert_eq!(segs.len(), 2, "两个汉字各占一行（2 列 + 剩 1 列放不下第二个）");
    for s in &segs {
        // 每段的字节边界都落在字符边界上（3 的倍数）。
        assert_eq!(s.start % 3, 0);
        assert_eq!(s.end % 3, 0);
    }
}

#[test]
fn no_segment_exceeds_the_column_limit() {
    let line = "a世b，c😀d世界 efg".as_bytes();
    for limit in [1u32, 2, 3, 5, 7, 10] {
        let segs = segments(line, limit);
        for s in &segs {
            let cols = seg_columns(line, s);
            // 单字符宽于 limit 的极端情形独占一段（那一列数会 == 该字符宽）。
            assert!(cols <= limit || s.len() <= 4, "limit={limit} 段 {s:?} 有 {cols} 列");
        }
        assert_eq!(rejoin(line, &segs), line, "limit={limit} 拼回去等于原文");
    }
}

#[test]
fn segments_cover_the_line_exactly_with_no_gaps() {
    let line = "The quick brown fox 跳过了 那只 懒狗".as_bytes();
    let segs = segments(line, 12);
    assert_eq!(segs[0].start, 0);
    assert_eq!(segs.last().unwrap().end, line.len() as u32);
    for w in segs.windows(2) {
        assert_eq!(w[0].end, w[1].start, "段之间不能有空隙也不能重叠");
    }
}

#[test]
fn tabs_advance_to_the_next_tab_stop_within_the_segment() {
    // Tab 在段起点推进到第 4 列（制表位 4）。宽度 4：一个 Tab 就占满。
    let line = b"\ta";
    let segs = segments(line, 4);
    // Tab 占满第一段（4 列），'a' 落到第二段。
    assert_eq!(segs.len(), 2);
    assert_eq!(&line[segs[0].start as usize..segs[0].end as usize], b"\t");
    assert_eq!(&line[segs[1].start as usize..segs[1].end as usize], b"a");
}

#[test]
fn a_zero_width_char_does_not_force_a_break() {
    // 零宽控制符不占列，不该因为它换行。
    let line = [b'a', 0u8, b'b', b'c', b'd', b'e'];
    let segs = segments(&line, 3);
    // 逻辑上就是 5 列可见（a b c d e，NUL 不占列），宽度 3 → 折成两段。
    assert!(segs.len() >= 2);
    assert_eq!(rejoin(&line, &segs), line);
}

#[test]
fn no_wrap_is_byte_identical_to_the_old_layout() {
    // **最重要的等价断言**：当 `max_columns` 足够宽（关掉换行的形态）时，对整行
    // 排版的结果与「把整行直接交给 layout_line」逐字节相同 —— 因为此时只有一段，
    // 段就是整行。
    let line = "fn main() { let x = 世界; }".as_bytes();
    let segs = segments(line, 10_000);
    assert_eq!(segs.len(), 1);
    let mut via_seg = RenderedLine::default();
    let s = segs[0];
    layout_line(&line[s.start as usize..s.end as usize], 0, 10_000, &mut via_seg);
    let mut direct = RenderedLine::default();
    layout_line(line, 0, 10_000, &mut direct);
    assert_eq!(via_seg.units, direct.units, "一段 = 整行，排版结果必须相同");
    assert_eq!(via_seg.columns, direct.columns);
}

#[test]
fn zero_limit_is_treated_as_one() {
    // 防守：limit 0 不能空转。至少能产出段（每段一个字符）。
    let segs = segments(b"abc", 0);
    assert!(!segs.is_empty());
    assert_eq!(rejoin(b"abc", &segs), b"abc");
}

#[test]
fn a_single_char_wider_than_the_limit_gets_its_own_segment() {
    // limit 1、一个汉字占 2 列：它必须独占一段而不是无限推到下一段。
    let line = "世a".as_bytes();
    let segs = segments(line, 1);
    assert_eq!(rejoin(line, &segs), line, "不丢字节");
    assert_eq!(&line[segs[0].start as usize..segs[0].end as usize], "世".as_bytes());
}

#[test]
fn the_5120_column_cap_still_applies() {
    // 超长行保护：总列数封顶在 DEFAULT_MAX_COLUMNS（5120）。一条 10000 个 'a' 的行
    // 在 80 列换行下会被截在 5120 列（64 段），而不是折 125 段走到底。
    let line = vec![b'a'; 10_000];
    let segs = segments(&line, 80);
    let total_cols: u32 = segs.iter().map(|s| seg_columns(&line, s)).sum();
    assert_eq!(total_cols, crate::layout::DEFAULT_MAX_COLUMNS, "封顶在 5120 列");
    assert!(segs.iter().map(|s| s.end as usize).max().unwrap() < line.len());
}

#[test]
fn invalid_utf8_does_not_panic_and_is_fully_consumed() {
    let line = [b'a', 0x80, 0xFF, b'b', 0xE4, 0xB8, b'c']; // 含非法与截断的 UTF-8
    let segs = segments(&line, 2);
    assert_eq!(rejoin(&line, &segs), line, "每一段拼起来必须覆盖整行（含非法字节）");
}
