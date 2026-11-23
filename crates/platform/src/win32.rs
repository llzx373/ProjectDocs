//! 原生 Win32 最小封装：窗口类注册 / 创建 / 显示 / 消息循环。
//!
//! # R0 的边界
//!
//! 本模块**只**把「建窗」这一段的 Win32 调用收拢成可测试的助手，并提供一层极薄的
//! 安全外壳（[`WindowClass`] / [`MessageLoop`]）。R0 **不创建真实窗口**、不跑消息循环 ——
//! 属于 R2。因此本模块里未被 shell 用到的项都带 `#[allow(dead_code)]` 并注明使用阶段，
//! 避免 `cargo build` 出现大面积 dead_code 警告而把真正的警告淹掉。
//!
//! # 为什么拆成「助手 + 薄外壳」
//!
//! 建窗的耗时主要由 `CreateWindowExW` + `ShowWindow` + DWM 合成决定，与 Rust 侧结构无关；
//! 所以这里的原则是**调用次数少、不枚举、不查询**：所有「探测型」API（例如分辨率、
//! 主题色、系统字体列表）都不进这条路径，否则又会把启动时间变成系统状态的函数。

use projectdocs_core::CoreError;
use windows::core::HSTRING;
use windows::Win32::Foundation::{GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::SystemInformation::{GetVersionExW, OSVERSIONINFOW};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, RegisterClassW,
    ShowWindow, TranslateMessage, CW_USEDEFAULT, MSG, SW_SHOW, WINDOW_EX_STYLE, WM_QUIT, WNDCLASSW,
    WS_OVERLAPPEDWINDOW,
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
///
/// 这是 R0 里唯一被 shell 实际调用的平台函数 —— 它的用途正是「让平台层真的被链接一次」，
/// 从而在构建期就暴露绑定错误，而不是等到 R2 建窗时才发现。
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
/// R2 建窗前的第一步（必须在创建任何窗口之前调用，且全进程只能生效一次）。
/// 失败原因通常只有两种：已经设过、或系统太老；前者不算错误，因此返回 `bool` 而非 `Result`。
#[allow(dead_code)] // R2 起建窗前调用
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
    /// 只设最小必需字段：样式置 0（不重绘背景、不双击激活），
    /// 光标/图标/背景刷全部留空 —— 本阶段的窗口只是「一个存在的窗口」。
    #[allow(dead_code)] // R2 起使用
    pub fn register(name: &str, wnd_proc: WndProc) -> Result<Self, Win32Error> {
        let name = HSTRING::from(name);
        let class = WNDCLASSW {
            style: Default::default(),
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance(),
            hIcon: Default::default(),
            hCursor: Default::default(),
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
    #[allow(dead_code)] // R2 起使用
    pub fn name(&self) -> &HSTRING {
        &self.name
    }

    /// `RegisterClassW` 返回的类原子；自测「类确实注册成功」时有用。
    #[allow(dead_code)] // R2 起使用
    pub fn atom(&self) -> u16 {
        self.atom
    }
}

/// 窗口过程签名别名，避免在 [`WindowClass::register`] 处重复写长类型。
pub type WndProc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

/// 最简窗口过程：除退出消息外全部交给 `DefWindowProcW`。
///
/// R2 会在这里接管 `WM_PAINT` / `WM_SIZE` / `WM_GETMINMAXINFO` 等；
/// R0 只保证「有窗口时不会崩」。
///
/// # Safety
///
/// 必须由系统作为窗口过程回调调用（即已通过 `RegisterClassW` 与某个窗口类绑定），
/// 这样 `hwnd`/`msg`/`wparam`/`lparam` 才满足 `DefWindowProcW` 的前置条件。
/// 用 `HWND::default()` 加任意无害消息号直接调用也是安全的。
#[allow(dead_code)] // R2 起使用
pub unsafe extern "system" fn default_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: 调用者保证这是本线程创建窗口的消息，参数由系统按消息类型提供。
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// 消息循环。
///
/// R0 只提供「能跑起来就返回」的实现：不返回消息处理转发的钩子，
/// 也不做 `PeekMessage` 的「先画一帧再阻塞」变体（那是 R2 的首帧关键路径）。
pub struct MessageLoop;

impl MessageLoop {
    /// 跑标准消息循环，直到 `WM_QUIT`。
    ///
    /// 返回 `WM_QUIT` 的 `wParam`，即进程退出码。
    #[allow(dead_code)] // R2 起使用
    pub fn run() -> i32 {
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
        }
        msg.wParam.0 as i32
    }
}

/// 创建一个尚未显示的顶层窗口。
///
/// 刻意用 `CW_USEDEFAULT` 而非显式坐标：让系统决定摆放位置，省掉一次
/// 「查询显示器工作区」的启动成本。
#[allow(dead_code)] // R2 起使用
pub fn create_main_window(class: &WindowClass, title: &str) -> Result<HWND, Win32Error> {
    let title = HSTRING::from(title);
    // SAFETY: 类名与标题都是本函数持有的有效缓冲区；无父窗口、无菜单。
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            windows::core::PCWSTR(class.name.as_ptr()),
            &title,
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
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

/// 显示并激活窗口。
#[allow(dead_code)] // R2 起使用
pub fn show(hwnd: HWND) -> bool {
    // SAFETY: hwnd 由 create_main_window 返回或由调用方保证有效。
    unsafe { ShowWindow(hwnd, SW_SHOW).as_bool() }
}

/// 销毁窗口。R2 关窗时调用。
#[allow(dead_code)] // R2 起使用
pub fn destroy(hwnd: HWND) -> bool {
    // SAFETY: 同上；DestroyWindow 对无效句柄返回 FALSE 而非崩溃。
    unsafe { DestroyWindow(hwnd).is_ok() }
}

/// 当前进程的模块句柄。
#[inline]
fn hinstance() -> HINSTANCE {
    // SAFETY: GetModuleHandleW(None) 取得当前可执行文件模块，通常永不失败。
    // 返回值类型是 HMODULE，在 Win32 语义上与 HINSTANCE 是同一个句柄。
    unsafe { GetModuleHandleW(None).unwrap_or_default().into() }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
