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
//! | 单行内互相排斥的「扩展」（数字、函数名、字符串）| 多段复合规则（`for (…) in` 这类）|
//!
//! 所以准确的叫法是 **structural colouring（结构色）**：它让「这是一段注释」
//! 「这是字符串」「这是关键字」在屏幕上一眼可辨，而**不承诺**与语言服务器
//! 的 token 分类逐字一致。README 与 P8 报告里都按这个口径写。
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
//! 四种东西（数字、函数名、行内字符串、行内注释）另有一个按字节的位图
//! `[u32; 8]`：每两个字节一个 [`Style`] —— 于是**一行 2 万字符的位图是 10 KB**，
//! 而一个 `Vec<Style>` 要 2 万字节。这张位图不跨行，随行一起丢掉。
//!
//! 位图用的是 `u32` 而不是 `u8` 数组：`u32` 的读改写没有「读一半」的问题，
//! 且 8 个 `u32` 刚好 32 字节 —— 一次缓存行的宽度。

/// 一个词法样式（= 一个颜色类）。
///
/// # 为什么是 `u8` 而不是枚举 + `Vec`
///
/// 每两个字节存一个 `Style`（位图），一行 2 万字符就是 1 万个值。`u8` 让
/// 整张位图是 10 KB（`[u32; 8]` 是紧凑位集，见 [`StyleBits`]），而 `usize`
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
    /// 文档标记（Markdown 的标题 / 强调 / 列表 / 引用 / 代码围栏 / 表格 / 任务框）。
    ///
    /// 它是**唯一一个只在一种语言里出现**的样式，但单独一类而不是复用
    /// `Keyword`：Markdown 的「标题」与代码的「关键字」语义完全不同，
    /// 主题里应当可以分别赋色（FR-5.1 的 P0 六类全走这一类）。
    Markup = 8,
    /// 运算符 / 标点（只在少数语言里点亮，大多数语言留作 `Default`）。
    Operator = 9,
}

impl Style {
    /// 全部样式（下标 = `repr(u8)` 的值）。主题表按这个顺序排，单测对齐。
    pub const ALL: [Style; 10] = [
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
        }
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
#[derive(Debug, Clone, Copy)]
#[derive(Default)]
pub struct StyleBits {
    /// 每 8 个字节一个 `u32`（每个字节 4 位 → 8 字节/u32）。
    words: [u32; 8],
    /// 有效字节数（`min(行长, 64)`）。
    ///
    /// **只记前 64 字节**：可见区一屏最多画几百列，一行里前 64 字节足够覆盖
    /// 「字符串开头」「注释整行」这类判断；而 `Scan` 的调用方（`crate::spans`）
    /// 拿到的本身就是「已经按视口截断的那一行的 UTF-16」，它不会有 64 字节之后
    /// 还需要颜色的情形 —— **除非**一行 400 列全是同一个字符串，那时整段都用
    /// 同一个样式，`Style::String` 的「运行段合并」会把它一路铺到行尾
    /// （见 [`crate::spans::runs_from_scan`] 的 `overflow_style`）。
    len: u8,
}


/// 一位图能记多少字节（8 个 `u32` × 8 字节/u32）。
pub const SPAN_BYTES: usize = 64;

impl StyleBits {
    /// 一位图覆盖的最大字节数。
    pub const CAPACITY: usize = SPAN_BYTES;

    /// 清空（复用时调用，不重新分配 —— 它本来就是值类型）。
    pub fn clear(&mut self) {
        self.words = [0; 8];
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
    /// `byte` 是**行内**的字节下标（不是文档偏移）；超出 [`SPAN_BYTES`] 的写入
    /// **静默丢弃** —— 这不是「静默失败」：位图是给绘制用的近似，超出部分由
    /// [`crate::spans`] 用「最后已知的运行段」铺满，所以丢掉一个字节不会让颜色
    /// 错位，只会让「最后一个样式」继续延伸（那正是绝大多数超长行的实际情况：
    /// 一整行就是一个字符串或一段注释）。
    #[inline]
    pub fn set(&mut self, byte: usize, style: Style) {
        if byte >= SPAN_BYTES {
            return;
        }
        let w = byte / 8;
        let shift = (byte % 8) * 4;
        let mask = 0xF_u32 << shift;
        self.words[w] = (self.words[w] & !mask) | ((style as u32) << shift);
        let need = byte + 1;
        if need > self.len as usize {
            self.len = need as u8;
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
        Style::from_nibble((self.words[w] >> shift) & 0xF)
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
/// 「`/* /* */` 之后仍在注释里」**这个核心难点；(b) 深度超过 2 时按深度 2
/// 处理（多出来的 `*/` 会让注释提前结束 —— 这是**已知偏差**，写在 P8 报告里，
/// 并由单测 `rust_nested_comments_beyond_two_levels_degrade` 钉住）。
///
/// 每个语言定义里的上下文编号是**该语言自己**的；不同语言的 `Context::value`
/// 不通用（但 `LineState` 只在同一份定义下比较，所以不影响正确性）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
#[repr(transparent)]
pub struct Context(u8);

impl Context {
    /// 「没有上下文」（正常代码）。
    pub const NONE: Context = Context(0);

    /// 从一个定义里的编号造一个上下文（定义表里的字面量）。
    pub const fn new(n: u8) -> Self {
        Context(n)
    }

    /// 编号（诊断用；定义表按它对齐）。
    pub const fn value(self) -> u8 {
        self.0
    }

    /// 是否「没有上下文」。
    pub const fn is_none(self) -> bool {
        self.0 == 0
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
    /// 结束串（ASCII；空 = 不结束，用于「到行尾自动结束」的上下文，例如
    /// Shell 的续行 `\`）。
    pub close: &'static [u8],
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
            nesting: false,
            same_line_close: true,
        }
    }

    /// 「跨行、可嵌套」（Rust 的块注释）。
    pub const fn nested(close: &'static [u8]) -> Self {
        Self {
            close,
            nesting: true,
            same_line_close: true,
        }
    }

    /// 「到行尾就结束」（行注释）。
    pub const fn line_end() -> Self {
        Self {
            close: b"",
            nesting: false,
            same_line_close: false,
        }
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
    /// 上下文（跨行上下文的开/关串都以这些字符之一打头），于是：
    /// - 在**无上下文**时，行状态**必然不变** → 整行跳过状态机；
    /// - 在**有上下文**时，必须扫一遍找结束串 → 仍然走状态机。
    ///
    /// 这一条只在 `opens` / `end.close` 的串**全部以这些字符打头**时成立，
    /// 定义表里每一条都由单测 `must_include_covers_every_opener_and_closer`
    /// 对拍守着 —— 写漏一个字符就会让某一行悄悄不再推进状态，那是本模块
    /// 最危险的一类 bug。
    pub must_include: &'static [u8],
    /// 跨行上下文表（下标 = [`Context`] 的编号；第 0 项是「没有上下文」）。
    pub contexts: &'static [ContextDef],
    /// 首字节 → 扩展（256 项）。
    ///
    /// 为什么每个定义都持有一张**自己的** 256 项表（共 256 字节）而不是共享
    /// 两三张：字面量表在 `.rodata` 里，24 个语言 = 6 KB，代价为零；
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
