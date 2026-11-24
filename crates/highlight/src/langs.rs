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
//!
//! 共 **26 种**，其中「≥ 20 种常见语言」由前四组 + Markdown + 三种构建/差异
//! 语言满足。清单之外的 `Lang` 变体走 [`Definition::is_noop`] 的纯文本定义
//! （**不着色**，而不是「着错色」）—— 见 [`syntax`](super::syntax) 的模块文档
//! 「短板」一节。
//!
//! # 为什么用宏而不是 26 份手写字面量
//!
//! 每份定义都要一张 256 项的 `extend` 表。手写 26 × 256 项是不可能的（而且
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
/// 26 份定义就只需要写「哪些字是关键字」。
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

// ── 26 份定义 ─────────────────────────────────────────────────────────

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
        L::PlainText | L::Log | L::Csv => &DEF_PLAIN,
        // ── 有 `Lang` 但没有定义的语言：**明确降级为纯文本**，不着错色 ────
        //
        // 这一支是 `_` 而不是逐个列出：`Lang` 加了新变体而这里没跟上时，
        // 行为是「那个语言不着色」—— 一个可接受的降级，而不是编译错误。
        // 单测 `every_definition_is_reachable_or_plain` 反过来检查
        // 「每个**有定义**的语言都真的被派发到了」，避免定义了却接不上。
        L::Haskell
        | L::Elixir
        | L::Erlang
        | L::Clojure
        | L::Nim
        | L::Julia
        | L::R
        | L::Latex
        | L::Fortran
        | L::Matlab
        | L::Ada
        | L::VimScript
        | L::Protobuf
        | L::GraphQl
        | L::Assembly => &DEF_PLAIN,
    }
}

/// 有**独立定义**的语言数（不含借用与纯文本降级）。
///
/// 它写死在代码里而不是 `ALL_DEFINITIONS.len()`：那个 static 只在测试里存在，
/// 而这个数要进 `--json` 的输出（`benches/highlight` 的 `languages` 字段）。
pub const DISTINCT_LANGUAGES: usize = 31;
