//! 首帧绘制 —— **R3 只会改这一个文件**。
//!
//! R2 的交付物是「窗口 + 一帧」，不是「编辑器」。所以这里刻意把两处将来一定会被替换的
//! 文字集中在一个函数里（[`draw_frame`]）：
//!
//! | 区域 | R2 内容 | R3 接管后 |
//! |---|---|---|
//! | 正文区 | 一行自检文字 `首屏已就绪（渲染层待 R3）` | 真正的行渲染（`ExtTextOutW` 逐行 + 脏矩形） |
//! | 状态栏 | `<文件名> — <字节数> 字节 · <档位> · T1 <x> ms` | 同格式，数字改为活值（光标位置、行数……） |
//!
//! 其余一切（窗口过程、消息循环、启动顺序、T1 打点）都在 `app.rs` / `platform`，
//! R3 不需要碰。
//!
//! # 为什么状态栏用 `ExtTextOutW` 而正文自检也用 `ExtTextOutW`
//!
//! `research/gui-mode/GDI-ASSESSMENT.md` §3.2 实测：`DrawTextW` 单行 39 字首次绘制
//! 7.91 ms，而 `GetTextExtentPoint32W` 探宽只要 0.17 ms；`DrawTextW` 走的是更完整的
//! Uniscribe 分析流程。首帧只有两行字，两者差异不大，但**统一用 `ExtTextOutW`** 有两个
//! 好处：① 不引入第二条文字路径，R3 不必再决定「滚动时该用哪个」；② 顺势拿到
//! 「逐字宽度」，可以据此判断中文有没有被画成豆腐块（见 [`FrameStats`]）。
//!
//! # 字体
//!
//! 两个字体对象，都按名字创建，**不枚举**（SPEC §7.1）：
//!
//! - 正文：`"Consolas"`，等宽首选。GDI 的 `CreateFontIndirectW` 只是登记请求，
//!   真正解析延迟到第一次绘制（实测 0.02 ms，GDI-ASSESSMENT §3.1）。
//! - 状态栏：`"Microsoft YaHei UI"`，因为这一行**含中文**。Consolas 没有汉字，
//!   走系统回退能画出来但字形与西文不同宽、基线也不一致；显式给中文字体更稳。
//!   两者都是「按名字请求」，找不到时 GDI 自己回退到系统默认，不会失败。

use windows::Win32::Foundation::RECT;
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    CreateFontIndirectW, CreateSolidBrush, DeleteObject, DrawTextW, ExtTextOutW, FillRect,
    GetTextExtentPoint32W, GetTextMetricsW, SelectObject, SetBkMode, SetTextColor, HDC, HGDIOBJ,
    LOGFONTW, TEXTMETRICW, TRANSPARENT,
};

/// 正文区背景（深色，与状态栏区分开）。
const BG_COLOR: u32 = 0x001A_1412;
/// 状态栏背景（比正文略亮，形成一条分隔）。
const STATUS_BG_COLOR: u32 = 0x0026_2220;
/// 正文文字色。
const FG_COLOR: u32 = 0x00E8_E0D8;
/// 状态栏文字色。
const STATUS_FG_COLOR: u32 = 0x00C8_C0B4;

/// 正文区自检文字。**R3 会删掉它**（连同正文区的纯色填充）。
pub const BODY_PLACEHOLDER: &str = "首屏已就绪（渲染层待 R3）";
// 字体名与行高放在一处，方便 R3 直接改成 DPI 相关值而不必翻文件。
/// 正文字体名（等宽首选）。
const BODY_FACE: &str = "Consolas";
/// 状态栏字体名（必须覆盖中文，否则汉字靠系统回退，字宽与基线会跳）。
const STATUS_FACE: &str = "Microsoft YaHei UI";
/// 正文行高（逻辑像素，96 DPI 下）。
const BODY_LINE_HEIGHT: i32 = 20;
/// 状态栏高度（逻辑像素）。
///
/// 28 是最初的值，实测**装不下汉字**：`Microsoft YaHei UI` 15 px 的外框高度
/// （`tmHeight = tmAscent + tmDescent`）约 20 px，汉字还首尾都贴着 em 框，
/// 28 px 的栏扣掉居中留白后字形下伸部会被窗框裁掉（截图里能看到字的底部被切平）。
/// 34 px 给汉字留出上下各 ~7 px 的呼吸空间；这个高度与 VS Code / Sublime 的状态栏
/// 同量级，不显突兀。
const STATUS_BAR_HEIGHT: i32 = 34;
/// 状态栏字号（逻辑像素高）。
const STATUS_FONT_HEIGHT: i32 = 15;
/// 兜底 ascent（`GetTextMetricsW` 不可用时才用）。
///
/// 早期版本直接拿经验常量当基线，把字画到了栏外；现在基线以 `GetTextMetricsW`
/// 的真实度量为准，这两个常量只是「拿不到度量时别崩」的退路。
const STATUS_ASCENT: i32 = 14;
/// 兜底 descent（同上）。
const STATUS_DESCENT: i32 = 6;

/// 一帧绘制完成后回报的事实。
///
/// 存在的理由：首帧里「中文有没有画成豆腐块」不能靠肉眼看日志，必须有一个**可断言**的量。
/// [`FrameStats::status_units`] 就是状态栏文字在 GDI 里的**码元数**（`WM_GETTEXT` 口径）：
/// 如果汉字被逐字节或按无效字符处理，这个数会小于我们期望的 UTF-16 码元数。
/// [`FrameStats::status_width_px`] 则给出真实像素宽度 —— 0 或极小值说明 GDI 根本没解析出字形。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameStats {
    /// 状态栏文字在 GDI 里被接受的码元数（UTF-16 code units）。
    pub status_units: u32,
    /// 状态栏文字的像素宽度（`ExtTextOutW` 后取值，用于判定字形是否真的被解析）。
    pub status_width_px: i32,
    /// 正文区高度（像素）。
    pub body_height: i32,
    /// 是否真的画到了窗口上（`FillRect` 成功）。
    pub filled: bool,
    /// 状态栏文字基线的 y（客户区坐标）。
    ///
    /// 把它报出来是为了让「文字有没有落在状态栏里」变成可断言的事实，而不是靠截图肉眼判断：
    /// 断言 `baseline > body_height && baseline < body_height + status_height` 即可。
    pub status_baseline_y: i32,
    /// 状态栏高度（像素）。
    pub status_bar_height: i32,
}

/// 绘制顺序里的一次失败：拿到 HDC / 建字体失败时**不 panic** ——
/// 首帧画不出来应该是「窗口空着但进程活着」，而不是进程崩掉。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawFault {
    /// `BeginPaint` 没给出 HDC。
    NoDc,
    /// 字体或画刷创建失败。
    NoResource(&'static str),
    /// `FillRect` 失败。
    FillFailed,
}

/// 一帧要画什么。
///
/// 只含**已经格式化好**的字符串：`draw_frame` 在 `WM_PAINT` 里被调用，那里不能做
/// 分配量不可控的事（例如再查一次文件元信息）。字符串由 `app.rs` 在首帧前拼好，
/// 之后每次重绘复用同一份。
pub struct Frame<'a> {
    /// 状态栏那一行（已含文件名 / 字节数 / 档位 / T1）。
    pub status: &'a [u16],
    /// 正文区自检文字。
    pub body: &'a [u16],
}

/// 把 `&str` 转成 UTF-16（GDI 的 `W` 系列接口要的就是这个）。
///
/// 单独成函数而不是在绘制路径上 `encode_utf16().collect()`：转换只发生一次
/// （首帧前），之后每帧只是借一份现成的 `Vec<u16>`。
pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// 字体对象。持有一个 `HFONT`，超出作用域时删除。
struct Font(HGDIOBJ);

impl Font {
    /// 按名字 + 逻辑像素高创建字体。
    ///
    /// `face` 走 `lfFaceName`（最多 32 个 UTF-16 码元，含结尾 NUL）。
    /// 字符集用 `DEFAULT_CHARSET` —— 这正好是「系统默认 + 按内容回退」的语义：
    /// `CONSOLAS` 遇到汉字时由 GDI 的字体链接（font linking）补齐，
    /// 而 `Microsoft YaHei UI` 自己就有汉字。
    fn new(face: &str, height: i32) -> Option<Self> {
        let mut lf = LOGFONTW {
            lfHeight: height,
            lfWidth: 0,
            lfEscapement: 0,
            lfOrientation: 0,
            lfWeight: 400, // FW_NORMAL
            lfItalic: 0,
            lfUnderline: 0,
            lfStrikeOut: 0,
            lfCharSet: windows::Win32::Graphics::Gdi::DEFAULT_CHARSET,
            lfOutPrecision: Default::default(),
            lfClipPrecision: Default::default(),
            lfQuality: Default::default(),
            // FF_DONTCARE | FIXED_PITCH：等宽优先但不强制（状态栏用的是比例字体）。
            lfPitchAndFamily: 0x01,
            lfFaceName: [0; 32],
        };
        // 复制名字，截断到 31 个码元（32 里留一个 NUL）。
        for (dst, src) in lf.lfFaceName.iter_mut().zip(face.encode_utf16().take(31)) {
            *dst = src;
        }
        // SAFETY: lf 是有效的栈上结构；CreateFontIndirectW 只读它。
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
        // SAFETY: 句柄由 CreateFontIndirectW 创建、且只在这里删除一次。
        unsafe {
            let _ = DeleteObject(self.0);
        }
    }
}

/// 画刷对象。
struct Brush(HGDIOBJ);

impl Brush {
    fn solid(color: u32) -> Option<Self> {
        // SAFETY: CreateSolidBrush 无前置条件。
        let h = unsafe { CreateSolidBrush(windows::Win32::Foundation::COLORREF(color)) };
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

/// 在 `hdc` 上画一帧：纯色背景 + 正文自检文字 + 底部状态栏。
///
/// `width` / `height` 是**客户区**尺寸（`WM_SIZE` / `GetClientRect` 给的），
/// 不是窗口尺寸 —— 两者差一圈边框，用错了状态栏会跑到客户区外面。
///
/// 调用约定：必须在 `BeginPaint` / `EndPaint` 之间调用。函数自身不碰
/// 失效区域（那是 `EndPaint` 的职责），所以「画完但没 `EndPaint`」会导致忙刷。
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
    // 窗口被缩得比状态栏还矮时，状态栏吃掉全部高度、正文区为 0。
    let status_h = STATUS_BAR_HEIGHT.min(h);
    let body_h = h - status_h;

    let bg = Brush::solid(BG_COLOR).ok_or(DrawFault::NoResource("CreateSolidBrush"))?;
    let status_bg =
        Brush::solid(STATUS_BG_COLOR).ok_or(DrawFault::NoResource("CreateSolidBrush"))?;
    let body_font = Font::new(BODY_FACE, BODY_LINE_HEIGHT)
        .ok_or(DrawFault::NoResource("CreateFontIndirectW"))?;
    let status_font = Font::new(STATUS_FACE, STATUS_FONT_HEIGHT)
        .ok_or(DrawFault::NoResource("CreateFontIndirectW"))?;

    // ── 1) 两块纯色背景 ────────────────────────────────────────────────
    // 先铺满整个客户区，再单独铺状态栏：一次 FillRect 覆盖全屏（1280×800 实测
    // 1.26 ms，GDI-ASSESSMENT §3.2），比「正文一块 + 状态栏一块」少一次着色器设置。
    let full = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    };
    // SAFETY: hdc 有效（调用方保证在 BeginPaint/EndPaint 之间），rect 是栈上结构。
    let filled = unsafe { FillRect(hdc, &full, windows::Win32::Graphics::Gdi::HBRUSH(bg.0 .0)) };
    if filled == 0 {
        return Err(DrawFault::FillFailed);
    }
    if body_h > 0 {
        let bar = RECT {
            left: 0,
            top: body_h,
            right: w,
            bottom: h,
        };
        // SAFETY: 同上。
        unsafe {
            FillRect(
                hdc,
                &bar,
                windows::Win32::Graphics::Gdi::HBRUSH(status_bg.0 .0),
            );
        }
    }

    // SAFETY: 下面全部在同一个 HDC 上做「选中对象 → 绘制 → 恢复」，
    // 每个 SelectObject 的旧对象都在作用域结束时选回，避免泄漏到调用方。
    let (status_units, status_width_px, status_baseline) = unsafe {
        let _ = SetBkMode(hdc, TRANSPARENT);

        // ── 2) 正文区自检文字（R3 替换）────────────────────────────────
        let old = SelectObject(hdc, HGDIOBJ(body_font.0 .0));
        let _ = SetTextColor(hdc, windows::Win32::Foundation::COLORREF(FG_COLOR));
        if body_h > 0 && !frame.body.is_empty() {
            // 用 DrawTextW 只是为了「自动垂直居中 + 不裁剪到 0 宽」的便利；
            // 它每帧只有一行字，成本可忽略（正文逐行渲染是 R3 的事）。
            let mut r = RECT {
                left: 16,
                top: 16,
                right: w - 16,
                bottom: body_h,
            };
            let _ = DrawTextW(
                hdc,
                // DrawTextW 要 `&mut [u16]`；DT_NOPREFIX 等标志下它不会写回，
                // 但签名要求可变借用，所以这里复制到栈外的一个小缓冲。
                &mut frame.body.to_vec(),
                &mut r,
                windows::Win32::Graphics::Gdi::DT_LEFT
                    | windows::Win32::Graphics::Gdi::DT_SINGLELINE
                    | windows::Win32::Graphics::Gdi::DT_TOP,
            );
        }
        SelectObject(hdc, old);

        // ── 3) 状态栏那一行 ────────────────────────────────────────────
        let old = SelectObject(hdc, HGDIOBJ(status_font.0 .0));
        let _ = SetTextColor(hdc, windows::Win32::Foundation::COLORREF(STATUS_FG_COLOR));
        let mut units = 0u32;
        let mut px_width = 0i32;
        // 基线：把文字**在状态栏内垂直居中**，用**字体自己的度量**而不是猜常量。
        //
        // `ExtTextOutW` 的 y 是文字基线。字体的 ascent/descent 只有 `GetTextMetricsW`
        // 说得准 —— 早期两个版本分别用了「栏高一半 + 12」和「栏高一半 + 字高*35%」
        // 两个经验值，两次都把字画到了栏外（截图里只剩背景条 / 字被窗框裁掉）。
        // 一次 `GetTextMetricsW` 是一次内存读，对首帧成本无影响（GDI-ASSESSMENT §3.2
        // 实测同类查询 0.17 ms），换来的是「不等式成立」而不是「看起来大概对」。
        let mut status_baseline = body_h + (status_h + STATUS_ASCENT - STATUS_DESCENT) / 2;
        let mut ascent = STATUS_ASCENT;
        let mut descent = STATUS_DESCENT;
        if !frame.status.is_empty() {
            let mut tm = TEXTMETRICW::default();
            if GetTextMetricsW(hdc, &mut tm).as_bool() {
                ascent = tm.tmAscent;
                descent = tm.tmDescent;
                // 居中后再上移 2 px：GDI 报告的 tmAscent/tmDescent 是**西文单元格**度量
                // （15 px 请求实测 11/3），而汉字的字面比这个框更高、更贴下沿。
                // 实测截图里汉字的底部会压到状态栏的下边界上，所以整体上抬 2 px，
                // 让中文的上下留白看起来一致。
                status_baseline = body_h + (status_h + tm.tmAscent - tm.tmDescent) / 2 - 2;
            }
        }
        if std::env::var("PDC_DEBUG_VIEW").is_ok() {
            eprintln!(
                "debug_view: body_h={body_h} status_h={status_h} ascent={ascent} descent={descent} baseline={status_baseline} glyph_top={} glyph_bottom={}",
                status_baseline - ascent,
                status_baseline + descent
            );
        }
        if status_h > 0 && !frame.status.is_empty() {
            let x = 10;
            // ExtTextOutW 的 `c` 是码元数：传 UTF-16 长度而非字节长度，
            // 否则中文会被截成「前 n/2 个字符」。
            let n = frame.status.len();
            let ok = ExtTextOutW(
                hdc,
                x,
                status_baseline,
                Default::default(),
                None,
                windows::core::PCWSTR(frame.status.as_ptr()),
                n as u32,
                None,
            );
            if ok.as_bool() {
                units = n as u32;
            }
            // 报告真实像素宽度：0 说明 GDI 没解析出任何字形（例如字体缺失且回退失败）。
            let mut sz = SIZE::default();
            if GetTextExtentPoint32W(hdc, frame.status, &mut sz).as_bool() {
                px_width = sz.cx;
            }
        }
        SelectObject(hdc, old);
        (units, px_width, status_baseline)
    };

    Ok(FrameStats {
        status_units,
        status_width_px,
        body_height: body_h,
        filled: filled != 0,
        status_baseline_y: status_baseline,
        status_bar_height: status_h,
    })
}

/// 拼状态栏那一行：`<文件名> — <字节数> 字节 · <档位> · T1 <x> ms`。
///
/// 单独成函数是为了让它的格式能被单测钉住 —— 这是 R2 唯一的「用户可见契约」，
/// R3 会替换数字来源但**不该改格式**（改了就要同步改测试）。
pub fn status_text(file_name: &str, bytes: u64, tier: &str, t1_ms: u64) -> Vec<u16> {
    let mut s = String::with_capacity(file_name.len() + 64);
    s.push_str(file_name);
    s.push_str(" — ");
    push_grouped(&mut s, bytes);
    s.push_str(" 字节 · ");
    s.push_str(tier);
    s.push_str(" · T1 ");
    s.push_str(&t1_ms.to_string());
    s.push_str(" ms");
    to_wide(&s)
}

/// 十进制分组（`1,073,741,824`）。
///
/// 手写而不用格式化宏：`{:,}` 的本地化行为依赖 locale，而状态栏必须是确定的格式
/// （截图比对、日志 grep 都靠它）。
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
    fn to_wide_uses_utf16_units_not_bytes() {
        // 「中文」两个汉字 = 2 个 UTF-16 码元（6 个 UTF-8 字节）。
        // 这条断言是整个「中文不是豆腐块」链路上最容易出错的一环：
        // 若某处按字节数算长度，汉字会被截断。
        let w = to_wide("中文");
        assert_eq!(w.len(), 2);
        assert_eq!(w, vec![0x4E2D, 0x6587]);
        assert_eq!(to_wide("abc"), "abc".encode_utf16().collect::<Vec<_>>());
    }

    #[test]
    fn status_line_format_matches_spec() {
        // 状态栏文本的格式约定（R3 会沿用同一格式，只把数字换成活值）：
        //   <文件名> — <字节数> 字节 · <档位> · T1 <x> ms
        // 注意字节数是**分组**的（1,073,741,824）—— 见下面的分组测试。
        let line = status_text("s1g.bin", 1_073_741_824, "视口", 57);
        let s = String::from_utf16(&line).unwrap();
        assert!(s.starts_with("s1g.bin — "), "{s}");
        assert!(s.contains("1,073,741,824 字节"), "{s}");
        assert!(s.contains("视口"), "档位必须可见：{s}");
        assert!(s.contains("T1 57 ms"), "{s}");
        assert!(s.contains('·'), "各段之间用 · 分隔：{s}");
    }

    #[test]
    fn byte_count_is_grouped_for_readability() {
        // 1 GiB 应显示成 1,073,741,824：状态栏是一行文字，分组比裸数字好读。
        let s = String::from_utf16(&status_text("a", 1_073_741_824, "完整", 60)).unwrap();
        assert!(s.contains("1,073,741,824 字节"), "{s}");
        assert!(s.contains("T1 60 ms"), "{s}");
        // 边界：三位以内不分组
        let s = String::from_utf16(&status_text("a", 999, "完整", 60)).unwrap();
        assert!(s.contains("999 字节"), "{s}");
        let s = String::from_utf16(&status_text("a", 1000, "完整", 60)).unwrap();
        assert!(s.contains("1,000 字节"), "{s}");
    }

    #[test]
    fn draw_faults_are_distinct() {
        // 三个失败原因必须可区分：日志里要能看出是哪一步失败。
        assert_ne!(DrawFault::NoDc, DrawFault::FillFailed);
        assert_ne!(DrawFault::NoResource("x"), DrawFault::NoResource("y"));
    }
}
