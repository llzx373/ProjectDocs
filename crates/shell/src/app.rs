//! 窗口启动路径 —— **R2 的核心产出就是这个文件的顺序**。
//!
//! # 启动顺序（每一步都标注它对应的 SPEC 条目，改动顺序等于改动需求）
//!
//! ```text
//! ① DPI 感知            SPEC §7.1「不枚举」的前置条件：设一次上下文，之后不再为 DPI 反复探测
//! ② RegisterClassW      SPEC §4「UI Shell：窗口与事件循环」的最小前置
//! ③ CreateWindowExW     SPEC §7.1「先画一帧纯色，再初始化图形上下文」的载体：
//!   （不可见）          建窗时必须**不带 WS_VISIBLE**，否则系统会在我们准备好之前先画一帧空窗口
//! ④ 【映射首屏窗口      SPEC §6.1 步骤 1–6（stat → 映射 → 片段树 → 首屏 64 KiB）
//!    + 建 Document】     放在 Show 之前：这一段实测 253 µs，远小于一次合成往返，
//!                       而放在 Show 之后会让「窗口已可见」与「有内容可画」之间的空窗变长
//! ⑤ ShowWindow          SPEC §4「首帧：纯色背景（不等任何初始化）」
//! ⑥ 首帧 GDI 绘制       SPEC §7.1「先画一帧纯色，再初始化图形上下文」+ GDI-ASSESSMENT §6.1
//!   （FillRect + 一行字）
//! ⑦ DwmFlush            首帧「已提交」的唯一同步点（GDI-ASSESSMENT §2 的 T1 口径）
//! ⑧ 消息循环            SPEC §4「窗口与事件循环」
//! ```
//!
//! # 两种顺序（`PDC_LAYER`）
//!
//! ④ 与 ③/⑤ 的相对位置有两种自洽的读法，本模块用环境变量 `PDC_LAYER` 把两种都实现出来：
//!
//! | 取值 | 顺序 | 依据 |
//! |---|---|---|
//! | `eager`（默认） | ③ 建窗（不可见）→ ④ 映射 + 建 Document → ⑤ 显示 | SPEC §6.1：文件映射必须在首帧渲染之前，且窗口出现时就已经知道自己要显示什么 |
//! | `lazy` | ③ 建窗（不可见）→ ⑤ 显示 → ④ 映射 + 建 Document | 调研报告口径：T1 只问「窗口何时可见」，打开文件的成本不应挡在可见性前面 |
//!
//! 两种顺序的 T1 差多少，就是「把打开放进首帧路径」的真实代价 —— 这个数字由
//! `benches/src/bin/startup.rs` 分别测出，是本需求的结论。
//!
//! # 首帧那一行的 T1 数字
//!
//! 首帧绘制时 T1 还没算出来（它自己就在被计时的这段区间里）。做法与
//! `research/gui-mode/probes/p1c_scanout` 一致：先用 `PDC_T1_HINT_MS`（缺省 60，
//! 即 T1 预算）画一个占位数字，`DwmFlush` 返回后由 [`finalize_t1`] 把真值补上。
//! 那一次重绘发生在首帧**之后**，不影响 T1 读数。

use std::sync::Mutex;

use projectdocs_core::{Document, OpenOptions, StartupTrace};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, InvalidateRect, UpdateWindow, HDC, PAINTSTRUCT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, GetClientRect, PostQuitMessage, WM_CLOSE, WM_DESTROY, WM_PAINT, WM_SIZE,
};

use crate::open;
use crate::view::{self, Frame, FrameStats};

// ── trace 标记名 ───────────────────────────────────────────────────────────
//
// 跨工具契约：`--startuptime` 的报告与 `benches/startup` 都按这些名字取值。

/// DPI 上下文已设置（S_OK 或「已经设过」）。
pub const TRACE_DPI_AWARE: &str = "dpi_aware";
/// `RegisterClassW` 返回。
pub const TRACE_WINDOW_CLASS: &str = "window_class";
/// `CreateWindowExW` 返回。
pub const TRACE_WINDOW_CREATED: &str = "window_created";
/// `ShowWindow` 返回。
pub const TRACE_WINDOW_SHOWN: &str = "window_shown";
/// 首帧绘制完成（`draw_frame` 返回）。
pub const TRACE_FIRST_PAINT: &str = "first_paint";
/// `DwmFlush` 返回 —— **T1 的可测终点**。
pub const TRACE_FIRST_FRAME_COMMITTED: &str = "first_frame_committed";

/// 分层顺序（环境变量 `PDC_LAYER`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    /// 先映射 + 建 `Document`，再显示窗口（SPEC §6.1 的顺序）。
    Eager,
    /// 先显示窗口，再映射 + 建 `Document`（调研报告的 T1 口径）。
    Lazy,
}

impl Layer {
    /// 从环境变量 `PDC_LAYER` 读；缺省或无法识别时取 [`Layer::Eager`]。
    ///
    /// 用环境变量而不是命令行开关：这是**内部实现开关**，不该出现在 `--help` 里
    /// 增加用户困惑面；但基准工具必须能选，所以环境变量是最小侵入的做法。
    pub fn from_env() -> Self {
        match std::env::var("PDC_LAYER").as_deref() {
            Ok("lazy") => Self::Lazy,
            _ => Self::Eager,
        }
    }

    /// 稳定名字，用于 trace 与 JSON（不可随意改名）。
    pub const fn name(self) -> &'static str {
        match self {
            Self::Eager => "eager",
            Self::Lazy => "lazy",
        }
    }
}

/// 「映射 + 建 Document」的产物。
///
/// 比 `open::OpenReport` 多带三件窗口要用的东西：档位、短文件名、
/// 以及**持有到首帧之后**的 `Document`（映射一释放，首屏窗口就没了）。
pub struct OpenResult {
    /// 一遍打开的报告（字节数 / 首屏 / 三段耗时）。
    pub report: open::OpenReport,
    /// 状态栏用的档位名（SPEC §8.2 的四档；R2 只按大小判，高亮是 R5 的事）。
    pub tier: &'static str,
    /// 文件短名（状态栏只用文件名，不显示完整路径）。
    pub file_name: String,
    /// 打开失败时的说明；`None` 表示成功。
    pub error: Option<String>,
    /// 持有 `Document`：R2 不渲染正文，但映射必须活到首帧之后 ——
    /// 一旦释放，首屏窗口（`WindowSlice`）也就没了，R3 的正文本要读那 64 KiB。
    ///
    /// 现在没有任何代码 `match` 这个字段（R2 不渲染），但**必须持有**：
    /// 它的价值在于 Drop 时机，而不是被读取。因此显式标注 `allow(dead_code)`
    /// 并写清原因，而不是删掉它 —— 删掉会让首屏映射在首帧前就被释放。
    #[allow(dead_code)]
    pub doc: Option<Document>,
}

impl OpenResult {
    /// 打开失败时的占位结果：窗口照常显示（能显示错误也是一种可用性）。
    fn failed(file_name: String, error: String) -> Self {
        Self {
            report: open::OpenReport {
                file_bytes: 0,
                first_screen_bytes: 0,
                piece_count: 0,
                map_us: 0,
                first_screen_us: 0,
                total_us: 0,
            },
            tier: "—",
            file_name,
            error: Some(error),
            doc: None,
        }
    }

    /// 打开成功。
    fn ok(report: open::OpenReport, file_name: String, doc: Document) -> Self {
        Self {
            tier: decide_tier(report.file_bytes),
            report,
            file_name,
            error: None,
            doc: Some(doc),
        }
    }
}

/// 打开文件（含首屏扫描）并**保留 Document 的所有权**。
///
/// 为什么不是直接复用 `open::open_and_report`：那个函数把 `Document` 消费掉、
/// 只返回统计值，而窗口需要在首帧之后继续持有映射（否则首屏窗口没了）。
/// 失败时窗口仍然要显示（把原因写在正文区）—— 这是「双击一个不存在的文件」
/// 时用户唯一能得到的反馈。
pub fn open_file(path: &str, readonly: bool, trace: &mut StartupTrace) -> OpenResult {
    let file_name = std::path::Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string());

    let options = OpenOptions::new().read_only(readonly);
    match open::open_owned(path, options, trace) {
        Ok((report, doc)) => OpenResult::ok(report, file_name, doc),
        Err((_, e)) => OpenResult::failed(file_name, e.to_string()),
    }
}

/// 按 SPEC §8.2 在打开时一次性决定初始档位（构造时决策，永不反悔）。
///
/// R2 只用到「档位」这个**显示**值；决定高亮行为的逻辑是 R5。
pub fn decide_tier(bytes: u64) -> &'static str {
    const MB20: u64 = 20 * 1024 * 1024;
    const MB200: u64 = 200 * 1024 * 1024;
    if bytes < MB20 {
        "完整"
    } else if bytes < MB200 {
        "视口"
    } else {
        "结构"
    }
}

// ── 窗口过程的全局状态 ────────────────────────────────────────────────────
//
// `WndProc` 是裸函数指针，拿不到环境，所以状态只能放全局。窗口只在主线程创建与绘制，
// 访问天然串行；用 `Mutex` 只是为了让「可变」合法（`static mut` 在 Rust 里不安全）。

/// 窗口过程能看到的全部状态。
struct AppState {
    /// 状态栏文字（UTF-16，已格式化）。
    status: Vec<u16>,
    /// 正文区文字（UTF-16）。R2 是自检文字，R3 换成渲染结果。
    body: Vec<u16>,
    /// 首帧是否已画过。
    first_painted: bool,
}

/// 状态 + 窗口句柄 + trace 指针，一把锁护住。
///
/// 合并成一个结构而不是三个 `static`：窗口过程每次 `WM_PAINT` 都要同时读状态、
/// 可能要打标记，分成多个锁只会多两次加锁/解锁，没有好处。
struct WindowCell {
    state: Option<AppState>,
    /// 首帧绘制事实（首次 `WM_PAINT` 记录，之后不再覆盖）。
    first_stats: Option<FrameStats>,
    /// 首帧期间有效的 trace 指针（仅在 `repaint_traced` 的同步重绘窗口内非空）。
    trace: Option<usize>,
}

static CELL: Mutex<WindowCell> = Mutex::new(WindowCell {
    state: None,
    first_stats: None,
    trace: None,
});

/// 加锁并执行。锁被 poison 只可能是窗口过程里 panic 过 —— 那时也应当继续画，
/// 而不是再抛一次 panic（`unwrap_or_else(into_inner)`）。
fn with_cell<R>(f: impl FnOnce(&mut WindowCell) -> R) -> R {
    let mut guard = CELL.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut guard)
}

/// 一次窗口启动的结果。
pub struct WindowRun {
    /// 窗口句柄（进消息循环后还要用它回填 T1）。
    ///
    /// 首帧提交那一刻已经用不到了（`finalize_t1` 在 `run_window` 内部就做完了），
    /// 但保留它让「窗口生命周期」在类型上完整 —— R3 起 `WM_SIZE` 触发的重绘、
    /// 以及 R6 的「未保存确认」都要从 shell 侧拿到句柄。
    #[allow(dead_code)]
    pub hwnd: HWND,
    /// 打开结果（文件名 / 字节数 / 档位 / 三段耗时）。
    ///
    /// `--startuptime` 只用到 `first_frame`/`committed`，但这份结果必须活到
    /// 消息循环结束之后（R3 的正文渲染要从 `opened.doc` 读首屏）。保留。
    #[allow(dead_code)]
    pub opened: OpenResult,
    /// 本次采用的分层顺序。
    pub layer: Layer,
    /// DPI 感知是否设置成功。
    pub dpi_ok: bool,
    /// 首帧是否是「真的画了」（`false` = 首帧是空窗口，不该出现在合格版本里）。
    pub painted: bool,
    /// 首帧的绘制事实。
    pub first_frame: FrameStats,
    /// `DwmFlush` 是否成功（`false` = 合成器不可用；数字仍有效但无法确认上屏）。
    pub committed: bool,
}

/// 跑一次完整的窗口启动：建窗 →（映射）→ 显示 → 首帧 → 提交。
pub fn run_window(
    title: &str,
    layer: Layer,
    readonly: bool,
    path: &str,
    trace: &mut StartupTrace,
) -> Result<WindowRun, String> {
    // ── ① DPI 感知 ──────────────────────────────────────────────────────
    // SPEC §7.1：这一步是「不枚举」的前置条件。必须在建任何窗口之前、全进程只生效一次；
    // 失败只可能因为「已经设过」或「系统太老」，两者都不该挡住启动。
    let dpi_ok = projectdocs_platform::enable_per_monitor_v2();
    trace.mark(TRACE_DPI_AWARE);

    // ── ② RegisterClassW ────────────────────────────────────────────────
    // 用默认过程注册：建窗期间的消息（WM_NCCREATE 等）走 DefWindowProcW，
    // 那时我们还没有状态可画，也不需要。
    let class = projectdocs_platform::WindowClass::register(
        "ProjectDocsMainWindow",
        projectdocs_platform::win32::default_wnd_proc,
    )
    .map_err(|e| format!("窗口类注册失败：{e}"))?;
    trace.mark(TRACE_WINDOW_CLASS);

    // ── ③ CreateWindowExW（不可见）─────────────────────────────────────
    // SPEC §7.1「先画一帧纯色」：窗口必须在**首帧准备好之后**才可见，
    // 否则用户会先看到一个空窗口再被内容覆盖 —— 那是两次合成。
    let hwnd = projectdocs_platform::create_main_window(&class, title)
        .map_err(|e| format!("创建窗口失败：{e}"))?;
    trace.mark(TRACE_WINDOW_CREATED);

    // 断言「不可见」这件事本身：这是启动顺序能被验证的前提，
    // 也是「CreateWindowExW 不带 WS_VISIBLE」这条纪律的唯一可执行检查。
    debug_assert!(
        !projectdocs_platform::is_visible(hwnd),
        "建窗后窗口不应可见（否则首帧前系统会先画一帧空窗口）"
    );

    // 换上携带状态的窗口过程。必须在 Show 之前：Show 会立刻派发 WM_PAINT /
    // WM_SIZE / WM_ERASEBKGND，而它们要靠全局状态才能画。
    // SAFETY: wnd_proc 是 extern "system" 函数，对任何消息都只做无状态分派。
    unsafe {
        projectdocs_platform::set_window_proc(hwnd, wnd_proc);
    }

    // ── ④ / ⑤：顺序在这里分叉 ─────────────────────────────────────────
    let opened = match layer {
        Layer::Eager => {
            // SPEC §6.1 步骤 1–6：映射窗口 + 片段树 + 首屏 64 KiB，全部在窗口可见之前。
            let r = open_file(path, readonly, trace);
            set_text(status_line(&r, t1_hint_ms()), body_text(&r));
            // ── ⑤ ShowWindow ──────────────────────────────────────────
            projectdocs_platform::show(hwnd);
            trace.mark(TRACE_WINDOW_SHOWN);
            r
        }
        Layer::Lazy => {
            // ── ⑤ ShowWindow（先显示，此时还不知道文件是什么）──────────
            // 装一个明确的「正在读取」状态：Show 会**同步**派发一次 WM_PAINT，
            // 若状态为空就成了一次空帧。
            set_text(
                view::status_text("正在读取…", 0, "读取中", t1_hint_ms()),
                view::to_wide("正在打开…"),
            );
            projectdocs_platform::show(hwnd);
            trace.mark(TRACE_WINDOW_SHOWN);

            // ── ④ 映射 + 建 Document（在可见之后）──────────────────────
            let r = open_file(path, readonly, trace);
            // 首帧在下面才发生（repaint_now），所以这里换真实内容仍然是公平的：
            // 两种顺序的「首帧」画的都是真实状态栏。
            set_text(status_line(&r, t1_hint_ms()), body_text(&r));
            r
        }
    };

    // ── ⑥ 首帧绘制 ─────────────────────────────────────────────────────
    // 同步走一遍 WM_PAINT（= UpdateWindow）：不等消息循环轮转，否则「到首帧」
    // 就变成「到消息循环第一次空闲」。首帧标记由窗口过程在绘制完成时打。
    //
    // guard 必须在 repaint_now **之前**装上：窗口过程在 UpdateWindow 内部同步执行，
    // 那时它要能拿到 trace 才能打 `first_paint`。
    {
        let _trace_guard = install_trace(trace);
        projectdocs_platform::repaint_now(hwnd);
    }

    // ── ⑦ DwmFlush：首帧提交 ──────────────────────────────────────────
    let committed = projectdocs_platform::flush_to_compositor();
    trace.mark(TRACE_FIRST_FRAME_COMMITTED);

    let (first_frame, painted) = with_cell(|c| {
        (
            c.first_stats,
            c.first_stats.map(|s| s.status_units > 0).unwrap_or(false),
        )
    });
    let first_frame = first_frame.unwrap_or(FrameStats {
        status_units: 0,
        status_width_px: 0,
        body_height: 0,
        filled: false,
        status_baseline_y: 0,
        status_bar_height: 0,
    });

    // 尺寸诊断（`PDC_DEBUG_SIZE=1`）：`CW_USEDEFAULT` 交付的客户区与预期不符时，
    // 需要知道「画的时候以为多大」。这是排查「状态栏跑到屏幕外面」的唯一入口。
    if std::env::var("PDC_DEBUG_SIZE").is_ok() {
        let (w, h) = client_size(hwnd);
        let mut wr = RECT::default();
        // SAFETY: hwnd 有效。
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut wr) };
        eprintln!(
            "debug_size: client={w}x{h} body_h={} window=l{} t{} r{} b{}",
            first_frame.body_height, wr.left, wr.top, wr.right, wr.bottom
        );
    }

    // 状态栏里的 T1 占位值 → 真值。这次重绘发生在提交**之后**，不影响 T1。
    let t1_us = trace.us_at(TRACE_FIRST_FRAME_COMMITTED).unwrap_or(0);
    finalize_t1(hwnd, &opened, t1_us);

    Ok(WindowRun {
        hwnd,
        opened,
        layer,
        dpi_ok,
        painted,
        first_frame,
        committed,
    })
}

/// 状态栏那行（含 T1 占位或真值）。
fn status_line(r: &OpenResult, t1_ms: u64) -> Vec<u16> {
    if let Some(err) = &r.error {
        return view::to_wide(&format!("{} — 打开失败：{err}", r.file_name));
    }
    view::status_text(&r.file_name, r.report.file_bytes, r.tier, t1_ms)
}

/// 正文区文字。R2 是自检文字；打开失败时把原因写在这里（窗口仍然显示）。
fn body_text(r: &OpenResult) -> Vec<u16> {
    match &r.error {
        Some(err) => view::to_wide(&format!("打不开这个文件：{err}")),
        None => view::to_wide(view::BODY_PLACEHOLDER),
    }
}

/// 换状态栏 / 正文文字。
fn set_text(status: Vec<u16>, body: Vec<u16>) {
    with_cell(|c| match c.state.as_mut() {
        Some(s) => {
            s.status = status;
            s.body = body;
        }
        None => {
            c.state = Some(AppState {
                status,
                body,
                first_painted: false,
            })
        }
    });
}

/// 首帧提交后把真实 T1 写回状态栏并重画。
///
/// 这一次重绘发生在首帧**之后**，不影响 T1；它让用户看到的数字是真的而非占位值。
pub fn finalize_t1(hwnd: HWND, r: &OpenResult, t1_us: u64) {
    set_text(status_line(r, t1_us.div_ceil(1000)), body_text(r));
    if std::env::var("PDC_DEBUG_SIZE").is_ok() {
        let (w, h) = client_size(hwnd);
        let mut wr = RECT::default();
        // SAFETY: hwnd 有效。
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut wr) };
        eprintln!(
            "debug_finalize: client={w}x{h} window=l{} t{} r{} b{}",
            wr.left, wr.top, wr.right, wr.bottom
        );
    }
    // SAFETY: hwnd 来自 run_window，仍然有效；传 None 矩形 = 整窗失效。
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
        let _ = UpdateWindow(hwnd);
    }
}

/// 首帧时间占位值：`PDC_T1_HINT_MS`，缺省 60（T1 预算）。
fn t1_hint_ms() -> u64 {
    std::env::var("PDC_T1_HINT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(60)
}

/// 窗口过程。
///
/// **不做任何阻塞操作**：没有 IO、没有格式化、没有跨线程等待。`WM_PAINT` 里的
/// `draw_frame` 只做 GDI 调用（两行字，实测文字部分 ≈ 7.9 ms，GDI-ASSESSMENT §2.1）。
/// 其余消息一律交回 `DefWindowProcW` —— 包括 `WM_NCHITTEST` 这类「不处理就没法拖窗口」
/// 的系统消息，自己接管只会引入偏差。
unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: 由系统在本线程派发 WM_PAINT，hwnd 有效；
            // ps 是栈上结构，与紧随其后的 EndPaint 配对。
            unsafe {
                let hdc: HDC = BeginPaint(hwnd, &mut ps);
                paint(hwnd, hdc);
                // 必须 EndPaint：否则失效区域永不消失，窗口会无限收到 WM_PAINT（忙刷）。
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_SIZE => {
            // 只让系统重排边框/客户区；重绘由随后的 WM_PAINT 负责。
            // 这里**不**调用 InvalidateRect：系统已经为本消息失效了新增区域，
            // 再失效一次会让「拖动改大小」变成每次两帧。
            // SAFETY: 交给系统默认处理。
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CLOSE => {
            // 默认行为就是 DestroyWindow。显式写出来是为了标明 R6 的「未保存确认」挂这里。
            // SAFETY: 同上。
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_DESTROY => {
            // SAFETY: PostQuitMessage 只往本线程队列放一条 WM_QUIT。
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        // SAFETY: 其余消息全部交回系统默认过程。
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// 一次 `WM_PAINT` 的绘制：取客户区尺寸 → `draw_frame` → 记录首帧事实与标记。
fn paint(hwnd: HWND, hdc: HDC) {
    if hdc.0.is_null() {
        return;
    }
    let (w, h) = client_size(hwnd);
    // 先在锁内取出文字（clone 一次两行 UTF-16，几十字节，不值得为它设计借用方案），
    // 再在锁外绘制 —— GDI 调用要 7–8 ms，绝不能握着锁做。
    let Some((status, body)) =
        with_cell(|c| c.state.as_ref().map(|s| (s.status.clone(), s.body.clone())))
    else {
        return;
    };
    let frame = Frame {
        status: &status,
        body: &body,
    };
    let Ok(stats) = view::draw_frame(hdc, w, h, &frame) else {
        return;
    };

    let is_first = with_cell(|c| {
        let first = match c.state.as_mut() {
            Some(s) if !s.first_painted => {
                s.first_painted = true;
                true
            }
            _ => false,
        };
        if first && c.first_stats.is_none() {
            c.first_stats = Some(stats);
        }
        first
    });
    if is_first {
        // 首帧绘制完成 → `first_paint`（与 `first_frame_committed` 配对的中间点）。
        mark_paint();
    }
}

/// 首帧绘制完成时往当前 trace 打 `first_paint`。
///
/// 窗口过程拿不到 `&mut StartupTrace`，所以 `run_window` 在同步重绘期间把 trace
/// 指针放进 `WindowCell`（见 [`TraceGuard`]）。
fn mark_paint() {
    let ptr = with_cell(|c| c.trace);
    if let Some(addr) = ptr {
        // SAFETY: 这个地址只在 `TraceGuard` 存活期间非空，而 `TraceGuard` 由
        // `run_window` 在同一个线程、同一个同步重绘窗口内持有。
        let trace = unsafe { &mut *(addr as *mut StartupTrace) };
        trace.mark(TRACE_FIRST_PAINT);
    }
}

/// 在自己的作用域内让窗口过程能访问 `trace`。
///
/// 手写一个不带 drop 的顺序保护：`Drop` 里清空指针，因此即使 `f` panic，
/// 也不会留下悬垂指针（窗口过程之后不会再往它里面写）。
struct TraceGuard;

impl Drop for TraceGuard {
    fn drop(&mut self) {
        with_cell(|c| c.trace = None);
    }
}

/// 装上 trace，返回的 guard 释放后自动摘掉。
fn install_trace(trace: &mut StartupTrace) -> TraceGuard {
    with_cell(|c| c.trace = Some(trace as *mut StartupTrace as usize));
    TraceGuard
}

/// 客户区尺寸。
fn client_size(hwnd: HWND) -> (i32, i32) {
    let mut r = RECT::default();
    // SAFETY: hwnd 有效（本线程的窗口）；r 是栈上结构。
    if unsafe { GetClientRect(hwnd, &mut r) }.is_ok() {
        ((r.right - r.left).max(1), (r.bottom - r.top).max(1))
    } else {
        (1, 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tier_thresholds_follow_spec_8_2() {
        // SPEC §8.2：< 20 MB 完整；< 200 MB 视口；≥ 200 MB 结构。
        assert_eq!(decide_tier(0), "完整");
        assert_eq!(decide_tier(20 * 1024 * 1024 - 1), "完整");
        assert_eq!(decide_tier(20 * 1024 * 1024), "视口");
        assert_eq!(decide_tier(200 * 1024 * 1024 - 1), "视口");
        assert_eq!(decide_tier(200 * 1024 * 1024), "结构");
        // 1 GiB 测试文件落到「结构」档
        assert_eq!(decide_tier(1_073_741_824), "结构");
    }

    #[test]
    fn trace_names_are_stable_contract() {
        // 名字是跨工具契约（--startuptime 报告 + startup 基准解析），不可随意改名。
        assert_eq!(TRACE_DPI_AWARE, "dpi_aware");
        assert_eq!(TRACE_WINDOW_CLASS, "window_class");
        assert_eq!(TRACE_WINDOW_CREATED, "window_created");
        assert_eq!(TRACE_WINDOW_SHOWN, "window_shown");
        assert_eq!(TRACE_FIRST_PAINT, "first_paint");
        assert_eq!(TRACE_FIRST_FRAME_COMMITTED, "first_frame_committed");
    }

    #[test]
    fn t1_hint_defaults_to_budget() {
        // 环境变量没设时，状态栏占位值应当等于 T1 预算 60 ms，
        // 这样「首帧时显示 60」这件事本身就是「目标是什么」的提示。
        assert_eq!(t1_hint_ms(), 60);
    }

    #[test]
    fn layer_names_are_stable() {
        assert_eq!(Layer::Eager.name(), "eager");
        assert_eq!(Layer::Lazy.name(), "lazy");
    }

    #[test]
    fn set_text_installs_and_replaces_state() {
        set_text(view::to_wide("first"), view::to_wide("body"));
        with_cell(|c| {
            assert_eq!(c.state.as_ref().unwrap().status, view::to_wide("first"));
            assert!(!c.state.as_ref().unwrap().first_painted);
        });
        set_text(view::to_wide("second"), view::to_wide("body2"));
        with_cell(|c| {
            assert_eq!(c.state.as_ref().unwrap().status, view::to_wide("second"));
        });
    }

    #[test]
    fn trace_guard_clears_slot_on_drop() {
        let mut t = StartupTrace::new(std::time::Instant::now());
        {
            let _g = install_trace(&mut t);
            with_cell(|c| assert!(c.trace.is_some()));
        }
        with_cell(|c| assert!(c.trace.is_none(), "guard 释放后必须摘掉 trace 指针"));
    }
}
