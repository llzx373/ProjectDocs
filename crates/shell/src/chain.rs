//! **批次 2.3（PLAN §4 / FR-6.2）**：快速打开的**链式查询** —— `文件:行` / `@符号` / `#文本`。
//!
//! 本模块与 [`crate::quickopen`] 是同一个形状：**纯逻辑**，零 Win32 类型、零 `HWND`、
//! 零 `Document`。它只做三件事：
//!
//! | 本模块提供 | 谁用 | 它不做什么 |
//! |---|---|---|
//! | [`parse`]：查询串 → [`Query`] | `app::refresh_quick` / `app::open_selected_quick_file` | 不做 IO、不建清单 |
//! | [`scan_text`]：文件内容里的一处命中 | `app` 的 `#文本` 后台任务 | 不自己起线程、不自己读文件 |
//! | [`symbol_kind`] / [`line_of_offset`] | 同上 | 不理解语义，只认「行首的声明形态」 |
//!
//! ```text
//!   用户敲进快速打开输入框的一行字
//!         │
//!         ├── "src/main.rs:120" ──→ Query::FileLine{path,line}   （复用 target::split + ToLine）
//!         ├── "@update_status"  ──→ Query::Symbol{name}          （扫候选文件的行首声明）
//!         └── "#TODO"           ──→ Query::Text{needle}          （复用 core::search 的 Pattern）
//! ```
//!
//! # 为什么前缀只有三种，且只在**第 0 个字符**认
//!
//! `@` 与 `#` 是**前缀**：查询串的第一个字符决定整条查询属于哪一类。其余位置的
//! `@` / `#` 是普通字符（`foo@bar` 应当按文件名匹配，而不是被当成符号查询）。
//! `文件:行` 没有前缀 —— 它的判据是「`:` 右边是不是纯数字」，而那条判据**已经存在**：
//! [`crate::target::split`]。本模块**调用它**而不是复制一份（见 [`parse`] 的文档）。
//!
//! # 三种写法的覆盖面（如实写下，不夸大）
//!
//! ## ① `文件:行` —— **完全做好**
//!
//! 解析（[`crate::target::split`] 的语义，与命令行 `editor a.txt:12` **同一个函数**）、
//! 跳转（`app::apply_scroll(ScrollRequest::ToLine)`，与 `Ctrl+G` 同一条路径）、
//! 越界（`ScrollRequest::ToLine` 在 `scroll::jump_to_line` 里本来就夹到末行）、
//! 文件不存在（浮层里就是一个空候选，`Enter` 什么都不做）、
//! `:` 在文件名里（`weird:name` 整体当路径；`C:\tmp\a.txt` 的盘符冒号同理）。
//! 每一项都有单测（本文件 §4 的 `file_line_*` 一组 + `app::tests` 的
//! `quick_confirms_to_the_same_jump_path_as_ctrl_g`）。
//!
//! ## ② `#文本` —— **仓库级，但只覆盖「清单里的文件名像源码/文本」的那些**
//!
//! 这一项**复用现有的三层搜索引擎**（`projectdocs_core::search`）：命中的匹配规则用的是
//! 同一个 [`projectdocs_core::Pattern`]（所以「大小写折叠」「正则元字符拒绝」这两条语义与
//! `Ctrl+F` **逐字相同**，不存在第二套搜索实现）。差别只在**读取那一侧**：
//!
//! - `Ctrl+F` 扫的是**当前文档**，数据源是 `SearchSource`（片段树快照 + `SegmentReader`）；
//! - 本项扫的是**还没打开的文件**，它们没有 `Document`、没有片段树 —— 也就**不可能**
//!   用 `SearchSource`。所以读取走 [`TextSource`]（逐块 `read` + 按行切分），
//!   而**匹配**仍然只调 [`projectdocs_core::Pattern`]。
//!
//! 也就是说：**匹配语义 100% 复用，扫描对象不同**。这是本项目的取舍，写在提交正文里。
//!
//! 覆盖面**没做到**的部分（批次 3.3 的项目级搜索做）：
//!
//! 1. **`.gitignore` 由遍历器（批次 3.1）负责，本模块不再自己判。** 清单是
//!    `traverse::walk` 建的，它遵守 `.gitignore`（逐级合并、否定规则、`**`），
//!    并仍然叠加硬编码目录黑名单（[`SKIP_DIRS`]）与二进制扩展名。所以本模块
//!    看到的是**已经排除过**的清单 —— `target/debug/` 里的 `.rs` 不会进来。
//!    本模块仍然保留 [`is_skipped`] 与 `traverse::binary_ext` 两道判据作为
//!    防御（一个自己拼 `FileRef` 的调用方不该能绕过它们），但**它们不再是
//!    唯一的一道**。
//! 2. **只扫前 [`MAX_FILES_SCANNED`] 个候选文件、每个文件前 [`MAX_BYTES_PER_FILE`] 字节**。
//!    撞到任一上限时结果**如实标为截断**（[`TextScan::truncated`]），界面会说
//!    「已扫 N 个文件，结果可能不全」——而不是假装扫完了。
//! 3. **不做跨文件的并行切分**（一个后台线程顺序扫）。批次 3 要的是「20 万文件首结果 < 1 s」，
//!    那是另一个验收；本项的验收线是「`#` 能给出命中并跳到那儿」。
//! 4. 二进制文件**跳过**（含 NUL 字节即判二进制，另外遍历器与候选阶段还按扩展名
//!    先剪一次）。这一点**是有意的**：在一个 .exe/.dll 里命中一段字节，跳过去
//!    显示出来对用户没有意义，而它会挤掉真候选。
//!
//! ## ③ `@符号` —— **轻量模式索引，不是符号索引**
//!
//! 本项目**没有**符号索引（没有语法分析、没有 LSP、没有 tag 文件）。本项做的是
//! **按语言的行首模式匹配**（[`symbol_kind`]）：
//!
//! | 语言（按扩展名） | 认得的形态 |
//! |---|---|
//! | Rust | `fn` / `struct` / `enum` / `trait` / `impl` / `mod` / `const` / `static` / `type` / `macro_rules!` |
//! | Python | `def` / `class`（含缩进着的**方法**） |
//! | JS / TS | `function` / `class` / `interface` / `type` / `enum` / `const` / `let` / `var` |
//! | Go | `func` / `type` |
//! | C / C++ / 头文件 | `class` / `struct` / `enum` / `namespace` / `#define` |
//!
//! 它的已知偏差（**刻意如实列出，不修**）：
//!
//! 1. **不区分作用域**。两个 `impl` 里的同名方法只有一条，`Foo::bar` 与 `Baz::bar`
//!    会一起命中。修它需要一个真正的语法分析器。
//! 2. **会被注释与字符串骗到**。`// fn not_real() {}` 会产生一条候选 ——
//!    去注释需要词法分析，而本项的目标是「一个能用的最小子集」。
//! 3. **只认行首**（允许前导空白）。一个写成 `let f = || {}` 的闭包不是符号，这是对的；
//!    但一个 `unsafe fn` 能认（它与 `fn` 之间只有一个空格），而 `pub(crate) async fn`
//!    也能认（同上）—— 因为这些形态的关键字**仍然紧跟在修饰词之后**。
//! 4. **不认识宏生成的符号、不认识 `impl Trait for Type` 里的类型是哪个**。
//!
//! 所以本项的一句话定位是：**「跳到某个名字附近」的快捷方式**，而不是「符号跳转」。
//! 这比「假装做了一个 symbol index」诚实，也比「只支持当前文档」有用得多
//! （后者实现上只需要 `Document` 的行，而本项至少要能跨文件）。
//!
//! # 启动路径零新增读取
//!
//! 本模块**没有任何 IO**：`parse` 是纯字符串切分；`scan_text` / `scan_symbols` 的读取
//! 全部走调用方给的 [`TextSource`]（生产实现是 [`RealTextSource`]，它**按需**读一个
//! 文件、且在 `read` 的同一行给 [`FILE_READS`] 加一）。
//!
//! 于是「启动没读任何文件内容」这条断言的对象是本模块的计数器，而不是「代码里看起来
//! 没有 `fs::read`」：

//! - `chain::tests::parsing_a_query_reads_nothing`：解析（含三种写法的**全部**边界）
//!   的增量必须是 **0**；
//! - `chain::tests::scanning_needs_an_explicit_source`：入参是 trait，所以「扫」这件事
//!   在类型上就必须由调用方交出数据源 —— 不存在「悄悄自己读」的写法；
//! - `main::tests::the_startup_path_never_reads_file_contents_for_chained_queries`：
//!   启动路径（`open::open_owned` + 首屏 + 索引）跑一遍，增量必须是 **0**。
//!
//! [`FILE_READS`] 是**第三个**独立的计数器（前两个是 `filetree::FS_READS`「树读了几个
//! 目录」与 `quickopen::FS_READS`「清单扫了几个目录」）。分开的理由与它们相同：
//! 三个动作的验收条件不同，合成一个会让「按过 `Ctrl+B` 之后再断言链式查询零读取」
//! 变成一句假话。

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use projectdocs_core::Pattern;

use crate::quickopen::{compile, score};

// ══════════════════════════════════════════════════════════════════════
// 1. 解析：查询串 → 三种写法之一
// ══════════════════════════════════════════════════════════════════════

/// 本模块至今从磁盘读了几个文件（**只统计链式查询的 `@` / `#`**）。
///
/// 单调递增的 `AtomicU64`，测试断言**前后两次的差**（与 `filetree::FS_READS` /
/// `quickopen::FS_READS` 同一条纪律）。生产实现 [`RealTextSource`] 在 `read` 的同一行
/// 加一 —— 于是「启动没读过文件内容」是一条能红的断言，而不是一句承诺。
pub(crate) static FILE_READS: AtomicU64 = AtomicU64::new(0);

/// 本模块至今读了几个文件。
///
/// # 为什么它在生产分支里而不是 `#[cfg(test)]`
///
/// 因为 `--quickopen-probe` 的诊断要把它印出来 —— 那是「启动一个文件内容都没读」
/// 在**运行期**也能看到的证据（与 `quickopen::fs_reads` 同一个理由）。
pub(crate) fn file_reads() -> u64 {
    FILE_READS.load(Ordering::Relaxed)
}

/// 让**所有**碰 [`FILE_READS`] 的测试串行 —— 它是进程级计数器。
///
/// # 为什么需要它（与 `filetree::real_fs_lock` / `outline::outline_reads_lock` 同一个坑）
///
/// 断言的是差**恰好等于**某个数（`main::tests` 那条启动断言要求是 0）。`cargo test`
/// 默认多线程，同一时刻另一个测试真的读一个文件，它就会变成「多 1」。
///
/// 本模块自己的测试全用替身来源（[`FakeFs`]），**不**加这个计数器，
/// 所以它们不需要它；需要它的是「真的从磁盘读」的那几条（`main` 的启动断言、
/// `app` 的清单解析）。规则写在这里一处：**谁碰这个计数器，谁拿这把锁**。
#[cfg(test)]
pub(crate) fn file_reads_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// `文件:行` 里那个行号的语义 —— **1 基**，与命令行 `editor a.txt:12` 完全一致。
///
/// 用 `u64` 而不是 `usize`：SPEC §5.3 要求行号是 `u64`，而 [`crate::target::split`]
/// 给的也是 `u64`。两边类型一致，于是「命令行能表达的行号」与「快速打开能表达的行号」
/// 是**同一个集合** —— 这条一致性是可测的（`file_line_and_the_command_line_agree`）。
pub type LineNo = u64;

/// 快速打开输入框里那一行字的**解析结果**。
///
/// # 为什么它是一个枚举，而不是「查询串 + 三个布尔」
///
/// 因为三种写法的后续动作**完全不同**（打开文件并滚动 / 起一个后台扫描 / 只是过滤文件名），
/// 而 `app` 里那个 `match` 必须穷尽。三个布尔会允许「既是 `@` 又是 `#`」这种
/// 没有意义的组合存在，而枚举上它写不出来。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Query {
    /// 文件名片段（**批次 2.2 的原行为**，一个字符都没变）。
    File {
        /// 参与模糊匹配的查询串（**去掉**了 `@` / `#` 前缀之后的原文）。
        text: String,
    },
    /// `文件:行` —— 打开那个文件并跳到第 `line` 行（1 基）。
    FileLine {
        /// 路径（相对于扫描根的相对路径，也就是 `Catalog::path` 的形态；
        /// 池子里分隔符统一是 `/`）。
        path: String,
        /// 1 基行号。
        line: LineNo,
    },
    /// `@符号` —— 在候选文件里找名字匹配的定义。
    Symbol {
        /// 符号名（`@` 之后的部分）。
        name: String,
    },
    /// `#文本` —— 在候选文件的内容里搜这段文本。
    Text {
        /// 原文（`#` 之后的部分）。
        needle: String,
    },
}

impl Query {
    /// 这条查询要**读文件内容**吗（`@` / `#` 要，`文件` / `文件:行` 不要）。
    ///
    /// # 为什么这个判据是一个方法而不是调用处各自 `matches!`
    ///
    /// 「要不要起后台扫描」是 `app::refresh_quick` 里最贵的一个判断（它决定是否
    /// 起一个线程、是否要读磁盘）。写成方法之后，它的**含义**（哪种查询需要内容）
    /// 与本模块的类型定义放在一起，改一种写法时不会漏掉某个调用点。
    pub fn needs_content(&self) -> bool {
        matches!(self, Self::Symbol { .. } | Self::Text { .. })
    }

    /// 查询串（不含前缀）—— 显示与打分共用。
    pub fn text(&self) -> &str {
        match self {
            Self::File { text } => text,
            Self::FileLine { path, .. } => path,
            Self::Symbol { name } => name,
            Self::Text { needle } => needle,
        }
    }

    /// 这条查询的种类名（状态栏 / 诊断用，中文）。
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::File { .. } => "文件名",
            Self::FileLine { .. } => "文件:行",
            Self::Symbol { .. } => "符号",
            Self::Text { .. } => "文本",
        }
    }
}

/// `@`：符号查询的前缀。
pub const SYMBOL_PREFIX: char = '@';
/// `#`：文本查询的前缀。
pub const TEXT_PREFIX: char = '#';

/// **把一个查询串解析成三种写法之一**（纯函数，零 IO）。
///
/// # 规则（这就是本批次对「链式查询语法」的完整定义）
///
/// | 输入 | 结果 | 依据 |
/// |---|---|---|
/// | `main.rs:120` | [`Query::FileLine`]`{ path:"main.rs", line:120 }` | 「`:` 右边是纯数字」——与命令行**同一个函数** [`crate::target::split`] |
/// | `main.rs:120:5` | [`Query::FileLine`]`{ path:"main.rs", line:120 }` | 同上；**列号被忽略**（见下） |
/// | `C:\tmp\a.txt` | [`Query::File`]（**不是** `文件:行`） | 盘符冒号右边是 `\tmp\a.txt`，不是数字 |
/// | `weird:name` | [`Query::File`] | 同上 |
/// | `a.txt:` | [`Query::File`] | 空串不是数字 |
/// | `@update` | [`Query::Symbol`]`{ name:"update" }` | 第 0 个字符是 `@` |
/// | `@` | [`Query::File`]`{ text:"@" }` | **只有前缀、没有名字**：退回文件名匹配（否则用户会看到「0 个符号」而不知道要先敲名字） |
/// | `#TODO` | [`Query::Text`]`{ needle:"TODO" }` | 第 0 个字符是 `#` |
/// | `#` | [`Query::File`]`{ text:"#" }` | 同上 |
/// | `##a` | [`Query::Text`]`{ needle:"#a" }` | 只剥**一层**前缀：`#` 后面是用户的原文，里面可以有 `#` |
/// | `foo@bar` / `a#b` | [`Query::File`] | 前缀只在**第 0 个字符** |
/// | `@@a` | [`Query::Symbol`]`{ name:"@a" }` | 同上，只剥一层 |
/// | `:12` | [`Query::FileLine`]`{ path:"", line:12 }` | 空路径 → 匹配任何以 `:12` 结尾的…**不会命中**（见 [`resolve_file`]） |
/// | `""` | [`Query::File`]`{ text:"" }` | 空查询 = 「给我看最浅的那些文件」（2.2 的原行为） |
///
/// # 转义：`@` / `#` 开头的**真文件名**怎么办
///
/// 两种写法：
///
/// 1. **在 `@` / `#` 之前加一层同样的前缀转义**（`@@foo` → 找名为 `@foo` 的符号；
///    文件名里的 `@` 用 `@` 开头是找不回来的 —— 因为那已经是符号查询）；
/// 2. **现在做不到，也说清楚**：如果一个仓库里真有叫 `@notes.md` 的文件，用户在快速
///    打开里**没法**用 `@` 开头的查询找到它。这是本批次的一个**已知缺口**，
///    不是疏忽：前缀语法与「文件名以 `@` 开头」在同一个输入框里天然冲突，
///    要消解它需要一条显式的转义键（比如 `@@` 查文件名、`@` 查符号），
///    而那条规则在没有符号索引之前没有足够的使用频率来支撑。
///
/// 实际影响很小：Windows 上**没有**（`@` 与 `#` 都不是保留字符，但以它们开头的
/// 文件名在日常项目里几乎不存在），而用户仍然可以 `Ctrl+B` 在树里点开它。
///
/// # 为什么列号被忽略，而不是一起跳过去
///
/// [`crate::target::split`] 会给出 `col`，而 `ScrollRequest::ToLine` **只**能定位到行。
/// 编造一个「跳到列」的路径会引入第四条跳转实现（`ToLine` 之外的第二条），
/// 而本批次的第一条纪律就是「复用命令行那条路径」。命令行的 `editor a.txt:12:5`
/// 现在也是**只跳到行**（`main` 只读 `start_line`）—— 所以两者一致。
pub fn parse(raw: &str) -> Query {
    // ① 前缀。只认第 0 个字符 —— 见本函数的表格。
    if let Some(rest) = raw.strip_prefix(SYMBOL_PREFIX) {
        if !rest.is_empty() {
            return Query::Symbol {
                name: rest.to_string(),
            };
        }
        // 只有一个 `@`：那是用户在敲前缀的过程中。退回文件名匹配，
        // 否则每敲下 `@` 的第一瞬间就会看到「0 个符号」。
        return Query::File {
            text: raw.to_string(),
        };
    }
    if let Some(rest) = raw.strip_prefix(TEXT_PREFIX) {
        if !rest.is_empty() {
            return Query::Text {
                needle: rest.to_string(),
            };
        }
        return Query::File {
            text: raw.to_string(),
        };
    }
    // ② `文件:行`。**直接调 `target::split`**，把「命令行认不认得这个写法」与
    //    「快速打开认不认得」这两件事合并成一个判据。
    //
    //    复制一份解析的风险不是「多写 20 行」，而是两份会在某个边界上分叉
    //    （比如某天命令行支持 `file@12` 这种写法，而快速打开不知道）——
    //    那时用户看到的是「命令行能定位、快速打开定位不到」，一类最难解释的不一致。
    let target = crate::target::split(raw);
    if let Some(line) = target.line {
        // `target::split` 给的 `path` 是原样切片；池子里存的是相对根的 **`/` 分隔**
        // 路径，所以在 [`resolve_file`] 里统一大小写与分隔符。这里只做一件事：
        // 把它转成 `String`（`Query` 要能穿过消息通道，不能借一个 `&str`）。
        return Query::FileLine {
            path: target.path.to_string(),
            line: line.max(1),
        };
    }
    // ③ 其余一律是文件名片段（2.2 的行为，一字未改）。
    Query::File {
        text: raw.to_string(),
    }
}

// ══════════════════════════════════════════════════════════════════════
// 2. `文件:行`：在清单里找到那个文件
// ══════════════════════════════════════════════════════════════════════

/// `文件:行` 在清单里的**解析结果**。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileLineHit {
    /// 找到了：清单里的下标 + 1 基行号。
    Found {
        /// `Catalog` 里的条目下标。
        index: usize,
        /// 1 基行号（原样带过去，由 `app` 决定怎么跳）。
        line: LineNo,
    },
    /// 清单里没有这个文件。
    Missing,
    /// **有多个文件**的名字都叫这个（`main.rs` 在三个目录里都有）—— 拒绝猜。
    Ambiguous,
}

/// 在清单里找一个 `文件:行` 的目标。
///
/// # 匹配规则（三条，按顺序）
///
/// 1. **整条相对路径相等**（大小写与分隔符都归一）——`src/main.rs` 命中唯一的那一个；
/// 2. 否则**只比较文件名**（路径的最后一段）—— 用户敲 `main.rs:12` 时通常不想打全路径；
/// 3. 都没有 → [`FileLineHit::Missing`]。
///
/// # 为什么歧义是 `Ambiguous` 而不是「取第一个」
///
/// 取第一个的后果是：`main.rs` 在 `src/` 与 `tests/` 里各有一个时，用户输入
/// `main.rs:120` 会**打开他没想到的那个文件**并跳到 120 行 —— 那里恰好也有内容，
/// 于是他会在错的文件里编辑，而且界面上一切看起来都正常。那是最坏的一类错误
/// （静默地做了另一件事）。
///
/// 拒绝猜、把歧义如实显示（「有 3 个 main.rs，请打全路径」）的代价是用户多敲几个
/// 字符 —— 而那条信息本身已经告诉他该敲什么。
///
/// # 为什么空路径一定 `Missing`
///
/// `:12` 这种输入里 `target::split` 给的 `path` 是 `""`。若这里按「文件名匹配」
/// 处理，空串会匹配到**每一个**条目的最后一段（一个空后缀），于是答案取决于清单
/// 顺序 —— 那是不可复现的随机跳转。所以空路径直接判 `Missing`。
pub fn resolve_file(catalog: &crate::quickopen::Catalog, path: &str, line: LineNo) -> FileLineHit {
    if path.is_empty() {
        return FileLineHit::Missing;
    }
    // 归一：统一分隔符（`\` → `/`）后做**字节级**大小写折叠比较。
    //
    // 为什么按字节：本条路径只在**一次 `Enter`** 上跑一遍，性能不重要；真正要的是
    // 「与池子里的口径一致」——池子是 `/` 分隔的 UTF-8，而 Windows 上文件名大小写
    // 不敏感。用 `eq_ignore_ascii_case` 逐字节比，对非 ASCII（中文文件名）也是
    // 正确的（它们的字节完全相同才算相等，而 Windows 上中文文件名的大小写本来
    // 就没有第二种形态）。
    let want_full = path.replace('\\', "/");
    // 第 1 遍：整条路径相等。
    let mut exact = None;
    for i in 0..catalog.len() {
        let Some(p) = catalog.path(i) else { continue };
        if p.eq_ignore_ascii_case(&want_full) {
            // 目录不算「文件」：`src:12` 不该打开一个目录。
            if catalog.entry(i).is_some_and(|e| e.is_dir()) {
                continue;
            }
            if exact.is_some() {
                // 同一个相对路径在清单里出现两次：那是清单的问题（一个仓库里两条
                // 相同的相对路径意味着同一个文件被收了两遍）。判歧义而不是猜。
                return FileLineHit::Ambiguous;
            }
            exact = Some(i);
        }
    }
    if let Some(index) = exact {
        return FileLineHit::Found { index, line };
    }
    // 第 2 遍：只比文件名。
    let want_name = last_segment(&want_full);
    if want_name.is_empty() {
        return FileLineHit::Missing;
    }
    let mut found = None;
    for i in 0..catalog.len() {
        let Some(p) = catalog.path(i) else { continue };
        if catalog.entry(i).is_some_and(|e| e.is_dir()) {
            continue;
        }
        if last_segment(p).eq_ignore_ascii_case(want_name) {
            if found.is_some() {
                return FileLineHit::Ambiguous;
            }
            found = Some(i);
        }
    }
    match found {
        Some(index) => FileLineHit::Found { index, line },
        None => FileLineHit::Missing,
    }
}

/// 一条相对路径的最后一段（文件名）。
fn last_segment(path: &str) -> &str {
    match path.rfind('/') {
        Some(i) => &path[i + 1..],
        None => path,
    }
}

// ══════════════════════════════════════════════════════════════════════
// 3. 文件内容：唯一的 IO 出口（可替换，因而可测「零读取」与「截断」）
// ══════════════════════════════════════════════════════════════════════

/// 「读一个文件前 N 字节」这件事本身 —— 可替换的 IO 出口。
///
/// # 为什么它是一层间接而不是直接 `std::fs::read`
///
/// 三条验收都要求**能红**，而三条都落在这一个动作上：
///
/// 1. 「启动零文件读取」要能数出来（数系统调用既慢又不可移植；只靠人读代码，
///    一条 `let _ = fs::read(..)` 就绕过去了）；
/// 2. 「结果截断」要能构造出**精确的**边界（一个 8 MiB 的文件恰好只读了前
///    [`MAX_BYTES_PER_FILE`] 字节）—— 真实磁盘上没法稳定地造出这个边界；
/// 3. `@` / `#` 的匹配行为要在**没有磁盘**的情况下也能测（否则每条测试都要
///    先造一堆临时文件，而临时文件的内容会被别的测试看见）。
///
/// 与 [`crate::quickopen::Scanner`] 同一个形状，刻意如此：两个模块的测试写法
/// 因此完全一样（一个可控的替身 + 一个「真的读、真的记账」的生产实现）。
pub trait TextSource {
    /// 读 `path` 的**前 `max` 字节**。返回读到的字节（可能比 `max` 短）；
    /// `Err` 表示这个文件读不了（权限 / 二进制 / 刚被删）—— 那是一个**可以跳过**
    /// 的状态，不是 panic 的理由。
    ///
    /// 不看 `max` 的实现是错的（它会让「截断」这条验收无法成立），但本 trait
    /// 不强制：生产实现照做，测试实现也可以照做，而「截断」的判据在
    /// [`crate::chain::scan_text`] 里（它检查 `bytes.len() >= max`）。
    fn read(&self, path: &Path, max: usize) -> std::io::Result<Vec<u8>>;
}

/// **接通「唯一的一条跨文件扫描管线」**（批次 3.3）。
///
/// # 为什么这一层是「相对路径 → 绝对路径 → `read`」，而不是又一个读法
///
/// 扫描管线（`projectdocs_core::scan_files`）收的是**相对路径**（那是遍历器与清单的
/// 口径），而 [`TextSource`] 收的是 `&Path`（那是 `File::open` 的口径）。两者之间
/// 只有 [`Root::join_file`] 这一种拼法 —— 于是这一层的全部内容就是把那个拼法交给
/// 管线，字节仍然由 `read` 拿（**IO 出口仍然只有一处**，`FILE_READS` 仍然在同一条
/// 路径上）。
///
/// # 为什么它 `pub`
///
/// 两条调用线（`results::run` 与 `chain::scan_text_cancellable`）现在都把**同一个**
/// `&impl TextSource` 作为管线的 `FileReader` 交进去。测试因此可以只用一张内容表
/// 把整条生产管线喂饱（`results::tests::FakeText` / `chain::tests::FakeFs`），不必
/// 在每一层各写一个替身 —— 那正是 3.2 有「两份扫描实现」时最容易发生错位的地方。
pub struct Rooted<'a, S: ?Sized> {
    root: Root<'a>,
    source: &'a S,
}

impl<'a, S: TextSource + ?Sized> Rooted<'a, S> {
    /// 把某个根下的读法接成管线的 `FileReader`。
    pub fn new(root: Root<'a>, source: &'a S) -> Self {
        Self { root, source }
    }
}

impl<S: TextSource + ?Sized> projectdocs_core::FileReader for Rooted<'_, S> {
    fn read_file(&self, rel: &str, max: usize) -> std::io::Result<Vec<u8>> {
        let abs = self.root.join_file(&FileRef {
            index: 0,
            rel: rel.to_string(),
        });
        self.source.read(&abs, max)
    }
}

/// 生产实现：真的 `File::open` + `read`。无状态、`Copy`。
#[derive(Debug, Clone, Copy, Default)]
pub struct RealTextSource;

impl TextSource for RealTextSource {
    fn read(&self, path: &Path, max: usize) -> std::io::Result<Vec<u8>> {
        use std::io::Read;
        // **计数与 IO 在同一行**：这一行是「启动零文件读取」那条断言的唯一开关。
        // 若有人在别处读文件内容（或从本函数之外调用 `fs::read`），
        // `main::tests::the_startup_path_never_reads_file_contents_for_chained_queries` 会红。
        FILE_READS.fetch_add(1, Ordering::Relaxed);
        let f = std::fs::File::open(path)?;
        // 先按文件大小预分配，但**不超过 `max`**：一个大文件的 `metadata` 说 1 GiB
        // 时，`Vec::with_capacity(1 GiB)` 会直接失败；而我们要的只是前 N 字节。
        let hint = f.metadata().map(|m| m.len() as usize).unwrap_or(0).min(max);
        let mut buf = Vec::with_capacity(hint);
        // `take(max)` 而不是 `read_to_end`：后者会把整个 1 GiB 文件读进内存，
        // 而 `#文本` 只需要前 N 字节就能给出候选（截断另有标记）。
        f.take(max as u64).read_to_end(&mut buf)?;
        Ok(buf)
    }
}

/// `#文本` 每个文件最多读多少字节。
///
/// # 为什么是 1 MiB
///
/// 三条约束的交点：
///
/// 1. **真实源码文件几乎都在这之下**。本项目自己的 20 个源文件里最大的
///    （`app.rs`）是 425 KB；1 MiB 覆盖了它有余。而一个 1 MiB 的文本文件里没有
///    命中的话，用户要找的那段话大概率不在里面 —— 或者说，靠「文件名 + 前 1 MiB」
///    找不到的东西，批次 3 的项目级搜索会找（那时有 `.gitignore` 与并行切分）。
/// 2. **`#` 是**每敲一个字符**就会重扫的**（用户在打 `#TODO` 的过程中会经历
///    `#`、`#T`、`#TO`…）。1 MiB × 2000 个文件 = 2 GB 的读 —— 那是不可接受的；
///    所以真正的限制是 [`MAX_FILES_SCANNED`]（见那个常量），本常量只是防止
///    **单个**巨型文件把一次按键拖成一次全文件扫描。
/// 3. 它必须能被**截断标记**表达出来：读满 `max` 就说明「这个文件后面还有内容
///    没看」—— 那是一个可测的事实（`text_scan_marks_a_file_that_hit_the_byte_cap`）。
pub const MAX_BYTES_PER_FILE: usize = 1 << 20;

/// **P4**：设置项 `search.project_max_bytes`（MiB）的当前值，换算成字节。
static MAX_BYTES_PER_FILE_SETTING: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(MAX_BYTES_PER_FILE);

/// 当前单文件扫描上限（字节；1–64 MiB）。
pub fn max_bytes_per_file() -> usize {
    MAX_BYTES_PER_FILE_SETTING
        .load(std::sync::atomic::Ordering::Relaxed)
        .clamp(1 << 20, 64 << 20)
}

/// 装当前单文件扫描上限（按 MiB 给，夹 1–64）。
pub fn set_max_bytes_per_file_mb(mb: usize) {
    MAX_BYTES_PER_FILE_SETTING.store(
        mb.clamp(1, 64) * (1 << 20),
        std::sync::atomic::Ordering::Relaxed,
    );
}

/// `#文本` / `@符号` 每次最多扫多少个候选文件。
///
/// # 为什么是 2000 而不是「全部」
///
/// 20 万文件的仓库里，一次按键扫 20 万个文件 = 20 万次 `open` + 读取，实测在
/// 本项目 `.pdc-tmp/repo200k` 上是**几十秒**量级 —— 那是不可接受的按键延迟。
///
/// 2000 的依据：
///
/// - 候选先按**文件名匹配度**排过（[`rank_candidates`]），所以这 2000 个是
///   「最像用户在找的」那 2000 个，而不是清单顺序的前 2000；
/// - 2000 × 1 MiB 的上界 = 2 GiB，而实际源码文件的中位数是几 KB ——
///   实测 2000 个文件 ≈ 30–60 ms（页缓存热）；
/// - 撞到这个上限时 [`TextScan::truncated`] 是 `true`，界面**如实**说
///   「只扫了前 2000 个文件」——而不是假装扫完了。
///
/// 批次 3 会用「并行 + 增量」把「全仓库」做成可行的事；本批次不做那个。
pub const MAX_FILES_SCANNED: usize = 2000;

/// **P4**：设置项 `search.project_max_files` 的当前值（100–50000）。
static MAX_FILES_SCANNED_SETTING: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(MAX_FILES_SCANNED);

/// 当前候选文件数上限（100–50000）。
pub fn max_files_scanned() -> usize {
    MAX_FILES_SCANNED_SETTING
        .load(std::sync::atomic::Ordering::Relaxed)
        .clamp(100, 50_000)
}

/// 装当前候选文件数上限。
pub fn set_max_files_scanned(n: usize) {
    MAX_FILES_SCANNED_SETTING.store(n.clamp(100, 50_000), std::sync::atomic::Ordering::Relaxed);
}

/// 一次内容扫描最多返回多少处命中。
///
/// # 为什么是 200
///
/// 浮层一屏 12 行、翻几页 200 行就足够用户判断「我该去哪个文件看」。而
/// 「共 N 处」这件事在**全仓库**范围上是没有意义的（它不是当前文档），
/// 所以本项不数总数 —— 攒够 200 处就停，并在 [`TextScan::truncated`] 里如实标注。
///
/// 这与 [`projectdocs_core::SearchJob::MAX_HITS`]（100 万）是两个不同的取舍：
/// 那个数的是**同一个文档**里的全部命中（「共 N 处」是状态栏的一部分），
/// 而这里数的是**跨文件**的候选列表（用户从里面挑一个）。
pub const MAX_HITS: usize = 200;

/// 目录名黑名单：扫 `@` / `#` 时整棵跳过的目录。
///
/// # 批次 3.1 之后它**不再是唯一的一道**
///
/// 3.1 的交货是「遍历器遵守 `.gitignore`」，而这张表**没有**被删掉 —— 它们现在
/// 是**并集**（`traverse::Options::skip_blacklist`）。理由写在
/// [`crate::traverse`] 的模块文档里，一句话：一个**没有** `.gitignore` 的目录
/// 不许因为「现在支持 `.gitignore` 了」而突然什么都不排除。
///
/// 本表仍然是 [`is_skipped`] 的唯一数据源，而那个函数被两处用：遍历器（建清单时）
/// 与 `text_candidates` / `rank_candidates`（候选阶段，防御性）。
///
/// # 为什么它是黑名单而不是「只认 `.gitignore`」
///
/// 一张写死的黑名单的可预期性更好：它**只会多扫**，不会少扫（漏结果比噪音更糟），
/// 而它覆盖的是那些「百分之百是生成的、百分之百不该出现在搜索结果里」的目录。
///
/// 代价（如实写下）：一个叫 `build/` 的**源码**目录会被跳过。这在 C/C++ 项目里
/// 是真实存在的形态，但概率远低于「`build/` 是编译产物」。用户若真的需要搜它，
/// 可以在一份不跳过黑名单的口径下重建清单（3.1 的 `traverse::Options` 已经
/// 把这个开关留出来了，本批次还没有 UI 调用点）。
pub const SKIP_DIRS: [&str; 10] = [
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "target",
    "__pycache__",
    "dist",
    "build",
    "out",
    ".pdc-tmp",
];

/// 这条相对路径里有没有黑名单目录。
///
/// 判据是**逐段**比较（不是 `contains`）：一个叫 `my_target_notes.rs` 的文件
/// 不该因为名字里有 `target` 被跳过 —— 而 `contains("target")` 会那样。
pub fn is_skipped(path: &str) -> bool {
    path.split('/')
        .any(|seg| SKIP_DIRS.iter().any(|d| seg.eq_ignore_ascii_case(d)))
}

/// 这段字节看起来是不是二进制（含 NUL）。
///
/// # 为什么判据是「含 NUL」而不是「不是合法 UTF-8」
///
/// 因为「不是合法 UTF-8」会把 GBK 编码的中文源码判成二进制 —— 而那恰好是本项目
/// 用户最可能出现的一类文件（Windows 上的老项目）。含 NUL 则是「没有任何一种
/// 文本编码会产出 NUL」这件事的直接判据，误判率极低。
///
/// 代价：一个 UTF-16 编码的文本文件**会**被跳过（它的 ASCII 部分每个字节后面
/// 都跟一个 NUL）。本项目不做 UTF-16 识别（`Document` 那一层也不做），所以
/// 这里与主程序的覆盖面一致。
pub fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8192).any(|b| *b == 0)
}

// ══════════════════════════════════════════════════════════════════════
// 4. `#文本`：复用 Pattern 的匹配，逐行扫描
// ══════════════════════════════════════════════════════════════════════

/// 一处文本命中。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextHit {
    /// 清单里的条目下标（`Catalog::display` 用它补绝对路径）。
    pub index: usize,
    /// 1 基行号。
    pub line: LineNo,
    /// 那一行的原文（已去掉行尾、已截断到 [`PREVIEW_CHARS`]）。
    pub preview: String,
}

/// 浮层里一行预览最多显示多少个字符（不是字节）。
///
/// 60 的依据：一屏 12 行、每行要放「路径 + 行号 + 原文预览」。在本机的默认窗口
/// （800 px 宽、12 px 等宽字体）下一行能放约 90 个半角字符，而路径与行号要占
/// 30–40 个 —— 剩下的正好是 50–60 个。超过就截断并加 `…`：一行的**前缀**通常
/// 已经足够让用户认出「是不是这一处」。
pub const PREVIEW_CHARS: usize = 60;

/// 一次内容扫描的结果。
///
/// # 为什么把「扫了几个文件 / 有没有截断」一起返回
///
/// 因为「结果不全」这件事必须能**显示给用户**。一个只返回 `Vec` 的接口会让
/// 「攒够 200 处就停」变成一个静默的谎 —— 用户看到 200 条会以为那就是全部。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TextScan {
    /// 命中（按发现顺序，已按 [`MAX_HITS`] 截断）。
    pub hits: Vec<TextHit>,
    /// 真的打开并扫了几个文件（**不含**被黑名单/二进制跳过的）。
    pub files_scanned: usize,
    /// 结果**不完整**：撞到了 [`MAX_HITS`] / [`MAX_FILES_SCANNED`] /
    /// [`MAX_BYTES_PER_FILE`] 三者之一。
    pub truncated: bool,
    /// 扫了多少字节（诊断用：它比「几个文件」更能说明这一次按键付了什么代价）。
    pub bytes_scanned: u64,
}

/// 一次扫描要看的**一个文件**：它相对扫描根的路径 + 它在真实清单里的下标。
///
/// # 为什么扫描函数收这个，而不是 `&Catalog`
///
/// 因为 `@` / `#` 的扫描在**后台线程**里跑，而 `Catalog` 被一把
/// `Arc<Mutex<_>>` 保护着 —— 主线程每敲一个字符都要拿那把锁跑一次 `rank`
/// （实测 8 ms）。后台线程若在读几十个文件时一直握着它，用户的输入会卡住
/// 几百毫秒。
///
/// 所以主线程在起线程那一刻把「要扫哪几个文件」拷成一份 `Vec<FileRef>`
/// （几十条，一次性），后台线程**完全不共享**主清单。这个类型就是那份拷贝的
/// 元素 —— 于是「两边不共享可变状态」在类型上成立，不必论证任何锁顺序。
///
/// 它同时让本模块的测试不必造一个真的 `Catalog`（见 §7 的 `refs`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRef {
    /// 清单里的下标（**回到主线程时用它找绝对路径**）。
    pub index: usize,
    /// 相对扫描根的路径（池子口径：`/` 分隔）。
    pub rel: String,
}

/// 扫描的根：把 `FileRef::rel` 拼成绝对路径用。
///
/// 一个薄封装而不是裸 `&Path`：调用点写 `root.join_file(&f)` 比
/// `root.join(f.rel.replace('/', MAIN_SEPARATOR_STR))` 更能说明「这一步是把相对
/// 路径接回根上」，而那个 `replace` 是唯一容易写错的一处（漏了它会在 Windows 上
/// 得到 `root/src/main.rs` 这种混合分隔符的路径 —— `File::open` 能接受，但
/// 一条要断言的测试就不能）。
pub struct Root<'a>(pub &'a Path);

/// `Root` 只是包了一个 `&Path`：复制它不会复制任何东西，而**不能复制**会让
/// 「先把它交给管线、再用它拼一次路径」变成一次所有权错误（`scan_symbols`
/// 那条路径就是这样：管线按相对路径读一遍，收尾时按 `FileRef` 再读一遍）。
impl Copy for Root<'_> {}

impl Clone for Root<'_> {
    fn clone(&self) -> Self {
        *self
    }
}

impl Root<'_> {
    /// 把一个 `FileRef` 拼成绝对路径。
    pub fn join_file(&self, f: &FileRef) -> std::path::PathBuf {
        self.0.join(f.rel.replace('/', std::path::MAIN_SEPARATOR_STR))
    }
}

/// 在 `files` 这些候选里搜 `pattern`，返回命中。
///
/// # 它与 `Ctrl+F` 的关系 —— **同一条扫描管线**
///
/// 匹配**只**调 [`Pattern`]，扫描状态机**只**有一份
/// （`projectdocs_core::scan_files` → `core::search::Searcher` → `Mode` 的
/// `memmem`）。本函数是那条管线上的一层**薄包装**：它只做三件事 ——
/// 把「要不要跳这个文件」判成一个谓词、把 `FileHits` 翻成 [`TextHit`]、
/// 把统计落进 [`TextScan`]。
///
/// # 批次 3.3 之前它不是这样的（值得记下来）
///
/// 3.2 结束时项目里有两份「逐文件、逐行、大小写折叠、`memchr` 之外自己写的」
/// 扫描循环：这一份（`contains_needle` + `scan_lines`）与 `results::run` 里的
/// `find_in_bytes` + `find_in_line`。两份都自称「只调 `Pattern`」，但它们各自
/// 实现了一遍「怎么把字节切成行」「怎么在行内比大小写」—— 也就是**第二套与第三套
/// 「什么算命中」**。3.3 把这两份一起删了，只留下 `core::search` 里那一份。
///
/// # 「全词」为什么**没有**实现
///
/// [`Pattern`] 支持 `whole_word`，而管线**是**支持它的（项目搜索传的就是
/// `SearchOptions::default()`，与 `Ctrl+F` 一致）。快速打开**没有**那个开关
/// （搜索条才有），而默认值 `false` 与搜索条的默认值一致 —— 于是这里不传它，
/// 与「用户没有那个开关可按」是同一件事。
///
/// # 为什么参数是 `Pattern` 而不是 `&str`
///
/// 因为 `Pattern::new` 是**唯一**的模式编译入口：它顺手拒绝了空模式与正则元字符。
/// 让调用方（`app`）先编译再传，等于把「非法模式不扫」这条保护放在**起线程之前**
/// —— 而不是在扫描循环里才发现。
///
/// 在 `files` 这些候选里搜 `pattern`，返回命中（**无取消**版本，测试用）。
///
/// 生产路径（`app::ChainJob::spawn_text`）用的是 [`scan_text_cancellable`] —
/// 它多一个「用户按了 `Esc` 就停」的判断。两者共用同一个内核，所以
/// 「测到的行为」与「跑到的行为」是同一条代码。
#[cfg_attr(not(test), allow(dead_code))]
pub fn scan_text(
    root: Root<'_>,
    files: &[FileRef],
    pattern: &Pattern,
    source: &impl TextSource,
) -> TextScan {
    scan_text_cancellable(root, files, pattern, source, &AtomicBool::new(false))
}

/// 与 [`scan_text`] 相同，但每读一个文件之前、以及每 64 处命中之后检查一次 `cancel`。
///
/// # 为什么取消做成一个额外参数而不是放进 [`TextSource`]
///
/// `TextSource` 是「读一个文件」这件事，而取消是「别再读了」——后者属于**调用方
/// 的意图**，不是 IO 的能力。把两者混在一个 trait 里会让测试替身必须实现一个
/// 它不关心的方法，而真正需要取消的那条路径（`app` 里的后台线程）反正
/// 手里有一个 `Arc<AtomicBool>`。
///
/// # 取消粒度（PLAN §5 的 3.3）
///
/// 3.3 之前是「一个文件一次」。那对**小文件**成立，对「一个文件里有 200 处命中」
/// 不成立 —— 那条路径要在吐完 200 处之后才会回到检查点。现在检查点在
/// `core::search::Searcher` 里（窗口边界 + 每 64 处），于是延迟与文件大小、
/// 命中密度**都**无关。实测口径与数字见 `--search-probe` 的 `cancel_us`。
pub fn scan_text_cancellable(
    root: Root<'_>,
    files: &[FileRef],
    pattern: &Pattern,
    source: &impl TextSource,
    cancel: &AtomicBool,
) -> TextScan {
    let opts = projectdocs_core::FileScanOptions::chain();
    // 管线收的是**相对路径**（遍历器与清单的口径）；`FileRef::index` 是清单下标，
    // 而「浮层要跳到清单里的哪一条」正是靠它 —— 所以这里只把 `rel` 交给管线，
    // 命中回填时再用一张 `rel → index` 表查回去。
    //
    // # 为什么不把 `index` 编进 `rel`
    //
    // 那会让「文件名里含 `\u{1}123\u{1}`」这种路径变成一次错位（虽然几乎不可能），
    // 而一张 `HashMap` 的查找是**确定**的。20 万条的清单在这里只取前 2000 条，
    // 建表本身是微秒级。
    let rels: Vec<String> = files.iter().map(|f| f.rel.clone()).collect();
    let mut by_rel: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for f in files {
        // 同一个 `rel` 出现两次时保留**第一条**：它在清单里的下标才是「跳到这儿」
        // 的那个下标（重复项本来就只该有一个答案）。
        by_rel.entry(f.rel.as_str()).or_insert(f.index);
    }
    let mut out = TextScan::default();
    // 预分配一小段：绝大多数查询的命中都是个位数，200 条的上界不该预先付钱。
    out.hits.reserve(8.min(MAX_HITS));
    let reader = Rooted::new(root, source);
    let stats = projectdocs_core::scan_files(
        &reader,
        &rels,
        pattern,
        &opts,
        &|rel| is_skipped(rel),
        cancel,
        // `#文本` 收**逐条**通道（每个命中一次）：它的消费者要一份
        // `Vec<TextHit>`，而逐条回调让测试能模拟「扫到一半就取消」。
        // `hits`（按文件一批）留给项目搜索 —— 两条通道产出**同一批**命中
        // （同一次扫描、同一处推进计数器），只是打包粒度不同。
        &mut |_| {},
        &mut |batch| {
            // 管线给的是**相对路径**（`FileHits::rel`）：它与 `FileRef::index` 之间
            // 隔着一次清单查找（`by_rel`），而那个下标才是「按 Enter 跳到哪一个」。
            // 这一层**只**做翻译，不重算命中。
            let Some(&index) = by_rel.get(batch.rel) else {
                return;
            };
            for line in batch.lines {
                // **一行一条**。管线在 `line_mode` 下已经去掉了同一行的第二处之后
                // （见 `FileScanOptions::line_mode`：那件事与**封顶**是同一件事，
                // 所以它必须发生在管线上，而不是这里 —— 否则 200 处匹配只换来
                // 197 条结果，`truncated` 却说「满了」）。
                out.hits.push(TextHit {
                    index,
                    line: *line,
                    // 预览是**显示层**的事（整行、按字符截断、去 `\r`）——
                    // 它要那一行的原文，而管线只给「第几行」。于是这里按行号
                    // 数一次换行符：只对**命中**的那几行，不在扫描循环里。
                    preview: preview_of_line(batch.bytes, *line),
                });
            }
        },
    );
    // 三个上界（命中数 / 文件数 / 单文件字节）都由管线判，本函数只把它们抄回来 ——
    // 「什么时候算截断」因此只有一处定义（见 `FileScanOptions` 与 `scan_files`）。
    out.files_scanned = stats.files_read as usize;
    out.bytes_scanned = stats.bytes;
    out.truncated = stats.truncated;
    out
}

/// 把「第 `line` 行」（1 基）变成浮层要的预览 —— **整行**，从行首开始。
///
/// # 为什么是整行而不是「切到命中为止」
///
/// 2.3 起浮层的预览就是「那一行的开头」（`preview` 按 `PREVIEW_CHARS` 截）。
/// 切到命中为止会让命中看起来完整，但会**丢掉右侧的上下文**（`// TODO: one`
/// 变成 `TOD`）—— 而判「是不是我要找的那一处」靠的正是那一行的样子。
/// 项目搜索的侧边栏是另一件事：它按**列**排版、以命中为中心（`results::preview_of`），
/// 那是它自己的显示口径，不是这里的。
///
/// # 为什么按行号数换行符（而不是让管线带上行首偏移）
///
/// 那个数只有**要显示**的几十行才需要，而结果是几百（`#`）到 2 万（项目搜索，
/// 它走 `results` 的预览）条 —— 每条数几行是微秒级。让管线为每个命中都记一对
/// 偏移会把 `FileHits` 的每个偏移从 4 字节长到 12 字节，而为省这点重数不值。
///
/// `bytes` 是**这个文件**被读到的字节（受 [`MAX_BYTES_PER_FILE`] 截断），行号是
/// 1 基 —— 越界时返回空串（那一行在截断之后，或文件在两次之间被改了）。
fn preview_of_line(bytes: &[u8], line: LineNo) -> String {
    let mut idx = 1u64;
    let mut pos = 0usize;
    while pos <= bytes.len() {
        let end = bytes[pos..]
            .iter()
            .position(|b| *b == b'\n')
            .map(|i| pos + i)
            .unwrap_or(bytes.len());
        if idx == line {
            // 去掉行尾 `\r`（CRLF）与首尾空白 —— 与 2.3 的 `preview` 同一口径。
            return preview(&String::from_utf8_lossy(strip_cr(&bytes[pos..end])), 0);
        }
        if end >= bytes.len() {
            break;
        }
        idx += 1;
        pos = end + 1;
    }
    String::new()
}

/// 在 `files` 里找名字匹配 `name` 的**定义点**（`@符号`）。
///
/// # 匹配分两段，与 `#文本` 的分工不同
///
/// 1. **哪个文件里可能有它**：用文件名/路径的模糊分数（[`rank_candidates`]）挑出
///    候选 —— 这一条只是**排序与截断**，不影响结果集合（见那个函数的文档）。
/// 2. **文件里的哪一行**：逐行跑 [`symbol_kind`]，再看那一行里有没有 `name` 这个词。
///
/// # 为什么第 1 段用「模糊分数」而不是「全部文件」
///
/// 20 万文件 × 每个 1 MiB 是几十秒（见 [`MAX_FILES_SCANNED`]）。而在一个真实项目里，
/// 符号 `update_status` 的定义几乎总在**文件名与它相关**的那个文件里（`actions.rs`、
/// `status.rs`）。所以「按文件名排序 + 取前 2000」在绝大多数情况下**不会漏**。
///
/// 会漏的情况（如实写下）：一个叫 `service.rs` 的文件里定义了一个与文件名无关的
/// `update_status`，而仓库里另有 2000 个文件名更像 `update_status` 的文件 ——
/// 那时它会被排到前 2000 之外。这是「没有符号索引」的直接后果，也是本项覆盖率
/// 上界最实的一句说明。
#[cfg_attr(not(test), allow(dead_code))]
pub fn scan_symbols(
    root: Root<'_>,
    files: &[FileRef],
    name: &str,
    source: &impl TextSource,
) -> TextScan {
    scan_symbols_cancellable(root, files, name, source, &AtomicBool::new(false))
}

/// 与 [`scan_symbols`] 相同，但每读一个文件之前检查一次 `cancel`。
/// 理由见 [`scan_text_cancellable`]。
///
/// # 它为什么走 `scan_files` 却不用 `Pattern`
///
/// `@符号` 问的是「**这一行像不像一条声明**，而且名字里含这个词」—— 那不是
/// 「这段字节里有没有这个模式」，所以它不能交给 `Pattern` 的 `memmem`。
/// 但「**跨文件**怎么推进」这件事与 `#文本` **完全相同**（同一张上界表、同一个
/// 取消口径、同一个「读满了就标截断」）。于是它复用 [`scan_files`] 的驱动：
/// 那里的 `hits` / `lines` 两个出口都不接（传空闭包 = 不要），真正的判据在
/// `skip` 谓词里（按语言过滤）与收尾之后的逐行循环里。
///
/// 代价是它把每个文件的字节**读进来之后**仍要自己扫一遍 —— 收益是项目里
/// 「怎么遍历一批文件」这件事只有一处实现，而 `@` 与 `#` 的上界、取消、截断
/// 语义不可能分叉。
#[allow(clippy::too_many_arguments)]
pub fn scan_symbols_cancellable(
    root: Root<'_>,
    files: &[FileRef],
    name: &str,
    source: &impl TextSource,
    cancel: &AtomicBool,
) -> TextScan {
    let opts = projectdocs_core::FileScanOptions::chain();
    let rels: Vec<String> = files.iter().map(|f| f.rel.clone()).collect();
    let mut by_rel: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for f in files {
        by_rel.entry(f.rel.as_str()).or_insert(f.index);
    }
    // 名字按字节小写化一次（逐行处理时反复用）。
    let want = name.as_bytes().to_ascii_lowercase();
    let mut out = TextScan::default();
    out.hits.reserve(4.min(MAX_HITS));
    let reader = Rooted::new(root, source);
    let stats = projectdocs_core::scan_files(
        &reader,
        &rels,
        // `scan_files` 无论如何都会构造一个模式（它要把取消检查、窗口、行号
        // 计数器准备好）。`@` 不用它的匹配结果，于是这里给一个**必然**合法的
        // 单字节模式（不是空、不含正则元字符）—— 它只影响「管线要不要把每一处
        // 命中数出来」，而那两个出口都是空闭包。
        &Pattern::new(b"\n", projectdocs_core::SearchOptions::case_only())
            .expect("换行符是一个合法模式"),
        &opts,
        &|rel| {
            // 两道「值不值得读」的判据，都在**读之前**（零 IO 就能回答）：
            // ① 黑名单目录（候选阶段已剪一次，这里让任何调用方都绕不过去）；
            // ② 只有认得这种语言的文件才可能有声明 —— 一个 `.png` 不该白付一次
            //    `open`；二进制扩展名同理（见 `crate::traverse::binary_ext`）。
            is_skipped(rel)
                || Lang::of(rel) == Lang::Other
                || crate::traverse::binary_ext(rel.rsplit('/').next().unwrap_or(rel))
        },
        cancel,
        &mut |_| {},
        &mut |_| {},
    );
    // 上界与取消由管线判；这里只把**统计**抄回来，然后把每个文件逐行过一遍
    // 声明判据。`stats.files_read` 是「真的读到的文件数」，而管线没有把字节递
    // 出来（两个出口都是空的），所以重读一遍是这里的代价 —— 见本函数的文档。
    out.files_scanned = stats.files_read as usize;
    out.bytes_scanned = stats.bytes;
    out.truncated = stats.truncated;
    if stats.files_read == 0 {
        return out;
    }
    for f in files {
        if out.hits.len() >= MAX_HITS || cancel.load(Ordering::Relaxed) {
            break;
        }
        let rel = f.rel.as_str();
        if is_skipped(rel) || Lang::of(rel) == Lang::Other {
            continue;
        }
        if crate::traverse::binary_ext(rel.rsplit('/').next().unwrap_or(rel)) {
            continue;
        }
        let lang = Lang::of(rel);
        let abs = root.join_file(f);
        let Ok(bytes) = source.read(&abs, max_bytes_per_file()) else {
            continue;
        };
        if looks_binary(&bytes) {
            continue;
        }
        // 逐行：先问「这是不是一条声明」，再问「名字对不对」。
        // `enumerate` 给的是 **0 基**下标，而行号是 **1 基**（`line = i + 1`）。
        for (i, line) in bytes.split(|b| *b == b'\n').enumerate() {
            let line_no = i as u64 + 1;
            if out.hits.len() >= MAX_HITS {
                out.truncated = true;
                break;
            }
            let line = strip_cr(line);
            if symbol_kind(line, lang).is_none() {
                continue;
            }
            // 名字比较：**含**而不是**等于**（`fn update_status_now` 里的
            // `update_status` 也该命中），大小写不敏感。
            //
            // 为什么不用「全词」：用户敲 `@upd` 时希望看到 `update_status`
            // （前缀式查找是这类功能的常态）。代价是 `@a` 会命中几乎所有声明 ——
            // 那与「敲得越少、候选越多」的直觉一致，用户可以继续敲。
            if !contains_fold(line, &want) {
                continue;
            }
            out.hits.push(TextHit {
                index: f.index,
                line: line_no,
                preview: preview(&String::from_utf8_lossy(line), name.len()),
            });
        }
    }
    out
}

/// 去掉行尾的 `\r`（CRLF 文件）。
///
/// # 为什么「按 `\n` 切行」这件事还在本模块
///
/// 它已经**不是**扫描路径了（`#文本` 的行由 `projectdocs_core::scan_files` 数出来）：
/// 本函数现在只服务**两件事** —— [`preview_of_line`]（把命中那一行切出来给浮层）
/// 与 [`scan_symbols_cancellable`]（`@` 的逐行声明判据，那是**另一个问题**：
/// 「这一行像不像一条声明」，不是「这一行有没有这段文本」）。
fn strip_cr(line: &[u8]) -> &[u8] {
    match line.last() {
        Some(b'\r') => &line[..line.len() - 1],
        _ => line,
    }
}

/// `haystack`（UTF-8）里有没有 `needle`（已小写化）。
///
/// # 它现在只服务 `@符号`
///
/// `#文本` 的「这一行有没有这段文本」已经交给 `projectdocs_core::scan_files`
/// （那条路走 `memchr::memmem`，比这里的 `windows()` 快一个数量级）。本函数留在
/// 本模块，是因为 `@` 问的是**另一个问题**：「这一行像不像一条声明、而且名字里
/// 含这个词」—— 它的输入是先过 [`symbol_kind`] 的那一行，不是任意字节。
fn contains_fold(haystack: &[u8], needle_lower: &[u8]) -> bool {
    if needle_lower.is_empty() || needle_lower.len() > haystack.len() {
        return false;
    }
    haystack
        .windows(needle_lower.len())
        .any(|w| w.iter().zip(needle_lower).all(|(a, b)| char_eq_byte(*a, *b)))
}

/// 两个字节是否算同一个字符（ASCII 大小写折叠，其余按原值）。
///
/// 与 `quickopen::char_eq` 同一条判据，但那个是**私有**的。复制六个字节的判据
/// 而不是把它变成 `pub`：那个函数的文档解释了「为什么按字节比」，而**引用它的
/// 文档**比共享一个函数更重要 —— 变成 `pub` 会让 `quickopen` 的公开面多一个
/// 对本模块才成立的细节。代价是两处判据可能分叉，但那是一个纯函数，分叉会
/// 立刻被两边的测试抓到（两边都断言了大小写）。
fn char_eq_byte(a: u8, b: u8) -> bool {
    a.eq_ignore_ascii_case(&b)
}

/// 把一行原文变成浮层里的预览：去掉首尾空白、最多 [`PREVIEW_CHARS`] 个字符、
/// 超出加 `…`。
///
/// # 为什么按 `char` 而不是按字节截断
///
/// 按字节截断会把一个汉字切成两半 —— 那是无效 UTF-8，画到 GDI 上是一串替换符号。
/// `chars().take(n)` 慢一点（一次 UTF-8 解码），但它只对**要显示的那几十行**跑，
/// 不在扫描循环里。
///
/// `needle_len` 参数目前**不用**：原本想做「命中处高亮」，但那需要给 `view` 的
/// 绘制层加一个「片段颜色」通道（与 2.2 的 `is_dir` 同一类改动）。本批次不做
/// 那个（它属于「候选列表的视觉」，不是「链式查询的语法」），所以预览是纯文本。
fn preview(line: &str, _needle_len: usize) -> String {
    let trimmed = line.trim();
    let mut s = String::with_capacity(trimmed.len().min(PREVIEW_CHARS * 3 + 1));
    for (i, ch) in trimmed.chars().enumerate() {
        if i >= PREVIEW_CHARS {
            s.push('…');
            break;
        }
        s.push(ch);
    }
    s
}

// ══════════════════════════════════════════════════════════════════════
// 5. `@符号`：按语言的行首声明形态
// ══════════════════════════════════════════════════════════════════════

/// 本模块认得的语言（**只看扩展名**）。
///
/// # 为什么按扩展名而不是看内容
///
/// 看内容（shebang、`<?php`）要读文件头部 —— 而 `@符号` 的候选文件过滤发生在
/// **读之前**（[`scan_symbols`] 里 `Lang::of(rel)` 那一步）。按扩展名让
/// 「这个文件值不值得读」在**零 IO** 的情况下就能回答，那是本项能在 2000 个
/// 文件上跑得动的关键。
///
/// 代价：一个没有扩展名的脚本（`configure`、`Makefile`）不会被当源码扫。
/// 那对本项影响很小（它们里面几乎没有「符号跳转」的需求），而它对 `#文本`
/// **没有**影响（那条路径不看语言）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    /// Rust。
    Rust,
    /// Python。
    Python,
    /// JavaScript / TypeScript（含 `.jsx` / `.tsx` / `.mjs` / `.cjs`）。
    Js,
    /// Go。
    Go,
    /// C / C++ / 头文件。
    C,
    /// 认不出（`@符号` 不扫这种文件）。
    Other,
}

impl Lang {
    /// 按扩展名认语言。
    pub fn of(path: &str) -> Self {
        let ext = match path.rfind('.') {
            Some(i) => &path[i + 1..],
            None => return Self::Other,
        };
        // 逐字节小写比较（`RS` / `Rs` 都算 Rust —— 用户在 Windows 上大小写不敏感）。
        let is = |want: &str| ext.eq_ignore_ascii_case(want);
        if is("rs") {
            Self::Rust
        } else if is("py") || is("pyi") {
            Self::Python
        } else if is("js") || is("jsx") || is("ts") || is("tsx") || is("mjs") || is("cjs") {
            Self::Js
        } else if is("go") {
            Self::Go
        } else if is("c")
            || is("h")
            || is("cc")
            || is("cpp")
            || is("cxx")
            || is("hpp")
            || is("hh")
            || is("hxx")
        {
            Self::C
        } else {
            Self::Other
        }
    }
}

/// 这一行是不是一条**声明**？是的话，返回它的关键字。
///
/// # 判据的形状（三种语言共用一个骨架）
///
/// ```text
/// 前导空白 → 可选修饰词（pub / unsafe / async / export / static / …）→ 关键字 → 名字
/// ```
///
/// 修饰词是**白名单**而不是「跳过任何标识符」：后者会让 `return foo;` 里的
/// `foo` 被当成关键字后面的名字（于是 `return` 成了一个「声明」）。
///
/// # 逐个语言的形态（这张表就是本项对「符号」的全部定义）
///
/// | 语言 | 关键字 |
/// |---|---|
/// | Rust | `fn` `struct` `enum` `trait` `impl` `mod` `const` `static` `type` `macro_rules!` |
/// | Python | `def` `class`（**缩进着的也算** —— 类方法在那里） |
/// | JS/TS | `function` `class` `interface` `type` `enum` `const` `let` `var` |
/// | Go | `func` `type` |
/// | C/C++ | `class` `struct` `enum` `namespace` `union` `#define` |
///
/// 返回的是**关键字字符串**（调用方只需要「是不是声明」，但诊断与未来的
/// 「显示符号种类」会要这个值 —— 而它是免费的：判据里本来就有它）。
///
/// # 它会被什么骗到（已知且刻意不修）
///
/// - 注释里的声明：`// fn not_real()` 会命中。去注释要词法分析。
/// - 字符串里的声明：`"fn x()"` 同上。
/// - 缩进的 Rust `fn`（`impl` 里的方法）**是**认的 —— 那是对的（方法也是符号）。
/// - `impl<T> Foo for Bar` 会认（`impl` 之后的名字是 `Foo`，而符号名不带 `:`: 
///   用户敲 `@Bar` 时命中的是 `Foo` 那一行 —— 仍然跳到了正确的位置附近）。
pub fn symbol_kind(line: &[u8], lang: Lang) -> Option<&'static str> {
    let line = strip_cr(line);
    // ① 前导空白（空格 / `\t`）。
    let mut i = 0usize;
    while i < line.len() && (line[i] == b' ' || line[i] == b'\t') {
        i += 1;
    }
    if i >= line.len() {
        return None;
    }
    // ② C 的预处理指令：`#define` 是行首的 `#`（前面允许空白）—— 单独处理，
    //    因为它的「关键字」带一个 `#`。
    if line[i] == b'#' && lang == Lang::C {
        let rest = &line[i + 1..];
        return starts_with_word(rest, b"define").then_some("#define");
    }
    // ③ 修饰词白名单。逐个语言不同，所以分开放 —— 混在一起会让 `static` 在
    //    Python 里也被当作修饰词（而 `static` 在 Python 里只是个变量名）。
    let modifiers: &[&[u8]] = match lang {
        // `pub` / `pub(crate)` 由 `skips_rust_modifier` 处理（带括号的那个不是
        // 一个「词」，所以要特殊判断）。
        Lang::Rust => &[
            b"pub", b"unsafe", b"async", b"extern", b"default", b"const",
        ],
        Lang::Python => &[b"async"],
        Lang::Js => &[b"export", b"default", b"async", b"declare", b"abstract"],
        // Go 的方法声明是 `func (r *T) Name()` —— 名字在括号**之后**，
        // 本项按「`func` 后面有东西」认（跳到 `func` 那一行就够用了）。
        Lang::Go => &[],
        Lang::C => &[b"static", b"inline", b"extern", b"virtual", b"constexpr"],
        // `Other` 不该被调用（`scan_symbols` 先按语言过滤了），但类型上要有个答案。
        Lang::Other => return None,
    };
    // 反复剥修饰词（`pub(crate) async fn` 是三个）。
    loop {
        let before = i;
        for m in modifiers {
            if starts_with_word(&line[i..], m) {
                i += m.len();
                // 跳过修饰词后面的空白。
                while i < line.len() && (line[i] == b' ' || line[i] == b'\t') {
                    i += 1;
                }
                // Rust 的 `pub(crate)` / `pub(super)`：括号是修饰词的一部分。
                if lang == Lang::Rust && i < line.len() && line[i] == b'(' && m == b"pub" {
                    let mut depth = 0usize;
                    while i < line.len() {
                        match line[i] {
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
                    while i < line.len() && (line[i] == b' ' || line[i] == b'\t') {
                        i += 1;
                    }
                }
                break;
            }
        }
        if i == before {
            break;
        }
    }
    if i >= line.len() {
        return None;
    }
    // ④ 关键字。
    let keywords: &[&'static [u8]] = match lang {
        Lang::Rust => &[
            b"fn",
            b"struct",
            b"enum",
            b"trait",
            b"impl",
            b"mod",
            b"const",
            b"static",
            b"type",
            b"macro_rules!",
        ],
        Lang::Python => &[b"def", b"class"],
        Lang::Js => &[
            b"function", b"class", b"interface", b"type", b"enum", b"const", b"let", b"var",
        ],
        Lang::Go => &[b"func", b"type"],
        Lang::C => &[b"class", b"struct", b"enum", b"namespace", b"union"],
        Lang::Other => return None,
    };
    for kw in keywords {
        if starts_with_word(&line[i..], kw) {
            // 声明后面必须有东西（名字）。`fn` 单独一行不是声明 —— 那是
            // 语法错误，而把它当符号会让 `@` 的候选里出现一行光秃秃的 `fn`。
            let after = i + kw.len();
            let has_name = line[after..]
                .iter()
                .any(|b| b.is_ascii_alphanumeric() || *b == b'_');
            if !has_name {
                return None;
            }
            // `static` / `const` 在 Rust 里既是修饰词又是关键字（`const fn` 与
            // `const NAME: T`）。`const fn` 会被 ③ 的 `const` 修饰词剥掉，
            // 于是这里命中 `fn` —— 结果是对的（那是一个函数）。
            return Some(keyword_str(kw));
        }
    }
    None
}

/// 把一个 `&[u8]` 关键字还原成 `&'static str`。
///
/// 为什么需要它：关键字表是 `&[&[u8]]`（要能按字节比较），而返回值是 `&str`
/// （要能显示）。两者是同一些字面量，所以用一次 `match` 把它们对上 ——
/// 比在关键字表里存 `(&str, &[u8])` 二元组少写一半字符，而 `match` 的穷尽性
/// 在这里不适用（`_` 分支只有「永远不会发生」一种情况）。
fn keyword_str(kw: &[u8]) -> &'static str {
    match kw {
        b"fn" => "fn",
        b"struct" => "struct",
        b"enum" => "enum",
        b"trait" => "trait",
        b"impl" => "impl",
        b"mod" => "mod",
        b"const" => "const",
        b"static" => "static",
        b"type" => "type",
        b"macro_rules!" => "macro_rules!",
        b"def" => "def",
        b"class" => "class",
        b"function" => "function",
        b"interface" => "interface",
        b"let" => "let",
        b"var" => "var",
        b"func" => "func",
        b"namespace" => "namespace",
        b"union" => "union",
        // 不会到达（调用点只传上面那些），但类型上要有个答案。
        _ => "?",
    }
}

/// `haystack` 是否以 `word` 开头，**且 `word` 之后不是标识符字符**。
///
/// # 为什么必须检查后面
///
/// 没有这条检查，`fnord()` 会被当成 `fn` 声明（`fn` 是它的前缀），而 `static` 这个
/// 关键字会匹配 `static_cast`（C++ 的转型运算符）。那会让 `@` 的候选里出现大量
/// 假阳性 —— 而它们看起来与真候选一模一样。
fn starts_with_word(haystack: &[u8], word: &[u8]) -> bool {
    if haystack.len() < word.len() || &haystack[..word.len()] != word {
        return false;
    }
    match haystack.get(word.len()) {
        // 后面还有字符：必须是空白、`(`、`<`、`!`、`:`、`{`、`*`、`&` 之一。
        //
        // 这张表是「关键字与名字之间可能出现的东西」：
        // `fn foo` / `impl<T>` / `macro_rules!` / `type T:` / `#[derive]` / `def f(&self)`。
        Some(&b) => !is_word_byte(b),
        None => true,
    }
}

/// 标识符字符（`[0-9A-Za-z_]`）。
fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

// ══════════════════════════════════════════════════════════════════════
// 6. 候选排序：文件名分数（复用 2.2 的打分器）
// ══════════════════════════════════════════════════════════════════════

/// 按「文件名/路径的模糊分数」挑出前 [`MAX_FILES_SCANNED`] 个候选文件。
///
/// # ⚠️ 它**不**能用来给 `#文本` 挑候选（那是一个已经修掉的错误）
///
/// 第一版用它给 `#文本` 挑候选，理由是「文件名最像的那个文件的命中会先出现」。
/// 实测在一个真实仓库上它给出了 **0 个候选**：查询 `TODO` 是一个**内容**查询，
/// 而「文件名里含 `TODO` 的字母」几乎必然为假 —— 于是 `#TODO` 在一个满是
/// `// TODO` 的仓库里报「无匹配」。那是最坏的一类错（功能看起来在工作、
/// 给出的答案却是错的）。
///
/// **正确的做法**（见 [`text_candidates`]）：`#文本` 的候选是**全部**文件，
/// 只按黑名单与二进制过滤；它的性能上界靠 [`MAX_FILES_SCANNED`] 与
/// 「浅层优先」来守，而不是靠文件名相似度。
///
/// # 它给谁用：`@符号`
///
/// 符号查询里「文件名像那个符号」是一个**真实且强**的信号（`update_status`
/// 的定义几乎总在 `updater.rs` / `status.rs` 里）。所以那一条用本函数。
///
/// # 参数与顺序
///
/// 一遍线性扫描 + 一次 `select_nth_unstable`（只排前 N）—— 与 2.2 的 `rank`
/// 同一套算法、同一个比较器，只是截断长度不同（2000 vs 4096）。
pub fn rank_candidates(catalog: &crate::quickopen::Catalog, text: &str) -> Vec<FileRef> {
    let q = compile(text);
    let mut buf: Vec<(u32, i32)> = Vec::with_capacity(catalog.len().min(max_files_scanned() * 4));
    for i in 0..catalog.len() {
        let Some(p) = catalog.path(i) else { continue };
        // 目录不是候选（`#文本` 不搜目录，`@符号` 也不在目录里找定义）。
        if catalog.entry(i).is_some_and(|e| e.is_dir()) {
            continue;
        }
        // 黑名单目录在这里就剪掉：它们连「候选」都不该是（否则一个
        // `target/debug/` 里的 `.rs` 会挤掉 `src/` 里的真候选）。
        if is_skipped(p) {
            continue;
        }
        // **批次 3.1**：二进制扩展名同样不该进候选（一个 `.png` 里不可能有符号
        // 定义，而它会占掉 2000 个名额里的一个）。
        if crate::traverse::binary_ext(p.rsplit('/').next().unwrap_or(p)) {
            continue;
        }
        if let Some(s) = score(p, &q) {
            buf.push((i as u32, s));
        }
    }
    // 与 `rank` 同一个比较器（分数降序、再按路径升序），只是截断长度不同。
    let cmp = |a: &(u32, i32), b: &(u32, i32)| -> std::cmp::Ordering {
        b.1.cmp(&a.1).then_with(|| {
            let pa = catalog.path(a.0 as usize).unwrap_or("");
            let pb = catalog.path(b.0 as usize).unwrap_or("");
            pa.cmp(pb)
        })
    };
    if buf.len() > MAX_FILES_SCANNED {
        buf.select_nth_unstable_by(MAX_FILES_SCANNED, cmp);
        buf.truncate(MAX_FILES_SCANNED);
    }
    buf.sort_unstable_by(cmp);
    buf.into_iter()
        .filter_map(|r| {
            let index = r.0 as usize;
            catalog.path(index).map(|rel| FileRef {
                index,
                rel: rel.to_string(),
            })
        })
        .collect()
}

/// `#文本` 的候选文件：**全部**文件（去掉黑名单），按「浅层优先 + 字典序」排。
///
/// # 为什么它与 [`rank_candidates`] 是两件事
///
/// `#文本` 是一个**内容**查询 —— 文件名与「这段文本在不在里面」没有因果关系。
/// 用它给 `#` 挑候选的第一版实测在真实仓库上给出 **0 个候选**（见
/// [`rank_candidates`] 的文档），于是 `#TODO` 在一个满是 `// TODO` 的项目里
/// 报「无匹配」。那个 bug 的教训是：**候选过滤的判据必须与查询的种类匹配**。
///
/// 所以这里不收 `text` 参数（没有可用的排序信号），换成两条**无需读内容**的
/// 信号：
///
/// 1. **浅层优先**：`src/main.rs` 比 `a/b/c/d/e/deep.rs` 更可能是「用户刚在想
///    的那个文件」。这与 `Catalog::build` 的广度优先是同一个理由 —— 而它是
///    **零成本**的（相对路径里数一下 `/` 的个数）。
/// 2. **字典序**：同深度时给出**确定**的顺序。用户敲同一个查询两次看到同样的
///    前 12 条，那比「随机的 2000 个」有用得多。
///
/// # 性能上界怎么守
///
/// 排序本身是 O(n log n)。20 万条路径的 `sort_unstable_by` 实测约 25 ms
/// （见 `quickopen::LIMIT` 的文档里同一个数）—— 那是 `Ctrl+Shift+F` 级别的
/// 成本，而 `#` 是「每敲一个字符」发生的，所以不能全排。
///
/// 做法与 `rank` 相同：`select_nth_unstable_by(MAX_FILES_SCANNED)`（O(n)）+
/// 只对前 2000 条排序（2000 log 2000 ≈ 2.2 万次比较，微秒级）。
pub fn text_candidates(catalog: &crate::quickopen::Catalog) -> Vec<FileRef> {
    /// 一条相对路径里分隔符的个数 —— 也就是「深度」。
    fn depth(p: &str) -> usize {
        p.bytes().filter(|b| *b == b'/').count()
    }
    let mut buf: Vec<u32> = Vec::with_capacity(catalog.len());
    for i in 0..catalog.len() {
        let Some(p) = catalog.path(i) else { continue };
        if catalog.entry(i).is_some_and(|e| e.is_dir()) {
            continue;
        }
        // **批次 3.1**：这里原来用的是 `is_skipped`（硬编码黑名单）。
        //
        // 3.1 之后黑名单由**遍历器**在建清单时应用（`traverse::Options` 的
        // `skip_blacklist`），所以清单里本来就不该有 `target/` 下的文件。这一行
        // 留着的理由是**防御性**：一个调用方可以自己拼一份 `Catalog`（测试里
        // 就有），而它不该能绕过那条纪律。判据与遍历器逐字相同（同一个函数），
        // 所以两道判据不可能分叉。
        if is_skipped(p) {
            continue;
        }
        // **批次 3.1**：二进制扩展名在这里也剪掉一次。
        //
        // 清单是 `quickopen` 的口径建的（它**不**跳二进制 —— 用户可能想打开一个
        // `.png`），而 `#文本` **要**跳。这道判据在候选阶段剪掉它，于是它连
        // 「2000 个候选之一」都不占（否则一个 `.png` 会挤掉一个 `.rs`）。
        if crate::traverse::binary_ext(p.rsplit('/').next().unwrap_or(p)) {
            continue;
        }
        buf.push(i as u32);
    }
    let cmp = |a: &u32, b: &u32| -> std::cmp::Ordering {
        let pa = catalog.path(*a as usize).unwrap_or("");
        let pb = catalog.path(*b as usize).unwrap_or("");
        depth(pa).cmp(&depth(pb)).then_with(|| pa.cmp(pb))
    };
    if buf.len() > MAX_FILES_SCANNED {
        buf.select_nth_unstable_by(MAX_FILES_SCANNED, cmp);
        buf.truncate(MAX_FILES_SCANNED);
    }
    buf.sort_unstable_by(cmp);
    buf.into_iter()
        .filter_map(|index| {
            let index = index as usize;
            catalog.path(index).map(|rel| FileRef {
                index,
                rel: rel.to_string(),
            })
        })
        .collect()
}

/// 把一处命中变成「跳到第几行（0 基）」。
///
/// # 为什么减 1 发生在这里，而不是在 [`TextHit`] 里
///
/// 因为 [`TextHit::line`] 是**1 基**（显示用），而 `ScrollRequest::ToLine` 要**0 基**。
/// 让两个语义各自在自己的类型里最清楚（一个给人看，一个给滚动用），而这一个
/// 函数是它们之间**唯一**的换算点 —— 于是「差一」只可能错一次、且能在这里测。
///
/// 它与 `app::confirm_prompt` 的 `target_line()`（`n.saturating_sub(1)`）是
/// 同一条算式：`Ctrl+G` 输入 100 也走这里去减一。
pub fn line_index(hit_line: LineNo) -> u64 {
    hit_line.max(1) - 1
}

// ══════════════════════════════════════════════════════════════════════
// 7. 测试
// ══════════════════════════════════════════════════════════════════════

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quickopen::{Catalog, Scanner};
    use std::collections::HashMap;

    /// **P4**：两个预算的夹紧与缺省（纯测试，不改进程级值）。
    #[test]
    fn the_chain_budgets_are_range_checked() {
        assert_eq!(super::max_files_scanned(), super::MAX_FILES_SCANNED, "缺省 2000");
        assert_eq!(super::max_bytes_per_file(), super::MAX_BYTES_PER_FILE, "缺省 1 MiB");
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                super::set_max_files_scanned(super::MAX_FILES_SCANNED);
                super::set_max_bytes_per_file_mb(1);
            }
        }
        let _g = Guard;
        super::set_max_files_scanned(1);
        assert_eq!(super::max_files_scanned(), 100, "下界");
        super::set_max_files_scanned(99_999);
        assert_eq!(super::max_files_scanned(), 50_000, "上界");
        super::set_max_bytes_per_file_mb(0);
        assert_eq!(super::max_bytes_per_file(), 1 << 20, "下界 1 MiB");
        super::set_max_bytes_per_file_mb(999);
        assert_eq!(super::max_bytes_per_file(), 64 << 20, "上界 64 MiB");
    }
    /// 一个可控的「文件系统」：(相对路径 → 内容)。
    ///
    /// # 为什么它是**一张内容表**而不是像 `quickopen::FakeScanner` 那样的目录树
    ///
    /// 本模块要测的是「文件**内容**里的命中」，而目录结构只需要够 `Catalog` 建出
    /// 那张清单。所以这里从内容表**反推**目录树（`fs()` 那个函数），一份数据
    /// 同时喂给两件事 —— 于是「清单里有这个文件」与「它里面有这段内容」不可能
    /// 对不上（那种对不上会让测试以一种难查的方式假绿）。
    #[derive(Default)]
    struct FakeFs {
        files: HashMap<String, Vec<u8>>,
    }

    impl FakeFs {
        fn with(mut self, path: &str, bytes: &[u8]) -> Self {
            self.files.insert(path.to_string(), bytes.to_vec());
            self
        }
    }

    impl TextSource for FakeFs {
        fn read(&self, path: &Path, max: usize) -> std::io::Result<Vec<u8>> {
            // 从绝对路径反推相对路径：`Catalog::root()` 是 `"root"`，`path` 是
            // `root/src/main.rs`（或带平台分隔符的形态）。按 `/` 与 `\` 都切，
            // 于是这个替身对任何平台的分隔符都成立。
            //
            // # 为什么找不到时回退到「按文件名匹配」
            //
            // 本模块的测试数据里没有同名文件（见 `repo_fs` 之外的各条测试），
            // 所以「按文件名」与「按相对路径」在本测试集中是同一个答案。回退
            // 让替身不必精确复刻生产那两个 `join` 的字节形态 —— 而**真正的
            // 路径拼接**由 `RealTextSource` 的测试（`real_text_source_reads_a_file`）
            // 与 `--quickopen-probe` 守着。
            let s = path.to_string_lossy().replace('\\', "/");
            let rel = s
                .strip_prefix("root/")
                .map(|r| r.to_string())
                .unwrap_or_else(|| s.clone());
            if let Some(b) = self.files.get(&rel) {
                return Ok(b.iter().copied().take(max).collect());
            }
            let base = rel.rsplit('/').next().unwrap_or(&rel);
            if let Some((_, b)) = self.files.iter().find(|(k, _)| last_segment(k) == base) {
                return Ok(b.iter().copied().take(max).collect());
            }
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "测试数据里没有这个文件",
            ))
        }
    }

    /// 从内容表反推出目录树，喂给 `Catalog`。
    struct TreeFrom<'a>(&'a FakeFs);

    impl Scanner for TreeFrom<'_> {
        fn read_dir(&self, path: &Path) -> std::io::Result<Vec<(String, bool)>> {
            // 这一层目录对应的相对前缀（根是 `""`）。
            let s = path.to_string_lossy().replace('\\', "/");
            let prefix = s.strip_prefix("root").unwrap_or("").trim_start_matches('/');
            let mut out: Vec<(String, bool)> = Vec::new();
            for rel in self.0.files.keys() {
                let rest = if prefix.is_empty() {
                    Some(rel.as_str())
                } else {
                    rel.strip_prefix(prefix)
                        .and_then(|r| r.strip_prefix('/'))
                };
                let Some(rest) = rest else { continue };
                let name = match rest.find('/') {
                    Some(i) => {
                        let d = &rest[..i];
                        if !out.iter().any(|(n, is_d)| n == d && *is_d) {
                            out.push((d.to_string(), true));
                        }
                        continue;
                    }
                    None => rest,
                };
                if !name.is_empty() {
                    out.push((name.to_string(), false));
                }
            }
            Ok(out)
        }
    }

    /// 用一张内容表建一份清单。
    fn catalog_of(fs: &FakeFs) -> Catalog {
        let mut c = Catalog::new("root");
        let never = std::sync::atomic::AtomicBool::new(false);
        c.build_scanner(&TreeFrom(fs), &never);
        assert!(c.is_complete(), "测试用的清单必须建完");
        c
    }

    /// 把一组清单下标变成 [`FileRef`]（生产的 `rank_candidates` 干的是同一件事）。
    fn refs(c: &Catalog, indices: &[usize]) -> Vec<FileRef> {
        indices
            .iter()
            .filter_map(|i| {
                c.path(*i).map(|rel| FileRef {
                    index: *i,
                    rel: rel.to_string(),
                })
            })
            .collect()
    }

    /// 一切扫描都从根 `"root"` 开始（与 [`catalog_of`] 同一个根）。
    fn root() -> Root<'static> {
        Root(Path::new("root"))
    }

    // ── 7.1 解析：三种写法的**全部**边界 ──────────────────────────────

    #[test]
    fn parsing_recognizes_the_three_forms() {
        // **验收标准原文：「三种链式写法各有单测」** —— 这一条就是三种写法的
        // 「认不认得」那一半。
        assert_eq!(
            parse("main.rs:120"),
            Query::FileLine {
                path: "main.rs".into(),
                line: 120
            }
        );
        assert_eq!(
            parse("@update_status"),
            Query::Symbol {
                name: "update_status".into()
            }
        );
        assert_eq!(
            parse("#TODO"),
            Query::Text {
                needle: "TODO".into()
            }
        );
        // 普通文件名片段仍走 2.2 的原路径。
        assert_eq!(
            parse("src/app"),
            Query::File {
                text: "src/app".into()
            }
        );
        assert_eq!(parse(""), Query::File { text: String::new() });
    }

    #[test]
    fn parsing_a_colon_that_is_not_a_line_number_stays_a_filename() {
        // # 为什么这条测试重要
        //
        // Windows 的盘符里有冒号（`C:\tmp\a.txt`），而**不许**把它当成「文件 + 行」。
        // 判据是 `target::split` 的「`:` 右边是不是纯数字」——本模块复用它，所以
        // 这条测试同时是「复用了同一个判据」的证据（若哪天有人在本模块里另写一份
        // 「找最后一个冒号」的解析，`C:\tmp\a.txt` 会立刻变成 `FileLine{path:"C"}`）。
        for raw in [
            r"C:\tmp\a.txt",
            "weird:name",
            "a.txt:",
            "a.txt:12:x",
            "::",
            "src/a:b.rs",
        ] {
            assert!(
                matches!(parse(raw), Query::File { .. }),
                "{raw:?} 不该被当成「文件:行」"
            );
        }
    }

    #[test]
    fn parsing_a_bare_prefix_falls_back_to_filename_matching() {
        // 「只敲了一个 `@`」是**用户正在敲前缀的中间状态**。若把它当成一个空的
        // 符号查询，用户每按一次 `@` 都会看到「0 个符号」—— 而那会让他以为
        // 这个功能坏了。退回文件名匹配之后，他看到的是「像 `@` 的文件」，
        // 通常一个都没有，但那与「无匹配」的既有语义一致。
        assert_eq!(
            parse("@"),
            Query::File {
                text: "@".into()
            }
        );
        assert_eq!(
            parse("#"),
            Query::File {
                text: "#".into()
            }
        );
    }

    #[test]
    fn parsing_only_strips_one_layer_of_prefix_and_only_at_position_zero() {
        // ① 只剥**一层**：`#` 后面的 `#` 是用户的原文（`## TODO` 这种 Markdown 标题）。
        assert_eq!(
            parse("##a"),
            Query::Text {
                needle: "#a".into()
            }
        );
        assert_eq!(
            parse("@@a"),
            Query::Symbol {
                name: "@a".into()
            }
        );
        // ② 只在**第 0 个字符**认前缀：`foo@bar` / `a#b` 是文件名片段。
        assert!(matches!(parse("foo@bar"), Query::File { .. }));
        assert!(matches!(parse("a#b"), Query::File { .. }));
    }

    #[test]
    fn parsing_a_file_with_a_column_keeps_the_line_and_ignores_the_column() {
        // `文件:行:列` 与命令行**同一个解析**，而两者都只跳到**行**
        // （`ScrollRequest::ToLine` 只能定位到行）。所以列号被忽略是**一致的**
        // 行为，不是遗漏 —— 命令行的 `editor a.txt:12:5` 也只跳到第 12 行。
        assert_eq!(
            parse("a.txt:12:5"),
            Query::FileLine {
                path: "a.txt".into(),
                line: 12
            }
        );
    }

    #[test]
    fn parsing_agrees_with_the_command_line_on_every_shape() {
        // **这是本项最重要的一条**：`文件:行` 必须与 `editor a.txt:12` 语义一致。
        //
        // 判据不是「我看过两边代码」，而是**同一个函数**：本测试对一串输入
        // 同时跑 `target::split`（命令行用的那个）与本模块的 `parse`，要求
        // 「命令行认为有行号」⇔「快速打开认为有行号」，且**行号相同**。
        //
        // 怎么才会红：本模块自己另写一份解析（比如 `raw.rsplit_once(':')`），
        // 于是 `C:\tmp\a.txt` 这种输入在两边得到不同答案。
        for raw in [
            "a.txt:12",
            "a.txt:12:3",
            r"C:\tmp\a.txt",
            r"C:\tmp\a.txt:12:3",
            "weird:name",
            "a.txt:",
            "a.txt:12:x",
            "f:1099511627777",
            "main.rs",
            ":12",
        ] {
            let cli = crate::target::split(raw);
            let quick = parse(raw);
            match (cli.line, &quick) {
                (Some(cli_line), Query::FileLine { path, line }) => {
                    assert_eq!(*line, cli_line, "{raw:?} 的行号必须与命令行相同");
                    assert_eq!(path, cli.path, "{raw:?} 的路径必须与命令行相同");
                }
                (None, Query::FileLine { .. }) => {
                    panic!("{raw:?}：命令行不认为有行号，快速打开却认了")
                }
                (Some(l), other) => {
                    panic!("{raw:?}：命令行给出第 {l} 行，快速打开解成了 {other:?}")
                }
                (None, _) => {}
            }
        }
    }

    // ── 7.2 「零文件读取」：解析不许碰磁盘 ──────────────────────────────

    #[test]
    fn parsing_a_query_reads_nothing() {
        // **铁律 2 的落点（第 1 条）**：解析是纯字符串切分。
        //
        // 怎么才会红：`parse` 里——为了判「这个文件存不存在」——顺手 `metadata()`
        // 或读一次文件；或者 `resolve_file` 在 `Catalog` 还没建时自己去读目录。
        //
        // **必须串行**：断言的是**恰好 0**，而真读文件的测试（`main` 的启动断言、
        // `app` 的清单解析）会让同一个计数器加一。
        let _reads = file_reads_lock();
        let before = file_reads();
        for raw in [
            "a.txt:12",
            "@sym",
            "#TODO",
            "src/main.rs",
            "",
            "#",
            r"C:\tmp\a.txt:9",
        ] {
            let q = parse(raw);
            let _ = q.needs_content();
            let _ = q.text();
            let _ = q.kind_name();
        }
        // 空清单上的 `resolve_file` 也不许读（它只查 `Catalog` 的内存表）。
        let c = Catalog::new("root");
        assert_eq!(
            resolve_file(&c, "main.rs", 12),
            FileLineHit::Missing,
            "空清单里不可能有这个文件"
        );
        assert_eq!(
            file_reads() - before,
            0,
            "解析一条查询读了 {} 个文件 —— 违反铁律 2",
            file_reads() - before
        );
    }

    #[test]
    fn scanning_needs_an_explicit_source() {
        // 「扫描」在**类型上**就必须由调用方交出数据源（`&impl TextSource`）。
        //
        // 这条测试的存在意义不是「跑一遍」，而是：如果哪天有人在 `scan_text` 里
        // 直接 `std::fs::read`（绕开 trait），这条测试仍然绿 —— 但
        // `main::tests::the_startup_path_never_reads_file_contents_for_chained_queries`
        // 与 `--quickopen-probe` 会红。两条合起来才让「零读取」是强断言。
        //
        // 这里额外证明：**一个候选都没有时**，一次 `read` 调用都不会发生。
        //
        // **必须串行**：同上 —— 断言的是**恰好 0**。
        let _reads = file_reads_lock();
        let before = file_reads();
        let fs = FakeFs::default().with("a.rs", b"fn a() {}\n");
        let pat = Pattern::new(b"fn", Default::default()).unwrap();
        let scan = scan_text(root(), &[], &pat, &fs);
        assert_eq!(scan.files_scanned, 0);
        assert!(scan.hits.is_empty());
        let sym = scan_symbols(root(), &[], "a", &fs);
        assert_eq!(sym.files_scanned, 0);
        assert_eq!(file_reads() - before, 0, "空候选不该读任何文件");
    }

    // ── 7.3 `文件:行`：找到哪个文件 ──────────────────────────────────

    fn repo_fs() -> FakeFs {
        FakeFs::default()
            .with("README.md", b"readme\n")
            .with("src/main.rs", b"fn main() {}\n")
            .with("src/app.rs", b"mod app;\n")
            .with("tests/main.rs", b"// test main\n")
            .with("docs/guide.md", b"# guide\n")
    }

    #[test]
    fn file_line_finds_the_exact_relative_path_first() {
        // `src/main.rs:120` —— 整条相对路径唯一，于是不会因为
        // `tests/main.rs` 也叫 `main.rs` 而判歧义。**这条是「先比全路径」的证据**：
        // 若实现只比文件名，它会是 `Ambiguous`。
        let fs = repo_fs();
        let c = catalog_of(&fs);
        let idx = (0..c.len())
            .find(|i| c.path(*i) == Some("src/main.rs"))
            .expect("清单里必须有 src/main.rs");
        assert_eq!(
            resolve_file(&c, "src/main.rs", 120),
            FileLineHit::Found {
                index: idx,
                line: 120
            }
        );
        // 反斜杠形态也认（用户可能从命令行粘一个 Windows 路径进来）。
        assert_eq!(
            resolve_file(&c, r"src\main.rs", 7),
            FileLineHit::Found {
                index: idx,
                line: 7
            }
        );
        // 大小写不敏感（Windows 文件名语义）。
        assert_eq!(
            resolve_file(&c, "SRC/Main.RS", 1),
            FileLineHit::Found {
                index: idx,
                line: 1
            }
        );
    }

    #[test]
    fn file_line_is_ambiguous_when_two_files_share_a_name() {
        // `main.rs:120` —— `src/main.rs` 与 `tests/main.rs` 都叫 `main.rs`。
        //
        // # 为什么要判歧义而不是「打开第一个」
        //
        // 打开第一个的后果是**静默地做另一件事**：用户以为自己在 `src/main.rs`
        // 第 120 行，实际在 `tests/main.rs` 第 120 行，而界面上一切正常
        // （那个文件也有那么多行）。那是最坏的一类错误 —— 用户会在错的
        // 文件里编辑。判歧义之后他多敲几个字符就能解决，而界面会告诉他要敲什么。
        let fs = repo_fs();
        let c = catalog_of(&fs);
        assert_eq!(
            resolve_file(&c, "main.rs", 120),
            FileLineHit::Ambiguous
        );
    }

    #[test]
    fn file_line_finds_a_unique_basename_and_reports_missing() {
        let fs = repo_fs();
        let c = catalog_of(&fs);
        // `app.rs` 只有一处 → 用文件名就能定位。
        let idx = (0..c.len())
            .find(|i| c.path(*i) == Some("src/app.rs"))
            .unwrap();
        assert_eq!(
            resolve_file(&c, "app.rs", 3),
            FileLineHit::Found { index: idx, line: 3 }
        );
        // 不存在的文件 → `Missing`（`Enter` 什么都不做，见 `app` 那一侧）。
        assert_eq!(
            resolve_file(&c, "nope.rs", 3),
            FileLineHit::Missing
        );
        // 空路径（`:12`）也必须是 `Missing` —— 否则它会匹配清单里**任意**
        // 一个条目，于是跳动结果取决于清单顺序（不可复现）。
        assert_eq!(resolve_file(&c, "", 12), FileLineHit::Missing);
        // 目录不是文件：`src:12` 不该打开一个目录。
        assert_eq!(resolve_file(&c, "src", 12), FileLineHit::Missing);
    }

    #[test]
    fn file_line_never_carries_a_zero_line() {
        // `target::split` 对 `0` 与 `00` 都给 `Some(0)`，而**行号是 1 基**。
        // 第 0 行不存在，所以解析时夹到 1 —— 与 `args::start_line` 的
        // `Some(n.max(1))` 同一条纪律（那边夹的是命令行给的 `--goto-line`）。
        assert_eq!(
            parse("a.txt:0"),
            Query::FileLine {
                path: "a.txt".into(),
                line: 1
            }
        );
        assert_eq!(
            parse("a.txt:00"),
            Query::FileLine {
                path: "a.txt".into(),
                line: 1
            }
        );
    }

    #[test]
    fn a_line_number_past_the_end_is_still_a_valid_request() {
        // **边界：行号超出文件行数**。
        //
        // 本模块不做夹取 —— 它把用户给的行号原样交给 `ScrollRequest::ToLine`，
        // 而那个路径（`scroll::jump_to_line`）本来就会把它夹到末行。
        // 在这里再夹一次需要知道文件有多少行，而那是**一次读取**（违背零读取）
        // 且会在文件被编辑后过期。所以答案只有一个：**交给现有的跳转路径**。
        //
        // 这条测试钉住的是「原样传递」（若有人在解析层夹到 1 或 0，
        // 它立刻会红）；「真的夹到末行」由 `scroll` 自己的测试钉住
        // （`tests::to_line_past_the_end_clamps_to_the_last_line`）。
        let fs = repo_fs();
        let c = catalog_of(&fs);
        match resolve_file(&c, "app.rs", 99_999) {
            FileLineHit::Found { line, .. } => assert_eq!(line, 99_999, "行号必须原样交下去"),
            other => panic!("应当找到 src/app.rs，得到 {other:?}"),
        }
        // 它是 1 基的：换算成 0 基要减一（`ScrollRequest::ToLine` 的口径）。
        assert_eq!(line_index(99_999), 99_998);
        assert_eq!(line_index(1), 0, "第 1 行 → 0 基的第 0 行");
        assert_eq!(line_index(0), 0, "0 是非法输入，夹到第 1 行");
    }

    // ── 7.4 `#文本`：逐行命中 ────────────────────────────────────────

    #[test]
    fn text_search_finds_every_matching_line_with_its_line_number() {
        // **验收标准原文的第二种写法**：`#文本`。
        let fs = FakeFs::default()
            .with(
                "src/a.rs",
                b"fn a() {}\n// TODO: one\nlet x = 1;\n// TODO: two\n",
            )
            .with("src/b.rs", b"no markers here\nTODO on line two\n");
        let c = catalog_of(&fs);
        let idx_a = (0..c.len()).find(|i| c.path(*i) == Some("src/a.rs")).unwrap();
        let idx_b = (0..c.len()).find(|i| c.path(*i) == Some("src/b.rs")).unwrap();
        let pat = Pattern::new(b"TODO", Default::default()).unwrap();
        let scan = scan_text(root(), &refs(&c, &[idx_a, idx_b]), &pat, &fs);
        assert_eq!(scan.files_scanned, 2);
        assert!(!scan.truncated);
        let got: Vec<(usize, u64, &str)> = scan
            .hits
            .iter()
            .map(|h| (h.index, h.line, h.preview.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                (idx_a, 2, "// TODO: one"),
                (idx_a, 4, "// TODO: two"),
                (idx_b, 2, "TODO on line two"),
            ],
            "每一处命中都要给出正确的 1 基行号与那一行的原文"
        );
    }

    #[test]
    fn text_search_folds_ascii_case_like_ctrl_f_does() {
        // **与 `Ctrl+F` 的默认语义一致**：`Pattern::new` 在不敏感时把查询折叠成小写，
        // 而 `core::search` 的 `Matcher` 按字节折叠比较 —— 两条路用的是**同一个**
        // 判据（3.3 之后 `#` 的命中就是那条管线产出的）。
        //
        // 怎么才会红：把 `Pattern::new` 的选项改成 `case_only()`（于是 `todo`
        // 搜不到 `TODO`）—— 那会让 `#todo` 与 `Ctrl+F todo` 给出不同的结果，
        // 而用户会以为其中一个坏了。
        let fs = FakeFs::default().with("a.md", b"TODO\ntodo\nTodo\nt0do\n");
        let c = catalog_of(&fs);
        let idx = (0..c.len()).find(|i| c.path(*i) == Some("a.md")).unwrap();
        let pat = Pattern::new(b"todo", Default::default()).unwrap();
        let scan = scan_text(root(), &refs(&c, &[idx]), &pat, &fs);
        assert_eq!(
            scan.hits.iter().map(|h| h.line).collect::<Vec<_>>(),
            vec![1, 2, 3],
            "三种大小写都要命中，`t0do` 不命中"
        );
        // 显式大小写敏感时只命中完全一致的那一行。
        let exact = Pattern::new(
            b"TODO",
            projectdocs_core::SearchOptions::case_only(),
        )
        .unwrap();
        let scan = scan_text(root(), &refs(&c, &[idx]), &exact, &fs);
        assert_eq!(scan.hits.iter().map(|h| h.line).collect::<Vec<_>>(), vec![1]);
    }

    #[test]
    fn text_search_strips_crlf_so_the_preview_has_no_carriage_returns() {
        // CRLF 文件：按 `\n` 切之后每行末尾还有一个 `\r`。不去掉的话浮层里那一行
        // 会显示成一个怪字符（GDI 会把 `\r` 当控制字符丢掉或画个方块）。
        let fs = FakeFs::default().with("a.rs", b"// TODO one\r\nlet y = 2;\r\n");
        let c = catalog_of(&fs);
        let idx = (0..c.len()).find(|i| c.path(*i) == Some("a.rs")).unwrap();
        let pat = Pattern::new(b"TODO", Default::default()).unwrap();
        let scan = scan_text(root(), &refs(&c, &[idx]), &pat, &fs);
        assert_eq!(scan.hits.len(), 1);
        assert_eq!(scan.hits[0].preview, "// TODO one");
        assert!(!scan.hits[0].preview.contains('\r'));
    }

    #[test]
    fn text_search_skips_binary_files_and_blacklisted_directories() {
        // ① 二进制（含 NUL）：跳过 —— 在一个 .bin 里命中一段字节对用户没有意义。
        // ② `target/`：文件名分数再高也不当候选（`rank_candidates` 就剪掉了）。
        let fs = FakeFs::default()
            .with("blob.bin", b"TODO\x00\x00\x00")
            .with("target/debug/x.rs", b"// TODO in build output\n")
            .with("src/real.rs", b"// TODO real\n");
        let c = catalog_of(&fs);
        let idx_bin = (0..c.len()).find(|i| c.path(*i) == Some("blob.bin")).unwrap();
        let pat = Pattern::new(b"TODO", Default::default()).unwrap();
        let bin_scan = scan_text(root(), &refs(&c, &[idx_bin]), &pat, &fs);
        assert!(
            bin_scan.hits.is_empty(),
            "二进制文件里不该报命中（它被 `looks_binary` 跳过）"
        );
        // 黑名单目录在**候选阶段**就被剪掉，于是它根本不在 `rank_candidates` 的结果里。
        let cands = rank_candidates(&c, "real");
        assert!(
            cands.iter().any(|f| f.rel == "src/real.rs"),
            "src/ 下的文件必须是候选"
        );
        // 用一条**同时**匹配两个文件的查询，确认黑名单真的把它剪掉了：
        // `real` 同时是 `real`/`x.rs` 的子序列，而 `target/debug/x.rs` 只在
        // 黑名单目录里。
        let cands = rank_candidates(&c, "real");
        assert!(
            !cands.iter().any(|f| f.rel == "target/debug/x.rs"),
            "target/ 下的文件不该成为候选（`real` 本来会匹配它）"
        );
    }

    #[test]
    fn text_search_marks_truncation_instead_of_pretending_it_saw_everything() {
        // **「结果不全」必须能显示**。造一个命中数超过 `MAX_HITS` 的文件：
        // 200 条以上之后它必须停，并把 `truncated` 置位。
        //
        // 怎么才会红：`scan_text` 里的 `if out.hits.len() >= MAX_HITS` 被删掉
        // （于是它会返回几千条，而浮层只画 12 条 —— 用户以为那就是全部）。
        let mut body = Vec::new();
        for i in 0..(MAX_HITS + 50) {
            body.extend_from_slice(format!("// TODO {i}\n").as_bytes());
        }
        let fs = FakeFs::default().with("big.rs", &body);
        let c = catalog_of(&fs);
        let idx = (0..c.len()).find(|i| c.path(*i) == Some("big.rs")).unwrap();
        let pat = Pattern::new(b"TODO", Default::default()).unwrap();
        let scan = scan_text(root(), &refs(&c, &[idx]), &pat, &fs);
        assert_eq!(scan.hits.len(), MAX_HITS, "命中数被封顶");
        assert!(scan.truncated, "封顶之后必须如实报「不完整」");
        assert_eq!(scan.hits[0].line, 1);
        assert_eq!(scan.hits[MAX_HITS - 1].line, MAX_HITS as u64);
    }

    #[test]
    fn text_scan_reports_the_byte_cap_as_truncated() {
        // 读满 `MAX_BYTES_PER_FILE` 说明「这个文件后面还有内容没看」——
        // 结果因此不完整。这一条把「截断」的**第二个**来源也钉住
        // （第一个是命中数封顶，见上一条）。
        let mut body = vec![b'x'; MAX_BYTES_PER_FILE];
        // 末尾放一个命中，确认「读到的部分仍然会被扫」。
        body.extend_from_slice(b"\nTODO tail\n");
        let fs = FakeFs::default().with("huge.rs", &body);
        let c = catalog_of(&fs);
        let idx = (0..c.len()).find(|i| c.path(*i) == Some("huge.rs")).unwrap();
        let pat = Pattern::new(b"TODO", Default::default()).unwrap();
        let scan = scan_text(root(), &refs(&c, &[idx]), &pat, &fs);
        assert!(scan.truncated, "读满字节上限时必须报截断");
        assert_eq!(scan.bytes_scanned, MAX_BYTES_PER_FILE as u64);
        // 超过上限的那一段**没有**被扫到（这正是「截断」的含义）。
        assert!(scan.hits.is_empty(), "上限之后的内容不该被扫到");
    }

    #[test]
    fn text_search_preview_is_trimmed_and_survives_wide_characters() {
        // 预览会按**字符**截断（不是按字节）—— 否则一个汉字会被切成两半，
        // 画到 GDI 上是一串替换符号。
        let long = format!("   {}  \n", "宽字符".repeat(100));
        let fs = FakeFs::default().with("a.md", long.as_bytes());
        let c = catalog_of(&fs);
        let idx = (0..c.len()).find(|i| c.path(*i) == Some("a.md")).unwrap();
        let pat = Pattern::new("宽字符".as_bytes(), Default::default()).unwrap();
        let scan = scan_text(root(), &refs(&c, &[idx]), &pat, &fs);
        assert_eq!(scan.hits.len(), 1);
        let p = &scan.hits[0].preview;
        assert_eq!(
            p.chars().filter(|c| *c != '…').count(),
            PREVIEW_CHARS,
            "正好截到 PREVIEW_CHARS 个字符（`…` 是额外的一个）"
        );
        assert!(p.ends_with('…'), "截断要有可见的省略号");
        assert!(p.starts_with('宽'), "首尾空白要被 trim 掉");
        // 它是合法 UTF-8（能被 `String` 装下就说明没切坏）。
        assert!(std::str::from_utf8(p.as_bytes()).is_ok());
    }

    // ── 7.5 `@符号`：按语言的行首声明 ───────────────────────────────

    #[test]
    fn symbol_search_finds_definitions_across_languages() {
        // **验收标准原文的第三种写法**：`@符号`。这条测试同时是本项**覆盖面**的
        // 说明书：五种语言的声明形态都在这里，认不出来的（`let x = 1;`）也在。
        //
        // # 为什么每个文件名里都含 `updater`
        //
        // 候选由文件名打分决定（`rank_candidates`）—— 文件名完全不相关的文件
        // **不会成为候选**，那正是本项覆盖率的上界（见 `scan_symbols` 的文档）。
        // 所以测试数据里每个文件的名字都像那个符号：`updater.rs` / `updater.py`
        // / `updater.js` / `updater.go` / `updater.h`。
        let fs = FakeFs::default()
            .with(
                "src/updater.rs",
                b"// fn fake_in_comment() {}\npub fn update_status() {}\nstruct Updater;\n",
            )
            .with(
                "updater.py",
                b"def update_status():\n    pass\nclass Updater:\n    pass\n",
            )
            .with(
                "updater.js",
                b"export function update_status() {}\nconst Updater = 1;\n",
            )
            .with("updater.go", b"func update_status() {}\ntype Updater int\n")
            .with("updater.h", b"#define UPDATER 1\nstruct Updater { int x; };\n");
        let c = catalog_of(&fs);
        let cands = rank_candidates(&c, "updater");
        assert_eq!(cands.len(), 5, "五个文件名都像那个符号，所以五个都是候选");
        let scan = scan_symbols(root(), &cands, "update_status", &fs);
        let mut got: Vec<(String, u64)> = scan
            .hits
            .iter()
            .map(|h| {
                (
                    c.path(h.index).unwrap_or("?").to_string(),
                    h.line,
                )
            })
            .collect();
        got.sort();
        assert_eq!(
            got,
            vec![
                ("src/updater.rs".to_string(), 2),
                ("updater.go".to_string(), 1),
                ("updater.js".to_string(), 1),
                ("updater.py".to_string(), 1),
            ],
            "四种语言的 `update_status` 定义都要认出来；`updater.h` 里只有 \
             `UPDATER` / `struct Updater`，没有 `update_status`，所以它不出现 —— \
             这同时说明「名字是**含**比较而不是模糊匹配」"
        );
    }

    #[test]
    fn text_candidates_include_every_file_shallow_first() {
        // **这一条是一个真实 bug 的回归测试**。
        //
        // 第一版用 `rank_candidates(&catalog, "TODO")` 给 `#文本` 挑候选 ——
        // 于是 `#TODO` 在一个满是 `// TODO` 的仓库里报「无匹配」（因为文件名里
        // 不含 `t`/`o`/`d`/`o` 的**有序子序列**）。那个 bug 的表现是「功能看起来
        // 在工作、答案是错的」，而这一条测试在它复现时会立刻红：
        // `src/a.rs` 的文件名与 `TODO` 毫无关系，但它**必须**在候选里。
        let fs = FakeFs::default()
            .with("src/a.rs", b"// TODO\n")
            .with("deep/dir/x/y/z/b.rs", b"// TODO\n")
            .with("target/c.rs", b"// TODO\n");
        let c = catalog_of(&fs);
        let cands = text_candidates(&c);
        let got: Vec<&str> = cands.iter().map(|f| f.rel.as_str()).collect();
        assert!(
            got.contains(&"src/a.rs"),
            "内容查询的候选必须是全部文件（与文件名无关），实际 {got:?}"
        );
        assert!(got.contains(&"deep/dir/x/y/z/b.rs"), "深层的也要在候选里");
        assert!(!got.contains(&"target/c.rs"), "黑名单目录仍然要剪掉");
        // 浅层优先：`src/a.rs`（深度 1）排在 `deep/…`（深度 5）前面。
        let pos = |want: &str| got.iter().position(|p| *p == want).unwrap();
        assert!(
            pos("src/a.rs") < pos("deep/dir/x/y/z/b.rs"),
            "浅层优先：{got:?}"
        );
    }

    #[test]
    fn symbol_kind_recognizes_modifiers_and_rejects_non_declarations() {
        // 逐条断言「什么算声明」—— 这张表就是 `@符号` 的全部覆盖面。
        let cases: &[(&str, Lang, Option<&str>)] = &[
            ("fn f() {}", Lang::Rust, Some("fn")),
            ("    fn method(&self) {}", Lang::Rust, Some("fn")),
            ("pub fn f() {}", Lang::Rust, Some("fn")),
            ("pub(crate) async fn f() {}", Lang::Rust, Some("fn")),
            ("unsafe impl Send for X {}", Lang::Rust, Some("impl")),
            ("const fn f() {}", Lang::Rust, Some("fn")),
            ("macro_rules! m {}", Lang::Rust, Some("macro_rules!")),
            ("let x = 1;", Lang::Rust, None),
            ("return foo;", Lang::Rust, None),
            ("fnord()", Lang::Rust, None),
            ("fn", Lang::Rust, None),
            ("def f():", Lang::Python, Some("def")),
            ("    async def g():", Lang::Python, Some("def")),
            ("class C:", Lang::Python, Some("class")),
            ("export default function f() {}", Lang::Js, Some("function")),
            ("interface I {}", Lang::Js, Some("interface")),
            ("const X = 1;", Lang::Js, Some("const")),
            ("func f()", Lang::Go, Some("func")),
            ("type T int", Lang::Go, Some("type")),
            // `static` 是 C 的修饰词，剥掉之后是 `void` —— 不是声明关键字。
            // 也就是说：**C 的普通函数定义认不出来**（要认它得知道 `void` 是类型，
            // 而那是语法分析）。这是本项已知缺口，如实断言它。
            ("static void f() {}", Lang::C, None),
            ("void f() {}", Lang::C, None),
            ("struct S { int x; };", Lang::C, Some("struct")),
            ("static_cast<int>(x)", Lang::C, None),
            ("#define X 1", Lang::C, Some("#define")),
            ("-- a comment", Lang::Other, None),
        ];
        for (line, lang, want) in cases {
            assert_eq!(
                symbol_kind(line.as_bytes(), *lang),
                *want,
                "行 {line:?}（{lang:?}）"
            );
        }
    }

    #[test]
    fn symbol_language_is_decided_by_extension_only() {
        // `@符号` 的候选过滤在**读文件之前**做（按扩展名）—— 那是它能在 2000 个
        // 文件上跑得动的关键。所以「这个文件值不值得读」必须在零 IO 时就能回答。
        assert_eq!(Lang::of("src/a.rs"), Lang::Rust);
        assert_eq!(Lang::of("A.RS"), Lang::Rust, "Windows 上大小写不敏感");
        assert_eq!(Lang::of("x.py"), Lang::Python);
        assert_eq!(Lang::of("x.tsx"), Lang::Js);
        assert_eq!(Lang::of("x.go"), Lang::Go);
        assert_eq!(Lang::of("x.hpp"), Lang::C);
        for other in ["x.md", "x.png", "Makefile", "x", "a.b.rs.bak"] {
            assert_eq!(Lang::of(other), Lang::Other, "{other:?}");
        }
        // 一个 `.png` 与一个不认识扩展名的文件都不会被读。
        let fs = FakeFs::default()
            .with("a.png", b"fn not_a_symbol() {}\n")
            .with("notes.md", b"fn not_a_symbol_either() {}\n");
        let c = catalog_of(&fs);
        let cands = rank_candidates(&c, "not_a_symbol");
        let scan = scan_symbols(root(), &cands, "not_a_symbol", &fs);
        assert_eq!(scan.files_scanned, 0, "非源码文件一个都不该读");
        assert!(scan.hits.is_empty());
    }

    #[test]
    fn symbol_search_matches_substrings_and_folds_case() {
        // 用户敲 `@upd` 时期望看到 `update_status`（前缀式查找是常态），
        // 而敲 `@UPDATE` 也应当命中（大小写不敏感）。
        //
        // # 文件名必须「像」那个符号
        //
        // 候选来自 `rank_candidates`（按文件名打分），所以测试数据里的文件名要能被
        // 查询串匹配到 —— `upd` 在 `updater.rs` 里是段首+连续的命中，在 `a.rs` 里
        // **一个都不命中**（`u`/`p`/`d` 都不是 `a.rs` 的子序列）。这不只是测试便利：
        // 它就是 `@符号` 覆盖率上界的来源（见 `scan_symbols` 的文档）。
        let fs = FakeFs::default().with(
            "src/updater.rs",
            b"fn update_status() {}\nfn other() {}\n",
        );
        let c = catalog_of(&fs);
        let cands = rank_candidates(&c, "upd");
        assert_eq!(cands.len(), 1, "updater.rs 应当是唯一的候选");
        let scan = scan_symbols(root(), &cands, "upd", &fs);
        assert_eq!(scan.hits.len(), 1);
        assert_eq!(scan.hits[0].line, 1);
        let scan = scan_symbols(root(), &cands, "UPDATE_STATUS", &fs);
        assert_eq!(scan.hits.len(), 1, "大小写不敏感");
        // 完全无关的名字：0 条，且**不撒谎**（truncated 是 false）。
        let scan = scan_symbols(root(), &cands, "zzz", &fs);
        assert!(scan.hits.is_empty());
        assert!(!scan.truncated);
    }
    // ── 7.6 候选排序：复用 2.2 的打分器 ──────────────────────────────

    #[test]
    fn candidates_are_ordered_by_the_2_2_scorer_and_never_include_directories() {
        // `#` / `@` 扫的是「最像用户在找的那 2000 个」文件，顺序来自
        // `quickopen::score` —— 于是「文件名最像的那个」的命中也会最先出现
        // 在浮层里。这条测试钉住那件事（顺序 + 不含目录 + 不含黑名单）。
        let fs = FakeFs::default()
            .with("docs/guide.md", b"x")
            .with("target/x.md", b"x")
            .with("src/todo_list.md", b"x")
            .with("src/a.md", b"x");
        let c = catalog_of(&fs);
        let cands = rank_candidates(&c, "todo");
        let got: Vec<&str> = cands.iter().map(|f| f.rel.as_str()).collect();
        assert_eq!(
            got.first().copied(),
            Some("src/todo_list.md"),
            "文件名最像的排第一"
        );
        assert!(
            !got.contains(&"target/x.md"),
            "黑名单目录不进候选"
        );
        // 目录确实不在结果里（`src` 是一条目录记录，`docs` 也是）。
        assert!(!got.contains(&"src"), "目录不是候选");
        assert!(!got.contains(&"docs"), "目录不是候选");
    }

    #[test]
    fn is_skipped_matches_whole_segments_only() {
        // 逐段比较而不是 `contains`：`my_target_notes.rs` 不该因为名字里有
        // `target` 被跳过 —— 那会让一个真文件从搜索结果里**静默消失**。
        assert!(is_skipped("target/debug/a.rs"));
        assert!(is_skipped("node_modules/x/y.js"));
        assert!(is_skipped(".git/config"));
        assert!(!is_skipped("my_target_notes.rs"));
        assert!(!is_skipped("src/builder.rs"));
        assert!(!is_skipped("a.rs"));
        // 大小写：Windows 上 `Target/` 与 `target/` 是同一个目录。
        assert!(is_skipped("Target/debug/a.rs"));
    }

    #[test]
    fn a_hit_line_converts_to_a_zero_based_scroll_target() {
        // 「差一」只可能在 `line_index` 这一处错，所以它单独有一条测试。
        // 与 `app::PromptState::target_line` 的 `saturating_sub(1)` 是同一条算式。
        assert_eq!(line_index(1), 0);
        assert_eq!(line_index(120), 119);
        assert_eq!(line_index(u64::MAX), u64::MAX - 1);
        assert_eq!(line_index(0), 0, "0 是非法输入（行号 1 基），夹到第 1 行");
    }
}
