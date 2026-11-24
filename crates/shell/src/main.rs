//! ProjectDocs 命令入口。
//!
//! # 本阶段的范围（R8 收尾）
//!
//! **只读浏览**：真的弹出窗口、真的能滚动/跳转、能打开 1 GiB 与单行 100 MB 的文件。
//! R8 把 SPEC §9.2 的命令行接口补齐（`文件:行:列` / `--wait` / `--json` / `--diff`
//! 的明确报错），并把 R1–R7 的数字汇编成 `research/phase-1/RESULTS.md`。
//!
//! # 启动路径纪律（SPEC §7.1 / 调研报告 T1）
//!
//! - `main` 第一行取 [`Instant`] 作为 `proc_start`，之后不做任何「探测型」系统调用。
//! - 不注册任何全局构造器，不在 `main` 之前跑逻辑。
//! - 只有真的需要时才分配；`--help`/`--version` 走 `print!` + 常量。
//! - **不引 clap**：其构建器与解析表都发生在启动路径上。
//! - **不在启动路径枚举字体 / 显示器 / 读注册表主题**（SPEC §7.1）。
//!
//! # 退出码（`--help` 里那张表就是这张表）
//!
//! | 码 | 含义 |
//! |---|---|
//! | 0 | 正常（含 `--help` / `--version` / 关窗退出） |
//! | 1 | 打开失败（不存在、是目录、打开后被改动……） |
//! | 2 | 参数错误（未知选项、缺取值、`--diff` 操作数个数不对） |
//! | 3 | 未实现的功能（本阶段只有 `--diff`） |
//! | 4 | 窗口创建失败（平台层错误） |
//!
//! **`--json` 时退出码不变** —— JSON 是输出版式，不是另一套语义。脚本可以既读
//! `exit_code` 字段又看进程退出码，两者永远一致（[`report::RunMetrics::exit_code`]）。

use std::process::ExitCode;
use std::time::Instant;

use projectdocs_core::StartupTrace;

mod app;
mod args;
mod caret;
mod clipboard;
mod close;
mod cli;
mod dirty;
mod editor;
// **0.3**：Markdown 强调（粗体 / 斜体）在绘制层**只能靠颜色** —— 这条限制的
// 可执行断言（纯 `#[cfg(test)]`，零运行时、零 GDI 调用）。见该文件的模块文档。
mod emphasis_draw;
// **P8**：高亮引擎与绘制之间的桥（纯逻辑，可单测 —— 不碰 GDI）。
mod highlight_bridge;
// **0.2**：`Tab` / `Shift+Tab` 的缩进策略（纯函数，可单测 —— 不碰 Win32）。
mod indent;
mod index_worker;
mod open;
mod recovery;
mod report;
mod save_worker;
mod savedialog;
mod scroll;
// **P7**：搜索/替换条的状态机（纯逻辑，与 Win32 无关 —— 见模块文档）。
mod search_panel;
mod target;
// **批次 0.4（FR-4.4）**：整套主题 = 语法色（`highlight::Colours`）+ 界面色
// （本模块的 `UiColours`）。分层论证见该模块文档 —— 一句话：界面色描述的是
// 编辑器 chrome（`FillRect` 的矩形），不是语法，所以它属于 shell。
mod theme;
mod view;

use args::{Action, ParsedArgs};

/// 版本号（与 `[workspace.package] version` 同源）。
const VERSION: &str = cli::VERSION;

/// 未命名文档的标题。
///
/// 双击启动（没有文件）时用它。刻意**不**伪装成一个文件名 ——
/// 用户第一次「保存」时会走到系统对话框，标题变成真实文件名。
const UNTITLED_TITLE: &str = "无标题";

/// `stdout` 是否被重定向到文件/管道（即调用者是一个脚本）。
///
/// # 实测出来的四种情形（本机逐一验证过）
///
/// | 启动方式 | 句柄值 | `GetFileType` | 结论 |
/// |---|---|---|---|
/// | 资源管理器双击（无任何标准句柄） | **0xc (=12)** | **3**（假象！） | 交互式 |
/// | 从 cmd / PowerShell 直接敲 | 真实控制台句柄 | 2 (CHAR) | 交互式 |
/// | `editor > out.txt` | 真实文件句柄 | 1 (DISK) | 脚本式 |
/// | `editor \| more` | 真实管道句柄 | 3 (PIPE) | 脚本式 |
///
/// # 为什么不能只看 `GetFileType`
///
/// 双击启动时进程**没有继承任何标准句柄**，Windows 的 `GetStdHandle(STD_OUTPUT_HANDLE)`
/// 返回的是**伪值 12**（就是 `STD_OUTPUT_HANDLE` 这个常量本身，值为 -11 的绝对值相关
/// 哨兵），而对它调 `GetFileType` **返回 3** —— 跟「真的接了一个管道」一模一样。
/// 这就是「不是 2 就算重定向」那版把双击判成脚本、用户那边依然闪退的原因。
///
/// # 为什么也不能只用 `GetHandleInformation`
///
/// 实测：`GetHandleInformation(12)` **返回 True**（伪值 12 会被当作有效句柄
/// 接受，flags=0）。所以「句柄有效」这条检查也挡不住它。
///
/// # 最终判据
///
/// ① `0` / `-1`（NULL / INVALID_HANDLE_VALUE）→ 无句柄 → 交互式；
/// ② `12` 这个哨兵值 → 从未设置过标准输出 → 交互式；
/// ③ 其余：`GetFileType` 为 DISK(1)/PIPE(3) → 脚本式，否则（控制台 CHAR=2）交互式。
///
/// 非 Windows 恒 `true`（没有窗口路径，行为退回「打印用法」）。
#[cfg(windows)]
fn is_stdout_redirected() -> bool {
    use std::os::windows::io::AsRawHandle;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileType(h: *mut core::ffi::c_void) -> u32;
    }

    let handle = std::io::stdout().as_raw_handle();
    let raw = handle as isize;

    // ① 没有句柄。
    if raw == 0 || raw == -1 {
        return false;
    }
    // ② 哨兵 12：`STD_OUTPUT_HANDLE` 常量本身。
    //
    // 它在「进程没有任何标准句柄」时由 `GetStdHandle` 原样返回（Windows 的
    // 伪句柄约定），`GetFileType(12)` 会误报成 PIPE(3)。必须显式排除。
    if raw == 12 {
        return false;
    }

    // ③ 有效句柄才看类型：DISK(1) / PIPE(3) 才是脚本式重定向。
    // SAFETY: 只查询类型，不解引用、不转移所有权。
    let kind = unsafe { GetFileType(handle.cast()) };
    matches!(kind, 1 | 3)
}

#[cfg(not(windows))]
fn is_stdout_redirected() -> bool {
    true
}

/// 为「无标题文档」造一个空的临时文件，返回其路径。
///
/// # 为什么不用 `std::env::temp_dir()`
///
/// **双击启动时它会失败**（实测：`os error 5 拒绝访问`）。原因不在权限：
/// 双击的进程没有继承任何标准句柄，而 `std::env::temp_dir()` 在 Windows 上
/// 走 `GetTempPath2W`，那条路径在「没有有效 stdio 句柄」的进程里会失败。
/// 这正是「双击打开 → 报错 → 退出」这条链上的最后一环。
///
/// 所以这里按顺序试几个**确定存在且可写**的位置：
///   ① 显式读 `TEMP` / `TMP` 环境变量（不经过 `temp_dir()`）；
///   ② 用户主目录下的 `.projectdocs`；
///   ③ 程序自身所在目录（便携运行时的合理去处）。
///
/// 三个都不行才报错 —— 那时确实没有地方可写，退回打印用法是诚实的。
fn make_untitled_file() -> Result<String, std::io::Error> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let name = format!("projectdocs-untitled-{}-{stamp}.txt", std::process::id());

    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    // ① 环境变量（比 `temp_dir()` 更直接，不依赖 stdio 句柄）
    for key in ["TEMP", "TMP"] {
        if let Some(v) = std::env::var_os(key) {
            if !v.is_empty() {
                candidates.push(std::path::PathBuf::from(v));
            }
        }
    }
    // ② 用户主目录
    if let Some(home) = std::env::var_os("USERPROFILE") {
        if !home.is_empty() {
            candidates.push(std::path::PathBuf::from(home).join(".projectdocs"));
        }
    }
    // ③ 程序所在目录
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.to_path_buf());
        }
    }

    let mut last_err: Option<std::io::Error> = None;
    for dir in candidates {
        // 目录可能不存在（第 ② 个候选）；建出来再试。
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(&name);
        match std::fs::File::create(&path) {
            Ok(_) => return Ok(path.to_string_lossy().into_owned()),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::Other, "没有可写的位置")
    }))
}

fn main() -> ExitCode {
    // 必须是 main 的第一条语句：这之前的耗时属于加载器，本记录器测不到。
    let proc_start = Instant::now();

    let mut trace = StartupTrace::new(proc_start);
    trace.mark("main_enter");

    let parsed = match args::parse(std::env::args_os().skip(1)) {
        Ok(p) => p,
        Err(e) => {
            // 参数错误也走 trace，这样 `--startuptime` 能解释「为什么慢」。
            // `--json` 是否生效取决于解析是否失败到了哪一步 —— 这里保守地看 argv 里
            // 有没有 `--json`：参数错误时状态栏/窗口都不存在，只能这样判。
            let json = std::env::args_os().any(|a| a.to_string_lossy() == "--json");
            if json {
                println!("{}", cli::usage_error(&e.to_string(), true));
            } else {
                eprintln!("{}", cli::usage_error(&e.to_string(), false));
            }
            if json {
                // JSON 模式下也把 trace 一行输出（`--startuptime` 的 JSON 形式）。
                if std::env::args_os().any(|a| a.to_string_lossy().starts_with("--startuptime")) {
                    let m = report::RunMetrics {
                        error: Some(e.to_string()),
                        index: "disabled",
                        ..Default::default()
                    };
                    let mut j = report::json_line(&m);
                    // `exit_code` 要如实报 2 而不是 1（那是「打开失败」的码）。
                    j = j.replace("\"exit_code\":1", "\"exit_code\":2");
                    println!("{j}");
                }
            }
            return ExitCode::from(cli::EXIT_USAGE);
        }
    };
    trace.mark("args_parsed");

    match &parsed.action {
        Action::Help => {
            cli::print_help();
            trace.mark("help_printed");
            report_trace(&parsed, &trace);
            ExitCode::from(cli::EXIT_OK)
        }
        Action::Version => {
            if parsed.json {
                println!("{}", cli::print_version_json());
            } else {
                cli::print_version();
            }
            trace.mark("version_printed");
            report_trace(&parsed, &trace);
            ExitCode::from(cli::EXIT_OK)
        }
        Action::Diff { a, b } => {
            // SPEC §9.2 的 `--diff` 属阶段三。**明确报错并给退出码 3**，
            // 而不是像 R0–R7 那样「接受并忽略」—— 后者会让脚本以为对比跑过了。
            if parsed.json {
                println!("{}", cli::diff_unimplemented_json(a, b));
            } else {
                cli::report_diff_unimplemented(a, b);
            }
            trace.mark("diff_unimplemented");
            report_trace(&parsed, &trace);
            ExitCode::from(cli::EXIT_UNSUPPORTED)
        }
        Action::NoFile => {
            // 没有文件参数 —— 两条完全不同的路径，取决于「谁在启动我们」：
            //
            // ┌─ 交互式（双击 exe）：开一个空的无标题文档 ────────────────
            // │ 用户双击 editor.exe 时期望看到**能打字的窗口**，
            // │ 而不是一行「没有指定文件」然后窗口一闪而过。
            // │ 之前这里是「打印用法 + 退出 0」，对双击的用户来说就是「闪退」。
            // └───────────────────────────────────────────────────────
            //
            // ┌─ 脚本式（重定向/管道/CI）：保持原样 ──────────────────────
            // │ `editor.exe > out.txt`、`editor.exe --json`、`editor --startuptime`
            // │ 这些调用**必须**保持纯文本/JSON 输出并立刻退出，
            // │ 否则脚本会挂在一个永远不退出的窗口上。
            // └───────────────────────────────────────────────────────
            //
            // 判据：stdout 没有被重定向 ⇒ 用户是双击/从资源管理器起的（此时
            // stdout 指向一个「控制台伪句柄」，不是文件也不是管道）。
            // 这个判据比「有没有控制台」更准确 —— 从命令行窗口里直接敲
            // `editor.exe` 也算交互式，那时同样应该开窗口。
            let interactive = !is_stdout_redirected()
                && !parsed.json
                && !parsed.startuptime
                // `--readonly` 的空文档没有意义（没法保存），那就仍然报用法。
                && !parsed.readonly;

            if interactive {
                // 空的无标题文档。
                //
                // 打开路径（`open_owned` → `SegmentedMap`）要求文件**存在**，
                // 所以这里造一个空的临时文件当作「空文档」的后备存储。
                //
                // 为什么是临时文件而不是真正的「内存文档」：整条管线
                // （映射 → 片段树 → 编辑事务 → 分层保存）都建立在「有一个
                // 映射着的文件」之上，引入第二种「无后备」文档形态会波及
                // P2–P6 的全部不变量。用一个空临时文件换来的代价是：
                // 用户从不保存它时就该被删掉（见下面的 `_untitled_guard`）。
                match make_untitled_file() {
                    Ok(file) => {
                        trace.mark("no_file_untitled");
                        // 标题显示「无标题」，打开的却是真实的临时文件：
                        // 用户立刻能打字，第一次 Ctrl+S 会弹「另存为」。
                        return run_with_title(UNTITLED_TITLE, &file, &parsed, &mut trace);
                    }
                    Err(e) => {
                        // 连临时文件都造不出来（磁盘满/权限）：退回打印用法，
                        // 至少让用户看到原因，而不是一个静默的白窗口。
                        eprintln!("editor {VERSION}：无法创建空白文档（{e}）。");
                        cli::report_no_file();
                        trace.mark("no_file");
                        report_trace(&parsed, &trace);
                        return ExitCode::from(cli::EXIT_NO_WINDOW);
                    }
                }
            }

            // 脚本式：报用法并退出 0（与 R8 起的行为一致）。
            if parsed.json {
                println!("{}", cli::no_file_json());
            } else {
                cli::report_no_file();
            }
            trace.mark("no_file");
            report_trace(&parsed, &trace);
            ExitCode::from(cli::EXIT_OK)
        }
        Action::Open { path, .. } => run(path, &parsed, &mut trace),
    }
}

/// `--startuptime` 的短路径（没有窗口）输出。
///
/// 窗口路径自己负责「首帧提交后」报一次（见 `run`），因为那里的 T1 才有意义。
fn report_trace(parsed: &ParsedArgs, trace: &StartupTrace) {
    if !parsed.startuptime {
        return;
    }
    if parsed.json {
        // JSON：一行 `trace` 数组是不够「机器可读」的，所以把各阶段拆成
        // `marks` 对象（名字 → elapsed µs）。名字是跨工具契约（见 app.rs 的常量）。
        println!("{}", trace_json(trace));
    } else {
        eprint!("{}", trace.report());
    }
}

/// 把 trace 渲染成一行 JSON（短路径用；窗口路径把它并进主 JSON 行）。
pub fn trace_json(trace: &StartupTrace) -> String {
    let report = trace.report();
    let mut out = String::with_capacity(report.len() * 2 + 64);
    out.push_str("{\"probe\":\"startuptime\",\"marks\":{");
    let mut first = true;
    for line in report.lines() {
        let mut it = line.split_whitespace();
        let (Some(name), Some(elapsed)) = (it.next(), it.next()) else {
            continue;
        };
        if !first {
            out.push(',');
        }
        first = false;
        out.push('"');
        out.push_str(&report::escape(name));
        out.push_str("\":");
        out.push_str(elapsed);
    }
    out.push_str("},\"total_us\":");
    out.push_str(&trace.elapsed_us().to_string());
    out.push('}');
    out
}

/// 打开文件并显示窗口。返回进程退出码。
fn run(path: &str, parsed: &ParsedArgs, trace: &mut StartupTrace) -> ExitCode {
    run_with_title(path, path, parsed, trace)
}

/// 同 [`run`]，但窗口标题可以与文件路径不同。
///
/// 唯一用途是「无标题文档」：后备文件是个临时文件（路径很难看），
/// 但标题栏应当显示 `ProjectDocs — 无标题`。
fn run_with_title(
    title_path: &str,
    path: &str,
    parsed: &ParsedArgs,
    trace: &mut StartupTrace,
) -> ExitCode {
    // `文件:行` 与隐藏的 `--goto-line` 都收敛到 1 基行号，再由下面统一走
    // `ScrollRequest::ToLine`（= `Ctrl+G` 的同一条路径）。
    let start_line = args::start_line(parsed);

    let mut metrics = report::RunMetrics {
        path: path.to_string(),
        ..Default::default()
    };
    // `--json` 时诊断写 stdout；否则写 stderr（人读）。这个选择只影响「输出到哪」，
    // 不影响任何测量 —— 两种模式下 trace 打点的位置完全相同。
    let json = parsed.report_stream() == args::ReportStream::StdoutJson;

    let title = format!("ProjectDocs — {title_path}");
    let layer = app::Layer::from_env();

    // `editor a.txt b.txt`：多文件/分屏属于后续阶段。**不静默吞掉** —— 打一行提示，
    // 同时仍然打开第一个（宽松调用不该直接失败）。JSON 模式下提示走 stderr，
    // 保证 stdout 只有那一行 JSON。
    let all: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let extras = args::extra_files(parsed, &all);
    if !extras.is_empty() {
        eprintln!(
            "editor {VERSION}：只接受一个文件，其余已忽略：{}（多文件/分屏属于后续阶段）",
            extras.join(" ")
        );
    }

    match app::run_window(
        &title,
        layer,
        parsed.readonly,
        !parsed.no_index,
        parsed.tier,
        path,
        trace,
    ) {
        Ok(run) => {
            let mut run = run;
            metrics.open = open_metrics(&run, trace);
            metrics.timeline = Some(report::Timeline {
                window_shown_us: trace.us_at(app::TRACE_WINDOW_SHOWN).unwrap_or(0),
                first_paint_us: trace.us_at(app::TRACE_FIRST_PAINT).unwrap_or(0),
                t1_us: trace
                    .us_at(app::TRACE_FIRST_FRAME_COMMITTED)
                    .unwrap_or_default(),
                committed: run.committed,
                layer: run.layer.name(),
                painted: run.painted,
            });
            metrics.index = index_state_name(&run);
            metrics.error = run.opened.error.clone();

            // ── P6：未保存确认的开关 ───────────────────────────────────
            //
            // `--quit-without-save` 只是把一个字段置位，**关窗时**才起作用
            // （`close::decide` 读它）。它不是「立刻退出」—— 那会让 `--wait`
            // 与截图脚本失去意义。
            run.force_quit = parsed.quit_without_save;

            // ── P6：`--save-as <路径>` ─────────────────────────────────
            //
            // 走的是与 `Ctrl+Shift+S` **同一条保存路径**（`app::begin_save_to` →
            // `SaveJob::spawn_to` → `core::save::save_snapshot`），区别只有
            // 「路径由命令行给、不弹对话框」。
            //
            // 放在首帧之后（这里）而不是启动路径上：它要写盘，而「打开」这件事
            // 不该为一个保存动作多等一毫秒。
            if let Some(target) = &parsed.save_as {
                app::request_save_as_to(run.hwnd, &mut run, std::path::PathBuf::from(target));
                // 同步等它完成：脚本/自动化调用 `--save-as` 时期望「进程返回时文件已在」。
                // 等待是**有界**的（保存失败/取消时立刻返回），且只在命令行给了这个
                // 开关时才发生 —— 交互路径上没有任何一处等后台线程。
                app::await_save(run.hwnd, &mut run);
                metrics.error = run.opened.error.clone();
            }

            // ── P6：发现上次未保存的崩溃备份 ────────────────────────────
            //
            // **在首帧提交之后**查一次（`recovery::find_for` 要列一次目录）。
            // 「打开文件」本身一次都没碰过它 —— 这是「启动路径不得新增任何 IO」
            // 这条纪律的落点。
            if run.opened.error.is_none() && !parsed.quit_after_first_frame {
                app::offer_backup(run.hwnd, &mut run);
            }

            // ── R8：`文件:行:列` 真的跳过去 ─────────────────────────────
            //
            // 走 `ScrollRequest::ToLine` —— 与用户在窗口里按 `Ctrl+G` 输入行号回车
            // **完全同一条路径**。所以「命令行能定位」与「键盘能定位」不可能一个成立
            // 一个不成立。
            //
            // 顺序：`--goto-end` 先（它是绝对要求），再用行号覆盖 —— 与 R5 的隐藏选项
            // 语义保持一致。`--quit-after-first-frame` 时不跳（基准只要 T1）。
            if !parsed.quit_after_first_frame {
                if parsed.goto_end {
                    app::apply_scroll(run.hwnd, &mut run, scroll::ScrollRequest::ToEnd);
                    projectdocs_platform::repaint_now(run.hwnd);
                }
                if let Some(line) = start_line {
                    app::apply_scroll(
                        run.hwnd,
                        &mut run,
                        scroll::ScrollRequest::ToLine(line.saturating_sub(1)),
                    );
                    // 同步走一遍 `WM_PAINT`：截图脚本/外部工具等的是「窗口已画出目标行」，
                    // 而不是「消息队列里排着一个 WM_PAINT」。
                    projectdocs_platform::repaint_now(run.hwnd);
                    // 报「真的落到了哪一行」（1 基）。索引不可用时它是估算值，
                    // 但那也正是用户看到的那一行 —— 报视口的事实，不报请求值。
                    metrics.located_line = Some(app::viewport_top_line(&run).saturating_add(1));
                }
            }

            if parsed.quit_after_first_frame {
                // 基准用：提交首帧就退，进程退出即一次完整样本。
                // 退出码仍然如实反映「首帧到底画没画」，以及「文件到底打开没有」。
                trace.mark("quit_after_first_frame");
                metrics.error = if run.opened.error.is_some() {
                    Some(run.opened.error.clone().unwrap_or_default())
                } else if !run.painted {
                    Some("首帧未绘制成功（draw_frame 失败或状态栏为空）".into())
                } else {
                    None
                };
                emit(&metrics, parsed, trace, &run);
                return ExitCode::from(metrics.exit_code());
            }

            // ── ⑧ 消息循环（SPEC §4「窗口与事件循环」）──────────────────
            //
            // R4：索引在后台跑。主线程在**消息循环的空闲点**检查它是否完成 ——
            // 不轮询、不 sleep、不阻塞：`GetMessageW` 在等待输入时也让出 CPU。
            //
            // R8：诊断输出（人读报告 / 一行 JSON）在**首帧提交之后**发一次，
            // 然后才进循环。`--wait` 与否都不改变「什么时候报」，只改变「什么时候退出」。
            // 这样 `--json --wait` 也能被调用方在窗口还开着的时候就读到那份 JSON；
            // 而 `--json` 一定是 stdout（脚本消费），`--startuptime` 的 `marks` 一并带上。
            if parsed.json {
                report::emit_before_loop(&metrics, parsed.startuptime, &marks_json(trace));
            } else if parsed.startuptime {
                eprint!("{}", startup_report(&run, trace));
                eprint!("{}", report::human_open(&metrics));
            }

            let code = projectdocs_platform::MessageLoop::run_with_pump(|_msg| {
                // R4：`WM_TIMER` 只置了一个标志；真正的轮询在这里做（此时
                // `run` 是本函数的局部变量，可以安全地可变借用）。
                if app::take_index_timer_hit() {
                    app::poll_index(run.hwnd, &mut run, trace);
                }
                // P5：保存进度/完成。**每轮都查**（不是一个定时器）：
                // 后台线程只写共享状态、不 PostMessage，而保存常在几十毫秒内完成 ——
                // 60 ms 的定时器会让等长档的「已保存」迟迟不显示。
                // 代价是每轮一次无争用的 `Mutex::lock` + 一个原子读。
                app::poll_save(run.hwnd, &mut run);
                // **P7**：搜索进度/完成。与保存同一条形状（每轮都查 —— 后台线程
                // 只写共享状态、不 PostMessage，而搜索常在几毫秒内完成）。
                app::poll_search(run.hwnd, &mut run);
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

            // ── R8：`--wait` 的真实含义 ────────────────────────────────
            //
            // 到这一行时消息循环**已经退出**，也就是窗口已经关闭（`WM_DESTROY`
            // → `PostQuitMessage`）。所以「阻塞到窗口关闭」这件事不需要任何额外的
            // 等待逻辑 —— 默认行为就是它。`--wait` 的差别只在于**语义声明**：
            //   · 不带 `--wait`：退出是「程序跑完了」；
            //   · 带 `--wait`：退出是「用户看完了」，调用方据此安排下一步。
            // 两者行为相同，但只有后者是**契约**。这一点如实写在 --help 里。
            metrics.error = run.opened.error.clone();
            metrics.located_line = metrics
                .located_line
                .or_else(|| Some(app::viewport_top_line(&run).saturating_add(1)));
            emit(&metrics, parsed, trace, &run);

            // 打开失败时窗口仍然显示（把原因写在正文区），但**退出码必须如实反映失败** ——
            // 否则脚本里 `editor 不存在的文件 && echo ok` 会骗人（SPEC §9.2 的退出码契约）。
            let observed = metrics.exit_code();
            if observed != cli::EXIT_OK {
                return ExitCode::from(observed);
            }
            ExitCode::from(u8::try_from(code).unwrap_or(0))
        }
        Err(e) => {
            // 窗口创建失败：环境问题，退出码 4（与「打开失败」区分开 ——
            // 前者换台机器/换个会话就能好，后者要改路径）。
            let msg = format!("{e}\n  请检查路径是否存在、是否有读取权限。");
            metrics.error = Some(msg.clone());
            metrics.index = "disabled";
            if json {
                println!("{}", report::json_line(&metrics));
            } else {
                eprintln!("editor: {msg}");
            }
            ExitCode::from(cli::EXIT_NO_WINDOW)
        }
    }
}

/// 最终输出一次诊断（短路径与退出前共用）。
fn emit(
    metrics: &report::RunMetrics,
    parsed: &ParsedArgs,
    trace: &StartupTrace,
    run: &app::WindowRun,
) {
    if parsed.startuptime {
        if parsed.json {
            // JSON + startuptime：**一行**里既要主指标也要各阶段（见 --help 的说明）。
            println!("{}", report::with_marks(metrics, &marks_json(trace)));
        } else {
            eprint!("{}", startup_report(run, trace));
            eprint!("{}", report::human_open(metrics));
        }
    } else if parsed.json {
        println!("{}", report::json_line(metrics));
    } else {
        eprint!("{}", report::human_open(metrics));
    }
}

/// 各阶段标记的 JSON 片段（`"marks":{…},"total_us":N`，不带外层花括号）。
pub fn marks_json(trace: &StartupTrace) -> String {
    let full = trace_json(trace);
    let inner = full
        .strip_prefix("{\"probe\":\"startuptime\",")
        .and_then(|s| s.strip_suffix('}'))
        .unwrap_or("");
    inner.to_string()
}

/// 窗口路径上「打开」那一段的全部测量值。
fn open_metrics(run: &app::WindowRun, trace: &StartupTrace) -> report::OpenMetrics {
    use projectdocs_core::{TRACE_DOC_READY, TRACE_FIRST_SCREEN_SCAN, TRACE_MAP_OPEN};
    let o = &run.opened;
    let conf = o.conformance.as_ref();
    report::OpenMetrics {
        file_bytes: o.report.file_bytes,
        map_us: trace.us_at(TRACE_MAP_OPEN).unwrap_or(0),
        first_screen_scan_us: trace
            .delta_us_between(TRACE_DOC_READY, TRACE_FIRST_SCREEN_SCAN)
            .unwrap_or(0),
        conformance_us: trace
            .delta_us_between(TRACE_FIRST_SCREEN_SCAN, app::TRACE_CONFORMANCE)
            .unwrap_or(0),
        layout_us: o.layout_us,
        total_us: trace.us_at(app::TRACE_FIRST_SCREEN_LAYOUT).unwrap_or(0),
        read_bytes: o.view.bytes_read(),
        rows: o.view.rows().len(),
        scanned_lines: o.view.scanned_lines(),
        tier: o.tier.ascii(),
        encoding: conf
            .map(|c| c.encoding.name().to_string())
            .unwrap_or_default(),
        eol: conf.map(|c| c.eol.name().to_string()).unwrap_or_default(),
        language: conf.map(|c| c.lang.name().to_string()).unwrap_or_default(),
        has_long_line: o.view.long_lines(),
    }
}

/// 索引状态在 JSON 里的名字。
fn index_state_name(run: &app::WindowRun) -> &'static str {
    match &run.opened.index {
        app::IndexState::Disabled => "disabled",
        app::IndexState::Ready(_) => "ready",
        app::IndexState::Building(_) => "building",
    }
}

/// `--startuptime` 在窗口路径上的人读报告：trace 明细 + 一行结论。
///
/// 结论行刻意用与 `open` 基准相同的键名（`T1` 等），这样人眼和脚本读的都是同一套名词。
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

#[cfg(test)]
mod tests {
    use super::*;
    use projectdocs_core::{
        FIRST_SCREEN_BYTES, TRACE_DOC_READY, TRACE_FIRST_SCREEN_SCAN, TRACE_MAP_OPEN,
    };

    #[test]
    fn open_still_marks_r1_stages() {
        let file = projectdocs_testutil::TempPath::with_name(
            "shell/main",
            "marks",
            b"line1\nline2\n",
        );

        let mut trace = StartupTrace::new(Instant::now());
        let report = open::open_owned(file.str(), Default::default(), &mut trace)
            .map(|(r, _doc)| r);
        assert!(report.is_ok(), "{report:?}");
        assert!(trace.us_at(TRACE_MAP_OPEN).is_some());
        assert!(trace.us_at(TRACE_DOC_READY).is_some());
        assert!(trace.us_at(TRACE_FIRST_SCREEN_SCAN).is_some());
    }

    #[test]
    fn rust_marks_constants_match_expected_names() {
        // 标记名是跨工具契约（--startuptime、benches/open）：不可随意改名。
        assert_eq!(TRACE_MAP_OPEN, "map_open");
        assert_eq!(TRACE_DOC_READY, "doc_ready");
        assert_eq!(TRACE_FIRST_SCREEN_SCAN, "first_screen_scan");
        assert_eq!(FIRST_SCREEN_BYTES, 64 * 1024);
    }

    #[test]
    fn trace_json_is_one_line_with_named_marks() {
        let mut t = StartupTrace::new(Instant::now());
        t.mark("a");
        t.mark("b");
        let j = trace_json(&t);
        assert_eq!(j.lines().count(), 1);
        assert!(j.contains("\"a\":"), "{j}");
        assert!(j.contains("\"b\":"), "{j}");
        assert!(j.contains("\"total_us\":"), "{j}");
    }

    #[test]
    fn with_marks_merges_into_one_json_line() {
        let mut t = StartupTrace::new(Instant::now());
        t.mark("map_open");
        let m = report::RunMetrics {
            path: "a.txt".into(),
            index: "disabled",
            ..Default::default()
        };
        let j = report::with_marks(&m, &marks_json(&t));
        assert_eq!(j.lines().count(), 1);
        assert!(j.starts_with('{') && j.ends_with('}'), "{j}");
        assert!(j.contains("\"probe\":\"editor\""), "{j}");
        assert!(j.contains("\"marks\":{"), "{j}");
        assert!(j.contains("\"map_open\":"), "{j}");
        // 合并后括号必须配平
        assert_eq!(
            j.matches('{').count(),
            j.matches('}').count(),
            "括号不配平：{j}"
        );
    }
}


