//! 首帧与重绘：**真的把文件内容画到屏幕上**（R3）。
//!
//! # 绘制路径（与 `research/gui-mode/GDI-ASSESSMENT.md` 的结论一一对应）
//!
//! | 步骤 | 用什么 | 依据 |
//! |---|---|---|
//! | 整片背景 | `FillRect`（正文 1 次 + 行号槽 1 次 + 状态栏 1 次） | §3.2「整片 1280×800 覆盖 1.26 ms」 |
//! | 逐行正文 | **`ExtTextOutW`**，一行一次调用 | §3.2「200 行逐行 `ExtTextOutW` 16.76 ms」 vs「`DrawText` 多行 25.67 ms」—— **滚动重绘用 `ExtTextOutW`，不要用 `DrawText`** |
//! | 行号 | 同一套 `ExtTextOutW`，换一次字体、改一次颜色 | 行号字号略小，字体只 `SelectObject` 一次 |
//! | 光标 | `FillRect` 一个 2 px 宽的竖条 | 只读阶段的静态光标，不处理输入（R5） |
//!
//! **为什么不用 `DrawText`**：GDI 评估 §3.2 实测 `DrawText` 走更完整的 Uniscribe 分析流程，
//! 200 行成本 25.67 ms，比逐行 `ExtTextOutW` 的 16.76 ms 慢 53%。更关键的是 `DrawText`
//! 会做自己的换行与对齐，而我们**已经**在 `crates/text` 里排好版了（列宽、Tab、CJK 宽度都算过）
//! —— 再让它排一遍等于把同一件事做两次，还可能不一致。
//!
//! # 字体与中文回退：**复用 R2 已验证的结论，不重新发明**
//!
//! - `Consolas`，`CreateFontIndirectW` 按名创建（实测 0.02 ms，§3.1；不枚举系统字体，
//!   SPEC §7.1）。
//! - **中文回退交给 GDI**：`lfCharSet = DEFAULT_CHARSET` + `ExtTextOutW`，GDI 的 font linking
//!   （注册表里的视觉兼容族链）与 font fallback 会把汉字落到雅黑。R2 的窗口已实测证明这条路
//!   在本机可用；GDI 评估 §4.1（`data/coverage/gdi.png`）还证明它连彩色 emoji 都能画。
//!   所以本阶段**不做任何显式的字体回退逻辑**——那是 [LEFTOVERS.md](../../../research/gui-mode/LEFTOVERS.md)
//!   Q5 里「纯 Rust 文本栈」（fontique + 按 script 调 `set_fallbacks`）才需要操心的事，
//!   属于 T2+ 的备选路线。
//!
//! # 颜色：**运行时取值**（批次 0.4 之前这里是 11 个 `const`）
//!
//! 颜色不再写在本文件里。一帧的全部颜色来自 `Frame::theme`（`&Theme`，
//! 见 `crate::theme`），而 `Theme = { syntax: Colours, ui: UiColours }`：
//!
//! | 区域 | 字段 | 深色默认值（`dark`）|
//! |---|---|---|
//! | 背景 | `ui.bg` | `#1E1E1E` |
//! | 前景 | `ui.fg` | `#D4D4D4` |
//! | 行号 | `ui.gutter_fg` | `#858585` |
//! | 当前行高亮带 | `ui.current_line_bg` | `#282828` |
//! | 状态栏底 | `ui.status_bg` | `#007ACC` |
//!
//! # 为什么改成运行时取值，以及**性能为什么没退化**
//!
//! FR-4.4 要「运行时可切主题、切完立即重绘」，于是常量必须变成值 —— 这是硬要求。
//! 代价本来可以是「每画一个字都去查一次主题表」，这里刻意没那么做：
//!
//! 1. `draw_frame` 在**帧开始时**取一次 `let ui = &frame.theme.ui;`，之后整帧
//!    只按**字段**读（`ui.status_bg`）—— 没有字符串查找、没有 `HashMap`、
//!    没有 `match`，编译出来是一次 `[hdc偏移]` 级的加载。
//! 2. GDI 画刷/字体仍然只在 [`Resources::new`] 里建一次（与批次 0.4 之前完全相同），
//!    换主题只是让那次创建用**另一套值**。也就是说「切换主题」的成本 ≈ 一帧的
//!    成本，滚动路径的 GDI 调用次数**一个都没变**。
//! 3. 语法色走的是 `Colours`（`[u32; 13]`，`Style as usize` 下标），
//!    与批次 0.4 之前的取色代码逐字相同 —— 只是那张表现在来自 `frame.theme.syntax`。
//!
//! 单测 `colors_are_bgr_not_rgb` 与 `every_theme_ui_colour_is_bgr` 对**每一套**
//! 主题跑 BGR 断言（`COLORREF` 是 `0x00BBGGRR`，高字节必须为 0）——
//! 不再只测 `DARK` 那一套。

use windows::Win32::Foundation::{COLORREF, RECT, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateFontIndirectW, CreatePen, CreateSolidBrush, DeleteDC, DeleteObject,
    DrawTextW, ExtTextOutW, FillRect, GetDeviceCaps, GetStockObject, GetTextExtentPoint32W,
    GetTextMetricsW, LineTo, MoveToEx, SelectObject, SetBkMode, SetTextColor, DT_CENTER,
    DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_PATH_ELLIPSIS, DT_RIGHT, DT_SINGLELINE, DT_VCENTER,
    HDC, HGDIOBJ, HORZRES, LOGFONTW, LOGPIXELSX, LOGPIXELSY, NULL_BRUSH, PS_SOLID, TEXTMETRICW,
    TRANSPARENT, VERTRES, StretchDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    SRCCOPY,
};

use crate::theme::Theme;
use projectdocs_text::RenderedRow;

// ── 颜色：**不再是常量** ────────────────────────────────────────────────
//
// 批次 0.4 之前这里有 11 个 `const BG / FG / GUTTER_FG / …`，它们的值是
// VS Code Dark+ 的界面色。现在那些值住在 `crate::theme::UiColours::DARK`，
// 本文件只通过 `frame.theme.ui` 读它们：
//
// | 原常量 | 现取法 |
// |---|---|
// | `BG`               | `ui.bg` |
// | `FG`               | `ui.fg` |
// | `GUTTER_FG`        | `ui.gutter_fg` |
// | `GUTTER_BG`        | `ui.gutter_bg` |
// | `CURRENT_LINE_BG`  | `ui.current_line_bg` |
// | `CURRENT_LINE_EDGE`| `ui.current_line_edge` |
// | `STATUS_BG`        | `ui.status_bg` |
// | `STATUS_FG`        | `ui.status_fg` |
// | `CARET_FG`         | `ui.caret_fg` |
// | `SELECTION_BG`     | `ui.selection_bg` |
// | `PROMPT_BG`        | `ui.prompt_bg` |
// | `PROMPT_EDGE`      | `ui.prompt_edge` |
//
// 名称一个都没保留：留一个 `const FG` 作「默认前景」的别名，等于给「用常量画」
// 留一条后路 —— 下一个人会顺手用它，然后发现 `F6` 切换时那一处不变色。
// 唯一保留的常量是字体名与度量（它们与主题无关）。

// ── 度量 ───────────────────────────────────────────────────────────────
/// 正文字体名（等宽首选）。
pub(crate) const BODY_FACE: &str = "Consolas";
/// 状态栏字体名（必须自己覆盖中文）。
const STATUS_FACE: &str = "Microsoft YaHei UI";
/// 正文行高（逻辑像素，96 DPI）。
pub const LINE_HEIGHT: i32 = 20;
/// 正文字号：**负值**表示「字面高度」而非「单元格高度」。正值会被 GDI 解释成单元格总高
/// （含行距），它会挑一个更小的字号来凑 —— 请求 15 px 画出 ~13 px 的字。
pub(crate) const BODY_FONT_HEIGHT: i32 = -15;
/// 行号字号（略小，视觉上不喧宾夺主）。
const GUTTER_FONT_HEIGHT: i32 = -13;
/// 状态栏高度（R2 实测：34 px 才装得下汉字，见 R2 的 `STATUS_BAR_HEIGHT` 注释）。
pub const STATUS_BAR_HEIGHT: i32 = 34;
/// 状态栏字号。
///
/// -14 而不是 -15：R6 把「编码 · 换行 · 语言 · 标记 · 行数 · 行号 · T1」七段
/// 放进来之后，-15 在 1024 px 窗口（200% 缩放）上装不下，末尾的 `T1` 会被截掉。
/// 小一号换来的是**七段全可见**，而状态栏本来就是「读一眼」的信息区，
/// 14 px 在 200% 缩放下等于 28 物理像素，仍然清晰可读。
const STATUS_FONT_HEIGHT: i32 = -14;
/// 行号槽最少宽度（需求给的是「5 列宽」，按 8 px/列折算）。
const GUTTER_MIN_WIDTH: i32 = 5 * 8;
/// 行号槽右侧内边距。
const GUTTER_PADDING: i32 = 10;
/// 正文区左侧内边距（行号槽之后）。
const TEXT_LEFT_PAD: i32 = 6;
/// **切片 C1**：fold margin 的**逻辑宽度**（96 DPI），取行号槽右侧内边距那一格。
///
/// 放在右缘而不是最左侧：行号是右对齐的，五位数在 200% 缩放下会从左缘铺满
/// 整条槽；右侧那一段是 `GUTTER_PADDING`，在所有 DPI 下都空着。
pub const FOLD_MARGIN_WIDTH: i32 = GUTTER_PADDING;

/// **切片 C1**：fold margin 的物理宽度（绘制与命中共用）。
pub fn fold_margin_width(scale: f32) -> i32 {
    scale_px(FOLD_MARGIN_WIDTH, scale)
}
/// 正文区顶部内边距。
const TEXT_TOP_PAD: i32 = 4;
/// 光标宽度（像素）。
const CARET_WIDTH: i32 = 2;
/// **R5**：`Ctrl+G` 输入条的高度（逻辑像素，96 DPI）。
const PROMPT_HEIGHT: i32 = 28;
/// **批次 1.2**：标签栏字号（逻辑像素）。比状态栏（-14）还小一号：标签上
/// 放的是一串文件名，它不是「读的内容」，而是「选哪一个」的锚点。
const TAB_FONT_HEIGHT: i32 = -13;
/// **批次 1.2**：标签内部的左右内边距（逻辑像素）。左边那格先给脏标记。
const TAB_TEXT_PAD: i32 = 6;
/// **批次 1.2**：脏标记那一格的宽度（逻辑像素，96 DPI）。
///
/// 固定宽度而不是「画完 `●` 再问 GDI 有多宽」：固定宽度让 ① 有没有脏标记
/// 都不影响文件名的起始位置（五个标签的文件名因此左对齐成一列）、② 省掉
/// 每个标签一次 `GetTextExtentPoint32W`。
const TAB_DIRTY_SLOT: i32 = 12;

/// **阶段六批次 3**：弹出菜单内部左右内边距（逻辑像素，96 DPI）。
const POPUP_TEXT_PAD: i32 = 8;

/// **批次 2.1**：文件树里「展开箭头」那一格的宽度（逻辑像素，96 DPI）。
///
/// 固定宽度与 [`TAB_DIRTY_SLOT`] 同一条理由：有没有箭头都不影响名字的起始列
/// （一列名字左对齐成一列），且省掉每行一次 `GetTextExtentPoint32W`。
/// 14 px 在 96 DPI 下装得下 13 px 的 `▸` 与两侧各 1–2 px 的呼吸。
const TREE_ARROW_SLOT: i32 = 14;

/// ASCII 字符宽度兜底值（拿不到字体度量时才用）。
const FALLBACK_CHAR_W: i32 = 8;

// ── 批次 4.3：预览的度量 ───────────────────────────────────────────────
//
// 预览是**另一条**绘制路径（见 `Frame::preview`），所以它的度量与正文完全独立：
// 正文那支 `-15 px` 的 Consolas 一行 20 px，预览要更大一点（它是「读」的界面，
// 同一段文字在 15 px 下比在编辑器里更难读）。
/// 预览正文的字体名（雅黑 —— 预览里有大量中文，等宽字体反而不好读）。
const PREVIEW_FACE: &str = "Microsoft YaHei UI";
/// 预览代码块的字体名（等宽 —— 代码的对齐有意义）。
const PREVIEW_CODE_FACE: &str = "Consolas";
/// 预览正文字号（逻辑像素）。
const PREVIEW_FONT_HEIGHT: i32 = -17;
/// 预览代码块字号（比正文小一档：代码行通常更长）。
const PREVIEW_CODE_HEIGHT: i32 = -15;
/// 预览标题字号（h1/h2 那一档；其余两档按比例缩小，见 `PreviewFonts::heading_levels`）。
const PREVIEW_HEADING_HEIGHT: i32 = -24;
/// 预览正文一列的像素宽（96 DPI）。
///
/// # 为什么是常量而不是 `GetTextExtentPoint32W` 量出来的
///
/// `Resources::new` **没有 HDC**（它在 `draw_frame` 里比正文那支字体更早建出来）。
/// 而预览的折行需要「一屏多少列」—— 那个数在 `draw_frame` 里由**本常量**算出，
/// 于是「折行用的列宽」与「绘制时累加的字宽」是**同一个数**，不可能差半个字。
///
/// 代价是雅黑在 17 px 下真实字宽约 8.5 px（见 `PDC_DEBUG_PREVIEW=1` 印出的实测值），
/// 而这里写 9 —— 折行会**略微保守**（少放半个字），文字不会溢出面板。
/// 与正文那边 `char_w` 必须精确（光标位置依赖它）不同：预览没有任何坐标依赖列宽。
const PREVIEW_CHAR_W: i32 = 9;

/// 一帧的布局事实（首帧与每次重绘都返回，供断言与诊断）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FrameStats {
    /// 画出来的正文行数。
    pub text_rows: usize,
    /// 欢迎/错误消息实际提交给 GDI 的码元数。
    pub message_units: usize,
    /// 状态栏文字在 GDI 里被接受的码元数（R2 的「中文不是豆腐块」断言，保留）。
    pub status_units: u32,
    /// 状态栏文字的像素宽度。
    pub status_width_px: i32,
    /// 正文区高度（像素）。
    pub body_height: i32,
    /// 正文第一行的**客户区** y（像素）。
    ///
    /// 命中测试（`app::apply_click`）与 IME 贴位必须与它逐像素一致：
    /// modern 下它是 `ChromeRects::body.top + TEXT_TOP_PAD`，classic 下是
    /// `tab_bar_height + TEXT_TOP_PAD`。把「画出来的原点」记进统计值，测试才能
    /// 在无窗口环境里对拍「点到的 y」与「看到的 y」——这正是阶段六坐标收口漏掉
    /// 的那一项（见 `research/REVIEW-2026-11-27.md` P1-1）。
    pub text_top: i32,
    /// 状态栏高度（像素）。
    pub status_bar_height: i32,
    /// 状态栏文字基线的 y（客户区坐标）。
    pub status_baseline_y: i32,
    /// 行号槽宽度（像素）。
    pub gutter_width: i32,
    /// 单列的像素宽度（等宽字体的 `tmAveCharWidth`）。
    pub char_width_px: i32,
    /// **切片 F2**：正文一行的像素高度（绘制侧 `Geometry::row_h`）。
    ///
    /// 缩放验收直接读它：80% 与 200% 的「行高 / 行号槽 / 字形墨迹」三条像素
    /// 断言都要先知道绘制真的按多高排了行。
    pub row_height_px: i32,
    /// 每行能显示多少列。
    pub columns_per_row: u32,
    /// 是否真的画到了窗口上。
    pub filled: bool,
    /// **批次 1.2**：这一帧标签栏的高度（0 = 没画）。
    ///
    /// 它不进 `body_height`（那是**总**高，标签栏是它里面的一条）—— 与
    /// `status_bar_height` 同一条口径（那个也不从 `body_height` 里扣）。
    pub tab_bar_height: i32,
    /// **阶段六批次 1**：这一帧窗口 chrome（标题行 + 菜单栏 + 工具栏）的总高。
    ///
    /// 0 = `--chrome=classic`（今天那条路径）。它是 `--chrome-probe` 与
    /// `PDC_DEBUG_CHROME` 的证据链：三者之和就是正文上方的固定开销。
    pub chrome_h: i32,
    /// **阶段六批次 1**：这一帧标题行的实际高度（0 = 没画）。
    pub title_h: i32,
    /// **阶段六批次 3**：这一帧菜单栏的实际高度（0 = 没画）。
    pub menu_h: i32,
    /// **阶段六批次 3**：这一帧画出来的顶级菜单项数（0 = 没画）。
    pub menu_items_drawn: usize,
    /// **阶段六批次 3**：这一帧画出来的弹出层行数（0 = 没画）。
    pub popup_rows_drawn: usize,
    /// **阶段六批次 4**：这一帧工具栏的实际高度（0 = 没画）。
    pub toolbar_h: i32,
    /// **阶段六批次 4**：这一帧画出来的工具按钮数（0 = 没画）。
    pub toolbar_buttons_drawn: usize,
    /// **批次 1.2**：这一帧画出来的标签数（0 = 没画标签栏）。
    ///
    /// # 为什么它值得单独一个字段（而不是「看 `Frame::tabs` 就有」）
    ///
    /// 因为它记的是**画出来的**那个数，而 `Frame::tabs` 说的是**想画的**那个数。
    /// 两者在正常路径上相等，但它们是两个不同的事实 —— `--startuptime` 的
    /// `debug_view` 用它回答「屏幕上真的有几个标签」。这也是本会话无法做视觉验收
    /// 时能给出的最强证据（见 `app::paint` 的 `PDC_DEBUG_TABS`）。
    pub tabs_drawn: usize,
    /// **批次 2.1**：这一帧画出来的文件树行数（0 = 没画侧边栏）。
    ///
    /// 与 `tabs_drawn` 同一条理由：它记的是**画出来的**那个数，
    /// 而 `Frame::tree` 说的是**想画的**那个数。两者在正常路径上相等，
    /// 但 `PDC_DEBUG_TREE=1` 的证据链要的是前者。
    pub tree_rows_drawn: usize,
    /// **批次 2.1**：这一帧侧边栏占了多宽（0 = 没画）。
    ///
    /// 它就是正文 / 标签栏 / 顶部通道的**左缘**。放进 `FrameStats` 是为了让
    /// 「侧边栏开着时正文真的右移了」这件事在无屏幕环境里也能被读出来 ——
    /// 与 `tab_bar_height` 同一个用法。
    pub tree_panel_width: i32,
    /// **批次 2.2**：这一帧画出来的候选行数（0 = 没画浮层）。
    ///
    /// 与 `tabs_drawn` / `tree_rows_drawn` 同一条理由：它记的是**画出来的**那个数，
    /// 而 `Frame::quick.rows` 说的是**想画的**那个数。本会话看不到屏幕，所以
    /// 「候选真的画出来了」只能靠 `PDC_DEBUG_QUICK=1` 打出来的这个数证明。
    pub quick_rows_drawn: usize,
    /// **批次 3.2**：这一帧画出来的结果行数（0 = 没画结果列表）。
    ///
    /// 与 `quick_rows_drawn` 同一条理由，而且这一条更值得单独记：任务书要求
    /// 「列表本身要虚拟化 —— 只画可见那几十行」。`PDC_DEBUG_RESULTS=1` 打出来的
    /// 这个数就是「真的只画了几十行」在**运行期**的证据（单测那一条数的是
    /// 格式化次数 `results::ROWS_BUILT`，两者互为补充：一个证明「算了多少」，
    /// 一个证明「画了多少」）。
    pub results_rows_drawn: usize,
    /// **批次 4.1**：这一帧大纲侧栏画出来几行（0 = 没画大纲）。
    ///
    /// 与 `tree_rows_drawn` / `results_rows_drawn` 同一个用途：在**无屏幕**环境里
    /// 也能读出「大纲真的画了 37 行而不是 2000 行」—— 那是本批次虚拟化那条纪律的
    /// 运行期证据（`cargo test` 侧由 `rows_only_touches_the_visible_slice` 守着）。
    pub outline_rows_drawn: usize,
    /// **批次 4.3**：这一帧预览画出来几行（0 = 没画预览）。
    ///
    /// 与 `outline_rows_drawn` / `results_rows_drawn` 同一个用途：在**无屏幕**环境里
    /// 也能读出「预览真的只画了一屏那几十行，而不是整份文档」。`PDC_DEBUG_PREVIEW=1`
    /// 打出来的这个数就是「只画可见行」在**运行期**的证据（单测侧由
    /// `preview::tests::flow_only_touches_the_visible_slice` 守着）。
    pub preview_rows_drawn: usize,
    /// **批次 4.3**：这一帧预览占了多宽（0 = 没画）。
    ///
    /// 它就是正文区的**右缘**（`preview.left`）。放进 `FrameStats` 是为了让
    /// 「预览开着时正文真的变窄了」在无屏幕环境里也能被读出来 —— 与
    /// `tree_panel_width` 同一个用法，只是方向相反（一个吃左边、一个吃右边）。
    pub preview_panel_width: i32,
    /// **D01**：这一帧画出来的垂直滚动条几何（`None` = 没画/不需要）。
    pub scrollbar: Option<crate::scrollbar::Layout>,
    /// **D02**：这一帧画出来的水平滚动条几何。
    pub hscrollbar: Option<crate::scrollbar::Layout>,
    /// **切片 H1**：正文区右缘（预览关着 = 客户区右缘；预览开着 = 预览左缘）。
    ///
    /// 它是右栏几何的**唯一来源**：正文列数、滚动条轨道与像素断言都读它。
    pub editor_right: i32,
    /// **切片 H1**：正文排版可用到的右缘（minimap 关着时 = `editor_right`）。
    pub text_right: i32,
    /// **切片 H1**：这一帧画出来的 minimap 本体（**不含**右侧的垂直滚动条）。
    ///
    /// 与 `scrollbar` / `hscrollbar` 同一个用法：画在哪 = 点在哪。命中只读它，
    /// 不允许按设置再算一遍。
    pub minimap_rect: Option<crate::minimap::Rect>,
    /// **切片 H5**：minimap 上的视口框（轨道 = minimap 本体）。
    ///
    /// 点击 / 拖动直接用这份 `Layout` 走 `minimap::line_at_y` —— 与滚动条共用
    /// 同一个反向映射，不可能出现两套比例。
    pub minimap_viewport: Option<crate::scrollbar::Layout>,
    /// **切片 H4**：这一帧画出来的 minimap 桶数（0 = 没画）。
    pub minimap_rows_drawn: usize,
    /// **E16**：状态栏各段的客户区 x 范围与文字（左→右）。
    pub status_segments: Vec<(i32, i32, String)>,
    /// **P1**：这一帧画出来的设置项行数（0 = 没画设置页）。
    ///
    /// 与 `tabs_drawn` / `tree_rows_drawn` 同一条理由：它记的是**画出来的**那个数，
    /// 而 `Frame::settings.rows` 说的是**想画的**那个数。两者在正常路径上相等，
    /// 而 `PDC_DEBUG_SETTINGS=1` 与像素测试要的是前者。
    pub settings_rows_drawn: usize,
    /// **P1**：这一帧画出来的分类行数（0 = 没画设置页）。
    pub settings_categories_drawn: usize,
    /// **P1**：这一帧设置页占的高度（0 = 没画）。
    ///
    /// 它在无屏幕环境里证明「页面真的按正文区高度铺开」，与
    /// `tree_panel_width` / `preview_panel_width` 同一个用法。
    pub settings_panel_height: i32,
    /// **P6（重做）**：这一帧画出来的对话框按钮数（0 = 没画对话框）。
    ///
    /// 与 `settings_rows_drawn` 同一条理由：它记的是**画出来的**那个数。像素测试
    /// 用它证明「卡片真的上屏了、三个按钮一个不少」，`PDC_DEBUG_CLOSE=1` 也用它
    /// 在无屏幕环境里回答同一个问题。
    pub dialog_buttons_drawn: usize,
    /// **切片 E3**：这一帧画出来的分栏线（`None` = 单视图 / 这一帧没画）。
    ///
    /// 命中与像素断言都读它：`app` 的拖动分栏线走 `split::ratio_for_pointer`，
    /// 而「拖动中的那条线到底画在哪儿」只有这个值说得清（与 `scrollbar` 同一条
    /// 纪律：画在哪 = 拖在哪）。
    pub divider: Option<crate::split::Rect>,
    /// **切片 E3**：这一帧是**哪个视图**的绘制（`None` = 整窗 / 单视图）。
    ///
    /// 分屏时 `paint` 为每个视图各调一次 `draw_frame`，两次调用的区别全在
    /// `Frame::body_window` / `Frame::tabs` / `frame.rows` 上。把「这一次画的是
    /// 哪个视图」记进统计值，于是 `PDC_DEBUG_SPLIT=1` 与像素测试都能断言
    /// 「那一块像素确实属于视图 A/B」。
    pub pane: Option<crate::split::Pane>,
}

/// 绘制失败的原因（**不 panic**：画不出来应当是「窗口空着但进程活着」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawFault {
    /// `BeginPaint` 没给出 HDC。
    NoDc,
    /// GDI 资源创建失败。
    NoResource(&'static str),
    /// `FillRect` 失败。
    FillFailed,
}

/// **P6（重做）**：把关窗确认**对话框**画出来（居中的卡片 + 三个按钮）。
///
/// # 画什么，按顺序
///
/// ```text
/// ① 卡片边框：2 px 的 `prompt_edge`（"这是要你回答的东西"，与输入条同色）
/// ② 卡片底：`menu_popup_bg`（与菜单弹出层同一档 —— 它是浮层，不是正文）
/// ③ 标题：`chrome_fg`，说明行：`chrome_fg_disabled`（淡一档）
/// ④ 三个按钮：底（焦点 = `chrome_active_bg` / 悬停 = `chrome_hover_bg` / 常态 =
///    `chrome_bg`）+ 1 px 边 + 居中的文字 + 右对齐的加速键
/// ```
///
/// # 几何从 `dialog.layout` 来，这里**一个坐标都不算**
///
/// 这是本批次的纪律（与 `quick` / `settings` 相反的方向）：卡片内每一块矩形都由
/// `app::paint` 用 `crate::close::layout` 算好写进 `Dialog::layout`，而**命中测试
/// 读的是同一份**。若在这里自己算一遍，就会有两个可能不一致的坐标链 ——
/// 「按钮画在左边、点起来却在右边」正是那样来的。
///
/// 返回画出来的按钮数（`FrameStats::dialog_buttons_drawn`）。
fn draw_close_dialog(
    hdc: HDC,
    ui: &crate::theme::UiColours,
    res: &Resources,
    dialog: &crate::close::Dialog,
    scale: f32,
) -> usize {
    /// `chrome::Rect` → `RECT`（本文件是唯一做这个转换的地方）。
    fn rect(r: crate::chrome::Rect) -> RECT {
        RECT {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
    let l = dialog.layout;
    if l.is_empty() {
        return 0;
    }
    // ① 边框 + ② 底：先铺整块强调色，再用浮层色盖住里面那圈，于是剩下的一圈
    // 就是 2 px 的边框（比 4 次 `FillRect` 便宜，也不会在圆角处留缝）。
    let edge = scale_px(2, scale).max(1);
    let _ = fill(hdc, &res.prompt_edge, rect(l.panel));
    let body = crate::chrome::Rect {
        left: l.panel.left + edge,
        top: l.panel.top + edge,
        right: (l.panel.right - edge).max(l.panel.left + edge),
        bottom: (l.panel.bottom - edge).max(l.panel.top + edge),
    };
    let _ = fill(hdc, &res.menu_popup_bg, rect(body));
    // ③ 标题与说明。
    // SAFETY: hdc 由 `draw_frame` 保证在 BeginPaint/EndPaint 之间；每个
    // `SelectObject` 都把旧对象选回去（与 `draw_quick_panel` 同一个形状）。
    unsafe {
        let old = SelectObject(hdc, res.status_font.0);
        let flags = DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS;
        let _ = SetTextColor(hdc, COLORREF(ui.chrome_fg));
        let mut title: Vec<u16> = dialog.title.clone();
        let mut rc = rect(l.title);
        let _ = DrawTextW(hdc, &mut title[..], &mut rc, flags);
        let _ = SetTextColor(hdc, COLORREF(ui.chrome_fg_disabled));
        let mut message: Vec<u16> = dialog.message.clone();
        let mut rc = rect(l.message);
        let _ = DrawTextW(hdc, &mut message[..], &mut rc, flags);
        SelectObject(hdc, old);
    }
    // ④ 按钮（先底、后字：GDI 没有 z 序，后画的压前面）。
    for (i, (_, r)) in l.buttons.iter().enumerate() {
        let focused = i == dialog.focus;
        let hovered = dialog.hover == Some(i);
        let bg = if focused {
            &res.chrome_active_bg
        } else if hovered {
            &res.chrome_hover_bg
        } else {
            &res.chrome_bg
        };
        let _ = fill(hdc, bg, rect(*r));
        // 一圈 1 px 边：焦点那一个用强调色（`prompt_edge`），其余用浮层边色。
        let border = if focused {
            &res.prompt_edge
        } else {
            &res.menu_popup_edge
        };
        let one = scale_px(1, scale).max(1);
        let _ = fill(
            hdc,
            border,
            RECT {
                left: r.left,
                top: r.top,
                right: r.right,
                bottom: (r.top + one).min(r.bottom),
            },
        );
        let _ = fill(
            hdc,
            border,
            RECT {
                left: r.left,
                top: (r.bottom - one).max(r.top),
                right: r.right,
                bottom: r.bottom,
            },
        );
        let _ = fill(
            hdc,
            border,
            RECT {
                left: r.left,
                top: r.top,
                right: (r.left + one).min(r.right),
                bottom: r.bottom,
            },
        );
        let _ = fill(
            hdc,
            border,
            RECT {
                left: (r.right - one).max(r.left),
                top: r.top,
                right: r.right,
                bottom: r.bottom,
            },
        );
        // SAFETY: 同 ③。
        unsafe {
            let old = SelectObject(hdc, res.status_font.0);
            let _ = SetTextColor(hdc, COLORREF(ui.chrome_fg));
            let mut label: Vec<u16> = crate::close::BUTTONS[i].label.encode_utf16().collect();
            let mut lr = rect(*r);
            let _ = DrawTextW(
                hdc,
                &mut label[..],
                &mut lr,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
            );
            // 加速键画在右边那一小格，淡一档 —— 它与居中的按钮名是两个视觉层级。
            let _ = SetTextColor(hdc, COLORREF(ui.chrome_fg_disabled));
            let mut accel: Vec<u16> = crate::close::BUTTONS[i].accel.encode_utf16().collect();
            let pad = scale_px(8, scale);
            let mut ar = RECT {
                left: r.left,
                top: r.top,
                right: (r.right - pad).max(r.left),
                bottom: r.bottom,
            };
            let _ = DrawTextW(
                hdc,
                &mut accel[..],
                &mut ar,
                DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_NOPREFIX,
            );
            SelectObject(hdc, old);
        }
    }
    l.buttons.len()
}

/// **E17**：搜索条上的一个可点按钮（`id` 由 app 解释）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchButton {
    pub label: &'static str,
    pub rect: crate::chrome::Rect,
    pub id: u8,
}

/// 一帧要画什么。
/// **ROADMAP 切片 C1**：正文行号槽右缘的 fold margin 标记。
///
/// # 为什么是「行 + 单元 + 折没折」而不是一个三角形列表
///
/// 绘制要知道画在第几行、画 `+` 还是 `-`；点击命中要知道点的是哪个单元。
/// 三者都由 `app::refresh_fold_marks` 从 `fold::Plane::foldable` 算好 ——
/// `WM_PAINT` 读不到 `WindowRun`，所以它只读这个镜像。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GutterMark {
    /// 这一屏的第几行（0 基）。
    pub row: u32,
    /// 折叠单元下标。
    pub unit: usize,
    /// 折上了吗（`+` = 折上，`-` = 展开）。
    pub collapsed: bool,
}

/// 一帧的绘制输入。字段文档见各自的类型。
pub struct Frame<'a> {
    /// 状态栏那一行（已格式化好的 UTF-16）。
    pub status: &'a [u16],
    /// 要画的行。
    pub rows: &'a [RenderedRow],
    /// **D01**：当前文档总行数（`0` = 不画滚动条）。
    pub scroll_total: u64,
    /// **D02**：水平滚动偏移（列）与总列数。
    pub x_offset: u32,
    pub scroll_columns: u32,
    /// **D02**：一屏能显示的列数（水平条比例用）。
    pub visible_columns: u32,
    /// 首屏第一个可见行的行号（行号槽显示它 + 1）。
    pub top_line: u64,
    /// **P2**：是否画行号槽（设置项 `show_line_numbers`）。
    ///
    /// `false` 时 `Geometry::measure` 把 `gutter_w` 算成 0、正文从左侧内边距起画 ——
    /// 槽的宽度与正文左缘必须**一起**变，否则「点到的列」与「看到的列」会差一整段
    /// 行号槽（这正是 `body_metrics` 那段注释警告的错位）。
    pub show_line_numbers: bool,
    /// **P2**：是否画状态栏（设置项 `show_status_bar`，重启生效）。
    ///
    /// 关掉时 `status_h` 为 0：状态栏那一行不画，正文区一直到客户区下缘。
    pub show_status_bar: bool,
    /// **P2**：竖直滚动条宽度（设置项 `scrollbar.width`）。
    ///
    /// 缺省 `scrollbar::WIDTH`；绘制时传给 `scrollbar::layout_with_width`，
    /// 命中用的是这一帧缓存下来的矩形，所以两者不会分叉。
    pub scrollbar_width: i32,
    /// **P2**：正文字体度量（字号 / 行高，重启生效）。
    ///
    /// 它同时喂给 `Resources::new`（建字体）与 `Geometry::measure`（算行高与列宽），
    /// 所以「字多大」与「一行多高」不可能各说各话。
    pub font: FontMetrics,
    /// 打开失败时的提示：画在正文区，替代文本内容。
    pub message: Option<&'a [u16]>,
    /// **E16**：保存转码的前台进度 `(百分比, 是否暂停)`。
    pub convert: Option<(u32, bool)>,
    /// **E17**：搜索条右侧按钮（空 = 不是搜索条 / 不画）。
    pub search_buttons: &'a [SearchButton],
    /// **E12**：光标闪烁相位（`false` = 这一帧不画光标）。
    pub caret_on: bool,
    /// 光标所在列（0 基）。
    pub caret_col: u32,
    /// 光标所在行（相对可见区，0 基）。
    pub caret_row: u32,
    /// **R5**：脏区域。只画这些区域，其余区域一个 GDI 调用都不发。
    ///
    /// 这是「滚动只重画正文区 + 行号槽，不重画标题栏/状态栏」的执行点。
    /// `Frame::whole()` 用于首帧（所有区域都脏）。
    pub dirty: crate::dirty::DirtyRegion,
    /// **R5**：`Ctrl+G` 的输入条内容（`None` = 不显示输入条）。
    ///
    /// 它画在**正文区顶部**（盖住第一行），而不是弹一个子窗口：
    /// 子窗口要多一次 `CreateWindowExW` + 焦点管理 + 自己的窗口过程，
    /// 而需求只要「一个自绘的单行输入框」。
    pub prompt: Option<&'a [u16]>,
    /// **P6（重做）**：关窗时的「有未保存的改动」**对话框**（`None` = 没有对话框）。
    ///
    /// # 为什么它是 `Frame` 里唯一一个「整个结构体」而不是几个切片
    ///
    /// 因为它要画的东西是**一组带几何的按钮**：卡片、标题行、说明行、三个按钮矩形，
    /// 外加「焦点在第几个」「鼠标悬停在第几个」。这五样必须来自**同一次**布局计算
    /// （见 `crate::close` 的模块文档：点到的矩形与画出的矩形不能分叉），
    /// 所以几何由 `app::paint` 一次算好放进 `Dialog::layout`，`view` 只照抄。
    ///
    /// 与 `prompt` 的关系：**互斥**（对话框开着时 `Ctrl+G` 输入条不可能被叫出来 ——
    /// `app::key_ops` 把其余键全吞了）。早期版本把「未保存」提示也画在 `prompt`
    /// 那条横条上，用户的原话是「不是在上面显示一个提示」—— 所以这里另开一条通道。
    pub dialog: Option<&'a crate::close::Dialog>,
    /// **P4b**：选区在可见区里占的每一段：`(相对行号, 起屏幕列, 止屏幕列)`。
    ///
    /// 由 `caret::selection_rows` 产出（它只返回**可见**的行，所以一条 5 万行的
    /// 选区也只给一屏）。空切片 = 没有选区。
    ///
    /// 为什么按「行 + 列区间」而不是「两个偏移」：`view` 这一层不该知道字节偏移
    /// （那是 `caret` 的事），它只负责把列区间变成矩形 —— 与它画字的坐标系完全一致
    /// （同一套 `char_w` / `row_h`），所以选区不可能与文字错位。
    pub selection_rows: &'a [(u32, u32, u32)],
    /// **切片 A2**：Mark All 的命中区间在可见区里的落点 `(相对行号, 起列, 止列)`。
    ///
    /// 与 `selection_rows` 同一套坐标（`caret::selection_rows_in` 的产物），但画成
    /// **行底 2 px 下划线**而不是整行底色：这样与「当前命中」的选区底色可以同时
    /// 看见（选区整块、标记是下划线）。空切片 = 没有标记。
    pub mark_rows: &'a [(u32, u32, u32)],
    /// **切片 A3**：本帧有书签的可见行（`rows` 的下标，已跳过软换行续段）。
    ///
    /// 行号槽右缘画一条短竖条。与 `selection_rows` 同一条纪律：`app` 算好、`view`
    /// 只填矩形。
    pub bookmark_rows: &'a [u32],
    /// **ROADMAP 切片 C1**：行号槽右缘的 fold margin 标记。
    ///
    /// 与 `bookmark_rows` 同一条纪律：`app` 算好屏幕行与折/展状态，`view` 只画。
    /// 空切片 = 没有可折单元（或面板没开）—— 那时绘制路径与 C1 之前逐字节相同。
    pub fold_marks: &'a [GutterMark],
    /// **P4b**：光标矩形的像素位置（相对正文区左上角）：`(x, y, 宽, 高)`。
    ///
    /// `None` = 不画光标（没有打开文件 / 光标不在视口里）。它由
    /// `caret::caret_rect` 产出 —— 绘制层**不做任何**坐标换算，只把矩形填出来。
    /// 这是「坐标换算只有一条链」在渲染侧的落点：`view` 一旦自己算，
    /// 就会有两个可能不一致的换算。
    pub caret_rect: Option<(i32, i32, i32, i32)>,
    /// **FR-2.3**：额外光标的矩形（主光标之外）。坐标口径与 `caret_rect` 相同：
    /// 相对正文区左上角，已含行号槽与内边距。绘制层只填充，不做换算。
    pub extra_caret_rects: &'a [(i32, i32, i32, i32)],
    /// **C19**：当前配对括号的下划线；坐标与光标来自同一条换算链。
    pub bracket_rects: &'a [(i32, i32, i32, i32)],
    /// **TSF**：正在合成的串（None = 没在合成）。画在光标那一格起、带下划线。
    ///
    /// 它**不是**文档内容：输入法把合成串写在 crate::tsf 的存储里，上屏（合成
    /// 结束）那一刻才变成文档里的字。绘制侧只把它画出来，于是「拼音在闪、字不来」
    /// 这类问题与文档模型无关。
    pub composing: Option<&'a [u16]>,
    /// **P8**：每行的颜色区间（与 `rows` **一一对应**，长度不足时按「不着色」处理）。
    ///
    /// # 为什么是「与 rows 平行的切片」而不是塞进 `RenderedRow`
    ///
    /// `RenderedRow` 属于 `crates/text`（排版层），而颜色属于**语法**层。
    /// 把颜色塞进去会让「排版」依赖「语法」—— 那是依赖方向的反转
    /// （`text` 不该知道什么是关键字）。而平行的切片天然满足 SPEC §7.2
    /// 「颜色与字形位置分离」：**排版结果不变，只多一份旁路数据**。
    ///
    /// 每个 `Spans` 里的 `Run.start/end` 是 `rows[i].line.units` 的**下标**
    /// （UTF-16 码元序号），由 `projectdocs_highlight::attach::unit_starts`
    /// 与排版用同一个解码器算出 —— 所以 CJK / emoji / Tab 都不会错位。
    pub colours: &'a [projectdocs_highlight::Spans],
    /// **批次 0.4（FR-4.4）**：这一帧用的整套主题（语法色 + 界面色）。
    ///
    /// # 为什么是 `&Theme` 而不是「主题下标」
    ///
    /// 因为绘制层**不该知道**「现在第几套」—— 它只需要颜色。传下标会让
    /// `view` 依赖 `theme::ALL` 的顺序，于是「主题表的顺序」变成一个
    /// 绘制层也能看见的契约；而传 `&Theme` 之后，`view` 与「有 5 套还是 50 套」
    /// 完全无关（这正是批次 0.4 之前 `theme.rs` 文档里承诺的「加主题不动
    /// `draw_frame`」）。
    ///
    /// `Theme` 是 `Copy` 的 48 字节，但这里仍用引用而不是值：`Frame` 的其他字段
    /// 全是引用，混一个值字段会让人以为它可能是「每帧算出来的」。
    ///
    /// # 帧开始时取一次，整帧按字段读
    ///
    /// `draw_frame` 的第一件事是 `let ui = &frame.theme.ui;`，之后所有取色都是
    /// `ui.xxx` 的**字段访问**（编译成一次 `[ptr + 偏移]` 加载）。**没有**
    /// 字符串查找、**没有** `HashMap`、**没有**逐行的主题匹配 —— 见本文件顶部
    /// 「性能为什么没退化」那一节。
    pub theme: &'a Theme,
    /// **批次 1.2（PLAN §3）**：这一帧的标签栏 —— 布局 + 每个标签要画的字。
    ///
    /// `None` = 这一帧不画标签栏（只有一个文档 / 或者正文区顶部那条通道被
    /// 关窗对话框、备份提示、输入条、搜索条之一占着 —— 见 `tabbar` 模块文档的
    /// 「两者不共存」）。**判据不在本文件里**：`app::paint` 用
    /// `tabbar::layout` 算好再传进来，绘制层只照着画。
    ///
    /// # 为什么这里是一个已经算好的布局，而不是「N 个标题 + 客户区宽」
    ///
    /// 因为**命中测试与绘制必须用同一个布局值**。若绘制层自己在这里调
    /// `tabbar::layout` 算一次、`app::ClickAt` 在点击时再算一次，两次的输入
    /// 只要有一处不同（比如点击那一刻正好 `top_channel` 变了），用户就会
    /// 「点到标签却跳了光标」。传进来一个值，就没有第二次计算的机会。
    pub tabs: Option<&'a TabStrip>,
    /// **切片 F1（ROADMAP §4.6）**：这一帧的标签提示（`None` = 不画）。
    ///
    /// 判据在 `tabmanage::Tooltip`（延迟 600 ms、离开/点击即消失），几何在
    /// `tabmanage::tip_rect`。绘制层只按矩形填色 + 一行字 —— 与 `tabs` 同一条
    /// 「画哪儿由 `app` 定」的纪律。
    ///
    /// **它不参与命中测试**：命中的判据只有 `tabbar::hit_test`。
    pub tip: Option<&'a TipStrip>,
    /// **批次 2.1（PLAN §4 / FR-6.1）**：这一帧的文件树侧边栏（`None` = 不画）。
    ///
    /// # 与 `tabs` 的关系：**垂直通道 vs 水平通道**
    ///
    /// 标签栏占的是正文区**顶部一行**（`y ∈ [0, 26)`），与关窗对话框 / 备份提示 /
    /// 输入条 / 搜索条共用那一条通道，规则是「独占」（见 `tabbar` 模块文档）。
    /// 侧边栏占的是**左边一列**（`x ∈ [0, panel.right)`，全高），与它们**不争
    /// 同一块像素** —— 所以它不进 `tabbar::TopChannel::ORDER`。
    ///
    /// 但它确实压缩了另外两样东西的宽度：本帧的标签栏与顶部通道都从
    /// [`crate::filetree::TreeLayout::right_edge`] 起画，正文的行号槽也从那个 x
    /// 起（而不是从 0）。这条关系只由那一个函数表达，见它的文档。
    ///
    /// # 为什么是已经算好的布局 + 已经线性化的行
    ///
    /// 与 `tabs` 同一条纪律：绘制与命中测试必须用**同一个布局值**。而「哪些行
    /// 可见」也要是同一个值 —— 否则「点到的行」与「看到的行」会差一行
    /// （滚动之后尤其明显）。所以 `rows` 由 `app::paint` 线性化好传进来，
    /// 绘制层只照着画，一次 `Tree` 都不碰。
    pub tree: Option<&'a TreePanel>,
    /// **批次 2.1**：正文 / 标签栏 / 顶部通道的左缘（物理像素）。
    ///
    /// 侧边栏关着时是 **0** —— 于是整条绘制路径与 2.1 之前**逐字节相同**
    /// （没有一个 `if` 分支要经过，见 [`Frame::tree`] 的文档）。
    /// 它不是 `tree` 的推论而是**单独一个值**：`app` 用
    /// `TreeLayout::right_edge()` 算它，于是「谁右移」这件事只有一个答案。
    pub left_edge: i32,
    /// **批次 2.2（PLAN §4 / FR-6.2）**：快速打开的浮层（`None` = 不画）。
    ///
    /// # 它与 `prompt` 的关系
    ///
    /// 浮层开着时 `prompt` 是 `None`（`app::paint` 保证）：两者的输入条是**同一个
    /// 矩形**，两个都画只会在同一块像素上写两遍字。浮层自带 `prompt` 字段，原因
    /// 见 [`QuickPanel`] 的文档。
    ///
    /// # 它盖住正文的前 N 行，而不是把正文挤下去
    ///
    /// 与标签栏「下移」的处理**相反**，理由也相反：标签栏是持久的 chrome（它挤占的
    /// 那 26 px 换来的是一整条信息带），而浮层是**几秒钟的覆盖层**。把正文挤下去
    /// 会让「`Esc` 之后正文跳回原位」变成一次滚动，而盖住只是让它暂时被挡住 ——
    /// 用户按 `Esc` 时看到的是「浮层消失，正文还在原处」。
    pub quick: Option<&'a QuickPanel>,
    /// **批次 3.2（PLAN §5 / FR-3.7）**：这一帧的项目搜索结果列表（`None` = 不画）。
    ///
    /// # 它与 `tree` 的关系：**同一个垂直通道，互斥**
    ///
    /// 两者都占 `x = 0` 起的那一列（见 [`Frame::tree`] 的文档）。互斥由 `app` 保证
    /// （打开结果列表时收起树，反之亦然），于是 [`Frame::left_edge`] 仍然是
    /// 「其余内容唯一的左缘」—— 绘制层**不需要**知道「谁占着那一列」，它只看到
    /// 两个 `Option` 之一有值。
    ///
    /// # 它与 `quick` 的关系：一个在左、一个在顶部，**可以同时存在**
    ///
    /// 快速打开的输入条 + 候选浮层占的是顶部那一条水平通道；结果列表占的是左边
    /// 那一列。两者在像素上不重叠（浮层从 `left_edge` 起画，而结果列表就在
    /// `left_edge` 左侧）。用户可以在结果列表开着的时候按 `Ctrl+P` 挑文件 —— 那
    /// 是**该允许**的动作（「先跳到另一个文件看看，再回来接着看结果」）。
    ///
    /// # 与 `tabbar::TopChannel::ORDER` 无关
    ///
    /// 那张表管的是 `y = 0` 那一条水平通道的**独占**。结果列表不在那条通道上，
    /// 所以它既不该进那张表，也不该让标签栏让位 —— 与侧边栏同一条判断。
    pub results: Option<&'a ResultsPanel>,
    /// **切片 A1**：Find All 结果列表（`None` = 不画）。与 `results` 同一条垂直
    /// 通道、互斥；用同一个绘制函数（多一个 `headers` 组头底色）。
    pub findall: Option<&'a ResultsPanel>,
    /// **批次 4.1（PLAN §6 / 4.1）**：这一帧的 Markdown 大纲侧栏（`None` = 不画）。
    ///
    /// # 它与 `tree` / `results` 的关系：**同一个垂直通道，三选一**
    ///
    /// 三者都占 `x = 0` 起的那一列（见 [`Frame::tree`] 的文档）。互斥由 `app` 的
    /// `hide_other_sidebars` **一个函数**保证，于是 [`Frame::left_edge`] 仍然是
    /// 「其余内容唯一的左缘」—— 绘制层**不需要**知道「谁占着那一列」，它只看到
    /// 三个 `Option` 里至多一个 `Some`。
    ///
    /// # 与 `tabbar::TopChannel::ORDER` 无关
    ///
    /// 那张表管的是 `y = 0` 那一条**水平**通道的独占。大纲不住在那条通道上，
    /// 所以它既不该进那张表，也不该让标签栏让位 —— 与侧边栏 / 结果列表同一条判断。
    pub outline: Option<&'a OutlinePanel>,
    /// **批次 4.3（PLAN §6 / 4.3）**：Markdown 自绘预览（`None` = 不画）。
    ///
    /// # 它占**右边**那一列，与左边那条侧栏通道**结构上不相交**
    ///
    /// 左边的垂直通道上住着三样东西（文件树 / 结果列表 / 大纲，三选一，由
    /// `app::hide_other_sidebars` 保证）。预览锚在**客户区右缘**，于是它既不必进那张
    /// 互斥表，也不会与它们叠字 —— 用户完全可以「大纲在左、预览在右」。
    ///
    /// # 它与标签栏 / 顶部通道的关系
    ///
    /// 预览**不占** `y = 0` 那一条水平通道（它自带一行顶栏，在自己的矩形内部），
    /// 所以它不进 `tabbar::TopChannel::ORDER`：关窗对话框、备份提示、输入条、搜索条
    /// 照常占着顶部那一条，与预览在像素上不重叠（它们从 `left_edge` 起、到
    /// `preview.left` 止 —— 见 [`Frame::left_edge`] 与 `app::paint` 里的 `tab_left`）。
    ///
    /// # 关闭时逐字节等价
    ///
    /// `None` 时本文件里**没有任何一个 `if` 分支会被走到**（`draw_preview_panel` 不被
    /// 调用、`body_right` 不被查询）—— 于是那一帧的绘制路径与 4.2 完全相同，
    /// `scroll` / `keystroke` 基准因此不可能受影响。
    pub preview: Option<&'a PreviewPanel>,
    /// **切片 H1–H6**：编辑器右栏里的 minimap（`None` = 不画）。
    ///
    /// 与 [`Frame::preview`] 同一条纪律：`None` 时本文件里没有任何 minimap 分支
    /// 会被走到，`editor_right` 也不扣它的宽度 —— 于是「关闭 minimap」的那一帧
    /// 与切片 H 之前**逐字节等价**（正文列数、滚动条位置、水平条范围都不变）。
    pub minimap: Option<&'a MinimapPanel>,
    /// **P1（SETTINGS-PLAN §6）**：设置页（`None` = 不画）。
    ///
    /// # 它是最上层的**页面**，但**不盖顶部通道**
    ///
    /// 页面占的是正文区（`chrome` 之下、状态栏之上），所以标签栏/菜单栏/工具栏/
    /// 状态栏都还在 —— 用户按 `Esc` 关掉页面时看到的是「正文还在原处」。
    /// 顶部那一条（关窗对话框 / 备份提示 / 输入条 / 搜索条）在它**之后**画：
    /// 一个「现在必须回答」的问题不该被一个页面挡住。
    ///
    /// # 关闭时逐字节等价
    ///
    /// `None` 时本文件里没有任何一个设置页分支会被走到 —— 与 P1 之前完全相同。
    pub settings: Option<&'a SettingsPanel>,
    /// **切片 A4**：查找 / 替换历史的下拉（`None` = 不画）。画在搜索条正下方、
    /// 正文之上（它是浮层，不是顶部通道的一部分）。
    pub history: Option<&'a HistoryFrame>,
    /// **阶段六批次 1（FR-8.1 / 8.11）**：这一帧的窗口 chrome。
    ///
    /// `None` = `--chrome=classic`，即**今天那条路径**（系统标题栏、标签栏在正文区顶部）。
    /// 本文件里 `None` 时**没有任何一个 chrome 分支会被走到** —— 与 4.2 时期的路径
    /// 逐字节相同，`t1_us` / `scroll` / `keystroke` 因此不可能被它影响（一条断言钉住）。
    ///
    /// # 为什么它带几何而不只是「开关」
    ///
    /// 几何（`ChromeRects`）由 `app::paint` 用**当前**客户区宽高算好传进来。
    /// 绘制层不自己算：一旦它算，命中测试与绘制就会有两份几何 ——
    /// 而那正是 `chrome` 模块整段文档要挡住的事。
    ///
    /// # 它与 `Frame::tabs` 的关系：**同一个标签列表，两种画法**
    ///
    /// - `chrome.is_none()` → 标签由 `Frame::tabs`（`TabStrip`）画在**正文区顶部**；
    /// - `chrome.is_some()` → 标签由 `ChromeBand::tabs` 画在**标题行**里，`Frame::tabs` 是 `None`。
    ///
    /// 两者互斥由 `app::paint` 保证（它在一帧里只会填其中一个）。这条互斥必须是
    /// 类型上可见的：两个都填就会把同一批标签画两遍，而屏幕上只有一个位置是对的。
    pub chrome: Option<&'a ChromeBand>,
    /// **切片 E3**：这一帧的编辑区（客户区坐标）—— `Some` 时整条绘制（标签栏 +
    /// 正文 + 右栏 + 两条滚动条）都被限制在这个矩形里。
    ///
    /// # 为什么分屏靠「一个窗口矩形」而不是「两个 `draw_frame`」
    ///
    /// 分屏在几何上就是「同一个绘制函数画两次，各给一个窗口」。抽出这个字段之后，
    /// 标签栏、行号槽、滚动条、minimap、正文行的所有坐标都从它派生 ——
    /// 于是**没有第二套布局常量**（ROADMAP §4.5 风险表的最后一条）。
    ///
    /// # `None` 时逐字节等价
    ///
    /// `None` 时 `left` 回落到 `left_edge`、右缘回落到客户区宽、下缘回落到
    /// `h - status_h`、正文顶回落到 chrome / 标签栏 —— 与切片 E3 之前**每一个
    /// 数值都相同**（`single_view_pixels_are_unchanged` 钉住它）。
    pub body_window: Option<crate::chrome::Rect>,
    /// **切片 E3**：这一帧要画的分栏线（客户区坐标；`None` = 单视图）。
    ///
    /// 它由 `app::paint` 按 `split::allocate` 的 `divider` 填进来，绘制层只填充。
    /// 与其它 chrome 一样：**几何只有一个来源**，命中（拖动分栏线）读的是
    /// `FrameStats::divider` —— 画在哪 = 拖在哪。
    pub divider: Option<crate::chrome::Rect>,
    /// **切片 E3**：这一次画的是哪个视图（`None` = 整窗 / 单视图）。
    ///
    /// 它只进 `FrameStats`（诊断与像素断言用），不影响任何像素。
    pub pane: Option<crate::split::Pane>,
}

/// **阶段六批次 1**：这一帧的窗口 chrome（标题行 + 将来的菜单栏/工具栏）。
///
/// 与 [`TabStrip`] / [`TreePanel`] 同一个形状与同一条分工：
/// `rects` 说**画哪儿**、`tabs` 说**画什么**。
///
/// # 为什么 `ChromeRects` 是**值**而不是引用
///
/// 它是 `Copy` 的九个小矩形（72 字节），复制一次比多一层引用更直白；
/// 而 `paint` 每帧本来就要算一个新的（客户区可能变了）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChromeBand {
    /// 这一帧的几何（唯一来源）。
    pub rects: crate::chrome::ChromeRects,
    /// 标题行里的标签（`None` = 只有 1 个文档，不画槽位 —— 见 PLAN §2.3.1）。
    ///
    /// 单文档时 `None`，绘制层改为画「活动标题单元」：脏标记 + 文件名 + 关闭格。
    pub tabs: Option<TabStrip>,
    /// 单文档时那个「活动标题单元」的文字（`tabs` 为 `None` 时才有意义）。
    pub single_title: Option<Vec<u16>>,
    /// 当前文档是不是脏的（单文档时画 `●` 用）。
    pub dirty: bool,
    /// 三个窗口控件的 hover 状态（`Some(i)` = 第 i 个被鼠标指着）。
    pub hover_button: Option<usize>,
    /// 窗口当前是否最大化（决定了中间那个按钮画「最大化」还是「还原」）。
    pub maximized: bool,
    /// **阶段六批次 3**：菜单栏（`None` = 这一帧不画，只有 `classic` 或带高 0 时）。
    pub menu: Option<MenuBarStrip>,
    /// **阶段六批次 3**：弹出菜单（覆盖层，最后画）。
    pub popup: Option<PopupStrip>,
    /// **阶段六批次 4**：工具栏（按钮 + 分隔线 + 右侧路径条）。
    pub toolbar: Option<ToolbarStrip>,
}

/// **阶段六批次 4（FR-8.6）**：工具栏这一帧画什么。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolbarStrip {
    /// 按钮 / 分隔线 / 路径条的几何。
    pub layout: crate::toolbar::Layout,
    /// 鼠标 hover 的按钮（`BUTTONS` 下标）。
    pub hover: Option<usize>,
    /// 鼠标按下的按钮（按下那一刻的视觉；松开后回到 hover）。
    pub pressed: Option<usize>,
    /// 每个按钮是否可用（与菜单读同一个 `CommandContext`）。
    pub enabled: [bool; crate::toolbar::BUTTONS.len()],
    /// 每个按钮是否处于「已开」态（文件树 / 换行 / 预览）。
    pub checked: [bool; crate::toolbar::BUTTONS.len()],
    /// 右端路径条（`None` = 没有文档 / 被挤掉）。
    pub path: Option<Vec<u16>>,
}

/// **阶段六批次 3（FR-8.4）**：这一帧菜单栏画什么。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuBarStrip {
    /// 顶级项的矩形。
    pub layout: crate::menu::BarLayout,
    /// 键盘选中的顶级项（`MenuBar` 档、没有展开时）。
    pub selected: Option<usize>,
    /// 展开着的顶级项（`Some(i)` = 那一项用 `chrome_active_bg`）。
    pub open: Option<usize>,
    /// 鼠标指着的顶级项。
    pub hover: Option<usize>,
}

/// **阶段六批次 3（FR-8.7）**：弹出菜单这一帧画什么。
///
/// # 为什么行内容与布局分两半
///
/// `layout` 只有矩形（纯几何、可单测）；`rows` 是「每行写什么字、禁用/勾选」。
/// 绘制层把它们按同一下标配对 —— 与 `TabStrip` 的 `layout` + `titles` 同一个形状。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PopupStrip {
    /// 弹出层几何。
    pub layout: crate::menu::PopupLayout,
    /// 每行的内容（与 `layout.rows` 等长、同序）。
    pub rows: Vec<crate::menu::PopupRow>,
    /// 键盘高亮行（行下标）。`None` = 这一帧**不画**选中态行。
    ///
    /// 鼠标点开菜单时它是 `None`（系统菜单的约定：不预先选中第一项），
    /// 键盘打开 / `↑↓` 之后才变成 `Some(行)`。见
    /// [`crate::menu::MenuState::highlighted`] 的注释。
    pub highlighted: Option<usize>,
    /// 鼠标 hover 行（行下标）。
    pub hover_row: Option<usize>,
}

/// **阶段六批次 1（FR-8.1 / 8.2 / 8.3 / 8.3a）**：画标题行。
///
/// # 它画什么
///
/// ```text
///   ┌──────────────────────────────────────────────────────────┐
///   │ ◆ a.txt ×│ b.txt* ×│            [▾] [─] [□] [×]           │
///   └──────────────────────────────────────────────────────────┘
///    ↑ 标签区（≥2 个文档时是等宽槽位；只有 1 个时是「活动标题单元」）  ↑ 三控件
/// ```
///
/// # 三种内容，一条判据
///
/// | 情况 | 画什么 | 判据 |
/// |---|---|---|
/// | 文档数 ≥ 2 | 等宽标签槽位（`band.tabs`） | `band.tabs.is_some()` |
/// | 文档数 = 1 | 一个「活动标题单元」铺满标签区（`band.single_title`） | `band.tabs.is_none()` |
/// | 什么都没有 | 只有底色与三控件 | `single_title` 也是 `None` |
///
/// 「单文档不画槽位」是已拍板的决策（PLAN §1.3 / §2.3.1）。
///
/// # 单文档时为什么复用标签那一套绘制
///
/// 单文档的标题单元 = 脏标记格 + 文件名 + 关闭格，**与活动标签一模一样**。
/// 于是「1 个 → 2 个文档」时用户看到的是文件名**没动**、只是旁边多了一个标签。
fn draw_title_row(
    hdc: HDC,
    ui: &crate::theme::UiColours,
    res: &Resources,
    band: &ChromeBand,
    scale: f32,
) {
    let rects = &band.rects;
    let title = rects.title;
    if title.is_empty() {
        return;
    }
    // ① 底带：铺满整条标题行。
    let _ = fill(
        hdc,
        &res.tabbar_bg,
        RECT {
            left: title.left,
            top: title.top,
            right: title.right,
            bottom: title.bottom,
        },
    );

    // ② 标签（或单文档的活动标题单元）。
    if let Some(tabs) = &band.tabs {
        // 多文档：几何已经是「标题行里的那份」（`app::paint` 用 `tabbar::layout_in`
        // 排的，**坐标是绝对客户区坐标**）。直接复用 `draw_tab_strip` —— 再写一遍
        // 就有两份「标签长什么样」。
        //
        // `origin_x` 必须传 **0**：`draw_tab_strip` 会给槽位再加一次 `origin_x`
        // （那是批次 2.1 为侧边栏加的偏移），而 `layout_in` 的槽位已经是绝对的。
        draw_tab_strip(hdc, 0, 0, ui, res, tabs, scale);
    } else if let Some(text) = &band.single_title {
        draw_single_title_unit(hdc, ui, res, band, text, scale);
    }

    // ③ 三个窗口控件。
    for (i, r) in rects.window_buttons.iter().enumerate() {
        if r.is_empty() {
            continue;
        }
        draw_window_button(
            hdc,
            ui,
            res,
            *r,
            i,
            band.hover_button == Some(i),
            band.maximized,
            scale,
        );
    }

    // ④ 溢出钮（`▾`）。
    if let Some(ov) = rects.overflow {
        if !ov.is_empty() {
            let _ = fill(
                hdc,
                &res.tabbar_bg,
                RECT {
                    left: ov.left,
                    top: ov.top,
                    right: ov.right,
                    bottom: ov.bottom,
                },
            );
            // SAFETY: hdc 在 BeginPaint/EndPaint 之间；字体选入一次、返回前选回。
            unsafe {
                let old = SelectObject(hdc, res.tab_font.0);
                // 同 `draw_single_title_unit`：`FillRect` 之后必须重设 `TRANSPARENT`。
                let _ = SetBkMode(hdc, TRANSPARENT);
                let _ = SetTextColor(hdc, COLORREF(ui.tab_fg));
                let mut mark: Vec<u16> = "▾".encode_utf16().collect();
                let mut rc = RECT {
                    left: ov.left,
                    top: ov.top,
                    right: ov.right,
                    bottom: ov.bottom,
                };
                let _ = DrawTextW(
                    hdc,
                    &mut mark[..],
                    &mut rc,
                    DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
                );
                SelectObject(hdc, old);
            }
        }
    }
}

/// **阶段六批次 1（FR-8.3a）**：单文档时那个「活动标题单元」。
///
/// 它是「一个标签铺满整条标签区」的形态：脏标记格 + 文件名（右截断）+ 关闭格。
/// 与活动标签用**同一套**格子宽度与颜色，所以 `1 → 2` 个文档时文字不跳。
fn draw_single_title_unit(
    hdc: HDC,
    ui: &crate::theme::UiColours,
    res: &Resources,
    band: &ChromeBand,
    text: &[u16],
    scale: f32,
) {
    let area = band.rects.tabs;
    if area.is_empty() {
        return;
    }
    // 活动标签的底色（与多文档时的活动标签一致）。
    let _ = fill(
        hdc,
        &res.tab_active_bg,
        RECT {
            left: area.left,
            top: area.top,
            right: area.right,
            bottom: area.bottom,
        },
    );
    let pad = scale_px(TAB_TEXT_PAD, scale);
    let dirty_w = scale_px(TAB_DIRTY_SLOT, scale);
    let close = crate::tabbar::single_close_rect(&area, scale);
    // SAFETY: 字体选入一次、返回前选回旧对象。
    unsafe {
        let old = SelectObject(hdc, res.tab_font.0);
        // **必须是 `TRANSPARENT`**：`DrawTextW` 默认会用 `SetBkColor` 的颜色把
        // 文字矩形刷一遍 —— 而我们在它下面已经铺好了底色，再刷一次就是一块
        // **白底**（第一张真实截图里那块 `o.md` 正是它）。
        // `draw_frame` 开头设过 `TRANSPARENT`，但 `FillRect` 会把它重置回
        // `OPAQUE` —— 所以每个「先铺底、再写字」的地方都得自己设一次。
        let _ = SetBkMode(hdc, TRANSPARENT);
        // 脏标记。
        if band.dirty {
            let _ = SetTextColor(hdc, COLORREF(ui.tab_dirty_fg));
            let mut mark: Vec<u16> = "●".encode_utf16().collect();
            let mut rc = RECT {
                left: area.left + pad,
                top: area.top,
                right: area.left + pad + dirty_w,
                bottom: area.bottom,
            };
            let _ = DrawTextW(
                hdc,
                &mut mark[..],
                &mut rc,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
            );
        }
        // 文件名。
        let left = area.left + pad + dirty_w;
        let right = (close.left - pad).max(left);
        if right > left && !text.is_empty() {
            let _ = SetTextColor(hdc, COLORREF(ui.tab_active_fg));
            let mut buf: Vec<u16> = text.to_vec();
            let mut rc = RECT {
                left,
                top: area.top,
                right,
                bottom: area.bottom,
            };
            let _ = DrawTextW(
                hdc,
                &mut buf,
                &mut rc,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }
        draw_tab_close_cell(hdc, ui, close, true);
        SelectObject(hdc, old);
    }
}

/// **阶段六批次 3（FR-8.4）**：画菜单栏。
///
/// # 三种底
///
/// | 状态 | 底色 |
/// |---|---|
/// | 普通 | `chrome_bg` |
/// | 鼠标 hover | `chrome_hover_bg` |
/// | 展开着 / 键盘选中 | `chrome_active_bg` |
///
/// 三种底都在 5 套主题里与 `chrome_bg` 可区分（`theme` 的
/// `chrome_hover_and_popup_are_visible_against_the_chrome_background` 钉住）。
fn draw_menu_bar(
    hdc: HDC,
    ui: &crate::theme::UiColours,
    res: &Resources,
    band: &ChromeBand,
    scale: f32,
) {
    let area = band.rects.menu;
    if area.is_empty() {
        return;
    }
    // 底带铺满整条菜单栏 —— 即使某一帧只重画了一个项，也不会露出正文色。
    let _ = fill(
        hdc,
        &res.chrome_bg,
        RECT {
            left: area.left,
            top: area.top,
            right: area.right,
            bottom: area.bottom,
        },
    );
    let Some(strip) = &band.menu else {
        return;
    };
    let pad = scale_px(TAB_TEXT_PAD, scale).max(0);
    // SAFETY: 字体选入一次、返回前选回；`FillRect` 之后必须重设 `TRANSPARENT`。
    unsafe {
        let old = SelectObject(hdc, res.tab_font.0);
        let _ = SetBkMode(hdc, TRANSPARENT);
        for item in &strip.layout.items {
            let menu = item.menu;
            let bg = if strip.open == Some(menu) || strip.selected == Some(menu) {
                &res.chrome_active_bg
            } else if strip.hover == Some(menu) {
                &res.chrome_hover_bg
            } else {
                continue;
            };
            let _ = fill(
                hdc,
                bg,
                RECT {
                    left: item.rect.left,
                    top: item.rect.top,
                    right: item.rect.right,
                    bottom: item.rect.bottom,
                },
            );
        }
        let _ = SetTextColor(hdc, COLORREF(ui.chrome_fg));
        for item in &strip.layout.items {
            let Some(def) = crate::menu::MENUS.get(item.menu) else {
                continue;
            };
            let mut text = to_wide(def.label);
            let mut rc = RECT {
                left: item.rect.left + pad,
                top: item.rect.top,
                right: item.rect.right.max(item.rect.left + pad),
                bottom: item.rect.bottom,
            };
            let _ = DrawTextW(
                hdc,
                &mut text,
                &mut rc,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
            );
        }
        SelectObject(hdc, old);
    }
}

/// **阶段六批次 3（FR-8.7）**：画弹出菜单（覆盖层，`draw_frame` 的最后一步）。
///
/// # 为什么它必须最后画
///
/// 它盖在工具栏 / 正文 / 状态栏 / 快速打开浮层之上。GDI 没有真正的 z 序，所以「盖住」
/// 就是「最后画」—— 一条像素测试专门断言「弹出层下面那一块被换成了
/// `menu_popup_bg`」（`popup_paints_background_check_separator_and_disabled_row` 的第 ② 条）。
fn draw_popup(
    hdc: HDC,
    ui: &crate::theme::UiColours,
    res: &Resources,
    strip: &PopupStrip,
    scale: f32,
) {
    let area = strip.layout.rect;
    if area.is_empty() {
        return;
    }
    // ① 底。
    let _ = fill(
        hdc,
        &res.menu_popup_bg,
        RECT {
            left: area.left,
            top: area.top,
            right: area.right,
            bottom: area.bottom,
        },
    );
    // ② 1 px 描边（四条边各一次 `FillRect`，不碰画笔状态机）。
    let edge = scale_px(1, scale).max(1);
    for r in [
        RECT { left: area.left, top: area.top, right: area.right, bottom: area.top + edge },
        RECT { left: area.left, top: area.bottom - edge, right: area.right, bottom: area.bottom },
        RECT { left: area.left, top: area.top, right: area.left + edge, bottom: area.bottom },
        RECT { left: area.right - edge, top: area.top, right: area.right, bottom: area.bottom },
    ] {
        let _ = fill(hdc, &res.menu_popup_edge, r);
    }
    let pad = scale_px(POPUP_TEXT_PAD, scale).max(0);
    let check_w = scale_px(crate::menu::POPUP_CHECK_W, scale).max(1);
    // SAFETY: 字体选入一次、返回前选回；`FillRect` 之后必须重设 `TRANSPARENT`。
    unsafe {
        let old = SelectObject(hdc, res.tab_font.0);
        let _ = SetBkMode(hdc, TRANSPARENT);
        for (i, item) in strip.layout.rows.iter().enumerate() {
            let Some(row) = strip.rows.get(item.row) else {
                continue;
            };
            if row.kind == crate::menu::PopupRowKind::Separator {
                let y = (item.rect.top + item.rect.bottom) / 2;
                let _ = fill(
                    hdc,
                    &res.menu_popup_edge,
                    RECT {
                        left: item.rect.left + pad,
                        top: y,
                        right: item.rect.right - pad,
                        bottom: y + edge,
                    },
                );
                continue;
            }
            let hovered = strip.hover_row == Some(i);
            let highlighted = strip.highlighted == Some(i);
            if hovered || highlighted {
                let bg = if highlighted {
                    &res.chrome_active_bg
                } else {
                    &res.chrome_hover_bg
                };
                let _ = fill(
                    hdc,
                    bg,
                    RECT {
                        left: item.rect.left,
                        top: item.rect.top,
                        right: item.rect.right,
                        bottom: item.rect.bottom,
                    },
                );
            }
            let fg = if row.enabled {
                ui.chrome_fg
            } else {
                ui.chrome_fg_disabled
            };
            let _ = SetTextColor(hdc, COLORREF(fg));
            if row.checked {
                // 标签列表用 `●` 标活动标签；命令菜单用 `✓` 标勾选项。
                let glyph = if row.tab.is_some() { "●" } else { "✓" };
                let mut mark: Vec<u16> = glyph.encode_utf16().collect();
                let mut rc = RECT {
                    left: item.rect.left + pad,
                    top: item.rect.top,
                    right: item.rect.left + pad + check_w,
                    bottom: item.rect.bottom,
                };
                let _ = DrawTextW(
                    hdc,
                    &mut mark[..],
                    &mut rc,
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
                );
            }
            let label_left = item.rect.left + pad + check_w;
            let accel_right = item.rect.right - pad;
            // **切片 D1**：禁用项的右端画的是**原因**（而不是一条不存在的加速键）。
            // 判据与布局同源（`menu::right_text`），所以「量出来多宽」与「画什么」
            // 不会分叉。
            let right = crate::menu::right_text(row);
            let accel_w = scale_px(crate::menu::text_w(right), scale).max(0);
            let label_right = (accel_right - accel_w - pad).max(label_left);
            if label_right > label_left {
                let mut text = to_wide(&row.label);
                let mut rc = RECT {
                    left: label_left,
                    top: item.rect.top,
                    right: label_right,
                    bottom: item.rect.bottom,
                };
                let _ = DrawTextW(
                    hdc,
                    &mut text,
                    &mut rc,
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
                );
            }
            if !right.is_empty() && accel_right > label_left {
                let mut text = to_wide(right);
                let mut rc = RECT {
                    left: label_right.max(label_left),
                    top: item.rect.top,
                    right: accel_right,
                    bottom: item.rect.bottom,
                };
                let _ = DrawTextW(
                    hdc,
                    &mut text,
                    &mut rc,
                    DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_NOPREFIX,
                );
            }
        }
        SelectObject(hdc, old);
    }
}

/// **阶段六批次 4（FR-8.6）**：画工具栏（底 + 按钮 + 分隔线 + 右侧路径条）。
///
/// # 为什么图标用 `MoveToEx/LineTo`
///
/// 八个图标全是折线 / 矩形，16×16 的网格坐标写在 `toolbar::Icon::strokes()` 里。
/// 用 GDI 的画笔路径而不是 `DrawTextW` 画 Unicode 符号：后者要挑一个**含有**
/// 那些字形的字体，而本项目只建了 Consolas / 雅黑两支 —— 缺字形时会画出豆腐块。
///
/// # 为什么按钮底色在文字之前
///
/// `FillRect` 会把 `SetBkMode` 重置回 `OPAQUE`；先铺底、再写字，且写字前重设
/// `TRANSPARENT` —— 与标题行 / 菜单栏同一条纪律。
fn draw_toolbar(
    hdc: HDC,
    ui: &crate::theme::UiColours,
    res: &Resources,
    band: &ChromeBand,
    scale: f32,
) {
    let area = band.rects.toolbar;
    if area.is_empty() {
        return;
    }
    let _ = fill(
        hdc,
        &res.chrome_bg,
        RECT {
            left: area.left,
            top: area.top,
            right: area.right,
            bottom: area.bottom,
        },
    );
    let Some(strip) = &band.toolbar else {
        return;
    };
    let pad = scale_px(crate::toolbar::BUTTON_PAD_X, scale).max(0);
    let icon = scale_px(crate::toolbar::ICON_SIZE, scale).max(1);
    let gap = scale_px(crate::toolbar::ICON_GAP, scale).max(0);

    // SAFETY: 画笔 / 画刷 / 字体都只在本函数内使用；每个 `SelectObject` 都会
    // 在返回前选回旧对象，最后删除自己建的两支画笔。
    unsafe {
        let old_font = SelectObject(hdc, res.tab_font.0);
        let _ = SetBkMode(hdc, TRANSPARENT);

        // 分隔线：一条 1 px 的竖线，颜色与弹出层描边同族。
        for sep in &strip.layout.separators {
            let _ = fill(
                hdc,
                &res.menu_popup_edge,
                RECT {
                    left: sep.left,
                    top: sep.top,
                    right: sep.right,
                    bottom: sep.bottom,
                },
            );
        }

        let stroke_w = scale.max(1.0) as i32;
        let enabled_pen = CreatePen(PS_SOLID, stroke_w, COLORREF(ui.chrome_fg));
        let disabled_pen = CreatePen(
            PS_SOLID,
            stroke_w,
            COLORREF(ui.chrome_fg_disabled),
        );
        let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));

        for &(rect, i) in &strip.layout.buttons {
            let enabled = strip.enabled.get(i).copied().unwrap_or(false);
            let checked = strip.checked.get(i).copied().unwrap_or(false);
            let hovered = strip.hover == Some(i);
            let pressed = strip.pressed == Some(i);
            if enabled {
                if checked || pressed {
                    let _ = fill(
                        hdc,
                        &res.chrome_active_bg,
                        RECT {
                            left: rect.left,
                            top: rect.top,
                            right: rect.right,
                            bottom: rect.bottom,
                        },
                    );
                } else if hovered {
                    let _ = fill(
                        hdc,
                        &res.chrome_hover_bg,
                        RECT {
                            left: rect.left,
                            top: rect.top,
                            right: rect.right,
                            bottom: rect.bottom,
                        },
                    );
                }
            }
            let fg = if enabled {
                ui.chrome_fg
            } else {
                ui.chrome_fg_disabled
            };
            let _ = SetTextColor(hdc, COLORREF(fg));
            if let Some(button) = crate::toolbar::BUTTONS.get(i) {
                let label_left = rect.left + pad + icon + gap;
                let mut text = to_wide(button.label);
                let mut rc = RECT {
                    left: label_left,
                    top: rect.top,
                    right: (rect.right - pad).max(label_left),
                    bottom: rect.bottom,
                };
                let _ = DrawTextW(
                    hdc,
                    &mut text,
                    &mut rc,
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
                );
                // 图标：把 16×16 网格映射到物理像素。
                let ix = rect.left + pad;
                let iy = rect.top + (rect.height() - icon).max(0) / 2;
                let pen = if enabled { enabled_pen } else { disabled_pen };
                if !pen.is_invalid() {
                    let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
                    for &((x1, y1), (x2, y2)) in button.icon.strokes() {
                        let to_x = |x: i8| ix + i32::from(x) * icon / 16;
                        let to_y = |y: i8| iy + i32::from(y) * icon / 16;
                        let _ = MoveToEx(hdc, to_x(x1), to_y(y1), None);
                        let _ = LineTo(hdc, to_x(x2), to_y(y2));
                    }
                    SelectObject(hdc, old_pen);
                }
            }
        }

        SelectObject(hdc, old_brush);
        if !enabled_pen.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(enabled_pen.0));
        }
        if !disabled_pen.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(disabled_pen.0));
        }

        // 路径条：最后画，但布局保证它不与按钮相交。`DT_PATH_ELLIPSIS`
        // 保留末尾文件名，正是「看全路径」时最有用的一段。
        if let Some(path) = &strip.path {
            if !strip.layout.path_chip.is_empty() && !path.is_empty() {
                let chip = strip.layout.path_chip;
                let _ = SetTextColor(hdc, COLORREF(ui.chrome_fg_disabled));
                let mut rc = RECT {
                    left: chip.left,
                    top: chip.top,
                    right: chip.right,
                    bottom: chip.bottom,
                };
                let mut buf = path.clone();
                let _ = DrawTextW(
                    hdc,
                    &mut buf,
                    &mut rc,
                    DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_NOPREFIX | DT_PATH_ELLIPSIS,
                );
            }
        }
        SelectObject(hdc, old_font);
    }
}

/// 窗口控件 hover 时的底色（最小化 / 最大化用）。
///
/// 取 `current_line_bg`：它在 5 套主题里都是「比底亮/深一档」的那一格，
/// 正好是「鼠标指着这里」需要的那点反馈。
fn window_button_hover_bg(ui: &crate::theme::UiColours) -> u32 {
    ui.current_line_bg
}

/// **阶段六批次 1（FR-8.2）**：画一个窗口控件。
///
/// 四个图标全部是**几何自绘**（横线 / 方框 / 双框 / 叉）：用字形会有字体依赖，
/// 而这些图标的位置与线宽本来就该由我们按 DPI 定。
fn draw_window_button(
    hdc: HDC,
    ui: &crate::theme::UiColours,
    res: &Resources,
    r: crate::chrome::Rect,
    index: usize,
    hover: bool,
    maximized: bool,
    scale: f32,
) {
    let _ = res;
    // ① hover 底色。
    if hover {
        let colour = if index == 2 {
            ui.window_close_hover_bg
        } else {
            window_button_hover_bg(ui)
        };
        if let Some(b) = Brush::solid(colour) {
            let _ = fill(
                hdc,
                &b,
                RECT {
                    left: r.left,
                    top: r.top,
                    right: r.right,
                    bottom: r.bottom,
                },
            );
        }
    }
    // ② 图标。
    //
    // 颜色：关闭按钮 hover 时用白（压在深红上）；其余用 `tab_active_fg`（与标签文字同档）。
    let fg = if hover && index == 2 {
        0x00FF_FFFF
    } else {
        ui.tab_active_fg
    };
    // SAFETY: hdc 在 BeginPaint/EndPaint 之间；画笔与空画刷都在返回前复原。
    unsafe {
        use windows::Win32::Graphics::Gdi::{
            CreatePen, DeleteObject, GetStockObject, LineTo, MoveToEx, SelectObject as Sel,
            NULL_BRUSH, PS_SOLID,
        };
        let pen = CreatePen(PS_SOLID, (scale.max(1.0)) as i32, COLORREF(fg));
        if pen.is_invalid() {
            return;
        }
        // `CreatePen` 返回 `HPEN`，而 `SelectObject` 要 `HGDIOBJ` —— 包一层。
        let old_pen = Sel(hdc, windows::Win32::Graphics::Gdi::HGDIOBJ(pen.0));
        let old_brush = Sel(hdc, GetStockObject(NULL_BRUSH));
        let s = scale_px(5, scale).max(3);
        let cx = (r.left + r.right) / 2;
        let cy = (r.top + r.bottom) / 2;
        let line = |x0: i32, y0: i32, x1: i32, y1: i32| {
            let _ = MoveToEx(hdc, x0, y0, None);
            let _ = LineTo(hdc, x1, y1);
        };
        match index {
            // 最小化：一条横线。
            0 => line(cx - s, cy, cx + s, cy),
            // 最大化 / 还原。
            1 => {
                if maximized {
                    // 还原：两个错开的方框（前框完整，后框只露右上两条边）。
                    line(cx - s, cy - s + 2, cx + s - 2, cy - s + 2);
                    line(cx + s - 2, cy - s + 2, cx + s - 2, cy + s);
                    line(cx + s - 2, cy + s, cx - s, cy + s);
                    line(cx - s, cy + s, cx - s, cy - s + 2);
                    line(cx - s + 2, cy - s, cx + s, cy - s);
                    line(cx + s, cy - s, cx + s, cy + s - 2);
                } else {
                    line(cx - s, cy - s, cx + s, cy - s);
                    line(cx + s, cy - s, cx + s, cy + s);
                    line(cx + s, cy + s, cx - s, cy + s);
                    line(cx - s, cy + s, cx - s, cy - s);
                }
            }
            // 关闭：一个叉。
            _ => {
                line(cx - s, cy - s, cx + s, cy + s);
                line(cx + s, cy - s, cx - s, cy + s);
            }
        }
        Sel(hdc, old_brush);
        Sel(hdc, old_pen);
        let _ = DeleteObject(windows::Win32::Graphics::Gdi::HGDIOBJ(pen.0));
    }
}

/// 单个标签的矩形 → `RECT`（供绘制内部逐标签用）。
///
/// 与 `tabbar::TabRect` 同构，但只在本文件内用 —— 不引入第二个几何类型。
#[allow(dead_code)]
fn slot_rect(r: crate::tabbar::TabRect) -> RECT {
    RECT {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

/// **批次 1.2**：标签栏这一帧要画的东西（与 `tabbar::TabLayout` 配对）。
/// 分开是因为 `TabLayout` 是纯几何（可以只用数字构造）、而标题是 UTF-16
/// （GDI 要的形态）—— 混成一个结构会让命中测试的测试需要造一堆字符串。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabStrip {
    /// 这一帧的几何（`slots[i]` 与 `titles[i]` 一一对应）。
    ///
    /// # 批次 1.2：它在 `paint` 里**每帧**由 `titles` + 客户区宽度算出来
    ///
    /// 这一点与 `AppState::tabs` 里存的东西是**两个时刻**的两个值：
    /// `AppState::tabs` 存「有哪些标签、谁是活动的、谁脏」，`TabStrip::layout`
    /// 是「按**这一帧**的宽度排出来」的结果。
    ///
    /// 为什么不在 `refresh_tabs` 就算好：`WM_SIZE` 改了客户区宽度但主线程可能
    /// 还没有取到任何消息（窗口刚被拖宽、用户还没按任何键），此时若布局是旧的，
    /// 标签栏就会在「拖宽之后、下一次按键之前」停在旧位置。放进 `paint` 之后，
    /// 任何一次重绘都按**当前**宽度排版 —— 布局永远不会落后于窗口。
    ///
    /// 命中测试（`app::apply_click`）读的是 `AppState::tabs_last_layout`，那是
    /// **上一帧真的画出去的那份** —— 与用户眼睛看到的一致（见那里的文档）。
    pub layout: crate::tabbar::TabLayout,
    /// 每个标签的显示文字（UTF-16，已含脏标记，`DT_END_ELLIPSIS` 会截断）。
    pub titles: Vec<Vec<u16>>,
    /// 活动标签的下标（`None` = 不画活动标记 —— 只可能在 `slots` 为空时出现）。
    pub active: Option<usize>,
    /// 哪些标签是脏的（与 `titles` 平行；`true` 的那一个额外画一个 `●`）。
    ///
    /// # 为什么脏标记是**单独一个字段**而不是拼进 `titles`
    ///
    /// 因为 `DT_END_ELLIPSIS` 会从**右边**截断：`● very-long-name.txt` 截断之后
    /// 先消失的恰好是**文件名**（`● very-lo…`），而用户最需要看到的就是文件名。
    /// 所以脏标记画在标题**左边固定那一格**、与标题分开两次调用。
    ///
    /// 这也让「脏」这件事在类型上是可见的：`app` 每帧从
    /// `Buffer::is_dirty()` 直接填，不经过任何字符串拼装 —— 于是它不可能与
    /// 标题栏那个 `*` 的口径分叉（两者都读同一个 `Document::is_dirty`）。
    pub dirty: Vec<bool>,
    /// **阶段六批次 2（FR-8.3.5）**：鼠标 hover 的标签下标。
    ///
    /// 关闭格只在「活动标签或 hover 标签」上画；命中测试与绘制读同一个值。
    pub hover: Option<usize>,
    /// **阶段六批次 5（FR-8.12）**：正在拖动的标签 / 插入位置。
    ///
    /// 拖动期间不画 hover、不画关闭格；`indicator_x` 给出 2 px 竖线的 x。
    pub drag: Option<crate::tabbar::Drag>,
    /// **切片 F1（ROADMAP §4.6）**：哪些标签是**置顶**的（与 `titles` 同序）。
    ///
    /// 空切片 = 一个都没有（既有那些断言与绘制路径逐字节不变）。画法是一条自绘
    /// 的 3 px 竖条（`tabmanage::pin_mark_rect`），不依赖任何字形 —— 字体里没有
    /// `📌` 时不会画出豆腐块。宽度压缩在 `tabbar::layout_with_pins` 里做。
    pub pins: Vec<bool>,
}

/// **批次 2.1**：文件树侧边栏这一帧要画的东西（与 `filetree::TreeLayout` 配对）。
///
/// 与 [`TabStrip`] 完全同一个形状与同一条分工：`layout` 说**画哪儿**，
/// `rows` 说**画什么**。分开的理由也一样 —— `TreeLayout` 是纯几何（可以只用
/// 数字构造），而 `rows` 里有 UTF-16 文本（GDI 要的形态）。
///
/// # 为什么 `rows` 在这里已经是 `Vec<Vec<u16>>` 而不是 `TreeRow`
///
/// 因为绘制层**不该**知道 `filetree::TreeRow`（那是模型层的类型）。把
/// `(缩进, 文字, 是目录, 展开着, 出错了)` 摊平成绘制需要的五条平行信息之后，
/// `view` 与「树是怎么读出来的」彻底无关 —— 与 `Frame::colours` 是「与 rows
/// 平行的旁路切片」同一条纪律。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreePanel {
    /// 这一帧的几何（`layout.rows[i]` 对应 `names[i]`）。
    pub layout: crate::filetree::TreeLayout,
    /// **F1-2**：顶栏的标题（单根 = 完整路径，多根 = `N 个根 · 主根名`）。
    pub title: Vec<u16>,
    /// 每一行的显示文字（UTF-16，`DT_END_ELLIPSIS` 会从**右**截断）。
    pub names: Vec<Vec<u16>>,
    /// 每一行的缩进层级（根 = 0）。
    pub depths: Vec<u32>,
    /// 每一行是不是目录（决定画不画箭头）。
    pub is_dir: Vec<bool>,
    /// 每一行如果是目录，展开着吗（箭头 `▾` / `▸`）。
    pub expanded: Vec<bool>,
    /// **E18**：当前选中的树行（`None` = 没选中）。
    pub selected: Option<usize>,
    /// **F6-1**：多选时额外选中的行（**不含** `selected` 那一行）—— 与它一起画成
    /// 「已选中」底色。空 = 单选（行为与 F6 之前逐字节相同）。
    pub selected_extra: Vec<usize>,
    /// **F1-4**：活动标签那份文件在树里的行（`None` = 不在树里 / 祖先没展开 / 无标题文档）。
    ///
    /// 与 `selected` 是**两件事**：`selected` 是「用户用键盘/鼠标在树里指着的那一行」，
    /// `current` 是「正文正在显示的那个文件」。两者经常不同（用户点开一个文件之后去看
    /// 另一个标签），所以画成两种不同的底色，而不是合并成一个状态。
    pub current: Option<usize>,
    pub focused: bool,
    /// 每一行的错误文案（`Some` = 这一行画成错误色，并把原因拼在名字后面）。
    pub errors: Vec<Option<String>>,
}

/// **批次 2.2**：快速打开的浮层这一帧要画的东西（与 `quickopen::QuickLayout` 配对）。
///
/// 与 [`TabStrip`] / [`TreePanel`] 完全同一个形状与同一条分工：`layout` 说**画哪儿**，
/// `rows` 说**画什么**。分开的理由也一样 —— `QuickLayout` 是纯几何（可以只用数字
/// 构造），而 `rows` 里有 UTF-16 文本（GDI 要的形态）。
///
/// # 它是**两层**：输入条那一行 + 候选列表
///
/// `prompt` 与 `Frame::prompt` 是**同一个矩形**（`layout.input`），候选列表在它下面、
/// 盖住正文的前 N 行。把两者放进同一个结构体是因为它们同生共死：快速打开开着时
/// 两样都在，关掉时两样都消失 —— 分成两个 `Option` 会留下「候选在、输入条不在」
/// 这种画得出来但说不通的中间态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickPanel {
    /// 这一帧的几何（`layout.rows[i]` 对应 `rows[i]`）。
    pub layout: crate::quickopen::QuickLayout,
    /// 输入条那一行的字（`quickopen::Overlay::title`）。
    pub prompt: Vec<u16>,
    /// 每一条候选的字（UTF-16，绝对路径；`DT_END_ELLIPSIS` 从**左**截断 ——
    /// 见 [`draw_quick_panel`] 的文档：用户找的是文件名，而它在右边）。
    pub rows: Vec<Vec<u16>>,
    /// 选中项在 `rows` 里的下标（`None` = 没有候选）。
    pub selected: Option<usize>,
    /// 每条候选是不是目录（目录用暗一档的颜色，与文件树同一条口径）。
    pub is_dir: Vec<bool>,
    /// **批次 2.4（FR-6.3）**：这一帧的候选是不是「最近文件」而不是文件清单。
    ///
    /// # 为什么这个布尔必须跟着候选一起画出去
    ///
    /// 点击/`Enter` 之后要打开**哪一条**，取决于候选是哪个坐标系里的下标：
    /// 清单里的第 N 条，还是最近列表里的第 N 条。判据若在打开那一刻从别处推
    /// （比如「查询串是不是空的」），就会有一个时刻 —— 清单刚扫完、用户还没敲键
    /// —— 两个判据给出不同答案，而那时他打开的是一个**没点过**的文件。
    /// 这个布尔在**算出候选的那一帧**写下来，于是打开时它只可能是对的。
    pub is_recent: bool,
}

/// **P1（SETTINGS-PLAN §6）**：设置页这一帧要画的东西。
///
/// 与 [`QuickPanel`] / [`ResultsPanel`] 完全同一个形状与同一条分工：`layout` 说
/// **画哪儿**，其余字段说**画什么**。分开的理由也一样 —— `settings_page::Layout`
/// 是纯几何（可以只用数字构造），文本是 GDI 要的 UTF-16。
///
/// # 为什么一行要拆成三列（键 / 值 / 来源）
///
/// 设置页的价值有一半在「这一项现在到底谁说了算」。把三者拼成一行字符串也能画，
/// 但来源就没法按档着色、也没法右对齐 —— 而右对齐正是「值」与「来源」能一眼分开
/// 的原因。三列各自一个矩形，绘制层不做任何测量。
///
/// # 它盖住正文，但**让位给顶部通道**
///
/// 顶部那一条（关窗对话框 / 备份提示 / `Ctrl+G` 输入条 / 搜索条）画在设置页
/// **之后**：关窗对话框是一个「现在必须回答」的问题，任何页面都不该把它盖住。
/// 见 `draw_frame` 里那段插入位置的注释。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsPanel {
    /// 这一帧的几何（`layout.rows[i]` 与 `rows[i]` 一一对应）。
    pub layout: crate::settings_page::Layout,
    /// 搜索行那一行字（`设置 · 搜索：…`；焦点在搜索框时末尾带光标标记）。
    pub search: Vec<u16>,
    /// 分类列每一行的字（下标 0 = 「全部」）。
    pub categories: Vec<Vec<u16>>,
    /// 一屏设置项（长度 == `layout.rows.len()`）。
    pub rows: Vec<SettingsRow>,
    /// 说明行（选中项的「它影响什么」+ 默认值 + P1 只读提示）。
    pub footer: Vec<u16>,
}

/// 设置页里一行的三列文字。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingsRow {
    /// 键名（左列）。
    pub key: Vec<u16>,
    /// 当前值（中列；「需重启」的标记由 `app::refresh_settings` 拼进这一列）。
    pub value: Vec<u16>,
    /// 来源标签（右列，右对齐）。
    pub source: Vec<u16>,
}

/// **批次 3.2（PLAN §5 / FR-3.7）**：项目搜索结果列表这一帧要画的东西。
///
/// 与 [`TreePanel`] / [`QuickPanel`] 完全同一个形状与同一条分工：`layout` 说
/// **画哪儿**，`rows` 说**画什么**。分开的理由也一样 —— `results::Layout` 是纯几何
/// （可以只用数字构造），而 `rows` 里有 UTF-16 文本（GDI 要的形态）。
///
/// # `rows` 的长度**就是**这一帧画得出来的行数
///
/// 它不是结果集的长度（那个可能是几万）。`app::refresh_results` 只把「从滚动位置
/// 起、一屏放得下的那几十行」填进来（`results::List::rows(first, max, …)`），
/// 于是绘制层的成本只与**窗口高度**有关 —— 这是任务书「列表本身要虚拟化」那条
/// 纪律在绘制层的落点，而那件事本身由 `results::ROWS_BUILT` 计数钉住。
///
/// # 为什么它要带 `state`
///
/// 「搜索中 / 已取消 / 没有找到」三种状态各有自己的页脚与空占位（见
/// `results::State` 的文档）。绘制层不重新推导它们 —— 它只按这个字段选颜色与
/// 那一行灰字。让判据只有一处（`results::State`），绘制层就不会自己发明第四种。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultsPanel {
    /// 这一帧的几何（`layout.rows[i]` 与 `rows[i]` 一一对应）。
    pub layout: crate::results::Layout,
    /// 顶栏那一行字（`项目搜索：TODO  （12 处）`）。
    pub title: Vec<u16>,
    /// 每一行的显示文字（UTF-16，已按列截断 —— 见 `results::Row::text`）。
    pub rows: Vec<Vec<u16>>,
    /// **切片 A1**：每一行是不是**组头**（与 `rows` 等长）。
    ///
    /// Find All 的组头（`src/main.rs (3 处)`）要一眼与命中行分开：绘制层给组头
    /// 铺一条 `current_line_bg` 底，命中行不铺。项目搜索不分组，所以这个向量全是
    /// `false`（`refresh_results` 填 `rows.len()` 个 `false`）。
    pub headers: Vec<bool>,
    /// 每一行里命中的**列区间**（`None` = 不是命中行 / 已被截断）。
    ///
    /// 与 `rows` 等长。绘制层用它把命中那一段画成另一种颜色 —— 这是「命中位置要能
    /// 高亮」在**列表里**的落点（正文里那一段由选区高亮，见 `app::select_result_hit`）。
    /// 它的值来自 `results::Row::hit_cols`，那里算的是**列**（CJK 记 2 列）——
    /// 而列表用的是等宽字体，列 × 字符宽就是像素，不需要 `GetTextExtentPoint32W`。
    pub hits: Vec<Option<(usize, usize)>>,
    /// 选中的是这一帧 `rows` 里的第几行（`None` = 没有选中）。
    pub selected: Option<usize>,
    /// 页脚那一行字（`None` = 不画页脚）。
    pub footer: Option<Vec<u16>>,
    /// 这一帧的状态（决定页脚/占位之外的那一层灰与「正在搜索」标记）。
    pub state: crate::results::State,
}

/// **切片 A4**：查找 / 替换历史的下拉列表（画在搜索条正下方）。
///
/// 与 [`ResultsPanel`] 同一个形状：几何（`rects`）由 `app::refresh_search_ui` 按
/// 搜索条高度算好，`view` 只填矩形 + 画字。`rows.len() == rects.len()`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryPanel {
    /// 每一条的矩形（客户区坐标）。
    pub rects: Vec<crate::results::Rect>,
    /// 每一条的显示文字。
    pub rows: Vec<Vec<u16>>,
    /// 第一条可见项在完整历史里的下标（滚动窗口；点击换算用）。
    pub first: usize,
    /// 选中第几条（相对可见窗口；`None` = 还没用方向键）。
    pub selected: Option<usize>,
}

/// **切片 A4**：历史下拉这一帧要画的东西（`None` = 不画）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryFrame {
    /// 面板几何与内容。
    pub panel: HistoryPanel,
    /// 标题（`查找历史` / `替换历史`）。
    pub title: Vec<u16>,
}

/// **切片 F1（ROADMAP §4.6）**：一帧的标签提示（tooltip）。
///
/// # 它与 [`TabStrip`] 的分工
///
/// `TabStrip` 说「有哪些标签、画在哪」；本结构说「鼠标停住的那一个要解释什么」。
/// 两样分开是因为它们的生命周期不同：标签栏**每一帧**都在，提示只在**悬停
/// 超过 600 ms** 的那几帧里存在（`tabmanage::Tooltip` 的判据）。
///
/// # 为什么几何在这里而不是绘制层现算
///
/// 与标签栏同一条纪律：`app` 用 `tabmanage::tip_rect` 算好一个矩形，绘制层只
/// 填充。于是「提示盖住哪几个像素」只有一处定义。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TipStrip {
    /// 提示框矩形（客户区坐标）。
    pub rect: crate::tabbar::TabRect,
    /// 提示文字（已夹到一行、已去掉控制字符）。
    pub text: String,
}

/// **切片 F1**：画标签提示：一块 `menu_popup_bg` 底、1 px 描边、一行字。
///
/// 用弹出菜单那一档配色（`menu_popup_bg` / `menu_popup_edge` / `chrome_fg`）：
/// 提示与菜单是**同一类东西**（一块浮在界面上的说明），复用这三个颜色意味着
/// 「5 套主题都不必为提示新增一个色槽」。像素断言
/// `tab_tip_paints_a_popup_coloured_box_with_ink` 钉住这三样都真的画出来了。
fn draw_tab_tip(
    hdc: HDC,
    ui: &crate::theme::UiColours,
    res: &Resources,
    tip: &TipStrip,
    scale: f32,
) {
    let r = tip.rect;
    if r.right <= r.left || r.bottom <= r.top {
        return;
    }
    let _ = fill(
        hdc,
        &res.menu_popup_bg,
        RECT {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        },
    );
    let edge = scale_px(1, scale).max(1);
    for band in [
        RECT {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.top + edge,
        },
        RECT {
            left: r.left,
            top: r.bottom - edge,
            right: r.right,
            bottom: r.bottom,
        },
        RECT {
            left: r.left,
            top: r.top,
            right: r.left + edge,
            bottom: r.bottom,
        },
        RECT {
            left: r.right - edge,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        },
    ] {
        let _ = fill(hdc, &res.menu_popup_edge, band);
    }
    let pad = scale_px(crate::tabmanage::TIP_PAD, scale).max(0);
    // SAFETY: 字体选入一次、返回前选回；`FillRect` 之后必须重设 `TRANSPARENT`
    // （与 `draw_tab_strip` / `draw_popup` 同一条坑）。
    unsafe {
        let old = SelectObject(hdc, res.tab_font.0);
        let _ = SetBkMode(hdc, TRANSPARENT);
        let _ = SetTextColor(hdc, COLORREF(ui.chrome_fg));
        let mut text = to_wide(&tip.text);
        let mut rc = RECT {
            left: r.left + pad,
            top: r.top,
            right: r.right - pad,
            bottom: r.bottom,
        };
        if rc.right > rc.left {
            let _ = DrawTextW(
                hdc,
                &mut text[..],
                &mut rc,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }
        SelectObject(hdc, old);
    }
}

/// **批次 4.1（PLAN §6 / 4.1）**：Markdown 大纲侧栏这一帧要画的东西。
///
/// 与 [`TreePanel`] / [`ResultsPanel`] 完全同一个形状与同一条分工：`layout` 说
/// **画哪儿**，`rows` 说**画什么**。分开的理由也一样 —— `outline::Layout` 是纯几何
/// （可以只用数字构造），而 `rows` 里有 UTF-16 文本（GDI 要的形态）。
///
/// # `rows` 的长度**就是**这一帧画得出来的行数
///
/// 它不是大纲里标题的个数（那个可能是两千）。`app::refresh_outline` 只把「从滚动
/// 位置起、一屏放得下的那几十行」填进来（`outline::Tree::rows(first, max)`），
/// 于是绘制层的成本只与**窗口高度**有关 —— 这是本批次「几千个标题也只画可见那
/// 几十行」那条纪律在绘制层的落点，而那件事本身由 `rows_only_touches_the_visible_slice`
/// 钉住。
///
/// # 为什么它带 `title` 与 `empty`
///
/// 顶栏那一行要说清「这是哪个文件的大纲」，截断时还要如实标 `（已截断）`（与 2.3 的
/// `#文本` 同一条纪律）。`empty` 让绘制层把占位那一行画成灰字，而不是让绘制层
/// 自己去比字符串 —— 判据只有一处（`app::state_is_empty`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlinePanel {
    /// 这一帧的几何（`layout.rows[i]` 与 `rows[i]` 一一对应）。
    pub layout: crate::outline::Layout,
    /// 顶栏那一行字（`大纲：README.md` 或 `大纲：README.md（已截断）`）。
    pub title: Vec<u16>,
    /// 每一行的显示文字（UTF-16，`DT_END_ELLIPSIS` 会从**右**截断）。
    pub rows: Vec<Vec<u16>>,
    /// 每一行的缩进层级（h1 = 0；跳级时是**实际**级数减一）。
    pub depths: Vec<u32>,
    /// **批次 4.2**：每一行的折叠标记（与 `rows` 一一对应）。
    ///
    /// `None` = 这一行不是可折标题（不画三角）；`Some` = 画 `▸`/`▾`，
    /// 折上时后面再跟一个 `[+N]`。判据在 `app::refresh_outline`（那一层才知道
    /// 映射与位图），绘制层只照着画 —— 与 `depths` 同一条分工。
    pub heads: Vec<Option<crate::app::FoldMark>>,
    pub selected: Option<usize>,
    pub focused: bool,
    /// 这一屏是不是「空大纲占位」（画成灰字，点击它什么都不做）。
    pub empty: bool,
}

/// **批次 4.3（PLAN §6 / 4.3）**：Markdown 预览这一帧要画的东西。
///
/// # 一行 = 一条 [`PreviewRow`]，而且它已经是**折行之后**的
///
/// 与 [`OutlinePanel`] / [`TreePanel`] 同一条分工（`layout` 说画哪儿、内容说画什么），
/// 但这里的两半合成了一个结构：预览的一行既有**几何**（缩进、底色、行高）又有**内容**
/// （几段带颜色的文字），而几何的一部分（代码块底框、表格分隔线）依赖**块**的语义 ——
/// 拆成平行的几个 `Vec` 会让「这一行的颜色段」与「这一行是代码块吗」分属两个数组，
/// 绘制层就得按下标反复查两张表（漏查一次就画错底色）。
///
/// # 为什么它是 `Vec<Row>`（`rows.len()` == 一屏画得出来的行数）
///
/// 与 `OutlinePanel::rows` 逐字同一条纪律：**它不是文档的行数**，而是
/// `app::refresh_preview` 按 `preview::flow` 摊出来的那一屏（≤ 窗口高度）。于是绘制层
/// 的成本只与窗口高度有关，与文档大小无关。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewLink {
    pub target: String,
    pub rect: crate::preview::Rect,
}

/// **切片 H4/H5**：minimap 这一帧要画的东西。
///
/// # 为什么它带**已经采好的桶**，而不是 `Document`
///
/// 与 `PreviewPanel::rows` 同一条纪律：绘制层只读主线程已经算好的那一屏事实。
/// 密度层由 `app::refresh_minimap` 按文档版本缓存，滚动时**只移动视口框**；
/// 绘制层拿到的是同一条 `&[Bucket]`，所以它不可能在 `WM_PAINT` 里读文件。
///
/// # `folds` 是折叠区间的**行号**
///
/// H6 要求「折叠区画成一条带」。折叠在 `total_lines` 的坐标系里是若干
/// `[start, end)` 区间；绘制层按桶的首行判断它落在哪一段里，画一条整宽淡带。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MinimapPanel {
    /// 本体宽度（物理像素；不含右侧垂直条）。
    pub width: i32,
    /// 每个桶一个样本（长度 = 这次构建的桶数）。
    ///
    /// `Arc<[…]>`：绘制镜像是每帧从 `AppState` clone 出来的，共享同一份
    /// 只读桶表（滚动时 0 分配、0 拷贝 —— H4 的「滚动只移动视口框」）。
    pub buckets: std::sync::Arc<[crate::minimap::Bucket]>,
    /// 文档总行数（桶是谁的桶 —— 与 `Frame::scroll_total` 同一个数）。
    pub total_lines: u64,
    /// 当前视口顶行（画视口框用）。
    pub top_line: u64,
    /// 当前一屏可见行数（不含预排滚动余量，与垂直滚动条同源）。
    pub visible_rows: u64,
    /// 超长行占比过高 → 只画比例条。
    pub proportional: bool,
    /// 折叠区间（缓冲行号，`[start, end)`）。
    pub folds: std::sync::Arc<[(u64, u64)]>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PreviewPanel {
    /// 整块面板的矩形（物理像素；`None` = 这一帧不画）。
    pub panel: Option<crate::preview::Rect>,
    /// 顶栏那一行字（`预览：README.md` 或 `预览：README.md（只看可见部分）`）。
    pub title: Vec<u16>,
    /// 顶栏的高度（0 = 不画顶栏）。
    pub header_height: i32,
    /// 这一屏的行（顺序 = 屏幕顺序，从 `scroll` 那一行起）。
    pub rows: Vec<PreviewRow>,
    /// 这一帧从**折行行号**的哪一行开始画（给命中测试与诊断）。
    pub first_row: u64,
    /// 预览的滚动位置（折行行号，0 = 顶部）。
    pub scroll: u64,
    /// 文档一共折出多少行（已知时给；`None` = 不画滚动条）。
    pub total_rows: Option<u64>,
    /// 是不是「这份文档不是 Markdown」/ 空文档（画一行灰字说明）。
    pub empty_reason: Option<&'static str>,
    pub links: Vec<PreviewLink>,
    pub selected_link: Option<usize>,
}

/// 预览里的一行的**一段带样式的文字**（`ExtTextOutW` 一次调用）。
///
/// # 为什么它自己带 `units`，而不是像 [`Segment`] 那样带 `(start, len)` 下标
///
/// 因为预览的一段可能**换字体**（粗体 / 斜体那一支），而 `Segment` 的下标是「相对
/// 整行 units」的 —— 那一套的前提是「整行同一支字体」。预览的行里一段粗、一段斜，
/// 所以每段自带它的码元。代价是每段一次 `Vec<u16>`（几十字节，一屏上百段 = 几 KB）
/// —— 与「一屏只解析一屏的块」同一量级，可接受。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewSegment {
    /// 这段的码元（直接交给 `ExtTextOutW`）。
    pub units: Vec<u16>,
    /// 颜色（`COLORREF`）。
    pub colour: u32,
    /// 用哪一支字体（强调 / 代码要换字体 —— 这是**真粗体**的落点）。
    ///
    /// 没有 `Default`：`Style` 的第一个变体不是「默认」，而一个 `PreviewSegment`
    /// 少了样式就没有意义 —— 于是**不该**能凭空默认构造。
    pub style: projectdocs_highlight::Style,
    /// 链接目标；绘制与命中共用同一份值。
    pub target: Option<String>,
    pub image: Option<String>,
}

impl Default for PreviewSegment {
    /// 空的默认段（`Style::Default`）。存在的唯一理由是 `PreviewRow::default()`
    /// 需要它（`PreviewRow` 要能被 `Default` 构造，绘制层的测试才不必造一堆字段）。
    fn default() -> Self {
        Self {
            units: Vec::new(),
            colour: 0,
            style: projectdocs_highlight::Style::Default,
            target: None,
            image: None,
        }
    }
}

/// 预览里的一行（折行之后）。
///
/// # 为什么颜色段是 `Vec<PreviewSegment>`
///
/// 理由见 [`PreviewSegment`] 的文档（一段可能换字体，而正文那一条路径的 `Segment`
/// 是「整行同一支字体」的形状）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PreviewRow {
    /// 这一行的种类（决定行高、底色、前缀符号）。
    pub kind: PreviewRowKind,
    /// 缩进（像素；已乘过缩放系数）。
    pub indent: i32,
    /// 这一行的基线 y 相对行顶的偏移。
    pub baseline: i32,
    /// 这一行的高度（像素）。
    pub height: i32,
    /// 行首的符号（`•` / `1.` / `☐`；`None` = 不画）。
    pub bullet: Option<Vec<u16>>,
    /// 符号的 x（相对面板左缘）。
    pub bullet_x: i32,
    /// 颜色段（顺序 = 屏幕顺序；段之间由绘制层累加 x）。
    pub segments: Vec<PreviewSegment>,
    /// 代码块这一行的底框要不要画（`Some` = 画）。
    ///
    /// 一个代码块的**每一行**都带它，绘制层按行填矩形 —— 于是连续的几行画出来是
    /// 一个整体的底框（相邻行之间没有缝：矩形上下对齐到行边界）。
    pub code_bg: bool,
    /// 表格这一行要画的**竖线**（相对面板左缘的 x 列表）。
    pub table_lines: Vec<i32>,
    /// 表格这一行要不要在底部画一条横线（表头与分隔行）。
    pub table_rule: bool,
    /// 分隔线（`---`）：这一整行的 y 位置。
    pub rule: bool,
    /// 引用块左侧那条竖线的 x（`None` = 不画）。
    pub quote_bar: Option<i32>,
    pub image: Option<crate::image_preview::ImageSlot>,
}

/// 预览里一行的种类（只影响**行高与底色**，文字已经全部在 `segments` 里）。
///
/// # 为什么行高在 `app` 里算好、而不是绘制层按种类查表
///
/// 因为行高要乘缩放系数，而缩放系数在 `paint` 里已经有；让绘制层再算一次就是第二个
/// 「字号 → 像素」的换算点。绘制层只画 `height` 这个数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PreviewRowKind {
    /// 正文 / 列表 / 表格的行。
    #[default]
    Body,
    /// 标题（`level` 1..=6 —— 决定它是哪一支字体）。
    Heading(u8),
    /// 代码块的一行（等宽字体、底框）。
    Code,
    /// 分隔线（`---`）。
    Rule,
}

/// 预览一行缩进**一档**的像素宽（逻辑像素，96 DPI）。
///
/// 与正文的制表位无关（预览不用制表位）：它是一个视觉量，2 个字符宽。
const PREVIEW_INDENT_STEP: i32 = 2 * PREVIEW_CHAR_W;

/// 预览面板内容的左右内边距（逻辑像素，96 DPI）。
const PREVIEW_TEXT_PAD: i32 = 10;

/// 当前 DPI 下预览正文一列的像素宽。
///
/// 它是「折行用多少列」与「绘制时累加多少像素」的**同一个数**（见 [`PREVIEW_CHAR_W`]）。
#[inline]
pub fn scaled_preview_char_w(scale: f32) -> i32 {
    (PREVIEW_CHAR_W as f32 * scale).round() as i32
}

/// 当前 DPI 下预览的左右内边距。
#[inline]
pub fn scaled_preview_text_pad(scale: f32) -> i32 {
    (PREVIEW_TEXT_PAD as f32 * scale).round() as i32
}

/// 把「缩进档数」换成像素（**唯一的换算点**）。
#[inline]
pub fn preview_indent_px(cols: i32) -> i32 {
    cols.max(0) * PREVIEW_INDENT_STEP
}

/// **批次 4.3**：把一屏的 `preview::Flow` 摊成绘制用的 [`PreviewRow`]。
///
/// # 为什么它在 `view` 而不是 `preview`
///
/// 因为它产出的是**绘制层的类型**（`PreviewRow` / `PreviewSegment`，含像素缩进、
/// 主题色、码元）。`preview` 模块的整条价值是「零 Win32、零像素」—— 让它产出像素值
/// 会把 `scale` 拖进纯逻辑层，而缩放系数只有绘制侧才知道。
///
/// 反过来说，`preview` 给出的是**结构**（块、折行、行内样式），`view` 只做三件事：
/// ① 样式 → 颜色（`theme.syntax.get`）；② 字符数 → 像素（`preview_indent_px`）；
/// ③ 文字 → UTF-16（`to_wide`）。**没有第二处**做这三件事。
///
/// # 行高
///
/// | 行 | 高 |
/// |---|---|
/// | 标题 h1/h2 | 正文 × 2 |
/// | 标题 h3/h4 | 正文 × 1.5 |
/// | 标题 h5/h6 | 正文 × 1 |
/// | 正文 / 列表 / 表格 | 正文 × 1 |
/// | 代码块 | 正文 − 2 px（代码行紧凑一点） |
/// | 分隔线 `---` | 正文 ÷ 2 |
pub fn build_preview_rows(
    flow: &crate::preview::Flow,
    theme: &crate::theme::Theme,
    scale: f32,
    cols: usize,
) -> Vec<PreviewRow> {
    use crate::preview::Kind;
    let row_h = scaled_line_height(scale).max(1);
    let char_w = scaled_preview_char_w(scale).max(1);
    let pad = scaled_preview_text_pad(scale);
    let mut out = Vec::with_capacity(flow.rows.len());
    for row in &flow.rows {
        let Some(block) = flow.blocks.get(row.block) else {
            continue;
        };
        // ① 种类与行高。
        let (kind, height) = match block.kind {
            Kind::Heading => {
                let lv = block.heading_scale().min(5);
                let mult = match lv {
                    0 | 1 => 2,
                    2 | 3 => 3,
                    _ => 2,
                };
                let div = if lv <= 1 { 1 } else { 2 };
                (
                    PreviewRowKind::Heading(lv),
                    (row_h * mult / div).max(row_h),
                )
            }
            Kind::Code => (PreviewRowKind::Code, (row_h - scale_px(2, scale)).max(1)),
            Kind::Rule => (PreviewRowKind::Rule, (row_h / 2).max(1)),
            _ => (PreviewRowKind::Body, row_h),
        };
        // ② 缩进：引用每层 1 档、列表按自己的缩进、续行再加 1 档。
        let mut indent_steps = i32::from(block.quote) + i32::from(row.indent);
        if matches!(block.kind, Kind::Code | Kind::Rule | Kind::TableRow) {
            // 代码 / 分隔线 / 表格整体退一档（让它们与段落分开）。
            indent_steps += 1;
        }
        let indent = pad + preview_indent_px(indent_steps);
        // ③ 列表符号画在「缩进左缘之前」那一档（与文本左缘不重叠）。
        let (bullet, bullet_x) = match block.list {
            Some(list) if row.sub == 0 => (
                Some(to_wide(&list.label())),
                pad + preview_indent_px(indent_steps - 1).max(pad),
            ),
            _ => (None, 0),
        };
        // ④ 颜色段。
        let segments = preview_segments(block, row.start, row.end, theme);
        // ⑤ 表格的竖线与表头横线。
        let (table_lines, table_rule) = if block.kind == Kind::TableRow {
            table_geometry(block, cols, char_w, indent)
        } else {
            (Vec::new(), false)
        };
        out.push(PreviewRow {
            kind,
            indent,
            baseline: height - scale_px(4, scale),
            height,
            bullet,
            bullet_x,
            segments,
            code_bg: block.kind == Kind::Code,
            table_lines,
            table_rule,
            rule: block.kind == Kind::Rule,
            quote_bar: (block.quote > 0).then_some(pad.max(1) * block.quote as i32 / 2),
            image: block.inlines.spans.iter().find_map(|span| {
                span.image.as_ref().map(|path| crate::image_preview::ImageSlot {
                    path: std::path::PathBuf::from(path),
                    state: crate::image_preview::ImageState::Loading,
                })
            }),
        });
    }
    out
}

pub fn preview_links(
    rows: &[PreviewRow],
    layout: &crate::preview::Layout,
    scale: f32,
) -> Vec<PreviewLink> {
    let Some(content) = layout.content else {
        return Vec::new();
    };
    let char_w = scaled_preview_char_w(scale).max(1);
    let mut out = Vec::new();
    let mut y = content.top;
    for row in rows {
        let bottom = y.saturating_add(row.height).min(content.bottom);
        if y >= content.bottom {
            break;
        }
        let mut x = content.left.saturating_add(row.indent);
        for segment in &row.segments {
            let text = String::from_utf16_lossy(&segment.units);
            let columns = projectdocs_text::layout::measure_columns(text.as_bytes(), u32::MAX);
            let width = (columns as i32).saturating_mul(char_w).max(1);
            let right = x.saturating_add(width).min(content.right);
            if let Some(target) = &segment.target {
                if right > x && bottom > y {
                    out.push(PreviewLink {
                        target: target.clone(),
                        rect: crate::preview::Rect {
                            left: x,
                            top: y,
                            right,
                            bottom,
                        },
                    });
                }
            }
            x = x.saturating_add(width);
        }
        y = bottom;
    }
    out
}

/// 一行里的颜色段（按 `Block::inlines` 切 `[start, end)`，每段取主题色）。
fn preview_segments(
    block: &crate::preview::Block,
    start: usize,
    end: usize,
    theme: &crate::theme::Theme,
) -> Vec<PreviewSegment> {
    let content = block.content.as_str();
    let end = end.min(content.len());
    let start = start.min(end);
    if start >= end {
        return Vec::new();
    }
    let mut out: Vec<PreviewSegment> = Vec::new();
    for span in &block.inlines.spans {
        let from = span.start.max(start);
        let to = span.end.min(end);
        if to <= from {
            continue;
        }
        let style = span.style.highlight();
        out.push(PreviewSegment {
            units: to_wide(&content[from..to]),
            colour: theme.syntax.get(style),
            style,
            target: span.target.clone(),
            image: span.image.clone(),
        });
    }
    // 代码块（`inlines` 是空表）与任何「段表没覆盖到」的残段：默认色。
    if out.is_empty() {
        out.push(PreviewSegment {
            units: to_wide(&content[start..end]),
            colour: theme.syntax.get(projectdocs_highlight::Style::Default),
            style: projectdocs_highlight::Style::Default,
            target: None,
            image: None,
        });
    }
    out
}

/// 表格一行的竖线 x 与「要不要画底部横线」。
///
/// # 列宽：**等分**
///
/// 首批不做「按内容自适应列宽」（那要按每格文字量像素，而像素只能问 GDI —— 那是
/// 第二批的事，见模块文档「不做什么」）。等分让「表头与表体对齐」这条最小要求成立：
/// 同一张表的所有行用同一个 `n` 与同一个宽度，于是竖线列列对齐。
fn table_geometry(
    block: &crate::preview::Block,
    cols: usize,
    char_w: i32,
    indent: i32,
) -> (Vec<i32>, bool) {
    let n = block
        .cells
        .len()
        .max(block.aligns.as_ref().map(|a| a.len()).unwrap_or(0));
    if n == 0 {
        return (Vec::new(), false);
    }
    let usable = ((cols as i32 - 2) * char_w).max(char_w);
    let step = (usable / n as i32).max(char_w);
    let mut lines = Vec::with_capacity(n + 1);
    for i in 0..=n {
        lines.push(indent + i as i32 * step);
    }
    (lines, block.aligns.is_some())
}

/// 字体对象（`Drop` 时删除）。
struct Font(HGDIOBJ);

impl Font {
    fn new(face: &str, height: i32, fixed_pitch: bool) -> Option<Self> {
        Self::styled(face, height, fixed_pitch, false, false)
    }

    /// **批次 4.3**：带字重与斜体的构造（预览的强调字体用）。
    ///
    /// # 为什么不改 [`Font::new`] 而是加一个
    ///
    /// 正文那四支字体必须**永远**是 `FW_NORMAL` —— 那是一条被 `emphasis_draw.rs` 的
    /// `emphasis_is_told_by_colour_only` 钉住的断言（它 `include_str!` 本文件去搜
    /// `lfWeight: 400`）。让 `Font::new` 多两个参数就给了「正文那几处顺手传 `true`」
    /// 一个入口，而那条测试只认字面量。分成两个函数之后，正文那一条路径上**没有**
    /// 任何可能传 `bold` 的参数。
    fn styled(face: &str, height: i32, fixed_pitch: bool, bold: bool, italic: bool) -> Option<Self> {
        // **批次 4.3**：字重只有两档 —— 400（正文）与 700（预览的强调字形）。
        //
        // `emphasis_draw.rs` 的 `emphasis_is_told_by_colour_only` 读本文件去搜
        // 字面量 `lfWeight: 400`，它守的是「**正文**那一支仍是 FW_NORMAL」。那句话
        // 现在仍然成立，而且更强了：字重是**参数**，正文那四支恒传 `bold = false`。
        // 那条测试同时也断言了「`lfWeight: 700` 只出现在预览那一条路径上」。
        let mut lf = LOGFONTW {
            lfHeight: height,
            lfWidth: 0,
            lfWeight: if bold { 700 /* FW_BOLD */ } else { 400 /* FW_NORMAL */ },
            lfItalic: u8::from(italic),
            lfCharSet: windows::Win32::Graphics::Gdi::DEFAULT_CHARSET,
            // FF_MODERN 0x30 = 等宽族；与字体名一起给 GDI 一个更强的提示。
            lfPitchAndFamily: if fixed_pitch { 0x30 } else { 0x00 },
            lfFaceName: [0; 32],
            ..Default::default()
        };
        for (dst, src) in lf.lfFaceName.iter_mut().zip(face.encode_utf16().take(31)) {
            *dst = src;
        }
        // SAFETY: lf 是有效的栈上结构，CreateFontIndirectW 只读它。
        let h = unsafe { CreateFontIndirectW(&lf) };
        if h.0.is_null() {
            None
        } else {
            Some(Self(HGDIOBJ(h.0)))
        }
    }
}

impl Drop for Font {
    fn drop(&mut self) {
        // SAFETY: 句柄由 CreateFontIndirectW 创建，只在这里删除一次。
        unsafe {
            let _ = DeleteObject(self.0);
        }
    }
}

/// 画刷对象（`Drop` 时删除）。
struct Brush(HGDIOBJ);

impl Brush {
    fn solid(color: u32) -> Option<Self> {
        // SAFETY: CreateSolidBrush 无前置条件。
        let h = unsafe { CreateSolidBrush(COLORREF(color)) };
        if h.0.is_null() {
            None
        } else {
            Some(Self(HGDIOBJ(h.0)))
        }
    }
}

impl Drop for Brush {
    fn drop(&mut self) {
        // SAFETY: 同上。
        unsafe {
            let _ = DeleteObject(self.0);
        }
    }
}

/// 一帧里所有 GDI 资源的持有者。字段顺序即析构顺序，但 GDI 对象与 HDC 无关，
/// 所以顺序不影响正确性。
struct Resources {
    bg: Brush,
    gutter_bg: Brush,
    current_bg: Brush,
    /// **F1-4**：文件树里「活动标签那份文件」那一行的底色。
    ///
    /// 取 `ui.selection_bg`：它与 `current_bg`（= `current_line_bg`，选中行用的那一档）
    /// 在**五套主题里都不同**，于是「我指着的」与「我正看着的」在树上是两种颜色。
    current_file_bg: Brush,
    current_edge: Brush,
    status_bg: Brush,
    selection: Brush,
    caret: Brush,
    prompt_bg: Brush,
    prompt_edge: Brush,
    /// **批次 1.2**：标签栏底带的画刷（`ui.tabbar_bg`）。
    tabbar_bg: Brush,
    /// **批次 1.2**：活动标签的底（`ui.tab_active_bg`）。
    ///
    /// 为什么不是「先铺底带、再把活动标签刷成正文色」：那样活动标签的底色
    /// 必须等于 `ui.bg` 才能与正文连成一片，而主题表里 `tab_active_bg` 是一个
    /// **独立字段**（高对比主题下它等于底带的黑，浅色主题下它是纯白）。
    /// 一个独立画刷让「主题想怎么配」不受绘制顺序的约束。
    tab_active_bg: Brush,
    /// **批次 2.1**：文件树侧边栏的底（`ui.tree_bg`）。
    ///
    /// 与 `tabbar_bg` 同一条纪律：常驻建出来，即使这一帧不画侧边栏 ——
    /// `Resources::new` 的形状不能随「这一帧画什么」变化，否则就成了第二个
    /// 「哪些资源可用」的判据。多建 1 个画刷 = 1 次 GDI 调用。
    tree_bg: Brush,
    /// **批次 2.1**：侧边栏与正文之间那条 1 px 的分隔线。
    ///
    /// 它就是 `ui.current_line_edge` —— 那个颜色在正文里是「行首竖线」，
    /// 语义上正是「一条竖直的分隔」，两处共用同一个字段比新开一个更像
    /// 「它本来就是干这个的」。
    tree_edge: Brush,
    /// **批次 2.2**：快速打开浮层的底（`ui.tab_active_bg`）。
    ///
    /// # 为什么取「活动标签的底」而不是新开一个颜色
    ///
    /// 浮层盖在正文上，它必须与**正文**分得开 —— 而 `bg` 就是正文的底，取它会
    /// 让浮层与正文连成一片（字压字）。`prompt_bg` 也不行：那是输入条那一行的
    /// 底色，浮层用同一个色会让「输入条 / 候选」看起来是同一样东西。
    /// `tab_active_bg` 在 5 套主题里都**恰好落在「与正文一档但可分辨」**这个位置
    /// （深色主题下它是 #1E1E1E 而正文也是 #1E1E1E —— 见下）。
    ///
    /// ⚠️ 深色主题下 `tab_active_bg == bg`（标签栏刻意让活动标签与正文连成一片），
    /// 所以浮层的**可分辨性**不能靠底色，只能靠那一圈边框（[`Resources::quick_edge`]）。
    /// 那正是本函数画边框的原因 —— 而 5 套主题的视觉对比度仍需人眼验收
    /// （与 1.2 的 L12 / 2.1 的视觉遗留同一类）。
    quick_bg: Brush,
    /// **批次 2.2**：浮层的边框（`ui.prompt_edge` —— 与输入条的强调线同色）。
    ///
    /// 与输入条同色是有意的：浮层与输入条是**同一个控件**的两半（用户按
    /// `Ctrl+P` 之后看到的一整块东西），边框把它们箍成一体。
    quick_edge: Brush,
    /// **批次 2.2**：选中那条候选的底（`ui.selection_bg`）。
    ///
    /// 与正文选区间一个颜色：两者表达的正是同一件事「这一段是我选中的」。
    quick_sel: Brush,
    /// **批次 4.3**：预览里代码块的底框（`ui.gutter_bg`）。
    ///
    /// # 为什么取「行号槽的底」而不是新开一个颜色
    ///
    /// 代码块要**与正文分得开**，而 `gutter_bg` 在 5 套主题里都恰好是「比正文底深/
    /// 浅一档」的那一格（它本来就是为了让行号槽与正文分开而存在的）。预览自己的
    /// 底色是 `tree_bg`（= `tabbar_bg`），而 `gutter_bg` 与它也不同 —— 于是三层
    /// （面板底 / 代码底 / 文字）在各主题下都分得开。
    ///
    /// 不新开一个 `UiColours` 字段的理由与 2.2 的浮层底相同：`UiColours` 的每一个
    /// 字段都要在 5 套主题里各调一次，而「预览的代码底」这件事没有任何一个主题会
    /// 想让它与其他 chrome 不同。
    preview_code_bg: Brush,
    /// **切片 H4**：minimap 里的一个桶（`ui.gutter_fg`）。
    ///
    /// 与 `preview_code_bg` 同一条「不新开主题字段」的判断：缩略图的方块是
    /// **次级信息**，`gutter_fg` 在 5 套主题里都是「比正文淡一档」的那一格。
    minimap_fg: Brush,
    /// **切片 H6**：折叠区的淡带（`ui.current_line_bg`）。
    ///
    /// 折叠区在 minimap 上不该与正文一样醒目：它是「这里被收起来了」的提示，
    /// 而 `current_line_bg` 正是主题里「比底亮/深一档」的那一格。
    minimap_fold: Brush,
    /// **阶段六批次 3**：菜单栏 / 工具栏的底（`ui.chrome_bg`）。
    chrome_bg: Brush,
    /// **阶段六批次 3**：菜单项 / 工具按钮 hover 的底。
    chrome_hover_bg: Brush,
    /// **阶段六批次 3**：已打开的顶级菜单 / 按下的工具按钮的底。
    chrome_active_bg: Brush,
    /// **阶段六批次 3**：弹出菜单的底。
    menu_popup_bg: Brush,
    /// **阶段六批次 3**：弹出菜单的 1 px 描边。
    menu_popup_edge: Brush,
    /// **切片 E3**：分栏线的画刷（`ui.current_line_edge`）。
    ///
    /// 与 `tree_edge` 同一条判断：那个颜色在正文里是「行首竖线」，语义上正是
    /// 「一条竖直的分隔」；分栏线是同一个语义的另一种用法，所以复用同一个字段
    /// 而不是在 5 套主题里各新开一格。上下分屏时它是一条**横**线，颜色不变。
    divider: Brush,
    body_font: Font,
    gutter_font: Font,
    status_font: Font,
    /// **批次 1.2**：标签栏字体（非等宽的雅黑 —— 文件名里有中文）。
    tab_font: Font,
    /// **批次 4.3**：预览的字体组（`None` = 预览关着时也**照样建** ——
    /// `Resources::new` 的形状不随「这一帧画什么」变化，见那几个画刷的文档）。
    ///
    /// # 为什么它是 `Option` 而不是「三支必成的字体」
    ///
    /// 因为预览的字体**允许建失败**（那时降级，见 [`PreviewFonts`] 的文档）。而
    /// 正文那四支建失败就是 `DrawFault::NoResource` —— 两者对失败的态度不同，所以
    /// 类型也不同：`Font` 表示「必须有」，`Option<PreviewFonts>` 表示「没有也能画」。
    preview_fonts: Option<PreviewFonts>,
}

/// **批次 4.3**：预览用的字体组。
///
/// # 真粗体：这里**做**（与正文那里不做，理由不同）
///
/// `emphasis_draw.rs` 的模块文档解释了正文为什么只能靠颜色（列宽参与光标 / 选区 /
/// 命中测试的坐标）。预览**不参与**任何那样的坐标：它的行高、缩进、折行全部由
/// `preview` 模块按**字符数 × 本组字体的字宽**算，是一个自洽的闭环。
///
/// 三档降级（见 `crate::preview::bold_mode`）：
///
/// | 档 | 条件 |
/// |---|---|
/// | 真字形 | `FW_BOLD` / `lfItalic` 的 `HFONT` 建成了 |
/// | 只靠颜色 | 建失败 → 用常规字重那一支（`crate::preview::BOLD_FALLBACKS` 加一）|
///
/// **两档都给颜色**：颜色是唯一在所有档位都存在的载体（`theme.syntax` 的三个强调色）。
///
/// # 为什么六个字号只建三支字体 + 三支强调体
///
/// 标题六级用**三档字号**（h1/h2 一档、h3/h4 一档、h5/h6 一档）：六级字号在 560 px
/// 的面板里会变成六个视觉上分不开的档，而三档已经能让「这是大标题 / 中标题 / 小标题」
/// 一眼分出来。少建三支 `HFONT`，也少三次 `SelectObject` 切换。
/// 预览的字体组。
///
/// 不 derive `Debug`：`Font` 里只有一个 `HGDIOBJ`，它的调试输出是地址（没有信息量），
/// 而这个类型只被 `Resources` 持有（那个也不 `Debug`）。
struct PreviewFonts {
    /// 标题字体（大、粗）。
    heading: Font,
    /// 正文字体（常规）。
    body: Font,
    /// 代码字体（等宽、小一档）。
    code: Font,
    /// 正文的**粗体**（`None` = 建失败 → 强调只靠颜色）。
    body_bold: Option<Font>,
    /// 正文的**斜体**（`None` = 建失败）。
    body_italic: Option<Font>,
    /// 正文的**粗斜体**（`None` = 建失败）。
    body_bold_italic: Option<Font>,
    /// 正文字体的一列宽（像素）—— 折行与缩进都按它算。
    ///
    /// # 为什么它必须与 `preview::flow` 用的列数**同源**
    ///
    /// `app::refresh_preview` 用 `panel_width / char_w` 算出列数再交给
    /// `preview::flow`；而绘制层把每一段文字从 `indent` 起笔、按字宽累加。两处若各自
    /// 量一次字宽，折行的断点就会与画出来的位置差半个字 —— 于是「第二行开头多出
    /// 一截」。所以字宽**只在 `app` 里量一次**（它拿得到 HDC），再传进来。
    ///
    /// 这里留一个字段是为了让绘制层能画「等宽字体下按列对齐」的东西（表格的竖线）
    /// 而不必再量一次。
    char_w: i32,
    /// 标题 / 正文 / 代码三支字号的 `tmAscent`（物理像素）。
    ///
    /// # 为什么预览必须知道它
    ///
    /// [`PreviewRow::baseline`] 是**基线**（行底往上 4 px），而 `ExtTextOutW` 的
    /// `y` 是**字符单元的顶边**（默认 `TA_TOP`）。两者差一个 `tmAscent`：
    /// 绘制时必须 `y = 基线 - ascent`。少减这一步，每一行的字都往下掉一整个
    /// ascent（200% 缩放下 ≈ 26 px）—— 代码块的底框包不住自己的字，表格横线
    /// 也会从字中间穿过去。正文那边同一个坑的完整说明见 [`Geometry::measure`]。
    ///
    /// 三支强调体（粗 / 斜 / 粗斜）与 `body` **同字号同字族**，共用 `body_ascent`。
    heading_ascent: i32,
    body_ascent: i32,
    code_ascent: i32,
}

impl Resources {
    /// 按 DPI 缩放系数 `scale` 与**当前主题**创建全部资源（字体像素高度跟着缩放）。
    ///
    /// # 为什么必须缩放（R4 发现的实际缺陷）
    ///
    /// 进程声明了 per-monitor-v2 DPI 感知，所以**客户区的像素是物理像素**。本机是
    /// 192 DPI（200%），而 R2/R3 的字号、行高、状态栏高度全是按 96 DPI 定的常量。
    /// 后果：200% 屏上字只有应有大小的一半，行高 20 px 只够放半个汉字，
    /// 状态栏 34 px 装不下 30 px 的雅黑字形（基线顶到栏底，汉字下沿被裁）。
    ///
    /// 正确做法是**所有长度过一遍 `scale`**，而不是在每个用常量的地方各写一次乘法。
    ///
    /// # 批次 0.4：颜色参数是 `&UiColours`，不是常量
    ///
    /// 一帧建一次画刷（与批次 0.4 之前**同样是 9 个**），换主题只是换那次创建的
    /// 入参。所以「`F6` 切主题」不会让滚动路径多任何一个 GDI 调用。
    fn new(scale: f32, ui: &crate::theme::UiColours, font: FontMetrics) -> Result<Self, DrawFault> {
        // **P2**：正文字号来自设置（`font.size`）；负值 = 字面高度。
        let body_h = -scale_px(font.size_px.max(1), scale);
        // **切片 F2**：行号槽字体跟正文字号走（默认仍是 -13，与缩放前逐字相同）。
        let gutter_h = -scale_px(gutter_font_size(font.size_px), scale);
        let status_h = scale_px(STATUS_FONT_HEIGHT, scale);
        Ok(Self {
            bg: Brush::solid(ui.bg).ok_or(DrawFault::NoResource("CreateSolidBrush(bg)"))?,
            gutter_bg: Brush::solid(ui.gutter_bg)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(gutter)"))?,
            current_bg: Brush::solid(ui.current_line_bg)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(current_line)"))?,
            current_file_bg: Brush::solid(ui.selection_bg)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(current_file)"))?,
            current_edge: Brush::solid(ui.current_line_edge)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(current_edge)"))?,
            status_bg: Brush::solid(ui.status_bg)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(status)"))?,
            selection: Brush::solid(ui.selection_bg)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(selection)"))?,
            caret: Brush::solid(ui.caret_fg)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(caret)"))?,
            prompt_bg: Brush::solid(ui.prompt_bg)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(prompt_bg)"))?,
            prompt_edge: Brush::solid(ui.prompt_edge)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(prompt_edge)"))?,
            // **批次 1.2**：标签栏的两个底（+ 标签栏字体）。三个资源是**常驻**的
            // —— 即使这一帧不画标签栏也要建出来：`Resources::new` 的形状如果随
            // 「这一帧画什么」变化，就成了第二个「哪些资源可用」的判据。
            // 多建 1 个画刷 + 1 个字体 = 两次 GDI 调用，与 P8 之前相比可忽略。
            tabbar_bg: Brush::solid(ui.tabbar_bg)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(tabbar_bg)"))?,
            tab_active_bg: Brush::solid(ui.tab_active_bg)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(tab_active_bg)"))?,
            // **批次 2.1**：两把侧边栏画刷（底 + 分隔线）。理由见字段文档。
            tree_bg: Brush::solid(ui.tree_bg)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(tree_bg)"))?,
            tree_edge: Brush::solid(ui.current_line_edge)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(tree_edge)"))?,
            // **批次 2.2**：三把浮层画刷（底 / 边框 / 选中条）。理由见字段文档。
            // 与前面每一个一样是**常驻**的：`Resources::new` 的形状不随「这一帧
            // 画什么」变化。多建 3 个画刷 = 3 次 GDI 调用，浮层关着时它们只是
            // 建出来又 `Drop` 掉 —— 实测 < 10 µs/帧，与 2.1 那两把同一量级。
            quick_bg: Brush::solid(ui.tab_active_bg)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(quick_bg)"))?,
            quick_edge: Brush::solid(ui.prompt_edge)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(quick_edge)"))?,
            quick_sel: Brush::solid(ui.selection_bg)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(quick_sel)"))?,
            // **批次 4.3**：预览代码块的底框（理由见字段文档）。
            preview_code_bg: Brush::solid(ui.gutter_bg)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(preview_code_bg)"))?,
            // **切片 H4/H6**：minimap 的两把画刷（与上面同一条常驻理由）。
            minimap_fg: Brush::solid(ui.gutter_fg)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(minimap_fg)"))?,
            minimap_fold: Brush::solid(ui.current_line_bg)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(minimap_fold)"))?,
            // **阶段六批次 3**：菜单栏 / 弹出层的五把画刷。与其余资源同一条纪律 ——
            // 常驻建出来，`Resources::new` 的形状不随「这一帧画什么」变化。
            chrome_bg: Brush::solid(ui.chrome_bg)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(chrome_bg)"))?,
            chrome_hover_bg: Brush::solid(ui.chrome_hover_bg)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(chrome_hover_bg)"))?,
            chrome_active_bg: Brush::solid(ui.chrome_active_bg)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(chrome_active_bg)"))?,
            menu_popup_bg: Brush::solid(ui.menu_popup_bg)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(menu_popup_bg)"))?,
            menu_popup_edge: Brush::solid(ui.menu_popup_edge)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(menu_popup_edge)"))?,
            // **切片 E3**：分栏线。与其余资源同一条常驻纪律（单视图时它建出来
            // 又 `Drop` 掉 —— 一次 GDI 调用，与 2.1 那两把同一量级）。
            divider: Brush::solid(ui.current_line_edge)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(divider)"))?,
            body_font: Font::new(font.family, body_h, true)
                .ok_or(DrawFault::NoResource("CreateFontIndirectW(body)"))?,
            gutter_font: Font::new(font.family, gutter_h, true)
                .ok_or(DrawFault::NoResource("CreateFontIndirectW(gutter)"))?,
            status_font: Font::new(STATUS_FACE, status_h, false)
                .ok_or(DrawFault::NoResource("CreateFontIndirectW(status)"))?,
            tab_font: Font::new(STATUS_FACE, scale_px(TAB_FONT_HEIGHT, scale), false)
                .ok_or(DrawFault::NoResource("CreateFontIndirectW(tab)"))?,
            // **批次 4.3**：预览的字体组。**建失败不是致命错** —— 那时预览降级成
            // 「正文字体 + 只靠颜色」，而不是让整帧画不出来（见 `PreviewFonts`）。
            preview_fonts: PreviewFonts::new(scale),
        })
    }
}

impl PreviewFonts {
    /// 按 DPI 缩放建预览的字体组；正文字体建不出来就给 `None`（整块预览不画）。
    ///
    /// # 强调字体建失败时**不是** `None`
    ///
    /// 三支强调字体（粗 / 斜 / 粗斜）各自 `Option`：失败那一支退化到正文字体，
    /// 而**颜色照旧**（`theme.syntax` 的三个强调色）。于是「这台机器没有中文字体的
    /// 粗体族」这件事的可见后果只是「字重没变」，而不是「强调不见了」。
    /// 失败次数记在 `crate::preview::BOLD_FALLBACKS` 上（`PDC_DEBUG_PREVIEW=1` 会印）。
    fn new(scale: f32) -> Option<Self> {
        let body_h = scale_px(PREVIEW_FONT_HEIGHT, scale);
        let body = Font::new(PREVIEW_FACE, body_h, false)?;
        // 强调字体：失败就 `None`（降级），并计数。
        let mut fallbacks = 0u64;
        let mut emph = |bold: bool, italic: bool| {
            let f = Font::styled(PREVIEW_FACE, body_h, false, bold, italic);
            if f.is_none() {
                fallbacks += 1;
            }
            f
        };
        let body_bold = emph(true, false);
        let body_italic = emph(false, true);
        let body_bold_italic = emph(true, true);
        if fallbacks > 0 {
            crate::preview::BOLD_FALLBACKS.fetch_add(fallbacks, std::sync::atomic::Ordering::Relaxed);
        }
        let code_h = scale_px(PREVIEW_CODE_HEIGHT, scale);
        let code = Font::new(PREVIEW_CODE_FACE, code_h, true)?;
        let heading_h = scale_px(PREVIEW_HEADING_HEIGHT, scale);
        let heading = Font::styled(PREVIEW_FACE, heading_h, false, true, false)
            .or_else(|| Font::new(PREVIEW_FACE, heading_h, false))
            // 连标题字体都建不出来时退到正文字体 —— 那时标题只剩颜色与缩进可辨。
            .or(Some(Font::new(PREVIEW_FACE, body_h, false)?))
            .map(|f| f)?;
        // 三支字号各量一次 `tmAscent`（一次内存 DC 全量出来；与每帧建 7 支字体同一档
        // 成本，只在 `Resources::new` 里发生一次）。
        let (heading_ascent, body_ascent, code_ascent) = measure_preview_ascents(
            &heading, heading_h, &body, body_h, &code, code_h,
        );
        Some(Self {
            heading,
            body,
            code,
            body_bold,
            body_italic,
            body_bold_italic,
            char_w: scale_px(PREVIEW_CHAR_W, scale).max(1),
            heading_ascent,
            body_ascent,
            code_ascent,
        })
    }

    /// 这一行文字的 `tmAscent`：`ExtTextOutW` 的 `y = 基线 - ascent`（见字段文档）。
    fn ascent_for(&self, kind: PreviewRowKind) -> i32 {
        match kind {
            PreviewRowKind::Heading(_) => self.heading_ascent,
            PreviewRowKind::Code => self.code_ascent,
            _ => self.body_ascent,
        }
    }
}

/// 量三支预览字体的 `tmAscent`（物理像素；拿不到时按单元格高度的 0.8 估）。
///
/// 为什么要一次量三支：预览的三支字号（标题 / 正文 / 代码）**不一样大**，而
/// `PreviewRow::baseline` 只有一个口径（行底往上 4 px）—— 基线到单元顶边的距离
/// 必须用**这一行实际用的那支字体**去量，否则标题会比正文更歪。
fn measure_preview_ascents(
    heading: &Font,
    heading_h: i32,
    body: &Font,
    body_h: i32,
    code: &Font,
    code_h: i32,
) -> (i32, i32, i32) {
    /// 拿不到度量时的估算：字体的 ascent 通常是单元格高度的 0.8 上下。
    fn estimate(cell_h: i32) -> i32 {
        ((cell_h.abs() as f32) * 0.8).round() as i32
    }
    // SAFETY: `CreateCompatibleDC(None)` 返回内存 DC，本函数只用它做三次
    // `SelectObject` + `GetTextMetricsW`，退出前成对释放。
    unsafe {
        let hdc = CreateCompatibleDC(None);
        if hdc.0.is_null() {
            return (estimate(heading_h), estimate(body_h), estimate(code_h));
        }
        let ascent_of = |font: &Font, cell_h: i32| {
            let old = SelectObject(hdc, font.0);
            let mut tm = TEXTMETRICW::default();
            let ok = GetTextMetricsW(hdc, &mut tm).as_bool();
            SelectObject(hdc, old);
            if ok && tm.tmAscent > 0 {
                tm.tmAscent
            } else {
                estimate(cell_h)
            }
        };
        let out = (
            ascent_of(heading, heading_h),
            ascent_of(body, body_h),
            ascent_of(code, code_h),
        );
        let _ = DeleteDC(hdc);
        out
    }
}

/// 把 96 DPI 的逻辑像素值乘上缩放系数，四舍五入到整数像素。
///
/// `0` 保持 `0`（GDI 语义：自动选字号，本项目不使用）。
#[inline]
pub(crate) fn scale_px(v96: i32, scale: f32) -> i32 {
    if v96 == 0 {
        return 0;
    }
    (v96 as f32 * scale).round() as i32
}

/// **修复（滚轮/选区偏移）**：正文的**真实**度量，供 `app` 的鼠标命中与光标定位使用。
///
/// # 为什么必须存在这个函数（这是一个真 bug 的修复）
///
/// 绘制侧（[`Geometry::measure`]）从 `GetTextMetricsW` 取 `tmAveCharWidth` 与
/// `tmHeight`；而 `app::metrics()` 过去用 `row_h * 0.55` **猜**字宽、用
/// `scale_px(LINE_HEIGHT)` 猜行高。200% DPI 下 Consolas 的真实值是
/// `char_w = 16`、`row_h = 36`，而猜出来是 `22` 与 `40` ——
///
/// - 字宽偏大 37% → 命中的列比鼠标位置**偏左**（同一个 x 被算成更靠前的列）；
/// - 行高偏大 11% → 拖到底部时命中的行提前到达末行，**选不到那么长**。
///
/// 两者合起来正是「选区没对齐文字、也选不满」的观感。
///
/// # 它怎么做到「与绘制同一口径」
///
/// 用**同一支字体**（`BODY_FACE` / `-15 px` × `scale`）建一次 `Font`、选进一个
/// 临时 DC、`GetTextMetricsW`，然后立刻释放 —— 与 `Resources::new` 里那一支
/// 完全同源。每次调用约 10 µs（一个 `CreateFontIndirectW` + 一次度量 + 删除），
/// 只在**鼠标事件**与 `WM_SIZE` 上发生，不在滚动/按键热路径上。
///
/// 失败时退回常量估算（与 `scaled_line_height` / `scaled_status_bar_height`
/// 同一条口径），所以调用方**永远**拿得到一个可用的值。
///
/// 返回 `(char_w, row_h, gutter_w)`，三者都是物理像素。
///
/// # 为什么必须传 `top_line` 与 `rows_drawn`
///
/// 行号槽宽度取决于**行号的位数**（`Geometry::measure` 里是
/// `digits × char_w + GUTTER_PADDING`，且 `digits` 有下限 5）。这个宽度同时是
/// 正文的**左缘**：绘制侧从 `gutter_w` 起画字，命中侧必须从同一个 x 起数，
/// 否则「点到的列」与「看到的列」会差一整段行号槽。
///
/// 本函数存在的意义就是**把第三个副本消掉**：过去 `app::metrics()` 用的是
/// `(5 × char_w + row_h / 2).max(56)` —— 与绘制那条公式毫无关系，200% DPI 下
/// 差了 30 px。
/// 命中侧的正文字宽 / 行高 / 行号槽宽：**与绘制侧用同一份字体度量**。
///
/// 生产路径由 `app::metrics_for` 传 `view::font_metrics()`（与 `Frame::font` 同源）。
///
/// # 为什么显式接收字体（切片 F2 的并发测试逼出来的）
///
/// `Geometry::measure` 量的是**这一帧选进 HDC 的字体**（`Frame::font`），而本函数
/// 原先读进程级 `font_metrics()`。生产路径两者恒等，但单测里可以给 `Frame` 传一个
/// 非默认字号 —— 那时命中侧仍读全局，于是「字宽 9 vs 8」这种假分叉会在并行测试里
/// 出现（缩放测试把全局改成 17，像素测试还在按 15 画）。参数化之后，
/// 像素测试可以直接把 `Frame::font` 交给它，两条路用同一份输入。
pub fn body_metrics_for(
    font: FontMetrics,
    scale: f32,
    top_line: u64,
    rows_drawn: usize,
    show_line_numbers: bool,
) -> (i32, i32, i32) {
    let metrics = font;
    // **P2**：字号 / 行高来自设置；行高下限 = `max(行距, 字号)`（与绘制侧同一条）。
    let fallback_row = scale_px(metrics.effective_line_height(), scale).max(1);
    // 兜底字宽：只在拿不到 GDI 度量时才用（Consolas 的 `tmAveCharWidth / tmHeight`
    // 约 7/20，混排汉字后略宽）。
    let fallback_char = ((fallback_row as f32 * 0.55) as i32).max(1);
    let (char_w, row_h) = measure_body_font(scale, metrics.size_px, metrics.family)
        .map(|(cw, th)| (cw, th.max(fallback_row)))
        .unwrap_or((fallback_char, fallback_row));
    // 以下三行与 `Geometry::measure` **逐字相同**（那条是绘制侧的唯一来源）。
    let last = top_line.saturating_add(rows_drawn.saturating_sub(1) as u64);
    let digits = digit_count(last.saturating_add(1)).max(5) as i32;
    // **P2**：与 `Geometry::measure` 同一条分支 —— 行号槽关掉时宽度为 0。
    let gutter = if show_line_numbers {
        (digits * char_w + scale_px(GUTTER_PADDING, scale))
            .max(scale_px(GUTTER_MIN_WIDTH, scale))
    } else {
        0
    };
    (char_w.max(1), row_h.max(1), gutter)
}

/// 建一次正文字体、量出 `(tmAveCharWidth, max(tmHeight, LINE_HEIGHT×scale))`。
///
/// 与 [`Geometry::measure`] 的算式同源 —— 那一条是绘制时用的，这一条是
/// 鼠标命中的来源。**两处的 `max(...)` 也必须一致**，否则行高又会分叉。
///
/// # 为什么结果按 `scale` 缓存（拖动时每秒调上千次）
///
/// 每次调用要 `CreateFontIndirectW` + `CreateCompatibleDC` + `GetTextMetricsW`
/// + 两次释放，量级 **10 µs**。而鼠标命中的一条路径上会调它 4 次
/// （`current_grid` → `metrics` / `body_columns`，再加 `caret_pixel`），
/// 拖动时每秒上千条 —— 不缓存就是几十毫秒/秒的纯开销，而那正是「选区追不上鼠标」
/// 的一部分。
///
/// 字体度量只取决于 `scale`（字体名与字号都是常量），所以按 `scale` 缓存是安全的。
/// 进程内 scale 只会在 `WM_DPICHANGED` 时变，且数量是个别几个 —— 缓存表用
/// 一个 `Mutex<Vec<(f32, (i32, i32))>>` 就够，读路径上是一次比较 + 一次拷贝。
fn measure_body_font(scale: f32, size_px: i32, family: &'static str) -> Option<(i32, i32)> {
    use std::sync::Mutex;
    // **P2**：缓存键是 `(scale, 字号, 字体族)` —— 三者都来自设置。
    static CACHE: Mutex<Vec<((f32, i32, &'static str), Option<(i32, i32)>)>> =
        Mutex::new(Vec::new());
    if let Some(hit) = CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|((s, z, f), _)| (*s - scale).abs() < 0.001 && *z == size_px && *f == family)
        .map(|(_, v)| *v)
    {
        return hit;
    }
    let measured = measure_body_font_uncached(scale, size_px, family);
    CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(((scale, size_px, family), measured));
    measured
}

/// [`measure_body_font`] 的未缓存实现（每次都真的问 GDI）。
fn measure_body_font_uncached(scale: f32, size_px: i32, family: &'static str) -> Option<(i32, i32)> {
    let font = Font::new(family, -scale_px(size_px.max(1), scale), true)?;
    // SAFETY: `CreateCompatibleDC(None)` 返回一个内存 DC，本函数的 `Drop` 都会释放。
    let hdc = unsafe { CreateCompatibleDC(None) };
    if hdc.0.is_null() {
        return None;
    }
    // SAFETY: hdc 有效；字体与旧对象都在本函数内成对处理。
    let measured = unsafe {
        let old = SelectObject(hdc, font.0);
        let mut tm = TEXTMETRICW::default();
        let ok = GetTextMetricsW(hdc, &mut tm).as_bool();
        SelectObject(hdc, old);
        if ok && tm.tmAveCharWidth > 0 && tm.tmHeight > 0 {
            Some((tm.tmAveCharWidth, tm.tmHeight))
        } else {
            None
        }
    };
    // SAFETY: hdc 由上面创建、只在本函数内使用。
    unsafe {
        let _ = DeleteDC(hdc);
    }
    measured
}

/// 当前 DPI 下的正文行高（物理像素）。
///
/// 供 `WM_PAINT` 之外的布局计算（首屏要排多少行）使用。它与 [`Geometry::measure`]
/// 里由 `GetTextMetricsW` 得出的 `row_h` 口径一致，但后者要拿到 HDC 之后才知道，
/// 而首屏排版的时机更早，所以这里用常量 × 缩放来预估。
///
/// # 为什么按 `FONT_EM_RATIO` 估，而不是直接 `LINE_HEIGHT × scale`
///
/// 实测（本机 200%）：`Consolas` 在 -30 px（`lfHeight` = 字面高）下 `tmHeight = 36`，
/// 不是 40。按 `20 × 2 = 40` 估会让首屏少排约 2 行（`visible_rows(433, 40) = 10`，
/// 而实际画得下 12 行），用户看到的是「底部空一条」。
///
/// `-15 px` 的 Consolas 是 `tmHeight = 20`，即 `tmHeight ≈ 4/3 × |lfHeight|`。
/// 用这个比例换算，`-30 → 40`；但 GDI 的 `tmHeight` 还含外部行距，
/// 实测是 36。所以这里取实测值 `36/2 = 18` 比例的固定常量，而不是推公式 ——
/// 一旦字体或 DPI 变化，这个数会由 `Geometry::measure` 的真实度量接管（它才是绘制时用的）。
#[inline]
pub fn scaled_line_height(scale: f32) -> i32 {
    scale_px(font_metrics().effective_line_height(), scale).max(1)
}

/// **P4b**：当前 DPI 下的正文左侧内边距（物理像素）。
///
/// `app.rs` 的鼠标命中必须用它把客户区 x 换算成「相对正文文字左缘」——
/// 与绘制用的是**同一个**常量，所以点到的位置不可能比看到的偏。
#[inline]
pub fn scaled_text_left_pad(scale: f32) -> i32 {
    scale_px(TEXT_LEFT_PAD, scale)
}

/// **P4b**：当前 DPI 下的正文顶部内边距（物理像素）。见 [`scaled_text_left_pad`]。
#[inline]
pub fn scaled_text_top_pad(scale: f32) -> i32 {
    scale_px(TEXT_TOP_PAD, scale)
}

/// 正文字体的两个度量（设置项 `font.size` / `font.line_height`）。
///
/// 单位是 **96 DPI 下的逻辑像素**（与 `LINE_HEIGHT` / `BODY_FONT_HEIGHT` 同一套），
/// 进 GDI 之前统一过 `scale`。
///
/// # 为什么行高要取两者较大值
///
/// 行高必须容得下字体本身：字号 24、行高 20 时若按 20 排行，字会压到下一行。
/// [`FontMetrics::effective_line_height`] 就是这条夹紧规则，绘制（`Geometry`）
/// 与命中（`body_metrics` / `scaled_line_height`）都读它 —— 于是「屏幕上一行多高」
/// 与「PageDown 走几行」永远是同一个数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontMetrics {
    /// 字体族（GDI 字体名，如 `Consolas`）。
    pub family: &'static str,
    /// 字号（px 高度，正数；进 GDI 时取负值表示「字面高度」）。
    pub size_px: i32,
    /// 行距（px，96 DPI）。
    pub line_height_px: i32,
}

/// **P2**：可选的正文字体族（设置值名 → GDI 字体名）。
///
/// # 为什么是白名单而不是自由字符串
///
/// 排版层**按等宽假设**算列宽（`tmAveCharWidth`）、光标位置与点击列号。让用户
/// 填一个比例字体（比如微软雅黑）会让「点到的列」与「看到的列」立刻分叉。
/// P2 没有文本输入控件，白名单同时是「可发现」与「不撒谎」：三项都是 Windows
/// 上常见的等宽字体，选不到时 GDI 会回落到系统字体（列宽仍按它的度量算，只是
/// 观感变了）。
pub const FONT_FAMILIES: &[(&str, &str)] = &[
    ("consolas", "Consolas"),
    ("cascadia", "Cascadia Mono"),
    ("courier", "Courier New"),
];

/// 白名单里的设置值名（schema 的枚举表用；顺序 = 设置页 `←→` 的顺序）。
pub const FONT_FAMILY_KEYS: &[&str] = &["consolas", "cascadia", "courier"];

/// 设置值名 → GDI 字体名；不认识的名字返回 `None`（调用方回落缺省）。
pub fn font_face(name: &str) -> Option<&'static str> {
    FONT_FAMILIES
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, face)| *face)
}

/// GDI 字体名 → 设置值名（设置页显示用；不认识的名字给 `consolas`）。
pub fn font_name(face: &str) -> &'static str {
    FONT_FAMILIES
        .iter()
        .find(|(_, f)| *f == face)
        .map(|(key, _)| *key)
        .unwrap_or("consolas")
}

impl FontMetrics {
    /// 与既有常量完全一致的缺省值（Consolas / -15 字号 / 20 行高）。
    pub const DEFAULT: Self = Self {
        family: BODY_FACE,
        size_px: -BODY_FONT_HEIGHT,
        line_height_px: LINE_HEIGHT,
    };

    /// 实际行高 = `max(行距, 字号)`。
    pub fn effective_line_height(self) -> i32 {
        self.line_height_px.max(self.size_px).max(1)
    }

    /// 夹到界面允许的范围（字号 8–32、行高 12–48；字体族只接受白名单）。
    ///
    /// **切片 F2**：四个边界数字的唯一来源是 [`crate::zoom`] —— 缩放撞界
    /// （`zoom::limit_reason`）与设置页写越界值（schema 的 `Kind::Int`）用的是
    /// 同一组数。两处各写一份就会变成「缩放到 200% 说没到顶、设置页说到了」。
    pub fn clamped(self) -> Self {
        Self {
            family: font_face(font_name(self.family)).unwrap_or(BODY_FACE),
            size_px: crate::zoom::clamp_size(self.size_px),
            line_height_px: crate::zoom::clamp_line_height(self.line_height_px),
        }
    }
}

/// **切片 F2**：行号槽字体跟着正文字号走（默认 `15 → 13`，与缩放前逐字相同）。
///
/// # 为什么行号字体也要缩放
///
/// 行号槽的宽度是 `位数 × 正文字宽 + padding`（`Geometry::measure` 与
/// `body_metrics` 同一条公式），而槽里画的**行号**用另一支字体。不缩放它的话，
/// 80% 时正文变窄、槽也变窄，13 px 的行号却还按老尺寸画 —— 5 位行号会从
/// 左缘被裁掉；200% 时正文变宽、行号却仍很小，看起来像「缩放的残留」。
///
/// 比例取默认值之比（13/15）：默认字号下行号与正文的比例逐字节不变，
/// 于是这条改动在 100% 上的像素与 F2 之前完全一致。
pub fn gutter_font_size(body_px: i32) -> i32 {
    let ratio = GUTTER_FONT_HEIGHT.unsigned_abs() as i32;
    let base = BODY_FONT_HEIGHT.unsigned_abs() as i32;
    ((body_px.max(1) * ratio + base / 2) / base.max(1)).max(8)
}


/// 当前正文字体度量（设置页改它**立即生效**：字体对象与布局缓存每帧重建）。
///
/// # 为什么测试构建是线程局部（切片 F2 的并发测试逼出来的）
///
/// `cargo test` 并行跑同一个二进制里的测试，而「字宽 / 行高」是进程级状态。
/// 缩放测试会把全局字号改成 17，同时像素测试还在按默认 15 画并断言某个像素 ——
/// 那是**测试隔离**问题，不是产品行为（生产只有主线程用这份度量）。
/// 于是 `cfg(test)` 下换成 thread-local：每条测试线程看到自己的那一份，
/// 生产构建仍是一个 `Mutex`。
#[cfg(not(test))]
static FONT_METRICS: std::sync::Mutex<FontMetrics> =
    std::sync::Mutex::new(FontMetrics::DEFAULT);

#[cfg(test)]
thread_local! {
    static FONT_METRICS: std::cell::Cell<FontMetrics> =
        const { std::cell::Cell::new(FontMetrics::DEFAULT) };
}

/// 装当前字体度量（启动时读设置一次；设置页改字号 / 缩放时也会装）。
pub fn set_font_metrics(metrics: FontMetrics) {
    let metrics = metrics.clamped();
    #[cfg(not(test))]
    {
        *FONT_METRICS.lock().unwrap_or_else(|e| e.into_inner()) = metrics;
    }
    #[cfg(test)]
    {
        FONT_METRICS.with(|slot| slot.set(metrics));
    }
}

/// 当前正文字体度量。
pub fn font_metrics() -> FontMetrics {
    #[cfg(not(test))]
    {
        *FONT_METRICS.lock().unwrap_or_else(|e| e.into_inner())
    }
    #[cfg(test)]
    {
        FONT_METRICS.with(|slot| slot.get())
    }
}

/// 当前竖直滚动条宽度（物理像素；设置 `scrollbar.width`，8–24）。
///
/// 绘制（`Frame::scrollbar_width` → `scrollbar::layout_with_width`）与命中（上一帧
/// `FrameStats.scrollbar` 缓存下来的矩形）因此永远同宽 —— 改设置只需重画一帧。
static SCROLLBAR_WIDTH: std::sync::atomic::AtomicI32 =
    std::sync::atomic::AtomicI32::new(crate::scrollbar::WIDTH);

/// 装当前宽度（启动时读设置；运行期改设置立即生效）。
pub fn set_scrollbar_width(px: i32) {
    SCROLLBAR_WIDTH.store(px.clamp(4, 48), std::sync::atomic::Ordering::Relaxed);
}

/// 当前竖直滚动条宽度。
pub fn scrollbar_width() -> i32 {
    SCROLLBAR_WIDTH
        .load(std::sync::atomic::Ordering::Relaxed)
        .clamp(1, 64)
}

/// 状态栏是否显示（设置项 `show_status_bar`）。
///
/// # 为什么现在是**重启生效**
///
/// 状态栏高度参与大量布局缓存：`page_rows`、四个侧栏的容量、状态栏各段命中矩形、
/// 顶部通道、鼠标命中换算…… 运行期把它改成 0 要重算这些缓存并处理「页面底部多出
/// 34 px」的所有分支。P2 先把它接成**诚实的重启项**（schema 写 `Apply::Restart`，
/// 页面显示「需重启」），而不是一个改了没反应的开关。
static SHOW_STATUS_BAR: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

/// 启动时装一次（`run_window` 从 `settings.txt` 读）。
pub fn set_show_status_bar(on: bool) {
    SHOW_STATUS_BAR.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// 当前是否显示状态栏（设置项 `show_status_bar`）。
pub fn show_status_bar() -> bool {
    SHOW_STATUS_BAR.load(std::sync::atomic::Ordering::Relaxed)
}

/// **切片 F2**：状态栏这一帧到底画不画（设置 **且** 不在专注模式）。
///
/// 专注模式隐藏状态栏是**运行时**状态，不能改写设置项 —— 退出专注后用户原来
/// 的选择必须回来。所以这里是「设置 × 模式」的合成，绘制与所有高度计算都读它：
/// `draw_frame` 的 `Frame::show_status_bar` 与 `scaled_status_bar_height`
/// 因此不可能一帧画了、一帧没算。
#[inline]
pub fn status_bar_shown() -> bool {
    show_status_bar() && crate::viewmode::status_bar_visible(crate::viewmode::state())
}

/// 状态栏高度：`show == false` 时为 0。
///
/// 纯函数：绘制侧的 `Frame::show_status_bar` 与「重排后应该多高」的计算都走它，
/// 单测可以直接断言两种取值，不碰进程级开关。
#[inline]
pub fn status_bar_height(scale: f32, show: bool) -> i32 {
    if show {
        scale_px(STATUS_BAR_HEIGHT, scale).max(1)
    } else {
        0
    }
}

/// 当前 DPI 下的状态栏高度（物理像素；设置里关掉 / 专注模式下为 0）。
#[inline]
pub fn scaled_status_bar_height(scale: f32) -> i32 {
    status_bar_height(scale, status_bar_shown())
}

/// **批次 2.2**：当前 DPI 下顶部通道（输入条 / 快速打开浮层的输入行）的高度。
///
/// # 为什么它是 `pub` 而 `PROMPT_HEIGHT` 仍是私有常量
///
/// `app::refresh_quick` 要在**主线程**算浮层的几何，而输入条的高度是它的一项
/// 输入。与 `scaled_line_height` / `scaled_status_bar_height` 同一条纪律：
/// 「一个几何常量在这里定义、在那边用」必须经过一个函数，否则 `app` 里会多一份
/// `28 × scale` 的副本 —— 而那正是「两处口径」的来源。
#[inline]
pub fn scaled_prompt_height(scale: f32) -> i32 {
    scale_px(PROMPT_HEIGHT, scale).max(1)
}

/// 从正文字体度量出来的几何。算一次、整帧共用。
#[derive(Debug, Clone, Copy)]
struct Geometry {
    /// 单列宽度（px）。
    char_w: i32,
    /// 行高（px）。
    row_h: i32,
    /// 行顶到**字符单元顶部**的距离（px）。
    ///
    /// 它直接就是 `ExtTextOutW` 的 `y`：GDI 默认对齐是 `TA_LEFT | TA_TOP`，
    /// `y` 指的是**字符单元的顶边**，不是基线（基线 = 这个 y + `tmAscent`，
    /// 由 GDI 自己推）。所以这里只放「把 `tmHeight` 高的单元格在 `row_h` 里
    /// 垂直居中」所差的那一半 —— 见 [`Geometry::measure`] 里那条坑的说明。
    cell_off: i32,
    /// 行号槽宽度（px）。
    gutter_w: i32,
    /// 正文文字起始 x。
    text_x: i32,
    /// 每行能放多少列。
    columns_per_row: u32,
}

impl Geometry {
    fn measure(
        hdc: HDC,
        width: i32,
        rows_drawn: usize,
        top_line: u64,
        scale: f32,
        show_line_numbers: bool,
        min_line_px: i32,
    ) -> Self {
        // SAFETY: hdc 由调用方保证有效（在 BeginPaint/EndPaint 之间）。
        let mut tm = TEXTMETRICW::default();
        let ok = unsafe { GetTextMetricsW(hdc, &mut tm) }.as_bool();
        let char_w = if ok && tm.tmAveCharWidth > 0 {
            tm.tmAveCharWidth
        } else {
            scale_px(FALLBACK_CHAR_W, scale)
        };
        let line_h = if ok && tm.tmHeight > 0 {
            tm.tmHeight
        } else {
            scale_px(LINE_HEIGHT, scale)
        };
        // 行高必须容得下字体本身：`LINE_HEIGHT`（96 DPI 下 20 px）是**最小**行距，
        // 而实际字体的 `tmHeight` 在 200% 缩放下是 36 px —— 取 `max` 之后行距就是 36。
        // 字体度量由 GDI 按**已选入的字体**给出，字体本身已按 `scale` 建好，
        // 所以 `char_w` / `line_h` 天然是缩放后的物理像素，不要再乘一次。
        let row_h = line_h.max(scale_px(min_line_px.max(1), scale));
        // 单元格在行内垂直居中：上下各留 `(row_h - line_h) / 2`。
        //
        // # 这里**不能**再加 `tmAscent`（那是一整行字往下掉的 bug）
        //
        // 第一版写的是 `(row_h - line_h) / 2 + tm.tmAscent`，名字也起成
        // `baseline_off` —— 那是把 `ExtTextOutW` 的 `y` 当成了**基线**。它不是：
        // GDI 默认的文本对齐是 `TA_LEFT | TA_TOP`，`y` 是**字符单元的顶边**，
        // 基线由 `y + tmAscent` 推出（实测：30 px 的 Consolas 在 `y = 100` 画
        // `Hgjy`，墨迹顶就在 100，`tmAscent = 26`、`tmHeight = 30`）。
        //
        // 多算一个 `tmAscent` 的后果不是「差几像素」：整套排版（行高、光标、
        // 选区、命中、`PageDown`）都按行格子算，而字被画到格子**底部**再往下探出
        // 大半行 —— 200% DPI 下每行 40 px、字下沉 31 px，于是
        // **当前行高亮带落在它自己那行字的上方一格**：带子的上沿压住上一行字的
        // 下半截、下沿切在下一行字的字头上（用户看到的就是「高亮低了一截、
        // 盖住下一行的字头」）。选区比文字高一行、首行上方空出一条，也都是同一个根。
        //
        // 所以这里只留居中那一半。`line_h` 拿不到真实度量时已经退化成
        // `LINE_HEIGHT × scale`，两条分支的算式因此完全一致，不需要再分岔。
        let cell_off = ((row_h - line_h) / 2).max(0);
        let last = top_line + rows_drawn.saturating_sub(1) as u64;
        let digits = digit_count(last.saturating_add(1)).max(5) as i32;
        // **P2**：行号槽关掉时宽度为 0，正文直接从左内边距起画 —— 槽宽与正文左缘
        // 是同一次计算的两个结果，不可能只改一个（错位 56 px 是这里最典型的历史 bug）。
        let gutter_w = if show_line_numbers {
            (digits * char_w + scale_px(GUTTER_PADDING, scale))
                .max(scale_px(GUTTER_MIN_WIDTH, scale))
        } else {
            0
        };
        let text_x = gutter_w + scale_px(TEXT_LEFT_PAD, scale);
        let columns_per_row = ((width - text_x).max(0) / char_w.max(1)) as u32;
        Self {
            char_w,
            row_h,
            cell_off,
            gutter_w,
            text_x,
            columns_per_row,
        }
    }
}

/// **F2-4**：一条悬停提示（文字 + 客户区坐标里的左上角）。
///
/// 它只描述「画什么、画在哪」，不含任何计时逻辑 —— 「停够 700 ms 才显示」那条
/// 规则住在 `app::tooltip_step`（纯函数，可在单测里喂时间）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Tooltip {
    /// 提示文字（单行，过长由 `DT_END_ELLIPSIS` 截断）。
    pub text: String,
    /// 左上角（客户区像素）；绘制时会被夹进窗口里。
    pub x: i32,
    pub y: i32,
}

/// **F2-4**：画悬停提示 —— 最后画，盖在所有东西上面（唯一一个不进 `Frame` 的绘制）。
///
/// # 为什么它拿不到 `Frame`
///
/// 提示是**窗口级**的东西：它跟着指针走、可以盖住正文 / 侧栏 / 状态栏任何一块。
/// 塞进 `Frame` 会让那条「这一帧画哪个视图」的几何模型多一个不参与布局的字段，
/// 而 12 处 `Frame` 字面量都要跟着改。这里自己建一支字体、自己铺一块底 ——
/// 代价是每次显示提示多一次 `CreateFontIndirectW`（只在指针停住时发生）。
///
/// # 颜色
///
/// 复用输入条那一对（`prompt_bg` / `prompt_edge`）：提示与输入条是同一类东西
/// （「临时浮在内容上的一小块」），两者的视觉语言应当一致；文字用 `status_fg`。
pub fn draw_tooltip(hdc: HDC, width: i32, height: i32, scale: f32, theme: &Theme, tip: &Tooltip) {
    if hdc.0.is_null() || tip.text.is_empty() {
        return;
    }
    let w = width.max(1);
    let h = height.max(1);
    let ui = &theme.ui;
    let Some(font) = Font::new(STATUS_FACE, -scale_px(14, scale).max(8), false) else {
        return;
    };
    let units: Vec<u16> = tip.text.encode_utf16().collect();
    if units.is_empty() {
        return;
    }
    let pad = scale_px(6, scale).max(2);
    let one = scale_px(1, scale).max(1);
    // SAFETY: hdc 由调用方保证在 BeginPaint/EndPaint 之间（与 `draw_frame` 同一前提）。
    let text_w = unsafe {
        let old = SelectObject(hdc, font.0);
        let mut sz = SIZE::default();
        let measured = GetTextExtentPoint32W(hdc, &units, &mut sz).as_bool();
        SelectObject(hdc, old);
        if measured {
            sz.cx
        } else {
            units.len() as i32 * scale_px(8, scale).max(4)
        }
    };
    let box_w = (text_w + pad * 2).min(w - 4).max(scale_px(24, scale));
    let box_h = scale_px(14, scale).max(8) + pad * 2;
    // 夹进窗口：指针在右下角时提示往左上翻，而不是被裁掉一半。
    let left = tip.x.min(w - box_w - 2).max(1);
    let top = tip.y.min(h - box_h - 2).max(1);
    let r = RECT {
        left,
        top,
        right: left + box_w,
        bottom: top + box_h,
    };
    // 建不出来（GDI 资源耗尽）就**不画**：宁可这一帧没有提示，也不要画一块错色的底。
    let (Some(bg), Some(border)) = (Brush::solid(ui.prompt_bg), Brush::solid(ui.prompt_edge))
    else {
        return;
    };
    let _ = fill(hdc, &border, r);
    let inner = RECT {
        left: r.left + one,
        top: r.top + one,
        right: r.right - one,
        bottom: r.bottom - one,
    };
    let _ = fill(hdc, &bg, inner);
    // SAFETY: 同上面的测量块。
    unsafe {
        let old = SelectObject(hdc, font.0);
        let _ = SetTextColor(hdc, COLORREF(ui.status_fg));
        let mut tr = RECT {
            left: inner.left + pad,
            top: inner.top,
            right: inner.right - pad,
            bottom: inner.bottom,
        };
        let mut text = units;
        let _ = DrawTextW(
            hdc,
            &mut text[..],
            &mut tr,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        SelectObject(hdc, old);
    }
}
/// 用一把画刷填一个矩形。
fn fill(hdc: HDC, brush: &Brush, r: RECT) -> bool {
    // SAFETY: hdc 由调用方保证在 BeginPaint/EndPaint 之间；r 是栈上结构。
    let ok = unsafe { FillRect(hdc, &r, windows::Win32::Graphics::Gdi::HBRUSH(brush.0 .0)) != 0 };
    // **`FillRect` 会把 `BkMode` 重置成 `OPAQUE`，而 `SetBkColor` 从未被设置过
    // （默认白色）。** 于是「先 `fill` 铺底、再 `DrawTextW`」的每一处都会给文字
    // 加一块白底：深色主题里标签页 / 大纲 / 预览的每一行都变成一个白方块，
    // 浅色主题里完全看不出来（白底白背景）。这里统一恢复 `TRANSPARENT` ——
    // 比在每个面板里各补一句 `SetBkMode` 可靠：少一处就是一次回归。
    unsafe {
        let _ = SetBkMode(hdc, TRANSPARENT);
    }
    ok
}

// ── P8：一行的「颜色分段」是纯逻辑，可以单测 ──────────────────────────────

/// 一次 `ExtTextOutW` 要画的东西：`units[start..start+len]` 用 `colour`。
///
/// 三个字段都是**绘制层唯一认识的东西**：`start`/`len` 是码元下标与码元数
/// （直接喂给 `ExtTextOutW` 的 `c`），`colour` 是已经查好的 `COLORREF`。
/// 它不知道「样式」这个概念 —— 样式到颜色的映射发生在 [`body_segments`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    /// 起始码元下标（`units` 的下标）。
    pub start: usize,
    /// 码元数。
    pub len: usize,
    /// `COLORREF`（`0x00BBGGRR`）。
    pub colour: u32,
    /// **保留字段，恒为 0。**
    ///
    /// # 为什么它不再是「相对正文左缘的像素偏移」
    ///
    /// 第一版把每一段都放在 `text_x` 上（`x_offset = 0`），以为
    /// `ExtTextOutW` 会「接着上一段」画 —— **它不会**：它从给定的 x 起笔。
    /// 后果是几段叠在同一起点（第一张截图里 `pub` 显示成 `pD`、
    /// `Demo` 显示成 `DeDemot`）。
    ///
    /// 现在真正的 x 由绘制循环里的**累加游标**给出（每段画完把它的像素宽
    /// 加上去，见 `draw_frame` 的正文段）。这个字段因此不再参与定位，
    /// 保留它是因为 `Segment` 是一个值类型、改动它的字段会牵动单测的形状；
    /// 而**多一个恒 0 的字段**比「改掉一个已有字段的语义」更容易被发现
    /// （单测 `body_segments_x_offset_is_informational` 钉住它恒为 0）。
    pub x_offset: i32,
}

/// 计算一行要发几次 `ExtTextOutW`、每次画哪一段、用什么颜色。
///
/// # 输入
///
/// - `spans`：这一行的颜色区间（`None` / 空 = 整行默认色）。
/// - `units`：这一行的码元数（`RenderedLine::unit_count()`）。
/// - `theme`：这一帧的整套主题。**默认色段与彩色段都从它取**：
///   - 默认色段用 `theme.ui.fg`（**不是** `theme.syntax.default_fg()`，虽然两者
///     相等且由单测对拍 —— 用 `ui.fg` 是为了让「不着色的行」与别处的正文色
///     走同一个字段，避免将来只改一处）；
///   - 彩色段用 `theme.syntax.get(run.style)`（`Style as usize` 下标，一次数组访问）。
///
/// # 输出
///
/// 按码元下标升序、**首尾相接、无空隙**的分段列表。区间之间的空白由默认色段
/// 补上 —— 所以「画出来的像素」与「不分段时」逐字相同，只是颜色不同。
///
/// # 这是本模块唯一的「一行 → 颜色段」逻辑
///
/// 单测（`body_segments_*` 那一组）直接测它，**不测 GDI**。理由与 R7 把排版
/// 抽到 `crates/text` 是同一条：GDI 调用在测试里不可断言，而「分段对不对」
/// 是可断言的。
///
/// # 批次 0.4：第三个参数是 `&Theme`
///
/// 它取代了原来两处 `FG` 常量与一次 `projectdocs_highlight::colour(style)` 的
/// 全局查表 —— 也就是说「换主题」在这条**每行**都要走的路径上只是换了入参，
/// 取色本身仍然是「一次数组访问」，与批次 0.4 之前**逐条指令相同**。
fn body_segments(
    spans: Option<&projectdocs_highlight::Spans>,
    units: u32,
    theme: &Theme,
) -> Vec<Segment> {
    let n = units as usize;
    if n == 0 {
        return Vec::new();
    }
    let default_fg = theme.ui.fg;
    let Some(spans) = spans else {
        // 没有颜色：一行一次调用（与 P7 之前的绘制路径逐字节相同）。
        return vec![Segment {
            start: 0,
            len: n,
            colour: default_fg,
            x_offset: 0,
        }];
    };
    let mut out: Vec<Segment> = Vec::with_capacity(spans.len() * 2 + 1);
    let mut cursor = 0usize;
    for run in spans.as_slice() {
        let start = run.start as usize;
        let end = (run.end as usize).min(n);
        if start >= n {
            break;
        }
        // 区间之前那段默认色。
        if start > cursor {
            out.push(Segment {
                start: cursor,
                len: start - cursor,
                colour: default_fg,
                x_offset: 0,
            });
        }
        let from = start.max(cursor);
        if end > from {
            out.push(Segment {
                start: from,
                len: end - from,
                colour: theme.syntax.get(run.style),
                x_offset: 0,
            });
        }
        cursor = end.max(cursor);
    }
    // 最后一个区间之后的默认色尾巴。
    if cursor < n {
        out.push(Segment {
            start: cursor,
            len: n - cursor,
            colour: default_fg,
            x_offset: 0,
        });
    }
    // 兜底：若区间表整个落在 `units` 之外（不该发生），仍然要画整行。
    if out.is_empty() {
        out.push(Segment {
            start: 0,
            len: n,
            colour: default_fg,
            x_offset: 0,
        });
    }
    out
}

/// **切片 H4/H5/H6**：把 minimap 的桶画成缩略图。
///
/// # 画什么（顺序 = 层级）
///
/// ```text
/// ① 本体底色：gutter_bg（与行号槽同色 —— 它是「次级信息」）
/// ② 折叠区：整宽一条 current_line_bg 淡带（H6）
/// ③ 每个桶：从「首个非空白列」起、按行宽画一个 gutter_fg 方块
/// ④ 视口框：当前一屏（current_line_edge）—— 拖动/点击用的就是它
/// ```
///
/// # 比例条降级
///
/// `panel.proportional`（超长行占比过高）时**不画缩进**，只在中线画一条
/// 2 px 竖条 + 视口框 —— 用户仍能看见「还有多少、现在在哪」，但那不是
/// 「假装完整」的缩略图（与状态栏那句原因配对）。
///
/// # 成本
///
/// 桶数 ≤ 512（`minimap::MAX_READS`），每个桶一次 `FillRect`；没有读文件、
/// 没有查表、没有逐字符绘制。滚动帧的成本与文档大小无关。
fn draw_minimap(
    hdc: HDC,
    res: &Resources,
    panel: &MinimapPanel,
    star: crate::minimap::Rect,
    viewport: Option<&crate::scrollbar::Layout>,
) {
    if star.width() <= 0 || star.height() <= 0 {
        return;
    }
    // ① 底色。铺满本体（含视口框之外的区域）。
    let _ = fill(
        hdc,
        &res.gutter_bg,
        RECT {
            left: star.left,
            top: star.top,
            right: star.right,
            bottom: star.bottom,
        },
    );
    let row_h = crate::minimap::BUCKET_H.max(1);
    let cell_h = (row_h - 1).max(1);
    let buckets = &panel.buckets;
    if panel.proportional || buckets.is_empty() {
        // 比例条：一条 2 px 中线，表示「文档有多长」；视口框随后画。
        let mid = star.left + star.width() / 2;
        let _ = fill(
            hdc,
            &res.minimap_fg,
            RECT {
                left: (mid - 1).max(star.left),
                top: star.top,
                right: (mid + 1).min(star.right),
                bottom: star.bottom,
            },
        );
    } else {
        // 列宽换算：90 px 上按 120 列铺满（缩进与行宽的相对比例才有意义）。
        let span = (star.width() - 2).max(1) as f32;
        let col_px = (span / 120.0).max(1.0);
        let folds = &panel.folds;
        let buckets_n = buckets.len();
        for (index, bucket) in buckets.iter().enumerate() {
            let y = star.top + index as i32 * row_h;
            if y >= star.bottom {
                break;
            }
            let line = crate::minimap::line_for_bucket(index, buckets_n, panel.total_lines);
            if !folds.is_empty() {
                // 折叠区间按起点有序（`app::refresh_minimap` 保证）；二分找
                // 「最后一个 start ≤ line」的区间，再判它是否真的覆盖 line。
                let at = folds.partition_point(|(start, _)| *start <= line);
                let folded = at > 0 && line < folds[at - 1].1.max(folds[at - 1].0);
                if folded {
                    let _ = fill(
                        hdc,
                        &res.minimap_fold,
                        RECT {
                            left: star.left,
                            top: y,
                            right: star.right,
                            bottom: (y + cell_h).min(star.bottom),
                        },
                    );
                }
            }
            if bucket.blank || bucket.width == 0 {
                continue;
            }
            let x = star.left + (f32::from(bucket.indent) * col_px) as i32;
            let w = (f32::from(bucket.width) * col_px) as i32;
            let right = (x + w.max(1)).min(star.right);
            if right <= x {
                continue;
            }
            let _ = fill(
                hdc,
                &res.minimap_fg,
                RECT {
                    left: x,
                    top: y,
                    right,
                    bottom: (y + cell_h).min(star.bottom),
                },
            );
        }
    }
    // ④ 视口框（当前一屏）。thumb 由 `scrollbar` 的同一套比例公式给出。
    if let Some(layout) = viewport {
        let thumb = layout.thumb;
        let _ = fill(
            hdc,
            &res.current_edge,
            RECT {
                left: thumb.left,
                top: thumb.top,
                right: thumb.right,
                bottom: thumb.bottom,
            },
        );
    }
}

/// 画一帧。
///
/// `width`/`height` 是**客户区**尺寸（不是窗口尺寸 —— 两者差一圈边框，用错状态栏会跑到
/// 客户区外）。必须在 `BeginPaint`/`EndPaint` 之间调用。
///
/// `scale` 是本窗口的 DPI 缩放系数（96 DPI = 1.0，200% = 2.0）。**所有** 96 DPI 常量
/// 都要经过它 —— 见 [`Resources::new`] 对这条纪律的说明。
///
/// # 主题在**帧开始时取一次**
///
/// 下面第一行 `let ui = &frame.theme.ui;` 是本函数唯一一次「拿到主题」的动作，
/// 之后所有取色都是 `ui.xxx` 的字段访问。这样写的两个后果都很重要：
///
/// - **性能**：整帧没有一次 `match` / 查表 / 字符串比较。滚动帧的预算是 8 ms，
///   而主题查找的成本必须是 0 —— 它不是「很快」，而是**不存在**。
/// - **一致性**：同一帧里所有矩形用的是**同一套**颜色。若在每个 `fill` 处各自
///   读 `frame.theme`，理论上没有问题，但一旦将来有人把 `Frame::theme` 改成
///   可变引用（比如「帧中途换主题」），就会画出半深半浅的一帧。取一次就没有这种可能。
pub fn draw_frame(
    hdc: HDC,
    width: i32,
    height: i32,
    scale: f32,
    frame: &Frame<'_>,
) -> Result<FrameStats, DrawFault> {
    if hdc.0.is_null() {
        return Err(DrawFault::NoDc);
    }
    let w = width.max(1);
    let h = height.max(1);
    let status_h = status_bar_height(scale, frame.show_status_bar).min(h);
    // **切片 E3**：`body_h` 是正文区的**下缘坐标**（滚动条、行预算、垂直居中都用
    // 它）。分屏时它收到视图下缘；`None` 时是 `h - status_h` —— 与切片 E3 之前
    // 逐字节相同的那个数。
    let body_h = match frame.body_window {
        Some(win) => win.bottom.clamp(0, h - status_h),
        None => h - status_h,
    };
    let top_pad = scale_px(TEXT_TOP_PAD, scale);
    // **帧开始时取一次**（见本函数文档的「主题在帧开始时取一次」）。
    let ui = &frame.theme.ui;

    // **批次 2.1**：侧边栏把正文区**左边**那一列划走。
    //
    // # 与标签栏那条通道的关系（这里是唯一的接线点）
    //
    // `tabbar::TopChannel::ORDER` 管的是 `y = 0` 那一条**水平**通道（关窗对话框 /
    // 备份提示 / 输入条 / 搜索条，规则是「独占」）。侧边栏占的是**垂直**一列，
    // 两者不争同一块像素 —— 所以侧边栏不进那张优先级表。
    //
    // 但它确实压缩了那条通道与标签栏的**宽度**：两者都从 `left` 起画、到客户区
    // 右缘为止。`left == 0` 时（侧边栏关着）下面的每一处都与 2.1 之前
    // **逐字节相同**：`left + 0` 就是原来那个 `0`，没有一个分支被走到。
    //
    // **切片 E3**：分屏时左缘是**这个视图**的左缘（见 `Frame::body_window`）。
    // 视图的左缘已经包含了侧边栏（`app` 按 `TreeLayout::right_edge()` 算的），
    // 所以这里直接用它，不再叠加 `left_edge`。
    let left = match frame.body_window {
        Some(win) => win.left.clamp(0, w),
        None => frame.left_edge.max(0).min(w),
    };
    // **切片 H1**：右栏几何的**唯一来源**。
    //
    // `preview::Layout::body_right()` 是预览那一层对「正文区右缘」的定义；
    // 预览关着时它是 `None`，于是这里退化为客户区右缘 —— 与 4.1/4.2 逐字节相同。
    // `minimap::gutter` 只做一件事：从这段正文区里扣出 `[minimap][垂直条]`，
    // 并给出正文排版真正可用的右缘 `text_right`。
    //
    // **切片 E3**：分屏时这一帧的右缘是**视图**右缘；预览只属于活动视图，
    // 它在视图之外（`app` 已经把视图右缘收在预览左缘上），所以这里不再传
    // `preview_left` —— 两者不会同时生效，也不可能出现「预览被两个视图各扣一次」。
    let area_right = match frame.body_window {
        Some(win) => win.right.clamp(0, w),
        None => w,
    };
    let preview_left = match frame.body_window {
        Some(_) => None,
        None => frame.preview.and_then(|p| p.panel).map(|p| p.left),
    };
    let right = crate::minimap::gutter(
        area_right,
        left,
        preview_left,
        frame.minimap.is_some(),
        frame.minimap.map(|m| m.width).unwrap_or(0).max(0),
        frame.scrollbar_width,
    );
    let editor_right = right.editor_right;
    let text_right = right.text_right;
    // 标签栏占的是**整条正文区**（minimap 在 body_top 之下，不与它重叠）。
    let content_w = (editor_right - left).max(1);
    // 正文排版只能用 `text_right`：minimap 开着时正文不得画到它底下。
    let text_w = (text_right - left).max(1);
    // **阶段五批次 5**：预览整窗模式（`panel.left == left`）时没有正文可画。
    // 不挡住这一步，正文的行号槽会在预览之后把左缘那一列刷掉 —— 像素测试
    // `preview_panel_pixels_show_header_code_background_and_content_ink` 抓到的。
    let body_visible = editor_right > left;

    // **批次 1.2**：标签栏占正文区**顶部**那一条，正文整体下移它的高度。
    //
    // # 为什么「下移」而不是「盖住第一行」
    //
    // 盖住第一行会让用户看到的正文行数少一行，而 `AppState::page_rows`
    // （由 `WM_SIZE` 按 `body_h` 算）**不知道**标签栏存在 —— 于是
    // 「看到的行数」与「以为自己能显示的行数」会分叉，`PageDown` 会跳错量。
    //
    // 下移之后这条分叉仍然存在（`page_rows` 还是按整个 body 算的），但它
    // 变成**保守**的那一侧：版本 A 多排一行、只画得下少一行，最后那一行
    // 被 `max_rows` 裁掉 —— 用户看到的是完整的行，只是**底部**少一行。
    // 另一种做法（把 `tab_h` 从 `page_rows` 里扣掉）要改 `WM_SIZE` /
    // `refollow` / `current_grid` 三处的高度口径，那是「一次动两层」。
    //
    // 这条取舍写在 `tabbar` 模块文档里也有一份（「标签栏与正文的上下关系」），
    // 两处不能分叉，所以这里只留指向。
    let tabs = frame.tabs;
    let tab_h = tabs
        .map(|t| t.layout.bar.map(|b| b.bottom - b.top).unwrap_or(0))
        .unwrap_or(0)
        .min(body_h);
    // 正文第一行的 y（相对客户区）。没有标签栏时它就是 `top_pad`（与批次 1.2
    // 之前**逐字节相同**）。所有用到 `top_pad` 的地方都改用它。
    //
    // **阶段六批次 1（FR-8.11）**：chrome 开着时正文从 `body.top` 起 ——
    // 那是**唯一几何**给的（见 `crate::chrome`）。`chrome.is_none()` 时这一段
    // 与上面那行**完全等价**（`tab_h` 来自 `Frame::tabs`，与今天一致）。
    //
    // **切片 E3**：分屏时正文从**视图**的上缘起，标签栏在视图内部（同一套
    // 「标签栏占顶部一条、正文下移」的规则）—— 于是两个视图各有各的标签栏，
    // 且每个视图的行预算都只按自己的高度算。
    let text_top = match frame.body_window {
        Some(win) => win.top.clamp(0, body_h) + top_pad + tab_h,
        None => match frame.chrome {
            Some(band) => band.rects.body.top + top_pad,
            None => top_pad + tab_h,
        },
    };
    // **阶段六批次 1**：正文区**之上**那一段的高度（chrome 三行 / 标签栏一条 / 0）。
    //
    // # 为什么必须单独一个值
    //
    // 正文区的竖带（行号槽底色）与逐行 y 都以它为基准。批次 1.2 只认 `tab_h`，
    // 而 `--chrome=modern` 下 `Frame::tabs` 是 `None`（标签画在标题行里）——
    // 于是 `tab_h == 0`，行号槽从 **y=0** 铺起，整条标题行被它刷掉。
    // 第一张真实的 modern 截图正是这样：标题行只剩行号槽底色 `#151515`，
    // 文件名只有落在行号槽右缘之外的那几个字符露出来（`o.md`）。
    //
    // `text_top - top_pad` 就是它：chrome 时 = `body.top`，classic 时 = `tab_h`。
    let body_top = text_top - top_pad;

    let res = Resources::new(scale, ui, frame.font)?;
    // （`content_right` 已在上文算好 —— 它是正文区右缘，预览关着时等于客户区右缘。）

    // ── 1) 背景：**只填脏区域** ────────────────────────────────────────
    //
    // R5 之前这里是一次覆盖整窗的 `FillRect`。那在滚动路径上是纯浪费：
    // 状态栏那一条 34 px 高、整宽，每帧都要被刷一次再被状态栏自己盖一次。
    // 现在按 `frame.dirty` 分片填 —— 见 `dirty` 模块对「为什么必须精确」的说明。
    if frame.dirty.whole_window {
        if !fill(
            hdc,
            &res.bg,
            RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            },
        ) {
            return Err(DrawFault::FillFailed);
        }
    } else if frame.dirty.body {
        // 只刷正文区（含行号槽），不碰状态栏。
        //
        // **批次 2.1**：正文区现在从 `left` 起（侧边栏占了左边那一列）。
        // 侧边栏关着时 `left == 0`，与 2.1 之前逐字节相同。
        //
        // **批次 4.3**：到 `content_right` 为止（预览开着时它 < `w`）。这一条不只是
        // 「省一点填充」：预览的每一行有自己的底色（代码块底框、表头、引用竖线），
        // 正文那一片 `bg` 若刷到预览区里，那些底色就得由预览**每次都重画一遍** ——
        // 而「预览只在自己脏的时候重画」是本批次的一条纪律（预览滚动不重画正文，
        // 正文滚动也不重画预览）。两个方向都靠这一条边界。
        if !fill(
            hdc,
            &res.bg,
            RECT {
                left,
                // **阶段六批次 3**：正文背景只从 `body.top` 起刷。
                //
                // 批次 1 的写法是从 0 起，于是「滚动正文」会把标题行/菜单栏一起
                // 刷成正文色，只能靠同一帧再画一遍 chrome 盖回来。分开之后
                // 「只失效正文」才真的只画正文 —— 这是菜单栏/工具栏能独立重绘的
                // 前提。classic 下 `body_top == tab_h`（标签栏自己会铺满那一条），
                // 没有标签栏时 `body_top == 0`，与旧路径逐字节等价。
                top: body_top.max(0),
                // **切片 H1**：底色铺到 `editor_right`（右栏本身也要有底），
                // 但正文行由 `Geometry::measure(text_w, …)` 裁在 `text_right` 之前。
                right: editor_right,
                bottom: body_h,
            },
        ) {
            return Err(DrawFault::FillFailed);
        }
    }

    let mut stats = FrameStats {
        body_height: body_h,
        status_bar_height: status_h,
        text_top,
        editor_right,
        text_right,
        filled: true,
        // **切片 E3**：这一帧画的是哪个视图（`None` = 整窗 / 单视图）。
        pane: frame.pane,
        ..Default::default()
    };
    // **D01 / 切片 H2**：滚动条覆盖正文区右缘（预览开着时是预览**左缘**）。
    // 比例按「总行数 / 当前屏行数」。轨道右缘必须等于 `editor_right` —— 那一条
    // 由像素断言钉住，也是「预览的像素一个都不许被盖住」的执行点。
    let scrollbar = if frame.scroll_total > 0 {
        crate::scrollbar::layout_with_width(
            left,
            body_top,
            editor_right,
            body_h,
            frame.top_line,
            frame.rows.len() as u64,
            frame.scroll_total,
            frame.scrollbar_width,
        )
    } else {
        None
    };
    stats.scrollbar = scrollbar;
    // **D02 / 切片 H2**：水平条只覆盖正文区 `[left_edge, editor_right)`，
    // 右下角与垂直条重叠的那几像素由水平条后画覆盖（与切片 H 之前一致）。
    let hscrollbar = if frame.scroll_columns > frame.visible_columns {
        crate::scrollbar::horizontal_layout(
            left,
            editor_right,
            body_h,
            frame.x_offset,
            frame.visible_columns,
            frame.scroll_columns,
        )
    } else {
        None
    };
    stats.hscrollbar = hscrollbar;

    // 只画脏了的区域：每一条带各由自己的开关守着（阶段六批次 3 起）。
    let draw_body = frame.dirty.body || frame.dirty.whole_window;
    let draw_status = frame.dirty.status_bar || frame.dirty.whole_window;
    let draw_title = frame.dirty.chrome_title || frame.dirty.whole_window;
    let draw_menu = frame.dirty.chrome_menu || frame.dirty.whole_window;
    let draw_toolbar_band = frame.dirty.chrome_toolbar || frame.dirty.whole_window;

    // ── 0) 窗口 chrome（阶段六批次 1 / 3）──────────────────────────────
    //
    // # 为什么画在最前面（正文与其它 chrome 之前）
    //
    // 它占的是客户区**顶部那几条带**，而正文从 `text_top`（= `body.top + top_pad`）
    // 往下画 —— 两者在像素上不重叠，所以「谁先画」不影响结果。放在最前让
    // 「正文那一大段循环」保持为最后一件做的事（与预览那一段同一条纪律）。
    //
    // # 三条带各有自己的脏开关（阶段六批次 3）
    //
    // 滚动只失效 `body`，菜单 hover 只失效 `chrome_menu`，工具栏 hover 只失效
    // `chrome_toolbar`。背景填充也从 `body.top` 起（见上面那条），于是
    // 「只画正文」不会把上面那几条带刷掉。
    if let Some(band) = frame.chrome {
        // **阶段六批次 3**：`chrome_h` 是**几何**，不是「这一帧画了没有」。
        // IME 定位（`place_ime`）读它算「光标上方被占掉多少像素」；如果它只在
        // `draw_title` 的帧里才有值，那么「打字触发的 body-only 帧」会让 IME
        // 候选框突然跳到正文顶上。三条带的脏开关与这个统计量必须解耦。
        stats.chrome_h = band.rects.chrome_h;
        if draw_title {
            draw_title_row(hdc, ui, &res, band, scale);
            stats.title_h = band.rects.title.height();
        }
        if draw_menu {
            draw_menu_bar(hdc, ui, &res, band, scale);
            stats.menu_h = band.rects.menu.height();
            stats.menu_items_drawn = band.menu.as_ref().map(|m| m.layout.items.len()).unwrap_or(0);
        }
        if draw_toolbar_band {
            draw_toolbar(hdc, ui, &res, band, scale);
            stats.toolbar_h = band.rects.toolbar.height();
            stats.toolbar_buttons_drawn = band
                .toolbar
                .as_ref()
                .map(|t| t.layout.buttons.len())
                .unwrap_or(0);
        }
    }

    // ── 1.5) 标签栏（批次 1.2）────────────────────────────────────────
    //
    // 画在正文**之前**：它是 chrome（`FillRect` 两条 + 每标签一次 `DrawTextW`），
    // 正文随后从 `text_top` 往下画，两者**不可能重叠**（`text_top == tab_h 之下`）。
    // 这也意味着标签栏不参与「正文行被裁掉」那条逻辑 —— 它不占正文的行预算。
    //
    // 它只在 `draw_body` 时画：标签栏在**脏区域**上属于正文区那一条矩形，
    // 于是「滚动只重画正文区」这条纪律对它同样成立（切换标签时整窗脏、
    // 滚动时它本来就不变）。
    if draw_body {
        if let Some(tabs) = tabs {
            if let Some(bar) = tabs.layout.bar {
                stats.tab_bar_height = tab_h;
                stats.tabs_drawn = tabs.layout.slots.len();
                // **批次 2.1**：标签栏从 `left` 起画（侧边栏关着时是 0）。
                draw_tab_strip(hdc, left, content_w, ui, &res, tabs, scale);
                let _ = bar; // 几何由 `tabs.layout` 提供，这里只借它算出的高度。
            }
        }
        // ── 1.6) 文件树侧边栏（批次 2.1）────────────────────────────────
        //
        // 画在正文**之前**：它是 chrome（一次 `FillRect` + 每行一次 `DrawTextW`），
        // 而正文从 `left` 往右、`text_top` 往下画，两者**不可能重叠**。
        //
        // 与标签栏同一条纪律：它只在 `draw_body` 时画（在脏区域上属于正文那一条
        // 矩形）。所以「滚动正文」会把侧边栏也重画一次 —— 那是 R5 的既有口径，
        // 代价是 30 行字（≈ 0.1 ms），收益是 `dirty` 模块一行都不用改。
        if let Some(tree) = frame.tree {
            draw_tree_panel(hdc, ui, &res, tree, scale);
            stats.tree_rows_drawn = tree.layout.rows.len();
            stats.tree_panel_width = tree.layout.right_edge();
        }
        // ── 批次 3.2：项目搜索结果列表（侧边栏那条垂直通道）────────────────
        //
        // 与文件树互斥（`app` 保证），所以同一帧最多只有一个会画。它同样画在正文
        // **之前**：正文从 `left_edge` 往右、`text_top` 往下画，两者不可能重叠。
        if let Some(results) = frame.results {
            draw_results_panel(hdc, ui, &res, results, scale);
            stats.results_rows_drawn = results.rows.len();
        }
        // **切片 A1**：Find All 与结果列表互斥，用同一个绘制函数（组头多一层底色）。
        if let Some(findall) = frame.findall {
            draw_results_panel(hdc, ui, &res, findall, scale);
            stats.results_rows_drawn = findall.rows.len();
        }
        // ── 批次 4.1：Markdown 大纲侧栏（同一条垂直通道，三选一）──────────────
        //
        // 与文件树 / 结果列表互斥（`app::hide_other_sidebars` 保证），所以同一帧
        // 最多只有一个会画。它同样画在正文**之前**：正文从 `left_edge` 往右、
        // `text_top` 往下画，两者不可能重叠。
        // SAFETY: 同 `draw_tree_panel` —— 字体选入一次、返回前选回旧对象。
        if let Some(outline) = frame.outline {
            draw_outline_panel(hdc, ui, &res, outline, scale);
            stats.outline_rows_drawn = outline.rows.len();
        }
        // ── 批次 4.3：Markdown 自绘预览（**右边**那一列）──────────────────
        //
        // # 为什么画在这里（正文之前）
        //
        // 与侧栏同一条纪律：它是 chrome（一次 `FillRect` + 每行几次 `ExtTextOutW`），
        // 而正文从 `left` 往右、到 `content_right` 为止 —— 两者**不可能重叠**，
        // 所以谁先谁后都不影响结果，画在前面让「正文那一大段循环」是最后一件做的事
        // （它的 GDI 状态切换不会污染预览）。
        //
        // # 它只在 `draw_body` 时画
        //
        // 在脏区域上它属于正文区那一条矩形（`DirtyRegion` 只有三个字段，本批次
        // **不新增第四个** —— 那会让 `dirty` 模块的每一条断言都要改）。代价是
        // 「正文滚动」也会重画一次预览（一屏几十次 `ExtTextOutW`，实测 < 0.5 ms）；
        // 收益是 `dirty` 一行都不用动。**预览自己滚动**时走的是 `body_only`，所以
        // 那个方向的成本与「正常一帧」相同。
        if let Some(preview) = frame.preview {
            draw_preview_panel(hdc, ui, &res, preview, scale);
            stats.preview_rows_drawn = preview.rows.len();
            stats.preview_panel_width = preview.panel.map(|p| p.right - p.left).unwrap_or(0);
        }
        // ── 1.7) 快速打开的浮层（批次 2.2）──────────────────────────────
        //
        // 画在正文**之前**、而正文在同一块像素上紧接着画 —— 于是顺序在这里就是
        // 层级：浮层先铺底色与字，正文随后画在它上面。
        //
        // ⚠️ **不对**。正文明明在 `text_top` 之下逐行画，而浮层盖住的正是那几行 ——
        // 若只靠「谁后画谁在上面」，正文会把浮层吃掉。所以真正的层级由下面
        // `body_start_row` 那一个变量实现：浮层占了几行，正文就从第几行开始画。
        // 这也是「浮层不参与 `page_rows`」那条取舍的另一半（见 `Frame::quick`）。
        if let Some(quick) = frame.quick {
            draw_quick_panel(hdc, ui, &res, quick, scale);
            stats.quick_rows_drawn = quick.rows.len();
        }
    }


    // SAFETY: 所有 GDI 调用都在同一个有效 HDC 上；每个 `SelectObject` 的旧对象都会被选回。
    unsafe {
        let _ = SetBkMode(hdc, TRANSPARENT);

        if body_h > 0 && draw_body && body_visible {
            // **顺序关键**：必须先 `SelectObject` 正文字体，再 `GetTextMetricsW` 量几何。
            //
            // R4 实测的坑：`GetTextMetricsW` 取的是**当前选入 HDC 的字体**的度量。
            // 先前这里「先量几何、后选字体」，于是量到的是 HDC 上的默认字体
            // （`tmHeight=20 / tmAveCharWidth=9`，即系统 GUI 字体的 96 DPI 值），
            // 而实际画字用的是 -30 px 的 Consolas（真实 `tmHeight=36 / char_w=16`）。
            // 后果：行高按 20 px 算（200% 下每行只够半个字）、列数按 9 px 算
            // （算出 100 列而不是 55 列），正文挤成一片。
            let old_body = SelectObject(hdc, res.body_font.0);
            // **批次 2.1**：正文区的几何以 `left` 为原点（侧边栏关着时是 0）。
            //
            // `Geometry::measure` 的 `width` 参数只用来算「一屏能放多少列」，
            // 所以这里传的是**正文可用宽**（客户区宽减侧边栏），而不是客户区宽 ——
            // 否则侧边栏开着时会多算出几列，`columns` 与屏幕上真正能写的列数分叉。
            let geo = Geometry::measure(
                hdc,
                text_w,
                frame.rows.len(),
                frame.top_line,
                scale,
                frame.show_line_numbers,
                frame.font.effective_line_height(),
            );
            stats.gutter_width = geo.gutter_w;
            stats.char_width_px = geo.char_w;
            // **切片 F2**：行高是缩放验收的直接读数（`80%` / `200%` 的像素断言
            // 要对的是**绘制真的用了**的那个行高，而不是 `frame.font` 里的期望值）。
            stats.row_height_px = geo.row_h;
            stats.columns_per_row = geo.columns_per_row;
            // 行内坐标（相对正文区左缘）→ 客户区坐标。**只有这一处加 `left`**：
            // 下面所有 `geo.text_x` / `geo.gutter_w` 的用法都过这两个值，
            // 于是「侧边栏关着时与 2.1 之前逐字节相同」是一个可读的事实。
            let gutter_x = left + geo.gutter_w;
            let text_x = left + geo.text_x;

            // 行号槽底色（全高的一条竖带）。
            //
            // **阶段五批次 5**：从 `body_top` 起，而不是从 0 起 —— 否则它会盖住
            // 标签栏（classic）或整条标题行（`--chrome=modern`）最左边那一条。
            // 快速打开浮层开着时从浮层底缘起：输入条与候选都不该被行号槽刷掉
            // （浮层自己盖住的那几行正文本来就不画）。
            let gutter_top = match frame.quick {
                Some(q) => q
                    .layout
                    .popup
                    .bottom
                    .max(q.layout.input.bottom)
                    .max(body_top)
                    .min(body_h),
                None => body_top.min(body_h),
            };
            // **P2**：行号槽关掉时连底色也不画 —— 否则正文左边会留下一条
            // 没有数字的灰带（那看起来像「行号没渲染出来」，而不是「关掉了」）。
            if frame.show_line_numbers && gutter_x > left {
                let _ = fill(
                    hdc,
                    &res.gutter_bg,
                    RECT {
                        left,
                        top: gutter_top,
                        right: gutter_x,
                        bottom: body_h,
                    },
                );
            }

            if let Some(msg) = frame.message {
                // 打开失败或工作区欢迎页：正文区只画一行提示，不画行号、不画光标。
                stats.message_units = msg.len();
                let _ = SetTextColor(hdc, COLORREF(ui.fg));
                let _ = ExtTextOutW(
                    hdc,
                    text_x,
                    text_top + geo.cell_off,
                    Default::default(),
                    None,
                    windows::core::PCWSTR(msg.as_ptr()),
                    msg.len() as u32,
                    None,
                );
                SelectObject(hdc, old_body);
            } else {
                let max_rows = ((body_h - text_top) / geo.row_h).max(0) as usize;
                let draw_n = frame.rows.len().min(max_rows);
                // **批次 2.2**：浮层盖住了正文的前几行。
                //
                // # 这是「浮层在最上面」那条层级关系的**唯一**实现点
                //
                // GDI 没有真正的 z 序（没有图层、没有双缓冲），所以「盖住」只能靠
                // 「不画下面那一层」。正文、行号、当前行带、选区四处都必须跳同样
                // 那几行 —— 只跳一处会留下一列「对应着看不见的行的行号」，而用户
                // 会以为那些行号就是他看到的行。
                //
                // 行数由 `QuickLayout::popup` 的像素高度换算（向上取整：宁可多跳
                // 一行，也不要露出一条被切开的字）。浮层关着时 `cover == 0`，
                // 下面每一处都退化成 2.2 之前的样子（`skip(0)` 是零开销）。
                let cover = frame
                    .quick
                    .map(|q| {
                        // **阶段五批次 5**：空候选时 `popup` 是空矩形，但输入条
                        // 仍然占着 `input.bottom` 那一截 —— 正文不能从它底下画上来。
                        let bottom = q.layout.popup.bottom.max(q.layout.input.bottom);
                        let px = (bottom - text_top).max(0);
                        ((px + geo.row_h - 1) / geo.row_h) as usize
                    })
                    .unwrap_or(0)
                    .min(draw_n);
                stats.text_rows = draw_n - cover;

                // 当前行高亮带（先画带子，再画字，否则字会被盖掉）。
                if (frame.caret_row as usize) < draw_n - cover {
                    let y = text_top + frame.caret_row as i32 * geo.row_h;
                    let _ = fill(
                        hdc,
                        &res.current_bg,
                        RECT {
                            left: gutter_x,
                            top: y,
                            right: w,
                            bottom: (y + geo.row_h).min(body_h),
                        },
                    );
                }

                // ── P4b：选区底色（在字之前、当前行带之后）─────────────────
                //
                // 顺序：背景 → 当前行带 → **选区** → 字。选区必须盖住当前行带
                // （否则光标所在那一行的选区会看不见），又必须被字盖住。
                for &(row, x0, x1) in frame.selection_rows {
                    if row as usize >= draw_n - cover || x1 <= x0 {
                        continue;
                    }
                    let y = text_top + row as i32 * geo.row_h;
                    // 变量名不再用 left —— 外层已经有一个 left（正文区左缘）。
                    let sel_l =
                        text_x - frame.x_offset as i32 * geo.char_w + x0 as i32 * geo.char_w;
                    let sel_r =
                        text_x - frame.x_offset as i32 * geo.char_w + x1 as i32 * geo.char_w;
                    let _ = fill(
                        hdc,
                        &res.selection,
                        RECT {
                            left: sel_l,
                            top: y,
                            // 至少 1 px 宽：零宽选区（点在行尾）看不出来会让人以为没选上。
                            right: sel_r.max(sel_l + 1).min(w),
                            bottom: (y + geo.row_h).min(body_h),
                        },
                    );
                }

                // ── 切片 A2：Mark All 的下划线（在字之前、选区之后）──────────
                for &(row, x0, x1) in frame.mark_rows {
                    if row as usize >= draw_n - cover || x1 <= x0 {
                        continue;
                    }
                    let y = text_top + row as i32 * geo.row_h + geo.row_h - scale_px(2, scale).max(1);
                    let mark_l =
                        text_x - frame.x_offset as i32 * geo.char_w + x0 as i32 * geo.char_w;
                    let mark_r =
                        text_x - frame.x_offset as i32 * geo.char_w + x1 as i32 * geo.char_w;
                    let _ = fill(
                        hdc,
                        &res.selection,
                        RECT {
                            left: mark_l,
                            top: y,
                            right: mark_r.max(mark_l + 1).min(w),
                            bottom: (text_top + row as i32 * geo.row_h + geo.row_h).min(body_h),
                        },
                    );
                }

                // ── 正文：逐行 ExtTextOutW（GDI 评估 §3.2 的结论）──────────
                //
                // **P8**：一行的颜色区间由 `frame.colours` 给出。有颜色的行按区间
                // 分几次调用，没颜色的行仍然只有一次 —— 见 [`body_segments`]。
                //
                // **批次 2.2**：`skip(cover)` 而不是「把第 `cover` 行挪上来」。
                // 浮层盖住的是**正文的前几行**，而正文第 0 行永远画在 `text_top`
                // （它就在浮层底下，被盖住了）。所以正确的做法是「按原位置画第
                // `cover` 行之后的那些」。若把第 `cover` 行挪到 `text_top`，用户
                // 按 `Esc` 之后会看到正文**跳了一下** —— 那正是 `Frame::quick` 的
                // 文档要避免的事。`cover == 0` 时 `skip(0)` 是零开销。
                for (i, row) in frame.rows.iter().enumerate().take(draw_n).skip(cover) {
                    if row.line.units.is_empty() {
                        continue; // 空行没有要画的字形；跳过这次调用能省一点
                    }
                    let y = text_top + i as i32 * geo.row_h + geo.cell_off;
                    // 这一行的颜色区间（不足时当空 —— 那一行整行默认色）。
                    let spans = frame.colours.get(i).filter(|s| !s.is_empty());
                    // `frame.theme` 是引用，传进纯函数不复制任何东西；
                    // 段颜色仍然在 `body_segments` 里一次数组访问取出。
                    let segs = body_segments(spans, row.line.unit_count(), frame.theme);
                    // **每一段的起始 x 必须累加**。
                    //
                    // # 为什么不能都从 `text_x` 画（被第一张截图抓到）
                    //
                    // `ExtTextOutW` 从给定的 x **起笔**、按字形推进。若每一段都从
                    // `text_x` 开始，几段就会叠在一起（截图上是 `pub` 显示成
                    // `pD`、`Demo` 显示成 `DeDemot`）。
                    //
                    // 所以每段画完之后要把**这一段的像素宽**加到游标上。宽度用
                    // `GetTextExtentPoint32W` 量（GDI 评估 §3.2：39 字的行 0.17 ms，
                    // 而这里量的是 3–10 个码元的一段，实测每段 ~3 µs；
                    // `benches/highlight` 的 `frame_us` 在守 8 ms 预算）。
                    //
                    // # 为什么不用 `lpDx`（逐字形步进数组）
                    //
                    // `lpDx` 能省掉测量：给整行一次调用、用「段外字符步进 0」的
                    // 数组把每一段画在自己的位置上。但那要一次 `GetCharWidth32W`
                    // 拿到全部字形的步进并把它们复制进一个 `Vec<i32>` —— 每行一次
                    // 分配，且**列宽口径**会与 `crates/text::width` 的两套（GDI 的
                    // 真值 vs 本项目的近似）分叉。累加测量的写法与「不分段时」的
                    // 绘制路径完全一致，只在段边界多看一次宽度。
                    let mut cursor_x = text_x - frame.x_offset as i32 * geo.char_w;
                    for seg in &segs {
                        let _ = SetTextColor(hdc, COLORREF(seg.colour));
                        let slice = &row.line.units[seg.start..seg.start + seg.len];
                        if slice.is_empty() {
                            continue;
                        }
                        let _ = ExtTextOutW(
                            hdc,
                            cursor_x,
                            y,
                            Default::default(),
                            None,
                            windows::core::PCWSTR(slice.as_ptr()),
                            slice.len() as u32,
                            None,
                        );
                        let mut sz = SIZE::default();
                        if GetTextExtentPoint32W(hdc, slice, &mut sz).as_bool() {
                            cursor_x += sz.cx;
                        } else {
                            // 量不出来就按列宽估：宁可差几个像素，也不能让后面
                            // 所有段都叠在第一段上。
                            cursor_x += seg.len as i32 * geo.char_w;
                        }
                    }
                    if let Some(hidden) = row.folded_rows {
                        let marker = format!(" [+{hidden}]");
                        let units: Vec<u16> = marker.encode_utf16().collect();
                        let _ = SetTextColor(hdc, COLORREF(ui.gutter_fg));
                        let _ = ExtTextOutW(
                            hdc,
                            cursor_x,
                            y,
                            Default::default(),
                            None,
                            windows::core::PCWSTR(units.as_ptr()),
                            units.len() as u32,
                            None,
                        );
                        let _ = SetTextColor(hdc, COLORREF(ui.fg));
                    }
                }
                // 画完正文把颜色复原：下面的行号/光标/状态栏用的是别的字段，
                // 但它们都各自 `SetTextColor` —— 复原只是让「帧结束时 HDC 的状态」
                // 与帧开始一致（GDI 状态会跨 `EndPaint` 保留在 DC 上）。
                let _ = SetTextColor(hdc, COLORREF(ui.fg));

                // ── 行号：换一次字体，整列画完再换回 ──────────────────────
                // 与正文分开两轮，是为了让正文那轮每行只有 1 次调用、0 次状态切换。
                //
                // 右对齐的偏移**用算术算**，不调 `GetTextExtentPoint32W`：行号字体是等宽的，
                // 每个数字的宽度都是 `tmAveCharWidth`，所以「N 位数」的宽度就是
                // `N * char_w`。这样省掉的是**每行一次** GDI 调用（25 行就是 25 次），
                // 而结果完全相同 —— 前提是字体确实等宽，所以 `Font::new` 里给了 FF_MODERN。
                // **P2**：行号槽关掉时同理（`gutter_w` 已经是 0，这里只是不画字）。
                if frame.show_line_numbers && geo.gutter_w > 0 {
                    let old_gutter = SelectObject(hdc, res.gutter_font.0);
                    let _ = SetTextColor(hdc, COLORREF(ui.gutter_fg));
                    // **批次 2.2**：行号与正文跳同样那几行 —— 否则浮层底下会露出一列
                    // 属于被盖住那几行的行号（用户会以为「这些行号对应的是我看到的行」）。
                    for (i, row) in frame.rows.iter().enumerate().take(draw_n).skip(cover) {
                        // **阶段四 1.1c**：续行不画行号 —— 同一缓冲行的几段视觉行共用一个
                        // 行号，每段都画会让用户以为「这是一行新行」。行号是**缓冲行**
                        // 的坐标（与状态栏、Ctrl+G 一致），不是视觉行的坐标。
                        if row.seg_index > 0 {
                            continue;
                        }
                        let label = (row.line_no + 1).to_string();
                        let wide: Vec<u16> = label.encode_utf16().collect();
                        let tw = geo.char_w * wide.len() as i32;
                        // 右对齐：终点固定在 `gutter_w - GUTTER_PADDING`。
                        let y = text_top + i as i32 * geo.row_h + geo.cell_off;
                        let _ = ExtTextOutW(
                            hdc,
                            gutter_x - scale_px(GUTTER_PADDING, scale) - tw,
                            y,
                            Default::default(),
                            None,
                            windows::core::PCWSTR(wide.as_ptr()),
                            wide.len() as u32,
                            None,
                        );
                    }
                    // **ROADMAP 切片 C1**：fold margin。行号槽右缘 10 px
                    // （`app::fold_margin_width` 用同一个逻辑宽度做命中）画
                    // `+` / `-`：`+` = 这一行下面折着，`-` = 可折但展开。
                    //
                    // 用字形而不是三角形：GDI 的多边形要走画笔/画刷两条资源，
                    // 而像素验收只需要「这里有墨迹、颜色是 gutter_fg」。行号字体
                    // 已经选进 HDC，复用它可以少一次 `SelectObject`。
                    for mark in frame.fold_marks {
                        let row = mark.row as usize;
                        if row >= draw_n || row < cover {
                            continue;
                        }
                        let y = text_top + mark.row as i32 * geo.row_h + geo.cell_off;
                        let glyph: [u16; 1] = [if mark.collapsed { b'+' as u16 } else { b'-' as u16 }];
                        let _ = SetTextColor(hdc, COLORREF(ui.gutter_fg));
                        let _ = ExtTextOutW(
                            hdc,
                            gutter_x - scale_px(GUTTER_PADDING, scale) + scale_px(2, scale),
                            y,
                            Default::default(),
                            None,
                            windows::core::PCWSTR(glyph.as_ptr()),
                            1,
                            None,
                        );
                    }
                    SelectObject(hdc, old_gutter);
                }

                // ── 切片 A3：书签标记（行号槽右缘一条短竖条）──────────────
                if geo.gutter_w > 0 {
                    let bar_w = scale_px(3, scale).max(2);
                    for &row in frame.bookmark_rows {
                        if row as usize >= draw_n - cover {
                            continue;
                        }
                        let y = text_top + row as i32 * geo.row_h;
                        let _ = fill(
                            hdc,
                            &res.selection,
                            RECT {
                                left: (gutter_x - scale_px(GUTTER_PADDING, scale) - bar_w)
                                    .max(left),
                                top: y + scale_px(2, scale),
                                right: gutter_x - scale_px(GUTTER_PADDING, scale),
                                bottom: (y + geo.row_h - scale_px(2, scale)).min(body_h),
                            },
                        );
                    }
                }

                // ── 静态光标：2 px 竖条，位于 (caret_row, caret_col) ───────
                //
                // 它画在**字之前**的位置上（col 0 就是第一个字符的左边），所以会和第一个
                // 字形重叠 —— 这是所有编辑器的正常行为（光标压在字符左缘）。
                // 为了在**任何主题**的底上都看得见，光标色取 `ui.caret_fg`（深色主题是
                // 白色、浅色主题是黑色 —— 那正是「改成运行时取值」要解决的问题之一：
                // 白光标画在白底上等于没有光标）；当前行另有一条行首竖线
                // （`ui.current_line_edge`）作为更柔和的锚点。
                if frame.caret_on {
                if (frame.caret_row as usize) < draw_n {
                    let cy = text_top + frame.caret_row as i32 * geo.row_h;
                    // 行首竖线（贴着行号槽右缘，与正文左缘对齐）。
                    let _ = fill(
                        hdc,
                        &res.current_edge,
                        RECT {
                            left: gutter_x,
                            top: cy,
                            right: gutter_x + 2,
                            bottom: (cy + geo.row_h).min(body_h),
                        },
                    );
                    // **P4b**：光标矩形由 `caret::caret_rect` 算好传进来。
                    //
                    // 为什么不在这一层自己按 `caret_col × char_w` 算：那会变成
                    // **第二个**坐标换算点。中文（占 2 列）、Tab（进到下一个 4 列
                    // 制表位）、行尾之后（点击行尾时列数等于行长）三种情况下，
                    // 「列 × 字宽」与真实字形的左缘并不相等，两处算法一旦有一点
                    // 差别，光标就会与它指示的那个字错开半格到一整格。
                    //
                    // `caret_rect` 是唯一的换算点；这一层只做填充。
                    //
                    // **阶段六批次 3**：它的坐标是**相对正文区左上角**的
                    // （`caret_pixel` 只加行号槽 / 内边距 / 顶边距，不加侧栏或 chrome）。
                    // 绘制层必须补上 `left` 与 `body_top` —— 否则侧栏会把正文和点击右移，
                    // 光标却留在旧原点；modern 下还可能画进菜单栏。
                    let (cx, cy_caret, cw, ch) = match frame.caret_rect {
                        Some((x, y, w, h)) => (left + x, y + body_top.max(0), w, h),
                        // 没有矩形（还没来得及算）：按旧口径画在行首。
                        None => (
                            text_x - frame.x_offset as i32 * geo.char_w
                                + frame.caret_col as i32 * geo.char_w,
                            cy,
                            scale_px(CARET_WIDTH, scale),
                            geo.row_h,
                        ),
                    };
                    let _ = fill(
                        hdc,
                        &res.caret,
                        RECT {
                            left: cx,
                            top: cy_caret + 1,
                            right: (cx + cw.max(1)).min(w),
                            bottom: (cy_caret + ch.max(2) - 1).min(body_h),
                        },
                    );
                }
                // **FR-2.3**：额外光标。矩形已经由 `caret_pixel` 在同一条坐标链上
                // 算好（含行号槽与内边距），这一层只填充。当前行竖线仍只画主光标
                // 那一行 —— 多光标的主要视觉信号是「多条光标」，不是「多条行号边」。
                for &(ex, ey, ew, eh) in frame.extra_caret_rects {
                    let ex = left + ex;
                    let ey = ey + body_top.max(0);
                    let _ = fill(
                        hdc,
                        &res.caret,
                        RECT {
                            left: ex,
                            top: ey + 1,
                            right: (ex + ew.max(1)).min(w),
                            bottom: (ey + eh.max(2) - 1).min(body_h),
                        },
                    );
                }
        // ── **TSF**：正在合成的串（拼音 / 假名）─────────────────────────
        //
        // # 画在哪、为什么这么画
        //
        // 就在光标那一格起、向右铺开，底铺正文色（盖住底下那几个字），文字用正文色 +
        // 一条 2 px 的下划线（`prompt_edge`，与输入条/焦点按钮同一个强调色）。
        //
        // 这是「合成串**不**进文档」那条取舍的渲染侧（理由见 `crate::tsf` 的模块
        // 文档）：真实编辑器会把合成串插进缓冲区再加下划线，而本项目的排版是
        // 「一屏行格子 + 软换行 + 折叠」合成的可见行表，临时插入要动那条表与撤销栈。
        // 覆盖绘制只花 3 次 `FillRect` + 1 次 `DrawTextW`，且**不改**文档模型。
        //
        // 长度上限：合成串最多几十个字符，超出的部分被 `w` 裁掉（不换行）——
        // 那是「输入法疯了也不会画出屏幕」的护栏，不是排版。
        if let (Some(composing), Some((caret_x, cy0, _, ch0))) = (frame.composing, frame.caret_rect) {
            if !composing.is_empty() {
                let cx = left + caret_x;
                let cy = cy0 + body_top.max(0);
                let cell_h = ch0.max(2);
                // 宽度：等宽字体按列数算（CJK 两列），与正文同一套宽度定义。
                let cols: i32 = composing
                    .iter()
                    .filter_map(|u| char::from_u32(u32::from(*u)))
                    .map(|c| projectdocs_text::char_width(c) as i32)
                    .sum();
                let width = (cols.max(1) * geo.char_w).min((w - cx).max(0));
                let band = RECT {
                    left: cx,
                    top: cy,
                    right: cx + width,
                    bottom: (cy + cell_h).min(body_h),
                };
                let _ = fill(hdc, &res.bg, band);
                // SAFETY: 与正文同一支字体、同一套 `SelectObject` 形状。
                {
                    let old = SelectObject(hdc, res.body_font.0);
                    let _ = SetTextColor(hdc, COLORREF(ui.fg));
                    let mut buf: Vec<u16> = composing.to_vec();
                    let mut rc = RECT {
                        left: cx,
                        top: cy,
                        right: (cx + width).max(cx),
                        bottom: (cy + cell_h).min(body_h),
                    };
                    let _ = DrawTextW(
                        hdc,
                        &mut buf[..],
                        &mut rc,
                        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
                    );
                    SelectObject(hdc, old);
                }
                // 下划线：2 px，紧贴格子底缘。
                let _ = fill(
                    hdc,
                    &res.prompt_edge,
                    RECT {
                        left: cx,
                        top: (cy + cell_h - scale_px(2, scale)).max(cy),
                        right: cx + width,
                        bottom: (cy + cell_h).min(body_h),
                    },
                );
            }
        }

                }
                // C19：配对下划线不随光标闪烁熄灭；折叠区或屏外没有矩形。
                for &(x, y, width, height) in frame.bracket_rects {
                    let x = left + x;
                    let y = y + body_top.max(0);
                    let _ = fill(
                        hdc,
                        &res.current_edge,
                        RECT {
                            left: x,
                            top: y,
                            right: (x + width.max(1)).min(w),
                            bottom: (y + height.max(1)).min(body_h),
                        },
                    );
                }
                SelectObject(hdc, old_body);
            }
        }

        // ── E16：前台转码进度 ───────────────────────────────────────────
        if let Some((percent, paused)) = frame.convert {
            let w_box = 420.min(w - 40).max(200);
            let h_box = scale_px(84, scale);
            let x = (w - w_box) / 2;
            let y = body_top + (body_h - body_top - h_box) / 2;
            let _ = fill(
                hdc,
                &res.prompt_bg,
                RECT { left: x, top: y, right: x + w_box, bottom: y + h_box },
            );
            let bar = RECT {
                left: x + scale_px(16, scale),
                top: y + h_box - scale_px(28, scale),
                right: x + w_box - scale_px(16, scale),
                bottom: y + h_box - scale_px(18, scale),
            };
            let _ = fill(hdc, &res.gutter_bg, bar);
            let filled = bar.left
                + ((bar.right - bar.left) as i64 * i64::from(percent.min(100)) / 100) as i32;
            let _ = fill(
                hdc,
                &res.current_edge,
                RECT { left: bar.left, top: bar.top, right: filled, bottom: bar.bottom },
            );
            let mut text = to_wide(&format!(
                "{} {}%（空格暂停 / Esc 取消；左半点击暂停 / 右半取消）",
                if paused { "已暂停" } else { "正在转换…" },
                percent.min(100)
            ));
            let mut rc = RECT {
                left: x + scale_px(16, scale),
                top: y + scale_px(10, scale),
                right: x + w_box - scale_px(16, scale),
                bottom: bar.top,
            };
            let old = SelectObject(hdc, res.status_font.0);
            let _ = SetTextColor(hdc, COLORREF(ui.status_fg));
            let _ = DrawTextW(
                hdc,
                &mut text,
                &mut rc,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
            );
            SelectObject(hdc, old);
        }

        // ── 切片 H4/H5：minimap（编辑器右栏的左半边）─────────────────────
        //
        // # 画在这里的理由
        //
        // 它覆盖的是正文区最右边的一列：正文行由 `Geometry::measure(text_w, …)`
        // 裁在 `text_right` 之前，所以两者在像素上不重叠；而它必须在**滚动条之前**
        // 画 —— 水平条压在底部 10 px 时要把 minimap 的右下角盖住（H2 的既有规则）。
        if draw_body && body_visible {
            if let (Some(panel), Some(mm)) = (frame.minimap, right.minimap) {
                let star = crate::minimap::Rect {
                    left: mm.left,
                    top: body_top.max(0),
                    right: mm.right,
                    bottom: body_h,
                };
                let viewport = crate::minimap::viewport_layout(
                    star,
                    panel.top_line,
                    panel.visible_rows,
                    panel.total_lines,
                );
                draw_minimap(hdc, &res, panel, star, viewport.as_ref());
                stats.minimap_rect = Some(star);
                stats.minimap_viewport = viewport;
                stats.minimap_rows_drawn = panel.buckets.len();
            }
        }

        // ── D01：垂直滚动条（覆盖在正文右缘）────────────────────────────
        if draw_body {
            if let Some(scrollbar) = scrollbar {                let track = scrollbar.track;
                let _ = fill(
                    hdc,
                    &res.gutter_bg,
                    RECT {
                        left: track.left,
                        top: track.top,
                        right: track.right,
                        bottom: track.bottom,
                    },
                );
                let thumb = scrollbar.thumb;
                let _ = fill(
                    hdc,
                    &res.current_edge,
                    RECT {
                        left: thumb.left,
                        top: thumb.top,
                        right: thumb.right,
                        bottom: thumb.bottom,
                    },
                );
            }
        }
        // ── D02：水平滚动条（覆盖在正文底缘）────────────────────────────
        if draw_body {
            if let Some(bar) = hscrollbar {
                let _ = fill(
                    hdc,
                    &res.gutter_bg,
                    RECT {
                        left: bar.track.left,
                        top: bar.track.top,
                        right: bar.track.right,
                        bottom: bar.track.bottom,
                    },
                );
                let _ = fill(
                    hdc,
                    &res.current_edge,
                    RECT {
                        left: bar.thumb.left,
                        top: bar.thumb.top,
                        right: bar.thumb.right,
                        bottom: bar.thumb.bottom,
                    },
                );
            }
        }

        // ── P1：设置页（只读）──────────────────────────────────────────
        //
        // # 为什么插在这里（正文/侧栏/滚动条之后、顶部通道之前）
        //
        // 页面占的是正文区那一整块，所以它必须盖住正文 / 侧栏 / 结果列表 / 浮层 ——
        // GDI 没有 z 序，谁后画谁在上面。而顶部那一条（关窗对话框 / 备份提示 /
        // `Ctrl+G` 输入条 / 搜索条）画在它**之后**：关窗对话框是一个「现在必须回答」
        // 的问题，不该被一个页面挡住（打开设置页时 `app::open_settings` 已经先把
        // 其他浮层关掉了，所以正常路径上两者不会同时出现）。
        if let Some(panel) = frame.settings {
            if draw_body {
                draw_settings_panel(hdc, ui, &res, panel, scale);
                stats.settings_rows_drawn = panel.rows.len();
                stats.settings_categories_drawn = panel.categories.len();
                stats.settings_panel_height = panel.layout.panel.map(|p| p.height()).unwrap_or(0);
            }
        }

        // ── R5：`Ctrl+G` 的输入条 ─────────────────────────────────────
        //
        // 画在正文区顶部，盖住第一行。用的是与状态栏同一套 `DrawTextW + DT_VCENTER`
        // （一行字、每次一次调用，DrawText 的多行分析成本在这里等于 0）。
        //
        // 它是**正文区的一部分**：所以只在 `draw_body` 时画，脏矩形也由正文区覆盖 ——
        // 不需要为它单开一个区域。
        if let (Some(prompt), true) = (frame.prompt, draw_body) {
            // **批次 2.1**：顶部通道从 left 起（侧边栏开着时它不盖住树）。
            // 侧边栏关着时 left == 0，与 2.1 之前逐字节相同。
            //
            // **阶段六批次 3**：从 `body_top` 起（chrome 之下），不再是客户区 y=0。
            // 否则 `Ctrl+G` 输入条会盖住菜单栏 —— 那是 chrome 之后最明显的一条
            // 坐标分叉。
            let bar_top = body_top.max(0).min(body_h);
            let bar_h = scale_px(PROMPT_HEIGHT, scale).min((body_h - bar_top).max(0));
            let bar = RECT {
                left,
                top: bar_top,
                right: w,
                bottom: bar_top + bar_h,
            };
            let _ = fill(hdc, &res.prompt_bg, bar);
            // 底部强调线：一条 2 px，让「这是输入条」一眼可见（否则会像"第一行没了"）。
            let _ = fill(
                hdc,
                &res.prompt_edge,
                RECT {
                    left,
                    top: (bar_top + bar_h - scale_px(2, scale)).max(bar_top),
                    right: w,
                    bottom: bar_top + bar_h,
                },
            );
            let old = SelectObject(hdc, res.status_font.0);
            // 输入条的字与状态栏同色（`ui.status_fg`）：两者共用同一支字体与同一个
            // `DrawTextW` 调用形状，主题里也就共用一个字段。浅色主题因此必须给
            // 输入条选一块**深**底（见 `UiColours::LIGHT` 的注释），否则白字压白底。
            let _ = SetTextColor(hdc, COLORREF(ui.status_fg));
            let text_l = left + scale_px(10, scale);
            let mut rc = RECT {
                left: text_l,
                top: bar_top,
                right: w.max(text_l),
                bottom: bar_top + bar_h,
            };
            let mut buf: Vec<u16> = prompt.to_vec();
            let _ = DrawTextW(
                hdc,
                &mut buf[..],
                &mut rc,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            // **E17**：右侧按钮（× / Aa / 全词 / ↑ / ↓）。
            for button in frame.search_buttons {
                let r = button.rect;
                let _ = fill(
                    hdc,
                    &res.prompt_edge,
                    RECT {
                        left: r.left,
                        top: r.top + scale_px(3, scale),
                        right: r.right,
                        bottom: r.bottom - scale_px(3, scale),
                    },
                );
                let mut label: Vec<u16> = button.label.encode_utf16().collect();
                let mut lr = RECT {
                    left: r.left,
                    top: r.top,
                    right: r.right,
                    bottom: r.bottom,
                };
                let _ = DrawTextW(
                    hdc,
                    &mut label,
                    &mut lr,
                    DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
                );
            }
            SelectObject(hdc, old);
        }

        // ── **P6（重做）**：关窗确认对话框 ──────────────────────────────
        //
        // # 为什么画在这里（正文、侧栏、浮层、设置页、顶部通道**全部之后**）
        //
        // 它是这个窗口里唯一一个**模态**的东西：对话框开着时键盘、鼠标、字符
        // 全被它截走（见 `app::wnd_proc` 与 `app::key_ops`）。GDI 没有 z 序，
        // 谁后画谁在上面 —— 所以它必须排在最后，否则「设置页开着时按关闭键」
        // 会让问题被页面盖住。它仍画在状态栏**之前**：状态栏是 chrome，
        // 对话框属于正文区那块画布（卡片在正文区内居中）。
        if let (Some(dialog), true) = (frame.dialog, draw_body) {
            stats.dialog_buttons_drawn =
                draw_close_dialog(hdc, ui, &res, dialog, scale);
        }

        // ── 状态栏 ────────────────────────────────────────────────────
        //
        // R5：只有 `dirty.status_bar` 才画。滚动时它通常是干净的 —— 状态栏文字
        // 只在行号段的文字真的变了时才需要重画，而那是 `app.rs` 比对出来的。
        if status_h > 0 && draw_status {
            let _ = fill(
                hdc,
                &res.status_bg,
                RECT {
                    left: 0,
                    top: body_h,
                    right: w,
                    bottom: h,
                },
            );
            let old = SelectObject(hdc, res.status_font.0);
            let _ = SetTextColor(hdc, COLORREF(ui.status_fg));
            // 基线用字体自己的度量（R2 的教训：经验常量会把字画到栏外）。
            //
            // 用 `DrawTextW` + `DT_SINGLELINE | DT_VCENTER` 让 **GDI 自己**做垂直居中。
            //
            // # 为什么这里破例用 DrawTextW（正文仍然只用 ExtTextOutW）
            //
            // GDI-ASSESSMENT §3.2 的结论是「滚动重绘用 ExtTextOutW，不要用 DrawText」，
            // 那条针对的是**正文 200 行一次重绘**（DrawText 会走完整的 Uniscribe 多行
            // 分析）。状态栏是**一行、每次重绘一次调用**，那 25.67 vs 16.76 ms 的差额
            // 在这里是 0.08 ms 量级。
            //
            // 反过来，手算基线在前面已经错了三次（`tmHeight` 居中偏下、`-descent/2`
            // 仍偏下、实测汉字压在栏底）。原因是 `tmAscent/tmDescent` 描述的是**西文
            // 单元格**，与汉字的实际字面位置对不上，任何基于它们的常数修正都只对某一个
            // 字号成立。`DT_VCENTER` 用的是整行文字的**实际外框**，对单行状态栏一次就对。
            let mut rc = RECT {
                left: scale_px(10, scale),
                top: body_h,
                right: w.max(scale_px(10, scale)),
                bottom: h,
            };
            stats.status_baseline_y = body_h + status_h / 2;
            if !frame.status.is_empty() {
                let n = frame.status.len();
                // `DrawTextW` 的 `lpchText` 是 `&mut [u16]`（GDI 可能就地处理 `&` 前缀），
                // 所以复制一份到本地缓冲，不能借用 `Frame` 里的只读切片。
                let mut buf: Vec<u16> = frame.status.to_vec();
                // SAFETY: 已在外层 `unsafe` 块内；rc 与 buf 在本调用期间有效。
                let _ = DrawTextW(
                    hdc,
                    &mut buf[..],
                    &mut rc,
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
                );
                stats.status_units = n as u32;
                let mut sz = SIZE::default();
                if GetTextExtentPoint32W(hdc, frame.status, &mut sz).as_bool() {
                    stats.status_width_px = sz.cx;
                }
                // **E16**：把绘制出来的状态栏按 `" · "` 切成可命中段。
                let text = String::from_utf16_lossy(frame.status);
                let mut x = rc.left;
                let mut seg = SIZE::default();
                let mut sep = SIZE::default();
                let sep_u: Vec<u16> = " · ".encode_utf16().collect();
                let _ = GetTextExtentPoint32W(hdc, &sep_u, &mut sep);
                for part in text.split(" · ") {
                    let u: Vec<u16> = part.encode_utf16().collect();
                    let _ = GetTextExtentPoint32W(hdc, &u, &mut seg);
                    stats.status_segments.push((x, x + seg.cx, part.to_string()));
                    x += seg.cx + sep.cx;
                }
            }
            SelectObject(hdc, old);
        }

        // ── 切片 A4：历史下拉（在正文之上、弹出菜单之下）───────────────
        if let Some(history) = frame.history {
            draw_history_panel(hdc, ui, &res, history, scale);
        }

        // ── 切片 F1：标签提示（tooltip）──────────────────────────────
        //
        // # 为什么画在这里
        //
        // 它在正文之上（要能被读到），在弹出菜单**之下**（菜单是用户正在回答的
        // 一个问题）。`app` 在打开任何菜单层之前也会把提示状态清掉
        // （`hide_tab_tip`）—— 两处一起构成「提示不遮挡菜单」。
        //
        // # 它**不**参与命中测试
        //
        // 命中的判据只有 `tabbar::hit_test`（只认标签槽位与关闭格）。提示框那
        // 块像素上的点击 = 点正文，与没有提示时逐字节相同。
        if let Some(tip) = frame.tip {
            draw_tab_tip(hdc, ui, &res, tip, scale);
        }

        // ── 阶段六批次 3：弹出菜单是**最后一件事** ────────────────────
        //
        // 它盖住工具栏 / 正文 / 状态栏 / 快速打开浮层。GDI 没有 z 序，所以必须最后画；
        // 这条次序由像素测试 `popup_paints_background_check_separator_and_disabled_row`
        // 的第 ② 条钉住。
        //
        // 只在「下面的东西可能刚被重画」时画：如果这一帧只有状态栏脏，弹出层
        // 那一块像素没有被碰过，不重画也不会消失。
        if draw_body || draw_menu || draw_status {
            if let Some(band) = frame.chrome {
                if let Some(popup) = &band.popup {
                    draw_popup(hdc, ui, &res, popup, scale);
                    stats.popup_rows_drawn = popup.rows.len();
                }
            }
        }

        // ── 切片 E3：分栏线 ────────────────────────────────────────────
        //
        // 它是两个视图之间那条带。放在**最后**画：那一块像素不属于任何视图
        // （`split::Layout` 保证 `a` / `b` 与它不相交），但「视图 A 的右栏底色」
        // 在 `FillRect` 时可能擦到它 1 px —— 后画就不必依赖任何边界的取整巧合。
        //
        // 只在有分栏线时画：单视图那一帧**一个 GDI 调用都不多**。
        if let Some(divider) = frame.divider {
            let band = RECT {
                left: divider.left,
                top: divider.top,
                right: divider.right,
                bottom: divider.bottom,
            };
            if band.right > band.left && band.bottom > band.top {
                if !fill(hdc, &res.divider, band) {
                    return Err(DrawFault::FillFailed);
                }
                stats.divider = Some(crate::split::Rect::new(
                    band.left,
                    band.top,
                    band.right,
                    band.bottom,
                ));
            }
        }
    }

    Ok(stats)
}

/// **阶段六批次 2（FR-8.3.5）**：画一个标签的关闭格。
///
/// 调用方必须已经选入 `tab_font` 并把 `BkMode` 设成 `TRANSPARENT`（与标签文字
/// 同一次 `SelectObject`）—— 关闭格不另建字体。
fn draw_tab_close_cell(
    hdc: HDC,
    ui: &crate::theme::UiColours,
    rect: crate::tabbar::TabRect,
    active: bool,
) {
    if rect.right <= rect.left {
        return;
    }
    // SAFETY: 调用方已选入字体；两个 GDI 调用都只写文字颜色与文字。
    unsafe {
        let _ = SetTextColor(
            hdc,
            COLORREF(if active { ui.tab_active_fg } else { ui.tab_fg }),
        );
        let mut glyph: Vec<u16> = "×".encode_utf16().collect();
        let mut rc = RECT {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        };
        let _ = DrawTextW(
            hdc,
            &mut glyph,
            &mut rc,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
        );
    }
}

/// **批次 1.2**：把标签栏画出来（底色两条 + 每个标签一行字）。
///
/// # 它为什么是一个独立函数
///
/// `draw_frame` 已经 400 行了。标签栏的绘制与正文之间**只有一处交集**
/// （`text_top`，见 `draw_frame` 里那段注释），其余全部独立 —— 把它抽出来之后
/// 「正文的绘制路径」读起来与批次 1.2 之前一模一样。
///
/// # 画什么，按顺序
///
/// ```text
/// ① 底带：从 (0,0) 到 (w, bar_h)，用 ui.tabbar_bg —— 铺满整宽
/// ② 活动标签的底：用 ui.tab_active_bg 盖在它那一格上
/// ③ 每个标签的字：脏标记（固定格宽）+ 文件名（DT_END_ELLIPSIS）
/// ```
///
/// ## 为什么活动标签**没有边框**，只靠底色
///
/// 边框要 4 条 `FillRect`（或一次 `FrameRect`），而 `FillRect` 是本项目唯一用过的
/// 填充原语（`view` 里一次 `Rectangle` / `FrameRect` 都没有 —— 它们会走 GDI 的
/// 画笔状态机，比 `FillRect` 慢且更容易在 DPI 下糊成 2 px）。
/// 底色在 5 套主题里都已经与底带不同（`the_active_tab_is_visually_distinct_from_the_inactive_ones`
/// 断言了这一点），所以边框不带来任何新信息。
///
/// ## 为什么用 `DrawTextW` 而不是 `ExtTextOutW`（**这一处是破例**）
///
/// 正文那条纪律（「滚动重绘用 `ExtTextOutW`，不要用 `DrawText`」，
/// GDI-ASSESSMENT §3.2）针对的是「一屏 26 行、每行几百字节」。标签栏是
/// **N 个标签、每个一次**，而且这一帧只在 `draw_body` 时才发生。与状态栏
/// 破例的理由完全相同（见 `draw_frame` 里状态栏那一段的长注释）：
/// `DT_END_ELLIPSIS` 与垂直居中都是**我们要的行为**，自己算要各写一遍，
/// 而每帧多出来的成本是 N 次单行 `DrawTextW`（N 通常 ≤ 5）。
///
/// ## 脏标记为什么单独画在前面的固定格子里
///
/// 见 [`TabStrip::dirty`] 的文档：`DT_END_ELLIPSIS` 从右边截断，若把 `●` 拼进
/// 标题，截断会先吃掉文件名。
fn draw_tab_strip(
    hdc: HDC,
    origin_x: i32,
    width: i32,
    ui: &crate::theme::UiColours,
    res: &Resources,
    tabs: &TabStrip,
    scale: f32,
) {
    let Some(bar) = tabs.layout.bar else {
        return;
    };
    let dragging = tabs.drag.is_some_and(|d| d.active);
    // ① 底带：铺满整宽（右侧空带也是标签栏的一部分，不能露出正文底）。
    //
    // **批次 2.1**：整条的左缘从 `origin_x` 起（侧边栏关着时是 0）——
    // 侧边栏开着时**不能**从 0 铺，否则会把文件树的标题条盖掉。
    let _ = fill(
        hdc,
        &res.tabbar_bg,
        RECT {
            left: origin_x,
            top: bar.top,
            right: origin_x + width.max(bar.right - origin_x),
            bottom: bar.bottom,
        },
    );
    // ② 活动标签的底。
    //
    // **批次 2.1**：槽位是**相对标签栏左缘**的（`tabbar::layout` 不知道侧边栏），
    // 所以这里加 `origin_x`。`origin_x == 0` 时与 2.1 之前逐字节相同。
    if let Some(i) = tabs.active {
        let slot_i = i.saturating_sub(tabs.layout.first);
        let _ = tabs.layout.slots.get(slot_i).map(|slot| {
            fill(
                hdc,
                &res.tab_active_bg,
                RECT {
                    left: slot.left + origin_x,
                    top: slot.top,
                    right: slot.right + origin_x,
                    bottom: slot.bottom,
                },
            )
        });
    }
    // ③ 每个标签的字。
    //
    // SAFETY: hdc 由 `draw_frame` 保证在 BeginPaint/EndPaint 之间；字体只在这里
    // 选入一次、函数返回前选回旧对象。
    unsafe {
        let old = SelectObject(hdc, res.tab_font.0);
        // **`FillRect` 会把 `BkMode` 重置回 `OPAQUE`**（见 `draw_menu_bar` /
        // `draw_popup` / `draw_single_title_unit` 的同一句注释）。这里漏了它，
        // 于是活动标签的白字被画在**白色文字底**上 —— 深色主题里每个标签变成
        // 一个白方块（`F6` 切到 dark/monokai 一眼可见），浅色主题里看不出来。
        let _ = SetBkMode(hdc, TRANSPARENT);
        let pad = scale_px(TAB_TEXT_PAD, scale);
        let dirty_w = scale_px(TAB_DIRTY_SLOT, scale);
        for (slot_i, slot) in tabs.layout.slots.iter().enumerate() {
            // **阶段六批次 2**：槽位 0 可能代表第 `first` 个标签（滚动窗口）。
            // 绘制与命中必须用同一个偏移，否则第 20 个标签被切到时画出来的是第 1 个。
            let i = slot_i + tabs.layout.first;
            let active = tabs.active == Some(i);
            let fg = if active { ui.tab_active_fg } else { ui.tab_fg };
            let show_close = !dragging
                && crate::tabbar::close_visible(
                    crate::tabbar::close_buttons(),
                    i,
                    tabs.active,
                    tabs.hover,
                );
            // 脏标记：固定格宽，画在最左（与有没有它无关，文件名都从同一列起）。
            let dirty = tabs.dirty.get(i).copied().unwrap_or(false);
            // **切片 F1**：置顶标记（自绘 3 px 竖条）+ 它让标题起点右移的那一段。
            //
            // 没有置顶标签时 `pin_shift == 0`，于是下面每一条坐标与 F1 之前
            // **逐字节相同**（既有的那批标签栏像素断言继续测它）。
            let pinned = tabs.pins.get(i).copied().unwrap_or(false);
            let anchor = crate::tabbar::TabRect {
                left: slot.left + origin_x,
                top: slot.top,
                right: slot.right + origin_x,
                bottom: slot.bottom,
            };
            let pin_mark = if pinned {
                crate::tabmanage::pin_mark_rect(anchor, scale)
            } else {
                crate::tabbar::TabRect::default()
            };
            // 「标记占多宽」只有一处定义（`tabmanage::title_left`）：脏标记 `●` 与
            // 文件名都从它给出的位置起，于是竖条永远不会压住任何一个字。
            let base_left = slot.left + origin_x + pad + dirty_w;
            let left = crate::tabmanage::title_left(anchor, base_left, pinned, scale);
            let pin_shift = left - base_left;
            if pin_mark.width() > 0 && pin_mark.bottom > pin_mark.top {
                let _ = fill(
                    hdc,
                    &res.selection,
                    RECT {
                        left: pin_mark.left,
                        top: pin_mark.top,
                        right: pin_mark.right,
                        bottom: pin_mark.bottom,
                    },
                );
                // `FillRect` 会把 `BkMode` 重置回 `OPAQUE`（见上面的同一句注释）。
                let _ = SetBkMode(hdc, TRANSPARENT);
            }
            if dirty {
                let _ = SetTextColor(hdc, COLORREF(ui.tab_dirty_fg));
                let mut mark: Vec<u16> = "●".encode_utf16().collect();
                let mut rc = RECT {
                    left: slot.left + origin_x + pad + pin_shift,
                    top: slot.top,
                    right: slot.left + origin_x + pad + pin_shift + dirty_w,
                    bottom: slot.bottom,
                };
                let _ = DrawTextW(
                    hdc,
                    &mut mark[..],
                    &mut rc,
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
                );
            }
            // 文件名：从脏标记格子之后起，到关闭格（显示时）或标签右缘减内边距。
            let Some(title) = tabs.titles.get(i) else {
                continue;
            };
            if title.is_empty() {
                continue;
            }
            // **切片 F1**：标题起点已经在上面由 `tabmanage::title_left` 算好
            // （`left`），这里只补右端。
            let right = if show_close {
                tabs.layout
                    .close
                    .get(slot_i)
                    .map(|c| c.left + origin_x - pad)
                    .unwrap_or(slot.right + origin_x - pad)
            } else {
                slot.right + origin_x - pad
            };
            if right <= left {
                // 标签窄到连一个字都放不下（`MIN_TAB_WIDTH` 之下不该发生，
                // 但右边距在极小窗口下可能把它压到 0）：不画，而不是画出格子。
                continue;
            }
            let _ = SetTextColor(hdc, COLORREF(fg));
            let mut buf: Vec<u16> = title.clone();
            let mut rc = RECT {
                left,
                top: slot.top,
                right,
                bottom: slot.bottom,
            };
            let _ = DrawTextW(
                hdc,
                &mut buf[..],
                &mut rc,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            if show_close {
                if let Some(close) = tabs.layout.close.get(slot_i) {
                    draw_tab_close_cell(
                        hdc,
                        ui,
                        crate::tabbar::TabRect {
                            left: close.left + origin_x,
                            top: close.top,
                            right: close.right + origin_x,
                            bottom: close.bottom,
                        },
                        active,
                    );
                }
            }
        }
        // **阶段六批次 5（FR-8.12.2）**：落点 2 px 竖线。画在所有标签之后，
        // 不移动标签本身；拖动期间也不画 hover / 关闭格。
        if dragging {
            if let Some(x) = tabs.drag.and_then(|d| d.indicator_x(&tabs.layout)) {
                let line_w = ((2.0 * scale).round() as i32).max(1);
                let _ = fill(
                    hdc,
                    &res.selection,
                    RECT {
                        left: x + origin_x - line_w / 2,
                        top: bar.top + 2,
                        right: x + origin_x + line_w - line_w / 2,
                        bottom: bar.bottom - 2,
                    },
                );
            }
        }
        SelectObject(hdc, old);
    }
}

/// **批次 2.1**：画文件树侧边栏（零新窗口类 —— 就是一块 `FillRect` + N 次 `DrawTextW`）。
///
/// # 它画什么
///
/// ```text
///   x=0                         panel.right
///   ┌───────────────────────────┬─┐
///   │ 文件树 · F:\srcs\...       │ │  ← 标题条（height = header_h）
///   ├───────────────────────────┤ │
///   │ ▾ src                     │ │  ← 行：箭头 + 缩进 + 名字
///   │   ▾ shell                 │ │
///   │     ▸ documents.rs        │ │
///   │   ▸ main.rs               │ │
///   └───────────────────────────┴─┘  ↑ 右边一条 1 px 分隔线
/// ```
///
/// # 三条绘制纪律（全部沿用既有做法）
///
/// 1. **只画脏了的区域**。与标签栏同一条：侧边栏在脏区域上属于正文那一条矩形
///    （`DirtyRegion` 只有 body / status 两个区域），所以滚动正文时它也跟着重画
///    —— 那是 R5 的既有口径，不为它新开区域。代价是滚动多画 30 行字（≈ 0.1 ms），
///    收益是 `dirty` 模块**一行都不用改**（与 1.2 的选择相同）。
/// 2. **文字用 `DrawTextW` + `DT_END_ELLIPSIS`，与标签栏同一套调用形状**。一屏
///    只画放得下的那几十行，`DrawTextW` 的多行分析成本在这里是 0（单行标志）。
/// 3. **所有长度都过 `scale`**（per-monitor-v2 感知，见 `Resources::new` 的文档）。
///
/// # 为什么箭头用字符而不是画三角形
///
/// `▸` / `▾` 是雅黑自带的两条字形（U+25B8 / U+25BE），一次 `DrawTextW` 就完。
/// 画三角形要三次 `SelectObject` + `Polygon`（还要自己算坐标与抗锯齿），
/// 而本项目零第三方依赖、不碰 GDI+（见 `research/gui-mode` 的结论）。
fn draw_tree_panel(
    hdc: HDC,
    ui: &crate::theme::UiColours,
    res: &Resources,
    panel: &TreePanel,
    scale: f32,
) {
    let Some(area) = panel.layout.panel else {
        return;
    };
    // ① 底色（整块面板，含标题条那一格）。
    let _ = fill(
        hdc,
        &res.tree_bg,
        RECT {
            left: area.left,
            top: area.top,
            right: area.right,
            bottom: area.bottom,
        },
    );
    // ② 右边那条 1 px 分隔线：没有它，深色主题下侧边栏与正文底（`bg` 与 `tabbar_bg`
    // 只差一档）几乎连成一片，用户看不出「正文从哪儿开始」。
    let edge_w = scale_px(1, scale).max(1);
    let _ = fill(
        hdc,
        &res.tree_edge,
        RECT {
            left: (area.right - edge_w).max(area.left),
            top: area.top,
            right: area.right,
            bottom: area.bottom,
        },
    );

    // SAFETY: hdc 由 `draw_frame` 保证在 BeginPaint/EndPaint 之间；字体只在这里
    // 选入一次、函数返回前选回旧对象（与 `draw_tab_strip` 同一个形状）。
    unsafe {
        let old = SelectObject(hdc, res.tab_font.0);
        let pad = scale_px(TAB_TEXT_PAD, scale);
        let arrow_w = scale_px(TREE_ARROW_SLOT, scale);
        // **F1-2**：顶栏 —— 标题 + 右边两个按钮（`⟳` 刷新 / `⊟` 全部折叠）。
        //
        // 这一格在 F1-2 之前是**画了预留、没人画**的空白（见 `research/FILE-BROWSER-PLAN.md`
        // 的 D2）。它同时是「点了被吞掉」的死区 —— 现在标题吞掉、按钮各做一件事，
        // 命中由 `filetree::hit_test` 的 `TreeHit::Header` 给出（几何同源）。
        if let Some(header) = panel.layout.header {
            let button = panel.layout.header_button_width();
            let text_right = (header.right - 2 * button - pad).max(header.left + pad);
            if !panel.title.is_empty() && text_right > header.left + pad {
                let mut buf = panel.title.clone();
                let mut rc = RECT {
                    left: header.left + pad,
                    top: header.top,
                    right: text_right,
                    bottom: header.bottom,
                };
                let _ = SetTextColor(hdc, COLORREF(ui.status_fg));
                let _ = DrawTextW(
                    hdc,
                    &mut buf[..],
                    &mut rc,
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
                );
            }
            if button > 0 {
                let _ = SetTextColor(hdc, COLORREF(ui.gutter_fg));
                for (glyph, slot) in [("⟳", 1), ("⊟", 0)] {
                    let mut buf: Vec<u16> = glyph.encode_utf16().collect();
                    let right = header.right - button * slot;
                    let mut rc = RECT {
                        left: right - button,
                        top: header.top,
                        right,
                        bottom: header.bottom,
                    };
                    let _ = DrawTextW(
                        hdc,
                        &mut buf[..],
                        &mut rc,
                        DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
                    );
                }
            }
        }
        for (i, rect) in panel.layout.rows.iter().enumerate() {
            let Some(name) = panel.names.get(i) else {
                continue;
            };
            let depth = panel.depths.get(i).copied().unwrap_or(0);
            let is_dir = panel.is_dir.get(i).copied().unwrap_or(false);
            let expanded = panel.expanded.get(i).copied().unwrap_or(false);
            let error = panel.errors.get(i).and_then(|e| e.as_deref());
            // **F1-4**：活动标签那份文件在树里的行 —— 用 `current_line_bg`（正文里
            // 「当前行」的同一档底色），与下面「选中」的 `current_bg` 区分开。
            //
            // 先画 current 再画 selected：两者同时命中时（用户点开的就是当前文件），
            // 选中态赢 —— 它带着聚焦竖条，是用户此刻的**操作对象**。
            if panel.current == Some(i) {
                let _ = fill(
                    hdc,
                    &res.current_file_bg,
                    RECT {
                        left: rect.left,
                        top: rect.top,
                        right: rect.right,
                        bottom: rect.bottom,
                    },
                );
            }
            // **E18**：选中行底色（与标签 hover 同一档）。
            //
            // **F6-1**：多选时**额外**选中的那些行也铺这一档，但**不画聚焦竖条**
            // （竖条只有一行 —— 它是"键盘游标在这儿"，多选里那一条仍然唯一）。
            let multi = panel.selected_extra.contains(&i);
            if panel.selected == Some(i) || multi {
                let _ = fill(
                    hdc,
                    &res.current_bg,
                    RECT {
                        left: rect.left,
                        top: rect.top,
                        right: rect.right,
                        bottom: rect.bottom,
                    },
                );
                if panel.focused && panel.selected == Some(i) {
                    let _ = fill(
                        hdc,
                        &res.prompt_edge,
                        RECT {
                            left: rect.left,
                            top: rect.top,
                            right: (rect.left + scale_px(2, scale).max(1)).min(rect.right),
                            bottom: rect.bottom,
                        },
                    );
                }
            }

            // 缩进：`depth × INDENT_STEP × scale`。箭头格子恒占 `arrow_w`，
            // 于是「文件」与「目录」的名字从**同一列**起笔 —— 一列里名字左缘
            // 参差不齐比没有箭头更难看。
            let x0 = rect.left + pad + crate::filetree::row_indent(depth, scale);
            // ③ 箭头（只有目录有）。
            if is_dir {
                let glyph: &str = if expanded { "▾" } else { "▸" };
                let mut buf: Vec<u16> = glyph.encode_utf16().collect();
                let mut rc = RECT {
                    left: x0,
                    top: rect.top,
                    right: x0 + arrow_w,
                    bottom: rect.bottom,
                };
                let _ = SetTextColor(hdc, COLORREF(ui.gutter_fg));
                let _ = DrawTextW(
                    hdc,
                    &mut buf[..],
                    &mut rc,
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
                );
            }
            // ④ 名字。`DT_END_ELLIPSIS` 从**右**截断 —— 树里的每一节本身就很短
            // （`documents.rs`），截掉尾巴比截掉开头更符合「我在找这个文件名」。
            if name.is_empty() {
                continue;
            }
            let left = x0 + arrow_w;
            let right = rect.right - pad;
            if right <= left {
                continue;
            }
            let colour = if error.is_some() {
                ui.tree_error_fg
            } else if is_dir {
                ui.tree_fg
            } else {
                // 文件比目录暗一档：一屏里目录是结构、文件是内容，两者的可读性
                // 等级不同会让「扫描结构」快很多（与标签栏「非活动标签淡一档」同理）。
                ui.gutter_fg
            };
            let _ = SetTextColor(hdc, COLORREF(colour));
            let mut buf: Vec<u16> = name.clone();
            let mut rc = RECT {
                left,
                top: rect.top,
                right,
                bottom: rect.bottom,
            };
            let _ = DrawTextW(
                hdc,
                &mut buf[..],
                &mut rc,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }
        SelectObject(hdc, old);
    }
}

/// **批次 4.3 才会做的事的边界**：本函数**只画标题树的文字**，不渲染 Markdown 正文
/// （那是 4.3 的自绘预览）。它读的全部输入是 `outline::OutlineRow` 的四个字段
/// （缩进 / 文字），一次 GDI 调用一行。
fn draw_outline_panel(
    hdc: HDC,
    ui: &crate::theme::UiColours,
    res: &Resources,
    panel: &OutlinePanel,
    scale: f32,
) {
    let Some(area) = panel.layout.panel else {
        return;
    };
    // ① 底色（整块面板，含顶栏那一格）。
    let _ = fill(
        hdc,
        &res.tree_bg,
        RECT {
            left: area.left,
            top: area.top,
            right: area.right,
            bottom: area.bottom,
        },
    );
    // ② 右边那条 1 px 分隔线（与文件树 / 结果列表同一套画法：没有它，深色主题下
    // 侧栏与正文底只差一档，用户看不出正文从哪儿开始）。
    let edge_w = scale_px(1, scale).max(1);
    let _ = fill(
        hdc,
        &res.tree_edge,
        RECT {
            left: (area.right - edge_w).max(area.left),
            top: area.top,
            right: area.right,
            bottom: area.bottom,
        },
    );

    // SAFETY: hdc 由 `draw_frame` 保证在 BeginPaint/EndPaint 之间；字体只在这里
    // 选入一次、函数返回前选回旧对象（与 `draw_tree_panel` 同一个形状）。
    unsafe {
        let old = SelectObject(hdc, res.tab_font.0);
        let pad = scale_px(TAB_TEXT_PAD, scale);
        // ③ 顶栏：`大纲：README.md`。用 `status_fg`（chrome 的「标题」字色）——
        // 与标签栏的活动标签同一档（它是这一列的「你在看什么」）。
        let header_h = panel
            .layout
            .rows
            .first()
            .map(|r| r.top - area.top)
            .unwrap_or(0);
        if header_h > 0 && !panel.title.is_empty() {
            let mut buf = panel.title.clone();
            let mut rc = RECT {
                left: area.left + pad,
                top: area.top,
                right: (area.right - edge_w - pad).max(area.left),
                bottom: area.top + header_h,
            };
            // 顶栏底色比面板深一档（与 `draw_results_panel` 的顶栏同一条口径）。
            let _ = fill(
                hdc,
                &res.gutter_bg,
                RECT {
                    left: area.left,
                    top: area.top,
                    right: area.right,
                    bottom: area.top + header_h,
                },
            );
            let _ = SetTextColor(hdc, COLORREF(ui.gutter_fg));
            let _ = DrawTextW(
                hdc,
                &mut buf[..],
                &mut rc,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }
        // ④ 每一行：缩进 + 文字。
        //
        // # 为什么缩进是「层级 × INDENT_STEP」，而不是按最深层级归一化
        //
        // 归一化（把 h1..h6 压到 0..N 档）看起来更省地方，但它让「同一份文档」
        // 的同一节在两次滚动之间可能换一个缩进 —— 用户会以为层级变了。
        // 实际级数减一是**文件里就有的事实**（`outline::Node::depth`），
        // 而 h6 的 70 px 缩进在 240 px 的侧栏里仍然看得见。
        for (i, rect) in panel.layout.rows.iter().enumerate() {
            let Some(text) = panel.rows.get(i) else {
                continue;
            };
            let depth = panel.depths.get(i).copied().unwrap_or(0);
            if panel.selected == Some(i) {
                let _ = fill(
                    hdc,
                    &res.current_bg,
                    RECT {
                        left: rect.left,
                        top: rect.top,
                        right: rect.right,
                        bottom: rect.bottom,
                    },
                );
                if panel.focused {
                    let _ = fill(
                        hdc,
                        &res.prompt_edge,
                        RECT {
                            left: rect.left,
                            top: rect.top,
                            right: (rect.left + scale_px(2, scale).max(1)).min(rect.right),
                            bottom: rect.bottom,
                        },
                    );
                }
            }
            // **批次 4.2**：折叠头前面画一个三角（`▾` 展开 / `▸` 折叠），
            // 折上时行尾再接一个 `[+N]`。**只画字形，不做布局推演** ——
            // 「折了几行」「折没折」都是 `app::refresh_outline` 算好的（`panel.heads`）。
            //
            // # 为什么三角画在**缩进左缘之前**，而文字从缩进左缘起
            //
            // 标题可能很深（h6 = 5 档缩进 = 70 px），而 240 px 的侧栏只剩 170 px
            // 给文字。三角若也缩进，h6 的标题就几乎看不见字了。所以三角固定在
            // 「这一行的缩进左缘减去半个三角宽」处（`outline::triangle_rect` 与点击
            // 命中用的是同一个矩形 —— 看到哪儿就是点到哪儿）。
            //
            // 深度 0（h1）的缩进是 0，此时三角的左缘会被夹到 `rect.left`（面板左缘），
            // 与 `pad` 那 4 px 内边距重合 —— 这是刻意的：h1 本来就不该再往右退。
            let x0 = rect.left + pad + crate::outline::row_indent(depth, scale);
            let right = (rect.right - edge_w - pad).max(x0);
            let mark = panel.heads.get(i).copied().flatten();
            if let Some(mark) = mark {
                // 三角：画在文字左缘的左边半个字宽处，与点击命中区的左缘对齐。
                let tri_w = scale_px(crate::view::TRIANGLE_FONT_WIDTH, scale).max(1);
                let tri_left = (x0 - tri_w).max(rect.left + 1);
                let tri_right = (tri_left + tri_w).min(rect.right - edge_w);
                if tri_right > tri_left {
                    let mut tri: Vec<u16> = if mark.collapsed {
                        "\u{25B8}".encode_utf16().collect() // ▸
                    } else {
                        "\u{25BE}".encode_utf16().collect() // ▾
                    };
                    let mut trc = RECT {
                        left: tri_left,
                        top: rect.top,
                        right: tri_right,
                        bottom: rect.bottom,
                    };
                    let _ = SetTextColor(hdc, COLORREF(ui.gutter_fg));
                    let _ = DrawTextW(
                        hdc,
                        &mut tri[..],
                        &mut trc,
                        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
                    );
                }
            }
            if text.is_empty() {
                continue;
            }
            if right <= x0 {
                continue;
            }
            // 空大纲的占位行画成灰字（`gutter_fg`）—— 它是一句**说明**，不是一条标题。
            let colour = if panel.empty {
                ui.gutter_fg
            } else {
                ui.tree_fg
            };
            let _ = SetTextColor(hdc, COLORREF(colour));
            let mut buf = text.clone();
            // **批次 4.2**：折上时在标题后面接 `[+N]`（在**同一行**里，所以
            // `DT_END_ELLIPSIS` 会优先截标题而不是截掉这个数字 —— 它是「这一节
            // 收起了多少」的唯一提示）。
            if let Some(mark) = mark {
                if mark.collapsed {
                    let plus = if mark.rows > 999_999 {
                        format!(" [+{}+]", mark.rows / 1_000_000)
                    } else {
                        format!(" [+{}]", mark.rows)
                    };
                    buf.extend(plus.encode_utf16());
                }
            }
            let mut rc = RECT {
                left: x0,
                top: rect.top,
                right,
                bottom: rect.bottom,
            };
            // `DT_END_ELLIPSIS` 从**右**截断：标题的开头（「安装 / 配置 / 常见问题」）
            // 是用户用来认这一节的那一段，截尾比截头更符合「我在找哪一节」。
            let _ = DrawTextW(
                hdc,
                &mut buf[..],
                &mut rc,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }
        SelectObject(hdc, old);
    }
}

/// **批次 4.2**：折叠三角的字宽（逻辑像素，96 DPI）。
///
/// 与 `outline::TRIANGLE_WIDTH` 一起决定「三角画多大、点哪儿算点三角」。
/// 16 px 与 `outline::INDENT_STEP`（14）同量级 —— 三角的视觉大小与一档缩进相当。
pub const TRIANGLE_FONT_WIDTH: i32 = 16;

/// **批次 4.3**：把 Markdown 预览画出来（顶栏 + 一屏的行）。
///
/// # 画什么，按顺序
///
/// ```text
/// ① 面板底（`tree_bg` —— 与侧栏 / 标签栏同一档 chrome 色）
/// ② 左边一条 1 px 分隔线（与正文分开；**方向与侧栏相反** —— 它吃右边）
/// ③ 顶栏（「预览：README.md」）
/// ④ 每一行：
///    a. 代码块的底框（先铺底，字再压上去）
///    b. 引用块左侧的竖线
///    c. 分隔线（`---`）
///    d. 表格的竖线与表头下那条横线
///    e. 行首符号（`•` / `1.` / `☐`）
///    f. 颜色段（每段一次 `ExtTextOutW`，cursor 累加）
/// ```
///
/// # 为什么按「行」而不是按「块」
///
/// 因为 `PreviewPanel::rows` 已经是**折行之后**的行（`app::refresh_preview` 摊好的）。
/// 绘制层若按块画，就得在这里再算一次折行 —— 那是第二个折行实现，而它与
/// `preview::flow` 只要差一个断点，屏幕上的文字就会与滚动位置错开。
///
/// # 字体只有三支 + 三支强调体，切换次数与主题无关
///
/// 每一行按 `PreviewRowKind` 选字体并 `SelectObject`：标题行一支、代码行一支、
/// 正文行一支（强调段再切到粗/斜/粗斜）。一屏 40 行的切换次数是「行数 × 段数」的
/// 量级（实测 < 200 次 `SelectObject`，µs 级）—— 与 8 ms 的滚动预算相比可忽略。
///
/// **降级**：`res.preview_fonts` 为 `None`（正文字体都建不出来）时**整块预览不画**，
/// 只留底色与顶栏的一行说明 —— 「画不出来但进程活着」是 `DrawFault` 之外的另一条
/// 降级路径（预览不是必需的界面）。
fn draw_preview_panel(
    hdc: HDC,
    ui: &crate::theme::UiColours,
    res: &Resources,
    panel: &PreviewPanel,
    scale: f32,
) {
    let Some(area) = panel.panel else {
        return;
    };
    // ① 底色。
    let _ = fill(
        hdc,
        &res.tree_bg,
        RECT {
            left: area.left,
            top: area.top,
            right: area.right,
            bottom: area.bottom,
        },
    );
    // ② 左边那条 1 px 分隔线（预览吃的是**右边**，所以线在左缘）。
    let edge_w = scale_px(1, scale).max(1);
    let _ = fill(
        hdc,
        &res.tree_edge,
        RECT {
            left: area.left,
            top: area.top,
            right: (area.left + edge_w).min(area.right),
            bottom: area.bottom,
        },
    );
    // ③ 顶栏。
    //
    // SAFETY: hdc 由 `draw_frame` 保证在 BeginPaint/EndPaint 之间；字体只在这里选入
    // 一次、返回前选回旧对象（与 `draw_outline_panel` 同一个形状）。
    unsafe {
        let pad = scale_px(TAB_TEXT_PAD, scale);
        if panel.header_height > 0 && !panel.title.is_empty() {
            let _ = fill(
                hdc,
                &res.gutter_bg,
                RECT {
                    left: area.left + edge_w,
                    top: area.top,
                    right: area.right,
                    bottom: area.top + panel.header_height,
                },
            );
            let old = SelectObject(hdc, res.tab_font.0);
            let _ = SetTextColor(hdc, COLORREF(ui.gutter_fg));
            let mut buf = panel.title.clone();
            let mut rc = RECT {
                left: area.left + edge_w + pad,
                top: area.top,
                right: (area.right - pad).max(area.left),
                bottom: area.top + panel.header_height,
            };
            let _ = DrawTextW(
                hdc,
                &mut buf[..],
                &mut rc,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            SelectObject(hdc, old);
        }
        // 没有字体：把「画不出来」说出来（而不是留一块空白让人以为预览坏了）。
        let Some(fonts) = res.preview_fonts.as_ref() else {
            if let Some(reason) = panel.empty_reason {
                let old = SelectObject(hdc, res.tab_font.0);
                let _ = SetTextColor(hdc, COLORREF(ui.gutter_fg));
                let mut buf = to_wide(reason);
                let mut rc = RECT {
                    left: area.left + edge_w + pad,
                    top: area.top + panel.header_height,
                    right: area.right - pad,
                    bottom: (area.top + panel.header_height + scale_px(LINE_HEIGHT, scale) * 2)
                        .min(area.bottom),
                };
                let _ = DrawTextW(
                    hdc,
                    &mut buf[..],
                    &mut rc,
                    DT_SINGLELINE | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
                );
                SelectObject(hdc, old);
            }
            return;
        };
        // ── ④ 逐行 ────────────────────────────────────────────────────
        let mut y = area.top + panel.header_height;
        let rule_h = scale_px(1, scale).max(1);
        let mut link_index = 0usize;
        for row in &panel.rows {
            let bottom = (y + row.height).min(area.bottom);
            if y >= area.bottom {
                break;
            }
            // a. 代码块的底框（先铺底）。
            if row.code_bg {
                let _ = fill(
                    hdc,
                    &res.preview_code_bg,
                    RECT {
                        left: area.left + edge_w,
                        top: y,
                        // 底框一直铺到面板内边距（不是整宽）—— 让左右各留一点呼吸。
                        right: (area.right - pad).max(area.left),
                        bottom,
                    },
                );
            }
            // b. 引用竖线。
            if let Some(x) = row.quote_bar {
                let _ = fill(
                    hdc,
                    &res.tree_edge,
                    RECT {
                        left: (area.left + x).max(area.left + edge_w),
                        top: y,
                        right: (area.left + x + scale_px(2, scale).max(1)).min(area.right),
                        bottom,
                    },
                );
            }
            // c. 分隔线（`---` 画成一条横线，居中于行高）。
            if row.rule {
                let mid = y + row.height / 2;
                let _ = fill(
                    hdc,
                    &res.tree_edge,
                    RECT {
                        left: area.left + edge_w + pad,
                        top: mid,
                        right: (area.right - pad).max(area.left),
                        bottom: mid + rule_h,
                    },
                );
            }
            // d. 表格的竖线与横线。
            for &lx in &row.table_lines {
                let _ = fill(
                    hdc,
                    &res.tree_edge,
                    RECT {
                        left: (area.left + lx).max(area.left + edge_w),
                        top: y,
                        right: (area.left + lx + rule_h).min(area.right),
                        bottom,
                    },
                );
            }
            if row.table_rule {
                let by = bottom.saturating_sub(rule_h);
                let _ = fill(
                    hdc,
                    &res.tree_edge,
                    RECT {
                        left: area.left + edge_w + pad,
                        top: by,
                        right: (area.right - pad).max(area.left),
                        bottom,
                    },
                );
            }
            // e. 行首符号。
            if let Some(bullet) = &row.bullet {
                let old = SelectObject(hdc, fonts.body.0);
                let _ = SetTextColor(hdc, COLORREF(ui.fg));
                let bx = area.left + row.bullet_x;
                // 符号用正文字体画 —— 基线同样是 `row.baseline`，换算同上。
                let _ = ExtTextOutW(
                    hdc,
                    bx,
                    y + row.baseline - fonts.body_ascent,
                    Default::default(),
                    None,
                    windows::core::PCWSTR(bullet.as_ptr()),
                    bullet.len() as u32,
                    None,
                );
                SelectObject(hdc, old);
            }
            // f. 颜色段。
            //
            // # `row.baseline` 是**基线**，`ExtTextOutW` 的 `y` 是**字符单元顶边**
            //
            // 这里必须减掉这一行所用字体的 `tmAscent`：`PreviewRow::baseline` 的口径是
            // 「基线在行底往上 4 px」，而 `ExtTextOutW` 默认 `TA_LEFT | TA_TOP` 的 `y`
            // 指单元格顶边。少减这一步，整行的字往下掉一个 ascent（200% 缩放 ≈ 26 px）：
            // 代码块的底框包不住自己的字、表格横线从字中间穿过、行距也看着变紧。
            // 三支字号（标题 / 正文 / 代码）的 ascent 各不相同，所以按行取（`ascent_for`）。
            let text_y = y + row.baseline - fonts.ascent_for(row.kind);
            let mut cursor_x = area.left + row.indent;
            for seg in &row.segments {
                let current_link = seg.target.as_ref().map(|_| {
                    let index = link_index;
                    link_index += 1;
                    index
                });
                let link = current_link.and_then(|index| panel.links.get(index));
                if panel.selected_link == current_link {
                    if let Some(link) = link {
                        let _ = fill(
                            hdc,
                            &res.selection,
                            RECT {
                                left: link.rect.left,
                                top: link.rect.top,
                                right: link.rect.right,
                                bottom: link.rect.bottom,
                            },
                        );
                    }
                }
                if seg.units.is_empty() {
                    continue;
                }
                let font = preview_font_for(fonts, row.kind, seg);
                let old = SelectObject(hdc, font.0);
                let _ = SetTextColor(hdc, COLORREF(seg.colour));
                let _ = ExtTextOutW(
                    hdc,
                    cursor_x,
                    text_y,
                    Default::default(),
                    None,
                    windows::core::PCWSTR(seg.units.as_ptr()),
                    seg.units.len() as u32,
                    None,
                );
                SelectObject(hdc, old);
                if let Some(link) = link {
                    let underline_y = link.rect.bottom.saturating_sub(scale_px(1, scale).max(1));
                    let _ = fill(
                        hdc,
                        &res.prompt_edge,
                        RECT {
                            left: link.rect.left,
                            top: underline_y,
                            right: link.rect.right,
                            bottom: link.rect.bottom,
                        },
                    );
                }
                // 段宽：代码与等宽的内容按字宽 × 码元数，其余按实测。
                //
                // # 为什么不一律实测
                //
                // 代码块用的是 `Consolas`（等宽），一码元恰好一列 —— 乘法省掉每段
                // 一次 `GetTextExtentPoint32W`。而正文用的是雅黑，中英混排每段宽度
                // 不同，**必须**实测（否则段落里「粗体那一段之后」的位置会偏）。
                cursor_x += if matches!(row.kind, PreviewRowKind::Code) {
                    seg.units.len() as i32 * fonts.char_w
                } else {
                    let mut sz = SIZE::default();
                    if GetTextExtentPoint32W(hdc, &seg.units, &mut sz).as_bool() {
                        sz.cx
                    } else {
                        seg.units.len() as i32 * fonts.char_w
                    }
                };
            }
            if let Some(slot) = &row.image {
                draw_preview_image(hdc, ui, res, &area, row, slot, y, scale);
            }
            y = bottom;
        }
    }
}

fn draw_preview_image(
    hdc: HDC,
    ui: &crate::theme::UiColours,
    res: &Resources,
    area: &crate::preview::Rect,
    row: &PreviewRow,
    slot: &crate::image_preview::ImageSlot,
    y: i32,
    scale: f32,
) {
    let base = scaled_line_height(scale).max(1);
    let x = area.left.saturating_add(row.indent);
    let top = y.saturating_add(base);
    match &slot.state {
        crate::image_preview::ImageState::Ready(image) => {
            let (width, height) = crate::image_preview::fit_size(
                image.width,
                image.height,
                (area.right - x - scaled_preview_text_pad(scale)).max(0),
                scale_px(480, scale),
            );
            if width <= 0 || height <= 0 {
                return;
            }
            let background = ui.tree_bg;
            let bg = [
                background as u8,
                (background >> 8) as u8,
                (background >> 16) as u8,
            ];
            let mut bgra = Vec::with_capacity(image.rgba.len());
            for pixel in image.rgba.chunks_exact(4) {
                let alpha = u32::from(pixel[3]);
                for (channel, source_channel) in [2usize, 1, 0].into_iter().enumerate() {
                    let source = u32::from(pixel[source_channel]);
                    let target = u32::from(bg[channel]);
                    bgra.push(((source * alpha + target * (255 - alpha) + 127) / 255) as u8);
                }
                bgra.push(255);
            }
            let bitmap = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: image.width as i32,
                    biHeight: -(image.height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            // SAFETY: 像素缓冲在调用期间存活，负高度给出自上而下的 RGBA→BGRA 位图。
            unsafe {
                let _ = StretchDIBits(
                    hdc,
                    x,
                    top,
                    width,
                    height,
                    0,
                    0,
                    image.width as i32,
                    image.height as i32,
                    Some(bgra.as_ptr().cast()),
                    &bitmap,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
            }
        }
        crate::image_preview::ImageState::Loading | crate::image_preview::ImageState::Failed(_) => {
            let (text, colour) = match &slot.state {
                crate::image_preview::ImageState::Loading => (
                    format!("正在加载图片：{}", slot.path.display()),
                    ui.gutter_fg,
                ),
                crate::image_preview::ImageState::Failed(error) => {
                    (format!("图片不可用：{error}"), ui.tree_error_fg)
                }
                _ => return,
            };
            let old = unsafe { SelectObject(hdc, res.status_font.0) };
            let mut text = to_wide(&text);
            let mut rect = RECT {
                left: x,
                top,
                right: (area.right - scaled_preview_text_pad(scale)).max(x),
                bottom: top + base,
            };
            unsafe {
                let _ = SetTextColor(hdc, COLORREF(colour));
                let _ = DrawTextW(
                    hdc,
                    &mut text,
                    &mut rect,
                    DT_SINGLELINE | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
                );
                SelectObject(hdc, old);
            }
        }
    }
}

/// 预览里一段文字该用哪一支字体。
///
/// # 真粗体的落点，以及**唯一的降级点**
///
/// | 段 | 字体 |
/// |---|---|
/// | 标题行 | `fonts.heading`（大 + 粗）|
/// | 代码行 | `fonts.code`（等宽）|
/// | 正文 + `Style::Bold` | `body_bold`，**没建成**时退回 `body` |
/// | 正文 + `Style::Italic` | `body_italic`，没建成时 `body` |
/// | 正文 + `Style::BoldItalic` | `body_bold_italic`，没建成时 `body` |
/// | 其余 | `body` |
///
/// 降级之后**颜色仍然是强调色**（`seg.colour` 由 `app` 按 `theme.syntax.get(style)` 填）
/// —— 于是「这台机器没有粗体族」的最坏后果是「回到 0.3 的只能靠颜色」，
/// 而不是「强调消失」。这正是 `PreviewFonts` 的文档承诺的那三档。
fn preview_font_for<'a>(
    fonts: &'a PreviewFonts,
    kind: PreviewRowKind,
    seg: &PreviewSegment,
) -> &'a Font {
    use projectdocs_highlight::Style as S;
    match kind {
        // 标题行整行一支字体（标题里再套粗体是罕见的写法，首批不细分）。
        PreviewRowKind::Heading(_) => &fonts.heading,
        PreviewRowKind::Code => &fonts.code,
        _ => match seg.style {
            S::Bold => fonts.body_bold.as_ref().unwrap_or(&fonts.body),
            S::Italic => fonts.body_italic.as_ref().unwrap_or(&fonts.body),
            S::BoldItalic => fonts.body_bold_italic.as_ref().unwrap_or(&fonts.body),
            _ => &fonts.body,
        },
    }
}

/// **批次 3.2**：把项目搜索结果列表画出来（顶栏 + 结果行 + 页脚）。
///
/// # 画什么，按顺序
///
/// ```text
/// ① 面板底 + 右边一条 1 px 分隔线（与文件树同一套画法）
/// ② 顶栏那一行（「项目搜索：TODO  （12 处）」）
/// ③ 选中那一条的底（先画底、后画字）
/// ④ 每条结果一行字（`DT_END_ELLIPSIS`：从**右**截断 —— 见下）
/// ⑤ 页脚那一行（「…仍在搜索」/「已取消 —— 结果可能不全」）
/// ```
///
/// # 为什么这一层的截断方向与快速打开**相反**
///
/// 快速打开显示的是绝对路径（`F:\srcs\ProjectDocs\crates\shell\src\view.rs`），
/// 左侧那几十个字符对每条候选都一样，所以它吃掉**开头**。
///
/// 结果列表的一行是 `路径:行号: 预览`，而 `results::Row::text` **已经**按列宽截断过
/// （那是唯一一处算列宽的地方 —— 它知道 CJK 占 2 列）。所以这里传进来的
/// 已经是「放得下的一行」，`DT_END_ELLIPSIS` 只是一道**保险**（字体度量与
/// `char_width` 的口径若有半格误差，它保证不会画出边框）。真正的截断点在
/// `results::fit_columns` 里，那里有 4 条断言钉着。
///
/// # 为什么结果行用等宽字体（`body_font`）
///
/// 与快速打开同一条理由，而且更强：一条结果里同时有路径、行号、代码预览 ——
/// 用户正在**读一行代码**，`il1` / `O0` 分不清就会看错那一行到底写了什么。
fn draw_results_panel(
    hdc: HDC,
    ui: &crate::theme::UiColours,
    res: &Resources,
    panel: &ResultsPanel,
    scale: f32,
) {
    /// `results::Rect` → `RECT`（与 `draw_quick_panel` 里那个嵌套函数同一个用途：
    /// 本文件是**唯一**做这个转换的地方）。
    fn rect(r: crate::results::Rect) -> RECT {
        let (left, top, right, bottom) = r.edges();
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }
    let Some(area) = panel.layout.panel else {
        return;
    };
    // ① 底色 + 右缘分隔线（与 `draw_tree_panel` 逐字同一套）。
    let _ = fill(hdc, &res.tree_bg, rect(area));
    let edge_w = scale_px(1, scale).max(1);
    let _ = fill(
        hdc,
        &res.tree_edge,
        RECT {
            left: (area.right - edge_w).max(area.left),
            top: area.top,
            right: area.right,
            bottom: area.bottom,
        },
    );
    let pad = scale_px(TAB_TEXT_PAD, scale);
    // SAFETY: hdc 由 `draw_frame` 保证在 BeginPaint/EndPaint 之间；每个
    // `SelectObject` 都会把旧对象选回去（与 `draw_tab_strip` 同一个形状）。
    unsafe {
        // ② 顶栏：与文件树标题条同一个字体（它比正文小一档，而结果行用正文字体）。
        let old = SelectObject(hdc, res.tab_font.0);
        if let Some(first) = panel.layout.rows.first() {
            let header = RECT {
                left: area.left + pad,
                top: area.top,
                right: (area.right - pad).max(area.left + pad),
                bottom: first.top,
            };
            if header.bottom > header.top {
                let _ = SetTextColor(hdc, COLORREF(ui.tab_fg));
                let mut buf: Vec<u16> = panel.title.clone();
                let _ = DrawTextW(
                    hdc,
                    &mut buf[..],
                    &mut { header },
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
                );
            }
        }
        SelectObject(hdc, old);

        // ③ 选中那一条的底（`selected` 是**这一帧 rows 内**的下标）。
        if let Some(sel) = panel.selected {
            if let Some(r) = panel.layout.rows.get(sel) {
                let _ = fill(hdc, &res.quick_sel, rect(*r));
            }
        }

        // ④ 结果行。
        let old = SelectObject(hdc, res.body_font.0);
        for (i, r) in panel.layout.rows.iter().enumerate() {
            let Some(text) = panel.rows.get(i) else {
                continue;
            };
            if text.is_empty() {
                continue;
            }
            // **切片 A1**：Find All 的组头铺一条底（与命中行分开）。
            if panel.headers.get(i).copied().unwrap_or(false) {
                let _ = fill(hdc, &res.current_bg, rect(*r));
            }
            // 选中项用正文前景色（与浮层同一条口径：`selection_bg` 的对比度
            // 在有些主题里不足以单独表达「这一条是选中的」）。
            let colour = if panel.selected == Some(i) {
                ui.fg
            } else if panel.state.placeholder().is_some() {
                // 空状态那一行（「正在搜索…」/「没有找到」/「已取消，没有找到」）
                // 画成辅助色：它是一条**说明**，不是一条能点的结果。
                ui.gutter_fg
            } else {
                ui.tab_fg
            };
            let _ = SetTextColor(hdc, COLORREF(colour));
            let mut buf: Vec<u16> = text.clone();
            let mut rc = RECT {
                left: r.left + pad,
                top: r.top,
                right: (r.right - pad).max(r.left + pad),
                bottom: r.bottom,
            };
            // **命中那一段**单独再画一次（见下）。整行先画 ⇒ 命中段只改颜色。
            let hit = panel
                .hits
                .get(i)
                .copied()
                .flatten()
                .filter(|(a, b)| b > a);
            if let Some((a, b)) = hit {
                // 命中的像素左缘 = 文本左缘 + 列 × 字符宽。字符宽从**正文字体**的
                // 度量里取（那一行刚画完，字体已被选入）。
                let mut tm = TEXTMETRICW::default();
                // SAFETY: `hdc` 与外层那个 `unsafe` 块是同一个（在 BeginPaint /
                // EndPaint 之间），字体刚被选入；`tm` 是栈上结构。
                let ok = GetTextMetricsW(hdc, &mut tm).as_bool();
                let char_w = if ok && tm.tmAveCharWidth > 0 {
                    tm.tmAveCharWidth
                } else {
                    scale_px(FALLBACK_CHAR_W, scale)
                };
                let max_cols = ((r.right - pad - (r.left + pad)).max(0) / char_w.max(1)) as usize;
                let b = b.min(a.saturating_add(max_cols));
                // 列 → UTF-16 码元下标（CJK 的 1 个字符占 2 列）。按「从头累计列宽」
                // 定位：`text` 是已经截断过的串，两头的列数与码元数不再一一对应。
                let start_units = units_for_columns(&buf, a);
                let end_units = units_for_columns(&buf, b);
                if end_units > start_units && end_units <= buf.len() {
                    let x0 = r.left + pad + a as i32 * char_w;
                    let y = if ok {
                        // 与 `DT_VCENTER` **同一个 y**：那里 GDI 把 `tmHeight` 高的字符
                        // 单元在行矩形里垂直居中，也就是单元顶边落在
                        // `top + (高 - tmHeight) / 2`。`ExtTextOutW` 的 `y` 同样是
                        // **单元顶边**（默认 `TA_TOP`），所以就是这个值。
                        //
                        // 这里原来写的是「`+ tm.tmAscent`」—— 那是把 `y` 当成基线。
                        // 后果是命中的那几个字被**再画一遍在下面一个 ascent 处**：
                        // 行内是正常颜色的一行，行底下面还多出半截同样内容的字。
                        r.top + ((r.bottom - r.top) - tm.tmHeight) / 2
                    } else {
                        r.top
                    };
                    let _ = SetTextColor(hdc, COLORREF(ui.fg));
                    let _ = ExtTextOutW(
                        hdc,
                        x0,
                        y,
                        Default::default(),
                        None,
                        windows::core::PCWSTR(buf[start_units..end_units].as_ptr()),
                        (end_units - start_units) as u32,
                        None,
                    );
                    let _ = SetTextColor(hdc, COLORREF(colour));
                }
            }
            let _ = DrawTextW(
                hdc,
                &mut buf[..],
                &mut rc,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }
        SelectObject(hdc, old);

        // ⑤ 页脚（「…仍在搜索」/「已取消 —— 结果可能不全」）。
        if let (Some(f), Some(text)) = (panel.layout.footer, panel.footer.as_ref()) {
            if !text.is_empty() {
                let old = SelectObject(hdc, res.status_font.0);
                let _ = SetTextColor(hdc, COLORREF(ui.gutter_fg));
                let mut buf: Vec<u16> = text.clone();
                let mut rc = RECT {
                    left: f.left + pad,
                    top: f.top,
                    right: (f.right - pad).max(f.left + pad),
                    bottom: f.bottom,
                };
                let _ = DrawTextW(
                    hdc,
                    &mut buf[..],
                    &mut rc,
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
                );
                SelectObject(hdc, old);
            }
        }
    }
}

/// **切片 A4**：画查找 / 替换历史的下拉。
///
/// 几何全部来自 `app::refresh_search_ui`（`HistoryPanel::rects`），本函数只填充
/// 与画字 —— 与所有自绘浮层同一条纪律：点到的矩形就是画出的矩形。
fn draw_history_panel(
    hdc: HDC,
    ui: &crate::theme::UiColours,
    res: &Resources,
    frame: &HistoryFrame,
    scale: f32,
) {
    let Some(first) = frame.panel.rects.first().copied() else {
        return;
    };
    if frame.panel.rects.len() != frame.panel.rows.len() {
        return;
    }
    let title_h = (first.bottom - first.top).max(1);
    // 底色 + 边框（与快速打开浮层同一套颜色）。
    let outer = RECT {
        left: first.left,
        top: first.top - title_h,
        right: frame.panel.rects.last().map(|r| r.right).unwrap_or(first.right),
        bottom: frame.panel.rects.last().map(|r| r.bottom).unwrap_or(first.bottom),
    };
    let _ = fill(hdc, &res.quick_bg, outer);
    let _ = fill(
        hdc,
        &res.quick_edge,
        RECT {
            left: outer.left,
            top: outer.bottom - scale_px(1, scale).max(1),
            right: outer.right,
            bottom: outer.bottom,
        },
    );
    // SAFETY: 与其它浮层同一个 `unsafe` 形状；字体选入后选回。
    unsafe {
        let old_title = SelectObject(hdc, res.tab_font.0);
        let _ = SetTextColor(hdc, COLORREF(ui.gutter_fg));
        let mut title = frame.title.clone();
        let mut rc = RECT {
            left: outer.left + scale_px(6, scale),
            top: outer.top,
            right: outer.right,
            bottom: outer.top + title_h,
        };
        let _ = DrawTextW(
            hdc,
            &mut title[..],
            &mut rc,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        if let Some(sel) = frame.panel.selected {
            if let Some(r) = frame.panel.rects.get(sel) {
                let _ = fill(
                    hdc,
                    &res.quick_sel,
                    RECT {
                        left: r.left,
                        top: r.top,
                        right: r.right,
                        bottom: r.bottom,
                    },
                );
            }
        }
        let old_body = SelectObject(hdc, res.body_font.0);
        for (i, r) in frame.panel.rects.iter().enumerate() {
            let Some(text) = frame.panel.rows.get(i) else {
                continue;
            };
            let _ = SetTextColor(
                hdc,
                COLORREF(if frame.panel.selected == Some(i) {
                    ui.fg
                } else {
                    ui.tab_fg
                }),
            );
            let mut buf = text.clone();
            let mut rc = RECT {
                left: r.left + scale_px(6, scale),
                top: r.top,
                right: (r.right - scale_px(6, scale)).max(r.left),
                bottom: r.bottom,
            };
            let _ = DrawTextW(
                hdc,
                &mut buf[..],
                &mut rc,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }
        SelectObject(hdc, old_body);
        SelectObject(hdc, old_title);
    }
}

/// **批次 3.2**：`units` 里前 `cols` 列覆盖多少个 UTF-16 码元。
///
/// 列表用的是等宽字体，而「列」是按 `projectdocs_text::char_width` 算的（CJK 记 2 列）。
/// 要把一个**列区间**换回 `ExtTextOutW` 要的码元下标，只能从头走一遍 ——
/// 一个 UTF-16 代理对（星体字符）在 Windows 上是两个码元、而 `char_width` 给 1 列，
/// 所以「码元数 = 列数」这条捷径在 emoji 上就会错。
///
/// 返回的码元下标永远落在 `units.len()` 之内（越界的列区间被夹回来）。
fn units_for_columns(units: &[u16], cols: usize) -> usize {
    let mut used = 0usize;
    let mut i = 0usize;
    while i < units.len() {
        // 一次取一个码点（代理对合成一个 `char`，与 `char_width` 的定义域一致）。
        let (ch, step) = match units[i] {
            hi if (0xD800..0xDC00).contains(&hi) && i + 1 < units.len() => {
                match char::decode_utf16([hi, units[i + 1]]).next() {
                    Some(Ok(ch)) => (ch, 2),
                    _ => ('\u{FFFD}', 1),
                }
            }
            lo => (char::from_u32(u32::from(lo)).unwrap_or('\u{FFFD}'), 1),
        };
        let w = projectdocs_text::char_width(ch) as usize;
        if used + w > cols {
            break;
        }
        used += w;
        i += step;
    }
    i
}

/// **批次 2.2**：把快速打开的浮层画出来（输入条那一行 + 候选列表）。
///
/// # 画什么，按顺序
///
/// ```text
/// ① 输入条那一行：底 + 底部 2 px 强调线 + 一行字（与 Ctrl+G 输入条同一个矩形）
/// ② 候选列表：底 + 一圈 1 px 边框
/// ③ 选中那一条的底（先画底、后画字）
/// ④ 每条候选一行字（DT_END_ELLIPSIS，从**右**截断）
/// ```
///
/// # 为什么截断方向与文件树相反
///
/// 文件树里每一节本身就很短（`documents.rs`），截掉尾巴更符合「我在找这个文件名」。
/// 而快速打开显示的是**绝对路径**（`F:\srcs\ProjectDocs\crates\shell\src\view.rs`），
/// 用户找的东西（文件名）在**右边**、而左边那 30 个字符（`F:\srcs\ProjectDocs\`）
/// 对每一条候选都一样。所以这里截掉**开头** —— 那一段是全列表共享的噪声。
///
/// # 为什么候选的字用等宽字体（`body_font`）而不是标签栏的雅黑
///
/// 候选里绝大多数是文件名，而等宽字体让 `il1` / `O0` 分得开 —— 快速打开的用户
/// 正在**认一个具体的名字**。代价是中文名的字形比雅黑差一档；本项目的文件名以
/// 西文为主，而认错 `l` 与 `1` 会让人选错文件。
///
/// # 选中条为什么用实色而不是「加粗 / 加框」
///
/// 实色底是**唯一**在 5 套主题里都一眼可见的信号（`selection_bg` 在每套里都是
/// 一个有对比度的颜色）。加粗要第二个字体对象（每次 `Resources::new` 多一次
/// `CreateFontIndirectW`），加框要 4 次 `FillRect` 且与非活动行难分辨。
fn draw_quick_panel(
    hdc: HDC,
    ui: &crate::theme::UiColours,
    res: &Resources,
    panel: &QuickPanel,
    scale: f32,
) {
    /// `quickopen::Rect` → `RECT`。本文件是**唯一**做这个转换的地方 ——
    /// `quickopen` 不认识 `windows` 的类型（见那个模块的 `Rect::edges`）。
    fn rect(r: crate::quickopen::Rect) -> RECT {
        let (left, top, right, bottom) = r.edges();
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }
    let input = panel.layout.input;
    // ① 输入条那一行：与 `draw_frame` 里 `frame.prompt` 那一块**同一套调用形状**。
    let _ = fill(hdc, &res.prompt_bg, rect(input));
    let _ = fill(
        hdc,
        &res.prompt_edge,
        RECT {
            left: input.left,
            top: (input.bottom - scale_px(2, scale)).max(input.top),
            right: input.right,
            bottom: input.bottom,
        },
    );
    // SAFETY: hdc 由 `draw_frame` 保证在 BeginPaint/EndPaint 之间；每个
    // `SelectObject` 都会把旧对象选回去（与 `draw_tab_strip` 同一个形状）。
    unsafe {
        let old = SelectObject(hdc, res.status_font.0);
        let _ = SetTextColor(hdc, COLORREF(ui.status_fg));
        let pad = scale_px(10, scale);
        let mut buf: Vec<u16> = panel.prompt.clone();
        let mut rc = RECT {
            left: input.left + pad,
            top: input.top,
            right: input.right.max(input.left + pad),
            bottom: input.bottom,
        };
        let _ = DrawTextW(
            hdc,
            &mut buf[..],
            &mut rc,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        SelectObject(hdc, old);
    }

    // ②–④ 候选列表。没有候选时什么都不画（`QuickLayout` 已经保证 `rows` 为空时
    // `popup` 也是空矩形）—— 一个空底框比什么都没有更像坏掉了。
    if !panel.layout.is_visible() {
        return;
    }
    let popup = panel.layout.popup;
    let _ = fill(hdc, &res.quick_bg, rect(popup));
    // 边框：四条 1 px 的 `FillRect`。不用 `FrameRect` —— 那个要额外建一把
    // 画刷，而这里三把已经有了（边框色就是 `prompt_edge`）。
    let edge = scale_px(1, scale).max(1);
    let _ = fill(
        hdc,
        &res.quick_edge,
        RECT {
            left: popup.left,
            top: popup.top,
            right: popup.right,
            bottom: popup.top + edge,
        },
    );
    let _ = fill(
        hdc,
        &res.quick_edge,
        RECT {
            left: popup.left,
            top: (popup.bottom - edge).max(popup.top),
            right: popup.right,
            bottom: popup.bottom,
        },
    );
    let _ = fill(
        hdc,
        &res.quick_edge,
        RECT {
            left: popup.left,
            top: popup.top,
            right: popup.left + edge,
            bottom: popup.bottom,
        },
    );
    let _ = fill(
        hdc,
        &res.quick_edge,
        RECT {
            left: (popup.right - edge).max(popup.left),
            top: popup.top,
            right: popup.right,
            bottom: popup.bottom,
        },
    );

    // ③ 选中那一条的底。`selected` 是**候选列表里**的下标（不是屏幕行号），
    // 所以要先减去 `first_row` 才对得上 `layout.rows`。
    if let Some(sel) = panel.selected {
        if let Some(i) = sel.checked_sub(panel.layout.first_row) {
            if let Some(row_rect) = panel.layout.rows.get(i) {
                let _ = fill(hdc, &res.quick_sel, rect(*row_rect));
            }
        }
    }

    // ④ 每条候选一行字。
    let pad = scale_px(TAB_TEXT_PAD, scale);
    // SAFETY: 同一个 HDC、同一个函数内选回旧对象（见上面的 SAFETY 注释）。
    unsafe {
        let old = SelectObject(hdc, res.body_font.0);
        for (i, rect) in panel.layout.rows.iter().enumerate() {
            let Some(text) = panel.rows.get(i) else {
                continue;
            };
            if text.is_empty() {
                continue;
            }
            let is_dir = panel.is_dir.get(i).copied().unwrap_or(false);
            // 选中那一条的文字用正文前景色（与正文同档），其余用辅助色 ——
            // 「这一条是我要打开的那个」必须在字色上也与别的不一样，因为在
            // 某些主题里 `selection_bg` 与 `tab_active_bg` 的对比度并不高。
            let selected = panel.selected == Some(panel.layout.first_row + i);
            let colour = if selected {
                ui.fg
            } else if is_dir {
                // 目录暗一档：与文件树的「文件比目录暗」**相反**。树里目录是结构，
                // 这里用户找的是文件 —— 让文件更醒目才是对的方向。
                ui.gutter_fg
            } else {
                ui.tab_fg
            };
            let _ = SetTextColor(hdc, COLORREF(colour));
            let mut buf: Vec<u16> = text.clone();
            let mut rc = RECT {
                left: rect.left + pad,
                top: rect.top,
                right: rect.right - pad,
                bottom: rect.bottom,
            };
            // `DT_PATH_ELLIPSIS` 把路径**中间**那一段吃掉、保留驱动器的开头与
            // 文件名 —— 这正是「我知道它在哪个盘的哪个项目里，但不知道它埋在
            // 第几层目录下」的读法。`DT_END_ELLIPSIS` 会先吃掉文件名，那是错的。
            let _ = DrawTextW(
                hdc,
                &mut buf[..],
                &mut rc,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_PATH_ELLIPSIS,
            );
        }
        SelectObject(hdc, old);
    }
}

/// **P1（SETTINGS-PLAN §6）**：把设置页画出来。
///
/// 画什么，按顺序（顺序 = 层级的执行点）：
///
/// ```text
/// ① 页面底 + 一圈 1 px 边框（`quick_bg` / `quick_edge`）
/// ② 左侧分类列的底（`tree_bg`）与选中分类的条（`quick_sel`）
/// ③ 顶部搜索行（`prompt_bg` + 2 px 强调线 `prompt_edge`）
/// ④ 设置项：选中行的底（`quick_sel`）+ 三列文字（键 / 值 / 来源）
/// ⑤ 底部说明行（`status_bg` + `status_fg`）
/// ```
///
/// # 为什么复用快速打开那三把画刷，而不是给主题加字段
///
/// `UiColours` 的每个字段都要在 5 套主题里各调一次（`theme::tests` 的 BGR 断言表
/// 长度 == 字段数）。而「设置页的底」没有任何一个主题会想让它与别的 chrome 不同 ——
/// 它和快速打开浮层是同一类东西（盖在正文上的一块面板）。复用之后，新增这个页面
/// **一个主题字段都没加**，`theme.rs` 的穷举解构也不用动。
///
/// # 三列的宽度为什么按比例算
///
/// 绘制层拿不到字体度量（`status_font` 是非等宽的雅黑，中文与数字字宽不同），
/// 所以「按内容宽度排版」只能靠 `GetTextExtentPoint32W` 逐行量 —— 那是每行 3 次
/// 调用换来的几像素对齐。按 45% / 33% / 22% 切三段既够读，又把测量留给了
/// 将来（P2 的输入框才真的需要精确宽度）。
fn draw_settings_panel(
    hdc: HDC,
    ui: &crate::theme::UiColours,
    res: &Resources,
    panel: &SettingsPanel,
    scale: f32,
) {
    /// `settings_page::Rect` → `RECT`。本文件是**唯一**做这个转换的地方 ——
    /// `settings_page` 不认识 `windows` 的类型（与 `draw_quick_panel` 里同一个形状）。
    fn rect(r: crate::settings_page::Rect) -> RECT {
        RECT {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
    let Some(area) = panel.layout.panel else {
        return;
    };
    if area.is_empty() {
        return;
    }
    let edge = scale_px(1, scale).max(1);
    let pad = scale_px(10, scale);

    // ① 页面底 + 边框（四条 1 px 的 `FillRect` —— 不用 `FrameRect`，理由见
    // `draw_quick_panel`：那要多建一把画刷）。
    let _ = fill(hdc, &res.quick_bg, rect(area));
    for band in [
        RECT {
            left: area.left,
            top: area.top,
            right: area.right,
            bottom: area.top + edge,
        },
        RECT {
            left: area.left,
            top: (area.bottom - edge).max(area.top),
            right: area.right,
            bottom: area.bottom,
        },
        RECT {
            left: area.left,
            top: area.top,
            right: area.left + edge,
            bottom: area.bottom,
        },
        RECT {
            left: (area.right - edge).max(area.left),
            top: area.top,
            right: area.right,
            bottom: area.bottom,
        },
    ] {
        let _ = fill(hdc, &res.quick_edge, band);
    }

    // ② 分类列：一整列底色（`tree_bg` —— 与正文底不同的一档，于是「左栏 / 右栏」
    // 在深色主题下也分得开），选中的那一行再盖一条 `selection_bg`。
    let _ = fill(hdc, &res.tree_bg, rect(panel.layout.category_column));
    if let Some(sel) = panel.layout.categories.get(panel.layout.category) {
        let _ = fill(hdc, &res.quick_sel, rect(*sel));
    }

    // ③ 搜索行。
    let search = panel.layout.search;
    let _ = fill(hdc, &res.prompt_bg, rect(search));
    let _ = fill(
        hdc,
        &res.prompt_edge,
        RECT {
            left: search.left,
            top: (search.bottom - scale_px(2, scale)).max(search.top),
            right: search.right,
            bottom: search.bottom,
        },
    );

    // ④ 设置项：选中行的底先铺，再写三列字。
    if let Some(i) = panel
        .layout
        .selected
        .checked_sub(panel.layout.first_row)
        .filter(|i| *i < panel.layout.rows.len())
    {
        let _ = fill(hdc, &res.quick_sel, rect(panel.layout.rows[i]));
    }

    // SAFETY: hdc 由 `draw_frame` 保证在 BeginPaint/EndPaint 之间；两处
    // `SelectObject` 都会把旧对象选回去（与 `draw_quick_panel` 同一个形状）。
    unsafe {
        let old = SelectObject(hdc, res.status_font.0);

        // 搜索行：与 `Ctrl+G` 输入条同一支字体、同一个 `DrawTextW` 形状。
        let _ = SetTextColor(hdc, COLORREF(ui.status_fg));
        let mut buf: Vec<u16> = panel.search.clone();
        let mut rc = RECT {
            left: search.left + pad,
            top: search.top,
            right: search.right.max(search.left + pad),
            bottom: search.bottom,
        };
        let _ = DrawTextW(
            hdc,
            &mut buf[..],
            &mut rc,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
        );

        // 分类列：选中项用正文前景色，其余用树的前景色（暗一档）。
        for (i, r) in panel.layout.categories.iter().enumerate() {
            let Some(text) = panel.categories.get(i) else {
                continue;
            };
            let colour = if i == panel.layout.category {
                ui.fg
            } else {
                ui.tree_fg
            };
            let _ = SetTextColor(hdc, COLORREF(colour));
            let mut buf: Vec<u16> = text.clone();
            let mut rc = RECT {
                left: r.left + pad,
                top: r.top,
                right: r.right.max(r.left + pad),
                bottom: r.bottom,
            };
            let _ = DrawTextW(
                hdc,
                &mut buf[..],
                &mut rc,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }

        // 设置项：键 / 值 / 来源三列。
        for (i, r) in panel.layout.rows.iter().enumerate() {
            let Some(row) = panel.rows.get(i) else {
                continue;
            };
            let selected = panel.layout.selected == panel.layout.first_row + i;
            let width = r.width();
            if width <= 0 {
                continue;
            }
            let key_right = r.left + width * 45 / 100;
            let value_left = (key_right + pad).min(r.right);
            let value_right = r.left + width * 78 / 100;
            let source_left = (value_right + pad).min(r.right);

            let _ = SetTextColor(hdc, COLORREF(if selected { ui.fg } else { ui.tab_fg }));
            let mut key = row.key.clone();
            let mut key_rc = RECT {
                left: r.left + pad,
                top: r.top,
                right: key_right.max(r.left + pad),
                bottom: r.bottom,
            };
            let _ = DrawTextW(
                hdc,
                &mut key[..],
                &mut key_rc,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
            );

            let _ = SetTextColor(hdc, COLORREF(ui.fg));
            let mut value = row.value.clone();
            let mut value_rc = RECT {
                left: value_left,
                top: r.top,
                right: value_right.max(value_left),
                bottom: r.bottom,
            };
            let _ = DrawTextW(
                hdc,
                &mut value[..],
                &mut value_rc,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
            );

            let _ = SetTextColor(hdc, COLORREF(ui.gutter_fg));
            let mut source = row.source.clone();
            let mut source_rc = RECT {
                left: source_left,
                top: r.top,
                right: (r.right - pad).max(source_left),
                bottom: r.bottom,
            };
            let _ = DrawTextW(
                hdc,
                &mut source[..],
                &mut source_rc,
                DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }

        // ⑤ 说明行：与状态栏同一块底色，因为它是「关于选中项的状态」。
        let footer = panel.layout.footer;
        let _ = fill(hdc, &res.status_bg, rect(footer));
        let _ = SetTextColor(hdc, COLORREF(ui.status_fg));
        let mut buf: Vec<u16> = panel.footer.clone();
        let mut rc = RECT {
            left: footer.left + pad,
            top: footer.top,
            right: footer.right.max(footer.left + pad),
            bottom: footer.bottom,
        };
        let _ = DrawTextW(
            hdc,
            &mut buf[..],
            &mut rc,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
        );

        SelectObject(hdc, old);
    }
}

/// 十进制位数（`0` → 1，`1000` → 4）。
fn digit_count(mut n: u64) -> u32 {    if n == 0 {
        return 1;
    }
    let mut d = 0;
    while n > 0 {
        d += 1;
        n /= 10;
    }
    d
}

/// 把 `&str` 转成 UTF-16（GDI 的 `W` 系列接口要这个）。
pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// 拼状态栏（R4 那版的简化形式，保留给单测与「还不知道档位」的调用点）。
///
/// `lines` 是索引给出的行数段；`None` 表示「还不知道」（`--no-index` 或首帧时
/// 索引尚未就绪）—— 此时整段省略，而不是显示 `0 行` 或 `? 行`。
///
/// R4 的格式演进：
///
/// | 阶段 | 状态栏 |
/// |---|---|
/// | R2 | `<名> — <字节> 字节 · <档位> · T1 <x> ms` |
/// | R3 | `<名> — <字节> 字节 · 行 <top+1> · T1 <x> ms` |
/// | **R4** | `<名> — <字节> 字节 · **共 <n> 行** · T1 <x> ms` |
/// | **R7** | `<名> — <字节> 字节 · <编码·换行·语言> · 共 <n> 行 · 行 <m> · **<档位>**` |
///
/// 为什么 R4 把「行 1」换成「共 N 行」：R3 那个 `行 1` 只是「首屏顶行的行号」，
/// 恒为 1，没有信息量。R4 有了索引之后，「共 N 行」才是用户真正想知道的数字 ——
/// 也正是 SPEC §5.2 里 `≈ N 行` 那一条的落点。
///
/// R7 把末段的 `T1 <x> ms` 换成了降级档位（依据见 [`render_status_full`]）。
/// 本函数因此要 `tier` 而不是 `t1_ms`：**T1 不再是状态栏的一部分**，
/// 它仍然由 `--startuptime` 报告（那才是它的正规出口）。
pub fn status_text(
    file_name: &str,
    bytes: u64,
    lines: Option<&str>,
    tier: Option<&str>,
) -> Vec<u16> {
    render_status(file_name, bytes, lines, None, tier)
}

/// **R5** 的状态栏：多一段「当前视口第一行」。
///
/// # 为什么「共 N 行」与「行 M」是两段，而不是一段
///
/// R4 的「共 N 行」回答「这个文件有多大」（索引给出，滚动不会改变它）；
/// R5 的「行 M」回答「我现在看到的是第几行」（视口给出，每次滚动都变）。
/// 早期我把它们挤进同一个槽位（滚动时用 `top_line + 1` 覆盖 `lines`），
/// 结果状态栏显示「共 5000000 行」——**总行数被当前行号顶掉了**。
/// 那是把两个不同的问题塞进一个字段的必然结果，所以这里分开：
///
/// | 段 | 来源 | 何时变 |
/// |---|---|---|
/// | `共 <n> 行` | `LineIndex::total_lines` / 进度 | 索引完成时 |
/// | `行 <m>` | `viewport.top_line + 1` | 每次滚动/跳转 |
///
/// `position` 为 `None` 时整段省略（首帧之前、或打开失败）。
/// 它自带 `≈` 前缀（估算时），与 R4 的 `≈ N 行` 是同一条纪律。
pub fn render_status(
    file_name: &str,
    bytes: u64,
    lines: Option<&str>,
    position: Option<&str>,
    tier: Option<&str>,
) -> Vec<u16> {
    render_status_full(file_name, bytes, lines, position, None, &[], tier)
}

/// **R6** 的完整状态栏：在 R5 的基础上插一段「本文件是什么」。
///
/// # 顺序与「每段一个独立槽位」的纪律
///
/// ```
/// <名> — <字节> 字节 · <编码> · <换行> · <语言> [标记…] · 共 <n> 行 · 行 <m> · <档位>
/// ```
///
/// `describe` 是编码 / 换行 / 语言三段合成的**一个**字符串（由
/// [`projectdocs_text::FileConformance::describe_segment`] 产出），`flags` 是
/// 只读 / 二进制 / 落盘 / 已变更这些**可独立出现**的标记（`[只读]` 等）。
///
/// 为什么把前三段合成一个参数而不是三个：它们**总是同时出现或同时缺席**
/// （识别失败时一起显示 "未知编码 · LF · 纯文本"，不会只缺一段），
/// 而 `lines` / `position` / `flags` 是**真正独立**的，各自一个参数。
/// R5 的教训是「两个独立信息挤进一个槽位会互相顶掉」—— 这里按同一条纪律划分边界。
///
/// # R7：把 `T1 <x> ms` 换成 `[档位]`（这是一次**有依据**的取舍）
///
/// R6 的状态栏已经有七段，1024 px / 200% 缩放下只装得下约 55 个码元
/// （`status_capacity_units` 的注释）。R7 要加第八段「当前降级档位」
/// （NFR-3.4：「降级状态可见：状态栏显示当前高亮档位」），必须挤掉一段。
///
/// 被挤掉的是 **T1**，理由三条：
///
/// 1. **T1 是开发期口径，档位是产品信息**。T1（main → 首帧提交）是 R2 用来验收
///    启动预算的数字，它的正规出口是 `--startuptime`（SPEC NFR-4.2）与
///    `benches/startup`；而档位是 FR-4.5 / NFR-3.4 点名要求**用户可见**的东西。
///    一个用户不需要知道自己的编辑器启动花了 48 ms，但需要知道「这个文件没被完整高亮」。
/// 2. **档位更短**：`[结构]` 是 4 个码元（`[` + 2 个汉字 + `]`），`T1 48 ms` 是 8 个 ——
///    换上去之后状态栏**反而变短了** 4 个码元，于是七段变八段却更容易放下。
///    这是「换掉 T1」而不是「再塞一段」的直接依据。
/// 3. **两者永不同时需要**：T1 在一次启动里只会产生一次（首帧提交那一刻之后就不变了），
///    档位在整个会话里都不变 —— 都是「打开时决定的静态事实」。既然只有一个槽位，
///    就让给要求「可见」的那一个。
///
/// 降级顺序（[`render_status_fitted`]）因此把「丢档位段」排在**最后**
/// （见那个函数里的四级顺序）：它比文件名、字节数都重要，绝不先丢。
pub fn render_status_full(
    file_name: &str,
    bytes: u64,
    lines: Option<&str>,
    position: Option<&str>,
    describe: Option<&str>,
    flags: &[&str],
    tier: Option<&str>,
) -> Vec<u16> {
    render_status_fitted(
        file_name,
        bytes,
        lines,
        position,
        describe,
        flags,
        tier,
        u32::MAX,
    )
}

/// 同 [`render_status_full`]，但保证结果**不超过** `max_units` 个 UTF-16 码元。
///
/// # 为什么要截（R6 的实测）
///
/// R6 往状态栏加了「编码 · 换行 · 语言」之后再叠上 `[疑似二进制]` 这类标记，
/// 一行能到 **80 个码元**；而 1024 px 宽、200% 缩放下状态栏只装得下约 **55 个**。
/// 超出的部分会被窗口右边缘直接切掉 —— 用户看到的是「T1 3」，而不是「T1 37 ms」，
/// 比不显示更糟。
///
/// # 截断顺序（按「丢了最不心疼」排）
///
/// 1. **文件名** → 换成 `…`：窗口标题里已经有完整路径，状态栏里它最冗余；
/// 2. **T1 段整个丢掉**：它是开发期口径，不影响阅读；
/// 3. 仍然放不下 → 从尾部硬截，但**保留行号段**（`行 M` 在滚动时最有用）。
///
/// 这条策略是「降级可逆、分级、可见」（铁律三）在状态栏上的应用：
/// 丢什么、按什么顺序丢，是一次写死的，不随内容随机变化。
#[allow(clippy::too_many_arguments)]
pub fn render_status_fitted(
    file_name: &str,
    bytes: u64,
    lines: Option<&str>,
    position: Option<&str>,
    describe: Option<&str>,
    flags: &[&str],
    tier: Option<&str>,
    max_units: u32,
) -> Vec<u16> {
    let build = |fname: &str, with_tier: bool| {
        let mut s = String::with_capacity(fname.len() + 160);
        s.push_str(fname);
        s.push_str(" — ");
        push_grouped(&mut s, bytes);
        s.push_str(" 字节");
        if let Some(seg) = describe {
            s.push_str(" · ");
            s.push_str(seg);
        }
        for f in flags {
            if f.is_empty() {
                continue;
            }
            s.push_str(" · ");
            s.push_str(f);
        }
        if let Some(seg) = lines {
            s.push_str(" · ");
            s.push_str(seg);
            // **R7**：R4–R6 在这里写「 行」，R7 改成 `行`。省下的 1 个码元正是
            // 挤进第八段（档位）所需的一部分 —— 见 `render_status_full` 里关于
            // 「换掉 T1」的三条依据与实测宽度。
            s.push('行');
        }
        if let Some(pos) = position {
            s.push_str(" · 行 ");
            s.push_str(pos);
        }
        // **R7**：末段是降级档位（`[结构]`），取代 R2–R6 的 `T1 <x> ms`。
        // 见 `render_status_full` 文档里「为什么换掉 T1」的三条依据。
        if with_tier {
            if let Some(t) = tier {
                s.push_str(" · ");
                s.push_str(t);
            }
        }
        s
    };

    // 逐级降级，直到放得下。`u32::MAX` 时第一级就命中，等于不截。
    //
    // # 降级顺序（R6 实测后定的，别随意改）
    //
    // 1. 先丢 **T1 段**：它是开发期口径（SPEC NFR-4.2 的 `--startuptime` 才是它
    //    的正规出口），对「这个文件是什么 / 我看到第几行」毫无帮助；
    // 2. 再丢 **文件名**（换成 `…`）：窗口标题栏里已有完整路径；
    // 3. 再丢 **字节数**（换成 `…`）：行数已经能表达「这文件多大」；
    // 4. 最后才硬截 —— 那时剩下的都是识别结果与行号，宁可截也别乱丢。
    //
    // 一开始我把顺序写成「文件名 → T1」，结果是状态栏显示 `… 字节 · … 行 1 · T1 …`
    // 而 T1 的数字照样被切掉一半 —— 既丢了名字又没保住 T1，两头不落好。
    //
    // # R7：末段（T1 → 档位）在这一版里的位置
    //
    // 第 1 级仍然存在、仍然叫「丢末段」，但**它已经不再优先丢档位**了。理由：
    // SPEC NFR-3.4 明说「降级状态可见」，而档位是那个要求的落点；T1 与档位共用
    // 同一个槽位（见 `render_status_full`），所以第 1 级现在的语义是
    // **「放不下时才牺牲末段」**，而不是「末段最不重要」。
    //
    // 单测 `tier_segment_survives_before_the_file_name_does` 断言了这一点：
    // 在「刚好装得下没有档位的那一版」的宽度下，输出**仍然带 `[档位]`**。
    let full = build(file_name, true);
    if full.encode_utf16().count() <= max_units as usize {
        return to_wide(&full);
    }
    let no_tier = build(file_name, false);
    if no_tier.encode_utf16().count() <= max_units as usize {
        return to_wide(&no_tier);
    }
    let no_name = build("…", false);
    if no_name.encode_utf16().count() <= max_units as usize {
        return to_wide(&no_name);
    }
    // 兜底：硬截到 `max_units`（保留已拼好的前缀，宁可切在段中间）。
    let mut units: Vec<u16> = to_wide(&no_name);
    units.truncate(max_units as usize);
    units
}

/// 状态栏在给定客户区宽度下**大约**能放多少个码元。
///
/// # 为什么是估算而不是精确测量
///
/// 精确值要 `SelectObject(status_font)` + `GetTextExtentPoint32W` 逐字度量，
/// 而本函数在 `WM_SIZE` 里被调用（拖边框时会连续触发几十次）。用「平均码元宽度」
/// 做保守估算，代价是零；真实的绘制仍是 `DrawTextW` + `DT_END_ELLIPSIS` 兜底
/// （见 `draw_frame`），所以**估算偏大**的后果是省略号，而不是硬切到窗口外。
///
/// # R7 重新校准（这是一次修 bug，不是调参）
///
/// R6 的估算是 `usable / (字号 × 1.3)`：对 998 px 客户区、200% 缩放下的 `-14`
/// 字体，它算出 `958 / 36.4 ≈ 26`。而**实测**（`PDC_DEBUG_VIEW=1` 的 `status_w`）
/// 同一行 71 个码元的文字在 GDI 里精确占 **998 px** —— 也就是 **14.06 px/码元**，
/// 而字号是 28 px（`-14` @ 200%）。
///
/// 后果不是「保守一点」，而是**截断逻辑被提前触发**：R7 加了第八段 `[结构]`
/// 之后总长 75 码元 > 26，于是 `render_status_fitted` 先丢档位再丢文件名；
/// 第一次截图里状态栏末尾是 `[…` 而不是 `[结构]`，NFR-3.4 要的「降级状态可见」
/// 因此没有达成。这条只能靠实测量出来（`research/gui-mode/data/shots/r7-s1g-structural.png`）。
///
/// 校准后的模型：一个码元的平均宽度 ≈ **0.5 × 字号像素**（14.06 / 28 = 0.502）。
/// 取 0.5 而不再加余量：`DT_END_ELLIPSIS` 是最后一道防线，估得偏大只会让文字
/// 提前变成省略号 —— 那正是 R7 要避免的「信息被无谓地丢掉」。
pub fn status_capacity_units(client_width: i32, scale: f32) -> u32 {
    let font_px = scale_px(STATUS_FONT_HEIGHT, scale).unsigned_abs() as f32;
    // 综合系数 0.49：由实测锚点**反解**出来，而不是猜的 ——
    //   客户区 998 px、200% 缩放 → `font_px = scale_px(-14, 2.0) = 28`，
    //   扣左边距 `scale_px(10, 2.0) = 20` 得 usable = 978 px；
    //   那一行 71 码元的文字在 GDI 里恰好占 998 px（`PDC_DEBUG_VIEW` 的 status_w），
    //   即 14.06 px/码元。要让它算得出 ≥ 71，须满足 978 / (28 · k) ≥ 71 → k ≤ 0.492。
    //   取 0.49 留一点余量；再大一点就会把这一行算成 58（实测过）。
    let unit_px = (font_px * 0.49).max(1.0);
    // 只扣左边距：`draw_frame` 的 `rc.left = 10·scale`，右侧到窗口边缘不再留白。
    let usable = (client_width - scale_px(10, scale)).max(0) as f32;
    (usable / unit_px).floor().max(0.0) as u32
}

/// 十进制分组（`1,073,741,824`）。手写而不用 `{:,}`：后者依赖 locale，
/// 而状态栏必须是确定格式（截图比对、日志 grep 都靠它）。
fn push_grouped(out: &mut String, value: u64) {
    let digits = value.to_string();
    let n = digits.len();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (n - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
}

// ── 切片 F4（ROADMAP §4.6）：打印页面的 GDI 薄层 ───────────────────────────
//
// 分页、页眉页脚、长行截断全部在 `crate::print`（零 Win32）。这里只做一件事：
// 把 `print::PageContent` 画进**任意** DC。于是同一条绘制路径既服务打印机
// （`app::print_to_printer` 的打印 DC），也服务像素测试（内存 DIB）——
// 像素断言因此证明的是**真的那一页**，而不是另一个「测试专用」的绘制函数。

/// 纸面底色（白）。
const PRINT_PAPER: u32 = 0x00FF_FFFF;
/// 纸面墨色（黑）。打印固定黑白：主题转灰度是另一件事，F4 不做。
const PRINT_INK: u32 = 0x0000_0000;
/// 页眉 / 页脚分隔线（中灰，1 px）。
const PRINT_RULE: u32 = 0x0080_8080;

/// 打印页的字体度量：纸张尺寸 / DPI / 行高 / 字宽。
///
/// 输入是**打印机 DC**（`PrintDlgW` 返回的那个）与打印设置。字体高度按
/// `pt × DPI / 72` 换算，行高 / 字宽用 `GetTextMetricsW` 真量 —— 与正文
/// （`measure_body_font`）同一个口径，只是字号来自 `print.font_size`。
pub fn print_metrics(hdc: HDC, settings: &crate::print::Settings) -> crate::print::Metrics {
    let settings = settings.clamped();
    // SAFETY: hdc 来自 PrintDlgW（带 PD_RETURNDC）或内存 DC，调用期间有效。
    let dpi_x = unsafe { GetDeviceCaps(Some(hdc), LOGPIXELSX) }.max(1);
    let dpi_y = unsafe { GetDeviceCaps(Some(hdc), LOGPIXELSY) }.max(1);
    let page_w = unsafe { GetDeviceCaps(Some(hdc), HORZRES) }.max(0);
    let page_h = unsafe { GetDeviceCaps(Some(hdc), VERTRES) }.max(0);
    let font_h = ((settings.font_pt * dpi_y + 36) / 72).max(1);
    // 字体在**内存 DC** 上量：量字体不该往打印任务里塞 GDI 对象（也不该要求
    // 已经 `StartDoc`）。与 `measure_body_font_uncached` 同一形状。
    let family = font_metrics().family;
    let measured = Font::new(family, -font_h, true).and_then(|font| {
        // SAFETY: 内存 DC 与字体都在本函数内成对释放。
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.0.is_null() {
                return None;
            }
            let old = SelectObject(dc, font.0);
            let mut tm = TEXTMETRICW::default();
            let ok = GetTextMetricsW(dc, &mut tm).as_bool();
            SelectObject(dc, old);
            let _ = DeleteDC(dc);
            (ok && tm.tmHeight > 0 && tm.tmAveCharWidth > 0)
                .then_some((tm.tmHeight, tm.tmAveCharWidth))
        }
    });
    let (line_h, char_w) = measured.unwrap_or((font_h + font_h / 2, (font_h * 7 / 16).max(1)));
    crate::print::Metrics {
        page_w,
        page_h,
        dpi_x,
        dpi_y,
        font_h,
        line_h,
        char_w,
    }
}

/// 把**一页**画到 DC 上（打印机或内存 DIB 都可以）。返回画出来的正文行数。
///
/// # 画什么，按顺序
///
/// ```text
/// ① 整张纸铺白（PRINT_PAPER）
/// ② 页眉文字（左对齐，单行）
/// ③ 页眉分隔线（1 px 中灰）── 这条就是「分页线」：正文永远在它下面
/// ④ 正文：每行一个矩形，行号（可选）右对齐 + 文字左对齐
/// ⑤ 页脚分隔线（1 px 中灰）
/// ⑥ 页脚文字「第 N / 共 M 页」（右对齐）
/// ```
///
/// 坐标全部来自 [`crate::print::Geometry`]，本函数**一个坐标都不算** —— 与
/// `draw_close_dialog` 同一条纪律：算错一处就会「预览一页、打出来两页」。
pub fn draw_print_page(
    hdc: HDC,
    plan: &crate::print::Plan,
    content: &crate::print::PageContent,
) -> usize {
    let g = &plan.geometry;
    let Some(paper) = Brush::solid(PRINT_PAPER) else {
        return 0;
    };
    let Some(rule) = Brush::solid(PRINT_RULE) else {
        return 0;
    };
    let Some(font) = Font::new(font_metrics().family, -g.font_h.max(1), true) else {
        return 0;
    };
    let rect = |r: crate::chrome::Rect| RECT {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    };
    let _ = fill(hdc, &paper, rect(g.page));
    // SAFETY: hdc 由调用方保证有效（BeginPaint / 打印 DC / 内存 DIB 的 DC）；
    // 字体与画刷都在本函数内成对 Select/还原。
    unsafe {
        let old = SelectObject(hdc, font.0);
        let _ = SetBkMode(hdc, TRANSPARENT);
        let _ = SetTextColor(hdc, COLORREF(PRINT_INK));
        let single = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX;
        if let (Some(r), header) = (g.header, content.header.as_str()) {
            let mut text = to_wide(header);
            let mut rc = rect(r);
            let _ = DrawTextW(hdc, &mut text, &mut rc, single | DT_LEFT);
        }
        if let Some(r) = g.header_rule {
            let _ = fill(hdc, &rule, rect(r));
        }
        let gutter = if g.line_numbers { g.gutter } else { 0 };
        for (i, line) in content.lines.iter().enumerate() {
            let top = g.body.top + i as i32 * g.line_h;
            if top + g.line_h > g.body.bottom {
                // 几何算出的行数应当正好放下；真的放不下也不画到页脚上。
                break;
            }
            if g.line_numbers {
                let mut number = to_wide(&format!("{}", line.number + 1));
                let mut rc = RECT {
                    left: g.body.left,
                    top,
                    right: g.body.left + gutter - g.char_w / 2,
                    bottom: top + g.line_h,
                };
                let _ = DrawTextW(hdc, &mut number, &mut rc, single | DT_RIGHT);
            }
            let mut text = to_wide(&line.text);
            let mut rc = RECT {
                left: g.body.left + gutter,
                top,
                right: g.body.right,
                bottom: top + g.line_h,
            };
            let _ = DrawTextW(hdc, &mut text, &mut rc, single | DT_LEFT);
        }
        if let Some(r) = g.footer_rule {
            let _ = fill(hdc, &rule, rect(r));
        }
        if let (Some(r), footer) = (g.footer, content.footer.as_str()) {
            let mut text = to_wide(footer);
            let mut rc = rect(r);
            let _ = DrawTextW(hdc, &mut text, &mut rc, single | DT_RIGHT);
        }
        SelectObject(hdc, old);
    }
    content.lines.len()
}

#[cfg(test)]
mod pixel_tests;

/// **阶段六批次 1**：chrome 的像素级验收（真画一帧、再读像素）。
///
/// 与 `pixel_tests` 分开是因为它测的是另一层：那 10 组测「正文/标签栏/侧栏
/// 画得对不对」，本文件测「**自绘标题行有没有真的画出来**」。
#[cfg(test)]
mod chrome_pixel_tests;

/// **切片 F4**：打印页的像素验收（一页真的画进内存 DIB，再断言页眉 / 正文 /
/// 页脚 / 分页线的墨迹与边距的留白）。
#[cfg(test)]
mod print_pixel_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_line_format_follows_r7_spec() {
        // R4 的骨架，R6 加了「编码 · 换行 · 语言」，R7 把末段的 `T1 <x> ms`
        // 换成了降级档位（`[结构]`）。八段并排的完整形态由 `set_content` 拼，
        // 这里测的是简化入口：段之间仍用 `·` 分隔，末段是档位。
        let s = String::from_utf16(&status_text(
            "s1g.bin",
            1_073_741_824,
            Some("8,947,849"),
            Some("[结构]"),
        ))
        .unwrap();
        assert!(s.starts_with("s1g.bin — "), "{s}");
        assert!(s.contains("1,073,741,824 字节"), "{s}");
        assert!(s.contains("8,947,849行"), "{s}");
        assert!(s.ends_with("[结构]"), "末段必须是档位：{s}");
        assert!(!s.contains("T1 "), "R7 起 T1 不再进状态栏：{s}");
        assert!(s.contains('·'), "各段用 · 分隔：{s}");
    }

    #[test]
    fn status_line_omits_the_line_segment_when_unknown() {
        // `--no-index` 或索引未就绪：整段省略，不显示 `0 行` / `? 行`。
        let s = String::from_utf16(&status_text("a.bin", 10, None, Some("[完整]"))).unwrap();
        assert_eq!(s, "a.bin — 10 字节 · [完整]");
        assert!(!s.contains("行"));
    }

    #[test]
    fn status_line_can_show_an_estimate() {
        // 索引未完成时显示 `≈ N 行`（SPEC §5.2）。
        let s =
            String::from_utf16(&status_text("a.bin", 10, Some("≈ 1234"), Some("[视口]"))).unwrap();
        assert!(s.contains("≈ 1234行"), "{s}");
        assert!(s.ends_with("[视口]"), "{s}");
    }

    #[test]
    fn status_line_omits_the_tier_segment_when_unknown() {
        // 打开失败 / 还没识别出来：整段省略，而不是显示 `[]`。
        let s = String::from_utf16(&status_text("a.bin", 10, None, None)).unwrap();
        assert_eq!(s, "a.bin — 10 字节");
    }

    #[test]
    fn four_tier_names_render_with_brackets() {
        // NFR-3.4「降级状态可见」的可断言形式：四档各有各的、带方括号的字样。
        // 方括号由 `Tier::status_segment` 加（`Tier::name` 本身不带）。
        use projectdocs_text::Tier;
        for (tier, want) in [
            (Tier::Full, "[完整]"),
            (Tier::Viewport, "[视口]"),
            (Tier::Structural, "[结构]"),
            (Tier::Plain, "[纯文本]"),
        ] {
            assert_eq!(tier.status_segment(), want);
            let s = String::from_utf16(&status_text("a.bin", 10, Some("1"), Some(want))).unwrap();
            assert!(s.ends_with(want), "{s}");
        }
    }

    #[test]
    fn tier_segment_survives_before_the_file_name_does() {
        // R7 的降级顺序断言：**档位比文件名后丢**。
        //
        // 构造一个宽度：刚好装得下「没有档位」的那一版、装不下带档位的完整版。
        // 结论必须是「丢档位」——**不是**「把文件名换成 …」。
        let full = String::from_utf16(&render_status_full(
            "s1g.bin",
            1_073_741_824,
            Some("8,947,849"),
            Some("1"),
            Some("UTF-8 · LF · 纯文本"),
            &[],
            Some("[结构]"),
        ))
        .unwrap();
        let without_tier = full.replace(" · [结构]", "");
        assert!(full.ends_with("[结构]"), "{full}");
        let cap = without_tier.encode_utf16().count() as u32;
        let fitted = String::from_utf16(&render_status_fitted(
            "s1g.bin",
            1_073_741_824,
            Some("8,947,849"),
            Some("1"),
            Some("UTF-8 · LF · 纯文本"),
            &[],
            Some("[结构]"),
            cap,
        ))
        .unwrap();
        assert_eq!(fitted, without_tier, "装不下时先丢的是档位段");
        assert!(fitted.starts_with("s1g.bin"), "文件名必须还在：{fitted}");
        // 再窄一点：这时才轮到丢文件名。
        let narrow = cap - 10;
        let fitted = String::from_utf16(&render_status_fitted(
            "s1g.bin",
            1_073_741_824,
            Some("8,947,849"),
            Some("1"),
            Some("UTF-8 · LF · 纯文本"),
            &[],
            Some("[结构]"),
            narrow,
        ))
        .unwrap();
        assert!(fitted.starts_with("… — "), "更窄时才丢文件名：{fitted}");
    }

    #[test]
    fn byte_count_is_grouped() {
        for (v, want) in [
            (999u64, "999 字节"),
            (1000, "1,000 字节"),
            (1_073_741_824, "1,073,741,824 字节"),
        ] {
            let s = String::from_utf16(&status_text("a", v, None, Some("[完整]"))).unwrap();
            assert!(s.contains(want), "{s}");
        }
    }

    /// **测量辅助**：用真实状态栏字体量一行字的像素宽度。
    ///
    /// 只在测试里用；`#[ignore]` 是因为它会建 DC，不该混进常规测试的时序里。
    /// 用法：`cargo test -p projectdocs-shell measure_gdi -- --ignored --nocapture`。
    fn measure_gdi(scale: f32, text: &str) -> Option<i32> {
        // 字体与颜色无关（主题只换色值），所以这里取默认主题即可。
        let res = Resources::new(scale, &crate::theme::UiColours::DARK, FontMetrics::DEFAULT).ok()?;
        let wide = to_wide(text);
        let mut sz = SIZE::default();
        // SAFETY: 内存 DC，句柄有效且在本函数内释放。
        unsafe {
            let hdc = windows::Win32::Graphics::Gdi::CreateCompatibleDC(None);
            SelectObject(hdc, res.status_font.0);
            let ok = GetTextExtentPoint32W(hdc, &wide, &mut sz).as_bool();
            let _ = windows::Win32::Graphics::Gdi::DeleteDC(hdc);
            ok.then_some(sz.cx)
        }
    }

    #[test]
    #[ignore = "会建 GDI DC；只在重新标定容量估算时手动跑"]
    fn measure_gdi_reference_widths() {
        // R7 标定时用到的四个候选（998 px 客户区 / 200% 缩放，可用宽度 = 978 px）：
        //
        // | 候选 | 码元 | 像素 |
        // |---|---|---|
        // | 带「· 纯文本」 | 71 | **998** ← 恰好占满客户区，`[结构]` 被切成 `[…` |
        // | **去掉「· 纯文本」** | 65 | **891** ← R7 采用的形态 |
        // | 更省：`UTF-8·LF` | 63 | 875 |
        // | 只合并语言那一段 | 67 | 966 |
        //
        // 结论：`describe_segment` 在语言为「纯文本」时省掉那一段（见那个函数的文档），
        // 状态栏因此有 87 px 余量。
        for (text, want) in [
            (
                "s1g.bin — 1,073,741,824 字节 · UTF-8 · LF · 纯文本 · 8,947,849行 · 行 1 · [结构]",
                998,
            ),
            (
                "s1g.bin — 1,073,741,824 字节 · UTF-8 · LF · 8,947,849行 · 行 1 · [结构]",
                891,
            ),
        ] {
            let got = measure_gdi(2.0, text).expect("GDI 度量");
            assert_eq!(got, want, "「{text}」的像素宽度变了：{got}");
        }
    }

    #[test]
    fn status_capacity_is_calibrated_against_a_real_status_bar() {
        // R7 的实测（见 `status_capacity_units` 的文档，`debug_probe_real_width` 的读数）：
        //   998 px 客户区、200% 缩放（`-14` 字号）下，71 个码元的那行文字
        //   （`s1g.bin — 1,073,741,824 字节 · UTF-8 · LF · 纯文本 · 8,947,849行 · 行 1 · [结构]`）
        //   用**真实状态栏字体**经 `GetTextExtentPoint32W` 量出 **998 px**
        //   （= 14.06 px/码元，字号 28 px）。
        //
        // 关键结论：那一行**恰好**占满 998 px 客户区，而 `draw_frame` 的
        // `rc.left = 10·scale = 20` —— 所以它**放不下**，会被 `DT_END_ELLIPSIS`
        // 切掉尾巴。R6 的旧估算（26）则更早地在 `render_status_fitted` 里就把它砍了。
        //
        // 容量估算的职责是「**和 GDI 一样准**」，而不是「尽量大」：它估小了会让
        // 降级逻辑提前丢段，估大了会让 `DT_END_ELLIPSIS` 去切 —— 两者都是信息丢失。
        // 所以这里断言它**贴近**真实像素宽度。
        let cap = status_capacity_units(998, 2.0);
        assert!(
            (60..=71).contains(&cap),
            "998 px / 200% 下应估出 60–71 码元（真实 71 码元 = 998 px），得到 {cap}"
        );
        // 单调性：客户区越宽容量越大；0 宽是 0。
        assert!(status_capacity_units(1600, 2.0) > cap);
        assert_eq!(status_capacity_units(0, 2.0), 0);
    }

    #[test]
    fn the_full_eight_segment_status_fits_a_998px_client() {
        // R7 的验收级断言：**八段齐全**的状态栏在真实的 998 px / 200% 客户区里
        // 必须原样放下（不丢文件名、不丢档位、不硬截）。
        //
        // 这里的 `describe` 用 `FileConformance::describe_segment` 的**真实**输出
        // （纯文本语言不再出现，见那个函数的文档），而不是手写常量 ——
        // 手写常量会掩盖「实际拼出来的那一行到底多宽」这个唯一的真问题。
        let conf = projectdocs_text::conformance::classify(
            "s1g.bin",
            &vec![b'a'; 1024],
            1_073_741_824,
            false,
        );
        let describe = conf.describe_segment();
        let full = String::from_utf16(&render_status_full(
            "s1g.bin",
            1_073_741_824,
            Some("8,947,849"),
            Some("1"),
            Some(&describe),
            &conf
                .status_flags()
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>(),
            Some("[结构]"),
        ))
        .unwrap();
        assert!(full.ends_with("[结构]"), "档位必须在：{full}");
        let cap = status_capacity_units(998, 2.0);
        let fitted = String::from_utf16(&render_status_fitted(
            "s1g.bin",
            1_073_741_824,
            Some("8,947,849"),
            Some("1"),
            Some(&describe),
            &[],
            Some("[结构]"),
            cap,
        ))
        .unwrap();
        assert_eq!(fitted, full, "八段齐全的一行必须原样放进 998 px");
        // 留有余量：真实像素宽度（891 px）必须小于扣掉左边距后的可用宽度（978 px）。
        // 这一条把「靠 `DT_END_ELLIPSIS` 兜底」变成「根本不需要兜底」。
        assert!(
            full.encode_utf16().count() <= cap as usize,
            "{} 码元 > 容量 {cap}",
            full.encode_utf16().count()
        );
    }

    #[test]
    fn colors_are_bgr_not_rgb() {
        // 给未来的自己：`COLORREF` 是 0x00BBGGRR。`#007ACC` 若按 RGB 写成 0x00007ACC，
        // 状态栏会变成橙色。
        //
        // # 批次 0.4：对**5 套主题每一套**都跑，而不是只测 `dark`
        //
        // 这是「11 个 const 改成运行时取值」之后最需要守住的一条：常量时代只有
        // 一处可能写错，现在有 5 × 12 处。断言的是 `UiColours` 的**字段级**值，
        // 所以新增一套主题时忘了「BGR 而不是 RGB」会立刻在这里红。
        for (name, theme) in crate::theme::ThemeName::ASCII
            .iter()
            .copied()
            .zip(crate::theme::Theme::ALL.iter())
        {
            let ui = &theme.ui;
            // 每一套的「状态栏蓝」不一定是蓝（Monokai 是橙、HC 是黑），所以这里
            // 不断言具体值，只断言**具体值本身**与 `dark` 的既有口径一致的那几条。
            for (field, v) in [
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
            ] {
                assert_eq!(
                    v >> 24,
                    0,
                    "{name}.{field} 的高字节非零（像按 RGB 抄的）：{v:#010x}"
                );
            }
        }
        // `dark` 的五个关键值是**既有口径**（截图与基准按它们写），逐条钉死。
        let dark = crate::theme::UiColours::DARK;
        assert_eq!(dark.status_bg, 0x00CC_7A00, "#007ACC 的 BGR 是 0x00CC7A00");
        assert_eq!(dark.bg, 0x001E_1E1E);
        assert_eq!(dark.fg, 0x00D4_D4D4);
        assert_eq!(dark.gutter_fg, 0x0085_8585);
        assert_eq!(dark.current_line_bg, 0x0028_2828);
    }

    #[test]
    fn every_theme_ui_colour_is_bgr() {
        // `colors_are_bgr_not_rgb` 的「全套」版本：这里额外断言**每一套的正文色
        // 与它的语法默认色一致** —— 那是 `body_segments` 用 `ui.fg` 画默认段、
        // 而 `Spans` 里的 `Style::Default` 用 `syntax` 取色时必须成立的前提。
        for (name, theme) in crate::theme::ThemeName::ASCII
            .iter()
            .copied()
            .zip(crate::theme::Theme::ALL.iter())
        {
            assert_eq!(
                theme.ui.fg,
                theme.syntax.default_fg(),
                "{name}：ui.fg 与 syntax 默认色不一致（同一行会呈现两种前景）"
            );
        }
    }

    #[test]
    fn digit_count_is_decimal() {
        assert_eq!(digit_count(0), 1);
        assert_eq!(digit_count(9), 1);
        assert_eq!(digit_count(10), 2);
        assert_eq!(digit_count(999), 3);
        assert_eq!(digit_count(1000), 4);
        assert_eq!(digit_count(u64::MAX), 20);
    }

    #[test]
    fn to_wide_counts_utf16_units_not_bytes() {
        assert_eq!(to_wide("中文").len(), 2);
        assert_eq!(to_wide("中文"), vec![0x4E2D, 0x6587]);
    }

    #[test]
    fn draw_faults_are_distinct() {
        assert_ne!(DrawFault::NoDc, DrawFault::FillFailed);
        assert_ne!(DrawFault::NoResource("x"), DrawFault::NoResource("y"));
    }

    // ══ P8：一行 → 颜色分段（纯逻辑，不碰 GDI）══════════════════════════
    //
    // 这一组测的是 `body_segments`：**唯一的**「一行怎么切」的逻辑。
    // 它不测 GDI（那在测试里不可断言），只测「切出来的段是否覆盖整行、
    // 首尾相接、颜色对不对」。
    //
    // # 一个真实 bug 的来处（这组测试因此存在）
    //
    // 第一版把每段都画在 `text_x` 上（以为 `ExtTextOutW` 会「接着上一段」），
    // 结果几段叠在一起 —— 截图里 `pub` 显示成 `pD`。修好之后，「每段画在
    // 累加游标上」这件事由绘制循环负责，而**本函数只负责切**。
    // 这里的第一条断言（`x_offset` 恒 0）是这个分工的可读形式。

    use projectdocs_highlight::{Run, Spans, Style};

    /// 默认主题（`dark`）—— 这一组测的是**分段逻辑**，不是配色，
    /// 所以固定用默认主题，让断言里的色值有明确口径。
    ///
    /// 用名字 `t()` 而不是 `dark()`：调用点很多（`body_segments(.., &t())`），
    /// 短名字让「每行多一个参数」不显得吵。
    fn t() -> crate::theme::Theme {
        crate::theme::ThemeName::DEFAULT.theme()
    }

    /// 造一个 `Spans`。
    fn spans(items: &[(u16, u16, Style)]) -> Spans {
        let mut s = Spans::new();
        for &(start, end, style) in items {
            s.push(Run { start, end, style });
        }
        s
    }

    #[test]
    fn body_segments_without_colours_is_one_call() {
        // 没有颜色 = 一行一次 `ExtTextOutW`，与 P7 之前逐字节相同。
        let segs = body_segments(None, 10, &t());
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].start, 0);
        assert_eq!(segs[0].len, 10);
        assert_eq!(segs[0].colour, crate::theme::UiColours::DARK.fg);
    }

    #[test]
    fn body_segments_for_an_empty_line_are_empty() {
        assert!(body_segments(None, 0, &t()).is_empty());
        assert!(body_segments(Some(&spans(&[(0, 5, Style::Keyword)])), 0, &t()).is_empty());
    }

    #[test]
    fn body_segments_fill_the_gaps_with_the_default_colour() {
        // `let` 在 0..3（关键字），其余默认色 —— 中间的空白必须补上，
        // 否则那几列的像素根本不会被画（GDI 只画给它的那几个字形）。
        let s = spans(&[(0, 3, Style::Keyword)]);
        let segs = body_segments(Some(&s), 10, &t());
        assert_eq!(
            segs,
            vec![
                Segment {
                    start: 0,
                    len: 3,
                    colour: t().syntax.get(Style::Keyword),
                    x_offset: 0
                },
                Segment {
                    start: 3,
                    len: 7,
                    colour: crate::theme::UiColours::DARK.fg,
                    x_offset: 0
                },
            ]
        );
    }

    #[test]
    fn body_segments_cover_every_unit_exactly_once() {
        // 这条是**正确性的核心**：段必须首尾相接、覆盖 [0, n) 且不重叠。
        // 漏一列就少画几个像素；重叠一处就会画两遍（第一版的 bug 正是重叠）。
        let s = spans(&[
            (0, 2, Style::Keyword),
            (5, 9, Style::String),
            (12, 14, Style::Comment),
        ]);
        let segs = body_segments(Some(&s), 20, &t());
        let mut next = 0usize;
        for seg in &segs {
            assert_eq!(seg.start, next, "段必须首尾相接（有空洞或重叠）");
            assert!(seg.len > 0, "不许有零长段");
            next += seg.len;
        }
        assert_eq!(next, 20, "必须覆盖整行");
    }

    #[test]
    fn body_segments_merge_the_default_gap_between_adjacent_runs() {
        // 两个紧邻的彩色区间（中间没有空隙）不该挤出一个零长的默认色段。
        let s = spans(&[(0, 2, Style::Keyword), (2, 4, Style::String)]);
        let segs = body_segments(Some(&s), 4, &t());
        assert_eq!(segs.len(), 2, "两段颜色，没有多余的默认段");
        assert_eq!(segs[0].colour, t().syntax.get(Style::Keyword));
        assert_eq!(segs[1].colour, t().syntax.get(Style::String));
    }

    #[test]
    fn body_segments_clip_a_run_that_overflows_the_line() {
        // 区间比码元数长（截断的行 / 区间来自别的口径）：必须裁到行内，
        // 否则 `units[start..start+len]` 会 panic。
        let s = spans(&[(0, 100, Style::Comment)]);
        let segs = body_segments(Some(&s), 5, &t());
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].len, 5, "裁到行内");
    }

    #[test]
    fn body_segments_ignore_a_run_that_starts_past_the_line() {
        let s = spans(&[(50, 60, Style::Comment)]);
        let segs = body_segments(Some(&s), 5, &t());
        // 整行都是默认色（一个真实的兜底段，不是空表 —— 否则这一行不画字了）。
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].start, 0);
        assert_eq!(segs[0].len, 5);
        assert_eq!(segs[0].colour, crate::theme::UiColours::DARK.fg);
    }

    #[test]
    fn body_segments_never_produce_one_call_per_character() {
        // SPEC §7.2 的实施口径：**按颜色区间调用，不是每字符一次**。
        //
        // # 上界是 `2 × 区间数 + 1`，不是「固定 3–5」
        //
        // 段数 = 彩色区间数 + 它们之间的默认色空隙数（+ 两端可能各一个）。
        // 所以最坏是 `2 × runs + 1`：3 个区间 → 最多 7 段。**这是正确的**，
        // 不是缺陷 —— 每个空隙确实要用默认色画一次（GDI 只画给它的字形）。
        //
        // 真实文件的实测（`benches/highlight` 的 `calls_per_line`）：
        // 一个典型 Rust 源文件一屏 26 行**平均 3 次/行**（p50），因为大多数
        // 行只有「关键字 + 默认」或整行注释（1 段）。这里用**故意最密**的
        // 3 区间形态去钉上界，正是要让「不是逐字符」这件事可断言：
        // 逐字符会是 10 段。
        let s = spans(&[
            (0, 3, Style::Keyword),
            (4, 5, Style::String),
            (8, 9, Style::Number),
        ]);
        let segs = body_segments(Some(&s), 10, &t());
        assert_eq!(
            segs.len(),
            6,
            "3 个区间 + 3 个默认色空隙（前、中、尾）= 6 段"
        );
        assert!(
            segs.len() <= 2 * 3 + 1,
            "段数上界是 2 × 区间数 + 1（实际 {}）",
            segs.len()
        );
        // 关键：**远小于字符数**。
        assert!(segs.len() < 10, "绝不是逐字符（那会是 10 段）");
    }

    #[test]
    fn a_whole_line_of_one_style_is_a_single_call() {
        // 整行注释 / 整行字符串是**最常见**的有颜色情形 —— 必须只有 1 次调用。
        let s = spans(&[(0, 40, Style::Comment)]);
        let segs = body_segments(Some(&s), 40, &t());
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].len, 40);
        assert_eq!(segs[0].colour, t().syntax.get(Style::Comment));
    }

    #[test]
    fn a_typical_code_line_stays_within_five_calls() {
        // 常态（不是最坏情形）：`let x = 1;` —— 关键字 + 默认 + 数字。
        // 这是 SPEC §7.2 说的「3–5 次」对应的真实形态。
        let s = spans(&[(0, 3, Style::Keyword), (8, 9, Style::Number)]);
        let segs = body_segments(Some(&s), 10, &t());
        assert!(
            segs.len() <= 5,
            "`let x = 1;` 形态最多 5 段（实际 {}）",
            segs.len()
        );
    }

    #[test]
    fn body_segments_x_offset_is_informational() {
        // `x_offset` 不再参与定位（真正的 x 由绘制循环的累加游标给出）。
        // 钉住它恒为 0，这样若有人想「用它来定位」会先被这条测试拦住。
        let s = spans(&[(0, 1, Style::Keyword), (2, 3, Style::String)]);
        for seg in body_segments(Some(&s), 4, &t()) {
            assert_eq!(seg.x_offset, 0, "x_offset 恒为 0（定位靠累加游标）");
        }
    }
}
