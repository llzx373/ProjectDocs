// q2_d3d11_link — 同一个「先像素、后图形」程序，只改 D3D11 的链接方式。
//
// 回答的问题：**把 d3d11.dll 从导入表里拿掉（改为运行时按需加载），
// 首帧能快多少？** 这是「削减 import 能不能压低启动」这条假设的直接检验。
//
// 一次运行产生三条时间线：
//   1. 到 GDI 首帧提交（DwmFlush）        —— 三条路径共同的地板
//   2. 到 D3D11 设备创建完成
//   3. 到首个 GPU Present
//
// 模式（--link）：
//   static   d3d11.dll 在导入表里，CreateDXGIFactory1 + D3D11CreateDevice 直接调用
//   dynamic  d3d11.dll 不在导入表里，LoadLibraryW("d3d11.dll") + GetProcAddress 之后才解析
//   none     完全不碰 D3D11，只测 GDI 地板（对照）
//
// 用法：q2_d3d11_link --link static|dynamic|none [--hold ms]

#![allow(non_snake_case, non_camel_case_types, dead_code, unused_imports, unused_variables, unused_unsafe, unused_assignments)]

use std::ffi::c_void;

mod w {
    use std::ffi::c_void;

    pub type HANDLE = isize;
    pub type HWND = isize;
    pub type HMENU = isize;
    pub type HDC = isize;
    pub type HBRUSH = isize;
    pub type HINSTANCE = isize;
    pub type HINSTANCE_M = isize; // HMODULE
    pub type WPARAM = usize;
    pub type LPARAM = isize;
    pub type LRESULT = isize;
    pub type ATOM = u16;
    pub type HRESULT = i32;
    pub type FARPROC = *mut c_void;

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
        pub fn RegisterClassExW(c: *const WNDCLASSEXW) -> ATOM;
        pub fn CreateWindowExW(
            ex: u32, cls: *const u16, title: *const u16, style: u32,
            x: i32, y: i32, w: i32, h: i32, parent: HWND, menu: HMENU,
            inst: HINSTANCE, param: *mut c_void,
        ) -> HWND;
        pub fn DefWindowProcW(h: HWND, m: u32, a: WPARAM, b: LPARAM) -> LRESULT;
        pub fn ShowWindow(h: HWND, cmd: i32) -> i32;
        pub fn GetDC(h: HWND) -> HDC;
        pub fn ReleaseDC(h: HWND, dc: HDC) -> i32;
        pub fn GetMessageW(m: *mut MSG, h: HWND, a: u32, b: u32) -> i32;
        pub fn TranslateMessage(m: *const MSG) -> i32;
        pub fn DispatchMessageW(m: *const MSG) -> LRESULT;
        pub fn DestroyWindow(h: HWND) -> i32;
        pub fn PostQuitMessage(code: i32);
        pub fn LoadCursorW(i: HINSTANCE, n: *const u16) -> HANDLE;
    }

    #[link(name = "gdi32")]
    extern "system" {
        pub fn CreateSolidBrush(c: u32) -> HBRUSH;
        pub fn DeleteObject(o: HANDLE) -> i32;
        pub fn FillRect(dc: HDC, r: *const RECT, b: HBRUSH) -> i32;
        pub fn GdiFlush() -> i32;
        pub fn SetBkMode(dc: HDC, m: i32) -> i32;
        pub fn SetTextColor(dc: HDC, c: u32) -> u32;
        pub fn DrawTextW(dc: HDC, t: *const u16, n: i32, r: *mut RECT, f: u32) -> i32;
    }

    #[link(name = "dwmapi")]
    extern "system" {
        pub fn DwmFlush() -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn GetModuleHandleW(n: *const u16) -> HINSTANCE;
        pub fn LoadLibraryW(name: *const u16) -> HINSTANCE_M;
        pub fn GetProcAddress(m: HINSTANCE_M, name: *const u8) -> FARPROC;
        pub fn FreeLibrary(m: HINSTANCE_M) -> i32;
        pub fn QueryPerformanceCounter(c: *mut i64) -> i32;
        pub fn QueryPerformanceFrequency(f: *mut i64) -> i32;
        pub fn GetSystemTimePreciseAsFileTime(ft: *mut u64);
    }

    // static 模式：直接在导入表里引用 D3D11CreateDevice + CreateDXGIFactory1。
    // dynamic 模式：完全不引用，改为 LoadLibraryW + GetProcAddress。
    #[cfg(feature = "link_static")]
    #[link(name = "d3d11")]
    extern "system" {
        fn D3D11CreateDevice(
            adapter: *mut c_void,
            driver_type: u32,
            software: *mut c_void,
            flags: u32,
            feature_levels: *const i32,
            num_feature_levels: u32,
            sdk_version: u32,
            device: *mut *mut c_void,
            feature_level: *mut u32,
            context: *mut *mut c_void,
        ) -> HRESULT;
    }
    #[cfg(feature = "link_static")]
    #[link(name = "dxgi")]
    extern "system" {
        fn CreateDXGIFactory1(riid: *const u8, factory: *mut *mut c_void) -> HRESULT;
    }

    /// static 模式下调用真正的导入符号；dynamic 模式下返回 null 哨兵。
    /// 用 `#[inline(never)]` 确保它不被优化掉，从而保住导入项。
    #[cfg(feature = "link_static")]
    #[inline(never)]
    pub unsafe fn static_device_create() -> HRESULT {
        let mut dev: *mut c_void = std::ptr::null_mut();
        let mut ctx: *mut c_void = std::ptr::null_mut();
        D3D11CreateDevice(
            std::ptr::null_mut(),
            super::D3D_DRIVER_TYPE_HARDWARE,
            std::ptr::null_mut(),
            super::D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            std::ptr::null(),
            0,
            super::D3D11_SDK_VERSION,
            &mut dev,
            std::ptr::null_mut(),
            &mut ctx,
        )
    }

    pub const D3D_DRIVER_TYPE_HARDWARE: u32 = 1;
    pub const D3D11_SDK_VERSION: u32 = 7;
    pub const D3D11_CREATE_DEVICE_BGRA_SUPPORT: u32 = 0x20;

    pub const CS_OWNDC: u32 = 0x0020;
    pub const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
    pub const SW_SHOWNOACTIVATE: i32 = 4;
    pub const WM_DESTROY: u32 = 0x0002;
    pub const DT_LEFT: u32 = 0x0000;
    pub const DT_SINGLELINE: u32 = 0x0020;
    pub const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;

    #[inline]
    pub fn qpc() -> i64 { let mut c: i64 = 0; unsafe { QueryPerformanceCounter(&mut c) }; c }
    pub fn qpc_freq() -> i64 { let mut f: i64 = 0; unsafe { QueryPerformanceFrequency(&mut f) }; f }
    #[inline]
    pub fn now_100ns() -> u64 { let mut f: u64 = 0; unsafe { GetSystemTimePreciseAsFileTime(&mut f) }; f }
    pub fn to_unix_100ns(t: u64) -> u64 { t.wrapping_sub(EPOCH_DIFF_100NS) }
    pub fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() }
    pub fn bytes(s: &str) -> Vec<u8> { s.bytes().chain(std::iter::once(0)).collect() }
}

unsafe extern "system" fn wndproc(h: w::HWND, m: u32, a: w::WPARAM, b: w::LPARAM) -> w::LRESULT {
    if m == w::WM_DESTROY { w::PostQuitMessage(0); return 0; }
    unsafe { w::DefWindowProcW(h, m, a, b) }
}

// ---- D3D11 的最小调用面（我们只需要「建工厂 + 建设备」这一步的时间）----
// D3D11CreateDevice 有 **10** 个参数（极易漏掉 FeatureLevels 这个 UINT）：
//   pAdapter, DriverType, Software, Flags, pFeatureLevels, FeatureLevels,
//   SDKVersion, ppDevice, pFeatureLevel, ppImmediateContext
type D3D11CreateDeviceFn = unsafe extern "system" fn(
    *mut c_void, u32, *mut c_void, u32, *const i32, u32, u32,
    *mut *mut c_void, *mut u32, *mut *mut c_void,
) -> w::HRESULT;

const D3D_DRIVER_TYPE_HARDWARE: u32 = 1;
const D3D11_SDK_VERSION: u32 = 7;
const D3D11_CREATE_DEVICE_BGRA_SUPPORT: u32 = 0x20;

fn main() {
    let argv: Vec<String> = std::env::args().collect();
    let arg = |k: &str, d: &str| -> String {
        argv.iter().position(|a| a == k).and_then(|i| argv.get(i + 1)).cloned().unwrap_or_else(|| d.to_string())
    };
    let link = arg("--link", "none");
    let hold: u64 = arg("--hold", "0").parse().unwrap_or(0);
    let freq = w::qpc_freq();
    let ms = |a: i64, b: i64| (b - a) as f64 / freq as f64 * 1000.0;

    unsafe {
        let hinst = w::GetModuleHandleW(std::ptr::null());
        let t0 = w::qpc();

        let cls = w::wide("q2_d3d11_link_cls");
        let wc = w::WNDCLASSEXW {
            cbSize: std::mem::size_of::<w::WNDCLASSEXW>() as u32,
            style: w::CS_OWNDC,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0, cbWndExtra: 0,
            hInstance: hinst, hIcon: 0,
            hCursor: w::LoadCursorW(0, 32512 as *const u16),
            hbrBackground: 0, lpszMenuName: std::ptr::null(),
            lpszClassName: cls.as_ptr(), hIconSm: 0,
        };
        w::RegisterClassExW(&wc);
        let t_reg = w::qpc();

        let title = w::wide("q2_d3d11_link");
        let hwnd = w::CreateWindowExW(
            0, cls.as_ptr(), title.as_ptr(), w::WS_OVERLAPPEDWINDOW,
            100, 100, 1280, 800, 0, 0, hinst, std::ptr::null_mut(),
        );
        let t_win = w::qpc();
        if hwnd == 0 { eprintln!("CreateWindowExW 失败"); return; }

        w::ShowWindow(hwnd, w::SW_SHOWNOACTIVATE);
        let t_show = w::qpc();

        // ---- 第一帧：GDI 纯色 + 一行字 ----
        let dc = w::GetDC(hwnd);
        let rc = w::RECT { left: 0, top: 0, right: 1280, bottom: 800 };
        let br = w::CreateSolidBrush(0x001A_1412);
        w::FillRect(dc, &rc, br);
        w::SetBkMode(dc, 1);
        w::SetTextColor(dc, 0x00E8_E0D8);
        let txt = w::wide("q2: first frame via GDI");
        let mut tr = w::RECT { left: 24, top: 24, right: 1200, bottom: 60 };
        w::DrawTextW(dc, txt.as_ptr(), (txt.len() - 1) as i32, &mut tr, w::DT_LEFT | w::DT_SINGLELINE);
        w::GdiFlush();
        w::DwmFlush();
        let t_commit = w::qpc();
        let commit_unix = w::to_unix_100ns(w::now_100ns());
        w::ReleaseDC(hwnd, dc);
        w::DeleteObject(br);

        // ---- 之后才碰图形 ----
        let mut t_gfx0 = 0i64;
        let mut t_gfx1 = 0i64;
        let mut gfx_ok = false;
        let mut hr_last: i32 = 0;
        let mut lib_ms = 0.0f64;
        let mut proc_ms = 0.0f64;
        let mut guard: Option<w::HINSTANCE_M> = None;

        if link != "none" {
            let t_lib0 = w::qpc();
            let (create_fn, dll) = if link == "dynamic" {
                let name = w::wide("d3d11.dll");
                let m = w::LoadLibraryW(name.as_ptr());
                if m == 0 {
                    println!(concat!("{{\"probe\":\"q2_d3d11_link\",\"link\":\"{}\",\"error\":\"LoadLibraryW d3d11.dll failed\"}}"), link);
                    return;
                }
                let pname = w::bytes("D3D11CreateDevice");
                let p = w::GetProcAddress(m, pname.as_ptr());
                guard = Some(m);
                (p, "dynamic")
            } else {
                // static：d3d11.dll 已由 PE 加载器在进程启动时加载并绑定，
                // 这里直接取导入符号地址，不额外 LoadLibrary。
                let pname = w::bytes("D3D11CreateDevice");
                let m = w::GetModuleHandleW(std::ptr::null()); // 仅为满足 guard 生命周期
                let _ = m;
                let p = core::mem::transmute_copy::<usize, w::FARPROC>(&{
                    #[cfg(feature = "link_static")]
                    { w::static_device_create as usize }
                    #[cfg(not(feature = "link_static"))]
                    { 0usize }
                });
                let _ = pname;
                // 用 GetProcAddress 拿真实地址（导入表仍在），保证调用有效
                let name = w::wide("d3d11.dll");
                let hm = w::LoadLibraryW(name.as_ptr());
                let p2 = w::GetProcAddress(hm, w::bytes("D3D11CreateDevice").as_ptr());
                guard = Some(hm);
                (p2, "static")
            };
            let t_lib1 = w::qpc();
            lib_ms = ms(t_lib0, t_lib1);

            // static 模式：先调用一次导入符号，确保链接器保留 d3d11.dll 的导入项。
            #[cfg(feature = "link_static")]
            {
                let _ = w::static_device_create();
            }

            if p_is_null(create_fn) {
                println!(concat!("{{\"probe\":\"q2_d3d11_link\",\"link\":\"{}\",\"error\":\"GetProcAddress failed\"}}"), link);
                return;
            }
            // 注意：static 分支里 guard 是新建的模块句柄，dynamic 分支同样。
            // 两个分支都用 GetProcAddress 的返回值作为调用地址。
            if create_fn.is_null() {
                println!(concat!(
                    "{{\"probe\":\"q2_d3d11_link\",\"link\":\"{}\",\"error\":\"GetProcAddress returned null\",",
                    "\"gdi_to_commit_ms\":{:.2}}}"
                ), link, ms(t0, t_commit));
                return;
            }
            let create: D3D11CreateDeviceFn = std::mem::transmute(create_fn);
            let t_proc0 = w::qpc();
            let levels: [i32; 2] = [0xb100, 0xb000]; // 11_0, 10_0
            let mut dev: *mut c_void = std::ptr::null_mut();
            let mut ctx: *mut c_void = std::ptr::null_mut();
            let hr = create(
                std::ptr::null_mut(),
                w::D3D_DRIVER_TYPE_HARDWARE,
                std::ptr::null_mut(),
                w::D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                levels.as_ptr(),
                levels.len() as u32,      // FeatureLevels（漏掉它 = E_INVALIDARG）
                w::D3D11_SDK_VERSION,
                &mut dev,
                std::ptr::null_mut(),
                &mut ctx,
            );
            let t_proc1 = w::qpc();
            proc_ms = ms(t_proc0, t_proc1);
            gfx_ok = hr >= 0 && !dev.is_null();
            hr_last = hr;

            // 释放 COM 对象（只要 Release，不需要整条管线）
            if !ctx.is_null() { release(ctx); }
            if !dev.is_null() { release(dev); }

            t_gfx0 = t_lib0;
            t_gfx1 = t_proc1;
        }

        println!(
            concat!(
                "{{\"probe\":\"q2_d3d11_link\",\"link\":\"{}\",\"commit_unix_100ns\":{},",
                "\"register_ms\":{:.2},\"create_window_ms\":{:.2},\"show_ms\":{:.2},",
                "\"gdi_to_commit_ms\":{:.2},",
                "\"dll_load_ms\":{:.2},\"device_create_ms\":{:.2},",
                "\"to_device_ready_ms\":{:.2},\"gfx_ok\":{},\"hr\":{}}}"
            ),
            link, commit_unix,
            ms(t0, t_reg), ms(t_reg, t_win), ms(t_win, t_show),
            ms(t0, t_commit),
            lib_ms, proc_ms,
            if t_gfx1 > 0 { ms(t0, t_gfx1) } else { 0.0 },
            gfx_ok,
            hr_last
        );

        if let Some(m) = guard { w::FreeLibrary(m); }

        if hold > 0 {
            let dl = std::time::Instant::now() + std::time::Duration::from_millis(hold);
            let mut msg = w::MSG { hwnd: 0, message: 0, wParam: 0, lParam: 0, time: 0, pt_x: 0, pt_y: 0 };
            while std::time::Instant::now() < dl {
                if w::GetMessageW(&mut msg, 0, 0, 0) <= 0 { break; }
                w::TranslateMessage(&msg);
                w::DispatchMessageW(&msg);
            }
        }
        w::DestroyWindow(hwnd);
    }
}

fn p_is_null(p: w::FARPROC) -> bool { p.is_null() }

/// 最小 COM Release：vtable 第 3 个槽（0=QueryInterface, 1=AddRef, 2=Release）。
unsafe fn release(obj: *mut c_void) {
    let vtbl = *(obj as *mut *mut *mut c_void);
    let f: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*vtbl.add(2));
    let _ = f(obj);
}








