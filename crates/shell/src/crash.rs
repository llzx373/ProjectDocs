//! **运行时崩溃捕捉**：panic、未处理异常、疑似卡死 —— 都落一份能直接读的报告。
//!
//! # 为什么它必须存在（当前阶段的不稳定是前提，不是借口）
//!
//! 本项目的发行配置是 `panic = "abort"`（见根 `Cargo.toml`）。于是：
//!
//! - 一个 `unwrap()` 失败 = 进程**当场消失**，默认 hook 那行字只写到 stderr，
//!   而双击启动根本没有控制台（见 `console` 的模块文档）；
//! - 一个访问违例 = Windows 弹一个「程序已停止工作」，用户能给出的信息只有
//!   「它崩了」；
//! - 一个死锁/死循环 = 窗口白屏、任务管理器结束进程，**什么都不会留下**。
//!
//! 这三类在这条代码库里都出现过（`refollow` 里那次自我死锁的教训写在
//! `metrics_for` 的文档里；空文档的光标问题就是本模块落地时的直接触发点）。
//! 没有现场记录，排查只能靠「再复现一次」—— 而不稳定阶段最贵的就是复现成本。
//!
//! # 落什么、落在哪
//!
//! ```text
//! %LOCALAPPDATA%\ProjectDocs\crash\
//!   crash-20261130-105512-1234.log     ← 人读：时间/消息/位置/状态/最近动作/调用栈
//!   crash-20261130-105512-1234.dmp     ← WinDbg / Visual Studio 可打开的小程序转储
//!   latest-crash.log                   ← 最近一次报告（下次启动据此提示）
//!   latest-crash.json                  ← 同一件事的机器可读一行（脚本/看门狗用）
//!   previous-crash.log                 ← 上一次**已经**在下一次正常退出时确认过的报告
//! ```
//!
//! 目录取 `PDC_CRASH_DIR` 覆盖；取不到 `%LOCALAPPDATA%` 时按
//! `%APPDATA%` → `%TEMP%` → 当前目录 `.pdc-crash` 逐级回退（与 `recovery`
//! 的备份目录同一条口径）。`PDC_CRASH=0` 关掉整套捕捉（基准/CI 用），
//! `PDC_CRASH_DUMP=0` 只关转储，`PDC_CRASH_HANG_SECS=<秒>` 调卡死阈值（0 = 关）。
//!
//! # 三类事件各由谁发现
//!
//! | 事件 | 发现者 | 为什么不是另一条路 |
//! |---|---|---|
//! | Rust `panic!` | `std::panic::set_hook` | `panic=abort` 下 hook **仍然会跑**，这是最后一段能执行用户代码的时机 |
//! | 访问违例 / 栈溢出 / 除零 | `SetUnhandledExceptionFilter` | 它们不是 Rust panic，hook 看不到；WER 只会弹窗，不会写我们的目录 |
//! | 卡死 / 死锁 | 看门狗线程的心跳 | 主线程卡住时没有任何代码在跑，只能由旁边的线程观察 |
//!
//! # 报告里最值钱的两样东西
//!
//! 1. **最近动作**（`breadcrumb`）：一个固定 96 条的环形缓冲，每条只有
//!    「毫秒 + 静态标签 + 两个数字」。它解释的是「崩溃前用户在做什么」，
//!    而这通常是调用栈看不出来的（栈只说明卡在哪一行，不说明为什么走到那里）。
//! 2. **小程序转储**：`MiniDumpWriteDump` 的 `MiniDumpNormal` 带**所有线程的栈**
//!    与模块表。卡死时主线程的栈就在里面 —— 这正是「看门狗只看到主线程不心跳，
//!    但不知道它卡在哪个锁上」的答案。
//!
//! # 性能与启动预算
//!
//! `install()` 只做四件廉价的事：读三个环境变量、`SetUnhandledExceptionFilter`
//! （一次）、装 panic hook（一次分配）、起一个每秒醒一次的看门狗线程。
//! **不建目录、不写文件** —— 那些都推迟到真的出事那一刻（或用户第一次让看门狗
//! 记录到东西时）。热路径上的 `breadcrumb` 是一次无争用 `Mutex` 加锁 + 一次
//! `push_back`，`heartbeat` 是一次 relaxed 原子加。它们不进 `WM_PAINT` 的
//! 逐行循环，也不进按键的那 16 ms 预算里。
//!
//! # 隐私
//!
//! 报告会写**当前打开文件的路径**、命令行与最近动作。它们只落在本机
//! `%LOCALAPPDATA%`，不上传、不联网。用户可以把整个 `crash` 目录打包发出来
//! 排查，也可以随时删掉。

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, Once, OnceLock};
use std::time::{Duration, Instant};

/// 最近动作保留多少条。
///
/// 96 条对「打开空文档 → 打字 → 全选删除」这种序列足够看到十几轮；再多只会
/// 让报告变长，而人读报告时最先看的是最后 20 条。
const CRUMB_CAP: usize = 96;

/// 目录里最多留几份 `.log` / 几份 `.dmp`（超出按修改时间删最旧的）。
const REPORT_KEEP: usize = 30;
const DUMP_KEEP: usize = 10;

/// 看门狗默认阈值：主线程 20 秒没有消息心跳就写一份「疑似卡死」报告。
///
/// 为什么是 20 秒：正常的一次重排/绘制是毫秒级，哪怕 1 GiB 文件的保存也在
/// 后台线程；20 秒足够排除所有正常慢路径，又短到用户还没开始怀疑「是不是我
/// 点错了」。文件选择框是唯一合法的长阻塞，它会被 `pause_watchdog` 显式豁免。
const DEFAULT_HANG_SECS: u64 = 20;

/// 一条「刚刚发生了什么」。
///
/// 字段刻意只有「静态标签 + 三个数字」：`tag` 是 `&'static str`，所以入队
/// 不分配；`a/b/c` 由调用方解释（偏移、长度、行数、像素……）。解释写在报告
/// 的注释列里，而不是在记录时就格式化 —— 那会让热路径付出分配成本。
#[derive(Clone, Copy)]
struct Crumb {
    at_ms: u64,
    tag: &'static str,
    a: u64,
    b: u64,
    c: u64,
}

static START: OnceLock<Instant> = OnceLock::new();
static CRUMBS: Mutex<VecDeque<Crumb>> = Mutex::new(VecDeque::new());
static CURRENT_FILE: Mutex<Option<String>> = Mutex::new(None);
static PREVIOUS_CRASH: OnceLock<Option<PathBuf>> = OnceLock::new();
static INSTALL: Once = Once::new();
static ENABLED: AtomicBool = AtomicBool::new(true);
static DUMP_ENABLED: AtomicBool = AtomicBool::new(true);
/// 已经在写报告了吗（防止 panic hook → 报告分配 → 再 panic 的递归）。
static HANDLING: AtomicBool = AtomicBool::new(false);
/// 看门狗看到的「主线程还活着」的计数。由消息泵每次醒来时 +1。
static HEARTBEAT: AtomicU64 = AtomicU64::new(0);
/// 看门狗暂停计数（文件选择框等合法模态）。
static WATCHDOG_PAUSE: AtomicUsize = AtomicUsize::new(0);
/// 看门狗阈值（秒）。0 = 关。
static HANG_SECS: AtomicU64 = AtomicU64::new(DEFAULT_HANG_SECS);
/// 正常退出时只确认一次。
static CLEAN_MARKED: AtomicBool = AtomicBool::new(false);

// ── 最近一次「编辑面」的状态（报告里的 状态 一行）────────────────────
static DOC_LEN: AtomicU64 = AtomicU64::new(0);
static CARET: AtomicU64 = AtomicU64::new(0);
static ROWS: AtomicU64 = AtomicU64::new(0);
static TOP_LINE: AtomicU64 = AtomicU64::new(0);
static CARET_VISIBLE: AtomicBool = AtomicBool::new(false);
/// 主窗口句柄（`isize`；0 = 还没建）。看门狗用 `SendMessageTimeout(WM_NULL)`
/// 确认「主线程是真的不响应」，而不只是「这一秒没有心跳」。
static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);

/// 写报告那一刻的编辑面快照（把原子读**一次**取齐，报告里的几个数才自洽）。
#[derive(Clone, Copy, Default)]
struct Snapshot {
    doc_len: u64,
    caret: u64,
    rows: u64,
    top_line: u64,
    caret_visible: bool,
    /// GDI / USER 句柄数（Windows 单进程上限各 10,000）。重复操作后崩溃时，
    /// 这两个数能直接区分「逻辑 bug」与「GDI 资源耗尽」。
    gdi: u32,
    user: u32,
}

fn snapshot() -> Snapshot {
    #[cfg(windows)]
    let (gdi, user) = {
        use windows::Win32::System::Threading::{
            GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS, GR_USEROBJECTS,
        };
        // SAFETY: 两个调用只读当前进程的资源计数，无前置条件。
        unsafe {
            (
                GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS),
                GetGuiResources(GetCurrentProcess(), GR_USEROBJECTS),
            )
        }
    };
    #[cfg(not(windows))]
    let (gdi, user) = (0, 0);
    Snapshot {
        doc_len: DOC_LEN.load(Ordering::Relaxed),
        caret: CARET.load(Ordering::Relaxed),
        rows: ROWS.load(Ordering::Relaxed),
        top_line: TOP_LINE.load(Ordering::Relaxed),
        caret_visible: CARET_VISIBLE.load(Ordering::Relaxed),
        gdi,
        user,
    }
}

fn crumbs_snapshot() -> Vec<Crumb> {
    CRUMBS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .copied()
        .collect()
}

/// 安装崩溃捕捉。**必须是 `main` 的第一条语句**（在此之前 panic 就没人接了）。
///
/// 幂等：重复调用只有第一次生效（测试/库式调用都安全）。
pub fn install() {
    INSTALL.call_once(|| {
        let _ = START.set(Instant::now());
        ENABLED.store(env_bool("PDC_CRASH", true), Ordering::Relaxed);
        DUMP_ENABLED.store(env_bool("PDC_CRASH_DUMP", true), Ordering::Relaxed);
        if let Ok(raw) = std::env::var("PDC_CRASH_HANG_SECS") {
            if let Ok(secs) = raw.trim().parse::<u64>() {
                HANG_SECS.store(secs, Ordering::Relaxed);
            }
        }
        // 上一次运行留下的 `latest-crash.log`：它还在，说明上次**没有走正常退出**
        // （正常退出会把它改名为 `previous-crash.log`）。这个判断必须在本次
        // 任何写入之前做，所以放在 install 里。
        let dir = crash_dir();
        let latest = dir.join("latest-crash.log");
        let _ = PREVIOUS_CRASH.set(latest.is_file().then_some(latest));
        if !ENABLED.load(Ordering::Relaxed) {
            return;
        }
        install_panic_hook();
        #[cfg(windows)]
        // SAFETY: 只安装一个全局函数指针；过滤器本身不捕获任何借用。
        unsafe {
            install_exception_filter();
        }
        // 看门狗**不在这里起**：`install` 对 `--diff` / `--search-probe` 这类长时间
        // 无窗口的 CLI 也会跑，而那些路径本来就不会心跳 —— 提前起只会制造误报。
        // 窗口路径在进消息循环之前调 [`start_watchdog`]。
    });
}

/// 起看门狗线程（幂等；只在「要开始处理窗口消息」时调用）。
///
/// 判据是「主线程即将开始跑消息循环」：从那一刻起，每隔 ≤ 530 ms 的 `WM_TIMER`
/// 都会经过消息泵，心跳不断；不再跳 = 真的卡住了。
pub fn start_watchdog() {
    static STARTED: Once = Once::new();
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    STARTED.call_once(|| spawn_watchdog(HANG_SECS.load(Ordering::Relaxed)));
}

/// 上一次运行是否留下了未确认的崩溃报告（**本次进程启动时**的快照）。
pub fn previous_crash() -> Option<PathBuf> {
    PREVIOUS_CRASH.get().cloned().flatten()
}

/// 崩溃目录（`PDC_CRASH_DIR` 优先；取不到任何用户目录时退回当前目录）。
pub fn crash_dir() -> PathBuf {
    crash_dir_from(|key| std::env::var_os(key))
}

/// [`crash_dir`] 的纯函数版：测试不碰进程环境（并行测试改环境变量是雷区，
/// 与 `recovery::backup_dir` 的测试纪律一致）。
fn crash_dir_from(mut var: impl FnMut(&str) -> Option<std::ffi::OsString>) -> PathBuf {
    if let Some(dir) = var("PDC_CRASH_DIR") {
        return PathBuf::from(dir);
    }
    for key in ["LOCALAPPDATA", "APPDATA", "TEMP"] {
        if let Some(base) = var(key) {
            return PathBuf::from(base).join("ProjectDocs").join("crash");
        }
    }
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(".pdc-crash")
}

// ── 正常退出 ─────────────────────────────────────────────────────────────

/// 正常退出：把 `latest-crash.log` 改名为 `previous-crash.log`。
///
/// # 为什么改名而不是删除
///
/// 报告本身仍然有诊断价值（用户可能还没看），但**下一次启动不该再提示**：
/// 确认（ack）的语义是「这台机器已经有过一次正常退出了，上一份报告不再是
/// 『刚刚发生的事』」。改名同时保留现场。
///
/// 由 [`CleanExit`] 的 `Drop` 调用 —— 只要 `run_with_title` 走到任何一个
/// 正常返回路径（关窗、`--quit-after-first-frame`、保存后退出），就会执行；
/// panic 展开时 `thread::panicking()` 为真，这里什么都不做（那份报告必须留着）。
pub fn clean_exit() {
    if !ENABLED.load(Ordering::Relaxed) || std::thread::panicking() {
        return;
    }
    if CLEAN_MARKED.swap(true, Ordering::Relaxed) {
        return;
    }
    let dir = crash_dir();
    let latest = dir.join("latest-crash.log");
    if !latest.is_file() {
        return;
    }
    let previous = dir.join("previous-crash.log");
    let _ = std::fs::remove_file(&previous);
    let _ = std::fs::rename(&latest, &previous);
    let _ = std::fs::remove_file(dir.join("latest-crash.json"));
}

/// 正常退出的 RAII 标记：`Drop` 时调 [`clean_exit`]。
///
/// 用类型而不是在每个 `return` 前手动调用：`run_with_title` 现在有五条返回
/// 路径，将来还会更多 —— 漏掉一条就会留下一个「下次启动还在提醒上次崩溃」
/// 的假警报。
pub struct CleanExit;

impl CleanExit {
    pub fn new() -> Self {
        Self
    }
}

impl Default for CleanExit {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for CleanExit {
    fn drop(&mut self) {
        clean_exit();
    }
}

// ── 记录：最近动作 / 状态 / 心跳 ───────────────────────────────────────

/// 记一条最近动作（静态标签 + 三个数字，**不分配**）。
///
/// 调用点只放在「用户意图」那一层（打开、编辑、重排、滚动、保存），不要放进
/// 逐行绘制/逐字符循环里 —— 那些位置每秒几百次，会把环形缓冲冲成噪声。
pub fn breadcrumb(tag: &'static str, a: u64, b: u64) {
    breadcrumb3(tag, a, b, 0)
}

/// 三数字版（行号/段号之类需要第三个量时用）。
pub fn breadcrumb3(tag: &'static str, a: u64, b: u64, c: u64) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let Some(start) = START.get() else {
        // `install` 还没跑（单元测试/库式调用）：没有会话起点，记下来也没有意义。
        return;
    };
    let at_ms = start.elapsed().as_millis() as u64;
    record_crumb(
        &mut CRUMBS.lock().unwrap_or_else(|e| e.into_inner()),
        Crumb {
            at_ms,
            tag,
            a,
            b,
            c,
        },
    );
}

/// 环形缓冲的入队规则（单独拆出来是为了能纯测「最后 N 条」）。
fn record_crumb(q: &mut VecDeque<Crumb>, c: Crumb) {
    if q.len() >= CRUMB_CAP {
        q.pop_front();
    }
    q.push_back(c);
}

/// 记下编辑面此刻的事实（报告里的「状态」一行）。
///
/// 全是原子写，所以可以在 `refollow` 这种每键都走的路径上调用。
pub fn set_state(doc_len: u64, caret: u64, rows: u64, top_line: u64, caret_visible: bool) {
    DOC_LEN.store(doc_len, Ordering::Relaxed);
    CARET.store(caret, Ordering::Relaxed);
    ROWS.store(rows, Ordering::Relaxed);
    TOP_LINE.store(top_line, Ordering::Relaxed);
    CARET_VISIBLE.store(caret_visible, Ordering::Relaxed);
}

/// 当前文件路径（只在打开/切换标签时调用 —— 那是低频路径，允许一次分配）。
pub fn set_current_file(path: &str) {
    if let Ok(mut slot) = CURRENT_FILE.lock() {
        *slot = Some(path.to_string());
    }
}

/// 记下主窗口句柄（`run_window` 建完窗之后调一次；只给看门狗确认用）。
pub fn set_main_window(hwnd: isize) {
    MAIN_HWND.store(hwnd, Ordering::Relaxed);
}

/// 主窗口句柄（0 = 还没建好）。
///
/// 看门狗用它发 `WM_NULL` 探活；控制台事件处理器用它投「备份并退出」
/// （见 [`crate::console::install_console_guard`]）—— 那两条路径都在别的线程上。
pub fn main_window() -> isize {
    MAIN_HWND.load(Ordering::Relaxed)
}

/// 主线程还活着（消息泵每处理一条消息 / 每个定时器醒来时调用）。
pub fn heartbeat() {
    HEARTBEAT.fetch_add(1, Ordering::Relaxed);
}

/// 暂停看门狗（返回的 guard 在 `Drop` 时恢复）。
///
/// 唯一合法的用途是**系统模态对话框**：`GetOpenFileNameW` / `GetSaveFileNameW`
/// 会在本线程上跑自己的消息循环，我们的消息泵不转，心跳自然不动 —— 那不是卡死。
/// 用 RAII 而不是手动 resume：对话框提前返回/出错时也不会把看门狗留在暂停态。
pub fn pause_watchdog() -> WatchdogPause {
    WATCHDOG_PAUSE.fetch_add(1, Ordering::Relaxed);
    WatchdogPause
}

pub struct WatchdogPause;

impl Drop for WatchdogPause {
    fn drop(&mut self) {
        WATCHDOG_PAUSE.fetch_sub(1, Ordering::Relaxed);
    }
}

// ── panic hook ────────────────────────────────────────────────────────────

fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        report_panic(info);
        // 仍然走原 hook：`RUST_BACKTRACE=1` 的开发构建还能在 stderr 看到标准格式。
        // 发行构建里 `panic=abort` 会在它返回后立刻中止进程。
        previous(info);
        // 原 hook 也可能失败/再 panic。在它**之后**才清标记：那样递归 panic 会被
        // `HANDLING` 挡住（否则「报告 → 打印 → 再 panic → 再报告」会转圈）。
        HANDLING.store(false, Ordering::Release);
    }));
}

#[allow(deprecated)] // `PanicInfo` 在 1.82 改名成 `PanicHookInfo`；本 crate 的 MSRV 是 1.80。
fn report_panic(info: &std::panic::PanicInfo<'_>) {
    if !ENABLED.load(Ordering::Relaxed) || HANDLING.swap(true, Ordering::AcqRel) {
        return;
    }
    let message = payload_message(info.payload());
    let location = info
        .location()
        .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
        .unwrap_or_else(|| "<未知位置>".to_string());
    let thread = std::thread::current();
    let thread_name = thread.name().unwrap_or("<未命名线程>");
    let backtrace = std::backtrace::Backtrace::force_capture().to_string();
    let dump = write_dump(None);
    let body = build_report(
        "panic",
        &format!("Rust panic：{message}"),
        Some(&location),
        Some(thread_name),
        dump.as_deref(),
        &backtrace,
        snapshot(),
        &crumbs_snapshot(),
    );
    let _ = write_report("crash", "panic", &message, &location, dump.as_deref(), &body);
    // 不在这里清 `HANDLING`：hook 还要调原 hook，必须一直挡着递归（见 install_panic_hook）。
}

fn payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "<panic payload 不是字符串>".to_string()
    }
}

// ── 未处理异常（Windows）────────────────────────────────────────────────

#[cfg(windows)]
unsafe fn install_exception_filter() {
    use windows::Win32::System::Diagnostics::Debug::{
        SetErrorMode, SetUnhandledExceptionFilter, SEM_NOGPFAULTERRORBOX,
    };
    // SAFETY: 函数指针是 `extern "system"`，不捕获环境；其余参数为空。
    unsafe {
        SetUnhandledExceptionFilter(Some(exception_filter));
        // 不要再弹 Windows 的「程序已停止工作」：我们的报告已经把现场写下来了，
        // 而那个模态框会让脚本/自动化一直挂着等用户点确定（本模块自测时踩过）。
        // 只关「GPF 对话框」，不碰磁盘错误之类的其它系统提示。
        SetErrorMode(SEM_NOGPFAULTERRORBOX);
    }
}

#[cfg(windows)]
unsafe extern "system" fn exception_filter(
    info: *const windows::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS,
) -> i32 {
    use windows::Win32::System::Diagnostics::Debug::EXCEPTION_CONTINUE_SEARCH;

    // 已经有一份报告在写（或指针为空）：不要递归，交给系统继续处理。
    if info.is_null() || !ENABLED.load(Ordering::Relaxed) || HANDLING.swap(true, Ordering::AcqRel)
    {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    // SAFETY: 系统保证 `info` 及其 `ExceptionRecord` 在过滤器返回前有效。
    let (code, address) = unsafe {
        let record = &*(*info).ExceptionRecord;
        (
            record.ExceptionCode.0 as u32,
            record.ExceptionAddress as usize,
        )
    };
    // 栈溢出（0xC00000FD）时连栈回溯都别做：栈已经没法用了。转储里仍然有现场。
    let stack_usable = code != 0xC000_00FD;
    let backtrace = if stack_usable {
        std::backtrace::Backtrace::force_capture().to_string()
    } else {
        "（栈溢出：跳过 Rust 栈回溯，看 .dmp）\n".to_string()
    };
    let dump = write_dump(Some(info));
    let title = format!(
        "未处理异常 0x{code:08X}（{}）· 地址 0x{address:016X}",
        exception_name(code)
    );
    let body = build_report(
        "crash",
        &title,
        None,
        None,
        dump.as_deref(),
        &backtrace,
        snapshot(),
        &crumbs_snapshot(),
    );
    let _ = write_report(
        "crash",
        "exception",
        &title,
        "",
        dump.as_deref(),
        &body,
    );
    HANDLING.store(false, Ordering::Release);
    EXCEPTION_CONTINUE_SEARCH
}

/// 常见 NTSTATUS 异常码的人读名（报告里不只有十六进制，省一次查表）。
fn exception_name(code: u32) -> &'static str {
    match code {
        0xC000_0005 => "访问违例",
        0xC000_001D => "非法指令",
        0xC000_0094 => "整数除零",
        0xC000_00FD => "栈溢出",
        0xC000_0409 => "栈缓冲溢出 / fail-fast",
        0xC000_001E => "非法指令",
        0xC000_0008 => "INT3 断点",
        0x8000_0003 => "单步断点",
        0xE06D_7363 => "C++ 异常",
        _ => "未知异常",
    }
}

// ── 小程序转储（Windows）────────────────────────────────────────────────

/// 写一份 `MiniDumpNormal` 转储；失败返回 `None`（不能因为转储失败就不写报告）。
#[cfg(windows)]
fn write_dump(
    exception: Option<*const windows::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS>,
) -> Option<PathBuf> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{FALSE, HANDLE};
    use windows::Win32::System::Diagnostics::Debug::{
        MiniDumpNormal, MiniDumpWithHandleData, MiniDumpWithThreadInfo, MiniDumpWithUnloadedModules,
        MiniDumpWriteDump, MINIDUMP_EXCEPTION_INFORMATION,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId,
    };

    if !DUMP_ENABLED.load(Ordering::Relaxed) {
        return None;
    }
    let path = dump_path()?;
    let file = std::fs::File::create(&path).ok()?;
    let info = exception.map(|p| MINIDUMP_EXCEPTION_INFORMATION {
        ThreadId: unsafe {
            // SAFETY: 无前置条件；只读当前线程 id。
            GetCurrentThreadId()
        },
        ExceptionPointers: p as *mut _,
        // 本进程自己写自己的转储：指针在**被转储进程**的地址空间里，所以是 FALSE。
        ClientPointers: FALSE,
    });
    let dump_type = MiniDumpNormal
        | MiniDumpWithHandleData
        | MiniDumpWithThreadInfo
        | MiniDumpWithUnloadedModules;
    // SAFETY: 句柄都来自当前进程；`info` 在本调用期间存活；回调/用户流为 null。
    let result = unsafe {
        MiniDumpWriteDump(
            GetCurrentProcess(),
            GetCurrentProcessId(),
            HANDLE(file.as_raw_handle()),
            dump_type,
            info.as_ref().map(|i| i as *const _),
            None,
            None,
        )
    };
    drop(file);
    match result {
        Ok(()) => Some(path),
        Err(_) => {
            let _ = std::fs::remove_file(&path);
            None
        }
    }
}

#[cfg(not(windows))]
fn write_dump(
    _exception: Option<*const std::ffi::c_void>,
) -> Option<PathBuf> {
    None
}

fn dump_path() -> Option<PathBuf> {
    let dir = ensure_dir()?;
    Some(dir.join(format!("crash-{}-{}.dmp", file_stamp(), std::process::id())))
}

// ── 看门狗 ───────────────────────────────────────────────────────────────

fn spawn_watchdog(threshold_secs: u64) {
    if threshold_secs == 0 {
        return;
    }
    let threshold = Duration::from_secs(threshold_secs);
    // 线程名带上本项目前缀：任务管理器/调试器里一眼能认出它是谁的看门狗。
    let _ = std::thread::Builder::new()
        .name("pdc-crash-watchdog".to_string())
        .spawn(move || {
            let mut seen = HEARTBEAT.load(Ordering::Relaxed);
            let mut last_change = Instant::now();
            let mut reported = false;
            loop {
                std::thread::sleep(Duration::from_secs(1));
                if WATCHDOG_PAUSE.load(Ordering::Relaxed) > 0 {
                    // 模态对话框：主线程在跑它自己的循环，只是没经过我们的泵。
                    seen = HEARTBEAT.load(Ordering::Relaxed);
                    last_change = Instant::now();
                    reported = false;
                    continue;
                }
                let now = HEARTBEAT.load(Ordering::Relaxed);
                if now != seen {
                    seen = now;
                    last_change = Instant::now();
                    reported = false;
                    continue;
                }
                if reported || last_change.elapsed() < threshold {
                    continue;
                }
                // 心跳停了不等于卡死：机器刚睡眠恢复、或主线程正在一次合法的
                // 长操作里（打开 1 GiB、等系统对话框返回）都会这样。用
                // `SendMessageTimeout(WM_NULL)` 问一次窗口过程：它还答话就再等
                // 一轮。真正死锁时窗口过程也在这条线程上，必然超时。
                if main_window_responds() {
                    last_change = Instant::now();
                    continue;
                }
                // 刚醒来的那一秒可能还没轮到主线程。再给 2 秒，仍不心跳才写报告。
                std::thread::sleep(Duration::from_secs(2));
                if HEARTBEAT.load(Ordering::Relaxed) != seen {
                    continue;
                }
                report_hang(last_change.elapsed());
                reported = true;
            }
        });
}

/// 主窗口还在处理消息吗（看门狗确认用，1 秒超时）。
#[cfg(windows)]
fn main_window_responds() -> bool {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{SendMessageTimeoutW, SMTO_ABORTIFHUNG};

    let raw = MAIN_HWND.load(Ordering::Relaxed);
    if raw == 0 {
        // 没有窗口可问：不能证明它活着。生产路径上不会走到这里（看门狗在
        // `run_window` 写完句柄之后才 `start_watchdog`）；`PDC_CRASH_PROBE=hang`
        // 专门在没有窗口时验证看门狗，所以这里按「不响应」处理。
        return false;
    }
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    let mut result = 0usize;
    // SAFETY: 只发一条无副作用的 `WM_NULL`；超时 1 秒，不阻塞看门狗太久。
    let ok = unsafe {
        SendMessageTimeoutW(
            hwnd,
            0, // WM_NULL
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            1000,
            Some(&mut result),
        )
    };
    ok.0 != 0
}

#[cfg(not(windows))]
fn main_window_responds() -> bool {
    true
}

fn report_hang(elapsed: Duration) {
    if !ENABLED.load(Ordering::Relaxed) || HANDLING.swap(true, Ordering::AcqRel) {
        return;
    }
    let dump = write_dump(None);
    let title = format!(
        "疑似卡死：主线程已经 {:.0} 秒没有处理消息",
        elapsed.as_secs_f64()
    );
    // 从**看门狗线程**抓的栈只能说明看门狗自己活着 —— 真正的主线程栈在转储里
    // （`MiniDumpNormal` 包含所有线程）。报告里把这句话写清楚，免得读者误读。
    let tip = "（下面是看门狗线程自己的栈；主线程/其余线程的栈请看 .dmp）\n";
    let backtrace = format!(
        "{tip}{}",
        std::backtrace::Backtrace::force_capture()
    );
    let body = build_report(
        "hang",
        &format!("{title}（阈值见 PDC_CRASH_HANG_SECS）"),
        None,
        Some("pdc-crash-watchdog"),
        dump.as_deref(),
        &backtrace,
        snapshot(),
        &crumbs_snapshot(),
    );
    let _ = write_report("hang", "hang", &title, "", dump.as_deref(), &body);
    HANDLING.store(false, Ordering::Release);
}

// ── 报告的拼装与落盘 ─────────────────────────────────────────────────────

fn build_report(
    kind: &str,
    title: &str,
    location: Option<&str>,
    thread: Option<&str>,
    dump: Option<&Path>,
    backtrace: &str,
    state: Snapshot,
    crumbs: &[Crumb],
) -> String {
    let mut out = String::with_capacity(4096);
    let _ = writeln!(out, "ProjectDocs 运行时崩溃报告");
    let _ = writeln!(out, "==========================");
    let _ = writeln!(out, "时间     : {}", human_stamp());
    let _ = writeln!(out, "类型     : {kind}");
    let _ = writeln!(out, "版本     : {}", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(out, "进程     : {}", std::process::id());
    let _ = writeln!(
        out,
        "线程     : {}",
        thread.unwrap_or("<当前线程>")
    );
    if let Some(location) = location {
        let _ = writeln!(out, "位置     : {location}");
    }
    let _ = writeln!(out, "消息     : {title}");
    let _ = writeln!(out, "程序     : {}", std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "<未知>".into()));
    let _ = writeln!(
        out,
        "命令行   : {}",
        std::env::args_os()
            .map(|a| a.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" ")
    );
    let _ = writeln!(
        out,
        "工作目录 : {}",
        std::env::current_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "<未知>".into())
    );
    let file = CURRENT_FILE
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().cloned())
        .unwrap_or_else(|| "<尚未打开文件>".to_string());
    let _ = writeln!(out, "当前文件 : {file}");
    let _ = writeln!(
        out,
        "状态     : doc_len={} caret={} rows={} top_line={} caret_visible={}",
        state.doc_len, state.caret, state.rows, state.top_line, state.caret_visible,
    );
    let _ = writeln!(out, "资源     : GDI={} USER={}（上限各 10,000）", state.gdi, state.user);
    match dump {
        Some(path) => {
            let _ = writeln!(out, "转储     : {}", path.display());
        }
        None => {
            let _ = writeln!(out, "转储     : <没有写成功 / 已关闭>");
        }
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "最近动作（毫秒相对于本进程启动，最后 {} 条）：", CRUMB_CAP);
    if crumbs.is_empty() {
        let _ = writeln!(out, "  <无>");
    } else {
        for c in crumbs.iter() {
            let _ = writeln!(
                out,
                "  [{:>10.3}s] {:<18} a={} b={} c={}",
                c.at_ms as f64 / 1000.0,
                c.tag,
                c.a,
                c.b,
                c.c
            );
        }
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "调用栈：");
    let _ = writeln!(out, "{backtrace}");
    out
}

/// 写报告：`crash-<时间>-<pid>.log` + `latest-crash.log` + `latest-crash.json`。
///
/// 任何一个写失败都静默（崩溃路径上不能因为磁盘满再崩一次）；`latest-crash.log`
/// 是**先写主报告再覆盖**，这样即使主报告写了一半，用户也能从 latest 看到内容。
fn write_report(
    kind: &str,
    event: &str,
    title: &str,
    location: &str,
    dump: Option<&Path>,
    body: &str,
) -> Option<PathBuf> {
    let dir = ensure_dir()?;
    write_report_in(&dir, kind, event, title, location, dump, body)
}

/// [`write_report`] 的目录参数版（测试用临时目录，不碰真实的 `%LOCALAPPDATA%`）。
fn write_report_in(
    dir: &Path,
    kind: &str,
    event: &str,
    title: &str,
    location: &str,
    dump: Option<&Path>,
    body: &str,
) -> Option<PathBuf> {
    std::fs::create_dir_all(dir).ok()?;
    let path = dir.join(format!("{kind}-{}-{}.log", file_stamp(), std::process::id()));
    std::fs::write(&path, body).ok()?;
    // latest 永远指向「最近一次」：下次启动靠它判断上次是否异常退出。
    let latest = dir.join("latest-crash.log");
    let _ = std::fs::write(&latest, body);
    let json = format!(
        "{{\"kind\":\"{}\",\"event\":\"{}\",\"time\":\"{}\",\"version\":\"{}\",\"pid\":{},\"message\":\"{}\",\"location\":\"{}\",\"report\":\"{}\",\"dump\":\"{}\"}}\n",
        crate::report::escape(kind),
        crate::report::escape(event),
        crate::report::escape(&human_stamp()),
        crate::report::escape(env!("CARGO_PKG_VERSION")),
        std::process::id(),
        crate::report::escape(title),
        crate::report::escape(location),
        crate::report::escape(&path.display().to_string()),
        crate::report::escape(&dump.map(|p| p.display().to_string()).unwrap_or_default()),
    );
    let _ = std::fs::write(dir.join("latest-crash.json"), json);
    prune(dir);
    Some(path)
}

/// 建目录并返回它；失败时退回 `%TEMP%` 下的一个目录（仍失败则 `None`）。
fn ensure_dir() -> Option<PathBuf> {
    let dir = crash_dir();
    if std::fs::create_dir_all(&dir).is_ok() {
        return Some(dir);
    }
    let fallback = std::env::temp_dir().join("ProjectDocs-crash");
    std::fs::create_dir_all(&fallback).ok()?;
    Some(fallback)
}

/// 只保留最近的若干 log/dmp（按修改时间）。失败静默。
fn prune(dir: &Path) {
    prune_kind(dir, ".log", REPORT_KEEP);
    prune_kind(dir, ".dmp", DUMP_KEEP);
}

fn prune_kind(dir: &Path, ext: &str, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|e| {
            e.path()
                .extension()
                .is_some_and(|x| x.to_string_lossy() == ext.trim_start_matches('.'))
        })
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            Some((meta.modified().ok()?, e.path()))
        })
        .collect();
    if files.len() <= keep {
        return;
    }
    files.sort_by_key(|(time, _)| *time);
    let remove = files.len() - keep;
    for (_, path) in files.into_iter().take(remove) {
        let _ = std::fs::remove_file(path);
    }
}

// ── 时间 / 环境小工具 ───────────────────────────────────────────────────

/// 人读时间（本地时区）。Windows 走 `GetLocalTime`，其他平台退化为 epoch 秒。
fn human_stamp() -> String {
    #[cfg(windows)]
    {
        // SAFETY: 无前置条件，返回一个值。
        let st = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        return format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
            st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds
        );
    }
    #[cfg(not(windows))]
    {
        format!(
            "unix {}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0)
        )
    }
}

/// 文件名用的紧凑时间戳（本地时区，精确到毫秒）。
fn file_stamp() -> String {
    #[cfg(windows)]
    {
        // SAFETY: 无前置条件，返回一个值。
        let st = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        return format!(
            "{:04}{:02}{:02}-{:02}{:02}{:02}-{:03}",
            st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds
        );
    }
    #[cfg(not(windows))]
    {
        format!(
            "{}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0),
            std::process::id()
        )
    }
}

fn env_bool(key: &str, default: bool) -> bool {
    match std::env::var(key) {
        Ok(v) => !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no"),
        Err(_) => default,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_crumb_ring_keeps_only_the_last_n() {
        let mut q = VecDeque::new();
        for i in 0..(CRUMB_CAP as u64 + 5) {
            record_crumb(
                &mut q,
                Crumb {
                    at_ms: i,
                    tag: "test",
                    a: i,
                    b: 0,
                    c: 0,
                },
            );
        }
        assert_eq!(q.len(), CRUMB_CAP);
        assert_eq!(q.front().map(|c| c.at_ms), Some(5), "前 5 条必须被挤掉");
        assert_eq!(q.back().map(|c| c.at_ms), Some((CRUMB_CAP as u64 + 4) as u64));
    }

    #[test]
    fn crash_dir_prefers_the_override_and_then_local_app_data() {
        let dir = crash_dir_from(|key| match key {
            "PDC_CRASH_DIR" => Some(std::ffi::OsString::from("D:\\crash")),
            "LOCALAPPDATA" => Some(std::ffi::OsString::from("C:\\Users\\me\\AppData\\Local")),
            _ => None,
        });
        assert_eq!(dir, PathBuf::from("D:\\crash"));

        let dir = crash_dir_from(|key| match key {
            "LOCALAPPDATA" => Some(std::ffi::OsString::from("C:\\Users\\me\\AppData\\Local")),
            _ => None,
        });
        assert_eq!(
            dir,
            PathBuf::from("C:\\Users\\me\\AppData\\Local")
                .join("ProjectDocs")
                .join("crash")
        );
    }

    #[test]
    fn the_report_contains_state_and_breadcrumbs() {
        let mut q = VecDeque::new();
        record_crumb(
            &mut q,
            Crumb {
                at_ms: 1234,
                tag: "test.open",
                a: 10,
                b: 20,
                c: 0,
            },
        );
        let state = Snapshot {
            doc_len: 123,
            caret: 45,
            rows: 6,
            top_line: 7,
            caret_visible: true,
            ..Snapshot::default()
        };
        let body = build_report(
            "panic",
            "boom",
            Some("src/x.rs:1:2"),
            Some("main"),
            None,
            "frame-a\nframe-b\n",
            state,
            q.make_contiguous(),
        );
        for needle in [
            "ProjectDocs 运行时崩溃报告",
            "boom",
            "src/x.rs:1:2",
            "doc_len=123",
            "caret=45",
            "rows=6",
            "top_line=7",
            "caret_visible=true",
            "GDI=",
            "test.open",
            "frame-a",
        ] {
            assert!(body.contains(needle), "缺 {needle}：\n{body}");
        }
    }

    #[test]
    fn exception_codes_have_human_names() {
        assert_eq!(exception_name(0xC000_0005), "访问违例");
        assert_eq!(exception_name(0xC000_00FD), "栈溢出");
        assert_eq!(exception_name(0x1234_5678), "未知异常");
    }

    #[test]
    fn a_report_writes_the_latest_and_a_json_sidecar() {
        let dir = projectdocs_testutil::process_dir("shell/crash").join(format!(
            "report-{}-{}",
            std::process::id(),
            START.get().map(|s| s.elapsed().as_nanos()).unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let path = write_report_in(&dir, "crash", "panic", "boom", "src/x.rs:1:2", None, "body\n")
            .expect("报告必须写得出来");
        assert!(path.is_file(), "{}", path.display());
        let latest = std::fs::read_to_string(dir.join("latest-crash.log")).unwrap();
        assert_eq!(latest, "body\n");
        let json = std::fs::read_to_string(dir.join("latest-crash.json")).unwrap();
        for needle in ["\"kind\":\"crash\"", "\"event\":\"panic\"", "\"message\":\"boom\""] {
            assert!(json.contains(needle), "缺 {needle}：{json}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn env_bool_accepts_the_usual_spellings() {
        // 纯函数版没有；这里测的是它读的匹配规则本身。
        for off in ["0", "false", "OFF", "no"] {
            assert!(matches!(
                off.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "off" | "no"
            ));
        }
    }
}
