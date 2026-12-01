use super::*;
use projectdocs_text::{layout::RenderedLine, WrapSegment};

/// 一个最小的内存 `TextSource`（只服务本文件的合成测试）。
struct Src {
    bytes: Vec<u8>,
    starts: Vec<u64>,
}

impl Src {
    fn new(text: &str) -> Self {
        let bytes = text.as_bytes().to_vec();
        let mut starts = vec![0u64];
        for (i, &b) in bytes.iter().enumerate() {
            if b == b'\n' {
                starts.push(i as u64 + 1);
            }
        }
        Self { bytes, starts }
    }
}

impl crate::caret::TextSource for Src {
    fn len(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn line_of(&mut self, offset: u64) -> Option<u64> {
        if offset > self.len() {
            return None;
        }
        Some(
            self.starts
                .partition_point(|&s| s <= offset)
                .saturating_sub(1) as u64,
        )
    }

    fn line_start(&mut self, line: u64) -> Option<u64> {
        self.starts
            .get(line as usize)
            .copied()
            .filter(|&s| s <= self.len())
    }

    fn read(&mut self, offset: u64, want: u32) -> Vec<u8> {
        let s = (offset as usize).min(self.bytes.len());
        let e = (s + want as usize).min(self.bytes.len());
        self.bytes[s..e].to_vec()
    }

    fn total_lines(&mut self) -> u64 {
        self.starts.len() as u64
    }
}

/// 造一个视觉行。`columns` 是这一段排出来的屏幕列数。
fn row(
    line_no: u64,
    seg_index: u32,
    start_col: u32,
    seg_start: u32,
    seg_end: u32,
    columns: u32,
) -> RenderedRow {
    RenderedRow {
        line_no,
        line: RenderedLine {
            columns,
            ..RenderedLine::default()
        },
        seg: WrapSegment {
            start: seg_start,
            end: seg_end,
        },
        seg_index,
        start_col,
        offset: u64::from(seg_start),
        folded_rows: None,
    }
}

/// 一条折成三段的长行（0..10 / 10..20 / 20..25），加一条下一行。
fn wrapped() -> Vec<RenderedRow> {
    vec![
        row(7, 0, 0, 0, 10, 10),
        row(7, 1, 10, 10, 20, 10),
        row(7, 2, 20, 20, 25, 5),
        row(8, 0, 0, 0, 4, 4),
    ]
}

/// 不换行的两行（每行一段覆盖整行）。
fn plain() -> Vec<RenderedRow> {
    vec![row(5, 0, 0, 0, 12, 12), row(6, 0, 0, 0, 0, 0)]
}

#[test]
fn compose_visible_rows_expands_wrap_and_skips_folded_lines() {
    let mut src = Src::new("abcdef\ngh\nijkl");
    let rows = compose_visible_rows(&[0, 2], 3, &mut src);
    let got: Vec<_> = rows
        .iter()
        .map(|r| (r.line, r.seg_start, r.seg_end, r.start_col, r.columns))
        .collect();
    assert_eq!(
        got,
        vec![
            (0, 0, 3, 0, 3),
            (0, 3, 6, 3, 3),
            (2, 0, 3, 0, 3),
            (2, 3, 4, 3, 1),
        ],
        "line 1 被折叠跳过；line 0 / 2 按 3 列展开"
    );
}

#[test]
fn vertical_movement_uses_the_composed_fold_plus_wrap_table() {
    let mut src = Src::new("abcdef\ngh\nijkl");
    let rows = compose_visible_rows(&[0, 2], 3, &mut src);
    let page = crate::caret::Page::Visual(rows);

    let c = crate::caret::Caret {
        anchor: 4,
        head: 4,
        goal: None,
    };
    let down = crate::caret::move_caret(
        &mut src,
        c,
        crate::caret::Motion::LineDown,
        crate::caret::Select::Move,
        &page,
    );
    assert_eq!(
        down.head, 11,
        "line0 第 2 段 → 跳过折叠的 line1 → line2 第 1 段，保段内列"
    );

    let up = crate::caret::move_caret(
        &mut src,
        down,
        crate::caret::Motion::LineUp,
        crate::caret::Select::Move,
        &page,
    );
    assert_eq!(up.head, 4, "反向也按同一张合成表");
}

#[test]
fn unwrapped_map_is_line_minus_top() {
    let rows = plain();
    let m = Map::new(&rows);
    assert!(!m.is_wrapped());
    assert_eq!(m.row_of(5, 0), Some(0));
    assert_eq!(m.row_of(5, 11), Some(0));
    assert_eq!(m.row_of(5, 12), Some(0), "行尾仍是这一行");
    assert_eq!(m.row_of(6, 0), Some(1), "空行");
    assert_eq!(m.row_of(4, 0), None, "视口外");
    assert_eq!(m.row_of(7, 0), None);
    assert_eq!(m.row_of_col(5, 5), Some(0));
    assert_eq!(m.line_rows(5), Some((0, 0)));
    assert_eq!(m.line_rows(6), Some((1, 1)));
}

#[test]
fn wrapped_map_maps_bytes_to_segments() {
    let rows = wrapped();
    let m = Map::new(&rows);
    assert!(m.is_wrapped());
    assert_eq!(m.row_of(7, 0), Some(0));
    assert_eq!(m.row_of(7, 9), Some(0));
    assert_eq!(m.row_of(7, 10), Some(1), "段边界属于下一段（光标在续行行首）");
    assert_eq!(m.row_of(7, 19), Some(1));
    assert_eq!(m.row_of(7, 20), Some(2));
    assert_eq!(m.row_of(7, 24), Some(2));
    assert_eq!(m.row_of(7, 25), Some(2), "行尾属于最后一段");
    assert_eq!(m.row_of(7, 999), Some(2), "越界的 rel 夹到最后一段");
    assert_eq!(m.row_of(8, 0), Some(3));
}

#[test]
fn column_mapping_reads_start_col_and_segment_width() {
    let rows = wrapped();
    let m = Map::new(&rows);
    assert_eq!(m.row_of_col(7, 0), Some(0));
    assert_eq!(m.row_of_col(7, 9), Some(0));
    assert_eq!(m.row_of_col(7, 10), Some(1), "列边界属于下一段");
    assert_eq!(m.row_of_col(7, 20), Some(2));
    assert_eq!(m.row_of_col(7, 24), Some(2));
    assert_eq!(m.row_of_col(7, 25), Some(2), "行尾夹到最后一段");
    assert_eq!(m.row_of_col(7, 999), Some(2));
    // 段内列 ↔ 缓冲列。
    assert_eq!(m.buffer_col(1, 0), Some(10));
    assert_eq!(m.buffer_col(1, 5), Some(15));
    assert_eq!(m.col_in_row(1, 15), Some(5));
    assert_eq!(m.col_in_row(1, 3), Some(0), "夹到段的起点");
    assert_eq!(m.col_in_row(1, 999), Some(10), "夹到段的宽度");
}

#[test]
fn line_rows_finds_the_whole_visual_range() {
    let rows = wrapped();
    let m = Map::new(&rows);
    assert_eq!(m.line_rows(7), Some((0, 2)));
    assert_eq!(m.line_rows(8), Some((3, 3)));
    assert_eq!(m.line_rows(9), None);
    assert_eq!(m.first_row_of(7), Some(0));
    assert_eq!(m.first_row_of(8), Some(3));
    assert_eq!(m.first_row_of(9), None);
}

#[test]
fn row_at_y_clamps_to_the_visible_page() {
    let rows = wrapped();
    let m = Map::new(&rows);
    assert_eq!(m.row_at_y(0, 20, 2), Some(0));
    assert_eq!(m.row_at_y(19, 20, 2), Some(0));
    assert_eq!(m.row_at_y(20, 20, 2), Some(1));
    assert_eq!(m.row_at_y(9_999, 20, 2), Some(1), "超出页高夹到可见底行");
    assert_eq!(m.row_at_y(-5, 20, 2), Some(0));
    assert_eq!(m.row_at_y(5, 0, 2), Some(0), "行高非法时不 panic");
    assert_eq!(Map::new(&[]).row_at_y(0, 20, 2), None);
}

#[test]
fn a_continuation_can_start_at_a_nonzero_buffer_column() {
    // 续行 `start_col` 不必是 0（Tab 在续行重算后是真实列）。映射必须加它，
    // 不能假设「屏幕列 == 缓冲列」。
    let rows = vec![row(3, 0, 0, 0, 8, 8), row(3, 1, 8, 8, 16, 10)];
    let m = Map::new(&rows);
    assert_eq!(m.row_of_col(3, 7), Some(0));
    assert_eq!(m.row_of_col(3, 8), Some(1));
    assert_eq!(m.buffer_col(1, 0), Some(8));
    assert_eq!(m.col_in_row(1, 9), Some(1));
}

#[test]
fn bounds_and_seg_start_expose_the_segment() {
    let rows = wrapped();
    let m = Map::new(&rows);
    assert_eq!(m.bounds(0), Some((7, 0, 10, 10)));
    assert_eq!(m.bounds(1), Some((7, 10, 20, 20)));
    assert_eq!(m.bounds(2), Some((7, 20, 25, 25)));
    assert_eq!(m.bounds(99), None);
    assert_eq!(m.seg_start(1), Some(10));
    assert_eq!(m.seg_start(99), None);
}

#[test]
fn an_empty_map_answers_none() {
    let m = Map::new(&[]);
    assert!(m.is_empty());
    assert_eq!(m.len(), 0);
    assert_eq!(m.row_of(0, 0), None);
    assert_eq!(m.row_of_col(0, 0), None);
    assert_eq!(m.first_row_of(0), None);
    assert_eq!(m.line_rows(0), None);
    assert_eq!(m.buffer_col(0, 0), None);
}

#[test]
fn row_of_at_a_segment_boundary_picks_the_next_row() {
    // 这一条是「光标在折行处画在哪一行」的判据：与浏览器/编辑器一致，
    // 光标停在下一视觉行的行首，而不是上一行的行尾。
    let rows = wrapped();
    let m = Map::new(&rows);
    let boundary = rows[0].seg.end; // 10
    assert_eq!(m.row_of(7, boundary), Some(1));
    assert_eq!(m.row_of_col(7, rows[1].start_col), Some(1));
}
