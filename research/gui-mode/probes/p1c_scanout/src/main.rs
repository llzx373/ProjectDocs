//! p1c_scanout — 纯 Win32 + GDI 扫描输出探针（零第三方依赖）。
//!
//! 目的：给出「不碰 D3D11、用 GDI 直接往窗口里画一帧」的成本分解，
//! 作为「先画 CPU 帧、图形上下文异步初始化」这条降级路径的实测基础，
//! 同时充当 winit 引入额外开销的对照基准（本探针只链接 user32/gdi32/dwmapi）。
//!
//! 时间线：
//!   t0        main 入口（RegisterClassW 之前）
//!   register  RegisterClassExW
//!   create    CreateWindowExW（**不带 WS_VISIBLE**）
//!   show      ShowWindow(SW_SHOWNOACTIVATE)
//!   dc        GetDC
//!   draw      FillRect + DrawTextW（真的画一个深色矩形 + 一行字）
//!   flush     GdiFlush（保证命令进内核）
//!   dwm       DwmFlush（把帧推到合成器 = 「首帧提交」的可观测点）
//!
//! 用法：p1c_scanout [--hold ms]

// Win32 结构体字段名沿用微软头文件命名，便于与文档逐字对照。
#![allow(non_snake_case, dead_code, unused_imports, unused_variables)]

#[cfg(windows)]
mod win {
    pub type HANDLE = isize;
    pub type HWND = isize;
    pub type HMENU = isize;
    pub type HDC = isize;
    pub type HBRUSH = isize;
    pub type HINSTANCE = isize;
    pub type WPARAM = usize;
    pub type LPARAM = isize;
    pub type LRESULT = isize;
    pub type ATOM = u16;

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

    #[link(name = "user32")]
    extern "system" {
        pub fn RegisterClassExW(lpWndClass: *const WNDCLASSEXW) -> ATOM;
        pub fn CreateWindowExW(
            dwExStyle: u32,
            lpClassName: *const u16,
            lpWindowName: *const u16,
            dwStyle: u32,
            X: i32,
            Y: i32,
            nWidth: i32,
            nHeight: i32,
            hWndParent: HWND,
            hMenu: HMENU,
            hInstance: HINSTANCE,
            lpParam: *mut core::ffi::c_void,
        ) -> HWND;
        pub fn DefWindowProcW(hWnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT;
        pub fn ShowWindow(hWnd: HWND, nCmdShow: i32) -> i32;
        pub fn GetDC(hWnd: HWND) -> HDC;
        pub fn ReleaseDC(hWnd: HWND, hDC: HDC) -> i32;
        pub fn GetMessageW(lpMsg: *mut MSG, hWnd: HWND, wMsgFilterMin: u32, wMsgFilterMax: u32) -> i32;
        pub fn TranslateMessage(lpMsg: *const MSG) -> i32;
        pub fn DispatchMessageW(lpMsg: *const MSG) -> LRESULT;
        pub fn DestroyWindow(hWnd: HWND) -> i32;
        pub fn PostQuitMessage(nExitCode: i32);
        pub fn LoadCursorW(hInstance: HINSTANCE, lpCursorName: *const u16) -> HANDLE;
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
    }

    #[link(name = "dwmapi")]
    extern "system" {
        pub fn DwmFlush() -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn GetModuleHandleW(lpModuleName: *const u16) -> HINSTANCE;
        pub fn QueryPerformanceCounter(lpcounter: *mut i64) -> i32;
        pub fn QueryPerformanceFrequency(lpfrequency: *mut i64) -> i32;
        pub fn GetSystemTimePreciseAsFileTime(lpfiletime: *mut u64);
        pub fn GetLastError() -> u32;
        pub fn SetLastError(err: u32);
    }

    pub const CS_OWNDC: u32 = 0x0020;
    pub const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
    pub const SW_SHOWNOACTIVATE: i32 = 4;
    pub const WM_DESTROY: u32 = 0x0002;
    pub const DT_LEFT: u32 = 0x0000;
    pub const DT_SINGLELINE: u32 = 0x0020;
    pub const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
    pub const MODULE_HANDLE_NULL: HINSTANCE = 0;

    #[inline]
    pub fn qpc() -> i64 {
        let mut c: i64 = 0;
        // SAFETY: 有效栈指针。
        unsafe { QueryPerformanceCounter(&mut c) };
        c
    }
    pub fn qpc_freq() -> i64 {
        let mut f: i64 = 0;
        // SAFETY: 有效栈指针。
        unsafe { QueryPerformanceFrequency(&mut f) };
        f
    }
    #[inline]
    pub fn now_100ns() -> u64 {
        let mut ft: u64 = 0;
        // SAFETY: 有效栈指针。
        unsafe { GetSystemTimePreciseAsFileTime(&mut ft) };
        ft
    }
    pub fn to_unix_100ns(ft: u64) -> u64 {
        ft.wrapping_sub(EPOCH_DIFF_100NS)
    }
    pub fn last_error() -> u32 {
        // SAFETY: 无参查询。
        unsafe { GetLastError() }
    }
    pub fn clear_last_error() {
        // SAFETY: 无参设置。
        unsafe { SetLastError(0) }
    }

    pub fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
}

unsafe extern "system" fn wndproc(hwnd: win::HWND, msg: u32, w: win::WPARAM, l: win::LPARAM) -> win::LRESULT {
    if msg == win::WM_DESTROY {
        win::PostQuitMessage(0);
        return 0;
    }
    // SAFETY: 其余消息交由系统默认处理。
    unsafe { win::DefWindowProcW(hwnd, msg, w, l) }
}

fn main() {
    let argv: Vec<String> = std::env::args().collect();
    let hold_ms = argv
        .iter()
        .position(|a| a == "--hold")
        .and_then(|i| argv.get(i + 1))
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    let keep = argv.iter().any(|a| a == "--keep");

    let freq = win::qpc_freq();
    // SAFETY: 查询当前模块句柄。
    let hinst = unsafe { win::GetModuleHandleW(std::ptr::null()) };

    let t0 = win::qpc();

    let cls = win::wide("p1c_scanout_cls");
    let wc = win::WNDCLASSEXW {
        cbSize: std::mem::size_of::<win::WNDCLASSEXW>() as u32,
        style: win::CS_OWNDC,
        lpfnWndProc: Some(wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: 0,
        hCursor: unsafe { win::LoadCursorW(0, 32512 as *const u16) }, // IDC_ARROW
        hbrBackground: 0,
        lpszMenuName: std::ptr::null(),
        lpszClassName: cls.as_ptr(),
        hIconSm: 0,
    };
    let atom = unsafe { win::RegisterClassExW(&wc) };
    let t_register = win::qpc();
    if atom == 0 {
        eprintln!("RegisterClassExW 失败，GetLastError={}", win::last_error());
    }

    win::clear_last_error();
    let title = win::wide("p1c_scanout");
    let hwnd = unsafe {
        win::CreateWindowExW(
            0,
            cls.as_ptr(),
            title.as_ptr(),
            win::WS_OVERLAPPEDWINDOW,
            100,
            100,
            1280,
            800,
            0,
            0,
            hinst,
            std::ptr::null_mut(),
        )
    };
    let t_create = win::qpc();
    if hwnd == 0 {
        eprintln!(
            "CreateWindowExW 失败，GetLastError={}（atom={}，hinst={}）",
            win::last_error(),
            atom,
            hinst
        );
        return;
    }

    unsafe { win::ShowWindow(hwnd, win::SW_SHOWNOACTIVATE) };
    let t_show = win::qpc();

    // ---- 画一帧 ---------------------------------------------------------
    let hdc = unsafe { win::GetDC(hwnd) };
    let t_dc = win::qpc();
    let rect = win::RECT { left: 0, top: 0, right: 1280, bottom: 800 };
    let brush = unsafe { win::CreateSolidBrush(0x001A_1412) };
    unsafe {
        win::FillRect(hdc, &rect, brush);
        win::SetBkMode(hdc, 1); // TRANSPARENT
        win::SetTextColor(hdc, 0x00E8_E0D8);
        let text = win::wide("p1c_scanout: first GDI frame");
        let mut tr = win::RECT { left: 24, top: 24, right: 1200, bottom: 60 };
        win::DrawTextW(hdc, text.as_ptr(), (text.len() - 1) as i32, &mut tr, win::DT_LEFT | win::DT_SINGLELINE);
    }
    let t_draw = win::qpc();
    unsafe { win::GdiFlush() };
    let t_flush = win::qpc();

    // DwmFlush：把当前内容推到合成器。「首帧提交」的可观测点。
    unsafe { win::DwmFlush() };
    let t_dwm = win::qpc();
    let commit_unix = win::to_unix_100ns(win::now_100ns());

    let ms = |a: i64, b: i64| (b - a) as f64 / freq as f64 * 1000.0;
    println!(
        concat!(
            "{{\"probe\":\"p1c_scanout\",\"commit_unix_100ns\":{},",
            "\"register_ms\":{:.3},\"create_window_ms\":{:.3},\"show_ms\":{:.3},",
            "\"getdc_ms\":{:.3},\"gdi_draw_ms\":{:.3},\"gdi_flush_ms\":{:.3},\"dwm_flush_ms\":{:.3},",
            "\"internal_ms\":{:.3}}}"
        ),
        commit_unix,
        ms(t0, t_register),
        ms(t_register, t_create),
        ms(t_create, t_show),
        ms(t_show, t_dc),
        ms(t_dc, t_draw),
        ms(t_draw, t_flush),
        ms(t_flush, t_dwm),
        ms(t0, t_dwm),
    );

    unsafe { win::ReleaseDC(hwnd, hdc) };

    if keep || hold_ms > 0 {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(hold_ms.max(1500));
        let mut msg = win::MSG { hwnd: 0, message: 0, wParam: 0, lParam: 0, time: 0, pt_x: 0, pt_y: 0 };
        while std::time::Instant::now() < deadline {
            let r = unsafe { win::GetMessageW(&mut msg, 0, 0, 0) };
            if r <= 0 {
                break;
            }
            unsafe {
                win::TranslateMessage(&msg);
                win::DispatchMessageW(&msg);
            }
        }
    }
    unsafe { win::DestroyWindow(hwnd) };
}
