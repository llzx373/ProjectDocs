//! ProjectDocs 命令入口。
//!
//! # 本阶段的范围（R0）
//!
//! 只做「解析参数 → 输出 → 退出」。不建窗口、不读文件、不渲染。
//! 但有一件事从第一天就必须对：**启动路径的形状**。
//!
//! # 启动路径纪律（SPEC §7.1 / 调研报告 T1）
//!
//! - `main` 第一行取 [`Instant`] 作为 `proc_start`，之后不做任何「探测型」系统调用。
//! - 不注册任何全局构造器，不在 `main` 之前跑逻辑。
//! - 只有真的需要时才分配；`--help`/`--version` 走 `print!` + 常量。
//! - **不引 clap**：其构建器与解析表都发生在启动路径上，而参数集合在 SPEC §9.2 已固定。
//!
//! # 退出码
//!
//! | 码 | 含义 |
//! |---|---|
//! | 0 | 正常（含 `--help` / `--version`） |
//! | 2 | 参数错误（未知选项） |

use std::process::ExitCode;
use std::time::Instant;

use projectdocs_core::{LineNo, StartupTrace};

mod args;
mod cli;
mod target;

use args::Action;

/// 参数错误退出码（与常见 CLI 约定一致：2 = 用法错误）。
const EXIT_USAGE: u8 = 2;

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
            report_targets(values);
            trace.mark("ignored_ack");
        }
    }

    // 写 stderr：报告是诊断信息，不能污染 `--version` 的 stdout（脚本要解析它）。
    if parsed.startuptime {
        trace.mark("exit");
        eprint!("{}", trace.report());
    }

    ExitCode::SUCCESS
}

/// 把被忽略的参数分类成「文件目标」与「选项」，顺便让 `u64` 坐标类型真的被用到一次。
///
/// R0 到此为止：认出来、报出来、不打开。R1 把这里换成 `Document::open`。
fn report_targets(values: &[String]) {
    let mut targets = Vec::new();
    let mut options = Vec::new();
    for v in values {
        if v.starts_with('-') {
            options.push(v.as_str());
            continue;
        }
        targets.push(target::split(v));
    }

    if targets.is_empty() && options.is_empty() {
        cli::report_ignored(values);
        return;
    }

    eprintln!("editor {}（R0 脚手架）：尚未实现打开与渲染。", cli::VERSION);
    for t in &targets {
        let pos: Option<LineNo> = t.line;
        match (pos, t.col) {
            (Some(l), Some(c)) => eprintln!("  目标文件：{}（行 {l}，列 {c}）", t.path),
            (Some(l), None) => eprintln!("  目标文件：{}（行 {l}）", t.path),
            _ => eprintln!("  目标文件：{}", t.path),
        }
    }
    for o in options {
        eprintln!("  已忽略选项：{o}");
    }

    // 诊断：参数里夹了换行，几乎总是「把文件内容当参数传了进来」—— 这恰好是 R0
    // 最该提前抓住的误用。扫描零 I/O、零分配（projectdocs-text 的纯 Rust 字节扫描）。
    let stats = args::scan_arg_bytes(values);
    if stats.eol_total() > 0 {
        eprintln!(
            "  注意：参数含 {} 处换行（{} 字节），看起来像把文件内容直接传了进来；请传文件路径。",
            stats.eol_total(),
            stats.bytes
        );
    }
    eprintln!("打开文件与渲染将在 R1/R2 实现。");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_are_reportable_without_panicking() {
        report_targets(&["a.txt:12:3".to_string(), "--json".to_string()]);
        report_targets(&[]);
    }
}
