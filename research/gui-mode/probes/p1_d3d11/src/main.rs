//! p1_d3d11 — 自建 Shell 的「启动 → 首帧」成本分解探针。
//!
//! 它回答的问题只有一个：**在 Windows 上，最小可用的 winit + D3D11 Shell，
//! 从 main 入口到首帧 Present 要花多少毫秒，钱花在哪一段。**
//!
//! 设计取舍（都是为了不污染测量）：
//!   - 不做任何字体、语法、文件的初始化。首帧只是一个纯色矩形。
//!   - 窗口先 `with_visible(false)` 创建，Present 之后再 `set_visible(true)`，
//!     这样「首帧提交」这一时刻不会被窗口可见性抖动掩盖。
//!   - 每个阶段用 QueryPerformanceCounter 打点，输出一行 JSON。
//!   - 事件循环用 `ControlFlow::Poll` 且首帧后请求退出：测的是首次启动，不是稳态。
//!
//! 用法：
//!   p1_d3d11              # 跑一次，打印 JSON 后退出
//!   p1_d3d11 --hold 800   # Present 之后保持 800 ms 再退出（便于人眼确认画面）

use std::ffi::c_void;

use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11RenderTargetView,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISwapChain1, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;

use winit::application::ApplicationHandler;
use winit::raw_window_handle::HasWindowHandle;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};

// ---------------------------------------------------------------------------
// 打点：每个阶段一行 (名字, 相对 main 入口的 100ns)
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod clock {
    #[link(name = "kernel32")]
    extern "system" {
        pub fn GetSystemTimePreciseAsFileTime(lpfiletime: *mut u64);
        pub fn QueryPerformanceCounter(lpcounter: *mut i64) -> i32;
        pub fn QueryPerformanceFrequency(lpfrequency: *mut i64) -> i32;
    }

    pub const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;

    #[inline]
    pub fn now_100ns() -> u64 {
        let mut ft: u64 = 0;
        // SAFETY: 有效栈指针，API 只写 8 字节。
        unsafe { GetSystemTimePreciseAsFileTime(&mut ft) };
        ft
    }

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

    pub fn to_unix_100ns(ft: u64) -> u64 {
        ft.wrapping_sub(EPOCH_DIFF_100NS)
    }
}

#[derive(Default)]
struct Marks {
    t_main: i64,
    t_event_loop: i64,
    t_resumed: i64,
    t_window: i64,
    t_device: i64,
    t_swapchain: i64,
    t_first_present: i64,
    t_visible: i64,
    freq: i64,
    commit_unix_100ns: u64,
}

impl Marks {
    fn ms(&self, a: i64, b: i64) -> f64 {
        if self.freq == 0 {
            return 0.0;
        }
        (b - a) as f64 / self.freq as f64 * 1000.0
    }
}

// ---------------------------------------------------------------------------
// D3D11 最小渲染器
// ---------------------------------------------------------------------------

struct Gfx {
    _device: ID3D11Device,
    context: ID3D11DeviceContext,
    swap_chain: IDXGISwapChain1,
    rtv: Option<ID3D11RenderTargetView>,
}

impl Gfx {
    /// 创建设备 + 交换链（flip-model，这是 Windows 10 1803+ 才允许在 Win32 窗口上用的高刷新模型）。
    fn new(hwnd: HWND, width: u32, height: u32, m: &mut Marks) -> windows::core::Result<Self> {
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        // SAFETY: 参数与 COM 出参均由本函数拥有其生命周期。
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
        }
        let device = device.expect("D3D11CreateDevice 未返回设备");
        let context = context.expect("D3D11CreateDevice 未返回上下文");
        m.t_device = clock::qpc();

        let dxgi_device: IDXGIDevice = device.cast()?;
        // SAFETY: GetAdapter/GetParent 只是 COM 查询，返回的接口由 Windows 管理生命周期。
        // 保留适配器引用只是为了让工厂的父对象在此期间有效，语义上更清楚。
        #[allow(unused_variables)]
        let (adapter, factory): (windows::Win32::Graphics::Dxgi::IDXGIAdapter, IDXGIFactory2) = unsafe {
            let a = dxgi_device.GetAdapter()?;
            let f: IDXGIFactory2 = a.GetParent()?;
            (a, f)
        };
        // 适配器引用仅用于保持父对象存活；这里显式丢弃以避免未使用告警。\n    drop(adapter);

        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: width,
            Height: height,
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
        // SAFETY: hwnd 有效（由 winit 创建并持有）；desc 为栈上值。
        let swap_chain = unsafe { factory.CreateSwapChainForHwnd(&device, hwnd, &desc, None, None)? };
        m.t_swapchain = clock::qpc();

        let mut gfx = Gfx { _device: device, context, swap_chain, rtv: None };
        gfx.create_rtv()?;
        Ok(gfx)
    }

    fn create_rtv(&mut self) -> windows::core::Result<()> {
        // SAFETY: 交换链已创建；出参由我们持有。
        unsafe {
            let buffer = self.swap_chain.GetBuffer::<windows::Win32::Graphics::Direct3D11::ID3D11Texture2D>(0)?;
            let mut rtv: Option<ID3D11RenderTargetView> = None;
            self._device.CreateRenderTargetView(&buffer, None, Some(&mut rtv))?;
            self.rtv = rtv;
        }
        Ok(())
    }

    /// 清屏 + Present。这里就是「首帧提交」。
    fn present_clear(&mut self, r: f32, g: f32, b: f32) -> windows::core::Result<()> {
        // SAFETY: rtv 在 create_rtv 中建立；context 绑定在其设备上。
        unsafe {
            let rtv = self.rtv.as_ref().expect("render target 未初始化");
            self.context.ClearRenderTargetView(rtv, &[r, g, b, 1.0]);
            self.swap_chain.Present(0, Default::default()).ok()?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// winit 应用
// ---------------------------------------------------------------------------

struct App {
    marks: Marks,
    window: Option<Window>,
    gfx: Option<Gfx>,
    hold_ms: u64,
    t_hold_start: i64,
    done: bool,
    // 为了测量「窗口创建到真正可见」这段，记下最初的时刻
    t_show: i64,
}

impl App {
    fn emit(&self, internal_ms: f64) {
        let m = &self.marks;
        println!(
            concat!(
                "{{\"probe\":\"p1_d3d11\",",
                "\"commit_unix_100ns\":{},",
                "\"total_ms\":{:.3},",
                "\"event_loop_ms\":{:.3},",
                "\"resumed_ms\":{:.3},",
                "\"window_create_ms\":{:.3},",
                "\"device_create_ms\":{:.3},",
                "\"swapchain_create_ms\":{:.3},",
                "\"first_present_ms\":{:.3},",
                "\"show_ms\":{:.3},",
                "\"internal_ms\":{:.3}}}"
            ),
            m.commit_unix_100ns,
            internal_ms,
            m.ms(m.t_main, m.t_event_loop),
            m.ms(m.t_event_loop, m.t_resumed),
            m.ms(m.t_resumed, m.t_window),
            m.ms(m.t_window, m.t_device),
            m.ms(m.t_device, m.t_swapchain),
            m.ms(m.t_swapchain, m.t_first_present),
            m.ms(m.t_first_present, m.t_visible),
            m.ms(m.t_main, m.t_first_present),
        );
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.marks.t_resumed = clock::qpc();

        let attrs = Window::default_attributes()
            .with_title("p1_d3d11")
            .with_inner_size(winit::dpi::PhysicalSize::new(1280u32, 800u32))
            // 先不可见：让我们把「建窗」与「首帧呈现」两件事分开计时。
            .with_visible(false);
        let window = match event_loop.create_window(attrs) {
            Ok(w) => w,
            Err(e) => {
                eprintln!("create_window 失败: {e}");
                event_loop.exit();
                return;
            }
        };
        self.marks.t_window = clock::qpc();

        let size = window.inner_size();
        let raw = window.window_handle().ok().map(|h| h.as_raw());
        let hwnd = match raw {
            Some(winit::raw_window_handle::RawWindowHandle::Win32(h)) => HWND(h.hwnd.get() as *mut c_void),
            _ => {
                eprintln!("无法取得 Win32 HWND");
                event_loop.exit();
                return;
            }
        };

        match Gfx::new(hwnd, size.width.max(1), size.height.max(1), &mut self.marks) {
            Ok(g) => self.gfx = Some(g),
            Err(e) => {
                eprintln!("D3D11 初始化失败: {e:?}");
                event_loop.exit();
                return;
            }
        }

        // ---- 首帧：清屏 + Present ----------------------------------------
        if let Some(g) = self.gfx.as_mut() {
            let _ = g.present_clear(0.07, 0.08, 0.10);
        }
        self.marks.t_first_present = clock::qpc();
        self.marks.commit_unix_100ns = clock::to_unix_100ns(clock::now_100ns());

        // ---- 呈现之后再让窗口可见 ----------------------------------------
        window.set_visible(true);
        self.marks.t_visible = clock::qpc();
        self.t_show = clock::qpc();

        self.window = Some(window);

        // 先把结果吐出来：后续若是保持窗口，也不影响已测得的数
        let internal = self.marks.ms(self.marks.t_main, self.marks.t_first_present);
        self.emit(internal);
        self.done = true;

        if self.hold_ms == 0 {
            event_loop.exit();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(g) = self.gfx.as_mut() {
                    let _ = g.create_rtv();
                    // SAFETY: 交换链处于可用状态；尺寸来自 winit。
                    unsafe {
                        let _ = g.swap_chain.ResizeBuffers(
                            0,
                            size.width.max(1),
                            size.height.max(1),
                            DXGI_FORMAT_B8G8R8A8_UNORM,
                            Default::default(),
                        );
                    }
                    let _ = g.create_rtv();
                }
            }
            WindowEvent::RedrawRequested => {
                if let Some(g) = self.gfx.as_mut() {
                    let _ = g.present_clear(0.07, 0.08, 0.10);
                }
                if self.done && self.hold_ms > 0 {
                    let elapsed = self.marks.ms(self.t_hold_start, clock::qpc());
                    if elapsed >= self.hold_ms as f64 {
                        event_loop.exit();
                    }
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.hold_ms > 0 {
            // 保持期间按 60Hz 节流，不空转烧 CPU
            event_loop.set_control_flow(ControlFlow::WaitUntil(
                std::time::Instant::now() + std::time::Duration::from_millis(16),
            ));
        }
    }
}

fn main() {
    let mut marks = Marks::default();
    marks.freq = clock::qpc_freq();

    let argv: Vec<String> = std::env::args().collect();
    let hold_ms = argv
        .iter()
        .position(|a| a == "--hold")
        .and_then(|i| argv.get(i + 1))
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);

    // 提前把 GetModuleHandleW 拉进来，避免第一帧时首次调用 dll 的延迟落在关键路径上
    // （真实产品应该也这么做：任何首次加载都放到首帧之后）。
    // SAFETY: 查询当前模块句柄，不传名字。
    let _ = unsafe { GetModuleHandleW(PCWSTR::null()) };

    marks.t_main = clock::qpc();
    let event_loop = match EventLoop::new() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("EventLoop::new 失败: {e}");
            return;
        }
    };
    marks.t_event_loop = clock::qpc();

    let mut app = App {
        marks,
        window: None,
        gfx: None,
        hold_ms,
        t_hold_start: 0,
        done: false,
        t_show: 0,
    };
    event_loop.set_control_flow(ControlFlow::Poll);
    if let Err(e) = event_loop.run_app(&mut app) {
        eprintln!("run_app 失败: {e}");
    }
    app.t_hold_start = clock::qpc();
}




