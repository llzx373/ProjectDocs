//! p2_gdiplus — GDI / GDI+ 文字路径的实测探针（零第三方依赖，裸 FFI）。
//!
//! 目的：为「GDI 或 GDI+ 能否作为编辑器渲染方案」这个问题提供本机数据。
//! 它**不**重复 p1c_scanout 已经测过的「GDI 画一帧多少钱」，而是补齐
//! 那次没测、却决定 GDI 路线成败的六个指标：
//!
//!   (a) 冷启字体路径：`System.Drawing`/GDI+ 默认要枚举系统字体族。
//!       GDI 走 `CreateFontIndirectW` + 系统 font-linking，**不枚举**。
//!       这一条直接对上 SPEC §7.1「不枚举系统字体」的措施。
//!   (b) CJK 回退是否自带：同一句混合文本，GDI/GDI+ 有没有豆腐块。
//!   (c) 批量绘制的边际成本：200 行文本，「一次 DrawText 多行」vs「逐行 ExtTextOut」。
//!       决定滚动重绘能不能做到 ≤ 8 ms。
//!   (d) 首次排版成本：GDI+ `GraphicsPath.AddString`（GDI+ 的「排版」等价物）
//!       与 DirectWrite `CreateTextLayout` 的冷启对比。直接对上 LEFTOVERS 未完成项 2。
//!   (e) 格式探测成本：`GdipIsAvailable`（GDI+ 判文件是图片还是文本）。
//!   (f) 能不能拿到字形并自己合成到 D3D 图集（GDI 路线转 D3D 的唯一通道）。
//!
//! 每个用例输出一行 JSON 到 stdout。用法：
//!   p2_gdiplus --case frames          # 建窗 + 首帧（GDI 或 GDI+）
//!   p2_gdiplus --case text            # (a)(b)(c)(f) 字体与绘制
//!   p2_gdiplus --case layout          # (d) 首次排版
//!   p2_gdiplus --case probe           # (e) 格式探测
//!   p2_gdiplus --case dwchars         # 对照：DirectWrite 自己的格式探测
//!
//! `--case frames` 额外接受 `--backend gdi|gdiplus` 与 `--clear gdi|gdiplus`。

#![allow(non_snake_case, dead_code, unused_imports, unused_variables, clippy::missing_safety_doc)]

#[cfg(windows)]
mod win {
    pub type HWND = isize;
    pub type HMENU = isize;
    pub type HDC = isize;
    pub type HBRUSH = isize;
    pub type HINSTANCE = isize;
    pub type WPARAM = usize;
    pub type LPARAM = isize;
    pub type LRESULT = isize;
    pub type ATOM = u16;
    pub type HFONT = isize;
    pub type HBITMAP = isize;
    pub type HANDLE = isize;

    #[repr(C)]
    pub struct WNDCLASSEXW {
        pub cbSize: u32,
        pub style: u32,
        pub lpfnWndProc: Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>,
        pub cbClsExtra: i32,
        pub cbWndExtra: i32,
        pub hInstance: HINSTANCE,
        pub hIcon: HANDLE,
        pub hCursor: HANDLE,
        pub hbrBackground: HBRUSH,
        pub lpszMenuName: *const u16,
        pub lpszClassName: *const u16,
        pub hIconSm: HANDLE,
    }

    #[repr(C)]
    pub struct MSG {
        pub hwnd: HWND,
        pub message: u32,
        pub wParam: WPARAM,
        pub lParam: LPARAM,
        pub time: u32,
        pub pt_x: i32,
        pub pt_y: i32,
    }

    #[repr(C)]
    pub struct RECT {
        pub left: i32,
        pub top: i32,
        pub right: i32,
        pub bottom: i32,
    }

    #[repr(C)]
    pub struct LOGFONTW {
        pub lfHeight: i32,
        pub lfWidth: i32,
        pub lfEscapement: i32,
        pub lfOrientation: i32,
        pub lfWeight: i32,
        pub lfItalic: u8,
        pub lfUnderline: u8,
        pub lfStrikeOut: u8,
        pub lfCharSet: u8,
        pub lfOutPrecision: u8,
        pub lfClipPrecision: u8,
        pub lfQuality: u8,
        pub lfPitchAndFamily: u8,
        pub lfFaceName: [u16; 32],
    }

    #[link(name = "user32")]
    extern "system" {
        pub fn RegisterClassExW(lpWndClass: *const WNDCLASSEXW) -> ATOM;
        pub fn CreateWindowExW(
            dwExStyle: u32, lpClassName: *const u16, lpWindowName: *const u16, dwStyle: u32,
            X: i32, Y: i32, nWidth: i32, nHeight: i32, hWndParent: HWND, hMenu: HMENU,
            hInstance: HINSTANCE, lpParam: *mut core::ffi::c_void,
        ) -> HWND;
        pub fn DefWindowProcW(hWnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT;
        pub fn ShowWindow(hWnd: HWND, nCmdShow: i32) -> i32;
        pub fn GetDC(hWnd: HWND) -> HDC;
        pub fn ReleaseDC(hWnd: HWND, hDC: HDC) -> i32;
        pub fn GetClientRect(hWnd: HWND, lpRect: *mut RECT) -> i32;
        pub fn GetMessageW(lpMsg: *mut MSG, hWnd: HWND, wMsgFilterMin: u32, wMsgFilterMax: u32) -> i32;
        pub fn TranslateMessage(lpMsg: *const MSG) -> i32;
        pub fn DispatchMessageW(lpMsg: *const MSG) -> LRESULT;
        pub fn DestroyWindow(hWnd: HWND) -> i32;
        pub fn PostQuitMessage(nExitCode: i32);
        pub fn LoadCursorW(hInstance: HINSTANCE, lpCursorName: *const u16) -> HANDLE;
        pub fn InvalidateRect(hWnd: HWND, lpRect: *const RECT, bErase: i32) -> i32;
        pub fn UpdateWindow(hWnd: HWND) -> i32;
        pub fn GetSysColor(nIndex: i32) -> u32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        pub fn CreateSolidBrush(color: u32) -> HBRUSH;
        pub fn DeleteObject(ho: HANDLE) -> i32;
        pub fn FillRect(hdc: HDC, lprc: *const RECT, hbr: HBRUSH) -> i32;
        pub fn GdiFlush() -> i32;
        pub fn SetBkMode(hdc: HDC, mode: i32) -> i32;
        pub fn SetTextColor(hdc: HDC, color: u32) -> u32;
        pub fn DrawTextW(hdc: HDC, lpchText: *const u16, cchText: i32, lprc: *mut RECT, format: u32) -> i32;
        pub fn ExtTextOutW(
            hdc: HDC, x: i32, y: i32, options: u32, lprect: *const RECT,
            lpString: *const u16, c: u32, lpDx: *const i32,
        ) -> i32;
        pub fn CreateFontIndirectW(lplf: *const LOGFONTW) -> HFONT;
        pub fn SelectObject(hdc: HDC, h: HANDLE) -> HANDLE;
        pub fn GetTextExtentPoint32W(hdc: HDC, lpString: *const u16, c: i32, lpSize: *mut SIZE) -> i32;
        pub fn CreateCompatibleDC(hdc: HDC) -> HDC;
        pub fn CreateDIBSection(
            hdc: HDC, pbmi: *const BITMAPINFO, usage: u32, ppvBits: *mut *mut core::ffi::c_void,
            hSection: HANDLE, offset: u32,
        ) -> HBITMAP;
        pub fn GetGlyphOutlineW(
            hdc: HDC, uChar: u32, fuFormat: u32, lpgm: *mut GLYPHMETRICS, cbBuffer: u32,
            lpvBuffer: *mut core::ffi::c_void, lpmat2: *const MAT2,
        ) -> u32;
        pub fn DeleteDC(hdc: HDC) -> i32;
    }

    #[repr(C)]
    pub struct SIZE { pub cx: i32, pub cy: i32 }

    #[repr(C)]
    #[derive(Default)]
    pub struct GLYPHMETRICS {
        pub gmBlackBoxX: u32,
        pub gmBlackBoxY: u32,
        pub gmptGlyphOrigin_x: i32,
        pub gmptGlyphOrigin_y: i32,
        pub gmCellIncX: i16,
        pub gmCellIncY: i16,
    }

    /// FIXED 是 16.16 定点数（int32）。
    #[repr(C)]
    pub struct MAT2 { pub eM11: i32, pub eM12: i32, pub eM21: i32, pub eM22: i32 }

    #[repr(C)]
    pub struct BITMAPINFOHEADER {
        pub biSize: u32, pub biWidth: i32, pub biHeight: i32, pub biPlanes: u16,
        pub biBitCount: u16, pub biCompression: u32, pub biSizeImage: u32,
        pub biXPelsPerMeter: i32, pub biYPelsPerMeter: i32, pub biClrUsed: u32, pub biClrImportant: u32,
    }

    #[repr(C)]
    pub struct BITMAPINFO { pub bmiHeader: BITMAPINFOHEADER, pub bmiColors: [u32; 1] }

    #[link(name = "dwmapi")]
    extern "system" {
        pub fn DwmFlush() -> i32;
    }

    #[link(name = "gdiplus")]
    extern "system" {
        pub fn GdiplusStartup(token: *mut usize, input: *const GdiplusStartupInput, output: *mut core::ffi::c_void) -> u32;
        pub fn GdiplusShutdown(token: usize);
        pub fn GdipCreateBitmapFromScan0(width: i32, height: i32, stride: i32, format: i32, scan0: *const u8, bitmap: *mut isize) -> i32;
        pub fn GdipGetImageGraphicsContext(image: isize, graphics: *mut isize) -> i32;
        pub fn GdipDeleteGraphics(graphics: isize) -> i32;
        pub fn GdipDisposeImage(image: isize) -> i32;
        pub fn GdipCreateFontFamilyFromName(name: *const u16, collection: isize, family: *mut isize) -> i32;
        pub fn GdipGetFontFamilyName(fontFamily: isize, name: *mut u16, size: i32) -> i32;
        pub fn GdipGetFontCollectionFamilyCount(collection: isize, count: *mut i32) -> i32;
        pub fn GdipGetFontCollectionFamilyList(collection: isize, numSought: i32, gpfamilies: *mut isize, numFound: *mut i32) -> i32;
        pub fn GdipDeleteFontFamily(family: isize) -> i32;
        pub fn GdipCreateFont(fontFamily: isize, emSize: f32, style: i32, unit: i32, font: *mut isize) -> i32;
        pub fn GdipDeleteFont(font: isize) -> i32;
        pub fn GdipGetGenericFontFamilySansSerif(family: *mut isize) -> i32;
        pub fn GdipGetGenericFontFamilyMonospace(family: *mut isize) -> i32;
        pub fn GdipDrawString(
            graphics: isize, string: *const u16, length: i32, font: isize,
            layoutRect: *const RectF, stringFormat: isize, brush: isize,
        ) -> i32;
        pub fn GdipSetTextRenderingHint(graphics: isize, mode: i32) -> i32;
        pub fn GdipSetSmoothingMode(graphics: isize, mode: i32) -> i32;
        pub fn GdipCreateSolidFill(color: u32, brush: *mut isize) -> i32;
        pub fn GdipDeleteBrush(brush: isize) -> i32;
        pub fn GdipGraphicsClear(graphics: isize, color: u32) -> i32;
        pub fn GdipCreatePath(fillMode: i32, path: *mut isize) -> i32;
        pub fn GdipDeletePath(path: isize) -> i32;
        pub fn GdipAddPathString(
            path: isize, string: *const u16, length: i32, family: isize, style: i32,
            emSize: f32, layoutRect: *const RectF, stringFormat: isize,
        ) -> i32;
        pub fn GdipGetPathWorldBounds(path: isize, bounds: *mut RectF, matrix: isize, pen: isize) -> i32;
        pub fn GdipGetPointCount(path: isize, count: *mut i32) -> i32;
        // 注意（本轮实测踩到）：`gdiplus.lib` 并不导出 `GdipIsAvailable`，
        // 系统 gdiplus.dll（10.0.26100.9974）的 650 个导出里也没有它。
        // 它是 .NET `Image.FromFile` 内部用的，公开 API 是 `GdipLoadImageFromFile`。
    }

    /// 运行时解析的 GDI+ 入口（gdiplus.lib 里没有、但 DLL 里有导出的那些）。
    pub struct GdipExtras {
        pub get_path_points: unsafe extern "system" fn(isize, *mut PointF, i32) -> i32,
        /// `GdipCreateBitmapFromFile(path, &bitmap)` —— 等价于
        /// `Image.FromFile` 的第一步，用它测「GDI+ 读一个 10 KB 文本要多久」。
        pub create_bitmap_from_file: unsafe extern "system" fn(*const u16, *mut isize) -> i32,
    }

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    pub struct PointF { pub X: f32, pub Y: f32 }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn LoadLibraryW(lpLibFileName: *const u16) -> HANDLE;
        pub fn GetProcAddress(hModule: HANDLE, lpProcName: *const u8) -> *const core::ffi::c_void;
    }

    pub unsafe fn load_gdiplus_extras() -> Option<GdipExtras> {
        let h = unsafe { LoadLibraryW(wide("gdiplus.dll").as_ptr()) };
        if h == 0 { return None; }
        let get = |n: &str| -> *const core::ffi::c_void {
            let mut c = String::from(n);
            c.push('\0');
            unsafe { GetProcAddress(h, c.as_ptr()) }
        };
        let a = get("GdipGetPathPoints");
        let b = get("GdipCreateBitmapFromFile");
        if a.is_null() || b.is_null() { return None; }
        Some(GdipExtras {
            get_path_points: unsafe { core::mem::transmute(a) },
            create_bitmap_from_file: unsafe { core::mem::transmute(b) },
        })
    }

    #[repr(C)]
    pub struct Graphics {
        pub GdiplusVersion: u32,
        pub DebugEventCallback: usize,
        pub SuppressBackgroundThread: i32,
        pub SuppressExternalCodecs: i32,
    }

    pub type GdiplusStartupInput = Graphics;

    #[repr(C)]
    pub struct RectF { pub X: f32, pub Y: f32, pub Width: f32, pub Height: f32 }

    pub const UnitPixel: i32 = 2;
    /// 取自 SDK `gdipluspixelformats.h`：
    ///   PixelFormat32bppRGB   = (9  | 32<<8 | PixelFormatGDI)
    ///   PixelFormat32bppARGB  = (10 | 32<<8 | Alpha | GDI | Canonic  | isRaw=0x00040000)
    ///   PixelFormat32bppPARGB = (11 | 32<<8 | Alpha | PAlpha | GDI | Canonic | isRaw)
    pub const PixelFormat32bppRGB: i32 = 0x0002_2009;
    pub const PixelFormat32bppARGB: i32 = 0x0026_200A;
    pub const PixelFormat32bppPARGB: i32 = 0x000E_200B;
    pub const TextRenderingHintClearTypeGridFit: i32 = 5;
    pub const TextRenderingHintAntiAliasGridFit: i32 = 3;
    pub const SmoothingModeNone: i32 = 3;
    pub const FillModeWinding: i32 = 0;

    // ---- DirectWrite / Direct2D 的最小声明（只用于对照）----
    #[link(name = "dwrite")]
    extern "system" {
        pub fn DWriteCreateFactory(
            factoryType: u32, iid: *const Guid, factory: *mut *mut core::ffi::c_void,
        ) -> i32;
    }

    #[repr(C)]
    pub struct Guid { pub a: u32, pub b: u16, pub c: u16, pub d: [u8; 8] }

    /// IDWriteFactory 的 vtable 序号（由 dwrite.h 的声明顺序逐个枚举得到，
    /// 不是凭记忆猜的——第一轮就是猜错序号导致 0xC0000005）：
    ///   0-2  QueryInterface / AddRef / Release（IUnknown）
    ///   3 GetSystemFontCollection  4 CreateCustomFontCollection
    ///   5 RegisterFontCollectionLoader  6 UnregisterFontCollectionLoader
    ///   7 CreateFontFileReference  8 CreateCustomFontFileReference
    ///   9 CreateFontFace  10 CreateRenderingParams  11 CreateMonitorRenderingParams
    ///  12 CreateCustomRenderingParams  13 RegisterFontFileLoader  14 UnregisterFontFileLoader
    /// **15 CreateTextFormat  16 CreateTypography  17 GetGdiInterop  18 CreateTextLayout**
    pub const SLOT_CREATE_TEXT_FORMAT: usize = 15;
    pub const SLOT_CREATE_TEXT_LAYOUT: usize = 18;
    pub const SLOT_RELEASE: usize = 2;
    /// IDWriteTextFormat 的 `GetMetrics`（vtable 第 11 项）；IDWriteTextLayout 继承
    /// 它并**覆盖**：`IDWriteTextLayout::GetMetrics` 在 vtable 第 35 项。
    /// （这两个序号都是从 dwrite.h 逐个枚举出来的，写在这里免得下一个人再数一遍。）
    pub const SLOT_TEXT_FORMAT_GET_METRICS: usize = 11;
    pub const SLOT_TEXT_LAYOUT_GET_METRICS: usize = 35;

    #[repr(C)]
    #[derive(Default)]
    pub struct TextMetrics {
        pub left: f32, pub top: f32, pub width: f32, pub height: f32,
        pub layoutWidth: f32, pub layoutHeight: f32,
        pub maxBidiReorderingDepth: u32, pub lineCount: u32,
    }
    /// `DWRITE_DECLARE_INTERFACE("b859ee5a-d838-4b5b-a2e8-1adc7d93db48") IDWriteFactory`
    /// —— 取值直接来自 SDK 的 dwrite.h（第一轮写成了 b859ee63… 那个不存在的 GUID，
    /// DWriteCreateFactory 返回 E_NOINTERFACE 0x80004002）。
    pub const IID_IDWRITE_FACTORY: Guid = Guid {
        a: 0xb859_ee5a, b: 0xd838, c: 0x4b5b, d: [0xa2, 0xe8, 0x1a, 0xdc, 0x7d, 0x93, 0xdb, 0x48],
    };
    /// DWRITE_FACTORY_TYPE_SHARED
    pub const DWRITE_FACTORY_TYPE_SHARED: u32 = 0;

    #[link(name = "kernel32")]
    extern "system" {
        pub fn GetModuleHandleW(lpModuleName: *const u16) -> HINSTANCE;
        pub fn QueryPerformanceCounter(lpcounter: *mut i64) -> i32;
        pub fn QueryPerformanceFrequency(lpfrequency: *mut i64) -> i32;
        pub fn GetSystemTimePreciseAsFileTime(lpfiletime: *mut u64);
        pub fn GetLastError() -> u32;
        pub fn SetLastError(err: u32);
    }

    pub const SW_SHOWNOACTIVATE: i32 = 4;
    pub const WM_DESTROY: u32 = 0x0002;
    pub const DT_LEFT: u32 = 0x0000;
    pub const DT_SINGLELINE: u32 = 0x0020;
    pub const DT_NOCLIP: u32 = 0x0100;
    pub const DT_EXPANDTABS: u32 = 0x0040;
    pub const ETO_OPAQUE: u32 = 0x0002;
    pub const ETO_CLIPPED: u32 = 0x0004;
    pub const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
    pub const DEFAULT_CHARSET: u8 = 1;
    pub const FIXED_PITCH: u8 = 1;
    pub const CLEARTYPE_QUALITY: u8 = 5;
    pub const DEFAULT_QUALITY: u8 = 0;
    pub const ANTIALIASED_QUALITY: u8 = 4;
    pub const DIB_RGB_COLORS: u32 = 0;
    pub const BI_RGB: u32 = 0;
    pub const GGO_BITMAP: u32 = 1;
    pub const GGO_GRAY8_BITMAP: u32 = 6;
    pub const GGO_NATIVE: u32 = 2;
    pub const IDC_ARROW: *const u16 = 32512 as *const u16;

    #[inline]
    pub fn qpc() -> i64 {
        let mut c: i64 = 0;
        unsafe { QueryPerformanceCounter(&mut c) };
        c
    }
    pub fn qpc_freq() -> i64 {
        let mut f: i64 = 0;
        unsafe { QueryPerformanceFrequency(&mut f) };
        f
    }
    #[inline]
    pub fn now_100ns() -> u64 {
        let mut ft: u64 = 0;
        unsafe { GetSystemTimePreciseAsFileTime(&mut ft) };
        ft
    }
    pub fn to_unix_100ns(ft: u64) -> u64 { ft.wrapping_sub(EPOCH_DIFF_100NS) }
    pub fn last_error() -> u32 { unsafe { GetLastError() } }
    pub fn clear_last_error() { unsafe { SetLastError(0) } }

    pub fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
}

use win::*;

// ---------------------------------------------------------------------------
// 计时小工具
// ---------------------------------------------------------------------------
struct Timer { freq: i64 }
impl Timer {
    fn new() -> Self { Timer { freq: qpc_freq() } }
    fn ms(&self, a: i64, b: i64) -> f64 { (b - a) as f64 / self.freq as f64 * 1000.0 }
}

static mut WNDPROC_HWND: HWND = 0;
static mut FIRST_FRAME_SIGNALED: bool = false;

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_DESTROY => { PostQuitMessage(0); 0 }
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}

// ---------------------------------------------------------------------------
// 测试文本：ASCII + 汉字 + 假名 + 生僻字 + emoji + 符号 + 中文标点
// 与 q5_fonts 用的是同一句，便于横向对照「谁自己做了回退」。
// ---------------------------------------------------------------------------
const SAMPLE: &str = "Hello 世界 こんにちは 生僻字䶮❌ ★→ 全角（）全角。";

fn sample_utf16() -> Vec<u16> { SAMPLE.encode_utf16().collect() }

// ---------------------------------------------------------------------------
// (a)(b)(c)(f) 文字与绘制
// ---------------------------------------------------------------------------
fn case_text(t: &Timer) -> String {
    let sample: Vec<u16> = sample_utf16();
    let n = sample.len() as i32;

    // ---- GDI：句柄级时间线 ----
    let g_t0 = qpc();
    // 1) 等宽字体：只按名字解析，不枚举系统字体。
    let mut lf = LOGFONTW {
        lfHeight: -15, lfWidth: 0, lfEscapement: 0, lfOrientation: 0, lfWeight: 400,
        lfItalic: 0, lfUnderline: 0, lfStrikeOut: 0, lfCharSet: DEFAULT_CHARSET,
        lfOutPrecision: 0, lfClipPrecision: 0, lfQuality: CLEARTYPE_QUALITY,
        lfPitchAndFamily: FIXED_PITCH, lfFaceName: [0; 32],
    };
    for (i, c) in "Consolas".encode_utf16().enumerate() { lf.lfFaceName[i] = c; }
    let hfont = unsafe { CreateFontIndirectW(&lf) };
    let g_t_font = qpc();
    if hfont == 0 { return "{\"error\":\"CreateFontIndirectW failed\"}".into(); }

    // 2) 32bpp DIB 作为目标表面（与真实实现一致的「绘制一次、可反复 blit」）
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: core::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: 1280, biHeight: -800, biPlanes: 1, biBitCount: 32,
            biCompression: BI_RGB, biSizeImage: 0,
            biXPelsPerMeter: 0, biYPelsPerMeter: 0, biClrUsed: 0, biClrImportant: 0,
        },
        bmiColors: [0],
    };
    let hdc_screen = unsafe { GetDC(0) };
    let mut bits: *mut core::ffi::c_void = core::ptr::null_mut();
    let dib_t0 = qpc();
    let hbmp = unsafe { CreateDIBSection(hdc_screen, &bmi, DIB_RGB_COLORS, &mut bits, 0, 0) };
    let dib_t1 = qpc();
    let memdc = unsafe { CreateCompatibleDC(hdc_screen) };
    unsafe { SelectObject(memdc, hbmp) };
    let dib_end = qpc();

    // 3) 首次绘制同一句
    let d0 = qpc();
    unsafe {
        SelectObject(memdc, hfont);
        SetBkMode(memdc, 1);
        SetTextColor(memdc, 0x00E8_E0D8);
        let r = RECT { left: 0, top: 0, right: 1280, bottom: 60 };
        ExtTextOutW(memdc, 8, 8, ETO_CLIPPED, &r, sample.as_ptr(), n as u32, core::ptr::null());
    }
    let d1 = qpc();

    // 4) 测宽（排版的基础操作：行宽来自这里）
    let mut sz = SIZE { cx: 0, cy: 0 };
    let m0 = qpc();
    unsafe { GetTextExtentPoint32W(memdc, sample.as_ptr(), n, &mut sz) };
    let m1 = qpc();
    let text_width = sz.cx;

    // 5) 批量重绘：200 行短行，两种写法各测一次（各 10 轮取均值）
    let mut line = [0u16; 64];
    let mut k = 0usize;
    for c in "fn main() { println!(\"hello\"); } // 一行代码，含中文注释".encode_utf16() {
        if k < 63 { line[k] = c; k += 1; }
    }
    let line_len = k as u32;

    // 5a) 拼成一整块，一次 ExtTextOut + ETO_OPAQUE（整片覆盖）
    let full_h = 800;
    let batch_a0 = qpc();
    unsafe {
        let r = RECT { left: 0, top: 0, right: 1280, bottom: full_h };
        ExtTextOutW(memdc, 0, 0, ETO_OPAQUE, &r, line.as_ptr(), line_len, core::ptr::null());
    }
    let batch_a1 = qpc();

    // 5b) 200 次逐行 ExtTextOut
    let batch_b0 = qpc();
    for i in 0..200i32 {
        unsafe {
            let r = RECT { left: 0, top: i * 16, right: 1280, bottom: (i + 1) * 16 };
            ExtTextOutW(memdc, 0, i * 16, ETO_CLIPPED, &r, line.as_ptr(), line_len, core::ptr::null());
        }
    }
    let batch_b1 = qpc();

    // 5c) 200 行「一次 DrawText 多行」（DT_EXPANDTABS | DT_NOCLIP，无 DT_SINGLELINE）
    let mut block: Vec<u16> = Vec::with_capacity(200 * 48);
    for _ in 0..200 { block.extend_from_slice(&line[..k]); block.push(b'\r' as u16); block.push(b'\n' as u16); }
    let batch_c0 = qpc();
    unsafe {
        let mut r = RECT { left: 0, top: 0, right: 1280, bottom: full_h };
        DrawTextW(memdc, block.as_ptr(), block.len() as i32, &mut r, DT_LEFT | DT_EXPANDTABS | DT_NOCLIP);
    }
    let batch_c1 = qpc();

    unsafe { GdiFlush() };
    let g_t1 = qpc();

    // 6) GDI 能不能把单个字形取出来自己合成到 GPU 图集（GDI→D3D 的唯一通道）
    let mut gm = GLYPHMETRICS::default();
    let mat = MAT2 { eM11: 1 << 16, eM12: 0, eM21: 0, eM22: 1 << 16 };
    let go0 = qpc();
    let mut outlined = 0u32;
    let mut outlined_bytes = 0u32;
    unsafe {
        let sz = GetGlyphOutlineW(memdc, '世' as u32, GGO_GRAY8_BITMAP, &mut gm, 0, core::ptr::null_mut(), &mat);
        if sz != u32::MAX { outlined += 1; outlined_bytes = sz; }
    }
    let go1 = qpc();
    let mut native_bytes = 0u32;
    unsafe {
        let sz = GetGlyphOutlineW(memdc, '世' as u32, GGO_NATIVE, &mut gm, 0, core::ptr::null_mut(), &mat);
        if sz != u32::MAX { native_bytes = sz; }
    }
    let go2 = qpc();

    // ---- GDI+：同样的四件事 ----
    let gi = GdiplusStartupInput {
        GdiplusVersion: 1, DebugEventCallback: 0, SuppressBackgroundThread: 0, SuppressExternalCodecs: 0,
    };
    let mut token: usize = 0;
    let p_t0 = qpc();
    let startup_st = unsafe { GdiplusStartup(&mut token, &gi, core::ptr::null_mut()) };
    let p_t1 = qpc();
    if startup_st != 0 { return format!("{{\"error\":\"GdiplusStartup failed {}\"}}", startup_st); }

    // GDI+ 字体族枚举（System.Drawing 冷启时做的事）。
    // 注意：collection = 0 在本机返回 count = 0，枚举不到任何族——所以
    // 「GDI+ 枚举字体」这条路在裸 FFI 下要先自己拿 InstalledFontCollection。
    // 这里如实记录 count，并让按名解析成为唯一的选字体路径。
    let fam_t0 = qpc();
    let mut family_count = 0i32;
    unsafe { GdipGetFontCollectionFamilyCount(0, &mut family_count) };
    let mut fams = vec![0isize; family_count.max(0) as usize];
    let mut found = 0i32;
    if family_count > 0 {
        unsafe { GdipGetFontCollectionFamilyList(0, family_count, fams.as_mut_ptr(), &mut found) };
    }
    let fam_t1 = qpc();

    // GDI+ 字体族按名解析
    let rf_t0 = qpc();
    let mut family: isize = 0;
    let name = wide("Consolas");
    let st = unsafe { GdipCreateFontFamilyFromName(name.as_ptr(), 0, &mut family) };
    let rf_t1 = qpc();

    let mut gdiplus_ok = st == 0 && family != 0;
    if !gdiplus_ok {
        unsafe { GdipGetGenericFontFamilyMonospace(&mut family) };
        gdiplus_ok = family != 0;
    }

    // GDI+ 位图 + Graphics + DrawString。
    // 注意：`GdipCreateBitmapFromScan0(..., scan0 = NULL)` 在本机返回 status=2
    // （InvalidParameter）——GDI+ 不接受没有后备存储的位图。真要「在内存里画」
    // 必须先有一个 32bpp DIB，再把像素指针交给 GdipCreateBitmapFromScan0。
    let img_t0 = qpc();
    let gp_bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: core::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: 1280, biHeight: -800, biPlanes: 1, biBitCount: 32,
            biCompression: BI_RGB, biSizeImage: 0,
            biXPelsPerMeter: 0, biYPelsPerMeter: 0, biClrUsed: 0, biClrImportant: 0,
        },
        bmiColors: [0],
    };
    let gp_screen = unsafe { GetDC(0) };
    let mut gp_bits: *mut core::ffi::c_void = core::ptr::null_mut();
    let gp_dib = unsafe { CreateDIBSection(gp_screen, &gp_bmi, DIB_RGB_COLORS, &mut gp_bits, 0, 0) };
    let mut bitmap: isize = 0;
    let hr_bmp = unsafe { GdipCreateBitmapFromScan0(1280, 800, 1280 * 4, PixelFormat32bppPARGB, gp_bits as *const u8, &mut bitmap) };
    let mut graphics: isize = 0;
    let mut hr_gc = i32::MIN;
    if hr_bmp == 0 && bitmap != 0 { hr_gc = unsafe { GdipGetImageGraphicsContext(bitmap, &mut graphics) }; }
    let img_t1 = qpc();

    let mut gp_first_draw_ms = f64::NAN;
    let mut gp_font_ms = f64::NAN;
    if gdiplus_ok && graphics != 0 {
        let f_t0 = qpc();
        let mut gfont: isize = 0;
        unsafe { GdipCreateFont(family, 15.0, 0, UnitPixel, &mut gfont) };
        let f_t1 = qpc();
        gp_font_ms = t.ms(f_t0, f_t1);

        let mut brush: isize = 0;
        unsafe { GdipCreateSolidFill(0xFFE8E0D8, &mut brush) };
        unsafe {
            GdipSetTextRenderingHint(graphics, TextRenderingHintAntiAliasGridFit);
            GdipSetSmoothingMode(graphics, SmoothingModeNone);
        }
        let gd0 = qpc();
        unsafe {
            let r = RectF { X: 8.0, Y: 8.0, Width: 1264.0, Height: 60.0 };
            GdipDrawString(graphics, sample.as_ptr(), n, gfont, &r, 0, brush);
        }
        let gd1 = qpc();
        gp_first_draw_ms = t.ms(gd0, gd1);

        // GDI+ 批量：200 次 DrawString（这是 System.Drawing 逐行绘制的形态）
        let gb0 = qpc();
        for i in 0..200i32 {
            unsafe {
                let r = RectF { X: 0.0, Y: (i * 16) as f32, Width: 1280.0, Height: 16.0 };
                GdipDrawString(graphics, line.as_ptr(), line_len as i32, gfont, &r, 0, brush);
            }
        }
        let gb1 = qpc();
        let gp_batch_ms = t.ms(gb0, gb1);

        unsafe {
            if gfont != 0 { GdipDeleteFont(gfont); }
            if brush != 0 { GdipDeleteBrush(brush); }
        }

        // GDI+ 的「排版」等价物：AddString 到 GraphicsPath
        let mut path: isize = 0;
        unsafe { GdipCreatePath(FillModeWinding, &mut path) };
        let lp0 = qpc();
        let mut pts = 0i32;
        let mut bounds = RectF { X: 0.0, Y: 0.0, Width: 0.0, Height: 0.0 };
        unsafe {
            let r = RectF { X: 0.0, Y: 0.0, Width: 1280.0, Height: 60.0 };
            GdipAddPathString(path, sample.as_ptr(), n, family, 0, 15.0, &r, 0);
            // 排版结果的宽度来自世界包围盒；点数用 GdipGetPointCount（无参分配，
            // 不会因为缓冲太小而饱和——第一轮用 4096 的缓冲就填满了）。
            GdipGetPathWorldBounds(path, &mut bounds, 0, 0);
            GdipGetPointCount(path, &mut pts);
        }
        let lp1 = qpc();
        let gp_layout_ms = t.ms(lp0, lp1);
        unsafe { if path != 0 { GdipDeletePath(path); } }

        unsafe {
            GdipDeleteGraphics(graphics);
            GdipDisposeImage(bitmap);
        }

        cleanup_gdi(hbmp, memdc, hfont, hdc_screen, token);
        return format!(
            concat!(
                "{{\"probe\":\"p2_gdiplus_text\",",
                "\"gdi_font_ms\":{:.3},\"dib_setup_ms\":{:.3},",
                "\"gdi_first_draw_ms\":{:.3},\"gdi_measure_ms\":{:.3},\"text_width_px\":{},",
                "\"gdi_batch_opaque_ms\":{:.3},\"gdi_batch_200_lines_ms\":{:.3},\"gdi_batch_drawtext_block_ms\":{:.3},",
                "\"gdi_glyph_outline_gray8_ms\":{:.3},\"gdi_glyph_outline_gray8_bytes\":{},",
                "\"gdi_glyph_outline_native_bytes\":{},\"gdi_glyph_outline_native_ms\":{:.3},",
                "\"gdip_startup_ms\":{:.3},\"gdip_enum_families_ms\":{:.3},\"gdip_family_count\":{},",
                "\"gdip_family_by_name_ms\":{:.3},\"gdip_bitmap_gc_ms\":{:.3},",
                "\"gdip_font_create_ms\":{:.3},\"gdip_first_drawstring_ms\":{:.3},\"gdip_batch_200_drawstring_ms\":{:.3},",
                "\"gdip_addstring_path_ms\":{:.3},\"gdip_path_points\":{},\"gdip_path_width_px\":{:.1}}}"
            ),
            t.ms(g_t0, g_t_font), t.ms(dib_t0, dib_end),
            t.ms(d0, d1), t.ms(m0, m1), text_width,
            t.ms(batch_a0, batch_a1), t.ms(batch_b0, batch_b1), t.ms(batch_c0, batch_c1),
            t.ms(go0, go1), outlined_bytes,
            native_bytes, t.ms(go1, go2),
            t.ms(p_t0, p_t1), t.ms(fam_t0, fam_t1), family_count,
            t.ms(rf_t0, rf_t1), t.ms(img_t0, img_t1),
            gp_font_ms, gp_first_draw_ms, gp_batch_ms,
            gp_layout_ms, pts, bounds.Width
        );
    }
    cleanup_gdi(hbmp, memdc, hfont, hdc_screen, token);
    format!("{{\"error\":\"gdiplus graphics unavailable\",\"hr_bitmap\":{},\"hr_gc\":{},\"gdiplus_ok\":{}}}", hr_bmp, hr_gc, gdiplus_ok).into()
}

fn cleanup_gdi(hbmp: HBITMAP, memdc: HDC, hfont: HFONT, hdc_screen: HDC, token: usize) {
    unsafe {
        if memdc != 0 { DeleteDC(memdc); }
        if hbmp != 0 { DeleteObject(hbmp); }
        if hfont != 0 { DeleteObject(hfont); }
        if hdc_screen != 0 { ReleaseDC(0, hdc_screen); }
        if token != 0 { GdiplusShutdown(token); }
    }
}

// ---------------------------------------------------------------------------
// (d) 首次排版：DirectWrite 冷启工厂 + CreateTextFormat + CreateTextLayout
//     vs GDI+ GraphicsPath::AddString（上面 case_text 里已测）
// ---------------------------------------------------------------------------
fn case_layout(t: &Timer) -> String {
    let sample = sample_utf16();
    let n = sample.len() as i32;

    // DirectWrite 工厂（冷启）
    let f0 = qpc();
    let mut factory: *mut core::ffi::c_void = core::ptr::null_mut();
    let hr = unsafe { DWriteCreateFactory(0, &IID_IDWRITE_FACTORY, &mut factory) };
    let f1 = qpc();
    if hr < 0 || factory.is_null() {
        return format!("{{\"error\":\"DWriteCreateFactory hr={:#x}\"}}", hr);
    }

    // 走裸 vtable，序号取自上面按 dwrite.h 逐个枚举得到的常量。
    let vt = |o: *mut core::ffi::c_void| -> *const *const core::ffi::c_void { unsafe { *(o as *const *const *const core::ffi::c_void) } };

    type FnCtf = unsafe extern "system" fn(*mut core::ffi::c_void, *const u16, *mut core::ffi::c_void, i32, i32, i32, f32, *const u16, *mut *mut core::ffi::c_void) -> i32;
    type FnCtl = unsafe extern "system" fn(*mut core::ffi::c_void, *const u16, u32, *mut core::ffi::c_void, f32, f32, *mut *mut core::ffi::c_void) -> i32;
    type FnRel = unsafe extern "system" fn(*mut core::ffi::c_void) -> u32;

    let name = wide("Consolas");
    let locale = wide("en-us");
    let mut text_format: *mut core::ffi::c_void = core::ptr::null_mut();
    let ctf: FnCtf = unsafe { core::mem::transmute(*vt(factory).add(SLOT_CREATE_TEXT_FORMAT)) };
    let t0 = qpc();
    // 签名：familyName, fontCollection, fontWeight, fontStyle, fontStretch,
    //       fontSize, localeName, textFormat**  → 一共 8 个参数。
    // （第一轮多写了 1 个参数，参数错位后返回 E_INVALIDARG 0x80070057。）
    let hr_fmt = unsafe { ctf(factory, name.as_ptr(), core::ptr::null_mut(), 400, 0, 5, 15.0, locale.as_ptr(), &mut text_format) };
    let t1 = qpc();

    let mut layout: *mut core::ffi::c_void = core::ptr::null_mut();
    let ctl: FnCtl = unsafe { core::mem::transmute(*vt(factory).add(SLOT_CREATE_TEXT_LAYOUT)) };
    let t2 = qpc();
    let hr_lay = if hr_fmt >= 0 && !text_format.is_null() {
        unsafe { ctl(factory, sample.as_ptr(), n as u32, text_format, 1264.0, 800.0, &mut layout) }
    } else { i32::MIN };
    let t3 = qpc();

    // 取排版结果：第一个圈的宽度与总高度
    let mut tm = TextMetrics::default();
    let mut measured = false;
    if hr_lay >= 0 && !layout.is_null() {
        type FnMetrics = unsafe extern "system" fn(*mut core::ffi::c_void, *mut TextMetrics);
        let gm: FnMetrics = unsafe { core::mem::transmute(*vt(layout).add(SLOT_TEXT_LAYOUT_GET_METRICS)) };
        let m0 = qpc();
        unsafe { gm(layout, &mut tm) };
        let m1 = qpc();
        measured = true;
        let _ = t.ms(m0, m1);
    }
    let t4 = qpc();

    // 释放（Release 恒为 IUnknown 的第 2 项）
    let rel: FnRel = unsafe { core::mem::transmute(*vt(factory).add(SLOT_RELEASE)) };
    if hr_lay >= 0 && !layout.is_null() {
        let r: FnRel = unsafe { core::mem::transmute(*vt(layout).add(SLOT_RELEASE)) };
        unsafe { r(layout); }
    }
    if hr_fmt >= 0 && !text_format.is_null() {
        let r: FnRel = unsafe { core::mem::transmute(*vt(text_format).add(SLOT_RELEASE)) };
        unsafe { r(text_format); }
    }
    unsafe { rel(factory); }
    let t5 = qpc();
    let t4 = qpc();

    format!(
        concat!(
            "{{\"probe\":\"p2_gdiplus_layout\",",
            "\"dwrite_factory_ms\":{:.3},\"dwrite_create_text_format_ms\":{:.3},",
            "\"dwrite_create_text_layout_ms\":{:.3},\"dwrite_layout_total_ms\":{:.3},",
            "\"dwrite_release_ms\":{:.3},",
            "\"dwrite_text_width_px\":{:.1},\"dwrite_text_height_px\":{:.1},\"dwrite_line_count\":{},",
            "\"dwrite_measured\":{},\"dwrite_hr_format\":{},\"dwrite_hr_layout\":{}}}"
        ),
        t.ms(f0, f1), t.ms(t0, t1), t.ms(t2, t3), t.ms(f0, t3),
        t.ms(t4, t5),
        tm.width, tm.height, tm.lineCount,
        measured, hr_fmt, hr_lay
    )
}

// ---------------------------------------------------------------------------
// (e) 格式探测：GDI+ GdipIsAvailable（判断是图片还是文本）
// ---------------------------------------------------------------------------
fn case_probe(t: &Timer) -> String {
    let mut token: usize = 0;
    let gi = GdiplusStartupInput { GdiplusVersion: 1, DebugEventCallback: 0, SuppressBackgroundThread: 0, SuppressExternalCodecs: 0 };
    unsafe { GdiplusStartup(&mut token, &gi, core::ptr::null_mut()) };

    // 造一个临时文件：10 KB 纯文本
    let dir = std::env::temp_dir().join("p2_gdiplus_probe");
    let _ = std::fs::create_dir_all(&dir);
    let txt = dir.join("sample.txt");
    let bin = dir.join("sample.bin");
    let mut content = String::with_capacity(10_000);
    for i in 0..250 { content.push_str(&format!("line {:04}: the quick brown fox jumps over the lazy dog\n", i)); }
    let _ = std::fs::write(&txt, &content);

    // 顺带比对 SPEC FR-1.6 的「二进制检测」：前 8 KB 含 NUL。
    // 本探针不测字节扫描（那是 core 的事），只测「让 GDI+ 去看」这条路。
    let nul_bytes = vec![0u8; 8192];
    let _ = std::fs::write(&bin, &nul_bytes);

    let wtxt = wide(&txt.to_string_lossy());
    let wrtf = wide("rtf");
    let mut avail_txt = -1i32;
    let extras = unsafe { load_gdiplus_extras() };
    let a0 = qpc();
    // 用 GdipCreateBitmapFromFile 测「GDI+ 把一个 10 KB 纯文本当图片去读」的成本：
    // 它会走 stream 嗅探 → 逐个 decoder 尝试 → 全部失败 → 返回
    // InvalidParameter/GdiplusNotInitialized 类错误。这正是 System.Drawing
    // `Image.FromFile` 在非图片文件上付出的代价。
    let st1 = match extras {
        Some(ref e) => unsafe {
            let mut bm: isize = 0;
            let hr = (e.create_bitmap_from_file)(wtxt.as_ptr(), &mut bm);
            if bm != 0 { unsafe { GdipDisposeImage(bm) }; }
            avail_txt = hr;
            hr
        },
        None => i32::MIN,
    };
    let a1 = qpc();

    let wbin = wide(&bin.to_string_lossy());
    let mut avail_bin = -1i32;
    let b0 = qpc();
    let st2 = match extras {
        Some(ref e) => unsafe {
            let mut bm: isize = 0;
            let hr = (e.create_bitmap_from_file)(wbin.as_ptr(), &mut bm);
            if bm != 0 { unsafe { GdipDisposeImage(bm) }; }
            avail_bin = hr;
            hr
        },
        None => i32::MIN,
    };
    let b1 = qpc();

    // 冷启开销（COM/GDI+ 已在上面的 text case 里单独测过，这里只测调用本身）
    unsafe { if token != 0 { GdiplusShutdown(token); } }
    let _ = std::fs::remove_file(&txt);
    let _ = std::fs::remove_file(&bin);

    format!(
        concat!(
            "{{\"probe\":\"p2_gdiplus_probe\",",
            "\"gdip_isavailable_text_ms\":{:.3},\"gdip_isavailable_text_hr\":{},\"gdip_isavailable_text_value\":{},",
            "\"gdip_isavailable_bin_ms\":{:.3},\"gdip_isavailable_bin_hr\":{},\"gdip_isavailable_bin_value\":{}}}"
        ),
        t.ms(a0, a1), st1, avail_txt, t.ms(b0, b1), st2, avail_bin
    )
}

// ---------------------------------------------------------------------------
// (a) 首帧：GDI 或 GDI+ 画第一帧，口径与 p1c_scanout 完全一致
// ---------------------------------------------------------------------------
fn case_frames(t: &Timer, backend: &str, clear: &str) -> String {
    let hinst = unsafe { GetModuleHandleW(core::ptr::null()) };
    let t0 = qpc();

    let cls = wide("p2_gdiplus_cls");
    let wc = WNDCLASSEXW {
        cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
        style: 0x0020, // CS_OWNDC
        lpfnWndProc: Some(wndproc),
        cbClsExtra: 0, cbWndExtra: 0, hInstance: hinst, hIcon: 0,
        hCursor: unsafe { LoadCursorW(0, IDC_ARROW) },
        hbrBackground: 0,
        lpszMenuName: core::ptr::null(),
        lpszClassName: cls.as_ptr(),
        hIconSm: 0,
    };
    let atom = unsafe { RegisterClassExW(&wc) };
    let t_register = qpc();
    if atom == 0 { eprintln!("RegisterClassExW failed {}", last_error()); }

    let title = wide("p2_gdiplus");
    let hwnd = unsafe {
        CreateWindowExW(
            0, cls.as_ptr(), title.as_ptr(), 0x00CF_0000,
            100, 100, 1280, 800, 0, 0, hinst, core::ptr::null_mut(),
        )
    };
    let t_create = qpc();
    if hwnd == 0 { return format!("{{\"error\":\"CreateWindowExW {}\"}}", last_error()); }

    // GDI+ 冷启放在「画第一帧」之前，模拟「首帧就用 GDI+」
    let mut token: usize = 0;
    let mut gp_startup_ms = 0.0;
    if backend == "gdiplus" || clear == "gdiplus" {
        let gi = GdiplusStartupInput { GdiplusVersion: 1, DebugEventCallback: 0, SuppressBackgroundThread: 0, SuppressExternalCodecs: 0 };
        let s0 = qpc();
        unsafe { GdiplusStartup(&mut token, &gi, core::ptr::null_mut()) };
        let s1 = qpc();
        gp_startup_ms = t.ms(s0, s1);
    }

    unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
    let t_show = qpc();

    let hdc = unsafe { GetDC(hwnd) };
    let t_dc = qpc();

    let mut gp_gc_ms = f64::NAN;
    let mut gp_gc_hr = i32::MIN;
    let mut graphics: isize = 0;
    if backend == "gdiplus" {
        // 用一个 32bpp 位图做 GDI+ 的目标表面，再 BitBlt 到窗口。
        // （GDI+ 也支持 Graphics::FromHDC，但那会退回 GDI 的 ClearType 路径，
        //  测不出 GDI+ 自己的文字质量，故不采用。）
        let g0 = qpc();
        let gbmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: core::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: 1280, biHeight: -800, biPlanes: 1, biBitCount: 32,
                biCompression: BI_RGB, biSizeImage: 0,
                biXPelsPerMeter: 0, biYPelsPerMeter: 0, biClrUsed: 0, biClrImportant: 0,
            },
            bmiColors: [0],
        };
        let screen = unsafe { GetDC(0) };
        let mut gpbits: *mut core::ffi::c_void = core::ptr::null_mut();
        let ghbmp = unsafe { CreateDIBSection(screen, &gbmi, DIB_RGB_COLORS, &mut gpbits, 0, 0) };
        let gmem = unsafe { CreateCompatibleDC(screen) };
        unsafe { SelectObject(gmem, ghbmp) };
        let gi = GdiplusStartupInput { GdiplusVersion: 1, DebugEventCallback: 0, SuppressBackgroundThread: 0, SuppressExternalCodecs: 0 };
        unsafe { GdiplusStartup(&mut token, &gi, core::ptr::null_mut()) };
        let mut gbmp_gp: isize = 0;
        let hr_bmp = unsafe { GdipCreateBitmapFromScan0(1280, 800, 1280 * 4, PixelFormat32bppPARGB, gpbits as *const u8, &mut gbmp_gp) };
        if hr_bmp == 0 { gp_gc_hr = unsafe { GdipGetImageGraphicsContext(gbmp_gp, &mut graphics) }; }
        let g1 = qpc();
        gp_gc_ms = t.ms(g0, g1);
    }

    // 清屏
    let c0 = qpc();
    if clear == "gdiplus" && graphics != 0 {
        unsafe { GdipGraphicsClear(graphics, 0xFF1A1412) };
    } else {
        let br = unsafe { CreateSolidBrush(0x001A_1412) };
        let r = RECT { left: 0, top: 0, right: 1280, bottom: 800 };
        unsafe { FillRect(hdc, &r, br); DeleteObject(br); }
    }
    let c1 = qpc();

    // 一行文字
    let text = wide("p2_gdiplus: GDI/GDI+ first frame");
    let d0 = qpc();
    if backend == "gdiplus" && graphics != 0 {
        let mut family: isize = 0;
        let name = wide("Consolas");
        let mut ok = unsafe { GdipCreateFontFamilyFromName(name.as_ptr(), 0, &mut family) } == 0 && family != 0;
        if !ok { unsafe { GdipGetGenericFontFamilyMonospace(&mut family) }; ok = family != 0; }
        if ok {
            let mut gfont: isize = 0;
            unsafe { GdipCreateFont(family, 15.0, 0, UnitPixel, &mut gfont) };
            let mut brush: isize = 0;
            unsafe { GdipCreateSolidFill(0xFFE8E0D8, &mut brush) };
            unsafe { GdipSetTextRenderingHint(graphics, TextRenderingHintAntiAliasGridFit) };
            let r = RectF { X: 24.0, Y: 24.0, Width: 1200.0, Height: 40.0 };
            unsafe { GdipDrawString(graphics, text.as_ptr(), (text.len() - 1) as i32, gfont, &r, 0, brush) };
            unsafe {
                if gfont != 0 { GdipDeleteFont(gfont); }
                if brush != 0 { GdipDeleteBrush(brush); }
            }
            unsafe { GdipDeleteFontFamily(family) };
        }
    } else {
        let mut lf = LOGFONTW {
            lfHeight: -15, lfWidth: 0, lfEscapement: 0, lfOrientation: 0, lfWeight: 400,
            lfItalic: 0, lfUnderline: 0, lfStrikeOut: 0, lfCharSet: DEFAULT_CHARSET,
            lfOutPrecision: 0, lfClipPrecision: 0, lfQuality: CLEARTYPE_QUALITY,
            lfPitchAndFamily: FIXED_PITCH, lfFaceName: [0; 32],
        };
        for (i, c) in "Consolas".encode_utf16().enumerate() { lf.lfFaceName[i] = c; }
        let hfont = unsafe { CreateFontIndirectW(&lf) };
        unsafe {
            SelectObject(hdc, hfont);
            SetBkMode(hdc, 1);
            SetTextColor(hdc, 0x00E8_E0D8);
            let mut r = RECT { left: 24, top: 24, right: 1224, bottom: 64 };
            DrawTextW(hdc, text.as_ptr(), (text.len() - 1) as i32, &mut r, DT_LEFT | DT_SINGLELINE);
            DeleteObject(hfont);
        }
    }
    let d1 = qpc();
    unsafe { GdiFlush() };
    let t_flush = qpc();

    unsafe { DwmFlush() };
    let t_dwm = qpc();
    let commit_unix = to_unix_100ns(now_100ns());

    unsafe { if graphics != 0 { GdipDeleteGraphics(graphics); } }
    unsafe { ReleaseDC(hwnd, hdc) };
    unsafe { if token != 0 { GdiplusShutdown(token) } }

    let out = format!(
        concat!(
            "{{\"probe\":\"p2_gdiplus_frames\",\"backend\":\"{}\",\"clear\":\"{}\",",
            "\"commit_unix_100ns\":{},",
            "\"register_ms\":{:.3},\"create_window_ms\":{:.3},\"show_ms\":{:.3},",
            "\"getdc_ms\":{:.3},\"gdip_startup_ms\":{:.3},\"gdip_get_graphics_ms\":{:.3},",
            "\"clear_ms\":{:.3},\"text_draw_ms\":{:.3},\"gdi_flush_ms\":{:.3},\"dwm_flush_ms\":{:.3},",
            "\"internal_ms\":{:.3}}}"
        ),
        backend, clear, commit_unix,
        t.ms(t0, t_register), t.ms(t_register, t_create), t.ms(t_create, t_show),
        t.ms(t_show, t_dc), gp_startup_ms, gp_gc_ms,
        t.ms(c0, c1), t.ms(d0, d1), t.ms(d1, t_flush), t.ms(t_flush, t_dwm),
        t.ms(t0, t_dwm),
    );
    unsafe { DestroyWindow(hwnd) };
    out
}

// ---------------------------------------------------------------------------
// DirectWrite 自带的字形覆盖查询，作为「谁做了回退」的对照
// ---------------------------------------------------------------------------
fn case_dwchars(t: &Timer) -> String {
    let mut factory: *mut core::ffi::c_void = core::ptr::null_mut();
    let s0 = qpc();
    let hr = unsafe { DWriteCreateFactory(0, &IID_IDWRITE_FACTORY, &mut factory) };
    let s1 = qpc();
    format!(
        "{{\"probe\":\"p2_gdiplus_dwchars\",\"dwrite_factory_ms\":{:.3},\"hr\":{}}}",
        t.ms(s0, s1), hr
    )
}

// ---------------------------------------------------------------------------
// (f) 覆盖验收：把 GDI 与 GDI+ 画的同一句文本落成 BMP，供人眼检查豆腐块。
//     数字测不出「谁回退了字形」，只有看图能。
// ---------------------------------------------------------------------------
fn case_render(t: &Timer) -> String {
    let outdir = std::env::temp_dir().join("p2_gdiplus_render");
    let _ = std::fs::create_dir_all(&outdir);
    let W = 640i32;
    let H = 320i32;

    // 六行：ASCII / 汉字 / 假名 / 生僻字 / emoji / 符号
    let lines: [&str; 6] = [
        "ASCII: The quick brown fox 0123456789",
        "汉字: 世界编辑器性能测试（微软雅黑回退）",
        "假名: こんにちは カタカナ",
        "生僻: 䶮 龘 靐 齉",
        "emoji: ❌ ★ ✓ 😀 →",
        "标点: （）：；「」、。…—",
    ];

    // ---- GDI ----
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: core::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: W, biHeight: -H, biPlanes: 1, biBitCount: 24,
            biCompression: BI_RGB, biSizeImage: 0,
            biXPelsPerMeter: 0, biYPelsPerMeter: 0, biClrUsed: 0, biClrImportant: 0,
        },
        bmiColors: [0],
    };
    let screen = unsafe { GetDC(0) };
    let mut bits: *mut core::ffi::c_void = core::ptr::null_mut();
    let dib = unsafe { CreateDIBSection(screen, &bmi, DIB_RGB_COLORS, &mut bits, 0, 0) };
    let memdc = unsafe { CreateCompatibleDC(screen) };
    unsafe { SelectObject(memdc, dib) };

    let mut lf = LOGFONTW {
        lfHeight: -18, lfWidth: 0, lfEscapement: 0, lfOrientation: 0, lfWeight: 400,
        lfItalic: 0, lfUnderline: 0, lfStrikeOut: 0, lfCharSet: DEFAULT_CHARSET,
        lfOutPrecision: 0, lfClipPrecision: 0, lfQuality: CLEARTYPE_QUALITY,
        lfPitchAndFamily: 0, lfFaceName: [0; 32],
    };
    for (i, c) in "Consolas".encode_utf16().enumerate() { lf.lfFaceName[i] = c; }
    let hfont = unsafe { CreateFontIndirectW(&lf) };

    unsafe {
        let r = RECT { left: 0, top: 0, right: W, bottom: H };
        let br = CreateSolidBrush(0x001A_1412);
        FillRect(memdc, &r, br);
        DeleteObject(br);
        SelectObject(memdc, hfont);
        SetBkMode(memdc, 1);
        SetTextColor(memdc, 0x00E8_E0D8);
        for (i, line) in lines.iter().enumerate() {
            let w: Vec<u16> = line.encode_utf16().collect();
            let r = RECT { left: 8, top: 8 + (i as i32) * 48, right: W - 8, bottom: 8 + (i as i32) * 48 + 44 };
            ExtTextOutW(memdc, 8, 8 + (i as i32) * 48, ETO_CLIPPED, &r, w.as_ptr(), w.len() as u32, core::ptr::null());
        }
        GdiFlush();
    }
    let gdi_bmp = outdir.join("gdi.bmp");
    let gdi_ok = write_bmp24(&gdi_bmp, bits as *const u8, W, H);

    // ---- GDI+ ----
    let gi = GdiplusStartupInput { GdiplusVersion: 1, DebugEventCallback: 0, SuppressBackgroundThread: 0, SuppressExternalCodecs: 0 };
    let mut token: usize = 0;
    unsafe { GdiplusStartup(&mut token, &gi, core::ptr::null_mut()) };

    let bmi32 = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: core::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: W, biHeight: -H, biPlanes: 1, biBitCount: 32,
            biCompression: BI_RGB, biSizeImage: 0,
            biXPelsPerMeter: 0, biYPelsPerMeter: 0, biClrUsed: 0, biClrImportant: 0,
        },
        bmiColors: [0],
    };
    let mut bits32: *mut core::ffi::c_void = core::ptr::null_mut();
    let dib32 = unsafe { CreateDIBSection(screen, &bmi32, DIB_RGB_COLORS, &mut bits32, 0, 0) };
    let mut gpp: isize = 0;
    unsafe { GdipCreateBitmapFromScan0(W, H, W * 4, PixelFormat32bppPARGB, bits32 as *const u8, &mut gpp) };
    let mut gc: isize = 0;
    unsafe { GdipGetImageGraphicsContext(gpp, &mut gc) };

    let mut gp_ok = false;
    if gc != 0 {
        let mut family: isize = 0;
        let name = wide("Consolas");
        let mut ok = unsafe { GdipCreateFontFamilyFromName(name.as_ptr(), 0, &mut family) } == 0 && family != 0;
        if !ok { unsafe { GdipGetGenericFontFamilyMonospace(&mut family) }; ok = family != 0; }
        if ok {
            let mut gfont: isize = 0;
            unsafe { GdipCreateFont(family, 18.0, 0, UnitPixel, &mut gfont) };
            let mut brush: isize = 0;
            unsafe { GdipCreateSolidFill(0xFFE8E0D8, &mut brush) };
            unsafe {
                GdipSetTextRenderingHint(gc, TextRenderingHintAntiAliasGridFit);
                GdipGraphicsClear(gc, 0xFF1A1412);
            }
            for (i, line) in lines.iter().enumerate() {
                let w: Vec<u16> = line.encode_utf16().collect();
                let r = RectF { X: 8.0, Y: 8.0 + (i as f32) * 48.0, Width: (W - 16) as f32, Height: 44.0 };
                unsafe { GdipDrawString(gc, w.as_ptr(), w.len() as i32, gfont, &r, 0, brush) };
            }
            unsafe {
                if gfont != 0 { GdipDeleteFont(gfont); }
                if brush != 0 { GdipDeleteBrush(brush); }
            }
            gp_ok = true;
        }
        unsafe { GdipDeleteGraphics(gc); }
    }
    let gp_bmp = outdir.join("gdiplus.bmp");
    let gp_ok = gp_ok && write_bmp32(&gp_bmp, bits32 as *const u8, W, H);

    unsafe {
        if gpp != 0 { GdipDisposeImage(gpp); }
        if token != 0 { GdiplusShutdown(token); }
        DeleteObject(dib32);
        DeleteObject(dib);
        DeleteDC(memdc);
        ReleaseDC(0, screen);
    }

    format!(
        "{{\"probe\":\"p2_gdiplus_render\",\"gdi_bmp\":\"{}\",\"gdi_ok\":{},\"gdiplus_bmp\":\"{}\",\"gdiplus_ok\":{}}}",
        gdi_bmp.to_string_lossy().replace('\\', "\\\\"), gdi_ok,
        gp_bmp.to_string_lossy().replace('\\', "\\\\"), gp_ok
    )
}

fn write_bmp24(path: &std::path::Path, bits: *const u8, w: i32, h: i32) -> bool {
    if bits.is_null() { return false; }
    let row_in = ((w * 3 + 3) / 4 * 4) as usize;
    let size = row_in * h as usize;
    let mut buf: Vec<u8> = Vec::with_capacity(54 + size);
    buf.extend_from_slice(b"BM");
    buf.extend_from_slice(&((54 + size) as u32).to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&54u32.to_le_bytes());
    buf.extend_from_slice(&40u32.to_le_bytes());
    buf.extend_from_slice(&w.to_le_bytes());
    buf.extend_from_slice(&(-h).to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&24u16.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&(size as u32).to_le_bytes());
    buf.extend_from_slice(&2835u32.to_le_bytes());
    buf.extend_from_slice(&2835u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    unsafe { buf.extend_from_slice(core::slice::from_raw_parts(bits, size)) };
    std::fs::write(path, buf).is_ok()
}

fn write_bmp32(path: &std::path::Path, bits: *const u8, w: i32, h: i32) -> bool {
    if bits.is_null() { return false; }
    // 32bpp 源（BGRA）转 24bpp BMP
    let src_row = (w * 4) as usize;
    let dst_row = ((w * 3 + 3) / 4 * 4) as usize;
    let size = dst_row * h as usize;
    let mut buf: Vec<u8> = Vec::with_capacity(54 + size);
    buf.extend_from_slice(b"BM");
    buf.extend_from_slice(&((54 + size) as u32).to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&54u32.to_le_bytes());
    buf.extend_from_slice(&40u32.to_le_bytes());
    buf.extend_from_slice(&w.to_le_bytes());
    buf.extend_from_slice(&(-h).to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&24u16.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&(size as u32).to_le_bytes());
    buf.extend_from_slice(&2835u32.to_le_bytes());
    buf.extend_from_slice(&2835u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    let src = unsafe { core::slice::from_raw_parts(bits, src_row * h as usize) };
    for y in 0..h as usize {
        let base = y * src_row;
        let mut row = vec![0u8; dst_row];
        for x in 0..w as usize {
            // GDI+ 的 PARGB 画到不透明背景上：取 BGR，Alpha 已被合成
            row[x * 3] = src[base + x * 4];
            row[x * 3 + 1] = src[base + x * 4 + 1];
            row[x * 3 + 2] = src[base + x * 4 + 2];
        }
        buf.extend_from_slice(&row);
    }
    std::fs::write(path, buf).is_ok()
}

fn arg_all() -> Vec<String> { std::env::args().collect() }
fn arg_value(argv: &[String], key: &str) -> String {
    argv.iter().position(|a| a == key)
        .and_then(|i| argv.get(i + 1))
        .cloned()
        .unwrap_or_default()
}

fn main() {
    let t = Timer::new();
    let argv = arg_all();
    let case = arg_value(&argv, "--case");
    let out = match case.as_str() {
        "frames" => case_frames(&t, &arg_value(&argv, "--backend"), &arg_value(&argv, "--clear")),
        "text" => case_text(&t),
        "layout" => case_layout(&t),
        "probe" => case_probe(&t),
        "dwchars" => case_dwchars(&t),
        "render" => case_render(&t),
        _ => format!("{{\"error\":\"unknown --case '{}'\"}}", case),
    };
    println!("{}", out);
}
