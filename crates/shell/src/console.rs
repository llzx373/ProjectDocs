//! **阶段六批次 1c（问题 1）**：双击启动不再弹出黑色命令行窗口，同时**保住**命令行输出。
//!
//! # 问题
//!
//! 双击 `editor.exe` 会多出一个**黑色控制台窗口**，而且它一直挂在那里：进程是
//! **控制台子系统**（PE subsystem = 3）的，Windows 在创建进程时会先给它配一个
//! 控制台（`conhost`）—— 那发生在 `main` 之前，我们的代码**看不见也拦不住**。
//!
//! 实测（真窗口，200% DPI）：
//!
//! ```text
//! hwnd=... class=ConsoleWindowClass visible=True
//!   title=F:\srcs\ProjectDocs\target\release\editor.exe
//!   rect=(392,392)-(2372,1453)        ← 一个盖住半屏的黑窗口
//! ```
//!
//! # 两条互斥的要求
//!
//! | 谁在启动 | 要什么 |
//! |---|---|
//! | 资源管理器双击 | **不要**控制台窗口（桌面应用的样子） |
//! | `cmd` / PowerShell / 脚本 | **要**标准输出（`--help` / `--json` / `--diff` / `--startuptime`） |
//!
//! 「把控制台窗口藏起来」做不到第一条：实测 `ShowWindow(SW_HIDE)` 与 `FreeConsole()`
//! 都拦不住 —— `conhost` 在进程启动后 ≈300 ms 才把窗口显示出来，那时我们早就执行完了。
//! 三个变体的实测可见时长：
//!
//! ```text
//! 只在 main 里 ShowWindow(SW_HIDE)      窗口仍然可见 ≈134 ms（出现在 305–439 ms）
//! 每 12 ms 重藏一次                      窗口仍然可见 ≈ 79 ms
//! FreeConsole()                          窗口仍然可见 ≈ 76 ms
//! ```
//!
//! 唯一能做到「从来没有过这个窗口」的办法是**别让系统去建它**：
//! 把 PE 子系统改成 GUI（`windows_subsystem = "windows"`，见 `main.rs` 顶部）。
//! 代价是标准输出也没了 —— 本模块把这个代价补回来。
//!
//! # 解法：启动时「借」父进程的控制台
//!
//! `AttachConsole(ATTACH_PARENT_PROCESS)` 把本进程挂到**父进程**的控制台上
//! （`cmd` / PowerShell 都有一条），然后把标准输出/错误重开到 `CONOUT$`。
//! 于是：
//!
//! | 启动方式 | `stdout` 是谁给的 | 本模块做什么 | 结果 |
//! |---|---|---|---|
//! | 资源管理器双击 | 没有句柄（哨兵 12） | 把两条流接到 `NUL` | 不建控制台、`println!` 不炸 |
//! | `cmd` / PowerShell 直接敲 | 继承来的控制台句柄 | `AttachConsole` + `CONOUT$` | 文字照常显示 |
//! | `editor.exe > out.txt` | 继承来的**文件**句柄 | **什么都不做** | 重定向照常 |
//! | `editor.exe \| more` | 继承来的**管道**句柄 | **什么都不做** | 管道照常 |
//!
//! # 为什么重定向优先于「借控制台」
//!
//! 重定向时句柄是文件/管道，那是最强的意图表达（调用方要**抓**输出）。
//! 此时若再 `AttachConsole` 并把 `stdout` 换成 `CONOUT$`，抓到的就是一个空文件 ——
//! 这是「加了功能反而坏了原有用法」，所以判据里 `Pipe` / `Disk` 直接 `Keep`。
//!
//! # 为什么双击时要把流接到 `NUL`（而不是留着不管）
//!
//! GUI 子系统 + 没有任何标准句柄时，`GetStdHandle` 返回空，而 Rust 的 `println!`
//! **在写失败时会 panic**（`panic = "abort"` 的发行配置下就是直接死）。
//! 双击路径上虽然不该有输出，但 `PDC_DEBUG_*` 诊断、`--json` 误用、
//! 打开失败的 `eprintln!` 都会走到那里 —— 一条「打个日志就崩」的路径不值得留。
//! 接到 `NUL` 之后这些写全部成功（写进空气），进程照常活着。
//!
//! # 一个已知的取舍：PowerShell 的 `&` 不再等 GUI 程序
//!
//! PowerShell 判断「要不要等子进程」看的是 PE 子系统（`& editor.exe --help`
//! 对 GUI 程序会立刻返回并把管道关掉）。实测（本机，`pwsh` 7）：
//!
//! ```text
//! & editor.exe --help                 → 立刻返回，捕获不到输出（但文字会打到控制台）
//! & editor.exe --help | Out-String    → 等待并正确捕获
//! cmd /c "editor.exe --help > o.txt"  → 等待并正确写入
//! ```
//!
//! 所以脚本里要**捕获**输出时用管道（`| Out-String`）或 `cmd /c`。
//! `run.ps1` 的 T3 那一处已经改成管道形态（见那里的注释）。

/// `stdout` 现在指向什么。**必须在改句柄之前取一次**（改完就再也认不出来了）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StdioKind {
    /// 没有句柄（`GetStdHandle` 返回空或哨兵 12）—— 双击启动的常态。
    Missing,
    /// 控制台（`FILE_TYPE_CHAR`）。
    Console,
    /// 管道（`FILE_TYPE_PIPE`）。
    Pipe,
    /// 磁盘文件（`FILE_TYPE_DISK`）。
    Disk,
    /// `NUL` 设备（`>nul` / `2>nul`）。
    ///
    /// # 为什么它必须单独占一档（2026-12-10 的真缺陷）
    ///
    /// `GetFileType` 对 `NUL` 返回的也是 `FILE_TYPE_CHAR` —— 与真正的控制台
    /// **一模一样**。旧判据据此把 `editor.exe >nul` 当成「有控制台」，于是照样
    /// 去 `AttachConsole(ATTACH_PARENT_PROCESS)`。
    ///
    /// 后果：用户以为 `>nul` 只是把输出丢掉，进程却被**拴到了那个终端上** ——
    /// 关掉终端（或在该终端按 Ctrl+C）时，Windows 按默认处理直接结束进程：
    /// 没有未保存确认面板、没有崩溃报告、也不写退出备份。实测复现见
    /// [`install_console_guard`] 的文档。
    ///
    /// 现在它算「调用方不想接控制台」，与 `Pipe` / `Disk` 同档：**什么都不做**。
    Null,
    /// 其它（`FILE_TYPE_UNKNOWN` 等）。
    Other,
}

impl StdioKind {
    /// 调用方是不是**要抓**这条输出（脚本式调用）。
    ///
    /// `Pipe` / `Disk` 就是「重定向」的全部含义。与批次 1c 之前
    /// `is_stdout_redirected()` 的判据**逐条相同**，只是现在把它变成一个值：
    /// 那个函数每次调用都要重新问一次系统，而本模块要在启动时问**一次**、
    /// 之后改句柄 —— 同一个事实不能有两个来源。
    pub fn is_redirected(self) -> bool {
        // `Null` 也算：`>nul` 是「我不要看输出」的明确表达，绝不该因此去借控制台。
        matches!(self, Self::Pipe | Self::Disk | Self::Null)
    }

    /// 诊断用名字（`--stdio-probe` 与单测）。
    pub fn name(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Console => "console",
            Self::Pipe => "pipe",
            Self::Disk => "disk",
            Self::Null => "null",
            Self::Other => "other",
        }
    }
}

/// 启动时该对标准流做什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// 什么都不做：句柄已经可用（控制台子系统 / 重定向 / 管道）。
    Keep,
    /// 借父进程的控制台（`AttachConsole` + `CONOUT$`）。
    AttachParent,
    /// 没有任何去处：把两条流接到 `NUL`，让写失败不再 panic。
    Discard,
}

/// 纯判据：要不要借控制台 / 要不要丢掉输出。
///
/// 拆成纯函数是为了能在 `cargo test` 里把四种启动方式逐条钉住 ——
/// `AttachConsole` 本身只能在真进程上验（见模块文档那张表）。
pub fn plan(has_own_console: bool, kind: StdioKind) -> Plan {
    // ① 本进程已经有控制台：控制台子系统的构建（`cargo run` / 调试）。
    //    `AttachConsole` 此时会失败（ERROR_ACCESS_DENIED），什么都不用做。
    if has_own_console {
        return Plan::Keep;
    }
    // ② 调用方要抓输出：重定向 / 管道优先，绝不换成控制台。
    if kind.is_redirected() {
        return Plan::Keep;
    }
    // ③ 其余（双击 / 从 shell 直接敲 / 三不像）：借父控制台。
    Plan::AttachParent
}

/// 开窗之后要不要**主动脱离**启动它的那个控制台（纯判据，可单测）。
///
/// # 为什么「信号处理」解决不了这个问题
///
/// Windows 的控制台事件只有五条（`SetConsoleCtrlHandler` 能观察到的）：
///
/// | 事件 | 处理器返回 `TRUE` 之后 |
/// |---|---|
/// | `CTRL_C_EVENT` / `CTRL_BREAK_EVENT` | **进程继续活着**（默认处理被跳过） |
/// | `CTRL_CLOSE_EVENT`（关终端） | **进程照样被结束** —— 系统在处理器返回后调用 `TerminateProcess`，最多给约 5 秒 |
/// | `CTRL_LOGOFF_EVENT` / `CTRL_SHUTDOWN_EVENT` | 同上，整个会话都要结束了 |
///
/// 所以信号只能做到两件事：把 `Ctrl+C` 变成无害（见
/// [`install_console_guard`]），以及在关终端时**争取几秒把备份写完**。
/// 「关掉终端、编辑器还活着」在信号层面做不到 —— 前提是**根本不属于那个控制台**。
///
/// # 那就别当它的成员（VS Code 的做法）
///
/// `code .` 能这么干，是因为它**不是一个进程**：`code.cmd` 是一个命令行小程序，
/// 把请求转给一个以 `detached` 方式启动、`stdio: 'ignore'` 的 GUI 进程，然后自己退出。
/// 终端从头到尾只拴着那个转发的 shim，GUI 进程根本不是控制台成员
/// （`code --wait` 时死的是 shim，编辑器照旧活着）。
///
/// 本项目在启动器侧已经照做了（`installer/pdc.cmd` 的常态路径把两条流接到 `NUL`），
/// 但那只覆盖「用 `pdc` 启动」。这里再补一层：**开窗之后由自己脱离控制台**
/// （[`detach_console`]），于是不论谁启动的 —— 终端里 `start /b`、直接敲
/// `editor.exe foo.md`、别人家的脚本 —— 关终端都不再影响编辑器。
///
/// # 什么时候**不**脱离
///
/// - 本进程自己拥有控制台窗口（控制台子系统的构建，例如 `cargo run`）：
///   那种控制台窗口是进程的一部分，`FreeConsole` 会把它一起收掉；
/// - 设了 `PDC_KEEP_CONSOLE=1`：想在终端里继续看输出时的逃生门。
pub fn should_detach(has_own_console: bool, keep_console: bool) -> bool {
    !has_own_console && !keep_console
}

#[cfg(windows)]
mod imp {
    use super::{Plan, StdioKind};
    use windows::core::HSTRING;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, GetFileType, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_CHAR, FILE_TYPE_DISK, FILE_TYPE_PIPE,
        OPEN_EXISTING,
    };
    use windows::Win32::System::Console::{
        AttachConsole, FreeConsole, GetConsoleMode, GetConsoleWindow, GetStdHandle,
        SetConsoleCtrlHandler, SetStdHandle, ATTACH_PARENT_PROCESS, CTRL_BREAK_EVENT,
        CTRL_CLOSE_EVENT, CTRL_C_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT, STD_ERROR_HANDLE,
        STD_OUTPUT_HANDLE,
    };

    /// `stdout` 的去向（**必须在 [`adopt_stdio`] 之前调**）。
    pub fn stdout_kind() -> StdioKind {
        // SAFETY: 只查询本进程的标准句柄类型，不解引用、不转移所有权。
        unsafe {
            // 没有句柄：`GetStdHandle` 返回 Err（或空句柄）。双击启动的常态。
            let Ok(handle) = GetStdHandle(STD_OUTPUT_HANDLE) else {
                return StdioKind::Missing;
            };
            if handle.is_invalid() || handle.0.is_null() {
                return StdioKind::Missing;
            }
            // **哨兵 12**：进程从未设置过标准输出时，系统把 `STD_OUTPUT_HANDLE`
            // 这个常量本身（12）当句柄还回来，而对它调 `GetFileType` 会误报成管道。
            // 这一条是 R8 用四种启动方式逐一实测出来的，别删。
            if handle.0 as isize == 12 {
                return StdioKind::Missing;
            }
            if GetFileType(handle) == FILE_TYPE_CHAR {
                // `FILE_TYPE_CHAR` 同时命中控制台与 `NUL`。真正的控制台**能回答**
                // `GetConsoleMode`（Rust 标准库判断「是不是控制台」用的也是它），
                // 而 `NUL` 不能 —— 这一问就是两者的分界线（见 `StdioKind::Null`）。
                let mut mode = Default::default();
                if GetConsoleMode(handle, &mut mode).is_ok() {
                    StdioKind::Console
                } else {
                    StdioKind::Null
                }
            } else if GetFileType(handle) == FILE_TYPE_PIPE {
                StdioKind::Pipe
            } else if GetFileType(handle) == FILE_TYPE_DISK {
                StdioKind::Disk
            } else {
                StdioKind::Other
            }
        }
    }

    /// 本进程是否已经挂着一个控制台。
    pub fn has_own_console() -> bool {
        // SAFETY: 只查询句柄；没有控制台时返回空。
        unsafe { !GetConsoleWindow().0.is_null() }
    }

    /// 按 [`plan`] 的结论改标准流。
    pub fn adopt_stdio(kind: StdioKind) -> Plan {
        let plan = super::plan(has_own_console(), kind);
        // 启动方式只有一次机会能观察到：「被终端带走」的所有排查都从这里开始。
        trace(&format!(
            "stdio kind={} plan={plan:?}",
            kind.name()
        ));
        match plan {
            Plan::Keep => Plan::Keep,
            Plan::AttachParent => {
                // SAFETY: `ATTACH_PARENT_PROCESS` 只影响本进程的控制台挂载。
                let attached = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
                let attach_ok = attached.is_ok();
                let attach_code = attached.as_ref().err().map(|e| e.code().0);
                trace(&format!("attach_parent ok={attach_ok} err={attach_code:?}"));
                if attach_ok {
                    // 父控制台可能**没有**把句柄继承给我们（GUI 子系统的常态），
                    // 所以显式重开一次 `CONOUT$`，两条流都指过去。
                    if let Some(h) = open(r"\\.\CONOUT$") {
                        // SAFETY: h 是刚打开的有效句柄，交给本进程的标准流。
                        unsafe {
                            let _ = SetStdHandle(STD_OUTPUT_HANDLE, h);
                            let _ = SetStdHandle(STD_ERROR_HANDLE, h);
                        }
                        Plan::AttachParent
                    } else {
                        // 挂上了控制台但打不开 `CONOUT$`：退回丢掉输出（不 panic）。
                        discard();
                        Plan::Discard
                    }
                } else {
                    // 没有父控制台（双击）：把两条流接到 NUL。
                    discard();
                    Plan::Discard
                }
            }
            Plan::Discard => {
                discard();
                Plan::Discard
            }
        }
    }

    /// 只把 `stderr` 接到 `NUL`（诊断输出写失败之后由 [`crate::diag`] 调用）。
    pub fn discard_stderr() {
        if let Some(h) = open(r"\\.\NUL") {
            // SAFETY: h 是刚打开的有效句柄，只替换标准错误。
            unsafe {
                let _ = SetStdHandle(STD_ERROR_HANDLE, h);
            }
        }
    }

    /// 开窗之后**主动脱离**启动它的那个控制台（判据见 [`super::should_detach`]）。
    ///
    /// 退出前已经发出的诊断（用法错误、`--startuptime` 人读报告、`--json`）不受影响：
    /// 调用点在首帧之后、消息循环之前。之后若还有人往 `stderr` 写，
    /// [`crate::diag`] 会在第一次写失败后把流重挂到 `NUL`，不会 panic。
    pub fn detach_console() -> bool {
        let own = has_own_console();
        let keep = std::env::var("PDC_KEEP_CONSOLE").is_ok_and(|v| v != "0");
        if !super::should_detach(own, keep) {
            trace(&format!("detach skipped own_console={own} keep={keep}"));
            return false;
        }
        // SAFETY: `FreeConsole` 只改本进程挂在哪条控制台上，不动任何句柄的拥有关系。
        let detached = unsafe { FreeConsole() }.is_ok();
        trace(&format!("detach ok={detached}"));
        detached
    }

    /// 装控制台事件处理器。**只在开窗路径调用一次**（`app::run_window`）。
    ///
    /// # 为什么必须有它（2026-12-10 的实测根因）
    ///
    /// [`adopt_stdio`] 为了「GUI 子系统也能往终端写文字」会 `AttachConsole`
    /// 到父进程的控制台。**副作用是本进程从此是那个控制台的成员**，而 Windows
    /// 对控制台成员的默认处理是：
    ///
    /// | 事件 | 默认处理 |
    /// |---|---|
    /// | 关掉终端窗口/标签页（`CTRL_CLOSE_EVENT`） | 结束进程 |
    /// | 在该终端按 `Ctrl+C` / `Ctrl+Break` | 结束进程 |
    /// | 注销 / 关机 | 结束进程 |
    ///
    /// 在装上处理器之前，这三种都是**静默**的：不弹未保存确认面板
    /// （`WM_CLOSE` 那条链根本没被触发）、不写崩溃报告（它不是崩溃）、
    /// 也不写退出备份 —— 用户看到的就是「窗口自己没了」。
    ///
    /// 实测（本机 0.1.3 安装版，`installer/pdc.cmd` 的 `start /b` 形态）：
    ///
    /// ```text
    /// start /b "" editor.exe             → 关掉那个控制台：进程消失，
    ///                                      window.txt / ime.log 均未改写
    /// start /b "" editor.exe > out.txt   → 关掉那个控制台：进程存活（没有挂上去）
    /// ```
    ///
    /// 装上之后：`Ctrl+C` 被吞掉；关终端 / 注销 / 关机则先请求主线程
    /// 「写备份 + 正常退出」（[`crate::app::request_emergency_quit`]），
    /// 保证「下次启动提示恢复」，而不是「内容凭空消失」。
    pub fn install_console_guard() {
        // SAFETY: 回调是 `extern "system"`，只投一条消息 / 睡一会儿，
        // 不碰任何非线程安全的状态（它在系统创建的另一条线程上跑）。
        unsafe {
            let outcome = SetConsoleCtrlHandler(Some(on_console_event), true);
            trace(&format!("guard installed ok={}", outcome.is_ok()));
        }
    }

    /// 控制台事件回调（系统在**另一条线程**上调用，所以只能碰原子量与消息）。
    unsafe extern "system" fn on_console_event(event: u32) -> windows::core::BOOL {
        use windows::core::BOOL;
        trace(&format!("event {event}"));
        match event {
            CTRL_C_EVENT | CTRL_BREAK_EVENT => {
                // 窗口开着时，终端里的 Ctrl+C 不是「关掉编辑器」的意思 ——
                // 用户多半是在中断那个终端里的**别的**命令。
                // 吞掉它（返回 TRUE = 已处理，系统不再按默认处理结束本进程）。
                crate::crash::breadcrumb("console.ctrl_c_ignored", u64::from(event), 0);
                trace("ctrl+c swallowed");
                BOOL(1)
            }
            CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT => {
                // 终端被关 / 注销 / 关机：系统只给约 5 秒，之后**一定**结束进程。
                // 唯一能做的是请主线程「写备份 + 正常退出」，并在这儿等它做完。
                crate::crash::breadcrumb("console.terminate", u64::from(event), 0);
                crate::app::request_emergency_quit();
                // 主线程写备份通常几十毫秒；留 3 s 给大文件，也在系统预算之内。
                std::thread::sleep(std::time::Duration::from_millis(3000));
                trace("grace window expired");
                BOOL(1)
            }
            _ => BOOL(0),
        }
    }

    /// 把一条控制台事件写进 `%LOCALAPPDATA%\ProjectDocs\log\console.log`。
    ///
    /// # 为什么要落盘
    ///
    /// 控制台事件发生在**另一条线程**上，而那一刻 `stderr` 往往已经不可写
    /// （正在被关的就是它），崩溃报告也不会产生（这既不是崩溃也不是卡死）。
    /// 没有这份日志，「终端一关进程就没了」这件事在事后是完全无迹可寻的 ——
    /// 2026-12-10 排查时就卡在这里。
    ///
    /// `PDC_CONSOLE_LOG=<路径>` 可以改目标文件（验收与单测用；
    /// 与 `PDC_CRASH_DIR` / `PDC_DEBUG_FILE` 同一套约定）。
    ///
    /// 全部失败路径都用 `let _ =`：诊断不许有能力影响主流程。
    pub(crate) fn trace(line: &str) {
        trace_to(log_path().as_deref(), line);
    }

    /// 控制台事件日志的目标文件（`None` = 取不到位置，什么都不写）。
    fn log_path() -> Option<std::path::PathBuf> {
        if let Some(explicit) = std::env::var_os("PDC_CONSOLE_LOG") {
            return Some(std::path::PathBuf::from(explicit));
        }
        let base = std::env::var_os("LOCALAPPDATA")?;
        Some(
            std::path::PathBuf::from(base)
                .join("ProjectDocs")
                .join("log")
                .join("console.log"),
        )
    }

    /// [`trace`] 的实现（路径可注入，于是单测不碰真实的 `%LOCALAPPDATA%`）。
    pub(super) fn trace_to(path: Option<&std::path::Path>, line: &str) {
        let Some(path) = path else { return };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        else {
            return;
        };
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        use std::io::Write as _;
        let _ = writeln!(file, "{ms} pid={} {line}", std::process::id());
    }

    /// 把 `stdout` / `stderr` 接到 `NUL`。
    fn discard() {
        if let Some(h) = open(r"\\.\NUL") {
            // SAFETY: h 是刚打开的有效句柄，交给本进程的标准流。
            unsafe {
                let _ = SetStdHandle(STD_OUTPUT_HANDLE, h);
                let _ = SetStdHandle(STD_ERROR_HANDLE, h);
            }
        }
    }

    /// 只读写的打开（`CreateFileW` 的最小包装）。
    ///
    /// 返回的句柄**故意泄漏**：它被交给 `SetStdHandle`，生命周期等于进程 ——
    /// 关掉它会让后续每个 `println!` 都写到一个已关闭的句柄上。
    fn open(path: &str) -> Option<HANDLE> {
        let wide = HSTRING::from(path);
        // SAFETY: 只读路径字符串（NUL 结尾由 HSTRING 保证），无别名冲突。
        let h = unsafe {
            CreateFileW(
                &wide,
                FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .ok()?;
        if h.is_invalid() {
            None
        } else {
            Some(h)
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{Plan, StdioKind};

    /// 非 Windows：没有控制台窗口这回事，恒 `Console`（行为与批次 1c 之前一致）。
    pub fn stdout_kind() -> StdioKind {
        StdioKind::Console
    }

    /// 非 Windows：永远没有「控制台子系统」这一说，但也不需要借。
    pub fn has_own_console() -> bool {
        true
    }

    /// 非 Windows：什么都不做。
    pub fn adopt_stdio(_kind: StdioKind) -> Plan {
        Plan::Keep
    }

    /// 非 Windows：没有控制台事件这回事。
    pub fn install_console_guard() {}

    /// 非 Windows：没有「控制台成员」这回事，不需要脱离。
    pub fn detach_console() -> bool {
        false
    }

    /// 非 Windows：没有 `NUL` 设备。
    pub fn discard_stderr() {}

    /// 非 Windows：没有控制台事件。
    pub(crate) fn trace(_line: &str) {}
}

pub use imp::adopt_stdio;
pub use imp::detach_console;
pub use imp::discard_stderr;
pub use imp::install_console_guard;
pub use imp::stdout_kind;
pub(crate) use imp::trace;

#[cfg(test)]
mod tests;


