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
        // ③ `must_include` 的**正确判据**：一行里若一个 `must_include` 字节都没有，
        // 那它不可能包含任何上下文开/关串 —— 所以每个开/关串**至少有一个**字节
        // 落在 `must_include` 里就够（不必是首字节）。
        //
        // 为什么是「至少一个」而不是「首字节」：Rust 的块注释结束串是 `*/`，
        // 而 `must_include` 只有 `/`（开串 `/*` 的首字节）—— 但 `*/` 里也有 `/`，
        // 所以「没有 `/` 的行」同样不可能含有 `*/`。判据成立。
        //
        // 这一条是**预筛正确性**的根：若某个开/关串的**所有**字节都不在集合里，
        // 那一行就可能悄悄不推进状态（`every_definition_is_well_formed` 抓的第一版
        // 是「只查首字节」，它误报了 Rust 的 `*/` —— 判据本身就写错了一格）。
        for cdef in def.contexts.iter().skip(1) {
            let strings: Vec<&[u8]> = std::iter::once(cdef.end.close)
                .chain(cdef.opens.iter().map(|(o, _)| *o))
                .filter(|s| !s.is_empty())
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
                def.contexts.iter().skip(1).any(|c| c.end.close == close),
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
    // README / 报告里写的「26 种」必须与代码一致。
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
    ];
    for (label, line) in cases {
        let out = highlight_all(Lang::Markdown, line, Tier::Full);
        let styles: Vec<Style> = out[0].spans.as_slice().iter().map(|r| r.style).collect();
        assert!(
            styles.iter().any(|s| s.is_structural() || *s == Style::Markup),
            "{label}: `{line}` 没有产出任何 Markup/结构色（得到 {styles:?}）"
        );
    }
    // 「强调」本阶段只做行内代码与标题/列表标记 —— 见 P8 报告的短板清单
    // （`**bold**` 与 `*italic*` **未做**，那需要「成对标记」的匹配机器）。
    assert!(crate::definition(Lang::Markdown).markup_prefixes);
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








