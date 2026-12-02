//! **ROADMAP 切片 C2**：代码符号大纲的**轻量解析**。
//!
//! # 一句话
//!
//! 从一段**有界**源码里认出「函数 / 方法 / 类 / 结构 / 接口 / 模块 / 常量」的
//! 名字、行号和嵌套层级，输出一张 [`Symbol`] 表；`app` 把它铺成现有的左侧栏，
//! 键盘导航、点击跳转、`[+N]` / 三角全部复用 Markdown 大纲那一套。
//!
//! **它不是语义分析**：不建符号表、不做类型推断、不解析宏展开。判据是
//! 「行首声明形态 + 注释/字符串排除」，所以误报有明确上界（见下）。
//!
//! # 判据（这张表就是「什么算符号」的全部定义）
//!
//! | 语言 | 认的声明 | 名字怎么取 |
//! |---|---|---|
//! | Rust | `fn` `struct` `enum` `trait` `impl` `mod` `const` `static` `type` `macro_rules!` `union` | 关键字后第一个标识符（`impl<T> Foo` 跳过泛型参数）|
//! | C | `struct` `enum` `union` + 函数定义 | 函数：`(` 前最后一个标识符 |
//! | C++ | C 的全部 + `class` `namespace` + 函数定义 | 同上 |
//! | Go | `func` `type` `var` `const` | `func (r *T) Name` 取括号后的 `Name` |
//! | Java | `class` `interface` `enum` `record` + 方法定义 | 方法：`(` 前的标识符 |
//! | Python | `def` `class`（`async def` 也算）| 关键字后的标识符 |
//! | JavaScript / TypeScript / JSX | `function` `class` `interface` `type` `enum` `const`/`let`/`var` + 方法定义 | 箭头函数把 `const name =` 当函数 |
//! | C# | `class` `interface` `struct` `enum` `namespace` `record` + 方法定义 | 方法：`(` 前的标识符 |
//! | PHP | `function` `class` `interface` `trait` `namespace` | 关键字后的标识符 |
//! | 其它语言 | 通用表：`function` `func` `def` `class` `struct` `interface` `enum` `type` `namespace` `module` `trait` `impl` `fn` | 关键字后的标识符 |
//!
//! ## 误报上界（**这是验收项，不是口头承诺**）
//!
//! | 来源 | 怎么挡住 | 红法 |
//! |---|---|---|
//! | 注释里的 `fn` | [`crate::codefold::Lex`] 把行注释 / 块注释替成空格 | `comments_and_strings_do_not_produce_symbols` |
//! | 字符串里的 `class` | 同上（引号内容整段替空）| 同上 |
//! | 语句里的 `return foo()` | 函数启发式只认「行首声明」；控制关键字 / `;` 结尾 / 赋值右侧一律不认 | `calls_and_control_flow_are_not_symbols` |
//! | 一行多个声明 | **一行最多一个符号**；名字取关键字后第一个 | 表里写死 |
//! | 符号太多 | [`MAX_SYMBOLS`] = 2000，撞界 `truncated = true`（侧栏标「已截断」）| `symbols_stop_at_the_cap` |
//! | 超长行 / 超大样本 | 单行 [`MAX_LINE`] = 4 KiB、样本 [`MAX_SCAN_BYTES`] = 1 MiB | `the_parser_is_bounded` |
//!
//! # 层级
//!
//! - 花括号语言：符号的 `depth` = 声明行**行首**的花括号深度；父 = 最近一个更浅的符号。
//!   于是 `class` 里的方法缩进一档、`impl` 里的 `fn` 缩进一档。
//! - 缩进语言（Python / 回退）：`depth` = 当前缩进栈深度。
//! - `depth` 只影响**侧栏缩进**，不影响跳转：`line` 永远是该声明的真实行号
//!   （`click_lands_on_the_real_definition_line` 钉住）。
//!
//! # 红法
//!
//! - 把注释排除删掉：`comments_and_strings_do_not_produce_symbols` 会把 `// fn fake`
//!   数成符号。
//! - 把函数启发式的「`;` 结尾不认」删掉：`calls_and_control_flow_are_not_symbols`
//!   会把 `foo();` 数成函数。
//! - 把 [`MAX_SYMBOLS`] 删掉：`symbols_stop_at_the_cap` 会分配 5000 个节点。

use projectdocs_text::Lang;

use crate::codefold::{self, Lex, Lines};

// ══════════════════════════════════════════════════════════════════════
// 1. 上界
// ══════════════════════════════════════════════════════════════════════

/// 最多认多少个符号（与 `outline::MAX_NODES` 同值：侧栏 2000 行已经比正文长）。
pub const MAX_SYMBOLS: usize = 2000;

/// 单行最多扫多少字节（与 `codefold::MAX_LINE` 同值）。
pub const MAX_LINE: usize = codefold::MAX_LINE;

/// 样本最多扫多少字节（与 `codefold::MAX_SCAN_BYTES` 同值）。
pub const MAX_SCAN_BYTES: usize = codefold::MAX_SCAN_BYTES;

/// 名字最多保留多少字节（侧栏只画得下一行）。
pub const MAX_NAME_BYTES: usize = 120;

// ══════════════════════════════════════════════════════════════════════
// 2. 输出
// ══════════════════════════════════════════════════════════════════════

/// 符号种类。当前只用于测试 / 诊断与将来的图标；侧栏画的是 [`Symbol::name`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// 函数。
    Function,
    /// 方法（Go 的有接收者 func、花括号语言里的成员函数）。
    Method,
    /// 类。
    Class,
    /// 结构体。
    Struct,
    /// 枚举。
    Enum,
    /// 接口。
    Interface,
    /// trait。
    Trait,
    /// impl 块。
    Impl,
    /// 模块。
    Module,
    /// 命名空间。
    Namespace,
    /// 常量。
    Constant,
    /// 类型别名 / 类型定义。
    Type,
    /// 宏。
    Macro,
}

/// 一条符号。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    /// 显示名字（不含修饰词 / 返回类型）。
    pub name: String,
    /// 种类。
    pub kind: Kind,
    /// 声明所在行（**1 基**，与 `outline::Node::line` 的口径相同）。
    pub line: u64,
    /// 侧栏缩进层级（0 = 顶格）。
    pub depth: u32,
    /// 父符号在 [`Parsed::symbols`] 里的下标。
    pub parent: Option<usize>,
}

/// 一次解析的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Parsed {
    /// 符号（行号升序）。
    pub symbols: Vec<Symbol>,
    /// 撞到上界，**或**调用方给的是不完整样本。
    pub truncated: bool,
    /// 实际扫了多少字节 / 行。
    pub scanned_bytes: usize,
    pub scanned_lines: u64,
    /// 解析耗时（µs；诊断用）。
    pub parse_us: u64,
}

// ══════════════════════════════════════════════════════════════════════
// 3. 声明表
// ══════════════════════════════════════════════════════════════════════

type Decl = (&'static [u8], Kind);

static RUST: &[Decl] = &[
    (b"fn", Kind::Function),
    (b"struct", Kind::Struct),
    (b"enum", Kind::Enum),
    (b"trait", Kind::Trait),
    (b"impl", Kind::Impl),
    (b"mod", Kind::Module),
    (b"const", Kind::Constant),
    (b"static", Kind::Constant),
    (b"type", Kind::Type),
    (b"macro_rules!", Kind::Macro),
    (b"union", Kind::Struct),
];
static C: &[Decl] = &[
    (b"struct", Kind::Struct),
    (b"enum", Kind::Enum),
    (b"union", Kind::Struct),
];
static CPP: &[Decl] = &[
    (b"class", Kind::Class),
    (b"struct", Kind::Struct),
    (b"enum", Kind::Enum),
    (b"union", Kind::Struct),
    (b"namespace", Kind::Namespace),
];
static CSHARP: &[Decl] = &[
    (b"class", Kind::Class),
    (b"interface", Kind::Interface),
    (b"struct", Kind::Struct),
    (b"enum", Kind::Enum),
    (b"namespace", Kind::Namespace),
    (b"record", Kind::Class),
];
static JAVA: &[Decl] = &[
    (b"class", Kind::Class),
    (b"interface", Kind::Interface),
    (b"enum", Kind::Enum),
    (b"record", Kind::Class),
];
static KOTLIN: &[Decl] = &[
    (b"class", Kind::Class),
    (b"object", Kind::Class),
    (b"interface", Kind::Interface),
    (b"enum", Kind::Enum),
    (b"fun", Kind::Function),
];
static SCALA: &[Decl] = &[
    (b"class", Kind::Class),
    (b"object", Kind::Class),
    (b"trait", Kind::Trait),
    (b"def", Kind::Function),
    (b"type", Kind::Type),
];
static GO: &[Decl] = &[
    (b"func", Kind::Function),
    (b"type", Kind::Type),
    (b"var", Kind::Constant),
    (b"const", Kind::Constant),
];
static PYTHON: &[Decl] = &[(b"def", Kind::Function), (b"class", Kind::Class)];
static JS: &[Decl] = &[
    (b"function", Kind::Function),
    (b"class", Kind::Class),
    (b"interface", Kind::Interface),
    (b"type", Kind::Type),
    (b"enum", Kind::Enum),
    (b"const", Kind::Constant),
    (b"let", Kind::Constant),
    (b"var", Kind::Constant),
];
static PHP: &[Decl] = &[
    (b"function", Kind::Function),
    (b"class", Kind::Class),
    (b"interface", Kind::Interface),
    (b"trait", Kind::Trait),
    (b"namespace", Kind::Namespace),
];
static SWIFT: &[Decl] = &[
    (b"func", Kind::Function),
    (b"class", Kind::Class),
    (b"struct", Kind::Struct),
    (b"enum", Kind::Enum),
    (b"protocol", Kind::Interface),
    (b"extension", Kind::Type),
];
static RUBY: &[Decl] = &[
    (b"def", Kind::Function),
    (b"class", Kind::Class),
    (b"module", Kind::Module),
];
static DART: &[Decl] = &[
    (b"class", Kind::Class),
    (b"enum", Kind::Enum),
    (b"mixin", Kind::Class),
    (b"extension", Kind::Type),
];
static ZIG: &[Decl] = &[
    (b"fn", Kind::Function),
    (b"struct", Kind::Struct),
    (b"enum", Kind::Enum),
    (b"union", Kind::Struct),
];
static NIM: &[Decl] = &[
    (b"proc", Kind::Function),
    (b"func", Kind::Function),
    (b"method", Kind::Method),
    (b"type", Kind::Type),
];
static LUA: &[Decl] = &[(b"function", Kind::Function)];
static SHELL: &[Decl] = &[(b"function", Kind::Function)];
static PWSH: &[Decl] = &[(b"function", Kind::Function)];
static PERL: &[Decl] = &[(b"sub", Kind::Function)];
static ELIXIR: &[Decl] = &[
    (b"defmodule", Kind::Module),
    (b"def", Kind::Function),
    (b"defp", Kind::Function),
    (b"defmacro", Kind::Macro),
];
static CLOJURE: &[Decl] = &[(b"defn", Kind::Function), (b"def", Kind::Constant)];
static FORTRAN: &[Decl] = &[
    (b"subroutine", Kind::Function),
    (b"function", Kind::Function),
    (b"program", Kind::Module),
    (b"module", Kind::Module),
    (b"type", Kind::Type),
];
static MATLAB: &[Decl] = &[(b"function", Kind::Function)];
static ADA: &[Decl] = &[
    (b"procedure", Kind::Function),
    (b"function", Kind::Function),
    (b"package", Kind::Module),
    (b"task", Kind::Module),
    (b"protected", Kind::Module),
];
static PROTOBUF: &[Decl] = &[
    (b"message", Kind::Struct),
    (b"service", Kind::Interface),
    (b"enum", Kind::Enum),
    (b"rpc", Kind::Function),
];
static GRAPHQL: &[Decl] = &[
    (b"type", Kind::Type),
    (b"interface", Kind::Interface),
    (b"enum", Kind::Enum),
    (b"input", Kind::Struct),
    (b"union", Kind::Type),
    (b"scalar", Kind::Type),
];
static HASKELL: &[Decl] = &[
    (b"data", Kind::Type),
    (b"newtype", Kind::Type),
    (b"type", Kind::Type),
    (b"class", Kind::Class),
    (b"instance", Kind::Impl),
];
static GENERIC: &[Decl] = &[
    (b"function", Kind::Function),
    (b"func", Kind::Function),
    (b"def", Kind::Function),
    (b"class", Kind::Class),
    (b"struct", Kind::Struct),
    (b"interface", Kind::Interface),
    (b"enum", Kind::Enum),
    (b"type", Kind::Type),
    (b"namespace", Kind::Namespace),
    (b"module", Kind::Module),
    (b"trait", Kind::Trait),
    (b"impl", Kind::Impl),
    (b"fn", Kind::Function),
    (b"sub", Kind::Function),
    (b"proc", Kind::Function),
    (b"method", Kind::Method),
];

fn table(lang: Lang) -> &'static [Decl] {
    match lang {
        Lang::Rust => RUST,
        Lang::C => C,
        Lang::Cpp => CPP,
        Lang::CSharp => CSHARP,
        Lang::Java => JAVA,
        Lang::Kotlin => KOTLIN,
        Lang::Scala => SCALA,
        Lang::Go => GO,
        Lang::Python => PYTHON,
        Lang::JavaScript | Lang::TypeScript | Lang::Jsx => JS,
        Lang::Php => PHP,
        Lang::Swift => SWIFT,
        Lang::Ruby => RUBY,
        Lang::Dart => DART,
        Lang::Zig => ZIG,
        Lang::Nim => NIM,
        Lang::Lua => LUA,
        Lang::Shell | Lang::Dockerfile => SHELL,
        Lang::PowerShell => PWSH,
        Lang::Perl => PERL,
        Lang::Elixir => ELIXIR,
        Lang::Clojure => CLOJURE,
        Lang::Fortran => FORTRAN,
        Lang::Matlab => MATLAB,
        Lang::Ada => ADA,
        Lang::Protobuf => PROTOBUF,
        Lang::GraphQl => GRAPHQL,
        Lang::Haskell => HASKELL,
        _ => GENERIC,
    }
}

/// 这个语言要不要跑「返回类型 + 名字 + `(`」的函数启发式。
fn heuristic(lang: Lang) -> bool {
    matches!(
        lang,
        Lang::C
            | Lang::Cpp
            | Lang::CSharp
            | Lang::Java
            | Lang::Kotlin
            | Lang::Scala
            | Lang::Dart
            | Lang::Groovy
            | Lang::Gradle
            | Lang::ObjC
            | Lang::Swift
            | Lang::JavaScript
            | Lang::TypeScript
            | Lang::Jsx
    )
}

fn modifiers(lang: Lang) -> &'static [&'static [u8]] {
    match lang {
        Lang::Rust => &[b"pub", b"unsafe", b"async", b"extern", b"default"],
        Lang::Python => &[b"async"],
        Lang::JavaScript | Lang::TypeScript | Lang::Jsx => &[
            b"export", b"default", b"async", b"declare", b"abstract", b"public", b"private",
            b"protected", b"static", b"readonly",
        ],
        Lang::Java | Lang::CSharp | Lang::Kotlin | Lang::Scala => &[
            b"public", b"private", b"protected", b"internal", b"static", b"final", b"abstract",
            b"virtual", b"override", b"async", b"sealed", b"partial", b"open", b"suspend",
            b"inline", b"operator",
        ],
        Lang::C | Lang::Cpp | Lang::ObjC => &[
            b"static", b"inline", b"extern", b"virtual", b"constexpr", b"explicit", b"const",
        ],
        Lang::Php => &[b"public", b"private", b"protected", b"static", b"abstract", b"final"],
        Lang::Swift => &[
            b"public", b"private", b"fileprivate", b"internal", b"open", b"static", b"class",
            b"final", b"override", b"mutating", b"nonmutating", b"async",
        ],
        _ => &[],
    }
}

// ══════════════════════════════════════════════════════════════════════
// 4. 解析
// ══════════════════════════════════════════════════════════════════════

/// 解析一段源码里的符号。
///
/// `sample_complete = false` 表示后面还有没读到的内容；它只影响
/// [`Parsed::truncated`]，不影响已经看到的符号（符号是**行内**的，不像折叠区间
/// 需要知道结束行）。
pub fn parse(bytes: &[u8], lang: Lang, sample_complete: bool) -> Parsed {
    let t0 = std::time::Instant::now();
    let take = bytes.len().min(MAX_SCAN_BYTES);
    let scan = &bytes[..take];
    let mut out = Parsed {
        truncated: take < bytes.len() || !sample_complete,
        scanned_bytes: take,
        ..Parsed::default()
    };
    let decls = table(lang);
    let mods = modifiers(lang);
    let mut lex = Lex::new(lang);
    let mut clean = Vec::new();
    let mut lines = Lines::new(scan);
    // 花括号深度（只数清洗后的代码字符）。
    let mut brace_depth = 0u32;
    // 花括号符号的父候选：`by_depth[d]` = 最近一个深度为 d 的符号。
    let mut by_depth: Vec<Option<usize>> = Vec::new();
    // 缩进符号的栈：`(缩进, 符号下标)`。
    let mut indent_stack: Vec<(usize, usize)> = Vec::new();
    // Allman 风格函数：声明行没有 `{`，下一非空行以 `{` 开头。
    let mut pending: Option<(u64, String, Kind)> = None;
    while let Some((no, raw)) = lines.next() {
        let line = if raw.len() > MAX_LINE {
            out.truncated = true;
            &raw[..MAX_LINE]
        } else {
            raw
        };
        out.scanned_lines = no + 1;
        lex.clean_into(line, &mut clean);
        if !crate::codefold::has_code(&clean) {
            continue;
        }
        let text = crate::codefold::trimmed(&clean);
        let indent = crate::codefold::indent_of(raw);
        // Allman 函数：上一行是声明，这一行只有 `{` → 在**花括号深度变化之前**
        // 提交上一行的符号（否则它的父会变成它自己）。
        if let Some((sym_line, name, kind)) = pending.take() {
            if text == b"{" {
                record(
                    &mut out,
                    lang,
                    name,
                    kind,
                    sym_line,
                    indent,
                    brace_depth,
                    &mut by_depth,
                    &mut indent_stack,
                );
            }
        }
        // 注解行：`@Override` / `[Attribute]` 不是符号；若同一行还有声明，
        // 剥掉注解前缀再判。
        let mut work = text;
        if work.starts_with(b"@") {
            work = match work.iter().position(|b| b.is_ascii_whitespace()) {
                Some(i) => crate::codefold::trimmed(&work[i..]),
                None => b"",
            };
            if work.is_empty() {
                scan_braces(&clean, &mut brace_depth);
                continue;
            }
        }
        // 行首显式声明。
        if let Some((name, kind)) = recognize(work, lang, decls, mods) {
            record(
                &mut out,
                lang,
                name,
                kind,
                no,
                indent,
                brace_depth,
                &mut by_depth,
                &mut indent_stack,
            );
            scan_braces(&clean, &mut brace_depth);
            continue;
        }
        // 行首函数启发式（`int foo(...) {` / `void bar()` + 下一行 `{`）。
        if heuristic(lang) {
            if let Some((name, kind, has_body)) = function_heuristic(work, lang) {
                if has_body {
                    record(
                        &mut out,
                        lang,
                        name,
                        kind,
                        no,
                        indent,
                        brace_depth,
                        &mut by_depth,
                        &mut indent_stack,
                    );
                } else {
                    pending = Some((no, name, kind));
                }
            }
        }
        scan_braces(&clean, &mut brace_depth);
    }
    out.parse_us = t0.elapsed().as_micros() as u64;
    out
}

/// 数这一行的花括号（字符串/注释已经被 `Lex` 替成空格）。
fn scan_braces(clean: &[u8], depth: &mut u32) {
    for &b in clean {
        match b {
            b'{' => *depth = depth.saturating_add(1),
            b'}' => *depth = depth.saturating_sub(1),
            _ => {}
        }
    }
}

/// 真正入表：一次算完深度、父节点、行号（1 基）。
fn record(
    out: &mut Parsed,
    lang: Lang,
    name: String,
    kind: Kind,
    line0: u64,
    indent: usize,
    brace_depth: u32,
    by_depth: &mut Vec<Option<usize>>,
    indent_stack: &mut Vec<(usize, usize)>,
) {
    if out.symbols.len() >= MAX_SYMBOLS {
        out.truncated = true;
        return;
    }
    let (depth, parent) = if codefold::rule_for(lang) == codefold::Rule::Braces {
        let depth = brace_depth.min(32);
        let mut parent = None;
        for d in (0..depth as usize).rev() {
            if let Some(i) = by_depth.get(d).copied().flatten() {
                parent = Some(i);
                break;
            }
        }
        (depth, parent)
    } else {
        while indent_stack.last().is_some_and(|(ind, _)| *ind >= indent) {
            indent_stack.pop();
        }
        let parent = indent_stack.last().map(|(_, i)| *i);
        let depth = indent_stack.len() as u32;
        (depth, parent)
    };
    let index = out.symbols.len();
    push_at(out, truncate_name(name), kind, line0 + 1, depth, parent);
    if codefold::rule_for(lang) == codefold::Rule::Braces {
        let d = depth as usize;
        if by_depth.len() <= d {
            by_depth.resize(d + 1, None);
        }
        by_depth.truncate(d + 1);
        by_depth[d] = Some(index);
    } else {
        indent_stack.push((indent, index));
    }
}

/// 一个已经取到名字的符号。
type Recognized = (String, Kind);

fn recognize(
    text: &[u8],
    lang: Lang,
    decls: &'static [Decl],
    mods: &[&[u8]],
) -> Option<Recognized> {
    let mut i = 0usize;
    // Rust 的 `const fn` / `const async fn`：`const` 是修饰词，不是常量声明。
    if lang == Lang::Rust {
        loop {
            if !starts_with_word(&text[i..], b"const") {
                break;
            }
            let after = skip_ws(&text[i + 5..]);
            if starts_with_word(after, b"fn") || starts_with_word(after, b"async") {
                i = text.len() - after.len();
            } else {
                break;
            }
        }
    }
    // 反复剥修饰词（`pub(crate) async fn` 是三个）。
    loop {
        let before = i;
        for m in mods {
            if starts_with_word(&text[i..], m) {
                i += m.len();
                i += text[i..].len() - skip_ws(&text[i..]).len();
                // Rust 的 `pub(crate)` / `pub(super)`：括号属于修饰词。
                if lang == Lang::Rust && *m == b"pub" && text.get(i) == Some(&b'(') {
                    let mut depth = 0usize;
                    while i < text.len() {
                        match text[i] {
                            b'(' => depth += 1,
                            b')' => {
                                depth -= 1;
                                if depth == 0 {
                                    i += 1;
                                    break;
                                }
                            }
                            _ => {}
                        }
                        i += 1;
                    }
                    i += text[i..].len() - skip_ws(&text[i..]).len();
                }
                break;
            }
        }
        if i == before {
            break;
        }
    }
    if i >= text.len() {
        return None;
    }
    // 声明关键字。按表顺序匹配，`macro_rules!` 这类带标点的关键字由
    // `starts_with_word` 把 `!` 当词的一部分。
    for (kw, kind) in decls {
        if !starts_with_word(&text[i..], kw) {
            continue;
        }
        let after = skip_ws(&text[i + kw.len()..]);
        if after.is_empty() {
            return None;
        }
        let mut kind = *kind;
        // Go 的有接收者 `func (r *T) Name` 是方法。
        let base_name_at = if lang == Lang::Go && *kw == b"func" {
            let after = skip_ws(&text[i + 4..]);
            if after.first() == Some(&b'(') {
                kind = Kind::Method;
                let end = matching_paren(after)?;
                skip_ws(&after[end + 1..])
            } else {
                after
            }
        } else {
            after
        };
        // Rust 的 `impl<T> Foo`：名字是泛型参数之后的 `Foo`，不是 `T`。
        let name_at = if lang == Lang::Rust && *kw == b"impl" {
            skip_angle_generics(base_name_at)
        } else {
            base_name_at
        };
        let name = identifier_at(name_at)?;
        // JS 的 `const foo = () => {}` 是函数，不是常量。
        if matches!(lang, Lang::JavaScript | Lang::TypeScript | Lang::Jsx)
            && matches!(kind, Kind::Constant)
        {
            let rest = &text[i + kw.len()..];
            if rest.windows(2).any(|w| w == b"=>") || rest.windows(8).any(|w| w == b"function") {
                kind = Kind::Function;
            }
        }
        return Some((name, kind));
    }
    None
}

/// 「返回类型 + 名字 + `(`」的函数启发式。`has_body` 为假时由调用方等下一行 `{`。
fn function_heuristic(text: &[u8], _lang: Lang) -> Option<(String, Kind, bool)> {
    let text = text.trim_ascii_start();
    if text.is_empty() || text[0] == b'}' || text[0] == b'#' || text[0] == b'@' {
        return None;
    }
    let first = identifier_at(text)?;
    if is_control_word(first.as_bytes()) {
        return None;
    }
    // 赋值右侧 / 调用语句 / 原型：都不算定义。
    let open = text.iter().position(|b| *b == b'(')?;
    if text[..open].contains(&b'=') || text.last() == Some(&b';') {
        return None;
    }
    // 名字是 `(` 前最后一个标识符，允许 `*` / `&` / `::` 之类的修饰。
    let before = &text[..open];
    let end = before
        .iter()
        .rposition(|b| is_word_byte(*b))
        .map(|i| i + 1)?;
    let start = before[..end]
        .iter()
        .rposition(|b| !is_word_byte(*b))
        .map(|i| i + 1)
        .unwrap_or(0);
    let name = std::str::from_utf8(&before[start..end]).ok()?.to_string();
    if name.is_empty() || is_control_word(name.as_bytes()) {
        return None;
    }
    // 需要看到定义体：同一行有 `{` / `=>`，或下一行以 `{` 开头（Allman）。
    let close = matching_paren(&text[open..])? + open;
    let after = &text[close + 1..];
    let same_line_body = after.contains(&b'{') || after.windows(2).any(|w| w == b"=>");
    let allman = after.iter().all(|b| b.is_ascii_whitespace());
    Some((name, Kind::Function, same_line_body || allman))
}
// 5. 小工具
// ══════════════════════════════════════════════════════════════════════

fn starts_with_word(hay: &[u8], word: &[u8]) -> bool {
    if word.is_empty() || !hay.starts_with(word) {
        return false;
    }
    match hay.get(word.len()) {
        Some(b) if is_word_byte(*b) => false,
        _ => true,
    }
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

fn skip_ws(s: &[u8]) -> &[u8] {
    let n = s.iter().take_while(|b| b.is_ascii_whitespace()).count();
    &s[n..]
}

/// 跳过开头的 `<...>` 泛型参数（`impl<T> Foo` → `Foo`）。
fn skip_angle_generics(s: &[u8]) -> &[u8] {
    if s.first() != Some(&b'<') {
        return s;
    }
    let mut depth = 0usize;
    for (i, b) in s.iter().enumerate() {
        match b {
            b'<' => depth += 1,
            b'>' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return skip_ws(&s[i + 1..]);
                }
            }
            _ => {}
        }
    }
    s
}

/// `s` 以 `(` 开头时返回配对的 `)` 下标。
fn matching_paren(s: &[u8]) -> Option<usize> {    let mut depth = 0usize;
    for (i, b) in s.iter().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// 取一个标识符（允许 `Foo::bar` 里的 `::`；只返回第一段）。
fn identifier_at(s: &[u8]) -> Option<String> {
    let s = skip_ws(s);
    let start = s.iter().position(|b| is_word_byte(*b))?;
    let end = s[start..]
        .iter()
        .position(|b| !is_word_byte(*b))
        .map(|i| start + i)
        .unwrap_or(s.len());
    let text = std::str::from_utf8(&s[start..end]).ok()?;
    (!text.is_empty()).then(|| text.to_string())
}

fn truncate_name(name: String) -> String {
    if name.len() <= MAX_NAME_BYTES {
        return name;
    }
    let mut end = MAX_NAME_BYTES;
    while end > 0 && !name.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = String::with_capacity(end + 1);
    out.push_str(&name[..end]);
    out.push('…');
    out
}

/// 入表（上限检查在这里，**只有这一个入口**）。
fn push_at(
    out: &mut Parsed,
    name: String,
    kind: Kind,
    line1: u64,
    depth: u32,
    parent: Option<usize>,
) {
    if out.symbols.len() >= MAX_SYMBOLS {
        out.truncated = true;
        return;
    }
    out.symbols.push(Symbol {
        name,
        kind,
        line: line1,
        depth,
        parent,
    });
}

fn is_control_word(word: &[u8]) -> bool {
    matches!(
        word,
        b"if" | b"for"
            | b"while"
            | b"switch"
            | b"return"
            | b"else"
            | b"do"
            | b"try"
            | b"catch"
            | b"finally"
            | b"new"
            | b"throw"
            | b"case"
            | b"default"
            | b"sizeof"
            | b"typeof"
            | b"delete"
            | b"using"
            | b"lock"
            | b"foreach"
            | b"when"
            | b"yield"
            | b"await"
            | b"match"
            | b"loop"
            | b"until"
            | b"end"
    )
}

// ══════════════════════════════════════════════════════════════════════
// 6. 测试
// ══════════════════════════════════════════════════════════════════════

#[cfg(test)]
mod tests {
    use super::*;

    fn syms(src: &str, lang: Lang) -> Vec<(String, u64, u32, Kind)> {
        parse(src.as_bytes(), lang, true)
            .symbols
            .into_iter()
            .map(|s| (s.name, s.line, s.depth, s.kind))
            .collect()
    }

    #[test]
    fn rust_functions_structs_and_methods() {
        let src = "pub struct Point {\n    x: i32,\n}\n\nimpl Point {\n    pub fn new() -> Self {\n        Self { x: 0 }\n    }\n}\n\nfn main() {\n}\n";
        assert_eq!(
            syms(src, Lang::Rust),
            vec![
                ("Point".into(), 1, 0, Kind::Struct),
                ("Point".into(), 5, 0, Kind::Impl),
                ("new".into(), 6, 1, Kind::Function),
                ("main".into(), 11, 0, Kind::Function),
            ]
        );
    }

    #[test]
    fn rust_generic_impl_keeps_the_type_name() {
        let src = "struct Box<T> {}\nimpl<T> Box<T> {\n    fn get(&self) {}\n}\n";
        assert_eq!(
            syms(src, Lang::Rust),
            vec![
                ("Box".into(), 1, 0, Kind::Struct),
                ("Box".into(), 2, 0, Kind::Impl),
                ("get".into(), 3, 1, Kind::Function),
            ]
        );
    }

    #[test]
    fn c_and_cpp_functions_classes_and_structs() {
        let src = "struct Point { int x; };\nstatic int add(int a, int b) {\n    return a + b;\n}\nint main(void) { return 0; }\n";
        assert_eq!(
            syms(src, Lang::C),
            vec![
                ("Point".into(), 1, 0, Kind::Struct),
                ("add".into(), 2, 0, Kind::Function),
                ("main".into(), 5, 0, Kind::Function),
            ]
        );
        let cpp = "class Foo {\npublic:\n    void bar() {\n    }\n};\n";
        assert_eq!(
            syms(cpp, Lang::Cpp),
            vec![
                ("Foo".into(), 1, 0, Kind::Class),
                ("bar".into(), 3, 1, Kind::Function),
            ]
        );
    }

    #[test]
    fn allman_function_bodies_are_recognized() {
        let src = "int add(int a, int b)\n{\n    return a + b;\n}\n";
        assert_eq!(
            syms(src, Lang::C),
            vec![("add".into(), 1, 0, Kind::Function)]
        );
    }

    #[test]
    fn go_receivers_types_and_functions() {
        let src = "package main\n\ntype Point struct {\n    X int\n}\n\nfunc (p Point) Move() {\n}\n\nfunc main() {\n}\n";
        assert_eq!(
            syms(src, Lang::Go),
            vec![
                ("Point".into(), 3, 0, Kind::Type),
                ("Move".into(), 7, 0, Kind::Method),
                ("main".into(), 10, 0, Kind::Function),
            ]
        );
    }

    #[test]
    fn java_classes_and_methods() {
        let src = "public class Demo {\n    private int x;\n    public void run() {\n    }\n    public static void main(String[] args) {\n    }\n}\n";
        assert_eq!(
            syms(src, Lang::Java),
            vec![
                ("Demo".into(), 1, 0, Kind::Class),
                ("run".into(), 3, 1, Kind::Function),
                ("main".into(), 5, 1, Kind::Function),
            ]
        );
    }

    #[test]
    fn python_classes_methods_and_top_level_functions() {
        let src = "class Foo:\n    def __init__(self):\n        pass\n\n    def bar(self):\n        return 1\n\ndef top():\n    pass\n";
        assert_eq!(
            syms(src, Lang::Python),
            vec![
                ("Foo".into(), 1, 0, Kind::Class),
                ("__init__".into(), 2, 1, Kind::Function),
                ("bar".into(), 5, 1, Kind::Function),
                ("top".into(), 8, 0, Kind::Function),
            ]
        );
    }

    #[test]
    fn javascript_and_typescript_symbols() {
        let src = "export class Foo {\n  constructor() {}\n  bar() {}\n}\nexport function baz() {}\nconst qux = () => {};\ninterface Shape {}\n";
        assert_eq!(
            syms(src, Lang::JavaScript),
            vec![
                ("Foo".into(), 1, 0, Kind::Class),
                ("constructor".into(), 2, 1, Kind::Function),
                ("bar".into(), 3, 1, Kind::Function),
                ("baz".into(), 5, 0, Kind::Function),
                ("qux".into(), 6, 0, Kind::Function),
                ("Shape".into(), 7, 0, Kind::Interface),
            ]
        );
        assert_eq!(
            syms(src, Lang::TypeScript),
            vec![
                ("Foo".into(), 1, 0, Kind::Class),
                ("constructor".into(), 2, 1, Kind::Function),
                ("bar".into(), 3, 1, Kind::Function),
                ("baz".into(), 5, 0, Kind::Function),
                ("qux".into(), 6, 0, Kind::Function),
                ("Shape".into(), 7, 0, Kind::Interface),
            ]
        );
    }

    #[test]
    fn csharp_namespaces_classes_and_methods() {
        let src = "namespace Demo {\n  public class Foo {\n    public void Bar() {\n    }\n  }\n}\n";
        assert_eq!(
            syms(src, Lang::CSharp),
            vec![
                ("Demo".into(), 1, 0, Kind::Namespace),
                ("Foo".into(), 2, 1, Kind::Class),
                ("Bar".into(), 3, 2, Kind::Function),
            ]
        );
    }

    #[test]
    fn php_classes_functions_and_methods() {
        let src = "<?php\nclass Foo {\n  public function bar() {\n  }\n}\nfunction baz() {\n}\n";
        assert_eq!(
            syms(src, Lang::Php),
            vec![
                ("Foo".into(), 2, 0, Kind::Class),
                ("bar".into(), 3, 1, Kind::Function),
                ("baz".into(), 6, 0, Kind::Function),
            ]
        );
    }

    #[test]
    fn comments_and_strings_do_not_produce_symbols() {
        let src = "// fn fake() {}\nlet s = \"class Fake {\";\n/* struct Nope { */\nfn real() {}\n";
        assert_eq!(
            syms(src, Lang::Rust),
            vec![("real".into(), 4, 0, Kind::Function)]
        );
        let py = "s = \"\"\"\ndef fake():\n    pass\n\"\"\"\ndef real():\n    pass\n";
        assert_eq!(
            syms(py, Lang::Python),
            vec![("real".into(), 5, 0, Kind::Function)]
        );
    }

    #[test]
    fn calls_and_control_flow_are_not_symbols() {
        let src = "void caller() {\n    foo();\n    if (x) {\n    }\n}\nint real(void) {\n    return 0;\n}\n";
        assert_eq!(
            syms(src, Lang::C),
            vec![("caller".into(), 1, 0, Kind::Function), ("real".into(), 6, 0, Kind::Function)]
        );
    }

    #[test]
    fn unknown_languages_use_the_generic_table() {
        let src = "function foo() {\n}\nclass Bar {\n}\n";
        assert_eq!(
            syms(src, Lang::PlainText),
            vec![
                ("foo".into(), 1, 0, Kind::Function),
                ("Bar".into(), 3, 0, Kind::Class),
            ],
            "回退表不是「假装支持」：它只认通用声明词，且侧栏标题会标回退"
        );
    }

    #[test]
    fn exactly_the_symbol_cap_is_not_truncated() {
        let mut src = String::new();
        for i in 0..MAX_SYMBOLS {
            src.push_str(&format!("fn f{i}() {{}}\n"));
        }
        let parsed = parse(src.as_bytes(), Lang::Rust, true);
        assert_eq!(parsed.symbols.len(), MAX_SYMBOLS);
        assert!(!parsed.truncated, "恰好 2000 个符号且没有更多时不能标已截断");
    }

    #[test]
    fn symbols_stop_at_the_cap() {
        let mut src = String::new();
        for i in 0..(MAX_SYMBOLS + 200) {
            src.push_str(&format!("fn f{i}() {{}}\n"));
        }
        let parsed = parse(src.as_bytes(), Lang::Rust, true);
        assert_eq!(parsed.symbols.len(), MAX_SYMBOLS);
        assert!(parsed.truncated);
    }

    #[test]
    fn the_parser_is_bounded() {
        let mut src = String::new();
        src.push_str(&"fn f() {}\n".repeat(100));
        src.push_str(&"x".repeat(MAX_SCAN_BYTES + 1));
        let parsed = parse(src.as_bytes(), Lang::PlainText, true);
        assert!(parsed.scanned_bytes <= MAX_SCAN_BYTES);
        assert!(parsed.truncated);
    }

    #[test]
    fn click_lines_are_the_real_definition_lines() {
        // 这是 C2 验收「点击跳转落在真实定义行」的纯逻辑半边：App 只要把
        // `Symbol::line - 1` 交给 `ToLine` 就落在这一行。
        let src = "\n\nfn target() {\n}\n";
        let parsed = parse(src.as_bytes(), Lang::Rust, true);
        assert_eq!(parsed.symbols[0].line, 3);
        assert_eq!(parsed.symbols[0].line.saturating_sub(1), 2);
    }
}
