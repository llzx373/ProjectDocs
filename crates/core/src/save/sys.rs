//! 保存路径需要的三个**操作系统级**动作：可用空间、落盘、原子替换。
//!
//! # 为什么在这里，而不是在 `projectdocs-platform`
//!
//! `platform` 已经依赖 `core`（它要用 `CoreError`），再加一条 `core → platform`
//! 会构成 Cargo 的**包级环** —— 那是硬错误，不是风格问题。所以这三个动作留在 core 里，
//! 用 `#[cfg(windows)]` 隔离：
//!
//! | 动作 | `std` 有吗 | 为什么必须下到 Win32 |
//! |---|---|---|
//! | 可用空间 | ❌ | 只能 `GetDiskFreeSpaceExW`。写之前不知道还剩多少，就只能「写到一半才发现」——那正是需求禁止的事 |
//! | 落盘 | ✅ `File::sync_all` | 它在 Windows 上**就是** `FlushFileBuffers`；封装只为把「为什么要落盘」写在保存路径旁边 |
//! | 原子替换 | ❌（`fs::rename` 不会覆盖已存在的目标） | 覆盖式替换要 `ReplaceFileW` / `MoveFileExW(REPLACE_EXISTING｜WRITE_THROUGH)` |
//!
//! 代价是 core 里出现了一处 `unsafe` + Win32 调用。它被收在一个文件里、只暴露三个
//! 函数、且**打开路径一次都不会走到**（`Document::open` 不引用本模块的任何符号）。
//! 非 Windows 构建下本模块编译成存根（`free_space` 返回「取不到」、`replace_file`
//! 走 `fs::rename`），于是 `core::save` 只有一份实现。
//!
//! # 三个函数共同的契约
//!
//! - **不 panic**：失败一律返回 `Err(CoreError)`，错误里带得上路径就带上（中文消息）。
//! - **不改目标文件**：本模块只负责「换上去那一步」；写临时文件的字节是 [`super`] 的事。
//! - 返回值里带**真实数字**（剩余空间、替换方式），让上层能报出可读的原因。

use std::path::Path;

use crate::error::CoreError;

// ── 磁盘空间 ──────────────────────────────────────────────────────────────

/// 磁盘空间快照：`(可用字节数, 总字节数)`。
///
/// 两个都要：只报「可用」时，用户不知道「还差多少」到底差在哪儿；有了总量就能
/// 说「这个卷一共 40 GB，只剩 200 MB」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Space {
    /// 当前用户可用的字节数（受配额限制，所以与「卷剩余」并非总是同一个数）。
    pub free: u64,
    /// 卷总容量（字节）。`0` 表示取不到（某些网络重定向器不给）。
    pub total: u64,
}

/// 查 `path` 所在卷的可用空间。
///
/// # 为什么对**目标文件的父目录**查，而不是对文件本身
///
/// 保存要么写临时文件（同目录）、要么原位写。两种情况消耗的都是**目录所在卷**的空间。
/// 对文件本身查在「文件还不存在」（另存为的新文件）时会失败，对目录查总是能成。
///
/// # 取不到时返回 `Ok(None)` 而不是 `Err`
///
/// 「查不到剩余空间」不该让一次本来能成功的保存失败（UNC 路径、某些虚拟盘）。
/// 调用方据此退化成「不做预检」，而不是拒绝保存 —— 需求要的是「不缺空间时别误报」，
/// 而不是「宁可保存不了」。
#[cfg(windows)]
pub fn free_space(path: &Path) -> Result<Option<Space>, CoreError> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    // 目录本身给它最准确（它会自己往上找卷）；文件路径也可以，
    // 但为了「文件还不存在」这条统一走父目录。
    let dir = if path.is_dir() {
        path.to_path_buf()
    } else {
        match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => std::path::PathBuf::from("."),
        }
    };
    let wide = HSTRING::from(dir.as_os_str());
    let mut free = 0u64;
    let mut total = 0u64;
    // SAFETY: `wide` 是有效的、以 NUL 结尾的 UTF-16 字符串（`HSTRING` 保证）；
    // 两个出参都是栈上 `u64` 的有效指针，`GetDiskFreeSpaceExW` 只写这两处。
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            &wide,
            Some(&mut free),
            Some(&mut total),
            // 第三个出参是「总可用」（与配额无关）；本模块只报配额内可用的那个。
            None,
        )
    };
    match ok {
        Ok(()) => Ok(Some(Space { free, total })),
        Err(_) => Ok(None),
    }
}

/// 非 Windows：没有可移植的「卷剩余空间」查询（`statvfs` 需要 `libc`）。
///
/// 返回 `Ok(None)` 而不是 `Err`：与 Windows 上「取不到」同一个语义 ——
/// 上层退化成「不做预检」，保存本身仍然可以成功。
#[cfg(not(windows))]
pub fn free_space(_path: &Path) -> Result<Option<Space>, CoreError> {
    Ok(None)
}

// ── 顺序写的句柄（`NO_BUFFERING` 优先）─────────────────────────────────────

/// 顺序写整份文件时的块对齐：4096 字节（NTFS 簇大小）。
///
/// `FILE_FLAG_NO_BUFFERING` 要求**偏移与长度**都是这个数的整数倍。实测（本机 NTFS，
/// Windows 11 26300）三条边界，`research/NTFS-SAVE-FEATURES.md` §3.3 有原始数据：
///
/// - 偏移 12345（不对齐）→ 错误码 **87**（`ERROR_INVALID_PARAMETER`）
/// - 长度 100（不对齐）→ **87**
/// - **用户缓冲的地址**不对齐（`Vec<u8>` 的指针 `% 4096 == 64`）→ **照样成功**
///
/// 所以本模块只需要保证「偏移 + 长度」对齐，不必为缓冲地址做额外分配。
pub const WRITE_ALIGN: u64 = 4096;

/// `FILE_FLAG_NO_BUFFERING` 的数值（`winbase.h`）。
///
/// 为什么写死而不是从 `windows` crate 取：`std::os::windows::fs::OpenOptionsExt::custom_flags`
/// 只收一个 `u32`，而这个常量自 Windows NT 起没变过；写死省掉一次 feature 开关。
#[cfg(windows)]
const FILE_FLAG_NO_BUFFERING: u32 = 0x2000_0000;

/// `ERROR_INVALID_PARAMETER`：`NO_BUFFERING` 的对齐要求被违反时的错误码。
const ERROR_INVALID_PARAMETER: i32 = 87;

/// 是不是「对齐要求被违反」这一类错误（用它决定要不要退回缓冲写）。
pub fn is_alignment_error(e: &std::io::Error) -> bool {
    e.raw_os_error() == Some(ERROR_INVALID_PARAMETER)
}

/// 打开一个「从 0 开始顺序写整份文件」的新句柄：**先试 `NO_BUFFERING`，失败退回缓冲**。
///
/// 返回 `(句柄, 是否拿到了 NO_BUFFERING)`。第二条信息必须往上传：只有拿到了
/// `NO_BUFFERING`，调用方才有「尾巴要补齐到 4 KiB 再截断」这件事要做。
///
/// # 为什么值得（实测，1 GiB 顺序写 + 落盘，5 轮交替 A/B）
///
/// | 写侧 | 中位 | 区间 |
/// |---|---|---|
/// | 缓冲 | **1.224 s** | 1.159–1.910 s |
/// | `NO_BUFFERING` | **0.679 s** | 0.657–0.708 s |
///
/// 快 1.8×，而且抖动小得多：缓冲写要把整份数据拷进页缓存、再由惰性写线程搬上盘、
/// 最后等 `FlushFileBuffers` 排空；`NO_BUFFERING` 从同一块用户缓冲直接 DMA 下去。
/// 峰值内存不变（仍然是一块 [`super::WRITE_CHUNK`]），打开路径一行都不经过这里。
///
/// # 为什么必须保留缓冲这条路
///
/// 少数重定向器、加密/压缩过滤器会把 `NO_BUFFERING` 直接拒掉。那时退回缓冲写，
/// 结果一样正确、只是慢一点 —— **保存的正确性不允许依赖一个性能开关**。
#[cfg(windows)]
pub fn create_sequential_write(path: &Path) -> std::io::Result<(std::fs::File, bool)> {
    use std::os::windows::fs::OpenOptionsExt;

    let unbuffered = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .custom_flags(FILE_FLAG_NO_BUFFERING)
        .open(path);
    if let Ok(f) = unbuffered {
        return Ok((f, true));
    }
    let f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)?;
    Ok((f, false))
}

/// 非 Windows：没有 `NO_BUFFERING` 这一说，永远走缓冲。
#[cfg(not(windows))]
pub fn create_sequential_write(path: &Path) -> std::io::Result<(std::fs::File, bool)> {
    let f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)?;
    Ok((f, false))
}

// ── 落盘 ──────────────────────────────────────────────────────────────────

/// 把已写入的字节**真的推到介质上**（`FlushFileBuffers`）。
///
/// # 为什么一定要这一步（NFR-2.2 的核心）
///
/// `write_all` 返回时数据通常只在页缓存里。此时掉电，**文件系统元数据可能已经记录了
/// 新文件名**（`ReplaceFileW` 会先把日志写完），而数据页还没落盘 —— 用户拿到的是一个
/// 长度正确、内容为零的文件。这是比「没保存」更糟的结果：它看起来成功了。
///
/// 所以顺序是死的：写 → flush → 原子替换。三步里少任何一步，「断电不留半成品」
/// 这条要求就不成立。
///
/// 用 `File::sync_all`（它在 Windows 上就是 `FlushFileBuffers`）而不是直接调 Win32：
/// std 的实现已经处理了「句柄无效」之类的边界，且这一层不需要更多控制。
pub fn flush_to_disk(file: &std::fs::File, path: &Path) -> Result<(), CoreError> {
    file.sync_all().map_err(|e| {
        CoreError::io_with_path(
            path.display().to_string(),
            std::io::Error::new(e.kind(), format!("数据未能落盘（FlushFileBuffers 失败）：{e}")),
        )
    })
}

// ── 原子替换 ──────────────────────────────────────────────────────────────

/// 原子替换的方式（返回值里带上它，让上层能报出「用的是哪一条」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaceMode {
    /// `ReplaceFileW`：保留**原文件的**创建时间、ACL、备用数据流、对象 ID。
    ///
    /// 首选。别人（Git、构建系统、文件监听器）看到的是「同一个文件被改写了」，
    /// 而不是「旧文件消失、新文件出现」。
    ReplaceFile,
    /// `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)`。
    ///
    /// 兜底：目标不存在，或 `ReplaceFileW` 失败（跨卷、文件系统不支持、目标是符号链接）。
    /// `MOVEFILE_WRITE_THROUGH` 保证这一步在返回前已经落到磁盘。
    MoveFileEx,
    /// POSIX 的 `fs::rename`（非 Windows 构建）。POSIX 上它本身就是原子的且覆盖目标。
    Rename,
}

impl ReplaceMode {
    /// 稳定名字（诊断与 `--json` 用）。
    pub const fn name(self) -> &'static str {
        match self {
            Self::ReplaceFile => "ReplaceFileW",
            Self::MoveFileEx => "MoveFileExW",
            Self::Rename => "rename",
        }
    }
}

/// 用 `replacement` **原子地**替换 `target`。成功后 `replacement` 不复存在。
///
/// # 为什么必须原子
///
/// 非原子的做法（删掉目标再改名）中间存在一个**目标文件不存在的窗口**。此时掉电、
/// 或别的程序正好在读它（编译器、Git、另一个编辑器），看到的就是「文件没了」。
/// 原子替换保证外部观察者只可能看到**旧内容**或**新内容**。
///
/// # 为什么临时文件必须在同一个目录
///
/// `ReplaceFileW` / `MoveFileExW` 的原子性来自「只改目录项」。跨卷时内核做不到这一点，
/// 只能退化成「复制 + 删除」，那就不再原子了 —— 所以调用方把临时文件写在
/// **目标同目录**，本函数不做任何跨卷的兜底搬运（宁可失败，也不静默退化）。
///
/// 返回实际使用的方式（诊断用）。
#[cfg(windows)]
pub fn replace_file(target: &Path, replacement: &Path) -> Result<ReplaceMode, CoreError> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::{
        MoveFileExW, ReplaceFileW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
        REPLACEFILE_WRITE_THROUGH,
    };

    let target_w = HSTRING::from(target.as_os_str());
    let repl_w = HSTRING::from(replacement.as_os_str());

    // ① `ReplaceFileW`：目标存在时的首选路径。
    //
    // `REPLACEFILE_WRITE_THROUGH` 是这里最关键的一个标志：没有它，替换动作可能
    // 在数据落盘之前就返回 —— 那时掉电留下的是「新文件名 + 零内容」。
    // 参数：目标、替换者、备份名（不要求备份 → None）、标志、两个保留指针。
    // SAFETY: 两个 HSTRING 都是有效且以 NUL 结尾的宽字符串；保留参数传 None；
    // ReplaceFileW 只读这两条路径，失败时返回错误码而不崩溃。
    let r = unsafe {
        ReplaceFileW(
            &target_w,
            &repl_w,
            None,
            REPLACEFILE_WRITE_THROUGH,
            None,
            None,
        )
    };
    if r.is_ok() {
        return Ok(ReplaceMode::ReplaceFile);
    }
    let first = last_error();

    // ② 目标不存在时 `ReplaceFileW` 必然失败（ERROR_FILE_NOT_FOUND）—— 这不是错误，
    //    而是「第一次保存这个路径」。其余失败（卷不同、文件系统不支持、目标被占用）
    //    也一律退回 MoveFileEx：它覆盖更广的情形，且 `MOVEFILE_WRITE_THROUGH`
    //    同样保证落盘。两条都失败时**两个错误码都留下** —— 否则「为什么
    //    ReplaceFileW 不行」这条信息就丢了。
    // SAFETY: 同上，两个路径有效且以 NUL 结尾。
    let r2 = unsafe {
        MoveFileExW(
            &repl_w,
            &target_w,
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if r2.is_ok() {
        return Ok(ReplaceMode::MoveFileEx);
    }
    let second = last_error();
    // 目标不存在与权限问题给出不同的话：前者是「第一次保存」，后者才是真失败。
    let hint = if first == 2 || second == 2
    // ERROR_FILE_NOT_FOUND == 2
    {
        "（目标目录可能已被删除）"
    } else {
        "（可能是权限不足、文件只读、或被其它程序占用）"
    };
    Err(CoreError::io_with_path(
        target.display().to_string(),
        std::io::Error::other(format!(
            "原子替换失败{hint}：ReplaceFileW 错误码 {first}，MoveFileExW 错误码 {second}"
        )),
    ))
}

/// 读 `GetLastError()`。只在判定失败之后调用（有些 API 成功时也会留下陈旧错误码）。
#[cfg(windows)]
fn last_error() -> u32 {
    // SAFETY: GetLastError 无参数、无副作用，任何线程任何时刻都可调用。
    unsafe { windows::Win32::Foundation::GetLastError().0 }
}

/// 非 Windows 的原子替换：`fs::rename` 在 POSIX 上是原子的（且会覆盖目标）。
#[cfg(not(windows))]
pub fn replace_file(target: &Path, replacement: &Path) -> Result<ReplaceMode, CoreError> {
    std::fs::rename(replacement, target).map_err(|e| {
        CoreError::io_with_path(
            target.display().to_string(),
            std::io::Error::new(e.kind(), format!("原子替换失败：{e}")),
        )
    })?;
    Ok(ReplaceMode::Rename)
}

#[cfg(test)]
mod tests;
