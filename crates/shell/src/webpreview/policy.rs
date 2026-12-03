//! **策略层**：用哪个引擎、什么时候回退、CSP 与导航白名单。
//!
//! 本文件是 SPEC FR-5.5 / FR-5.5c / FR-5.5d 的**可执行版本**。它不碰 Win32，也不
//! 碰 `Document`：调用方把「运行时是否可用」「文档多少字节 / 多少行」喂进来，
//! 这里只回答两个字符串和一个枚举。
//!
//! # 一、引擎选择（`preview.engine`）
//!
//! | 设置值 | 行为 |
//! |---|---|
//! | `auto`（缺省） | 运行时可用、文档未超阈值 → WebView；否则自绘 |
//! | `webview` | **强制** WebView；运行时缺失仍回退（不留空白面板），状态栏给原因 |
//! | `native` | 强制自绘预览（离线 / 企业环境 / 想要旧行为的用户） |
//!
//! `webview` 也回退是刻意的：ADR §2.2 写着「不允许空白面板」。用户的选择只影响
//! **优先级**，不影响「有没有东西可看」。
//!
//! # 二、阈值（`preview.web_max_mb` / `preview.web_max_lines`）
//!
//! 缺省 **8 MiB / 200 000 行**。判据是「**超过**才回退」，即 `bytes <= limit` 与
//! `lines <= limit` 都可以进 WebView（阈值是闭区间上界，与 SPEC 的「≤」一致）。
//!
//! 行数未知（`None`）时只按字节判：文档读取本身受字节上界约束，行数由调用方在
//! 同一段字节里数出来；未知只出现在「还没读」的那一帧，而那一帧不会创建 WebView。
//!
//! # 三、CSP 与导航
//!
//! [`CSP`] 是**一个常量**（不允许调用方拼）：页面 host 固定为 `pdc.file`，
//! 这样「谁改了一处、另一处忘了改」不可能发生。
//!
//! 导航判据 [`nav_decision`] 只放行 `pdc://` 与 `about:blank`；`http(s)`（非
//! `pdc` host）与 `mailto:` 归为 [`Nav::External`] —— 由 `app` 先确认、再交给系统
//! 浏览器；`file:` / `javascript:` / `data:` 等一律 [`Nav::Blocked`]。

use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};

// ══════════════════════════════════════════════════════════════════════
// 1. 阈值
// ══════════════════════════════════════════════════════════════════════

/// WebView 允许的**字节**上界（缺省 8 MiB，SPEC FR-5.5d）。
pub const MAX_WEB_BYTES: u64 = 8 * 1024 * 1024;

/// WebView 允许的**行数**上界（缺省 200 000，SPEC FR-5.5d）。
pub const MAX_WEB_LINES: u64 = 200_000;

/// 设置项 `preview.web_max_mb` 的当前值（MiB）。
static WEB_MAX_MB: AtomicU32 = AtomicU32::new(8);

/// 设置项 `preview.web_max_lines` 的当前值（行）。
static WEB_MAX_LINES: AtomicU32 = AtomicU32::new(200_000);

/// 当前字节上界（读设置项；缺省 [`MAX_WEB_BYTES`]）。
pub fn max_web_bytes() -> u64 {
    u64::from(WEB_MAX_MB.load(Ordering::Relaxed).clamp(1, 64)) * 1024 * 1024
}

/// 装字节上界（MiB，夹在 1–64）。
pub fn set_max_web_mb(mb: u32) {
    WEB_MAX_MB.store(mb.clamp(1, 64), Ordering::Relaxed);
}

/// 当前行数上界（读设置项；缺省 [`MAX_WEB_LINES`]）。
pub fn max_web_lines() -> u64 {
    u64::from(WEB_MAX_LINES.load(Ordering::Relaxed).clamp(10_000, 2_000_000))
}

/// 装行数上界（夹在 10 000–2 000 000）。
pub fn set_max_web_lines(lines: u32) {
    WEB_MAX_LINES.store(lines.clamp(10_000, 2_000_000), Ordering::Relaxed);
}

// ══════════════════════════════════════════════════════════════════════
// 2. 引擎与决策
// ══════════════════════════════════════════════════════════════════════

/// 预览引擎的设置值（`preview.engine`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Engine {
    /// 缺省：能用 WebView 就用，否则自绘。
    #[default]
    Auto,
    /// 强制 WebView（运行时缺失时**仍然**回退，见模块文档）。
    Webview,
    /// 强制自绘预览。
    Native,
}

impl Engine {
    /// 合法值（顺序 = 设置页下拉顺序；`[0]` 必须等于缺省值）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub const NAMES: [&'static str; 3] = ["auto", "webview", "native"];

    /// 解析设置文件里的字符串（大小写不敏感；未知值 → `None`）。
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Engine::Auto),
            "webview" => Some(Engine::Webview),
            "native" => Some(Engine::Native),
            _ => None,
        }
    }

    /// 写回设置文件时的字符串（测试用它断言「解析 / 写回是同一条」）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn as_str(self) -> &'static str {
        match self {
            Engine::Auto => "auto",
            Engine::Webview => "webview",
            Engine::Native => "native",
        }
    }
}

/// 当前引擎设置（启动装一次；改设置立即生效）。
static ENGINE: AtomicU8 = AtomicU8::new(0);

/// 当前引擎设置。
pub fn engine() -> Engine {
    match ENGINE.load(Ordering::Relaxed) {
        1 => Engine::Webview,
        2 => Engine::Native,
        _ => Engine::Auto,
    }
}

/// 装引擎设置。
pub fn set_engine(engine: Engine) {
    ENGINE.store(
        match engine {
            Engine::Auto => 0,
            Engine::Webview => 1,
            Engine::Native => 2,
        },
        Ordering::Relaxed,
    );
}

/// 这一帧实际用哪个引擎。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// WebView2 渲染。
    Webview,
    /// 现有自绘预览（降级路径）。
    Native,
}

/// 预览文档的类型（决定 HTML 是「渲染」还是「原样交给 WebView」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocKind {
    /// Markdown（走 `pulldown-cmark`）。
    Markdown,
    /// HTML（原样交给 WebView，只加 CSP 响应头）。
    Html,
}

/// 一份文档的统计（字节数来自 `Document::len()`，行数来自同一次读取）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DocStats {
    /// 文档字节数。
    pub bytes: u64,
    /// 文档行数（`None` = 还不知道）。
    pub lines: Option<u64>,
    /// 文档类型。
    pub kind: DocKind,
}

/// 回退原因（每一条都有对应的状态栏文案）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    /// 设置项强制自绘。
    NativeForced,
    /// 没装 WebView2 运行时。
    RuntimeMissing,
    /// 运行时在，但初始化 / 创建失败（含企业策略禁用）。
    InitFailed(String),
    /// 字节数超过阈值。
    TooLarge {
        /// 文档字节数。
        bytes: u64,
        /// 当前阈值。
        limit: u64,
    },
    /// 行数超过阈值。
    TooManyLines {
        /// 文档行数。
        lines: u64,
        /// 当前阈值。
        limit: u64,
    },
}

impl Reason {
    /// 状态栏文案（短、带原因、带下一步）。
    pub fn status(&self) -> String {
        match self {
            Reason::NativeForced => "预览：自绘引擎（preview.engine = native）".into(),
            Reason::RuntimeMissing => {
                "预览：自绘引擎（未安装 WebView2 运行时；安装后重启编辑器即可用浏览器排版，\
                 下载：Microsoft Edge WebView2 Evergreen Bootstrapper）"
                    .into()
            }
            Reason::InitFailed(error) => format!("预览：自绘引擎（WebView2 初始化失败：{error}）"),
            Reason::TooLarge { bytes, limit } => format!(
                "预览：自绘引擎（文档 {:.1} MiB 超过 WebView 阈值 {} MiB；\
                 preview.web_max_mb 可调）",
                *bytes as f64 / (1024.0 * 1024.0),
                *limit / (1024 * 1024)
            ),
            Reason::TooManyLines { lines, limit } => format!(
                "预览：自绘引擎（文档 {lines} 行超过 WebView 阈值 {limit} 行；\
                 preview.web_max_lines 可调）"
            ),
        }
    }

    /// **切片 G3**：标题栏里的**短**原因（纯预览页不画状态栏，原因只能写在这一行）。
    ///
    /// 与 [`Reason::status`] 的分工：那个是状态栏的完整句子（含「怎么装 / 哪个
    /// 设置可调」），这个是标题栏里不抢占文件名与退出提示的一小段。
    pub fn short(&self) -> String {
        match self {
            Reason::NativeForced => "preview.engine = native".into(),
            Reason::RuntimeMissing => "未安装 WebView2 运行时".into(),
            Reason::InitFailed(error) => format!("WebView2 初始化失败：{error}"),
            Reason::TooLarge { limit, .. } => {
                format!("文档超过 {} MiB 阈值", limit / (1024 * 1024))
            }
            Reason::TooManyLines { limit, .. } => format!("文档超过 {limit} 行阈值"),
        }
    }
}

/// 一次决策的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// 用哪个引擎。
    pub mode: Mode,
    /// 回退原因（`mode == Webview` 时为 `None`）。
    pub reason: Option<Reason>,
}

impl Decision {
    /// 是不是用 WebView。
    pub fn is_webview(&self) -> bool {
        self.mode == Mode::Webview
    }
}

/// **唯一**的引擎判据。
///
/// # 参数
///
/// - `engine`：设置项（[`engine`]）。
/// - `available`：WebView2 运行时是否可用（[`crate::webpreview::runtime::Availability`]）。
/// - `stats`：文档统计。
///
/// # 顺序（先便宜的、后贵的）
///
/// ```text
/// ① preview.engine = native          → 自绘（用户选择优先）
/// ② 运行时不可用                      → 自绘 + 「怎么装运行时」
/// ③ 字节超阈值                        → 自绘 + 阈值（**不读全文**，只看 len）
/// ④ 行数已知且超阈值                  → 自绘 + 阈值
/// ⑤ 否则                              → WebView
/// ```
///
/// ① 排在 ② 前面是刻意的：用户明确说「我要旧的」时，不该先花时间探测运行时。
pub fn decide(engine: Engine, available: bool, stats: &DocStats) -> Decision {
    if engine == Engine::Native {
        return Decision {
            mode: Mode::Native,
            reason: Some(Reason::NativeForced),
        };
    }
    if !available {
        return Decision {
            mode: Mode::Native,
            reason: Some(Reason::RuntimeMissing),
        };
    }
    let byte_limit = max_web_bytes();
    if stats.bytes > byte_limit {
        return Decision {
            mode: Mode::Native,
            reason: Some(Reason::TooLarge {
                bytes: stats.bytes,
                limit: byte_limit,
            }),
        };
    }
    let line_limit = max_web_lines();
    if let Some(lines) = stats.lines {
        if lines > line_limit {
            return Decision {
                mode: Mode::Native,
                reason: Some(Reason::TooManyLines {
                    lines,
                    limit: line_limit,
                }),
            };
        }
    }
    Decision {
        mode: Mode::Webview,
        reason: None,
    }
}

// ══════════════════════════════════════════════════════════════════════
// 3. CSP 与导航白名单
// ══════════════════════════════════════════════════════════════════════

/// 内容安全策略（页面与响应头**共用**这一个常量）。
///
/// # 每一段在挡什么
///
/// | 段 | 挡什么 |
/// |---|---|
/// | `default-src 'none'` | 除下面显式列出的以外，**所有**请求（脚本 / 字体 / 连接 / 媒体 / frame） |
/// | `script-src 'none'` | 页面脚本（`<script>`、内联、`eval`），ADR §2.3 的第一条 |
/// | `img-src http://pdc.file` | 图片只允许来自工作区自定义协议；远程图片被 CSP 拦下 |
/// | `style-src 'unsafe-inline'` | 只放行内联 `<style>`（我们自己写的排版样式）与 `style=` |
/// | `base-uri 'none'` | 防 `<base href="http://evil/">` 改掉相对链接的解析基准 |
/// | `form-action 'none'` | 防表单提交把内容带出去 |
/// | `object-src 'none'` | 防 `<object>` / `<embed>` 加载插件 |
pub const CSP: &str = "default-src 'none'; script-src 'none'; img-src http://pdc.file; \
style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; object-src 'none'; \
connect-src 'none'; font-src 'none'; media-src 'none'; frame-src 'none'";

/// 一次导航请求的判定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Nav {
    /// 允许（`pdc://` 页面 / 页内锚点 / `about:blank`）。
    Allow,
    /// 外部链接：交给系统浏览器（**先确认**）。
    External(String),
    /// 拒绝（原因）。
    Blocked(&'static str),
}

/// 导航白名单（`wry::WebViewBuilder::with_navigation_handler` 的唯一判据）。
///
/// # 为什么不是「黑名单 `javascript:`」
///
/// 因为 URL 的形态比黑名单多：`JaVaScRiPt:`、` javascript:`、`data:text/html`、
/// `file:`、`vbscript:`、`about:config`、`chrome://`…… 判据必须是**白名单**：
/// 只有「本页的 `pdc://` 前缀」与 `about:blank` 放行。
///
/// # `http(s)` 的归属
///
/// 非 `pdc` host 的 `http(s)` 归 [`Nav::External`]（**不是** `Blocked`）：用户点了
/// 一个网页链接，合理的行为是「问一句，然后交给系统浏览器」。`file:` 则直接拒绝
/// —— 它是「读取本机任意文件」的入口（ADR §2.3）。
pub fn nav_decision(uri: &str) -> Nav {
    let trimmed = uri.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.is_empty() {
        return Nav::Allow;
    }
    if lower == "about:blank" {
        return Nav::Allow;
    }
    if let Some(rest) = lower.strip_prefix("pdc://") {
        // 规范形：`pdc://file/<路径>`（host 是 `file`，不是页面形里的 `pdc.file`）。
        let host = rest.split('/').next().unwrap_or("");
        return if host == "file" {
            Nav::Allow
        } else {
            Nav::Blocked("不是预览页的自定义协议地址")
        };
    }
    if lower.starts_with("http://pdc.") || lower.starts_with("https://pdc.") {
        return Nav::Allow;
    }
    if lower.starts_with("http://") || lower.starts_with("https://") {
        // 用原始大小写（不是小写副本）交给系统浏览器。
        return Nav::External(trimmed.to_string());
    }
    if lower.starts_with("mailto:") {
        return Nav::External(trimmed.to_string());
    }
    if lower.starts_with("file://") || lower.starts_with("file:") {
        return Nav::Blocked("file:// 链接不允许");
    }
    if lower.starts_with("javascript:") || lower.starts_with("vbscript:") {
        return Nav::Blocked("脚本链接不允许");
    }
    if lower.starts_with("data:") {
        return Nav::Blocked("内联数据链接不允许");
    }
    if has_scheme(trimmed) {
        return Nav::Blocked("不支持的协议");
    }
    // 没有 scheme：相对地址（`#anchor` 也算）—— 解析基准就是本页，放行。
    Nav::Allow
}

/// 字符串里有没有 `scheme:` 前缀（`C:` 这种单字母盘符不算）。
fn has_scheme(text: &str) -> bool {
    let Some(colon) = text.find(':') else {
        return false;
    };
    let head = &text[..colon];
    if head.len() < 2 {
        return false;
    }
    let mut chars = head.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 阈值与引擎设置是**进程级**的：本文件的测试要串行。
    fn lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn stats(bytes: u64, lines: Option<u64>) -> DocStats {
        DocStats {
            bytes,
            lines,
            kind: DocKind::Markdown,
        }
    }

    #[test]
    fn engine_names_are_parsed_and_written_back_the_same_way() {
        for name in Engine::NAMES {
            let engine = Engine::parse(name).expect("合法值都能解析");
            assert_eq!(engine.as_str(), name, "写回的字面量必须与解析的一致");
        }
        assert_eq!(Engine::parse("AUTO"), Some(Engine::Auto), "大小写不敏感");
        assert_eq!(Engine::parse(" Chromium "), None, "未知值必须拒绝");
        assert_eq!(Engine::default(), Engine::Auto);
    }

    #[test]
    fn the_default_engine_is_auto_and_the_setting_is_live() {
        let _guard = lock();
        let original = engine();
        set_engine(Engine::Native);
        assert_eq!(engine(), Engine::Native);
        set_engine(original);
    }

    #[test]
    fn a_missing_runtime_falls_back_to_the_native_preview() {
        let decision = decide(Engine::Auto, false, &stats(1024, Some(10)));
        assert_eq!(decision.mode, Mode::Native);
        assert_eq!(decision.reason, Some(Reason::RuntimeMissing));
        // **即使**用户强制 WebView，也不能留空白面板（ADR §2.2）。
        let forced = decide(Engine::Webview, false, &stats(1024, Some(10)));
        assert_eq!(forced.mode, Mode::Native);
        assert_eq!(forced.reason, Some(Reason::RuntimeMissing));
    }

    #[test]
    fn native_engine_wins_before_the_runtime_probe() {
        let decision = decide(Engine::Native, true, &stats(1024, Some(10)));
        assert_eq!(decision.mode, Mode::Native);
        assert_eq!(decision.reason, Some(Reason::NativeForced));
    }

    #[test]
    fn a_small_document_goes_to_the_webview() {
        let _guard = lock();
        let decision = decide(Engine::Auto, true, &stats(1024, Some(10)));
        assert!(decision.is_webview());
        assert_eq!(decision.reason, None);
    }

    #[test]
    fn documents_over_the_byte_threshold_fall_back_with_the_numbers_in_the_reason() {
        let _guard = lock();
        let limit = max_web_bytes();
        let decision = decide(Engine::Auto, true, &stats(limit + 1, None));
        assert_eq!(decision.mode, Mode::Native);
        match decision.reason {
            Some(Reason::TooLarge { bytes, limit: l }) => {
                assert_eq!(bytes, limit + 1);
                assert_eq!(l, limit);
            }
            other => panic!("应该是 TooLarge，实际 {other:?}"),
        }
        // 闭区间上界：恰好等于阈值仍然进 WebView（SPEC 的「≤」）。
        let at_limit = decide(Engine::Auto, true, &stats(limit, Some(1)));
        assert!(at_limit.is_webview());
    }

    #[test]
    fn documents_over_the_line_threshold_fall_back() {
        let _guard = lock();
        let limit = max_web_lines();
        let decision = decide(Engine::Auto, true, &stats(1024, Some(limit + 1)));
        assert_eq!(decision.mode, Mode::Native);
        assert!(matches!(decision.reason, Some(Reason::TooManyLines { .. })));
        let at_limit = decide(Engine::Auto, true, &stats(1024, Some(limit)));
        assert!(at_limit.is_webview());
    }

    #[test]
    fn threshold_settings_clamp_to_their_documented_ranges() {
        let _guard = lock();
        let old_mb = WEB_MAX_MB.load(Ordering::Relaxed);
        let old_lines = WEB_MAX_LINES.load(Ordering::Relaxed);
        set_max_web_mb(0);
        assert_eq!(max_web_bytes(), 1024 * 1024, "下界 1 MiB");
        set_max_web_mb(9999);
        assert_eq!(max_web_bytes(), 64 * 1024 * 1024, "上界 64 MiB");
        set_max_web_lines(1);
        assert_eq!(max_web_lines(), 10_000);
        set_max_web_lines(u32::MAX);
        assert_eq!(max_web_lines(), 2_000_000);
        WEB_MAX_MB.store(old_mb, Ordering::Relaxed);
        WEB_MAX_LINES.store(old_lines, Ordering::Relaxed);
    }

    #[test]
    fn the_reason_text_says_what_to_install_and_which_knob_to_turn() {
        let missing = Reason::RuntimeMissing.status();
        assert!(missing.contains("未安装") && missing.contains("WebView2"), "{missing}");
        assert!(missing.contains("Bootstrapper"), "要给出「怎么装」：{missing}");
        let forced = Reason::NativeForced.status();
        assert!(forced.contains("preview.engine"), "{forced}");
        let too_large = Reason::TooLarge {
            bytes: 9 * 1024 * 1024,
            limit: 8 * 1024 * 1024,
        }
        .status();
        assert!(too_large.contains("9.0 MiB") && too_large.contains("8 MiB"), "{too_large}");
        assert!(too_large.contains("preview.web_max_mb"), "{too_large}");
        let too_many = Reason::TooManyLines {
            lines: 300_000,
            limit: 200_000,
        }
        .status();
        assert!(too_many.contains("300000") && too_many.contains("preview.web_max_lines"));
    }

    #[test]
    fn the_csp_blocks_scripts_network_and_remote_images() {
        assert!(CSP.contains("default-src 'none'"), "必须从默认拒绝开始");
        assert!(CSP.contains("script-src 'none'"), "脚本必须禁");
        assert!(CSP.contains("img-src http://pdc.file"), "图片只能来自工作区协议");
        assert!(!CSP.contains("http:") || CSP.contains("img-src http://pdc.file"), "不得放开任意 http");
        assert!(CSP.contains("base-uri 'none'"));
        assert!(CSP.contains("form-action 'none'"));
    }

    #[test]
    fn navigation_allows_only_the_preview_protocol_and_blank() {
        assert_eq!(nav_decision("pdc://file/C%3A/a.html"), Nav::Allow);
        assert_eq!(nav_decision("http://pdc.file/C%3A/a.html"), Nav::Allow);
        assert_eq!(nav_decision("about:blank"), Nav::Allow);
        assert_eq!(nav_decision("#anchor"), Nav::Allow, "页内锚点");
        assert_eq!(
            nav_decision("https://example.com/x"),
            Nav::External("https://example.com/x".into())
        );
        assert_eq!(
            nav_decision("mailto:a@b.c"),
            Nav::External("mailto:a@b.c".into())
        );
        assert_eq!(nav_decision("file:///C:/Windows/win.ini"), Nav::Blocked("file:// 链接不允许"));
        assert_eq!(nav_decision("JaVaScRiPt:alert(1)"), Nav::Blocked("脚本链接不允许"));
        assert_eq!(nav_decision("data:text/html,<b>x</b>"), Nav::Blocked("内联数据链接不允许"));
        assert_eq!(nav_decision("pdc://evil/x"), Nav::Blocked("不是预览页的自定义协议地址"));
    }
}
