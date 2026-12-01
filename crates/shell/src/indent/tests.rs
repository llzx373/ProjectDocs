//! 缩进策略的单测（FR-2.6 前半：`Tab` 插入 + `Tab`/空格切换）。
//!
//! 这一组**不碰 `Document`、不碰 `HWND`** —— 它们断言的正是「按语言判定什么」
//! 与「到底要写哪几个字节」。理由见模块文档：`Tab` 上一版之所以按下去没有反应，
//! 是因为没有人能在一个纯函数上把「应该写什么」断言下来。
//!
//! | 组 | 钉住的性质 |
//! |---|---|
//! | 语言判定 | Makefile 用真 `\t`；大括号语系与其余文本用 4 空格 |
//! | 配置覆盖 | 三态 `use_spaces` 能压过语言判定，`None` 不压 |
//! | 插入 | 空选区的字节与光标落点 |
//! | 替换 | 有选区时替换选区（与其余编辑路径同一语义） |
//! | 反缩进 | 剪一级、只剪行首、最多一级、不越过缩进、光标不右飘 |
//! | 环境变量解析 | 六种写法 + 非法值回退 |

use super::*;
use crate::caret::Caret;

fn caret_at(offset: u64) -> Caret {
    Caret::at(offset)
}

fn sel(anchor: u64, head: u64) -> Caret {
    Caret {
        anchor,
        head,
        goal: None,
    }
}

// ── 语言判定 ────────────────────────────────────────────────────────────

#[test]
fn makefile_uses_a_real_tab_because_make_requires_it() {
    // 这不是风格：写空格的话 `make` 报 `missing separator` 直接失败。
    let s = IndentStyle::for_lang(Lang::Makefile);
    assert!(s.tabs, "Makefile 必须用真 Tab");
    assert_eq!(s.unit(), b"\t".to_vec());
}

#[test]
fn brace_languages_and_code_use_four_spaces() {
    // C/C++/Rust/Go/C#/Java/JS/TS 是一族；缺省宽度 4、用空格。
    for lang in [
        Lang::Rust,
        Lang::C,
        Lang::Cpp,
        Lang::CSharp,
        Lang::Java,
        Lang::JavaScript,
        Lang::TypeScript,
        Lang::Jsx,
        Lang::Go,
        Lang::Kotlin,
        Lang::Zig,
    ] {
        let s = IndentStyle::for_lang(lang);
        assert!(!s.tabs, "{lang:?} 应当用空格");
        assert_eq!(s.unit(), b"    ".to_vec(), "{lang:?} 应当是 4 个空格");
    }
}

#[test]
fn other_text_falls_back_to_four_spaces() {
    // Python 用真 Tab 做缩进会被解释器直接拒绝（TabError），所以兜底必须是空格。
    for lang in [
        Lang::PlainText,
        Lang::Markdown,
        Lang::Python,
        Lang::Yaml,
        Lang::Ini,
        Lang::Sql,
    ] {
        let s = IndentStyle::for_lang(lang);
        assert!(!s.tabs, "{lang:?} 的兜底必须是空格");
        assert_eq!(s.unit(), vec![b' '; 4]);
    }
}

#[test]
fn indent_width_matches_the_renderer_so_both_kinds_look_alike() {
    // 排版层按 `TAB_WIDTH` 推进制表位；插进去的空格数必须与它一致，
    // 否则「4 空格缩进」在屏幕上会比同深度的「真 Tab」浅一截。
    assert_eq!(DEFAULT_WIDTH, projectdocs_text::TAB_WIDTH);
    assert_eq!(IndentStyle::for_lang(Lang::Rust).width, DEFAULT_WIDTH);
}

// ── 配置覆盖（三态）─────────────────────────────────────────────────────

#[test]
fn user_preference_overrides_the_language_rule() {
    // `Some(true)` = 强制空格：Makefile 也不例外。
    assert!(!IndentStyle::resolve(Lang::Makefile, Some(true), None).tabs);
    // `Some(false)` = 强制真 Tab：Rust 也不例外。
    assert!(IndentStyle::resolve(Lang::Rust, Some(false), None).tabs);
    // 宽度独立生效（两个开关互不带累）。
    let s = IndentStyle::resolve(Lang::Rust, None, Some(2));
    assert!(!s.tabs);
    assert_eq!(s.unit(), b"  ".to_vec());
}

#[test]
fn no_preference_means_the_language_decides() {
    // `None` 必须**不**压过语言判定 —— 否则缺省值是 `false` 时 Makefile 就全错了。
    assert!(IndentStyle::resolve(Lang::Makefile, None, None).tabs);
    assert!(!IndentStyle::resolve(Lang::Rust, None, None).tabs);
    assert_eq!(
        IndentStyle::resolve(Lang::Rust, None, Some(8)).unit(),
        vec![b' '; 8]
    );
}

// ── 插入 ────────────────────────────────────────────────────────────────

#[test]
fn tab_with_spaces_inserts_width_spaces_and_leaves_the_caret_after_them() {
    let s = IndentStyle {
        tabs: false,
        width: 4,
    };
    let e = body_tab(caret_at(10), s);
    assert_eq!(e.start, 10, "空选区 = 在光标处纯插入");
    assert_eq!(e.end, 10);
    assert_eq!(e.bytes, b"    ".to_vec(), "四个空格，不是 \\t");
    assert_eq!(e.caret, 14, "光标落到插进去的这段之后");
}

#[test]
fn tab_with_tabs_inserts_one_byte() {
    let e = body_tab(caret_at(0), IndentStyle::for_lang(Lang::Makefile));
    assert_eq!(e.bytes, b"\t".to_vec());
    assert_eq!(e.caret, 1);
}

#[test]
fn tab_with_a_selection_replaces_it_like_every_other_edit() {
    // 选中再按 Tab = 覆盖，与 `Editor::insert` 同一条语义（选中再打字 = 覆盖）。
    let e = body_tab(sel(3, 9), IndentStyle::for_lang(Lang::Rust));
    assert_eq!((e.start, e.end), (3, 9), "替换整个选区");
    assert_eq!(e.bytes, b"    ".to_vec());
    assert_eq!(e.caret, 7);
    // 反方向选（`head` 在左）也必须给出同一个区间。
    let e2 = body_tab(sel(9, 3), IndentStyle::for_lang(Lang::Rust));
    assert_eq!((e2.start, e2.end), (3, 9), "选区不分方向");
}

// ── 反缩进 ──────────────────────────────────────────────────────────────

#[test]
fn shift_tab_cuts_exactly_one_level_from_the_line_head() {
    let s = IndentStyle {
        tabs: false,
        width: 4,
    };
    // 8 个空格的缩进，光标在行内第 2 个字符处（行首偏移 100）。
    let e = body_shift_tab(caret_at(110), 100, b"        foo", s).expect("有缩进可剪");
    assert_eq!((e.start, e.end), (100, 104), "只剪一级（4 个字节）");
    assert!(e.bytes.is_empty(), "反缩进是纯删除");
    assert_eq!(e.caret, 106, "光标整体左移一级");
}

#[test]
fn shift_tab_on_a_tab_indented_line_deletes_one_byte() {
    let e = body_shift_tab(caret_at(55), 54, b"\tfoo", IndentStyle::for_lang(Lang::Makefile))
        .expect("有 Tab 可剪");
    assert_eq!((e.start, e.end), (54, 55), "真 Tab 只占 1 个字节");
    assert_eq!(e.caret, 54);
}

#[test]
fn shift_tab_never_eats_past_the_indent_into_the_text() {
    // 这一行只有 2 个空格，而一级是 4 —— 只能剪掉那 2 个。
    // 不夹 `min` 的版本会删到 `fo` 里，那是真的数据损坏。
    let s = IndentStyle {
        tabs: false,
        width: 4,
    };
    let e = body_shift_tab(caret_at(12), 10, b"  foo", s).expect("有缩进可剪");
    assert_eq!((e.start, e.end), (10, 12), "不能越过缩进 2 个字节");
    assert_eq!(e.caret, 10);
}

#[test]
fn shift_tab_on_an_unindented_line_is_a_no_op() {
    // 顶格行：没有可剪的缩进 → `None`（不是「被拒绝」，与文档首退格同一类局面）。
    let s = IndentStyle::for_lang(Lang::Rust);
    assert_eq!(body_shift_tab(caret_at(3), 3, b"foo", s), None);
    assert_eq!(body_shift_tab(caret_at(3), 3, b"", s), None, "空行也一样");
}

#[test]
fn shift_tab_does_not_touch_spaces_in_the_middle_of_the_line() {
    // 行首没有空白，行中间有 —— 反缩进不该动它（那不是「行首缩进」）。
    let s = IndentStyle::for_lang(Lang::Rust);
    assert_eq!(body_shift_tab(caret_at(20), 10, b"foo    bar", s), None);
}

#[test]
fn shift_tab_pulls_a_caret_inside_the_indent_back_to_the_line_head() {
    // 光标在缩进里第 3 个字节（行首 + 2）：剪掉 4 个空格之后它必须落到**新行首**，
    // 而不是「同一个偏移减 4」变成行首前 2 个字节（会右飘进正文）。
    let s = IndentStyle {
        tabs: false,
        width: 4,
    };
    let e = body_shift_tab(caret_at(102), 100, b"        x", s).expect("有缩进可剪");
    assert_eq!(e.caret, 100, "落在新行首");
}

#[test]
fn shift_tab_keeps_a_selection_collapsed_to_the_line_head_at_worst() {
    // 选区整体在缩进里：两头都夹到新行首 → 退化成零宽选区（不留负区间）。
    let s = IndentStyle {
        tabs: false,
        width: 4,
    };
    let e = body_shift_tab(sel(101, 103), 100, b"        x", s).expect("有缩进可剪");
    assert_eq!(e.caret, 100);
}

// ── 环境变量解析 ────────────────────────────────────────────────────────

#[test]
fn use_spaces_accepts_the_natural_spellings() {
    for v in ["1", "true", "TRUE", " yes ", "spaces", "Space"] {
        assert_eq!(parse_bool(v), Some(true), "v={v:?} 应当表示「用空格」");
    }
    for v in ["0", "false", "False", "no", "tabs", "tab"] {
        assert_eq!(parse_bool(v), Some(false), "v={v:?} 应当表示「用真 Tab」");
    }
}

#[test]
fn unknown_use_spaces_value_falls_back_to_the_language_rule() {
    // 写错时回退到「按语言判」（`None`），而不是猜一个方向。
    for v in ["", "maybe", "2", "sp ac es"] {
        assert_eq!(parse_bool(v), None, "v={v:?} 应当被当作没设");
    }
}

#[test]
fn max_width_is_a_sane_upper_bound() {
    // 17 个空格的缩进已经比本项目任何一屏的行首都长；再大只可能是把列宽
    // 当成了缩进宽度（`PDC_TAB_WIDTH` 的取值检查用它）。
    assert_eq!(MAX_WIDTH, 16);
    assert!(MAX_WIDTH > DEFAULT_WIDTH);
}


#[test]
fn settings_file_is_used_and_explicit_environment_wins() {
    let file = crate::settings::Settings::parse("indent.style=tabs\nindent.width=8\n");
    let from_file = Prefs {
        use_spaces: None,
        width: None,
    }
    .with_file(&file);
    assert_eq!(from_file.use_spaces, Some(false));
    assert_eq!(from_file.width, Some(8));

    let from_env = Prefs {
        use_spaces: Some(true),
        width: Some(2),
    }
    .with_file(&file);
    assert_eq!(from_env.use_spaces, Some(true));
    assert_eq!(from_env.width, Some(2));
}
