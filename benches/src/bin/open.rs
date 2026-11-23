//! `open` — 打开成本分解（SPEC §13）。
//!
//! **回答的问题**：打开一个文件要多久？它与文件大小有关吗？
//!
//! **口径**（这一行字决定了整个基准的可信度）：
//!
//! - 每次 `run` 都是**一次干净的打开**：新的 `Document`、新的映射、新的片段树。
//! - 计时用进程内 `Instant`，从「开始 open」到「首屏扫完」（`first_screen_scan` 标记）。
//! - **打开路径之外什么都不做**：不建索引、不数行数、不读全文、不落盘。
//! - 报 p50 与 min：p50 是典型值，min 是「没有干扰时能到多快」。两者一起看，
//!   才能区分「本来就慢」与「被调度/缺页拖慢」。
//!
//! **用法**：`open --path <p> --runs <N>`
//!
//! **输出**：一行 JSON 到 stdout，其余诊断走 stderr。
//!
//! # 为什么还要报 `first_screen_us`
//!
//! 「打开快」有两种含义：结构建得快（`map_us`），和首屏有内容可画（`total_us`）。
//! 把两者分开报，才能看出将来谁会成为瓶颈 —— 也让「1 GiB 与 8 MiB 同量级」
//! 这个断言有具体的数字可对照。

use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use projectdocs_core::{
    Document, IndexBuild, OpenOptions, StartupTrace, FIRST_SCREEN_BYTES, TRACE_DOC_READY,
    TRACE_FIRST_SCREEN_SCAN, TRACE_MAP_OPEN,
};
use projectdocs_text::TextView;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("open: {e}");
            ExitCode::FAILURE
        }
    }
}

struct Args {
    path: String,
    runs: u32,
    /// `--no-index`：跳过索引测量（R1/R3 的老口径，只看首屏）。
    no_index: bool,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut path = None;
    let mut runs = 10u32;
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
        no_index,
    })
}

fn print_help() {
    println!(
        "\
open — 打开成本分解（映射 / 首屏 / 索引）

用法：
  open --path <文件> [--runs <N>] [--no-index]

选项：
  --path <文件>   要打开的文件
  --runs <N>      重复次数，默认 10
  --no-index      不测索引（R1/R3 的老口径）

输出：一行 JSON 到 stdout
  {{\"probe\":\"open\",\"file_bytes\":N,\"runs\":N,
    \"map_us_p50\":..,\"map_us_min\":..,
    \"first_screen_us_p50\":..,
    \"total_us_p50\":..,\"total_us_min\":..,
    \"index_us_p50\":..,\"index_us_warm_p50\":..,
    \"index_anchors\":..,\"index_bytes\":..,\"sidecar\":..}}"
    );
}

/// 一次打开的测量结果。
#[derive(Debug, Clone, Copy)]
struct Sample {
    map_us: u64,
    bytes_read: u32,
    first_screen_us: u64,
    /// 首屏切分 + 布局耗时（µs）。R3 新增：这是「要画什么已经定了」的成本。
    layout_us: u64,
    /// 排出来的行数（证明只排一屏）。
    rows: usize,
    /// 切出来的总行数（在 64 KiB 之内）。
    scanned_lines: u64,
    total_us: u64,
}

fn run(args: &[String]) -> Result<(), String> {
    let a = parse(args)?;
    let path = Path::new(&a.path);

    // 先确认路径可用，否则后面 N 次都失败、错误还会重复 N 遍。
    let file_bytes = std::fs::metadata(path)
        .map_err(|e| format!("无法读取 {}: {e}", a.path))?
        .len();

    // 预热一次（不计入统计）：让路径字符串、清单一类的一次性分配、以及
    // 文件系统的首次目录项缓存发生在测量之外。**映射页本身**不算预热 ——
    // 每次 run 都是一个全新的 Document，页是否已在缓存里由操作系统决定，
    // 这正是我们要观察的现实。
    let _ = measure(path).map_err(|e| format!("预热失败: {e}"))?;

    let mut samples = Vec::with_capacity(a.runs as usize);
    for i in 0..a.runs {
        let s = measure(path).map_err(|e| format!("第 {} 次失败: {e}", i + 1))?;
        samples.push(s);
    }

    let map_us: Vec<u64> = samples.iter().map(|s| s.map_us).collect();
    let fs_us: Vec<u64> = samples.iter().map(|s| s.first_screen_us).collect();
    let layout_us: Vec<u64> = samples.iter().map(|s| s.layout_us).collect();
    let total_us: Vec<u64> = samples.iter().map(|s| s.total_us).collect();
    let rows: Vec<u64> = samples.iter().map(|s| s.rows as u64).collect();
    let lines: Vec<u64> = samples.iter().map(|s| s.scanned_lines).collect();

    // ── R4：索引耗时（冷 = 无侧车；热 = 侧车命中）───────────────────────
    //
    // 冷与热是两个**不同的问题**：
    //   `index_us_p50`       建一次索引要多久（后台扫描，SPEC §6.1 步骤 7）
    //   `index_us_warm_p50`  侧车命中要多久（打开路径上真正会走的那条）
    // 所以分两个字段报，不相加、不取平均。
    let mut index_cold = 0u64;
    let mut index_warm = 0u64;
    let mut index_anchors = 0usize;
    let mut index_bytes = 0usize;
    let mut sidecar = "skipped";
    if !a.no_index {
        let ic = measure_index(path, &samples).map_err(|e| format!("索引测量失败: {e}"))?;
        index_cold = ic.cold_us;
        index_warm = ic.warm_us;
        index_anchors = ic.anchors;
        index_bytes = ic.bytes;
        sidecar = ic.sidecar;
    }

    // 一行 JSON 到 stdout。
    println!(
        concat!(
            "{{\"probe\":\"open\",\"file_bytes\":{},\"runs\":{},\"read_bytes\":{},",
            "\"map_us_p50\":{},\"map_us_min\":{},",
            "\"first_screen_us_p50\":{},\"layout_us_p50\":{},\"layout_us_min\":{},\"layout_us_p90\":{},",
            "\"rows_p50\":{},\"scanned_lines_p50\":{},\"total_us_p50\":{},\"total_us_min\":{},",
            "\"index_us_p50\":{},\"index_us_warm_p50\":{},",
            "\"index_anchors\":{},\"index_bytes\":{},\"sidecar\":\"{}\"}}"
        ),
        file_bytes,
        a.runs,
        samples.first().map(|s| s.bytes_read).unwrap_or(0),
        percentile(&map_us, 50),
        min(&map_us),
        percentile(&fs_us, 50),
        percentile(&layout_us, 50),
        min(&layout_us),
        percentile(&layout_us, 90),
        percentile(&rows, 50),
        percentile(&lines, 50),
        percentile(&total_us, 50),
        min(&total_us),
        index_cold,
        index_warm,
        index_anchors,
        index_bytes,
        sidecar,
    );
    Ok(())
}

/// 索引测量的结果。
struct IndexMeasurement {
    /// 冷索引耗时（µs）：删掉侧车后建一次。
    cold_us: u64,
    /// 侧车命中的加载耗时（µs）。
    warm_us: u64,
    /// L1 锚点数。
    anchors: usize,
    /// 索引内存占用（字节，`size_of` 精确算）。
    bytes: usize,
    /// 侧车状态（`saved` / `write_failed`）。
    sidecar: &'static str,
}

/// 测「冷索引」与「侧车命中」。
///
/// # 为什么冷的只测一次
///
/// 冷索引要真的扫完整个文件（1 GiB 约 300 ms）。测 10 次就是 3 秒，而且**第一次之后
/// 页缓存已经热了**，后面 9 次测的是内存带宽而不是「打开一个文件」的现实。
/// 所以冷只取一次、如实报告；热（侧车）是微秒级，取 `runs` 次的中位数才有意义。
fn measure_index(path: &Path, samples: &[Sample]) -> Result<IndexMeasurement, String> {
    let sidecar = projectdocs_core::indexfile::sidecar_path(path);
    // 保证从「无侧车」开始。
    let _ = std::fs::remove_file(&sidecar);

    // ── 冷 ────────────────────────────────────────────────────────────
    let mut doc = Document::open(path).map_err(|e| e.to_string())?;
    let build = IndexBuild::new();
    let t0 = Instant::now();
    let idx = build.build(&mut doc, None).map_err(|e| e.to_string())?;
    let cold_us = t0.elapsed().as_micros() as u64;
    if !idx.is_complete() {
        return Err("索引没有完成（不应发生：没有取消）".into());
    }
    let anchors = idx.anchor_count();
    let bytes = idx.memory_bytes();

    // 写侧车（下次打开就能命中）。
    let hash =
        projectdocs_core::indexfile::first_mib_hash(doc.map_mut()).map_err(|e| e.to_string())?;
    let wrote = projectdocs_core::indexfile::save(path, &idx, hash).map_err(|e| e.to_string())?;
    drop(doc);

    // ── 热：侧车命中 ──────────────────────────────────────────────────
    // 与打开路径完全一致：开映射 → 读侧车头 → 三项信任判断（含首 1 MiB 哈希）。
    let mut warm = Vec::with_capacity(samples.len());
    for _ in 0..samples.len().max(1) {
        let mut map =
            projectdocs_core::SegmentedMap::open(path, None).map_err(|e| e.to_string())?;
        let t0 = Instant::now();
        let loaded =
            projectdocs_core::indexfile::load(path, &mut map).map_err(|e| e.to_string())?;
        warm.push(t0.elapsed().as_micros() as u64);
        if !loaded.trust.is_trusted() {
            return Err(format!("侧车未被信任：{:?}", loaded.trust));
        }
    }

    Ok(IndexMeasurement {
        cold_us,
        warm_us: percentile(&warm, 50),
        anchors,
        bytes,
        sidecar: if wrote { "saved" } else { "write_failed" },
    })
}

/// 一次干净的「打开 + 首屏布局」：新 Document → 借 64 KiB → 切行 + 排版一屏。
///
/// **不开窗口**：这个基准要证明的是「首屏布局的 CPU 成本与文件大小无关」，
/// 任何窗口/合成器的开销都会把微秒级的差异埋掉。
fn measure(path: &Path) -> Result<Sample, String> {
    let mut trace = StartupTrace::new(Instant::now());
    trace.mark("bench_start");

    let mut doc = Document::open_with(path, OpenOptions::new(), Some(&mut trace))
        .map_err(|e| e.to_string())?;
    // 借出来的 64 KiB 只用来量长度；`WindowSlice` 借用 `doc`，所以在排版之前
    // 必须先放开它（`drop` 对 `Copy` 类型是空操作，用块作用域才真的结束借用）。
    let read_bytes = {
        let window = doc
            .first_line_window_traced(FIRST_SCREEN_BYTES, &mut trace)
            .map_err(|e| e.to_string())?;
        window.len()
    };

    // ── R3：真正的首屏布局（切行 + 排版一屏）───────────────────────────
    // 用固定值而不是真实窗口高度：这个基准要比的是**文件大小**的影响，
    // 视口行数必须每次都一样。屏高取 29 行（1280×620 客户区正文区的典型值）。
    let mut view = TextView::new();
    view.load_first_screen(&mut doc, BENCH_ROWS, BENCH_COLUMNS)?;
    trace.mark("first_screen_layout");

    // 关键：读数取自 trace 标记，而不是在这里另起计时。
    // 这样 `--startuptime` 与基准报的是同一个口径。
    let map_us = trace.us_at(TRACE_MAP_OPEN).ok_or("缺少 map_open 标记")?;
    let total_us = trace
        .us_at("first_screen_layout")
        .ok_or("缺少 first_screen_layout 标记")?;
    let doc_ready = trace.us_at(TRACE_DOC_READY).ok_or("缺少 doc_ready 标记")?;
    let scan_us = trace
        .us_at(TRACE_FIRST_SCREEN_SCAN)
        .ok_or("缺少 first_screen_scan 标记")?;
    let layout_us = trace
        .delta_us_between(TRACE_FIRST_SCREEN_SCAN, "first_screen_layout")
        .ok_or("缺少 first_screen_layout 标记")?;

    Ok(Sample {
        map_us,
        first_screen_us: scan_us.saturating_sub(doc_ready),
        layout_us,
        rows: view.rows().len(),
        scanned_lines: view.scanned_lines(),
        bytes_read: read_bytes,
        total_us,
    })
}

/// 基准里固定的视口行数（与真实窗口无关，见 `measure` 的注释）。
const BENCH_ROWS: usize = 29;
/// 基准里固定的列数上限（400 列，与 `app::LAYOUT_MAX_COLUMNS` 一致）。
const BENCH_COLUMNS: u32 = 400;

/// 最近秩百分位（`values` 会被排序副本处理）。
fn percentile(values: &[u64], p: u32) -> u64 {
    if values.is_empty() {
        return 0;
    }
    let mut v = values.to_vec();
    v.sort_unstable();
    // 最近秩：ceil(p/100 * n) - 1，夹到 [0, n-1]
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
    fn percentile_is_nearest_rank() {
        let v = [10u64, 20, 30, 40, 50];
        assert_eq!(percentile(&v, 50), 30);
        assert_eq!(percentile(&v, 0), 10);
        assert_eq!(percentile(&v, 100), 50);
        assert_eq!(percentile(&v, 1), 10);
        assert_eq!(min(&v), 10);
        assert_eq!(percentile(&[], 50), 0);
    }

    #[test]
    fn percentile_sorts_its_input_copy() {
        let v = [50u64, 10, 40, 20, 30];
        assert_eq!(percentile(&v, 50), 30);
        // 原数组不变
        assert_eq!(v[0], 50);
    }

    #[test]
    fn measure_reports_three_numbers_in_order() {
        let dir = std::env::temp_dir().join("projectdocs-r1-open");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("m-{}.bin", std::process::id()));
        std::fs::write(&path, vec![b'a'; 200_000]).unwrap();
        let s = measure(&path).unwrap();
        assert!(s.total_us >= s.map_us, "{s:?}");
        assert!(s.total_us >= s.first_screen_us, "{s:?}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn parse_requires_path_and_positive_runs() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(parse(&s(&[])).is_err());
        assert!(parse(&s(&["--path"])).is_err());
        assert!(parse(&s(&["--path", "a", "--runs", "0"])).is_err());
        assert!(parse(&s(&["--path", "a", "--runs", "x"])).is_err());
        assert_eq!(parse(&s(&["--path", "a"])).unwrap().runs, 10);
        assert!(!parse(&s(&["--path", "a"])).unwrap().no_index);
        assert!(parse(&s(&["--path", "a", "--no-index"])).unwrap().no_index);
        assert_eq!(parse(&s(&["--path", "a", "--runs", "3"])).unwrap().runs, 3);
    }
}
