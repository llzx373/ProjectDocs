//! **ROADMAP 切片 C1**：语言折叠的**纯逻辑** —— 字节 → 可折区间。
//!
//! # 一句话
//!
//! 本模块只回答一件事：给定一段**有界**的源码字节和语言，哪些行是一个可折的
//! `{ … }` / `begin … end` / 缩进块。它不读文件、不认识 `Document` / `HWND` /
//! `TextView`，输出只是一张 [`Region`] 表；`app` 把这张表交给 `fold::Folds`，
//! 于是「显示行 ⇄ 缓冲行」的坐标换算**没有第二份**。
//!
//! ```text
//!   app::outline_snapshot_from_active          （唯一读取点：内存文档的 ≤ 1 MiB 前缀）
//!         │  &[u8] + Lang + 是否读满
//!         ▼
//!   ┌─────────────────────────────────────────┐   纯逻辑（本模块）
//!   │ rule_for(lang) → Braces | BeginEnd | Indent │
//!   │ parse(..)      → Vec<Region> + truncated    │
//!   │ units(..)      → Vec<fold::Unit>            │
//!   └─────────────────────────────────────────┘
//!                   │
//!                   ▼
//!          fold::Folds::rebuild_units（与 Markdown 标题折叠同一张映射表）
//! ```
//!
//! # 三种规则怎么判（这是本切片的**第一条验收**）
//!
//! | 规则 | 语言 | 判据 | 折叠头 | 折叠尾 |
//! |---|---|---|---|---|
//! | [`Rule::Braces`] | Rust / C / C++ / Go / Java / C# / JS / TS / PHP 及其它 C 系 | 词法扫描 `{` / `}`；**本模块认识的**字符串、行注释、块注释里的括号不算（跨行支持见下面的边界表）| 左花括号所在行；若整行只有一个 `{`，取上一条代码行（Allman 风格）| 配对的 `}` 所在行 |
//! | [`Rule::BeginEnd`] | Ruby / Lua / Ada | **行首**关键字入栈（`do` / `function` 允许出现在行中）；Ruby 修饰 `if` 不算；Ada 的 `begin` 不是开块词；`end` 出栈，Lua 的 `until` 也出栈 | 关键字所在行 | 配对的 `end` 所在行 |
//! | [`Rule::Indent`] | Python 与没有专用规则的语言（回退）| 相邻两条代码行的缩进变深；Python 还要求上一行以 `:` 结尾 | 缩进**较浅**的那一行 | 下一条缩进不深于它的代码行的上一行 |
//!
//! ## Top 10 语言表
//!
//! | # | `Lang` | 规则 | 说明 |
//! |---|---|---|---|
//! | 1 | `Rust` | Braces | 块注释支持嵌套（`/* /* */ */`）|
//! | 2 | `C` | Braces | 字符串/字符字面量里的括号不算 |
//! | 3 | `Cpp` | Braces | 同 C |
//! | 4 | `Go` | Braces | 反引号原始字符串可跨行，整段忽略 |
//! | 5 | `Java` | Braces | `//` / `/* */`；`"""` 文本块可跨行 |
//! | 6 | `Python` | Indent | 只有以 `:` 结尾的上一行才开启块；续行参数不折 |
//! | 7 | `JavaScript` | Braces | `//` / `/* */` / 引号；反引号模板串可跨行 |
//! | 8 | `TypeScript` | Braces | 同 JavaScript |
//! | 9 | `CSharp` | Braces | `//` / `/* */`；`@"…"` 逐字字符串可跨行（`""` 转义）|
//! | 10 | `Php` | Braces | `//` / `#` / `/* */` |
//!
//! 未覆盖语言按**最接近的规则近似**：C 系（Kotlin / Scala / Swift / ObjC / Dart /
//! Zig / Groovy / JSON / CSS / Protobuf / GraphQL 等）用 `{}`，Ruby/Lua/Ada 用
//! `begin-end`，其余用缩进。这是**近似**，不是「假装支持」：侧栏标题会按实际规则
//! 标「花括号近似 / begin-end 近似 / 缩进回退」。
//!
//! ## 词法边界（**明确不做的**，别把它当成完整语法分析）
//!
//! | 形态 | 现状 | 后果 |
//! |---|---|---|
//! | JS/TS 反引号模板串 | **支持跨行**（`CrossQuote::Backtick`）| `${…}` 插值里的代码也按字符串忽略，不折 |
//! | Java `"""` 文本块 | **支持跨行** | — |
//! | C# `@"…"` / `$@"…"` / `@$"…"` | **支持跨行**，`""` 按转义 | — |
//! | Go 反引号原始串 | **支持跨行** | — |
//! | PHP heredoc / nowdoc | **不支持** | `<<<EOT` 里的 `{` 可能被当成块头 |
//! | Rust 原始字符串 `r#"…"#` | **不支持** | 内容里的 `{` 可能被当成块头 |
//! | JS/TS 正则字面量 `/{/` | **不支持** | 正则里的 `{` 可能被当成块头 |
//!
//! 这三种是已知误判，FEATURES / USER-MANUAL 的「不能干什么」也各写了一条；它们
//! 不会让程序报错，最坏结果是多折/少折一段。
//!
//! # 有界：读入、区间数、单行、时间
//!
//! | 上界 | 值 | 撞界时 |
//! |---|---|---|
//! | 扫描字节 | [`MAX_SCAN_BYTES`] = 1 MiB | `truncated = true`，后面的内容不看 |
//! | 单个可折区间 | [`MAX_REGIONS`] = 4096 | `truncated = true`，停止收集 |
//! | 一行 | [`MAX_LINE`] = 4 KiB | 该行只扫前 4 KiB，`truncated = true` |
//! | 时间 | 由上面三条共同封顶（1 MiB 的词法扫描是亚毫秒到毫秒量级）| [`Parsed::parse_us`] 如实记录 |
//!
//! **样本不完整时，未闭合的区间一律丢掉**，并标 `truncated`。理由：一个 1 MiB
//! 前缀末尾的半截函数，真实结束行可能在文件更远处；把它折到「前缀最后一行」会
//! 藏掉不属于它的内容。宁可少折一段，也不给一个错的折叠尾。
//!
//! # 红法（本模块的测试怎么才会红）
//!
//! - 把 `Rule::Braces` 的字符串/注释跳过删掉：`braces_in_comments_and_strings_do_not_fold`
//!   会立刻红（`"{"` 被当成块头）；把 `CrossQuote` 删掉，`javascript_template_strings_do_not_open_blocks`
//!   / `java_text_blocks_do_not_open_blocks` / `csharp_verbatim_strings_do_not_open_blocks`
//!   会红。
//! - 把 BeginEnd 的开块词改回「行内任意位置」：`ruby_modifier_if_does_not_open_a_block`
//!   会红；把 Ada 的 `begin` 放回开块词，`ada_multiple_procedures_do_not_swallow_each_other` 会红。
//! - 把 Python 的「上一行以 `:` 结尾」删掉：`python_continuation_lines_do_not_fold`
//!   会把多行函数参数折成块。
//! - 把 `sample_complete == false` 时的「丢掉未闭合区间」改掉：
//!   `an_unclosed_region_at_a_truncated_sample_is_dropped` 会得到一段折到样本尾的区间。
//! - 把 [`MAX_REGIONS`] 的上界删掉：`regions_stop_at_the_cap` 会分配并返回 5000 段。
//! - 把「恰好到上界也标截断」的旧写法放回去：`exactly_the_region_cap_is_not_truncated` 会红。

use projectdocs_text::Lang;

// ══════════════════════════════════════════════════════════════════════
// 1. 上界
// ══════════════════════════════════════════════════════════════════════

/// 最多扫描多少字节（与大纲 / 预览的读取上界同一个数量级）。
pub const MAX_SCAN_BYTES: usize = 1 << 20;

/// 一行最多扫多少字节（与 `outline::MAX_LINE` 同值）。
pub const MAX_LINE: usize = 4 * 1024;

/// 最多收集多少个可折区间。
///
/// 1 MiB 源码里 4096 个块意味着平均每 256 字节一个 —— 再多的折叠表本身已经比
/// 屏幕上的结构还密，用户不可能逐段点。撞界如实标「已截断」。
pub const MAX_REGIONS: usize = 4096;

/// ROADMAP C1 要求首版覆盖的十种语言。
pub const TOP_TEN: [Lang; 10] = [
    Lang::Rust,
    Lang::C,
    Lang::Cpp,
    Lang::Go,
    Lang::Java,
    Lang::Python,
    Lang::JavaScript,
    Lang::TypeScript,
    Lang::CSharp,
    Lang::Php,
];

/// 这个语言在首版十种里吗（侧栏据此决定是否标近似方式）。
pub fn is_top_ten(lang: Lang) -> bool {
    TOP_TEN.contains(&lang)
}

/// **非 Top 10** 的侧栏标注：按**实际规则**说清近似方式。
///
/// 不能统一写「缩进回退」——Kotlin / Scala / Swift / JSON 等走的是花括号近似，
/// 统一写缩进会让用户以为它们按缩进折。Top 10 返回 `None`。
pub fn fallback_label(lang: Lang) -> Option<&'static str> {
    // Markdown 大纲有自己的标题树，不走语言折叠的近似标注。
    if lang == Lang::Markdown || is_top_ten(lang) {
        return None;
    }
    Some(match rule_for(lang) {
        Rule::Braces => "非 Top 10：花括号近似",
        Rule::BeginEnd => "非 Top 10：begin-end 近似",
        Rule::Indent => "非 Top 10：缩进回退",
    })
}

// ══════════════════════════════════════════════════════════════════════
// 2. 规则表
// ══════════════════════════════════════════════════════════════════════

/// 一个语言用哪一种折叠规则。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    /// `{ … }`。
    Braces,
    /// `begin … end`（按关键字入栈）。
    BeginEnd,
    /// 缩进。
    Indent,
}

/// 语言 → 规则。**未列出的语言一律 `Indent`**（显式回退）。
pub fn rule_for(lang: Lang) -> Rule {
    match lang {
        // Top 10 里 9 种是花括号；Python 单独走缩进。
        Lang::Rust
        | Lang::C
        | Lang::Cpp
        | Lang::Go
        | Lang::Java
        | Lang::JavaScript
        | Lang::TypeScript
        | Lang::CSharp
        | Lang::Php
        // 其余 C 系 / 数据格式也按花括号：它们的结构就是大括号。
        | Lang::Kotlin
        | Lang::Scala
        | Lang::Swift
        | Lang::ObjC
        | Lang::Dart
        | Lang::Zig
        | Lang::Groovy
        | Lang::Gradle
        | Lang::Json
        | Lang::Jsonc
        | Lang::Css
        | Lang::Scss
        | Lang::Protobuf
        | Lang::GraphQl => Rule::Braces,
        // 关键字块。它们的大括号不是结构（Lua 的 table 例外，但 `end` 才是折叠单位）。
        Lang::Ruby | Lang::Lua | Lang::Ada => Rule::BeginEnd,
        // **显式近似**：Python 是缩进语言；没有专用规则的语言也走缩进。
        _ => Rule::Indent,
    }
}

// ══════════════════════════════════════════════════════════════════════
// 3. 输出
// ══════════════════════════════════════════════════════════════════════

/// 一个可折区间（**0 基**缓冲行，两端都含）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    /// 折叠头所在行。
    pub head: u64,
    /// 折叠尾所在行（`last > head` 才可折）。
    pub last: u64,
    /// 嵌套层级（顶层 = 1）。
    pub level: u8,
}

impl Region {
    /// 可折吗（至少藏得住一行）。
    pub fn foldable(&self) -> bool {
        self.last > self.head
    }
}

/// 一次解析的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Parsed {
    /// 可折区间（按 `head` 升序，同一个头只留最外层）。
    pub regions: Vec<Region>,
    /// 撞到字节 / 区间 / 单行上界，**或调用方给的是不完整样本**。
    pub truncated: bool,
    /// 实际扫了多少字节。
    pub scanned_bytes: usize,
    /// 实际看了多少行。
    pub scanned_lines: u64,
    /// 解析耗时（µs；诊断 `PDC_DEBUG_OUTLINE=1` 与测试用）。
    pub parse_us: u64,
}

impl Parsed {
    /// 转成 `fold::Folds` 认的单元表。**这是本模块与折叠坐标层之间唯一的转换。**
    pub fn units(&self) -> Vec<crate::fold::Unit> {
        self.regions
            .iter()
            .filter(|r| r.foldable())
            .map(|r| crate::fold::Unit {
                head: r.head,
                level: r.level.max(1),
                last: r.last,
                foldable: true,
            })
            .collect()
    }
}

// ══════════════════════════════════════════════════════════════════════
// 4. 词法：注释与字符串（三种规则共用）
// ══════════════════════════════════════════════════════════════════════

/// 跨行字符串的状态。单行引号走 `quotes`，只有这几种会**跨过行尾**。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CrossQuote {
    /// `"""` / `'''`（Python 两种，Java 文本块只有 `"""`）。
    Triple([u8; 3]),
    /// JS/TS 模板串与 Go 原始串的反引号。
    Backtick,
    /// C# `@"…"` 逐字字符串（`""` 转义）。
    Verbatim,
}

/// 一行的清洗状态。跨行的有块注释、三引号、JS/Go 反引号与 C# 逐字字符串。
pub(crate) struct Lex {
    line_comment: &'static [u8],
    /// PHP 的 `#` 也是行注释；其它语言用 `line_comment` 一条就够。
    hash_comment: bool,
    block: Option<(&'static [u8], &'static [u8])>,
    quotes: &'static [projectdocs_highlight::syntax::Quote],
    /// Rust 的块注释可以嵌套（`/* /* */ */`）。
    nested: bool,
    /// 当前块注释深度（0 = 不在块注释里）。
    depth: u32,
    /// 当前跨行字符串。
    cross: Option<CrossQuote>,
    /// Python：`"""` 与 `'''` 都跨行。
    python: bool,
    /// Java：只有 `"""` 文本块跨行。
    java_text_block: bool,
    /// JS/TS/JSX 的模板串与 Go 的反引号原始串。
    backtick: bool,
    /// C# 的 `@"…"` / `$@"…"` / `@$"…"`。
    csharp_verbatim: bool,
}

impl Lex {
    pub(crate) fn new(lang: Lang) -> Self {
        let def = projectdocs_highlight::langs::definition(lang);
        Self {
            line_comment: def.line_comment,
            hash_comment: lang == Lang::Php,
            block: def.block_comment,
            quotes: def.quotes,
            nested: lang == Lang::Rust,
            depth: 0,
            cross: None,
            python: lang == Lang::Python,
            java_text_block: lang == Lang::Java,
            backtick: matches!(
                lang,
                Lang::JavaScript | Lang::TypeScript | Lang::Jsx | Lang::Go
            ),
            csharp_verbatim: lang == Lang::CSharp,
        }
    }

    /// 把一行里的注释与字符串替换成空格，**保留字节长度**。
    ///
    /// 保留长度让「第几列」的算术不因清洗而变；调用方只关心剩下的代码字符。
    pub(crate) fn clean_into(&mut self, line: &[u8], out: &mut Vec<u8>) {
        out.clear();
        out.reserve(line.len());
        let mut i = 0usize;
        'outer: while i < line.len() {
            // ① 跨行块注释。
            if self.depth > 0 {
                let (open, close) = self.block.unwrap_or((b"", b""));
                if !close.is_empty() && line[i..].starts_with(close) {
                    self.depth -= 1;
                    for _ in 0..close.len() {
                        out.push(b' ');
                    }
                    i += close.len();
                    continue;
                }
                if self.nested && !open.is_empty() && line[i..].starts_with(open) {
                    self.depth += 1;
                    for _ in 0..open.len() {
                        out.push(b' ');
                    }
                    i += open.len();
                    continue;
                }
                out.push(b' ');
                i += 1;
                continue;
            }
            // ② 跨行字符串的内部。
            if let Some(cross) = self.cross {
                match cross {
                    CrossQuote::Triple(q) => {
                        if line[i..].starts_with(&q) {
                            self.cross = None;
                            for _ in 0..3 {
                                out.push(b' ');
                            }
                            i += 3;
                        } else {
                            out.push(b' ');
                            i += 1;
                        }
                    }
                    CrossQuote::Backtick => {
                        if line[i] == b'\\' {
                            out.push(b' ');
                            i += 1;
                            if i < line.len() {
                                out.push(b' ');
                                i += 1;
                            }
                        } else if line[i] == b'`' {
                            self.cross = None;
                            out.push(b' ');
                            i += 1;
                        } else {
                            out.push(b' ');
                            i += 1;
                        }
                    }
                    CrossQuote::Verbatim => {
                        if line[i] == b'"' {
                            if line.get(i + 1) == Some(&b'"') {
                                // C# 的 `""` 是逐字字符串里的一个引号，不是结束。
                                out.push(b' ');
                                out.push(b' ');
                                i += 2;
                            } else {
                                self.cross = None;
                                out.push(b' ');
                                i += 1;
                            }
                        } else {
                            out.push(b' ');
                            i += 1;
                        }
                    }
                }
                continue;
            }
            // ③ 三引号字符串的开头。**必须排在单行引号之前**：`"""` 的首字节
            // 也是 `"`，否则会被当成一个空字符串 + 一个开引号。
            if self.python && line[i..].starts_with(b"'''") {
                self.cross = Some(CrossQuote::Triple([b'\''; 3]));
                for _ in 0..3 {
                    out.push(b' ');
                }
                i += 3;
                continue 'outer;
            }
            if (self.python || self.java_text_block) && line[i..].starts_with(b"\"\"\"") {
                self.cross = Some(CrossQuote::Triple([b'"'; 3]));
                for _ in 0..3 {
                    out.push(b' ');
                }
                i += 3;
                continue 'outer;
            }
            // ④ 反引号跨行串（JS/TS 模板串、Go 原始串）。
            if self.backtick && line[i] == b'`' {
                self.cross = Some(CrossQuote::Backtick);
                out.push(b' ');
                i += 1;
                continue 'outer;
            }
            // ⑤ C# 逐字字符串：`@"` / `$@"` / `@$"`。
            if self.csharp_verbatim {
                for prefix in [b"@\"".as_slice(), b"$@\"".as_slice(), b"@$\"".as_slice()] {
                    if line[i..].starts_with(prefix) {
                        self.cross = Some(CrossQuote::Verbatim);
                        for _ in 0..prefix.len() {
                            out.push(b' ');
                        }
                        i += prefix.len();
                        continue 'outer;
                    }
                }
            }
            // ⑥ 单行字符串。先于注释判：`"//"` 里的 `//` 不是注释。
            for q in self.quotes {
                if !q.open.is_empty() && line[i..].starts_with(q.open) {
                    // Rust 的生命期 `'a` 与字符字面量 `'a'` 共享首字节：
                    // `'` 后面是标识符且再下一个不是 `'` 时按生命期处理。
                    if q.open == b"'"
                        && line.get(i + 1).is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
                        && line.get(i + 2) != Some(&b'\'')
                    {
                        out.push(b'\'');
                        i += 1;
                        continue 'outer;
                    }
                    for _ in 0..q.open.len() {
                        out.push(b' ');
                    }
                    i += q.open.len();
                    while i < line.len() {
                        if q.escape && line[i] == b'\\' {
                            out.push(b' ');
                            i += 1;
                            if i < line.len() {
                                out.push(b' ');
                                i += 1;
                            }
                            continue;
                        }
                        if !q.close.is_empty() && line[i..].starts_with(q.close) {
                            for _ in 0..q.close.len() {
                                out.push(b' ');
                            }
                            i += q.close.len();
                            break;
                        }
                        out.push(b' ');
                        i += 1;
                    }
                    continue 'outer;
                }
            }
            // ⑦ 行注释。
            if self.hash_comment && line[i] == b'#' {
                while i < line.len() {
                    out.push(b' ');
                    i += 1;
                }
                break;
            }
            if !self.line_comment.is_empty() && line[i..].starts_with(self.line_comment) {
                while i < line.len() {
                    out.push(b' ');
                    i += 1;
                }
                break;
            }
            // ⑧ 块注释开。
            if let Some((open, _)) = self.block {
                if !open.is_empty() && line[i..].starts_with(open) {
                    self.depth = 1;
                    for _ in 0..open.len() {
                        out.push(b' ');
                    }
                    i += open.len();
                    continue;
                }
            }
            out.push(line[i]);
            i += 1;
        }
    }
}
// ══════════════════════════════════════════════════════════════════════
// 5. 行迭代
// ══════════════════════════════════════════════════════════════════════

/// 按 `\n` 切行；行尾的 `\r` 剥掉（CRLF 不能让「这一行只有 `{`」的判定失败）。
pub(crate) struct Lines<'a> {
    bytes: &'a [u8],
    pos: usize,
    line: u64,
}

impl<'a> Lines<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            pos: 0,
            line: 0,
        }
    }

    pub(crate) fn next(&mut self) -> Option<(u64, &'a [u8])> {
        if self.pos >= self.bytes.len() {
            return None;
        }
        let start = self.pos;
        let end = self.bytes[start..]
            .iter()
            .position(|b| *b == b'\n')
            .map(|i| start + i)
            .unwrap_or(self.bytes.len());
        self.pos = if end < self.bytes.len() { end + 1 } else { end };
        let mut line = &self.bytes[start..end];
        if let Some(stripped) = line.strip_suffix(b"\r") {
            line = stripped;
        }
        let no = self.line;
        self.line += 1;
        Some((no, line))
    }
}

/// 前导缩进（空格 = 1，Tab = 4；**不**做制表位对齐，只需要相对大小）。
pub(crate) fn indent_of(line: &[u8]) -> usize {
    let mut n = 0usize;
    for &b in line {
        match b {
            b' ' => n += 1,
            b'\t' => n += 4,
            _ => break,
        }
    }
    n
}

/// 切片里所有非空白字节。
pub(crate) fn has_code(clean: &[u8]) -> bool {
    clean.iter().any(|b| !b.is_ascii_whitespace())
}

pub(crate) fn trimmed(clean: &[u8]) -> &[u8] {
    let start = clean
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(clean.len());
    let end = clean
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map(|i| i + 1)
        .unwrap_or(start);
    &clean[start..end]
}

// ══════════════════════════════════════════════════════════════════════
// 6. 解析入口
// ══════════════════════════════════════════════════════════════════════

/// 解析一段源码字节里的可折区间。
///
/// # `sample_complete`
///
/// 调用方**读满了**文件（`false` = 后面还有内容没读）。`false` 时未闭合的区间
/// 不输出，并置 `truncated` —— 见模块文档「有界」那一节。
pub fn parse(bytes: &[u8], lang: Lang, sample_complete: bool) -> Parsed {
    let t0 = std::time::Instant::now();
    let take = bytes.len().min(MAX_SCAN_BYTES);
    let scan = &bytes[..take];
    let mut parsed = Parsed {
        truncated: take < bytes.len() || !sample_complete,
        scanned_bytes: take,
        ..Parsed::default()
    };
    match rule_for(lang) {
        Rule::Braces => parse_braces(scan, lang, sample_complete, &mut parsed),
        Rule::BeginEnd => parse_begin_end(scan, lang, sample_complete, &mut parsed),
        Rule::Indent => parse_indent(scan, lang, sample_complete, &mut parsed),
    }
    // 同一个头只留最外层（同一行的 `if { {` 不该产生两行相同的折叠头）。
    parsed.regions.sort_by(|a, b| {
        a.head
            .cmp(&b.head)
            .then_with(|| b.last.cmp(&a.last))
            .then_with(|| a.level.cmp(&b.level))
    });
    parsed.regions.dedup_by(|a, b| a.head == b.head);
    parsed.parse_us = t0.elapsed().as_micros() as u64;
    parsed
}

/// 单行超长时截断并标「已截断」。
fn line_for_scan<'a>(line: &'a [u8], parsed: &mut Parsed) -> &'a [u8] {
    if line.len() > MAX_LINE {
        parsed.truncated = true;
        &line[..MAX_LINE]
    } else {
        line
    }
}

/// 收集到一个区间（撞上界就停）。
fn push_region(parsed: &mut Parsed, head: u64, last: u64, level: u8) -> bool {
    if last <= head {
        return true;
    }
    if parsed.regions.len() >= MAX_REGIONS {
        parsed.truncated = true;
        return false;
    }
    parsed.regions.push(Region {
        head,
        last,
        level: level.max(1),
    });
    true
}

// ══════════════════════════════════════════════════════════════════════
// 7. `{}`
// ══════════════════════════════════════════════════════════════════════

fn parse_braces(scan: &[u8], lang: Lang, complete: bool, parsed: &mut Parsed) {
    let mut lex = Lex::new(lang);
    let mut clean = Vec::new();
    let mut lines = Lines::new(scan);
    // (折叠头, 层级)
    let mut stack: Vec<(u64, u8)> = Vec::new();
    let mut prev_code: Option<u64> = None;
    let mut last_code: Option<u64> = None;
    while let Some((no, raw)) = lines.next() {
        let line = line_for_scan(raw, parsed);
        parsed.scanned_lines = no + 1;
        lex.clean_into(line, &mut clean);
        if !has_code(&clean) {
            continue;
        }
        last_code = Some(no);
        // Allman 风格：一整行只有一个 `{` 时，折叠头是上一条代码行
        // （函数声明 / `if` 那一行），否则屏幕上会折出一个「没有名字的头」。
        let only_open = trimmed(&clean) == b"{";
        let head = if only_open {
            prev_code.unwrap_or(no)
        } else {
            no
        };
        for &b in &clean {
            match b {
                b'{' => {
                    let level = (stack.len() + 1).min(u8::MAX as usize) as u8;
                    stack.push((head, level));
                }
                b'}' => {
                    if let Some((head, level)) = stack.pop() {
                        if !push_region(parsed, head, no, level) {
                            return;
                        }
                    }
                }
                _ => {}
            }
        }
        if !only_open {
            prev_code = Some(no);
        }
    }
    if complete {
        let end = last_code.unwrap_or(0);
        while let Some((head, level)) = stack.pop() {
            if !push_region(parsed, head, end, level) {
                break;
            }
        }
    } else if !stack.is_empty() {
        // 校验性质：样本没读完时**不**把未闭合块折到样本尾。
        parsed.truncated = true;
    }
}

// ══════════════════════════════════════════════════════════════════════
// 8. `begin … end`
// ══════════════════════════════════════════════════════════════════════

/// **行首**开块词（按语言分开）。
///
/// 为什么不共用一张表：`if` 在 Ruby 里是块，在 Lua 里也是块，但 `begin` 只在
/// Ruby 是块；Ada 的 `begin` 只是 `procedure` 体里的分隔行，**不是**新块。
const RUBY_LINE_OPENERS: &[&[u8]] = &[
    b"def", b"class", b"module", b"if", b"unless", b"case", b"while", b"for", b"begin",
    b"until",
];
const LUA_LINE_OPENERS: &[&[u8]] = &[b"if", b"for", b"while", b"repeat", b"function"];
const ADA_LINE_OPENERS: &[&[u8]] = &[
    b"procedure", b"function", b"package", b"task", b"protected", b"record", b"loop", b"if",
    b"case",
];

fn is_line_opener(lang: Lang, word: &[u8]) -> bool {
    match lang {
        Lang::Ruby => RUBY_LINE_OPENERS.contains(&word),
        Lang::Lua => LUA_LINE_OPENERS.contains(&word),
        Lang::Ada => ADA_LINE_OPENERS.contains(&word),
        _ => false,
    }
}

/// 允许出现在行中的开块词：Ruby 的 `each do`、Lua 的 `local function` / `for … do`。
///
/// **只放这两个**：`if/unless/while/for/case` 只认行首，否则 Ruby 的修饰语句
/// `x = 1 if y`、`puts "x" if DEBUG` 会开一个假块，后面的 `end` 就关错层。
fn is_inline_opener(lang: Lang, word: &[u8]) -> bool {
    match lang {
        Lang::Ruby => word == b"do",
        Lang::Lua => word == b"do" || word == b"function",
        _ => false,
    }
}

fn words(line: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < line.len() {
        if line[i].is_ascii_alphabetic() || line[i] == b'_' {
            let start = i;
            i += 1;
            while i < line.len() {
                let b = line[i];
                if b.is_ascii_alphanumeric() || b == b'_' || b == b'!' || b == b'?' {
                    i += 1;
                } else {
                    break;
                }
            }
            // 一行最多认 64 个词；超出的部分不影响「开/关」判定。
            if out.len() < 64 {
                out.push(&line[start..i]);
            }
        } else {
            i += 1;
        }
    }
    out
}

fn parse_begin_end(scan: &[u8], lang: Lang, complete: bool, parsed: &mut Parsed) {
    let mut lex = Lex::new(lang);
    let mut clean = Vec::new();
    let mut lines = Lines::new(scan);
    let mut stack: Vec<(u64, u8)> = Vec::new();
    let mut last_code: Option<u64> = None;
    while let Some((no, raw)) = lines.next() {
        let line = line_for_scan(raw, parsed);
        parsed.scanned_lines = no + 1;
        lex.clean_into(line, &mut clean);
        if !has_code(&clean) {
            continue;
        }
        last_code = Some(no);
        let ws = words(&clean);
        if ws.is_empty() {
            continue;
        }
        let first = ws[0];
        // `end` 可以出现在行中（`def f; x; end`）；`until` 只在 Lua 行首是
        // `repeat … until` 的关块词，Ruby 的修饰 `until` 不关任何块。
        if first == b"end" || (lang == Lang::Lua && first == b"until") {
            if let Some((head, level)) = stack.pop() {
                if !push_region(parsed, head, no, level) {
                    return;
                }
            }
            // `end if` / `end do` / `end case`：`end` 之后的词是**被关掉的
            // 那个块的名字**，不是新块的开始。
            continue;
        }
        let mut opened_here = false;
        for (idx, word) in ws.iter().enumerate() {
            if *word == b"end" {
                if let Some((head, level)) = stack.pop() {
                    if !push_region(parsed, head, no, level) {
                        return;
                    }
                }
                break;
            }
            if opened_here {
                continue;
            }
            let opens = (idx == 0 && is_line_opener(lang, word))
                || is_inline_opener(lang, word);
            if opens {
                let level = (stack.len() + 1).min(u8::MAX as usize) as u8;
                stack.push((no, level));
                opened_here = true;
            }
        }
    }
    if complete {
        let end = last_code.unwrap_or(0);
        while let Some((head, level)) = stack.pop() {
            if !push_region(parsed, head, end, level) {
                break;
            }
        }
    } else if !stack.is_empty() {
        parsed.truncated = true;
    }
}

// ══════════════════════════════════════════════════════════════════════
// 9. 缩进
// ══════════════════════════════════════════════════════════════════════

fn parse_indent(scan: &[u8], lang: Lang, complete: bool, parsed: &mut Parsed) {
    let mut lex = Lex::new(lang);
    let mut clean = Vec::new();
    let mut lines = Lines::new(scan);
    // (折叠头, 头缩进, 层级)
    let mut stack: Vec<(u64, usize, u8)> = Vec::new();
    // (行号, 缩进, 这一行以 `:` 结尾吗)
    let mut prev: Option<(u64, usize, bool)> = None;
    while let Some((no, raw)) = lines.next() {
        let line = line_for_scan(raw, parsed);
        parsed.scanned_lines = no + 1;
        lex.clean_into(line, &mut clean);
        if !has_code(&clean) {
            // 空行与纯注释行不参与缩进变化：它们不开启块，也不关闭块。
            continue;
        }
        let indent = indent_of(raw);
        let ends_colon = trimmed(&clean).last() == Some(&b':');
        while stack.last().is_some_and(|(_, head_indent, _)| *head_indent >= indent) {
            let (head, _, level) = stack.pop().unwrap();
            let last = prev.map(|(line, _, _)| line).unwrap_or(head);
            if !push_region(parsed, head, last, level) {
                return;
            }
        }
        if let Some((prev_line, prev_indent, prev_colon)) = prev {
            let opens = if lang == Lang::Python {
                prev_colon
            } else {
                true
            };
            if opens && indent > prev_indent {
                let level = (stack.len() + 1).min(u8::MAX as usize) as u8;
                stack.push((prev_line, prev_indent, level));
            }
        }
        prev = Some((no, indent, ends_colon));
    }
    if complete {
        let end = prev.map(|(line, _, _)| line).unwrap_or(0);
        while let Some((head, _, level)) = stack.pop() {
            if !push_region(parsed, head, end, level) {
                break;
            }
        }
    } else if !stack.is_empty() {
        parsed.truncated = true;
    }
}

// ══════════════════════════════════════════════════════════════════════
// 10. 测试
// ══════════════════════════════════════════════════════════════════════

#[cfg(test)]
mod tests {
    use super::*;

    fn regions(src: &str, lang: Lang) -> Vec<(u64, u64, u8)> {
        parse(src.as_bytes(), lang, true)
            .regions
            .iter()
            .map(|r| (r.head, r.last, r.level))
            .collect()
    }

    #[test]
    fn top_ten_cover_the_expected_rules() {
        // 十种语言的规则表就是 C1 的「覆盖面」；改错一条会让侧栏标题
        // 与折叠形状同时变化。
        for lang in TOP_TEN {
            let rule = rule_for(lang);
            let expected = if lang == Lang::Python {
                Rule::Indent
            } else {
                Rule::Braces
            };
            assert_eq!(rule, expected, "{lang:?} 的规则变了");
            assert!(is_top_ten(lang));
        }
        assert!(!is_top_ten(Lang::Haskell));
        // 未列出的语言必须显式回退到缩进，而不是「不支持」。
        assert_eq!(rule_for(Lang::Haskell), Rule::Indent);
        assert_eq!(rule_for(Lang::Yaml), Rule::Indent);
        assert_eq!(rule_for(Lang::PlainText), Rule::Indent);
    }

    #[test]
    fn fallback_labels_follow_the_actual_rule() {
        assert_eq!(fallback_label(Lang::Rust), None);
        assert_eq!(fallback_label(Lang::Python), None);
        assert_eq!(fallback_label(Lang::Markdown), None);
        assert_eq!(
            fallback_label(Lang::Kotlin),
            Some("非 Top 10：花括号近似")
        );
        assert_eq!(fallback_label(Lang::Ruby), Some("非 Top 10：begin-end 近似"));
        assert_eq!(fallback_label(Lang::Haskell), Some("非 Top 10：缩进回退"));
    }

    #[test]
    fn braces_fold_top_level_blocks() {
        let src = "fn main() {\n    if x {\n        y();\n    }\n}\n";
        assert_eq!(
            regions(src, Lang::Rust),
            vec![(0, 4, 1), (1, 3, 2)],
            "外层函数 0..4、内层 if 1..3"
        );
    }

    #[test]
    fn allman_braces_use_the_declaration_line_as_head() {
        // `{` 单独一行时折叠头必须是上面的函数声明，否则屏幕上出现一个
        // 没有名字的折叠头。
        let src = "fn main()\n{\n    body();\n}\n";
        assert_eq!(regions(src, Lang::Rust), vec![(0, 3, 1)]);
    }

    #[test]
    fn braces_in_comments_and_strings_do_not_fold() {
        let src = "fn main() {\n    // {\n    let s = \"}\";\n    /* { */\n}\n";
        assert_eq!(regions(src, Lang::Rust), vec![(0, 4, 1)]);
        let src = "fn main() {\n    let c = '{';\n}\n";
        assert_eq!(regions(src, Lang::Rust), vec![(0, 2, 1)]);
    }

    #[test]
    fn javascript_template_strings_do_not_open_blocks() {
        let src = "const html = `\n<div>\n{ not a block\n</div>\n`;\nfunction real() {\n}\n";
        assert_eq!(
            regions(src, Lang::JavaScript),
            vec![(5, 6, 1)],
            "模板串里的 `{{` 不能折到文件末"
        );
    }

    #[test]
    fn java_text_blocks_do_not_open_blocks() {
        let src = "String s = \"\"\"\n{\n\"\"\";\nclass A {\n}\n";
        assert_eq!(regions(src, Lang::Java), vec![(3, 4, 1)]);
    }

    #[test]
    fn csharp_verbatim_strings_do_not_open_blocks() {
        let src = "var s = @\"\n{\n\";\nclass A {\n}\n";
        assert_eq!(regions(src, Lang::CSharp), vec![(3, 4, 1)]);
    }

    #[test]
    fn go_raw_strings_do_not_open_blocks() {
        let src = "var s = `\n{\n`\nfunc main() {\n}\n";
        assert_eq!(regions(src, Lang::Go), vec![(3, 4, 1)]);
    }

    #[test]
    fn nested_rust_block_comments_do_not_close_early() {
        let src = "fn main() {\n    /* /* } */ */\n    body();\n}\n";
        assert_eq!(regions(src, Lang::Rust), vec![(0, 3, 1)]);
    }

    #[test]
    fn python_blocks_follow_indentation_and_colons() {
        let src = "def outer():\n    if x:\n        y()\n    z()\n";
        assert_eq!(regions(src, Lang::Python), vec![(0, 3, 1), (1, 2, 2)]);
    }

    #[test]
    fn python_continuation_lines_do_not_fold() {
        // 多行函数参数只是缩进变深，上一行不以 `:` 结尾 —— 不能折成块。
        let src = "def outer(\n    a,\n    b,\n):\n    body()\n";
        assert_eq!(regions(src, Lang::Python), vec![(3, 4, 1)]);
    }

    #[test]
    fn python_triple_quoted_strings_do_not_open_blocks() {
        let src = "def f():\n    s = \"\"\"\n    if fake:\n        x\n    \"\"\"\n    return s\n";
        assert_eq!(regions(src, Lang::Python), vec![(0, 5, 1)]);
    }

    #[test]
    fn begin_end_folds_ruby_and_lua_blocks() {
        let ruby = "class A\n  def f\n    x\n  end\nend\n";
        assert_eq!(regions(ruby, Lang::Ruby), vec![(0, 4, 1), (1, 3, 2)]);
        let lua = "function f()\n  if x then\n    y()\n  end\nend\n";
        assert_eq!(regions(lua, Lang::Lua), vec![(0, 4, 1), (1, 3, 2)]);
    }

    #[test]
    fn begin_end_one_liners_do_not_fold() {
        let ruby = "def f; x; end\ndef g\n  y\nend\n";
        // 第一行自己闭合（head == last），不产生区间；第二个 def 才是 1..3。
        assert_eq!(regions(ruby, Lang::Ruby), vec![(1, 3, 1)]);
    }

    #[test]
    fn ada_end_if_does_not_open_a_new_block() {
        let src = "procedure P is\nbegin\n  if x then\n    y;\n  end if;\nend P;\n";
        let got = regions(src, Lang::Ada);
        assert!(got.contains(&(2, 4, 2)), "if 块 2..4：{got:?}");
        assert!(
            got.iter().all(|(head, _, _)| *head != 4),
            "`end if` 的第 4 行不能被当成新块的头：{got:?}"
        );
    }

    #[test]
    fn ruby_modifier_if_does_not_open_a_block() {
        let src = "def f\n  x = 1 if y\n  puts \"x\" if DEBUG\nend\n";
        assert_eq!(
            regions(src, Lang::Ruby),
            vec![(0, 3, 1)],
            "修饰 if 只认行首，不能把 def 的 end 关错层"
        );
    }

    #[test]
    fn ruby_until_is_a_loop_opener_not_a_modifier_closer() {
        let src = "def f\n  x = 1 until y\nend\nuntil done\n  work\nend\n";
        assert_eq!(
            regions(src, Lang::Ruby),
            vec![(0, 2, 1), (3, 5, 1)],
            "行中的修饰 until 不关块；行首 until 是循环头"
        );
    }

    #[test]
    fn ruby_each_do_opens_a_block() {
        let src = "items.each do |x|\n  x\nend\n";
        assert_eq!(regions(src, Lang::Ruby), vec![(0, 2, 1)]);
    }

    #[test]
    fn ada_multiple_procedures_do_not_swallow_each_other() {
        let src = "procedure A is\nbegin\n  x;\nend A;\n\nprocedure B is\nbegin\n  y;\nend B;\n";
        assert_eq!(
            regions(src, Lang::Ada),
            vec![(0, 3, 1), (5, 8, 1)],
            "`begin` 不是开块词，end A 必须关掉 procedure A"
        );
    }

    #[test]
    fn lua_repeat_until_closes_the_repeat_block() {
        let src = "repeat\n  x = x + 1\nuntil x > 10\n";
        assert_eq!(regions(src, Lang::Lua), vec![(0, 2, 1)]);
    }

    #[test]
    fn unknown_languages_fall_back_to_indentation_without_error() {
        // 47 份定义之外的语言（这里拿 Haskell 与 YAML）不报错、也不假装有
        // 花括号规则：它就是一个缩进块。
        let src = "main =\n  putStrLn \"hi\"\nnext =\n  1\n";
        let parsed = parse(src.as_bytes(), Lang::Haskell, true);
        assert_eq!(
            parsed
                .regions
                .iter()
                .map(|r| (r.head, r.last))
                .collect::<Vec<_>>(),
            vec![(0, 1), (2, 3)],
            "未覆盖语言按缩进回退"
        );
        assert!(!parsed.truncated, "回退不是错误，不该标截断");
    }

    #[test]
    fn an_unclosed_region_at_a_truncated_sample_is_dropped() {
        // 样本不完整：`fn main() {` 的 `}` 在没读到的部分。宁可少折一段，
        // 也不能折到样本最后一行（那会藏掉不属于这个函数的内容）。
        let parsed = parse(b"fn main() {\n    a();\n    b();\n", Lang::Rust, false);
        assert!(parsed.regions.is_empty(), "{:?}", parsed.regions);
        assert!(parsed.truncated);
        // 即使样本里的块已经闭合，只要后面还有没读到的内容，也必须标「已截断」。
        let closed = parse(b"fn main() {\n    a();\n}\n", Lang::Rust, false);
        assert_eq!(closed.regions.len(), 1);
        assert!(closed.truncated);
    }

    #[test]
    fn exactly_the_region_cap_is_not_truncated() {
        let mut src = String::new();
        for i in 0..MAX_REGIONS {
            src.push_str(&format!("fn f{i}() {{\n}}\n"));
        }
        let parsed = parse(src.as_bytes(), Lang::Rust, true);
        assert_eq!(parsed.regions.len(), MAX_REGIONS);
        assert!(!parsed.truncated, "恰好 4096 段且没有丢弃时不能标已截断");
    }

    #[test]
    fn regions_stop_at_the_cap() {
        let mut src = String::new();
        for i in 0..(MAX_REGIONS + 500) {
            src.push_str(&format!("fn f{i}() {{\n}}\n"));
        }
        let parsed = parse(src.as_bytes(), Lang::Rust, true);
        assert_eq!(parsed.regions.len(), MAX_REGIONS);
        assert!(parsed.truncated);
    }

    #[test]
    fn parse_stops_at_the_byte_cap() {
        let mut src = "fn f() {\n".to_string();
        src.push_str(&"x".repeat(MAX_SCAN_BYTES));
        src.push_str("\n}\n");
        let parsed = parse(src.as_bytes(), Lang::PlainText, true);
        assert!(parsed.scanned_bytes <= MAX_SCAN_BYTES);
        assert!(parsed.truncated);
    }

    #[test]
    fn units_are_foldable_and_keep_levels() {
        let parsed = parse(b"fn main() {\n    if x {\n        y();\n    }\n}\n", Lang::Rust, true);
        let units = parsed.units();
        assert_eq!(units.len(), 2);
        assert_eq!((units[0].head, units[0].last, units[0].level), (0, 4, 1));
        assert_eq!((units[1].head, units[1].last, units[1].level), (1, 3, 2));
        assert!(units.iter().all(|u| u.foldable));
    }
}
