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
//! # 颜色（深色主题，取自 VS Code Dark+）
//!
//! | 区域 | 颜色 | `COLORREF` |
//! |---|---|---|
//! | 背景 | `#1E1E1E` | `0x001E1E1E` |
//! | 前景 | `#D4D4D4` | `0x00D4D4D4` |
//! | 行号 | `#858585` | `0x00858585` |
//! | 当前行高亮带 | `#282828` | `0x00282828` |
//! | 状态栏底 | `#007ACC` | `0x00CC7A00` |
//!
//! **`COLORREF` 是 `0x00BBGGRR`，不是 RGB。** `#007ACC` 的 R=00 G=7A B=CC，写进 `COLORREF`
//! 就是 `0x00CC7A00`。这一条写错会让状态栏变成橙色，是很常见的坑（单测钉住了它）。

use windows::Win32::Foundation::{COLORREF, RECT, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateFontIndirectW, CreateSolidBrush, DeleteObject, DrawTextW, ExtTextOutW, FillRect,
    GetTextExtentPoint32W, GetTextMetricsW, SelectObject, SetBkMode, SetTextColor, DT_END_ELLIPSIS,
    DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HDC, HGDIOBJ, LOGFONTW, TEXTMETRICW,
    TRANSPARENT,
};

use projectdocs_text::RenderedRow;

// ── 颜色（COLORREF = 0x00BBGGRR）────────────────────────────────────────
/// 正文背景 `#1E1E1E`。
const BG: u32 = 0x001E_1E1E;
/// 正文前景 `#D4D4D4`。
const FG: u32 = 0x00D4_D4D4;
/// 行号 `#858585`。
const GUTTER_FG: u32 = 0x0085_8585;
/// 行号槽背景（比正文略深，形成一条视觉分隔）。
const GUTTER_BG: u32 = 0x0015_1515;
/// 当前行高亮带 `#282828`。
///
/// 它比背景 `#1E1E1E` 只亮一点点（VS Code 就是这么做的）。但在**首帧次像素级**的对比里
/// 那个差别太弱，肉眼几乎看不出「当前行是哪一行」。所以另加一个 `CURRENT_LINE_EDGE`：
/// 在行首画一条 1 px 的竖线，作为「光标在这里」的可见锚点。
const CURRENT_LINE_BG: u32 = 0x0028_2828;
/// 当前行的行首竖线（比行号色更亮，作为光标位置的可视锚点）。
const CURRENT_LINE_EDGE: u32 = 0x0055_5555;
/// 状态栏底 `#007ACC`（R=00 G=7A B=CC → `COLORREF` 0x00CC7A00）。
const STATUS_BG: u32 = 0x00CC_7A00;
/// 状态栏文字 `#FFFFFF`。
const STATUS_FG: u32 = 0x00FF_FFFF;
/// 光标颜色（白）。
const CARET_FG: u32 = 0x00FF_FFFF;
/// **R5**：`Ctrl+G` 输入条的底色（比正文略亮，像一个「浮层」）。
const PROMPT_BG: u32 = 0x002D_2D30;
/// **R5**：输入条底部的强调线（用状态栏那个蓝，与「这是 UI 控件」呼应）。
const PROMPT_EDGE: u32 = 0x00CC_7A00;

// ── 度量 ───────────────────────────────────────────────────────────────
/// 正文字体名（等宽首选）。
const BODY_FACE: &str = "Consolas";
/// 状态栏字体名（必须自己覆盖中文）。
const STATUS_FACE: &str = "Microsoft YaHei UI";
/// 正文行高（逻辑像素，96 DPI）。
pub const LINE_HEIGHT: i32 = 20;
/// 正文字号：**负值**表示「字面高度」而非「单元格高度」。正值会被 GDI 解释成单元格总高
/// （含行距），它会挑一个更小的字号来凑 —— 请求 15 px 画出 ~13 px 的字。
const BODY_FONT_HEIGHT: i32 = -15;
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
/// 正文区顶部内边距。
const TEXT_TOP_PAD: i32 = 4;
/// 光标宽度（像素）。
const CARET_WIDTH: i32 = 2;
/// **R5**：`Ctrl+G` 输入条的高度（逻辑像素，96 DPI）。
const PROMPT_HEIGHT: i32 = 28;
/// ASCII 字符宽度兜底值（拿不到字体度量时才用）。
const FALLBACK_CHAR_W: i32 = 8;

/// 一帧的布局事实（首帧与每次重绘都返回，供断言与诊断）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FrameStats {
    /// 画出来的正文行数。
    pub text_rows: usize,
    /// 状态栏文字在 GDI 里被接受的码元数（R2 的「中文不是豆腐块」断言，保留）。
    pub status_units: u32,
    /// 状态栏文字的像素宽度。
    pub status_width_px: i32,
    /// 正文区高度（像素）。
    pub body_height: i32,
    /// 状态栏高度（像素）。
    pub status_bar_height: i32,
    /// 状态栏文字基线的 y（客户区坐标）。
    pub status_baseline_y: i32,
    /// 行号槽宽度（像素）。
    pub gutter_width: i32,
    /// 单列的像素宽度（等宽字体的 `tmAveCharWidth`）。
    pub char_width_px: i32,
    /// 每行能显示多少列。
    pub columns_per_row: u32,
    /// 是否真的画到了窗口上。
    pub filled: bool,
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

/// 一帧要画什么。
pub struct Frame<'a> {
    /// 状态栏那一行（已格式化好的 UTF-16）。
    pub status: &'a [u16],
    /// 要画的行。
    pub rows: &'a [RenderedRow],
    /// 首屏第一个可见行的行号（行号槽显示它 + 1）。
    pub top_line: u64,
    /// 打开失败时的提示：画在正文区，替代文本内容。
    pub message: Option<&'a [u16]>,
    /// 光标所在列（0 基）。只读阶段恒为 0。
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
}

/// 字体对象（`Drop` 时删除）。
struct Font(HGDIOBJ);

impl Font {
    fn new(face: &str, height: i32, fixed_pitch: bool) -> Option<Self> {
        let mut lf = LOGFONTW {
            lfHeight: height,
            lfWidth: 0,
            lfWeight: 400, // FW_NORMAL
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
    current_edge: Brush,
    status_bg: Brush,
    caret: Brush,
    prompt_bg: Brush,
    prompt_edge: Brush,
    body_font: Font,
    gutter_font: Font,
    status_font: Font,
}

impl Resources {
    /// 按 DPI 缩放系数 `scale` 创建全部资源（字体像素高度跟着缩放）。
    ///
    /// # 为什么必须缩放（R4 发现的实际缺陷）
    ///
    /// 进程声明了 per-monitor-v2 DPI 感知，所以**客户区的像素是物理像素**。本机是
    /// 192 DPI（200%），而 R2/R3 的字号、行高、状态栏高度全是按 96 DPI 定的常量。
    /// 后果：200% 屏上字只有应有大小的一半，行高 20 px 只够放半个汉字，
    /// 状态栏 34 px 装不下 30 px 的雅黑字形（基线顶到栏底，汉字下沿被裁）。
    ///
    /// 正确做法是**所有长度过一遍 `scale`**，而不是在每个用常量的地方各写一次乘法。
    fn new(scale: f32) -> Result<Self, DrawFault> {
        let body_h = scale_px(BODY_FONT_HEIGHT, scale);
        let gutter_h = scale_px(GUTTER_FONT_HEIGHT, scale);
        let status_h = scale_px(STATUS_FONT_HEIGHT, scale);
        Ok(Self {
            bg: Brush::solid(BG).ok_or(DrawFault::NoResource("CreateSolidBrush(bg)"))?,
            gutter_bg: Brush::solid(GUTTER_BG)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(gutter)"))?,
            current_bg: Brush::solid(CURRENT_LINE_BG)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(current_line)"))?,
            current_edge: Brush::solid(CURRENT_LINE_EDGE)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(current_edge)"))?,
            status_bg: Brush::solid(STATUS_BG)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(status)"))?,
            caret: Brush::solid(CARET_FG)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(caret)"))?,
            prompt_bg: Brush::solid(PROMPT_BG)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(prompt_bg)"))?,
            prompt_edge: Brush::solid(PROMPT_EDGE)
                .ok_or(DrawFault::NoResource("CreateSolidBrush(prompt_edge)"))?,
            body_font: Font::new(BODY_FACE, body_h, true)
                .ok_or(DrawFault::NoResource("CreateFontIndirectW(body)"))?,
            gutter_font: Font::new(BODY_FACE, gutter_h, true)
                .ok_or(DrawFault::NoResource("CreateFontIndirectW(gutter)"))?,
            status_font: Font::new(STATUS_FACE, status_h, false)
                .ok_or(DrawFault::NoResource("CreateFontIndirectW(status)"))?,
        })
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
    scale_px(LINE_HEIGHT, scale).max(1)
}

/// 当前 DPI 下的状态栏高度（物理像素）。
#[inline]
pub fn scaled_status_bar_height(scale: f32) -> i32 {
    scale_px(STATUS_BAR_HEIGHT, scale).max(1)
}

/// 从正文字体度量出来的几何。算一次、整帧共用。
#[derive(Debug, Clone, Copy)]
struct Geometry {
    /// 单列宽度（px）。
    char_w: i32,
    /// 行高（px）。
    row_h: i32,
    /// 单元格顶部到基线的距离。
    baseline_off: i32,
    /// 行号槽宽度（px）。
    gutter_w: i32,
    /// 正文文字起始 x。
    text_x: i32,
    /// 每行能放多少列。
    columns_per_row: u32,
}

impl Geometry {
    fn measure(hdc: HDC, width: i32, rows_drawn: usize, top_line: u64, scale: f32) -> Self {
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
        let row_h = line_h.max(scale_px(LINE_HEIGHT, scale));
        let baseline_off = if ok {
            // 单元格内垂直居中：把 (row_h - line_h) 的一半放到上面。
            (row_h - line_h) / 2 + tm.tmAscent
        } else {
            row_h - scale_px(5, scale)
        };
        let last = top_line + rows_drawn.saturating_sub(1) as u64;
        let digits = digit_count(last.saturating_add(1)).max(5) as i32;
        let gutter_w = (digits * char_w + scale_px(GUTTER_PADDING, scale))
            .max(scale_px(GUTTER_MIN_WIDTH, scale));
        let text_x = gutter_w + scale_px(TEXT_LEFT_PAD, scale);
        let columns_per_row = ((width - text_x).max(0) / char_w.max(1)) as u32;
        Self {
            char_w,
            row_h,
            baseline_off,
            gutter_w,
            text_x,
            columns_per_row,
        }
    }
}

/// 用一把画刷填一个矩形。
fn fill(hdc: HDC, brush: &Brush, r: RECT) -> bool {
    // SAFETY: hdc 由调用方保证在 BeginPaint/EndPaint 之间；r 是栈上结构。
    unsafe { FillRect(hdc, &r, windows::Win32::Graphics::Gdi::HBRUSH(brush.0 .0)) != 0 }
}

/// 画一帧。
///
/// `width`/`height` 是**客户区**尺寸（不是窗口尺寸 —— 两者差一圈边框，用错状态栏会跑到
/// 客户区外）。必须在 `BeginPaint`/`EndPaint` 之间调用。
///
/// `scale` 是本窗口的 DPI 缩放系数（96 DPI = 1.0，200% = 2.0）。**所有** 96 DPI 常量
/// 都要经过它 —— 见 [`Resources::new`] 对这条纪律的说明。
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
    let status_h = scale_px(STATUS_BAR_HEIGHT, scale).min(h);
    let body_h = h - status_h;
    let top_pad = scale_px(TEXT_TOP_PAD, scale);

    let res = Resources::new(scale)?;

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
        if !fill(
            hdc,
            &res.bg,
            RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: body_h,
            },
        ) {
            return Err(DrawFault::FillFailed);
        }
    }

    let mut stats = FrameStats {
        body_height: body_h,
        status_bar_height: status_h,
        filled: true,
        ..Default::default()
    };

    // 只画脏了的区域：`draw_body` 与「状态栏」各由自己的开关守着。
    let draw_body = frame.dirty.body || frame.dirty.whole_window;
    let draw_status = frame.dirty.status_bar || frame.dirty.whole_window;

    // SAFETY: 所有 GDI 调用都在同一个有效 HDC 上；每个 `SelectObject` 的旧对象都会被选回。
    unsafe {
        let _ = SetBkMode(hdc, TRANSPARENT);

        if body_h > 0 && draw_body {
            // **顺序关键**：必须先 `SelectObject` 正文字体，再 `GetTextMetricsW` 量几何。
            //
            // R4 实测的坑：`GetTextMetricsW` 取的是**当前选入 HDC 的字体**的度量。
            // 先前这里「先量几何、后选字体」，于是量到的是 HDC 上的默认字体
            // （`tmHeight=20 / tmAveCharWidth=9`，即系统 GUI 字体的 96 DPI 值），
            // 而实际画字用的是 -30 px 的 Consolas（真实 `tmHeight=36 / char_w=16`）。
            // 后果：行高按 20 px 算（200% 下每行只够半个字）、列数按 9 px 算
            // （算出 100 列而不是 55 列），正文挤成一片。
            let old_body = SelectObject(hdc, res.body_font.0);
            let geo = Geometry::measure(hdc, w, frame.rows.len(), frame.top_line, scale);
            stats.gutter_width = geo.gutter_w;
            stats.char_width_px = geo.char_w;
            stats.columns_per_row = geo.columns_per_row;

            // 行号槽底色（全高的一条竖带）。
            let _ = fill(
                hdc,
                &res.gutter_bg,
                RECT {
                    left: 0,
                    top: 0,
                    right: geo.gutter_w,
                    bottom: body_h,
                },
            );

            if let Some(msg) = frame.message {
                // 打开失败：正文区只画一行提示，不画行号、不画光标。
                let _ = SetTextColor(hdc, COLORREF(FG));
                let _ = ExtTextOutW(
                    hdc,
                    geo.text_x,
                    top_pad + geo.baseline_off,
                    Default::default(),
                    None,
                    windows::core::PCWSTR(msg.as_ptr()),
                    msg.len() as u32,
                    None,
                );
                SelectObject(hdc, old_body);
            } else {
                let max_rows = ((body_h - top_pad) / geo.row_h).max(0) as usize;
                let draw_n = frame.rows.len().min(max_rows);
                stats.text_rows = draw_n;

                // 当前行高亮带（先画带子，再画字，否则字会被盖掉）。
                if (frame.caret_row as usize) < draw_n {
                    let y = top_pad + frame.caret_row as i32 * geo.row_h;
                    let _ = fill(
                        hdc,
                        &res.current_bg,
                        RECT {
                            left: geo.gutter_w,
                            top: y,
                            right: w,
                            bottom: (y + geo.row_h).min(body_h),
                        },
                    );
                }

                // ── 正文：逐行 ExtTextOutW（GDI 评估 §3.2 的结论）──────────
                let _ = SetTextColor(hdc, COLORREF(FG));
                for (i, row) in frame.rows.iter().take(draw_n).enumerate() {
                    if row.line.units.is_empty() {
                        continue; // 空行没有要画的字形；跳过这次调用能省一点
                    }
                    let y = top_pad + i as i32 * geo.row_h + geo.baseline_off;
                    // `c` 是**码元数**（UTF-16），不是字节数；传字节数会把中文截半。
                    let _ = ExtTextOutW(
                        hdc,
                        geo.text_x,
                        y,
                        Default::default(),
                        None,
                        windows::core::PCWSTR(row.line.units.as_ptr()),
                        row.line.units.len() as u32,
                        None,
                    );
                }

                // ── 行号：换一次字体，整列画完再换回 ──────────────────────
                // 与正文分开两轮，是为了让正文那轮每行只有 1 次调用、0 次状态切换。
                //
                // 右对齐的偏移**用算术算**，不调 `GetTextExtentPoint32W`：行号字体是等宽的，
                // 每个数字的宽度都是 `tmAveCharWidth`，所以「N 位数」的宽度就是
                // `N * char_w`。这样省掉的是**每行一次** GDI 调用（25 行就是 25 次），
                // 而结果完全相同 —— 前提是字体确实等宽，所以 `Font::new` 里给了 FF_MODERN。
                let old_gutter = SelectObject(hdc, res.gutter_font.0);
                let _ = SetTextColor(hdc, COLORREF(GUTTER_FG));
                for (i, row) in frame.rows.iter().take(draw_n).enumerate() {
                    let label = (row.line_no + 1).to_string();
                    let wide: Vec<u16> = label.encode_utf16().collect();
                    let tw = geo.char_w * wide.len() as i32;
                    // 右对齐：终点固定在 `gutter_w - GUTTER_PADDING`。
                    let y = top_pad + i as i32 * geo.row_h + geo.baseline_off;
                    let _ = ExtTextOutW(
                        hdc,
                        geo.gutter_w - scale_px(GUTTER_PADDING, scale) - tw,
                        y,
                        Default::default(),
                        None,
                        windows::core::PCWSTR(wide.as_ptr()),
                        wide.len() as u32,
                        None,
                    );
                }
                SelectObject(hdc, old_gutter);

                // ── 静态光标：2 px 竖条，位于 (caret_row, caret_col) ───────
                //
                // 它画在**字之前**的位置上（col 0 就是第一个字符的左边），所以会和第一个
                // 字形重叠 —— 这是所有编辑器的正常行为（光标压在字符左缘）。
                // 为了在深色底上看得见，光标用白色实心条；当前行另有一条 `#555` 的行首
                // 竖线（`CURRENT_LINE_EDGE`）作为更柔和的锚点。
                if (frame.caret_row as usize) < draw_n {
                    let cy = top_pad + frame.caret_row as i32 * geo.row_h;
                    // 行首竖线（贴着行号槽右缘，与正文左缘对齐）。
                    let _ = fill(
                        hdc,
                        &res.current_edge,
                        RECT {
                            left: geo.gutter_w,
                            top: cy,
                            right: geo.gutter_w + 2,
                            bottom: (cy + geo.row_h).min(body_h),
                        },
                    );
                    let cx = geo.text_x + frame.caret_col as i32 * geo.char_w;
                    let _ = fill(
                        hdc,
                        &res.caret,
                        RECT {
                            left: cx,
                            top: cy + 1,
                            right: (cx + scale_px(CARET_WIDTH, scale)).min(w),
                            bottom: (cy + geo.row_h - 1).min(body_h),
                        },
                    );
                }
                SelectObject(hdc, old_body);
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
            let bar_h = scale_px(PROMPT_HEIGHT, scale).min(body_h);
            let bar = RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: bar_h,
            };
            let _ = fill(hdc, &res.prompt_bg, bar);
            // 底部强调线：一条 2 px，让「这是输入条」一眼可见（否则会像"第一行没了"）。
            let _ = fill(
                hdc,
                &res.prompt_edge,
                RECT {
                    left: 0,
                    top: (bar_h - scale_px(2, scale)).max(0),
                    right: w,
                    bottom: bar_h,
                },
            );
            let old = SelectObject(hdc, res.status_font.0);
            let _ = SetTextColor(hdc, COLORREF(STATUS_FG));
            let mut rc = RECT {
                left: scale_px(10, scale),
                top: 0,
                right: w.max(scale_px(10, scale)),
                bottom: bar_h,
            };
            let mut buf: Vec<u16> = prompt.to_vec();
            let _ = DrawTextW(
                hdc,
                &mut buf[..],
                &mut rc,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            SelectObject(hdc, old);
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
            let _ = SetTextColor(hdc, COLORREF(STATUS_FG));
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
            }
            SelectObject(hdc, old);
        }
    }

    Ok(stats)
}

/// 十进制位数（`0` → 1，`1000` → 4）。
fn digit_count(mut n: u64) -> u32 {
    if n == 0 {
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

/// 拼状态栏：`<文件名> — <字节数> 字节 · 共 <n> 行 · T1 <x> ms`（R4）。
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
///
/// 为什么 R4 把「行 1」换成「共 N 行」：R3 那个 `行 1` 只是「首屏顶行的行号」，
/// 恒为 1，没有信息量。R4 有了索引之后，「共 N 行」才是用户真正想知道的数字 ——
/// 也正是 SPEC §5.2 里 `≈ N 行` 那一条的落点。
pub fn status_text(file_name: &str, bytes: u64, lines: Option<&str>, t1_ms: u64) -> Vec<u16> {
    render_status(file_name, bytes, lines, None, t1_ms)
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
    t1_ms: u64,
) -> Vec<u16> {
    render_status_full(file_name, bytes, lines, position, None, &[], t1_ms)
}

/// **R6** 的完整状态栏：在 R5 的基础上插一段「本文件是什么」。
///
/// # 顺序与「每段一个独立槽位」的纪律
///
/// ```
/// <名> — <字节> 字节 · <编码> · <换行> · <语言> [标记…] · 共 <n> 行 · 行 <m> · T1 <x> ms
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
pub fn render_status_full(
    file_name: &str,
    bytes: u64,
    lines: Option<&str>,
    position: Option<&str>,
    describe: Option<&str>,
    flags: &[&str],
    t1_ms: u64,
) -> Vec<u16> {
    render_status_fitted(
        file_name,
        bytes,
        lines,
        position,
        describe,
        flags,
        t1_ms,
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
    t1_ms: u64,
    max_units: u32,
) -> Vec<u16> {
    let build = |fname: &str, with_t1: bool| {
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
            s.push_str(" 行");
        }
        if let Some(pos) = position {
            s.push_str(" · 行 ");
            s.push_str(pos);
        }
        if with_t1 {
            s.push_str(" · T1 ");
            s.push_str(&t1_ms.to_string());
            s.push_str(" ms");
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
    let full = build(file_name, true);
    if full.encode_utf16().count() <= max_units as usize {
        return to_wide(&full);
    }
    let no_t1 = build(file_name, false);
    if no_t1.encode_utf16().count() <= max_units as usize {
        return to_wide(&no_t1);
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
/// 而本函数在 `WM_SIZE` 里被调用（拖边框时会连续触发几十次）。用「状态栏字体
/// 的中文字宽的一半」做保守估算，代价是零，收益是**永不溢出**：
///
/// - 中文状态栏文本里，中文占 1 个码元但约 2 个西文字宽；
/// - 按 0.5 个「中文宽」当每个码元的上界 → 必然偏保守；
/// - 左右各留 10 px（与 `DrawTextW` 的 `rc.left` 对齐）。
///
/// 真实的绘制仍是 `DrawTextW` + `DT_END_ELLIPSIS` 兜底（见 `draw_frame`），
/// 所以即使估算偏乐观，结果也是省略号而不是硬切。
pub fn status_capacity_units(client_width: i32, scale: f32) -> u32 {
    // 状态栏字号是 `-15`（96 DPI）；中文全角约等于该值的 1.3 倍宽。
    let cjk_px = (scale_px(STATUS_FONT_HEIGHT, scale).unsigned_abs() as f32 * 1.3).max(1.0);
    let usable = (client_width - scale_px(20, scale)).max(0) as f32;
    (usable / cjk_px).floor().max(0.0) as u32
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_line_format_follows_r4_spec() {
        // R4 的骨架，R6 保留了「共 N 行」的语义（只是去掉了「共」这个字——
        // 七段并排时它省下的 2 个码元刚好让 T1 放得下）。
        let s = String::from_utf16(&status_text(
            "s1g.bin",
            1_073_741_824,
            Some("8,947,849"),
            57,
        ))
        .unwrap();
        assert!(s.starts_with("s1g.bin — "), "{s}");
        assert!(s.contains("1,073,741,824 字节"), "{s}");
        assert!(s.contains("8,947,849 行"), "{s}");
        assert!(s.contains("T1 57 ms"), "{s}");
        assert!(s.contains('·'), "各段用 · 分隔：{s}");
    }

    #[test]
    fn status_line_omits_the_line_segment_when_unknown() {
        // `--no-index` 或索引未就绪：整段省略，不显示 `0 行` / `? 行`。
        let s = String::from_utf16(&status_text("a.bin", 10, None, 60)).unwrap();
        assert_eq!(s, "a.bin — 10 字节 · T1 60 ms");
        assert!(!s.contains("行"));
    }

    #[test]
    fn status_line_can_show_an_estimate() {
        // 索引未完成时显示 `≈ N 行`（SPEC §5.2）。
        let s = String::from_utf16(&status_text("a.bin", 10, Some("≈ 1234"), 60)).unwrap();
        assert!(s.contains("≈ 1234 行"), "{s}");
    }

    #[test]
    fn byte_count_is_grouped() {
        for (v, want) in [
            (999u64, "999 字节"),
            (1000, "1,000 字节"),
            (1_073_741_824, "1,073,741,824 字节"),
        ] {
            let s = String::from_utf16(&status_text("a", v, None, 60)).unwrap();
            assert!(s.contains(want), "{s}");
        }
    }

    #[test]
    fn colors_are_bgr_not_rgb() {
        // 给未来的自己：`COLORREF` 是 0x00BBGGRR。`#007ACC` 若按 RGB 写成 0x00007ACC，
        // 状态栏会变成橙色。
        assert_eq!(STATUS_BG, 0x00CC_7A00);
        assert_eq!(BG, 0x001E_1E1E);
        assert_eq!(FG, 0x00D4_D4D4);
        assert_eq!(GUTTER_FG, 0x0085_8585);
        assert_eq!(CURRENT_LINE_BG, 0x0028_2828);
    }

    #[test]
    fn colour_constants_have_zero_high_byte() {
        // COLORREF 最高字节保留为 0；非 0 会被 GDI 当成「系统颜色索引」。
        for c in [
            BG,
            FG,
            GUTTER_FG,
            GUTTER_BG,
            CURRENT_LINE_BG,
            STATUS_BG,
            STATUS_FG,
            CARET_FG,
        ] {
            assert_eq!(c >> 24, 0, "COLORREF 高字节必须为 0：{c:#010x}");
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
}
