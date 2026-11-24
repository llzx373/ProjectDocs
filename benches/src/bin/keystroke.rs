//! `keystroke` — 一次按键的端到端成本（P4b / NFR-1.5）。
//!
//! **回答的三个问题**：
//!
//! 1. 一次按键（插入 1 个字符）要多久？p50 / p90 / **max**？
//! 2. 其中「重排一屏」占多少？
//! 3. 一次按键要读多少字节？它与**文件大小**有关系吗？
//!
//! # 口径（这一行字决定整个基准的可信度）
//!
//! 每个「按键」是**一次完整的动作**，与 `app::apply_edit` 走同一条路：
//!
//! ```text
//! ① Editor::insert(1 char)   → 改片段树
//! ② Document::end_edit()     → 提交（`read_range` 这时才看得到新内容）
//! ③ 视口跟随                 → `Grid::scroll_for(caret_line)`
//! ④ TextView::locate_view    → 按新 top_line 重排**一屏**
//! ```
//!
//! 不开窗口。理由与 `scroll` 相同：GDI 的 `ExtTextOutW` 成本已在
//! `research/gui-mode/GDI-ASSESSMENT.md` §3.2 单独量过，本基准要回答的是
//! **我们自己的逻辑**花了多少、读了多少。两者相加才是屏幕上的一次按键。
//!
//! # 硬断言（NFR-1.5 的可执行形式）
//!
//! - `key_us_max <= 16_000`（≤ 1 帧 @60 Hz）
//! - `bytes_read_per_key_p50 <= 131_072`（≤ 128 KiB，与滚动帧同量级）
//!
//! 断言**不满足就返回失败退出码**（不只是打印数字）。理由：P4a 之前 1 GiB 上
//! 单次按键实测 237 ms —— 那时的 p50 可能仍然「看起来还行」（页缓存热），
//! 只有 max 与读量两条一起断言才能钉住「与文件大小无关」。
//!
//! # 为什么会「按 30 次就回车一次」
//!
//! 只按字符的话，光标一直停在同一行里，`locate_view` 排的还是同一屏 ——
//! 那样测到的是「最理想情况」，真实用户每行打几十个字就回车。所以每 30 次
//! 按键插一个换行，让行号真的变化。起点也必须是**行首**
//! （`locate_view` 会把落点对齐到下一条行首，从行中间开始会让第一帧多走一次）。
//!
//! **用法**：
//!
//! ```text
//! keystroke --path <f> [--keys N]
//! ```
//!
//! **输出**：一行 JSON 到 stdout，其余诊断走 stderr。

use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use projectdocs_core::{Document, IndexBuild, LineIndex};
use projectdocs_text::TextView;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(true) => ExitCode::SUCCESS,
        // `false` = 断言没过：退出码必须是失败（CI 要能看见）。
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("keystroke: {e}");
            ExitCode::FAILURE
        }
    }
}

/// 基准里固定的视口行数（26 行 ≈ 1024×640 客户区在 200% DPI 下的正文行数）。
const BENCH_ROWS: usize = 26;
/// 基准里固定的列数上限（与 `app::LAYOUT_MAX_COLUMNS` 一致）。
const BENCH_COLUMNS: u32 = 400;
/// 默认按多少次键。
const DEFAULT_KEYS: u32 = 300;
/// 每按多少次键插一个换行（让行号真的变，见模块文档）。
const KEYS_PER_LINE: u32 = 30;
/// 每次按键插的字符。
const KEY_CHAR: u8 = b'x';
/// NFR-1.5：单次按键的上限（µs）。
const KEY_US_MAX_BUDGET: u64 = 16_000;
/// 单次按键读量的上限（字节）—— 与滚动帧同量级（128 KiB）。
const BYTES_PER_KEY_BUDGET: u64 = 128 * 1024;

struct Args {
    path: String,
    keys: u32,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut path = None;
    let mut keys = DEFAULT_KEYS;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--path" => {
                path = Some(args.get(i + 1).cloned().ok_or("--path 缺少取值")?);
                i += 2;
            }
            "--keys" => {
                let v = args.get(i + 1).ok_or("--keys 缺少取值")?;
                keys = v
                    .parse::<u32>()
                    .map_err(|_| format!("--keys 需要正整数，得到 {v:?}"))?;
                if keys == 0 {
                    return Err("--keys 至少为 1".into());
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
        keys,
    })
}

fn print_help() {
    println!(
        "\
keystroke — 一次按键的端到端成本（P4b / NFR-1.5）

用法：
  keystroke --path <文件> [--keys <N>]

选项：
  --path <文件>   要打开的文件
  --keys <N>      按多少次键，默认 {DEFAULT_KEYS}

输出：一行 JSON 到 stdout
  {{\"probe\":\"keystroke\",\"keys\":N,\"file_bytes\":..,
    \"key_us_p50\":..,\"key_us_p90\":..,\"key_us_max\":..,
    \"reflow_us_p50\":..,\"reflow_us_max\":..,
    \"bytes_read_per_key_p50\":..,
    \"budget_key_us_max\":16000,\"budget_bytes_per_key\":131072,
    \"ok\":true|false}}"
    );
}

fn run(args: &[String]) -> Result<bool, String> {
    let a = parse(args)?;
    let path = Path::new(&a.path);
    let file_bytes = std::fs::metadata(path)
        .map_err(|e| format!("无法读取 {}: {e}", a.path))?
        .len();

    let mut doc = Document::open(path).map_err(|e| e.to_string())?;
    // 索引在测量之前建好：真实的按键发生在索引就绪之后（否则行号是估算的，
    // `caret_line` 会走另一条路 —— 那不是要测的路径）。
    let _index: LineIndex = {
        let idx = IndexBuild::new()
            .build(&mut doc, None)
            .map_err(|e| e.to_string())?;
        idx
    };

    // 起点必须是**行首**：`locate_view` 把落点对齐到下一条行首，
    // 从行中间开始会让第一帧多走一次对齐（那是测量误差，不是真实成本）。
    let mut view = TextView::new();
    view.load_window(&mut doc, 0, 0, BENCH_ROWS, BENCH_COLUMNS, 0)
        .map_err(|e| e.to_string())?;
    let mut caret = 0u64;
    let mut top_line = 0u64;

    let mut key_us: Vec<u64> = Vec::with_capacity(a.keys as usize);
    let mut reflow_us: Vec<u64> = Vec::with_capacity(a.keys as usize);
    let mut bytes: Vec<u64> = Vec::with_capacity(a.keys as usize);

    for i in 0..a.keys {
        // 每 KEYS_PER_LINE 次插一个换行，让光标真的换行（见模块文档）。
        let insert: &[u8] = if i > 0 && i % KEYS_PER_LINE == 0 {
            b"\n"
        } else {
            &[KEY_CHAR]
        };

        let t0 = Instant::now();

        // ① 改文档
        doc.insert(caret, insert).map_err(|e| e.to_string())?;
        // ② 提交（否则 `read_range` 看不到新内容）
        doc.end_edit();
        caret += insert.len() as u64;

        // ③ 视口跟随：光标行离开视口时滚动（与 `app::refollow` 同一个判据）
        let caret_line = doc.line_of_offset(caret).unwrap_or(0);
        if caret_line >= top_line + BENCH_ROWS as u64 {
            top_line = caret_line - BENCH_ROWS as u64 + 1;
        }

        // ④ 重排一屏
        let t_reflow = Instant::now();
        view.load_window(&mut doc, top_line, 0, BENCH_ROWS, BENCH_COLUMNS, 0)
            .map_err(|e| e.to_string())?;
        let reflow = t_reflow.elapsed().as_micros() as u64;

        let total = t0.elapsed().as_micros() as u64;
        key_us.push(total);
        reflow_us.push(reflow);
        // 读量取 `TextView::bytes_read()`：那是本帧排版**真的**从映射里拷出来的字节数
        // （`Document` 的读计数是私有的，而渲染路径的读量正是我们要断言的那一个）。
        bytes.push(u64::from(view.bytes_read()));
    }

    let key_p50 = percentile(&key_us, 50.0);
    let key_p90 = percentile(&key_us, 90.0);
    let key_max = *key_us.iter().max().unwrap_or(&0);
    let reflow_p50 = percentile(&reflow_us, 50.0);
    let reflow_max = *reflow_us.iter().max().unwrap_or(&0);
    let bytes_p50 = percentile(&bytes, 50.0);

    let ok = key_max <= KEY_US_MAX_BUDGET && bytes_p50 <= BYTES_PER_KEY_BUDGET;

    println!(
        "{{\"probe\":\"keystroke\",\"keys\":{},\"file_bytes\":{},\
\"key_us_p50\":{},\"key_us_p90\":{},\"key_us_max\":{},\
\"reflow_us_p50\":{},\"reflow_us_max\":{},\
\"bytes_read_per_key_p50\":{},\
\"budget_key_us_max\":{},\"budget_bytes_per_key\":{},\"ok\":{}}}",
        a.keys,
        file_bytes,
        key_p50,
        key_p90,
        key_max,
        reflow_p50,
        reflow_max,
        bytes_p50,
        KEY_US_MAX_BUDGET,
        BYTES_PER_KEY_BUDGET,
        ok
    );

    if !ok {
        eprintln!(
            "keystroke: 超出预算 —— key_us_max={key_max}（上限 {KEY_US_MAX_BUDGET}）\
bytes_read_per_key_p50={bytes_p50}（上限 {BYTES_PER_KEY_BUDGET}）"
        );
    }
    Ok(ok)
}

/// 最近秩百分位（与 `scroll` 同一口径：不插值，取真实观测值）。
fn percentile(values: &[u64], p: f64) -> u64 {
    if values.is_empty() {
        return 0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    let idx = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[idx]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentile_is_nearest_rank() {
        let v = vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        assert_eq!(percentile(&v, 50.0), 5);
        assert_eq!(percentile(&v, 90.0), 9);
        assert_eq!(percentile(&v, 100.0), 10);
        assert_eq!(percentile(&[], 50.0), 0);
    }

    #[test]
    fn parse_accepts_path_and_keys() {
        let a = parse(&["--path".into(), "x.bin".into()]).unwrap();
        assert_eq!(a.path, "x.bin");
        assert_eq!(a.keys, DEFAULT_KEYS);
        let a = parse(&["--path".into(), "x".into(), "--keys".into(), "7".into()]).unwrap();
        assert_eq!(a.keys, 7);
    }

    #[test]
    fn parse_rejects_zero_keys() {
        assert!(parse(&["--path".into(), "x".into(), "--keys".into(), "0".into()]).is_err());
    }

    #[test]
    fn budgets_match_the_spec() {
        // NFR-1.5 的两条硬指标。改动这两个常量等于改需求，必须在这里显式确认。
        assert_eq!(KEY_US_MAX_BUDGET, 16_000);
        assert_eq!(BYTES_PER_KEY_BUDGET, 131_072);
    }

    #[test]
    fn bench_constants_match_the_app() {
        // 与 `crates/shell/src/app.rs` 的 `LAYOUT_MAX_COLUMNS` 对齐：
        // 列数不同会让排版成本与真实界面无关。
        assert_eq!(BENCH_COLUMNS, 400);
        assert_eq!(BENCH_ROWS, 26);
    }
}

