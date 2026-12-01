//! `startup` — T1（`main` → 首帧提交）、T2（进程创建 → 首帧提交）与 T3（→ 可输入）的跨进程测量
//! （SPEC §13 / NFR-1.1 / **NFR-1.1b** / **NFR-1.2**）。
//!
//! **回答的问题**：真的启动一次 `editor <文件>`，从进程内部 `main` 起到**首帧被合成器
//! 接受**要多久？到**能打字**又要多久？两种启动顺序（`PDC_LAYER=eager|lazy`）差多少？
//!
//! # 口径（这一节决定整个基准的可信度）
//!
//! - 每一轮都是**一个新的子进程**：编辑器的启动是一个进程级事件，进程内重复测只能测到
//!   第二次以后的热路径。
//! - **T1**：子进程带 `--startuptime --quit-after-first-frame`：提交首帧就退出，因此一轮
//!   sample 与一次启动严格一一对应。读数取自 stderr 里 `first_frame_committed` 的
//!   `elapsed_us`，即 **`main` 第一行 → `DwmFlush` 返回**。
//! - **T3**：子进程带 `--startuptime --quit-after-first-message`：走到「四条判据全成立、
//!   即将进消息循环」就退出。读数取自 `input_ready` 的 `elapsed_us`，即
//!   **`main` 第一行 → 进程已准备好接收键盘**。
//!
//!   「可输入」不等于「首帧提交了」：首帧之后还隔着「建编辑器（`WindowRun.editing`）」
//!   与「启动路径上再没有阻塞性工作」两步。只有到后者，`WM_CHAR` 才会被派发进
//!   `wnd_proc` → 邮箱 → `apply_edit` 这条唯一的写路径。判据写在
//!   `crates/shell/src/main.rs` 的 `TRACE_INPUT_READY` 文档里（**那里是唯一口径源**）。
//!
//!   **不能**用 `--quit-after-first-frame` 测 T3：那条开关在首帧提交后立刻退，走不到
//!   「editing 已建、循环将启」那一刻，只会得到 `T3 ≈ T1` 这个假结论。
//!
//!   **T3 的终点不含「第一条系统消息的派发耗时」**。这不是偷工，是实测后的修正：
//!   第一版把终点定在「泵的第一条回调」（= 消息已派发完），本机得到 990–1040 ms ——
//!   因为启动时第一条到达的是 `WM_DWMCOMPOSITIONCHANGED`，它的派发本身要约 1 s。
//!   而四条判据在约 40 ms 就成立了。那个终点测的是「系统通知消息处理多慢」，
//!   与「用户多久能打字」无关，虚高约 25 倍。
//!
//! # T2 与墙上时间（必须分开）
//!
//! T1 不含 PE 加载、CRT 初始化等 `main` 之前的成本。T1 探针会让子进程在
//! `first_frame_committed` 之后立即向管道写 `PDC_T1 <us> <创建 FILETIME> <首帧 FILETIME>`
//! 并 flush。**T2 = 两个 FILETIME 之差**，不包含父进程被管道唤醒的调度延迟。
//! `t2_pipe_us_p50` 另报父进程从 spawn 到收到通知的上界。通知中的 T1 还必须与子进程
//! 最终报告完全一致，防止两个出口各说各话。
//!
//! `wall_ms_*` 仍是进程创建到退出的墙上时间，包含首帧后的工作、报告与退出；
//! 它不能冒充 T2。T3 不含进程创建、人的反应时间和第一次按键处理；第一次按键由
//! `keystroke` 基准验收，第一条系统消息的派发成本见上。
//!
//! # 两把尺子别混用
//!
//! `t1_us` 与 `t3_us` **不能在同一个子进程里一起读**：想测 T1 就带首帧开关，想测 T3 就带
//! 首消息开关。一次启动只能回答一个问题，所以本工具用 `--probe t1|t3` 分派，
//! 缺省 `t1`（既有调用与历史数字的口径不变）。
//!
//! # 用法
//!
//! ```text
//! startup --path <文件> --runs <N> [--layer lazy|eager] [--probe t1|t3] [--editor <exe>]
//! ```
//!
//! `--editor` 缺省时按 `startup.exe` 自己所在目录推导（`target/release/editor.exe`）。
//! 测试里拿不到 `CARGO_BIN_EXE_editor`（那只对同 crate 的 integration test 有效），
//! 所以「同目录」是最可靠的约定 —— 两个 bin 都由同一个 Cargo 构建，产物必在同一处。
//!
//! # 输出
//!
//! 一行 JSON 到 stdout，其余诊断走 stderr。

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Output, Stdio};
use std::time::Instant;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("startup: {e}");
            ExitCode::FAILURE
        }
    }
}

struct Args {
    path: String,
    runs: u32,
    layer: String,
    probe: Probe,
    editor: PathBuf,
}

/// 这一轮要回答哪个问题。
///
/// 一次启动只能回答一个：T1 的开关是「首帧提交就退」，T3 的开关是「取到第一条消息就退」。
/// 把「哪个开关 / 退在哪 / 读哪条标记」三件事绑在一个枚举上，是因为它们**必须同时正确**——
/// 分开写就有可能出现「带 T3 的开关、读 T1 的标记」这种看着像在测 T3、实际在测 T1 的组合。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Probe {
    /// T1：`main` → 首帧提交。
    T1,
    /// T3：`main` → 消息循环取到第一条消息（= 可输入）。
    T3,
}

impl Probe {
    /// 子进程要带的隐藏开关（见 `crates/shell/src/args.rs`）。
    fn quit_flag(self) -> &'static str {
        match self {
            Self::T1 => "--quit-after-first-frame",
            Self::T3 => "--quit-after-first-message",
        }
    }

    /// 这一轮必须以哪条标记收尾；缺了它就是开关没生效，**不是**「数字是 0」。
    fn end_mark(self) -> &'static str {
        match self {
            Self::T1 => "first_frame_committed",
            Self::T3 => "input_ready",
        }
    }
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut path = None;
    let mut runs = 20u32;
    let mut layer = "eager".to_string();
    let mut probe = Probe::T1;
    let mut editor = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--path" => {
                path = Some(args.get(i + 1).cloned().ok_or("--path 缺少取值")?);
                i += 2;
            }
            "--runs" => {
                let v = args.get(i + 1).ok_or("--runs 缺少取值")?;
                runs = v
                    .parse::<u32>()
                    .map_err(|_| format!("--runs 需要正整数，得到 {v:?}"))?;
                if runs == 0 {
                    return Err("--runs 至少为 1".into());
                }
                i += 2;
            }
            "--layer" => {
                let v = args.get(i + 1).ok_or("--layer 缺少取值")?.as_str();
                if v != "eager" && v != "lazy" {
                    return Err(format!("--layer 只能是 eager|dirty 之一，得到 {v:?}"));
                }
                layer = v.to_string();
                i += 2;
            }
            "--probe" => {
                let v = args.get(i + 1).ok_or("--probe 缺少取值")?.as_str();
                probe = match v {
                    "t1" => Probe::T1,
                    "t3" => Probe::T3,
                    // 写错必须报错：静默退回 t1 会让一次「T3 测量」其实在测 T1，
                    // 而输出里的字段名会替它撒谎。
                    other => return Err(format!("--probe 只能是 t1|t3 之一，得到 {other:?}")),
                };
                i += 2;
            }
            "--editor" => {
                editor = Some(PathBuf::from(args.get(i + 1).ok_or("--editor 缺少取值")?));
                i += 2;
            }
            "--help" | "-h" => {
                print_help();
                std::process::exit(0);
            }
            other => return Err(format!("未知参数：{other}")),
        }
    }
    Ok(Args {
        path: path.ok_or("缺少 --path")?,
        runs,
        layer,
        probe,
        editor: editor.unwrap_or_else(default_editor),
    })
}

fn print_help() {
    println!(
        "\
startup — T1（main → 首帧提交）、T2（进程创建 → 首帧提交）与 T3（→ 可输入）的跨进程测量

用法：
  startup --path <文件> [--runs <N>] [--layer eager|lazy] [--probe t1|t3] [--editor <exe>]

选项：
  --path <文件>    要打开的文件
  --runs <N>       启动次数，默认 20（每轮一个新进程）
  --layer <名>     PDC_LAYER 的取值：eager（默认）或 lazy
  --probe <名>     测哪个量：t1（默认，main → 首帧提交）或 t3（main → 可输入）
  --editor <exe>   editor 可执行文件；缺省按本程序所在目录推导

输出：一行 JSON 到 stdout。--probe t1：
  {{\"probe\":\"startup\",\"runs\":N,\"layer\":\"eager\",\"measured\":\"t1\",
    \"t1_us_p50\":..,\"t1_us_min\":..,\"t1_us_p90\":..,
    \"t2_us_min\":..,\"t2_us_p50\":..,\"t2_us_p90\":..,
    \"t2_pipe_us_p50\":..,
    \"window_shown_us_p50\":..,\"first_paint_us_p50\":..,
    \"wall_ms_p50\":..,\"painted\":N,\"failed\":N}}
--probe t3（字段风格与 t1 一致）：
  {{\"probe\":\"startup\",\"runs\":N,\"layer\":\"eager\",\"measured\":\"t3\",
    \"t3_us_min\":..,\"t3_us_p50\":..,\"t3_us_p90\":..,
    \"t3_tail_us_min\":..,\"t3_tail_us_p50\":..（= T3 − T1，首帧之后到可输入那一段）,
    \"t1_us_p50\":..,\"wall_ms_p50\":..,\"painted\":N,\"failed\":N}}"
    );
}

/// 按 `startup.exe` 自身位置推导 `editor.exe`。
///
/// 两个 bin 由同一次 `cargo build` 产出，因此在同一个目录里。这比「猜 target 目录」
/// 或「依赖 cwd」都稳，也不需要在测试里拿到 `CARGO_BIN_EXE_editor`。
fn default_editor() -> PathBuf {
    let mut p = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("startup.exe"));
    p.set_file_name(if cfg!(windows) {
        "editor.exe"
    } else {
        "editor"
    });
    p
}

/// 一轮的读数。
#[derive(Debug, Clone, Copy)]
struct Sample {
    /// `main` → `DwmFlush` 返回（µs）。
    t1_us: u64,
    /// Windows 进程创建 FILETIME → 首帧 FILETIME（µs）；不含父进程管道唤醒。
    t2_us: Option<u64>,
    /// 父进程启动子进程 → 收到首帧通知（µs）；作为 T2 的上界。
    t2_pipe_us: Option<u64>,
    /// `main` → 消息循环取到第一条消息（µs）。`None` = 这个样本没走到那一刻
    /// （`--probe t1` 的样本在首帧提交后就退了，从不进消息循环）。
    ///
    /// 用 `Option` 而不是 0：0 会被读成「T3 是 0 µs」—— 那是最糟的一种假数字。
    t3_us: Option<u64>,
    /// `main` → `ShowWindow` 返回（µs）。
    shown_us: u64,
    /// `main` → 首帧绘制完成（µs）。
    first_paint_us: u64,
    /// `main` → 首屏切分 + 布局完成（µs）。R3 新增。
    layout_us: u64,
    /// 首屏排版的行数。R3 新增（证明「只排一屏」）。
    text_rows: usize,
    /// 父进程看到的墙上时间（ms）：含进程创建 + 启动 + 退出。
    wall_ms: f64,
    /// 首帧是否真的画了（状态栏 + 正文本都被 GDI 接受）。
    painted: bool,
}

fn run(args: &[String]) -> Result<(), String> {
    let a = parse(args)?;
    if !Path::new(&a.path).exists() {
        return Err(format!("文件不存在：{}", a.path));
    }
    if !a.editor.exists() {
        return Err(format!(
            "找不到 editor：{}（用 --editor 指定）",
            a.editor.display()
        ));
    }
    let file_bytes = std::fs::metadata(&a.path).map(|m| m.len()).unwrap_or(0);

    // 预热一次（不计入统计）：让文件的首批页、以及 Windows 对该 exe 的映像映射
    // 发生在测量之外。**不**预热第二遍以上 —— 那会掩盖真实的冷启动分布。
    let _ = spawn_once(&a).map_err(|e| format!("预热失败：{e}"))?;

    let mut samples = Vec::with_capacity(a.runs as usize);
    let mut failed = 0usize;
    for i in 0..a.runs {
        match spawn_once(&a) {
            Ok(s) => samples.push(s),
            Err(e) => {
                failed += 1;
                // 只报前 3 次错误，避免 N 次重复刷屏。
                if failed <= 3 {
                    eprintln!("第 {} 次失败：{e}", i + 1);
                }
            }
        }
    }
    if samples.is_empty() {
        return Err(format!("{} 次启动全部失败", a.runs));
    }

    let t1: Vec<u64> = samples.iter().map(|s| s.t1_us).collect();
    let t2: Vec<u64> = samples.iter().filter_map(|s| s.t2_us).collect();
    let t2_pipe: Vec<u64> = samples.iter().filter_map(|s| s.t2_pipe_us).collect();
    if a.probe == Probe::T1 && t2.len() != samples.len() {
        return Err("T1 样本缺少首帧管道通知，不能计算 T2".into());
    }
    let shown: Vec<u64> = samples.iter().map(|s| s.shown_us).collect();
    let paint: Vec<u64> = samples.iter().map(|s| s.first_paint_us).collect();
    let layout: Vec<u64> = samples.iter().map(|s| s.layout_us).collect();
    let text_rows: Vec<u64> = samples.iter().map(|s| s.text_rows as u64).collect();
    let wall: Vec<u64> = samples.iter().map(|s| s.wall_ms.round() as u64).collect();
    let painted = samples.iter().filter(|s| s.painted).count();

    // T3 只收真的走到了消息循环的样本。`--probe t3` 时应当**全部**都有；
    // 缺一个都说明打点或开关坏了 —— 那时宁可报错，也不报一个缺样本的 T3。
    let t3: Vec<u64> = samples.iter().filter_map(|s| s.t3_us).collect();
    // 「首帧之后到可输入」那一段（T3 − T1）。它回答「进循环本身值多少」，
    // 也是将来把 T3 往 T1 压时的优化目标。
    let t3_tail: Vec<u64> = samples
        .iter()
        .filter_map(|s| s.t3_us.map(|t| t.saturating_sub(s.t1_us)))
        .collect();
    if a.probe == Probe::T3 {
        if t3.len() != samples.len() {
            return Err(format!(
                "{} 个样本里有 {} 个没有 input_ready 标记（打点没生效？见 crates/shell/src/main.rs 的 TRACE_INPUT_READY）",
                samples.len(),
                samples.len() - t3.len()
            ));
        }
        println!(
            concat!(
                "{{\"probe\":\"startup\",\"runs\":{},\"layer\":\"{}\",\"measured\":\"t3\",",
                "\"file_bytes\":{},",
                "\"t3_us_min\":{},\"t3_us_p50\":{},\"t3_us_p90\":{},",
                "\"t3_tail_us_min\":{},\"t3_tail_us_p50\":{},",
                "\"t1_us_p50\":{},",
                "\"wall_ms_p50\":{},\"wall_ms_min\":{},",
                "\"painted\":{},\"failed\":{}}}"
            ),
            samples.len(),
            a.layer,
            file_bytes,
            min(&t3),
            percentile(&t3, 50),
            percentile(&t3, 90),
            min(&t3_tail),
            percentile(&t3_tail, 50),
            percentile(&t1, 50),
            percentile(&wall, 50),
            min(&wall),
            painted,
            failed,
        );
        return Ok(());
    }

    println!(
        concat!(
            "{{\"probe\":\"startup\",\"runs\":{},\"layer\":\"{}\",\"measured\":\"t1\",",
            "\"file_bytes\":{},",
            "\"t1_us_p50\":{},\"t1_us_min\":{},\"t1_us_p90\":{},",
            "\"t2_us_min\":{},\"t2_us_p50\":{},\"t2_us_p90\":{},",
            "\"t2_pipe_us_p50\":{},",
            "\"window_shown_us_p50\":{},\"first_paint_us_p50\":{},",
            "\"first_screen_layout_us_p50\":{},\"first_screen_layout_us_min\":{},",
            "\"text_rows_p50\":{},",
            "\"wall_ms_p50\":{},\"wall_ms_min\":{},",
            "\"painted\":{},\"failed\":{}}}"
        ),
        samples.len(),
        a.layer,
        file_bytes,
        percentile(&t1, 50),
        min(&t1),
        percentile(&t1, 90),
        min(&t2),
        percentile(&t2, 50),
        percentile(&t2, 90),
        percentile(&t2_pipe, 50),
        percentile(&shown, 50),
        percentile(&paint, 50),
        percentile(&layout, 50),
        min(&layout),
        percentile(&text_rows, 50),
        percentile(&wall, 50),
        min(&wall),
        painted,
        failed,
    );
    Ok(())
}

/// 启动一个子进程，解析它的 `--startuptime` 报告。
fn spawn_once(a: &Args) -> Result<Sample, String> {
    let started = Instant::now();
    let mut command = Command::new(&a.editor);
    command
        .arg("--startuptime")
        // 这一行是 T1 与 T3 的唯一区别：首帧之后就退 vs 取到第一条消息才退。
        .arg(a.probe.quit_flag())
        .arg(&a.path)
        .env("PDC_LAYER", &a.layer);
    let (out, t2_us, t2_pipe_us) = match a.probe {
        Probe::T1 => {
            let (out, t2_us, t2_pipe_us) = spawn_t1(&mut command, started)?;
            (out, Some(t2_us), Some(t2_pipe_us))
        }
        Probe::T3 => (
            command
                .output()
                .map_err(|e| format!("无法启动 {}：{e}", a.editor.display()))?,
            None,
            None,
        ),
    };
    let wall_ms = started.elapsed().as_secs_f64() * 1000.0;

    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "editor 退出码 {:?}：{}",
            out.status.code(),
            err.lines().take(3).collect::<Vec<_>>().join(" / ")
        ));
    }

    let stderr = String::from_utf8_lossy(&out.stderr);
    // 这个样本**必须**有「它被要求测的那个终点」的标记。缺了就报错：
    // 缺标记等于开关没生效，这时报 0 会变成一条看似漂亮、实则没测的数字。
    if mark_us(&stderr, a.probe.end_mark()).is_none() {
        return Err(format!(
            "stderr 里没有 {} 标记（是否漏了 --startuptime，或 {} 没生效？）",
            a.probe.end_mark(),
            a.probe.quit_flag(),
        ));
    }
    // 两个量**各读各的标记**，绝不让一个顶替另一个：
    // - `first_frame_committed` 恒为 T1（T3 的样本里也必然有它，因为首帧在进循环之前）；
    // - `input_ready` 只有进了消息循环的样本才有。
    let t1_us = mark_us(&stderr, "first_frame_committed")
        .ok_or("stderr 里没有 first_frame_committed 标记（连首帧都没提交？）")?;
    let t3_us = mark_us(&stderr, "input_ready");
    let shown_us = mark_us(&stderr, "window_shown").unwrap_or(0);
    let first_paint_us = mark_us(&stderr, "first_paint").unwrap_or(0);
    // R3：首屏切分 + 布局的**净耗时** = `first_screen_layout` 标记的 delta（第三列）。
    //
    // 取 delta 而不是 elapsed：elapsed 是从 `proc_start` 起算的，里面包含建窗口的 17 ms，
    // 报出来会让人误以为「布局要 25 ms」。这一格的语义就是「借到 64 KiB 之后，
    // 切行 + 排版花了多久」—— 那是验收要求的「与文件大小无关」的那个数。
    let layout_us = mark_delta_us(&stderr, "first_screen_layout").unwrap_or(0);
    let text_rows = parse_text_rows(&stderr).unwrap_or(0);
    // 状态栏码元数 > 0 说明 GDI 真的接受了那行（含中文）文字；
    // 正文本行数 > 0 说明真的画出了文件内容（R3 之后「画了」的完整判据）。
    let painted = stderr.contains("status_bar units=") && !stderr.contains("status_bar units=0 ");

    Ok(Sample {
        t1_us,
        t2_us,
        t2_pipe_us,
        t3_us,
        shown_us,
        first_paint_us,
        layout_us,
        text_rows,
        wall_ms,
        painted,
    })
}

/// 从子进程的首帧通知测量 T2，然后照常收完报告与退出状态。
fn spawn_t1(command: &mut Command, started: Instant) -> Result<(Output, u64, u64), String> {
    let mut child = command
        .env("PDC_T1_NOTIFY", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("无法启动编辑器：{e}"))?;
    let stdout = child.stdout.take().ok_or("无法接管子进程 stdout")?;
    let mut reader = BufReader::new(stdout);
    let mut stdout_bytes = Vec::new();
    let notification = loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .map_err(|e| format!("读取首帧通知失败：{e}"))?;
        if read == 0 {
            let mut stderr = String::new();
            if let Some(mut pipe) = child.stderr.take() {
                let _ = pipe.read_to_string(&mut stderr);
            }
            let status = child.wait().ok();
            return Err(format!(
                "子进程退出前没有发送 PDC_T1 首帧通知：status={status:?} stderr={}",
                stderr.trim()
            ));
        }
        stdout_bytes.extend_from_slice(line.as_bytes());
        if let Some(notification) = parse_t1_notification(line.trim()) {
            break (notification, started.elapsed().as_micros() as u64);
        }
    };
    let (notification, t2_pipe_us) = notification;
    let reported_t1 = notification.t1_us;
    let t2_us = notification
        .filetimes
        .map(|(created, now)| now.saturating_sub(created) / 10)
        .unwrap_or(t2_pipe_us);
    reader
        .read_to_end(&mut stdout_bytes)
        .map_err(|e| format!("读取子进程 stdout 失败：{e}"))?;
    let mut stderr = Vec::new();
    child
        .stderr
        .take()
        .ok_or("无法接管子进程 stderr")?
        .read_to_end(&mut stderr)
        .map_err(|e| format!("读取子进程 stderr 失败：{e}"))?;
    let status = child.wait().map_err(|e| format!("等待子进程失败：{e}"))?;
    let stderr_text = String::from_utf8_lossy(&stderr);
    let actual_t1 = mark_us(&stderr_text, "first_frame_committed")
        .ok_or("首帧通知存在，但报告缺少 first_frame_committed")?;
    if reported_t1 != actual_t1 {
        return Err(format!(
            "首帧通知与报告不一致：PDC_T1={reported_t1}，报告={actual_t1}"
        ));
    }
    Ok((
        Output {
            status,
            stdout: stdout_bytes,
            stderr,
        },
        t2_us,
        t2_pipe_us,
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct T1Notification {
    t1_us: u64,
    filetimes: Option<(u64, u64)>,
}

fn parse_t1_notification(line: &str) -> Option<T1Notification> {
    let mut fields = line.strip_prefix("PDC_T1 ")?.split_whitespace();
    let t1_us = fields.next()?.parse().ok()?;
    let filetimes = match (fields.next(), fields.next(), fields.next()) {
        (None, None, None) => None,
        (Some(created), Some(now), None) => {
            Some((created.parse().ok()?, now.parse().ok()?))
        }
        _ => return None,
    };
    Some(T1Notification { t1_us, filetimes })
}

/// 从 `text text_rows=N ...` 那一行取正文行数。
///
/// 单独一个解析函数而不是在 `spawn_once` 里内联：这一行是 R3 新增的诊断输出，
/// 格式将来可能加字段，把「怎么读它」集中在一处便于同步。
fn parse_text_rows(report: &str) -> Option<usize> {
    report.lines().find_map(|line| {
        let mut it = line.split_whitespace();
        (it.next()? == "text").then_some(())?;
        it.next()?.strip_prefix("text_rows=")?.parse::<usize>().ok()
    })
}

/// 从 `trace.report()` 的分行输出里取某个标记的 elapsed（第二列）。
///
/// 报告的格式是 `name<pad>elapsed_us<space>delta_us`（见 `StartupTrace::report`），
/// 所以按空白切分后第二列就是 elapsed。行首可能有空格的对齐填充，`split_whitespace` 会吃掉。
fn mark_us(report: &str, name: &str) -> Option<u64> {
    report.lines().find_map(|line| {
        let mut it = line.split_whitespace();
        (it.next()? == name).then_some(())?;
        it.next()?.parse::<u64>().ok()
    })
}

/// 从 `trace.report()` 的分行输出里取某个标记的 delta（第三列）。
///
/// 报告的格式是 `name<pad>elapsed_us<space>delta_us`（见 `StartupTrace::report`）。
/// 与 [`mark_us`] 的区别只在取哪一列：`mark_us` 取 elapsed（从 `proc_start` 累计），
/// 本函数取 delta（与上一条标记的间隔）。**「某一步花了多久」必须用这个**。
fn mark_delta_us(report: &str, name: &str) -> Option<u64> {
    report.lines().find_map(|line| {
        let mut it = line.split_whitespace();
        (it.next()? == name).then_some(())?;
        let _elapsed = it.next()?;
        it.next()?.parse::<u64>().ok()
    })
}

/// 最近秩百分位（`values` 会被排序副本处理）。
fn percentile(values: &[u64], p: u32) -> u64 {
    if values.is_empty() {
        return 0;
    }
    let mut v = values.to_vec();
    v.sort_unstable();
    let n = v.len();
    let rank = ((p as usize * n).div_ceil(100)).max(1).min(n);
    v[rank - 1]
}

fn min(values: &[u64]) -> u64 {
    values.iter().copied().min().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t1_notification_is_strict_and_machine_readable() {
        assert_eq!(
            parse_t1_notification("PDC_T1 51000"),
            Some(T1Notification {
                t1_us: 51000,
                filetimes: None,
            })
        );
        assert_eq!(
            parse_t1_notification("PDC_T1 51000 1000000 2000000"),
            Some(T1Notification {
                t1_us: 51000,
                filetimes: Some((1000000, 2000000)),
            })
        );
        assert_eq!(parse_t1_notification("PDC_T1=51000"), None);
        assert_eq!(parse_t1_notification("PDC_T1 fast"), None);
        assert_eq!(parse_t1_notification("PDC_T1 51000 1000000"), None);
        assert_eq!(parse_t1_notification("PDC_T10 51000"), None);
    }

    #[test]
    fn mark_us_parses_padded_report_lines() {
        // 真实的 report() 输出：名字左对齐、两列数字。
        let report = "\
proc_start            0 0
main_enter            3 3
window_shown          24777 8601
first_frame_committed 39748 4932
";
        assert_eq!(mark_us(report, "proc_start"), Some(0));
        assert_eq!(mark_us(report, "window_shown"), Some(24777));
        assert_eq!(mark_us(report, "first_frame_committed"), Some(39748));
        assert_eq!(mark_us(report, "缺失"), None);
        // 前缀相同的名字不能误匹配（`window_shown` vs `window_shown_2`）
        assert_eq!(mark_us("window_shown_2 9 9\n", "window_shown"), None);
    }

    #[test]
    fn mark_delta_us_takes_the_third_column() {
        let report = "\
proc_start            0 0
window_shown          24777 8601
first_screen_layout   17042 73
first_frame_committed 39748 4932
";
        // elapsed（累计）与 delta（与上一条的间隔）必须能分开取。
        assert_eq!(mark_us(report, "first_screen_layout"), Some(17042));
        assert_eq!(mark_delta_us(report, "first_screen_layout"), Some(73));
        assert_eq!(mark_delta_us(report, "window_shown"), Some(8601));
        assert_eq!(mark_delta_us(report, "缺失"), None);
    }

    #[test]
    fn parse_text_rows_reads_the_diagnostic_line() {
        let stderr = "\
status_bar units=36 width=279px body_h=515px
text text_rows=25 cols_per_row=132 char_w=9px gutter=55px
";
        assert_eq!(parse_text_rows(stderr), Some(25));
        assert_eq!(parse_text_rows("no text line here\n"), None);
        // 不能误吃 `status_bar` 那一行（前缀相同但字段不同）
        assert_eq!(parse_text_rows("status_bar units=36\n"), None);
    }

    #[test]
    fn percentile_is_nearest_rank() {
        let v = [10u64, 20, 30, 40, 50];
        assert_eq!(percentile(&v, 50), 30);
        assert_eq!(percentile(&v, 90), 50);
        assert_eq!(percentile(&v, 0), 10);
        assert_eq!(percentile(&v, 100), 50);
        assert_eq!(percentile(&[], 50), 0);
        assert_eq!(min(&v), 10);
    }

    #[test]
    fn default_editor_sits_next_to_startup() {
        // 「同目录」是本工具在测试环境里定位 editor 的唯一依据，值得钉住。
        let e = default_editor();
        assert_eq!(
            e.file_name().unwrap().to_string_lossy(),
            if cfg!(windows) {
                "editor.exe"
            } else {
                "editor"
            }
        );
        assert_eq!(e.parent(), std::env::current_exe().unwrap().parent());
    }

    #[test]
    fn parse_requires_path_and_validates_layer() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(parse(&s(&[])).is_err());
        assert!(parse(&s(&["--path"])).is_err());
        assert!(parse(&s(&["--path", "a", "--runs", "0"])).is_err());
        assert!(parse(&s(&["--path", "a", "--layer", "nope"])).is_err());
        assert_eq!(parse(&s(&["--path", "a"])).unwrap().runs, 20);
        assert_eq!(parse(&s(&["--path", "a"])).unwrap().layer, "eager");
        assert_eq!(
            parse(&s(&["--path", "a", "--layer", "lazy", "--runs", "5"]))
                .unwrap()
                .layer,
            "lazy"
        );
    }

    // ── 0.6：T3 的口径 ───────────────────────────────────────────────────

    #[test]
    fn probe_selects_the_right_hidden_flag_and_end_mark() {
        // T3 的全部分量就在这三行里：**哪个开关、退在哪、读哪条标记**。
        // 一旦有人把 `--probe t3` 接到 `--quit-after-first-frame` 上，
        // T3 就会悄悄退化成 T1（数字看着挺好，测的是另一件事）。
        assert_eq!(Probe::T1.quit_flag(), "--quit-after-first-frame");
        assert_eq!(Probe::T1.end_mark(), "first_frame_committed");
        assert_eq!(Probe::T3.quit_flag(), "--quit-after-first-message");
        assert_eq!(
            Probe::T3.end_mark(),
            "input_ready",
            "标记名是跨工具契约（crates/shell/src/main.rs 的 TRACE_INPUT_READY）"
        );
        // 两个终点不能是同一个标记、也不能用同一个开关：否则 T3 必然等于 T1。
        assert_ne!(Probe::T1.end_mark(), Probe::T3.end_mark());
        assert_ne!(Probe::T1.quit_flag(), Probe::T3.quit_flag());
    }

    #[test]
    fn probe_defaults_to_t1_so_existing_invocations_keep_working() {
        // 既有调用（`--path x --runs 20 --layer eager`，见 run.ps1 与 RESULTS 的复跑命令）
        // 一个参数都不改也必须还是 T1 —— 加 T3 不能换掉别人正在用的那把尺子。
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(parse(&s(&["--path", "a"])).unwrap().probe, Probe::T1);
        assert_eq!(
            parse(&s(&["--path", "a", "--probe", "t3"])).unwrap().probe,
            Probe::T3
        );
        // 写错要报错，不能静默退回 t1（那会让一次「T3 测量」其实在测 T1）。
        assert!(parse(&s(&["--path", "a", "--probe", "t2"])).is_err());
        assert!(parse(&s(&["--path", "a", "--probe"])).is_err());
    }
}
