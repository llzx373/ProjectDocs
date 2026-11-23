//! `bw` — 扫描吞吐与线程扩展性（SPEC §13 / §7.3）。
//!
//! **回答的问题**：给 1 GiB 文件建稀疏行索引，单线程多快？加到 2/4/8/16 线程还能
//! 快多少？SPEC §7.3 的结论是「索引必须并行，并行度 ≥ 8」，本工具就是它的直接验证。
//!
//! # 口径（决定这个数字有没有意义）
//!
//! - 每个线程数跑 **`--runs` 轮**，每轮都是**一次完整的索引构建**（新的 `IndexBuild`）。
//! - 计时**只算 `IndexBuild::build`**：不含打开文件、不含侧车读写、不含 rayon 线程池
//!   的创建（池在计时之外建好并复用）。
//! - 吞吐 = `文件字节 / 中位耗时`。用中位数而不是平均：单次抖动（被抢占、缺页）
//!   会把平均值拉歪，而中位数回答的正是「典型情况下能到多少」。
//! - 侧车**不参与**：本工具测的是原始扫描能力，读侧车会把耗时压到毫秒级、失去意义。
//!
//! # 为什么线程扩展比不一定是线性的
//!
//! 分块粒度是 64 MiB（SPEC §5.2 的 L1）。1 GiB 只有 16 个区间，所以：
//!
//! | 线程数 | 每线程拿到的区间数 | 负载均衡 |
//! |---|---|---|
//! | 1 | 16 | 完美 |
//! | 8 | 2 | 完美 |
//! | 16 | 1 | 完美 |
//!
//! 也就是说 1 GiB 在 ≤ 16 线程下**不会**因为分块不足而浪费核 —— 扩展比的瓶颈只可能
//! 是内存带宽或页错误。SPEC §7.3 的断言（8 线程 ≈ 12 倍）要的是「数据已在内存」的
//! 条件；冷缓存下第一次读完 1 GiB 受磁盘/页错误支配，加速比会明显更低。
//! 本工具**如实报告**，不做冷热分辨以外的修饰。
//!
//! # 用法与输出
//!
//! ```text
//! bw --path <文件> --threads 1,2,4,8,16 [--runs <N>]
//! ```
//!
//! 每行一个 JSON 到 stdout（便于 `ConvertFrom-Json` / `jq` 逐行消费），诊断走 stderr。

use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use projectdocs_core::{Document, IndexBuild};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("bw: {e}");
            ExitCode::FAILURE
        }
    }
}

struct Args {
    path: String,
    threads: Vec<usize>,
    runs: u32,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut path = None;
    let mut threads = vec![1usize, 2, 4, 8];
    let mut runs = 3u32;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--path" => {
                path = Some(args.get(i + 1).cloned().ok_or("--path 缺少取值")?);
                i += 2;
            }
            "--threads" => {
                let v = args.get(i + 1).ok_or("--threads 缺少取值")?;
                // 支持 `4` 与 `1,2,4,8,16` 两种写法
                let mut parsed = Vec::new();
                for part in v.split(',') {
                    let n = part
                        .trim()
                        .parse::<usize>()
                        .map_err(|_| format!("--threads 需要正整数列表，得到 {v:?}"))?;
                    if n == 0 {
                        return Err("--threads 的每一项至少为 1".into());
                    }
                    parsed.push(n);
                }
                if parsed.is_empty() {
                    return Err("--threads 不能为空".into());
                }
                threads = parsed;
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
            "--help" | "-h" => {
                print_help();
                std::process::exit(0);
            }
            other => return Err(format!("未知参数：{other}")),
        }
    }
    Ok(Args {
        path: path.ok_or("缺少 --path")?,
        threads,
        runs,
    })
}

fn print_help() {
    println!(
        "\
bw — 扫描吞吐与线程扩展性（SPEC §7.3）

用法：
  bw --path <文件> --threads 1,2,4,8,16 [--runs <N>]

选项：
  --path <文件>       要建索引的文件
  --threads <列表>    线程数列表（逗号分隔），默认 1,2,4,8
  --runs <N>          每个线程数重复次数，默认 3

输出：每行一个 JSON 到 stdout
  {{\"probe\":\"bw\",\"file_bytes\":N,\"threads\":8,\"runs\":N,
    \"us_p50\":..,\"us_min\":..,\"gbps_p50\":..,\"speedup_vs_1t\":..}}"
    );
}

fn run(args: &[String]) -> Result<(), String> {
    let a = parse(args)?;
    let path = Path::new(&a.path);
    let file_bytes = std::fs::metadata(path)
        .map_err(|e| format!("无法读取 {}: {e}", a.path))?
        .len();
    if file_bytes == 0 {
        return Err("空文件没有可测的吞吐".into());
    }

    // 单线程基准：用来算加速比。必须第一个测（先测热的会让后面的数字偏乐观）。
    let mut baseline_med = None;

    for &threads in &a.threads {
        // 线程池建在计时之外：建池要花几十微秒，那不该记进扫描耗时。
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .map_err(|e| format!("建线程池失败（{threads} 线程）：{e}"))?;

        let mut samples = Vec::with_capacity(a.runs as usize);
        for r in 0..a.runs {
            let mut doc = Document::open(path).map_err(|e| format!("打开 {}: {e}", a.path))?;
            let build = IndexBuild::new();
            let t0 = Instant::now();
            let idx = build
                .build(&mut doc, Some(&pool))
                .map_err(|e| format!("第 {} 轮建索引失败：{e}", r + 1))?;
            let us = t0.elapsed().as_micros() as u64;
            // 建索引必须真的完成：没扫完的数字不代表吞吐。
            debug_assert!(idx.is_complete());
            samples.push(us);
            drop(doc);
        }

        let med = percentile(&samples, 50);
        let mn = samples.iter().copied().min().unwrap_or(0);
        // GB/s = 字节 / 秒。耗时是微秒，所以 `字节 / (µs × 1000)` 就是 GB/s
        // （1 GB/s = 1e9 B/s = 1e3 B/µs）。吞吐取**最小值**：那是「没有干扰时能到多快」。
        let gbps_min = gbps(file_bytes, mn);
        let gbps_p50 = gbps(file_bytes, med);

        if threads == 1 || baseline_med.is_none() {
            baseline_med = Some(med.max(1));
        }
        // 加速比 = 单线程耗时 / 本线程数耗时。> 1 才是变快。
        let speedup = baseline_med.map(|b| b as f64 / med.max(1) as f64);

        println!(
            concat!(
                "{{\"probe\":\"bw\",\"file_bytes\":{},\"threads\":{},\"runs\":{},",
                "\"us_p50\":{},\"us_min\":{},\"gbps_p50\":{:.3},\"gbps_min\":{:.3},",
                "\"speedup_vs_1t\":{}}}"
            ),
            file_bytes,
            threads,
            samples.len(),
            med,
            mn,
            gbps_p50,
            gbps_min,
            speedup
                .map(|s| format!("{s:.2}"))
                .unwrap_or_else(|| "null".into()),
        );
    }
    Ok(())
}

/// 吞吐（GB/s）。`us` 为 0 时返回 0，避免除零。
fn gbps(bytes: u64, us: u64) -> f64 {
    if us == 0 {
        return 0.0;
    }
    bytes as f64 / (us as f64 * 1000.0)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_accepts_a_list_of_threads() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(
            parse(&s(&["--path", "a", "--threads", "1,2,4,8,16"]))
                .unwrap()
                .threads,
            vec![1, 2, 4, 8, 16]
        );
        assert_eq!(
            parse(&s(&["--path", "a", "--threads", "4"]))
                .unwrap()
                .threads,
            vec![4]
        );
        assert_eq!(
            parse(&s(&["--path", "a"])).unwrap().threads,
            vec![1, 2, 4, 8]
        );
    }

    #[test]
    fn parse_rejects_bad_thread_lists() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(parse(&s(&["--path", "a", "--threads", "0"])).is_err());
        assert!(parse(&s(&["--path", "a", "--threads", "x"])).is_err());
        assert!(parse(&s(&["--path", "a", "--threads", ""])).is_err());
        assert!(parse(&s(&["--path", "a", "--threads", "1,,2"])).is_err());
        assert!(parse(&s(&["--threads", "2"])).is_err(), "缺 --path");
    }

    #[test]
    fn parse_defaults_runs_to_three() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(parse(&s(&["--path", "a"])).unwrap().runs, 3);
        assert_eq!(parse(&s(&["--path", "a", "--runs", "5"])).unwrap().runs, 5);
        assert!(parse(&s(&["--path", "a", "--runs", "0"])).is_err());
    }

    #[test]
    fn percentile_is_nearest_rank() {
        let v = [10u64, 20, 30, 40, 50];
        assert_eq!(percentile(&v, 50), 30);
        assert_eq!(percentile(&v, 0), 10);
        assert_eq!(percentile(&v, 100), 50);
        assert_eq!(percentile(&[], 50), 0);
    }
}
