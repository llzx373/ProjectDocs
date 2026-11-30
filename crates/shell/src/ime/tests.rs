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
// ── `WM_IME_COMPOSITION` 的 `GCS_*` 解释（IMM32/CUAS 回退路径）──────────────

#[test]
fn composition_frame_reads_the_two_bits_it_needs() {
    // `GCS_RESULTSTR` 单独出现：这一帧只有「上屏结果」。
    let f = composition_frame(GCS_RESULTSTR);
    assert!(f.result && !f.interim);
    // `GCS_COMPSTR` 单独出现：只有「还在拼」。
    let f = composition_frame(GCS_COMPSTR);
    assert!(f.interim && !f.result);
    // 两位同时出现（一次按键既更新合成串又上屏）。
    let f = composition_frame(GCS_COMPSTR | GCS_RESULTSTR);
    assert!(f.interim && f.result);
}

#[test]
fn composition_frame_ignores_the_bits_it_does_not_use() {
    // `GCS_CURSORPOS`(0x0080) / `GCS_COMPATTR`(0x0010) / `GCS_DELTASTART`(0x0100)
    // 与「要不要取串」无关 —— 只看这两位，别的位一个都不该触发动作。
    let f = composition_frame(0x0080 | 0x0010 | 0x0100);
    assert!(!f.interim && !f.result);
    assert_eq!(f, CompositionFrame::default());
}

#[test]
fn an_empty_lparam_asks_for_nothing() {
    assert_eq!(composition_frame(0), CompositionFrame::default());
}

#[test]
fn the_result_bit_is_not_confused_with_the_composition_bit() {
    // 两位的值差得远（0x0800 vs 0x0008），这条防的是「抄错常数」这类笔误。
    assert_eq!(GCS_RESULTSTR, 0x0800);
    assert_eq!(GCS_COMPSTR, 0x0008);
    assert_eq!(GCS_RESULTSTR & GCS_COMPSTR, 0, "两位不重叠，同时置起来才合法");
}
// ── `CharDeduper`：`WM_IME_COMPOSITION` 的结果与随后的 `WM_IME_CHAR` 去重 ────

#[test]
fn the_composition_result_swallows_the_char_that_repeats_it() {
    // 实测顺序：结果串「你好」先插，然后 WM_IME_CHAR 你 / 好 各来一次。
    let mut d = CharDeduper::new();
    d.remember("你好");
    assert_eq!(d.pending_len(), 2);
    let units: Vec<u16> = "你好".encode_utf16().collect();
    assert!(!d.accept(units[0]), "第一个字是重复，跳过");
    assert!(!d.accept(units[1]), "第二个字也是重复，跳过");
    assert_eq!(d.pending_len(), 0);
}

#[test]
fn chars_that_do_not_match_are_kept() {
    // 没经过合成结果的普通字符（输入法直接送 `WM_IME_CHAR` 的那种）照常插入。
    let mut d = CharDeduper::new();
    assert!(d.accept('a' as u16));
    // 记了一串之后来了个不相干的字：它不该被吃掉，队列也不该被清空。
    d.remember("你好");
    assert!(d.accept('x' as u16), "不匹配 → 该插入");
    assert_eq!(d.pending_len(), 2, "队列不动，后面的你/好仍会被跳过");
}

#[test]
fn remembering_a_second_result_replaces_the_queue() {
    let mut d = CharDeduper::new();
    d.remember("你好");
    d.remember("世界");
    assert_eq!(d.pending_len(), 2);
    let units: Vec<u16> = "世界".encode_utf16().collect();
    assert!(!d.accept(units[0]));
    assert!(!d.accept(units[1]));
}

#[test]
fn an_empty_result_clears_the_queue() {
    let mut d = CharDeduper::new();
    d.remember("你");
    d.remember("");
    assert_eq!(d.pending_len(), 0);
    assert!(d.accept('你' as u16), "队列空了，字符照常插入");
}
// ── `SwallowMonitor`：输入法连吃几个键却什么都不送 → 给一次人话提示 ─────────

#[test]
fn three_swallowed_keys_without_output_warn_once() {
    let mut m = SwallowMonitor::default();
    m.swallowed();
    m.swallowed();
    assert!(!m.take_warning(), "两个键还不够，可能是正常输入");
    m.swallowed();
    assert_eq!(m.count(), SWALLOWED_KEYS_WARN);
    assert!(m.take_warning(), "连吃三个、什么都不送 → 该提示");
    assert!(!m.take_warning(), "同一段吞键期只提示一次（不刷屏）");
}

#[test]
fn any_output_resets_the_counter_and_allows_a_new_warning() {
    let mut m = SwallowMonitor::default();
    for _ in 0..SWALLOWED_KEYS_WARN {
        m.swallowed();
    }
    assert!(m.take_warning());
    m.produced();                       // 输入法送出了字
    assert_eq!(m.count(), 0);
    assert!(!m.take_warning());
    for _ in 0..SWALLOWED_KEYS_WARN {
        m.swallowed();
    }
    assert!(m.take_warning(), "停了之后又开始吞键 → 应该再提示一次");
}

#[test]
fn produced_between_keys_never_warns() {
    // 正常打字：吃键、出字、吃键、出字…… 永远不该提示。
    let mut m = SwallowMonitor::default();
    for _ in 0..50 {
        m.swallowed();
        m.swallowed();
        m.produced();
    }
    assert!(!m.take_warning());
}

#[test]
fn the_notice_is_short_enough_for_the_status_bar() {
    // 状态栏的位置段在 200% 缩放下只有约 30 个码元（见 `set_notice` 的注释）。
    let units = SWALLOWED_KEYS_NOTICE.encode_utf16().count();
    assert!(units <= 40, "提示太长会挤掉位置段：{units} 个码元");
    assert!(SWALLOWED_KEYS_NOTICE.contains("Win+Space"), "要给出第一条能走的路");
}
// ── `log_mode`：`PDC_IME_LOG` 的三种语义（默认写日志是后加的那条） ──────────

#[test]
fn log_mode_unset_means_default_file() {
    // 没设环境变量 → 走默认路径。这条最要紧：第一版这里返回「不写」，用户照说明
    // 操作少一步就只能拿到空文件（真实踩过）。
    assert_eq!(log_mode(None), LogMode::Default);
}

#[test]
fn log_mode_off_switches_logging_off() {
    for v in ["off", "OFF", "  off  ", "0", "", "   "] {
        assert_eq!(log_mode(Some(v)), LogMode::Off, "取值 {v:?} 应该关闭日志");
    }
}

#[test]
fn log_mode_custom_path_is_trimmed() {
    assert_eq!(
        log_mode(Some("  C:\\temp\\ime.log  ")),
        LogMode::Custom("C:\\temp\\ime.log".to_owned())
    );
}

#[test]
fn default_log_path_ends_with_the_documented_file() {
    // 说明文档里写死的路径：`%LOCALAPPDATA%\ProjectDocs\log\ime.log`。
    // `LOCALAPPDATA` 在测试进程里一般都有；没有时函数返回 `None`，也算合理。
    if let Some(path) = default_log_path() {
        let text = path.to_string_lossy().replace('/', "\\");
        assert!(text.ends_with("ProjectDocs\\log\\ime.log"), "实际 {text}");
    }
}