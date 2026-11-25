//! `diff` — **比较两个文件要多久、峰值额外内存多少**（阶段四 2.1）。
//!
//! **回答问题**（PLAN §5 的 2.1：「1 GiB vs 1 GiB 的内存上界要实测」）：
//!
//! 1. `--diff` 在两个 1 GiB 文件上会不会把两份内容读进内存？（不应该）
//! 2. 只改一行时，内存是不是仍然只与「改动附近」有关？（应该是）
//! 3. 相同文件的短路要多久？（应当是一次顺序读）
//!
//! # 口径
//!
//! - **峰值额外内存**用记账型全局分配器量，**只统计本线程**（与 `save` 基准同一做法）。
//! - `--mutate`：把 `--a` 复制到 `.pdc-tmp/bench-diff/` 后改**中间一个字节**，
//!   用那份拷贝当 B。复制不在计时内，所以它测的是「1 GiB vs 1 GiB 且只改一个字节」。
//! - 硬断言：
//!   - `old_lines > 0 && new_lines > 0`：不拿空文件当样本（阶段二 `needle` 的教训：
//!     一个 0 命中的查询跑得再快都没有意义）；
//!   - `peak_extra_bytes <= 512 MiB`：行表上界是 12M 行 × 16 B × 2 边；
//!   - 相同文件：`identical == true` 且 `peak_extra_bytes <= 8 MiB`（只该有两个 1 MiB
//!     读取缓冲）；
//!   - 非降级、非截断时 `hunks > 0`（否则「比过了但什么也没发现」需要解释）。
//!
//! **用法**：
//!
//! ```text
//! diff --a benchdata\s1g.bin [--b benchdata\other.bin] [--mutate] [--runs N] [--json]
//! ```

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};
use std::time::Instant;

use projectdocs_core::{diff_files, DiffOptions};

// ── 记账型分配器（只统计本线程）────────────────────────────────────────────

static LIVE: AtomicIsize = AtomicIsize::new(0);
static TRACK_TID: AtomicUsize = AtomicUsize::new(0);
static THREAD_NET: AtomicIsize = AtomicIsize::new(0);
static THREAD_PEAK: AtomicIsize = AtomicIsize::new(0);

fn thread_id() -> usize {
    thread_local! {
        static KEY: u8 = const { 0 };
    }
    KEY.with(|k| k as *const u8 as usize)
}

struct Counting;

unsafe impl std::alloc::GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        let p = unsafe { std::alloc::System.alloc(layout) };
        if !p.is_null() {
            let size = layout.size() as isize;
            LIVE.fetch_add(size, Ordering::Relaxed);
            if TRACK_TID.load(Ordering::Relaxed) == thread_id() {
                let net = THREAD_NET.fetch_add(size, Ordering::Relaxed) + size;
                THREAD_PEAK.fetch_max(net, Ordering::Relaxed);
            }
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        let size = layout.size() as isize;
        LIVE.fetch_sub(size, Ordering::Relaxed);
        if TRACK_TID.load(Ordering::Relaxed) == thread_id() {
            THREAD_NET.fetch_sub(size, Ordering::Relaxed);
        }
        unsafe { std::alloc::System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn track_start() {
    THREAD_NET.store(0, Ordering::Relaxed);
    THREAD_PEAK.store(0, Ordering::Relaxed);
    TRACK_TID.store(thread_id(), Ordering::Relaxed);
}

fn track_stop() -> (i64, i64) {
    TRACK_TID.store(0, Ordering::Relaxed);
    (
        THREAD_NET.load(Ordering::Relaxed).max(0) as i64,
        THREAD_PEAK.load(Ordering::Relaxed).max(0) as i64,
    )
}

// ── 参数 ──────────────────────────────────────────────────────────────────

/// 峰值额外内存的上界。12M 行 × 16 B × 2 边 ≈ 384 MB，再给缓冲与 hunk 正文留余量。
const PEAK_EXTRA_BUDGET: i64 = 512 * 1024 * 1024;
/// 相同文件的峰值：只该有两个 1 MiB 读取缓冲（再给 Vec / 句柄留余量）。
const IDENTICAL_PEAK_BUDGET: i64 = 8 * 1024 * 1024;
const DEFAULT_RUNS: u32 = 3;

struct Args {
    a: String,
    b: Option<String>,
    mutate: bool,
    runs: u32,
    json: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut a = None;
    let mut b = None;
    let mut mutate = false;
    let mut runs = DEFAULT_RUNS;
    let mut json = false;
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--a" => a = Some(it.next().ok_or("--a 缺少取值")?),
            "--b" => b = Some(it.next().ok_or("--b 缺少取值")?),
            "--mutate" => mutate = true,
            "--runs" => {
                runs = it
                    .next()
                    .ok_or("--runs 缺少取值")?
                    .parse()
                    .map_err(|_| "--runs 需要正整数")?;
            }
            "--json" => json = true,
            other => return Err(format!("未知参数：{other}")),
        }
    }
    Ok(Args {
        a: a.ok_or("缺少 --a <文件>")?,
        b,
        mutate,
        runs: runs.max(1),
        json,
    })
}

/// 把 `a` 复制到仓库内的临时目录，并把中间一个字节改掉。
fn mutated_copy(a: &Path, tag: &str) -> Result<PathBuf, String> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let dir = projectdocs_testutil::process_dir("bench-diff");
    let dst = dir.join(format!(
        "mutated-{}-{tag}.bin",
        std::process::id()
    ));
    std::fs::copy(a, &dst).map_err(|e| format!("复制 {} 失败：{e}", a.display()))?;
    let len = std::fs::metadata(&dst)
        .map_err(|e| format!("stat 失败：{e}"))?
        .len();
    if len == 0 {
        return Err("--mutate 需要一个非空文件".into());
    }
    let at = len / 2;
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&dst)
        .map_err(|e| format!("打开拷贝失败：{e}"))?;
    let mut one = [0u8; 1];
    f.seek(SeekFrom::Start(at))
        .map_err(|e| format!("seek 失败：{e}"))?;
    f.read_exact(&mut one)
        .map_err(|e| format!("read 失败：{e}"))?;
    one[0] = if one[0] == b'X' { b'Y' } else { b'X' };
    f.seek(SeekFrom::Start(at))
        .map_err(|e| format!("seek 失败：{e}"))?;
    f.write_all(&one)
        .map_err(|e| format!("write 失败：{e}"))?;
    f.sync_all().map_err(|e| format!("sync 失败：{e}"))?;
    Ok(dst)
}

fn pick(v: &[u128], p: f64) -> u128 {
    if v.is_empty() {
        return 0;
    }
    let i = (((v.len() as f64 - 1.0) * p).round()) as usize;
    v[i.min(v.len() - 1)]
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("diff：{e}\n用法：diff --a <文件> [--b <文件>] [--mutate] [--runs N] [--json]");
            return ExitCode::from(2);
        }
    };
    let a = Path::new(&args.a);
    if !a.is_file() {
        eprintln!("diff：--a 不是文件：{}", a.display());
        return ExitCode::from(1);
    }

    let (b_path, temp): (PathBuf, Option<PathBuf>) = if args.mutate {
        let p = match mutated_copy(a, "1") {
            Ok(p) => p,
            Err(e) => {
                eprintln!("diff：{e}");
                return ExitCode::from(1);
            }
        };
        let keep = p.clone();
        (p, Some(keep))
    } else {
        let b = args.b.clone().unwrap_or_else(|| args.a.clone());
        (PathBuf::from(b), None)
    };
    if !b_path.is_file() {
        eprintln!("diff：--b 不是文件：{}", b_path.display());
        return ExitCode::from(1);
    }

    let same_file = std::fs::canonicalize(a).ok() == std::fs::canonicalize(&b_path).ok();

    let mut times = Vec::with_capacity(args.runs as usize);
    let mut peaks = Vec::with_capacity(args.runs as usize);
    let mut nets = Vec::with_capacity(args.runs as usize);
    let mut last = None;
    for _ in 0..args.runs {
        track_start();
        let started = Instant::now();
        let d = match diff_files(a, &b_path, DiffOptions::default()) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("diff：比较失败：{e}");
                return ExitCode::from(1);
            }
        };
        times.push(started.elapsed().as_micros());
        let (net, peak) = track_stop();
        nets.push(net.max(0) as u128);
        peaks.push(peak.max(0) as u128);
        last = Some(d);
    }
    times.sort_unstable();
    peaks.sort_unstable();
    nets.sort_unstable();
    let d = last.expect("runs >= 1");
    let diff_bytes = d.unified_bytes(&args.a, &b_path.to_string_lossy()).len();
    let peak_max = peaks.last().copied().unwrap_or(0);
    let net_max = nets.last().copied().unwrap_or(0);
    let mut failures = Vec::new();
    if d.old_lines == 0 || d.new_lines == 0 {
        failures.push("样本是空文件：这条基准没有证明任何事（换一个非空文件）".to_string());
    }
    if d.bytes_read == 0 {
        failures.push("bytes_read == 0：比较路径没有真的读字节".to_string());
    }
    if peak_max as i64 > PEAK_EXTRA_BUDGET {
        failures.push(format!(
            "peak_extra = {peak_max} B 超过上界 {PEAK_EXTRA_BUDGET} B"
        ));
    }
    if same_file {
        if !d.identical {
            failures.push("同一个文件却被判成不相同".to_string());
        }
        if peak_max as i64 > IDENTICAL_PEAK_BUDGET {
            failures.push(format!(
                "相同文件的 peak_extra = {peak_max} B 超过预算 {IDENTICAL_PEAK_BUDGET} B"
            ));
        }
    } else if !d.degraded && !d.truncated && d.hunks.is_empty() {
        failures.push("非降级、非截断，却一个 hunk 都没有".to_string());
    }
    let ok = failures.is_empty();

    // **JSON 永远走 stdout**（`run.ps1` 靠「以 `{` 开头」挑行）；人读摘要走
    // stderr。`--json` 只用来抑制人读摘要 —— 与其他基准的版式一致。
    println!(
        concat!(
            "{{\"probe\":\"diff\",\"a\":\"{}\",\"b\":\"{}\",\"same_file\":{},",
            "\"mutate\":{},\"runs\":{},\"identical\":{},\"eol_only\":{},",
            "\"degraded\":{},\"truncated\":{},\"old_lines\":{},\"new_lines\":{},",
            "\"added\":{},\"removed\":{},\"hunks\":{},\"omitted_hunks\":{},",
            "\"table_bytes\":{},\"bytes_read\":{},\"diff_bytes\":{},",
            "\"elapsed_us_min\":{},\"elapsed_us_p50\":{},\"elapsed_us_max\":{},",
            "\"peak_extra_bytes_max\":{},\"net_extra_bytes_max\":{},\"ok\":{}}}"
        ),
        projectdocs_shell_escape(&args.a),
        projectdocs_shell_escape(&b_path.to_string_lossy()),
        same_file,
        args.mutate,
        args.runs,
        d.identical,
        d.eol_only,
        d.degraded,
        d.truncated,
        d.old_lines,
        d.new_lines,
        d.added,
        d.removed,
        d.hunks.len(),
        d.omitted_hunks,
        d.table_bytes,
        d.bytes_read,
        diff_bytes,
        times[0],
        pick(&times, 0.5),
        times[times.len() - 1],
        peak_max,
        net_max,
        ok
    );
    if !args.json {
        eprintln!(
            "diff {} ↔ {}：{} 行 / {} 行；+{} -{}；{} 个 hunk；读了 {} 字节、行表 {} 字节",
            a.display(),
            b_path.display(),
            d.old_lines,
            d.new_lines,
            d.added,
            d.removed,
            d.hunks.len(),
            d.bytes_read,
            d.table_bytes
        );
        eprintln!(
            "  **耗时**：min {} µs / p50 {} µs / max {} µs（{} 轮）",
            times[0],
            pick(&times, 0.5),
            times[times.len() - 1],
            args.runs
        );
        eprintln!(
            "  **峰值额外内存**：{peak_max} B（净 {net_max} B）—— 上界 {} B{}",
            PEAK_EXTRA_BUDGET,
            if same_file {
                format!("；相同文件预算 {IDENTICAL_PEAK_BUDGET} B")
            } else {
                String::new()
            }
        );
        if d.identical {
            eprintln!(
                "  两个文件的行内容相同{}",
                if d.eol_only { "（只有行尾不同）" } else { "" }
            );
        }
        if d.degraded {
            eprintln!("  ⚠ 中间段超过行表上界：没有逐行比较（degraded）");
        }
        if d.truncated {
            eprintln!("  ⚠ 输出截断：{} 个 hunk 未显示", d.omitted_hunks);
        }
    }

    if let Some(p) = temp {
        let _ = std::fs::remove_file(p);
    }
    if !ok {
        for f in &failures {
            eprintln!("diff：{f}");
        }
        return ExitCode::from(1);
    }
    ExitCode::from(0)
}

/// 基准自己的 JSON 转义（不依赖 shell crate —— 它没有 lib target）。
fn projectdocs_shell_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}
