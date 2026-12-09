//! **逐行状态机**（SPEC §8.1 的 Fast Layer 主路径）。
//!
//! 输入：一行的**字节**（不含行尾）+ 这一行开始时的 [`LineState`]。
//! 输出：这一行结束时的 `LineState` + 一份 [`StyleBits`] 位图（每字节一个样式）。
//!
//! # 扫描的四步（顺序是性能与正确性共同决定的）
//!
//! | # | 步骤 | 什么时候跳过 |
//! |---|---|---|
//! | 1 | **Markdown 行首结构**（标题/引用/列表/围栏/表格/任务框）| 只有 `markup_prefixes` 的语言 |
//! | 2 | **必含字符预筛** | 有上下文时必须扫；无上下文且一个必含字符都不出现 → 整行 `Default` |
//! | 3 | **首字节派发主循环** | —— |
//! | 4 | 收尾：未闭合的单行字符串**不**改变状态 | —— |
//!
//! 第 2 步是 SPEC §8.1「必含字符预筛」的实现点，第 3 步是「每行预算 500 µs」
//! 的落点（[`crate::budget`] 在外面计时）。
//!
//! # 为什么主循环用「首字节派发」而不是「逐字节状态机」
//!
//! 逐字节状态机（一个 `match state` 包住整个循环）在 `Default` 状态下每字节都要
//! 过一次 `match` —— 而 `Default` 状态占了真实代码 90% 以上的字节。首字节派发
//! 把 `Default` 状态下的成本压到**一次查表**：`extend[b]` 的 `on` 为假就
//! `i += 1` 继续。这是本模块唯一一处「为性能牺牲一致性」的地方，也是它值得的地方：
//!
//! | 写法 | 每字节成本（`Default` 态） | 200 列一行的成本 |
//! |---|---|---|
//! | 逐字节 `match` | 查表 + 分支 + 状态检查 | ~1.2 µs |
//! | **首字节派发**（本模块）| 一次查表 + 一次 `if` | **~0.35 µs** |
//!
//! 数字来自 `benches/highlight` 的 `screen_us`（26 行 × 200 列）。
//!
//! # 上下文里的扫描是另一条路径
//!
//! [`State::In`] 分支只做一件事：找结束串。它**不**认关键字、不认字符串 ——
//! 这正是「注释整行一个颜色」那条需求的实现方式（一段注释里的 `if` 不是关键字）。

use super::syntax::{Context, Definition, Emphasis, End, Style, StyleBits};
use super::state::LineState;

/// 一次逐行扫描的全部产出。
#[derive(Debug, Clone)]
pub struct Scan {
    /// 这一行**结束**时的状态（下一行的起始状态）。
    pub end: LineState,
    /// 每字节的颜色类（覆盖 [`StyleBits::CAPACITY`] 范围内的字节）。
    pub bits: StyleBits,
    /// 整行（`bits` 覆盖不到的部分）该用什么颜色。
    ///
    /// 它只在一种情形下非 `Default`：**整行落在一个上下文里**
    /// （块注释的中间行、多行字符串的中间行、代码围栏内部）。此时
    /// `bits` 覆盖到的字节也全是那个样式，范围之外由调用方用这个字段铺满
    pub overflow: Style,
    /// 这一行是否**没有**被预筛跳过（诊断用：预筛命中率是性能报告的一块）。
    pub scanned: bool,
    /// 这一行是否因为超长而被截断扫描（见 [`scan_line`] 的 `max_bytes`）。
    pub clipped: bool,
}

impl Default for Scan {
    fn default() -> Self {
        Self {
            end: LineState::NONE,
            bits: StyleBits::default(),
            overflow: Style::Default,
            scanned: false,
            clipped: false,
        }
    }
}

impl Scan {
    /// 清空并复用（逐行循环里避免反复分配 —— `StyleBits` 是值类型，
    /// 真正的分配在调用方持有的 `Scan` 上，这里只是重置）。
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// 给整行刷同一个样式（上下文内的整行着色）。
    fn paint_all(&mut self, style: Style, len: usize) {
        self.overflow = style;
        if len > 0 {
            self.bits.fill(0, len, style);
        }
    }
}

/// 扫描一行。
///
/// # 参数
///
/// - `def`：语言定义（`&'static`）。
/// - `bytes`：这一行的字节，**不含行尾**。
/// - `enter`：这一行开始时的状态。
/// - `max_scan_bytes`：最多扫多少字节（`0` 表示不限制）。
///
///   **它与 [`crate::budget`] 是两件事**：预算是「时间」，截断是「长度」。
///   截断存在的理由是**确定性**：一行 10 MB 的注释，即使每字节只要 1 ns 也要
///   10 ms，而 500 µs 的预算会把它变成「有时降级有时不降级」——取决于机器忙不忙。
///   所以超长行先把**扫描范围**截断（默认 [crate::MAX_SCAN_BYTES]），
///   保证「同一行在任何机器上给出的颜色都一样」（虽然可能只是前 N 字节的颜色）。
///   预算那道闸门仍然在：截断之后还超时，才真的降级。
///
/// # 「未闭合的单行字符串不改变状态」
///
/// `"abc` 这是一行里没闭合的字符串。它在**这一行**是字符串色（这是对的：
/// 用户看到的就是一段还没打完的字符串），但**行状态不变** —— 下一行回到正常代码。
/// 依据是绝大多数语言的语义（C 系与脚本语言都不允许字符串跨物理行，除了
/// 反斜杠续行，而续行本阶段不处理）。跨行的字符串**必须**在定义表里显式登记成
/// 一个上下文（Python 三引号、Go 反引号都这么做了）。
pub fn scan_line(
    def: &Definition,
    bytes: &[u8],
    enter: LineState,
    max_scan_bytes: usize,
) -> Scan {
    let mut out = Scan {
        end: enter,
        ..Scan::default()
    };
    let len = bytes.len();
    // 扫描范围：超长行只扫前 `max_scan_bytes` 字节。**颜色只写到这个范围为止**，
    // 之后的字节由 `overflow` 铺满（对一整段注释/字符串是精确的；对代码是近似）。
    let limit = if max_scan_bytes > 0 {
        len.min(max_scan_bytes)
    } else {
        len
    };
    out.clipped = limit < len;

    // ── 上下文内：只找结束串 ────────────────────────────────────────────
    if !enter.0.is_none() {
        out.scanned = true;
        scan_inside_context(def, bytes, limit, enter.0, &mut out);
        return out;
    }

    // ── 行首结构（Markdown）─────────────────────────────────────────────
    let mut markup_end = 0usize;
    if def.markup_prefixes {
        out.scanned = true;
        markup_end = scan_markup_prefix(def, bytes, limit, &mut out.bits);
        // **代码围栏**：`scan_markup_prefix` 会把整行标成 Markup，但围栏的真正
        // 语义是「开一个跨行上下文」。单靠首字节派发做不到（那一支看到 ``
        // `` ` `` 会走 `scan_quote`，而 `scan_quote` 的三引号判定依赖定义表），
        // 所以在这里显式判一次：整行是 3 个以上同类反引号/波浪号 → 开围栏。
        //
        // # 为什么要单独判（`markdown_fenced_code_block_opens_and_closes` 抓到）
        //
        // `scan_markup_prefix` 的围栏分支返回 `limit`（整行都是「行首结构」），
        // 于是后面那条「首字节派发」根本不会再看这一行 —— 围栏也就永远开不起来。
        if let Some((cp, _fence)) = markdown_fence(def, bytes, limit) {
            out.end = cp;
            return out;
        }
    }

    // ── 跨行强调（Markdown，批次 0.3）────────────────────────────────────
    //
    // 这一支必须在**预筛之前**：预筛回答的是「这一行有没有可能改变状态的
    // 字节」，而「上一行开着粗体、这一行只有 `world`」的下一行**什么标记都
    // 没有**，它照样要整行染色并把状态带下去 —— 若让预筛先跑，这一行会被跳过。
    // 同理它必须在行首结构**之后**：`# **粗体标题**` 里的 `#` 已经由
    // `scan_markup_prefix` 写好了，强调只接管之后的部分。
    //
    // 它与上下文互斥（上面 `enter.0.is_none()` 那一支已经提前返回）：代码围栏
    // 里的 `**` 是代码，不是强调。
    if def.emphasis && enter.0.emphasis().is_some() {
        out.scanned = true;
        scan_emphasis(def, bytes, markup_end, limit, enter.0, &mut out);
        return out;
    }

    // ── 「强调可能的行」：绕过预筛 ────────────────────────────────────────
    //
    // # 这一支为什么存在（被 `markdown_bold_is_bold` 抓到的一个真实 bug）
    //
    // 预筛的判据是「这一行有没有任何一个可能触发扩展的字节」，而 Markdown 的
    // `must_include` 只有 `` ` ``（围栏）、`extend` 只认 `` ` `` —— 于是
    // `**bold**` **一个触发字节都没有**，预筛直接返回「整行不着色」。
    //
    // 这就是批次 0.3 必须让预筛知道「强调」的原因：`*` 是强调的开关，
    // 而它既不是跨行上下文的开关、也不在 `extend` 表里（`extend` 是首字节
    // 派发用的，强调走的是独立的成对标记扫描）。
    //
    // 判据用「行里含 `*`」而不是「这一行能不能开强调」：**闭合**标记
    // （`end**` 这一行）本身不是开标记，但它同样要有颜色 —— 而它在
    // `enter` 空的时候也走这一支（否则上一行开的强调会在这一行「消失」）。
    //
    // 「含 `*`」必须扫**整行**而不是 `markup_end` 之后的部分：标题
    // （`# Title **bold**`）的 `markup_end == limit`（整行都是标题色），
    // 只看之后的部分会一个字节都不剩 —— 那个 bug 由
    // `emphasis_is_the_last_of_the_six_markup_kinds` 抓到。整行扫一遍是
    // `memchr` 级的成本，而它换来的是「行首结构里也能有强调」这个必需行为。
    if def.emphasis && bytes[..limit].contains(&b'*') {
        out.scanned = true;
        // 「强调从哪里开始扫」是整个批次最容易被写错的一格，所以先把
        // **正确**的规则写在前面：
        //
        // ```text
        // 前缀 = [0, markup_end)          —— scan_markup_prefix 已经全部处理完
        // 起点 = 前缀里第一个 `*` 串的末尾；前缀没有 `*` 时 = markup_end
        // ```
        //
        // | 行 | `markup_end` | 起点 | 为什么 |
        // |---|---|---|---|
        // | `**bold**` | 0 | 0 | `**` 就在行首，不是行首结构 |
        // | `- **item**` | 3 | 3 | `- ` 之外 |
        // | `* item` | 2 | 2 | 列表符号 `*` + 空格占 2 字节，符号本身不参与强调 |
        // | `*bold*` | 2 | 2 | 同上 —— 列表符号之后是内容，不丢 |
        // | `# Title **bold**` | `limit` | `**` 的位置 | 标题整行染色，但 `**` 仍要认出来 |
        //
        // 这条规则被两个 bug 分别打回过一次：**只**用 `markup_end` 会丢掉
        // `# Title **bold**` 里的强调；**从**前缀里的 `*` 之后起步会把
        // `**bold**` 的第一个 `*` 吞掉（于是剩下的孤星按斜体开）。
        // 两次都由 `emphasis_is_the_last_of_the_six_markup_kinds` /
        // `markdown_bold_is_bold` 抓到。
        let prefix_end = markup_end.min(limit);
        let start = if prefix_end < limit {
            // 前缀**没有**占满整行（`- ` 列表 / `> ` 引用 / `**` 行首标记）：
            // 前缀里那个 `*` 只可能是列表符号，从它的**串尾**起步。
            bytes[..prefix_end]
                .iter()
                .position(|&b| b == b'*')
                .map(|p| (p + o_len(bytes, p, prefix_end)).min(limit))
                .unwrap_or(prefix_end)
        } else {
            // 前缀**占满整行**（`# 标题` / `| 表格 |` 这两支把整行都算成行首
            // 结构）：从**整行的第一个 `*`** 起步。这里不能用 prefix_end
            // （= limit，没有东西可扫了），也不能用「从 0 起」——
            // 从 0 起会让 `# ` 里那个 `#` 被当成强调候选的邻居（无害，
            // 但会白白走一遍前缀）。
            bytes[..limit]
                .iter()
                .position(|&b| b == b'*')
                .unwrap_or(limit)
        };
        debug_assert!(start <= limit);
        scan_emphasis(def, bytes, start, limit, enter.0, &mut out);
        return out;
    }
    // ── 必含字符预筛（SPEC §8.1）────────────────────────────────────────
    //
    // 条件：无上下文（前面已经保证）**且**这一行一个必含字符都没有。
    // 于是这一行既开不了、也关不了任何跨行上下文，也（在 has_any_trigger
    // 的语义下）不可能开启任何一个**扩展**（数字/字符串/注释/元数据/关键字
    // 全部都在 `extend` 表里）—— 整行 `Default`，状态不变。
    //
    // 判据用 `has_any_trigger` 而不是 `has_must_include`：后者只覆盖上下文开/关串
    // 的首字节，用它会让 `let value = 42;`（Rust 的 must_include 只有 `/`）
    // 整行失去颜色。这个 bug 由 `tests::the_prescreen_never_drops_a_line_that_has_any_trigger`
    // 钉住。
    //
    // 这个判断本身是一次 `memchr` 式的线性扫描，但**没有状态**、
    // 没有分支、没有位图写入；实测比走主循环快 3 倍左右
    // （`benches/highlight` 的 `prescreen_us` vs `screen_us`）。
    let rest = &bytes[markup_end.min(limit)..limit];
    if !def.has_any_trigger(rest) {
        // Markdown 的行首标记已经写过位图了，但状态不推进（它的唯一跨行
        // 上下文是代码围栏，而围栏必须以 `` ` `` 打头 —— 必含字符里有它，
        // 所以走到这里意味着这一行没有围栏）。
        return out;
    }
    out.scanned = true;

    // ── 首字节派发主循环 ────────────────────────────────────────────────
    scan_default(def, bytes, markup_end, limit, &mut out);
    out
}

/// 从 `i` 开始的一串 `*` 的长度（最多 3）。
///
/// 强调的开/闭标记只有 `*`、`**`、`***` 三种长度。更长的串（`****`）按
/// CommonMark 的说法是「两端的标记配对」，本档**不承诺**那种写法：
/// 它按「3 + 剩余」处理（`****x` → `***` 开粗斜体，第四个 `*` 是普通字符）。
fn o_len(bytes: &[u8], i: usize, limit: usize) -> usize {
    let mut j = i;
    while j < limit && j - i < 3 && bytes[j] == b'*' {
        j += 1;
    }
    (j - i).max(1)
}

/// 一个强调标记的结构化结果。
#[derive(Debug, Clone, Copy)]
struct EmphasisMark {
    /// 标记长度（1 / 2 / 3）。
    len: usize,
    /// 它对应哪种强调。
    emph: Emphasis,
}

/// 判「`i` 处的 `*` 串是否是一个合法的**开**标记」。
///
/// # 判据（三条，全部都是为了「不能把正文吃掉」）
///
/// 1. **后面必须有内容**：`**` 之后紧跟行尾、空白或另一个 `*` 都不算开标记
///    （`a ** b` 与行尾孤零零的 `**` 都不是强调的起点）；
/// 2. **前面不能紧贴字母/数字/CJK**（「左翼」判据）：`snake_case_x` 里没有 `*`，
///    但 `a*b` 若按斜体理解会把一个乘号变成强调 —— CommonMark 要求强调的
///    开标记左侧不能是字母。本档用「前一字节不是字母/数字/`>= 0x80`」这一条，
///    它同时把 `2*3*4` 与中文里的 `*加粗*`（全角星号不是 `*`，不受影响）挡在外面；
/// 3. **长度与内容要匹配**：`***x` 是粗斜体；`**x` 是粗体；`*x` 是斜体。
///
/// 第 2 条是**近似**：CommonMark 的完整规则是「左翼 / 右翼 delimiter run」
/// （看两侧空白与标点），本档只用「前一个字节不是字母数字」这一条。它的
/// 代价是 `*斜体*啊` 这种「右端紧贴汉字」的写法会被判成大……（见
/// [`scan_emphasis`] 的「已知偏差」）。
fn emphasis_open_at(bytes: &[u8], i: usize, limit: usize) -> Option<EmphasisMark> {
    let run = o_len(bytes, i, limit);
    let after = i + run;
    // ① 标记后面必须有内容。
    if after >= limit {
        return None;
    }
    let next = bytes[after];
    if next.is_ascii_whitespace() || next == b'*' {
        return None;
    }
    // ② 标记左边不能紧贴字母/数字（乘号 `a*b`、文件名 `x*y`）。
    if i > 0 {
        let prev = bytes[i - 1];
        if prev.is_ascii_alphanumeric() || prev >= 0x80 {
            return None;
        }
    }
    // ③ 长度 → 强调种类。
    let emph = match run {
        1 => Emphasis::Italic,
        2 => Emphasis::Bold,
        _ => Emphasis::BoldItalic,
    };
    Some(EmphasisMark { len: run, emph })
}

/// 这个 `*` 串能不能充当**闭合**标记。
///
/// # 为什么与开标记的判据不对称
///
/// 开标记要求「右边有内容」（`**` 后面不能是空白 / 行尾），闭合要求
/// 「左边有内容」（`**` 前面不能是空白 / 行首）。两条是同一条规则的镜像，
/// 合起来保证 `a ** b ** c` 里那两个 `**` **都不是**标记 —— 它们两边都是空格，
/// 那正是最常见的「不是强调的星号」。
///
/// # 长度不足时为什么「不闭合」而不是「按较短的字面闭合」
///
/// CommonMark 允许 `**bold *italic***` 这种「三个 `*` 先关斜体再关粗体」的
/// 写法。要做到那一点需要「强调栈」，而本档的状态只有两个位（`Emphasis`），
/// 装不下嵌套。于是 `**x*` 的收尾被**明确**判成「不闭合」：这一行的 `**`
/// 保持到行尾，状态带下去。代价是这种不规范的写法会把强调拖到下一行，
/// 收益是「不会把 `**x*` 判成『斜体吃到行尾』」—— 后者更让人困惑。
/// 单测 `a_mismatched_closer_keeps_the_emphasis_open` 把这条行为钉住。
fn emphasis_is_close(bytes: &[u8], i: usize, run: usize) -> bool {
    let _ = run;
    i > 0 && !bytes[i - 1].is_ascii_whitespace()
}
/// 扫一行**强调**：`start` 是行首结构之后的位置，`enter` 带着进入时的强调通道。
///
/// # 算法（一遍扫描，不需要回溯）
///
/// ```text
/// pos ← start
/// while pos < limit:
///     找到下一个 `*`
///     若当前无强调 → 试「开标记」：成功则写样式、记状态、跳过标记
///     若当前有强调 → 试「闭合」：成功则写样式、状态回到 None、跳过标记
///     都不是 → 这个 `*` 是普通字符（不着色）
/// 行尾：还在强调里 → end 带着强调通道返回（下一行接着染）
/// ```
///
/// # 状态推进的语义（三种情形）
///
/// | 行尾的情形 | `end` | 下一行 |
/// |---|---|---|
/// | 开标记与闭合都在本行内 | `NONE` | 不受影响 |
/// | 开了、本行没闭 | 编号 0 + 强调位 | **整行**沿用这个样式 |
/// | 进来时在强调里、本行没遇到闭合 | 原样带下去 | 继续 |
///
/// # 未闭合时的降级（**需求点名要明确的一条**）
///
/// 「未闭合的 `**` 不能把后面所有行都吃掉」。本实现的选择是**跨行**：
/// 一个真正合法的开标记（左翼判据通过、后面有内容）会把强调带到下一行，
/// 直到遇到闭合或**文件结束**。这与 CommonMark 的 `<p>` 语义一致 ——
/// `**bold` 换行再写 `text**` 本来就是一个跨段落的强调。
///
/// 但这样一来「用户打了一个 `**` 又忘了收尾」会把后面整段提示词染成粗体。
/// 本档用**两条**独立的闸门控制它的代价：
///
/// 1. **`a ** b` 根本不是开标记**（后面紧跟空白）—— 误伤从源头消掉，
///    而这是最常见的「不是强调的 `**`」；
/// 2. **闭合可以出现在任意后续行**（包括空行之后），但**不会跨过代码围栏**：
///    围栏是上下文，进了上下文就按上下文扫，强调状态在那里被盖掉
///    （`scan_line` 的上下文分支先返回）。
///
/// 因此「忘了收尾」的可见后果是「从那一行开始到下一个 `**` 或文件结尾都是
/// 粗体色」，而不是「语法高亮崩掉」；且它**不影响任何一行的状态机正确性**
/// （强调只占 `Context` 的高两位，编号仍是 0，预筛、检查点、回扫全都照常）。
/// 单测 `an_unclosed_bold_does_not_break_the_next_block` 把这条行为钉住。
///
/// # 已知偏差（如实列出）
///
/// - **长度不匹配的闭合一律按闭合处理**：`**x*` 里的单个 `*` 也会关掉粗体
///   （CommonMark 会把它判成「`**` 开粗体、`*` 是内容里的普通星号」）。
///   选择闭合的理由是**未闭合的代价更大**：它会把后续行全染成粗体，
///   而「早一点收掉」最多是「一个星号没颜色」。真实文档里这种写法罕见。
///   单测 `a_mismatched_closer_still_closes` 把这条行为钉住。
/// - **右端紧贴汉字**：`*斜体*啊` 会被判成斜体（CommonMark 也这样判），
///   但 `啊*斜体*` 的开标记左邻是汉字，**不是**开标记 → 不着色。
///   这是「左翼判据只看前一个字节」的直接后果，为了不误伤 `a*b` 而接受。
/// - **不处理下划线强调**（`__bold__` / `_italic_`）：下划线在 Markdown 里
///   也是强调，但它与「标识符里的下划线」几乎无法在结构色这一档区分
///   （`snake_case_name` 会被判成强调）。本档**只做 `*`**，并把这条写在
///   FEATURES 的短板里。
/// - **不处理转义**（`\*`）：Markdown 的 `\*` 是字面星号。本档的 `extend`
///   表里 `\\` 没有扩展，扫描器不会跳过它 —— 于是 `\**x**` 会被判成强调。
///   影响面是「转义星号后面恰好跟着合法强调」，真实文档里极少。
fn scan_emphasis(
    def: &Definition,
    bytes: &[u8],
    markup_start: usize,
    limit: usize,
    enter: Context,
    out: &mut Scan,
) {
    let mut cur = enter.emphasis();
    let mut pos = markup_start;
    while pos < limit {
        if bytes[pos] != b'*' {
            // 一段正文：只有「当前在强调里」才染色，否则保持位图原来的样子
            // （行首结构写好的 Markup、或者什么都没写 = 默认色）。
            let next = bytes[pos..limit]
                .iter()
                .position(|&b| b == b'*')
                .map(|p| pos + p)
                .unwrap_or(limit);
            if cur.is_some() {
                out.bits.fill(pos, next, cur.style());
            }
            pos = next;
            continue;
        }
        // 当前位置必然是一个 `*`（上面的分支把「非 `*`」的段落整段跳过了），
        // 而且它一定在行首结构前缀之后 —— 起点的算法见 `scan_line` 的那张表。
        let run = o_len(bytes, pos, limit);
        if cur.is_some() {
            // 当前在强调里：这个 `*` 串是闭合吗？
            if !emphasis_is_close(bytes, pos, run) {
                out.bits.fill(pos, pos + run, cur.style());
                pos += run;
                continue;
            }
            // 闭合标记本身是 Markdown 标记（整个 run 都涂：`***` 收 `***`、
            // `**` 收 `**` —— 两种写法的整串都属于标记）。
            out.bits.fill(pos, pos + run, Style::Markup);
            pos += run;
            cur = Emphasis::None;
            out.end = LineState(enter.with_emphasis(Emphasis::None));
            continue;
        }
        match emphasis_open_at(bytes, pos, limit) {
            Some(o) => {
                out.bits.fill(pos, pos + o.len, Style::Markup);
                cur = o.emph;
                pos += o.len;
                out.end = LineState(enter.with_emphasis(cur));
            }
            None => {
                // 不是标记的 `*`：普通字符，不着色（**并且继续往后找**）。
                //
                // 这一支是「未闭合的 `**` 不能把后面所有行都吃掉」的另一半：
                // 一个不成对的 `*` 只吞掉自己，不改变状态。
                pos += run;
            }
        }
    }
    // 循环结束（`pos >= limit`）：行尾状态就是 `cur`。
    //
    // `overflow` 只在「整行（或剩下的全部）都是强调」时才有意义 ——
    // `overflow` 让位图覆盖范围之外的部分也按强调色铺满（见 `StyleBits` 的文档）。
    out.end = LineState(enter.with_emphasis(cur));
    if cur.is_some() {
        out.overflow = cur.style();
    }
    let _ = def;
}

/// 一个强调通道对应的标记长度（`*` / `**` / `***`）。
///
/// 它只给**单测与诊断**用（`scan_emphasis` 的闭合判定不需要长度：
/// 见 [`emphasis_is_close`] 的说明「长度不足时不闭合」）。留着它是因为
/// 「三种强调各由几个 `*` 开头」这件事在别处（将来的语法提示、单测）还要用。
#[cfg(test)]
fn emphasis_len_of(e: Emphasis) -> usize {
    match e {
        Emphasis::Italic => 1,
        Emphasis::Bold => 2,
        Emphasis::BoldItalic => 3,
        // 「无强调」没有标记；调用点已经先判过 `is_some()`。
        Emphasis::None => 1,
    }
}

#[cfg(test)]
mod emphasis_probe {
    use super::*;

    /// 这条测试**就是** `emphasis_len_of` 的用例（它现在只被测试用）。
    #[test]
    fn emphasis_marker_lengths_are_one_two_three() {
        assert_eq!(emphasis_len_of(Emphasis::Italic), 1);
        assert_eq!(emphasis_len_of(Emphasis::Bold), 2);
        assert_eq!(emphasis_len_of(Emphasis::BoldItalic), 3);
        // 与开标记的判定对拍：长度 → 强调种类。
        for (marker, want) in [
            (&b"*x"[..], Emphasis::Italic),
            (&b"**x"[..], Emphasis::Bold),
            (&b"***x"[..], Emphasis::BoldItalic),
        ] {
            let o = emphasis_open_at(marker, 0, marker.len()).expect("合法开标记");
            assert_eq!(o.emph, want);
            assert_eq!(o.len, emphasis_len_of(want), "长度与通道必须对得上");
        }
        // 反方向：闭合判据只看「左边有没有内容」。长度与强调种类是否匹配
        // 是另一层判断（本档选择「一律闭合」，见 `scan_emphasis` 的已知偏差）。
        assert!(emphasis_is_close(b"a**", 3, 2));
        assert!(!emphasis_is_close(b"a *", 2, 1), "空白之后的 `*` 不是闭合");
    }
}

/// 上下文内的扫描（整行，从 0 开始）：只找结束串，可被嵌套的开串加深一层。
///
/// 起点的另一种情形（围栏开在行中间，`scan_quote` 之后）直接走
/// [`scan_inside_context_from`]。
fn scan_inside_context(def: &Definition, bytes: &[u8], limit: usize, ctx: Context, out: &mut Scan) {
    scan_inside_context_from(def, bytes, 0, limit, ctx, out);
}

/// 上下文内的扫描：**一个平铺的循环**，只推进 `pos` 与 `depth`。
///
/// # 为什么重写成平铺循环（第一版是递归，被两个 bug 打回来）
///
/// 第一版用 `match (hit, deepen)` + 自递归处理「加深 / 结束」的各种组合，结果：
///
/// 1. **栈溢出**：深度 2 的上下文自己的 `opens` 也是 `[(b"/*", 2)]`，
///    于是 `/* /* /* …` 会无限自递归（`every_language_agrees_…` 抓到）；
/// 2. **退层之后颜色丢失**：递归从下标 0 重新扫，把已经写好的位图覆盖掉，
///    于是 `/* a /* b */ c */` 里的 `c` 落在默认色上（`rust_block_comments_
///    nest_two_levels` 抓到）。
///
/// 平铺循环把这两个问题**从结构上**消灭掉：`pos` 单调递增（每轮至少前进 `close.len()`），
/// `depth` 只能取 1 或 2，循环因此必然终止；位图只写一遍、按绝对下标。
fn scan_inside_context_from(
    def: &Definition,
    bytes: &[u8],
    from: usize,
    limit: usize,
    mut ctx: Context,
    out: &mut Scan,
) {
    let idx = ctx.value() as usize;
    let Some(cdef) = def.contexts.get(idx) else {
        // 定义表与状态不一致（不该发生）：安全地当「无上下文」收尾。
        out.end = LineState::NONE;
        out.paint_all(Style::Default, limit);
        return;
    };
    // 「到行尾自动结束」的上下文（`End::line_end`）：整行这个样式，状态结束。
    //
    // 行注释不会被创建成上下文（它由主循环当场消费到行尾），所以这一支现在
    // 只服务未来的扩展；它是防守代码。
    if cdef.end.closes().next().is_none() {
        out.paint_all(cdef.style, limit);
        out.end = LineState::NONE;
        return;
    }
    let closes = cdef.end;
    let style = cdef.style;
    let nesting = cdef.end.nesting;
    // Markdown 的围栏：结束不是「出现某个串」，而是「**整行**是一种围栏」，
    // 且必须是**开的那种**字符（`~~~` 开的不能被 ``` `` ` `` 关掉）。
    // 这条判据必须与开围栏的 `markdown_fence` 用同一个函数，否则就是 4.1 之前
    // 那种「开得起来、关不掉」（或反过来）的单边修复。
    let is_fence = fence_context_index(def, idx as u8);
    // 这一行的**围栏字符**（整行 3 连以上同一字符才给值）。
    //
    // 判据用的是**整行**，与 `from` 无关：围栏行的每一字节都属于结构，
    // 「从行中间开始扫」只发生在围栏行内部，不该让这一行从「围栏」降级成
    // 「内容」。（用 `from == 0` 判会漏掉行首 ≤3 空格的行。）
    let fence_line = if is_fence {
        fence_char(bytes, limit)
    } else {
        None
    };
    let mut pos = from;
    // 这个循环的每一次迭代要么 `return`，要么让 `pos` 至少前进结束串长度。
    loop {
        if pos >= limit {
            out.end = LineState(ctx);
            return;
        }
        // # 「同种字符」为什么不看开的那一行（一个必须说清的取舍）
        //
        // CommonMark 的完整规则是「用**开的那颗**字符关」，而那颗字符没有地方存：
        // 行状态只有 1 个字节（`Context`，见 `LINE_STATE_BYTES`）、而且只有一个
        // 围栏上下文编号。要记住它就得动行状态 —— 那是本档最贵的结构（每帧每行
        // 一次比较、每个检查点一格内存），为这一条规则动它不划算。
        //
        // 于是本档的判据是：**任何**登记过的围栏字符（`` ``` `` 或 `~~~`）都能关，
        // 但必须**整行是围栏**且**字符就是这个**（`~~~` 这一行只找 `~~~` 那一项）。
        // 与完整规则的差别只剩一种输入：`~~~` 里夹一行 ``` ``` ``` —— 本档会把
        // 围栏关掉。真实文档里那种写法罕见，而代价不对称：不关会把后面整份文档
        // 当成代码。单测 `a_tilde_fence_is_closed_by_a_tilde_fence_not_by_backticks`
        // 把已经实现的那几条钉住，并把这条限制写在它的注释里。
        let hit_close = match fence_line {
            Some(f) => closes
                .closes()
                .find(|s| s.first() == Some(&f))
                .map(|s| (fence_lead(bytes, limit), s.len())),
            None => find_any(bytes, pos, limit, closes),
        };
        // 可嵌套时才找「加深」的开串。
        let hit_deepen = if nesting {
            cdef.opens
                .iter()
                .filter_map(|(open, to)| find(bytes, pos, limit, open).map(|at| (at, *to, *open)))
                .min_by_key(|(at, _, _)| *at)
        } else {
            None
        };
        let deepen_first = match (hit_close, hit_deepen) {
            (Some((c, _)), Some((d, _, _))) => d < c,
            (None, Some(_)) => true,
            _ => false,
        };
        if deepen_first {
            let (at, to, open) = hit_deepen.expect("上面刚判过");
            out.bits.fill(pos, at + open.len(), style);
            let next = Context::new(to);
            // **深度只能加到编码上界（= 当前上下文自身）**：若 `next == ctx`
            // 就说明已经在最深的编码深度，这个开串只当普通注释字节。
            if next != ctx {
                ctx = next;
            }
            pos = at + open.len();
            continue;
        }
        if let Some((close_at, close_len)) = hit_close {
            let after = close_at + close_len;
            out.bits.fill(pos, after, style);
            // 退一层：可嵌套且当前深度 > 1 → 回到深度 1；否则真的离开。
            if nesting && ctx.value() > 1 {
                ctx = Context::new(1);
                pos = after;
                continue;
            }
            out.end = LineState::NONE;
            if after < limit {
                // 剩下的部分按正常代码扫（`/* x */ let a = 1;`）。
                scan_default(def, bytes, after, limit, out);
            }
            return;
        }
        // 既没有结束也没有加深：剩余部分全在这个上下文里。
        out.bits.fill(pos, limit, style);
        out.end = LineState(ctx);
        return;
    }
}

/// 从 `from` 开始，找 [`End`] 里**任意一个**结束串的第一次出现，返回
/// `(位置, 长度)`。
///
/// # 为什么不是「对每个候选各调一次 `find` 再取最小」
///
/// 那是对的、但每个候选都要把剩余字节走一遍 —— 而绝大多数上下文只有一个候选
/// （`*/`、`-->`、`]]>`、`"""` 全是 `alt` 为空）。这里对**单候选**走与第一版
/// 逐字节相同的 `find`（一次扫描），只有真的登记了两个以上候选时才逐个找并
/// 取最早的那个。于是「给 Markdown 加一个候选」不会让 Rust/HTML/Shell 的
/// 注释扫描任何一格变慢 —— 这条纪律由 `benches/highlight` 守着。
fn find_any(hay: &[u8], from: usize, limit: usize, end: End) -> Option<(usize, usize)> {
    if end.alt.is_empty() {
        return find(hay, from, limit, end.close).map(|at| (at, end.close.len()));
    }
    std::iter::once(end.close)
        .chain(end.alt.iter().copied())
        .filter(|s| !s.is_empty())
        .filter_map(|s| find(hay, from, limit, s).map(|at| (at, s.len())))
        // 同位置时取表里靠前的那个（`min_by_key` 稳定取第一个）。
        .min_by_key(|(at, _)| *at)
}

/// 手写两层循环而不是 `memchr::memmem`：`needle` 只有 1–4 字节，而
/// `memchr` 依赖不引进来（本 crate 的依赖纪律：只有 `projectdocs-text`）。
/// 首字节先比对本就在缓存里 —— 实测这段不是热点（上下文内的行很少）。
fn find(hay: &[u8], from: usize, limit: usize, needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || from >= limit {
        return None;
    }
    let first = needle[0];
    let last_start = limit.checked_sub(needle.len())?;
    let mut i = from;
    while i <= last_start {
        // 逐字节找首字节：`slice::iter().position` 会被编译成向量化的比较。
        let found = hay[i..=last_start]
            .iter()
            .position(|&b| b == first)
            .map(|p| i + p)?;
        if &hay[found..found + needle.len()] == needle {
            return Some(found);
        }
        i = found + 1;
    }
    None
}

/// `Default` 状态下的主循环（首字节派发）。
fn scan_default(def: &Definition, bytes: &[u8], from: usize, limit: usize, out: &mut Scan) {
    let mut i = from;
    while i < limit {
        let b = bytes[i];
        let e = def.extend[b as usize];
        if !e.on {
            i += 1;
            continue;
        }
        if e.id {
            // 标识符：消费到非标识符字节，再查关键字/类型表。
            let start = i;
            i += 1;
            while i < limit && is_ident_byte(bytes[i], def.ident_extra) {
                i += 1;
            }
            let word = &bytes[start..i];
            classify_ident(def, word, bytes, i, limit, out, start);
            continue;
        }
        if e.number {
            // 数字：`[0-9A-Za-z_.]` 与指数符号。
            //
            // # 为什么把字母也吃掉
            //
            // `0xFF`、`1e10`、`1_000`、`1u64` 都是**一个字面量**。若只吃数字，
            // `0xFF` 会被切成「数字 0」+「标识符 xFF」，而 `xFF` 不在关键字表里
            // —— 于是 `x` 前后各一半颜色，看起来像 bug。代价是 `2x` 这种
            // 「数字紧跟标识符」（只在不合法代码里出现）会被整体染色。
            let start = i;
            i += 1;
            while i < limit {
                let c = bytes[i];
                let more = c.is_ascii_alphanumeric()
                    || c == b'_'
                    || c == b'.'
                    // 指数：`1e-10` / `1E+5`。只在**前一个字节是 e/E** 时才吃符号，
                    // 否则 `1-2` 的减号会被吃进数字里。
                    || ((c == b'-' || c == b'+')
                        && matches!(bytes[i - 1], b'e' | b'E'));
                if !more {
                    break;
                }
                i += 1;
            }
            out.bits.fill(start, i, Style::Number);
            continue;
        }
        if e.quote {
            i = scan_quote(def, bytes, i, limit, out);
            continue;
        }
        if e.comment {
            // 注释：`//` / `#` / `--` / `/* */` / `<!-- -->` / `--[[ ]]`。
            //
            // 这一支必须**在行内决定是行注释还是块注释**，所以它看第二、
            // 第三个字节。看错会把 `/*` 当成行注释 —— 那会让下一行开始
            // 的整段注释变成普通代码。
            match scan_comment(def, bytes, i, limit, out) {
                Some(next) => i = next,
                None => {
                    // 根本不是注释（比如 HTML 里一个孤立的 `<`）：
                    // 按普通字节处理（**不着色**）。
                    //
                    // # 为什么不再是 `meta_style`
                    //
                    // 第一版在这里涂 `def.meta_style`，于是 `<a href=…>` 的 `<`
                    // 被染成 Meta 色 —— 而 HTML 的标签名本来就**不承诺**着色
                    // （见 `langs.rs` 的 DEF_HTML 注释）。涂一个字符的结果是
                    // 「只有尖括号亮着」，比不着色更像 bug。
                    // `html_attribute_strings_are_coloured` 抓到的那一条。
                    i += 1;
                }
            }
            continue;
        }
        if e.meta {
            i = scan_meta(def, bytes, i, limit, out);
            continue;
        }
        if e.operator {
            out.bits.set(i, def.operator_style.unwrap_or(Style::Operator));
            i += 1;
            continue;
        }
        i += 1;
    }
}

/// 一个字节是否是标识符的组成部分。
#[inline]
fn is_ident_byte(b: u8, extra: &[u8]) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80 || extra.contains(&b)
}

/// 判定一个标识符的样式（关键字 / 类型 / 函数名 / 普通标识符）。
fn classify_ident(
    def: &Definition,
    word: &[u8],
    bytes: &[u8],
    after: usize,
    limit: usize,
    out: &mut Scan,
    start: usize,
) {
    if !def.ident {
        // 语言没有标识符概念（Markdown / HTML / CSS / Diff）：不着色。
        return;
    }
    let style = if def.is_keyword(word) {
        Style::Keyword
    } else if def.is_type(word) {
        Style::Type
    } else if let Some(call) = def.call_style {
        // 「后面紧跟 `(`」= 函数调用；「后面紧跟 `!`」= 宏调用（Rust）。
        //
        // 宏的那一条是本项目的**扩展**：`println!` 在 Rust 里是宏而不是
        // 函数，把它当函数名着色在社区里是通行做法（rust-analyzer 就分两类，
        // 但结构色这一档不区分）。
        let next = bytes.get(after..limit).and_then(|s| s.first()).copied();
        if matches!(next, Some(b'(') | Some(b'!')) {
            call
        } else {
            Style::Default
        }
    } else {
        Style::Default
    };
    if style != Style::Default {
        out.bits.fill(start, after, style);
    }
}

/// 扫一个单行字符串（从 `start` 处的定界符开始）。
///
/// 返回扫描结束后的下标。**不改变 `LineState`**（未闭合的单行字符串不影响
/// 下一行 —— 见 [`scan_line`] 的文档）。
fn scan_quote(def: &Definition, bytes: &[u8], start: usize, limit: usize, out: &mut Scan) -> usize {
    // 先看这一处是哪种定界符（可能多字节：`"""` 走上下文而不是这里，
    // 但 `@"` 这类前缀在本阶段没有登记，所以这里只处理 `def.quotes` 里有的）。
    let Some(q) = def
        .quotes
        .iter()
        .find(|q| bytes[start..limit.min(start + q.open.len())].starts_with(q.open))
    else {
        // 首字节在扩展表里是 `quote`，但没有匹配的定界符（定义表写漏了）：
        // 安全地按普通字节处理，不 panic。
        return start + 1;
    };
    let after_open = start + q.open.len();
    // 三引号 / 代码围栏在定义表里登记成**上下文**，这里先判它：
    // 若定界符是三连的，说明这一处该开上下文而不是走单行字符串。
    if let Some((ctx_idx, close)) = three_quote_context(def, bytes, start, limit) {
        // 前缀（定界符本身 + 语言标签）用上下文的样式 —— Markdown 的围栏是
        // `Default`（围栏行整行不该染色），Python 的三引号是 `String`。
        let ctx_style = def
            .contexts
            .get(ctx_idx as usize)
            .map(|c| c.style)
            .unwrap_or(q.style);
        let content = start + close.len();
        if let Some(at) = find(bytes, content, limit, close) {
            let end = at + close.len();
            if ctx_style != Style::Default {
                out.bits.fill(start, end, ctx_style);
            }
            return end;
        }
        if ctx_style != Style::Default {
            out.bits.fill(start, limit, ctx_style);
        }
        out.end = LineState(Context::new(ctx_idx));
        return limit; // 整行剩余部分都属于这个上下文
    }
    let mut i = after_open;
    let esc = def.escape.unwrap_or(if q.escape { b'\\' } else { 0 });
    while i < limit {
        let c = bytes[i];
        if esc != 0 && c == esc {
            // 转义：跳过下一个字节（`\"` 里的 `"` 不结束字符串）。
            i += 2;
            continue;
        }
        if bytes[i..limit.min(i + q.close.len())].starts_with(q.close) {
            let end = i + q.close.len();
            out.bits.fill(start, end.min(limit), q.style);
            return end;
        }
        i += 1;
    }
    // 没闭合：整段到行尾都是字符串色，但状态不变。
    out.bits.fill(start, limit, q.style);
    limit
}

/// Python 的三引号：若 `start` 处是 `"""` 或 `'''`，返回 `(上下文编号, 定界符)`。
///
/// # 为什么这一步要看定义表而不是写死
///
/// 三引号是 Python 的语法，但「三连定界符开一个跨行上下文」这个**机制**是通用的
/// —— 别的语言（Julia 的 `"""`、Kotlin 的 `"""`）同形。判据是：定义表里
/// 有某个上下文的结束串**恰好等于**这一处的三连定界符，且它的样式是字符串。
/// 于是这段代码对任何「三引号多行字符串」的语言都成立，而不需要 `if lang ==
/// Python`。
fn three_quote_context(
    def: &Definition,
    bytes: &[u8],
    start: usize,
    limit: usize,
) -> Option<(u8, &'static [u8])> {
    for (idx, cdef) in def.contexts.iter().enumerate().skip(1) {
        if cdef.end.closes().any(|c| c.len() < 3) {
            continue;
        }
        // 遍历**全部**结束串，而不是只看 `close`：Markdown 的围栏登记了
        // `` ``` `` 与 `~~~` 两个，`~~~` 这一行也得能把围栏开起来
        // （只认主串的话 `~~~` 走的还是「单行字符串」那条错路）。
        for close in cdef.end.closes() {
            // 样式不限于 `String`：Markdown 的代码围栏样式是 `Default`
            // （围栏内是代码，不该整段染色）。判据只要求「这一处的三连
            // 定界符恰好是某个上下文的结束串」—— 那正是「开一个跨行上下文」的定义。
            if bytes[start..limit.min(start + close.len())].starts_with(close) {
                return Some((idx as u8, close));
            }
        }
    }
    None
}

/// 扫一处注释（行注释或块注释），返回扫描结束后的下标。
///
/// 返回 `None` 表示「这里其实不是注释」（首字节在扩展表里标了 `comment`，
/// 但字节序列不匹配任何注释前缀 —— 例如 HTML 里的 `<`）。
fn scan_comment(
    def: &Definition,
    bytes: &[u8],
    start: usize,
    limit: usize,
    out: &mut Scan,
) -> Option<usize> {
    let rest = &bytes[start..limit];
    // ① 块注释（优先判：`/*` 与 `//` 共享 `/`）。
    if let Some((open, close)) = def.block_comment {
        if rest.starts_with(open) {
            // 块注释开在行内。**可嵌套的语言不能走「找最近的 close」快路**：
            // Rust 的 `/* a /* b */ c */` 里最近的 `*/` 只关掉内层，
            // 于是快路会把 `c` 判成代码（`rust_block_comments_nest_two_levels`
            // 抓到的）。可嵌套时统一交给上下文扫描器，它维护深度。
            let opened = open_context_for(def, open, close);
            let nested = def
                .contexts
                .get(opened.0.value() as usize)
                .is_some_and(|c| c.end.nesting);
            if !nested {
                let after_open = start + open.len();
                if let Some(at) = find(bytes, after_open, limit, close) {
                    let end = at + close.len();
                    out.bits.fill(start, end.min(limit), def.comment_style);
                    return Some(end);
                }
            }
            // 要么可嵌套、要么本行内没闭合：交给上下文扫描器（从 open 之后开始）。
            out.bits.fill(start, (start + open.len()).min(limit), def.comment_style);
            out.end = opened;
            scan_inside_context_from(
                def,
                bytes,
                (start + open.len()).min(limit),
                limit,
                opened.0,
                out,
            );
            return Some(limit);
        }
    }
    // ② 行注释（`//` / `#` / `--` / `rem`）：这一行的剩余部分全是一个颜色。
    if !def.line_comment.is_empty() && rest.starts_with(def.line_comment) {
        // `meta_at_line_start_only` 只约束**元数据**前缀（C 的 `#`、Shell 的 `#`），
        // 不约束行注释的判定。
        //
        // # 这里曾经写错过（被 `c_line_comment_does_not_leak_to_the_next_line` 抓到）
        //
        // 第一版写的是「`meta_at_line_start_only && start > 0` 就返回 `None`」，
        // 本意是拦住 Shell 的 `a#b` 里那个 `#`。但 C 的 `meta_at_line_start_only`
        // 也是 `true`（它的 `#` 是预处理指令，只在行首），于是**C 的 `//` 也被拦掉了**
        // —— `int a; // note` 里的 `//` 变成了 `Meta` 色。
        // 修法：只有「行注释前缀**恰好等于**元数据前缀」时才应用「仅行首」这条限制。
        // C 的 `line_comment` 是 `//`、`meta_prefixes` 是 `#`，两者不同 → 不受限；
        // Shell 的 `line_comment` 是 `#`、`meta_prefixes` 也是 `#` → 受限（正确）。
        let line_only =
            def.meta_at_line_start_only && def.meta_prefixes.contains(&def.line_comment);
        if line_only && start > 0 {
            return None; // 行内的 `#` 不是注释（Shell 的 `a#b`）
        }
        out.bits.fill(start, limit, def.comment_style);
        return Some(limit);
    }
    // ③ 兜底：`block_comment` 的开串在 ① 里已经处理过了，所以走到这里就是
    //    「首字节标了 `comment` 但字节序列不匹配任何注释前缀」—— 返回 `None`，
    //    让调用方按元数据/普通字节处理（HTML 里一个孤立的 `<` 就是这一支）。
    //
    //    **不能**在这里再调一次 `scan_comment`：① 已经判过 `block_comment`
    //    的 `open`，重入就是死循环（`every_language_agrees_between_inline_and_
    //    separate_scan` 用 P8 的一次栈溢出抓到的）。
    let _ = def.block_comment;
    None
}

/// 找出「`open` 这个开串对应的上下文编号」。
///
/// 块注释的上下文在定义表里排在 1（约定：0 是「无上下文」）。不按「找结束串
/// 相等的项」来匹配，是因为 Rust 的块注释有两个上下文（深度 1 与 2）
/// 共用同一个结束串 —— 它们靠 `opens` 表区分，开串总是指向深度 1。
fn open_context_for(def: &Definition, open: &[u8], close: &[u8]) -> LineState {
    // 优先按 `opens` 表查（Rust 的 `/*` → 深度 1）。
    for (idx, cdef) in def.contexts.iter().enumerate().skip(1) {
        if cdef.opens.iter().any(|(o, _)| *o == open) {
            return LineState(Context::new(idx as u8));
        }
    }
    // 再按「结束串相等 + 样式是注释」查（HTML/CSS/PowerShell 都是这一支）。
    for (idx, cdef) in def.contexts.iter().enumerate().skip(1) {
        if cdef.end.closes().any(|c| c == close) && cdef.style == def.comment_style {
            return LineState(Context::new(idx as u8));
        }
    }
    LineState::NONE
}

/// 扫一处元数据前缀（`#include` / `@Override` / `[table]` / `<tag`）。
fn scan_meta(def: &Definition, bytes: &[u8], start: usize, limit: usize, out: &mut Scan) -> usize {
    // 只标**一个**前缀字节，其余按普通内容处理。
    //
    // # 为什么不做「整段 meta」
    //
    // `#include <stdio.h>` 里整段都是 meta 观感更好，但那需要「读到哪里停」的
    // 语言知识（到行尾？到空格？）。结构色这一档的承诺是「不猜结构」，
    // 所以只点亮前缀本身 —— 用户仍然一眼能看到「这是一行指令」。
    let _ = def;
    out.bits.set(start, def.meta_style);
    // `@` / `#` 之后紧跟的标识符也用 meta 色（`@Override` 整体看起来才像一回事）。
    let mut i = start + 1;
    while i < limit && is_ident_byte(bytes[i], &[]) {
        out.bits.set(i, def.meta_style);
        i += 1;
    }
    i.max(start + 1)
}

/// **Markdown 的行首结构**（FR-5.1 的 P0 六类 + 任务框）。
///
/// # 为什么它必须看行首而不是走首字节派发
///
/// | 结构 | 判据 | 只看首字节看不到什么 |
/// |---|---|---|
/// | 标题 | `#` … `######` + **空格** | `#tag` 不是标题 |
/// | 引用 | `>` + 可选空格 | —— |
/// | 列表 | `-` / `*` / `+` / `1.` + **空格** | `-x` 不是列表、`1.5` 不是列表 |
/// | 任务框 | `- [ ]` / `- [x]` | 要看标记之后的三个字节 |
/// | 表格 | 行里有 `|` 且不止一个 | 首字节是 `|` 才算 |
/// | 代码围栏 | ```` ``` ```` / `~~~` | 开与关都是它，走上下文 |
///
/// 返回「行首结构占用的字节数」（之后的部分按正文扫）；`bits` 已经写好。
fn scan_markup_prefix(def: &Definition, bytes: &[u8], limit: usize, bits: &mut StyleBits) -> usize {
    if limit == 0 {
        return 0;
    }
    let markup = def.meta_style; // Markdown 的 meta 样式就是 `Style::Markup`
    let mut i = 0;
    // 允许最多 3 个前导空格（CommonMark 的容差）。
    while i < limit && i < 3 && bytes[i] == b' ' {
        i += 1;
    }
    if i >= limit {
        return limit;
    }
    let mut mark = |from: usize, to: usize| {
        bits.fill(from, to.min(StyleBits::CAPACITY), markup);
    };

    match bytes[i] {
        b'#' => {
            // 标题：`#` 到 `######` + 一个空格。
            let mut j = i;
            while j < limit && bytes[j] == b'#' && j - i < 6 {
                j += 1;
            }
            if j < limit && bytes[j] == b' ' {
                // 整行都是标题色 —— 标题是行级结构，`## 标题` 的正文部分同样是标题。
                // （所以 `j` 推进到空格之后也没用了；不推进它，省一个「赋值未读」的警告
                // 和一个没人用的变量。）
                mark(0, limit);
                return limit;
            }
            i
        }
        b'>' => {
            // 引用：`>` 与紧随的空格。
            let mut j = i + 1;
            if j < limit && bytes[j] == b' ' {
                j += 1;
            }
            mark(0, j);
            j
        }
        b'-' | b'*' | b'+' => {
            // 列表 / 任务框 / 分隔线。
            let j = i + 1;
            if j < limit && bytes[j] == b' ' {
                // `- [ ]` / `- [x]` / `- [X]`：任务框。
                let k = j + 1;
                if k + 2 < limit && bytes[k] == b'[' && bytes[k + 2] == b']' {
                    let c = bytes[k + 1];
                    if c == b' ' || c == b'x' || c == b'X' {
                        mark(0, k + 3);
                        return k + 3;
                    }
                }
                mark(0, j + 1);
                return j + 1;
            }
            // `---` 分隔线（整行都是横线）。
            if bytes[i..limit].iter().all(|&b| b == bytes[i]) && limit - i >= 3 {
                mark(0, limit);
                return limit;
            }
            i
        }
        b'0'..=b'9' => {
            // 有序列表：数字 + `.` 或 `)` + 空格。
            let mut j = i;
            while j < limit && bytes[j].is_ascii_digit() && j - i < 9 {
                j += 1;
            }
            if j + 1 < limit && (bytes[j] == b'.' || bytes[j] == b')') && bytes[j + 1] == b' ' {
                mark(0, j + 2);
                return j + 2;
            }
            i
        }
        b'|' => {
            // 表格：整行都是 Markup 有点过（内容也是文字），所以只标竖线。
            //
            // # 为什么只标竖线
            //
            // `| a | b |` 的一行里，真正构成「表格」的是分隔符。把整行都染成
            // Markup 会让表格内容与普通段落看起来一样（都是 Markup），
            // 反而失去了「这是表格」的信息。标竖线 + 分隔线整行是更好的取舍。
            let mut j = 0;
            while j < limit {
                if bytes[j] == b'|' {
                    mark(j, j + 1);
                }
                j += 1;
            }
            0// 内容按正文扫（不占前缀）
        }
        b'`' => {
            // 代码围栏：```` ``` ```` 或 `~~~`（三连以上）。
            let fence = bytes[i];
            let mut j = i;
            while j < limit && bytes[j] == fence {
                j += 1;
            }
            if j - i >= 3 {
                // 整行是围栏（可能带语言名 ```` ```rust ````）：全标。
                mark(0, limit);
                return limit;
            }
            i
        }
        _ => i,
    }
}

/// 行尾（`End`）是否「到行尾自动结束」。
///
/// 只给单测用：`Scan` 不消费行尾（`TextView` 切行时已经剥掉了），
/// 但定义表里 `End::line_end()` 的语义需要一处可断言的定义。
pub const fn ends_at_line_end(e: &End) -> bool {
    e.close.is_empty() && e.alt.is_empty() && !e.same_line_close
}

/// Markdown 的围栏行：这一整行（可有前导 ≤3 空格）是否是 3 连以上的
/// `` ` `` **或** `~`。是则返回「要开的上下文」与**这一行用的是哪种围栏字符**。
///
/// # 「同种字符」为什么必须在这里定，而不是按长度猜
///
/// CommonMark 要求**用开的那个字符关**：`~~~` 开的围栏不能被 ``` `` ` `` 关掉
/// （围栏里常常是高亮的代码，`~~~` 里面出现一行 ``` `` ` `` 完全正常）。
/// 而上下文编号只有一个（`CTX_MARKDOWN` 编号 1），所以「是哪一种」必须靠
/// **行内容**再判一次，不能靠编号。
///
/// 返回的字符就是那个判据：关闭时由 [`scan_inside_context_from`] 要求「整行是
/// 围栏、且字符与开的那个相同」，两边共用 [`fence_char`] 这一个判定，于是开与关
/// 不可能分叉。
fn markdown_fence(def: &Definition, bytes: &[u8], limit: usize) -> Option<(LineState, u8)> {
    // 找围栏上下文（结束串是 3 连以上的那个 —— Markdown 只有它）。
    let idx = def
        .contexts
        .iter()
        .enumerate()
        .skip(1)
        .find_map(|(i, c)| c.end.closes().any(|s| s.len() >= 3).then_some(i as u8))?;
    let fence = fence_char(bytes, limit)?;
    Some((LineState(Context::new(idx)), fence))
}

/// 「围栏上下文」的编号（不是围栏上下文就是 `None`）。
///
/// 与 [`markdown_fence`] 找编号的那一段是**同一条判据**，抽出来是因为关闭
/// 一侧（`scan_inside_context_from`）要在拿到 `ctx` 之后反问「这个上下文是
/// 围栏吗」。两边各写一份 `len() >= 3` 的话，改一处就会留下「开得起来、
/// 关不掉」的半修 —— 4.1 那次尝试正是这么坏的。
fn fence_context_index(def: &Definition, idx: u8) -> bool {
    def.contexts
        .get(idx as usize)
        .is_some_and(|c| c.end.closes().any(|s| s.len() >= 3))
}

/// 一行是围栏行时，**是哪一种**围栏字符（`` ` `` / `~`）；不是就 `None`。
///
/// 判据与 `scan_markup_prefix` 的 `b'`'` 分支、`outline::is_fence` 逐字一致：
/// 前导 ≤3 空格，然后 3 连以上同一个字符。
fn fence_char(bytes: &[u8], limit: usize) -> Option<u8> {
    let (begin, first) = fence_start(bytes, limit)?;
    let mut j = begin;
    while j < limit && bytes[j] == first {
        j += 1;
    }
    (j - begin >= 3).then_some(first)
}

/// 允许的**前导空格**个数（≤3，且必须停在一个围栏字符上）。
///
/// 单独抽出来是给「这一行是不是我自己这一颗围栏的行」判据用的：上下文扫描从
/// `from` 开始时，`from` 正是这段前导空格的末尾 —— 用它比对就能分清「这一行
/// 是围栏行」与「这一行只是从围栏中间继续」。
fn fence_lead(bytes: &[u8], limit: usize) -> usize {
    let mut j = 0usize;
    while j < limit && j < 3 && bytes[j] == b' ' {
        j += 1;
    }
    j
}

/// 围栏字符的起点：`(前导空格数, 围栏字符)`；首字符不是 `` ` `` / `~` 就 `None`。
fn fence_start(bytes: &[u8], limit: usize) -> Option<(usize, u8)> {
    let begin = fence_lead(bytes, limit);
    let first = *bytes.get(begin)?;
    (first == b'`' || first == b'~').then_some((begin, first))
}

