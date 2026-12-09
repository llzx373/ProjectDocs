//! **阶段六批次 3（FR-8.4 / 8.7 / 8.9）**：菜单栏与弹出层的**纯逻辑**。
//!
//! # 这一层是什么
//!
//! 三件东西，全部不碰 Win32：
//!
//! | 类型 / 函数 | 回答什么 |
//! |---|---|
//! | [`MENUS`] / [`rows`] | 八个顶级菜单各有哪些项、哪些勾着、哪些禁用 |
//! | [`bar_layout`] / [`popup_layout`] | 每一项 / 每一行画在哪个矩形 |
//! | [`MenuState`] / [`key`] | 键盘把焦点从哪儿移到哪儿（**转移表就是实现**） |
//!
//! 绘制（`view::draw_menu_bar` / `draw_popup`）、命中（`app::chrome_click` /
//! `app::note_menu_hover`）与状态机读的是**同一个** `MenuState` 与同一份布局，
//! 所以「点到的位置」与「看到的位置」不可能偏。
//!
//! # 零 Win32
//!
//! 输入是几个数字（客户区宽高、DPI 缩放、虚拟键码），输出是矩形 / 枚举。
//! `cargo test` 能直接调 [`key`]，不必开窗口 —— 这正是「菜单开着时哪些键被吞」
//! 能写成断言的原因。
//!
//! # 与 `commands` 的分工
//!
//! `commands` 是**表**（命令叫什么、能不能点、点下去投什么），本模块是**摆法**
//! （八个菜单怎么排、弹出层多宽、方向键怎么走）。菜单项的文字与加速键全部从
//! `commands::meta` 取 —— 本模块**不写第二份**。
//!
//! # 冻结（FR-8.4.6）
//!
//! 打开菜单那一刻把 [`CommandContext`] 复制进 [`MenuState::freeze`]。从那一刻到
//! 关闭之间，**可用态与勾选态不再更新** —— 否则后台搜索完成、文档变脏都会让
//! 光标底下的项跳动，用户点到的可能不是他看到的。菜单项文字是静态表，不冻结。

use crate::chrome::Rect;
use crate::commands::{self, Command, CommandContext};

/// 顶级菜单项的宽度（96 DPI 逻辑像素）。
///
/// # 为什么是常量而不是按文字测量
///
/// 与 `TAB_DIRTY_SLOT` / `TREE_ARROW_SLOT` 同一条理由：测量要 `GetTextExtentPoint32W`，
/// 而这是**每帧**都要跑的布局；更重要的是「悬停时按钮不位移」—— 一旦宽度随文字
/// 变化，鼠标划过菜单栏时项会左右跳。
///
/// 60 px 的依据：`文件(F)` 在 13 px 雅黑下约 47 px，加上左右各 6 px 的呼吸 = 59。
/// 项宽固定后，悬停与切换菜单不会改变相邻项的位置；窄窗口由布局夹到客户区。
pub const BAR_ITEM_W: i32 = 60;

/// 弹出层一行的高度（96 DPI）。
pub const POPUP_ROW_H: i32 = 24;

/// 弹出层分隔线的高度（96 DPI）。
pub const POPUP_SEP_H: i32 = 7;

/// 弹出层左侧的勾选列宽度（96 DPI）。
pub const POPUP_CHECK_W: i32 = 20;

/// 弹出层内边距（96 DPI）。
pub const POPUP_PAD: i32 = 8;

/// 标签与加速键之间的最小间隔（96 DPI）。
pub const POPUP_LABEL_GAP: i32 = 16;

/// 弹出层最小宽度（96 DPI）。
pub const POPUP_MIN_W: i32 = 120;

/// 当前焦点在哪一层。
///
/// # 为什么没有 `TabMenu` / `Overflow`
///
/// 那两个是批次 2（标签右键菜单 / 溢出列表）的形态，本批次的范围是**菜单栏**。
/// 类型上留好位置会让「菜单栏的弹出层」与「标签右键」共用一套视觉，但它们的
/// 数据来源不同（前者是命令表，后者是标签列表），所以现在不提前造一个空壳。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Focus {
    /// 正文（今天的行为）。
    #[default]
    Document,
    /// 菜单栏有焦点、还没有展开（`Alt` / `F10` 之后）。
    MenuBar,
    /// 第 `i` 个顶级菜单展开着。
    Popup(usize),
}

/// 菜单层的全部状态（住在 `AppState`，`WM_PAINT` 每帧读它）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MenuState {
    /// 焦点层。
    pub focus: Focus,
    /// `MenuBar` 档下选中的顶级项。
    pub bar_selected: usize,
    /// 当前展开菜单里的高亮行（**行下标**，可能指向分隔线 —— 但正常路径不会）。
    ///
    /// # 它**不**等于「画成选中态」（一条真 bug）
    ///
    /// `highlighted` 是**键盘**的焦点行：`Enter` / `↑↓` 作用在它身上。它一打开菜单
    /// 就被设成「第一个可用项」，于是鼠标点开菜单时也会有一行被画成 `chrome_active_bg`
    /// —— 用户看到的是「每个菜单的第一个菜单项都是被选中的」。
    ///
    /// 系统菜单的约定是：**鼠标打开不预先选中任何一项**（只跟着 hover 走），
    /// 键盘打开（`Alt` / `F10` / 助记键）才把第一项标成选中。
    /// 判据因此单独一格：[`MenuState::highlight_shown`]。
    pub highlighted: usize,
    /// **是否把 `highlighted` 画成选中态**（见上面那条注释）。
    ///
    /// - 键盘路径（`Alt` / `F10` / 助记键 / `↑↓` / `Home` / `End`）→ `true`
    /// - 鼠标路径（点菜单栏、右键菜单、溢出列表）→ `false`，直到键盘动一下
    /// - hover 与它互不影响：鼠标停在某行上永远画 hover 态
    pub highlight_shown: bool,
    /// 打开那一刻冻结的可用 / 勾选态。
    pub freeze: Option<CommandContext>,
    /// 鼠标指着的顶级项（与 `bar_selected` 分开：hover 不影响键盘选择）。
    pub hover_bar: Option<usize>,
    /// 鼠标指着的弹出层行（行下标）。
    pub hover_row: Option<usize>,
    /// **阶段六批次 2**：标签右键 / 溢出列表的锚点矩形（`None` = 普通菜单）。
    pub tab_anchor: Option<Rect>,
    /// **阶段六批次 2**：标签右键菜单作用的标签下标。
    pub tab_target: Option<usize>,
    /// **阶段六批次 2**：溢出列表从第几个标签开始显示（窗口太矮时只显示末尾
    /// 一段，保证活动标签可见）。
    pub tab_list_start: usize,
    /// **E15**：鼠标按下时记住 `(菜单, 行)`；抬起在同一行才执行命令。
    pub pressed: Option<(usize, usize)>,
}

impl MenuState {
    /// `Document → MenuBar`：冻结上下文、选中第一项。
    pub fn open_bar(&mut self, ctx: CommandContext) {
        self.focus = Focus::MenuBar;
        self.bar_selected = 0;
        self.highlighted = 0;
        // 菜单栏有焦点 = 键盘路径（`Alt` / `F10`）：第一项就是选中态。
        self.highlight_shown = true;
        self.freeze = Some(ctx);
        self.hover_row = None;
        self.tab_anchor = None;
        self.tab_target = None;
        self.tab_list_start = 0;
    }

    /// `Document → Popup(i)`：冻结上下文、高亮第一个可用项。
    ///
    /// `from_keyboard` 决定那一行**画不画**选中态：`Alt+F` 是键盘打开（画），
    /// 鼠标点菜单栏是鼠标打开（不画 —— 见 [`MenuState::highlighted`] 的注释）。
    pub fn open_popup(&mut self, menu: usize, ctx: CommandContext, from_keyboard: bool) {
        self.focus = Focus::Popup(menu.min(MENUS.len().saturating_sub(1)));
        self.bar_selected = menu.min(MENUS.len().saturating_sub(1));
        let rows = rows_for(menu, &ctx);
        self.highlighted = first_enabled(&rows, 0, 1).unwrap_or(0);
        self.highlight_shown = from_keyboard;
        self.freeze = Some(ctx);
        self.hover_row = None;
        self.tab_anchor = None;
        self.tab_target = None;
        self.tab_list_start = 0;
    }

    /// **阶段六批次 2**：打开标签右键菜单 / 溢出列表（行是动态的）。
    pub fn open_tab_popup(
        &mut self,
        menu: usize,
        rows: &[PopupRow],
        anchor: Rect,
        target: Option<usize>,
        ctx: CommandContext,
        list_start: usize,
    ) {
        self.focus = Focus::Popup(menu);
        self.bar_selected = 0;
        self.highlighted = first_enabled(rows, 0, 1).unwrap_or(0);
        // 右键菜单 / 溢出列表都是鼠标动作：不预先选中任何一项。
        self.highlight_shown = false;
        self.freeze = Some(ctx);
        self.hover_row = None;
        self.tab_anchor = Some(anchor);
        self.tab_target = target;
        self.tab_list_start = list_start;
    }

    /// 收起菜单层，回到正文。
    pub fn close(&mut self) {
        self.focus = Focus::Document;
        self.freeze = None;
        self.hover_row = None;
        self.tab_anchor = None;
        self.tab_target = None;
        self.tab_list_start = 0;
        self.highlight_shown = false;
    }
}

/// 一个顶级菜单的定义。
#[derive(Debug, Clone, Copy)]
pub struct MenuDef {
    /// 显示文字（含助记符括号，例如 `文件(F)`）。
    pub label: &'static str,
    /// 助记字母（`Alt+F` 的 `F`）。
    pub mnemonic: char,
    /// 菜单项（`Separator` 是分隔线）。
    pub items: &'static [MenuEntry],
}

/// 菜单里的一项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuEntry {
    /// 一条命令。
    Command(Command),
    /// 一条分隔线。
    Separator,
}

static FILE_ITEMS: [MenuEntry; 15] = [
    MenuEntry::Command(Command::New),
    MenuEntry::Command(Command::Open),
    MenuEntry::Command(Command::OpenWorkspace),
    MenuEntry::Command(Command::AllowEdit),
    MenuEntry::Separator,
    MenuEntry::Command(Command::Save),
    MenuEntry::Command(Command::SaveAs),
    MenuEntry::Command(Command::Reload),
    // **切片 E2**：命名会话的两条入口。它们与命令面板同源（同一条 `Command`），
    // 列表本身由 [`crate::app`] 的画布浮层给出。
    //
    // # 为什么不加分隔线
    //
    // 「文件」菜单已经到 12 项；再加一条分隔线就 16 项，越过
    // `the_longest_menu_is_short_enough_to_fit_without_scrolling` 守的 15 项上界。
    // 两条会话命令贴着「重新载入」放，语义上同属「把文件集合读/写一遍」。
    MenuEntry::Command(Command::SaveNamedSession),
    MenuEntry::Command(Command::OpenNamedSession),
    // **切片 F3**：导出当前主题与命名会话同属「把当前窗口的状态写到用户指定路径」，
    // 放在这里不新增分隔线。
    MenuEntry::Command(Command::ExportTheme),
    // **切片 F4（ROADMAP §4.6）**：打印与命令面板 / `Ctrl+Alt+P` 同源。
    // 文件菜单由 14 项变成 15 项（`menu::tests` 的上界就是 15）；摘要**不进菜单**
    // —— 它的同源入口是命令面板与状态栏（点字节段），见 FEATURES 键位表。
    MenuEntry::Command(Command::Print),
    MenuEntry::Command(Command::CloseTab),
    MenuEntry::Separator,
    MenuEntry::Command(Command::Quit),
];

static EDIT_ITEMS: [MenuEntry; 14] = [
    MenuEntry::Command(Command::Undo),
    MenuEntry::Command(Command::Redo),
    MenuEntry::Separator,
    MenuEntry::Command(Command::Cut),
    MenuEntry::Command(Command::Copy),
    MenuEntry::Command(Command::Paste),
    MenuEntry::Separator,
    MenuEntry::Command(Command::SelectAll),
    // **切片 D2**：行操作里最常用的三条。排序 / 去重 / trim / 大小写只在命令面板
    // （`Ctrl+Shift+P`）里 —— `menu::tests::the_longest_menu_is_short_enough_to_fit`
    // 守着「最长一张能装进最小窗口」，把它们也塞进来会让弹出层高过 400 px。
    MenuEntry::Command(Command::LineDuplicate),
    MenuEntry::Command(Command::LineDelete),
    MenuEntry::Command(Command::ToggleComment),
    MenuEntry::Separator,
    MenuEntry::Command(Command::Find),
    MenuEntry::Command(Command::Replace),
];

static SELECT_ITEMS: [MenuEntry; 7] = [
    MenuEntry::Command(Command::AddNextOccurrence),
    MenuEntry::Command(Command::SkipOccurrence),
    MenuEntry::Command(Command::SelectAllOccurrences),
    MenuEntry::Separator,
    MenuEntry::Command(Command::AddCursorUp),
    MenuEntry::Command(Command::AddCursorDown),
    MenuEntry::Command(Command::CollapseCursors),
];

static SEARCH_ITEMS: [MenuEntry; 12] = [
    MenuEntry::Command(Command::Find),
    MenuEntry::Command(Command::Replace),
    MenuEntry::Separator,
    MenuEntry::Command(Command::FindNext),
    MenuEntry::Command(Command::FindPrev),
    MenuEntry::Separator,
    MenuEntry::Command(Command::ToggleRange),
    MenuEntry::Command(Command::ToggleRegex),
    MenuEntry::Command(Command::ToggleCase),
    MenuEntry::Command(Command::ToggleWord),
    MenuEntry::Separator,
    MenuEntry::Command(Command::ProjectSearch),
];

static VIEW_ITEMS: [MenuEntry; 15] = [
    MenuEntry::Command(Command::ToggleSidebar),
    MenuEntry::Command(Command::ToggleOutline),
    MenuEntry::Command(Command::TogglePreview),
    // **切片 G3（ROADMAP §4.7）**：纯预览页与预览同族、与快捷键 / 命令面板同源。
    // 本菜单从 15 项起**不新增分隔线**（`the_longest_menu_is_short_enough_to_fit`
    // 守的上界就是 15）：minimap 与前面三条同属「视图开关」，去掉它们之间那条
    // 分隔线，正好给纯预览页腾出一项。
    MenuEntry::Command(Command::TogglePurePreview),
    // **切片 H3**：minimap 与设置页 / 命令面板同源（同一条 `Command::ToggleMinimap`）。
    MenuEntry::Command(Command::ToggleMinimap),
    MenuEntry::Command(Command::ToggleWrap),
    MenuEntry::Separator,
    MenuEntry::Command(Command::NextTheme),
    // **切片 F3（ROADMAP §4.6）**：导入主题与命令面板同源（同一个 `Command`）。
    // 导出在「文件」菜单（14 项不变：用导出项替掉一条分隔线），因此这里只多一项，
    // 最长菜单 15 项。
    MenuEntry::Command(Command::ImportTheme),
    // **切片 F2（ROADMAP §4.6）**：缩放 / 全屏 / 专注。它们与命令面板 / 快捷键
    // 同源（同一个 `Command`）；`查看` 是它们最自然的位置（与 VS Code 的
    // View 菜单同一组）。F3 之后本菜单 15 项（含 3 条分隔线）。
    MenuEntry::Separator,
    MenuEntry::Command(Command::ZoomIn),
    MenuEntry::Command(Command::ZoomOut),
    MenuEntry::Command(Command::ZoomReset),
    MenuEntry::Command(Command::ToggleFullscreen),
    MenuEntry::Command(Command::ToggleFocus),
];

static GO_ITEMS: [MenuEntry; 10] = [
    MenuEntry::Command(Command::GotoLine),
    MenuEntry::Command(Command::QuickOpen),
    MenuEntry::Separator,
    MenuEntry::Command(Command::NextTab),
    MenuEntry::Command(Command::PrevTab),
    // **切片 F1（ROADMAP §4.6）**：标签管理的两条入口。
    //
    // # 为什么在「转到」而不是「文件」
    //
    // 「文件」已经到 14 项（`the_longest_menu_is_short_enough_to_fit_without_scrolling`
    // 守的上界），而这两条回答的正是「转到哪个标签 / 回到刚才那个」—— 与
    // `NextTab` / `PrevTab` 同一组问题。三项批量关闭只放在**标签右键菜单**里：
    // 它们需要一个「针对哪一个标签」的对象，而顶级菜单没有那个对象。
    MenuEntry::Command(Command::ReopenClosedTab),
    MenuEntry::Separator,
    MenuEntry::Command(Command::TogglePinTab),
    MenuEntry::Command(Command::DocStart),
    MenuEntry::Command(Command::DocEnd),
];

/// **缺陷修复（找不到设置页 / 怎么切主题）**：`工具(T)`。
///
/// # 为什么要有这一张
///
/// 在此之前设置页只有 `Ctrl+,` 一个入口、主题切换只在「查看 → 循环主题」里 ——
/// 用户的原话是「没有看到选项设置面板，也没法看到怎么切换主题」。菜单栏是
/// **可见的**入口，所以把这两件事放进一张专门的菜单：
///
/// | 项 | 命令 | 为什么在这里 |
/// |---|---|---|
/// | 设置… | `OpenSettings`（新） | 整页 55 项设置的家；`Ctrl+,` 同源 |
/// | 循环主题 | `NextTheme`（与「查看」同源） | 「怎么换主题」的直接答案（`F6` 同源） |
/// | 导入主题… | `ImportTheme`（与「查看」同源） | 换主题的第二种方式（VS Code 主题） |
///
/// # 为什么允许与「查看」重复
///
/// 「查看」里的主题两条是**视图开关那一段**的一部分（minimap / 换行 / 主题同组）；
/// 「工具」里的这两条回答的是「设置在哪」。两处都指向**同一个** `Command`，
/// 所以不存在「两个入口行为不同」的可能 —— 与 `Command::ToggleMinimap` 四处同源
/// 是同一条纪律。
static TOOLS_ITEMS: [MenuEntry; 3] = [
    MenuEntry::Command(Command::OpenSettings),
    MenuEntry::Separator,
    MenuEntry::Command(Command::NextTheme),
];

static HELP_ITEMS: [MenuEntry; 4] = [
    MenuEntry::Command(Command::OpenUserManual),
    MenuEntry::Command(Command::OpenKeyboardShortcuts),
    MenuEntry::Separator,
    MenuEntry::Command(Command::About),
];

/// 八个顶级菜单，**顺序 = 菜单栏从左到右的顺序**。
pub static MENUS: [MenuDef; 8] = [
    MenuDef {
        label: "文件(F)",
        mnemonic: 'F',
        items: &FILE_ITEMS,
    },
    MenuDef {
        label: "编辑(E)",
        mnemonic: 'E',
        items: &EDIT_ITEMS,
    },
    MenuDef {
        label: "选择(S)",
        mnemonic: 'S',
        items: &SELECT_ITEMS,
    },
    MenuDef {
        label: "搜索(N)",
        mnemonic: 'N',
        items: &SEARCH_ITEMS,
    },
    MenuDef {
        label: "查看(V)",
        mnemonic: 'V',
        items: &VIEW_ITEMS,
    },
    MenuDef {
        label: "转到(G)",
        mnemonic: 'G',
        items: &GO_ITEMS,
    },
    // **缺陷修复**：设置页与主题切换的可见入口。
    MenuDef {
        label: "工具(T)",
        mnemonic: 'T',
        items: &TOOLS_ITEMS,
    },
    MenuDef {
        label: "帮助(H)",
        mnemonic: 'H',
        items: &HELP_ITEMS,
    },
];

/// 一个顶级菜单项在菜单栏里的矩形。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BarItem {
    /// 矩形。
    pub rect: Rect,
    /// 第几个顶级菜单。
    pub menu: usize,
}

/// 菜单栏的布局。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BarLayout {
    /// 顶级项（`region` 为空时可能是空表）。
    pub items: Vec<BarItem>,
}

/// 算菜单栏布局。
pub fn bar_layout(region: Rect, scale: f32) -> BarLayout {
    if region.is_empty() {
        return BarLayout::default();
    }
    let item_w = scale_px(BAR_ITEM_W, scale).max(1);
    let mut items = Vec::with_capacity(MENUS.len());
    let mut x = region.left;
    for menu in 0..MENUS.len() {
        let right = x.saturating_add(item_w);
        items.push(BarItem {
            rect: Rect {
                left: x,
                top: region.top,
                right: right.min(region.right),
                bottom: region.bottom,
            },
            menu,
        });
        x = right;
    }
    BarLayout { items }
}

/// 命中了第几个顶级菜单。
pub fn hit_bar(layout: &BarLayout, x: i32, y: i32) -> Option<usize> {
    layout
        .items
        .iter()
        .find(|item| item.rect.contains(x, y))
        .map(|item| item.menu)
}

/// 弹出层里的一行（供绘制）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PopupRow {
    /// 这一行是命令还是分隔线。
    pub kind: PopupRowKind,
    /// 命令（分隔线为 `None`）。
    pub command: Option<Command>,
    /// **阶段六批次 2**：标签列表里的标签下标（命令行为 `None`）。
    pub tab: Option<usize>,
    /// 显示文字。
    pub label: String,
    /// 显示的加速键（分隔线为空串）。
    pub accel: String,
    /// 可用吗（分隔线恒为假）。
    pub enabled: bool,
    /// 勾着吗。
    pub checked: bool,
    /// **切片 D1**：禁用的**可见原因**（可用时 `None`）。
    ///
    /// # 为什么它必须画在行上
    ///
    /// 菜单里灰掉的项只说明「不能点」，不说明「为什么」。E15 起状态栏会显示悬停项
    /// 的原因，但右键菜单（切片 D1）与正文操作里，用户往往先看到的是**菜单本身**。
    /// 所以这一句同时进两处：绘制层把它画在该行的加速键列上（用禁用色），
    /// 状态栏照旧显示。
    pub reason: Option<&'static str>,
}

/// 弹出层行的类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupRowKind {
    /// 一条命令。
    Item,
    /// 分隔线。
    Separator,
}

impl PopupRow {
    /// 是不是一条可以执行的命令。
    pub fn is_enabled_item(&self) -> bool {
        self.kind == PopupRowKind::Item && self.enabled && (self.command.is_some() || self.tab.is_some())
    }
}

/// 按**冻结的上下文**算出第 `menu` 个菜单的可见行。
///
/// # 为什么每次绘制都重算（而不是打开时缓存一份）
///
/// 冻结的是 [`CommandContext`]（一份纯数据），不是算好的行。行里只有静态字符串
/// 与几个布尔，重算一次是 12 次数组下标 —— 比「维护一份缓存并在关闭时清掉」
/// 少一个可能忘记清的状态。
pub fn rows(menu: usize, ctx: &CommandContext) -> Vec<PopupRow> {
    let Some(def) = MENUS.get(menu) else {
        return Vec::new();
    };
    def.items
        .iter()
        .map(|entry| match entry {
            MenuEntry::Separator => PopupRow {
                kind: PopupRowKind::Separator,
                command: None,
                tab: None,
                label: String::new(),
                accel: String::new(),
                enabled: false,
                checked: false,
                reason: None,
            },
            MenuEntry::Command(command) => {
                command_row(*command, ctx, commands::checked(*command, ctx))
            }
        })
        .collect()
}

/// 一条命令 → 一行弹出层（菜单、右键菜单、面板共用这一条构造函数）。
///
/// 禁用的行**一定**带上原因：`commands::disabled_reason` 与 `enabled` 同源，
/// 交叉断言 `every_disabled_command_has_a_reason` 守着两处不分叉。
fn command_row(command: Command, ctx: &CommandContext, checked: bool) -> PopupRow {
    let meta = commands::meta(command);
    let enabled = commands::enabled(command, ctx);
    PopupRow {
        kind: PopupRowKind::Item,
        command: Some(command),
        tab: None,
        label: meta.label.to_string(),
        accel: meta.accel.to_string(),
        enabled,
        checked,
        reason: commands::disabled_reason(command, ctx),
    }
}

/// **阶段六批次 2（FR-8.3.9 / 8.3.11）**：标签右键菜单与溢出列表的哨兵菜单号。
///
/// 它们不在 `MENUS` 表里（行是动态的），但复用同一个 `PopupLayout` / 绘制 /
/// 键盘状态机。`rows()` 对这两个值返回空；调用方用下面两个构造函数。
pub const TAB_CONTEXT_MENU: usize = MENUS.len();
pub const TAB_LIST_MENU: usize = MENUS.len() + 1;

/// 标签右键菜单（FR-8.7.6 + **切片 F1**）。
///
/// # 分三组（每一组有一条分隔线）
///
/// | 组 | 项 | 是为谁准备的 |
/// |---|---|---|
/// | 关 | 关闭标签 | 一个标签 |
/// | 批量关 | 关闭其他 / 左侧 / 右侧 | 一个标签**与它的邻居**（切片 F1） |
/// | 标签本身 | 置顶 / 重新打开刚关闭的 / 复制文件名 / 复制完整路径 | 标签或栈 |
///
/// # 为什么批量关闭三项在这里而不是顶级菜单
///
/// 它们需要一个「针对哪一个标签」的对象 —— 那个对象只有右键菜单有。于是「活动
/// 视图」「哪一侧」这两件事在打开菜单的那一刻就定死了（`CommandContext` 冻结），
/// 用户中途切标签也不会让一个已经算好的计划指向别的文件。
///
/// # 禁用项**必须**带原因
///
/// 没有可关的标签时三项灰着，并把原因画在行右端（`PopupRow::reason` 来自
/// `commands::disabled_reason`）—— 与切片 D1 的正文右键菜单同一条纪律。
pub fn tab_context_rows(ctx: &CommandContext) -> Vec<PopupRow> {
    let mut out = Vec::with_capacity(12);
    let groups: [&[Command]; 3] = [
        &[Command::CloseTab],
        &[
            Command::CloseOtherTabs,
            Command::CloseTabsToLeft,
            Command::CloseTabsToRight,
        ],
        &[
            Command::TogglePinTab,
            Command::ReopenClosedTab,
            Command::CopyFileName,
            Command::CopyFullPath,
        ],
    ];
    for (i, group) in groups.iter().enumerate() {
        if i > 0 {
            out.push(PopupRow {
                kind: PopupRowKind::Separator,
                command: None,
                tab: None,
                label: String::new(),
                accel: String::new(),
                enabled: false,
                checked: false,
                reason: None,
            });
        }
        for command in group.iter() {
            out.push(command_row(*command, ctx, commands::checked(*command, ctx)));
        }
    }
    out
}

/// **切片 D1**：正文右键菜单的哨兵菜单号（行是静态的，但没有顶级菜单项）。
pub const BODY_CONTEXT_MENU: usize = MENUS.len() + 2;

/// **切片 D1**：正文右键菜单的九项（ROADMAP §4.4 原文列的那九条）。
///
/// | 组 | 项 | 只在什么条件下可用 |
/// |---|---|---|
/// | 剪贴板 | 剪切 / 复制 | 有选区；且文档可编辑（剪切） |
/// | 剪贴板 | 粘贴 | 有文档且可编辑 |
/// | 选择 | 全选 | 有文档 |
/// | 定位 | 转到行 / 查找 / 替换 | 有文档 |
/// | 文件 | 复制完整路径 / 打开所在文件夹 | 有真实路径（无标题缓冲没有） |
///
/// 每一条禁用时都带 `reason`（由 [`command_row`] 从 `commands::disabled_reason` 取），
/// 绘制层把它画在行的右端 —— 所以「只读时不出现可编辑项且原因可见」里的原因
/// 是**画在菜单上**的，不只写在状态栏。
pub fn body_context_rows(ctx: &CommandContext) -> Vec<PopupRow> {
    let mut out = Vec::with_capacity(11);
    let groups: [&[Command]; 4] = [
        &[Command::Cut, Command::Copy, Command::Paste, Command::SelectAll],
        &[Command::GotoLine, Command::Find, Command::Replace],
        &[Command::CopyFullPath, Command::OpenContainingFolder],
        // 行操作（切片 D2）也放进正文右键菜单：那是「编辑顺手」最常用的入口。
        &[
            Command::LineDuplicate,
            Command::LineDelete,
            Command::ToggleComment,
        ],
    ];
    for (i, group) in groups.iter().enumerate() {
        if i > 0 {
            out.push(PopupRow {
                kind: PopupRowKind::Separator,
                command: None,
                tab: None,
                label: String::new(),
                accel: String::new(),
                enabled: false,
                checked: false,
                reason: None,
            });
        }
        for command in group.iter() {
            out.push(command_row(*command, ctx, false));
        }
    }
    out
}

/// **F3-1**：文件树右键菜单的哨兵菜单号（第四个弹出层，行是静态的）。
///
/// 与 `BODY_CONTEXT_MENU` / `TAB_CONTEXT_MENU` 同一条纪律：它不是一个顶级菜单，
/// 只是「同一套弹出层机制」的第四个入口 —— 绘制、键盘、点击、关闭全都复用。
pub const TREE_CONTEXT_MENU: usize = MENUS.len() + 3;

/// **F3-1**：文件树右键菜单的八项（按目标分组的禁用态由 `CommandContext` 决定）。
///
/// # 四组
///
/// | 组 | 项 | 文件 | 目录 | 根 | 空白 |
/// |---|---|---|---|---|---|
/// | 打开 | 打开 / 纯预览打开 | ✅ | 打开 = 展开折叠 | ❌ | ❌ |
/// | 剪贴板 | 复制路径 / 复制相对路径 | ✅ | ❌ | ❌ | ❌ |
/// | 系统 | 在资源管理器中显示 / 作为工作区根添加 | ✅ / ❌ | ✅ / ✅ | ✅ / ❌ | ❌ |
/// | 树 | 折叠该子树 / 刷新文件树 | ❌ / ✅ | 展开时✅ / ✅ | ❌ / ✅ | ❌ / ✅ |
///
/// 「刷新」在四种情形里都可用 —— 它是唯一一个**不需要目标**的动作（作用于整棵树），
/// 所以空白处右键也有意义（用户想重读目录时不必先找一行）。
pub fn tree_context_rows(ctx: &CommandContext) -> Vec<PopupRow> {
    let groups: [&[Command]; 5] = [
        // **F4-1**：写盘的一组建在最上面（"新建"是这一片最常被点的两项）。
        &[
            Command::TreeNewFile,
            Command::TreeNewFolder,
            Command::TreeRename,
            Command::TreeDelete,
        ],
        &[Command::TreeOpen, Command::TreeOpenPurePreview],
        &[Command::TreeCopyPath, Command::TreeCopyRelativePath],
        &[Command::TreeRevealInExplorer, Command::TreeAddAsRoot],
        &[Command::TreeCollapseSubtree, Command::TreeRefresh],
    ];
    let mut out = Vec::with_capacity(11);
    for (i, group) in groups.iter().enumerate() {
        if i > 0 {
            out.push(PopupRow {
                kind: PopupRowKind::Separator,
                command: None,
                tab: None,
                label: String::new(),
                accel: String::new(),
                enabled: false,
                checked: false,
                reason: None,
            });
        }
        for command in group.iter() {
            out.push(command_row(*command, ctx, false));
        }
    }
    out
}

/// **一条**「这个菜单号现在有哪些行」的判据 —— 绘制、键盘、点击三处共用。
///
/// `TAB_LIST_MENU` 的行是动态的（来自标签列表，不在 `CommandContext` 里），所以它
/// 在这里返回空表，由调用方自己用 [`tab_list_rows`] 构造。
pub fn rows_for(menu: usize, ctx: &CommandContext) -> Vec<PopupRow> {
    match menu {
        BODY_CONTEXT_MENU => body_context_rows(ctx),
        TAB_CONTEXT_MENU => tab_context_rows(ctx),
        TREE_CONTEXT_MENU => tree_context_rows(ctx),
        TAB_LIST_MENU => Vec::new(),
        _ => rows(menu, ctx),
    }
}

/// 溢出钮的标签列表：每项 = 文件名 + 活动标记（用 `checked` 画 `●`）。
pub fn tab_list_rows(
    titles: &[String],
    dirty: &[bool],
    active: Option<usize>,
) -> Vec<PopupRow> {
    titles
        .iter()
        .enumerate()
        .map(|(i, title)| PopupRow {
            kind: PopupRowKind::Item,
            command: None,
            tab: Some(i),
            label: if dirty.get(i).copied().unwrap_or(false) {
                format!("● {title}")
            } else {
                title.clone()
            },
            accel: String::new(),
            enabled: true,
            checked: active == Some(i),
            reason: None,
        })
        .collect()
}

/// 从 `start` 开始按 `dir` 找第一个可用项，**跳过**分隔线与禁用项（可环绕）。
pub fn first_enabled(rows: &[PopupRow], start: usize, dir: i32) -> Option<usize> {
    if rows.is_empty() || dir == 0 {
        return None;
    }
    let n = rows.len() as i64;
    let step = if dir > 0 { 1 } else { -1 };
    let mut i = (start as i64).rem_euclid(n);
    for _ in 0..n {
        if rows[i as usize].is_enabled_item() {
            return Some(i as usize);
        }
        i = (i + step).rem_euclid(n);
    }
    None
}

/// 弹出层里一行的矩形。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PopupRowRect {
    /// 矩形（已扣掉 1 px 描边）。
    pub rect: Rect,
    /// 对应 [`rows`] 的下标。
    pub row: usize,
}

/// 弹出层的布局。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PopupLayout {
    /// 整个弹出层（含描边）。
    pub rect: Rect,
    /// 每一行的矩形。
    pub rows: Vec<PopupRowRect>,
}

/// 一个字符在 13 px 雅黑下的估算宽度（96 DPI）。
///
/// 中文按 13、ASCII 按 7。与 `view::draw_*` 用的是同一支字体（-13 px 雅黑），
/// 所以「量出来」与「画出来」的偏差在一两个像素内 —— 弹出层宽度留了 8 px
/// 内边距，足够吸收它。这里**不调 GDI**：布局是纯函数，能在单测里跑。
pub fn char_w(ch: char) -> i32 {
    if ch.is_ascii() {
        7
    } else {
        13
    }
}

/// 一段文字的估算宽度（96 DPI）。
pub fn text_w(s: &str) -> i32 {
    s.chars().map(char_w).sum()
}

/// 行右端那一列要画什么：可用项画加速键，禁用项画**原因**（切片 D1）。
///
/// 两件事共用同一列是刻意的：一个不能点的项本来就**没有**加速键可显示，而
/// 「为什么不能点」正是那个位置最该出现的信息。
pub fn right_text(row: &PopupRow) -> &str {
    if !row.enabled {
        if let Some(reason) = row.reason {
            return reason;
        }
    }
    &row.accel
}

/// 算弹出层布局。
///
/// - `anchor`：顶级菜单项的矩形（弹出层贴在它下面）。
/// - `rows`：这一菜单的可见行。
/// - `client`：客户区（弹出层不许越界）。
pub fn popup_layout(anchor: Rect, rows: &[PopupRow], client: Rect, scale: f32) -> PopupLayout {
    if rows.is_empty() || client.is_empty() {
        return PopupLayout::default();
    }
    let pad = scale_px(POPUP_PAD, scale).max(1);
    let check_w = scale_px(POPUP_CHECK_W, scale).max(1);
    let gap = scale_px(POPUP_LABEL_GAP, scale).max(0);
    let row_h = scale_px(POPUP_ROW_H, scale).max(1);
    let sep_h = scale_px(POPUP_SEP_H, scale).max(1);
    let min_w = scale_px(POPUP_MIN_W, scale).max(1);

    let content_w = rows
        .iter()
        .filter(|r| r.kind == PopupRowKind::Item)
        .map(|r| {
            check_w
                + scale_px(text_w(&r.label), scale)
                + gap
                + scale_px(text_w(right_text(r)), scale)
        })
        .max()
        .unwrap_or(0);
    let width = (content_w + pad * 2).max(min_w).min(client.width().max(1));
    let height: i32 = rows
        .iter()
        .map(|r| {
            if r.kind == PopupRowKind::Separator {
                sep_h
            } else {
                row_h
            }
        })
        .sum();

    let mut left = anchor.left;
    if left + width > client.right {
        left = client.right - width;
    }
    left = left.max(client.left);
    let mut top = anchor.bottom;
    if top + height > client.bottom {
        // 下缘上翻（FR-8.4.7）：放到锚点上面去。
        top = anchor.top - height;
    }
    top = top.max(client.top);

    let rect = Rect {
        left,
        top,
        right: (left + width).min(client.right),
        bottom: (top + height).min(client.bottom),
    };
    let mut y = rect.top;
    let mut rects = Vec::with_capacity(rows.len());
    for (i, row) in rows.iter().enumerate() {
        let h = if row.kind == PopupRowKind::Separator {
            sep_h
        } else {
            row_h
        };
        rects.push(PopupRowRect {
            rect: Rect {
                left: rect.left + 1,
                top: y,
                right: (rect.right - 1).max(rect.left + 1),
                bottom: (y + h).min(rect.bottom),
            },
            row: i,
        });
        y += h;
    }
    PopupLayout { rect, rows: rects }
}

/// 弹出层命中的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupHit {
    /// 命中一条命令（行下标；调用方要自己看它是不是分隔线 / 禁用）。
    Item(usize),
    /// 在弹出层里、但不在任何一行上（1 px 描边 / 内边距）。
    Inside,
    /// 不在弹出层里。
    Outside,
}

/// 命中弹出层。
pub fn hit_popup(layout: &PopupLayout, x: i32, y: i32) -> PopupHit {
    for item in &layout.rows {
        if item.rect.contains(x, y) {
            // 分隔线的判据由调用方给的行表决定 —— 这里只给下标，
            // 因为 `PopupLayout` 刻意不复制一份行内容（那会分叉）。
            return PopupHit::Item(item.row);
        }
    }
    if layout.rect.contains(x, y) {
        PopupHit::Inside
    } else {
        PopupHit::Outside
    }
}

/// 菜单层的一次按键。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuKey {
    /// 吞掉这次按键（不落进正文）。
    Swallow,
    /// 放行给既有的 `key_ops`（只在菜单层**之前**的键位：`Ctrl+Shift+F/O/V`
    /// 与系统键 `Alt+F4` / `Alt+Space` / `Alt+Tab`）。
    PassThrough,
    /// 收起全部菜单层（`Esc` 在 `MenuBar` 档 / `F10` / 失焦）。
    CloseAll,
    /// `Popup → MenuBar`（`Esc` 一级退出）。
    ToBar,
    /// `MenuBar` 里左右移动选中项。
    MoveBar(i32),
    /// `MenuBar` 里展开选中的项（`↓` / `Enter`）。
    OpenSelected,
    /// `Popup` 里上下移动高亮。
    MoveRow(i32),
    /// `Popup` 里左右切到相邻顶级菜单。
    SwitchMenu(i32),
    /// 执行高亮项。
    Command(Command),
}

/// 菜单层的键位判据（纯函数）。
///
/// # 拦截顺序
///
/// 本函数只在 `app::handle_key` 确认「菜单层开着」之后调用。它比所有输入模式
/// 都低（那些层更早 `return`），但比 `F6` 与正文都高 —— 菜单开着时 `F6` 被吞。
///
/// # 放行清单
///
/// `Ctrl+Shift+F/O/V` 在 `key_ops` 里排在菜单层**之前**（计划 §2.9 的次序 2），
/// 所以它们必须穿过去；`Alt+F4` / `Alt+Space` / `Alt+Tab` 是系统动作，也必须
/// 交回 `DefWindowProcW`。其余一律吞掉。
pub fn key(state: &MenuState, vk: u16, ctrl: bool, shift: bool, alt: bool) -> MenuKey {
    // 系统键：Alt+F4（关窗）/ Alt+Space（系统菜单）/ Alt+Tab（切窗口）。
    if alt && !ctrl && !shift && matches!(vk, 0x73 | 0x20 | 0x09) {
        return MenuKey::PassThrough;
    }
    // 这三个侧栏 / 预览开关在 key_ops 里更早返回（计划 §2.9 第 2 位）。
    if ctrl && shift && matches!(vk, 0x46 | 0x4F | 0x56) {
        return MenuKey::PassThrough;
    }
    match state.focus {
        Focus::Document => MenuKey::Swallow,
        Focus::MenuBar => match vk {
            0x1B | 0x79 => MenuKey::CloseAll, // Esc / F10
            0x25 => MenuKey::MoveBar(-1),     // ←
            0x27 => MenuKey::MoveBar(1),      // →
            0x28 | 0x0D => MenuKey::OpenSelected, // ↓ / Enter
            _ => MenuKey::Swallow,
        },
        Focus::Popup(_) => match vk {
            0x1B => MenuKey::ToBar,
            0x25 => MenuKey::SwitchMenu(-1),
            0x27 => MenuKey::SwitchMenu(1),
            0x26 => MenuKey::MoveRow(-1),
            0x28 => MenuKey::MoveRow(1),
            0x0D => {
                let Some(ctx) = state.freeze else {
                    return MenuKey::Swallow;
                };
                let Focus::Popup(menu) = state.focus else {
                    return MenuKey::Swallow;
                };
                let rows = rows_for(menu, &ctx);
                match rows.get(state.highlighted).and_then(|r| r.command) {
                    Some(command) if commands::enabled(command, &ctx) => MenuKey::Command(command),
                    _ => MenuKey::Swallow,
                }
            }
            0x79 => MenuKey::CloseAll, // F10
            _ => MenuKey::Swallow,
        },
    }
}

/// `Alt+<字母>` 对应的顶级菜单下标。
pub fn mnemonic_index(ch: char) -> Option<usize> {
    let upper = ch.to_ascii_uppercase();
    MENUS.iter().position(|m| m.mnemonic == upper)
}

/// **虚拟键码 → 顶级菜单下标**，只认 `A`–`Z`（`0x41..=0x5A`）。
///
/// # 为什么不能直接 `char::from_u32(vk)`
///
/// 功能键的 VK 码与 ASCII 字母**重叠**：`VK_F4 = 0x73` 正是 `'s'`。
/// 直接用 `char::from_u32` 会把 `Alt+F4` 当成 `Alt+S`，打开「选择」菜单 ——
/// 真窗口实测就是这个症状（菜单开着按 `Alt+F4`，窗口没关，反而弹出了选择菜单）。
/// 助记键只可能是字母，所以这个函数的定义域就是那 26 个码。
pub fn mnemonic_for_vk(vk: u16) -> Option<usize> {
    // Windows 给字母键的虚拟键码是**大写 ASCII**（`A`=0x41…`Z`=0x5A）。
    // 不能用 `is_ascii_alphabetic()`：它会把 0x61–0x7A 也算进来，而那一段
    // 与 `VK_F1`–`VK_F11` 重叠（`VK_F4`=0x73='s'）。
    if !(0x41..=0x5A).contains(&vk) {
        return None;
    }
    mnemonic_index(char::from(u32::from(vk) as u8))
}

fn scale_px(v96: i32, scale: f32) -> i32 {
    if v96 == 0 {
        return 0;
    }
    (v96 as f32 * scale).round() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> CommandContext {
        CommandContext {
            has_doc: true,
            tab_count: 2,
            has_workspace: true,
            markdown: true,
            can_undo: true,
            has_selection: true,
            ..CommandContext::default()
        }
    }

    #[test]
    fn eight_top_level_menus_with_unique_mnemonics() {
        assert_eq!(MENUS.len(), 8);
        for (i, a) in MENUS.iter().enumerate() {
            for b in MENUS.iter().skip(i + 1) {
                assert_ne!(a.mnemonic, b.mnemonic, "助记字母重复：{}", a.mnemonic);
            }
            assert_eq!(mnemonic_index(a.mnemonic), Some(i));
        }
        assert_eq!(mnemonic_index('f'), Some(0), "小写也认");
        assert_eq!(mnemonic_index('X'), None);
        assert_eq!(mnemonic_index('h'), Some(7), "帮助菜单的助记键");
    }

    #[test]
    fn help_entries_are_shared_by_the_menu_palette_and_f1() {
        for command in [
            Command::OpenUserManual,
            Command::OpenKeyboardShortcuts,
            Command::About,
        ] {
            assert!(
                HELP_ITEMS
                    .iter()
                    .any(|entry| matches!(entry, MenuEntry::Command(c) if *c == command)),
                "{command:?} 必须在帮助菜单里"
            );
            assert!(
                commands::table().iter().any(|meta| meta.command == command),
                "{command:?} 必须在命令面板里"
            );
            assert!(commands::enabled(command, &CommandContext::default()));
        }
        assert_eq!(commands::meta(Command::OpenUserManual).accel, "F1");
        assert_eq!(
            Command::OpenUserManual.ops(),
            vec![crate::app::ScrollOp::OpenUserManual]
        );
        assert_eq!(
            Command::OpenKeyboardShortcuts.ops(),
            vec![crate::app::ScrollOp::OpenKeyboardShortcuts]
        );
        assert_eq!(Command::About.ops(), vec![crate::app::ScrollOp::About]);
    }

    #[test]
    fn tab_context_and_tab_list_are_dynamic_popups() {
        // `has_path` 必须为真：标签右键菜单用的是**当前上下文**的事实，而
        // 「复制完整路径」在无标题缓冲上没有对象（切片 D1 review 修正）。
        //
        // **切片 F1**：菜单分三组（关一个 / 三向批量关 / 标签本身），组间有
        // 分隔线；批量关闭与「重新打开」的可用态读 `CommandContext` 的计数与栈长。
        let ctx = CommandContext {
            has_doc: true,
            tab_count: 3,
            has_path: true,
            tabs_to_left: 1,
            tabs_to_right: 1,
            tabs_other: 2,
            reopen_available: 1,
            ..CommandContext::default()
        };
        let context = tab_context_rows(&ctx);
        let items: Vec<Option<Command>> = context.iter().map(|r| r.command).collect();
        assert_eq!(
            items,
            vec![
                Some(Command::CloseTab),
                None,
                Some(Command::CloseOtherTabs),
                Some(Command::CloseTabsToLeft),
                Some(Command::CloseTabsToRight),
                None,
                Some(Command::TogglePinTab),
                Some(Command::ReopenClosedTab),
                Some(Command::CopyFileName),
                Some(Command::CopyFullPath),
            ],
            "标签右键菜单的行序（切片 F1）"
        );
        assert!(
            context.iter().filter(|r| r.command.is_some()).all(|r| r.is_enabled_item()),
            "有对象时每一项都可用"
        );
        // 无路径时只有「复制完整路径」灰掉，并带原因。
        let untitled = CommandContext {
            has_doc: true,
            tab_count: 3,
            has_path: false,
            tabs_other: 2,
            ..CommandContext::default()
        };
        let context = tab_context_rows(&untitled);
        let copy_path = context
            .iter()
            .position(|r| r.command == Some(Command::CopyFullPath))
            .expect("复制完整路径必须在菜单里");
        assert!(!context[copy_path].enabled, "无标题缓冲没有完整路径");
        assert!(context[copy_path].reason.unwrap_or_default().contains("路径"));
        assert!(
            context
                .iter()
                .filter(|r| r.command == Some(Command::CloseTab))
                .all(|r| r.enabled),
            "另外几项不受影响"
        );
        // **切片 F1**：没有可关的标签 / 重开栈为空时，菜单项灰着且**带原因**
        // （绘制层把原因画在行的右端 —— 像素断言在 `view/pixel_tests.rs`）。
        let alone = CommandContext {
            has_doc: true,
            tab_count: 1,
            has_path: true,
            tabs_to_left: 0,
            tabs_to_right: 0,
            tabs_other: 0,
            reopen_available: 0,
            ..CommandContext::default()
        };
        let rows = tab_context_rows(&alone);
        for command in [
            Command::CloseOtherTabs,
            Command::CloseTabsToLeft,
            Command::CloseTabsToRight,
            Command::ReopenClosedTab,
        ] {
            let row = rows
                .iter()
                .find(|r| r.command == Some(command))
                .expect("这一项必须在菜单里");
            assert!(!row.enabled, "{command:?} 没有对象时必须禁用");
            assert!(
                row.reason.is_some_and(|why| !why.is_empty()),
                "{command:?} 禁用时必须给出原因"
            );
        }

        let list = tab_list_rows(
            &["a.md".into(), "b.md".into()],
            &[false, true],
            Some(1),
        );
        assert_eq!(list[0].tab, Some(0));
        assert_eq!(list[1].tab, Some(1));
        assert!(list[1].label.starts_with('●'), "脏标签带 ●");
        assert!(list[1].checked, "活动标签有勾选 / ● 标记");
    }

    #[test]
    fn function_key_vk_codes_are_not_mistaken_for_mnemonics() {
        // `VK_F4 == 0x73`，而 `0x73` 作为 ASCII 是 `'s'`。直接用
        // `char::from_u32(vk)` 会把 `Alt+F4` 变成 `Alt+S` —— 真窗口实测过。
        assert_eq!(mnemonic_for_vk(0x46), Some(0), "F → 文件");
        assert_eq!(mnemonic_for_vk(0x53), Some(2), "S → 选择");
        assert_eq!(mnemonic_for_vk(0x73), None, "VK_F4 不是 Alt+S");
        assert_eq!(mnemonic_for_vk(0x70), None, "VK_F1 不是 Alt+P");
        assert_eq!(mnemonic_for_vk(0x1B), None, "Esc 不是助记键");
    }

    /// **切片 E2**：命名会话的列表入口在「文件」菜单与命令面板**同源**。
    ///
    /// 命令面板的行来自 `commands::table()`（`PaletteState::refilter`），菜单项来自
    /// 静态 `FILE_ITEMS`。两者都写同一个 `Command` 变体，动作路径是 `Command::ops()`
    /// —— 这条测试把它们钉在一起，防止「菜单有、面板没有」（或反过来）。
    #[test]
    fn named_session_entries_are_shared_by_the_file_menu_and_the_palette() {
        for command in [
            Command::SaveNamedSession,
            Command::OpenNamedSession,
        ] {
            assert!(
                FILE_ITEMS
                    .iter()
                    .any(|entry| matches!(entry, MenuEntry::Command(c) if *c == command)),
                "{command:?} 必须在文件菜单里"
            );
            assert!(
                commands::table().iter().any(|meta| meta.command == command),
                "{command:?} 必须在命令面板的表里"
            );
        }
        // 导出 / 导入只在命令面板（文件菜单保持 14 项上界）。
        for command in [
            Command::ExportNamedSession,
            Command::ImportNamedSession,
        ] {
            assert!(
                commands::table().iter().any(|meta| meta.command == command),
                "{command:?} 必须在命令面板的表里"
            );
        }
    }

    /// **切片 F3**：主题导入 / 导出在菜单与命令面板**同源**。
    ///
    /// 命令面板的行来自 `commands::table()`；菜单项来自静态 `FILE_ITEMS` /
    /// `VIEW_ITEMS`。三者写同一个 `Command`，动作路径都是 `Command::ops()` ——
    /// 这条测试防止「菜单里有、面板里没有」（或反过来）。
    #[test]
    fn theme_import_and_export_are_shared_by_the_menus_and_the_palette() {
        assert!(
            VIEW_ITEMS.iter().any(|entry| matches!(
                entry,
                MenuEntry::Command(Command::ImportTheme)
            )),
            "导入主题必须在查看菜单里"
        );
        assert!(
            FILE_ITEMS.iter().any(|entry| matches!(
                entry,
                MenuEntry::Command(Command::ExportTheme)
            )),
            "导出主题必须在文件菜单里"
        );
        for command in [Command::ImportTheme, Command::ExportTheme] {
            assert!(
                commands::table().iter().any(|meta| meta.command == command),
                "{command:?} 必须在命令面板的表里"
            );
        }
        // 两条都弹系统对话框：不占键位。
        for command in [Command::ImportTheme, Command::ExportTheme] {
            let meta = commands::meta(command);
            assert!(meta.key.is_none(), "{command:?} 不该有键位");
            assert_eq!(meta.accel, "", "{command:?} 不该显示加速键");
        }
    }

    /// **切片 F4**：打印在文件菜单与命令面板**同源**；摘要的两个入口是命令面板
    /// 与状态栏（文件菜单已到 15 项上界，摘要刻意不进菜单）。
    #[test]
    fn print_and_summary_keep_their_documented_entry_points() {
        assert!(
            FILE_ITEMS
                .iter()
                .any(|entry| matches!(entry, MenuEntry::Command(Command::Print))),
            "打印必须在文件菜单里"
        );
        for command in [Command::Print, Command::DocumentSummary] {
            assert!(
                commands::table().iter().any(|meta| meta.command == command),
                "{command:?} 必须在命令面板的表里"
            );
        }
        // 摘要不在任何主菜单里 —— 它由命令面板 / `Ctrl+Alt+I` / 状态栏字节段进入。
        for def in MENUS.iter() {
            assert!(
                !def.items
                    .iter()
                    .any(|entry| matches!(entry, MenuEntry::Command(Command::DocumentSummary))),
                "摘要不该出现在「{}」里（文件菜单已到 15 项上界）",
                def.label
            );
        }
        // 两条都有键位，且与真实分派一致由 `app` 的交叉断言守。
        assert_eq!(commands::meta(Command::Print).accel, "Ctrl+Alt+P");
        assert_eq!(commands::meta(Command::DocumentSummary).accel, "Ctrl+Alt+I");
    }

    /// **切片 G3（ROADMAP §4.7）**：纯预览页在「查看」菜单与命令面板**同源**。
    ///
    /// 快捷键 `Ctrl+Shift+Alt+V` 的真实分派由 `app` 的交叉断言守；这里只钉
    /// 「菜单里有一项、命令面板里有一行，且是同一个 `Command`」。
    #[test]
    fn the_pure_page_is_shared_by_the_view_menu_and_the_palette() {
        assert!(
            VIEW_ITEMS
                .iter()
                .any(|entry| matches!(entry, MenuEntry::Command(Command::TogglePurePreview))),
            "纯预览页必须在查看菜单里"
        );
        assert!(
            commands::table()
                .iter()
                .any(|meta| meta.command == Command::TogglePurePreview),
            "纯预览页必须在命令面板的表里"
        );
        let meta = commands::meta(Command::TogglePurePreview);
        assert_eq!(meta.label, "纯预览页");
        assert_eq!(meta.accel, "Ctrl+Shift+Alt+V");
        assert_eq!(
            meta.key,
            Some(crate::commands::KeyChord {
                vk: 0x56,
                ctrl: true,
                shift: true,
                alt: true,
            }),
            "快捷键必须与 accel 一致"
        );
        // 查看菜单仍然是 15 项上界（`the_longest_menu_is_short_enough_to_fit`）。
        assert_eq!(VIEW_ITEMS.len(), 15);
    }

    #[test]
    fn menu_items_only_name_commands_that_exist_in_the_table() {
        // 菜单里写一个 `Command` 变体但表里没有 → `commands::meta` panic；
        // 这条测试在单测阶段就把它跑一遍。
        for def in MENUS.iter() {
            for entry in def.items {
                if let MenuEntry::Command(c) = entry {
                    let _ = commands::meta(*c);
                }
            }
        }
    }

    #[test]
    fn the_longest_menu_is_short_enough_to_fit_without_scrolling() {
        // FR-8.4.8：最长一张 ≤ 15 项，理论上界远小于客户区高度。
        //
        // 14 是切片 D2 之后的上界（编辑菜单加了三条行操作）；切片 F3 给「查看」
        // 加了「导入主题…」（15）。再加项之前先看这条：弹出层没有滚动，高过
        // 客户区就只能靠 `popup_layout` 夹紧 —— 那会让最后几行既点不到也看不见
        // （就是「静默丢失」）。
        let longest = MENUS
            .iter()
            .map(|m| m.items.len())
            .max()
            .unwrap_or(0);
        assert!(longest <= 15, "最长菜单有 {longest} 行（要 ≤ 15）");
        let height = longest as i32 * POPUP_ROW_H + 3 * POPUP_SEP_H;
        assert!(height < 400, "最长的弹出层估算 {height} px（要 < 400）");
    }

    /// **切片 D1**：正文右键菜单必须恰好是路线图列的那九条（+ 三条行操作）。
    #[test]
    fn the_body_context_menu_has_the_nine_items_the_roadmap_lists() {
        let ctx = CommandContext {
            has_doc: true,
            has_selection: true,
            has_path: true,
            comment: true,
            ..CommandContext::default()
        };
        let rows = body_context_rows(&ctx);
        let commands: Vec<Command> = rows.iter().filter_map(|r| r.command).collect();
        for want in [
            Command::Cut,
            Command::Copy,
            Command::Paste,
            Command::SelectAll,
            Command::GotoLine,
            Command::Find,
            Command::Replace,
            Command::CopyFullPath,
            Command::OpenContainingFolder,
        ] {
            assert!(commands.contains(&want), "右键菜单缺 {want:?}");
        }
        assert!(rows.iter().all(|r| r.is_enabled_item() || r.kind == PopupRowKind::Separator));
        // 菜单条高度：12 条命令（九项 + 三条行操作）+ 3 分隔线仍能装进 400 px
        // 的最小窗口。
        assert_eq!(commands.len(), 12, "正文右键菜单的命令行数");
        let height = 12 * POPUP_ROW_H + 3 * POPUP_SEP_H;
        assert!(height < 400, "右键菜单估算 {height} px（要 < 400）");
    }

    /// **F3-1**：四种目标的树右键菜单各自不同 —— 文件 / 目录 / 根 / 空白。
    ///
    /// 四种情形喂同一个 `tree_context_rows`，断言的是**每项的可用态**而不是行数：
    /// 行集是静态的（八项 + 三分隔），差别全在 enabled / reason 上。
    #[test]
    fn the_tree_context_menu_differs_for_file_directory_root_and_gap() {
        let enabled_of = |rows: &[PopupRow], command: Command| {
            rows.iter()
                .find(|r| r.command == Some(command))
                .map(|r| r.enabled)
                .unwrap_or(false)
        };
        let base = CommandContext {
            sidebar_open: true,
            has_doc: true,
            has_workspace: true,
            ..CommandContext::default()
        };

        // 空白（没有目标）：只有「刷新文件树」可用。
        let gap = tree_context_rows(&base);
        assert_eq!(
            gap.iter().filter(|r| r.command.is_some()).count(),
            12,
            "十二项始终在菜单里（八项只读 + 新建两项 + 重命名 + 删除；禁用比消失更容易理解）"
        );
        assert!(
            !enabled_of(&gap, Command::TreeRename),
            "没有目标就没有可重命名的项"
        );
        assert!(
            enabled_of(&gap, Command::TreeNewFile),
            "没目标也能新建（建在第一个根里）"
        );
        assert!(enabled_of(&gap, Command::TreeRefresh), "空白处也能刷新");
        for command in [
            Command::TreeOpen,
            Command::TreeOpenPurePreview,
            Command::TreeCopyPath,
            Command::TreeCopyRelativePath,
            Command::TreeRevealInExplorer,
            Command::TreeAddAsRoot,
            Command::TreeCollapseSubtree,
        ] {
            assert!(!enabled_of(&gap, command), "{command:?} 没目标时该禁用");
        }
        assert_eq!(
            gap.iter()
                .find(|r| r.command == Some(Command::TreeOpen))
                .and_then(|r| r.reason.as_deref()),
            Some("先在文件树里右键选一项"),
            "禁用的原因要画在行右端"
        );
        // 数据半边：每一个禁用项都必须带原因（绘制半边由正文右键菜单那条像素断言
        // 覆盖 —— 两者共用同一段渲染代码 `right_text` / `PopupRow.reason`）。
        for (label, rows) in [("空白", &gap), ("文件", &tree_context_rows(&CommandContext { tree_has_target: true, ..base }))] {
            for row in rows.iter().filter(|r| r.command.is_some() && !r.enabled) {
                assert!(
                    row.reason.is_some(),
                    "{label}目标的 {:?} 禁用了却没写原因",
                    row.command
                );
            }
        }

        // 文件：打开 / 纯预览 / 两种复制 / 资源管理器可用；加根与折叠不可用。
        let file = tree_context_rows(&CommandContext {
            tree_has_target: true,
            ..base
        });
        assert!(enabled_of(&file, Command::TreeOpen));
        assert!(enabled_of(&file, Command::TreeOpenPurePreview));
        assert!(enabled_of(&file, Command::TreeCopyPath));
        assert!(enabled_of(&file, Command::TreeCopyRelativePath));
        assert!(enabled_of(&file, Command::TreeRevealInExplorer));
        assert!(!enabled_of(&file, Command::TreeAddAsRoot));
        assert!(!enabled_of(&file, Command::TreeCollapseSubtree));

        // 目录（不是根、展开着）：加根与折叠可用；复制路径 / 纯预览不可用。
        let dir = tree_context_rows(&CommandContext {
            tree_has_target: true,
            tree_target_is_dir: true,
            tree_target_expanded: true,
            ..base
        });
        assert!(enabled_of(&dir, Command::TreeAddAsRoot));
        assert!(enabled_of(&dir, Command::TreeCollapseSubtree));
        assert!(!enabled_of(&dir, Command::TreeCopyPath));

        // 根：不能再「加为根」。
        let root = tree_context_rows(&CommandContext {
            tree_has_target: true,
            tree_target_is_dir: true,
            tree_target_is_root: true,
            tree_target_expanded: true,
            ..base
        });
        assert!(!enabled_of(&root, Command::TreeAddAsRoot));
        assert_eq!(
            root.iter()
                .find(|r| r.command == Some(Command::TreeAddAsRoot))
                .and_then(|r| r.reason.as_deref()),
            Some("它已经是工作区根")
        );
    }

    /// **切片 D1**：只读文档下，右键菜单里的可编辑项**全部禁用**且原因可见。
    #[test]
    fn a_readonly_document_disables_every_editing_row_with_a_visible_reason() {
        let ctx = CommandContext {
            has_doc: true,
            has_selection: true,
            has_path: true,
            readonly: true,
            ..CommandContext::default()
        };
        let rows = body_context_rows(&ctx);
        for command in [
            Command::Cut,
            Command::Paste,
            Command::LineDuplicate,
            Command::LineDelete,
        ] {
            let row = rows
                .iter()
                .find(|r| r.command == Some(command))
                .unwrap_or_else(|| panic!("右键菜单缺 {command:?}"));
            assert!(!row.enabled, "{command:?} 在只读文档上必须禁用");
            let reason = row.reason.expect("禁用项必须带原因");
            assert!(reason.contains("只读"), "原因要说清是只读：{reason}");
            // 原因会画在该行的右端（`right_text`），所以它是**可见**的。
            assert_eq!(right_text(row), reason);
        }
        // 只读**不**影响「复制 / 全选 / 查找 / 复制路径」。
        for command in [Command::Copy, Command::SelectAll, Command::Find, Command::CopyFullPath] {
            let row = rows.iter().find(|r| r.command == Some(command)).unwrap();
            assert!(row.enabled, "{command:?} 不该被只读禁用");
            assert!(row.reason.is_none(), "可用项不该有原因");
        }
    }

    /// **切片 D1**：没有路径 / 没有选区 / 没有注释前缀时，原因各不相同。
    #[test]
    fn each_disabled_row_carries_its_own_reason() {
        let ctx = CommandContext {
            has_doc: true,
            has_selection: false,
            has_path: false,
            comment: false,
            ..CommandContext::default()
        };
        let rows = body_context_rows(&ctx);
        let reason = |c: Command| {
            rows.iter()
                .find(|r| r.command == Some(c))
                .and_then(|r| r.reason)
                .unwrap_or_else(|| panic!("{c:?} 必须禁用并给原因"))
        };
        assert!(reason(Command::Copy).contains("选中"));
        assert!(reason(Command::OpenContainingFolder).contains("路径"));
        assert!(reason(Command::ToggleComment).contains("注释"));
    }

    #[test]
    fn bar_layout_is_one_equal_item_per_menu_and_they_never_overlap() {
        let region = Rect {
            left: 0,
            top: 30,
            right: 1024,
            bottom: 54,
        };
        let layout = bar_layout(region, 1.0);
        assert_eq!(layout.items.len(), MENUS.len());
        for w in layout.items.windows(2) {
            assert_eq!(w[0].rect.right, w[1].rect.left, "相邻项必须紧贴");
        }
        assert_eq!(layout.items[0].rect.left, region.left);
        // 200% 下宽度也按比例放大。
        let hi = bar_layout(region, 2.0);
        assert_eq!(hi.items[0].rect.width(), BAR_ITEM_W * 2);
        // 极窄窗口：矩形被夹到 region.right，仍然不越界。
        let narrow = Rect {
            left: 0,
            top: 0,
            right: 100,
            bottom: 24,
        };
        for item in bar_layout(narrow, 1.0).items {
            assert!(item.rect.right <= 100, "菜单项越出客户区");
        }
    }

    #[test]
    fn hit_bar_finds_exactly_one_item_per_x() {
        let region = Rect {
            left: 0,
            top: 0,
            right: 640,
            bottom: 24,
        };
        let layout = bar_layout(region, 1.0);
        for (i, item) in layout.items.iter().enumerate() {
            assert_eq!(hit_bar(&layout, item.rect.left + 1, 5), Some(i));
        }
        assert_eq!(hit_bar(&layout, 10_000, 5), None);
    }

    #[test]
    fn rows_follow_the_frozen_context() {
        let mut c = ctx();
        c.can_undo = false;
        let edit = rows(1, &c);
        let undo = edit
            .iter()
            .find(|r| r.command == Some(Command::Undo))
            .unwrap();
        assert!(!undo.enabled, "撤销深度为 0 时必须禁用");
        let select = rows(1, &c);
        let copy = select
            .iter()
            .find(|r| r.command == Some(Command::Copy))
            .unwrap();
        assert!(copy.enabled, "有选区时复制可用");
        let search = rows(3, &c);
        let next = search
            .iter()
            .find(|r| r.command == Some(Command::FindNext))
            .unwrap();
        assert!(!next.enabled, "搜索条没开时「下一处」必须禁用");
    }

    #[test]
    fn first_enabled_skips_separators_and_disabled_rows_and_wraps() {
        let mut c = ctx();
        c.can_undo = false;
        c.can_redo = true;
        let edit = rows(1, &c);
        // 第 0 行是禁用（Undo），第 1 行可用（Redo）。
        assert_eq!(first_enabled(&edit, 0, 1), Some(1));
        assert_eq!(first_enabled(&edit, 2, 1), Some(3), "跳过分隔线");
        // 反向从 0 开始会环绕到最后一个可用项。
        assert!(first_enabled(&edit, 0, -1).is_some());
    }

    #[test]
    fn popup_layout_never_escapes_the_client_and_flips_up_at_the_bottom() {
        let client = Rect {
            left: 0,
            top: 0,
            right: 640,
            bottom: 400,
        };
        let rows = rows(3, &ctx()); // 搜索菜单（最长）
        // 正常：在菜单栏下面。
        let anchor = Rect {
            left: 180,
            top: 0,
            right: 240,
            bottom: 24,
        };
        let normal = popup_layout(anchor, &rows, client, 1.0);
        assert!(normal.rect.left >= 0 && normal.rect.right <= 640);
        assert!(normal.rect.top >= 24);
        assert!(normal.rect.bottom <= 400);
        // 靠右下：右缘内收、下缘上翻。
        let low = Rect {
            left: 620,
            top: 360,
            right: 640,
            bottom: 384,
        };
        let flipped = popup_layout(low, &rows, client, 1.0);
        assert!(flipped.rect.right <= 640, "右缘必须内收");
        assert!(flipped.rect.bottom <= 384, "下缘必须上翻到锚点之上");
        assert!(flipped.rect.top >= 0);
    }

    #[test]
    fn popup_rows_stay_inside_the_popup_and_are_half_open() {
        let client = Rect {
            left: 0,
            top: 0,
            right: 640,
            bottom: 400,
        };
        let anchor = Rect {
            left: 0,
            top: 0,
            right: 60,
            bottom: 24,
        };
        let layout = popup_layout(anchor, &rows(0, &ctx()), client, 1.0);
        for (i, r) in layout.rows.iter().enumerate() {
            assert!(r.rect.top >= layout.rect.top);
            assert!(r.rect.bottom <= layout.rect.bottom);
            assert_eq!(r.row, i);
            assert!(r.rect.left >= layout.rect.left + 1);
            assert!(r.rect.right <= layout.rect.right - 1);
        }
    }

    #[test]
    fn hit_popup_distinguishes_rows_inside_and_outside() {
        let client = Rect {
            left: 0,
            top: 0,
            right: 640,
            bottom: 400,
        };
        let anchor = Rect {
            left: 0,
            top: 0,
            right: 60,
            bottom: 24,
        };
        let layout = popup_layout(anchor, &rows(0, &ctx()), client, 1.0);
        let first = layout.rows[0].rect;
        assert_eq!(
            hit_popup(&layout, first.left + 2, first.top + 2),
            PopupHit::Item(0)
        );
        assert_eq!(
            hit_popup(&layout, layout.rect.right - 1, layout.rect.top + 1),
            PopupHit::Inside
        );
        assert_eq!(hit_popup(&layout, 1000, 1000), PopupHit::Outside);
    }

    #[test]
    fn esc_walks_from_popup_to_bar_to_document() {
        let mut s = MenuState::default();
        s.open_popup(1, ctx(), true);
        assert_eq!(key(&s, 0x1B, false, false, false), MenuKey::ToBar);
        s.focus = Focus::MenuBar;
        assert_eq!(key(&s, 0x1B, false, false, false), MenuKey::CloseAll);
        s.close();
        assert_eq!(s.focus, Focus::Document);
        assert!(s.freeze.is_none());
    }

    #[test]
    fn arrows_moves_and_enter_runs_the_highlighted_command() {
        let mut s = MenuState::default();
        s.open_popup(1, ctx(), true);
        assert_eq!(key(&s, 0x28, false, false, false), MenuKey::MoveRow(1));
        assert_eq!(key(&s, 0x26, false, false, false), MenuKey::MoveRow(-1));
        assert_eq!(key(&s, 0x27, false, false, false), MenuKey::SwitchMenu(1));
        assert_eq!(key(&s, 0x25, false, false, false), MenuKey::SwitchMenu(-1));
        // 第 0 行是 Undo（可用）。
        assert_eq!(
            key(&s, 0x0D, false, false, false),
            MenuKey::Command(Command::Undo)
        );
    }

    #[test]
    fn the_menu_layer_swallows_typing_and_passes_through_four_special_keys() {
        let mut s = MenuState::default();
        s.open_bar(ctx());
        // 普通字符键被吞。
        assert_eq!(key(&s, 0x41, false, false, false), MenuKey::Swallow);
        // Ctrl+Shift+F/O/V 放行给 key_ops。
        assert_eq!(key(&s, 0x46, true, true, false), MenuKey::PassThrough);
        assert_eq!(key(&s, 0x4F, true, true, false), MenuKey::PassThrough);
        assert_eq!(key(&s, 0x56, true, true, false), MenuKey::PassThrough);
        // Alt+F4 / Alt+Space / Alt+Tab 交回系统。
        assert_eq!(key(&s, 0x73, false, false, true), MenuKey::PassThrough);
        assert_eq!(key(&s, 0x20, false, false, true), MenuKey::PassThrough);
        assert_eq!(key(&s, 0x09, false, false, true), MenuKey::PassThrough);
    }

    #[test]
    fn bar_arrows_and_enter_do_not_escape_the_top_level_menus() {
        let mut s = MenuState::default();
        s.open_bar(ctx());
        assert_eq!(key(&s, 0x25, false, false, false), MenuKey::MoveBar(-1));
        assert_eq!(key(&s, 0x27, false, false, false), MenuKey::MoveBar(1));
        assert_eq!(key(&s, 0x28, false, false, false), MenuKey::OpenSelected);
        assert_eq!(key(&s, 0x0D, false, false, false), MenuKey::OpenSelected);
    }

    #[test]
    fn freezing_means_later_context_changes_do_not_affect_rows() {
        let mut c = ctx();
        let mut s = MenuState::default();
        s.open_popup(1, c, true);
        // 打开之后上下文变了（例如撤销栈空了）—— 冻结的那一份不该跟着变。
        c.can_undo = false;
        let frozen = s.freeze.unwrap();
        assert!(!c.can_undo, "活上下文已经变成「不能撤销」");
        let edit = rows(1, &frozen);
        assert!(edit[0].enabled, "冻结上下文里 Undo 仍然可用");
    }

    #[test]
    fn every_menu_has_at_least_one_enabled_item_in_a_normal_context() {
        let c = ctx();
        for (i, def) in MENUS.iter().enumerate() {
            let rows = rows(i, &c);
            assert!(
                rows.iter().any(|r| r.is_enabled_item()),
                "{} 菜单里没有任何可用项",
                def.label
            );
        }
    }
}
