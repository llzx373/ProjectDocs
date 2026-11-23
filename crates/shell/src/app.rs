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
//! `benches/src/bin/startup.rs` 分别测出。
//!
//! # R3 新增的两个 trace 标记
//!
//! | 标记 | 含义 | 为什么单独一格 |
//! |---|---|---|
//! | `first_screen_scan` | 首屏 64 KiB **借出来**（R1 的口径） | 它只证明「字节可零拷贝借用」 |
//! | `first_screen_layout` | 64 KiB **切分 + 布局完成**（R3 的口径） | 它才证明「屏幕上要画什么已经定了」 |
//! | `first_frame_committed` | `DwmFlush` 返回（R2 沿用） | T1 的可测终点 |
//!
//! 验收口径（本需求）：`first_screen_layout` 在 8 MiB 与 1 GiB 上必须**同量级** ——
//! 因为两者都只读 64 KiB，与文件大小无关。
//!
//! # 首帧那一行的 T1 数字
//!
//! 首帧绘制时 T1 还没算出来（它自己就在被计时的这段区间里）。做法与 R2 一致：先用
//! `PDC_T1_HINT_MS`（缺省 60）画一个占位数字，`DwmFlush` 返回后由 [`finalize_t1`]
//! 把真值补上。那一次重绘发生在首帧**之后**，不影响 T1 读数。

use std::sync::Mutex;

use std::sync::atomic::AtomicBool;

use projectdocs_core::{Document, LineIndex, OpenOptions, StartupTrace};
use projectdocs_platform::Timer;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, InvalidateRect, UpdateWindow, HDC, PAINTSTRUCT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, GetClientRect, PostQuitMessage, WM_CLOSE, WM_DESTROY, WM_PAINT, WM_SIZE,
    WM_TIMER,
};

use crate::index_worker::{self, InitialIndex};
use crate::open;
use crate::view::{self, Frame, FrameStats};
use projectdocs_text::{RenderedRow, TextView};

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
/// **R3**：首屏行切分 + 布局完成（从 `first_screen_scan` 起算）。
///
/// 与 `first_screen_scan` 的分工：那个标记只说明「64 KiB 借出来了」（R1），
/// 这个标记说明「要画的每一行的字符与列宽都算好了」（R3）。「首屏成本与文件大小无关」
/// 这个断言，看的就是这一步。
pub const TRACE_FIRST_SCREEN_LAYOUT: &str = "first_screen_layout";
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
/// 比 `open::OpenReport` 多带窗口要用的东西：档位、短文件名、**首屏文本视图**，
/// 以及**持有到首帧之后**的 `Document`（映射一释放，首屏视图里的字节来源就没了）。
pub struct OpenResult {
    /// 一遍打开的报告（字节数 / 首屏 / 三段耗时）。
    pub report: open::OpenReport,
    /// 状态栏用的档位名（SPEC §8.2 的四档；R3 只按大小判，高亮是 R5 的事）。
    ///
    /// R3 的状态栏把「档位」换成了「行 N」（见 `view::status_text`），所以这个字段
    /// 现在**只被 `--startuptime` 报告使用**，不再进状态栏。保留它是因为
    /// 「打开时一次性决定档位、永不反悔」是 SPEC §8.2 的硬约束，R5 要靠它。
    pub tier: &'static str,
    /// 文件短名（状态栏只用文件名，不显示完整路径）。
    pub file_name: String,
    /// 打开失败时的说明；`None` 表示成功。
    pub error: Option<String>,
    /// 首屏文本视图：已经切分 + 排版好的可见行（R3 的核心产物）。
    pub view: TextView,
    /// 行切分 + 布局耗时（µs），从 `first_screen_scan` 到 `first_screen_layout`。
    ///
    /// 单独存一份而不是每次从 trace 里查：状态栏与 `--startuptime` 都要报它，
    /// 而 trace 只在启动路径上存在。
    pub layout_us: u64,
    /// 持有 `Document`：首屏视图里存的是**排好的 UTF-16**，字节已经拷出来了；
    /// 但映射仍必须活到首帧之后 —— R4 的行索引、R5 的滚动都要继续从这里读。
    ///
    /// R3 没有任何代码 `match` 这个字段，**必须持有**：它的价值在 Drop 时机。
    #[allow(dead_code)]
    pub doc: Option<Document>,
    /// **R4**：行索引状态（`--no-index` / 侧车命中 / 后台在建）。
    ///
    /// 它**不是**在打开路径上等出来的：`Disabled` 与 `Ready` 都不花时间，
    /// `Building` 只是「后台已经在跑」的标记。所以首帧不受它影响（NFR-2.4）。
    pub index: IndexState,
}

impl OpenResult {
    /// 选一个可见行数仍未知时的缺省值（`lazy` 顺序会先建结果、后知道窗口尺寸）。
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
            view: TextView::new(),
            layout_us: 0,
            doc: None,
            index: IndexState::Disabled,
        }
    }
}

/// 打开文件、建首屏视图，并**保留 Document 的所有权**。
///
/// `visible_rows` 是视口能显示的行数：首屏只排这么多行（+2 行滚动余量），
/// 因此排版成本与**窗口高度**相关，与**文件大小**无关。
///
/// 失败时窗口仍然要显示（把原因写在正文区）—— 这是「双击一个不存在的文件」时
/// 用户唯一能得到的反馈。
/// [`open_file_indexed`] 的简写：建索引（缺省行为）。
#[cfg(test)]
pub fn open_file(
    path: &str,
    readonly: bool,
    visible_rows: usize,
    trace: &mut StartupTrace,
) -> OpenResult {
    open_file_indexed(path, readonly, visible_rows, true, trace)
}

/// [`open_file`] 的完整版本：`index_enabled == false` 时等价于 `--no-index`。
///
/// 索引初始化放在**首屏布局之后、返回之前**：它只读侧车头（≤ 56 字节 + 锚点）
/// 与首 1 MiB，命中就立刻有行数；未命中则起后台线程，**立即返回**。
/// 两者都不阻塞首帧（NFR-2.4）。
pub fn open_file_indexed(
    path: &str,
    readonly: bool,
    visible_rows: usize,
    index_enabled: bool,
    trace: &mut StartupTrace,
) -> OpenResult {
    let file_name = std::path::Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string());

    let options = OpenOptions::new().read_only(readonly);
    let (report, mut doc) = match open::open_owned(path, options, trace) {
        Ok(pair) => pair,
        Err((_, e)) => return OpenResult::failed(file_name, e.to_string()),
    };

    // ── R3：首屏切分 + 布局（本需求的核心测量点）───────────────────────
    // 到这一步为止 trace 里已经有 `doc_ready` 与 `first_screen_scan`（R1 打的）。
    // 这里再做两件事：切行、排版。**仍然只碰首屏那 64 KiB。**
    let mut view = TextView::new();
    let mut error = None;
    // 列数上限先给一个保守值：真实值要等 `draw_frame` 里量出字体宽度才知道。
    // 1280 px / 8 px ≈ 160 列，这里给 400 列（含 2 倍余量），超长行照样被截断。
    if let Err(e) = view.load_first_screen(&mut doc, visible_rows, LAYOUT_MAX_COLUMNS) {
        error = Some(e);
    }
    trace.mark(TRACE_FIRST_SCREEN_LAYOUT);
    let layout_us = trace
        .delta_us_between(
            projectdocs_core::TRACE_FIRST_SCREEN_SCAN,
            TRACE_FIRST_SCREEN_LAYOUT,
        )
        .unwrap_or(0);

    // ── R4：行索引（侧车命中 / 后台在建 / 不建）──────────────────────
    // **这一步不等待任何后台工作**：`init` 要么命中侧车（微秒级读），
    // 要么起一个线程就走。它必须在首帧之前完成，但它的成本与首帧无关。
    let index = match index_worker::init(&mut doc, index_enabled, trace) {
        InitialIndex::Ready(idx) => IndexState::Ready(idx),
        InitialIndex::Background(b) => IndexState::Building(b),
        InitialIndex::Disabled => IndexState::Disabled,
    };

    OpenResult {
        tier: decide_tier(report.file_bytes),
        report,
        file_name,
        error,
        view,
        layout_us,
        doc: Some(doc),
        index,
    }
}

/// 首屏排版的列数上限。
///
/// 与 `draw_frame` 里用真实字体度量算出的 `columns_per_row` 是**两层保护**：
/// 这里先按「窗口最宽也不太可能超过 400 列」截断（防止超长行被整行格式化，
/// SPEC §8.3），绘制时再按真实宽度决定画多少列。两层都不依赖文件大小。
const LAYOUT_MAX_COLUMNS: u32 = 400;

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

/// 当前索引状态（R4）。
///
/// | 状态 | 状态栏行数段 | 何时重画状态栏 |
/// |---|---|---|
/// | `Disabled` | 无（`--no-index`） | 从不 |
/// | `Ready` | `共 N 行` 或 `≈ N 行` | 首帧自带 |
/// | `Building` | `≈ 行数计算中 p%` | 完成时**只重画状态栏矩形** |
pub enum IndexState {
    /// `--no-index`：不建索引，状态栏不显示行数。
    Disabled,
    /// 索引就绪（侧车命中，或后台已完成）。
    Ready(LineIndex),
    /// 后台正在建（首帧不等它，NFR-2.4）。
    Building(index_worker::BackgroundIndex),
}

impl IndexState {
    /// 后台是否已完成（需要主线程取结果）。
    fn background_done(&self) -> bool {
        matches!(self, Self::Building(b) if b.is_done())
    }
}

/// 状态栏里的行数段（`None` 表示不显示）。
///
/// # 为什么状态栏只认「一个字符串」而不是整个 `LineIndex`
///
/// 全局窗口状态（`AppState`）由 `WndProc` 访问，而 `WndProc` 拿不到环境。
/// 把 `LineIndex` 放进去意味着窗口过程能看到索引 —— 那会让「谁拥有索引」变得模糊。
/// 反过来，索引留在主线程的 [`OpenResult`] 里，每次需要时把「显示成什么字」
/// 交给状态栏，责任就很清楚：**索引归主线程，状态栏只收一行字**。
fn status_segment(index: &IndexState) -> Option<String> {
    match index {
        IndexState::Disabled => None,
        IndexState::Ready(idx) => Some(index_worker::format_lines(
            idx.total_lines(),
            idx.approx_total_lines(),
        )),
        IndexState::Building(b) => Some(index_worker::progress_text(b.percent())),
    }
}

/// 窗口过程能看到的全部状态。
struct AppState {
    /// 状态栏文字（UTF-16，已格式化）。
    status: Vec<u16>,
    /// 首屏排好版的行（R3）。`WM_PAINT` 只读它，不再碰 `Document`。
    rows: Vec<RenderedRow>,
    /// 首屏第一个可见行的行号。
    top_line: u64,
    /// 打开失败时的提示（画在正文区，替代文本内容）。
    message: Option<Vec<u16>>,
    /// 首帧是否已画过。
    first_painted: bool,
    /// R4：状态栏文字的各段（重组状态栏时用）。
    status_parts: StatusParts,
}

/// 状态栏的静态部分：文件名 / 字节数 / T1。行数段每次刷新时重拼。
#[derive(Debug, Clone, Default)]
struct StatusParts {
    file_name: String,
    bytes: u64,
    t1_ms: u64,
}

impl StatusParts {
    /// 用当前的行数段重组一行状态栏。
    fn render(&self, segment: Option<&str>) -> Vec<u16> {
        view::status_text(&self.file_name, self.bytes, segment, self.t1_ms)
    }
}

impl AppState {
    fn new(status: Vec<u16>, parts: StatusParts) -> Self {
        Self {
            status,
            rows: Vec::new(),
            top_line: 0,
            message: None,
            first_painted: false,
            status_parts: parts,
        }
    }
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
    /// **R4**：索引进度定时器。`Some` 时每 60 ms 醒一次；索引完成后置 `None` → `KillTimer`。
    pub index_timer: Option<Timer>,
}

/// 跑一次完整的窗口启动：建窗 →（映射）→ 显示 → 首帧 → 提交。
pub fn run_window(
    title: &str,
    layer: Layer,
    readonly: bool,
    index_enabled: bool,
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
    //
    // 两种顺序都需要「视口能显示多少行」才能排版首屏。先量一次客户区：
    // 建窗（不可见）之后客户区尺寸就已经确定了，所以 `lazy` 也能在显示之后立刻量到。
    //
    // 尺寸全部是**物理像素**（进程是 per-monitor-v2 感知），所以行高与状态栏高度
    // 也必须按 DPI 缩放后再参与除法 —— 否则 200% 缩放下会算成「26 行」而实际只画得下 13 行。
    let (_, ch) = client_size(hwnd);
    let scale = projectdocs_platform::dpi_scale(hwnd);
    // 多排 2 行作为余量：`scaled_line_height` 是用常量估的，而真实 `row_h`
    // 取自 `max(LINE_HEIGHT, tmHeight)`（200% 下是 36 px，估算是 40 px）。
    // 估算偏大将导致首屏少排 1–2 行、底部露出空带。多排几行的代价是首屏多切
    // 两行字节（几十字节），绘制侧本来就会按 `max_rows` 裁掉多余的。
    let rows = projectdocs_text::visible_rows(
        ch - view::scaled_status_bar_height(scale).min(ch),
        view::scaled_line_height(scale),
    ) + 2;

    let opened = match layer {
        Layer::Eager => {
            // SPEC §6.1 步骤 1–6：映射 + 片段树 + 首屏 64 KiB + R3 的行切分与布局，
            // 全部在窗口可见之前完成 —— 所以窗口出现时第一帧就已经有内容。
            let r = open_file_indexed(path, readonly, rows, index_enabled, trace);
            set_content(&r, t1_hint_ms());
            // ── ⑤ ShowWindow ──────────────────────────────────────────
            projectdocs_platform::show(hwnd);
            trace.mark(TRACE_WINDOW_SHOWN);
            r
        }
        Layer::Lazy => {
            // ── ⑤ ShowWindow（先显示，此时还不知道文件是什么）──────────
            // 装一个明确的「正在读取」状态：Show 会**同步**派发一次 WM_PAINT，
            // 若状态为空就成了一次空帧。
            set_message(
                view::status_text("正在读取…", 0, None, t1_hint_ms()),
                view::to_wide("正在打开…"),
            );
            projectdocs_platform::show(hwnd);
            trace.mark(TRACE_WINDOW_SHOWN);

            // ── ④ 映射 + 建 Document（在可见之后）──────────────────────
            let r = open_file_indexed(path, readonly, rows, index_enabled, trace);
            // 首帧在下面才发生（repaint_now），所以这里换真实内容仍然公平：
            // 两种顺序的「首帧」画的都是真实内容。
            set_content(&r, t1_hint_ms());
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

    // ── ⑦.5 索引进度定时器（R4）───────────────────────────────────────
    //
    // **必须在首帧提交之后**装：装定时器本身要一次系统调用，而且它会立刻投递一条
    // `WM_TIMER` —— 那条消息若在首帧之前到达，就会插进首帧路径里。
    //
    // 只在「后台在建」时装；`Disabled` / `Ready` 两种状态一次都不装。
    // 索引完成后由 `poll_index` 返回 `true` → 主线程 `Drop` 掉持有者 → `KillTimer`。
    let timer = match &opened.index {
        IndexState::Building(_) => Timer::every(hwnd, INDEX_TIMER_ID, INDEX_POLL_MS),
        _ => None,
    };

    let (first_frame, painted) = with_cell(|c| {
        (
            c.first_stats.unwrap_or_default(),
            // 「真的画了」的判据：状态栏被 GDI 接受**且**正文本至少画了一行。
            // 只判状态栏不足以证明正文渲染成功（R2 时正文只有一行自检文字）。
            c.first_stats
                .map(|s| s.status_units > 0 && (s.text_rows > 0 || !s.filled))
                .unwrap_or(false),
        )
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
        index_timer: timer,
    })
}

/// 状态栏那行（含 T1 占位或真值）。
fn status_line(r: &OpenResult, t1_ms: u64) -> Vec<u16> {
    if let Some(err) = &r.error {
        return view::to_wide(&format!("{} — 打开失败：{err}", r.file_name));
    }
    view::status_text(
        &r.file_name,
        r.report.file_bytes,
        status_segment(&r.index).as_deref(),
        t1_ms,
    )
}

/// 装上打开结果：状态栏 + 首屏行（或错误提示）。
///
/// 索引不搬进全局状态（见 `status_segment` 的注释）：它留在 [`OpenResult`] 里，
/// 由主线程持有；状态栏只收它算出来的那一段文字。
fn set_content(r: &OpenResult, t1_ms: u64) {
    let status = status_line(r, t1_ms);
    let message = r
        .error
        .as_ref()
        .map(|err| view::to_wide(&format!("打不开这个文件：{err}")));
    let rows = r.view.rows().to_vec();
    let top_line = r.view.top_line();
    let parts = StatusParts {
        file_name: r.file_name.clone(),
        bytes: r.report.file_bytes,
        t1_ms,
    };
    with_cell(|c| {
        let s = c
            .state
            .get_or_insert_with(|| AppState::new(status.clone(), parts.clone()));
        s.status = status;
        s.rows = rows;
        s.top_line = top_line;
        s.message = message;
        s.status_parts = parts;
    });
}

/// 只装一段提示（`lazy` 顺序在「正在打开」时用）：正文区不显示文本行。
fn set_message(status: Vec<u16>, message: Vec<u16>) {
    with_cell(|c| {
        let s = c
            .state
            .get_or_insert_with(|| AppState::new(status.clone(), StatusParts::default()));
        s.status = status;
        s.rows.clear();
        s.top_line = 0;
        s.message = Some(message);
    });
}

/// 首帧提交后把真实 T1 写回状态栏并重画。
///
/// 这一次重绘发生在首帧**之后**，不影响 T1；它让用户看到的数字是真的而非占位值。
pub fn finalize_t1(hwnd: HWND, r: &OpenResult, t1_us: u64) {
    set_content(r, t1_us.div_ceil(1000));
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

// ── R4：后台索引的收尾与状态栏回填 ────────────────────────────────────────

/// 索引进度定时器的 id（Win32 允许 1..=0x7FFF，取一个不与系统冲突的值）。
const INDEX_TIMER_ID: usize = 1;

/// 轮询间隔（毫秒）。
///
/// 60 ms ≈ 16 Hz 的三分之一：状态栏的百分比数字肉眼看得出在走，而对 170 ms 的索引
/// 只需醒 3 次。再密（16 ms）只是多唤醒几次；再疏（250 ms）会让 170 ms 的索引
/// **一次都轮不到**，状态栏从「31%」直接跳到「完成」—— 那反而看不出进度。
const INDEX_POLL_MS: u32 = 60;

/// `WM_TIMER` 到达时置位的标志：**只标记，不做活**。
///
/// 为什么用一个 `static` 而不是把状态塞进 `WndProc`：`WndProc` 是裸函数指针，
/// 拿不到 `WindowRun`；而轮询需要 `&mut WindowRun`，它那时正被 `main` 借走。
/// 所以协议是：`WndProc` 只置标志，真正的轮询由主线程在消息派发的间隙做。
static INDEX_TIMER_HIT: AtomicBool = AtomicBool::new(false);

/// 主线程侧：取一次「该轮询了」标志并清掉。
pub fn take_index_timer_hit() -> bool {
    INDEX_TIMER_HIT.swap(false, std::sync::atomic::Ordering::Relaxed)
}

/// `WM_TIMER` 的处理：只置标志。
///
/// 与 `WM_PAINT` 同一条纪律：窗口过程只做分派，**不做重活**。
fn note_index_timer(id: usize) {
    if id == INDEX_TIMER_ID {
        INDEX_TIMER_HIT.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// 后台索引完成时被调用的检查点。
///
/// 这个函数做三件事，顺序不能换：
///
/// 1. 取结果（若还没完成就直接返回 —— 它会被反复调用，必须是廉价的）；
/// 2. 把索引写回侧车（下次打开就命中，SPEC §5.2 的持久化）；
/// 3. 重组状态栏文字 → `SetWindowText` + **只失效状态栏那一条矩形**。
///
/// # 为什么只失效状态栏
///
/// 整窗 `InvalidateRect(None)` 会让 `WM_PAINT` 重画 25 行正文（每行一次
/// `ExtTextOutW`）—— 那是几毫秒的无谓工作，而且用户会看到正文闪一下。
/// 状态栏的矩形是 `[0, h - STATUS_BAR_HEIGHT) .. (w, h)`，只有那一条需要重画。
///
/// 返回 `true` 表示后台已完成（调用方据此 `KillTimer`）。
pub fn poll_index(hwnd: HWND, run: &mut WindowRun, trace: &mut StartupTrace) -> bool {
    if !run.opened.index.background_done() {
        return false;
    }
    let IndexState::Building(mut bg) =
        std::mem::replace(&mut run.opened.index, IndexState::Ready(LineIndex::new()))
    else {
        return true;
    };
    let outcome = bg.take();
    let elapsed_us = bg.elapsed_us();
    drop(bg);

    trace.mark(index_worker::TRACE_INDEX_BACKGROUND_DONE);
    match outcome {
        Some(Ok(idx)) => {
            // 侧车：只在**完整**索引时写（`persist` 内部再守一道）。
            let wrote = run
                .opened
                .doc
                .as_mut()
                .map(|doc| index_worker::persist(doc, &idx))
                .unwrap_or(false);
            if std::env::var("PDC_DEBUG_INDEX").is_ok() {
                eprintln!(
                    "debug_index: anchors={} bytes={} elapsed={}us sidecar={}",
                    idx.anchor_count(),
                    idx.memory_bytes(),
                    elapsed_us,
                    if wrote { "saved" } else { "write_failed" },
                );
            }
            run.opened.index = IndexState::Ready(idx);
        }
        Some(Err(e)) => {
            // 后台失败不影响编辑正确性（NFR-2.5）：退回「不显示行数」。
            if std::env::var("PDC_DEBUG_INDEX").is_ok() {
                eprintln!("debug_index: failed {e}");
            }
            run.opened.index = IndexState::Disabled;
        }
        None => {
            run.opened.index = IndexState::Disabled;
        }
    }

    // ── 状态栏回填 ────────────────────────────────────────────────────
    let segment = status_segment(&run.opened.index);
    let ok = with_cell(|c| {
        let Some(s) = c.state.as_mut() else {
            return false;
        };
        s.status = s.status_parts.render(segment.as_deref());
        true
    });
    // 关掉定时器：`KillTimer` 在这里发生（`Timer` 的 `Drop`），
    // 之后主线程不再被唤醒 —— 「索引完成后空闲不烧 CPU」就此成立。
    run.index_timer = None;
    if ok {
        repaint_status_bar(hwnd);
    }
    true
}

/// 只重画状态栏那一条矩形。
///
/// 与 [`finalize_t1`] 的区别：那个是「整窗失效」（首帧之后重新排版一次不值得省），
/// 这个是「索引完成后只改一行字」，所以**绝不整窗刷**。
fn repaint_status_bar(hwnd: HWND) {
    let (w, h) = client_size(hwnd);
    let status_h = view::scaled_status_bar_height(projectdocs_platform::dpi_scale(hwnd));
    // SAFETY: hwnd 有效；rect 是栈上结构，且只覆盖状态栏那一条。
    unsafe {
        let _ = InvalidateRect(
            Some(hwnd),
            Some(&RECT {
                left: 0,
                top: (h - status_h).max(0),
                right: w,
                bottom: h,
            }),
            false,
        );
        // `UpdateWindow` 同步走一遍 `WM_PAINT`，这样状态栏在这一次调用返回时就已更新，
        // 不必等消息循环轮转（与首帧同一个理由）。
        let _ = UpdateWindow(hwnd);
    }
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
        WM_TIMER => {
            // R4：只标记「该轮询索引进度了」，真正的轮询在主线程的消息间隙里做。
            note_index_timer(wparam.0);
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
///
/// **不碰 `Document`**：首屏的字节在 `open_file` 里就已经切分并排版好了，
/// 这里只画那份结果。这是「重绘不读文件」这条纪律的执行点 —— 拖动窗口、遮挡恢复、
/// 状态栏刷新都不会触发任何一次 `read_range`。
fn paint(hwnd: HWND, hdc: HDC) {
    if hdc.0.is_null() {
        return;
    }
    let (w, h) = client_size(hwnd);
    // 先在锁内把要画的东西 clone 出来，再在锁外绘制 —— GDI 调用要几毫秒，
    // 绝不能握着锁做（窗口过程会在同一线程上重入）。
    let Some((status, rows, top_line, message)) = with_cell(|c| {
        c.state.as_ref().map(|s| {
            (
                s.status.clone(),
                s.rows.clone(),
                s.top_line,
                s.message.clone(),
            )
        })
    }) else {
        return;
    };
    let frame = Frame {
        status: &status,
        rows: &rows,
        top_line,
        message: message.as_deref(),
        // 只读阶段的静态光标固定在 (0, 0)。
        caret_col: 0,
        caret_row: 0,
    };
    let Ok(stats) = view::draw_frame(hdc, w, h, projectdocs_platform::dpi_scale(hwnd), &frame)
    else {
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
        if std::env::var("PDC_DEBUG_VIEW").is_ok() {
            eprintln!(
                "debug_view: rows={} text_rows={} cols/row={} char_w={}px gutter={}px status_units={} status_w={}px",
                rows.len(),
                stats.text_rows,
                stats.columns_per_row,
                stats.char_width_px,
                stats.gutter_width,
                stats.status_units,
                stats.status_width_px,
            );
        }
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
        // R3 新增的两格
        assert_eq!(TRACE_FIRST_SCREEN_LAYOUT, "first_screen_layout");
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
    fn set_content_installs_rows_and_status() {
        let path = std::env::temp_dir().join(format!("pdc-r3-app-{}.txt", std::process::id()));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "alpha\nbeta\n").unwrap();
        let mut trace = StartupTrace::new(std::time::Instant::now());
        let r = open_file(path.to_str().unwrap(), false, 10, &mut trace);
        assert!(r.error.is_none(), "{:?}", r.error);
        assert_eq!(r.view.rows().len(), 2);

        set_content(&r, 60);
        with_cell(|c| {
            let s = c.state.as_ref().unwrap();
            assert_eq!(s.rows.len(), 2);
            assert_eq!(s.top_line, 0);
            assert!(s.message.is_none());
            let text = String::from_utf16(&s.rows[0].line.units).unwrap();
            assert_eq!(text, "alpha");
            assert!(!s.first_painted);
        });
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn open_file_marks_first_screen_layout() {
        // R3 的核心可测点：`first_screen_layout` 必须在 `first_screen_scan` 之后打出来，
        // 且 `layout_us` 是一个真实测量值（不是 0 占位）。
        let path = std::env::temp_dir().join(format!("pdc-r3-layout-{}.txt", std::process::id()));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut data = Vec::new();
        for i in 0..5000 {
            data.extend_from_slice(format!("line {i}\n").as_bytes());
        }
        std::fs::write(&path, &data).unwrap();

        let mut trace = StartupTrace::new(std::time::Instant::now());
        let r = open_file(path.to_str().unwrap(), false, 30, &mut trace);
        let report = trace.report();
        let names: Vec<&str> = report
            .lines()
            .map(|l| l.split_whitespace().next().unwrap())
            .collect();
        let scan = names.iter().position(|n| *n == "first_screen_scan");
        let layout = names.iter().position(|n| *n == "first_screen_layout");
        assert!(scan.is_some() && layout.is_some(), "{report}");
        assert!(layout > scan, "布局必须在借出首屏之后：{report}");
        assert!(trace
            .delta_us_between(
                projectdocs_core::TRACE_FIRST_SCREEN_SCAN,
                TRACE_FIRST_SCREEN_LAYOUT
            )
            .is_some());
        // 只排了 视口行数 + 余量，没有把 5000 行全排
        assert_eq!(r.view.rows().len(), 30 + projectdocs_text::SCROLL_MARGIN);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn open_failure_shows_a_message_instead_of_rows() {
        let mut trace = StartupTrace::new(std::time::Instant::now());
        let r = open_file("此文件不存在-r3.bin", false, 10, &mut trace);
        assert!(r.error.is_some());
        assert!(r.view.is_empty());
        set_content(&r, 60);
        with_cell(|c| {
            let s = c.state.as_ref().unwrap();
            assert!(s.rows.is_empty());
            let msg = String::from_utf16(s.message.as_ref().unwrap()).unwrap();
            assert!(msg.contains("打不开这个文件"), "{msg}");
            let status = String::from_utf16(&s.status).unwrap();
            assert!(status.contains("打开失败"), "{status}");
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
