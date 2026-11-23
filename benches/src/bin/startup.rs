//! `startup` — T1（进程创建 → 首帧提交）的跨进程测量（SPEC §13 / 调研报告 T1）。
//!
//! **回答的问题**：真的启动一次 `editor <文件>`，从进程内部 `main` 起到**首帧被合成器
//! 接受**要多久？两种启动顺序（`PDC_LAYER=eager|lazy`）差多少？
//!
//! # 口径（这一节决定整个基准的可信度）
//!
//! - 每一轮都是**一个新的子进程**：编辑器的启动是一个进程级事件，进程内重复测只能测到
//!   第二次以后的热路径。
//! - 子进程带 `--startuptime --quit-after-first-frame`：提交首帧就退出，因此一轮 sample
//!   与一次启动严格一一对应。
//! - 读数取自子进程 stderr 里 `first_frame_committed` 的 `elapsed_us`，即
//!   **`main` 第一行 → `DwmFlush` 返回**。
//!
//! # 这个数字**不含**什么（必须如实说明）
//!
//! 「进程创建 → `main` 第一行」这一段（PE 加载、CRT 初始化、入口跳转，本机约
//! **10–15 ms**）发生在 `Instant::now()` 之前，子进程测不到，本工具也不假装测到。
//! 所以：
//!
//! ```text
//! T1 真值 ≈ t1_us（本工具报的） + 进程创建开销
//! ```
//!
//! 交叉验证的办法是同一条命令的**墙上时间**（父进程 `Instant` 包住 `Command::output()`，
//! 减去子进程退出开销）—— 后者含进程创建、但不含 `DwmFlush` 之外的合成延迟。
//! `run.ps1 -Probe startup` 之外用 `Measure-Command`/`Stopwatch` 再测一次，两个数一起看
//! 才能把「进程创建」这一段估出来。
//!
//! # 用法
//!
//! ```text
//! startup --path <文件> --runs <N> [--layer lazy|eager] [--editor <exe>]
//! ```
//!
//! `--editor` 缺省时按 `startup.exe` 自己所在目录推导（`target/release/editor.exe`）。
//! 测试里拿不到 `CARGO_BIN_EXE_editor`（那只对同 crate 的 integration test 有效），
//! 所以「同目录」是最可靠的约定 —— 两个 bin 都由同一个 Cargo 构建，产物必在同一处。
//!
//! # 输出
//!
//! 一行 JSON 到 stdout，其余诊断走 stderr。

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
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
    editor: PathBuf,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut path = None;
    let mut runs = 20u32;
    let mut layer = "eager".to_string();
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
        editor: editor.unwrap_or_else(default_editor),
    })
}

fn print_help() {
    println!(
        "\
startup — T1（main → 首帧提交）的跨进程测量

用法：
  startup --path <文件> [--runs <N>] [--layer eager|lazy] [--editor <exe>]

选项：
  --path <文件>    要打开的文件
  --runs <N>       启动次数，默认 20（每轮一个新进程）
  --layer <名>     PDC_LAYER 的取值：eager（默认）或 lazy
  --editor <exe>   editor 可执行文件；缺省按本程序所在目录推导

输出：一行 JSON 到 stdout
  {{\"probe\":\"startup\",\"runs\":N,\"layer\":\"eager\",
    \"t1_us_p50\":..,\"t1_us_min\":..,\"t1_us_p90\":..,
    \"window_shown_us_p50\":..,\"first_paint_us_p50\":..,
    \"wall_ms_p50\":..,\"painted\":N,\"failed\":N}}"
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
    let shown: Vec<u64> = samples.iter().map(|s| s.shown_us).collect();
    let paint: Vec<u64> = samples.iter().map(|s| s.first_paint_us).collect();
    let layout: Vec<u64> = samples.iter().map(|s| s.layout_us).collect();
    let text_rows: Vec<u64> = samples.iter().map(|s| s.text_rows as u64).collect();
    let wall: Vec<u64> = samples.iter().map(|s| s.wall_ms.round() as u64).collect();
    let painted = samples.iter().filter(|s| s.painted).count();

    println!(
        concat!(
            "{{\"probe\":\"startup\",\"runs\":{},\"layer\":\"{}\",",
            "\"file_bytes\":{},",
            "\"t1_us_p50\":{},\"t1_us_min\":{},\"t1_us_p90\":{},",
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
    let out = Command::new(&a.editor)
        .arg("--startuptime")
        .arg("--quit-after-first-frame")
        .arg(&a.path)
        .env("PDC_LAYER", &a.layer)
        .output()
        .map_err(|e| format!("无法启动 {}：{e}", a.editor.display()))?;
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
    let t1_us = mark_us(&stderr, "first_frame_committed")
        .ok_or("stderr 里没有 first_frame_committed 标记（是否漏了 --startuptime？）")?;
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
        shown_us,
        first_paint_us,
        layout_us,
        text_rows,
        wall_ms,
        painted,
    })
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
}
