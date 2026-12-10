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

/// `>nul`（`NUL` 是字符设备，但不是控制台）：**绝不**借控制台。
///
/// 这一条钉住 2026-12-10 那个真缺陷：旧判据把 `NUL` 当 `Console`，于是
/// `editor.exe >nul` 照样 `AttachConsole`，进程被拴在终端上，关终端即被静默杀掉。
#[test]
fn the_null_device_never_borrows_a_console() {
    assert_eq!(plan(false, StdioKind::Null), Plan::Keep);
    assert_eq!(plan(true, StdioKind::Null), Plan::Keep);
}

/// 已经有控制台（控制台子系统的构建：`cargo run` / 调试）：什么都不做。
#[test]
fn an_own_console_is_never_touched() {
    for kind in [
        StdioKind::Missing,
        StdioKind::Console,
        StdioKind::Pipe,
        StdioKind::Disk,
        StdioKind::Null,
        StdioKind::Other,
    ] {
        assert_eq!(plan(true, kind), Plan::Keep, "{kind:?}");
    }
}

/// `is_redirected` 就是「调用方要抓输出」—— `Pipe` / `Disk` / `Null` 三档。
///
/// `Null` 算进来的理由：`>nul` 是「我不要看输出」的明确表达，
/// 按「重定向」处理才不会去借控制台（见 `the_null_device_never_borrows_a_console`）。
#[test]
fn only_pipes_files_and_the_null_device_count_as_redirected() {
    assert!(StdioKind::Pipe.is_redirected());
    assert!(StdioKind::Disk.is_redirected());
    assert!(StdioKind::Null.is_redirected());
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
    assert_eq!(StdioKind::Null.name(), "null");
    assert_eq!(StdioKind::Other.name(), "other");
}

/// 控制台事件日志真的会落盘（关终端时那 5 秒里唯一的证据）。
#[cfg(windows)]
#[test]
fn the_console_trace_appends_a_line() {
    // 与 `save` 那一族同样的约定：测试临时文件写在仓库的 `.pdc-tmp/` 下，
    // **不碰** `%TEMP%`（有的环境把它设成不可写的受控目录）与真实 `%LOCALAPPDATA%`。
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../.pdc-tmp/console")
        .join(format!("trace-{}", std::process::id()));
    let path = dir.join("console.log");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("测试目录必须能建（失败说明环境/路径有问题）");

    super::imp::trace_to(Some(&path), "probe line");

    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("trace 必须写出文件，path={} err={e}", path.display()));
    assert!(text.contains("probe line"), "实际内容：{text:?}");
    assert!(text.contains("pid="), "每行要带 pid 才能对上进程：{text:?}");

    // 第二次是**追加**，不是覆盖 —— 一次会话里会有多条事件。
    super::imp::trace_to(Some(&path), "second line");
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(text.lines().count(), 2, "实际内容：{text:?}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 没有目标路径时安静地什么都不做（`%LOCALAPPDATA%` 缺失 / 盘只读）。
#[cfg(windows)]
#[test]
fn the_console_trace_tolerates_a_missing_path() {
    super::imp::trace_to(None, "nowhere");
}

/// 脱离控制台的判据：**只有两种情况不脱离**。
///
/// 这条钉住「`code .` 那种体验」的前提：开窗之后进程不再属于启动它的终端。
#[test]
fn the_editor_detaches_from_a_borrowed_console() {
    // 借来的控制台（终端里启动）→ 脱离。
    assert!(should_detach(false, false));
    // 自己的控制台（控制台子系统的构建：`cargo run` / 调试）→ 不动，
    // 否则 `FreeConsole` 会把那个控制台窗口一起收掉。
    assert!(!should_detach(true, false));
    // 逃生门：想在终端里继续看输出。
    assert!(!should_detach(false, true));
    assert!(!should_detach(true, true));
}
