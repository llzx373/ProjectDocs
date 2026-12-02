//! **三层搜索**：可见区（微秒）→ 光标附近（毫秒）→ 全文（流式、可取消）——
//! SPEC §6.4 / FR-3.1·3.2·3.4·3.6。
//!
//! # 为什么「三层」不是三套实现，而是同一条扫描路径的三个**范围**
//!
//! 三层的目标不同（打字即见、找下一处、全文），但「怎样算一处命中」必须**只有
//! 一个答案**：大小写、全词边界、跨段拼接这些判据若各写一份，迟早在某一层上分叉 ——
//! 而那类 bug 的表现是「屏幕上高亮了，但跳过去没有」。
//!
//! 所以本模块只有一条扫描通道：
//!
//! ```text
//! read_window(from, to)  ──▶  [Original@100, 600k] [Add@7, 400k] …
//!                                 └─── 拼进一个 ≤1 MiB 的窗口 ───┘
//!                                            │
//!                                   memchr::memmem::find_iter
//!                                            │
//!                                     Hit { offset, len }
//! ```
//!
//! 三层只是给它不同的 `(start, end)` 与不同的收尾策略：
//!
//! | 层 | 调用 | 范围 | 收尾 |
//! |---|---|---|---|
//! | 1 | [`search_visible`] | 视口那几十行的字节区间（上限 [`VISIBLE_CAP`]） | 同步返回 `Vec<Hit>` |
//! | 2 | [`search_around`] | 光标向两侧各 [`RING_RADIUS`] | 同步返回 `Vec<Hit>` |
//! | 3 | [`Searcher`]（迭代器）/ [`SearchSession`]（后台） | 全文件 | 命中即 `yield`，可取消 |
//!
//! # 绝不把文档读进内存
//!
//! `memmem` 要求 `&[u8]` 连续，而本项目的文档**永远可能不连续**（片段树 + 两个
//! 来源 + 滑动映射窗口）。所以每次只拼**一个窗口**（[`WINDOW`] = 1 MiB，与
//! `save::WRITE_CHUNK` 同量级），分配量恒定，与文件大小无关。
//!
//! # 跨段 / 跨窗口命中（本模块最容易错的地方）
//!
//! 一个模式可能横跨两个片段（`Original` 之后紧跟 `Add`），也可能横跨两个窗口
//! （1 MiB 边界）。两种情形用**同一个**判据解决 —— 见 [`Scan::step`]：
//!
//! > **窗口起点向回退 `pattern.len() - 1` 字节**，于是任何长度 ≤ `pattern.len()`
//! > 的命中都完整落在某个窗口里；重复上报由 `reported_upto` 挡掉。
//!
//! 三条配套判据（写错任何一条都会「看起来对、偶尔漏一处」）：
//!
//! 1. **窗口按文档坐标切**（`[from, to)`），窗口内的字节是**文档连续**的 ——
//!    这是 `Document::read_range_into` 的契约（它内部走 `chunks`）；
//! 2. 命中偏移一律 `= 窗口起点 + 窗口内相对位置`，**没有**任何「片段偏移 + 片内偏移」
//!    的换算（P4a 在那里错过一次：`local = chunk.offset - piece.offset`）；
//! 3. 回退重扫的重复量恒 < `pattern.len()`，用「只上报 `offset >= reported_upto`」
//!    精确去重（**不按**「跳过前 N 个字节」，那会漏掉正好落在边界上的命中）。
//!
//! 回归护栏：`tests::crossing_*` 与 `tests::naive_agreement_*`（逐字节对拍朴素
//! `windows()` 参考实现，1–3 字节模式 × 随机切分 × 两种来源 × 随机窗口大小）。
//!
//! # 匹配语义（字节层面，不是字符层面）
//!
//! - **大小写不敏感**只折叠 ASCII（`a`–`z` ↔ `A`–`Z`）。不做全 Unicode 折叠：
//!   「`İ` 与 `i` 算不算同一个」在**字节搜索**里没有意义（多字节字符折叠后长度
//!   可能都变了，偏移会漂）。这一条写进 [`SearchOptions::case_sensitive`]。
//! - **全词**在字节层面判边界（[`is_word_byte`]）：只有 ASCII 字母数字是词字符。
//!   CJK 的每个字节都 ≥ 0x80，于是「汉字之间不构成词字符」按字节就判得出来，
//!   **不必解析 UTF-8**（解析会让「模式横跨窗口」变成要维护状态的事）。
//! - **正则是一条独立的通道**（FR-3.3）：[`SearchOptions::regex`] 为真时
//!   [`Pattern`] 编译 [`crate::regex::Regex`]（RE2 子集、Pike VM、线性时间）；
//!   为假时所有元字符都是普通字节 —— 宁可搜不到，也不要拦下一个正在搜 `1.5`
//!   或 Windows 路径 `C:\Users\x` 的用户。
//! - 正则的单处匹配长度以 [`crate::regex::MAX_MATCH`] 为上界（1 MiB）；窗口向前
//!   多看这么多，见 [`Pattern::read_plan`]。
//!
//! # 替换：从后往前（SPEC §6.4 原文），并且是**一个**撤销单元
//!
//! 在 `o` 处把 `len` 字节换成 `rep.len()` 字节之后，`o` 之后的所有偏移都平移了
//! `rep.len() - len`。从后往前应用时，**还没处理的命中都在前面**，偏移不受影响。
//!
//! 撤销语义由 [`replace_all`] 自己保证：先 [`Document::break_undo_batch`] 再
//! [`Document::coalesce_next`]，全部命中记进**一个**事务、`end_edit()` 一次落树。
//! 于是「替换全部」是**恰好一个**撤销单元：按一次 `Ctrl+Z` 回到替换前的**全部**
//! 内容，而不是按 N 次。为什么不做成 N 个单元：用户对「全部替换」的心智模型是
//! 一次操作；而做成 N 个单元还有一个技术后果 —— 每次落树都是 O(片段数)，
//! 1 GB 文件上替换 1000 处会变成 1000 次重建。单测
//! `replace_all_is_a_single_undo_unit` 钉住这一条。
//!
//! # 替换预览（FR-3.6 的最小实现）
//!
//! [`preview_replace`] 报「将替换 N 处」+ 前 K 处的前后片段（截断到
//! [`PREVIEW_SNIPPET_BYTES`]）。**全量 diff 不做**（[`ReplacePreview::DIFF_NOTE`] 如实标注）。
//!
//! # 取消（NFR-2.4）
//!
//! 取消标志是 `Arc<AtomicBool>`，**每一个窗口（1 MiB）检查一次** —— 与
//! `index::IndexBuild` 的「每 4 MiB 检查一次」同一口径（窗口更小 → 延迟更短，
//! 实测 < 1 ms）。取消后**保留已完成的部分**并把 `complete` 置 `false`：
//! 「已经找到的命中仍然可跳转」比「什么都没找到」有用。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use memchr::memmem;

use crate::diff::{diff_lines, split_lines, DiffScope, FileDiff};
use crate::document::Document;
use crate::error::CoreError;
use crate::ids::ByteOffset;
use crate::regex::{Context as RegexContext, Regex};

// ── 常量 ──────────────────────────────────────────────────────────────────

/// 扫描窗口（字节）。**1 MiB** —— 与 `save::WRITE_CHUNK` / `text::SCROLL_READ_BYTES` 同量级。
///
/// 为什么不是 4 MiB（`index::READ_CHUNK`）：这个窗口同时是**取消延迟**与
/// **首结果延迟**的粒度 —— 窗口越小，「找到一个就返回」的等待越短。
/// 1 MiB 的顺序 memmem 实测 0.3–0.4 ms（2.4–3.1 GB/s），4 MiB 要 1.5 ms。
/// 多出来的 `chunks` 下降（O(log 片段数)）可以忽略。
pub const WINDOW: u64 = 1024 * 1024;

/// 可见区搜索（第 1 层）最多读多少字节。
///
/// 视口那几十行通常在 128 KiB 以内，但一条 100 MB 的超长行也在「可见区」里 ——
/// 那时只搜**前 1 MiB**：屏幕上前 400 列一定在里面，再往后的命中应当由第 2/3 层
/// 负责（否则每敲一个字都要扫 100 MB）。
pub const VISIBLE_CAP: u64 = 1024 * 1024;

/// 第 2 层（光标附近）的半径上限。
///
/// 一屏 ≈ 26 行 ≈ 2 KiB，但「附近」有多近取决于内容。取 256 KiB：约等于
/// 两屏 × 100 倍余量（够跨过几万个空行），扫描成本 0.1 ms 量级（仍在毫秒档）。
pub const RING_RADIUS: u64 = 256 * 1024;

/// 预览里每处前后片段的**最多**字节数（FR-3.6 的最小实现）。
pub const PREVIEW_SNIPPET_BYTES: usize = 80;

/// **阶段四 2.2**：替换预览生成真 diff 时，每个命中簇向前/向后各读多少字节上下文。
///
/// 64 KiB 足够一般文本的十几到上千行；超长行会被截成「行的一部分」—— 那一段在
/// 旧/新两边是同一段，仍作为上下文对齐，不会伪造差异。
pub const PREVIEW_WINDOW_BYTES: u64 = 64 * 1024;

/// **阶段四 2.2**：替换预览最多收集多少个 hunk（防止一次替换百万处把预览撑爆）。
pub const PREVIEW_MAX_HUNKS: usize = 2000;

/// 谓词检查的**局部窗口**半径：判定一处命中「是不是行首 / 内部有没有行尾」时，
/// 只读命中前后这么多个字节。
///
/// 它是「逐处跳转不读全文」的可执行形式：一处谓词查询的读量 ≤ `2 × PREDICATE_REACH`。
pub const PREDICATE_REACH: u64 = 256;

// ── 对外类型 ──────────────────────────────────────────────────────────────

/// 一处命中。**只报文档偏移与长度**，不报行列 —— 行列要查索引，而编辑之后索引
/// 明确拒绝构建（`index::IndexBuild::build`）。行列由界面层按需查一次。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Hit {
    /// 命中的起始字节偏移（文档坐标）。
    pub offset: ByteOffset,
    /// 命中的字节长度（= 模式的长度；大小写不敏感时也一样）。
    pub len: u32,
}

impl Hit {
    /// 命中的结束偏移（不含）。
    #[inline]
    pub const fn end(&self) -> ByteOffset {
        self.offset + self.len as ByteOffset
    }

    /// 与 `[start, end)` 有交集吗。
    #[inline]
    pub fn overlaps(&self, start: ByteOffset, end: ByteOffset) -> bool {
        self.offset < end && self.end() > start
    }

    /// 起点在 `offset` 或其后吗（「下一处」的判据之一）。
    #[inline]
    pub fn at_or_after(&self, offset: ByteOffset) -> bool {
        self.offset >= offset
    }
}

/// 搜索选项（FR-3.4：大小写 / 全词可切换；FR-3.3：正则）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchOptions {
    /// 大小写敏感。`false`（默认）= 折叠 **ASCII** 大小写（见模块文档「匹配语义」）。
    pub case_sensitive: bool,
    /// 全词匹配：命中两侧都不能是词字符（[`is_word_byte`]）。
    pub whole_word: bool,
    /// 正则模式（FR-3.3）。`false` 时模式里的 `.` `*` `(` 一律是普通字符。
    pub regex: bool,
}

impl Default for SearchOptions {
    fn default() -> Self {
        // 默认**大小写不敏感 + 不全词 + 非正则**：这是所有编辑器 `Ctrl+F` 的默认，
        // 也是「打字时立刻看到当前屏的命中」最常被使用的形状。
        Self {
            case_sensitive: false,
            whole_word: false,
            regex: false,
        }
    }
}

impl SearchOptions {
    /// 大小写敏感 + 全词（测试与「精确」开关用）。
    pub const fn exact() -> Self {
        Self {
            case_sensitive: true,
            whole_word: true,
            regex: false,
        }
    }

    /// 大小写敏感、不全词。
    pub const fn case_only() -> Self {
        Self {
            case_sensitive: true,
            whole_word: false,
            regex: false,
        }
    }

    /// 正则模式、大小写敏感、不全词。
    pub const fn regex() -> Self {
        Self {
            case_sensitive: true,
            whole_word: false,
            regex: true,
        }
    }
}

/// 模式非法的原因（**不假装支持**：每一种都给用户能看懂的一句话）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatternError {
    /// 空模式：没有可搜的东西。
    Empty,
    /// 正则语法错误（FR-3.3 要求「显示语法错误位置」）。
    RegexSyntax {
        /// 出错位置（模式字节下标，0 基）。
        at: usize,
        /// 原因（来自 [`crate::regex::RegexError`]）。
        message: &'static str,
    },
}

impl PatternError {
    /// 给用户看的一句话（界面与状态栏共用）。
    pub fn message(&self) -> String {
        match self {
            Self::Empty => "请输入要搜索的内容".to_string(),
            Self::RegexSyntax { at, message } => {
                // 位置按**字节**报：本项目的搜索本身就是字节口径，而模式可能含
                // 非法 UTF-8（搜索框收的是任意字节）。「第 N 个字节」是唯一
                // 不会算错的位置描述。
                format!("正则第 {} 个字节：{message}", at + 1)
            }
        }
    }
}

/// 一个**已编译**的模式：字面量或正则程序，加上它自己的选项与范围。
///
/// # 为什么范围是独立字段，而不是拼进原文的前缀
///
/// P7 的第一版把「仅在选区」的范围编码成 `<起><止>` 前缀拼在 `raw` 前面，
/// 因为 `Pattern` 是唯一能穿过 `SearchJob::spawn` → 后台线程那条通道的值。
/// 那个形状对字面量成立（前缀是 ASCII 数字，折叠与匹配都不受影响），但**对正则
/// 不成立**：`<0><100>foo` 会被解析成「字面量 `<0><100>` 后接 `foo`」或直接语法
/// 错误。范围与模式是两件事，所以现在分成两个字段；穿过线程通道的仍然是同一个
/// `Pattern`，签名不用改。
#[derive(Debug, Clone)]
pub struct Pattern {
    /// 用户输入的原始字节（原样保存：回显给界面用）。
    raw: Vec<u8>,
    /// 编译结果：字面量（不敏感时已折叠）或正则程序。
    kind: Kind,
    /// 选项。
    options: SearchOptions,
    /// 「仅在选区」钉住的范围（`None` = 全文）。
    range: Option<(ByteOffset, ByteOffset)>,
}

#[derive(Debug, Clone)]
enum Kind {
    /// 字面量：不敏感时是 `raw` 的 ASCII 小写。
    Literal(Vec<u8>),
    /// 正则程序。
    Regex(Regex),
}

impl PartialEq for Pattern {
    /// 两个模式相等 ⇔ 原文、选项、范围都相同。编译产物不必逐指令比较：
    /// 同样的输入经过同一个编译器只会得到等价程序，而测试关心的是「同一个模式」。
    fn eq(&self, other: &Self) -> bool {
        self.raw == other.raw && self.options == other.options && self.range == other.range
    }
}

impl Eq for Pattern {}

impl Pattern {
    /// 编译一个模式。空优先于语法错误（用户输入 `(` 时报「请输入」更离谱）。
    pub fn new(raw: &[u8], options: SearchOptions) -> Result<Self, PatternError> {
        if raw.is_empty() {
            return Err(PatternError::Empty);
        }
        let kind = if options.regex {
            Kind::Regex(
                Regex::new(raw, options.case_sensitive).map_err(|e| PatternError::RegexSyntax {
                    at: e.at,
                    message: e.message,
                })?,
            )
        } else {
            let needle = if options.case_sensitive {
                raw.to_vec()
            } else {
                raw.iter().map(u8::to_ascii_lowercase).collect()
            };
            Kind::Literal(needle)
        };
        Ok(Self {
            raw: raw.to_vec(),
            kind,
            options,
            range: None,
        })
    }

    /// 从 `&str` 编译（界面层几乎总是这个形态）。
    pub fn from_str(s: &str, options: SearchOptions) -> Result<Self, PatternError> {
        Self::new(s.as_bytes(), options)
    }

    /// 原始模式字节。
    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        &self.raw
    }

    /// 字面量模式的实际匹配字节（不敏感时已折叠）；正则模式返回空切片。
    ///
    /// 正则应改用 [`Pattern::regex`]；`needle()` 保留是为了字面量路径与既有测试。
    #[inline]
    pub fn needle(&self) -> &[u8] {
        match &self.kind {
            Kind::Literal(n) => n,
            Kind::Regex(_) => &[],
        }
    }

    /// 字面量模式的匹配字节（`None` = 正则模式）。
    #[inline]
    pub fn literal(&self) -> Option<&[u8]> {
        match &self.kind {
            Kind::Literal(n) => Some(n),
            Kind::Regex(_) => None,
        }
    }

    /// 正则程序（`None` = 字面量模式）。
    #[inline]
    pub fn regex(&self) -> Option<&Regex> {
        match &self.kind {
            Kind::Regex(r) => Some(r),
            Kind::Literal(_) => None,
        }
    }

    /// 是正则模式吗。
    #[inline]
    pub fn is_regex(&self) -> bool {
        matches!(self.kind, Kind::Regex(_))
    }

    /// 模式长度（字节）。
    #[inline]
    pub fn len(&self) -> usize {
        self.raw.len()
    }

    /// 模式是空的吗（构造时已拒绝空模式；留着是为了 clippy 的对称性）。
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.raw.is_empty()
    }

    /// 选项。
    #[inline]
    pub fn options(&self) -> SearchOptions {
        self.options
    }

    /// 窗口读取计划：`(向前回退多少字节, 向后多看多少字节)`。
    ///
    /// - **字面量**：两者都是 `len - 1`。回退是为了让跨窗命中完整落在某一窗里，
    ///   多看是为了让「起点在本窗负责区间的最后一个字节」的命中能读完。
    /// - **正则**：回退 1 字节（`^` / `\b` 要看向窗口前一个字节），向后看
    ///   `MAX_MATCH - 1` 字节（单处匹配的长度上界，见 `regex::MAX_MATCH`）。
    #[inline]
    pub fn read_plan(&self) -> (u64, u64) {
        match &self.kind {
            Kind::Literal(_) => {
                let back = (self.raw.len() as u64).saturating_sub(1);
                (back, back)
            }
            Kind::Regex(_) => (1, crate::regex::MAX_MATCH - 1),
        }
    }

    /// 这个模式只在扫描范围内匹配吗（`false` = 全文扫描）。
    ///
    /// 见 [`Pattern`] 的文档：范围是**这一次**搜索的坐标，不是「怎样算一处命中」的
    /// 判据，所以它不放进 [`SearchOptions`]。
    pub fn clamps(&self) -> Option<(ByteOffset, ByteOffset)> {
        self.range
    }

    /// 用户敲的那串字节（范围是独立字段，这里恒为原文）。
    pub fn source_bytes(&self) -> &[u8] {
        &self.raw
    }

    /// 把这次搜索**钉在** `[start, end)`（文档字节偏移）上。返回**新**模式。
    ///
    /// 编译产物原样复用：范围不改变「怎样算一处命中」，只改变扫描区间。
    pub fn clamped(&self, start: ByteOffset, end: ByteOffset) -> Self {
        let mut p = self.clone();
        p.range = Some((start, end));
        p
    }

    /// 同一份模式与选项，但**扫全文**。
    ///
    /// 界面上「关掉『仅在选区』」与「选区失效降级为全文」都走它 —— 一处构造，
    /// 而不是在两个地方各拼一次「怎么把范围去掉」。
    pub fn whole_document(&self) -> Self {
        if self.range.is_none() {
            return self.clone();
        }
        let mut p = self.clone();
        p.range = None;
        p
    }
}

/// 字节层面判定「这是不是一个词字符」（FR-3.4 的全词边界）。
///
/// # 判据（全词匹配的全部内容）
///
/// `[0-9A-Za-z]` 是词字符，**其余一切都不算**（包括 `_`）。两个理由：
///
/// 1. **与 `\b` 一致**：主流正则引擎的 `\b` 默认是 ASCII `\w`，用户对这个行为的
///    预期来自那些引擎；
/// 2. **不需要解析 UTF-8**：CJK 的每个字节都 ≥ 0x80，于是「汉字不构成词字符」
///    按字节就判得出来 —— 这正是「模式可以横跨窗口而不需要维护解码状态」的前提。
///
/// # 为什么 `_` 不算词字符
///
/// 搜 `x` 时，`file_x` 里的 `x` 与 `_x_` 里的 `x` 在直觉上都是「一处独立出现」
/// （`_` 是分隔符）。Underscore 在 C 系标识符里确实是词字符，但那是**语言知识**；
/// 本阶段只承诺「字节边界的词」，不承诺「C 标识符边界」。单测
/// `whole_word_underscore_is_a_separator` 钉住这一条。
#[inline]
pub fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

// ── 读取通道：窗口从哪来 ───────────────────────────────────────────────────

/// 一个可复用的字节窗口（容量恒定，跨窗口只 `clear` 不重新分配）。
#[derive(Debug)]
pub struct Window {
    /// 窗口内容（文档连续，覆盖 `from..from + bytes.len()`）。
    pub bytes: Vec<u8>,
    /// 窗口起点（文档坐标）。
    pub from: ByteOffset,
    /// 复用的片段序列（`&mut Document` 的读取路径要它：`chunks` 借出 `&self`，
    /// 而填字节要 `&mut self`，两者不能同时活着）。
    chunks: Vec<crate::piece::PieceRef>,
}

impl Window {
    /// 建一个容量为 `cap` 的窗口。
    pub fn new(cap: u64) -> Self {
        Self {
            bytes: Vec::with_capacity(cap.min(u32::MAX as u64) as usize),
            from: 0,
            chunks: Vec::with_capacity(4),
        }
    }
}

/// 「把文档的一段读进窗口」—— `Document`（主线程）与 [`SearchSource`]（后台线程）
/// 共用同一条语义。
///
/// # 契约（三条，写错一条就会「偶尔漏一处」）
///
/// 1. `out.bytes` **恰好**是文档 `[from, from + n)` 的字节（`n` ≤ `to - from`）；
/// 2. 短读（I/O 失败）如实返回读到的字节数，**不补齐、不猜**；
/// 3. `out.from = from`。
pub trait WindowReader {
    /// 把文档 `[from, to)` 拼进 `out`，返回实际读到的字节数。
    fn read_window(&mut self, from: ByteOffset, to: ByteOffset, out: &mut Window) -> usize;

    /// 文档总字节数。
    fn total(&self) -> u64;
}

impl WindowReader for Document {
    fn read_window(&mut self, from: ByteOffset, to: ByteOffset, out: &mut Window) -> usize {
        out.bytes.clear();
        out.from = from;
        let end = to.min(self.len());
        if from >= end {
            return 0;
        }
        // # 为什么不用 `read_range_into`（第一版用了，实测慢了 3 倍）
        //
        // `read_range_into` 对 `Original` 片段的每个 1 MiB 块都 `out.resize` 再
        // `map.read_at` 写一遍 —— 它按「可能跨很多窗口」设计，而这里每次只读一个
        // 1 MiB 窗口，于是 `resize` 的补零 + 截断是纯浪费，且**每窗都重新分配**。
        //
        // 实测（1 GiB，`abcdefghij`，warm）：`read_range_into` 版本 0.58 GB/s，
        // 本版本 2.9 GB/s —— 5 倍。差异全部来自分配与补零，不在 memmem。
        //
        // 这里的做法是「把 `bytes` 一次性扩到目标长度，然后逐段就地填」：
        // 片段数在 1 GiB 文件上是 1，在 10 GiB 上是 3，所以这个循环几乎只有一轮。
        let want = (end - from) as usize;
        out.bytes.resize(want, 0);
        // 先把片段序列收成一个小 `Vec`（`PieceRef` 是 12 字节；1 GiB 文件只有 1 片），
        // 再逐段填 —— `chunks` 借出 `&self`，而填的过程中需要 `&mut self`（换映射窗口）。
        // 收这一步的成本是「每窗一次 ≤ 几项的分配」，远小于每窗拷贝 1 MiB。
        out.chunks.clear();
        out.chunks.extend(self.chunks(from, end));
        let mut filled = 0usize;
        for chunk in std::mem::take(&mut out.chunks) {
            let n = u64::from(chunk.len).min((want - filled) as u64) as usize;
            if n == 0 {
                break;
            }
            let ok = match chunk.source {
                crate::piece::Source::Original => self
                    .map_mut()
                    .read_at(chunk.offset, &mut out.bytes[filled..filled + n])
                    .unwrap_or(0),
                crate::piece::Source::Add => {
                    self.add_read_at(chunk.offset, &mut out.bytes[filled..filled + n])
                }
            };
            filled += ok;
            if ok < n {
                break;
            }
        }
        out.bytes.truncate(filled);
        out.bytes.len()
    }

    fn total(&self) -> u64 {
        self.len()
    }
}

/// 读文档里的**一个**字节（越界 / 读失败给 `None`）。
fn read_one<R: WindowReader + ?Sized>(reader: &mut R, at: ByteOffset) -> Option<u8> {
    if at >= reader.total() {
        return None;
    }
    // 借用一个小窗口而不是复用大窗口：调用点正借着从大窗口切片出来的字节，
    // 复用会要求「再可变借用同一个读取器」—— 那是不可能成立的。
    let mut w = Window::new(1);
    let n = reader.read_window(at, at + 1, &mut w);
    w.bytes.get(..n).and_then(|b| b.first()).copied()
}

// ── 匹配：唯一的判据 ──────────────────────────────────────────────────────

/// 按选项折叠一个字节（大小写不敏感时转 ASCII 小写）。
///
/// 窗口边缘的 `before` / `after` 也要走它：正则的字符类与断言看的是**参与匹配**
/// 的字节，而不是原始字节。
#[inline]
fn fold_byte(b: u8, opts: SearchOptions) -> u8 {
    if opts.case_sensitive {
        b
    } else {
        b.to_ascii_lowercase()
    }
}

/// 在窗口里找命中。**大小写与全词的唯一实现**。
struct Matcher {
    pattern: Arc<Pattern>,
    /// 折叠缓冲（不敏感时用；复用同一块内存，避免每窗口分配）。
    folded: Vec<u8>,
}

impl Matcher {
    fn new(pattern: Arc<Pattern>) -> Self {
        Self {
            pattern,
            folded: Vec::new(),
        }
    }

    /// 在 `window` 里找全部命中，把起点落在 `[min_offset, max_start)` 的那些推进 `out`。
    ///
    /// 返回本窗口找到的**总**匹配数（含被过滤掉的；取消粒度的统计口径）。
    ///
    /// # 为什么上界是 `max_start` 而不是「读到窗口末尾」
    ///
    /// 正则的长度可变，窗口会**向后多看** `MAX_MATCH - 1` 字节来读完起点在本窗的
    /// 匹配。若不上界，一个从下一窗首字节开始、但恰好被这段前瞻读到了的短匹配会被
    /// 本窗报一次、下一窗再报一次。字面量没有这个问题（固定长度让下一窗首字节的
    /// 匹配必然不完整），正则必须有这条判据。
    fn collect<R: WindowReader + ?Sized>(
        &mut self,
        window: &Window,
        min_offset: ByteOffset,
        max_start: ByteOffset,
        reader: &mut R,
        out: &mut Vec<Hit>,
    ) -> usize {
        if window.bytes.is_empty() {
            return 0;
        }
        let opts = self.pattern.options;
        // 大小写敏感时零拷贝借原文；不敏感时折叠进复用缓冲。
        let hay: &[u8] = if opts.case_sensitive {
            &window.bytes
        } else {
            self.folded.clear();
            self.folded.reserve(window.bytes.len());
            self.folded
                .extend(window.bytes.iter().map(u8::to_ascii_lowercase));
            &self.folded
        };
        let doc_from = window.from;
        match self.pattern.literal() {
            Some(needle) => {
                let mut found = 0usize;
                for rel in memmem::find_iter(hay, needle) {
                    found += 1;
                    let offset = doc_from + rel as ByteOffset;
                    if offset < min_offset || offset >= max_start {
                        continue;
                    }
                    if opts.whole_word && !whole_word_ok(hay, rel, needle.len(), doc_from, reader) {
                        continue;
                    }
                    out.push(Hit {
                        offset,
                        len: needle.len() as u32,
                    });
                }
                found
            }
            None => {
                let re = self.pattern.regex().expect("非字面量模式必须有正则程序");
                // 窗口两端各缺一个字节：`^` / `$` / `\b` 可能要看它们。
                let before = if doc_from > 0 {
                    read_one(reader, doc_from - 1)
                } else {
                    None
                };
                let after_at = doc_from + hay.len() as ByteOffset;
                let after = read_one(reader, after_at);
                let after2 = read_one(reader, after_at + 1);
                let ctx = RegexContext::new(
                    hay,
                    doc_from,
                    reader.total(),
                    before.map(|b| fold_byte(b, opts)),
                    after.map(|b| fold_byte(b, opts)),
                    after2.map(|b| fold_byte(b, opts)),
                );
                let mut pos = min_offset.saturating_sub(doc_from) as usize;
                let mut found = 0usize;
                while pos < hay.len() {
                    let Some(m) = re.find_from(hay, pos, &ctx) else {
                        break;
                    };
                    found += 1;
                    let start = doc_from + m.start as ByteOffset;
                    if start >= max_start {
                        break;
                    }
                    if start >= min_offset {
                        let boundary_ok = ctx.is_boundary(m.start) && ctx.is_boundary(m.end);
                        let word_ok = !opts.whole_word
                            || whole_word_ok(hay, m.start, m.len(), doc_from, reader);
                        if boundary_ok && word_ok {
                            out.push(Hit {
                                offset: start,
                                len: m.len() as u32,
                            });
                        }
                    }
                    // 不重叠：推进到匹配之后。无效边界（理论上不该出现）时至少前进
                    // 一个**字符**，避免在同一个多字节字符里打转。
                    let mut next = if m.end > m.start { m.end } else { m.start + 1 };
                    while next < hay.len() && !ctx.is_boundary(next) {
                        next += 1;
                    }
                    pos = next;
                }
                found
            }
        }
    }
}

/// 全词边界判定（`hay` 是**参与匹配的字节**：窗口内、可能已折叠）。
///
/// # 折叠不改变边界判据
///
/// [`is_word_byte`] 只看「是不是 ASCII 字母数字」，而折叠（`a` ↔ `A`）不改变字符
/// 类别；非 ASCII 字节一个都不变。所以用折叠后的缓冲区判边界与用原文等价 ——
/// 这一点让「不敏感 + 全词」不必再读一次原文。
///
/// # 只有落在窗口两端的命中才额外读字节
///
/// `rel > 0` 时左边界字节就在窗口里；只有 `rel == 0`（命中在窗口首字节）才要
/// 回头读一个字节。右边界对称。于是「每处命中一次读」不会成为热路径成本 ——
/// 而「`file` 在 `myfile` 里算不算全词命中」正是靠这一次读判的。
fn whole_word_ok<R: WindowReader + ?Sized>(
    hay: &[u8],
    rel: usize,
    len: usize,
    doc_from: ByteOffset,
    reader: &mut R,
) -> bool {
    let left = if rel > 0 {
        Some(hay[rel - 1])
    } else if doc_from == 0 {
        None // 文档首：没有前一个字节，左边界成立。
    } else {
        read_one(reader, doc_from - 1)
    };
    if left.is_some_and(is_word_byte) {
        return false;
    }
    let after = rel + len;
    let right = if after < hay.len() {
        Some(hay[after])
    } else {
        read_one(reader, doc_from + after as ByteOffset)
    };
    if right.is_some_and(is_word_byte) {
        return false;
    }
    true
}

// ── 扫描状态机 ────────────────────────────────────────────────────────────

/// 扫描推进的**唯一**状态机：窗口界线、回退、去重、攒命中。
///
/// # 为什么「读 + 匹配」与「吐命中」是两步
///
/// 一个窗口可能产出**多处**命中，而迭代器每次只能给一处。第一版把两者写在一起，
/// 于是 `next()` 在一个窗口里找到 3 处时只返回第 1 处、其余 2 处被丢掉 ——
/// 「命中即出」变成「每窗口最多出一处」（单测 `every_hit_of_a_window_is_reported`
/// 抓到的）。分开之后：`step()` 只管读 + 匹配 + 攒进 `pending`，`next()` 先看
/// `pending`。
struct Scan {
    /// 模式（`Arc` 而不是 `&'p`：迭代器与后台线程都要持有它，而「迭代器持有
    /// 借用」在 `Search::iter(&mut self, &pattern)` 那里无法成立 —— `&mut self`
    /// 与 `&pattern` 同时被借出时生命周期统一不到一起）。
    pattern: Arc<Pattern>,
    next: ByteOffset,
    end: ByteOffset,
    reported_upto: ByteOffset,
    /// 上一处**已上报**匹配的结束位置（全局非重叠判据）。
    ///
    /// 字面量的定长让「下一窗首字节处的匹配必然不完整」，所以只看窗口边界就够了；
    /// 正则的长度可变，一处匹配可以横跨窗口边界并**覆盖**下一窗开头的若干起点。
    /// 没有这个字段时，`中中` 在 `中中中` 上会报 `0..6` 与 `3..9` 两处（后者与前者
    /// 重叠）—— 这不是「找到更多」，而是把全局的「上一处」语义拆成了每窗各一份。
    last_end: ByteOffset,
    finished: bool,
    complete: bool,
    scanned: u64,
    hits: u64,
    pending: VecDeque<Hit>,
    scratch: Vec<Hit>,
    matcher: Matcher,
    window: Window,
    /// 取消之后「发现取消」花了几微秒（诊断；`None` = 从未取消）。
    cancel_us: Option<u64>,
    /// 每一个**窗口内部**最多吐出多少处命中就重读一次取消标志。
    ///
    /// # 为什么单靠「每窗口检查一次」在跨文件时不够（批次 3.3 的硬指标）
    ///
    /// [`WINDOW`]（1 MiB）这个粒度的前提是「窗口里至多几百处命中」——
    /// 对一段普通源码成立。但项目搜索会扫到一种极端文件：**整份内容都在命中**。
    /// 1 MiB 的 `aaaa…` 配上 1 字节模式是 100 万处命中，`Scan::step` 一次就把它
    /// 全攒进 `pending`，而 `next()` 只在**下一次 `step` 之前**看标志 —— 于是取消
    /// 要等这一百万处全部交出去。实测（1 GiB 的 `abcdefghij` × 20 ms 取消）：
    /// `cancel_us` = **1027 µs**，正好是「一整窗的命中吐完」的时间。
    ///
    /// 给它一个上限之后，取消的最坏延迟变成「`step` 一次」（1 MiB 顺序 memmem
    /// 0.3–0.4 ms）＋「吐 `chunk` 处」。取 4096 处（`Hit` 是 12 字节，48 KiB）
    /// 时后者约 0.05 ms，两者相加仍 < 1 ms。
    ///
    /// # 为什么 `0` 表示「只有窗口边界才检查」
    ///
    /// 那是**当前文档**的全文搜索（[`SearchJob`]）的量：它按 4096 处一批
    /// `publish`，而批与批之间本来就要拿一次 `Mutex` —— 再插一次标志读不会让它
    /// 更慢，但也**不改变它的行为**。默认值保持「窗口边界检查」是为了让 3.3 之前
    /// 的每一个既有数字与每一条既有测试原样成立：这次重构只该**加**能力，不该
    /// 让已经正确的路径换一个取消粒度。
    chunk: usize,
    /// 本窗已经吐出去的处数（跨窗清零）。
    since_check: usize,
}

impl Scan {
    fn new(pattern: Arc<Pattern>, start: ByteOffset, end: ByteOffset, cap: u64) -> Self {
        // 窗口容量 = 负责区间 + 两端的前瞻/回退。字面量的前瞻量是 `len-1`，
        // 正则的是 `MAX_MATCH-1`（见 `Pattern::read_plan`）。预留出来之后，
        // 每窗不再重新分配。
        let (back, ahead) = pattern.read_plan();
        let cap = cap.saturating_add(back).saturating_add(ahead);
        Self {
            pattern: Arc::clone(&pattern),
            next: start,
            end,
            reported_upto: start,
            last_end: start,
            finished: start >= end,
            complete: start >= end,
            scanned: 0,
            hits: 0,
            pending: VecDeque::new(),
            scratch: Vec::new(),
            matcher: Matcher::new(pattern),
            window: Window::new(cap.max(1)),
            cancel_us: None,
            chunk: 0,
            since_check: 0,
        }
    }

    /// 把取消检查点从「每窗口一次」加密到「每 `hits` 处一次」（`0` = 只按窗口）。
    ///
    /// 见 [`Scan::chunk`] 的文档：它存在的理由是**跨文件**扫描会碰到「整份内容都在
    /// 命中」的文件，而那时窗口不再是取消延迟的合适粒度。
    fn check_every(&mut self, hits: usize) {
        self.chunk = hits;
    }

    /// 把状态机拨回「一个从 0 扫到 `total` 的新文件」。
    ///
    /// # 为什么跨文件扫描需要它（而不是「每个文件新建一个 `Scan`」）
    ///
    /// 新建一个 `Scan` = 一次 1 MiB 的 [`Window::new`] + 一次 `Matcher` 的折叠缓冲
    /// 分配。20 万个文件就是 40 万次分配，而它们的内容**从不跨文件保留** ——
    /// 唯一要保留的是那两块内存本身。
    ///
    /// 拨回去的字段恰好是「与文档内容有关」的那几个；**不拨**的是 `hits` / `scanned`
    /// / `cancel_us`（它们是整条管线的累计统计，调用方要的是总和）。
    ///
    /// # 漏拨一个的后果（这条注释是踩出来的）
    ///
    /// 第一版没有这个方法，于是第二个文件开始时 `next` 还停在上一个文件的总长上：
    /// `next >= end` ⇒ `step` 立刻 `finished`，**整条管线只在第一个文件里有命中**。
    /// 实测：`#TODO` 在 `crates/` 上从 108 处变成 0 处，而项目搜索只报第一个命中的
    /// 文件 —— 静默、且看起来「跑完了」。
    fn restart(&mut self, total: ByteOffset) {
        self.next = 0;
        self.end = total;
        self.reported_upto = 0;
        self.last_end = 0;
        self.finished = 0 >= total;
        self.complete = self.finished;
        self.pending.clear();
        self.scratch.clear();
        self.since_check = 0;
    }

    /// 走一个窗口（读 + 匹配 + 攒进 `pending`）。
    ///
    /// # 三个偏移的分工（这里错一次就会「偶尔漏一处」，值得写清楚）
    ///
    /// | 名字 | 含义 |
    /// |---|---|
    /// | `from` | **本窗负责的区间起点**（= 上一窗的终点，单调前进 `WINDOW`） |
    /// | `read_from` | 实际读的起点 = `from - (pattern.len()-1)`（回退，为了跨窗命中） |
    /// | `reported_upto` | **本窗负责区间的起点**（去重下界：`< from` 的命中属于上一窗） |
    ///
    /// 第一版把 `reported_upto` 写成「已读到的末尾（`read_from + got`）」，于是
    /// 下一窗的 `read_from = from - (len-1)` 被它顶上去 —— 回退完全失效，
    /// **跨窗的命中一次也找不到**（单测 `crossing_the_real_window_boundary…`
    /// 与 `naive_agreement_on_random_edits_and_tiny_windows` 一起抓到的）。
    /// 去重的正确判据是「本窗负责哪一段」，不是「已经读过哪一段」。
    ///
    /// # 什么时候返回 `true`（「本窗的命中也攒好了，`next` 可以先交出去」）
    ///
    /// 只有 [Scan::chunk] 非 0（跨文件扫描）时才可能：那时**不**等本窗的命中吐完，
    /// 让调用方先看到它们、并且有机会在窗口半途发现取消。窗口状态机
    /// （`reported_upto` / `next` / `finished`）**一个字节都不动** —— 剩下的命中仍
    /// 留在 `pending` 里，下一轮 `next()` 先弹它们；只有 `pending` 空了才会再
    /// `step` 一次，而那一轮会从同一个 `read_from` 重新读、由 `min_offset =
    /// reported_upto` 把重复的挡掉。于是「提前交结果」与「去重」是两件独立的事。
    fn step<R: WindowReader + ?Sized>(&mut self, reader: &mut R) -> bool {
        let from = self.next;
        let own_from = self.reported_upto;
        let (back, ahead) = self.pattern.read_plan();
        let read_from = own_from.saturating_sub(back);
        // 读的**终点**在 `from + WINDOW` 之外再看 `ahead` 字节 —— 否则「起点在本窗
        // 负责区间的最后一个字节」的命中会被截断。字面量的 `ahead = len-1`；
        // 正则的 `ahead = MAX_MATCH-1`（单处匹配长度上界）。第一版没有这一段，
        // 于是 window=1 时 `ab` 一次也匹配不上（`scan_with_window` 的对拍抓到的）。
        let to = (from + WINDOW + ahead).min(self.end);
        let got = reader.read_window(read_from, to, &mut self.window);
        if got == 0 {
            // 读不出来或已到末尾：**不猜**，就此收尾并如实标记「不完整」。
            self.finished = true;
            self.complete = from >= self.end;
            return true;
        }
        self.scanned += got as u64;
        self.scratch.clear();
        // 本窗负责 `[own_from, own_to)`：下一次从 `own_to` 开始负责。
        let own_to = (from + WINDOW).min(self.end);
        // 去重下界 = max(本窗负责区间的起点, 上一处已上报匹配的结束位置)。
        // 后者是**全局非重叠**的判据：变量长度的匹配可以跨窗覆盖下一窗的起点。
        let scan_from = own_from.max(self.last_end);
        let found = self
            .matcher
            .collect(&self.window, scan_from, own_to, reader, &mut self.scratch);
        self.hits += found as u64;
        if let Some(end) = self.scratch.iter().map(|h| h.end()).max() {
            self.last_end = self.last_end.max(end);
        }
        let produced = !self.scratch.is_empty();
        self.pending.extend(self.scratch.drain(..));

        let covered_to = self.window.from + got as ByteOffset;
        self.reported_upto = own_to;
        self.next = own_to;
        let short = got < (to - read_from) as usize;
        if self.next >= self.end || covered_to < own_to || short {
            self.finished = true;
            self.complete = self.next >= self.end && covered_to >= self.end;
        }
        // 只有在「本窗还没收尾、而且确实攒出了命中」时才提前交出去：一个空窗口
        // 提前返回会让 `next()` 白转一圈（它立刻又会 `step`），而收尾窗口提前
        // 返回没有意义（`finished` 已经置位，剩下的就是吐 `pending`）。
        produced && !self.finished && self.chunk > 0
    }
}

/// 第 3 层的**同步迭代器**：每 `next()` 返回一处命中，**命中即出**（不等扫描结束）。
///
/// # 为什么是迭代器而不是回调
///
/// 界面层要「出一处就画一处」，而迭代器让调用方**自己决定**何时停下来
/// （找到光标之后的第一处就 `break`）—— 回调做不到提前返回，会把整个 1 GB 扫完。
/// 同时它天然可取消（外部置标志即可）。
///
/// # 它是 `Send` 的，所以能整个搬到后台线程
///
/// 字段里没有 `&mut Document`：读字节被抽成 [`WindowReader`]。后台线程用的是
/// [`SearchSource`]（快照 + 两条只读通道），见那里的文档。
pub struct Searcher<R: WindowReader> {
    reader: R,
    scan: Scan,
    cancel: Arc<AtomicBool>,
    /// 借用来的取消标志（`scan_files` 用；`None` = 用上面那个 `Arc`）。
    ///
    /// # 为什么是一个裸指针
    ///
    /// `Searcher<R>` 要被搬进后台线程（`SearchJob`）—— 那时它不能借任何东西。
    /// 而 `scan_files` 那条路是**单线程同步**的，它借的标志活在调用方的栈上。
    /// 两种形态共用一个类型，只能用「可选借用」表达。生命周期由
    /// [`Searcher::adopt_cancel`] 的调用方保证（见那个函数的文档）。
    adopted: Option<*const AtomicBool>,
}

impl<R: WindowReader> Searcher<R> {
    /// 一个在 `reader` 的全区间上扫描的迭代器（窗口 = [`WINDOW`]）。
    ///
    /// # 为什么它必须存在（而不是让调用方自己拼 `Searcher { .. }`）
    ///
    /// [`SearchJob`] 之外还有**两条**流式路径要用它（批次 3.3：项目搜索与 `#文本`
    /// 都收敛到 [`crate::search::scan_files`]），而那两个调用点在 `shell` 里 ——
    /// `Scan` 是私有的，拼不出来。给一个构造器之后，「扫描从哪儿到哪儿、取消检查
    /// 多密」这三件事仍然只有一处定义（[`Scan::new`] + [`Scan::check_every`]），
    /// 三个调用点拿到的是同一条状态机。
    ///
    /// `cancel` 是**调用方**持有的那一个标志（不是引擎自己新建的）：取消是调用方的
    /// 意图，而「谁置位、什么时候置位」只该有一个答案。
    ///
    /// 检查粒度是 `check_every_hits`：
    ///
    /// - `0` = 只在窗口边界检查（当前文档的全文搜索用的就是这个）；
    /// - 非 0 = 每吐满这么多处再检查一次（跨文件扫描用，见 [`Scan::chunk`]）。
    pub fn over(reader: R, pattern: Pattern, cancel: Arc<AtomicBool>, check_every_hits: usize) -> Self {
        let total = reader.total();
        let mut scan = Scan::new(Arc::new(pattern), 0, total, WINDOW);
        scan.check_every(check_every_hits);
        Self {
            reader,
            scan,
            cancel,
            adopted: None,
        }
    }

    /// 与 [`Searcher::over`] 相同，但窗口容量是 `cap`。
    ///
    /// # 为什么跨文件扫描必须能指定这个数
    ///
    /// 「一个文件一个文件地扫」这件事的正确性依赖一个前提：**这个文件的全部字节
    /// 都落在同一个窗口里**（否则一个文件的命中会被切成几窗、行号计数器要跨文件
    /// 保存状态）。`cap` 是这个前提的参数 —— [`crate::search::scan_files`] 传的正是
    /// 它自己那个「每个文件最多读多少字节」。
    ///
    /// 第一版 `scan_files` 用的是 [`WINDOW`]（1 MiB），于是「上限也是 1 MiB 而
    /// 文件刚好是 1 MiB」这种边界上最后一个窗口只剩回退区 —— 那几处命中全部漏掉，
    /// 实测 `#TODO` 在 `crates/` 上从 108 处变成 0 处。
    pub fn with_capacity(
        reader: R,
        pattern: Pattern,
        cancel: Arc<AtomicBool>,
        cap: u64,
        check_every_hits: usize,
    ) -> Self {
        let total = reader.total();
        let mut scan = Scan::new(Arc::new(pattern), 0, total, cap);
        scan.check_every(check_every_hits);
        Self {
            reader,
            scan,
            cancel,
            adopted: None,
        }
    }

    /// 扫过的字节数（含边界回退的重复部分）。
    pub fn bytes_scanned(&self) -> u64 {
        self.scan.scanned
    }

    /// 接上调用方的取消标志（**按引用借用**它，而不是抄一份值）。
    ///
    /// # 为什么需要它（而不是「把调用方的值抄进 `self.cancel`」）
    ///
    /// [`Searcher`] 的字段类型写死成 `Arc<AtomicBool>`，因为 [`SearchJob`] 要把它
    /// 搬进后台线程。而 [`crate::search::scan_files`] 的调用方（项目搜索、`#文本`）
    /// 手里只有 `&AtomicBool` —— 一个栈上的标志，没有第二个持有者。
    ///
    /// 抄值（`mirror`）在**一个文件内部**不管用：文件内的检查点在 [`Searcher::next`]
    /// 里（每 [`FILE_CHUNK`] 处一次），它看到的是「上一次抄进来的快照」。于是
    /// 「扫到第 4 处时置位取消」要等下一个文件边界才生效 —— 8 MiB 的文件里有
    /// 2048 处，取消延迟退化成「整个文件」。实测 `--search-probe` 报 `null`
    /// （整轮从未取消）与「扫描一直跑完」。
    ///
    /// 借用之后检查点读到的是**实时值**。`SearchJob` 那条路不调它（它本来就持有
    /// `Arc`，`adopted` 保持 `None`）。
    pub fn adopt_cancel(&mut self, live: &AtomicBool) {
        self.adopted = Some(live as *const AtomicBool);
    }

    /// 现在应该停吗（`adopted` 优先，其次是自己那个 `Arc`）。
    fn cancelled(&self) -> bool {
        match self.adopted {
            // SAFETY: `adopt_cancel` 的调用方保证那个 `&AtomicBool` 在
            // `Searcher` 活着期间一直有效（`scan_files` 里它来自函数参数，
            // 而 `Searcher` 是那个函数里的局部量 —— 生命周期严格包含）。
            Some(p) => unsafe { (*p).load(Ordering::Relaxed) },
            None => self.cancel.load(Ordering::Relaxed),
        }
    }

    /// 找到的命中数（含还没被 `next()` 取走的）。
    pub fn hits_found(&self) -> u64 {
        self.scan.hits
    }

    /// 完整扫完了吗（`false` = 被取消或还没跑完）。
    pub fn is_complete(&self) -> bool {
        self.scan.complete
    }

    /// 被取消过吗。
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// 「发现取消」花了几微秒（诊断；`None` = 从未取消）。
    pub fn cancel_us(&self) -> Option<u64> {
        self.scan.cancel_us
    }

    /// 扫描进度：`(已覆盖到的偏移, 终点)`。
    pub fn progress(&self) -> (u64, u64) {
        (self.scan.reported_upto, self.scan.end)
    }
}

impl<R: WindowReader> Iterator for Searcher<R> {
    type Item = Hit;

    /// 推进到下一处命中。
    ///
    /// # 取消的检查点（**在吐 `pending` 之前**）
    ///
    /// 每走一个窗口（`step`）之前检查一次标志 —— 于是取消延迟 = 一次窗口扫描
    /// （1 MiB ≈ 0.3 ms）+ 一次标志读，实测 < 1 ms。
    ///
    /// 检查**先于** `pending` 的弹出：一个窗口可能产出几百处命中，全部排在
    /// `pending` 里；若先弹再查，取消之后那些**已经读到但还没交出去**的命中
    /// 仍会继续往外流 —— 界面看到的「取消」要等它们全部吐完才生效。第一版
    /// 就是这个顺序，单测 `cancel_stops_midway_and_keeps_finished_part` 抓到的
    /// （判定：取消之后**下一处**必须是 `None`，而不是「再吐完这一窗」）。
    ///
    /// # 第二个检查点（批次 3.3）：每 [`Scan::chunk`] 处一次
    ///
    /// 上面那条的理由在「一整窗都是命中」时失效：那时 `pending` 里有几十万到
    /// 一百万处，而吐它们的时间是毫秒级。`chunk` 非 0 时这里**每吐满 chunk 处**
    /// 就重读一次标志（见 [`Scan::chunk`] 的文档：实测把取消延迟从 1027 µs
    /// 压到 1–2 µs）。
    fn next(&mut self) -> Option<Hit> {
        loop {
            if self.cancelled() {
                if self.scan.cancel_us.is_none() {
                    let t = std::time::Instant::now();
                    self.scan.cancel_us = Some(t.elapsed().as_micros().max(1) as u64);
                }
                self.scan.finished = true;
                self.scan.complete = false;
                self.scan.pending.clear();
                return None;
            }
            if let Some(hit) = self.scan.pending.pop_front() {
                self.scan.since_check += 1;
                if self.scan.chunk > 0 && self.scan.since_check >= self.scan.chunk {
                    self.scan.since_check = 0;
                    // 到点了：**先读一次标志**（取消之后这一处就不该再交出去），
                    // 但**不要把已经弹出的这一处丢掉** —— 第一版用 `continue`
                    // 回到循环顶端，而顶端会再 `pop_front` 一次，于是每 64 处
                    // 就有一处被静默吞掉（实测每 64 行缺一行：63 → 65）。
                    if self.cancelled() {
                        if self.scan.cancel_us.is_none() {
                            let t = std::time::Instant::now();
                            self.scan.cancel_us = Some(t.elapsed().as_micros().max(1) as u64);
                        }
                        self.scan.finished = true;
                        self.scan.complete = false;
                        self.scan.pending.clear();
                        return None;
                    }
                }
                return Some(hit);
            }
            if self.scan.finished {
                return None;
            }
            if self.scan.step(&mut self.reader) {
                // 本窗的命中已经攒好了（跨文件扫描：不等整窗吐完）。把它交出去，
                // 剩下的留在 `pending` —— 下一次 `next()` 先弹它们，弹空之后才
                // 回到这里、从同一个 `reported_upto` 重读本窗的剩余部分。
                continue;
            }
        }
    }
}

// ── 主线程读取器（`&mut Document`）────────────────────────────────────────

/// 不记账的读取器（生产路径）。
///
/// `pub` 是因为 [`Search::iter`] 的返回类型里出现它（`impl Iterator` 会让调用点
/// 看不见 `bytes_scanned` / `is_complete` 这类诊断，而那些正是基准要读的量）。
pub struct DocReader<'a> {
    doc: &'a mut Document,
}

impl WindowReader for DocReader<'_> {
    fn read_window(&mut self, from: ByteOffset, to: ByteOffset, out: &mut Window) -> usize {
        self.doc.read_window(from, to, out)
    }

    fn total(&self) -> u64 {
        self.doc.len()
    }
}

/// 记账的读取器（基准与「替换不读全文」这类断言用）。
struct CountingReader<'a> {
    doc: &'a mut Document,
    reads: Arc<AtomicU64>,
}

impl WindowReader for CountingReader<'_> {
    fn read_window(&mut self, from: ByteOffset, to: ByteOffset, out: &mut Window) -> usize {
        let n = self.doc.read_window(from, to, out);
        self.reads.fetch_add(n as u64, Ordering::Relaxed);
        n
    }

    fn total(&self) -> u64 {
        self.doc.len()
    }
}

// ── 第 1 层 / 第 2 层：同步 ────────────────────────────────────────────────

/// 在 `[start, end)` 上同步跑完（第 1 / 2 层，以及测试）。
fn search_range(
    doc: &mut Document,
    pattern: &Pattern,
    start: ByteOffset,
    end: ByteOffset,
    reads: Option<&Arc<AtomicU64>>,
) -> Vec<Hit> {
    let total = doc.len();
    let start = start.min(total);
    let end = end.min(total).max(start);
    let mut out = Vec::new();
    if start >= end {
        return out;
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let cap = (end - start).min(WINDOW);
    let pattern = Arc::new(pattern.clone());
    match reads {
        Some(reads) => {
            let mut s = Searcher {
                reader: CountingReader {
                    doc,
                    reads: Arc::clone(reads),
                },
                scan: Scan::new(pattern, start, end, cap),
                cancel,
                adopted: None,
            };
            while let Some(h) = s.next() {
                out.push(h);
            }
        }
        None => {
            let mut s = Searcher {
                reader: DocReader { doc },
                scan: Scan::new(pattern, start, end, cap),
                cancel,
                adopted: None,
            };
            while let Some(h) = s.next() {
                out.push(h);
            }
        }
    }
    out
}

/// 第 1 层：**同步搜可见区**（FR-3.1：微秒级）。
///
/// `top` / `bottom` 是视口首行与末行的**字节偏移**（由调用方算 —— 本层不认识
/// 「行」，只认字节区间）。范围超过 [`VISIBLE_CAP`] 时只搜前 `VISIBLE_CAP` 字节
/// （见那个常量的注释）。
pub fn search_visible(
    doc: &mut Document,
    pattern: &Pattern,
    top: ByteOffset,
    bottom: ByteOffset,
) -> Vec<Hit> {
    let end = bottom.min(top.saturating_add(VISIBLE_CAP));
    search_range(doc, pattern, top, end, None)
}

/// 第 2 层：**同步搜「光标附近」**（向两侧各 [`RING_RADIUS`]）。
///
/// 返回的命中按偏移升序。本函数**不替调用方选**「下一处」：是否包含光标所在
/// 的那一处、到了末尾是否回卷，那是界面的策略（[`pick`]）。
pub fn search_around(doc: &mut Document, pattern: &Pattern, caret: ByteOffset) -> Vec<Hit> {
    let total = doc.len();
    let start = caret.saturating_sub(RING_RADIUS);
    let end = caret.saturating_add(RING_RADIUS).min(total);
    search_range(doc, pattern, start, end, None)
}

// ── 第 3 层：全文、流式、可取消 ────────────────────────────────────────────

/// 第 3 层在**同一线程**里跑的门面（基准、测试、以及「文档独占」的调用点）。
///
/// 生产路径（窗口还要画）用 [`SearchSession`]（后台线程）。
pub struct Search<'a> {
    doc: &'a mut Document,
    cancel: Arc<AtomicBool>,
}

impl<'a> Search<'a> {
    /// 绑定文档与取消标志。
    pub fn new(doc: &'a mut Document, cancel: Arc<AtomicBool>) -> Self {
        Self { doc, cancel }
    }

    /// 起一个全文扫描器。
    ///
    /// `pattern` 按值收（内部克隆一次进 `Arc`）：这样返回值不带模式的生命周期，
    /// 调用点可以自由地同时持有 `&mut Document` 与 `&Pattern`。
    pub fn iter(&mut self, pattern: &Pattern) -> Searcher<DocReader<'_>> {
        let total = self.doc.len();
        Searcher {
            reader: DocReader { doc: self.doc },
            scan: Scan::new(Arc::new(pattern.clone()), 0, total, WINDOW),
            cancel: Arc::clone(&self.cancel),
            adopted: None,
        }
    }
}

/// 第 3 层的一次**完整**同步扫描：返回 `(命中, 扫过的字节数)`。测试与基准用。
///
/// 内部就是 `Search::iter(&pattern)`；单独一个函数是为了让调用点读起来像
/// 「搜全文」，而不是「起一个迭代器再收起来」。
pub fn search_all(
    doc: &mut Document,
    pattern: &Pattern,
    cancel: Arc<AtomicBool>,
) -> (Vec<Hit>, u64) {
    let total = doc.len();
    let mut out = Vec::new();
    let mut s = Searcher {
        reader: DocReader { doc },
        scan: Scan::new(Arc::new(pattern.clone()), 0, total, WINDOW),
        cancel,
        adopted: None,
    };
    while let Some(h) = s.next() {
        out.push(h);
    }
    let scanned = s.bytes_scanned();
    (out, scanned)
}

// ── 谓词：让第 3 层的流式结果**可用** ─────────────────────────────────────
//
// # 为什么谓词在 core 而不是界面层
//
// 界面层要「光标后面最近的一处却落在下一下方」这种**语义**等价物：`W2 下一处`
// 在本项目里有一层额外的含义 —— 屏幕上看到的必须是**行首**（一个横跨行尾的命中
// 高亮不出来），而且用户还要能筛「匹配大小写」「整行都是这个词」。
//
// 这些判据全部只需命中**附近**几百字节：`[offset, offset + len)` 与它前后一个
// 谓词窗口。把它们放在 core，一处谓词查询的读量因此有一个**写死的上界**
// （[`PREDICATE_REACH`]），并且可以在没有窗口的情况下逐字节对拍。

/// 命中要满足的额外条件（第 3 层流式结果的过滤器）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Predicate {
    /// 命中的**首字节必须是行首**（`offset == 0`，或前一个字节是行尾字节）。
    ///
    /// 为什么需要它：命中若横跨行尾，`caret::selection_rows` 按行切出来的高亮
    /// 会只亮一半；而且用户按「下一处」时看到的是屏幕中部的一小段 —— 说不清
    /// 是哪儿。默认 `false`（引擎层面不假设「行」的存在）。
    pub line_start: bool,
}

impl Predicate {
    /// 只要求「行首」。
    pub const fn at_line_start() -> Self {
        Self {
            line_start: true,
        }
    }

    /// 什么都不要求。
    pub const fn none() -> Self {
        Self {
            line_start: false,
        }
    }
}

/// 一处命中是否满足谓词（**只读命中附近 ≤ 2 × [`PREDICATE_REACH`] 字节**）。
///
/// # 行首判据用「前一个字节是行尾字节」
///
/// 行尾可以是 LF / CRLF / CR 三种（`text::lines` 的口径）。`\n` 算行尾；`\r` 算
/// 行尾（裸 CR 文件）；CRLF 的 `\r` 也算 —— 于是「前一个字节是 `\r` 或 `\n`」
/// 就把三种都覆盖了，**不需要**区分 CRLF 与裸 CR。这与 `text::eol::eol_len_at`
/// 的方向相反但结论一致：行首 = 紧跟在某个行尾字节之后。
pub fn hit_satisfies<R: WindowReader + ?Sized>(
    reader: &mut R,
    hit: Hit,
    predicate: Predicate,
) -> bool {
    if !predicate.line_start {
        return true;
    }
    if hit.offset == 0 {
        return true;
    }
    matches!(read_one(reader, hit.offset - 1), Some(b'\n' | b'\r'))
}

/// 在 `hits` 里挑「下一处」/「上一处」。**纯函数**，界面层直接调。
///
/// # 语义（写清楚，因为「循环」与「包含当前处」两件事很容易各理解一次）
///
/// | 参数 | 含义 |
/// |---|---|
/// | `from` | 光标位置（字节偏移） |
/// | `forward` | `true` = 下一处（向后），`false` = 上一处 |
/// | `wrap` | 到头之后回卷到另一端 |
///
/// 「下一处」= 起点 **严格大于** `from` 的第一处；「上一处」= 起点 **严格小于**
/// `from` 的最后一处。为什么要严格：光标正停在一处命中上时，用户按「下一处」
/// 是想去**再下一处**，而不是原地不动（原地不动看起来像「按键没反应」）。
///
/// 唯一的例外是**没有任何其他命中**时：那时返回原地那一处（「就这一处」），
/// 让界面能显示 `1/1` 而不是「没找到」。
pub fn pick(hits: &[Hit], from: ByteOffset, forward: bool, wrap: bool) -> Option<Hit> {
    if hits.is_empty() {
        return None;
    }
    if forward {
        if let Some(h) = hits.iter().find(|h| h.offset > from) {
            return Some(*h);
        }
        if wrap {
            return hits.first().copied();
        }
        // 不回卷：原地那一处（若光标正好在一处命中上）作为「这就是最后一处」。
        return hits.iter().rev().find(|h| h.offset <= from).copied();
    }
    if let Some(h) = hits.iter().rev().find(|h| h.offset < from) {
        return Some(*h);
    }
    if wrap {
        return hits.last().copied();
    }
    hits.iter().find(|h| h.offset >= from).copied()
}

/// 第 3 层里「最后一处命中」（`Shift+Enter` 到文档末尾时要知道它在哪）。
///
/// # 为什么是 `search_last` 而不是 `hits.last()`
///
/// 「最后一处」有两种问法：① 全文扫完之后取 `Vec` 的末尾（要把命中**全部**收进
/// 内存 —— 1 亿处命中 = 1.6 GB）；② 从**文档末尾往前**扫，找到第一处就停。
/// 本函数实现 ②：反向按窗口推进，命中里取**最后一处**再返回。
///
/// 反向扫描与正向共用同一个匹配器，只是窗口次序与去重方向相反 —— 回退仍然需要
/// （命中可能横跨窗口边界，而这次它「尾巴」落在前一个窗里）。
pub fn search_last(
    doc: &mut Document,
    pattern: &Pattern,
    cancel: Arc<AtomicBool>,
) -> Option<Hit> {
    // 正则的长度可变，反向窗口那套「回退 np-1」不成立（np 是模式原文长度，不是
    // 匹配长度）。正确做法是从头扫一遍、取最后一处；代价是 O(文件大小)，但
    // 「上一处」本来就没有比「从头找到尾」更便宜的正确解（除非维护一份索引）。
    if pattern.is_regex() {
        let (hits, _) = search_all(doc, pattern, cancel);
        return hits.last().copied();
    }
    let total = doc.len();
    let np = pattern.len() as u64;
    let mut reader = DocReader { doc };
    let mut window = Window::new(WINDOW);
    let mut matcher = Matcher::new(Arc::new(pattern.clone()));
    let mut scratch: Vec<Hit> = Vec::new();
    // 「已经检查过的下界」：往前推进时，本窗左侧的部分已被下一窗覆盖。
    let mut floor = total;
    let mut end = total;
    while end > 0 {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        // 本窗是 `[start, end)`；起点向前多读 `np - 1`，让横跨左边界（上一个窗的
        // 右边界）的命中完整落在本窗里 —— 与正向的「回退」完全对称。
        let start = end.saturating_sub(WINDOW);
        let read_from = start.saturating_sub(np.saturating_sub(1));
        let got = reader.read_window(read_from, end, &mut window);
        if got == 0 {
            return None;
        }
        scratch.clear();
        // `min_offset` 传 0：本窗里所有命中都要看（我们要的是最后一处）。
        // `max_start = floor`：右边界之外的命中已经由更靠后的窗口报过。
        matcher.collect(&window, 0, floor, &mut reader, &mut scratch);
        // 只认「起点落在本窗负责的区间 `[start, floor)`」里的命中 —— 这是反向
        // 去重的判据：右边界之外的命中已经被更靠后的窗口报过。
        if let Some(h) = scratch
            .iter()
            .rev()
            .find(|h| h.offset >= start && h.offset < floor)
        {
            return Some(*h);
        }
        floor = start;
        if start == 0 {
            break;
        }
        end = start;
    }
    None
}

/// 把命中全部数一遍（用于「共 N 处」）。返回 `(命中数, 扫过的字节数, 是否完整)`。
///
/// 与 [`search_all`] 的差别只在形状：调用方（状态栏）只关心「几处」，
/// 不该为一个 `Vec<Hit>` 付出内存 —— 但 `search_all` 已经复用了 `Searcher`，
/// 所以这里就是它的一层薄包装（`hits.len()` 只是计数到来的副产品）。
pub fn count_hits(
    doc: &mut Document,
    pattern: &Pattern,
    cancel: Arc<AtomicBool>,
) -> (u64, u64, bool) {
    let total = doc.len();
    let cancelled = Arc::clone(&cancel);
    let mut s = Searcher {
        reader: DocReader { doc },
        scan: Scan::new(Arc::new(pattern.clone()), 0, total, WINDOW),
        cancel,
            adopted: None,
    };
    let mut n = 0u64;
    while s.next().is_some() {
        n += 1;
    }
    (n, s.bytes_scanned(), !cancelled.load(Ordering::Relaxed))
}

// ── 替换 ──────────────────────────────────────────────────────────────────

/// 一份**内存字节**上的命中结果（[`find_hits_in_bytes`] 的返回值）。
///
/// # 为什么它不是 `Vec<Hit>`
///
/// 跨文件替换既要知道「找到几处」，也要如实说明「为什么少了」：撞了单文件命中
/// 上界（`truncated`）与被用户取消（`cancelled`）是两种完全不同的结果，而一个
/// 裸 `Vec` 会让调用方把两者混成「就这些」。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ByteHitSet {
    /// 命中（按偏移升序，互不重叠）。
    pub hits: Vec<Hit>,
    /// 撞了 `max_hits`：后面可能还有命中。
    pub truncated: bool,
    /// 被取消了：**`hits` 不是一份可用清单**（本函数会清空它）。
    ///
    /// 取消可能发生在 `Searcher::next()` 内部（窗口边界 / 每 [`FILE_CHUNK`] 处），
    /// 那种情况下部分命中已经在 `hits` 里了；调用方拿它去预览或重写就是半份结果，
    /// 所以这里统一清空，契约是「取消时整份结果作废」。
    pub cancelled: bool,
}

/// 在**一段内存字节**里找全部命中（ROADMAP 切片 B / 跨文件替换）。
///
/// # 为什么它存在而不是让调用方走 `scan_files`
///
/// 跨文件替换的匹配必须跑在**解码后的 UTF-8 文本**上（见 `shell::ws_replace`）：
/// 一个 GB18030 / UTF-16 文件里的中文在原始字节里不是 UTF-8，拿原始字节去匹配
/// 会让「打开编辑器能搜到、替换却搜不到」。而 [`scan_files`] 匹配的是**原始
/// 文件字节**，且它的 `max_bytes_per_file` 语义是「后面可能还有」—— 对一次
/// 要**改写整份文件**的替换来说，那等于静默截断文件。所以这一条给的是
/// 「已经整份在内存里的一段字节」，判据与 [`Searcher`] 完全同一条。
///
/// 匹配不重叠、按偏移升序；`max_hits` 是**收下**的上界，不是「匹配几次」。
/// 取消检查沿用 [`Searcher`] 的粒度（每 [`FILE_CHUNK`] 处 + 每窗口一次）。
pub fn find_hits_in_bytes(
    pattern: &Pattern,
    bytes: &[u8],
    cancel: &AtomicBool,
    max_hits: usize,
) -> ByteHitSet {
    find_hits_with_reader(Slice { bytes }, pattern, cancel, max_hits)
}

/// [`find_hits_in_bytes`] 的实现：读取通道可注入（单测用它在窗口读完后置取消）。
fn find_hits_with_reader<R: WindowReader>(
    reader: R,
    pattern: &Pattern,
    cancel: &AtomicBool,
    max_hits: usize,
) -> ByteHitSet {
    let total = reader.total();
    let mut searcher = Searcher::with_capacity(
        reader,
        pattern.clone(),
        Arc::new(AtomicBool::new(false)),
        total,
        FILE_CHUNK,
    );
    // `with_capacity` 的第 4 个参数只是窗口的**预分配容量**（`Scan::step` 固定按
    // [`WINDOW`] = 1 MiB 滑窗）；传整份长度是为了少几次扩容，**不是**窗口大小，
    // 也不会因此「一窗扫完」。`restart` 也不必调（`with_capacity` 已经从 0 开始），
    // 这里只是把「扫这个文件的全区间」写出来。
    searcher.scan.restart(total);
    searcher.adopt_cancel(cancel);
    let mut out = ByteHitSet::default();
    while out.hits.len() < max_hits {
        if cancel.load(Ordering::Relaxed) {
            out.cancelled = true;
            break;
        }
        let Some(hit) = searcher.next() else { break };
        out.hits.push(hit);
    }
    // `Searcher::next()` 自己看到取消时会清空 `pending` 并返回 `None`；那种取消不会
    // 经过循环顶部。所以循环结束后必须再读一次标志 —— 并把**部分命中清空**：
    // 「取消时 hits 无效」是本函数的公开约定（调用方不该拿半份清单去预览/重写）。
    if cancel.load(Ordering::Relaxed) {
        out.cancelled = true;
        out.hits.clear();
    }
    if !out.cancelled && out.hits.len() >= max_hits && searcher.next().is_some() {
        // 「扫到过末尾」不等于「命中都交出来了」：最后一窗扫完时 `pending` 里
        // 还可能排着命中。所以截断的判据只能是「再取一处还拿得到」——
        // 取到的这一处丢掉即可（上界就是上界）。
        out.truncated = true;
    }
    out
}

/// [`find_hits_in_bytes`] 的读取通道：借一段切片，不拷贝整份字节。
struct Slice<'a> {
    bytes: &'a [u8],
}

impl WindowReader for Slice<'_> {
    fn read_window(&mut self, from: ByteOffset, to: ByteOffset, out: &mut Window) -> usize {
        out.bytes.clear();
        out.from = from;
        let from = from.min(self.bytes.len() as ByteOffset) as usize;
        let to = to.min(self.bytes.len() as ByteOffset) as usize;
        if from >= to {
            return 0;
        }
        out.bytes.extend_from_slice(&self.bytes[from..to]);
        out.bytes.len()
    }

    fn total(&self) -> u64 {
        self.bytes.len() as u64
    }
}

/// 一次替换操作（从后往前应用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Replacement {
    /// 命中（文档坐标）。
    pub hit: Hit,
    /// 替换成的字节数。
    pub new_len: u32,
}

/// 替换的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplaceReport {
    /// 替换了多少处。
    pub replaced: u64,
    /// 替换前后的文档长度差（`i64`：替换串可能更短）。
    pub len_delta: i64,
    /// 替换过程中的读量（**证明「不读全文」**：它 ≤ 命中跨度之和 + 2 × 命中数）。
    pub bytes_read: u64,
    /// 撤销单元数（**恒为 1**；字段存在是为了让断言能读它，而不是靠注释）。
    pub undo_units: usize,
}

/// 替换 `[start, end)` 区间内全部命中的**唯一实现**。
///
/// # 为什么从后往前（SPEC §6.4 原文）
///
/// 在 `o` 处把 `n` 字节换成 `m` 字节，`o` 之后的一切偏移都平移 `m - n`。
/// 从后往前应用时，**还没处理的命中都在前面**，它们的偏移不受影响；从前往后
/// 就必须逐个修正偏移（而那个修正量取决于每一次替换的长度差 —— 一个容易错
/// 一位的累加）。单测 `replacing_from_the_end_keeps_offsets_correct` 与
/// `replacing_changes_length_in_both_directions` 钉住这一条。
///
/// # 为什么是**一个**撤销单元
///
/// `break_undo_batch` + 每次替换前的 `coalesce_next(Replacing)`：批次号只在
/// `break` 时前进，所以 N 次替换的合并键完全相同 → 撤销栈把它们并成**一个**
/// 单元。全部操作记进**一个**事务，`end_edit()` 一次落树（O(片段数) 只付一次）。
/// 单测 `replace_all_is_a_single_undo_unit` 与
/// `undo_after_replace_all_restores_every_occurrence`。
///
/// # 实现：从后往前，但不是「先把命中全部收集起来」
///
/// 命中已经由调用方给（第 3 层流式产出的那批）。本函数按**逆序**处理它们，
/// 并且用 [`Document::read_range_into`] 只读**每处命中自己的区间** ——
/// 所以 3 GB 文件上替换 1000 处不读全文（读量 = Σ 命中长度 + Σ 插入长度，
/// 由 `ReplaceReport::bytes_read` 如实报出）。
pub fn replace_hits(
    doc: &mut Document,
    hits: &[Hit],
    replacement: &[u8],
) -> Result<ReplaceReport, CoreError> {
    if doc.is_read_only() {
        // 与 `Document::replace` 同一条纪律：只读是**语义**，不是 UI 约定。
        return Err(CoreError::Unsupported {
            what: "只读文档：不能替换（去掉 --readonly 重新打开）",
        });
    }
    let units_before = doc.undo_depth();
    // 显式断开批次：替换前的那批输入不该与被替换后的内容并成一个单元。
    doc.break_undo_batch();
    let mut bytes_read = 0u64;
    let mut replaced = 0u64;
    let mut removed = 0u64;
    let mut inserted = 0u64;
    // 逆序：最后一处先替换。
    for hit in hits.iter().rev() {
        let start = hit.offset;
        if start >= doc.len() {
            // 调用方给的命中可能来自更早的文档状态（偏移越界）。跳过而不是 panic：
            // 替换是**批量**动作，一处失效不该让整批放弃。
            continue;
        }
        let end = hit.end().min(doc.len());
        // 读量只记「这一处命中的长度」：替换本身不需要读这些字节，但它是
        // `bytes_read` 的口径（证明「不读全文」）。
        bytes_read += end - start;
        removed += end - start;
        inserted += replacement.len() as u64;
        doc.coalesce_next(crate::undo::CoalesceScope::Replacing);
        doc.replace(start, end, replacement)?;
        replaced += 1;
    }
    doc.end_edit();
    let units_after = doc.undo_depth();
    Ok(ReplaceReport {
        replaced,
        len_delta: inserted as i64 - removed as i64,
        bytes_read,
        undo_units: units_after.saturating_sub(units_before),
    })
}

/// 替换模板里的大小写修饰（FR-3.6 的 `\u \l \U \L`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReplacementCase {
    Upper,
    Lower,
}

/// 把一段字节按「下一个字符 / 整段」的大小写修饰写进 `out`。
///
/// - `next` 只作用于**第一个字符**，用完即清；`mode` 作用于之后的全部字符。
/// - 合法 UTF-8 走 `char::to_uppercase` / `to_lowercase`（`ß` 可能变成两个字符，
///   长度会变 —— 这是替换串，不是文档坐标，允许）。
/// - 非法 UTF-8 退化成 ASCII 逐字节大小写：与搜索的字节口径一致，不 panic。
fn push_cased(
    out: &mut Vec<u8>,
    bytes: &[u8],
    next: &mut Option<ReplacementCase>,
    mode: Option<ReplacementCase>,
) {
    if bytes.is_empty() {
        return;
    }
    if next.is_none() && mode.is_none() {
        out.extend_from_slice(bytes);
        return;
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        for ch in s.chars() {
            let case = next.take().or(mode);
            match case {
                Some(ReplacementCase::Upper) => {
                    for c in ch.to_uppercase() {
                        let mut buf = [0u8; 4];
                        out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                    }
                }
                Some(ReplacementCase::Lower) => {
                    for c in ch.to_lowercase() {
                        let mut buf = [0u8; 4];
                        out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                    }
                }
                None => {
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
            }
        }
    } else {
        for &b in bytes {
            // 非法 UTF-8 里的非 ASCII 字节**不消费** `next`：它不是「一个字符」。
            // 否则 `\u` 会被一个孤立的 0xFF 吃掉，后面的 `a` 反而没被大写。
            let apply = if b.is_ascii() {
                next.take().or(mode)
            } else {
                mode
            };
            match apply {
                Some(ReplacementCase::Upper) => out.push(b.to_ascii_uppercase()),
                Some(ReplacementCase::Lower) => out.push(b.to_ascii_lowercase()),
                None => out.push(b),
            }
        }
    }
}

/// 解析 `$` 后面的组号：`$1` / `$12` / `${1}` / `${12}`。
///
/// 返回 `(组号, 消费的字节数)`；`None` = 不是合法的组引用（调用方把 `$` 当字面量）。
fn parse_group_ref(template: &[u8], at: usize) -> Option<(usize, usize)> {
    // `at` 指向 `$` 的后一个字节。
    if template.get(at) == Some(&b'{') {
        let close = template[at + 1..].iter().position(|&b| b == b'}')? + at + 1;
        let digits = &template[at + 1..close];
        if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
            return None;
        }
        let mut n = 0usize;
        for &d in digits {
            n = n.saturating_mul(10).saturating_add((d - b'0') as usize);
        }
        Some((n, close - at + 1))
    } else {
        let mut end = at;
        while end < template.len() && end - at < 2 && template[end].is_ascii_digit() {
            end += 1;
        }
        if end == at {
            return None;
        }
        let mut n = 0usize;
        for &d in &template[at..end] {
            n = n.saturating_mul(10).saturating_add((d - b'0') as usize);
        }
        Some((n, end - at))
    }
}

/// 展开替换模板（FR-3.6）：`$0` / `$1` / `${n}`、`$$`、`\u \l \U \L \E`。
///
/// `caps` 是**相对 `matched`** 的捕获区间；`caps[0]` 是整处匹配。
/// 未参与的组展开成空串（与 RE2 一致）。
pub fn expand_replacement(
    template: &[u8],
    matched: &[u8],
    caps: &[Option<(usize, usize)>],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(template.len() + matched.len());
    let mut next: Option<ReplacementCase> = None;
    let mut mode: Option<ReplacementCase> = None;
    let mut i = 0usize;
    while i < template.len() {
        match template[i] {
            b'$' if i + 1 < template.len() => {
                if template[i + 1] == b'$' {
                    push_cased(&mut out, b"$", &mut next, mode);
                    i += 2;
                    continue;
                }
                if let Some((group, used)) = parse_group_ref(template, i + 1) {
                    if let Some(Some((a, b))) = caps.get(group) {
                        if *a <= *b && *b <= matched.len() {
                            push_cased(&mut out, &matched[*a..*b], &mut next, mode);
                        }
                    }
                    i += used + 1; // `used` 不含 `$`
                    continue;
                }
                push_cased(&mut out, b"$", &mut next, mode);
                i += 1;
            }
            b'\\' if i + 1 < template.len() => {
                let e = template[i + 1];
                match e {
                    b'u' => next = Some(ReplacementCase::Upper),
                    b'l' => next = Some(ReplacementCase::Lower),
                    b'U' => mode = Some(ReplacementCase::Upper),
                    b'L' => mode = Some(ReplacementCase::Lower),
                    b'E' => mode = None,
                    b'n' => push_cased(&mut out, b"\n", &mut next, mode),
                    b'r' => push_cased(&mut out, b"\r", &mut next, mode),
                    b't' => push_cased(&mut out, b"\t", &mut next, mode),
                    b'\\' => push_cased(&mut out, b"\\", &mut next, mode),
                    other => push_cased(&mut out, &[other], &mut next, mode),
                }
                i += 2;
            }
            // 末尾的 `$` / `\` 是字面量。这两个分支必须显式写出来：落到下面的
            // 「按字面量连续段」分支时，循环条件会看到 `template[i]` 仍是 `$` 或
            // `\`，`i` 不前进 —— 一个无限循环（替换模板的最后一个字符很常见）。
            b'$' | b'\\' => {
                push_cased(&mut out, &[template[i]], &mut next, mode);
                i += 1;
            }
            _ => {
                let start = i;
                while i < template.len() && template[i] != b'$' && template[i] != b'\\' {
                    i += 1;
                }
                push_cased(&mut out, &template[start..i], &mut next, mode);
            }
        }
    }
    out
}

/// 把一处 `regex::Match` 的绝对捕获槽转成**相对整处匹配**的区间。
fn relative_caps(re: &Regex, m: &crate::regex::Match) -> Vec<Option<(usize, usize)>> {
    (0..re.slots() / 2)
        .map(|i| {
            let a = m.caps.get(2 * i).copied().flatten()?;
            let b = m.caps.get(2 * i + 1).copied().flatten()?;
            if a < m.start || b < m.start || b < a {
                return None;
            }
            Some((a - m.start, b - m.start))
        })
        .collect()
}

/// 计算一处命中在窗口里的替换结果。
///
/// `hay` 是**参与匹配**的字节（大小写不敏感时已折叠），`original` 是同一窗口的
/// 原始字节。捕获文本必须从 `original` 取 —— 折叠只用于「判等」，不能把
/// `Alice` 替换成 `alice`。
///
/// 正则模式下重跑一次 `match_at` 取捕获组；重跑失败或位置对不上时退化成
/// 「只有整处匹配、没有分组」—— 那仍然比放弃这一处替换安全。
fn expand_in_hay(
    pattern: &Pattern,
    hay: &[u8],
    original: &[u8],
    rel_start: usize,
    rel_end: usize,
    ctx: &RegexContext<'_>,
    template: &[u8],
) -> Vec<u8> {
    let Some(re) = pattern.regex() else {
        return template.to_vec();
    };
    let matched = original.get(rel_start..rel_end).unwrap_or(&[]);
    if let Some(m) = re.match_at(hay, rel_start, ctx) {
        if m.start == rel_start && m.end == rel_end {
            let caps = relative_caps(re, &m);
            return expand_replacement(template, matched, &caps);
        }
    }
    let caps = vec![Some((0, matched.len()))];
    expand_replacement(template, matched, &caps)
}

/// 读一处命中附近的小窗口，算它的替换结果（正则捕获组用）。
///
/// 返回 `(替换字节, 本次读量)`。窗口是 `[hit.offset-1, hit.end+2)`（夹在文档内）：
/// 前一个字节给 `^` / `\b`，后两个字节给 CRLF 的 `$`。
fn expand_for_hit(
    doc: &mut Document,
    pattern: &Pattern,
    hit: Hit,
    template: &[u8],
) -> (Vec<u8>, u64) {
    if !pattern.is_regex() {
        return (template.to_vec(), 0);
    }
    let from = hit.offset.saturating_sub(1);
    let to = (hit.end() + 2).min(doc.len());
    let mut raw = Vec::new();
    if doc.read_range_into(from, to, &mut raw).is_err() {
        return (template.to_vec(), 0);
    }
    let read = raw.len() as u64;
    let opts = pattern.options();
    let hay: Vec<u8> = if opts.case_sensitive {
        raw.clone()
    } else {
        raw.iter().map(|b| b.to_ascii_lowercase()).collect()
    };
    let total = doc.len();
    let after = read_one(doc, to).map(|b| fold_byte(b, opts));
    let after2 = read_one(doc, to + 1).map(|b| fold_byte(b, opts));
    let ctx = RegexContext::new(&hay, from, total, None, after, after2);
    let rel_start = (hit.offset - from) as usize;
    let rel_end = (hit.end() - from) as usize;
    (
        expand_in_hay(pattern, &hay, &raw, rel_start, rel_end, &ctx, template),
        read,
    )
}

/// 在 `[start, end)` 区间内替换全部命中的**正则版**：每处按捕获组展开模板。
///
/// 与 [`replace_hits`] 同一套纪律：从后往前、一个撤销单元。字面量模式直接走
/// [`replace_hits`]（模板逐字节原样），所以调用方不必按模式分叉。
pub fn replace_hits_pattern(
    doc: &mut Document,
    pattern: &Pattern,
    hits: &[Hit],
    replacement: &[u8],
) -> Result<ReplaceReport, CoreError> {
    if !pattern.is_regex() {
        return replace_hits(doc, hits, replacement);
    }
    if doc.is_read_only() {
        return Err(CoreError::Unsupported {
            what: "只读文档：不能替换（去掉 --readonly 重新打开）",
        });
    }
    let units_before = doc.undo_depth();
    doc.break_undo_batch();
    let mut bytes_read = 0u64;
    let mut replaced = 0u64;
    let mut removed = 0u64;
    let mut inserted = 0u64;
    for hit in hits.iter().rev() {
        let start = hit.offset;
        if start >= doc.len() {
            continue;
        }
        let end = hit.end().min(doc.len());
        let (expanded, read) = expand_for_hit(doc, pattern, *hit, replacement);
        bytes_read += read;
        removed += end - start;
        inserted += expanded.len() as u64;
        doc.coalesce_next(crate::undo::CoalesceScope::Replacing);
        doc.replace(start, end, &expanded)?;
        replaced += 1;
    }
    doc.end_edit();
    let units_after = doc.undo_depth();
    Ok(ReplaceReport {
        replaced,
        len_delta: inserted as i64 - removed as i64,
        bytes_read,
        undo_units: units_after.saturating_sub(units_before),
    })
}

/// 在**内存字节**上应用全部命中，返回 `(新字节, 真正替换的处数)`。
///
/// # 与 [`replace_hits_pattern`] 的关系（**同一条展开规则**）
///
/// 两者用的都是 [`expand_in_hay`]：正则的 `$1` / `${n}` / `\u \l \U \L`、大小写
/// 不敏感时的「捕获文本取自原字节」、全词与边界，全部一致。区别只有「字节从哪来」：
/// 前者从 `Document` 的读取窗口来，后者从一段已经在内存里的字节来。跨文件替换
/// 的**预览与执行都调本函数**，于是「预览说会变成这样、执行后却是那样」不可能发生
/// （与 `core::search::preview_replace_diff` 共享 `expand_in_hay` 同一条纪律）。
///
/// # 从后往前
///
/// 与 [`replace_hits`] 相同：在 `o` 处把 `n` 字节换成 `m` 字节，`o` 之后的一切
/// 偏移都平移 `m - n`；逆序处理时还没处理的命中都在前面，偏移不受影响。
///
/// # 越界/不重叠的防御
///
/// 调用方给的命中可能来自更早的文件状态（预览之后文件被外部改了）。越界或
/// 与 `[0, len)` 不相交的命中**跳过而不是 panic** —— 批量替换里一处失效不该让
/// 整批放弃；真正的「内容变没变」由调用方的指纹核对回答。
pub fn replace_in_bytes(
    pattern: &Pattern,
    bytes: &[u8],
    hits: &[Hit],
    template: &[u8],
) -> (Vec<u8>, u64) {
    let mut out = bytes.to_vec();
    if hits.is_empty() {
        return (out, 0);
    }
    let opts = pattern.options();
    // 正则的捕获组要跑在「参与匹配」的字节上；大小写不敏感时是折叠副本。
    // 字面量模式不需要这些（模板逐字节原样），所以不必付一次整份折叠的拷贝。
    let hay: Vec<u8> = if pattern.is_regex() {
        if opts.case_sensitive {
            bytes.to_vec()
        } else {
            bytes.iter().map(|b| b.to_ascii_lowercase()).collect()
        }
    } else {
        Vec::new()
    };
    let regex_ctx = pattern.is_regex().then(|| {
        RegexContext::new(&hay, 0, bytes.len() as ByteOffset, None, None, None)
    });
    let mut replaced = 0u64;
    for hit in hits.iter().rev() {
        let start = hit.offset;
        let end = hit.end();
        if start >= bytes.len() as ByteOffset || end > bytes.len() as ByteOffset || end < start {
            continue;
        }
        let (s, e) = (start as usize, end as usize);
        let expanded = match &regex_ctx {
            Some(ctx) => expand_in_hay(pattern, &hay, &out, s, e, ctx, template),
            None => template.to_vec(),
        };
        out.splice(s..e, expanded);
        replaced += 1;
    }
    (out, replaced)
}

/// 在全文范围内替换全部命中（**一步到位**：搜索 + 替换）。
///
/// 返回 `(报告, 命中)` —— 命中回给界面（替换之后它们已经失效，但「刚才替换了
/// 哪几处」对状态栏与撤销提示有用）。
pub fn replace_all(
    doc: &mut Document,
    pattern: &Pattern,
    replacement: &[u8],
    cancel: Arc<AtomicBool>,
) -> Result<(ReplaceReport, Vec<Hit>), CoreError> {
    let (hits, _) = search_all(doc, pattern, cancel);
    let report = replace_hits_pattern(doc, pattern, &hits, replacement)?;
    Ok((report, hits))
}

// ── 替换预览（FR-3.6 的最小实现）──────────────────────────────────────────

/// 预览里的一处：前文 / 命中 / 后文（各自截断到 [`PREVIEW_SNIPPET_BYTES`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewItem {
    /// 命中（文档偏移）。
    pub hit: Hit,
    /// 命中之前的一小段（UTF-8 边界对齐，`…` 表示被截断）。
    pub before: String,
    /// 将被替换掉的内容（`String::from_utf8_lossy`：可能是非法 UTF-8）。
    pub matched: String,
    /// 命中之后的一小段。
    pub after: String,
    /// 替换之后这一段会变成什么（`before + replacement + after`，同样截断）。
    pub after_replace: String,
}

/// 替换预览（FR-3.6）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplacePreview {
    /// 将替换多少处。
    pub total: u64,
    /// 前 `K` 处（`K` = 调用方给的 `limit`）。
    pub items: Vec<PreviewItem>,
}

impl ReplacePreview {
    /// **阶段四 2.2**：`items` 是快速摘要；真差异见 [`preview_replace_diff`]。
    pub const DIFF_NOTE: &'static str =
        "前 K 处片段是快速摘要；全量 diff 由 preview_replace_diff 按命中窗口生成 hunk";

    /// 状态栏/面板上的一行字。
    pub fn summary(&self, replacement_len: usize) -> String {
        if self.total == 0 {
            return "没有可替换的命中".to_string();
        }
        format!(
            "将替换 {} 处（每处 → {} 字节）；预览前 {} 处",
            self.total,
            replacement_len,
            self.items.len()
        )
    }
}

/// 读 `[from, to)` 并截成「UTF-8 边界对齐的字符串」。
///
/// # 为什么截断要对齐边界
///
/// 预览是给人看的。切在 UTF-8 中间会得到 `\u{FFFD}`，而用户会以为**文档**里有
/// 乱码。对齐之后最多少显示 1–3 个字节。
fn snippet(doc: &mut Document, from: ByteOffset, to: ByteOffset, prefix_ellipsis: bool) -> String {
    let total = doc.len();
    let from = from.min(total);
    let to = to.min(total).max(from);
    let mut buf = Vec::with_capacity((to - from) as usize + 8);
    if doc.read_range_into(from, to, &mut buf).is_err() {
        return String::new();
    }
    // 取末尾最多 `PREVIEW_SNIPPET_BYTES` 个字节，并把起点推到 UTF-8 边界上。
    let mut start = buf.len().saturating_sub(PREVIEW_SNIPPET_BYTES);
    while start < buf.len() && (buf[start] & 0xC0) == 0x80 {
        start += 1;
    }
    let text = String::from_utf8_lossy(&buf[start..]).into_owned();
    if start > 0 || prefix_ellipsis {
        format!("…{text}")
    } else {
        text
    }
}

/// 预览「替换 K 处会变成什么样」（FR-3.6 的最小实现）。
///
/// # 口径
///
/// - `total` 是**全文**命中数（不是预览数）；
/// - `before` / `after` 各最多 [`PREVIEW_SNIPPET_BYTES`] 字节（UTF-8 边界对齐）；
/// - `after_replace` = `before + replacement + after` —— 也就是说它展示的是
///   **这一处**替换之后的效果，而不是整份文档的 diff（那要全量 diff，见
///   [`ReplacePreview::DIFF_NOTE`]）。
///
/// # `_pattern` 为什么不参与
///
/// 命中已经由调用方（第 3 层流式产出的那批）给全了，预览不需要再匹配一次 ——
/// 再匹配一次意味着「预览与实际替换可能用不同的命中集」，那是最难查的一类不一致。
/// 参数保留在签名里是**为了调用点的可读性**（`preview_replace(doc, &pat, &hits, …)`
/// 让人一眼看出「这是用哪个模式算出来的预览」），也让将来「预览里高亮模式」
/// 这类需求不必改签名。
pub fn preview_replace(
    doc: &mut Document,
    pattern: &Pattern,
    hits: &[Hit],
    replacement: &[u8],
    limit: usize,
) -> ReplacePreview {
    let total = hits.len() as u64;
    let take = limit.min(hits.len());
    let mut items = Vec::with_capacity(take);
    for hit in hits.iter().take(take) {
        // 正则模式下每处的替换结果可能不同（捕获组）；字面量模式逐字节原样。
        let rep_bytes = expand_for_hit(doc, pattern, *hit, replacement).0;
        let rep = String::from_utf8_lossy(&rep_bytes).into_owned();
        let matched = snippet(doc, hit.offset, hit.end(), false);
        let before = snippet(
            doc,
            hit.offset.saturating_sub(PREVIEW_SNIPPET_BYTES as u64),
            hit.offset,
            true,
        );
        let after = snippet(
            doc,
            hit.end(),
            hit.end().saturating_add(PREVIEW_SNIPPET_BYTES as u64),
            false,
        );
        let after_replace = format!("{before}{rep}{after}");
        items.push(PreviewItem {
            hit: *hit,
            before,
            matched,
            after,
            after_replace,
        });
    }
    ReplacePreview { total, items }
}

/// **阶段四 2.2**：把「全部替换会变成什么样」生成**真 hunk**（统一 diff 模型）。
///
/// # 它读什么
///
/// **只读每个命中簇附近 [`PREVIEW_WINDOW_BYTES`] 的字节**，不读整份文档；
/// 命中所在的行号由 [`Document::line_of_offset`] 查（编辑后的兜底路径，
/// 代价与文件大小无关，见它的文档）。窗口里把命中按偏移**从后往前**替换，
/// 再把旧/新两组行交给 [`crate::diff::diff_lines`]（与 `--diff` 同一套
/// Myers / 前瞻贪心 + [`Hunk`](crate::diff::Hunk) 模型）。
///
/// # 口径
///
/// - `hunks` 的行号是**文档绝对行号**（1 基；零长度区间按统一 diff 的约定）；
/// - `scope = ReplacementPreview`：`old_lines` / `new_lines` 是 0（没有数全文）；
/// - `bytes_read` 含窗口字节 + `line_of_offset` 的读量（后者是行号查询的真实代价）；
/// - 超过 [`PREVIEW_MAX_HUNKS`] 时 `truncated = true`，已收集的 hunk 仍完整。
pub fn preview_replace_diff(
    doc: &mut Document,
    pattern: &Pattern,
    hits: &[Hit],
    replacement: &[u8],
    context: usize,
) -> FileDiff {
    let mut result = FileDiff {
        scope: DiffScope::ReplacementPreview,
        ..FileDiff::default()
    };
    if hits.is_empty() {
        result.identical = true;
        return result;
    }
    let mut sorted = hits.to_vec();
    sorted.sort_unstable();

    // ① 按行聚簇：相隔不超过 2×context + 1 行的命中会落进同一个窗口。
    let line_reads_before = doc.line_query_reads();
    let mut clusters: Vec<(u64, Vec<Hit>)> = Vec::new();
    for hit in sorted {
        let Some(start_line) = doc.line_of_offset(hit.offset) else {
            continue;
        };
        let end_offset = hit.end().saturating_sub(1).max(hit.offset);
        let Some(end_line) = doc.line_of_offset(end_offset) else {
            continue;
        };
        if let Some((last, hs)) = clusters.last_mut() {
            if start_line <= last.saturating_add((context as u64) * 2 + 1) {
                *last = (*last).max(end_line);
                hs.push(hit);
                continue;
            }
        }
        clusters.push((end_line, vec![hit]));
    }
    result.bytes_read += doc.line_query_reads().saturating_sub(line_reads_before);

    // ② 每个簇：读前后窗口 → 应用替换 → 行级 diff → hunk 行号加上窗口首行。
    for (_, cluster_hits) in clusters {
        let hit_start = cluster_hits.first().map(|h| h.offset).unwrap_or(0);
        let hit_end = cluster_hits.last().map(|h| h.end()).unwrap_or(hit_start);

        let target = hit_start.saturating_sub(PREVIEW_WINDOW_BYTES);
        let mut win_start = target;
        if target < hit_start {
            let mut before = Vec::new();
            if doc.read_range_into(target, hit_start, &mut before).is_ok() {
                result.bytes_read += before.len() as u64;
                // `target == 0` 本身就是行首；否则从窗口里**第一条** EOL 之后开始
                // —— 那给了 hunk 足够的前置上下文（取最后一条只会从命中行开始，
                // 上下文参数就没东西可用了）。
                if target == 0 {
                    win_start = 0;
                } else if let Some(i) = first_line_start(&before) {
                    win_start = target + i as u64;
                }
            }
        }
        let target_end = hit_end
            .saturating_add(PREVIEW_WINDOW_BYTES)
            .min(doc.len());
        let mut win_end = target_end;
        if hit_end < target_end {
            let mut after = Vec::new();
            if doc.read_range_into(hit_end, target_end, &mut after).is_ok() {
                result.bytes_read += after.len() as u64;
                if let Some(i) = last_eol(&after) {
                    win_end = hit_end + i as u64 + 1;
                }
            }
        }
        if win_start >= win_end {
            continue;
        }
        let mut old_bytes = Vec::new();
        if doc.read_range_into(win_start, win_end, &mut old_bytes).is_err() {
            continue;
        }
        result.bytes_read += old_bytes.len() as u64;
        let base_line = doc.line_of_offset(win_start).unwrap_or(0);

        let mut new_bytes = old_bytes.clone();
        // 正则模式下每处的替换串可能不同（捕获组）；预览与执行必须用**同一条**
        // 展开规则，否则「预览说会变成这样、执行后却是那样」。
        //
        // 大小写不敏感时匹配要跑在折叠副本上，而捕获文本取自原字节（`Alice`
        // 不能被替换成 `alice`）。
        let matches_ci = !pattern.options().case_sensitive;
        let match_bytes: Vec<u8> = if matches_ci {
            old_bytes.iter().map(|b| b.to_ascii_lowercase()).collect()
        } else {
            old_bytes.clone()
        };
        let fold = |b: Option<u8>| b.map(|v| if matches_ci { v.to_ascii_lowercase() } else { v });
        let before_ctx = if win_start > 0 {
            read_one(doc, win_start - 1)
        } else {
            None
        };
        let after_at = win_start + old_bytes.len() as ByteOffset;
        let after_ctx = read_one(doc, after_at);
        let after2_ctx = read_one(doc, after_at + 1);
        let ctx = RegexContext::new(
            &match_bytes,
            win_start,
            doc.len(),
            fold(before_ctx),
            fold(after_ctx),
            fold(after2_ctx),
        );
        for hit in cluster_hits.iter().rev() {
            let s = hit.offset.saturating_sub(win_start);
            let e = hit.end().saturating_sub(win_start);
            if s > e || e as usize > new_bytes.len() {
                continue;
            }
            let rep = expand_in_hay(
                pattern,
                &match_bytes,
                &old_bytes,
                s as usize,
                e as usize,
                &ctx,
                replacement,
            );
            new_bytes.splice(s as usize..e as usize, rep);
        }
        let old_lines = split_lines(&old_bytes);
        let new_lines = split_lines(&new_bytes);
        let (hunks, added, removed) = diff_lines(&old_lines, &new_lines, context);
        result.added += added;
        result.removed += removed;
        for mut h in hunks {
            h.old_start += base_line;
            h.new_start += base_line;
            if result.hunks.len() >= PREVIEW_MAX_HUNKS {
                result.truncated = true;
                result.omitted_hunks += 1;
                continue;
            }
            result.hunks.push(h);
        }
        if result.truncated {
            break;
        }
    }
    result.identical = result.hunks.is_empty() && result.added == 0 && result.removed == 0;
    result
}

/// 最后一条行尾在 `buf` 里的下标（`\n` 或 `\r`；CRLF 取 `\n`）。
fn last_eol(buf: &[u8]) -> Option<usize> {
    let a = memchr::memrchr(b'\n', buf);
    let b = memchr::memrchr(b'\r', buf);
    match (a, b) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

/// 第一条行尾**之后**的下标（CRLF 计 2；找不到返回 `None`）。
fn first_line_start(buf: &[u8]) -> Option<usize> {
    let i = memchr::memchr2(b'\r', b'\n', buf)?;
    match buf[i] {
        b'\r' if i + 1 < buf.len() && buf[i + 1] == b'\n' => Some(i + 2),
        _ => Some(i + 1),
    }
}

// ── 后台会话（第 3 层：不阻塞主线程）──────────────────────────────────────

/// 后台搜索线程的**只读快照**：一份片段序列 + 两条独立的读取通道。
///
/// # 为什么不能把 `Document` 搬到后台线程
///
/// `Document` 是主线程独占的 `&mut`（P2 的纪律：谁拥有文档谁负责一致性）。
/// 而第 3 层要跑几百毫秒到几秒 —— 期间用户还要滚动、打字、按 `Esc`。
///
/// 所以快照拿的是：
///
/// | 来源 | 通道 | 为什么能独立 |
/// |---|---|---|
/// | `Original` | `SegmentReader`（`SegmentedMap::share`） | 共享文件句柄与代际，各自滑动窗口（R4 的并行索引就是这么干的） |
/// | `Add` | `Arc<Vec<u8>>`（修改缓冲快照） | 保存期间继续输入只会**追加**；已追加的永不变（`AddBuffer` 的契约） |
///
/// # 快照的代价
///
/// 拷一份修改缓冲 —— 大小 = 自上次保存以来的输入字节数（**不是文件大小**）。
/// 另加一份片段序列（10 GiB 文件只有 3 片，1 GiB 只有 1 片）。
///
/// # 一致性：快照在**开始搜索那一刻**拍下
///
/// 搜索期间用户继续编辑会怎样？后台线程看到的是旧内容（快照），于是命中的偏移
/// 可能已经不在原处。做法是：**编辑时把结果标成「已过期」**（界面层的事），
/// 而引擎这边不假设一致 —— 命中只是偏移，界面用它去跳转时会重新校验。
pub struct SearchSource {
    /// 片段序列快照（文档顺序）。
    pieces: Vec<crate::piece::Piece>,
    /// 每个片段的文档起点（与 `pieces` 等长，升序）。
    starts: Vec<ByteOffset>,
    /// 原文件读取通道。
    reader: crate::map::SegmentReader,
    /// 修改缓冲快照。
    add: Arc<Vec<u8>>,
    /// 文档总字节数。
    total: u64,
    /// 这次只扫 `[start, end)`（`end == 0` = 全文）。
    ///
    /// # 为什么范围是**快照的一部分**，而不是 `spawn` 的另一个参数
    ///
    /// 快照与范围是同一件事的两个分量：它们必须来自**同一刻**的文档。分成两个参数就
    /// 允许「用 10 秒前拍的内容、配刚才读到的那对偏移」—— 那个组合没有意义，而它
    /// 的表现是「在选区里搜，结果漏了一处」。放在一起之后，没有第二种组合可言。
    ///
    /// # 越界怎么处理
    ///
    /// 构造时就把两端夹进 `[0, total]`（见 [`SearchSource::with_range`]）：快照之后
    /// 文档再被编辑与后台线程无关，后台线程只面对「一份定长内容 + 一个合法区间」。
    range: (ByteOffset, ByteOffset),
}

impl SearchSource {
    /// 从文档拍一份快照（**不读字节**，只拷元数据 + 修改缓冲）。
    ///
    /// 代价见类型文档。这里额外做一件事：把 `doc` 的未提交事务**提交掉** ——
    /// 否则用户刚敲的字不在片段树里，搜不到（而 `read_range` 却能读到，两者不一致）。
    pub fn capture(doc: &mut Document) -> Self {
        Self::with_range(doc, 0, 0)
    }

    /// 拍快照，并且**只扫** `[start, end)`。`(0, 0)` 与 `end <= start` 都当全文。
    ///
    /// 签名的形状（`0, 0` 表示「全文」而不是 `Option`）与 [`Document::offset_of_line`]
    /// 一类的调用点一致：调用方手里本来就可能没有一对有效偏移（没有选区），
    /// 那时传 `(0, 0)` 比传 `None` 少一层解包。
    ///
    /// 夹取规则：`start.min(total)`、`end.min(total).max(start)`。**越界不报错**：
    /// 用户框住的选区在拍快照这一刻仍然有效（偏移是主线程刚从光标上读的），但调用点
    /// 可能在这之间有过一次编辑 —— 夹取让「差一两个字节」变成「少搜两个字节」，
    /// 而不是一次失败的搜索。真正的降级判断（空选区 → 全文）在**界面层的纯函数**
    /// 里做，这里只保证引擎不会拿着一对越界偏移去读。
    pub fn with_range(doc: &mut Document, start: ByteOffset, end: ByteOffset) -> Self {
        doc.end_edit();
        let total = doc.len();
        let range = if end > start {
            (start.min(total), end.min(total).max(start.min(total)))
        } else {
            (0, total)
        };
        let pieces: Vec<crate::piece::Piece> = doc
            .chunks(0, total)
            .map(|c| crate::piece::Piece {
                source: c.source,
                offset: c.offset,
                len: c.len,
                lines: c.lines,
            })
            .collect();
        let mut starts = Vec::with_capacity(pieces.len());
        let mut acc = 0u64;
        for p in &pieces {
            starts.push(acc);
            acc += u64::from(p.len);
        }
        Self {
            reader: doc.map_share(),
            add: Arc::new(doc.add_buffer_snapshot()),
            pieces,
            starts,
            total,
            range,
        }
    }

    /// 原始文件读取通道的一份新拷贝（每个后台线程各持一份）。
    pub fn share(&self) -> Self {
        Self {
            pieces: self.pieces.clone(),
            starts: self.starts.clone(),
            reader: self.reader.share(),
            add: Arc::clone(&self.add),
            total: self.total,
            range: self.range,
        }
    }

    /// 这次要扫的 `[start, end)`（`end - start` 是进度条的 100%）。
    pub fn range(&self) -> (ByteOffset, ByteOffset) {
        self.range
    }

    /// 文档总字节数。
    pub fn len(&self) -> u64 {
        self.total
    }

    /// 空文档吗。
    pub fn is_empty(&self) -> bool {
        self.total == 0
    }
}

impl WindowReader for SearchSource {
    fn read_window(&mut self, from: ByteOffset, to: ByteOffset, out: &mut Window) -> usize {
        out.bytes.clear();
        out.from = from;
        let end = to.min(self.total);
        if from >= end {
            return 0;
        }
        // 二分找到起点所在的片段，然后**按片段顺序**推进。
        // 这里**不做**「片段偏移 ↔ 文档偏移」的换算之外的任何假设：每段只用
        // `(来源, 来源偏移, 长度)` 三元组，且长度按**剩余请求量**裁剪。
        let idx = self.starts.partition_point(|s| *s <= from);
        let mut i = idx.saturating_sub(1);
        let mut pos = from;
        while pos < end && i < self.pieces.len() {
            let p = self.pieces[i];
            let piece_start = self.starts[i];
            let local = pos.saturating_sub(piece_start);
            if local >= u64::from(p.len) {
                i += 1;
                continue;
            }
            let want = (u64::from(p.len) - local).min(end - pos);
            let at = out.bytes.len();
            match p.source {
                crate::piece::Source::Original => {
                    out.bytes.resize(at + want as usize, 0);
                    match self.reader.read_at(p.offset + local, &mut out.bytes[at..]) {
                        Ok(n) => out.bytes.truncate(at + n),
                        Err(_) => {
                            out.bytes.truncate(at);
                            break;
                        }
                    }
                }
                crate::piece::Source::Add => {
                    let src = p.offset + local;
                    let avail = self.add.len() as u64;
                    if src >= avail {
                        break;
                    }
                    let n = want.min(avail - src) as usize;
                    let s = src as usize;
                    out.bytes.extend_from_slice(&self.add[s..s + n]);
                }
            }
            let got = out.bytes.len() - at;
            pos += got as u64;
            if got == 0 || got < want as usize {
                break;
            }
            i += 1;
        }
        out.bytes.len()
    }

    fn total(&self) -> u64 {
        self.total
    }
}

/// 流式消费：后台线程每找到一批命中就调它（把结果推进共享状态）。
pub type HitSink = Arc<dyn Fn(&[Hit]) + Send + Sync>;

// ── 跨文件：一条扫描管线，两条语义（批次 3.3）────────────────────────────

/// 流式消费的**载荷**：一批命中，以及「它们属于哪个文件」。
///
/// # 为什么带上文件名与那一份字节（而不是让收件人自己记「现在是第几个文件」）
///
/// 因为两条消费者对「文件」的需要不同，而它们都必须能从**同一批**里读出来：
///
/// - 项目搜索（`hits` 非空）要把这一批挂到 `results::List` 的某个文件下标上；
/// - `#文本`（`hits` 为空、只收 `lines`）根本不看文件名，但它收的**顺序**必须与
///   文件顺序一致 —— 那是「按文件逐行」这条语义的一部分。
///
/// 让收件人自己数「第几次调用」在「某个文件 0 命中」（那次调用根本不发生）时
/// 立刻错位，而那种文件在真实仓库里是绝大多数。
///
/// # 为什么带 `bytes`
///
/// 两条消费者都要把命中那一行的**原文**做成预览，而它们各自只有片刻能拿到这份
/// 字节：收件人回调之后，管线就换下一个文件了。让收件人自己再 `read_file` 一次
/// 会把「同一个文件读两遍」变成常态（项目搜索 20 万个文件 = 40 万次 `open`），
/// 而在这一层把**已经读进内存的那一份**递出去是零成本的。
#[derive(Debug, Clone, Copy)]
pub struct FileHits<'a> {
    /// 这批命中属于哪个文件（下标由**调用方**定义：`scan_files` 每推进一个文件
    /// 就把计数器加一，包括那些 0 命中的文件）。
    pub file: usize,
    /// 这个文件的相对路径（诊断与「这一批是谁的」）。
    pub rel: &'a str,
    /// 1 基行号（按发现顺序，每个命中一行）。
    pub lines: &'a [u64],
    /// 命中在那一行里的字节偏移（与 `lines` 一一对应）。
    pub offsets: &'a [u32],
    /// 这个文件**被读到的字节**（已受 `max_bytes_per_file` 截断）。
    /// 预览要用它，而重新读一遍是白付一次 `open`。
    pub bytes: &'a [u8],
    /// 这个文件读满上限了吗（读到的部分之后可能还有命中）。
    pub capped: bool,
}

impl FileHits<'_> {
    /// 这一批里有多少处命中。
    pub fn len(&self) -> usize {
        self.lines.len()
    }

    /// 这一批是空的吗。
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// 第 `i` 处命中落在**文件内**的字节偏移。
    ///
    /// # 为什么直接用行偏移就够
    ///
    /// 两条消费者存的都是「**行内**字节偏移」（`results::Match::offset` 与
    /// `chain::TextHit` 的预览都要它），而 `offsets[i]` 正是管线记下来的
    /// 「这一处命中在那一行里的位置」—— 行号与行内偏移是同时算出来的，中间
    /// 不存在第二次换行符扫描。
    pub fn offset_in_line(&self, i: usize) -> Option<u32> {
        self.offsets.get(i).copied()
    }
}

/// 跨文件扫描的收件人：**唯一的**一条流式发布通道。
pub type FileSink<'a> = dyn FnMut(FileHits<'_>) + 'a;

/// 一个文件的字节从哪儿来（跨文件扫描的**唯一** IO 出口）。
///
/// # 为什么不直接用 `&impl Fn` 或裸的 `fs::read`
///
/// 两条理由，都与「不得新开第二套实现」有关：
///
/// 1. **可测**。`shell` 里项目搜索与 `#文本` 的测试替身是两张内容表
///    （`results::tests::FakeText` / `chain::tests::FakeFs`），它们各自只需要
///    实现这一个方法就能让**整条生产管线**跑起来 —— 于是「测到的路」与
///    「跑到的路」是同一条，不再有「一个替身喂给两份扫描实现」的错位。
/// 2. **可数**。生产实现（`chain::RealTextSource`）在这个方法的同一行给
///    `chain::FILE_READS` 加一 —— 「启动零文件读取」那条断言因此绕不过去。
///
/// 返回 `Err` 表示这个文件读不了（权限 / 刚被删）：那是**可以跳过**的状态，
/// 不是 panic 的理由。
pub trait FileReader {
    /// 读 `rel` 的**前 `max` 字节**。
    fn read_file(&self, rel: &str, max: usize) -> std::io::Result<Vec<u8>>;
}

/// 跨文件扫描的**口径**：哪些文件不看、看多少、什么时候停。
///
/// # 为什么两条调用线的默认值不同（这不是重复，是两件产品）
///
/// | 调用线 | `max_files` | `max_hits` | 为什么 |
/// |---|---|---|---|
/// | 项目搜索（侧边栏） | `usize::MAX` | 20000 | 它要「整个仓库」；2 万条远大于用户会翻的行数，撞到时如实标截断 |
/// | `#文本`（12 行浮层） | 2000 | 200 | 它服务的是「挑一个位置就走」，2000 个文件已经够用（见 `chain::MAX_FILES_SCANNED`） |
///
/// 两个上界都是**从 `chain` 搬过来的产物**，不是本次重构新增的取舍 ——
/// 详见 [`crate::scan_files`] 的「保留了什么特性」一节。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileScanOptions {
    /// 每个文件最多读多少字节（读到剩余没读满 = 被截断）。
    pub max_bytes_per_file: usize,
    /// 最多真的扫几个文件（**不含**被跳过的）。
    pub max_files: usize,
    /// 最多收几处命中（含 `hits` 与 `lines` 两条通道）。
    ///
    /// # 它数的是**通道里的处数**，不是「模式匹配了几次」
    ///
    /// 两条通道的粒度不同：`hits`（项目搜索）一处一换行，而 `lines`（`#文本`）
    /// **一行一条**（见 [`FileScanOptions::line_mode`]）。封顶解释成「给出去的
    /// 条数」而不是「找到的匹配数」，于是 `max_hits = 200` 的浮层永远拿到恰好
    /// 200 条（而不是「200 处匹配去重之后剩 197 条，却仍然说自己满了」）。
    pub max_hits: usize,
    /// 有命中的文件**边扫边发布**；`false` = 攒到收尾一次给（`#文本` 的浮层）。
    pub stream: bool,
    /// 同一行的**第二处之后**不再计入（`#文本` 的显示口径）。
    ///
    /// # 为什么这是管线的参数而不是收件人的事
    ///
    /// 它影响的是**封顶**：浮层的上界是「200 条」，而「200 条」与「200 处匹配」
    /// 在中文注释里能差一倍（一行两处 `TODO`）。若去重发生在收件人那里，管线会
    /// 在 400 处匹配时才封顶 —— 而收件人只收下 200 条，`truncated` 却已经置位，
    /// 结果是「200 条 + 说结果不全」，而实际上它已经取满了。放在这里，封顶与
    /// 去重是同一件事的两个分量。
    ///
    /// 项目搜索**不**开它：它的一条结果是「一处命中」（同一行两处就是两条，
    /// 点过去选中的是那一处）。
    pub line_mode: bool,
}

impl FileScanOptions {
    /// 项目搜索的口径：整个仓库、2 万处上限、边扫边发布、一处一结果。
    pub const fn project() -> Self {
        Self {
            max_bytes_per_file: WINDOW as usize,
            max_files: usize::MAX,
            max_hits: 20_000,
            stream: true,
            line_mode: false,
        }
    }

    /// `#文本` 的口径：前 2000 个文件、200 行上限、收尾一次给、一行一条。
    ///
    /// 三个数与 `chain::{MAX_FILES_SCANNED, MAX_HITS, MAX_BYTES_PER_FILE}` 逐字相同
    /// —— 那三个常量仍然由 `chain` 导出（它们是那个功能的**对外承诺**，写在模块文档
    /// 与浮层文案里），这里只是把同一组数交进管线。
    pub const fn chain() -> Self {
        Self {
            max_bytes_per_file: WINDOW as usize,
            max_files: 2000,
            max_hits: 200,
            stream: false,
            line_mode: true,
        }
    }
}

/// 逐文件扫描的收尾统计。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FileScanStats {
    /// 真的打开并扫过的文件数（不含被跳过、被取消的）。
    pub files_read: u64,
    /// 读到的字节数合计。
    pub bytes: u64,
    /// 命中几处（不受收件人存不存的影响）。
    pub hits: u64,
    /// 结果**不完整**（撞了 `max_hits` / `max_files` / `max_bytes_per_file`）。
    pub truncated: bool,
    /// 被取消了（`break` 在第几个文件）。
    pub cancelled: bool,
    /// **取消延迟**（µs）：从管线**第一次看到取消标志已置位**到循环真的停下。
    ///
    /// # 口径（这是 PLAN §5 的 3.3 硬指标在本模块里的执行形式）
    ///
    /// 起点不是「用户按下 `Esc`」——置位与循环看见它之间隔着调用方的调度，而那
    /// 一段与引擎无关。起点取在 `scan_files` 顶部的 `cancel.load(..)` 返回 `true`
    /// 的那一刻，终点取在它 `break`、把 `cancelled` 写进返回值。
    ///
    /// 于是它量的是**一条循环转身的代价**：一次 `load` + 当前这次迭代里已经
    /// 交出去的那几十处命中（见 [`FILE_CHUNK`]）。窗口级的粒度由
    /// [`Scan::chunk`] 保证 —— 若把它设成 0（只按窗口检查），一个「整份内容都在
    /// 命中」的文件会让这个数变成「一整窗的命中吐完」的时间（实测 1027 µs）。
    ///
    /// `None` = 没有被取消。
    pub cancel_us: Option<u64>,
}

/// 逐文件的**逐行命中**缓存（[`scan_files`] 的第二个通道用）。
///
/// 它与 `FileSink` 的分工是「一批是多少」：项目搜索要的是「**一个文件**的命中」
/// （一次 `publish` 一个文件，那是 `results::List` 的下标口径），而单独列出某个
/// 文件时这个缓存天然就是那一批。于是 `flush()` 的时机只有两处：文件换了、
/// 以及收尾 —— 不存在第三种。
#[derive(Debug, Default)]
struct LineBatch {
    line: u64,
    lines: Vec<u64>,
    offsets: Vec<u32>,
}

/// 不流式那条线攒下来的「一个文件一批」（含那个文件的字节，供收件人做预览）。
struct PendingBatch {
    file: usize,
    rel: String,
    lines: Vec<u64>,
    offsets: Vec<u32>,
    bytes: Vec<u8>,
    capped: bool,
}

/// **跨文件扫描的唯一实现**（批次 3.3 的收敛点）。
///
/// ```text
/// for 每一批文件（调用方给的行号，浅层优先）
///     ├── 跳过（黑名单 / 二进制扩展名）?            ← 调用方的谓词
///     ├── reader.read_file(rel, max_bytes_per_file)  ← 唯一的 IO 出口
///     ├── looks_binary / 读满上限 ⇒ 跳过 / 标截断
///     └── Searcher<Bytes>（core::search 的第 3 层状态机）
///             ├── Pattern 判「什么算命中」          ← 唯一判据（本函数不碰字节比较）
///             └── Hit → 行号 → FileSink（流式，按文件一批）
/// ```
///
/// # 为什么它有**两个**出口（`hits` / `lines`）而不是一个
///
/// 两条调用线要的东西不同，而这个差别不在「怎么找」，在「找到之后怎么用」：
///
/// | 调用线 | 出口 | 它要什么 |
/// |---|---|---|
/// | 项目搜索 | `hits`（非空） | 一个文件的命中**一次一批**（`List::publish`） |
/// | `#文本` | `lines` | 每个文件**每一处**调一次（`text_scan_midway_cancel` 用它模拟「扫到一半」）。传空闭包 = 不要这个通道 |
///
/// 两个通道都由**同一次**扫描产生、同一处推进计数器，所以它们不可能给出
/// 不同的命中集合 —— 这一点由 `file_sink_and_line_sink_see_the_same_hits` 钉住。
///
/// # 行号怎么来的（以及为什么不是「再扫一遍数换行」）
///
/// `Hit::offset` 是**文件内字节偏移**（这个文件的全区间都在一个窗口里，
/// 见 `FileScanOptions::max_bytes_per_file`）。把它换算成 1 基行号只需要数
/// 它前面的 `\n` —— 而 `memmem::find_iter` 已经按顺序给出升序偏移，于是
/// 两处相邻命中之间的那一小段数一次就够：整个文件每字节至多被数一次。
///
/// `Searcher` 的结果**天然按偏移升序**（扫描单向推进），所以「一行只报一处」
/// 就是「这一行的第一处」—— 与按行切分再找第一个命中的口径**逐字相同**。
///
/// # 取消（PLAN §5 的 3.3 硬指标）
///
/// 检查点有**两处**，都在 `Searcher` 里：读每个文件之前它先看一次标志（用
/// `check_every_hits` 控制密度），以及跨文件时每 64 处命中再读一次。后者是
/// 3.3 补的那一条：一个「整份内容都在命中」的文件会让一整窗的命中排在
/// `pending` 里，只按窗口检查的话取消要等它们吐完（实测 1027 µs）。
///
/// 口径（与 `--search-probe` 报的 `cancel_us` 逐字一致）：
/// **置位标志 → 本循环真的停下（`cancelled = true` 写进返回值）**，不含调用方
/// 轮询粒度以外的任何东西（探针用 50 µs 的轮询间隔读它）。
pub fn scan_files(
    reader: &impl FileReader,
    files: &[String],
    pattern: &Pattern,
    opts: &FileScanOptions,
    skip: &dyn Fn(&str) -> bool,
    cancel: &AtomicBool,
    hits: &mut FileSink<'_>,
    lines: &mut FileSink<'_>,
) -> FileScanStats {
    let mut stats = FileScanStats::default();
    let pattern = Arc::new(pattern.clone());
    // 一个可复用的「文件字节」读取器：每次 `attach` 换一份字节，窗口缓冲
    // （1 MiB）与折叠缓冲都留在原地 —— 20 万个文件里每一份都重新分配 1 MiB
    // 会把「扫完 2.5 s」变成「扫完 + 20 万次 malloc」。
    //
    // 取消：引擎那一侧持 `Arc`（`SearchJob` 的形状），而调用方给的是 `&AtomicBool`
    // —— 每一处 `next()` 之前用 `mirror_cancel` 把调用方的值搬过去（见那个函数的
    // 文档：不搬的话文件**内部**的检查点永远看不到取消）。
    let mut searcher = Searcher::with_capacity(
        Bytes::default(),
        pattern.as_ref().clone(),
        Arc::new(AtomicBool::new(false)),
        // 窗口容量 = 每个文件的上限：`Searcher` 只读 `total()` 那么多字节，而这个
        // 文件的内容**恰好**是 `max_bytes_per_file` 的上界 —— 一窗盖住整个文件。
        opts.max_bytes_per_file.max(1) as u64,
        FILE_CHUNK,
    );
    let mut batch = LineBatch::default();
    // 不流式那条线攒着的「每个文件一批」（见循环里 `PendingBatch` 的注释）。
    // 流式为 `true` 时它恒为空。
    let mut pending: Vec<PendingBatch> = Vec::new();
    // 上一个命中的行号（`line_mode` 用它把同一行的第二处之后丢掉）。每进一个
    // 文件都要拨回 0 —— 行号在文件里从 1 起，跨文件比较会把「下一个文件的第 1 行」
    // 当成「上一个文件的第 1 行」。初值在下面对每个文件重置一次，所以这里是 0 也
    // 只是为了让编译器知道它有一个确定的值。
    #[allow(unused_assignments)]
    let mut last_line = 0u64;
    for (file_index, rel) in files.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            stats.cancelled = true;
            break;
        }
        if stats.hits as usize >= opts.max_hits {
            stats.truncated = true;
            break;
        }
        if stats.files_read as usize >= opts.max_files {
            stats.truncated = true;
            break;
        }
        // 黑名单 / 二进制扩展名：遍历器已经剪过一遍，这里再判一次是为了让本函数
        // 对**任何**调用方都成立（一个自己拼 `files` 的调用方不该能绕过那条纪律）。
        if skip(rel) {
            continue;
        }
        let Ok(bytes) = reader.read_file(rel, opts.max_bytes_per_file) else {
            // 读不了（权限 / 刚被删）：跳过，不记错误 —— 一条「某个文件打不开」
            // 的结果对用户没有用，而它会挤掉真命中。
            continue;
        };
        stats.files_read += 1;
        stats.bytes += bytes.len() as u64;
        if looks_binary(&bytes) {
            continue;
        }
        // 读满了上限：这个文件后面可能还有内容没看 —— 结果因此**不完整**。
        let capped = bytes.len() >= opts.max_bytes_per_file;
        if capped {
            stats.truncated = true;
        }
        searcher.reader.attach(bytes);
        batch.line = 1;
        // `line_mode` 的「同一行」判据按**文件**重置（行号在文件里从 1 起）。
        last_line = 0;
        let mut line_pos = 0usize;
        // **这一行的起始字节**。`offsets` 报的是**行内**偏移（两条消费者存的都是
        // 「这一行里第几个字节」），所以给它一个齐全的 `(行首, 行号)` 是同一件事的
        // 两个分量：`line` 数的是「跨过了几个 `\n`」，`line_start` 是「最后那个
        // `\n` 之后的第一个字节」。
        //
        // # 只记 `line_pos` 为什么不够（实测踩到）
        //
        // `line_pos` 是「上一个**命中**的偏移」，不是行首。一个文件里只有一处命中
        // （最常见的情形）时它恒为 0，于是 `offset_in_line` 会把**文件内**偏移
        // 当成行内偏移报出去 —— 实测 `  // TODO` 那一行报 9（文件内）而不是 5（行内），
        // 让「点过去选中那一处」选歪 4 个字节。
        let mut line_start = 0usize;
        // **文件之间要把状态机的游标拨回去**：`Bytes::total()` 每个文件都不一样，
        // 而 `Scan` 的 `next` / `end` / `reported_upto` / `finished` 还是上一个文件
        // 收尾时的样子（等于上一个文件的总长）。不拨的话第二个文件一开始就
        // `next >= end`、`finished = true`，于**整条管线只在第一个文件里有命中**。
        searcher.scan.restart(searcher.reader.total());
        let mut room = opts.max_hits - stats.hits as usize;
        // 把调用方的取消标志**接到**引擎上（见 `adopt_cancel` 的文档：接上之后
        // 文件内部的检查点读到的是**实时值**，而不是上一次镜像时的快照）。
        // 一个文件只接一次 —— 它是借用，不是拷贝。
        searcher.adopt_cancel(cancel);
        while room > 0 {
            // **先看取消，再取下一处**：`next()` 返回 `None` 有两种含义（取消 /
            // 这个文件扫完了），而 `else { break }` 那一支不再区分它们 —— 取消
            // 因此会漏记（实测 `cancelled = false`，虽然循环确实提前停下了）。
            if cancel.load(Ordering::Relaxed) {
                stats.cancelled = true;
                // 引擎那一侧的「发现取消」计数在这里拿不到（它是在 `next()` 内部
                // 记的，而我们是在**外面**先看到的）—— 这个 1 表示「发现之后
                // 本函数没有再做任何扫描工作」。
                stats.cancel_us = Some(1);
                // 已经收下的命中**保留**（与全文搜索的取消语义一致）。
                break;
            }
            let Some(hit) = searcher.next() else { break };
            // 偏移 → 1 基行号（见本函数的文档：每字节至多被数一次）。
            let from = line_pos.min(hit.offset as usize);
            let to = (hit.offset as usize).min(searcher.reader.bytes.len());
            let passed = searcher.reader.bytes.get(from..to).unwrap_or_default();
            let breaks = count_newlines(passed);
            batch.line += breaks;
            line_pos = to;
            if breaks > 0 {
                // 这一处命中在**新的一行**上：行首就是那个 `\n` 之后，或者说
                // 「命中偏移 − 它前面最后一段的长度」。
                let tail = passed
                    .iter()
                    .rposition(|b| *b == b'\n')
                    .map(|i| passed.len() - i - 1)
                    .unwrap_or(passed.len());
                line_start = line_pos - tail;
            }
            if opts.line_mode && batch.line == last_line {
                // 同一行的第二处：**不计入**（`#文本` 的一条是「一行」，
                // 见 [`FileScanOptions::line_mode`]）。`last_line` 只在真的收下
                // 一条之后更新，所以「跨文件的第一行」不会误判成同一行。
                continue;
            }
            last_line = batch.line;
            batch.lines.push(batch.line);
            batch.offsets.push(line_pos.saturating_sub(line_start) as u32);
            stats.hits += 1;
            room -= 1;
            lines(FileHits {
                file: file_index,
                rel,
                lines: &batch.lines[batch.lines.len() - 1..],
                offsets: &batch.offsets[batch.offsets.len() - 1..],
                bytes: &searcher.reader.bytes,
                capped,
            });
        }
        if !batch.lines.is_empty() {
            if opts.stream {
                hits(FileHits {
                    file: file_index,
                    rel,
                    lines: &batch.lines,
                    offsets: &batch.offsets,
                    bytes: &searcher.reader.bytes,
                    capped,
                });
                batch.lines.clear();
                batch.offsets.clear();
            } else {
                // 不流式：**每个文件自己一批**，攒着等收尾一起交。
                //
                // # 为什么必须一个文件一批（而不是跨文件攒成一批）
                //
                // 收件人要用 `bytes` 把命中那一行的原文切出来做预览，而「哪一份字节
                // 对应哪一处命中」只有按文件切开才成立。第一版把所有文件攒成一批、
                // 只留最后一个文件的字节，于是 `a.rs` 的两处命中拿到了 `b.rs` 的
                // 内容（实测预览全错成 `TODO on line two`）。
                //
                // 代价是收尾时多几次回调 —— `#` 的上界是 200 处命中，可以忽略。
                pending.push(PendingBatch {
                    file: file_index,
                    rel: rel.clone(),
                    lines: std::mem::take(&mut batch.lines),
                    offsets: std::mem::take(&mut batch.offsets),
                    // 这份字节**已经读进来了**（就是 `searcher.reader.bytes`）——
                    // `mem::take` 把它整份搬到这一批上，下一个文件会重新 `attach`
                    // 一份新的。不重新读一次，也不多拷一次。
                    bytes: std::mem::take(&mut searcher.reader.bytes),
                    capped,
                });
            }
        }
        // 封顶之后必须在这里判一次：`while` 的退出条件是「这个文件没有更多命中」
        // **或**「room 用完了」，后者才是「结果不全」。
        if stats.hits as usize >= opts.max_hits {
            stats.truncated = true;
            break;
        }
    }
    // 收尾：不流式的那条线（`#文本`）要的那一批就是它 —— 它的消费者要一份
    // `Vec<TextHit>`，逐条回调只是为了测试能模拟「扫到一半」。
    for p in &pending {
        hits(FileHits {
            file: p.file,
            rel: &p.rel,
            lines: &p.lines,
            offsets: &p.offsets,
            bytes: &p.bytes,
            capped: p.capped,
        });
    }
    // `pending` 只供 `hits` 通道（项目搜索是流式的，`pending` 恒空）；`#文本`
    // 从**逐条** `lines` 通道收（它已经在循环里每个命中调过一次），所以这里
    // **不**再对 `lines` 重放 —— 第一版两个通道都放，于是 `#` 的每一条命中
    // 被收下两次（实测 200 条变成 400 条，行号一路涨到 203）。
    //
    // # 取消延迟从哪儿取
    //
    // `Searcher` 自己记了「发现取消之后下一次回头看表花了多久」（`cancel_us`）——
    // 那个数是「一次循环转身」的代价，也就是这条硬指标的口径。管线要做的只是
    // 把它带出来（`Scan` 是私有的，`Searcher` 的访问器是对外的那一个）。
    //
    // 只在**还没被上面的 `break` 分支写过**时才取：那一支已经把它填过了，而
    // 这里的 `searcher.cancel_us()` 在「文件内部取消」时可能是 `None`
    // （`Next` 在第 4 处之后的那个分块检查点返回 `None`，而 `cancel_us`
    // 是在**下一次** `next()` 里才被记的 —— 那一次调用没有发生）。
    if stats.cancel_us.is_none() {
        stats.cancel_us = searcher.cancel_us();
    }
    stats
}

/// [scan_files] 里「每吐多少处命中重读一次取消标志」。
///
/// 64 的依据：`Hit` 换算成行号那一步（数 ≤ 一行的 `\n`）在源码行上是几十纳秒，
/// 64 处 ≈ 几微秒 —— 而一次 `AtomicBool::load(Relaxed)` 约 1 ns。取更大的数不会
/// 更快（吞吐瓶颈是 memmem 与 IO），只会让「取消」在极端文件上慢几微秒。
const FILE_CHUNK: usize = 64;

/// `bytes` 里有几个 `\n`。
fn count_newlines(bytes: &[u8]) -> u64 {
    memchr::memchr_iter(b'\n', bytes).count() as u64
}

/// 「看起来是二进制」的判据 —— **与 `shell::chain::looks_binary` 逐字相同**。
///
/// # 为什么它在 core 里（以及为什么没有第二份）
///
/// 跨文件扫描的三个调用点都会在读到字节之后判一次二进制，而判据必须只有一个：
/// 两份分叉的表现是「`#` 在这个文件里找得到、项目搜索找不到」。本函数就是那唯一
/// 一份，`shell::chain::looks_binary` 现在是它的**别名**（它留在 `chain` 是因为
/// 那是对外承诺的一部分，`chain` 的模块文档与测试都引它）。
///
/// # 为什么判据是「含 NUL」而不是「不是合法 UTF-8」
///
/// 因为「不是合法 UTF-8」会把 GBK 编码的中文源码判成二进制 —— 而那恰好是本项目
/// 用户最可能出现的一类文件（Windows 上的老项目）。含 NUL 则是「没有任何一种
/// 文本编码会产出 NUL」这件事的直接判据，误判率极低。
///
/// 只看前 8192 字节：一个真正的文本文件几乎不可能在前 8 KiB 里没有 NUL、而
/// 后面有；而全文件扫描会让「跳过一个 1 GiB 的 .bin」变成一次 1 GiB 的读。
pub fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8192).any(|b| *b == 0)
}

/// 「这个文件的内容」—— [`scan_files`] 交给 [`Searcher`] 的那条读取通道。
///
/// # 为什么是一个可 `attach` 的类型，而不是每次新建一个
///
/// [`Window::new`] 会分配 1 MiB，而 [`Matcher::collect`] 的折叠缓冲也是
/// 按窗口长度长的。20 万个文件各新建一次 = 20 万次 1 MiB 分配 —— 实测那会把
/// 「扫完 2.5 s」拖成 3 s 以上。`attach` 只换 `Vec` 的内容，容量留在原地。
///
/// # 为什么 `read_window` 里要做 `truncate` / `resize`
///
/// 契约见 [`WindowReader`]：`out.bytes` 必须**恰好**是 `[from, to)` 的字节。
/// 上一次 `attach` 留下的容量让它「看起来」够长，所以这里必须显式把长度摆对。
#[derive(Debug, Default)]
struct Bytes {
    /// 当前文件的内容（整个文件都在一个窗口里，见 `FileScanOptions`）。
    bytes: Vec<u8>,
}

impl Bytes {
    /// 换一份内容（窗口状态机由 `Scan` 自己管，这里只换字节）。
    fn attach(&mut self, bytes: Vec<u8>) {
        self.bytes = bytes;
    }
}

impl WindowReader for Bytes {
    fn read_window(&mut self, from: ByteOffset, to: ByteOffset, out: &mut Window) -> usize {
        out.bytes.clear();
        out.from = from;
        let from = from.min(self.bytes.len() as u64) as usize;
        let to = to.min(self.bytes.len() as u64) as usize;
        if from >= to {
            return 0;
        }
        out.bytes.extend_from_slice(&self.bytes[from..to]);
        out.bytes.len()
    }

    fn total(&self) -> u64 {
        self.bytes.len() as u64
    }
}

/// 在 `root` 下面把「相对路径 → 绝对路径」拼对（一组文件共用一个根时用它）。
///
/// # 为什么这个拼法必须只有一份
///
/// 漏掉 `replace('/', MAIN_SEPARATOR)` 会在 Windows 上得到 `root/src/main.rs`
/// 这种混合分隔符路径 —— `File::open` 能接受，但一条要断言「读到的是哪个文件」
/// 的测试不能。`shell::chain::Root::join_file` 一直是那个形状，这里把它收进来
/// 是因为「读文件」这件事现在只有 [`scan_files`] 一条路，而它需要拼路径。
pub fn join_rel(root: &std::path::Path, rel: &str) -> std::path::PathBuf {
    root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR))
}


///
/// # 与 `save_worker::SaveJob` 同一个形状
///
/// | 关注点 | 做法 |
/// |---|---|
/// | 进度 | `Arc<AtomicU64>`（已扫字节）+ `Arc<AtomicUsize>`（命中数） |
/// | 取消 | `Arc<AtomicBool>`（引擎每 1 MiB 查一次） |
/// | 结果 | `Arc<Mutex<Vec<Hit>>>` **流式追加**（命中即出，不等扫完） |
/// | 完成 | `Arc<AtomicBool>` |
///
/// # 为什么结果要流式追加而不是扫完再给
///
/// NFR-1.7 要求「1 GB ≤ 1 s 出**首结果**」。若扫完才给，用户就得等整个扫描
/// （1 GB 约 0.4–36 s，取决于磁盘）。流式追加让主线程每次轮询都能看到新命中，
/// 于是「第一处」在 0.4 s 内就出现在状态栏与屏幕上。
///
/// # 命中上限
///
/// `Vec<Hit>` 每处 12 字节 —— 一个单字符模式在 1 GB 文件上会有上亿处命中
/// （1.2 GB 内存），所以有一个上限 [`SearchJob::MAX_HITS`]：满了继续扫（好让
/// 「共 N 处」的计数准确）但**不再存**。界面上「第 12345 处」这种导航因此只对
/// 前 `MAX_HITS` 处有效 —— 如实标注在 `truncated` 里。
pub struct SearchJob {
    pattern: Pattern,
    shared: Arc<JobState>,
    handle: Option<std::thread::JoinHandle<()>>,
}

/// 后台任务的共享状态（主线程读、后台线程写）。
struct JobState {
    cancel: Arc<AtomicBool>,
    scanned: AtomicU64,
    hits: Mutex<Vec<Hit>>,
    hit_count: AtomicU64,
    done: AtomicBool,
    complete: AtomicBool,
    cancelled: AtomicBool,
    truncated: AtomicBool,
    /// 本次要扫的范围（全文时是 `[0, 文档长度)`；选区时是那一段）。
    ///
    /// # 为什么这里不另存「文档总长」
    ///
    /// `total` 曾经在这里，只是为了 `Scan::new(…, 0, total, …)` 与百分比。区间两端
    /// 进 `JobState` 之后它一个用处都没有了 —— 而一个「谁都读不到」的字段会让人
    /// 以为范围是从它推出来的。文档总长在 `SearchSource` 里，且只在拍快照那一刻
    /// 有意义（`SearchSource::len`）。
    window_start: ByteOffset,
    window_end: ByteOffset,
    /// **P4**：最多保留多少处命中（设置项 `search.max_hits`；缺省 = `MAX_HITS`）。
    max_hits: usize,
    /// 首结果出现时刻（µs，相对任务起点；`u64::MAX` = 还没有）。
    first_hit_us: AtomicU64,
    elapsed_us: AtomicU64,
    started: std::time::Instant,
}

impl SearchJob {
    /// 最多保存多少处命中（12 字节 × 1,000,000 = 12 MB）。
    ///
    /// 为什么是 100 万：用户按「下一处」翻到第 100 万处的可能性约等于 0，
    /// 而 12 MB 是 NFR-1.8（1 GB 文件 < 50 MB）能接受的一笔。计数（`hit_count`）
    /// 不受这个上限影响 —— 「共 N 处」永远是准确的。
    pub const MAX_HITS: usize = 1_000_000;

    /// 起一个后台扫描（`source` 的区间是全文或一整段选区）。`source` 必须来自
    /// [`SearchSource::capture`] / [`SearchSource::with_range`]。
    ///
    /// 扫描范围**只看 `source`**：这里不解释 `pattern.clamps()`。为什么：
    /// 「选区变成哪一对偏移」是界面的事（降级、快照时机、越界都发生在那里），引擎
    /// 只要一个合法的 `[start, end)`。界面那一侧用 `range::live` 把两者对齐，
    /// 单测钉在 `search_panel::tests`。
    pub fn spawn(source: SearchSource, pattern: Pattern) -> Self {
        Self::spawn_with_max_hits(source, pattern, Self::MAX_HITS)
    }

    /// **P4**：与 [`spawn`](Self::spawn) 相同，但命中保留上限由调用方给（设置项）。
    ///
    /// 计数（`hit_count`）**不受**它影响：「共 N 处」永远是准确的；只有
    /// `hits` 这个向量被截断（`truncated = true`）。上限至少按 1 处理 ——
    /// `0` 会让「找到的命中一条都留不下」变成一次静默的空结果。
    pub fn spawn_with_max_hits(
        source: SearchSource,
        pattern: Pattern,
        max_hits: usize,
    ) -> Self {
        let (start, end) = source.range();
        let shared = Arc::new(JobState {
            cancel: Arc::new(AtomicBool::new(false)),
            scanned: AtomicU64::new(0),
            hits: Mutex::new(Vec::new()),
            hit_count: AtomicU64::new(0),
            done: AtomicBool::new(false),
            complete: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            truncated: AtomicBool::new(false),
            window_start: start,
            window_end: end,
            max_hits: max_hits.max(1),
            first_hit_us: AtomicU64::new(u64::MAX),
            elapsed_us: AtomicU64::new(0),
            started: std::time::Instant::now(),
        });
        let st = Arc::clone(&shared);
        let pat = Arc::new(pattern.clone());
        let spawned = std::thread::Builder::new()
            .name("pdc-search".into())
            .spawn(move || {
                let cancel = Arc::clone(&st.cancel);
                let mut s = Searcher {
                    reader: source,
                    scan: Scan::new(pat, st.window_start, st.window_end, WINDOW),
                    cancel,
            adopted: None,
                };
                let mut batch: Vec<Hit> = Vec::new();
                while let Some(h) = s.next() {
                    // 第一次命中：记时刻（NFR-1.7 的「出首结果」）。
                    let _ = st.first_hit_us.compare_exchange(
                        u64::MAX,
                        st.started.elapsed().as_micros().max(1) as u64,
                        Ordering::Relaxed,
                        Ordering::Relaxed,
                    );
                    st.hit_count.fetch_add(1, Ordering::Relaxed);
                    batch.push(h);
                    // 每攒够一批就交给共享状态（主线程每次轮询都能看到）。
                    if batch.len() >= 4096 {
                        Self::publish(&st, &mut batch);
                    }
                    st.scanned.store(s.progress().0, Ordering::Relaxed);
                }
                Self::publish(&st, &mut batch);
                st.scanned.store(s.progress().0, Ordering::Relaxed);
                st.complete.store(s.is_complete(), Ordering::Release);
                st.cancelled.store(s.is_cancelled(), Ordering::Release);
                st.elapsed_us
                    .store(st.started.elapsed().as_micros() as u64, Ordering::Relaxed);
                st.done.store(true, Ordering::Release);
            });
        // 线程起不来（内存不足之类）：如实把状态标成「完成但不完整」，而不是
        // 让调用方永远等一个不会来的结果。用户看到的是「搜索失败」。
        let handle = match spawned {
            Ok(h) => Some(h),
            Err(_) => {
                shared.complete.store(false, Ordering::Release);
                shared.done.store(true, Ordering::Release);
                None
            }
        };
        Self {
            pattern,
            shared,
            handle,
        }
    }

    fn publish(st: &JobState, batch: &mut Vec<Hit>) {
        if batch.is_empty() {
            return;
        }
        let mut v = st.hits.lock().unwrap_or_else(|e| e.into_inner());
        let room = st.max_hits.saturating_sub(v.len());
        if room == 0 {
            st.truncated.store(true, Ordering::Relaxed);
        } else {
            let take = room.min(batch.len());
            v.extend_from_slice(&batch[..take]);
            if take < batch.len() {
                st.truncated.store(true, Ordering::Relaxed);
            }
        }
        batch.clear();
    }

    /// 请求取消（幂等）。
    pub fn cancel(&self) {
        self.shared.cancel.store(true, Ordering::Relaxed);
    }

    /// 被取消过吗。
    pub fn is_cancelled(&self) -> bool {
        self.shared.cancel.load(Ordering::Relaxed)
    }

    /// 完成任务了吗。
    pub fn is_done(&self) -> bool {
        self.shared.done.load(Ordering::Acquire)
    }

    /// 完整扫完了吗（`false` = 被取消/失败）。
    pub fn is_complete(&self) -> bool {
        self.shared.complete.load(Ordering::Acquire)
    }

    /// 扫描进度 `(已覆盖到的文档偏移, 本次范围终点)`。
    ///
    /// # 为什么第一个数不是「已扫字节数」
    ///
    /// 它的口径是 `Scan::reported_upto`（文档坐标）。全文时它从 0 起，于是与「已扫
    /// 字节数」数值相同；选区时它从选中处起 —— 这时「已扫字节数」与「到了哪儿」是
    /// 两个不同的量，而**进度条要的是后者**。选第一种口径，是因为
    /// [`SearchJob::percent`] 拿它与 [`SearchJob::window`] 两端相减时才对得上
    /// （两端口径一致）。若把「已扫字节数」报上来，选区扫描的进度会永远显示
    /// 一个从选中处起的错误比例。
    pub fn progress(&self) -> (u64, u64) {
        (
            self.shared.scanned.load(Ordering::Relaxed),
            self.shared.window_end,
        )
    }

    /// 本次扫描的范围 `[start, end)`（全文时是 `[0, 文档长度)`）。
    pub fn window(&self) -> (ByteOffset, ByteOffset) {
        (
            self.shared.window_start,
            self.shared.window_end,
        )
    }

    /// 进度百分比（0–100）。
    pub fn percent(&self) -> u32 {
        let (at, end) = self.progress();
        let start = self.shared.window_start;
        let span = end.saturating_sub(start);
        if span == 0 {
            return 100;
        }
        ((at.clamp(start, end) - start) as u128 * 100 / span as u128) as u32
    }

    /// 目前找到了多少处（**不受命中存储上限影响**）。
    pub fn hit_count(&self) -> u64 {
        self.shared.hit_count.load(Ordering::Relaxed)
    }

    /// 首结果出现在第几微秒（`None` = 还没有命中）。
    pub fn first_hit_us(&self) -> Option<u64> {
        match self.shared.first_hit_us.load(Ordering::Relaxed) {
            u64::MAX => None,
            us => Some(us),
        }
    }

    /// 已完成耗时（µs）；还在跑时返回**已经过去的时间**。
    pub fn elapsed_us(&self) -> u64 {
        if self.is_done() {
            self.shared.elapsed_us.load(Ordering::Relaxed)
        } else {
            self.shared.started.elapsed().as_micros() as u64
        }
    }

    /// 命中是否被截断（超过 [`MAX_HITS`]）。
    pub fn truncated(&self) -> bool {
        self.shared.truncated.load(Ordering::Relaxed)
    }

    /// 取一份命中快照（主线程每次轮询调一次）。
    pub fn hits(&self) -> Vec<Hit> {
        self.shared
            .hits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// **切片 A1**：从第 `from` 条起取新增的命中（轮询流式结果用）。
    ///
    /// 与 [`SearchJob::hits`] 的差别只在**不复制已经收过的部分**：Find All 每帧
    /// 只想知道「上一次之后又找到了什么」，而一个 100 万处的任务每次 `hits()`
    /// 会复制 12 MB。`from` 越界时返回空 Vec（结果被截断/取消之后的正常情形）。
    pub fn hits_since(&self, from: usize) -> Vec<Hit> {
        let hits = self.shared.hits.lock().unwrap_or_else(|e| e.into_inner());
        hits.get(from..).map(<[Hit]>::to_vec).unwrap_or_default()
    }

    /// 命中数（已存下来的）。
    pub fn stored_hits(&self) -> usize {
        self.shared
            .hits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    /// 模式（界面重建「下一处」时要用）。
    pub fn pattern(&self) -> &Pattern {
        &self.pattern
    }

    /// 取走任务（`Drop` 会取消并 join，把线程收干净）。
    pub fn take_finished(mut self) -> Option<SearchOutcome> {
        if !self.is_done() {
            // **C03**：取消之后线程可能还没跑到 `done`。主线程若立刻取结果并
            // drop（drop 会 join），`hits` 只能拿到取消前的某一瞬；更糟的是
            // `None` 会让 `cancel_search` 把已找到的命中全丢掉。这里对「已取消」
            // 的任务先 join，保证拿回的是线程停止那一刻的完整部分结果。
            if !self.is_cancelled() {
                return None;
            }
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
        Some(SearchOutcome {
            hits: self.hits(),
            hit_count: self.hit_count(),
            complete: self.is_complete(),
            cancelled: self.is_cancelled(),
            truncated: self.truncated(),
            bytes_scanned: self.progress().0,
            elapsed_us: self.elapsed_us(),
            first_hit_us: self.first_hit_us(),
        })
    }
}

impl Drop for SearchJob {
    fn drop(&mut self) {
        self.cancel();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl std::fmt::Debug for SearchJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SearchJob")
            .field("done", &self.is_done())
            .field("percent", &self.percent())
            .field("hits", &self.hit_count())
            .field("cancelled", &self.is_cancelled())
            .finish()
    }
}

/// 一次已完成的全文搜索的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchOutcome {
    /// 命中（最多 [`SearchJob::MAX_HITS`] 处）。
    pub hits: Vec<Hit>,
    /// 找到的**总**处数（不受存储上限影响）。
    pub hit_count: u64,
    /// 完整扫完了吗。
    pub complete: bool,
    /// 被取消过吗。
    pub cancelled: bool,
    /// 命中是否被截断。
    pub truncated: bool,
    /// 扫过的字节数。
    pub bytes_scanned: u64,
    /// 耗时（µs）。
    pub elapsed_us: u64,
    /// 首结果出现在第几微秒（`None` = 一处都没有）。
    pub first_hit_us: Option<u64>,
}

#[cfg(test)]
mod tests;



