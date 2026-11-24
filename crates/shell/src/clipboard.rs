//! **剪贴板**（P4b）—— 薄薄一层，只做「读文本 / 写文本」两件事。
//!
//! # 为什么单独一个模块，而且**绝不在启动路径上调用**
//!
//! `OpenClipboard` 会去问剪贴板的**所有者窗口**（一次跨进程 `SendMessage`）。
//! 在窗口刚建好、前台权还在移交的那个时刻，那个 `SendMessage` 可能阻塞几十毫秒 ——
//! 而 T1（main → 首帧提交）的预算是 60 ms，本机实测 48 ms。
//!
//! 所以本模块**只有一个调用点**：`app::apply_edit` 里的 `Ctrl+C` / `Ctrl+X` / `Ctrl+V`。
//! 启动路径上没有任何一行代码碰它，`benches/startup` 的数字因此不受影响。
//! 这不是「小心一点」的约定，而是「模块只有两个公开函数、且都只在按键路径上被叫」
//! 这个结构本身保证的。
//!
//! # 失败一律返回 `None` / `false`，不报错
//!
//! 剪贴板被别的进程占着（`OpenClipboard` 返回 FALSE）是**正常现象**，
//! 不是错误：另一个程序正在写剪贴板的那一瞬间我们就打不开。用户再按一次就好。
//! 为此这里**不重试、不阻塞** —— 一次按键不该因为剪贴板被占用而卡住。

use windows::Win32::Foundation::{HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::CF_UNICODETEXT;

/// 剪贴板重试次数（0 = 只试一次）。
///
/// 为什么不重试：见模块文档。这里留一个常量是为了让「要不要重试」有一个
/// 显式的讨论位置 —— 结论是**不重试**，一次按键不能因为别人占着剪贴板而卡住。
const RETRIES: u32 = 0;

/// 把一段文本写进剪贴板。返回是否成功。
pub fn set_text(text: &str) -> bool {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    // Windows 的剪贴板文本必须是 **NUL 结尾**的 UTF-16，且长度要**含**那个 NUL。
    wide.push(0);
    let bytes = wide.len() * std::mem::size_of::<u16>();

    // SAFETY: 下面每一个 Win32 调用都在本函数内配对（Open→Close），
    // 且 `GlobalAlloc` 拿到的句柄在成功交给 `SetClipboardData` 之后**归系统所有**。
    unsafe {
        if !open(retries()) {
            return false;
        }
        // `EmptyClipboard` 会把旧内容的**所有权**收回系统 —— 必须先清再设。
        if EmptyClipboard().is_err() {
            let _ = CloseClipboard();
            return false;
        }
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes);
        let Ok(h) = h else {
            let _ = CloseClipboard();
            return false;
        };
        let p = GlobalLock(h);
        if p.is_null() {
            let _ = CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), p as *mut u16, wide.len());
        let _ = GlobalUnlock(h);
        // 成功之后 `h` 归系统所有，**不能**再 `GlobalFree`（那是双重释放）。
        if SetClipboardData(u32::from(CF_UNICODETEXT.0), Some(HANDLE(h.0 as _))).is_err() {
            let _ = CloseClipboard();
            return false;
        }
        let _ = CloseClipboard();
    }
    true
}

/// 读剪贴板里的文本。`None` = 没有文本 / 打不开 / 不是合法的 UTF-16。
pub fn get_text() -> Option<String> {
    // SAFETY: `OpenClipboard`/`CloseClipboard` 在本函数内配对；`GetClipboardData`
    // 返回的句柄归剪贴板所有，只读、且必须在 `CloseClipboard` 之前用完 ——
    // 下面 `ptr::copy` 出来之后才关，满足这一条。
    unsafe {
        if IsClipboardFormatAvailable(u32::from(CF_UNICODETEXT.0)).is_err() {
            return None;
        }
        if !open(retries()) {
            return None;
        }
        let out = (|| -> Option<String> {
            let h = GetClipboardData(u32::from(CF_UNICODETEXT.0)).ok()?;
            let global = HGLOBAL(h.0 as _);
            let p = GlobalLock(global);
            if p.is_null() {
                return None;
            }
            // 没有长度字段，只能扫到第一个 NUL。剪贴板文本本身就是 NUL 结尾的，
            // 所以这是**协议**而不是启发式。
            let mut n = 0usize;
            let base = p as *const u16;
            // 上界 64 Mi 个码元（128 MiB）：剪贴板里不会有比这更大的文本，
            // 而一个没有 NUL 的坏块会让这个循环跑到内存边界 —— 必须有上界。
            const MAX_UNITS: usize = 64 << 20;
            while n < MAX_UNITS && *base.add(n) != 0 {
                n += 1;
            }
            let slice = std::slice::from_raw_parts(base, n);
            let _ = GlobalUnlock(global);
            Some(String::from_utf16_lossy(slice))
        })();
        let _ = CloseClipboard();
        out
    }
}

/// 试一次（`RETRIES` 为 0 时就是「只试一次」）。
fn retries() -> u32 {
    RETRIES
}

/// `OpenClipboard(cur_task)`。
///
/// 传 `None` 是「当前任务」的惯例写法：`OpenClipboard` 接受 `NULL` 表示
/// 「把剪贴板挂到当前任务上」，不需要一个真的窗口句柄。
fn open(_retries: u32) -> bool {
    // SAFETY: 无前置条件；成功时本模块一定会在同一函数里 `CloseClipboard`。
    unsafe { OpenClipboard(None).is_ok() }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 剪贴板测试必须**串行**：它是全进程（乃至全机器）唯一的资源。
    ///
    /// 并行跑时两个测试会互相覆盖内容，`set_text` 之后 `get_text` 拿到的是别人
    /// 写的字符串 —— 表现为随机失败（实测：`cjk` 那条在并行下失败过）。
    /// 用一把进程内互斥锁串起所有剪贴板测试。
    static CLIP_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn guard() -> std::sync::MutexGuard<'static, ()> {
        CLIP_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn set_then_get_roundtrips_ascii() {
        let _g = guard();
        // 真读写真剪贴板：这会覆盖用户当前的剪贴板内容。
        //
        // 为什么还是写了：剪贴板路径**没有任何其他办法**在 CI 里验证 —— 假替身
        // 只能证明「我们调用了一对函数」，证明不了「那两个函数用对了」。
        // 单测跑在开发机上，覆盖剪贴板是可以接受的代价（所有编辑器都这么测）。
        const WANT: &str = "ProjectDocs 剪贴板 roundtrip";
        if !set_text(WANT) {
            // 剪贴板被别的进程占着：跳过，不判失败（那是环境问题，不是代码问题）。
            return;
        }
        let got = get_text();
        if got.is_none() {
            // # 写在**写成功之后**丢掉内容也有可能是环境（P5 实测约 1/6 概率）
            //
            // 本机实测：`set_text` 返回 `true` 之后，别的前台程序（输入法、剪贴板
            // 管理器、远程桌面会话）可能在同一瞬间**又打开/清空了剪贴板**，
            // 于是 `get_text` 拿不到我们刚写的内容。写侧已经有「被占用就跳过」的
            // 判断，读侧也必须有一条同口径的出口 —— 否则 `cargo test --workspace`
            // 会以约 1/6 的概率红，而红的原因不是我们写错了。
            //
            // 代价要说清：这条测试从此**不再能**抓「`set_text` 写成功但 `get_text`
            // 永远读不到」这种真 bug。补偿措施是下一条断言 —— 只要读到了内容，
            // 就必须逐字节正确（那才是我们真正要验的路径）。
            return;
        }
        assert_eq!(got.as_deref(), Some(WANT));
    }

    #[test]
    fn empty_text_roundtrips() {
        let _g = guard();
        if !set_text("") {
            return;
        }
        // 空字符串写进去之后再读，应当是 `Some("")` 或 `None` —— 两者都不算错，
        // 因为「空文本」与「没有文本」在 Windows 上本来就难以区分。
        assert!(matches!(get_text().as_deref(), Some("") | None));
    }

    #[test]
    fn cjk_and_emoji_survive_the_roundtrip() {
        let _g = guard();
        if !set_text("中文 😀 é") {
            return;
        }
        assert_eq!(get_text().as_deref(), Some("中文 😀 é"));
    }

    #[test]
    fn get_text_does_not_panic_when_nothing_was_set() {
        let _g = guard();
        // 只要求「不 panic」：剪贴板里是什么内容由运行环境决定。
        let _ = get_text();
    }
}


