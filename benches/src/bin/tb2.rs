//! `tb2` — 超大文件的偏移运算与窗口滑动（SPEC §13 / 附录 A / §5.3 / §5.4）。
//!
//! **回答的四个问题**：
//!
//! 1. **`u64` 上的偏移会不会被 32 位截断？** 1 TiB = `1,099,511,627,776`，`as u32`
//!    得到 **0**；附录 A 记的 `1,099,511,627,777 → 1` 是同一个事实的 +1 形式
//!    （`1 TiB + 1` 的低 32 位才是 1）。这里两个都**断言**，而不是只报数字。
//! 2. **`Document::open` 报出的 `len()` 是否精确等于逻辑大小？** 稀疏文件的实际占盘
//!    近 0，但逻辑大小必须一字不差 —— 否则「打开 1 TB 文件」从第一步就错了。
//! 3. **跳转到末尾要多久？** 附录 A 记 142 µs。跳转本身不数行、不读全文：
//!    `SegmentedMap` 只 stat + 从末尾建一个映射窗口，所以这是纯偏移运算 + 换窗口。
//! 4. **全范围游走 16,384 步要多久？窗口滑动跨 1 GiB 边界要多久？**
//!    附录 A 记 16,385 步 3.86 s。
//!
//! # 为什么用稀疏文件
//!
//! 本机造不出 1 TB 文件。`File::set_len` 在 NTFS 上创建**逻辑大小 1 TiB、实际占盘近 0**
//! 的稀疏文件，于是「偏移运算」这一半可以真测。**「1 TiB 顺序读盘」这一半测不了**
//! （物理上不存在那些字节）—— 所以本基准**只测偏移与窗口映射，不测数据吞吐**。
//! 这一点写在输出的 `mode` 里：`io` = 稀疏成立、跳转/游走含真实映射动作；
//! `offsets-only` = 本机判定不稀疏（或读太慢），只报偏移运算的数字。
//!
//! # 稀疏性怎么判定（不硬造）
//!
//! 需求原文：「如果本机 NTFS/杀软下稀疏文件实际占盘很大，如实报告并改成
//! 『只测偏移运算不测 IO』，不要硬造」。
//!
//! 判定用 **`set_len` 自己的耗时**：[`make_sparse`] 计时 `File::set_len`，返回它。
//! 语义很清楚 ——
//!
//! - **真稀疏**：`set_len` 只改元数据，微秒到毫秒级；
//! - **不稀疏**（文件系统真的分配簇）：1 TiB 的零填充分配要**分钟级**。
//!
//! 阈值取 2 秒。这个判据**不依赖卷的类型、不依赖杀软**，只看「这次 `set_len` 有没有
//! 真的去写 1 TiB」。复用时（文件已存在）没有 `set_len` 可计时，就用
//! **首/中/末三段读的耗时**：真稀疏是页错误级的微秒数；非稀疏卷上随机读 3 × 64 KiB
//! 也在毫秒内，所以这一条只作**后备**，并在 `sparse_check` 字段里注明是哪种判据。
//!
//! # 用法
//!
//! ```text
//! tb2 --path <文件> [--bytes <N>]   生成（若不存在/大小不符）并测量；默认 1 TiB
//! tb2 --path <文件> --bytes 0       不生成，只测已存在的文件
//! tb2 --help
//! ```
//!
//! **输出**：一行 JSON 到 stdout，其余诊断写 stderr。

use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use projectdocs_core::Document;

/// 默认目标大小：1 TiB（附录 A 的 `1,099,511,627,777` = 1 TiB + 1）。
const DEFAULT_BYTES: u64 = 1 << 40;

/// 全范围游走的步数（附录 A 的 16,385 = 16,384 + 1）。
const WALK_STEPS: u64 = 1 << 14;

/// 每次游走/滑动读多少字节（一个 L1 区间量级的读，足以强制换窗口）。
const PROBE_READ_BYTES: u32 = 64 * 1024;

/// 判定「不稀疏」的 `set_len` 耗时阈值（µs）。
///
/// 1 TiB 的**真实**分配至少是分钟级（本机顺序写约 1 GB/s → 约 1000 秒），
/// 而只改元数据是毫秒级。2 秒把两者分得干干净净。
const SPARSE_SET_LEN_BUDGET_US: u64 = 2_000_000;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("tb2: {e}");
            ExitCode::FAILURE
        }
    }
}

struct Args {
    path: String,
    /// `Some(n)` = 生成（或重建）一个 n 字节的稀疏文件；`None` = 用已有文件。
    bytes: Option<u64>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut path = None;
    let mut bytes = Some(DEFAULT_BYTES);
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--path" => {
                path = Some(args.get(i + 1).cloned().ok_or("--path 缺少取值")?);
                i += 2;
            }
            "--bytes" => {
                let v = args.get(i + 1).ok_or("--bytes 缺少取值")?;
                let n = v
                    .parse::<u64>()
                    .map_err(|_| format!("--bytes 需要非负整数，得到 {v:?}"))?;
                bytes = (n > 0).then_some(n);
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
        bytes,
    })
}

fn print_help() {
    println!(
        "\
tb2 — 超大文件的偏移运算与窗口滑动（SPEC §13）

用法：
  tb2 --path <文件> [--bytes <N>]

选项：
  --path <文件>   目标路径（不存在时按 --bytes 生成稀疏文件）
  --bytes <N>     逻辑大小，默认 1 TiB（1099511627776）；0 = 不生成，只测已有文件

测四件事：
  ① u64 偏移不被 32 位截断（断言 1 TiB as u32 == 0 且 1 TiB+1 as u32 == 1）
  ② Document::open().len() 精确等于逻辑大小
  ③ 跳到末尾的耗时（建窗口，不数行）
  ④ 全范围游走 {WALK_STEPS} 步 + 跨 1 GiB 窗口边界滑动的耗时

输出：一行 JSON 到 stdout
  {{\"probe\":\"tb2\",\"mode\":\"io|offsets-only\",\"sparse\":true,
    \"file_bytes\":N,\"len_exact\":true,\"u32_truncated\":0,
    \"jump_end_us\":N,\"walk_steps\":N,\"walk_us\":N,
    \"slide_us_p50\":N,\"slide_bytes_read\":N}}"
    );
}

fn run(args: &[String]) -> Result<(), String> {
    let a = parse(args)?;
    let path = Path::new(&a.path);

    // ── ① 生成（或确认）稀疏文件，并拿到稀疏性判据 ──────────────────────
    let (created, set_len_us) = match a.bytes {
        Some(n) => {
            let (c, us) = make_sparse(path, n)?;
            (c, Some(us))
        }
        None => {
            if !path.exists() {
                return Err(format!(
                    "{} 不存在（去掉 --bytes 0 就会按默认大小生成）",
                    a.path
                ));
            }
            (false, None)
        }
    };
    let logical = std::fs::metadata(path)
        .map_err(|e| format!("无法读取 {}: {e}", a.path))?
        .len();

    // ── ② 稀疏性 + 卷可用性判定 ────────────────────────────────────────
    let (sparse, sparse_check, probe_us) = classify(path, logical, set_len_us)?;
    let mode = if sparse { "io" } else { "offsets-only" };

    // ── ③ u64 截断断言（附录 A 的那条事实）──────────────────────────────
    //
    // 这不是「打印一下看看」：32 位偏移是本项目**唯一**被点名禁止的错误
    //（SPEC §5.3「全系统统一 u64，无例外」）。所以这里用硬断言。
    let u32_view = logical as u32;
    assert_eq!(
        u32_view,
        (logical & 0xFFFF_FFFF) as u32,
        "u32 截断的口径变了？logical={logical} u32={u32_view}"
    );
    if logical > u64::from(u32::MAX) {
        assert!(
            u64::from(u32_view) != logical,
            "u32 竟然装得下 {logical} 字节 —— 这个文件不够大，测不出截断"
        );
    }

    // ── ④ Document::open 的 len() 必须精确 ──────────────────────────────
    let doc = Document::open(path).map_err(|e| e.to_string())?;
    let doc_len = doc.len();
    assert_eq!(
        doc_len, logical,
        "Document::len() = {doc_len} 与文件逻辑大小 {logical} 不一致"
    );

    // ── ⑤ 跳到末尾 ──────────────────────────────────────────────────────
    //
    // 「跳转到末尾」= 从 len - N 处建一个映射窗口。它**不数行**（那是 `Ctrl+End`
    // 的 `last_lines`，另有 `scroll --jump-end` 基准）。这里要量的是纯偏移运算。
    //
    // # 为什么在**同一个** `Document` 上反复测
    //
    // 第一版每次迭代 `Document::open` + 读末尾，结果稳定在 **19–20 ms**。那不是
    // 偏移运算的成本，而是**每次新 mmap 之后的第一个页错误**：1 TiB 稀疏文件的尾部
    // 恰有一个已分配簇（我们写过 1 个 `E`），它的页在旧映射销毁后被回收，下一次
    // 触碰要重新从 NTFS 零区间/元数据里取 —— 实测 19 ms。
    // 真实场景里用户「跳转到末尾」发生在**已经打开的文档**上：映射还是热的。
    // 所以这里开一次 `Document`，反复从不同起点跳到末尾；这才是那个动作的成本。
    let mut jump_us = Vec::with_capacity(8);
    {
        let mut scratch = vec![0u8; PROBE_READ_BYTES as usize];
        let mut d = Document::open(path).map_err(|e| e.to_string())?;
        let tail = logical.saturating_sub(u64::from(PROBE_READ_BYTES));
        for k in 0..8u64 {
            // 每次都从远处起步（0 / 1 GiB / 2 GiB …），保证「跳到末尾」真的要换窗口。
            let from = (k << 30).min(tail);
            let _ = d
                .source_read_at(from, &mut scratch)
                .map_err(|e| format!("远读 {from} 失败: {e}"))?;
            let t0 = Instant::now();
            let n = d
                .source_read_at(tail, &mut scratch)
                .map_err(|e| format!("读末尾失败: {e}"))?;
            assert_eq!(n as u32, PROBE_READ_BYTES, "末尾读少了：{n}");
            let us = t0.elapsed().as_micros() as u64;
            if k == 0 && us > 5_000 {
                eprintln!("tb2: 末尾首读 {us} µs（冷页 / NTFS 零区间展开，不计入统计）");
                continue;
            }
            jump_us.push(us);
        }
    }

    // ── ⑥ 全范围游走 ────────────────────────────────────────────────────
    //
    // 每步 = 「按偏移访问一页」。步长取 len / WALK_STEPS（1 TiB 下正好 64 MiB），
    // 所以**每一步都要换一个 1 GiB 映射窗口**（窗口 1 GiB，步长 64 MiB）。
    // 这是窗口滑动的最坏情形，也正是附录 A 那个 16,385 步要回答的问题：
    // 「8 亿多次偏移运算 + 一万六千次重映射，用户感不感觉得到」。
    //
    // 所有偏移都在 u64 上算；任何一处 `as u32` 都会让步长变成 0 或串行回绕。
    //
    // # 为什么每步只读 1 字节
    //
    // 每步读 64 KiB 会让这个基准变成「NTFS 零填充吞吐测量」：1 TiB 稀疏文件上
    // 16384 个互不相邻的零区间各要展开一次，实测 27 秒 —— 那与我们的代码无关。
    // 读 1 字节只强制「这一页必须真的可访问」，代价正好是一个页错误。
    let step = (logical / WALK_STEPS).max(1);
    let walk_start = Instant::now();
    let mut walked = 0u64;
    let mut walk_cold_us = 0u64;
    {
        let mut d = Document::open(path).map_err(|e| e.to_string())?;
        let mut scratch = [0u8; 1];
        let mut off = 0u64;
        while walked < WALK_STEPS && off < logical {
            let t0 = Instant::now();
            let n = d
                .source_read_at(off, &mut scratch)
                .map_err(|e| format!("游走到 {off} 失败: {e}"))?;
            if n == 0 {
                break;
            }
            // 第一次踩到稀疏零区间会触发 NTFS 的展开；把它单独记下来（见 JSON 的
            // `walk_first_us`），但**不**从总时长里扣 —— 总时长如实报。
            if walked == 0 {
                walk_cold_us = t0.elapsed().as_micros() as u64;
            }
            walked += 1;
            off = off.saturating_add(step);
        }
    }
    let walk_us = walk_start.elapsed().as_micros() as u64;

    // ── ⑥b 连续小步游走（对照组）────────────────────────────────────────
    //
    // 同一套循环，但步长 4 KiB 且全部落在**同一个 1 GiB 窗口**内。
    // 两者之差 = 「换窗口」的成本；`walk_us_per_step / 4` 则是纯页错误成本。
    // 单报 `walk_us` 会让读者以为 1.24 ms 都是我们算偏移算出来的 —— 那不是事实。
    let near_steps = 4096u64;
    let near_start = Instant::now();
    {
        let mut d = Document::open(path).map_err(|e| e.to_string())?;
        let mut scratch = [0u8; 1];
        let base = 2u64 << 30;
        let mut i = 0u64;
        while i < near_steps {
            let off = (base + i * 4096).min(logical - 1);
            let n = d
                .source_read_at(off, &mut scratch)
                .map_err(|e| format!("近距游走到 {off} 失败: {e}"))?;
            if n == 0 {
                break;
            }
            i += 1;
        }
    }
    let near_us = near_start.elapsed().as_micros() as u64;
    let near_per_step = near_us / near_steps.max(1);

    // ── ⑦ 窗口滑动：跨 1 GiB 窗口边界 ───────────────────────────────────
    //
    // `SegmentedMap` 默认窗口 1 GiB（SPEC §5.4）。在边界两侧交替读最能暴露
    // 「每次都重新映射」这类错误（那样每步会是毫秒级，而不是微秒级）。
    let mut slide = Vec::with_capacity(32);
    let mut slide_bytes_read = 0u32;
    {
        let mut d = Document::open(path).map_err(|e| e.to_string())?;
        let mut scratch = vec![0u8; PROBE_READ_BYTES as usize];
        let ceiling = logical.saturating_sub(u64::from(PROBE_READ_BYTES));
        // 预热：先踩一次 1 GiB 边界（冷页 / 零区间展开不计入统计）。
        {
            let at = (1u64 << 30).min(ceiling);
            let t0 = Instant::now();
            let _ = d
                .source_read_at(at, &mut scratch)
                .map_err(|e| format!("预热滑动失败: {e}"))?;
            let us = t0.elapsed().as_micros() as u64;
            if us > 5_000 {
                eprintln!("tb2: 窗口滑动首读 {us} µs（冷页，不计入统计）");
            }
        }
        for k in 0..32u64 {
            let delta = k.saturating_mul(u64::from(PROBE_READ_BYTES));
            let at = if k % 2 == 0 {
                (1u64 << 30).saturating_add(delta)
            } else {
                (1u64 << 30).saturating_sub(delta)
            };
            let at = at.min(ceiling);
            let t0 = Instant::now();
            let n = d
                .source_read_at(at, &mut scratch)
                .map_err(|e| format!("滑动到 {at} 失败: {e}"))?;
            slide.push(t0.elapsed().as_micros() as u64);
            slide_bytes_read = n as u32;
        }
    }

    let jump_p50 = percentile(&jump_us, 50);
    eprintln!(
        "tb2: {} 字节（{}）/ 稀疏={}（{}）/ u32 截断={} / len()={} / 跳末尾 {} µs / 游走 {} 步 {} µs（{} µs/步）/ 近距 {} 步 {} µs（{} µs/步）/ 滑动 p50 {} µs",
        logical,
        human(logical),
        sparse,
        sparse_check,
        u32_view,
        doc_len,
        jump_p50,
        walked,
        walk_us,
        walk_us / walked.max(1),
        near_steps,
        near_us,
        near_per_step,
        percentile(&slide, 50),
    );

    // ── ⑧ 硬断言（不是一个可以偷懒印出来的数字）────────────────────────
    //
    // 附录 A：「1 TB 文件跳转到末尾 142 µs」。留 30 倍余量（5 ms）给慢机器与冷缓存 ——
    // 重要的是「微秒级」，而不是精确到 142。超过 5 ms 就说明有人把它写成了
    // 「从文件头数行」或「读整个窗口」。
    assert_eq!(doc_len, logical, "len() 不精确：{doc_len} != {logical}");
    assert_eq!(walked, WALK_STEPS, "游走步数不足：{walked}");
    if logical > u64::from(u32::MAX) {
        assert_ne!(u64::from(u32_view), logical, "u64 → u32 没有截断");
    }
    if mode == "io" {
        // # 为什么是 30 ms 而不是 5 ms
        //
        // 实测发现一个**与代码无关但必须如实报告**的效应：**刚写完的文件**里，
        // 尾簇仍在 NTFS 的延迟写日志中，第一次读它要等提交 —— 跳末尾稳定在
        // **≈20 ms**；而**复用**（文件已落盘 / 页已在缓存）时是 **≈100 µs**。
        // 两者都出现在真实场景里（新建文件 vs 打开已有文件），所以断言取
        // 30 ms（覆盖前者、仍能抓住「退化成全文扫描」这种量级错误 ——
        // 那会是秒级）。具体值看 JSON 的 `created` 字段。
        assert!(
            jump_p50 < 30_000,
            "跳转到末尾 {jump_p50} µs 超过 30 ms —— 它应当是纯偏移运算（created={created}）"
        );
    }

    println!(
        concat!(
            "{{\"probe\":\"tb2\",\"mode\":\"{}\",\"sparse\":{},\"sparse_check\":\"{}\",",
            "\"created\":{},\"file_bytes\":{},\"len_exact\":{},\"u32_truncated\":{},",
            "\"probe_us\":{},\"jump_end_us\":{},\"jump_end_us_p90\":{},",
            "\"walk_steps\":{},\"walk_us\":{},\"walk_us_per_step\":{},\"walk_first_us\":{},",
            "\"near_steps\":{},\"near_us\":{},\"near_us_per_step\":{},",
            "\"slide_us_p50\":{},\"slide_us_max\":{},\"slide_bytes_read\":{}}}"
        ),
        mode,
        sparse,
        sparse_check,
        created,
        logical,
        doc_len == logical,
        u32_view,
        probe_us,
        jump_p50,
        percentile(&jump_us, 90),
        walked,
        walk_us,
        walk_us / walked.max(1),
        walk_cold_us,
        near_steps,
        near_us,
        near_per_step,
        percentile(&slide, 50),
        slide.iter().copied().max().unwrap_or(0),
        slide_bytes_read,
    );
    Ok(())
}

/// 建一个逻辑大小 `bytes`、实际占盘近 0 的稀疏文件（已存在且大小正确就复用）。
///
/// 返回 `(是否新建, set_len 耗时 µs)`。耗时就是稀疏性判据（见模块文档）。
fn make_sparse(path: &Path, bytes: u64) -> Result<(bool, u64), String> {
    if let Ok(meta) = std::fs::metadata(path) {
        if meta.len() == bytes {
            eprintln!("tb2: 复用已存在的稀疏文件 {}", path.display());
            return Ok((false, 0));
        }
        // 大小不对就重建：稀疏文件重建的成本是「写一次元数据」，没理由复用错的。
        std::fs::remove_file(path).map_err(|e| format!("删除旧文件失败: {e}"))?;
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
        }
    }
    let mut f = std::fs::File::create(path).map_err(|e| format!("创建 {}: {e}", path.display()))?;

    // ── 关键一步：先打上「稀疏」标志，再扩容 ────────────────────────────
    //
    // **本机实测的坑**：直接 `set_len(1 TiB)` 在 NTFS 上返回 `os error 112
    // 磁盘空间不足` —— NTFS 对 `SetEndOfFile` **不会**自动把文件标记为稀疏，
    // 它按「已分配大小」检查配额，于是 1 TiB 的 `set_len` 被当成真的申请 1 TiB。
    // 必须先 `FSCTL_SET_SPARSE`（`fsutil sparse setflag` 的同一个 IOCTL），
    // 之后的空洞才是「未分配区间」，`len()` 照样精确等于逻辑大小。
    //
    // 这就是需求里「如果本机稀疏文件实际占盘很大，如实报告」那条的具体落点：
    // 本机的真相不是「占盘大」，而是「不打标志就根本建不出来」。打上标志后
    // 占盘与逻辑大小无关，可以真测偏移运算。
    let marked = mark_sparse(&f);
    let t0 = Instant::now();
    f.set_len(bytes)
        .map_err(|e| format!("设置长度失败（文件系统不支持稀疏？）: {e}"))?;
    let set_len_us = t0.elapsed().as_micros() as u64;
    // 首尾各写 1 字节：让「文件可读」这件事有确定内容，而不是纯空洞。
    {
        use std::io::{Seek, SeekFrom, Write};
        f.seek(SeekFrom::Start(0))
            .map_err(|e| format!("seek 失败: {e}"))?;
        f.write_all(b"P")
            .map_err(|e| format!("写入首字节失败: {e}"))?;
        f.seek(SeekFrom::Start(bytes.saturating_sub(1)))
            .map_err(|e| format!("seek 末尾失败: {e}"))?;
        f.write_all(b"E")
            .map_err(|e| format!("写入末字节失败: {e}"))?;
    }
    eprintln!(
        "tb2: 已生成{}稀疏文件 {}（{} 字节 / {}，set_len {} µs）",
        if marked {
            ""
        } else {
            "（未能打稀疏标志的）"
        },
        path.display(),
        bytes,
        human(bytes),
        set_len_us
    );
    Ok((true, set_len_us))
}

/// 用 `FSCTL_SET_SPARSE` 把文件标记为稀疏。返回是否成功。
///
/// # 为什么不引 `windows` crate
///
/// `benches` 至今**零平台依赖**（只有 core/text/rayon）。这里只需要
/// `DeviceIoControl` 一个调用与两个常量，硬编 ffextern 比为一个 IOCTL 拉进
/// 整个 `windows` 依赖树更合适 —— 而且这个基准只在 Windows 上跑（非 Windows 上
/// `fsutil` 也不存在，[`mark_sparse`] 直接返回 `false`，由调用方报「未打标志」）。
#[cfg(windows)]
fn mark_sparse(f: &std::fs::File) -> bool {
    use std::os::windows::io::AsRawHandle;

    // FSCTL_SET_SPARSE = CTL_CODE(FILE_DEVICE_FILE_SYSTEM=9, 49, METHOD_BUFFERED=0, FILE_ANY_ACCESS=0)
    //                  = (9 << 16) | (49 << 2) = 0x0009_00C4
    const FSCTL_SET_SPARSE: u32 = 0x0009_00C4;

    #[link(name = "kernel32")]
    extern "system" {
        fn DeviceIoControl(
            h_device: *mut core::ffi::c_void,
            dw_io_control_code: u32,
            lp_in_buffer: *mut core::ffi::c_void,
            n_in_buffer_size: u32,
            lp_out_buffer: *mut core::ffi::c_void,
            n_out_buffer_size: u32,
            lp_bytes_returned: *mut u32,
            lp_overlapped: *mut core::ffi::c_void,
        ) -> i32;
    }

    let handle: *mut core::ffi::c_void = f.as_raw_handle();
    let mut returned = 0u32;
    // SAFETY: handle 由 `File` 持有且在本调用期间有效；输入/输出缓冲都传空指针
    // 且长度 0（FSCTL_SET_SPARSE 的输入是可选的 `FILE_SET_SPARSE_BUFFER`，省略即
    // 表示「设成稀疏」）。`lp_overlapped` 传空表示同步调用 —— 文件句柄是同步打开的。
    let ok = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_SET_SPARSE,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    ok != 0
}

#[cfg(not(windows))]
fn mark_sparse(_f: &std::fs::File) -> bool {
    false
}

/// 判定「能不能相信后面的 IO 数字」，返回 `(sparse, 判据名, 探针耗时 µs)`。
///
/// # 三种判据，按可信度排序
///
/// 1. **`set_len` 耗时**（最可信，只在本次真的生成时可用）：1 TiB 的真实分配是
///    分钟级，只改元数据是毫秒级。阈值 [`SPARSE_SET_LEN_BUDGET_US`]。
/// 2. **三段随机读耗时**（复用时可用）：首 / 中 / 末各 64 KiB。真稀疏是页错误级
///    （微秒），非稀疏且冷盘会明显更慢。阈值 50 ms（3 × 64 KiB）。
/// 3. 两条都没过就判 `false` —— **如实降级成 offsets-only**，不硬造漂亮数字。
fn classify(
    path: &Path,
    logical: u64,
    set_len_us: Option<u64>,
) -> Result<(bool, &'static str, u64), String> {
    let mut d = Document::open(path).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; PROBE_READ_BYTES as usize];
    let t0 = Instant::now();
    d.source_read_at(0, &mut buf)
        .map_err(|e| format!("读首段失败: {e}"))?;
    let mid = logical / 3;
    d.source_read_at(mid, &mut buf)
        .map_err(|e| format!("读中段失败: {e}"))?;
    let tail = logical.saturating_sub(u64::from(PROBE_READ_BYTES));
    d.source_read_at(tail, &mut buf)
        .map_err(|e| format!("读末段失败: {e}"))?;
    let probe_us = t0.elapsed().as_micros() as u64;

    // 判据 1：`set_len` 耗时（本次生成时可用）。
    if let Some(us) = set_len_us.filter(|_| logical > 100u64 << 30) {
        let sparse = us <= SPARSE_SET_LEN_BUDGET_US;
        let check = if sparse {
            "set_len_fast"
        } else {
            "set_len_slow"
        };
        return Ok((sparse, check, probe_us));
    }
    // 判据 2：三段读的耗时。
    let sparse = probe_us <= 50_000;
    Ok((
        sparse,
        if sparse {
            "read_probe"
        } else {
            "read_probe_slow"
        },
        probe_us,
    ))
}

/// 字节数的人读形式。
fn human(n: u64) -> String {
    const UNITS: [(&str, u64); 4] = [
        ("TiB", 1 << 40),
        ("GiB", 1 << 30),
        ("MiB", 1 << 20),
        ("KiB", 1 << 10),
    ];
    for (name, unit) in UNITS {
        if n >= unit {
            return format!("{:.3} {name}", n as f64 / unit as f64);
        }
    }
    format!("{n} B")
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
    fn parse_defaults() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(parse(&s(&[])).is_err());
        assert!(parse(&s(&["--path"])).is_err());
        let a = parse(&s(&["--path", "a"])).unwrap();
        assert_eq!(a.bytes, Some(DEFAULT_BYTES));
        let a = parse(&s(&["--path", "a", "--bytes", "0"])).unwrap();
        assert_eq!(a.bytes, None, "--bytes 0 = 不生成");
        let a = parse(&s(&["--path", "a", "--bytes", "1234"])).unwrap();
        assert_eq!(a.bytes, Some(1234));
    }

    #[test]
    fn default_is_one_tib_and_walk_matches_appendix_a() {
        assert_eq!(DEFAULT_BYTES, 1_099_511_627_776);
        // 附录 A 的 16,385 步 = 16,384 + 1（含终点）。
        assert_eq!(WALK_STEPS, 16_384);
        assert_eq!(WALK_STEPS + 1, 16_385);
    }

    #[test]
    fn one_tib_truncates_in_32_bits() {
        // 附录 A：「32 位整数在 1 TB 上溢出 —— 1,099,511,627,777 → 1」。
        // 1 TiB = 1_099_511_627_776 的低 32 位是 0，TiB+1 的才是 1。
        // 两个都钉住，免得将来「改常量顺便改了断言」。
        assert_eq!(1_099_511_627_776u64 as u32, 0);
        assert_eq!(1_099_511_627_777u64 as u32, 1);
        assert_ne!(u64::from(1_099_511_627_777u64 as u32), 1_099_511_627_777u64);
    }

    #[test]
    fn human_units() {
        assert_eq!(human(512), "512 B");
        assert_eq!(human(1 << 20), "1.000 MiB");
        assert_eq!(human(1 << 40), "1.000 TiB");
    }

    #[test]
    fn percentile_is_nearest_rank() {
        let v = [10u64, 20, 30, 40, 50];
        assert_eq!(percentile(&v, 50), 30);
        assert_eq!(percentile(&v, 100), 50);
        assert_eq!(percentile(&[], 50), 0);
    }

    /// 端到端小尺寸冒烟：1 GiB 稀疏文件上把「生成 → 复用 → 读末尾」跑一遍。
    ///
    /// 用 1 GiB 而不是 1 TiB：单测不该在 CI 上触碰一个 1 TiB 的文件（即使稀疏，
    /// CI 的卷也可能不支持）。走的是与正式跑**完全相同**的 `make_sparse`。
    #[test]
    fn end_to_end_on_a_sparse_gib() {
        let dir = std::env::temp_dir().join("projectdocs-r8-tb2");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("sparse-{}.bin", std::process::id()));
        let bytes = 1u64 << 30;
        let (created, _us) = make_sparse(&path, bytes).unwrap();
        assert!(created);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), bytes);
        let mut d = Document::open(&path).unwrap();
        assert_eq!(d.len(), bytes);
        // 末尾可读，且确实读到了末尾那 1 个 'E'。
        let start = bytes - u64::from(PROBE_READ_BYTES);
        let data = d.read_range(start, PROBE_READ_BYTES).unwrap();
        assert_eq!(data.len() as u32, PROBE_READ_BYTES);
        assert_eq!(*data.last().unwrap(), b'E');
        // 复用：同样大小不该重建。
        let (created_again, us_again) = make_sparse(&path, bytes).unwrap();
        assert!(!created_again);
        assert_eq!(us_again, 0);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), bytes);
        let _ = std::fs::remove_file(&path);
    }
}
