//! ProjectDocs 命令入口。
//!
//! # 本阶段的范围（R1）
//!
//! **真的把文件打开**：`Document::open` → 报一行诊断 → 退出。
//!
//! 没有窗口、没有渲染、没有行索引 —— 那些是 R2–R4。本阶段唯一要证明的东西是那句
//! 不可妥协的断言：
//!
//! > **打开一个文件的时间与文件大小无关。**
//!
//! 所以这里**刻意只做一件事**：打开。任何「顺便」做的事（数行数、建索引、读全文）
//! 都会让 `--startuptime` 的数字变脏，而那个数字正是本阶段唯一的产出。
//!
//! # 启动路径纪律（SPEC §7.1 / 调研报告 T1）
//!
//! - `main` 第一行取 [`Instant`] 作为 `proc_start`，之后不做任何「探测型」系统调用。
//! - 不注册任何全局构造器，不在 `main` 之前跑逻辑。
//! - 只有真的需要时才分配；`--help`/`--version` 走 `print!` + 常量。
//! - **不引 clap**：其构建器与解析表都发生在启动路径上。
//!
//! # 退出码
//!
//! | 码 | 含义 |
//! |---|---|
//! | 0 | 正常（含 `--help` / `--version` / 成功打开） |
//! | 1 | 打开失败（不存在、是目录、打开后被改动……） |
//! | 2 | 参数错误（未知选项） |

use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use projectdocs_core::{LineNo, OpenOptions, StartupTrace};

mod args;
mod cli;
mod open;
mod target;

use args::Action;

/// 参数错误退出码（与常见 CLI 约定一致：2 = 用法错误）。
const EXIT_USAGE: u8 = 2;
/// 运行期失败退出码（打开失败）。
const EXIT_FAILURE: u8 = 1;

fn main() -> ExitCode {
    // 必须是 main 的第一条语句：这之前的耗时属于加载器，本记录器测不到。
    let proc_start = Instant::now();

    let mut trace = StartupTrace::new(proc_start);
    trace.mark("main_enter");

    let parsed = match args::parse(std::env::args_os().skip(1)) {
        Ok(p) => p,
        Err(e) => {
            // 参数错误也走 trace，这样 --startuptime 能解释「为什么慢」。
            eprintln!("editor: {e}");
            eprintln!("用 `editor --help` 查看用法。");
            return ExitCode::from(EXIT_USAGE);
        }
    };
    trace.mark("args_parsed");

    let mut code = ExitCode::SUCCESS;
    match &parsed.action {
        Action::Help => {
            cli::print_help();
            trace.mark("help_printed");
        }
        Action::Version => {
            cli::print_version();
            trace.mark("version_printed");
        }
        Action::Ignored(values) => {
            code = run(values, parsed.readonly, &mut trace);
        }
    }

    // 写 stderr：报告是诊断信息，不能污染 `--version` 的 stdout（脚本要解析它）。
    if parsed.startuptime {
        trace.mark("exit");
        eprint!("{}", trace.report());
    }

    code
}

/// 打开参数里给出的文件并报告耗时。返回进程退出码。
///
/// R1 到此为止：**打开完就退出**。窗口与渲染在 R2 接管。
fn run(values: &[String], readonly: bool, trace: &mut StartupTrace) -> ExitCode {
    // 只取第一个非选项参数作为文件目标。R1 只需要第一个：多文件/分屏是 R7 的事，
    // 现在为它做任何准备都是空转。
    let Some(raw) = values.iter().find(|v| !v.starts_with('-')) else {
        // 没有文件参数：报用法（双击运行的用户），退出 0。
        cli::report_no_file();
        trace.mark("no_file");
        return ExitCode::SUCCESS;
    };

    let t = target::split(raw);
    let options = OpenOptions::new().read_only(readonly);

    // 第一个文件之外的其它位置参数：本阶段忽略（`--diff`/分屏属于 R7）。
    let extras: Vec<String> = values
        .iter()
        .filter(|v| !v.starts_with('-') && v.as_str() != t.path)
        .cloned()
        .collect();
    if !extras.is_empty() {
        cli::report_ignored(&extras);
    }

    match open::open_and_report(t.path, options, trace) {
        Ok(report) => {
            // 行/列定位是 CLI 契约（SPEC §9.2），R1 还不跳转，但把它算出来能顺便
            // 验证 `文件:行:列` 解析在真实路径上也没问题。
            if let Some(line) = initial_position(&t) {
                eprintln!("  （将定位到第 {} 行，R3 渲染后生效）", line + 1);
            }
            report.print(Path::new(t.path));
            ExitCode::SUCCESS
        }
        Err((path, err)) => {
            eprintln!("editor: 无法打开 {path}");
            eprintln!("  {err}");
            // 给最常见的两种失败各一句可操作的提示，而不是让用户去猜。
            if matches!(*err, projectdocs_core::CoreError::FileChanged { .. }) {
                eprintln!(
                    "  文件在打开过程中被其他程序改动；请确认没有别的编辑器/构建任务在写它。"
                );
            } else {
                eprintln!("  请检查路径是否存在、是否有读取权限。");
            }
            ExitCode::from(EXIT_FAILURE)
        }
    }
}

/// `文件:行:列` 的起始行（转成 0 基）。
///
/// R1 不跳转（没有渲染），但目标解析已是 CLI 契约的一部分（SPEC §9.2）。
fn initial_position(t: &target::Target<'_>) -> Option<LineNo> {
    t.line.map(|l| l.saturating_sub(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use projectdocs_core::{
        FIRST_SCREEN_BYTES, TRACE_DOC_READY, TRACE_FIRST_SCREEN_SCAN, TRACE_MAP_OPEN,
    };

    #[test]
    fn initial_position_is_zero_based() {
        let t = target::split("a.txt:12:3");
        assert_eq!(initial_position(&t), Some(11));
        let t = target::split("a.txt");
        assert_eq!(initial_position(&t), None);
    }

    #[test]
    fn r1_marks_are_present_after_open() {
        let dir = std::env::temp_dir().join("projectdocs-r1-shell-main");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("marks-{}.bin", std::process::id()));
        std::fs::write(&path, b"line1\nline2\n").unwrap();

        let mut trace = StartupTrace::new(Instant::now());
        let report = open::open_and_report(path.to_str().unwrap(), OpenOptions::new(), &mut trace);
        assert!(report.is_ok(), "{report:?}");
        assert!(trace.us_at(TRACE_MAP_OPEN).is_some());
        assert!(trace.us_at(TRACE_DOC_READY).is_some());
        assert!(trace.us_at(TRACE_FIRST_SCREEN_SCAN).is_some());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn rust_marks_constants_match_expected_names() {
        // 标记名是跨工具契约（--startuptime、benches/open）：不可随意改名。
        assert_eq!(TRACE_MAP_OPEN, "map_open");
        assert_eq!(TRACE_DOC_READY, "doc_ready");
        assert_eq!(TRACE_FIRST_SCREEN_SCAN, "first_screen_scan");
        assert_eq!(FIRST_SCREEN_BYTES, 64 * 1024);
    }
}
