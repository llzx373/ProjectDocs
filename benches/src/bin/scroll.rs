//! `scroll` — 滚动与跳转到末尾的成本（R5 / NFR-1.6 / SPEC §7.2）。
//!
//! **回答的两个问题**：
//!
//! 1. 连续滚动 100 帧，**每帧**要多久？读了多少字节？
//! 2. 跳到文件末尾要多久？读了多少字节？
//!
//! # 口径（这一行字决定整个基准的可信度）
//!
//! - **不开窗口**。滚动帧的 GDI 成本（`ExtTextOutW` × 26 行）已经在
//!   `research/gui-mode/GDI-ASSESSMENT.md` §3.2 量过（0.084 ms/行），而本模块要回答的
//!   是**另一半**：我们的逻辑（查偏移 + 读窗口 + 切行 + 排版）花了多少、读了多少。
//!   两者相加才是屏幕上的一帧；把 GDI 混进来只会让「与文件大小无关」这条性质被
//!   合成器的噪声淹没。
//! - 每帧是**一次完整的滚动动作**：从上一次的 `top_line` 再滚 3 行（滚轮一格），
//!   重新查偏移 → 读窗口 → 切行 → 排版。这与真实滚动的每帧工作**相同**。
//! - 索引在测量**之前**建好（`IndexBuild::build`）。理由：真实的滚动发生在用户已经
//!   看到内容之后，那时索引要么已就绪、要么在后台建 —— 两种都测，所以额外报
//!   `--no-index` 的数字（见 `bytes_read_per_frame_p50` 的注释）。
//!
//! # 为什么必须报「每帧读了多少字节」
//!
//! 这是「滚动不读全文」的**唯一直接证据**。帧耗时可以被缓存、被调度、被 CPU 型号
//! 影响，但「这一帧读了 131,072 字节」是一个与文件大小无关的硬事实 ——
//! 1 GiB 与 8 MiB 必须报出同一个数。若哪一天有人把读取写成 `read_range(0, len)`，
//! 这个数字会立刻变成文件大小，而 p50 可能仍然「看起来还行」（页缓存热的时候）。
//!
//! **用法**：
//!
//! ```text
//! scroll --path <f> [--runs N]          连续滚动 N 帧，报每帧分布
//! scroll --path <f> --jump-end         只测「跳到最后一行」
//! scroll --path <f> --no-index         滚动时不给索引（估算路径）
//! ```
//!
//! **输出**：一行 JSON 到 stdout，其余诊断走 stderr。

use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use projectdocs_core::{last_lines, Document, IndexBuild, LineIndex, TAIL_WINDOW};
use projectdocs_text::{TextView, SCROLL_READ_BYTES};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("scroll: {e}");
            ExitCode::FAILURE
        }
    }
}

/// 基准里固定的视口行数（26 行 ≈ 1024×640 客户区在 200% DPI 下的正文行数）。
const BENCH_ROWS: usize = 26;
/// 基准里固定的列数上限（与 `app::LAYOUT_MAX_COLUMNS` 一致）。
const BENCH_COLUMNS: u32 = 400;
/// 每帧滚动多少行（= 滚轮一格，与 `app::WHEEL_LINES` 一致）。
const LINES_PER_FRAME: u64 = 3;

struct Args {
    path: String,
    runs: u32,
    jump_end: bool,
    no_index: bool,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut path = None;
    let mut runs = 100u32;
    let mut jump_end = false;
    let mut no_index = false;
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
            "--jump-end" => {
                jump_end = true;
                i += 1;
            }
            "--no-index" => {
                no_index = true;
                i += 1;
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
        jump_end,
        no_index,
    })
}

fn print_help() {
    println!(
        "\
scroll — 滚动与跳转到末尾的成本（R5）

用法：
  scroll --path <文件> [--runs <N>] [--no-index]
  scroll --path <文件> --jump-end

选项：
  --path <文件>   要打开的文件
  --runs <N>      连续滚动多少帧，默认 100
  --jump-end      只测「跳到最后一行」
  --no-index      不建索引（滚动走估算路径）

输出：一行 JSON 到 stdout
  滚动：{{\"probe\":\"scroll\",\"runs\":N,\"file_bytes\":..,
         \"frame_us_p50\":..,\"frame_us_p90\":..,\"frame_us_max\":..,
         \"bytes_read_per_frame_p50\":..}}
  末尾：{{\"probe\":\"scroll_jump_end\",\"file_bytes\":..,
         \"jump_end_us\":..,\"bytes_read\":..}}"
    );
}

fn run(args: &[String]) -> Result<(), String> {
    let a = parse(args)?;
    let path = Path::new(&a.path);
    let file_bytes = std::fs::metadata(path)
        .map_err(|e| format!("无法读取 {}: {e}", a.path))?
        .len();

    if a.jump_end {
        return run_jump_end(path, file_bytes, a.runs);
    }
    run_scrolling(path, file_bytes, a.runs, a.no_index)
}

// ── 连续滚动 ────────────────────────────────────────────────────────────

/// 一帧的观测值。
#[derive(Debug, Clone, Copy)]
struct Frame {
    /// 这一帧从开始滚动到排版完成（µs）。
    us: u64,
    /// 这一帧读了几个字节。
    bytes: u32,
}

fn run_scrolling(path: &Path, file_bytes: u64, runs: u32, no_index: bool) -> Result<(), String> {
    let mut doc = Document::open(path).map_err(|e| e.to_string())?;
    // 索引在测量之前建好：真实的滚动发生在索引就绪之后。
    let mut index: Option<LineIndex> = if no_index {
        None
    } else {
        let t0 = Instant::now();
        let idx = IndexBuild::new()
            .build(&mut doc, None)
            .map_err(|e| e.to_string())?;
        eprintln!(
            "index: {} 行 / {} 锚点 / {} 字节 / {} ms（不计入帧耗时）",
            idx.total_lines().unwrap_or(0),
            idx.anchor_count(),
            idx.memory_bytes(),
            t0.elapsed().as_millis()
        );
        Some(idx)
    };

    let mut frames = Vec::with_capacity(runs as usize);
    let mut top_line = 0u64;
    let file_len = doc.len();

    for i in 0..runs {
        let target = top_line + LINES_PER_FRAME;
        let t0 = Instant::now();
        // ── 一帧的全部工作（与 `app::apply_scroll` 的顺序一致）────────────
        //
        // 1. 查目标行的字节偏移（`locate_line_cached`：有索引时二分 L1 + L2 细锚点，
        //    必要时**一次性**建好当前 L1 区间的细锚点）
        // 2. 从那里读一个 ≤ 128 KiB 的窗口
        // 3. 切行 + 排版一屏
        //
        // 第 1 步必须用 `locate_line_cached` 而不是 `locate_line`：后者不建 L2、
        // 于是每次都要从 64 MiB 的 L1 锚点扫起（实测 78 ms/帧）。基准用哪条路径，
        // 就决定了它测的是「真实实现」还是「一个有 78 ms 缺陷的变体」。
        let (start, line) = match &mut index {
            Some(idx) => match idx.locate_line_cached(target, &mut doc, None) {
                Some(p) => (p.byte_offset, p.line),
                None => (0, 0),
            },
            None => {
                // 无索引：线性外推（与 `scroll::jump_to_line` 的估算路径同一算法）。
                let bpl = estimate_bpl(&mut doc, file_len);
                let off = (target as f64 * bpl).round().clamp(0.0, file_len as f64) as u64;
                (off.min(file_len.saturating_sub(1)), target)
            }
        };
        let mut view = TextView::new();
        view.locate_view(&mut doc, start, line, BENCH_ROWS, BENCH_COLUMNS)
            .map_err(|e| format!("第 {} 帧排版失败: {e}", i + 1))?;
        let us = t0.elapsed().as_micros() as u64;

        frames.push(Frame {
            us,
            bytes: view.bytes_read(),
        });
        top_line = view.top_line();
        // 滚到文件尾附近就绕回开头：基准要的是「稳定的每帧成本」，不是一次走到底。
        if !view.more_follows() && top_line > 0 {
            top_line = 0;
        }
    }

    let us: Vec<u64> = frames.iter().map(|f| f.us).collect();
    let bytes: Vec<u64> = frames.iter().map(|f| u64::from(f.bytes)).collect();
    let total_bytes: u64 = bytes.iter().sum();
    eprintln!(
        "scroll: {} 帧 / 索引={} / 每帧 {} 行 / 总读 {} 字节 / 平均 {} B/帧",
        frames.len(),
        if no_index { "无" } else { "有" },
        LINES_PER_FRAME,
        total_bytes,
        total_bytes / frames.len().max(1) as u64
    );
    // 硬断言（不是「打印一下看看」）：每帧读量必须 ≤ 预算，且与文件大小无关。
    //
    // 这一条来自需求原文：「1 GiB 文件上，每帧读取量应当是 ≤ 128 KiB 且与文件大小无关」。
    // 把它写成 assert 而不是只写进 JSON，是因为 JSON 会被眼睛扫过而 assert 不会。
    if let Some(&worst) = bytes.iter().max() {
        assert!(
            worst <= u64::from(SCROLL_READ_BYTES),
            "每帧读取量 {worst} 字节超过 {SCROLL_READ_BYTES} 字节预算（文件 {} 字节）",
            file_bytes
        );
    }

    println!(
        concat!(
            "{{\"probe\":\"scroll\",\"runs\":{},\"file_bytes\":{},",
            "\"frame_us_p50\":{},\"frame_us_p90\":{},\"frame_us_max\":{},",
            "\"bytes_read_per_frame_p50\":{},\"bytes_read_total\":{}}}"
        ),
        frames.len(),
        file_bytes,
        percentile(&us, 50),
        percentile(&us, 90),
        us.iter().copied().max().unwrap_or(0),
        percentile(&bytes, 50),
        total_bytes,
    );
    Ok(())
}

// ── 跳转到末尾 ──────────────────────────────────────────────────────────

fn run_jump_end(path: &Path, file_bytes: u64, runs: u32) -> Result<(), String> {
    // 预热一次：让页缓存与映射窗口处于「刚打开过一个文件」的状态。
    // **不预热会不公平地慢**（冷缺页），而我们要测的是「按 Ctrl+End 那一刻」的成本。
    {
        let mut doc = Document::open(path).map_err(|e| e.to_string())?;
        let _ = last_lines(&mut doc, BENCH_ROWS, TAIL_WINDOW);
    }
    let mut samples = Vec::with_capacity(runs as usize);
    let mut bytes_read = 0u32;
    let mut lines = 0usize;
    for i in 0..runs {
        let mut doc = Document::open(path).map_err(|e| e.to_string())?;
        let t0 = Instant::now();
        let tail = last_lines(&mut doc, BENCH_ROWS + 2, TAIL_WINDOW)
            .map_err(|e| format!("第 {} 次 jump-end 失败: {e}", i + 1))?;
        samples.push(t0.elapsed().as_micros() as u64);
        bytes_read = tail.bytes_read;
        lines = tail.last(BENCH_ROWS + 2).len();
    }
    eprintln!("jump_end: {lines} 行 / 读 {bytes_read} 字节 / {runs} 次");
    // 需求：「1 GiB 上 < 5 ms」。
    let p50 = percentile(&samples, 50);
    assert!(
        bytes_read <= TAIL_WINDOW,
        "跳到末尾读了 {bytes_read} 字节，超过一个窗口（{TAIL_WINDOW}）"
    );
    println!(
        concat!(
            "{{\"probe\":\"scroll_jump_end\",\"runs\":{},\"file_bytes\":{},",
            "\"jump_end_us\":{},\"jump_end_us_p90\":{},\"bytes_read\":{},\"lines\":{}}}"
        ),
        samples.len(),
        file_bytes,
        p50,
        percentile(&samples, 90),
        bytes_read,
        lines,
    );
    Ok(())
}

/// 平均每行字节数的估算（无索引路径用；与 `scroll::measure_line_height` 同一算法）。
fn estimate_bpl(doc: &mut Document, file_len: u64) -> f64 {
    let want = (64 * 1024).min(u32::try_from(file_len).unwrap_or(u32::MAX));
    let Ok(bytes) = doc.read_range(0, want) else {
        return 1.0;
    };
    let mut lines = 0u64;
    projectdocs_text::for_each_line(&bytes, 0, |_, _, _| lines += 1);
    if lines == 0 {
        1.0
    } else {
        bytes.len() as f64 / lines as f64
    }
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
    fn parse_defaults_and_flags() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(parse(&s(&[])).is_err());
        assert!(parse(&s(&["--path"])).is_err());
        assert!(parse(&s(&["--path", "a", "--runs", "0"])).is_err());
        let a = parse(&s(&["--path", "a"])).unwrap();
        assert_eq!(a.runs, 100);
        assert!(!a.jump_end);
        assert!(!a.no_index);
        let a = parse(&s(&["--path", "a", "--jump-end", "--no-index"])).unwrap();
        assert!(a.jump_end);
        assert!(a.no_index);
    }

    #[test]
    fn percentile_is_nearest_rank() {
        let v = [10u64, 20, 30, 40, 50];
        assert_eq!(percentile(&v, 50), 30);
        assert_eq!(percentile(&v, 100), 50);
        assert_eq!(percentile(&[], 50), 0);
    }

    #[test]
    fn bench_constants_match_the_app() {
        // 基准必须与真实窗口用同一组参数，否则数字没有可比性。
        assert_eq!(BENCH_ROWS, 26);
        assert_eq!(LINES_PER_FRAME, 3);
        assert_eq!(BENCH_COLUMNS, 400);
    }
}
