use super::*;

/// 光标矩形 `(x, y, w, h)`（`caret_px` 的形状）。
fn caret(x: i32, y: i32, w: i32, h: i32) -> Option<(i32, i32, i32, i32)> {
    Some((x, y, w, h))
}

#[test]
fn composition_sits_below_the_caret_and_aligns_with_its_left_edge() {
    // 光标在正文区 (40, 100)，2 px 宽 20 px 高；正文区原点 (60, 30)。
    let p = composition_point(caret(40, 100, 2, 20), (60, 30)).unwrap();
    // x = 60 + 40 = 100（与光标左缘对齐）
    assert_eq!(p.0, 100);
    // y = 30 + 100 + 20 + 3 = 153（光标底之下 3 px）
    assert_eq!(p.1, 153);
}

#[test]
fn composition_gap_is_below_the_caret_bottom() {
    let (_, y) = composition_point(caret(0, 0, 2, 20), (0, 0)).unwrap();
    assert_eq!(y, 20 + COMPOSITION_GAP, "必须在光标底部之下");
}

#[test]
fn an_invisible_caret_has_no_composition_point() {
    assert_eq!(composition_point(None, (0, 0)), None);
}

#[test]
fn candidate_point_is_composition_shifted_by_the_client_origin() {
    // 客户区原点在屏幕上 (200, 150)；合成串在客户区 (100, 153)。
    let p = candidate_point((100, 153), (200, 150));
    assert_eq!(p, (300, 303), "候选列表用屏幕坐标 = 客户区点 + 客户区屏幕原点");
}

#[test]
fn candidate_point_with_zero_origin_is_identity() {
    // 窗口在屏幕原点时两者一致 —— 这条防的是「多加了一次原点」。
    assert_eq!(candidate_point((10, 20), (0, 0)), (10, 20));
}

#[test]
fn caret_on_a_different_line_moves_the_composition() {
    // 换一行，合成串跟着下移同样的量。
    let a = composition_point(caret(0, 20, 2, 20), (0, 0)).unwrap();
    let b = composition_point(caret(0, 40, 2, 20), (0, 0)).unwrap();
    assert_eq!(b.1 - a.1, 20, "行高 20 px，合成串下移 20 px");
    assert_eq!(a.0, b.0, "不同行的左缘相同（同一列）");
}

#[test]
fn a_wide_caret_keeps_its_left_edge() {
    // 选区 / 宽光标不该把合成串往右推。
    let narrow = composition_point(caret(10, 0, 2, 20), (0, 0)).unwrap();
    let wide = composition_point(caret(10, 0, 80, 20), (0, 0)).unwrap();
    assert_eq!(narrow.0, wide.0, "合成串对齐左缘，与光标宽度无关");
}

// ── `WM_IME_REQUEST` / `IMR_QUERYCHARPOSITION`（豆包打不进字的那条根因）───────

#[test]
fn char_position_takes_the_caret_rect_as_is() {
    // 光标矩形本来就带着正文区偏移（`caret_px` 的口径），所以这里**不加**任何东西。
    let p = char_position((120, 216, 2, 40));
    assert_eq!((p.x, p.y), (120, 216), "x/y 就是光标矩形本身的左上角");
    assert_eq!(p.line_height, 40, "行高 = 光标矩形的高度");
    assert_eq!(p.char_pos, 0, "dwCharPos 我们不给（只被「重转换」用）");
}

#[test]
fn a_degenerate_caret_still_reports_a_positive_line_height() {
    // 行高 0 会让输入法把候选窗压扁到看不见；至少给 1。
    assert_eq!(char_position((0, 0, 0, 0)).line_height, 1);
}

#[test]
fn char_position_of_the_first_cell_is_the_origin() {
    let p = char_position((0, 0, 2, 20));
    assert_eq!((p.x, p.y), (0, 0));
}