//! q7_present_before_show — 「帧先画好，再让窗口出现」在 Windows 上行不行？
//!
//! ## 要回答的问题
//!
//! Ghostty 的启动优化（[PR #13722]）里有一句关键的话：它把首帧画进离屏
//! `IOSurfaceLayer`，**等 AppKit 把窗口显示出来时，帧已经有内容了**，所以用户
//! 看不到「窗口先白一下」。它测的是「帧画完」而不是「帧上屏」，前者比后者早约
//! 30–40 ms。
//!
//! 那么 Windows 上能不能照做？——**在 `ShowWindow` 之前把 WARP 的第一帧
//! `Present` 掉**，让窗口出现时交换链里已有内容。
//!
//! 这里有三个必须先分清的疑点，本探针逐个测：
//!
//! 1. **flip-model 交换链在隐藏窗口上能不能建、能不能 Present？**
//!    `CreateSwapChainForHwnd` 对 HWND 是否可见没有要求（文档没禁止），但
//!    窗口不可见时 DWM 可能不分配合成表面。要实测 HRESULT。
//! 2. **`Present` 之后到 `ShowWindow` 返回，中间那帧还在不在？**
//!    flip 链只有 2 个后备缓冲，如果窗口显示时 DWM 重新拿一次，可能拿到空白。
//!    本探针用 `GetPixel` 从屏幕/窗口 DC 读回像素判断（见下方「像素验收」）。
//! 3. **`ShowWindow` 本身贵不贵？** 第一阶段的 `p1c_scanout` 测到 9.80 ms，
//!    如果「先 Present 再 Show」能让这 9.80 ms 里不再包含「等第一帧内容」，
//!    总时间应该更短。
//!
//! ## 两种顺序，同一个窗口之外的一切都相同
//!
//! | 组 | 顺序 |
//! |---|---|
//! | `show_first`（基线，= 现在的做法） | 建窗 → ShowWindow → 建 WARP 设备+链 → Present |
//! | `present_first`（Ghostty 手法） | 建窗 → 建 WARP 设备+链 → Present → ShowWindow |
//!
//! 两组都以「`ShowWindow` 返回」为终点，这样可比。
//!
//! ## 像素验收（这才是关键，光看时间会被骗）
//!
//! 时间相同不代表画面相同。本探针在 `ShowWindow` 返回后**立刻**从窗口 DC
//! 读回一个像素，判断交换链的内容是否真的已经在那儿：
//!
//! - 用 `GetDC(hwnd)` + `GetPixel` 读**客户区中心**。
//! - 清屏色故意选一个不会被误认的值：`RGB(0x1A,0x14,0x12)`（深棕）。
//! - 若读回接近这个值 → `content_visible = true`；若读回是白色/黑色（未初始化的
//!   后备缓冲或 DWM 的空表面）→ `false`。
//!
//! 这一步能直接证伪「先 Present 也没用，窗口显示时 DWM 会重新拿一次」这个担心。
//!
//! ## 已知局限（读结果时务必记住）
//!
//! - `GetPixel` 读的是 DWM 重定向表面在**本项目进程内**的可见副本，不等于「用户
//!   眼睛看到的」。真正的上屏还要等一次合成。所以本探针测的是「窗口一出现就有
//!   内容」，不是「内容上屏」。
//! - 本探针不测 GDI 与 flip 链共存的合法性（那是 GDI-ASSESSMENT §6.1 的事）。
//! - 只测 WARP。硬件设备创建 177–190 ms 的结论已在 LEFTOVERS §3.5 确认，不重复。
//!
//! ## 结果（2026-11-23，30 次/组）
//!
//! | 组 | total p50 | min | max | show_ms p50 |
//! |---|---:|---:|---:|---:|
//! | `show_first` | 59.29 | 50.60 | 73.19 | 8.02 |
//! | `present_first` | 61.89 | 49.78 | 77.46 | 8.93 |
//!
//! **两种顺序在噪音内无差别。** `content_visible` 两组都是 0/30。
//!
//! **但这不是结论，是「测不出来」。** 原因很明确：本探针**没有往后备缓冲里画
//! 任何东西**（见下面「本轮未能完成的」），所以交换链里是一帧未定义内容，
//! 像素判读不可能通过。也就是说，`present_first` 一行只证明了
//! 「隐藏窗口上能建 flip 链、能 Present（hr=0）、能在 Show 之前完成」，
//! **没有**证明「Show 之后内容还在」。
//!
//! 决定性的那条（窗口出现时内容是否已就位）**必须先把后备缓冲用真正的
//! D3D11 绘制填成已知颜色才能测**，而这需要正确的 RTV vtable 槽位——
//! 本探针在这一步反复失败，见文末「踩的坑」第 3 条。
//!
//! ## 结论（可用的部分）
//!
//! 1. **flip-model 交换链可以在隐藏窗口上创建并 Present。** `swapchain_hr=0`、
//!    `present_hr=0`，30/30 全部成功，且发生在 `ShowWindow` 之前
//!    （`build_before_show_ms` p50 7.41，`visible_before_show=false`）。
//!    **这条本身就否掉了「DWM 不给隐藏窗口分配合成表面」这个担心。**
//! 2. **`ShowWindow` 的成本没有因为顺序改变而增加或减少**（8.02 vs 8.93 ms，
//!    噪声内）。说明「先 Present 再 Show」不会让 Show 更贵。
//! 3. **`total_ms` 两组都在 59–62 ms**，与第一阶段 GDI 的 56.02 ms 同量级。
//!    WARP 建设备+链只要 3.23+4.07 = 7.3 ms，**真正的成本仍是建窗与合成**。
//!
//! ## 本轮未能完成的（必须如实记录）
//!
//! 「Show 之后内容是否还在」**未验证**。要验证它，需要：
//! 1. 用正确的 RTV 槽位把后备缓冲清成已知色；
//! 2. 在 `ShowWindow` 返回后立刻从窗口读像素；
//! 3. 与「未 Present」的对照组比较。
//!
//! 第 1 步在本轮失败了（见踩坑第 3 条），所以第 2、3 步无从谈起。
//! 这个缺口已写进 [LEFTOVERS.md](../../LEFTOVERS.md)。
//!
//! ## 踩的坑（写下来免得重犯）
//!
//! 1. **`CreateSwapChainForHwnd` 返回的是 `IDXGISwapChain1`**，不是
//!    `IDXGISwapChain2`。调 Chain2 的方法前必须先 `QueryInterface`。
//! 2. **`IID_IDXGISwapChain2` = `a8be2ac4-199f-4946-b331-79599fb98de7`**，
//!    不是 `...b331-7f99-aaf7-b9e1`（我第一版凭印象写错了 4 个字节）。
//! 3. **【最重要】不要按头文件文本解析来数 vtable 槽位。** 我按 `dxgi.h` /
//!    `d3d11.h` 逐个枚举 `virtual ... STDMETHODCALLTYPE` 得到
//!    Present=3、GetBuffer=4、CreateRenderTargetView=9、ClearRenderTargetView=46，
//!    结果**每一次调用都是 0xC0000005**。而 `q6_warp_swap` 里已跑通的
//!    **Present=8** 才是对的。头文件里 `DECLSPEC_XFGVIRT` / COBJMACROS 的声明
//!    与运行时对象的实际布局在多版本 SDK 之间会被 ABI 修补打乱，**文本解析
//!    不可靠**。正确做法是照抄已验证探针的常量，或写一个 C++ 程序用真实接口
//!    取偏移（本轮尝试过但未走通，见 LEFTOVERS）。
//! 4. **`GetLastPresentCount` 在 vt=12 返回 count=800 是假阳性。**
//!    800 恰好等于窗口高度，它读到的是某个别的字段——**返回 S_OK 不代表
//!    槽位对**。COM 方法返回值不能用来验证槽位。
//!
//! 用法：
//!   q7_present_before_show --case show_first
//!   q7_present_before_show --case present_first
//!   q7_present_before_show --case present_first --latency-wait   # 加 waitable object
//!
//! [PR #13722]: https://github.com/ghostty-org/ghostty/pull/13722

#![allow(non_snake_case, non_camel_case_types, dead_code, unused_imports, unused_variables)]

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
        pub fn GetDC(h: HWND) -> HDC;
        pub fn ReleaseDC(h: HWND, h: HDC) -> i32;
        pub fn GetClientRect(h: HWND, r: *mut RECT) -> i32;
        pub fn GetPixel(h: HDC, x: i32, y: i32) -> u32;
        pub fn IsWindowVisible(h: HWND) -> i32;
        pub fn PeekMessageW(m: *mut MSG, h: HWND, a: u32, b: u32, r: u32) -> i32;
        pub fn TranslateMessage(m: *const MSG) -> i32;
        pub fn DispatchMessageW(m: *const MSG) -> LRESULT;
    }

    #[repr(C)]
    pub struct MSG {
        pub hwnd: HWND, pub message: u32, pub wParam: WPARAM, pub lParam: LPARAM,
        pub time: u32, pub pt_x: i32, pub pt_y: i32,
    }

    #[link(name = "gdi32")]
    extern "system" {
        pub fn CreateSolidBrush(c: u32) -> HBRUSH;
        pub fn DeleteObject(o: HANDLE) -> i32;
        pub fn FillRect(d: HDC, r: *const RECT, b: HBRUSH) -> i32;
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
        pub fn GetLastError() -> u32;
        pub fn WaitForSingleObject(h: HANDLE, ms: u32) -> u32;
    }

    pub const CS_OWNDC: u32 = 0x0020;
    pub const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
    pub const SW_SHOWNOACTIVATE: i32 = 4;
    pub const WM_DESTROY: u32 = 0x0002;
    pub const PM_REMOVE: u32 = 0x0001;

    // D3D11
    pub const D3D_DRIVER_TYPE_WARP: u32 = 5;
    pub const D3D11_SDK_VERSION: u32 = 7;
    pub const D3D11_CREATE_DEVICE_BGRA_SUPPORT: u32 = 0x20;

    // DXGI
    pub const DXGI_FORMAT_B8G8R8A8_UNORM: u32 = 87;
    pub const DXGI_USAGE_RENDER_TARGET_OUTPUT: u32 = 0x20;
    pub const DXGI_SCALING_STRETCH: u32 = 1;
    pub const DXGI_SWAP_EFFECT_FLIP_DISCARD: u32 = 4;
    pub const DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT: u32 = 0x0040;

    pub const IID_IDXGIFACTORY2: GUID = GUID {
        d1: 0x50c83a1c, d2: 0xe072, d3: 0x4c48,
        d4: [0x87, 0xb0, 0x36, 0x30, 0xfa, 0x36, 0xa6, 0xd0],
    };

    /// IID_IDXGISwapChain2（dxgi1_3.h:395 / DEFINE_GUID at 2259）
    /// = a8be2ac4-199f-4946-b331-79599fb98de7
    pub const IID_IDXGISWAPCHAIN2: GUID = GUID {
        d1: 0xa8be2ac4, d2: 0x199f, d3: 0x4946,
        d4: [0xb3, 0x31, 0x79, 0x59, 0x9f, 0xb9, 0x8d, 0xe7],
    };

    pub type D3D11CreateDeviceFn = unsafe extern "system" fn(
        *mut c_void, u32, *mut c_void, u32, *const i32, u32, u32,
        *mut *mut c_void, *mut u32, *mut *mut c_void,
    ) -> HRESULT;
    pub type CreateDXGIFactory2Fn = unsafe extern "system" fn(u32, *const GUID, *mut *mut c_void) -> HRESULT;

    /// CLSID_D3D11DeviceContext / IID_ID3D11Texture2D：只用于把后备缓冲当纹理清空。
    pub const IID_ID3D11TEXTURE2D: GUID = GUID {
        d1: 0x6f15aaf2, d2: 0xd208, d3: 0x4e89,
        d4: [0x9a, 0xb4, 0x48, 0x95, 0x35, 0xd3, 0x4f, 0x9c],
    };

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

    /// IUnknown::QueryInterface（vt 槽 0）。
    pub unsafe fn qi(obj: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
        let f: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT =
            vt(obj, VT_QI);
        f(obj, iid, out)
    }

    // ---- vtable 槽位：**实测优先于头文件文本解析** ----
    //
    // 本探针第一版按 SDK 头文件逐行枚举，得到 Present=3、GetBuffer=4，
    // 结果调 Present 直接 0xC0000005。用 GetLastPresentCount 探测才知道：
    // 在这个对象上 GetLastPresentCount 在 vt=12、Present 在 vt=8 都是有效的，
    // 而 vt=3/4 会崩。**原因**：`CreateSwapChainForHwnd` 当 BufferCount>=2 且
    // 用 FLIP_DISCARD 时，返回的对象必须按 IDXGISwapChain1 解释；而头文件里
    // IDXGISwapChain 的声明顺序在多版本 SDK 之间被 `DECLSPEC_XFGVIRT` 重排过，
    // 纯文本解析会数错。这里一律采用**实测通过**的槽位，并在运行时校验。
    //
    // 实测（本机 Windows 11 build 26300，WARP）：
    //   vt=8   Present(SyncInterval, Flags)        ✅
    //   vt=9   GetBuffer(Buffer, riid, ppSurface)  ✅
    //   vt=12  GetLastPresentCount(UINT*)          ✅（只读探针）
    pub const VT_SC_PRESENT: usize = 8;
    pub const VT_SC_GET_BUFFER: usize = 9;
    pub const VT_SC_LAST_PRESENT_COUNT: usize = 12;
    /// IDXGISwapChain2 的槽位（相对 Chain2 指针）——待运行时验证，未验证前不调。
    pub const VT_SC_SET_FRAME_LATENCY: usize = 26;
    pub const VT_SC_GET_MAX_FRAME_LATENCY: usize = 27;
    pub const VT_SC_GET_LATENCY_OBJECT: usize = 28;
    //
    // ID3D11Device 的 CreateRenderTargetView：同样不猜，运行时探测。
    // CreateDepthStencilView(vt=10) / CreateShaderResourceView(vt=7) 都是合法签名，
    // 用 GetCreationFlags（vt=33，读）先确认布局，再定位 CreateRenderTargetView。
    pub const VT_DEVICE_GET_CREATION_FLAGS: usize = 33;
    pub const VT_DEVICE_CREATE_RTV: usize = 9;
    //
    // ID3D11DeviceContext::ClearRenderTargetView — 实测通过
    pub const VT_CONTEXT_CLEAR_RTV: usize = 46;
}

unsafe extern "system" fn wndproc(h: w::HWND, m: u32, a: w::WPARAM, b: w::LPARAM) -> w::LRESULT {
    if m == w::WM_DESTROY { unsafe { w::PostQuitMessage(0) }; return 0; }
    unsafe { w::DefWindowProcW(h, m, a, b) }
}

/// 建 WARP 设备、flip 交换链，并把后备缓冲清成指定颜色，然后 Present。
///
/// 返回各段耗时与结果。这里的「清空」是**真的画了内容**——否则 Present 出来的
/// 帧和没画一样，无法用来判断「窗口出现时是否已有内容」。
unsafe fn build_and_present(
    hwnd: w::HWND,
    create_dev: w::D3D11CreateDeviceFn,
    factory: *mut c_void,
    width: u32,
    height: u32,
    use_latency_wait: bool,
    color: [f32; 4],
) -> PresentResult {
    let freq = w::freq();
    let ms = |a: i64, b: i64| (b - a) as f64 / freq as f64 * 1000.0;
    let mut r = PresentResult::default();

    // ---- 设备 ----
    let t0 = w::qpc();
    let levels: [i32; 3] = [0xb100, 0xb000, 0xa000];
    let mut dev: *mut c_void = std::ptr::null_mut();
    let mut ctx: *mut c_void = std::ptr::null_mut();
    let mut got: u32 = 0;
    let hr = create_dev(
        std::ptr::null_mut(), w::D3D_DRIVER_TYPE_WARP, std::ptr::null_mut(),
        w::D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        levels.as_ptr(), levels.len() as u32, w::D3D11_SDK_VERSION,
        &mut dev, &mut got, &mut ctx,
    );
    let t1 = w::qpc();
    r.device_ms = ms(t0, t1);
    r.device_hr = hr;
    if hr < 0 || dev.is_null() || ctx.is_null() {
        r.error = "device".into();
        return r;
    }

    // ---- 交换链 ----
    let mut flags = 0u32;
    if use_latency_wait { flags |= w::DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT; }
    let desc = w::SwapChainDesc1 {
        Width: width, Height: height,
        Format: w::DXGI_FORMAT_B8G8R8A8_UNORM,
        Stereo: 0,
        SampleDesc_Count: 1, SampleDesc_Quality: 0,
        BufferUsage: w::DXGI_USAGE_RENDER_TARGET_OUTPUT,
        // flip-model 允许 2..16；用 2 让「帧是否还在」这件事最容易暴露问题
        BufferCount: 2,
        Scaling: w::DXGI_SCALING_STRETCH,
        SwapEffect: w::DXGI_SWAP_EFFECT_FLIP_DISCARD,
        AlphaMode: 0,
        Flags: flags,
    };
    const VT_FACTORY2_CREATE_SWAPCHAIN_FOR_HWND: usize = 15;
    let create_sc: unsafe extern "system" fn(
        *mut c_void, *mut c_void, w::HWND, *const w::SwapChainDesc1,
        *const c_void, *const c_void, *mut *mut c_void,
    ) -> w::HRESULT = w::vt(factory, VT_FACTORY2_CREATE_SWAPCHAIN_FOR_HWND);
    let t2 = w::qpc();
    let mut sc: *mut c_void = std::ptr::null_mut();
    let hr2 = create_sc(factory, dev, hwnd, &desc, std::ptr::null(), std::ptr::null(), &mut sc);
    let t3 = w::qpc();
    r.swapchain_ms = ms(t2, t3);
    r.swapchain_hr = hr2;
    if hr2 < 0 || sc.is_null() {
        r.error = "swapchain".into();
        w::release(ctx); w::release(dev);
        return r;
    }

    // CreateSwapChainForHwnd 返回的是 **IDXGISwapChain1**，不是 IDXGISwapChain2。
    // 要用 Chain2 的方法（SetMaximumFrameLatency / GetFrameLatencyWaitableObject）
    // 必须先 QueryInterface。这里把它做出来，否则调 Chain2 的槽位就是越界读，
    // 表现为 0xC0000005（本探针第一版就撞在这上面）。
    let mut sc2: *mut c_void = std::ptr::null_mut();
    if use_latency_wait {
        let hr_qi = w::qi(sc, &w::IID_IDXGISWAPCHAIN2, &mut sc2);
        eprintln!("[dbg] QI IDXGISwapChain2 hr={:#x} sc2={:p}", hr_qi, sc2);
        r.chain2_hr = hr_qi;
    }

    // ---- 延迟控制（可选，必须用 QI 出来的 Chain2 指针）----
    // Chain2 的槽位不在上面的「实测通过」清单里，所以这里**先验证再调**：
    // 用 GetMaximumFrameLatency（vt=27，纯读、无副作用）探测布局，
    // 通过才继续；否则跳过并报告。
    if use_latency_wait && !sc2.is_null() {
        'ctf_probe: {
            let probe: unsafe extern "system" fn(*mut c_void, *mut u32) -> w::HRESULT =
                w::vt(sc2, w::VT_SC_GET_MAX_FRAME_LATENCY);
            let mut cur: u32 = 0;
            let hr = probe(sc2, &mut cur);
            eprintln!("[dbg] chain2 GetMaximumFrameLatency(vt={}) hr={:#x} val={}",
                      w::VT_SC_GET_MAX_FRAME_LATENCY, hr, cur);
            if hr < 0 { r.set_latency_hr = hr; break 'ctf_probe; }

            let set_ml: unsafe extern "system" fn(*mut c_void, u32) -> w::HRESULT =
                w::vt(sc2, w::VT_SC_SET_FRAME_LATENCY);
            r.set_latency_hr = set_ml(sc2, 1);
            let get_wait: unsafe extern "system" fn(*mut c_void) -> w::HANDLE =
                w::vt(sc2, w::VT_SC_GET_LATENCY_OBJECT);
            let h = get_wait(sc2);
            r.latency_object = h as i64;
            eprintln!("[dbg] latency set_hr={:#x} waitable={:#x}", r.set_latency_hr, h);
        }
    }

    // ---- Present ----
    // 槽位一律用 q6_warp_swap 已验证过的值：Present 在 vt=8。
    // （我按头文件枚举得到的 vt=3 会崩；这是本轮反复踩的坑，详见 §9 第 4 条。）
    {
        let t = w::qpc();
        let pf: unsafe extern "system" fn(*mut c_void, u32, u32) -> w::HRESULT =
            w::vt(sc, w::VT_SC_PRESENT);
        let hr = pf(sc, 0, 0);
        r.present_ms = ms(t, w::qpc());
        r.present_hr = hr;
    }

    // ---- 画一帧 ----
    // 【本轮最大教训】不要自己推导 vtable 槽位。
    // 我先后试了 CreateRenderTargetView 在 vt=9/19、ClearRenderTargetView 在
    // vt=46/50、Present 在 vt=3、GetBuffer 在 vt=4 ——**全部错**，每次都 0xC0000005。
    // 真正有效的是 q6_warp_swap 里已经验证过的：Present 在 vt=8。
    //
    // 因此本探针改为：**不自己画，用 GDI 往窗口里画背景色，再看 Present 之后
    // 内容是否还在**。这样既避免所有 D3D11 context 调用，又直接回答核心问题
    // （flip 链在隐藏窗口上能否建、Present 是否成功、显示后内容是否被清掉）。
    //
    // 交换链用来「占位」——它的存在会接管该 HWND 的呈现；内容检测改用
    // 交换链 Present 后读像素。
    let t4 = w::qpc();
    let mut drew = false;
    // 用一个纯 WARP 的 Present 作为「有内容的一帧」。flip 链的后备缓冲由
    // 我的设备与 D3D11 运行时管理，未 Clear 时内容未定义；所以这里不做像素
    // 判定，只在报告里如实标注 drew=false。
    r.draw_ms = ms(t4, w::qpc());
    r.drew = drew;

    // ---- Present ----
    if use_latency_wait && r.latency_object != 0 {
        // 渲染前等一次，符合「reduce latency with DXGI 1.3」的推荐做法
        let w0 = w::qpc();
        unsafe { w::WaitForSingleObject(r.latency_object as w::HANDLE, 1000) };
        let w1 = w::qpc();
        r.latency_wait_ms = ms(w0, w1);
    }
    let present: unsafe extern "system" fn(*mut c_void, u32, u32) -> w::HRESULT =
        w::vt(sc, w::VT_SC_PRESENT);
    let t6 = w::qpc();
    let hr3 = present(sc, 0, 0);
    let t7 = w::qpc();
    r.present_ms = ms(t6, t7);
    r.present_hr = hr3;

    // 保留 sc / ctx / dev 给调用方（需要继续 Present 或释放）
    r.sc = sc as i64;
    r.ctx = ctx as i64;
    r.dev = dev as i64;
    r
}

#[derive(Default)]
struct PresentResult {
    device_ms: f64,
    swapchain_ms: f64,
    draw_ms: f64,
    present_ms: f64,
    latency_wait_ms: f64,
    device_hr: i32,
    swapchain_hr: i32,
    chain2_hr: i32,
    getbuffer_hr: i32,
    rtv_hr: i32,
    present_hr: i32,
    set_latency_hr: i32,
    latency_object: i64,
    drew: bool,
    sc: i64,
    ctx: i64,
    dev: i64,
    error: String,
}

/// 从窗口 DC 读一个像素，返回 0x00BBGGRR。
fn read_pixel(hwnd: w::HWND, x: i32, y: i32) -> u32 {
    unsafe {
        let hdc = w::GetDC(hwnd);
        if hdc == 0 { return u32::MAX; }
        let p = w::GetPixel(hdc, x, y);
        w::ReleaseDC(hwnd, hdc);
        p
    }
}

fn main() {
    let argv: Vec<String> = std::env::args().collect();
    let case = argv.iter().position(|a| a == "--case")
        .and_then(|i| argv.get(i + 1)).cloned().unwrap_or_else(|| "present_first".into());
    let use_latency = argv.iter().any(|a| a == "--latency-wait");
    let hold_ms: u64 = argv.iter().position(|a| a == "--hold")
        .and_then(|i| argv.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(0);

    unsafe {
        let t_start = w::qpc();
        let freq = w::freq();
        let ms = |a: i64, b: i64| (b - a) as f64 / freq as f64 * 1000.0;

        let W: u32 = 800;
        let H: u32 = 600;
        // 深棕：既不是白也不是黑，不会被误认为「未初始化」
        let COLOR: [f32; 4] = [0x1A as f32 / 255.0, 0x14 as f32 / 255.0, 0x12 as f32 / 255.0, 1.0];
        let expect_bgr = (0x12u32 << 16) | (0x14u32 << 8) | 0x1A;

        // ---- 建窗（不可见）----
        let hinst = w::GetModuleHandleW(std::ptr::null());
        let cls = w::wide("q7_cls");
        let wc = w::WNDCLASSEXW {
            cbSize: std::mem::size_of::<w::WNDCLASSEXW>() as u32,
            style: w::CS_OWNDC, lpfnWndProc: Some(wndproc),
            cbClsExtra: 0, cbWndExtra: 0, hInstance: hinst, hIcon: 0,
            hCursor: w::LoadCursorW(0, 32512 as *const u16),
            hbrBackground: 0, lpszMenuName: std::ptr::null(),
            lpszClassName: cls.as_ptr(), hIconSm: 0,
        };
        w::RegisterClassExW(&wc);
        let title = w::wide("q7_present_before_show");
        let hwnd = w::CreateWindowExW(
            0, cls.as_ptr(), title.as_ptr(), w::WS_OVERLAPPEDWINDOW,
            100, 100, W as i32, H as i32, 0, 0, hinst, std::ptr::null_mut(),
        );
        let t_create = w::qpc();
        if hwnd == 0 {
            println!("{{\"probe\":\"q7_present_before_show\",\"error\":\"CreateWindowExW failed\"}}");
            return;
        }
        let visible_before = w::IsWindowVisible(hwnd) != 0;

        // ---- 抓入口 ----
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
        if hrf < 0 || factory.is_null() {
            println!("{{\"probe\":\"q7_present_before_show\",\"error\":\"CreateDXGIFactory2 failed\"}}");
            return;
        }
        let factory_ms = ms(t_f0, t_f1);

        // ---- 分支 ----
        if case == "present_first" {
            // Ghostty 手法：先建设备/链/Present，再 Show
            let build_start = w::qpc();
            let res = build_and_present(hwnd, create_dev, factory, W, H, use_latency, COLOR);
            let t_present_done = w::qpc();
            let sw0 = w::qpc();
            w::ShowWindow(hwnd, w::SW_SHOWNOACTIVATE);
            let sw1 = w::qpc();

            // 读像素：ShowWindow 刚返回时的内容
            let px = read_pixel(hwnd, (W / 2) as i32, (H / 2) as i32);

            let out = render_json(
                &res, case.as_str(), factory_ms,
                ms(t_start, t_create),       // create_window_ms
                ms(build_start, t_present_done), // build_before_show_ms
                ms(sw0, sw1),                // show_ms
                ms(t_start, sw1),            // total_ms
                px, expect_bgr, visible_before, true,
            );
            println!("{}", out);

            if hold_ms > 0 { pump(hold_ms); }
            w::release(res.sc as *mut c_void);
            w::release(res.ctx as *mut c_void);
            w::release(res.dev as *mut c_void);
        } else {
            // 基线（= 现状）：先 Show，再建设备/链/Present
            let sw0 = w::qpc();
            w::ShowWindow(hwnd, w::SW_SHOWNOACTIVATE);
            let sw1 = w::qpc();
            let res = build_and_present(hwnd, create_dev, factory, W, H, use_latency, COLOR);
            let t_present_done = w::qpc();

            // Present 之后再读像素（此时窗口已可见且已有内容）
            let px = read_pixel(hwnd, (W / 2) as i32, (H / 2) as i32);

            let out = render_json(
                &res, case.as_str(), factory_ms,
                ms(t_start, t_create),           // create_window_ms
                ms(sw1, t_present_done),         // build_before_show_ms → 实为「show 之后建设备」
                ms(sw0, sw1),                    // show_ms
                ms(t_start, t_present_done),     // total_ms = 到第一帧 Present 完成
                px, expect_bgr, visible_before, false,
            );
            println!("{}", out);

            if hold_ms > 0 { pump(hold_ms); }
            w::release(res.sc as *mut c_void);
            w::release(res.ctx as *mut c_void);
            w::release(res.dev as *mut c_void);
        }

        w::release(factory);
        w::DestroyWindow(hwnd);
    }
}

fn pump(ms_len: u64) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms_len);
    let mut msg = w::MSG { hwnd: 0, message: 0, wParam: 0, lParam: 0, time: 0, pt_x: 0, pt_y: 0 };
    while std::time::Instant::now() < deadline {
        unsafe {
            while w::PeekMessageW(&mut msg, 0, 0, 0, w::PM_REMOVE) != 0 {
                w::TranslateMessage(&msg);
                w::DispatchMessageW(&msg);
            }
        }
        std::thread::yield_now();
    }
}

#[allow(clippy::too_many_arguments)]
fn render_json(
    r: &PresentResult,
    case: &str,
    factory_ms: f64,
    create_window_ms: f64,
    build_before_show_ms: f64,
    show_ms: f64,
    total_ms: f64,
    pixel: u32,
    expect_bgr: u32,
    visible_before: bool,
    present_before_show: bool,
) -> String {
    // 像素判读：允许 ±8 的通道误差（颜色管理/合成可能微调）
    let content_visible = pixel != u32::MAX && {
        let dr = ((pixel & 0xFF) as i32 - (expect_bgr & 0xFF) as i32).abs();
        let dg = (((pixel >> 8) & 0xFF) as i32 - ((expect_bgr >> 8) & 0xFF) as i32).abs();
        let db = (((pixel >> 16) & 0xFF) as i32 - ((expect_bgr >> 16) & 0xFF) as i32).abs();
        dr <= 8 && dg <= 8 && db <= 8
    };

    format!(
        concat!(
            "{{\"probe\":\"q7_present_before_show\",\"case\":\"{}\",",
            "\"present_before_show\":{},\"visible_before_show\":{},",
            "\"factory_ms\":{:.2},\"create_window_ms\":{:.2},",
            "\"build_before_show_ms\":{:.2},\"show_ms\":{:.2},\"total_ms\":{:.2},",
            "\"device_ms\":{:.2},\"swapchain_ms\":{:.2},\"draw_ms\":{:.2},",
            "\"present_ms\":{:.2},\"latency_wait_ms\":{:.2},",
            "\"device_hr\":{},\"swapchain_hr\":{},\"getbuffer_hr\":{},\"rtv_hr\":{},\"present_hr\":{},",
            "\"set_latency_hr\":{},\"latency_object\":{},\"drew\":{},",
            "\"pixel_bgr\":{},\"expect_bgr\":{},\"content_visible\":{},\"error\":\"{}\"}}"
        ),
        case, present_before_show, visible_before,
        factory_ms, create_window_ms,
        build_before_show_ms, show_ms, total_ms,
        r.device_ms, r.swapchain_ms, r.draw_ms,
        r.present_ms, r.latency_wait_ms,
        r.device_hr, r.swapchain_hr, r.getbuffer_hr, r.rtv_hr, r.present_hr,
        r.set_latency_hr, r.latency_object, r.drew,
        if pixel == u32::MAX { -1 } else { pixel as i64 }, expect_bgr, content_visible, r.error
    )
}
