//! **ROADMAP 切片 D3（§4.4）**：`Enter` 的自动缩进 —— 纯逻辑、零 Win32。
//!
//! # 这一层只回答一个问题
//!
//! > 在**这个位置**按下 `Enter`，要在文档里插入哪一串字节？
//!
//! 它不碰 `Document`、不碰 `Editor`、不碰撤销栈：输出是一个 [`NewlinePlan`]（字节 +
//! 光标落点），插入仍然走 `Editor::insert` — 全项目**唯一**的写路径。所以：
//!
//! - **一个 `Enter` = 一个撤销单元**（一次 `insert` = 一个事务），多光标下也是
//!   如此（`Editor::insert` 从后往前把所有光标写进同一个事务）；
//! - **不碰 IME**：上屏路径（`insert_committed_text`）根本不经过这里；
//! - **不碰粘贴**：粘贴走 `EditKey::Paste`，那是另一条 `insert`；
//! - **不碰软换行 / 折叠**：它们改的是可见行映射，而这里只产出字节。
//!
//! # 规则（这张表是契约）
//!
//! | 光标位置 | 插入什么 |
//! |---|---|
//! | 任意 | `EOL` + **光标所在行的行首空白**（最多 [`MAX_INDENT_BYTES`] 字节） |
//! | 光标前最后一个非空白字节是 `{` / `(` / `[` | 上面那份再加**一级**缩进（[`IndentStyle::unit`]） |
//! | 且光标后第一个非空白字节是**配对的**闭括号 | 再补 `EOL` + 基础空白：闭括号自己落回基缩进（不写第二行，光标停在中间那一行） |
//!
//! 「光标所在行」而不是「上一行」：`Enter` 是**把当前行切开**，新行的起点是光标；
//! 它要跟的是被切开的这一行的缩进。用户把光标放在行尾时，这两者逐字节相同 ——
//! 而那正是这个功能 99% 的用法。
//!
//! # 刻意不做的三件事（写下来，免得被当成缺陷）
//!
//! 1. **不按 `:` 加缩进**（Python / YAML 的块）：那要判断「这一行是不是块首」，
//!    属于语义分析；猜错会让 Python 文件直接 `IndentationError`。宁可只做括号。
//! 2. **不做词法分析**：`"{"`（字符串里的花括号）也会被当成开括号。要精确就得
//!    引入 `codefold::Lex` 那一层的等价物，而它只是「按行首判据」的近似 —— 花括号
//!    在字符串里的概率远低于在代码里的概率，所以这里接受近似。
//! 3. **不重排已有缩进**：`Enter` 只**插入**，不修改光标之前 / 之后已有的字节
//!    （唯一的例外是上面第三条：它在插入序列里多写一段，而不是回去改文档）。
//!
//! # 上界
//!
//! 行首空白最多复制 [`MAX_INDENT_BYTES`]（256）字节。一行的缩进超过 256 字节只可能是
//! 生成物或坏数据；照抄它会让一次 `Enter` 往文档里塞进与一行等长的空白，而
//! `DocSource::read` 一窗最多给 64 KiB —— 那个上界不该由一次按键来触碰。
//!
//! # 红法（每条测试怎么失败）
//!
//! | 测试 | 红法 |
//! |---|---|
//! | `enter_copies_the_line_indent` | 返回空缩进（只插 EOL） |
//! | `an_open_bracket_adds_exactly_one_level` | 忘掉 `unit()`（括号后不加深） |
//! | `tabs_and_spaces_follow_the_files_style` | 无条件用 4 个空格（Makefile 被破坏） |
//! | `splitting_a_pair_outdents_the_closer` | 只插一段（闭括号贴在新内容后面） |
//! | `the_caret_stops_before_the_indent_of_the_second_line` | 光标停在整个插入串之后 |
//! | `a_huge_indent_is_capped` | 去掉 `MAX_INDENT_BYTES` 的截断 |
//! | `a_closing_bracket_without_an_opener_is_not_special` | 把「闭括号」判据放宽成只看闭括号 |
//! | `the_inserted_line_break_is_the_documents_eol` | 硬编码 `\n`（CRLF 文件里混进 LF） |

use crate::indent::IndentStyle;

/// 行首空白的复制上界（见模块文档「上界」）。
pub const MAX_INDENT_BYTES: usize = 256;

// 自动缩进**开不开**（设置项 `auto_indent`，默认开）。
//
// # 为什么是**线程局部**，而不是 `static AtomicBool`
//
// 与 `brackets::enabled()` 同一条思路（调用点在 `Editor::newline` 里，把它塞进
// 签名会顺着一路改下去），但存储位置不同：编辑只发生在 UI 线程，而 `cargo test`
// 每个测试各跑一个线程 —— 用进程级静态量的话，一条「关掉自动缩进」的测试会把
// **并行**跑的别的 `Enter` 测试一起改掉（实测踩过：`enter_over_a_multi_line_…`
// 偶发拿到空缩进）。线程局部让每个测试各有一份，`#[test]` 之间天然隔离。
//
// `plan()` 本身仍然是**纯函数**（`plan_with` 才是接开关的那一个），所以
// 「缩进怎么算」这件事照样可以脱离开关单测。
thread_local! {
    static ENABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// 自动缩进开着吗（设置页「关闭」之后为假）。
pub fn enabled() -> bool {
    ENABLED.with(std::cell::Cell::get)
}

/// 打开 / 关闭自动缩进（设置项改值、启动读设置时各调一次）。
pub fn set_enabled(on: bool) {
    ENABLED.with(|e| e.set(on));
}

/// 按开关选一种计划：[`plan`]（自动缩进）或 [`plain`]（只插 EOL）。
pub fn plan_with(enabled: bool, ctx: &Context<'_>) -> NewlinePlan {
    if enabled {
        plan(ctx)
    } else {
        plain(ctx)
    }
}

/// **关掉自动缩进时**的计划：只插一个 EOL，光标落在新行行首。
///
/// 它与 [`plan`] 的差别就是「不复制行首空白、不按括号加一级、不做闭括号回退」——
/// 也就是 `Enter` 退化成 `insert(doc, eol)` 的老行为。
pub fn plain(ctx: &Context<'_>) -> NewlinePlan {
    NewlinePlan {
        bytes: ctx.eol.to_vec(),
        caret: ctx.eol.len() as u64,
    }
}

/// 一次 `Enter` 要插入的东西。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewlinePlan {
    /// 插入的字节（**总是**以 `EOL` 开头）。
    pub bytes: Vec<u8>,
    /// 插入之后光标相对**插入起点**的偏移（不会超过 `bytes.len()`）。
    pub caret: u64,
}

/// 一次 `Enter` 面对的上下文（全部由 `editor.rs` 从真实文档读出来）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Context<'a> {
    /// 光标所在行的**行首空白**（`0..` 连续的空格与 Tab）。
    pub line_indent: &'a [u8],
    /// 行首到光标之间的字节（含 `line_indent`）。
    pub before_caret: &'a [u8],
    /// 光标之后第一个**非空白**字节（没有 = `None`）。
    pub next_non_space: Option<u8>,
    /// 这个文件怎么缩进（`\t` 还是 N 个空格）。
    pub style: IndentStyle,
    /// 文档的 EOL（`"\n"` / `"\r\n"` / `"\r"`）。
    pub eol: &'a [u8],
}

/// 行首空白（最多 [`MAX_INDENT_BYTES`]）。
fn capped_indent(indent: &[u8]) -> Vec<u8> {
    // 行首空白只有空格与 Tab（调用方保证），所以按字节截断不会切开一个字符。
    indent[..indent.len().min(MAX_INDENT_BYTES)].to_vec()
}

/// 光标之前最后一个非空白字节（只跳空格 / Tab）。
fn last_significant(before: &[u8]) -> Option<u8> {
    before
        .iter()
        .rev()
        .copied()
        .find(|b| *b != b' ' && *b != b'\t')
}

/// 开括号 → 它配对的闭括号。
fn closer_for(open: u8) -> Option<u8> {
    Some(match open {
        b'{' => b'}',
        b'(' => b')',
        b'[' => b']',
        _ => return None,
    })
}

/// 算一次 `Enter` 的计划。
pub fn plan(ctx: &Context<'_>) -> NewlinePlan {
    let indent = capped_indent(ctx.line_indent);
    let opener = last_significant(ctx.before_caret).filter(|b| closer_for(*b).is_some());
    let mut body = indent.clone();
    if opener.is_some() {
        body.extend_from_slice(&ctx.style.unit());
    }
    let mut bytes = Vec::with_capacity(ctx.eol.len() + body.len() * 2);
    bytes.extend_from_slice(ctx.eol);
    bytes.extend_from_slice(&body);
    let caret = bytes.len() as u64;
    // 开括号 + 配对的闭括号紧跟在光标之后：闭括号自己落回基缩进。
    let splits_pair = opener.is_some_and(|open| closer_for(open) == ctx.next_non_space);
    if splits_pair {
        bytes.extend_from_slice(ctx.eol);
        bytes.extend_from_slice(&indent);
    }
    NewlinePlan { bytes, caret }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx<'a>(
        indent: &'a [u8],
        before: &'a [u8],
        next: Option<u8>,
        style: IndentStyle,
        eol: &'a [u8],
    ) -> Context<'a> {
        Context {
            line_indent: indent,
            before_caret: before,
            next_non_space: next,
            style,
            eol,
        }
    }

    const SP4: IndentStyle = IndentStyle {
        tabs: false,
        width: 4,
    };
    const TAB: IndentStyle = IndentStyle {
        tabs: true,
        width: 4,
    };

    /// **P1（`auto_indent` 接线）**：开关关掉时，`Enter` 退化成「只插 EOL」。
    ///
    /// 这条钉的是 [`plan_with`] 的两条分支 —— 缩进、括号加一级、闭括号回退在关掉时
    /// **一个字节都不该出现**，光标落在新行行首（`caret == eol.len()`）。
    #[test]
    fn with_the_switch_off_enter_inserts_only_the_eol() {
        // 开括号之后按 Enter：开着时是 `EOL + 一级缩进`，关掉时只有 `EOL`。
        let c = ctx(b"    ", b"    fn f() {", Some(b'}'), SP4, b"\n");
        let on = plan_with(true, &c);
        assert_ne!(on.bytes, b"\n", "开着时要有缩进");
        let off = plan_with(false, &c);
        assert_eq!(off.bytes, b"\n", "关掉时只插 EOL");
        assert_eq!(off.caret, 1, "光标落在新行行首");
        // CRLF 文件里关掉时也只插它自己的 EOL。
        let crlf = ctx(b"\t", b"\t\t", None, TAB, b"\r\n");
        let off = plan_with(false, &crlf);
        assert_eq!(off.bytes, b"\r\n", "EOL 跟着文档走，与开关无关");
        assert_eq!(off.caret, 2);
        // 与 [`plain`] 逐字节相同（两条入口不许分叉）。
        assert_eq!(off, plain(&crlf));
    }

    #[test]
    fn enter_copies_the_line_indent() {        let p = plan(&ctx(b"    ", b"    foo", None, SP4, b"\n"));
        assert_eq!(p.bytes, b"\n    ");
        assert_eq!(p.caret, 5, "光标在插入串末尾");

        // 顶格行：只插一个 EOL。
        let p = plan(&ctx(b"", b"foo", None, SP4, b"\n"));
        assert_eq!(p.bytes, b"\n");
        assert_eq!(p.caret, 1);
    }

    #[test]
    fn an_open_bracket_adds_exactly_one_level() {
        // 4 空格档：`    if x {` → 复制 4 个空格 + 一级 4 个空格。
        let p = plan(&ctx(b"    ", b"    if x {", None, SP4, b"\n"));
        assert_eq!(p.bytes, b"\n        ");
        // 顶格行开括号：只有一级。
        let p = plan(&ctx(b"", b"fn f(", None, SP4, b"\n"));
        assert_eq!(p.bytes, b"\n    ");
        // 真 Tab 档：复制的 Tab + 一级 Tab。
        let p = plan(&ctx(b"\t", b"\tif x {", None, TAB, b"\n"));
        assert_eq!(p.bytes, b"\n\t\t");
        // 末尾有空格不影响判据（`{   ` 后面也是「开括号之后」）。
        let p = plan(&ctx(b"", b"f() {   ", None, SP4, b"\n"));
        assert_eq!(p.bytes, b"\n    ");
        // `}` 不是开括号。
        let p = plan(&ctx(b"", b"}", None, SP4, b"\n"));
        assert_eq!(p.bytes, b"\n");
    }

    #[test]
    fn tabs_and_spaces_follow_the_files_style() {
        let spaces = plan(&ctx(b"\t", b"\tfoo {", None, SP4, b"\n"));
        assert_eq!(spaces.bytes, b"\n\t    ", "4 空格档：复制的 Tab + 一级 4 个空格");
        let tabs = plan(&ctx(b"  ", b"  foo {", None, TAB, b"\n"));
        assert_eq!(tabs.bytes, b"\n  \t", "真 Tab 档：一级是一个 `\\t`");
    }

    #[test]
    fn splitting_a_pair_outdents_the_closer() {
        let p = plan(&ctx(b"    ", b"    if x {", Some(b'}'), SP4, b"\n"));
        assert_eq!(p.bytes, b"\n        \n    ", "闭括号自己回到基缩进");
        assert_eq!(p.caret, 9, "光标停在中间那一行的末尾");

        let p = plan(&ctx(b"", b"f(", Some(b')'), SP4, b"\n"));
        assert_eq!(p.bytes, b"\n    \n");
        assert_eq!(p.caret, 5);

        // 括号不配对（`(` 后跟 `}`）不特殊处理。
        let p = plan(&ctx(b"", b"f(", Some(b'}'), SP4, b"\n"));
        assert_eq!(p.bytes, b"\n    ");
        assert_eq!(p.caret, 5);
    }

    #[test]
    fn a_closing_bracket_without_an_opener_is_not_special() {
        let p = plan(&ctx(b"    ", b"    foo", Some(b'}'), SP4, b"\n"));
        assert_eq!(p.bytes, b"\n    ", "上一行不是开括号时闭括号不起作用");
        assert_eq!(p.caret, 5);
    }

    #[test]
    fn the_caret_stops_before_the_indent_of_the_second_line() {
        // 复制缩进时：光标在整个插入串之后（缩进之后）。
        let p = plan(&ctx(b"  ", b"  foo", None, SP4, b"\n"));
        assert_eq!(p.caret as usize, p.bytes.len());
        // 拆括号时：光标在**第一段**之后，而不是整个插入串之后。
        let p = plan(&ctx(b"  ", b"  f() {", Some(b'}'), SP4, b"\n"));
        assert!(p.caret < p.bytes.len() as u64, "光标不能跑到闭括号之后");
        assert_eq!(&p.bytes[..p.caret as usize], b"\n      ");
    }

    #[test]
    fn the_inserted_line_break_is_the_documents_eol() {
        let p = plan(&ctx(b"", b"a {", None, SP4, b"\r\n"));
        assert_eq!(p.bytes, b"\r\n    ", "CRLF 文件里插的就是 CRLF");
        let p = plan(&ctx(b"", b"a {", None, SP4, b"\r"));
        assert_eq!(p.bytes, b"\r    ");
    }

    #[test]
    fn a_huge_indent_is_capped() {
        let huge = vec![b' '; MAX_INDENT_BYTES * 4];
        let p = plan(&ctx(&huge, &huge, None, SP4, b"\n"));
        assert_eq!(p.bytes.len(), 1 + MAX_INDENT_BYTES, "复制的行首空白有上界");
        let p = plan(&ctx(&huge, &huge, Some(b'}'), SP4, b"\n"));
        assert_eq!(p.bytes.len(), 1 + MAX_INDENT_BYTES, "开括号 + 闭括号那条路径同样有上界");
    }

    #[test]
    fn a_plan_can_never_be_empty_and_always_starts_with_the_eol() {
        for before in [&b""[..], b"a", b"a{", b"   ", b"\t\t"] {
            for next in [None, Some(b'}'), Some(b'x')] {
                let p = plan(&ctx(b"  ", before, next, SP4, b"\n"));
                assert!(p.bytes.starts_with(b"\n"), "必须以 EOL 开头");
                assert!(p.caret <= p.bytes.len() as u64, "光标不能越过插入串");
            }
        }
    }
}
