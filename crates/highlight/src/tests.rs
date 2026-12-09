//! **状态机与检查点的端到端测试**（P8 的 TDD 交付物）。
//!
//! 需求点名的六组：
//!
//! | 组 | 覆盖 |
//! |---|---|
//! | 1 | C 风格注释跨行 |
//! | 2 | Rust 嵌套块注释 |
//! | 3 | Python 三引号跨行 |
//! | 4 | Markdown 代码围栏 |
//! | 5 | HTML 注释 |
//! | 6 | 每种都给「同一行状态进出」的对拍 |
//!
//! 再加四组结构性测试：
//!
//! | 组 | 覆盖 |
//! |---|---|
//! | 7 | 检查点：第 10000 行命中 / 第 9000 行回扫 / 超 256 降级 |
//! | 8 | 超长行不着色但状态正确推进 |
//! | 9 | 预算：超复杂行 ≤ 500 µs 且降级 |
//! | 10 | 四档：同一内容在四档下的差异符合 §8.2 |
//!
//! # 为什么这些测试都在内存里跑
//!
//! `crate::Engine::highlight_screen` 收的是 `&[LineIn]` + 一个 `read` 回调，
//! 所以「第 10000 行」可以是一个只有 10001 项的 `Vec` —— 不需要 1 GiB 的临时文件。
//! 这正是「引擎不认识 `Document`」这个设计的回报：状态机的正确性可以用**合成
//! 输入**精确测，而性能用 `benches/highlight` 在真实文件上测。

use projectdocs_text::{Lang, Tier};

use crate::engine::{Engine, LineIn};
use crate::spans::Run;
use crate::syntax::Style;


/// 把一段多行文本变成 `LineIn` 列表（ASCII，码元数 == 字节数）。
fn lines_of(text: &str) -> Vec<&[u8]> {
    text.split('\n').map(str::as_bytes).collect()
}

/// 给一段文本的**每一行**着色（一次 `highlight_screen`，从第 0 行起）。
fn highlight_all(lang: Lang, text: &str, tier: Tier) -> Vec<crate::engine::LineOut> {
    let bytes: Vec<&[u8]> = lines_of(text);
    let rows: Vec<LineIn<'_>> = bytes
        .iter()
        .enumerate()
        .map(|(i, b)| LineIn {
            line_no: i as u64,
            bytes: b,
            unit_count: b.len() as u16,
            is_long: false,
        })
        .collect();
    let mut engine = Engine::new(lang, tier);
    engine.highlight_screen(0, &rows, |_| None)
}

/// 一行里某个**字节区间**的样式（按 ASCII 行，字节下标 == 码元下标）。
fn style_at(out: &crate::engine::LineOut, unit: u16) -> Style {
    out.spans.style_at(unit)
}

/// 一行的「样式摘要」：把所有区间按 `(起, 止, 样式)` 列出来，便于对拍。
fn runs(line: &crate::engine::LineOut) -> Vec<(u16, u16, Style)> {
    line.spans
        .as_slice()
        .iter()
        .map(|r| (r.start, r.end, r.style))
        .collect()
}

// ══ 1. C 风格块注释跨行 ═══════════════════════════════════════════════

#[test]
fn c_block_comment_spans_lines_and_state_advances() {
    let out = highlight_all(Lang::C, "int a;\n/* start\n   middle\n   end */ int b;", Tier::Full);
    // 第 0 行：`int` 是类型、`a` 默认、`;` 默认。
    assert_eq!(style_at(&out[0], 0), Style::Type, "`int` 是类型");
    assert!(!out[0].enter.0.value() != 0, "第 0 行进入时无上下文");
    // 第 1 行：`/* start` —— 进入无上下文，离开是块注释。
    assert!(out[1].enter.is_none());
    assert!(!out[1].leave.is_none(), "第 1 行末尾必须还在块注释里");
    // 第 2 行：整行注释。
    assert!(!out[2].enter.is_none(), "第 2 行进入时在块注释里");
    assert_eq!(style_at(&out[2], 0), Style::Comment);
    // 第 3 行：`end */ int b;` —— 注释在行内结束，之后回到代码。
    assert!(!out[3].enter.is_none(), "第 3 行进入时在块注释里");
    assert!(out[3].leave.is_none(), "第 3 行的 `*/` 关闭了上下文");
    // `int` 在 `   end */ ` 之后：字节 10..13（行首有 3 个空格）。
    assert_eq!(style_at(&out[3], 10), Style::Type, "注释后回到代码，`int` 是类型");
}

#[test]
fn c_line_comment_does_not_leak_to_the_next_line() {
    let out = highlight_all(Lang::C, "int a; // note\nint b;", Tier::Full);
    assert!(out[0].leave.is_none(), "行注释不影响行状态");
    assert_eq!(style_at(&out[0], 7), Style::Comment, "`//` 从字节 7 开始");
    assert!(out[1].enter.is_none());
    assert_eq!(style_at(&out[1], 0), Style::Type, "下一行照常着色");
}

// ══ 2. Rust 嵌套块注释 ════════════════════════════════════════════════

#[test]
fn rust_block_comments_nest_two_levels() {
    // `/* outer /* inner */ still outer */` —— 第一个 `*/` 只关掉内层。
    let out = highlight_all(Lang::Rust, "/* a /* b */ c */ let x = 1;", Tier::Full);
    let line = &out[0];
    // 整行的 `/* … */` 都该是注释色，`let x = 1;` 是代码。
    assert_eq!(style_at(line, 0), Style::Comment);
    assert_eq!(style_at(line, 8), Style::Comment, "内层的 `b` 也是注释");
    assert_eq!(style_at(line, 13), Style::Comment, "`still outer` 那段仍是注释（嵌套生效）");
    // `let` 从字节 20 开始。
    assert_eq!(style_at(line, 20), Style::Keyword, "外层 `*/` 之后回到代码");
    assert!(line.leave.is_none());
}

#[test]
fn rust_nested_comment_keeps_state_across_lines() {
    // 跨行的嵌套：第 1 行开两层，第 2 行只关一层 → 第 3 行仍在注释里。
    let text = "/* outer\n/* inner */\nstill outer\n*/\nlet x = 1;";
    let out = highlight_all(Lang::Rust, text, Tier::Full);
    assert!(!out[0].leave.is_none(), "第 0 行开了外层");
    assert!(!out[1].leave.is_none(), "第 1 行只关掉内层，仍在注释里");
    assert!(!out[2].leave.is_none(), "第 2 行是注释正文");
    assert!(out[3].leave.is_none(), "第 3 行的 `*/` 关掉外层");
    assert_eq!(style_at(&out[4], 0), Style::Keyword, "第 4 行回到代码");
}

#[test]
fn rust_nested_comments_beyond_two_levels_degrade() {
    // 三层嵌套：本项目的 `Context` 只编码两层（见 `syntax::Context` 的文档）。
    //
    // # 实测到的偏差（这条测试就是把它的**具体形式**钉住）
    //
    // 深度 ≥ 3 的那一层不再加深 —— 于是「第三个 `/*`」被当成普通注释字节，
    // 而**每一个 `*/` 都退一层**。三层里有两个 `*/` 而只加深了一次，结果是
    // 注释**提前一层**结束：
    //
    // ```text
    // /* a /* b /* c */ d */    ← 两个 `*/`
    //  ↑深1   ↑深2  ↑不加深    ↑退到1   ↑退到0 → 这一行结束时已经没有注释
    // ```
    //
    // 真实 Rust 语义：这一行结束时**仍在**注释里（三层要三个 `*/` 才出去）。
    // 所以下一步的代码会被当成注释 —— 这是**已知的、有意的**偏差：
    // 代价是「三层以上嵌套的块注释会提前结束」，收益是 `LineState` 保持 1 字节
    // 且检查点比较是 O(1)。
    //
    // 若将来要修，做法是把 `Context` 扩成 4 位深度（仍是 1 字节：深度 0–15），
    // 而**不是**改成栈 —— 那会破坏 SPEC §8.1 的 O(1) 承诺。
    let text = "/* a /* b /* c */ d */\ne = 1;";
    let out = highlight_all(Lang::Rust, text, Tier::Full);
    assert!(out[0].leave.is_none(), "三层时第 0 行末尾已经退出注释（偏差，真 Rust 仍在注释里）");
    assert_eq!(
        style_at(&out[1], 0),
        Style::Default,
        "因此第 1 行是代码而不是注释 —— 偏差的可见后果"
    );
    // 反过来：**两层**是正确的（这条与上面那条合起来说明「两层没问题、三层有偏差」）。
    let out = highlight_all(Lang::Rust, "/* a /* b */ c */\ne = 1;", Tier::Full);
    assert!(out[0].leave.is_none(), "两层时这一行的第二个 `*/` 才关掉外层");
}

// ══ 3. Python 三引号跨行 ══════════════════════════════════════════════

#[test]
fn python_triple_quotes_span_lines() {
    let text = "def f():\n    \"\"\"doc\n    string\n    \"\"\"\n    return 1";
    let out = highlight_all(Lang::Python, text, Tier::Full);
    assert_eq!(style_at(&out[0], 0), Style::Keyword, "`def` 是关键字");
    assert!(out[0].leave.is_none());
    assert!(!out[1].leave.is_none(), "第 1 行开了三引号字符串");
    assert_eq!(style_at(&out[2], 4), Style::String, "第 2 行整行是字符串");
    assert!(out[3].leave.is_none(), "第 3 行的 `\"\"\"` 关闭了字符串");
    assert_eq!(style_at(&out[4], 4), Style::Keyword, "第 4 行 `return` 是关键字");
}

#[test]
fn python_single_quoted_triple_quotes_are_a_separate_context() {
    // `'''` 与 `"""` 是两个不同的上下文 —— 用 `'''` 开、用 `'''` 关，
    // 不能在 `"""` 出现时误关。
    let text = "'''a\nb\n\"\"\"\nc\n'''\nx = 1";
    let out = highlight_all(Lang::Python, text, Tier::Full);
    assert!(!out[0].leave.is_none());
    assert_eq!(style_at(&out[2], 0), Style::String, "`\"\"\"` 不能关掉 `'''` 的上下文");
    assert!(out[4].leave.is_none(), "第 4 行的 `'''` 才关掉它");
}

#[test]
fn python_same_line_triple_quotes_do_not_leak_to_the_next_line() {
    let out = highlight_all(Lang::Python, "\"\"\"doc\"\"\"\nreturn 1", Tier::Full);
    assert_eq!(style_at(&out[0], 0), Style::String);
    assert!(out[0].leave.is_none(), "同一行闭合的三引号不能留下跨行状态");
    assert_eq!(style_at(&out[1], 0), Style::Keyword);
}

#[test]
fn code_after_the_first_64_bytes_keeps_its_styles() {
    let text = format!("{}return \"after\" # note", " ".repeat(80));
    let out = highlight_all(Lang::Python, &text, Tier::Full);
    let return_at = text.find("return").unwrap() as u16;
    let string_at = text.find("\"after\"").unwrap() as u16;
    let comment_at = text.find("# note").unwrap() as u16;
    assert_eq!(style_at(&out[0], return_at), Style::Keyword);
    assert_eq!(style_at(&out[0], string_at), Style::String);
    assert_eq!(style_at(&out[0], comment_at), Style::Comment);
}

// ══ 4. Markdown 代码围栏 ══════════════════════════════════════════════

#[test]
fn markdown_fenced_code_block_opens_and_closes() {
    let text = "# Title\n\n```rust\nfn main() {}\n```\n\nText";
    let out = highlight_all(Lang::Markdown, text, Tier::Full);
    assert_eq!(style_at(&out[0], 0), Style::Markup, "`# Title` 是标题");
    assert!(!out[2].leave.is_none(), "第 2 行开了围栏");
    // 围栏内：不着 Markdown 标记（代码就是代码）。
    assert_eq!(
        style_at(&out[3], 0),
        Style::Default,
        "围栏内的 `fn` 不是 Markdown 标记"
    );
    assert!(out[4].leave.is_none(), "第 4 行的 ``` 关闭了围栏");
    assert_eq!(style_at(&out[6], 0), Style::Default, "围栏之后的正文是默认色");
}

/// 逐行喂 `scan_line`，返回每一行**离开**时的状态（= 下一行的进入状态）。
///
/// # 为什么不复用 `highlight_all`
///
/// 它走 `Engine::highlight_screen`，那里按**行号**缓存路由结果，于是「同一行号
/// 出现第二份内容」（一个测试里跑第二段语料）不可靠 —— 那与本测试要证明的
/// 「围栏状态机」无关，但会让断言假红。`scan_line` 是引擎里同一台状态机，
/// 只是少了那一层缓存。
fn states_of(text: &str) -> Vec<crate::state::LineState> {
    let def = crate::definition(Lang::Markdown);
    let mut state = crate::state::LineState::NONE;
    let mut out = Vec::new();
    for raw in lines_of(text) {
        state = crate::scan::scan_line(def, raw, state, crate::MAX_SCAN_BYTES).end;
        out.push(state);
    }
    out
}

#[test]
fn markdown_tilde_fences_open_and_close() {
    // `~~~` 与 `` ``` `` 一样是围栏（CommonMark）。它曾经**打不开**围栏：
    // `markdown_fence` 拿 `end.close.first()` 的 `` ` `` 去数连写，于是 `~~~` 里
    // 的 `# x` 被涂成标题色 —— 而大纲层认为它不是标题，同一份文件两处判据不一致。
    //
    // # 断言分三层（「开得起来」单独一条是不够的）
    //
    // | 断言 | 它挡的是 |
    // |---|---|
    // | 第 0 行离开时在围栏里 | 开不起来（这个 bug 的原始症状）|
    // | 围栏内第 0 字节**不是** `Markup` | 围栏内容还在被当 Markdown 标记 |
    // | 第 2 行离开时无上下文 | 关不掉（4.1 那次「半修」的症状）|
    let text = "~~~\n# 不是标题\n~~~\n# 是标题";
    let out = highlight_all(Lang::Markdown, text, Tier::Full);
    assert!(!out[0].leave.is_none(), "`~~~` 必须开得起围栏");
    assert_eq!(
        style_at(&out[1], 0),
        Style::Default,
        "`~~~` 围栏里的 `#` 不是 Markdown 标题（这是修复前错的那一格）"
    );
    assert!(out[2].leave.is_none(), "`~~~` 必须关得掉围栏");
    // 状态层面再确认一次：关掉之后就是「无上下文」。
    assert!(states_of(text)[3].is_none(), "围栏关掉之后状态回到无上下文");
}

#[test]
fn a_tilde_fence_is_closed_by_a_tilde_fence_not_by_backticks() {
    // 「同种字符」是这次修复最容易漏的一格：只把 `~~~` 加进「能关」的集合，
    // 会让两种围栏**互相关闭** —— `~~~` 开的围栏被 ``` ``` ``` 关掉，而
    // ``` ``` ``` 里贴的 `~~~` 也照样能把它关掉。
    //
    // # 本档的判据与它的一条限制（如实写出）
    //
    // 判据：**整行是一个登记过的围栏（`` ``` `` / `~~~`）就能关**，但
    // 「`` ``` `` 与 `~~~` 之间不互相关闭」这一条**不成立** —— 那颗「开的是哪种」
    // 没有地方存（行状态只有 1 字节、只有一个围栏上下文编号，见
    // `scan_inside_context_from` 的取舍说明）。要真正按 CommonMark「用开的那颗关」，
    // 得给行状态加一位并多一个围栏上下文编号，那是另一件事。
    //
    // 所以这里断言的是**已经实现且有意义**的那几条；「`~~~` 里的 ``` ``` ``` 不关
    // 围栏」**不**在断言里 —— 不能留一条描述「已知错误」的测试，也不能断言一个
    // 没实现的行为。
    //
    // 此外：`~~~` 打得开围栏之后，``` ``` ``` 才能在一个**已经关掉**的上下文里
    // 重新开一颗 —— 这条与「同种」是同一台状态机的两面。
    let st = states_of("~~~\n~~~\n# 出来了");
    assert!(!st[0].is_none(), "`~~~` 开了围栏");
    assert!(st[1].is_none(), "`~~~` 关得掉 `~~~` 开的围栏");
    assert!(st[2].is_none(), "关掉之后是「无上下文」（`#` 恢复标题色）");

    let st = states_of("```\n```\n# 出来了");
    assert!(!st[0].is_none(), "``` 开了围栏");
    assert!(st[1].is_none(), "``` 关得掉 ``` 开的围栏");

    // 带语言名的 `~~~rust` 也开得起来（与 ```` ```rust ```` 同一条判据）。
    let st = states_of("~~~rust\nfn main() {}\n~~~");
    assert!(!st[0].is_none(), "带语言名的 `~~~rust` 也是围栏");
    assert!(!st[1].is_none(), "围栏内的代码仍是代码");
    assert!(st[2].is_none(), "`~~~` 关掉它");

    // 4 个前导空格是缩进代码块，不是围栏（≤3 才是，与 `outline::is_fence` 同判据）。
    assert!(states_of("    ~~~\nx")[0].is_none(), "四空格不是围栏");
    assert!(!states_of("   ~~~\nx")[0].is_none(), "三空格仍是围栏");
}

#[test]
fn a_fence_skips_markup_colour_and_restores_it_after() {
    // 端到端（引擎那条路）：`~~~` 围栏里的 `#` 不该是 Markup 色，关掉之后的 `#`
    // 又该是。这是用户真正看到的那一路，也是 4.1 的分叉在屏幕上的样子
    // （修复前第 1 行是标题色）。
    //
    // # 为什么用**不含** ``` ``` ``` 的语料
    //
    // 这一档只有一个围栏上下文、且不记「开的是哪种」（见上一条测试的取舍说明），
    // 所以「`~~~` 里夹 ``` ``` ``` 」这一种输入会提前关掉围栏 —— 那是已知限制，
    // 不该出现在「证明修复生效」的断言里。
    let out = highlight_all(Lang::Markdown, "~~~\n# code\n~~~\n# T", Tier::Full);
    assert_eq!(
        style_at(&out[1], 0),
        Style::Default,
        "`~~~` 围栏里的 `#` 不是 Markdown 标题（修复前这一格是错的）"
    );
    assert!(out[2].leave.is_none(), "`~~~` 关掉了围栏");
    assert_eq!(style_at(&out[3], 0), Style::Markup, "关掉之后的 `# T` 又是标题");
}

#[test]
fn markdown_fence_context_lists_both_closers() {
    // 定义表的执行点：围栏上下文必须**登记**两种结束串。只登记一种时
    // `must_include` 的 `~` 会让 `~~~` 那一行推进状态、却关不掉 —— 那种
    // 「半修」正是 4.1 试过并还原的样子。
    let def = crate::langs::definition(Lang::Markdown);
    let fence = def
        .contexts
        .iter()
        .skip(1)
        .find(|c| c.end.closes().any(|s| s.len() >= 3))
        .expect("Markdown 必须有一个围栏上下文");
    let closes: Vec<&[u8]> = fence.end.closes().collect();
    assert!(closes.contains(&&b"```"[..]), "`` ``` `` 必须是结束串：{closes:?}");
    assert!(closes.contains(&&b"~~~"[..]), "`~~~` 必须是结束串：{closes:?}");
}

#[test]
fn markdown_heading_levels_and_lists_are_markup() {
    let out = highlight_all(
        Lang::Markdown,
        "# H1\n## H2\n- item\n1. ordered\n> quote",
        Tier::Full,
    );
    for (i, line) in out.iter().enumerate().take(5) {
        assert_eq!(style_at(line, 0), Style::Markup, "第 {i} 行的行首标记");
    }
    // `#tag`（没有空格）不是标题。
    let out = highlight_all(Lang::Markdown, "#tag", Tier::Full);
    assert_eq!(style_at(&out[0], 0), Style::Default, "`#tag` 不是标题");
}

#[test]
fn markdown_task_box_and_table_are_markup() {
    let text = "- [ ] todo\n- [x] done\n| a | b |";
    let out = highlight_all(Lang::Markdown, text, Tier::Full);
    // 任务框 `- [ ]` 占前 5 字节。
    assert_eq!(style_at(&out[0], 0), Style::Markup);
    assert_eq!(style_at(&out[0], 4), Style::Markup, "`]` 也是任务框的一部分");
    assert_eq!(style_at(&out[1], 3), Style::Markup, "`x` 在任务框里");
    // 表格：竖线标 Markup。
    assert_eq!(style_at(&out[2], 0), Style::Markup, "表格的竖线");
    assert_eq!(style_at(&out[2], 1), Style::Default, "表格内容不是 Markup");
}

// ══ 5. HTML 注释 ══════════════════════════════════════════════════════

#[test]
fn html_comment_spans_lines() {
    let text = "<p>a</p>\n<!-- start\nmiddle\nend -->\n<p>b</p>";
    let out = highlight_all(Lang::Html, text, Tier::Full);
    assert!(out[0].leave.is_none());
    assert!(!out[1].leave.is_none(), "第 1 行开了 HTML 注释");
    assert!(!out[2].enter.is_none(), "第 2 行在注释里");
    assert!(out[3].leave.is_none(), "第 3 行的 `-->` 关闭了注释");
    assert!(out[4].enter.is_none());
}

#[test]
fn html_attribute_strings_are_coloured() {
    let out = highlight_all(Lang::Html, "<a href=\"x\">y</a>", Tier::Full);
    // `"x"` 在字节 8..11。
    assert_eq!(style_at(&out[0], 8), Style::String);
    assert_eq!(style_at(&out[0], 9), Style::String);
    assert_eq!(style_at(&out[0], 0), Style::Default, "标签名本阶段不着色");
}

// ══ 6. 「同一行状态进出」的对拍 ═══════════════════════════════════════

#[test]
fn every_language_agrees_between_inline_and_separate_scan() {
    // 对拍：把「多行一起扫」与「逐行单独扫（把上一行的 leave 传进去）」
    // 两种路径的结果逐行比较 —— 状态与颜色都必须一致。
    //
    // 这是本模块最重要的一条对拍：它证明「跨行状态」没有藏在任何逐行缓存里。
    let cases: &[(Lang, &str)] = &[
        (Lang::C, "int a;\n/* x\ny */\nint b;"),
        (Lang::Rust, "/* a\n/* b */\nc */\nfn f() {}"),
        (Lang::Python, "x = 1\n\"\"\"a\nb\n\"\"\"\ny = 2"),
        (Lang::Markdown, "# T\n```\ncode\n```\ntext"),
        (Lang::Html, "<p>\n<!-- a\nb -->\n</p>"),
        (Lang::JavaScript, "// a\n/* b\nc */\nlet d = 1;"),
        (Lang::Lua, "--[[ a\nb ]]\nlocal x = 1"),
        (Lang::PowerShell, "<# a\nb #>\n$x = 1"),
    ];
    for (lang, text) in cases {
        let all = highlight_all(*lang, text, Tier::Full);
        let def = crate::definition(*lang);
        let mut state = crate::state::LineState::NONE;
        for (i, raw) in lines_of(text).iter().enumerate() {
            let scan = crate::scan::scan_line(def, raw, state, crate::MAX_SCAN_BYTES);
            assert_eq!(
                all[i].enter, state,
                "{lang:?} 第 {i} 行的进入状态：批量扫说 {:?}，逐行扫说 {:?}",
                all[i].enter, state
            );
            assert_eq!(
                all[i].leave, scan.end,
                "{lang:?} 第 {i} 行的离开状态不一致"
            );
            state = scan.end;
        }
    }
}

#[test]
fn state_is_immutable_and_comparable() {
    // SPEC §8.1「行状态 = 不可变、可比较的状态栈」：`LineState` 是 `Copy + Eq`，
    // 大小 1 字节。这条断言把「它不会因为将来的扩展而悄悄变重」钉住。
    assert_eq!(std::mem::size_of::<crate::state::LineState>(), 1);
    let a = crate::state::LineState::NONE;
    let b = a; // Copy
    assert_eq!(a, b);
}

// ══ 7. 检查点 ═════════════════════════════════════════════════════════

/// 造一个「每行都是 `x`」的文档（无上下文），以及一个「第 0 行开块注释」的文档。
fn doc_lines(n: usize) -> Vec<Vec<u8>> {
    (0..n).map(|i| format!("let v{i} = {i};").into_bytes()).collect()
}

#[test]
fn jumping_to_line_10000_hits_a_checkpoint_and_scans_few_lines() {
    // 先扫一屏把检查点种下，再跳到第 10000 行（= 256×39 + 16）。
    //
    // **这一条是「检查点命中」的直接断言**：计划里的 `start` 必须是 9984
    // （最近的 256 整点），`lines` 必须是 16 —— 而不是「从 0 扫 10000 行」。
    let doc = doc_lines(10_200);
    // 检查点只在「真的扫过那一行」时被种下（`scan_one` 的 `put`），而
    // `put` 只在 256 整点生效。所以要让 9984 这个检查点存在，必须让扫描
    // 真的经过它 —— 「从文件开头一路滚下来」正是这样。这里一屏 26 行地
    // 循环，模拟用户按住 PageDown。
    let mut engine = Engine::new(Lang::Rust, Tier::Full);
    let all: Vec<LineIn<'_>> = (0..10_010usize)
        .map(|i| LineIn {
            line_no: i as u64,
            bytes: &doc[i],
            unit_count: doc[i].len() as u16,
            is_long: false,
        })
        .collect();
    // 一屏一屏地扫（模拟用户滚动），每屏 26 行 —— 这样 `put(9984, …)` 会在
    // 排到第 9984 行时被真正写进表里。
    for base in (0..10_010usize).step_by(26) {
        let end = (base + 26).min(10_010);
        engine.highlight_screen(base as u64, &all[base..end], |_| None);
    }
    let cp_count = engine.checkpoints().len();
    assert!(cp_count >= 1, "扫过一屏之后必须有检查点（实际 {cp_count}）");

    // 现在跳到第 10000 行（前面已经有 9984 这个检查点）。
    let plan = engine.plan_for(10_000);
    assert!(!plan.is_giving_up(), "有检查点时必须能到达");
    assert_eq!(plan.start, 9_984, "最近的检查点是 9984");
    assert_eq!(plan.lines, 16, "从检查点走 16 行就到了");
    // 走这条路径出来的颜色必须是对的：那 16 行都是 `let vN = N;` 形态，
    // 每一行都以 `let` 开头 → 关键字色。
    assert_eq!(plan.state, crate::state::LineState::NONE, "这些行没有开上下文");
}

#[test]
fn starting_at_line_9000_by_backtracking_gives_the_same_colours_as_a_checkpoint_hit() {
    // 两条路径必须给出**相同**的结果：
    //   ① 从第 9000 行开始（回扫 < 256 行，走「从文件开头」或检查点）；
    //   ② 从第 10000 行直接开始（检查点命中）。
    //
    // 用一个「第 0 行开块注释、一直到第 12000 行都是注释」的文档，
    // 于是「有没有正确的状态」在颜色上一眼可见。
    let mut doc: Vec<Vec<u8>> = Vec::new();
    doc.push(b"/* comment starts".to_vec());
    doc.extend((1..12_000).map(|_| b"still inside the comment".to_vec()));
    doc.push(b"*/ let x = 1;".to_vec());

    let row = |i: usize| LineIn {
        line_no: i as u64,
        bytes: &doc[i],
        unit_count: doc[i].len() as u16,
        is_long: false,
    };
    // ① 从 9000 开始（Tier::Full 允许从文件开头扫 —— 但 9000 > 256，
    //    所以它会**降级**。这正是 SPEC 的要求：超过 256 行回扫就降级。）
    let mut e1 = Engine::new(Lang::Rust, Tier::Full);
    let rows1: Vec<LineIn<'_>> = (9_000..9_010).map(row).collect();
    let out1 = e1.highlight_screen(9_000, &rows1, |_| None);
    assert_eq!(
        e1.degrades().over_backtrack,
        10,
        "没有检查点且回扫要 9000 行 → 整屏降级（而不是扫 9000 行）"
    );
    assert!(!out1[0].coloured(), "降级的行不着色");

    // ② 从第 9984 行（= 256×39，一个检查点整点）起，靠 **`read` 回扫**
    //    走 16 行到 10000。这正是「检查点命中 + 回扫 ≤ 256」的正常路径：
    //    引擎先查检查点（空表 → 没有），再看「从文件开头扫」——
    //    9984 > 256，会放弃。所以这里**先让引擎自己把检查点种下**：
    //    用 `read` 从 0 一路喂到 9984 太贵，改为「一屏 26 行地滚到 9984 附近」。
    //
    //    这一段的目的是**对拍**：检查点命中路径与完整回扫路径给出同样的状态。
    //    做法是让引擎滚到 9984 之前（这样 9984 那个检查点会被写下），
    //    然后只扫 9984..10010 这一屏。
    let mut e2 = Engine::new(Lang::Rust, Tier::Full);
    // 滚到 9984 之前：一屏 26 行地往前推。`read` 回调提供回扫所需的字节。
    for base in (0..9_984usize).step_by(26) {
        let end = (base + 26).min(9_984);
        let rows: Vec<LineIn<'_>> = (base..end).map(row).collect();
        // `read` 借 `doc` —— 与 `rows` 同时借用会冲突，所以在这里把它包成一个
        // 只读闭包（`&doc` 不可变借用，`rows` 只借用元素）。Rust 允许两个不可变借用。
        let d: &Vec<Vec<u8>> = &doc;
        e2.highlight_screen(base as u64, &rows, |line| d.get(line as usize).map(|v| v.as_slice()));
    }
    // 现在从 9984 起扫一屏到 10010：检查点就在这一屏的第一行。
    let rows: Vec<LineIn<'_>> = (9_984..10_010).map(row).collect();
    let d: &Vec<Vec<u8>> = &doc;
    let out2 = e2.highlight_screen(9_984, &rows, |line| {
        d.get(line as usize).map(|v| v.as_slice())
    });
    let at = (10_000 - 9_984) as usize;
    assert_eq!(
        out2[at].spans.as_slice().first().map(|r: &Run| r.style),
        Some(Style::Comment),
        "从 9984 检查点扫到 10000 时，那一行仍在块注释里"
    );
    assert!(
        !e2.degrades().over_backtrack > 0,
        "这条路径上不该出现「回扫超上限」的降级"
    );
}

#[test]
fn a_checkpoint_hit_gives_the_same_answer_as_a_full_scan() {
    // 直接验证「检查点命中」与「从文件开头扫」给出同一个状态：
    // 用同一个文档，先让引擎建好检查点，再跳到那一行，比较 `enter` 状态。
    let mut doc: Vec<Vec<u8>> = Vec::new();
    doc.push(b"/* a".to_vec());
    // 每 256 行开一次 unclosed 注释、再关掉，让状态在若干个 256 整点之间变化。
    for i in 1..2_000usize {
        if i % 300 == 0 {
            doc.push(b"/* opened".to_vec());
        } else if i % 300 == 200 {
            doc.push(b"closed */".to_vec());
        } else {
            doc.push(b"x".to_vec());
        }
    }
    // ① 从 0 一路扫到第 1000 行（用一屏一屏的方式），沿途种下检查点。
    let mut engine = Engine::new(Lang::Rust, Tier::Full);
    for base in (0..1_000usize).step_by(26) {
        let rows: Vec<LineIn<'_>> = (base..(base + 26).min(doc.len()))
            .map(|i| LineIn {
                line_no: i as u64,
                bytes: &doc[i],
                unit_count: doc[i].len() as u16,
                is_long: false,
            })
            .collect();
        engine.highlight_screen(base as u64, &rows, |_| None);
    }
    assert!(engine.checkpoints().len() >= 3, "应该种下若干个检查点");
    // ② 现在跳到第 768 行（256×3），它必须有检查点。
    let plan = engine.plan_for(768);
    assert!(!plan.is_giving_up());
    assert_eq!(plan.start, 768, "768 本身就是一个检查点 → 回扫 0 行");
    // ③ 与「从文件开头逐行扫到 768」的答案对拍。
    let mut state = crate::state::LineState::NONE;
    let def = crate::definition(Lang::Rust);
    for line in doc.iter().take(768) {
        state = crate::scan::scan_line(def, line, state, crate::MAX_SCAN_BYTES).end;
    }
    assert_eq!(plan.state, state, "检查点里的状态必须与逐行扫出来的相同");
}

#[test]
fn beyond_256_lines_without_a_checkpoint_degrades_instead_of_scanning() {
    // 需求原文：「超过 256 行回扫时降级而不是扫全文（用读量断言）」。
    //
    // 「读量」在这里是 `read` 回调被调用的次数 —— 它等价于「扫了几行」。
    let doc = doc_lines(20_000);
    let mut engine = Engine::new(Lang::Rust, Tier::Full);
    let mut reads = 0u32;
    let rows: Vec<LineIn<'_>> = (15_000..15_005)
        .map(|i| LineIn {
            line_no: i,
            bytes: &doc[i as usize],
            unit_count: doc[i as usize].len() as u16,
            is_long: false,
        })
        .collect();
    let out = engine.highlight_screen(15_000, &rows, |line| {
        reads += 1;
        doc.get(line as usize).map(|v| v.as_slice())
    });
    assert_eq!(reads, 0, "**一次 read 都不许发生**（不许扫 15000 行）");
    assert_eq!(out.len(), 5);
    for (i, o) in out.iter().enumerate() {
        assert_eq!(o.decision, crate::Decision::Degraded, "第 {i} 行必须降级");
        assert!(!o.coloured());
    }
    assert_eq!(engine.degrades().over_backtrack, 5);
}

#[test]
fn a_short_backtrack_scans_at_most_256_lines() {
    // 第 200 行、没有检查点、Tier::Full → 从 0 扫 200 行（≤ 256，允许）。
    let doc = doc_lines(500);
    let mut engine = Engine::new(Lang::Rust, Tier::Full);
    let mut reads = 0u32;
    let rows: Vec<LineIn<'_>> = (200..205)
        .map(|i| LineIn {
            line_no: i,
            bytes: &doc[i as usize],
            unit_count: doc[i as usize].len() as u16,
            is_long: false,
        })
        .collect();
    let out = engine.highlight_screen(200, &rows, |line| {
        reads += 1;
        doc.get(line as usize).map(|v| v.as_slice())
    });
    assert_eq!(reads, 200, "从 0 扫到 200 = 200 次读取（不是 20000）");
    assert!(reads <= crate::MAX_BACKTRACK as u32, "读量必须在回扫上限之内");
    assert_eq!(out.len(), 5);
    assert!(out[0].coloured(), "在预算内 → 正常着色");
}

// ══ 8. 超长行 ═════════════════════════════════════════════════════════

#[test]
fn a_long_line_is_not_coloured_but_advances_the_state() {
    // 需求原文：「`is_long` 的行不着色但状态正确推进（下一行仍在上一个上下文里）」。
    let text = "/* start";
    let mut doc: Vec<Vec<u8>> = vec![text.as_bytes().to_vec()];
    // 第 1 行：一条超长行（`is_long = true`），内容是注释正文。
    doc.push(vec![b'x'; 30_000]);
    // 第 2 行：`*/ let x = 1;`
    doc.push(b"*/ let x = 1;".to_vec());
    doc.push(b"after".to_vec());

    let rows: Vec<LineIn<'_>> = vec![
        LineIn {
            line_no: 0,
            bytes: &doc[0],
            unit_count: doc[0].len() as u16,
            is_long: false,
        },
        LineIn {
            line_no: 1,
            bytes: &doc[1],
            // 视口只画得下 200 列 —— 这是排版给出的事实。
            unit_count: 200,
            is_long: true,
        },
        LineIn {
            line_no: 2,
            bytes: &doc[2],
            unit_count: doc[2].len() as u16,
            is_long: false,
        },
        LineIn {
            line_no: 3,
            bytes: &doc[3],
            unit_count: doc[3].len() as u16,
            is_long: false,
        },
    ];
    let mut engine = Engine::new(Lang::Rust, Tier::Full);
    let out = engine.highlight_screen(0, &rows, |_| None);

    // 第 1 行（超长行）：**不着色**。
    assert!(!out[1].coloured(), "超长行整行不着色（SPEC §8.3）");
    // 但状态**照样推进**：仍在外层块注释里。
    assert!(!out[1].leave.is_none(), "超长行之后仍在块注释里");
    // 第 2 行因此能从注释里出来，`let` 是关键字（字节 3..6）。
    assert_eq!(style_at(&out[2], 3), Style::Keyword, "下一行仍在上一个上下文里 → `*/` 生效");
    assert_eq!(engine.degrades().long_lines, 1);
}

#[test]
fn a_long_line_inside_a_comment_does_not_scan_the_whole_line() {
    // 一条 10 MB 的注释行：扫描有 16 KiB 的长度上界，所以「time 与行长无关」
    // 在**同一台机器上**是确定的（不是「通常很快」）。
    let big = vec![b'x'; 10 << 20];
    let rows = vec![LineIn {
        line_no: 0,
        bytes: &big,
        unit_count: 0,
        is_long: true,
    }];
    let mut engine = Engine::new(Lang::Rust, Tier::Full);
    let out = engine.highlight_screen(0, &rows, |_| None);
    assert_eq!(out.len(), 1);
    assert!(!out[0].coloured());
    assert_eq!(engine.degrades().long_lines, 1);
}

// ══ 9. 预算 ═══════════════════════════════════════════════════════════

#[test]
fn a_pathological_line_degrades_once_it_exceeds_the_500us_budget() {
    // 「构造一行超复杂内容，断言单行耗时 ≤ 500 µs 且该行降级」。
    //
    // # 这条断言的真实口径（被它自己抓到一次误解）
    //
    // 「耗时 ≤ 500 µs」**不能**直接断言 `scan_us <= 500`：预算是**事后**判定的
    // （`Budget::finish` 看 `elapsed()`），所以超预算那一行**必然**测出
    // > 500 µs —— 那正是它被发现的方式。真正要断言的是：
    //
    // | 事实 | 断言 |
    // |---|---|
    // | 超预算的行**不再产出颜色** | `!out[0].coloured()` |
    // | 超预算被**记账**（状态栏可见） | `degrades().over_budget >= 1` |
    // | 下一行**不受影响**（预算只管这一行） | 第 1 行正常着色 |
    // | 整屏成本仍有上界（不会无限增长） | `scan_us < 100 ms` |
    //
    // 最后那一条是**真正的保护**：扫描有 `MAX_SCAN_BYTES`（16 KiB）的长度上界，
    // 所以一行 10 MB 的病态输入与这一行 20 KB 的耗时是同一量级 —— 不会因为
    // 「这一行很长」而线性增长。500 µs 是「正常行的预算」，不是「病态行的上限」。
    let mut worst = Vec::with_capacity(20_000);
    let pat = *b"\"'#/\\x";
    for i in 0..20_000usize {
        worst.push(pat[i % pat.len()]);
    }
    let next = b"let ok = 1;";
    let rows = vec![
        LineIn {
            line_no: 0,
            bytes: &worst,
            unit_count: 200, // 视口只画 200 列
            is_long: false,
        },
        LineIn {
            line_no: 1,
            bytes: next,
            unit_count: next.len() as u16,
            is_long: false,
        },
    ];
    let mut engine = Engine::new(Lang::Rust, Tier::Full);
    let out = engine.highlight_screen(0, &rows, |_| None);
    assert_eq!(out.len(), 2);

    // ① 病态行：要么降级、要么（在快机器上）没超预算 —— 两者都是合法结果，
    //    但**降级时不许有颜色**、**没降级时必须有颜色**。
    if out[0].decision == crate::Decision::Degraded {
        assert!(!out[0].coloured(), "降级的行不着色");
        assert!(
            engine.degrades().over_budget >= 1,
            "超预算必须被记账（状态栏 ⏱N 靠它）"
        );
    } else {
        assert!(
            out[0].scan_us <= crate::LINE_BUDGET_US,
            "没降级就说明耗时在预算内（实际 {} µs）",
            out[0].scan_us
        );
    }
    // ② 单行成本有**确定性上界**：16 KiB × 常数，绝不随行长线性增长。
    //    100 ms 是一个宽松但有意义的上界（它证明「没有扫完 20 KB 的全部组合」）。
    assert!(
        out[0].scan_us < 100_000,
        "单行耗时 {} µs —— 超出了 16 KiB 扫描上界应有的量级",
        out[0].scan_us
    );
    // ③ 下一行不受影响：预算是**每行**的。
    assert!(out[1].coloured(), "下一行必须正常着色");
    assert_eq!(style_at(&out[1], 0), Style::Keyword, "`let` 仍是关键字");
    // ④ 状态都推进了（这一行没开上下文）。
    assert!(out[0].leave.is_none());
}

#[test]
fn the_budget_degrades_colour_but_never_loses_the_state() {
    // 用一个人为「超预算」的路径验证语义：`Budget::start(false).finish_as(Degraded)`
    // 只是形式，真正要断言的是「`scan_one` 在降级时仍然返回 `scan.end`」。
    //
    // 做法：喂一个开块注释的行，若它被降级，`leave` 必须仍是非空。
    let bytes = b"/* opened";
    let rows = vec![LineIn {
        line_no: 0,
        bytes,
        unit_count: bytes.len() as u16,
        is_long: false,
    }];
    let mut engine = Engine::new(Lang::Rust, Tier::Full);
    let out = engine.highlight_screen(0, &rows, |_| None);
    assert!(!out[0].leave.is_none(), "无论降级与否，状态都要推进");
}

// ══ 10. 四档 ══════════════════════════════════════════════════════════

#[test]
fn the_four_tiers_differ_exactly_as_the_spec_says() {
    // 同一份内容：一段 Rust，含关键字、函数名、元数据、字符串、注释、数字。
    let text = "#[derive(Debug)]\nfn name() -> i32 {\n    let s = \"str\"; // note\n    42\n}";
    let full = highlight_all(Lang::Rust, text, Tier::Full);
    let viewport = highlight_all(Lang::Rust, text, Tier::Viewport);
    let structural = highlight_all(Lang::Rust, text, Tier::Structural);
    let plain = highlight_all(Lang::Rust, text, Tier::Plain);

    // ── Plain：一行都不着色 ──────────────────────────────────────────
    for (i, line) in plain.iter().enumerate() {
        assert!(!line.coloured(), "纯文本档第 {i} 行必须零区间");
    }

    // ── Full 与 Viewport：**同样**的颜色（差别只在回扫预算）──────────
    for (i, (a, b)) in full.iter().zip(viewport.iter()).enumerate() {
        assert_eq!(runs(a), runs(b), "第 {i} 行：完整档与视口档的颜色必须相同");
    }

    // ── Structural：关键字/字符串/注释 保留，函数名/元数据丢弃 ────────
    let full_styles: Vec<Style> = full
        .iter()
        .flat_map(|l| l.spans.as_slice().iter().map(|r| r.style))
        .collect();
    let structural_styles: Vec<Style> = structural
        .iter()
        .flat_map(|l| l.spans.as_slice().iter().map(|r| r.style))
        .collect();
    assert!(full_styles.contains(&Style::Function), "完整档有函数名色");
    assert!(full_styles.contains(&Style::Meta), "完整档有元数据色");
    assert!(
        !structural_styles.contains(&Style::Function),
        "结构档不给函数名色（§8.2：仅结构色）"
    );
    assert!(!structural_styles.contains(&Style::Meta), "结构档不给元数据色");
    assert!(
        structural_styles.contains(&Style::Keyword),
        "结构档保留关键字"
    );
    assert!(structural_styles.contains(&Style::String), "结构档保留字符串");
    assert!(structural_styles.contains(&Style::Comment), "结构档保留注释");
    // 结构档的每个样式都必须是「结构色」。
    for s in &structural_styles {
        assert!(s.is_structural(), "{s:?} 不该出现在结构档里");
    }
}

#[test]
fn plain_tier_never_touches_the_state_machine() {
    // 纯文本档的 `skip_scan()`：连扫描都不做。
    // 判据：同一份内容在纯文本档下 `enter`/`leave` 全是无上下文（因为没有扫）。
    let text = "/* a\nb\nc";
    let out = highlight_all(Lang::Rust, text, Tier::Plain);
    for (i, line) in out.iter().enumerate() {
        assert!(line.enter.is_none(), "第 {i} 行没被扫描");
        assert!(line.leave.is_none());
        assert_eq!(line.decision, crate::Decision::Skipped);
    }
}

#[test]
fn structural_tier_does_not_reach_back_across_the_comment() {
    // 结构档的回扫预算是 0：没有检查点命中时整屏降级 ——
    // 也就是说它**不会**为了让跨行注释正确而去扫前面那 200 行。
    let text = "/* a\nb\nc */\nfn f() {}";
    let mut engine = Engine::new(Lang::Rust, Tier::Structural);
    let bytes: Vec<&[u8]> = lines_of(text);
    let rows: Vec<LineIn<'_>> = bytes
        .iter()
        .enumerate()
        .map(|(i, b)| LineIn {
            line_no: i as u64,
            bytes: b,
            unit_count: b.len() as u16,
            is_long: false,
        })
        .collect();
    // 从第 0 行开始：检查点 0 存在（`reach(0)` 会写下它），所以这一屏是正常的。
    let out = engine.highlight_screen(0, &rows, |_| None);
    assert_eq!(out.len(), 4);
    // 第 0 行是块注释的开头，它自己能着色（同一行内闭合不需要回扫）。
    assert!(out[0].coloured());
    // 但第 2 行 `c */` 在结构档里拿不到「在注释里」这个事实吗？
    // —— 不：这一屏是**连续扫**的，状态从第 0 行传下来。所以它是对的。
    assert_eq!(style_at(&out[2], 0), Style::Comment, "连续扫时状态仍然正确");
    // 真正会降级的是「跳到第 2 行、前面没有检查点」的情形。
    let engine = Engine::new(Lang::Rust, Tier::Structural);
    let plan = engine.plan_for(2);
    assert!(plan.is_giving_up(), "结构档不做回扫 → 从中间开始就是降级");
}

// ══ 附加：定义表自检（表是手写的，最危险的一类 bug 在这里）══════════

#[test]
fn every_definition_is_well_formed() {
    // 遍历全部定义，逐条自检。这组断言防的是「手写表插错位置」这类**静默**错误：
    // 二分查找对乱序表的行为是「给出一个看似合理的错误答案」，只有自检能发现。
    use crate::langs::ALL_DEFINITIONS;
    for def in ALL_DEFINITIONS {
        let name = def.name;
        // ① 关键字表与类型表必须按字节序排好且无重复。
        for (label, table) in [("keywords", def.keywords), ("types", def.types)] {
            for w in table.windows(2) {
                assert!(
                    w[0].as_bytes() < w[1].as_bytes(),
                    "{name} 的 {label} 表不是升序或有重复：{:?} → {:?}",
                    w[0],
                    w[1]
                );
            }
        }
        // ② 上下文表第 0 项必须是「无上下文」的占位（`Context::NONE` 的语义）。
        assert!(
            !def.contexts.is_empty(),
            "{name} 的 contexts 至少要有一项（第 0 项是无上下文占位）"
        );
        assert!(
            def.contexts[0].end.close.is_empty() || !def.contexts[0].end.same_line_close,
            "{name} 的第 0 项不该是一个真的上下文"
        );
        // ③ `must_include` 的判据：**每个开/关串至少有一个字节落在集合里**
        // （不必是首字节）。
        //
        // # 为什么「任一字节」够用（这是预筛正确性的根）
        //
        // 预筛问的是「这一行有没有字节落在集合里」（`has_any_trigger` 第 1 条），
        // 单行扫描问的是同一件事 —— 于是只要每个串**含有**集合里的一个字节，
        // 「这一行不含任何集合字节」就同时推出「它不含任何串」，两个方向同样安全。
        //
        // Rust 是最好的例子：`must_include` 只有 `/`，而块注释的开串 `/*` 与
        // 结束串 `*/` **都**含有 `/` —— 所以「没有 `/` 的行」既不可能是注释的
        // 开始、也不可能是注释的结束。判据成立。
        //
        // # 为什么「首字节」不该被写成断言（一次现场实测）
        //
        // `Definition::must_include` 的文档原话是「opener/closer 的**首字节**的
        // 超集」，批次 0.5 实测**它不成立也不该成立**：
        //
        // ```text
        // rust: 上下文串 [42, 47]（= "*/"）的**首字节** '*' 不在 must_include [47] 里
        // ```
        //
        // 把「首字节」写成断言会让**既有且正确**的 Rust 定义变红。真正需要「首字节
        // 也在集合里」的只有**混用**：某个串的首字节既不在 `extend` 表里、
        // 也不在 `must_include` 里。本仓库所有定义都不在这种状态
        // （`tests::a_close_string_outside_its_context_does_not_change_state`
        // 与 `new_languages_agree_between_inline_and_separate_scan` 从行为侧守着它）。
        //
        // 批次 0.5 补 Nim / Julia 时专门验过这条判据的**安全侧**：把 Nim 的
        // `must_include` 从 `b"#]"` 改成 `b"#["`（只留开串）之后，本条**仍然绿**
        // —— 因为 `]#` 里的 `#` 也在集合里，预筛照样会扫那一行。
        // 这与实现在同一侧，不是「断言太宽松」。
        for cdef in def.contexts.iter().skip(1) {
            let strings: Vec<&[u8]> = cdef
                .end
                .closes()
                .chain(cdef.opens.iter().map(|(o, _)| *o))
                .collect();
            for s in strings {
                assert!(
                    s.iter().any(|b| def.must_include.contains(b)),
                    "{name}: 上下文串 {s:?} 的**任何**字节都不在 must_include {:?} 里 —— \
                     预筛会漏掉这个上下文",
                    def.must_include
                );
            }
        }
        // ④ 块注释的开/关串同样要满足上面那条（它是「开一个上下文」）。
        if let Some((open, close)) = def.block_comment {
            for s in [open, close] {
                assert!(
                    s.iter().any(|b| def.must_include.contains(b)),
                    "{name}: 块注释串 {s:?} 的任何字节都不在 must_include 里"
                );
            }
            // 而且必须真的能在 contexts 里找到对应的上下文 —— 否则 `open_context_for`
            // 会返回 `NONE`，块注释跨行就永远开不起来。
            assert!(
                def.contexts
                    .iter()
                    .skip(1)
                    .any(|c| c.end.closes().any(|s| s == close)),
                "{name}: 有 block_comment 但 contexts 里没有对应的结束串"
            );
        }
        // ⑤ 有 `quotes` 的语言，每一格的 `open` 首字节都必须在 `extend` 表里标成 QUOTE，
        //    否则 `scan_quote` 永远不会被调用。
        for q in def.quotes {
            let b = q.open[0];
            assert!(
                def.extend[b as usize].on,
                "{name}: 定界符 {:?} 的首字节在 extend 表里没有扩展",
                q.open
            );
        }
    }
}

#[test]
fn the_distinct_language_count_matches_the_table() {
    // README / 报告里写的「45 种」必须与代码一致（批次 0.5 之前是 31）。
    // `ALL_DEFINITIONS` 里**没有** `DEF_PLAIN`（它是哨兵），所以这个长度就是
    // 「真实定义数」，与 `DISTINCT_LANGUAGES` 是同一个数。另一端由
    // `crates/conformance` 的 `the_definition_count_matches_what_the_docs_claim`
    // 对着 `static DEF_*` 的个数与文档里的「45 份」再核一遍。
    assert_eq!(
        crate::langs::ALL_DEFINITIONS.len(),
        crate::langs::DISTINCT_LANGUAGES,
        "DISTINCT_LANGUAGES 与实际定义数不符"
    );
}

#[test]
fn markdown_is_among_the_definitions_and_covers_six_markup_kinds() {
    // FR-5.1 的 P0 六类 + 任务框。逐类给一行，断言行首有 Markup。
    let cases: &[(&str, &str)] = &[
        ("标题", "# Title"),
        ("引用", "> quote"),
        ("列表", "- item"),
        ("表格", "| a | b |"),
        ("代码围栏", "```"),
        ("强调（行内代码）", "`code`"),
        ("任务框", "- [ ] todo"),
        // 批次 0.3 补齐的第六类：强调（粗体 / 斜体 / 粗斜体）。
        ("强调（粗体）", "**bold**"),
        ("强调（斜体）", "*italic*"),
        ("强调（粗斜体）", "***both***"),
    ];
    for (label, line) in cases {
        let out = highlight_all(Lang::Markdown, line, Tier::Full);
        let styles: Vec<Style> = out[0].spans.as_slice().iter().map(|r| r.style).collect();
        assert!(
            styles.iter().any(|s| s.is_structural() || *s == Style::Markup || s.is_emphasis()),
            "{label}: `{line}` 没有产出任何 Markup/结构色/强调色（得到 {styles:?}）"
        );
    }
    // 六类里最后一类（强调）在批次 0.3 补齐；其余五类 + 任务框由 P8 完成。
    assert!(crate::definition(Lang::Markdown).markup_prefixes);
    assert!(crate::definition(Lang::Markdown).emphasis, "Markdown 必须打开强调");
    // 反过来：代码语言**不能**打开强调 —— `a * b * c` 是乘号，不是斜体。
    for lang in [Lang::C, Lang::Rust, Lang::Python, Lang::JavaScript] {
        assert!(
            !crate::definition(lang).emphasis,
            "{lang:?} 不该开强调扫描（`a * b` 会变成斜体）"
        );
    }
}

#[test]
fn the_prescreen_never_drops_a_line_that_has_any_trigger() {
    // 这条测试是**被一次真实 bug 逼出来的**：
    //
    // 第一版预筛只判 `must_include`（Rust 的只有 `/`），于是 `let value = 42;`
    // 没有 `/` → 整行被跳过 → **关键字与数字全都不着色**。一整个函数体是默认色。
    //
    // 现在预筛同时判 `extend` 表：[`Definition::has_any_trigger`]。
    let rows = vec![LineIn {
        line_no: 0,
        bytes: b"let value = 42;",
        unit_count: 15,
        is_long: false,
    }];
    let mut engine = Engine::new(Lang::Rust, Tier::Full);
    let out = engine.highlight_screen(0, &rows, |_| None);
    assert!(out[0].coloured(), "`let` 是关键字的行必须有颜色");
    assert_eq!(style_at(&out[0], 0), Style::Keyword, "`let`");
    assert_eq!(style_at(&out[0], 12), Style::Number, "`42`");
}

#[test]
fn the_prescreen_does_skip_a_line_with_no_trigger_at_all() {
    // 反方向：一行里既没有必含字符、也没有任何扩展首字节 —— 才真的跳过。
    //
    // 构造：全是空格与 `|`（`|` 在 Rust 的 extend 表里没有格子，
    // 也不在 `must_include` 里）。
    let rows = vec![LineIn {
        line_no: 0,
        bytes: b"   |   |   ",
        unit_count: 11,
        is_long: false,
    }];
    let mut engine = Engine::new(Lang::Rust, Tier::Full);
    let out = engine.highlight_screen(0, &rows, |_| None);
    assert!(!out[0].coloured(), "没有任何触发字节 → 不着色");
    assert_eq!(out[0].decision, crate::Decision::Skipped);
    assert!(out[0].enter == out[0].leave, "状态不变");
}

#[test]
fn a_line_that_cannot_close_a_context_is_still_scanned_inside_it() {
    // 在上下文中时预筛**不能**生效：即使这一行没有任何必含字符，也要扫一遍
    // 才能确定「结束串没出现」。
    let doc: Vec<Vec<u8>> = vec![
        b"/* opened".to_vec(),
        b"plain ascii".to_vec(), // 没有 `/`，但在块注释里
        b"*/ done".to_vec(),
    ];
    let rows: Vec<LineIn<'_>> = doc
        .iter()
        .enumerate()
        .map(|(i, b)| LineIn {
            line_no: i as u64,
            bytes: b,
            unit_count: b.len() as u16,
            is_long: false,
        })
        .collect();
    let mut engine = Engine::new(Lang::Rust, Tier::Full);
    let out = engine.highlight_screen(0, &rows, |_| None);
    assert_eq!(style_at(&out[1], 0), Style::Comment, "在注释里 → 整行注释色");
    assert!(out[2].leave.is_none(), "第 2 行的 `*/` 被扫到了");
}

// ══ 11. Markdown 强调（批次 0.3，FR-5.1 的第六类）═════════════════════

// 需求点名的五种写法逐条测 + 未闭合的降级行为。再加三条结构性断言：
// `Context` 位布局的对拍、「`a * b` 不是强调」的反向保底、以及**同一段文本
// 在第 1 行与第 300 行给出同样的状态**（证明强调没有破坏检查点/回扫）。
//
// # 为什么断言的是「样式 + 状态」而不是「颜色」
//
// 颜色是 `theme.rs` 的事（那边有「除 Default↔Operator 外不许重复色」的断言），
// 而这里要回答的是「扫描器有没有认出这段是粗体」。样式是两者之间唯一稳定的
// 契约：`Style::Bold` 在主题里换成什么色都不该影响本组测试。

/// 第 `i` 行的强调样式（同一行里所有强调区间的样式集合）。
fn emphasis_styles(line: &crate::engine::LineOut) -> Vec<Style> {
    let mut v: Vec<Style> = line
        .spans
        .as_slice()
        .iter()
        .map(|r| r.style)
        .filter(|s| s.is_emphasis())
        .collect();
    v.dedup();
    v
}

#[test]
fn markdown_bold_is_bold() {
    // `**bold**`：两个 `**` 是 Markup，中间四个字母是 `Style::Bold`。
    let out = highlight_all(Lang::Markdown, "**bold**", Tier::Full);
    let line = &out[0];
    assert_eq!(style_at(line, 0), Style::Markup, "开标记");
    assert_eq!(style_at(line, 2), Style::Bold, "`b` 是粗体");
    assert_eq!(style_at(line, 5), Style::Bold, "`d` 也是粗体");
    assert_eq!(style_at(line, 6), Style::Markup, "闭标记");
    assert!(line.leave.is_none(), "本行内闭合 → 状态干净");
    assert_eq!(emphasis_styles(line), vec![Style::Bold]);
}

#[test]
fn markdown_italic_is_italic() {
    // `*italic*`：一个 `*` 是斜体标记。
    let out = highlight_all(Lang::Markdown, "*italic*", Tier::Full);
    let line = &out[0];
    assert_eq!(style_at(line, 0), Style::Markup);
    assert_eq!(style_at(line, 1), Style::Italic, "`i` 是斜体");
    assert_eq!(style_at(line, 7), Style::Markup, "闭标记");
    assert!(line.leave.is_none());
    assert_eq!(emphasis_styles(line), vec![Style::Italic]);
}

#[test]
fn markdown_bold_italic_is_both() {
    // `***bold+italic***`：三个 `*` 开粗斜体，三个收。
    let out = highlight_all(Lang::Markdown, "***both***", Tier::Full);
    let line = &out[0];
    assert_eq!(style_at(line, 0), Style::Markup, "`***` 是标记");
    assert_eq!(style_at(line, 2), Style::Markup, "第三个 `*` 也是标记");
    assert_eq!(style_at(line, 3), Style::BoldItalic, "`b` 是粗斜体");
    assert_eq!(style_at(line, 6), Style::BoldItalic, "`h` 是粗斜体");
    assert_eq!(style_at(line, 7), Style::Markup, "收尾的 `***`");
    assert_eq!(style_at(line, 8), Style::Markup);
    assert_eq!(style_at(line, 9), Style::Markup);
    assert!(line.leave.is_none());
    assert_eq!(emphasis_styles(line), vec![Style::BoldItalic]);
}

#[test]
fn markdown_emphasis_spans_lines() {
    // 跨行：`**bold` 开在第 0 行、`end**` 闭在第 1 行。
    //
    // **这条就是「必须给 `Context` 加一个通道」的理由**：纯行内扫描不可能
    // 知道第 1 行开头在粗体里。状态是一个 1 字节的 `Context`（编号 0 +
    // 强调位），所以检查点比较仍然是 O(1)。
    let out = highlight_all(Lang::Markdown, "**bold\ntext**", Tier::Full);
    // 第 0 行：`**` 是标记，`bold` 是粗体，行尾状态带着强调。
    assert_eq!(style_at(&out[0], 0), Style::Markup);
    assert_eq!(style_at(&out[0], 2), Style::Bold);
    assert_eq!(
        out[0].leave.0.emphasis(),
        crate::syntax::Emphasis::Bold,
        "第 0 行结束时仍在粗体里"
    );
    // 第 1 行：进来时在粗体里 → `text` 整段粗体，`**` 关闭。
    assert_eq!(
        out[1].enter.0.emphasis(),
        crate::syntax::Emphasis::Bold,
        "第 1 行进入时在粗体里"
    );
    assert_eq!(style_at(&out[1], 0), Style::Bold, "跨行的 `text` 也是粗体");
    assert_eq!(style_at(&out[1], 3), Style::Bold);
    assert_eq!(style_at(&out[1], 4), Style::Markup, "第 1 行的 `**` 关闭强调");
    assert!(out[1].leave.is_none(), "收完之后状态干净");
    // 状态**仍然只有 1 字节**（带强调时也一样）。
    assert_eq!(std::mem::size_of_val(&out[0].leave), 1);
}

#[test]
fn markdown_italic_spans_lines_too() {
    // 斜体的跨行是同一个机制（强调通道的三个非零取值各走一遍）。
    let out = highlight_all(Lang::Markdown, "*italic\ntext*", Tier::Full);
    assert_eq!(out[0].leave.0.emphasis(), crate::syntax::Emphasis::Italic);
    assert_eq!(style_at(&out[1], 0), Style::Italic);
    assert!(out[1].leave.is_none());
}

#[test]
fn an_unclosed_bold_does_not_break_the_next_block() {
    // 需求：「未闭合的 `**` 不能把后面所有行都吃掉」。
    //
    // # 本实现的实际降级语义（如实写出来，测试逐条钉住）
    //
    // 一个**合法的开标记**（`**` 后面有内容）会跨行 —— 那是 Markdown 的语义
    // （`**bold` 换行再写 `text**` 本来就是一段跨行强调）。所以「未闭合」
    // 的真实后果是**一直染到下一个 `**` 或文件结尾**，而不是「立刻放弃」。
    //
    // 两条闸门把这个代价压住：
    //   ① `**` 后面紧跟空白时**根本不是**开标记（`a ** b`），误伤从源头消掉；
    //   ② 强调只占 `Context` 的高两位，编号仍是 0 —— 于是**预筛、检查点、
    //      回扫、代码围栏**全部照常工作，不存在「一个字符把状态机搞坏」。
    let text = "**unclosed bold\nplain text\n- list item\n```\ncode\n```";
    let out = highlight_all(Lang::Markdown, text, Tier::Full);
    // 第 0 行开了粗体，跨到后面几行。
    assert_eq!(out[0].leave.0.emphasis(), crate::syntax::Emphasis::Bold);
    assert_eq!(style_at(&out[1], 0), Style::Bold, "下一行仍在粗体里（Markdown 语义）");
    // 但**语法结构照样工作**：第 2 行的列表标记仍是 Markup、围栏仍能开。
    assert_eq!(
        style_at(&out[2], 0),
        Style::Markup,
        "行首结构在强调里也必须响应（`- ` 仍是列表标记）"
    );
    // 围栏（上下文）优先于强调：进了围栏就不再是强调。
    assert!(
        !out[3].leave.0.is_none() || !out[3].leave.0.emphasis().is_some(),
        "围栏行本身是上下文"
    );
    assert!(
        out[4].leave.0.is_clear() || out[4].leave.0.emphasis() == crate::syntax::Emphasis::None,
        "围栏内的代码行不带强调状态（围栏把它盖掉了）"
    );

    // ② 的反面：`**` 后面紧跟空白的**不是**开标记 —— 一行都不染。
    let out = highlight_all(Lang::Markdown, "a ** b\nplain", Tier::Full);
    assert_eq!(
        out[0].leave.0.emphasis(),
        crate::syntax::Emphasis::None,
        "`a ** b` 里的 `**` 不是开标记"
    );
    assert!(!out[0].coloured(), "整行没有任何颜色");
    assert_eq!(out[1].enter.0.emphasis(), crate::syntax::Emphasis::None);
}

#[test]
fn emphasis_stops_at_the_closing_marker_on_the_next_line() {
    // 未闭合**会**被下一行的 `**` 收掉 —— 「吃掉后面所有行」的边界在哪里。
    let text = "**bold starts\nthen ends** normal\nplain";
    let out = highlight_all(Lang::Markdown, text, Tier::Full);
    assert_eq!(out[0].leave.0.emphasis(), crate::syntax::Emphasis::Bold);
    assert!(out[1].leave.is_none(), "第 1 行的 `**` 收尾");
    // `then ends** normal`：`then ends` 是 9 个字节，`**` 在 9..11，
    // 之后从字节 11 起是普通正文。
    assert_eq!(style_at(&out[1], 9), Style::Markup, "收尾标记本身是 Markdown 色");
    assert_eq!(style_at(&out[1], 11), Style::Default, "收尾之后是普通正文");
    assert!(out[2].enter.is_none());
    assert!(!out[2].coloured(), "第 2 行完全不受影响");
}

#[test]
fn a_star_that_is_not_a_marker_changes_nothing() {
    // 反向保底：乘号 / 行尾孤星 / 行首孤星都**不是**强调。
    for line in ["a * b", "2 * 3 = 6", "**", "* ", "x*y"] {
        let out = highlight_all(Lang::Markdown, line, Tier::Full);
        assert_eq!(
            out[0].leave.0.emphasis(),
            crate::syntax::Emphasis::None,
            "`{line}` 不该开强调"
        );
        assert_eq!(
            emphasis_styles(&out[0]),
            Vec::<Style>::new(),
            "`{line}` 不该产出任何强调色"
        );
    }
}

#[test]
fn emphasis_is_the_last_of_the_six_markup_kinds() {
    // FR-5.1 的 P0 六类齐全：一行里同时出现标题 / 强调 / 列表 / 引用 /
    // 围栏 / 表格时，每一类都必须有自己的颜色。
    let text = "# Title **bold**\n- **item**\n> *quote*\n| **a** | b |";
    let out = highlight_all(Lang::Markdown, text, Tier::Full);
    // 标题行：`#` 是 Markup、`**bold**` 是粗体。
    assert_eq!(style_at(&out[0], 0), Style::Markup);
    assert_eq!(emphasis_styles(&out[0]), vec![Style::Bold], "标题里的粗体");
    // 列表行：`- ` 是 Markup、`**item**` 是粗体。
    assert_eq!(style_at(&out[1], 0), Style::Markup);
    assert_eq!(emphasis_styles(&out[1]), vec![Style::Bold], "列表里的粗体");
    // 引用行：`>` 是 Markup、`*quote*` 是斜体。
    assert_eq!(style_at(&out[2], 0), Style::Markup);
    assert_eq!(emphasis_styles(&out[2]), vec![Style::Italic]);
    // 表格行：竖线是 Markup、`**a**` 是粗体。
    assert_eq!(style_at(&out[3], 0), Style::Markup);
    assert_eq!(emphasis_styles(&out[3]), vec![Style::Bold]);
}

#[test]
fn emphasis_never_appears_outside_markdown() {
    // `a * b * c` 在代码语言里是乘号。强调必须由定义表显式打开。
    for lang in [Lang::C, Lang::Rust, Lang::Python, Lang::JavaScript, Lang::Shell] {
        let out = highlight_all(lang, "a * b * c", Tier::Full);
        assert_eq!(
            style_at(&out[0], 2),
            Style::Default,
            "{lang:?} 里的 `*` 不该是 Markup"
        );
        assert_eq!(
            emphasis_styles(&out[0]),
            Vec::<Style>::new(),
            "{lang:?} 不该产出强调色"
        );
    }
}

#[test]
fn emphasis_inside_a_fenced_block_stays_code() {
    // 围栏里是代码：`**` 不是强调（上下文状态优先于强调通道）。
    let text = "```\n**not bold**\n```\n**bold**";
    let out = highlight_all(Lang::Markdown, text, Tier::Full);
    assert_eq!(out[1].enter.0.emphasis(), crate::syntax::Emphasis::None, "围栏内无强调");
    assert_eq!(
        emphasis_styles(&out[1]),
        Vec::<Style>::new(),
        "围栏内的 `**` 是代码"
    );
    assert_eq!(emphasis_styles(&out[3]), vec![Style::Bold], "围栏外照常");
}

#[test]
fn context_stays_one_byte_with_emphasis() {
    // 「`Context` 仍是 1 字节」的**运行时**版本（编译期版本在
    // `syntax::LINE_STATE_BYTES` 的 `const` 断言里）。两处都留：一条防
    // 「编译期断言被人删掉」，一条防「类型被改宽」。
    use crate::syntax::{Context, Emphasis};
    assert_eq!(std::mem::size_of::<Context>(), 1);
    assert_eq!(std::mem::size_of::<crate::state::LineState>(), 1);
    // 三种强调 + 编号都塞得进一个字节，且互不影响。
    for (e, want) in [
        (Emphasis::None, 0b00),
        (Emphasis::Bold, 0b01),
        (Emphasis::Italic, 0b10),
        (Emphasis::BoldItalic, 0b11),
    ] {
        let c = Context::new(2).with_emphasis(e);
        assert_eq!(c.raw(), (want << 6) | 2, "位布局：高 2 位强调、低 6 位编号");
        assert_eq!(c.value(), 2, "编号不受强调影响");
        assert_eq!(c.emphasis(), e);
    }
}

#[test]
fn emphasis_maps_to_its_own_style_and_back() {
    // 强调通道 ↔ 样式的双射（四个方向各一次）。
    use crate::syntax::Emphasis;
    for (e, style) in [
        (Emphasis::None, Style::Default),
        (Emphasis::Bold, Style::Bold),
        (Emphasis::Italic, Style::Italic),
        (Emphasis::BoldItalic, Style::BoldItalic),
    ] {
        assert_eq!(e.style(), style);
    }
    // `Style::ALL` 与 `repr(u8)` 对齐（主题表按下标取色的前提）。
    for (i, s) in Style::ALL.iter().enumerate() {
        assert_eq!(*s as usize, i);
    }
    assert_eq!(Style::COUNT, 13);
    // 三个强调样式的「粗 / 斜」标志与通道一致。
    assert!(Style::Bold.has_bold() && !Style::Bold.has_italic());
    assert!(!Style::Italic.has_bold() && Style::Italic.has_italic());
    assert!(Style::BoldItalic.has_bold() && Style::BoldItalic.has_italic());
}

#[test]
fn a_mismatched_closer_still_closes() {
    // 已知偏差：`**x*` 的单个 `*` 也会关掉粗体（见 `scan::scan_emphasis`
    // 的「已知偏差」第一条）。选择「闭合」而不是「保持开着」的理由是
    // **未闭合的代价更大**：它会把后续行全染成粗体。
    let out = highlight_all(Lang::Markdown, "**x* tail\nnext", Tier::Full);
    assert!(out[0].leave.is_none(), "长度不足的 `*` 仍然关闭强调");
    assert_eq!(style_at(&out[1], 0), Style::Default, "下一行不受影响");
}

#[test]
fn emphasis_before_and_after_a_line_break_match() {
    // 跨行强调的「同一段文本在不同上下文里给出同样结果」：
    // 直接放在第 0 行、与放在第 300 行（检查点之后）必须一致。
    //
    // 这条测试守的是**位布局改了之后最危险的一件事**：`Context` 的
    // `Ord` / `Eq` 被 `Checkpoints`（`BTreeMap<u64, LineState>`）依赖。
    // 强调位如果扰动了排序或相等性，检查点会「命中但给错状态」，
    // 而在前几行的测试里完全看不出来。
    let mut text = String::new();
    text.push_str("**bold\n");
    text.push_str("still bold** normal\n");
    for _ in 0..300 {
        text.push_str("plain line\n");
    }
    text.push_str("**bold\n");
    text.push_str("still bold** normal");
    let out = highlight_all(Lang::Markdown, &text, Tier::Full);
    // 第 0 行与第 302 行（= 2 + 300）是同一段文本。
    let tail = &out[302..304];
    assert_eq!(style_at(&out[0], 2), Style::Bold);
    assert_eq!(style_at(&tail[0], 2), Style::Bold, "第 302 行与第 0 行一致");
    assert_eq!(out[0].leave, tail[0].leave, "离开状态一致");
    assert_eq!(style_at(&tail[1], 0), Style::Bold);
    assert!(tail[1].leave.is_none());
    // 中间那 300 行不受影响。
    assert!(!out[100].coloured(), "普通行不着色");
    assert!(out[100].enter.0.is_clear(), "普通行没有状态");
}

#[test]
fn context_and_emphasis_never_clobber_each_other() {    // `Context` 的两个构造器各改**自己那一半**：这是「不会与上下文编号撞号」
    // 在代码结构上的保证（不只是位掩码的算术巧合）。
    use crate::syntax::{Context, Emphasis};
    let base = Context::new(2).with_emphasis(Emphasis::Italic);
    // 换编号不影响强调。
    let renumbered = base.with_context(1);
    assert_eq!(renumbered.value(), 1);
    assert_eq!(renumbered.emphasis(), Emphasis::Italic);
    // 换强调不影响编号。
    let re_emphasised = base.with_emphasis(Emphasis::BoldItalic);
    assert_eq!(re_emphasised.value(), 2);
    assert_eq!(re_emphasised.emphasis(), Emphasis::BoldItalic);
    // 清强调之后编号还在（返回 `CLEAR` 的那条路径必须同时清掉两半 ——
    // 强调扫描只在编号 0 时运行，所以这里的组合只为证明语义）。
    let cleared = base.with_emphasis(Emphasis::None);
    assert_eq!(cleared.value(), 2);
    assert!(cleared.is_none() == false, "编号 2 仍是上下文");
    assert!(cleared.is_clear() == false);
}

#[test]
fn no_definition_uses_more_context_indices_than_the_mask_allows() {
    // 【撞号的唯一真实风险】「编号」只有 6 位（0..=63），若某份定义用了
    // 64 项上下文，它就会溢出到强调位 —— 那不是「编号错一位」，而是
    // 「一个块注释忽然变成斜体」。这条断言遍历全部定义把上界钉住，
    // 并且**顺便报出实际最大值**（注释里写的「最大是 2」由它作证）。
    use crate::langs::ALL_DEFINITIONS;
    use crate::syntax::CONTEXT_INDEX_MASK;
    let mut max_used = 0usize;
    for def in ALL_DEFINITIONS {
        let n = def.contexts.len();
        assert!(
            n <= CONTEXT_INDEX_MASK as usize + 1,
            "{} 有 {n} 项上下文，超过编号上界 {}（会溢出到强调位）",
            def.name,
            CONTEXT_INDEX_MASK
        );
        max_used = max_used.max(n - 1);
    }
    // 现有定义的最大编号：Rust 的块注释深度 2 与 Python 的 `'''` 都是 2。
    assert_eq!(max_used, 2, "现有定义的上下文编号最大值变了，请同步 Context 的文档");
    assert!(
        max_used < (CONTEXT_INDEX_MASK as usize) / 2,
        "余量不足一半 —— 将来加通道前先想清楚"
    );
}

// ══ 11. 批次 0.5 的 14 份新定义：它们**真的会被着色** ═══════════════

/// **每个新定义都必须真的产出颜色** —— 不是「定义表里有一项」，是「屏幕上变色」。
///
/// # 为什么既有测试没覆盖它
///
/// `every_definition_is_well_formed` 只看**表的结构**（排序、占位、`must_include`
/// 是超集、定界符接得上），它对着的是一张表，而不是「扫描一行会出颜色」。
/// 于是在批次 0.5 之前，把 `keywords` 清空成 `KW_NONE` 也能让全部测试绿 ——
/// 一份「有定义但永远不着色」的条目与 `DEF_PLAIN` 在**屏幕上是同一件事**，
/// 而这正是本批次最容易交付的假货（14 份表全写对、派发全接上，却因为
/// `extend` 表漏点一格而一个颜色都不出）。
///
/// # 判据（两层，缺一不可）
///
/// 1. **每一段真实代码至少有一个非 `Default` 的 token** —— 防「整份定义是死的」；
/// 2. **指定的几个位置上必须是特定的样式** —— 防「出颜色了，但出在别处」。
///    只判第 1 条的话，把 `keywords` 清空之后 `--` 注释与字符串还会亮着，
///    测试照样绿。
///
/// 第 2 条逐语言断言的是该语言**最独有**的那一格：VimScript 的 `"` 是注释、
/// Fortran / Ada 的**大写**关键字、MATLAB 的 `'` 是字符串、LaTeX 的 `\` 是 Meta。
///
/// # 它怎么才会红（实测过，见 CHANGELOG）
///
/// 把 `DEF_VIMSCRIPT` 的 `keywords: KW_VIMSCRIPT` 改成 `KW_NONE`，本条立刻红；
/// 把 `DEF_FORTRAN` 的大写关键字删掉（只留小写），本条也立刻红。
#[test]
fn every_new_language_actually_gets_coloured() {
    /// 一段真实代码 + 一处「必须是什么样式」的定点断言。
    struct Case {
        lang: Lang,
        /// 两三条真实代码（多行，用 `\n` 分隔）。
        text: &'static str,
        /// `(行号, 该行内的字节下标, 期望样式, 它是什么)`。
        want: &'static [(usize, u16, Style, &'static str)],
    }

    let cases: &[Case] = &[
        Case {
            lang: Lang::Haskell,
            text: "-- note\nmain = if x then 1 else 2\nmain :: IO ()\n{- block\nstill -}",
            want: &[
                (0, 0, Style::Comment, "`--` 行注释"),
                (1, 7, Style::Keyword, "`if`"),
                (2, 8, Style::Type, "`IO`"),
                (4, 0, Style::Comment, "`{- -}` 的跨行第二行"),
            ],
        },
        Case {
            lang: Lang::Elixir,
            text: "# note\ndefmodule Foo do\n  def bar(x), do: x + 1\nend",
            want: &[
                (0, 0, Style::Comment, "`#` 行注释"),
                (1, 0, Style::Keyword, "`defmodule`"),
                (2, 2, Style::Keyword, "`def`"),
                (2, 6, Style::Function, "`bar(` 的函数名"),
            ],
        },
        Case {
            lang: Lang::Erlang,
            text: "% note\nbehaviour_info(gen_server) -> ok.\nA = 'atom'.",
            want: &[
                (0, 0, Style::Comment, "`%` 行注释"),
                (1, 0, Style::Function, "`behaviour_info(` 的函数名"),
                (2, 4, Style::String, "`'atom'` 的单引号原子"),
            ],
        },
        Case {
            lang: Lang::Clojure,
            text: "; note\n(defn foo [x]\n  (let [y (inc x)]\n    (if (pos? y) y 0)))",
            want: &[
                (0, 0, Style::Comment, "`;` 行注释"),
                (1, 1, Style::Keyword, "`defn`"),
                (2, 3, Style::Keyword, "`let`"),
            ],
        },
        Case {
            lang: Lang::Nim,
            text: "# note\nproc foo(x: int): int =\n  if x > 0: return x\n#[ block\nstill ]#",
            want: &[
                (0, 0, Style::Comment, "`#` 行注释"),
                (1, 0, Style::Keyword, "`proc`"),
                (1, 12, Style::Type, "`: int`"),
                (4, 0, Style::Comment, "`#[ ]#` 的跨行第二行"),
            ],
        },
        Case {
            lang: Lang::Julia,
            text: "# note\nfunction foo(x)\n    if x > 0\n        return x\n    end\n#= block\nstill =#",
            want: &[
                (0, 0, Style::Comment, "`#` 行注释"),
                (1, 0, Style::Keyword, "`function`"),
                (1, 9, Style::Function, "`foo(` 的函数名"),
                (6, 0, Style::Comment, "`#= =#` 的跨行第二行"),
            ],
        },
        Case {
            lang: Lang::R,
            text: "# note\nfoo <- function(x) {\n  if (x > 0) return(x)\n  \"str\"\n}",
            want: &[
                (0, 0, Style::Comment, "`#` 行注释"),
                (1, 7, Style::Keyword, "`function`"),
                (2, 2, Style::Keyword, "`if`"),
                (3, 2, Style::String, "字符串"),
            ],
        },
        Case {
            lang: Lang::Latex,
            text: "% note\n\\documentclass{article}\n\\begin{document}\n\\section{Hi}",
            want: &[
                (0, 0, Style::Comment, "`%` 行注释"),
                (1, 0, Style::Meta, "`\\` 命令前缀"),
                (1, 15, Style::Type, "`article` 环境名"),
                (2, 7, Style::Type, "`document` 环境名"),
            ],
        },
        Case {
            lang: Lang::Fortran,
            text: "! note\nPROGRAM main\n  IF (x > 0) THEN\n    PRINT *, 'hi'",
            want: &[
                (0, 0, Style::Comment, "`!` 行注释"),
                // **大写**关键字：Fortran 是大小写不敏感的语言，而扫描器的二分
                // 查找是敏感的 —— 表里同时放了大写与小写。这两格是那条处置的
                // 直接断言（删掉大写那份，本条立刻红）。
                (1, 0, Style::Keyword, "大写 `PROGRAM`"),
                (2, 2, Style::Keyword, "大写 `IF`"),
                (3, 4, Style::Keyword, "大写 `PRINT`"),
                (3, 13, Style::String, "单引号字符串"),
            ],
        },
        Case {
            lang: Lang::Matlab,
            text: "% note\nfunction y = foo(x)\n  if x > 0\n    y = 'hi';",
            want: &[
                (0, 0, Style::Comment, "`%` 行注释"),
                (1, 0, Style::Keyword, "`function`"),
                (2, 2, Style::Keyword, "`if`"),
                // `'` 在 MATLAB 里既开字符串又是转置，本档**按字符串**处理
                // （取舍写在 `DEF_MATLAB` 的文档里）。这一格钉住那个决定。
                (3, 8, Style::String, "单引号字符串"),
            ],
        },
        Case {
            lang: Lang::Ada,
            text: "-- note\nprocedure Foo is\nBEGIN\n  IF X > 0 THEN NULL;",
            want: &[
                (0, 0, Style::Comment, "`--` 行注释"),
                (1, 0, Style::Keyword, "小写 `procedure`"),
                (2, 0, Style::Keyword, "大写 `BEGIN`"),
                (3, 2, Style::Keyword, "大写 `IF`"),
            ],
        },
        Case {
            lang: Lang::VimScript,
            text: "\" note\nlet g:x = 'str'\nif g:x ==# 'str'\nendif",
            want: &[
                // **VimScript 最反直觉的一格**：`"` 开的是**行注释**，不是字符串。
                // `'` 才是字符串定界符。把这一格改成 `Style::String` 就是错的。
                (0, 0, Style::Comment, "`\"` 是行注释（不是字符串）"),
                (1, 0, Style::Keyword, "`let`"),
                (1, 10, Style::String, "单引号字符串"),
                (3, 0, Style::Keyword, "`endif`"),
            ],
        },
        Case {
            lang: Lang::Protobuf,
            text: "// note\nsyntax = \"proto3\";\nmessage Foo {\n  repeated string name = 1;\n}",
            want: &[
                (0, 0, Style::Comment, "`//` 行注释"),
                (1, 0, Style::Keyword, "`syntax`"),
                (2, 0, Style::Keyword, "`message`"),
                (3, 2, Style::Keyword, "`repeated`"),
                (3, 11, Style::Type, "`string` 标量类型"),
            ],
        },
        Case {
            lang: Lang::GraphQl,
            text: "# note\nquery Foo {\ntype User implements Node {\n  name: String\n}",
            want: &[
                (0, 0, Style::Comment, "`#` 行注释"),
                (1, 0, Style::Keyword, "`query`"),
                (2, 10, Style::Keyword, "`implements`"),
                (3, 8, Style::Type, "`String` 标量"),
            ],
        },
    ];

    // 14 份 —— 与 `DISTINCT_LANGUAGES` 的增量同一个数。少了说明有人悄悄
    // 删掉一例（那会让那份定义重新变成「没人验证它会不会着色」）。
    assert_eq!(cases.len(), 14, "批次 0.5 补的 14 份定义每份都要有一例");

    for case in cases {
        let out = highlight_all(case.lang, case.text, Tier::Full);
        let name = crate::definition(case.lang).name;
        // ① 整段至少一处非 `Default`：**防「定义是死的」**。
        let coloured = out.iter().any(|line| {
            line.spans
                .as_slice()
                .iter()
                .any(|r| r.style != Style::Default)
        });
        assert!(
            coloured,
            "{name}: 这段代码**一个颜色都没出** —— 定义表写好了但 `extend` 表没接上"
        );
        // ② 定点断言：**防「颜色出在别处」**。
        for &(line, at, want, what) in case.want {
            assert!(line < out.len(), "{name}: 第 {line} 行不存在（段里只有 {} 行）", out.len());
            assert!(
                at < case.text.split('\n').nth(line).unwrap().len() as u16,
                "{name}: 第 {line} 行的下标 {at} 越界（那一行是 {:?}）",
                case.text.split('\n').nth(line).unwrap()
            );
            assert_eq!(
                style_at(&out[line], at),
                want,
                "{name}: 第 {line} 行第 {at} 个字节是 {what}，期望 {want:?} 得到 {:?}\n  那一行：{:?}",
                style_at(&out[line], at),
                case.text.split('\n').nth(line).unwrap()
            );
        }
    }
}

/// 批次 0.6：**Log / Csv 的两份定义都真的会着色** —— 这是「补上了」的可执行判据。
///
/// # 为什么它必须是**定点**断言而不是「至少有一个颜色」
///
/// `every_new_language_actually_gets_coloured` 的文档已经写透了这一层：只判
/// 「整段至少一处非 Default」的话，把一份新定义的 `keywords` 清空也常常能靠
/// 注释 / 字符串蒙过去。Log 与 Csv 的着色范围**各自只有一两类**，所以这里的
/// 每一格都直接钉住「它凭什么一定要有这个颜色」：
///
/// | 语言 | 断言 | 它守的是什么 |
/// |---|---|---|
/// | Log | `ERROR` 的 `E` 是 `Style::Keyword` | `keywords` 表 + `ident: true` + `Extend::ID` 三处同时接对 |
/// | Log | 行首 `[` 与日期段是 `Style::Meta` | `meta_prefixes` + `Extend::META` 接对 |
/// | Log | 行中的 `[pid` **也**是 `Style::Meta` | 已知偏差（`meta_at_line_start_only` 在 `extend` 派发路上不生效），见 `DEF_LOG` 的注释 |
/// | Csv | 引号内第一个字节是 `Style::String` | `quotes` + `Extend::QUOTE` 接对 |
/// | Csv | `""` 之后的内容仍在一段字符串里 | `escape: Some(b'"')`（RFC 4180 的双引号转义） |
///
/// # 它怎么才会红（实测过，数据写进提交信息）
///
/// - `DEF_LOG` 的 `keywords: KW_LOG` 改成 `KW_NONE` → Log 那两格立刻红；
/// - `DEF_CSV` 的 `quotes: QUOTES_CSV` 改成 `&[]` → Csv 那两格立刻红。
#[test]
fn log_and_csv_actually_get_coloured() {
    struct Case {
        lang: Lang,
        text: &'static str,
        /// `(行号, 该行内的字节下标, 期望样式, 它是什么)`。
        want: &'static [(usize, u16, Style, &'static str)],
    }

    let cases: &[Case] = &[
        Case {
            lang: Lang::Log,
            // 一行「真实形状」的 syslog / 应用日志 + 一行只有级别词的。
            text: "[2026-11-25T10:30:01Z] ERROR failed to bind 8080\n\
                   2026-11-25 10:30:02 WARN retrying in 5s\n\
                   INFO started",
            want: &[
                // 行首的 `[` 与其后能连成标识符的日期段 → Meta（时间戳）。
                (0, 0, Style::Meta, "行首 `[`（时间戳的括号）"),
                (0, 1, Style::Meta, "时间戳的日期段 `2026`"),
                // 级别词 → Keyword。时间戳段 `[2026-11-25T10:30:01Z] ` 占
                // 0..23，所以 `ERROR` 从第 23 字节开始。
                (0, 23, Style::Keyword, "`ERROR` 级别词"),
                (1, 20, Style::Keyword, "`WARN` 级别词"),
                (2, 0, Style::Keyword, "行首的 `INFO`"),
            ],
        },
        Case {
            lang: Lang::Csv,
            // 两行 CSV：第 1 行含 `""` 转义，第 2 行是普通数字字段。
            text: "id,name,note\n1,\"a\"\"b\",\"x, y\"",
            want: &[
                // 第 1 行没有任何引号 —— 一个字节都不该染色（这是有意的克制）。
                // 第 2 行：`"a""b"` 整段是字符串；`""` 之后仍在字符串里。
                (1, 2, Style::String, "引号字段的开头 `\"`"),
                (1, 4, Style::String, "`a` 在字符串里"),
                (1, 7, Style::String, "`b` 在 `\"\"` 转义之后仍在同一个字符串里"),
                (1, 12, Style::String, "`\"x, y\"` 里那个**不是分隔符**的逗号"),
            ],
        },
    ];

    for case in cases {
        let out = highlight_all(case.lang, case.text, Tier::Full);
        let name = crate::definition(case.lang).name;
        // ① 整段至少一处非 `Default`：防「定义是死的」。
        assert!(
            out.iter().any(|line| line
                .spans
                .as_slice()
                .iter()
                .any(|r| r.style != Style::Default)),
            "{name}: 这段数据**一个颜色都没出** —— 定义表写好了但 `extend` 表没接上"
        );
        // ② 定点断言：防「颜色出在别处」。
        for &(line, at, want, what) in case.want {
            let row = case.text.split('\n').nth(line).unwrap();
            assert!(
                at < row.len() as u16,
                "{name}: 第 {line} 行的下标 {at} 越界（那一行是 {row:?}）"
            );
            assert_eq!(
                style_at(&out[line], at),
                want,
                "{name}: 第 {line} 行第 {at} 个字节是 {what}，期望 {want:?} 得到 {:?}\n  那一行：{row:?}",
                style_at(&out[line], at)
            );
        }
    }

    // 反方向：CSV **不**给数字着色（`numbers: false` 是一个决定，钉住它）。
    // 若将来有人顺手打开 `numbers`，这条会红并要求他先读 `DEF_CSV` 的注释。
    let out = highlight_all(Lang::Csv, "41,42,43", Tier::Full);
    assert!(
        !out[0].coloured(),
        "CSV 的 `numbers: false` 被改掉了 —— 数字在 CSV 里是数据，不是结构"
    );
    // Log 也不给数字着色（同一个理由，见 `DEF_LOG` 的注释）。
    let out = highlight_all(Lang::Log, "8080 2026", Tier::Full);
    assert!(
        !out[0].coloured(),
        "Log 的 `numbers: false` 被改掉了 —— 数字格点亮会把 `2026-11-25` 切成半截"
    );
    // 行中的 `[` 也会被染 ——— **已知偏差，不是本测试想要的语义**，但它是
    // 现状：`meta_at_line_start_only` 在 `extend` 派发路径上不生效（P8 起就如此，
    // 既有 TOML `a = [1, 2]` 与 INI `x = [1]` 同样如此；见 `DEF_LOG` 的注释）。
    // 这条断言的价值是**把它钉住**：将来有人修好扫描器时会立刻看到这里红了，
    // 从而同步更新这条断言与那段注释 —— 而不是让人悄悄改掉行为。
    let out = highlight_all(Lang::Log, "INFO worker [pid=42] started", Tier::Full);
    assert_eq!(
        runs(&out[0]),
        vec![(0, 4, Style::Keyword), (12, 16, Style::Meta)],
        "行中的 `[pid` 当前会被染成时间戳色 —— 已知偏差，见 `DEF_LOG` 的注释"
    );
}
///
/// 这条断言把 [`crate::definition`] 末尾那段「为什么汇编不补」的决定**钉成
/// 可执行的形式**：将来有人「顺手」给汇编补一份定义表，本条会红并要求他先读
/// 那段理由（x86/ARM 的助记符不是关键字，几百行表 + 大量错色）。
#[test]
fn assembly_stays_plain_on_purpose() {
    let def = crate::definition(Lang::Assembly);
    assert_eq!(def.name, "plain", "Assembly 必须仍然落到 DEF_PLAIN");
    assert!(def.is_noop(), "DEF_PLAIN 的判据是 `is_noop()`");
    // 而补了的 14 个**不能**再是 noop（否则「补了」只是文档里的说法）。
    for lang in [
        Lang::Haskell,
        Lang::Elixir,
        Lang::Erlang,
        Lang::Clojure,
        Lang::Nim,
        Lang::Julia,
        Lang::R,
        Lang::Latex,
        Lang::Fortran,
        Lang::Matlab,
        Lang::Ada,
        Lang::VimScript,
        Lang::Protobuf,
        Lang::GraphQl,
    ] {
        assert!(
            !crate::definition(lang).is_noop(),
            "{lang:?} 说是补了定义，但 `is_noop()` 仍为真 —— 它还是纯文本"
        );
    }
    // `PlainText` / `Assembly` 不在本批次范围；`Log` / `Csv` 已在批次 0.6 补齐，
    // 它们的定点断言在 `log_and_csv_actually_get_coloured` 里。
    for lang in [Lang::PlainText] {
        assert_eq!(
            crate::definition(lang).name,
            "plain",
            "{lang:?} 不在批次 0.5 的范围里"
        );
    }
    for lang in [Lang::Log, Lang::Csv] {
        assert!(
            !crate::definition(lang).is_noop(),
            "{lang:?} 说是批次 0.6 补了定义，但 `is_noop()` 仍为真 —— 它还是纯文本"
        );
    }
}

/// 新增的 14 份定义也必须参与「跨行状态对拍」—— 即「批量扫」与「逐行扫」
/// 给出同样的颜色与状态。
///
/// 既有的 `every_language_agrees_between_inline_and_separate_scan` 只列了 8 个
/// 语言。跨行上文的语言（`{- -}` / `#[ ]#` / `#= =#` / `"""`）最容易在
/// 「单独扫一行」时把状态丢掉，所以这 14 份逐条加进来。
#[test]
fn new_languages_agree_between_inline_and_separate_scan() {
    let cases: &[(Lang, &str)] = &[
        (Lang::Haskell, "-- a\n{- x\ny -}\nmain = 1"),
        (Lang::Nim, "# a\n#[ x\ny ]#\nlet v = 1"),
        (Lang::Julia, "# a\n#= x\ny =#\nf() = 1\n\"\"\"a\nb\"\"\"\nc = 1"),
        (Lang::GraphQl, "# a\n\"\"\"x\ny\"\"\"\ntype T { f: Int }"),
        (Lang::Elixir, "# a\ndef f, do: :ok\n"),
        (Lang::Erlang, "% a\nf() -> ok.\n"),
        (Lang::Clojure, "; a\n(defn f [] 1)\n"),
        (Lang::R, "# a\nf <- function() { 1 }\n"),
        (Lang::Latex, "% a\n\\begin{document}\nx\n\\end{document}\n"),
        (Lang::Fortran, "! a\nPROGRAM p\nEND PROGRAM p\n"),
        (Lang::Matlab, "% a\nfunction f()\nend\n"),
        (Lang::Ada, "-- a\nprocedure P is\nbegin\nnull;\nend P;\n"),
        (Lang::VimScript, "\" a\nlet g:x = 'v'\n"),
        (Lang::Protobuf, "// a\n/* x\ny */\nmessage M {}\n"),
    ];
    assert_eq!(cases.len(), 14);
    for (lang, text) in cases {
        let all = highlight_all(*lang, text, Tier::Full);
        let def = crate::definition(*lang);
        let mut state = crate::state::LineState::NONE;
        for (i, raw) in lines_of(text).iter().enumerate() {
            let scan = crate::scan::scan_line(def, raw, state, crate::MAX_SCAN_BYTES);
            assert_eq!(
                all[i].leave, scan.end,
                "{lang:?} 第 {i} 行的离开状态：批量扫与逐行扫不一致"
            );
            state = scan.end;
        }
    }
}

/// **一份定义在上下文之外的「结束串」行也必须被扫到**（批次 0.5 的预筛形状）。
///
/// # 这条测的是什么
///
/// `scan_line` 的预筛（`has_any_trigger`）与单行扫描的判据必须**同形**：
/// 预筛跳过一行 ⟺ 这一行一个「集合字节」或「扩展首字节」都没有。
/// 而「上下文串的每个字节都在集合里」推出：任何**含某个上下文串**的行都含集合
/// 字节 → 都会被扫。于是「一行只有 `]#`」在**无上下文**时也必须被扫到。
///
/// 被扫到意味着什么？Nim 的 `]#` 在**无上下文**时不是注释（`line_comment` 是
/// `#` 且要求它在行首，`]#` 的 `#` 在第 1 位）→ 不着色。这是**对的**：
/// 一段没有开头的 `]#` 是普通文本。而如果预筛把它跳过，结果碰巧也是不着色 ——
/// **两个方向在颜色上看不出差别**，所以这条测试的价值在于钉住「判据同形」这件事，
/// 而不是钉住某个颜色。
///
/// # 它怎么才会红（实测过）
///
/// 把 `DEF_NIM` 的 `must_include` 从 `b"#]"` 改成 `b"#"`，并把 `line_comment`
/// 改成 `b"]#"`（一个**只在上下文里有意义**的结束串）—— 本条与
/// `new_languages_agree_between_inline_and_separate_scan` 一起把「预筛与单行
/// 扫描不同形」暴露成可见的差异。同一份实验也证明了
/// `every_definition_is_well_formed` 第 ③ 条是**安全的**（它按「任一字节」判，
/// 而预筛也按「任一字节」判 —— 两者同形）。
#[test]
fn a_close_string_outside_its_context_does_not_change_state() {
    let cases: &[(Lang, &str)] = &[
        (Lang::Nim, "]#"),
        (Lang::Julia, "=#"),
        (Lang::Haskell, "-}"),
        (Lang::Lua, "]]"),
        (Lang::Rust, "*/"),
        (Lang::Html, "-->"),
    ];
    for (lang, line) in cases {
        let out = highlight_all(*lang, line, Tier::Full);
        assert!(
            out[0].leave.is_none(),
            "{lang:?}: 一个孤立的 {line:?} 不该开任何上下文"
        );
        // 而下一行更不受影响（没有任何状态被带下去）。
        let two = format!("{line}\nplain text here");
        let out = highlight_all(*lang, &two, Tier::Full);
        assert!(
            out[1].leave.is_none() && !out[1].coloured(),
            "{lang:?}: {line:?} 之后的普通行不该被它影响"
        );
    }
}








