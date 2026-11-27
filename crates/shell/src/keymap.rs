//! **P5 第一步**：键位表的**纯逻辑** —— 组合键的解析 / 显示、命令清单、
//! 自定义键位的冲突检测。
//!
//! # 这一层不干什么
//!
//! 它不读设置、不碰窗口、不改按键分派：`app::key_ops` 仍然是键最终怎么走的唯一
//! 权威。本模块只回答两个可测的问题 ——「这一行自定义写得对不对」与「两个命令是不是
//! 抢同一个组合键」。
//!
//! # 为什么命令清单是**手写**的
//!
//! `commands::Command` 有几十个变体，其中大多数没有（也不该有）默认组合键。
//! 这里列出的是**有意暴露给用户重绑**的一小组：文件、标签、编辑、查找、视图。
//! 清单与 `Action::command()` 一一对应，测试钉住「每个 Action 都能变成 Command」。
//!
//! # 自定义写法
//!
//! `settings.txt` 里一行一条（值用 `;` 分隔，因为设置文件是「键=值」的平铺格式）：
//!
//! ```text
//! keymap.custom=ctrl+shift+p=quick_open;alt+s=save
//! ```
//!
//! 组合键的写法：`ctrl` / `shift` / `alt` 任意顺序、可省；键名是 `a`–`z`、`0`–`9`、
//! `f1`–`f12`、`comma`、`tab`。写错的行**不会被静默丢掉**：它在 [`Report::issues`]
//! 里带着原因出现，设置页照实显示。

use crate::commands::Command;

/// 允许用户重绑的命令。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    New,
    Open,
    Save,
    SaveAs,
    CloseTab,
    Quit,
    Undo,
    Redo,
    Find,
    Replace,
    ProjectSearch,
    ToggleSidebar,
    GotoLine,
    QuickOpen,
    NextTab,
    PrevTab,
}

/// 全部可重绑命令（设置页按这个顺序列出）。
pub const ACTIONS: &[Action] = &[
    Action::New,
    Action::Open,
    Action::Save,
    Action::SaveAs,
    Action::CloseTab,
    Action::Quit,
    Action::Undo,
    Action::Redo,
    Action::Find,
    Action::Replace,
    Action::ProjectSearch,
    Action::ToggleSidebar,
    Action::GotoLine,
    Action::QuickOpen,
    Action::NextTab,
    Action::PrevTab,
];

impl Action {
    /// 设置文件里写的名字（`keymap.custom` 的右边）。
    pub fn key(self) -> &'static str {
        match self {
            Action::New => "new",
            Action::Open => "open",
            Action::Save => "save",
            Action::SaveAs => "save_as",
            Action::CloseTab => "close_tab",
            Action::Quit => "quit",
            Action::Undo => "undo",
            Action::Redo => "redo",
            Action::Find => "find",
            Action::Replace => "replace",
            Action::ProjectSearch => "project_search",
            Action::ToggleSidebar => "toggle_sidebar",
            Action::GotoLine => "goto_line",
            Action::QuickOpen => "quick_open",
            Action::NextTab => "next_tab",
            Action::PrevTab => "prev_tab",
        }
    }

    /// 给人看的中文名（设置页 / 冲突报告）。
    pub fn label(self) -> &'static str {
        match self {
            Action::New => "新建",
            Action::Open => "打开",
            Action::Save => "保存",
            Action::SaveAs => "另存为",
            Action::CloseTab => "关闭标签",
            Action::Quit => "退出",
            Action::Undo => "撤销",
            Action::Redo => "重做",
            Action::Find => "查找",
            Action::Replace => "替换",
            Action::ProjectSearch => "项目搜索",
            Action::ToggleSidebar => "文件树侧栏",
            Action::GotoLine => "转到行",
            Action::QuickOpen => "快速打开",
            Action::NextTab => "下一个标签",
            Action::PrevTab => "上一个标签",
        }
    }

    /// 缺省组合键（与 `app::key_ops` 的硬编码保持一致；测试钉住这一点）。
    pub fn default_chord(self) -> Chord {
        match self {
            Action::New => Chord::ctrl(0x4E),        // N
            Action::Open => Chord::ctrl(0x4F),       // O
            Action::Save => Chord::ctrl(0x53),       // S
            Action::SaveAs => Chord::ctrl_shift(0x53), // S
            Action::CloseTab => Chord::ctrl(0x57),   // W
            Action::Quit => Chord::ctrl(0x51),       // Q
            Action::Undo => Chord::ctrl(0x5A),       // Z
            Action::Redo => Chord::ctrl_shift(0x5A), // Z
            Action::Find => Chord::ctrl(0x46),       // F
            Action::Replace => Chord::ctrl(0x48),    // H
            Action::ProjectSearch => Chord::ctrl_shift(0x46), // F
            Action::ToggleSidebar => Chord::ctrl(0x42), // B
            Action::GotoLine => Chord::ctrl(0x47),   // G
            Action::QuickOpen => Chord::ctrl(0x50),  // P
            Action::NextTab => Chord::ctrl(0x09),    // Tab
            Action::PrevTab => Chord::ctrl_shift(0x09), // Tab
        }
    }

    /// 这个动作对应的命令（`commands::Command` 是唯一动作清单）。
    pub fn command(self) -> Command {
        match self {
            Action::New => Command::New,
            Action::Open => Command::Open,
            Action::Save => Command::Save,
            Action::SaveAs => Command::SaveAs,
            Action::CloseTab => Command::CloseTab,
            Action::Quit => Command::Quit,
            Action::Undo => Command::Undo,
            Action::Redo => Command::Redo,
            Action::Find => Command::Find,
            Action::Replace => Command::Replace,
            Action::ProjectSearch => Command::ProjectSearch,
            Action::ToggleSidebar => Command::ToggleSidebar,
            Action::GotoLine => Command::GotoLine,
            Action::QuickOpen => Command::QuickOpen,
            Action::NextTab => Command::NextTab,
            Action::PrevTab => Command::PrevTab,
        }
    }

    /// 设置文件里的名字 → 动作。
    pub fn from_key(key: &str) -> Option<Action> {
        ACTIONS.iter().copied().find(|a| a.key() == key)
    }
}

/// **P5**：键位预设。当前只影响**标签切换**（这是两套键位真的不同的一条）：
/// 缺省组是 `Ctrl+Tab` / `Ctrl+Shift+Tab`；VS Code 组是 `Ctrl+PageDown` /
/// `Ctrl+PageUp`，并且**取消** `Ctrl+Tab`（在 VS Code 里它是「最近标签」面板，
/// 不是单纯的下一个）。其余键位两套一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Preset {
    /// 缺省（Sublime 风格）。
    #[default]
    Default,
    /// VS Code 风格。
    Vscode,
}

/// 预设的名字（设置文件里写的值）。
pub const PRESETS: &[&str] = &["default", "vscode"];

impl Preset {
    /// 设置文件里的名字 → 预设；未知名字回落缺省。
    pub fn from_key(key: &str) -> Preset {
        match key {
            "vscode" => Preset::Vscode,
            _ => Preset::Default,
        }
    }

    /// 预设的名字。
    pub fn key(self) -> &'static str {
        match self {
            Preset::Default => "default",
            Preset::Vscode => "vscode",
        }
    }

    /// 给人看的中文名。
    pub fn label(self) -> &'static str {
        match self {
            Preset::Default => "缺省（Sublime 风格）",
            Preset::Vscode => "VS Code 风格",
        }
    }
}

/// 预设对某个组合键的处置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Override {
    /// 预设不管这个组合键（落回硬编码分派）。
    NotHandled,
    /// 预设**取消**这个组合键。
    Suppress,
    /// 预设把它绑到某个动作。
    Run(Action),
}

/// 预设对 `(vk, 修饰键)` 的处置。
pub fn preset_override(
    preset: Preset,
    vk: u16,
    ctrl: bool,
    _shift: bool,
    alt: bool,
) -> Override {
    if preset == Preset::Vscode && ctrl && !alt {
        // VK_TAB / VK_NEXT（PageDown）/ VK_PRIOR（PageUp）。
        return match vk {
            0x09 => Override::Suppress,
            0x22 => Override::Run(Action::NextTab),
            0x21 => Override::Run(Action::PrevTab),
            _ => Override::NotHandled,
        };
    }
    Override::NotHandled
}

/// 一个组合键：虚拟键码 + 三个修饰键。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Chord {
    pub vk: u16,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

impl Chord {
    pub const fn ctrl(vk: u16) -> Self {
        Self {
            vk,
            ctrl: true,
            shift: false,
            alt: false,
        }
    }

    pub const fn ctrl_shift(vk: u16) -> Self {
        Self {
            vk,
            ctrl: true,
            shift: true,
            alt: false,
        }
    }

    /// 解析 `ctrl+shift+f` 这种写法。**修饰键顺序任意**；键名不区分大小写。
    pub fn parse(text: &str) -> Option<Chord> {
        let mut ctrl = false;
        let mut shift = false;
        let mut alt = false;
        let mut vk = None;
        for part in text.split('+') {
            let part = part.trim().to_ascii_lowercase();
            match part.as_str() {
                "ctrl" | "control" => ctrl = true,
                "shift" => shift = true,
                "alt" => alt = true,
                "" => return None,
                _ => {
                    if vk.is_some() {
                        return None;
                    }
                    vk = Some(key_name_to_vk(&part)?);
                }
            }
        }
        Some(Chord {
            vk: vk?,
            ctrl,
            shift,
            alt,
        })
    }

    /// 显示成 `Ctrl+Shift+F`（顺序固定：Ctrl、Alt、Shift、键名）。
    pub fn display(&self) -> String {
        let mut out = String::new();
        if self.ctrl {
            out.push_str("Ctrl+");
        }
        if self.alt {
            out.push_str("Alt+");
        }
        if self.shift {
            out.push_str("Shift+");
        }
        out.push_str(&vk_to_key_name(self.vk));
        out
    }
}

fn key_name_to_vk(name: &str) -> Option<u16> {
    match name {
        "comma" => return Some(0xBC), // VK_OEM_COMMA
        "tab" => return Some(0x09),
        "space" => return Some(0x20),
        _ => {}
    }
    // F1–F12（`f` 单独出现时是字母 F，见下）。
    if name.len() >= 2 {
        if let Some(n) = name.strip_prefix('f') {
            if let Ok(n) = n.parse::<u16>() {
                if (1..=12).contains(&n) {
                    return Some(0x70 + n - 1);
                }
            }
            return None;
        }
    }
    let mut chars = name.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    let c = c.to_ascii_uppercase();
    if c.is_ascii_uppercase() {
        return Some(c as u16);
    }
    if c.is_ascii_digit() {
        return Some(c as u16);
    }
    None
}

fn vk_to_key_name(vk: u16) -> String {
    match vk {
        0xBC => "Comma".into(),
        0x09 => "Tab".into(),
        0x20 => "Space".into(),
        0x70..=0x7B => format!("F{}", vk - 0x70 + 1),
        0x41..=0x5A => ((vk as u8) as char).to_string(),
        0x30..=0x39 => ((vk as u8) as char).to_string(),
        other => format!("VK{other}"),
    }
}

/// 一条自定义绑定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    pub chord: Chord,
    pub action: Action,
}

/// 解析自定义键位串（`;` 分隔；每段 `组合键=命令`）。
///
/// 返回**全部合法绑定**与**全部问题**：一行坏数据不会让其余行失效。
pub fn parse_custom(text: &str) -> (Vec<Binding>, Vec<Issue>) {
    let mut bindings = Vec::new();
    let mut issues = Vec::new();
    for piece in text.split(';') {
        let piece = piece.trim();
        if piece.is_empty() {
            continue;
        }
        let Some((chord_text, action_text)) = piece.split_once('=') else {
            issues.push(Issue::Syntax(piece.to_string()));
            continue;
        };
        let Some(chord) = Chord::parse(chord_text) else {
            issues.push(Issue::BadChord(chord_text.trim().to_string()));
            continue;
        };
        // 不带 Ctrl / Alt 的绑定会抢走正文输入（`shift+f` 就是打大写 F）：
        // 一律拒绝，并在报告里说清楚。
        if !(chord.ctrl || chord.alt) {
            issues.push(Issue::NeedsModifier(chord_text.trim().to_string()));
            continue;
        }
        let Some(action) = Action::from_key(action_text.trim()) else {
            issues.push(Issue::UnknownAction(action_text.trim().to_string()));
            continue;
        };
        bindings.push(Binding { chord, action });
    }
    (bindings, issues)
}

/// 一行自定义为什么被拒绝。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Issue {
    /// 不是 `组合键=命令`。
    Syntax(String),
    /// 组合键写不出来。
    BadChord(String),
    /// 右边不是已知命令。
    UnknownAction(String),
    /// 组合键不带 Ctrl / Alt（会抢正文输入）。
    NeedsModifier(String),
}

impl Issue {
    /// 给人看的一句话（设置页直接显示）。
    pub fn message(&self) -> String {
        match self {
            Issue::Syntax(s) => format!("「{s}」不是「组合键=命令」"),
            Issue::BadChord(s) => format!("组合键「{s}」写不出来"),
            Issue::UnknownAction(s) => format!("没有叫「{s}」的命令"),
            Issue::NeedsModifier(s) => format!("「{s}」没有 Ctrl / Alt，会抢正文输入"),
        }
    }
}

/// 同一个组合键被两个以上动作抢。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub chord: Chord,
    pub actions: Vec<Action>,
}

/// 冲突检测：只报**自定义内部**的重复（自定义覆盖内置是设计意图，不算冲突）。
pub fn conflicts(bindings: &[Binding]) -> Vec<Conflict> {
    let mut out: Vec<Conflict> = Vec::new();
    for (i, b) in bindings.iter().enumerate() {
        if let Some(c) = out.iter_mut().find(|c| c.chord == b.chord) {
            if !c.actions.contains(&b.action) {
                c.actions.push(b.action);
            }
            continue;
        }
        // 后面还有没有同 chord、**不同动作**的？有才建一条。
        if bindings[i + 1..]
            .iter()
            .any(|x| x.chord == b.chord && x.action != b.action)
        {
            out.push(Conflict {
                chord: b.chord,
                actions: vec![b.action],
            });
        }
    }
    out
}

/// 一份自定义键位的完整解析结果（设置页只需要这一个值）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub bindings: Vec<Binding>,
    pub issues: Vec<Issue>,
    pub conflicts: Vec<Conflict>,
}

impl Report {
    /// 从设置文件的那一行文本算出报告。
    pub fn from_text(text: &str) -> Report {
        let (bindings, issues) = parse_custom(text);
        let conflicts = conflicts(&bindings);
        Report {
            bindings,
            issues,
            conflicts,
        }
    }

    /// 设置页上的一行摘要，例如 `2 条，1 处冲突`、`空`、`1 行写错`。
    pub fn summary(&self) -> String {
        if self.bindings.is_empty() && self.issues.is_empty() {
            return "空".into();
        }
        let mut parts = Vec::new();
        if !self.bindings.is_empty() {
            parts.push(format!("{} 条", self.bindings.len()));
        }
        if !self.issues.is_empty() {
            parts.push(format!("{} 行写错", self.issues.len()));
        }
        if !self.conflicts.is_empty() {
            parts.push(format!("{} 处冲突", self.conflicts.len()));
        }
        parts.join("，")
    }
}

/// **P5**：当前预设（启动装一次；`keymap.preset` 标了「需重启」）。
static PRESET: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// 当前预设。
pub fn preset() -> Preset {
    match PRESET.load(std::sync::atomic::Ordering::Relaxed) {
        1 => Preset::Vscode,
        _ => Preset::Default,
    }
}

/// 装当前预设。
pub fn set_preset(preset: Preset) {
    PRESET.store(
        match preset {
            Preset::Default => 0,
            Preset::Vscode => 1,
        },
        std::sync::atomic::Ordering::Relaxed,
    );
}

/// 按**当前**预设处置这个组合键（`app::key_ops` 在自定义之后、硬编码之前查）。
pub fn override_for(vk: u16, ctrl: bool, shift: bool, alt: bool) -> Override {
    preset_override(preset(), vk, ctrl, shift, alt)
}

/// **P5**：进程级自定义表（启动装一次；`keymap.custom` 标了「需重启」）。
static CUSTOM: std::sync::Mutex<Vec<Binding>> = std::sync::Mutex::new(Vec::new());

/// 装自定义键位（解析失败的行被忽略 —— 它们已经在 [`Report::issues`] 里报过）。
pub fn set_custom(text: &str) {
    let (bindings, _) = parse_custom(text);
    let mut slot = CUSTOM.lock().unwrap_or_else(|e| e.into_inner());
    *slot = bindings;
}

/// 当前自定义绑定（测试 / 设置页摘要用）。
pub fn custom_bindings() -> Vec<Binding> {
    CUSTOM
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// 按键 → 自定义动作（没有绑 / 组合键不带 Ctrl+Alt → `None`）。
///
/// 调用方是 `app::key_ops`：命中自定义就**先走**，否则落回硬编码分派。
pub fn resolve(vk: u16, ctrl: bool, shift: bool, alt: bool) -> Option<Action> {
    if !(ctrl || alt) {
        return None;
    }
    let want = Chord {
        vk,
        ctrl,
        shift,
        alt,
    };
    custom_bindings()
        .iter()
        .find(|b| b.chord == want)
        .map(|b| b.action)
}

#[cfg(test)]
mod tests;