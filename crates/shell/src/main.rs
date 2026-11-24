//! ProjectDocs 命令入口。
//!
//! # 本阶段的范围（R2）
//!
//! **真的弹出一个窗口**，并且**第一帧在 T1 预算内**（进程创建 → 首帧提交 ≤ 60 ms；
//! 本机地板 48 ms）。启动顺序、T1 打点、两种分层顺序的对比都在 [`app`] 里。
//!
//! R1 的那句不可妥协的断言仍然成立，而且现在有了肉眼可见的证据：
//!
//! > **打开一个文件的时间与文件大小无关。**
//!
//! # 启动路径纪律（SPEC §7.1 / 调研报告 T1）
//!
//! - `main` 第一行取 [`Instant`] 作为 `proc_start`，之后不做任何「探测型」系统调用。
//! - 不注册任何全局构造器，不在 `main` 之前跑逻辑。
//! - 只有真的需要时才分配；`--help`/`--version` 走 `print!` + 常量。
//! - **不引 clap**：其构建器与解析表都发生在启动路径上。
//! - **不在启动路径枚举字体 / 显示器 / 读注册表主题**（SPEC §7.1）。
//!
//! # 退出码
//!
//! | 码 | 含义 |
//! |---|---|
//! | 0 | 正常（含 `--help` / `--version` / 关窗退出） |
//! | 1 | 打开失败（不存在、是目录、打开后被改动……） |
//! | 2 | 参数错误（未知选项） |
//! | 3 | 窗口创建失败（平台层错误） |

use std::process::ExitCode;
use std::time::Instant;

use projectdocs_core::StartupTrace;

mod app;
mod args;
mod cli;
mod dirty;
mod index_worker;
mod open;
mod scroll;
mod target;
mod view;

use args::Action;

/// 参数错误退出码（与常见 CLI 约定一致：2 = 用法错误）。
const EXIT_USAGE: u8 = 2;
/// 运行期失败退出码（打开失败）。
const EXIT_FAILURE: u8 = 1;
/// 窗口创建失败（平台不可用 / Win32 调用失败）。
const EXIT_NO_WINDOW: u8 = 3;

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
            // 窗口路径自己负责「首帧提交后」打印报告（`--startuptime` 在窗口模式下
            // 的含义是「首帧提交后报一次」，而不是「进程退出前报」）。
            code = run(values, &parsed, &mut trace);
            if !parsed.startuptime && code == ExitCode::SUCCESS {
                return code;
            }
            return code;
        }
    }

    // 写 stderr：报告是诊断信息，不能污染 `--version` 的 stdout（脚本要解析它）。
    if parsed.startuptime {
        trace.mark("exit");
        eprint!("{}", trace.report());
    }

    code
}

/// 打开参数里给出的文件并显示窗口。返回进程退出码。
fn run(values: &[String], parsed: &args::ParsedArgs, trace: &mut StartupTrace) -> ExitCode {
    // 只取第一个非选项参数作为文件目标。多文件/分屏是 R7 的事。
    let Some(raw) = values.iter().find(|v| !v.starts_with('-')) else {
        // 没有文件参数：报用法（双击运行的用户），退出 0。
        cli::report_no_file();
        trace.mark("no_file");
        if parsed.startuptime {
            trace.mark("exit");
            eprint!("{}", trace.report());
        }
        return ExitCode::SUCCESS;
    };

    let t = target::split(raw);

    // 第一个文件之外的其它位置参数：本阶段忽略（`--diff`/分屏属于 R7）。
    let extras: Vec<String> = values
        .iter()
        .filter(|v| !v.starts_with('-') && v.as_str() != t.path)
        .cloned()
        .collect();
    if !extras.is_empty() {
        cli::report_ignored(&extras);
    }

    let title = format!("ProjectDocs — {}", t.path);
    let layer = app::Layer::from_env();

    match app::run_window(
        &title,
        layer,
        parsed.readonly,
        !parsed.no_index,
        parsed.tier,
        t.path,
        trace,
    ) {
        Ok(run) => {
            // `--startuptime`：在首帧提交**之后**写到 stderr，然后继续进消息循环。
            // 这是 R2 对 `--startuptime` 的新语义 —— 它不是退出前的总结，
            // 而是「T1 到了多少」的那一次读数。
            if parsed.startuptime {
                eprint!("{}", startup_report(&run, trace));
            }

            if parsed.quit_after_first_frame {
                // 基准用：提交首帧就退，进程退出即一次完整样本。
                // 退出码仍然如实反映「首帧到底画没画」，以及「文件到底打开没有」——
                // 基准据此统计 painted/failed，而不是自己猜 stderr 里有没有某个字符串。
                trace.mark("quit_after_first_frame");
                if run.opened.error.is_some() {
                    return ExitCode::from(EXIT_FAILURE);
                }
                if !run.painted {
                    eprintln!("editor: 首帧未绘制成功（draw_frame 失败或状态栏为空）");
                    return ExitCode::from(EXIT_FAILURE);
                }
                return ExitCode::SUCCESS;
            }

            // ── ⑧ 消息循环（SPEC §4「窗口与事件循环」）──────────────────
            //
            // R4：索引在后台跑。主线程在**消息循环的空闲点**检查它是否完成 ——
            // 不轮询、不 sleep、不阻塞：`GetMessageW` 在等待输入时也让出 CPU。
            // 完成时把行数回填状态栏，并且**只重绘状态栏那一条矩形**。
            let mut run = run;

            // ── R5：`--goto-line N` = 打开后立刻按 Ctrl+G 输入 N 再回车 ────
            //
            // 走的是与键盘**完全相同**的路径（`ScrollRequest::ToLine`），所以用它
            // 截出来的图能证明 `Ctrl+G` 可用；而「启动时直接把 top_line 设成 N」那种
            // 做法是另一条路径，截出来的图什么也证明不了。
            if parsed.goto_end {
                app::apply_scroll(run.hwnd, &mut run, scroll::ScrollRequest::ToEnd);
                projectdocs_platform::repaint_now(run.hwnd);
            }
            if let Some(line) = parsed.goto_line {
                app::apply_scroll(
                    run.hwnd,
                    &mut run,
                    scroll::ScrollRequest::ToLine(line.saturating_sub(1)),
                );
                // 同步走一遍 `WM_PAINT`：截图脚本等的是「窗口已画出目标行」，
                // 而不是「消息队列里排着一个 WM_PAINT」。
                projectdocs_platform::repaint_now(run.hwnd);
            }

            let code = projectdocs_platform::MessageLoop::run_with_pump(|_msg| {
                // R4：`WM_TIMER` 只置了一个标志；真正的轮询在这里做（此时
                // `run` 是本函数的局部变量，可以安全地可变借用）。
                if app::take_index_timer_hit() {
                    app::poll_index(run.hwnd, &mut run, trace);
                }
                // R5：窗口过程把滚动/跳转/输入条动作投进邮箱，真正的读取与重排在这里做。
                //
                // 循环到空为止：一次按键可能产生多个动作（例如「输入 3 个数字」
                // 是三条 `WM_CHAR`），而且每个动作都可能再投后续动作。
                // 每个动作内部都是**有界**的（≤ 128 KiB 读取 + 一次重绘），
                // 所以这个循环不会把主线程拖住。
                let hwnd = run.hwnd;
                while let Some(op) = app::take_op() {
                    app::run_op(hwnd, &mut run, op);
                }
            });
            trace.mark("message_loop_exit");
            // 打开失败时窗口仍然显示（把原因写在正文区），但**退出码必须如实反映失败** ——
            // 否则脚本里 `editor 不存在的文件 && echo ok` 会骗人（SPEC §9.2 的退出码契约）。
            if run.opened.error.is_some() {
                return ExitCode::from(EXIT_FAILURE);
            }
            ExitCode::from(u8::try_from(code).unwrap_or(0))
        }
        Err(e) => {
            eprintln!("editor: {e}");
            eprintln!("  请检查路径是否存在、是否有读取权限。");
            ExitCode::from(EXIT_NO_WINDOW)
        }
    }
}

/// `--startuptime` 在窗口路径上的报告：trace 明细 + 一行结论。
///
/// 结论行刻意用与 `open` 基准相同的键名（`t1_us` 等），这样人眼和脚本读的都是同一套名词。
fn startup_report(run: &app::WindowRun, trace: &StartupTrace) -> String {
    let mut out = String::with_capacity(1200);
    out.push_str(&trace.report());
    let t1 = trace
        .us_at(app::TRACE_FIRST_FRAME_COMMITTED)
        .unwrap_or_default();
    out.push_str(&format!(
        "T1 {} µs（layer={}, shown {} µs, first_paint {} µs, committed={}, dpi={}）\n",
        t1,
        run.layer.name(),
        trace.us_at(app::TRACE_WINDOW_SHOWN).unwrap_or(0),
        trace.us_at(app::TRACE_FIRST_PAINT).unwrap_or(0),
        run.committed,
        run.dpi_ok,
    ));
    // R3 的核心数字：首屏切分 + 布局。它必须与文件大小无关（只读 64 KiB）。
    // R7 追加两项：档位（SPEC §8.2）与「首屏里有没有超长行」（§8.3）。
    out.push_str(&format!(
        "first_screen_layout {} µs（读 {} 字节 / 排 {} 行 / 切出 {} 行 / 空文件={} / 后续还有内容={} / 档位={} / 超长行={}）\n",
        run.opened.layout_us,
        run.opened.view.bytes_read(),
        run.opened.view.rows().len(),
        run.opened.view.scanned_lines(),
        run.opened.view.is_empty(),
        run.opened.view.more_follows(),
        run.opened.tier.ascii(),
        run.opened.view.long_lines(),
    ));
    // 中文字形是否真的被解析出来：状态栏码元数应与 UTF-16 长度一致，宽度 > 0。
    // 正文行数 > 0 则是「真的画了文件内容」的证据。
    out.push_str(&format!(
        "status_bar units={} width={}px body_h={}px\n",
        run.first_frame.status_units, run.first_frame.status_width_px, run.first_frame.body_height,
    ));
    out.push_str(&format!(
        "text text_rows={} cols_per_row={} char_w={}px gutter={}px\n",
        run.first_frame.text_rows,
        run.first_frame.columns_per_row,
        run.first_frame.char_width_px,
        run.first_frame.gutter_width,
    ));
    out
}

/// `文件:行:列` 的起始行（转成 0 基）。
///
/// R2 不跳转（没有正文渲染），但目标解析已是 CLI 契约的一部分（SPEC §9.2）。
#[cfg(test)]
fn initial_position(t: &target::Target<'_>) -> Option<projectdocs_core::LineNo> {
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
    fn open_still_marks_r1_stages() {
        let dir = std::env::temp_dir().join("projectdocs-r2-shell-main");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("marks-{}.bin", std::process::id()));
        std::fs::write(&path, b"line1\nline2\n").unwrap();

        let mut trace = StartupTrace::new(Instant::now());
        let report = open::open_owned(path.to_str().unwrap(), Default::default(), &mut trace)
            .map(|(r, _doc)| r);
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
