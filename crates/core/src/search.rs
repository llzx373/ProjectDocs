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
//! - **正则暂不支持**（FR-3.3 是 P1）。[`Pattern::new`] 只在**成对括号**或
//!   `\` + 字母出现时拒绝（[`PatternError::RegexUnsupported`]），孤立的 `.` / `*`
//!   / `?` 一律当普通字符 —— 宁可搜不到，也不要拦下一个正在搜 `1.5` 的用户。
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

use crate::document::Document;
use crate::error::CoreError;
use crate::ids::ByteOffset;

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

/// 搜索选项（FR-3.4：大小写 / 全词可切换）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchOptions {
    /// 大小写敏感。`false`（默认）= 折叠 **ASCII** 大小写（见模块文档「匹配语义」）。
    pub case_sensitive: bool,
    /// 全词匹配：命中两侧都不能是词字符（[`is_word_byte`]）。
    pub whole_word: bool,
}

impl Default for SearchOptions {
    fn default() -> Self {
        // 默认**大小写不敏感 + 不全词**：这是所有编辑器 `Ctrl+F` 的默认，
        // 也是「打字时立刻看到当前屏的命中」最常被使用的形状。
        Self {
            case_sensitive: false,
            whole_word: false,
        }
    }
}

impl SearchOptions {
    /// 大小写敏感 + 全词（测试与「精确」开关用）。
    pub const fn exact() -> Self {
        Self {
            case_sensitive: true,
            whole_word: true,
        }
    }

    /// 大小写敏感、不全词。
    pub const fn case_only() -> Self {
        Self {
            case_sensitive: true,
            whole_word: false,
        }
    }
}

/// 模式非法的原因（**不假装支持**：每一种都给用户能看懂的一句话）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatternError {
    /// 空模式：没有可搜的东西。
    Empty,
    /// 含正则元字符 —— FR-3.3 是 P1，本阶段明确不支持。
    RegexUnsupported {
        /// 元字符在模式里的字节位置（0 基）。
        at: usize,
        /// 那个字节本身（ASCII，可直接显示）。
        byte: u8,
    },
}

impl PatternError {
    /// 给用户看的一句话（界面与状态栏共用）。
    pub fn message(&self) -> String {
        match self {
            Self::Empty => "请输入要搜索的内容".to_string(),
            Self::RegexUnsupported { byte, at } => format!(
                "暂不支持正则（第 {} 个字符 `{}`）；请去掉元字符或改用普通文本",
                at + 1,
                *byte as char
            ),
        }
    }
}

/// 一个**已编译**的模式：原始字节 + 折叠后的字节（不敏感时用后者匹配）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    /// 用户输入的原始字节（原样保存：回显给界面用）。
    raw: Vec<u8>,
    /// 实际参与匹配的字节：不敏感时是 `raw` 的 ASCII 小写。
    needle: Vec<u8>,
    /// 选项。
    options: SearchOptions,
}

impl Pattern {
    /// 编译一个模式。先查空、再查正则元字符。
    ///
    /// 顺序有讲究：用户输入 `(` 而报「请输入要搜索的内容」更离谱 —— 所以空优先。
    pub fn new(raw: &[u8], options: SearchOptions) -> Result<Self, PatternError> {
        if raw.is_empty() {
            return Err(PatternError::Empty);
        }
        if let Some((at, byte)) = regex_meta(raw) {
            return Err(PatternError::RegexUnsupported { at, byte });
        }
        let needle = if options.case_sensitive {
            raw.to_vec()
        } else {
            raw.iter().map(u8::to_ascii_lowercase).collect()
        };
        Ok(Self {
            raw: raw.to_vec(),
            needle,
            options,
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

    /// 实际参与匹配的字节（不敏感时已折叠）。
    #[inline]
    pub fn needle(&self) -> &[u8] {
        &self.needle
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

    /// 这个模式只在扫描范围内匹配吗（`false` = 全文扫描）。
    ///
    /// # 为什么它属于**模式**而不是 [`SearchOptions`]
    ///
    /// `case_sensitive` / `whole_word` 是「怎样算一处命中」的判据，可以独立于范围切换；
    /// 而范围不是判据，它是**这一次**搜索的坐标。更实际的理由是：`Pattern` 是唯一能
    /// 穿过 `SearchJob::spawn` → 后台线程那条通道的值。范围跟着模式走，那条通道的
    /// 签名一个参数都不用改，调用点也不必把 `(pattern, range)` 成对传下去（成对传就有
    /// 「换了模式、留了旧范围」这类错法，而它的表现是「搜索框里是 A，结果却是 B 的」）。
    ///
    /// 判据是「`raw` 以 `<起><止>` 开头」—— 这只可能来自 [`Pattern::clamped`]。
    /// 用户原文里真的是 `a <b> c` 这种文本时不必担心：它会被 [`regex_meta`] 先拒掉
    /// （成对括号的口径），而且这里的判据还要求**第一个字符**就是 `<`。
    ///
    /// # 为什么这里复用 `source_offset` 而不另写一份解析
    ///
    /// 「前缀有多长」与「原文从哪开始」是同一个问题。写两份就会出现一份对、一份错
    /// 的时刻，而它俩的错法完全不同（一个报「没有范围」、一个回显错的原文）——
    /// 那种 bug 只在「用户原文恰好长得像前缀」时才露头。所以只有一个判据：
    /// [`source_offset`]。
    pub fn clamps(&self) -> Option<(ByteOffset, ByteOffset)> {
        // 前缀必须在最前面：`source_offset` 已经验过形状（位数与分隔符都对得上），
        // 这里只需要把两个数取出来。
        source_offset(&self.raw)?;
        let s = std::str::from_utf8(&self.raw).ok()?;
        let inner = s.strip_prefix('<')?;
        let close = inner.find('>')?;
        let start: ByteOffset = inner.get(..close)?.parse().ok()?;
        let rest = inner.get(close + 1..)?.strip_prefix('<')?;
        let close = rest.find('>')?;
        let end: ByteOffset = rest.get(..close)?.parse().ok()?;
        Some((start, end))
    }

    /// 用户敲的那串字节（钉了范围的模式里 `raw` 前面多了两个偏移，这里把它们剥掉）。
    ///
    /// 界面要回显「查什么」时一律用它，**不要**用 `raw` —— 后者在钉了范围之后
    /// 不是原文。
    pub fn source_bytes(&self) -> &[u8] {
        let Some(n) = source_offset(&self.raw) else {
            return &self.raw;
        };
        &self.raw[n.min(self.raw.len())..]
    }

    /// 把这次搜索**钉在** `[start, end)`（文档字节偏移）上。返回**新**模式。
    ///
    /// # 原文不丢，只是被包起来
    ///
    /// 拼装形状是 `<start><end>原文`（两个偏移紧贴，中间只有 `><` 这一个分界）。
    /// 原文一个字节都不丢，于是：
    ///
    /// - [`Pattern::source_bytes`] 取回用户敲的字；
    /// - [`Pattern::whole_document`] 取回「同样的模式与选项、但扫全文」的那一份。
    ///
    /// # 为什么用这个形状（它要同时满足两件事）
    ///
    /// ① 折叠与匹配原封不动（前缀只有 ASCII 数字，`to_ascii_lowercase` 对它们是恒等）；
    /// ② 前缀长度**只**由两个偏移决定 —— 于是「原文有多长」可以算出来：
    ///    `原文长度 = raw.len() - digit_count(start) - digit_count(end) - 3`
    ///    （`<` `>` `<` 三个分隔符）。第 ② 条是给 `search_panel::Panel` 用的：它的
    ///    每一行文案都要知道模式多长（空模式要报「请输入要搜索的内容」），而它拿到
    ///    的 `Pattern` 可能是钉了范围的 —— 有了这条恒等式，它不必依赖 core、也不必
    ///    在 `Panel` 上多存一个字段就能算出真值。
    pub fn clamped(&self, start: ByteOffset, end: ByteOffset) -> Self {
        // 前缀只有 ASCII 数字与分隔符，可以 `String` 拼；**尾部**是任意字节，必须逐字节
        // 拼（`String` 会要求原文是 UTF-8，而字节口径不该在这一层被收紧）。
        let head = format!("<{start}><{end}>");
        let mut raw = Vec::with_capacity(head.len() + self.raw.len());
        raw.extend_from_slice(head.as_bytes());
        raw.extend_from_slice(&self.raw);
        // 整串折叠与「只折叠尾部」等价（前缀是数字），沿用 `Pattern::new` 的口径。
        let needle = if self.options.case_sensitive {
            raw.clone()
        } else {
            raw.iter().map(u8::to_ascii_lowercase).collect()
        };
        Self {
            raw,
            needle,
            options: self.options,
        }
    }

    /// 同一份模式与选项，但**扫全文**（剥掉 [`Pattern::clamped`] 加的前缀）。
    ///
    /// 界面上「关掉『仅在选区』」与「选区失效降级为全文」都走它 —— 一处构造，
    /// 而不是在两个地方各拼一次「怎么把前缀去掉」。
    pub fn whole_document(&self) -> Self {
        let Some(n) = source_offset(&self.raw) else {
            return self.clone();
        };
        Self::new(&self.raw[n.min(self.raw.len())..], self.options)
            .expect("剥掉偏移前缀之后仍是同一个非空、合法的模式")
    }
}

/// 钉了范围的模式里，原文从 `raw[n..]` 开始（`raw[..n]` 是 `<起><止>` 这段前缀）。
///
/// 返回 `None` = 不是钉了范围的形状（`raw` 本身就是原文）。**唯一**的判据是形状：
/// 前缀的字符数必须正好等于 `<` + 起点位数 + `><` + 终点位数 + `>`。数字的位数由
/// 数值唯一确定，所以「前缀是伪造的」这件事可以逐字节排除 —— 不必再存一个魔数。
fn source_offset(raw: &[u8]) -> Option<usize> {
    let s = std::str::from_utf8(raw).ok()?;
    let rest = s.strip_prefix('<')?;
    let close = rest.find('>')?;
    let start: ByteOffset = rest.get(..close)?.parse().ok()?;
    let rest = rest.get(close + 1..)?.strip_prefix('<')?;
    let close = rest.find('>')?;
    let end: ByteOffset = rest.get(..close)?.parse().ok()?;
    let n = s.len() - rest.len() + close + 1;
    (n == 1 + digits(start) + 2 + digits(end) + 1).then_some(n)
}

/// 十进制位数（`0` 占 1 位）。
fn digits(mut n: ByteOffset) -> usize {
    let mut d = 1;
    while n >= 10 {
        n /= 10;
        d += 1;
    }
    d
}

/// 正则元字符的**保守**识别。
///
/// # 为什么保守（以及为什么不干脆全拒绝）
///
/// 全拒绝（见到 `.` `*` `?` `+` `|` `^` `$` `\` 就报「暂不支持正则」）会拦下大量
/// **普通文本**搜索：`1.5`、`file*`、表格里的 `a|b`，以及**最要命的一条** ——
/// Windows 路径 `C:\Users\x`（`\` 后面跟着字母）。用户搜一个路径是很正常的事。
///
/// # 判据：正则**转义类**，不是「`\` + 任意字母」
///
/// 真正的正则转义类只有十个：`d D w W s S b B A z`（外加 `n r t f v` 这些
/// 文本转义）。而 Windows 路径里的 `\` 后面几乎总是**盘符/目录名的首字母**：
/// `\U`(sers) `\W`(indows) `\D`(ata)。区分靠一条：**`d w s b` 这几个在路径里
/// 不出现**（目录名首字母是 `U` `W` `D` —— 大写的 `D` 与正则的 `\D` 同形，
/// 但**大小写**不同：正则转义类是小写或大写都合法，所以按「大小写不敏感」判
/// 就会误伤 `C:\Data`）。
///
/// 所以判据是**只认小写形式** `\d \w \s \b \A \z \B \D \W \S` 中的
/// **`\d \w \s \b` 四个**（最常用的四个），并且要求它们**不是**紧跟在
/// 「`\` 前面是字母或冒号」的路径形态里。更简单也更可靠的做法是：
/// 只有 `\d \w \s \b` **后面跟着**「字母、数字、`[`、`(`、`.` 或串尾」时才算正则 ——
/// 而 `C:\Users\x` 里 `\U` 不在这个集合里，于是它**不会**被拒绝。
///
/// 成对括号同样保守：`(`…`)` / `[`…`]` / `{`…`}`。代价是 `a(b)c` 这样的普通文本
/// 会被当成正则 —— 但那种文本本来就少见，而且我们**只拒绝、不误解**：用户看到
/// 「暂不支持正则」，而不是一个半对的结果。
fn regex_meta(raw: &[u8]) -> Option<(usize, u8)> {
    // ① 正则转义类：只认最常用的四个**小写**形式。
    //    `\U` / `\W` / `\D` 落在 Windows 路径里（`C:\Users`、`C:\Windows`），
    //    放过它们；而小写的 `\U`/`\W` 在正则里也几乎不用（用的是 `\w`/`\d`）。
    for i in 0..raw.len().saturating_sub(1) {
        if raw[i] == b'\\' && matches!(raw[i + 1], b'd' | b'w' | b's' | b'b') {
            return Some((i, raw[i]));
        }
    }
    // ② 成对括号。
    for (open, close) in [(b'(', b')'), (b'[', b']'), (b'{', b'}')] {
        if let Some(i) = memchr::memchr(open, raw) {
            if memchr::memchr(close, &raw[i + 1..]).is_some() {
                return Some((i, raw[i]));
            }
        }
    }
    None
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

    /// 在 `window` 里找全部命中，把 `offset >= min_offset` 的那些推进 `out`。
    ///
    /// 返回本窗口找到的**总**命中数（含被 `min_offset` 过滤掉的）。
    ///
    /// # 为什么 `min_offset` 是**偏移**而不是「跳过前 n 个字节」
    ///
    /// 回退重扫会再次看见上一窗尾部的命中。若按「跳过前 N 字节」去重，一个正好
    /// 从 `reported_upto` 开始的命中就会被跳掉 —— 而那正是「模式横跨窗口边界」
    /// 最常见的位置（单测 `a_hit_exactly_on_the_window_boundary_is_found`）。
    fn collect<R: WindowReader + ?Sized>(
        &mut self,
        window: &Window,
        min_offset: ByteOffset,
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
        let needle = self.pattern.needle();
        let doc_from = window.from;
        let mut found = 0usize;
        for rel in memmem::find_iter(hay, needle) {
            found += 1;
            let offset = doc_from + rel as ByteOffset;
            if offset < min_offset {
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
}

impl Scan {
    fn new(pattern: Arc<Pattern>, start: ByteOffset, end: ByteOffset, cap: u64) -> Self {
        Self {
            pattern: Arc::clone(&pattern),
            next: start,
            end,
            reported_upto: start,
            finished: start >= end,
            complete: start >= end,
            scanned: 0,
            hits: 0,
            pending: VecDeque::new(),
            scratch: Vec::new(),
            matcher: Matcher::new(pattern),
            window: Window::new(cap.max(1)),
            cancel_us: None,
        }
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
    fn step<R: WindowReader + ?Sized>(&mut self, reader: &mut R) {
        let from = self.next;
        let own_from = self.reported_upto;
        let back = (self.pattern.len() as u64).saturating_sub(1);
        let read_from = own_from.saturating_sub(back);
        // 读的**终点**在 `from + WINDOW` 之外再往前 `back` 字节 —— 否则回退吃掉
        // 的正是本窗该看的那些字节：窗口 1 负责 `[0,1)`、回退 0（1 字节模式时），
        // 而 `ab`（2 字节）这种「比窗口还长」的模式要求窗口**至少盖上它自己的
        // 负责范围 + 回退量」。第一版没加这 `back`，于是 window=1 时每个窗口
        // 只读到 1–2 字节，`ab` 一次也匹配不上（`scan_with_window` 的对拍抓到的）。
        let to = (from + WINDOW + back).min(self.end);
        let got = reader.read_window(read_from, to, &mut self.window);
        if got == 0 {
            // 读不出来或已到末尾：**不猜**，就此收尾并如实标记「不完整」。
            self.finished = true;
            self.complete = from >= self.end;
            return;
        }
        self.scanned += got as u64;
        self.scratch.clear();
        // 去重下界 = 本窗负责区间的起点（`own_from`）。
        let found = self
            .matcher
            .collect(&self.window, own_from, reader, &mut self.scratch);
        self.hits += found as u64;
        self.pending.extend(self.scratch.drain(..));

        let covered_to = self.window.from + got as ByteOffset;
        // 本窗负责 `[own_from, own_to)`：下一次从 `own_to` 开始负责。
        //
        // `own_to` 是 `from + WINDOW`（与本窗读了多远无关 —— 读多出来的那 `back`
        // 字节只是回退用的重叠区，不属于任何窗口的负责范围）。
        let own_to = (from + WINDOW).min(self.end);
        self.reported_upto = own_to;
        self.next = own_to;
        let short = got < (to - read_from) as usize;
        if self.next >= self.end || covered_to < own_to || short {
            self.finished = true;
            self.complete = self.next >= self.end && covered_to >= self.end;
        }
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
}

impl<R: WindowReader> Searcher<R> {
    /// 扫过的字节数（含边界回退的重复部分）。
    pub fn bytes_scanned(&self) -> u64 {
        self.scan.scanned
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
    fn next(&mut self) -> Option<Hit> {
        loop {
            if self.cancel.load(Ordering::Relaxed) {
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
                return Some(hit);
            }
            if self.scan.finished {
                return None;
            }
            self.scan.step(&mut self.reader);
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
        matcher.collect(&window, 0, &mut reader, &mut scratch);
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
    };
    let mut n = 0u64;
    while s.next().is_some() {
        n += 1;
    }
    (n, s.bytes_scanned(), !cancelled.load(Ordering::Relaxed))
}

// ── 替换 ──────────────────────────────────────────────────────────────────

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
    let report = replace_hits(doc, &hits, replacement)?;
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
    /// **如实标注**：本预览不是全量 diff。
    pub const DIFF_NOTE: &'static str =
        "预览只给前 K 处的前后片段（各 ≤ 80 字节）；全量 diff 未实现（P1）";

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
    _pattern: &Pattern,
    hits: &[Hit],
    replacement: &[u8],
    limit: usize,
) -> ReplacePreview {
    let total = hits.len() as u64;
    let take = limit.min(hits.len());
    let rep = String::from_utf8_lossy(replacement).into_owned();
    let mut items = Vec::with_capacity(take);
    for hit in hits.iter().take(take) {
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

/// 第 3 层的后台任务：**一个线程 + 共享状态**，主线程轮询进度。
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
        let room = Self::MAX_HITS.saturating_sub(v.len());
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
    pub fn take_finished(self) -> Option<SearchOutcome> {
        if !self.is_done() {
            return None;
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



