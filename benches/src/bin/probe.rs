//! `probe` — 进程启动地板测量（SPEC §13）。
//!
//! **回答的问题**：本机上一个「什么都不做」的进程要多久？目标 < 20 ms
//! （附录 A：空 Rust 程序 **17.8 ms**，20 次最小值）。
//!
//! # 两个口径，都必须报（缺一个就会读错）
//!
//! | 口径 | 含义 | 典型值 |
//! |---|---|---|
//! | `probe_ms` | 进程**内部**：`main` 第一行 → 打印前 | 0.006 ms |
//! | `wall_ms` | 进程**外部**：`CreateProcess` → 子进程退出 | ~35 ms |
//!
//! 附录 A 的 17.8 ms 与 SPEC 的 < 20 ms 指的是**后者**（进程创建 → 退出），
//! 因为那才是「用户双击图标到看见反应」里的固定开销。只报前者会得到一个
//! 好看但无意义的 0.006 ms —— R1–R7 的输出正是这样，读起来像「地板极低」，
//! 实际那句结论要靠 `research/gui-mode/` 的跨进程探针才能得出。
//!
//! R8 起本工具自己测跨进程：把自己再启动 N 次（`--self-runs`），父进程用
//! `Instant` 包住 `Command::output()`。子进程内部的那份 `probe_ms` 也一并收集，
//! 两者之差就是「进程创建 + PE 加载 + CRT 初始化」。
//!
//! **用法**：`probe [--self-runs <N>]`（默认 20）
//!
//! **输出**：一行 JSON 到 stdout，其余诊断走 stderr。

use std::io::Write;
use std::process::ExitCode;
use std::time::Instant;

use projectdocs_core::StartupTrace;

/// 自己启动自己时传的隐藏开关：子进程只测进程内部，不做嵌套测量。
const CHILD_FLAG: &str = "--child";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == CHILD_FLAG) {
        return child();
    }
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("probe: {e}");
            ExitCode::FAILURE
        }
    }
}

/// 子进程路径：只测进程内部，打印一行 JSON 就退出。
fn child() -> ExitCode {
    let proc_start = Instant::now();
    let mut trace = StartupTrace::new(proc_start);
    trace.mark("probe_enter");

    // 测量「main 里干完一件小事」的成本上限：分配 + 格式化一次。
    // 这不是业务，只是想确认启动路径上的分配不会意外变成瓶颈。
    let label = format!("probe/{}", std::env::consts::ARCH);
    trace.mark("label_built");

    let probe_ms = proc_start.elapsed().as_secs_f64() * 1000.0;

    // 用 BufWriter + 一次 write_all：避免 println! 的逐次加锁与多次系统调用干扰测量。
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let _ = writeln!(out, "{{\"probe_ms\": {probe_ms:.3}}}");
    let _ = out.flush();

    eprintln!("probe: label={label}");
    eprint!("{}", trace.report());
    ExitCode::SUCCESS
}

fn run(args: &[String]) -> Result<(), String> {
    let mut runs = 20u32;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--self-runs" => {
                let v = args.get(i + 1).ok_or("--self-runs 缺少取值")?;
                runs = v
                    .parse::<u32>()
                    .map_err(|_| format!("--self-runs 需要正整数，得到 {v:?}"))?;
                if runs == 0 {
                    return Err("--self-runs 至少为 1".into());
                }
                i += 2;
            }
            "--help" | "-h" => {
                print_help();
                return Ok(());
            }
            other => return Err(format!("未知参数：{other}")),
        }
    }

    // 先跑一次子进程（也起预热作用：让 exe 的映像页与目录项进缓存）。
    // 这一轮**不计入**统计 —— 与 `startup` / `open` 的预热纪律一致。
    let _ = spawn_child()?;

    let mut wall = Vec::with_capacity(runs as usize);
    let mut inner = Vec::with_capacity(runs as usize);
    let mut failed = 0usize;
    for k in 0..runs {
        match spawn_child() {
            Ok((w, p)) => {
                wall.push(w);
                inner.push(p);
            }
            Err(e) => {
                failed += 1;
                if failed <= 3 {
                    eprintln!("第 {} 次失败：{e}", k + 1);
                }
            }
        }
    }
    if wall.is_empty() {
        return Err(format!("{runs} 次启动全部失败"));
    }

    let wall_p50 = percentile(&wall, 50);
    let wall_min = wall.iter().copied().min().unwrap_or(0);
    let inner_p50 = percentile(&inner, 50);
    eprintln!(
        "probe: 跨进程 {} 次 / wall p50 {wall_p50} µs / min {wall_min} µs / 进程内 p50 {inner_p50} µs / 两者之差 = 进程创建 {} µs",
        wall.len(),
        wall_p50.saturating_sub(inner_p50),
    );
    println!(
        concat!(
            "{{\"probe\":\"probe\",\"self_runs\":{},\"wall_us_p50\":{},\"wall_us_min\":{},",
            "\"wall_us_p90\":{},\"inner_us_p50\":{},\"process_create_us_p50\":{},",
            "\"floor_target_us\":20000,\"failed\":{}}}"
        ),
        wall.len(),
        wall_p50,
        wall_min,
        percentile(&wall, 90),
        inner_p50,
        wall_p50.saturating_sub(inner_p50),
        failed,
    );
    Ok(())
}

fn print_help() {
    println!(
        "\
probe — 进程启动地板（SPEC §13，目标 < 20 ms）

用法：
  probe [--self-runs <N>]

选项：
  --self-runs <N>   自己启动自己多少次，默认 20（每轮一个新进程）

输出：一行 JSON 到 stdout
  {{\"probe\":\"probe\",\"self_runs\":N,
    \"wall_us_p50\":N,\"wall_us_min\":N,\"wall_us_p90\":N,
    \"inner_us_p50\":N,\"process_create_us_p50\":N,
    \"floor_target_us\":20000,\"failed\":N}}
  wall_*  = 进程创建 → 退出（附录 A 的 17.8 ms 与 SPEC 的 < 20 ms 指这个）
  inner_* = main 第一行 → 打印前（进程内部，测不到进程创建）"
    );
}

/// 起一个子进程，返回 `(墙上时间 µs, 进程内耗时 µs)`。
fn spawn_child() -> Result<(u64, u64), String> {
    let exe = std::env::current_exe().map_err(|e| format!("取自身路径失败：{e}"))?;
    let t0 = Instant::now();
    let out = std::process::Command::new(&exe)
        .arg(CHILD_FLAG)
        .output()
        .map_err(|e| format!("无法启动 {}：{e}", exe.display()))?;
    let wall_us = t0.elapsed().as_micros() as u64;
    if !out.status.success() {
        return Err(format!("子进程退出码 {:?}", out.status.code()));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let inner_us = parse_probe_us(&text).ok_or_else(|| {
        format!(
            "子进程 stdout 里没有 probe_ms：{:?}",
            text.lines().take(2).collect::<Vec<_>>()
        )
    })?;
    Ok((wall_us, inner_us))
}

/// 从 `{"probe_ms": 0.006}` 里取出微秒数。
fn parse_probe_us(text: &str) -> Option<u64> {
    let start = text.find("\"probe_ms\"")?;
    let rest = &text[start..];
    let colon = rest.find(':')?;
    let rest = &rest[colon + 1..];
    let end = rest.find('}')?;
    let ms: f64 = rest[..end].trim().parse().ok()?;
    Some((ms * 1000.0).round() as u64)
}

/// 最近秩百分位。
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_shape_is_parseable_by_eye_and_by_simple_parsers() {
        // 只验证格式约定（键名 + 3 位小数），不启动真正的测量。
        let sample = format!("{{\"probe_ms\": {:.3}}}", 1.5_f64);
        assert_eq!(sample, "{\"probe_ms\": 1.500}");
        assert!(sample.starts_with("{\"probe_ms\": "));
        assert!(sample.ends_with('}'));
    }

    #[test]
    fn child_output_is_parsed_back_to_microseconds() {
        assert_eq!(parse_probe_us("{\"probe_ms\": 0.006}"), Some(6));
        assert_eq!(parse_probe_us("{\"probe_ms\": 1.500}"), Some(1500));
        assert_eq!(parse_probe_us("nope"), None);
        assert_eq!(parse_probe_us("{\"probe_ms\": }"), None);
    }

    #[test]
    fn percentile_is_nearest_rank() {
        let v = [10u64, 20, 30, 40, 50];
        assert_eq!(percentile(&v, 50), 30);
        assert_eq!(percentile(&v, 100), 50);
        assert_eq!(percentile(&[], 50), 0);
    }
}
