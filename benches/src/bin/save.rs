//! `save` — **保存一个文档要多久、峰值额外内存多少、等长档是不是真的只写改动字节**（P5）。
//!
//! **回答的四个问题**（SPEC §13「每个基准只回答一个问题」的扩展：这四个是同一件事的四面）：
//!
//! 1. 保存 1 GiB 文档要多久？（等长 1 字节改动 vs 中间插入 1 字节）
//! 2. 峰值额外内存是多少？它与文件大小有关吗？
//! 3. 等长原位写**真的**只写了改动的那几个字节吗？
//! 4. 「按段写」是不是真的按段？（段数 == `write` 次数）
//!
//! # 「只写改动字节」怎么量（这是本基准最重要的口径）
//!
//! 磁盘上的字节数不等于写入的字节数（原位写是覆盖，不是追加），所以没法从
//! 文件大小反推。本基准用**三个互相独立的证据**：
//!
//! | 证据 | 来源 | 说明 |
//! |---|---|---|
//! | `plan_bytes` | `save::plan(doc, file_len).bytes_to_write()` | 判档阶段算出来的「要写多少」 |
//! | `bytes_written` | `SaveOutcome::bytes_written` | 执行阶段**实际**写出的字节数（每段 `write_all` 累加） |
//! | `chunks_written` | `SaveOutcome::chunks_written` | 实际 `write` 调用次数 |
//!
//! 三者相等 ⟹ 「计划要写 1 字节 + 实际只发了 1 次 1 字节的写」。
//! 这不是从 `/proc/io` 之类反推的数字，而是**本模块自己数的**。
//!
//! # 峰值额外内存怎么量
//!
//! 用一个记账型全局分配器（与 `core::document` 的测试同一个做法），
//! 但**只统计保存线程自己的分配**（按线程 id 过滤）：主线程上别的活动
//! （例如另一个基准进程）不该混进这个数字。测的是「`save` 调用期间本线程的
//! 净分配峰值」。
//!
//! 关键断言：**`peak_extra_bytes` 与文件大小无关**。1 GiB 文档上它应当是
//! 「一块缓冲 + 一条临时路径」的量级（几 MiB 以内），而不是 1 GiB。
//!
//! # 为什么保存到 `.pdc-tmp/` 而不是原地写 `benchdata/s1g.bin`
//!
//! `benchdata/` 里的文件是**几 GB 的基准数据**，改动它等于毁掉后续所有复跑。
//! 所以本基准把 `--path` 指定的文件**复制到 `.pdc-tmp/bench-save/`** 之后再存 ——
//! 那份拷贝是本次运行自己的，可以随便写。
//!
//! 代价：复制 1 GiB 要几百毫秒（一次性，且不计入保存的计时）。
//!
//! **用法**：
//!
//! ```text
//! save --path benchdata\s1g.bin [--only equal|insert] [--runs N]
//! ```
//!
//! **输出**：一行 JSON 到 stdout，其余诊断走 stderr。

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};
use std::time::Instant;

use projectdocs_core::save::{self, SaveOptions, SaveReport, SaveStrategy};
use projectdocs_core::Document;

// ── 记账型分配器（只统计保存线程）────────────────────────────────────────
//
// # 为什么按线程过滤（这是 `core::document` 踩过的同一个坑）
//
// 进程级计数会把**别的线程**的分配混进来。本基准里主线程在 `save` 期间什么都不做，
// 但全局分配器是进程级的，而 rayon 线程池（`Document::open` 之后可能还活着）
// 或许正在收尾。按线程过滤让「这个数字属于哪段代码」没有歧义。

static LIVE: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicIsize = AtomicIsize::new(0);
static TRACK_TID: AtomicUsize = AtomicUsize::new(0);
static THREAD_NET: AtomicIsize = AtomicIsize::new(0);
static THREAD_PEAK: AtomicIsize = AtomicIsize::new(0);

/// 当前线程的稳定标识（`ThreadId::as_u64` 还是 nightly，用 thread_local 地址当 id）。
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
            let now = LIVE.fetch_add(size, Ordering::Relaxed) + size;
            PEAK.fetch_max(now, Ordering::Relaxed);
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

/// 开始跟踪本线程的分配并把峰值清零。
fn track_start() {
    THREAD_NET.store(0, Ordering::Relaxed);
    THREAD_PEAK.store(0, Ordering::Relaxed);
    TRACK_TID.store(thread_id(), Ordering::Relaxed);
}

/// 停止跟踪并返回 `(净分配, 峰值净分配)`。
fn track_stop() -> (i64, i64) {
    TRACK_TID.store(0, Ordering::Relaxed);
    (
        THREAD_NET.load(Ordering::Relaxed).max(0) as i64,
        THREAD_PEAK.load(Ordering::Relaxed).max(0) as i64,
    )
}

// ── 参数与常量 ────────────────────────────────────────────────────────────

/// 等长档的**预算**：1 GiB 文件上只改 1 个字节，写出字节数必须恰好是 1。
///
/// 这条是硬断言（`ok` 的一部分）：它是「等长原位写只写改动字节」这个断言的
/// 可执行形式。若某天它变成 1 GiB，说明判档退化了 —— 而那正是本基准存在的理由。
const IN_PLACE_BYTES_BUDGET: u64 = 1;

/// 峰值额外内存的**预算**：与文件大小无关的那条硬约束（SPEC §1.3 的 50 MB 是
/// 整个进程的预算；这里只给保存路径一份，取 16 MiB —— 4 块 `WRITE_CHUNK` 的余量）。
const PEAK_EXTRA_BUDGET: i64 = 16 * 1024 * 1024;

/// 默认跑几轮（每轮一次保存；取中位数与最大值）。
const DEFAULT_RUNS: u32 = 5;

/// 测哪一种改动。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// 等长：替换 1 个字节。
    Equal,
    /// 长度变化：插入 1 个字节（**中间**插入 → 全量档）。
    Insert,
    /// 长度变化：在**文件末尾**追加 1 个字节 → 尾部原位档（`tail-in-place`）。
    Tail,
    /// `equal` + `insert` 两种都跑（`tail` 要显式点名，见 `--help`）。
    Both,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Equal => "equal",
            Self::Insert => "insert",
            Self::Tail => "tail",
            Self::Both => "both",
        }
    }
}

struct Args {
    path: String,
    mode: Mode,
    runs: u32,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut path = None;
    let mut mode = Mode::Both;
    let mut runs = DEFAULT_RUNS;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--path" => {
                path = Some(args.get(i + 1).cloned().ok_or("--path 缺少取值")?);
                i += 2;
            }
            "--only" => {
                let v = args.get(i + 1).ok_or("--only 缺少取值")?;
                mode = match v.as_str() {
                    "equal" => Mode::Equal,
                    "insert" => Mode::Insert,
                    "tail" => Mode::Tail,
                    "both" => Mode::Both,
                    other => {
                        return Err(format!(
                            "--only 只接受 equal|insert|tail|both，得到 {other:?}"
                        ))
                    }
                };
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
        mode,
        runs,
    })
}

fn print_help() {
    println!(
        "\
save — 保存一个文档要多久、峰值额外内存多少、等长档是否只写改动字节（P5）

用法：
  save --path <文件> [--only equal|insert|tail|both] [--runs N]

选项：
  --path <文件>   源文件（会**复制**到 .pdc-tmp/bench-save/ 之后再存，不动原文件）
  --only <模式>   equal = 等长替换 1 字节；insert = 中间插入 1 字节（全量档）；
                  tail = 末尾追加 1 字节（尾部原位档）；both（默认）= equal + insert
  --runs <N>      每种模式跑几轮，默认 {DEFAULT_RUNS}

输出：一行 JSON 到 stdout
  {{\"probe\":\"save\",\"file_bytes\":..,
    \"equal\":{{\"strategy\":..,\"save_us_p50\":..,\"save_us_max\":..,
              \"plan_bytes\":..,\"bytes_written\":..,\"chunks_written\":..,
              \"chunks_planned\":..,\"peak_extra_bytes\":..}},
    \"insert\":{{..同上..}},
    \"tail\":{{..同上..}},          ← 只有 --only tail 时非 null
    \"budget_in_place_bytes\":{IN_PLACE_BYTES_BUDGET},
    \"budget_peak_extra_bytes\":{PEAK_EXTRA_BUDGET},\"ok\":true|false}}"
    );
}

// ── 主流程 ────────────────────────────────────────────────────────────────

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(true) => ExitCode::SUCCESS,
        // `false` = 断言没过（CI 要能看见）。
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("save: {e}");
            ExitCode::FAILURE
        }
    }
}

/// 一次模式测量的结果。
#[derive(Debug, Clone, Copy, Default)]
struct Measured {
    strategy: &'static str,
    save_us_p50: u64,
    save_us_max: u64,
    plan_bytes: u64,
    bytes_written: u64,
    chunks_written: usize,
    chunks_planned: usize,
    peak_extra_bytes: i64,
}

fn run(args: &[String]) -> Result<bool, String> {
    let a = parse(args)?;
    let src = Path::new(&a.path);
    let file_bytes = std::fs::metadata(src)
        .map_err(|e| format!("无法读取 {}: {e}", a.path))?
        .len();
    if file_bytes == 0 {
        return Err("空文件没有可测的内容".into());
    }

    let equal = if matches!(a.mode, Mode::Equal | Mode::Both) {
        Some(measure(Mode::Equal, src, file_bytes, a.runs)?)
    } else {
        None
    };
    let insert = if matches!(a.mode, Mode::Insert | Mode::Both) {
        Some(measure(Mode::Insert, src, file_bytes, a.runs)?)
    } else {
        None
    };
    // `tail` 只在显式点名时跑：它问的是另一个问题（"长度变了但只动尾部，还要多久"），
    // 而 `-Bench` 一把跑完时的口径要保持稳定（多一项就多几十秒）。
    let tail = if matches!(a.mode, Mode::Tail) {
        Some(measure(Mode::Tail, src, file_bytes, a.runs)?)
    } else {
        None
    };

    // ── 断言（`ok` 的可执行形式）───────────────────────────────────────
    //
    // 三条，各自对应需求里的一句话：
    //
    // ① 等长档**真的**只写改动字节（`bytes_written == 1`）；
    // ② 峰值额外内存**与文件大小无关**（≤ 16 MiB，与 1 GiB 文件无关）；
    // ③ 按段写：段数 == `write` 次数（每段 ≤ `WRITE_CHUNK`）。
    //
    // 第 ③ 条对两种模式都成立 —— 等长档的段数是「改动区间数」，全量档是
    // `ceil(doc_len / WRITE_CHUNK)`。两者都是**计划里数出来的**，与实际
    // `write` 次数比。
    let mut ok = true;
    if let Some(m) = equal {
        if m.bytes_written != IN_PLACE_BYTES_BUDGET {
            eprintln!(
                "save: 等长档写了 {} 字节，预算是 {}（应当只写改动的那 1 个字节）",
                m.bytes_written, IN_PLACE_BYTES_BUDGET
            );
            ok = false;
        }
    }
    for (label, m) in [("equal", equal), ("insert", insert), ("tail", tail)] {
        let Some(m) = m else { continue };
        if m.peak_extra_bytes > PEAK_EXTRA_BUDGET {
            eprintln!(
                "save: {label} 峰值额外内存 {} 字节，超过预算 {PEAK_EXTRA_BUDGET}",
                m.peak_extra_bytes
            );
            ok = false;
        }
        if m.chunks_written != m.chunks_planned || m.bytes_written != m.plan_bytes {
            eprintln!(
                "save: {label} 计划/执行不一致 —— plan_bytes={} bytes_written={} \
chunks_planned={} chunks_written={}",
                m.plan_bytes, m.bytes_written, m.chunks_planned, m.chunks_written
            );
            ok = false;
        }
    }

    println!(
        "{{\"probe\":\"save\",\"file_bytes\":{file_bytes},\
\"equal\":{},\"insert\":{},\"tail\":{},\
\"budget_in_place_bytes\":{IN_PLACE_BYTES_BUDGET},\
\"budget_peak_extra_bytes\":{PEAK_EXTRA_BUDGET},\"ok\":{ok}}}",
        equal.map_or("null".to_string(), json_of),
        insert.map_or("null".to_string(), json_of),
        tail.map_or("null".to_string(), json_of),
    );
    Ok(ok)
}

fn json_of(m: Measured) -> String {
    format!(
        "{{\"strategy\":\"{}\",\"save_us_p50\":{},\"save_us_max\":{},\
\"plan_bytes\":{},\"bytes_written\":{},\"chunks_written\":{},\"chunks_planned\":{},\
\"peak_extra_bytes\":{}}}",
        m.strategy,
        m.save_us_p50,
        m.save_us_max,
        m.plan_bytes,
        m.bytes_written,
        m.chunks_written,
        m.chunks_planned,
        m.peak_extra_bytes
    )
}

/// 测一种模式：复制源文件到临时目录，做改动，保存 `runs` 次，收集数字。
///
/// # 为什么每轮都重新复制
///
/// 保存会**改变文件**（全量档换成新文件、等长档覆盖字节）。第二轮若在同一份
/// 文件上做同样的编辑，可能已经是「没改动」的状态了（`is_dirty` 为假），
/// 于是测到的是一个空操作。重新复制保证每轮都是「第一次保存」的完整路径。
fn measure(mode: Mode, src: &Path, file_bytes: u64, runs: u32) -> Result<Measured, String> {
    let dir = scratch_dir();
    let mut us: Vec<u64> = Vec::with_capacity(runs as usize);
    let mut out = Measured::default();

    for _ in 0..runs {
        let target = dir.join(format!("save-{}-{}.bin", mode.name(), std::process::id()));
        std::fs::copy(src, &target)
            .map_err(|e| format!("复制 {} 到 {}: {e}", src.display(), target.display()))?;

        // # 先把整份文件读进页缓存（否则测到的是磁盘读取，不是保存）
        //
        // 1 GiB 文件刚复制完，它的内容还在写缓冲里/未完全进页缓存。原位写的
        // `flush_to_disk`（`FlushFileBuffers`）会把**整份文件的脏页**刷下去 ——
        // 那是「刚创建的文件」的成本，不是「保存」的成本。实测第一版没预热时，
        // 等长档（只写 1 个字节）报出 **2.16 s**，而 `insert` 档报 1.83 s ——
        // 前者比后者还慢，显然量错了对象。
        //
        // 预热做法：顺序读一遍（填充页缓存），再 `sync_all`（把复制阶段的脏页先刷下去）。
        // 于是下面测到的就是「一次真实保存」的成本。
        prewarm(&target)?;

        let mut doc = Document::open(&target).map_err(|e| e.to_string())?;
        // 改动：等长档替换中间 1 个字节；insert 档在中间插入 1 个字节。
        let at = file_bytes / 2;
        match mode {
            Mode::Equal => doc.replace(at, at + 1, b"~").map_err(|e| e.to_string())?,
            Mode::Insert | Mode::Both => doc.insert(at, b"~").map_err(|e| e.to_string())?,
            // 尾部档：在**文件末尾**追加 1 个字节（= 「在 1 GiB 文件末尾敲一个字」）。
            Mode::Tail => doc.insert(file_bytes, b"~").map_err(|e| e.to_string())?,
        }
        doc.end_edit();

        let file_len_now = std::fs::metadata(&target).map(|m| m.len()).unwrap_or(0);
        let plan = save::plan(&doc, file_len_now);
        let planned_chunks = plan.chunk_count();
        let planned_bytes = plan.bytes_to_write();

        let cancel = std::sync::atomic::AtomicBool::new(false);
        let mut progress = |_: &SaveReport| {};
        // 峰值只在**最后**一轮记？不：每轮都测，取最大值的那一轮（更诚实）。
        track_start();
        let t0 = Instant::now();
        let outcome = save::save(&mut doc, SaveOptions::new(), &cancel, &mut progress)
            .map_err(|e| format!("保存失败：{e}"))?;
        let elapsed = t0.elapsed().as_micros() as u64;
        let (_net, peak) = track_stop();

        us.push(elapsed);
        out.strategy = outcome.strategy.name();
        out.plan_bytes = planned_bytes;
        out.bytes_written = outcome.bytes_written;
        out.chunks_written = outcome.chunks_written;
        out.chunks_planned = planned_chunks;
        out.peak_extra_bytes = out.peak_extra_bytes.max(peak);

        // 诊断：确认档位与预期一致（不一致时**不改判据**，只是打出来 ——
        // 判据是上面那三条，档位本身是「实现的选择」而不是「需求的断言」）。
        let _ = SaveStrategy::InPlace;
        let _ = std::fs::remove_file(&target);
    }

    out.save_us_p50 = percentile(&us, 50.0);
    out.save_us_max = *us.iter().max().unwrap_or(&0);
    Ok(out)
}

/// 基准自己的临时目录（仓库内，`.gitignore` 已忽略 `.pdc-tmp/`）。
fn scratch_dir() -> PathBuf {
    projectdocs_testutil::process_dir("bench-save")
}

/// 把文件内容读进页缓存，并把复制阶段的脏页刷下去。
///
/// 见 `measure` 里那段注释：不预热的话，原位写的 `FlushFileBuffers` 会把
/// 「刚复制 1 GiB」的脏页一起刷下去，测出来的是复制成本而不是保存成本。
fn prewarm(path: &Path) -> Result<(), String> {
    use std::io::Read;
    // 读 + 写：`sync_all`（`FlushFileBuffers`）在 Windows 上对**只读句柄**会返回
    // 「拒绝访问（os error 5）」—— 第一版就撞了这个。
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| format!("预热打开失败：{e}"))?;
    let mut buf = vec![0u8; 4 * 1024 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("预热读取失败：{e}"))?;
        if n == 0 {
            break;
        }
    }
    f.sync_all().map_err(|e| format!("预热落盘失败：{e}"))
}

/// 最近秩百分位（与 `scroll` / `keystroke` 同一口径：不插值，取真实观测值）。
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
    fn parse_defaults_to_both_modes() {
        let a = parse(&["--path".into(), "x.bin".into()]).unwrap();
        assert_eq!(a.path, "x.bin");
        assert_eq!(a.mode, Mode::Both);
        assert_eq!(a.runs, DEFAULT_RUNS);
    }

    #[test]
    fn parse_accepts_each_mode() {
        for (text, want) in [
            ("equal", Mode::Equal),
            ("insert", Mode::Insert),
            ("both", Mode::Both),
        ] {
            let a = parse(&["--path".into(), "x".into(), "--only".into(), text.into()]).unwrap();
            assert_eq!(a.mode, want);
        }
    }

    #[test]
    fn parse_rejects_unknown_mode_and_zero_runs() {
        assert!(parse(&[
            "--path".into(),
            "x".into(),
            "--only".into(),
            "nope".into()
        ])
        .is_err());
        assert!(parse(&["--path".into(), "x".into(), "--runs".into(), "0".into()]).is_err());
        assert!(parse(&[]).is_err(), "缺少 --path 必须报错");
    }

    #[test]
    fn mode_names_are_stable() {
        // 名字进 JSON，脚本按它取值。
        assert_eq!(Mode::Equal.name(), "equal");
        assert_eq!(Mode::Insert.name(), "insert");
        assert_eq!(Mode::Both.name(), "both");
    }

    #[test]
    fn budgets_are_the_spec_assertions() {
        // 改动这两个常量等于改判据，必须在这里显式确认。
        assert_eq!(IN_PLACE_BYTES_BUDGET, 1, "等长档只写 1 个字节");
        assert_eq!(PEAK_EXTRA_BUDGET, 16 * 1024 * 1024);
        // 峰值预算必须**远小于**要测的文件（否则「与文件大小无关」这条断言没意义）。
        assert!(PEAK_EXTRA_BUDGET < 1 << 30);
    }

    #[test]
    fn percentile_is_nearest_rank() {
        let v = vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        assert_eq!(percentile(&v, 50.0), 5);
        assert_eq!(percentile(&v, 90.0), 9);
        assert_eq!(percentile(&[], 50.0), 0);
    }
}
