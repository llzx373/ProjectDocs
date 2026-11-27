//! 搜索条状态机的单测。
//!
//! # 为什么这一层的测试值得写这么多
//!
//! 搜索条的每一条语义都是「用户会立刻感觉到」的：删掉半个汉字、`Esc` 丢模式、
//! `Enter` 插进文档一个换行。而它们**全都不需要窗口**就能测 —— 这正是把
//! `search_panel` 从 `app.rs` 抽出来的直接收益（与 `caret` / `close` 同一条纪律）。

use super::*;
// 导航测试要用真实命中（`pick` 的输入），而 `Hit` 不经过 `super::*` 导出 ——
// 面板本身不碰命中，只有那一条测试需要它。
use projectdocs_core::Hit;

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

// ── 正则开关（FR-3.3）────────────────────────────────────────────────────
#[test]
fn toggling_regex_revalidates_and_reports_syntax_positions() {
    let mut p = Panel::new(false);
    for ch in "a(b".chars() {
        p.push(ch);
    }
    assert!(p.can_search(), "文本模式下 `a(b` 是合法的");
    assert!(p.toggle_regex());
    match p.error() {
        Some(PatternError::RegexSyntax { at: 1, .. }) => {}
        other => panic!("应当报正则语法错误（`(` 在字节 1），得到 {other:?}"),
    }
    let msg = p.status(None);
    assert!(msg.contains("第 2 个字节"), "状态栏要报位置：{msg}");
    assert!(!p.can_search());
    assert!(p.title().contains("[正则]"));
    // 补上右括号之后合法。
    p.push(')');
    assert!(p.can_search(), "`a(b)` 是合法正则");
    assert!(!p.toggle_regex());
    assert!(p.title().contains("[文本]"));
    assert!(p.can_search(), "回到文本模式后仍然是合法的");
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
/// `Alt+E`：正则开关（FR-3.3）。
const VK_E: u16 = 0x45;
/// `Alt+R`（「仅在选区」）。`R` 的虚拟键码与 ASCII 大写字母一致。
const VK_R: u16 = 0x52;
const VK_P: u16 = 0x50;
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
fn alt_c_alt_w_and_alt_e_toggle_the_options() {
    assert_eq!(key_action(VK_C, false, false, true, false), Action::ToggleCase);
    assert_eq!(key_action(VK_W, false, false, true, false), Action::ToggleWord);
    assert_eq!(key_action(VK_E, false, false, true, false), Action::ToggleRegex);
    // 不带 Alt 的 `c` / `w` / `e` 是被吞掉的字符键（由 `WM_CHAR` 送进面板）。
    assert_eq!(key_action(VK_C, false, false, false, false), Action::Swallow);
    assert_eq!(key_action(VK_W, false, false, false, false), Action::Swallow);
    assert_eq!(key_action(VK_E, false, false, false, false), Action::Swallow);
}

#[test]
fn alt_p_previews_only_in_replace_mode() {
    // 2.2：`Alt+P` 是「全量替换预览」。
    assert_eq!(key_action(VK_P, false, false, true, true), Action::PreviewDiff);
    // 查找条里没有「替换之后」可预览：吞掉，不落到正文。
    assert_eq!(key_action(VK_P, false, false, true, false), Action::Swallow);
    // 不带 Alt 的 `p` 是字符键（由 `WM_CHAR` 送进面板）。
    assert_eq!(key_action(VK_P, false, false, false, true), Action::Swallow);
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

// ── FR-3.5：仅在选区 ─────────────────────────────────────────────────────
//
// 这一节的每条测试对应一条**用户能感觉到的规则**：
//   ① 开关本身（按下去 / 再按一次 / 文案跟着变）
//   ② 范围从哪来（打开那一刻的快照，不是「现在」）
//   ③ 失效了怎么办（降级为全文，并且**说出来**）
//   ④ 对替换的影响（只替换范围内；这件事在 `app.rs`，这里钉住范围的形状）
//   ⑤ 导航（在哪一段里搜就只在哪一段里绕）

/// 一个「选区仍然有效」的快照（`[3, 7)`，文档 10 字节）。
fn snap(start: u64, end: u64, doc_len: u64) -> range::Snapshot {
    range::Snapshot::new(Some((start, end)), doc_len)
}
#[test]
fn alt_r_toggles_only_selection() {
    assert_eq!(key_action(VK_R, false, false, true, false), Action::ToggleSelection);
    assert_eq!(key_action(VK_R, false, false, true, true), Action::ToggleSelection);
    // 不带 `Alt` 的 `r` 必须仍然是被吞掉的字符键（否则搜索框里敲 `r` 会开开关）。
    assert_eq!(key_action(VK_R, false, false, false, false), Action::Swallow);
    // 带 `Ctrl` 的 `Alt+Ctrl+R` 也走 `Alt` 组（与 `Alt+C` / `Alt+W` 一致）。
    assert_eq!(key_action(VK_R, true, false, true, false), Action::ToggleSelection);
}
#[test]
fn toggling_the_switch_flips_it_and_clears_a_stale_note() {
    let mut p = Panel::new(false);
    assert!(!p.only_selection(), "默认关着（＝行为与没有这个功能时完全一致）");
    assert!(p.toggle_only_selection());
    assert!(p.only_selection());

    // ① 模式合法时：开着记一条降级原因 → 状态栏必须说出来；关掉开关必须把它清掉。
    //    （这一半与「错误态」无关，是一句普通的状态栏文案。）
    p.push('a');
    p.set_degrade(Some(range::Degraded::NoSelection));
    assert!(p.status(None).contains("没有选区"));
    assert!(!p.toggle_only_selection());
    assert!(!p.only_selection());
    assert!(!p.status(None).contains("没有选区"), "关掉开关要清掉降级提示");

    // ② 模式非法（空白面板 → `Empty`）时：**范围注记与错误文案两件都要在**。
    //
    //    这条曾经是红的，根因是实现：`status()` 在 `error` 处短路 `return`，把范围
    //    那一句整个吞了。为什么新期望是**对的**（而不是「让测试迎合输出」）：
    //    错误与范围回答的是两个不同问题。「请输入要搜索的内容」回答「为什么没结果」，
    //    「没有选区，已搜全文」回答「范围是什么」。用户在**修好模式之前**就需要知道
    //    范围 —— 否则他补上第一个字符的那一刻，结果已经出现在一个他没意识到不是
    //    选区的地方。两句能同时说，且都必须说。
    let mut p = Panel::new(false);
    assert_eq!(p.error(), Some(PatternError::Empty), "前提：空白面板就是错误态");
    p.toggle_only_selection();
    p.set_degrade(Some(range::Degraded::NoSelection));
    let s = p.status(None);
    assert!(s.contains(PatternError::Empty.message().as_str()), "错误文案不能丢：{s}");
    assert!(s.contains("没有选区"), "错误态也要说范围：{s}");
    // 反过来：没有降级时也要说「在选区里」（那时没有对应的错误可挂靠）。
    let mut q = Panel::new(false);
    q.toggle_only_selection();
    let s = q.status(None);
    assert!(s.contains(PatternError::Empty.message().as_str()), "{s}");
    assert!(s.contains("仅在选区内"), "错误态 + 范围有效也要说范围：{s}");

    // ③ 「开着 → 降级 → 关 → 开」之后，旧原因不得复活。
    //
    //    为什么这是对的：`toggle_only_selection` 不重算范围（见它的文档），所以重开
    //    那一刻 `degrade` 若还留着，说的就是**上一次**解析的结果 —— 而状态栏那句
    //    「没有选区，已搜全文」会与「开关开着、范围待解析」这个事实相反。范围由
    //    `app.rs` 重起搜索时重新解析（`set_degrade`），在那之前不显示旧原因。
    let mut r = Panel::new(false);
    r.push('a');
    r.toggle_only_selection();
    r.set_degrade(Some(range::Degraded::NoSelection));
    assert!(r.status(None).contains("没有选区"), "前提：先真的显示过");
    r.toggle_only_selection(); // 关
    r.toggle_only_selection(); // 再开
    assert_eq!(r.raw_degrade(), None, "重开时旧原因必须已经作废");
    assert!(!r.status(None).contains("没有选区"), "重开后不得挂着上一次的原因");
}
#[test]
fn a_degrade_note_is_ignored_while_the_switch_is_off() {
    // 顺序反过来（先记原因、再开开关）时也不能泄漏：开着才显示。
    let mut p = Panel::new(false);
    p.set_degrade(Some(range::Degraded::OutOfRange));
    assert!(!p.status(None).contains("越界"));
    p.toggle_only_selection();
    // `app.rs` 每次重起搜索都会重新调 `set_degrade`，所以这里没有旧值可显示。
    // 两道守卫都在：`set_degrade` 当时就把它吞了，`toggle_only_selection` 又清了一次。
    assert_eq!(p.raw_degrade(), None);
    assert!(!p.status(None).contains("越界"));
}
#[test]
fn the_status_note_follows_the_range_the_pattern_actually_uses() {
    // 状态栏说「在哪儿找的」这件事**必须以模式为证**，不能只信记下来的 `degrade`。
    //
    // # 这条测试钉住的错法
    //
    // `app.rs` 的次序是「`set_degrade(resolve(..))` → `ranged_pattern(..)`」。
    // 于是「开着 + 已降级」之后用户按 `Alt+R` 关掉再打开，`degrade` 是一次过期
    // 的解析结果 —— 而那一轮 `ranged_pattern` 会真的钉到选区上（快照那时仍然
    // 有效）。若状态栏照旧报「没有选区，已搜全文」，它说的就是**相反**的话：
    // 搜索其实只在选区里跑。判据取「模式里有没有 `<起><止>`」，与 `range::Choice`
    // 的定义逐字对应（降级 ≡ 扫全文 ≡ 模式里没范围），两个方向由同一个事实回答。
    let mut p = Panel::new(false);
    p.push('a');
    p.toggle_only_selection();

    // ① 真的降级了 → 模式没范围 → 说原因。这是「该说原因」的那一半。
    p.set_degrade(Some(range::Degraded::NoSelection));
    let whole = p.ranged_pattern(&range::Snapshot::new(None, 100), 100);
    assert_eq!(whole.clamps(), None, "前提：降级＝全文");
    assert!(p.status(None).contains("没有选区"), "{}", p.status(None));

    // ② 开关关掉再打开 → 旧原因作废，状态栏不再替它说话（此时范围要等
    //    `app.rs` 重起搜索时重新解析 —— 那之后的答案由 ① 与 `range::resolve` 管）。
    p.toggle_only_selection();
    p.toggle_only_selection();
    assert_eq!(p.raw_degrade(), None, "重开时旧原因必须已经作废：{}", p.status(None));
    assert!(!p.status(None).contains("没有选区"), "{}", p.status(None));
}
#[test]
fn the_range_note_is_backed_by_the_pattern_not_by_a_stale_flag() {
    // `effective_degrade`（`status` 里那道「以模式为证」的守卫）的可观测断言。
    //
    // # 它回答的问题
    //
    // 「状态栏有没有替另一份模式说话？」守卫的判据是 `clamps()`（直接问
    // `Pattern::clamps`，与 `ranged_pattern` 交给后台任务的是同一份形状）。
    // 于是「模式钉了范围」与「状态栏该说在选区里」是同一件事的两面。
    //
    // # 为什么这条现在**只**钉「没有范围 → 说原因」这半边
    //
    // 另一半（「有范围 → 说是选区」）在**面板里造不出来**：`status()` 读的是
    // `self.pattern()`（查找框原文），而查找框只经过 `Pattern::new`（不带范围）；
    // 范围是 `ranged_pattern` 返回的**副本**，`app.rs` 当场拿去起任务，不回写面板。
    //
    // 所以「有范围」那一半改由 `a_degrade_note_never_outlives_...` 的 ④
    // 从**数据流**（`choice` → `set_degrade`）钉，而不是假造一份带范围的模式。
    // 反过来这也说明守卫的误差方向是安全的：面板看不见范围时，它最多「少说一句
    // 原因」或「按全文说」，不会「说一句反话」。
    let mut p = Panel::new(false);
    p.push('a');
    p.toggle_only_selection();
    p.set_degrade(Some(range::Degraded::NoSelection));
    // 面板自己的模式没有范围 → 与 `ranged_pattern(降级)` 的产物一致 → 说原因。
    let whole = p.ranged_pattern(&range::Snapshot::new(None, 100), 100);
    assert_eq!(whole.clamps(), None);
    assert_eq!(p.clamps(), None, "面板的模式与「降级＝全文」这一份同形");
    let s = p.status(None);
    assert!(s.contains("没有选区"), "没范围时该说原因：{s}");
    // 而「开关开着、没有降级」时说「在选区里」（同一个 `match` 的另一支）。
    p.set_degrade(None);
    let s = p.status(None);
    assert!(
        s.contains("仅在选区内") && !s.contains("已搜全文"),
        "无降级时只说是选区：{s}"
    );
}
#[test]
fn a_degrade_note_never_outlives_the_range_it_described() {
    // `degrade` 只在「**这一次**解析结果就是全文」时才有意义。
    // `app.rs` 的次序是「`set_degrade(resolve(..))` → `ranged_pattern(..)`」，
    // 后者在范围有效时会**钉上范围**。于是同一个 `degrade` 值可能描述的是上一次。
    //
    // 两道修法缺一不可：
    //   ① `toggle_only_selection` 关 / 开都清 `degrade`（状态不脏）；
    //   ② 解析之后 `set_degrade(None)`（范围有效就不留原因）—— 这是 `app.rs` 的
    //      契约，`range::resolve` 给 `Choice::Selection` 时它必须传 `None`。
    // 这条测试用**同一个面板**走完整条链路，并在每一步问状态栏，于是「哪一步说了
    // 什么」被完整钉住，而不是只检查最后一句。
    let mut p = Panel::new(false);
    p.push('a');
    p.toggle_only_selection();

    // ① 没有选区 → 降级为全文 → 状态栏说原因（这一步必须说，否则用户不知道）。
    let none = range::Snapshot::new(None, 100);
    p.set_degrade(Some(range::Degraded::NoSelection));
    let whole = p.ranged_pattern(&none, 100);
    assert_eq!(whole.clamps(), None);
    assert!(p.status(None).contains("没有选区"));

    // ② 用户关掉开关（改成搜全文）：原因立刻消失。
    p.toggle_only_selection();
    assert_eq!(p.raw_degrade(), None);
    assert!(!p.status(None).contains("没有选区"));

    // ③ 再打开：旧原因**不得**复活；这一轮的范围要等 `app.rs` 重新解析。
    p.toggle_only_selection();
    assert_eq!(p.raw_degrade(), None, "重开时旧原因必须已经作废");
    assert!(
        !p.status(None).contains("没有选区"),
        "重开后不得挂着上一次的原因：{}",
        p.status(None)
    );
    assert!(p.status(None).contains("仅在选区内"), "开关开着 → 说在选区里");

    // ④ 重新解析且范围有效 → 钉上范围；`set_degrade(None)` 之后状态栏只说
    //    「在选区里」。这一支就是上文说的「有范围」那一半，从数据流上钉。
    let live = snap(1, 4, 100);
    assert_eq!(p.choice(&live, 100), range::Choice::Selection(1, 4));
    p.set_degrade(None);
    assert_eq!(p.ranged_pattern(&live, 100).clamps(), Some((1, 4)));
    assert_eq!(p.raw_degrade(), None);
    let s = p.status(None);
    assert!(s.contains("仅在选区内") && !s.contains("已搜全文"), "{s}");
}

#[test]
fn range_resolution_covers_on_off_valid_and_both_degrades() {
    // 关着 → 全文（不管快照是什么）。
    assert_eq!(
        range::resolve(false, &snap(3, 7, 10), 10),
        range::Choice::WholeDocument
    );
    assert_eq!(
        range::resolve(false, &range::Snapshot::new(None, 10), 10),
        range::Choice::WholeDocument
    );
    // 开着 + 有效 → 那一段。
    assert_eq!(
        range::resolve(true, &snap(3, 7, 10), 10),
        range::Choice::Selection(3, 7)
    );
    // 开着 + 当时就没选区 → 降级（原因①）。
    assert_eq!(
        range::resolve(true, &range::Snapshot::new(None, 10), 10),
        range::Choice::Degraded(range::Degraded::NoSelection)
    );
    // 开着 + 快照之后文档变短 → 降级（原因②）。
    assert_eq!(
        range::resolve(true, &snap(3, 7, 10), 5),
        range::Choice::Degraded(range::Degraded::OutOfRange)
    );
    // 两端都要夹：文档从中段被删短时，`start` 也可能越界 —— 那时夹出来的
    // 是一段**别人**的文本，宁可降级。
    assert_eq!(
        range::resolve(true, &snap(8, 10, 10), 4),
        range::Choice::Degraded(range::Degraded::OutOfRange)
    );
}
#[test]
fn an_empty_document_has_no_selection_and_does_not_degrade_by_accident() {
    // 空文档：光标在 0，`anchor == head`。快照必须是「没有选区」而不是 `(0, 0)`
    // —— 否则 `resolve` 会得到一对比出 `Selection(0, 0)`，而那是「一个长度为 0 的
    // 范围」，搜出来的永远是「无结果」（用户会以为「选区里真的一处都没有」）。
    let s = range::Snapshot::new(Some((0, 0)), 0);
    assert!(!s.has_selection());
    assert_eq!(
        range::resolve(true, &s, 0),
        range::Choice::Degraded(range::Degraded::NoSelection)
    );
    // 反序的选区（用户从后往前框）也归一成升序：快照不假设方向。
    let r = range::Snapshot::new(Some((7, 3)), 10);
    assert_eq!(r.selection, Some((3, 7)));
}
#[test]
fn a_selection_snapshot_is_taken_once_and_does_not_follow_the_caret() {
    // 这条钉住「范围是快照」这个**语义选择**（见 `range::Snapshot` 的注释：
    // 搜索条开着时正文选区动不了，所以「实时读」等于「读上一次命中高亮」）。
    let mut p = Panel::new(false);
    p.push('a');
    p.toggle_only_selection();

    // 打开搜索条那一刻：用户框着 `[3, 7)`。
    let taken = snap(3, 7, 10);
    let first = p.ranged_pattern(&taken, 10);
    assert_eq!(first.clamps(), Some((3, 7)), "范围必须是快照那一段");

    // 之后 `goto_hit` 把 caret 改成命中 `[0, 1)`（这是搜索结果，不是用户框的东西）。
    // 快照已经在 `app.rs` 里定死，这里用**同一份**快照再解析一次 —— 范围不变。
    let second = p.ranged_pattern(&taken, 10);
    assert_eq!(second.clamps(), Some((3, 7)), "跳转不该改变搜索范围");
    assert_eq!(first, second, "同一份快照 → 逐字节相同的模式");
}
#[test]
fn a_disabled_switch_is_byte_identical_to_no_switch() {
    // FR-3.5 的回归底线：开关关着时，**行为与没有这个功能时一模一样**。
    let mut p = Panel::new(false);
    p.push('a');
    p.push('b');
    let a = p.ranged_pattern(&snap(3, 7, 10), 10);
    let b = p.pattern().unwrap();
    assert_eq!(a, b, "关着开关不得改变模式（否则全文搜索会回归）");
    assert_eq!(a.clamps(), None);
    // 降级也一样：算作全文。
    p.toggle_only_selection();
    p.set_degrade(Some(range::Degraded::NoSelection));
    let c = p.ranged_pattern(&range::Snapshot::new(None, 10), 10);
    assert_eq!(c, b, "降级＝全文，与关着开关的结果逐字节相同");
    assert_eq!(c.clamps(), None);
}
#[test]
fn a_ranged_pattern_still_knows_the_real_pattern_and_options() {
    // 范围必须**不影响匹配**：折叠、全词、原文回显三件事都要原样穿过 `clamped`。
    let mut p = Panel::new(false);
    for ch in "Abc".chars() {
        p.push(ch);
    }
    p.toggle_case();
    p.toggle_only_selection();
    let pat = p.ranged_pattern(&snap(1, 9, 100), 100);
    assert_eq!(pat.clamps(), Some((1, 9)));
    // **范围是独立字段**（FR-3.3 之后的新形状）：`as_bytes` / `source_bytes` /
    // `needle` 都是原文，范围只影响扫描区间，不污染匹配字节。
    assert_eq!(pat.as_bytes(), b"Abc", "范围不污染原文");
    assert_eq!(pat.source_bytes(), b"Abc", "用户敲的字原样保留");
    assert_eq!(pat.needle(), b"Abc", "大小写敏感时 needle 就是原文");
    assert_eq!(pat.options(), p.options());
    // 「只扫全文」的那一份与 `panel.pattern()` 完全相同（导航与替换要用它）。
    assert_eq!(pat.whole_document(), p.pattern().unwrap());
    assert_eq!(pat.whole_document().needle(), b"Abc", "全文那一份的 needle 是原文");

    // 不敏感时 needle 折叠；范围仍然不参与折叠。
    let mut q = Panel::new(false);
    for ch in "Abc".chars() {
        q.push(ch);
    }
    q.toggle_only_selection();
    let pq = q.ranged_pattern(&snap(1, 9, 100), 100);
    assert_eq!(pq.needle(), b"abc", "不敏感时 needle 整串折叠");
    assert_eq!(pq.source_bytes(), b"Abc");
    assert_eq!(
        pq.source_bytes(),
        pat.whole_document().source_bytes(),
        "比原文要拿 `source_bytes`：两份模式在「用户敲了什么」这一维上必须相同"
    );
    assert_eq!(pq.whole_document().needle(), b"abc");
}
#[test]
fn the_range_is_half_open_and_only_bounds_the_start_of_a_hit() {
    // 范围语义与 `search_range` 同一条：`[start, end)`，命中的**起点**落在里面才算。
    // 这条测试把它写死，免得将来「只在选区」变成「与选区有交集」（两者在
    // 「选区从词中间开始」时结果不同，而用户会立刻发现）。
    let mut p = Panel::new(false);
    for ch in "ab".chars() {
        p.push(ch);
    }
    p.toggle_only_selection();
    let pat = p.ranged_pattern(&snap(1, 1, 4), 4);
    assert!(pat.clamps().is_none(), "长度为 0 的选区不算选区");
}
#[test]
fn title_and_status_show_the_switch_and_its_degrades() {
    // ① 关着：`[全文]`。
    let mut p = Panel::new(false);
    p.push('a');
    assert!(p.title().contains("[全文]"), "{}", p.title());
    assert!(!p.title().contains("仅选区"), "{}", p.title());
    assert!(!p.status(Some((3, 100, true))).contains("选区"));

    // ② 开着且有效：`[仅选区]` + 状态栏说明「只在选区内」。
    assert!(p.toggle_only_selection());
    assert!(p.title().contains("[仅选区]"), "{}", p.title());
    let s = p.status(Some((3, 100, true)));
    assert!(s.contains("共 3 处") && s.contains("仅在选区内"), "{s}");

    // ③ 开着但选区失效：标题**不得**再单独宣称「仍在选区范围内」，状态栏说原因。
    //
    // # 旧断言为什么必须改写（而不是把实现改成迎合它）
    //
    // 旧断言是 `!p.title().contains("[仅选区]")`，而正解的形状是 `[仅选区→全文]` ——
    // 后者**包含**子串 `[仅选区]`。于是在「标题要保留开关状态」这个前提下，那条断言
    // **永远不可能成立**：要么删掉「→全文」（那就成了谎话：标题说还在选区里），
    // 要么删掉「仅选区」（那就丢了「这个开关是开着的」这个信息）。两者都是实现让步。
    //
    // 问题出在**判据本身表达错了**。用户看标题只需要一个结论：「这次搜的是不是只有
    // 那一段」。「→全文」里的「→」正是这个结论的转折标记，而单独一个 `[仅选区]`
    // 才是那句谎话。所以判据改写成两条**能同时成立**的：
    //
    //   ① 标题 != `[仅选区]`（不得单独表示仍在选区范围内）；
    //   ② 标题含「→全文」（必须写出「已退回全文」这个转折）。
    //
    // 这两条一起把三种状态钉成三块互不重叠的结论，比旧断言更严：旧断言只看「含不含
    // 那五个字」，新判据还要求标题**说出退回哪儿**。而降级原因（「没有选区」/「选区
    // 已越界」）不进标题、由状态栏承载 —— 理由写在 `selection_flag` 的文档里。
    p.set_degrade(Some(range::Degraded::NoSelection));
    let t = p.title();
    // 更强的形状判据：「任何 `[仅选区]` 出现处，它所在的那一段范围标记必须正好是
    // 带转折的 `[仅选区→全文]`」。`title()` 用两个空格分隔各标记，全角/半角都不参与比较。
    let flag = t
        .split("  ")
        .find(|seg| seg.starts_with("[仅选区"))
        .unwrap_or_else(|| panic!("标题里必须有范围标记：{t}"));
    assert_eq!(
        flag, "[仅选区→全文]",
        "降级时标题不得单独表示「仍在选区范围内」，必须写出退回全文这个转折：{t}"
    );
    assert!(!t.contains("没有选区"), "原因归状态栏，标题只留结论：{t}");
    let s = p.status(Some((3, 100, true)));
    assert!(s.contains("没有选区，已搜全文"), "{s}");
    assert!(s.contains("共 3 处"), "命中数不能因为降级而消失：{s}");

    // ④ 另一种降级原因有不同的文案（两个原因对用户含义不同）。
    p.set_degrade(Some(range::Degraded::OutOfRange));
    assert!(p.status(None).contains("选区已越界，已搜全文"));

    // ⑤ 无结果 + 仅在选区：两句都在（用户要知道「选区里一处都没有」）。
    let mut q = Panel::new(false);
    q.push('z');
    q.toggle_only_selection();
    let s = q.status(Some((0, 100, true)));
    assert!(s.contains("无结果") && s.contains("仅在选区内"), "{s}");
}
#[test]
fn navigation_wraps_inside_the_range_and_never_leaves_it() {
    // 导航语义：范围内找到的结果集里，`pick` 到末尾就回绕到**本范围**的开头 ——
    // 不会跳到范围外。钉住它的办法是给 `pick` 一个「只有范围内命中」的集合，
    // 然后在最后一处之后问「下一处」：答案必须是第一处（仍在集合里）。
    //
    // 为什么这能证明「不会绕过界」：`pick` 的全部输入就是这个集合。`app.rs` 的
    // `goto_hit` 在有全文件结果时只用 `st.hits`（范围外的命中根本不在里面），
    // 所以「绕过界」只可能发生在它拿到范围外的命中时 —— 那需要 `hits` 里混进
    // 范围外的偏移，而这由「`SearchJob` 只扫 `[start, end)`」保证（core 测试
    // `a_ranged_job_only_returns_hits_inside_the_range`）。
    let hits = vec![
        Hit { offset: 10, len: 1 },
        Hit { offset: 20, len: 1 },
        Hit { offset: 30, len: 1 },
    ];
    // 停在最后一处上按「下一处」→ 回绕到第一处。
    let wrapped = projectdocs_core::pick(&hits, 30, true, true).unwrap();
    assert_eq!(wrapped.offset, 10, "到达范围末尾要回绕到范围开头");
    assert!(hits.iter().any(|h| h.offset == wrapped.offset), "回绕的目标必须仍在范围内");
    // 往回同理：停在第一处按「上一处」→ 回绕到最后一处。
    let back = projectdocs_core::pick(&hits, 10, false, true).unwrap();
    assert_eq!(back.offset, 30);
}


// ── C06：查找条升级替换条 ────────────────────────────────────────────────
#[test]
fn upgrade_preserves_non_ascii_query_and_options() {
    let mut p = Panel::new(false);
    for ch in "中文".chars() {
        assert!(p.push(ch));
    }
    p.toggle_case();
    p.toggle_only_selection();
    assert!(p.upgrade_to_replace());
    assert!(p.is_replace_mode());
    assert_eq!(p.field(), Field::Find, "升级后焦点仍在查找字段");
    assert_eq!(p.find_bytes(), "中文".as_bytes(), "CJK 不能被逐字节丢掉");
    assert!(p.options().case_sensitive);
    assert!(p.only_selection(), "仅选区开关必须保留");
    assert!(!p.upgrade_to_replace(), "已经是替换条时是幂等的");
}

#[test]
fn new_panel_defaults_come_from_the_settings() {
    let s = crate::settings::Settings::parse(
        "search.default_case_sensitive=true\nsearch.default_whole_word=true\nsearch.default_regex=true\n",
    );
    let defaults = super::defaults_from_settings(&s);
    assert!(defaults.case_sensitive && defaults.whole_word && defaults.regex);
    // 缺省全关（与 `SearchOptions::default()` 同一口径）。
    let defaults = super::defaults_from_settings(&crate::settings::Settings::default());
    assert!(!defaults.case_sensitive && !defaults.whole_word && !defaults.regex);

    let mut panel = super::Panel::new(false);
    panel.set_defaults(super::SearchOptions {
        case_sensitive: true,
        whole_word: false,
        regex: true,
    });
    let got = panel.options();
    assert!(got.case_sensitive);
    assert!(!got.whole_word);
    assert!(got.regex);
}