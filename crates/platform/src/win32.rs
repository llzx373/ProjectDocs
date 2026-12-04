//! 原生 Win32 最小封装：DPI 感知 / 窗口类 / 建窗 / 显示 / 窗口过程 / 消息循环 / 诊断。
//!
//! # 这一层为什么这么薄
//!
//! 「显示一个窗口」的耗时由 `CreateWindowExW` + `ShowWindow` + DWM 合成决定，与 Rust 侧
//! 结构无关（`research/gui-mode/Q-INVESTIGATION.md` §2）。所以本层的原则只有两条：
//!
//! 1. **不枚举、不探测**（SPEC §7.1）：不枚举字体、不枚举显示器、不读注册表主题，
//!    窗口尺寸与位置使用下面的固定物理像素常量。
//! 2. **每一步都可被 shell 打点**：R2 的核心产出是「启动顺序」，所以顺序由
//!    `crates/shell/src/app.rs` 掌握，本层只提供**可单独调用、不隐式串联**的步骤。
//!
//! # 窗口过程与窗口的绑定
//!
//! [`WindowClass::register`] 只接受一个 `unsafe extern "system"` 的裸函数指针 ——
//! 这既是 Win32 的契约，也决定了「窗口过程不能捕获环境」。所以 R2 的做法是：
//! 窗口过程本身只做**无状态分派**，绘制所需的状态（文件名、档位、T1 数字）由 shell
//! 通过 [`set_window_proc`] 换上一个**携带数据的分派器**，绘制细节则留在 shell 的
//! `view::draw_frame` 里。这样 R3 改渲染时不需要碰本文件。

use projectdocs_core::CoreError;
use windows::core::HSTRING;
use windows::Win32::Foundation::{GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, UpdateWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::SystemInformation::{GetVersionExW, OSVERSIONINFOW};
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetWindowLongPtrW, GetWindowPlacement, IsZoomed, KillTimer, LoadCursorW, PostQuitMessage,
    RegisterClassW, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
    GWLP_WNDPROC, GWL_STYLE, IDC_ARROW, MSG, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_SHOW, SW_SHOWMAXIMIZED, SW_SHOWNOACTIVATE,
    SW_RESTORE, WINDOWPLACEMENT, WINDOW_EX_STYLE, WINDOW_STYLE, WM_QUIT, WNDCLASSW, WS_MAXIMIZEBOX,
    WS_MINIMIZEBOX, WS_OVERLAPPEDWINDOW, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
};

/// Win32 调用失败。
///
/// 只带函数名与 `GetLastError` 的原始码。不把它塞进 [`CoreError`] 的变体，
/// 是为了让 platform 层不反向依赖 core 的错误分类演进：两者通过 [`From`] 桥接。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Win32Error {
    /// 出错的 Win32 函数名，便于日志直接定位。
    pub func: &'static str,
    /// `GetLastError()` 的原始值。
    pub code: u32,
}

impl core::fmt::Display for Win32Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{} 失败（Win32 错误码 {}）", self.func, self.code)
    }
}

impl std::error::Error for Win32Error {}

impl Win32Error {
    /// 读取 `GetLastError()` 并记录是哪个函数失败的。
    ///
    /// 与 [`last_error`] 同一个实现，只是公开出来：`fileio` 模块（保存路径）需要在
    /// 两次替换尝试都失败时**同时**留下两个错误码，而它不在本模块里。
    pub fn from_last_error(func: &'static str) -> Self {
        last_error(func)
    }
}

impl From<Win32Error> for CoreError {
    fn from(e: Win32Error) -> Self {
        CoreError::unsupported(e.func)
    }
}

/// 读取并清零 `GetLastError`。
///
/// Win32 的 `BOOL` 返回 0 时错误码才有效；有些 API 成功时也会留下陈旧错误码，
/// 所以只在判定失败后调用本函数。
#[inline]
fn last_error(func: &'static str) -> Win32Error {
    // SAFETY: GetLastError 无参数、无副作用，任何线程任何时刻都可调用。
    unsafe {
        Win32Error {
            func,
            code: GetLastError().0,
        }
    }
}

/// 当前进程是否**能够**启用 per-monitor-v2 DPI 感知。
///
/// 判定分两步，都不做实际设置：
///
/// 1. `user32.dll` 里存在 `SetProcessDpiAwarenessContext`（Windows 10 1703+ 才有）。
/// 2. 系统版本 ≥ 10.0。DPI 上下文 API 在 Windows 8.1 上不存在，在更老的系统上
///    `GetVersionExW` 会返回兼容层伪装值，因此两个条件都要看。
pub fn hi_dpi_awareness_available() -> bool {
    let has_api = {
        // SAFETY: LoadLibraryW 只增加模块引用计数；返回的 HMODULE 仅用于查符号。
        let user32 = unsafe { LoadLibraryW(windows::core::w!("user32.dll")) };
        match user32 {
            Ok(module) => {
                // SAFETY: 模块已加载，符号名为以 NUL 结尾的静态字面量。
                let proc = unsafe {
                    GetProcAddress(module, windows::core::s!("SetProcessDpiAwarenessContext"))
                };
                proc.is_some()
            }
            Err(_) => false,
        }
    };

    if !has_api {
        return false;
    }

    // SAFETY: OSVERSIONINFOW 是 POD；按文档 `dwOSVersionInfoSize` 必须是结构体大小。
    let info = unsafe {
        let mut info = OSVERSIONINFOW {
            dwOSVersionInfoSize: core::mem::size_of::<OSVERSIONINFOW>() as u32,
            ..Default::default()
        };
        if GetVersionExW(&mut info).is_err() {
            return false;
        }
        info
    };
    info.dwMajorVersion >= 10
}

/// 启用 per-monitor-v2 DPI 感知。
///
/// 建窗前的第一步（必须在创建任何窗口之前调用，且全进程只能生效一次）。
/// 失败原因通常只有两种：已经设过、或系统太老；前者不算错误，因此返回 `bool` 而非 `Result`。
///
/// 对应 **SPEC §7.1**（把系统状态从启动路径上摘掉）：设一次上下文之后，后续所有
/// 尺寸/字体度量都按真实 DPI 算，不需要再为 DPI 变化重建窗口。
pub fn enable_per_monitor_v2() -> bool {
    // SAFETY: 传入的常量句柄由 windows crate 定义，函数无额外前置条件。
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_ok() }
}

/// 一个已注册的窗口类。
///
/// 持有注册时用的类名，`Drop` 时不做注销 —— `UnregisterClassW` 在进程退出时是多余的，
/// 而且一旦还有窗口存在就会失败，徒增噪音。
pub struct WindowClass {
    name: HSTRING,
    atom: u16,
}

impl WindowClass {
    /// 注册窗口类。`wnd_proc` 是消息处理函数。
    ///
    /// 字段取值逐条都有理由：
    ///
    /// - `hbrBackground` 留空：背景由 [`repaint_now`] 里的 `FillRect` 全权负责。
    ///   若让系统画背景刷，`WM_ERASEBKGND` 会和我们的首帧抢一次全屏填充。
    /// - `CS_HREDRAW | CS_VREDRAW` **不设**：设了会让每次改大小都整窗失效；
    ///   R3 用脏矩形，只需要 `WM_SIZE` 自己决定重画多少。
    /// - 光标设成 `IDC_ARROW`：这是唯一一个「不设就连鼠标指针都没有」的字段，
    ///   且 `LoadCursorW(IDC_ARROW)` 是取系统预置资源，不算枚举（SPEC §7.1）。
    pub fn register(name: &str, wnd_proc: WndProc) -> Result<Self, Win32Error> {
        let name = HSTRING::from(name);
        // SAFETY: LoadCursorW 取的是系统预置光标（序号 32512），不涉及任何枚举。
        let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default();
        let class = WNDCLASSW {
            style: Default::default(),
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance(),
            hIcon: Default::default(),
            hCursor: cursor,
            hbrBackground: Default::default(),
            lpszMenuName: Default::default(),
            lpszClassName: windows::core::PCWSTR(name.as_ptr()),
        };

        // SAFETY: class 在调用期间有效；其内部指针指向 name 的缓冲区，name 活到函数结束。
        let atom = unsafe { RegisterClassW(&class) };
        if atom == 0 {
            return Err(last_error("RegisterClassW"));
        }
        Ok(Self { name, atom })
    }

    /// 类名（已注册的原始 `HSTRING`）。
    pub fn name(&self) -> &HSTRING {
        &self.name
    }

    /// `RegisterClassW` 返回的类原子；自测「类确实注册成功」时有用。
    pub fn atom(&self) -> u16 {
        self.atom
    }
}

/// 窗口过程签名别名，避免在 [`WindowClass::register`] 处重复写长类型。
pub type WndProc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

/// 最简窗口过程：除退出消息外全部交给 `DefWindowProcW`。
///
/// 用途是「有一个不崩的默认实现」：单测直接用它注册类，不必为测 `RegisterClassW`
/// 额外写一个函数。
///
/// # Safety
///
/// 必须由系统作为窗口过程回调调用（即已通过 `RegisterClassW` 与某个窗口类绑定），
/// 这样 `hwnd`/`msg`/`wparam`/`lparam` 才满足 `DefWindowProcW` 的前置条件。
/// 用 `HWND::default()` 加任意无害消息号直接调用也是安全的。
pub unsafe extern "system" fn default_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: 调用者保证这是本线程创建窗口的消息，参数由系统按消息类型提供。
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// 把窗口过程换成 `proc`，返回原先的过程。
///
/// 存在的理由是「窗口过程拿不到外部状态」：`RegisterClassW` 只收裸函数指针。
/// shell 先用默认过程注册类，拿到 `HWND` 后立刻换上一个携带 `AppState` 的分派器 ——
/// 这一步发生在 `CreateWindowExW` 之后、`ShowWindow` 之前，窗口还不可见，
/// 所以不存在「消息打到旧过程」的竞态（建窗期间的消息走的是 `DefWindowProcW`，
/// 它本来就不需要我们的状态）。
///
/// # Safety
///
/// `proc` 必须是一个签名与 [`WndProc`] 相同、且对**任何**消息都安全的函数。
pub unsafe fn set_window_proc(hwnd: HWND, proc: WndProc) -> WndProc {
    // SAFETY: 由调用方保证 hwnd 有效、proc 是合法的窗口过程。
    let previous = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, proc as usize as isize) };
    // 返回值是旧的过程地址（isize）；`0` 表示出错，但那只会发生在句柄无效时，
    // 调用方已经把这种情况挡在 `create_main_window` 之前。这里不 panic，退回默认过程。
    if previous == 0 {
        default_wnd_proc
    } else {
        // SAFETY: 旧值来自 SetWindowLongPtrW，类型就是窗口过程指针。
        unsafe { core::mem::transmute::<isize, WndProc>(previous) }
    }
}

/// 消息循环。
///
/// 首帧之后才进来；`GetMessageW` 在无消息时阻塞，所以循环本身不耗 CPU
/// （这也是 `WM_PAINT` 必须真的 `BeginPaint/EndPaint` 的原因：不 `EndPaint`，
/// 失效区域永远不消失，窗口会一直收到 `WM_PAINT` 而变成忙刷）。
pub struct MessageLoop;

/// 一个一次性/周期性定时器句柄（`Drop` 时 `KillTimer`）。
///
/// R4 的用途：索引在后台跑的那 100–300 ms 里，每 [`INDEX_POLL_MS`] 让主线程醒一次
/// 去取结果。索引完成后立刻 `Drop` —— 所以「空闲时不烧 CPU」在这里是**可证明**的：
/// 定时器只在 `Building` 状态下存在。
pub struct Timer {
    hwnd: HWND,
    id: usize,
}

impl Timer {
    /// 每 `interval_ms` 向 `hwnd` 投递一次 `WM_TIMER`。
    pub fn every(hwnd: HWND, id: usize, interval_ms: u32) -> Option<Self> {
        // SAFETY: hwnd 是本线程的窗口；回调传 None 表示「用 WM_TIMER 消息，
        // 不用回调函数」——那是 Win32 的标准约定。
        let ok = unsafe { SetTimer(Some(hwnd), id, interval_ms.max(1), None) };
        (ok != 0).then_some(Self { hwnd, id })
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        // SAFETY: 句柄与本结构一一对应，只在这里杀一次。
        unsafe {
            let _ = KillTimer(Some(self.hwnd), self.id);
        }
    }
}

impl MessageLoop {
    /// 跑标准消息循环，直到 `WM_QUIT`。
    ///
    /// 返回 `WM_QUIT` 的 `wParam`，即进程退出码。
    pub fn run() -> i32 {
        Self::run_with_pump(|_| {})
    }

    /// 带**输入法过滤**的消息循环（TSF 用）。
    ///
    /// `should_dispatch` 在 `TranslateMessage` **之前**被问一次：返回 `false` 表示
    /// 「这条消息已经被别人处理掉了，不要翻译也不要派发」。
    ///
    /// # 为什么这个钩子必须在这里（而不是在窗口过程里）
    ///
    /// TSF 输入法判定「这个按键归我」之后，`WM_KEYDOWN` 就不能再进
    /// `TranslateMessage` —— 否则它会翻出一个 `WM_CHAR`，用户敲的拼音字母会同时
    /// 进文档（而输入法那边的合成串也在长）。窗口过程拿到消息时 `TranslateMessage`
    /// 早就跑过了，所以过滤点只能在这条循环里。
    ///
    /// 被吞掉的消息**仍然**会走 `on_msg`：那是「每处理一条消息之后」的空闲检查点
    /// （心跳、后台结果回填），它与「这条消息要不要派发」是两件事。
    pub fn run_with_pump_filter<F, G>(mut on_msg: F, mut should_dispatch: G) -> i32
    where
        F: FnMut(&MSG),
        G: FnMut(&MSG) -> bool,
    {
        let mut msg = MSG::default();
        loop {
            // SAFETY: msg 由本函数拥有；无窗口时 GetMessageW 也可以阻塞等待线程消息。
            let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) };
            if ret.0 == 0 || ret.0 == -1 {
                // 0 = WM_QUIT，-1 = 出错；两者都结束循环。
                break;
            }
            if msg.message == WM_QUIT {
                break;
            }
            if should_dispatch(&msg) {
                // SAFETY: msg 已由 GetMessageW 填充。
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            on_msg(&msg);
        }
        msg.wParam.0 as i32
    }

    /// 带**空闲检查点**的消息循环（R4）。
    ///
    /// `on_msg` 在每处理完一条消息之后被调用一次 —— 它就是「找到一个可以干点杂事、
    /// 但绝不能阻塞的时机」。R4 用它检查后台索引是否完成，然后回填状态栏。
    ///
    /// # 为什么是「每条消息之后」而不是「定时器」或「另一个线程 PostMessage」
    ///
    /// - **定时器**（`SetTimer`）会在空闲的编辑器里每 16–100 ms 醒一次，白烧 CPU；
    /// - **后台线程 `PostMessage`** 要传一个裸 `HWND` 给工作线程，而窗口可能在你
    ///   投递的瞬间被销毁 —— 那是一次经典的 use-after-free；
    /// - **每条消息之后检查**只在「用户/系统已经在动」的时候花一次原子读（几纳秒），
    ///   完全空闲时一次都不花。索引在 300 ms 内就建完，而这段时间必然有消息
    ///   （`WM_PAINT`、鼠标、输入法、甚至系统的 IME 状态通知）。
    ///
    /// 万一真的一条消息都没有，窗口在空闲时也就没有「需要看到行数」的紧迫性 ——
    /// 用户一碰鼠标，状态栏就更新了。
    pub fn run_with_pump<F>(mut on_msg: F) -> i32
    where
        F: FnMut(&MSG),
    {
        let mut msg = MSG::default();
        loop {
            // SAFETY: msg 由本函数拥有；无窗口时 GetMessageW 也可以阻塞等待线程消息。
            let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) };
            if ret.0 == 0 || ret.0 == -1 {
                // 0 = WM_QUIT，-1 = 出错；两者都结束循环。
                break;
            }
            if msg.message == WM_QUIT {
                break;
            }
            // SAFETY: msg 已由 GetMessageW 填充。
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            on_msg(&msg);
        }
        msg.wParam.0 as i32
    }
}

/// 窗口的「外观配方」（阶段六批次 0 探针选定的那一套）。
///
/// # 为什么这是一个枚举而不是三个布尔
///
/// `classic` 用 `WS_OVERLAPPEDWINDOW`；`modern` 去掉 caption，保留 thick frame
/// 以使用系统缩放与 DWM 阴影，由窗口过程自绘 chrome。
/// 用一个枚举，编译器会逼着每个 `match` 回答「这个形态怎么办」——
/// 与 `tabbar::TopChannel` 那张表同一条纪律。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowStyle {
    /// 系统标题栏（今天的行为，`--chrome=classic`）。
    Classic,
    /// 自绘标题栏（`--chrome=modern`）。**配方见 `chrome` 模块与阶段六批次 0 成果**。
    Modern,
}

impl WindowStyle {
    /// 这个形态下 `CreateWindowExW` 用的样式位。
    ///
    /// # `modern` 为什么保留 `WS_THICKFRAME`
    ///
    /// 它提供系统原生缩放与 DWM 阴影。由它产生的玻璃边框不能靠删除样式解决，
    /// 而由 shell 的 `DwmExtendFrameIntoClientArea` 与 `WM_NCPAINT` 分支处理。
    pub fn style_bits(self) -> u32 {
        match self {
            WindowStyle::Classic => WS_OVERLAPPEDWINDOW.0,
            WindowStyle::Modern => {
                WS_POPUP.0 | WS_THICKFRAME.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0
            }
        }
    }

    /// 显示时是否需要 `SWP_FRAMECHANGED`；默认与显示合并，诊断路径可分开执行。
    ///
    /// # 这是阶段六批次 0 抓到的最重要一条
    ///
    /// `WM_NCCALCSIZE` 已经正确返回 0（客户区 = 整窗），但 `ShowWindow` 之后系统
    /// 可能又按建窗样式重算一次 NC 区，把客户区覆盖回「整窗 − 边框」。
    /// 现象是 900×600 的窗口只有 876×576 的客户区 —— 而配方看起来完全正确。
    ///
    /// 补一次 `SWP_FRAMECHANGED` 强制系统再问一次 `WM_NCCALCSIZE`，这一次我们的
    /// 分支赢。实测补上之后客户区就是 900×600。
    pub fn needs_frame_recalc(self) -> bool {
        matches!(self, WindowStyle::Modern)
    }
}

/// 创建一个**尚未显示**的顶层窗口。
///
/// # 位置与尺寸（三条都来自实测，不是审美）
///
/// 1. **尺寸显式给 1024×640**，不是 `CW_USEDEFAULT`。四个参数全默认时本机交付
///    1920×1445 的客户区（几乎整屏），而 `ShowWindow`/`DwmFlush` 的成本与面积成正比。
///    1024×640 是 SPEC §4 与 `research/gui-mode` 探针使用的固定尺寸。
///
/// 2. **坐标钉在 (80, 40)**，不用 `CW_USEDEFAULT`。实测原因：`CW_USEDEFAULT` 会走
///    系统的**层叠**摆放，每启动一次就右下移一点（本机实测三次分别是 245/343/392），
///    进程反复启动（基准、截图）时窗口会一路漂到屏幕右下、底部被裁掉。
///    钉死坐标后窗口位置与「这是第几次启动」无关，截图可复现。
///
/// 3. 坐标仍然是**常量**，不查询显示器/工作区 —— SPEC §7.1 的「不枚举」纪律保持成立；
///    (80, 40) + 1024×640 在任何 ≥ 1104×680 的桌面上都完整可见，更小的屏幕上系统会
///    自动裁剪到可见工作区内。
pub fn create_main_window(class: &WindowClass, title: &str) -> Result<HWND, Win32Error> {
    create_window_with_style(class, title, WindowStyle::Classic)
}

/// [`create_main_window`] 的完整版：显式指定外观配方。
pub fn create_window_with_style(
    class: &WindowClass,
    title: &str,
    style: WindowStyle,
) -> Result<HWND, Win32Error> {
    let title = HSTRING::from(title);
    // SAFETY: 类名与标题都是本函数持有的有效缓冲区；无父窗口、无菜单。
    //
    // # 坐标与尺寸的单位（R4 实测钉死，别再猜）
    //
    // 进程是 per-monitor-v2 感知的，**`CreateWindowExW` 的 x/y/宽/高就是物理像素**。
    // 直接传 96 DPI 的逻辑值 1280×620 得到的就是 1280×620 物理像素的窗口，
    // 在 192 DPI（200%）屏上正好是「宽占屏幕 2/3、高占 5/7」——视觉上偏大，但**位置正确**。
    //
    // 我一度改成「先乘 DPI 再建窗」，结果 2560×1240 直接跑出屏幕外
    // （debug_size 记录 window=(160,80)-(2720,1320)）。原因是 per-monitor-v2 下
    // 不存在「逻辑像素自动换算」这件事，乘法是重复缩放。
    //
    // 因此这里保持原值不变；「在高 DPI 下窗口显得太大」属于**布局策略**问题，
    // 由 SPEC 的窗口尺寸语义决定（1280×620 是物理像素），不是坐标系统错误。
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            windows::core::PCWSTR(class.name.as_ptr()),
            &title,
            WINDOW_STYLE(style.style_bits()),
            WINDOW_X,
            WINDOW_Y,
            DEFAULT_WIDTH,
            DEFAULT_HEIGHT,
            None,
            None,
            Some(hinstance()),
            None,
        )
    };
    match hwnd {
        Ok(h) if !h.is_invalid() => Ok(h),
        _ => Err(last_error("CreateWindowExW")),
    }
}

/// `ShowWindow` 之后单独补一次 `SWP_FRAMECHANGED`（诊断与失败回退路径）。
///
/// 见 [`WindowStyle::needs_frame_recalc`] 的文档 —— 少了这一步，自绘标题栏的客户区
/// 会被系统按建窗样式重算回「整窗 − 边框」。默认路径使用
/// [`show_with_frame_recalc`] 合并这两步。
///
/// 必须在 `ShowWindow` **之后**调用：显示之前 `SWP_FRAMECHANGED` 的请求会被
/// `ShowWindow` 自己那次重算覆盖掉。
pub fn recalc_frame(hwnd: HWND) -> bool {
    // SAFETY: hwnd 由调用方保证有效；四个 NO* 标志保证不改位置 / 尺寸 / z 序。
    unsafe {
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    }
    .is_ok()
}

/// modern 首帧把「显示」与 frame 重算合并为一次 SetWindowPos，保留全部几何语义。
pub fn show_with_frame_recalc(hwnd: HWND) -> bool {
    // SAFETY: 仅改变可见性并重算 frame；位置、尺寸、z 序与激活状态均不变。
    unsafe {
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_SHOWWINDOW
                | SWP_FRAMECHANGED
                | SWP_NOMOVE
                | SWP_NOSIZE
                | SWP_NOZORDER
                | SWP_NOACTIVATE,
        )
    }
    .is_ok()
}

/// **ROADMAP 切片 F2**：一个窗口「可还原的样子」。
///
/// # 为什么矩形是**普通**矩形而不是 `GetWindowRect`
///
/// 最大化时 `GetWindowRect` 返回屏幕矩形（工作区那一块）；拿它去还原等于把
/// 窗口永久变成「最大化但状态标记是假的」。`GetWindowPlacement` 的
/// `rcNormalPosition` 才是「还原之后应该在哪」，全屏进出必须用它。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowPlacement {
    /// `GWL_STYLE` 的完整样式位。
    pub style: u32,
    /// 普通（还原）矩形：左。
    pub left: i32,
    /// 普通（还原）矩形：上。
    pub top: i32,
    /// 普通（还原）矩形：右。
    pub right: i32,
    /// 普通（还原）矩形：下。
    pub bottom: i32,
    /// 当前是否最大化（`showCmd == SW_SHOWMAXIMIZED`）。
    pub maximized: bool,
}

/// 读窗口的可还原样子（样式位 + 普通矩形 + 最大化状态）。
///
/// 用作 `F11` 进入全屏之前的那一次快照。取不到时返回 `None` —— 调用方应当
/// 拒绝进入全屏（宁可什么都不做，也不要进去之后回不来）。
pub fn window_placement(hwnd: HWND) -> Option<WindowPlacement> {
    // SAFETY: hwnd 由调用方保证有效；GWL_STYLE 只读取样式位。
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32;
    let mut placement = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    // SAFETY: placement 是栈上结构且 length 已按 Win32 要求初始化。
    if unsafe { GetWindowPlacement(hwnd, &mut placement) }.is_err() {
        return None;
    }
    let r = placement.rcNormalPosition;
    Some(WindowPlacement {
        style,
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
        maximized: placement.showCmd == SW_SHOWMAXIMIZED.0 as u32,
    })
}

/// 窗口所在显示器的**整块**矩形：`(left, top, right, bottom)`（物理像素）。
///
/// 与 `work_area_rect`（shell 里那个）的区别：那个给的是**工作区**（扣掉任务栏），
/// 用于最大化与贴靠；全屏要盖住任务栏，所以这里取 `rcMonitor`。
pub fn monitor_bounds(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
    // SAFETY: hwnd 是本线程窗口；MONITORINFO 的 cbSize 已按 Win32 要求初始化。
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        let r = info.rcMonitor;
        Some((r.left, r.top, r.right, r.bottom))
    }
}

/// **ROADMAP 切片 F2**：把窗口套成无边框全屏（样式位 + 显示器矩形 + 置顶）。
///
/// # 顺序
///
/// ```text
/// ① 若已最大化：ShowWindow(SW_RESTORE) —— 先清掉 Windows 的「最大化」状态，
///    否则后面的 SetWindowPos 会被系统按最大化语义再收一次
/// ② SetWindowLongPtrW(GWL_STYLE, 新样式) —— 去掉 caption / 可缩放边框
/// ③ SetWindowPos(HWND_TOPMOST, 显示器矩形, SWP_FRAMECHANGED | SWP_SHOWWINDOW)
/// ```
///
/// 置顶是必须的：任务栏是 topmost 窗口，一个普通的 `WS_POPUP` 窗口就算盖住
/// 整块屏幕，任务栏仍会压在它上面 —— 那不是全屏。
pub fn apply_borderless_fullscreen(hwnd: HWND, style: u32, bounds: (i32, i32, i32, i32)) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::HWND_TOPMOST;
    // SAFETY: hwnd 有效；SW_RESTORE 只改窗口显示状态。
    unsafe {
        if IsZoomed(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetWindowLongPtrW(hwnd, GWL_STYLE, style as isize);
        SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            bounds.0,
            bounds.1,
            (bounds.2 - bounds.0).max(1),
            (bounds.3 - bounds.1).max(1),
            SWP_FRAMECHANGED | SWP_SHOWWINDOW | SWP_NOACTIVATE,
        )
    }
    .is_ok()
}

/// **ROADMAP 切片 F2**：按 [`WindowPlacement`] 还原窗口（样式位 + 矩形 + 最大化）。
///
/// 这是 [`apply_borderless_fullscreen`] 的逆操作，也是「退出全屏后窗口几何恢复」
/// 那条验收的实现：先解除置顶与还原，写回样式位，再放到**普通矩形**上；
/// 原来最大化的窗口最后再 `SW_MAXIMIZE` 一次。
pub fn restore_window_placement(hwnd: HWND, placement: &WindowPlacement) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::HWND_NOTOPMOST;
    // SAFETY: hwnd 有效；WINDOWPLACEMENT 的字段都是本函数自己算出来的具体值。
    unsafe {
        if IsZoomed(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetWindowLongPtrW(hwnd, GWL_STYLE, placement.style as isize);
        let moved = SetWindowPos(
            hwnd,
            Some(HWND_NOTOPMOST),
            placement.left,
            placement.top,
            (placement.right - placement.left).max(1),
            (placement.bottom - placement.top).max(1),
            SWP_FRAMECHANGED | SWP_SHOWWINDOW | SWP_NOACTIVATE,
        )
        .is_ok();
        if placement.maximized {
            let _ = ShowWindow(hwnd, SW_SHOWMAXIMIZED);
        }
        moved
    }
}

/// 当前进程的创建时刻与当前时刻（Windows FILETIME，100 ns 单位）。
/// 用于跨进程 T2：不使用父进程被管道唤醒的时刻充当首帧时刻。
pub fn process_creation_and_current_filetime() -> Option<(u64, u64)> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: 当前进程伪句柄不需释放；四个出参均为有效的栈上 FILETIME。
    unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
        .ok()?;
    }
    let created = ((created.dwHighDateTime as u64) << 32) | created.dwLowDateTime as u64;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    let now = u64::try_from(116_444_736_000_000_000u128 + now / 100).ok()?;
    Some((created, now))
}

/// 默认窗口宽（**物理像素**）。
///
/// # 为什么从 1280 改成 1024（R4 实测）
///
/// per-monitor-v2 下 `CreateWindowExW` 的宽高是物理像素。本机是 192 DPI（200%），
/// 于是 SPEC/调研里那个「96 DPI 下的 1280×620」在这里等于「宽占屏幕 2/3、高占 5/7」，
/// 状态栏被挤到屏幕底边之外（R4 截图复现）。
///
/// 站得住的口径是：**窗口尺寸常量表达的是物理像素**，由调用方按目标显示器决定。
/// 1024×640 在 1920×1080 上给正文留出 26 行 × 271 列（实测），且整窗含状态栏可见。
/// 与调研探针 1280×800 的可比性由「FillRect 成本与面积成正比」这条结论保证 ——
/// 面积更小只会更快，不会让 T1 数字变好看以外的任何东西变化。
pub const DEFAULT_WIDTH: i32 = 1024;
/// 默认窗口高（**物理像素**）。见 [`DEFAULT_WIDTH`] 对单位的说明。
///
/// 640 保证：标题栏 31 + 边框 8 + 客户区 ≈ 600 在 y=40 起摆放后底边 ≈ 711，
/// 距屏幕底 1080 还有 369 px 余量 —— 状态栏完整可见，截图可复现。
pub const DEFAULT_HEIGHT: i32 = 640;
/// 初始窗口位置（常量，不查询工作区）。
pub const WINDOW_X: i32 = 80;
/// 初始窗口位置（常量，不查询工作区）。
pub const WINDOW_Y: i32 = 40;

/// 窗口是否带 `WS_VISIBLE`。
///
/// 用来**断言**「`CreateWindowExW` 确实没有把窗口显示出来」—— 这是「先建不可见窗口，
/// 首屏映射完再显示」这个顺序能被验证的前提。
pub fn is_visible(hwnd: HWND) -> bool {
    // SAFETY: GetWindowLongPtrW 对有效句柄返回样式位；窗口正被销毁时返回 0，视作不可见。
    let style = unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWL_STYLE,
        )
    };
    (style as u32 & windows::Win32::UI::WindowsAndMessaging::WS_VISIBLE.0) != 0
}

/// 窗口当前所在显示器的 DPI 缩放系数（96 DPI = `1.0`，200% 缩放 = `2.0`）。
///
/// # 为什么这个函数是必需的（R4 修的实际缺陷）
///
/// 进程声明了 per-monitor-v2 DPI 感知，于是**客户区坐标是物理像素**。但 R2/R3 里所有
/// 字号、行高、状态栏高度、内边距都是按 96 DPI 写死的逻辑像素常量。本机是 192 DPI
/// （200%），后果有二：
///
/// 1. 文字只有应有大小的一半，行高 20 px 只装得下半个汉字；
/// 2. 状态栏 34 px 装不下 30 px 的雅黑字形 —— 基线被顶到栏底，汉字下沿被裁掉
///    （R4 截图 `r4-statusbar-zoom.png` 记录了这个现象）。
///
/// 正确修法是让绘制侧拿到这个系数并按它缩放，而不是在每处各凑一个常数。
///
/// 取不到时返回 `1.0`（宁可画小，也不要除零或画到窗外）。
pub fn dpi_scale(hwnd: HWND) -> f32 {
    // SAFETY: hwnd 由调用方保证是本线程的窗口；GetDpiForWindow 对无效句柄返回 0。
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        1.0
    } else {
        dpi as f32 / 96.0
    }
}

/// 显示窗口。返回显示**之前**窗口是否已可见（`ShowWindow` 的约定返回值）。
///
/// # 为什么默认是 `SW_SHOWNOACTIVATE` 而不是 `SW_SHOW`（R2 实测，决定性）
///
/// 同一条调用序列，只换显示命令，`ShowWindow` 的耗时差 **10 倍**：
///
/// | 命令 | `ShowWindow` 实测 | 原因 |
/// |---|---:|---|
/// | `SW_SHOW`（**会激活**） | **≈100–110 ms** | 激活要等前台窗口让出前台权、并让 DWM 重排 z 序；这一段在等消息，不是在我们的代码里 |
/// | `SW_SHOWNOACTIVATE` | **≈9–14 ms** | 只挂上可见位并让 DWM 收一帧，不碰前台状态 |
/// | `SetWindowPos(SWP_SHOWWINDOW\|SWP_NOACTIVATE)` | ≈9–16 ms | 与上行等价（winit 用的就是它） |
///
/// 上表在本机用 `PDC_SHOW=activate|noactivate|setpos` 三个取值反复验证过
/// （`--startuptime --quit-after-first-frame`，每组 3 次）。它与
/// `research/gui-mode/probes/q3b_show_internals` 的 7–9 ms 一致 —— 那个探针一直用的
/// 就是 `SW_SHOWNOACTIVATE`。**T1 ≤ 60 ms 只有在不激活的前提下才可能达到。**
///
/// 语义上这也更对：编辑器是被命令行/文件管理器拉起来的，它的窗口**不需要**抢前台
/// （用户刚在前台的那个窗口里敲了命令）。需要前台时由用户点击/BringWindowToTop 显式请求，
/// 那是交互路径而不是启动路径。
///
/// `PDC_SHOW` 保留三个取值是为了让上面这张表可复跑（诊断开关，不进 `--help`）。
pub fn show(hwnd: HWND) -> bool {
    let cmd = match std::env::var("PDC_SHOW").as_deref() {
        // 诊断用：回到「会激活」的老路径，用于复现上表的 100 ms。
        Ok("activate") => SW_SHOW,
        // 只显示不激活，且用 SetWindowPos 显式置位（winit 的写法）。
        Ok("setpos") => {
            // SAFETY: hwnd 有效；四个 NO* 标志保证不改位置/尺寸/z 序。
            let ok = unsafe {
                SetWindowPos(
                    hwnd,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
                )
            }
            .is_ok();
            return ok;
        }
        // 默认：只显示不激活。
        _ => SW_SHOWNOACTIVATE,
    };
    // SAFETY: hwnd 由 create_main_window 返回或由调用方保证有效。
    unsafe { ShowWindow(hwnd, cmd).as_bool() }
}

/// 设置窗口标题（`SetWindowTextW`）。
///
/// # 为什么不在每帧调它（P5 的教训预览）
///
/// `SetWindowTextW` 会同步派发 `WM_SETTEXT` 给本窗口的窗口过程，并让窗口管理器
/// 重画标题栏与任务栏项。放进一帧的绘制路径里等于每帧一次跨进程（DWM）通知。
/// P5 只在「脏标记真的变了」时调它（见 `app::refresh_title` 的注释）。
///
/// 返回 `Err` 时调用方**不要**当成致命错误：标题设置失败不影响编辑正确性
/// （NFR-2.5 的同一条纪律），用户最多看到一个过时的标题。
/// **E10**：允许把文件拖进窗口（`WM_DROPFILES`）。
pub fn accept_dropped_files(hwnd: HWND) {
    use windows::Win32::UI::Shell::DragAcceptFiles;
    // SAFETY: hwnd 由调用方保证有效；只登记一次，无返回值。
    unsafe { DragAcceptFiles(hwnd, true) };
}

/// **E10**：取出一次拖放的全部路径并结束这次 drop。
pub fn dropped_files(drop: windows::Win32::UI::Shell::HDROP) -> Vec<std::path::PathBuf> {
    use windows::Win32::UI::Shell::{DragFinish, DragQueryFileW};
    let count = {
        // SAFETY: drop 是系统在 WM_DROPFILES 里给的句柄。
        unsafe { DragQueryFileW(drop, 0xFFFF_FFFF, None) }
    };
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        let len = {
            // SAFETY: 同上；传 None 只问长度。
            unsafe { DragQueryFileW(drop, i, None) }
        };
        let mut buf = vec![0u16; len as usize + 1];
        let got = {
            // SAFETY: 缓冲区足够长；系统写入 NUL 结尾。
            unsafe { DragQueryFileW(drop, i, Some(&mut buf)) }
        };
        if got > 0 {
            out.push(std::path::PathBuf::from(String::from_utf16_lossy(
                &buf[..got as usize],
            )));
        }
    }
    // SAFETY: 同一 drop 句柄只结束一次。
    unsafe { DragFinish(drop) };
    out
}

/// **D03**：弹系统「打开文件」对话框，返回用户选中的路径（取消 = `None`）。
///
/// 在**主线程**同步调用；对话框自己跑消息循环，调用期间本窗口不处理输入 ——
/// 这正是模态对话框的语义。调用点只在用户按 Ctrl+O / 菜单「打开」时。
pub fn open_file_dialog(owner: HWND) -> Option<std::path::PathBuf> {
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    let mut file = vec![0u16; 32 * 1024];
    // 双 NUL 结尾的过滤器；第一段是显示名，第二段是模式。
    let filter: Vec<u16> = "所有文件\0*.*\0文本文件\0*.txt;*.md;*.rs;*.toml\0\0"
        .encode_utf16()
        .collect();
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(file.as_mut_ptr()),
        nMaxFile: file.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST,
        ..Default::default()
    };
    // SAFETY: 缓冲区与过滤器在调用期间存活；OPENFILENAMEW 由系统按 lStructSize 读。
    if unsafe { GetOpenFileNameW(&mut ofn) }.as_bool() {
        let len = file.iter().position(|&c| c == 0).unwrap_or(file.len());
        Some(std::path::PathBuf::from(String::from_utf16_lossy(
            &file[..len],
        )))
    } else {
        None
    }
}

/// C04：系统目录选择器。取消、COM 不可用或目标不可读都返回 `None`。
pub fn open_folder_dialog(owner: HWND) -> Option<std::path::PathBuf> {
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree,
    };
    use windows::Win32::UI::Shell::{
        FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
    };

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let options = dialog.GetOptions().ok()?;
        dialog
            .SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)
            .ok()?;
        dialog.Show(Some(owner)).ok()?;
        let item = dialog.GetResult().ok()?;
        let raw = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let text = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0.cast()));
        text.map(std::path::PathBuf::from)
    }
}

pub fn set_window_text(hwnd: HWND, text: &str) -> Result<(), Win32Error> {
    use windows::core::HSTRING;
    use windows::Win32::UI::WindowsAndMessaging::SetWindowTextW;
    let wide = HSTRING::from(text);
    // SAFETY: hwnd 由 create_main_window 返回或由调用方保证有效；
    // wide 是有效的、以 NUL 结尾的 UTF-16 字符串。
    unsafe { SetWindowTextW(hwnd, &wide) }.map_err(|_| last_error("SetWindowTextW"))
}

/// 同步重画当前失效区域（`UpdateWindow`）。
///
/// `ShowWindow` 之后窗口有了可见区域，这一步把 `WM_PAINT` **在首帧路径上同步走一遍**，
/// 而不是等它排在消息队列里 —— 否则「首帧」和「提交」之间会夹着一次消息循环轮转，
/// 测出来的数字就不再是「到首帧」而是「到消息循环第一次空闲」。
pub fn repaint_now(hwnd: HWND) -> bool {
    // SAFETY: 同上。
    unsafe { UpdateWindow(hwnd).as_bool() }
}

/// 把当前绘制内容推给 DWM 合成器并等待它接受。
///
/// 这是「首帧已提交」唯一可观测的同步点：`FillRect`/`DrawTextW` 只是把命令记进内核，
/// 返回时像素还没上屏。见 `research/gui-mode/GDI-ASSESSMENT.md` §2 的口径
/// （`gdi_gdi` 组合把 `DwmFlush` 计入「到首帧提交」）。
///
/// 返回 `false` 表示 DWM 不可用（远程桌面某些配置、或合成被关闭）——
/// 那不代表首帧失败，只是**这一帧无法被确认**，调用方应如实记录而不是假装成功。
pub fn flush_to_compositor() -> bool {
    // SAFETY: DwmFlush 无参数；未启用合成时返回错误码而非崩溃。
    unsafe { DwmFlush().is_ok() }
}

/// 请求退出消息循环（`WM_QUIT`）。
pub fn post_quit(code: i32) {
    // SAFETY: PostQuitMessage 只往本线程队列里放一条 WM_QUIT。
    unsafe { PostQuitMessage(code) }
}

/// 销毁窗口。关窗时调用；`WM_DESTROY` 之后的清理由调用方负责。
pub fn destroy(hwnd: HWND) -> bool {
    // SAFETY: 同上；DestroyWindow 对无效句柄返回 FALSE 而非崩溃。
    unsafe { DestroyWindow(hwnd).is_ok() }
}

/// 从 `WM_SIZE` 的 `lParam` 解出客户区宽高。
///
/// Windows 把两个 16 位有符号值打包在 `lParam` 里：低字宽、高字高。
/// 用 `i16` 再转 `i32` 是必须的 —— 直接取 `u16` 会在窗口被最小化时
/// （`WM_SIZE` 带 0×0 或极端值）产生巨大正数，进而分配一块荒谬的缓冲区。
pub fn size_from_lparam(lparam: LPARAM) -> (i32, i32) {
    let v = lparam.0 as u32;
    let w = (v & 0xFFFF) as u16 as i16 as i32;
    let h = ((v >> 16) & 0xFFFF) as u16 as i16 as i32;
    (w.max(0), h.max(0))
}

/// 当前进程的模块句柄。
#[inline]
fn hinstance() -> HINSTANCE {
    // SAFETY: GetModuleHandleW(None) 取得当前可执行文件模块，通常永不失败。
    // 返回值类型是 HMODULE，在 Win32 语义上与 HINSTANCE 是同一个句柄。
    unsafe { GetModuleHandleW(None).unwrap_or_default().into() }
}

// ── ROADMAP 切片 F4（§4.6）：系统打印对话框 + 打印任务生命周期 ─────────────
//
// 这一层只做 Win32 的三件事，页面画什么一概不管：
//
// | 动作 | Win32 | 失败时 |
// |---|---|---|
// | 选打印机 | `PrintDlgW`（`PD_RETURNDC`） | `PrintChoice::Unavailable(原因)` |
// | 开一个文档 | `StartDocW` + `DOCINFOW` | `Err(一句人话)` |
// | 一页 | `StartPage` / `EndPage` | 同上 |
// | 收尾 | `EndDoc`；出错 / 提前返回 | `Drop` 里 `AbortDoc` |
//
// 「Microsoft Print to PDF」就是系统里的一台打印机 —— PDF 走的是**同一条**路径，
// 本层不引入任何 PDF 库，也不写 PDF 字节。

/// 打印对话框里选的范围（与 `PRINTDLG.Flags` 的三个单选钮一一对应）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PrintRange {
    /// 全部。
    #[default]
    All,
    /// 当前选区（对话框里已有「选区」单选钮时用户选了它）。
    Selection,
    /// 页码范围（**1 基**，闭区间）。
    Pages {
        /// 第一页。
        from: u16,
        /// 最后一页。
        to: u16,
    },
}

/// 一次打印任务：持有打印 DC 与 `StartDoc` 的状态。
///
/// # 为什么 `Drop` 里 `AbortDoc`
///
/// 分页到一半出错（读文件失败、画不出来、用户等不及关窗）时，一个没有 `EndDoc`
/// 的打印任务会**卡在打印队列里**，把后面的任务全部堵住。`Drop` 是唯一能保证
/// 「无论从哪条路径离开都会收尾」的位置 —— 与 `save_worker` 的临时文件同一条纪律。
pub struct PrintJob {
    hdc: windows::Win32::Graphics::Gdi::HDC,
    device: String,
    range: PrintRange,
    started: bool,
    finished: bool,
}

impl PrintJob {
    /// 打印机名字（读不到时是「打印机」）。
    pub fn device(&self) -> &str {
        &self.device
    }

    /// 用户在对话框里选的范围。
    pub fn range(&self) -> PrintRange {
        self.range
    }

    /// 打印 DC（交给 `view::draw_print_page`）。
    pub fn hdc(&self) -> windows::Win32::Graphics::Gdi::HDC {
        self.hdc
    }

    /// 开始一个打印文档（`StartDocW`）。之后才能 `begin_page`。
    pub fn begin_document(&mut self, name: &str) -> Result<(), String> {
        use windows::Win32::Storage::Xps::{DOCINFOW, StartDocW};
        let doc_name: Vec<u16> = name.encode_utf16().take(255).collect();
        let info = DOCINFOW {
            cbSize: std::mem::size_of::<DOCINFOW>() as i32,
            lpszDocName: windows::core::PCWSTR(doc_name.as_ptr()),
            ..Default::default()
        };
        // SAFETY: info 与 doc_name 在调用期间存活；hdc 来自 PrintDlgW。
        let ret = unsafe { StartDocW(self.hdc, &info) };
        if ret <= 0 {
            return Err(format!("StartDocW 失败（{}）", last_error_code()));
        }
        self.started = true;
        Ok(())
    }

    /// 开始一页（`StartPage`）。
    pub fn begin_page(&mut self) -> Result<(), String> {
        use windows::Win32::Storage::Xps::StartPage;
        // SAFETY: hdc 有效；StartPage 返回 <= 0 表示失败。
        if unsafe { StartPage(self.hdc) } <= 0 {
            return Err(format!("StartPage 失败（{}）", last_error_code()));
        }
        Ok(())
    }

    /// 结束一页（`EndPage`）。
    pub fn end_page(&mut self) -> Result<(), String> {
        use windows::Win32::Storage::Xps::EndPage;
        // SAFETY: 同上。
        if unsafe { EndPage(self.hdc) } <= 0 {
            return Err(format!("EndPage 失败（{}）", last_error_code()));
        }
        Ok(())
    }

    /// 结束整个文档（`EndDoc`）。
    pub fn end_document(&mut self) -> Result<(), String> {
        use windows::Win32::Storage::Xps::EndDoc;
        self.finished = true;
        // SAFETY: 同上；StartDoc 成功之后才走到这里。
        if unsafe { EndDoc(self.hdc) } <= 0 {
            return Err(format!("EndDoc 失败（{}）", last_error_code()));
        }
        Ok(())
    }
}

impl Drop for PrintJob {
    fn drop(&mut self) {
        use windows::Win32::Storage::Xps::AbortDoc;
        if self.started && !self.finished {
            // SAFETY: hdc 有效；AbortDoc 对已结束的文档是 no-op。
            unsafe {
                let _ = AbortDoc(self.hdc);
            }
        }
        // SAFETY: HDC 由 PrintDlgW（PD_RETURNDC）创建，只在这里删除一次。
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::DeleteDC(self.hdc);
        }
    }
}

/// 打印对话框的结果。
pub enum PrintChoice {
    /// 用户选了打印机，任务已就绪（DC 已创建）。
    Job(PrintJob),
    /// 用户取消 —— 不是错误，不要弹「打印失败」。
    Cancelled,
    /// 没有打印机 / 对话框打不开；`String` 是给状态栏的一句话。
    Unavailable(String),
}

/// 弹系统打印对话框（`PrintDlgW`），返回一台已就绪的打印 DC。
///
/// `selection_available` 为假时隐藏「选区」单选钮（没有选区可打）。
///
/// # 取消与失败的区分
///
/// `PrintDlgW` 返回 `FALSE` 时**两种可能**：用户按了取消，或对话框打不开。
/// `CommDlgExtendedError()` 为 0 才是「取消」；否则是错误码（例如
/// `PDERR_NODEVICES` = 没有打印机）。这里把它们翻译成不同的 [`PrintChoice`]，
/// 因为「取消」不该在状态栏显示成「打印失败」。
pub fn print_dialog(owner: HWND, selection_available: bool) -> PrintChoice {
    use windows::Win32::UI::Controls::Dialogs::{
        CommDlgExtendedError, PDERR_NODEFAULTPRN, PDERR_NODEVICES, PDERR_PRINTERNOTFOUND,
        PD_NOSELECTION, PD_PAGENUMS, PD_RETURNDC, PD_SELECTION, PD_USEDEVMODECOPIESANDCOLLATE,
        PRINTDLGW, PrintDlgW,
    };
    let mut flags = PD_RETURNDC | PD_USEDEVMODECOPIESANDCOLLATE;
    if !selection_available {
        flags |= PD_NOSELECTION;
    }
    let mut pd = PRINTDLGW {
        lStructSize: std::mem::size_of::<PRINTDLGW>() as u32,
        hwndOwner: owner,
        Flags: flags,
        nMinPage: 1,
        nMaxPage: u16::MAX,
        nCopies: 1,
        ..Default::default()
    };
    // SAFETY: pd 是有效的栈上结构，lStructSize 已按本平台的结构体大小填好；
    // 对话框自己跑消息循环，返回后 hDC / hDevMode / hDevNames 归调用方释放。
    let ok = unsafe { PrintDlgW(&mut pd) }.as_bool();
    let error = if ok {
        0
    } else {
        // SAFETY: 无参数；返回最近一次通用对话框错误码（0 = 用户取消）。
        unsafe { CommDlgExtendedError() }.0
    };
    // hDevMode / hDevNames 是系统分配的全局内存：无论成功与否都要还回去
    // （DC 由 PrintJob 的 Drop 管，这里不管 hDC）。
    free_global(pd.hDevMode);
    let device = if ok {
        read_device_name(pd.hDevNames)
    } else {
        String::new()
    };
    free_global(pd.hDevNames);
    if !ok {
        if error == 0 {
            return PrintChoice::Cancelled;
        }
        let reason = if error == PDERR_NODEVICES.0
            || error == PDERR_NODEFAULTPRN.0
            || error == PDERR_PRINTERNOTFOUND.0
        {
            "没有可用的打印机（先在系统里安装一台，或选择 Microsoft Print to PDF）".to_string()
        } else {
            format!("打印对话框打不开（错误码 {error}）")
        };
        return PrintChoice::Unavailable(reason);
    }
    if pd.hDC.0.is_null() {
        return PrintChoice::Unavailable("打印对话框没有给出打印 DC".to_string());
    }
    let range = if pd.Flags.contains(PD_SELECTION) {
        PrintRange::Selection
    } else if pd.Flags.contains(PD_PAGENUMS) {
        PrintRange::Pages {
            from: pd.nFromPage.max(1),
            to: pd.nToPage.max(pd.nFromPage.max(1)),
        }
    } else {
        PrintRange::All
    };
    PrintChoice::Job(PrintJob {
        hdc: pd.hDC,
        device: if device.is_empty() {
            "打印机".to_string()
        } else {
            device
        },
        range,
        started: false,
        finished: false,
    })
}

/// 释放 `PrintDlgW` 交回来的 `HGLOBAL`（空句柄是 no-op）。
fn free_global(handle: windows::Win32::Foundation::HGLOBAL) {
    if handle.0.is_null() {
        return;
    }
    // SAFETY: 句柄由 PrintDlgW 分配，只在这里释放一次。
    unsafe {
        let _ = windows::Win32::Foundation::GlobalFree(Some(handle));
    }
}

/// 从 `DEVNAMES` 里读出打印机名字（读不到返回空串）。
fn read_device_name(handle: windows::Win32::Foundation::HGLOBAL) -> String {
    use windows::Win32::System::Memory::GlobalLock;
    use windows::Win32::UI::Controls::Dialogs::DEVNAMES;
    if handle.0.is_null() {
        return String::new();
    }
    // SAFETY: 句柄由 PrintDlgW 分配；GlobalLock 给出的指针在 GlobalUnlock 前有效。
    unsafe {
        let base = GlobalLock(handle).cast::<u16>();
        if base.is_null() {
            return String::new();
        }
        let header = std::ptr::read_unaligned(base.cast::<DEVNAMES>());
        let mut out = String::new();
        let start = base.add(header.wDeviceOffset as usize);
        let mut len = 0usize;
        while len < 512 {
            let unit = std::ptr::read(start.add(len));
            if unit == 0 {
                break;
            }
            len += 1;
        }
        if len > 0 {
            out = String::from_utf16_lossy(std::slice::from_raw_parts(start, len));
        }
        let _ = windows::Win32::System::Memory::GlobalUnlock(handle);
        out
    }
}

/// `GetLastError` 的原始码（只用于 `StartDoc` / `StartPage` 这类返回值的错误文案）。
fn last_error_code() -> u32 {
    // SAFETY: GetLastError 无参数，任何线程都可调用。
    unsafe { GetLastError().0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modern_style_keeps_native_resize_frame_without_a_caption() {
        let style = WINDOW_STYLE(WindowStyle::Modern.style_bits());
        assert_eq!(style.0 & WS_THICKFRAME.0, WS_THICKFRAME.0);
        assert_eq!(
            style.0 & windows::Win32::UI::WindowsAndMessaging::WS_CAPTION.0,
            0
        );
    }

    #[test]
    fn last_error_is_readable() {
        // 只确认 GetLastError 可读、且函数名被原样保留（不依赖当前错误码的具体值）。
        let e = last_error("Nope");
        assert_eq!(e.func, "Nope");
        assert!(e.to_string().contains("Nope"));
    }

    #[test]
    fn dpi_probe_is_callable_and_idempotent_in_result() {
        if !hi_dpi_awareness_available() {
            // 极老的系统：跳过其余断言，但至少确认没 panic。
            return;
        }
        // 只查询不设置，所以多次调用结果必须一致。
        let a = hi_dpi_awareness_available();
        let b = hi_dpi_awareness_available();
        assert_eq!(a, b);
    }

    #[test]
    fn default_wnd_proc_handles_unknown_message() {
        // 未创建窗口时 DefWindowProcW 处理任意消息都应返回 0 且不崩。
        // SAFETY: 传入不存在的窗口句柄 + 无害消息号，DefWindowProcW 对此是安全的。
        let r = unsafe { default_wnd_proc(HWND::default(), 0x8000, WPARAM(0), LPARAM(0)) };
        assert_eq!(r.0, 0);
    }

    #[test]
    fn process_creation_filetime_precedes_the_current_filetime() {
        let (created, now) = process_creation_and_current_filetime().expect("进程时间必须可读");
        assert!(created > 0);
        assert!(created <= now, "created={created} now={now}");
    }

    #[test]
    fn size_from_lparam_unpacks_low_and_high_words() {
        // 1280×800：低字 1280，高字 800。
        let packed = ((800u32 << 16) | 1280u32) as isize;
        assert_eq!(size_from_lparam(LPARAM(packed)), (1280, 800));
    }

    #[test]
    fn size_from_lparam_clamps_negative_to_zero() {
        // 最小化时 Windows 会送来 0×0 附近的极端值；符号位必须被当成负数。
        let packed = ((0xFFFFu32 << 16) | 0xFFFFu32) as isize;
        assert_eq!(size_from_lparam(LPARAM(packed)), (0, 0));
    }
}
