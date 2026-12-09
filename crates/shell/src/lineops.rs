//! **ROADMAP 切片 D2（§4.4）**：行操作最小集 —— 纯逻辑、零 Win32、零 `Document`。
//!
//! # 这一层是什么
//!
//! 「复制行 / 删除行 / 上下移动 / 排序 / 去重 / trim / 大小写 / 注释切换」八件事都不
//! 认识窗口、也不认识 `Document`：它们只面对**一块字节 + 它的几何**，输出**一个**
//! 替换计划。`editor.rs` 只负责把这块几何读出来、把计划塞进一个事务，`app.rs` 只
//! 负责按键与命令。判断留在这里，是因为这里能一个字节一个字节地断言。
//!
//! ```text
//!   几何（editor.rs 读）                  计划（本模块）              写入（editor.rs）
//!   ───────────────────                  ─────────────             ───────────────
//!   Geometry { start, end, bytes,        plan(op, geometry, ..)     doc.replace(..)
//!              eol, prev, next,      →   → Plan { start, end,   →   doc.end_edit()
//!              carets }                    bytes, carets }           Editor::caret = ..
//! ```
//!
//! # 操作表（这张表就是契约）
//!
//! | 操作 | 作用对象 | 改写什么 | 光标落到哪 |
//! |---|---|---|---|
//! | [`LineOp::Duplicate`] | 块 | 块原样再写一遍 | 副本里同一列 |
//! | [`LineOp::Delete`] | 块 | 整块删掉 | 块首（原位置） |
//! | [`LineOp::MoveUp`] | 块 | 与上一行交换 | 上移一行、同列 |
//! | [`LineOp::MoveDown`] | 块 | 与下一行交换 | 下移一行、同列 |
//! | [`LineOp::Sort`] | 块 | 按字节升序重排 | 块首 |
//! | [`LineOp::Dedupe`] | 块 | 去掉**后面**的重复行（保留首现、保序） | 块首 |
//! | [`LineOp::Trim`] | 块 | 去每行行尾空白 | 同列（左移被删的字节数） |
//! | [`LineOp::Upper`] / [`LineOp::Lower`] | 块 | 逐行换大小写 | 同列（按变换后的前缀长度） |
//! | [`LineOp::ToggleComment`] | 块 | 每行**有效的**非空行加 / 去注释前缀 | 同列（前缀插入 / 删除的位移） |
//!
//! # 三条必须写下来的边界（验收点名的三件事）
//!
//! 1. **选区跨行**：选区覆盖的每一行都算在内 —— 判据是「光标 `anchor` 与 `head` 之间
//!    的每一行」，**不含** `head` 恰好在下一行行首时的那一行（与 `Editor::selected_line_starts`
//!    的既有口径逐字一致：`last = head - 1`）。
//! 2. **最后一行没有换行**：块的「尾部是否带 EOL」是**不变量** —— 进来时没有，出去时
//!    也没有（[`assemble`] 的 `ends_with_eol`）。所以「排序 / 复制 / 移动」都不会
//!    在文件尾凭空多出一行空行。删除块的末行且它没有 EOL 时，**连同上一行的 EOL
//!    一起删**（[`delete_span`]）—— 否则会留下一行多余的空白。
//! 3. **混合 EOL**：每行**原样保留自己那一份 EOL**；只有「新造出来的行尾」（复制出来
//!    的副本、把无 EOL 的末行挪到中间、排序后需要补行尾的位置）才用文档 EOL。
//!
//! # 多光标：合并成一个块
//!
//! 切片 D 的风险条目原文是「行操作与多光标/列选择的组合语义容易出错；先做单光标 +
//! 单行，再推广」。这里的取舍是：**所有光标覆盖的行合并成一个块**（最小行首 ~ 最大
//! 行尾），整块一次性变换，光标按同一张映射表平移。
//!
//! 为什么不是「每个光标各做一次」：删除行 2 与行 10 时，两个独立块从后往前删是正确的，
//! 但「排序」在两个块上根本没有共同含义（块内的相对顺序与块间顺序冲突）；而
//! 「一次按键 = 一个撤销单元」在多次局部改写上更难保证。合并成一个块让八种操作共享
//! 同一条代码路径与同一条断言。
//!
//! 边界写在 FEATURES「现在不能干什么」里：**多光标的行操作不是逐光标各做一次**。
//!
//! # 排序 / 去重为什么把光标收到块首
//!
//! 重排之后「原来那一段字节现在在第几个位置」只有一个自洽答案：它可能在块内任何
//! 一行，也可能被去重删掉。与其猜一个「跟着走」的落点（并在重复行上给出歧义），
//! 不如把光标收到块首 —— 那是用户下一步最可能看的位置，而且**可预测**。
//!
//! # 注释前缀按语言给
//!
//! [`comment_prefix`] 只回答「这个语言的**行注释**是什么」。答不出来的语言（HTML /
//! CSS / Markdown / 纯文本……）返回 `None`，命令随之禁用并给出原因
//! （`commands::disabled_reason`）。不拿 `<!-- -->` 冒充行注释：那会让「切换注释」
//! 在 HTML 里产出不属于任何一种注释语法的字节。
//!
//! # 红法（每条测试怎么失败 —— 测试名与 `lineops/tests.rs` 逐字对应）
//!
//! | 测试 | 红法 |
//! |---|---|
//! | `duplicate_writes_the_block_twice_and_lands_on_the_copy` | 复制时无条件给最后一行补 EOL（文件尾多一个空行） |
//! | `delete_removes_the_block_and_never_leaves_a_blank_last_line` | 删末行时不吞上一行的 EOL（留下一行空白） |
//! | `move_up_and_down_swap_exactly_one_neighbour_line` | 移动范围算错成 `end - 1`（少吞一个字节） |
//! | `sort_and_dedupe_take_the_same_block_and_collapse_the_caret` | 排序后无条件按「块以 EOL 结尾」组装 |
//! | `trim_only_touches_the_ends_of_lines` | trim 也吃掉行内空白 |
//! | `case_mapping_is_exact_for_ascii_and_uses_unicode_otherwise` | 只做 ASCII 大小写（`ä` 不变） |
//! | `toggle_comment_round_trips_and_keeps_the_indent` | 反注释时不识别「缩进 + 前缀」 |
//! | `blank_lines_are_never_commented` | 给空行也插前缀（产生只有注释符的行） |
//! | `mixed_eol_is_preserved_and_only_new_breaks_use_the_doc_eol` | 用 `geometry.eol` 重写所有行尾（混合 EOL 被抹平） |
//! | `a_plan_never_reaches_outside_the_block_and_its_neighbours` | 计划区间越出「块 + 两侧邻居」 |
//! | `the_same_input_always_gives_the_same_plan` | 计划里混进随机 / 全局状态 |
//! | `a_block_over_the_line_cap_is_refused` | 去掉 [`MAX_LINEOP_LINES`] 的上界（419 万行会被排/去重） |
//! | `dedupe_handles_a_huge_block_without_quadratic_time` | `Dedupe` 用 `Vec::contains`（O(n²)） |
//! | `a_word_prefix_never_swallows_the_first_letters_of_a_word` | 前缀判据只看 `starts_with`（`REMOVE` → `OVE`） |
//! | `whitespace_only_lines_are_never_commented` | 只判 `is_empty()`（`"   "` 也被加前缀） |
//!
//! 另外三条**行为**由 `crates/shell/src/editor/tests.rs` 的
//! `every_line_op_is_exactly_one_undo_unit` / `every_line_op_is_refused_on_a_readonly_document`
//! / `line_ops_keep_the_missing_final_newline` 守着（它们需要真 `Document`）。

use projectdocs_text::Lang;

/// **切片 D2**：一次行操作最多处理多少行。
///
/// # 为什么字节上界（`Editor::line_op` 的 8 MiB）不够
///
/// 8 MiB 的**短行**块可以有几百万行（`"\n\n\n…"` 约 419 万行）。`Sort` 是
/// O(n log n)、`Dedupe` 是 O(n)（用 `HashSet`），但两者都要为每行分配一份
/// `Vec<u8>`/`OutLine` —— 419 万行会把主线程顶住几百毫秒，而用户按的是**一个**
/// 菜单项。20 万行已经是「一次能看完、能改完」的量级；撞界拒绝并给原因，而不是
/// 让窗口看起来卡死。
pub const MAX_LINEOP_LINES: usize = 200_000;

/// 行操作的最小集。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineOp {
    /// 复制当前块（同一块再写一遍）。
    Duplicate,
    /// 删除当前块。
    Delete,
    /// 与上一行交换。
    MoveUp,
    /// 与下一行交换。
    MoveDown,
    /// 按字节升序排序。
    Sort,
    /// 去掉重复行（保留首次出现、保持原顺序）。
    Dedupe,
    /// 去掉每行行尾的空格 / 制表符。
    Trim,
    /// 全部转大写。
    Upper,
    /// 全部转小写。
    Lower,
    /// 切换行注释。
    ToggleComment,
}

impl LineOp {
    /// 给状态栏 / 菜单用的一句话。
    ///
    /// 生产路径目前只在**测试**里读它（菜单文字来自 `commands::meta`，那里是同一套
    /// 中文标签的第二份 —— 两处都由 `commands` 的交叉断言守着）。留着它是因为
    /// 「一次行操作被拒绝时该说什么」迟早要一个名字，而写死字符串的地方只该有一处。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn label(self) -> &'static str {
        match self {
            LineOp::Duplicate => "复制行",
            LineOp::Delete => "删除行",
            LineOp::MoveUp => "上移行",
            LineOp::MoveDown => "下移行",
            LineOp::Sort => "排序行",
            LineOp::Dedupe => "去重行",
            LineOp::Trim => "去行尾空白",
            LineOp::Upper => "转为大写",
            LineOp::Lower => "转为小写",
            LineOp::ToggleComment => "切换注释",
        }
    }
}

/// 块的邻居行（上一行 / 下一行）—— 整行字节（含它自己的 EOL，若有）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Neighbour {
    /// 这一行在文档里的行首偏移。
    pub start: u64,
    /// 整行字节（正文 + EOL）。
    pub bytes: Vec<u8>,
}

/// 一次行操作面对的**几何**：块本身 + 邻居 + 光标。
///
/// 全部字段都由 `editor.rs` 从**真实文档**读出来（一块 + 至多两行邻居，读量与
/// 文件大小无关）。本结构自身不做任何 IO —— 于是单测可以直接构造它。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Geometry {
    /// 块首行的行首偏移。
    pub start: u64,
    /// 块尾偏移（末行的 EOL 之后；末行无 EOL 时就是文件长度）。
    pub end: u64,
    /// `start..end` 的原始字节。
    pub bytes: Vec<u8>,
    /// 文档的 EOL（`"\n"` / `"\r\n"` / `"\r"`）—— 只在**新造行尾**时使用。
    pub eol: Vec<u8>,
    /// 上一行（`None` = 块从文档第 0 行开始）。
    pub prev: Option<Neighbour>,
    /// 下一行（`None` = 块一直延伸到文件尾）。
    pub next: Option<Neighbour>,
    /// 每个光标在文档坐标里的偏移（主光标在第一个）。
    pub carets: Vec<u64>,
}

/// 一个要落进文档的替换计划。**一个计划 = 一个撤销单元**。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// 替换区间起点。
    pub start: u64,
    /// 替换区间终点（等于 `start` = 纯插入）。
    pub end: u64,
    /// 替换成什么字节。
    pub bytes: Vec<u8>,
    /// 改完之后每个光标的新偏移（与 `Geometry::carets` 同序）。
    pub carets: Vec<u64>,
}

/// 一次行操作的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// 有改动，照这个计划落盘。
    Plan(Plan),
    /// 没有任何变化（空块、排序本来就对、行首没有可 trim 的空白……）。
    Unchanged,
    /// 被拒绝，带一句给用户看的原因（例如「没有这个语言的注释前缀」）。
    Refused(&'static str),
}

/// 一行（正文与它自己的 EOL 分开存）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct InLine {
    /// 绝对偏移（文档坐标）。
    start: u64,
    text: Vec<u8>,
    eol: Vec<u8>,
}

/// 组装用的一行：正文 + EOL + 「它来自输入的第几行」。
#[derive(Debug, Clone, PartialEq, Eq)]
struct OutLine {
    text: Vec<u8>,
    eol: Vec<u8>,
    origin: usize,
}

/// 尾部的 EOL 长度（0 / 1 / 2）。
fn trailing_eol_len(bytes: &[u8], doc_eol: &[u8]) -> u64 {
    if !doc_eol.is_empty() && bytes.len() >= doc_eol.len() && bytes.ends_with(doc_eol) {
        return doc_eol.len() as u64;
    }
    if bytes.ends_with(b"\r\n") {
        return 2;
    }
    if bytes.ends_with(b"\n") || bytes.ends_with(b"\r") {
        return 1;
    }
    0
}

/// 把一块字节切成行（每行保留自己的 EOL）。块尾的空 EOL 行**不**单独成行。
fn split_block(bytes: &[u8], start: u64) -> Vec<InLine> {
    let mut out: Vec<InLine> = Vec::new();
    let mut line_start = 0usize;
    let mut line_offset = start;
    let mut i = 0usize;
    while i < bytes.len() {
        let eol_len = match bytes[i] {
            b'\r' if bytes.get(i + 1) == Some(&b'\n') => 2,
            b'\r' | b'\n' => 1,
            _ => {
                i += 1;
                continue;
            }
        };
        let eol = bytes[i..i + eol_len].to_vec();
        out.push(InLine {
            start: line_offset,
            text: bytes[line_start..i].to_vec(),
            eol,
        });
        i += eol_len;
        line_start = i;
        line_offset = start + i as u64;
    }
    if line_start < bytes.len() || out.is_empty() {
        out.push(InLine {
            start: line_offset,
            text: bytes[line_start..].to_vec(),
            eol: Vec::new(),
        });
    }
    out
}

/// 组装：按位置分配行尾，**块的尾部 EOL 是否出现是不变量**。
///
/// 返回 `(字节, 每一行在块内的相对起点)`。
fn assemble(lines: &[OutLine], ends_with_eol: bool, doc_eol: &[u8]) -> (Vec<u8>, Vec<u64>) {
    let mut bytes = Vec::new();
    let mut starts = Vec::with_capacity(lines.len());
    let last = lines.len().saturating_sub(1);
    for (i, line) in lines.iter().enumerate() {
        starts.push(bytes.len() as u64);
        bytes.extend_from_slice(&line.text);
        if i != last {
            // 块中间的行必须有行尾：自己没有就用文档 EOL 补。
            if line.eol.is_empty() {
                bytes.extend_from_slice(doc_eol);
            } else {
                bytes.extend_from_slice(&line.eol);
            }
        } else if ends_with_eol {
            // 末行：只有「块本来以 EOL 结尾」才补行尾。
            if line.eol.is_empty() {
                bytes.extend_from_slice(doc_eol);
            } else {
                bytes.extend_from_slice(&line.eol);
            }
        }
    }
    (bytes, starts)
}

/// 光标 → `(输入行下标, 行内列)`。
fn locate(lines: &[InLine], at: u64) -> (usize, u64) {
    let mut pick = 0usize;
    for (i, line) in lines.iter().enumerate() {
        let end = line.start + (line.text.len() + line.eol.len()) as u64;
        if at >= line.start {
            pick = i;
        }
        if at < end {
            return (i, at.saturating_sub(line.start).min(line.text.len() as u64));
        }
    }
    let line = &lines[pick];
    (pick, at.saturating_sub(line.start).min(line.text.len() as u64))
}

/// 输出里第一个来自 `origin` 的那一行的相对起点；找不到就退到下一行，再不行退到块尾。
fn mapped_start(starts: &[u64], lines: &[OutLine], origin: usize, block_len: u64) -> u64 {
    let mut fallback = block_len;
    for (i, line) in lines.iter().enumerate() {
        if line.origin == origin {
            return starts.get(i).copied().unwrap_or(block_len);
        }
        if line.origin > origin {
            fallback = fallback.min(starts.get(i).copied().unwrap_or(block_len));
        }
    }
    fallback
}

/// 按列变换算新列（`f` 作用于行首到光标的那一段）。
fn transform_col(text: &[u8], col: u64, f: &dyn Fn(&[u8]) -> Vec<u8>) -> u64 {
    let cut = (col as usize).min(text.len());
    f(&text[..cut]).len() as u64
}

/// 大小写变换：合法 UTF-8 走 Unicode，否则逐字节 ASCII。
fn case_bytes(bytes: &[u8], upper: bool) -> Vec<u8> {
    match std::str::from_utf8(bytes) {
        Ok(s) => {
            if upper {
                s.to_uppercase().into_bytes()
            } else {
                s.to_lowercase().into_bytes()
            }
        }
        Err(_) => bytes
            .iter()
            .map(|b| if upper { b.to_ascii_uppercase() } else { b.to_ascii_lowercase() })
            .collect(),
    }
}

/// 一行去掉行尾空白之后的长度。
fn trim_len(text: &[u8]) -> usize {
    let mut n = text.len();
    while n > 0 && matches!(text[n - 1], b' ' | b'\t') {
        n -= 1;
    }
    n
}

/// 行首纯空白之后的列（注释前缀插在这儿）。
fn indent_len(text: &[u8]) -> usize {
    text.iter().take_while(|&&b| b == b' ' || b == b'\t').count()
}

/// **这个语言的行注释前缀**；没有（或不该硬塞）就 `None`。
///
/// 表格的判据是「这一族语言**真有一条以该前缀开头的行注释**」。故意留空的：
/// HTML / XML / CSS / SCSS / Markdown / JSON / CSV / Diff / 纯文本 —— 它们只有
/// 块注释或根本没有注释；拿 `<!--` 当行前缀会写出不是注释的字节。
pub fn comment_prefix(lang: Lang) -> Option<&'static str> {
    use Lang::*;
    Some(match lang {
        Rust | C | Cpp | CSharp | Java | Kotlin | Scala | Go | Swift | ObjC | JavaScript
        | TypeScript | Jsx | Jsonc | Dart | Zig | Groovy | Php | Gradle | Protobuf | GraphQl => {
            "//"
        }
        Python | Ruby | Perl | R | Shell | PowerShell | Yaml | Toml | Makefile | CMake
        | Dockerfile | Elixir | Nim | Julia | VimScript => "#",
        Lua | Sql | Haskell | Ada => "--",
        Erlang | Latex => "%",
        Clojure | Ini => ";",
        Fortran => "!",
        Matlab => "%",
        Batch => "REM",
        Assembly | Json | Css | Scss | Html | Xml | Markdown | Diff | Log | Csv | PlainText => {
            return None;
        }
    })
}

/// 切出计划：`(start, end, bytes, carets)`，并把「与原文逐字节相同」判成 `Unchanged`。
///
/// # 为什么比较里**不含光标**
///
/// 「文档一个字节都没变」时不该压一个撤销单元，也不该把光标挪走 —— 典型例子是
/// 「已经排好序的块再排一次」：用户按了 `Ctrl+Shift+Y`，结果光标跳到块首，是一件
/// 纯粹的意外。所以判据只看字节。
fn finish(g: &Geometry, start: u64, end: u64, bytes: Vec<u8>, carets: Vec<u64>) -> Outcome {
    if start == g.start && end == g.end && bytes == g.bytes {
        return Outcome::Unchanged;
    }
    Outcome::Plan(Plan {
        start,
        end,
        bytes,
        carets,
    })
}

/// 删除块时要替换的区间：块末行**没有** EOL 且前面还有内容时，把上一行的 EOL 一起删。
///
/// 返回 `(start, end, 该区间替换成什么)`。
fn delete_span(g: &Geometry, lines: &[InLine]) -> (u64, u64, Vec<u8>) {
    let last_has_eol = lines.last().is_some_and(|l| !l.eol.is_empty());
    match (&g.prev, last_has_eol) {
        (Some(prev), false) => {
            let cut = trailing_eol_len(&prev.bytes, &g.eol) as usize;
            (prev.start, g.end, prev.bytes[..prev.bytes.len() - cut].to_vec())
        }
        _ => (g.start, g.end, Vec::new()),
    }
}

/// 算一次行操作的计划。
///
/// `comment` 只有 [`LineOp::ToggleComment`] 用得到；其余操作传 `None`。为 `None` 而
/// 操作是 `ToggleComment` 时返回 [`Outcome::Refused`]（命令层已经把这种情况禁用并
/// 给了原因，这里是第二道保险）。
pub fn plan(op: LineOp, g: &Geometry, comment: Option<&str>) -> Outcome {
    let lines = split_block(&g.bytes, g.start);
    // **行数上界**（见 [`MAX_LINEOP_LINES`]）：八种操作共用这一道门。
    if lines.len() > MAX_LINEOP_LINES {
        return Outcome::Refused("选中的行太多（上界 20 万行），先用搜索或折叠缩小范围");
    }
    let ends_with_eol = lines.last().is_some_and(|l| !l.eol.is_empty());
    let carets = if g.carets.is_empty() { vec![g.start] } else { g.carets.clone() };
    match op {
        LineOp::Duplicate => {
            let mut out: Vec<OutLine> = lines
                .iter()
                .enumerate()
                .map(|(i, l)| OutLine {
                    text: l.text.clone(),
                    eol: l.eol.clone(),
                    origin: i,
                })
                .collect();
            out.extend(out.clone());
            // 第一份（原块）在组装后可能比原来长一个 EOL（末行原本没有行尾时必须补
            // 一个，否则两份会连成一行）。副本相对它的起点就是第一份的长度。
            let mut first_half = out.clone();
            first_half.truncate(lines.len());
            let (first_bytes, _) = assemble(&first_half, true, &g.eol);
            let (bytes, starts) = assemble(&out, ends_with_eol, &g.eol);
            let shift = first_bytes.len() as u64;
            let new_carets = carets
                .iter()
                .map(|c| {
                    let (li, col) = locate(&lines, *c);
                    let rel = mapped_start(&starts, &out, li, g.bytes.len() as u64);
                    g.start + rel + shift + col
                })
                .collect();
            finish(g, g.start, g.end, bytes, new_carets)
        }
        LineOp::Delete => {
            let (start, end, bytes) = delete_span(g, &lines);
            let new_carets = carets
                .iter()
                .map(|_| start + bytes.len() as u64)
                .collect();
            finish(g, start, end, bytes, new_carets)
        }
        LineOp::MoveUp => {
            let Some(prev) = &g.prev else {
                return Outcome::Unchanged;
            };
            // 顺序是「块 + 上一行」：块整体上移一行。`origin` 里 0 号留给上一行。
            let mut moved: Vec<OutLine> = Vec::with_capacity(lines.len() + 1);
            for (i, l) in lines.iter().enumerate() {
                moved.push(OutLine {
                    text: l.text.clone(),
                    eol: l.eol.clone(),
                    origin: i + 1,
                });
            }
            // 上一行只有一行（`Neighbour` 的定义就是一行），拆成 OutLine 时 origin = 0。
            let prev_lines = split_block(&prev.bytes, prev.start);
            for l in &prev_lines {
                moved.push(OutLine {
                    text: l.text.clone(),
                    eol: l.eol.clone(),
                    origin: 0,
                });
            }
            // 交接后的**块尾仍然是原来的块尾**：整段（块 + 上一行）的尾部 EOL 由
            // 块自己决定（块末行有无 EOL 不因为多了一行而改变）。
            let (bytes, starts) = assemble(&moved, ends_with_eol, &g.eol);
            let new_carets = carets
                .iter()
                .map(|c| {
                    let (li, col) = locate(&lines, *c);
                    let rel = mapped_start(&starts, &moved, li + 1, bytes.len() as u64);
                    prev.start + rel + col
                })
                .collect();
            finish(g, prev.start, g.end, bytes, new_carets)
        }
        LineOp::MoveDown => {
            let Some(next) = &g.next else {
                return Outcome::Unchanged;
            };
            let mut moved: Vec<OutLine> = Vec::with_capacity(lines.len() + 1);
            let next_lines = split_block(&next.bytes, next.start);
            let next_has_eol = next_lines.last().is_some_and(|l| !l.eol.is_empty());
            for (i, l) in next_lines.iter().enumerate() {
                moved.push(OutLine {
                    text: l.text.clone(),
                    eol: l.eol.clone(),
                    origin: lines.len() + i,
                });
            }
            for (i, l) in lines.iter().enumerate() {
                moved.push(OutLine {
                    text: l.text.clone(),
                    eol: l.eol.clone(),
                    origin: i,
                });
            }
            // 整段（下一行 + 块）的尾部 EOL 由**下一行**决定（它排在最后）。
            let (bytes, starts) = assemble(&moved, next_has_eol, &g.eol);
            let new_carets = carets
                .iter()
                .map(|c| {
                    let (li, col) = locate(&lines, *c);
                    let rel = mapped_start(&starts, &moved, li, bytes.len() as u64);
                    g.start + rel + col
                })
                .collect();
            finish(g, g.start, next.start + next.bytes.len() as u64, bytes, new_carets)
        }
        LineOp::Sort => {
            let mut order: Vec<usize> = (0..lines.len()).collect();
            order.sort_by(|a, b| lines[*a].text.cmp(&lines[*b].text));
            let out: Vec<OutLine> = order
                .iter()
                .map(|&i| OutLine {
                    text: lines[i].text.clone(),
                    eol: lines[i].eol.clone(),
                    origin: i,
                })
                .collect();
            let (bytes, _) = assemble(&out, ends_with_eol, &g.eol);
            let new_carets = carets.iter().map(|_| g.start).collect();
            finish(g, g.start, g.end, bytes, new_carets)
        }
        LineOp::Dedupe => {
            // **O(n)，不是 O(n²)**：`Vec::contains` 在 20 万行上是 ~10^10 次比较
            // （实测会把主线程顶住几十秒）。哈希集合把这一笔摊到每行一次。
            let mut seen: std::collections::HashSet<&[u8]> =
                std::collections::HashSet::with_capacity(lines.len());
            let mut out: Vec<OutLine> = Vec::with_capacity(lines.len());
            for (i, l) in lines.iter().enumerate() {
                if !seen.insert(l.text.as_slice()) {
                    continue;
                }
                out.push(OutLine {
                    text: l.text.clone(),
                    eol: l.eol.clone(),
                    origin: i,
                });
            }
            let (bytes, _) = assemble(&out, ends_with_eol, &g.eol);
            let new_carets = carets.iter().map(|_| g.start).collect();
            finish(g, g.start, g.end, bytes, new_carets)
        }
        LineOp::Trim => {
            let out: Vec<OutLine> = lines
                .iter()
                .enumerate()
                .map(|(i, l)| OutLine {
                    text: l.text[..trim_len(&l.text)].to_vec(),
                    eol: l.eol.clone(),
                    origin: i,
                })
                .collect();
            let (bytes, starts) = assemble(&out, ends_with_eol, &g.eol);
            let new_carets = carets
                .iter()
                .map(|c| {
                    let (li, col) = locate(&lines, *c);
                    let kept = trim_len(&lines[li].text) as u64;
                    let rel = mapped_start(&starts, &out, li, bytes.len() as u64);
                    g.start + rel + col.min(kept)
                })
                .collect();
            finish(g, g.start, g.end, bytes, new_carets)
        }
        LineOp::Upper | LineOp::Lower => {
            let upper = op == LineOp::Upper;
            let out: Vec<OutLine> = lines
                .iter()
                .enumerate()
                .map(|(i, l)| OutLine {
                    text: case_bytes(&l.text, upper),
                    eol: l.eol.clone(),
                    origin: i,
                })
                .collect();
            let (bytes, starts) = assemble(&out, ends_with_eol, &g.eol);
            let new_carets = carets
                .iter()
                .map(|c| {
                    let (li, col) = locate(&lines, *c);
                    let mapped = transform_col(&lines[li].text, col, &|prefix: &[u8]| {
                        case_bytes(prefix, upper)
                    });
                    let rel = mapped_start(&starts, &out, li, bytes.len() as u64);
                    g.start + rel + mapped
                })
                .collect();
            finish(g, g.start, g.end, bytes, new_carets)
        }
        LineOp::ToggleComment => {
            let Some(prefix) = comment else {
                return Outcome::Refused("这个语言没有行注释前缀");
            };
            let pb = prefix.as_bytes();
            // 「这一行算不算空行」= 缩进之后**一个字节都没有**。
            //
            // # 为什么不是 `text.is_empty()`
            //
            // 只含空格 / Tab 的行在屏幕上是空行，给它们插 `// ` 会出现一行**只有
            // 注释符**的内容 —— 那正是「空行不注释」这条规则要避免的东西。
            let blank = |text: &[u8]| text[indent_len(text)..].is_empty();
            // 「这一行已经注释了吗」= 缩进之后以**词前缀**开头。
            //
            // # 为什么不是裸 `starts_with`
            //
            // 批处理的前缀是 `REM`，而 `REMOVE` 也以它开头 —— 裸 `starts_with`
            // 会把 `REMOVE` 当成「已注释」，反注释时按前缀长度切掉 3 个字节，
            // 得到 `OVE`：**静默数据损坏**。所以字母数字前缀要求「前缀之后是
            // 空白或行尾」；`//` / `#` / `--` 这类符号前缀本身就不会与单词混淆
            // （`#include` 后面是字母，但它确实是一条注释，所以符号前缀不设这条限制）。
            let word_prefix = pb.last().is_some_and(|b| b.is_ascii_alphanumeric());
            let commented = |text: &[u8]| {
                let ind = indent_len(text);
                let rest = &text[ind..];
                if !rest.starts_with(pb) {
                    return false;
                }
                if !word_prefix {
                    return true;
                }
                match rest.get(pb.len()) {
                    None => true,
                    Some(b) => *b == b' ' || *b == b'\t',
                }
            };
            // 决策只看**非空白行**：全是空行时没有任何动作（`finish` 会判成 Unchanged）。
            let all_commented = lines
                .iter()
                .filter(|l| !blank(&l.text))
                .all(|l| commented(&l.text));
            let out: Vec<OutLine> = lines
                .iter()
                .enumerate()
                .map(|(i, l)| {
                    let text = if blank(&l.text) {
                        // 空行与纯空白行都不注释：只有注释符的行不是任何人的意图。
                        l.text.clone()
                    } else {
                        let ind = indent_len(&l.text);
                        if all_commented {
                            let mut rest = &l.text[ind..];
                            rest = &rest[pb.len()..];
                            let mut v = l.text[..ind].to_vec();
                            // 前缀后面那个空格是我们加的，退回时一起退掉。
                            if rest.first() == Some(&b' ') {
                                rest = &rest[1..];
                            }
                            v.extend_from_slice(rest);
                            v
                        } else {
                            let mut v = l.text[..ind].to_vec();
                            v.extend_from_slice(pb);
                            // 行首缩进后的第一个字符本来就有空白时不再加。
                            if l.text.get(ind).is_some_and(|b| *b != b' ' && *b != b'\t') {
                                v.push(b' ');
                            }
                            v.extend_from_slice(&l.text[ind..]);
                            v
                        }
                    };
                    OutLine {
                        text,
                        eol: l.eol.clone(),
                        origin: i,
                    }
                })
                .collect();
            let (bytes, starts) = assemble(&out, ends_with_eol, &g.eol);
            let new_carets = carets
                .iter()
                .map(|c| {
                    let (li, col) = locate(&lines, *c);
                    let ind = indent_len(&lines[li].text) as u64;
                    let mapped = if blank(&lines[li].text) {
                        // 这一行没被动过，光标原地不动。
                        col
                    } else if all_commented {
                        // 前缀（+ 一个空格，若光标在其后）被删掉。
                        let pb_len = pb.len() as u64
                            + u64::from(
                                lines[li].text.get(pb.len() + ind as usize) == Some(&b' '),
                            );
                        if col > ind {
                            (ind + (col - ind).saturating_sub(pb_len)).max(ind)
                        } else {
                            col
                        }
                    } else if col > ind {
                        let added = pb.len() as u64
                            + u64::from(
                                lines[li]
                                    .text
                                    .get(ind as usize)
                                    .is_some_and(|b| *b != b' ' && *b != b'\t'),
                            );
                        col + added
                    } else {
                        col
                    };
                    let rel = mapped_start(&starts, &out, li, bytes.len() as u64);
                    g.start + rel + mapped
                })
                .collect();
            finish(g, g.start, g.end, bytes, new_carets)
        }
    }
}

#[cfg(test)]
mod tests;
