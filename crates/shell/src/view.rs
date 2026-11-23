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
    CreateFontIndirectW, CreateSolidBrush, DeleteObject, ExtTextOutW, FillRect,
    GetTextExtentPoint32W, GetTextMetricsW, SelectObject, SetBkMode, SetTextColor, HDC, HGDIOBJ,
    LOGFONTW, TEXTMETRICW, TRANSPARENT,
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
const STATUS_FONT_HEIGHT: i32 = -15;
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
    body_font: Font,
    gutter_font: Font,
    status_font: Font,
}

impl Resources {
    fn new() -> Result<Self, DrawFault> {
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
            body_font: Font::new(BODY_FACE, BODY_FONT_HEIGHT, true)
                .ok_or(DrawFault::NoResource("CreateFontIndirectW(body)"))?,
            gutter_font: Font::new(BODY_FACE, GUTTER_FONT_HEIGHT, true)
                .ok_or(DrawFault::NoResource("CreateFontIndirectW(gutter)"))?,
            status_font: Font::new(STATUS_FACE, STATUS_FONT_HEIGHT, false)
                .ok_or(DrawFault::NoResource("CreateFontIndirectW(status)"))?,
        })
    }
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
    fn measure(hdc: HDC, width: i32, rows_drawn: usize, top_line: u64) -> Self {
        // SAFETY: hdc 由调用方保证有效（在 BeginPaint/EndPaint 之间）。
        let mut tm = TEXTMETRICW::default();
        let ok = unsafe { GetTextMetricsW(hdc, &mut tm) }.as_bool();
        let char_w = if ok && tm.tmAveCharWidth > 0 {
            tm.tmAveCharWidth
        } else {
            FALLBACK_CHAR_W
        };
        let line_h = if ok && tm.tmHeight > 0 {
            tm.tmHeight
        } else {
            LINE_HEIGHT
        };
        let row_h = LINE_HEIGHT.max(line_h);
        let baseline_off = if ok {
            // 单元格内垂直居中：把 (row_h - line_h) 的一半放到上面。
            (row_h - line_h) / 2 + tm.tmAscent
        } else {
            row_h - 5
        };
        let last = top_line + rows_drawn.saturating_sub(1) as u64;
        let digits = digit_count(last.saturating_add(1)).max(5) as i32;
        let gutter_w = (digits * char_w + GUTTER_PADDING).max(GUTTER_MIN_WIDTH);
        let text_x = gutter_w + TEXT_LEFT_PAD;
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
pub fn draw_frame(
    hdc: HDC,
    width: i32,
    height: i32,
    frame: &Frame<'_>,
) -> Result<FrameStats, DrawFault> {
    if hdc.0.is_null() {
        return Err(DrawFault::NoDc);
    }
    let w = width.max(1);
    let h = height.max(1);
    let status_h = STATUS_BAR_HEIGHT.min(h);
    let body_h = h - status_h;

    let res = Resources::new()?;

    // ── 1) 整片背景（一次 FillRect 覆盖客户区）────────────────────────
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

    let mut stats = FrameStats {
        body_height: body_h,
        status_bar_height: status_h,
        filled: true,
        ..Default::default()
    };

    // SAFETY: 所有 GDI 调用都在同一个有效 HDC 上；每个 `SelectObject` 的旧对象都会被选回。
    unsafe {
        let _ = SetBkMode(hdc, TRANSPARENT);

        if body_h > 0 {
            let geo = Geometry::measure(hdc, w, frame.rows.len(), frame.top_line);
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

            let old_body = SelectObject(hdc, res.body_font.0);

            if let Some(msg) = frame.message {
                // 打开失败：正文区只画一行提示，不画行号、不画光标。
                let _ = SetTextColor(hdc, COLORREF(FG));
                let _ = ExtTextOutW(
                    hdc,
                    geo.text_x,
                    TEXT_TOP_PAD + geo.baseline_off,
                    Default::default(),
                    None,
                    windows::core::PCWSTR(msg.as_ptr()),
                    msg.len() as u32,
                    None,
                );
                SelectObject(hdc, old_body);
            } else {
                let max_rows = ((body_h - TEXT_TOP_PAD) / geo.row_h).max(0) as usize;
                let draw_n = frame.rows.len().min(max_rows);
                stats.text_rows = draw_n;

                // 当前行高亮带（先画带子，再画字，否则字会被盖掉）。
                if (frame.caret_row as usize) < draw_n {
                    let y = TEXT_TOP_PAD + frame.caret_row as i32 * geo.row_h;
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
                    let y = TEXT_TOP_PAD + i as i32 * geo.row_h + geo.baseline_off;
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
                    let y = TEXT_TOP_PAD + i as i32 * geo.row_h + geo.baseline_off;
                    let _ = ExtTextOutW(
                        hdc,
                        geo.gutter_w - GUTTER_PADDING - tw,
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
                    let cy = TEXT_TOP_PAD + frame.caret_row as i32 * geo.row_h;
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
                            right: (cx + CARET_WIDTH).min(w),
                            bottom: (cy + geo.row_h - 1).min(body_h),
                        },
                    );
                }
                SelectObject(hdc, old_body);
            }
        }

        // ── 状态栏 ────────────────────────────────────────────────────
        if status_h > 0 {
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
            // 这里与 R2 有一处**修正**：R2 的做法是「居中后再上抬 2 px」，但 34 px 栏配
            // 15 px 字时，`(34 + ascent - descent) / 2` 得到的基线离底边太近，汉字的
            // 下伸部会被状态栏下边界切掉（R3 截图复现了这一点）。
            //
            // 正确做法：文字的**视觉中心**是 `baseline - (ascent - descent)/2`，让它等于
            // 栏目中心 `body_h + status_h/2`，解出
            //   `baseline = body_h + status_h/2 + (ascent - descent)/2`
            // 这一式子在 14 px 矮栏上也成立，在 34 px 栏上同样成立 —— 而 R2 的
            // 「居中后再减 2 px」只是对某个特定栏高凑出来的常数，换个栏高就失效。
            //
            // 实测（`PDC_DEBUG_VIEW=1`）：`Microsoft YaHei UI` 15 px 给出
            // `tmAscent=16 / tmDescent=4`，34 px 栏 → 基线 538、字形底 542、栏底 549，
            // 也就是**下留白只有 7 px、上留白 22 px**，肉眼看起来偏下。
            // 原因：`tmAscent/tmDescent` 是**西文单元格**度量，而汉字字面比这个框更高、
            // 更贴下沿。所以这里不用「视觉中心」公式，直接用 `tmHeight` 把**整个单元格**
            // 在栏内垂直居中 —— 汉字就自然落在中间。
            let mut tm = TEXTMETRICW::default();
            let mut baseline = body_h + status_h / 2;
            if GetTextMetricsW(hdc, &mut tm).as_bool() && tm.tmHeight > 0 {
                // 单元格顶 = 栏顶 + (栏高 - 单元格高)/2；基线 = 单元格顶 + ascent。
                baseline = body_h + (status_h - tm.tmHeight) / 2 + tm.tmAscent;
            }
            stats.status_baseline_y = baseline;
            if std::env::var("PDC_DEBUG_VIEW").is_ok() {
                eprintln!(
                    "debug_status: body_h={body_h} status_h={status_h} ascent={} descent={} baseline={baseline} glyph_bottom={}",
                    tm.tmAscent,
                    tm.tmDescent,
                    baseline + tm.tmDescent
                );
            }
            if !frame.status.is_empty() {
                let n = frame.status.len();
                if ExtTextOutW(
                    hdc,
                    10,
                    baseline,
                    Default::default(),
                    None,
                    windows::core::PCWSTR(frame.status.as_ptr()),
                    n as u32,
                    None,
                )
                .as_bool()
                {
                    stats.status_units = n as u32;
                }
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
    let mut s = String::with_capacity(file_name.len() + 80);
    s.push_str(file_name);
    s.push_str(" — ");
    push_grouped(&mut s, bytes);
    s.push_str(" 字节");
    if let Some(seg) = lines {
        s.push_str(" · 共 ");
        s.push_str(seg);
        s.push_str(" 行");
    }
    s.push_str(" · T1 ");
    s.push_str(&t1_ms.to_string());
    s.push_str(" ms");
    to_wide(&s)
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
        // R4：`<名> — <字节> 字节 · 共 <n> 行 · T1 <x> ms`
        let s = String::from_utf16(&status_text(
            "s1g.bin",
            1_073_741_824,
            Some("8,947,849"),
            57,
        ))
        .unwrap();
        assert!(s.starts_with("s1g.bin — "), "{s}");
        assert!(s.contains("1,073,741,824 字节"), "{s}");
        assert!(s.contains("共 8,947,849 行"), "{s}");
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
        assert!(s.contains("共 ≈ 1234 行"), "{s}");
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
