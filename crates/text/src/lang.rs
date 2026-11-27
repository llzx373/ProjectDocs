//! 语言识别（SPEC FR-1.4）—— 扩展名 → 文件名 → shebang → 首行正则 → 内容启发式。
//!
//! # 顺序本身是需求（五条判据按可信度递减）
//!
//! | # | 判据 | 可信度 | 例子 |
//! |---|---|---|---|
//! | 1 | **扩展名** | 最高：文件名是用户的声明 | `a.rs` → Rust，`a.md` → Markdown |
//! | 2 | **文件名**（无扩展名或扩展名不足以判断时的特判） | 高：约定成俗的固定名 | `Makefile` / `Dockerfile` / `CMakeLists.txt` / `Cargo.toml` |
//! | 3 | **shebang**（`#!` 开头那一行） | 高：可执行文件的自我声明 | `#!/usr/bin/env python3` → Python |
//! | 4 | **首行正则** | 中：格式自带的特征首行 | `<?xml` → XML，`---` + `title:` → YAML |
//! | 5 | **内容启发式** | 低：统计特征 | `fn main(` + `let ` → Rust |
//!
//! **为什么扩展名必须先于 shebang**：一个 `script.py` 即使第一行写着 `#!/bin/bash`
//! （历史遗留的包装脚本），用户打开它时想看的也是 Python —— 文件名是他自己敲的那个。
//! 反过来，`noext` 这种东西没有任何声明，此时 shebang 是**唯一**的线索。
//!
//! **为什么扩展名之后还看文件名**：`CMakeLists.txt` 的扩展名是 `.txt`，但它是 CMake
//! 而不是纯文本；`Cargo.toml` 的扩展名是 `.toml`，但它是 Rust 项目的清单。这两个
//! 判据**不冲突**：文件名特判只在「扩展名没给出答案」**或**「文件名在特判表里」时生效，
//! 而后者优先级更高（`Makefile` 根本没有扩展名，`CMakeLists.txt` 扩展名是 `.txt`）。
//!
//! # 零分配、二分查找
//!
//! 扩展名表与文件名表都是 `&[(&str, Lang)]`，按字符串**字典序**排好，查询用
//! `partition_point` 二分。全程不分配：`detect` 只借用输入切片，返回值是 `Lang`
//! （一个 `u8` 大小的 `Copy` 枚举）。这一点很重要 —— 它在打开路径上。
//!
//! 扩展名比较**不区分大小写**：Windows 上 `README.MD` 与 `readme.md` 是同一个文件。
//! 为了保持零分配，比较时逐字节转小写，而不是先把扩展名 `to_ascii_lowercase()`。

/// 识别出的语言。
///
/// 枚举而不是 `&'static str`：R7 的高亮要用它做 `match`，字符串比较会漏掉拼写错误。
/// 名字通过 [`Lang::name`] 取，那是**稳定契约**（状态栏与截图按它比对）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Lang {
    /// 纯文本（兜底：没有认出任何语言）。
    PlainText,
    /// Rust。
    Rust,
    /// C。
    C,
    /// C++。
    Cpp,
    /// C#。
    CSharp,
    /// Java。
    Java,
    /// Kotlin。
    Kotlin,
    /// Scala。
    Scala,
    /// Go。
    Go,
    /// Python。
    Python,
    /// Ruby。
    Ruby,
    /// PHP。
    Php,
    /// Perl。
    Perl,
    /// Lua。
    Lua,
    /// R。
    R,
    /// Swift。
    Swift,
    /// Objective-C。
    ObjC,
    /// JavaScript。
    JavaScript,
    /// TypeScript。
    TypeScript,
    /// JSX（React）。
    Jsx,
    /// JSON。
    Json,
    /// JSON5 / JSONC（带注释的 JSON）。
    Jsonc,
    /// HTML。
    Html,
    /// CSS。
    Css,
    /// SCSS / Sass。
    Scss,
    /// XML。
    Xml,
    /// Markdown。
    Markdown,
    /// YAML。
    Yaml,
    /// TOML。
    Toml,
    /// INI / conf。
    Ini,
    /// Shell（bash / sh / zsh）。
    Shell,
    /// PowerShell。
    PowerShell,
    /// 批处理（cmd）。
    Batch,
    /// SQL。
    Sql,
    /// Dockerfile。
    Dockerfile,
    /// Makefile。
    Makefile,
    /// CMake。
    CMake,
    /// Gradle。
    Gradle,
    /// Assembly（x86 / ARM）。
    Assembly,
    /// Haskell。
    Haskell,
    /// Elixir。
    Elixir,
    /// Erlang。
    Erlang,
    /// Clojure。
    Clojure,
    /// Dart。
    Dart,
    /// Zig。
    Zig,
    /// Nim。
    Nim,
    /// Julia。
    Julia,
    /// Vim 脚本。
    VimScript,
    /// Protobuf。
    Protobuf,
    /// GraphQL。
    GraphQl,
    /// Diff / patch。
    Diff,
    /// 日志。
    Log,
    /// CSV。
    Csv,
    /// TeX / LaTeX。
    Latex,
    /// Groovy。
    Groovy,
    /// Fortran。
    Fortran,
    /// MATLAB。
    Matlab,
    /// Ada。
    Ada,
}

/// 语言的稳定名字（状态栏显示这一串）。**不可随意改名**。
const LANG_NAMES: &[(Lang, &str)] = &[
    (Lang::PlainText, "纯文本"),
    (Lang::Rust, "Rust"),
    (Lang::C, "C"),
    (Lang::Cpp, "C++"),
    (Lang::CSharp, "C#"),
    (Lang::Java, "Java"),
    (Lang::Kotlin, "Kotlin"),
    (Lang::Scala, "Scala"),
    (Lang::Go, "Go"),
    (Lang::Python, "Python"),
    (Lang::Ruby, "Ruby"),
    (Lang::Php, "PHP"),
    (Lang::Perl, "Perl"),
    (Lang::Lua, "Lua"),
    (Lang::R, "R"),
    (Lang::Swift, "Swift"),
    (Lang::ObjC, "Objective-C"),
    (Lang::JavaScript, "JavaScript"),
    (Lang::TypeScript, "TypeScript"),
    (Lang::Jsx, "JSX"),
    (Lang::Json, "JSON"),
    (Lang::Jsonc, "JSON5"),
    (Lang::Html, "HTML"),
    (Lang::Css, "CSS"),
    (Lang::Scss, "SCSS"),
    (Lang::Xml, "XML"),
    (Lang::Markdown, "Markdown"),
    (Lang::Yaml, "YAML"),
    (Lang::Toml, "TOML"),
    (Lang::Ini, "INI"),
    (Lang::Shell, "Shell"),
    (Lang::PowerShell, "PowerShell"),
    (Lang::Batch, "Batch"),
    (Lang::Sql, "SQL"),
    (Lang::Dockerfile, "Dockerfile"),
    (Lang::Makefile, "Makefile"),
    (Lang::CMake, "CMake"),
    (Lang::Gradle, "Gradle"),
    (Lang::Assembly, "汇编"),
    (Lang::Haskell, "Haskell"),
    (Lang::Elixir, "Elixir"),
    (Lang::Erlang, "Erlang"),
    (Lang::Clojure, "Clojure"),
    (Lang::Dart, "Dart"),
    (Lang::Zig, "Zig"),
    (Lang::Nim, "Nim"),
    (Lang::Julia, "Julia"),
    (Lang::VimScript, "Vim 脚本"),
    (Lang::Protobuf, "Protocol Buffers"),
    (Lang::GraphQl, "GraphQL"),
    (Lang::Diff, "Diff"),
    (Lang::Log, "日志"),
    (Lang::Csv, "CSV"),
    (Lang::Latex, "LaTeX"),
    (Lang::Groovy, "Groovy"),
    (Lang::Fortran, "Fortran"),
    (Lang::Matlab, "MATLAB"),
    (Lang::Ada, "Ada"),
];

impl Lang {
    /// 状态栏显示的名字（稳定契约）。
    pub fn name(self) -> &'static str {
        LANG_NAMES
            .iter()
            .find(|(l, _)| *l == self)
            .map(|(_, n)| *n)
            .unwrap_or("纯文本")
    }

    /// 是不是纯文本兜底（没认出任何语言）。
    pub const fn is_plain(self) -> bool {
        matches!(self, Self::PlainText)
    }

    /// SPEC FR-4.3 要求「≥ 30 种常见语言 + Markdown」。本表共有多少种（不含纯文本兜底）。
    pub fn count() -> usize {
        LANG_NAMES.len() - 1
    }
}

/// 识别一条判据的来源（诊断与单测用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// 扩展名。
    Extension,
    /// 文件名特判。
    FileName,
    /// `#!` 那一行。
    Shebang,
    /// 首行（或前几行）的正则特征。
    FirstLine,
    /// 内容启发式（统计特征）。
    Content,
    /// 都没认出 → 纯文本。
    None,
    /// **E16**：用户在状态栏里手动指定。
    Manual,
}

impl Source {
    /// 稳定名字（报告的 JSON 用）。
    pub const fn name(self) -> &'static str {
        match self {
            Self::Extension => "extension",
            Self::FileName => "filename",
            Self::Shebang => "shebang",
            Self::FirstLine => "first_line",
            Self::Content => "content",
            Self::None => "none",
            Self::Manual => "manual",
        }
    }
}

impl Lang {
    /// **E16**：状态栏语言菜单的全部候选（按 `LANG_NAMES` 顺序）。
    pub fn all() -> impl Iterator<Item = Lang> {
        LANG_NAMES.iter().map(|(l, _)| *l)
    }
}

/// 一次识别的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Detected {
    /// 语言。
    pub lang: Lang,
    /// 靠哪条判据认出来的。
    pub source: Source,
}

// ── 扩展名表（按字典序排列，二分查找）─────────────────────────────────
//
// 维护纪律：**必须按 key 的 ASCII 字典序**，且不能有重复键。两条都有单测守着
// （`extension_table_is_sorted_and_unique` / `file_name_table_is_sorted_and_unique`）——
// 手写表最容易犯的错就是插错位置或插重复，而 `partition_point` 对乱序表的行为是
// 「静默地给出错误答案」，只有单测能发现。
const EXTENSIONS: &[(&str, Lang)] = &[
    ("adb", Lang::Ada),
    ("ads", Lang::Ada),
    ("asm", Lang::Assembly),
    ("aspx", Lang::Html),
    ("awk", Lang::PlainText),
    ("bash", Lang::Shell),
    ("bat", Lang::Batch),
    ("bats", Lang::Shell),
    ("bib", Lang::Latex),
    ("bicep", Lang::PlainText),
    ("c", Lang::C),
    ("cc", Lang::Cpp),
    ("cfg", Lang::Ini),
    ("clj", Lang::Clojure),
    ("cljs", Lang::Clojure),
    ("cls", Lang::Latex),
    ("cmake", Lang::CMake),
    ("cmd", Lang::Batch),
    ("coffee", Lang::JavaScript),
    ("conf", Lang::Ini),
    ("cpp", Lang::Cpp),
    ("cs", Lang::CSharp),
    ("css", Lang::Css),
    ("csv", Lang::Csv),
    ("cts", Lang::TypeScript),
    ("cu", Lang::Cpp),
    ("cxx", Lang::Cpp),
    ("dart", Lang::Dart),
    ("diff", Lang::Diff),
    ("dockerfile", Lang::Dockerfile),
    ("dtd", Lang::Xml),
    ("eex", Lang::Elixir),
    ("erb", Lang::Html),
    ("erl", Lang::Erlang),
    ("ex", Lang::Elixir),
    ("exs", Lang::Elixir),
    ("f", Lang::Fortran),
    ("f90", Lang::Fortran),
    ("f95", Lang::Fortran),
    ("fs", Lang::PlainText),
    ("fsx", Lang::PlainText),
    ("go", Lang::Go),
    ("gql", Lang::GraphQl),
    ("gradle", Lang::Gradle),
    ("graphql", Lang::GraphQl),
    ("groovy", Lang::Groovy),
    ("h", Lang::C),
    ("handlebars", Lang::Html),
    ("hbs", Lang::Html),
    ("hh", Lang::Cpp),
    ("hpp", Lang::Cpp),
    ("hs", Lang::Haskell),
    ("htm", Lang::Html),
    ("html", Lang::Html),
    ("hxx", Lang::Cpp),
    ("ini", Lang::Ini),
    ("java", Lang::Java),
    ("jl", Lang::Julia),
    ("jpeg", Lang::PlainText),
    ("jpg", Lang::PlainText),
    ("js", Lang::JavaScript),
    ("json", Lang::Json),
    ("json5", Lang::Jsonc),
    ("jsonc", Lang::Jsonc),
    ("jsx", Lang::Jsx),
    ("kt", Lang::Kotlin),
    ("kts", Lang::Kotlin),
    ("less", Lang::Css),
    ("lock", Lang::PlainText),
    ("log", Lang::Log),
    ("lua", Lang::Lua),
    ("m", Lang::ObjC),
    ("make", Lang::Makefile),
    ("markdown", Lang::Markdown),
    ("mat", Lang::Matlab),
    ("md", Lang::Markdown),
    ("mdx", Lang::Markdown),
    ("mjs", Lang::JavaScript),
    ("mk", Lang::Makefile),
    ("mm", Lang::ObjC),
    ("mts", Lang::TypeScript),
    ("nim", Lang::Nim),
    ("patch", Lang::Diff),
    ("php", Lang::Php),
    ("pl", Lang::Perl),
    ("pm", Lang::Perl),
    ("png", Lang::PlainText),
    ("proto", Lang::Protobuf),
    ("ps1", Lang::PowerShell),
    ("psd1", Lang::PowerShell),
    ("psm1", Lang::PowerShell),
    ("py", Lang::Python),
    ("pyi", Lang::Python),
    ("pyw", Lang::Python),
    ("r", Lang::R),
    ("rb", Lang::Ruby),
    ("rs", Lang::Rust),
    ("rst", Lang::PlainText),
    ("sass", Lang::Scss),
    ("scala", Lang::Scala),
    ("scss", Lang::Scss),
    ("sh", Lang::Shell),
    ("sql", Lang::Sql),
    ("svelte", Lang::Html),
    ("swift", Lang::Swift),
    ("tex", Lang::Latex),
    ("tf", Lang::PlainText),
    ("toml", Lang::Toml),
    ("ts", Lang::TypeScript),
    ("tsv", Lang::Csv),
    ("tsx", Lang::Jsx),
    ("txt", Lang::PlainText),
    ("v", Lang::PlainText),
    ("vb", Lang::PlainText),
    ("vim", Lang::VimScript),
    ("vue", Lang::Html),
    ("xml", Lang::Xml),
    ("xsd", Lang::Xml),
    ("xsl", Lang::Xml),
    ("yaml", Lang::Yaml),
    ("yml", Lang::Yaml),
    ("zig", Lang::Zig),
    ("zsh", Lang::Shell),
];

// ── 文件名特判表（按字典序排列，二分查找；比较**不区分大小写**）───────
//
// 这些名字要么没有扩展名（`Makefile`），要么扩展名会给出错误答案
// （`CMakeLists.txt` → `.txt` → 纯文本，但它是 CMake；`Cargo.toml` → `.toml`，
// 但它值得单独看出来）。所以本表**优先于**扩展名表。
const FILE_NAMES: &[(&str, Lang)] = &[
    (".bash_profile", Lang::Shell),
    (".bashrc", Lang::Shell),
    (".clang-format", Lang::Yaml),
    (".dockerignore", Lang::Dockerfile),
    (".editorconfig", Lang::Ini),
    (".gitattributes", Lang::Ini),
    (".gitconfig", Lang::Ini),
    (".gitignore", Lang::Ini),
    (".gitmodules", Lang::Ini),
    (".npmrc", Lang::Ini),
    (".prettierrc", Lang::Json),
    (".profile", Lang::Shell),
    (".tmux.conf", Lang::Ini),
    (".vimrc", Lang::VimScript),
    (".zshrc", Lang::Shell),
    ("appveyor.yml", Lang::Yaml),
    ("build.gradle", Lang::Gradle),
    ("cargo.lock", Lang::Toml),
    ("cargo.toml", Lang::Toml),
    ("cmakelists.txt", Lang::CMake),
    ("compose.yaml", Lang::Yaml),
    ("compose.yml", Lang::Yaml),
    ("docker-compose.yaml", Lang::Yaml),
    ("docker-compose.yml", Lang::Yaml),
    ("dockerfile", Lang::Dockerfile),
    ("gemfile", Lang::Ruby),
    ("gemfile.lock", Lang::PlainText),
    ("gnumakefile", Lang::Makefile),
    ("go.mod", Lang::PlainText),
    ("go.sum", Lang::PlainText),
    ("jenkinsfile", Lang::Groovy),
    ("makefile", Lang::Makefile),
    ("meson.build", Lang::PlainText),
    ("mix.exs", Lang::Elixir),
    ("pipfile", Lang::Toml),
    ("pkgbuild", Lang::Shell),
    ("podfile", Lang::Ruby),
    ("pyproject.toml", Lang::Toml),
    ("rakefile", Lang::Ruby),
    ("rust-toolchain.toml", Lang::Toml),
    ("settings.gradle", Lang::Gradle),
    ("vagrantfile", Lang::Ruby),
];

// `Lang` 的每个变体都必须在 `LANG_NAMES` 里有一条（名字是稳定契约），
// 单测 `every_variant_has_a_name` 会枚举全部变体来钉这一点。

/// 在 [`EXTENSIONS`] 里查一个扩展名（**不区分大小写**）。
///
/// # 为什么用 `binary_search_by` 而不是 `partition_point`
///
/// `partition_point` 要求谓词是「前缀单调」的，而「字典序 ≤ key」在**整个**数组上
/// 确实单调 —— 但本项目表里的键是「升序的唯一键」，直接用 `binary_search_by`
/// 把语义写成「找到一个等于 key 的项」，误用空间更小（改错时会返回 `Err` 而不是
/// 一个看似合理的错误下标）。表的升序由单测守着。
fn lookup_extension(ext: &str) -> Option<Lang> {
    EXTENSIONS
        .binary_search_by(|(k, _)| cmp_ignore_case(k, ext))
        .ok()
        .map(|i| EXTENSIONS[i].1)
}

/// 在 [`FILE_NAMES`] 里查一个文件名（**不区分大小写**）。
fn lookup_file_name(name: &str) -> Option<Lang> {
    FILE_NAMES
        .binary_search_by(|(k, _)| cmp_ignore_case(k, name))
        .ok()
        .map(|i| FILE_NAMES[i].1)
}

/// ASCII 不区分大小写的字典序比较（`Ordering::Less` 表示 `a < b`）。
fn cmp_ignore_case(a: &str, b: &str) -> std::cmp::Ordering {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let n = a.len().min(b.len());
    for i in 0..n {
        let (x, y) = (a[i].to_ascii_lowercase(), b[i].to_ascii_lowercase());
        if x != y {
            return x.cmp(&y);
        }
    }
    a.len().cmp(&b.len())
}

/// 从路径取文件名部分（最后一个 `/` 或 `\` 之后）。
fn base_name(path: &str) -> &str {
    match path.rfind(['/', '\\']) {
        Some(i) => &path[i + 1..],
        None => path,
    }
}

/// 从文件名取扩展名（最后一个 `.` 之后；`.` 在开头且没有其它点时为 `None`）。
///
/// `.gitignore` 的扩展名是 `gitignore` 吗？按本项目的定义不是：以 `.` 开头的文件名
/// （Unix 隐藏文件）整体算「名字」而不是「扩展名」，否则 `.gitignore` 会被当成
/// 「扩展名为 gitignore」而错过文件名特判。
fn extension_of(name: &str) -> Option<&str> {
    let dot = name.rfind('.')?;
    if dot == 0 {
        return None; // `.gitignore`：没有扩展名
    }
    let ext = &name[dot + 1..];
    (!ext.is_empty()).then_some(ext)
}

/// **识别语言**：`path` 是文件路径，`head` 是文件开头的若干字节（用于 shebang 与内容启发式）。
///
/// 五条判据严格按 SPEC FR-1.4 的顺序尝试，第一条给出答案的就赢。
///
/// `head` 可以是空切片（只有路径时）—— 此时只可能靠扩展名 / 文件名认出来。
pub fn detect(path: &str, head: &[u8]) -> Detected {
    let name = base_name(path);

    // ── 1) 文件名特判（优先于扩展名，理由见模块文档）────────────────────
    if let Some(lang) = lookup_file_name(name) {
        return Detected {
            lang,
            source: Source::FileName,
        };
    }

    // ── 2) 扩展名 ──────────────────────────────────────────────────────
    let mut by_extension = None;
    if let Some(ext) = extension_of(name) {
        if let Some(lang) = lookup_extension(ext) {
            // `.txt` / `.log` 这类信息量低的扩展名不要立刻定案：
            // 一个 `notes.txt` 里若明显是 Markdown，内容启发式理应能翻案。
            // 但 `.rs` / `.py` 这种强扩展名必须先赢 —— 否则内容噪声会盖过用户声明。
            if lang != Lang::PlainText {
                return Detected {
                    lang,
                    source: Source::Extension,
                };
            }
            by_extension = Some(lang);
        }
    }

    // ── 3) shebang ─────────────────────────────────────────────────────
    if let Some((lang, source)) = shebang(head) {
        return Detected { lang, source };
    }

    // ── 4) 首行 / 前几行的正则特征 ──────────────────────────────────────
    if let Some(lang) = first_line(head) {
        return Detected {
            lang,
            source: Source::FirstLine,
        };
    }

    // ── 5) 内容启发式 ──────────────────────────────────────────────────
    if let Some(lang) = content_heuristic(head) {
        return Detected {
            lang,
            source: Source::Content,
        };
    }

    // 扩展名明确说了「纯文本」：尊重它。
    if let Some(lang) = by_extension {
        return Detected {
            lang,
            source: Source::Extension,
        };
    }

    Detected {
        lang: Lang::PlainText,
        source: Source::None,
    }
}

/// 只看路径的识别（用于状态栏在「还没读字节」时的提前显示）。
pub fn detect_by_path(path: &str) -> Detected {
    detect(path, &[])
}

/// shebang 识别。返回 `(语言, 来源)`。
///
/// # 为什么来源可能是 [`Source::FirstLine`] 而不是 [`Source::Shebang`]
///
/// 有两个真实的陷阱：
///
/// 1. **`#!/usr/bin/env` 后面跟的是解释器名**（`python3` / `node` / `bash`），
///    不能按路径的最后一段去猜（`env` 不是语言）。
/// 2. **`#!/bin/sh` 与 `#!/bin/bash` 都是 Shell**，但 `#!/usr/bin/perl` 是 Perl ——
///    只看「最后一段」就要能分清 `sh`、`bash`、`zsh`、`perl`、`python3`、`node`、
///    `ruby`、`lua`、`php`、`pwsh`、`Rscript`、`julia`。
///
/// 做法：取 shebang 行，`env` 就再取下一个词；否则取路径最后一段；然后按前缀匹配。
fn shebang(head: &[u8]) -> Option<(Lang, Source)> {
    if !head.starts_with(b"#!") {
        return None;
    }
    // 只取第一行。
    let end = head
        .iter()
        .position(|&b| b == b'\n' || b == b'\r')
        .unwrap_or(head.len())
        .min(512); // shebang 行有 127 字节的 POSIX 上界，512 已经非常宽松
    let line = std::str::from_utf8(&head[2..end]).ok()?;
    // 按空白分词；跳过解释器的选项（`-x` / `-e` 之类）。
    let mut words = line.split_whitespace().filter(|w| !w.starts_with('-'));
    let mut interp = words.next()?;
    if interp.ends_with("/env") || interp == "env" {
        // `#!/usr/bin/env -S python3 -u` → 跳过 `env` 自己的选项与 `KEY=value`。
        interp = words.find(|w| !w.contains('='))?;
    }
    // 取路径末段（`/usr/bin/python3` → `python3`）。
    let prog = interp.rsplit('/').next().unwrap_or(interp);
    let lang = match prog {
        // 版本号后缀：`python3` / `python3.12` / `python2` / `ruby3`。
        p if p.starts_with("python") => Lang::Python,
        p if p.starts_with("ruby") => Lang::Ruby,
        p if p.starts_with("perl") => Lang::Perl,
        p if p.starts_with("php") => Lang::Php,
        p if p.starts_with("lua") || p.starts_with("luajit") => Lang::Lua,
        p if p.starts_with("julia") => Lang::Julia,
        p if p.starts_with("Rscript") || p == "r" => Lang::R,
        p if p.starts_with("bash") || p.starts_with("sh") || p.starts_with("zsh") => Lang::Shell,
        p if p.starts_with("dash") || p.starts_with("ksh") || p.starts_with("fish") => Lang::Shell,
        p if p.starts_with("node") || p.starts_with("deno") || p.starts_with("bun") => {
            Lang::JavaScript
        }
        p if p.starts_with("pwsh") || p.starts_with("powershell") => Lang::PowerShell,
        p if p.starts_with("groovy") => Lang::Groovy,
        p if p.starts_with("elixir") => Lang::Elixir,
        p if p.starts_with("escript") || p.starts_with("erl") => Lang::Erlang,
        p if p.starts_with("swift") => Lang::Swift,
        p if p.starts_with("dart") => Lang::Dart,
        p if p.starts_with("ts-node") || p.starts_with("tsx") => Lang::TypeScript,
        p if p.starts_with("awk") => Lang::PlainText,
        // 认得 shebang 但不是已知解释器：说明它是个脚本，但语言未知。
        _ => return Some((Lang::PlainText, Source::Shebang)),
    };
    Some((lang, Source::Shebang))
}

/// 首行（或前几行）的正则特征。
///
/// 这里不做真正的正则引擎（那要一个依赖，而 SPEC 的依赖纪律要求每加一个都写清理由）：
/// **每一条判据都是「某个格式不可能不出现的固定前缀」**，几种字符串比较就能表达。
///
/// `Source` 一律报 [`Source::FirstLine`]：这些判据看的是「文件开头那几行的形状」。
fn first_line(head: &[u8]) -> Option<Lang> {
    // 取前 2 KiB 当文本（足够覆盖 XML 声明、YAML 头部、diff 头）。
    let probe = &head[..head.len().min(2048)];
    let text = std::str::from_utf8(probe).unwrap_or("");
    // BOM 不影响：UTF-8 BOM 已经在调用前被跳过；这里的调用方是检测器，传的是原始头。
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let first = text.lines().next().unwrap_or("").trim_end();

    // XML：声明必须在第 1 个字符。
    if first.starts_with("<?xml") {
        return Some(Lang::Xml);
    }
    // HTML：doctype 或 `<html`。
    let lower = first.to_ascii_lowercase();
    if lower.starts_with("<!doctype html") || lower.starts_with("<html") {
        return Some(Lang::Html);
    }
    // YAML：`---` 之后紧跟 `key:` 行（GitHub Actions / Docker Compose / Hugo 头部）。
    if first == "---" || first == "--- #" || first.starts_with("--- #") {
        for line in text.lines().skip(1).take(20) {
            let t = line.trim_end();
            if t == "---" {
                return Some(Lang::Yaml);
            }
            // `key: value` 或 `key:`，且不含 `=`（排除 INI）。
            if let Some((k, _)) = t.split_once(':') {
                if !k.is_empty()
                    && !k.contains('=')
                    && !k.starts_with(' ')
                    && !k.starts_with('\t')
                    && !k.starts_with('#')
                {
                    return Some(Lang::Yaml);
                }
            }
            if !t.trim().is_empty() && !t.trim_start().starts_with('#') {
                break;
            }
        }
    }
    // diff / patch：`--- a/x` 紧跟 `+++ b/x`，或 `diff --git`。
    if first.starts_with("diff --git ") {
        return Some(Lang::Diff);
    }
    if first.starts_with("--- ") {
        let second = text.lines().nth(1).unwrap_or("").trim_end();
        if second.starts_with("+++ ") {
            return Some(Lang::Diff);
        }
    }
    // TOML：`[section]` 风格的第一行 —— 但要与 INI 区分。
    // TOML 的键值必须有 `=`，INI 也是，所以单看首行分不出；看后面几行有没有
    // TOML 独有的 `[[array]]` 或带引号的键。
    // 这里保守起见只认 `[[...]]`（INI 不用这个语法）。
    for line in text.lines().take(30) {
        let t = line.trim();
        if t.starts_with("[[") && t.ends_with("]]") {
            return Some(Lang::Toml);
        }
    }
    // PowerShell：`param(` 开头，或 `using namespace`。
    if first.starts_with("param(") || lower.starts_with("using namespace") {
        return Some(Lang::PowerShell);
    }
    // Makefile：第一条非注释行是 `目标:` 或 `.PHONY:` 且文件不大。
    if !first.is_empty()
        && !first.starts_with("/*")
        && first.ends_with(':')
        && !first.contains(' ')
        && !first.contains('\t')
    {
        // `all:` / `.PHONY:` / `install:` —— 单独看太弱，需要后面有制表符开头的命令。
        if text
            .lines()
            .skip(1)
            .take(20)
            .any(|l| l.starts_with('\t') && !l.trim().is_empty())
        {
            return Some(Lang::Makefile);
        }
    }
    // LaTeX：`\documentclass` / `\begin{document}`。
    if text
        .lines()
        .take(30)
        .any(|l| l.trim_start().starts_with("\\documentclass"))
    {
        return Some(Lang::Latex);
    }
    // SQL：以 `SELECT` / `INSERT INTO` / `CREATE TABLE` 开头的整行。
    let upper = first.to_ascii_uppercase();
    for kw in [
        "SELECT ",
        "INSERT INTO ",
        "CREATE TABLE ",
        "CREATE OR REPLACE ",
        "UPDATE ",
        "ALTER TABLE ",
        "WITH ",
    ] {
        if upper.starts_with(kw) {
            return Some(Lang::Sql);
        }
    }
    // JSON5 / JSONC：首行是 `//` 或 `/*` 注释，但正文看起来是对象。
    let trimmed_all = text.trim_start();
    if trimmed_all.starts_with('{') {
        // 裸 JSON：再确认后面没有 `//` 注释（有的话是 JSON5）。
        if text.contains("//") || text.contains("/*") {
            return Some(Lang::Jsonc);
        }
    }
    None
}

/// 内容启发式：统计特征。**最后一道**，只在前四条都没答案时才走。
///
/// 只用「某几个字符串出现了多少次」这种廉价判据 —— 它是最后一道兜底，
/// 判错也不会有严重后果（状态栏显示一个可能不准的语言名），所以宁可廉价。
fn content_heuristic(head: &[u8]) -> Option<Lang> {
    let probe = &head[..head.len().min(8192)];
    let text = std::str::from_utf8(probe).ok()?;
    // 去掉 UTF-8 BOM。
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let count = |needle: &str| text.matches(needle).count();

    // Rust：`fn main(` / `let mut ` / `impl ` / `use std::`。
    let rust = count("fn main(") * 4
        + count("let mut ") * 2
        + count("impl ") * 2
        + count("use std::") * 3
        + count("pub struct ") * 2;
    // Python：`def ` + `:` 行尾、`import `、`self.`。
    let python = count("def ") * 2 + count("import ") * 2 + count("self.") * 2 + count("elif ");
    // JavaScript / TypeScript：`function ` / `=> ` / `const ` / `let `。
    let mut js = count("function ") * 2 + count("=> ") * 2 + count("console.");
    if count(": string") + count(": number") + count("interface ") > 0 {
        js = 0; // TypeScript 的特征更强，交给下面
    }
    let ts = (count(": string") + count(": number") + count("interface ") + count(": boolean "))
        * 3
        + count("export type ");
    // C / C++：`#include `。
    let c = count("#include ") * 3;
    let cpp = count("#include <vector>") * 4
        + count("#include <string>") * 3
        + count("std::") * 2
        + count("template<");
    // Go：`func ` + `package `。
    let go = count("package ") * 3 + count("func ") * 2 + count(":= ");
    // Java / C#：`public class ` / `using System`。
    let java = count("public class ") * 3 + count("import java.") * 3;
    let csharp = count("using System") * 3 + count("namespace ") * 2 + count("public void ");
    // Shell：`#!/` 已在 shebang 分支，这里看 `echo $` / `fi` / `then`。
    let shell = count("echo $") * 2 + count("\nfi\n") * 3 + count("\nthen\n") * 2;
    // SQL。
    let sql = (count("SELECT ") + count("FROM ") + count("WHERE ")) / 2;
    // Markdown：`# ` 标题 + ` ``` ` 代码块 + `- ` 列表。
    //
    // 注意 `count("\n# ")`：它只数**行首**的标题，不数正文里出现的 `a#b`。代价是
    // **文件第一行**的标题数不到（前面没有换行）。一份以 `# Title` 开头的文档因此
    // 少 2 分，可能掉到门槛（4）之下 —— `content_heuristic_finds_markdown_and_csv`
    // 就是这么暴露出来的。所以这里单独补一次「文本以 `# ` 开头」。
    let md = (count("\n# ") + usize::from(text.starts_with("# "))) * 2
        + count("```") * 3
        + count("\n- ");
    // Log：时间戳 / 级别词。
    let log = count(" ERROR ") * 2 + count(" INFO ") * 2 + count(" WARN ") * 2;
    // INI：`[section]` + `key=value`。
    let ini = text
        .lines()
        .filter(|l| {
            let t = l.trim();
            t.starts_with('[') && t.ends_with(']') && !t.starts_with("[[")
        })
        .count();
    // CSV：前几行都以逗号分隔且列数一致。
    let csv = csv_likelihood(text);

    // 取最高分的那个；必须达到一个**最低门槛**（否则一段普通英文会随机命中）。
    let scores: [(Lang, usize); 13] = [
        (Lang::Rust, rust),
        (Lang::Python, python),
        (Lang::TypeScript, ts),
        (Lang::JavaScript, js),
        (Lang::Cpp, cpp),
        (Lang::C, c),
        (Lang::Go, go),
        (Lang::Java, java),
        (Lang::CSharp, csharp),
        (Lang::Shell, shell),
        (Lang::Sql, sql),
        (Lang::Markdown, md),
        (Lang::Log, log),
    ];
    let (best, best_score) =
        scores.into_iter().fold(
            (Lang::PlainText, 0usize),
            |acc, x| if x.1 > acc.1 { x } else { acc },
        );
    if best_score >= 4 {
        return Some(best);
    }
    if ini >= 2 {
        return Some(Lang::Ini);
    }
    if csv >= 3 {
        return Some(Lang::Csv);
    }
    None
}

/// 「这段文本像 CSV 吗」：前几行的逗号数一致且 ≥ 1，返回一致的列数。
fn csv_likelihood(text: &str) -> usize {
    let mut cols = None;
    let mut rows = 0usize;
    for line in text.lines().take(8) {
        if line.trim().is_empty() {
            continue;
        }
        // 引号内的逗号不参与：简化处理 —— 只看没引号的行。
        if line.contains('"') {
            return 0;
        }
        let n = line.matches(',').count();
        if n == 0 {
            return 0;
        }
        match cols {
            None => cols = Some(n),
            Some(c) if c != n => return 0,
            _ => {}
        }
        rows += 1;
    }
    if rows >= 2 {
        rows
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(path: &str) -> Detected {
        detect_by_path(path)
    }

    fn dhead(path: &str, head: &[u8]) -> Detected {
        detect(path, head)
    }

    // ── 表结构的自检（手写表最容易错的两件事）──────────────────────────

    #[test]
    fn extension_table_is_sorted_and_unique() {
        for w in EXTENSIONS.windows(2) {
            assert!(
                w[0].0 < w[1].0,
                "扩展名表必须严格升序且无重复：{:?} 之后是 {:?}",
                w[0].0,
                w[1].0
            );
        }
        // 键必须全是小写（二分用的是不区分大小写比较，但排序是按小写的字典序）。
        for (k, _) in EXTENSIONS {
            assert_eq!(*k, k.to_ascii_lowercase(), "{k} 必须小写");
        }
    }

    #[test]
    fn file_name_table_is_sorted_and_unique() {
        for w in FILE_NAMES.windows(2) {
            assert!(
                w[0].0 < w[1].0,
                "文件名表必须严格升序且无重复：{:?} 之后是 {:?}",
                w[0].0,
                w[1].0
            );
        }
        for (k, _) in FILE_NAMES {
            assert_eq!(*k, k.to_ascii_lowercase(), "{k} 必须小写");
        }
    }

    #[test]
    fn language_count_meets_the_requirement() {
        // SPEC FR-4.3：≥ 30 种常见语言 + Markdown。
        assert!(Lang::count() >= 31, "只有 {} 种", Lang::count());
        // 每个枚举值都有自己的名字（不能有两个都叫「纯文本」）。
        let mut names: Vec<&str> = LANG_NAMES.iter().map(|(_, n)| *n).collect();
        names.sort_unstable();
        let before = names.len();
        names.dedup();
        assert_eq!(before, names.len(), "语言名字必须唯一：{names:?}");
    }

    #[test]
    fn every_variant_has_a_name() {
        // 枚举全部变体，逐个确认名字表里有它。加新语言却忘登记会在这里失败。
        for l in [
            Lang::PlainText,
            Lang::Rust,
            Lang::C,
            Lang::Cpp,
            Lang::CSharp,
            Lang::Java,
            Lang::Kotlin,
            Lang::Scala,
            Lang::Go,
            Lang::Python,
            Lang::Ruby,
            Lang::Php,
            Lang::Perl,
            Lang::Lua,
            Lang::R,
            Lang::Swift,
            Lang::ObjC,
            Lang::JavaScript,
            Lang::TypeScript,
            Lang::Jsx,
            Lang::Json,
            Lang::Jsonc,
            Lang::Html,
            Lang::Css,
            Lang::Scss,
            Lang::Xml,
            Lang::Markdown,
            Lang::Yaml,
            Lang::Toml,
            Lang::Ini,
            Lang::Shell,
            Lang::PowerShell,
            Lang::Batch,
            Lang::Sql,
            Lang::Dockerfile,
            Lang::Makefile,
            Lang::CMake,
            Lang::Gradle,
            Lang::Assembly,
            Lang::Haskell,
            Lang::Elixir,
            Lang::Erlang,
            Lang::Clojure,
            Lang::Dart,
            Lang::Zig,
            Lang::Nim,
            Lang::Julia,
            Lang::VimScript,
            Lang::Protobuf,
            Lang::GraphQl,
            Lang::Diff,
            Lang::Log,
            Lang::Csv,
            Lang::Latex,
            Lang::Groovy,
            Lang::Fortran,
            Lang::Matlab,
            Lang::Ada,
        ] {
            assert!(LANG_NAMES.iter().any(|(x, _)| *x == l), "{l:?} 缺少名字");
            assert!(!l.name().is_empty());
        }
        assert_eq!(Lang::count(), LANG_NAMES.len() - 1);
    }

    // ── 判据 1：扩展名（≥ 3 个用例）────────────────────────────────────

    #[test]
    fn extension_recognises_common_languages() {
        for (path, want) in [
            ("src/main.rs", Lang::Rust),
            ("a/b/c.py", Lang::Python),
            ("index.ts", Lang::TypeScript),
            ("App.tsx", Lang::Jsx),
            ("main.go", Lang::Go),
            ("lib.cpp", Lang::Cpp),
            ("header.h", Lang::C),
            ("script.sh", Lang::Shell),
            ("q.sql", Lang::Sql),
            ("config.yaml", Lang::Yaml),
            ("Cargo.toml", Lang::Toml),
            ("README.md", Lang::Markdown),
            ("page.html", Lang::Html),
            ("style.css", Lang::Css),
            ("data.json", Lang::Json),
            ("build.gradle", Lang::Gradle),
            ("x.zig", Lang::Zig),
        ] {
            let got = d(path);
            assert_eq!(got.lang, want, "path={path} got={got:?}");
            // 除了被文件名表抢走的，都应报 Extension
            if !matches!(got.source, Source::FileName) {
                assert_eq!(got.source, Source::Extension, "path={path}");
            }
        }
    }

    #[test]
    fn extension_is_case_insensitive_on_windows() {
        assert_eq!(d("README.MD").lang, Lang::Markdown);
        assert_eq!(d("MAIN.RS").lang, Lang::Rust);
        assert_eq!(d("A.Py").lang, Lang::Python);
    }

    #[test]
    fn windows_paths_use_backslash() {
        assert_eq!(
            d(r"F:\srcs\ProjectDocs\crates\core\src\map.rs").lang,
            Lang::Rust
        );
        assert_eq!(d(r"C:\tmp\notes.md").lang, Lang::Markdown);
    }

    // ── 判据 2：文件名（≥ 3 个用例）─────────────────────────────────────

    #[test]
    fn file_name_specials_win_over_extension() {
        for (path, want) in [
            ("Makefile", Lang::Makefile),
            ("makefile", Lang::Makefile),
            ("GNUmakefile", Lang::Makefile),
            ("Dockerfile", Lang::Dockerfile),
            ("dockerfile", Lang::Dockerfile),
            ("CMakeLists.txt", Lang::CMake),
            (".gitignore", Lang::Ini),
            (".dockerignore", Lang::Dockerfile),
            ("Cargo.toml", Lang::Toml),
            ("rust-toolchain.toml", Lang::Toml),
            ("pyproject.toml", Lang::Toml),
            ("Cargo.lock", Lang::Toml),
            ("Gemfile", Lang::Ruby),
            ("Rakefile", Lang::Ruby),
            ("Vagrantfile", Lang::Ruby),
            (".bashrc", Lang::Shell),
            (".zshrc", Lang::Shell),
            (".vimrc", Lang::VimScript),
            ("docker-compose.yml", Lang::Yaml),
            ("Jenkinsfile", Lang::Groovy),
        ] {
            let got = d(path);
            assert_eq!(got.lang, want, "path={path} got={got:?}");
            assert_eq!(got.source, Source::FileName, "path={path}");
        }
    }

    #[test]
    fn cmakelists_overrides_the_txt_extension() {
        // `.txt` 本身会给出「纯文本」，但文件名特判优先 —— 这条顺序是需求。
        assert_eq!(d("CMakeLists.txt").lang, Lang::CMake);
        assert_eq!(d("CMakeLists.txt").source, Source::FileName);
        // 普通 txt 仍然是纯文本
        assert_eq!(d("notes.txt").lang, Lang::PlainText);
    }

    // ── 判据 3：shebang（≥ 3 个用例）────────────────────────────────────

    #[test]
    fn shebang_recognises_interpreters() {
        for (line, want) in [
            ("#!/usr/bin/env python3\nprint(1)\n", Lang::Python),
            ("#!/usr/bin/python\nprint(1)\n", Lang::Python),
            ("#!/bin/bash\necho hi\n", Lang::Shell),
            ("#!/bin/sh\necho hi\n", Lang::Shell),
            ("#!/bin/zsh\n", Lang::Shell),
            ("#!/usr/bin/env node\nconsole.log(1)\n", Lang::JavaScript),
            ("#!/usr/bin/perl\nprint 1;\n", Lang::Perl),
            ("#!/usr/bin/env ruby\nputs 1\n", Lang::Ruby),
            ("#!/usr/bin/env lua\nprint(1)\n", Lang::Lua),
            ("#!/usr/bin/php\n<?php\n", Lang::Php),
            ("#!/usr/bin/env pwsh\nWrite-Host hi\n", Lang::PowerShell),
            ("#!/usr/bin/env Rscript\nprint(1)\n", Lang::R),
            ("#!/usr/bin/env julia\nprintln(1)\n", Lang::Julia),
        ] {
            let got = dhead("script", line.as_bytes());
            assert_eq!(got.lang, want, "line={line:?} got={got:?}");
            assert_eq!(got.source, Source::Shebang, "line={line:?}");
        }
    }

    #[test]
    fn shebang_env_with_options_and_assignments() {
        // `env -S python3 -u` 与 `env KEY=value interpreter` 都要能穿过。
        let got = dhead("run", b"#!/usr/bin/env -S python3 -u\nx = 1\n");
        assert_eq!(got.lang, Lang::Python, "{got:?}");
        let got = dhead("run", b"#!/usr/bin/env FOO=1 node\nx()\n");
        assert_eq!(got.lang, Lang::JavaScript, "{got:?}");
    }

    #[test]
    fn extension_beats_shebang() {
        // 需求：扩展名先于 shebang。`script.py` 即使 shebang 写着 bash 也是 Python。
        let got = dhead("script.py", b"#!/bin/bash\necho hi\n");
        assert_eq!(got.lang, Lang::Python);
        assert_eq!(got.source, Source::Extension);
    }

    #[test]
    fn unknown_shebang_still_means_a_script() {
        let got = dhead("thing", b"#!/opt/weird/lang\nfoo\n");
        assert_eq!(got.source, Source::Shebang);
        assert_eq!(got.lang, Lang::PlainText);
    }

    // ── 判据 4：首行正则（≥ 3 个用例）───────────────────────────────────

    #[test]
    fn first_line_patterns() {
        // XML
        let got = dhead("x", b"<?xml version=\"1.0\"?>\n<a/>\n");
        assert_eq!(got.lang, Lang::Xml, "{got:?}");
        assert_eq!(got.source, Source::FirstLine);
        // HTML
        let got = dhead("x", b"<!DOCTYPE html>\n<html></html>\n");
        assert_eq!(got.lang, Lang::Html, "{got:?}");
        let got = dhead("x", b"<html lang=\"zh\">\n</html>\n");
        assert_eq!(got.lang, Lang::Html, "{got:?}");
        // YAML（`---` + `key:`）
        let got = dhead("x", b"---\ntitle: hello\nauthor: me\n---\nbody\n");
        assert_eq!(got.lang, Lang::Yaml, "{got:?}");
        // diff
        let got = dhead("x", b"diff --git a/x b/x\n--- a/x\n+++ b/x\n");
        assert_eq!(got.lang, Lang::Diff, "{got:?}");
        // LaTeX
        let got = dhead("x", b"\\documentclass{article}\n\\begin{document}\n");
        assert_eq!(got.lang, Lang::Latex, "{got:?}");
        // SQL
        let got = dhead("x", b"SELECT * FROM t WHERE a = 1;\n");
        assert_eq!(got.lang, Lang::Sql, "{got:?}");
        // Makefile（`目标:` + 制表符命令）
        let got = dhead("x", b"all:\n\techo hi\n");
        assert_eq!(got.lang, Lang::Makefile, "{got:?}");
        // TOML（`[[array]]`）
        let got = dhead("x", b"[[bin]]\nname = \"a\"\n");
        assert_eq!(got.lang, Lang::Toml, "{got:?}");
    }

    #[test]
    fn first_line_skips_a_utf8_bom() {
        let mut data = vec![0xEF, 0xBB, 0xBF];
        data.extend_from_slice(b"<?xml version=\"1.0\"?>\n");
        let got = dhead("x", &data);
        assert_eq!(got.lang, Lang::Xml, "{got:?}");
    }

    // ── 判据 5：内容启发式（≥ 3 个用例）─────────────────────────────────

    #[test]
    fn content_heuristic_finds_rust() {
        let src = b"use std::io;\n\npub struct Foo { x: u32 }\n\nimpl Foo {\n    pub fn new() -> Self { Self { x: 0 } }\n}\n\nfn main() {\n    let mut a = 1;\n}\n";
        let got = dhead("unknown_file", src);
        assert_eq!(got.lang, Lang::Rust, "{got:?}");
        assert_eq!(got.source, Source::Content);
    }

    #[test]
    fn content_heuristic_finds_python() {
        let src = b"import os\n\ndef main():\n    self = 1\n    print(os.getcwd())\n\nif x:\n    pass\nelif y:\n    pass\n";
        let got = dhead("unknown_file", src);
        assert_eq!(got.lang, Lang::Python, "{got:?}");
    }

    #[test]
    fn content_heuristic_finds_markdown_and_csv() {
        let md = b"# Title\n\nSome text\n\n- one\n- two\n\n## Sub\n";
        let got = dhead("unknown_file", md);
        assert_eq!(got.lang, Lang::Markdown, "{got:?}");

        let csv = b"a,b,c\n1,2,3\n4,5,6\n";
        let got = dhead("unknown_file", csv);
        assert_eq!(got.lang, Lang::Csv, "{got:?}");
    }

    #[test]
    fn content_heuristic_finds_go_and_typescript() {
        let go = b"package main\n\nfunc main() {\n    x := 1\n    _ = x\n}\n";
        let got = dhead("unknown_file", go);
        assert_eq!(got.lang, Lang::Go, "{got:?}");

        let ts =
            b"interface User { name: string }\nexport type Id = number;\nconst x: number = 1;\n";
        let got = dhead("unknown_file", ts);
        assert_eq!(got.lang, Lang::TypeScript, "{got:?}");
    }

    #[test]
    fn plain_english_is_plain_text() {
        // 兜底不能乱猜：一段普通英文既不是任何语言。
        let got = dhead(
            "unknown_file",
            b"The quick brown fox jumps over the lazy dog.\nIt was a dark and stormy night.\n",
        );
        assert_eq!(got.lang, Lang::PlainText, "{got:?}");
        assert_eq!(got.source, Source::None);
    }

    #[test]
    fn extension_none_wins_for_unknown_file() {
        let got = d("some.unknownext");
        assert_eq!(got.lang, Lang::PlainText);
        assert_eq!(got.source, Source::None);
    }

    // ── 截断与怪异输入 ─────────────────────────────────────────────────

    #[test]
    fn truncated_utf8_in_head_does_not_panic() {
        let full = "# 标题\n\n正文内容 😀\n".as_bytes();
        for cut in 0..=full.len() {
            let got = dhead("x.md", &full[..cut]);
            assert_eq!(got.lang, Lang::Markdown, "cut={cut}");
        }
    }

    #[test]
    fn empty_head_and_empty_path() {
        assert_eq!(d("").lang, Lang::PlainText);
        assert_eq!(dhead("a.py", b"").lang, Lang::Python);
        // 只有 `.` 的文件名
        assert_eq!(d(".").lang, Lang::PlainText);
        // 以点开头且只有点后内容
        assert_eq!(d(".hidden").lang, Lang::PlainText);
    }

    #[test]
    fn source_names_are_stable() {
        assert_eq!(Source::Extension.name(), "extension");
        assert_eq!(Source::FileName.name(), "filename");
        assert_eq!(Source::Shebang.name(), "shebang");
        assert_eq!(Source::FirstLine.name(), "first_line");
        assert_eq!(Source::Content.name(), "content");
        assert_eq!(Source::None.name(), "none");
    }

    #[test]
    fn all_five_orderings_are_exercised() {
        // 五种来源各至少被一条测试走到（需求：每种识别途径各 3+ 个用例）。
        assert_eq!(d("a.rs").source, Source::Extension);
        assert_eq!(d("Makefile").source, Source::FileName);
        assert_eq!(dhead("x", b"#!/bin/bash\n").source, Source::Shebang);
        assert_eq!(
            dhead("x", b"<?xml version=\"1.0\"?>\n").source,
            Source::FirstLine
        );
        assert_eq!(
            dhead("x", b"use std::io;\nfn main() {\n    let mut a = 1;\n}\n").source,
            Source::Content
        );
    }
}
