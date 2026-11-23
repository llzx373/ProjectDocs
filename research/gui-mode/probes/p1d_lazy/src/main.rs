//! p1d_lazy — 分层启动探针：先出像素，再建图形。
//!
//! 它验证 SPEC 风险表里的那条对策：「图形上下文初始化 60–185 ms → 先画 CPU 帧；异步建上下文」。
//!
//! 时间线：
//!   t0         main 入口
//!   register   RegisterClassExW
//!   create     CreateWindowExW（不可见）
//!   show       ShowWindow(SW_SHOWNOACTIVATE)
//!   gdi        第一帧用 GDI 画纯色 + 一行字
//!   dwm         DwmFlush（**第一帧提交**）→ 记为 commit_gdi
//!   dev0/dev1  D3D11CreateDevice            → device_create_ms（首帧之后才付）
//!   sc0/sc1    CreateSwapChainForHwnd       → swapchain_create_ms
//!   p0/p1      第一次 Present               → first_gpu_present_ms
//!
//! 用法：p1d_lazy [--mode gdi|gpu|both] [--hold ms]
//!   默认 both：量完第一段（GDI 帧）后继续建 D3D11 并提交第一帧 GPU，最后打印完整时间线。

#![allow(non_snake_case, dead_code, unused_imports, unused_variables, unused_unsafe)]

use std::ffi::c_void;

use windows::core::Interface;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11RenderTargetView,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISwapChain1, IDXGIAdapter, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};

mod win {
    use std::ffi::c_void;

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
            dwExStyle: u32, lpClassName: *const u16, lpWindowName: *const u16, dwStyle: u32,
            X: i32, Y: i32, nWidth: i32, nHeight: i32, hWndParent: HWND, hMenu: HMENU,
            hInstance: HINSTANCE, lpParam: *mut c_void,
        ) -> HWND;
        pub fn DefWindowProcW(hWnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT;
        pub fn ShowWindow(hWnd: HWND, nCmdShow: i32) -> i32;
        pub fn GetDC(hWnd: HWND) -> HDC;
        pub fn ReleaseDC(hWnd: HWND, hDC: HDC) -> i32;
        pub fn GetMessageW(lpMsg: *mut MSG, hWnd: HWND, a: u32, b: u32) -> i32;
        pub fn TranslateMessage(lpMsg: *const MSG) -> i32;
        pub fn DispatchMessageW(lpMsg: *const MSG) -> LRESULT;
        pub fn DestroyWindow(hWnd: HWND) -> i32;
        pub fn PostQuitMessage(code: i32);
        pub fn LoadCursorW(hInstance: HINSTANCE, name: *const u16) -> HANDLE;
    }

    #[link(name = "gdi32")]
    extern "system" {
        pub fn CreateSolidBrush(color: u32) -> HBRUSH;
        pub fn DeleteObject(ho: HANDLE) -> i32;
        pub fn FillRect(hdc: HDC, rc: *const RECT, br: HBRUSH) -> i32;
        pub fn GdiFlush() -> i32;
        pub fn SetBkMode(hdc: HDC, mode: i32) -> i32;
        pub fn SetTextColor(hdc: HDC, color: u32) -> u32;
        pub fn DrawTextW(hdc: HDC, t: *const u16, n: i32, rc: *mut RECT, fmt: u32) -> i32;
    }

    #[link(name = "dwmapi")]
    extern "system" {
        pub fn DwmFlush() -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn GetModuleHandleW(name: *const u16) -> HINSTANCE;
        pub fn QueryPerformanceCounter(c: *mut i64) -> i32;
        pub fn QueryPerformanceFrequency(f: *mut i64) -> i32;
        pub fn GetSystemTimePreciseAsFileTime(ft: *mut u64);
    }

    pub const CS_OWNDC: u32 = 0x0020;
    pub const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
    pub const SW_SHOWNOACTIVATE: i32 = 4;
    pub const WM_DESTROY: u32 = 0x0002;
    pub const DT_LEFT: u32 = 0x0000;
    pub const DT_SINGLELINE: u32 = 0x0020;
    pub const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;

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
    pub fn to_unix_100ns(ft: u64) -> u64 {
        ft.wrapping_sub(EPOCH_DIFF_100NS)
    }
    pub fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
}

unsafe extern "system" fn wndproc(h: win::HWND, m: u32, w: win::WPARAM, l: win::LPARAM) -> win::LRESULT {
    if m == win::WM_DESTROY {
        win::PostQuitMessage(0);
        return 0;
    }
    unsafe { win::DefWindowProcW(h, m, w, l) }
}

fn main() {
    let argv: Vec<String> = std::env::args().collect();
    let arg = |name: &str, def: &str| -> String {
        argv.iter()
            .position(|a| a == name)
            .and_then(|i| argv.get(i + 1))
            .cloned()
            .unwrap_or_else(|| def.to_string())
    };
    let mode = arg("--mode", "both");
    let hold_ms: u64 = arg("--hold", "0").parse().unwrap_or(0);

    let freq = win::qpc_freq();
    let ms = |a: i64, b: i64| (b - a) as f64 / freq as f64 * 1000.0;

    unsafe {
        let hinst = win::GetModuleHandleW(std::ptr::null());
        let t0 = win::qpc();

        // ---- 1) 建窗 -------------------------------------------------------
        let cls = win::wide("p1d_lazy_cls");
        let wc = win::WNDCLASSEXW {
            cbSize: std::mem::size_of::<win::WNDCLASSEXW>() as u32,
            style: win::CS_OWNDC,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: 0,
            hCursor: win::LoadCursorW(0, 32512 as *const u16),
            hbrBackground: 0,
            lpszMenuName: std::ptr::null(),
            lpszClassName: cls.as_ptr(),
            hIconSm: 0,
        };
        win::RegisterClassExW(&wc);
        let t_register = win::qpc();

        let title = win::wide("p1d_lazy");
        let hwnd = win::CreateWindowExW(
            0, cls.as_ptr(), title.as_ptr(), win::WS_OVERLAPPEDWINDOW,
            100, 100, 1280, 800, 0, 0, hinst, std::ptr::null_mut(),
        );
        let t_create = win::qpc();
        if hwnd == 0 {
            eprintln!("CreateWindowExW 失败");
            return;
        }

        win::ShowWindow(hwnd, win::SW_SHOWNOACTIVATE);
        let t_show = win::qpc();

        // ---- 2) 第一帧：GDI 纯色 + 一行字 ---------------------------------
        let hdc = win::GetDC(hwnd);
        let rc = win::RECT { left: 0, top: 0, right: 1280, bottom: 800 };
        let br = win::CreateSolidBrush(0x001A_1412);
        win::FillRect(hdc, &rc, br);
        win::SetBkMode(hdc, 1);
        win::SetTextColor(hdc, 0x00E8_E0D8);
        let txt = win::wide("first frame (GDI), graphics context comes later");
        let mut tr = win::RECT { left: 24, top: 24, right: 1200, bottom: 60 };
        win::DrawTextW(hdc, txt.as_ptr(), (txt.len() - 1) as i32, &mut tr, win::DT_LEFT | win::DT_SINGLELINE);
        win::GdiFlush();
        win::DwmFlush();
        let t_commit_gdi = win::qpc();
        let commit_gdi_unix = win::to_unix_100ns(win::now_100ns());
        win::ReleaseDC(hwnd, hdc);
        win::DeleteObject(br);

        // ---- 3) 首帧已出，现在才建图形上下文 --------------------------------
        let mut t_dev = (0i64, 0i64);
        let mut t_sc = (0i64, 0i64);
        let mut t_present = (0i64, 0i64);
        let mut gpu_ok = false;
        let mut rtv: Option<ID3D11RenderTargetView> = None;
        let mut ctx_holder: Option<ID3D11DeviceContext> = None;
        let mut sc_holder: Option<IDXGISwapChain1> = None;

        if mode != "gdi" {
            t_dev.0 = win::qpc();
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            let hr = D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            );
            t_dev.1 = win::qpc();
            if hr.is_ok() {
                if let (Some(device), Some(context)) = (device, context) {
                    let t_sc0 = win::qpc();
                    let built = (|| -> windows::core::Result<(IDXGISwapChain1, ID3D11RenderTargetView)> {
                        let dxgi: IDXGIDevice = device.cast()?;
                        let ad: IDXGIAdapter = unsafe { dxgi.GetAdapter()? };
                        let factory: IDXGIFactory2 = unsafe { ad.GetParent()? };
                        let desc = DXGI_SWAP_CHAIN_DESC1 {
                            Width: 1280,
                            Height: 800,
                            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            Stereo: false.into(),
                            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                            BufferCount: 2,
                            Scaling: DXGI_SCALING_STRETCH,
                            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                            AlphaMode: Default::default(),
                            Flags: 0,
                        };
                        let sc = unsafe {
                            factory.CreateSwapChainForHwnd(&device, HWND(hwnd as *mut c_void), &desc, None, None)?
                        };
                        let buf: windows::Win32::Graphics::Direct3D11::ID3D11Texture2D =
                            unsafe { sc.GetBuffer(0)? };
                        let mut r: Option<ID3D11RenderTargetView> = None;
                        unsafe { device.CreateRenderTargetView(&buf, None, Some(&mut r))? };
                        Ok((sc, r.unwrap()))
                    })();
                    t_sc.1 = win::qpc();
                    if let Ok((sc, r)) = built {
                        t_sc = (t_sc0, t_sc.1);
                        t_present.0 = win::qpc();
                        unsafe {
                            context.ClearRenderTargetView(&r, &[0.07, 0.08, 0.10, 1.0]);
                            let _ = sc.Present(0, Default::default());
                        }
                        t_present.1 = win::qpc();
                        gpu_ok = true;
                        rtv = Some(r);
                        ctx_holder = Some(context);
                        sc_holder = Some(sc);
                    }
                }
            }
        }

        let total_to_gdi = ms(t0, t_commit_gdi);
        let total_to_gpu = if gpu_ok { ms(t0, t_present.1) } else { f64::NAN };

        println!(
            concat!(
                "{{\"probe\":\"p1d_lazy\",\"mode\":\"{}\",",
                "\"commit_gdi_unix_100ns\":{},",
                "\"register_ms\":{:.3},\"create_window_ms\":{:.3},\"show_ms\":{:.3},",
                "\"gdi_frame_ms\":{:.3},\"first_gdi_commit_ms\":{:.3},",
                "\"device_create_ms\":{:.3},\"swapchain_create_ms\":{:.3},\"gpu_present_ms\":{:.3},",
                "\"first_gpu_present_ms\":{:.3},\"gpu_ok\":{}}}"
            ),
            mode,
            commit_gdi_unix,
            ms(t0, t_register),
            ms(t_register, t_create),
            ms(t_create, t_show),
            ms(t_show, t_commit_gdi),
            total_to_gdi,
            if t_dev.1 > 0 { ms(t_dev.0, t_dev.1) } else { 0.0 },
            if t_sc.1 > 0 { ms(t_sc.0, t_sc.1) } else { 0.0 },
            if t_present.1 > 0 { ms(t_present.0, t_present.1) } else { 0.0 },
            total_to_gpu,
            gpu_ok
        );

        // ---- 4) 收尾 -------------------------------------------------------
        drop(rtv);
        drop(ctx_holder);
        drop(sc_holder);
        if hold_ms > 0 {
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(hold_ms);
            let mut msg = win::MSG { hwnd: 0, message: 0, wParam: 0, lParam: 0, time: 0, pt_x: 0, pt_y: 0 };
            while std::time::Instant::now() < deadline {
                if win::GetMessageW(&mut msg, 0, 0, 0) <= 0 {
                    break;
                }
                win::TranslateMessage(&msg);
                win::DispatchMessageW(&msg);
            }
        }
        win::DestroyWindow(hwnd);
    }
}


