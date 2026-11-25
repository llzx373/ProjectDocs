//! 正则引擎的单元测试：解析优先级、UTF-8 口径、锚点/词边界、捕获组与错误位置。
//!
//! # 判据的写法
//!
//! 每条测试都直接写出**期望的字节区间**，而不是「找到了就绿」。搜索层最后要的是
//! 偏移与长度；偏移错一位的引擎比一个「找不到」的引擎更难查。

use super::*;

fn ctx(hay: &[u8]) -> Context<'_> {
    Context::new(hay, 0, hay.len() as u64, None, None, None)
}

fn find(re: &str, hay: &str) -> Option<(usize, usize)> {
    let r = Regex::new(re.as_bytes(), true).unwrap();
    let h = hay.as_bytes();
    r.find_from(h, 0, &ctx(h)).map(|m| (m.start, m.end))
}

fn find_ci(re: &str, hay: &str) -> Option<(usize, usize)> {
    let r = Regex::new(re.as_bytes(), false).unwrap();
    let folded: Vec<u8> = hay.bytes().map(|b| b.to_ascii_lowercase()).collect();
    let c = Context::new(&folded, 0, folded.len() as u64, None, None, None);
    r.find_from(&folded, 0, &c).map(|m| (m.start, m.end))
}

fn caps(re: &str, hay: &str) -> Vec<Option<(usize, usize)>> {
    let r = Regex::new(re.as_bytes(), true).unwrap();
    let h = hay.as_bytes();
    let m = r.find_from(h, 0, &ctx(h)).expect("应当有匹配");
    let groups = r.slots() / 2;
    (0..groups)
        .map(|i| {
            let a = m.caps.get(2 * i).copied().flatten()?;
            let b = m.caps.get(2 * i + 1).copied().flatten()?;
            Some((a, b))
        })
        .collect()
}

fn err_at(re: &[u8]) -> usize {
    Regex::new(re, true).map(|_| ()).unwrap_err().at
}

// ── 字面量与短路前缀 ──────────────────────────────────────────────────────

#[test]
fn literal_and_prefix() {
    let r = Regex::new(b"foo", true).unwrap();
    assert_eq!(r.prefix(), b"foo");
    assert_eq!(find("foo", "xxfooyy"), Some((2, 5)));
    assert_eq!(find("foo", "xxxx"), None);
}

#[test]
fn a_multi_byte_literal_matches_its_exact_bytes() {
    assert_eq!(find("中文", "a中文b"), Some((1, 7)));
}

#[test]
fn prefix_extraction_is_a_real_prefix_not_a_substring() {
    // `a{2}foo` 的必须前缀是 `a`，不是 `afoo` —— 后者会从第 1 个字节开始找，
    // 而真正的匹配从第 0 个字节开始；把「必须出现在开头」错当成「必须出现在中间」
    // 会让这条测试红（`find_from` 只在前缀出现的位置跑 VM）。
    assert_eq!(find("a{2}foo", "aafoo"), Some((0, 5)));
    assert_eq!(find("(ab)+c", "ababc"), Some((0, 5)));
}

// ── `.` 与 UTF-8 ─────────────────────────────────────────────────────────

#[test]
fn dot_matches_one_whole_utf8_character() {
    assert_eq!(find(".", "中文a"), Some((0, 3)), "`.` 必须吃下整个「中」");
    assert_eq!(find("..", "中文"), Some((0, 6)));
    assert_eq!(find("中.", "中文a"), Some((0, 6)));
    assert_eq!(find(".", "a中"), Some((0, 1)));
    assert_eq!(find(".", "😀"), Some((0, 4)));
}

#[test]
fn dot_does_not_match_a_newline() {
    assert_eq!(find(".", "\n"), None);
    assert_eq!(find("a.c", "a\nc"), None);
    assert_eq!(find("a.c", "abc"), Some((0, 3)));
}

#[test]
fn dot_matches_an_invalid_single_byte() {
    let r = Regex::new(b".", true).unwrap();
    let hay = [0xFFu8];
    let c = Context::new(&hay, 0, 1, None, None, None);
    assert_eq!(r.find_from(&hay, 0, &c).map(|m| (m.start, m.end)), Some((0, 1)));
}

// ── 字符类 ────────────────────────────────────────────────────────────────

#[test]
fn ascii_classes_and_ranges() {
    assert_eq!(find("[a-c]+", "xxabcxx"), Some((2, 5)));
    assert_eq!(find("[0-9]+", "ab123cd"), Some((2, 5)));
    assert_eq!(find(r"[\d]+", "ab123cd"), Some((2, 5)));
    assert_eq!(find(r"[\w]+", "a_b"), Some((0, 1)), "`_` 不是词字符");
    assert_eq!(find("[-a]+", "--aa"), Some((0, 4)));
    assert_eq!(find("[a-]+", "a--b"), Some((0, 3)));
}

#[test]
fn a_negated_class_matches_one_whole_utf8_character() {
    assert_eq!(find("[^a]+", "aaabbb"), Some((3, 6)));
    assert_eq!(find("[^a]", "a中"), Some((1, 4)), "取反类不能把汉字拆开");
}

#[test]
fn class_escapes_inside_brackets_are_merged() {
    assert_eq!(find(r"[a\d]+", "xxa1b"), Some((2, 4)));
    assert_eq!(find(r"[\s]+", "a \t b"), Some((1, 4)));
}

#[test]
fn non_ascii_class_members_are_a_clear_error() {
    let e = Regex::new("[中]".as_bytes(), true).unwrap_err();
    assert_eq!(e.at, 1, "位置应指向「中」的第一个字节");
    assert!(e.message.contains("ASCII"));
}

// ── 量词与优先级 ──────────────────────────────────────────────────────────

#[test]
fn greedy_and_lazy_quantifiers() {
    assert_eq!(find("ab*c", "abbbc"), Some((0, 5)));
    assert_eq!(find("ab*c", "ac"), Some((0, 2)));
    assert_eq!(find("ab+", "abbb"), Some((0, 4)));
    assert_eq!(find("ab+?", "abbb"), Some((0, 2)));
    assert_eq!(find("a{2}", "aaa"), Some((0, 2)));
    assert_eq!(find("a{2,3}", "aaaa"), Some((0, 3)));
    assert_eq!(find("a{2,3}?", "aaaa"), Some((0, 2)));
    assert_eq!(find("a{2,}", "aaaa"), Some((0, 4)));
}

#[test]
fn alternation_is_leftmost_first() {
    assert_eq!(find("ab|a", "ab"), Some((0, 2)), "左侧分支优先");
    assert_eq!(find("a|ab", "ab"), Some((0, 1)), "RE2 的 leftmost-first");
    assert_eq!(find("(?:foo|bar)baz", "barbaz"), Some((0, 6)));
}

#[test]
fn groups_and_captures() {
    assert_eq!(
        caps("(a+)(b+)", "aaabbb"),
        vec![Some((0, 6)), Some((0, 3)), Some((3, 6))]
    );
    assert_eq!(
        caps("(a)(b)?", "a"),
        vec![Some((0, 1)), Some((0, 1)), None]
    );
    assert_eq!(
        caps("(?:x)(y)", "xy"),
        vec![Some((0, 2)), Some((1, 2))]
    );
}

// ── 锚点与词边界 ──────────────────────────────────────────────────────────

#[test]
fn line_anchors_across_lf_crlf_and_cr() {
    assert_eq!(find("^foo", "x\nfoo\nbar"), Some((2, 5)));
    assert_eq!(find("bar$", "x\nfoo\nbar"), Some((6, 9)));
    assert_eq!(find("^foo", "x\r\nfoo"), Some((3, 6)));
    assert_eq!(find("^foo", "x\rfoo"), Some((2, 5)));
}

#[test]
fn document_anchors() {
    assert_eq!(find(r"\Afoo", "foobar"), Some((0, 3)));
    assert_eq!(find(r"\Afoo", "xfoo"), None);
    assert_eq!(find(r"bar\z", "foobar"), Some((3, 6)));
    assert_eq!(find(r"bar\z", "barx"), None);
}

#[test]
fn word_boundaries_use_the_same_definition_as_the_plain_search() {
    assert_eq!(find(r"\bfoo\b", "a foo b"), Some((2, 5)));
    assert_eq!(find(r"\bfoo\b", "afoo"), None);
    assert_eq!(find(r"\bfoo\b", "foo_bar"), Some((0, 3)), "`_` 是边界");
    assert_eq!(find(r"\Boo", "foo"), Some((1, 3)));
}

#[test]
fn anchors_at_window_edges_use_the_context() {
    // 窗口从「一行的中间」开始：`^foo` 不成立。
    let hay = b"foo";
    let c = Context::new(hay, 10, 100, Some(b'x'), Some(b'\n'), Some(b'z'));
    let r = Regex::new(b"^foo", true).unwrap();
    assert_eq!(r.find_from(hay, 0, &c), None);

    // 窗口前一个字节是 `\n`：行首成立；`\A` 仍不成立（文档不是从这里开始）。
    let c = Context::new(hay, 10, 100, Some(b'\n'), Some(b'\n'), Some(b'z'));
    assert_eq!(
        r.find_from(hay, 0, &c).map(|m| (m.start, m.end)),
        Some((0, 3))
    );
    let a = Regex::new(br"\Afoo", true).unwrap();
    assert_eq!(a.find_from(hay, 0, &c), None);
}

// ── 大小写不敏感 ──────────────────────────────────────────────────────────

#[test]
fn case_insensitive_folds_ascii_only() {
    assert_eq!(find_ci("foo", "xFOOy"), Some((1, 4)));
    assert_eq!(find_ci("[a-z]+", "ABC"), Some((0, 3)));
    assert_eq!(find_ci("中", "中"), Some((0, 3)));
    // 非 ASCII 不做折叠：`Ä` 与 `ä` 不相等（字节口径）。
    assert_eq!(find_ci("ä", "Ä"), None);
}

#[test]
fn case_insensitive_negated_class_excludes_both_cases() {
    assert_eq!(find_ci("[^a]", "A"), None);
    assert_eq!(find_ci("[^a]", "B"), Some((0, 1)));
}

// ── 错误位置 ──────────────────────────────────────────────────────────────

#[test]
fn syntax_errors_carry_the_byte_position() {
    assert_eq!(err_at(b"(abc"), 0, "未闭合的分组");
    assert_eq!(err_at(b"abc)"), 3, "多余的右括号");
    assert_eq!(err_at(b"[abc"), 0, "未闭合的字符类");
    assert_eq!(err_at(b"*a"), 0, "量词前面没有内容");
    assert_eq!(err_at(b"a**"), 2, "量词连用");
    assert_eq!(err_at(b"a{2,1}"), 1, "量词右界小于左界");
    assert_eq!(err_at(b"\\1"), 0, "反向引用");
    assert_eq!(err_at(b"(?=a)"), 0, "环视");
    assert_eq!(err_at(b"\\p{L}"), 0, "Unicode 属性类");
    assert_eq!(err_at(b"abc\\"), 3, "反斜杠结尾");
    assert_eq!(err_at(b"\\xZZ"), 0, "非法十六进制");
}

#[test]
fn empty_matching_patterns_are_rejected_with_a_reason() {
    for re in ["a*", "a?", "a{0,2}", "^", "$", "^$", r"\b", "a|"] {
        let e = Regex::new(re.as_bytes(), true).unwrap_err();
        assert!(
            e.message.contains("空串"),
            "`{re}` 应报「能匹配空串」，实际：{}",
            e.message
        );
    }
}

#[test]
fn a_pattern_that_only_looks_nullable_is_fine() {
    // `^a` / `a$` / `\ba` 都有断言，但必须消费一个字节。
    for re in ["^a", "a$", r"\ba", r"\Aa", r"a\z"] {
        assert!(Regex::new(re.as_bytes(), true).is_ok(), "`{re}` 应当可用");
    }
}

// ── 程序规模 ──────────────────────────────────────────────────────────────

#[test]
fn a_huge_repetition_is_refused_instead_of_blowing_up() {
    let e = Regex::new(b"a{100000}", true).unwrap_err();
    assert!(e.message.contains("上界"));
}

#[test]
fn nested_repetition_is_refused() {
    let e = Regex::new(b"a**", true).unwrap_err();
    assert!(e.message.contains("连用"));
}

#[test]
fn required_literals_let_a_window_skip_without_running_the_vm() {
    // `a.*@` 的必需字节是 a 与 @；没有 @ 的窗口一个 VM 步骤都不用跑。
    let r = Regex::new(b"a.*@", true).unwrap();
    let hay = b"aaaaaaaaaaaaaaaa";
    assert!(r.find_from(hay, 0, &ctx(hay)).is_none());
    let hay = b"aa@aa";
    let m = r.find_from(hay, 0, &ctx(hay)).unwrap();
    assert_eq!((m.start, m.end), (0, 3), "贪婪 `.*` 退到最后一个 @");
}

#[test]
fn the_no_capture_fast_path_agrees_with_the_capture_path() {
    let simple = Regex::new(b"a+", true).unwrap();
    let caps = Regex::new(b"(a+)", true).unwrap();
    let hay = b"baaaac";
    let a = simple.find_from(hay, 0, &ctx(hay)).unwrap();
    let b = caps.find_from(hay, 0, &ctx(hay)).unwrap();
    assert_eq!((a.start, a.end), (b.start, b.end));
    assert_eq!(a.caps, vec![Some(1), Some(5)]);
    assert_eq!(b.caps.len(), 4, "捕获组版本多两个槽");
}

// ── 边界 ──────────────────────────────────────────────────────────────────

#[test]
fn start_positions_after_from_are_respected() {
    let r = Regex::new(b"foo", true).unwrap();
    let hay = b"foo foo";
    let c = ctx(hay);
    assert_eq!(
        r.find_from(hay, 1, &c).map(|m| (m.start, m.end)),
        Some((4, 7))
    );
}

#[test]
fn a_match_must_not_end_in_the_middle_of_a_character() {
    // `重` 是 E9 87 8D。`.+` 在「重」上匹配整个字符；如果哪条分支只吃了
    // 前两个字节，`Context::is_boundary` 会拒绝它。
    let r = Regex::new(".+".as_bytes(), true).unwrap();
    let hay = "重".as_bytes();
    let c = ctx(hay);
    let m = r.find_from(hay, 0, &c).expect("应当匹配");
    assert_eq!((m.start, m.end), (0, 3));
    assert!(c.is_boundary(m.end));
}
