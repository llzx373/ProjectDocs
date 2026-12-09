//! **阶段六批次 3（FR-8.5 / 8.6）**：命令表 —— 菜单项、工具按钮与右键项共同的
//! 那一份**唯一事实**。
//!
//! # 这一层是什么
//!
//! 一个 [`Command`] 回答三件事：
//!
//! | 问题 | 在哪 |
//! |---|---|
//! | 它叫什么、加速键是什么 | [`table`] 里的 [`CommandMeta`] |
//! | 它现在能不能点、是不是勾着 | [`enabled`] / [`checked`]（输入是 [`CommandContext`]） |
//! | 点下去要投哪些 [`ScrollOp`] | [`Command::ops`] |
//!
//! 菜单（`crate::menu`）、工具栏（`crate::toolbar`）与 `app::dispatch` 全部只认
//! 这一个枚举。于是「菜单里有一项、工具栏里没有」「菜单项写着 `Ctrl+S`、按下去
//! 却是另一样」这类分叉在**类型上**没有入口。
//!
//! # 为什么它不接管 `key_ops`
//!
//! `app::key_ops` 是全窗口唯一稳定的输入通道（它已经被 800 多条断言与 50 多个
//! 键位守着）。本阶段**不**把它改成查这张表 —— 那会把新功能的风险扩散到每一条
//! 按键上。两者的一致性由 `app` 里的交叉断言守（见 `menu` 的 `key` 与
//! `app::tests::every_menu_accel_has_a_matching_key_ops_action`）：
//!
//! ```text
//! 表里的 key ──→ key_ops ──→ 第一个 ScrollOp == Command::ops()[0]
//! ```
//!
//! # 零 Win32
//!
//! 本模块只存**虚拟键码的数字**（`0x53` = `S`）与显示字符串，不 `use windows`。
//! 于是「哪一项可用 / 哪一项勾着 / 点下去投什么」全部能在 `cargo test` 里钉住。
//! 虚拟键码是 Win32 的稳定 ABI（从 Windows 1.0 起没变过），把它写成数字与
//! `tabbar` 复制一份 `scale_px` 同一条理由：少一层依赖，多一条可单测的边界。
//!
//! # 上下文为什么是一个纯数据快照
//!
//! [`CommandContext`] 是 `Copy` 的二十来个布尔/计数。菜单打开那一刻**冻结**它
//! （FR-8.4.6：打开期间不实时更新，否则项会在光标下跳动），工具栏则每帧读最新的
//! 那一份。两者读的是**同一个结构**，所以「菜单里勾着、工具栏里没按下」不可能发生。

use crate::app::{EditKey, ScrollOp, TreeContextAction};
use crate::caret::{Motion, Select};

/// 一个可以出现在菜单 / 工具栏 / 右键菜单里的命令。
///
/// # 为什么是枚举而不是字符串
///
/// 字符串命令（`"save"`）在编译期查不出拼写错误，而这张表有 37 项、四个消费者。
/// 枚举让「加一个命令忘了给 `ops()`」变成**编译错误**（`match` 不穷尽），
/// 也让菜单定义里的拼写错误在编译期就撞墙。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Command {
    /// **D04**：新建临时无标题文档。
    New,
    /// **D03**：打开文件。
    Open,
    /// **C04**：打开工作区目录。
    OpenWorkspace,
    /// **切片 E1**：把另一个目录添加为工作区根（窗口保持多根）。
    AddWorkspaceRoot,
    /// **切片 E1**：项目搜索范围在「全部根 / 单个根」之间循环。
    CycleProjectScope,
    /// **C16**：显式允许当前工作区进行正文编辑。
    AllowEdit,
    /// 保存。
    Save,
    /// 另存为。
    SaveAs,
    /// **E16**：保存编码 / EOL 目标。
    SaveEncodingUtf8,
    SaveEncodingUtf8Bom,
    SaveEncodingUtf16Le,
    SaveEncodingUtf16Be,
    SaveEolLf,
    SaveEolCrlf,
    SaveEolCr,
    SaveFormatAuto,
    /// 从磁盘重新载入。
    Reload,
    /// 关闭当前标签。
    CloseTab,
    /// 退出（走未保存确认链）。
    Quit,
    /// 撤销。
    Undo,
    /// 重做。
    Redo,
    /// 剪切。
    Cut,
    /// 复制。
    Copy,
    /// **阶段六批次 2（FR-8.7.6）**：复制当前标签的文件名。
    CopyFileName,
    /// **阶段六批次 2（FR-8.7.6）**：复制当前标签的完整路径。
    CopyFullPath,
    /// 粘贴。
    Paste,
    /// 全选。
    SelectAll,
    /// 查找。
    Find,
    /// 替换。
    Replace,
    /// 加下一处匹配。
    AddNextOccurrence,
    /// 跳过一处匹配。
    SkipOccurrence,
    /// 选中所有出现。
    SelectAllOccurrences,
    /// 向上加光标。
    AddCursorUp,
    /// 向下加光标。
    AddCursorDown,
    /// 收起额外光标。
    CollapseCursors,
    /// 下一处命中（只在搜索条开着时可用）。
    FindNext,
    /// 上一处命中（只在搜索条开着时可用）。
    FindPrev,
    /// 仅在选区搜索（搜索条开着时可用，勾选项）。
    ToggleRange,
    /// 正则表达式（搜索条开着时可用，勾选项）。
    ToggleRegex,
    /// 区分大小写（搜索条开着时可用，勾选项）。
    ToggleCase,
    /// 全词匹配（搜索条开着时可用，勾选项）。
    ToggleWord,
    /// 在项目中搜索。
    ProjectSearch,
    /// 开/关文件树侧边栏。
    ToggleSidebar,
    /// 开/关大纲侧栏。
    ToggleOutline,
    /// 开/关 Markdown 预览。
    TogglePreview,
    /// **切片 G3（ROADMAP §4.7）**：开/关**纯预览页**（全窗只显示渲染结果）。
    TogglePurePreview,
    /// **切片 H3**：开/关 minimap（编辑器右栏）。
    ToggleMinimap,
    /// **F1-5**：在文件树里定位当前文件（`Ctrl+Alt+R`）。
    TreeRevealActive,
    /// **F3-3**：文件树右键的只读动作族（八项）。
    ///
    /// 它们都在 `Command` 里而不是只活在菜单里：命令面板、菜单、右键、将来的
    /// 快捷键因此是**同一份**可用态与同一个动作（`ScrollOp::TreeContext`）。
    TreeOpen,
    TreeOpenPurePreview,
    /// **F4-1**：新建文件 / 新建文件夹 —— 目标是目录就用它，是文件就用它的父目录，
    /// 没目标就用第一个工作区根。
    TreeNewFile,
    TreeNewFolder,
    /// **F4-2**：重命名右键目标（预填当前名字，走顶部输入条）。
    TreeRename,
    /// **F5-2**：删除右键目标（进回收站；`Shift+Delete` 走永久删除）。
    TreeDelete,
    TreeCopyPath,
    TreeCopyRelativePath,
    TreeRevealInExplorer,
    TreeAddAsRoot,
    TreeCollapseSubtree,
    TreeRefresh,
    /// 开/关自动换行。
    ToggleWrap,
    /// 循环下一套主题。
    NextTheme,
    /// 转到行。
    GotoLine,
    /// 快速打开。
    QuickOpen,
    /// 下一个标签。
    NextTab,
    /// 上一个标签。
    PrevTab,
    /// 文档开头。
    DocStart,
    /// 文档末尾。
    DocEnd,
    /// **切片 D2**：复制当前行（块）到下一行。
    LineDuplicate,
    /// **切片 D2**：删除当前行（块）。
    LineDelete,
    /// **切片 D2**：把当前块上移一行。
    LineMoveUp,
    /// **切片 D2**：把当前块下移一行。
    LineMoveDown,
    /// **切片 D2**：按字节升序排序选中的行。
    LineSort,
    /// **切片 D2**：去掉重复行（保留首现、保持顺序）。
    LineDedupe,
    /// **切片 D2**：去掉每行行尾空白。
    LineTrim,
    /// **切片 D2**：转大写。
    LineUpper,
    /// **切片 D2**：转小写。
    LineLower,
    /// **切片 D2**：切换行注释（前缀按语言）。
    ToggleComment,
    /// **切片 D1**：在资源管理器里打开当前文件所在目录。
    OpenContainingFolder,
    /// **切片 D4**：把文件整体重写为 UTF-8。
    ConvertToUtf8,
    /// **切片 D4**：把文件整体重写为 UTF-8 BOM。
    ConvertToUtf8Bom,
    /// **切片 D4**：把文件整体重写为 UTF-16 LE。
    ConvertToUtf16Le,
    /// **切片 D4**：把文件整体重写为 UTF-16 BE。
    ConvertToUtf16Be,
    /// **切片 D4**：只换解码器，按 UTF-8 读（不写盘）。
    ReinterpretAsUtf8,
    /// **切片 D4**：只换解码器，按 GB18030 读（不写盘）。
    ReinterpretAsGb18030,
    /// **切片 D4**：只换解码器，按 Latin-1 读（不写盘）。
    ReinterpretAsLatin1,
    /// **切片 D4**：只换解码器，按 UTF-16 LE 读（不写盘）。
    ReinterpretAsUtf16Le,
    /// **ROADMAP 切片 E2**：把当前标签集合保存成一个命名会话。
    SaveNamedSession,
    /// **切片 E2**：打开命名会话列表并加载选中项。
    OpenNamedSession,
    /// **切片 E2**：把当前标签集合导出到用户指定路径（同一 v2 会话文本格式）。
    ExportNamedSession,
    /// **切片 E2**：从用户指定路径导入一份会话文本成命名会话。
    ImportNamedSession,
    /// **切片 F1（ROADMAP §4.6）**：关闭除活动标签以外的全部标签（只作用于活动视图）。
    CloseOtherTabs,
    /// **切片 F1**：关闭活动标签左侧的全部标签。
    CloseTabsToLeft,
    /// **切片 F1**：关闭活动标签右侧的全部标签。
    CloseTabsToRight,
    /// **切片 F1**：置顶 / 取消置顶当前标签（固定在标签栏最左）。
    TogglePinTab,
    /// **切片 F1**：重新打开刚关闭的标签（`Ctrl+Shift+T`，栈有上界、不跨会话）。
    ReopenClosedTab,
    /// **切片 F2（ROADMAP §4.6）**：无边框全屏 / 还原（`F11`）。
    ToggleFullscreen,
    /// **切片 F2**：专注模式（`Ctrl+Shift+F11`）—— 只留正文。
    ToggleFocus,
    /// **切片 F2**：放大一档（`Ctrl+=` / `Ctrl+滚轮向上`）。
    ZoomIn,
    /// **切片 F2**：缩小一档（`Ctrl+-` / `Ctrl+滚轮向下`）。
    ZoomOut,
    /// **切片 F2**：回到 100%（`Ctrl+0`）。
    ZoomReset,
    /// **切片 F3（ROADMAP §4.6）**：导入 VS Code `tokenColors` 主题。
    ImportTheme,
    /// **切片 F3**：把当前主题导出成可再次导入的 VS Code JSON。
    ExportTheme,
    /// **切片 F4（ROADMAP §4.6）**：打印当前文档（系统打印对话框 + 自绘分页）。
    ///
    /// PDF 走同一台「Microsoft Print to PDF」打印机 —— 不引入 PDF 库。
    Print,
    /// **切片 F4**：文件摘要（行 / 字符 / 词 / 字节），显示在状态栏。
    DocumentSummary,
    /// **缺陷修复（找不到设置页 / 主题切换）**：打开设置页。
    ///
    /// # 为什么它必须是一条 `Command`
    ///
    /// 在此之前设置页只有 `Ctrl+,` 一个入口 —— 菜单栏里**没有**任何一项能把用户
    /// 带到那里，于是「怎么切主题」只存在于 FEATURES 的键位表里。加一条命令之后
    /// 菜单（工具）、命令面板、快捷键三处同源，与 `Command::NextTheme` 同一条纪律。
    OpenSettings,
    /// 在系统浏览器中打开用户手册（`F1`）。
    OpenUserManual,
    /// 在系统浏览器中打开用户手册的快捷键总表。
    OpenKeyboardShortcuts,
    /// 显示版本、平台与许可信息。
    About,
}

/// 一个键位组合（虚拟键码 + 三个修饰键）。
///
/// `vk` 是 Win32 的虚拟键码数字。`commands` 模块刻意不依赖 `windows` crate；
/// 数字的稳定性由 `app` 里的交叉断言负责 —— 那里用真实的 `VK_*` 常量把表里的
/// 每一个组合喂给 `key_ops`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyChord {
    /// Win32 虚拟键码。
    pub vk: u16,
    /// `Ctrl` 按住。
    pub ctrl: bool,
    /// `Shift` 按住。
    pub shift: bool,
    /// `Alt` 按住。
    pub alt: bool,
}

impl KeyChord {
    /// 无修饰键。
    const fn plain(vk: u16) -> Self {
        Self {
            vk,
            ctrl: false,
            shift: false,
            alt: false,
        }
    }

    /// `Ctrl+<vk>`。
    const fn ctrl(vk: u16) -> Self {
        Self {
            vk,
            ctrl: true,
            shift: false,
            alt: false,
        }
    }

    /// `Ctrl+Shift+<vk>`。
    const fn ctrl_shift(vk: u16) -> Self {
        Self {
            vk,
            ctrl: true,
            shift: true,
            alt: false,
        }
    }

    /// `Ctrl+Alt+<vk>`。
    const fn ctrl_alt(vk: u16) -> Self {
        Self {
            vk,
            ctrl: true,
            shift: false,
            alt: true,
        }
    }

    /// `Alt+<vk>`。
    const fn alt(vk: u16) -> Self {
        Self {
            vk,
            ctrl: false,
            shift: false,
            alt: true,
        }
    }

    /// `Shift+Alt+<vk>`。
    const fn alt_shift(vk: u16) -> Self {
        Self {
            vk,
            ctrl: false,
            shift: true,
            alt: true,
        }
    }

    /// 显示的加速键字符串（规范的 `Ctrl+Alt+↑` 形式）。
    ///
    /// 菜单表里的 `accel` 必须与它逐字相同 —— 由
    /// `the_displayed_accel_is_the_real_key_chord` 断言。两处手写是必要的：
    /// 一处给用户看、一处给 `key_ops` 交叉断言用；让其中一处由另一处生成会
    /// 把「写错了」变成「两处一起错」。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn accel(self) -> String {
        let mut out = String::new();
        if self.ctrl {
            out.push_str("Ctrl+");
        }
        if self.shift {
            out.push_str("Shift+");
        }
        if self.alt {
            out.push_str("Alt+");
        }
        out.push_str(vk_name(self.vk));
        out
    }
}

/// 虚拟键码的显示名（只覆盖本表用到的那些）。
#[cfg_attr(not(test), allow(dead_code))]
fn vk_name(vk: u16) -> &'static str {
    match vk {
        0x09 => "Tab",
        0x1B => "Esc",
        0x23 => "End",
        0x24 => "Home",
        0x26 => "↑",
        0x28 => "↓",
        v if (0x30..=0x5A).contains(&v) => {
            // A–Z 与 0–9：用一个 `match` 的 `&'static str` 表。
            LETTERS[(v - 0x30) as usize]
        }
        0x70 => "F1",
        0x72 => "F3",
        0x73 => "F4",
        0x75 => "F6",
        // **切片 F2**：全屏 / 专注 / 缩放的键位显示。
        0x7A => "F11",
        0xBB => "=",
        0xBD => "-",
        // **切片 D2**：`Ctrl+/` 的虚拟键码（`VK_OEM_2`）。不写这一条的话显示文字
        // 会变成 `Ctrl+?`，而交叉断言要求它与真实键位逐字相同。
        0xBF => "/",
        // **缺陷修复**：`Ctrl+,`（`VK_OEM_COMMA`）—— 设置页的可见入口。
        0xBC => ",",
        _ => "?",
    }
}

/// `0x30`–`0x5A` 的显示名表（数字 + 字母；中间那几个标点不用）。
#[cfg_attr(not(test), allow(dead_code))]
const LETTERS: [&str; 0x5A - 0x30 + 1] = [
    "0", "1", "2", "3", "4", "5", "6", "7", "8", "9",
    // 0x3A–0x40 是标点，本表不用；给一个可读的占位而不是 panic。
    ":", ";", "<", "=", ">", "?", "@",
    "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M",
    "N", "O", "P", "Q", "R", "S", "T", "U", "V", "W", "X", "Y", "Z",
];

/// 一行命令元数据。
#[derive(Debug, Clone, Copy)]
pub struct CommandMeta {
    /// 命令本身。
    pub command: Command,
    /// 显示文字（中文，菜单与工具按钮共用）。
    pub label: &'static str,
    /// 显示的加速键文字。
    pub accel: &'static str,
    /// 真实的键位（`None` = 这个命令没有键位，例如「退出」走系统 `Alt+F4`）。
    ///
    /// 有值的行会被 `app` 的交叉断言喂进 `key_ops`；因此这里写下的是
    /// **真的能在正文模式产生同一个动作**的键位。
    ///
    /// 生产路径只读 `label` / `accel` / `command`；这两个字段是给交叉断言与
    /// 文档测试读的（`#[allow(dead_code)]` 只关掉「非测试构建」的警告）。
    #[allow(dead_code)]
    pub key: Option<KeyChord>,
    /// 加速键只在搜索条里生效（`Alt+R` / `Alt+E` / `Alt+C` / `Alt+W`）。
    ///
    /// 这四项不参加交叉断言 1：在正文模式下 `Alt+E` 是「展开编辑菜单」，
    /// 而搜索条开着时才是「正则开关」—— 同一个键位在两个上下文里含义不同，
    /// 断言必须按上下文分开。
    #[allow(dead_code)]
    pub in_search_only: bool,
}

/// 全部命令元数据。**顺序 = 单测遍历顺序**，与菜单顺序无关。
#[cfg_attr(not(test), allow(dead_code))]
pub fn table() -> &'static [CommandMeta] {
    &TABLE
}

/// 按命令查一行元数据（线性扫 37 项；菜单每帧只查十几项）。
pub fn meta(command: Command) -> &'static CommandMeta {
    TABLE
        .iter()
        .find(|m| m.command == command)
        .expect("`Command` 的每个变体都必须在 TABLE 里有一行")
}

/// 命令的元数据表（`Command::` 的每个变体恰好一行）。
///
/// 数字虚拟键码：字母就是 ASCII（`A`=0x41…），`Esc`=0x1B，`Tab`=0x09，
/// `Home`=0x24，`End`=0x23，`↑`=0x26，`↓`=0x28，`F3`=0x72，`F4`=0x73，
/// `F6`=0x75。`Alt+F4` 的真实路径是 `WM_SYSKEYDOWN` → `DefWindowProcW`，
/// 这里保留它只是为了菜单显示（`key` 是 `None`，见 [`Command::Quit`] 的条目）。
// 表长与 `every_command_is_in_the_table_exactly_once` 的清单必须同数 ——
// 增加命令时两处一起改（编译期就能发现漏了表项）。
static TABLE: [CommandMeta; 109] = [
    CommandMeta {
        command: Command::SaveEncodingUtf8,
        label: "保存格式：编码 UTF-8",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::SaveEncodingUtf8Bom,
        label: "保存格式：编码 UTF-8 BOM",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::SaveEncodingUtf16Le,
        label: "保存格式：编码 UTF-16 LE",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::SaveEncodingUtf16Be,
        label: "保存格式：编码 UTF-16 BE",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::SaveEolLf,
        label: "保存格式：换行 LF",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::SaveEolCrlf,
        label: "保存格式：换行 CRLF",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::SaveEolCr,
        label: "保存格式：换行 CR",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::SaveFormatAuto,
        label: "保存格式：跟随源文件",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::New,
        label: "新建",
        accel: "Ctrl+N",
        key: Some(KeyChord::ctrl(0x4E)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::Open,
        label: "打开…",
        accel: "Ctrl+O",
        key: Some(KeyChord::ctrl(0x4F)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::OpenWorkspace,
        label: "打开工作区…",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::AddWorkspaceRoot,
        label: "添加工作区根…",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::CycleProjectScope,
        label: "项目搜索：切换范围（全部根 / 单个根）",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::AllowEdit,
        label: "允许编辑",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::Save,
        label: "保存",
        accel: "Ctrl+S",
        key: Some(KeyChord::ctrl(0x53)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::SaveAs,
        label: "另存为…",
        accel: "Ctrl+Shift+S",
        key: Some(KeyChord::ctrl_shift(0x53)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::Reload,
        label: "重新载入",
        accel: "Ctrl+R",
        key: Some(KeyChord::ctrl(0x52)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::CloseTab,
        label: "关闭标签",
        accel: "Ctrl+W",
        key: Some(KeyChord::ctrl(0x57)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::Quit,
        label: "退出",
        accel: "Alt+F4",
        // 系统的 `Alt+F4` 走 `DefWindowProcW` → `WM_CLOSE`；它**不经过**
        // `key_ops`，所以不能登记成交叉断言的输入。菜单只把它当文字显示。
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::Undo,
        label: "撤销",
        accel: "Ctrl+Z",
        key: Some(KeyChord::ctrl(0x5A)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::Redo,
        label: "重做",
        accel: "Ctrl+Y",
        key: Some(KeyChord::ctrl(0x59)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::Cut,
        label: "剪切",
        accel: "Ctrl+X",
        key: Some(KeyChord::ctrl(0x58)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::Copy,
        label: "复制",
        accel: "Ctrl+C",
        key: Some(KeyChord::ctrl(0x43)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::Paste,
        label: "粘贴",
        accel: "Ctrl+V",
        key: Some(KeyChord::ctrl(0x56)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::SelectAll,
        label: "全选",
        accel: "Ctrl+A",
        key: Some(KeyChord::ctrl(0x41)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::Find,
        label: "查找",
        accel: "Ctrl+F",
        key: Some(KeyChord::ctrl(0x46)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::Replace,
        label: "替换",
        accel: "Ctrl+H",
        key: Some(KeyChord::ctrl(0x48)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::AddNextOccurrence,
        label: "加下一处匹配",
        accel: "Ctrl+D",
        key: Some(KeyChord::ctrl(0x44)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::SkipOccurrence,
        label: "跳过一处",
        accel: "Ctrl+Shift+D",
        key: Some(KeyChord::ctrl_shift(0x44)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::SelectAllOccurrences,
        label: "选中所有出现",
        accel: "Ctrl+Shift+L",
        key: Some(KeyChord::ctrl_shift(0x4C)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::AddCursorUp,
        label: "向上加光标",
        accel: "Ctrl+Alt+↑",
        key: Some(KeyChord::ctrl_alt(0x26)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::AddCursorDown,
        label: "向下加光标",
        accel: "Ctrl+Alt+↓",
        key: Some(KeyChord::ctrl_alt(0x28)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::CollapseCursors,
        label: "收起额外光标",
        accel: "Esc",
        key: Some(KeyChord::plain(0x1B)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::FindNext,
        label: "下一处",
        accel: "F3",
        key: Some(KeyChord::plain(0x72)),
        in_search_only: true,
    },
    CommandMeta {
        command: Command::FindPrev,
        label: "上一处",
        accel: "Shift+F3",
        key: Some(KeyChord {
            vk: 0x72,
            ctrl: false,
            shift: true,
            alt: false,
        }),
        in_search_only: true,
    },
    CommandMeta {
        command: Command::ToggleRange,
        label: "仅在选区搜索",
        accel: "Alt+R",
        key: Some(KeyChord::alt(0x52)),
        in_search_only: true,
    },
    CommandMeta {
        command: Command::ToggleRegex,
        label: "正则表达式",
        accel: "Alt+E",
        key: Some(KeyChord::alt(0x45)),
        in_search_only: true,
    },
    CommandMeta {
        command: Command::ToggleCase,
        label: "区分大小写",
        accel: "Alt+C",
        key: Some(KeyChord::alt(0x43)),
        in_search_only: true,
    },
    CommandMeta {
        command: Command::ToggleWord,
        label: "全词匹配",
        accel: "Alt+W",
        key: Some(KeyChord::alt(0x57)),
        in_search_only: true,
    },
    CommandMeta {
        command: Command::ProjectSearch,
        label: "在项目中搜索",
        accel: "Ctrl+Shift+F",
        key: Some(KeyChord::ctrl_shift(0x46)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::ToggleSidebar,
        label: "文件树",
        accel: "Ctrl+B",
        key: Some(KeyChord::ctrl(0x42)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::ToggleOutline,
        label: "大纲",
        accel: "Ctrl+Shift+O",
        key: Some(KeyChord::ctrl_shift(0x4F)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::TogglePreview,
        label: "预览",
        accel: "Ctrl+Shift+V",
        key: Some(KeyChord::ctrl_shift(0x56)),
        in_search_only: false,
    },
    CommandMeta {
        // **切片 G3**：纯预览页 —— 菜单栏「查看」、命令面板、快捷键三处同源。
        command: Command::TogglePurePreview,
        label: "纯预览页",
        accel: "Ctrl+Shift+Alt+V",
        key: Some(KeyChord {
            vk: 0x56,
            ctrl: true,
            shift: true,
            alt: true,
        }),
        in_search_only: false,
    },
    CommandMeta {
        // **F1-5**：`Ctrl+Alt+R` —— 命令面板与 `key_ops` 同源（那条交叉断言会核对）。
        command: Command::TreeRevealActive,
        label: "在文件树中定位当前文件",
        accel: "Ctrl+Alt+R",
        key: Some(KeyChord {
            vk: 0x52,
            ctrl: true,
            shift: false,
            alt: true,
        }),
        in_search_only: false,
    },
    CommandMeta {
        // **切片 H3**：`Ctrl+Alt+M` —— 菜单栏「查看」、命令面板、设置页三处同源。
        command: Command::ToggleMinimap,
        label: "minimap",
        accel: "Ctrl+Alt+M",
        key: Some(KeyChord {
            vk: 0x4D,
            ctrl: true,
            shift: false,
            alt: true,
        }),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::ToggleWrap,
        label: "自动换行",
        accel: "Alt+Z",
        key: Some(KeyChord::alt(0x5A)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::NextTheme,
        label: "循环主题",
        accel: "F6",
        key: Some(KeyChord::plain(0x75)),
        in_search_only: false,
    },
    CommandMeta {
        // **缺陷修复**：「设置」终于有了菜单 / 命令面板入口（此前只有 `Ctrl+,`）。
        // `VK_OEM_COMMA` = 0xBC（`,` 键；不按 Shift 时就是逗号）。
        command: Command::OpenSettings,
        label: "设置…",
        accel: "Ctrl+,",
        key: Some(KeyChord::ctrl(0xBC)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::OpenUserManual,
        label: "用户手册",
        accel: "F1",
        key: Some(KeyChord::plain(0x70)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::OpenKeyboardShortcuts,
        label: "键盘快捷键",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::About,
        label: "关于 ProjectDocs",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::GotoLine,
        label: "转到行…",
        accel: "Ctrl+G",
        key: Some(KeyChord::ctrl(0x47)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::QuickOpen,
        label: "快速打开…",
        accel: "Ctrl+P",
        key: Some(KeyChord::ctrl(0x50)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::NextTab,
        label: "下一个标签",
        accel: "Ctrl+Tab",
        key: Some(KeyChord::ctrl(0x09)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::PrevTab,
        label: "上一个标签",
        accel: "Ctrl+Shift+Tab",
        key: Some(KeyChord::ctrl_shift(0x09)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::DocStart,
        label: "文档开头",
        accel: "Ctrl+Home",
        key: Some(KeyChord::ctrl(0x24)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::DocEnd,
        label: "文档末尾",
        accel: "Ctrl+End",
        key: Some(KeyChord::ctrl(0x23)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::CopyFileName,
        label: "复制文件名",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::CopyFullPath,
        label: "复制完整路径",
        accel: "",
        key: None,
        in_search_only: false,
    },
    // **F3-3**：文件树右键的八项。全部没有加速键（它们作用于右键目标，而不是
    // 「当前文档」—— 给它们一个全局键就要回答「没有目标时按了会怎样」）。
    CommandMeta {
        command: Command::TreeOpen,
        label: "打开",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::TreeOpenPurePreview,
        label: "纯预览打开",
        accel: "",
        key: None,
        in_search_only: false,
    },
    // **F4-1**：新建两项。它们与 F3 的只读动作分开成组（写盘 vs 只读）。
    CommandMeta {
        command: Command::TreeNewFile,
        label: "新建文件",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::TreeNewFolder,
        label: "新建文件夹",
        accel: "",
        key: None,
        in_search_only: false,
    },
    // **F4-2**：重命名（同样没有加速键：它作用于右键目标）。
    CommandMeta {
        command: Command::TreeRename,
        label: "重命名",
        accel: "",
        key: None,
        in_search_only: false,
    },
    // **F5-2**：删除。显示加速键写 `Delete`（树焦点下真的按它），但**不**进
    // `key_ops` 的全局表 —— 它是"焦点在树上时才有效"的键，与 F3 那批同一条纪律。
    CommandMeta {
        command: Command::TreeDelete,
        label: "删除（进回收站）",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::TreeCopyPath,
        label: "复制路径",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::TreeCopyRelativePath,
        label: "复制相对路径",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::TreeRevealInExplorer,
        label: "在资源管理器中显示",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::TreeAddAsRoot,
        label: "作为工作区根添加",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::TreeCollapseSubtree,
        label: "折叠该子树",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::TreeRefresh,
        label: "刷新文件树",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::LineDuplicate,
        label: "复制行",
        accel: "Shift+Alt+↓",
        key: Some(KeyChord::alt_shift(0x28)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::LineDelete,
        label: "删除行",
        accel: "Ctrl+Shift+K",
        key: Some(KeyChord::ctrl_shift(0x4B)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::LineMoveUp,
        label: "上移行",
        accel: "Alt+↑",
        key: Some(KeyChord::alt(0x26)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::LineMoveDown,
        label: "下移行",
        accel: "Alt+↓",
        key: Some(KeyChord::alt(0x28)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::LineSort,
        label: "排序行",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::LineDedupe,
        label: "去重行",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::LineTrim,
        label: "去行尾空白",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::LineUpper,
        label: "转为大写",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::LineLower,
        label: "转为小写",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::ToggleComment,
        label: "切换行注释",
        accel: "Ctrl+/",
        key: Some(KeyChord::ctrl(0xBF)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::OpenContainingFolder,
        label: "打开所在文件夹",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::ConvertToUtf8,
        label: "转换为 UTF-8",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::ConvertToUtf8Bom,
        label: "转换为 UTF-8 BOM",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::ConvertToUtf16Le,
        label: "转换为 UTF-16 LE",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::ConvertToUtf16Be,
        label: "转换为 UTF-16 BE",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::ReinterpretAsUtf8,
        label: "重新解释为 UTF-8",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::ReinterpretAsGb18030,
        label: "重新解释为 GB18030",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::ReinterpretAsLatin1,
        label: "重新解释为 Latin-1",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::ReinterpretAsUtf16Le,
        label: "重新解释为 UTF-16 LE",
        accel: "",
        key: None,
        in_search_only: false,
    },
    // **ROADMAP 切片 E2**：命名会话。四条都没有快捷键：它们是会话管理动作。
    // 两条进「文件」菜单、四条都在命令面板（同一张表 → 菜单与面板同源）。
    CommandMeta {
        command: Command::SaveNamedSession,
        label: "保存命名会话…",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::OpenNamedSession,
        label: "打开命名会话…",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::ExportNamedSession,
        label: "导出当前会话…",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::ImportNamedSession,
        label: "导入命名会话…",
        accel: "",
        key: None,
        in_search_only: false,
    },
    // ── 切片 F1（ROADMAP §4.6）：标签管理 ──────────────────────────────
    //
    // 三项批量关闭**没有**键位：它们需要「针对哪一个标签」的对象，而键盘路径
    // 只有「当前标签」—— 那正是活动标签，也是最不需要确认的那一个。放进菜单与
    // 命令面板，不占一个容易误按的组合键。
    CommandMeta {
        command: Command::CloseOtherTabs,
        label: "关闭其他标签",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::CloseTabsToLeft,
        label: "关闭左侧标签",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::CloseTabsToRight,
        label: "关闭右侧标签",
        accel: "",
        key: None,
        in_search_only: false,
    },
    // 置顶没有键位：它是一个**排序**决定，误按会把标签栏重排一次。
    CommandMeta {
        command: Command::TogglePinTab,
        label: "置顶标签",
        accel: "",
        key: None,
        in_search_only: false,
    },
    // `Ctrl+Shift+T` 与主流编辑器一致。`key_ops` 里没有任何既有组合键占用它
    // （由 `every_menu_accelerator_reaches_the_same_first_action_as_the_menu_command`
    // 交叉断言：这条命令的键位路径必须给出同一个第一个动作）。
    CommandMeta {
        command: Command::ReopenClosedTab,
        label: "重新打开关闭的标签",
        accel: "Ctrl+Shift+T",
        key: Some(KeyChord::ctrl_shift(0x54)),
        in_search_only: false,
    },
    // ── 切片 F2（ROADMAP §4.6）：缩放 / 全屏 / 专注 ────────────────────
    //
    // 五个命令都**没有可用性门槛**：全屏与专注在空窗口上也有意义（窗口级别），
    // 缩放只改字号（对没有文档的窗口同样无害）。`key_ops` 的交叉断言要求
    // `key` 与 `accel` 与真实键位逐字一致 —— `Ctrl+=` 的 `vk` 是 `0xBB`。
    CommandMeta {
        command: Command::ToggleFullscreen,
        label: "全屏",
        accel: "F11",
        key: Some(KeyChord::plain(0x7A)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::ToggleFocus,
        label: "专注模式",
        accel: "Ctrl+Shift+F11",
        key: Some(KeyChord::ctrl_shift(0x7A)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::ZoomIn,
        label: "放大字号",
        accel: "Ctrl+=",
        key: Some(KeyChord::ctrl(0xBB)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::ZoomOut,
        label: "缩小字号",
        accel: "Ctrl+-",
        key: Some(KeyChord::ctrl(0xBD)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::ZoomReset,
        label: "重置为 100%",
        accel: "Ctrl+0",
        key: Some(KeyChord::ctrl(0x30)),
        in_search_only: false,
    },
    // ── 切片 F3：主题导入 / 导出 ───────────────────────────────────────
    //
    // 两条都**没有快捷键**：它们会弹系统文件对话框，误按的代价是一个模态窗口。
    // 入口是「查看 > 导入主题…」/「文件 > 导出主题…」与命令面板（同一张表）。
    CommandMeta {
        command: Command::ImportTheme,
        label: "导入主题…",
        accel: "",
        key: None,
        in_search_only: false,
    },
    CommandMeta {
        command: Command::ExportTheme,
        label: "导出当前主题…",
        accel: "",
        key: None,
        in_search_only: false,
    },
    // ── 切片 F4（ROADMAP §4.6）：打印 / 文件摘要 ────────────────────────
    //
    // `Ctrl+P` 在本项目里是**快速打开**（Windows 惯例让步于既有键位，FEATURES 的
    // 键位表写明这一点）—— 打印因此用 `Ctrl+Alt+P`。摘要用 `Ctrl+Alt+I`
    // （I = information / info），两者都避开了既有的 `Ctrl+Alt` 族：
    // `Ctrl+Alt+M`（minimap）、`Ctrl+Alt+F`（Find All）、`Ctrl+Alt+S`（同步滚动）、
    // `Ctrl+Alt+↑/↓`（加光标）。
    //
    // 摘要**不进任何主菜单**：文件菜单已有 15 项（`menu::tests` 的 15 项上界），
    // 而它的两个同源入口是命令面板与状态栏（点字节段）—— 见 FEATURES 键位表。
    CommandMeta {
        command: Command::Print,
        label: "打印…",
        accel: "Ctrl+Alt+P",
        key: Some(KeyChord::ctrl_alt(0x50)),
        in_search_only: false,
    },
    CommandMeta {
        command: Command::DocumentSummary,
        label: "文件摘要（行 / 字符 / 词 / 字节）",
        accel: "Ctrl+Alt+I",
        key: Some(KeyChord::ctrl_alt(0x49)),
        in_search_only: false,
    },
];

/// 一张命令现在能不能用的**纯数据**快照。
///
/// # 为什么所有字段都是布尔 / 计数，没有引用
///
/// 菜单打开那一刻要**冻结**它（FR-8.4.6）；`Copy` 的纯数据让冻结就是一次
/// memcpy，不必持有 `&WindowRun`（窗口过程拿不到它）。工具栏每帧读的是同一份
/// 结构，只是不冻结。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CommandContext {
    /// 当前缓冲有可编辑文档（打开失败 / 二进制档时为假）。
    pub has_doc: bool,
    /// 有可撤销的编辑。
    pub can_undo: bool,
    /// 有可重做的编辑。
    pub can_redo: bool,
    /// 当前有选区（剪切 / 复制）。
    pub has_selection: bool,
    /// 有多个光标（收起额外光标）。
    pub multi_cursor: bool,
    /// 打开的标签数（≥ 1）。
    pub tab_count: usize,
    /// 搜索条开着。
    pub search_open: bool,
    /// 搜索框里有查询词。
    pub search_has_query: bool,
    /// 搜索条处于替换模式。
    pub search_replace: bool,
    /// 「仅在选区」勾着。
    pub only_selection: bool,
    /// 正则勾着。
    pub regex: bool,
    /// 区分大小写勾着。
    pub case_sensitive: bool,
    /// 全词匹配勾着。
    pub whole_word: bool,
    /// 有一个可以用来打开文件的工作区。
    pub has_workspace: bool,
    /// 文件树侧边栏开着。
    pub sidebar_open: bool,
    /// 大纲侧栏开着。
    pub outline_open: bool,
    /// 预览开着。
    pub preview_open: bool,
    /// **切片 H3**：minimap 开着。
    pub minimap: bool,
    /// 当前文档是 Markdown（预览可用）。
    pub markdown: bool,
    /// **切片 C2**：当前文档可以显示结构化侧栏（Markdown 标题树或代码符号树）。
    pub structure: bool,
    /// 软换行开着。
    pub wrap: bool,
    /// 当前工作区已显式允许编辑。
    pub edit_allowed: bool,
    /// **切片 D2**：当前文档**只读**（`--readonly` 或工作区未解锁）。
    ///
    /// 所有会改字节的命令都读它：只读时它们**全部禁用**，并在 [`disabled_reason`]
    /// 里给出同一句可操作的原因。这是「不改变只读默认」在命令层唯一的判据。
    pub readonly: bool,
    /// **切片 D2**：当前语言有**行注释前缀**（`lineops::comment_prefix` 给得出）。
    ///
    /// HTML / CSS / Markdown / 纯文本没有行注释，于是「切换注释」禁用并说明原因 ——
    /// 不拿 `<!-- -->` 冒充。
    pub comment: bool,
    /// **切片 D1**：当前文档有真实路径（无标题缓冲没有）。
    pub has_path: bool,
    /// **切片 E2**：当前窗口里**会进会话**的文件标签数。
    ///
    /// 无标题缓冲与跨文件替换的一次性预览不进会话（`session_of` 的判据），所以
    /// 「保存 / 导出命名会话」只看这个数，而不是 `tab_count`。
    pub session_tabs: usize,
    /// **切片 E1**：项目搜索面板开着吗（范围切换命令的可用判据）。
    pub results_open: bool,
    /// **切片 F1**：活动视图里活动标签**左边**还有几个标签。
    ///
    /// 与 `tab_count` 分开：那个是「整个窗口有几个文档」，这个是「这个视图、
    /// 这一侧还有没有东西可关」。分屏时两者可以差很多（活动视图只显示一半）。
    pub tabs_to_left: usize,
    /// **切片 F1**：活动视图里活动标签**右边**还有几个标签。
    pub tabs_to_right: usize,
    /// **切片 F1**：活动视图里**除活动标签以外**的标签数（`关闭其他` 的对象数）。
    pub tabs_other: usize,
    /// **切片 F1**：当前标签置顶了吗（`TogglePinTab` 的勾选态）。
    pub tab_pinned: bool,
    /// **切片 F1**：重开栈里还有几条（0 = 「重新打开」禁用并给原因）。
    ///
    /// 不写盘的栈也进上下文：菜单的可用态必须与「按下去会发生什么」同源。
    pub reopen_available: usize,
    /// **切片 F2**：当前是不是全屏（`全屏` 菜单项的勾选态）。
    pub fullscreen: bool,
    /// **切片 F2**：当前是不是专注模式（`专注模式` 菜单项的勾选态）。
    pub focus_mode: bool,
    /// **切片 G3**：当前是不是纯预览页（`纯预览页` 菜单项的勾选态）。
    pub pure_preview: bool,
    /// **F3-4**：树里有右键目标（右键点在某一行的文件 / 目录上）。
    ///
    /// 与 `has_doc` 分开：树的目标**不是**当前文档 —— 右键一个没打开的文件时，
    /// 「打开」「复制路径」都该对它生效，而正文那边一个字都没变。
    pub tree_has_target: bool,
    /// **F3-4**：目标是不是目录。
    pub tree_target_is_dir: bool,
    /// **F3-4**：目标是不是某个工作区根的**根行**。
    pub tree_target_is_root: bool,
    /// **F3-4**：目标就是当前活动文档那份文件（「打开」可用但从菜单里看是同一份）。
    pub tree_target_is_open_doc: bool,
    /// **F3-4**：目标目录当前是展开的（「折叠该子树」的可用判据）。
    ///
    /// # 为什么上下文里没有路径
    ///
    /// `CommandContext` 是 `Copy`（菜单、工具栏、冻结快照三处都按值传），而
    /// `PathBuf` 不是。动作本身要路径时直接读 `WindowRun::tree_target` ——
    /// 上下文只回答「能不能点」，路径回答「点了对谁生效」，两者本来就不该混在一起。
    pub tree_target_expanded: bool,
}

/// 这条命令现在可用吗。
pub fn enabled(command: Command, ctx: &CommandContext) -> bool {
    match command {
        Command::New | Command::Open | Command::OpenWorkspace => true,
        // **切片 E1**：随时可以再加一个根；范围切换要有开着的项目搜索面板。
        Command::AddWorkspaceRoot => true,
        Command::CycleProjectScope => ctx.has_workspace && ctx.results_open,
        Command::AllowEdit => !ctx.edit_allowed,
        Command::SaveEncodingUtf8
        | Command::SaveEncodingUtf8Bom
        | Command::SaveEncodingUtf16Le
        | Command::SaveEncodingUtf16Be
        | Command::SaveEolLf
        | Command::SaveEolCrlf
        | Command::SaveEolCr
        | Command::SaveFormatAuto => ctx.has_doc,
        Command::Save | Command::SaveAs | Command::Reload => ctx.has_doc,
        Command::CloseTab => ctx.tab_count > 1,
        Command::Quit => true,
        Command::Undo => ctx.can_undo,
        Command::Redo => ctx.can_redo,
        Command::Cut => ctx.has_selection && !ctx.readonly,
        Command::Copy => ctx.has_selection,
        // **切片 D1**：「复制完整路径」与「打开所在文件夹」要**真实路径**；无标题
        // 缓冲没有路径，这两条都禁用并说明（两处判据必须相同，否则会出现
        // 「复制路径可点、打开文件夹不可点」这种自相矛盾的菜单）。
        Command::CopyFileName => ctx.has_doc,
        Command::CopyFullPath => ctx.has_path,
        // **切片 D1**：右键菜单的「打开所在文件夹」要一个真实路径。
        Command::OpenContainingFolder => ctx.has_path,
        // **切片 D2**：只读文档下「剪切 / 粘贴」也禁用（它们会改字节）。
        Command::Paste => ctx.has_doc && !ctx.readonly,
        Command::SelectAll => ctx.has_doc,
        Command::Find | Command::Replace => ctx.has_doc,
        Command::AddNextOccurrence => ctx.has_doc,
        // 「跳过一处」只在真的选了点什么之后才有对象可跳。
        Command::SkipOccurrence => ctx.has_selection,
        Command::SelectAllOccurrences => ctx.has_doc,
        Command::AddCursorUp | Command::AddCursorDown => ctx.has_doc,
        Command::CollapseCursors => ctx.multi_cursor,
        // 下一处 / 上一处与四个搜索选项只在搜索条开着时才有意义。
        Command::FindNext | Command::FindPrev => ctx.search_open && ctx.search_has_query,
        Command::ToggleRange | Command::ToggleRegex | Command::ToggleCase | Command::ToggleWord => {
            ctx.search_open && ctx.has_doc
        }
        Command::ProjectSearch => ctx.has_workspace,
        Command::ToggleSidebar => true,
        Command::ToggleOutline => ctx.structure,
        Command::TogglePreview => ctx.markdown,
        // **切片 G3**：纯预览页与预览同一个可用性判据（`ctx.markdown` 在 app 侧
        // 的实际取值是「Markdown 或 HTML」）。已经在纯预览页里时永远可用（要能退出）。
        Command::TogglePurePreview => ctx.markdown || ctx.pure_preview,
        // **切片 H3**：minimap 对任何有文档的视图都可用（只读文档同样可看可拖）。
        Command::ToggleMinimap => ctx.has_doc,
        // **F1-5**：ctrl+alt+r 定位当前文件 —— 有文档就能用（树会自己打开）。
        Command::TreeRevealActive => ctx.has_doc,
        // **F3-3**：树右键的八项。
        // 打开 / 纯预览 / 复制 / 资源管理器：要有目标、且目标**不是目录**（Open 例外：
        // 目录也能「打开」，它的语义是展开/折叠）。
        Command::TreeOpen => ctx.tree_has_target,
        // **F4-1**：新建只要有工作区就有意义（没右键过就建在第一个根里）。
        Command::TreeNewFile | Command::TreeNewFolder => ctx.sidebar_open && ctx.has_workspace,
        // **F4-2**：重命名要有目标，且**根不能改名**（根是会话与监听的一部分）。
        Command::TreeRename => ctx.tree_has_target && !ctx.tree_target_is_root,
        // **F5-2**：删除同样要求有目标、且不是根。
        Command::TreeDelete => ctx.tree_has_target && !ctx.tree_target_is_root,
        Command::TreeOpenPurePreview | Command::TreeCopyPath | Command::TreeCopyRelativePath => {
            ctx.tree_has_target && !ctx.tree_target_is_dir
        }
        // 「在资源管理器里显示」对根也可用（根就是一个目录）。
        Command::TreeRevealInExplorer => ctx.tree_has_target,
        Command::TreeAddAsRoot => {
            ctx.tree_has_target && ctx.tree_target_is_dir && !ctx.tree_target_is_root
        }
        Command::TreeCollapseSubtree => {
            ctx.tree_has_target && ctx.tree_target_is_dir && ctx.tree_target_expanded
        }
        // 刷新作用于整棵树 —— 没有目标也能用。
        Command::TreeRefresh => ctx.sidebar_open,
        Command::ToggleWrap => ctx.has_doc,
        Command::NextTheme => true,
        // **缺陷修复**：设置页随时可以打开（它与当前文档无关 —— 页面里既没有
        // 「撤销」也没有「选区」，所以「没有文档时能不能改外观」的答案是能）。
        Command::OpenSettings
        | Command::OpenUserManual
        | Command::OpenKeyboardShortcuts
        | Command::About => true,
        Command::GotoLine => ctx.has_doc,
        Command::QuickOpen => ctx.has_workspace,
        Command::NextTab | Command::PrevTab => ctx.tab_count > 1,
        Command::DocStart | Command::DocEnd => ctx.has_doc,
        // ── 切片 D2：行操作。只读文档下一律禁用（原因见 `disabled_reason`）──
        Command::LineDuplicate
        | Command::LineDelete
        | Command::LineMoveUp
        | Command::LineMoveDown
        | Command::LineSort
        | Command::LineDedupe
        | Command::LineTrim
        | Command::LineUpper
        | Command::LineLower => ctx.has_doc && !ctx.readonly,
        Command::ToggleComment => ctx.has_doc && !ctx.readonly && ctx.comment,
        // ── 切片 D4：编码。具体保护（脏 / 只读 / 超限 / 目标非法）在执行时给原因 ──
        // **切片 D4**：「转换为…」要写盘 —— 只读文档下禁用（与其它编辑命令同一条
        // 规矩）；「重新解释为…」不写盘，只读文档上仍然可用。
        Command::ConvertToUtf8
        | Command::ConvertToUtf8Bom
        | Command::ConvertToUtf16Le
        | Command::ConvertToUtf16Be => ctx.has_doc && !ctx.readonly,
        Command::ReinterpretAsUtf8
        | Command::ReinterpretAsGb18030
        | Command::ReinterpretAsLatin1
        | Command::ReinterpretAsUtf16Le => ctx.has_doc,
        // ── 切片 E2：命名会话 ───────────────────────────────────────────
        // 保存 / 导出要有**能进会话的文件标签**；打开列表 / 导入不依赖当前窗口
        // （空窗口也能导入一份，但导入不会自动加载 —— 那要用户再点一次）。
        Command::SaveNamedSession | Command::ExportNamedSession => ctx.session_tabs > 0,
        Command::OpenNamedSession | Command::ImportNamedSession => true,
        // ── 切片 F1：标签管理 ───────────────────────────────────────────
        // 判据直接读「活动视图里这一侧的标签数」—— 与 `tabmanage::close_plan`
        // 的空集合判据同源，于是「菜单项灰着」与「按下去什么都不会关」不会分叉。
        Command::CloseOtherTabs => ctx.tabs_other > 0,
        Command::CloseTabsToLeft => ctx.tabs_to_left > 0,
        Command::CloseTabsToRight => ctx.tabs_to_right > 0,
        // 置顶要有一个标签；重开要有栈。
        Command::TogglePinTab => ctx.has_doc,
        Command::ReopenClosedTab => ctx.reopen_available > 0,
        // **切片 F2**：全屏 / 专注 / 缩放没有前置条件 —— 空窗口上全屏与缩放
        // 同样有意义（窗口级别 / 字号级别），禁用它们只会让菜单多三个「为什么灰」。
        Command::ToggleFullscreen
        | Command::ToggleFocus
        | Command::ZoomIn
        | Command::ZoomOut
        | Command::ZoomReset => true,
        // **切片 F3**：主题导入 / 导出不依赖文档 —— 空窗口同样可以导入一套配色
        // 再导出；文件对话框自己会处理取消与读失败。
        Command::ImportTheme | Command::ExportTheme => true,
        // **切片 F4**：打印与摘要都要一份**能读的文档**（打开失败 / 二进制档不算）。
        // 只读文档照常可打、可统计 —— 它们不写字节。
        Command::Print | Command::DocumentSummary => ctx.has_doc,
    }
}

/// **E15**：这条命令**为什么**不可用（可用时返回 `None`）。
///
/// 菜单里禁用项是灰的，但「为什么灰」只能靠猜。悬停时把这一句放进状态栏，
/// 用户就不用去翻文档。判据与 [`enabled`] 逐条同源 —— 改了一处必须改另一处，
/// 交叉断言 `every_disabled_command_has_a_reason` 守着。
pub fn disabled_reason(command: Command, ctx: &CommandContext) -> Option<&'static str> {
    if enabled(command, ctx) {
        return None;
    }
    Some(match command {
        Command::SaveEncodingUtf8
        | Command::SaveEncodingUtf8Bom
        | Command::SaveEncodingUtf16Le
        | Command::SaveEncodingUtf16Be
        | Command::SaveEolLf
        | Command::SaveEolCrlf
        | Command::SaveEolCr
        | Command::SaveFormatAuto
        | Command::Save
        | Command::SaveAs
        | Command::Reload => "没有可保存的文档",
        Command::AllowEdit => "已经允许编辑",
        Command::CloseTab | Command::NextTab | Command::PrevTab => "只有一个标签",
        Command::Undo => "没有可撤销的改动",
        Command::Redo => "没有可重做的改动",
        // **切片 D2**：只读文档下「剪切」也禁用（它会改字节）。
        Command::Cut => {
            if ctx.readonly {
                "只读文档：先解锁编辑（--edit 或 文件 > 允许编辑）"
            } else {
                "需要先选中文本"
            }
        }
        Command::Copy | Command::SkipOccurrence => "需要先选中文本",
        Command::Paste => {
            if ctx.readonly {
                "只读文档：先解锁编辑（--edit 或 文件 > 允许编辑）"
            } else {
                "当前没有可用的文档"
            }
        }
        Command::CollapseCursors => "只有一处光标",
        Command::FindNext | Command::FindPrev => "搜索条没开或查询为空",
        Command::ToggleRange
        | Command::ToggleRegex
        | Command::ToggleCase
        | Command::ToggleWord => "搜索条没开或没有文档",
        Command::ProjectSearch | Command::QuickOpen => "没有可搜索的工作区",
        Command::CycleProjectScope => "项目搜索没开（Ctrl+Shift+F 打开）",
        Command::ToggleOutline => "需要一份文本或代码文档",
        Command::TogglePreview => "只对 Markdown 文档可用",
        Command::TogglePurePreview => "只对 Markdown / HTML 文档可用",
        Command::CopyFileName => "没有当前文档",
        Command::CopyFullPath => "没有真实文件路径（无标题文档）",
        Command::OpenContainingFolder => "没有真实文件路径（无标题文档）",
        // **F3-3**：树右键八项的原因 —— 每一句都告诉用户「先做什么」。
        // **F4-1**：新建只在「树开着 + 有工作区」时可用。
        Command::TreeNewFile | Command::TreeNewFolder => "文件树没开（Ctrl+B 打开）",
        Command::TreeDelete | Command::TreeRename => {
            if !ctx.tree_has_target {
                "先在文件树里右键选一项"
            } else {
                "工作区根不能从树里重命名"
            }
        }
        Command::TreeOpen
        | Command::TreeOpenPurePreview
        | Command::TreeCopyPath
        | Command::TreeCopyRelativePath
        | Command::TreeRevealInExplorer
        | Command::TreeAddAsRoot
        | Command::TreeCollapseSubtree => {
            if !ctx.tree_has_target {
                "先在文件树里右键选一项"
            } else if ctx.tree_target_is_dir
                && matches!(
                    command,
                    Command::TreeOpenPurePreview
                        | Command::TreeCopyPath
                        | Command::TreeCopyRelativePath
                )
            {
                "这一项是目录（要文件才能复制路径 / 纯预览）"
            } else if matches!(command, Command::TreeAddAsRoot) && ctx.tree_target_is_root {
                "它已经是工作区根"
            } else if matches!(command, Command::TreeAddAsRoot) && !ctx.tree_target_is_dir {
                "只有目录能加工作区根"
            } else {
                "它没有展开的子树可折叠"
            }
        }
        // 刷新作用于整棵树：没有侧边栏就没什么可刷。
        Command::TreeRefresh => "文件树没开（Ctrl+B 打开）",
        // **切片 D2**：只读文档下**所有**编辑命令都走这一句（含剪切 / 粘贴）。
        Command::LineDuplicate
        | Command::LineDelete
        | Command::LineMoveUp
        | Command::LineMoveDown
        | Command::LineSort
        | Command::LineDedupe
        | Command::LineTrim
        | Command::LineUpper
        | Command::LineLower => "只读文档：先解锁编辑（--edit 或 文件 > 允许编辑）",
        Command::ToggleComment => {
            if !ctx.comment {
                "这个语言没有行注释前缀（HTML / CSS / Markdown / 纯文本）"
            } else {
                "只读文档：先解锁编辑（--edit 或 文件 > 允许编辑）"
            }
        }
        Command::ConvertToUtf8
        | Command::ConvertToUtf8Bom
        | Command::ConvertToUtf16Le
        | Command::ConvertToUtf16Be => {
            if ctx.readonly {
                "只读文档：转换要写盘，先解锁编辑（--edit 或 文件 > 允许编辑）"
            } else {
                "没有当前文档"
            }
        }
        Command::ReinterpretAsUtf8
        | Command::ReinterpretAsGb18030
        | Command::ReinterpretAsLatin1
        | Command::ReinterpretAsUtf16Le => "没有当前文档",
        // **切片 E2**：会话只收有路径的文件标签。
        Command::SaveNamedSession | Command::ExportNamedSession => {
            "没有可保存的文件标签（无标题标签不进会话）"
        }
        // **切片 F1**：三条批量关闭各自给出**这一侧**没有东西可关的原因
        // （与 `tabmanage::Scope::empty_reason` 同一句话，单测交叉断言）。
        Command::CloseOtherTabs => crate::tabmanage::Scope::Others.empty_reason(),
        Command::CloseTabsToLeft => crate::tabmanage::Scope::Left.empty_reason(),
        Command::CloseTabsToRight => crate::tabmanage::Scope::Right.empty_reason(),
        // **切片 F4**：打印 / 摘要没有文档时给同一句原因。
        Command::Print | Command::DocumentSummary => "没有可打印 / 可统计的文档",
        Command::TogglePinTab => "没有当前文档",
        Command::ReopenClosedTab => "没有最近关闭的标签（重开栈不跨会话）",
        _ => "当前没有可用的文档",
    })
}

/// 这条命令现在是不是勾选态（开关类命令才有）。
pub fn checked(command: Command, ctx: &CommandContext) -> bool {
    match command {
        Command::ToggleRange => ctx.only_selection,
        Command::ToggleRegex => ctx.regex,
        Command::ToggleCase => ctx.case_sensitive,
        Command::ToggleWord => ctx.whole_word,
        Command::ToggleSidebar => ctx.sidebar_open,
        Command::ToggleOutline => ctx.outline_open,
        Command::TogglePreview => ctx.preview_open,
        // **切片 G3**：纯预览页的勾选态读 `viewmode` 的镜像。
        Command::TogglePurePreview => ctx.pure_preview,
        Command::ToggleMinimap => ctx.minimap,        Command::ToggleWrap => ctx.wrap,
        // **F1-5**：定位不是开关 —— 勾选态恒 `false`（它不会「保持打开」）。
        Command::TreeRevealActive => false,
        Command::AllowEdit => ctx.edit_allowed,
        // **切片 F1**：置顶是一个开关（勾选态 = 已置顶）。
        Command::TogglePinTab => ctx.tab_pinned,
        // **切片 F2**：全屏 / 专注是窗口级开关。
        Command::ToggleFullscreen => ctx.fullscreen,
        Command::ToggleFocus => ctx.focus_mode,
        _ => false,
    }
}

/// 命令要投给主线程的动作。**顺序有意义**（逐条投邮箱、逐条执行）。
impl Command {
    /// 这个命令对应的 `ScrollOp` 序列。
    ///
    /// # 为什么返回 `Vec` 而不是单个 `ScrollOp`
    ///
    /// 现在每一条都只有 1 个动作，但接口先按「可以有多个」定：将来「保存并关闭」
    /// 这类命令天然是两件事。让调用方（`app::dispatch`）现在就写成循环，
    /// 以后加一条复合命令不必改 **3** 处调用点。
    pub fn ops(self) -> Vec<ScrollOp> {
        match self {
            Command::SaveEncodingUtf8 => vec![ScrollOp::SetSaveFormat(
                crate::save_format::SaveFormat {
                    encoding: Some(projectdocs_text::Encoding::Utf8),
                    eol: None,
                },
            )],
            Command::SaveEncodingUtf8Bom => vec![ScrollOp::SetSaveFormat(
                crate::save_format::SaveFormat {
                    encoding: Some(projectdocs_text::Encoding::Utf8Bom),
                    eol: None,
                },
            )],
            Command::SaveEncodingUtf16Le => vec![ScrollOp::SetSaveFormat(
                crate::save_format::SaveFormat {
                    encoding: Some(projectdocs_text::Encoding::Utf16Le),
                    eol: None,
                },
            )],
            Command::SaveEncodingUtf16Be => vec![ScrollOp::SetSaveFormat(
                crate::save_format::SaveFormat {
                    encoding: Some(projectdocs_text::Encoding::Utf16Be),
                    eol: None,
                },
            )],
            Command::SaveEolLf => vec![ScrollOp::SetSaveFormat(
                crate::save_format::SaveFormat {
                    encoding: None,
                    eol: Some(projectdocs_text::eol::Basic::Lf),
                },
            )],
            Command::SaveEolCrlf => vec![ScrollOp::SetSaveFormat(
                crate::save_format::SaveFormat {
                    encoding: None,
                    eol: Some(projectdocs_text::eol::Basic::Crlf),
                },
            )],
            Command::SaveEolCr => vec![ScrollOp::SetSaveFormat(
                crate::save_format::SaveFormat {
                    encoding: None,
                    eol: Some(projectdocs_text::eol::Basic::Cr),
                },
            )],
            Command::SaveFormatAuto => {
                vec![ScrollOp::SetSaveFormat(crate::save_format::SaveFormat::default())]
            }
            Command::New => vec![ScrollOp::NewFile],
            Command::Open => vec![ScrollOp::OpenFile],
            Command::OpenWorkspace => vec![ScrollOp::OpenWorkspace],
            // **切片 E1**：多根入口与项目搜索范围切换。
            Command::AddWorkspaceRoot => vec![ScrollOp::AddWorkspaceRoot],
            Command::CycleProjectScope => vec![ScrollOp::ProjectCycleScope],
            Command::AllowEdit => vec![ScrollOp::AllowEdit],
            Command::Save => vec![ScrollOp::Save],
            Command::SaveAs => vec![ScrollOp::SaveAs],
            Command::Reload => vec![ScrollOp::Reload],
            Command::CloseTab => vec![ScrollOp::CloseTab],
            // 关窗口走**已有的** `RequestClose`（未保存确认链），不新开退出路径。
            Command::Quit => vec![ScrollOp::RequestClose],
            Command::Undo => vec![ScrollOp::Edit(EditKey::Undo)],
            Command::Redo => vec![ScrollOp::Edit(EditKey::Redo)],
            Command::Cut => vec![ScrollOp::Edit(EditKey::Cut)],
            Command::Copy => vec![ScrollOp::Edit(EditKey::Copy)],
            Command::CopyFileName => vec![ScrollOp::CopyFileName],
            Command::CopyFullPath => vec![ScrollOp::CopyFullPath],
            // **F3-3**：八项都投同一个变体（参数是纯数据）。
            Command::TreeOpen => vec![ScrollOp::TreeContext(TreeContextAction::Open)],
            // **F4-1**：新建两项（参数是 is_dir）。
            Command::TreeNewFile => vec![ScrollOp::TreeNewEntry { is_dir: false }],
            Command::TreeNewFolder => vec![ScrollOp::TreeNewEntry { is_dir: true }],
            // **F4-2**：重命名。
            Command::TreeRename => vec![ScrollOp::TreeRename],
            // **F5-2**：删除（面板里的这一条 = 进回收站；永久删除只在 Shift+Delete 上）。
            Command::TreeDelete => vec![ScrollOp::TreeDelete { permanent: false }],
            Command::TreeOpenPurePreview => {
                vec![ScrollOp::TreeContext(TreeContextAction::OpenPurePreview)]
            }
            Command::TreeCopyPath => vec![ScrollOp::TreeContext(TreeContextAction::CopyPath)],
            Command::TreeCopyRelativePath => {
                vec![ScrollOp::TreeContext(TreeContextAction::CopyRelativePath)]
            }
            Command::TreeRevealInExplorer => {
                vec![ScrollOp::TreeContext(TreeContextAction::RevealInExplorer)]
            }
            Command::TreeAddAsRoot => vec![ScrollOp::TreeContext(TreeContextAction::AddAsRoot)],
            Command::TreeCollapseSubtree => {
                vec![ScrollOp::TreeContext(TreeContextAction::CollapseSubtree)]
            }
            Command::TreeRefresh => vec![ScrollOp::TreeContext(TreeContextAction::Refresh)],
            Command::Paste => vec![ScrollOp::Edit(EditKey::Paste)],
            Command::SelectAll => vec![ScrollOp::Edit(EditKey::SelectAll)],
            Command::Find => vec![ScrollOp::OpenSearch { replace: false }],
            Command::Replace => vec![ScrollOp::OpenSearch { replace: true }],
            Command::AddNextOccurrence => vec![ScrollOp::Edit(EditKey::AddNextOccurrence)],
            Command::SkipOccurrence => vec![ScrollOp::Edit(EditKey::SkipNextOccurrence)],
            Command::SelectAllOccurrences => vec![ScrollOp::Edit(EditKey::SelectAllOccurrences)],
            Command::AddCursorUp => vec![ScrollOp::Edit(EditKey::AddCursorUp)],
            Command::AddCursorDown => vec![ScrollOp::Edit(EditKey::AddCursorDown)],
            // `Esc` 在 `run_op` 里会先收额外光标，再取消保存 —— 与键盘同一个动作。
            Command::CollapseCursors => vec![ScrollOp::Escape],
            Command::FindNext => vec![ScrollOp::Search(crate::search_panel::Action::Next)],
            Command::FindPrev => vec![ScrollOp::Search(crate::search_panel::Action::Previous)],
            Command::ToggleRange => vec![ScrollOp::Search(crate::search_panel::Action::ToggleSelection)],
            Command::ToggleRegex => vec![ScrollOp::Search(crate::search_panel::Action::ToggleRegex)],
            Command::ToggleCase => vec![ScrollOp::Search(crate::search_panel::Action::ToggleCase)],
            Command::ToggleWord => vec![ScrollOp::Search(crate::search_panel::Action::ToggleWord)],
            Command::ProjectSearch => vec![ScrollOp::OpenResults],
            Command::ToggleSidebar => vec![ScrollOp::ToggleSidebar],
            // 两个 `Open*` 本身就是**开关**（开着再按一次 = 关），与 `Ctrl+Shift+O/V` 同源。
            Command::ToggleOutline => vec![ScrollOp::OpenOutline],
            Command::TogglePreview => vec![ScrollOp::OpenPreview],
            // **切片 G3**：纯预览页（进入 / 退出是同一个动作）。
            Command::TogglePurePreview => vec![ScrollOp::TogglePurePreview],
            Command::ToggleMinimap => vec![ScrollOp::ToggleMinimap],
            // **F1-5**：定位不是开关，永远是同一个动作。
            Command::TreeRevealActive => vec![ScrollOp::TreeRevealActive],
            Command::ToggleWrap => vec![ScrollOp::ToggleWrap],
            Command::NextTheme => vec![ScrollOp::NextTheme],
            // **缺陷修复**：设置页的唯一打开动作（`WM_KEYDOWN` 的 `Ctrl+,` 也走它）。
            Command::OpenSettings => vec![ScrollOp::OpenSettings],
            Command::OpenUserManual => vec![ScrollOp::OpenUserManual],
            Command::OpenKeyboardShortcuts => vec![ScrollOp::OpenKeyboardShortcuts],
            Command::About => vec![ScrollOp::About],
            Command::GotoLine => vec![ScrollOp::OpenPrompt],
            Command::QuickOpen => vec![ScrollOp::OpenQuick],
            Command::NextTab => vec![ScrollOp::CycleTab { forward: true }],
            Command::PrevTab => vec![ScrollOp::CycleTab { forward: false }],
            Command::DocStart => vec![ScrollOp::Edit(EditKey::Move(Motion::DocStart, Select::Move))],
            Command::DocEnd => vec![ScrollOp::Edit(EditKey::Move(Motion::DocEnd, Select::Move))],
            // ── 切片 D2：行操作（全部走唯一写路径 `EditKey::LineOp`）──
            Command::LineDuplicate => vec![ScrollOp::Edit(EditKey::LineOp(
                crate::lineops::LineOp::Duplicate,
            ))],
            Command::LineDelete => vec![ScrollOp::Edit(EditKey::LineOp(
                crate::lineops::LineOp::Delete,
            ))],
            Command::LineMoveUp => vec![ScrollOp::Edit(EditKey::LineOp(
                crate::lineops::LineOp::MoveUp,
            ))],
            Command::LineMoveDown => vec![ScrollOp::Edit(EditKey::LineOp(
                crate::lineops::LineOp::MoveDown,
            ))],
            Command::LineSort => vec![ScrollOp::Edit(EditKey::LineOp(crate::lineops::LineOp::Sort))],
            Command::LineDedupe => {
                vec![ScrollOp::Edit(EditKey::LineOp(crate::lineops::LineOp::Dedupe))]
            }
            Command::LineTrim => vec![ScrollOp::Edit(EditKey::LineOp(crate::lineops::LineOp::Trim))],
            Command::LineUpper => {
                vec![ScrollOp::Edit(EditKey::LineOp(crate::lineops::LineOp::Upper))]
            }
            Command::LineLower => {
                vec![ScrollOp::Edit(EditKey::LineOp(crate::lineops::LineOp::Lower))]
            }
            Command::ToggleComment => vec![ScrollOp::Edit(EditKey::LineOp(
                crate::lineops::LineOp::ToggleComment,
            ))],
            Command::OpenContainingFolder => vec![ScrollOp::OpenContainingFolder],
            // ── 切片 D4：编码（预览 → 确认 → 执行同一个 `EncodingOp`）──
            Command::ConvertToUtf8 => {
                vec![ScrollOp::EncodingOp(crate::encoding_ops::Op::Convert(
                    projectdocs_text::Encoding::Utf8,
                ))]
            }
            Command::ConvertToUtf8Bom => {
                vec![ScrollOp::EncodingOp(crate::encoding_ops::Op::Convert(
                    projectdocs_text::Encoding::Utf8Bom,
                ))]
            }
            Command::ConvertToUtf16Le => {
                vec![ScrollOp::EncodingOp(crate::encoding_ops::Op::Convert(
                    projectdocs_text::Encoding::Utf16Le,
                ))]
            }
            Command::ConvertToUtf16Be => {
                vec![ScrollOp::EncodingOp(crate::encoding_ops::Op::Convert(
                    projectdocs_text::Encoding::Utf16Be,
                ))]
            }
            Command::ReinterpretAsUtf8 => {
                vec![ScrollOp::EncodingOp(crate::encoding_ops::Op::Reinterpret(
                    projectdocs_text::Encoding::Utf8,
                ))]
            }
            Command::ReinterpretAsGb18030 => {
                vec![ScrollOp::EncodingOp(crate::encoding_ops::Op::Reinterpret(
                    projectdocs_text::Encoding::Gb18030,
                ))]
            }
            Command::ReinterpretAsLatin1 => {
                vec![ScrollOp::EncodingOp(crate::encoding_ops::Op::Reinterpret(
                    projectdocs_text::Encoding::Latin1,
                ))]
            }
            Command::ReinterpretAsUtf16Le => {
                vec![ScrollOp::EncodingOp(crate::encoding_ops::Op::Reinterpret(
                    projectdocs_text::Encoding::Utf16Le,
                ))]
            }
            // ── 切片 E2：命名会话（菜单 / 命令面板同一条动作路径）──
            Command::SaveNamedSession => vec![ScrollOp::NamedSessionSavePrompt],
            Command::OpenNamedSession => vec![ScrollOp::NamedSessionOpenList],
            Command::ExportNamedSession => vec![ScrollOp::NamedSessionExport],
            Command::ImportNamedSession => vec![ScrollOp::NamedSessionImport],
            // ── 切片 F1：标签管理 ───────────────────────────────────
            //
            // 三条批量关闭要带上**是哪一个 scope**：`ScrollOp` 只带一个枚举，
            // 具体关哪些标签由 `app::start_scoped_close` 按活动视图现算 ——
            // 「哪些标签属于这个视图」是窗口状态，不在本模块手里。
            Command::CloseOtherTabs => vec![ScrollOp::CloseScoped(crate::tabmanage::Scope::Others)],
            Command::CloseTabsToLeft => vec![ScrollOp::CloseScoped(crate::tabmanage::Scope::Left)],
            Command::CloseTabsToRight => vec![ScrollOp::CloseScoped(crate::tabmanage::Scope::Right)],
            Command::TogglePinTab => vec![ScrollOp::TogglePinTab],
            Command::ReopenClosedTab => vec![ScrollOp::ReopenClosed],
            // ── 切片 F2：缩放 / 全屏 / 专注 ─────────────────────────────
            Command::ToggleFullscreen => vec![ScrollOp::ToggleFullscreen],
            Command::ToggleFocus => vec![ScrollOp::ToggleFocus],
            Command::ZoomIn => vec![ScrollOp::ZoomStep(1)],
            Command::ZoomOut => vec![ScrollOp::ZoomStep(-1)],
            Command::ZoomReset => vec![ScrollOp::ZoomReset],
            // ── 切片 F3：主题导入 / 导出 ───────────────────────────────
            Command::ImportTheme => vec![ScrollOp::ImportTheme],
            Command::ExportTheme => vec![ScrollOp::ExportTheme],
            // ── 切片 F4：打印 / 文件摘要 ───────────────────────────────
            Command::Print => vec![ScrollOp::Print],
            Command::DocumentSummary => vec![ScrollOp::DocumentSummary],
        }
    }
}

/// **显式的例外清单**：这些键存在，但菜单里没有同名独立项。
///
/// 断言 2（`key_ops` 能产出的每个命令都必须在 `table()` 里有行）允许这些例外，
/// 但每一条都必须给出理由，并且 FEATURES 的快捷键表里也列着它 —— 三处一致
/// （`crate::conformance` 的文档测试会读 FEATURES）。
#[cfg_attr(not(test), allow(dead_code))]
pub const MENU_LESS_KEYS: &[(&str, &str)] = &[
    (
        "Ctrl+1…9",
        "位置性快捷键（第 N 个标签）；菜单里对应「转到 → 下一个 / 上一个标签」，\
         而标签列表本来就在标题行的溢出钮里",
    ),
    (
        "Shift+Alt+1/9/0、Ctrl+Shift+[/]",
        "大纲 / 符号面板的整折、整展与当前层；属于侧栏上下文，六张主菜单里没有这一族",
    ),
    (
        "Ctrl+↑ / Ctrl+↓",
        "视口首行 / 末行，是导航而不是有名动作；与 Ctrl+Home/End（跳文档首末）不同",
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> CommandContext {
        CommandContext {
            has_doc: true,
            tab_count: 3,
            has_workspace: true,
            markdown: true,
            structure: true,
            ..CommandContext::default()
        }
    }

    /// **切片 D1 / D2（review 修正）**：无路径时「复制完整路径」与「打开所在文件夹」
    /// 用**同一条**判据（`has_path`），并给同一句原因 —— 否则菜单里会出现
    /// 「复制路径可点、打开文件夹不可点」这种自相矛盾。
    #[test]
    fn copy_full_path_and_open_folder_share_the_same_path_requirement() {
        let mut c = ctx();
        c.has_doc = true;
        c.has_path = true;
        assert!(enabled(Command::CopyFullPath, &c));
        assert!(enabled(Command::OpenContainingFolder, &c));
        assert!(disabled_reason(Command::CopyFullPath, &c).is_none());

        let mut c = ctx();
        c.has_doc = true;
        c.has_path = false; // 无标题缓冲
        assert!(!enabled(Command::CopyFullPath, &c), "没有路径就不能复制完整路径");
        assert!(!enabled(Command::OpenContainingFolder, &c));
        assert_eq!(
            disabled_reason(Command::CopyFullPath, &c),
            disabled_reason(Command::OpenContainingFolder, &c),
            "两条命令禁用时必须给同一句原因"
        );
        assert!(disabled_reason(Command::CopyFullPath, &c)
            .unwrap_or_default()
            .contains("路径"));
        // 「复制文件名」只要有一份文档就成立（它从来不需要路径）。
        assert!(enabled(Command::CopyFileName, &c));
    }

    /// **切片 D4（review 修正）**：「转换为…」要写盘 —— 只读文档下禁用并说明；
    /// 「重新解释为…」不写盘，只读文档上仍然可用。
    #[test]
    fn converting_needs_a_writable_document_but_reinterpreting_does_not() {
        let mut c = ctx();
        c.readonly = true;
        for command in [
            Command::ConvertToUtf8,
            Command::ConvertToUtf8Bom,
            Command::ConvertToUtf16Le,
            Command::ConvertToUtf16Be,
        ] {
            assert!(!enabled(command, &c), "{command:?} 在只读文档上必须禁用");
            let reason = disabled_reason(command, &c).unwrap_or_default();
            assert!(reason.contains("只读"), "{command:?} 的原因：{reason}");
            assert!(reason.contains("写盘"), "{command:?} 要说明为什么：{reason}");
        }
        for command in [
            Command::ReinterpretAsUtf8,
            Command::ReinterpretAsGb18030,
            Command::ReinterpretAsLatin1,
            Command::ReinterpretAsUtf16Le,
        ] {
            assert!(enabled(command, &c), "{command:?} 只换解码器，只读文档上也可用");
        }
        // 可写文档上八条全可用。
        let c = ctx();
        for command in [Command::ConvertToUtf8, Command::ReinterpretAsLatin1] {
            assert!(enabled(command, &c));
            assert!(disabled_reason(command, &c).is_none());
        }
        // 没有文档时全都禁用。
        let mut c = ctx();
        c.has_doc = false;
        assert!(!enabled(Command::ConvertToUtf8, &c));
        assert!(!enabled(Command::ReinterpretAsLatin1, &c));
    }

    #[test]
    fn every_command_has_exactly_one_row_and_at_least_one_op() {
        // 加一个命令而忘了给表 / `ops()` 时，这里会红。
        // **切片 F2**：82 → 87（全屏 / 专注 / 放大 / 缩小 / 重置）。
        // **切片 F3**：87 → 89（导入主题 / 导出当前主题）。
        // **切片 F4**：89 → 91（打印 / 文件摘要）。
        // **切片 G3**：91 → 92（纯预览页）。
        // **F1-5**：92 → 93（在文件树中定位）。
        // **F3-3**：94 → 102（树右键八项）。
        assert_eq!(TABLE.len(), 109);
        let mut seen = Vec::new();
        for m in table() {
            assert!(
                seen.iter().all(|c| *c != m.command),
                "{:?} 在表里出现了两次",
                m.command
            );
            seen.push(m.command);
            assert!(!m.label.is_empty(), "{:?} 没有显示文字", m.command);
            assert!(
                !m.command.ops().is_empty(),
                "{:?} 点下去什么都不做",
                m.command
            );
        }
    }

    #[test]
    fn the_displayed_accel_is_the_real_key_chord() {
        // 交叉断言 3（FR-8.5）：显示的加速键必须由真实键位生成。
        // 手写两处（`accel` 与 `key`）是必要的 —— 这条断言把「两处分叉」变成红色。
        for m in table() {
            if let Some(key) = m.key {
                assert_eq!(
                    m.accel,
                    key.accel(),
                    "{:?} 的显示文字与真实键位不一致",
                    m.command
                );
            } else {
                // 没有 `key` 的只剩两类：退出（系统 Alt+F4）与……
                match m.command {
                    Command::Quit => assert_eq!(m.accel, "Alt+F4"),
                    Command::CopyFileName
                    | Command::CopyFullPath
                    | Command::OpenWorkspace
                    | Command::AddWorkspaceRoot
                    | Command::CycleProjectScope
                    | Command::AllowEdit
                    | Command::OpenContainingFolder
                    | Command::LineSort
                    | Command::LineDedupe
                    | Command::LineTrim
                    | Command::LineUpper
                    | Command::LineLower
                    | Command::ConvertToUtf8
                    | Command::ConvertToUtf8Bom
                    | Command::ConvertToUtf16Le
                    | Command::ConvertToUtf16Be
                    | Command::ReinterpretAsUtf8
                    | Command::ReinterpretAsGb18030
                    | Command::ReinterpretAsLatin1
                    | Command::ReinterpretAsUtf16Le
                    | Command::SaveNamedSession
                    | Command::OpenNamedSession
                    | Command::ExportNamedSession
                    | Command::ImportNamedSession
                    // **切片 F1**：三向批量关闭与置顶刻意没有键位（见各自的
                    // `CommandMeta` 注释：它们要么需要「针对哪一个标签」，
                    // 要么是会把标签栏重排一次的决定）。
                    | Command::CloseOtherTabs
                    | Command::CloseTabsToLeft
                    | Command::CloseTabsToRight
                    | Command::TogglePinTab
                    // **切片 F3**：两条主题文件命令都弹系统对话框，刻意不占键位。
                    | Command::ImportTheme
                    | Command::ExportTheme
                    | Command::OpenKeyboardShortcuts
                    | Command::About
                    // **F3-3**：树右键八项刻意不占全局键位 —— 它们作用于**右键目标**，
                    // 给一个全局键就要回答「没有目标时按了会怎样」，而答案只能是一句
                    // 状态栏抱怨。命令面板照样能用（那里总有一个目标）。
                    | Command::TreeOpen
                    | Command::TreeOpenPurePreview
                    | Command::TreeNewFile
                    | Command::TreeNewFolder
                    | Command::TreeRename
                    | Command::TreeDelete
                    | Command::TreeCopyPath
                    | Command::TreeCopyRelativePath
                    | Command::TreeRevealInExplorer
                    | Command::TreeAddAsRoot
                    | Command::TreeCollapseSubtree
                    | Command::TreeRefresh => {
                        assert!(m.accel.is_empty(), "{:?} 不该有显示加速键", m.command)
                    }
                    Command::SaveEncodingUtf8
                    | Command::SaveEncodingUtf8Bom
                    | Command::SaveEncodingUtf16Le
                    | Command::SaveEncodingUtf16Be
                    | Command::SaveEolLf
                    | Command::SaveEolCrlf
                    | Command::SaveEolCr
                    | Command::SaveFormatAuto => {
                        assert!(m.accel.is_empty(), "{:?} 不该有显示加速键", m.command)
                    }
                    _ => panic!("{:?} 没有 key 也没有豁免", m.command),
                }
            }
        }
    }

    #[test]
    fn every_disabled_command_has_a_reason() {
        // **E15**：禁用项必须给得出原因；可用项必须是 `None`。
        // 两个极端上下文：空上下文（什么都没有）与全开上下文。
        let empty = CommandContext {
            has_doc: false,
            can_undo: false,
            can_redo: false,
            has_selection: false,
            multi_cursor: false,
            search_open: false,
            search_has_query: false,
            only_selection: false,
            regex: false,
            case_sensitive: false,
            whole_word: false,
            has_workspace: false,
            sidebar_open: false,
            outline_open: false,
            preview_open: false,
            markdown: false,
            wrap: false,
            tab_count: 1,
            ..CommandContext::default()
        };
        for m in table() {
            match disabled_reason(m.command, &empty) {
                Some(reason) => assert!(!reason.is_empty(), "{:?} 原因为空", m.command),
                None => assert!(enabled(m.command, &empty), "{:?} 说可用却判不可用", m.command),
            }
        }
    }

    #[test]
    fn every_command_is_in_the_table_exactly_once() {
        // 用 ops() 的 match 穷举保证「变体 → 动作」不会漏；这里再保证
        // 「变体 → 元数据」也不会漏（上面按表遍历，这里按已知集合）。
        let all = [
            Command::SaveEncodingUtf8,
            Command::SaveEncodingUtf8Bom,
            Command::SaveEncodingUtf16Le,
            Command::SaveEncodingUtf16Be,
            Command::SaveEolLf,
            Command::SaveEolCrlf,
            Command::SaveEolCr,
            Command::SaveFormatAuto,
            Command::New,
            Command::Open,
            Command::OpenWorkspace,
            Command::AddWorkspaceRoot,
            Command::CycleProjectScope,
            Command::AllowEdit,
            Command::Save, Command::SaveAs, Command::Reload, Command::CloseTab,
            Command::Quit, Command::Undo, Command::Redo, Command::Cut, Command::Copy,
            Command::CopyFileName, Command::CopyFullPath,
            Command::Paste, Command::SelectAll, Command::Find, Command::Replace,
            Command::AddNextOccurrence, Command::SkipOccurrence, Command::SelectAllOccurrences,
            Command::AddCursorUp, Command::AddCursorDown, Command::CollapseCursors,
            Command::FindNext, Command::FindPrev, Command::ToggleRange, Command::ToggleRegex,
            Command::ToggleCase, Command::ToggleWord, Command::ProjectSearch,
            Command::ToggleSidebar, Command::ToggleOutline, Command::TogglePreview,
            Command::TogglePurePreview,
            Command::ToggleMinimap,
            Command::TreeRevealActive,
            Command::TreeOpen,
            Command::TreeOpenPurePreview,
            Command::TreeNewFile,
            Command::TreeNewFolder,
            Command::TreeRename,
            Command::TreeDelete,
            Command::TreeCopyPath,
            Command::TreeCopyRelativePath,
            Command::TreeRevealInExplorer,
            Command::TreeAddAsRoot,
            Command::TreeCollapseSubtree,
            Command::TreeRefresh,
            Command::ToggleWrap, Command::NextTheme, Command::GotoLine, Command::QuickOpen,
            Command::NextTab, Command::PrevTab, Command::DocStart, Command::DocEnd,
            Command::LineDuplicate, Command::LineDelete, Command::LineMoveUp,
            Command::LineMoveDown, Command::LineSort, Command::LineDedupe, Command::LineTrim,
            Command::LineUpper, Command::LineLower, Command::ToggleComment,
            Command::OpenContainingFolder,
            Command::ConvertToUtf8, Command::ConvertToUtf8Bom, Command::ConvertToUtf16Le,
            Command::ConvertToUtf16Be, Command::ReinterpretAsUtf8, Command::ReinterpretAsGb18030,
            Command::ReinterpretAsLatin1, Command::ReinterpretAsUtf16Le,
            Command::SaveNamedSession, Command::OpenNamedSession,
            Command::ExportNamedSession, Command::ImportNamedSession,
            // **切片 F1**：标签管理五条。
            Command::CloseOtherTabs, Command::CloseTabsToLeft, Command::CloseTabsToRight,
            Command::TogglePinTab, Command::ReopenClosedTab,
            // **切片 F2**：缩放 / 全屏 / 专注五条。
            Command::ToggleFullscreen, Command::ToggleFocus, Command::ZoomIn,
            Command::ZoomOut, Command::ZoomReset,
            // **切片 F3**：主题导入 / 导出两条。
            Command::ImportTheme, Command::ExportTheme,
            // **切片 F4**：打印 / 文件摘要两条。
            Command::Print, Command::DocumentSummary,
            // **缺陷修复**：设置页的菜单 / 命令面板入口。
            Command::OpenSettings,
            Command::OpenUserManual, Command::OpenKeyboardShortcuts, Command::About,
        ];
        assert_eq!(all.len(), TABLE.len());
        for c in all {
            let _ = meta(c);
        }
    }

    #[test]
    fn visibility_follows_the_context() {
        let mut c = CommandContext::default();
        assert!(!enabled(Command::Save, &c), "没有文档时不能保存");
        assert!(!enabled(Command::CloseTab, &c), "只有一个标签时不能关标签");
        assert!(enabled(Command::Quit, &c), "退出永远可用");
        assert!(!enabled(Command::Undo, &c));
        c.has_doc = true;
        c.structure = true;
        c.tab_count = 2;
        c.can_undo = true;
        c.has_selection = true;
        c.multi_cursor = true;
        c.search_open = true;
        c.search_has_query = true;
        c.session_tabs = 2;
        assert!(enabled(Command::Save, &c));
        assert!(enabled(Command::SaveNamedSession, &c), "有两个文件标签就能命名保存");
        assert!(enabled(Command::OpenNamedSession, &c), "列表永远可打开");
        assert!(enabled(Command::CloseTab, &c));
        assert!(enabled(Command::Undo, &c));
        assert!(enabled(Command::Cut, &c));
        assert!(enabled(Command::CollapseCursors, &c));
        assert!(enabled(Command::FindNext, &c));
        assert!(enabled(Command::ToggleRegex, &c));
        // Markdown 关掉 → 预览不可用；符号大纲对代码文档仍然可用。
        c.markdown = false;
        assert!(enabled(Command::ToggleOutline, &c), "代码文档也有符号大纲");
        assert!(!enabled(Command::TogglePreview, &c));
        c.structure = false;
        assert!(!enabled(Command::ToggleOutline, &c));
        assert!(enabled(Command::ToggleSidebar, &c));
    }

    #[test]
    fn checked_reads_the_same_fields_as_the_keys() {
        let mut c = ctx();
        c.wrap = true;
        c.regex = true;
        c.only_selection = true;
        c.case_sensitive = true;
        c.whole_word = true;
        c.sidebar_open = true;
        c.outline_open = true;
        c.preview_open = true;
        c.edit_allowed = true;
        for (cmd, want) in [
            (Command::ToggleWrap, true),
            (Command::ToggleRegex, true),
            (Command::ToggleRange, true),
            (Command::ToggleCase, true),
            (Command::ToggleWord, true),
            (Command::ToggleSidebar, true),
            (Command::ToggleOutline, true),
            (Command::TogglePreview, true),
            (Command::AllowEdit, true),
            (Command::Save, false),
        ] {
            assert_eq!(checked(cmd, &c), want, "{cmd:?}");
        }
    }

    #[test]
    fn the_in_search_only_set_is_exactly_the_alt_keys_and_f3() {
        // `F3` / `Shift+F3` 的语义是「搜索条的下一处 / 上一处」；正文模式下
        // `key_ops` 不产出它们（没有搜索就没有「下一处」可去）。
        let got: Vec<&str> = table()
            .iter()
            .filter(|m| m.in_search_only)
            .map(|m| m.accel)
            .collect();
        assert_eq!(
            got,
            ["F3", "Shift+F3", "Alt+R", "Alt+E", "Alt+C", "Alt+W"]
        );
    }

    #[test]
    fn menu_less_keys_are_few_and_explained() {
        // 例外清单必须**短且有理由**：13 个数字键压成一条，三条键族共三行。
        assert_eq!(MENU_LESS_KEYS.len(), 3);
        for (keys, why) in MENU_LESS_KEYS {
            assert!(!keys.is_empty() && !why.is_empty());
        }
    }

    /// **切片 F4**：打印 / 摘要要有文档、只读文档同样可用、键位与文案固定。
    /// **F3-3**：树右键八项的可用态 —— 文件 / 目录 / 根 / 无目标四种情形各不同。
    #[test]
    fn tree_commands_follow_the_right_click_target() {
        let mut c = ctx();
        c.sidebar_open = true;
        // 无目标：只有「刷新」可用，其余都在状态栏说「先右键选一项」。
        for command in [
            Command::TreeOpen,
            Command::TreeOpenPurePreview,
            Command::TreeCopyPath,
            Command::TreeCopyRelativePath,
            Command::TreeRevealInExplorer,
            Command::TreeAddAsRoot,
            Command::TreeCollapseSubtree,
        ] {
            assert!(!enabled(command, &c), "{command:?} 没目标时该禁用");
            assert_eq!(disabled_reason(command, &c), Some("先在文件树里右键选一项"));
        }
        // **F4-1**：新建两项**不需要**右键目标（没目标就建在第一个根里）——
        // 它们与只读动作族的可用态刻意不同，所以在循环外面单独断言。
        assert!(enabled(Command::TreeNewFile, &c));
        assert!(enabled(Command::TreeNewFolder, &c));
        assert!(enabled(Command::TreeRefresh, &c), "刷新作用于整棵树");
        c.sidebar_open = false;
        assert!(!enabled(Command::TreeRefresh, &c));

        // 文件目标：打开 / 纯预览 / 两种复制 / 资源管理器都可用；加根与折叠不可用。
        let mut file = ctx();
        file.sidebar_open = true;
        file.tree_has_target = true;
        assert!(enabled(Command::TreeOpen, &file));
        assert!(enabled(Command::TreeOpenPurePreview, &file));
        assert!(enabled(Command::TreeCopyPath, &file));
        assert!(enabled(Command::TreeCopyRelativePath, &file));
        assert!(enabled(Command::TreeRevealInExplorer, &file));
        assert!(!enabled(Command::TreeAddAsRoot, &file));
        assert!(!enabled(Command::TreeCollapseSubtree, &file));

        // 目录目标（不是根、已展开）：加根与折叠可用，复制路径 / 纯预览不可用。
        let mut dir = file;
        dir.tree_target_is_dir = true;
        dir.tree_target_expanded = true;
        assert!(enabled(Command::TreeOpen, &dir), "目录的「打开」= 展开/折叠");
        assert!(!enabled(Command::TreeCopyPath, &dir));
        assert!(!enabled(Command::TreeOpenPurePreview, &dir));
        assert!(enabled(Command::TreeAddAsRoot, &dir));
        assert!(enabled(Command::TreeCollapseSubtree, &dir));

        // 根：不能再「加为根」。
        let mut root = dir;
        root.tree_target_is_root = true;
        assert!(!enabled(Command::TreeAddAsRoot, &root));
        assert_eq!(disabled_reason(Command::TreeAddAsRoot, &root), Some("它已经是工作区根"));
    }

    #[test]
    fn print_and_summary_are_available_whenever_a_document_is() {
        let mut c = ctx();
        c.has_doc = true;
        c.readonly = true;
        assert!(enabled(Command::Print, &c), "只读文档也能打印");
        assert!(enabled(Command::DocumentSummary, &c), "只读文档也能统计");
        assert_eq!(meta(Command::Print).label, "打印…");
        assert_eq!(meta(Command::Print).accel, "Ctrl+Alt+P");
        assert_eq!(meta(Command::DocumentSummary).accel, "Ctrl+Alt+I");
        assert_eq!(
            Command::Print.ops(),
            vec![crate::app::ScrollOp::Print]
        );
        assert_eq!(
            Command::DocumentSummary.ops(),
            vec![crate::app::ScrollOp::DocumentSummary]
        );
        // 没有文档 → 两条都禁用，并给同一句原因。
        c.has_doc = false;
        assert!(!enabled(Command::Print, &c));
        assert!(!enabled(Command::DocumentSummary, &c));
        assert_eq!(
            disabled_reason(Command::Print, &c),
            disabled_reason(Command::DocumentSummary, &c)
        );
        assert!(disabled_reason(Command::Print, &c).is_some());
    }

    #[test]
    fn accel_formatting_is_stable() {
        assert_eq!(KeyChord::ctrl(0x53).accel(), "Ctrl+S");
        assert_eq!(KeyChord::ctrl_shift(0x46).accel(), "Ctrl+Shift+F");
        assert_eq!(KeyChord::ctrl_alt(0x26).accel(), "Ctrl+Alt+↑");
        assert_eq!(KeyChord::plain(0x1B).accel(), "Esc");
        assert_eq!(KeyChord::plain(0x09).accel(), "Tab");
    }
}