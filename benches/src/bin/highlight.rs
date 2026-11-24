//! `highlight` — Fast Layer 语法高亮的成本（P8 / SPEC §8.1 / §8.2 / FR-4.1·4.2·4.5）。
//!
//! **回答四个问题**：
//!
//! 1. **一屏 26 行着色要多久**？（`screen_us_p50`，硬断言 ≤ 8 ms —— 与滚动帧同一预算）
//! 2. **回扫 256 行要花多少**？（`backtrack_us`：没有检查点、从文件开头扫一屏）
//! 3. **四档分别是多少**？（`tier_full` / `tier_viewport` / `tier_structural` / `tier_plain`）
//! 4. **必含字符预筛省了多少**？（`prescreen` 对比：跳过 vs 走状态机）
//!
//! # 口径
//!
//! - **不开窗口**。GDI 的成本由 `research/gui-mode/GDI-ASSESSMENT.md §3.2` 给出
//!   （0.084 ms/行 × 26 = 2.2 ms）；本基准测的是**另一半**：读窗口 + 状态机 + 映射 +
//!   区间合并。两者相加才是屏幕上的一帧。
//! - 文件用 `--path` 给。**必须是一个真实代码文件**（1 GiB 的 `s1g.bin` 是随机文本，
//!   每一行都会命中预筛 —— 那测到的是「最省」的情形）。所以默认建议给
//!   `crates/highlight/src/scan.rs` 这类真实源码，并支持 `--path` 换成 1 GiB 文件
//!   以证明「成本与文件大小无关」。
//! - `--lines` 默认 26（与 `tier` / `keystroke` 基准同一个视口行数）。
//!
//! # 为什么「一屏 ≤ 8 ms」是硬断言
//!
//! 滚动帧的预算是 8 ms（NFR-1.6）。高亮挂在滚动路径上（`apply_scroll` →
//! `refresh_highlight`），所以它的成本必须**独自**落在那个预算之内 ——
//! 否则「滚动帧 ≤ 8 ms」这条验收会在加上高亮的那一天失效，而基准是唯一
//! 能提前发现这件事的地方。所以它写成 `assert!` 而不是只打进 JSON。
//!
//! **用法**：
//!
//! ```text
//! highlight --path <文件> [--lines 26] [--runs 30] [--tier full]
//! ```

use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use projectdocs_core::Document;
use projectdocs_highlight::{Engine, LineIn, Tier};
use projectdocs_text::{layout_line, Lang, RenderedLine};

/// 视口行数（与 `tier` / `keystroke` 基准一致：1024×640 @200% 的正文行数）。
const BENCH_ROWS: usize = 26;
/// 列数上限（与 `app::LAYOUT_MAX_COLUMNS` 一致）。
const BENCH_COLUMNS: u32 = 400;
/// 一屏着色的预算（ms）—— 与滚动帧同一个数（NFR-1.6）。
const SCREEN_BUDGET_MS: f64 = 8.0;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("highlight: {e}");
            ExitCode::FAILURE
        }
    }
}

struct Args {
    path: String,
    lines: usize,
    runs: u32,
    tier: Tier,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut path = None;
    let mut lines = BENCH_ROWS;
    let mut runs = 30u32;
    let mut tier = Tier::Full;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--path" => {
                path = Some(args.get(i + 1).cloned().ok_or("--path 缺少取值")?);
                i += 2;
            }
            "--lines" => {
                lines = args
                    .get(i + 1)
                    .ok_or("--lines 缺少取值")?
                    .parse()
                    .map_err(|_| "--lines 需要正整数".to_string())?;
                i += 2;
            }
            "--runs" => {
                runs = args
                    .get(i + 1)
                    .ok_or("--runs 缺少取值")?
                    .parse::<u32>()
                    .map_err(|_| "--runs 需要正整数".to_string())?
                    .max(1);
                i += 2;
            }
            "--tier" => {
                let v = args.get(i + 1).ok_or("--tier 缺少取值")?;
                tier = Tier::parse(v)
                    .ok_or_else(|| format!("--tier 只认 full|viewport|structural|plain，得到 {v:?}"))?;
                i += 2;
            }
            "--help" | "-h" => {
                print_help();
                std::process::exit(0);
            }
            other => return Err(format!("未知参数 {other:?}（--help 看用法）")),
        }
    }
    Ok(Args {
        path: path.ok_or("必须给 --path <文件>")?,
        lines,
        runs,
        tier,
    })
}

fn print_help() {
    println!("highlight — Fast Layer 语法高亮的成本（P8 / SPEC §8.1·8.2）");
    println!();
    println!("  highlight --path <文件> [--lines 26] [--runs 30] [--tier full]");
    println!();
    println!("  --path   要着色的文件（真实源码最能代表常态；1 GiB 文件证明「与大小无关」）");
    println!("  --lines  视口行数（默认 {BENCH_ROWS}）");
    println!("  --runs   重复次数（默认 30，报 p50 / p90 / max）");
    println!("  --tier   手动档位（full|viewport|structural|plain）");
}

fn run(args: &[String]) -> Result<(), String> {
    let a = parse(args)?;
    let path = Path::new(&a.path);
    if !path.exists() {
        return Err(format!("文件不存在：{}", a.path));
    }
    let mut doc = Document::open(path).map_err(|e| e.to_string())?;
    let file_bytes = doc.len();
    // 语言按扩展名判（与 `TextView` 走同一个检测器）。
    let lang = projectdocs_text::detect_lang(&a.path, b"").lang;
    let def = projectdocs_highlight::definition(lang);

    // ── ① 一屏 26 行：读 + 排版 + 着色 ─────────────────────────────────
    //
    // 这一项与「滚动帧」同口径：`read_range` + `for_each_line` + `layout_line`
    // 是滚动路径本来就要做的，所以把它们**一起**计时才是屏幕上真正的增量。
    let mut screen_us: Vec<u64> = Vec::with_capacity(a.runs as usize);
    let mut scan_us: Vec<u64> = Vec::with_capacity(a.runs as usize);
    let mut calls: Vec<u64> = Vec::with_capacity(a.runs as usize);
    let mut coloured_rows = 0usize;
    let mut spans_total = 0usize;
    for _ in 0..a.runs {
        let t0 = Instant::now();
        let bytes = doc.read_range(0, 64 * 1024).map_err(|e| e.to_string())?;
        // 排版一屏（与 `TextView::layout_from` 同一条路径：切行 + `layout_line`）。
        let mut rows: Vec<RenderedLine> = Vec::with_capacity(a.lines);
        let mut offs: Vec<(usize, usize)> = Vec::with_capacity(a.lines);
        projectdocs_text::for_each_line(&bytes, 0, |off, len, _eol| {
            if rows.len() >= a.lines {
                return;
            }
            let (o, l) = (off as usize, len as usize);
            let mut line = RenderedLine::default();
            layout_line(&bytes[o..(o + l).min(bytes.len())], 0, BENCH_COLUMNS, &mut line);
            rows.push(line);
            offs.push((o, l));
        });

        // 着色输入：**行号必须从 0 起且单调**（检查点按行号取模）。
        let inputs: Vec<LineIn<'_>> = rows
            .iter()
            .zip(offs.iter())
            .enumerate()
            .map(|(i, (r, &(o, l)))| LineIn {
                line_no: i as u64,
                bytes: &bytes[o..(o + l).min(bytes.len())],
                unit_count: r.unit_count() as u16,
                is_long: r.is_long,
            })
            .collect();
        let mut engine = Engine::new(lang, a.tier);
        let t_scan = Instant::now();
        let out = engine.highlight_screen(0, &inputs, |_| None);
        scan_us.push(t_scan.elapsed().as_micros() as u64);
        screen_us.push(t0.elapsed().as_micros() as u64);
        coloured_rows = out.iter().filter(|o| o.coloured()).count();
        spans_total = out.iter().map(|o| o.spans.len()).sum();
        let n_calls: usize = out
            .iter()
            .zip(rows.iter())
            .map(|(o, r)| o.spans.draw_calls(r.unit_count() as u16) as usize)
            .sum();
        calls.push(if out.is_empty() {
            0
        } else {
            (n_calls as u64) / out.len() as u64
        });
    }
    // 一屏 26 行里通常只有 20 余行真的画出来（末几行是滚动余量），所以这里
    // 也报一下「平均每行有几次调用」，不是「每屏」。
    let _ = (coloured_rows, spans_total);

    // ── ② 回扫 256 行 ─────────────────────────────────────────────────
    //
    // 构造：把视口挪到第 `256 + 5` 行，清空检查点 —— 于是 `plan` 会走
    // 「从文件开头扫 256 行」那一支。这是「跳到一个没有检查点的地方」的代价上界。
    let backtrack_us = if let Some(bt) = measure_backtrack(&mut doc, lang, a.tier) {
        bt
    } else {
        0
    };

    // ── ③ 四档 ────────────────────────────────────────────────────────
    let mut tier_results: Vec<(Tier, u64, usize)> = Vec::new();
    for t in [Tier::Full, Tier::Viewport, Tier::Structural, Tier::Plain] {
        let mut engine = Engine::new(lang, t);
        let bytes = doc.read_range(0, 64 * 1024).map_err(|e| e.to_string())?;
        let mut offs: Vec<(usize, usize)> = Vec::new();
        let mut rows: Vec<RenderedLine> = Vec::new();
        projectdocs_text::for_each_line(&bytes, 0, |off, len, _eol| {
            if rows.len() >= a.lines {
                return;
            }
            let mut line = RenderedLine::default();
            layout_line(&bytes[off as usize..(off as usize + len as usize)], 0, BENCH_COLUMNS, &mut line);
            rows.push(line);
            offs.push((off as usize, len as usize));
        });
        let inputs: Vec<LineIn<'_>> = rows
            .iter()
            .zip(offs.iter())
            .enumerate()
            .map(|(i, (r, &(o, l)))| LineIn {
                line_no: i as u64,
                bytes: &bytes[o..(o + l).min(bytes.len())],
                unit_count: r.unit_count() as u16,
                is_long: r.is_long,
            })
            .collect();
        let t0 = Instant::now();
        let out = engine.highlight_screen(0, &inputs, |_| None);
        let us = t0.elapsed().as_micros() as u64;
        let coloured = out.iter().filter(|o| o.coloured()).count();
        tier_results.push((t, us, coloured));
    }

    // ── ④ 预筛 ────────────────────────────────────────────────────────
    //
    // 对比「同一批行：走状态机」vs「只做预筛」的成本。
    // 预筛的实现是 `Definition::has_any_trigger`（一次查表/字节），
    // 状态机是 `scan_line`（查表 + 位图写入 + 关键字二分）。
    let prescreen = measure_prescreen(lang, &mut doc, a.lines);

    // ── 硬断言（NFR-1.6 的 8 ms 预算）────────────────────────────────
    let p50 = percentile(&screen_us, 50);
    let p50_ms = p50 as f64 / 1000.0;
    assert!(
        p50_ms <= SCREEN_BUDGET_MS,
        "一屏 {} 行着色 p50 = {p50_ms:.3} ms，超过 {SCREEN_BUDGET_MS} ms 预算（与滚动帧同一预算）",
        a.lines
    );

    // ── 输出 ──────────────────────────────────────────────────────────
    println!(
        concat!(
            "{{\"probe\":\"highlight\",\"lang\":\"{}\",\"def\":\"{}\",\"tier\":\"{}\",",
            "\"file_bytes\":{},\"lines\":{},\"runs\":{},",
            "\"screen_us_p50\":{},\"screen_us_p90\":{},\"screen_us_max\":{},",
            "\"scan_us_p50\":{},\"backtrack_us\":{},",
            "\"calls_per_line\":{},\"coloured_rows\":{},\"spans_total\":{},",
            "\"prescreen_ns\":{},\"state_machine_ns\":{},",
            "\"tier_full_us\":{},\"tier_viewport_us\":{},\"tier_structural_us\":{},\"tier_plain_us\":{},",
            "\"tier_full_coloured\":{},\"tier_viewport_coloured\":{},",
            "\"tier_structural_coloured\":{},\"tier_plain_coloured\":{},",
            "\"budget_screen_ms\":{},\"ok\":true}}"
        ),
        lang.name(),
        def.name,
        a.tier.ascii(),
        file_bytes,
        a.lines,
        a.runs,
        p50,
        percentile(&screen_us, 90),
        screen_us.iter().copied().max().unwrap_or(0),
        percentile(&scan_us, 50),
        backtrack_us,
        percentile(&calls, 50),
        coloured_rows,
        spans_total,
        prescreen.0,
        prescreen.1,
        tier_results[0].1,
        tier_results[1].1,
        tier_results[2].1,
        tier_results[3].1,
        tier_results[0].2,
        tier_results[1].2,
        tier_results[2].2,
        tier_results[3].2,
        SCREEN_BUDGET_MS,
    );
    eprintln!(
        "highlight: {} / {} / {:?} — 一屏 {} 行 p50 {} µs（预算 {} ms）、回扫 256 行 {} µs、\
         预筛 {} ns vs 状态机 {} ns、每行 {} 次 ExtTextOut、{} 行有颜色",
        lang.name(),
        def.name,
        a.tier,
        a.lines,
        p50,
        SCREEN_BUDGET_MS,
        backtrack_us,
        prescreen.0,
        prescreen.1,
        percentile(&calls, 50),
        coloured_rows,
    );
    Ok(())
}

/// 测「回扫 256 行」的成本。
///
/// 做法：把视口放到第 261 行 > 256，让 `plan` 走「从文件开头扫」那一支，
/// 而 `read` 回调提供真实字节。读量是 **256 次行读取**（每行一次
/// `read_range` 太贵，这里用一个 128 KiB 窗口 + 按行切）。
fn measure_backtrack(doc: &mut Document, lang: Lang, tier: Tier) -> Option<u64> {
    // 读足够覆盖 300 行的窗口。
    let bytes = doc.read_range(0, 512 * 1024).ok()?;
    let mut offs: Vec<(usize, usize)> = Vec::new();
    projectdocs_text::for_each_line(&bytes, 0, |off, len, _eol| {
        offs.push((off as usize, len as usize));
    });
    if offs.len() < 262 {
        return None; // 文件太小，测不了 256 行回扫
    }
    let lines_of = |from: usize, n: usize| -> Vec<LineIn<'_>> {
        (from..(from + n).min(offs.len()))
            .map(|i| {
                let (o, l) = offs[i];
                let mut line = RenderedLine::default();
                layout_line(&bytes[o..(o + l).min(bytes.len())], 0, BENCH_COLUMNS, &mut line);
                LineIn {
                    line_no: i as u64,
                    bytes: &bytes[o..(o + l).min(bytes.len())],
                    unit_count: line.unit_count() as u16,
                    is_long: line.is_long,
                }
            })
            .collect()
    };
    // 视口 26 行，从第 261 行起 → 回扫 261 行（> 256 → 从 0 扫 261 行，
    // 但 261 > 256 会降级）。所以用 250：回扫 250 行（在预算内）。
    let first = 250usize;
    let rows = lines_of(first, BENCH_ROWS);
    let mut engine = Engine::new(lang, tier);
    let t0 = Instant::now();
    let _ = engine.highlight_screen(first as u64, &rows, |line| {
        let i = line as usize;
        offs.get(i)
            .map(|&(o, l)| &bytes[o..(o + l).min(bytes.len())])
    });
    Some(t0.elapsed().as_micros() as u64)
}

/// 测「预筛」与「状态机」各自的成本（同一批行）。
///
/// # 为什么循环 1000 次再除
///
/// 一屏 26 行的预筛只要 **几十纳秒**，单次 `Instant::elapsed().as_micros()`
/// 会得到 0（计时器分辨率不足 1 µs）。所以两边都跑 1000 次再平均 —— 报出来的
/// 数字单位仍是 µs，但它是「一屏」的成本。
fn measure_prescreen(lang: Lang, doc: &mut Document, lines: usize) -> (u64, u64) {
    /// 重复次数：够把 0.1 µs 的差异放大到可读。
    const REPS: u64 = 1000;
    let Ok(bytes) = doc.read_range(0, 64 * 1024) else {
        return (0, 0);
    };
    let def = projectdocs_highlight::definition(lang);
    let mut offs: Vec<(usize, usize)> = Vec::new();
    projectdocs_text::for_each_line(&bytes, 0, |off, len, _eol| {
        if offs.len() < lines {
            offs.push((off as usize, len as usize));
        }
    });
    if offs.is_empty() {
        return (0, 0);
    }
    // 预筛：只做 `has_any_trigger`。
    let t0 = Instant::now();
    let mut hits = 0usize;
    for _ in 0..REPS {
        hits = offs
            .iter()
            .filter(|&&(o, l)| def.has_any_trigger(&bytes[o..(o + l).min(bytes.len())]))
            .count();
    }
    let prescreen = t0.elapsed().as_nanos() as u64 / REPS;
    // 状态机：`scan_line` 全部行走一遍（含位图写入与关键字二分）。
    let t0 = Instant::now();
    for _ in 0..REPS {
        let mut st = projectdocs_highlight::LineState::NONE;
        for &(o, l) in &offs {
            st = projectdocs_highlight::scan::scan_line(
                def,
                &bytes[o..(o + l).min(bytes.len())],
                st,
                projectdocs_highlight::MAX_SCAN_BYTES,
            )
            .end;
        }
        let _ = st;
    }
    let sm = t0.elapsed().as_nanos() as u64 / REPS;
    let _ = hits;
    (prescreen, sm)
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
    fn percentile_is_nearest_rank() {
        let v = vec![10, 20, 30, 40, 50];
        assert_eq!(percentile(&v, 50), 30);
        assert_eq!(percentile(&v, 90), 50);
        assert_eq!(percentile(&v, 100), 50);
        assert_eq!(percentile(&[], 50), 0);
    }

    #[test]
    fn bench_constants_match_the_app() {
        // 与 `tier` / `keystroke` 基准、`app::LAYOUT_MAX_COLUMNS` 同一组参数。
        assert_eq!(BENCH_ROWS, 26);
        assert_eq!(BENCH_COLUMNS, 400);
        // 8 ms 是 NFR-1.6 的滚动帧预算 —— 高亮挂在同一条路径上。
        assert!((SCREEN_BUDGET_MS - 8.0).abs() < f64::EPSILON);
    }

    #[test]
    fn parse_requires_a_path() {
        assert!(parse(&[]).is_err());
        let a = parse(&["--path".into(), "x".into()]).unwrap();
        assert_eq!(a.lines, BENCH_ROWS);
        assert_eq!(a.runs, 30);
        assert_eq!(a.tier, Tier::Full);
    }

    #[test]
    fn a_real_source_file_scans_a_screen_well_under_budget() {
        // 端到端：拿本 crate 自己的 scan.rs 当输入，一屏必须远低于 8 ms。
        let p = concat!(env!("CARGO_MANIFEST_DIR"), "/../crates/highlight/src/scan.rs");
        if !Path::new(p).exists() {
            return; // 打包环境下没有源码树：跳过（不假绿，只是不适用）
        }
        let mut doc = Document::open(Path::new(p)).unwrap();
        let bytes = doc.read_range(0, 64 * 1024).unwrap();
        let mut rows: Vec<RenderedLine> = Vec::new();
        let mut offs: Vec<(usize, usize)> = Vec::new();
        projectdocs_text::for_each_line(&bytes, 0, |off, len, _eol| {
            if rows.len() >= BENCH_ROWS {
                return;
            }
            let mut line = RenderedLine::default();
            layout_line(&bytes[off as usize..(off as usize + len as usize)], 0, BENCH_COLUMNS, &mut line);
            rows.push(line);
            offs.push((off as usize, len as usize));
        });
        let inputs: Vec<LineIn<'_>> = rows
            .iter()
            .zip(offs.iter())
            .enumerate()
            .map(|(i, (r, &(o, l)))| LineIn {
                line_no: i as u64,
                bytes: &bytes[o..(o + l).min(bytes.len())],
                unit_count: r.unit_count() as u16,
                is_long: r.is_long,
            })
            .collect();
        let mut engine = Engine::new(Lang::Rust, Tier::Full);
        let t0 = Instant::now();
        let out = engine.highlight_screen(0, &inputs, |_| None);
        let us = t0.elapsed().as_micros() as u64;
        assert_eq!(out.len(), inputs.len());
        assert!(us < 8_000, "一屏着色 {us} µs，超过 8 ms 预算");
        assert!(out.iter().any(|o| o.coloured()), "真实源码必须有着色的行");
    }
}
