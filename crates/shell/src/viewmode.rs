//! **ROADMAP 切片 F2**：全屏 / 专注模式的**纯状态机**与 chrome 显隐规则。
//!
//! # 这个模块为什么存在
//!
//! 「全屏」不只是 `ShowWindow(SW_MAXIMIZE)`：它要在进出之间**记住窗口原来的
//! 矩形、最大化状态与样式位**，退出时逐项还原。这一半是几何算术，一半是
//! Win32 调用；把它写在一起，测试就只能靠人眼看窗口。本模块只保留前一半：
//! 输入一个 `Placement`（样式位 + 普通矩形 + 是否最大化）与显示器矩形，
//! 输出「该套用的样子」与「该记住的样子」。`app` 负责把输出交给
//! `projectdocs_platform` 的三个函数。
//!
//! 专注模式则是一组**显隐规则**：哪些 chrome 带、状态栏、标签栏、左侧栏在
//! 全屏 / 专注下还画不画。规则集中在这里，绘制路径只问它；于是「菜单栏在
//! 专注模式下真的没了」与「状态栏高度算成 0」不可能各说各话。
//!
//! # 一张表（`modern`；`classic` 的三条带恒为关闭）
//!
//! | 元素 | 普通 | 全屏 `F11` | 专注 `Ctrl+Shift+F11` |
//! |---|---|---|---|
//! | 标题行（`modern`：标签 / 窗口控件） | 画 | 画 | 画（标签槽位让位给标题单元） |
//! | 菜单栏 | 画 | **不画** | **不画** |
//! | 工具栏 | 画 | **不画** | **不画** |
//! | 状态栏（设置打开时） | 画 | 画 | **不画** |
//! | 标签栏（`classic` 正文区顶部那条） | 画 | 画 | **不画** |
//! | 左侧栏（树 / 大纲 / 结果 / Find All） | 按用户 | 按用户 | **不画** |
//! | 预览面板 | 按用户 | 按用户 | 按用户（它是阅读面，不属于 chrome） |
//!
//! 全屏保留状态栏是有意的：它显示行号、编码与缩放提示，藏掉它等于让用户
//! 在全屏里失去「现在在哪」。专注模式才把整条信息栏让出去 —— 那是它存在的理由。
//!
//! # 退出键（**写清，二选一**）
//!
//! `Esc` 退出：**先专注、后全屏**（两个都开着时按两次）。但它排在既有 `Esc`
//! 阶梯的**最后**：搜索条 / 输入条 / 查找全部 / 大纲 / 预览 / 文件树 / 菜单
//! 这些「最近打开的东西」先关，都没有可关的才退模式。`F11` 与
//! `Ctrl+Shift+F11` 永远是直接的开关，不参与这条阶梯。
//!
//! # 零 Win32
//!
//! 本模块不 `use windows::*`：样式位是四个自带的常量，矩形是 `chrome::Rect`。
//! 于是「进出一次是否逐项还原」「专注模式下哪些带没了」都能在 `cargo test`
//! 里断言，不必开窗口。
//!
//! # 红法（怎么才会红）
//!
//! | 断言 | 把哪里改坏会红 |
//! |---|---|
//! | `fullscreen_saves_and_restores_every_field` | 退出时返回全屏矩形 / 丢掉 `maximized` / 丢掉样式位 |
//! | `entering_fullscreen_covers_the_monitor_and_drops_the_frame` | 用工作区代替显示器 / 保留 `WS_THICKFRAME` |
//! | `focus_hides_the_status_bar_but_fullscreen_keeps_it` | 全屏也把状态栏藏掉 |
//! | `both_modes_hide_the_menu_and_toolbar` | 只改状态栏、忘了两条 chrome 带 |
//! | `escape_leaves_focus_before_fullscreen` | 先退全屏（用户会看到「专注还在、窗口先还原」） |
//! | `classic_never_has_chrome_bands` | 专注模式在 classic 下凭空造出标题行 |

#[cfg(not(test))]
use std::sync::atomic::{AtomicBool, Ordering};

use crate::chrome::ChromeRows;
use crate::chrome_mode::ChromeMode;

/// `WS_CAPTION`（= `WS_BORDER | WS_DLGFRAME`）。
pub const WS_CAPTION: u32 = 0x00C0_0000;
/// `WS_THICKFRAME`。
pub const WS_THICKFRAME: u32 = 0x0004_0000;
/// `WS_MINIMIZEBOX`。
pub const WS_MINIMIZEBOX: u32 = 0x0002_0000;
/// `WS_MAXIMIZEBOX`。
pub const WS_MAXIMIZEBOX: u32 = 0x0001_0000;
/// `WS_SYSMENU`。
pub const WS_SYSMENU: u32 = 0x0008_0000;
/// `WS_POPUP`。
pub const WS_POPUP: u32 = 0x8000_0000;
/// `WS_VISIBLE`。
pub const WS_VISIBLE: u32 = 0x1000_0000;

/// 全屏 / 专注两个开关的组合（读取时一次性取，绘制与排版用同一个值）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct State {
    /// 无边框覆盖当前显示器（`F11`）。
    pub fullscreen: bool,
    /// 只留正文（`Ctrl+Shift+F11`）。
    pub focus: bool,
}

impl State {
    /// 普通窗口。
    #[cfg_attr(not(test), allow(dead_code))]
    pub const NORMAL: Self = Self {
        fullscreen: false,
        focus: false,
    };

    /// 两条 chrome 带（菜单 / 工具栏）是否还画。
    pub fn chrome_dense(self) -> bool {
        !self.fullscreen && !self.focus
    }
}

/// 进程级开关（窗口过程与 `paint` 拿不到 `WindowRun`，与 `minimap` 同一条纪律）。
///
/// # 测试构建是线程局部
///
/// 与 `view::set_font_metrics` 同一条理由：`cargo test` 并行跑，专注 / 全屏测试
/// 不能让同时进行的像素测试看到自己的开关。生产构建仍是两个原子。
#[cfg(not(test))]
static FULLSCREEN: AtomicBool = AtomicBool::new(false);
#[cfg(not(test))]
static FOCUS: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
thread_local! {
    static FULLSCREEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static FOCUS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// 当前状态。
pub fn state() -> State {
    #[cfg(not(test))]
    let (fullscreen, focus) = (
        FULLSCREEN.load(Ordering::Relaxed),
        FOCUS.load(Ordering::Relaxed),
    );
    #[cfg(test)]
    let (fullscreen, focus) = (FULLSCREEN.with(|s| s.get()), FOCUS.with(|s| s.get()));
    State {
        fullscreen,
        focus,
    }
}

/// 装全屏开关。
pub fn set_fullscreen(on: bool) {
    #[cfg(not(test))]
    {
        FULLSCREEN.store(on, Ordering::Relaxed);
    }
    #[cfg(test)]
    {
        FULLSCREEN.with(|slot| slot.set(on));
    }
}

/// 装专注开关。
pub fn set_focus(on: bool) {
    #[cfg(not(test))]
    {
        FOCUS.store(on, Ordering::Relaxed);
    }
    #[cfg(test)]
    {
        FOCUS.with(|slot| slot.set(on));
    }
}

/// 回到普通窗口（`run_window` 每次启动都调一次；测试也用它清场）。
pub fn reset() {
    set_fullscreen(false);
    set_focus(false);
}

/// 这一帧画哪几条 chrome 带。
///
/// `classic` 恒为 [`ChromeRows::NONE`]（系统标题栏，没有自绘带）；`modern` 在
/// 全屏 / 专注下只剩标题行（窗口控件还在，用户仍能最小化 / 关闭）。
pub fn chrome_rows(mode: ChromeMode, state: State) -> ChromeRows {
    match mode {
        ChromeMode::Classic => ChromeRows::NONE,
        ChromeMode::Modern if state.chrome_dense() => ChromeRows::ALL,
        ChromeMode::Modern => ChromeRows::TITLE_ONLY,
    }
}

/// 状态栏是否可见（设置里关掉是另一条判据，两处在 `view` 里合成）。
pub fn status_bar_visible(state: State) -> bool {
    !state.focus
}

/// 标签栏是否可见（`classic` 的正文区顶条；`modern` 的标题行槽位另由 `app` 收窄）。
pub fn tab_strip_visible(state: State) -> bool {
    !state.focus
}

/// 左侧栏（树 / 大纲 / 结果 / Find All）是否可见。
pub fn left_sidebars_visible(state: State) -> bool {
    !state.focus
}

/// 菜单层是否可用（`Alt` / `F10` / 助记键的判据）。
pub fn menu_available(mode: ChromeMode, state: State) -> bool {
    mode == ChromeMode::Modern && state.chrome_dense()
}

/// `Esc` 要退的那一层（`None` = 不在任何模式里）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Escape {
    /// 退出专注模式（优先）。
    Focus,
    /// 退出全屏。
    Fullscreen,
}

/// `Esc` 的退出顺序：**先专注、后全屏**。
pub fn escape_target(state: State) -> Option<Escape> {
    if state.focus {
        Some(Escape::Focus)
    } else if state.fullscreen {
        Some(Escape::Fullscreen)
    } else {
        None
    }
}

/// 一个窗口的「可还原样子」：样式位 + **普通**矩形（不是最大化矩形）+ 最大化标记。
///
/// 普通矩形来自 `GetWindowPlacement().rcNormalPosition`：最大化状态下
/// `GetWindowRect` 给的是屏幕矩形，拿它还原等于把窗口永久放大 —— 那正是
/// 「按 F11 再退出，窗口没回到原来大小」这类 bug 的来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    /// `GWL_STYLE` 的完整样式位。
    pub style: u32,
    /// 普通（还原）矩形，屏幕坐标。
    pub rect: crate::chrome::Rect,
    /// 当前是否最大化。
    pub maximized: bool,
}

impl Placement {
    /// 一个普通窗口（测试与缺省用）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub const fn windowed(rect: crate::chrome::Rect) -> Self {
        Self {
            style: WS_CAPTION | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX
                | WS_VISIBLE,
            rect,
            maximized: false,
        }
    }
}

/// 无边框样式位：去掉 caption / 可缩放边框 / 三颗系统按钮，只留 `WS_POPUP | WS_VISIBLE`。
///
/// 保留 `WS_VISIBLE` 是必须的：`SetWindowLongPtrW` 只改样式位，`WS_VISIBLE`
/// 也在 `GWL_STYLE` 里；漏掉它窗口会在改样式那一刻消失。
pub fn borderless_style(style: u32) -> u32 {
    let stripped = style
        & !(WS_CAPTION
            | WS_THICKFRAME
            | WS_MINIMIZEBOX
            | WS_MAXIMIZEBOX
            | WS_SYSMENU);
    (stripped & !WS_POPUP) | WS_POPUP | WS_VISIBLE
}

/// 进入全屏：返回 `(要记住的原样子, 要套用的样子)`。
///
/// 要套用的样子 = 显示器**整块**矩形（不是工作区：全屏要盖住任务栏）+
/// [`borderless_style`] + 非最大化（Windows 的「最大化」会把窗口收进工作区，
/// 而全屏恰恰不能收）。
pub fn enter_fullscreen(
    current: Placement,
    monitor: crate::chrome::Rect,
) -> (Placement, Placement) {
    let full = Placement {
        style: borderless_style(current.style),
        rect: monitor,
        maximized: false,
    };
    (current, full)
}

/// 退出全屏：把记住的原样子原样交回（调用方负责 `SetWindowLongPtrW` +
/// `SetWindowPlacement` / `ShowWindow`）。
pub fn exit_fullscreen(saved: Placement) -> Placement {
    saved
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::Rect;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }

    /// 进入全屏 → 退出全屏：矩形、最大化状态、样式位**逐项**回到原值。
    #[test]
    fn fullscreen_saves_and_restores_every_field() {
        let original = Placement {
            style: WS_CAPTION | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX
                | WS_VISIBLE,
            rect: rect(120, 80, 1120, 720),
            maximized: true,
        };
        let monitor = rect(0, 0, 2560, 1440);
        let (saved, full) = enter_fullscreen(original, monitor);
        assert_eq!(saved, original, "要记住的必须是原样子");
        assert_eq!(full.rect, monitor, "全屏必须覆盖整块显示器（含任务栏区域）");
        assert!(!full.maximized, "全屏不是 Windows 的最大化");
        assert_eq!(full.style & WS_POPUP, WS_POPUP);
        assert_eq!(full.style & WS_VISIBLE, WS_VISIBLE, "改样式不能丢掉 WS_VISIBLE");
        assert_eq!(full.style & WS_THICKFRAME, 0, "全屏不能留可缩放边框");
        assert_eq!(full.style & WS_CAPTION, 0, "全屏不能留系统标题栏");
        // 退出：逐项还原（**红法**：把这里返回 `full` 或丢掉 `maximized` 都会红）。
        assert_eq!(exit_fullscreen(saved), original);
        assert!(exit_fullscreen(saved).maximized);
        assert_eq!(exit_fullscreen(saved).style, original.style);
        assert_eq!(exit_fullscreen(saved).rect, original.rect);
    }

    /// 未最大化的窗口：进入全屏再退出，矩形也一样回来。
    #[test]
    fn entering_fullscreen_covers_the_monitor_and_drops_the_frame() {
        let original = Placement::windowed(rect(80, 40, 1104, 680));
        let monitor = rect(0, 0, 1920, 1080);
        let (saved, full) = enter_fullscreen(original, monitor);
        assert_eq!(full.rect, monitor);
        assert_eq!(borderless_style(original.style) & WS_POPUP, WS_POPUP);
        assert_eq!(exit_fullscreen(saved).rect, rect(80, 40, 1104, 680));
    }

    /// 两种模式都收起菜单栏与工具栏；标题行保留给窗口控件。
    #[test]
    fn both_modes_hide_the_menu_and_toolbar() {
        let mode = ChromeMode::Modern;
        let fullscreen = State {
            fullscreen: true,
            focus: false,
        };
        let focus = State {
            fullscreen: false,
            focus: true,
        };
        for state in [fullscreen, focus] {
            let rows = chrome_rows(mode, state);
            assert_eq!(rows, ChromeRows::TITLE_ONLY, "{state:?}");
            assert!(!rows.menu && !rows.toolbar);
            assert!(!menu_available(mode, state), "菜单带没了就不能用 Alt / F10");
        }
        assert_eq!(chrome_rows(mode, State::NORMAL), ChromeRows::ALL);
        assert!(menu_available(mode, State::NORMAL));
    }

    /// 专注藏状态栏；全屏**保留**状态栏（它显示行号与缩放提示）。
    #[test]
    fn focus_hides_the_status_bar_but_fullscreen_keeps_it() {
        let fullscreen = State {
            fullscreen: true,
            focus: false,
        };
        let focus = State {
            fullscreen: false,
            focus: true,
        };
        assert!(status_bar_visible(fullscreen), "全屏仍要显示状态栏");
        assert!(!status_bar_visible(focus));
        assert!(!status_bar_visible(State {
            fullscreen: true,
            focus: true
        }));
    }

    /// 专注还把标签栏与左侧栏让出去；全屏不动它们。
    #[test]
    fn focus_hides_the_tab_strip_and_left_sidebars() {
        let fullscreen = State {
            fullscreen: true,
            focus: false,
        };
        let focus = State {
            fullscreen: false,
            focus: true,
        };
        assert!(tab_strip_visible(fullscreen));
        assert!(left_sidebars_visible(fullscreen));
        assert!(!tab_strip_visible(focus));
        assert!(!left_sidebars_visible(focus));
    }

    /// `Esc` 的阶梯：先专注、后全屏、再没有。
    #[test]
    fn escape_leaves_focus_before_fullscreen() {
        assert_eq!(escape_target(State::NORMAL), None);
        assert_eq!(
            escape_target(State {
                fullscreen: true,
                focus: true
            }),
            Some(Escape::Focus)
        );
        assert_eq!(
            escape_target(State {
                fullscreen: true,
                focus: false
            }),
            Some(Escape::Fullscreen)
        );
        assert_eq!(
            escape_target(State {
                fullscreen: false,
                focus: true
            }),
            Some(Escape::Focus)
        );
    }

    /// classic 一条自绘带都没有：专注 / 全屏也不能凭空造出标题行。
    #[test]
    fn classic_never_has_chrome_bands() {
        for state in [
            State::NORMAL,
            State {
                fullscreen: true,
                focus: false,
            },
            State {
                fullscreen: false,
                focus: true,
            },
            State {
                fullscreen: true,
                focus: true,
            },
        ] {
            assert_eq!(
                chrome_rows(ChromeMode::Classic, state),
                ChromeRows::NONE,
                "{state:?}"
            );
            assert!(!menu_available(ChromeMode::Classic, state));
        }
    }

    /// 进程级开关：`reset` 之后是普通窗口；两个开关可组合、互不覆盖。
    ///
    /// 取 `with_cell_test()` 的进程级门：全屏 / 专注是**进程级**状态，与 `app`
    /// 的专注 / 全屏测试并行跑会互相覆盖。
    #[test]
    fn the_runtime_switches_compose() {
        let gate = crate::app::test_gate::with_cell_test();
        // 进程级状态：测试自己还原，避免污染并行的 chrome 测试。
        let saved = state();
        reset();
        assert_eq!(state(), State::NORMAL);
        set_fullscreen(true);
        assert!(state().fullscreen && !state().focus);
        set_focus(true);
        assert!(state().fullscreen && state().focus, "两个开关可组合");
        set_fullscreen(false);
        assert!(!state().fullscreen && state().focus);
        set_fullscreen(saved.fullscreen);
        set_focus(saved.focus);
        drop(gate);
    }
}
