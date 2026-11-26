//! `console` 的单测：四种启动方式 → 三种计划。
//!
//! 这里**只测纯判据**（[`super::plan`]）。`AttachConsole` / `CONOUT$` / `NUL`
//! 那三步只能在真进程上验 —— 它们的证据是模块文档里那张实测表，以及
//! `run.ps1` 里「重定向仍可捕获」的那几条命令。

use super::*;

/// 双击：没有控制台、也没有句柄 → **借父控制台**（借不到就接 `NUL`）。
#[test]
fn a_double_click_has_no_console_and_no_handles() {
    assert_eq!(plan(false, StdioKind::Missing), Plan::AttachParent);
}

/// 从 `cmd` / PowerShell 直接敲：句柄是控制台的，但进程没有控制台 →
/// 必须 `AttachConsole` 才能写到那上面去。
#[test]
fn a_console_handle_without_an_attached_console_still_asks_for_the_parent() {
    assert_eq!(plan(false, StdioKind::Console), Plan::AttachParent);
}

/// 重定向 / 管道：调用方要抓输出 —— **绝不**换成控制台。
///
/// 这条是「加了功能反而坏了原有用法」的守卫：若把 `Pipe` / `Disk` 也判成
/// `AttachParent`，`editor.exe > out.txt` 会得到一个空文件。
#[test]
fn redirection_wins_over_borrowing_a_console() {
    for kind in [StdioKind::Pipe, StdioKind::Disk] {
        assert_eq!(
            plan(false, kind),
            Plan::Keep,
            "{kind:?}：重定向必须原样保留"
        );
        assert_eq!(plan(true, kind), Plan::Keep, "{kind:?}：控制台子系统下同样保留");
    }
}

/// 已经有控制台（控制台子系统的构建：`cargo run` / 调试）：什么都不做。
#[test]
fn an_own_console_is_never_touched() {
    for kind in [
        StdioKind::Missing,
        StdioKind::Console,
        StdioKind::Pipe,
        StdioKind::Disk,
        StdioKind::Other,
    ] {
        assert_eq!(plan(true, kind), Plan::Keep, "{kind:?}");
    }
}

/// `is_redirected` 就是「调用方要抓输出」—— 只有 `Pipe` / `Disk` 两档。
#[test]
fn only_pipes_and_files_count_as_redirected() {
    assert!(StdioKind::Pipe.is_redirected());
    assert!(StdioKind::Disk.is_redirected());
    for kind in [StdioKind::Missing, StdioKind::Console, StdioKind::Other] {
        assert!(!kind.is_redirected(), "{kind:?} 不是重定向");
    }
}

/// 名字是诊断输出的一部分（`--stdio-probe` 与日志），改它要同步改文档。
#[test]
fn names_are_stable() {
    assert_eq!(StdioKind::Missing.name(), "missing");
    assert_eq!(StdioKind::Console.name(), "console");
    assert_eq!(StdioKind::Pipe.name(), "pipe");
    assert_eq!(StdioKind::Disk.name(), "disk");
    assert_eq!(StdioKind::Other.name(), "other");
}
