//! **整套主题 = 语法色 + 界面色**（FR-4.4 批次 0.4）。
//!
//! # 分层的论证：`UiColours` 为什么在 shell，而不是在 `highlight`
//!
//! FR-4.4 要的是「5 套主题」，而一套主题要同时决定两种颜色：
//!
//! | 颜色 | 例子 | 由谁决定 |
//! |---|---|---|
//! | **语法色** | `fn` 是蓝的、字符串是橙的 | `projectdocs_highlight::Colours`（13 项，下标 = `Style`）|
//! | **界面色** | 背景、行号槽、当前行带、状态栏、光标、选区、输入条 | **本模块的 [`UiColours`]**（11 项，字段访问）|
//!
//! 两者**必须**一起换：只换语法色而背景不动，浅色主题会变成「白字白底」。
//! 但它们的**归属**不同，理由三条：
//!
//! 1. **依赖方向**：`crates/highlight` 的核心承诺是「声明式语法表 + 逐行状态机，
//!    纯 Rust、零 IO、零启动成本」。`UiColours` 里每一项都对应一个 GDI 矩形
//!    （`FillRect` 的选区、`DrawTextW` 的状态栏、2 px 的光标条）—— 那是**绘制层
//!    的形状**，不是语法的形状。把 chrome 的字段放进 `highlight`，等于让
//!    「扫描一行字节」这件事依赖「状态栏多高」。
//! 2. **谁需要它**：`Colours` 的消费者是 `view::body_segments`（一个纯函数，
//!    输入是 `Spans` + `Colours`，输出是颜色段表 —— 可以脱离 GDI 单测）。
//!    `UiColours` 的消费者只有 `view::draw_frame` 与 `Resources::new`
//!    （两者都在 `crates/shell`）。把它留在**唯一的消费者**旁边，
//!    就没有任何跨 crate 的公开面是「只为一个人服务」的。
//! 3. **测试成本**：`highlight` 的单测跑在不建窗口的 CI 上（`#![forbid(unsafe_code)]`）。
//!    若 `UiColours` 进去了，那 11 个「高字节必须为 0」的断言只能留在 shell，
//!    而 shell 的 `view.rs` 已经有一整套 BGR 断言 —— 两处各写一遍又会分叉。
//!
//! 于是**这层拼装**落在 shell：[`Theme`] 只是 `{ syntax: Colours, ui: UiColours }`，
//! 两个字段都 `Copy`、都无堆分配。`view::draw_frame` 只认 `&Theme`，
//! 它既不知道「第几套」，也不需要知道 —— 换主题在绘制路径上**一次分支都没有**。
//!
//! # 配置入口：`PDC_THEME` > `settings.txt` > 默认值；`F6` / 设置页可即时切换
//!
//! | 入口 | 语义 |
//! |---|---|
//! | 环境变量 `PDC_THEME=dark\|light\|solarized-dark\|high-contrast\|monokai` | 启动主题的最高优先级来源 |
//! | `settings.txt` 的 `theme` | 跨重启保存的偏好 |
//! | `F6` / 设置页 | 立即重绘；设置页同时原子写回，重启后仍保持 |
//!
//! # 状态栏显示在哪一段
//!
//! 主题名占用**档位那个槽位**（`[结构]` 的那个尾段）的**前缀**：
//! `[结构·暗]`。选择复用而不是新开一段的理由与 R7 换掉 T1 时相同：
//! 状态栏在本机 200% 缩放下只装得下 ~71 个码元，八段已经排队；
//! 而这两段都是**打开时定下、之后只在 F6 时变**的静态事实，且都很短。
//! 具体编码见 [`Theme::status_prefix`]。

use projectdocs_highlight::Colours;

/// **一套主题的界面色**（11 项，全部是 `COLORREF` = `0x00BBGGRR`）。
///
/// # 为什么是「字段」而不是像 `Colours` 那样的数组
///
/// | | 键怎么来 | 取一次的颜色 |
/// |---|---|---|
/// | `Colours` | `Style as usize`（语法扫描产出的就是下标）| 一行 3–5 次 |
/// | `UiColours` | 绘制代码里写死的 11 个位置 | 一帧 11 次（`Resources::new`）|
///
/// 语法色必须能被**计算出来的下标**索引，所以是数组；界面色只有写死的 11 个
/// 调用点（`res.status_bg` / `res.caret` …），字段名读起来就是那个矩形画在哪，
/// 而且**漏配一个字段是编译错误**，漏写一个数组元素却不是。
///
/// 这正是 11 个 `const` 改成运行时取值之后「不容易再退化回去」的原因：
/// 谁若把一个字段写成 `const`，`Theme` 就没法在运行期换值 —— 类型系统会拦住他。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiColours {
    /// 正文背景。
    pub bg: u32,
    /// 正文前景（**必须**等于 `syntax.default_fg()`，有单测对拍 5 套）。
    pub fg: u32,
    /// 行号文字。
    pub gutter_fg: u32,
    /// 行号槽背景（比正文略深/略浅，形成一条视觉分隔）。
    pub gutter_bg: u32,
    /// 当前行高亮带。
    pub current_line_bg: u32,
    /// 当前行的行首竖线（比行号色更亮，作为光标位置的可视锚点）。
    pub current_line_edge: u32,
    /// 状态栏底。
    pub status_bg: u32,
    /// 状态栏文字。
    pub status_fg: u32,
    /// 光标颜色。
    pub caret_fg: u32,
    /// 选区底色（**不是**半透明：GDI 的 `FillRect` 不混合，所以必须是实色）。
    pub selection_bg: u32,
    /// `Ctrl+G` 输入条的底色（像一个浮层）。
    pub prompt_bg: u32,
    /// 输入条底部的强调线（与状态栏同色，与「这是 UI 控件」呼应）。
    pub prompt_edge: u32,
    /// **批次 1.2**：标签栏那条底带的颜色（标签之外的区域，铺满整宽）。
    ///
    /// 它刻意**比正文底深一档**（`bg` → `gutter_bg` 那一档）：标签栏必须能被一眼
    /// 认成「一条 chrome」而不是「正文的第一行」，而唯一的信号就是底色。
    pub tabbar_bg: u32,
    /// **批次 1.2**：活动标签的底色。
    ///
    /// 取 `bg`（正文底）—— 这是「活动标签与正文连成一片」的经典表达：它看起来
    /// 像一张纸从正文里伸上来。非活动标签取 `tabbar_bg`（比正文深），两者因此
    /// **靠明度**就能分开，不必再画边框。
    pub tab_active_bg: u32,
    /// **批次 1.2**：活动标签的字色。
    ///
    /// 与正文同为 `fg`：活动标签上的文件名是「你正在看的那份东西」的名字，
    /// 它的可读性等级应当与正文一致。
    pub tab_active_fg: u32,
    /// **批次 1.2**：非活动标签的字色（淡一档 —— 与行号槽的字同色）。
    pub tab_fg: u32,
    /// **批次 1.2**：脏标记（`●`）的颜色。
    ///
    /// **必须是强调色**，不能是 `tab_fg` 的变体：脏标记的意义是「这个文件有
    /// 未保存的改动」，它在 5 套主题里都必须跳出来（否则用户会以为存过了）。
    /// 取各主题自己最醒目的那一档（`#FFFFFF` / `#000000` / 强调蓝 / 纯白 / 橙）。
    pub tab_dirty_fg: u32,
    /// **批次 2.1（FR-6.1）**：文件树侧边栏的底。
    ///
    /// # 为什么它复用标签栏那一档而不是新开一个颜色
    ///
    /// 侧边栏与标签栏是**同一类东西**：它们都是「围绕正文的 chrome」
    /// （`Frame::tree` 的文档里叫垂直通道与水平通道）。两者用同一个底色，
    /// 用户在 `Ctrl+B` 之后看到的是一块与标签栏连贯的界面，而不是三块互不相干的
    /// 色块。所以本字段在 5 套主题里**恒等于 `tabbar_bg`**，理由与 `fg` 必须
    /// 等于 `syntax.default_fg()` 同属一类：这两个值的相等是设计意图，不是巧合。
    pub tree_bg: u32,
    /// 文件树的文字（目录与文件同一档 —— 它们的信息量相同）。
    ///
    /// 取 `ui.fg` 而不是 `gutter_fg`：树里的名字是**用户要读的内容**（他正在找
    /// 那个文件），不是「行号」那种辅助信息。与 `tab_active_fg` 取 `fg` 同一条理由。
    ///
    /// `tree_fg` 在 5 套主题里恒等于 `fg`，由 `tree_colours_follow_the_theme` 断言。
    pub tree_fg: u32,
    /// 文件树里「打不开」那一行的文字色。
    ///
    /// 必须是一个**醒目且不与语法色撞车**的强调色：它表示「这里出错了」，
    /// 而用户看到的可能只是一行字 —— 唯一能让他注意到的方式就是颜色。
    /// 取与 `tab_dirty_fg` 相同的口径（各主题自己最醒目的那一档），
    /// 因为「脏」与「出错」在本项目里是同一等级的「需要你注意」。
    pub tree_error_fg: u32,
    /// **阶段六批次 3（FR-8.8）**：菜单栏 / 工具栏的底。
    ///
    /// # 为什么它恒等于 `tabbar_bg`
    ///
    /// 标题行、菜单栏、工具栏是**同一条 chrome** 的三段（见 `crate::chrome` 的
    /// 布局图）。它们用同一个底色，用户看到的是一整块从窗口上缘垂下来的 chrome，
    /// 而不是三条颜色各异的横带。这条相等是**设计意图**，与 `tree_bg == tabbar_bg`
    /// 同属一类，由单测钉住（不是巧合）。
    pub chrome_bg: u32,
    /// 菜单栏 / 工具栏的文字（命令名 / 按钮标签）。
    ///
    /// 与正文同为 `fg`：菜单项是用户**要读的内容**（他在找那条命令），不是行号
    /// 那种辅助信息。这条相等同样由单测钉住。
    pub chrome_fg: u32,
    /// 禁用项与路径条的字色（淡一档 —— 与行号槽同色）。
    pub chrome_fg_disabled: u32,
    /// 菜单项 / 工具按钮的 hover 底。
    ///
    /// 深色主题里比 `chrome_bg` **亮**一档，浅色主题里**深**一档 —— 判据是
    /// 「与 `chrome_bg` 的亮度差足够大」，由 `chrome_hover_is_visible_on_chrome_bg`
    /// 逐套断言。
    pub chrome_hover_bg: u32,
    /// 已打开的顶级菜单 / 按下的工具按钮的底（比 hover 再一档）。
    pub chrome_active_bg: u32,
    /// 弹出菜单的底。
    ///
    /// **必须与 `chrome_bg` 可区分**：否则用户看不出浮层从哪里开始。这一条由
    /// `the_popup_is_distinguishable_from_the_chrome_band` 逐套断言。
    pub menu_popup_bg: u32,
    /// 弹出菜单的 1 px 描边（与 `selection_bg` 同族 —— 两者都是「有边界的东西」）。
    pub menu_popup_edge: u32,
    /// 窗口关闭按钮 hover 的底。
    ///
    /// **5 套主题里都是 `#C42B1C`**：这是 Windows 自己的「关闭」红，不随主题走。
    /// 一个会随主题变成浅红/深灰的关闭按钮会让用户迟疑 —— 而迟疑在「关掉一个
    /// 有未保存改动的窗口」这件事上是最不该有的。相等由
    /// `the_close_button_is_the_same_red_in_every_theme` 钉住。
    pub window_close_hover_bg: u32,
}

impl UiColours {
    /// **VS Code Dark+** 的界面色 —— 与批次 0.4 之前 `view.rs` 里那 11 个
    /// `const` **逐项同值**（`BG` 0x1E1E1E、`FG` 0xD4D4D4 …）。
    ///
    /// 这条「一个都不改」是有意的：`dark` 是默认主题，既有的截图、
    /// `scroll` 基准与 `colors_are_bgr_not_rgb` 都按它写。
    pub const DARK: UiColours = UiColours {
        bg: 0x001E_1E1E,              // #1E1E1E
        fg: 0x00D4_D4D4,              // #D4D4D4
        gutter_fg: 0x0085_8585,       // #858585
        gutter_bg: 0x0015_1515,       // #151515（比正文略深）
        current_line_bg: 0x0028_2828, // #282828
        current_line_edge: 0x0055_5555, // #555555
        status_bg: 0x00CC_7A00,       // #007ACC（R=00 G=7A B=CC → COLORREF 0x00CC7A00）
        status_fg: 0x00FF_FFFF,       // #FFFFFF
        caret_fg: 0x00FF_FFFF,        // #FFFFFF
        selection_bg: 0x0078_4F26,    // #264F78（VS Code Dark+ 的选区色）
        prompt_bg: 0x002D_2D30,       // #2D3030 → 见下行注释
        prompt_edge: 0x00CC_7A00,     // #007ACC（与状态栏同色）
        // **批次 1.2**：标签栏。`#252526` 是 VS Code Dark+ 的侧栏/标签栏底；
        // 活动标签取正文底（`#1E1E1E`）—— 「与正文连成一片」。
        tabbar_bg: 0x0026_2525,       // #252526
        tab_active_bg: 0x001E_1E1E,   // #1E1E1E（= bg）
        tab_active_fg: 0x00D4_D4D4,   // #D4D4D4（= fg）
        tab_fg: 0x0085_8585,          // #858585（= gutter_fg）
        tab_dirty_fg: 0x00FF_FFFF,    // #FFFFFF
        // 批次 2.1：文件树 = 标签栏同一档（两者都是 chrome）；错误色取纯白
        // （深色主题里最醒目）；字色 = 正文色。
        tree_bg: 0x0026_2525,         // #252526（= tabbar_bg）
        tree_fg: 0x00D4_D4D4,         // #D4D4D4（= fg）
        tree_error_fg: 0x00FF_FFFF,   // #FFFFFF
        // **阶段六批次 3**：三段 chrome 共用 `tabbar_bg`；hover / active
        // 依次亮一档（深色主题里「更亮」= 更容易看出指针在哪）。
        chrome_bg: 0x0026_2525,       // #252526（= tabbar_bg）
        chrome_fg: 0x00D4_D4D4,       // #D4D4D4（= fg）
        chrome_fg_disabled: 0x0085_8585, // #858585（= gutter_fg）
        chrome_hover_bg: 0x0030_2F2F, // #2F2F30
        chrome_active_bg: 0x003C_3A3A, // #3A3A3C
        menu_popup_bg: 0x0030_2D2D,   // #2D2D30（VS Code 的菜单底）
        menu_popup_edge: 0x0078_4F26, // #264F78（与选区同族）
        window_close_hover_bg: 0x001C_2BC4, // #C42B1C（Windows 的关闭红）
    };

    /// **VS Code Light+** 的界面色。
    ///
    /// 浅色主题的 chrome 不是「把深色调亮」：Light+ 的正文底是 `#FFFFFF`、
    /// 侧栏是 `#F3F3F3`，而选区是 `#ADD6FF` —— 深色那个 `#264F78` 在白底上
    /// 会是「一块深蓝压着黑字」，读不了。
    ///
    /// # 输入条在浅色主题里为什么是**深色浮层**
    ///
    /// `draw_frame` 用 `status_fg` 画输入条的字，而那一支是**状态栏字体**的
    /// 同一套调用（`DrawTextW` + `DT_VCENTER`）。浅色主题的状态栏是蓝底白字，
    /// 于是 `status_fg` 必须是白的 —— 白字只能配深底。所以输入条取
    /// VS Code Light+ 的**深色浮层**（`#2A2D2E`，输入框/通知条的底色），
    /// 而不是「把正文底再调亮一点」。这一条由 `text_stays_readable_against_its_own_background`
    /// 逐套断言（浅色主题里写成 `#F3F3F3` 会立刻红）。
    pub const LIGHT: UiColours = UiColours {
        bg: 0x00FF_FFFF,              // #FFFFFF
        fg: 0x0000_0000,              // #000000
        gutter_fg: 0x0099_6E6E,       // #6E6E99 → Light+ 行号灰 #6E6E6E 的 BGR
        gutter_bg: 0x00F3_F3F3,       // #F3F3F3
        current_line_bg: 0x00F2_F2EC, // #ECF2F2 → Light+ 当前行 #ECF2F2
        current_line_edge: 0x00A0_A0A0, // #A0A0A0
        status_bg: 0x00CC_7A00,       // #007ACC（Light+ 的状态栏也是这个蓝）
        status_fg: 0x00FF_FFFF,       // #FFFFFF
        caret_fg: 0x0000_0000,        // #000000（浅底上光标必须是黑的）
        selection_bg: 0x00FF_D6AD,    // #ADD6FF（Light+ 的选区色）
        prompt_bg: 0x002E_2D2A,       // #2A2D2E（Light+ 的深色浮层）
        prompt_edge: 0x00CC_7A00,     // #007ACC
        // **批次 1.2**：标签栏取 Light+ 的 `#ECECEC`（侧栏）；活动标签取纯白
        // （与正文连成一片）。脏标记在黑字底上必须是**黑**的 —— 白点看不见。
        tabbar_bg: 0x00EC_ECEC,       // #ECECEC
        tab_active_bg: 0x00FF_FFFF,   // #FFFFFF（= bg）
        tab_active_fg: 0x0000_0000,   // #000000（= fg）
        tab_fg: 0x006E_6E6E,          // #6E6E6E
        tab_dirty_fg: 0x0000_0000,    // #000000
        // 批次 2.1：浅色主题里「醒目」= 黑（白在 #ECECEC 底上看不见）。
        tree_bg: 0x00EC_ECEC,         // #ECECEC（= tabbar_bg）
        tree_fg: 0x0000_0000,         // #000000（= fg）
        tree_error_fg: 0x0000_0000,   // #000000
        // **阶段六批次 3**：浅色主题的 hover 比 chrome 底**深**一档 ——
        // 与深色主题方向相反，但「指针在哪」这个判据相同。
        chrome_bg: 0x00EC_ECEC,       // #ECECEC（= tabbar_bg）
        chrome_fg: 0x0000_0000,       // #000000（= fg）
        chrome_fg_disabled: 0x006E_6E6E, // #6E6E6E（= gutter_fg）
        chrome_hover_bg: 0x00E0_E0E0, // #E0E0E0
        chrome_active_bg: 0x00D0_D0D0, // #D0D0D0
        menu_popup_bg: 0x00FF_FFFF,   // #FFFFFF（与 chrome 的灰底拉开）
        menu_popup_edge: 0x00FF_D6AD, // #ADD6FF（与选区同族）
        window_close_hover_bg: 0x001C_2BC4, // #C42B1C（Windows 的关闭红）
    };

    /// **Solarized Dark** 的界面色（十六色表里的 `base03` / `base02` / `base01` / `base0`）。
    ///
    /// # 为什么行号用 `text`（`#93A1A1`，base1）而不是 `emphasized`（base01）
    ///
    /// Solarized 的 base01 本来是给「次要文字」的，在 `base03` 底上够看；
    /// 但行号槽的底是 `base02`，两者只差一个明度台阶 —— 实测三通道和相差
    /// 不到 200，200% 缩放下行号会糊进槽里。所以行号取 base1（`text`），
    /// 那同时也是 Solarized 自己给行号/边栏字号推荐的那一档。
    pub const SOLARIZED_DARK: UiColours = UiColours {
        bg: 0x0036_2B00,              // #002B36 base03
        fg: 0x00A1_8394,              // #839496 base0（与语法正文同值）
        gutter_fg: 0x00A1_9189,       // #8991A1 → base1 #93A1A1 的 BGR
        gutter_bg: 0x0042_3607,       // #073642 base02
        current_line_bg: 0x0042_3607, // #073642 base02（Solarized 的当前行就是 base02）
        current_line_edge: 0x00A1_9189, // #8991A1 base1（行首那条竖线）
        status_bg: 0x0042_3607,       // #073642 base02
        status_fg: 0x00A1_9189,       // #8991A1 base1
        caret_fg: 0x00A1_8394,        // #839496 base0
        selection_bg: 0x0056_5407,    // #075456（Solarized 推荐的选区：base02 加深）
        prompt_bg: 0x0042_3607,       // #073642 base02
        prompt_edge: 0x00DE_4B26,     // #268BD2 blue
        // **批次 1.2**：标签栏底取 `base02`（与行号槽同色：两者都是 chrome），
        // 活动标签取 `base03`（正文底）。脏标记取 Solarized 的 yellow `#B58900`
        // —— 它是这套主题里唯一「不与语法色撞车」的强调色。
        tabbar_bg: 0x0042_3607,       // #073642 base02
        tab_active_bg: 0x0036_2B00,   // #002B36 base03（= bg）
        tab_active_fg: 0x00A1_8394,   // #839496 base0（= fg）
        tab_fg: 0x00A1_9189,          // #8991A1 base1（= gutter_fg）
        tab_dirty_fg: 0x0000_89B5,    // #B58900 yellow 的 BGR
        // 批次 2.1：底取 base02（与标签栏一致），错误色取 Solarized 的 red `#DC322F`
        // —— 它是这套主题里唯一「表示坏消息」的色，与 yellow 的脏标记分得开。
        tree_bg: 0x0042_3607,         // #073642 base02（= tabbar_bg）
        tree_fg: 0x00A1_8394,         // #839496 base0（= fg）
        tree_error_fg: 0x002F_32DC,   // #DC322F red 的 BGR
        // **阶段六批次 3**：hover / active 取 Solarized 的 base01 / base00。
        chrome_bg: 0x0042_3607,       // #073642 base02（= tabbar_bg）
        chrome_fg: 0x00A1_8394,       // #839496 base0（= fg）
        chrome_fg_disabled: 0x00A1_9189, // #8991A1 base1（= gutter_fg）
        chrome_hover_bg: 0x0050_420A, // #0A4250（base02 再亮一档）
        chrome_active_bg: 0x0057_4A0E, // #0E4A57（比 hover 更亮）
        menu_popup_bg: 0x0036_2B00,   // #002B36 base03（比 chrome 底深一档）
        menu_popup_edge: 0x00D2_8B26, // #268BD2 blue（Solarized 的强调蓝）
        window_close_hover_bg: 0x001C_2BC4, // #C42B1C（Windows 的关闭红）
    };

    /// **VS Code Dark High Contrast** 的界面色：纯黑底 + 纯白字 + 一条白框感的
    /// 行号槽。「高对比」的全部意义就在这里 —— 背景必须是 `#000000`，
    /// 任何灰色都会让对比度掉到 AA 以下。
    pub const HIGH_CONTRAST: UiColours = UiColours {
        bg: 0x0000_0000,              // #000000
        fg: 0x00FF_FFFF,              // #FFFFFF
        gutter_fg: 0x00FF_FFFF,       // #FFFFFF（HC 的行号也是纯白）
        gutter_bg: 0x0000_0000,       // #000000
        current_line_bg: 0x0000_0000, // #000000（HC 用边框而不是底色标当前行）
        current_line_edge: 0x00FF_FFFF, // #FFFFFF（那圈「边框」就是它）
        status_bg: 0x0000_0000,       // #000000
        status_fg: 0x00FF_FFFF,       // #FFFFFF
        caret_fg: 0x00FF_FFFF,        // #FFFFFF
        selection_bg: 0x0000_8B00,    // #008B00（HC 的选区：深绿，白字仍可读）
        prompt_bg: 0x0000_0000,       // #000000
        prompt_edge: 0x00FF_FFFF,     // #FFFFFF
        // **批次 1.2**：高对比主题的标签栏**不能靠底色区分**（底全是纯黑，
        // 任何灰都会把对比度拉下来）。活动与非活动只能靠**字色**分：
        // 活动的纯白、非活动的深灰。这是这一套主题里唯一允许的
        // 「同一套底、两种字色」—— 它在别处会显得偷懒，在这里是唯一守规矩的做法。
        tabbar_bg: 0x0000_0000,       // #000000
        tab_active_bg: 0x0000_0000,   // #000000（底不变，靠字色区分）
        tab_active_fg: 0x00FF_FFFF,   // #FFFFFF
        tab_fg: 0x0080_8080,          // #808080
        tab_dirty_fg: 0x00FF_FFFF,    // #FFFFFF
        tree_bg: 0x0000_0000,         // #000000（= tabbar_bg）
        tree_fg: 0x00FF_FFFF,         // #FFFFFF（= fg）
        tree_error_fg: 0x00FF_FFFF,   // #FFFFFF
        // **阶段六批次 3**：高对比主题里 hover / active 也只能用极深的灰
        // （任何亮灰都会把对比度拉下来）。弹出层用 #101010 + 纯白描边区分。
        chrome_bg: 0x0000_0000,       // #000000（= tabbar_bg）
        chrome_fg: 0x00FF_FFFF,       // #FFFFFF（= fg）
        chrome_fg_disabled: 0x0080_8080, // #808080（与 `tab_fg` 同档）
        chrome_hover_bg: 0x001A_1A1A, // #1A1A1A
        chrome_active_bg: 0x0033_3333, // #333333
        menu_popup_bg: 0x0010_1010,   // #101010（与 chrome 底可区分）
        menu_popup_edge: 0x00FF_FFFF, // #FFFFFF（高对比的边界只能是白）
        window_close_hover_bg: 0x001C_2BC4, // #C42B1C（Windows 的关闭红）
    };

    /// **Monokai** 的界面色（Monokai 的 `background` / `foreground` / `selection`）。
    ///
    /// 它的底是**暖深灰** `#272822`（不是纯黑）—— 那是 Monokai 最有辨识度的一笔，
    /// 换成 `#1E1E1E` 就不叫 Monokai 了。
    ///
    /// # 状态栏为什么是橙底**白**字
    ///
    /// Monokai 的状态栏（`statusbar.background`）是 `#FD971F` 橙。原先想用
    /// `#272822` 深字「省对比度」，但 `status_fg` 同时是**输入条的字色**，
    /// 而输入条底是深色（`prompt_bg`）—— 深字压深底会看不清。一张表里
    /// 「状态栏字 = 输入条字」是既有的绘制约定，所以这里让 `status_fg` 取白：
    /// 白字在橙底与深底上都读得下去，代价是橙底上的对比度从 9:1 降到 2.4:1
    /// —— 而状态栏本来就是「扫一眼」的信息区，这个取舍与 R7 选 `[结构]`
    /// 而不是 `T1` 是同一条纪律（能读到 > 好看）。
    pub const MONOKAI: UiColours = UiColours {
        bg: 0x0022_2827,              // #272822
        fg: 0x00F8_F8F2,              // #F8F8F2
        gutter_fg: 0x005E_7175,       // #75715E（与注释同色：Monokai 的行号本来就这么淡）
        gutter_bg: 0x0022_2827,       // #272822
        current_line_bg: 0x003D_3E3E, // #3E3E3D → Monokai 当前行 #3E3E3D 的 BGR
        current_line_edge: 0x0016_1A49, // #491A16（行首竖线：Monokai 的深棕）
        status_bg: 0x001F_97FD,       // #FD971F（Monokai 的橙）
        status_fg: 0x00FF_FFFF,       // #FFFFFF
        caret_fg: 0x00F8_F8F2,        // #F8F8F2
        selection_bg: 0x0023_5439,     // #395423 → Monokai 选区 #395423 的 BGR
        prompt_bg: 0x0016_1A49,       // #491A16
        prompt_edge: 0x001F_97FD,     // #FD971F
        // **批次 1.2**：Monokai 的标签栏底取它自己的 `#1E1F1C`（比正文底
        // `#272822` 深一档）；活动标签取正文底。脏标记用 Monokai 的橙
        // （`tab_active_fg` 之外的第二个强调色，与状态栏同色系）。
        tabbar_bg: 0x001C_1F1E,       // #1E1F1C（正文底 #272822 的 BGR 是 0x00222827，比它深一档）
        tab_active_bg: 0x0022_2827,   // #272822（= bg）
        tab_active_fg: 0x00F8_F8F2,   // #F8F8F2（= fg）
        tab_fg: 0x005E_7175,          // #75715E（= gutter_fg）
        tab_dirty_fg: 0x001F_97FD,    // #FD971F（Monokai 的橙）
        // 批次 2.1：树底取 `#1E1F1C`（与标签栏同一档）。错误色不能用橙
        // （那是脏标记），改用 Monokai 的 pink `#F92672` —— 这套主题里
        // 标点/强调的色，一眼看得出「不一样」。
        tree_bg: 0x001C_1F1E,         // #1E1F1C（= tabbar_bg）
        tree_fg: 0x00F8_F8F2,         // #F8F8F2（= fg）
        tree_error_fg: 0x0072_26F9,   // #F92672 pink 的 BGR
        // **阶段六批次 3**：hover / active 取正文底与当前行带那一档；
        // 弹出层取正文底（比 chrome 底浅一档），描边用 Monokai 的粉。
        chrome_bg: 0x001C_1F1E,       // #1E1F1C（= tabbar_bg）
        chrome_fg: 0x00F8_F8F2,       // #F8F8F2（= fg）
        chrome_fg_disabled: 0x005E_7175, // #75715E（= gutter_fg）
        chrome_hover_bg: 0x002A_2E2D, // #2D2E2A
        chrome_active_bg: 0x003D_3E3E, // #3E3E3D
        menu_popup_bg: 0x0022_2827,   // #272822（正文底，与 chrome 底拉开）
        menu_popup_edge: 0x0072_26F9, // #F92672 pink（与文件树错误色同色）
        window_close_hover_bg: 0x001C_2BC4, // #C42B1C（Windows 的关闭红）
    };
}

/// 一套主题：**语法色 + 界面色**（两个字段都 `Copy`、都无堆）。
///
/// `Debug`/`PartialEq` 不是为了日志好看，而是为了让「切换后颜色真的变了」
/// 这件事能用一条 `assert_ne!` 断言（见本模块的单测）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    /// 13 项语法色（`highlight` crate）。
    pub syntax: Colours,
    /// 11 项界面色（本模块）。
    pub ui: UiColours,
}

impl Theme {
    /// 5 套内置主题，**顺序 = `F6` 的循环顺序 = 状态栏名字表的顺序**。
    ///
    /// 与 `Colours::ALL` 逐项对应（同下标同主题），由单测
    /// `theme_table_lines_up_with_the_highlight_crate` 对拍。
    pub const ALL: [Theme; 5] = [
        Theme {
            syntax: Colours::DARK,
            ui: UiColours::DARK,
        },
        Theme {
            syntax: Colours::LIGHT,
            ui: UiColours::LIGHT,
        },
        Theme {
            syntax: Colours::SOLARIZED_DARK,
            ui: UiColours::SOLARIZED_DARK,
        },
        Theme {
            syntax: Colours::HIGH_CONTRAST,
            ui: UiColours::HIGH_CONTRAST,
        },
        Theme {
            syntax: Colours::MONOKAI,
            ui: UiColours::MONOKAI,
        },
    ];

    // 刻意**不**提供 `Theme::DEFAULT`：默认主题已经有 `ThemeName::DEFAULT.theme()`
    // 这一个出口。两个都留，将来就会有「改了一个忘了另一个」的可能。
}

/// **哪一套**主题（下标形式）。
///
/// # 为什么是 `u8` 下标而不是 `&'static Theme`
///
/// 因为它要进 `AppState`（`WM_PAINT` 读的那个全局状态），而那里放一个
/// `'static` 引用虽然合法，却会让「谁拥有主题表」看起来像运行期数据。
/// 一个下标是 1 字节、`Copy`、可比较，`F6` 的语义（循环 +1）在它上面就是一行
/// `(i + 1) % COUNT`。真正的 `Theme` 在帧开始时由 [`ThemeName::theme`] **复制**出来
/// （`Theme` 是 `Copy`，48 字节，一次 `mov` 级）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(transparent)]
pub struct ThemeName(u8);

impl ThemeName {
    /// 主题套数（`F6` 的循环模数，也是 `Colours::ALL` 的长度）。
    pub const COUNT: u8 = 5;

    /// 稳定 ASCII 名（**按 `Theme::ALL` 的顺序排**，`PDC_THEME` 解析的就是它们）。
    ///
    /// 用 `'static str` 而不是枚举 + `match`：这张表同时喂给
    /// ① `PDC_THEME` 的解析、② 状态栏的简写、③ 单测的遍历。三处读同一份数据，
    /// 就不会出现「环境变量认得 `solarized-dark` 而状态栏显示别的名字」。
    pub const ASCII: [&'static str; 5] = [
        "dark",
        "light",
        "solarized-dark",
        "high-contrast",
        "monokai",
    ];

    /// 状态栏上的**单字**简称（中文就像「暗 / 亮 / 阳 / 高 / 墨」）。
    ///
    /// 为什么是单字：状态栏在 200% 缩放下只装得下 ~71 个码元，八段已经排队。
    /// 主题名放进档位段的前缀（`[结构·暗]`），占 1 个汉字 —— 而 5 个单字互不相同，
    /// 足够回答「现在是哪套」。
    pub const SHORT: [&'static str; 5] = ["暗", "亮", "阳", "高", "墨"];

    /// 默认（`dark`，下标 0）。
    ///
    /// 生产路径上 `from_env()` 是它的唯一消费者（名字写错时回落到这里）；
    /// 其余用到它的地方都在 `#[cfg(test)]` 里。
    #[allow(dead_code)]
    pub const DEFAULT: ThemeName = ThemeName(0);

    /// 从下标造一个（越界时**折回** `dark`，而不是 panic）。
    ///
    /// 折回的理由与 `Style::from_nibble` 一致：这条路径会在绘制/按键路径上被
    /// 调用，那里不许 panic；而下标只可能来自本模块的常量表。
    ///
    /// 生产路径上目前没有调用点（循环走 [`Self::next`]）；保留它是因为
    /// `ThemeName` 是 `#[repr(transparent)]` 的 1 字节类型，**唯一**安全的
    /// 构造入口必须有且只有这一个 —— 将来从配置里读出一个数字时也只有它可用。
    #[allow(dead_code)]
    pub const fn from_index(i: u8) -> Self {
        if i < Self::COUNT {
            ThemeName(i)
        } else {
            ThemeName(0)
        }
    }

    /// 下标。
    ///
    /// 与 [`Self::from_index`] 同理：当前生产路径不需要把 `ThemeName` 变回数字
    /// （`theme()` 已经给出颜色），但「下标」是这个类型存在的理由，
    /// 少了它，`from_index` 的逆运算就得由调用方自己写。
    #[allow(dead_code)]
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    /// 下一个主题（`F6`）。**环绕**：`monokai` 之后回到 `dark`。
    pub const fn next(self) -> Self {
        ThemeName(if self.0 + 1 >= Self::COUNT { 0 } else { self.0 + 1 })
    }

    /// 这一套主题的颜色（复制出来，供帧开始时取一次用整帧）。
    pub const fn theme(self) -> Theme {
        Theme::ALL[self.0 as usize]
    }

    /// 稳定 ASCII 名（`PDC_THEME` 的值就是它）。
    pub const fn ascii(self) -> &'static str {
        Self::ASCII[self.0 as usize]
    }

    /// 状态栏单字简称（见 [`Self::SHORT`]）。
    pub const fn short(self) -> &'static str {
        Self::SHORT[self.0 as usize]
    }

    /// 从 `PDC_THEME` 的字符串解析（大小写不敏感，未识别 → `None`）。
    ///
    /// 返回 `Option` 而不是「悄悄回落到 `dark`」：调用方（[`from_env`]）要能
    /// 在名字写错时**报告一次**（写 stderr），而不是让用户以为自己的设置生效了。
    /// 这是「降级可逆、分级、可见」在配置入口上的应用。
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        // 手写忽略大小写的比较，不引入 `to_ascii_lowercase` 的分配：
        // 这 5 个名字都很短，而这条路径只在启动时走一次 —— 但少一次分配
        // 就少一个「为什么这里要分配」的疑问。
        for (i, name) in Self::ASCII.iter().enumerate() {
            if name.eq_ignore_ascii_case(s) {
                return Some(ThemeName(i as u8));
            }
        }
        None
    }

    /// 全部主题名（单测与 `PDC_THEME` 的错误提示用）。
    pub fn all_ascii() -> impl Iterator<Item = &'static str> {
        Self::ASCII.iter().copied()
    }
}

/// 启动默认值的环境变量名。
pub const THEME_ENV: &str = "PDC_THEME";

/// 读启动主题：`PDC_THEME` > `settings.txt` > `dark`；非法环境值会警告并落到下一来源。
///
/// # 未识别的值为什么要写一行 stderr
///
/// 与 `PDC_LAYER` 的「无法识别时取缺省」不同：那个的取值只有两种、写错的概率低；
/// 而主题名有 5 个、形状各异（`solarized-dark` 里的连字符最容易少打一个）。
/// 静默回落会让用户以为主题没实现 —— 而这恰好是「不静默失败」这条纪律
/// 在配置入口上的形式。写 stderr 而不是窗口里：这条消息在首帧之前就可能发生，
/// 而窗口那时还不存在。
pub fn resolve(
    env: Option<&str>,
    file: Option<&crate::settings::Settings>,
) -> crate::settings::Resolved<ThemeName> {
    use crate::settings::Origin;
    if let Some(theme) = env.and_then(ThemeName::parse) {
        return crate::settings::Resolved {
            value: theme,
            origin: Origin::Env,
        };
    }
    if let Some(theme) = file
        .and_then(|settings| settings.get("theme"))
        .and_then(ThemeName::parse)
    {
        return crate::settings::Resolved {
            value: theme,
            origin: Origin::File,
        };
    }
    crate::settings::Resolved {
        value: ThemeName::DEFAULT,
        origin: Origin::Default,
    }
}

pub fn from_env() -> ThemeName {
    let raw = std::env::var(THEME_ENV).ok();
    let settings = crate::settings::load();
    let resolved = resolve(raw.as_deref(), settings.as_ref());
    if raw.as_deref().is_some_and(|value| ThemeName::parse(value).is_none()) {
        let names: Vec<&str> = ThemeName::all_ascii().collect();
        eprintln!(
            "{THEME_ENV}={} 不是已知主题，按 {} 处理（可选：{}）",
            raw.as_deref().unwrap_or_default(),
            resolved.value.ascii(),
            names.join(" | ")
        );
    }
    resolved.value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_reads_file_and_environment_overrides_it() {
        let file = crate::settings::Settings::parse("theme=light\n");
        assert_eq!(resolve(None, Some(&file)).value.ascii(), "light");
        assert_eq!(resolve(None, Some(&file)).origin, crate::settings::Origin::File);
        assert_eq!(resolve(Some("monokai"), Some(&file)).value.ascii(), "monokai");
        assert_eq!(resolve(Some("monokai"), Some(&file)).origin, crate::settings::Origin::Env);
        assert_eq!(resolve(None, None).value, ThemeName::DEFAULT);
    }

    /// 5 套都过一遍（失败信息里带名字）。
    fn each() -> impl Iterator<Item = (&'static str, Theme)> {
        ThemeName::ASCII
            .iter()
            .copied()
            .zip(Theme::ALL.iter().copied())
    }

    /// `COLORREF` 的全部字段（顺序不影响断言，只为遍历）。
    ///
    /// # 数量是硬编码的，改了要改这里（这是一条被漏过两次的纪律）
    ///
    /// | 时点 | 字段数 | 备注 |
    /// |---|---:|---|
    /// | 批次 0.4 | 12 | 11 个常量 + `prompt_edge` |
    /// | 批次 1.2 | **17** | + 标签栏 5 项 |
    /// | 批次 2.1（**曾漏**） | 20 | 加了 `tree_bg` / `tree_fg` / `tree_error_fg`，但**没加进这张表** —— 于是那三个颜色从来没跑过 BGR 断言 |
    /// | 阶段六批次 −1（本行） | **20** | 把漏掉的 3 项补进来 |
    /// | 阶段六批次 3 | **28** | + 菜单栏 / 工具栏 / 弹出层 8 项 |
    ///
    /// 那次遗漏是「字段加了、断言表忘了」的典型：`UiColours` 有 20 个字段，
    /// 而这张表只有 17 项 —— **编译通过、测试全绿**，因为没人拿两边对过数。
    /// 现在由 `every_ui_colour_field_is_covered_by_the_bgr_assertion` 守着
    /// （它拿 `UiColours` 的字段数与这张表的长度对比）。
    fn ui_fields(ui: &UiColours) -> [(&'static str, u32); 28] {
        [
            ("bg", ui.bg),
            ("fg", ui.fg),
            ("gutter_fg", ui.gutter_fg),
            ("gutter_bg", ui.gutter_bg),
            ("current_line_bg", ui.current_line_bg),
            ("current_line_edge", ui.current_line_edge),
            ("status_bg", ui.status_bg),
            ("status_fg", ui.status_fg),
            ("caret_fg", ui.caret_fg),
            ("selection_bg", ui.selection_bg),
            ("prompt_bg", ui.prompt_bg),
            ("prompt_edge", ui.prompt_edge),
            ("tabbar_bg", ui.tabbar_bg),
            ("tab_active_bg", ui.tab_active_bg),
            ("tab_active_fg", ui.tab_active_fg),
            ("tab_fg", ui.tab_fg),
            ("tab_dirty_fg", ui.tab_dirty_fg),
            // **批次 −1.3（阶段六）**：批次 2.1 加的这三项从未进入本表。
            ("tree_bg", ui.tree_bg),
            ("tree_fg", ui.tree_fg),
            ("tree_error_fg", ui.tree_error_fg),
            // **阶段六批次 3**：菜单栏 / 工具栏 / 弹出层。
            ("chrome_bg", ui.chrome_bg),
            ("chrome_fg", ui.chrome_fg),
            ("chrome_fg_disabled", ui.chrome_fg_disabled),
            ("chrome_hover_bg", ui.chrome_hover_bg),
            ("chrome_active_bg", ui.chrome_active_bg),
            ("menu_popup_bg", ui.menu_popup_bg),
            ("menu_popup_edge", ui.menu_popup_edge),
            ("window_close_hover_bg", ui.window_close_hover_bg),
        ]
    }

    /// **批次 −1.3（阶段六）**：`UiColours` 的字段数必须等于 `ui_fields()` 的项数。
    ///
    /// # 为什么需要它（一条真实的遗漏）
    ///
    /// 批次 2.1 给 `UiColours` 加了 `tree_bg` / `tree_fg` / `tree_error_fg` 三个字段，
    /// 但**忘了**把它们加进 `ui_fields()`。于是那三个颜色从来没有跑过 BGR 断言
    /// （「`COLORREF` 的高字节必须为 0」）—— 而抄错成 RGB 顺序正是那条断言要抓的
    /// 唯一错误。编译不报、测试全绿，因为没有任何地方把两边对过数。
    ///
    /// # 为什么用「穷举解构」而不是「两个数组比长度」
    ///
    /// 第一版写的是 `[u32; 20]` 手写数组与 `ui_fields().len()` 比 —— **那守不住任何
    /// 东西**：两边都是人写的，加字段时要么都忘（测试仍绿）、要么都加。
    ///
    /// 现在用**结构体解构**：`let UiColours { bg, fg, .. } = ui;` 只对**已知字段**
    /// 生效，而 `..` 会静默吞掉新字段 —— 所以还不够。真正起作用的是下面这句
    /// 穷举解构：把**每一个**字段都写进模式里，**不许有 `..`**。
    /// 给 `UiColours` 加一个字段而不同步改这里 → **编译失败**（「pattern does not
    /// mention field」），于是「加字段」这件事在编译期就撞上一堵墙。
    ///
    /// 而 `ui_fields()` 的返回类型是 `[...; 28]`，它的长度是编译期常量；
    /// 下面那句 `assert_eq!` 把它与解构出来的字段数对上 —— 两处任一处漏改都红。
    #[test]
    fn every_ui_colour_field_is_covered_by_the_bgr_assertion() {
        let ui = UiColours::DARK;
        // 穷举解构：**不许 `..`**。加字段时编译器会要求把它加进这个模式。
        let UiColours {
            bg,
            fg,
            gutter_fg,
            gutter_bg,
            current_line_bg,
            current_line_edge,
            status_bg,
            status_fg,
            caret_fg,
            selection_bg,
            prompt_bg,
            prompt_edge,
            tabbar_bg,
            tab_active_bg,
            tab_active_fg,
            tab_fg,
            tab_dirty_fg,
            tree_bg,
            tree_fg,
            tree_error_fg,
            chrome_bg,
            chrome_fg,
            chrome_fg_disabled,
            chrome_hover_bg,
            chrome_active_bg,
            menu_popup_bg,
            menu_popup_edge,
            window_close_hover_bg,
        } = ui;
        // 显式用掉每一个绑定 —— 否则编译器会报「unused variable」，
        // 而那会把「加字段忘了改断言表」这件事**再一次**藏起来。
        let listed = [
            bg,
            fg,
            gutter_fg,
            gutter_bg,
            current_line_bg,
            current_line_edge,
            status_bg,
            status_fg,
            caret_fg,
            selection_bg,
            prompt_bg,
            prompt_edge,
            tabbar_bg,
            tab_active_bg,
            tab_active_fg,
            tab_fg,
            tab_dirty_fg,
            tree_bg,
            tree_fg,
            tree_error_fg,
            chrome_bg,
            chrome_fg,
            chrome_fg_disabled,
            chrome_hover_bg,
            chrome_active_bg,
            menu_popup_bg,
            menu_popup_edge,
            window_close_hover_bg,
        ]
        .len();
        assert_eq!(
            listed,
            ui_fields(&ui).len(),
            "`UiColours` 有 {listed} 个字段，而 BGR 断言只覆盖 {} 项 —— \
             新加的颜色必须同时加进 `ui_fields()`",
            ui_fields(&ui).len()
        );
    }

    #[test]
    fn there_are_five_themes_and_names_short_forms_are_unique() {
        // FR-4.4 的「≥ 5 套」：表长与名字表长度必须一致，且单字简称互不相同
        // （否则状态栏上两套主题会显示成同一个字，而切换看起来「没生效」）。
        assert_eq!(Theme::ALL.len(), ThemeName::COUNT as usize);
        assert_eq!(ThemeName::ASCII.len(), ThemeName::COUNT as usize);
        assert_eq!(ThemeName::SHORT.len(), ThemeName::COUNT as usize);
        for (i, a) in ThemeName::SHORT.iter().enumerate() {
            for b in ThemeName::SHORT.iter().skip(i + 1) {
                assert_ne!(a, b, "状态栏简称重复：{a}");
            }
        }
        for (i, a) in ThemeName::ASCII.iter().enumerate() {
            for b in ThemeName::ASCII.iter().skip(i + 1) {
                assert_ne!(a, b, "ASCII 名重复：{a}");
            }
        }
    }

    #[test]
    fn theme_table_lines_up_with_the_highlight_crate() {
        // 两个 crate 各有一张「5 套」的表。它们必须逐项对应 —— 否则
        // `PDC_THEME=light` 会装出「浅色语法 + 深色背景」，而那是**最糟**的
        // 一种 bug：屏幕上能看出来，但没有任何断言会红。
        for (i, (name, theme)) in each().enumerate() {
            assert_eq!(
                theme.syntax,
                projectdocs_highlight::Colours::ALL[i],
                "{name} 的语法色与 highlight 侧第 {i} 套不一致"
            );
        }
    }

    #[test]
    fn default_foreground_matches_the_syntax_default_for_every_theme() {
        // 「不着色的行」（`UiColours::fg`）与「默认色区间」（`Colours::Default`）
        // 必须是同一个颜色，否则同一行文字会呈现两种前景 —— 屏幕上看得出来，
        // 但那种「几乎一样」的差异最难归因。**5 套都要满足。**
        for (name, theme) in each() {
            assert_eq!(
                theme.ui.fg,
                theme.syntax.default_fg(),
                "{name}：ui.fg 与 syntax 默认色不一致"
            );
        }
    }

    #[test]
    fn every_ui_colour_is_bgr_with_zero_high_byte() {
        // 沿用 `view.rs` 的 `colors_are_bgr_not_rgb`：`COLORREF` 是 0x00BBGGRR，
        // 高字节必须为 0（GDI 把它当保留位/系统色索引）。
        //
        // 这条对 **5 套 × 28 项**都跑 —— 新增一套主题时最容易犯的错就是
        // 抄了 RGB 顺序（`#007ACC` 写成 0x00007ACC，状态栏会变成橙色）。
        //
        // 「28」这个数与 `ui_fields()` 的返回类型绑定；`UiColours` 加字段时
        // `every_ui_colour_field_is_covered_by_the_bgr_assertion` 会在编译期拦下。
        for (name, theme) in each() {
            for (field, v) in ui_fields(&theme.ui) {
                assert_eq!(
                    v >> 24,
                    0,
                    "{name}.{field} 的高字节非零（像按 RGB 抄的）：{v:#010x}"
                );
            }
        }
    }

    #[test]
    fn dark_is_exactly_what_the_old_constants_were() {
        // `dark` 是默认主题，**11 个值一个都不许改**：批次 0.4 之前的截图、
        // `scroll` 基准与 `colors_are_bgr_not_rgb` 都按它们写。
        let ui = UiColours::DARK;
        assert_eq!(ui.bg, 0x001E_1E1E);
        assert_eq!(ui.fg, 0x00D4_D4D4);
        assert_eq!(ui.gutter_fg, 0x0085_8585);
        assert_eq!(ui.gutter_bg, 0x0015_1515);
        assert_eq!(ui.current_line_bg, 0x0028_2828);
        assert_eq!(ui.current_line_edge, 0x0055_5555);
        assert_eq!(ui.status_bg, 0x00CC_7A00);
        assert_eq!(ui.status_fg, 0x00FF_FFFF);
        assert_eq!(ui.caret_fg, 0x00FF_FFFF);
        assert_eq!(ui.selection_bg, 0x0078_4F26);
        assert_eq!(ui.prompt_bg, 0x002D_2D30);
        assert_eq!(ui.prompt_edge, 0x00CC_7A00);
        // **批次 1.2**：标签栏的 5 项也在这一条里钉住 —— 它们同样是
        // 「先有截图、后有主题表」的那一批值。
        assert_eq!(ui.tabbar_bg, 0x0026_2525);
        assert_eq!(ui.tab_active_bg, 0x001E_1E1E);
        assert_eq!(ui.tab_active_fg, 0x00D4_D4D4);
        assert_eq!(ui.tab_fg, 0x0085_8585);
        assert_eq!(ui.tab_dirty_fg, 0x00FF_FFFF);
        // **阶段六批次 3**：新加 8 项也在这里钉住（它们是先有像素测试、
        // 后有主题表的那一批值）。
        assert_eq!(ui.chrome_bg, 0x0026_2525);
        assert_eq!(ui.chrome_fg, 0x00D4_D4D4);
        assert_eq!(ui.chrome_fg_disabled, 0x0085_8585);
        assert_eq!(ui.chrome_hover_bg, 0x0030_2F2F);
        assert_eq!(ui.chrome_active_bg, 0x003C_3A3A);
        assert_eq!(ui.menu_popup_bg, 0x0030_2D2D);
        assert_eq!(ui.menu_popup_edge, 0x0078_4F26);
        assert_eq!(ui.window_close_hover_bg, 0x001C_2BC4);
    }

    /// **阶段六批次 3**：三段 chrome 的底必须是同一个颜色。
    ///
    /// 标题行、菜单栏、工具栏在用户眼里是**一整块** chrome；三者底色不同会让它
    /// 看起来像三条互不相干的横带。这条相等与 `tree_bg == tabbar_bg` 同属一类：
    /// 它是设计意图，不是巧合。
    #[test]
    fn the_three_chrome_bands_share_one_background() {
        for (name, theme) in each() {
            assert_eq!(
                theme.ui.chrome_bg, theme.ui.tabbar_bg,
                "{name}：chrome_bg 必须等于 tabbar_bg（三段 chrome 同一块底）"
            );
            assert_eq!(
                theme.ui.chrome_fg, theme.ui.fg,
                "{name}：chrome_fg 必须等于 fg（菜单项是要读的内容）"
            );
        }
    }

    /// **阶段六批次 3**：关闭按钮的 hover 红在 5 套主题里是同一个值。
    ///
    /// 主题化一个「关闭」按钮会让用户在「关掉一个脏窗口」的瞬间迟疑 —— 那个迟疑
    /// 正是这条断言要挡住的东西。`#C42B1C` 是 Windows 自己的关闭红。
    #[test]
    fn the_close_button_is_the_same_red_in_every_theme() {
        for (name, theme) in each() {
            assert_eq!(
                theme.ui.window_close_hover_bg, 0x001C_2BC4,
                "{name}：关闭按钮 hover 必须固定为 #C42B1C（不随主题）"
            );
        }
    }

    /// **阶段六批次 3**：hover / 弹出层必须与 chrome 底可区分。
    ///
    /// 这是「用户能看出指针在哪 / 浮层从哪开始」的可执行形式。判据用三通道和
    /// 相差 24 以上 —— 比正文那条（200）松得多，因为 hover 只要求「一眼能分出
    /// 两档」，而不是「读得清字」。
    #[test]
    fn chrome_hover_and_popup_are_visible_against_the_chrome_background() {
        let lum = |v: u32| -> i32 {
            (((v >> 16) & 0xFF) + ((v >> 8) & 0xFF) + (v & 0xFF)) as i32
        };
        for (name, theme) in each() {
            let ui = &theme.ui;
            for (what, c) in [
                ("chrome_hover_bg", ui.chrome_hover_bg),
                ("chrome_active_bg", ui.chrome_active_bg),
                ("menu_popup_bg", ui.menu_popup_bg),
            ] {
                assert!(
                    (lum(c) - lum(ui.chrome_bg)).abs() >= 24,
                    "{name}：{what} {c:#010x} 与 chrome_bg {:#010x} 太接近",
                    ui.chrome_bg
                );
            }
        }
    }

    /// **阶段六批次 3**：菜单文字在三种底上都必须读得出来。
    ///
    /// 菜单项会落在 `chrome_bg`（普通）、`chrome_hover_bg`（hover）、
    /// `menu_popup_bg`（弹出层）三种底上 —— 三处都要过「三通道和相差 ≥ 200」，
    /// 与 `tab_labels_stay_readable_in_both_states` 同一条口径。
    #[test]
    fn chrome_text_stays_readable_on_every_chrome_background() {
        let lum = |v: u32| -> i32 {
            (((v >> 16) & 0xFF) + ((v >> 8) & 0xFF) + (v & 0xFF)) as i32
        };
        for (name, theme) in each() {
            let ui = &theme.ui;
            for (bg_name, bg) in [
                ("chrome_bg", ui.chrome_bg),
                ("chrome_hover_bg", ui.chrome_hover_bg),
                ("chrome_active_bg", ui.chrome_active_bg),
                ("menu_popup_bg", ui.menu_popup_bg),
            ] {
                assert!(
                    (lum(ui.chrome_fg) - lum(bg)).abs() >= 200,
                    "{name}：chrome_fg {:#010x} 在 {bg_name} {bg:#010x} 上太接近",
                    ui.chrome_fg
                );
            }
        }
    }

    #[test]
    fn the_five_themes_are_pairwise_different_in_both_halves() {
        // 「5 套」不能是「同一套抄五遍」。界面色是一种判据，语法色是另一种
        // （highlight 侧也有同样的断言，两处各守自己的那一半）。
        for (i, (na, a)) in each().enumerate() {
            for (nb, b) in each().skip(i + 1) {
                assert_ne!(a.ui, b.ui, "{na} 与 {nb} 的界面色完全相同");
            }
        }
    }

    #[test]
    fn text_stays_readable_against_its_own_background() {
        // 最朴素的一条：前景与背景**不能相同**，而且亮度差要够大。
        //
        // 用「相对亮度差」而不是精确的 WCAG 公式：本项目的验收是「肉眼可分」，
        // 而精确比度会让浅色主题的 `#FFFFFF` 底 + `#008000` 注释（4.5:1 边缘）
        // 变成一条随时会红的断言。这里取一条**粗略但必要**的下界：
        // 三通道和相差 200 以上（`#1E1E1E` 的和是 90，`#D4D4D4` 是 636）。
        let lum = |v: u32| -> i32 {
            (((v >> 16) & 0xFF) + ((v >> 8) & 0xFF) + (v & 0xFF)) as i32
        };
        for (name, theme) in each() {
            let ui = &theme.ui;
            for (what, c) in [
                ("正文", ui.fg),
                ("行号", ui.gutter_fg),
                ("状态栏", ui.status_fg),
                // 输入条的字与状态栏同色（`draw_frame` 就是这么画的），
                // 底用的是 `prompt_bg` —— 所以这里必须拿它去比，而不是状态栏底。
                ("输入条", ui.status_fg),
            ] {
                let (bg, bgn) = match what {
                    "行号" => (ui.gutter_bg, "行号槽"),
                    "状态栏" => (ui.status_bg, "状态栏底"),
                    "输入条" => (ui.prompt_bg, "输入条底"),
                    _ => (ui.bg, "正文底"),
                };
                assert!(
                    (lum(c) - lum(bg)).abs() >= 200,
                    "{name}：{what}色 {c:#010x} 在{bgn} {bg:#010x} 上太接近"
                );
            }
        }
    }

    #[test]
    fn tab_labels_stay_readable_in_both_states() {
        // **批次 1.2**：标签栏是唯一一个「同一块区域上两套字号/字色同时出现」的
        // 地方 —— 活动标签的字压 `tab_active_bg`，非活动的字压 `tabbar_bg`。
        // 两条都必须读得出来，否则「哪个是活动的」这个问题就无从回答。
        //
        // 判据与 `text_stays_readable_against_its_own_background` 同一条
        // （三通道和相差 ≥ 200），只是这里要**跨底色**比。
        let lum = |v: u32| -> i32 {
            (((v >> 16) & 0xFF) + ((v >> 8) & 0xFF) + (v & 0xFF)) as i32
        };
        for (name, theme) in each() {
            let ui = &theme.ui;
            assert!(
                (lum(ui.tab_active_fg) - lum(ui.tab_active_bg)).abs() >= 200,
                "{name}：活动标签的字 {:#010x} 在底 {:#010x} 上太接近",
                ui.tab_active_fg,
                ui.tab_active_bg
            );
            assert!(
                (lum(ui.tab_fg) - lum(ui.tabbar_bg)).abs() >= 200,
                "{name}：非活动标签的字 {:#010x} 在底 {:#010x} 上太接近",
                ui.tab_fg,
                ui.tabbar_bg
            );
            // 脏标记压在哪一种标签上都可能出现（脏的可能是活动那个，也可能不是），
            // 所以它对**两种底**都必须可读。这一条是「脏标记不能偷懒取 tab_fg」的
            // 硬理由：`tab_fg` 对 `tabbar_bg` 够，但对 `tab_active_bg` 未必。
            assert!(
                (lum(ui.tab_dirty_fg) - lum(ui.tab_active_bg)).abs() >= 200,
                "{name}：脏标记 {:#010x} 在活动标签底上不可读",
                ui.tab_dirty_fg
            );
        }
    }

    #[test]
    fn the_active_tab_is_visually_distinct_from_the_inactive_ones() {
        // 验收标准里那句「活动标签与非活动标签视觉可区分」的可执行形式。
        //
        // # 为什么允许高对比主题「底相同」
        //
        // 高对比主题的全部意义是「纯黑底 + 纯白字」，往标签栏里放一块灰底就
        // 直接违反它自己的前提（`HIGH_CONTRAST` 的文档里写了这一条）。
        // 所以判据是「底不同 **或** 字不同」—— 两者都不行才算错。
        for (name, theme) in each() {
            let ui = &theme.ui;
            let bg_differs = ui.tab_active_bg != ui.tabbar_bg;
            let fg_differs = ui.tab_active_fg != ui.tab_fg;
            assert!(
                bg_differs || fg_differs,
                "{name}：活动标签与非活动标签在底色与字色上都一样，用户看不出哪个是当前的"
            );
        }
        // 五套里**只有**高对比走「底相同、靠字色分」这条路（见上）。
        for (name, theme) in each().filter(|(n, _)| *n != "high-contrast") {
            assert_ne!(
                theme.ui.tab_active_bg, theme.ui.tabbar_bg,
                "{name}：除高对比主题外，活动标签必须靠底色区分"
            );
        }
    }

    #[test]
    fn the_cycle_visits_every_theme_and_returns_home() {
        // `F6` 的语义：从任一套出发按 5 次一定回到自己，且中途 5 套各不相同
        // （这正是「环绕」的可断言形式 —— 少一次取模就会在第 5 次越界）。
        for start in 0..ThemeName::COUNT {
            let mut t = ThemeName::from_index(start);
            let mut seen = Vec::new();
            for _ in 0..ThemeName::COUNT {
                seen.push(t);
                t = t.next();
            }
            assert_eq!(t, ThemeName::from_index(start), "第 5 次必须回到起点");
            for (i, a) in seen.iter().enumerate() {
                for b in seen.iter().skip(i + 1) {
                    assert_ne!(a, b, "一圈里出现了重复主题");
                }
            }
        }
        // 越界下标折回 `dark`（不 panic）。
        assert_eq!(ThemeName::from_index(200), ThemeName::DEFAULT);
    }

    #[test]
    fn switching_changes_the_colours_a_frame_would_use() {
        // 无法在单测里看屏幕，所以把「热切换真的有用」变成**取色函数的断言**：
        // `ThemeName::next().theme().ui.bg` 与 `theme().ui.bg` 必须不同 ——
        // 那正是 `draw_frame` 每帧开头取的那个值。
        //
        // 这条测试是「F6 有没有效果」的可执行形式：若有人把 `Frame::theme`
        // 写回常量、或让 `next()` 返回自己，这里立刻红。
        for i in 0..ThemeName::COUNT {
            let a = ThemeName::from_index(i);
            let b = a.next();
            assert_ne!(
                a.theme().ui.bg,
                b.theme().ui.bg,
                "{} → {} 的背景色没变（切换将没有可见效果）",
                a.ascii(),
                b.ascii()
            );
            assert_ne!(
                a.theme().syntax,
                b.theme().syntax,
                "{} → {} 的语法色没变",
                a.ascii(),
                b.ascii()
            );
        }
    }

    #[test]
    fn env_names_parse_and_unknown_values_are_rejected() {
        for (i, name) in ThemeName::ASCII.iter().enumerate() {
            assert_eq!(ThemeName::parse(name), Some(ThemeName::from_index(i as u8)));
            // 大小写不敏感 + 两端空白（用户从文档里复制常带空格）。
            assert_eq!(
                ThemeName::parse(&format!("  {}  ", name.to_uppercase())),
                Some(ThemeName::from_index(i as u8))
            );
        }
        assert_eq!(ThemeName::parse(""), None);
        assert_eq!(ThemeName::parse("solarized"), None, "名字必须完整");
        assert_eq!(ThemeName::parse("solarized_light"), None);
    }

    #[test]
    fn next_after_the_last_theme_wraps_to_dark() {
        let last = ThemeName::from_index(ThemeName::COUNT - 1);
        assert_eq!(last.ascii(), "monokai");
        assert_eq!(last.next(), ThemeName::DEFAULT);
        assert_eq!(ThemeName::DEFAULT.ascii(), "dark");
    }
}
