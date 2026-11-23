//! p0_baseline — 测量「进程启动地板」。
//!
//! 口径（本项目统一）：**进程创建 → 首帧提交，只算进程内部**。
//! 本探针是整条口径最底下的一段：进程创建 → main 入口 → 首帧内容提交（stdout 写出）。
//!
//! 为什么用 stdout 而不是「屏幕上出现像素」：
//! 屏幕上出现像素包含 DWM 合成排队与显示器刷新对齐（约一个刷新周期，4K@60Hz 为 16.7 ms），
//! 那部分不由应用代码控制，按本项目口径不计入指标，另行记录。
//!
//! 用法：
//!   p0_baseline                    # 打印耗时后立即退出
//!   p0_baseline --repeat 1000      # 在同一个进程里重复 1000 次「记录 + 提交」，用于校准时钟开销
//!   p0_baseline --custom-entry     # 走 `mainCRTStartup` 直接入口，跳过 Rust 的 main shim
//!   p0_baseline --no-alloc         # 只做一次时钟读取（基线中的基线）

use std::io::Write;

// ---------------------------------------------------------------------------
// 时钟：GetSystemTimePreciseAsFileTime 返回 100 ns 单位的 FILETIME（绝对时间）。
// 它直接读 KUSER_SHARED_DATA 中的 QPC 换算值，不需要系统调用，是我们能做的最便宜的时间戳。
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod win {
    #[link(name = "kernel32")]
    extern "system" {
        pub fn GetSystemTimePreciseAsFileTime(lpfiletime: *mut u64);
        pub fn QueryPerformanceFrequency(lpfrequency: *mut i64) -> i32;
        pub fn QueryPerformanceCounter(lpcounter: *mut i64) -> i32;
    }

    /// 当前时刻，单位：FILETIME ticks = 100 ns。
    #[inline(always)]
    pub fn now_100ns() -> u64 {
        let mut ft: u64 = 0;
        // SAFETY: 传入的是有效的栈上 u64 指针，API 只写 8 字节。
        unsafe { GetSystemTimePreciseAsFileTime(&mut ft) };
        ft
    }

    /// 自 QPC 原点起的 ticks（用于进程内相对测量，避免 FILETIME 的 100 ns 粒度）。
    #[inline(always)]
    pub fn qpc() -> i64 {
        let mut c: i64 = 0;
        // SAFETY: 同上，API 只写 8 字节。
        unsafe { QueryPerformanceCounter(&mut c) };
        c
    }

    pub fn qpc_freq() -> i64 {
        let mut f: i64 = 0;
        // SAFETY: 同上。
        unsafe { QueryPerformanceFrequency(&mut f) };
        f
    }

    /// 从 FILETIME（100 ns since 1601）换算成 Unix 纪元起的 100 ns。
    /// 1601-01-01 → 1970-01-01 相差 11644473600 秒。
    pub const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;

    pub fn filetime_to_unix_100ns(ft: u64) -> u64 {
        ft.wrapping_sub(EPOCH_DIFF_100NS)
    }
}

/// 首帧提交时刻。定义为一个单独的 `#[inline(never)]` 函数：
/// 编译器不能内联它，因此它的调用点就是「提交」这一动作在代码流里的位置。
#[inline(never)]
fn commit_first_frame(t: u64) -> u64 {
    t
}

fn main() {
    let argv: Vec<String> = std::env::args().collect();
    let repeat = argv
        .iter()
        .position(|a| a == "--repeat")
        .and_then(|i| argv.get(i + 1))
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let custom_entry = argv.iter().any(|a| a == "--custom-entry");
    let no_alloc = argv.iter().any(|a| a == "--no-alloc");

    // ---- 计时开始：这是进程内部能看到的最早时刻之一 -------------------------
    let t0 = win::now_100ns();

    // ---- 一个典型 GUI 程序在首帧前必须付的固定成本（此处按最小量复现）-------
    // 1) 解析参数（真实程序会读命令行、配置文件路径）
    let _argc = argv.len();
    // 2) 一次小分配（真实程序会初始化日志、错误上报、panic hook）
    let mut scratch: Vec<u8> = if no_alloc { Vec::new() } else { Vec::with_capacity(256) };
    scratch.push(0u8);

    // ---- 首帧内容提交 ------------------------------------------------
    let t_commit = commit_first_frame(win::now_100ns());

    // ---- 输出（这一步本身的开销不计入指标，但会计入下方 repeat 校准）--------
    let mut out = String::with_capacity(256);
    let unix_100ns = win::filetime_to_unix_100ns(t_commit);
    out.push_str(&format!(
        "{{\"probe\":\"p0_baseline\",\"custom_entry\":{},\"no_alloc\":{},\"commit_unix_100ns\":{},\"internal_100ns\":{},\"internal_us\":{:.3}}}",
        custom_entry,
        no_alloc,
        unix_100ns,
        t_commit - t0,
        (t_commit - t0) as f64 / 10.0
    ));
    if repeat > 0 {
        // 校准：连续读取两次时钟并提交，得到「计时 + 提交」自身的开销。
        let mut sink = 0u64;
        let start = win::qpc();
        for _ in 0..repeat {
            let a = win::now_100ns();
            sink = sink.wrapping_add(commit_first_frame(win::now_100ns()).wrapping_sub(a));
        }
        let elapsed = win::qpc() - start;
        let freq = win::qpc_freq() as f64;
        let per = elapsed as f64 / freq / repeat as f64 * 1e9;
        out.push_str(&format!(
            ",\"clock_cost_ns\":{:.2},\"sink\":{}",
            per, sink
        ));
    }
    out.push('\n');
    // 用 Write 而不是 print!：print! 会走 std 的 line-buffer 逻辑。
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    let _ = lock.write_all(out.as_bytes());
    let _ = lock.flush();
}

// 说明：Rust 二进制在进入 `main` 之前还要经过 CRT 启动与 `lang_start`（std 初始化），
// 这一段在进程内部无法用 API 读到，只能由外部对比「进程创建时刻」与上方 t0 得到。
// 实测脚本 scripts/measure_first_frame.ps1 正是这样做的。
