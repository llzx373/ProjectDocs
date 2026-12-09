//! ProjectDocs 平台层：**原生 Win32**，不用 winit。
//!
//! # 为什么是原生 Win32（已定的结论，不再权衡）
//!
//! 实测「进程创建 → 窗口可见」原生 31.64 ms vs winit 189.50 ms，
//! 而 T1 目标是 ≤ 60 ms —— winit 在数字上就不可能达标。
//! 详见 `research/gui-mode/` 与 FEATURES 的「关键设计决策」表。
//!
//! # 结构
//!
//! - [`win32`]：仅 Windows 编译的真实实现（模块内部 `#![cfg(windows)]`）。
//! - 非 Windows：只提供 [`unsupported`] 存根，编译通过但运行时返回 [`CoreError::Unsupported`]。
//!
//! 这就是 NFR-5.4 的做法：**留抽象，暂不实现**。跨平台不是本阶段的交付物，
//! 但「非 Windows 上根本编译不过」会污染 CI 与开发者的第一天体验，所以保留存根。
//!
//! R0 只到「绑定层可编译、可被引用、可单测」为止；R2 起 `win32` 真的建窗、跑消息循环。

#![deny(unsafe_op_in_unsafe_fn)]

#[cfg(windows)]
pub mod win32;

#[cfg(windows)]
pub use win32::{
    create_main_window, create_window_with_style, destroy, dpi_scale, enable_per_monitor_v2,
    flush_to_compositor, hi_dpi_awareness_available, is_visible, post_quit,
    process_creation_and_current_filetime, recalc_frame,
    repaint_now, set_window_proc, set_window_text, show, show_with_frame_recalc,
    size_from_lparam, MessageLoop, Timer,
    Win32Error, WindowClass, WindowStyle, WndProc, open_file_dialog, open_folder_dialog,
    accept_dropped_files, dropped_files,
    // **ROADMAP 切片 F2**：全屏进出要的四个窗口查询 / 施加函数（普通矩形、显示器
    // 整块、无边框置顶、逐项还原）。与 `work_area_rect`（shell 里的工作区）分开：
    // 那个给最大化 / 贴靠用，这四个给「覆盖任务栏」的全屏用。
    apply_borderless_fullscreen, monitor_bounds, restore_window_placement, window_placement,
    WindowPlacement,
    // **ROADMAP 切片 F4**：系统打印对话框与打印任务生命周期（`StartDoc` /
    // `StartPage` / `EndPage` / `EndDoc`）。PDF 走同一台「Microsoft Print to PDF」
    // 打印机，不引入 PDF 库。
    print_dialog, PrintChoice, PrintJob, PrintRange,
};

/// 非 Windows 平台上的统一存根。
///
/// 调用方拿到的是 [`CoreError::Unsupported`]，`Display` 输出「平台暂不支持：<what>」，
/// 因此上层不需要为「这个平台没有窗口」准备第二套错误处理。
#[cfg(not(windows))]
pub fn unsupported(what: &'static str) -> projectdocs_core::CoreError {
    projectdocs_core::CoreError::unsupported(what)
}

/// 平台名，用于 `--version` / 启动报告里标注当前构建。
pub const fn platform_name() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "unknown"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_name_is_never_empty() {
        assert!(!platform_name().is_empty());
    }

    #[cfg(not(windows))]
    #[test]
    fn unsupported_says_so() {
        let e = unsupported("窗口创建");
        assert!(e.to_string().contains("平台暂不支持"));
    }
}
