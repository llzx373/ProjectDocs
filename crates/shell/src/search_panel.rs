//! **搜索/替换条**：键盘状态机 + 文案 —— 纯逻辑，一个 Win32 类型都不出现。
//!
//! # 为什么这一层必须和 Win32 分开
//!
//! 搜索条与 `Ctrl+G` 输入条共用同一个绘制通道（正文区顶部一条、自绘、零新窗口类），
//! 但它的键盘语义复杂得多：两个输入框（找什么 / 换成什么）、两个复选框（大小写 /
//! 全词）、两条路径（`Enter` 下一处 vs `Ctrl+Enter` 全部替换）。这些全部是
//! **可测的纯逻辑** —— 把它们放进 `app.rs` 的 `key_ops` 里，就只能靠开窗口手工试。
//!
//! 所以本模块负责三件事，`app.rs` 只负责把结果画出来：
//!
//! | 职责 | 入口 |
//! |---|---|
//! | 收字符 / 退格 / Tab 切换字段 | [`Panel::push`] / [`Panel::backspace`] / [`Panel::tab`] |
//! | 虚拟键 → 动作（第三级模式拦截） | [`key_action`] |
//! | 状态栏与搜索条那一行字 | [`Panel::title`] / [`Panel::status`] |
//!
//! # 三层模式拦截（与现有两级共存）
//!
//! `app::key_ops` 原本是「输入条 / 关窗对话框」两级。搜索条是**第三级**，
//! 优先级排在最后（关窗对话框 > 输入条 > 搜索条）：
//!
//! ```text
//! if close_prompt_open() { … 只认 S / N / Esc }
//! else if prompt_open     { … 只认 Enter / Esc / Backspace }
//! else if search_open     { … 见 key_action：只认本模块定义的那些键 }
//! else                    { … 正文的编辑与导航 }
//! ```
//!
//! 为什么搜索条排在关窗对话框之后：关窗对话框要求用户**现在**做一个决定，它必须独占
//! 键盘（否则用户在面板上打 `s` 会同时往搜索框里输入一个 `s`）。
//!
//! # 为什么 `Esc` 的语义分两级
//!
//! `Esc` 第一次关掉搜索条并回正文（需求原文：「`Esc` 关闭并回到正文」）。但用户
//! 常常先要「取消正在跑的全文件搜索」而不想丢掉自己敲的模式 —— 所以**取消标志
//! 由 `app.rs` 在搜索还在跑时单独先处理**（`Esc` → 取消 → 再按一次才关闭）。
//! 本模块只声明这件事的**次序**（[`Action::Escape`] 的文档），实现交给 `app.rs`
//! 里那一处 `run_op`（那里才知道有没有搜索在跑）。
//!
//! # 「仅在选区」（FR-3.5）：一个开关 + 一组纯函数
//!
//! 开关本身是 [`Panel::toggle_only_selection`]（`Alt+R`，沿着 `Alt+C` / `Alt+W`
//! 的先例）。**范围**不是面板的状态：它是打开搜索条那一刻的**快照**（`range::Snapshot`），
//! 由 `app.rs` 拍下、存在 `SearchState` 里。范围怎么算、什么时候降级、降级时说什么，
//! 全部在 [`range`] 那个子模块里 —— 于是这三条规则都有单测，而 `app.rs` 只剩
//! 「拍快照 → 问 [`Panel::ranged_pattern`] → 交给后台任务」。

use projectdocs_core::search::{Pattern, PatternError, SearchOptions};
use projectdocs_core::ByteOffset;

/// 「仅在选区」的选项状态与**范围解析**（纯函数，全部可单测）。
///
/// # 这个模块回答的唯一问题
///
/// 「这次搜索扫哪一段？」—— 答案由三件事决定：用户开没开「仅在选区」、打开搜索条
/// 那一刻有没有选区、以及**现在**那个选区还在不在。三条规则都写死在这里，`app.rs`
/// 只负责把结果拿去用：
///
/// | 情形 | 结果 |
/// |---|---|
/// | 开关关着 | [`range::Choice::WholeDocument`]（与没有这个功能时**逐字节等价**） |
/// | 开关开着 + 选区仍然有效 | [`range::Choice::Selection`]（那一段，快照） |
/// | 开关开着 + 选区失效 | [`range::Choice::Degraded`]（降级成全文档，并如实标注原因） |
///
/// # 为什么降级成「全文档」而不是「禁用开关并提示」
///
/// 「禁用开关」在本项目的界面里没有第二个先例：搜索条的每个开关（`Alt+C` / `Alt+W`）
/// 都是「按下去就生效、再按一次就失效」，没有「按下去没反应」的形状。而一旦开了
/// 「只在选区」却**搜不到任何东西**，用户的第一反应是「我的程序坏了」—— 那比
/// 「超出选区了，我悄悄搜全文并说明一句」糟得多。所以：**开关永远可以按**，
/// 选区不在了就退回全文，并在状态栏用一句话说清楚（`[仅选区]` 变成
/// `[仅选区·选区已失效→全文]`）。
///
/// 另一半理由是可测性：一个「什么都不做」的开关必须被测试钉住它什么都不做，
/// 而「降级」是一条**有输出**的路径 —— 状态栏那句话就是它的输出。
pub mod range {
    use super::ByteOffset;

    /// 用户在**打开搜索条那一刻**框住的选区（快照）。
    ///
    /// # 为什么是快照，而不是「每次搜索时读当前选区」
    ///
    /// `app::key_ops` 在搜索条开着时把**除 `Esc` / `Enter` / `F3` / `Tab` / 退格 /
    /// `Alt` 开关以外的一切按键吞掉**（见 `key_action` 的「其余一律 `Swallow`」），
    /// 鼠标点击也不进正文（`WM_LBUTTONDOWN` 走的是同一条模式拦截）。所以搜索条
    /// 开着时正文选区**动不了** —— 它要么是打开那一刻的那一段，要么被 `goto_hit`
    /// 改成「命中的选区」（那是**搜索结果**，不是用户框的东西）。
    ///
    /// 于是「实时读当前选区」实际上等于「读上一次命中高亮的那一段」：用户按下
    /// `Enter` 跳到第一处之后，第二次搜索的范围会**悄悄变成那一处命中**。那是错的。
    ///
    /// 快照还有一个附加的好处：「共 N 处」这个数字在整个会话里是稳定的 —— 它对应
    /// 的范围不随跳转而收缩。
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Snapshot {
        /// 打开搜索条那一刻的选区（`None` = 当时没有非空选区）。
        pub selection: Option<(ByteOffset, ByteOffset)>,
        /// 那一刻文档多长。用来判「快照拍下之后文档被改到越界了没有」。
        pub doc_len: ByteOffset,
    }

    impl Snapshot {
        /// 拍一份快照。参数直接取 `caret::Caret::selection()` 与 `Document::len()`。
        ///
        /// 空选区（`anchor == head`）在这里就归一成 `None`：`has_selection()` 的不变量
        /// 与「有没有可搜的范围」是同一个问题，不该在两处各判一次。
        pub fn new(selection: Option<(ByteOffset, ByteOffset)>, doc_len: ByteOffset) -> Self {
            let selection = selection
                .map(|(a, b)| (a.min(b).min(doc_len), a.max(b).min(doc_len)))
                .filter(|(a, b)| b > a);
            Self { selection, doc_len }
        }

        /// 那一刻有没有非空选区。
        ///
        /// 生产路径目前不读它（`Snapshot::new` 已经把空选区归一成 `None`，判「有没有
        /// 范围」走 `resolve`），但它是 `Snapshot` 这个类型的不变量本身 —— 单测
        /// `an_empty_document_has_no_selection_and_does_not_degrade_by_accident` 用它
        /// 钉住「`(0,0)` 不算选区」。与 [`Panel::field`] 同一纪律：纯查询接口留着，
        /// 用 `cfg_attr` 而不是删掉。
        #[cfg_attr(not(test), allow(dead_code))]
        pub fn has_selection(&self) -> bool {
            self.selection.is_some()
        }
    }

    /// 这次搜索扫哪一段 —— 解析结果。
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Choice {
        /// 全文档（开关关着）。
        WholeDocument,
        /// 快照里那一段，而且它**现在**仍然有效。
        Selection(ByteOffset, ByteOffset),
        /// 开关开着，但快照里那一段不能用了 —— 退回全文档，并把原因说出来。
        ///
        /// 三个原因分开列而不是笼统一句「选区不可用」：它们对用户有不同含义
        /// （「你没框东西」vs「文档被改短了」），而状态栏那一行放得下。
        Degraded(Degraded),
    }

    /// 为什么降级成全文。
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Degraded {
        /// 打开搜索条时没有非空选区（只点了一下，或者根本没选）。
        NoSelection,
        /// 快照拍下之后文档被改短了，原范围已越界。
        OutOfRange,
    }

    impl Degraded {
        /// 给状态栏的一句话（`None` = 正常状态，不需要解释）。
        pub fn note(self) -> &'static str {
            match self {
                Self::NoSelection => "没有选区，已搜全文",
                Self::OutOfRange => "选区已越界，已搜全文",
            }
        }
    }

    /// 解析：开关 + 快照 + **现在**的文档长度 → 这次扫哪一段。
    ///
    /// # 为什么「文档长度」要重新传一遍（快照里已经有一份）
    ///
    /// 两份的用途不同：`Snapshot::doc_len` 是**拍快照那一刻**的长度（用来判「当时
    /// 那个选区是不是本来就合法」），`doc_len` 参数是**现在**的长度（用来判「快照
    /// 之后文档有没有被改短」）。只留后者的后果是：打开搜索条那一刻光标就在文档末尾
    /// 之后（一次撤销刚把文档改短）的情形会被误判成「刚被改短」。
    pub fn resolve(on: bool, snapshot: &Snapshot, doc_len: ByteOffset) -> Choice {
        if !on {
            return Choice::WholeDocument;
        }
        let Some((start, end)) = snapshot.selection else {
            return Choice::Degraded(Degraded::NoSelection);
        };
        // 越界判据用**现在**的文档长度：搜的是一个快照，而快照的坐标要落在现文档里
        // 才有意义。两端都夹而不是只夹 `end`：文档若从中段被删短，`start` 也可能
        // 落在末尾之外 —— 那时「夹住」得到的是一段**别人**的文本，宁可降级。
        if end > doc_len || start > doc_len || end <= start {
            return Choice::Degraded(Degraded::OutOfRange);
        }
        Choice::Selection(start, end)
    }
}

/// 当前编辑哪个字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    /// 「查找」框。
    Find,
    /// 「替换为」框。
    Replace,
}

/// 搜索条的一个动作（由虚拟键翻译而来，`app.rs` 据此改文档或换状态）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// 关闭搜索条（`Esc`；搜索在跑时 `app.rs` 会先取消它）。
    Escape,
    /// 下一处（`Enter` / `F3`）。
    Next,
    /// 上一处（`Shift+Enter` / `Shift+F3`）。
    Previous,
    /// 替换当前这处并跳到下一处（`Ctrl+Enter`，只在替换条里）。
    ReplaceOne,
    /// 全部替换（`Alt+Enter`，只在替换条里）。
    ReplaceAll,
    /// **阶段四 2.2**：全量替换预览（`Alt+P`，只在替换条里）—— 把「替换后会变成
    /// 什么样」生成真 hunk，并用只读标签页打开统一 diff。
    PreviewDiff,
    /// 切换「大小写敏感」（`Alt+C`）。
    ToggleCase,
    /// 切换「全词」（`Alt+W`）。
    ToggleWord,
    /// 切换「正则」（`Alt+E`，FR-3.3）。
    ToggleRegex,
    /// 切换「仅在选区」（`Alt+R`，FR-3.5）。
    ToggleSelection,
    /// 在「查找」/「替换为」之间切换（`Tab`）。
    SwitchField,
    /// 什么都不做（键被搜索条吞掉，不落到正文）。
    Swallow,
}

/// 搜索条的键盘状态。
///
/// **不含**结果集与后台任务 —— 那些属于 `app.rs` 的 `WindowRun`（它们要跨帧存活，
/// 且与文档绑定）。本结构只描述「用户正在输入什么」。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Panel {
    /// 是否处于替换模式（`Ctrl+H` 打开时为 `true`，`Ctrl+F` 为 `false`）。
    replace_mode: bool,
    /// 「查找」框的内容（UTF-8 字节；接受任意字节，与核心层同一口径）。
    find: Vec<u8>,
    /// 「替换为」框的内容。
    replace: Vec<u8>,
    /// 当前编辑哪个字段。
    field: Field,
    /// 选项（大小写 / 全词）。
    options: SearchOptions,
    /// **FR-3.5**：「仅在选区」开着吗（`Alt+R`）。
    ///
    /// 只管**开关**；范围本身不在这里（它是打开搜索条那一刻的快照，属于 `app.rs` 的
    /// `SearchState`，见 `range::Snapshot` 的注释）。这个字段与 `options` 分开存是
    /// 有意的：开关可以被用户在任何时刻按，而范围从打开那一刻就定了 —— 两者的
    /// 生命周期不同，放在一起会让人以为改开关能改范围。
    only_selection: bool,
    /// 「仅在选区」开着、但选区失效时的降级原因（`None` = 不用解释）。
    ///
    /// 由 `app.rs` 在每次重起搜索时按 `range::resolve` 的结果写入 —— 本模块只知道
    /// 「要不要显示」，不该自己去读光标（那就测不了了）。
    degrade: Option<range::Degraded>,
    /// 上一次编译的结果（`None` = 模式合法且非空）。
    ///
    /// 缓存它而不是每次按键重新编译：编译要解析模式（正则模式还要建 NFA），
    /// 而「状态栏显示什么」每帧都要问一次。
    error: Option<PatternError>,
}

impl Panel {
    /// 新建：`Ctrl+F`（`replace_mode = false`）或 `Ctrl+H`（`true`）。
    ///
    /// 初始内容为空、焦点在「查找」、选项取默认（大小写不敏感、不全词）——
    /// 与 `SearchOptions::default()` 同一口径。
    pub fn new(replace_mode: bool) -> Self {
        Self {
            replace_mode,
            find: Vec::new(),
            replace: Vec::new(),
            field: Field::Find,
            options: SearchOptions::default(),
            only_selection: false,
            degrade: None,
            error: Some(PatternError::Empty),
        }
    }

    /// 是不是替换模式（`Ctrl+H`）。
    pub fn is_replace_mode(&self) -> bool {
        self.replace_mode
    }
    /// **C06**：把查找条原地升级成替换条。
    ///
    /// 不能重新 `Panel::new(true)` 再逐字节搬 find：`find` 是 UTF-8，逐字节
    /// `from_utf8(&[b])` 会把 CJK 全部丢掉；而且会忘掉 `only_selection` 等选项。
    pub fn upgrade_to_replace(&mut self) -> bool {
        if self.replace_mode {
            return false;
        }
        self.replace_mode = true;
        self.field = Field::Find;
        true
    }

    /// 当前字段（界面诊断与单测用；生产路径只用 `target_mut`）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn field(&self) -> Field {
        self.field
    }

    /// 选项。
    pub fn options(&self) -> SearchOptions {
        self.options
    }

    /// **P4**：按设置里的「新搜索默认值」初始化三个开关。
    ///
    /// 直接赋值而不是连按 `toggle_*`：那三个方法是给按键用的，它们还会动别的
    /// 状态（焦点 / 错误缓存），这里只想要三个布尔。
    pub fn set_defaults(&mut self, defaults: SearchOptions) {
        self.options = defaults;
        self.error = Some(PatternError::Empty);
    }

    /// 「查找」框的原文。
    pub fn find_bytes(&self) -> &[u8] {
        &self.find
    }

    /// 「替换为」框的原文。
    pub fn replace_bytes(&self) -> &[u8] {
        &self.replace
    }

    /// 模式编译结果（`Ok` = 可搜）。
    pub fn pattern(&self) -> Result<Pattern, PatternError> {
        Pattern::new(&self.find, self.options)
    }

    /// 空模式 / 非法模式的提示（`None` = 可以搜）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn error(&self) -> Option<PatternError> {
        self.error
    }

    /// 重新编译并缓存结果（每次改动都调）。
    fn revalidate(&mut self) {
        self.error = Pattern::new(&self.find, self.options).err();
    }

    /// 是否可搜（模式合法且非空）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn can_search(&self) -> bool {
        self.error.is_none()
    }

    /// 输入一个字符。返回 `true` 表示内容变了。
    ///
    /// 控制字符（`< 0x20`、`0x7F`）一律忽略：它们要么已经由 `WM_KEYDOWN` 处理成
    /// 动作（`Enter` / `Esc` / `Tab` / 退格），要么是 `WM_CHAR` 重复送来的一份 ——
    /// 收进来会让搜索框里出现看不见的字节，而「搜不到」的原因从此无从查起。
    pub fn push(&mut self, ch: char) -> bool {
        if (ch as u32) < 0x20 || ch == '\u{7f}' {
            return false;
        }
        // 一个 `char` 编成 UTF-8 最多 4 字节 —— 栈上缓冲，不分配。
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        let target = self.target_mut();
        // 上界：面板放不下更多。与 `PromptState` 同一纪律（不静默截断一个看不见的
        // 长度，而是明确拒绝继续收）。
        if target.len() + s.len() > MAX_PATTERN_BYTES {
            return false;
        }
        target.extend_from_slice(s.as_bytes());
        self.revalidate();
        true
    }

    /// 退格（删一个**字符**，不是字节）。返回 `true` 表示内容变了。
    ///
    /// 按字符删而不是按字节：中文/emoji 的用户语义是「删掉一个字」，按字节删会
    /// 留下半个 UTF-8 序列，而那个序列在字节搜索里是一个**永远匹配不上**的模式
    /// —— 用户看到的是「明明删了却搜不到」。
    pub fn backspace(&mut self) -> bool {
        let target = self.target_mut();
        if target.is_empty() {
            return false;
        }
        let mut i = target.len() - 1;
        while i > 0 && (target[i] & 0xC0) == 0x80 {
            i -= 1;
        }
        target.truncate(i);
        self.revalidate();
        true
    }

    /// 清空当前字段（`Ctrl+Backspace` 之类，暂未接线；测试与将来用）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn clear_field(&mut self) -> bool {
        let empty = self.target_mut().is_empty();
        if empty {
            return false;
        }
        self.target_mut().clear();
        self.revalidate();
        true
    }

    /// **切片 A4**：把当前字段整体替换成 `text`（历史下拉采纳一条）。
    ///
    /// 与 `push` 同一条上界（[`MAX_PATTERN_BYTES`]）与同一次 `revalidate`；空的
    /// `text` 表示「清空这个字段」。返回 `true` 表示内容变了。
    pub fn set_text(&mut self, text: &str) -> bool {
        if text.len() > MAX_PATTERN_BYTES {
            return false;
        }
        let changed = {
            let target = self.target_mut();
            let before = target.clone();
            target.clear();
            target.extend_from_slice(text.as_bytes());
            *target != before
        };
        self.revalidate();
        changed
    }

    /// 在「查找」/「替换为」之间切换（`Tab`）。返回 `true` 表示焦点变了。
    ///
    /// 替换条里 `Tab` 循环 `Find → Replace → Find`；`Ctrl+F` 打开时只有一个字段，
    /// 于是 `Tab` 什么都不做（返回 `false`）。
    pub fn tab(&mut self) -> bool {
        if !self.replace_mode {
            return false;
        }
        self.field = match self.field {
            Field::Find => Field::Replace,
            Field::Replace => Field::Find,
        };
        true
    }

    /// 切换大小写敏感。返回新值。
    pub fn toggle_case(&mut self) -> bool {
        self.options.case_sensitive = !self.options.case_sensitive;
        self.revalidate();
        self.options.case_sensitive
    }

    /// 切换全词。返回新值。
    pub fn toggle_word(&mut self) -> bool {
        self.options.whole_word = !self.options.whole_word;
        self.revalidate();
        self.options.whole_word
    }

    /// 切换正则（FR-3.3）。返回新值。
    ///
    /// 与另外两个选项一样要 `revalidate`：正则模式下同一个字符串的合法性判据
    /// 完全不同（`a(b` 在文本模式合法、在正则模式是未闭合分组）。
    pub fn toggle_regex(&mut self) -> bool {
        self.options.regex = !self.options.regex;
        self.revalidate();
        self.options.regex
    }

    /// 切换「仅在选区」（`Alt+R`）。返回新值。
    ///
    /// # 为什么它不 `revalidate`
    ///
    /// 范围不是模式的一部分：开这个开关**不改变**「什么算一处命中」，只改变扫哪一段。
    /// 所以速查那句话（`error`）不用重算 —— 而重算会让「空模式 + 开开关」在
    /// 状态栏上闪一下。范围什么时候重解析，那是 `app.rs` 在重起搜索时的事。
    pub fn toggle_only_selection(&mut self) -> bool {
        self.only_selection = !self.only_selection;
        // 两个方向都清：`degrade` 是**上一次**解析的结果，而这次的范围要等 `app.rs`
        // 重起搜索时才解析（那时它会重新调用 `set_degrade`）。不清掉的话，
        // 「开着 → 降级 → 关 → 开」会让状态栏挂着一句过期的话 —— 关着时是「还只在
        // 选区里搜」的错觉，重开时是「已搜全文」的反向谎话（其实又只在选区里了）。
        // `status` 里还有第二道守卫（`effective_degrade` 以模式为证）：这一道保证
        // **状态**不脏，那一道保证**显示**不说谎。
        self.degrade = None;
        self.only_selection
    }

    /// 「仅在选区」开着吗。
    ///
    /// 生产路径目前只用 [`Panel::toggle_only_selection`]（要的是「按一下并拿到新值」），
    /// 读开关的地方还没接线到 `view.rs`；单测用它钉「按下去真的翻了」。与
    /// [`Panel::field`] 同一纪律：`cfg_attr` 而不是删。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn only_selection(&self) -> bool {
        self.only_selection
    }

    /// 记着但**未经模式核实**的降级原因（单测用：`effective_degrade` 是私有且需要
    /// 一个真实模式才说话，而这两个状态的组合本身要被钉住）。
    #[cfg(test)]
    fn raw_degrade(&self) -> Option<range::Degraded> {
        self.degrade
    }
    /// 记录「开着但选区失效」的原因（`None` = 这次范围有效 / 开关关着）。
    ///
    /// `app.rs` 每次重起搜索时按 `range::resolve` 的结果调它。**只在开关开着时**
    /// 才保留：否则关掉开关之后状态栏会一直挂着一句过时的「没有选区」。
    pub fn set_degrade(&mut self, reason: Option<range::Degraded>) {
        self.degrade = if self.only_selection { reason } else { None };
    }

    /// 当前生效的范围选择（供 `app.rs` 与单测读）。
    pub fn choice(&self, snapshot: &range::Snapshot, doc_len: ByteOffset) -> range::Choice {
        range::resolve(self.only_selection, snapshot, doc_len)
    }

    /// 把这次搜索钉在实际要扫的那一段上（**开关关着时原样返回**）。
    ///
    /// # 为什么在 `Panel` 里而不是 `app.rs` 里拼
    ///
    /// 「开关 + 快照 + 当前文档长度 → 一个 `Pattern`」是三条规则（`range::resolve`）
    /// 加一条构造（`Pattern::clamped`）的组合，而它是**可单测**的 —— 放进 `app.rs`
    /// 就只能开窗口手工试。`app.rs` 那一侧只剩下「拿到 `Pattern`，交给 `SearchJob`」。
    ///
    /// 范围是全文档时**逐字节等价于没开这个功能**：返回的模式与 `pattern()` 相同
    /// （单测 `a_disabled_switch_is_byte_identical_to_no_switch` 钉住）。
    pub fn ranged_pattern(&self, snapshot: &range::Snapshot, doc_len: ByteOffset) -> Pattern {
        match self.choice(snapshot, doc_len) {
            range::Choice::Selection(start, end) => self.pattern().unwrap().clamped(start, end),
            // 降级与关着是同一条路：扫全文，只是状态栏多一句话。
            range::Choice::WholeDocument | range::Choice::Degraded(_) => self.pattern().unwrap(),
        }
    }

    /// 当前字段的可变引用。
    fn target_mut(&mut self) -> &mut Vec<u8> {
        match self.field {
            Field::Find => &mut self.find,
            Field::Replace => &mut self.replace,
        }
    }

    /// 搜索条上那一行字（`查找：abc▏  [Aa][全词][全文]`）。
    ///
    /// # 为什么字段名用「查找」而不是「搜索」
    ///
    /// `Ctrl+G` 的输入条写的是「跳转到行：」，替换条写「替换为：」——
    /// 三处都用一个**动词 + 冒号**的形状，用户不必重新学。而「搜索」在中文里
    /// 更常指「打开一个搜索框」这个动作，「查找」指此刻在找什么。
    pub fn title(&self) -> String {
        let mut s = String::with_capacity(64);
        if self.replace_mode {
            // 两个字段都显示，但只有当前那个带光标符。
            s.push_str("查找：");
            s.push_str(&display(self.find.as_slice(), self.field == Field::Find));
            s.push_str("   替换为：");
            s.push_str(&display(self.replace.as_slice(), self.field == Field::Replace));
        } else {
            s.push_str("查找：");
            s.push_str(&display(self.find.as_slice(), true));
        }
        // 选项标记：选中写大写的 `[Aa]`、未选写 `[aa]`（一个字符的差别就够，
        // 而状态栏/输入条都只有一行）。
        s.push_str(if self.options.case_sensitive {
            "  [Aa]"
        } else {
            "  [aa]"
        });
        s.push_str(if self.options.whole_word {
            "  [全词]"
        } else {
            "  [任意]"
        });
        // **FR-3.3**：正则开关。两种状态都写出来：只写「[正则]」在关掉时会让人
        // 以为「没有这个功能」，而只写「[文本]」在打开时又看不出它已经生效。
        s.push_str(if self.options.regex {
            "  [正则]"
        } else {
            "  [文本]"
        });
        // **FR-3.5**：范围标记。三种状态各给一个**不同**的形状，因为用户要能一眼看出
        // 「我现在搜的是不是只有那一段」：
        //   关着 → `[全文]`（默认态，用中性词而不是留空：留空看不出「还能开」）
        //   开着且有效 → `[仅选区]`
        //   开着但失效 → `[仅选区→全文]`（**不静默**：范围已经不是选区的，必须写出来）
        s.push_str(self.selection_flag());
        if self.replace_mode {
            s.push_str("   Alt+Enter 全部替换 · Ctrl+Enter 替换这处 · Alt+P 预览");
        } else {
            s.push_str("   Enter 下一处 · Esc 关闭");
        }
        s
    }

    /// 范围那一段标记（`[全文]` / `[仅选区]` / `[仅选区→全文]`）。
    ///
    /// # 标题与状态栏的职责划分（降级时为什么写「→全文」）
    ///
    /// | 那一格 | 回答的问题 | 降级时写什么 |
    /// |---|---|---|
    /// | 搜索条标题（本函数） | **范围是什么状态** | `[仅选区→全文]`（只有结论） |
    /// | 状态栏（[`Panel::status`]） | 为什么、找到几处 | `共 3 处（没有选区，已搜全文）` |
    ///
    /// 划分的依据是**容量与读者**：标题那一行还要放 `Enter 下一处 · Esc 关闭`
    /// （R7 对状态栏的容量纪律在输入条上同样适用），而用户扫标题时只想要一个
    /// 结论 ——「这次搜的是不是只有那一段」。原因（没有选区 / 选区已越界）对
    /// 用户有区别，但它属于「为什么」，那一句在状态栏，且两种原因共用标题这一个形状。
    ///
    /// 三种状态必须**互不重叠**，这是「不撒谎」的可执行定义：
    ///
    /// | 开关 | 降级 | 标题 | 读作 |
    /// |---|---|---|---|
    /// | 关 | — | `[全文]` | 搜全文 |
    /// | 开 | 无 | `[仅选区]` | 只在选区里搜 |
    /// | 开 | 有 | `[仅选区→全文]` | 开关还开着，但**这次退回全文**了 |
    ///
    /// 所以判据不能用「标题含不含 `[仅选区]`」：第三行**包含**它。正确的判据是
    /// 「范围标记整段等于什么」（`title_and_status_show_the_switch_and_its_degrades`
    /// 用 `split("  ")` 取出那一段逐字比较）。这条判据之所以比旧断言更严：旧断言
    /// 只看「含不含那五个字」，新判据还要求标题**说出退回哪儿**。
    fn selection_flag(&self) -> &'static str {
        match (self.only_selection, self.degrade) {
            (false, _) => "  [全文]",
            (true, None) => "  [仅选区]",
            // 降级：结论是「已退回全文」，两个原因共用同一个形状
            // （原因在状态栏；用户扫一眼标题只需要知道「不是只在选区里搜了」）。
            (true, Some(_)) => "  [仅选区→全文]",
        }
    }

    /// 状态栏上关于搜索的那一句（进度 / 命中数 / 错误）。
    ///
    /// `progress` 是后台任务的 `(命中数, 百分比, 完整)` 或 `None`（没有全文件结果）。
    /// 三种「没有结果」的原因**分别**有文案（需求：空文档 / 无结果 / 模式非法
    /// 都要有明确文案）。
    ///
    /// # 错误态与范围注记**不互吞**（`error` 短路曾经吞掉范围）
    ///
    /// 这里原本在 `error` 处直接 `return e.message()`，于是「模式非法 + 仅在选区
    /// 且降级」只剩错误那一句，「没有选区，已搜全文」整个消失。那不是我想要的
    /// 「优先级」 —— 两条说的是**不同的事**：
    ///
    /// | 那条 | 回答的问题 | 谁能回答 |
    /// |---|---|---|
    /// | 错误/进度/命中数 | 找到几处？为什么没找到？ | 核心层（要能编译出 `Pattern`） |
    /// | 范围注记 | **在哪儿找的？** | `Panel`（开关 + 降级原因，不依赖模式合法） |
    ///
    /// 「模式非法」说的是**没法搜**，而不是「范围失效了」：用户改一个字符就能搜，
    /// 而那时他仍然在「仅在选区」里搜 —— 所以范围这一句必须**现在**就说出来，
    /// 否则修好模式的瞬间，用户才知道自己搜的只是一段（那时结果已经出来了）。
    /// 单测 `toggling_the_switch_flips_it_and_clears_a_stale_note` 的第 ② 段钉住它。
    pub fn status(&self, progress: Option<(u64, u32, bool)>) -> String {
        let base = match &self.error {
            // 错误态：只说「为什么没法搜」，不再假装有命中数。
            Some(e) => e.message(),
            None => match progress {
                // 扫描还在跑：`搜索中 42% (1,234 处)`。
                Some((hits, percent, false)) => {
                    format!("搜索中 {percent}% ({} 处)", group(hits))
                }
                // 扫描完成：命中数（0 时是「无结果」而不是空白）。
                Some((hits, _, true)) => {
                    if hits == 0 {
                        "无结果".to_string()
                    } else {
                        format!("共 {} 处", group(hits))
                    }
                }
                // 还没有全文件结果：只剩「这一屏 / 附近」的来源。
                None => "Enter 查找（全文搜索在后台进行）".to_string(),
            },
        };
        // **FR-3.5**：范围与它的降级**必须在这一句里说出来**。
        //
        // 两句都挂在末尾而不是替换掉命中数：命中数回答「找到几处」，范围回答
        // 「在哪儿找的」，用户两个都要知道 —— 而「只在选区里搜」时「共 3 处」
        // 说的不是全文的 3 处，看不见范围就必然误读。
        match (self.only_selection, self.effective_degrade()) {
            (true, None) => format!("{base}（仅在选区内）"),
            // 降级：说清「为什么」。只说「仅选区」会让用户以为结果只来自选区。
            (true, Some(reason)) => format!("{base}（{}）", reason.note()),
            (false, _) => base,
        }
    }

    /// 本次搜索**实际**钉住的字节范围（`None` = 扫全文）。
    ///
    /// # 为什么读模式而不是存一份
    ///
    /// 范围已经被编码进 `Pattern` 的原始字节（`<起><止>原文`，见 `clamped`），
    /// 而 [`range`] 那一层的论证是「前缀形状唯一、`clamps()` 是唯一判据」。所以在
    /// 面板里再存一份 `(start, end)` 就会产生两份真值 —— 一份是「用户按开关时算的」、
    /// 一份是「实际交给后台任务的」，两者错开的时刻状态栏会**替另一个范围**说话。
    /// 直接用 `clamps()` 就只有一份。
    ///
    /// 模式非法时返回 `None`（＝全文）：那时**没有**任何范围被钉住 —— 连可搜的模式
    /// 都没有，`ranged_pattern` 也无从钉。这不是把错误吞掉：状态栏那一格由错误文案
    /// 占着（见 [`Panel::status`]），而这个 `None` 只参与「降级原因要不要显示」。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn clamps(&self) -> Option<(ByteOffset, ByteOffset)> {
        self.pattern().ok().and_then(|p| p.clamps())
    }

    /// 降级原因，但**以模式为证**：模式里没有钉范围时，记着的降级原因不显示。
    ///
    /// # 这道守卫与 `set_degrade` / `toggle_only_selection` 的分工
    ///
    /// 三层，各管一件事：
    ///
    /// | 在哪 | 管什么 |
    /// |---|---|
    /// | `set_degrade` | 开关关着时**不记**原因（不往状态里塞脏值） |
    /// | `toggle_only_selection` | 关 / 开都**清**原因（旧解析结果不再代表这次搜索） |
    /// | 本函数 | 显示前**以模式为证**（万一前两层漏了，也不让状态栏说反话） |
    ///
    /// 前两层修的是数据流：`app.rs` 的次序是「`set_degrade(resolve(..))` →
    /// `ranged_pattern(..)`」，而 `toggle_only_selection` 不重算范围（见它的文档），
    /// 于是「开着 + 已降级 → 关 → 开」本来会让状态栏挂着一句「没有选区，已搜全文」
    /// —— 而下一轮范围可能真的有效（只在选区里搜）。那是**相反**的谎话。
    ///
    /// 这一层不假装能替换前两层：它只说「显示层不要替另一份模式说话」。判据是
    /// 「模式里有没有 `<起><止>` 前缀」，与 `range::Choice` 的定义逐字对应：
    /// 降级 ≡ 解析结果就是全文 ≡ 模式里没有范围。所以两个方向由同一个事实回答 ——
    /// 有范围就报「仅在选区内」，没范围才报原因。
    ///
    /// # 为什么是查模式，而不是再存一个布尔
    ///
    /// 范围已经编码进 `Pattern` 的原始字节（`<起><止>原文`，见 `clamped`），而
    /// [`range`] 那一层的论证是「前缀形状唯一、`clamps()` 是唯一判据」。面板里再存
    /// 一份 `(start, end)` 就有两份真值，错开的时刻状态栏会替另一个范围说话。
    ///
    /// 注意 `status()` 读的是 `self.pattern()`（查找框原文），**不是**
    /// `ranged_pattern(..)` 的产物：后者是 `app.rs` 当场拿去起任务的临时值，不会
    /// 回到面板里。所以这条守卫的判据是「面板自己能看见的那份模式」——
    /// 而面板看见它没有范围时，误差方向是「少说一句原因」，不会「说一句反话」。
    fn effective_degrade(&self) -> Option<range::Degraded> {
        let degrade = self.degrade?;
        match self.clamps() {
            Some(_) => None,
            None => Some(degrade),
        }
    }
}

/// 模式的最大字节数（面板一行放得下一千多个字符，再多就是误操作）。
pub const MAX_PATTERN_BYTES: usize = 1024;

/// **第三级模式拦截**：搜索条开着时，虚拟键 → [`Action`]。
///
/// # 为什么这个函数在 `search_panel` 而不是 `app::key_ops`
///
/// `key_ops` 里已经有「输入条 / 关窗对话框」两级 `if`，每一级都是一组 `match vk`。
/// 把第三级也写进去，那一个函数会变成 120 行的三层嵌套，而**它一条都测不了**
/// （`key_ops` 里调 `close_prompt_open()`，那要窗口的全局状态）。
///
/// 抽到这里之后：本函数是**纯函数**（`(vk, ctrl, shift, alt, replace_mode) → Action`），
/// 单测覆盖每一个键，而 `app::key_ops` 只多三行：
///
/// ```text
/// if search_open() {
///     return key_action(vk, ctrl, shift, alt, replace_mode)
///         .map(ScrollOp::Search).into_iter().collect();
/// }
/// ```
///
/// # 键位（与所有编辑器一致的那一套）
///
/// | 键 | 动作 | 备注 |
/// |---|---|---|
/// | `Enter` | 下一处 | |
/// | `Shift+Enter` | 上一处 | |
/// | `F3` / `Shift+F3` | 下一处 / 上一处 | 不依赖 Enter 的经典键 |
/// | `Esc` | [`Action::Escape`] | 关闭（搜索在跑时 `app.rs` 先取消） |
/// | `Tab` | 切换字段 | 只在替换条里有意义 |
/// | `Alt+C` / `Alt+W` | 大小写 / 全词 | `Alt` 而不是 `Ctrl`：`Ctrl+C` 必须是复制 |
/// | `Alt+E` | 正则（FR-3.3） | `E` = *expression*；`Alt+R` 已被「仅在选区」占用 |
/// | `Alt+R` | 仅在选区（FR-3.5） | `R` = *range*；理由见 [`key_action`] 里 `Alt` 那一段 |
/// | `Ctrl+Enter` | 替换这处 | 只在替换条 |
/// | `Alt+Enter` | 全部替换 | 只在替换条；`Ctrl+Enter` 是「一处」，两者不能混 |
/// | `Alt+P` | 全量替换预览（2.2） | 只在替换条；打开只读的 `*.diff` 标签页 |
/// | 其余 | [`Action::Swallow`] | 搜索条开着时按键**绝不**落到正文 |
///
/// # 为什么「其余一律 `Swallow`」而不是返回 `None`
///
/// `None` 会让调用方**继续往下判断**，于是搜索条开着时敲 `j` 会插进文档
/// （P6 §9.8 第 6 条是同一个坑的预览：面板上打 `s` 同时输入了字符）。
/// 用一个显式动作把「吞掉」这件事变成**返回值**，调用方就没有第二条路可走。
pub fn key_action(vk: u16, ctrl: bool, shift: bool, alt: bool, replace_mode: bool) -> Action {
    use windows::Win32::UI::Input::KeyboardAndMouse as K;
    // 函数键优先：它们不带修饰键语义，且 `F3` 必须**总是**下一处（哪怕同时按了
    // `Ctrl` —— 用户按 `Ctrl+F3` 的意图不会是别的）。
    if vk == K::VK_F3.0 {
        return if shift { Action::Previous } else { Action::Next };
    }
    if vk == K::VK_ESCAPE.0 {
        return Action::Escape;
    }
    if vk == K::VK_RETURN.0 {
        // 替换条的三个回车各有各的活；查找条只认「下一处」。
        if replace_mode && alt {
            return Action::ReplaceAll;
        }
        if replace_mode && ctrl {
            return Action::ReplaceOne;
        }
        return if shift { Action::Previous } else { Action::Next };
    }
    if vk == K::VK_TAB.0 {
        return Action::Swallow;
    }
    if alt {
        // `Alt` 组：三个选项开关 + 全部替换预览。`Alt+Enter` 已在上面处理。
        //
        // **阶段四 2.2**：`Alt+P` = *preview*。只在替换条里给 —— 查找条没有「替换
        // 之后」可预览，给了也只会得到一个空 diff。
        if replace_mode && vk == K::VK_P.0 {
            return Action::PreviewDiff;
        }
        //
        // # 为什么「仅在选区」是 `Alt+R`
        //
        // 沿着前两个开关的同一套判据选键：**`Alt` + 一个在英文界面里对得上含义的
        // 字母**，并且**不能**是 `Ctrl` 组合（`Ctrl+C/X` 必须是复制/剪切，
        // `Ctrl+A` 是全选，`Ctrl+F` 已经是「打开搜索条」）。
        //
        // `R` 取的是 *range*（范围）的首字母 —— 与 `C`=*case*、`W`=*whole word*
        // 同一套构词：三个开关都是「这个字母在英文里就是那个选项」，
        // 用户不必记一张表。候选里被排掉的：
        // - `Alt+S`：*selection* 更贴切，但 `Alt+S` 在中文输入法下常被占用，且
        //   「S」在本项目里已经是 Save（`Ctrl+S` / 关窗对话框的 `S`），同字母两义；
        // - `Alt+I`：*in selection* 也说得通，但 `I` 与 `L` 在不少字体里难分辨，
        //   而搜索条这一行字已经很长了，用户是**按**出来的、不是读出来的 —— 所以
        //   选一个形状明确的字母；
        // - `Alt+L`：*limit* —— 含义比 `R` 远，且 `L` 与 `1`/`I` 易混。
        return match vk {
            v if v == K::VK_C.0 => Action::ToggleCase,
            v if v == K::VK_W.0 => Action::ToggleWord,
            v if v == K::VK_E.0 => Action::ToggleRegex,
            v if v == K::VK_R.0 => Action::ToggleSelection,
            _ => Action::Swallow,
        };
    }
    if vk == K::VK_BACK.0 {
        // 退格由 `app.rs` 直接调 `Panel::backspace`（它不需要翻译成 `Action` ——
        // 与 `Ctrl+G` 输入条同一条通道）。这里报 `Swallow` 表示「这个键属于面板」。
        return Action::Swallow;
    }
    Action::Swallow
}

/// `Tab` 是否应当切换字段（`key_action` 对 `Tab` 报 `Swallow`，实际切换在这里判）。
///
/// 单独一个函数而不是在 `key_action` 里返回 `SwitchField`：`Tab` 在**查找条**里
/// 什么都不该做，而 `key_action` 不知道当前是哪种面板（它只知道 `replace_mode`，
/// 那本来是够的）—— 但把「`Tab` 有没有用」与「`Tab` 被吞掉」分开写，让
/// `app.rs` 的分支读起来是「吞掉了，顺手切个字段」而不是「切字段，或者吞掉」。
pub fn tab_switches_field(replace_mode: bool) -> bool {
    replace_mode
}


/// 字段的显示形态：末尾带光标符 `▏`。
fn display(bytes: &[u8], focused: bool) -> String {
    // 非法 UTF-8 用 U+FFFD 顶替 —— 与 `text::width::next_char` 的「内容非法只吃
    // 1 字节」同一口径，于是「显示」不会 panic。
    let mut s = String::from_utf8_lossy(bytes).into_owned();
    if s.is_empty() && focused {
        s.push_str("（输入要查找的内容）");
    }
    if focused {
        s.push('▏');
    }
    s
}

/// 千分位分组（`1234` → `1,234`）。状态栏的「共 N 处」用它。
fn group(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

// ── P4：新搜索默认值（`search.default_case_sensitive` / `_whole_word` / `_regex`）──
//
// 三项只在**新开搜索条**那一刻生效；搜索条里的 `Alt+C` / `Alt+W` / `Alt+E` 仍然
// 逐次覆盖它 —— 与「新缓冲默认保存格式」同一条纪律：全局默认不改写用户刚做过的选择。

static DEFAULTS: std::sync::Mutex<SearchOptions> = std::sync::Mutex::new(SearchOptions {
    case_sensitive: false,
    whole_word: false,
    regex: false,
});

/// 装当前的新搜索默认值。
pub fn set_defaults(defaults: SearchOptions) {
    *DEFAULTS.lock().unwrap_or_else(|e| e.into_inner()) = defaults;
}

/// 当前的新搜索默认值。
pub fn defaults() -> SearchOptions {
    *DEFAULTS.lock().unwrap_or_else(|e| e.into_inner())
}

/// 命中保留上限（设置项 `search.max_hits`；缺省 1,000,000，与
/// `SearchJob::MAX_HITS` 同一口径）。
///
/// 只影响**保留**多少处命中：计数仍然准确，撞上限时 `truncated = true`。
static MAX_HITS_SETTING: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(1_000_000);

/// 当前命中保留上限（夹在 100–1,000,000）。
pub fn max_hits() -> usize {
    MAX_HITS_SETTING
        .load(std::sync::atomic::Ordering::Relaxed)
        .clamp(100, 1_000_000)
}

/// 装当前命中保留上限。
pub fn set_max_hits(n: usize) {
    MAX_HITS_SETTING.store(n.clamp(100, 1_000_000), std::sync::atomic::Ordering::Relaxed);
}

/// 从设置底稿算出新搜索默认值（纯函数）。
pub fn defaults_from_settings(settings: &crate::settings::Settings) -> SearchOptions {    SearchOptions {
        case_sensitive: crate::settings_schema::bool_or(
            settings,
            "search.default_case_sensitive",
            false,
        ),
        whole_word: crate::settings_schema::bool_or(settings, "search.default_whole_word", false),
        regex: crate::settings_schema::bool_or(settings, "search.default_regex", false),
    }
}

#[cfg(test)]
mod tests;


