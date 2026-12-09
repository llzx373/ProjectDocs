//! 语言定义表（`&'static`，编译进二进制 —— SPEC §9.1 第 1 层）。
//!
//! # 覆盖范围（如实清单，P8 报告里逐条重复）
//!
//! | 组 | 语言 |
//! |---|---|
//! | 系统 | Rust、C、C++、Go、Zig |
//! | 托管 / JVM | C#、Java、Kotlin |
//! | 脚本 | Python、Ruby、JavaScript/TypeScript/JSX、PHP、Perl、Lua、Shell、PowerShell、Batch |
//! | 数据 / 配置 | JSON、YAML、TOML、INI、XML、HTML、CSS、SQL |
//! | 文档 | **Markdown**（FR-5.1 的 P0 六类全做）|
//! | 其他 | Makefile、CMake、Diff |
//! | **函数式**（批次 0.5）| Haskell、Elixir、Erlang、Clojure |
//! | **科学计算**（批次 0.5）| Nim、Julia、R、Fortran、MATLAB、Ada |
//! | **排版 / 接口描述**（批次 0.5）| LaTeX、VimScript、Protobuf、GraphQL |
//! | **日志 / 数据**（批次 0.6）| Log、Csv |
//!
//! 共 **47 种**（= `DISTINCT_LANGUAGES`；批次 0.5 从 31 补到 45，批次 0.6 补到 47）。
//! 「≥ 20 种常见语言」由前四组 + Markdown + 三种构建/差异语言满足。
//! 清单之外的 `Lang` 变体走 [`Definition::is_noop`] 的纯文本定义
//! （**不着色**，而不是「着错色」）—— 见 [`syntax`](super::syntax) 的模块文档
//! 「短板」一节，以及 `definition()` 末尾关于 `Assembly` 的说明。
//!
//! # 为什么用宏而不是 47 份手写字面量
//!
//! 每份定义都要一张 256 项的 `extend` 表。手写 47 × 256 项是不可能的（而且
//! 一定会写错），而**运行期**构造又违反 `&'static`。宏在这里是唯一能同时满足
//! 「静态」与「可维护」的写法：`const fn` 在编译期把「哪些首字节触发哪个扩展」
//! 展开成字面量，产物仍然是 `.rodata` 里的一张表。
//!
//! 编译器对 `const fn` 的求值是**编译期**完成的（`const` 上下文里没有运行期
//! 初始化器），所以「零启动成本」这条没有因为宏而打折。

use super::syntax::{
    ContextDef, Definition, End, Extend, Quote, Style,
};

// ── 编译期构造工具 ─────────────────────────────────────────────────────
//
// 这些全是 `const fn`，在**编译期**求值，产物仍然是 `.rodata` 里的字面量。

/// 把 `a..=b` 的每个字节都填成同一个扩展（字母 / 数字 / 空白区段用）。
const fn build_range(mut t: [Extend; 256], a: u8, b: u8, e: Extend) -> [Extend; 256] {
    let mut c = a;
    while c <= b {
        t[c as usize] = e;
        if c == 255 {
            break;
        }
        c += 1;
    }
    t
}

/// 标识符首字节：字母与 `_`（以及语言自带的额外首字节由调用方补）。
const fn ident_heads(mut t: [Extend; 256]) -> [Extend; 256] {
    t = build_range(t, b'A', b'Z', Extend::ID);
    t = build_range(t, b'a', b'z', Extend::ID);
    t[b'_' as usize] = Extend::ID;
    // 高位字节（UTF-8 多字节序列的首字节）：视为标识符。
    //
    // # 为什么必须这样（这是一个中文环境下的真实缺陷）
    //
    // 源码里的中文标识符、注释里的中文、字符串里的中文，首字节都在 `0x80..`。
    // 若把它们当「普通字节」，一个中文标识符就会被判成「一串无关字符」，
    // 而紧随其后的 `(` 会让**下一个**标识符被判成函数名 —— 颜色会漂到隔壁。
    // 更糟的是 Markdown 与注释里的中文：`# 中文标题` 的标题段会断在第一个汉字。
    t = build_range(t, 0x80, 0xBF, Extend::NONE); // 延续字节：不该出现在首位
    t = build_range(t, 0xC0, 0xFF, Extend::ID);
    t
}

/// 数字首字节：`0-9`（以及 `.` 打头的小数，由调用方按语言决定要不要）。
const fn number_heads(t: [Extend; 256]) -> [Extend; 256] {
    build_range(t, b'0', b'9', Extend::NUMBER)
}

/// 极简「内联 `//` 行注释 + `"` 字符串 + 数字 + 关键字」的定义（C 系语言的骨架）。
///
/// 它不是一个语言的完整定义，而是**一组可复用的骨架**：Rust/C/C++/Java/… 的差别
/// 只在关键字表、块注释、以及少数额外字符串前缀上。把骨架做成宏参数，
/// 47 份定义就只需要写「哪些字是关键字」。
macro_rules! lang {
    (
        name: $name:literal,
        must_include: $must:expr,
        contexts: $contexts:expr,
        extend: $extend:expr,
        keywords: $kw:expr,
        types: $ty:expr,
        line_comment: $lc:expr,
        block_comment: $bc:expr,
        quotes: $quotes:expr,
        meta: $meta:expr,
        meta_start_only: $meta_start:expr,
        ident: $ident:expr,
        numbers: $numbers:expr,
        call_style: $call:expr,
        operator: $op:expr,
        ident_extra: $extra:expr,
        escape: $esc:expr,
        markup_prefixes: $markup:expr,
        // 批次 0.3：行内强调（`**粗体**` / `*斜体*` / `***粗斜***`）。
        // 它必须逐个语言显式打开 —— `a * b` 在 C 里是乘号，不是斜体。
        emphasis: $emph:expr,
        comment_style: $cstyle:expr,
        meta_style: $mstyle:expr,
    ) => {
        Definition {
            name: $name,
            must_include: $must,
            contexts: $contexts,
            extend: $extend,
            keywords: $kw,
            types: $ty,
            line_comment: $lc,
            block_comment: $bc,
            quotes: $quotes,
            meta_prefixes: $meta,
            meta_at_line_start_only: $meta_start,
            ident: $ident,
            numbers: $numbers,
            call_style: $call,
            operator_style: $op,
            ident_extra: $extra,
            escape: $esc,
            markup_prefixes: $markup,
            emphasis: $emph,
            comment_style: $cstyle,
            meta_style: $mstyle,
        }
    };
}

// ── 共用的字符串定界符表 ───────────────────────────────────────────────

/// 「`"` 与 `'` 两条都算字符串」的常见形态（C 系、大多数脚本）。
static QUOTES_DQ_SQ: &[Quote] = &[
    Quote {
        open: b"\"",
        close: b"\"",
        style: Style::String,
        escape: true,
    },
    Quote {
        open: b"'",
        close: b"'",
        style: Style::String,
        escape: true,
    },
];

/// 只有双引号是字符串（Python 的 `'` 也是，但三引号单独走上下文）。
static QUOTES_DQ_ONLY: &[Quote] = &[Quote {
    open: b"\"",
    close: b"\"",
    style: Style::String,
    escape: true,
}];

// ── 上下文表 ───────────────────────────────────────────────────────────

/// 「没有跨行上下文」的定义用这张（第 0 项必须是 `Context::NONE` 的占位）。
static CTX_NONE: &[ContextDef] = &[ContextDef::simple(Style::Default, End::line_end())];

/// C 系：`/* … */`（不可嵌套）。
static CTX_C_BLOCK_COMMENT: &[ContextDef] = &[
    ContextDef::simple(Style::Default, End::line_end()),
    ContextDef::simple(Style::Comment, End::new(b"*/")),
];

/// Rust：`/* … */`（**可嵌套**，深度编码成两个上下文）。
///
/// # 为什么是「两个」而不是一个栈
///
/// 见 [`syntax::Context`] 的文档：`LineState` 必须 `Copy + Eq` 且 O(1)。
/// 深度 1 与深度 2 各占一个上下文编号；深度 ≥ 3 时停在编号 2
/// （**已知偏差**：三层块注释在真实 Rust 代码里几乎不存在，而它的代价是
/// 「多出来的 `*/` 会让注释提前结束」—— 单测把这一条钉住并注明是取舍）。
///
/// 这一组是**唯一**用到 `opens` 的定义，也是「状态栈」这个说法在本项目里
/// 的全部实际内容。
static CTX_RUST_BLOCK_COMMENT: &[ContextDef] = &[
    ContextDef::simple(Style::Default, End::line_end()),
    // 编号 1：深度 1。遇到 `/*` 加深到 2，遇到 `*/` 回到 0（由 `nesting` 处理）。
    ContextDef {
        style: Style::Comment,
        end: End::nested(b"*/"),
        opens: &[(b"/*", 2)],
        extensions: false,
    },
    // 编号 2：深度 ≥ 2。遇到 `/*` 仍然是 2 —— Rust 的嵌套没有深度上限，
    // 我们钉在 2 是为了 O(1) 的状态；见这个 static 的文档。
    ContextDef {
        style: Style::Comment,
        end: End::nested(b"*/"),
        opens: &[(b"/*", 2)],
        extensions: false,
    },
];

/// Shell / PowerShell / Ruby 的 heredoc 不在本阶段（见 P8 报告的短板清单）；
/// 这里只放「`'`/`"` 单行」与一条 `#` 行注释。
static CTX_NONE_EMPTY: &[ContextDef] = &[ContextDef::simple(Style::Default, End::line_end())];

// ── 关键字表（按字节序，单测 `every_keyword_table_is_sorted` 守着）────

static KW_RUST: &[&str] = &[
    "as", "async", "await", "break", "const",
    "continue", "crate", "dyn", "else", "enum",
    "extern", "false", "fn", "for", "if",
    "impl", "in", "let", "loop", "match",
    "mod", "move", "mut", "pub", "ref",
    "return", "self", "static", "struct", "super",
    "trait", "true", "type", "union", "unsafe",
    "use", "where", "while",
];
static TY_RUST: &[&str] = &[
    "Self", "bool", "char", "f32", "f64",
    "i128", "i16", "i32", "i64", "i8",
    "isize", "str", "u128", "u16", "u32",
    "u64", "u8", "usize",
];

static KW_C: &[&str] = &[
    "auto", "break", "case", "const", "continue",
    "default", "do", "else", "enum", "extern",
    "for", "goto", "if", "inline", "register",
    "restrict", "return", "sizeof", "static", "struct",
    "switch", "typedef", "union", "volatile", "while",
];
static TY_C: &[&str] = &[
    "char", "double", "float", "int", "int16_t",
    "int32_t", "int64_t", "int8_t", "long", "short",
    "size_t", "ssize_t", "uint16_t", "uint32_t", "uint64_t",
    "uint8_t", "void",
];

static KW_CPP: &[&str] = &[
    "alignas", "alignof", "auto", "bool", "break",
    "case", "catch", "class", "co_await", "co_return",
    "co_yield", "const", "const_cast", "consteval", "constexpr",
    "constinit", "continue", "decltype", "default", "delete",
    "do", "dynamic_cast", "else", "enum", "explicit",
    "export", "extern", "false", "for", "friend",
    "goto", "if", "inline", "mutable", "namespace",
    "new", "noexcept", "nullptr", "operator", "override",
    "private", "protected", "public", "register", "reinterpret_cast",
    "requires", "return", "sizeof", "static", "static_assert",
    "static_cast", "struct", "switch", "template", "this",
    "throw", "true", "try", "typedef", "typeid",
    "typename", "union", "using", "virtual", "volatile",
    "while",
];
static TY_CPP: &[&str] = &[
    "char", "char16_t", "char32_t", "char8_t", "double",
    "float", "int", "int16_t", "int32_t", "int64_t",
    "int8_t", "long", "short", "size_t", "string",
    "uint16_t", "uint32_t", "uint64_t", "uint8_t", "void",
    "wchar_t",
];

static KW_GO: &[&str] = &[
    "break", "case", "chan", "const", "continue",
    "default", "defer", "else", "fallthrough", "for",
    "func", "go", "goto", "if", "import",
    "interface", "map", "package", "range", "return",
    "select", "struct", "switch", "type", "var",
];
static TY_GO: &[&str] = &[
    "bool", "byte", "complex128", "complex64", "error",
    "float32", "float64", "int", "int16", "int32",
    "int64", "int8", "rune", "string", "uint",
    "uint16", "uint32", "uint64", "uint8", "uintptr",
];

static KW_ZIG: &[&str] = &[
    "align", "and", "anytype", "asm", "async",
    "await", "break", "catch", "comptime", "const",
    "continue", "defer", "else", "enum", "errdefer",
    "error", "export", "extern", "fn", "for",
    "if", "inline", "linksection", "noalias", "nosuspend",
    "or", "orelse", "packed", "pub", "resume",
    "return", "struct", "suspend", "switch", "test",
    "threadlocal", "try", "union", "unreachable", "usingnamespace",
    "var", "while",
];
static TY_ZIG: &[&str] = &[
    "bool", "c_char", "c_int", "c_long", "c_short",
    "c_uint", "c_ulong", "comptime_float", "comptime_int", "f128",
    "f16", "f32", "f64", "f80", "i128",
    "i16", "i32", "i64", "i8", "isize",
    "u128", "u16", "u32", "u64", "u8",
    "usize", "void",
];

static KW_CSHARP: &[&str] = &[
    "abstract", "as", "async", "await", "base",
    "break", "case", "catch", "class", "const",
    "continue", "default", "delegate", "do", "else",
    "enum", "event", "explicit", "extern", "false",
    "finally", "fixed", "for", "foreach", "get",
    "goto", "if", "implicit", "in", "init",
    "interface", "internal", "is", "lock", "namespace",
    "new", "null", "operator", "out", "override",
    "params", "private", "protected", "public", "readonly",
    "record", "ref", "return", "sealed", "set",
    "sizeof", "stackalloc", "static", "struct", "switch",
    "this", "throw", "true", "try", "typeof",
    "unchecked", "unsafe", "using", "var", "virtual",
    "volatile", "when", "where", "while", "yield",
];
static TY_CSHARP: &[&str] = &[
    "bool", "byte", "char", "decimal", "double",
    "dynamic", "float", "int", "long", "nint",
    "nuint", "object", "sbyte", "short", "string",
    "uint", "ulong", "ushort", "void",
];

static KW_JAVA: &[&str] = &[
    "abstract", "assert", "break", "case", "catch",
    "class", "const", "continue", "default", "do",
    "else", "enum", "extends", "false", "final",
    "finally", "for", "goto", "if", "implements",
    "import", "instanceof", "interface", "native", "new",
    "null", "package", "private", "protected", "public",
    "record", "return", "sealed", "static", "strictfp",
    "super", "switch", "synchronized", "this", "throw",
    "throws", "transient", "true", "try", "var",
    "volatile", "while", "yield",
];
static TY_JAVA: &[&str] = &[
    "Boolean", "Byte", "Character", "Double", "Float",
    "Integer", "List", "Long", "Map", "Object",
    "Optional", "Short", "String", "StringBuilder", "boolean",
    "byte", "char", "double", "float", "int",
    "long", "short", "void",
];

static KW_KOTLIN: &[&str] = &[
    "as", "break", "by", "catch", "class",
    "companion", "const", "constructor", "continue", "data",
    "delegate", "do", "else", "enum", "false",
    "final", "finally", "for", "fun", "if",
    "in", "init", "interface", "internal", "is",
    "lateinit", "null", "object", "open", "operator",
    "override", "package", "private", "protected", "public",
    "return", "sealed", "super", "suspend", "this",
    "throw", "true", "try", "typealias", "val",
    "var", "when", "where", "while",
];
static TY_KOTLIN: &[&str] = &[
    "Any", "Array", "Boolean", "Byte", "Char",
    "Double", "Float", "Int", "List", "Long",
    "Map", "Nothing", "Short", "String", "Unit",
];

static KW_PYTHON: &[&str] = &[
    "False", "None", "True", "and", "as",
    "assert", "async", "await", "break", "class",
    "continue", "def", "del", "elif", "else",
    "except", "finally", "for", "from", "global",
    "if", "import", "in", "is", "lambda",
    "match", "nonlocal", "not", "or", "pass",
    "raise", "return", "try", "while", "with",
    "yield",
];
static TY_PYTHON: &[&str] = &[
    "bool", "bytearray", "bytes", "complex", "dict",
    "float", "frozenset", "int", "list", "object",
    "set", "str", "tuple", "type",
];

static KW_RUBY: &[&str] = &[
    "BEGIN", "END", "alias", "and", "begin",
    "break", "case", "class", "def", "defined?",
    "do", "else", "elsif", "end", "ensure",
    "false", "for", "if", "in", "module",
    "next", "nil", "not", "or", "redo",
    "rescue", "retry", "return", "self", "super",
    "then", "true", "undef", "unless", "until",
    "when", "while", "yield",
];
static TY_RUBY: &[&str] = &[
    "Array", "Comparable", "Enumerable", "Float", "Hash",
    "Integer", "Object", "Proc", "Range", "String",
    "Symbol", "Time",
];

static KW_JS: &[&str] = &[
    "async", "await", "break", "case", "catch",
    "class", "const", "continue", "debugger", "default",
    "delete", "do", "else", "export", "extends",
    "false", "finally", "for", "from", "function",
    "get", "if", "import", "in", "instanceof",
    "let", "new", "null", "of", "return",
    "set", "static", "super", "switch", "this",
    "throw", "true", "try", "typeof", "undefined",
    "var", "void", "while", "with", "yield",
];
static TY_JS: &[&str] = &[
    "Array", "Boolean", "Date", "Error", "Function",
    "Map", "Number", "Object", "Promise", "RegExp",
    "Set", "String", "Symbol", "WeakMap", "WeakSet",
];

static KW_TS: &[&str] = &[
    "abstract", "any", "as", "asserts", "async",
    "await", "break", "case", "catch", "class",
    "const", "continue", "declare", "default", "delete",
    "do", "else", "enum", "export", "extends",
    "false", "finally", "for", "from", "function",
    "get", "if", "implements", "import", "in",
    "infer", "instanceof", "interface", "is", "keyof",
    "let", "namespace", "never", "new", "null",
    "of", "override", "private", "protected", "public",
    "readonly", "return", "satisfies", "set", "static",
    "super", "switch", "this", "throw", "true",
    "try", "type", "typeof", "undefined", "unique",
    "unknown", "var", "void", "while", "yield",
];
static TY_TS: &[&str] = &[
    "Array", "Boolean", "Date", "Error", "Function",
    "Map", "Number", "Object", "Promise", "Record",
    "RegExp", "Set", "String", "Symbol", "bigint",
    "boolean", "never", "number", "string", "unknown",
    "void",
];

static KW_PHP: &[&str] = &[
    "abstract", "and", "array", "as", "break",
    "callable", "case", "catch", "class", "clone",
    "const", "continue", "declare", "default", "do",
    "echo", "else", "elseif", "empty", "enddeclare",
    "endfor", "endforeach", "endif", "endswitch", "endwhile",
    "enum", "extends", "false", "final", "finally",
    "fn", "for", "foreach", "function", "global",
    "goto", "if", "implements", "include", "include_once",
    "instanceof", "insteadof", "interface", "isset", "list",
    "match", "namespace", "new", "null", "or",
    "print", "private", "protected", "public", "readonly",
    "require", "require_once", "return", "static", "switch",
    "throw", "trait", "true", "try", "unset",
    "use", "var", "while", "xor",
];
static TY_PHP: &[&str] = &[
    "bool", "float", "int", "iterable", "mixed",
    "object", "string", "void",
];

static KW_PERL: &[&str] = &[
    "bless", "chomp", "chop", "close", "die",
    "do", "each", "else", "elsif", "eval",
    "exit", "for", "foreach", "given", "goto",
    "if", "keys", "last", "local", "my",
    "next", "no", "our", "package", "print",
    "printf", "push", "redo", "require", "return",
    "scalar", "shift", "sort", "splice", "split",
    "sub", "unless", "until", "use", "values",
    "wantarray", "when", "while",
];
static TY_PERL: &[&str] = &[
    "ARRAY", "CODE", "HASH", "SCALAR", "undef",
];

static KW_LUA: &[&str] = &[
    "and", "break", "do", "else", "elseif",
    "end", "false", "for", "function", "goto",
    "if", "in", "local", "nil", "not",
    "or", "repeat", "return", "then", "true",
    "until", "while",
];
static TY_LUA: &[&str] = &[
    "_G", "coroutine", "math", "os", "string",
    "table",
];

static KW_SHELL: &[&str] = &[
    "case", "do", "done", "elif", "else",
    "esac", "fi", "for", "function", "if",
    "in", "local", "readonly", "return", "select",
    "then", "until", "while",
];
static TY_SHELL: &[&str] = &[
    "BASH_SOURCE", "HOME", "IFS", "PATH", "PWD",
    "SHELL", "USER", "bash", "echo", "export",
    "printf", "read", "set", "shift", "source",
    "test",
];

static KW_PWSH: &[&str] = &[
    "begin", "break", "catch", "class", "continue",
    "data", "do", "dynamicparam", "else", "elseif",
    "end", "enum", "exit", "filter", "finally",
    "for", "foreach", "from", "function", "hidden",
    "if", "in", "param", "process", "return",
    "static", "switch", "throw", "trap", "try",
    "until", "using", "while", "workflow",
];
static TY_PWSH: &[&str] = &[
    "bool", "byte", "char", "decimal", "double",
    "float", "int", "long", "object", "string",
    "void",
];

static KW_BATCH: &[&str] = &[
    "call", "defined", "do", "echo", "else",
    "endlocal", "errorlevel", "exist", "exit", "for",
    "goto", "if", "in", "not", "pause",
    "rem", "set", "setlocal", "shift", "start",
];
static TY_BATCH: &[&str] = &[];

static KW_SQL: &[&str] = &[
    "ADD", "ALL", "ALTER", "AND", "AS",
    "ASC", "BEGIN", "BETWEEN", "BY", "CASE",
    "CHECK", "COLUMN", "COMMIT", "CONSTRAINT", "CREATE",
    "CROSS", "DATABASE", "DEFAULT", "DELETE", "DESC",
    "DISTINCT", "DROP", "ELSE", "END", "EXISTS",
    "FOREIGN", "FROM", "FULL", "GROUP", "HAVING",
    "IN", "INDEX", "INNER", "INSERT", "INTO",
    "IS", "JOIN", "KEY", "LEFT", "LIKE",
    "LIMIT", "NOT", "NULL", "OFFSET", "ON",
    "OR", "ORDER", "OUTER", "PRIMARY", "REFERENCES",
    "RIGHT", "ROLLBACK", "SELECT", "SET", "TABLE",
    "THEN", "TRANSACTION", "UNION", "UNIQUE", "UPDATE",
    "VALUES", "VIEW", "WHEN", "WHERE", "WITH",
];
static TY_SQL: &[&str] = &[
    "BIGINT", "BLOB", "BOOLEAN", "CHAR", "DATE",
    "DATETIME", "DECIMAL", "DOUBLE", "FLOAT", "INT",
    "INTEGER", "JSON", "NUMERIC", "REAL", "SMALLINT",
    "TEXT", "TIMESTAMP", "UUID", "VARCHAR",
];

static KW_MAKE: &[&str] = &[
    "call", "define", "else", "endef", "endif",
    "eval", "foreach", "if", "ifdef", "ifeq",
    "ifndef", "ifneq", "include", "origin", "shell",
    "subst", "wildcard",
];
static TY_MAKE: &[&str] = &[
    "AR", "CC", "CFLAGS", "CPPFLAGS", "CXX",
    "CXXFLAGS", "LDFLAGS", "MAKE", "SHELL",
];

static KW_CMAKE: &[&str] = &[
    "break", "cmake_minimum_required", "continue", "else", "elseif",
    "endforeach", "endfunction", "endif", "endmacro", "endwhile",
    "foreach", "function", "if", "include", "macro",
    "message", "option", "project", "return", "set",
    "target_compile_definitions", "target_include_directories", "target_link_libraries", "while",
];
static TY_CMAKE: &[&str] = &[
    "AND", "BOOL", "COMMAND", "DEFINED", "EXISTS",
    "FALSE", "FILE", "NOT", "OFF", "ON",
    "OR", "PATH", "STREQUAL", "TRUE",
];

static KW_NONE: &[&str] = &[];
static TY_NONE: &[&str] = &[];

// ── 批次 0.5 新增的 14 张表 ───────────────────────────────────────────

/// Haskell（`--` 行注释、`{- -}` 块注释 —— 嵌套降级见 `DEF_HASKELL`）。
static KW_HASKELL: &[&str] = &[
    "as", "case", "class", "data", "default",
    "deriving", "do", "else", "foreign", "hiding",
    "if", "import", "in", "infix", "infixl",
    "infixr", "instance", "let", "module", "newtype",
    "of", "qualified", "then", "type", "where",
];
static TY_HASKELL: &[&str] = &[
    "Bool", "Char", "Double", "Either", "Float",
    "IO", "Int", "Integer", "Maybe", "Ordering",
    "Rational", "String", "Word",
];

/// Elixir（`#` 行注释，atom 是 `:name` 而不是 `'name'`）。
static KW_ELIXIR: &[&str] = &[
    "after", "and", "case", "catch", "cond",
    "def", "defimpl", "defmodule", "defp", "defprotocol",
    "defstruct", "do", "else", "end", "false",
    "fn", "for", "if", "import", "in",
    "nil", "not", "or", "quote", "raise",
    "receive", "require", "rescue", "true", "try",
    "unless", "unquote", "use", "when", "with",
];
static TY_ELIXIR: &[&str] = &[
    "Agent", "Application", "Enum", "File", "GenServer",
    "IO", "Kernel", "List", "Map", "MapSet",
    "Process", "Range", "Stream", "String", "Supervisor",
    "Task", "Tuple",
];

/// Erlang（`%` 行注释，atom 是 `'单引号'` —— 见 `DEF_ERLANG` 的取舍）。
static KW_ERLANG: &[&str] = &[
    "after", "and", "andalso", "band", "begin",
    "bnot", "bor", "bsl", "bsr", "bxor",
    "case", "catch", "cond", "div", "end",
    "fun", "if", "let", "maybe", "not",
    "of", "or", "orelse", "receive", "rem",
    "try", "when", "xor",
];
static TY_ERLANG: &[&str] = &[
    "atom", "binary", "bitstring", "boolean", "byte",
    "char", "float", "fun", "integer", "list",
    "map", "nil", "none", "number", "pid",
    "port", "reference", "string", "tuple",
];

/// Clojure（`;` 行注释，`-` 是标识符字符 —— `ident_extra: b"-"`）。
static KW_CLOJURE: &[&str] = &[
    "catch", "cond", "def", "defmacro", "defmulti",
    "defn", "defn-", "defonce", "defrecord", "defstruct",
    "deftype", "do", "doseq", "dosync", "dotimes",
    "fn", "for", "future", "if", "if-let",
    "if-not", "import", "in-ns", "let", "letfn",
    "locking", "loop", "ns", "proxy", "recur",
    "refer-clojure", "require", "throw", "try", "use",
    "when", "when-let", "when-not", "while",
];
static TY_CLOJURE: &[&str] = &[
    "BigDecimal", "BigInteger", "Character", "Double",
    "Keyword", "Long", "Map", "PersistentVector", "Ratio",
    "Seq", "Set", "String", "Vector",
];

/// Nim（`#` 行注释、`#[ ]#` 块注释、缩进语言）。
static KW_NIM: &[&str] = &[
    "and", "as", "asm", "block", "break",
    "case", "cast", "concept", "const", "continue",
    "converter", "defer", "discard", "distinct", "div",
    "do", "elif", "else", "end", "enum",
    "except", "export", "finally", "for", "from",
    "func", "if", "import", "in", "include",
    "interface", "is", "isnot", "iterator", "let",
    "macro", "method", "mixin", "mod", "nil",
    "not", "notin", "object", "of", "or",
    "out", "proc", "ptr", "raise", "ref",
    "return", "shl", "shr", "static", "template",
    "try", "tuple", "type", "using", "var",
    "when", "while", "with", "without", "xor",
    "yield",
];
static TY_NIM: &[&str] = &[
    "BiggestFloat", "BiggestInt", "BiggestUInt", "bool", "byte",
    "char", "cstring", "float", "float32", "float64",
    "int", "int16", "int32", "int64", "int8",
    "pointer", "range", "seq", "set", "string",
    "uint", "uint16", "uint32", "uint64", "uint8",
    "void",
];

/// Julia（`#` 行注释、`#= =#` 块注释 —— 嵌套降级见 `DEF_JULIA`）。
static KW_JULIA: &[&str] = &[
    "abstract", "baremodule", "begin", "break", "catch",
    "ccall", "const", "continue", "do", "else",
    "elseif", "end", "export", "false", "finally",
    "for", "function", "global", "if", "import",
    "in", "isa", "let", "local", "macro",
    "module", "mutable", "primitive", "quote", "return",
    "struct", "true", "try", "type", "using",
    "where", "while",
];
static TY_JULIA: &[&str] = &[
    "Any", "Array", "Bool", "Char", "Complex",
    "Dict", "Float16", "Float32", "Float64", "Function",
    "Int", "Int16", "Int32", "Int64", "Int8",
    "Matrix", "Nothing", "Number", "Pair", "Real",
    "Set", "String", "Symbol", "Tuple", "UInt",
    "UInt16", "UInt32", "UInt64", "UInt8", "Vector",
];

/// R（`#` 行注释；`<-` 赋值里 `-` **不是**标识符字符 —— 见 `DEF_R`）。
///
/// 表按**字节序**排：大写字母（`0x41..0x5A`）全部在小写字母（`0x61..0x7A`）
/// 之前，所以 `TRUE` / `NULL` / `NA` 排在最前面 —— 这正是 `syntax::lookup`
/// 的 `as_bytes().cmp()` 要的顺序（不是「按字母表的不区分大小写顺序」）。
static KW_R: &[&str] = &[
    "FALSE", "Inf", "NA", "NULL", "NaN",
    "TRUE", "break", "else", "for", "function",
    "if", "in", "next", "repeat", "return",
    "while",
];
static TY_R: &[&str] = &[
    "character", "complex", "data.frame", "double", "factor",
    "integer", "list", "logical", "matrix", "numeric",
    "vector",
];

/// LaTeX（`%` 行注释；`\` 是命令前缀，用 `meta` 点亮）。
static KW_LATEX: &[&str] = &[
    "begin", "bibitem", "caption", "chapter", "cite",
    "documentclass", "end", "footnote", "include", "input",
    "item", "label", "paragraph", "part", "ref",
    "section", "setlength", "subparagraph", "subsection", "subsubsection",
    "textbf", "textit", "texttt", "title", "usepackage",
];
static TY_LATEX: &[&str] = &[
    "article", "book", "document", "enumerate", "equation",
    "figure", "itemize", "report", "table", "tabular",
    "verbatim",
];

/// Fortran（`!` 行注释；**大小写不敏感的语言** —— 表里同时放小写与大写，
/// 见 `DEF_FORTRAN` 关于「扫描器的关键字二分是大小写敏感的」那段说明）。
static KW_FORTRAN: &[&str] = &[
    "ALLOCATABLE", "ASSOCIATE", "BLOCK", "CALL", "CASE",
    "CHARACTER", "CLASS", "CONTAINS", "CONTINUE", "CYCLE",
    "DEALLOCATE", "DO", "ELSE", "ELSEIF", "ELSEWHERE",
    "END", "ENDDO", "ENDFILE", "ENDIF", "ENDSELECT",
    "ENDWHERE", "ENTRY", "EXIT", "EXTERNAL", "FUNCTION",
    "GOTO", "IF", "IMPLICIT", "INCLUDE", "INQUIRE",
    "INTENT", "INTERFACE", "INTRINSIC", "KIND", "LEN",
    "MODULE", "NAMELIST", "NONE", "NULLIFY", "ONLY",
    "OPEN", "OPERATOR", "OPTIONAL", "PARAMETER", "PAUSE",
    "POINTER", "PRINT", "PRIVATE", "PROCEDURE", "PROGRAM",
    "PUBLIC", "PURE", "READ", "RECURSIVE", "RESULT",
    "RETURN", "SAVE", "SELECT", "SEQUENCE", "STOP",
    "SUBROUTINE", "TARGET", "THEN", "TYPE", "USE",
    "VALUE", "WHERE", "WHILE", "WRITE",
    "allocate", "associate", "block", "call", "case",
    "character", "class", "contains", "continue", "cycle",
    "deallocate", "do", "else", "elseif", "elsewhere",
    "end", "enddo", "endfile", "endif", "endselect",
    "endwhere", "entry", "exit", "external", "function",
    "goto", "if", "implicit", "include", "inquire",
    "intent", "interface", "intrinsic", "kind", "len",
    "module", "namelist", "none", "nullify", "only",
    "open", "operator", "optional", "parameter", "pause",
    "pointer", "print", "private", "procedure", "program",
    "public", "pure", "read", "recursive", "result",
    "return", "save", "select", "sequence", "stop",
    "subroutine", "target", "then", "type", "use",
    "value", "where", "while", "write",
];
static TY_FORTRAN: &[&str] = &[
    "COMPLEX", "DOUBLE", "INTEGER", "LOGICAL", "REAL",
    "complex", "double", "integer", "logical", "real",
];

/// MATLAB（`%` 行注释；`'` 既开字符串又是转置 —— 按字符串处理，见 `DEF_MATLAB`）。
static KW_MATLAB: &[&str] = &[
    "break", "case", "catch", "classdef", "continue",
    "else", "elseif", "end", "for", "function",
    "global", "if", "otherwise", "parfor", "persistent",
    "return", "spmd", "switch", "try", "while",
];
static TY_MATLAB: &[&str] = &[
    "char", "double", "int16", "int32", "int64",
    "int8", "logical", "single", "string", "struct",
    "uint16", "uint32", "uint64", "uint8",
];

/// Ada（`--` 行注释；大小写不敏感，同 Fortran 的双表处置）。
static KW_ADA: &[&str] = &[
    "ABORT", "ABS", "ABSTRACT", "ACCEPT", "ACCESS",
    "ALIASED", "ALL", "AND", "ARRAY", "AT",
    "BEGIN", "BODY", "CASE", "CONSTANT", "DECLARE",
    "DELAY", "DELTA", "DIGITS", "DO", "ELSE",
    "ELSIF", "END", "ENTRY", "EXCEPTION", "EXIT",
    "FOR", "FUNCTION", "GENERIC", "GOTO", "IF",
    "IN", "INTERFACE", "IS", "LIMITED", "LOOP",
    "MOD", "NEW", "NOT", "NULL", "OF",
    "OR", "OTHERS", "OUT", "OVERRIDING", "PACKAGE",
    "PRAGMA", "PRIVATE", "PROCEDURE", "PROTECTED", "RAISE",
    "RANGE", "RECORD", "REM", "RENAMES", "REQUEUE",
    "RETURN", "REVERSE", "SELECT", "SEPARATE", "SUBTYPE",
    "SYNCHRONIZED", "TAGGED", "TASK", "TERMINATE", "THEN",
    "TYPE", "UNTIL", "USE", "WHEN", "WHILE",
    "WITH", "XOR",
    "abort", "abs", "abstract", "accept", "access",
    "aliased", "all", "and", "array", "at",
    "begin", "body", "case", "constant", "declare",
    "delay", "delta", "digits", "do", "else",
    "elsif", "end", "entry", "exception", "exit",
    "for", "function", "generic", "goto", "if",
    "in", "interface", "is", "limited", "loop",
    "mod", "new", "not", "null", "of",
    "or", "others", "out", "overriding", "package",
    "pragma", "private", "procedure", "protected", "raise",
    "range", "record", "rem", "renames", "requeue",
    "return", "reverse", "select", "separate", "subtype",
    "synchronized", "tagged", "task", "terminate", "then",
    "type", "until", "use", "when", "while",
    "with", "xor",
];
static TY_ADA: &[&str] = &[
    "BOOLEAN", "CHARACTER", "DURATION", "FLOAT", "INTEGER",
    "LONG_FLOAT", "LONG_INTEGER", "NATURAL", "POSITIVE",
    "SHORT_FLOAT", "SHORT_INTEGER", "STRING",
    "boolean", "character", "duration", "float", "integer",
    "long_float", "long_integer", "natural", "positive",
    "short_float", "short_integer", "string",
];

/// VimScript（`"` 是**行注释**而不是字符串 —— 这是 Vim 脚本最反直觉的一条，
/// 见 `DEF_VIMSCRIPT`）。
static KW_VIMSCRIPT: &[&str] = &[
    "abort", "augroup", "autocmd", "break", "call",
    "catch", "command", "continue", "else", "elseif",
    "endfor", "endfunction", "endif", "endtry", "endwhile",
    "for", "function", "if", "in", "let",
    "return", "set", "throw", "try", "unlet",
    "while",
];
static TY_VIMSCRIPT: &[&str] = &[
    "g:", "l:", "s:", "v:", "w:",
];

/// Protobuf（`//` 与 `/* */`；关键字是 message/enum/service/rpc/oneof/…）。
static KW_PROTOBUF: &[&str] = &[
    "enum", "extend", "extensions", "import", "map",
    "message", "oneof", "option", "optional", "package",
    "repeated", "required", "reserved", "returns", "rpc",
    "service", "stream", "syntax", "to", "weak",
];
static TY_PROTOBUF: &[&str] = &[
    "bool", "bytes", "double", "fixed32", "fixed64",
    "float", "int32", "int64", "sfixed32", "sfixed64",
    "sint32", "sint64", "string", "uint32", "uint64",
];

/// GraphQL（`#` 行注释；`"""` 是块字符串）。
static KW_GRAPHQL: &[&str] = &[
    "directive", "enum", "extend", "fragment", "implements",
    "input", "interface", "mutation", "on", "query",
    "scalar", "schema", "subscription", "type", "union",
];
static TY_GRAPHQL: &[&str] = &[
    "Boolean", "Float", "ID", "Int", "String",
];

// ── extend 表（每份定义一张，编译期展开）──────────────────────────────

/// 「`//` 行注释 + `/* */` 块注释 + `"`/`'` 字符串 + 数字 + 标识符」的 C 系首字节表。
///
/// `meta` 是语言自己的元数据首字节（Rust 没有 —— 它的 `#` 只出现在
/// `#[attribute]` 里，走 `meta` 扩展；C 系的 `#` 是预处理指令）。
macro_rules! c_like_extend {
    (meta: [$($m:expr),* $(,)?], quote: [$($q:expr),* $(,)?]) => {{
        let mut t = ident_heads([Extend::NONE; 256]);
        t = number_heads(t);
        $(
            t[$m as usize] = Extend::META;
        )*
        $(
            t[$q as usize] = Extend::QUOTE;
        )*
        t[b'/' as usize] = Extend::COMMENT;
        t[b'(' as usize] = Extend::NONE;
        t
    }};
}

// ── 47 份定义 ─────────────────────────────────────────────────────────

/// Rust。
static DEF_RUST: Definition = lang! {
    name: "rust",
    // 跨行上下文的开关都以 `/` 打头（`/*` 与 `*/`）。
    must_include: b"/",
    contexts: CTX_RUST_BLOCK_COMMENT,
    extend: &{
        let mut t = c_like_extend!(meta: [b'#'], quote: [b'"']);
        // 字符字面量 `'a'` 与生命期 `'a` 共享首字节：本阶段**不区分**
        // （生命期不着色、字符字面量按字符串色）。这是取舍，见 P8 报告。
        t[b'\'' as usize] = Extend::QUOTE;
        t
    },
    keywords: KW_RUST,
    types: TY_RUST,
    line_comment: b"//",
    block_comment: Some((b"/*", b"*/")),
    quotes: QUOTES_DQ_SQ,
    meta: &[b"#"],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// C。
static DEF_C: Definition = lang! {
    name: "c",
    must_include: b"/",
    contexts: CTX_C_BLOCK_COMMENT,
    extend: &{
        c_like_extend!(meta: [b'#'], quote: [b'"', b'\''])
    },
    keywords: KW_C,
    types: TY_C,
    line_comment: b"//",
    block_comment: Some((b"/*", b"*/")),
    quotes: QUOTES_DQ_SQ,
    meta: &[b"#"],
    meta_start_only: true,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// C++。
static DEF_CPP: Definition = lang! {
    name: "cpp",
    must_include: b"/",
    contexts: CTX_C_BLOCK_COMMENT,
    extend: &{
        c_like_extend!(meta: [b'#'], quote: [b'"', b'\''])
    },
    keywords: KW_CPP,
    types: TY_CPP,
    line_comment: b"//",
    block_comment: Some((b"/*", b"*/")),
    quotes: QUOTES_DQ_SQ,
    meta: &[b"#"],
    meta_start_only: true,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// Go。
static DEF_GO: Definition = lang! {
    name: "go",
    must_include: b"/`",
    contexts: CTX_C_BLOCK_COMMENT,
    extend: &{
        c_like_extend!(meta: [], quote: [b'"', b'\'', b'`'])
    },
    keywords: KW_GO,
    types: TY_GO,
    line_comment: b"//",
    block_comment: Some((b"/*", b"*/")),
    quotes: QUOTES_DQ_SQ,
    meta: &[],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// Zig。
static DEF_ZIG: Definition = lang! {
    name: "zig",
    must_include: b"/",
    contexts: CTX_C_BLOCK_COMMENT,
    extend: &{
        let mut t = c_like_extend!(meta: [], quote: [b'"', b'\'']);
        t[b'@' as usize] = Extend::META; // 内置函数 `@intCast`
        t
    },
    keywords: KW_ZIG,
    types: TY_ZIG,
    line_comment: b"//",
    block_comment: None,
    quotes: QUOTES_DQ_SQ,
    meta: &[b"@"],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// C#。
static DEF_CSHARP: Definition = lang! {
    name: "csharp",
    must_include: b"/",
    contexts: CTX_C_BLOCK_COMMENT,
    extend: &{
        let mut t = c_like_extend!(meta: [], quote: [b'"', b'\'']);
        t[b'#' as usize] = Extend::META; // `#region` / `#if`
        t[b'@' as usize] = Extend::META; // `@class` / 逐字字符串前缀
        t
    },
    keywords: KW_CSHARP,
    types: TY_CSHARP,
    line_comment: b"//",
    block_comment: Some((b"/*", b"*/")),
    quotes: QUOTES_DQ_SQ,
    meta: &[b"#", b"@"],
    meta_start_only: true,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// Java。
static DEF_JAVA: Definition = lang! {
    name: "java",
    must_include: b"/",
    contexts: CTX_C_BLOCK_COMMENT,
    extend: &{
        let mut t = c_like_extend!(meta: [b'@'], quote: [b'"']);
        t[b'\'' as usize] = Extend::QUOTE;
        t
    },
    keywords: KW_JAVA,
    types: TY_JAVA,
    line_comment: b"//",
    block_comment: Some((b"/*", b"*/")),
    quotes: QUOTES_DQ_SQ,
    meta: &[b"@"],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// Kotlin。
static DEF_KOTLIN: Definition = lang! {
    name: "kotlin",
    must_include: b"/",
    contexts: CTX_C_BLOCK_COMMENT,
    extend: &{
        let mut t = c_like_extend!(meta: [b'@'], quote: [b'"']);
        t[b'\'' as usize] = Extend::QUOTE;
        t
    },
    keywords: KW_KOTLIN,
    types: TY_KOTLIN,
    line_comment: b"//",
    block_comment: Some((b"/*", b"*/")),
    quotes: QUOTES_DQ_SQ,
    meta: &[b"@"],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// Python。
///
/// 三引号（`"""` 与 `'''`）是**跨行上下文**：`"""` 打开编号 1，`'''` 打开编号 2，
/// 各自被同名的三引号关闭。这是 P8 单测里点名要的一项。
static CTX_PYTHON: &[ContextDef] = &[
    ContextDef::simple(Style::Default, End::line_end()),
    ContextDef::simple(Style::String, End::new(b"\"\"\"")),
    ContextDef::simple(Style::String, End::new(b"'''")),
];

static DEF_PYTHON: Definition = lang! {
    name: "python",
    // 三引号以 `"` / `'` 打头；行注释以 `#` 打头。
    must_include: b"\"'#",
    contexts: CTX_PYTHON,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t = number_heads(t);
        t[b'#' as usize] = Extend::COMMENT;
        t[b'"' as usize] = Extend::QUOTE;
        t[b'\'' as usize] = Extend::QUOTE;
        t[b'@' as usize] = Extend::META; // 装饰器
        t
    },
    keywords: KW_PYTHON,
    types: TY_PYTHON,
    line_comment: b"#",
    block_comment: None,
    quotes: QUOTES_DQ_SQ,
    meta: &[b"@"],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// Ruby。
static DEF_RUBY: Definition = lang! {
    name: "ruby",
    must_include: b"#",
    contexts: CTX_NONE,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t = number_heads(t);
        t[b'#' as usize] = Extend::COMMENT;
        t[b'"' as usize] = Extend::QUOTE;
        t[b'\'' as usize] = Extend::QUOTE;
        t[b':' as usize] = Extend::NONE; // `:symbol` 本阶段不着色
        t
    },
    keywords: KW_RUBY,
    types: TY_RUBY,
    line_comment: b"#",
    block_comment: None,
    quotes: QUOTES_DQ_SQ,
    meta: &[],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// JavaScript。
static DEF_JS: Definition = lang! {
    name: "javascript",
    must_include: b"/",
    contexts: CTX_C_BLOCK_COMMENT,
    extend: &{
        c_like_extend!(meta: [], quote: [b'"', b'\'', b'`'])
    },
    keywords: KW_JS,
    types: TY_JS,
    line_comment: b"//",
    block_comment: Some((b"/*", b"*/")),
    quotes: &[Quote {
        open: b"\"",
        close: b"\"",
        style: Style::String,
        escape: true,
    }, Quote {
        open: b"'",
        close: b"'",
        style: Style::String,
        escape: true,
    }, Quote {
        open: b"`",
        close: b"`",
        style: Style::String,
        escape: true,
    }],
    meta: &[],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// TypeScript。
static DEF_TS: Definition = lang! {
    name: "typescript",
    must_include: b"/",
    contexts: CTX_C_BLOCK_COMMENT,
    extend: &{
        c_like_extend!(meta: [], quote: [b'"', b'\'', b'`'])
    },
    keywords: KW_TS,
    types: TY_TS,
    line_comment: b"//",
    block_comment: Some((b"/*", b"*/")),
    quotes: QUOTES_DQ_SQ,
    meta: &[],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// JSX / TSX（按 TS 处理 —— JSX 的标签语法本阶段不着色）。
static DEF_JSX: Definition = lang! {
    name: "jsx",
    must_include: b"/",
    contexts: CTX_C_BLOCK_COMMENT,
    extend: &{
        c_like_extend!(meta: [], quote: [b'"', b'\'', b'`'])
    },
    keywords: KW_TS,
    types: TY_TS,
    line_comment: b"//",
    block_comment: Some((b"/*", b"*/")),
    quotes: QUOTES_DQ_SQ,
    meta: &[],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// PHP。
static DEF_PHP: Definition = lang! {
    name: "php",
    must_include: b"/#",
    contexts: CTX_C_BLOCK_COMMENT,
    extend: &{
        let mut t = c_like_extend!(meta: [], quote: [b'"', b'\'']);
        t[b'#' as usize] = Extend::COMMENT;
        t[b'$' as usize] = Extend::ID;
        t
    },
    keywords: KW_PHP,
    types: TY_PHP,
    line_comment: b"//",
    block_comment: Some((b"/*", b"*/")),
    quotes: QUOTES_DQ_SQ,
    meta: &[],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// Perl。
static DEF_PERL: Definition = lang! {
    name: "perl",
    must_include: b"#",
    contexts: CTX_NONE,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t = number_heads(t);
        t[b'#' as usize] = Extend::COMMENT;
        t[b'"' as usize] = Extend::QUOTE;
        t[b'\'' as usize] = Extend::QUOTE;
        t[b'$' as usize] = Extend::ID;
        t[b'@' as usize] = Extend::ID;
        t[b'%' as usize] = Extend::ID;
        t
    },
    keywords: KW_PERL,
    types: TY_PERL,
    line_comment: b"#",
    block_comment: None,
    quotes: QUOTES_DQ_SQ,
    meta: &[],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// Lua。
///
/// `--[[ … ]]` 是跨行块注释（Lua 的真实语法），单行 `--` 是行注释。
/// 两者共享 `-` 首字节 —— 状态机看第二个字节区分。
static CTX_LUA: &[ContextDef] = &[
    ContextDef::simple(Style::Default, End::line_end()),
    ContextDef::simple(Style::Comment, End::new(b"]]")),
];

static DEF_LUA: Definition = lang! {
    name: "lua",
    // Lua 的 `--[[ … ]]`：开串是 `--[[`（`-` 打头），**结束串是 `]]`（`]` 打头）**。
    // 三个字节都要在集合里 —— 漏掉 `]` 会让「只含 `]]` 的一行」被预筛跳过，
    // 于是块注释**永远不会关闭**（`every_definition_is_well_formed` 抓到的）。
    must_include: b"-[],",
    contexts: CTX_LUA,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t = number_heads(t);
        t[b'-' as usize] = Extend::COMMENT;
        t[b'"' as usize] = Extend::QUOTE;
        t[b'\'' as usize] = Extend::QUOTE;
        t
    },
    keywords: KW_LUA,
    types: TY_LUA,
    line_comment: b"--",
    block_comment: Some((b"--[[", b"]]")),
    quotes: QUOTES_DQ_SQ,
    meta: &[],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// Shell（bash / sh / zsh）。
static DEF_SHELL: Definition = lang! {
    name: "shell",
    must_include: b"#",
    contexts: CTX_NONE_EMPTY,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t = number_heads(t);
        t[b'#' as usize] = Extend::COMMENT;
        t[b'"' as usize] = Extend::QUOTE;
        t[b'\'' as usize] = Extend::QUOTE;
        t[b'$' as usize] = Extend::ID;
        t
    },
    keywords: KW_SHELL,
    types: TY_SHELL,
    line_comment: b"#",
    block_comment: None,
    quotes: QUOTES_DQ_SQ,
    meta: &[b"#"],
    // `#` 只在行首是注释起点：`echo a#b` 里的 `#` 不是注释。
    meta_start_only: true,
    ident: true,
    numbers: false,
    call_style: None,
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// PowerShell。
static CTX_PWSH: &[ContextDef] = &[
    ContextDef::simple(Style::Default, End::line_end()),
    ContextDef::simple(Style::Comment, End::new(b"#>")),
];

static DEF_PWSH: Definition = lang! {
    name: "powershell",
    must_include: b"#<",
    contexts: CTX_PWSH,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t = number_heads(t);
        t[b'#' as usize] = Extend::COMMENT;
        t[b'"' as usize] = Extend::QUOTE;
        t[b'\'' as usize] = Extend::QUOTE;
        t[b'$' as usize] = Extend::ID;
        t
    },
    keywords: KW_PWSH,
    types: TY_PWSH,
    line_comment: b"#",
    block_comment: Some((b"<#", b"#>")),
    quotes: QUOTES_DQ_SQ,
    meta: &[],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: None,
    operator: None,
    ident_extra: b"",
    escape: Some(b'`'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// Batch（cmd）。
static DEF_BATCH: Definition = lang! {
    name: "batch",
    must_include: b"",
    contexts: CTX_NONE,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t[b':' as usize] = Extend::META; // `:label`
        t
    },
    keywords: KW_BATCH,
    types: TY_BATCH,
    line_comment: b"rem",
    block_comment: None,
    // Batch 本阶段**不着字符串色**（`echo "x"` 在 cmd 里没有跨行概念，
    // 而引号也用于参数分组 —— 涂色反而误导）。`quotes` 空表与 `extend`
    // 表一致，`every_definition_is_well_formed` 的第 ⑤ 条要求这一点。
    quotes: &[],
    meta: &[b":"],
    meta_start_only: true,
    ident: true,
    numbers: false,
    call_style: None,
    operator: None,
    ident_extra: b"",
    escape: None,
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// SQL。
static DEF_SQL: Definition = lang! {
    name: "sql",
    must_include: b"/-",
    contexts: CTX_C_BLOCK_COMMENT,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t = number_heads(t);
        t[b'\'' as usize] = Extend::QUOTE;
        t[b'"' as usize] = Extend::QUOTE;
        t[b'-' as usize] = Extend::COMMENT;
        t[b'/' as usize] = Extend::COMMENT;
        t
    },
    keywords: KW_SQL,
    types: TY_SQL,
    line_comment: b"--",
    block_comment: Some((b"/*", b"*/")),
    quotes: QUOTES_DQ_SQ,
    meta: &[],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: None,
    operator: None,
    ident_extra: b"",
    escape: None,
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// Makefile。
static DEF_MAKE: Definition = lang! {
    name: "makefile",
    must_include: b"#",
    contexts: CTX_NONE,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t[b'#' as usize] = Extend::COMMENT;
        t[b':' as usize] = Extend::META;
        t[b'"' as usize] = Extend::QUOTE;
        t[b'\'' as usize] = Extend::QUOTE;
        t
    },
    keywords: KW_MAKE,
    types: TY_MAKE,
    line_comment: b"#",
    block_comment: None,
    quotes: QUOTES_DQ_SQ,
    meta: &[],
    meta_start_only: false,
    ident: true,
    numbers: false,
    call_style: None,
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// CMake。
static DEF_CMAKE: Definition = lang! {
    name: "cmake",
    must_include: b"#",
    contexts: CTX_NONE,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t = number_heads(t);
        t[b'#' as usize] = Extend::COMMENT;
        t[b'"' as usize] = Extend::QUOTE;
        t[b'\'' as usize] = Extend::QUOTE;
        t
    },
    keywords: KW_CMAKE,
    types: TY_CMAKE,
    line_comment: b"#",
    block_comment: None,
    quotes: QUOTES_DQ_SQ,
    meta: &[],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// JSON（严格：没有注释、没有单引号）。
static DEF_JSON: Definition = lang! {
    name: "json",
    must_include: b"\"",
    contexts: CTX_NONE,
    extend: &{
        let mut t = [Extend::NONE; 256];
        t = number_heads(t);
        t[b'"' as usize] = Extend::QUOTE;
        t[b'-' as usize] = Extend::NUMBER; // 负号打头的数字
        t[b't' as usize] = Extend::ID;
        t[b'f' as usize] = Extend::ID;
        t[b'n' as usize] = Extend::ID;
        t
    },
    keywords: &[
        "false", "null", "true",
],
    types: TY_NONE,
    line_comment: b"",
    block_comment: None,
    quotes: QUOTES_DQ_ONLY,
    meta: &[],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: None,
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// YAML。
static DEF_YAML: Definition = lang! {
    name: "yaml",
    must_include: b"#",
    contexts: CTX_NONE,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t = number_heads(t);
        t[b'#' as usize] = Extend::COMMENT;
        t[b'"' as usize] = Extend::QUOTE;
        t[b'\'' as usize] = Extend::QUOTE;
        t[b'-' as usize] = Extend::NUMBER;
        t
    },
    keywords: &[
        "false", "no", "null", "true", "yes",
],
    types: TY_NONE,
    line_comment: b"#",
    block_comment: None,
    quotes: QUOTES_DQ_SQ,
    meta: &[],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: None,
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// TOML。
static DEF_TOML: Definition = lang! {
    name: "toml",
    must_include: b"#",
    contexts: CTX_NONE,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t = number_heads(t);
        t[b'#' as usize] = Extend::COMMENT;
        t[b'"' as usize] = Extend::QUOTE;
        t[b'\'' as usize] = Extend::QUOTE;
        t[b'[' as usize] = Extend::META; // `[table]`
        t
    },
    keywords: &[
        "false", "true",
],
    types: &[
        "float", "integer", "string", "table",
],
    line_comment: b"#",
    block_comment: None,
    quotes: QUOTES_DQ_SQ,
    meta: &[b"["],
    meta_start_only: true,
    ident: true,
    numbers: true,
    call_style: None,
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// INI / conf。
static DEF_INI: Definition = lang! {
    name: "ini",
    must_include: b"#;",
    contexts: CTX_NONE,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t[b'#' as usize] = Extend::COMMENT;
        t[b';' as usize] = Extend::COMMENT;
        t[b'[' as usize] = Extend::META;
        t
    },
    keywords: KW_NONE,
    types: KW_NONE,
    line_comment: b"#",
    block_comment: None,
    quotes: &[],
    meta: &[b"["],
    meta_start_only: true,
    ident: true,
    numbers: false,
    call_style: None,
    operator: None,
    ident_extra: b"",
    escape: None,
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// HTML。
///
/// `<!-- … -->` 是跨行上下文（需求点名的「HTML 注释」）。标签名走 `meta` 的
/// 「`<` 打头」那一支 —— 但**本阶段不着色标签名**（见 P8 报告的短板清单：
/// HTML/XML 的标签结构需要「读整个标签」的机器，而它不在结构色这一档的预算内）。
/// 实际着色的是：注释、属性值里的字符串、`<!DOCTYPE`。
static CTX_HTML: &[ContextDef] = &[
    ContextDef::simple(Style::Default, End::line_end()),
    ContextDef::simple(Style::Comment, End::new(b"-->")),
];

static DEF_HTML: Definition = lang! {
    name: "html",
    // HTML 注释的开串是 `<!--`、**结束串是 `-->`** —— 结束串不含 `<`，
    // 所以必须把 `-` 也放进集合，否则「只含 `-->` 的一行」会被预筛跳过，
    // 注释永远关不掉（`every_definition_is_well_formed` 抓到的）。
    must_include: b"<-",
    contexts: CTX_HTML,
    extend: &{
        let mut t = [Extend::NONE; 256];
        t[b'<' as usize] = Extend::COMMENT; // `<!--` 那一支由状态机看第二字节判定
        t[b'"' as usize] = Extend::QUOTE;
        t[b'\'' as usize] = Extend::QUOTE;
        t
    },
    keywords: KW_NONE,
    types: KW_NONE,
    line_comment: b"",
    block_comment: Some((b"<!--", b"-->")),
    quotes: QUOTES_DQ_SQ,
    // **标签名不着色**（P8 的短板清单里明确写了：HTML/XML 的标签结构需要
    // 「读整个标签」的机器，不在结构色这一档的预算内）。所以 `meta_prefixes`
    // 是空的 —— `<` 只在 `extend` 表里挂着 `Extend::COMMENT` 用来试 `<!--`，
    // 试不中时按普通字节处理（`html_attribute_strings_are_coloured` 抓到的
    // 「`<` 被染成 Meta」就是 meta_prefixes 非空造成的）。
    meta: &[],
    meta_start_only: false,
    ident: false,
    numbers: false,
    call_style: None,
    operator: None,
    ident_extra: b"",
    escape: None,
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// XML（与 HTML 同一套：注释跨行、属性值字符串）。
static DEF_XML: Definition = lang! {
    name: "xml",
    // 同 HTML：`<!--` 开、`-->` 关。
    must_include: b"<-",
    contexts: CTX_HTML,
    extend: &{
        let mut t = [Extend::NONE; 256];
        t[b'<' as usize] = Extend::COMMENT;
        t[b'"' as usize] = Extend::QUOTE;
        t[b'\'' as usize] = Extend::QUOTE;
        t
    },
    keywords: KW_NONE,
    types: KW_NONE,
    line_comment: b"",
    block_comment: Some((b"<!--", b"-->")),
    quotes: QUOTES_DQ_SQ,
    meta: &[],
    meta_start_only: false,
    ident: false,
    numbers: false,
    call_style: None,
    operator: None,
    ident_extra: b"",
    escape: None,
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// CSS。
static CTX_CSS: &[ContextDef] = &[
    ContextDef::simple(Style::Default, End::line_end()),
    ContextDef::simple(Style::Comment, End::new(b"*/")),
];

static DEF_CSS: Definition = lang! {
    name: "css",
    must_include: b"/",
    contexts: CTX_CSS,
    extend: &{
        let mut t = [Extend::NONE; 256];
        t = number_heads(t);
        t[b'/' as usize] = Extend::COMMENT;
        t[b'"' as usize] = Extend::QUOTE;
        t[b'\'' as usize] = Extend::QUOTE;
        t[b'@' as usize] = Extend::META; // `@media`
        t[b'#' as usize] = Extend::META; // `#id`
        t[b'.' as usize] = Extend::META; // `.class`
        t
    },
    keywords: &[
        "inherit", "initial", "none", "unset",
],
    types: &[
        "absolute", "auto", "block", "flex", "grid",
        "inline", "relative",
],
    line_comment: b"",
    block_comment: Some((b"/*", b"*/")),
    quotes: QUOTES_DQ_SQ,
    meta: &[b"@", b"#", b"."],
    meta_start_only: false,
    ident: false,
    numbers: true,
    call_style: None,
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// Diff / patch：`+` 行、`-` 行、`@@` 头。
static CTX_DIFF: &[ContextDef] = &[ContextDef::simple(Style::Default, End::line_end())];

static DEF_DIFF: Definition = lang! {
    name: "diff",
    must_include: b"+-@",
    contexts: CTX_DIFF,
    extend: &{
        let mut t = [Extend::NONE; 256];
        t[b'+' as usize] = Extend::META;
        t[b'-' as usize] = Extend::META;
        t[b'@' as usize] = Extend::META;
        t
    },
    keywords: KW_NONE,
    types: KW_NONE,
    line_comment: b"",
    block_comment: None,
    quotes: &[],
    meta: &[b"+", b"-", b"@"],
    meta_start_only: true,
    ident: false,
    numbers: false,
    call_style: None,
    operator: None,
    ident_extra: b"",
    escape: None,
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// **Markdown**（FR-5.1 的 P0 六类：标题 / 强调 / 列表 / 引用 / 代码块 / 表格，
/// 另加任务框）。
///
/// # 为什么 Markdown 的 `extend` 表几乎是空的
///
/// 它的结构全在**行首**：`# ` 是标题、`> ` 是引用、`- `/`* `/`1. ` 是列表、
/// ```` ``` ```` 是围栏、`|…|` 是表格、`- [ ]` 是任务框。首字节派发只能看到
/// 「第一个字节是不是 `#`」，看不到「`#` 后面是不是空格」，也看不到「`|` 在行尾
/// 还有一个」。所以 Markdown 走的是 [`crate::scan::scan_markup_prefix`] 那条
/// 专用的行首扫描，`extend` 只留「`` ` `` 开围栏」与「`\\` 转义」两条。
static CTX_MARKDOWN: &[ContextDef] = &[
    ContextDef::simple(Style::Default, End::line_end()),
    // 编号 1：代码围栏内。**不响应任何标记** —— 围栏里是代码，不是 Markdown。
    //
    // # 为什么结束串是**两个**
    //
    // CommonMark 的围栏是 `` ``` `` **或** `~~~`，而「用开的那个字符关」。
    // 只登记 `` ``` `` 的后果不是「`~~~` 不被支持」，而是**两处判据不一致**：
    // `markdown_fence` 拿 `end.close.first()` 去数连写，于是 `~~~` 打不开围栏，
    // 围栏里的 `# x` 被涂成标题色，而 `shell::outline`（按 CommonMark）认为它
    // 不是标题。同一份文件，正文与大纲各说各话。
    ContextDef {
        style: Style::Default,
        end: End::either(b"```", &[b"~~~"]),
        opens: &[],
        extensions: false,
    },
];

static DEF_MARKDOWN: Definition = lang! {
    name: "markdown",
    // 唯一的跨行上下文是代码围栏，开与关都以 `` ` `` 或 `~` 打头 —— 两个字符
    // 都必须在这里，否则 `~~~` 那一行的状态推进会被预筛整行跳过。
    must_include: b"`~",
    contexts: CTX_MARKDOWN,
    extend: &{
        let mut t = [Extend::NONE; 256];
        t[b'`' as usize] = Extend::QUOTE;
        t[b'\\' as usize] = Extend::NONE;
        t
    },
    keywords: KW_NONE,
    types: KW_NONE,
    line_comment: b"",
    block_comment: None,
    quotes: &[Quote {
        open: b"`",
        close: b"`",
        style: Style::Markup,
        escape: false,
    }],
    meta: &[
        b"#", b">", b"-", b"*", b"+", b"|", b"`", b"[",
    ],
    meta_start_only: true,
    ident: false,
    numbers: false,
    call_style: None,
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: true,
    emphasis: true,
    comment_style: Style::Comment,
    meta_style: Style::Markup,
};

// ══ 阶段四批次 0.5：14 份新定义 ════════════════════════════════════════
//
// # 这一节为什么存在
//
// `Lang` 有 60 个变体，扩展名表认得全部；而定义表只有 31 份，剩下的
// （除七份「借用别人的表」之外）一律落到 `DEF_PLAIN`。于是「扩展名认得
// `.hs` / `.erl` / `.vim`」与「打开它是一个纯文本窗口」同时成立 ——
// 文档里那个「认得 60 种、着色的只有 31 种」说的就是这件事。
//
// 本节补其中 **14** 份。**`Assembly` 故意不补**，理由写在 `definition()` 的
// 派发分支里（一句话：x86/ARM 的助记符不是关键字，用「标识符 → 关键字」
// 这条判据会得到一张几百行的表加大量错色，性价比最低）。
//
// # 这 14 份的共同纪律
//
// 每一份都照 `DEF_TOML` 的写法造自己的 256 项 `extend` 表（`ident_heads` /
// `number_heads` 打底，再按语言逐格点亮）。**没有一张共享表**：共享表要在
// 扫描时多一次「先查语言再查表」的间接，而那正是热点路径（见 `Definition`
// 的字段文档）。代码量换来的是「一个语言的行为只由它自己那张表决定」。

/// Haskell。
///
/// # 已知偏差：`{- -}` 的**嵌套**没有实现
///
/// Haskell 的块注释是可嵌套的（`{- {- -} -}`）。而本项目的 `Context` 只有一个
/// 字节、深度编码最多到 2（`End::nested` + `opens` 那套，见 [`Context`] 的位布局
/// 文档），要支持嵌套就得给**每个**语言开两个上下文编号、并在扫描器里维护深度。
/// 本档**不做**：`{- … -}` 按「遇到第一个 `-}` 就结束」处理。
///
/// 这与 FEATURES「Rust 块注释三层以上」那条已知偏差是**同一类**降级，但这里更早：
/// Haskell 从第二层起就会出现「内层 `-}` 提前结束外层注释」。
/// 现实里 Haskell 的多层块注释几乎只出现在「整段注释掉一段代码」时，而那时
/// 被注释掉的代码里本来也很少再嵌块注释 —— 所以降级的影响面很小，
/// 但它是**降级**，不是支持。
///
/// `--` 是行注释。它必须以 `-` 打头，所以 `-` 同时是块注释与行注释的首字节 ——
/// `must_include` 里必须有 `-`（`{-` 的 `{` 与 `-}` 的 `-` 也算）。
static CTX_HASKELL: &[ContextDef] = &[
    ContextDef::simple(Style::Default, End::line_end()),
    // 编号 1：`{- … -}`。**不嵌套**（见上面的已知偏差）。
    ContextDef::simple(Style::Comment, End::new(b"-}")),
];

static DEF_HASKELL: Definition = lang! {
    name: "haskell",
    // `{-` 以 `{` 打头、`-}` 以 `-` 打头；`--` 也是 `-`。
    must_include: b"{-",
    contexts: CTX_HASKELL,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t = number_heads(t);
        t[b'-' as usize] = Extend::COMMENT; // `--` 与 `{-` 都靠它进状态机
        t[b'{' as usize] = Extend::COMMENT; // `{-`
        t[b'"' as usize] = Extend::QUOTE;
        t[b'\'' as usize] = Extend::QUOTE; // 字符字面量
        t
    },
    keywords: KW_HASKELL,
    types: TY_HASKELL,
    line_comment: b"--",
    block_comment: Some((b"{-", b"-}")),
    quotes: QUOTES_DQ_SQ,
    meta: &[],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    // `'` 既是字符定界符也是标识符字符（`foldl'` / `mapM_`），两者无法在结构色
    // 这一档区分。选「不当标识符字符」：`foldl'` 的最后一个 `'` 会被当成一个
    // 未闭合的字符字面量（到行尾都是字符串色）—— 这是**错色**。
    // 反过来（把 `'` 当标识符字符）的错法是 `'a'` 整个不是字符字面量。
    // 两者代价相近，但前者更少见（带撇的标识符少于字符字面量），故选前者。
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// Elixir。
///
/// `#` 行注释、`"` / `'` 都是字符串（`'charlist'`）、`:` 打头是 atom。
/// atom（`:ok`）**不着色**：`:` 在 Elixir 里还用于关键字列表（`[a: 1]`）与
/// 类型标注，点亮它会把一大堆标点染成 Meta。
static DEF_ELIXIR: Definition = lang! {
    name: "elixir",
    must_include: b"#",
    contexts: CTX_NONE,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t = number_heads(t);
        t[b'#' as usize] = Extend::COMMENT;
        t[b'"' as usize] = Extend::QUOTE;
        t[b'\'' as usize] = Extend::QUOTE;
        t[b'@' as usize] = Extend::META; // 模块属性 `@moduledoc`
        t
    },
    keywords: KW_ELIXIR,
    types: TY_ELIXIR,
    line_comment: b"#",
    block_comment: None,
    quotes: QUOTES_DQ_SQ,
    meta: &[b"@"],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    ident_extra: b"?", // `foo?` / `bar!` 是常见命名
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// Erlang。
///
/// # 三处与别的语言不同
///
/// | 语法 | 本档的处理 |
/// |---|---|
/// | `%` 行注释 | ✅ 真行注释（`line_comment: b"%"`） |
/// | `"` 字符串 | ✅ 字符串色 |
/// | `'atom'` 单引号 | ⚠️ **按字符串色**（它确实是「带引号的原子」，视觉上属于同一类） |
/// | `->`、`::`、`=:=` | ❌ 不着色：`->` 需要「运算符」扩展按**多字节**识别，而 `Extend::OPERATOR` 是逐字节的 —— 点亮 `>` 会把 `->`、`=<`、`>=` 全染出来，噪声大于信息 |
///
/// `%` 同时是**注释**首字节，所以它只挂在 `extend` 表的 COMMENT 格上，
/// 不进 `meta_prefixes`（`meta_prefixes` 非空会让 `scan_comment` 的
/// 「仅行首」那条规则把行中的 `%` 拦掉 —— 见 `scan.rs` 里
/// `c_line_comment_does_not_leak_to_the_next_line` 那段注释）。
static DEF_ERLANG: Definition = lang! {
    name: "erlang",
    must_include: b"%",
    contexts: CTX_NONE,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t = number_heads(t);
        t[b'%' as usize] = Extend::COMMENT;
        t[b'"' as usize] = Extend::QUOTE;
        t[b'\'' as usize] = Extend::QUOTE; // `'atom'`
        t
    },
    keywords: KW_ERLANG,
    types: TY_ERLANG,
    line_comment: b"%",
    block_comment: None,
    quotes: QUOTES_DQ_SQ,
    meta: &[],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function), // `foo(...)` 与 `fun foo/1` 头
    operator: None,
    ident_extra: b"@", // `Var@host` 是合法的变量名
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// Clojure。
///
/// | 语法 | 本档的处理 |
/// |---|---|
/// | `;` 行注释 | ✅ |
/// | `#_` 丢弃形式 | ⚠️ **按普通字节**：`#` 只有**紧跟 `_`** 时才有效，而结构色这一档没有「看第二个字节再决定」的扩展（`meta` 是单字节点亮）。点亮 `#` 会把 `#(...)` 匿名函数、`#{}` 集合、`#""` 正则、`#inst` 读者宏全染成 Meta —— 那些都是**正常代码**，大面积错色 |
/// | `-` 是标识符字符 | ✅ `ident_extra: b"-"`（`ident_extra` 才管「标识符中间」，`extend` 表只认首字节，两者都要处理） |
/// | `-` 打头的负数 | ⚠️ 与 `-` 标识符冲突：`-1` 会先被判成标识符扩展，于是 `-1` 不着数字色。这是 Lisp 系语言的**已知取舍**（`-` 是合法名字的一部分） |
static DEF_CLOJURE: Definition = lang! {
    name: "clojure",
    must_include: b";",
    contexts: CTX_NONE,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t = number_heads(t);
        t[b';' as usize] = Extend::COMMENT;
        t[b'"' as usize] = Extend::QUOTE;
        // `-` 打头的符号（`->`、`-main`、`->>`）：按**标识符**扩展，
        // 于是 `some-var` 里的 `-` 与行首的 `-main` 走同一条路。
        t[b'-' as usize] = Extend::ID;
        t
    },
    keywords: KW_CLOJURE,
    types: TY_CLOJURE,
    line_comment: b";",
    block_comment: None,
    quotes: QUOTES_DQ_ONLY,
    meta: &[],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    ident_extra: b"-?!*+<>=", // Lisp 系的符号字符集
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// Nim。
///
/// `#` 行注释、`#[ … ]#` 块注释（**不可嵌套**，与 Nim 真实语法一致）、缩进语言
/// （缩进不进结构色：它是排版信息，不是词法）。
///
/// `#` 既是行注释也是块注释的首字节，靠 `scan_comment` 看第二个字节区分。
static CTX_NIM: &[ContextDef] = &[
    ContextDef::simple(Style::Default, End::line_end()),
    ContextDef::simple(Style::Comment, End::new(b"]#")),
];

static DEF_NIM: Definition = lang! {
    name: "nim",
    // `#[` 以 `#` 打头、`]#` 以 `]` 打头 —— 两个都要在集合里，
    // 漏掉 `]` 会让「只含 `]#` 的一行」被预筛跳过，块注释永远关不掉。
    must_include: b"#]",
    contexts: CTX_NIM,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t = number_heads(t);
        t[b'#' as usize] = Extend::COMMENT;
        t[b'"' as usize] = Extend::QUOTE;
        t[b'\'' as usize] = Extend::QUOTE; // 字符字面量
        t
    },
    keywords: KW_NIM,
    types: TY_NIM,
    line_comment: b"#",
    block_comment: Some((b"#[", b"]#")),
    quotes: QUOTES_DQ_SQ,
    meta: &[],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// Julia。
///
/// # 已知偏差：`#= =#` 的**嵌套**没有实现
///
/// 与 [`DEF_HASKELL`] 的 `{- -}` 完全同一条：Julia 的块注释可嵌套，而本档的
/// 上下文深度编码只到 2 且**每份定义只给一个编号**，所以 `#= … =#` 按
/// 「遇到第一个 `=#` 就结束」处理。第一层嵌套起就会提前结束外层注释。
///
/// `#` 同时是行注释与块注释的首字节；`"""` 是跨行字符串（走上下文）。
static CTX_JULIA: &[ContextDef] = &[
    ContextDef::simple(Style::Default, End::line_end()),
    // 编号 1：`#= … =#`（**不嵌套**，见上面的已知偏差）。
    ContextDef::simple(Style::Comment, End::new(b"=#")),
    // 编号 2：`"""` 多行字符串。它与 Python 的三引号同形，走
    // `three_quote_context` 那条通用机制（判据是「这一处的三连定界符恰好
    // 是某个上下文的结束串」），**不需要**为 Julia 写专属分支。
    ContextDef::simple(Style::String, End::new(b"\"\"\"")),
];

static DEF_JULIA: Definition = lang! {
    name: "julia",
    // `#=` 以 `#` 打头、`=#` 以 `=` 打头、`"""` 以 `"` 打头。
    must_include: b"#=\"",
    contexts: CTX_JULIA,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t = number_heads(t);
        t[b'#' as usize] = Extend::COMMENT;
        t[b'"' as usize] = Extend::QUOTE;
        t[b'\'' as usize] = Extend::QUOTE; // 字符字面量与转置共享（按字符字面量）
        t[b'@' as usize] = Extend::META; // 宏 `@time`
        t
    },
    keywords: KW_JULIA,
    types: TY_JULIA,
    line_comment: b"#",
    block_comment: Some((b"#=", b"=#")),
    quotes: QUOTES_DQ_SQ,
    meta: &[b"@"],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    ident_extra: b"!",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// R。
///
/// `#` 行注释、`<-` 赋值。
///
/// # `-` 为什么**不能**当标识符字符
///
/// 这是本批次里最容易写反的一格。R 的标识符允许 `.` 与字母数字，**不允许** `-`
/// （`a-b` 是「a 减 b」）。而 R 里 `-` 又极少打头（没有 `->` 这种符号名），
/// 所以 `-` 在 `extend` 表里**不点亮**：负数 `-1` 因此不着数字色（`scan_default`
/// 只在数字首字节上启动数字扩展，而 `-` 不是数字首字节 —— 这与 JSON 的
/// `-` 格不同，JSON 是刻意为负号点亮的）。
/// 取舍是「宁可负数不着色，也不让 `a-b` 被吃成一个标识符」。
static DEF_R: Definition = lang! {
    name: "r",
    must_include: b"#",
    contexts: CTX_NONE,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t = number_heads(t);
        t[b'#' as usize] = Extend::COMMENT;
        t[b'"' as usize] = Extend::QUOTE;
        t[b'\'' as usize] = Extend::QUOTE;
        t
    },
    keywords: KW_R,
    types: TY_R,
    line_comment: b"#",
    block_comment: None,
    quotes: QUOTES_DQ_SQ,
    meta: &[],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    // `.` 是 R 标识符的合法字符（`data.frame` / `t.test`），但把它放进
    // `ident_extra` 的代价是 `x.` 结尾的写法与小数 `1.5` 的边界互相污染。
    // 本档**不加** `ident_extra`：`data.frame` 会被切成两个标识符，
    // 两者都不是关键字 → 不着色，但**不会错色**。这是取舍。
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// LaTeX。
///
/// # 这个语言与「代码语言」不同，四句话说完
///
/// | 问题 | 决定 | 理由 |
/// |---|---|---|
/// | 注释 | `%` 到行尾 | ✅ 真行注释 |
/// | 命令前缀 `\` | `\` 进 `extend` 表的 **META** 格，`meta_prefixes: [b"\\"]` | `\section` 这类命令一眼可辨；`scan_meta` 会把 `\` 之后的标识符一起点亮（`\begin` 整段是 Meta 色） |
/// | `$...$` 数学模式 | ❌ **不染色** | 要染色就得开跨行上下文（`$$…$$`），而美元符号在正文里太常见（价格、`\$` 转义、两份独立的 `$` 之间隔着整段文字）—— 那就是**大面积错色**。宁可数学公式与正文同色 |
/// | `&` / `\\` / `#` | ❌ 不着色 | 它们只在 tabular / 宏定义里有结构含义，点亮会让正文里的 `&` 全是噪声 |
///
/// `must_include` 是 `%`、`\`、`{`：`%` 是行注释（它不产生跨行上下文，但预筛
/// 用同一张集合，多一个字符只会让「几乎没有」的行多扫一遍）、`\` 是命令前缀，
/// 而目前**没有任何跨行上下文** —— LaTeX 的 `\begin{verbatim}…\end{verbatim}`
/// 本档不做（那需要一个「命令名参与上下文」的机器，`End` 只认固定串）。
/// `{` 留在集合里是因为它是 LaTeX 最典型的行首字节（`\begin{document}` 之后
/// 的花括号行），留着它对预筛**无害**（集合是超集，不是等集）。
static DEF_LATEX: Definition = lang! {
    name: "latex",
    must_include: b"%\\{",
    contexts: CTX_NONE,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t = number_heads(t);
        t[b'%' as usize] = Extend::COMMENT;
        // `\` 走 meta 扩展：`scan_meta` 只点亮「前缀 + 紧随的标识符」，
        // 于是 `\section{标题}` 里 `\section` 是 Meta、`标题` 是正文。
        t[b'\\' as usize] = Extend::META;
        t[b'{' as usize] = Extend::NONE;
        t[b'"' as usize] = Extend::QUOTE;
        t
    },
    keywords: KW_LATEX,
    types: TY_LATEX,
    line_comment: b"%",
    block_comment: None,
    quotes: QUOTES_DQ_ONLY,
    meta: &[b"\\"],
    meta_start_only: false,
    // `\begin{` 之后那个环境名（`document` / `itemize`）是**标识符**，
    // 由 `keywords` / `types` 两张表认；`ident: false` 会让它完全不着色。
    ident: true,
    numbers: true,
    call_style: None,
    operator: None,
    ident_extra: b"@", // `\makeatletter` 之后的 `\foo@bar`
    escape: None,
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// Fortran。
///
/// # 判断题：现在的关键字二分查找是**大小写敏感**的
///
/// 读 `scan.rs` 的 `classify_ident` → `Definition::is_keyword` →
/// `syntax::lookup`：判据是 `k.as_bytes().cmp(ident)`，两侧都是**原始字节**，
/// 一个 `to_ascii_lowercase` 都没有。所以 `IF` 与 `if` 是两个不同的词。
///
/// Fortran 是**大小写不敏感**的语言（`IF` / `If` / `if` 全等价），于是本档采取
/// **双表**：每个关键字与类型名在表里出现两次，小写与大写。
///
/// # 为什么是「大 + 小」而不是「小写 + 扫描时归一化」
///
/// | 方案 | 代价 | 结论 |
/// |---|---|---|
/// | 改 `lookup` 做大小写归一化 | 每个标识符多一次转换；而**这条路径对所有语言生效** —— C/Rust/Python 的标识符会变成大小写不敏感（`Let` 会成为关键字） | ❌ 那是**改通用行为**，会引入跨语言的错色 |
/// | 给 `Definition` 加一个 `case_insensitive: bool` | 每个标识符多一次分支；且 `language` 的知识漏进扫描器 | ❌ 侵入扫描器 |
/// | **双表**（本实现） | 表长度翻倍（82 → 164 项，二分多 1 次比较）；`If` / `iF` 这种**混合大小写**仍然不着色 | ✅ 零侵入、零风险 |
///
/// 混合大小写不着色是**已知缺口**（`If` 不是关键字色），它比方言更小：
/// 真实 Fortran 代码里几乎只用全小写或全大写，源文件的固定格式列还要求大写。
/// 单测 `fortran_keywords_are_case_insensitive_at_both_ends` 钉住两个方向。
///
/// `!` 是行注释（Fortran 90 起；固定格式的 `C` 在行首也算注释，本档**不做** ——
/// 那要求「行首」判据，而 `meta_at_line_start_only` 不适用于行注释）。
static DEF_FORTRAN: Definition = lang! {
    name: "fortran",
    must_include: b"!",
    contexts: CTX_NONE,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t = number_heads(t);
        t[b'!' as usize] = Extend::COMMENT;
        t[b'"' as usize] = Extend::QUOTE;
        t[b'\'' as usize] = Extend::QUOTE; // Fortran 的单引号字符串比双引号更常见
        t
    },
    keywords: KW_FORTRAN,
    types: TY_FORTRAN,
    line_comment: b"!",
    block_comment: None,
    quotes: QUOTES_DQ_SQ,
    meta: &[],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    ident_extra: b"",
    escape: None, // Fortran 的字符串转义是「写两遍」（`''`），不是反斜杠
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// MATLAB。
///
/// # `'` 的歧义：转置与字符串是同一个字符
///
/// `A'` 是转置（数学上最常用的写法），`'text'` 是字符串。两者在**词法上**
/// 只能靠前一个 token 区分（前一个是值 → 转置；否则 → 字符串），而结构色这一档
/// 没有「上一个 token 是什么」这个信息。
///
/// 本档**按字符串处理**，并接受这个代价：
///
/// | 输入 | 本档的颜色 | 真实语义 |
/// |---|---|---|
/// | `'hello'` | ✅ 字符串色 | 字符串 |
/// | `A'` | ⚠️ 从 `'` 到**行尾**都是字符串色 | 转置（`'` 之后的内容被误染） |
/// | `x' * y` | ⚠️ `'` 之后全是字符串色 | 转置 |
///
/// **为什么选「当字符串」而不是「不认 `'`」**：字符串在 MATLAB 里出现频率与
/// 转置同量级，而「不认 `'`」意味着所有字符串都不着色（那等于没做 MATLAB）。
/// 另一种可选方案是「只有 `'` 出现在**行内第一个非空白位置**或紧跟 `(`/`,`/`=`
/// 时才当字符串」—— 那要读前一个字节，`Extend` 表没有这个能力。
/// 这个取舍与 VimScript 的 `"` 是**相反**的（那边 `"` 是注释），两者都写在
/// 各自的定义注释里，因为它们同样反直觉。
static DEF_MATLAB: Definition = lang! {
    name: "matlab",
    must_include: b"%",
    contexts: CTX_NONE,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t = number_heads(t);
        t[b'%' as usize] = Extend::COMMENT;
        t[b'"' as usize] = Extend::QUOTE;
        t[b'\'' as usize] = Extend::QUOTE; // ⚠️ 转置也走这里，见 DEF_MATLAB 的文档
        t
    },
    keywords: KW_MATLAB,
    types: TY_MATLAB,
    line_comment: b"%",
    block_comment: None,
    quotes: QUOTES_DQ_SQ,
    meta: &[],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    ident_extra: b"",
    escape: None, // MATLAB 的字符串转义同样是「写两遍」（`''`）
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// Ada。
///
/// `--` 行注释；**大小写不敏感**（与 [`DEF_FORTRAN`] 同一条处置：表里同时放
/// 小写与大写，混合大小写不着色。判据同样来自 `syntax::lookup` 的逐字节比较）。
///
/// Ada 的字符串是 `"`、字符字面量是 `'x'`。**`'` 还有第三种用法**：
/// 属性引用（`Integer'Image` / `X'Length`）—— 与 Haskell 的 `foldl'` 同一个坑，
/// 这里选「`'` 走字符字面量」，于是 `Integer'Image` 里的 `'` 会被判成未闭合的
/// 字符字面量（到行尾都是字符串色）。取舍理由同 `DEF_HASKELL`：属性引用与
/// 字符字面量的组合在真实代码里更少见。
static DEF_ADA: Definition = lang! {
    name: "ada",
    must_include: b"-",
    contexts: CTX_NONE,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t = number_heads(t);
        t[b'-' as usize] = Extend::COMMENT; // `--`
        t[b'"' as usize] = Extend::QUOTE;
        t[b'\'' as usize] = Extend::QUOTE;
        t
    },
    keywords: KW_ADA,
    types: TY_ADA,
    line_comment: b"--",
    block_comment: None,
    quotes: QUOTES_DQ_SQ,
    meta: &[],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    ident_extra: b"",
    escape: None,
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// VimScript。
///
/// # `"` 是**行注释**，不是字符串 —— 整个批次里最反直觉的一格
///
/// 在 Vim 脚本里：
///
/// ```text
/// let x = 'hello'      " ← 这一整段（含 `"`）是注释
/// ```
///
/// 字符串**只能用单引号**（`'…'`）；双引号从它出现的位置到行尾全是注释。
/// 若照 C 系的直觉把 `"` 当字符串定界符，会发现两种**互相矛盾**的错：
///
/// 1. `let x = 1 " note` 的注释不着色（而是「一个未闭合的字符串」—— 颜色恰好
///    也是 `String`，但**语义**是错的，且 `:highlight` 之类紧随其后的代码会
///    被一起吃掉）；
/// 2. `echo "text"`（这是 Vim9 才有的写法；传统 Vim 里 `echo "text"` 的
///    `"text"` **本来就是注释**！）—— 所以「按字符串处理」在传统 Vim 里是错色。
///
/// 本档：`"` → `extend` 表的 **COMMENT** 格 + `line_comment: b"\""`，
/// `'` → `QUOTE`。`must_include` 里放 `"`（行注释首字节）。
///
/// 已知缺口：Vim9 的 `def` / `echo "str"` 字符串写法不着字符串色
/// （它会被当成注释）。Vim9 是新方言，传统 VimScript 占绝对多数。
static DEF_VIMSCRIPT: Definition = lang! {
    name: "vim",
    must_include: b"\"",
    contexts: CTX_NONE,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t = number_heads(t);
        // `"` 是**注释**（见上面的长注释）—— 这一格是整份定义的关键。
        t[b'"' as usize] = Extend::COMMENT;
        t[b'\'' as usize] = Extend::QUOTE; // 字符串只用单引号
        t
    },
    keywords: KW_VIMSCRIPT,
    types: TY_VIMSCRIPT,
    line_comment: b"\"",
    block_comment: None,
    quotes: &[Quote {
        open: b"'",
        close: b"'",
        style: Style::String,
        // Vim 的单引号字符串里 `''` 才是转义（写成两个单引号），`\` 不是转义符。
        escape: false,
    }],
    meta: &[],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function),
    operator: None,
    ident_extra: b":#", // `g:var` / `s:var` / `v:true`
    escape: None,
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// Protobuf。
///
/// `//` 行注释 + `/* */` 块注释（与 C 系同形），关键字是
/// `message` / `enum` / `service` / `rpc` / `oneof` / `repeated` / `optional` /
/// `required` / `map` / `returns` / `stream` 等。
///
/// 标量类型（`int32` / `string` / `bytes` …）走 `types` 表 —— 它们在这门语言里
/// 是**内建类型名**，不是关键字。
static DEF_PROTOBUF: Definition = lang! {
    name: "protobuf",
    must_include: b"/",
    contexts: CTX_C_BLOCK_COMMENT,
    extend: &{
        c_like_extend!(meta: [], quote: [b'"', b'\''])
    },
    keywords: KW_PROTOBUF,
    types: TY_PROTOBUF,
    line_comment: b"//",
    block_comment: Some((b"/*", b"*/")),
    quotes: QUOTES_DQ_SQ,
    meta: &[],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: Some(Style::Function), // `rpc Foo(Req) returns (Res)`
    operator: None,
    ident_extra: b".",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// GraphQL。
///
/// `#` 行注释、`"""` 块字符串（走上下文，与 Python 三引号同一条机制）。
/// 关键字是 `query` / `mutation` / `subscription` / `fragment` / `type` /
/// `interface` / `union` / `enum` / `input` / `scalar` / `directive` /
/// `schema` / `extend` / `implements` / `on`。
///
/// 字段名与本档的 `call_style` 无关：GraphQL 的字段后面没有 `(`，所以
/// `call_style: None`（唯一带 `(` 的是 `extend type X { … }` 里的指令参数，
/// 而那不值得为它开函数名着色）。
static CTX_GRAPHQL: &[ContextDef] = &[
    ContextDef::simple(Style::Default, End::line_end()),
    ContextDef::simple(Style::String, End::new(b"\"\"\"")),
];

static DEF_GRAPHQL: Definition = lang! {
    name: "graphql",
    must_include: b"#\"",
    contexts: CTX_GRAPHQL,
    extend: &{
        let mut t = ident_heads([Extend::NONE; 256]);
        t = number_heads(t);
        t[b'#' as usize] = Extend::COMMENT;
        t[b'"' as usize] = Extend::QUOTE;
        t
    },
    keywords: KW_GRAPHQL,
    types: TY_GRAPHQL,
    line_comment: b"#",
    block_comment: None,
    quotes: QUOTES_DQ_ONLY,
    meta: &[],
    meta_start_only: false,
    ident: true,
    numbers: true,
    call_style: None,
    operator: None,
    ident_extra: b"",
    escape: Some(b'\\'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

// ══ 阶段四批次 0.6：Log / Csv 两份定义 ═════════════════════════════════
//
// # 为什么是这两个
//
// SPEC §1.4 把「看大日志 / 数据文件 —— 1–50 GB 日志、CSV、JSON 转储」列为
// **高权重**使用场景，而这两个 `Lang` 变体从 P8 起就一直在 `DEF_PLAIN` 里：
// `Lang::Log` 认 `log` 扩展名、`Lang::Csv` 认 `csv` / `tsv`，打开它们时状态栏
// 显示的却仍是「纯文本」。这两个不是「冷门语言补全」，是**点名的需求**。
//
// # 共同纪律：宁少勿错
//
// 日志**没有规范**，CSV 的规范（RFC 4180）只规定了引号与分隔符。两者都
// 属于「格式松、推断多」的那一类，而本项目的纪律是「宁可少做也不要给看似
// 合理的错误颜色」（见 `syntax` 模块文档的短板一节）。所以下面两份定义都
// **刻意小**：每格颜色都要能说清「它凭什么一定是这个」。

/// **日志**（`*.log`）。
///
/// # 染什么（只有两样）
///
/// | 目标 | 机制 | 依据 |
/// |---|---|---|
/// | 行首时间戳 `2026-11-25 10:30:01` / `[2026-11-25T10:30:01Z]` | `meta_prefixes: [b"["]` + `meta_at_line_start_only: true` | 时间戳是日志里唯一**位置固定**的东西：它在行首，它在一片正文里唯一可辨 |
/// | 级别词 `ERROR` / `WARN` / `WARNING` / `INFO` / `DEBUG` / `TRACE` / `FATAL` / `PANIC` | `keywords`（`ident` + `Extend::ID` → 二分查找）+ `Style::Keyword` | 他们就是「一行里独立出现的词」，正是关键字表的语义 |
///
/// # 为什么时间戳走 `meta` 而**不是** `numbers`
///
/// 三个理由，逐条都能对着代码核：
///
/// 1. **数字扩展吃不出一个时间戳。** `scan_default` 的数字分支吃
///    `[0-9A-Za-z_.]` 与 `e`/`E` 后的正负号 —— 它会在 `2026-11-25` 的 `-`
///    处**断开**。于是点亮第一个数字只会得到「`2026` 亮、`-11` 是正文、
///    `25` 又亮」这种**半截**颜色，比不着色更像 bug。
/// 2. **`2026-11-25` 这一格同时被标识符扩展覆盖着。** `ident_heads` 把 `0-9`
///    留在 `Extend::NONE`（见那个 `const fn`），但 `is_ident_byte` 判的是
///    「字母数字」，与 `extend` 表**无关** —— 所以只要数字那一格是 `on`，
///    它就以 `2` 起头被当成一个标识符词 `2026`（4 字节），随后是 `Default`。
///    一样的半截。
/// 3. **语义上时间戳是「元信息」不是「数量」。** `Style::Meta` 的文档定义
///    就是「预处理 / 属性 / 元数据」，主题里它是蓝色系（Dark+ `#C586C0`），
///    与 Keyword（蓝）/ String（橙）/ Number（浅绿）都不同 —— 一屏日志里
///    时间戳是**每一行的第 0–19 字节**，用 `Number` 的浅绿会与正文里的数字
///    （`port=8080`）同色，那正好是「分不出哪段是时间戳」。
///
/// 取 `meta_prefixes: [b"["]` + `meta_at_line_start_only: true` 是一个**有意的
/// 近似**：`scan_meta` 会点亮 `[` 与紧跟的标识符字节（`is_ident_byte`：字母
/// 数字 / `_` / `>= 0x80`），在 `[2026-11-25T10:30:01Z]` 上就停在第一个 `-`
/// —— 即**`[` + 日期段**（`[2026`）变色到 `-` 为止，这已经是「一眼看出
/// 时间戳在哪」需要的那一段。括号形式之外的裸时间戳
/// （`2026-11-25 10:30:01 INFO …`）**不染** —— 首字节派发看不到「这 10 个
/// 字节长得像日期」。
///
/// # 已知偏差：`meta_at_line_start_only` 在 `extend` 派发路径上**不生效**
///
/// 写这份定义时实测发现的事实（**P8 起就如此**，不是本批次引入的）：
/// `meta_at_line_start_only` 只被 `scan_comment` 读（用来判「行内的 `#` 不是
/// 注释」），`scan_default` 的 `e.meta` 那一支**完全没看它**。既有定义已经
/// 在承受这个后果：
///
/// ```text
/// toml "[table]"     -> [(0, 6, meta)]              ← 行首，对的
/// toml "a = [1, 2]"  -> [(4, 6, meta), (8, 9, number)]  ← 行中的 `[` 也染了
/// ini  "x = [1]"     -> [(4, 6, meta)]              ← 同上
/// ```
///
/// 所以本定义里那一行 `meta_start_only: true` **不是**「行中的 `[` 不会被染」
/// 的保证，只是把「我想表达的意图」写进定义表（与 TOML / INI 同一现状）。
/// 副作用是日志正文里的 `[pid=42]` 也会拿到 Meta 色 —— 那是一处**已知错色**，
/// 写在这里而不是悄悄修掉，因为修它要动扫描器（给 `e.meta` 加一条
/// `start > 0` 的判据），而 `run.ps1 -Verify` 的高亮预算与全部既有定义的行为
/// 都要重新对拍 —— 那是另一个批次的事，不该夹带在「补两份定义」里。
/// 单测 `log_and_csv_actually_get_coloured` 把这个现状**钉成断言**，于是
/// 将来有人去修扫描器时会立刻看到它、并同时更新这条断言与这段注释。
///
/// # 明确不做（每一条都是取舍，不是遗漏）
///
/// - **`key=value` 的键值分色**：要不要染 `key` 取决于「左边是不是行首或空白、
///   右边有没有 `=`」，而 `Extend` 表是**按首字节派发**的（`scan_default`
///   在 `bytes[i]` 上查一次就决定这一支，它拿不到「前一个字符」）。要做到就得
///   改扫描器加一条「看前一个字节」的扩展 —— 那是热路径上的新分支，而日志里
///   的 `key=value` 字面量与正文穿插，误染（`a=b` 是叙述的一部分、
///   `path=C:\x` 里的 `=`）比不染更糟。所以**不做**。
/// - **JSON 内嵌高亮**：那需要「发现一段 `{…}` 是 JSON 就换一套定义再扫」的
///   二级扫描器，本阶段的定义表没有这个机制。
/// - **多行堆栈的缩进识别**：异常堆栈靠缩进（`    at …`）表达嵌套，而那需要
///   「这一行与上一行的缩进差」——**跨行**状态，本定义刻意不登记任何上下文
///   （见 `must_include` 那一段），也就没有地方存放缩进。
///
/// 一句话：日志是**没有规范**的格式，超出「行首时间戳 + 级别词」的推断都会
/// 产生错色。
///
/// # `must_include` 为什么是空集（先读 `syntax.rs` 的字段文档再照抄）
///
/// 这个字段的语义是「**开/关任何跨行上下文**时必须出现的字符」。本定义
/// **没有**跨行上下文（`contexts: CTX_NONE`，第 0 项是「无上下文」占位），
/// 于是「必须包含的字符」是**空集** —— 这是字面意义上的正确答案，也是
/// `DEF_PLAIN` 自己的取值。
///
/// 那单测会不会因此变红？不会，而且是**结构性**的不会：
/// - `every_definition_is_well_formed` 的第 ③④ 条是对 `contexts.iter().skip(1)`
///   与 `block_comment` 逐个**遍历**的 —— 两者都空，循环体一次都不进；
/// - 另外两处 `is_empty()` 都只是判空，不要求非空；
/// - `has_any_trigger` 遇空集时第 1 条恒为假，于是判据退化成「只看 `extend`
///   表」—— 对本定义**正好是想要的**：任何含字母（级别词）或含 `[`（时间戳）
///   的行都会被扫，纯数字/纯符号的行被跳过（反正它们也不会有颜色）。
///
/// 这条「空集是安全的」结论是**先读断言再取的值**，不是「跑一遍看绿了就照抄」。
static KW_LOG: &[&str] = &[
    "DEBUG", "ERROR", "FATAL", "INFO", "PANIC", "TRACE", "WARN", "WARNING",
];

static DEF_LOG: Definition = lang! {
    name: "log",
    // 空集：本定义没有跨行上下文（理由见上面那段长注释）。
    must_include: b"",
    contexts: CTX_NONE,
    extend: &{
        // 只有字母能开启「关键字二分查找」这条扩展：级别词走 ID 格。
        // 数字格**不点亮** —— 见上面「为什么时间戳走 meta」的第 2 条：
        // 数字格一旦点亮，`2026-11-25` 就会被切成半截标识符。
        let mut t = ident_heads([Extend::NONE; 256]);
        t[b'[' as usize] = Extend::META; // 行首时间戳的 `[`
        t
    },
    keywords: KW_LOG,
    types: KW_NONE,
    // 日志**没有**行注释：`#` 在日志里可能就是正文（`### section`）。
    line_comment: b"",
    block_comment: None,
    quotes: &[],
    // 时间戳的 `[` 是这里唯一点亮 meta 的地方，且**只在行首**：
    // 正文里的 `[OK]` / `[pid=42]` 与时间戳无从区分，但它们在行中 ——
    // `meta_at_line_start_only` 恰好把它们挡在外面。
    meta: &[b"["],
    meta_start_only: true,
    // 必须开：级别词就是「标识符 → 关键字表」这条判据。
    ident: true,
    numbers: false,
    call_style: None,
    operator: None,
    ident_extra: b"",
    escape: None,
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// **CSV / TSV**（`*.csv` / `*.tsv`）。
///
/// # 染什么（只有一样）
///
/// | 目标 | 机制 | 依据 |
/// |---|---|---|
/// | `"…"`（含 `""` 转义） | `quotes: [Quote{ open: b"\"", close: b"\"", escape: true }]` + `Extend::QUOTE` | 这是 CSV 里**真正有歧义**的部分：只有引号内的 `,` 是内容、引号内的换行是内容。分色它等于把「字段边界」视觉化 |
///
/// `escape: true` 这一项是**RFC 4180 的实际内容**，也是这份定义唯一需要
/// 小心的地方：CSV 用**两个**引号表示一个引号（`"a""b"` 是一个字段 `a"b`）。
/// `scan_quote` 的转义规则是「遇到 `esc` 跳过一个字节」，`esc = b'"'` 于是
/// 把 `""` 整体跳过 —— 结果与 RFC 一致（`""` 不会被当成「字符串结束 + 新字符串
/// 开始」）。这与 `Lang::Csv` 之间是**同一个 `escape` 字段的两种用法**，
/// 不改扫描器。
///
/// # 为什么数字**不染**（`numbers: false`）
///
/// 试过的两条路都不划算：
///
/// 1. **点亮数字格**：`scan_default` 的数字分支吃 `[0-9A-Za-z_.]` —— 而 CSV
///    的未加引号字段恰好就是这个形状（`2026-11-25`、`1.5.3`、`3,4` 里被逗号
///    切开的段）。结果是**整个未加引号的字段**被染成一个巨大数字色块。
///    那是「把数据染成数字」，不是「把数字染成数字」。
/// 2. **正文里 `2026` 与 `price=42` 同色**：CSV 的每一格都是数据，`Style::Number`
///    在 CSV 里**不表示任何结构**，它只是把一部分格子换个底色。
///
/// 用户从 CSV 里要的是「哪一格是引号包起来的（于是里面的逗号不是分隔符）」，
/// 这正是引号分色给出的信息。数字则不然 —— 它着色与否都不影响可读性。
/// 所以 `numbers: false`，并在注释里写明这是**判断**而不是遗漏。
///
/// # 明确不做
///
/// - **分隔符（`,` / `;` / `\t`）不着色**：`Extend` 表按首字节派发，
///   `Extend::NONE` 的字节走「原样跳过」。要给分隔符分色就得逐字节判
///   `bytes[i] == b','` —— 那是**热路径上最贵的一条**（CSV 的分隔符密度
///   比任何语言的运算符都高，一屏 26 行可能有上千个），而收益是「标点变个
///   颜色」。不值得。
/// - **`""` 转义不做成单独的样式**：`Style::String` 已经覆盖整段字符串，
///   本阶段不承诺「转义高亮」（`Style` 的文档原话：「整段是同一个颜色，
///   不做转义高亮」）。
/// - **表头加粗 / 列对齐 / 数字右对齐**：这些是**渲染**的事，不是高亮的
///   事。高亮只回答「第 i 个字节是什么颜色」，它不知道「这一列多宽」。
///
/// # `must_include` 同上：空集
///
/// 与 `DEF_LOG` 同一条推理（没有跨行上下文 → 空集是正确答案；单测逐条
/// `skip(1)` 遍历，空表不会进循环体；`has_any_trigger` 退化成只看 `extend`
/// 表，而 `extend` 只有 `"` 一格 —— 于是一条不含 `"` 的 CSV 行会被预筛跳过，
/// 而它本来也不会有颜色：这正是我们这个定义的**全部着色范围**）。
static QUOTES_CSV: &[Quote] = &[Quote {
    open: b"\"",
    close: b"\"",
    style: Style::String,
    // RFC 4180 的 `""`：见上面那段文档（`scan_quote` 遇转义跳过一个字节）。
    escape: true,
}];

static DEF_CSV: Definition = lang! {
    name: "csv",
    must_include: b"",
    contexts: CTX_NONE,
    extend: &{
        let mut t = [Extend::NONE; 256];
        t[b'"' as usize] = Extend::QUOTE;
        t
    },
    keywords: KW_NONE,
    types: KW_NONE,
    // CSV 没有注释：`#` 在数据里就是一个普通字符。
    line_comment: b"",
    block_comment: None,
    quotes: QUOTES_CSV,
    meta: &[],
    meta_start_only: false,
    // 不开标识符扫描：CSV 的「词」是字段，而字段的边界是逗号 ——
    // 那需要逐字节判分隔符，正是上面「明确不做」里的那一条。
    ident: false,
    numbers: false,
    call_style: None,
    operator: None,
    ident_extra: b"",
    escape: Some(b'"'),
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// **纯文本**（没有定义的语言一律落到这里：`is_noop()` 为 `true`）。
static DEF_PLAIN: Definition = lang! {
    name: "plain",
    must_include: b"",
    contexts: CTX_NONE,
    extend: &[Extend::NONE; 256],
    keywords: KW_NONE,
    types: KW_NONE,
    line_comment: b"",
    block_comment: None,
    quotes: &[],
    meta: &[],
    meta_start_only: false,
    ident: false,
    numbers: false,
    call_style: None,
    operator: None,
    ident_extra: b"",
    escape: None,
    markup_prefixes: false,
    emphasis: false,
    comment_style: Style::Comment,
    meta_style: Style::Meta,
};

/// 全部定义（只用于单测遍历与自检，**不在扫描路径上**）。
#[cfg(test)]
pub(crate) static ALL_DEFINITIONS: &[&Definition] = &[
    &DEF_RUST,
    &DEF_C,
    &DEF_CPP,
    &DEF_GO,
    &DEF_ZIG,
    &DEF_CSHARP,
    &DEF_JAVA,
    &DEF_KOTLIN,
    &DEF_PYTHON,
    &DEF_RUBY,
    &DEF_JS,
    &DEF_TS,
    &DEF_JSX,
    &DEF_PHP,
    &DEF_PERL,
    &DEF_LUA,
    &DEF_SHELL,
    &DEF_PWSH,
    &DEF_BATCH,
    &DEF_SQL,
    &DEF_MAKE,
    &DEF_CMAKE,
    &DEF_JSON,
    &DEF_YAML,
    &DEF_TOML,
    &DEF_INI,
    &DEF_HTML,
    &DEF_XML,
    &DEF_CSS,
    &DEF_DIFF,
    &DEF_MARKDOWN,
    // ── 阶段四批次 0.5：14 份新定义 ────────────────────────────────────
    &DEF_HASKELL,
    &DEF_ELIXIR,
    &DEF_ERLANG,
    &DEF_CLOJURE,
    &DEF_NIM,
    &DEF_JULIA,
    &DEF_R,
    &DEF_LATEX,
    &DEF_FORTRAN,
    &DEF_MATLAB,
    &DEF_ADA,
    &DEF_VIMSCRIPT,
    &DEF_PROTOBUF,
    &DEF_GRAPHQL,
    // ── 阶段四批次 0.6：2 份新定义 ──────────────────────────────────────
    &DEF_LOG,
    &DEF_CSV,
    // **`DEF_PLAIN` 不在这里**：它是哨兵（`is_noop()` 为真），不是一份定义。
    // `tests::the_distinct_language_count_matches_the_table` 靠这个数组的长度
    // 与 `DISTINCT_LANGUAGES` 对拍，把哨兵放进来会立刻差一。
];

/// `Lang → &'static Definition` 的**唯一**派发点。
///
/// # 为什么用 `match` 而不是查表
///
/// `Lang` 是 60 个变体的 `Copy` 枚举，`match` 会被编译成一张跳转表 —— 与
/// 查一张「`[&Definition; 60]`」一样的成本，但**编译器会检查穷尽性**：
/// 将来有人加了 `Lang::Nim` 却忘了给它定义，这里会给出编译错误（或者落到
/// `_` 分支走纯文本，注释里写明了这是有意的降级）。
///
/// 返回 `&'static` 而不是构造一个值：这是 SPEC §9.1 第 1 层「静态数据、
/// 微秒级启动」的落点 —— 打开文件时调用一次，成本是一次 match。
pub fn definition(lang: projectdocs_text::Lang) -> &'static Definition {
    use projectdocs_text::Lang as L;
    match lang {
        L::Rust => &DEF_RUST,
        L::C => &DEF_C,
        L::Cpp => &DEF_CPP,
        L::Go => &DEF_GO,
        L::Zig => &DEF_ZIG,
        L::CSharp => &DEF_CSHARP,
        L::Java => &DEF_JAVA,
        L::Kotlin => &DEF_KOTLIN,
        // Scala 的 `//` `/* */` `"` 与 Java 同形；关键字表不同但结构色够用。
        // 这是**借用**而不是「支持 Scala」—— 单测 `borrowed_definitions_are_marked`
        // 把借用关系列成一张表，报告里也写明（短板清单）。
        L::Scala => &DEF_JAVA,
        L::Python => &DEF_PYTHON,
        L::Ruby => &DEF_RUBY,
        L::JavaScript => &DEF_JS,
        L::TypeScript => &DEF_TS,
        L::Jsx => &DEF_JSX,
        L::Php => &DEF_PHP,
        L::Perl => &DEF_PERL,
        L::Lua => &DEF_LUA,
        L::Shell => &DEF_SHELL,
        L::PowerShell => &DEF_PWSH,
        L::Batch => &DEF_BATCH,
        // Groovy / Gradle：`//` `/* */` `"` `'` 与 Java 同形（build.gradle 就是 Groovy）。
        L::Groovy | L::Gradle => &DEF_JAVA,
        // Dart / Swift：注释与字符串定界符与 TS 同形，关键字不同（如实记在短板里）。
        L::Dart | L::Swift => &DEF_TS,
        // Objective-C：注释、字符串、`#` 预处理与 C 同形。
        L::ObjC => &DEF_C,
        // Dockerfile：`#` 注释与行尾 `\` 续行与 Shell 同形。
        L::Dockerfile => &DEF_SHELL,
        L::Json | L::Jsonc => &DEF_JSON,
        L::Yaml => &DEF_YAML,
        L::Toml => &DEF_TOML,
        L::Ini => &DEF_INI,
        L::Html => &DEF_HTML,
        L::Xml => &DEF_XML,
        // SCSS 的 `//` 行注释本阶段按 CSS 处理（少一行注释色，见短板清单）。
        L::Css | L::Scss => &DEF_CSS,
        L::Diff => &DEF_DIFF,
        L::Makefile => &DEF_MAKE,
        L::CMake => &DEF_CMAKE,
        L::Sql => &DEF_SQL,
        L::Markdown => &DEF_MARKDOWN,
        L::PlainText => &DEF_PLAIN,
        // ── 批次 0.6：这两个是**点名的需求**（SPEC §1.4 的「看大日志 / 数据文件」），
        //    原来和 `PlainText` 挤在同一支里落到 `DEF_PLAIN`。──
        L::Log => &DEF_LOG,
        L::Csv => &DEF_CSV,
        // ── 批次 0.5 补齐的 14 个（原来全部落到 `DEF_PLAIN`）─────────────
        L::Haskell => &DEF_HASKELL,
        L::Elixir => &DEF_ELIXIR,
        L::Erlang => &DEF_ERLANG,
        L::Clojure => &DEF_CLOJURE,
        L::Nim => &DEF_NIM,
        L::Julia => &DEF_JULIA,
        L::R => &DEF_R,
        L::Latex => &DEF_LATEX,
        L::Fortran => &DEF_FORTRAN,
        L::Matlab => &DEF_MATLAB,
        L::Ada => &DEF_ADA,
        L::VimScript => &DEF_VIMSCRIPT,
        L::Protobuf => &DEF_PROTOBUF,
        L::GraphQl => &DEF_GRAPHQL,
        // ── **`Assembly` 仍然回落纯文本，这是有意的决定** ──────────────
        //
        // 理由（与 FEATURES 里那条「2 个变体回落纯文本」的说明同源）：
        //
        // 1. **助记符不是关键字**。本项目的着色判据是「标识符 → 关键字表二分
        //    查找」（`syntax::lookup`）。x86 / ARM 的助记符（`mov` / `xor` /
        //    `ldr` / `b.eq`）数量在**几百条**量级，还随指令集扩展（SSE / AVX /
        //    AVX-512 / NEON / SVE）持续增长 —— 那张表本身就要几百行，
        //    而它是**枚举不完**的。
        // 2. **寄存器名与助记符会撞关键字判据**。`al` / `ax` / `eax` / `rax`
        //    这类寄存器名在两个字母上就与普通标识符无从区分（`mov ax, bx`
        //    里的 `ax` 只是一个两字母词），把它们塞进关键字表等于「两个字母
        //    的常用词全部染色」。
        // 3. **错色的代价高于不着色**。汇编里一个错误的颜色会让人以为
        //    「这一行是数据定义」或「这是一个标签」；而不着色只是「没有帮助」。
        //    本项目的纪律是「宁可少做也不要给看似合理的错误颜色」
        //    （见 `syntax` 模块文档的短板一节）。
        // 4. 唯一有把握的两件事是 `;` / `#` 注释与 `.text` 这类指示符 ——
        //    但只做这两项的「汇编高亮」价值低到不值得它在文档里占一行
        //    「已支持」。
        //
        // 所以 **`Assembly` 留在纯文本**，而不是做一份「看起来支持、实际
        // 只染注释」的定义。这一点写进 `CHANGELOG` 与 FEATURES 的短板清单。
        L::Assembly => &DEF_PLAIN,
    }
}

/// 有**独立定义**的语言数（不含借用与纯文本降级）。
///
/// 它写死在代码里而不是 `ALL_DEFINITIONS.len()`：那个 static 只在测试里存在，
/// 而这个数要进 `--json` 的输出（`benches/highlight` 的 `languages` 字段）。
///
/// # 31 → 45（阶段四批次 0.5）→ 47（批次 0.6）
///
/// 31 份是 P8 的交付量；批次 0.5 补了 14 份（Haskell / Elixir / Erlang /
/// Clojure / Nim / Julia / R / LaTeX / Fortran / MATLAB / Ada / VimScript /
/// Protobuf / GraphQL），于是 31 + 14 = **45**。批次 0.6 又补了 2 份
/// （**Log / Csv** —— SPEC §1.4 点名的「看大日志 / 数据文件」），45 + 2 = **47**。
/// `Assembly` **不补**（理由写在 [`definition`] 末尾那一支的长注释里）。
///
/// 这个数被三处读：`--json`、`tests::the_distinct_language_count_matches_the_table`
/// （与 `ALL_DEFINITIONS.len()` 对拍）、`crates/conformance` 的
/// `the_definition_count_matches_what_the_docs_claim`（与 `langs.rs` 里
/// `static DEF_*` 的个数、FEATURES / RESULTS / CHANGELOG 里的「47 份」对拍）。
pub const DISTINCT_LANGUAGES: usize = 47;
