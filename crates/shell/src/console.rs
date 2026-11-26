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
        matches!(self, Self::Pipe | Self::Disk)
    }

    /// 诊断用名字（`--stdio-probe` 与单测）。
    pub fn name(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Console => "console",
            Self::Pipe => "pipe",
            Self::Disk => "disk",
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
        AttachConsole, GetConsoleWindow, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS,
        STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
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
                StdioKind::Console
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
        match plan {
            Plan::Keep => Plan::Keep,
            Plan::AttachParent => {
                // SAFETY: `ATTACH_PARENT_PROCESS` 只影响本进程的控制台挂载。
                let ok = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }.is_ok();
                if ok {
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
}

pub use imp::adopt_stdio;
pub use imp::stdout_kind;

#[cfg(test)]
mod tests;


