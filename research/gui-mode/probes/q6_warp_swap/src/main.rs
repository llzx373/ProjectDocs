// q6_warp_swap — 验证「WARP 出首帧、硬件设备随后接管」这条路。
//
// 背景：硬件 D3D11 设备创建 265 ms，WARP 只要 5.39 ms（第二阶段 Q4）。
// 如果首帧用 WARP 渲染，再在后台建硬件设备，能否**不重建窗口、不闪黑**地切换过去？
//
// 关键问题（决定这条方案是否成立）：
//   1. flip-model swapchain 能否用设备 A 创建、之后用设备 B 渲染？
//      —— DGXI 的规则是：交换链的后备缓冲属于创建它的设备。跨设备直接写是不允许的，
//         必须用共享纹理（SharedHandle / keyed mutex）在中转。
//   2. 更简单的替代：**两个交换链**（一个 WARP 的、一个硬件的），用谁的谁 Present，
//      窗口不重建，只 Destroy 旧的。这是本探针要验证的主方案。
//
// 本探针只测「能不能」，不测视觉质量：
//   - 建 WARP 设备 + 交换链 → Present 一帧
//   - 建硬件设备 + 交换链（同一 HWND）→ Present 一帧
//   - 销毁 WARP 交换链
//   - 全程计时，并报告每一步是否成功
//
// 用法：q6_warp_swap

#![allow(non_snake_case, non_camel_case_types, dead_code, unused_imports, unused_variables, unused_unsafe)]

use std::ffi::c_void;

mod w {
    use std::ffi::c_void;

    pub type HWND = isize;
    pub type HMENU = isize;
    pub type HINSTANCE = isize;
    pub type HMODULE = isize;
    pub type HANDLE = isize;
    pub type HDC = isize;
    pub type HBRUSH = isize;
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
    #[repr(C)]
    pub struct RECT { pub left: i32, pub top: i32, pub right: i32, pub bottom: i32 }

    /// DXGI_SWAP_CHAIN_DESC1
    #[repr(C)]
    pub struct SwapChainDesc1 {
        pub Width: u32,
        pub Height: u32,
        pub Format: u32,
        pub Stereo: i32,
        pub SampleDesc_Count: u32,
        pub SampleDesc_Quality: u32,
        pub BufferUsage: u32,
        pub BufferCount: u32,
        pub Scaling: u32,
        pub SwapEffect: u32,
        pub AlphaMode: u32,
        pub Flags: u32,
    }

    #[repr(C)]
    pub struct GUID { pub d1: u32, pub d2: u16, pub d3: u16, pub d4: [u8; 8] }

    #[link(name = "user32")]
    extern "system" {
        pub fn RegisterClassExW(c: *const WNDCLASSEXW) -> ATOM;
        pub fn CreateWindowExW(ex: u32, cls: *const u16, t: *const u16, style: u32,
                               x: i32, y: i32, w: i32, h: i32, p: HWND, m: HMENU,
                               i: HINSTANCE, l: *mut c_void) -> HWND;
        pub fn DefWindowProcW(h: HWND, m: u32, a: WPARAM, b: LPARAM) -> LRESULT;
        pub fn ShowWindow(h: HWND, c: i32) -> i32;
        pub fn DestroyWindow(h: HWND) -> i32;
        pub fn PostQuitMessage(c: i32);
        pub fn LoadCursorW(i: HINSTANCE, n: *const u16) -> HANDLE;
    }
    #[link(name = "dwmapi")]
    extern "system" { pub fn DwmFlush() -> i32; }
    #[link(name = "kernel32")]
    extern "system" {
        pub fn GetModuleHandleW(n: *const u16) -> HINSTANCE;
        pub fn LoadLibraryW(n: *const u16) -> HMODULE;
        pub fn GetProcAddress(m: HMODULE, n: *const u8) -> FARPROC;
        pub fn QueryPerformanceCounter(c: *mut i64) -> i32;
        pub fn QueryPerformanceFrequency(f: *mut i64) -> i32;
    }

    pub const CS_OWNDC: u32 = 0x0020;
    pub const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
    pub const SW_SHOWNOACTIVATE: i32 = 4;
    pub const WM_DESTROY: u32 = 0x0002;

    // D3D11
    pub const D3D_DRIVER_TYPE_HARDWARE: u32 = 1;
    pub const D3D_DRIVER_TYPE_WARP: u32 = 5;
    pub const D3D11_SDK_VERSION: u32 = 7;
    pub const D3D11_CREATE_DEVICE_BGRA_SUPPORT: u32 = 0x20;
    // DXGI
    pub const DXGI_FORMAT_B8G8R8A8_UNORM: u32 = 87;
    pub const DXGI_USAGE_RENDER_TARGET_OUTPUT: u32 = 0x20;
    pub const DXGI_SCALING_STRETCH: u32 = 1;
    pub const DXGI_SWAP_EFFECT_FLIP_DISCARD: u32 = 4;

    pub const IID_IDXGIFACTORY2: GUID = GUID {
        d1: 0x50c83a1c, d2: 0xe072, d3: 0x4c48,
        d4: [0x87, 0xb0, 0x36, 0x30, 0xfa, 0x36, 0xa6, 0xd0],
    };

    pub type D3D11CreateDeviceFn = unsafe extern "system" fn(
        *mut c_void, u32, *mut c_void, u32, *const i32, u32, u32,
        *mut *mut c_void, *mut u32, *mut *mut c_void,
    ) -> HRESULT;
    pub type CreateDXGIFactory2Fn = unsafe extern "system" fn(u32, *const GUID, *mut *mut c_void) -> HRESULT;

    pub const VT_RELEASE: usize = 2;
    pub const VT_QI: usize = 0;

    #[inline]
    pub fn qpc() -> i64 { let mut c = 0i64; unsafe { QueryPerformanceCounter(&mut c) }; c }
    pub fn freq() -> i64 { let mut f = 0i64; unsafe { QueryPerformanceFrequency(&mut f) }; f }
    pub fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() }
    pub fn bytes(s: &str) -> Vec<u8> { s.bytes().chain(std::iter::once(0)).collect() }

    pub unsafe fn vt<T>(obj: *mut c_void, slot: usize) -> T {
        let vt = *(obj as *mut *mut *mut c_void);
        std::mem::transmute_copy::<*mut c_void, T>(&*vt.add(slot))
    }
    pub unsafe fn release(obj: *mut c_void) {
        if obj.is_null() { return; }
        let f: unsafe extern "system" fn(*mut c_void) -> u32 = vt(obj, VT_RELEASE);
        let _ = f(obj);
    }
    /// IUnknown::QueryInterface（用 vt 拿，不引入 windows crate）
    pub unsafe fn qi(obj: *mut c_void, iid: &GUID, out: *mut *mut c_void) -> HRESULT {
        let f: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT = vt(obj, VT_QI);
        f(obj, iid as *const GUID, out)
    }
}

unsafe extern "system" fn wndproc(h: w::HWND, m: u32, a: w::WPARAM, b: w::LPARAM) -> w::LRESULT {
    if m == w::WM_DESTROY { w::PostQuitMessage(0); return 0; }
    unsafe { w::DefWindowProcW(h, m, a, b) }
}

/// 一次「建设备 + 建交换链 + Present 一帧」的完整尝试。
/// 返回 (是否全部成功, 设备创建 ms, 交换链创建 ms, present ms)
unsafe fn bring_up(
    hwnd: w::HWND,
    create_dev: w::D3D11CreateDeviceFn,
    factory: *mut c_void,
    driver: u32,
    w: u32,
    h: u32,
) -> (bool, f64, f64, f64, f64) {
    let freq = w::freq();
    let ms = |a: i64, b: i64| (b - a) as f64 / freq as f64 * 1000.0;

    let t0 = w::qpc();
    let levels: [i32; 3] = [0xb100, 0xb000, 0xa000];
    let mut dev: *mut c_void = std::ptr::null_mut();
    let mut ctx: *mut c_void = std::ptr::null_mut();
    let mut got: u32 = 0;
    let hr = create_dev(
        std::ptr::null_mut(), driver, std::ptr::null_mut(), w::D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        levels.as_ptr(), levels.len() as u32, w::D3D11_SDK_VERSION,
        &mut dev, &mut got, &mut ctx,
    );
    let t1 = w::qpc();
    if hr < 0 || dev.is_null() { return (false, ms(t0, t1), 0.0, 0.0, 0.0); }

    // CreateSwapChainForHwnd: factory 的 vtable slot 15（IDXGIFactory2）
    // IDXGIFactory: 0..13; IDXGIFactory1: 12=EnumAdapters1 13=IsCurrent;
    // IDXGIFactory2: 14=IsWindowedStereoEnabled 15=CreateSwapChainForHwnd
    const VT_FACTORY2_CREATE_SWAPCHAIN_FOR_HWND: usize = 15;
    let desc = w::SwapChainDesc1 {
        Width: w, Height: h,
        Format: w::DXGI_FORMAT_B8G8R8A8_UNORM,
        Stereo: 0,
        SampleDesc_Count: 1, SampleDesc_Quality: 0,
        BufferUsage: w::DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        Scaling: w::DXGI_SCALING_STRETCH,
        SwapEffect: w::DXGI_SWAP_EFFECT_FLIP_DISCARD,
        AlphaMode: 0,
        Flags: 0,
    };
    let t2 = w::qpc();
    let create_sc: unsafe extern "system" fn(
        *mut c_void, *mut c_void, w::HWND, *const w::SwapChainDesc1,
        *const c_void, *const c_void, *mut *mut c_void,
    ) -> w::HRESULT = w::vt(factory, VT_FACTORY2_CREATE_SWAPCHAIN_FOR_HWND);
    let mut sc: *mut c_void = std::ptr::null_mut();
    let hr2 = create_sc(factory, dev, hwnd, &desc, std::ptr::null(), std::ptr::null(), &mut sc);
    let t3 = w::qpc();

    let mut ok = hr2 >= 0 && !sc.is_null();
    let mut present_ms = 0.0;
    if ok {
        // Present: IDXGISwapChain slot 8
        const VT_SC_PRESENT: usize = 8;
        let present: unsafe extern "system" fn(*mut c_void, u32, u32) -> w::HRESULT = w::vt(sc, VT_SC_PRESENT);
        let t4 = w::qpc();
        let hr3 = present(sc, 0, 0);
        let t5 = w::qpc();
        present_ms = ms(t4, t5);
        ok = hr3 >= 0;
    }

    w::release(sc);
    w::release(ctx);
    w::release(dev);
    (ok, ms(t0, t1), ms(t2, t3), present_ms, ms(t0, t3))
}

fn main() {
    unsafe {
        let t_all = w::qpc();
        let freq = w::freq();
        let ms = |a: i64, b: i64| (b - a) as f64 / freq as f64 * 1000.0;

        // 建窗
        let hinst = w::GetModuleHandleW(std::ptr::null());
        let cls = w::wide("q6_cls");
        let wc = w::WNDCLASSEXW {
            cbSize: std::mem::size_of::<w::WNDCLASSEXW>() as u32,
            style: w::CS_OWNDC, lpfnWndProc: Some(wndproc),
            cbClsExtra: 0, cbWndExtra: 0, hInstance: hinst, hIcon: 0,
            hCursor: w::LoadCursorW(0, 32512 as *const u16),
            hbrBackground: 0, lpszMenuName: std::ptr::null(),
            lpszClassName: cls.as_ptr(), hIconSm: 0,
        };
        w::RegisterClassExW(&wc);
        let title = w::wide("q6_warp_swap");
        let hwnd = w::CreateWindowExW(
            0, cls.as_ptr(), title.as_ptr(), w::WS_OVERLAPPEDWINDOW,
            100, 100, 1280, 800, 0, 0, hinst, std::ptr::null_mut(),
        );
        if hwnd == 0 { eprintln!("建窗失败"); return; }
        w::ShowWindow(hwnd, w::SW_SHOWNOACTIVATE);

        // 抓 dxgi / d3d11 入口
        let dxgi = w::LoadLibraryW(w::wide("dxgi.dll").as_ptr());
        let d3d = w::LoadLibraryW(w::wide("d3d11.dll").as_ptr());
        let create_factory: w::CreateDXGIFactory2Fn =
            std::mem::transmute(w::GetProcAddress(dxgi, w::bytes("CreateDXGIFactory2").as_ptr()));
        let create_dev: w::D3D11CreateDeviceFn =
            std::mem::transmute(w::GetProcAddress(d3d, w::bytes("D3D11CreateDevice").as_ptr()));

        let t_f0 = w::qpc();
        let mut factory: *mut c_void = std::ptr::null_mut();
        let hrf = create_factory(0, &w::IID_IDXGIFACTORY2, &mut factory);
        let t_f1 = w::qpc();
        let factory_ok = hrf >= 0 && !factory.is_null();

        if !factory_ok {
            println!("{{\"probe\":\"q6_warp_swap\",\"error\":\"CreateDXGIFactory2 failed\"}}");
            return;
        }

        // ---- 步骤 1：WARP 设备 + 交换链 + Present ----
        let (warp_ok, warp_dev_ms, warp_sc_ms, warp_present_ms, warp_total_ms) =
            bring_up(hwnd, create_dev, factory, w::D3D_DRIVER_TYPE_WARP, 1280, 800);
        let t_warp_done = w::qpc();

        // ---- 步骤 2：硬件设备 + 交换链 + Present（同一 HWND，WARP 链已释放）----
        let (hw_ok, hw_dev_ms, hw_sc_ms, hw_present_ms, hw_total_ms) =
            bring_up(hwnd, create_dev, factory, w::D3D_DRIVER_TYPE_HARDWARE, 1280, 800);
        let t_hw_done = w::qpc();

        w::DwmFlush();
        let t_commit = w::qpc();

        println!(
            "{{\"probe\":\"q6_warp_swap\",\
             \"factory_ms\":{:.2},\
             \"warp_ok\":{},\"warp_device_ms\":{:.2},\"warp_swapchain_ms\":{:.2},\"warp_present_ms\":{:.2},\"warp_total_ms\":{:.2},\
             \"hw_ok\":{},\"hw_device_ms\":{:.2},\"hw_swapchain_ms\":{:.2},\"hw_present_ms\":{:.2},\"hw_total_ms\":{:.2},\
             \"to_warp_first_frame_ms\":{:.2},\"to_hw_first_frame_ms\":{:.2},\
             \"total_ms\":{:.2}}}",
            ms(t_f0, t_f1),
            warp_ok, warp_dev_ms, warp_sc_ms, warp_present_ms, warp_total_ms,
            hw_ok, hw_dev_ms, hw_sc_ms, hw_present_ms, hw_total_ms,
            ms(t_all, t_warp_done),
            ms(t_all, t_hw_done),
            ms(t_all, t_commit)
        );

        w::release(factory);
        w::DestroyWindow(hwnd);
    }
}
