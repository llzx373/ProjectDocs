//! **WebView2 宿主**（`wry`）：把 `webpreview` 算出来的 HTML 放进预览面板。
//!
//! # 一、边界：本文件**只做接线**
//!
//! | 判据 | 在哪 | 本文件做什么 |
//! |---|---|---|
//! | 什么时候用 WebView | [`crate::webpreview::policy::decide`] | 创建 / 销毁 / 改尺寸 |
//! | 生成什么 HTML | [`crate::webpreview::html`] | 塞进共享缓冲，让页面加载 |
//! | 能访问什么 | [`crate::webpreview::url`] + [`crate::webpreview::policy`] | 自定义协议处理器 + 导航白名单 |
//! | 页面能发什么消息 | [`crate::webpreview::ipc`] | IPC 处理器（白名单之外丢弃） |
//!
//! 于是本文件里没有任何「安全策略」的判断 —— 那些都在纯逻辑模块里被测试钉住。
//!
//! # 二、生命周期（SPEC FR-5.5 / G4）
//!
//! ```text
//!   首次 Ctrl+Shift+V
//!     runtime::probe()                ← 注册表 / 目录（只在这一次）
//!     policy::decide(...)             ← 设置 + 阈值
//!     WebPreview::create(...)         ← CreateCoreWebView2Environment…（几十到几百 ms）
//!   关预览
//!     WebPreview 被 Drop → 控制器销毁、共享 HTML 清空、事件邮箱清空
//! ```
//!
//! 「首次打开预览才创建」不是一句口号：`WindowRun` 里那个 `Option<WebPreview>` 的
//! 唯一写入点是 `app::open_preview`，而启动路径**一次都不碰**它
//! （`the_startup_path_never_reads_anything_for_the_preview` 与
//! `the_startup_path_never_creates_a_webview` 两条断言）。
//!
//! # 三、自定义协议：两种形态的换算在这里
//!
//! `wry` 在 Windows 上把 `pdc://doc/index.html` 改成 `http://pdc.doc/index.html`
//! 去请求，再改回 `pdc://doc/index.html` 交给处理器。所以：
//!
//! | 页面里的 URL | 处理器看到的 | 谁产生 |
//! |---|---|---|
//! | `http://pdc.file/C:/work/a.png` | `pdc://file/C:/work/a.png` | [`crate::webpreview::url::page_url`] |
//! | `http://pdc.doc/index.html` | `pdc://doc/index.html` | 本文件的 `DOC_URL` |
//!
//! 处理器只认这两种 host：`file`（工作区根内只读）与 `doc`（当前这份渲染结果）。
//!
//! # 四、已知边界（如实写）
//!
//! - **注入脚本**（`ipc::INIT_SCRIPT`）是页面里唯一会执行的脚本，用来把 `Esc` 与
//!   滚动位置送回来。它由 WebView2 的 `AddScriptToExecuteOnDocumentCreated` 注入，
//!   不受页面 CSP 约束；页面自己的 `<script>` 仍然被 CSP 拦住。
//! - **用户数据目录试两次**：先 `%LOCALAPPDATA%\ProjectDocs\webview`（安装版唯一可写），
//!   再退到 WebView2 默认目录（exe 旁边）。原因是 `CreateCoreWebView2EnvironmentWithOptions`
//!   在自定义目录上失败时只给 `0x8000FFFF 灾难性故障`，而实测「exe 在 F:、数据目录在
//!   C:」时只有第二次能成功。两次都失败才回退自绘预览。
//! - **共享进程**：WebView2 运行时在关预览后可能保留浏览器进程（`msedgewebview2.exe`），
//!   这是运行时行为，不是本进程能回收的（不计入本进程内存）。
//! - **窗口尺寸**：WebView 是父窗口的子窗口，位置由 `set_bounds` 给；父窗口的
//!   `WM_SIZE` 之后由 `app::refresh_after_resize` 调一次。

#[cfg(windows)]
mod imp {
    use std::borrow::Cow;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
    use wry::raw_window_handle::{
        HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
    };
    use wry::{
        dpi, NewWindowResponse, PermissionResponse, Rect as WryRect, WebContext, WebView,
        WebViewBuilder,
    };

    use crate::preview::Rect;
    use crate::webpreview::events::{self, WebEvent};
    use crate::webpreview::html::Palette;
    use crate::webpreview::{ipc, policy, url};

    /// 当前渲染结果在页面里的地址（处理器只认这一个 `doc` host 路径）。
    const DOC_URL: &str = "pdc://doc/index.html";

    /// 一张本地图片 / HTML 文件的最大字节数（超过就 413，不把内存吃光）。
    pub const MAX_ASSET_BYTES: u64 = 32 * 1024 * 1024;

    /// 渲染结果的共享缓冲（自定义协议处理器读、`navigate_html` 写）。
    struct Shared {
        html: Mutex<Option<Vec<u8>>>,
        roots: Vec<PathBuf>,
        /// **切片 G3**：现在是纯预览页吗（导航处理器据此拦下本地链接）。
        pure: std::sync::atomic::AtomicBool,
        /// **切片 G3**：当前页对应的本地 HTML 文件（`None` = Markdown 的共享缓冲）。
        ///
        /// 导航处理器用它区分「程序自己 `load_url` 的那一页」与「用户点的链接」：
        /// 前者必须放行（否则进入 HTML 文档 / 后退回同一页会被自己拦掉），后者
        /// 变成一条 [`WebEvent::Local`]。
        entry: Mutex<Option<PathBuf>>,
    }

    /// 一次创建所需的全部输入（结构体而不是 8 个位置参数）。
    #[derive(Clone)]
    pub struct CreateParams {
        /// 父窗口句柄（`HWND` 的 `isize` 形式；本模块不导出 Win32 类型）。
        pub parent: isize,
        /// 预览内容区的客户区矩形。
        pub rect: Rect,
        /// 初始 HTML（完整文档，已带 CSP 与主题样式）。
        pub html: Vec<u8>,
        /// 工作区根列表（`pdc://file/…` 只服务它们之内的文件）。
        pub roots: Vec<PathBuf>,
        /// 主题色（背景色用于避免加载前的白闪）。
        pub palette: Palette,
    }

    /// 一个活着的预览 WebView。
    pub struct WebPreview {
        webview: WebView,
        shared: Arc<Shared>,
        rect: Rect,
    }

    impl WebPreview {
        /// 创建 WebView（**只能由 `app::open_preview` 调用**）。
        ///
        /// 失败时返回可直接写进状态栏的中文原因；调用方必须回退到自绘预览
        /// （ADR §2.2：不允许空白面板）。
        ///
        /// # 为什么有**第二次尝试**（用户数据目录的回退）
        ///
        /// `CreateCoreWebView2EnvironmentWithOptions` 在「自定义用户数据目录」上失败时
        /// 只给 `0x8000FFFF 灾难性故障` —— 没有哪条文档能解释具体原因（实测：exe 在
        /// F:、数据目录在 `%LOCALAPPDATA%` 的 C: 上必然失败；同一驱动器就成功）。
        /// 所以这里按「先标准位置、再 WebView2 默认位置」试两次：
        ///
        /// | 顺序 | 数据目录 | 为什么 |
        /// |---|---|---|
        /// | ① | `%LOCALAPPDATA%\ProjectDocs\webview` | 正常安装（`Program Files`）下唯一可写的位置 |
        /// | ② | WebView2 默认（exe 旁边） | ①失败时的兜底；开发目录 / 便携版可写 |
        ///
        /// 两次都失败才回退自绘预览，并把**两条原因都**写进状态栏。
        pub fn create(params: CreateParams) -> Result<Self, String> {
            let hwnd = HWND(params.parent as *mut core::ffi::c_void);
            if hwnd.0.is_null() {
                return Err("没有可用的父窗口".into());
            }
            let fallback = params.clone();
            match create_inner(&params, data_directory()) {
                Ok(web) => Ok(web),
                Err(first) => match create_inner(&fallback, None) {
                    Ok(web) => Ok(web),
                    Err(second) => Err(format!(
                        "{first}；换用 WebView2 默认用户数据目录也失败：{second}"
                    )),
                },
            }
        }

        /// 换一份渲染结果（同一份文档内容变了 / 切了标签）。
        pub fn navigate_html(&self, html: Vec<u8>) {
            self.navigate_html_at(html, None);
        }

        /// **切片 G3**：换一份渲染结果并跳到某个标题锚点（`#slug`）。
        ///
        /// 用 URL fragment 而不是 `evaluate_script`：页面还没加载完时脚本会丢，
        /// 而 fragment 由浏览器在文档就绪后自己应用（`id` 由 `webpreview::html`
        /// 的标题渲染写好）。
        pub fn navigate_html_at(&self, html: Vec<u8>, anchor: Option<&str>) {
            if let Ok(mut slot) = self.shared.html.lock() {
                *slot = Some(html);
            }
            if let Ok(mut entry) = self.shared.entry.lock() {
                *entry = None;
            }
            let url = match anchor {
                Some(anchor) => format!("{DOC_URL}#{}", url::encode_fragment(anchor)),
                None => DOC_URL.to_string(),
            };
            let _ = self.webview.load_url(&url);
        }

        /// 直接加载一个本地 HTML 文件（走 `pdc://file/…`，由协议处理器加 CSP 头）。
        pub fn open_local_file(&self, path: &Path) {
            self.open_local_file_at(path, None);
        }

        /// **切片 G3**：加载一个本地 HTML 文件并跳到某个标题锚点。
        pub fn open_local_file_at(&self, path: &Path, anchor: Option<&str>) {
            if let Ok(mut entry) = self.shared.entry.lock() {
                *entry = Some(path.to_path_buf());
            }
            let mut target = url::page_url(&url::url_for_path(path));
            if let Some(anchor) = anchor {
                target.push('#');
                target.push_str(&url::encode_fragment(anchor));
            }
            let _ = self.webview.load_url(&target);
        }

        /// **切片 G3**：切进 / 切出纯预览页（导航处理器据此拦下本地链接）。
        pub fn set_pure(&self, on: bool) {
            self.shared
                .pure
                .store(on, std::sync::atomic::Ordering::Relaxed);
        }

        /// **切片 G3**：把键盘焦点交给页面（纯预览页：方向键 / PageDown 滚页面）。
        pub fn focus(&self) {
            let _ = self.webview.focus();
        }

        /// **切片 G3**：把键盘焦点还给父窗口（退出纯预览页时）。
        pub fn focus_parent(&self) {
            let _ = self.webview.focus_parent();
        }

        /// 预览面板的几何变了（`WM_SIZE` / 侧栏开关 / 分屏）。
        pub fn set_bounds(&mut self, rect: Rect) {
            if rect == self.rect {
                return;
            }
            self.rect = rect;
            let _ = self.webview.set_bounds(wry_rect(rect));
        }

        /// 把预览滚到源码第 `line` 行（正文 → 预览的同步）。
        pub fn scroll_to_line(&self, line: u64) {
            let _ = self.webview.evaluate_script(&ipc::scroll_to_line_script(line));
        }
    }

    /// 一次真正的创建尝试（数据目录由调用方给定）。
    fn create_inner(params: &CreateParams, data_dir: Option<PathBuf>) -> Result<WebPreview, String> {
        let CreateParams {
            parent,
            rect,
            html,
            roots,
            palette,
        } = params.clone();
        let hwnd = HWND(parent as *mut core::ffi::c_void);
        let shared = Arc::new(Shared {
            html: Mutex::new(Some(html)),
            roots,
            pure: std::sync::atomic::AtomicBool::new(false),
            entry: Mutex::new(None),
        });
        let mut context = WebContext::new(data_dir);
        let parent_window = ParentWindow(hwnd);
        let handler_shared = Arc::clone(&shared);
        let nav_shared = Arc::clone(&shared);
        let (bg_r, bg_g, bg_b) = palette.bg_rgb();

        let builder = WebViewBuilder::new_with_web_context(&mut context)
            // 初始页面：`pdc://doc/index.html`（wry 会改写成 `http://pdc.doc/…`）。
            .with_url(DOC_URL)
            .with_bounds(wry_rect(rect))
            .with_background_color((bg_r, bg_g, bg_b, 255))
            .with_devtools(false)
            .with_clipboard(false)
            .with_initialization_script(ipc::INIT_SCRIPT)
            .with_custom_protocol("pdc".to_string(), move |_id, request| {
                let uri = request.uri().to_string();
                serve(&handler_shared, &uri)
            })
            .with_ipc_handler(move |request| {
                let body = request.body().as_str();
                match ipc::parse(body) {
                    Some(ipc::UiEvent::Ready) => post(parent, WebEvent::Ready),
                    Some(ipc::UiEvent::Escape) => post(parent, WebEvent::Escape),
                    Some(ipc::UiEvent::Back) => post(parent, WebEvent::Back),
                    Some(ipc::UiEvent::Forward) => post(parent, WebEvent::Forward),
                    Some(ipc::UiEvent::Scroll { line, percent }) => {
                        post(parent, WebEvent::Scroll { line, percent })
                    }
                    // **白名单之外**：丢弃（不做任何解释）。
                    None => {}
                }
            })
            .with_navigation_handler(move |uri| match policy::nav_decision(&uri) {
                policy::Nav::Allow => {
                    // **切片 G3**：纯预览页里，用户点的本地链接不交给页面自己跳
                    // （那会显示成 `text/markdown` 纯文本 / 触发下载），而是交给
                    // 主线程压栈重渲。程序自己的 `load_url`（当前页）必须放行。
                    if nav_shared.pure.load(std::sync::atomic::Ordering::Relaxed)
                        && is_local_file_uri(&uri)
                        && !is_current_entry(&nav_shared, &uri)
                    {
                        post(parent, WebEvent::Local(uri));
                        return false;
                    }
                    true
                }
                policy::Nav::External(target) => {
                    post(parent, WebEvent::External(target));
                    false
                }
                policy::Nav::Blocked(_) => {
                    post(parent, WebEvent::Blocked("预览页阻止了这次导航"));
                    false
                }
            })
            .with_new_window_req_handler(|_uri, _features| NewWindowResponse::Deny)
            .with_permission_handler(|_kind| PermissionResponse::Deny)
            .with_download_started_handler(move |_uri, _path| {
                post(parent, WebEvent::Blocked("预览页不下载文件"));
                false
            });

        let webview = builder
            .build_as_child(&parent_window)
            .map_err(|error| format!("{error}"))?;
        events::note_created();
        // 初始矩形与「可见」由 `set_bounds` / 创建参数给；这里再夹一次是因为
        // 布局可能在创建期间变过（用户正拖着窗口）。
        let _ = webview.set_bounds(wry_rect(rect));
        let _ = webview.set_visible(true);
        Ok(WebPreview {
            webview,
            shared,
            rect,
        })
    }

    impl Drop for WebPreview {
        fn drop(&mut self) {
            // ① 断开文档引用（共享缓冲里那份 HTML 可能几 MB）。
            if let Ok(mut slot) = self.shared.html.lock() {
                *slot = None;
            }
            // ② 页面事件不再有用：清空邮箱（下一次打开预览是新的会话）。
            let _ = events::take_all();
            // ③ 计数：关闭之后活页面必须回到 0（G4-b）。
            events::note_destroyed();
            // ④ `WebView` 的 `Drop` 销毁控制器与页面（字段随后自动执行）。
        }
    }

    /// WebView2 的用户数据目录（`%LOCALAPPDATA%\ProjectDocs\webview`）。
    ///
    /// 不放在 exe 旁边：安装目录（`Program Files`）不可写，WebView2 会在那里
    /// 创建失败。取不到 `%LOCALAPPDATA%` 时退回临时目录。
    fn data_directory() -> Option<PathBuf> {
        // 诊断 / 测试用覆盖：`PDC_WEBVIEW_DIR=<目录>`，`none` = WebView2 默认目录。
        if let Ok(override_dir) = std::env::var("PDC_WEBVIEW_DIR") {
            if override_dir.is_empty() || override_dir.eq_ignore_ascii_case("none") {
                return None;
            }
            return Some(PathBuf::from(override_dir));
        }
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let dir = base.join("ProjectDocs").join("webview");
        let _ = std::fs::create_dir_all(&dir);
        Some(dir)
    }

    /// `crate::preview::Rect`（客户区物理像素）→ `wry` 的物理矩形。
    fn wry_rect(rect: Rect) -> WryRect {
        WryRect {
            position: dpi::Position::Physical(dpi::PhysicalPosition::new(rect.left, rect.top)),
            size: dpi::Size::Physical(dpi::PhysicalSize::new(
                rect.width().max(1) as u32,
                rect.height().max(1) as u32,
            )),
        }
    }

    /// 投一条事件并叫醒主线程（回调运行在窗口过程期间，主线程此刻阻塞在
    /// `GetMessageW` 上 —— 不 `PostMessage` 的话它会一直睡到下一次输入）。
    fn post(parent: isize, event: WebEvent) {
        events::post(event);
        // SAFETY: 父窗口是当前进程的窗口；`PostMessageW` 只排队一条消息。
        unsafe {
            let _ = PostMessageW(
                Some(HWND(parent as *mut core::ffi::c_void)),
                events::WM_PDC_WEB_READY,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }

    /// **切片 G3**：这个 URL 是「工作区里一个本地文件」吗（不是 `pdc://doc/` 那一页）。
    fn is_local_file_uri(uri: &str) -> bool {
        let lower = uri.to_ascii_lowercase();
        lower.starts_with("pdc://file/") || lower.starts_with("http://pdc.file/")
    }

    /// **切片 G3**：这次导航是不是**程序自己**加载的当前页（放行，不算用户点击）。
    fn is_current_entry(shared: &Shared, uri: &str) -> bool {
        let Ok(path) = url::request_path(uri) else {
            return false;
        };
        shared
            .entry
            .lock()
            .ok()
            .and_then(|entry| entry.clone())
            .is_some_and(|current| current == path)
    }

    /// 自定义协议处理器：只服务两种 URL。
    ///
    /// | URL | 内容 |
    /// |---|---|
    /// | `pdc://doc/index.html` | 当前渲染结果（`navigate_html` 写进来的那份） |
    /// | `pdc://file/<绝对路径>` | 工作区根内的一个文件（图片 / HTML / CSS） |
    ///
    /// 其余一律 **403**；越界（不在任一根内 / 带 `..` / 不是绝对路径）也是 403。
    fn serve(shared: &Shared, uri: &str) -> wry::http::Response<Cow<'static, [u8]>> {
        let (status, content_type, body): (u16, &'static str, Vec<u8>) =
            if uri.starts_with("pdc://doc/") || uri.starts_with("http://pdc.doc/") {
                match shared.html.lock() {
                    Ok(slot) => match slot.as_ref() {
                        Some(html) => (200, "text/html; charset=utf-8", html.clone()),
                        None => (410, "text/plain; charset=utf-8", b"gone".to_vec()),
                    },
                    Err(_) => (500, "text/plain; charset=utf-8", b"poisoned".to_vec()),
                }
            } else {
                match url::request_path(uri) {
                    Ok(path) => {
                        if !url::is_within_roots(&path, &shared.roots) {
                            (403, "text/plain; charset=utf-8", b"outside workspace".to_vec())
                        } else {
                            match read_asset(&path) {
                                Ok(bytes) => (200, url::content_type(&path), bytes),
                                Err(reason) => (
                                    reason,
                                    "text/plain; charset=utf-8",
                                    b"not available".to_vec(),
                                ),
                            }
                        }
                    }
                    Err(_) => (403, "text/plain; charset=utf-8", b"blocked".to_vec()),
                }
            };
        let response = wry::http::Response::builder()
            .status(status)
            .header("Content-Type", content_type)
            .header("Content-Security-Policy", policy::CSP)
            .header("X-Content-Type-Options", "nosniff")
            .header("Cache-Control", "no-store")
            .body(Cow::Owned(body));
        match response {
            Ok(response) => response,
            Err(_) => wry::http::Response::builder()
                .status(500)
                .body(Cow::Borrowed(&b"internal"[..]))
                .expect("静态响应总能构造"),
        }
    }

    /// 读一个本地资源（只读、有字节上界）。
    fn read_asset(path: &Path) -> Result<Vec<u8>, u16> {
        let meta = std::fs::metadata(path).map_err(|_| 404u16)?;
        if !meta.is_file() {
            return Err(404);
        }
        if meta.len() > MAX_ASSET_BYTES {
            return Err(413);
        }
        std::fs::read(path).map_err(|_| 404u16)
    }

    /// `wry` 要的 `HasWindowHandle`：把一个 `HWND` 包成一个临时窗口句柄。
    struct ParentWindow(HWND);

    impl HasWindowHandle for ParentWindow {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            let raw = self.0 .0 as isize;
            let hwnd = std::num::NonZeroIsize::new(raw).ok_or(HandleError::Unavailable)?;
            let handle = Win32WindowHandle::new(hwnd);
            // SAFETY: 调用方保证这个 HWND 在整个 WebView 生命周期内有效（它是
            // 主窗口，预览是它的子窗口）。
            Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(handle)) })
        }
    }

    /// 运行时是否可用（薄薄一层，判据在 [`crate::webpreview::runtime`]）。
    pub fn probe_runtime() -> crate::webpreview::runtime::Availability {
        crate::webpreview::runtime::probe()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn an_empty_parent_is_rejected_before_any_webview_is_created() {
            // 计数是进程级静态：与 `webpreview::events` 的测试共用一个串行锁。
            let _guard = events::test_lock();
            let before = events::creates();
            let result = WebPreview::create(CreateParams {
                parent: 0,
                rect: Rect {
                    left: 0,
                    top: 0,
                    right: 100,
                    bottom: 100,
                },
                html: b"<p>x</p>".to_vec(),
                roots: Vec::new(),
                palette: Palette::default(),
            });
            assert!(result.is_err(), "没有父窗口时必须失败，而不是去创建 WebView");
            assert_eq!(
                events::creates(),
                before,
                "失败的创建不能算一次创建"
            );
        }

        /// **切片 G4**：真实 WebView2 的创建 / 重载 / 销毁 —— **手动**跑，不进 CI。
        ///
        /// # 为什么是 `#[ignore]`
        ///
        /// 它需要一个真实的桌面会话（WebView2 要起浏览器进程、`CreateCoreWebView2…`
        /// 会 pump 消息）。`cargo test` 在无头环境里跑不动，而且这条路径**不该**成为
        /// 「测试机有没有装运行时」的门槛 —— 其余 1850+ 条测试一条都不依赖桌面。
        ///
        /// 手动执行：
        ///
        /// ```text
        /// cargo test -p projectdocs-shell --bin editor -- --ignored real_webview
        /// ```
        ///
        /// # 它证明什么 / 不证明什么
        ///
        /// | 证明 | 不证明 |
        /// |---|---|
        /// | 运行时可用 + `WebPreview::create` 成功 | 像素长什么样（不做像素断言） |
        /// | `navigate_html` / `scroll_to_line` 不报错 | 滚动同步的手感（要人眼） |
        /// | `Drop` 之后活页面计数归零（G4-b） | WebView2 共享进程是否退出（运行时行为） |
        #[test]
        #[ignore = "需要真实桌面：手动跑 cargo test -- --ignored real_webview"]
        fn real_webview_creation_then_destruction_returns_to_zero() {
            // # 为什么另起一个线程
            //
            // `wry` 在创建环境时自己调 `CoInitializeEx(STA)`。测试线程的 COM 状态
            // 不受我们控制（别的测试 / 测试框架可能已经把它设成 MTA），而
            // `CoInitializeEx` 在 MTA 线程上会返回 `RPC_E_CHANGED_MODE`，随后
            // `CreateCoreWebView2EnvironmentWithOptions` 只给一个
            // `0x8000FFFF 灾难性故障` —— 那条错误信息对排查没有任何帮助。
            // 所以这条测试自己开一个**干净线程**，并在里面打印 COM 初始化结果。
            let handle = std::thread::spawn(|| {
                // SAFETY: 新线程，COM 尚未初始化；返回值只用于诊断。
                let hr = unsafe {
                    windows::Win32::System::Com::CoInitializeEx(
                        None,
                        windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
                    )
                };
                eprintln!("CoInitializeEx(STA) = {hr:?}");
                let class = projectdocs_platform::WindowClass::register(
                    "PdcWebPreviewTest",
                    projectdocs_platform::win32::default_wnd_proc,
                )
                .expect("注册测试窗口类");
                let hwnd = projectdocs_platform::create_main_window(&class, "pdc webview test")
                    .expect("创建测试窗口");
                let before = events::live();
                let web = WebPreview::create(CreateParams {
                    parent: hwnd.0 as isize,
                    rect: Rect {
                        left: 0,
                        top: 0,
                        right: 400,
                        bottom: 300,
                    },
                    html: b"<!doctype html><p data-source-line=\"1\">hi</p>".to_vec(),
                    roots: Vec::new(),
                    palette: Palette::default(),
                });
                let web = match web {
                    Ok(web) => web,
                    Err(error) => {
                        // SAFETY: hwnd 是本线程创建、尚未销毁的窗口。
                        unsafe {
                            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
                        }
                        panic!("创建 WebView2 失败：{error}");
                    }
                };
                assert_eq!(events::live(), before + 1, "创建之后活页面 +1");
                web.navigate_html(b"<!doctype html><p data-source-line=\"2\">again</p>".to_vec());
                web.scroll_to_line(2);
                drop(web);
                assert_eq!(events::live(), before, "关闭预览之后活页面必须回到 0（G4-b）");
                // SAFETY: hwnd 是本测试自己创建、尚未销毁的窗口。
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
                }
            });
            handle.join().expect("真实 WebView 线程失败");
        }
    }
}

#[cfg(not(windows))]
mod imp {
    //! 非 Windows 的存根：整个仓库的窗口路径在非 Windows 上本来就不编译，
    //! 这里只是让 `crate::webview_host::…` 的类型名在源码里存在。

    use std::path::{Path, PathBuf};

    use crate::preview::Rect;
    use crate::webpreview::html::Palette;

    /// 创建参数（与 Windows 版同形）。
    pub struct CreateParams {
        /// 父窗口句柄。
        pub parent: isize,
        /// 内容区矩形。
        pub rect: Rect,
        /// 初始 HTML。
        pub html: Vec<u8>,
        /// 工作区根。
        pub roots: Vec<PathBuf>,
        /// 主题色。
        pub palette: Palette,
    }

    /// 非 Windows 上没有 WebView2：创建永远失败，调用方回退自绘预览。
    pub struct WebPreview {
        parent: isize,
        rect: Rect,
    }

    impl WebPreview {
        /// 永远返回 `Err`（平台不支持）。
        pub fn create(_params: CreateParams) -> Result<Self, String> {
            Err("非 Windows 平台没有 WebView2".into())
        }

        /// 无操作。
        pub fn navigate_html(&self, _html: Vec<u8>) {}

        /// 无操作。
        pub fn navigate_html_at(&self, _html: Vec<u8>, _anchor: Option<&str>) {}

        /// 无操作。
        pub fn open_local_file(&self, _path: &Path) {}

        /// 无操作。
        pub fn open_local_file_at(&self, _path: &Path, _anchor: Option<&str>) {}

        /// 无操作（非 Windows 上根本没有页面）。
        pub fn set_pure(&self, _on: bool) {}

        /// 记录新矩形。
        pub fn set_bounds(&mut self, rect: Rect) {
            self.rect = rect;
        }

        /// 无操作。
        pub fn scroll_to_line(&self, _line: u64) {}

        /// 无操作。
        pub fn focus(&self) {}

        /// 无操作。
        pub fn focus_parent(&self) {}

        /// 无操作。
        pub fn set_visible(&self, _visible: bool) {}

        /// 父窗口句柄。
        pub fn parent(&self) -> isize {
            self.parent
        }

        /// 当前矩形。
        pub fn rect(&self) -> Rect {
            self.rect
        }
    }

    /// 非 Windows 上永远「未安装」。
    pub fn probe_runtime() -> crate::webpreview::runtime::Availability {
        crate::webpreview::runtime::Availability::Missing
    }
}

pub use imp::*;
