//! `preview` 的单测：块级解析、对拍（`highlight` / `outline`）、行内强调、折行、虚拟化、
//! 读取窗口的上界。**零 GDI、零窗口** —— 这是本模块「纯逻辑」那条纪律的落点。

use super::*;

// ══════════════════════════════════════════════════════════════════════
// 工具
// ══════════════════════════════════════════════════════════════════════

/// 把一段 Markdown 切成块（文档第一行是 0 行）。
fn parse(src: &str) -> Vec<Block> {
    blocks(src.as_bytes(), 0).0
}

/// 每种块的种类序列（便于一眼看出「切成什么了」）。
fn kinds(src: &str) -> Vec<Kind> {
    parse(src).into_iter().map(|b| b.kind).collect()
}

/// 一个**假**的字节来源：记下每次读了多少、读了几次。**也**自增 `PREVIEW_READS`
/// —— 与真来源（`app::DocSource`）同一条纪律，于是单测能用同一个计数器断言语义。
struct FakeSource {
    data: Vec<u8>,
    /// 每一行的行首偏移（0 基）。
    line_offsets: Vec<u64>,
    total_read_bytes: u64,
}

impl FakeSource {
    fn new(data: &[u8]) -> Self {
        let mut line_offsets = vec![0u64];
        for (i, b) in data.iter().enumerate() {
            if *b == b'\n' && i + 1 < data.len() {
                line_offsets.push(i as u64 + 1);
            }
        }
        Self {
            data: data.to_vec(),
            line_offsets,
            total_read_bytes: 0,
        }
    }
}

impl BlockSource for FakeSource {
    fn len(&self) -> u64 {
        self.data.len() as u64
    }

    fn read(&mut self, offset: u64, len: u32) -> Vec<u8> {
        PREVIEW_READS.fetch_add(1, Ordering::Relaxed);
        let from = (offset as usize).min(self.data.len());
        let to = (from + len as usize).min(self.data.len());
        let slice = self.data[from..to].to_vec();
        self.total_read_bytes += slice.len() as u64;
        slice
    }

    fn offset_of_line(&mut self, line: u64) -> Option<u64> {
        self.line_offsets.get(line as usize).copied()
    }

    fn total_lines(&mut self) -> Option<u64> {
        Some(self.line_offsets.len() as u64)
    }
}

// ══════════════════════════════════════════════════════════════════════
// 1. 块级解析：五种块 + 行号
// ══════════════════════════════════════════════════════════════════════

#[test]
fn the_five_block_kinds_are_recognised() {
    // 首批要求的那五种块，一段小语料里各来一个。
    let src = concat!(
        "# 标题\n",       // 0 Heading(1)
        "\n",
        "一段话。\n",     // 2 Paragraph
        "\n",
        "- 列表项\n",     // 4 ListItem(Bullet)
        "\n",
        "```rust\n",      // 6..8 Code
        "let x = 1;\n",
        "```\n",
        "\n",
        "| a | b |\n",    // 10 TableRow
    );
    let bs = parse(src);
    assert_eq!(
        bs.iter().map(|b| (b.kind, b.first_line)).collect::<Vec<_>>(),
        vec![
            (Kind::Heading, 0),
            (Kind::Paragraph, 2),
            (Kind::ListItem, 4),
            (Kind::Code, 6),
            (Kind::TableRow, 10),
        ],
        "五种块的行号必须是**缓冲行**（0 基）：{bs:#?}"
    );
    // 标题层级、列表标记、代码块语言名各自要对。
    assert_eq!(bs[0].level, 1);
    assert_eq!(bs[2].list.map(|l| l.mark), Some(ListMark::Bullet));
    assert_eq!(bs[3].lang.as_deref(), Some("rust"));
    assert_eq!(bs[3].content, "let x = 1;", "代码块的内容不含围栏行");
    assert_eq!(bs[3].first_line, 6, "代码块的 first 是**开围栏**那一行");
    assert_eq!(bs[3].last_line, 8, "代码块的 last 是**关围栏**那一行");
}

#[test]
fn headings_use_the_outline_criterion_and_carry_levels() {
    // 判据必须与大纲**同一个函数**，所以这里只断言「它真的用了那个函数」的后果：
    // 每一种写法在大纲那边是/不是标题，在这里必须一致。
    let cases: &[(&str, Option<u8>)] = &[
        ("# h1", Some(1)),
        ("## h2", Some(2)),
        ("###### h6", Some(6)),
        ("####### 七连", None),
        ("#tag", None),
        ("#", None),
        ("# ", Some(1)),
        ("   ### 三空格", Some(3)),
        ("    # 四空格", None),
        ("##\tTab", None),
    ];
    for (line, want) in cases {
        let src = format!("{line}\n");
        let bs = parse(&src);
        let got = bs.iter().find(|b| b.kind == Kind::Heading).map(|b| b.level);
        assert_eq!(got, *want, "`{line}` 的标题判定与大纲不一致");
        // 再直接问大纲一次 —— 「两边同值」是这一条的全部意义。
        assert_eq!(
            got.is_some(),
            crate::outline::heading_level(line.as_bytes()).is_some(),
            "`{line}`：预览与 `outline::heading_level` 分叉了"
        );
    }
}

#[test]
fn a_heading_keeps_its_inline_markup_for_the_renderer() {
    // `content` 是**渲染后**的显示文字（标记剥掉），`inlines` 的段表覆盖它 ——
    // 于是绘制层既能画强调，又不会把 `**` 画出来。
    let bs = parse("## **粗** 与 `代码` ##\n");
    assert_eq!(bs.len(), 1);
    assert_eq!(bs[0].content, "粗 与 代码", "行尾闭合串与行内标记都要剥掉");
    assert_eq!(
        bs[0]
            .inlines
            .spans
            .iter()
            .filter(|s| s.style != InlineStyle::Plain)
            .count(),
        2,
        "粗体与行内代码各一段"
    );
    // 段表的文字与样式对得上。
    let c = &bs[0].content;
    let styled: Vec<(&str, InlineStyle)> = bs[0]
        .inlines
        .spans
        .iter()
        .filter(|s| s.style != InlineStyle::Plain)
        .map(|s| (&c[s.start..s.end], s.style))
        .collect();
    assert_eq!(
        styled,
        vec![("粗", InlineStyle::Bold), ("代码", InlineStyle::Code)]
    );
}

#[test]
fn fence_blocks_never_leak_structure_from_inside() {
    // 围栏里的 `#` / `|` / `- ` 都不是结构 —— 与大纲的 `split_lines` 同一条状态机。
    //
    // 注意语料里**不放** `~~~`：`` ``` `` 与 `~~~` 可以互相关闭是本项目三处共有的
    // 已知限制（行状态只有 1 字节，记不住「开的是哪种字符」）。这里刻意用一份
    // **单一围栏字符**的语料，测的是「围栏里的结构不外泄」这一件事。
    let src = concat!(
        "```\n",
        "# 不是标题\n",
        "- 不是列表\n",
        "| 不是表格 |\n",
        "```\n",
        "# 是标题\n",
    );
    let bs = parse(src);
    assert_eq!(bs[0].kind, Kind::Code);
    assert_eq!(bs[0].content, "# 不是标题\n- 不是列表\n| 不是表格 |");
    assert_eq!(
        bs.iter()
            .filter(|b| b.kind == Kind::Heading)
            .map(|b| b.content.as_str())
            .collect::<Vec<_>>(),
        vec!["是标题"],
        "围栏外的 `#` 仍然是标题"
    );
}

#[test]
fn mixed_fence_characters_can_close_each_other_like_highlight_does() {
    // **已知限制，如实钉住**：`` ``` `` 开的围栏能被 `~~~` 关掉（反之亦然）。
    // 三处（`outline::split_lines` / `highlight::scan_inside_context_from` / 本模块）
    // 都是同一个行为 —— 因为行状态只有 1 字节，记不住「开的是哪种字符」。
    // 这条测试的意义是：若有人只改了**其中一处**（比如让预览记住开的那种字符），
    // 三处就会分叉，而那时这条会红（提示去对齐另外两处，而不是单边修复）。
    let src = "```\ncode\n~~~\n# 围栏外\n";
    let bs = parse(src);
    assert_eq!(
        bs.iter()
            .filter(|b| b.kind == Kind::Heading)
            .map(|b| b.content.as_str())
            .collect::<Vec<_>>(),
        vec!["围栏外"],
        "`~~~` 关掉了 ``` ``` ``` 开的围栏（与 highlight / outline 同一个行为）"
    );
    // 大纲对同一份语料给**同一个**答案（它也只认「任何围栏行翻转」）。
    let outline: Vec<u64> = crate::outline::parse(src.as_bytes())
        .0
        .iter()
        .map(|n| n.line)
        .collect();
    assert_eq!(outline, vec![4], "大纲也认为只有第 4 行是标题");
}

#[test]
fn tilde_fences_open_and_close_like_backticks() {
    // 4.1 修过的那条分叉（`18063ac`）：`~~~` 必须与 `` ``` `` 一样能开能关。
    let src = "~~~\n# 在里面\n~~~\n# 在外面\n";
    let bs = parse(src);
    assert_eq!(bs[0].kind, Kind::Code);
    assert_eq!(bs[0].content, "# 在里面");
    assert_eq!(
        bs.iter()
            .filter(|b| b.kind == Kind::Heading)
            .map(|b| b.content.as_str())
            .collect::<Vec<_>>(),
        vec!["在外面"]
    );
    // 语言名同样读得出来。
    let bs = parse("~~~python\nx\n~~~\n");
    assert_eq!(bs[0].lang.as_deref(), Some("python"));
}

#[test]
fn crlf_lines_are_stripped_before_every_criterion() {
    // Windows 上的 Markdown 大多是 CRLF。`\r` 不剥会让围栏「永远关不掉」，
    // 后面整份文档都成了代码（`outline::crlf_fences_still_open_and_close` 同一个坑）。
    let src = "# 标题\r\n\r\n```\r\ncode\r\n```\r\n\r\n段落\r\n";
    let bs = parse(src);
    assert_eq!(
        bs.iter().map(|b| b.kind).collect::<Vec<_>>(),
        vec![Kind::Heading, Kind::Code, Kind::Paragraph]
    );
    assert_eq!(bs[1].content, "code", "代码内容里不该留 `\\r`");
    assert_eq!(bs[2].content, "段落");
}

#[test]
fn list_markers_match_the_highlight_prefix_table() {
    // `- ` / `* ` / `+ ` / `1. ` / `1) ` / 任务框 —— 判据抄自
    // `highlight::scan::scan_markup_prefix`。
    let cases: &[(&str, Option<ListMark>, usize)] = &[
        ("- a", Some(ListMark::Bullet), 2),
        ("* a", Some(ListMark::Bullet), 2),
        ("+ a", Some(ListMark::Bullet), 2),
        ("- [ ] a", Some(ListMark::Task(false)), 5),
        ("- [x] a", Some(ListMark::Task(true)), 5),
        ("- [X] a", Some(ListMark::Task(true)), 5),
        ("1. a", Some(ListMark::Ordered(1)), 3),
        ("42) a", Some(ListMark::Ordered(42)), 4),
        // 反例：这些都是**不是**列表的（高亮那边同样不认）。
        ("-a", None, 0),
        ("- ", Some(ListMark::Bullet), 2),
        ("1.5", None, 0),
        ("1.a", None, 0),
        ("---", None, 0),
        ("    - a", None, 0), // 4 空格 = 缩进代码块
    ];
    for (line, want, width) in cases {
        let got = list_marker(line.as_bytes());
        assert_eq!(
            got.map(|l| l.mark),
            *want,
            "`{line}` 的列表判定不对（得到 {got:?}）"
        );
        if want.is_some() {
            assert_eq!(got.unwrap().width, *width, "`{line}` 的标记宽度不对");
        }
    }
}

#[test]
fn list_labels_are_what_the_renderer_draws() {
    assert_eq!(
        list_marker(b"- a").unwrap().label(),
        "\u{2022}",
        "无序列表画 •"
    );
    assert_eq!(
        list_marker(b"7. a").unwrap().label(),
        "7.",
        "有序列表画文件里写的那个数（不是第几个）"
    );
    assert_eq!(list_marker(b"- [ ] a").unwrap().label(), "\u{2610}");
    assert_eq!(list_marker(b"- [x] a").unwrap().label(), "\u{2611}");
}

#[test]
fn rules_and_setext_are_not_headings() {
    // 与大纲的取舍一致：`---` 是分隔线（`outline` 不认 Setext，理由写在它的模块文档）。
    for src in ["---\n", "***\n", "___\n", "  ---  \n"] {
        assert_eq!(kinds(src), vec![Kind::Rule], "`{src:?}` 应该是分隔线");
    }
    // 反例：2 个不是分隔线（CommonMark 要求 ≥3）。
    assert_ne!(kinds("--\n"), vec![Kind::Rule]);
    // Setext：`标题` + `===` —— 大纲不认它，预览也不认。
    let bs = parse("标题\n===\n");
    assert!(
        bs.iter().all(|b| b.kind != Kind::Heading),
        "Setext 不能变成标题（与大纲一致）"
    );
}

#[test]
fn table_rows_are_only_lines_that_start_with_a_pipe() {
    // 判据 = `scan_markup_prefix` 的 `b'|'` 分支（行首是 `|`）。
    assert_eq!(kinds("| a | b |\n"), vec![Kind::TableRow]);
    // 反例：`|` 不在行首 → 不是表格（`a | b` 是正文，C 的位或 / shell 的管道）。
    assert_eq!(kinds("a | b\n"), vec![Kind::Paragraph]);
    // 一行里有多个 `|` 但不在行首：同样不是（与 `scan` 一致）。
    assert_eq!(kinds("x | y | z\n"), vec![Kind::Paragraph]);
}

#[test]
fn table_alignment_comes_from_the_delimiter_row() {
    let bs = parse("| 左 | 中 | 右 |\n| --- | :-: | ---: |\n| a | b | c |\n");
    assert_eq!(bs.len(), 3);
    assert_eq!(bs[0].kind, Kind::TableRow);
    assert!(bs[0].aligns.is_none(), "表头不是分隔行");
    assert_eq!(bs[1].kind, Kind::TableRow);
    assert_eq!(
        bs[1].aligns,
        Some(vec![Align::Left, Align::Center, Align::Right]),
        "分隔行给出三列的对齐"
    );
    assert_eq!(bs[1].content, "", "分隔行不画文字（它画一条线）");
    assert_eq!(bs[2].kind, Kind::TableRow);
    assert_eq!(bs[2].cells.len(), 3, "三格");
    // 格子的内容是 ` a ` / ` b ` / ` c `（两端空格由绘制层 trim）。
    let c = &bs[2].content;
    let (s, e) = bs[2].cells[0];
    assert_eq!(&c[s..e], " a ");
}

#[test]
fn cell_splitting_respects_escaped_pipes() {
    let line = b"| a \\| b | c |";
    let cells = split_cells(line);
    assert_eq!(cells.len(), 2, "`\\|` 不是分隔符");
    let text = std::str::from_utf8(line).unwrap();
    assert_eq!(&text[cells[0].0..cells[0].1], " a \\| b ");
    assert_eq!(&text[cells[1].0..cells[1].1], " c ");
}

#[test]
fn quotes_nest_and_strip_their_marker() {
    assert_eq!(quote_depth(b"> a"), 1);
    assert_eq!(quote_depth(b">> a"), 2);
    assert_eq!(quote_depth(b"> > a"), 2);
    assert_eq!(quote_depth(b"a > b"), 0);
    let bs = parse("> 引用里的一段\n");
    assert_eq!(bs[0].kind, Kind::Paragraph);
    assert_eq!(bs[0].quote, 1);
    assert_eq!(bs[0].content, "引用里的一段", "`> ` 不该画出来");
    // **引用里的标题不是标题** —— 与大纲对齐（`outline::parse` 把 `heading_level`
    // 作用在整行上，行首是 `>` 所以不算标题）。这正是对拍测试抓到的那处分叉：
    // 若预览在这里判成标题，大纲侧栏就少一节而预览多一个标题。
    let bs = parse("> ## 引用里的标题\n");
    assert_eq!(
        bs[0].kind,
        Kind::Paragraph,
        "`> ## x` 在预览与大纲里都是段落（不是标题）"
    );
    assert_eq!(bs[0].content, "## 引用里的标题", "`> ` 剥掉，`##` 留在文字里");
    // 而大纲对同一行的答案也必须是「不是标题」—— 两边同时断言，分叉立刻红。
    assert!(
        crate::outline::parse("> ## 引用里的标题\n".as_bytes())
            .0
            .is_empty(),
        "大纲也不认引用里的标题（预览必须跟着它）"
    );
}

// ══════════════════════════════════════════════════════════════════════
// 2. 对拍：与 `highlight` / `outline` **同一个判据**
// ══════════════════════════════════════════════════════════════════════

/// 拿一份语料**同时**问两边：本模块认为哪些行是标题、`outline::parse` 认为哪些行是标题。
///
/// 这是本批次最重要的一条对拍 —— 4.1 与 `highlight` 之间那条 `~~~` 分叉（`18063ac`
/// 之前）就是「两处各写一份判据」的直接后果，而预览是**第三处**调用点。
#[test]
fn heading_blocks_agree_with_the_outline_crate() {
    let src = concat!(
        "# 真标题\n",
        "```\n",
        "# 围栏里\n",
        "```\n",
        "~~~\n",
        "## 波浪围栏里\n",
        "~~~\n",
        "## 围栏外\n",
        "    # 四空格\n",
        "   ### 三空格\n",
        "#tag\n",
        "####### 七连\n",
        "#\n",
        "# \n",
        "> ## 引用里的标题\n",
        "```\n",
        "# 末尾未闭合围栏\n",
    );
    let ours: std::collections::BTreeSet<u64> = parse(src)
        .iter()
        .filter(|b| b.kind == Kind::Heading)
        .map(|b| b.first_line)
        .collect();
    let theirs: std::collections::BTreeSet<u64> = crate::outline::parse(src.as_bytes())
        .0
        .iter()
        // 大纲的行号是 **1 基**，预览是 0 基 —— 换算只有这一处。
        .map(|n| n.line - 1)
        .collect();
    assert_eq!(
        ours, theirs,
        "预览与大纲对「哪些行是标题」有分歧\n  预览：{ours:?}\n  大纲：{theirs:?}"
    );
    // 而且**必须**有标题（否则「两边都是空集合」这种假绿也能过）。
    assert!(!ours.is_empty(), "语料里的真标题必须被认出来");
    assert!(ours.len() >= 4, "至少四个：h1、h2、三空格、引用里的");
}

/// 标题**正文的边界**必须与大纲一致（大纲再剥一层标记，所以这里剥完再比）。
#[test]
fn the_heading_text_matches_the_outline_crate() {
    let cases = [
        "# 简单",
        "## **粗** 标题",
        "### `代码` 标题",
        "#### 带闭合串 ##",
        "##### 带尾随空格 ###  ",
        "###### C# 不是闭合串",
        "# 带 [链接](a.md) 的标题",
        "#   前导空格很多",
    ];
    for case in cases {
        let src = format!("{case}\n");
        let ours = parse(&src)
            .into_iter()
            .find(|b| b.kind == Kind::Heading)
            .map(|b| crate::outline::strip_inline(&b.content))
            .expect("是标题");
        let theirs = crate::outline::parse(src.as_bytes())
            .0
            .first()
            .map(|n| n.text.clone())
            .expect("大纲也认");
        assert_eq!(ours, theirs, "`{case}` 的标题正文与大纲不一致");
    }
}

/// 拿一份语料**同时**问两边：块级判据 vs `highlight` 的 Markdown 行首扫描。
///
/// # 判据怎么对齐
///
/// `highlight` 没有「这是什么块」这个 API —— 它的输出是**颜色区间**。Markdown 的
/// `scan_markup_prefix` 用 `Style::Markup` 标「行首结构」，于是可以问：
///
/// | 问题 | 判据（高亮侧） |
/// |---|---|
/// | `line` 是标题吗 | 整行被涂成 `Markup` 且行首是 `#` |
/// | `line` 是列表项吗 | 行首那一小段被涂成 `Markup`（符号 + 一个空格）|
/// | `line` 是表格行吗 | 这一行的某些 `\|` 被涂成 `Markup` |
/// | `line` 在代码围栏里吗 | **整行都是 `Style::Default`**（`CTX_MARKDOWN` 编号 1 不响应任何标记）|
///
/// 第二条与第三条的「整行」不成立（列表只标前缀、表格只标竖线），所以它们的判据
/// 是「**行首那段**是不是 Markup」—— 与 `scan_markup_prefix` 的返回值语义相同。
///
/// # 它怎么才会红
///
/// ① `is_fence` 的「≤3 前导空格 / 3 连以上」被改；
/// ② 块级解析的围栏状态机被删（围栏里的 `#` 会变成标题）；
/// ③ `list_marker` 的「符号后必须有空格」被改（`-x` 变成列表）；
/// ④ `is_table_row` 的「行首是 `|`」被改成「行里有 2 个 `|`」。
#[test]
fn the_block_kinds_agree_with_the_highlight_prefix_scanner() {
    let src = concat!(
        "# 标题\n",
        "- 列表项\n",
        "1. 有序\n",
        "- [x] 任务\n",
        "| a | b |\n",
        "> 引用\n",
        "正文段落\n",
        "```\n",
        "# 围栏里的标题\n",
        "- 围栏里的列表\n",
        "```\n",
        "    # 四空格\n",
        "-x 不是列表\n",
        "---\n",
    );
    let lines: Vec<&[u8]> = src
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).as_bytes())
        .collect();
    let marks = highlight_line_styles(&lines);
    for (i, line) in lines.iter().enumerate() {
        if line.is_empty() {
            continue;
        }
        let at = i as u64;
        let bs = parse(src);
        let block = bs.iter().find(|b| b.first_line == at || (b.first_line <= at && b.last_line >= at));
        let Some(block) = block else {
            continue;
        };
        let markup = &marks[i];
        match block.kind {
            // **围栏里的行**：高亮把整行涂成 `Default`（编号 1 的上下文不响应任何标记）。
            Kind::Code => {
                let only_default = markup.iter().all(|s| *s == projectdocs_highlight::Style::Default);
                assert!(
                    only_default || line.iter().all(|b| *b == b'`' || *b == b'~'),
                    "第 {i} 行：预览说是代码块，高亮却把它涂成了 {markup:?}（{line:?}）"
                );
            }
            Kind::Heading => {
                assert!(
                    markup.iter().all(|s| *s == projectdocs_highlight::Style::Markup),
                    "第 {i} 行：预览说是标题，高亮却没有整行涂 Markup（{:?}）",
                    line
                );
            }
            Kind::ListItem => {
                assert_eq!(
                    markup.first(),
                    Some(&projectdocs_highlight::Style::Markup),
                    "第 {i} 行：预览说是列表项，高亮的行首却不是 Markup（{:?}）",
                    line
                );
            }
            Kind::Rule => {
                assert_eq!(
                    markup.first(),
                    Some(&projectdocs_highlight::Style::Markup),
                    "第 {i} 行：预览说是分隔线，高亮的行首却不是 Markup（{:?}）",
                    line
                );
            }
            Kind::TableRow => {
                let pipes = line.iter().filter(|b| **b == b'|').count();
                let marked = markup
                    .iter()
                    .filter(|s| **s == projectdocs_highlight::Style::Markup)
                    .count();
                assert!(
                    marked >= pipes,
                    "第 {i} 行：预览说是表格行（{pipes} 个竖线），高亮只标了 {marked} 处"
                );
            }
            Kind::Paragraph => {
                // 引用与纯正文：高亮最多标行首那一个 `>`（引用）或什么都不标。
                let lead_markup = markup.first() == Some(&projectdocs_highlight::Style::Markup);
                assert!(
                    !lead_markup || quote_depth(line) > 0,
                    "第 {i} 行：预览说是段落，高亮却把行首标成了结构（{:?}）",
                    line
                );
            }
        }
    }
    // 语料里五种块都得出现（否则上面那个循环可能一次都没断言到东西）。
    let seen: std::collections::BTreeSet<&str> = parse(src)
        .iter()
        .map(|b| match b.kind {
            Kind::Heading => "h",
            Kind::Paragraph => "p",
            Kind::ListItem => "li",
            Kind::Code => "code",
            Kind::TableRow => "table",
            Kind::Rule => "rule",
        })
        .collect();
    for want in ["h", "p", "li", "code", "table", "rule"] {
        assert!(seen.contains(want), "语料必须覆盖 {want}（实际 {seen:?}）");
    }
}

/// 逐行问 `highlight::Engine`：这一行的**每个字节**是什么样式。
///
/// 与 `outline::tests::highlight_markup_lines` 同一个做法（它也走 `unit_starts` 把
/// **码元**映回字节 —— 第一版按字节数直接比，于是中文行假红）。
fn highlight_line_styles(lines: &[&[u8]]) -> Vec<Vec<projectdocs_highlight::Style>> {
    use projectdocs_highlight::Style;
    let units: Vec<u16> = lines
        .iter()
        .map(|b| {
            let n = String::from_utf8_lossy(b).encode_utf16().count();
            u16::try_from(n).unwrap_or(u16::MAX)
        })
        .collect();
    let rows: Vec<projectdocs_highlight::LineIn<'_>> = lines
        .iter()
        .enumerate()
        .map(|(i, b)| projectdocs_highlight::LineIn {
            line_no: i as u64,
            bytes: b,
            unit_count: units[i],
            is_long: false,
        })
        .collect();
    let mut engine = projectdocs_highlight::Engine::new(
        projectdocs_text::Lang::Markdown,
        projectdocs_text::Tier::Full,
    );
    let out = engine.highlight_screen(0, &rows, |_| None);
    let mut result = Vec::with_capacity(lines.len());
    for (row, spans) in rows.iter().zip(out.iter()) {
        // 每个字节的样式：默认 `Default`，被区间盖住的取那个区间。
        let mut styles = vec![Style::Default; row.bytes.len()];
        let mut starts = Vec::new();
        projectdocs_highlight::attach::unit_starts(row.bytes, row.unit_count, &mut starts)
            .unwrap_or_default();
        let covered = row.bytes.len().min(projectdocs_highlight::syntax::SPAN_BYTES);
        let byte_of = |unit: u16| -> usize {
            starts
                .get(unit as usize)
                .copied()
                .unwrap_or(starts.len() as u32)
                .min(covered as u32) as usize
        };
        for run in spans.spans.as_slice() {
            let from = byte_of(run.start);
            let to = byte_of(run.end).min(row.bytes.len());
            for s in styles.iter_mut().take(to).skip(from) {
                *s = run.style;
            }
        }
        result.push(styles);
    }
    result
}

// ══════════════════════════════════════════════════════════════════════
// 3. 行内强调
// ══════════════════════════════════════════════════════════════════════

/// 把段表摊成 `(文字, 样式)` 便于逐条断言。
///
/// 段表的下标是**渲染之后**的字符串（标记已被剥掉）—— 那正是绘制层要的东西，
/// 所以断言直接按它切。
fn segs(text: &str) -> Vec<(String, InlineStyle)> {
    let (out, inl) = render_inline(text);
    inl.spans
        .iter()
        .map(|s| (out[s.start..s.end].to_string(), s.style))
        .collect()
}

/// 渲染之后的显示文字（标记剥掉、转义还原）。
fn shown(text: &str) -> String {
    render_inline(text).0
}

#[test]
fn bold_italic_and_both_are_recognised() {
    assert_eq!(
        segs("a **b** c"),
        vec![
            ("a ".to_string(), InlineStyle::Plain),
            ("b".to_string(), InlineStyle::Bold),
            (" c".to_string(), InlineStyle::Plain),
        ]
    );
    assert_eq!(
        segs("a *b* c"),
        vec![
            ("a ".to_string(), InlineStyle::Plain),
            ("b".to_string(), InlineStyle::Italic),
            (" c".to_string(), InlineStyle::Plain),
        ]
    );
    assert_eq!(
        segs("***x***"),
        vec![("x".to_string(), InlineStyle::BoldItalic)]
    );
    // 紧挨着的两段不同样式**不合并**。
    assert_eq!(
        segs("**a** *b*"),
        vec![
            ("a".to_string(), InlineStyle::Bold),
            (" ".to_string(), InlineStyle::Plain),
            ("b".to_string(), InlineStyle::Italic),
        ]
    );
}

#[test]
fn a_mismatched_closer_is_a_documented_limitation() {
    // `**a***b*`：开 `**`（粗体）之后的 `***` 是三连，**不是**两连的闭合。
    // CommonMark 会把它拆成「关粗体 + 开斜体」，那需要强调**栈**；预览首批只做
    // 一层（与 `highlight::scan_emphasis` 的「一行两个位」同一个取舍）。
    // 这里断言的是**承认这件事**：整段按字面画，而不是画出一个错的样式。
    assert_eq!(
        segs("**a***b*"),
        vec![("**a***b*".to_string(), InlineStyle::Plain)],
        "长度不匹配的闭合串按字面画（不猜、也不把后面染错）"
    );
}

#[test]
fn a_multiplying_star_is_not_emphasis() {
    // 与 `highlight::scan_emphasis` 的「开标记左边不能紧贴字母/数字」同一条：
    // `a*b` 是乘号、`x*y` 是文件名。
    assert_eq!(segs("a*b*c"), vec![("a*b*c".to_string(), InlineStyle::Plain)]);
    // `a ** b ** c` 里那两个 `**` 两边都是空白 → 不是标记。
    assert_eq!(
        segs("a ** b ** c"),
        vec![("a ** b ** c".to_string(), InlineStyle::Plain)]
    );
}

#[test]
fn an_unclosed_marker_is_literal_in_the_preview() {
    // **与正文高亮有意不同的一处**（见 `parse_inlines` 的文档）：
    // 正文允许强调跨行（用户正在打字时不让光标后面崩），预览把未闭合的标记画成字面。
    assert_eq!(
        segs("**没闭合"),
        vec![("**没闭合".to_string(), InlineStyle::Plain)],
        "预览里未闭合的标记必须原样显示（不是把后面整段染粗）"
    );
    assert_eq!(segs("*x"), vec![("*x".to_string(), InlineStyle::Plain)]);
}

#[test]
fn inline_code_keeps_its_content_and_is_measured_verbatim() {
    assert_eq!(
        segs("用 `fn parse()` 试试"),
        vec![
            ("用 ".to_string(), InlineStyle::Plain),
            ("fn parse()".to_string(), InlineStyle::Code),
            (" 试试".to_string(), InlineStyle::Plain),
        ]
    );
    // 代码里的 `*` 不是标记。
    assert_eq!(
        segs("`a * b`"),
        vec![("a * b".to_string(), InlineStyle::Code)]
    );
    // 双反引号也是合法的定界符，且必须**同样长度**闭合（与 `outline::find_tick_run` 同一条）。
    assert_eq!(
        segs("``a`b``"),
        vec![("a`b".to_string(), InlineStyle::Code)]
    );
    // 没有闭合：反引号是正文。
    assert_eq!(segs("a ` b"), vec![("a ` b".to_string(), InlineStyle::Plain)]);
    // 比正文的 64 字节位图宽得多的行也要正确（`StyleBits` 的上界与本模块无关）。
    let long = format!("`{}`", "x".repeat(300));
    assert_eq!(segs(&long), vec![("x".repeat(300), InlineStyle::Code)]);
}

#[test]
fn escapes_are_resolved_in_the_preview() {
    // 与大纲相反（它保留 `\*`）—— 理由见 `render_inline` 的文档。
    //
    // 渲染之后 `\*` **就是** `*`，且它不开启强调（所以整段是 Plain）。
    assert_eq!(shown("\\*不是斜体\\*"), "*不是斜体*");
    assert_eq!(
        segs("\\*不是斜体\\*"),
        vec![("*不是斜体*".to_string(), InlineStyle::Plain)],
        "转义之后不该有强调段"
    );
    // 被转义的 `*` 不会开启强调：两个都转义 → 没有任何非 Plain 段。
    assert!(render_inline("\\*x\\*")
        .1
        .spans
        .iter()
        .all(|s| s.style == InlineStyle::Plain));
}

#[test]
fn inlines_cover_the_whole_string_without_gaps() {
    // 绘制层一次循环画完的前提：段表首尾相接、无空隙、覆盖**渲染后**的全文。
    for text in [
        "",
        "plain",
        "**a**b",
        "a`b`c*d*e",
        "***x*** 尾巴",
        "没有标记的一整段中文，带标点。",
        "  两个前导空格",
    ] {
        let (out, inl) = render_inline(text);
        let mut cursor = 0usize;
        for s in &inl.spans {
            assert_eq!(s.start, cursor, "`{text}` 的段表有间隙或重叠（渲染后 {out:?}）");
            assert!(s.end > s.start);
            cursor = s.end;
        }
        assert_eq!(cursor, out.len(), "`{text}` 的段表没覆盖到结尾");
    }
    // 标记确实被剥掉了（`**a**b` → `ab`）。
    assert_eq!(shown("**a**b"), "ab");
}

#[test]
fn every_inline_style_maps_to_its_highlight_colour() {
    // 0.3 的成果：三个强调样式在 5 套主题里各有一个颜色。这里断言**映射**对得上，
    // 于是「预览用的是什么颜色」由 `theme.syntax.get()` 一处决定。
    use projectdocs_highlight::Style;
    assert_eq!(InlineStyle::Plain.highlight(), Style::Default);
    assert_eq!(InlineStyle::Bold.highlight(), Style::Bold);
    assert_eq!(InlineStyle::Italic.highlight(), Style::Italic);
    assert_eq!(InlineStyle::BoldItalic.highlight(), Style::BoldItalic);
    assert_eq!(InlineStyle::Code.highlight(), Style::Markup);
    // 字形请求与 `Style::has_bold/has_italic` 同源（一处判据）。
    assert!(InlineStyle::Bold.wants_bold_glyph());
    assert!(!InlineStyle::Bold.wants_italic_glyph());
    assert!(InlineStyle::Italic.wants_italic_glyph());
    assert!(InlineStyle::BoldItalic.wants_bold_glyph());
    assert!(InlineStyle::BoldItalic.wants_italic_glyph());
    assert!(!InlineStyle::Code.wants_bold_glyph(), "行内代码不要真粗体");
    assert!(!InlineStyle::Plain.wants_bold_glyph());
    // 5 套主题里三个强调色都与正文色不同（0.3 的契约，预览也要它成立）。
    for theme in crate::theme::Theme::ALL {
        for s in [InlineStyle::Bold, InlineStyle::Italic, InlineStyle::BoldItalic] {
            assert_ne!(
                theme.syntax.get(s.highlight()),
                theme.syntax.default_fg(),
                "{}: {:?} 的颜色等于正文色 → 预览里看不出强调",
                "主题",
                s
            );
        }
    }
}

// ══════════════════════════════════════════════════════════════════════
// 4. 折行与虚拟化
// ══════════════════════════════════════════════════════════════════════

#[test]
fn wrapping_splits_on_columns_not_bytes() {
    // 一个汉字 2 列：`cols = 4` 时一行放两个汉字。
    let mut out = Vec::new();
    wrap("世界和平", 4, &mut out);
    assert_eq!(out.len(), 2);
    assert_eq!(&"世界和平"[out[0].0..out[0].1], "世界");
    assert_eq!(&"世界和平"[out[1].0..out[1].1], "和平");
    // 宽度 0 时不死循环（硬断一个字符）。
    wrap("abc", 0, &mut out);
    assert!(!out.is_empty(), "宽度 0 也必须产出至少一行");
    assert_eq!(out.len(), 3);
}

#[test]
fn wrapping_prefers_breaking_at_whitespace() {
    let mut out = Vec::new();
    wrap("hello world again", 12, &mut out);
    // 第一行断在空格**之后**（`hello ` 6 列，加 `world` 5 列 = 11 列放得下）。
    assert_eq!(&"hello world again"[out[0].0..out[0].1], "hello world ");
    assert_eq!(&"hello world again"[out[1].0..out[1].1], "again");
    // 折出来的每一段拼起来必须等于原文（没有丢字节、没有重复）。
    let joined: String = out
        .iter()
        .map(|(s, e)| &"hello world again"[*s..*e])
        .collect();
    assert_eq!(joined, "hello world again");
}

#[test]
fn a_long_paragraph_wraps_and_a_code_block_does_not() {
    let src = "这一行很长很长很长很长很长很长\n\n```\n一条很长的代码行，超宽也不折\n```\n";
    let bs = parse(src);
    let cols = 10u32; // 很窄：长段落必然折成多行
    let f = flow(&bs, cols, 0, 100, None);
    let para_rows = f
        .rows
        .iter()
        .filter(|r| f.blocks[r.block].kind == Kind::Paragraph)
        .count();
    assert!(para_rows > 1, "长段落必须折成多行（实际 {para_rows} 行）");
    let code_rows = f
        .rows
        .iter()
        .filter(|r| f.blocks[r.block].kind == Kind::Code)
        .count();
    assert_eq!(code_rows, 1, "代码块**不折行**（超出由绘制层裁掉）");
}

#[test]
fn flow_only_touches_the_visible_slice() {
    // 虚拟化的核心断言：要一屏 3 行，就只有 3 行（而文档有 300 个块）。
    let mut src = String::new();
    for i in 0..300 {
        src.push_str(&format!("第 {i} 段\n\n"));
    }
    let bs = parse(&src);
    assert_eq!(bs.len(), 300);
    let f = flow(&bs, 80, 0, 3, None);
    assert_eq!(f.rows.len(), 3, "只摊 3 行");
    // 每一行都指向**真的**块（下标不越界）。
    for row in &f.rows {
        assert!(row.block < f.blocks.len());
    }
    // 总行数（不折行时段落 = 1 行）与块数相同。
    assert_eq!(total_rows(&bs, 80), 300);
}

#[test]
fn flow_can_start_in_the_middle_and_keeps_coordinates() {
    let bs = parse("# a\n\n段落 1\n\n段落 2\n\n段落 3\n");
    // 块：0=# a, 1=段落 1, 2=段落 2, 3=段落 3（行 0/2/4/6）。
    // 折行行号 2 = 第 2 块 = 「段落 2」。
    let f = flow(&bs, 80, 2, 2, None);
    assert_eq!(f.rows.len(), 2);
    assert_eq!(f.top, 2, "top 是**折行行号**（不是块下标）");
    assert_eq!(f.blocks[f.rows[0].block].content, "段落 2");
    assert_eq!(f.blocks[f.rows[1].block].content, "段落 3");
}

#[test]
fn flow_rows_are_consistent_with_total_rows() {
    // 「窗口里第 k 行」必须等于「全量摊平的第 first + k 行」—— 否则滚动会跳。
    let mut src = String::new();
    for i in 0..40 {
        src.push_str(&format!("段落 {i} 的内容会比较长所以它会折行折成两行以上\n\n"));
    }
    let bs = parse(&src);
    let cols = 20u32;
    let all = total_rows(&bs, cols);
    assert!(all > 40, "窄宽度下必须折行（实际 {all} 行）");
    for first in [0u64, 1, 7, all / 2, all - 1] {
        let f = flow(&bs, cols, first, 3, Some(all));
        assert_eq!(f.rows.len(), 3.min(all.saturating_sub(first) as usize));
        assert_eq!(f.total, Some(all));
    }
}

#[test]
fn index_of_line_finds_the_block_by_binary_search() {
    let bs = parse("# a\n\n# b\n\n# c\n");
    assert_eq!(bs.len(), 3);
    assert_eq!(index_of_line(&bs, 0), Some(0), "第 0 行属于第 0 块");
    assert_eq!(index_of_line(&bs, 2), Some(1));
    assert_eq!(index_of_line(&bs, 4), Some(2));
    assert_eq!(index_of_line(&bs, 99), Some(2), "越界给最后一块");
}

#[test]
fn flow_line_of_buffer_line_is_the_scroll_sync_primitive() {
    // 4.4 的地基：缓冲行 → 预览的折行行号。这里只断言「单调不减」与「块首对得上」。
    let bs = parse("# a\n\n段落\n\n段落\n\n段落\n");
    let cols = 80u32;
    let mut last = 0u64;
    for line in 0..7u64 {
        let at = flow_line_of_buffer_line(&bs, cols, line);
        assert!(at >= last, "行号必须单调不减（line={line}）");
        last = at;
    }
    assert_eq!(flow_line_of_buffer_line(&bs, cols, 0), 0, "第 0 块从第 0 行开始");
}

#[test]
fn block_row_counts_are_independent_of_the_window() {
    // 代码块摊 N 行、段落摊 1 行（不折时）—— 与视口无关。
    let bs = parse("```\na\nb\nc\n```\n\n段落\n");
    assert_eq!(bs[0].natural_rows(), 3, "代码块三行内容");
    assert_eq!(bs[1].natural_rows(), 1);
    assert_eq!(total_rows(&bs, 1000), 4);
}

// ══════════════════════════════════════════════════════════════════════
// 5. 读取窗口：**不吃全文**
// ══════════════════════════════════════════════════════════════════════

/// 造一份 `n` 个「段落 + 空行」的 Markdown（每段约 40 字节）。
fn big_markdown(blocks: usize) -> Vec<u8> {
    let mut s = String::with_capacity(blocks * 48);
    for i in 0..blocks {
        s.push_str(&format!("## 第 {i} 节\n\n这一段是第 {i} 节的内容，几十个字节。\n\n"));
    }
    s.into_bytes()
}

#[test]
fn the_window_reader_never_reads_the_whole_file() {
    // **本批次最重要的一条实测**：同一份「一屏」的读取成本，在 1 万块与 10 万块的
    // 文档上必须**同一个量级** —— 而且远小于文件大小。
    let small = big_markdown(10_000);
    let large = big_markdown(100_000);
    assert!(large.len() > 10 * small.len(), "两份文档差一个数量级");

    let mut s_src = FakeSource::new(&small);
    let mut l_src = FakeSource::new(&large);
    let a = window_from(&mut s_src, 0, 40);
    let b = window_from(&mut l_src, 0, 40);
    // ① 都是从头读，字节数必须相近（不是「随文件变大」）。
    assert!(
        b.read_bytes <= a.read_bytes + 4096,
        "大文档的窗口读取量涨了：小 {:?} vs 大 {:?}",
        a.read_bytes,
        b.read_bytes
    );
    // ② 而且都远小于文件本身。
    assert!(
        b.read_bytes * 10 < large.len() as u64,
        "窗口读取 {:?} 字节，文件 {:?} 字节 —— 这不是「不进全文」",
        b.read_bytes,
        large.len()
    );
    // ③ 读到的那段必须真的能解析出块（不是空窗口假绿）。
    let (bs, _) = blocks(&b.bytes, b.first_line);
    assert!(!bs.is_empty(), "窗口里必须有块");
}

#[test]
fn scrolling_to_the_middle_reads_a_window_not_a_file() {
    // 滚到 10 万块文档的中段：读量 ≈ 回看窗口 + 一屏。
    let large = big_markdown(100_000);
    let mut src = FakeSource::new(&large);
    let middle = 50_000u64 * 4; // 中段的某个缓冲行
    let w = window_from(&mut src, middle, 40);
    assert!(
        w.read_bytes <= u64::from(LOOKBACK_BYTES) + 64 * 1024,
        "中段滚一屏读了 {:?} 字节（上界 = 回看 {:?} + 一屏）",
        w.read_bytes,
        LOOKBACK_BYTES
    );
    assert!(
        (w.read_bytes as usize) < large.len() / 10,
        "读量 {:?} 相对文件 {:?} 太大",
        w.read_bytes,
        large.len()
    );
    // 读到的窗口里行号要与请求的位置对得上（否则预览会显示别处的内容）。
    let (bs, _) = blocks(&w.bytes, w.first_line);
    assert!(!bs.is_empty());
    assert!(
        bs[0].first_line <= middle,
        "窗口第一块的行号 {} 必须在请求行 {middle} 之前（含）",
        bs[0].first_line
    );
}

#[test]
fn the_window_starts_at_a_safe_boundary_so_fences_are_knows() {
    // 从一个**代码块中间**的行开始读：回看必须找一个围栏行，于是「进入时在代码里」
    // 这件事是知道的 —— 而不是把代码内容当成段落。
    let mut src = String::new();
    src.push_str("# 标题\n\n");
    src.push_str("```\n");
    for i in 0..200 {
        src.push_str(&format!("code line {i}\n"));
    }
    src.push_str("```\n\n后面的段落\n");
    let mut s = FakeSource::new(src.as_bytes());
    // 请求第 100 行（在代码块里）。
    let w = window_from(&mut s, 100, 10);
    let (bs, _) = blocks(&w.bytes, w.first_line);
    assert!(
        bs.iter().any(|b| b.kind == Kind::Code),
        "从代码块中间进入时，块级状态必须仍然是「在代码块里」：{bs:#?}"
    );
}

#[test]
fn the_window_reads_increment_the_counter_once_per_call() {
    // 计数器不是死的：一次 `window_from` 至少读两次（回看 + 前向）。
    //
    // `PREVIEW_READS` 是**进程级**计数器，而 `cargo test` 默认多线程 —— 与本模块
    // 其他读字节的测试排队（与 `outline::outline_reads_lock` 同一个坑、同一个修法：
    // 断言的是**恰好等于**，并发别人的一次读就会让它变成 2）。
    let _serial = reads_lock();
    let data = big_markdown(100);
    let mut src = FakeSource::new(&data);
    let before = reads();
    let w = window_from(&mut src, 0, 10);
    let after = reads();
    assert!(w.reads >= 1);
    assert_eq!(after - before, w.reads, "每一次 `read` 都必须让计数器加一");
    assert!(after > before, "读了东西，计数器必须变");
}

/// 让所有断言「恰好读了几次」的测试串行（`PREVIEW_READS` 是进程级计数器）。
fn reads_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[test]
fn an_empty_document_reads_nothing() {
    let mut src = FakeSource::new(b"");
    let before = reads();
    let w = window_from(&mut src, 0, 10);
    assert_eq!(w.reads, 0, "空文档不该读任何字节");
    assert_eq!(w.read_bytes, 0);
    assert!(w.bytes.is_empty());
    assert_eq!(reads(), before);
}

#[test]
fn the_window_bytes_end_on_a_line_boundary() {
    // 末尾必须是整行（否则最后一个块会带半行）。
    let data = big_markdown(1000);
    let mut src = FakeSource::new(&data);
    let w = window_from(&mut src, 0, 20);
    assert!(
        w.bytes.last() == Some(&b'\n'),
        "窗口必须以换行结尾（否则最后一行是半行）"
    );
}

// ══════════════════════════════════════════════════════════════════════
// 6. 上界
// ══════════════════════════════════════════════════════════════════════

#[test]
fn block_parsing_stops_at_the_upper_bound() {
    let mut src = String::new();
    for i in 0..(MAX_BLOCKS + 100) {
        src.push_str(&format!("段 {i}\n\n"));
    }
    let (bs, truncated) = blocks(src.as_bytes(), 0);
    assert_eq!(bs.len(), MAX_BLOCKS, "认到上界就停");
    assert!(truncated, "撞上界必须**如实**报（不静默截断）");
}

#[test]
fn a_single_huge_line_does_not_walk_the_whole_input() {
    // 一行 200 KB 的「段落」：截到 `MAX_LINE` 就够判「它不是标题 / 不是表格」。
    let mut line = vec![b'a'; 200 * 1024];
    line.push(b'\n');
    let (bs, _) = blocks(&line, 0);
    assert_eq!(bs.len(), 1);
    assert_eq!(bs[0].kind, Kind::Paragraph);
    assert!(
        bs[0].content.len() <= MAX_LINE,
        "超长段落的内容要截到 MAX_LINE（实际 {}）",
        bs[0].content.len()
    );
}

#[test]
fn an_arbitrary_byte_stream_never_panics() {
    // 不得 panic、不得崩溃（`layout::tests::invalid_utf8_never_panics…` 同一条纪律）。
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    for _ in 0..300 {
        let mut data = Vec::new();
        for _ in 0..200 {
            seed ^= seed >> 12;
            seed ^= seed << 25;
            seed ^= seed >> 27;
            data.push((seed.wrapping_mul(0x2545_F491_4F6C_DD1D) % 256) as u8);
        }
        let (bs, _) = blocks(&data, 0);
        // 折行 + 摊平也不能 panic。
        let f = flow(&bs, 40, 0, 30, None);
        for row in &f.rows {
            let b = &f.blocks[row.block];
            assert!(row.end <= b.content.len(), "区间越界：{:?}", row);
            assert!(row.start <= row.end);
        }
    }
}
