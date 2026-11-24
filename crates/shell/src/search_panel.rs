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
//! `app::key_ops` 原本是「输入条 / 关窗面板」两级。搜索条是**第三级**，
//! 优先级排在最后（关窗面板 > 输入条 > 搜索条）：
//!
//! ```text
//! if close_prompt_open() { … 只认 S / N / Esc }
//! else if prompt_open     { … 只认 Enter / Esc / Backspace }
//! else if search_open     { … 见 key_action：只认本模块定义的那些键 }
//! else                    { … 正文的编辑与导航 }
//! ```
//!
//! 为什么搜索条排在关窗面板之后：关窗面板要求用户**现在**做一个决定，它必须独占
//! 键盘（否则用户在面板上打 `s` 会同时往搜索框里输入一个 `s`）。
//!
//! # 为什么 `Esc` 的语义分两级
//!
//! `Esc` 第一次关掉搜索条并回正文（需求原文：「`Esc` 关闭并回到正文」）。但用户
//! 常常先要「取消正在跑的全文件搜索」而不想丢掉自己敲的模式 —— 所以**取消标志
//! 由 `app.rs` 在搜索还在跑时单独先处理**（`Esc` → 取消 → 再按一次才关闭）。
//! 本模块只声明这件事的**次序**（[`Action::Escape`] 的文档），实现交给 `app.rs`
//! 里那一处 `run_op`（那里才知道有没有搜索在跑）。

use projectdocs_core::search::{Pattern, PatternError, SearchOptions};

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
    /// 切换「大小写敏感」（`Alt+C`）。
    ToggleCase,
    /// 切换「全词」（`Alt+W`）。
    ToggleWord,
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
    /// 上一次编译的结果（`None` = 模式合法且非空）。
    ///
    /// 缓存它而不是每次按键重新编译：编译要扫一遍模式（查正则元字符），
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
            error: Some(PatternError::Empty),
        }
    }

    /// 是不是替换模式（`Ctrl+H`）。
    pub fn is_replace_mode(&self) -> bool {
        self.replace_mode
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

    /// 当前字段的可变引用。
    fn target_mut(&mut self) -> &mut Vec<u8> {
        match self.field {
            Field::Find => &mut self.find,
            Field::Replace => &mut self.replace,
        }
    }

    /// 搜索条上那一行字（`查找：abc▏  [Aa][全词]`）。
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
        // 正则：本阶段明确不支持（FR-3.3 是 P1）—— 提示语常驻，不只在出错时。
        if self.replace_mode {
            s.push_str("   Alt+Enter 全部替换 · Ctrl+Enter 替换这处");
        } else {
            s.push_str("   Enter 下一处 · Esc 关闭");
        }
        s
    }

    /// 状态栏上关于搜索的那一句（进度 / 命中数 / 错误）。
    ///
    /// `progress` 是后台任务的 `(命中数, 百分比, 完整)` 或 `None`（没有全文件结果）。
    /// 三种「没有结果」的原因**分别**有文案（需求：空文档 / 无结果 / 模式非法
    /// 都要有明确文案）。
    pub fn status(&self, progress: Option<(u64, u32, bool)>) -> String {
        if let Some(e) = &self.error {
            return e.message();
        }
        match progress {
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
        }
    }
}

/// 模式的最大字节数（面板一行放得下一千多个字符，再多就是误操作）。
pub const MAX_PATTERN_BYTES: usize = 1024;

/// **第三级模式拦截**：搜索条开着时，虚拟键 → [`Action`]。
///
/// # 为什么这个函数在 `search_panel` 而不是 `app::key_ops`
///
/// `key_ops` 里已经有「输入条 / 关窗面板」两级 `if`，每一级都是一组 `match vk`。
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
/// | `Ctrl+Enter` | 替换这处 | 只在替换条 |
/// | `Alt+Enter` | 全部替换 | 只在替换条；`Ctrl+Enter` 是「一处」，两者不能混 |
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
        // `Alt` 组：两个选项开关。`Alt+Enter` 已在上面处理。
        return match vk {
            v if v == K::VK_C.0 => Action::ToggleCase,
            v if v == K::VK_W.0 => Action::ToggleWord,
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

#[cfg(test)]
mod tests;


