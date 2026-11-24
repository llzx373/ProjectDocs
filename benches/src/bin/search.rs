//! `search` — 1 GB 文件里搜一个词组：多久出**首结果**、多久扫完、扫了多少字节（P7 / NFR-1.7）。
//!
//! **回答的四个问题**：
//!
//! 1. **首结果**（`first_hit_us`）出现在第几微秒？—— NFR-1.7 的「1 GB ≤ 1 s 出首结果」；
//! 2. **扫完**（`complete_us`）要多久？吞吐是多少（`bytes_scanned / complete_us`）？
//! 3. 实际扫了**多少字节**（`bytes_scanned`）？它必须 ≈ 文件大小（不含回退重叠），
//!    而不是「文件大小的几倍」—— 那说明窗口拼接在重扫。
//! 4. **取消延迟**（`cancel_us`）：置标志之后多久真的停下来？
//!
//! # 三条路径，一个基准
//!
//! | `--mode` | 走什么 | 回答什么 |
//! |---|---|---|
//! | `stream`（默认） | `SearchJob`（后台线程 + 流式共享状态） | **生产路径**：界面用的就是它 |
//! | `sync` | `core::search::search_all`（同线程） | 引擎本身的上限（无线程调度开销） |
//! | `first` | `Search::iter` + 只取第一处 | 首结果的最短路径（找到就停） |
//!
//! 默认跑 `stream`：那是用户实际会经历的路径。`sync` 用来判断「慢的是引擎还是
//! 线程/同步」。
//!
//! # 硬断言（NFR-1.7 的可执行形式）
//!
//! - `first_hit_us <= 1_000_000`（1 秒）；
//! - 给了 `--cancel-after-ms` 时：`cancel_us <= 200_000`（200 ms —— 一个窗口
//!   1 MiB 在 2.4 GB/s 下是 0.4 ms，200 ms 是 500 倍余量；超过它说明取消
//!   检查点放错了位置）。
//!
//! 断言不满足就返回失败退出码（不只是打印数字）—— 与 `keystroke` / `save` 同一纪律。
//!
//! # 为什么默认模式串是 `needle` 而不是随机串
//!
//! `--pattern` 缺省取 `needle`：`gen` 造的 1 GiB 文件（`--line-width 120`）里
//! 每个词都是稳定的填充词，所以「命中在哪里」是可预期的（`chunk-line` 之类）。
//! 默认值给得**保证至少有一处**（否则 `first_hit_us` 是 `null`，断言无从谈起）。
//! 想测「无命中」时显式传一个不存在的串。
//!
//! **用法**：
//!
//! ```text
//! search --path benchdata\s1g.bin --pattern <串> [--mode stream|sync|first]
//!        [--cancel-after-ms N] [--case-sensitive] [--whole-word]
//! ```
//!
//! **输出**：一行 JSON 到 stdout，其余诊断走 stderr。

use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

use projectdocs_core::search::{
    search_all, Hit, Pattern, Search, SearchJob, SearchOptions, SearchSource,
};
use projectdocs_core::Document;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(true) => ExitCode::SUCCESS,
        // `false` = 断言没过：退出码必须是失败（CI 要能看见）。
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("search: {e}");
            ExitCode::FAILURE
        }
    }
}

/// 默认模式：`gen` 造的文件里每个词都是填充词，`needle` 保证至少出现一次。
const DEFAULT_PATTERN: &str = "needle";
/// NFR-1.7：首结果的上限（µs）—— 1 秒。
const FIRST_HIT_BUDGET_US: u64 = 1_000_000;
/// 取消延迟的上限（µs）—— 200 ms（见模块文档：500 倍余量）。
const CANCEL_BUDGET_US: u64 = 200_000;

/// 扫描路径。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// 后台线程 + 流式共享状态（**生产路径**）。
    Stream,
    /// 同线程跑完全文（引擎上限）。
    Sync,
    /// 同线程只取第一处（首结果最短路径）。
    First,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Stream => "stream",
            Self::Sync => "sync",
            Self::First => "first",
        }
    }
}

struct Args {
    path: String,
    pattern: String,
    mode: Mode,
    cancel_after_ms: Option<u64>,
    case_sensitive: bool,
    whole_word: bool,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut path = None;
    let mut pattern = DEFAULT_PATTERN.to_string();
    let mut mode = Mode::Stream;
    let mut cancel_after_ms = None;
    let mut case_sensitive = false;
    let mut whole_word = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--path" => {
                path = Some(args.get(i + 1).cloned().ok_or("--path 缺少取值")?);
                i += 2;
            }
            "--pattern" => {
                pattern = args.get(i + 1).cloned().ok_or("--pattern 缺少取值")?;
                i += 2;
            }
            "--mode" => {
                let v = args.get(i + 1).ok_or("--mode 缺少取值")?;
                mode = match v.as_str() {
                    "stream" => Mode::Stream,
                    "sync" => Mode::Sync,
                    "first" => Mode::First,
                    other => return Err(format!("--mode 只接受 stream|sync|first，得到 {other:?}")),
                };
                i += 2;
            }
            "--cancel-after-ms" => {
                let v = args.get(i + 1).ok_or("--cancel-after-ms 缺少取值")?;
                let n = v
                    .parse::<u64>()
                    .map_err(|_| format!("--cancel-after-ms 需要非负整数，得到 {v:?}"))?;
                cancel_after_ms = Some(n);
                i += 2;
            }
            "--case-sensitive" => {
                case_sensitive = true;
                i += 1;
            }
            "--whole-word" => {
                whole_word = true;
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
        pattern,
        mode,
        cancel_after_ms,
        case_sensitive,
        whole_word,
    })
}

fn print_help() {
    println!(
        "\
search — 1 GB 文件里搜一个词组：多久出首结果、多久扫完、扫了多少字节（P7 / NFR-1.7）

用法：
  search --path <文件> [--pattern <串>] [--mode stream|sync|first]
         [--cancel-after-ms N] [--case-sensitive] [--whole-word]

选项：
  --path <文件>          要搜的文件
  --pattern <串>         模式，默认 {DEFAULT_PATTERN}
  --mode <模式>          stream（默认，生产路径）/ sync（同线程）/ first（只取第一处）
  --cancel-after-ms <N>  扫描开始 N 毫秒后取消，报 cancel_us
  --case-sensitive       大小写敏感
  --whole-word           全词匹配

输出：一行 JSON 到 stdout
  {{\"probe\":\"search\",\"mode\":\"stream\",\"pattern\":\"…\",\"file_bytes\":..,
    \"first_hit_us\":..,\"complete_us\":..,\"bytes_scanned\":..,\"hits\":..,
    \"cancel_us\":..,\"budget_first_hit_us\":1000000,
    \"budget_cancel_us\":200000,\"ok\":true|false}}"
    );
}

fn run(args: &[String]) -> Result<bool, String> {
    let a = parse(args)?;
    let path = Path::new(&a.path);
    let file_bytes = std::fs::metadata(path)
        .map_err(|e| format!("无法读取 {}: {e}", a.path))?
        .len();
    let options = SearchOptions {
        case_sensitive: a.case_sensitive,
        whole_word: a.whole_word,
    };
    let pattern = Pattern::from_str(&a.pattern, options).map_err(|e| e.message())?;
    let mut doc = Document::open(path).map_err(|e| e.to_string())?;

    let (first_hit_us, complete_us, bytes_scanned, hits, cancel_us) = match a.mode {
        Mode::Stream => run_stream(&mut doc, &pattern, &a)?,
        Mode::Sync => run_sync(&mut doc, &pattern, &a)?,
        Mode::First => run_first(&mut doc, &pattern, &a)?,
    };

    // ── 硬断言 ────────────────────────────────────────────────────────
    // 没有命中时 `first_hit_us` 是 `null`：那时断言不适用（用户明确搜了一个
    // 不存在的串，「多久出首结果」这个问题本身没有答案）。
    let first_ok = first_hit_us.is_none_or(|us| us <= FIRST_HIT_BUDGET_US);
    let cancel_ok = cancel_us.is_none_or(|us| us <= CANCEL_BUDGET_US);
    let ok = first_ok && cancel_ok;

    println!(
        "{{\"probe\":\"search\",\"mode\":\"{}\",\"pattern\":{},\"file_bytes\":{},\
         \"first_hit_us\":{},\"complete_us\":{},\"bytes_scanned\":{},\"hits\":{},\
         \"cancel_us\":{},\"budget_first_hit_us\":{},\"budget_cancel_us\":{},\"ok\":{}}}",
        a.mode.name(),
        json_string(&a.pattern),
        file_bytes,
        opt_json(first_hit_us),
        complete_us,
        bytes_scanned,
        hits,
        opt_json(cancel_us),
        FIRST_HIT_BUDGET_US,
        CANCEL_BUDGET_US,
        ok,
    );
    if !ok {
        eprintln!(
            "search: 断言未通过 —— first_hit_us={:?}（上限 {FIRST_HIT_BUDGET_US}）、\
             cancel_us={:?}（上限 {CANCEL_BUDGET_US}）",
            first_hit_us, cancel_us
        );
    }
    Ok(ok)
}

type Measurement = (Option<u64>, u64, u64, u64, Option<u64>);

/// 生产路径：`SearchJob`（后台线程 + 流式共享状态）。
fn run_stream(doc: &mut Document, pattern: &Pattern, a: &Args) -> Result<Measurement, String> {
    let source = SearchSource::capture(doc);
    let t0 = Instant::now();
    let job = SearchJob::spawn(source, pattern.clone());
    // 取消：到点之后置标志并**等到它真的停**，那一段就是 `cancel_us`。
    let mut cancel_us = None;
    if let Some(ms) = a.cancel_after_ms {
        std::thread::sleep(std::time::Duration::from_millis(ms));
        let tc = Instant::now();
        job.cancel();
        while !job.is_done() {
            if tc.elapsed().as_micros() as u64 > 30_000_000 {
                return Err("取消之后 30 秒还没停下来".into());
            }
            std::thread::sleep(std::time::Duration::from_micros(50));
        }
        cancel_us = Some(tc.elapsed().as_micros() as u64);
    }
    while !job.is_done() {
        if t0.elapsed().as_secs() > 600 {
            return Err("扫描超过 10 分钟（文件是不是有几百 GB？）".into());
        }
        std::thread::sleep(std::time::Duration::from_micros(200));
    }
    let first = job.first_hit_us();
    let hits = job.hit_count();
    let scanned = job.progress().0;
    let out = job.take_finished().ok_or("任务完成后取不到结果")?;
    let complete_us = out.elapsed_us;
    eprintln!(
        "search: 首结果 {}、扫完 {}（{:.2} GB/s）、扫了 {} 字节 / {} 处命中、完整={}",
        first
            .map(|us| format!("{us} µs"))
            .unwrap_or_else(|| "无命中".into()),
        human_us(complete_us),
        throughput(scanned, complete_us),
        scanned,
        hits,
        out.complete
    );
    Ok((first, complete_us, scanned, hits, cancel_us))
}

/// 同线程跑完全文（引擎上限）。
fn run_sync(doc: &mut Document, pattern: &Pattern, a: &Args) -> Result<Measurement, String> {
    let cancel = Arc::new(AtomicBool::new(false));
    // 首结果：用迭代器单独跑一遍（只取第一处就停），于是它与「扫完」互不干扰。
    let first = {
        let mut s = Search::new(doc, Arc::new(AtomicBool::new(false)));
        let mut it = s.iter(pattern);
        let t = Instant::now();
        let hit = it.next();
        hit.map(|_| t.elapsed().as_micros() as u64)
    };
    let t = Instant::now();
    if a.cancel_after_ms.is_some() {
        return Err("--cancel-after-ms 只对 --mode stream 有意义（同线程模式没法从外部取消）".into());
    }
    let (hits, scanned) = search_all(doc, pattern, Arc::clone(&cancel));
    let complete_us = t.elapsed().as_micros() as u64;
    let n = hits.len() as u64;
    eprintln!(
        "search: 首结果 {}、扫完 {}（{:.2} GB/s）、扫了 {} 字节 / {} 处命中",
        first
            .map(|us| format!("{us} µs"))
            .unwrap_or_else(|| "无命中".into()),
        human_us(complete_us),
        throughput(scanned, complete_us),
        scanned,
        n
    );
    Ok((first, complete_us, scanned, n, None))
}

/// 只取第一处（首结果最短路径）。
fn run_first(doc: &mut Document, pattern: &Pattern, _a: &Args) -> Result<Measurement, String> {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut s = Search::new(doc, cancel);
    let mut it = s.iter(pattern);
    let t = Instant::now();
    let hit: Option<Hit> = it.next();
    let us = t.elapsed().as_micros() as u64;
    eprintln!(
        "search: 第一处 {} 用了 {us} µs（扫了 {} 字节）",
        hit.map(|h| format!("@{}", h.offset))
            .unwrap_or_else(|| "无".into()),
        it.bytes_scanned()
    );
    Ok((
        hit.map(|_| us),
        us,
        it.bytes_scanned(),
        u64::from(hit.is_some()),
        None,
    ))
}

/// 吞吐（GB/s，十进制 GB —— 与磁盘厂商标称同一口径）。
fn throughput(bytes: u64, us: u64) -> f64 {
    if us == 0 {
        return 0.0;
    }
    bytes as f64 / (us as f64 * 1e-6) / 1e9
}

fn human_us(us: u64) -> String {
    if us >= 1_000_000 {
        format!("{:.2} s", us as f64 / 1e6)
    } else if us >= 1000 {
        format!("{:.2} ms", us as f64 / 1e3)
    } else {
        format!("{us} µs")
    }
}

fn opt_json(v: Option<u64>) -> String {
    match v {
        Some(n) => n.to_string(),
        None => "null".to_string(),
    }
}

/// JSON 字符串转义（只转必要的那几个字符；模式是用户输入，必须安全嵌入）。
fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_defaults_to_stream_and_the_default_pattern() {
        let a = parse(&["--path".into(), "x.bin".into()]).unwrap();
        assert_eq!(a.mode, Mode::Stream);
        assert_eq!(a.pattern, DEFAULT_PATTERN);
        assert!(a.cancel_after_ms.is_none());
    }

    #[test]
    fn parse_rejects_unknown_mode_and_bad_ms() {
        assert!(parse(&["--path".into(), "x".into(), "--mode".into(), "fast".into()]).is_err());
        assert!(parse(&[
            "--path".into(),
            "x".into(),
            "--cancel-after-ms".into(),
            "-5".into()
        ])
        .is_err());
    }

    #[test]
    fn json_string_escapes_quotes_and_controls() {
        assert_eq!(json_string("a\"b"), "\"a\\\"b\"");
        assert_eq!(json_string("a\\b"), "\"a\\\\b\"");
        assert_eq!(json_string("中文"), "\"中文\"");
        assert_eq!(json_string("\u{1}"), "\"\\u0001\"");
    }

    #[test]
    fn throughput_is_decimal_gb_per_second() {
        // 1 GB 用 1 s → 1.0 GB/s。
        assert!((throughput(1_000_000_000, 1_000_000) - 1.0).abs() < 1e-9);
        assert_eq!(throughput(0, 10), 0.0);
        assert_eq!(throughput(10, 0), 0.0);
    }
}

