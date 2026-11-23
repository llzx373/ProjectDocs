// q3b_show_internals — 把 winit 的 set_visible 与原生 ShowWindow 逐段对比。
//
// 上一探针确认「90 ms 全在 set_visible 里、与主题无关」。本探针问下一个问题：
// **同样是 ShowWindow，winit 做的和我们自己做的差在哪？**
//
// 逐段计时（纯 Win32，不依赖 winit，便于插入任意中间步骤）：
//   A  create_hidden       CreateWindowExW（无 WS_VISIBLE）
//   B  setwindowpos_show   SetWindowPos(SWP_SHOWWINDOW | SWP_NOACTIVATE)，winit 用的就是它
//   C  showwindow          ShowWindow(SW_SHOWNOACTIVATE)，我们在 p1c 里用的
//   D  dwm_flush           等一次合成，确认帧真的到了
//   E  theme_calls         winit 在建窗后额外做的事：uxtheme 的 SetWindowTheme +
//                          SetWindowCompositionAttribute(WCA_USEDARKMODECOLORS)
//
// 对照（--case）：
//   plain     A -> C -> D                      （p1c 的做法）
//   setpos    A -> B -> D                      （winit 的可见化方式）
//   theme     A -> C -> E -> D                 （可见后再做主题，顺序与 winit 相反）
//   theme_pre A -> E -> C -> D                 （可见前做主题）
//   nodwm     A -> B                           （不加 DwmFlush，看 B 本身多贵）
//
// 用法：q3b_show_internals --case <name>

#![allow(non_snake_case, dead_code, unused_imports, unused_variables, unused_unsafe)]

use std::ffi::c_void;

mod w {
    use std::ffi::c_void;

    pub type HWND = isize;
    pub type HMENU = isize;
    pub type HDC = isize;
    pub type HBRUSH = isize;
    pub type HINSTANCE = isize;
    pub type HMODULE = isize;
    pub type HANDLE = isize;
    pub type WPARAM = usize;
    pub type LPARAM = isize;
    pub type LRESULT = isize;
    pub type ATOM = u16;
    pub type HRESULT = i32;
    pub type FARPROC = *mut c_void;

    #[repr(C)]
    pub struct WNDCLASSEXW {
        pub cbSize: u32, pub style: u32,
        pub lpfnWndProc: Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>,
        pub cbClsExtra: i32, pub cbWndExtra: i32,
        pub hInstance: HINSTANCE, pub hIcon: HANDLE, pub hCursor: HANDLE,
        pub hbrBackground: HBRUSH, pub lpszMenuName: *const u16,
        pub lpszClassName: *const u16, pub hIconSm: HANDLE,
    }

    #[link(name = "user32")]
    extern "system" {
        pub fn RegisterClassExW(c: *const WNDCLASSEXW) -> ATOM;
        pub fn CreateWindowExW(
            ex: u32, cls: *const u16, title: *const u16, style: u32,
            x: i32, y: i32, w: i32, h: i32, parent: HWND, menu: HMENU,
            inst: HINSTANCE, param: *mut c_void,
        ) -> HWND;
        pub fn DefWindowProcW(h: HWND, m: u32, a: WPARAM, b: LPARAM) -> LRESULT;
        pub fn ShowWindow(h: HWND, cmd: i32) -> i32;
        pub fn SetWindowPos(
            h: HWND, after: HWND, x: i32, y: i32, cx: i32, cy: i32, flags: u32,
        ) -> i32;
        pub fn DestroyWindow(h: HWND) -> i32;
        pub fn PostQuitMessage(c: i32);
        pub fn LoadCursorW(i: HINSTANCE, n: *const u16) -> HANDLE;
        pub fn GetDC(h: HWND) -> HDC;
        pub fn ReleaseDC(h: HWND, dc: HDC) -> i32;
        pub fn GetMessageW(m: *mut MSG, h: HWND, a: u32, b: u32) -> i32;
    }

    #[repr(C)]
    pub struct MSG { pub hwnd: HWND, pub message: u32, pub wParam: WPARAM, pub lParam: LPARAM, pub time: u32, pub pt_x: i32, pub pt_y: i32 }

    // ---- 主题相关的未文档化/半文档化接口（winit 用的就是这些）----
    #[repr(C)]
    pub struct WINDOWCOMPOSITIONATTRIBDATA {
        pub attrib: u32,
        pub pvData: *mut c_void,
        pub cbData: usize,
    }

    // 注意：SetWindowCompositionAttribute 没有对应的 .lib 导入库（winit 也是运行时解析的）。
    // 这里声明 LoadLibrary/GetProcAddress 来做同样的事。
    #[link(name = "kernel32")]
    extern "system" {
        pub fn LoadLibraryW(n: *const u16) -> HMODULE;
        pub fn GetProcAddress(m: HMODULE, n: *const u8) -> FARPROC;
    }
    pub type SetWindowCompositionAttributeFn =
        unsafe extern "system" fn(HWND, *mut WINDOWCOMPOSITIONATTRIBDATA) -> i32;

    #[link(name = "uxtheme")]
    extern "system" {
        pub fn SetWindowTheme(h: HWND, sub: *const u16, list: *const u16) -> HRESULT;
    }

    #[link(name = "dwmapi")]
    extern "system" {
        pub fn DwmFlush() -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn GetModuleHandleW(n: *const u16) -> HINSTANCE;
        pub fn QueryPerformanceCounter(c: *mut i64) -> i32;
        pub fn QueryPerformanceFrequency(f: *mut i64) -> i32;
        pub fn GetSystemTimePreciseAsFileTime(ft: *mut u64);
    }

    pub const CS_OWNDC: u32 = 0x0020;
    pub const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
    pub const SW_SHOWNOACTIVATE: i32 = 4;
    pub const WM_DESTROY: u32 = 0x0002;
    pub const SWP_SHOWWINDOW: u32 = 0x0040;
    pub const SWP_NOACTIVATE: u32 = 0x0010;
    pub const SWP_NOSIZE: u32 = 0x0001;
    pub const SWP_NOMOVE: u32 = 0x0002;
    pub const SWP_NOZORDER: u32 = 0x0004;
    /// WCA_USEDARKMODECOLORS
    pub const WCA_USEDARKMODECOLORS: u32 = 26;
    pub const EPOCH: u64 = 116_444_736_000_000_000;

    #[inline]
    pub fn qpc() -> i64 { let mut c = 0i64; unsafe { QueryPerformanceCounter(&mut c) }; c }
    pub fn freq() -> i64 { let mut f = 0i64; unsafe { QueryPerformanceFrequency(&mut f) }; f }
    #[inline]
    pub fn now() -> u64 { let mut f = 0u64; unsafe { GetSystemTimePreciseAsFileTime(&mut f) }; f }
    pub fn to_unix(t: u64) -> u64 { t.wrapping_sub(EPOCH) }
    pub fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() }
}

unsafe extern "system" fn wndproc(h: w::HWND, m: u32, a: w::WPARAM, b: w::LPARAM) -> w::LRESULT {
    if m == w::WM_DESTROY { w::PostQuitMessage(0); return 0; }
    unsafe { w::DefWindowProcW(h, m, a, b) }
}

fn main() {
    let argv: Vec<String> = std::env::args().collect();
    let case = argv.iter().position(|a| a == "--case")
        .and_then(|i| argv.get(i + 1)).cloned().unwrap_or_else(|| "plain".into());
    let freq = w::freq();
    let ms = |a: i64, b: i64| (b - a) as f64 / freq as f64 * 1000.0;

    unsafe {
        let t0 = w::qpc();
        let hinst = w::GetModuleHandleW(std::ptr::null());
        let cls = w::wide("q3b_cls");
        let wc = w::WNDCLASSEXW {
            cbSize: std::mem::size_of::<w::WNDCLASSEXW>() as u32,
            style: w::CS_OWNDC, lpfnWndProc: Some(wndproc),
            cbClsExtra: 0, cbWndExtra: 0, hInstance: hinst, hIcon: 0,
            hCursor: w::LoadCursorW(0, 32512 as *const u16),
            hbrBackground: 0, lpszMenuName: std::ptr::null(),
            lpszClassName: cls.as_ptr(), hIconSm: 0,
        };
        w::RegisterClassExW(&wc);
        let t_reg = w::qpc();

        let title = w::wide("q3b");
        let hwnd = w::CreateWindowExW(
            0, cls.as_ptr(), title.as_ptr(), w::WS_OVERLAPPEDWINDOW,
            100, 100, 1280, 800, 0, 0, hinst, std::ptr::null_mut(),
        );
        let t_created = w::qpc();
        if hwnd == 0 { eprintln!("CreateWindowExW failed"); return; }

        let mut t_theme = (0i64, 0i64);
        let mut t_show = (0i64, 0i64);
        let mut t_dwm = (0i64, 0i64);
        let did_theme = |t: &mut (i64, i64)| {
            t.0 = w::qpc();
            // winit 建窗后做的事：SetWindowTheme + WCA_USEDARKMODECOLORS
            let sub = w::wide("DarkMode_Explorer");
            let _ = w::SetWindowTheme(hwnd, sub.as_ptr(), std::ptr::null());
            let mut on: i32 = 1;
            let mut d = w::WINDOWCOMPOSITIONATTRIBDATA {
                attrib: w::WCA_USEDARKMODECOLORS,
                pvData: &mut on as *mut i32 as *mut c_void,
                cbData: std::mem::size_of::<i32>(),
            };
            // 运行时解析（与 winit 的做法一致）
            let ux = w::LoadLibraryW(w::wide("user32.dll").as_ptr());
            if ux != 0 {
                let name = w::wide("SetWindowCompositionAttribute");
                let p = w::GetProcAddress(ux, name.as_ptr() as *const u8);
                if !p.is_null() {
                    let f: w::SetWindowCompositionAttributeFn = std::mem::transmute(p);
                    let _ = f(hwnd, &mut d);
                }
            }
            t.1 = w::qpc();
        };

        let do_show = |style: &str, t: &mut (i64, i64)| {
            t.0 = w::qpc();
            if style == "setpos" {
                // winit 的可见化：SetWindowPos(SWP_SHOWWINDOW | SWP_NOACTIVATE)
                w::SetWindowPos(
                    hwnd, 0, 0, 0, 0, 0,
                    w::SWP_SHOWWINDOW | w::SWP_NOACTIVATE | w::SWP_NOMOVE | w::SWP_NOSIZE | w::SWP_NOZORDER,
                );
            } else {
                w::ShowWindow(hwnd, w::SW_SHOWNOACTIVATE);
            }
            t.1 = w::qpc();
        };

        match case.as_str() {
            "plain" => { do_show("show", &mut t_show); t_dwm.0 = w::qpc(); w::DwmFlush(); t_dwm.1 = w::qpc(); }
            "setpos" => { do_show("setpos", &mut t_show); t_dwm.0 = w::qpc(); w::DwmFlush(); t_dwm.1 = w::qpc(); }
            "theme" => { do_show("show", &mut t_show); did_theme(&mut t_theme); t_dwm.0 = w::qpc(); w::DwmFlush(); t_dwm.1 = w::qpc(); }
            "theme_pre" => { did_theme(&mut t_theme); do_show("show", &mut t_show); t_dwm.0 = w::qpc(); w::DwmFlush(); t_dwm.1 = w::qpc(); }
            "nodwm" => { do_show("setpos", &mut t_show); }
            "dark_prep" => {
                // 模拟 winit 在 create 时对暗色模式做的事（DwmSetWindowAttribute 等）
                // 简化：先做一次 SetWindowTheme，再 SetWindowPos 强制 lay out，最后 ShowWindow
                let sub = w::wide("DarkMode_Explorer");
                let _ = w::SetWindowTheme(hwnd, sub.as_ptr(), std::ptr::null());
                let t1 = w::qpc();
                do_show("show", &mut t_show);
                let _ = t1;
                t_dwm.0 = w::qpc(); w::DwmFlush(); t_dwm.1 = w::qpc();
            }
            "show2" => {
                do_show("show", &mut t_show);
                let a = w::qpc();
                w::ShowWindow(hwnd, w::SW_SHOWNOACTIVATE); // 第二次：窗口已可见，应为空操作
                let b = w::qpc();
                println!("{{\"second_show_ms\":{:.3}}}", ms(a, b));
                t_dwm.0 = w::qpc(); w::DwmFlush(); t_dwm.1 = w::qpc();
            }
            _ => { eprintln!("unknown case {case}"); return; }
        }

        let commit = w::to_unix(w::now());
        println!(
            "{{\"probe\":\"q3b_show_internals\",\"case\":\"{}\",\"commit_unix_100ns\":{},\
             \"register_ms\":{:.2},\"create_hidden_ms\":{:.2},\"show_ms\":{:.2},\
             \"theme_ms\":{:.2},\"dwm_ms\":{:.2},\"total_ms\":{:.2}}}",
            case, commit,
            ms(t0, t_reg), ms(t_reg, t_created), ms(t_show.0, t_show.1),
            if t_theme.1 > 0 { ms(t_theme.0, t_theme.1) } else { 0.0 },
            if t_dwm.1 > 0 { ms(t_dwm.0, t_dwm.1) } else { 0.0 },
            ms(t0, if t_dwm.1 > 0 { t_dwm.1 } else { t_show.1 })
        );

        w::DestroyWindow(hwnd);
    }
}



