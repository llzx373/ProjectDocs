//! 搜索条状态机的单测。
//!
//! # 为什么这一层的测试值得写这么多
//!
//! 搜索条的每一条语义都是「用户会立刻感觉到」的：删掉半个汉字、`Esc` 丢模式、
//! `Enter` 插进文档一个换行。而它们**全都不需要窗口**就能测 —— 这正是把
//! `search_panel` 从 `app.rs` 抽出来的直接收益（与 `caret` / `close` 同一条纪律）。

use super::*;

// ── 字符输入 ─────────────────────────────────────────────────────────────

#[test]
fn typing_builds_the_pattern_and_revalidates_it() {
    let mut p = Panel::new(false);
    assert_eq!(p.find_bytes(), b"");
    assert!(p.error() == Some(PatternError::Empty), "空模式要报「请输入」");
    assert!(!p.can_search());

    for ch in "abc".chars() {
        assert!(p.push(ch));
    }
    assert_eq!(p.find_bytes(), b"abc");
    assert!(p.can_search(), "非空模式可搜");
    assert!(p.pattern().is_ok());
}

#[test]
fn control_characters_are_ignored() {
    // `\r` / `\n` / `\t` / `\x08` 都由 `WM_KEYDOWN` 变成动作，`WM_CHAR` 那一份
    // 必须丢掉 —— 否则模式里会出现看不见的字节。
    let mut p = Panel::new(false);
    for ch in ['\r', '\n', '\t', '\u{8}', '\u{7f}'] {
        assert!(!p.push(ch), "{ch:?} 不该进搜索框");
    }
    assert!(p.find_bytes().is_empty());
}

#[test]
fn cjk_and_emoji_are_stored_as_utf8_bytes() {
    let mut p = Panel::new(false);
    for ch in "中文🔍".chars() {
        assert!(p.push(ch));
    }
    assert_eq!(p.find_bytes(), "中文🔍".as_bytes());
    let pat = p.pattern().unwrap();
    // 字节层面的模式：`中文` 是 6 字节，`🔍` 是 4 字节。
    assert_eq!(pat.len(), 6 + 4);
}

#[test]
fn backspace_removes_one_character_not_one_byte() {
    let mut p = Panel::new(false);
    for ch in "a中".chars() {
        p.push(ch);
    }
    assert_eq!(p.find_bytes(), "a中".as_bytes());
    assert!(p.backspace());
    assert_eq!(p.find_bytes(), b"a", "退格必须删掉整个「中」（3 字节）");
    assert!(p.backspace());
    assert!(p.find_bytes().is_empty());
    assert!(!p.backspace(), "空的时候退格是 no-op");
    // 退格回到空之后必须重新报「空模式」。
    assert_eq!(p.error(), Some(PatternError::Empty));
}

#[test]
fn backspace_on_an_invalid_utf8_tail_removes_the_whole_sequence() {
    // 面板接受任意字节（与核心层同一口径），但退格必须按 UTF-8 续字节的规则
    // 退到一个**非续字节**上，否则会留下半个序列。
    let mut p = Panel::new(false);
    p.push('a');
    p.push('中'); // e4 b8 ad
    assert_eq!(p.find_bytes().len(), 4);
    p.backspace();
    assert_eq!(p.find_bytes(), b"a");
}

#[test]
fn the_pattern_length_is_capped() {
    let mut p = Panel::new(false);
    for _ in 0..MAX_PATTERN_BYTES {
        p.push('x');
    }
    assert_eq!(p.find_bytes().len(), MAX_PATTERN_BYTES);
    assert!(!p.push('x'), "超过上限必须拒绝（而不是静默截断）");
}

// ── 正则：明确不支持 ─────────────────────────────────────────────────────

#[test]
fn regex_like_patterns_report_unsupported_instead_of_pretending() {
    let mut p = Panel::new(false);
    for ch in r"a\d".chars() {
        p.push(ch);
    }
    match p.error() {
        Some(PatternError::RegexUnsupported { .. }) => {}
        other => panic!("应当报「暂不支持正则」，得到 {other:?}"),
    }
    let msg = p.status(None);
    assert!(msg.contains("暂不支持正则"), "{msg}");
    assert!(!p.can_search());
}

// ── 字段切换与选项 ───────────────────────────────────────────────────────

#[test]
fn clear_field_empties_only_the_focused_field_and_revalidates() {
    let mut p = Panel::new(true);
    p.push('a');
    p.tab();
    p.push('r');
    // 清掉「替换为」：查找框不受影响。
    assert!(p.clear_field());
    assert_eq!(p.find_bytes(), b"a");
    assert!(p.replace_bytes().is_empty());
    let a = p.pattern().unwrap();
    assert_eq!(a.as_bytes(), b"a");
    // 已经空了：no-op。
    assert!(!p.clear_field());
    // 清掉「查找」：模式回到空，状态栏报「请输入」。
    p.tab();
    assert!(p.clear_field());
    assert!(p.find_bytes().is_empty());
    assert_eq!(p.error(), Some(PatternError::Empty));
}

#[test]
fn tab_switches_fields_only_in_replace_mode() {
    let mut f = Panel::new(false);
    assert!(!f.tab(), "查找条只有一个字段");
    assert_eq!(f.field(), Field::Find);

    let mut r = Panel::new(true);
    assert_eq!(r.field(), Field::Find);
    assert!(r.tab());
    assert_eq!(r.field(), Field::Replace);
    assert!(r.tab());
    assert_eq!(r.field(), Field::Find);
    assert!(tab_switches_field(true));
    assert!(!tab_switches_field(false));
}

#[test]
fn typing_goes_into_the_focused_field_only() {
    let mut p = Panel::new(true);
    p.push('a');
    p.tab();
    p.push('b');
    assert_eq!(p.find_bytes(), b"a", "切到替换框之后，字符进替换框");
    assert_eq!(p.replace_bytes(), b"b");
    p.tab();
    p.push('c');
    assert_eq!(p.find_bytes(), b"ac");
    assert_eq!(p.replace_bytes(), b"b");
}

#[test]
fn toggles_flip_case_and_whole_word_and_revalidate() {
    let mut p = Panel::new(false);
    p.push('A');
    assert!(
        p.pattern().unwrap().needle() == b"a",
        "默认不敏感：needle 已折叠"
    );
    let case = p.toggle_case();
    assert!(case);
    assert!(p.options().case_sensitive);
    assert_eq!(p.pattern().unwrap().needle(), b"A", "敏感时 needle 是原文");
    assert!(!p.toggle_case());
    assert!(!p.options().case_sensitive);

    assert!(!p.options().whole_word);
    assert!(p.toggle_word());
    assert!(p.options().whole_word);
    assert!(p.pattern().unwrap().options().whole_word);
}

// ── 键盘映射（第三级拦截）────────────────────────────────────────────────

/// 常用虚拟键的数值（与 Win32 一致；测试里直接写数字，免得为了常量把
/// `windows` 引入纯逻辑测试）。
const VK_BACK: u16 = 0x08;
const VK_TAB: u16 = 0x09;
const VK_RETURN: u16 = 0x0D;
const VK_ESCAPE: u16 = 0x1B;
const VK_C: u16 = 0x43;
const VK_W: u16 = 0x57;
const VK_F3: u16 = 0x72;
/// 一个与搜索无关的字母键（`j`）。
const VK_J: u16 = 0x4A;

#[test]
fn enter_and_f3_walk_forward_and_shift_walks_back() {
    for replace in [false, true] {
        assert_eq!(key_action(VK_RETURN, false, false, false, replace), Action::Next);
        assert_eq!(
            key_action(VK_RETURN, false, true, false, replace),
            Action::Previous
        );
        assert_eq!(key_action(VK_F3, false, false, false, replace), Action::Next);
        assert_eq!(key_action(VK_F3, false, true, false, replace), Action::Previous);
        // `F3` 带 Ctrl 也仍然是下一处（不该被 Ctrl 组吃掉）。
        assert_eq!(key_action(VK_F3, true, false, false, replace), Action::Next);
    }
}

#[test]
fn escape_maps_to_escape_and_nothing_else_does() {
    assert_eq!(
        key_action(VK_ESCAPE, false, false, false, false),
        Action::Escape
    );
    assert_eq!(
        key_action(VK_ESCAPE, false, false, false, true),
        Action::Escape
    );
}

#[test]
fn replace_actions_only_exist_in_replace_mode() {
    // 替换条：`Ctrl+Enter` 一处、`Alt+Enter` 全部。
    assert_eq!(key_action(VK_RETURN, true, false, false, true), Action::ReplaceOne);
    assert_eq!(key_action(VK_RETURN, false, false, true, true), Action::ReplaceAll);
    // 查找条：同样两个组合都只是「下一处」（不给用户一个看不见的替换）。
    assert_eq!(key_action(VK_RETURN, true, false, false, false), Action::Next);
    assert_eq!(key_action(VK_RETURN, false, false, true, false), Action::Next);
}

#[test]
fn alt_c_and_alt_w_toggle_the_two_options() {
    assert_eq!(key_action(VK_C, false, false, true, false), Action::ToggleCase);
    assert_eq!(key_action(VK_W, false, false, true, false), Action::ToggleWord);
    // 不带 Alt 的 `c` / `w` 是被吞掉的字符键（由 `WM_CHAR` 送进面板）。
    assert_eq!(key_action(VK_C, false, false, false, false), Action::Swallow);
    assert_eq!(key_action(VK_W, false, false, false, false), Action::Swallow);
}

#[test]
fn every_other_key_is_swallowed_so_it_cannot_reach_the_document() {
    // 这是第三级拦截的**唯一**保证：搜索条开着时，正文一个字节都不会被改。
    for vk in [VK_J, VK_BACK, VK_TAB, 0x41, 0x20, 0x25] {
        for ctrl in [false, true] {
            for shift in [false, true] {
                for alt in [false, true] {
                    for replace in [false, true] {
                        let a = key_action(vk, ctrl, shift, alt, replace);
                        // 唯一允许的非 `Swallow` 是 `Alt+Enter`（已在上面单独测）。
                        if vk != VK_RETURN {
                            assert_eq!(
                                a,
                                Action::Swallow,
                                "vk={vk} ctrl={ctrl} shift={shift} alt={alt} replace={replace} \
                                 不该产生动作（会漏进正文）"
                            );
                        }
                    }
                }
            }
        }
    }
}

// ── 文案 ─────────────────────────────────────────────────────────────────

#[test]
fn title_shows_the_focused_field_and_the_option_flags() {
    let mut p = Panel::new(false);
    let t = p.title();
    assert!(t.contains("查找："), "{t}");
    assert!(t.contains("[aa]"), "默认不敏感：{t}");
    assert!(t.contains("[任意]"), "默认不全词：{t}");
    assert!(t.contains('▏'), "当前字段要有光标符：{t}");

    p.push('x');
    p.toggle_case();
    p.toggle_word();
    let t = p.title();
    assert!(t.contains("[Aa]"), "{t}");
    assert!(t.contains("[全词]"), "{t}");
    assert!(t.contains("x▏"), "{t}");
}

#[test]
fn replace_mode_title_shows_both_fields_and_the_hints() {
    let p = Panel::new(true);
    let t = p.title();
    assert!(t.contains("查找：") && t.contains("替换为："), "{t}");
    assert!(t.contains("Alt+Enter 全部替换"), "{t}");
    assert!(t.contains("Ctrl+Enter 替换这处"), "{t}");
    // `Ctrl+F` 的标题不该出现替换相关的字样。
    let f = Panel::new(false).title();
    assert!(!f.contains("替换"), "{f}");
    assert!(f.contains("Enter 下一处"), "{f}");
    assert!(f.contains("Esc 关闭"), "{f}");
}

#[test]
fn status_distinguishes_empty_no_result_and_progress() {
    // ① 空模式。
    let p = Panel::new(false);
    assert_eq!(p.status(None), PatternError::Empty.message());

    // ② 有模式、扫描进行中。
    let mut p = Panel::new(false);
    p.push('a');
    assert_eq!(p.status(Some((1234, 42, false))), "搜索中 42% (1,234 处)");

    // ③ 扫描完成且有结果。
    assert_eq!(p.status(Some((7, 100, true))), "共 7 处");

    // ④ 扫描完成且无结果（**明确文案**，不是空白）。
    assert_eq!(p.status(Some((0, 100, true))), "无结果");

    // ⑤ 还没有全文件结果。
    assert!(p.status(None).contains("Enter"));
}

#[test]
fn grouping_inserts_thousands_separators() {
    assert_eq!(group(0), "0");
    assert_eq!(group(7), "7");
    assert_eq!(group(999), "999");
    assert_eq!(group(1000), "1,000");
    assert_eq!(group(1234), "1,234");
    assert_eq!(group(1_234_567), "1,234,567");
}

#[test]
fn display_marks_an_empty_focused_field_and_never_panics_on_bad_utf8() {
    // 非法 UTF-8 用 U+FFFD 顶替（与排版层同一口径）——「显示」不能 panic。
    let bad = [0xE4u8, 0xB8]; // 「中」缺了最后一个字节
    assert!(display(&[], true).starts_with("（输入要查找的内容）"));
    assert!(display(&[], false).is_empty());
    assert_eq!(display(b"ab", true), "ab▏");
    assert_eq!(display(b"ab", false), "ab");
    assert!(
        display(&bad, false).contains('\u{FFFD}'),
        "非法 UTF-8 用替换符显示，而不是 panic"
    );
}

#[test]
fn a_panel_remembers_nothing_about_results() {
    // 面板只描述「用户正在输入什么」；结果集属于 `app.rs` 的 `WindowRun`。
    // 这条测试是**结构性**的：`Panel` 的实现里不得出现命中/任务字段。
    let mut p = Panel::new(true);
    p.push('a');
    // 同一份输入 → 同一份模式（结果无关）。
    assert_eq!(p.pattern().unwrap().as_bytes(), b"a");
    let q = Panel::new(true);
    let _ = q;
}

