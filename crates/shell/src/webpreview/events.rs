//! **页面事件的邮箱**：`wry` 的回调只投一条事件，主线程在消息间隙里取走。
//!
//! # 为什么不是「回调里直接改 `WindowRun`」
//!
//! `wry` 的回调（IPC / 导航 / 下载）运行在**窗口过程期间**，和 `app::wnd_proc`
//! 同一个处境：它们拿不到 `&mut WindowRun`（那在主线程的循环体里）。所以协议与
//! `WM_PDC_IMAGE_READY` 那一族完全一样：
//!
//! ```text
//!   回调（窗口过程期间）        主线程（消息间隙）
//!   ─────────────────────      ─────────────────────────
//!   push 一条 WebEvent     →   take_all() 取走并处理
//!   PostMessage(WM_PDC_WEB_READY)   （下一条消息必醒）
//! ```
//!
//! # 为什么事件要排队而不是合并
//!
//! 合并适合**幂等**的动作（滚动）。这里的事件不是：`Esc`、点外链、下载拦截
//! 各是一次性动作，压成「最后一个」会丢事件。滚动那一类由
//! [`crate::webpreview::ipc::SyncGuard`] 在**语义层**去重，不在邮箱层。
//!
//! # 红法
//!
//! | 想让什么红 | 怎么做 |
//! |---|---|
//! | 「取完不清空」 | 把 [`take_all`] 的 `std::mem::take` 改成 `clone` |
//! | 「活页面计数不降」 | 删掉 `webview_host` 的 `Drop` 里的 [`note_destroyed`] |

use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::Mutex;

/// 窗口过程转给主线程的自定义消息（`WM_APP + 4`；前三号已被快速打开 / 图片 / 文件树占用）。
pub const WM_PDC_WEB_READY: u32 = 0x8000 + 4;

/// 页面发来（或宿主拦下）的一件事。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebEvent {
    /// 注入脚本跑起来了：IPC 通道可用（G2 的双向同步靠它）。
    Ready,
    /// 页面上按了 `Esc`（焦点在 WebView 里，父窗口收不到这条键）。
    Escape,
    /// **切片 G3**：纯预览页里点了本地链接（`pdc://file/…`）—— 由主线程解析、压栈并重渲。
    ///
    /// 导航处理器在纯预览页里**拦下**这类导航（返回 `false`），把 URL 原样送回来：
    /// 直接让页面跳到一个 `text/markdown` 响应会显示成纯文本 / 触发下载，都不是
    /// 「进入目标文档的纯预览页」。
    Local(String),
    /// **切片 G3**：页面上按了 `Alt+←`（后退一页）。
    Back,
    /// **切片 G3**：页面上按了 `Alt+→`（前进一页）。
    Forward,
    /// 预览滚到了某一块。
    Scroll {
        /// `data-source-line` 的值（0 = 这一屏没有块）。
        line: u64,
        /// 滚动比例（0–100）。
        percent: u8,
    },
    /// 点了外部链接：先确认，再交给系统浏览器。
    External(String),
    /// 页面想下载 / 弹窗 —— 被拦下了（状态栏给原因）。
    Blocked(&'static str),
}

/// 待处理事件（窗口过程写、主线程读）。
static EVENTS: Mutex<Vec<WebEvent>> = Mutex::new(Vec::new());

/// 投一条事件（窗口过程期间调用）。
pub fn post(event: WebEvent) {
    EVENTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(event);
}

/// 取走全部事件（主线程调用）。
pub fn take_all() -> Vec<WebEvent> {
    std::mem::take(&mut *EVENTS.lock().unwrap_or_else(|e| e.into_inner()))
}

/// 当前活着的预览 WebView 数量（G4-b：关闭预览必须回到 0）。
static LIVE: AtomicI64 = AtomicI64::new(0);

/// 本进程创建过几个预览 WebView（G4：关闭后不重建，除非用户再次打开）。
static CREATES: AtomicU64 = AtomicU64::new(0);

/// 当前活着的预览 WebView 数量。
pub fn live() -> i64 {
    LIVE.load(Ordering::Relaxed)
}

/// 创建过几个（单调递增）。
pub fn creates() -> u64 {
    CREATES.load(Ordering::Relaxed)
}

/// 记一次创建（`webview_host::WebPreview::create` 的成功路径）。
pub fn note_created() {
    CREATES.fetch_add(1, Ordering::Relaxed);
    LIVE.fetch_add(1, Ordering::Relaxed);
}

/// 记一次销毁（`WebPreview` 的 `Drop`）。
pub fn note_destroyed() {
    LIVE.fetch_sub(1, Ordering::Relaxed);
}

/// 测试用：把计数归零（串行锁由调用方持有）。
#[cfg(test)]
pub(crate) fn reset_counters() {
    LIVE.store(0, Ordering::Relaxed);
    CREATES.store(0, Ordering::Relaxed);
    EVENTS.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// 测试用：**跨模块**串行锁。
///
/// `LIVE` / `CREATES` / `WM_PDC_WEB_READY` 都是进程级静态，而 `cargo test` 默认多线程
/// 跑 —— `webview_host` 的「空父窗口不创建」与这里的计数测试会互相踩。所有读写
/// 计数 / 邮箱的测试都必须先拿这把锁（顺序见 `preview::reads_lock` 那一组）。
#[cfg(test)]
pub(crate) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lock() -> std::sync::MutexGuard<'static, ()> {
        test_lock()
    }

    #[test]
    fn events_are_queued_in_order_and_drained_once() {
        let _guard = lock();
        reset_counters();
        post(WebEvent::Ready);
        post(WebEvent::Escape);
        post(WebEvent::Scroll {
            line: 7,
            percent: 42,
        });
        let taken = take_all();
        assert_eq!(taken.len(), 3, "三条都要在，且保持顺序");
        assert_eq!(taken[0], WebEvent::Ready);
        assert_eq!(taken[1], WebEvent::Escape);
        assert_eq!(
            taken[2],
            WebEvent::Scroll {
                line: 7,
                percent: 42
            }
        );
        assert!(take_all().is_empty(), "取走之后邮箱必须是空的");
    }

    #[test]
    fn live_pages_return_to_zero_after_a_destroy() {
        let _guard = lock();
        reset_counters();
        assert_eq!(live(), 0);
        note_created();
        note_created();
        assert_eq!(live(), 2);
        assert_eq!(creates(), 2);
        note_destroyed();
        note_destroyed();
        assert_eq!(live(), 0, "关闭预览之后不能留下活页面（G4-b）");
        assert_eq!(creates(), 2, "创建次数是单调的");
    }

    #[test]
    fn the_custom_message_does_not_collide_with_the_existing_three() {
        // 前三号在 `app.rs` 里：0x8001 快速打开 / 0x8002 图片 / 0x8003 文件树。
        assert_eq!(WM_PDC_WEB_READY, 0x8004);
    }
}
