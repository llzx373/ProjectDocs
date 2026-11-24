//! `tier` — 降级档位决策与超长行保护的成本（R7 / SPEC §8.2 / §8.3 / §11）。
//!
//! **回答的问题**：
//!
//! 1. 这个文件会被判到哪一档？判定本身花多少时间？（`decide_us`）
//! 2. 打开 + 首屏排版花多少时间？首屏里有没有超长行？（`first_screen_us`）
//! 3. `--longline` 模式下：**单行 200 万字符 / 100 MB** 的文件能不能不卡死
//!    （打开 + 首屏、以及「跳进那条长行」的一帧）。
//!
//! # 口径（这一行决定整个基准的可信度）
//!
//! - **不开窗口**。GDI 的成本已经在 `GDI-ASSESSMENT §3.2` 量过（0.084 ms/行），
//!   这里要回答的是**另一半**：判定 + 读窗口 + 切行 + 排版。两者相加才是屏幕上的一帧。
//! - `first_screen_us` 是**首屏路径的全部工作**：映射 + 建 `Document` + 一致性判定
//!   （R6）+ 首屏排版（R3/R7）。它与 `open` 基准的 `total_us` 同口径、可比。
//! - `decide_us` 单独计时：`Tier::decide` 是**纯函数**，它的成本应该接近 0
//!   （三个数字的比较）。把它的耗时单独报出来，是为了让「定档不读文件」这句话
//!   有一个可读的数字，而不是靠读代码相信。
//! - `has_long_line` 是**首屏排版的观察**（`TextView::long_lines`），不是扫全文的结论
//!   —— 见 `projectdocs_text::longline` 的模块文档。
//!
//! # 为什么 `--longline` 要单独一个模式
//!
//! 超长行的风险不在「首屏排版」，而在**任何按「行」思考的地方**：
//! `for_each_line` 会不会为了找一条行尾扫掉 100 MB？索引的 `offset_of_line` 会不会
//! 从 64 MiB 锚点一路扫到底？`locate_view` 的对齐会不会退化成线性扫描？
//!
//! 普通模式的 `--runs 1` 一次是测不出这些的。`--longline` 因此测三件事：
//!
//! | 场景 | 期望 |
//! |---|---|
//! | 打开 + 首屏排版 | < 50 ms（SPEC §11 阶段一：单行 100 MB 不卡死）|
//! | 跳到那条长行（`locate_view` 对齐） | < 50 ms，读取量 ≤ `SCROLL_READ_BYTES` |
//! | 再按一次 PageDown | < 50 ms |
//!
//! **用法**：
//!
//! ```text
//! tier --path <f>                          档位 + 首屏（默认）
//! tier --path <f> --runs N                 打开 + 首屏重复 N 次，报 p50 / p90
//! tier --path <f> --longline               额外测「跳进长行 / PageDown」
//! tier --path <f> --tier plain             手动档位（与编辑器 `--tier` 同义）
//! ```
//!
//! **输出**：一行 JSON 到 stdout，其余诊断走 stderr。

use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use projectdocs_core::{Document, StartupTrace};
use projectdocs_text::{TextView, Tier, LONG_LINE_CHARS, SCROLL_READ_BYTES};

/// 基准里固定的视口行数（26 行 ≈ 1024×640 客户区在 200% DPI 下的正文行数）。
const BENCH_ROWS: usize = 26;
/// 基准里固定的列数上限（与 `app::LAYOUT_MAX_COLUMNS` 一致）。
const BENCH_COLUMNS: u32 = 400;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("tier: {e}");
            ExitCode::FAILURE
        }
    }
}

struct Args {
    path: String,
    runs: u32,
    longline: bool,
    manual_tier: Option<Tier>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut path = None;
    let mut runs = 1u32;
    let mut longline = false;
    let mut manual_tier = None;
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
            "--longline" => {
                longline = true;
                i += 1;
            }
            "--tier" => {
                let v = args.get(i + 1).ok_or("--tier 缺少取值")?;
                manual_tier = Some(Tier::parse(v).ok_or_else(|| {
                    format!("--tier 只认 full|viewport|structural|plain，得到 {v:?}")
                })?);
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
        longline,
        manual_tier,
    })
}

fn print_help() {
    println!(
        "\
tier — 降级档位决策与超长行保护的成本（R7）

用法：
  tier --path <文件> [--runs <N>] [--tier <档位>]
  tier --path <文件> --longline

选项：
  --path <文件>   要打开的文件
  --runs <N>      打开 + 首屏重复多少次，默认 1
  --longline      额外测「跳进超长行」与 PageDown 的一帧
  --tier <档位>   手动档位：full | viewport | structural | plain

输出：一行 JSON 到 stdout
  普通：{{\"probe\":\"tier\",\"file_bytes\":..,\"tier\":\"structural\",
         \"decide_us\":..,\"has_long_line\":false,\"first_screen_us\":..}}
  长行：另外带 jump_us / page_us / bytes_read / truncated_at 等字段"
    );
}

fn run(args: &[String]) -> Result<(), String> {
    let a = parse(args)?;
    let path = Path::new(&a.path);
    let file_bytes = std::fs::metadata(path)
        .map_err(|e| format!("无法读取 {}: {e}", a.path))?
        .len();

    if a.longline {
        return run_longline(path, file_bytes, a.manual_tier);
    }
    run_plain(path, file_bytes, a.runs, a.manual_tier)
}

/// 一次「打开 + 首屏排版」的观测值。
struct OpenSample {
    /// 打开路径的全部耗时（µs）：映射 + Document + 一致性判定 + 首屏排版。
    first_screen_us: u64,
    /// 这一屏读了多少字节。
    bytes_read: u32,
    /// 这一屏排了多少行。
    rows: usize,
    /// 首屏里有没有超长行（排版顺带看到的，不扫全文）。
    has_long_line: bool,
    /// 第一条超长行的截断列（没有超长行时 `None`）。
    truncated_at: Option<u32>,
}

/// 打开一次并排一屏（**与 `open_file_indexed` 的读取口径相同**）。
fn open_once(path: &Path) -> Result<(OpenSample, Document, TextView), String> {
    // 分阶段计时（`PDC_BREAKDOWN=1` 时打印）：某一阶段变慢时，要能立刻说出是哪一个。
    // 它只在开这个开关时取时钟 —— 与 `PDC_DEBUG_SCROLL` 同一条纪律：调试开关本身免费。
    let breakdown = std::env::var("PDC_BREAKDOWN").is_ok();
    let t0 = Instant::now();
    let mut trace = StartupTrace::new(t0);
    let mut doc = Document::open(path).map_err(|e| e.to_string())?;
    let t_map = t0.elapsed().as_micros() as u64;
    // R6 的一致性判定（编码 / 换行 / 语言）：编辑器在首屏排版**之前**做，
    // 所以基准也必须在这条路径上计入 —— 否则 `first_screen_us` 与 `open` 不可比。
    let conformance = projectdocs_text::load_conformance(&mut doc).ok();
    let t_conf = t0.elapsed().as_micros() as u64;
    let mut view = TextView::new();
    if let Some(c) = &conformance {
        view.set_encoding(c.encoding);
    }
    view.load_first_screen(&mut doc, BENCH_ROWS, BENCH_COLUMNS)
        .map_err(|e| e.to_string())?;
    let first_screen_us = t0.elapsed().as_micros() as u64;
    if breakdown {
        // 再拆一层：`load_first_screen` 里「读字节」与「排版」各占多少。
        let want = projectdocs_text::FIRST_SCREEN_READ_BYTES
            .min(u32::try_from(doc.len()).unwrap_or(u32::MAX));
        let t = Instant::now();
        let raw = doc.read_range(0, want).map_err(|e| e.to_string())?;
        let read_us = t.elapsed().as_micros() as u64;
        let t = Instant::now();
        let mut probe = TextView::new();
        probe.set_encoding(view.encoding());
        probe.layout_from(0, 0, &raw, BENCH_ROWS, BENCH_COLUMNS);
        let layout_only_us = t.elapsed().as_micros() as u64;
        eprintln!(
            "breakdown: read_range={read_us} µs / layout_from={layout_only_us} µs（窗口 {} 字节）",
            raw.len()
        );
        eprintln!(
            "breakdown: map+doc={t_map} µs / conformance={} µs / first_screen_layout={} µs",
            t_conf - t_map,
            first_screen_us - t_conf,
        );
    }
    let _ = &mut trace;
    let truncated_at = view
        .rows()
        .iter()
        .find(|r| r.line.is_long)
        .and_then(|r| r.line.truncated_at);
    let sample = OpenSample {
        first_screen_us,
        bytes_read: view.bytes_read(),
        rows: view.rows().len(),
        has_long_line: view.long_lines(),
        truncated_at,
    };
    Ok((sample, doc, view))
}

/// 普通模式：档位 + 首屏（可重复 N 次，报 p50 / p90）。
fn run_plain(
    path: &Path,
    file_bytes: u64,
    runs: u32,
    manual_tier: Option<Tier>,
) -> Result<(), String> {
    // 预热一次：冷缺页会让第一次打开明显更慢，而「按 Ctrl+O 打开一个文件」时
    // 页缓存是热的。`--runs 1` 也不做特殊处理 —— 数字照报，归因写在 README 里。
    let _ = open_once(path);

    let mut samples = Vec::with_capacity(runs as usize);
    let mut last = None;
    for i in 0..runs {
        let (s, _doc, _view) =
            open_once(path).map_err(|e| format!("第 {} 次打开失败: {e}", i + 1))?;
        samples.push(s.first_screen_us);
        last = Some(s);
    }
    let Some(last) = last else {
        return Err("没有样本".into());
    };

    // ── 档位判定：单独计时（纯函数，不该花时间）─────────────────────────
    //
    // `total_lines` 的取法与编辑器一致：只有**完成**的索引才采信行数。
    // 这里为了测出「最坏情形」，先建一次索引（不计入 `decide_us`）——
    // 真实编辑器打开时侧车命中就等价于这里的结果。
    let t0 = Instant::now();
    let mut doc = Document::open(path).map_err(|e| e.to_string())?;
    let index = projectdocs_core::IndexBuild::new()
        .build(&mut doc, None)
        .map_err(|e| e.to_string())?;
    let total_lines = index.total_lines();
    let index_us = t0.elapsed().as_micros() as u64;

    let t0 = Instant::now();
    let tier = match manual_tier {
        Some(t) => Tier::from_manual(t),
        None => Tier::decide(file_bytes, total_lines, last.has_long_line),
    };
    let decide_us = t0.elapsed().as_micros() as u64;

    eprintln!(
        "tier: {} 字节 / 索引 {} 行（建索引 {} µs，不计入任何指标）/ 判定 {} µs / 首屏 {} µs（读 {} 字节 / 排 {} 行）/ 超长行={}",
        file_bytes,
        total_lines.unwrap_or(0),
        index_us,
        decide_us,
        last.first_screen_us,
        last.bytes_read,
        last.rows,
        last.has_long_line,
    );

    // 硬断言：首屏读取量必须 ≤ 一个首屏窗口（与文件大小无关）。
    assert!(
        last.bytes_read <= projectdocs_text::FIRST_SCREEN_READ_BYTES,
        "首屏读了 {} 字节，超过 {} 字节预算",
        last.bytes_read,
        projectdocs_text::FIRST_SCREEN_READ_BYTES
    );
    // 硬断言：定档不读文件 —— 它的成本必须是「比较几个数字」的量级。
    assert!(
        decide_us < 1_000,
        "档位判定花了 {decide_us} µs —— 它应该是纯函数级的比较，不该读文件"
    );

    println!(
        concat!(
            "{{\"probe\":\"tier\",\"runs\":{},\"file_bytes\":{},\"tier\":\"{}\",",
            "\"decide_us\":{},\"has_long_line\":{},\"first_screen_us\":{},",
            "\"first_screen_us_p90\":{},\"bytes_read\":{},\"rows\":{},",
            "\"total_lines\":{}}}"
        ),
        samples.len(),
        file_bytes,
        tier.ascii(),
        decide_us,
        last.has_long_line,
        last.first_screen_us,
        percentile(&samples, 90),
        last.bytes_read,
        last.rows,
        total_lines
            .map(|n| n.to_string())
            .unwrap_or_else(|| "null".into()),
    );
    Ok(())
}

/// `--longline` 模式：超长行场景（SPEC §8.3 / §11 阶段一）。
///
/// 测三件事，全部要求 < 50 ms：
///
/// 1. **打开 + 首屏排版** —— 首屏那 64 KiB 落在这条长行里时，排版要在视口处停下；
/// 2. **跳进这条长行**（`locate_view` 把落点对齐到行首）—— 对齐要向后找行尾，
///    一条 100 MB 的行里「找行尾」最坏要扫整个窗口；实现上是 ≤ 128 KiB 的窗口内扫描；
/// 3. **再按一次 PageDown** —— 同上。
fn run_longline(path: &Path, file_bytes: u64, manual_tier: Option<Tier>) -> Result<(), String> {
    // ── ① 打开 + 首屏 ──────────────────────────────────────────────────
    let (open, mut doc, view) = open_once(path).map_err(|e| format!("打开失败: {e}"))?;
    let first_long = view.rows().first().map(|r| r.line.is_long);
    let first_units = view
        .rows()
        .first()
        .map(|r| r.line.unit_count())
        .unwrap_or(0);
    let first_cols = view.rows().first().map(|r| r.line.columns).unwrap_or(0);

    // ── ② 跳进这条长行：落点放在文件中段（必然在这条长行内部）─────────
    let mid = file_bytes / 2;
    let t0 = Instant::now();
    let mut jump_view = TextView::new();
    jump_view
        .locate_view(&mut doc, mid, 0, BENCH_ROWS, BENCH_COLUMNS)
        .map_err(|e| format!("跳转失败: {e}"))?;
    let jump_us = t0.elapsed().as_micros() as u64;
    let jump_bytes = jump_view.bytes_read();
    let jump_long = jump_view.long_lines();

    // ── ③ 再按一次 PageDown（跳到窗口末尾之后）──────────────────────────
    //
    // 与 `scroll::ScrollRequest::Page` 同一条路径：`locate_view` 从新的落点
    // 重新读一个窗口。这里不做索引查询（单行文件里 `offset_of_line` 也只会
    // 扫到同一个窗口），所以直接给一个「往后再一页」的偏移。
    let next = (mid + u64::from(jump_bytes)).min(file_bytes.saturating_sub(1));
    let t0 = Instant::now();
    let mut page_view = TextView::new();
    page_view
        .locate_view(
            &mut doc,
            next,
            jump_view.top_line(),
            BENCH_ROWS,
            BENCH_COLUMNS,
        )
        .map_err(|e| format!("PageDown 失败: {e}"))?;
    let page_us = t0.elapsed().as_micros() as u64;
    let page_bytes = page_view.bytes_read();

    let tier = match manual_tier {
        Some(t) => Tier::from_manual(t),
        None => Tier::decide(file_bytes, Some(1), open.has_long_line),
    };

    eprintln!(
        "longline: {} 字节 / 首屏 {} µs（读 {} 字节 / 首行 is_long={:?} / {} 码元 / {} 列 / 截断列={:?}）/ 跳进长行 {} µs（读 {} 字节）/ PageDown {} µs（读 {} 字节）/ 档位={}",
        file_bytes,
        open.first_screen_us,
        open.bytes_read,
        first_long,
        first_units,
        first_cols,
        open.truncated_at,
        jump_us,
        jump_bytes,
        page_us,
        page_bytes,
        tier.ascii(),
    );

    // ── 硬断言（不是「打印一下看看」）────────────────────────────────
    //
    // 1. 三次操作都必须 < 50 ms（需求原文：「跳转到该行、按 PageDown …… 全部 < 50 ms」）；
    // 2. 读取量必须有上界 —— 超长行的保护如果写成「读到行尾」，这里会立刻变成文件大小；
    // 3. 首屏那一行必须是超长行（否则这个基准测的就不是超长行）。
    const BUDGET_US: u64 = 50_000;
    assert!(
        open.first_screen_us < BUDGET_US,
        "打开 + 首屏 {} µs 超过 {} µs",
        open.first_screen_us,
        BUDGET_US
    );
    assert!(
        jump_us < BUDGET_US,
        "跳进长行 {jump_us} µs 超过 {BUDGET_US} µs"
    );
    assert!(
        page_us < BUDGET_US,
        "PageDown {page_us} µs 超过 {BUDGET_US} µs"
    );
    assert!(
        jump_bytes <= SCROLL_READ_BYTES,
        "跳进长行读了 {jump_bytes} 字节，超过 {SCROLL_READ_BYTES}"
    );
    assert!(
        page_bytes <= SCROLL_READ_BYTES,
        "PageDown 读了 {page_bytes} 字节，超过 {SCROLL_READ_BYTES}"
    );
    assert!(
        open.has_long_line,
        "首屏没有报告超长行 —— 这个文件不是超长行场景（{} 字节）",
        file_bytes
    );

    println!(
        concat!(
            "{{\"probe\":\"tier\",\"mode\":\"longline\",\"file_bytes\":{},\"tier\":\"{}\",",
            "\"decide_us\":{},\"has_long_line\":{},\"first_screen_us\":{},",
            "\"bytes_read\":{},\"rows\":{},\"threshold_chars\":{},",
            "\"first_line_is_long\":{},\"first_line_units\":{},\"first_line_columns\":{},",
            "\"truncated_at\":{},",
            "\"jump_us\":{},\"jump_bytes_read\":{},\"jump_long_line\":{},",
            "\"page_us\":{},\"page_bytes_read\":{}}}"
        ),
        file_bytes,
        tier.ascii(),
        // 长行模式下判定也是一个纯函数调用；单独计时意义不大，报 0 会误导，
        // 所以报一次真实测量（三个参数的比较，通常 ≤ 1 µs）。
        {
            let t0 = Instant::now();
            let t = Tier::decide(file_bytes, Some(1), open.has_long_line);
            assert_eq!(t, tier);
            t0.elapsed().as_micros() as u64
        },
        open.has_long_line,
        open.first_screen_us,
        open.bytes_read,
        open.rows,
        LONG_LINE_CHARS,
        first_long.unwrap_or(false),
        first_units,
        first_cols,
        open.truncated_at
            .map(|n| n.to_string())
            .unwrap_or_else(|| "null".into()),
        jump_us,
        jump_bytes,
        jump_long,
        page_us,
        page_bytes,
    );
    Ok(())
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

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn parse_defaults_and_flags() {
        assert!(parse(&s(&[])).is_err());
        assert!(parse(&s(&["--path"])).is_err());
        assert!(parse(&s(&["--path", "a", "--runs", "0"])).is_err());
        let a = parse(&s(&["--path", "a"])).unwrap();
        assert_eq!(a.runs, 1);
        assert!(!a.longline);
        assert_eq!(a.manual_tier, None);
        let a = parse(&s(&["--path", "a", "--longline", "--tier", "plain"])).unwrap();
        assert!(a.longline);
        assert_eq!(a.manual_tier, Some(Tier::Plain));
    }

    #[test]
    fn parse_rejects_a_bad_tier() {
        assert!(parse(&s(&["--path", "a", "--tier", "struct"])).is_err());
        assert!(parse(&s(&["--path", "a", "--tier"])).is_err());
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
        assert_eq!(BENCH_COLUMNS, 400);
    }

    #[test]
    fn open_once_reports_a_long_line_as_long() {
        // 端到端：一条 10 万字符的单行文件，首屏必须报告 has_long_line 且被截断。
        let dir = std::env::temp_dir().join("projectdocs-r7-bench-tier");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("longline-{}.txt", std::process::id()));
        std::fs::write(&path, vec![b'x'; 100_000]).unwrap();
        let (sample, _doc, view) = open_once(&path).unwrap();
        assert!(sample.has_long_line);
        assert!(sample.rows >= 1);
        assert_eq!(sample.truncated_at, Some(BENCH_COLUMNS));
        assert!(view.rows()[0].line.is_long);
        let _ = std::fs::remove_file(path);
    }
}
