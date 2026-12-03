//! **宿主 ↔ 页面**的白名单消息与双页同步的防打架状态机（纯逻辑）。
//!
//! # 一、为什么不是 JSON
//!
//! 页面里没有可用的脚本（CSP `script-src 'none'`），唯一的脚本是宿主用
//! `AddScriptToExecuteOnDocumentCreated` 注入的那一段（`WebView2` 的宿主注入不受
//! 页面 CSP 约束，`wry` 自己的 IPC 桥就是这么工作的）。既然消息**只由我们自己
//! 生成**，格式就是一条约定，不需要一个 JSON 解析器 —— 少一个依赖，也少一类
//! 「解析器把半截输入当合法」的边界。
//!
//! | 消息 | 含义 |
//! |---|---|
//! | `pdc:ready` | 注入脚本跑起来了（IPC 通道可用） |
//! | `pdc:esc` | 页面上按了 `Esc`（预览焦点在 WebView 里，父窗口收不到这条键） |
//! | `pdc:nav:back` / `pdc:nav:forward` | **切片 G3**：页面上按了 `Alt+←` / `Alt+→`（纯预览页翻页） |
//! | `pdc:scroll:<行号>:<百分比>` | 视口顶部第一个有 `data-source-line` 的块 |
//! | 其它 | **丢弃**（白名单之外，一个字节都不解释） |
//!
//! # 二、双页同步的「不打架」
//!
//! 两侧都可能发起滚动：正文滚 → 预览跟；预览滚 → 正文跟。若两边都无条件跟随，
//! 一次同步会触发对侧的回流消息，再触发回来 —— 用户看到的是画面抖。
//!
//! [`SyncGuard`] 的规则只有一条：**刚由正文发起的那次（≤ [`ECHO_MS`] 毫秒内）
//! 从页面回来的滚动消息一律忽略**。时间窗而不是「一个布尔」，是因为页面的滚动
//! 事件是**异步**的（下一帧才派发），布尔会在消息到达前就被清掉。
//!
//! # 红法
//!
//! | 想让什么红 | 怎么做 |
//! |---|---|
//! | 「白名单收任意消息」 | 删掉 [`parse`] 里的 `match`，改成 `Some(UiEvent::Escape)` |
//! | 「同步会打架」 | 把 [`SyncGuard::accept_preview_scroll`] 的窗口判断改成恒 `true` |

use std::time::{Duration, Instant};

/// 正文 → 预览之后，忽略页面回来的滚动消息的时间窗。
pub const ECHO_MS: u64 = 350;

/// 宿主注入脚本（页面里唯一会执行的东西）。
///
/// 它做四件事：报告「通道就绪」、把 `Esc` 转成 IPC、把 `Alt+←` / `Alt+→` 转成
/// IPC（**切片 G3**：焦点在 WebView 里时父窗口收不到这两个组合键），把「视口首块
/// 的行号」按 [`ECHO_MS`] 的节流发回来。**不读文档内容、不发网络请求、不改 DOM**。
pub const INIT_SCRIPT: &str = r#"
(function () {
  function post(m) { try { window.ipc.postMessage(m); } catch (e) {} }
  post('pdc:ready');
  document.addEventListener('keydown', function (e) {
    if (e.key === 'Escape') { post('pdc:esc'); e.preventDefault(); return; }
    if (e.altKey && !e.ctrlKey && !e.shiftKey) {
      if (e.key === 'ArrowLeft') { post('pdc:nav:back'); e.preventDefault(); }
      else if (e.key === 'ArrowRight') { post('pdc:nav:forward'); e.preventDefault(); }
    }
  }, true);
  var pending = null;
  window.addEventListener('scroll', function () {
    if (pending) { return; }
    pending = setTimeout(function () {
      pending = null;
      var els = document.querySelectorAll('[data-source-line]');
      var line = 0;
      for (var i = 0; i < els.length; i++) {
        var r = els[i].getBoundingClientRect();
        if (r.bottom > 8) {
          var l = parseInt(els[i].getAttribute('data-source-line'), 10);
          if (!isNaN(l)) { line = l; }
          break;
        }
      }
      var doc = document.documentElement;
      var max = (doc.scrollHeight - window.innerHeight) || 1;
      var ratio = Math.max(0, Math.min(1, window.scrollY / max));
      post('pdc:scroll:' + line + ':' + Math.round(ratio * 100));
    }, 80);
  }, { passive: true });
})();
"#;

/// 生成「把预览滚到源码第 `line` 行」的脚本（正文 → 预览）。
///
/// 用 `[data-source-line]` 反向查：找**最后一个**行号 ≤ `line` 的块，把它滚到顶部。
/// 找不到（`line` 在第一块之前）就滚到顶。
pub fn scroll_to_line_script(line: u64) -> String {
    format!(
        "(function(){{var n={line};var els=document.querySelectorAll('[data-source-line]');\
         var best=null;for(var i=0;i<els.length;i++){{var l=parseInt(els[i].getAttribute(\
         'data-source-line'),10);if(isNaN(l))continue;if(l<=n){{best=els[i];}}else{{break;}}}}\
         if(!best){{window.scrollTo(0,0);return;}}\
         var y=best.getBoundingClientRect().top+window.scrollY-8;\
         window.scrollTo(0,y<0?0:y);}})();"
    )
}

/// 页面 → 宿主的一条消息（白名单）。
#[derive(Debug, Clone, PartialEq)]
pub enum UiEvent {
    /// 注入脚本跑起来了。
    Ready,
    /// 页面上按了 `Esc`。
    Escape,
    /// **切片 G3**：页面上按了 `Alt+←`（纯预览页后退一页）。
    Back,
    /// **切片 G3**：页面上按了 `Alt+→`（纯预览页前进一页）。
    Forward,
    /// 预览滚到了某一块：源码行号（1 基，0 = 没找到）与滚动比例（0–100）。
    Scroll {
        /// `data-source-line` 的值（0 表示这一屏没有块）。
        line: u64,
        /// 滚动比例（0–100）。
        percent: u8,
    },
}

/// 解析一条 IPC 消息（白名单之外返回 `None`，调用方只做计数）。
pub fn parse(body: &str) -> Option<UiEvent> {
    let body = body.trim();
    if body == "pdc:ready" {
        return Some(UiEvent::Ready);
    }
    if body == "pdc:esc" {
        return Some(UiEvent::Escape);
    }
    if body == "pdc:nav:back" {
        return Some(UiEvent::Back);
    }
    if body == "pdc:nav:forward" {
        return Some(UiEvent::Forward);
    }
    let rest = body.strip_prefix("pdc:scroll:")?;
    let (line, percent) = rest.split_once(':')?;
    let line: u64 = line.parse().ok()?;
    let percent: u32 = percent.parse().ok()?;
    Some(UiEvent::Scroll {
        line,
        percent: percent.min(100) as u8,
    })
}

/// 双页同步的防打架状态机（两侧各自记录「最近一次发起」）。
#[derive(Debug, Clone, Copy)]
pub struct SyncGuard {
    /// 最近一次「正文 → 预览」的时刻。
    last_from_source: Option<Instant>,
    /// 最近一次「预览 → 正文」的时刻。
    last_from_preview: Option<Instant>,
}

impl SyncGuard {
    /// 空状态（没有任何同步发生过）。
    pub const fn new() -> Self {
        Self {
            last_from_source: None,
            last_from_preview: None,
        }
    }

    /// 正文刚滚动，已把预览滚到对应块。
    pub fn note_source_scroll(&mut self, now: Instant) {
        self.last_from_source = Some(now);
    }

    /// 页面报告了一次滚动：是不是**用户**在预览上滚（而不是刚才同步的回声）。
    pub fn accept_preview_scroll(&mut self, now: Instant) -> bool {
        if let Some(at) = self.last_from_source {
            if now.duration_since(at) <= Duration::from_millis(ECHO_MS) {
                // 回声：忽略，但**刷新**时间窗 —— 页面可能连续发好几条。
                return false;
            }
        }
        self.last_from_preview = Some(now);
        true
    }

    /// 预览刚把正文拉过去（之后正文的滚动事件不该再反过来带动预览）。
    pub fn note_preview_applied(&mut self, now: Instant) {
        self.last_from_preview = Some(now);
    }

    /// 正文滚动时，要不要把预览也带过去（页面刚发起过就暂缓一次）。
    pub fn accept_source_scroll(&mut self, now: Instant) -> bool {
        if let Some(at) = self.last_from_preview {
            if now.duration_since(at) <= Duration::from_millis(ECHO_MS) {
                return false;
            }
        }
        true
    }
}

impl Default for SyncGuard {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_whitelist_parses_exactly_its_own_messages() {
        assert_eq!(parse("pdc:ready"), Some(UiEvent::Ready));
        assert_eq!(parse("pdc:esc"), Some(UiEvent::Escape));
        // **切片 G3**：WebView 有焦点时的翻页组合键。
        assert_eq!(parse("pdc:nav:back"), Some(UiEvent::Back));
        assert_eq!(parse("pdc:nav:forward"), Some(UiEvent::Forward));
        assert_eq!(
            parse("pdc:scroll:42:73"),
            Some(UiEvent::Scroll {
                line: 42,
                percent: 73
            })
        );
        assert_eq!(
            parse("pdc:scroll:0:0"),
            Some(UiEvent::Scroll { line: 0, percent: 0 })
        );
        // 白名单之外：一个都不解释。
        assert_eq!(parse("{\"t\":\"x\"}"), None);
        assert_eq!(parse("pdc:scroll:abc:1"), None);
        assert_eq!(parse("pdc:scroll:1"), None);
        assert_eq!(parse("pdc:nav:up"), None);
        assert_eq!(parse(""), None);
        // 百分比夹到 0–100。
        assert_eq!(
            parse("pdc:scroll:1:999"),
            Some(UiEvent::Scroll {
                line: 1,
                percent: 100
            })
        );
    }

    #[test]
    fn a_source_scroll_echo_from_the_page_is_ignored() {
        let mut guard = SyncGuard::new();
        let t0 = Instant::now();
        assert!(guard.accept_preview_scroll(t0), "第一次页面滚动是用户发起的");
        guard.note_source_scroll(t0);
        assert!(!guard.accept_preview_scroll(t0), "同一次同步的回声必须忽略");
        assert!(
            !guard.accept_preview_scroll(t0 + Duration::from_millis(ECHO_MS - 1)),
            "时间窗之内都算回声"
        );
        assert!(
            guard.accept_preview_scroll(t0 + Duration::from_millis(ECHO_MS + 1)),
            "时间窗之后是用户的新滚动"
        );
    }

    #[test]
    fn a_preview_driven_source_scroll_does_not_bounce_back_immediately() {
        let mut guard = SyncGuard::new();
        let t0 = Instant::now();
        guard.note_preview_applied(t0);
        assert!(!guard.accept_source_scroll(t0), "刚由预览拉过来的正文不再带动预览");
        assert!(guard.accept_source_scroll(t0 + Duration::from_millis(ECHO_MS + 1)));
    }

    #[test]
    fn the_scroll_script_uses_data_source_lines() {
        let js = scroll_to_line_script(120);
        assert!(js.contains("data-source-line"), "{js}");
        assert!(js.contains("n=120"), "{js}");
        assert!(js.contains("scrollTo"), "{js}");
    }

    #[test]
    fn the_init_script_is_read_only_and_reports_readiness() {
        assert!(INIT_SCRIPT.contains("pdc:ready"));
        assert!(INIT_SCRIPT.contains("pdc:esc"));
        assert!(INIT_SCRIPT.contains("data-source-line"));
        // **切片 G3**：Alt+← / Alt+→ 由页面转成 IPC（WebView 有焦点时父窗口收不到）。
        assert!(INIT_SCRIPT.contains("pdc:nav:back"));
        assert!(INIT_SCRIPT.contains("pdc:nav:forward"));
        assert!(INIT_SCRIPT.contains("ArrowLeft") && INIT_SCRIPT.contains("ArrowRight"));
        for forbidden in ["fetch(", "XMLHttpRequest", "localStorage", "document.write"] {
            assert!(!INIT_SCRIPT.contains(forbidden), "注入脚本不得包含 {forbidden}");
        }
    }
}
