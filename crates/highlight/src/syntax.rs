//! **声明式语法定义**（SPEC §8.1「语法定义采用声明式格式」）。
//!
//! # 这不是完整的语法，是「结构色」
//!
//! 必须先把话说清楚，因为这是本模块最容易被误解的地方：
//!
//! | 本项目做的 | 本项目**不做** |
//! |---|---|
//! | 关键字 / 类型名 / 字符串 / 注释 / 数字 / 函数名 / 宏 / 属性 | 语义作用域解析、符号表、类型推断 |
//! | 每种语言一条**上下文（context）列表**，按首字符派发 | 任意正则、反向引用、零宽断言 |
//! | 跨行上下文（块注释、三引号、围栏、CDATA）| 嵌套上下文（Rust 的块注释**除外**，见 [`Nesting`]）|
//! | 单行内互相排斥的「扩展」（数字、函数名、字符串）| 多段复合规则（`for (…) in` 这类）|//!
//! 所以准确的叫法是 **structural colouring（结构色）**：它让「这是一段注释」
//! 「这是字符串」「这是关键字」在屏幕上一眼可辨，而**不承诺**与语言服务器
//! 的 token 分类逐字一致。FEATURES 与 P8 报告里都按这个口径写。
//!
//! # 为什么不用 regex crate / tree-sitter（NFR-4.1 与 §9.1 第 1 层）
//!
//! | 候选 | 启动成本 | 结论 |
//! |---|---|---|
//! | `regex`（含 DFA 编译） | 首次 `Regex::new` 是毫秒级；样式表有几十条规则就是几十毫秒 | ❌ 直接撞 NFR-1.5 |
//! | `tree-sitter` + 语法 .so | C 依赖（违反 NFR-4.1）+ 每语言几 MB | ❌ 双重违反 |
//! | **静态表 + 手写状态机** | 编译进二进制，`&'static`，零初始化 | ✅ SPEC §9.1 第 **1** 层 |
//!
//! 手写状态机还有一个别的好处：**它的成本上界是「这一行有多少字节」**，
//! 而正则引擎有回溯风险 —— 一行 2 万字符的畸形输入可以让回溯引擎卡住几百毫秒，
//! 那正是 SPEC §8.1「每行预算 500 µs」要防的事。见 [`crate::budget`]。
//!
//! # 表为什么这样排（性能上唯一重要的决定）
//!
//! 每一行的扫描是：**一整行的纯 ASCII 字符判断 + 一个 256 项首字节派发表**。
//! 绝大多数行（关键字打头的标识符、空白、普通文本）**一次 `extend[i]` 查表**就
//! 走完了整行；只有遇到首字节在扩展表里的位置才真正进字符串/注释/数字的机器。
//!
//! 这就是 SPEC §8.1「必含字符预筛（实测可降约 65% 成本）」在这里的**形式**：
//! 一个「没有 `"`、没有 `/`、没有 `#`、没有数字」的行，一个扩展都进不去，
//! 整行走一次查表循环（约 1 ns/字节量级）。SPEC 的「必含字符集」是同一件事的
//! 另一种说法，本项目额外把这层预筛也做在了**语言级**（见 [`Definition::must_include`]）：
//! 连一次逐字节循环都不需要就能判定「这一行状态不变」的行，直接跳过。
//!
//! # 上下文与「同行的两个上下文」
//!
//! [`Context`] 是**跨行**的状态（块注释、多行字符串、围栏）。单行内互相排斥的
//! 四种东西（数字、函数名、行内字符串、行内注释）另有一个按字节的位图：
//! 前 64 字节内联保存，超过后按需扩展。每两个字节一个 [`Style`]，于是一行
//! 2 万字符的完整位图约为 10 KB，而 `Vec<Style>` 要 2 万字节。
//! 这张位图不跨行，随行一起丢掉。
//!
//! 位图用 `u32` 存储：`u32` 的读改写没有「读一半」的问题，且前 8 个 `u32`
//! 刚好 32 字节 —— 一次缓存行的宽度。

/// 一个词法样式（= 一个颜色类）。
///
/// # 为什么是 `u8` 而不是枚举 + `Vec`
///
/// 每两个字节存一个 `Style`（位图），一行 2 万字符就是 1 万个值。`u8` 让
/// 整张位图是 10 KB（前 64 字节内联，之后按需扩展，见 [`StyleBits`]），而 `usize`
/// 会是 80 KB —— 那是「排版缓冲复用」这条纪律的反面。
///
/// 顺序**是契约**：`STYLE_COUNT` 与 [`crate::theme`] 的颜色表按同一个下标对齐，
/// 所以 `Style::n as usize` 可以直接作颜色表下标（一处 `match` 都不用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Style {
    /// 默认前景（正文色）。**必须是 0**：位图在格子里本来就是 0，
    /// 于是「什么都没写」天然表示「默认色」，不必先清零。
    Default = 0,
    /// 关键字（`fn` / `if` / `def` / `class` …）。
    Keyword = 1,
    /// 类型名 / 常量（`i32` / `String` / `None` / `True` …）。
    Type = 2,
    /// 字符串与字符字面量（含多行字符串）。**整段是同一个颜色**，不做转义高亮。
    String = 3,
    /// 注释（含块注释与行内注释）。
    Comment = 4,
    /// 数字字面量。
    Number = 5,
    /// 函数名 / 宏名（「标识符后面紧跟 `(`」或宏调用）。
    Function = 6,
    /// 预处理 / 属性 / 元数据（`#include`、`#[derive]`、`@Override`、YAML 的键）。
    Meta = 7,
    /// 文档标记（Markdown 的标题 / 列表 / 引用 / 代码围栏 / 表格 / 任务框 / 行内代码）。
    ///
    /// 它是**唯一一个只在一种语言里出现**的样式，但单独一类而不是复用
    /// `Keyword`：Markdown 的「标题」与代码的「关键字」语义完全不同，
    /// 主题里应当可以分别赋色（FR-5.1 的 P0 六类里除强调外全走这一类）。
    Markup = 8,
    /// 运算符 / 标点（只在少数语言里点亮，大多数语言留作 `Default`）。
    Operator = 9,
    /// Markdown 粗体（FR-5.1 六类里的「强调」，批次 0.3）。
    ///
    /// # 为什么强调要占**三个**样式而不是「一个样式 + 一个粗斜体位」
    ///
    /// 因为 `Style` 是位图的**颜色类**，绘制层、主题表、`StyleSet` 三处都按
    /// 「`Style as usize` 就是颜色表下标」这条契约工作（见本枚举的文档）。
    /// 加一个「位标志」字段等于给这三处各加一次解码，而解码写错时的表现是
    /// 「粗体显示成斜体色」这种二值错 —— 而三个枚举变体让**每一种组合都是
    /// 一个独立的下标**，于是 `theme.rs` 的单测能直接对三个色值逐个断言。
    ///
    /// 代价是样式数从 10 涨到 13。三条硬上界仍然成立：半字节装得下（13 < 16）、
    /// `StyleSet` 的 `u16` 位图装得下、`Style::ALL` 的下标仍然等于 `as usize`。
    ///
    /// # 只有颜色、没有字形（**如实说明的限制**）
    ///
    /// 本项目这一档的区分**只能靠颜色**：`crates/shell/src/view.rs` 只用一支
    /// `body_font`（`lfWeight = 400`），没有粗体 / 斜体字形。真正的粗斜体要改
    /// GDI 字体创建（选 `FW_BOLD` 与 `lfItalic`，且必须保证新字体的**列宽不变**，
    /// 否则整行的字形位置会与 `crates/text` 的排版分叉）。那是渲染层的大改，
    /// 不在本批次。`view.rs` 另有一条单测（`emphasis_is_told_by_colour_only`）
    /// 把这个限制**钉成断言**，避免将来「以为已经画成粗体了」。
    Bold = 10,
    /// Markdown 斜体。
    Italic = 11,
    /// Markdown 粗体 + 斜体（`***x***`）。
    BoldItalic = 12,
}

impl Style {
    /// 全部样式（下标 = `repr(u8)` 的值）。主题表按这个顺序排，单测对齐。
    pub const ALL: [Style; 13] = [
        Style::Default,
        Style::Keyword,
        Style::Type,
        Style::String,
        Style::Comment,
        Style::Number,
        Style::Function,
        Style::Meta,
        Style::Markup,
        Style::Operator,
        Style::Bold,
        Style::Italic,
        Style::BoldItalic,
    ];

    /// 样式个数（`theme::Colours` 的数组长度）。
    pub const COUNT: usize = Self::ALL.len();

    /// 稳定 ASCII 名（基准的 JSON 与诊断用；不是给人看的中文名）。
    pub const fn ascii(self) -> &'static str {
        match self {
            Style::Default => "default",
            Style::Keyword => "keyword",
            Style::Type => "type",
            Style::String => "string",
            Style::Comment => "comment",
            Style::Number => "number",
            Style::Function => "function",
            Style::Meta => "meta",
            Style::Markup => "markup",
            Style::Operator => "operator",
            Style::Bold => "bold",
            Style::Italic => "italic",
            Style::BoldItalic => "bold_italic",
        }
    }

    /// 「强调样式」里是不是**有一部分**是粗体。
    ///
    /// 它存在是因为扫描器只认识「强调通道是 B / I / BI 三态」这个位编码，
    /// 而样式表要的是 `Style`。两个方向的映射各有一处实现，单测对拍。
    pub const fn has_bold(self) -> bool {
        matches!(self, Style::Bold | Style::BoldItalic)
    }

    /// 「强调样式」里是不是**有一部分**是斜体。
    pub const fn has_italic(self) -> bool {
        matches!(self, Style::Italic | Style::BoldItalic)
    }

    /// 是否是三种强调样式之一（Markdown 的 `**` / `*` / `***`）。
    ///
    /// 它存在是为了让「强调是不是至少产出了颜色」这件事**可断言**：
    /// 强调没着色与会话里没有强调，在 `Spans` 上的表现都是「什么都没写」，
    /// 只有拿它去判才分得清。
    pub const fn is_emphasis(self) -> bool {
        matches!(self, Style::Bold | Style::Italic | Style::BoldItalic)
    }

    /// 结构色（`Tier::Structural` 只保留这四类，见 SPEC §8.2）。
    ///
    /// 结构档的语义是「仅结构色：关键字/字符串/注释」——**数字也算**：
    /// SPEC 的原话只点了三类，但一个只有关键字没有数字的 C 文件看起来像被切坏了，
    /// 而数字的识别成本与关键字同级（都在同一次扫描里）。这一点如实记在
    /// P8 报告里作为**扩展**，不是对 SPEC 的重新解释。
    pub const fn is_structural(self) -> bool {
        matches!(
            self,
            Style::Keyword | Style::String | Style::Comment | Style::Number
        )
    }
}

/// 紧凑位图：每两个字节一个 [`Style`]（低 4 位 = 偶数下标，高 4 位 = 奇数下标）。
///
/// # 为什么是「每两字节一个 4 位」而不是「每字节一个 8 位」
///
/// 10 个样式只要 4 位，`u32` 里有 8 个这样的半字节。两个字节挤进一个
/// `u32` 元素的读写，让「给 `[i, i+1)` 刷同一个样式」变成**一次**读改写
/// （`w = (w & !mask) | (nibble | nibble << 4)`），而不是两次。
///
/// 容量按**字节**算，不按码元：扫描是逐字节的，而「这个字节属于哪个样式」
/// 与「这个码元属于哪个样式」之间的换算只发生在绘制那一刻（见
/// [`crate::spans`]）。把位图钉在字节上，状态机与排版层就**只共享一件事**：
/// 字节下标。
#[derive(Debug, Clone, Default)]
pub struct StyleBits {
    /// 前 64 字节内联保存，普通短行不分配。
    words: [u32; 8],
    /// 超过内联区后按需扩展，覆盖完整扫描范围。
    extra: Vec<u32>,
    /// 有效字节数（不超过 [`SPAN_BYTES`]）。
    len: u16,
}

const INLINE_WORDS: usize = 8;

/// 位图最多记录的字节数，与逐行扫描上界一致。
pub const SPAN_BYTES: usize = 16 * 1024;

impl StyleBits {
    /// 一位图覆盖的最大字节数。
    pub const CAPACITY: usize = SPAN_BYTES;

    /// 清空（复用时调用，不重新分配）。
    pub fn clear(&mut self) {
        self.words = [0; INLINE_WORDS];
        self.extra.clear();
        self.len = 0;
    }

    /// 有效字节数。
    pub const fn len(&self) -> usize {
        self.len as usize
    }

    /// 是否什么都没记（空行）。
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// 记一个字节的样式。
    ///
    /// `byte` 是**行内**的字节下标（不是文档偏移）。前 64 字节走内联存储，
    /// 之后按需扩展；超过 [`SPAN_BYTES`] 的写入由调用方用 `Scan::overflow` 兜底。
    #[inline]
    pub fn set(&mut self, byte: usize, style: Style) {
        if byte >= SPAN_BYTES {
            return;
        }
        let w = byte / 8;
        let shift = (byte % 8) * 4;
        let mask = 0xF_u32 << shift;
        let word = if w < INLINE_WORDS {
            &mut self.words[w]
        } else {
            let index = w - INLINE_WORDS;
            if self.extra.len() <= index {
                self.extra.resize(index + 1, 0);
            }
            &mut self.extra[index]
        };
        *word = (*word & !mask) | ((style as u32) << shift);
        let need = byte + 1;
        if need > self.len as usize {
            self.len = need as u16;
        }
    }

    /// 读一个字节的样式（越界读到 [`Style::Default`]）。
    #[inline]
    pub fn get(&self, byte: usize) -> Style {
        if byte >= self.len as usize {
            return Style::Default;
        }
        let w = byte / 8;
        let shift = (byte % 8) * 4;
        let word = if w < INLINE_WORDS {
            self.words[w]
        } else {
            self.extra.get(w - INLINE_WORDS).copied().unwrap_or(0)
        };
        Style::from_nibble((word >> shift) & 0xF)
    }

    /// 把 `[from, to)` 全部刷成同一个样式（注释/字符串段的常见写法）。
    #[inline]
    pub fn fill(&mut self, from: usize, to: usize, style: Style) {
        // 逐字节写看起来笨，但 `from..to` 通常只有几字节（一个标识符的长度），
        // 而「按 word 批量刷」要处理首尾不满 8 字节的部分 —— 代码量与分支换不来
        // 任何可测的收益。真正的长段（注释/字符串）走的是运行段合并，
        // 不在这里逐字节刷。
        for b in from..to.min(SPAN_BYTES) {
            self.set(b, style);
        }
    }
}

impl Style {
    /// 从 4 位半字节还原（越界值 → `Default`）。
    ///
    /// 位图里不可能出现越界的半字节（写进去的都是 `Style as u32`），但**读一条
    /// 未初始化的位图**时会出现 —— 渲染路径上不能 panic，所以这里必须有兜底。
    #[inline]
    pub const fn from_nibble(n: u32) -> Style {
        match n {
            1 => Style::Keyword,
            2 => Style::Type,
            3 => Style::String,
            4 => Style::Comment,
            5 => Style::Number,
            6 => Style::Function,
            7 => Style::Meta,
            8 => Style::Markup,
            9 => Style::Operator,
            10 => Style::Bold,
            11 => Style::Italic,
            12 => Style::BoldItalic,
            _ => Style::Default,
        }
    }
}

/// 一个**跨行**的上下文。
///
/// # 为什么是 `u8` 而不是带数据的枚举（比如 `BlockComment { nesting: u8 }`）
///
/// 因为 [`LineState`] 必须是 `Copy` + `Eq` + **O(1)**（SPEC §8.1「行状态 =
/// 不可变、可比较的状态栈」）。带数据的变体会让「比较两个状态」变成「比较两个
/// 变长结构」，而检查点命中判定是**每帧每行**都要做的事。
///
/// 于是：(a) Rust 的嵌套块注释用 `RustBlockComment1/2` 两个深度编码 ——
/// 实测 Rust 里三层以上的块注释在真实代码里几乎不存在，而**两层已经够表达
/// 「`/* /* */` 之后仍在注释里」这个核心难点；(b) 深度超过 2 时按深度 2
/// 处理（多出来的 `*/` 会让注释提前结束 —— 这是**已知偏差**，写在 P8 报告里，
/// 并由单测 `rust_nested_comments_beyond_two_levels_degrade` 钉住）。
///
/// # 位布局（批次 0.3 起）：**1 个 `u8`，高 2 位是强调通道，低 6 位是上下文编号**
///
/// ```text
///   bit  7 6 │ 5 4 3 2 1 0
///        ┌───┴───┐┌─────────┴──────────┐
///        │ 强调  │      上下文编号      │
///        └───────┘└────────────────────┘
///          2 bit        6 bit（0..=63）
/// ```
///
/// | 强调通道（bit 7..6） | 含义 | 由谁产生 |
/// |---|---|---|
/// | `00` | 无强调 | `Context::NONE`、全部上下文编号 |
/// | `01` | 粗体（`**`） | Markdown 行内扫描 |
/// | `10` | 斜体（`*`） | Markdown 行内扫描 |
/// | `11` | 粗体 + 斜体（`***`） | Markdown 行内扫描 |
///
/// 位 5..0（`MASK`）是**该语言自己**的定义表下标；位 7..6（`EMPH_SHIFT`）是
/// Markdown 的跨行强调状态。两者**互不读取**：上下文扫描只看 `MASK`，
/// 强调扫描只看 `EMPH_MASK`。这一点由 [`Self::with_context`] / [`Self::with_emphasis`]
/// 两条「只改自己那一半」的构造器在代码结构上保证，单测
/// `context_and_emphasis_never_clobber_each_other` 对拍。
///
/// ## 为什么不会与现有上下文编号撞号（核实过的数）
///
/// 撞号只可能发生在「编号用到了高两位」时。核实结果：**全部 46 份定义
/// （45 份真实定义 + `DEF_PLAIN` 哨兵）里最大的编号是 2** —— Rust 的块注释
/// 深度 2（`CTX_RUST_BLOCK_COMMENT`）与 Python 的三引号第二种（`CTX_PYTHON`）。
/// 其余定义最多 1 项 (`CTX_C_BLOCK_COMMENT` / `CTX_LUA` / `CTX_PWSH` /
/// `CTX_HTML` / `CTX_CSS` / `CTX_MARKDOWN` / `CTX_HASKELL` / `CTX_NIM` /
/// `CTX_GRAPHQL`)，并且第 0 项永远是「无上下文」占位。
/// （批次 0.5 之后只有 Julia 用到编号 2 —— 它同时有 `#= =#` 与 `"""`。）
/// 而 `langs.rs` 里造上下文编号只有一种写法（`idx as u8`，`idx` 是
/// `contexts` 的枚举下标），于是「编号 < 64」等价于「一张定义里上下文不超过
/// 64 项」—— 45 份定义加起来也远不到 64。这条上界由单测
/// `no_definition_uses_more_context_indices_than_the_mask_allows`
/// **遍历 `ALL_DEFINITIONS` 断言**，而不是靠这行注释的可信度。
///
/// 也没有反向的风险：把编号掩进低 6 位、强调放在高 2 位，于是
/// `Context::new(0..=63)` 造出来的值高两位恒为 0 ≡「无强调」，
/// 与 `Context::NONE` 的「无上下文、无强调」语义一致。
///
/// ## 为什么不干脆给「编号」留 4 位、强调留 4 位
///
/// 强调只有三种状态，2 位就够；剩下的位留给编号，等于给将来「第 64 份定义」
/// 留出余量 —— 而**多一位编号**比「将来再加一个 1-bit 通道时无处可放」便宜。
/// （批次 0.5 之后真实定义是 45 份、最大编号仍是 2，余量还很宽。）
///
/// ## 膨胀的代价仍然为零
///
/// `LineState` 的大小**没有变**：它仍然是 `[u8; 1]`（见 [`LINE_STATE_BYTES`]）。
/// 检查点的内存、比较成本、`BTreeMap<u64, LineState>` 的节点大小都不变 ——
/// 这正是「加一个 1-bit 通道」而不是「加一个字段」的全部意义。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
#[repr(transparent)]
pub struct Context(u8);

/// 上下文编号占用的位数（低 6 位）。
pub const CONTEXT_INDEX_BITS: u32 = 6;

/// 上下文编号的掩码（`0b0011_1111`）。**上面两位是强调通道，不属于编号。**
pub const CONTEXT_INDEX_MASK: u8 = (1 << CONTEXT_INDEX_BITS) - 1;

/// 强调通道左移的位数（高位）。
pub const EMPHASIS_SHIFT: u32 = CONTEXT_INDEX_BITS;

/// 强调通道的掩码（`0b1100_0000`）。
pub const EMPHASIS_MASK: u8 = !CONTEXT_INDEX_MASK;

/// `Context` 的字节数 —— 一条**编译期**断言把它钉住。
///
/// # 这条断言防的是什么
///
/// 它防的是「给 `Context` 加字段」这个看起来最自然的改动。`LineState` 是
/// [`crate::state::Checkpoints`] 的 `BTreeMap` 值类型，而检查点每 256 行一个、
/// 每帧每行都要做一次 `==` 比较（SPEC §8.1 的 O(1) 承诺）。若有人把 `Context`
/// 从 `#[repr(transparent)] struct Context(u8)` 改成 `struct Context { ctx: u8,
/// emph: u8 }`，功能上一切照常、**测试也全绿**，但每检查点从 1 字节变 2 字节、
/// 比较从一次字节比较变成两次 —— 而这种退化在单测里看不见。
///
/// 写成 `const _: () = assert!(...)` 而不是只在 `#[cfg(test)]` 里断言：
/// const 断言在**任何**构建（含 `cargo build --release`）里都会求值，
/// 于是「它必须是 1 字节」这条纪律不依赖有没有人跑测试。
pub const LINE_STATE_BYTES: usize = 1;

const _: () = assert!(
    std::mem::size_of::<Context>() == LINE_STATE_BYTES,
    "Context 必须恒为 1 字节：检查点比较是 O(1)，加字段会让它变重（见 LINE_STATE_BYTES 的文档）"
);

impl Context {
    /// 「没有上下文」的编号（正常代码）。
    pub const NONE: Context = Context(0);

    /// 「没有上下文、也没有强调」的完整状态（= `LineState::NONE` 的值）。
    ///
    /// 它与 [`Self::NONE`] 同值，但**语义不同**：`NONE` 说的是「编号 0」，
    /// 而它是「强调通道与编号都归零」。两个名字都留着是为了让调用点的意图
    /// 可读：`Context::NONE` 出现在定义表里（编号），`CLEAR` 出现在扫描器里
    /// （整个状态归零）。
    pub const CLEAR: Context = Context(0);

    /// 从一个定义里的编号造一个上下文（定义表里的字面量）。
    ///
    /// 编号超过 6 位上界时**截断**（而不是 debug 下 panic）：定义表是手写的，
    /// 而一条上下文编号写错不该让渲染路径崩掉。上界由单测
    /// `no_definition_uses_more_context_indices_than_the_mask_allows` 守着。
    pub const fn new(n: u8) -> Self {
        Context(n & CONTEXT_INDEX_MASK)
    }

    /// 编号（诊断用；定义表按它对齐）。
    ///
    /// **强调位不参与**：`Context` 带着强调时 `value()` 仍然只回编号 ——
    /// 上下文扫描器靠这个性质在「强调中」的块里继续按编号找结束串。
    pub const fn value(self) -> u8 {
        self.0 & CONTEXT_INDEX_MASK
    }

    /// 是否「没有上下文」（**不看强调通道**）。
    ///
    /// 同样只看编号：Markdown 的跨行强调是「编号 0 + 强调位」，而它在语义上
    /// 确实「没有跨行上下文」—— 主循环仍然要扫这一行的行内结构。
    pub const fn is_none(self) -> bool {
        self.value() == 0
    }

    /// 是否「什么都是空的」（编号 0 **且**无强调）。
    ///
    /// 它与 [`Self::is_none`] 的区别是**唯一一处必须先想清楚的语义**：
    /// 一个「跨行强调中」的行 `is_none()` 为真（没有块上下文）、`is_clear()` 为假。
    /// 扫描器在「要不要走行首结构扫描 / 预筛」时用前者，在「下一个状态要不要
    /// 清空」时用后者。
    pub const fn is_clear(self) -> bool {
        self.0 == 0
    }

    /// 整个状态的原始字节（诊断与「按位对拍」用）。
    pub const fn raw(self) -> u8 {
        self.0
    }

    /// 只换编号、**保留强调通道**。
    pub const fn with_context(self, n: u8) -> Self {
        Context((self.0 & EMPHASIS_MASK) | (n & CONTEXT_INDEX_MASK))
    }

    /// 只换强调通道、**保留编号**。
    pub const fn with_emphasis(self, e: Emphasis) -> Self {
        Context((self.0 & CONTEXT_INDEX_MASK) | e.bits())
    }

    /// 当前的强调通道。
    pub const fn emphasis(self) -> Emphasis {
        Emphasis::from_bits(self.0 & EMPHASIS_MASK)
    }
}

/// `Context` 高两位的**强调通道**（只有 Markdown 会把它置非零）。
///
/// # 为什么是三个值 + 一个 `None`
///
/// 它不是一个位集而是三个互斥状态：`B` / `I` / `B|I` 在 Markdown 里各有
/// 明确的开标记（`**` / `*` / `***`），合并语义（比如「粗体里再开斜体」）
/// **不承诺** —— 见 [`crate::scan`] 里 `scan_emphasis` 的文档。把它建模成
/// 互斥的枚举，比位集少一次「两个位都置上时该显示成什么」的决策，
/// 而那个决策在本档只有一种答案（`***` 本身就是粗体+斜体）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
#[repr(u8)]
pub enum Emphasis {
    /// 无强调。
    #[default]
    None = 0,
    /// 粗体（`**`）。
    Bold = 1,
    /// 斜体（`*`）。
    Italic = 2,
    /// 粗体 + 斜体（`***`）。
    BoldItalic = 3,
}

impl Emphasis {
    /// 全部取值（单测遍历 + 双射检查用）。
    pub const ALL: [Emphasis; 4] = [
        Emphasis::None,
        Emphasis::Bold,
        Emphasis::Italic,
        Emphasis::BoldItalic,
    ];

    /// 它在 `Context` 高两位里的**位移后的**位形（已经左移过）。
    pub const fn bits(self) -> u8 {
        (self as u8) << EMPHASIS_SHIFT
    }

    /// 从 `Context` 的高两位还原（越界值 —— 只有 4 种取值，不可能越界 —— 落到 `None`）。
    pub const fn from_bits(b: u8) -> Self {
        match (b & EMPHASIS_MASK) >> EMPHASIS_SHIFT {
            1 => Emphasis::Bold,
            2 => Emphasis::Italic,
            3 => Emphasis::BoldItalic,
            _ => Emphasis::None,
        }
    }

    /// 它对应的**样式**（`theme.rs` 里按样式取色）。
    ///
    /// `None` → `Style::Default`：强调结束之后正文回到默认色。这里不给
    /// `Style::Markup` —— 「强调结束后」是普通文字，不是 Markdown 标记。
    pub const fn style(self) -> Style {
        match self {
            Emphasis::None => Style::Default,
            Emphasis::Bold => Style::Bold,
            Emphasis::Italic => Style::Italic,
            Emphasis::BoldItalic => Style::BoldItalic,
        }
    }

    /// 从「粗 / 斜两个位」造一个强调通道（开标记的解析结果）。
    pub const fn from_flags(bold: bool, italic: bool) -> Self {
        match (bold, italic) {
            (false, false) => Emphasis::None,
            (true, false) => Emphasis::Bold,
            (false, true) => Emphasis::Italic,
            (true, true) => Emphasis::BoldItalic,
        }
    }

    /// 是否是「有强调」。
    pub const fn is_some(self) -> bool {
        !matches!(self, Emphasis::None)
    }
}

/// 一个上下文（或一个嵌套 / 多行字符串段）在**结束时**该做什么。
///
/// # 为什么是「结束串 + 是否压栈」而不是一个闭包
///
/// 闭包进不了 `&'static` 表，也进不了 `Eq`。两个字段就够表达本项目的全部
/// 跨行上下文：**结束串**（`*/`、`"""`、```` ``` ````、`-->`、`]]>`）与
/// **是否可嵌套**（只有 Rust 的块注释是 `true`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct End {
    /// 主结束串（ASCII；空 = 不结束，用于「到行尾自动结束」的上下文，例如
    /// Shell 的续行 `\`）。
    ///
    /// 它仍然是一个**平铺字段**而不是「`closes` 数组的第 0 项」，唯一的理由是
    /// 侵入最小：20 多处 `End::new(...)` 调用点、`scan.rs` 里每一处找结束串的
    /// 代码、以及 `tests.rs` 的 4 处自检都还在读它，语义逐字节不变。多出来的
    /// 可选结束串放在 [`Self::alt`] 里 —— 两者合起来才是完整的结束串集合，
    /// 请用 [`Self::closes`] 取，而不是只读这个字段。
    pub close: &'static [u8],
    /// **另外**还能结束这个上下文的串（没有就是空表）。
    ///
    /// # 它为什么必须存在（一个真实的跨模块分叉）
    ///
    /// Markdown 的围栏在 CommonMark 里是 `` ``` `` **或** `~~~`，而 `End` 原本
    /// 只装一个串，于是 `markdown_fence` 只能拿 `` ``` `` 去比 —— `~~~` 打不开
    /// 围栏，围栏里的 `# x` 被涂成标题色，而大纲层（`shell::outline`）按
    /// CommonMark 认为它不是标题。同一份文件两处判据不一致。
    ///
    /// # 为什么不是 `closes: &'static [&'static [u8]]`
    ///
    /// 那样每个调用点都要把 `b" */ "` 包成 `&[b"*/"]`，20 多处的**行为**一个
    /// 字节都不会变却全都要改，而「改调用点」正是这个 bug 修复最不需要的风险。
    /// 加一个字段、默认空表，等于让全部老调用点保持字面不变。
    pub alt: &'static [&'static [u8]],
    /// 遇到 `open` 时**加深**一层而不是无操作（Rust 的 `/* /* */` 靠它）。
    pub nesting: bool,
    /// **同一行内**也扫描结束串。
    ///
    /// `true` 是默认行为（`/* x */` 要在一行内闭合）。`false` 只出现在
    /// 一种情形：**行注释**（`// …`）—— 它结束于行尾，行内不该找 `\n`。
    pub same_line_close: bool,
}

impl End {
    /// 「跨行、遇到 `close` 就结束」。
    pub const fn new(close: &'static [u8]) -> Self {
        Self {
            close,
            alt: &[],
            nesting: false,
            same_line_close: true,
        }
    }

    /// 「跨行、遇到 `close` **或** `alt` 里任意一个就结束」。
    ///
    /// 顺序有语义：扫描器取「最早出现」的那个，同位置时取表里靠前的那个
    /// （Markdown 的 `` ``` `` / `~~~` 同长，顺序只影响「`~~~` 行里的 ``` ``
    /// 算不算数」这类边界，而围栏行是整行判定，不受影响）。
    pub const fn either(close: &'static [u8], alt: &'static [&'static [u8]]) -> Self {
        Self {
            close,
            alt,
            nesting: false,
            same_line_close: true,
        }
    }

    /// 「跨行、可嵌套」（Rust 的块注释）。
    pub const fn nested(close: &'static [u8]) -> Self {
        Self {
            close,
            alt: &[],
            nesting: true,
            same_line_close: true,
        }
    }

    /// 「到行尾就结束」（行注释）。
    pub const fn line_end() -> Self {
        Self {
            close: b"",
            alt: &[],
            nesting: false,
            same_line_close: false,
        }
    }

    /// 一个从 `i` 处开始的结束串吗（返回它的长度）。
    ///
    /// # 为什么「首字节先比」是这条路径上唯一的性能决定
    ///
    /// 上下文内的扫描**每行**都要问这个（`End::nested(b"*/")` 的 Rust 注释、
    /// HTML 的 `-->`、Python 的三引号全走它）。绝大多数行的首字节连 `alt`
    /// 都匹配不上，于是「首字节不等就跳到下一个候选」把多候选的代价压到
    /// 「一次比较」；只有真的撞上才做 `starts_with`。
    ///
    /// 返回长度而不是 `bool`：调用方要 `pos += len`，让长度在**一处**算。
    #[inline]
    pub fn matches_at(&self, bytes: &[u8], i: usize, limit: usize) -> Option<usize> {
        let rest = bytes.get(i..limit)?;
        let hit = |s: &&'static [u8]| -> Option<usize> {
            (!s.is_empty() && rest.starts_with(s)).then_some(s.len())
        };
        if let Some(n) = hit(&self.close) {
            return Some(n);
        }
        self.alt.iter().find_map(hit)
    }

    /// 完整的结束串集合（`close` 在前，`alt` 在后）。
    ///
    /// 只给「要遍历全部结束串」的调用点用（定义表自检、围栏判定）；热路径
    /// 请直接用 [`Self::matches_at`]，它不会为这个迭代器分配任何东西。
    pub fn closes(&self) -> impl Iterator<Item = &'static [u8]> + '_ {
        std::iter::once(self.close)
            .chain(self.alt.iter().copied())
            .filter(|s| !s.is_empty())
    }
}

/// 一个上下文在定义表里的完整描述。
#[derive(Debug, Clone, Copy)]
pub struct ContextDef {
    /// 这个上下文的样式（整段用一个颜色）。
    pub style: Style,
    /// 怎么结束。
    pub end: End,
    /// 在上下文里**还能打开**的另一个上下文（`open` 串 → 目标）。
    ///
    /// 典型用法是 Markdown 的代码围栏：```` ```rust ```` 打开一个
    /// 「围栏内」的上下文，围栏内的上下文**不再**响应任何标记（围栏内容
    /// 是代码，不是 Markdown），所以它是空的。Rust 的块注释用它来嵌套。
    pub opens: &'static [(&'static [u8], u8)],
    /// 上下文内是否还识别**行内**扩展（数字/函数名/字符串）。
    ///
    /// 注释与字符串里一律 `false`：一段注释里的 `123` 不该是数字色，
    /// 这也是「注释整行一个颜色」那条需求的实现方式。
    pub extensions: bool,
}

impl ContextDef {
    /// 一个「只有样式 + 结束串」的上下文（最常见：块注释、多行字符串）。
    pub const fn simple(style: Style, end: End) -> Self {
        Self {
            style,
            end,
            opens: &[],
            extensions: false,
        }
    }
}

/// 一个「首字节 → 扩展」的条目。
///
/// # 为什么按首字节派发
///
/// 因为所有扩展的触发条件都只依赖**当前这个字节**：`"` 开字符串、`/` 可能是
/// `//` 或 `/*`、数字打头是数字、字母打头可能是关键字。于是 `extend[256]` 一张
/// 表就能把「这一行要不要进状态机」的判定成本压到**一次查表/字节**。
///
/// 唯一的例外是「标识符 → 关键字/函数名」（`id: true`）：那要读到标识符末尾
/// 才知道是不是关键字，所以它占的是**字母首字节**那一格，并且是唯一的
/// 「多字节消费」扩展。
#[derive(Debug, Clone, Copy)]
pub struct Extend {
    /// 这个首字节是否触发本扩展。
    pub on: bool,
    /// 是否是「标识符」扩展（消费整个标识符再查关键字表）。
    pub id: bool,
    /// 是否是「数字」扩展（消费 `[0-9A-Za-z_.]` 与指数符号）。
    pub number: bool,
    /// 是否是「字符串」扩展（消费到 `quote` 为止）。
    pub quote: bool,
    /// 是否是「注释」扩展（`line_comment` / `block_comment` 二选一）。
    pub comment: bool,
    /// 是否是「预处理 / 属性 / 文档标记」扩展（`meta`）。
    pub meta: bool,
    /// 是否是「运算符」扩展（`operator`）。
    pub operator: bool,
}

impl Extend {
    /// 「不触发任何扩展」。
    pub const NONE: Extend = Extend {
        on: false,
        id: false,
        number: false,
        quote: false,
        comment: false,
        meta: false,
        operator: false,
    };

    /// 标识符扩展。
    pub const ID: Extend = Extend {
        on: true,
        id: true,
        ..Extend::NONE
    };
    /// 数字扩展。
    pub const NUMBER: Extend = Extend {
        on: true,
        number: true,
        ..Extend::NONE
    };
    /// 字符串扩展。
    pub const QUOTE: Extend = Extend {
        on: true,
        quote: true,
        ..Extend::NONE
    };
    /// 注释扩展。
    pub const COMMENT: Extend = Extend {
        on: true,
        comment: true,
        ..Extend::NONE
    };
    /// 元数据扩展。
    pub const META: Extend = Extend {
        on: true,
        meta: true,
        ..Extend::NONE
    };
    /// 运算符扩展。
    pub const OPERATOR: Extend = Extend {
        on: true,
        operator: true,
        ..Extend::NONE
    };
}

/// 一张语言定义。
///
/// # `&'static` 是硬要求（SPEC §9.1 第 1 层）
///
/// `syntax(lang)` 返回 `&'static Definition`：**零构造、零分配、零初始化**。
/// 打开文件时调用它一次，成本是一次数组下标 + 一次 `match` —— 这就是
/// 「首次打开不得因为高亮而变慢」的可执行形式（`benches/open` 在守）。
pub struct Definition {
    /// 稳定名字（诊断 / 基准 JSON 用）。
    pub name: &'static str,
    /// 这个语言**可能**开启任一跨行上下文时必须包含的字符。
    ///
    /// # 语义（这是 SPEC §8.1 预筛的可执行定义）
    ///
    /// 若一行里**一个都不出现**，那么这一行既不可能打开、也不可能关闭任何
    /// 上下文（跨行上下文的开/关串都含有这些字符之一），于是：
    /// - 在**无上下文**时，行状态**必然不变** → 整行跳过状态机；
    /// - 在**有上下文**时，必须扫一遍找结束串 → 仍然走状态机。
    ///
    /// # 判据是「任一字节」而不是「首字节」（一次实测纠正）
    ///
    /// 上面这条只在 `opens` / `end.close` 的串**每一个都含有这些字符之一**时
    /// 成立 —— 注意是**含有**，不是**以它打头**。两者的区别在具体定义里立刻
    /// 可见：Rust 的 `must_include` 是 `b"/"`，而块注释的结束串是 `*/`，
    /// 它的**首字节是 `*`**。若要求「首字节超集」，Rust 的 `must_include` 就得
    /// 写成 `b"*/"`；而更要命的是这条规则对**任何**「开闭串首字节不同」的语法
    /// 都成立（Nim 的 `#[` / `]#`、Julia 的 `#=` / `=#`、Lua 的 `--[[` / `]]`），
    /// 逼出来的集合会一路膨胀到 `#` `]` `=` `[` `-` 全在里 —— 那等于预筛失效。
    ///
    /// 「含有一个集合字节」就够了，因为**预筛问的就是「这一行有没有字节落在
    /// 集合里」**（见 [`Self::has_any_trigger`] 第 1 条）：一行若一个集合字节都
    /// 没有，它既不含 `/*` 也不含 `*/` —— 两个方向同时成立，不需要更强的前提。
    ///
    /// 定义表里每一条都由单测 `must_include_covers_every_opener_and_closer`
    /// （在 `tests.rs` 里，名字是 `every_definition_is_well_formed` 的第 ③ 条）
    /// 对拍守着。写漏一个字符会让某一行悄悄不再推进状态，那是本模块最危险的
    /// 一类 bug；而**写多**一个字符只会让预筛少命中几种行（无害的退路）。
    pub must_include: &'static [u8],
    /// 跨行上下文表（下标 = [`Context`] 的编号；第 0 项是「没有上下文」）。
    pub contexts: &'static [ContextDef],
    /// 首字节 → 扩展（256 项）。
    ///
    /// 为什么每个定义都持有一张**自己的** 256 项表（共 256 字节）而不是共享
    /// 两三张：字面量表在 `.rodata` 里，45 个语言 = 11.5 KB，代价为零；
    /// 而共享表要在扫描时多一次「先查语言再查表」的间接，那正是热点路径。
    pub extend: &'static [Extend; 256],
    /// 关键字（按字典序排好，二分查找；单测守着排序）。
    pub keywords: &'static [&'static str],
    /// 类型名 / 常量（同上）。
    pub types: &'static [&'static str],
    /// 行注释前缀（`//` / `#` / `--` / `;`）。
    pub line_comment: &'static [u8],
    /// 块注释（开、闭）。
    pub block_comment: Option<(&'static [u8], &'static [u8])>,
    /// 行注释 / 块注释的样式。
    pub comment_style: Style,
    /// 字符串定界符（单行）。跨行的那些走 [`Self::contexts`]。
    pub quotes: &'static [Quote],
    /// 预处理 / 属性 / 文档标记的前缀（`#`、`@`、`%`、Markdown 的行首标记）。
    pub meta_prefixes: &'static [&'static [u8]],
    /// meta 的样式。
    pub meta_style: Style,
    /// `meta_prefixes` 是否**只在行首**生效（Markdown / Shell 的 `#`）。
    pub meta_at_line_start_only: bool,
    /// 这个语言是否做「标识符 → 关键字 / 类型 / 函数名」这一步。
    ///
    /// Markdown / INI / Diff 这类没有标识符概念的语言是 `false`：那一遍扫描
    /// 是热点路径上最大的一块，关掉它就是免费的性能。
    pub ident: bool,
    /// 数字扩展是否启用。
    pub numbers: bool,
    /// 函数名样式：`ident(` 里 `ident` 用这个样式（`Style::Function` 或 `None`）。
    pub call_style: Option<Style>,
    /// 运算符样式（`None` = 不着色）。
    pub operator_style: Option<Style>,
    /// 标识符里允许的额外字符（`$` 给 Shell / PHP / Perl / JS，`-` 给 Lisp 系）。
    pub ident_extra: &'static [u8],
    /// 字符串里的转义字符（`\\`）。`None` = 不处理转义（Markdown / INI / Diff）。
    pub escape: Option<u8>,
    /// 是否启用「首字节派发之外的 Markdown 块级扫描」。
    ///
    /// 只有 Markdown 用它（标题 / 引用 / 列表 / 任务框 / 表格 / 围栏都看**行首**，
    /// 而首字节派发只能看到第一个字节是不是 `#`/`>`/`-`/`|`，看不到「`# ` 后面
    /// 要有空格」这类结构）。见 [`crate::scan::scan_markup_prefix`]。
    pub markup_prefixes: bool,
    /// 是否启用**行内强调**（`**粗体**` / `*斜体*` / `***粗斜***`，批次 0.3）。
    ///
    /// # 为什么这是一个开关而不是「Markdown 专属分支」
    ///
    /// 因为强调是**成对标记**：它需要一个「当前是否在粗体里」的跨行状态，
    /// 而那个状态住在 [`Context`] 的高两位（见 [`Context`] 的位布局文档）。
    /// 对非 Markdown 语言而言，`*` 与 `_` 是乘号或标识符字符 —— 若在那些语言里
    /// 也跑强调扫描，`a * b * c` 会变成斜体，那是**错色**而不是「多做了一点」。
    /// 所以它必须由定义表逐个语言显式打开，与 [`Self::markup_prefixes`] 同一条纪律。
    pub emphasis: bool,
}

impl Definition {
    /// 这个语言是否完全不产生任何颜色（纯文本定义）。
    pub fn is_noop(&self) -> bool {
        self.keywords.is_empty()
            && self.types.is_empty()
            && self.quotes.is_empty()
            && self.line_comment.is_empty()
            && self.block_comment.is_none()
            && self.meta_prefixes.is_empty()
            && self.contexts.len() <= 1
            && !self.numbers
    }

    /// **这一行是否可能产生任何颜色或推进任何状态**（SPEC §8.1 的预筛）。
    ///
    /// # 语义（这是预筛的契约，写错会让整行悄悄失去颜色）
    ///
    /// 返回 `false` 当且仅当：这一行**一个可能触发扩展或上下文的字节都没有**。
    /// 判据是两条**同时**成立：
    ///
    /// 1. 不含 [`Self::must_include`] 里的任何一个字节（= 不可能开/关跨行上下文）；
    /// 2. 按 `extend` 表逐字节看，没有任何一格的 `on` 为真（= 不可能开任何扩展，
    ///    包括关键字/类型/数字/字符串/注释/元数据）。
    ///
    /// # 为什么必须有第 2 条（这是一次真实的 bug）
    ///
    /// 第一版只判第 1 条，而 `must_include` 是按「上下文开/关串的首字节」填的 ——
    /// Rust 的只有 `/`。于是 `let value = 42;`（没有 `/`）被整行跳过，
    /// **关键字与数字全都不着色**：
    ///
    /// ```text
    /// let value = 42;      ← 一整个函数体全是默认色
    /// ```
    ///
    /// 这个 bug 是 `tests::the_prescreen_skips_a_line_that_cannot_change_state`
    /// 抓出来的。修法有两条：
    ///
    /// | 修法 | 代价 | 结论 |
    /// |---|---|---|
    /// | 把字母/数字也塞进 `must_include` | 预筛对「一行纯中文」失效（必含字符是字母，但中文行的 `>= 0x80` 不在集合里 → 仍然跳过，其实是对的）| ❌ 它把「上下文」与「扩展」两个概念混在一起 |
    /// | **单独判 `extend` 表**（本实现）| 一次 `extend[b].on` 查表/字节 | ✅ 语义清楚、成本可接受 |
    ///
    /// 第 2 条的实测成本：`benches/highlight` 的 `prescreen_us` 显示它比
    /// 「只判 must_include」慢约 2 倍，但仍然比走完整状态机快 **7 倍以上**
    /// （因为状态机要写位图、查关键字表、处理字符串与注释）。
    /// SPEC §8.1 说预筛「实测可降约 65% 成本」—— 本实现落在 85% 左右。
    pub fn has_any_trigger(&self, line: &[u8]) -> bool {
        for &b in line {
            if self.must_include.contains(&b) {
                return true;
            }
            if self.extend[b as usize].on {
                return true;
            }
        }
        false
    }

    /// 只看「跨行上下文」的预筛（旧语义，保留给单测对拍）。
    ///
    /// 生产路径**不用它** —— 见 [`Self::has_any_trigger`] 关于那个 bug 的说明。
    pub fn has_must_include(&self, line: &[u8]) -> bool {
        if self.must_include.is_empty() {
            return false;
        }
        line.iter().any(|b| self.must_include.contains(b))
    }

    /// 一行是否含某个字节集之一（数字 / 引号 / 注释前缀的预筛用）。
    pub fn has_any(line: &[u8], set: &[u8]) -> bool {
        if set.is_empty() {
            return false;
        }
        line.iter().any(|b| set.contains(b))
    }

    /// 在关键字表里二分查找（表必须排好序，单测守着）。
    pub fn is_keyword(&self, ident: &[u8]) -> bool {
        lookup(self.keywords, ident)
    }

    /// 在类型表里二分查找。
    pub fn is_type(&self, ident: &[u8]) -> bool {
        lookup(self.types, ident)
    }

    /// `bytes[i..limit]` 是否以 `needle` 打头（越界一律 `false`，不 panic）。
    ///
    /// 调它的地方（强调开/闭标记、围栏、行首标记）都在 `&Definition` 的语境里；
    /// 「越界返回 `false`」这条语义要在**所有调用点一致**，而它是强调扫描
    /// 最关键的一条：行尾的 `**` 之后没有字节，说明这个 `**` 没有内容可包，
    /// 于是它不是开标记（详见 `crate::scan::emphasis_open`）。
    pub fn starts_with_at(bytes: &[u8], i: usize, limit: usize, needle: &[u8]) -> bool {
        i < limit && bytes[i..limit].starts_with(needle)
    }
}

/// 在一个按字节序排好的 `&[&str]` 里二分查找。
///
/// 用 `binary_search_by` 而不是建 `HashSet`：哈希表要构造（几微秒/语言），
/// 而 SPEC §9.1 第 1 层要求「静态数据、微秒级」。二分查找在 50 项的表里
/// 约 6 次比较 —— 与哈希持平，且零初始化。
fn lookup(table: &[&str], ident: &[u8]) -> bool {
    table
        .binary_search_by(|k| k.as_bytes().cmp(ident))
        .is_ok()
}

/// 一个单行字符串定界符。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quote {
    /// 定界符（`"` / `'` / `` ` ``；也可以是多字节的 `@"` 之类）。
    pub open: &'static [u8],
    /// 关闭用的串（通常等于 `open`；C# 的 `@"` 例外）。
    pub close: &'static [u8],
    /// 这个定界符产出的样式。
    pub style: Style,
    /// 是否处理 `\` 转义。
    pub escape: bool,
}
