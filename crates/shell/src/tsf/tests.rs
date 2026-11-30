//! 文本存储的**纯逻辑**测试（不碰 COM / Win32）：ACP 夹紧与替换语义。
//!
//! # 为什么这一层值得单独测
//!
//! `ITextStoreACP` 的调用几乎都带着「输入法自己记的 ACP 区间」。它与我们的存储
//! 短暂不同步时（输入法发的是上一次的偏移），越界是**常态**而不是异常。
//! 夹紧错了的后果是「少一个字」或「整段合成被丢掉」，而这两种症状都只在真机上、
//! 用某个具体输入法才看得见 —— 所以判据要落在纯函数上，让它们在 `cargo test` 里
//! 每条都能被钉死。

use super::*;

#[test]
fn clamp_range_keeps_in_bounds_ranges_untouched() {
    assert_eq!(clamp_range(0, 0, 5), (0, 0));
    assert_eq!(clamp_range(0, 5, 5), (0, 5));
    assert_eq!(clamp_range(2, 4, 5), (2, 4));
}

#[test]
fn clamp_range_clamps_out_of_bounds_values() {
    // 输入法记的偏移比存储长（或者干脆是负数）：夹紧，不 panic、不报错。
    assert_eq!(clamp_range(-3, 2, 4), (0, 2));
    assert_eq!(clamp_range(0, 99, 4), (0, 4));
    assert_eq!(clamp_range(99, 120, 4), (4, 4));
    // 空存储上任何区间都塌成 (0, 0)。
    assert_eq!(clamp_range(3, 7, 0), (0, 0));
}

#[test]
fn clamp_range_normalizes_reversed_ranges() {
    // 反向区间（输入法少见但合法）必须变成正向，否则切片会 panic。
    assert_eq!(clamp_range(4, 2, 8), (2, 4));
}

#[test]
fn replacing_a_range_returns_the_text_change() {
    let mut comp: Vec<u16> = "ni".encode_utf16().collect();
    // 把整个 "ni" 换成 "nih"（输入法最常见的动作：整段重写）。
    let (start, old_end, new_end) = replace_range(&mut comp, 0, 2, &"nih".encode_utf16().collect::<Vec<_>>());
    assert_eq!((start, old_end, new_end), (0, 2, 3));
    assert_eq!(String::from_utf16(&comp).unwrap(), "nih");
}

#[test]
fn replacing_with_an_empty_string_deletes_the_composition() {
    // `Esc` 取消时输入法就是这么做的：把合成串删空，再结束合成。
    let mut comp: Vec<u16> = "nihao".encode_utf16().collect();
    let (start, old_end, new_end) = replace_range(&mut comp, 0, 5, &[]);
    assert_eq!((start, old_end, new_end), (0, 5, 0));
    assert!(comp.is_empty());
}

#[test]
fn inserting_in_the_middle_keeps_the_rest() {
    let mut comp: Vec<u16> = "ac".encode_utf16().collect();
    let (_, _, new_end) = replace_range(&mut comp, 1, 1, &"b".encode_utf16().collect::<Vec<_>>());
    assert_eq!(new_end, 2);
    assert_eq!(String::from_utf16(&comp).unwrap(), "abc");
}

#[test]
fn a_committed_chinese_word_survives_the_round_trip() {
    // 合成串是 UTF-16 码元：CJK 一字一码元，代理对（星体字符）两码元。
    let mut comp: Vec<u16> = Vec::new();
    let text: Vec<u16> = "你好".encode_utf16().collect();
    replace_range(&mut comp, 0, 0, &text);
    assert_eq!(comp.len(), 2, "「你好」是两个 UTF-16 码元");
    assert_eq!(String::from_utf16(&comp).unwrap(), "你好");
}

#[test]
fn the_composition_length_is_capped() {
    // 护栏：一段合成串不可能长到 MAX_COMPOSITION。真出现时截断而不是把内存吃光。
    let mut comp: Vec<u16> = Vec::new();
    let huge: Vec<u16> = std::iter::repeat('a' as u16).take(MAX_COMPOSITION + 100).collect();
    let (_, _, new_end) = replace_range(&mut comp, 0, 0, &huge);
    assert_eq!(comp.len(), MAX_COMPOSITION);
    assert_eq!(new_end as usize, MAX_COMPOSITION);
}

#[test]
fn the_default_state_has_no_composition() {
    // 新进程 / 没打字时：没有合成串、没有待上屏文本、版本号 0。
    let s = State::new();
    assert!(s.comp.is_empty());
    assert_eq!(s.sel, (0, 0));
    assert!(s.committed.is_none());
    assert_eq!(s.version, 0);
    assert!(!s.dirty);
}

// ── ACP 空间：光标前正文 + 合成串 + 光标后正文 ─────────────────────────────
//
// 这段逻辑的形状是「输入法看到的世界」：ACP 坐标必须覆盖整个文档，合成串只是其中
// 一段。做错了输入法读到的正文会错位 —— 而且错得很隐蔽（它只是切词变差/不合成）。

fn state_with(before: &str, comp: &str, after: &str) -> State {
    let mut s = State::new();
    s.before = before.encode_utf16().collect();
    s.after = after.encode_utf16().collect();
    s.comp = comp.encode_utf16().collect();
    s
}

fn text(s: &State, start: i32, end: i32) -> String {
    String::from_utf16_lossy(&s.acp_text(start, end))
}

#[test]
fn comp_starts_right_after_the_text_before_the_caret() {
    let s = state_with("前面", "", "后面");
    assert_eq!(s.comp_start(), 2, "「前面」两个字 = 2 个码元");
    assert_eq!(s.acp_len(), 4);
}

#[test]
fn acp_text_spans_all_three_parts() {
    let s = state_with("AB", "xy", "CD");
    assert_eq!(text(&s, 0, 6), "ABxyCD");
    assert_eq!(text(&s, 0, 2), "AB", "只读光标前正文");
    assert_eq!(text(&s, 2, 4), "xy", "只读合成串");
    assert_eq!(text(&s, 4, 6), "CD", "只读光标后正文");
    assert_eq!(text(&s, 1, 5), "BxyC", "跨三段");
}

#[test]
fn acp_text_clamps_out_of_range_requests() {
    // 输入法会用 `[0, -1)` 表示「整篇」这类边界请求，越界必须夹住而不是 panic。
    let s = state_with("AB", "", "CD");
    assert_eq!(text(&s, 0, -1), "ABCD", "end=-1 夹到范围外 → 取到末尾");
    assert_eq!(text(&s, -5, 99), "ABCD");
    assert_eq!(text(&s, 4, 4), "");
}

#[test]
fn writes_map_back_into_the_composition_only() {
    let s = state_with("之前", "ni", "之后");
    let base = s.comp_start();
    // 落在合成串内的绝对区间 → 相对坐标
    assert_eq!(s.to_comp_range(base, base + 2), (0, 2));
    // 落在光标前正文里 → 压到合成串起点（正文不会被存储改写）
    assert_eq!(s.to_comp_range(0, 1), (0, 0));
    // 落在光标后正文里 → 压到合成串末尾
    assert_eq!(s.to_comp_range(base + 2, base + 9), (2, 2));
}

#[test]
fn empty_composition_keeps_the_document_visible() {
    let s = state_with("文档正文", "", "");
    assert_eq!(s.acp_len(), 4);
    assert_eq!(text(&s, 0, 4), "文档正文");
    assert_eq!(s.to_comp_range(4, 4), (0, 0), "光标处插入 → 合成串起点");
}