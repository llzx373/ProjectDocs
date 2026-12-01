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
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
    EndPaint, InvalidateRect, SelectObject, SetViewportOrgEx, UpdateWindow, HDC, HGDIOBJ,
    PAINTSTRUCT, SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, GetClientRect, IsZoomed, PostQuitMessage, WM_ACTIVATE, WM_CHAR, WM_CLOSE,
    WM_DESTROY, WM_DPICHANGED, WM_GETMINMAXINFO, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_MOVE, WM_SETCURSOR, WM_DROPFILES,
    WM_ERASEBKGND, WM_NCCALCSIZE, WM_NCHITTEST, WM_PAINT, WM_SIZE, WM_SYSCHAR, WM_SYSKEYDOWN, WM_SYSKEYUP,
    WM_SYSCOMMAND, WM_TIMER, WM_VSCROLL, NCCALCSIZE_PARAMS,
};

/// `WM_MOUSELEAVE`（0x02A3）。`windows` 0.62 没有导出这个常量，而它只是一个
/// 固定消息号 —— 在这里写一次，比为了它开一族 feature 更小。
const WM_MOUSELEAVE: u32 = 0x02A3;

/// `WM_NCMOUSELEAVE`（0x02A2）—— 非客户区的同一条消息。理由同上。
const WM_NCMOUSELEAVE: u32 = 0x02A2;

/// **修复（最大化按钮点击无效）**：NC 区的三条鼠标消息号。
///
/// | 消息 | 值 | 谁发 |
/// |---|---|---|
/// | `WM_NCMOUSEMOVE` | `0x00A0` | 指针在**非客户区**里移动 |
/// | `WM_NCLBUTTONDOWN` | `0x00A1` | 在非客户区按下左键 |
/// | `WM_NCLBUTTONUP` | `0x00A2` | 在非客户区松开左键 |
///
/// 与 `WM_MOUSELEAVE` 同一条纪律：`windows` 0.62 的导出面按 feature 裁剪，
/// 而这三条只是固定消息号 —— 写在这里一处，比为了它们多开一族 feature 更小。
const WM_NCMOUSEMOVE: u32 = 0x00A0;
const WM_NCLBUTTONDOWN: u32 = 0x00A1;
const WM_NCLBUTTONUP: u32 = 0x00A2;

/// **修复（最大化按钮点击无效）**：最大化按钮是否正被按住（NC 区按下、还没松开）。
///
/// 为什么是个 `static` 而不是 `AppState` 字段：它只被窗口过程读写，
/// 绘制层不读它（按下态复用 hover 高亮），主线程也不需要 —— 与
/// `INDEX_TIMER_HIT` / `SIZE_PENDING` 那几条「窗口过程只置标记」同一条纪律。
/// 少一个 `AppState` 字段，就少一份「两处各说各话」的可能。
static MAX_BTN_PRESSED: AtomicBool = AtomicBool::new(false);

/// **修复（最大化按钮 hover 逃逸）**：NC 区的 `TME_LEAVE` 是否已经为这次进入装过。
static NC_LEAVE_TRACKED: AtomicBool = AtomicBool::new(false);

use crate::caret::TextSource;
use crate::dirty::DirtyRegion;
use crate::index_worker::{self, InitialIndex};
use crate::open;
use crate::view::{self, Frame, FrameStats};
use projectdocs_text::TextView;

// ── 阶段四 1.1d：软换行的会话偏好 ─────────────────────────────────────────
//
// 为什么是进程级（而不是塞进 `ParsedArgs` 一路传进 `open_file_indexed`）：
// 打开路径有 15 个调用点（含基准与单测），为「一个显示偏好」改所有签名会让
// 真正的参数（路径 / 只读 / 档位）淹没在噪声里。偏好只在 `main` 解析后设一次，
// 运行时由 `Alt+Z` 改；新开的文件自动跟随。
//
// `AtomicI32` 而不是 `OnceLock`：运行时开关必须能改。编码见 `WrapPref`。

/// 软换行的会话偏好。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrapPref {
    /// 不换行（缺省）。
    Off,
    /// 换行，列宽 = 打开时窗口的正文列数。
    Auto,
    /// 换行，列宽固定为 `N`（`--wrap-columns`）。
    Fixed(u32),
}

static WRAP_PREF: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// 设一次偏好（`main` 在解析参数之后、运行时开关）。
pub fn set_wrap_pref(pref: WrapPref) {
    use std::sync::atomic::Ordering;
    let code = match pref {
        WrapPref::Off => 0,
        WrapPref::Auto => -1,
        WrapPref::Fixed(n) => n.clamp(1, i32::MAX as u32) as i32,
    };
    WRAP_PREF.store(code, Ordering::Relaxed);
}

/// 读当前偏好。
pub fn wrap_pref() -> WrapPref {
    use std::sync::atomic::Ordering;
    match WRAP_PREF.load(Ordering::Relaxed) {
        0 => WrapPref::Off,
        -1 => WrapPref::Auto,
        n if n > 0 => WrapPref::Fixed(n as u32),
        // 极小值不该出现；出现时当作关闭（不 panic）。
        _ => WrapPref::Off,
    }
}

/// 这个窗口的正文列数（与 `refollow` / `WM_SIZE` 同一公式）。
fn columns_for_window(hwnd: HWND) -> u32 {
    let (w, _) = client_size(hwnd);
    body_columns(hwnd, w)
}

/// **修复（选区偏移）**：正文一屏能放多少列 —— **唯一来源**。
///
/// # 为什么必须是一个函数（这是一个真 bug 的修复）
///
/// 绘制侧算的是 `(width - text_x) / char_w`，其中 `text_x = gutter_w + TEXT_LEFT_PAD`
/// （见 `view::Geometry::measure`）。而 `app` 过去在**三处**各写了一遍
/// `(w - 100) / char_w` —— 那个 `100` 与行号槽的真实宽度毫无关系：
///
/// | 场景 | 真实 `text_x` | 旧代码用的 |
/// |---|---:|---:|
/// | 96 DPI / 5 位行号 | `5×8 + 10 + 6 = 56` | 100 |
/// | 200% DPI / 5 位行号 | `5×16 + 20 + 12 = 112` | 100 |
///
/// 于是排版用的列数**每一档都偏少**（少 44～0 px 的字），最后那几列永远画不出来
/// —— 而 `caret` 的 `column_at_x` 又把鼠标 x 夹到 `columns` 上，所以**拖到最右边
/// 也选不满一行**。这正是「选不到那么长」的第二个成因（第一个是字宽猜错）。
///
/// 现在三处都调它，参数 `client_w` 由调用方给（`WM_SIZE` 拿到的是新宽度，
/// 还没生效到 `AppState` 里，所以不能由本函数自己去查）。
fn body_columns(hwnd: HWND, client_w: i32) -> u32 {
    let scale = projectdocs_platform::dpi_scale(hwnd);
    let (char_w, _, gutter_w) = metrics(hwnd);
    // 与 `Geometry::measure` 的第二行**逐字相同**：正文文字从 `text_x` 起画。
    let text_x = gutter_w + view::scaled_text_left_pad(scale);
    ((client_w - text_x).max(0) / char_w.max(1)) as u32
}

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
/// **R6**：编码 / 换行 / 语言判定完成。插在 `first_screen_scan` 与
/// `first_screen_layout` 之间，这样 `--startuptime` 能直接读出「识别花了多少」。
pub const TRACE_CONFORMANCE: &str = "conformance";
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
    /// **R7**：本次打开的降级档位（SPEC §8.2 的四档）。
    ///
    /// 它在 [`open_file_indexed`] 里**一次性决定**，此后只读 —— 这就是 SPEC §8.2
    /// 「构造时决策，永不反悔」的落地位置。唯一的写入点是那里的一行
    /// `tier: tier_for_open(...)`，没有任何路径会在运行期改它（`OpenResult` 一旦
    /// 建成就不再被重建）。
    ///
    /// 状态栏显示 `[结构]` 这类字样（[`Tier::status_segment`]）；
    /// `--startuptime` 报告与 `benches/tier` 用的是 [`Tier::ascii`]。
    pub tier: projectdocs_text::Tier,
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
    /// **R5**：打开时按窗口高度算出的可见行数。
    ///
    /// 滚动逻辑要它来算 `PageDown` 的步长。它随 `WM_SIZE` 变化（见 `wnd_proc`），
    /// 这里的初值只用于「窗口刚建好、还没收到 `WM_SIZE`」的那一小段时间。
    pub initial_rows: usize,
    /// **R6**：这个文件是什么（编码 / 换行 / 语言 / 二进制 / 只读 / 落盘）。
    ///
    /// `None` 只在打开失败时出现 —— 失败时没有字节可判。
    pub conformance: Option<projectdocs_text::FileConformance>,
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
            tier: projectdocs_text::Tier::Plain,
            file_name,
            error: Some(error),
            view: TextView::new(),
            layout_us: 0,
            doc: None,
            index: IndexState::Disabled,
            initial_rows: 1,
            conformance: None,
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
    open_file_indexed(path, readonly, visible_rows, true, None, trace)
}

/// [`open_file`] 的完整版本：`index_enabled == false` 时等价于 `--no-index`。
///
/// 索引初始化放在**首屏布局之后、返回之前**：它只读侧车头（≤ 56 字节 + 锚点）
/// 与首 1 MiB，命中就立刻有行数；未命中则起后台线程，**立即返回**。
/// 两者都不阻塞首帧（NFR-2.4）。
///
/// `manual_tier` 是 `--tier` 的手动值（`None` = 让 [`Tier::decide`] 自动判）。
pub fn open_file_indexed(
    path: &str,
    readonly: bool,
    visible_rows: usize,
    index_enabled: bool,
    manual_tier: Option<projectdocs_text::Tier>,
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

    // ── R6：这个文件是什么（编码 / 换行 / 语言 / 二进制）───────────────
    // 放在**排版之前**：排版要按识别出的编码解码，二进制判定也要先于「排一屏乱码」。
    // `load` 只读一次 `min(文件大小, 1 MiB)`。
    let conformance = projectdocs_text::load_conformance(&mut doc).ok();
    trace.mark(TRACE_CONFORMANCE);

    // R6：把编码交给视图 —— 首屏 / 滚动 / 跳转三条路径都会按它解码。
    if let Some(c) = &conformance {
        view.set_encoding(c.encoding);
    }
    // **阶段四 1.1d**：固定列宽的换行在**首屏排版之前**就设好（少一次重新排版）。
    // `Auto`（跟随窗口宽度）要等窗口度量出来，由 `apply_wrap_preference` 补。
    if let WrapPref::Fixed(n) = wrap_pref() {
        view.set_wrap(Some(n.max(1)));
    }
    // **阶段四 1.1d（软换行）**：换行由 `wrap_pref()` 决定 —— `Fixed` 已在上方
    // 设好；`Auto` 与 `Off` 在这里不设，前者等窗口度量出来后由
    // `apply_wrap_preference` 补一次首屏重排。缺省 `Off` 时这里什么都不做，
    // 与 1.1 之前逐字节等价。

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
        // ── R7：档位在这里**一次性决定**（SPEC §8.2「构造时决策，永不反悔」）──
        //
        // 三个事实都是**已经知道**的，不需要为了定档去读任何额外字节：
        //   · 字节数    —— `Document::len()`（stat 之后就有了）
        //   · 总行数    —— 索引（侧车命中 = 精确；后台未完成 = `None`，不判行数）
        //   · 超长行    —— 首屏排版顺带看到的（`view.long_lines()`），不扫全文
        //
        // 手动值（`--tier`）在这里覆盖自动判定。之后没有任何路径能改它：
        // `OpenResult` 建好就不再重建，`Tier` 也不是可变字段。
        tier: tier_for_open(report.file_bytes, &index, view.long_lines(), manual_tier),
        report,
        file_name,
        error,
        view,
        layout_us,
        doc: Some(doc),
        index,
        initial_rows: visible_rows,
        conformance,
    }
}

/// 首屏排版的列数上限。
///
/// 与 `draw_frame` 里用真实字体度量算出的 `columns_per_row` 是**两层保护**：
/// 这里先按「窗口最宽也不太可能超过 400 列」截断（防止超长行被整行格式化，
/// SPEC §8.3），绘制时再按真实宽度决定画多少列。两层都不依赖文件大小。
const LAYOUT_MAX_COLUMNS: u32 = 400;

/// **阶段四 1.1d**：按会话偏好给刚打开的文件套上软换行（`Auto` 用窗口真实列数）。
///
/// 已经设成同一个列宽时**不重排**（固定列宽在首屏排版之前就设好了）。
/// 返回实际使用的列宽（`None` = 不换行）。
fn apply_wrap_preference(hwnd: HWND, opened: &mut OpenResult) -> Option<u32> {
    let columns = match wrap_pref() {
        WrapPref::Off => return None,
        WrapPref::Auto => columns_for_window(hwnd).max(1),
        WrapPref::Fixed(n) => n.max(1),
    };
    if opened.view.wrap_columns() == Some(columns) {
        return Some(columns);
    }
    opened.view.set_wrap(Some(columns));
    if let Some(doc) = opened.doc.as_mut() {
        // 首屏重排：仍然只读 64 KiB，与打开路径同一个上界。
        let _ = opened
            .view
            .load_first_screen(doc, opened.initial_rows.max(1), LAYOUT_MAX_COLUMNS);
    }
    Some(columns)
}

/// **R7**：打开时决定档位（SPEC §8.2 的唯一自动判定入口）—— 或采纳手动值。
///
/// # 为什么只在「已完成的索引」上采信行数
///
/// SPEC 的结构档触发条件里有「≥ 200 万行」这一项，而数行要扫全文。打开路径不许
/// 扫（那是 R1 的核心主张），所以只有两种来源能给出**精确**行数：
///
/// | 来源 | 精确？ | 什么时候有 |
/// |---|---|---|
/// | 侧车 `.pdindex` 命中 | ✅ | 打开路径上（微秒级） |
/// | 后台索引完成 | ✅ | 首帧之后（打开时**还**没有） |
/// | `Building` / `Disabled` | ❌（只有进度百分比/估算） | —— |
///
/// 第一行是这条判定真正依赖的那一条：**第二次**打开一个 300 万行的小文件时，
/// 侧车已经在磁盘上，档位立刻是结构档。第一次打开时行数还不知道，判成完整档 ——
/// 而 SPEC §8.2 的硬约束是「打开时一次性决定、永不提升」，所以那一次就只能是完整档。
///
/// 这是取舍，不是缺陷，写在这里以便被质疑：
///
/// - 反过来的做法（打开时先数行再定档）会让打开成本变成 O(文件大小)，
///   直接推翻本项目唯一的卖点；
/// - 而「行数在语义上影响档位」这件事对**字节数已经很大**的文件不起作用
///   （≥ 200 MB 早就进结构档了），只影响「小文件但极多行」这种窄情形；
/// - 那种窄情形在第二次打开时就被侧车修正了，且**永远不会自动降低已定的档位**
///   （下一次打开是一次新的决策，不是对上一次的提升）。
fn tier_for_open(
    file_bytes: u64,
    index: &IndexState,
    long_lines: bool,
    manual: Option<projectdocs_text::Tier>,
) -> projectdocs_text::Tier {
    use projectdocs_text::Tier;
    if let Some(tier) = manual {
        return Tier::from_manual(tier);
    }
    // 只有**精确**行数才参与判定：`Building` 的 `total_lines()` 是 `None`
    // （进度百分比不是行数），`Disabled` 也是 `None`。
    let total_lines = match index {
        IndexState::Ready(idx) => idx.total_lines(),
        IndexState::Building(_) | IndexState::Disabled => None,
    };
    Tier::decide(file_bytes, total_lines, long_lines)
}

/// 按 SPEC §8.2 在打开时一次性决定初始档位（构造时决策，永不反悔）。
///
/// **R7 起生产路径用 [`tier_for_open`]**：那个函数多了「总行数」与「超长行」两个
/// 输入，以及手动覆盖。本函数保留为**只按字节数判**的那条口径的可执行说明 ——
/// SPEC §8.2 的三条字节边界（20 MB / 200 MB）在它身上最直观，
/// 单测 `tier_thresholds_follow_spec_8_2` 也在钉它。它与 [`tier_for_open`]
/// 在「行数未知、无超长行、无手动值」时**结果完全相同**
/// （`legacy_decide_tier_agrees_with_tier_for_open` 断言这一条）。
///
/// `#[cfg(test)]`：R7 之后生产路径只走 [`tier_for_open`]；留着它是因为
/// 「只按字节数判」这条口径值得有一份可执行的对照，而不是只在注释里。
#[cfg(test)]
#[cfg(test)]
pub fn decide_tier(bytes: u64) -> &'static str {
    use projectdocs_text::Tier;
    match Tier::decide(bytes, None, false) {
        Tier::Full => "完整",
        // 20–200 MB 且有精确行数时会落到视口；这里不带行数，只可能落完整/视口/结构。
        Tier::Viewport => "视口",
        Tier::Structural => "结构",
        Tier::Plain => "纯文本",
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

    /// 后台索引是否**还在建**（= 还有线程挂在这上面）。
    ///
    /// 与 [`background_done`](Self::background_done) 的区别：那一个问「结果到了吗」，
    /// 这一个问「线程还在不在」。关闭标签与切换标签都要用后者：
    /// 一个已完成的 `Building` 在 `poll_index` 之前仍然是 `Building`，但线程早就
    /// 退了 —— 那时 `join` 是一次空操作，而「要不要装定时器」的答案仍然是**要**
    /// （结果还没被取走）。
    pub fn is_building(&self) -> bool {
        matches!(self, Self::Building(_))
    }

    /// **批次 1.3**：取消并 `join` 后台索引线程（`Ready` / `Disabled` 是空操作）。
    ///
    /// 只在「关标签」这条路径上调。**不从 `poll_index` 调** —— 那里必须先把
    /// 结果 `take` 出来再用同一个句柄 `join`（见 `poll_index` 的 `drop(bg)`）。
    pub fn release_background(&mut self) {
        if let Self::Building(bg) = self {
            bg.release();
        }
    }

    /// **批次 1.3**：后台任务的「已主动释放」标志（`Building` 之外是 `None`）。
    ///
    /// # 为什么测试要提前抓一份
    ///
    /// 关闭标签之后那个 `Buffer` 已经被 `Vec::remove` 掉了，它上面的任何东西都
    /// 拿不到了 —— 包括这个标志。所以「关闭**确实**释放了后台任务」这条断言
    /// 只能靠一个**在关闭之前**取出、且不借用缓冲的句柄。`Arc<AtomicBool>` 正好：
    /// 它让测试能看到线程侧的最终状态，而不延长 `Buffer` 的生命。
    ///
    /// 生产路径不读它（`release` 是幂等的）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn release_flag(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
        match self {
            Self::Building(bg) => Some(bg.release_flag()),
            _ => None,
        }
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

// ── 批次 1.3：给「隔离」与「释放」用的可观测探针 ─────────────────────────
//
// # 为什么是 `cfg(test)` 的函数，而不是把字段 `pub(crate)`
//
// `Buffer::opened` 已经是 `pub(crate)`，`documents.rs` 的测试可以直接翻它的字段。
// 但 `documents.rs` 的测试**也不能**从外面看见 `BackgroundIndex::handle`
// （那是 `index_worker` 的私有字段）、`SegmentedMap::file: Arc<File>` 的计数、
// 以及 `LineIndex` 在 `IndexState::Ready` 里的**地址**。后者是「切标签有没有
// 重建索引」唯一可信的判据：内容相同的两份索引无法靠比较值区分「复用」与
// 「重建」。
//
// 所以这里放三个只读探针。它们不是「为了测试而改生产形状」：全部是
// `#[cfg(test)]`，生产二进制里一个字节都没有。

/// 一个缓冲的「索引身份」：指针地址 + 锚点数 + 索引自己的字节数。
///
/// 指针来自 `IndexState::Ready(idx)` 里那个 `LineIndex` 的 `&` —— 同一个缓冲
/// 被切换来切换去时它必须**逐位相同**。
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct IndexProbe {
    /// `LineIndex` 的地址（`0` = 不是 `Ready`）。
    pub addr: usize,
    /// L1 锚点数（`Ready` 时）。
    pub anchors: usize,
    /// `LineIndex::memory_bytes()`（`Ready` 时）。
    pub bytes: usize,
    /// 后台线程还挂着吗（只有 `Building` 才可能为 `true`）。
    pub attached: bool,
    /// 后台已被请求取消吗（只有 `Building` 才有意义）。
    pub cancelled: bool,
    /// 后台已被**主动释放**了吗（`cancel` + `join` 都做了，只有 `Building` 才有意义）。
    pub released: bool,
}

/// 读一个缓冲的索引身份。
#[cfg(test)]
pub(crate) fn index_probe(buf: &crate::documents::Buffer) -> IndexProbe {
    match &buf.opened.index {
        IndexState::Ready(idx) => IndexProbe {
            addr: idx as *const LineIndex as usize,
            anchors: idx.anchor_count(),
            bytes: idx.memory_bytes(),
            attached: false,
            cancelled: false,
            released: false,
        },
        IndexState::Building(bg) => IndexProbe {
            addr: 0,
            anchors: 0,
            bytes: 0,
            attached: bg.is_attached(),
            cancelled: bg.is_cancelled(),
            released: bg.is_released(),
        },
        IndexState::Disabled => IndexProbe {
            addr: 0,
            anchors: 0,
            bytes: 0,
            attached: false,
            cancelled: false,
            released: false,
        },
    }
}

/// 一个缓冲的 `Document` 的文件句柄持有数（`Arc::strong_count`）。
///
/// 这是「有几个持有者还活着」的唯一可观测答案：`SegmentedMap` 的 `file` 是
/// `Arc<File>`，`map_share()` 出来的每个 `SegmentReader` 都会 `Arc::clone` 一次。
/// 「关闭之后仍持有映射」在这条数字上必然表现为「计数没有回落到基线」。
/// **批次 2.1**：本进程至今读过几个目录（`filetree::fs_reads` 的测试入口）。
///
/// 它是「启动零目录读取」那条验收的**可读点**：`main` 里的
/// `the_startup_path_never_touches_the_file_tree` 断言它的**增量**为 0。
/// 用增量而不是绝对值 —— `cargo test` 并行跑，别的测试可能刚读过目录。
#[cfg(test)]
pub(crate) fn fs_reads_for_test() -> u64 {
    crate::filetree::fs_reads()
}

/// **批次 2.2**：本进程至今为**文件清单**读过几个目录（`quickopen::FS_READS`）。
///
/// # 为什么它与 `fs_reads_for_test` 是两个数
///
/// 一个是「文件树读了几个目录」，一个是「快速打开的清单读了几个目录」。两者的
/// 验收条件不同：树的读发生在用户按 `Ctrl+B` 之后**持续存在**（展开一层就是一次），
/// 而清单扫描是一次性的、之后整场会话为 0。合成一个计数器会让
/// 「按过 `Ctrl+B` 之后再断言清单零读取」变成一句假话。
///
/// 断言用的仍然是**增量**（`cargo test` 并行，别的测试可能刚扫过目录）。
#[cfg(test)]
pub(crate) fn quick_fs_reads_for_test() -> u64 {
    crate::quickopen::fs_reads()
}

/// **批次 2.3**：本进程至今为**链式查询**读了几个文件的内容。
///
/// # 为什么它是第三个计数器
///
/// | 计数器 | 数的是 | 谁的验收 |
/// |---|---|---|
/// | `filetree::fs_reads` | 树读了几个**目录** | 2.1（`Ctrl+B` 展开一层 = 1 次） |
/// | `quickopen::fs_reads` | 清单扫了几个**目录** | 2.2（一次性的，之后整场会话为 0） |
/// | `chain::file_reads` | `@` / `#` 读了几个**文件** | 2.3（每个查询都读，且只读前 1 MiB） |
///
/// 三者合成一个会让「按过 `Ctrl+B` / `Ctrl+P` 之后再断言链式查询零读取」变成
/// 一句假话 —— 那两个动作已经把计数弄脏了。断言用的仍然是**增量**。
#[cfg(test)]
pub(crate) fn chain_fs_reads_for_test() -> u64 {
    crate::chain::file_reads()
}

/// **批次 4.1**：本进程至今为**大纲**读了几次文件内容（`outline::reads`）。
///
/// # 为什么它是第五个计数器
///
/// | 计数器 | 数的是 | 谁的验收 |
/// |---|---|---|
/// | `filetree::fs_reads` | 树读了几个**目录** | 2.1 |
/// | `quickopen::fs_reads` | 清单扫了几个**目录** | 2.2 |
/// | `chain::file_reads` | 链式查询读了几个**文件** | 2.3 |
/// | `recent::RECENT_READS` | 读了几次**最近列表** | 2.4 |
/// | `outline::OUTLINE_READS` | 大纲读了几次**文件内容** | **4.1** |
///
/// 合成一个会让「按过 `Ctrl+P` 之后再断言大纲零读取」变成一句假话 —— 那些动作
/// 已经把计数弄脏了。断言用的仍然是**增量**（`cargo test` 并行，别的测试可能
/// 刚读过）。
#[cfg(test)]
pub(crate) fn outline_reads_for_test() -> u64 {
    crate::outline::reads()
}

/// **批次 4.3**：本进程至今为**预览**读了几段字节（`preview::reads`）。
///
/// # 为什么它是第六个计数器
///
/// | 计数器 | 数的是 | 谁的验收 |
/// |---|---|---|
/// | `filetree::fs_reads` | 树读了几个**目录** | 2.1 |
/// | `quickopen::fs_reads` | 清单扫了几个**目录** | 2.2 |
/// | `chain::file_reads` | 链式查询读了几个**文件** | 2.3 |
/// | `recent::RECENT_READS` | 读了几次**最近列表** | 2.4 |
/// | `outline::OUTLINE_READS` | 大纲读了几次**文件内容** | 4.1 |
/// | **`preview::PREVIEW_READS`** | 预览读了几**段**字节 | **4.3** |
///
/// 合成一个会让「按过 `Ctrl+Shift+O` 之后再断言预览零读取」变成一句假话。
/// 断言用的一律是**增量**（`cargo test` 并行，别的测试可能刚读过）。
#[cfg(test)]
pub(crate) fn preview_reads_for_test() -> u64 {
    crate::preview::reads()
}

/// **批次 4.3**：真粗体字体降级了几次（`preview::BOLD_FALLBACKS`）。
///
/// 它是「这台机器上看不到真粗体」的**可读的数** —— 见 `view::PreviewFonts` 的三档
/// 降级表。诊断走 `PDC_DEBUG_PREVIEW=1`。
#[cfg(test)]
pub(crate) fn bold_fallbacks_for_test() -> u64 {
    crate::preview::bold_fallbacks()
}

/// **批次 2.1**：`--tree-probe` 用的「读一次目录并计时」。
///
/// 它就是 [`crate::filetree::time_expand`] —— 那个函数调的是 `Tree::toggle`
/// 用的同一个 `read_layer`。包一层只是为了让 `main` 不必直接认识 `filetree`
/// 的 `RealFs`（`main` 目前只经 `app` 碰窗口层，这条依赖方向保持不动）。
pub(crate) fn time_expand_for_probe(
    dir: &std::path::Path,
) -> (usize, std::time::Duration) {
    crate::filetree::time_expand(dir, &crate::filetree::RealFs)
}

/// **批次 2.1**：本进程至今读过几个目录（`--tree-probe` 的诊断字段）。
pub(crate) fn fs_reads_now() -> u64 {
    crate::filetree::fs_reads()
}

/// **批次 2.1**：建一棵**没有读过任何东西**的树（`filetree::Tree::new` 的测试入口）。
///
/// 为什么绕这一道：`main.rs` 的测试模块与 `app` 同级，它能用 `crate::filetree`，
/// 但把「怎么建一棵树」写成生产代码里的一个 `pub(crate) fn` 会让生产路径多一个
/// 谁也不调的入口。放在 `#[cfg(test)]` 里就没有这个问题。
#[cfg(test)]
pub(crate) fn filetree_for_test(root: &str) -> crate::filetree::Tree {
    crate::filetree::Tree::new(std::path::PathBuf::from(root))
}

#[cfg(test)]
pub(crate) fn file_refs(buf: &crate::documents::Buffer) -> Option<usize> {
    buf.doc().map(|d| d.map().file_ref_count())
}

/// 窗口过程能看到的全部状态。
///
/// `Clone` 只为测试隔离服务：`with_cell_test` 在进门前留一份、出门时还一份，
/// 「一条测试装进去的东西不会活到下一个测试」（见 `tests::CellGuard` 的文档）。
/// 生产路径不 clone 它 —— 那是每帧一次的成本，且没有任何地方需要。
#[derive(Clone)]
struct AppState {
    /// 状态栏文字（UTF-16，已格式化）。
    status: Vec<u16>,
    /// **R5**：视口（`top_line` / 已排版行 / 是否精确 / 本次读量）。
    viewport: crate::scroll::Viewport,
    /// **D08**：本次拖动的粒度（单击=Char、双击=Word、三击=Line）。
    drag_granularity: crate::caret::Granularity,
    /// 打开失败时的提示（画在正文区，替代文本内容）。
    message: Option<Vec<u16>>,
    /// 首帧是否已画过。
    first_painted: bool,
    /// R4：状态栏文字的各段（重组状态栏时用）。
    status_parts: StatusParts,
    /// **R5**：本帧**请求过**的脏区域。每次请求重画时由主线程写入，`WM_PAINT` 读完清空。
    ///
    /// # 它不是「要画的全部」（这是一条真 bug 的修复）
    ///
    /// 系统真正要求画的那一块由 `BeginPaint` 的 `ps.rcPaint` 给出，它可能比这里
    /// **大**（例如 `WM_SIZE` 的整窗失效还没被消费，随后一条 hover 把这里改成
    /// 一条窄带）。所以 `paint` 把两者并起来用：
    /// [`crate::dirty::DirtyRegion::for_paint_rect`]。
    /// 只信这一个字段会让「最大化后保留旧窗口状态」永远留在屏幕上。
    pending: DirtyRegion,
    /// **R5**：`Ctrl+G` 输入条的状态。`None` = 不在输入模式。
    prompt: Option<PromptState>,
    /// **R5**：视口能显示多少行（`WM_SIZE` 之后重算）。
    page_rows: usize,
    /// **R5**：正文列数上限（由字体与窗口宽度决定）。
    columns: u32,
    /// **R5**：状态栏里的「共 N 行」段（索引给的）。
    ///
    /// 它必须**独立保存**：滚动时我们只改「行 M」，不能顺手把这个段丢掉 ——
    /// 早期版本正是用一个字段同时装两者，结果显示成「共 5000000 行」。
    total_segment: Option<String>,
    /// **D01**：当前文档总行数（滚动条比例用；`0` = 未知/空）。
    total_lines: u64,
    /// **D02**：水平滚动偏移（列）与总列数（本屏可见行的最大宽度）。
    x_offset: u32,
    scroll_columns: u32,
    /// **E08**：状态提示的过期时刻（`None` = 没有提示）。
    status_deadline: Option<std::time::Instant>,
    /// **E12**：光标当前是否可见（闪烁相位）。
    caret_on: bool,
    /// **D01**：上一帧画出的滚动条几何（命中/拖动读它）。
    scrollbar_last: Option<crate::scrollbar::Layout>,
    /// **D02**：水平滚动条几何与拖动状态。
    hscrollbar_last: Option<crate::scrollbar::Layout>,
    hscrollbar_drag: bool,
    /// **D01**：正在拖滚动条 thumb。
    scrollbar_drag: bool,
    /// **P4b**：光标矩形的像素位置（相对正文区左上角）：`(x, y, 宽, 高)`。
    ///
    /// `None` = 不画（光标不在视口里、或还没有编辑器）。它是
    /// `caret::caret_rect` 的输出 —— **唯一的**「字节 → 像素」换算点。
    caret_px: Option<(i32, i32, i32, i32)>,
    /// **FR-2.3**：额外光标的像素矩形（主光标之外的）。
    ///
    /// 与 `caret_px` 同一条坐标链（`caret_pixel`）；绘制层只填充，不做换算。
    extra_caret_px: Vec<(i32, i32, i32, i32)>,
    /// **P4b**：选区在可见区里占的每一行 `(相对行号, 起列, 止列)`。
    selection_rows: Vec<(u32, u32, u32)>,
    /// **P4b**：状态栏的位置段文字（`行 N, 列 M` 或 `行 N, 列 M · 选中 K 字`）。
    ///
    /// 与 `total_segment` 分开存是同一条纪律（P4b 的 `行 N` 不是 `共 N 行`）：
    /// 编辑只改这一个，绝不碰总行数。
    position_text: Option<String>,
    /// **P4b**：一次**被拒绝**的编辑所附的提示（只读文档按 `x` 时必须可见）。
    ///
    /// 它替换状态栏的位置段显示，下一次成功的编辑清掉。为什么不开一个新的绘制
    /// 区域（比如正文区顶部弹一条）：那样要多一种脏区、多一处绘制分支，
    /// 而状态栏本来就是「当前状态」的正确位置 —— 静默无效才是需求禁止的事。
    notice: Option<String>,
    /// **P5**：保存的进度/结果段（`保存中 42%` / `已保存（…）` / `保存失败：…`）。
    ///
    /// 与 `notice` 同一条纪律：它替换状态栏的**描述段**（`describe`），因为状态栏
    /// 的每个槽位都各管一件事，而「正在保存」是**用户正在等待的状态**，
    /// 比「UTF-8 · LF」重要（理由与 P4b 的选区段相同）。
    ///
    /// 单独一个字段而不是塞进 `notice`：两者可以同时存在（「只读文档」的提示与
    /// 一次取消的保存），而它们消失的时机不同（提示在下次成功编辑时清、保存在
    /// 下一次保存时被覆盖）。
    save_status: Option<String>,
    /// **E15**：悬停的禁用菜单项给出的「为什么不可用」。
    menu_hint: Option<String>,
    /// **P6（重做）**：关窗确认**对话框**的状态（`None` = 对话框没开）。
    ///
    /// 它是 `WindowRun::asking_close` 的**镜像**（窗口过程要看它决定键盘/鼠标怎么走），
    /// 两处只在 `note_close_prompt` 里一起改。
    ///
    /// # 它装的是「文字 + 焦点 + 悬停 + 上一帧的几何」，不是一行字
    ///
    /// 早期版本这里是一个 `Option<Vec<u16>>`，画在正文区顶部那条提示条上（与
    /// `Ctrl+G` 输入条同一个矩形）—— 用户的原话是「不是在上面显示一个提示」。
    /// 现在它是一个真的对话框：三个可点的按钮、一个焦点、一个悬停位置，
    /// 以及**上一帧真的画出去**的几何（命中测试只认它，见 `crate::close::Dialog`）。
    close_dialog: Option<crate::close::Dialog>,
    /// **P6**：打开时发现的崩溃备份提示（正文区顶部那一条，`None` = 没有）。
    ///
    /// 与 `close_dialog` 分开：两者**可以同时存在**（对话框画在正文区正中、盖在
    /// 备份提示上面），生命周期也完全不同 —— 备份提示在用户第一次编辑或第一次
    /// 保存时清掉，对话框由用户回答（或 `Esc`）关掉。
    backup_notice: Option<Vec<u16>>,
    /// **P7**：搜索条（`None` = 没开）。
    ///
    /// 它是 [`WindowRun::search`] 的**镜像**（窗口过程要看它决定键盘怎么走、
    /// `paint` 要看它画那一行字），两处只在 [`note_search`] 里一起改 ——
    /// 与 `close_dialog` / `prompt` 同一条纪律。
    search_bar: Option<SearchBar>,
    /// **E16**：前台转码进度（`None` = 没在转）。
    convert: Option<ConvertUi>,
    /// **E17**：搜索条右侧按钮的命中矩形（上一帧画出去的那份）。
    search_buttons: Vec<view::SearchButton>,
    /// **E16**：状态栏各段的命中矩形与文字（上一帧画出去的那份）。
    status_segments: Vec<(crate::chrome::Rect, String)>,
    /// **B12**：上一个未配对的高代理 UTF-16 码元（`WM_CHAR` 两条消息合成一个
    /// 非 BMP 字符）。没有待配对时为 `None`。
    high_surrogate: Option<u16>,
    /// **C10**：触控板滚轮的分数格累积（`WHEEL_DELTA` = 120 才算一格）。
    wheel_accum: i32,
    /// **P8**：当前视口每一行的颜色区间（与 `viewport.rows` **一一对应**）。
    ///
    /// # 为什么放在 `AppState`（窗口过程能看到的地方）而不是 `WindowRun`
    ///
    /// `WM_PAINT` 只读 `AppState` —— 它的全部内容都在 `with_cell` 的锁外被
    /// **clone** 出来再绘制。颜色是「画什么」的一部分，所以必须在那里。
    ///
    /// 生产者是主线程的 `refresh_highlight`（在 `refollow` / `apply_scroll` /
    /// `set_content` 之后调用一次），消费者是 `paint`。两者唯一的同步点是
    /// 这把 `Mutex` —— 没有额外的队列、没有跨线程。
    colours: Vec<projectdocs_highlight::Spans>,
    /// **批次 0.4（FR-4.4）**：当前主题（下标形式，1 字节）。
    ///
    /// # 为什么它住在 `AppState`（窗口过程能看到的地方）
    ///
    /// `WM_PAINT` 只读 `AppState` —— 主题是「画什么颜色」的一部分，所以它必须
    /// 和 `colours` / `viewport` 在同一个地方被 clone 出去。主线程的 `F6`
    /// （`cycle_theme`）写它，`paint` 读它。
    ///
    /// 存**下标**而不是 `Theme`：`Theme` 是 5 张常量表之一的副本，
    /// 存下标就等于「谁是权威」只有一个答案（`theme::Theme::ALL`），
    /// 而万一将来要在运行期改某套主题，也只需要改那张表。
    theme: crate::theme::ThemeName,
    /// **批次 1.2（PLAN §3）**：标签栏要画的东西（`None` = 这一帧不画）。
    ///
    /// # 它是 `WindowRun::documents` 的**绘制镜像**
    ///
    /// `WM_PAINT` 读不到 `WindowRun`（那里是主线程的权威值，`Document` 由
    /// `&mut` 独占）。所以主线程每帧算好一份「画什么」写在这里，
    /// 与 `close_dialog` / `search_bar` / `colours` 同一条纪律：
    /// 窗口过程能看到的只是**要画什么**，不是结果集。
    ///
    /// # 为什么不是「N 个标题 + 活动下标」而是**一个已经算好的布局**
    ///
    /// 见 `view::Frame::tabs` 的文档：绘制与命中测试必须用**同一个布局值**，
    /// 否则用户会「点到标签却跳了光标」。所以布局在 `paint` 里按**当前**客户区
    /// 宽度算一次（见 [`paint`] 的 ①.5 步），存进 `tabs_last_layout`，
    /// `ClickAt` 原样拿去 `tabbar::hit_test`。
    tabs: Option<view::TabStrip>,
    /// **批次 1.2**：上一帧**真的画出去**的那份标签栏几何。
    ///
    /// # 为什么它与 `tabs.layout` 是两个字段
    ///
    /// `tabs.layout` 是「这一帧要按当前宽度排成什么样」，`tabs_last_layout` 是
    /// 「屏幕**现在**显示的是哪几个矩形」。正常路径下两者相等（`paint` 每次
    /// 都重新排），但**窗口刚被拖宽、还没有任何一帧画出来**的那一刻它们不同 ——
    /// 而点击恰恰可能发生在那一刻。
    ///
    /// 命中测试用**后者**：用户点的是他眼睛看到的那个标签，而屏幕上的标签是按
    /// `tabs_last_layout` 画的。用「将要画」的那份去命中，就会出现「点到了
    /// 一个还没画出来的位置」。
    tabs_last_layout: crate::tabbar::TabLayout,
    /// **阶段六批次 2（FR-8.3.5）**：鼠标 hover 的标签（关闭格只在它或活动标签上画）。
    tab_hover: Option<usize>,
    /// **阶段六批次 5（FR-8.12）**：正在拖动的标签（`None` = 没在拖）。
    tab_drag: Option<crate::tabbar::Drag>,
    /// **阶段六批次 1（FR-8.11）**：这一帧的 chrome 几何（标题行 / 菜单栏 / 工具栏 /
    /// 正文 / 状态栏的矩形）。
    ///
    /// # 它是**唯一几何**
    ///
    /// 绘制、命中、`InvalidateRect`、IME 贴位、`page_rows` 五处都读这一份 ——
    /// 见 `crate::chrome` 的模块文档。与 `tabs_last_layout` 的「上一帧真的画出去」
    /// 不同：chrome 的几何**每帧在 `paint` 里重算并写回**，且它只依赖客户区尺寸 +
    /// DPI + 三个开关，所以「将要画」与「真的画出去」在正常路径上恒等。
    /// 窗口刚被拖宽的那一刻可能差一帧，而 chrome 的命中（标题行空白 / 窗口控件）
    /// 差一帧的后果只是「按旧位置判了 1 px」，远轻于标签栏那种「切到别的文件」。
    chrome: crate::chrome::ChromeRects,
    /// **阶段六批次 1**：这一帧的 chrome 模式（`classic` / `modern`）。
    ///
    /// 它在 `WindowRun` 里定下（启动时由 `--chrome` / `PDC_CHROME` 决定），
    /// 但窗口过程与 `paint` 都拿不到 `WindowRun` —— 所以镜像一份在这里。
    /// 与 `AppState::theme` 同一条理由（那是「窗口过程需要而 `WindowRun` 给不了」的
    /// 第二份）。
    chrome_mode: crate::chrome_mode::ChromeMode,
    /// **阶段六批次 1**：`WM_NCHITTEST` 要用的「三控件是否可点」等判断所需的
    /// **最大化状态**（`IsZoomed` 每帧一次，缓存在这里）。
    ///
    /// 为什么缓存：`WM_NCHITTEST` 是**鼠标每动一个像素**就会来的消息，
    /// 而 `IsZoomed` 是一次系统调用。缓存之后那里只读一个 `bool`。
    /// 刷新点：`WM_SIZE` 与 `WM_PAINT`（两个都会在「最大化/还原」之后必然发生）。
    window_maximized: bool,
    /// **阶段六批次 1（FR-8.2）**：鼠标正指着哪个窗口控件（`None` = 没有）。
    ///
    /// hover 只在 `WM_MOUSEMOVE` 里更新、只在**变化时**才重画标题行 ——
    /// 所以它是一份状态而不是每帧算出来的（见 `hover` 函数的文档）。
    hover_chrome_button: Option<usize>,
    /// **修复（输入法合成串一直闪）**：上一次告诉 IMM 的合成串位置（客户区坐标）。
    ///
    /// `paint` 原来**每一帧**都调 `ImmSetCompositionWindow` / `ImmSetCandidateWindow`。
    /// 那条调用不是免费的「设置一下」：输入法收到之后会**重画**它的合成串与候选
    /// 列表，于是「正文每次重画 → IMM 重摆一次 → 输入法再画一遍」互相咬住。
    /// 光标闪烁是 530 ms 一次，用户看到的就是合成串（拼音）**一直在闪**。
    ///
    /// 现在只在位置**真的变了**时调一次。缓存放在这里而不是 `WindowRun`：
    /// `paint` 拿不到 `WindowRun`（那是主线程的独占借用），它只有这份 `AppState`。
    ime_point: Option<(i32, i32)>,
    /// **TSF**：光标矩形（**客户区**坐标，已含行号槽 / 内边距 / chrome）。
    ///
    /// # 为什么它要在 `AppState` 里（而不是现算）
    ///
    /// TSF 会在**任意回调里**问「文字在屏幕上的哪一块」（`ITfContextView::GetTextExt`），
    /// 那时主线程可能正处在编辑会话中间 —— 那次回调只允许读 `CELL` 里的一份快照，
    /// 不允许重排一屏去算光标。所以 `paint` 每帧把光标矩形记在这里（它是唯一
    /// 知道 chrome / 标签栏高度的地方），TSF 侧再把它 `ClientToScreen` 成屏幕坐标。
    ///
    /// 一帧的滞后是无害的：候选框比光标晚一帧（16 ms）跟着动，用户看不出来。
    caret_client: Option<(i32, i32, i32, i32)>,
    /// **TSF**：正在合成的串（`None` = 没在合成）。
    ///
    /// 它是 `crate::tsf` 那份状态的**绘制镜像**（与 `close_dialog` / `quick` 同一条
    /// 纪律）：窗口过程与 `paint` 只读它，真正的合成串住在 `crate::tsf` 里（输入法写
    /// 的那一份）。主线程在消息间隙用 `poll_tsf` 同步一次。
    composing: Option<Vec<u16>>,
    /// **阶段六批次 3（FR-8.4 / 8.9）**：菜单层的状态机（焦点 / 高亮 / 冻结上下文）。
    ///
    /// 它住在 `AppState` 而不是 `WindowRun`：窗口过程要处理菜单的键盘与 hover，
    /// 而它拿不到 `WindowRun`。真正需要文档的动作（执行命令）走邮箱到主线程。
    menu: crate::menu::MenuState,
    /// **阶段六批次 3**：上一帧真的画出去的菜单栏几何（命中读它）。
    menu_bar_last_layout: crate::menu::BarLayout,
    /// **阶段六批次 3**：上一帧真的画出去的弹出层几何（命中读它）。
    popup_last_layout: crate::menu::PopupLayout,
    /// **阶段六批次 3**：`TrackMouseEvent(TME_LEAVE)` 是否已经为这次进入装过。
    ///
    /// 只在**首次** `WM_MOUSEMOVE` 时装一次；否则每来一条鼠标消息都做一次系统调用。
    mouse_leave_tracked: bool,
    /// **阶段六批次 3**：`Alt` 是按下的，而且期间没有按别的键（`Alt` 单独按一下
    /// 要切换菜单栏焦点；`Alt+F` 则已经处理了助记键，松开 `Alt` 不该再切一次）。
    alt_pending: bool,
    /// **阶段六批次 3**：这次助记键打开菜单之后，紧随其后的 `WM_SYSCHAR`
    /// 必须被吞掉（否则系统会响一声）。
    suppress_syschar: bool,
    /// **阶段六批次 4**：工具栏每帧读的**最新**命令可用态（不冻结）。
    ///
    /// 菜单读的是打开那一刻的冻结副本；工具栏读这一份。两者都来自
    /// [`command_context`]，所以「菜单里勾着、工具栏没按下」不可能发生。
    /// 写入点只有两个：`set_content`（首帧还没有 `WindowRun`）与
    /// `publish_toolbar_ctx`（每个 `ScrollOp` 执行完之后）。
    toolbar_ctx: crate::commands::CommandContext,
    /// **阶段六批次 4**：工具栏右端路径条的文字（完整路径；首帧没有路径时退化成文件名）。
    toolbar_path: Option<Vec<u16>>,
    /// **阶段六批次 4**：鼠标 hover 的工具按钮（`BUTTONS` 下标）。
    toolbar_hover: Option<usize>,
    /// **阶段六批次 4**：鼠标按下的工具按钮（按下那一刻的视觉）。
    toolbar_pressed: Option<usize>,
    /// **阶段六批次 4**：上一帧画出的工具栏几何（命中读它，与菜单栏同一条纪律）。
    toolbar_last_layout: crate::toolbar::Layout,
    /// **批次 2.1（PLAN §4 / FR-6.1）**：文件树侧边栏要画的东西（`None` = 不画）。
    ///
    /// # 它是 `WindowRun::tree` 的**绘制镜像**
    ///
    /// 与 `tabs` 完全同一条纪律：`WM_PAINT` 读不到 `WindowRun`（`Tree` 由主线程
    /// 以 `&mut` 独占），所以主线程在 `refresh_tree` 里把「这一帧画哪几行、
    /// 每行什么字」算好写在这里。于是绘制路径**一次 `read_dir` 都不发**，
    /// 也不可能「边画边读」（那会让一帧的耗时随目录大小抖动）。
    ///
    /// # 它也承载命中测试的几何
    ///
    /// 侧边栏的命中测试用 [`AppState::tree_last_layout`]，那是**上一帧真的画出去**
    /// 的那份 —— 与标签栏的 `tabs_last_layout` 同一条理由（用户点的是他眼睛看到
    /// 的那一行）。
    tree: Option<view::TreePanel>,
    /// **批次 2.1**：上一帧**真的画出去**的侧边栏几何。
    ///
    /// 与 `tabs_last_layout` 分成两个字段的理由相同（见那里的文档）：窗口刚被
    /// 拉高、还没有任何一帧画出来时，「将要排的」与「屏幕上显示的」不同，
    /// 而点击恰恰可能发生在那一刻。
    tree_last_layout: crate::filetree::TreeLayout,
    /// **E18**：文件树选中的行。
    tree_selected: Option<usize>,
    /// **批次 2.2**：快速打开的输入条文字 + 候选行的文字（`None` = 不画）。
    ///
    /// # 它是 `WindowRun::quick` 的**绘制镜像**
    ///
    /// 与 `tabs` / `tree` 完全同一条纪律：`WM_PAINT` 读不到 `WindowRun`（清单与
    /// 候选在那边，由主线程以 `&mut` 独占），所以主线程在 `refresh_quick` 里把
    /// 「这一帧画哪几行、每行什么字、选中第几行」算好写在这里。
    ///
    /// # 为什么输入条的字放在这里，而不复用 `Frame::prompt`
    ///
    /// 复用 `Frame::prompt` 也可以（两者是同一个矩形、同一个绘制函数），但那样
    /// `paint` 就要在「输入条 / 搜索条 / 快速打开」三个 `Option` 之间选一个 ——
    /// 而那条 `.or_else()` 链的次序是 `tabbar::TopChannel::ORDER` 的复制品，
    /// 加第四档会多一处必须与它保持同步的地方。把它放进 `QuickPanel` 之后，
    /// `paint` 只多了一个 `Option`，而 `top_channel_winner` 那边借用的仍是
    /// `Prompt` 那一档（见 `quickopen` 模块文档「浮层的层级」）。
    quick: Option<view::QuickPanel>,
    /// **D06**：当前的 `QuickPanel` 是命令面板（不是快速打开）—— 键盘/字符路由要区分。
    palette_open: bool,
    /// **批次 2.2**：上一帧**真的画出去**的浮层几何（点击命中读它）。
    ///
    /// 与 `tabs_last_layout` / `tree_last_layout` 同一条理由：用户点的是他眼睛
    /// 看到的那个矩形。窗口刚被拉高、还没有任何一帧画出来时，「将要排的」与
    /// 「屏幕上显示的」不同 —— 而点击恰恰可能发生在那一刻。
    quick_last_layout: crate::quickopen::QuickLayout,
    /// **批次 2.2**：最近一次画一帧时的客户区**宽**（物理像素）。
    ///
    /// # 为什么客户区尺寸要复制到这里
    ///
    /// `refresh_quick` 在**主线程**跑（它要算候选、要读清单），而它算出的
    /// `QuickLayout` 需要客户区尺寸 —— 而那个尺寸只有 `GetClientRect` 给得出，
    /// 是个 Win32 调用。`paint` 本来就知道宽高（它读到了），所以顺手把它们写
    /// 回来；`refresh_quick` 直接用。这样每按一个字符不必多一次 `GetClientRect`。
    ///
    /// 初值是 **0** —— 而 `QuickLayout` 对 0 宽/0 高给的是「只画输入条」，于是
    /// 「首帧还没画就按了 `Ctrl+P`」这个瞬间不会画出一个错误的浮层。
    client_w_for_quick: i32,
    /// **批次 2.2**：同上（高）。
    client_h_for_quick: i32,
    /// **批次 3.2（PLAN §5 / FR-3.7）**：项目搜索结果列表的绘制镜像（`None` = 不画）。
    ///
    /// 与 `tree` / `quick` 完全同一条纪律：`WM_PAINT` 读不到 `WindowRun`（结果集与
    /// 后台任务在那边，由主线程以 `&mut` 独占），所以 `refresh_results` 把
    /// 「这一帧画哪几行、每行什么字、哪条被选中」算好写在这里。
    ///
    /// **它只装得下一屏**：`view::ResultsPanel::rows` 的长度就是
    /// `results::List::rows(first, max, …)` 返回的那个数（≤ 一屏）。于是
    /// `paint` 里 `s.results.clone()` 复制的是几十行，不是几万行 ——
    /// 任务书「绘制路径不许 clone 大 Vec」的落点。
    results: Option<view::ResultsPanel>,
    /// **批次 3.2**：上一帧**真的画出去**的结果列表几何（点击命中读它）。
    ///
    /// 与 `quick_last_layout` / `tree_last_layout` 同一条理由：用户点的是他眼睛
    /// 看到的那个矩形。窗口刚被拉高、还没有任何一帧画出来时，「将要排的」与
    /// 「屏幕上显示的」不同 —— 而点击恰恰可能发生在那一刻。
    results_last_layout: crate::results::Layout,
    /// **批次 4.1（PLAN §6）**：Markdown 大纲侧栏的绘制镜像（`None` = 不画）。
    ///
    /// 与 `tree` / `results` 完全同一条纪律：`WM_PAINT` 读不到 `WindowRun`（标题树
    /// 那边由主线程以 `&mut` 独占），所以 `refresh_outline` 把「这一帧画哪几行、
    /// 每行什么字、缩进几档」算好写在这里。于是绘制路径**一次文件读取都不发**。
    ///
    /// **它只装得下一屏**：`view::OutlinePanel::rows` 的长度就是
    /// `outline::Tree::rows(first, max)` 返回的那个数（≤ 一屏）—— 几千个标题的大纲
    /// 也只 clone 几十行。
    outline: Option<view::OutlinePanel>,
    /// **批次 4.1**：上一帧**真的画出去**的大纲几何（点击命中读它）。
    ///
    /// 与 `tree_last_layout` / `results_last_layout` 同一条理由：用户点的是他眼睛
    /// 看到的那个矩形。窗口刚被拉高、还没有任何一帧画出来时，「将要排的」与
    /// 「屏幕上显示的」不同 —— 而点击恰恰可能发生在那一刻。
    outline_last_layout: crate::outline::Layout,
    /// **批次 4.3**：预览的绘制镜像（`None` = 这一帧不画）。
    ///
    /// 与 `outline` 完全同一个形状与同一条纪律：`refresh_preview` 是**唯一**的写入点，
    /// 而它只装**一屏**（`PreviewPanel::rows` 的长度 ≤ 窗口高度）。于是「几千个块的
    /// 文档」在这一帧也只是 clone 几十行 —— 绘制路径不认识「文档有多大」。
    preview: Option<view::PreviewPanel>,
    /// **批次 4.3**：上一帧**真的画出去**的预览几何（滚轮命中读它）。
    ///
    /// 与 `outline_last_layout` / `results_last_layout` 同一条理由：用户点的是他眼睛
    /// 看到的那个矩形。窗口刚被拖宽、还没有任何一帧画出来时，「将要排的」与
    /// 「屏幕上显示的」不同 —— 而滚轮恰恰可能发生在那一刻。
    preview_last_layout: crate::preview::Layout,
    /// **P1**：设置页的绘制镜像（`None` = 这一帧不画）。
    ///
    /// 与 `preview` / `outline` 同一个形状：`refresh_settings` 是**唯一**写入点，
    /// 且只装一屏（`SettingsPanel::rows` 的长度 ≤ 一屏）—— 整份设置表留在
    /// `WindowRun::settings`，绘制路径不认识「一共有多少项设置」。
    settings: Option<view::SettingsPanel>,
    /// **P1**：上一帧**真的画出去**的设置页几何（点击与滚轮命中读它）。
    ///
    /// 与 `tree_last_layout` / `preview_last_layout` 同一条理由：用户点的是他眼睛
    /// 看到的那个矩形。窗口刚被拉宽、还没有任何一帧画出来时，「将要排的」与
    /// 「屏幕上显示的」不同 —— 而点击/滚轮恰恰可能发生在那一刻。
    settings_last_layout: crate::settings_page::Layout,
    /// **P2**：设置页焦点落在哪个控件（搜索 / 分类 / 列表）。
    ///
    /// `key_ops` 是裸函数（拿不到 `&WindowRun`），但左右键的含义**随焦点变**
    /// （分类列切分类、列表改值）—— 所以焦点必须和 `settings` 一起放进 `AppState`。
    /// `refresh_settings` 是唯一同步点。
    settings_focus: crate::settings_page::Focus,
    /// **P2**：是否画行号槽（设置 `show_line_numbers`）。
    ///
    /// 绘制（`Frame::show_line_numbers`）与命中（`view::body_metrics` 的槽宽）都读
    /// 这一份 —— 两处读同一个字段，就不可能「数字藏了但点击还按有槽算」。
    show_line_numbers: bool,
}

/// **P7**：搜索条在窗口过程那一侧的形态（只有绘制需要的东西）。
///
/// # 为什么这里只有「一行字」与「面板」
///
/// 与 `AppState::close_dialog` 同一条纪律：窗口过程能看到的应当只是**要画什么**，
/// 而不是结果集、后台任务、命中向量 —— 那些留在 [`WindowRun::search`]（主线程的
/// 权威值）。于是「谁拥有搜索结果」永远只有一个答案。
#[derive(Debug, Clone)]
struct SearchBar {
    /// 键盘状态 + 文案（纯逻辑，见 `crate::search_panel`）。
    panel: crate::search_panel::Panel,
    /// 要画在正文区顶部那一条的字（每次按键重算）。
    display: Vec<u16>,
}

impl SearchBar {
    /// 重算显示文字（选项/字段/内容变了之后调）。
    fn refresh(&mut self) {
        self.display = view::to_wide(&self.panel.title());
    }
}

/// `Ctrl+G` 输入条的状态（极简：只收数字，Enter 确认、Esc 取消）。
#[derive(Debug, Clone, Default)]
struct PromptState {
    /// 已输入的数字（十进制字符串；空 = 还没输入）。
    digits: String,
    /// 输入条上要显示的文字（含提示语），每次按键重算。
    display: Vec<u16>,
}

impl PromptState {
    /// 提示语：`跳转到行：[___]`。
    const HINT: &'static str = "跳转到行：";

    /// 新建一个空的输入条。
    fn new() -> Self {
        Self {
            digits: String::new(),
            display: view::to_wide(Self::HINT),
        }
    }

    /// 追加一个字符（非数字一律忽略）。
    ///
    /// 返回 `true` 表示内容变了（需要重画输入条）。
    fn push(&mut self, ch: char) -> bool {
        if !ch.is_ascii_digit() {
            return false;
        }
        // 上界：u64 的十进制是 20 位。超了就忽略，而不是让数字饱和成一个假行号。
        if self.digits.len() >= 20 {
            return false;
        }
        // 前导 0 没有意义（除了单独一个 "0"）。
        if self.digits.is_empty() && ch == '0' {
            self.digits.push('0');
        } else if self.digits == "0" {
            self.digits.clear();
            self.digits.push(ch);
        } else {
            self.digits.push(ch);
        }
        self.refresh();
        true
    }

    /// 退格。返回 `true` 表示内容变了。
    fn backspace(&mut self) -> bool {
        if self.digits.pop().is_some() {
            self.refresh();
            return true;
        }
        false
    }

    /// 重算显示文字：`跳转到行：123▏`。
    ///
    /// 末尾那个 `▏` 是**静态光标**：没有真正的插入符闪烁（那要 `SetTimer` + 两次重绘），
    /// 一个竖线字符已经足够告诉用户「这里在等你打字」。
    fn refresh(&mut self) {
        let mut s = String::with_capacity(Self::HINT.len() + self.digits.len() + 2);
        s.push_str(Self::HINT);
        if self.digits.is_empty() {
            s.push_str("（输入行号，Enter 确认，Esc 取消）");
        } else {
            s.push_str(&self.digits);
        }
        s.push('▏');
        self.display = view::to_wide(&s);
    }

    /// 解析成 0 基行号（None = 还没输入）。
    ///
    /// 用户输入的是 **1 基**行号（`1000000` = 第 100 万行），转成 0 基减 1。
    fn target_line(&self) -> Option<u64> {
        self.digits.parse::<u64>().ok().map(|n| n.saturating_sub(1))
    }
}

/// 状态栏的静态部分：文件名 / 字节数 / 档位。行数段每次刷新时重拼。
///
/// # R7：`t1_ms` 换成了 `tier`
///
/// R2–R6 的末段是 `T1 <x> ms`，R7 换成了降级档位（`[结构]`）。三条依据写在
/// [`view::render_status_full`] 的文档里，要点是：T1 是开发期口径（正规出口是
/// `--startuptime`），档位是 SPEC FR-4.5 / NFR-3.4 点名要**用户可见**的信息，
/// 而且 `[结构]` 比 `T1 48 ms` 还短 4 个码元 —— 所以这一换让状态栏更省地方。
#[derive(Debug, Clone, Default)]
struct StatusParts {
    file_name: String,
    bytes: u64,
    /// **R7**：当前降级档位的显示段（`[完整]` / `[视口]` / `[结构]` / `[纯文本]`）。
    ///
    /// `None` = 还不知道（还没打开 / 打开失败）—— 此时整段省略，而不是显示 `[]`。
    tier: Option<String>,
    /// **R6**：编码 · 换行 · 语言 三段合一（`None` = 还没识别出来）。
    describe: Option<String>,
    /// **R6**：`[只读]` / `[疑似二进制]` / `[落盘模式]` 这些可独立出现的标记。
    flags: Vec<String>,
    /// **R6**：状态栏最多能放多少个 UTF-16 码元（由 `WM_SIZE` 算出来）。
    ///
    /// `0` 表示「还不知道宽度」→ 不截断（首帧之前就是这个状态）。
    /// 它不进状态栏文字，只决定 [`view::render_status_fitted`] 的截断级别。
    max_units: u32,
}

impl StatusParts {
    /// **R5**：行数段 + 视口行号段一起重组。
    ///
    /// 两个段是**独立**的（见 `view::render_status` 的注释）：
    /// 「共 N 行」由索引给，「行 M」由视口给。滚动只影响后者，索引完成只影响前件。
    /// **R6** 又加了「本文件是什么」那一段与若干标记，同样各占独立槽位。
    /// **R7** 的档位段也是独立槽位（它只在打开时设一次，之后**从不变化**）。
    ///
    /// # 批次 0.4：`theme` 参数把主题简称拼进档位段
    ///
    /// 调用方把 `AppState::theme` 传进来（**不是**现读环境变量）：`F6` 换主题后
    /// 状态栏必须立刻显示新名字，而环境变量在运行期是不变的。拼法见
    /// [`tier_with_theme`]（`[结构]` → `[暗·结构]`）。
    fn render_with_position(
        &self,
        lines: Option<&str>,
        position: Option<&str>,
        theme: crate::theme::ThemeName,
    ) -> Vec<u16> {
        let flags: Vec<&str> = self.flags.iter().map(String::as_str).collect();
        // 只有真的显示档位段时才拼主题名：打开失败时 `tier` 是 `None`
        // （显示 `[` 却没有档位会是错的），那里也就不该出现主题名。
        let tier = self.tier.as_deref().map(|t| tier_with_theme(t, theme));
        view::render_status_fitted(
            &self.file_name,
            self.bytes,
            lines,
            position,
            self.describe.as_deref(),
            &flags,
            tier.as_deref(),
            self.max_units,
        )    }
}

impl AppState {
    fn new(status: Vec<u16>, parts: StatusParts) -> Self {
        Self {
            status,
            viewport: crate::scroll::Viewport::new(1, LAYOUT_MAX_COLUMNS),
            drag_granularity: crate::caret::Granularity::Char,
            message: None,
            first_painted: false,
            status_parts: parts,
            pending: DirtyRegion::whole(),
            // **阶段六批次 1**：chrome 的三项初值。
            //
            // `chrome` 用 `default()`（全零矩形）—— 它在第一帧 `paint` 里被真实几何
            // 覆盖；在那之前任何命中都不会发生（窗口还没画过，也就没有点击）。
            // `chrome_mode` 取解析链的缺省（`DEFAULT`），启动时 `run_window` 会用
            // 命令行/环境变量给的那个再写一次。
            chrome: crate::chrome::ChromeRects::default(),
            chrome_mode: crate::chrome_mode::ChromeMode::DEFAULT,
            window_maximized: false,
            hover_chrome_button: None,
            // **修复（输入法合成串一直闪）**：还没有告诉过 IMM 任何位置。
            ime_point: None,
            caret_client: None,
            composing: None,
            // **阶段六批次 3**：启动时菜单层是关着的；两份几何在首帧 `paint` 里填。
            menu: crate::menu::MenuState::default(),
            menu_bar_last_layout: crate::menu::BarLayout::default(),
            popup_last_layout: crate::menu::PopupLayout::default(),
            mouse_leave_tracked: false,
            alt_pending: false,
            suppress_syschar: false,
            toolbar_ctx: crate::commands::CommandContext::default(),
            toolbar_path: None,
            toolbar_hover: None,
            toolbar_pressed: None,
            toolbar_last_layout: crate::toolbar::Layout::default(),
            prompt: None,
            page_rows: 1,
            columns: LAYOUT_MAX_COLUMNS,
            total_segment: None,
            total_lines: 0,
            x_offset: 0,
            scroll_columns: 0,
            status_deadline: None,
            caret_on: true,
            scrollbar_last: None,
            hscrollbar_last: None,
            hscrollbar_drag: false,
            scrollbar_drag: false,
            caret_px: None,
            extra_caret_px: Vec::new(),
            selection_rows: Vec::new(),
            position_text: None,
            notice: None,
            save_status: None,
            menu_hint: None,
            close_dialog: None,
            backup_notice: None,
            search_bar: None,
            convert: None,
            search_buttons: Vec::new(),
            status_segments: Vec::new(),
            high_surrogate: None,
            wheel_accum: 0,
            colours: Vec::new(),
            // 启动默认值由 `PDC_THEME` 决定（见 `crate::theme::from_env` 的文档）。
            // 在这里读一次而不是每次绘制：环境变量只在启动时可信，而且
            // `std::env::var` 会分配一个 `String` —— 绝不能进 `WM_PAINT`。
            theme: crate::theme::from_env(),
            tabs: None,
            tabs_last_layout: crate::tabbar::TabLayout::default(),
            tab_hover: None,
            tab_drag: None,
            // **批次 2.1**：启动时没有侧边栏（与 `WindowRun::tree: None` 同一件事）。
            tree: None,
            tree_last_layout: crate::filetree::TreeLayout::default(),
            tree_selected: None,
            // **批次 2.2**：启动时没有浮层（与 `WindowRun::quick: None` 同一件事）。
            quick: None,
            palette_open: false,
            quick_last_layout: crate::quickopen::QuickLayout::default(),
            client_w_for_quick: 0,
            client_h_for_quick: 0,
            results: None,
            results_last_layout: crate::results::Layout::default(),
            // **批次 4.1**：启动时没有大纲面板（与 `WindowRun::outline: None` 同一件事）。
            outline: None,
            outline_last_layout: crate::outline::Layout::default(),
            // **批次 4.3**：启动时没有预览面板（与 `WindowRun::preview: None` 同一件事）。
            preview: None,
            preview_last_layout: crate::preview::Layout::default(),
            // **P1**：启动时没有设置页 —— 连 `settings.txt` 都没读过（那一读发生在
            // `open_settings`）。与 `preview: None` 同一个形状：一个 `None` 值，零次 IO。
            settings: None,
            settings_last_layout: crate::settings_page::Layout::default(),
            settings_focus: crate::settings_page::Focus::Search,
            // **P2**：首帧前读到的外观偏好（`RUNTIME_PREFS` 由 `run_window` 装一次；
            // 测试里没装过 → 默认显示行号）。
            show_line_numbers: runtime_prefs().show_line_numbers,
        }
    }
    /// 把视口的行搬进来（首屏与每次滚动都走这里）。
    fn set_viewport(&mut self, vp: crate::scroll::Viewport) {
        self.page_rows = vp.page_rows;
        self.columns = vp.columns;
        self.viewport = vp;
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

/// **阶段六批次 1**：进程级的 chrome 模式。`run_window` 开头写一次，之后只读。
///
/// # 为什么它不能只存在 `WindowRun` / `AppState` 里
///
/// 消费者有三处，各自的可见性都不同：
///
/// | 消费者 | 拿得到什么 | 所以要读哪里 |
/// |---|---|---|
/// | `AppState`（绘制 / 命中） | 只有 `CELL` | `AppState::chrome_mode` |
/// | `WM_NCCALCSIZE` / `WM_NCHITTEST` | 只有 `HWND` | 同上（`with_cell`） |
/// | `AppState::new`（`get_or_insert_with` 里） | 还没有 `AppState` | **本 atomic** |
///
/// 第三处是必须有一个进程级值的原因：状态对象本身还不存在，而它一旦建成
/// 就该带着正确的模式（否则首帧按 classic 画 —— 第一次跑真实窗口时
/// `body_h=501px` 在两种模式下完全相同，正是这个坑）。
static CHROME_MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// 把 `ChromeMode` 编码成 `AtomicU8` 的取值 / 反解。
///
/// # 为什么手写而不用 `#[repr(u8)]` + transmute
///
/// 两个变体、两行算术；`transmute` 会在新增变体时静默给出一个**非法值**，
/// 而这里的 `match` 会在编译期被逼着回答「新变体怎么办」（返回缺省即可）。
fn chrome_mode_to_u8(m: crate::chrome_mode::ChromeMode) -> u8 {
    match m {
        crate::chrome_mode::ChromeMode::Classic => 0,
        crate::chrome_mode::ChromeMode::Modern => 1,
    }
}

fn chrome_mode_from_u8(v: u8) -> crate::chrome_mode::ChromeMode {
    match v {
        1 => crate::chrome_mode::ChromeMode::Modern,
        _ => crate::chrome_mode::ChromeMode::Classic,
    }
}

/// 加锁并执行。锁被 poison 只可能是窗口过程里 panic 过 —— 那时也应当继续画，
/// 而不是再抛一次 panic（`unwrap_or_else(into_inner)`）。
fn with_cell<R>(f: impl FnOnce(&mut WindowCell) -> R) -> R {
    let mut guard = CELL.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut guard)
}

/// **A01（REVIEW P0-1）**：关窗时「还有哪些未保存标签要问」的会话。
///
/// # 为什么是路径而不是下标
///
/// 用户关窗期间仍可能（在 A06 真模态之前）切标签/关标签；下标会漂移，而路径
/// 是「哪个文件」的稳定身份。每个路径处理一次，重复路径（同一文件开两次）由
/// `Documents::position_of` 的精确匹配兜底 —— 与打开去重同一口径。
///
/// # 为什么 `current` 与 `remaining` 同时存在
///
/// `current` 是正在问的那一个（面板上的文件名取自 active，所以它必须也是 active）；
/// `remaining` 含 current 与之后的所有脏标签。回答后先从 `remaining` 移除，再取
/// 下一个。`awaiting_save` 表示「已经起保存、等 `poll_save` 收口」。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CloseSession {
    /// 还有哪些 dirty 标签要处理（按标签顺序；含 current）。
    remaining: Vec<std::path::PathBuf>,
    /// 当前正在问的标签（`None` = 刚建好、还没激活第一个）。
    current: Option<std::path::PathBuf>,
    /// 是否在等一次「保存并继续」的保存完成。
    awaiting_save: bool,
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
    /// **批次 1.1（PLAN §3）**：全部打开着的文档（至少一个）+ `active` 下标。
    ///
    /// # 这一层是什么
    ///
    /// 它是单文档时代的 `opened` / `editing` / `highlight` / `highlight_lang` /
    /// `highlight_tier` / `save_job` **六个字段的合并体**，按文档各一份。
    /// 所有旧代码改成 `run.documents.active()` 取「当前那一个」——
    /// 单文档时 `active` 恒为 0，于是**行为与上一版逐字节一致**。
    ///
    /// # 为什么字段名是复数、访问器是 `active()`
    ///
    /// 因为要挡住「顺手再写一次 `run.opened`」：字段改名之后，任何漏改的地方都
    /// 编译不过。这是这个批次唯一能自证「一条路径都没漏」的机制（PLAN §3 说
    /// `app.rs` 被四条主路径深度引用，靠人眼数 37 处引用是不合格的）。
    ///
    /// 容器本身在 `crate::documents`，见那里关于不变量 I1–I6 的说明。
    pub documents: crate::documents::Documents,
    /// 本次采用的分层顺序。
    pub layer: Layer,
    /// **阶段六批次 1（FR-8.10）**：窗口 chrome 模式（`classic` / `modern`）。
    ///
    /// # 为什么它住在 `WindowRun` 而 `AppState` 还要镜像一份
    ///
    /// 权威值在这里（启动时由 `--chrome` / `PDC_CHROME` 定下，之后不变）；
    /// 而窗口过程与 `paint` 拿不到 `WindowRun`（它们只有 `HWND` 与全局 `CELL`），
    /// 所以 `AppState::chrome_mode` 是它的镜像。两者只在 `set_content` 附近同步一次
    /// —— 模式在进程生命周期里不会变，不需要「每帧同步」。
    pub chrome: crate::chrome_mode::ChromeMode,
    /// DPI 感知是否设置成功。
    pub dpi_ok: bool,
    /// **P2**：滚轮一格滚几行。启动时从 `settings.txt` 的 `mouse_wheel_lines`
    /// 读（缺省 [`DEFAULT_WHEEL_LINES`]），设置页可改、立即生效。
    ///
    /// # 为什么它是 `WindowRun` 的字段而不是全局常量
    ///
    /// `WHEEL_LINES` 原先是一个 `const`，改设置就只能重启。放进 `WindowRun`
    /// 之后「改值」与「下一次滚动读到几行」之间没有缓存要同步 —— 而全局可变
    /// 状态会让并行的单测互相污染（滚动步长的测试是有的）。
    pub wheel_lines: i32,
    /// **P2**：光标闪烁半周期（毫秒）。启动时读 `caret_blink_ms`（缺省
    /// [`CARET_BLINK_MS`]），设置页可改：改完按新间隔**重装**定时器。
    pub caret_blink_ms: u32,
    /// 首帧是否是「真的画了」（`false` = 首帧是空窗口，不该出现在合格版本里）。
    pub painted: bool,
    /// 首帧的绘制事实。
    pub first_frame: FrameStats,
    /// `DwmFlush` 是否成功（`false` = 合成器不可用；数字仍有效但无法确认上屏）。
    pub committed: bool,
    /// **R4**：索引进度定时器。`Some` 时每 60 ms 醒一次；索引完成后置 `None` → `KillTimer`。
    ///
    /// 留在 `WindowRun` 而不是 `Buffer`：它是**一个窗口**的定时器（`SetTimer` 绑在
    /// `HWND` 上），不是某个文件的。批次 1.2 切换标签时不该重装它。
    pub index_timer: Option<Timer>,
    /// **E12**：光标闪烁定时器（530 ms，绑在窗口上）。
    ///
    /// 只靠 `Drop` 调 `KillTimer`，没有读点；`allow` 是为了不把「持有即生效」
    /// 误读成「没用」。
    #[allow(dead_code)]
    pub caret_timer: Option<Timer>,
    /// **P3**：自动保存的模式与延迟（设置页可改；定时器见 `autosave_timer`）。
    pub autosave_mode: crate::save_format::AutoSave,
    pub autosave_ms: u32,
    /// `after_delay` 模式的去抖定时器：每次编辑/滚动重置一次，到点就尝试保存。
    pub autosave_timer: Option<Timer>,
    /// **P5**：窗口标题的模板（`ProjectDocs — <路径>`）。
    ///
    /// 保存成功后要按「有没有未保存改动」重新拼标题（`*` 前缀），所以得记住原始
    /// 标题 —— 从 `buffer.file_name()` 拼回来会丢路径（用户需要看到打开的是哪个文件）。
    ///
    /// # 为什么它不在 `Buffer` 里（批次 1.1 之后的答案）
    ///
    /// 「路径」已经在 `Buffer::path` 里了，这里是它**拼好的**标题字符串。
    /// 放在窗口这一侧是因为标题栏只有一个 —— 它显示的是「当前这个文档」的标题，
    /// 而「当前是哪个」这件事由 `documents.active()` 决定。
    pub title_base: String,
    /// **P5**：标题栏当前显示着的那一整串字（含 `* ` 前缀）。
    ///
    /// **B09**：原来只记「是否显示 `*`」，于是另存为换了 `title_base` 而 dirty
    /// 仍为 false 时 `refresh_title` 会早退，标题一直停在旧路径。记整串之后，
    /// 「模板变了」与「dirty 变了」都会触发一次 `SetWindowTextW`。
    pub title_shown: String,
    /// **P6**：关窗对话框是否开着（`WM_CLOSE` 投过来、用户还没回答）。
    ///
    /// 它是「模态性」的唯一状态：面板开着时，`WM_CLOSE` 只画面板、`--save-as` 不执行。
    pub asking_close: bool,
    /// **P6**：一次「为退出而保存」正在进行（用户选了「保存并退出」）。
    ///
    /// 保存完成后由 `poll_save` 读它决定退不退（`close::decide_after_save`）。
    pub quit_after_save: bool,
    /// **P6**：命令行开关 `--quit-without-save`（关窗不问，直接退出；仍写备份）。
    pub force_quit: bool,
    /// **批次 1.2（FR-1.8）**：`Ctrl+R` 的「二次确认」状态。
    ///
    /// 脏文档第一次按 `Ctrl+R` 只提示（重载会丢改动），第二次才真的重载。
    /// 任何其它动作都该把它清掉 —— 本字段在 `run_op` 的 `Reload` 之外的路径上
    /// **不被读取**，所以它只会影响紧接着的那一次 `Ctrl+R`（比「用时间窗」简单）。
    pub reload_confirm: bool,
    /// **FR-2.3**：`Alt+拖动` 列选择的锚点 `(缓冲行, 屏幕列)`。
    ///
    /// 只描述**这一次鼠标拖动**，不属于任何文档；下一次非 Alt 单击时清空。
    pub block_anchor: Option<(u64, u32)>,
    /// **P6**：打开这个文件时发现的崩溃备份（`None` = 没有）。
    ///
    /// 发现它的动作（`recovery::find_for`）发生在**首帧提交之后**（见
    /// [`offer_backup`]），所以打开路径上仍然只有「映射 + 首屏 + 侧车」三件事。
    pub backup_found: Option<crate::recovery::Backup>,
    /// **P7**：搜索状态（`None` = 搜索条没开）。
    ///
    /// **主线程的权威值**。`AppState::search_bar` 只是它的绘制镜像，两处只在
    /// [`note_search`] 里一起改。结果集与后台任务都在这里 —— 窗口过程看不到它们。
    ///
    /// # 为什么它在窗口这一侧而不是 `Buffer` 里（批次 1.1 的判定）
    ///
    /// 判据是「它描述的是不是『哪个文件』」。搜索结果集确实属于某个文件 ——
    /// 但它是**批次的**：1.2 的标签栏切换时，最小且与现有行为一致的语义是
    /// 「搜索条跟着窗口走，切标签就重起第 3 层」（`restart_search` 拿的是
    /// `active()` 的文档）。把它搬进 `Buffer` 会让 1.1 顺带定义「每个标签一个独立
    /// 搜索会话」这个产品决定，而那不是本批次的范围。留在这里，1.2 改一行即可。
    pub search: Option<SearchState>,
    /// **D09**：上一次搜索条的纯逻辑状态（`Esc` / 关闭时留一份，供 F3 重用）。
    pub last_search: Option<crate::search_panel::Panel>,
    /// **批次 2.2（PLAN §4 / FR-6.2）**：快速打开（`None` = 浮层关着）。
    ///
    /// # 它**只在 `Ctrl+P` 之后才存在** —— 本批次对铁律 2 的执行点
    ///
    /// `run_window` 这一整条启动路径（映射 → 首屏 → 侧车 → 高亮 → 首帧 →
    /// `DwmFlush`）**一次都没有**碰过这个字段：它在这里是 `None`，而 `None` 意味着
    /// 文件清单（[`crate::quickopen::Catalog`]）根本没被建出来过。
    ///
    /// 第一次 `Ctrl+P` 时才建清单，而且**不在按键那一刻**建：`open_quick_open`
    /// 先让浮层以「正在建立文件清单…」的姿态出现（零 IO），再另起一个线程扫。
    /// 于是「按下 `Ctrl+P` 到看见浮层」是一次纯内存操作 —— 可执行的断言见
    /// `quickopen` 的 `overlay_opening_the_overlay_starts_no_scan` 与 `main` 里的
    /// `the_startup_path_never_touches_the_file_catalog`。
    ///
    /// # 它与 `search` 互斥，但不是靠这里保证的
    ///
    /// 两者都占正文区顶部那一条通道（`tabbar::TopChannel`）。互斥由 `key_ops` 里
    /// 那两层拦截保证（快速打开开着时 `Ctrl+F` 被吞掉，搜索条开着时 `Ctrl+P`
    /// 被吞掉）—— 与其余模式拦截同一条纪律：**键盘是唯一入口**，所以判据放在
    /// 键盘那一层就够了，不必在状态里再判一次。
    pub quick: Option<QuickState>,
    /// **D06**：命令面板（`None` = 关着）。
    pub palette: Option<PaletteState>,
    /// **批次 1.2（PLAN §3）**：关窗对话框正在问的是**哪一个标签**要关
    /// （`None` = 面板问的是「要不要退出窗口」）。
    /// # 为什么一个 `Option<usize>` 就够（而不是一个枚举）
    ///
    /// 面板上只需要区分两件事：**退出窗口** 与 **关一个标签**。前者是
    /// `WM_CLOSE`（`Alt+F4` / ×），它的语义不是「关哪一个」，所以用 `None`。
    /// 后者只需要知道关哪一个 —— 而「哪一个」在面板弹出到用户回答之间**不会变**
    /// （面板开着时三层拦截吞掉了所有能切标签的键与点击，见 `key_ops` 的表）。
    ///
    /// # 为什么它不放进 `Buffer`
    ///
    /// 判据与 `asking_close` 相同（「它描述的是不是『哪个文件』」）：它是**一次
    /// 待回答的提问**的状态，不是某个文件的属性。而且它必须与 `asking_close`
    /// 同生共死 —— 两个字段一起进、一起出（`note_close_prompt` 之后的那一行），
    /// 放进两个地方就会有一次「面板关了但标记还在」的可能。
    pub closing_tab: Option<usize>,
    /// **A01（REVIEW P0-1）**：关窗时的「逐个确认未保存标签」会话
    /// （`None` = 没有关窗会话；普通的 Ctrl+W 关标签仍只走 `closing_tab`）。
    pub close_session: Option<CloseSession>,
    /// **E02**：关标签时选了「保存」，保存完成后要关的是哪个路径。
    pub close_tab_after_save: Option<std::path::PathBuf>,
    /// **A06**：面板打开那一刻的关窗上下文。回答时用它，而不是用「回答这一刻的
    /// active」重算 —— 否则面板问 A、期间切到 B，S/N 会作用到 B。
    pub asking_ctx: Option<crate::close::CloseContext>,
    /// **批次 2.1（PLAN §4 / FR-6.1）**：文件树侧边栏（`None` = 侧边栏关着）。
    ///
    /// # 它**只在 `Ctrl+B` 之后才存在** —— 这是铁律 2 的执行点
    ///
    /// `run_window` 这一整条启动路径（映射 → 首屏 → 侧车 → 高亮 → 首帧 → `DwmFlush`）
    /// **一次都没有**碰过这个字段：它在这里是 `None`，而 `None` 意味着
    /// [`crate::filetree::Tree`] 根本没被建出来过（连那个路径字符串都没有）。
    ///
    /// 第一次 `Ctrl+B` 时才 `Tree::new()`（零 IO）+ `Tree::open()`（**一次**
    /// `read_dir`，就是用户在那一秒请求的那一层）。于是「多了一棵树，但冷启动
    /// 没有变慢」不是一句承诺：启动路径上没有任何代码能读到目录。
    /// 可执行的断言见 `filetree` 模块的 `opening_a_tree_reads_no_directory`
    /// 与 `main` 里的 `the_startup_path_never_touches_the_file_tree`。
    pub tree: Option<crate::filetree::Tree>,
    /// **批次 2.1**：侧边栏自己的滚动（从第几行开始画）。
    ///
    /// 它是**窗口**的状态而不是树的状态：树描述「哪些目录展开了」，
    /// 这个数描述「用户滚到哪儿了」。同一棵树在两个窗口里可以各有各的滚动位置
    /// （将来分屏时会需要），而一棵树只有一个展开状态。
    pub tree_scroll: usize,
    /// **批次 2.1**：侧边栏开着吗（键盘/命中测试的唯一判据）。
    ///
    /// 与 `WindowRun::tree` 分开是为了让「关掉」不必销毁树：`Ctrl+B` 两次
    /// 是用户最高频的动作，第二次必须是零 IO 的（孩子都还在 `Tree` 里）。
    /// 于是两个字段的关系是：`tree.is_some()` = 「建过」，`sidebar_open` =
    /// 「现在画不画」。`sidebar_open` 蕴含 `tree.is_some()`（`toggle_sidebar`
    /// 保证），反过来不成立。
    pub sidebar_open: bool,
    /// **批次 2.4（PLAN §4 / FR-6.3）**：当前工作区的最近文件（`None` = 还没用过）。
    ///
    /// # 它**只在 `Ctrl+P` 之后才存在** —— 与 2.1 的 `tree` / 2.2 的 `quick`
    /// 同一类判断，但这一条更硬：本字段是 [`crate::recent::load`] 的唯一调用点，
    /// 而 `load` 是「读一次最近文件」的唯一出口（记在 `recent::RECENT_READS` 上）。
    /// `main` 里的 `the_startup_path_never_touches_the_recent_list` 断言
    /// 启动路径上那个计数器的增量是 0。
    ///
    /// # 为什么同时存 `workspace` 与 `list`
    ///
    /// 因为两者会**短暂不一致**：用户按 `Ctrl+P` 时列表按那一刻的工作区读进来，
    /// 而他在浮层里 `Enter` 打开一个**别的目录**的文件之后，工作区就换了。
    /// 把「读的是哪个工作区」与「里面有什么」放在一起，就不会出现「用 A 的列表
    /// 往 B 的文件里记一条」—— 那是本模块最坏的一种错（一个工作区的记录被污染，
    /// 而用户完全看不出来）。
    pub recent: Option<RecentState>,
    /// **E04**：最近文件存储目录的测试注入点（`None` = 生产路径）。
    pub recent_store: Option<std::path::PathBuf>,
    /// **E04**：启动文件的最近记录是否已经补写（必须在 T3 打点之后）。
    pub startup_recent_recorded: bool,
    /// **批次 3.2（PLAN §5 / FR-3.7）**：项目搜索的结果列表（`None` = 侧边栏没开）。
    ///
    /// # 它与 `tree` **互斥** —— 同一个垂直通道只装得下一个
    ///
    /// 两者都占 `x = 0` 起的那一列（见 [`view::Frame::results`] 的文档）。打开
    /// 结果列表时 [`open_results`] 会先把侧边栏的树收起来（`sidebar_open = false`），
    /// 反过来 [`toggle_sidebar`] 会先把结果列表关掉。于是
    /// `TreeLayout::right_edge()` 仍然是「其余内容唯一的左缘」—— 绘制层只看到
    /// 两个 `Option` 之一有值，不需要任何「谁优先」的判断。
    ///
    /// # 它**只在 `Ctrl+Shift+F` 之后才存在**
    ///
    /// 与 2.1 的 `tree` / 2.2 的 `quick` / 2.4 的 `recent` 同一条纪律：启动路径上
    /// 它是 `None`，而 `None` 意味着**一个目录都没读**。项目搜索的扫描线程是
    /// 用户按下那个键之后才起来的（`OpenResults` → `open_results`）。
    pub results: Option<ResultsState>,
    /// **批次 4.1（PLAN §6 / 4.1）**：Markdown 大纲侧栏（`None` = 侧栏没开 / 不是 Markdown）。
    ///
    /// # 它与 `tree` / `results` **三选一** —— 同一条垂直通道
    ///
    /// 三者都占 `x = 0` 起的那一列（见 [`view::Frame::outline`] 的文档）。互斥的
    /// **唯一**执行点是 [`show_sidebar`]：`Ctrl+B` / `Ctrl+Shift+F` / `Ctrl+Shift+O`
    /// 三个开关键都先调它，于是「三选一」不可能有个别入口漏掉。绘制层只看到三个
    /// `Option` 里至多一个 `Some`，不需要任何「谁优先」的判断。
    ///
    /// # 它**只在 `Ctrl+Shift+O` 之后才存在**
    ///
    /// 与 `tree` / `quick` / `recent` / `results` 同一条纪律：启动路径上它是 `None`，
    /// `None` 意味着[`crate::outline::read_file`] **一次都没被调用**（那个函数是
    /// 读大纲文件内容的唯一出口，`outline::OUTLINE_READS` 计数）。可执行的断言见
    /// `main::tests::the_startup_path_never_reads_anything_for_the_outline`。
    pub outline: Option<OutlineState>,
    /// **B05**：文档自上次解析大纲以来是否改过。置位后下一次 `refresh_outline`
    /// 从内存重解析；不在每个按键上重解析（1 MiB 的代价不能进打字热路径）。
    pub outline_dirty: bool,
    /// **批次 4.3（PLAN §6 / 4.3）**：Markdown 自绘预览（`None` = 预览没开）。
    ///
    /// # 它占**右边**那一列，所以**不进** `hide_other_sidebars`
    ///
    /// 左边那条垂直通道上住着三样东西（文件树 / 结果列表 / 大纲，三选一）。预览锚在
    /// **客户区右缘**，与它们在像素上不相交 —— 于是「大纲在左、预览在右」是一个
    /// 合法的组合，加第四样东西进那张互斥表反而是错的（用户会以为两个窗格互斥）。
    ///
    /// # 它**只在 `Ctrl+Shift+V` 之后才存在** —— 铁律 2 在预览上的执行点
    ///
    /// 与 `tree` / `quick` / `recent` / `results` / `outline` 同一条纪律：`run_window`
    /// 这一整条启动路径**一次都没有**碰过这个字段，它在这里是 `None`，而 `None`
    /// 意味着 [`crate::preview::window_from`] 与 `Document::read_range` 都**没被调用过**。
    /// 可执行的断言见 `main::tests::the_startup_path_never_reads_anything_for_the_preview`。
    pub preview: Option<PreviewState>,
    /// **P1（SETTINGS-PLAN §7）**：设置页的交互状态（`None` = 页面关着）。
    ///
    /// # 快照在这里，不在 `AppState`
    ///
    /// `AppState` 那份是**绘制镜像**（`view::SettingsPanel`，只装一屏的三列文字）。
    /// 这里是权威值：整份 [`crate::settings_page::Item`] 表 + 查询/分类/选中/滚动。
    /// `WM_PAINT` 读不到 `WindowRun`（`Document` 由 `&mut` 独占），所以两处分开 ——
    /// 与 `quick` / `results` / `outline` / `preview` 同一条纪律。
    ///
    /// # 启动时它必须是 `None` —— 铁律 2 在这一页上的执行点
    ///
    /// 设置文件（`settings.txt`）与 `PDC_*` 快照只在按 `Ctrl+,` 之后才读，所以
    /// 首帧与 T3 打点之前**一次 IO 都没有**（`run_window` 里这一行就是一个 `None`）。
    pub settings: Option<crate::settings_page::Page>,
    /// **P2**：设置页的写通道（`None` = 页面关着）。
    ///
    /// 与 `settings` 同生共死：打开页面时 `Store::load` 读一次文件，之后每一次
    /// 改值都写这一份底稿（保留未知键与注释），关页面时一起丢掉。
    pub settings_store: Option<crate::settings_store::Store>,
}

/// **批次 4.3（PLAN §6 / 4.3）**：一次预览会话的状态。
///
/// # 与 `OutlineState` 同一个形状，但**没有** `tree`
///
/// | 字段 | 哪一层 | 谁写 |
/// |---|---|---|
/// | `path` | 这份预览属于哪个文件 | 打开时一次 |
/// | `scroll` | 预览自己的滚动（**折行行号**）| 主线程（滚轮 / 键）|
/// | `flow` | 最近一次的摊平结果（一屏的块 + 行）| `refresh_preview` |
///
/// # 为什么它**不持有**解析结果（而大纲持有 `Tree`）
///
/// 因为预览只**需要一屏**的块。把「整份文档的块」存下来就是「吃全文」—— 而
/// PLAN 的验收第二条正是「大文档滚动不吃全文」。所以每次刷新都**重新**读一小段
/// （`preview::window_from`，实测 1 MiB 文档滚一屏读 6–9 KB），没有任何缓存。
///
/// 代价：每帧都要再读一次那一段（一次 `read_range`，几微秒）。收益：**内存与读量
/// 都与文档大小无关**，且「正文改了预览立刻跟着变」（没有缓存要失效）。
pub struct PreviewState {
    /// 这份预览属于哪个文件（全路径）。
    path: std::path::PathBuf,
    /// 预览顶端显示**折行行号**的第几行。
    ///
    /// 与 `OutlineState::scroll` 同一个语义（它是显示行，不是缓冲行）：预览的一行是
    /// 「一个块折出来的一段」，与缓冲行的对应由 `fold`-式的换算给出。
    scroll: u64,
    /// 最近一次摊平出来的流（`refresh_preview` 唯一的写入点）。
    flow: crate::preview::Flow,
    /// 最近一次读了多少字节（诊断：`PDC_DEBUG_PREVIEW=1` 与 `--preview-probe`）。
    pub last_read_bytes: u64,
    /// 最近一次读了几个块（诊断）。
    pub last_blocks: usize,
    /// **批次 4.4**：预览**跟不跟**正文的滚动（单向同步的开关）。
    ///
    /// # 它为什么是一个开关而不是「永远跟着」
    ///
    /// 同步的出发点是「用户在正文里滚，预览跟着指到同一处」。可是 4.3 已经给了预览
    /// 自己的滚轮（`preview_scroll`），而那个动作的意图是**相反**的：「我要单独读
    /// 这一块，别让正文把我拉回去」。两者用同一块像素、同一份 `scroll`，只能靠一个
    /// 显式的状态区分。默认是 `true`（打开预览就是为了看正文在讲哪儿）；用户一旦
    /// 在预览上滚过一格，它翻成 `false`，直到用户回到正文区滚滚轮或按键（那时
    /// 用户已经**离开**了「单独读某一块」的意图）。
    ///
    /// 与 PLAN §6 / 4.4 的「只做单向也不影响交付」对应：这里只解决「正文 → 预览」，
    /// 而「预览 → 正文」需要的就是这个开关的**另一半**（用户滚预览时要不要把正文
    /// 拉过去），本批次没有做（见提交正文的「双向未做」）。
    follow: bool,
    /// **批次 4.4**：上一帧的同步锚点是不是「精确」的（`Window::anchor_exact`）。
    ///
    /// 诊断用（`PDC_DEBUG_PREVIEW=1` 打一行）：`false` 说明这一屏回看窗口撞满了
    /// [`crate::preview::LOOKBACK_BYTES`]，那时连「窗口起点到首行」都不完整。
    anchor_exact: bool,
    /// **批次 4.4**：上一帧用的**正文锚点**（视口顶的缓冲行）。
    ///
    /// 它是相对同步的另一半：这一帧的锚点减去它就是「正文滚了多远」，而那个差值
    /// 换算成预览的折行行数就是预览该位移的量（见 `preview::sync_delta`）。
    /// `None` = 还没有过一帧（或用户自己滚着预览、没有同步）。
    anchor_line: Option<u64>,
}

impl PreviewState {
    /// 起一个会话（**零 IO** —— 读发生在第一次 `refresh_preview`）。
    fn new(path: std::path::PathBuf) -> Self {
        Self {
            path,
            scroll: 0,
            flow: crate::preview::Flow::empty(),
            last_read_bytes: 0,
            last_blocks: 0,
            // 打开预览的意图就是「看正文在讲哪儿」（见字段文档）。
            follow: true,
            anchor_exact: true,
            anchor_line: None,
        }
    }
}

/// **批次 4.1（PLAN §6）**：一次大纲会话的状态。///
/// # 三层，与 `ResultsState` 同一个形状
///
/// | 字段 | 哪一层 | 谁写 |
/// |---|---|---|
/// | `path` | 这份大纲属于哪个文件 | 打开时一次（`open_outline`）|
/// | `tree` | 解析结果（纯逻辑）| 打开时一次 |
/// | `scroll` | 侧栏自己的滚动 | 主线程（滚轮 / 键盘）|
/// | `folds` / `set` | **批次 4.2**：映射表 + 折叠位图 | 主线程（点三角 / 键盘 / 编辑后展开）|
///
/// # 为什么它记 `path` 而不只是「当前文档的标题」
///
/// 大纲是**按文件**解析的。用户切到另一个标签时，当前那份大纲描述的已经不是屏幕上
/// 的文件了 —— [`sync_outline`] 用这个字段判「要不要重解析」，于是「切标签之后
/// 大纲还留着上一个文件的标题」这种最坏的错不会出现。
///
/// # 折叠状态为什么住在这里（批次 4.2 的核心取舍）
///
/// 三条理由写在 `crate::fold` 的模块文档第三节；这里只记落地的那一条：
/// **折叠属于「文档的结构状态」，与 `path` / `tree` 同寿**。切标签回来还在，
/// 关掉大纲再开 = 全部展开（4.1 已定下「`outline = None` 表示没有解析结果」，
/// 而新解析出来的是一张新节点表，拿旧位图去索引新表会折错节）。
pub struct OutlineState {
    /// 这份大纲属于哪个文件（全路径）。
    path: std::path::PathBuf,
    /// 解析结果（标题树 + 上界标记）。
    tree: crate::outline::Tree,
    /// 侧栏顶端显示第几个标题（虚拟化的 `first`）。
    ///
    /// **批次 4.2 起**它是**显示行**（不是节点下标）：折叠之后「第 k 个可见标题」
    /// 不再是第 k 个节点。
    scroll: usize,
    /// **批次 4.2**：显示行 ↔ 缓冲行的映射（由 `tree` + `set` 算出来，只读）。
    folds: crate::fold::Folds,
    /// **批次 4.2**：折叠位图（属于文档的结构状态）。
    set: crate::fold::FoldSet,
    /// 代码围栏里有多少个折叠块（诊断 / 状态栏用；重算一次就更新）。
    pub last_hidden: u64,
    /// 上次重建时位图里有几个单元折着（`sync_folds` 用它判「要不要重建」）。
    ///
    /// 为什么记「位图里折了几个」而不是「位图逐位相同」：位图可能是 `4` 个单元、
    /// 而重建之后生效的块只有 `1` 个（其余被祖先盖住）。两处数字不同不是分叉，
    /// 所以判据必须是**同一个量** —— 位图的 `count()`。
    folded_seen: usize,
}

impl OutlineState {
    /// 从字节建一份大纲（**调用方负责读字节** —— 于是本方法零 IO）。
    fn new(path: std::path::PathBuf, tree: crate::outline::Tree) -> Self {
        Self {
            path,
            tree,
            scroll: 0,
            // 新大纲 = 全部展开。理由见上面「折叠状态为什么住在这里」。
            folds: crate::fold::Folds::new(),
            set: crate::fold::FoldSet::new(),
            last_hidden: 0,
            folded_seen: 0,
        }
    }

    /// 上次重建时位图里折了几个单元。
    fn last_folded_count(&self) -> usize {
        self.folded_seen
    }

    /// 记下这次重建时的位图计数（只在 `sync_folds` 重建之后调）。
    fn remember_folded_count(&mut self, n: usize) {
        self.folded_seen = n;
    }

    /// 折叠位图的只读视图（`sync_folds` / 绘制 / 测试）。
    #[cfg_attr(not(test), allow(dead_code))]
    fn folded(&self) -> &crate::fold::FoldSet {
        &self.set
    }

    /// 映射表的只读视图。
    #[cfg_attr(not(test), allow(dead_code))]
    fn folds(&self) -> &crate::fold::Folds {
        &self.folds
    }
}

/// **D06**：最小命令面板的状态（查询 + 过滤后的命令 + 选中项）。
pub(crate) struct PaletteState {
    query: String,
    rows: Vec<crate::commands::Command>,
    /// **E16**：语言选择模式（行来自 `lang_rows` 而不是命令表）。
    languages: bool,
    lang_rows: Vec<projectdocs_text::Lang>,
    selected: usize,
}

impl PaletteState {
    fn new() -> Self {
        let mut s = Self {
            query: String::new(),
            rows: Vec::new(),
            languages: false,
            lang_rows: Vec::new(),
            selected: 0,
        };
        s.refilter();
        s
    }

    fn new_languages() -> Self {
        let mut s = Self {
            query: String::new(),
            rows: Vec::new(),
            languages: true,
            lang_rows: Vec::new(),
            selected: 0,
        };
        s.refilter();
        s
    }

    fn refilter(&mut self) {
        let needle = self.query.to_lowercase();
        if self.languages {
            self.lang_rows = projectdocs_text::Lang::all()
                .filter(|l| {
                    needle.is_empty() || l.name().to_lowercase().contains(&needle)
                })
                .collect();
            if self.lang_rows.is_empty() {
                self.selected = 0;
            } else {
                self.selected = self.selected.min(self.lang_rows.len() - 1);
            }
            return;
        }
        self.rows = crate::commands::table()
            .iter()
            .filter(|m| {
                needle.is_empty()
                    || m.label.to_lowercase().contains(&needle)
                    || m.accel.to_lowercase().contains(&needle)
            })
            .map(|m| m.command)
            .collect();
        if self.rows.is_empty() {
            self.selected = 0;
        } else {
            self.selected = self.selected.min(self.rows.len() - 1);
        }
    }

    fn selected_command(&self) -> Option<crate::commands::Command> {
        self.rows.get(self.selected).copied()
    }

    fn selected_language(&self) -> Option<projectdocs_text::Lang> {
        self.lang_rows.get(self.selected).copied()
    }

    fn len(&self) -> usize {
        if self.languages {
            self.lang_rows.len()
        } else {
            self.rows.len()
        }
    }

    fn label(&self, i: usize) -> Option<&'static str> {
        if self.languages {
            self.lang_rows.get(i).map(|l| l.name())
        } else {
            self.rows
                .get(i)
                .map(|c| crate::commands::meta(*c).label)
        }
    }
}

/// **E16**：前台转码进度。
#[derive(Clone, Copy)]
struct ConvertUi {
    percent: u32,
    paused: bool,
}

/// **批次 3.2（PLAN §5 / FR-3.7）**：一次项目搜索会话。
///
/// # 三层，与 `QuickState` 同一个形状
///
/// | 字段 | 哪一层 | 谁写 |
/// |---|---|---|
/// | `query` | 用户敲的那一行字（输入条，纯逻辑） | 主线程，每次按键 |
/// | `list` | 结果集 + 三种状态（`results::List`） | 后台线程写、主线程读 |
/// | `scroll` / `selected` | 列表自己的滚动与选中项 | 主线程（键盘/滚轮/点击） |
///
/// # 为什么 `list` 是 `Arc<Mutex<List>>` 而不是「一个通道送结果」
///
/// 与 `QuickState::job` 同一条理由，但这一条更硬：**流式**要求后台线程每扫完一个
/// 文件就把命中**加进**同一份结果集（而不是攒着最后一次性送出）。`Mutex` 让两边
/// 共享同一个 `List`，而锁只在一端的「取一次 `&mut` / `&`」期间持有 ——
/// 后台线程在两批命中之间才拿锁，主线程在刷新一屏时才拿锁。
///
/// 另一条路（后台线程持有一份、主线程每次克隆整份）会在 2 万条结果时每帧克隆
/// 一次 —— 那正是任务书「绘制路径不许 clone 大 Vec」要挡的事。
pub struct ResultsState {
    /// 用户敲的查询词（原样）。
    ///
    /// # 为什么它同时也在 `list.needle()` 里
    ///
    /// `list.needle()` 是**扫描开始那一刻**定下的词（结果集属于它）。而输入条上
    /// 显示的是用户**现在**敲的字。两者在「用户继续打字、后台还在扫上一个词」时
    /// 会不同 —— 与 `QuickState::chain_done_for` 同一个坑：界面必须知道
    /// 「这份结果对应的是哪个词」，否则用户会看到上一个词的命中。
    query: String,
    /// 结果集与状态（后台线程在写）。
    list: std::sync::Arc<std::sync::Mutex<crate::results::List>>,
    /// 后台扫描任务（`None` = 没在扫了）。
    job: Option<ResultsJob>,
    /// 列表顶端显示第几条结果（虚拟化的 `first`）。
    scroll: usize,
    /// 选中的是第几条（`None` = 没有选中 —— 用户还没按方向键/点）。
    selected: Option<usize>,
}

impl ResultsState {
    /// 起一个会话：建一份空的 `List`，**零 IO**（扫描是 `ResultsJob::spawn` 的事）。
    fn new(root: std::path::PathBuf, needle: &str) -> Self {
        let mut list = crate::results::List::start(root, needle, std::time::Instant::now());
        if needle.is_empty() {
            // **B07**：没有查询词就不该出现「正在搜索…」；这是一个空态。
            list.idle();
        }
        Self {
            query: needle.to_string(),
            list: std::sync::Arc::new(std::sync::Mutex::new(list)),
            job: None,
            scroll: 0,
            selected: None,
        }
    }

    /// 请求取消：立刻置状态、置标志（`Esc` / 关窗 / 换词时调）。
    ///
    /// 与 `QuickState::shut` 同一条纪律：先让**界面**变成「已取消」，再让线程停下。
    /// 顺序反过来会给「线程还在写、界面已经说完了」留一个窗口。
    fn shut(&mut self) {
        if let Some(job) = self.job.take() {
            job.cancel
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.list
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancel();
    }
}

/// **批次 3.2**：项目的后台搜索任务（`traverse::walk` + `results::run`）。
///
/// 与 [`ChainJob`] 的差别只有一条，而它是本批次的核心：**结果流式发布**。
/// `results::run` 在第一个命中的文件扫完时就调 `on_publish`，那一条
/// `PostMessageW` 让主线程在下一帧把命中画出来 —— 而不是等 20 万个文件扫完。
struct ResultsJob {
    /// 取消标志（`Esc` / 关窗 / 查询变了就置位）。
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl ResultsJob {
    /// 起一个后台扫描。
    ///
    /// `list` 是**共享的**那一份（`Arc`）：后台线程只往它里面追加，不持有任何
    /// `WindowRun` 的字段 —— 与 `ChainJob::spawn` 同一条边界（那个线程只碰它自己
    /// 那份 `Vec<FileRef>`）。
    fn spawn(
        hwnd: HWND,
        list: std::sync::Arc<std::sync::Mutex<crate::results::List>>,
        query: String,
    ) -> Option<Self> {
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let c = cancel.clone();
        let hwnd_val = hwnd.0 as usize;
        // 线程里用 `Arc` 的克隆；`list` 本身留给「线程起不来」那条分支
        // （它要在主线程上把结果标成「不全」）—— 两个引用指向同一份。
        let worker_list = list.clone();
        // 进度：与清单扫描**不是同一份**（`traverse::Progress` 每轮新建）。
        // 共享一份会让「快速打开的『已扫 N 个』」与「项目搜索的『已扫 N 个』」
        // 互相污染 —— 而那正是 2.2/2.4 反复记下的那条纪律（一个计数器只该为
        // 它自己那一件事作证）。
        let progress = crate::traverse::Progress::new();
        let spawned = std::thread::Builder::new()
            .name("pdc-search-files".into())
            .spawn(move || {
                let mut guard = worker_list.lock().unwrap_or_else(|e| e.into_inner());
                let mut notify = || {
                    // SAFETY: `hwnd_val` 是本进程自己的窗口；`PostMessageW` 只排队
                    // 一条消息、不碰窗口对象的内容，即使窗口刚被销毁也只是返回错误。
                    unsafe {
                        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                            Some(HWND(hwnd_val as *mut core::ffi::c_void)),
                            WM_PDC_QUICK_READY,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                };
                let _ = crate::results::run(
                    &mut guard,
                    &crate::quickopen::RealScanner,
                    &crate::chain::RealTextSource,
                    &c,
                    &progress,
                    &mut notify,
                );
            })
            .is_ok();
        if !spawned {
            // 线程起不来：把结果标成「不全」并结束，界面进入「已取消，没有找到」
            // 而不是永远挂着「正在搜索…」。与 `ChainJob::spawn` 的失败分支同一条纪律。
            //
            // `list` 在这里还是**独占**的（刚由 `ResultsState::new` 建出来，那个
            // 线程根本没起来），所以 `lock` 不可能失败 —— 用 `unwrap_or_else`
            // 而不是 `if let`：一个毒化的 `Mutex` 不该让「找不到线程」这件事
            // 退化成「什么都不做」（那会让界面永远停在「正在搜索…」，正是本分支
            // 要避免的样子）。
            list.lock()
                .unwrap_or_else(|e| e.into_inner())
                .cancel();
            return None;
        }
        let _ = query;
        Some(Self { cancel })
    }
}

impl Drop for ResultsJob {
    /// 丢掉任务时置取消标志（与 `ChainJob` 同一条纪律：不等它结束）。
    fn drop(&mut self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// **批次 2.4（PLAN §4 / FR-6.3）**：一次快速打开会话里的最近文件。
///
/// 它比 `SearchState` / `QuickState` 都轻：没有后台任务、没有进度、没有取消 ——
/// 因为读一份 ≤ [`crate::recent::MAX_ENTRIES`] 行的文本是微秒级的，为它起线程
/// 只会多一次消息往返。生命周期与快速打开浮层**同生共死**
/// （[`close_quick_open`] 时清掉）：它只服务于那个浮层的「空查询时的默认列表」。
pub struct RecentState {
    /// 这份列表属于哪个工作区（见本类型的文档）。
    pub workspace: std::path::PathBuf,
    /// 列表本身。
    pub list: crate::recent::List,
}

/// **批次 2.4**：本进程至今读了几次最近文件（`recent::RECENT_READS`）。
///
/// # 为什么它是第四个计数器
///
/// 前三个各数一类东西（树的目录项 / 清单的目录项 / 链式查询的文件内容），
/// 本模块数的是**一个自己写的文件**。合成一个会让「启动一个目录项都没读」
/// 那条既有断言在有人加了最近文件读之后变成一句假话（它的增量会变成 1，
/// 而原因与那三条断言要防的东西无关）。分开之后四条各管各的。
#[cfg(test)]
pub(crate) fn recent_reads_for_test() -> u64 {
    crate::recent::reads()
}

/// **P7**：一次搜索会话的全部状态。
///
/// # 三层的分工在这个结构里看得见
///
/// | 字段 | 哪一层 |
/// |---|---|
/// | `panel` | 键盘与文案（第 1/2/3 层共用） |
/// | `visible` | **第 1 层**：视口那几十行的命中（每帧重算，不存） |
/// | `nearby` | **第 2 层**：光标附近（`update_lookup` 时重算） |
/// | `job` / `hits` | **第 3 层**：全文件流式结果（后台线程 + 轮询） |
/// | `current` | 当前停在第几处（跳转用） |
///
/// # 为什么要 `hits: Vec<Hit>` 与 `job: Option<SearchJob>` 并存
///
/// `job` 是**正在跑的那一次**；跑完之后它的命中搬进 `hits` 并把 `job` 置 `None`
/// （`SearchJob::take_finished` 取走结果）。这样「有没有搜索在跑」只需要看
/// `job.is_some()`，而「有多少处可跳转」只看 `hits`。
pub struct SearchState {
    /// 键盘状态与文案。
    panel: crate::search_panel::Panel,
    /// 第 3 层的后台任务（`None` = 没在跑）。
    job: Option<projectdocs_core::SearchJob>,
    /// 第 3 层的命中（已完成的；按偏移升序）。
    hits: Vec<projectdocs_core::Hit>,
    /// 第 3 层跑完了吗（`false` + `job.is_none()` = 还没有全文件结果）。
    complete: bool,
    /// 命中被截断了吗（超过 `SearchJob::MAX_HITS`）。
    truncated: bool,
    /// **C05**：命中总数（截断时 > `hits.len()`）。状态栏显示它，而不是截断后的
    /// 向量长度。
    hit_count: u64,
    /// 当前停在「第几处」对应的下标（跳转与「n/m」显示用；`None` = 没有）。
    current: Option<usize>,
    /// **第 1 层**的命中数（视口内）—— 每帧重算，只用于状态栏那一个数字。
    visible_hits: u64,
    /// **0.5**：打开搜索条那一刻的选区快照（`Alt+R`「仅在选区」的范围来源）。
    ///
    /// # 为什么是**快照**，不是「每次都读当前选区」
    ///
    /// 跳到第一处之后，光标/选区会被改写成「命中的那一段」。若范围每帧重读选区，
    /// 「仅在选区」搜索就会在下一次按键之后悄悄变成「只搜那一处命中」——
    /// 范围自己越缩越小。拍一次快照，会话内不变，才是用户预期的那个范围。
    ///
    /// 详情见 `crate::search_panel::range::Snapshot` 的文档。
    snapshot: crate::search_panel::range::Snapshot,
}

impl SearchState {
    /// 新建一次会话。
    ///
    /// `snapshot` 由 `open_search` 在**打开这一刻**拍一次（见那儿的注释）。
    fn new(replace_mode: bool, snapshot: crate::search_panel::range::Snapshot) -> Self {
        Self {
            panel: crate::search_panel::Panel::new(replace_mode),
            job: None,
            hits: Vec::new(),
            complete: false,
            truncated: false,
            hit_count: 0,
            current: None,
            visible_hits: 0,
            snapshot,
        }
    }

    /// 后台任务的进度（给状态栏用）：`Some((命中数, 百分比, 完整))`。
    fn progress(&self) -> Option<(u64, u32, bool)> {
        match &self.job {
            Some(job) => Some((job.hit_count(), job.percent(), false)),
            None if self.complete => Some((self.hit_count.max(self.hits.len() as u64), 100, true)),
            // 还没有全文件结果（模式刚改、后台还没起）。
            None => None,
        }
    }
}

/// **批次 2.2（PLAN §4 / FR-6.2）**：一次快速打开的会话状态。
///
/// # 三个字段各属一层，分层与 `SearchState` 一致
///
/// | 字段 | 哪一层 | 谁写 |
/// |---|---|---|
/// | `overlay` | 键盘与查询串（纯逻辑，`quickopen::Overlay`） | 主线程（`run_op`），**每次按键** |
/// | `rows` | 候选（内存里的下标，已排序已截断） | 主线程，每次查询变了重排 |
/// | `job` | 文件清单（后台扫描 + 进度 + 取消） | `job` 自己一个线程，主线程只读 |
///
/// # `rows` 里存的是**下标**，不是 `String`
///
/// 与 `SearchState::hits` 存 `Hit` 同一条纪律：候选是「清单里的第几条」，显示时
/// 才由 `Catalog::display(i)` 补出绝对路径。存 `String` 会让每次按键分配
/// 4096 条路径（约 250 KB），而那 4096 条里用户只看得到 12 条。
///
/// # `job` 为什么是 `Arc<Mutex<Catalog>>` 而不是「一个线程 + 一个通道」
///
/// 因为主线程**每次按键都要读清单**（`rank` 是线性扫全表），而通道只能送一次结果 —
/// 送完之后清单必须在主线程手里。`Arc<Mutex<_>>` 让两个线程共享同一份：
/// 后台线程在写（扫描中）时主线程读到的是一份「到目前为止」。锁只在
/// 「取一次 `&Catalog`」的那一刻持有 —— `rank` 全程在读、且最多 8 ms，
/// 而扫描线程在两次 `read_dir` 之间才拿锁，所以两者不会把对方卡住。
pub struct QuickState {
    /// 键盘状态 + 查询串。
    overlay: crate::quickopen::Overlay,
    /// 候选（清单里的下标，按分数排好、已截断到 `quickopen::LIMIT`）。
    rows: Vec<usize>,
    /// **批次 2.3**：链式查询（`#文本` / `@符号`）的候选 —— 「哪个文件的第几行」。
    ///
    /// # 为什么它不并进 `rows`
    ///
    /// `rows` 的元素是「清单里的第几条」，而链式查询的候选是「第几个文件里的
    /// **第几行**」—— 两者是不同的东西。把行号塞进 `rows` 要一个并行的
    /// `Vec<u64>`，而那两个向量必须**永远等长**：一条错位就会让 `Enter` 跳到
    /// 另一个文件的行上，而那是最难发现的一类错。分成两个字段之后，
    /// 「哪一种查询在用哪一个」由 [`crate::chain::Query`] 决定，错位写不出来。
    ///
    /// 它存 `TextHit`（含 `preview`）而不是下标：这一类候选的**显示内容**就是
    /// 「哪一处命中的哪一行原文」，用户选的是「哪一处」，不是「哪个文件」。
    chain_rows: Vec<crate::chain::TextHit>,
    /// **批次 2.3**：`@` / `#` 的后台扫描（`None` = 当前没有任务在跑）。
    ///
    /// 与本结构的 `job`（清单）**互不等待**：这个任务的线程只碰它自己那份
    /// `Vec<FileRef>` 快照，从不锁 `job` 的 `Mutex` —— 于是用户继续敲字符时
    /// 主线程的 `rank` 不会被后台的读文件卡住。
    chain_job: Option<ChainJob>,
    /// **批次 2.3**：链式查询的最新结果（`truncated` / `files_scanned` 要显示）。
    ///
    /// 它与 `chain_rows` 是同一件事的两个分量（一个给绘制、一个给提示语），
    /// 一起由 `poll_chain` 写。
    chain_scan: Option<crate::chain::TextScan>,
    /// **批次 2.3**：上一次**采纳**的查询串（`poll_chain` 写它）。
    ///
    /// # 为什么需要一个独立字段，而不是「看 `chain_scan` 是不是 Some」
    ///
    /// 因为「有结果」与「有**当前查询**的结果」是两件事：
    /// `#TODO` 的结果在手上，而用户已经把查询改成了 `#TODOs` —— 那时
    /// `chain_scan` 是 `Some`，但它对应的是旧查询。用这个字段当判据，
    /// `maybe_start_chain` 的「要不要重起」就只有一个答案：**查询串不同就重起**。
    chain_done_for: Option<String>,
    /// **批次 2.3**：链式查询的**错误**文案（模式非法时那句人话）。
    ///
    /// # 为什么它不挤进 `chain_scan`
    ///
    /// `TextScan` 的三个字段（命中 / 扫了几个文件 / 是否截断）描述的是一次**成功的**
    /// 扫描。模式非法时那次扫描根本不存在，把它塞进 `truncated` 会让界面说
    /// 「只扫了 0 个文件，结果可能不全」—— 那是一句**错的**说明（真实原因是
    /// 「`(` 暂不支持」）。所以错误走一个独立的字段，`chain_title` 优先看它。
    chain_error: Option<String>,
    /// 文件清单（后台线程在写、主线程在读）。
    job: Option<std::sync::Arc<std::sync::Mutex<crate::quickopen::Catalog>>>,
    /// 取消标志（`Arc` 是为了让 `Drop` 之后的线程也能看到「别再扫了」）。
    ///
    /// # 为什么取消必须由 `Arc` 持有而不是由线程自己判「任务还在不在」
    ///
    /// 用户按 `Esc` 之后 `QuickState` 整个被丢掉，而后台线程还活着（它正卡在一次
    /// `read_dir` 里）。没有这个标志，它会把剩下的几十万个目录**在后台读完**再
    /// 默默丢掉结果 —— 用户看不到任何东西，而磁盘灯亮了 0.1 秒。
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// 扫描线程是否已经结束（用它决定「还在建清单」那一行字什么时候消失）。
    scanning: bool,
    /// **批次 3.1**：遍历进度的只读句柄（与 `Catalog::progress` 是**同一个** `Arc`）。
    ///
    /// # 为什么要在这里存一份
    ///
    /// `refresh_quick` 在画「正在建立文件清单…」那一行时要读进度，而它**已经
    /// 持着** `job` 那把 `Mutex`（用来跑 `rank` 与取候选路径）。若它也去
    /// `job.lock().progress()`，那是在同一个锁上再取一次 —— 而更实际的问题是
    /// `Arc` 的克隆要经过那把锁。存在这里之后，进度是一个**独立的** `Arc`，
    /// 主线程读它不需要碰清单锁（后台线程写它也不需要）。
    ///
    /// 它与清单指向同一份 `Progress`：`QuickState::new` 从 `Catalog::progress()`
    /// 克隆，所以两者不可能分叉。
    progress: std::sync::Arc<crate::traverse::Progress>,
}

impl QuickState {
    /// 起一个新会话：浮层立刻可显示，清单**还没开始扫**（零 IO）。
    ///
    /// `root` 是扫描的根（由 `open_quick_open` 算出，见 `workspace_root_for_tree`）。
    fn new(root: std::path::PathBuf) -> Self {
        let catalog = crate::quickopen::Catalog::new(root);
        // 进度句柄与清单**指向同一份** `Progress`（见 `QuickState::progress` 的文档）。
        let progress = catalog.progress();
        Self {
            overlay: crate::quickopen::Overlay::open(),
            rows: Vec::new(),
            chain_rows: Vec::new(),
            chain_job: None,
            chain_scan: None,
            chain_done_for: None,
            chain_error: None,
            job: Some(std::sync::Arc::new(std::sync::Mutex::new(catalog))),
            cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            scanning: false,
            progress,
        }
    }

    /// 请求取消并摘下清单（`Esc` / 关窗 / 重新打开时调）。
    ///
    /// 先置标志再丢掉 `job`：顺序反过来会给「线程正在写」留下一个窗口 —— 而
    /// 那个窗口里的写没有意义（结果没人要了）。
    ///
    /// # 为什么它是 `pub` 而不是私有
    ///
    /// 因为「取消」是**用户的一个动作**（`Esc`），而本类型的其余字段只被
    /// `app` 自己写。把取消单独暴露出来，是为了让「谁能让扫描停下」在类型上
    /// 有一个明确的答案 —— 而不是「任何拿到 `&mut WindowRun` 的地方都能
    /// 顺手 `job = None`」。
    pub fn shut(&mut self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.job = None;
        self.rows.clear();
        self.scanning = false;
        // **批次 2.3**：链式查询的任务也一起停（`ChainJob` 的 `Drop` 置取消标志）。
        self.chain_job = None;
        self.chain_rows.clear();
        self.chain_scan = None;
        self.chain_done_for = None;
        self.chain_error = None;
    }
}

impl Drop for QuickState {
    /// `QuickState` 被丢掉（`Esc` / 关窗）时告诉后台扫描「别扫了」。
    ///
    /// 只置标志、不等它结束：等待会把「按 `Esc` 到窗口恢复响应」变成一次最长
    /// 一个目录的阻塞，而用户按下 `Esc` 的期望是**立刻**回到正文。
    fn drop(&mut self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

// ── 批次 2.3：链式查询（`文件:行` / `@符号` / `#文本`）的后台任务 ────────────

/// 一次 `@` / `#` 的后台扫描。
///
/// # 为什么它比 `SearchJob` 简单一个数量级
///
/// `SearchJob` 服务的是「**当前文档**的全文件搜索」：1 GiB 文件、边扫边出结果、
/// 进度百分比、取消延迟 < 1 ms。本任务扫的是**一堆小文件的前 1 MiB**，
/// 总耗时几十毫秒量级（见 `chain::MAX_FILES_SCANNED`）——所以：
///
/// - **不做进度**（几十毫秒内做完，进度条只会闪一下）；
/// - **不做流式**（扫完一次性给结果，用户看不到中间差别）；
/// - **取消只置一个 `AtomicBool`**，线程在**每个文件之前**看一次 —— 粒度是
///   「一个文件」，实测 < 1 ms（与 `search_panel` 的取消延迟同一个量级）。
///
/// # 它持有的是自己的一份清单快照
///
/// `files: Vec<FileRef>` 在起线程那一刻就定型 —— 后台线程**从不**锁
/// `QuickState::job` 那把 `Mutex`（主线程每敲一个字符都要拿它跑 `rank`）。
/// 于是「用户在扫描期间继续打字」不会被后台的读文件卡住。
struct ChainJob {
    /// 取消标志（`Esc` / 关窗 / 查询变了就置位）。
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// 结果槽：`None` = 还在跑；`Some` = 扫完了（可能带截断标记）。
    result: std::sync::Arc<std::sync::Mutex<Option<crate::chain::TextScan>>>,
    /// 这一次扫的是什么查询串（主线程用它判断「这个结果还是当前查询的吗」）。
    ///
    /// # 为什么必须存它
    ///
    /// 用户在 `#TODO` 之后继续敲一个字符变成 `#TODOs`，旧任务可能**先**扫完。
    /// 若主线程无条件采纳那个结果，浮层里会出现 `#TODO` 的候选，而输入条上写着
    /// `#TODOs` —— 用户按 `Enter` 会跳到一处**他已经改主意不要了**的地方。
    /// 判据是「查询串逐字相同」，而不是「是不是同一个任务」（任务已经换了）。
    query: String,
    /// **批次 3.2**：只把这些**相对路径**交给后台线程扫（`None` = 不限制，扫全部候选）。
    ///
    /// # 为什么需要它
    ///
    /// 项目搜索（`Ctrl+Shift+F`）与 `#文本` 复用**同一个**扫描内核
    /// （`chain::scan_text_cancellable`）—— 那是「不新开第二套搜索实现」这条纪律的
    /// 落地方式。两者的差别只有一处：**候选从哪来**。
    ///
    /// - `#文本`：`chain::text_candidates(&catalog)` —— 取清单里前 2000 个（浅层优先），
    ///   因为它服务的是一个 12 行的浮层，撞上 2000 就如实标截断；
    /// - 项目搜索：`results::run` **自己遍历**（`traverse::walk`，遵守 `.gitignore`），
    ///   因为它要把结果流式发布到侧边栏，而不是塞进浮层。
    ///
    /// 存的是 `Vec<String>`（新文件**不会**在监看时新增），于是「哪些文件要扫」在起线程
    /// 那一刻就定型 —— 与 `files: Vec<FileRef>` 同一条纪律（后台线程不共享主清单）。
    filter: Option<std::collections::HashSet<String>>,
}

impl ChainJob {
    /// 起一个 `#文本` 的后台扫描。
    fn spawn_text(
        hwnd: HWND,
        root: std::path::PathBuf,
        files: Vec<crate::chain::FileRef>,
        pattern: projectdocs_core::Pattern,
        query: String,
    ) -> Self {
        let filter: std::collections::HashSet<String> =
            files.iter().map(|f| f.rel.clone()).collect();
        let mut job = Self::spawn(hwnd, "pdc-chain-text", query, move |cancel, result| {
            let scan = crate::chain::scan_text_cancellable(
                crate::chain::Root(&root),
                &files,
                &pattern,
                &crate::chain::RealTextSource,
                cancel,
            );
            *result = Some(scan);
        });
        job.filter = Some(filter);
        job
    }

    /// 起一个 `@符号` 的后台扫描。
    fn spawn_symbol(
        hwnd: HWND,
        root: std::path::PathBuf,
        files: Vec<crate::chain::FileRef>,
        name: String,
        query: String,
    ) -> Self {
        let filter: std::collections::HashSet<String> =
            files.iter().map(|f| f.rel.clone()).collect();
        let mut job = Self::spawn(hwnd, "pdc-chain-symbol", query, move |cancel, result| {
            let scan = crate::chain::scan_symbols_cancellable(
                crate::chain::Root(&root),
                &files,
                &name,
                &crate::chain::RealTextSource,
                cancel,
            );
            *result = Some(scan);
        });
        job.filter = Some(filter);
        job
    }

    /// 两件事的公共骨架：起线程 → 扫 → 写结果槽 → 通知主线程。
    fn spawn(
        hwnd: HWND,
        thread_name: &'static str,
        query: String,
        work: impl FnOnce(&std::sync::atomic::AtomicBool, &mut Option<crate::chain::TextScan>)
            + Send
            + 'static,
    ) -> Self {
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let result: std::sync::Arc<std::sync::Mutex<Option<crate::chain::TextScan>>> =
            std::sync::Arc::new(std::sync::Mutex::new(None));
        let (c, r) = (cancel.clone(), result.clone());
        let hwnd_val = hwnd.0 as usize;
        let started = std::thread::Builder::new()
            .name(thread_name.into())
            .spawn(move || {
                let mut slot = None;
                work(&c, &mut slot);
                *r.lock().unwrap_or_else(|e| e.into_inner()) = Some(slot.unwrap_or_default());
                // SAFETY: `hwnd_val` 是本进程自己的窗口；`PostMessageW` 只排队一条
                // 消息、不碰窗口对象的内容，即使窗口刚被销毁也只是返回错误。
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                        Some(HWND(hwnd_val as *mut core::ffi::c_void)),
                        WM_PDC_QUICK_READY,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            })
            .is_ok();
        if !started {
            // 线程起不来（内存不足之类）：立刻放一个「空且**截断**」的结果，让界面
            // 进入「无匹配（结果可能不全）」而不是永远挂着「正在扫描…」。与
            // `SearchJob::spawn` 的失败分支同一条纪律：如实，不假装。
            *result.lock().unwrap_or_else(|e| e.into_inner()) = Some(crate::chain::TextScan {
                truncated: true,
                ..Default::default()
            });
        }
        Self {
            cancel,
            result,
            query,
            filter: None,
        }
    }
}

impl Drop for ChainJob {
    /// 丢掉任务时置取消标志（与 `QuickState` 同一条纪律：不等它结束）。
    fn drop(&mut self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

// ── 批次 2.2：快速打开 ────────────────────────────────────────────────────

/// **批次 2.2（PLAN §4 / FR-6.2）**：`Ctrl+P` —— 打开快速打开浮层。
///
/// # 三件事，顺序不能反
///
/// 1. **先让浮层出现**（零 IO）：建 `QuickState`、写 `AppState::quick`、
///    请求重绘。用户在这一帧看到的是「快速打开：正在建立文件清单…」。
/// 2. **再起一个后台线程扫**（`Catalog::build`）。它把清单写进
///    `Arc<Mutex<Catalog>>`，主线程在消息间隙轮询。
/// 3. 扫描完成时（`poll_quick`）把第一屏候选填上。
///
/// # 与三层模式拦截的关系
///
/// 本函数**不做**任何拦截判断 —— 那道判断在 `key_ops` 里（`Ctrl+P` 只在正文
/// 模式下产生 `ScrollOp::OpenQuick`）。这里只处理一种「已经到了主线程」的情形：
/// 已经开着的时候再按一次 `Ctrl+P` 是**重置**（等于是关掉再打开）。
/// 那与 `Ctrl+F` 在搜索条开着时再次按下的行为一致（重起一次会话）。
///
/// # 为什么扫描要放到线程里，明明只要 117 ms
///
/// 因为 117 ms 已经是**帧预算的十几倍**（8 ms）。在一个同步路径上做它，用户会
/// 看到「按下 `Ctrl+P`、窗口卡住、然后浮层突然出现」—— 而浮层出现得越晚，
/// 他越可能以为快捷键没生效、于是再按一次（那会再扫一遍）。异步之后，浮层在
/// **下一帧**就出现，清单到达时候选自己出现。
///
/// 另外「最坏情况」不止 117 ms：一个网络驱动器上的仓库、或者一个 50 万文件的
/// 巨型 monorepo（撞到 `MAX_ENTRIES`）都可能是几秒。异步 + 可取消正是为它们。
/// **D06**：打开命令面板（`Ctrl+Shift+P`）。
fn open_palette(hwnd: HWND, run: &mut WindowRun) {
    if run.palette.is_some() {
        close_palette(hwnd, run);
    }
    run.palette = Some(PaletteState::new());
    refresh_palette(hwnd, run);
    invalidate(hwnd, DirtyRegion::whole());
}

/// **E16**：打开命令面板并预填查询（状态栏编码/EOL 段用）。
fn open_palette_query(hwnd: HWND, run: &mut WindowRun, query: &str) {
    open_palette(hwnd, run);
    if let Some(p) = run.palette.as_mut() {
        p.query.clear();
        p.query.push_str(query);
        p.selected = 0;
        p.refilter();
    }
    refresh_palette(hwnd, run);
    invalidate(hwnd, DirtyRegion::body_only());
}

/// **E16**：语言手动覆盖的选择面板。
fn open_language_palette(hwnd: HWND, run: &mut WindowRun) {
    run.palette = Some(PaletteState::new_languages());
    refresh_palette(hwnd, run);
    invalidate(hwnd, DirtyRegion::body_only());
}

/// 把过滤后的命令写成 `QuickPanel`（复用快速打开的绘制与顶部通道几何）。
fn refresh_palette(hwnd: HWND, run: &mut WindowRun) {
    let Some(p) = run.palette.as_mut() else {
        return;
    };
    let (w, h) = client_size(hwnd);
    let scale = projectdocs_platform::dpi_scale(hwnd);
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let count = p.len().min(crate::quickopen::VISIBLE_ROWS);
    let layout = crate::quickopen::layout_in(
        0,
        w,
        h,
        scale,
        view::scaled_prompt_height(scale),
        view::scaled_line_height(scale).max(1),
        count,
        0,
        chrome_top(),
    );
    let rows: Vec<Vec<u16>> = (0..p.len())
        .take(crate::quickopen::VISIBLE_ROWS)
        .filter_map(|i| p.label(i).map(view::to_wide))
        .collect();
    let panel = view::QuickPanel {
        layout,
        prompt: view::to_wide(&format!(
            "{}：{}",
            if p.languages { "语言" } else { "命令" },
            p.query
        )),
        rows,
        selected: (p.len() > 0).then_some(p.selected),
        is_dir: Vec::new(),
        is_recent: false,
    };
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.quick = Some(panel);
            s.palette_open = true;
            s.pending = DirtyRegion::body_only();
        }
    });
}

/// 关闭命令面板。
fn close_palette(hwnd: HWND, run: &mut WindowRun) {
    run.palette = None;
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.quick = None;
            s.palette_open = false;
            s.pending = DirtyRegion::body_only();
        }
    });
    invalidate(hwnd, DirtyRegion::whole());
}

/// 命令面板收一个字符。
fn palette_char(hwnd: HWND, run: &mut WindowRun, ch: char) {
    if let Some(p) = run.palette.as_mut() {
        p.query.push(ch);
        p.selected = 0;
        p.refilter();
    }
    refresh_palette(hwnd, run);
    invalidate(hwnd, DirtyRegion::body_only());
}

fn palette_backspace(hwnd: HWND, run: &mut WindowRun) {
    if let Some(p) = run.palette.as_mut() {
        p.query.pop();
        p.selected = 0;
        p.refilter();
    }
    refresh_palette(hwnd, run);
    invalidate(hwnd, DirtyRegion::body_only());
}

fn palette_move(hwnd: HWND, run: &mut WindowRun, delta: i32) {
    if let Some(p) = run.palette.as_mut() {
        if p.len() == 0 {
            return;
        }
        let n = p.len() as i32;
        p.selected = ((p.selected as i32 + delta).rem_euclid(n)) as usize;
    }
    refresh_palette(hwnd, run);
    invalidate(hwnd, DirtyRegion::body_only());
}

/// 执行选中的命令。
fn palette_confirm(hwnd: HWND, run: &mut WindowRun) {
    if run.palette.as_ref().is_some_and(|p| p.languages) {
        let lang = run.palette.as_ref().and_then(|p| p.selected_language());
        close_palette(hwnd, run);
        if let Some(lang) = lang {
            set_language(hwnd, run, lang);
        }
        return;
    }
    let command = run.palette.as_ref().and_then(|p| p.selected_command());
    close_palette(hwnd, run);
    if let Some(command) = command {
        dispatch_command(hwnd, run, command);
    }
}

/// **E16**：手动覆盖当前文档语言，并重建高亮引擎。
fn set_language(hwnd: HWND, run: &mut WindowRun, lang: projectdocs_text::Lang) {
    if let Some(buf) = run.documents.active_mut() {
        buf.lang = lang;
        buf.engine = None;
        if let Some(c) = buf.opened.conformance.as_mut() {
            c.lang = lang;
            c.lang_source = projectdocs_text::LangSource::Manual;
        }
    }
    refresh_tabs(run);
    set_content_from_active(run);
    refresh_highlight(hwnd, run);
    set_save_status(Some(format!("语言已设为 {}", lang.name())));
    update_status_position(hwnd, run);
    invalidate(hwnd, DirtyRegion::whole());
}

// ── P1（SETTINGS-PLAN §7）：设置页 ──────────────────────────────────────
//
// # 五件事，顺序固定
//
// ```text
// ① open_settings：拍快照（环境变量 + settings.txt + 运行期状态 → Item 表）
// ② refresh_settings：把「这一屏要画的三列文字 + 几何」写进 AppState 的绘制镜像
// ③ settings_*：键盘 / 滚轮 / 点击只改 Page（查询、分类、选中、滚动）
// ④ paint：读镜像，把 Frame::settings 交给 `view::draw_settings_panel`
// ⑤ close_settings：同时清镜像与几何（下一次点击不会命中一个看不见的矩形）
// ```
//
// # 为什么读盘只发生在 ①
//
// 设置页是「只读快照」，所以 `settings.txt` 只在用户按下 `Ctrl+,` 的那一刻读一次。
// 首帧与 T3 打点之前一次 IO 都没有 —— 这正是 SETTINGS-PLAN §1「不破坏启动预算」
// 在代码上的形状（与 `recent` / `quick` / `preview` 的「启动零读取」同一条纪律）。
//
// # 为什么页面必须是**模态**的
//
// 它盖住了整个正文区。若键盘还能落到正文，用户会把「以为在搜索设置」时敲的字
// 插进文档里 —— 而那时他正盯着设置页，看不到那个字符。所以 `key_ops` /
// `CharRoute` / `apply_click` / `WM_MOUSEWHEEL` 四处都在**第一时间**把它拦下来，
// 与关窗对话框同一个形状。

/// 打开 / 关闭设置页（`Ctrl+,` 是切换）。
fn open_settings(hwnd: HWND, run: &mut WindowRun) {
    if run.settings.is_some() {
        close_settings(hwnd, run);
        return;
    }
    // ① 快照：环境变量与设置文件都**只在这里**读。文件读两遍没有意义 ——
    // `Store::load` 读一次，页面拿的也是同一份模型（写通道改的也是它）。
    let env = crate::settings_page::Env::capture();
    let store = crate::settings_store::Store::load();
    let (theme, chrome) = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| (s.theme, s.chrome_mode))
            .unwrap_or((
                crate::theme::ThemeName::DEFAULT,
                crate::chrome_mode::ChromeMode::DEFAULT,
            ))
    });
    let live = crate::settings_page::Live::capture(theme, chrome);
    let items = crate::settings_page::collect(&env, Some(store.settings()), &live);
    run.settings = Some(crate::settings_page::Page::new(items));
    run.settings_store = Some(store);
    // ② 菜单层让位：页面开着时 `Alt+F` 不该在它上面弹一个菜单（`WM_SYSKEYDOWN`
    // 那条路径在 `menu_key_event` 里先问菜单焦点，所以必须真的收起菜单）。
    close_menu(hwnd);
    refresh_settings(hwnd, run);
    invalidate(hwnd, DirtyRegion::body_only());
}

/// 关闭设置页：**权威值、写通道、绘制镜像与命中几何一起清**。
///
/// 只清其中几个是这类面板最典型的 bug：屏幕上看不见了，但点击仍命中一个幽灵
/// 矩形（`settings_last_layout` 还留着上一帧的几何），或者下一次打开时写通道
/// 还拿着上一次的底稿（用户会以为文件被重新读过了）。
fn close_settings(hwnd: HWND, run: &mut WindowRun) {
    if run.settings.take().is_none() {
        return;
    }
    run.settings_store = None;
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.settings = None;
            s.settings_last_layout = crate::settings_page::Layout::default();
            s.settings_focus = crate::settings_page::Focus::Search;
            s.pending = DirtyRegion::body_only();
        }
    });
    invalidate(hwnd, DirtyRegion::body_only());
}

/// 设置页占的正文区（`settings_page` 的几何与绘制都从这里出发）。
///
/// 上缘是 `chrome_top()`（modern = 标题+菜单+工具栏之下，classic = 0），
/// 下缘是状态栏之上 —— 状态栏继续显示文档状态，页面不盖它。
fn settings_area(hwnd: HWND, scale: f32) -> crate::settings_page::Rect {
    let (w, h) = client_size(hwnd);
    let status_h = view::scaled_status_bar_height(scale);
    let top = chrome_top().max(0);
    crate::settings_page::Rect {
        left: 0,
        top,
        right: w.max(0),
        bottom: (h - status_h).max(top),
    }
}

/// 设置页一屏能放几行（与 `settings_page::layout_in` 同一个公式）。
fn settings_capacity(hwnd: HWND, scale: f32) -> usize {
    let area = settings_area(hwnd, scale);
    crate::settings_page::list_capacity(
        area.height(),
        view::scaled_prompt_height(scale),
        view::scaled_line_height(scale).max(1),
        scale,
    )
}

/// 把 `Page` 翻译成「这一屏幕画什么」，写进 `AppState` 的绘制镜像。
///
/// 只装**一屏**：`rows` 的长度 = `layout.rows.len()`（≤ 一屏行数），整份设置表
/// 留在 `WindowRun::settings`。与 `refresh_results` / `refresh_outline` 同一条纪律。
fn refresh_settings(hwnd: HWND, run: &mut WindowRun) {
    if run.settings.is_none() {
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.settings = None;
                s.settings_last_layout = crate::settings_page::Layout::default();
            }
        });
        return;
    }
    let scale = projectdocs_platform::dpi_scale(hwnd);
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let capacity = settings_capacity(hwnd, scale);
    // 选中项必须在可见窗口里（键盘移动之后、窗口缩小之后都是）。
    if let Some(page) = run.settings.as_mut() {
        page.ensure_visible(capacity);
    }
    let Some(page) = run.settings.as_ref() else {
        return;
    };
    let area = settings_area(hwnd, scale);
    let prompt_h = view::scaled_prompt_height(scale);
    let row_h = view::scaled_line_height(scale).max(1);
    let layout = crate::settings_page::layout_in(
        area,
        scale,
        prompt_h,
        row_h,
        crate::settings_page::Category::COUNT + 1,
        page.len(),
        page.selected(),
        page.first_row(),
        page.category(),
    );
    // 分类列：每一项带当前查询下的匹配数（`全部 (43)`、`编辑器 (8)`…）。
    let counts = page.counts();
    let mut categories = Vec::with_capacity(counts.len());
    categories.push(view::to_wide(&format!("全部 ({})", counts[0])));
    for category in crate::settings_page::Category::ALL {
        categories.push(view::to_wide(&format!(
            "{} ({})",
            category.name(),
            counts[category.index() + 1]
        )));
    }
    // 一屏的三列文字（「需重启」直接拼进值列 —— 见 `view::SettingsRow` 的文档）。
    let rows: Vec<view::SettingsRow> = (0..layout.rows.len())
        .filter_map(|i| page.item_at(layout.first_row + i))
        .map(|item| view::SettingsRow {
            key: view::to_wide(item.key),
            value: view::to_wide(&if item.restart {
                format!("{}（重启）", item.value)
            } else {
                item.value.clone()
            }),
            source: view::to_wide(item.source.label()),
        })
        .collect();
    // 说明行：选中项的「它影响什么」+ 默认值 + **能不能改 / 什么时候生效**。
    //
    // 这一行是 P2 的「可解释」落点：能改的项给出按键提示与应用时机，不能改的项
    // 说明原因（环境变量优先 / 内置常量 / 未接线）—— 一个「看着能按但不生效」
    // 的键比一个说明了原因的只读值糟得多。
    let footer = match page.selected_item() {
        Some(item) => {
            let mut text = format!("说明：{} · 默认 {}", item.note, item.default);
            if let Some(reason) = item.blocked_reason() {
                text.push_str(&format!(" · {reason}"));
            } else if let Some(spec) = page.selected_spec() {
                text.push_str(&format!(
                    " · {}（←→ 改值，Backspace 恢复默认）",
                    spec.apply.label()
                ));
            }
            view::to_wide(&text)
        }
        None => view::to_wide("没有匹配的设置项 · Backspace 删一个字符 · Esc 关闭"),
    };
    // 搜索行：空查询时给一句操作提示；焦点在搜索框时末尾带光标标记（与
    // `view.rs` 里那个「静态光标 ▏」同一个先例）。
    let mut search = if page.query().is_empty() {
        "设置 · 搜索全部设置（直接输入过滤）".to_string()
    } else {
        format!("设置 · 搜索：{}", page.query())
    };
    if page.focus() == crate::settings_page::Focus::Search {
        search.push('▏');
    }
    let panel = view::SettingsPanel {
        layout: layout.clone(),
        search: view::to_wide(&search),
        categories,
        rows,
        footer,
    };
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.settings = Some(panel);
            s.settings_last_layout = layout;
            // 焦点也进 `AppState`：`key_ops` 靠它决定左右键是「切分类」还是「改值」。
            s.settings_focus = page.focus();
            s.pending = DirtyRegion::body_only();
        }
    });
}

/// 设置页收一个字符（进搜索词）。
fn settings_char(hwnd: HWND, run: &mut WindowRun, ch: char) {
    let changed = run.settings.as_mut().map(|p| p.char(ch)).unwrap_or(false);
    if changed {
        refresh_settings(hwnd, run);
        invalidate(hwnd, DirtyRegion::body_only());
    }
}

/// **P2**：落实一次「改值 / 恢复默认」—— 先写盘，成功后才改页面与运行时。
///
/// 顺序与理由见 [`crate::settings_page::Edit`] 的文档：失败时屏幕上是原来那个值，
/// 与磁盘一致。
fn settings_commit(hwnd: HWND, run: &mut WindowRun, edit: crate::settings_page::Edit) {
    let Some(spec) = crate::settings_schema::spec(edit.key) else {
        return;
    };
    let shown = crate::settings_page::display_value(edit.key, &edit.value);
    let Some(store) = run.settings_store.as_mut() else {
        set_save_status(Some("设置没有保存：写通道没准备好".to_string()));
        repaint_status_bar(hwnd);
        return;
    };
    match if edit.reset {
        store.reset(spec)
    } else {
        store.set(spec, &edit.value)
    } {
        Ok(()) => {
            // **P3**：默认保存格式以**同一份 Store 底稿**为准 —— 不去重新读盘，
            // 否则「页面上改的值」与「新缓冲拿到的默认格式」可能来自两个时间点。
            if let Some(store) = run.settings_store.as_ref() {
                crate::save_format::set_defaults(crate::save_format::defaults_from_settings(
                    store.settings(),
                ));
            }
            if let Some(page) = run.settings.as_mut() {
                page.commit_edit(&edit);
            }
            apply_setting_live(hwnd, run, spec, &edit.value);
            if edit.reset {
                set_save_status(Some(format!("已恢复默认：{} = {}", edit.key, shown)));
            } else {
                set_save_status(Some(format!("设置已保存：{} = {}", edit.key, shown)));
            }
            repaint_status_bar(hwnd);
            refresh_settings(hwnd, run);
            invalidate(hwnd, DirtyRegion::body_only());
        }
        Err(message) => {
            // **不静默失败**：文件没写成时页面保持原值，状态栏说清楚为什么。
            set_save_status(Some(format!("设置没有保存：{message}")));
            repaint_status_bar(hwnd);
        }
    }
}

/// **P2**：让一次修改按 schema 声明的**应用时机**生效。
///
/// 只有 `Apply::Live` 的键在这里有动作：主题（立即重绘整窗）与软换行（重排当前
/// 文档）。`NextOpen` / `NextSave` 的键**什么都不做** —— 那正是它们声明的语义
/// （缩进在打开文件时定下、转码上限在保存时读）。
fn apply_setting_live(
    hwnd: HWND,
    run: &mut WindowRun,
    spec: &'static crate::settings_schema::Spec,
    value: &crate::settings_schema::Value,
) {
    use crate::settings_schema::Value;
    match (spec.key, value) {
        ("theme", Value::Enum(name)) => {
            if let Some(theme) = crate::theme::ThemeName::parse(name) {
                set_theme_named(hwnd, theme);
            }
        }
        ("wrap", Value::Bool(on)) => set_wrap_live(hwnd, run, *on),
        // **P2**：两项运行时偏好。滚轮行数只改字段（下一次滚动就读到新值）；
        // 光标闪烁要重装定时器 —— 旧的 `Drop` 会 `KillTimer`，所以必须先清空。
        ("mouse_wheel_lines", Value::Int(n)) => run.wheel_lines = *n as i32,
        ("caret_blink_ms", Value::Int(n)) => {
            run.caret_blink_ms = (*n).max(1) as u32;
            rearm_caret_timer(hwnd, run);
        }
        // **P2**：行号槽开关。绘制与命中都读 `AppState` 的同名字段；槽宽变了
        // 意味着列数与光标像素都要重算 —— `refollow` 是现成的唯一刷新路径。
        ("show_line_numbers", Value::Bool(on)) => {
            let on = *on;
            with_cell(|c| {
                if let Some(s) = c.state.as_mut() {
                    s.show_line_numbers = on;
                }
            });
            refollow(hwnd, run, 0);
        }
        // **P2**：滚动条宽度。绘制侧每帧从 `view::scrollbar_width()` 取，
        // 命中用的是绘制时缓存的矩形 —— 改完重画一帧即可。
        ("scrollbar.width", Value::Int(n)) => {
            crate::view::set_scrollbar_width(*n as i32);
            invalidate(hwnd, DirtyRegion::whole());
        }
        // **P3**：备份两项 —— 下一次退出 / 下一次查备份就用新值。
        ("backup_on_exit", Value::Bool(on)) => set_backup_on_exit(*on),
        ("backup_keep_days", Value::Int(n)) => crate::recovery::set_stale_days(*n as u64),
        // **P3**：保存前整理 —— 只翻对应的那一项，不重新读盘。
        ("trim_trailing_whitespace_on_save", Value::Bool(on)) => {
            let mut c = crate::save_format::cleanup();
            c.trim_trailing_ws = *on;
            crate::save_format::set_cleanup(c);
        }
        ("ensure_final_newline", Value::Bool(on)) => {
            let mut c = crate::save_format::cleanup();
            c.final_newline = *on;
            crate::save_format::set_cleanup(c);
        }
        // **P3**：自动保存 —— 更新模式 / 延迟并立即重算定时器。
        ("auto_save", Value::Enum(name)) => {
            run.autosave_mode = crate::save_format::autosave_from_name(name);
            arm_autosave(hwnd, run);
        }
        ("auto_save_ms", Value::Int(n)) => {
            run.autosave_ms = (*n).clamp(200, 60_000) as u32;
            arm_autosave(hwnd, run);
        }
        // **P4**：最近文件条数 / 切回窗口刷新文件树。
        ("recent.max", Value::Int(n)) => crate::recent::set_max_entries(*n as usize),
        ("tree.refresh_on_activate", Value::Bool(on)) => set_tree_refresh_on_activate(*on),
        // **P4**：新搜索默认值 —— 只翻被改的那一项。
        ("search.default_case_sensitive", Value::Bool(on)) => {
            let mut d = crate::search_panel::defaults();
            d.case_sensitive = *on;
            crate::search_panel::set_defaults(d);
        }
        ("search.default_whole_word", Value::Bool(on)) => {
            let mut d = crate::search_panel::defaults();
            d.whole_word = *on;
            crate::search_panel::set_defaults(d);
        }
        ("search.default_regex", Value::Bool(on)) => {
            let mut d = crate::search_panel::defaults();
            d.regex = *on;
            crate::search_panel::set_defaults(d);
        }
        // **P4**：侧栏宽度 —— 绘制与命中都经过 `filetree::panel_width`。
        ("sidebar.width", Value::Int(n)) => {
            crate::filetree::set_panel_width(*n as i32);
            invalidate(hwnd, DirtyRegion::whole());
        }
        // **P4**：预览宽度 —— 绘制与命中都经过 `preview::panel_width`。
        ("preview.width", Value::Int(n)) => {
            crate::preview::set_panel_width(*n as i32);
            invalidate(hwnd, DirtyRegion::whole());
        }
        // **P4**：退出时记住窗口位置 / 尺寸。
        ("window.remember_geometry", Value::Bool(on)) => set_remember_geometry(*on),
        // **P4**：侧栏是否显示隐藏文件（丢掉已建的树，下一次展开就重读）。
        ("sidebar.show_hidden", Value::Bool(on)) => {
            crate::filetree::set_show_hidden(*on);
            run.tree = None;
            run.tree_scroll = 0;
            invalidate(hwnd, DirtyRegion::whole());
        }
        // **P4**：文件树 / 大纲的数据项。
        ("tree.respect_gitignore", Value::Bool(on)) => crate::traverse::set_respect_gitignore(*on),
        ("outline.max_bytes", Value::Int(n)) => crate::outline::set_max_bytes_mb(*n as usize),
        // **P4**：链式查询的预算。
        ("search.project_max_files", Value::Int(n)) => {
            crate::chain::set_max_files_scanned(*n as usize)
        }
        ("search.project_max_bytes", Value::Int(n)) => {
            crate::chain::set_max_bytes_per_file_mb(*n as usize)
        }
        // **P4**：结果列表的上下文行数。
        ("search.context_lines", Value::Int(n)) => {
            crate::results::set_context_lines(*n as usize);
            invalidate(hwnd, DirtyRegion::whole());
        }
        // **P4**：启动恢复上次的标签（下一次启动才真正生效）。
        ("restore_session", Value::Bool(on)) => set_restore_session(*on),
        // **P4**：同时可见的槽位上限。
        ("tabs.max_visible", Value::Int(n)) => {
            crate::tabbar::set_max_visible(*n as usize);
            invalidate(hwnd, DirtyRegion::whole());
        }
        // **P4**：单文档也显示标签槽位。
        ("tabs.show_single", Value::Bool(on)) => {
            crate::tabbar::set_show_single(*on);
            invalidate(hwnd, DirtyRegion::whole());
        }
        // **P4**：命中保留上限。
        ("search.max_hits", Value::Int(n)) => crate::search_panel::set_max_hits(*n as usize),
        // **P4**：预览跟随正文（单向同步）。
        ("preview.sync_scroll", Value::Bool(on)) => crate::preview::set_sync_scroll(*on),
        // **P4**：关闭格模式 —— 下一次画帧与下一次点击就用新模式。
        ("tabs.close_button", Value::Enum(name)) => {
            crate::tabbar::set_close_buttons(crate::tabbar::close_buttons_from_name(name));
            invalidate(hwnd, DirtyRegion::whole());
        }
        _ => {}
    }
}

/// 按 `run.caret_blink_ms` 重装光标闪烁定时器。
///
/// # 为什么先 `None` 再装
///
/// [`Timer`] 的 `Drop` 会 `KillTimer`。如果直接 `run.caret_timer = Timer::every(..)`，
/// 右边先执行（`SetTimer` 同一个 id 只是**改**间隔），随后旧值被丢弃 → 一次
/// `KillTimer` 把刚装的定时器杀掉：光标从此不再闪。先清空再装，顺序就不会错。
fn rearm_caret_timer(hwnd: HWND, run: &mut WindowRun) {
    run.caret_timer = None;
    // 测试里没有窗口（`HWND` 是空指针）：`SetTimer(NULL, ..)` 会建一个**线程**
    // 定时器，测试进程里没人收那条消息 —— 直接不装。
    if hwnd.0.is_null() {
        return;
    }
    run.caret_timer = Timer::every(hwnd, CARET_TIMER_ID, run.caret_blink_ms);
}

/// 把主题切到指定的那一套（`F6` 是「下一套」，这里是「就是这一套」）。
fn set_theme_named(hwnd: HWND, name: crate::theme::ThemeName) {
    let changed = with_cell(|c| {
        let Some(s) = c.state.as_mut() else {
            return false;
        };
        if s.theme == name {
            return false;
        }
        s.theme = name;
        // 与 `cycle_theme` 同一条：状态栏按新主题重拼（简称前缀跟着变）。
        let total = s.total_segment.clone();
        s.status = s
            .status_parts
            .render_with_position(total.as_deref(), s.position_text.as_deref(), s.theme);
        s.pending = DirtyRegion::whole();
        true
    });
    if changed {
        invalidate(hwnd, DirtyRegion::whole());
    }
}

/// 把软换行切到**指定状态**（`Alt+Z` 是「翻转」，这里是「就是开 / 就是关」）。
fn set_wrap_live(hwnd: HWND, run: &mut WindowRun, on: bool) {
    let currently = run
        .documents
        .active()
        .is_some_and(|b| b.opened.view.wrap_columns().is_some());
    if currently != on {
        toggle_wrap(hwnd, run);
    }
    // 没有文档时 `toggle_wrap` 会早退，偏好仍然要记下（新开的文件跟随）。
    set_wrap_pref(if on {
        WrapPref::Auto
    } else {
        WrapPref::Off
    });
}

/// 设置页的一个动作（导航 / 改值 / 恢复默认 / 切焦点 / 关闭）。
fn settings_action(hwnd: HWND, run: &mut WindowRun, action: crate::settings_page::Action) {
    if action == crate::settings_page::Action::Escape {
        close_settings(hwnd, run);
        return;
    }
    if action == crate::settings_page::Action::ResetAll {
        settings_reset_all(hwnd, run);
        return;
    }
    let scale = projectdocs_platform::dpi_scale(hwnd);
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let capacity = settings_capacity(hwnd, scale);
    let outcome = run
        .settings
        .as_mut()
        .map(|p| p.apply(action, capacity))
        .unwrap_or(crate::settings_page::Outcome::None);
    match outcome {
        crate::settings_page::Outcome::None => {}
        crate::settings_page::Outcome::Changed => {
            refresh_settings(hwnd, run);
            invalidate(hwnd, DirtyRegion::body_only());
        }
        crate::settings_page::Outcome::Edit(edit) => settings_commit(hwnd, run, edit),
    }
}

/// **P6**：`Ctrl+Backspace` —— 全部恢复默认。
///
/// 做的是「把已知键从文件里删掉」（与单项恢复默认同一条语义），**不碰**注释与
/// 未知键；`version` 保留。写盘失败时页面与磁盘都不变，并在状态栏说明。
fn settings_reset_all(hwnd: HWND, run: &mut WindowRun) {
    let Some(store) = run.settings_store.as_ref() else {
        return;
    };
    let Some(path) = store.path().map(|p| p.to_path_buf()) else {
        set_save_status(Some("重置失败：取不到设置文件位置".into()));
        invalidate(hwnd, DirtyRegion::status_only());
        return;
    };
    let mut draft = crate::settings::load_at(&path).unwrap_or_default();
    for spec in crate::settings_schema::SPECS {
        draft.remove(spec.key);
    }
    match draft.save_to(&path) {
        Ok(()) => {
            // 页面要按新值重读：丢掉重建（与 `sidebar.show_hidden` 的 live arm
            // 同一条理由 —— 屏幕上已有的行不能与新设置不一致）。
            close_settings(hwnd, run);
            set_save_status(Some(
                "已恢复全部默认（部分设置需重启才生效）".into(),
            ));
            invalidate(hwnd, DirtyRegion::whole());
        }
        Err(e) => {
            set_save_status(Some(format!("重置失败：{e}")));
            invalidate(hwnd, DirtyRegion::status_only());
        }
    }
}

/// 滚轮滚设置项列表（一格 = `wheel_lines_of` 项，方向与正文一致）。
fn settings_scroll(hwnd: HWND, run: &mut WindowRun, lines: i32) {
    if lines == 0 || run.settings.is_none() {
        return;
    }
    let scale = projectdocs_platform::dpi_scale(hwnd);
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let capacity = settings_capacity(hwnd, scale);
    let delta = -lines.saturating_mul(wheel_lines_of(run));
    let changed = run
        .settings
        .as_mut()
        .map(|p| p.move_selection(delta, capacity))
        .unwrap_or(false);
    if changed {
        refresh_settings(hwnd, run);
        invalidate(hwnd, DirtyRegion::body_only());
    }
}

/// 设置页里的点击：搜索行换焦点、分类行换分类、设置项行换选中项。
///
/// 命中用的是**上一帧真的画出去**的几何（`AppState::settings_last_layout`）——
/// 与标签栏 / 侧边栏 / 浮层同一条纪律：用户点的是他眼睛看到的那个矩形。
fn settings_click(hwnd: HWND, run: &mut WindowRun, x: i32, y: i32) {
    let layout = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| s.settings_last_layout.clone())
            .unwrap_or_default()
    });
    if run.settings.is_none() || !layout.contains(x, y) {
        return;
    }
    let mut changed = false;
    if layout.in_search(x, y) {
        changed |= run
            .settings
            .as_mut()
            .map(|p| p.set_focus(crate::settings_page::Focus::Search))
            .unwrap_or(false);
    } else if let Some(category) = layout.category_at(x, y) {
        changed |= run
            .settings
            .as_mut()
            .map(|p| p.set_focus(crate::settings_page::Focus::Categories))
            .unwrap_or(false);
        changed |= run
            .settings
            .as_mut()
            .map(|p| p.set_category(category))
            .unwrap_or(false);
    } else if let Some(row) = layout.row_at(x, y) {
        // 点列表 = 把焦点交给列表（之后打字不再改搜索词，`←→` 改值）。
        changed |= run
            .settings
            .as_mut()
            .map(|p| p.set_focus(crate::settings_page::Focus::List))
            .unwrap_or(false);
        changed |= run
            .settings
            .as_mut()
            .map(|p| p.select(row))
            .unwrap_or(false);
    }
    if changed {
        refresh_settings(hwnd, run);
        invalidate(hwnd, DirtyRegion::body_only());
    }
}

fn open_quick_open(hwnd: HWND, run: &mut WindowRun) {
    // **E20**：第二次 `Ctrl+P` **不重开会话** —— 那会丢掉已输入的查询串并重扫
    // 整个工作区。浮层已经开着时它是一个 no-op。
    if run.quick.is_some() {
        return;
    }
    let root = quick_root_for(run);
    // **批次 2.4（FR-6.3）**：顺带读一次这个工作区的最近文件。
    //
    // # 为什么在这里，而不是启动时
    //
    // 与清单扫描同一个理由（见上面的三层顺序）：用户按 `Ctrl+P` 是他**要**一个
    // 候选列表的那一刻。启动时读它意味着每次双击一个文件都替用户猜「他也许要
    // 快速打开」—— 而他十次里有九次不会按那个键。`main` 里的
    // `the_startup_path_never_touches_the_recent_list` 断言启动路径上
    // `recent::RECENT_READS` 的增量是 0。
    //
    // # 为什么读的是**这个**工作区
    //
    // 它由 [`recent_workspace_for`] 算出来，而那个函数与 `quick_root_for` 同源
    // （都从 `workspace_root_for_tree` 出发）。于是「按了 `Ctrl+B`」与「最近文件」
    // 看的是同一个项目 —— 用户不会看到「文件树在 A、最近文件在 B」。
    //
    // # 它是**同步**的
    //
    // 一个 ≤ 30 行的文件 + ≤ 30 次 `symlink_metadata`，实测几十微秒。为它起线程
    // 要多一次消息往返（与清单扫描那种 0.36 s 的事完全不同量级）。所以它与
    // 「先让浮层出现」在同一次调用里，而浮层的候选在下一帧就有了。
    let workspace = recent_workspace_for(run, &root);
    let dir = crate::recent::recent_dir();
    let list = crate::recent::load(&dir, &workspace).unwrap_or_else(crate::recent::List::empty);
    run.recent = Some(RecentState { workspace, list });
    let state = QuickState::new(root.clone());
    // 扫描线程拿的是**清单容器**与**取消标志**的克隆 —— 不拿 `run`，
    // 也不拿 `HWND`。理由：`WindowRun` 里有 `Document`（主线程独占），
    // 而窗口过程是裸函数指针，任何跨线程的 `HWND` 用法都要自己保证同步。
    //
    // **B04**：它先建一份**私有** `Catalog` 扫描，完成后再一次性换进共享槽；
    // 扫描期间主线程仍能锁一下空清单（微秒级），不会等整次遍历。
    if let Some(job) = state.job.clone() {
        let cancel = state.cancel.clone();
        let progress = state.progress.clone();
        let ok = spawn_catalog_build(
            hwnd,
            job,
            root.clone(),
            progress,
            cancel,
            crate::quickopen::RealScanner,
        )
        .is_ok();
        if ok {
            // SAFETY: 见 `QuickState::scanning` 的文档。
            let mut s = state;
            s.scanning = true;
            run.quick = Some(s);
        } else {
            run.quick = Some(state);
        }
    } else {
        run.quick = Some(state);
    }
    refresh_quick(hwnd, run);
    invalidate(hwnd, DirtyRegion::body_only());
}

/// **B04**：在后台把文件清单扫进一份私有 `Catalog`，完成后再换进 `job`。
///
/// # 为什么不能直接 `job.lock().build(...)`
///
/// 那会把共享锁持有整个扫描过程（20 万文件约 0.3 s）。主线程每次按键都要
/// `job.lock()` 跑 `rank`，于是「按下 Ctrl+P 后打字」会卡到扫描结束。
/// 现在扫描线程不碰共享锁，主线程在扫描期间锁到的是一份空清单（微秒级）。
///
/// `progress` 与 `job` 内部清单共享同一个 `Arc<Progress>`，所以扫描进度仍然
/// 能在主线程实时读到。
fn spawn_catalog_build<F>(
    hwnd: HWND,
    job: std::sync::Arc<std::sync::Mutex<crate::quickopen::Catalog>>,
    root: std::path::PathBuf,
    progress: std::sync::Arc<crate::traverse::Progress>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    scanner: F,
) -> std::io::Result<std::thread::JoinHandle<()>>
where
    F: crate::filetree::DirReader + Send + 'static,
{
    let hwnd_val = hwnd.0 as usize;
    std::thread::Builder::new()
        .name("pdc-quickopen".into())
        .spawn(move || {
            let mut fresh = crate::quickopen::Catalog::new(root);
            fresh.share_progress(progress);
            fresh.build(&scanner, &cancel);
            let mut guard = job.lock().unwrap_or_else(|e| e.into_inner());
            *guard = fresh;
            drop(guard);
            // 扫描完成 → 让主线程刷一次候选。用 `PostMessageW` 而不是
            // 「等下一次按键」：用户可能一个键都不按，就盯着「正在建立…」。
            //
            // SAFETY: `hwnd_val` 是这个进程自己的窗口；`PostMessageW` 只排队
            // 一条消息、不碰窗口对象的内容，即使窗口刚被销毁也只是返回错误。
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    Some(HWND(hwnd_val as *mut core::ffi::c_void)),
                    crate::app::WM_PDC_QUICK_READY,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        })
}

/// 快速打开的根目录：**当前文档所在目录**（不读目录就能算出来）。
///
/// 与 `workspace_root_for_tree` 同一条判断，**直接复用那个函数**而不是复制一份：
/// 「这个项目的根在哪儿」如果两处各算一次，用户就会看到「文件树在 A、快速打开
/// 在 B」—— 而那是最难解释的一类不一致（两边看起来都对）。
fn quick_root_for(run: &WindowRun) -> std::path::PathBuf {
    workspace_root_for_tree(run)
}

/// **批次 4.1（PLAN §6）**：`x = 0` 那一列**三选一**的**唯一**执行点。
///
/// # 为什么必须有这一个函数
///
/// 那条垂直通道上现在住着三样东西：文件树（`Ctrl+B`）、项目搜索结果
/// （`Ctrl+Shift+F`）、Markdown 大纲（`Ctrl+Shift+O`）。三者都占 `x = 0` 起的
/// 那一列，同时开着就会在同一块像素上画三遍字 —— 而「谁让位」若写在三个开关函数
/// 里各一份，第三个（本批次）就会漏掉某一处，那是最难发现的一类错：**画面看起来
/// 只是叠了字，不是崩了**。
///
/// 所以三个开关键都先调本函数，它只做一件事：把**除 `keep` 之外的**两样收起来。
///
/// # 收起来 ≠ 销毁
///
/// | 侧栏 | 「收起来」的语义 | 为什么 |
/// |---|---|---|
/// | 文件树 | `sidebar_open = false`，`Tree` **留着** | 再按一次 `Ctrl+B` 零 IO 回来（孩子都在）|
/// | 大纲 | `outline = None` | 它是一次解析的结果；留着一份可能已过期的标题树没有意义 |
/// | 结果列表 | `close_results` | 后台扫描线程正在读盘，留着它只为「也许还会再开」是白烧 CPU |
///
/// # 它不重绘
///
/// 重绘由每个开关键自己发（它们的脏区域不同：树是 `whole`，大纲也是 `whole` ——
/// 侧栏宽度变了就要整窗）。本函数只改状态。
fn hide_other_sidebars(run: &mut WindowRun, hwnd: HWND, keep: Sidebar) {
    if keep != Sidebar::Tree && run.sidebar_open {
        run.sidebar_open = false;
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.tree = None;
                s.tree_last_layout = crate::filetree::TreeLayout::default();
            }
        });
    }
    if keep != Sidebar::Outline && run.outline.is_some() {
        run.outline = None;
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.outline = None;
                s.outline_last_layout = crate::outline::Layout::default();
            }
        });
    }
    if keep != Sidebar::Results && run.results.is_some() {
        // `close_results` 自己会整窗重绘 —— 在这里调它是**故意的**：结果列表的
        // 扫描线程必须立刻停（`Esc` 都没按，用户已经去开别的东西了）。
        close_results(hwnd, run);
    }
}

/// 那条垂直通道上住着谁（[`hide_other_sidebars`] 的参数）。
///
/// 用枚举而不是三个布尔：三个布尔允许 `keep == 树 && keep == 大纲` 这种写不出来的
/// 状态存在，而枚举上它写不出来（与 `tabbar::TopChannel` 那条取舍同一条理由）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sidebar {
    /// 文件树（`Ctrl+B`）。
    Tree,
    /// 项目搜索结果（`Ctrl+Shift+F`）。
    Results,
    /// Markdown 大纲（`Ctrl+Shift+O`）。
    Outline,
}

/// **批次 4.2**：把大纲的折叠状态同步进映射表（**唯一的重建入口**）。
///
/// # 为什么它是一道「过滤器」而不是每次都用
///
/// 滚动路径每帧都会问映射（`scroll_to_line` / `refollow` / 点开侧栏）。若每次都
/// 重建，滚动帧就多一次 `memchr3` —— 而 1 MiB 上那是 0.2 ms 量级，够把 8 ms 的
/// 预算吃掉 2.5%。所以：
///
/// | 情形 | 做多少 |
/// |---|---|
/// | 大纲没开 | **什么都不做**（不碰 `outline`）|
/// | 节点表与总行数都没变、位图也没变 | **一次比较**，不重建 |
/// | 位图 / 节点表 / 总行数变了 | 重建一次（O(标题数 + 被折区域)）|
///
/// # 总行数从哪来
///
/// 从索引：`total_lines()` 是精确值（有索引时），没有索引时用当前文档的估算
/// （`Document::line_count_estimate`）。它只影响**最后一节**的终点 —— 前面所有节的
/// 终点都由「下一个同级标题」决定，与总行数无关。所以「索引还没建完」时折叠的
/// 显式区域（中间那些节）依然是精确的，只有文件的最后一节会短一点点。
///
/// # 它不重绘
///
/// 与 `refresh_outline` 同一条纪律：改完状态由调用方决定脏区域（侧栏一屏 vs 整窗）。
fn sync_folds(run: &mut WindowRun) {
    let Some(state) = run.outline.as_ref() else {
        return;
    };
    // 总行数（索引优先；没有索引时用 `Document::total_lines` —— 它对「片段行数
    // 已知」的文档是**一次读一字节**的快路，与文件大小无关）。
    //
    // 它只影响**最后一节**的终点：前面所有节的终点都由「下一个同级标题」决定。
    let total = run
        .documents
        .active_mut()
        .and_then(|b| match &b.opened.index {
            IndexState::Ready(idx) => idx.total_lines(),
            IndexState::Building(_) | IndexState::Disabled => None,
        })
        .or_else(|| {
            run.documents
                .active_mut()
                .and_then(|b| b.opened.doc.as_mut())
                .map(|d| d.total_lines().0)
        })
        .unwrap_or(0);
    // 需要重建吗？（廉价判据：节点端点 + 总行数）
    let same = state.folds.same_outline_as(state.tree.nodes(), total);
    let folded = state.set.count();
    let last_folded = state.last_folded_count();
    if same && folded == last_folded {
        return;
    }
    // 数行的实现：一次 memchr3 分块扫描（与「重排一屏」那条路径完全分开）。
    let Some(doc) = run
        .documents
        .active_mut()
        .and_then(|b| b.opened.doc.as_mut())
    else {
        return;
    };
    let nodes: Vec<crate::outline::Node> = state.tree.nodes().to_vec();
    let set = state.set.clone();
    let state = run.outline.as_mut().expect("上面刚取过");
    state.folds.rebuild(&nodes, total, &set, |first, want| {
        count_lines_from(doc, first, want)
    });
    state.last_hidden = state.folds.hidden();
    state.remember_folded_count(folded);
}

/// **批次 4.2**：从第 `first` 行（0 基）起数 `want` 行，返回 `(数到的行数, 撞上界了吗)`。
///
/// # 为什么它不排版
///
/// 折叠块可能延伸到文件尾（1 GiB 日志的 `# 2026-01-01`）。排版它要把整段都读一遍并
/// 算列宽 —— 而这里只要**行数**。所以直接用 `memchr3` 数换行：不分配行对象、不算
/// 列宽、不进 `TextView`。
///
/// # 读取量
///
/// 从 `first` 行的字节起点开始，按块读到「数够 `want` 行」或文件尾。**没有**读全文：
/// 数够就停。这与「重建成本与被折区域的大小成正比」是同一句话。
fn count_lines_from(doc: &mut projectdocs_core::Document, first: u64, want: u64) -> (u64, bool) {
    if want == 0 {
        return (0, false);
    }
    let Some(mut offset) = doc.offset_of_line(first) else {
        return (0, false);
    };
    let len = doc.len();
    let mut counted = 0u64;
    // 一次读一块：`COUNT_CHUNK` 是 64 KiB（与首屏同一个口径）。
    const COUNT_CHUNK: u32 = 64 * 1024;
    while counted < want && offset < len {
        let Ok(bytes) = doc.read_range(offset, COUNT_CHUNK) else {
            break;
        };
        if bytes.is_empty() {
            break;
        }
        let base = offset;
        let mut last_end = offset;
        // # 为什么 `last_end` 的更新**不受** `counted < want` 限制
        //
        // 第一版把两件事写进了同一个 `if counted < want` 里：一旦数够，`last_end`
        // 就不再前进 → 下一轮 `offset` 不变 → **死循环**（单测当场挂住）。
        // 正确的结论是：**数行**受 `want` 限制，而**推进游标**必须永远跟着本块
        // 的最后一个行尾走（否则「数够」的那一刻游标就停在块首了）。
        projectdocs_text::for_each_line(&bytes, base, |off, len, eol| {
            if counted < want {
                counted += 1;
            }
            last_end = off + u64::from(len) + u64::from(eol);
        });
        if last_end <= offset {
            break;
        }
        offset = last_end;
    }
    // 「撞上界了吗」= 数够了 `want` 行（意味着后面可能还有）。
    (counted, counted >= want)
}

/// 图上那个 `HEAD` 的落点：`app::refresh_outline` 里的滚动夹紧要它。

/// **阶段五批次 4**：折叠 + 软换行的滚动合成。
///
/// 旧路径把 `Lines/Page` 的步长当成**显示缓冲行**（折叠表），于是软换行开着时
/// 一「行」可能占三个屏幕行，滚一格 3 行会跳过 9 段。这里改为：
///
/// 1. 用 `Folds::page_targets` 取可见缓冲行；
/// 2. 按 `compose_visible_rows` 展开成可见段；
/// 3. 找到当前 `(top_line, top_seg)` 在表里的下标，± 步长；
/// 4. 返回 `ToPosition { line, seg }` —— 滚动层仍然只有一个执行点。
///
/// 返回 `None` = 不归这条路径管（没有折叠 / 目标出表 / `ToEnd`），调用方退回
/// 旧的 `translate_scroll` 折叠路径或直接交给 `scroll`（没有折叠时）。
fn translate_scroll_composed(
    run: &mut WindowRun,
    request: crate::scroll::ScrollRequest,
    wrap: u32,
) -> Option<(crate::scroll::ScrollRequest, Option<crate::fold::Span>)> {
    use crate::scroll::ScrollRequest;
    let (top, top_seg, page_rows) = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| {
                (
                    s.viewport.top_line,
                    s.viewport.top_seg,
                    s.viewport.page_rows.max(1),
                )
            })
            .unwrap_or((0, 0, 1))
    });
    let (targets, resolved) = {
        let state = run.outline.as_ref()?;
        if state.folds.is_identity() {
            return None;
        }
        let targets = state.folds.page_targets(top, page_rows + 2)?;
        let resolved = match request {
            ScrollRequest::ToLine(line) => state.folds.resolve(line),
            _ => None,
        };
        (targets, resolved)
    };
    // 目标被折叠：落到折叠头（与旧行为一致，仍不展开）。
    if let Some((head, span)) = resolved {
        return Some((
            ScrollRequest::ToPosition { line: head, seg: 0 },
            Some(span),
        ));
    }
    // 可见行的 `ToLine`：行首段，无需排一遍。
    if let ScrollRequest::ToLine(line) = request {
        return Some((ScrollRequest::ToPosition { line, seg: 0 }, None));
    }
    let rows = {
        let buf = run.documents.active_mut()?;
        let doc = buf.opened.doc.as_mut()?;
        let mut src = crate::editor::DocSource::new(doc);
        crate::visual::compose_visible_rows(&targets, wrap, &mut src)
    };
    if rows.is_empty() {
        return None;
    }
    let current = rows
        .iter()
        .position(|r| r.line == top && r.seg_index == top_seg)
        .or_else(|| rows.iter().position(|r| r.line == top))?;
    let step = match request {
        ScrollRequest::Lines(n) => i64::from(n) * i64::from(wheel_lines_of(run)),
        ScrollRequest::Page(p) => i64::from(p) * page_rows as i64,
        ScrollRequest::ToEnd | ScrollRequest::ToPosition { .. } => return None,
        ScrollRequest::ToLine(_) => unreachable!("上面已经返回"),
    };
    let target = current as i64 + step;
    if target < 0 || target as usize >= rows.len() {
        // 出表：交给旧的折叠路径（按显示行滚），它会落在一个合法的缓冲行上。
        return None;
    }
    let r = &rows[target as usize];
    Some((
        ScrollRequest::ToPosition {
            line: r.line,
            seg: r.seg_index,
        },
        None,
    ))
}

/// **批次 4.2**：把一次滚动的「显示行」坐标翻译成「缓冲行」坐标。
///
/// # 这张表就是坐标系设计表第 1 与第 4 条
///
/// | 请求 | 折叠世界的语义 | 交给 `scroll` 的 |
/// |---|---|---|
/// | `Lines(n)` | `n` 是**显示行**（滚轮一格 3 个可见行）| `Lines(1)` + **按显示行重算的目标行** |
/// | `Page(p)` | `p` 屏，一屏 = `P` 个显示行 | 同上 |
/// | `ToLine(L)` | `L` 是缓冲行；被折叠时落到折叠头 | `ToLine(折叠头)` |
/// | `ToEnd` | 与折叠无关（文件尾永远可见）| 原样 |
///
/// 折叠 + 软换行的那一部分先由 [`translate_scroll_composed`] 处理；它返回
/// `None` 时（目标出表 / 没有软换行 / `ToEnd`）才落到下面这条按显示缓冲行的路径。
fn translate_scroll(
    run: &mut WindowRun,
    request: crate::scroll::ScrollRequest,
) -> (crate::scroll::ScrollRequest, Option<crate::fold::Span>) {
    // **阶段五批次 4**：折叠 + 软换行时先走合成可见段表；它返回 `None`
    // 才退回下面「按显示缓冲行」的旧路径。
    let wrap = run
        .documents
        .active()
        .and_then(|b| b.opened.view.wrap_columns());
    if let Some(wrap) = wrap {
        if let Some(out) = translate_scroll_composed(run, request, wrap) {
            return out;
        }
    }
    let Some(state) = run.outline.as_ref() else {
        // 大纲没开 = 没有折叠（折叠属于大纲会话，见 `OutlineState` 的文档）。
        return (request, None);
    };
    if state.folds.is_identity() {
        // **不折叠时原样转发** —— 这条 `return` 是「逐字节等价」的落点之一。
        return (request, None);
    }
    let folds = &state.folds;
    let (page_rows, columns, current_top) = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| (s.page_rows.max(1), s.columns, s.viewport.top_line))
            .unwrap_or((1, LAYOUT_MAX_COLUMNS, 0))
    });
    let _ = columns;
    // 当前视口顶是第几个显示行。
    let top_screen = folds.screen_of(current_top);
    match request {
        crate::scroll::ScrollRequest::Lines(n) => {
            let step = i64::from(n) * i64::from(wheel_lines_of(run));
            let target = screen_plus(top_screen, step);
            (
                crate::scroll::ScrollRequest::ToLine(folds.disp(target)),
                None,
            )
        }
        crate::scroll::ScrollRequest::Page(p) => {
            let step = i64::from(p) * page_rows as i64;
            let target = screen_plus(top_screen, step);
            (
                crate::scroll::ScrollRequest::ToLine(folds.disp(target)),
                None,
            )
        }
        crate::scroll::ScrollRequest::ToLine(line) => match folds.resolve(line) {
            // 目标被折叠：落点是折叠头（**不展开**，见坐标系表第 4 条）。
            Some((top, span)) => (crate::scroll::ScrollRequest::ToLine(top), Some(span)),
            // 目标可见：原样（与 4.1 逐字节相同）。
            None => (crate::scroll::ScrollRequest::ToLine(line), None),
        },
        // 已经是「行 + 段」的合成落点：原样交给 `scroll`。
        crate::scroll::ScrollRequest::ToPosition { .. } => (request, None),
        crate::scroll::ScrollRequest::ToEnd => (crate::scroll::ScrollRequest::ToEnd, None),
    }
}

/// **批次 4.2**：这一屏的「显示行 → 缓冲行」平面（绘制 / 点击共用）。
///
/// # 为什么点击也要用它
///
/// 坐标系表第 3 条：屏幕第 k 行 → `plane.lines[k]`。若点击走另一条换算
/// （比如自己调 `folds.disp(top + k)`），它就与绘制用了**两份**偏移 —— 那正是
/// `caret` 模块「单一坐标转换」要挡住的那类错。所以两张表只有一张。
///
/// 返回 `None` = 没有折叠（或大纲没开）。
fn outline_plane(run: &WindowRun) -> Option<crate::fold::Plane> {
    let state = run.outline.as_ref()?;
    if state.folds.is_identity() {
        return None;
    }
    let (top, rows) = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| (s.viewport.top_line, s.viewport.page_rows.max(1)))
            .unwrap_or((0, 1))
    });
    Some(crate::fold::plane(&state.folds, top, rows))
}

/// **批次 4.2**：光标所在行若被折叠，解开藏它的块。
///
/// 返回是否真的改了位图（`false` = 不用重建映射，**一次 memchr3 都不发**）。
///
/// # 为什么它只改位图、不重建
///
/// 与 `sync_folds` 的分工：改状态与重建映射是两件事，而重建要 `&mut Document`
/// （数行要用它）—— 而 `refollow` 那一刻 `doc` 已经被借出去了。分成两步之后，
/// 调用方（`refollow`）在**放掉**那次借用之后再 `sync_folds`。
fn reveal_for_caret(run: &mut WindowRun, line: Option<u64>) -> bool {
    let Some(line) = line else {
        return false;
    };
    let Some(state) = run.outline.as_mut() else {
        return false;
    };
    // 借出两块：`folds` 只读、`set` 可写。同一个结构里的两个字段 ——
    // 拆开借（而不是 `&mut state`）是因为 `reveal` 同时要它们俩。
    let crate::app::OutlineState { folds, set, .. } = &mut *state;
    if folds.is_identity() {
        return false;
    }
    folds.reveal(set, line) > 0
}

/// **批次 4.2**：这一屏的可见缓冲行表（`caret` 的上下移动要它）。
///
/// 返回 `None` = 没有折叠（或大纲没开）→ `caret` 走 `Page::Contiguous`，
/// 于是那条路径与 4.1 逐字相同。
///
/// # 为什么要按「屏幕行数 + 余量」摊
///
/// `caret` 的 `PageUp/PageDown` 被展开成 `P` 次 `LineDown`，而 `P` 是一屏的行数。
/// 表要覆盖「从顶行起 `P + 2` 个可见行」—— 多给 2 行是因为 `Grid::scroll_for`
/// 允许多一行的余量（滚到边缘那一行之后还可能要再走一步）。
fn page_targets_now(run: &WindowRun, grid: &crate::caret::Grid) -> Option<Vec<u64>> {
    let state = run.outline.as_ref()?;
    if state.folds.is_identity() {
        return None;
    }
    state
        .folds
        .page_targets(grid.top_line, grid.page_rows.max(1) + 2)
}

/// **阶段四 1.1c / 阶段五批次 3**：上下移动要的「相邻行表」。
///
/// 优先级：折叠 + 软换行（**合成**可见段表）> 折叠（可见缓冲行）> 软换行
/// （视口视觉行）> 旧的 `Contiguous`。
///
/// # 为什么折叠 + 软换行要在这里合成
///
/// 折叠给出「这一屏有哪些缓冲行」，软换行给出「一个缓冲行占几个视觉行」。
/// 两者都只影响**哪些屏幕行存在**，而 `caret` 的纵向移动只问一句「下一行是谁」。
/// 所以合成必须发生在喂给 `caret` **之前**：否则 `Page::Visible` 会把一条折成
/// 三段的缓冲行当成一行（↓ 一次跳过三段），`Page::Visual` 又会把已折叠的行
/// 排回屏幕。合成之后的表与 `TextView` 的排版同一条 `layout_line` 规则。
fn caret_page_now(run: &mut WindowRun, grid: &crate::caret::Grid) -> crate::caret::Page {
    let targets = page_targets_now(run, grid);
    if let Some(targets) = targets {
        let wrap = run
            .documents
            .active()
            .and_then(|b| b.opened.view.wrap_columns());
        if let Some(wrap) = wrap {
            if let Some(buf) = run.documents.active_mut() {
                if let Some(doc) = buf.opened.doc.as_mut() {
                    let mut src = crate::editor::DocSource::new(doc);
                    let rows = crate::visual::compose_visible_rows(&targets, wrap, &mut src);
                    if !rows.is_empty() {
                        return crate::caret::Page::Visual(rows);
                    }
                }
            }
        }
        return crate::fold::caret_page(Some(targets));
    }
    let rows = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| s.viewport.rows.clone())
            .unwrap_or_default()
    });
    match crate::caret::VisualRow::rows_from(&rows) {
        Some(rows) => crate::caret::Page::Visual(rows),
        None => crate::caret::Page::Contiguous,
    }
}

/// 显示行号加减（饱和，不 panic）。
fn screen_plus(from: u64, delta: i64) -> u64 {    if delta >= 0 {
        from.saturating_add(delta as u64)
    } else {
        from.saturating_sub(delta.unsigned_abs())
    }
}

/// **批次 4.1**：重算大纲侧栏**要画的内容**，写进 `AppState::outline`。
///
/// # 与 `refresh_tree` / `refresh_results` 的分工完全相同
///
/// 这里只算**内容**（哪几行、每行什么字、缩进几档），几何交给 `paint`。于是绘制
/// 路径**一次文件读取都不发**，也不可能「边画边解析」。
///
/// # 虚拟化在这里落地
///
/// 第 ② 步是 `tree.visible_rows(scroll, capacity, visible)` —— 它只把**一屏**摊成
/// 显示行（那个函数内部 `skip`/`take` 在 `map` **之前**，
/// `rows_only_touches_the_visible_slice` 钉着）。**批次 4.2** 只是把「第几个节点」
/// 换成「第几个可见行」；不折叠时 `visible == None` 且 `visible_rows` 内部就调
/// `rows` —— 于是这条纪律与那条断言一字未改。

fn refresh_outline(run: &mut WindowRun) {
    // **B05**：编辑后第一次刷新时从内存重解析。只在这里做，不在每个按键上做。
    if run.outline_dirty {
        let tree = outline_tree_from_active(run);
        if let Some(state) = run.outline.as_mut() {
            // 标题数量变了就丢掉旧的折叠位图：位图按节点下标存，沿用会折错行。
            if state.tree.nodes().len() != tree.nodes().len() {
                state.set = crate::fold::FoldSet::new();
                state.folds = crate::fold::Folds::new();
                state.scroll = 0;
            }
            state.tree = tree;
        }
        run.outline_dirty = false;
        sync_folds(run);
    }
    let Some(state) = run.outline.as_ref() else {
        // 没有大纲：把镜像清掉（**不重绘** —— 调用方负责）。
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.outline = None;
                s.outline_last_layout = crate::outline::Layout::default();
            }
        });
        return;
    };
    let (w, h) = client_size(run.hwnd);
    let scale = projectdocs_platform::dpi_scale(run.hwnd);
    let width = crate::outline::panel_width(w, scale);
    // 顶栏那一行放「大纲：<文件名>」，与结果列表的顶栏同高（`view::scaled_line_height`）。
    let header_h = view::scaled_line_height(scale);
    let row_h = view::scaled_line_height(scale).max(1);
    let status_h = view::scaled_status_bar_height(scale);
    let capacity = panel_rows(h, status_h, chrome_top(), header_h, 0, row_h);
    // 滚动夹紧：重新解析之后标题可能变少，旧的 `scroll` 会指到末尾之外。
    //
    // **批次 4.2**：这里的 `total` 是**可见行数**（折叠之后比节点数少）。夹紧与
    // 布局都按显示行算 —— 它们与 `Tree::visible_rows` 的口径现在是同一个东西。
    let visible = state.folds.visible_nodes(state.tree.nodes());
    let total = match &visible {
        Some(v) => v.len().max(1),
        None => state.tree.row_count(),
    };
    let max_scroll = total.saturating_sub(capacity);
    let state = run.outline.as_mut().expect("上面刚取过");
    state.scroll = state.scroll.min(max_scroll);
    let first = state.scroll;
    // **批次 4.2**：`visible_rows` 在 `visible == None`（没有折叠）时**就是**
    // `rows(first, cap)` —— 逐行同值，于是「不折叠时逐字节等价」在这里也成立。
    let visible = state.folds.visible_nodes(state.tree.nodes());
    let rows = state
        .tree
        .visible_rows(first, capacity.max(1), visible.as_deref());
    let count = total;
    let truncated = state.tree.is_truncated();
    let title = format!(
        "大纲：{}{}",
        // 文件名（不是全路径）：侧栏那 240 px 装不下路径，而文件名正是用户
        // 用来确认「这是哪份文档」的那一段（与标签栏同一条口径）。
        state
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| state.path.display().to_string()),
        // 截断要**如实**标在顶栏上（与 2.3 的 `#文本` 同一条纪律：不静默截断）。
        if truncated { "（已截断）" } else { "" },
    );
    let layout = crate::outline::layout_in(
        h,
        status_h,
        header_h,
        width,
        count,
        first,
        row_h,
        chrome_body_top(run.hwnd),
    );
    let texts: Vec<Vec<u16>> = rows.iter().map(|r| view::to_wide(&r.text)).collect();
    let depths: Vec<u32> = rows.iter().map(|r| r.depth).collect();
    // **批次 4.2**：这一屏每一行是不是折叠头、折了几行（绘制层画 `▸`/`▾` 与 `[+N]`）。
    //
    // # 为什么 `None` 时**不**退化成「全是 `None`」
    //
    // 没有标题节点表（空大纲 / 占位行）时也走不到这里；`heads` 的长度与 `rows`
    // **一一对应**，绘制层按下标取，所以这里必须给出同样长的表。
    let heads: Vec<Option<FoldMark>> = rows
        .iter()
        .map(|r| {
            if r.index == usize::MAX {
                return None;
            }
            let node = r.index;
            let unit = state.folds.unit_of_node(node)?;
            match state.folds.is_collapsed(unit) {
                Some(span) => Some(FoldMark {
                    collapsed: true,
                    rows: span.rows(),
                    unit,
                }),
                None if state.folds.units().get(unit).is_some_and(|u| u.foldable) => {
                    Some(FoldMark {
                        collapsed: false,
                        rows: 0,
                        unit,
                    })
                }
                None => None,
            }
        })
        .collect();
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.outline = Some(view::OutlinePanel {
                layout,
                title: view::to_wide(&title),
                rows: texts,
                depths,
                heads,
                empty: state_is_empty(&rows),
            });
        }
    });
}

/// **批次 4.2**：侧栏一行上的折叠标记（`None` = 这一行不是可折标题）。
///
/// # 三个字段回答三个问题
///
/// | 字段 | 谁问 | 为什么不能在绘制层现算 |
/// |---|---|---|
/// | `collapsed` | 画 `▸` 还是 `▾` | 绘制层不认识 `Folds`（它只拿 `OutlinePanel`）|
/// | `rows` | 画 `[+N]` 那个 N | 现算要再查一次映射（每帧每行一次二分）|
/// | `unit` | 点三角时折/展哪一节 | 行号 → 节点 → 单元的三段换算只该有一处 |
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FoldMark {
    /// 折上了吗。
    pub collapsed: bool,
    /// 折起了几行（`collapsed == false` 时是 0）。
    pub rows: u64,
    /// 折叠单元下标（点三角时用它折/展）。
    pub unit: usize,
}

/// 这一屏的行是不是「空大纲占位」（绘制层据此把它画成灰字）。
///
/// 判据是 `index == usize::MAX` —— 那是 `Tree::rows` 给占位行定的身份，与
/// `results::Row::index` 给占位行定 `usize::MAX` 是同一个约定。
fn state_is_empty(rows: &[crate::outline::OutlineRow]) -> bool {
    rows.first().is_some_and(|r| r.index == usize::MAX)
}

/// **批次 4.1（PLAN §6 / 4.1）**：`Ctrl+Shift+O` —— 开/关 Markdown 大纲侧栏。
///
/// # 为什么是 `Ctrl+Shift+O`
///
/// VS Code 的惯例（`Ctrl+Shift+O` = Go to Symbol in File，即文件大纲）。本项目的
/// `Ctrl+O` 留给「系统打开对话框」，所以「同一个键加 `Shift`」是最不需要重新学的映射
/// —— 与 `Ctrl+Shift+F`（`Ctrl+F` 的上一层）同一条判断。
///
/// # 它**解析一次**，而不是「打开文件时解析」
///
/// 见 `outline` 模块文档「什么时候解析」：一次 1 MiB 的全文解析不该出现在双击打开
/// 文件的那条路径上（铁律 2），而用户可能整场会话都不看大纲。代价是按下这个键到
/// 看见标题要等一次读 + 一次解析（实测 1 MiB 约 6 ms）。
///
/// # 三次按键的语义
///
/// ```text
///   第一次（没有大纲）：收起别的侧栏 → 读 + 解析 → 显示       （一次读取）
///   第二次（开着）：outline = None                            （零 IO）
///   第三次：**重新解析**（不是复用上一份）
/// ```
///
/// 第三次刻意重解析：用户按它通常是「我刚改了标题，让我看看新的」—— 复用旧的一份
/// 会让他以为编辑没生效。本批次没有文件监视器，所以「重新读一次」是唯一诚实的做法。
/// **B05**：从**内存里的当前文档**读一份大纲（不再读磁盘）。
///
/// 最多读 `outline::MAX_BYTES`；`truncated` 由真实长度决定（不是文件名/磁盘状态）。
/// 调用方负责只在需要时调它 —— 每个按键都解析 1 MiB 是不可接受的。
fn outline_tree_from_active(run: &mut WindowRun) -> crate::outline::Tree {
    let Some(buf) = run.documents.active_mut() else {
        return crate::outline::Tree::default();
    };
    let Some(doc) = buf.opened.doc.as_mut() else {
        return crate::outline::Tree::default();
    };
    // 未提交事务里的字节还没进树；与退出备份同一条前提。
    doc.end_edit();
    let len = doc.committed_len();
    let want = len.min(crate::outline::MAX_BYTES as u64);
    let bytes = match doc.read_range(0, u32::try_from(want).unwrap_or(u32::MAX)) {
        Ok(b) => b,
        Err(_) => return crate::outline::Tree::default(),
    };
    crate::outline::Tree::from_bytes(&bytes, len > want)
}

/// **E19**：当前文档是不是 Markdown（大纲/预览的可用性判据）。
fn active_is_markdown(run: &WindowRun) -> bool {
    run.documents
        .active()
        .is_some_and(|b| matches!(b.lang, projectdocs_text::Lang::Markdown))
}

fn open_outline(hwnd: HWND, run: &mut WindowRun) {
    // **E19**：非 Markdown 与菜单禁用态保持一致 —— 不打开空侧栏，给一句提示。
    if !active_is_markdown(run) {
        set_save_status(Some("大纲只对 Markdown 文档可用".into()));
        update_status_position(hwnd, run);
        invalidate(hwnd, DirtyRegion::status_only());
        return;
    }
    // 先收起另外两个侧栏（同一条垂直通道）。
    hide_other_sidebars(run, hwnd, Sidebar::Outline);
    // 已经开着：关掉（零 IO）。
    if run.outline.is_some() {
        run.outline = None;
        refresh_outline(run);
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.pending = DirtyRegion::whole();
            }
        });
        invalidate(hwnd, DirtyRegion::whole());
        return;
    }
    let Some(path) = run.documents.active().map(|b| b.path().to_path_buf()) else {
        // 没有当前文档（不该发生，I1 保证至少一个缓冲）：什么都不做。
        return;
    };
    // **B05**：解析的是**内存文档**，不是磁盘。否则编辑标题后大纲仍是旧标题，
    // 甚至显示一个与屏幕内容无关的树。
    let tree = outline_tree_from_active(run);
    if outline_debug() {
        eprintln!(
            "outline: {} 标题={} 截断={} 解析={}µs 读计数={}",
            path.display(),
            tree.len(),
            tree.is_truncated(),
            tree.parse_us,
            crate::outline::reads(),
        );
    }
    run.outline = Some(OutlineState::new(path, tree));
    run.outline_dirty = false;
    refresh_outline(run);
    // 侧栏宽度从 0 变成 240 ⇒ 整窗脏（与 `toggle_sidebar` 同一条理由：旧内容的
    // 每一处都可能已经错位）。
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.pending = DirtyRegion::whole();
        }
    });
    invalidate(hwnd, DirtyRegion::whole());
}

/// **批次 4.1**：关掉大纲侧栏（`Esc` / 去开别的侧栏 / 关窗）。
///
/// 与 `close_results` 的差别只有一条，而它是本质的：**本函数不取消任何线程** ——
/// 大纲没有后台任务（解析是一次同步的纯计算）。所以「关掉」就是一次赋值 + 一次整窗
/// 重绘（侧栏宽度从 240 变回 0，旧内容的每一处都可能已经错位）。
fn close_outline(hwnd: HWND, run: &mut WindowRun) {
    if run.outline.is_none() {
        // 没开：什么都不做（**不**重绘 —— 一个空动作不该产生一帧，与 `close_results`
        // 同一条纪律）。
        return;
    }
    run.outline = None;
    refresh_outline(run);
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.pending = DirtyRegion::whole();
        }
    });
    invalidate(hwnd, DirtyRegion::whole());
}

/// 查 `PDC_DEBUG_OUTLINE=1`（结果缓存一次）。
fn outline_debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("PDC_DEBUG_OUTLINE").is_ok_and(|v| v == "1"))
}

// ══════════════════════════════════════════════════════════════════════
// 批次 4.3：Markdown 自绘预览
// ══════════════════════════════════════════════════════════════════════

/// **批次 4.3**：把 `Document` 包成 `preview::BlockSource`（**唯一**的读字节出口）。
///
/// # 为什么读的是 `Document` 而不是像大纲那样读文件
///
/// 大纲按**文件路径**读（`outline::read_file`），它显示的是**磁盘上的**内容 ——
/// 那对「导航」是对的（用户按 `Ctrl+Shift+O` 是为了看结构）。预览是**读**的界面，
/// 用户刚改完一句话再看预览，看到的必须是改后的样子。所以预览读**编辑器里那份**。
///
/// # 计数器在 `read` 里面
///
/// 与 `outline::read_file` 把自增写在 `File::open` 的下一行同一条纪律：**任何**字节
/// 读取都必须经过 `read`，于是「启动路径零读取」这条断言只有一个执行点
/// （`the_startup_path_never_reads_anything_for_the_preview` 会红）。
pub(crate) struct DocSource<'a> {
    doc: &'a mut projectdocs_core::Document,
}

impl<'a> DocSource<'a> {
    /// 把一个 `Document` 包成预览的字节来源。
    ///
    /// 生产路径（`refresh_preview`）与 `--preview-probe` 都走它 —— **同一个**构造
    /// 入口意味着「探测量的就是生产那条路」（`preview_probe` 的整条论证靠这一条）。
    pub(crate) fn new(doc: &'a mut projectdocs_core::Document) -> Self {
        Self { doc }
    }
}

impl crate::preview::BlockSource for DocSource<'_> {
    fn len(&self) -> u64 {
        self.doc.len()
    }

    fn read(&mut self, offset: u64, len: u32) -> Vec<u8> {
        // 自增与真正的读在**同一个函数**里（见本结构的文档）。
        crate::preview::PREVIEW_READS
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.doc.read_range(offset, len).unwrap_or_default()
    }

    fn offset_of_line(&mut self, line: u64) -> Option<u64> {
        // `ByteOffset` 是 `u64` 的别名（`crates/core/src/ids.rs`），直接就是裸偏移。
        self.doc.offset_of_line(line)
    }

    fn total_lines(&mut self) -> Option<u64> {
        // `Document::total_lines` 在「片段行数已知」时是一次读一字节的快路，
        // 与文件大小无关（见它的文档）。
        let (n, exact) = self.doc.total_lines();
        exact.then_some(n)
    }
}

/// **B02**：侧栏/结果/大纲/预览共用的一屏行数。
///
/// 四处的旧公式都只减状态栏与自己的顶栏，漏了 modern 的 chrome（标题+菜单+
/// 工具栏）。统一成一处，并让测试能直接断言「chrome 占掉几行」。
fn panel_rows(
    client_h: i32,
    status_h: i32,
    chrome_h: i32,
    header_h: i32,
    footer_h: i32,
    row_h: i32,
) -> usize {
    let usable = (client_h - status_h - chrome_h - header_h - footer_h).max(0);
    (usable / row_h.max(1)) as usize
}

/// modern 下正文/侧栏顶部被 chrome 占掉的高度（classic = 0）。
fn chrome_top() -> i32 {
    with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| s.chrome.body.top.max(0))
            .unwrap_or(0)
    })
}

/// **批次 4.3**：预览的一屏有几行（按面板高度与行高算）。
fn preview_capacity(hwnd: HWND, scale: f32, header_h: i32) -> usize {
    let (_, h) = client_size(hwnd);
    let status_h = view::scaled_status_bar_height(scale);
    let row_h = view::scaled_line_height(scale).max(1);
    panel_rows(h, status_h, chrome_top(), header_h, 0, row_h)
}

/// **批次 4.3**：重算预览**要画的内容**，写进 `AppState::preview`。
///
/// # 三步，每一步都只碰**一屏**
///
/// ```text
/// ① 读：preview::window_from（**回看一小段 + 一屏的块**，实测 6–9 KB）
/// ② 切：preview::blocks（块级解析，判据与 outline / highlight 同一套）
/// ③ 摊：preview::flow（只摊一屏的行）
/// ```
///
/// # 与 `refresh_outline` 的**一处本质不同**
///
/// 大纲的解析结果（`Tree`）是常驻的，刷新只是「取一屏」；预览**没有**常驻解析结果
/// （那会是「吃全文」）。所以每次刷新都重新读一小段。代价是每帧一次 `read_range`
/// （几微秒，实测见 `--preview-probe`），收益是内存与读量都与文档大小无关。
///
/// # 折行宽度从哪来
///
/// 面板可用宽除以 `view::scaled_preview_char_w(scale)`（**同一个函数**，绘制时
/// 累加的字宽也用它）—— 于是「折行的断点」与「画出来的位置」不可能差半个字。
fn refresh_preview(run: &mut WindowRun) {
    let Some(state) = run.preview.as_ref() else {
        // 没有预览：把镜像清掉（**不重绘** —— 调用方负责）。
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.preview = None;
                s.preview_last_layout = crate::preview::Layout::default();
            }
        });
        return;
    };
    let path = state.path.clone();
    let scroll = state.scroll;
    let follow = state.follow && crate::preview::sync_scroll();
    let (w, h) = client_size(run.hwnd);
    let scale = projectdocs_platform::dpi_scale(run.hwnd);
    let status_h = view::scaled_status_bar_height(scale);
    let header_h = view::scaled_line_height(scale);
    let row_h = view::scaled_line_height(scale).max(1);
    // 正文区左缘：左边那条垂直通道被侧栏占着时的宽度。预览的几何以它为下限 ——
    // 否则「整窗模式」（窄窗口）会把面板铺到侧栏底下。
    let left_edge = left_edge_from_mirror();
    let layout = crate::preview::layout_in(
        w,
        h,
        status_h,
        left_edge,
        header_h,
        scale,
        chrome_body_top(run.hwnd),
    );
    let capacity = (layout
        .content
        .map(|c| c.height())
        .unwrap_or(0)
        / row_h)
        .max(1) as usize;
    // 一屏的**列数**（折行用）。上下各留 `PREVIEW_TEXT_PAD` 的内边距。
    let char_w = view::scaled_preview_char_w(scale).max(1);
    let cols = {
        let avail = layout
            .content
            .map(|c| c.width())
            .unwrap_or(0)
            .saturating_sub(2 * view::scaled_preview_text_pad(scale));
        (avail / char_w).max(8) as u32
    };
    // ── ① / ② / ③：读一小段 → 切块 → 摊一屏 ──────────────────────────────
    //
    // # 「从哪个缓冲行开始读」
    //
    // `scroll` 是**折行行号**（不是缓冲行）。第一次刷新时它是 0；之后由
    // `preview_scroll` 按「行」加减。可是读字节必须给一个**缓冲行** —— 两者的换算
    // 需要已经摊好的流（`flow.rows` 的每一行都能反查它属于哪个块，而块有行号）。
    //
    // 所以本函数**记住上一帧的流**（`PreviewState::flow`），用它的「屏首行所属块的
    // 行号」作为下一次的锚点。于是连续滚动时锚点跟随；而第一帧从 0 开始。
    // 这个「锚点靠上一帧」的写法与 `scroll` 模块的 `top_line` 是同一个思路（每帧
    // 从当前顶行起排），区别只是预览的行集合依赖宽度。
    //
    // **批次 4.4**：跟着正文同步时，锚点是**正文视口顶行** —— 那正是「窗口该从哪
    // 开始读」的答案，而且它让「同步一次」与「滚预览一次」走**同一条**读路径
    // （见下面那一段的理由）。
    let follow_anchor = if follow {
        Some(with_cell(|c| {
            c.state.as_ref().map(|s| s.viewport.top_line).unwrap_or(0)
        }))
    } else {
        None
    };
    let anchor_line = follow_anchor.unwrap_or_else(|| {
        run.preview
            .as_ref()
            .map(|s| {
                s.flow
                    .rows
                    .first()
                    .and_then(|r| s.flow.blocks.get(r.block))
                    .map(|b| b.first_line)
                    .unwrap_or(0)
            })
            .unwrap_or(0)
    });
    let Some(doc) = run
        .documents
        .active_mut()
        .and_then(|b| b.opened.doc.as_mut())
    else {
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.preview = Some(view::PreviewPanel {
                    panel: layout.panel,
                    title: view::to_wide("预览"),
                    header_height: layout.header_height,
                    rows: Vec::new(),
                    first_row: scroll,
                    scroll,
                    empty_reason: Some("（没有打开的文档）"),
                    total_rows: None,
                });
                s.preview_last_layout = layout;
            }
        });
        return;
    };
    let mut source = DocSource::new(doc);
    let win = crate::preview::window_from(&mut source, anchor_line, capacity);
    let (blocks, truncated) = crate::preview::blocks(&win.bytes, win.first_line);
    // ── **批次 4.4**：把「预览该滚到哪」算出来 ────────────────────────────
    //
    // # 为什么是**相对位移**，而不是「正文第 N 行 → 预览第 M 行」
    //
    // 绝对位置需要「文档开头到这一屏之间摊了多少行」。那个数**不在手里** ——
    // `window_from` 只读窗口附近的 64 KiB（那正是 4.3 的核心成果：读量与文档大小
    // 无关）。要算绝对位置就得从文档头一路数过来，也就是**读全文**。
    //
    // 所以同步只算**两帧之间的位移**：
    //
    // ```text
    //   上一帧的正文锚点 previous_anchor ──┐
    //   这一帧的正文视口顶 anchor_line  ──┤  sync_delta（两者都在这一份块表里）
    //                                      ▼
    //                              Δ = 跨过的折行行数
    //   预览的新位置 = 上一帧的位置 + Δ
    // ```
    //
    // 三个量都是**局部**的：块表只有一屏，`previous_anchor` 是上一帧自己记下的，
    // `scroll` 也是上一帧自己算的。于是「同步」在结构上不可能变成「读全文」。
    //
    // # 三档
    //
    // | 情形 | 走哪条 | 为什么 |
    // |---|---|---|
    // | 用户自己滚预览（`follow == false`）| 不碰 `scroll` | 4.3 的行为原样 |
    // | 有上一帧锚点、且位移算得出来 | `上一帧位置 + Δ` | 精确，且与文档大小无关 |
    // | 没有上一帧锚点（第一次 / 换了文档）| `sync_target`（绝对下界）| 只能是下界，见 `Window::rows_before_window` |
    //
    // 第三档的「不精确」是**结构性的**，不是实现没做好：想精确就得读全文。它只在
    // 「打开预览的第一帧」与「一次滚了一屏以上（锚点落到窗口外）」时出现，而那时
    // 用户看到的是「预览大致跟到了那一带」—— 比「预览永远停在第一屏」好得多。
    let follow_target = match follow_anchor {
        Some(top_line) => {
            let delta = run
                .preview
                .as_ref()
                .and_then(|s| s.anchor_line)
                .and_then(|prev| crate::preview::sync_delta(&blocks, cols, prev, top_line));
            match delta {
                // ① 相对位移（精确）。
                Some(d) => Some(scroll.saturating_add_signed(d)),
                // ② 没有上一帧锚点 / 位移跨出窗口 → 绝对下界。
                None if win.anchor_exact => Some(crate::preview::sync_target(
                    &blocks,
                    cols,
                    win.rows_before_window,
                    top_line,
                )),
                // ③ 连下界都不完整（回看撞满）：**不动**，比乱跳好。
                None => None,
            }
        }
        None => None,
    };
    let scroll = follow_target.unwrap_or(scroll);
    // 总行数：`total_rows` 要走完全部块 —— 本批次**不算它**（预览不画滚动条）。
    let flow = crate::preview::flow(&blocks, cols, scroll, capacity, None);
    drop(source);
    let block_count = blocks.len();
    if let Some(state) = run.preview.as_mut() {
        state.flow = flow.clone();
        state.last_read_bytes = win.read_bytes;
        state.last_blocks = block_count;
        state.anchor_exact = win.anchor_exact;
        // 同步会改变位置 —— 写回去，下一帧的「上一帧位置」才是真的。
        state.scroll = scroll;
        // 这一帧的正文锚点留给下一帧算位移。
        state.anchor_line = follow_anchor;
    }
    if preview_debug() {
        eprintln!(
            "preview: {} 块={} 行={} 读={}B 读次数={} 回看满={} 截断={} 列={} 累计读计数={} 粗体降级={} 跟={} 锚点前={}{} 锚行={} 流位={}",
            path.display(),
            block_count,
            flow.rows.len(),
            win.read_bytes,
            win.reads,
            win.lookback_full,
            truncated,
            cols,
            crate::preview::reads(),
            crate::preview::bold_fallbacks(),
            follow,
            win.rows_before_window,
            if win.anchor_exact { "" } else { "(下界)" },
            anchor_line,
            scroll,
        );
    }
    // ── 摊成绘制层要的行 ──────────────────────────────────────────────
    let theme_name = with_cell(|c| c.state.as_ref().map(|s| s.theme).unwrap_or_default());
    let theme = theme_name.theme();
    let rows = view::build_preview_rows(&flow, &theme, scale, cols as usize);
    let title = format!(
        "预览：{}{}",
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string()),
        // 「只看可见部分」是**如实**的：预览不解析全文（那正是验收第二条），
        // 于是「有没有更多内容」只能由 `truncated` / 回看是否用满来判。
        // 与 2.3 的「读满标截断」同一条纪律 —— 不假装自己看完了。
        if truncated || win.lookback_full {
            "（只看可见部分）"
        } else {
            ""
        },
    );
    let empty_reason = if rows.is_empty() {
        Some("（这个文件里没有可预览的内容）")
    } else {
        None
    };
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.preview = Some(view::PreviewPanel {
                panel: layout.panel,
                title: view::to_wide(&title),
                header_height: layout.header_height,
                rows,
                first_row: scroll,
                scroll,
                empty_reason,
                total_rows: None,
            });
            s.preview_last_layout = layout;
        }
    });
}

/// 从绘制镜像里取正文区左缘（`tree` / `outline` / `results` 三选一）。
///
/// 与 `paint` 里那段 `.max()` 链同一条判据（那里是**画**的时候算、这里是**排版**的时候
/// 算，两者必须同值）—— 抽成一个函数是为了让「谁是正文左缘」只有一处实现。
fn left_edge_from_mirror() -> i32 {
    with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| {
                s.tree
                    .as_ref()
                    .map(|p| p.layout.right_edge())
                    .unwrap_or(0)
                    .max(
                        s.outline
                            .as_ref()
                            .map(|p| p.layout.right_edge())
                            .unwrap_or(0),
                    )
                    .max(
                        s.results
                            .as_ref()
                            .and_then(|p| p.layout.panel)
                            .map(|p| p.right)
                            .unwrap_or(0),
                    )
            })
            .unwrap_or(0)
    })
}

/// 查 `PDC_DEBUG_PREVIEW=1`（结果缓存一次）。
fn preview_debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("PDC_DEBUG_PREVIEW").is_ok_and(|v| v == "1"))
}

/// **批次 4.2**：在大纲侧栏里点了一个折叠三角 → 折叠/展开那一节。
///
/// # 命中判据（为什么是「三角那一块」而不是「整行」）
///
/// 整行点击是 4.1 的**跳转**（最常用的动作）。把它改成折叠，用户想看某一节时会先
/// 把它折起来。所以三角单独占 `outline::TRIANGLE_WIDTH` 那一块，其余部分仍然跳转
/// （见 `outline::triangle_rect` 的文档）。
///
/// # 它不跳转
///
/// 与 `outline_click` 的区别：折/展**不改视口**（除了一个例外 —— 顶行正好落在
/// 刚折起来的那一段里，那时 `clamp_top` 把它拉回折叠头）。理由：用户点三角的意图是
/// 「把这一节收起来看全局」，把他滚到别处会打断那件事。
fn outline_toggle(hwnd: HWND, run: &mut WindowRun, row: usize, x: i32) {
    let Some(state) = run.outline.as_ref() else {
        return;
    };
    // 屏幕行 → 节点下标（与 `refresh_outline` 同一个口径）。
    let visible = state.folds.visible_nodes(state.tree.nodes());
    let nodes = state.tree.nodes();
    let node = match &visible {
        Some(v) => v.get(row).copied(),
        None => (row < nodes.len()).then_some(row),
    };
    let Some(node) = node else {
        return;
    };
    let Some(unit) = state.folds.unit_of_node(node) else {
        return;
    };
    // 点的是三角吗？不是就当作普通点击（跳到那一行）—— 这样「点歪了一点」
    // 的行为是**跳转**，而不是静默无效。
    let hit_triangle = {
        let depth = nodes.get(node).map(|n| n.depth).unwrap_or(0);
        let scale = projectdocs_platform::dpi_scale(run.hwnd);
        let rect = with_cell(|c| {
            c.state.as_ref().and_then(|s| {
                s.outline_last_layout
                    .rows
                    .get(row.saturating_sub(s.outline_last_layout.first_row))
                    .copied()
            })
        });
        match rect {
            Some(r) => crate::outline::triangle_rect(r, depth, scale).contains(x, r.top),
            None => false,
        }
    };
    if !hit_triangle {
        outline_click(hwnd, run, row);
        return;
    }
    // 折/展 + 重建（`sync_folds` 是唯一的重建入口）。
    let now_folded = {
        let state = run.outline.as_mut().expect("上面刚取过");
        if state.folds.is_collapsed(unit).is_some() {
            state.folds.unfold_unit(&mut state.set, unit);
            false
        } else {
            state.folds.fold_unit(&mut state.set, unit) > 0
        }
    };
    sync_folds(run);
    // 折起来之后顶行可能落进那个块里 —— 夹回折叠头。
    if now_folded {
        let clamped = run.outline.as_ref().and_then(|s| {
            let top = with_cell(|c| c.state.as_ref().map(|st| st.viewport.top_line).unwrap_or(0));
            s.folds.clamp_top(top)
        });
        if let Some(top) = clamped {
            apply_scroll(hwnd, run, crate::scroll::ScrollRequest::ToLine(top));
        }
    }
    refresh_outline(run);
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.pending = DirtyRegion::whole();
        }
    });
    invalidate(hwnd, DirtyRegion::whole());
}

/// **批次 4.2**：键盘的整折 / 整展（`Shift+Alt+1` / `Shift+Alt+0`）。
///
/// # 为什么这两个键
///
/// VS Code 的 `Ctrl+K Ctrl+0..9` 是「折到第 N 级」，但它是一个**双键序列** ——
/// 本项目的按键分发是单键表，加一条前缀状态机是另一件事。`Shift+Alt+1`（折到
/// 一级）/ `Shift+Alt+0`（全展）是 VS Code **也有**的一对，且都是单键组合。
///
/// # 它要求大纲面板开着
///
/// 折叠状态住在大纲会话里（见 `OutlineState` 的文档）。面板没开时按键**被忽略**，
/// 而不是「顺手打开面板」—— 后者会让一次误触把侧栏推出来。
fn fold_key(hwnd: HWND, run: &mut WindowRun, all_open: bool) -> bool {
    if run.outline.is_none() {
        return false;
    }
    let changed = {
        let state = run.outline.as_mut().expect("上面刚取过");
        if all_open {
            state.folds.unfold_all(&mut state.set)
        } else {
            state.folds.fold_to_level(&mut state.set, 1)
        }
    };
    if changed == 0 {
        return true;
    }
    sync_folds(run);
    refresh_outline(run);
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.pending = DirtyRegion::whole();
        }
    });
    invalidate(hwnd, DirtyRegion::whole());
    true
}

/// **批次 4.2**：`Shift+Alt+1` / `Shift+Alt+0` 的拦截判据。
///
/// # 为什么它必须排在大纲自己的按键之前
///
/// `Ctrl+Shift+O` 开着大纲时 `Esc` 是「关掉大纲」。而 `Shift+Alt+1/0` 是**大纲开着
/// 才有意义**的键 —— 没开时它们该落到正文（或者什么都不做）。所以判据是
/// 「大纲开着 + 两个修饰键」，一处。
fn outline_fold_key(vk: u16, shift: bool, alt: bool, ctrl: bool) -> Option<bool> {
    if !shift || !alt || ctrl {
        return None;
    }
    match vk as i32 {
        // `1` 与 `0` 的主键盘与数字小键盘都认（用户按哪个都对）。
        0x31 | 0x61 => Some(false),
        0x30 | 0x60 => Some(true),
        _ => None,
    }
}

/// **批次 4.1**：大纲侧栏里点了一行 → **跳到那一行**。
///
/// # 跳转走的是与 `Ctrl+G` / `文件:行` / 搜索结果完全相同的那一条
///
/// `apply_scroll(ScrollRequest::ToLine)` —— 本批次**没有**第二条跳转实现。
/// 换算只有一处：`outline::Node::line` 是 **1 基**，`ToLine` 要 **0 基**，
/// 那个 `saturating_sub(1)` 就写在下面这一行（与 `chain::line_index` 同一个取舍）。
///
/// # 光标
///
/// 与 `results_confirm` 不同，这里**不动光标**：搜索结果要「选中那段文字」（用户
/// 接下来多半要改它），而大纲点击的语义是「跳到这一节的开头看看」。只调 `ToLine`
/// 得到的「视口跳了、光标还在原地」在这里是**可以接受的**——用户按方向键时会
/// 从旧光标继续。这是取舍，写在提交正文里。
fn outline_click(hwnd: HWND, run: &mut WindowRun, row: usize) {
    let Some(state) = run.outline.as_ref() else {
        return;
    };
    // **B06**：`row` 是**显示行**（`hit_test` 已经加过 `first_row`）。折叠之后
    // 显示行 1 可能是节点 3；不能把它当节点下标去问 `Tree::rows`。
    let visible = state.folds.visible_nodes(state.tree.nodes());
    let node = match &visible {
        Some(v) => v.get(row).copied(),
        None => (row < state.tree.nodes().len()).then_some(row),
    };
    let Some(line) = node
        .and_then(|n| state.tree.nodes().get(n))
        .map(|n| n.line)
    else {
        return;
    };
    // 1 基 → 0 基：**唯一的**换算点。
    apply_scroll(hwnd, run, crate::scroll::ScrollRequest::ToLine(line.saturating_sub(1)));
    // **B06**：点击标题不仅滚动，还要把光标放到那一行（主流编辑器的行为）。
    let offset = run
        .documents
        .active_mut()
        .and_then(|b| b.doc_mut())
        .and_then(|doc| doc.offset_of_line(line.saturating_sub(1)));
    if let Some(offset) = offset {
        if let Some(ed) = run
            .documents
            .active_mut()
            .and_then(|b| b.editing.as_mut())
        {
            ed.editor
                .set_carets(crate::caret::Caret::at(offset), Vec::new());
        }
        refollow(hwnd, run, 0);
    }
    if outline_debug() {
        eprintln!("outline: goto line {line}（0 基 {}）", line.saturating_sub(1));
    }
}

/// **批次 4.1**：大纲侧栏滚轮（`lines` 正 = 向下）。
///
/// 与 `tree_scroll` / `results_scroll` 同一条纪律：侧栏的滚动**不碰正文视口**
/// （见 `ScrollOp::OutlineScroll` 的文档）。
fn outline_scroll(hwnd: HWND, run: &mut WindowRun, lines: i32) {
    if lines == 0 {
        return;
    }
    let Some(state) = run.outline.as_mut() else {
        return;
    };
    let (_, h) = client_size(run.hwnd);
    let scale = projectdocs_platform::dpi_scale(run.hwnd);
    let status_h = view::scaled_status_bar_height(scale);
    let header_h = view::scaled_line_height(scale);
    let row_h = view::scaled_line_height(scale).max(1);
    let capacity = panel_rows(h, status_h, chrome_top(), header_h, 0, row_h);
    let max_scroll = state.tree.row_count().saturating_sub(capacity);
    let next = (state.scroll as i64 + lines as i64 * 3).max(0) as usize;
    let next = next.min(max_scroll);
    if next == state.scroll {
        return;
    }
    state.scroll = next;
    refresh_outline(run);
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.pending = DirtyRegion::body_only();
        }
    });
    invalidate(hwnd, DirtyRegion::body_only());
}

/// **批次 4.1**：切了标签之后，大纲要跟着换（**只在它开着时**）。
///
/// # 为什么必须有这一步
///
/// 大纲属于**一个文件**。用户 `Ctrl+Tab` 到另一个 Markdown 之后，左边那一列若还
/// 显示上一个文件的标题，点击它会跳到**当前**文档的同一行号 —— 那是一次静默的
/// 「跳到错误的位置」。所以切标签时：
///
/// - 大纲关着 → 什么都不做（**零 IO**，这是绝大多数情形）；
/// - 大纲开着且路径没变 → 什么都不做（零 IO）；
/// - 大纲开着且路径变了 → **重新读 + 解析**（与 `open_outline` 同一条路径）。
///
/// 最后那一种是唯一在这里发生的读取，而它是**用户动作的结果**（他按了 `Ctrl+Tab`），
/// 不是启动路径。
fn sync_outline(hwnd: HWND, run: &mut WindowRun) {
    let Some(state) = run.outline.as_ref() else {
        return;
    };
    let current = run.documents.active().map(|b| b.path().to_path_buf());
    if current.as_deref() == Some(state.path.as_path()) {
        return;
    }
    // 路径变了：重开一次（`open_outline` 会先收起别的侧栏 —— 这一步在它那里是
    // 幂等的，因为另外两个此时都没开）。
    run.outline = None;
    open_outline(hwnd, run);
}

/// **批次 4.3（PLAN §6 / 4.3）**：`Ctrl+Shift+V` —— 开/关 Markdown 自绘预览。
///
/// # 为什么是 `Ctrl+Shift+V`
///
/// VS Code 的 `Ctrl+Shift+V` 是「Open Preview」（`Ctrl+V` 是粘贴，同一个键加 `Shift`
/// 是最不需要重新学的映射——与 `Ctrl+Shift+O` / `Ctrl+Shift+F` 同一条判断）。
/// 本项目的 `Ctrl+Shift+V` 在此之前**没有被占用**（`Ctrl+V` 是粘贴，`Ctrl+Shift+S`
/// 是另存为，`V` 这个字母只在粘贴那一处）。
///
/// # 它**解析一次**，而不是「打开文件时解析」
///
/// 与 `open_outline` 同一条纪律：铁律 2 —— 双击打开文件的那条路径上不该有「为了预览
/// 读一段 Markdown」。用户可能整场会话都不看预览。
///
/// # 与三个侧栏的关系：**可以同时开着**
///
/// 预览占**右边**那一列，侧栏占**左边**那一列 —— 两者在像素上不相交。所以本函数
/// **不调** `hide_other_sidebars`：用户完全可以在看大纲的同时看预览。
///
/// # 它不做的事
///
/// - **不要求文件是 `.md`**：任何文本都能「按 Markdown 预览」（一个 `.txt` 里写
///   `# 标题` 也会被画成标题）。判据放在「怎么画」而不是「能不能开」——
///   一个拒绝打开预览的键会让用户以为功能坏了。
/// - **不落盘**（没有「记住预览开关」）：那是跨会话偏好，与大纲不落盘同一条取舍。
fn open_preview(hwnd: HWND, run: &mut WindowRun) {
    // **E19**：非 Markdown 与菜单禁用态一致。
    if !active_is_markdown(run) {
        set_save_status(Some("预览只对 Markdown 文档可用".into()));
        update_status_position(hwnd, run);
        invalidate(hwnd, DirtyRegion::status_only());
        return;
    }
    // 已经开着：关掉（零 IO）。
    if run.preview.is_some() {
        run.preview = None;
        refresh_preview(run);
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.pending = DirtyRegion::whole();
            }
        });
        invalidate(hwnd, DirtyRegion::whole());
        return;
    }
    let Some(path) = run.documents.active().map(|b| b.path().to_path_buf()) else {
        return;
    };
    // **零 IO**：只建一个会话（读发生在 `refresh_preview`，而它只读一小段）。
    run.preview = Some(PreviewState::new(path));
    refresh_preview(run);
    // 预览宽度从 0 变成几百像素 ⇒ 整窗脏（与 `open_outline` 同一条理由：正文区
    // 变窄之后，旧内容的每一处都可能已经错位）。
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.pending = DirtyRegion::whole();
        }
    });
    invalidate(hwnd, DirtyRegion::whole());
}

/// **批次 4.3**：关掉预览（`Esc`）。
///
/// 与 `close_outline` 逐字同一条形状：没有后台任务、没有要取消的线程，所以「关掉」
/// 就是一次赋值 + 一次整窗重绘（正文区变宽，旧内容可能错位）。
fn close_preview(hwnd: HWND, run: &mut WindowRun) {
    if run.preview.is_none() {
        // 没开：什么都不做（**不**重绘 —— 一个空动作不该产生一帧）。
        return;
    }
    run.preview = None;
    refresh_preview(run);
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.pending = DirtyRegion::whole();
        }
    });
    invalidate(hwnd, DirtyRegion::whole());
}

/// **批次 4.3**：预览的滚轮（`lines` 正 = 向下）。
///
/// # 单位是**折行行号**（不是缓冲行）
///
/// 预览的一行是「一个块折出来的一段」，它与缓冲行的对应由内容与宽度共同决定
/// （见 `preview::Flow`）。所以滚轮加的是**行**，而不是「第几行文档」——
/// 后者在预览里没有意义（一个 40 行的段落只占一屏里的两三行）。
///
/// # **批次 4.4**：在预览上滚滚轮 = 「我要自己读这块」
///
/// 它把 `follow` 翻成 `false`（见 [`PreviewState::follow`] 的文档）。否则 4.4 的
/// 同步会在下一次刷新时把位置立刻拉回正文的视口顶 —— 用户的滚轮看起来**没有
/// 反应**。回到跟随的那条路是「在正文区滚一格」（`apply_scroll`），因为那时用户的
/// 注意力已经回到正文。
///
/// # 上限
///
/// 本批次**不画滚动条**，所以没有「总行数」可以夹紧。夹到 `内容的行数 - 一屏`
/// 需要 `total_rows`（要走完全部块）。这里用一条更省的判据：滚到「摊不出新的行」
/// 时**停住**（`flow.rows` 不足一屏 = 到底了）—— 那是**一次重排之后**才知道的事实，
/// 所以本函数先滚，再由 `refresh_preview` 把 `scroll` 夹回去。
fn preview_scroll(hwnd: HWND, run: &mut WindowRun, lines: i32) {
    if lines == 0 {
        return;
    }
    let Some(state) = run.preview.as_mut() else {
        return;
    };
    // 4.4：用户接管了预览的滚动（见本函数的文档）。
    state.follow = false;
    let next = (state.scroll as i64 + lines as i64 * 3).max(0) as u64;
    if next == state.scroll {
        return;
    }
    state.scroll = next;
    refresh_preview(run);
    // 到底之后夹回来（`refresh_preview` 摊不出新行时 `rows.len() < capacity`）——
    // 这一处是「没有滚动条」的代价：到底那一次会多读一段、多摊一次，然后回退。
    clamp_preview_scroll(run);
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.pending = DirtyRegion::body_only();
        }
    });
    invalidate(hwnd, DirtyRegion::body_only());
}

/// **批次 4.4**：预览现在跟不跟正文（`false` = 用户在预览上自己滚过）。
///
/// # 为什么它是一个独立函数而不是内联的三行
///
/// 它有两个调用点（`apply_scroll` 判「要不要同步」、`preview_resume_follow` 判
/// 「要不要翻回跟随」），而这两个判断必须**同一条**判据 —— 否则会出现「A 认为在
/// 跟随、B 认为不在」那种只有一类消息上才看得见的 bug。
fn preview_follows(run: &WindowRun) -> bool {
    run.preview.as_ref().is_some_and(|s| s.follow)
}

/// **批次 4.4**：正文区收了一个滚动动作 → 预览**回到跟随**。
///
/// # 为什么是「正文滚一下」而不是一个独立的快捷键
///
/// 用户在预览上滚过之后（`follow == false`），让他回到跟随的最自然动作就是
/// 「回到正文，滚一下」—— 那正是「我要看这里对应的那块」的意图。加一个
/// `Ctrl+Shift+S` 之类的「重新同步」键要多记一个键，而那个键在本批次没有第二个用处。
///
/// # 它不重排
///
/// 只翻一个 bool —— 真正的重排在 `apply_scroll` 里紧接着发生的
/// `refresh_preview` 中（那时视口顶已经是新值）。翻回来的这一帧因此**不会**多读
/// 一段字节。
fn preview_resume_follow(run: &mut WindowRun) {
    if let Some(state) = run.preview.as_mut() {
        state.follow = true;
    }
}

/// 把预览的 `scroll` 夹到「最后能摊出一屏的行」。
///
/// `flow.rows.len() < capacity` 说明**这一屏的块已经到文件尾**。那时若 `scroll` 比
/// 「首行的折行号」大，它就是滚过头了 —— 回退到「让最后一屏刚好填满」的位置。
///
/// 这是一个**近似**：真实的总行数要走完全部块，而本批次刻意不算它（那等于「吃全文」）。
/// 近似的后果只是「滚到底时可能多一次重排」，不影响正确性 —— 记在遗留里。
fn clamp_preview_scroll(run: &mut WindowRun) {
    let (rows, capacity) = {
        let Some(state) = run.preview.as_ref() else {
            return;
        };
        let scale = projectdocs_platform::dpi_scale(run.hwnd);
        let header_h = view::scaled_line_height(scale);
        (state.flow.rows.len(), preview_capacity(run.hwnd, scale, header_h))
    };
    if rows >= capacity {
        return;
    }
    // 空流（`rows == 0`）时夹到 0；否则按「少摊了几行」回退。
    let back = (capacity - rows) as u64;
    let Some(state) = run.preview.as_mut() else {
        return;
    };
    let next = state.scroll.saturating_sub(back);
    if next != state.scroll {
        state.scroll = next;
        refresh_preview(run);
    }
}

/// **批次 4.3**：切了标签之后，预览要跟着换（**只在它开着时**）。
///
/// 与 `sync_outline` 完全同一条纪律：预览属于**一个文件**，切到另一个之后左边那一列
/// 若还显示上一个文件的内容，用户读到的就是错的东西。三条：
///
/// - 预览关着 → 什么都不做（**零 IO**，绝大多数情形）；
/// - 开着且路径没变 → 什么都不做（零 IO）；
/// - 开着且路径变了 → 换会话 + 重新摊一屏（**一次小段读取**）。
fn sync_preview(hwnd: HWND, run: &mut WindowRun) {
    // 先把两个事实取出来，**再**写 `run.preview` —— 借着一个 `&` 去改同一个字段是
    // 编译不过的（第一版就是），而这里刻意不引入 `mem::take`：两个值取完就没人借了。
    let (current, shown) = {
        let Some(state) = run.preview.as_ref() else {
            return;
        };
        (
            run.documents.active().map(|b| b.path().to_path_buf()),
            state.path.clone(),
        )
    };
    if current.as_deref() == Some(shown.as_path()) {
        return;
    }
    run.preview = current.map(PreviewState::new);
    refresh_preview(run);
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.pending = DirtyRegion::whole();
        }
    });
    invalidate(hwnd, DirtyRegion::whole());
}

/// **批次 2.4（FR-6.3）**：最近文件用的工作区（与快速打开的根**同源**）。
///
/// # 为什么它要多收一个 `root`
///
/// `root` 是 `quick_root_for` 已经算好的那一个（= `workspace_root_for_tree`）。
/// 传进来而不是再算一遍：「同一个项目」这件事不该有两份推导 —— 两份一旦分叉，
/// 用户就会看到「文件树在 A、最近文件在 B」，而那是最难解释的一类不一致。
///
/// # 与 `recent::workspace_of` 的分工
///
/// 那个函数回答的是纯逻辑问题（给定文件/树根/cwd，工作区是谁）；这里的职责是
/// **把运行期的事实取出来喂给它**：当前文档的路径、文件树的根。
/// 树没建过时 `root` 就是「当前文档的父目录」；建过时它是树的根 —— 两者都比
/// `recent::workspace_of(None, …)` 的回退（`cwd`）更具体，所以直接拿它兜底。
fn recent_workspace_for(run: &WindowRun, root: &std::path::Path) -> std::path::PathBuf {
    let file = run.documents.active().map(|b| b.path().to_path_buf());
    let tree_root = run.tree.as_ref().map(|t| t.root().to_path_buf());
    let fallback = tree_root.unwrap_or_else(|| root.to_path_buf());
    crate::recent::workspace_of(file.as_deref(), Some(&fallback), &fallback)
}

/// 关掉快速打开（`Esc` / 成功打开 / 窗口关闭）。
///
/// 取消由 `QuickState::drop` 负责（置标志、不等线程），所以这里只摘状态 + 重绘。
fn close_quick_open(hwnd: HWND, run: &mut WindowRun) {
    // 显式取消（而不是只靠 `Drop`）：`Drop` 是**兜底**，而这里的意图更明确 ——
    // 用户按了 `Esc`，后台扫描应当立刻看到「别扫了」。两条路都置同一个标志，
    // 但这一条让「取消」这件事在调用处可见。
    if let Some(q) = run.quick.as_mut() {
        q.shut();
    }
    if run.quick.take().is_none() {
        return;
    }
    // **批次 2.4**：最近文件与浮层同生共死 —— 它只服务于那个浮层的空查询列表。
    // 留着它只会让「上一次 `Ctrl+P` 的列表」与当前工作区悄悄不一致。
    run.recent = None;
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.quick = None;
            s.quick_last_layout = crate::quickopen::QuickLayout::default();
            s.pending = DirtyRegion::body_only();
        }
    });
    // 标签栏要让位/回来 —— 顶部通道的占据者在两帧之间变了。
    refresh_tabs(run);
    invalidate(hwnd, DirtyRegion::whole());
}

/// 快速打开收一个字符。
fn quick_char(hwnd: HWND, run: &mut WindowRun, ch: char) {
    let changed = match run.quick.as_mut() {
        Some(q) => q.overlay.push(ch),
        None => false,
    };
    if changed {
        after_quick_edit(hwnd, run);
    }
}

/// 快速打开退格。
fn quick_backspace(hwnd: HWND, run: &mut WindowRun) {
    let changed = match run.quick.as_mut() {
        Some(q) => q.overlay.backspace(),
        None => false,
    };
    if changed {
        after_quick_edit(hwnd, run);
    }
}

/// 查询串变了之后：重排候选 + 重绘。
///
/// # 重排是同步的，因为它是 8 ms
///
/// 20 万文件 3 字符的最坏实测是 8.3 ms（见 `RESULTS-2.2.md`）。放进后台线程要
/// 一轮往返（几十微秒的调度 + 一条消息），而收益只是「省掉 8 ms 的一次主线程
/// 停顿」—— 而一次按键与一帧的预算本来就有 8 ms 的余量。**不在热路径上引入
/// 第二个线程**，这个判断与 `after_panel_edit`（搜索条重起第 3 层）不同：
/// 那一个是 1 MiB 的全文扫描，而这里只是一次内存过滤。
fn after_quick_edit(hwnd: HWND, run: &mut WindowRun) {
    refresh_quick(hwnd, run);
    invalidate(hwnd, DirtyRegion::body_only());
}

/// **批次 2.2**：重算浮层**要画的内容**（候选下标 → 文字、选中项、输入条那一行）。
///
/// # 它与 `refresh_tree` 的分工完全相同
///
/// 本函数把「这一帧画什么」写进 `AppState::quick`（绘制镜像），几何留给
/// `paint`（它才有客户区尺寸与字体度量）。于是绘制路径**一次 `rank` 都不发**，
/// 也不可能「边画边排」。
///
/// # 它同时做三件事，缺一不可
///
/// 1. `rank` —— 用当前查询串重排候选（**只在前 N 条上做 `display`**）；
/// 2. `overlay.prune(rows.len())` —— 让选中项落在新列表里（这是
///    「`Enter` 打开的是界面上看见的那一条」的唯一保证）；
/// 3. 把镜像写进 `AppState`，并在清单还在建时把输入条那一行换成
///    「正在建立文件清单…」。
fn refresh_quick(hwnd: HWND, run: &mut WindowRun) {
    let Some(q) = run.quick.as_mut() else {
        return;
    };
    // **批次 2.3**：先解析查询串 —— 三种链式写法（`文件:行` / `@符号` / `#文本`）
    // 与文件名片段在这里分流。解析是纯字符串切分（零 IO，见 `chain::parse`）。
    let query = crate::chain::parse(q.overlay.query());
    // **批次 2.4（FR-6.3）**：**空查询 + 最近文件非空** → 候选是最近文件，不是清单。
    //
    // # 为什么空查询时优先给最近文件
    //
    // 用户按下 `Ctrl+P` 还没敲任何字符时，他要的多半是「我刚才在弄的那个文件」。
    // 清单在空查询时的候选是按路径长度排的最浅那些（`quickopen::score` 对空查询
    // 恒 0），那里面**一个**他刚才打开过的文件都不保证有。任务书要求的就是这层
    // 「默认列表」，而它正是「最近文件」在快速打开里的位置。
    //
    // # 为什么它不是一个新前缀（`~`）而是「空查询」
    //
    // 前缀要多一条语法（用户要记住它），而「空查询 = 最近」不需要任何记忆 ——
    // 它是任何命令面板的通行语义。而**非空查询仍然走清单**（那是「找**这个仓库里**
    // 的文件」，与「我刚才在弄哪个」是两个问题，不能混在一个列表里）。
    //
    // # 为什么判据是 `recent_non_empty` 而不是「有没有 `RecentState`」
    //
    // 第一次运行时最近文件是空的。此时若把浮层交给「空列表」，用户按 `Ctrl+P`
    // 会看到一个空浮层 —— 等于让一个**还没数据**的新功能挡住了那个**已经有数据**
    // 的旧功能（NFR-3.1 的边界：可以是空的，但不能让其余功能失效）。
    // `recent_non_empty` 是一句**渲染时的事实**，它同时也是 `QuickPanel::is_recent`
    // 的同一个来源 —— 候选用哪一套、打开时从哪一套取，只有一个判据。
    let recent_non_empty = q.overlay.is_empty_query()
        && !query.needs_content()
        && run.recent.as_ref().is_some_and(|r| !r.list.is_empty());
    if recent_non_empty {
        refresh_quick_recent(hwnd, run);
        return;
    }
    // 清单可能在后台写着 —— 锁只在 `rank` 期间持有，且 `rank` 不分配大内存。
    if let Some(job) = q.job.as_ref() {
        let catalog = job.lock().unwrap_or_else(|e| e.into_inner());
        // **`@符号` / `#文本`**：候选不是「清单里的文件名」，而是「某个文件的第几行」。
        // 它们由 `poll_chain` 在后台任务完成后填进 `chain_rows`；这里只负责把
        // 那些行画出来。**当前要扫的内容**也在这里决定（见 `maybe_start_chain`）。
        if query.needs_content() {
            let title = chain_title(&query, q);
            let first = q.overlay.scroll();
            let visible = &q.chain_rows[first.min(q.chain_rows.len())..];
            let n = visible.len().min(crate::quickopen::VISIBLE_ROWS);
            let mut texts: Vec<Vec<u16>> = Vec::with_capacity(n);
            let mut is_dir: Vec<bool> = Vec::with_capacity(n);
            for hit in visible.iter().take(n) {
                // 一行 = `路径:行号  ⌇ 原文`。`is_dir` 恒 false —— 那一列的语义
                // 是「目录用另一种颜色」，而命中永远是文件里的一行。
                let path = catalog.display(hit.index).unwrap_or_default();
                let line = hit.line;
                texts.push(view::to_wide(&format!(
                    "{path}:{line}  ⌇ {}",
                    hit.preview
                )));
                is_dir.push(false);
            }
            let selected = q
                .overlay
                .selected()
                .checked_sub(first)
                .filter(|i| *i < n);
            drop(catalog);
            q.overlay.prune(q.chain_rows.len());
            let layout = quick_layout_for(hwnd, q);
            let panel = view::QuickPanel {
                layout,
                prompt: view::to_wide(&title),
                rows: texts,
                selected,
                is_dir,
                // 链式查询的候选是「某个文件的第几行」—— 不是最近文件。
                is_recent: false,
            };
            with_cell(|c| {
                if let Some(s) = c.state.as_mut() {
                    s.quick = Some(panel);
                    s.pending = DirtyRegion::body_only();
                }
            });
            // 起 / 停后台任务要 `&mut WindowRun` —— 而上面的 `q` 是从 `run` 借的。
            // 早返回会让 `q` 的借用在这里结束（NLL），于是下一句能借 `run`。
            maybe_start_chain(hwnd, run, &query);
            return;
        }
        // **文件名片段**（2.2 的原行为）。
        //
        // **`文件:行`** 也走这里：它是**先按文件名找到那一个**（`chain::resolve_file`），
        // 再把候选集缩成它一个。这样 `Enter` 之后的动作（`open_selected_quick_file`）
        // 只需要看「列表里有没有东西」，而**不需要**在按下 `Enter` 的那一刻再解析
        // 一次查询串（那样两处的解析有可能不一致）。
        let ranking = if let crate::chain::Query::FileLine { path, .. } = &query {
            // 歧义 / 找不到：`rows` 留空，于是浮层显示「无匹配」而 `Enter` 什么都不做。
            // 那比「猜一个」好 —— 见 `chain::resolve_file` 的文档。
            match crate::chain::resolve_file(&catalog, path, 1) {
                crate::chain::FileLineHit::Found { index, .. } => {
                    q.rows.clear();
                    q.rows.push(index);
                    crate::quickopen::RankStats {
                        matched: 1,
                        returned: 1,
                        best: 0,
                    }
                }
                crate::chain::FileLineHit::Ambiguous | crate::chain::FileLineHit::Missing => {
                    q.rows.clear();
                    crate::quickopen::RankStats::default()
                }
            }
        } else {
            crate::quickopen::rank(&catalog, q.overlay.query(), &mut q.rows)
        };
        // 诊断（`PDC_DEBUG_QUICK=1`）：一次按键命中了多少条、返回多少条。
        if quick_debug() {
            eprintln!(
                "quick: query={:?} kind={} matched={} returned={} dirs={} complete={}",
                q.overlay.query(),
                query.kind_name(),
                ranking.matched,
                ranking.returned,
                catalog.dirs_read(),
                catalog.is_complete()
            );
            // 首开等待（用户按 `Ctrl+P` 到能敲第一个字符之间的那段）—— 只在
            // 清单**第一次**可用时报一次，因为它是一次性成本。
            if let Some(took) = catalog.took() {
                eprintln!(
                    "quick: scan={} µs io={} µs entries={} dirs={} truncated={}",
                    took.as_micros(),
                    catalog.io_took().as_micros(),
                    catalog.len(),
                    catalog.dirs_read(),
                    catalog.is_truncated()
                );
            }
        }
        // 只把**画得出来的那几行**转成 UTF-16 并补出绝对路径。
        // 候选表可能有 4096 条，而一屏只有 12 行 —— 转换全部 4096 条是
        // 4096 次 `format!` + 分配（约 250 KB），而其中 4084 条用户看不到。
        let first = q.overlay.scroll();
        let visible = &q.rows[first.min(q.rows.len())..];
        let n = visible.len().min(crate::quickopen::VISIBLE_ROWS);
        let mut texts: Vec<Vec<u16>> = Vec::with_capacity(n);
        let mut is_dir: Vec<bool> = Vec::with_capacity(n);
        for &idx in visible.iter().take(n) {
            // **`文件:行`** 的候选行带上行号：用户看到的必须是「`main.rs:120`」，
            // 否则他会以为 `Enter` 只是打开文件（而它还会跳过去）。
            let mut line = catalog.display(idx).unwrap_or_default();
            if let crate::chain::Query::FileLine { line: n, .. } = &query {
                line.push_str(&format!(":{n}"));
            }
            texts.push(view::to_wide(&line));
            is_dir.push(catalog.entry(idx).is_some_and(|e| e.is_dir()));
        }
        // 选中项在**可见窗口里**的下标（`Overlay::selected` 是全局下标）。
        let selected = q
            .overlay
            .selected()
            .checked_sub(first)
            .filter(|i| *i < n);
        // 输入条那一行：清单还在建时显示进度，建好了显示候选数。
        //
        // # 批次 3.1：进度来自 `traverse::Progress`，而不是清单
        //
        // 原来这里是「已读 N 个目录」。3.1 之后遍历器给出的是**三个**数（已扫
        // 文件 / 已读目录 / 排除条数），而「已扫文件数」才是用户真正关心那个
        // （20 万文件的仓库里，目录数只有 200 —— 「已读 42 个目录」看不出它在动）。
        //
        // 它**不拿清单锁**：`Catalog::progress()` 给出的是 `Arc<Progress>`，三个
        // 原子读 —— 而那把 `Arc` 在会话建立时就存进了 `QuickState::progress`
        // （见那个字段的文档：这里已经持着 `catalog` 那把锁在画候选，所以省下的
        // 只是**这一行**的等待，但那是每帧都发生的一行）。
        // **E20**：先按**这一次**的候选数夹紧 overlay，再拼标题 —— 否则标题里的
        // 候选数总是上一次查询留下的旧值（「慢一次查询」）。
        q.overlay.prune(q.rows.len());
        let title = if q.scanning && !catalog.is_complete() {
            format!(
                "{}（{}）",
                crate::quickopen::Overlay::BUILDING,
                q.progress.snapshot().text()
            )
        } else if catalog.is_truncated() && q.overlay.is_empty_query() {
            // 撞到 `MAX_ENTRIES`：如实说出来。用户此时敲任何字符都仍然能搜到
            // （`rank` 扫的是已收下的那 50 万条），而「清单被截断」这件事不该沉默 ——
            // 沉默会让他以为「这个仓库里没有那个文件」。
            format!(
                "快速打开：清单已截断（{} 条）—— 敲字符继续搜索",
                catalog.len()
            )
        } else if catalog.is_cancelled() && q.overlay.count() == 0 {
            // 扫描被取消（窗口正在关、或者上一次会话遗留）：不假装「无匹配」。
            format!("快速打开：清单未建完（{} 条）", catalog.len())
        } else if let crate::chain::Query::FileLine { path, line } = &query {
            file_line_title(path, *line, ranking.matched)
        } else {
            q.overlay.title()
        };
        drop(catalog);
        let layout = quick_layout_for(hwnd, q);
        let panel = view::QuickPanel {
            layout,
            prompt: view::to_wide(&title),
            rows: texts,
            selected,
            is_dir,
            // 文件名片段 / `文件:行`：候选是清单里的下标。
            is_recent: false,
        };
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.quick = Some(panel);
                // 只脏正文区：浮层在脏区域上属于它（与 `refresh_tree` 同一条）。
                s.pending = DirtyRegion::body_only();
            }
        });
    }
}

/// **批次 2.4（FR-6.3）**：把「最近文件」画成浮层的候选（`refresh_quick` 的空查询分支）。
///
/// # 它与文件名分支是同一条绘制路径
///
/// 输入条（`view::QuickPanel::prompt`）+ 候选行（`rows`/`is_dir`/`selected`）——
/// 一个新的布局、一个新窗口类、一条新通道都没有。唯一的差别是「候选从哪来」：
/// 这里来自 [`crate::recent`]，那里来自 `quickopen::Catalog`。
/// 这是任务书「不要新开一套 UI」的落点。
///
/// # 为什么它**不**写 `q.rows`
///
/// `q.rows` 的元素是「清单里的第几条」，而这里的候选是「最近列表里的第几条」。
/// 两者是不同的坐标系 —— 混进同一个 `Vec<usize>` 会让 `Enter` 打开一个完全
/// 无关的文件（那是最难查的一类错：界面看起来完全正常）。所以候选**只**在这一帧
/// 的绘制里存在，`Enter` 走 [`open_selected_recent_file`]（它自己在最近列表里查）。
///
/// # `is_dir` 恒 `false`
///
/// 那一列的语义是「目录用另一种颜色」。最近文件里**只有文件**（记的是「打开过的
/// 文件」），而一条目录记录在本功能里没有意义（`Enter` 打开它只会得到一个
/// 打不开的标签）。所以这里整列恒 `false`，不做任何 `stat`。
fn refresh_quick_recent(hwnd: HWND, run: &mut WindowRun) {
    let (Some(q), Some(recent)) = (run.quick.as_mut(), run.recent.as_ref()) else {
        return;
    };
    let first = q.overlay.scroll();
    let list = &recent.list;
    // 只把**画得出来的那几行**转成 UTF-16（与文件名分支同一条纪律）。
    let n = (list.len().saturating_sub(first)).min(crate::quickopen::VISIBLE_ROWS);
    let mut texts: Vec<Vec<u16>> = Vec::with_capacity(n);
    let mut is_dir: Vec<bool> = Vec::with_capacity(n);
    for i in first..(first + n) {
        if let Some(p) = list.get(i) {
            texts.push(view::to_wide(&crate::recent::row_text(p)));
            is_dir.push(false);
        }
    }
    let title = crate::recent::title(list.len());
    // `prune` 的输入是**最近列表的长度**：`Overlay` 的选中项/滚动位置是「对当前候选
    // 列表」的坐标，而这一帧的候选列表就是最近文件。
    q.overlay.prune(list.len());
    let selected = q
        .overlay
        .selected()
        .checked_sub(first)
        .filter(|i| *i < n);
    let layout = quick_layout_for(hwnd, q);
    let panel = view::QuickPanel {
        layout,
        prompt: view::to_wide(&title),
        rows: texts,
        selected,
        is_dir,
        // 最近文件 —— 打开时用它决定从哪个坐标系取候选。
        is_recent: true,
    };
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.quick = Some(panel);
            s.pending = DirtyRegion::body_only();
        }
    });
}

/// 浮层这一帧的几何（`refresh_quick` 的两条分支共用）。
fn quick_layout_for(hwnd: HWND, q: &QuickState) -> crate::quickopen::QuickLayout {
    with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| {
                crate::quickopen::layout_in(
                    s.tree_last_layout.right_edge(),
                    s.client_w_for_quick,
                    s.client_h_for_quick,
                    projectdocs_platform::dpi_scale(hwnd),
                    view::scaled_prompt_height(projectdocs_platform::dpi_scale(hwnd)),
                    view::scaled_line_height(projectdocs_platform::dpi_scale(hwnd)),
                    q.overlay.count(),
                    q.overlay.scroll(),
                    match s.chrome_mode {
                        crate::chrome_mode::ChromeMode::Modern => s.chrome.body.top.max(0),
                        crate::chrome_mode::ChromeMode::Classic => 0,
                    },
                )
            })
    })
    .unwrap_or_default()
}

/// `文件:行` 的输入条文案。
///
/// 三句话分别对应三种结果，用户据此判断「要不要就这样按 `Enter`」：
/// - 找到了：`快速打开：main.rs:120  （Enter 打开并跳到第 120 行）`
/// - 找不到：`…（清单里没有这个文件）`
/// - 有歧义：`…（有多个同名文件，请打全路径）`
fn file_line_title(path: &str, line: u64, matched: usize) -> String {
    let mut s = String::with_capacity(64);
    s.push_str(crate::quickopen::Overlay::HINT);
    s.push_str(path);
    s.push(':');
    s.push_str(&line.to_string());
    if matched == 0 {
        // 分不清「没有这个文件」与「有歧义」——`matched` 只说了「一条候选都没有」。
        // 那句话在这里是**正确且有用**的：用户知道要去打全路径。
        s.push_str("（清单里没有这个文件，或有多处同名 —— 试试打全路径）");
    } else {
        s.push_str(&format!("（Enter 打开并跳到第 {line} 行）"));
    }
    s
}

/// `@符号` / `#文本` 的输入条文案。
fn chain_title(query: &crate::chain::Query, q: &QuickState) -> String {
    let mut s = String::with_capacity(80);
    s.push_str(crate::quickopen::Overlay::HINT);
    s.push_str(q.overlay.query());
    // ① 模式非法：说**为什么**（那句人话来自 `PatternError::message()`），
    //    而不是「无匹配」—— 后者会让用户以为这个仓库里没有那段文本。
    if let Some(err) = q.chain_error.as_ref() {
        s.push_str(&format!("（{err}）"));
        return s;
    }
    // ② 扫过了才谈「几处」；扫描中只说「正在搜」。
    let running = q.chain_job.is_some();
    if running && q.chain_rows.is_empty() {
        s.push_str(match query {
            crate::chain::Query::Symbol { .. } => "（正在查找符号定义…）",
            _ => "（正在搜索文本…）",
        });
        return s;
    }
    let scan = q.chain_scan.as_ref();
    let scanned = scan.map(|x| x.files_scanned).unwrap_or(0);
    let truncated = scan.is_some_and(|x| x.truncated);
    if q.chain_rows.is_empty() {
        if truncated {
            s.push_str(&format!(
                "（无匹配 —— 只扫了 {scanned} 个文件，结果可能不全）"
            ));
        } else {
            s.push_str("（无匹配）");
        }
    } else if truncated {
        // **如实说「不全」**：这是本项与「假装扫完了」之间唯一的区别。
        s.push_str(&format!(
            "（{} 处 · 只扫了 {scanned} 个文件，可能不全）",
            q.chain_rows.len()
        ));
    } else {
        s.push_str(&format!("（{} 处）", q.chain_rows.len()));
    }
    s
}

/// **批次 2.3**：按当前查询决定「要不要起一个后台扫描」，以及「之前的任务要不要停」。
///
/// # 三条判据（顺序有讲究）
///
/// 1. 查询不是 `@` / `#` → **停掉**正在跑的任务（用户改主意回到文件名查询了），
///    清空 `chain_rows`。
/// 2. 已经有一个任务在跑，且它的 `query` 与当前**逐字相同** → 什么都不做
///    （用户敲了一个不影响查询的键，或者 `poll_chain` 刚刚填完结果）。
/// 3. 否则 → 起一个新任务，并丢掉旧的（`Drop` 会置它的取消标志）。
///
/// # 为什么判据是「查询串逐字相同」而不是「是不是同一个任务」
///
/// 因为 `Overlay::push` 每敲一个字符都会产生**一个新的查询串** —— 而
/// `#TODO` 与 `#TODOs` 的需求完全不同（后者要扫全文里带 `s` 的地方）。
/// 用「查询串相同」当判据，等价于「每敲一个字符就重扫一次」——那是本项
/// 唯一的成本模型（见 `chain::MAX_FILES_SCANNED` 的文档：一次按键 ≈ 几十毫秒）。
///
/// # 为什么要读一次清单（拿锁）
///
/// 候选文件是 `chain::rank_candidates(&catalog, name)` 算出来的 —— 它要扫
/// 20 万条路径（实测 3 ms 量级）。锁只在**这一行**持有，然后立刻交出
/// `Vec<FileRef>`，后台线程不再碰它。
fn maybe_start_chain(hwnd: HWND, run: &mut WindowRun, query: &crate::chain::Query) {
    let Some(q) = run.quick.as_mut() else {
        return;
    };
    // ① 不是 `@` / `#`：停掉旧任务（`Drop` 置取消标志）。
    if !query.needs_content() {
        if q.chain_job.take().is_some() || !q.chain_rows.is_empty() || q.chain_scan.is_some() {
            q.chain_rows.clear();
            q.chain_scan = None;
            // 结果变了 → 候选列表变了 → 让浮层重排一次（`prune` 会把选中项夹回来）。
            q.overlay.prune(0);
        }
        return;
    }
    // ② 这个查询已经跑完（结果在 `chain_scan` 里）或正在跑：不重起。
    //
    //    `chain_scan` 存的是「**给这个查询**的最终结果」（`poll_chain` 写入它时
    //    已确认 `job.query` 与当时的查询串逐字相同）。所以判据是
    //    「`chain_rows` / `chain_scan` 已经对应当前查询」——用一个显式的字段
    //    `chain_done_for: Option<String>` 记住「上一次采纳的是哪个查询」。
    if q.chain_done_for.as_deref() == Some(q.overlay.query()) {
        return;
    }
    if q
        .chain_job
        .as_ref()
        .is_some_and(|j| j.query == q.overlay.query())
    {
        return;
    }
    // ③ 起新任务。先拿候选（这一步要锁清单，但只锁一行）。
    let raw = q.overlay.query().to_string();
    // 新查询 ⇒ 上一次的错误文案作废（它描述的是**上一个**查询的模式）。
    q.chain_error = None;
    let Some(job) = q.job.as_ref() else {
        return;
    };
    let (root, files) = {
        let catalog = job.lock().unwrap_or_else(|e| e.into_inner());
        // **`@符号` 与 `#文本` 的候选来自两个不同的函数** —— 这是本批次最重要
        // 的一个修正（见 `chain::rank_candidates` 的文档）：
        //
        // - `@符号`：按**文件名相似度**挑（符号的定义几乎总在名字相关的文件里）；
        // - `#文本`：取**全部**文件（按浅层优先）。因为「文件名里有 TODO 的字母」
        //   与「文件内容里有 TODO」没有因果关系 —— 用文件名过滤会漏掉几乎全部命中。
        let files = match query {
            crate::chain::Query::Text { .. } => crate::chain::text_candidates(&catalog),
            _ => crate::chain::rank_candidates(&catalog, query.text()),
        };
        (catalog.root().to_path_buf(), files)
    };
    if files.is_empty() {
        // 清单里一个候选都没有（或还没建完）：不必起线程。空结果同样是结果 ——
        // 写进 `chain_scan` 让界面说「无匹配」而不是永远挂着「正在搜索…」。
        q.chain_rows.clear();
        q.chain_job = None;
        q.chain_scan = Some(crate::chain::TextScan::default());
        q.chain_done_for = Some(raw);
        q.overlay.prune(0);
        return;
    }
    match query {
        crate::chain::Query::Symbol { name } => {
            q.chain_job = Some(ChainJob::spawn_symbol(hwnd, root, files, name.clone(), raw));
        }
        crate::chain::Query::Text { needle } => {
            // **复用现有的三层搜索引擎的模式编译**（`projectdocs_core::Pattern`）：
            // 大小写折叠与正则元字符拒绝这两条语义因此与 `Ctrl+F` **逐字相同**，
            // 不存在第二套「什么算命中」的实现。
            match projectdocs_core::Pattern::new(
                needle.as_bytes(),
                projectdocs_core::SearchOptions::default(),
            ) {
                Ok(pattern) => {
                    q.chain_job = Some(ChainJob::spawn_text(hwnd, root, files, pattern, raw));
                }
                Err(e) => {
                    // 模式非法（空 / 含正则元字符）：**不起线程** —— 那会让「按了
                    // 一个 `(` 然后几十毫秒 CPU 满载」变成用户能感觉到的事。
                    //
                    // 界面要显示**为什么**没有结果（`PatternError::message()`），
                    // 而不是「无匹配」（那会让用户以为这个仓库里没有那段文本）。
                    // 本模块不改 `view` 的结构，所以那句话走「截断提示」那条通道：
                    // `chain_title` 看到 `chain_scan` 有值但 `hits` 为空、且带
                    // 截断位时会说「只扫了 N 个文件」—— 那对非法模式是**错的文案**。
                    // 所以这里记下那句话（`chain_error`），让 `chain_title` 优先用它。
                    q.chain_rows.clear();
                    q.chain_job = None;
                    q.chain_scan = Some(crate::chain::TextScan::default());
                    q.chain_error = Some(e.message());
                    q.chain_done_for = Some(raw);
                    q.overlay.prune(0);
                }
            }
        }
        // `needs_content()` 为真的只有上面两种，其余不会到这里。
        _ => {}
    }
    q.overlay.prune(q.chain_rows.len());
}

/// **批次 2.3**：把 `@` / `#` 的后台结果收进 `QuickState`（主线程的消息间隙里调）。
///
/// # 它只做「采纳 / 丢弃」两件事
///
/// - 结果还没来 → 什么都不做（界面继续显示「正在搜索…」）；
/// - 结果来了，但那是**上一个查询**的（`job.query` 与当前查询串不同）→ 丢弃；
/// - 结果来了，且是当前查询的 → 写进 `chain_rows` / `chain_scan`，重画。
///
/// 返回 `true` 表示这次真的改了状态（诊断用；与 `poll_save` 同一形状）。
pub fn poll_chain(hwnd: HWND, run: &mut WindowRun) -> bool {
    let Some(q) = run.quick.as_mut() else {
        return false;
    };
    // 与 `poll_quick_ready` 同一个入口：主线程的消息间隙调这里。
    let Some(job) = q.chain_job.as_ref() else {
        return false;
    };
    let taken = job
        .result
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    let Some(scan) = taken else {
        // 还在跑。本任务不流式（见 `ChainJob` 的文档），所以这里什么都不做。
        return false;
    };
    if job.query != q.overlay.query() {
        // 用户的查询已经变了（他继续敲了字符）：这个结果**不能采纳** ——
        // 否则浮层里会出现上一个查询的候选，而输入条上写着新查询。
        // 任务在这里丢掉（`Drop` 置取消标志），下一帧 `maybe_start_chain`
        // 会按新查询起一个新任务。
        q.chain_job = None;
        return false;
    }
    let done_for = job.query.clone();
    q.chain_rows = scan.hits.clone();
    q.chain_scan = Some(scan);
    q.chain_done_for = Some(done_for);
    // 任务丢了：结果已经在 `chain_scan` 里，`chain_done_for` 会拦住重起。
    q.chain_job = None;
    q.overlay.prune(q.chain_rows.len());
    refresh_quick(hwnd, run);
    invalidate(hwnd, DirtyRegion::body_only());
    true
}

/// 快速打开的一个动作（上下 / 翻页 / 打开 / 取消）。
fn quick_action(hwnd: HWND, run: &mut WindowRun, action: crate::quickopen::Action) {
    use crate::quickopen::Action;
    // 先把「要选中第几条」算出来，再解锁 —— `overlay` 的动不涉及清单。
    match action {
        Action::Escape => {
            close_quick_open(hwnd, run);
            return;
        }
        Action::Confirm => {
            open_selected_quick_file(hwnd, run);
            return;
        }
        Action::Up => {
            if let Some(q) = run.quick.as_mut() {
                q.overlay.select_up();
            }
        }
        Action::Down => {
            if let Some(q) = run.quick.as_mut() {
                q.overlay.select_down();
            }
        }
        Action::Page { forward } => {
            if let Some(q) = run.quick.as_mut() {
                q.overlay.page(forward);
            }
        }
        // `Swallow` 不该到这里（`key_ops` 已经把它变成空 `Vec`），但枚举上它有
        // 这个变体 —— 什么都不做是正确的答案。
        Action::Swallow => return,
    }
    refresh_quick(hwnd, run);
    invalidate(hwnd, DirtyRegion::body_only());
}

/// 打开当前选中的那一条候选（`Enter` / 点击）。
///
/// # 它走的是**批次 1 的打开路径**
///
/// `open_into_window` 已经在开头做了「已经在标签里就切过去」（`position_of`），
/// 所以「打开一个已经开着的文件」在本函数里**不需要**再判一次 —— 判两次就会
/// 有两套判据（一套全路径相等、一套别的），而那正是 1.1 的 L13 遗留里
/// 「同路径双开去重」那个坑的形状。
///
/// # 打开**之后**才关浮层
///
/// 顺序反过来（先关再开）会有一个中间状态：浮层消失了、文件还没打开 ——
/// 而 `open_into_window` 一次失败（打不开的文件）之后用户就没有候选了。
/// 保持浮层到最后一刻，失败时他至少还能重新选一个。
fn open_selected_quick_file(hwnd: HWND, run: &mut WindowRun) {
    // **批次 2.4（FR-6.3）**：这一帧的候选是「最近文件」吗？
    //
    // 判据取自**画出来的那一帧**（`AppState::quick.is_recent`），不是从查询串
    // 重新推 —— 见 `view::QuickPanel::is_recent` 的文档：从别处推会有一个时刻
    // 两个判据给出不同答案，而那时用户打开的是一个**没点过**的文件。
    let recent_row = with_cell(|c| {
        c.state
            .as_ref()
            .and_then(|s| s.quick.as_ref())
            .filter(|p| p.is_recent)
            .and_then(|p| p.selected)
    });
    if let Some(row) = recent_row {
        open_selected_recent_file(hwnd, run, row);
        return;
    }
    // **批次 2.3**：先定「打开什么、跳到第几行」。
    //
    // `target_line` 是**0 基**的行号（`ScrollRequest::ToLine` 的口径），`None` 表示
    // 「打开就停在首屏」（文件名查询的原行为）。三件事在这里合成一个值，于是
    // 下游只有一条路径：`open_into_window` + 可选的 `apply_scroll(ToLine)`。
    let (path, target_line) = {
        let Some(q) = run.quick.as_ref() else {
            return;
        };
        let Some(job) = q.job.as_ref() else {
            return;
        };
        let catalog = job.lock().unwrap_or_else(|e| e.into_inner());
        // **`@符号` / `#文本`**：候选是 `chain_rows` 里的一处命中（文件 + 行）。
        // 它们与文件名候选**不在同一个列表**里（见 `QuickState::chain_rows`），
        // 所以先看查询是哪种写法。
        let query = crate::chain::parse(q.overlay.query());
        if query.needs_content() {
            let Some(hit) = q.chain_rows.get(q.overlay.selected()) else {
                // 没有候选（还在扫 / 没命中）：`Enter` 什么都不做。`Esc` 才是出口。
                return;
            };
            let abs = catalog.path(hit.index).map(|rel| {
                catalog
                    .root()
                    .join(rel.replace('/', std::path::MAIN_SEPARATOR_STR))
                    .to_string_lossy()
                    .into_owned()
            });
            let Some(abs) = abs else { return };
            // 行号 1 基 → 0 基，换算只有 `chain::line_index` 一处实现。
            (abs, Some(crate::chain::line_index(hit.line)))
        } else {
            let Some(idx) = q.rows.get(q.overlay.selected()).copied() else {
                // 没有候选时 `Enter` 什么都不做（不是关掉 —— 用户可能是以为
                // 候选还没出现，或者误触）。`Esc` 才是出口。
                return;
            };
            let Some(rel) = catalog.path(idx) else {
                return;
            };
            // 补出绝对路径：`open_into_window` 要的是能直接 `CreateFileW` 的路径。
            let abs = catalog
                .root()
                .join(rel.replace('/', std::path::MAIN_SEPARATOR_STR))
                .to_string_lossy()
                .into_owned();
            // **`文件:行`**：行号来自查询串本身（解析时的 1 基 → 0 基）。
            let line = match &query {
                crate::chain::Query::FileLine { line, .. } => {
                    Some(crate::chain::line_index(*line))
                }
                _ => None,
            };
            (abs, line)
        }
    };
    // 只读口径与侧边栏点文件**完全相同**（用户在只读会话里不给第二个文件写入能力）。
    let readonly = run
        .documents
        .active()
        .and_then(|b| b.editing.as_ref())
        .is_some_and(|e| e.editor.readonly);
    close_quick_open(hwnd, run);
    open_into_window(hwnd, run, &path, readonly, true, None, true);
    // **跳转走的是与 `Ctrl+G` / `editor a.txt:12` 完全相同的那一条**：
    // `apply_scroll(ScrollRequest::ToLine)`。这是本项「复用命令行那条路径」的落点 ——
    // 没有第二条跳转实现。
    //
    // # 边界
    //
    // - **行号超出文件行数**：`scroll::jump_to_line` 夹到末行（这是既有行为，
    //   `scroll` 的测试里钉着）。这里不预先夹取 —— 那要知道文件有多少行，
    //   而那是**一次读取**（违背零读取），并且会在文件被编辑后过期。
    // - **文件打不开**（`文件:行` 指向一个已经不存在的文件）：`open_into_window`
    //   照样建一个「打不开」的标签（1.1 的 I1），而这里的 `apply_scroll` 在
    //   没有 `doc` 时直接返回（见它开头那个 `let Some(doc) = … else { return }`）。
    //   于是用户看到的是一个说明打不开的标签，而不是一个静默的空窗口。
    if let Some(line) = target_line {
        apply_scroll(hwnd, run, crate::scroll::ScrollRequest::ToLine(line));
    }
}

/// **批次 2.4（FR-6.3）**：打开最近列表里的第 `row` 条（`Enter` / 点击）。
///
/// # 为什么它不走 `Catalog`
///
/// 最近文件的候选**不在**文件清单里 —— 它们可能来自别的目录（清单只收扫描根
/// 之下的文件）。所以这里直接拿路径去 [`open_into_window`]，与文件树点击
/// （`tree_click` 那一侧）是同一条打开路径。
///
/// # 打开之后记一次（`open_into_window` 里的钩子）
///
/// 那一次触碰会让打开的这个文件跳到最近列表第一位 —— 于是「连按两次 `Enter`」
/// 的第二下仍然打开同一个文件，而「换一个再回来」的顺序是对的。
///
/// # 行号
///
/// 最近文件没有行号（记的是「打开过这个文件」，不是「停在哪儿」）。`Ctrl+G`
/// 那种定位仍由输入条负责 —— 与文件名片段候选同一语义（打开就停在首屏）。
fn open_selected_recent_file(hwnd: HWND, run: &mut WindowRun, row: usize) {
    let Some(path) = run
        .recent
        .as_ref()
        .and_then(|r| r.list.get(row))
        .map(|p| p.to_path_buf())
    else {
        // 没有候选（列表在两次按键之间变短了）：`Enter` 什么都不做。
        // 与文件名分支的「没有候选时 `Enter` 不关浮层」同一条判断。
        return;
    };
    // 只读口径与侧边栏点文件**完全相同**（用户在只读会话里不给第二个文件写入能力）。
    let readonly = run
        .documents
        .active()
        .and_then(|b| b.editing.as_ref())
        .is_some_and(|e| e.editor.readonly);
    close_quick_open(hwnd, run);
    open_into_window(
        hwnd,
        run,
        &path.to_string_lossy(),
        readonly,
        true,
        None,
        true,
    );
}

/// 点了一条候选：坐标 → 候选下标 → 选中它并打开。
///
/// # 为什么一次点击就打开（而不是「先选中、再点一次」）
///
/// 因为用户点的那一条**就是**他选中的那一条 —— 再要他按 `Enter` 是把一次动作
/// 拆成两次。这与文件树点文件的行为一致（`tree_click` 也是点了就开）。
///
/// 命中用的是**上一帧真的画出去**的几何（`AppState::quick_last_layout`）——
/// 与标签栏/侧边栏同一条纪律：用户点的是他眼睛看到的那个矩形。
fn quick_click(hwnd: HWND, run: &mut WindowRun, x: i32, y: i32) {
    let hit = with_cell(|c| {
        c.state
            .as_ref()
            .and_then(|s| s.quick_last_layout.row_at(x, y))
    });
    let Some(row) = hit else {
        // 点在浮层外（正文上）：**吞掉**。浮层开着时正文不接受点击 ——
        // 否则用户想「点一下空白关掉浮层」会同时把光标移到一个看不见的位置。
        return;
    };
    // **批次 2.4**：浮层里画的是最近文件时，点中的行号就是最近列表的下标 ——
    // 不再经 `Overlay`（它的 `count` 在这一帧是最近列表的长度，与清单无关）。
    // 判据与 `open_selected_quick_file` 同一个来源（`QuickPanel::is_recent`）。
    let recent = with_cell(|c| {
        c.state
            .as_ref()
            .and_then(|s| s.quick.as_ref())
            .is_some_and(|p| p.is_recent)
    });
    if recent {
        if let Some(q) = run.quick.as_mut() {
            q.overlay.prune(q.overlay.count().max(row + 1));
            q.overlay.click_at(row);
        }
        open_selected_quick_file(hwnd, run);
        return;
    }
    if let Some(q) = run.quick.as_mut() {
        // `row_at` 给的是候选列表的全局下标；`Overlay` 没有「直接选中第 N 个」
        // 的公开方法（它的选中项只能相对移动），所以这里把 `scroll` 与
        // `selected` 一起对齐到那个下标。
        q.overlay.prune(q.overlay.count().max(row + 1));
        q.overlay.click_at(row);
    }
    open_selected_quick_file(hwnd, run);
}

/// 后台扫描完成的通知（窗口过程转给主线程）。
///
/// 见 `WM_PDC_QUICK_READY` 的文档：它只做一件事 —— 让主线程把候选刷一次。
/// 不开窗口、不读磁盘、不改任何状态机。
pub fn note_quick_ready(hwnd: HWND, run: &mut WindowRun) {
    let Some(q) = run.quick.as_mut() else {
        // 浮层已经关掉了（用户在扫描期间按了 `Esc`）：什么也不做。
        return;
    };
    q.scanning = false;
    refresh_quick(hwnd, run);
    invalidate(hwnd, DirtyRegion::body_only());
}

/// **批次 2.2**：后台扫描线程向窗口过程报告「文件清单建好了」的自定义消息。
///
/// # 为什么是 `WM_APP + 1` 而不是一个定时器
///
/// 见窗口过程里那一段的文档：清单到达是一个**一次性事件**，而 `WM_TIMER` 是
/// 周期性的。`WM_APP`（0x8000）是 Win32 划给应用程序自定义消息的起点，
/// `+1` 是它的第一个 —— 本进程没有别的自定义消息，于是这个号不会被撞。
///
/// # 为什么必须是 `pub`
///
/// `wnd_proc` 与 `open_quick_open` 在同一个模块里，但**线程**那一侧要
/// `PostMessageW` 它 —— 用 `pub` 是为了让「这条消息是本模块的契约」在类型上
/// 可见，而不是靠一条 `0x8001` 的字面量。
pub const WM_PDC_QUICK_READY: u32 = 0x8000 + 1;

/// 窗口过程置、主线程取：「清单建好了」这件事发生了。
///
/// # 为什么是一个原子而不是直接 `post_request(SomeOp)`
///
/// 因为窗口过程**没有** `&mut WindowRun`（它在主线程手里），而刷新候选要读清单、
/// 要调 `rank`。所以协议是两段的：窗口过程只置标志（一行原子写），主线程在
/// 消息间隙里看它、做实事。与 `note_index_timer` 完全同一个形状。
static QUICK_READY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 取走「清单建好了」这个事件（`true` 表示发生过，且已被清掉）。
///
/// 用 `swap(false)` 而不是 `load` + `store(false)`：两次调用之间不该有窗口让第二
/// 个事件漏掉 —— 虽然本场景里它只可能发生一次，但「取一次事件」这个形状应当
/// 本身就是原子的。
pub fn take_quick_ready() -> bool {
    QUICK_READY.swap(false, std::sync::atomic::Ordering::Relaxed)
}

/// `PDC_DEBUG_QUICK=1` 是否启用（结果缓存一次）。
///
/// # 为什么需要它
///
/// 本会话没有屏幕。快速打开的正确性有一半是**像素**（浮层画在哪、几行、哪一条
/// 被选中），而单测只能验到「`quickopen::layout` 算得对」与「`refresh_quick` 喂给
/// 绘制层的数据对」。两者之间的那一步 —— `paint` 真的把 `QuickPanel` 传给
/// `draw_frame`、`stats` 真的记下了画出的行数 —— 只能靠一行日志。
///
/// 与 `PDC_DEBUG_TABS` / `PDC_DEBUG_TREE` 完全同一个形状（`OnceLock<bool>`，
/// 热路径上是一个 `bool` 读）。
fn quick_debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("PDC_DEBUG_QUICK").is_ok_and(|v| v == "1"))
}

// ── 批次 3.2：项目搜索结果列表（Ctrl+Shift+F）─────────────────────────────

/// **批次 3.2（PLAN §5 / FR-3.7）**：`Ctrl+Shift+F` —— 打开项目搜索（或在已开时重扫）。
///
/// # 四件事，顺序不能反
///
/// 1. **收起文件树**：两者占同一条垂直通道（`x = 0` 起的那一列），互斥由这里保证。
/// 2. **让列表立刻出现**（零 IO）：建 `ResultsState`（一份空的 `List`，状态
///    `Searching`），写绘制镜像，请求重绘。用户在这一帧看到的是
///    「项目搜索：正在搜索…」。
/// 3. **起后台线程**扫（`ResultsJob::spawn` → `results::run`）。它**流式**发布：
///    第一处命中一到就 `PostMessageW`，主线程在下一帧画出来。
/// 4. 查询词为空时**不起线程**（空模式是 `Pattern::new` 会拒绝的非法模式），
///    列表直接停在「正在搜索…」等用户敲字 —— 与 `Ctrl+P` 空查询时给最近文件
///    那一条取舍不同：项目搜索的空查询没有「有意义的默认列表」可言。
///
/// # 为什么查询词来自**当前选中的文本**（次选），而不是又一个输入条
///
/// 顶部通道一次只装得下一个占据者（`tabbar::TopChannel::ORDER`）。项目搜索再要
/// 一个输入条，就与 `Ctrl+P` / `Ctrl+F` 三选一地互相挤 —— 而用户此刻的输入
/// 往往是「我刚在正文里选中的那个词」。所以：
///
/// - 有选区（且不超过一行、不含换行）→ 用它当查询词，**直接开始扫**；
/// - 没有选区 → 用一个空查询词开一个空列表，用户按 `Ctrl+Shift+F` 的第二次
///   （或再次打开）会重新取一次选区。
///
/// 这条取舍写在提交正文里：本批次**没有**给项目搜索加输入条，因为加它就要动
/// `TopChannel::ORDER`（那张表的价值在于每一档都在争同一块像素），而那是
/// 批次 3.3 与「搜索面板」一起做的事。
fn open_results(hwnd: HWND, run: &mut WindowRun) {
    // ① 收起文件树与大纲（同一条垂直通道，三选一）。
    //
    // **批次 4.1**：这里原来是手写的一段「收起文件树」；现在换成
    // `hide_other_sidebars` —— 加了大纲之后，手写两份一定会漏。
    hide_other_sidebars(run, hwnd, Sidebar::Results);
    // 已经开着：先停掉上一轮（`Drop` 置取消标志），再重开一次。
    if let Some(mut old) = run.results.take() {
        old.shut();
    }
    let root = quick_root_for(run);
    // 查询词：当前选中的文本（一行之内的）。
    let needle = selected_text_one_line(run).unwrap_or_default();
    let mut state = ResultsState::new(root, &needle);
    if !needle.is_empty() {
        state.job = ResultsJob::spawn(hwnd, state.list.clone(), needle.clone());
        if results_debug() {
            eprintln!(
                "results: start root={} needle={:?} job={}",
                state.list.lock().unwrap_or_else(|e| e.into_inner()).root().display(),
                needle,
                state.job.is_some()
            );
        }
    }
    run.results = Some(state);
    refresh_results(hwnd, run);
    // 侧边栏的宽度变了（树 → 结果列表）⇒ 整窗脏，与 `toggle_sidebar` 同一条理由。
    invalidate(hwnd, DirtyRegion::whole());
}

/// 当前文档选中的文本（**只取一行之内**的；没有选区 / 跨行 / 太长时返回 `None`）。
///
/// # 为什么只取一行
///
/// 项目搜索的查询词在 `Pattern::new` 里必须是**不含换行**的一段字节（它是按行匹配
/// 的）。一段跨行的选区直接当查询词会让「命中」这个概念失去意义 —— 而把它压成
/// 第一行则是**猜**用户的意图。所以返回 `None`，让列表空着等下一次。
///
/// 长度上限 [`crate::search_panel::MAX_PATTERN_BYTES`]（与 `Ctrl+F` 同一个上界）：
/// 一个 2000 字符的查询词在 `Pattern::new` 那里会被拒，而「按了就报错」比
/// 「按了但什么都不发生」更糟 —— 所以这里先判，超长就当没有选区。
fn selected_text_one_line(run: &mut WindowRun) -> Option<String> {
    // **E21**：从**内存文档**取选中的字节，不按偏移去磁盘读旧内容。脏文档里
    // 刚改过的文本也能被项目搜索使用，且不会读到另一段文本。
    let (start, len) = {
        let buf = run.documents.active()?;
        let ed = buf.editing.as_ref()?;
        let (start, end) = ed.editor.caret.selection()?;
        let len = end.saturating_sub(start);
        if len == 0 || len > crate::search_panel::MAX_PATTERN_BYTES as u64 {
            return None;
        }
        (start, len as u32)
    };
    let buf = run.documents.active_mut()?;
    let doc = buf.opened.doc.as_mut()?;
    let bytes = doc.read_range(start, len).ok()?;
    if bytes.iter().any(|b| *b == b'\n' || *b == b'\r') {
        return None;
    }
    let text = String::from_utf8_lossy(&bytes).trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// 关掉项目搜索列表（`Esc` / 切到树 / 关窗）。
fn close_results(hwnd: HWND, run: &mut WindowRun) {
    let Some(mut state) = run.results.take() else {
        // 没开：什么都不做（**不**重绘 —— 一个空动作不该产生一帧）。
        return;
    };
    // 显式取消（而不是只靠 `Drop`）：用户按了 `Esc`，后台线程应当立刻看到「别扫了」。
    state.shut();
    drop(state);
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.results = None;
            s.results_last_layout = crate::results::Layout::default();
            s.pending = DirtyRegion::whole();
        }
    });
    invalidate(hwnd, DirtyRegion::whole());
}

/// **批次 3.2**：重算结果列表**要画的内容**，写进 `AppState::results`。
///
/// # 它是「虚拟化」在应用层的唯一落点
///
/// 本函数的第 ② 步是 `list.rows(scroll, capacity, cols, …)` —— 它只把
/// **一屏**摊成显示行（`results::Row`），而那个函数内部用 `skip`/`take` 挡住
/// 「先全量 map」的写法（`results::ROWS_BUILT` 计数器钉着：5 万条结果只格式化
/// 30 行）。所以本函数写进绘制镜像的永远是几十行，而 `paint` 里 `clone` 的也是
/// 那几十行。
///
/// # 与 `refresh_quick` 的分工完全相同
///
/// 这里只算**内容**（哪几行、每行什么字、选中第几行、页脚那句），几何留给
/// `paint`（它才有客户区尺寸与字体度量）。于是绘制路径**一次格式化都不发**，
/// 也不可能「边画边排」。
fn refresh_results(hwnd: HWND, run: &mut WindowRun) {
    if run.results.is_none() {
        return;
    }
    // 预览要用扫描根，而下面 `run.results` 会一直被 `&mut` 借走（`state.scroll` /
    // `state.selected` 都要写）。根在**借用之前**取好：它与 `open_results` 用的是
    // 同一个函数（`quick_root_for`），所以两者不可能分叉。
    let root = quick_root_for(run);
    let Some(state) = run.results.as_mut() else {
        return;
    };
    let (w, h) = client_size(hwnd);
    let scale = projectdocs_platform::dpi_scale(hwnd);
    let width = crate::results::panel_width(w, scale);
    let status_h = view::scaled_status_bar_height(scale);
    let header_h = view::scaled_line_height(scale);
    let row_h = view::scaled_line_height(scale).max(1);
    let footer_h = view::scaled_line_height(scale);
    // 列数：面板宽减左右内边距，再按**字符宽**换算。字符宽取正文字体的一个保守值
    // （`FALLBACK_CHAR_W` 那一档，96 DPI 下 8 px）—— 真正的截断由 `results` 按
    // CJK 宽度做，这里的列数只决定「一屏能放多少列文字」，略保守比略宽好：
    // 宽了会让 `DT_END_ELLIPSIS` 在右侧再切一次（多一个省略号），窄了只是浪费几列。
    let pad = view::scaled_text_left_pad(scale).max(4);
    let cols = (((width - 2 * pad).max(0)) / 8) as usize;
    let cols = cols.max(8);

    // ① 滚动夹紧 + 先算「这一帧画哪几条」—— 全部在**同一个**锁内完成，
    //    于是「画出来的行」与「点击命中的下标」来自同一次加锁（与 `paint` 的
    //    「同一帧的字段必须来自同一次加锁」同一条纪律）。
    let mut texts: Vec<Vec<u16>> = Vec::new();
    let mut hits: Vec<Option<(usize, usize)>> = Vec::new();
    let capacity;
    let title;
    let selected;
    let footer;
    let list_state;
    {
        let guard = state.list.lock().unwrap_or_else(|e| e.into_inner());
        let count = crate::results::rows_to_count(&guard);
        capacity = panel_rows(h, status_h, chrome_top(), header_h, footer_h, row_h as i32).max(1);
        let capacity = capacity.max(1);
        // 结果在流式增长（「到底了」会变），也可能换词重扫时缩短 —— 两种情况都夹一次。
        state.scroll = state.scroll.min(count.saturating_sub(capacity));
        if let Some(sel) = state.selected {
            state.selected = Some(sel.min(count.saturating_sub(1)));
        }
        let first = state.scroll;
        // **虚拟化**：只摊这一屏。`rows` 内部用 `skip`/`take` 挡着全量格式化。
        let rows = guard.rows(first, capacity, cols, &mut |rel, line| {
            preview_for_results(&root, rel, line)
        });
        for r in &rows {
            texts.push(view::to_wide(r.text()));
            // 命中区间（列）：列表里那一段画成正文色，而整行是辅助色 ——
            // 与搜索条的「共 N 处」同一个目的（让用户一眼看到命中的是哪几个字）。
            hits.push(r.hit_cols());
        }
        selected = state.selected.and_then(|s| s.checked_sub(first)).filter(|i| *i < rows.len());
        list_state = guard.state();
        title = results_title(&guard, &state.query);
        footer = list_state.footer().map(view::to_wide);
    }
    let count_total = state
        .list
        .lock()
        .map(|g| crate::results::rows_to_count(&g))
        .unwrap_or(0);
    let layout = crate::results::layout_in(
        h,
        status_h,
        header_h,
        width,
        count_total,
        state.scroll,
        row_h,
        if footer.is_some() { footer_h } else { 0 },
        chrome_body_top(hwnd),
    );
    let panel = view::ResultsPanel {
        layout,
        title: view::to_wide(&title),
        rows: texts,
        hits,
        selected,
        footer,
        state: list_state,
    };
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.results = Some(panel);
            // 只脏正文区（结果列表在脏区域上属于它，与 `refresh_tree` 同一条）。
            s.pending = DirtyRegion::body_only();
        }
    });
    if results_debug() {
        eprintln!(
            "results: rows={} first={} total={} state={:?}",
            capacity,
            state.scroll,
            count_total,
            list_state
        );
    }
}

/// 结果列表里**某一行**的预览（带哨兵，供 `results::Row` 切出命中区间）。
///
/// 读不到时返回空串 —— 那一行只剩 `路径:行号: `，仍然能点、能跳。
///
/// 为什么每次都重新读而不是缓存：预览会随**窗口宽度**变化（截断列数变了），
/// 而缓存一份按旧宽度截好的串会让窗口拉宽之后那几行永远是旧的。
fn preview_for_results(root: &std::path::Path, rel: &str, line: u64) -> String {
    let abs = crate::chain::Root(root).join_file(&crate::chain::FileRef {
        index: 0,
        rel: rel.to_string(),
    });
    // # 为什么**每一条**都从磁盘读，包括当前已经打开的那个文件
    //
    // `Document::offset_of_line` / `read_range` 都要 `&mut`（索引缓存），而
    // `refresh_results` 手里 `run.results` 已经是 `&mut` 借用 —— 再借 `&mut Document`
    // 要么改整条路径的签名（`paint` / `poll_*` / `refresh_*` 一串），要么把它拆成
    // 两次加锁（那是更难查的不一致）。代价是每帧对**一屏那几十行**各读一次
    // 几十 KB（页缓存热），而收益是这一行与「扫描时读到的那一行」用的是**同一份
    // 字节** —— 不会出现「列表里的预览」与「跳过去看到的内容」不是同一出处。
    //
    // 本函数**不在** `paint` 里跑（`paint` 只画已经算好的那一屏），所以它不违反
    // 「绘制路径不许做全量布局」那条纪律。
    read_line_from_disk(&abs, line)
}

/// 从磁盘读第 `line`（1 基）行 —— 只读到那一行为止（不读整个文件）。
///
/// 上限是 [`crate::chain::MAX_BYTES_PER_FILE`]：与扫描时读的上界一致，于是
/// 「扫到的那一行」与「显示的那一行」是同一份字节（一个超过 1 MiB 的文件里，
/// 第 100 万行之后的命中本来就不会出现）。
fn read_line_from_disk(abs: &std::path::Path, line: u64) -> String {
    let Ok(bytes) = crate::chain::TextSource::read(
        &crate::chain::RealTextSource,
        abs,
        crate::chain::MAX_BYTES_PER_FILE,
    ) else {
        return String::new();
    };
    let want = line.max(1) as usize;
    let mut idx = 1usize;
    let mut pos = 0usize;
    while pos < bytes.len() {
        let end = bytes[pos..]
            .iter()
            .position(|b| *b == b'\n')
            .map(|i| pos + i)
            .unwrap_or(bytes.len());
        if idx == want {
            return crate::results::preview_of(&bytes[pos..end], 0, 0);
        }
        idx += 1;
        pos = end + 1;
    }
    String::new()
}

/// 顶栏那一行字：`项目搜索：TODO  （12 处 · 已取消）`。
///
/// 与 `chain_title` 同一条形状（查询词 + 括号里的状态），理由也相同：用户的视线
/// 在这条侧边栏上，而状态栏在窗口最底部。
///
/// 「结果可能不全」单独一句（不塞进括号里的那半句）：截断与取消是两个不同的原因，
/// 用户要能分清「我打断了它」与「它撞了上限」——这与 `chain_title` 对 `truncated`
/// 的处理是同一条纪律（**如实说「不全」，不假装扫完了**）。
fn results_title(list: &crate::results::List, query: &str) -> String {
    use crate::results::State;
    let mut s = String::with_capacity(64);
    s.push_str("项目搜索：");
    s.push_str(query);
    let n = list.len();
    match list.state() {
        State::Searching => s.push_str("（正在搜索…）"),
        State::Streaming => s.push_str(&format!("（{n} 处，搜索中）")),
        State::Done if n == 0 => s.push_str("（没有找到）"),
        State::Done => s.push_str(&format!("（{n} 处）")),
        State::Empty => s.push_str("（没有找到）"),
        State::CancelledEmpty => s.push_str("（已取消，无命中）"),
        State::Cancelled => s.push_str(&format!("（{n} 处 · 已取消）")),
        State::Idle => s.push_str("（先选中要搜索的文本）"),
    }
    if list.is_truncated() && n > 0 {
        s.push_str("· 结果可能不全");
    }
    s
}

/// 点了一条结果：选中它并**立刻打开**（与 `tree_click` / `quick_click` 同一条）。
///
/// # 为什么一次点击就打开（而不是「先选中、再点一次」）
///
/// 用户点的那一条**就是**他要的那一条 —— 再要他按 `Enter` 是把一次动作拆成两次。
/// 这与文件树点文件的行为一致，也与任务书「点击某条结果 → 打开那个文件 → 跳转」的
/// 字面要求一致。
///
/// `index` 已经是**结果集里的绝对下标**（`results::Layout::row_at` 加过 `first_row`），
/// 所以这里不需要再做任何偏移换算 —— 那是「点了 A 跳去 B」这类 bug 的标准入口。
fn results_click(hwnd: HWND, run: &mut WindowRun, index: usize) {
    if let Some(state) = run.results.as_mut() {
        state.selected = Some(index);
    }
    results_confirm(hwnd, run);
}

/// 查 `PDC_DEBUG_RESULTS=1`（结果缓存一次）。
fn results_debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("PDC_DEBUG_RESULTS").is_ok_and(|v| v == "1"))
}

/// **批次 3.2**：把后台**流式**结果的最新一批收进界面（消息循环每轮调）。
///
/// # 为什么它与 `poll_chain` 不同 —— 它是「拉」，不是「收」
///
/// `chain` 的结果是**一次性**的：后台线程写满一个槽，主线程 `take` 走就完了。
/// 项目搜索的结果是**长出来的**：后台线程每隔一个文件就 `publish` 一批。若也
/// 走「槽 + take」，主线程就只能拿到最后一份 —— 而这一条验收要的恰恰是
/// **首结果一出现就出现在界面上**。
///
/// 所以这里不 `take` 任何东西：它只是「看一眼共享的那份 `List` 变了没有」，
/// 变了就重算一屏。判据是 `len()`（命中条数）+ `state()`（状态）——
/// 两个值任一变过就刷新。
///
/// # 代价
///
/// 每轮一次 `Mutex::lock` + 两个字段读，未争用时是几十纳秒。与 `poll_save` /
/// `poll_search` 同一条形状（那两条也是每轮都查一次无争用的锁）。
///
/// # 返回值
///
/// `true` 表示「这一轮界面确实变了」（诊断用；与 `poll_save` 同一形状）。
pub fn poll_results(hwnd: HWND, run: &mut WindowRun) -> bool {
    // 关键的一步：**先**看窗口过程置的那个原子（`take_quick_ready`）—— 与
    // `poll_quick_ready` 共用同一个事件位（后台线程用 `WM_PDC_QUICK_READY` 通知，
    // 两者不可能同时开着：它们的结果写进不同的字段，而 `take` 是 `swap(false)`）。
    let Some(state) = run.results.as_ref() else {
        return false;
    };
    let (len, list_state) = {
        let guard = state.list.lock().unwrap_or_else(|e| e.into_inner());
        (crate::results::rows_to_count(&guard), guard.state())
    };
    // 上一帧画出去的条数与状态存在 `results_last_layout` 里不可靠（它是几何），
    // 所以用一个进程级的 `OnceCell`? 不 —— 用 `AppState::results` 那个镜像：
    // 它的 `rows.len()` 与 `state` 就是「上一帧画了什么」。
    let (prev_rows, prev_state) = with_cell(|c| {
        c.state
            .as_ref()
            .and_then(|s| s.results.as_ref())
            .map(|p| (p.rows.len(), p.state))
            .unwrap_or((usize::MAX, list_state))
    });
    // 状态变了就一定要重画（「正在搜索」→「扫完了」/「已取消」只在页脚上体现）。
    let changed = prev_rows != len || prev_state != list_state;
    if !changed {
        return false;
    }
    refresh_results(hwnd, run);
    invalidate(hwnd, DirtyRegion::body_only());
    true
}

/// **批次 3.2**：结果列表上移/下移一格（`↑` / `↓`）。
///
/// # 三条规则（都在这里，不在别处）
///
/// 1. **没有选中项时 `↓` 选第一条、`↑` 选最后一条** —— 用户按方向键的意思是
///    「开始逐条看」，而不是「从第 0 条往前挪一格」（后者会得到「什么都没选中」）。
/// 2. **不环绕**（与 `quickopen::Overlay` 相反）。浮层的候选只有 12 条、用户
///    连按 `↓` 越过末尾时期望回到第一条；结果列表可能有几千条，环绕会让
///    「到头了」和「回到开头」变成同一个动作 —— 而那是一个**很长**的跳转。
/// 3. **选中项离开可见窗口时把窗口跟过去**（`follow`）：用户按 `↓` 时必须看得见
///    自己选到了哪一条。
fn results_select(hwnd: HWND, run: &mut WindowRun, delta: i32) {
    let Some(state) = run.results.as_mut() else {
        return;
    };
    let count = {
        let guard = state.list.lock().unwrap_or_else(|e| e.into_inner());
        crate::results::rows_to_count(&guard)
    };
    if count == 0 {
        return;
    }
    let next = match state.selected {
        None if delta > 0 => 0,
        None => count - 1,
        Some(i) if delta > 0 => (i + 1).min(count - 1),
        Some(i) => i.saturating_sub(1),
    };
    state.selected = Some(next);
    // `follow`：让顶行跟上去，使 `next` 落在可见窗口里。窗口高度由 `refresh_results`
    // 算（它才知道客户区），所以这里只做一个**保守**的推法：选中的跑到顶行上方
    // 或底行之外时把 `scroll` 挪到它。`refresh_results` 随后会再夹一次。
    let capacity = results_capacity(hwnd);
    if next < state.scroll {
        state.scroll = next;
    } else if next >= state.scroll + capacity.max(1) {
        state.scroll = next + 1 - capacity.max(1);
    }
    refresh_results(hwnd, run);
    invalidate(hwnd, DirtyRegion::body_only());
}

/// 结果列表滚一格（`PageUp` / `PageDown` / 滚轮）。
///
/// 与 [`results_select`] 分开：滚动**不动**选中项（滚动是「看看下面有什么」，
/// 选中是「我要这一条」）。这与 `TreeScroll` / `ScrollRequest` 的分工同一条纪律。
fn results_scroll(hwnd: HWND, run: &mut WindowRun, lines: i32) {
    let Some(state) = run.results.as_mut() else {
        return;
    };
    let capacity = results_capacity(hwnd);
    let count = {
        let guard = state.list.lock().unwrap_or_else(|e| e.into_inner());
        crate::results::rows_to_count(&guard)
    };
    // 一“格”= 一屏的 3/4（与滚轮一格同一量级），一“页”= 一屏。
    let step = if lines.abs() >= 1 && lines.unsigned_abs() == 1 {
        capacity.max(1)
    } else {
        (capacity * 3 / 4).max(1)
    };
    let by = step.saturating_mul(lines.unsigned_abs() as usize);
    let max_scroll = count.saturating_sub(capacity.max(1));
    state.scroll = if lines > 0 {
        (state.scroll + by).min(max_scroll)
    } else {
        state.scroll.saturating_sub(by)
    };
    refresh_results(hwnd, run);
    invalidate(hwnd, DirtyRegion::body_only());
}

/// 结果列表这一帧能放几行（`refresh_results` 与键盘滚动共用）。
fn results_capacity(hwnd: HWND) -> usize {
    let (_, h) = client_size(hwnd);
    let scale = projectdocs_platform::dpi_scale(hwnd);
    let status_h = view::scaled_status_bar_height(scale);
    let header_h = view::scaled_line_height(scale);
    let footer_h = view::scaled_line_height(scale);
    let row_h = view::scaled_line_height(scale).max(1);
    panel_rows(h, status_h, chrome_top(), header_h, footer_h, row_h).max(1)
}

/// **批次 3.2**：打开选中的那一条结果（`Enter` / 点击之后调）。
///
/// # 它复用**一条**既有路径，而不是新开一条
///
/// ```text
/// 结果列表点中第 N 条
///   → results::List::navigation(N)   ← 纯逻辑（绝对路径 + 0 基行号 + 命中区间）
///   → app::open_into_window(…)       ← 批次 1 的打开路径（已开着的就直接切过去）
///   → app::apply_scroll(ToLine)      ← **与 Ctrl+G / 文件:行 / 命令行 同一条**
///   → 选中命中（anchor/head）        ← 见下：这一步**不能**省
/// ```
///
/// # 为什么「选中命中」必须显式做
///
/// 前几批的 `ToLine` 之所以够用，是因为**光标已经在那儿了**：`Ctrl+G` 与
/// `文件:行` 都先走 `apply_edit(Move)` 把光标摆到目标行，再 `apply_scroll` 滚过去。
/// 而 `apply_scroll` **不动光标**（它的文档从头到尾没说过它会）。所以若这里也只调
/// `ToLine`：
///
/// - 跨文件：`open_into_window` 建的新缓冲光标在**首屏顶行**，`ToLine` 只把视口
///   滚过去 —— 用户看到的是「跳到了那一行附近，但光标在原地」，按一次方向键
///   视口就**跳回来**了；
/// - 同文件（点自己已经打开的那个文件的第 120 行）：`activate_document` 什么都不
///   改，光标停在用户原来的位置，`ToLine` 滚过去之后同样的倒退会发生。
///
/// 所以本函数在 `ToLine` **之后**把光标摆到命中起点、并把选区扩到命中终点。
/// 那不是「第四条跳转路径」：行号仍然只由 `ToLine` 决定（`scroll::jump_to_line`
/// 负责夹到末行），这里补的是「选区的两头」，一个 `apply_scroll` 从未承担过的
/// 职责。
///
/// # 顺序：先滚动、后摆光标
///
/// 反过来（先摆光标再滚动）也能得到同样的终态，但中间那一帧会画成「视口还在旧
/// 位置、光标在新位置」—— 若光标在视口之外，`view` 的选区行计算会算出一片
/// 空。先滚动让视口**已经**在目标行上，光标落进去才是一次有效的绘制。
fn results_confirm(hwnd: HWND, run: &mut WindowRun) {
    let Some(selected) = run.results.as_ref().and_then(|s| s.selected) else {
        // 没有选中项：`Enter` 什么都不做（不是关掉 —— 用户可能还没按过方向键）。
        // 与 `open_selected_quick_file` 的「没有候选时 `Enter` 不关浮层」同一条判断。
        return;
    };
    // ① 导航信息（纯逻辑，一次加锁）。
    let nav = {
        let Some(state) = run.results.as_ref() else {
            return;
        };
        let guard = state.list.lock().unwrap_or_else(|e| e.into_inner());
        guard.navigation(selected)
    };
    let Some(nav) = nav else {
        // 结果集里没有这一条（点击坐标来自上一帧，扫描换了词）：什么都不做。
        return;
    };
    let path = nav.path.to_string_lossy().into_owned();
    // 只读口径与侧边栏 / 快速打开**完全相同**（用户在只读会话里不给第二个文件
    // 写入能力）。
    let readonly = run
        .documents
        .active()
        .and_then(|b| b.editing.as_ref())
        .is_some_and(|e| e.editor.readonly);
    // ② 打开（已开着就切过去）+ 滚到那一行 —— **与 `Ctrl+G` 同一条路径**。
    open_into_window(hwnd, run, &path, readonly, true, None, true);
    apply_scroll(hwnd, run, crate::scroll::ScrollRequest::ToLine(nav.line));
    // ③ 把光标摆到命中上（见本函数文档的「为什么必须显式做」）。
    select_result_hit(hwnd, run, &nav);
    if results_debug() {
        eprintln!(
            "results: goto {}:{} (offset {} len {})",
            path,
            nav.line + 1,
            nav.offset,
            nav.needle_len
        );
    }
}

/// 把（已经打开的）当前缓冲的光标摆到 [`crate::results::Nav`] 指的那一处命中上。
///
/// 只动 `Caret` 的两头（`anchor` / `head`）与一次重绘 —— 不改文档、不进撤销栈
/// （`Caret` 是纯几何状态，见 `caret` 模块的文档；`Editor::move_to` 那一条会
/// `break_undo_batch`，而我们连那个都不需要：用户没在编辑）。
fn select_result_hit(hwnd: HWND, run: &mut WindowRun, nav: &crate::results::Nav) {
    let Some(buf) = run.documents.active_mut() else {
        return;
    };
    let Some(doc) = buf.opened.doc.as_mut() else {
        return;
    };
    let Some(start) = doc.offset_of_line(nav.line) else {
        return;
    };
    // 那一行的长度：用 `read_range` 读到行尾（最多 `ROW_READ`，与预览同一个上界）。
    let want = doc
        .len()
        .saturating_sub(start)
        .min(u64::from(crate::caret::ROW_READ)) as u32;
    let bytes = doc.read_range(start, want).unwrap_or_default();
    let line_len = bytes
        .iter()
        .position(|b| *b == b'\n')
        .unwrap_or(bytes.len()) as u64;
    let (anchor, head) = nav.selection(start, line_len);
    let Some(editing) = buf.editing.as_mut() else {
        // 没有可编辑的文档（打开失败 / 二进制档）：视口已经滚过去了，光标不存在。
        // 不假装成功 —— 与 `apply_scroll` 在没有 `doc` 时直接返回同一条纪律。
        return;
    };
    editing.editor.caret.anchor = anchor;
    editing.editor.caret.head = head;
    // 目标列作废：下一次上下移动要按新的位置重新取列（`Caret::goal` 的文档）。
    editing.editor.caret.goal = None;
    // 滚过去之后视口可能又要跟着光标调一次（光标在末行时 `ToLine` 已经把视口
    // 挪到「能看到它」的地方；这里不再滚，避免把用户的视口再推到别处）。
    //
    // # 为什么走 `refollow` 而不是自己重排一屏
    //
    // 「光标动了之后重排 + 重算选区行 + 重算光标像素」是**一条**路径（`refollow`），
    // 打字、方向键、`Ctrl+G` 全都走它。这里手写一遍就会得到第二份「光标 → 选区行」
    // 的换算 —— 而那正是 `view::draw_frame` 里最容易偏一行的东西。
    //
    // 它的 `edit_us` 参数只是诊断（`PDC_DEBUG_EDIT`）；本次没有编辑，所以传 0。
    let _ = hwnd;
    refollow(hwnd, run, 0);
    invalidate(hwnd, DirtyRegion::body_only());
}

/// 跑一次完整的窗口启动：建窗 →（映射）→ 显示 → 首帧 → 提交。
///
/// `chrome` 是这一层解析好的模式（命令行已优先于环境变量，见 `chrome_mode`）。
pub fn run_window(
    title: &str,
    layer: Layer,
    readonly: bool,
    index_enabled: bool,
    manual_tier: Option<projectdocs_text::Tier>,
    path: &str,
    chrome: crate::chrome_mode::ChromeMode,
    trace: &mut StartupTrace,
) -> Result<WindowRun, String> {
    // ── ① DPI 感知 ──────────────────────────────────────────────────────
    // SPEC §7.1：这一步是「不枚举」的前置条件。必须在建任何窗口之前、全进程只生效一次；
    // 失败只可能因为「已经设过」或「系统太老」，两者都不该挡住启动。
    let dpi_ok = projectdocs_platform::enable_per_monitor_v2();
    trace.mark(TRACE_DPI_AWARE);

    // ── ①.5 阶段六批次 1：把 chrome 模式写进进程级 atomic ────────────────
    //
    // # 为什么必须在建窗**之前**
    //
    // `WM_NCCALCSIZE` 在 `CreateWindowExW` **期间**就到，而它要靠这个模式决定
    // 「客户区覆盖多大」。建窗后才写就晚了 —— 系统已经按旧答案算过 NC 区。
    //
    // # 为什么不是 `AppState`
    //
    // 状态对象要到第一次 `set_content` 才建出来（见那里的注释）。所以这里的顺序是
    // 「先 atomic，后 `AppState`」——`set_content` 建状态时从 atomic 取一次。
    CHROME_MODE.store(
        chrome_mode_to_u8(chrome),
        std::sync::atomic::Ordering::Relaxed,
    );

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
    //
    // **阶段六批次 1**：样式由 `chrome` 决定。`modern` 去掉 `WS_CAPTION` 换成
    // `WS_POPUP | WS_THICKFRAME | …`（配方见 `WindowStyle` 的文档与批次 0 成果）。
    let hwnd = projectdocs_platform::create_window_with_style(&class, title, chrome.window_style())
        .map_err(|e| format!("创建窗口失败：{e}"))?;
    trace.mark(TRACE_WINDOW_CREATED);
    // **E14**：恢复上次窗口位置（在 Show 之前，避免用户看到窗口跳一下）。
    if remember_geometry() {
        restore_window_geometry(hwnd);
    }
    // **E10**：接受拖文件进窗口。
    projectdocs_platform::accept_dropped_files(hwnd);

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

    // ── **输入法（TSF）**：把这个线程变成 TSF 线程 ──────────────────────
    //
    // 位置在 `set_window_proc` **之后**、`ShowWindow` **之前**：焦点消息（以及输入法
    // 的上下文激活）都是显示之后才来的，所以这里建会话正好赶在它们前面。
    //
    // 失败不回滚任何东西：`init` 返回 `false` 时整个 `tsf` 模块保持「没启用」，
    // 按键照旧走 `WM_KEYDOWN`/`WM_CHAR`（CUAS 那条老路，微软拼音可用）。
    // 所以这是一个**纯增益**的接线点：成功了多支持一类输入法，失败了与今天一模一样。
    crate::tsf::set_caret_provider(current_caret_screen_rect);
    let _ = crate::tsf::init(hwnd.0 as isize);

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
            let mut r = open_file_indexed(path, readonly, rows, index_enabled, manual_tier, trace);
            // **1.1d**：`Auto` 换行要等窗口度量出来才能定列宽 —— 在首帧之前补上。
            apply_wrap_preference(hwnd, &mut r);
            set_content(&r, t1_hint_ms());
            note_toolbar_path(hwnd, path);
            // **P8**：首屏颜色。必须在**首帧之前**算好 —— 否则第一帧是灰的，
            // 而用户看到的第一个画面就是「没有高亮」（然后第二帧才变色，闪一下）。
            //
            // 这一段是**打开路径上唯一新增的工作**：一次 128 KiB 读取（就是
            // `set_content` 刚存进 `viewport` 的那些行）加几十微秒的状态机。
            // `benches/open` 的 `total_us` 在守「打开仍是 ~200 µs」。
            highlight_first_screen(&mut r);
            // ── ⑤ ShowWindow ──────────────────────────────────────────
            projectdocs_platform::show(hwnd);
            trace.mark(TRACE_WINDOW_SHOWN);
            // **阶段六批次 1**：`modern` 必须在 `ShowWindow` **之后**补一次
            // `SWP_FRAMECHANGED` —— 否则系统会按 `WS_THICKFRAME` 把客户区重算成
            // 「整窗 − 边框」，自绘标题栏就白做了。见 `WindowStyle::needs_frame_recalc`。
            if chrome.window_style().needs_frame_recalc() {
                projectdocs_platform::recalc_frame(hwnd);
            }
            r
        }
        Layer::Lazy => {
            // ── ⑤ ShowWindow（先显示，此时还不知道文件是什么）──────────
            // 装一个明确的「正在读取」状态：Show 会**同步**派发一次 WM_PAINT，
            // 若状态为空就成了一次空帧。
            // R7：还不知道档位（文件还没读）→ 末段省略，而不是显示 `[]`。
            set_message(
                view::status_text("正在读取…", 0, None, None),
                view::to_wide("正在打开…"),
            );
            projectdocs_platform::show(hwnd);
            trace.mark(TRACE_WINDOW_SHOWN);
            // **阶段六批次 1**：同 Eager 分支 —— `modern` 在显示之后补一次 frame 重算。
            if chrome.window_style().needs_frame_recalc() {
                projectdocs_platform::recalc_frame(hwnd);
            }

            // ── ④ 映射 + 建 Document（在可见之后）──────────────────────
            let mut r = open_file_indexed(path, readonly, rows, index_enabled, manual_tier, trace);
            // **1.1d**：首帧之前套上换行（同 Eager 分支）。
            apply_wrap_preference(hwnd, &mut r);
            // 首帧在下面才发生（repaint_now），所以这里换真实内容仍然公平：
            // 两种顺序的「首帧」画的都是真实内容。
            set_content(&r, t1_hint_ms());
            note_toolbar_path(hwnd, path);
            highlight_first_screen(&mut r);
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
            c.first_stats.clone().unwrap_or_default(),
            // 「真的画了」的判据：状态栏被 GDI 接受**且**正文本至少画了一行。
            // 只判状态栏不足以证明正文渲染成功（R2 时正文只有一行自检文字）。
            c.first_stats
                .as_ref()
                .is_some_and(|s| s.status_units > 0 && (s.text_rows > 0 || !s.filled)),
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

    // ── 阶段六批次 1c（问题 1 的后半）：去掉「来自 Internet」标记 ──────────
    //
    // # 为什么在这里（首帧之后），不在 `main` 开头
    //
    // 一次文件系统写，几微秒 —— 但它与「画出第一帧」毫无关系，而 T1 预算只有
    // 60 ms。放到这里，T1 一个纳秒都不受影响。
    //
    // # 为什么值得做
    //
    // 双击启动时那个「打开文件 - 安全警告 / 发布者：未知发布者」是文件的
    // `Zone.Identifier` 数据流引起的（详见 `crate::motw`）。删掉它之后，
    // **下一次**双击不再弹 —— 也就是用户第二次起就再也不会看到它。
    // 第一次拦不住：那个对话框在**程序被创建之前**就已经弹了。
    //
    // 失败一律静默（只读介质、非 NTFS、权限不足）：这一条只影响「下次还问不问」，
    // 不该让任何一次启动失败。
    let _ = crate::motw::strip_self();

    // ── P4b：建编辑器 ────────────────────────────────────────────────
    //
    // 光标落在**命令行指定的位置**（`文件:行:列` / `--goto-line`）—— 也就是
    // 视口顶行的行首。打开失败 / 二进制档不给编辑器（按键路径因此整体不生效，
    // 而不是「能按键但什么都不会发生」）。
    let mut opened = opened;
    let editing = build_editing(&mut opened, readonly);

    // **P8**：高亮的两个输入在缓冲被移进容器**之前**取出来 —— 其实现在已经不需要
    // 「提前取」了（`Buffer::new` 自己从 `opened` 里取 `lang` / `tier`），
    // 这里保留的是**同一条口径**：语言取 `conformance.lang`（与缩进、高亮同源），
    // 档位取打开时定下的那一个。
    //
    // **批次 1.1**：单文档路径等价于 `Documents::single(Buffer::new(..))` ——
    // 一个缓冲、`active = 0`、没有待重建标记。行为与上一版逐字节一致。
    let buffer = crate::documents::Buffer::new(opened, editing, std::path::PathBuf::from(path));
    // **P2**：滚轮行数与光标闪烁要在**首帧之前**就位（第一格滚轮就得按用户的设置
    // 走）。计划允许「首帧前只读一个小文件」：这里读一次 `settings.txt`（≤ 64 KiB，
    // 见 `settings::load` 的上限），不扫目录、不碰最近文件。
    let prefs = startup_prefs();
    let _ = RUNTIME_PREFS.set(prefs.clone());
    // **P2**：状态栏显隐是重启项（`Apply::Restart`）—— 在首帧前装一次，
    // 之后所有 `scaled_status_bar_height` 的调用点自然一致。
    view::set_show_status_bar(prefs.show_status_bar);
    // **P2**：滚动条宽度同样首帧即生效（绘制侧每帧读它）。
    view::set_scrollbar_width(prefs.scrollbar_width);
    // **P2**：正文字号 / 行高同样首帧即生效（字体在每帧 `Resources::new` 里建）。
    view::set_font_metrics(view::FontMetrics {
        family: prefs.font_family,
        size_px: prefs.font_size,
        line_height_px: prefs.font_line_height,
    });
    // **P3**：新开 / 新建缓冲的默认保存格式。
    crate::save_format::set_defaults(prefs.save);
    // **P3**：备份两项在首帧之前就位（之后的退出与提示都用它们）。
    set_backup_on_exit(prefs.backup_on_exit);
    crate::recovery::set_stale_days(prefs.backup_keep_days);
    // **P3**：保存前整理开关（下一次 Ctrl+S / 另存为就按它走）。
    crate::save_format::set_cleanup(prefs.cleanup);
    // **P4**：最近文件条数 / 切回窗口刷新文件树。
    crate::recent::set_max_entries(prefs.recent_max);
    set_tree_refresh_on_activate(prefs.tree_refresh_on_activate);
    // **P4**：新搜索默认值。
    crate::search_panel::set_defaults(prefs.search_defaults);
    crate::tabbar::set_close_buttons(prefs.close_buttons);
    crate::filetree::set_panel_width(prefs.sidebar_width);
    crate::preview::set_panel_width(prefs.preview_width);
    crate::preview::set_sync_scroll(prefs.preview_sync_scroll);
    crate::search_panel::set_max_hits(prefs.search_max_hits);
    crate::tabbar::set_show_single(prefs.show_single);
    crate::tabbar::set_max_visible(prefs.max_visible_tabs);
    set_remember_geometry(prefs.remember_geometry);
    set_restore_session(prefs.restore_session);
    crate::results::set_context_lines(prefs.results_context_lines);
    crate::chain::set_max_files_scanned(prefs.project_max_files);
    crate::chain::set_max_bytes_per_file_mb(prefs.project_max_bytes_mb);
    crate::traverse::set_respect_gitignore(prefs.respect_gitignore);
    crate::outline::set_max_bytes_mb(prefs.outline_max_bytes_mb);
    crate::filetree::set_show_hidden(prefs.show_hidden);
    crate::keymap::set_custom(&prefs.keymap_custom);
    crate::keymap::set_preset(crate::keymap::Preset::from_key(prefs.keymap_preset));
    let mut run = WindowRun {
        hwnd,
        documents: crate::documents::Documents::single(buffer),
        layer,
        // **阶段六批次 1**：模式在进程生命周期里不变，这里存一份权威值。
        chrome,
        dpi_ok,
        wheel_lines: prefs.wheel_lines,
        caret_blink_ms: prefs.caret_blink_ms,
        painted,
        first_frame,
        committed,
        index_timer: timer,
        caret_timer: Timer::every(hwnd, CARET_TIMER_ID, prefs.caret_blink_ms),
        autosave_mode: prefs.autosave_mode,
        autosave_ms: prefs.autosave_ms,
        autosave_timer: None,
        title_base: title.to_string(),
        title_shown: String::new(),
        asking_close: false,
        quit_after_save: false,
        force_quit: false,
        reload_confirm: false,
        block_anchor: None,
        backup_found: None,
        search: None,
        last_search: None,
        // **批次 2.2**：启动时**没有**快速打开（连一份空清单都没建）——
        // 与 2.1 的 `tree: None` 同一条形状：一个 `None` 值，零次 IO。
        quick: None,
        palette: None,
        // **批次 3.2**：启动时**没有**项目搜索结果（连一份空结果集都没建）——
        // 一个 None 值，零次 IO（open_results 是唯一给它赋值的入口）。
        results: None,
        // **批次 4.1**：启动时**没有**大纲（连 `outline::read_file` 都没调）——
        // 与 `tree` / `results` 同一条形状：一个 `None` 值，零次 IO。
        // `main::tests::the_startup_path_never_reads_anything_for_the_outline` 钉住它。
        outline: None,
        outline_dirty: false,
        // **批次 4.3**：启动时**没有**预览 —— 一次 `read_range` 都没发过。
        // `main::tests::the_startup_path_never_reads_anything_for_the_preview` 钉住它。
        preview: None,
        // **P1**：启动时**没有**设置页 —— `settings.txt` 一次都没读过
        // （那一读发生在 `open_settings`，即用户按 `Ctrl+,` 之后）。
        settings: None,
        // **P2**：写通道同样只在页面打开时存在。
        settings_store: None,
        closing_tab: None,
        close_session: None,
        close_tab_after_save: None,
        asking_ctx: None,
        // **批次 2.1**：启动时**没有**文件树（连 `Tree::new` 都没调）——
        // 这是铁律 2 在代码上的形状：一个 `None` 值，零次 IO。
        tree: None,
        tree_scroll: 0,
        sidebar_open: false,
        // **批次 2.4**：启动时**没有**最近文件（连 `recent::load` 都没调）——
        // 与 `tree` / `quick` 同一条形状：一个 `None` 值，零次 IO。
        // `main::tests::the_startup_path_never_touches_the_recent_list` 钉住它。
        recent: None,
        recent_store: None,
        startup_recent_recorded: false,
    };
    // **空文档/首帧修复**：编辑器是在首帧之后才建的（T1 预算），所以首帧里
    // `caret_px` 还是 `None`。这里补算一次，并**异步**标脏 —— 用 `invalidate_later`
    // 而不是同步 `invalidate`，是为了不让这次补画进入 T3 的计时窗口。
    crate::crash::set_current_file(path);
    crate::crash::set_main_window(hwnd.0 as isize);
    let startup_len = run
        .documents
        .active()
        .and_then(|b| b.doc().map(|d| d.len()))
        .unwrap_or(0);
    crate::crash::breadcrumb("open.startup", startup_len, 0);
    prime_caret(hwnd, &mut run);
    invalidate_later(hwnd, DirtyRegion::body_only());
    Ok(run)
}

/// **批次 1.2**：往一个已经显示着的窗口里再开一个文件（`editor a.txt b.txt`
/// 的那半句）。
///
/// # 它为什么在 `run_window` **之后**、而不是它的一个参数
///
/// 见 `run_window` 的文档：T1 只量第一个文件。三条理由（T1 预算、`StartupTrace`
/// 只有一条时间线、失败要隔离）都指向同一件事 —— 第二个及之后的文件**不是
/// 启动路径的一部分**。
///
/// 于是调用顺序是：
///
/// ```text
/// run_window(第一个)          → 窗口已显示、首帧已提交、T1 已打点
///   ↓
/// open_into_window(第二个)     ← 本函数（可以调 0..N 次）
///   ↓
/// 进消息循环
/// ```
///
/// # 它做的事
///
/// | # | 动作 | 为什么 |
/// |---|---|---|
/// | ① | 已经在开着就**切过去**（按全路径判） | `editor a.txt a.txt` 不该出现两个 a.txt 标签 —— 而且它们的 `Document` 会各自映射同一文件，谁保存都覆盖谁 |
/// | ② | 否则 `open_file_indexed` + 建 `Editing` | 与 `run_window` 里那一段**同一套**参数（只读 / 索引 / 档位都由命令行给） |
/// | ③ | `Documents::push` | 新缓冲变成 `active`（语义已由 1.1 定好） |
/// | ④ | `rebuild_after_switch` | 标题、正文、颜色、标签栏全部跟着当前文档重建 |
///
/// # 打开失败也照样进容器
///
/// `Documents` 的 I1 允许「打开失败的空缓冲」（`a_failed_open_is_still_a_buffer`
/// 钉住它），而这里刻意沿用：`editor a.txt 不存在.txt` 的用户期望是
/// **看到两个标签**，其中一个说明打不开 —— 而不是「第二个文件被静默忽略」。
/// 那正是本次改动要修掉的那句提示的问题。
///
/// # 返回值
///
/// `true` = 容器里多了一个（或切到了已存在的那个）；`false` = 没有变化。
/// **D04**：新建一个临时无标题文档。
fn new_untitled(hwnd: HWND, run: &mut WindowRun) {
    static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = format!("ProjectDocs-untitled-{}-{n}.txt", std::process::id());
    let mut dirs = vec![std::env::temp_dir()];
    if let Some(parent) = run
        .documents
        .active()
        .and_then(|b| b.path().parent())
        .map(|p| p.to_path_buf())
    {
        dirs.push(parent);
    }
    dirs.push(
        std::env::current_dir()
            .unwrap_or_else(|_| std::path::PathBuf::from("."))
            .join(".pdc-tmp"),
    );
    let mut written = None;
    for dir in dirs {
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(&name);
        if std::fs::write(&path, b"").is_ok() {
            written = Some(path);
            break;
        }
    }
    let Some(path) = written else {
        set_save_status(Some("新建文档失败：临时目录不可写".into()));
        invalidate(hwnd, DirtyRegion::status_only());
        return;
    };
    if !open_into_window(hwnd, run, &path.to_string_lossy(), false, true, None, false) {
        return;
    }
    if let Some(buf) = run.documents.active_mut() {
        buf.set_untitled(true);
    }
    run.title_base = "ProjectDocs — 无标题".to_string();
    refresh_title(hwnd, run);
    refresh_tabs(run);
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.status_parts.file_name = "无标题".to_string();
        }
    });
    set_save_status(Some("已新建临时文档（保存时请另存为）".into()));
    update_status_position(hwnd, run);
    invalidate(hwnd, DirtyRegion::whole());
}

/// **D03**：File > Open / Ctrl+O。系统对话框返回路径后走已有的 `open_into_window`。
fn open_file_dialog(hwnd: HWND, run: &mut WindowRun) {
    if run.asking_close || run.close_session.is_some() {
        return;
    }
    // 系统对话框跑自己的消息循环：主线程不会经过我们的泵，心跳自然不动。
    // 这是**唯一**合法的长阻塞，必须显式豁免看门狗（否则 20 秒后误报「卡死」）。
    let _pause = crate::crash::pause_watchdog();
    let Some(path) = projectdocs_platform::open_file_dialog(hwnd) else {
        return;
    };
    let _ = open_into_window(
        hwnd,
        run,
        &path.to_string_lossy(),
        false,
        true,
        None,
        true,
    );
}

pub fn open_into_window(
    hwnd: HWND,
    run: &mut WindowRun,
    path: &str,
    readonly: bool,
    index_enabled: bool,
    manual_tier: Option<projectdocs_text::Tier>,
    record_recent: bool,
) -> bool {
    let target = std::path::PathBuf::from(path);
    // ① 已经开着：切过去。判据用**全路径相等**（`Documents::position_of` 的语义）。
    //
    // 为什么不做「路径规范化之后比较」（`\\?\` 前缀、`..`、大小写）：那要一次
    // 文件系统调用（`GetFinalPathNameByHandle`），而这条路径在启动时对每个
    // 多余文件跑一次。命令行给的两个路径字面相同是常态，字面不同而指向同一文件
    // 是少数 —— 少数的那种会得到两个标签（各自的 `Document` 映射同一个文件，
    // 保存时以最后写的为准，与「同一文件在别的编辑器里开两次」同一个行为）。
    if let Some(i) = run.documents.position_of(&target) {
        // **批次 2.4**：已经开着也算「最近用过它」—— 切过去之后把它提到第一位。
        //
        // 判据不是「开了一个新标签」而是「用户现在在用它」：从文件树点一个
        // 已开着的文件、从快速打开切到一个已开着的标签，都是「我最近在弄这个」。
        // 不记的话，那个文件只会在**第一次**打开那一刻留在列表里，之后被
        // 别的条目一路挤到第 30 位之后。
        let moved = activate_document(hwnd, run, i);
        if moved && record_recent {
            record_recent_file(run, Some(target.as_path()));
        }
        return moved;
    }
    // ② 打开。行数与 `run_window` 用的是**同一个**估算：这个文件的首屏排版
    // 不参与 T1，所以它用什么行数都不影响任何预算；用同一个数是为了让
    // 「第一个文件」与「后续文件」在视觉上有一样多的行。
    //
    // `StartupTrace` 需要一份：这个函数的签名要求 `&mut`，而这里**必须**给一个
    // 一次性的。为什么不复用 `run` 的那条时间线 —— 见 `run_window` 的文档。
    // 这一行是本函数唯一一次为「不参与 T1」付出的代价：一次 `Instant::now()`。
    let (_, ch) = client_size(hwnd);
    let scale = projectdocs_platform::dpi_scale(hwnd);
    let rows = projectdocs_text::visible_rows(
        ch - view::scaled_status_bar_height(scale).min(ch),
        view::scaled_line_height(scale),
    ) + 2;
    let mut throwaway = StartupTrace::new(std::time::Instant::now());
    let mut opened = open_file_indexed(
        path,
        readonly,
        rows,
        index_enabled,
        manual_tier,
        &mut throwaway,
    );
    // **1.1d**：新开的标签也跟随会话偏好（`Auto` 用当前窗口列数）。
    apply_wrap_preference(hwnd, &mut opened);
    highlight_first_screen(&mut opened);
    // ③ `Editing` 的建法与 `run_window` 里那一段**逐条相同**（语言 → 缩进策略、
    // 换行风格 → `eol`、起点 → 首屏顶行**行首**的偏移）。
    //
    // **阶段四 §3**：起点那一项已经收敛到 `start_of_view_top`，两处**只此一份**；
    // `eol` 与 `indent` 两段仍是同样的形状写在两处 —— 它们各自只有三五行、
    // 且不便宜共享（`run_window` 那一侧还要在文档里解释「为什么是这三行」）。
    // 「必须一起改」这条警告因此只剩它们两条，起点不在其中了。
    let editing = if opened.error.is_none() && opened.doc.is_some() {
        let eol: &'static [u8] = match opened.conformance.as_ref().map(|c| c.eol) {
            Some(projectdocs_text::eol::Eol::Crlf) => b"\r\n",
            Some(projectdocs_text::eol::Eol::Cr) => b"\r",
            _ => b"\n",
        };
        // **T3 修复（阶段四 §3）**：与 `run_window` 的「P4b：建编辑器」那一节
        // **同一个** `start_of_view_top` —— 这里曾经是那段逻辑的第二份手抄副本
        // （注释写着「必须一起改」）。现在只有一份实现，分叉在结构上不可能发生。
        let start = start_of_view_top(&mut opened);
        let lang = opened
            .conformance
            .as_ref()
            .map_or(projectdocs_text::Lang::PlainText, |c| c.lang);
        let indent = crate::indent::Prefs::from_env().style(lang);
        Some(Editing {
            editor: crate::editor::Editor::new(start, eol, readonly),
            last_reflow_us: 0,
            indent,
        })
    } else {
        None
    };
    // ④ 进容器并切过去。`push` 已经把 `active` 指到新的这一个（1.1 的语义），
    // 所以重建要的是「切换之后」的那一半 —— 与 `Ctrl+Tab` 同一个入口。
    //
    // **批次 2.4**：`target` 在 `push` 里被**移走**了（`Buffer::new` 收所有权），
    // 所以那条「最近文件」的记录在 `push` **之前**就取好 —— 它就是同一个值。
    let recorded = target.clone();
    run.documents.push(crate::documents::Buffer::new(
        opened,
        editing,
        target,
    ));
    // **批次 2.4（FR-6.3）**：记一次「最近打开过这个文件」。
    //
    // # 为什么在这里、而不是在每个调用点
    //
    // 打开文件有五条入口（命令行的追加、文件树点击、快速打开、将来的命令面板）。
    // 逐条去记就必然有一条漏掉 —— 而漏掉的那条会让「最近文件」缺一个用户明明
    // 打开过的文件，且没有任何报错。放在这个唯一的落点之后，五条入口自动全都有。
    //
    // # 为什么它不碰启动路径
    //
    // 启动路径（`run_window` 的第一个文件）**不**走本函数 —— 它直接
    // `documents.push(..)`（见 `run_window` 的「建容器」那一节：T1 只量那个
    // 文件，而它连 `Buffer` 都是在首帧之后才进容器的）。于是这里的一次写盘只
    // 发生在用户**已经看到首帧之后**的打开动作上。
    //
    // # 记的是 `recorded`（`push` 之前取的 `target`），不是 `active()` 读回来的
    //
    // `target` 在 `push` 里被移走（`Buffer::new` 收所有权），所以这一行在 `push`
    // 之前就取好。用 `target` 而不是 `active()`：两者在本函数里指向同一个文件，
    // 但 `active()` 是容器内部状态 —— 而这条记录与被打开的文件**逐字相同**
    // 更好查（`PDC_DEBUG_RECENT=1` 那一行印出来的就是它）。
    if record_recent {
        record_recent_file(run, Some(recorded.as_path()));
    }
    rebuild_after_switch(hwnd, run);
    // **B14**：运行期打开一个带崩溃备份的文件，也要像启动时一样提示恢复；
    // 否则只有「启动时正好打开它」才能看到备份。
    offer_backup(hwnd, run);
    true
}

/// **阶段四 §3（T3 根因）**：`Editing` 的起点 = **视口顶行第一个字节**的偏移。
///
/// 调用方只有两个，而且是同一件事的两条入口：`run_window` 的「P4b：建编辑器」
/// 与 [`open_into_window`] 的 ③。
///
/// # 这里到底需要什么：`top_line`，不是「第 N 行的偏移」
///
/// # 为什么原来那一行要 1 秒
///
/// 原实现是 `doc.offset_of_line(view.top_line()).unwrap_or(0)`。听起来像一次查询，
/// 但 `Document` 的片段树里**每片的行数在打开后是未知的**（打开只切首屏那 64 KiB，
/// 从不数全文），而 `offset_of_line` 只能「按 I/O 数行」——于是它把整个文件扫一遍，
/// 才回答出一个「视口顶行从哪个字节开始」。1 GiB / 8.9M 行 ≈ **1,056,855 µs**
/// （实测，见 `research/phase-4/T3-INVESTIGATION.md` §2）。它在首帧提交**之后**，
/// 所以 T1 看不见它，T3 却整整多了一秒。
///
/// # 为什么这个查询在这里**恒等于 0**（四条互相独立的证据）
///
/// 「视口顶行」的唯一来源是 `TextView::top_line`（`OpenResult::view`），而它在
/// **打开路径上恒为 0** —— 这不是巧合，是打开路径只做了一件事：
///
/// 1. `open_file_indexed` 里 `view` 是 `TextView::new()`（`top_line = 0`，
///    `TextView::layout_from_at` 里 `self.top_line = first_line`），
/// 2. 然后只调一次 `load_first_screen` → `layout_from(base = 0, base_line = 0)`
///    → `layout_from_at(0, 0, skip = 0, …)`：`base_line = 0` 且 `skip == 0`，
///    所以 `top_line` 不会在「丢掉半行」那条分支里被 +1，
/// 3. 打开路径上没有任何 `load_window` / `locate_view`（那两个才是能把 `top_line`
///    搬到非 0 的入口），它们只在 `apply_scroll` / `refollow` 里出现，都在首帧之后，
/// 4. 于是 `Buffer::new(..)` 拿到的 `opened.view` 一定是刚打开那一刻的那一份：
///    `top_line == 0` → `offset_of_line(0) == Some(0)`，**与文件内容逐字节无关**
///    （空文档也一样：`offset_of_line(0)` 对空文档返回 `None`，而 `.unwrap_or(0)`
///    把它变成 0 —— 两条分支给出同一个 0）。
///
/// 第五件、也是最要紧的一件：**命令行定位不在这一刻**。`--goto-line` /
/// `--goto-end` / `文件:行:列` 在 `crates/shell/src/main.rs` 的 `run_with_title` 里
/// apply，位置是 `app::run_window(..)` **返回之后** —— 参数是 `&mut WindowRun`，
/// 那时 `Editing` 早就建好了，`apply_scroll` 走的是**先建编辑器、再滚动**的顺序
/// （`apply_scroll` 只写 `AppState::viewport` 与缓冲自己的 `view`，**不碰**光标）。
/// 所以「起点 = 0」与「用户从第 N 行开始看」并不矛盾：N 是后来才滚过去的。
///
/// `--goto-end` 是这里面唯一「可能想要非 0 起点」的那一个，它走的是
/// `jump_to_end`：从文件尾反向读 ≤ 64 KiB 找最后几行（`core::last_lines`），
/// **同样不碰光标**。所以它也不推翻这条前提。
///
/// # `open_into_window`（切标签 / 开额外文件）那条路径上同样恒为 0
///
/// 它调的是同一个 `open_file_indexed`，`opened.view` 是刚建好的那一份（上面
/// 1–4 条逐条适用）；「已开着就切过去」那一支**不建** `Editing`（`activate_document`
/// 走的是 `rebuild_after_switch`，那里只重装 `AppState`，不碰任何缓冲的编辑器）。
///
/// # 所以这里做了什么
///
/// 只看 `top_line`：为 0（打开路径的**唯一**情形）就直接给 0，一次字节都不读；
/// 不为 0 才回退到原来的查询。**保守**是有意的 —— 那一条分支今天走不到，但若将来
/// 有人让打开路径也从别处开始排版（例如「恢复上次的滚动位置」），它会**继续正确**，
/// 只是又变慢；而 `top_line == 0` 那一条是结构性的前提，不是巧合。
///
/// # 那个 `debug_assert!` 为什么不在本函数里
///
/// 它断言的是**打开路径**上的前提（`top_line == 0`），而本函数也是「视口真的
/// 不在第 0 行」时的回退入口 —— 断言放这里就会把「回退分支**能用**」这件事
/// 一起禁掉（`start_of_view_top_falls_back_when_the_view_top_is_not_zero`
/// 当场变红）。所以断言放在 `run_window` 的调用点：那条路径的 `view` 是
/// `open_file_indexed` 刚建好的，`top_line` 必须为 0；它红了就说明上面这段
/// 论证已经不成立，那时**该做的是回来重新论证**，而不是把断言删掉。
fn start_of_view_top(opened: &mut OpenResult) -> u64 {
    let top = opened.view.top_line();
    if top == 0 {
        return 0;
    }
    let doc = opened.doc.as_mut().expect("调用方已经判过 doc.is_some()");
    // 走到这里说明视口不在第 0 行：宁可慢，也不能给出一个错的起点。
    doc.offset_of_line(top).unwrap_or(0)
}

/// **批次 2.4（PLAN §4 / FR-6.3）**：把一个文件记进它所属工作区的最近文件。
///
/// # 它做的四件事（顺序不能反）
///
/// 1. **算工作区**（[`crate::recent::workspace_of`]）—— 纯字符串，零 IO；
/// 2. 若手上没有列表、或手上的列表属于**别的工作区**，读一次
///    （[`crate::recent::load`]：一个文件 + ≤30 次 `symlink_metadata`）；
/// 3. `touch` 一次（已在第一位就不算变）；
/// 4. 变了才写（[`crate::recent::write`]：一次 `tmp` + 一次 `rename`）。
///
/// # 为什么用「打开过的那个工作区」而不是「现在的工作区」
///
/// 用户在 `Ctrl+P` 浮层里从 A 目录打开了一个 B 目录的文件：那一次触碰该记在
/// **A**（因为那次快速打开的候选是从 A 读来的），而工作区在 `open_into_window`
/// 之后才变成 B。工作区在这里从**文件**重新算一次 —— 于是「记在哪」只由
/// 「打开了什么」决定，与「之前手上是谁」无关。
///
/// # 失败是静默的（NFR-3.1）
///
/// 写不进去（目录只读、盘满、`%LOCALAPPDATA%` 取不到）只意味着「这个文件下次
/// 不在最近列表里」。那不值得一条提示，更不值得打断一次打开。
/// `PDC_DEBUG_RECENT=1` 时打一行到 stderr（诊断用，不是给用户的）。
fn record_recent_file(run: &mut WindowRun, path: Option<&std::path::Path>) {
    let Some(path) = path.filter(|p| p.is_absolute()) else {
        return;
    };
    // **存储目录在这里取一次**，然后交给 `record_recent_in`。
    //
    // 生产路径上唯一的调用点就是这里。测试**不调**它（它要读 `%LOCALAPPDATA%`），
    // 而是调 `record_recent_in` 并传 `.pdc-tmp/` 下的沙箱目录 —— 与
    // `recovery` 的 `write` / `write_in` 同一条纪律。
    // **E04**：测试可注入目录；生产走 `%LOCALAPPDATA%`。
    let dir = run
        .recent_store
        .clone()
        .unwrap_or_else(crate::recent::recent_dir);
    record_recent_in(run, &dir, path);
}

/// **E04**：把启动文件补进最近列表。**必须在 T3 打点之后调用** —— 它要读写
/// 文件系统，放进启动路径会把 T3 从 ~65 ms 拉到 160 ms（实测回归）。
pub fn record_startup_recent(run: &mut WindowRun) {
    if run.startup_recent_recorded {
        return;
    }
    run.startup_recent_recorded = true;
    let path = run.documents.active().map(|b| b.path().to_path_buf());
    record_recent_file(run, path.as_deref());
}

/// [`record_recent_file`] 的内核：目录是参数。
///
/// # 为什么把目录抽成参数
///
/// 与 `recovery::write_in` / `find_in` 同一条理由：`recent_dir()` 读
/// `%LOCALAPPDATA%`，而**改自己的进程环境**在并行测试里是雷区。测试传
/// `.pdc-tmp/recent-<名字>-<pid>/`，生产传真实目录 —— 于是那几条接线测试
/// 既走的是**同一份**逻辑，又不在用户的真实目录里留任何东西。
fn record_recent_in(run: &mut WindowRun, dir: &std::path::Path, path: &std::path::Path) {
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let tree_root = run.tree.as_ref().map(|t| t.root().to_path_buf());
    let workspace = crate::recent::workspace_of(Some(path), tree_root.as_deref(), &cwd);
    let stale = run.recent.as_ref().is_some_and(|r| {
        crate::recent::workspace_key(&r.workspace) != crate::recent::workspace_key(&workspace)
    });
    // 手上的列表属于另一个工作区？那就换一份（读一次）。`None` 也要读：
    // 「还没读过」与「读过且是空的」在内存里长得一样，但只有后者不必再读。
    //
    // # 读回来的内容**必须并进**手上的列表，而不是替换它
    //
    // 磁盘上的文件可能比内存里**旧**（另一个窗口刚写过、或者上次退出时的状态），
    // 而内存里可能有**还没写盘**的条目（一次失败的 `write`）。直接替换会把
    // 后者丢掉 —— 表现是「打开过的文件没出现在最近列表里」，且没有任何报错。
    // 所以读回来的条目按「磁盘顺序（最近优先）」先放，再把内存里的那一条
    // （也就是刚打开的这个）提到第一位。`touch` 之前先 `merged` 一遍。
    let mut fresh: Option<crate::recent::List> = None;
    if run.recent.is_none() || stale {
        fresh = crate::recent::load(dir, &workspace);
        run.recent = Some(RecentState {
            workspace,
            list: crate::recent::List::empty(),
        });
    }
    let Some(state) = run.recent.as_mut() else {
        return;
    };
    if let Some(disk) = fresh {
        state.list = crate::recent::List::merged(&disk, &state.list);
    }
    if !state.list.touch(path) {
        // 已经在第一位：什么都不用写（这条路径上唯一的 IO 因此省掉）。
        return;
    }
    if let Err(e) = crate::recent::write(dir, &state.workspace, &state.list) {
        if std::env::var("PDC_DEBUG_RECENT").is_ok() {
            eprintln!("debug_recent: {e}");
        }
    }
}

/// `--json` / `--startuptime` 报告用：视口当前第一行的行号（0 基）。
///
/// 单独一个函数而不是让调用方直接读全局状态：`CELL` 是本模块的私有静态，
/// `main` 只能通过这里问「现在停在那一行」。返回值就是用户**看到**的那一行 ——
/// 索引不可用时它是估算值，但那正是屏幕上显示的东西。
pub fn viewport_top_line(run: &WindowRun) -> u64 {
    let _ = run;
    with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| s.viewport.top_line)
            .unwrap_or_default()
    })
}

/// **批次 1.2 的接线点**（本批次只做模型层，但这条路径现在就必须是对的）。
///
/// 把 `documents.active()` 换成 `index` 并让窗口那一侧（`AppState`：
/// 已排版行、光标矩形、选区行、颜色区间、状态栏）按新文档重建。
///
/// # 它做的事，一件一件说
///
/// | # | 动作 | 为什么 |
/// |---|---|---|
/// | ① | `documents.switch_to(index)` | 唯一的 `active` 写入点（容器的 I3 / I5） |
/// | ② | `title_base` 换成新文档的路径 | 标题栏只有一个，它必须跟着当前文档走 |
/// | ③ | `set_content(active.opened, …)` | 装新文档的**首屏**行与状态栏静态段 |
/// | ④ | `refresh_title` | `*` 按新文档的脏标记重画 |
/// | ⑤ | `refresh_highlight` | 颜色按新文档的视口重算（每个文档一个引擎） |
/// | ⑥ | `refresh_tabs` | **批次 1.2**：标签栏的活动标记跟着换 |
/// | ⑦ | `invalidate(whole)` | 整窗脏：行、状态栏、光标、选区、标签栏全换了 |
/// | ⑧ | `take_pending_focus()` | 消费掉切换标记（见 `Documents::pending_focus`） |
///
/// ②–⑧ 在 [`rebuild_after_switch`] 里，与 `Ctrl+Tab` 共用同一份实现
/// （见那里对「两份实现会分叉」的论证）。本函数只多做一件事：切 `active`。
///
/// # 为什么不重排首屏（`rebuild_viewport`）
///
/// 每个 `Buffer` 的 `opened.view` 里保存着**它自己上一次的**已排版行（`refollow`
/// 与 `apply_scroll` 都写它）。切回来时那些行仍然有效 —— 内容没变、视口没变，
/// 重排一遍只是白读 128 KiB。这也是「切换标签不丢滚动位置」能成立的原因：
/// 视口行是从缓冲里拿的，不是重新算的。
///
/// # 返回值
///
/// `true` = 真的切换并重建了；`false` = 下标非法或与当前相同（什么都没做）。
pub fn activate_document(hwnd: HWND, run: &mut WindowRun, index: usize) -> bool {
    if !run.documents.switch_to(index) {
        return false;
    }
    rebuild_after_switch(hwnd, run);
    true
}

// ── 批次 1.2：标签栏的三条交互 ────────────────────────────────────────────
//
// 三条路径（点击 / Ctrl+Tab / Ctrl+W）的分工：
//
// | 入口 | 动作 | 落到哪个函数 |
// |---|---|---|
// | 点击标签栏 | 切到**指定的**那个 | `activate_document`（已有的接线点） |
// | `Ctrl+Tab` / `Ctrl+Shift+Tab` | 切到相邻的 | `Documents::cycle` / `cycle_back` |
// | `Ctrl+W` | 关当前标签 | `request_close_tab` |
//
// 前两条都收敛到 `activate_document` —— 所以「切换之后要重建哪七样东西」
// 只有一处实现。第三条要复杂一点，见 `request_close_tab`。

/// `Ctrl+Tab` / `Ctrl+Shift+Tab`：切到相邻的标签。
///
/// # 只有一个标签时**不做任何事**（也不提示）
///
/// 判据是 `Documents::cycle` 的返回值（单缓冲 → `false`）。为什么这里与
/// `Ctrl+W` 的处理不同（那个会提示）：`Ctrl+Tab` 在只有一个文件时的语义是
/// **明确的空操作**（「下一个」就是它自己），用户不会觉得自己做错了什么；
/// 而 `Ctrl+W` 有明确的意图（「关掉它」），被拒绝时必须说出来。
///
/// # 环绕
///
/// 最后一个的「下一个」是第一个，反之亦然 —— 由 `Documents::cycle` 的取模
/// 保证，`cycle_wraps_and_needs_more_than_one_buffer` 钉住它。
fn cycle_tab(hwnd: HWND, run: &mut WindowRun, forward: bool) -> bool {
    // 先取「切到哪儿」：`cycle` / `cycle_back` 内部会改 `active`，而
    // `activate_document` 要的是**目标下标**。两者不能混用 —— 直接调
    // `activate_document(next)` 会走两条不同的取模实现（这里一条、容器里一条），
    // 于是「环绕」在两个地方各错一次的机会就出现了。
    //
    // 所以：**先让容器自己走一步**，再问它走到了哪里。若 `cycle` 返回 `false`
    // （单缓冲），什么都不发生 —— 那条判据也只有容器一处。
    let moved = if forward {
        run.documents.cycle()
    } else {
        run.documents.cycle_back()
    };
    if !moved {
        return false;
    }
    // 容器已经切好了，剩下的重建与 `activate_document` 完全相同 —— 但那个函数
    // 的第一步是 `switch_to(index)`，而这里**已经**切过了（它现在会返回
    // `false`：目标是当前）。所以这里直接调**重建的那一半**。
    //
    // 这是本项目里唯一一处「绕过 `activate_document` 的第一步」的地方，因此
    // 它必须把那个函数的 ②–⑦ 原样做完 —— 少一步就是「切了但屏幕没跟」。
    rebuild_after_switch(hwnd, run);
    true
}

/// 切换 `active` **之后**要做的全部事情（`activate_document` 的 ②–⑦）。
///
/// # 为什么它被抽出来
///
/// 因为有两个入口：一个是「切到指定下标」（`activate_document`，鼠标点击、
/// 打开新文件都用它），另一个是「切到相邻的」（`cycle_tab`，容器自己已经
/// 算好了下标）。两者的 ②–⑦ **一模一样**，而「一模一样」正是最容易分叉的地方
/// —— 比如将来给切换加第八步（重新搜索、重排大纲……），漏掉 `cycle_tab`
/// 那一半就会变成「键盘切标签不刷新搜索」。
///
/// 于是这条链只有一份实现，两个入口都调它。
fn rebuild_after_switch(hwnd: HWND, run: &mut WindowRun) {
    // **A05**：搜索会话属于**一个文档**。切标签（以及 cycle/关标签都走这里）时
    // 直接关闭搜索条——旧 `hits` 的偏移在新文档里没有意义，继续用会改错文字。
    if run.search.is_some() {
        close_search(hwnd, run);
    }
    // ② 标题模板跟着当前文档（与 `run_window` / `settle_save_as` 同一条拼法）。
    if let Some(path) = run.documents.active().map(|b| b.path().to_path_buf()) {
        run.title_base = format!("ProjectDocs — {}", path.display());
        // 崩溃报告里的「当前文件」。切标签/打开新文件是低频路径，允许一次分配。
        crate::crash::set_current_file(&path.to_string_lossy());
    }
    // ③ 装新文档的首屏行与状态栏静态段。
    if let Some(buf) = run.documents.active() {
        set_content(&buf.opened, t1_hint_ms());
    }
    // ③.5 **空文档/切标签修复**：光标必须换成新缓冲自己的那一个。
    // `rebuild_after_switch` 不重排（这是「切换不丢滚动位置」的前提），所以不能
    // 走 `refollow`；这里只按已装好的视口重算光标矩形。
    prime_caret(hwnd, run);
    // ④ 标题栏的 `*`。
    refresh_title(hwnd, run);
    // ⑤ 颜色（每个文档一个引擎；`active` 已指向新文档）。
    refresh_highlight(hwnd, run);
    // ⑥ 标签栏的活动标记。
    refresh_tabs(run);
    // ⑥.5 **批次 4.1**：大纲跟着标签走（**只在它开着时**；关着时零 IO —— 见
    // `sync_outline` 的文档）。必须排在 ⑦ 之前：它可能整窗重绘，而这里随后
    // 还会再 `invalidate` 一次（多一次无效的重绘请求，无害）。    //
    // 放在 `rebuild_after_switch` 里而不是 `activate_document` 里：这条路径是
    // 「切换之后要重建哪几样东西」的**唯一**清单，而 `cycle_tab` / 关标签也走它 ——
    // 写在 `activate_document` 里会让那两条漏掉。
    sync_outline(hwnd, run);
    // **批次 4.3**：预览也要跟着换文件（同一份「切换之后要重建什么」的清单）。
    // 与 `sync_outline` 并列：两个窗格可以同时开着，谁都不该在切标签后显示上一个文件。
    sync_preview(hwnd, run);
    // ⑦ 整窗重画。
    invalidate(hwnd, DirtyRegion::whole());
    // ⑧ **批次 1.3**：索引定时器跟着标签走 —— 它必须排在 ⑦ 之后（`set_content`
    // 已经写过状态栏的「共 N 行 / 行数计算中」那一段，这里只决定还要不要被唤醒）。
    retarget_index_timer(hwnd, run);
    // ⑨ 标记是一次性的。
    run.documents.take_pending_focus();
}

/// **批次 1.3**：让索引定时器按**当前**缓冲的状态存在。
///
/// # 修的是哪一条缺陷
///
/// `run_window` 只在**第一个**文件「后台在建」时装了 `INDEX_TIMER_ID` 那个定时器，
/// 而它是绑在 `HWND` 上的（一个窗口只有一个 id 1）。1.2 起可以切标签，
/// 于是出现了这个局面：
///
/// | 第一个文件 | 切到的那个 | 修之前 |
/// |---|---|---|
/// | `Ready`（没装） | `Building` | **永远不会被轮询** —— 状态栏永远「≈ 行数计算中 p%」 |
/// | `Building`（装了） | `Ready` | 每 60 ms 醒一次，`poll_index` 立刻返回 `true` 把定时器拆掉 —— 无害，但那次唤醒是白烧的 |
///
/// 所以这个函数的语义是「**对齐**」而不是「无条件装/拆」：
///
/// - 当前缓冲 `Building` 且没有定时器 → 装；
/// - 当前缓冲不是 `Building`（`Ready` / `Disabled`）且定时器在 → 拆；
/// - 两边一致 → **一次系统调用都不做**。
///
/// # 为什么按 `is_building` 而不是 `background_done`
///
/// 已完成但还没被 `poll_index` 取走的那个仍然是 `Building`，而它**需要**被
/// 轮询（`poll_index` 就是去取结果的）。按 `background_done` 判断会让「索引恰好
/// 在切标签前 1 ms 完成」的那次切换把定时器拆掉，于是结果永远留在槽里直到
/// 用户再切一次 —— 状态栏停在「100%」比停在「31%」更像 bug。
///
/// # 与 `poll_index` 的配合
///
/// `poll_index` 在取完结果后无条件 `run.index_timer = None`。那是正确的：
/// 它刚把一个 `Building` 变成了 `Ready`，而定时器的唯一用途就是等这个转变。
/// 若那时别的标签还有 `Building`（多标签同时建索引），下一次
/// `rebuild_after_switch`（用户切过去）会把它装回来 —— 也就是说**不轮询看不见的
/// 标签**是刻意的：`poll_index` 只认 `active()`，轮询一个看不见的标签只会把
/// 状态栏写成另一个文件的数字。
fn retarget_index_timer(hwnd: HWND, run: &mut WindowRun) {
    let building = run
        .documents
        .active()
        .is_some_and(|b| b.opened.index.is_building());
    match timer_decision(building, run.index_timer.is_some()) {
        TimerDecision::Install => {
            run.index_timer = Timer::every(hwnd, INDEX_TIMER_ID, INDEX_POLL_MS)
        }
        TimerDecision::Remove => run.index_timer = None,
        // 已经是对的：一次系统调用都不做。理由见 `timer_decision` 的文档。
        TimerDecision::Keep => {}
    }
}

/// [`retarget_index_timer`] 的三种结论。
///
/// 抽成一个纯函数是为了让它**可以被单测覆盖**：真正装/拆定时器需要
/// `SetTimer(HWND)`，而测试里没有窗口（`Timer::every` 会返回 `None`，
/// 于是「该装却没装上」与「装上了」在测试里不可区分）。决策本身是纯逻辑，
/// 钉住它比钉住一次失败的 `SetTimer` 有意义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TimerDecision {
    /// 当前缓冲在建索引、而定时器不在 → 装。
    Install,
    /// 当前缓冲不在建索引、而定时器还在 → 拆。
    Remove,
    /// 两者已经一致 → 不动。
    Keep,
}

/// 「按当前缓冲的状态，索引定时器该怎么办」。
///
/// # 为什么 `Keep` 是一个独立分支（而不是把重复的情形都写成装/拆）
///
/// `Timer` 的 `Drop` 是 `KillTimer`，而重新 `SetTimer` 会**立刻**投递一条
/// `WM_TIMER`。每次切标签都「拆了再装」等于每次切换都伪造一次「该轮询了」，
/// 而 `INDEX_TIMER_HIT` 只是一个单标志 —— 「索引完成」那一刻的语义会被
/// 这些伪造的唤醒搅乱。所以「已经对了就别动」是**正确性**要求，不是优化。
///
/// # 为什么按 `is_building`（而不是 `background_done`）
///
/// 已完成但还没被 `poll_index` 取走的那个仍然是 `Building`，而它**需要**被
/// 轮询。按 `background_done` 判断会让「索引恰好在切标签前 1 ms 完成」的那次
/// 切换把定时器拆掉，于是结果永远留在槽里直到用户再切一次。
fn timer_decision(building: bool, timer_installed: bool) -> TimerDecision {
    match (building, timer_installed) {
        (true, false) => TimerDecision::Install,
        (false, true) => TimerDecision::Remove,
        _ => TimerDecision::Keep,
    }
}

/// `Ctrl+W`：关掉当前标签。
///
/// # 三条语义，每一条都得说清楚
///
/// ## ① 最后一个标签**拒绝关闭**，并给一条可见的提示
///
/// `Documents` 的不变量 **I1**：容器永不为空。所以「关掉最后一个标签」不是
/// 「窗口变空」，而是**什么都不做** —— 真正的关窗口走 `WM_CLOSE`
/// （`Alt+F4` / 标题栏的 ×），那条路有自己的未保存确认。
///
/// 但**不能静默**：用户按了 `Ctrl+W`，什么都不发生会让他以为键坏了。所以走
/// 状态栏那一句提示（`set_save_status` 占描述段，与「没有可保存的文档」
/// 同一个槽位、同一条纪律 —— 「不静默失败」）。
///
/// ## ② 有未保存改动 → 走**已有的**未保存确认路径
///
/// 不新开一套。这里的做法是把「关哪一个」记在 [`WindowRun::closing_tab`]，
/// 然后把问题交给 `crate::close::decide` —— 与 `WM_CLOSE` **同一个决策函数**。
/// 用户按 `S` / `N` / `Esc` 之后，`apply_close_choice` 会读 `closing_tab`
/// 决定「是关这个标签还是退出窗口」。
///
/// # 为什么不是「弹出时就把标签关掉、失败再恢复」
///
/// 因为「恢复」要重建 `Document`（重新映射、重新建索引、光标/撤销栈全丢）——
/// 用户按 `Esc` 取消之后会发现自己回到了文件开头。而这个项目里所有
/// 「先做再撤销」的路径最后都变成了这条理由的牺牲品（见 `close` 模块文档
/// 对「不跑嵌套消息循环」的论证：只在用户回答**之后**才动手）。
///
/// ## ③ 干净的标签 → 直接关，不打扰
///
/// `crate::close::decide` 在 `!dirty && !saving` 时返回 `Quit{backup:false}`，
/// 而这里的 `has_doc` 是「这个标签有文档」。那个 `Quit` 语义在「关标签」的
/// 语境里就是「直接关」—— 见下面的 `close_tab_now`。
fn request_close_tab(hwnd: HWND, run: &mut WindowRun) -> bool {
    let index = run.documents.active_index();
    request_close_tab_at(hwnd, run, index)
}

/// **阶段六批次 2**：关**指定**标签（中键 / 关闭格 / 标签右键菜单都走这里）。
///
/// 若目标不是活动标签，先 `activate_document` 切过去：这样后面的未保存确认
/// 面板、保存路径、备份都仍然只面对「当前文档」这一条既有实现，不需要为
/// 「后台标签」再写一套保存逻辑。代价是用户会看到视图切到要关的那个标签 ——
/// 比「弹一个关于别处的面板」更容易理解。
fn request_close_tab_at(hwnd: HWND, run: &mut WindowRun, index: usize) -> bool {
    if index >= run.documents.len() {
        return false;
    }
    // **E02**：干净的后台标签直接关，不把视图切过去。只有需要问/保存时才激活
    // （那时代码路径仍复用「当前文档」这一套）。
    if run.asking_close {
        return false;
    }
    if index != run.documents.active_index() {
        let clean = run
            .documents
            .buffers()
            .get(index)
            .is_some_and(|b| !b.is_dirty() && b.save_job.is_none());
        if clean {
            close_tab_now(hwnd, run, index);
            return true;
        }
        if !activate_document(hwnd, run, index) {
            return false;
        }
    }
    let Some(active) = run.documents.active() else {
        return false;
    };
    // ① I1：最后一个标签不可关。
    if run.documents.len() <= 1 {
        set_save_status(Some(
            "这是最后一个标签 —— 关窗口请用 Alt+F4 或标题栏的 ×".into(),
        ));
        update_status_position(hwnd, run);
        invalidate(hwnd, DirtyRegion::status_only());
        return false;
    }
    // 已经有一个关于**某个标签**的问题挂着了：不排队（与 `close::Action::Ignore`
    // 同一条理由 —— 用户在面板上按一次键只该消费掉一条请求）。
    if run.asking_close {
        return false;
    }
    let dirty = active.is_dirty();
    let saving = active.save_job.is_some();
    let has_doc = active.doc().is_some();
    let ctx = crate::close::CloseContext {
        dirty,
        saving,
        // 走到这里时 `asking_close` 一定是 `false`（上面刚判过），但**不写死**
        // —— 让 `decide` 自己再判一次，这样「它把 `asking` 排在第一」那条
        // 不变量不会因为这里的调用顺序而被绕过。
        asking: run.asking_close,
        has_doc,
        // `--quit-without-save` **不**适用于关标签。
        //
        // # 为什么（这是一个刻意的产品决定）
        //
        // 那条开关的文档写的是「关窗时不问，直接退出」（给脚本用 —— 它们不能卡在
        // 一个对话框上）。而关标签**不会退出进程**，脚本不会有任何收益，却会
        // 因此静默丢掉一个文件的内容。所以这里恒 `false`：关标签永远走未保存确认。
        force_quit: false,
    };
    match crate::close::decide(&ctx) {
        // 干净 + 没在保存：直接关。
        crate::close::Action::Quit { .. } => {
            close_tab_now(hwnd, run, index);
            true
        }
        // 脏：记下「关的是哪一个」，再把面板画出来。
        crate::close::Action::Ask => {
            run.closing_tab = Some(run.documents.active_index());
            note_close_prompt(run, true);
            // 面板上的文件名必须是**这个标签**的，而不是「当前文档」的泛称。
            //
            // `note_close_prompt` 用 `status_parts.file_name` 拼那句话，而
            // `status_parts` 就是当前文档的 —— 两者在这里恰好一致（要关的
            // 就是当前那个）。这条注释是为了让下一个人知道**不是巧合**。
            set_save_status(None);
            update_status_position(hwnd, run);
            // **关键**：对话框是**画在正文区正中**的，不占顶部那条通道 ——
            // 所以标签栏不必让位（`refresh_tabs` 不再看对话框）。仍然要重排一次：
            // 「关的是哪个标签」的标题变化会写到标签栏上。
            refresh_tabs(run);
            invalidate(hwnd, DirtyRegion::whole());
            false
        }
        // 正在保存：不弹面板，把「关标签」挂在这次保存上。
        //
        // # 为什么保存完之后还是**要**问
        //
        // 「保存完就关标签」这件事在语义上比「保存完就退出」弱得多：保存成功之后
        // 文档是干净的，那一刻再关就**没有任何风险**。所以这一支做成
        // 「保存完成后重新走一次 `request_close_tab`」—— 那时 `dirty` 是
        // `false`，会落到上一条 `Quit` 去直接关。
        //
        // 本批次**没做**这一支的自动重放（它需要一个「保存完成后要关哪个标签」
        // 的待办，而 `then_maybe_quit` 只有一个 `quit_after_save: bool` 的位置）。
        // 现在给的是最保守的那个答案：**不关，并说清楚为什么**。
        // 这一条写在提交正文的「刻意没做」里。
        crate::close::Action::SaveThenQuit => {
            set_save_status(Some("正在保存…（保存完再按一次 Ctrl+W 即可关闭）".into()));
            update_status_position(hwnd, run);
            invalidate(hwnd, DirtyRegion::status_only());
            false
        }
        crate::close::Action::Ignore => false,
    }
}

/// 真的把一个标签关掉（**不**问任何问题 —— 调用方已经决定好了）。
///
/// # 关掉之后停在哪一个
///
/// 由 `Documents::close` 的语义决定（I2 与「关左边时下标左移」那两条规则）：
/// 关掉当前这个 → 右边那个顶上来；关掉最右那个 → 落回新的最后一个。
/// 本函数**不重算**这件事，只读 `active_index`。
///
/// # 什么时候**不**切
///
/// 若关掉的那个不是当前标签（`Ctrl+W` 只关当前，所以生产路径不会这样；但
/// `close_tab_now` 是公开的语义入口，将来的「中键点击标签」会用到），
/// `Documents::close` 会保证 `active` 仍然指向原来那个文档 —— 此时**不能**
/// 重建窗口（那会把用户正在看的东西换掉）。
///
/// 判据不是「关的是不是当前」，而是 **`active` 变了没有**：容器已经在
/// `close` 里把该移的下标移过了，所以 `active_index` 前后相等 ⇔ 用户看到的
/// 还是同一个文档 ⇔ 不需要重建。这个判据比「关的是不是当前」更难写错。
pub fn close_tab_now(hwnd: HWND, run: &mut WindowRun, index: usize) {
    let before = run.documents.active().map(|b| b.path().to_path_buf());
    // **阶段六批次 2**：要丢弃的是**被关那个**的崩溃备份，不是活动标签的。
    let closing_path = run
        .documents
        .buffers()
        .get(index)
        .map(|b| b.path().to_path_buf());
    // **B14**：`N` 路径会先给这个脏标签写备份，再调 `close_tab_now`。旧的
    // `discard_for` 会把刚写的那份删掉，等于「不保存退出」没有备份。
    // 干净标签才丢掉旧备份（它已经被保存覆盖）。
    let closing_dirty = run
        .documents
        .buffers()
        .get(index)
        .is_some_and(|b| b.is_dirty());
    if !run.documents.close(index) {
        // I1：最后一个关不掉。`request_close_tab` 已经判过，这里是第二道
        // —— `close_tab_now` 是 `pub` 的，将来的调用方可能忘了判。
        set_save_status(Some(
            "这是最后一个标签 —— 关窗口请用 Alt+F4 或标题栏的 ×".into(),
        ));
        update_status_position(hwnd, run);
        invalidate(hwnd, DirtyRegion::status_only());
        return;
    }
    // 关掉的那个文件若还留着一份崩溃备份，随它一起去（`recovery` 以路径为键）。
    //
    // 不这样做的话，用户「关掉一个脏标签」之后再打开同名文件会看到一个恢复提示，
    // 而那份内容他已经明确表示不要了。
    if let Some(path) = &closing_path {
        if !closing_dirty {
            crate::recovery::discard_for(path);
        }
    }
    // 关掉之后一定重画：标签少了一个（无论 active 变没变）。
    //
    // 但**重建窗口**只在 active 真的换了时才做 —— 见本函数文档。
    let now = run.documents.active().map(|b| b.path().to_path_buf());
    if now != before {
        rebuild_after_switch(hwnd, run);
    } else {
        refresh_tabs(run);
        invalidate(hwnd, DirtyRegion::whole());
        // **批次 1.3**：这一支里用户看到的还是原来那个文件（`active` 没变），
        // 所以**不需要**重建正文/颜色，但索引定时器仍要对齐一次。
        //
        // 需要它的情形只有一种：关掉的是**左边**一个标签，而它恰好是「装定时器的
        // 那个」—— 定时器绑在 `HWND` 上、只有一个 id，它之前为左边的缓冲装着；
        // 定时器本身不会因为左边那个 `Buffer` 被 drop 而消失（`Timer` 是
        // `WindowRun` 的字段），于是它会继续每 60 ms 醒一次，而 `poll_index`
        // 轮询的是**当前**缓冲 —— 当前缓冲若已 `Ready`，那次唤醒就永远只是空转，
        // 直到用户切一次标签才被拆掉。对齐一次就够，代价是一次比较。
        retarget_index_timer(hwnd, run);
    }
}

/// 由主线程持有；状态栏只收它算出来的那一段文字。
///
/// **R7** 起 `t1_ms` 不再参与（状态栏末段是档位）。参数保留为 `_t1_ms` 而不是删掉：
/// [`finalize_t1`] 仍然要拿它做「首帧提交后重画一次」的时机点，而且这是
/// `--startuptime` 之外唯一还知道 T1 的地方 —— 删掉它会让「T1 从哪来」在代码里
/// 彻底消失，那反而更难查。
fn set_content(r: &OpenResult, _t1_ms: u64) {
    let total_segment = status_segment(&r.index);
    let position = position_segment(0, r.view.top_line() == 0);
    // **R6**：编码 · 换行 · 语言 + 可独立出现的标记。
    let describe = r.conformance.as_ref().map(|c| c.describe_segment());
    let flags: Vec<String> = r
        .conformance
        .as_ref()
        .map(|c| c.status_flags())
        .unwrap_or_default();
    let status = if let Some(err) = &r.error {
        view::to_wide(&format!("{} — 打开失败：{err}", r.file_name))
    } else {
        let flag_refs: Vec<&str> = flags.iter().map(String::as_str).collect();
        // **R7**：末段是降级档位（`[结构]`），不是 `T1 <x> ms`。
        let tier_segment = r.tier.status_segment();
        view::render_status_full(
            &r.file_name,
            r.report.file_bytes,
            total_segment.as_deref(),
            Some(&position),
            describe.as_deref(),
            &flag_refs,
            Some(&tier_segment),
        )
    };
    let message = r
        .error
        .as_ref()
        .map(|err| view::to_wide(&format!("打不开这个文件：{err}")));
    let mut vp_rows = r.view.rows().to_vec();
    // **空文档修复**：与 `rebuild_viewport` 同一条口径 —— 打开一个 0 字节文件时，
    // 视口也要有一条空行，否则首帧连行号与光标都没有落点（用户看到的正是
    // 「打开空文档看不到第一个光标」）。判据是「首屏没有排出行」，不是字节数：
    // 只有 BOM 的 UTF-16 文件同样解码成 0 个字符。打开失败时**不补**：那不是「编辑面」。
    if r.error.is_none() {
        crate::scroll::ensure_editing_line(&mut vp_rows, r.view.top_line(), 0);
    }
    let vp = crate::scroll::Viewport {
        top_line: r.view.top_line(),
        top_seg: r.view.top_segment_effective(),
        rows: vp_rows,
        exact: r.view.top_line() == 0,
        bytes_read: r.view.bytes_read(),
        page_rows: r.initial_rows.max(1),
        columns: LAYOUT_MAX_COLUMNS,
        wrap: r.view.wrap_columns(),
    };
    let parts = StatusParts {
        file_name: r.file_name.clone(),
        bytes: r.report.file_bytes,
        // 打开失败时不给档位段（`[]` 没有信息量）。
        tier: r.error.is_none().then(|| r.tier.status_segment()),
        describe,
        flags,
        max_units: 0,
    };
    let total_lines = match &r.index {
        IndexState::Ready(idx) => idx.total_lines().unwrap_or(0),
        IndexState::Building(_) | IndexState::Disabled => 0,
    };
    with_cell(|c| {
        let s = c
            .state
            .get_or_insert_with(|| AppState::new(status.clone(), parts.clone()));
        s.status = status;
        s.message = message;
        s.status_parts = parts;
        s.total_segment = total_segment;
        s.total_lines = total_lines;
        s.x_offset = 0;
        // **阶段六批次 1**：把进程级的 chrome 模式写进**刚建出来的**状态。
        //
        // # 为什么在这里写而不是建窗之后
        //
        // `AppState` 是在**第一次 `set_content`** 时由 `get_or_insert_with` 建出来的
        // （见 `run_window` 的两条分支：Eager 在显示前、Lazy 在显示后）。
        // 建窗之后那次赋值时 `c.state` 还是 `None`，于是它被静默跳过 ——
        // 首帧就按 classic 画了。第一次跑真实窗口时正是这样：`body_h=501px`
        // 在 modern 与 classic 下**完全相同**。
        //
        // `CHROME_MODE` 是一个进程级 atomic（`run_window` 开头写一次），
        // 于是这里读到的永远是权威值，而 Lazy 分支的「第二次 set_content」
        // 也仍然拿到同一个值。
        s.chrome_mode =
            chrome_mode_from_u8(CHROME_MODE.load(std::sync::atomic::Ordering::Relaxed));
        // **阶段六批次 1**：`--chrome=modern` 下标题行需要**文件名**（单文档时
        // 画「活动标题单元」）。`refresh_tabs` 的判据是「文档数 > 1 或 chrome 开着」，
        // 而它的所有既有调用点都在**打开/切换标签**之后 —— 启动路径一次都不经过，
        // 于是首帧的标题行是空的（第一张真实截图正是这样）。
        //
        // 这里补一次即可：`set_content` 在两条启动顺序里都必然经过
        // （Eager 在显示前、Lazy 在显示后），且它就是「装进去的内容变了」那件事。
        // 它**不取 `CELL` 锁**（我们正握着），所以直接读 atomic 判模式。
        if chrome_mode_from_u8(CHROME_MODE.load(std::sync::atomic::Ordering::Relaxed))
            == crate::chrome_mode::ChromeMode::Modern
        {
            let name = r.file_name.to_string();
            s.tabs = Some(view::TabStrip {
                layout: crate::tabbar::TabLayout::default(),
                titles: vec![view::to_wide(&name)],
                active: Some(0),
                // 刚打开的文件必然是干净的 —— 与 `refresh_tabs` 读
                // `Buffer::is_dirty()` 得到的结果一致（那时还没有任何编辑）。
                dirty: vec![false],
                hover: None,
                drag: None,
            });
        }
        // `set_viewport` 换掉整个 `Viewport`（含 `rows`），所以打开失败时的空
        // `OpenResult` 会把上一次装进去的行清掉 —— 这是「装内容」这个词的字面意思。
        //
        // **阶段六批次 4**：首帧还没有 `WindowRun`（Eager 在显示前装内容），
        // 所以这里给工具栏一份「刚打开」的最小可用态。之后每个 `ScrollOp` 结束
        // 时由 `publish_toolbar_ctx` 用完整的 `command_context` 覆盖它。
        let mut ctx = s.toolbar_ctx;
        ctx.has_doc = r.error.is_none();
        ctx.can_undo = false;
        ctx.can_redo = false;
        ctx.has_workspace = r.error.is_none();
        ctx.markdown = matches!(
            projectdocs_text::lang::detect_by_path(&r.file_name).lang,
            projectdocs_text::Lang::Markdown
        );
        ctx.wrap = r.view.wrap_columns().is_some();
        ctx.sidebar_open = s.tree.is_some() || s.results.is_some() || s.outline.is_some();
        ctx.preview_open = s.preview.is_some();
        ctx.search_open = s.search_bar.is_some();
        s.toolbar_ctx = ctx;
        // 首帧先放文件名；真正打开之后 `note_toolbar_path` 会用完整路径覆盖它。
        s.toolbar_path = r
            .error
            .is_none()
            .then(|| view::to_wide(&r.file_name));
        s.set_viewport(vp);
        // 首屏 / 重新装内容：整窗重画。
        s.pending = DirtyRegion::whole();
    });
}

/// **P8**：重算这一屏的颜色区间，写进 `AppState::colours`。
///
/// # 什么时候调
///
/// 视口**变了**就调一次 —— 三个入口：
///
/// | 入口 | 什么时候发生 |
/// |---|---|
/// | [`set_content`] | 打开文件（首屏） |
/// | [`apply_scroll`] | 滚动 / 跳转 / `Ctrl+G` |
/// | [`refollow`] | 编辑之后（重排一屏） |
///
/// 三处都是「`viewport.rows` 被换掉」的地方。把它们收敛到这一个函数，
/// 就不会出现「某条路径忘了重算颜色」（那会让屏幕上显示上一屏的颜色，
/// 是最难查的一类 bug）。
///
/// # 为什么是**同步**的（不是 `poll_index` 那种异步）
///
/// `poll_index` 之所以异步，是因为索引要扫全文（150 ms 级）。高亮的成本是
/// 「一屏 26 行 × 几百字节」——`benches/highlight` 实测 **几十微秒**，远小于
/// 一帧 8 ms。为它引入一条后台线程 + 轮询协议，换来的是「颜色会晚一帧到」
/// （滚动时肉眼可见的抖动），而省下的那几十微秒本来就在预算里。
///
/// # 为什么不在 `WM_PAINT` 里算
///
/// 因为 `WM_PAINT` 拿不到 `&mut Document`（它只有 `AppState` 的 `Mutex`），
/// 而着色要读字节。这条纪律与「重绘不读文件」（R5）是同一条：**绘制路径
/// 一次 IO 都不做**。
fn refresh_highlight(hwnd: HWND, run: &mut WindowRun) {
    let (rows, top_line) = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| (s.viewport.rows.clone(), s.viewport.top_line))
            .unwrap_or_default()
    });
    if rows.is_empty() {
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.colours.clear();
            }
        });
        return;
    }
    // **批次 1.1**：唯一的「当前文档」入口。单文档时 `active` 恒为 0。
    let Some(buf) = run.documents.active_mut() else {
        return;
    };
    // 先把三个**标量**取值：之后 `doc`（`opened` 的字段）与 `engine` 要同时可变借出，
    // 而 `buf.lang` / `buf.tier` 一旦与那些借用重叠就会撞上借用检查器。
    let (lang, tier) = (buf.lang, buf.tier);
    // 索引与文档是**两个字段**，借用检查器不认识「分开借」，所以显式拆开。
    // 这与旧代码里 `(&mut run.opened.index, &mut run.opened.doc)` 是同一件事 ——
    // 只是现在它们在一个 `Buffer` 里，需要写成 `(&mut buf.opened.index, &mut buf.opened.doc)`。
    let crate::documents::Buffer {
        opened,
        engine,
        ..
    } = buf;
    let Some(doc) = opened.doc.as_mut() else {
        return;
    };
    // 视口第一行的字节偏移：查一次索引（有 L2 细锚点时是二分，实测几微秒）。
    //
    // # 为什么不从 `Viewport` 带过来
    //
    // `scroll()` 内部算过这个偏移，但它没有把它放进 `ScrollOutcome` —— 加一个
    // 字段要为「滚动」与「编辑重排」两条路径各改一处。这里查一次索引的代价是
    // **微秒级**（`locate_line_cached` 命中 L2 锚点），而 `refresh_highlight`
    // 是每帧一次 —— 仍在 8 ms 预算的千分之一以内。
    //
    // 查不到（无索引 / 超出覆盖范围）时退回 0：颜色会对不上行，但不会崩，
    // 而且 `PDC_DEBUG_HIGHLIGHT` 会把 `block_start=0` 打出来。
    let block_start = match &mut opened.index {
        IndexState::Ready(idx) => idx
            .locate_line_cached(top_line, doc, None)
            .map(|p| p.byte_offset),
        _ => None,
    };
    let block_start = block_start.unwrap_or(0);
    // 这个文件的高亮引擎（第一次调用时建）。
    //
    // 语言与档位都是**打开时**就定下的（`conformance.lang` / `OpenResult::tier`），
    // 所以这里只是把它们交给引擎 —— 没有任何探测、没有 IO。
    //
    // **批次 1.1**：引擎现在住在 `Buffer` 里，所以「每个文档一份检查点表」是
    // 结构上的事实，而不是纪律。切换文档不会把上一个文件的检查点表带过去。
    let engine = engine.get_or_insert_with(|| projectdocs_highlight::Engine::new(lang, tier));
    let out = crate::highlight_bridge::highlight_rows(doc, engine, &rows, block_start);
    if highlight_debug() {
        eprintln!(
            "highlight: rows={} coloured={} spans={} us={} block_start={block_start} degrades={:?}",
            rows.len(),
            out.coloured_rows,
            out.spans.len(),
            out.us,
            engine.degrades(),
        );
    }
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.colours = out.spans;
        }
    });
    let _ = hwnd;
}

/// `PDC_DEBUG_HIGHLIGHT=1` 是否启用（结果缓存一次 —— 与 `scroll_debug` 同一条纪律：
/// 调试开关本身在读的那一刻免费）。
fn highlight_debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("PDC_DEBUG_HIGHLIGHT").is_ok_and(|v| v == "1"))
}

/// **P8**：首屏着色（在 `set_content` 之后、首帧之前调用一次）。
///
/// # 为什么单独一个函数而不是直接调 `refresh_highlight`
///
/// 因为它的输入不是 `WindowRun`：这个时刻 `WindowRun` 还没建出来（`run_window`
/// 正在拼它），而 `OpenResult` 里已经有 `doc` / `index` / `tier` 与首屏行。
/// 于是这里**按 `OpenResult` 的字段**着色，与 `refresh_highlight` 共用
/// `highlight_bridge::highlight_rows` 这一个真正干活的函数。
///
/// # 它必须发生在「首帧」之前
///
/// 否则第一帧是灰的，第二帧才变色 —— 用户看到一次闪烁。`benches/open` 的
/// `total_us` 因此包含这一段的成本（实测几十微秒），这正是「打开不因高亮而
/// 变慢」那条要求的可测形式。
fn highlight_first_screen(r: &mut OpenResult) {
    let Some(doc) = r.doc.as_mut() else {
        return;
    };
    let rows = r.view.rows();
    if rows.is_empty() {
        return;
    }
    let lang = r
        .conformance
        .as_ref()
        .map_or(projectdocs_text::Lang::PlainText, |c| c.lang);
    let mut engine = projectdocs_highlight::Engine::new(lang, r.tier);
    // 首屏的 `top_line` 是 0（`load_first_screen` 的语义），所以窗口起点是 0。
    let out = crate::highlight_bridge::highlight_rows(doc, &mut engine, rows, 0);
    if highlight_debug() {
        eprintln!(
            "highlight: first screen rows={} coloured={} us={}",
            rows.len(),
            out.coloured_rows,
            out.us
        );
    }
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.colours = out.spans;
        }
    });
}

/// 状态栏的「行 M」段：视口第一行的 1 基行号，估算时带 `≈`。
fn position_segment(top_line: u64, exact: bool) -> String {
    // 与字节数、总行数用同一套分组（`8,947,849` / `5,000,000`）：状态栏里并排出现的
    // 三串数字必须同一种可读性，否则读者会以为量纲不同。
    let n = index_worker::grouped(top_line.saturating_add(1));
    if exact {
        n
    } else {
        format!("≈ {n}")
    }
}

/// 只装一段提示（`lazy` 顺序在「正在打开」时用）：正文区不显示文本行。
fn set_message(status: Vec<u16>, message: Vec<u16>) {
    with_cell(|c| {
        let s = c
            .state
            .get_or_insert_with(|| AppState::new(status.clone(), StatusParts::default()));
        s.status = status;
        s.viewport.rows.clear();
        s.viewport.top_line = 0;
        s.message = Some(message);
        s.pending = DirtyRegion::whole();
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
/// **E12**：光标闪烁定时器 id（与索引定时器分开）。
const CARET_TIMER_ID: usize = 2;
/// **P3**：自动保存去抖定时器 id。
const AUTOSAVE_TIMER_ID: usize = 3;
/// **E12**：光标闪烁的半周期（毫秒）。设置页把它作为 `caret_blink_ms` 的当前值。
pub(crate) const CARET_BLINK_MS: u32 = 530;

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
/// **E12**：光标闪烁的「该切换了」标志（与索引定时器同一条形状）。
static CARET_TICK: AtomicBool = AtomicBool::new(false);

/// 主线程侧：取一次「该轮询了」标志并清掉。
pub fn take_index_timer_hit() -> bool {
    INDEX_TIMER_HIT.swap(false, std::sync::atomic::Ordering::Relaxed)
}

/// **修复（尺寸变化后内容不跟着刷新）**：客户区尺寸变过、但主线程还没按新高度
/// 重算过侧栏 / 预览 / 浮层的「一屏几行」。
///
/// # 为什么不能直接在 `WM_SIZE` 里算
///
/// 那些重算要读 `Document`（预览只读一小段、结果列表要读一屏行文本），而窗口
/// 过程拿不到 `WindowRun` —— 与 `INDEX_TIMER_HIT` / `SaveWorker` 完全同一条纪律：
/// 窗口过程只置位，真正需要 `&mut WindowRun` 的活由主线程在消息间隙做。
///
/// # 不补这一段会看到什么
///
/// 最大化 / 拉高窗口之后，`page_rows` 与状态栏容量都更新了（它们在 `AppState`
/// 里），但侧栏的行数、预览的行数、快速打开浮层的宽度仍是**旧尺寸**算的。
/// 下一帧不报错、也不崩 —— 它只是把旧内容画进新窗口：侧栏底部一条空白、
/// 预览少几行、浮层停在旧宽度，直到用户下一次滚动/按键才补上。
/// 这正是「状态变得快、页面刷新跟不上」的另一个入口。
static SIZE_PENDING: AtomicBool = AtomicBool::new(false);

/// 主线程侧：取一次「尺寸变了」标志并清掉。
///
/// 消费点在消息泵末尾（`main` 的 `run_with_pump` 回调）—— 那里既能拿到
/// `&mut WindowRun`，又正好在「下一条消息（可能是 `WM_PAINT`）派发之前」。
pub fn take_size_pending() -> bool {
    SIZE_PENDING.swap(false, std::sync::atomic::Ordering::Relaxed)
}

/// `WM_TIMER` 的处理：只置标志。
///
/// 与 `WM_PAINT` 同一条纪律：窗口过程只做分派，**不做重活**。
fn note_index_timer(id: usize) {
    if id == INDEX_TIMER_ID {
        INDEX_TIMER_HIT.store(true, std::sync::atomic::Ordering::Relaxed);
    } else if id == CARET_TIMER_ID {
        CARET_TICK.store(true, std::sync::atomic::Ordering::Relaxed);
    } else if id == AUTOSAVE_TIMER_ID {
        AUTOSAVE_TICK.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// **E12**：取一次光标闪烁标志。
pub fn take_caret_tick() -> bool {
    CARET_TICK.swap(false, std::sync::atomic::Ordering::Relaxed)
}

/// **P3**：自动保存定时器到点（窗口过程只标原子，真正的保存在这里做）。
static AUTOSAVE_TICK: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
/// **P3**：窗口失焦（`on_focus_lost` 模式用；窗口过程拿不到 `WindowRun`）。
static AUTOSAVE_FOCUS_LOST: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 取一次自动保存定时器标志。
pub fn take_autosave_tick() -> bool {
    AUTOSAVE_TICK.swap(false, std::sync::atomic::Ordering::Relaxed)
}

/// 取一次「窗口刚失焦」标志。
pub fn take_autosave_focus_lost() -> bool {
    AUTOSAVE_FOCUS_LOST.swap(false, std::sync::atomic::Ordering::Relaxed)
}

/// 窗口过程在 `WM_IME_REQUEST` 里调：回答输入法的问题（见调用处的长注释）。
///
/// # 为什么只答 `IMR_QUERYCHARPOSITION`
///
/// | `wParam` | 是什么 | 这里怎么办 |
/// |---|---|---|
/// | `IMR_QUERYCHARPOSITION`(6) | 「光标在屏幕上的哪个像素」 | **填 `IMECHARPOSITION` 并返回 1** |
/// | `IMR_COMPOSITIONWINDOW`(1) / `IMR_CANDIDATEWINDOW`(2) | 「合成串/候选窗该摆哪」 | 交回 `DefWindowProc`：本程序用 `ImmSetCompositionWindow` / `ImmSetCandidateWindow` **主动**摆（`paint` 里做，只在位置变了时调一次），不需要输入法来问 |
/// | `IMR_RECONVERTSTRING`(4) / `IMR_DOCUMENTFEED`(7) | 「重转换」/「把整篇文档喂给我」 | 不答：整篇文档不在内存里（打开 1 GiB 是 O(1)），答了就要扫全文 |
///
/// 答不了的一律 `DefWindowProc`（它返回 0 = 「不支持」）—— 那是标准做法，
/// 输入法会退回自己的默认位置。
fn answer_ime_request(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    let request = wparam.0 as u32;
    if request != windows::Win32::UI::Input::Ime::IMR_QUERYCHARPOSITION || lparam.0 == 0 {
        // SAFETY: 未处理的 `WM_IME_REQUEST` 交回默认窗口过程。
        return unsafe { DefWindowProcW(hwnd, 0x0288, wparam, lparam) };
    }
    // 光标矩形由 `paint` 每帧写回（客户区坐标）。没有它（首帧之前 / 光标不可见）
    // 就老实说不知道 —— 报一个假位置会让合成串画到别处去。
    let Some(caret) = with_cell(|c| c.state.as_ref().and_then(|s| s.caret_client)) else {
        return LRESULT(0);
    };
    let pos = crate::ime::char_position(caret);
    let mut pt = POINT { x: pos.x, y: pos.y };
    let mut client = RECT::default();
    let mut origin = POINT { x: 0, y: 0 };
    // SAFETY: 三个出参都是本栈帧上的变量；hwnd 是本线程的窗口。
    let (client_ok, origin_ok, pt_ok) = unsafe {
        (
            GetClientRect(hwnd, &mut client).is_ok(),
            ClientToScreen(hwnd, &mut origin).as_bool(),
            ClientToScreen(hwnd, &mut pt).as_bool(),
        )
    };
    if !pt_ok || !client_ok || !origin_ok {
        return LRESULT(0);
    }
    // **合理性检查**：`caret_client` 是「上一帧」的值，窗口刚建好 / 首帧之前它可能
    // 是一个**没意义的矩形**（实测拿到过 `pt=(-31888,-31992)`、客户区 `314×50`）。
    // 与其把一个荒谬的点交给输入法（它会照着画到屏幕外面，然后判定「这程序坏了」），
    // 不如老实回 0 —— 一帧之后位置就正常了。
    let (cw, ch) = (client.right, client.bottom);
    let _ = ();
    let scale = projectdocs_platform::dpi_scale(hwnd).max(1.0);
    let slack = (4.0 * scale) as i32;
    let inside = pt.x >= origin.x - slack
        && pt.y >= origin.y - slack
        && pt.x <= origin.x + cw + slack
        && pt.y <= origin.y + ch + slack;
    if !inside {
        if crate::ime::log_enabled() {
            crate::ime::log_line(
                "ime-req",
                &format!(
                    "IMR_QUERYCHARPOSITION -> 放弃：光标 ({},{}) 不在客户区 ({},{})-({},{}) 里",
                    pt.x,
                    pt.y,
                    origin.x,
                    origin.y,
                    origin.x + cw,
                    origin.y + ch
                ),
            );
        }
        return LRESULT(0);
    }
    let info = windows::Win32::UI::Input::Ime::IMECHARPOSITION {
        dwSize: core::mem::size_of::<windows::Win32::UI::Input::Ime::IMECHARPOSITION>() as u32,
        dwCharPos: pos.char_pos,
        pt,
        cLineHeight: pos.line_height as u32,
        rcDocument: RECT {
            left: origin.x,
            top: origin.y,
            right: origin.x + client.right,
            bottom: origin.y + client.bottom,
        },
    };
    // SAFETY: `IMR_QUERYCHARPOSITION` 的 lParam 是一个由输入法提供的、可写的
    // `IMECHARPOSITION`；`dwSize` 由我们填写告诉它版本。
    unsafe {
        std::ptr::write(lparam.0 as *mut windows::Win32::UI::Input::Ime::IMECHARPOSITION, info);
    }
    if crate::ime::log_enabled() {
        crate::ime::log_line(
            "ime-req",
            &format!(
                "IMR_QUERYCHARPOSITION -> pt=({},{}) line_h={} client=({}x{})",
                pt.x, pt.y, info.cLineHeight, client.right, client.bottom
            ),
        );
    }
    // 1 = `TRUE`：`IMECHARPOSITION` 已填好。
    LRESULT(1)
}

/// 窗口过程在 `WM_KILLFOCUS` 里调：只记一个标志。
pub fn note_focus_lost() {
    AUTOSAVE_FOCUS_LOST.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// 自动保存「该不该动手」的当前状态（把 `WindowRun` 的三件事合成纯判据）。
fn autosave_ready(run: &WindowRun) -> bool {
    run.documents.active().is_some_and(|b| {
        crate::save_format::autosave_should_run(
            run.autosave_mode,
            b.is_dirty(),
            b.is_untitled(),
            b.save_job.is_some(),
        )
    })
}

/// **P3**：按 `after_delay` 模式装 / 重置去抖定时器。
///
/// 每次编辑都会走 `refollow`：这里就重置一次间隔（`SetTimer` 同一个 id = 改间隔），
/// 于是「停止输入 N ms」是**最后一次动作**之后 N ms，而不是第一次编辑之后。
fn arm_autosave(hwnd: HWND, run: &mut WindowRun) {
    // 先清空再装：`Timer` 的 `Drop` 会 `KillTimer`，直接覆盖会把刚装的杀掉
    // （与 `rearm_caret_timer` 同一个坑）。
    run.autosave_timer = None;
    if run.autosave_mode != crate::save_format::AutoSave::AfterDelay {
        return;
    }
    if hwnd.0.is_null() || !autosave_ready(run) {
        return;
    }
    run.autosave_timer = Timer::every(hwnd, AUTOSAVE_TIMER_ID, run.autosave_ms);
}

/// **P3**：定时器到点 —— 拆掉定时器，条件仍然成立就真的保存一次。
pub fn autosave_tick(hwnd: HWND, run: &mut WindowRun) {
    run.autosave_timer = None;
    if run.autosave_mode != crate::save_format::AutoSave::AfterDelay || !autosave_ready(run) {
        return;
    }
    // `start_save` 自己会处理「无标题 / 正在保存 / 只读」这些分支；走到这里说明
    // 已经满足条件，直接复用 Ctrl+S 那条路径（写出的字节与手动保存完全一致）。
    let _ = start_save(hwnd, run);
}

/// **P3**：窗口失焦 —— `on_focus_lost` 模式下保存一次。
pub fn autosave_on_focus_lost(hwnd: HWND, run: &mut WindowRun) {
    if run.autosave_mode != crate::save_format::AutoSave::OnFocusLost || !autosave_ready(run) {
        return;
    }
    let _ = start_save(hwnd, run);
}

/// 闪烁的下一个相位（纯函数，测试用）。
fn blink_toggle(on: bool) -> bool {
    !on
}

/// 光标闪烁要失效的矩形（**客户区**坐标）：从行首竖线到光标右缘那一段。
///
/// # 三个输入各自管什么
///
/// | 入参 | 含义 |
/// |---|---|
/// | `body` | 正文带的客户区矩形（`ChromeRects::body`）—— 只在它的**左缘 / 上缘**上有用 |
/// | `x, y, w, h` | 光标矩形，`caret_px` 的形状：x 是客户区横坐标，y 是**相对正文带顶边** |
///
/// # 为什么左缘取 `body.left` 而不是光标自己
///
/// `view::draw_frame` 在同一个 `if frame.caret_on` 分支里画了**两样**东西：
/// 光标那根 2 px 竖条，和贴着行号槽右缘的「当前行行首竖线」（`current_edge`）。
/// 两者一起出现、一起消失。只失效光标矩形的话，行首那条竖线会**擦不掉** ——
/// 用户看到的是「光标闪了，行首那道亮线一直留着」。
///
/// # 为什么右缘多给 2 px
///
/// 光标本身有 `CARET_WIDTH = 2` 逻辑像素，而 `caret_px` 的 `w` 是字符宽度量来源
/// （窄字符时可能只有 1–2 px）。多给 2 px 覆盖圆整误差，代价是几个像素的重画面积。
fn caret_band_rect(
    body: crate::chrome::Rect,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) -> RECT {
    // 正文带可能还没算出来（首帧前是全零）：那时按下限兜底，不让矩形退化。
    let left = body.left.max(0);
    let top = body.top + y;
    RECT {
        left,
        top,
        right: (x + w.max(1) + 2).max(left + 2),
        bottom: top + h.max(2),
    }
}

/// **E12**：定时器到点，切换光标相位，**只重画光标自己那一小块**。
///
/// # 修复（窗口一直在闪烁 / 输入法合成串被反复擦掉）
///
/// 旧实现是 `invalidate(hwnd, DirtyRegion::body_only())` —— 每 530 ms 让**整块正文**
/// 失效一次，于是 `paint` 先 `FillRect` 把整片正文刷成背景色、再逐行重画文字。
/// 后果有两个，用户都能看见：
///
/// 1. **正文整块闪一下**。1024×640 的窗口里那是 63% 的面积、每半秒一次；
///    最大化到 4K 时单帧要十几毫秒，闪得更明显 —— 这就是「窗口一直在闪烁」。
/// 2. **输入法的合成串被擦掉**。合成串（拼音）是**输入法画在客户区里**的：
///    本程序不处理 `WM_IME_COMPOSITION`（见 `crate::ime` 的模块文档），所以它
///    既不知道合成串画在哪、也不会在重画之后补回来。每 530 ms 擦一次，用户看到
///    拼音一闪一闪、`ImmSetCompositionWindow` 又要靠下一帧把它摆回来 ——
///    「打不了字」。
///
/// 真正的修复是**别碰那一片**：光标闪烁只改变「那根竖条和行首竖线在不在」，
/// 所以只失效它们所在的那一行那一段（见 [`caret_band_rect`]）。
///
/// # 为什么 `pending` 仍然记 `body_only`
///
/// `pending` 是「这一批**请求过**重画哪几块」的账本，而 `paint` 会把它与
/// `BeginPaint` 给的失效矩形并起来（`DirtyRegion::for_paint_rect`）。记成 `body`
/// 表示「正文那条带要画」——**真的画多少由系统给的裁剪区决定**。这样即使光标
/// 矩形还没算出来（`caret_px == None`），退回整块正文也不会漏画。
pub fn blink_caret(hwnd: HWND, _run: &mut WindowRun) {
    // ① 切相位，并取出「这一次要擦/要画」的那几块矩形。
    let taken = with_cell(|c| {
        let Some(s) = c.state.as_mut() else {
            return None;
        };
        s.caret_on = blink_toggle(s.caret_on);
        s.pending = DirtyRegion::body_only();
        Some((s.caret_px, s.extra_caret_px.clone(), s.chrome.body))
    });
    let Some((main, extra, body)) = taken else {
        return;
    };
    // ② 只失效光标（+ 行首竖线）那一小段。**多光标**时每个光标各一段。
    // SAFETY: hwnd 有效（本线程的窗口）；`wr` 是栈上结构，只在本次调用期间有效。
    unsafe {
        let mut rects = 0usize;
        for (x, y, w, h) in main.into_iter().chain(extra.iter().copied()) {
            let wr = caret_band_rect(body, x, y, w, h);
            if wr.right > wr.left && wr.bottom > wr.top {
                let _ = InvalidateRect(Some(hwnd), Some(&wr), false);
                rects += 1;
            }
        }
        if rects == 0 {
            // 还没有光标矩形（首帧前、或光标不在可见区）：退回整块正文。
            // 宁可多画一次，也不要让相位变了却没有像素更新。
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        // 与 `invalidate` 同一个口径：同步走完这一帧，`PDC_DEBUG_*` 的耗时
        // 统计才落在「绘制本身」上，而不是「消息循环什么时候轮到 WM_PAINT」。
        let _ = UpdateWindow(hwnd);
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
    // **批次 1.1**：索引属于**当前文档**。单文档时这就是唯一那一个缓冲的索引。
    //
    // 批次 1.2 的注意点（写在这里以便接手）：后台索引线程是按文件起的，切标签
    // 之后 `active()` 换成了另一个缓冲 —— 那时定时器应当跟着停/重装。本批次
    // 只做模型层，`active` 在生产路径上恒为 0，所以这条还没有被触发。
    let Some(buf) = run.documents.active_mut() else {
        return false;
    };
    if !buf.opened.index.background_done() {
        return false;
    }
    let IndexState::Building(mut bg) =
        std::mem::replace(&mut buf.opened.index, IndexState::Ready(LineIndex::new()))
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
            let wrote = buf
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
            buf.opened.index = IndexState::Ready(idx);
        }
        Some(Err(e)) => {
            // 后台失败不影响编辑正确性（NFR-2.5）：退回「不显示行数」。
            if std::env::var("PDC_DEBUG_INDEX").is_ok() {
                eprintln!("debug_index: failed {e}");
            }
            buf.opened.index = IndexState::Disabled;
        }
        None => {
            buf.opened.index = IndexState::Disabled;
        }
    }

    // ── 状态栏回填 ────────────────────────────────────────────────────
    let segment = status_segment(&buf.opened.index);
    let ok = with_cell(|c| {
        let Some(s) = c.state.as_mut() else {
            return false;
        };
        // 索引完成只改「共 N 行」那一段；「行 M」保持不动（用户可能已经滚到别处）。
        s.total_segment = segment.clone();
        let position = position_segment(s.viewport.top_line, s.viewport.exact);
        s.status = s
            .status_parts
            .render_with_position(segment.as_deref(), Some(&position), s.theme);
        true
    });
    // 关掉定时器：`KillTimer` 在这里发生（`Timer` 的 `Drop`），
    // 之后主线程不再被唤醒 —— 「索引完成后空闲不烧 CPU」就此成立。
    //
    // **批次 1.3**：这一步只对「刚把它变成 `Ready` 的那个缓冲是当前缓冲」成立
    // （上面的 `bg` 就是从 `active_mut()` 取的，所以恒成立）。别的不在看的标签
    // 若还在建索引，它们的定时器**本来就没装** —— 这里不装是有意的：
    // `poll_index` 只轮询 `active()`，为一个看不见的标签唤醒主线程毫无意义，
    // 而且会把状态栏写成另一个文件的数字。用户切过去时
    // `rebuild_after_switch` 的 `retarget_index_timer` 会把它装回来。
    run.index_timer = None;
    if ok {
        repaint_status_bar(hwnd);
    }
    true
}

/// **批次 1.2 抽出**：按一个刚打开的结果建编辑器（打开路径与重载路径共用）。
///
/// 抽出来的理由与 `start_of_view_top` 相同：这段逻辑里那句 `debug_assert!`（顶行必须
/// 是 0）与「缩进策略只在打开时定一次」的纪律，在两条路径上必须**逐字相同**。
/// 重载若自己复写一遍，两处迟早分叉 —— 而分叉的症状是「重载后的文件按另一种缩进」。
fn build_editing(opened: &mut OpenResult, readonly: bool) -> Option<Editing> {
    if opened.error.is_some() || opened.doc.is_none() {
        return None;
    }
    // 换行风格取自 `conformance.eol`（需求：按文档的换行符风格插入）。
    // `Mixed` 与 `Lf` 都按 LF 插：混合文件里没有「正确」答案，而 LF 是绝大多数
    // 文件的风格。`Cr` 只在真的识别成纯 CR 文件时才用。
    let eol: &'static [u8] = match opened.conformance.as_ref().map(|c| c.eol) {
        Some(projectdocs_text::eol::Eol::Crlf) => b"\r\n",
        Some(projectdocs_text::eol::Eol::Cr) => b"\r",
        _ => b"\n",
    };
    // **T3 修复（阶段四 §3）**：起点是**视口顶行的第一个字节**。
    //
    // 这里曾经写的是 `doc.offset_of_line(opened.view.top_line())` —— 而
    // `open_file_indexed` 刚刚建好 `view`，片段树的行数**一个都还没数过**，于是
    // `offset_of_line` 回退到「按 I/O 数行」，把整个文件扫一遍再回答一个它本来就
    // 已经知道的答案（1 GiB 实测 **1,056,855 µs**）。见
    // `start_of_view_top` 与 `research/phase-4/T3-INVESTIGATION.md`。
    // `start_of_view_top` 的文档解释了为什么这里可以不要那次查询：
    // `open_file_indexed` 刚建好的 `view` 的顶行**就是第 0 行**。下面这条
    // `debug_assert!` 是那条论证的运行时版本 —— 只在测试/调试构建里求值
    // （`--release` 的验收构建里一次都不算，所以 `-Verify` 量到的 T3 里没有它）。
    // 它红了就说明论证已经不成立，**该回来重新论证**，而不是把断言删掉。
    debug_assert_eq!(
        opened.view.top_line(),
        0,
        "打开路径上视口顶行必须是 0（见 start_of_view_top 的文档）"
    );
    let start = start_of_view_top(opened);
    // **0.2**：缩进策略在这里定下（按识别出的语言 + 环境变量覆盖），整场会话不变。
    // 语言取的是与高亮**同一个**来源（`conformance.lang`）—— 两处各调一次
    // `lang::detect` 会让「高亮认为是 Rust、缩进认为是纯文本」这种分叉有可能发生。
    let indent_lang = opened
        .conformance
        .as_ref()
        .map_or(projectdocs_text::Lang::PlainText, |c| c.lang);
    // `Prefs::from_env` 读两次环境变量；它在这里**只发生一次**（打开路径上），
    // 不在按键路径上。
    let indent = crate::indent::Prefs::from_env().style(indent_lang);
    Some(Editing {
        editor: crate::editor::Editor::new(start, eol, readonly),
        last_reflow_us: 0,
        indent,
    })
}

/// **批次 1.2（FR-1.8）**：每轮消息间隙查一次「当前文件被外部改了吗」。
///
/// # 为什么挂在消息间隙上（而不是一条监听线程 / 一个定时器）
///
/// 与 `poll_index` / `poll_save` 同一个钩子：后台/外部事件只写状态，主线程在
/// 每条消息之后看一眼。**节流在 `reload::Watch::poll` 里**（每 1 秒才真 `stat` 一次），
/// 所以这个函数每轮都调是安全的 —— 空闲的一帧里它就是一次 `Instant::elapsed` 比较。
///
/// # 决策来自 `reload::decide`（唯一的判据）
///
/// | 文档 | 外部改动 | 这里做什么 |
/// |---|---|---|
/// | 干净 | 变了 | **自动重载**（静默跟上最新内容）|
/// | 脏 | 变了 | 只提示一次，等用户按 `Ctrl+R` |
/// | 任意 | 没了 | 只提示一次 |
///
/// 「只提示一次」由 `AppState::notice` 的既有语义承担（同一句话不重复刷屏），
/// 而真正的重载动作在 [`reload_active`]（`Ctrl+R` 与自动重载共用）。
pub fn poll_reload(hwnd: HWND, run: &mut WindowRun) {
    // 打开失败 / 二进制档没有可重载的文档；正在保存时不动（保存的是快照，
    // 重载会把文档换成新内容而保存线程还在写 —— 那是两个写者）。
    let (path, dirty, may) = {
        let Some(buf) = run.documents.active() else {
            return;
        };
        if buf.doc().is_none() || buf.save_job.is_some() {
            return;
        }
        (buf.path().to_path_buf(), buf.is_dirty(), true)
    };
    if !may {
        return;
    }
    // 取一次检查结果（被节流时是 `None`）。
    let Some(change) = run.documents.active_mut().and_then(|b| b.watch.poll(&path)) else {
        return;
    };
    match crate::reload::decide(change, dirty) {
        crate::reload::Decision::Ignore => {}
        crate::reload::Decision::AutoReload => {
            reload_active(hwnd, run);
            set_notice("外部改动：已自动重载（文档没有未保存改动）");
        }
        crate::reload::Decision::Prompt => {
            set_notice("文件已被外部修改（Ctrl+R 重新载入）");
            repaint_status_bar(hwnd);
        }
        crate::reload::Decision::PromptGone => {
            set_notice("文件已被删除或移走");
            repaint_status_bar(hwnd);
        }
    }
}

/// **批次 1.2**：重新从磁盘读当前文件，替换当前缓冲的内容。
///
/// # 它做什么、不做什么
///
/// - **做**：重新 `open_file_indexed` 一遍同一个路径（与打开一个新文件**完全同一条路径**），
///   然后用 [`Documents::replace_active`] 换掉当前槽位。于是编码识别、首屏排版、
///   索引、高亮引擎、档位**全部按新文件的真实内容重新判定** —— 没有「半新半旧」。
/// - **不做**：不保留光标 / 撤销栈（重载的语义就是「磁盘上的那份才是真的」，
///   保留旧的撤销栈会让「撤销」跳回一个已经不存在的旧内容）。
///
/// # 为什么走「重新打开」而不是「就地换 Document」
///
/// 就地换内容要处理片段树、`AddBuffer`、索引、撤销栈四处的失效 —— 那是四条各自
/// 可能出错的路。重新打开只有一个前提（文件可读），错了就是「打不开」，界面如实报。
pub fn reload_active(hwnd: HWND, run: &mut WindowRun) {
    let Some(buf) = run.documents.active() else {
        return;
    };
    let path = buf.path().to_path_buf();
    let visible = buf.opened.initial_rows.max(1);
    let index_enabled = !matches!(buf.opened.index, IndexState::Disabled);
    let readonly = buf.doc().is_some_and(|d| d.is_read_only());
    // **E03**：重载保留光标与选区（偏移不变时逐字节相同；变短则 clamp）。
    let old_caret = buf
        .editing
        .as_ref()
        .map(|e| e.editor.caret);
    let old_extras = buf
        .editing
        .as_ref()
        .map(|e| e.editor.all_carets())
        .unwrap_or_default();
    // 记住滚动到的行，重载后回到原处附近（用户「看着第 500 行」时文件被改，
    // 跳回第 1 行比留在附近更意外）。
    let top = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| s.viewport.top_line)
            .unwrap_or(0)
    });
    let mut trace = projectdocs_core::StartupTrace::new(std::time::Instant::now());
    let mut opened = open_file_indexed(
        &path.to_string_lossy(),
        readonly,
        visible,
        index_enabled,
        Some(buf.tier),
        &mut trace,
    );
    // 新缓冲的基线就是「重载之后」的文件事实 —— 否则下一次检查会立刻再报一次改动。
    let editing = build_editing(&mut opened, readonly);
    let new_buffer = crate::documents::Buffer::new(opened, editing, path.clone());
    run.documents.replace_active(new_buffer);
    if let Some(old) = old_caret {
        let doc_len = run
            .documents
            .active()
            .map(|b| b.len())
            .unwrap_or(0);
        if let Some(editing) = run
            .documents
            .active_mut()
            .and_then(|b| b.editing.as_mut())
        {
            let mut carets = old_extras;
            if carets.is_empty() {
                carets.push(old);
            }
            for c in &mut carets {
                c.clamp(doc_len);
            }
            let primary = carets.first().copied().unwrap_or(old);
            let extras = carets.iter().skip(1).copied().collect();
            editing.editor.set_carets(primary, extras);
        }
    }
    // 把滚动位置尽量恢复到原处。
    if top > 0 {
        apply_scroll(hwnd, run, crate::scroll::ScrollRequest::ToLine(top));
    } else {
        set_content_from_active(run);
        refresh_highlight(hwnd, run);
        invalidate(hwnd, DirtyRegion::whole());
    }
    // 标题 / 标签上的脏标记跟着新缓冲走（重载之后是干净的）。
    refresh_title(hwnd, run);
    refresh_tabs(run);
}

/// 把当前缓冲的内容重新装进绘制镜像（重载 / 切标签之后调用）。
pub fn set_content_from_active(run: &mut WindowRun) {
    if let Some(buf) = run.documents.active() {
        set_content(&buf.opened, 0);
        note_toolbar_path(run.hwnd, buf.path());
        // **阶段六批次 4**：切标签 / 重载之后，工具栏要读**这个缓冲**的撤销深度、
        // 换行与语言，而不是 `set_content` 里那份最小态。
        publish_toolbar_ctx(run.hwnd, run);
    }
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
/// `draw_frame` 只做 GDI 调用；R5 的滚动/跳转请求**只进邮箱**，真正的读取与重排
/// 由主线程在消息间隙执行（见 [`apply_scroll`]）。
///
/// 其余消息一律交回 `DefWindowProcW` —— 包括 `WM_NCHITTEST` 这类「不处理就没法拖窗口」
/// 的系统消息，自己接管只会引入偏差。
/// **E09**：y 是否在正文区（含行号槽，不含状态栏）。
fn cursor_is_ibeam(y: i32, body_top: i32, body_bottom: i32) -> bool {
    y >= body_top && y < body_bottom
}

/// **E14**：窗口几何的持久化文本（`x y w h`）。
fn geometry_text(x: i32, y: i32, w: i32, h: i32) -> String {
    format!("{x} {y} {w} {h}")
}

/// 解析并夹紧到最小窗口尺寸；失败/过小返回 `None`。
fn parse_geometry(s: &str) -> Option<(i32, i32, i32, i32)> {
    let mut it = s.split_whitespace();
    let x = it.next()?.parse().ok()?;
    let y = it.next()?.parse().ok()?;
    let w: i32 = it.next()?.parse().ok()?;
    let h: i32 = it.next()?.parse().ok()?;
    if w < 360 || h < 200 {
        return None;
    }
    Some((x, y, w, h))
}

fn geometry_file() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(
        std::path::PathBuf::from(base)
            .join("ProjectDocs")
            .join("window.txt"),
    )
}

/// **P4**：设置项 `window.remember_geometry` 的当前值。
///
/// `false` 时**既不写也不读** `window.txt`：退出不记、启动不恢复（用户可能故意要
/// 「每次都由窗口管理器决定位置」）。
static REMEMBER_GEOMETRY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

/// 当前是否记住窗口位置 / 尺寸。
fn remember_geometry() -> bool {
    REMEMBER_GEOMETRY.load(std::sync::atomic::Ordering::Relaxed)
}

/// 装「记住窗口位置 / 尺寸」开关。
fn set_remember_geometry(on: bool) {
    REMEMBER_GEOMETRY.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// **E14**：把当前窗口矩形写到 `%LOCALAPPDATA%\ProjectDocs\window.txt`。
fn save_window_geometry(hwnd: HWND) {
    // **P4**：关掉就一个字节都不写（连目录都不建）。
    if !remember_geometry() {
        return;
    }
    let Some(path) = geometry_file() else {
        return;
    };
    let mut rect = RECT::default();
    // SAFETY: hwnd 有效；rect 是栈上值。
    if unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut rect) }.is_err() {
        return;
    }
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    if w < 360 || h < 200 {
        return;
    }
    let _ = std::fs::create_dir_all(path.parent().unwrap_or(std::path::Path::new(".")));
    let _ = std::fs::write(path, geometry_text(rect.left, rect.top, w, h));
}

/// **E14**：启动时恢复上次窗口位置；失败时保持系统给的矩形。
fn restore_window_geometry(hwnd: HWND) {
    let Some(path) = geometry_file() else {
        return;
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    let Some((x, y, w, h)) = parse_geometry(&text) else {
        return;
    };
    // SAFETY: hwnd 有效；矩形来自上次自己的窗口，参数越界由系统夹紧。
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
            hwnd,
            None,
            x,
            y,
            w,
            h,
            windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
        );
    }
}

/// **E13**：最小窗口的物理像素尺寸（SPEC：360×200 逻辑像素）。
fn minimum_window_size(scale: f32) -> (i32, i32) {
    ((360.0 * scale).round() as i32, (200.0 * scale).round() as i32)
}

/// **B13**：`WM_DPICHANGED` 给出的建议矩形 → `SetWindowPos` 的 `(x,y,w,h)`。
///
/// 宽高至少 1：系统在极端情况下可能给出退化矩形，`SetWindowPos` 收 0 不合法。
fn dpi_suggested_window_rect(r: RECT) -> (i32, i32, i32, i32) {
    (
        r.left,
        r.top,
        (r.right - r.left).max(1),
        (r.bottom - r.top).max(1),
    )
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // **修复（最大化按钮点击无效）**：`PDC_DEBUG_NC=1` 时把感兴趣的那几族消息
    // 记进 `PDC_DEBUG_FILE`。默认路径上是一个缓存过的 `bool` 读。
    trace_msg(msg, wparam);
    // **输入法诊断（`PDC_IME_LOG`）**：只记输入法相关的消息（按键 / 字符 /
    // `WM_IME_*` / 焦点 / 输入法切换），一条一行、立刻 flush。
    // 没设环境变量时 `log_enabled()` 是一次原子读，`interesting_message` 是一次
    // 区间比较 —— 每条消息多几纳秒（见 `crate::ime` 的模块文档）。
    if crate::ime::log_enabled() && crate::ime::interesting_message(msg) {
        crate::ime::log_message(msg, wparam.0, lparam.0);
    }
    match msg {
        // ── 阶段六批次 1：自绘标题栏的两条窗口层消息 ──────────────────────
        //
        // # 为什么它们排在 `WM_PAINT` 之前
        //
        // 两条都是**系统在绘制之前**问我们的：`WM_NCCALCSIZE` 决定「客户区在哪」，
        // `WM_NCHITTEST` 决定「这一点算什么部件」。它们与 `WM_PAINT` 没有先后依赖，
        // 但把窗口层放在最前面让「绘制相关」的整段留在后面，读起来是一层一层往下。
        // **E13**：最小窗口尺寸；modern 的最大化窗口也必须留在当前显示器工作区内。
        WM_GETMINMAXINFO => {
            let scale = projectdocs_platform::dpi_scale(hwnd);
            let scale = if scale > 0.0 { scale } else { 1.0 };
            let (w, h) = minimum_window_size(scale);
            if lparam.0 != 0 {
                // SAFETY: lparam 由系统指向一个可写的 MINMAXINFO。
                let info = unsafe {
                    &mut *(lparam.0 as *mut windows::Win32::UI::WindowsAndMessaging::MINMAXINFO)
                };
                info.ptMinTrackSize.x = w;
                info.ptMinTrackSize.y = h;
                if chrome_mode_from_u8(CHROME_MODE.load(std::sync::atomic::Ordering::Relaxed))
                    == crate::chrome_mode::ChromeMode::Modern
                {
                    if let Some((work_w, work_h, work_l, work_t)) = work_area_rect(hwnd) {
                        info.ptMaxSize.x = work_w;
                        info.ptMaxSize.y = work_h;
                        info.ptMaxPosition.x = work_l;
                        info.ptMaxPosition.y = work_t;
                    }
                }
            }
            LRESULT(0)
        }
        WM_NCCALCSIZE => nccalc(hwnd, wparam, lparam),
        WM_NCHITTEST => nchittest(hwnd, lparam),
        // ── 修复（最大化按钮点击无效）：NC 区的按下 / 松开 / 移动 ──────────
        //
        // # 为什么会有这一段
        //
        // `nchittest` 对**最大化按钮**返回 `HTMAXBUTTON`（Win11 的贴靠布局要求：
        // 鼠标悬停在返回这个码的那一块上，系统才弹贴靠候选）。代价是那一块的点击
        // **不再走客户区**：系统发的是 `WM_NCLBUTTONDOWN` / `WM_NCLBUTTONUP`，
        // 而旧实现一条都不处理、全部交给 `DefWindowProcW` —— 一个没有真 caption
        // 的窗口（`WS_POPUP`）里，默认过程对 `HTMAXBUTTON` 什么都不做。
        //
        // 结果就是用户看到的那一幕：**点最大化没反应**（`WM_LBUTTONDOWN` 永远
        // 不到来，`window_button_click` 永远不执行）。悬停高亮也一起失效 —— 那
        // 一套是挂在客户区 `WM_MOUSEMOVE` 上的。
        //
        // 所以补齐三条：移动（维护 hover）、按下（记按下态 + 抓鼠标）、松开
        // （执行同一个 `window_button_click`）。贴靠布局于是和点击**同时**可用。
        WM_NCMOUSEMOVE => {
            // `WM_NCMOUSEMOVE` 的 `lParam` 是**屏幕**坐标（与 `WM_NCHITTEST` 同一条约定），
            // 而 hover 那一套全用客户区坐标 —— 转换这一步不能省。
            let (sx, sy) = mouse_xy(lparam);
            let mut pt = windows::Win32::Foundation::POINT { x: sx, y: sy };
            // SAFETY: hwnd 有效；pt 是栈上值，ScreenToClient 只写它。
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
            }
            // 装一次 `TME_LEAVE | TME_NONCLIENT`：不装就收不到 `WM_NCMOUSELEAVE`，
            // 指针从最大化按钮直接移出窗口时那颗 hover 会一直亮着。
            // `swap` 保证这次进入只装一次（WM_NCMOUSEMOVE 是逐像素来的）。
            if !NC_LEAVE_TRACKED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                // SAFETY: hwnd 有效；tme 是栈上结构，调用期间有效。
                unsafe {
                    let mut tme = windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<
                            windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT,
                        >() as u32,
                        dwFlags: windows::Win32::UI::Input::KeyboardAndMouse::TME_LEAVE
                            | windows::Win32::UI::Input::KeyboardAndMouse::TME_NONCLIENT,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = windows::Win32::UI::Input::KeyboardAndMouse::TrackMouseEvent(&mut tme);
                }
            }
            note_chrome_hover(hwnd, pt.x, pt.y);
            LRESULT(0)
        }
        WM_NCMOUSELEAVE => {
            NC_LEAVE_TRACKED.store(false, std::sync::atomic::Ordering::Relaxed);
            // 指针从 NC 区（标题行按钮）移出窗口 → 清 hover，与客户区同一个出口。
            clear_chrome_hover(hwnd);
            LRESULT(0)
        }
        WM_NCLBUTTONDOWN => {
            if wparam.0 == windows::Win32::UI::WindowsAndMessaging::HTMAXBUTTON as usize {
                MAX_BTN_PRESSED.store(true, std::sync::atomic::Ordering::Relaxed);
                // 抓住鼠标：否则松开时指针若已移出按钮，`WM_NCLBUTTONUP` 可能
                // 打到别的窗口，按下态就永远留着。
                // SAFETY: hwnd 是本线程的窗口。
                unsafe {
                    let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetCapture(hwnd);
                }
                LRESULT(0)
            } else {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_NCLBUTTONUP => {
            if wparam.0 == windows::Win32::UI::WindowsAndMessaging::HTMAXBUTTON as usize {
                // SAFETY: 与上行 `SetCapture` 配对；没抓过时调用也无害。
                unsafe {
                    let _ = windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture();
                }
                let pressed = MAX_BTN_PRESSED.swap(false, std::sync::atomic::Ordering::Relaxed);
                if pressed {
                    // 走**同一条**函数：客户区那条路径（classic / 未来其它入口）
                    // 与这里执行的动作必须是同一份实现。
                    window_button_click(hwnd, 1);
                }
                LRESULT(0)
            } else {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: 由系统在本线程派发 WM_PAINT，hwnd 有效；
            // ps 是栈上结构，与紧随其后的 EndPaint 配对。
            unsafe {
                let hdc: HDC = BeginPaint(hwnd, &mut ps);
                // **修复（最大化后残留旧画面）**：把系统给的失效矩形交给 `paint`。
                //
                // 只靠 `AppState::pending` 会**少画**：`WM_SIZE` 的整窗失效可能
                // 被随后一条鼠标 hover 的 `pending = title_only` 覆盖，而
                // `BeginPaint` 的失效区仍是整窗。`paint` 用这个矩形把覆盖到的带
                // 并进脏区域，于是「系统要求画什么」与「我们真的画什么」同源。
                let paint_rect = crate::chrome::Rect {
                    left: ps.rcPaint.left,
                    top: ps.rcPaint.top,
                    right: ps.rcPaint.right,
                    bottom: ps.rcPaint.bottom,
                };
                paint_buffered(hwnd, hdc, paint_rect);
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
        // **批次 2.2**：后台扫描线程报告「文件清单建好了」（或撞到了上界）。
        //
        // # 为什么它是一条自定义消息而不是一个定时器
        //
        // 扫描耗时 100–200 ms，而定时器要么太密（每 10 ms 醒一次，白烧 20 次）
        // 要么太疏（每 100 ms 一次，用户多等一帧）。一条消息让「清单到达」这件事
        // **一旦发生就立刻**被处理 —— 与索引的 `WM_TIMER` 不同（那一个是**持续**的
        // 进度，只能靠轮询）。
        //
        // 它**只标记一个原子**，真正的刷新在主线程的消息间隙里做（见
        // `poll_quick_ready`）：窗口过程不碰 `AppState::quick`，因为它手里没有
        // `WindowRun`（候选是「清单里的第几条」，而清单在那里）。
        crate::app::WM_PDC_QUICK_READY => {
            QUICK_READY.store(true, std::sync::atomic::Ordering::Relaxed);
            LRESULT(0)
        }
        // ── R5：三个滚动入口，全部只投邮箱 ────────────────────────────────
        WM_MOUSEWHEEL => {
            // **阶段六批次 3**：菜单层开着时滚轮被吞掉（弹出层下面不能滚正文）。
            if with_cell(|c| {
                c.state
                    .as_ref()
                    .is_some_and(|s| s.menu.focus != crate::menu::Focus::Document)
            }) {
                return LRESULT(0);
            }
            // **D02**：Shift+滚轮 = 水平滚动。
            let shift = (unsafe {
                windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(
                    windows::Win32::UI::Input::KeyboardAndMouse::VK_SHIFT.0 as i32,
                )
            } as u16
                & 0x8000)
                != 0;
            if shift {
                if let Some(lines) = wheel_lines(wparam) {
                    with_cell(|c| {
                        if let Some(s) = c.state.as_mut() {
                            let max = s.scroll_columns.saturating_sub(s.viewport.columns);
                            s.x_offset = (i64::from(s.x_offset) + i64::from(lines) * 3)
                                .clamp(0, i64::from(max)) as u32;
                            s.pending = DirtyRegion::body_only();
                        }
                    });
                    invalidate(hwnd, DirtyRegion::body_only());
                }
                return LRESULT(0);
            }
            // **批次 2.1**：指针在侧边栏上时，滚轮滚的是**树**，不是正文。
            //
            // 判据：`GET_X/Y_LPARAM` 给的是**屏幕**坐标，而侧边栏的几何是客户区
            // 坐标 —— 所以先 `ScreenToClient`。这个转换只在滚轮消息里做一次
            // （滚轮是低频事件），不进任何热路径。
            //
            // 为什么必须分开：用户在侧边栏上滚轮想找文件，正文跟着动一屏是最
            // 典型的一类「这程序不听使唤」。两者共用一个 `ScrollOp::Scroll`
            // 就等于让这个 bug 有入口 —— 所以 `TreeScroll` 是**独立**的变体。
            let (x, y) = screen_to_client(hwnd, lparam);
            // **P1**：设置页是模态 —— 滚轮只滚页面里的列表，页面外一律吞掉
            // （否则「在设置页上滚滚轮、正文跟着动一屏」）。
            if settings_open() {
                let over_settings = with_cell(|c| {
                    c.state
                        .as_ref()
                        .is_some_and(|s| s.settings_last_layout.contains(x, y))
                });
                if over_settings {
                    if let Some(lines) = wheel_lines(wparam) {
                        post_request(ScrollOp::SettingsScroll(lines));
                    }
                }
                return LRESULT(0);
            }
            let over_tree = with_cell(|c| {
                c.state
                    .as_ref()
                    .map(|s| crate::filetree::hit_test(&s.tree_last_layout, x, y))
                    .is_some_and(|h| h != crate::filetree::TreeHit::None)
            });
            if over_tree {
                if let Some(lines) = wheel_lines(wparam) {
                    post_request(ScrollOp::TreeScroll(lines));
                }
                return LRESULT(0);
            }
            // **批次 3.2**：指针在结果列表上时，滚轮滚的是**结果列表**。
            //
            // 与侧边栏那一段同一条纪律（`ResultsScroll` 是独立变体，不走
            // `ScrollRequest`）——「在侧边栏上滚滚轮、正文跟着动一屏」是最典型的
            // 一类「这程序不听使唤」。判据用**上一帧真的画出去**的几何。
            let over_results = with_cell(|c| {
                c.state
                    .as_ref()
                    .is_some_and(|s| s.results_last_layout.panel.is_some_and(|p| p.contains(x, y)))
            });
            if over_results {
                if let Some(lines) = wheel_lines(wparam) {
                    post_request(ScrollOp::ResultsScroll(lines));
                }
                return LRESULT(0);
            }
            // **批次 4.1**：指针在大纲侧栏上时，滚轮滚的是**大纲**。
            //
            // 与上面两段同一条纪律（`OutlineScroll` 是独立变体，不走
            // `ScrollRequest`）。判据用**上一帧真的画出去**的几何 ——
            // 与 `over_tree` / `over_results` 逐字相同。
            let over_outline = with_cell(|c| {
                c.state.as_ref().is_some_and(|s| {
                    s.outline_last_layout
                        .panel
                        .is_some_and(|p| p.contains(x, y))
                })
            });
            if over_outline {
                if let Some(lines) = wheel_lines(wparam) {
                    post_request(ScrollOp::OutlineScroll(lines));
                }
                return LRESULT(0);
            }
            // **批次 4.3**：指针在**预览**上时，滚轮滚的是预览。
            //
            // # 位置：在最后（与 `over_tree` / `over_results` / `over_outline` 并列）
            //
            // 四者对**像素**互不相同：左边那条垂直通道上至多一个（三选一），而预览
            // 在**右边** —— 所以判据的先后顺序不影响结果。写在最后只是让「左侧三样
            // 先判」这一点在源码上可见（与 `paint` 里的绘制次序一致）。
            let over_preview = with_cell(|c| {
                c.state.as_ref().is_some_and(|s| {
                    s.preview_last_layout
                        .panel
                        .is_some_and(|p| p.contains(x, y))
                })
            });
            if over_preview {
                if let Some(lines) = wheel_lines(wparam) {
                    post_request(ScrollOp::PreviewScroll(lines));
                }
                return LRESULT(0);
            }
            if let Some(req) = wheel_request(wparam) {
                post_request(ScrollOp::Scroll(req));
            }
            LRESULT(0)
        }
        WM_VSCROLL => {
            if let Some(req) = vscroll_request(wparam) {
                post_request(ScrollOp::Scroll(req));
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            handle_key(hwnd, wparam, lparam);
            LRESULT(0)
        }
        // **E10**：把拖进来的路径交给主线程，逐个 open_into_window。
        WM_DROPFILES => {
            let paths = projectdocs_platform::dropped_files(
                windows::Win32::UI::Shell::HDROP(wparam.0 as _),
            );
            if !paths.is_empty() {
                post_request(ScrollOp::OpenPaths(paths));
            }
            LRESULT(0)
        }
        // ── **输入法问「光标在屏幕上哪儿」**（`WM_IME_REQUEST`）───────────
        //
        // # 这条消息就是「豆包打不进字」的根因
        //
        // `0x0288` 是 `WM_IME_REQUEST`（**不是** `WM_IME_STARTCOMPOSITION` ——
        // 那是 0x010D，见 `crate::ime` 里日志表的注释）：输入法发问、窗口回答，
        // `wParam` 是 `IMR_*`。豆包发来的 `wParam = 6` 是
        // `IMR_QUERYCHARPOSITION` —— 「光标在屏幕上的哪个像素」。
        //
        // 本程序原来落到 `DefWindowProc` → 返回 0 → 输入法认定「不知道光标在哪」，
        // 于是合成串摆不出来，干脆不往下走（用户看到的正是「拼音打不进去」）。
        // 日志里那一串被误读成 `WM_IME_STARTCOMPOSITION wparam=0x6` 的行就是它。
        //
        // 回答只需要三样东西：光标的屏幕坐标、行高、客户区矩形 ——
        // `AppState::caret_client` 每帧由 `paint` 记好（见该字段文档）。
        0x0288 => answer_ime_request(hwnd, wparam, lparam),
        // ── **IMM32 / CUAS 的合成串**（`WM_IME_STARTCOMPOSITION` /
        //    `WM_IME_COMPOSITION` / `WM_IME_ENDCOMPOSITION`，0x010D / 0x010F / 0x010E）
        //
        // # 什么时候这条路是**主路**
        //
        // TSF 会话建不起来时（`PDC_IME=imm` 或初始化失败），本窗口就是一个普通的
        // IMM32 应用：合成串由 CUAS 桥用这三条消息送过来。不处理它们，输入法就只能
        // 靠 `WM_IME_CHAR` 一个个字地送（微软拼音会这么退化），而「先拼音后上屏」
        // 的输入法（豆包这类）会**什么都不送** —— 用户看到的就是「打不进字」。
        //
        // # TSF 开着时为什么**不**处理
        //
        // 两条路都能到「上屏」这一步。TSF 开着时合成串走 `crate::tsf` 的存储
        // （`OnEndComposition` → `insert_committed_text`），若这里再插一次就成了
        // 双份。所以这三个分支在 TSF 可用时原样交给 `DefWindowProcW`。
        0x010D => {
            // 合成开始：清掉上一段（正常路径上它已经在上屏时被清空了）。
            if !crate::tsf::enabled() {
                set_composing(hwnd, None);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        0x010E => {
            // 合成结束：没有结果串就只把「正在拼」的串清掉（取消合成时是这种）。
            if !crate::tsf::enabled() {
                set_composing(hwnd, None);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        0x010F => {
            if !crate::tsf::enabled() {
                let frame = crate::ime::composition_frame(lparam.0 as u32);
                let (interim, result) = crate::ime::read_composition(hwnd, frame);
                if interim.is_some() || result.is_some() {
                    crate::ime::note_produced();
                }
                // ① 正在拼的串 → 画在光标处（不进文档）。
                if frame.interim {
                    set_composing(hwnd, interim);
                }
                // ② 上屏结果 → 走主线程的唯一写路径。
                if let Some(text) = result {
                    if !text.is_empty() {
                        set_composing(hwnd, None);
                        // 同样的字马上还会以 `WM_IME_CHAR`（→ 默认窗口过程翻成
                        // `WM_CHAR`）再来一遍。先记下来，`WM_CHAR` 那边会跳掉。
                        crate::ime::remember_composition_result(&text);
                        post_request(ScrollOp::CommitText(text));
                    }
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CHAR => {
            // **A06**：字符与按键走同一张模式表。关窗对话框开着时一个字符都不能
            // 进文档（否则按 S 会同时插入 s，保存快照不含它 → edited_during 留在
            // 面板里）。菜单开着时同理。
            let unit = (wparam.0 & 0xFFFF) as u16;
            // **去重**：刚通过 `WM_IME_COMPOSITION` 的 `GCS_RESULTSTR` 插过的字，
            // 输入法还会以 `WM_IME_CHAR` 再送一遍（默认窗口过程把它翻成 `WM_CHAR`）。
            // 不去重文档里就是「你好你好」（实测）。
            if !crate::ime::accept_char(unit) {
                return LRESULT(0);
            }
            // 输入法确实送出了字 —— 吞键计数清零（提示不该再出现）。
            crate::ime::note_produced();
            let decoded = with_cell(|cell| {
                let Some(s) = cell.state.as_mut() else {
                    return None;
                };
                feed_char_unit(&mut s.high_surrogate, unit)
            });
            if let Some(c) = decoded {
                if c.is_control() {
                    // 控制字符由 `WM_KEYDOWN` 处理（见下）。
                } else {
                    // **两个谓词必须在 `with_cell` 之外求值。**
                    //
                    // `results_is_idle` / `palette_open` 自己会去锁 `CELL`；把它们
                    // 写在闭包里就是在持有 `CELL` 的同时再锁一次 —— `std::sync::Mutex`
                    // 不可重入，主线程会**自己把自己锁死**。表现是「敲任意一个可打印
                    // 字符，编辑器整个窗口不再响应」（实测：WM_KEYDOWN → 消息循环里的
                    // `TranslateMessage` 生成 WM_CHAR → 这里死锁；进程 CPU 停在 0）。
                    //
                    // 这不是理论风险：`results_is_idle()` 与 `palette_open()` 是
                    // 两个真实函数，不是宏；只有在进入闭包之前先取好值才安全。
                    let results_idle = results_is_idle();
                    let palette = palette_open();
                    let route = with_cell(|cell| {
                        let s = cell.state.as_ref();
                        char_route(
                            s.is_some_and(|s| s.menu.focus != crate::menu::Focus::Document),
                            s.is_some_and(|s| s.close_dialog.is_some()),
                            s.is_some_and(|s| s.settings.is_some()),
                            s.is_some_and(|s| s.prompt.is_some()),
                            s.is_some_and(|s| s.search_bar.is_some()),
                            s.is_some_and(|s| s.quick.is_some()),
                            results_idle,
                            palette,
                        )
                    });
                    match route {
                        CharRoute::Swallow => {}
                        CharRoute::Settings => post_request(ScrollOp::SettingsChar(c)),
                        CharRoute::Prompt => post_request(ScrollOp::Char(c)),
                        CharRoute::Search => post_request(ScrollOp::SearchChar(c)),
                        CharRoute::Quick => post_request(ScrollOp::QuickChar(c)),
                        CharRoute::Palette => post_request(ScrollOp::PaletteChar(c)),
                        CharRoute::Type => post_request(ScrollOp::TypeChar(c)),
                    }
                }
            }
            LRESULT(0)
        }
        // ── 阶段六批次 3：`Alt` 组合键 ────────────────────────────────
        //
        // # 为什么必须单独接 `WM_SYSKEYDOWN`
        //
        // 按住 `Alt` 时 Windows 派发的是 `WM_SYSKEYDOWN`（不是 `WM_KEYDOWN`）。
        // 菜单助记键、`Alt+Z`（软换行）与搜索条的 `Alt+C/W/E/R` 全在这条消息上。
        // 本批次只**新增**这一条分支：它把同一批键位交给既有的 `handle_key`，
        // 于是那些键的行为与之前完全一致（之前它们只在 `WM_KEYDOWN` 分支里，
        // 而真实窗口上根本走不到 —— 这也是本批次顺手修掉的一条既有缺口）。
        WM_SYSKEYDOWN => {
            use windows::Win32::UI::Input::KeyboardAndMouse as K;
            let vk = (wparam.0 & 0xFFFF) as u16;
            // SAFETY: GetKeyState 无前置条件。
            let pressed = |vk: i32| -> bool {
                (unsafe { K::GetKeyState(vk) } as u16 & 0x8000) != 0
            };
            let ctrl = pressed(0x11);
            let shift = pressed(0x10);
            let alt = pressed(0x12);
            if vk == 0x12 {
                // 单独按 `Alt`：先记下来，`WM_SYSKEYUP` 时再决定要不要切菜单栏。
                with_cell(|c| {
                    if let Some(s) = c.state.as_mut() {
                        s.alt_pending = true;
                    }
                });
                return LRESULT(0);
            }
            with_cell(|c| {
                if let Some(s) = c.state.as_mut() {
                    s.alt_pending = false;
                }
            });
            match menu_key_event(hwnd, vk, ctrl, shift, alt) {
                MenuKeyRoute::Handled => return LRESULT(0),
                // 系统键（`Alt+F4` / `Alt+Space` / `Alt+Tab`）必须交回默认过程：
                // 菜单层已经关掉了，但关窗 / 系统菜单 / 切窗口是系统的动作。
                MenuKeyRoute::PassSystem => {
                    return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
                }
                MenuKeyRoute::PassKeyOps => {
                    handle_key(hwnd, wparam, lparam);
                    return LRESULT(0);
                }
                MenuKeyRoute::NotHandled => {}
            }
            // 系统键：`Alt+F4` / `Alt+Space` / `Alt+Tab` 必须原样交回。
            if alt && !ctrl && !shift && matches!(vk, 0x73 | 0x20 | 0x09) {
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            let prompt_open = with_cell(|c| c.state.as_ref().is_some_and(|s| s.prompt.is_some()));
            // **P1**：设置页也算「输入模式」—— `Alt+<字母>` 必须交回 `key_ops` 被吞掉，
            // 而不是在页面上面弹一个菜单（页面是模态的）。
            let mode_open = prompt_open
                || close_prompt_open()
                || search_open()
                || quick_open()
                || settings_open();
            if mode_open {
                // 输入模式里 `Alt+E` 等仍是搜索条的开关（见 `key_ops`）。
                handle_key(hwnd, wparam, lparam);
                return LRESULT(0);
            }
            if alt && !ctrl && !shift && menu_is_available() {
                if let Some(menu) = crate::menu::mnemonic_for_vk(vk) {
                    with_cell(|c| {
                        if let Some(s) = c.state.as_mut() {
                            s.suppress_syschar = true;
                        }
                    });
                    post_request(ScrollOp::MenuOpen(menu));
                    return LRESULT(0);
                }
            }
            // 其余 `Alt+<键>`（`Alt+Z` / `Shift+Alt+1/0`）与普通按键走同一条表。
            handle_key(hwnd, wparam, lparam);
            LRESULT(0)
        }
        WM_SYSKEYUP => {
            use windows::Win32::UI::Input::KeyboardAndMouse as K;
            let vk = (wparam.0 & 0xFFFF) as u16;
            if vk == K::VK_MENU.0 {
                let pending = with_cell(|c| {
                    let Some(s) = c.state.as_mut() else {
                        return false;
                    };
                    let p = s.alt_pending;
                    s.alt_pending = false;
                    p
                });
                if pending {
                    // **A06**：确认面板开着时，单独 Alt 不能把菜单层拉起来。
                    if with_cell(|c| {
                        c.state.as_ref().is_some_and(|s| s.close_dialog.is_some())
                    }) {
                        return LRESULT(0);
                    }
                    let menu_open = with_cell(|c| {
                        c.state
                            .as_ref()
                            .is_some_and(|s| s.menu.focus != crate::menu::Focus::Document)
                    });
                    if menu_open {
                        close_menu(hwnd);
                    } else {
                        post_request(ScrollOp::MenuBar);
                    }
                }
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_SYSCHAR => {
            let suppress = with_cell(|c| {
                let Some(s) = c.state.as_mut() else {
                    return false;
                };
                let v = s.suppress_syschar;
                s.suppress_syschar = false;
                v
            });
            let menu_open = with_cell(|c| {
                c.state
                    .as_ref()
                    .is_some_and(|s| s.menu.focus != crate::menu::Focus::Document)
            });
            if suppress || menu_open {
                // 吞掉助记键产生的 `WM_SYSCHAR`，否则系统会响一声。
                LRESULT(0)
            } else {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_ACTIVATE => {
            // **阶段六批次 3**：窗口失活 → 收起菜单（否则 Alt+Tab 回来会看到一个
            // 旧弹出层）。
            //
            // **TSF**：窗口得失活就是输入法上下文的 push/pop 时刻 —— 输入法只在
            // 「有焦点的上下文」上收键。放在这里而不是 `WM_SETFOCUS`：TSF 的
            // 上下文是**文档级**的，窗口被别的窗口盖住时它也不该继续收键。
            crate::tsf::on_focus((wparam.0 & 0xFFFF) != 0);
            // 输入法「开 / 关」与「中 / 英」的真实状态（诊断日志里最有用的两行之一）。
            crate::ime::status_report(hwnd.0 as isize);
            if (wparam.0 & 0xFFFF) == 0 {
                close_menu(hwnd);
                clear_chrome_hover(hwnd);
                post_request(ScrollOp::CancelTabDrag);
                // **P3**：窗口失活 = 用户去看别的窗口了 —— `on_focus_lost` 模式的
                // 自动保存在这里记一个标志（真正的保存在主循环里做）。
                note_focus_lost();
            } else if tree_refresh_on_activate()
                && with_cell(|c| c.state.as_ref().is_some_and(|s| s.tree.is_some()))
            {
                // **E18**：回到窗口时重读一次根目录（外部新建/删除可见）。
                post_request(ScrollOp::RefreshTreeFromDisk);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        // ── P4b：鼠标定位 / 拖动选词 ──────────────────────────────────────
        //
        // 三条消息都只把坐标投邮箱（`wnd_proc` 不做 IO、不碰 `Document`）。
        //
        // # `SetCapture` 是拖动选词的**前提**
        //
        // 不抓鼠标的话，`WM_MOUSEMOVE` 只在指针位于客户区内时才来 —— 用户往下拖到
        // 窗口外面（选到屏幕下方的行）就再也收不到消息，选区会卡住不再增长。
        // `SetCapture` 让所有鼠标消息都转给本窗口，直到 `ReleaseCapture`。
        //
        // 配对的 `ReleaseCapture` 在 `WM_LBUTTONUP`；**不能**只在 `WM_MOUSEMOVE`
        // 里判断键是否松开 —— 松开的那一刻可能正好在客户区外，那条消息收不到。
        // **阶段六批次 2（FR-8.3.7）**：中键关闭标签。常量用数值而不是
        // `windows` 的导出名（`WM_MBUTTONDOWN` 在 0.62 里没有按预期导出）。
        0x0207 => {
            let (x, y) = mouse_xy(lparam);
            post_request(ScrollOp::MiddleClick { x, y });
            LRESULT(0)
        }
        // **阶段六批次 2（FR-8.3.9）**：右键标签 → 标签右键菜单。
        0x0204 => {
            let (x, y) = mouse_xy(lparam);
            post_request(ScrollOp::TabContext { x, y });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = mouse_xy(lparam);
            // **P6（重做）**：关窗确认对话框是**模态**的 —— 先问「点到了哪个按钮」，
            // 然后无论点在哪儿都**吞掉**这一次点击（卡片外面也一样）。
            //
            // 三条理由：
            // ① 「点正文 = 把光标挪过去」在对话框开着时没有意义，而且会让用户以为
            //    那个问题已经消失了（光标动了、文字没动）；
            // ② 命中用的是**上一帧真的画出去**的几何（`Dialog::layout`），与绘制
            //    同源，所以「看到的位置」与「点到的位置」不可能分叉；
            // ③ 点卡片空白处不取消（见 `close::Layout::hit` 的文档）：静默取消是
            //    一次不可见的"放弃"，而这个对话框问的正是要不要放弃。
            let hit_button = with_cell(|c| {
                c.state
                    .as_ref()
                    .and_then(|s| s.close_dialog.as_ref())
                    .and_then(|d| d.hit(x, y))
            });
            if close_prompt_open() {
                if let Some(choice) = hit_button {
                    post_request(ScrollOp::CloseChoice(choice));
                }
                return LRESULT(0);
            }
            let clicks = click_count();
            let alt = (unsafe {
                windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(
                    windows::Win32::UI::Input::KeyboardAndMouse::VK_MENU.0 as i32,
                )
            } as u16
                & 0x8000)
                != 0;
            let ctrl = (unsafe {
                windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(
                    windows::Win32::UI::Input::KeyboardAndMouse::VK_CONTROL.0 as i32,
                )
            } as u16
                & 0x8000)
                != 0;
            // **D08**：Shift+单击 = 从当前 anchor 扩选，而不是把光标放到新位置。
            let shift = (unsafe {
                windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(
                    windows::Win32::UI::Input::KeyboardAndMouse::VK_SHIFT.0 as i32,
                )
            } as u16
                & 0x8000)
                != 0;
            // **D08**：把本次点击粒度记下来；拖动分支按它扩选（双击后拖=按词）。
            with_cell(|c| {
                if let Some(s) = c.state.as_mut() {
                    s.drag_granularity = granularity_for_clicks(clicks);
                }
            });
            // SAFETY: 抓鼠标只影响本线程的消息路由，无前置条件。
            unsafe {
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetCapture(hwnd);
            }
            post_request(ScrollOp::ClickAt {
                x,
                y,
                clicks,
                drag: false,
                alt,
                ctrl,
                shift,
            });
            LRESULT(0)
        }
        // **E09**：正文区显示 I-beam（文本光标），其余客户区保持箭头。
        WM_SETCURSOR => {
            // **P6（重做）**：对话框开着时没有"文本区"这回事 —— 整个客户区都是箭头
            // （三个按钮不是可拖选的文本，I-beam 会让人以为能在对话框里选字）。
            if close_prompt_open() {
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            if (lparam.0 & 0xFFFF) == 1 {
                let mut pt = windows::Win32::Foundation::POINT::default();
                // SAFETY: 取当前光标位置并换算到客户区；失败时保持默认箭头。
                if unsafe {
                    windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt).is_ok()
                        && windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt)
                            .as_bool()
                } {
                    let (_, h) = client_size(hwnd);
                    let scale = projectdocs_platform::dpi_scale(hwnd);
                    let body_top = chrome_body_top(hwnd);
                    let body_bottom = h - view::scaled_status_bar_height(scale);
                    if cursor_is_ibeam(pt.y, body_top, body_bottom) {
                        // SAFETY: IDC_IBEAM 是系统资源；SetCursor 只改本线程光标。
                        unsafe {
                            let _ = windows::Win32::UI::WindowsAndMessaging::SetCursor(Some(
                                windows::Win32::UI::WindowsAndMessaging::LoadCursorW(
                                    None,
                                    windows::Win32::UI::WindowsAndMessaging::IDC_IBEAM,
                                )
                                .unwrap_or_default(),
                            ));
                        }
                        return LRESULT(1);
                    }
                }
            }
            // SAFETY: 其余情形交回系统（箭头/边框缩放光标）。
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_MOUSEMOVE => {
            // **P6（重做）**：对话框开着时，鼠标移动只有一个含义 —— 悬停在哪一个按钮上。
            //
            // # 为什么在这里直接改状态（与窗口控件的 hover 同一条纪律）
            //
            // 邮箱那条路的每个动作都走「读文档 → 重排 → 重绘」；而悬停只需要改一个
            // `Option<usize>`，并且**只在真的变了**的时候重画一次正文区。
            // 走邮箱会让鼠标划过对话框时触发一串与文档无关的重排。
            {
                let (x, y) = mouse_xy(lparam);
                let changed = with_cell(|c| {
                    let Some(s) = c.state.as_mut() else {
                        return None;
                    };
                    let dialog = s.close_dialog.as_mut()?;
                    let hover = dialog
                        .layout
                        .buttons
                        .iter()
                        .position(|(_, r)| r.contains(x, y));
                    Some(dialog.set_hover(hover))
                });
                if let Some(changed) = changed {
                    if changed {
                        invalidate(hwnd, DirtyRegion::body_only());
                    }
                    return LRESULT(0);
                }
            }
            // **阶段六批次 1（FR-8.2）**：窗口控件的 hover。
            //
            // # 为什么它在这里直接改状态，而不走邮箱
            //
            // 邮箱那条路的每个动作都走「读文档 → 重排 → 重绘」（有界但仍是几百 µs）。
            // hover 只需要改一个 `Option<usize>` 并在**变化时**重画标题行那一条 ——
            // 走邮箱会让鼠标划过标题栏时触发一串与文档无关的重排。
            //
            // 依据 NFR-8.7（mouse move ≤ 5 µs）：这里是一次 `with_cell` + 几次比较。
            {
                let (x, y) = mouse_xy(lparam);
                // **阶段六批次 3**：进入窗口后装一次 `TME_LEAVE`，于是指针从
                // 菜单栏直接移出窗口时也能收到 `WM_MOUSELEAVE` 去清 hover。
                let need_track = with_cell(|c| {
                    let Some(s) = c.state.as_mut() else {
                        return false;
                    };
                    if s.chrome_mode == crate::chrome_mode::ChromeMode::Classic
                        || s.mouse_leave_tracked
                    {
                        return false;
                    }
                    s.mouse_leave_tracked = true;
                    true
                });
                if need_track {
                    // SAFETY: hwnd 有效；tme 是栈上结构，调用期间有效。
                    unsafe {
                        let mut tme = windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<
                                windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT,
                            >() as u32,
                            dwFlags: windows::Win32::UI::Input::KeyboardAndMouse::TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = windows::Win32::UI::Input::KeyboardAndMouse::TrackMouseEvent(&mut tme);
                    }
                }
                note_chrome_hover(hwnd, x, y);
            }
            // 只在左键按着时算拖动：否则每次移动都会投一个请求、白白重排一屏。
            if (wparam.0 & 0x0001) != 0 {
                let (x, y) = mouse_xy(lparam);
                let alt = (unsafe {
                    windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(
                        windows::Win32::UI::Input::KeyboardAndMouse::VK_MENU.0 as i32,
                    )
                } as u16
                    & 0x8000)
                    != 0;
                let ctrl = (unsafe {
                    windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(
                        windows::Win32::UI::Input::KeyboardAndMouse::VK_CONTROL.0 as i32,
                    )
                } as u16
                    & 0x8000)
                    != 0;
                let shift = (unsafe {
                    windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(
                        windows::Win32::UI::Input::KeyboardAndMouse::VK_SHIFT.0 as i32,
                    )
                } as u16
                    & 0x8000)
                    != 0;
                // **D08**：拖到正文上下边缘之外时先滚一行，再让 ClickAt 在新视口里
                // 扩选。邮箱顺序保证 apply_scroll 先于 apply_click。
                let (_, client_h) = client_size(hwnd);
                let body_top = chrome_top();
                let body_bottom = (client_h
                    - view::scaled_status_bar_height(projectdocs_platform::dpi_scale(hwnd)))
                .max(body_top);
                let delta = drag_autoscroll_lines(y, body_top, body_bottom, 8);
                if delta != 0 {
                    post_request(ScrollOp::Scroll(crate::scroll::ScrollRequest::Lines(delta)));
                }
                post_request(ScrollOp::ClickAt {
                    x,
                    y,
                    clicks: 1,
                    drag: true,
                    alt,
                    ctrl,
                    shift,
                });
                post_request(ScrollOp::TabDragMove { x, y });
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            // **修复（最大化按钮点击无效）**：标题栏上的最大化按钮按下时收到的是
            // `WM_NCLBUTTONDOWN`（`WM_NCHITTEST` 返回 `HTMAXBUTTON`），而**松开**
            // 却回到客户区来（真窗口实测：`0x00A1 wparam=0x9` 之后跟的是
            // `0x0202 WM_LBUTTONUP`，没有 `WM_NCLBUTTONUP`）。
            //
            // 于是「按下」与「松开」被系统分到了两条消息里，而这两条在旧实现里
            // 互不相识 —— 用户看到的就是「点最大化没反应」。这里在客户区入口把
            // 那颗按下标记收掉，动作走**同一个** `window_button_click`。
            if MAX_BTN_PRESSED.swap(false, std::sync::atomic::Ordering::Relaxed) {
                // 按下时抓过鼠标（`WM_NCLBUTTONDOWN` 里那次 `SetCapture`），这里配对释放。
                // SAFETY: 与那次 `SetCapture` 配对；没抓过时调用也无害。
                unsafe {
                    let _ = windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture();
                }
                window_button_click(hwnd, 1);
                return LRESULT(0);
            }
            let (mx, my) = mouse_xy(lparam);
            if with_cell(|c| {
                c.state
                    .as_ref()
                    .is_some_and(|s| s.menu.focus != crate::menu::Focus::Document)
            }) {
                // **E15**：菜单命令在抬起时执行（按下只记下按在哪一行）。
                post_request(ScrollOp::MenuRelease { x: mx, y: my });
            }
            with_cell(|c| {
                if let Some(s) = c.state.as_mut() {
                    s.scrollbar_drag = false;
                    s.hscrollbar_drag = false;
                }
            });
            // SAFETY: 与上面的 `SetCapture` 配对。没抓过时调用也无害。
            unsafe {
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture();
            }
            // **阶段六批次 4**：松开鼠标 = 按钮回到 hover 态。
            let was_pressed = with_cell(|c| {
                let Some(s) = c.state.as_mut() else {
                    return false;
                };
                let p = s.toolbar_pressed.take().is_some();
                if p {
                    s.pending.merge(DirtyRegion::toolbar_only());
                }
                p
            });
            if was_pressed {
                invalidate(hwnd, DirtyRegion::toolbar_only());
            }
            // **阶段六批次 5（FR-8.12.3）**：松开 = 结束拖动；没越过阈值时只清理。
            post_request(ScrollOp::TabDragDrop);
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            // **阶段六批次 3**：指针离开窗口 → 清掉全部 hover（菜单层不因此关闭）。
            with_cell(|c| {
                if let Some(s) = c.state.as_mut() {
                    s.mouse_leave_tracked = false;
                }
            });
            clear_chrome_hover(hwnd);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            // **B13**：窗口被拖到另一块 DPI 不同的显示器 / DPI 设置改变。
            // 用系统建议的矩形重设窗口；随后的 `WM_SIZE` 会重算 page_rows、侧栏
            // 与预览，`SIZE_PENDING` 是那条路径的既有入口。不处理这条消息时，
            // 字体按旧 DPI 画在新像素密度上，窗口客户区也不会跟着缩放。
            let suggested = lparam.0 as *const RECT;
            if !suggested.is_null() {
                let r = unsafe { *suggested };
                let (x, y, w, h) = dpi_suggested_window_rect(r);
                // SAFETY: hwnd 是本进程窗口；suggested 由系统在 lparam 里给出。
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                        hwnd,
                        None,
                        x,
                        y,
                        w,
                        h,
                        windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                            | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
                    );
                }
            }
            SIZE_PENDING.store(true, std::sync::atomic::Ordering::Relaxed);
            invalidate(hwnd, DirtyRegion::whole());
            LRESULT(0)
        }
        // **修复（输入法候选框贴错地方）**：窗口**移动**时可见光标位置没变，
        // 但候选框用的是**屏幕**坐标（`ime::candidate_point` 里那次 `ClientToScreen`）
        // —— 屏幕位置变了，而 `AppState::ime_point` 缓存的是客户区点。所以移动之后
        // 必须作废缓存，让下一帧重新贴一次；否则拖动窗口之后候选框会停在旧位置。
        WM_MOVE => {
            with_cell(|c| {
                if let Some(s) = c.state.as_mut() {
                    s.ime_point = None;
                }
            });
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_SIZE => {
            // 尺寸变了：视口行数要重算，整窗重绘。
            //
            // R5 的改动只有一点：`page_rows` 从新的客户区高度重新算出来，
            // 否则 `PageDown` 会一直按「窗口刚建时那么大」翻页。
            //
            // **阶段六批次 1（PLAN §1.6 的既有偏差修正）**：正文高度现在由
            // `body_height_for` 给 —— 它扣掉了 chrome 三行。批次 1 之前这里只扣
            // 状态栏，而 `draw_frame` 又把正文下移了标签栏高度，于是「`page_rows`
            // 以为能显示 N 行、实际只画得下 N-1 行」（`view.rs` 那段注释如实记着）。
            // chrome 变成三行之后那条偏差会放大成「PageDown 少走两行」，不能再留。
            let (w, h) = projectdocs_platform::size_from_lparam(lparam);
            let scale = projectdocs_platform::dpi_scale(hwnd);
            let rows = crate::scroll::rows_for_height(
                body_height_for(w, h, scale),
                view::scaled_line_height(scale),
            );
            // **阶段六批次 1**：最大化状态变了（`WM_SIZE` 是它必然发生的两个点之一，
            // 另一个是 `paint`）。刷新它，`WM_NCHITTEST` 读缓存。
            //
            // **修复（状态落后一帧）**：走 `refresh_maximized` —— 它同时把返回值
            // 写回缓存，于是「本地判断」与「全局缓存」不可能各说各话。
            let maximized = refresh_maximized(hwnd);
            // **R6**：状态栏能放多少码元。状态栏字体比正文小（`-15` vs `-15`，但
            // 状态栏是非等宽的雅黑），这里按「半个字宽」保守估：宁可早一点开始省略，
            // 也不要让文字被窗口右边框硬切。左边留 10 px 内边距 + 右侧留 10 px。
            let capacity = view::status_capacity_units(w, scale);
            with_cell(|c| {
                if let Some(s) = c.state.as_mut() {
                    s.page_rows = rows;
                    s.viewport.page_rows = rows;
                    s.status_parts.max_units = capacity;
                    // 宽度变了 → 状态栏文字要按新容量重拼一次。
                    let total = s.total_segment.clone();
                    let pos = position_segment(s.viewport.top_line, s.viewport.exact);
                    s.status = s
                        .status_parts
                        .render_with_position(total.as_deref(), Some(&pos), s.theme);
                    s.pending = DirtyRegion::whole();
                }
            });
            // SAFETY: 交给系统默认处理（它负责重排边框/客户区并失效新增区域）。
            //
            // # 批次 1.2：宽度变了 → 标签栏要重排
            //
            // 必须在 `DefWindowProcW` **之后**：它会改客户区尺寸，而
            // `refresh_tabs` 要读新的客户区宽度算布局。放在前面就会按旧宽度
            // 算出「标签只铺到旧窗口的右边」。
            let result = unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            // **阶段六批次 1c**：「客户区 == 窗口」这条不变量的自愈。
            //
            // # 它防的是什么
            //
            // `modern` 下 `WM_NCCALCSIZE` 返回 0 = 客户区覆盖整窗，于是**未最大化**时
            // 客户区尺寸必须与窗口尺寸逐像素相等。而 `WM_NCCALCSIZE` 只在
            // 「窗口矩形变了」时由系统派发 —— `SetWindowPos` **不带宽高重算标志**、
            // 或第三方用 `MoveWindow` 改尺寸时，它可能一次都不来，客户区就停在旧值。
            //
            // 实测（真窗口，200% DPI）：最大化后 `SetWindowPos(1200×800)` →
            // `window=1200x800` 但 `client=3840x2064` —— 一屏内容画进一个 1200×800
            // 的窗口，用户看到的就是「排版全乱」。那正是本批次要修的第二个症状。
            //
            // 修法不是「猜现在该多大」，而是**让系统重算一次**：补一条
            // `SWP_FRAMECHANGED`，系统就会再问一次 `WM_NCCALCSIZE`（我们的配方
            // 在那里保证答案正确）。
            //
            // # 为什么不会递归
            //
            // 重算之后客户区就等于窗口尺寸了，下面这次判断不再成立。
            // 最大化时客户区**应当**小于窗口（工作区 vs 屏幕），所以那条分支跳过。
            //
            // # 为什么只看 `modern`
            //
            // classic 下 `WM_NCCALCSIZE` 交回系统，窗口有真的 NC 区，
            // 「客户区 == 窗口」本来就不成立。
            if chrome_mode_from_u8(CHROME_MODE.load(std::sync::atomic::Ordering::Relaxed))
                == crate::chrome_mode::ChromeMode::Modern
            {
                let (cw, ch) = client_size(hwnd);
                let mut wr = RECT::default();
                // SAFETY: hwnd 有效；wr 是栈上结构。
                let got_window = unsafe {
                    windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut wr)
                }
                .is_ok();
                if got_window {
                    let (ww, wh) = (wr.right - wr.left, wr.bottom - wr.top);
                    // ① 客户区比窗口还大 —— 任何模式下都不可能（外部改过窗口尺寸
                    //    却没走 `WM_NCCALCSIZE`）。
                    // ② 未最大化时客户区必须**等于**窗口（`modern` 的配方）。
                    let stale = cw > ww || ch > wh || (!maximized && (cw != ww || ch != wh));
                    if stale {
                        // SAFETY: 只请求重算 NC 区，不动位置与尺寸。
                        unsafe {
                            let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                                hwnd,
                                None,
                                0,
                                0,
                                0,
                                0,
                                windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE
                                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE
                                    | windows::Win32::UI::WindowsAndMessaging::SWP_FRAMECHANGED,
                            );
                        }
                    }
                }
            }
            // **阶段六批次 4**：窗口变大时系统通常只失效「新暴露的 L 形区域」。
            // 我们的自绘 chrome 每一帧都按**新的**客户区重排，如果 `WM_PAINT` 的
            // 裁剪区只有那块 L 形，旧标题行 / 旧状态栏就会留在原处 —— 真窗口把
            // 1024×640 拉到 1600×900 时看到的正是「两套窗口控件 + 两条状态栏」。
            //
            // 这里补一次全窗失效（不立刻 `UpdateWindow`：让同一个 `WM_PAINT`
            // 合并系统那次与这次），保证下一次绘制的裁剪区覆盖整个客户区。
            // SAFETY: hwnd 有效；`None` = 整个客户区。
            let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
            // **修复（尺寸变化后内容不跟着刷新）**：置位给主线程。见
            // [`SIZE_PENDING`] 与 [`refresh_after_resize`] —— 窗口过程拿不到
            // `WindowRun`，侧栏 / 预览 / 浮层的「一屏几行」只能由主线程重算。
            SIZE_PENDING.store(true, std::sync::atomic::Ordering::Relaxed);
            result
        }
        WM_CLOSE => {
            // **P6**：关窗不再是「直接退出」。决策在这里**只投邮箱**，真正的判断与
            // （可能的）保存发生在主线程的消息间隙 —— 理由与所有其它输入一致：
            // `wnd_proc` 拿不到 `Document`，也不能在这里跑嵌套消息循环
            // （关闭确认面板的设计见 `crate::close` 的模块文档）。
            //
            // 返回 `LRESULT(0)` 而不是交给 `DefWindowProcW`：交出去它会**立刻**
            // `DestroyWindow`，那正是我们不想做的。
            post_request(ScrollOp::RequestClose);
            LRESULT(0)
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

/// 窗口过程投给主线程的一次「动作」。
///
/// # 为什么**所有**输入都走这个邮箱（P4b 的纪律）
///
/// `wnd_proc` 是裸函数指针，拿不到 `WindowRun`（`Document` / 索引 / 编辑器全在
/// 那里）。若在窗口过程里直接改文档，就要么再塞一份全局可变状态、要么在
/// `WM_KEYDOWN` 里做 IO —— 前者会让「谁拥有 Document」彻底模糊，后者会让
/// 一次按键在窗口过程里读文件（违反 SPEC §7.1 的启动纪律，也让重入变得可能）。
///
/// 所以窗口过程**只做三件事**：读键码/鼠标坐标 → 投一个 `ScrollOp` → 返回。
/// 真正的编辑、重排、失效全部发生在主线程的消息间隙（[`run_op`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScrollOp {
    /// 滚动或跳转。
    Scroll(crate::scroll::ScrollRequest),
    /// `Ctrl+G`：打开输入条。
    OpenPrompt,
    /// 输入条模式下输入了一个字符。
    Char(char),
    /// 输入条模式下按了退格。
    Backspace,
    /// 输入条模式下按了 Enter（确认跳转）。
    Confirm,
    /// 输入条模式下按了 Esc（取消）。
    Cancel,
    /// **P4b**：正文区的一个可打印字符（已经过一次 UTF-16 → `char` 的解码）。
    ///
    /// 与 `ScrollOp::Char` 的分工：那个只在输入条模式下由 `run_op` 消费，
    /// 这个只在正文模式下消费。分成两个变体而不是加一个 `target` 字段，是因为
    /// 「输入条开着时字符绝不能进文档」这条约束应该在**类型**上可见。
    TypeChar(char),
    /// **P4b**：正文区的一个编辑/导航动作（方向键、回车、退格、剪贴板……）。
    Edit(EditKey),
    /// **P4b**：鼠标单击/拖动定位到 (x, y)（客户区坐标）。
    ClickAt {
        /// 客户区 x。
        x: i32,
        /// 客户区 y。
        y: i32,
        /// 点击次数（1 = 单击、2 = 双击选词、3 = 三击选行）。
        clicks: u8,
        /// 是否是拖动（`WM_MOUSEMOVE` 且左键按着）：拖动只扩选，不改 `anchor`。
        drag: bool,
        /// **FR-2.3**：`Alt` 按住 —— 列选择（Alt+拖动）。
        alt: bool,
        /// **FR-2.3**：`Ctrl` 按住 —— `Ctrl+单击` 加一个光标。
        ctrl: bool,
        /// **D08**：`Shift` 按住 —— 从当前 anchor 扩选。
        shift: bool,
    },
    /// **E16**：设置当前缓冲的保存格式（编码 / EOL 目标）。
    SetSaveFormat(crate::save_format::SaveFormat),
    /// **E18**：重新读一次文件树根目录。
    RefreshTreeFromDisk,
    /// **D03**：弹系统「打开文件」对话框。
    OpenFile,
    /// **E10**：拖放进来的一批路径。
    OpenPaths(Vec<std::path::PathBuf>),
    /// **D04**：新建临时无标题文档。
    NewFile,
    /// **P5**：`Ctrl+S` —— 保存。
    Save,
    /// **阶段六批次 2（FR-8.3.7）**：中键单击标签 —— 关掉它。
    ///
    /// 只带坐标：`wnd_proc` 不碰 `Document`，命中与关闭都在主线程做。
    MiddleClick {
        /// 客户区 x。
        x: i32,
        /// 客户区 y。
        y: i32,
    },
    /// **阶段六批次 2（FR-8.7.6）**：把当前标签的文件名写入剪贴板。
    CopyFileName,
    /// **阶段六批次 2（FR-8.7.6）**：把当前标签的完整路径写入剪贴板。
    CopyFullPath,
    /// **阶段六批次 2（FR-8.3.9）**：在标签上按右键 —— 打开标签右键菜单。
    TabContext {
        /// 客户区 x。
        x: i32,
        /// 客户区 y。
        y: i32,
    },
    /// **FR-2.3**：`Esc` —— 有额外光标时先收起它们；否则取消保存。
    ///
    /// 分成一个独立动作而不是让 `key_ops` 去读 `WindowRun`：`key_ops` 是裸函数，
    /// 它看不到文档；「先收光标、再取消保存」的次序属于 `run_op` 那一层。
    Escape,
    /// **P6**：`Ctrl+Shift+S` —— 另存为（弹系统对话框）。
    SaveAs,
    /// **批次 1.2（FR-1.8）**：`Ctrl+R` —— 从磁盘重新载入当前文件。
    ///
    /// 它与自动重载（干净文档被外部改动时）走同一个动作 [`reload_active`]；
    /// 区别只在于「谁触发」—— 用户按的键，还是检测到改动。
    Reload,
    /// **阶段四 1.1d**：`Alt+Z` —— 开关软换行（当前文档，并记进会话偏好）。
    ToggleWrap,
    /// **P6**：`WM_CLOSE` —— 关窗请求（要不要问用户由 [`crate::close::decide`] 定）。
    RequestClose,
    /// **P6**：关窗对话框上按了 `S` / `N`。
    CloseChoice(crate::close::CloseChoice),
    /// **P6（重做）**：对话框里移动焦点（`+1` = `→` / `Tab`，`−1` = `←` / `Shift+Tab`）。
    ///
    /// # 为什么它是一条**动作**而不是在 `wnd_proc` 里直接改状态
    ///
    /// 与 R5 起所有输入同一条纪律：窗口过程只把请求投进邮箱，改状态与重绘在主线程
    /// 的消息间隙做。焦点虽然只是个 `usize`，但它决定**下一帧画哪个按钮是实心的** ——
    /// 而「画哪一帧」由 `invalidate` 决定，那一步只能在主线程做。
    DialogFocus(i32),
    /// **P6（重做）**：对话框里按了 `Enter` / 空格 —— 激活当前焦点那个按钮。
    DialogConfirm,
    /// **输入法（IMM32/CUAS 回退）**：`WM_IME_COMPOSITION` 里带着 `GCS_RESULTSTR`
    /// —— 输入法已经决定上屏，把这段文本插到光标处。
    ///
    /// # 为什么也走邮箱（而不是在窗口过程里直接插）
    ///
    /// 与所有编辑动作同一条纪律：插入要 `&mut Document`（主线程独占），而窗口过程
    /// 只拿到 `AppState` 快照。TSF 那条路（`crate::tsf`）的提交也**最终**落到同一个
    /// 函数 `insert_committed_text`，于是「输入法上屏」在全程序只有一处实现。
    CommitText(String),
    /// **P6**：关窗确认对话框按了 `Esc` —— 取消关窗，回到文档。
    CancelClose,
    /// **P7**：`Ctrl+F` / `Ctrl+H` —— 打开搜索条 / 替换条。
    OpenSearch {
        /// `true` = 替换条（`Ctrl+H`）。
        replace: bool,
    },
    /// **D09**：`F3` —— 搜索条开着 = 下一处；关着 = 用上一次查询重开。
    RepeatSearch,
    /// **P7**：搜索条收一个字符（**绝不**进文档）。
    ///
    /// 与 `ScrollOp::Char`（`Ctrl+G` 输入条）分开：那一个由 `run_op` 交给
    /// `PromptState`，这一个交给 `search_panel::Panel`。分成两个变体而不是加
    /// 一个 `target` 字段 —— 与 P4b 分 `Char` / `TypeChar` 同一条理由：
    /// 「字符进哪一条通道」应当在**类型**上可见。
    SearchChar(char),
    /// **P7**：搜索条退格（删一个字符）。
    SearchBackspace,
    /// **P7**：搜索条的一个动作（下一处 / 上一处 / 替换 / 切选项 / 关闭）。
    Search(crate::search_panel::Action),
    /// **批次 0.4（FR-4.4）**：`F6` —— 循环到下一套内置主题。
    ///
    /// # 为什么它是一个 `ScrollOp` 而不是直接在窗口过程里换
    ///
    /// 因为 `WM_PAINT` 只读 `AppState`，而换主题要写 `AppState::theme` + 重画
    /// 整窗。`wnd_proc` 能拿到 `AppState`（`with_cell`），但「一次按键改状态 +
    /// 触发重绘」这条路径在本项目里**只有一条**（`post_request` → 主线程
    /// `run_op`），主题切换不该成为第二条（见 `ScrollOp` 的文档：所有输入都走邮箱）。
    NextTheme,
    /// **批次 1.2（PLAN §3）**：`Ctrl+Tab` / `Ctrl+Shift+Tab` —— 循环切换标签。
    ///
    /// # 为什么带一个方向而不是「下 / 上」两个变体
    ///
    /// 与 [`EditKey::Move`](EditKey) 带 `Select` 同一条理由：两个方向的**拦截
    /// 条件完全相同**（都只在正文模式下有效、都要在多文档时吞键），分成两个
    /// 变体就会让「这一层只处理标签」这件事出现两处副本。
    ///
    /// # 它在**有模式拦截时会被吞掉**（这条曾经写反过）
    ///
    /// 输入条（`Ctrl+G`）/ 关窗对话框 / 搜索条 / 快速打开这四层各自在本函数
    /// 更早的位置 `return`，所以 `Ctrl+Tab` / `Ctrl+Shift+Tab` **到不了** `Ctrl` 组
    /// —— 那四种模式下按它是**没有反应**的。
    ///
    /// 这是**有意的**，理由写在 `Ctrl+Tab` 那一支的注释里（用户正在回答一个带
    /// 对象的问题，切走标签会让那个对象消失）。需要切标签时先 `Esc` 关掉那一层。
    ///
    /// 本枚举的文档曾经写着「它**不**被模式拦截吞掉，理由见 `tabbar` 模块文档的
    /// 『让位只影响像素』」，而 `tabbar` 那句也是错的 —— 两处一起把设计意图写成了
    /// 实现事实。现在两处都按代码的实际行为描述，并由
    /// `intercepting_modes_swallow_tab_and_sidebar_keys` 钉住。
    CycleTab {
        /// `true` = 下一个（`Ctrl+Tab`）；`false` = 上一个（`Ctrl+Shift+Tab`）。
        forward: bool,
    },
    /// **阶段六批次 2（FR-8.3.12）**：`Ctrl+1`…`Ctrl+9` 直接切到第 N 个标签。
    ///
    /// 参数是 **0 基**下标；`Ctrl+9` 由 `key_ops` 映射成「最后一个」的哨兵
    /// [`usize::MAX`]，由 `run_op` 用当前标签数解析（`key_ops` 看不到文档）。
    ActivateTab(usize),
    /// **阶段六批次 5（FR-8.12）**：拖动中的鼠标移动。
    TabDragMove {
        /// 客户区 x。
        x: i32,
        /// 客户区 y。
        y: i32,
    },
    /// **阶段六批次 5（FR-8.12）**：松开鼠标 —— 若已过阈值则重排。
    TabDragDrop,
    /// **阶段六批次 5（FR-8.12.4）**：`Esc` / 失焦 —— 取消拖动，不重排。
    CancelTabDrag,
    /// **批次 1.2**：`Ctrl+W` —— 关掉当前标签。
    ///
    /// 它**不**直接关：脏标签要走进已有的未保存确认路径
    /// （`crate::close::CloseChoice`）。见 [`close_active_tab`]。
    CloseTab,
    /// **批次 2.1（PLAN §4 / FR-6.1）**：`Ctrl+B` —— 开/关文件树侧边栏。
    ///
    /// # 为什么是 `Ctrl+B` 而不是 `Ctrl+E` / `Alt+1`
    ///
    /// VS Code 的惯例（`Ctrl+B` = toggle side bar），而本项目的其它键位
    /// （`Ctrl+W` 关标签、`Ctrl+Tab` 切标签、`Ctrl+Shift+E` 留给将来的资源管理器）
    /// 也都是那一套。用户从别的编辑器过来时不该重新学「侧边栏是哪个键」。
    ///
    /// # 它在**有模式拦截时会被吞掉**（这条曾经写反过）
    ///
    /// 输入条（`Ctrl+G`）/ 搜索条 / 快速打开这三层的拦截段在 `key_ops` 里**更早
    /// 返回**，所以 `Ctrl+B` 到不了 `Ctrl` 组 —— 那三种模式下它是**没有反应**的。
    /// 关窗对话框那一层更进一步：`handle_key` 在进 `key_ops` **之前**就把
    /// `Ctrl`/`Shift` 归零了（理由见那里的注释），于是那时按出来的是**裸 `B`**，
    /// 也不会有侧边栏动作。
    ///
    /// 早先这里写的是「输入条 / 搜索条 / 关窗对话框开着时 `Ctrl+B` 仍然开关侧边栏 ——
    /// 那三个面板都不住在侧边栏里」，那描述的是**设计意图**，不是实现。
    /// 现在按代码写，并由 `intercepting_modes_swallow_tab_and_sidebar_keys` 钉住。
    ToggleSidebar,
    /// **批次 2.1**：侧边栏滚了一格（`WHEEL_DELTA` 的格数，正 = 向下）。
    ///
    /// 侧边栏的滚动**不进** `ScrollRequest`：那个枚举描述的是正文视口，
    /// 而侧边栏的"视口"是「从第几行开始画」这个整数。混在一起会让两个滚动
    /// 撞车（用户在侧边栏上滚轮，正文跟着动一屏 —— 那是最烦人的一类 bug）。
    TreeScroll(i32),
    /// **批次 2.2（PLAN §4 / FR-6.2）**：`Ctrl+P` —— 打开快速打开浮层。
    ///
    /// # 为什么是 `Ctrl+P`
    ///
    /// VS Code / Sublime / Emacs（`C-x C-f` 之外）的「快速打开」都是 `Ctrl+P`
    /// （Go to File）。本项目已占用的 `Ctrl` 组合里没有它，而 `Ctrl+O` 留给
    /// 「系统打开对话框」（`Ctrl+S` 的对照物）。
    ///
    /// # 它**不被**关窗对话框之外的任何一层拦截吞掉
    ///
    /// 输入条（`Ctrl+G`）/ 搜索条开着时它也被吞掉 —— 理由与 `Ctrl+Tab` 那三条
    /// 不同：快速打开**自己就是一个输入条**，而顶部通道一次只装得下一个。
    OpenQuick,
    /// **批次 2.2**：快速打开收一个字符（**绝不**进文档）。
    ///
    /// 与 `ScrollOp::Char`（`Ctrl+G` 输入条）和 `ScrollOp::SearchChar` 分开：
    /// 那两条各自交给 `PromptState` / `search_panel::Panel`，这一条交给
    /// `quickopen::Overlay`。三个变体而不是一个带 `target` 字段的 —— 与 P4b 分
    /// `Char` / `TypeChar` 同一条纪律：「字符进哪一条通道」应当在类型上可见。
    QuickChar(char),
    /// **批次 2.2**：快速打开退格（删一个字符）。
    QuickBackspace,
    /// **批次 2.2**：快速打开的一个动作（上下 / 翻页 / 打开 / 取消）。
    Quick(crate::quickopen::Action),
    /// **D06**：打开命令面板。
    OpenPalette,
    /// **D06**：命令面板输入。
    PaletteChar(char),
    /// **D06**：命令面板退格。
    PaletteBackspace,
    /// **D06**：命令面板上下移动选中项。
    PaletteMove(i32),
    /// **D06**：执行选中命令。
    PaletteConfirm,
    /// **D06**：关闭命令面板。
    PaletteEscape,
    /// **P1（SETTINGS-PLAN §7）**：`Ctrl+,` —— 打开（或关闭）设置页。
    ///
    /// # 只在「没有别的浮层」时生效
    ///
    /// `key_ops` 里它排在输入条 / 关窗对话框 / 搜索 / 快速打开 / 命令面板之后：
    /// 那几层各自会先把按键吞掉，于是设置页只可能从**正文模式**打开。这条约束是
    /// 有意的 —— 页面占满正文区，若从搜索条上面再叠一层，用户按 `Esc` 之后会
    /// 落到「搜索条还在、但页面没了」的中间态，而他记不住那是怎么来的。
    OpenSettings,
    /// **P1**：设置页收一个字符（进搜索词；列表有焦点时被吞掉）。
    SettingsChar(char),
    /// **P1**：设置页的一个导航动作（上下 / 翻页 / 首尾 / 切分类 / 切焦点 / 退格 / 关闭）。
    Settings(crate::settings_page::Action),
    /// **P1**：设置页列表滚动（滚轮）。
    SettingsScroll(i32),
    /// **批次 3.2（PLAN §5 / FR-3.7）**：`Ctrl+Shift+F` —— 打开（或重扫）项目搜索结果列表。
    ///
    /// # 为什么是 `Ctrl+Shift+F`
    ///
    /// VS Code 的惯例（`Ctrl+Shift+F` = 在文件中查找）。本项目的 `Ctrl+F` 已在
    /// 搜索条上（那是**当前文档**），而「项目级」是它的上一层 —— 同一个键加
    /// `Shift` 是最不需要重新学的映射。
    ///
    /// # 它**不被**快速打开那一层拦截吞掉
    ///
    /// `key_ops` 里快速打开那一段会在 `quick_open()` 为真时吞掉**全部**其余按键
    /// （漏一个 `x` 进正文就会改文档）。但结果列表与浮层**可以同时存在**（一个在
    /// 左边一列、一个在顶部一行），所以 `Ctrl+Shift+F` 在浮层开着时也能用 ——
    /// 它放在那一段**之前**判断。
    OpenResults,
    /// **批次 3.2**：关掉结果列表（`Esc`）。
    CloseResults,
    /// **批次 3.2**：结果列表上下挪一格（正 = 向下）。
    ResultsSelect(i32),
    /// **批次 3.2**：结果列表滚轮（`WHEEL_DELTA` 的格数，正 = 向下）。
    ///
    /// 与 `TreeScroll` 同一条纪律：侧边栏的滚动**不进** `ScrollRequest`（那个枚举
    /// 描述的是正文视口）。混在一起会让「在侧边栏上滚滚轮、正文跟着动一屏」。
    ResultsScroll(i32),
    /// **批次 3.2**：打开选中的那一条结果（`Enter`）。
    ResultsConfirm,
    /// **批次 4.1（PLAN §6 / 4.1）**：`Ctrl+Shift+O` —— 开/关 Markdown 大纲侧栏。
    ///
    /// # 为什么是 `Ctrl+Shift+O`
    ///
    /// VS Code 的惯例（`Ctrl+Shift+O` = Go to Symbol in File）。本项目的 `Ctrl+O`
    /// 留给「系统打开对话框」，所以「同一个键加 `Shift`」是最不需要重新学的映射。
    ///
    /// # 它**不被**快速打开那一层拦截吞掉
    ///
    /// 与 `Ctrl+Shift+F` 同一条理由：大纲占的是**左边一列**，而浮层占顶部那一行，
    /// 两者可以同时存在（用户可以在浮层里挑文件的同时看着大纲）。所以它在
    /// `key_ops` 里排在快速打开那一段**之前**判断。
    ///
    /// # 它**被**关窗对话框吞掉
    ///
    /// 那个面板在 `handle_key` 里把 `Ctrl`/`Shift` 归零，所以 `Ctrl+Shift+O` 到不了
    /// 这里 —— 既有行为，与 `Ctrl+B` / `Ctrl+Shift+F` 相同。
    OpenOutline,
    /// **批次 4.1**：关掉大纲侧栏（`Esc`）。
    ///
    /// 与 `CloseResults` 分开：两者的收尾不同（那个要停后台扫描线程，这个只是一次
    /// 赋值），而「快门」在类型上分开之后，`key_ops` 那一层就不可能把两者混掉。
    CloseOutline,
    /// **批次 4.1**：大纲侧栏滚轮（`WHEEL_DELTA` 的格数，正 = 向下）。
    ///
    /// 与 `TreeScroll` / `ResultsScroll` 逐字同一条纪律：侧栏的滚动**不进**
    /// `ScrollRequest`（那个枚举描述的是正文视口）。混在一起会让「在大纲上滚滚轮、
    /// 正文跟着动一屏」。
    OutlineScroll(i32),
    /// **批次 4.2**：`Shift+Alt+1` / `Shift+Alt+0` —— 折到一级 / 全展。
    ///
    /// `true` = 全展。一个变体带布尔而不是两个变体：与 `NextTab(bool)` 同一条理由
    /// —— 两个方向的拦截条件完全一样，分开写就会让「大纲开着才生效」这条判据
    /// 出现两份。
    ///
    /// 它要求**大纲面板开着**（折叠状态住在大纲会话里，见 `OutlineState` 的文档）。
    /// 面板没开时按键被忽略，而不是顺手把面板推出来。
    FoldOutline(bool),
    /// **批次 4.3（PLAN §6 / 4.3）**：`Ctrl+Shift+V` —— 开/关 Markdown 自绘预览。
    ///
    /// # 它与三个侧栏**不互斥**
    ///
    /// 预览占**右边**那一列，侧栏占**左边**那一列，两者在像素上不相交 —— 所以
    /// 本变体的处理函数（`open_preview`）**不调** `hide_other_sidebars`。
    /// 用户可以在 `Ctrl+Shift+O` 开着大纲的同时 `Ctrl+Shift+V` 开预览。
    ///
    /// # 它**不被**三层拦截吞掉（与 `Ctrl+Shift+F` / `Ctrl+Shift+O` 并列）
    ///
    /// 那三层管的是顶部那一行与「一个待回答的问题」，而预览在右边一列 ——
    /// 所以「搜索条开着时按 `Ctrl+Shift+V`」不该被吞。
    OpenPreview,
    /// **批次 4.3**：关掉预览（`Esc`）。
    ClosePreview,
    /// **批次 4.3**：预览滚轮（`WHEEL_DELTA` 的格数，正 = 向下）。
    ///
    /// 与 `TreeScroll` / `ResultsScroll` / `OutlineScroll` 逐字同一条纪律：窗格的滚动
    /// **不进** `ScrollRequest`（那个枚举描述的是正文视口）。混在一起会让「在预览上
    /// 滚滚轮、正文跟着动一屏」。
    PreviewScroll(i32),
    /// **E15**：鼠标抬起时执行按下的菜单项。
    MenuRelease { x: i32, y: i32 },
    /// **阶段六批次 3（FR-8.4）**：`Alt` / `F10` —— 菜单栏获得焦点。
    MenuBar,
    /// **阶段六批次 3**：展开第 `i` 个顶级菜单（`Alt+<助记>` / 点击 / `↓`）。
    ///
    /// 它走邮箱而不是直接在窗口过程里改状态：打开菜单要**冻结 `CommandContext`**，
    /// 而那要读当前文档（撤销深度 / 选区 / 搜索开关）—— 窗口过程拿不到
    /// `WindowRun`。
    MenuOpen(usize),
    /// **阶段六批次 3**：执行一条命令（菜单 / 工具栏的唯一派发入口）。
    ///
    /// `commands::Command::ops()` 给出它对应的 `ScrollOp` 序列，逐条投给
    /// [`run_op`] —— 于是「点菜单」与「按快捷键」走的是**同一条**动作路径。
    RunCommand(crate::commands::Command),
}

/// 正文区的一个编辑/导航动作（由 `WM_KEYDOWN` 的虚拟键翻译而来）。
///
/// 它是 [`crate::caret::Motion`] 与「编辑动作」的并集，因为两者都来自键盘、
/// 都要走同一条邮箱。分成 `Move` / `Edit` 两类而不是一个长枚举，是因为
/// `run_op` 对它们的处理完全不同（前者只动光标，后者改文档）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditKey {
    /// 光标移动（`Motion` + 是否扩选）。
    Move(crate::caret::Motion, crate::caret::Select),
    /// 插入换行（按文档风格）。
    Enter,
    /// 退格。
    Backspace,
    /// 退格（按词）。
    DeleteWordLeft,
    /// `Delete`（按词）。
    DeleteWordRight,
    /// `Delete`。
    Delete,
    /// 全选。
    SelectAll,
    /// 复制。
    Copy,
    /// 剪切。
    Cut,
    /// 粘贴。
    Paste,
    /// 撤销。
    Undo,
    /// 重做。
    Redo,
    /// 输入一个可打印字符（正文模式）。
    ///
    /// 它不是「按键」而是「字符」：字符由 `WM_CHAR` 给、按 UTF-16 解码成 `char`
    /// 之后走这条路。放在 `EditKey` 里是为了让 `apply_edit` 只有**一个**入口 ——
    /// 编辑、导航、剪贴板、打字全部经过同一条「改文档 → 提交 → 移动光标 → 重绘」
    /// 的路径，没有第二条能绕过它。
    TypeChar(char),
    /// **0.2**：`Tab` —— 在光标处插入一级缩进（真 `\t` 或 N 个空格，见
    /// [`crate::indent`]）。
    ///
    /// 它**不带字节**：要插什么由打开时定下的 [`Editing::indent`] 决定
    /// （按语言判定 + `PDC_USE_SPACES` 覆盖）。让按键路径带上「插几个空格」会把
    /// 「这个文件怎么缩进」这个判断第二次写进热路径，两处迟早不一致。
    Indent,
    /// **D11**：`Alt+↑` / `Alt+↓` 移动当前行。
    MoveLineUp,
    MoveLineDown,
    /// **0.2**：`Shift+Tab` —— 剪掉光标所在行行首的一级缩进。
    ///
    /// 与 [`EditKey::Indent`] 分成两个变体而不是带一个 `reverse: bool`：
    /// `apply_edit` 对它们的处理形状不同（一个纯插入、一个「读行首→纯删除」），
    /// 而「方向」写在类型上就不必在分支里再判一次 `if`。
    Outdent,
    /// **FR-2.3**：`Ctrl+Alt+↑` —— 在主光标上方加一个同列光标。
    AddCursorUp,
    /// **FR-2.3**：`Ctrl+Alt+↓` —— 在主光标下方加一个同列光标。
    AddCursorDown,
    /// **FR-2.3**：`Ctrl+Shift+L` —— 把当前选区 / 词的所有出现都选中。
    SelectAllOccurrences,
    /// **FR-2.3**：`Ctrl+D` —— 把下一处出现加成光标。
    AddNextOccurrence,
    /// **FR-2.3**：`Ctrl+Shift+D` —— 跳过一个匹配。
    SkipNextOccurrence,
}

/// **A06**：`WM_CHAR` 的字符去向。键盘（`key_ops`）与字符通道必须用同一张表，
/// 否则「面板上按 S 不进文档、但字符 s 进了」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharRoute {
    /// 菜单 / 关窗对话框：字符一律吞掉。
    Swallow,
    /// **P1**：设置页（进搜索词；页面里列表有焦点时由 `Page::char` 再吞一次）。
    Settings,
    /// `Ctrl+G` 输入条。
    Prompt,
    /// 搜索条。
    Search,
    /// 快速打开。
    Quick,
    /// **D06**：命令面板。
    Palette,
    /// 正文。
    Type,
}

/// **B12**：吃一个 UTF-16 码元，返回可插入的 `char`。
///
/// 高代理先存起来等低代理；低代理没有配对就丢弃（不能插一个孤立代理）。
fn feed_char_unit(pending: &mut Option<u16>, unit: u16) -> Option<char> {
    if (0xD800..=0xDBFF).contains(&unit) {
        *pending = Some(unit);
        return None;
    }
    if (0xDC00..=0xDFFF).contains(&unit) {
        let high = pending.take()?;
        let scalar = 0x1_0000
            + ((u32::from(high) - 0xD800) << 10)
            + (u32::from(unit) - 0xDC00);
        return char::from_u32(scalar);
    }
    *pending = None;
    char::from_u32(u32::from(unit))
}

fn char_route(
    menu_open: bool,
    close_prompt: bool,
    settings: bool,
    prompt: bool,
    search: bool,
    quick: bool,
    results_idle: bool,
    palette: bool,
) -> CharRoute {
    if menu_open || close_prompt {
        CharRoute::Swallow
    } else if settings {
        // **P1**：页面开着时字符只能进它的搜索词 —— 绝不能落到正文。
        CharRoute::Settings
    } else if prompt {
        CharRoute::Prompt
    } else if palette {
        CharRoute::Palette
    } else if search {
        CharRoute::Search
    } else if quick {
        CharRoute::Quick
    } else if results_idle {
        // **B07**：空的项目搜索列表没有输入框；字符既不能进正文，也没有接收者。
        CharRoute::Swallow
    } else {
        CharRoute::Type
    }
}

/// **阶段六批次 3**：菜单层对一条按键的处理结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MenuKeyRoute {
    /// 菜单层不参与（焦点在正文）。
    NotHandled,
    /// 已处理 / 已吞掉，调用方直接返回。
    Handled,
    /// 放行给既有的 `key_ops`（`Ctrl+Shift+F/O/V`）。
    PassKeyOps,
    /// 交回 `DefWindowProcW`（`Alt+F4` / `Alt+Space` / `Alt+Tab`）。
    PassSystem,
}

/// **阶段六批次 3**：把一次按键交给菜单状态机并落实状态转移。
///
/// # 为什么状态转移在窗口过程里做
///
/// 方向键 / `Esc` / `Enter` 只改 `AppState::menu`（几个整数与枚举），不碰文档；
/// 而窗口过程**能**改 `AppState`。唯一不能在这里做的是「执行命令」——它要
/// `WindowRun`，所以投 `ScrollOp::RunCommand` 到主线程。
fn menu_key_event(hwnd: HWND, vk: u16, ctrl: bool, shift: bool, alt: bool) -> MenuKeyRoute {
    let (mode, state) = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| (s.chrome_mode, s.menu))
            .unwrap_or((crate::chrome_mode::ChromeMode::Classic, crate::menu::MenuState::default()))
    });
    if mode != crate::chrome_mode::ChromeMode::Modern
        || state.focus == crate::menu::Focus::Document
    {
        return MenuKeyRoute::NotHandled;
    }
    // **E15**：`Alt` 已把焦点交给菜单栏时，**裸字母**（不再按 Alt）也应当
    // 打开对应菜单 —— Windows 的标准两段式助记键。
    if !alt
        && !ctrl
        && !shift
        && state.focus == crate::menu::Focus::MenuBar
    {
        if let Some(menu) = crate::menu::mnemonic_for_vk(vk) {
            with_cell(|c| {
                if let Some(s) = c.state.as_mut() {
                    let ctx = s.menu.freeze.unwrap_or_default();
                    let rows = crate::menu::rows(menu, &ctx);
                    s.menu.focus = crate::menu::Focus::Popup(menu);
                    s.menu.bar_selected = menu;
                    s.menu.highlighted = crate::menu::first_enabled(&rows, 0, 1).unwrap_or(0);
                    s.menu.hover_row = None;
                    s.pending = DirtyRegion::menu_and_body();
                }
            });
            invalidate(hwnd, DirtyRegion::menu_and_body());
            return MenuKeyRoute::Handled;
        }
    }
    // `Alt+F` 在菜单层里也认：菜单开着时按另一个助记字母 = 直接切到那一个。
    if alt && !ctrl && !shift {
        if let Some(menu) = crate::menu::mnemonic_for_vk(vk) {
            with_cell(|c| {
                if let Some(s) = c.state.as_mut() {
                    let ctx = s.menu.freeze.unwrap_or_default();
                    let rows = crate::menu::rows(menu, &ctx);
                    s.menu.focus = crate::menu::Focus::Popup(menu);
                    s.menu.bar_selected = menu;
                    s.menu.highlighted = crate::menu::first_enabled(&rows, 0, 1).unwrap_or(0);
                    s.menu.hover_row = None;
                    s.pending = DirtyRegion::menu_and_body();
                }
            });
            invalidate(hwnd, DirtyRegion::menu_and_body());
            return MenuKeyRoute::Handled;
        }
    }
    match crate::menu::key(&state, vk, ctrl, shift, alt) {
        crate::menu::MenuKey::Swallow => MenuKeyRoute::Handled,
        crate::menu::MenuKey::PassThrough => {
            // 放行之前先收起菜单：`Ctrl+Shift+F` 打开的结果列表不该被一个
            // 仍然开着的弹出层盖住；`Alt+Space` 也不该留着菜单。
            close_menu(hwnd);
            if alt && !ctrl && !shift && matches!(vk, 0x73 | 0x20 | 0x09) {
                MenuKeyRoute::PassSystem
            } else {
                MenuKeyRoute::PassKeyOps
            }
        }
        crate::menu::MenuKey::CloseAll => {
            close_menu(hwnd);
            MenuKeyRoute::Handled
        }
        crate::menu::MenuKey::ToBar => {
            with_cell(|c| {
                if let Some(s) = c.state.as_mut() {
                    s.menu.focus = crate::menu::Focus::MenuBar;
                    s.menu.highlighted = 0;
                    s.menu.hover_row = None;
                    s.pending = DirtyRegion::menu_and_body();
                }
            });
            invalidate(hwnd, DirtyRegion::menu_and_body());
            MenuKeyRoute::Handled
        }
        crate::menu::MenuKey::MoveBar(dir) => {
            with_cell(|c| {
                if let Some(s) = c.state.as_mut() {
                    let n = crate::menu::MENUS.len() as i32;
                    s.menu.bar_selected = (s.menu.bar_selected as i32 + dir).rem_euclid(n) as usize;
                    s.pending = DirtyRegion::menu_only();
                }
            });
            invalidate(hwnd, DirtyRegion::menu_only());
            MenuKeyRoute::Handled
        }
        crate::menu::MenuKey::OpenSelected => {
            with_cell(|c| {
                if let Some(s) = c.state.as_mut() {
                    let ctx = s.menu.freeze.unwrap_or_default();
                    let selected = s.menu.bar_selected;
                    s.menu.open_popup(selected, ctx);
                    s.pending = DirtyRegion::menu_and_body();
                }
            });
            invalidate(hwnd, DirtyRegion::menu_and_body());
            MenuKeyRoute::Handled
        }
        crate::menu::MenuKey::MoveRow(dir) => {
            with_cell(|c| {
                if let Some(s) = c.state.as_mut() {
                    let crate::menu::Focus::Popup(menu) = s.menu.focus else {
                        return;
                    };
                    let Some(ctx) = s.menu.freeze else {
                        return;
                    };
                    let rows = crate::menu::rows(menu, &ctx);
                    if rows.is_empty() {
                        return;
                    }
                    let n = rows.len() as i32;
                    let start = (s.menu.highlighted as i32 + dir).rem_euclid(n) as usize;
                    if let Some(next) = crate::menu::first_enabled(&rows, start, dir) {
                        s.menu.highlighted = next;
                    }
                    s.menu.hover_row = None;
                    s.pending = DirtyRegion::menu_and_body();
                }
            });
            invalidate(hwnd, DirtyRegion::menu_and_body());
            MenuKeyRoute::Handled
        }
        crate::menu::MenuKey::SwitchMenu(dir) => {
            with_cell(|c| {
                if let Some(s) = c.state.as_mut() {
                    let crate::menu::Focus::Popup(menu) = s.menu.focus else {
                        return;
                    };
                    let Some(ctx) = s.menu.freeze else {
                        return;
                    };
                    let n = crate::menu::MENUS.len() as i32;
                    let next = (menu as i32 + dir).rem_euclid(n) as usize;
                    let rows = crate::menu::rows(next, &ctx);
                    s.menu.focus = crate::menu::Focus::Popup(next);
                    s.menu.bar_selected = next;
                    s.menu.highlighted = crate::menu::first_enabled(&rows, 0, 1).unwrap_or(0);
                    s.menu.hover_row = None;
                    s.pending = DirtyRegion::menu_and_body();
                }
            });
            invalidate(hwnd, DirtyRegion::menu_and_body());
            MenuKeyRoute::Handled
        }
        crate::menu::MenuKey::Command(command) => {
            close_menu(hwnd);
            post_request(ScrollOp::RunCommand(command));
            MenuKeyRoute::Handled
        }
    }
}

/// 按键 → 正文动作，翻译在这里完成（`WM_KEYDOWN` 里只查表、不干活）。
///
/// # P4b 起 `Home` / `End` 的含义变了（这是有意的）
///
/// R5 时没有光标，`Home` / `End` 被解释成「视口首/末行」。有了光标之后，
/// 它们必须是**行首/行尾** —— 否则用户按 `End` 会想要跳到行尾却滚了一屏。
/// 原来那个「跳视口首末」的能力没有丢：`Ctrl+↑` / `Ctrl+↓` 是同一件事，
/// 而 `Ctrl+Home` / `Ctrl+End` 仍然是文档首末（与所有编辑器一致）。
///
/// # `WM_CHAR` 只收可打印字符
///
/// `Enter` / `Esc` / `Backspace` / `Delete` 一律走 `WM_KEYDOWN`。理由是
/// 中文输入法下 `WM_CHAR` 对这些键的语义不稳（有的 IME 会吐 `\r`，有的什么都不吐，
/// 有的把 `\x08` 当成「删掉一个拼音字母」）。按键路径由虚拟键决定，与 IME 无关。
///
/// # 关窗确认对话框是否开着（`key_ops` 的唯一查询点）
///
/// `wnd_proc` / `key_ops` 是裸函数，拿不到 `&WindowRun`；而 `AppState` 本来就是
/// 「窗口过程能看到的状态」的唯一位置（与 `prompt` / `save_status` 同一条纪律）。
/// `WindowRun::asking_close` 是**主线程**的权威值，`AppState::close_dialog` 是它的
/// 镜像 —— 两处只在 [`note_close_prompt`] 一个函数里一起改，所以不会分叉。
///
/// # `Tab` 在**四种模式**下各自是什么（0.2 的契约表，P6 重做时更新了一行）
///
/// | 模式 | `Tab` | `Shift+Tab` | 拦在哪 |
/// |---|---|---|---|
/// | **正文**（默认） | 在光标处插入一级缩进（真 `\t` 或 N 空格） | 剪掉当前行行首一级缩进 | 这个函数**末尾**的 `VK_TAB` 分支 |
/// | **输入条**（`Ctrl+G` 跳转行，`prompt_open`） | 吞掉（无动作） | 吞掉 | 第一个 `if prompt_open` |
/// | **搜索条**（`Ctrl+F` / `Ctrl+H`，`search_open`） | 替换条：切「查找/替换为」字段；查找条：吞掉 | 与 `Tab` 相同 | 第三个 `if search_open()` |
/// | **关窗确认对话框**（`WM_CLOSE` 之后） | 焦点移到下一个按钮 | 焦点移到上一个按钮 | 第二个 `if close_prompt_open()` |
///
/// 最后一行在 **P6 重做**时从「吞掉」改成了「移动焦点」：那时它从一条提示条变成了
/// 一个有三个按钮的对话框，而「`Tab` 在对话框里什么也不做」是没有道理的。
/// 另外三行**一行没改**。纪律仍然成立：`Tab` 的分支必须写在**正文那一段**（所有
/// 模式拦截之后），一旦挪到前面，输入条里按 `Tab` 就会往文档里插一个缩进，而搜索条
/// 里按 `Tab` 会既切字段又插缩进（回归测试见 `mod tests` 的
/// `tab_never_reaches_the_document_in_any_intercepting_mode`）。
///
/// # 批次 1.2：`Ctrl+Tab` / `Ctrl+W` 是**另外两个键**，不受这张表约束
///
/// 上表讲的是**裸 `Tab`**。`Ctrl+Tab` 走 `Ctrl` 分支 → [`ScrollOp::CycleTab`]，
/// `Ctrl+W` 同理 → [`ScrollOp::CloseTab`]。
///
/// 而**三层拦截会把它们吞掉**（它们各自只认自己那几个键，其余返回空 `Vec`）。
/// 这是有意的，而且三条理由各不相同：
///
/// | 拦它的那一层 | 为什么该吞 |
/// |---|---|
/// | 输入条（`Ctrl+G`） | 用户正在输入一个行号，切标签会让「按 Enter 跳到哪一行」这个问题的对象消失 |
/// | 搜索条（`Ctrl+F`/`H`） | 同上：搜索的范围属于**当前**文档，切走之后「共 N 处」就成了另一个文件的数 |
/// | 关窗对话框 | 那是一个**待回答的问题**，不该被「关掉一个标签」悄悄解雇 |
fn close_prompt_open() -> bool {
    with_cell(|c| c.state.as_ref().is_some_and(|s| s.close_dialog.is_some()))
}

/// **P7**：搜索条开着吗（第三级模式拦截的唯一查询点）。
///
/// 与 [`close_prompt_open`] 同一条纪律：`key_ops` 是裸函数拿不到 `&WindowRun`，
/// 而 `AppState` 本来就是「窗口过程能看到的状态」的唯一位置。
/// [`WindowRun::search`] 是**主线程**的权威值，`AppState::search_bar` 是它的镜像 ——
/// 两处只在 [`note_search_open`] 一个函数里一起改，所以不会分叉。
fn search_open() -> bool {
    with_cell(|c| c.state.as_ref().is_some_and(|s| s.search_bar.is_some()))
}

/// **E18**：文件树侧栏开着吗（`Esc` 的唯一查询点）。
fn tree_sidebar_open() -> bool {
    with_cell(|c| c.state.as_ref().is_some_and(|s| s.tree.is_some()))
}

/// **E18**：`Esc` 是否应该先关文件树（无 Ctrl/Alt、树开着）。
fn escape_closes_tree(vk: u16, ctrl: bool, alt: bool, tree_open: bool) -> bool {
    !ctrl && !alt && vk == 0x1B && tree_open
}

/// **批次 2.2**：快速打开浮层开着吗（第四级模式拦截的唯一查询点）。
///
/// 与 [`search_open`] 同一条纪律：`key_ops` 是裸函数拿不到 `&WindowRun`，
/// 而 `AppState` 本来就是「窗口过程能看到的状态」的唯一位置。
/// [`WindowRun::quick`] 是**主线程**的权威值，`AppState::quick` 是它的绘制镜像 ——
/// 两处只在 [`refresh_quick`] 与 `note_quick_open` 里一起改。
///
/// # 为什么它的判据是 `AppState::quick.is_some()` 而不是「清单建好了没有」
///
/// 因为「浮层开着」与「清单建好了」是两个不同的事实：清单要 100–200 ms 才建好，
/// 而浮层在**那之前**就已经存在（显示「正在建立文件清单…」）。键盘必须从第一
/// 毫秒就被它占住 —— 否则用户在等待期间敲的字符会进文档。
fn quick_open() -> bool {
    with_cell(|c| {
        c.state
            .as_ref()
            .is_some_and(|s| s.quick.is_some() && !s.palette_open)
    })
}

/// **D06**：命令面板开着吗。
fn palette_open() -> bool {
    with_cell(|c| c.state.as_ref().is_some_and(|s| s.palette_open))
}

/// **P1**：设置页开着吗（`key_ops` / `char_route` / 点击 / 滚轮的唯一查询点）。
///
/// 与 [`palette_open`] 同一条纪律：`key_ops` 是裸函数拿不到 `&WindowRun`，而
/// 「页面开着」住在 `AppState` 的绘制镜像里（`s.settings.is_some()` 与
/// `run.settings.is_some()` 恒同生共死 —— `refresh_settings` / `close_settings`
/// 是唯一同步点）。
fn settings_open() -> bool {
    with_cell(|c| c.state.as_ref().is_some_and(|s| s.settings.is_some()))
}

/// **P2**：设置页焦点落在哪个控件（`key_ops` 用它决定左右键的含义）。
fn settings_focus() -> crate::settings_page::Focus {
    with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| s.settings_focus)
            .unwrap_or(crate::settings_page::Focus::Search)
    })
}

/// **批次 3.2**：项目搜索结果列表开着吗（`key_ops` 的唯一查询点）。
///
/// 与 [`quick_open`] 同一条纪律：`key_ops` 是裸函数拿不到 `&WindowRun`，而
/// `AppState::results` 是「窗口过程能看到的状态」的唯一位置。
fn results_open() -> bool {
    with_cell(|c| c.state.as_ref().is_some_and(|s| s.results.is_some()))
}

/// **B03**：结果列表当前有没有选中行。没有选中时 `Enter` 必须留给正文换行，
/// 不能静默变成一次「打开结果」。
fn results_has_selection() -> bool {
    with_cell(|c| {
        c.state
            .as_ref()
            .and_then(|s| s.results.as_ref())
            .and_then(|r| r.selected)
            .is_some()
    })
}

/// **B07**：结果列表是不是「没有查询词」的空态。
fn results_is_idle() -> bool {
    with_cell(|c| {
        c.state
            .as_ref()
            .and_then(|s| s.results.as_ref())
            .is_some_and(|r| r.state == crate::results::State::Idle)
    })
}

/// 搜索条开着时，它是替换模式吗（`key_ops` 要用它决定 `Ctrl+Enter` 的含义）。
fn search_replace_mode() -> bool {
    with_cell(|c| {
        c.state
            .as_ref()
            .and_then(|s| s.search_bar.as_ref())
            .is_some_and(|b: &SearchBar| b.panel.is_replace_mode())
    })
}

/// 打开 / 关闭关窗确认**对话框**（唯一的写入点，两处状态一起改）。
///
/// # 打开时**重置焦点与悬停**，关闭时整个 `Dialog` 一起丢掉
///
/// 焦点回到第一个按钮（`保存`）是刻意的：对话框问的是「要保存吗」，用户按下
/// 关闭键时的意图就是「存完了关」；把焦点留在上一次按过的「放弃修改」上，
/// 会让一个 `Enter` 丢掉数据。关闭时连 `Dialog` 一起丢（不只是清几何）——
/// 命中测试读的是上一帧的几何，留着一个看不见的对话框就会留下一个看不见但点得到的按钮。
fn note_close_prompt(run: &mut WindowRun, open: bool) {
    run.asking_close = open;
    // **A06**：打开这一刻冻结上下文；回答时不再看 active。
    run.asking_ctx = open.then(|| close_context(run));
    with_cell(|c| {
        let Some(s) = c.state.as_mut() else {
            return;
        };
        s.close_dialog = open.then(|| {
            let name = s.status_parts.file_name.clone();
            crate::close::Dialog::new(&name)
        });
        s.pending = DirtyRegion::body_only();
    });
}

/// **批次 4.1**：Markdown 大纲侧栏开着吗（`key_ops` 的唯一查询点）。
///
/// 与 [`results_open`] 同一条纪律：`key_ops` 是裸函数拿不到 `&WindowRun`，而
/// 「有没有开着」住在 `AppState` 的绘制镜像里（`s.outline.is_some()` 与
/// `run.outline.is_some()` 恒同生共死 —— `refresh_outline` 是唯一的同步点）。
fn outline_open() -> bool {
    with_cell(|c| {
        c.state
            .as_ref()
            .is_some_and(|s| s.outline.is_some())
    })
}

/// **批次 4.3**：预览开着吗（`key_ops` 的唯一查询点）。
///
/// 与 [`outline_open`] 同一条纪律：`key_ops` 是裸函数拿不到 `&WindowRun`，而
/// 「有没有开着」住在 `AppState` 的绘制镜像里（`s.preview.is_some()` 与
/// `run.preview.is_some()` 恒同生共死 —— `refresh_preview` 是唯一的同步点）。
fn preview_open() -> bool {
    with_cell(|c| c.state.as_ref().is_some_and(|s| s.preview.is_some()))
}

fn key_ops(vk: u16, ctrl: bool, shift: bool, alt: bool, prompt_open: bool) -> Vec<ScrollOp> {
    use windows::Win32::UI::Input::KeyboardAndMouse as K;
    use crate::caret::{Motion, Select};

    // **P5**：自定义键位优先于硬编码分派（只认带 Ctrl / Alt 的组合键）。
    if let Some(action) = crate::keymap::resolve(vk, ctrl, shift, alt) {
        return action.command().ops();
    }
    match crate::keymap::override_for(vk, ctrl, shift, alt) {
        crate::keymap::Override::Suppress => return Vec::new(),
        crate::keymap::Override::Run(action) => return action.command().ops(),
        crate::keymap::Override::NotHandled => {}
    }
    if prompt_open {
        // 输入条模式下只认三个键；其余一律吞掉（不让它们去滚动正文）。
        return match vk {
            v if v == K::VK_RETURN.0 => vec![ScrollOp::Confirm],
            v if v == K::VK_ESCAPE.0 => vec![ScrollOp::Cancel],
            v if v == K::VK_BACK.0 => vec![ScrollOp::Backspace],
            _ => Vec::new(),
        };
    }

    // **阶段六批次 5（FR-8.12.4）**：拖标签期间键盘只认 `Esc`（取消），
    // 其余一律吞掉 —— 否则拖到一半按 `Ctrl+W` 会把用户想搬的标签关掉。
    if tab_drag_active() {
        return if vk == K::VK_ESCAPE.0 {
            vec![ScrollOp::CancelTabDrag]
        } else {
            Vec::new()
        };
    }

    // **P6（重做）**：关窗确认**对话框**开着时，键盘只回答那个问题。
    //
    // 三个理由：
    // ① 否则用户在对话框上打 `s` 会**同时**输入一个字符进文档（`WM_CHAR` 不看对话框）——
    //    而那个 `s` 还同时是「保存」这个按钮的加速键。
    // ② 一个开着的问题不该被「随便按了个键」解雇 —— 除此之外的键一律吞掉。
    // ③ 但它**不再**是一条只能按键回答的提示条：`Tab` / `←` `→` 移动焦点、
    //    `Enter` / 空格按当前焦点那个按钮。这三条是用户「像用对话框那样用它」的前提，
    //    也是本模块从提示条改成对话框时必须一起加上的东西。
    //
    // **A06**：它是**最高优先级**的输入模式，必须排在预览/大纲/结果之前。
    // `WM_CHAR` 走同一张 `CharRoute` 表（对话框开着时一个字符都不进文档）。
    if close_prompt_open() {
        // `Esc` = 取消（按钮 `取消` 的加速键）。它**先**判：`Esc` 在对话框里永远
        // 是「离开这个问题」，不受焦点在哪一格影响。
        if vk == K::VK_ESCAPE.0 {
            return vec![ScrollOp::CancelClose];
        }
        // **修饰键归零**：`handle_key` 在对话框开着时已经把 `Ctrl` / `Shift` 归零
        // （见那里的注释），所以下面这几个 `!ctrl && !alt` 在真实路径上恒成立 ——
        // 它们守的是**直接调用 `key_ops`** 的那条路（单测，以及将来别的调用点）：
        // `Ctrl+Tab` 不能因为「`vk` 恰好是 Tab」就变成一次焦点移动。
        let plain = !ctrl && !alt;
        if plain && vk == K::VK_TAB.0 {
            // `Shift+Tab` 反向（与 `←` 相同），与系统对话框一致。
            return vec![ScrollOp::DialogFocus(if shift { -1 } else { 1 })];
        }
        if plain {
            match vk {
                v if v == K::VK_LEFT.0 => return vec![ScrollOp::DialogFocus(-1)],
                v if v == K::VK_RIGHT.0 => return vec![ScrollOp::DialogFocus(1)],
                // 空格在 `WM_KEYDOWN` 里是 `VK_SPACE`（字符那一份 `' '` 被 `char_route` 吞掉）。
                v if v == K::VK_RETURN.0 || v == K::VK_SPACE.0 => {
                    return vec![ScrollOp::DialogConfirm]
                }
                _ => {}
            }
        }
        let ch = match vk {
            v if v == K::VK_S.0 => Some('s'),
            v if v == K::VK_N.0 => Some('n'),
            _ => None,
        };
        return match ch.and_then(crate::close::CloseChoice::from_key) {
            Some(c) => vec![ScrollOp::CloseChoice(c)],
            None => Vec::new(),
        };
    }

    // **P1（SETTINGS-PLAN §6）**：设置页是**真模态**（与关窗对话框同一个形状）。
    //
    // 它只认 `settings_page::key_action` 定义的那几个键，其余一律吞掉 ——
    // 否则用户在「搜索设置」时敲的字会插进正文，而那时他正盯着页面，看不见那个
    // 字符。`key_action` 是纯函数（有 14 条单测），这里只做「虚拟键 → ScrollOp」。
    if settings_open() {
        return match crate::settings_page::key_action(vk, ctrl, shift, alt, settings_focus()) {
            crate::settings_page::Action::Swallow => Vec::new(),
            action => vec![ScrollOp::Settings(action)],
        };
    }

    // **批次 3.2**：`Ctrl+Shift+F` —— 项目搜索。
    //
    // # 为什么它排在**三层拦截之前**
    //
    // 另外三档（关窗对话框 / 输入条 / 搜索条）各自占着顶部那一行，而项目搜索的
    // 结果列表占的是**左边一列** —— 两者不争同一块像素，所以「搜索条开着时按
    // `Ctrl+Shift+F`」这件事没有理由被吞掉。唯一例外是关窗对话框（它问的是一个
    // 必须现在回答的问题，见下面那一段的早返回）—— 那一段在本行之前，所以
    // 面板开着时这个键到不了这里。
    //
    // # 为什么结果列表**关着**时用一个专门的键，而不是把 `Ctrl+F` 的语义扩大
    //
    // `Ctrl+F` 的「共 N 处」属于**当前文档**（切走之后那个数就失去对象了）。
    // 项目搜索的「N 处」属于**仓库**，两者的状态机不能共用一个面板 —— 共用会让
    // 「我按 `Ctrl+F` 想找下一个，结果它在扫整个仓库」变成一次几秒的等待。
    if ctrl && shift && vk == K::VK_F.0 {
        // 已经开着时再按一次 = 重新取一次选中的文本、从头重扫（与 `Ctrl+P` 那一条
        // 「再按一次是重置」的语义一致）。两种情况是**同一个**动作，
        // `open_results` 自己先停掉上一轮再重开。
        return vec![ScrollOp::OpenResults];
    }
    // **批次 4.1**：`Ctrl+Shift+O` —— Markdown 大纲侧栏。
    //
    // # 位置：与 `Ctrl+Shift+F` 并列，在**三层拦截之前**
    //
    // 理由与它逐字相同：大纲占的是**左边一列**，而三层拦截管的是顶部那一行 /
    // 一个必须现在回答的问题 —— 两者不争同一块像素，所以「搜索条开着时按
    // `Ctrl+Shift+O`」不该被吞掉。而关窗对话框那一支在 `handle_key` 里已经把
    // `Ctrl`/`Shift` 归零，所以面板开着时这个键到不了这里。
    if ctrl && shift && vk == K::VK_O.0 {
        return vec![ScrollOp::OpenOutline];
    }
    // **批次 4.3**：`Ctrl+Shift+V` —— Markdown 自绘预览。
    //
    // # 位置：与 `Ctrl+Shift+F` / `Ctrl+Shift+O` 并列，在**三层拦截之前**
    //
    // 理由与它们逐字相同：预览占的是**右边一列**，而三层拦截管的是顶部那一行 /
    // 一个必须现在回答的问题 —— 两者不争同一块像素。而关窗对话框那一支在 `handle_key`
    // 里已经把 `Ctrl`/`Shift` 归零，所以面板开着时这个键到不了这里。
    //
    // # 为什么不是 `Ctrl+Shift+P`
    //
    // `Ctrl+P` 是快速打开，`Ctrl+Shift+P` 在 VS Code 里是「命令面板」—— 而本项目没有
    // 命令面板，占着那个键位会让人以为它要做别的事。`Ctrl+Shift+V` 是 VS Code 的
    // 「打开预览」，语义最直接。
    if ctrl && shift && vk == K::VK_V.0 {
        return vec![ScrollOp::OpenPreview];
    }
    // **批次 4.3**：预览开着时 `Esc` 关掉它。
    //
    // 与大纲那一条并列、但**排在它之后**：两个窗格可以同时开着，于是 `Esc` 需要一个
    // 确定的顺序。规则是「**关最近开的那个** —— 而两侧可以同时开时，先关左边那个
    // 更符合『退回更窄的视图』的直觉」：大纲在左（4.1 先来），预览在右（4.3 后到）。
    // 两条 `if` 的先后就是那个顺序，不需要额外的状态。
    if preview_open() && !ctrl && vk == K::VK_ESCAPE.0 {
        return vec![ScrollOp::ClosePreview];
    }
    // **E18**：文件树开着时 `Esc` 关树（在其他「取消」语义之前）。
    if escape_closes_tree(vk, ctrl, alt, tree_sidebar_open()) {
        return vec![ScrollOp::ToggleSidebar];
    }
    // **批次 4.2**：`Shift+Alt+1` / `Shift+Alt+0` —— 折到一级 / 全展。
    //
    // # 为什么排在这里（`Ctrl+Shift+O` 之后、`Esc` 之前）
    //
    // 它**只在**大纲开着时有意义（折叠状态住在大纲会话里），而它占的是**组合键**、
    // 不占任何输入模式的字符通道 —— 所以它既不必等三层拦截，也不该被它们吞掉。
    // 判据写在 `outline_fold_key` 一处。
    //
    // # 为什么不用点三角就够
    //
    // 三角一格一格点，在 2000 个标题的文档上不可能「先收成骨架再看」。这两个键
    // 就是那件事：一次按键把整份文档收成一级标题。
    if outline_open() {
        if let Some(all_open) = outline_fold_key(vk, shift, alt, ctrl) {
            return vec![ScrollOp::FoldOutline(all_open)];
        }
    }
    // 大纲开着时：滚轮那一侧由窗口过程处理（`WM_MOUSEWHEEL`），键盘只认 `Esc`。
    //
    // 本批次**不给**大纲做方向键导航：文件树也没有（L21 一条遗留），而「点一行
    // 就跳过去」已经覆盖了真实用法。`Esc` 必须能关掉它 —— 那是与结果列表同一条
    // 交互约定（一个占着左边一列的侧栏，`Esc` 是用户最先会按的键）。
    if outline_open() && !ctrl && vk == K::VK_ESCAPE.0 {
        return vec![ScrollOp::CloseOutline];
    }
    // 结果列表开着时：`↑` / `↓` / `PageUp` / `PageDown` / `Enter` / `Esc` / 滚轮
    // 都归它。**其余按键照常进正文** —— 与浮层不同：结果列表不是输入模式
    // （它没有输入条），用户完全应该在看着结果的同时继续编辑正文。
    // **B03**：结果列表只在下层没有输入浮层时收键。快速打开/搜索条画在它上面，
    // Enter/Esc 必须先归上面那一层；否则用户正在挑文件时按 Enter，结果会打开
    // 一个**仓库搜索结果**而不是选中的文件。
    if results_open() && !ctrl && !quick_open() && !search_open() {
        match vk {
            v if v == K::VK_ESCAPE.0 => return vec![ScrollOp::CloseResults],
            v if v == K::VK_RETURN.0 && results_has_selection() => {
                return vec![ScrollOp::ResultsConfirm]
            }
            v if v == K::VK_UP.0 => return vec![ScrollOp::ResultsSelect(-1)],
            v if v == K::VK_DOWN.0 => return vec![ScrollOp::ResultsSelect(1)],
            v if v == K::VK_PRIOR.0 => return vec![ScrollOp::ResultsScroll(-1)],
            v if v == K::VK_NEXT.0 => return vec![ScrollOp::ResultsScroll(1)],
            _ => {}
        }
        // **B07**：空查询没有任何接收者；其余按键（含字母）一律吞掉，不能漏进正文。
        if results_is_idle() {
            return Vec::new();
        }
    }

    // **P7**：搜索条是**第三级**模式拦截（关窗对话框 > 输入条 > 搜索条）。
    //
    // 判据与理由见 `crate::search_panel` 的模块文档「三层模式拦截」一节；这里只
    // 做一件事：把键交给那个**纯函数**，把结果包成 `ScrollOp`。三条纪律：
    //
    // ① 搜索条开着时，**除 `Esc` / 下一处 / 上一处 / 替换之外一律吞掉** ——
    //    不让任何按键漏进正文（否则在搜索框里敲 `x` 会改文档，P6 §9.8 第 6 条是
    //    同一个坑）；
    // ② `Alt` 参与解释（`Alt+C` / `Alt+W` 是两个选项开关）。`handle_key` 原本
    //    只查 Ctrl / Shift，这里补一个 `Alt`；
    // ③ 退格单独走一个 `ScrollOp`（它不需要翻译成 `Action`，与输入条同一条通道）。
    if search_open() {
        let replace = search_replace_mode();
        // **E25**：`Alt` 用**参数**里的 `alt`，不再自己调 `GetKeyState`。
        //
        // 那一版让 `key_ops` 变成「一半纯、一半读全局键盘」：它的单元测试无法控制
        // 真实的 `Alt`，于是在「系统里 `Alt` 恰好按着」的机器上 `Ctrl+W` 会被翻成
        // `Alt+W`（= 全词开关），`intercepting_modes_swallow_tab_and_sidebar_keys`
        // 随机变红。调用方 `handle_key` 本来就是用 `GetKeyState` 算出 `alt` 再传进来，
        // 这里重读一次只是把同一个事实读两遍。
        // **批次 2.2**：搜索条开着时 `Ctrl+P` 被吞掉（它只会是「快速打开」——
        // 而两者占同一条通道）。这里显式列出来而不是依赖 `key_action` 的兜底：
        // 那个函数的兜底确实会 `Swallow`，但**它不看 `Ctrl`** —— 一行明确的
        // 反例让「为什么搜索条里按 `Ctrl+P` 没反应」在代码上有答案，而不是靠
        // 读者去追两层实现。
        if vk == K::VK_P.0 && ctrl && !shift {
            return Vec::new();
        }
        if vk == K::VK_BACK.0 && !ctrl {
            return vec![ScrollOp::SearchBackspace];
        }
        // **D09**：搜索条开着时 F3 = 下一处（与 Enter 同义）。
        if vk == K::VK_F3.0 && !ctrl {
            return vec![ScrollOp::Search(crate::search_panel::Action::Next)];
        }
        if vk == K::VK_TAB.0 {
            // `Tab` 在替换条里切字段；在查找条里什么都不做（但**仍然吞掉**）。
            return if crate::search_panel::tab_switches_field(replace) {
                vec![ScrollOp::Search(crate::search_panel::Action::SwitchField)]
            } else {
                Vec::new()
            };
        }
        let action = crate::search_panel::key_action(vk, ctrl, shift, alt, replace);
        // `Swallow` 不留动作（但它已经**拦住了**这个键 —— 返回空 `Vec`）。
        return match action {
            crate::search_panel::Action::Swallow => Vec::new(),
            a => vec![ScrollOp::Search(a)],
        };
    }

    // **D06**：命令面板是独立输入层；只认导航、Enter、Esc、Backspace。
    if palette_open() {
        return match vk {
            v if v == K::VK_ESCAPE.0 => vec![ScrollOp::PaletteEscape],
            v if v == K::VK_RETURN.0 => vec![ScrollOp::PaletteConfirm],
            v if v == K::VK_BACK.0 => vec![ScrollOp::PaletteBackspace],
            v if v == K::VK_UP.0 => vec![ScrollOp::PaletteMove(-1)],
            v if v == K::VK_DOWN.0 => vec![ScrollOp::PaletteMove(1)],
            v if v == K::VK_PRIOR.0 => vec![ScrollOp::PaletteMove(-8)],
            v if v == K::VK_NEXT.0 => vec![ScrollOp::PaletteMove(8)],
            _ => Vec::new(),
        };
    }

    // **批次 2.2**：快速打开是**第四级**模式拦截（关窗对话框 > 输入条 > 搜索条 > 快速打开）。
    //
    // # 为什么它排在搜索条之后
    //
    // 两者不可能同时开着：它们占的都是正文区顶部那一条通道，而下面这两段都
    // 会把对方的开关键吞掉（快速打开这一段吞掉 `Ctrl+F` / `Ctrl+H`，搜索条那一段
    // 吞掉 `Ctrl+P`）。所以这个次序只是「万一两个都在」时的一个确定答案 ——
    // 而它选择让搜索条赢，因为搜索条带着一个**属于当前文档**的结果集
    // （切走/盖掉它会让「共 N 处」失去对象）。
    //
    // # 它必须吞掉**全部**其余按键
    //
    // 与搜索条同一个理由（P6 §9.8 第 6 条）：漏一个 `x` 进正文，用户就会在
    // 「正在输入文件名」的时候改掉文档。所以本段末尾一律 `Vec::new()`。
    //
    // # `Ctrl` 组合在这里全被吞掉，`Ctrl+P` / `Ctrl+N` 除外
    //
    // 那两个是「上下选择」（Emacs 惯例）。`Ctrl+Tab` / `Ctrl+W` 在这里**不生效**
    // （与输入条 / 搜索条一致）：用户正在挑一个文件去打开，那时切走标签会让
    // 「`Enter` 打开到哪儿」这个问题失去对象。
    if quick_open() {
        if vk == K::VK_BACK.0 && !ctrl {
            return vec![ScrollOp::QuickBackspace];
        }
        let action = crate::quickopen::key_action(vk, ctrl, shift);
        return match action {
            crate::quickopen::Action::Swallow => Vec::new(),
            a => vec![ScrollOp::Quick(a)],
        };
    }

    // **D09**：`F3` —— 搜索条开着时由上面的 search 分支转成「下一处」；
    // 关着时重开上一次查询。
    if vk == K::VK_F3.0 && !ctrl && !shift && !alt {
        return vec![ScrollOp::RepeatSearch];
    }
    // **批次 0.4（FR-4.4）**：`F6` 循环下一套主题。
    // # 为什么排在 `Ctrl` 组**之前**
    //
    // 它是一级快捷键（不带修饰键），而下面的 `Ctrl` 组是按 `ctrl` 分支进去的；
    // 放在这里就与「`Esc` 先于所有其它键」同一个位置 —— 早返回，不参与后续
    // 任何匹配。放在最后的话，`F6` 会先被当成普通键走一遍全部 match，
    // 而那一段将来若有「未知键 → 不做任何事」的兜底，加在这里更不会被吞。
    //
    // # 为什么是 `F6` 而不是 `Ctrl+T`
    //
    // `Ctrl+T` 在文本编辑器里通常被占（浏览器式「新标签」、Vim 的「跳转标签」），
    // 而本项目后续还要开分屏 —— 那时候 `Ctrl+T` 会是它的。`F6` 在 VS Code 里
    // 就是「循环切换编辑器组焦点」，语义相近且不冲突。
    if vk == K::VK_F6.0 {
        return vec![ScrollOp::NextTheme];
    }

    let sel = if shift { Select::Extend } else { Select::Move };
    let mut out = Vec::with_capacity(1);

    // **P5**：`Esc` —— 有保存在进行时是「取消保存」，否则什么都不做（交给
    // 输入条那条路处理；那里已经先拦下了 `prompt_open` 的情形）。
    //
    // 为什么 `Esc` 只在「真的有事可做」时才产生动作：它是最常见的「退出当前模式」键，
    // 无条件下投一个动作会让每条消息都多一次匹配。
    if vk == K::VK_ESCAPE.0 {
        // 由 `run_op` 判断「有没有额外光标 / 保存在进行」；这里只在非 ctrl/shift 时投。
        if !ctrl && !shift {
            return vec![ScrollOp::Escape];
        }
        return Vec::new();
    }

    // **FR-2.3**：`Ctrl+Alt+↑/↓` 加光标。它排在 `Ctrl` 组之前，否则会先被
    // `Ctrl+↑/↓`（视口首末）吃掉。
    if ctrl && alt && !shift {
        match vk {
            v if v == K::VK_UP.0 => return vec![ScrollOp::Edit(EditKey::AddCursorUp)],
            v if v == K::VK_DOWN.0 => return vec![ScrollOp::Edit(EditKey::AddCursorDown)],
            _ => {}
        }
    }

    // **阶段四 1.1d**：`Alt+Z` 开关软换行。
    //
    // 与 VS Code 的 `Alt+Z` 一致（那是「切换自动换行」最通用的键位）。
    // 它排在 `Ctrl` 组之前，所以不会与 `Ctrl+Z`（撤销）撞车；`Shift` 不在
    // 这个组合里（带 Shift 的版本留给将来的「切换并记住偏好」之类）。
    // **D11**：`Alt+↑/↓` 移动当前行。
    if alt && !ctrl && !shift {
        if vk == K::VK_UP.0 {
            return vec![ScrollOp::Edit(EditKey::MoveLineUp)];
        }
        if vk == K::VK_DOWN.0 {
            return vec![ScrollOp::Edit(EditKey::MoveLineDown)];
        }
    }
    if alt && !ctrl && !shift && vk == K::VK_Z.0 {
        return vec![ScrollOp::ToggleWrap];
    }

    if ctrl {
        // `Ctrl+Shift+Home/End` 之类按「扩选」处理：先看 `Ctrl` 组，再用 `sel`。
        match vk {
            v if v == K::VK_HOME.0 => out.push(ScrollOp::Edit(EditKey::Move(Motion::DocStart, sel))),
            v if v == K::VK_END.0 => out.push(ScrollOp::Edit(EditKey::Move(Motion::DocEnd, sel))),
            v if v == K::VK_G.0 => out.push(ScrollOp::OpenPrompt),
            // **P1**：`Ctrl+,` 打开/关闭设置页 —— 所有编辑器通用的「首选项」键位。
            // 它排在模式拦截**之后**，所以搜索条/输入条/快速打开开着时被吞掉：
            // 页面占满正文区，从别的浮层上面再叠一层只会留下一个说不清的中间态。
            v if v == K::VK_OEM_COMMA.0 && !shift && !alt => out.push(ScrollOp::OpenSettings),
            // **批次 1.2（PLAN §3）**：`Ctrl+Tab` / `Ctrl+Shift+Tab` 循环切标签。
            //
            // # 位置：在 `Ctrl` 组里，**不在**正文那条 `VK_TAB` 分支
            //
            // 0.2 的注释写着「`Ctrl+Tab` 不在这里 —— 切标签属于多文档模型之后的事」，
            // 多文档模型就是本批次。它必须写在 `Ctrl` 分支里，因为正文那条
            // `VK_TAB` 分支只在**没有** `Ctrl` 时才可达（`if ctrl { return out; }`
            // 在它前面）—— 这正是 0.2 那条纪律的保护：正文的 `Tab` 与标签的
            // `Ctrl+Tab` 永远不会撞在一起。
            //
            // # 为什么它排在模式拦截**之后**、却仍然对它们生效
            //
            // 上面三层拦截（输入条 / 关窗对话框 / 搜索条）各自 `return` 过了，所以
            // 走到这里的 `Ctrl+Tab` 一定来自「没有开任何面板」的正文模式 ——
            // **不对**，那三层是对 `Tab` 而言的：输入条那层只认
            // `Return/Esc/Backspace`，所以 `Ctrl+Tab` 在输入条开着时会被**吞掉**
            // （返回空 `Vec`）。这是有意的：输入条开着时用户正在输入一个行号，
            // 那时切标签会让「按 Enter 跳到哪一行」这个问题的对象消失。
            // 搜索条与关窗对话框同理（后者的理由更强：那是一个待回答的问题）。
            // **阶段六批次 2（FR-8.3.12）**：`Ctrl+1`…`Ctrl+9` 直接切标签。
            // `Ctrl+9` = 最后一个；`key_ops` 看不到标签数，所以用 `usize::MAX`
            // 作哨兵，由 `run_op` 解析。
            v if !shift && (0x31..=0x39).contains(&v) => {
                let n = usize::from(v - 0x31);
                out.push(ScrollOp::ActivateTab(if n == 8 { usize::MAX } else { n }));
            }
            v if v == K::VK_TAB.0 => out.push(ScrollOp::CycleTab { forward: !shift }),
            // **批次 1.2**：`Ctrl+W` 关当前标签。
            //
            // 为什么是 `Ctrl+W` 而不是 `Ctrl+F4` / `Alt+F4`：`Ctrl+W` 是「关闭
            // 当前文档」在编辑器侧的统一键位（VS Code / 浏览器 / Emacs 的
            // `C-x C-w` 之外都是它），而 `Alt+F4` 是**关窗口**（本项目的
            // `WM_CLOSE` 走未保存确认），两者必须在用户心里分得开。
            v if v == K::VK_W.0 => out.push(ScrollOp::CloseTab),
            // **批次 2.1（PLAN §4 / FR-6.1）**：`Ctrl+B` 开关文件树侧边栏。
            //
            // 位置：`Ctrl` 组里，与 `Ctrl+Tab` / `Ctrl+W` 相邻 —— 三个键都是
            // 「窗口布局」那一类（哪个文件、看几块），而不是「文档内容」那一类。
            // 它排在那三层模式拦截**之后**，所以输入条/搜索条开着时会被吞掉；
            // 那与 `Ctrl+Tab` 的处理一致（见 `ScrollOp::CycleTab` 的文档），
            // 而理由更弱一些：这里只是因为不必为它破例，不是因为它不该生效。
            v if v == K::VK_B.0 => out.push(ScrollOp::ToggleSidebar),
            // **批次 2.2（PLAN §4 / FR-6.2）**：`Ctrl+P` 打开快速打开。
            //
            // 位置与其他「窗口布局」那一类（`Ctrl+B` / `Ctrl+Tab` / `Ctrl+W`）
            // 相邻。它排在三层模式拦截**之后**，所以输入条 / 搜索条 / 关窗对话框
            // 开着时它被吞掉 —— 理由见 `open_quick_open` 的文档（三者都会争
            // 正文区顶部那一条通道）。
            v if v == K::VK_P.0 && shift => out.push(ScrollOp::OpenPalette),
            v if v == K::VK_P.0 => out.push(ScrollOp::OpenQuick),
            // **P7**：`Ctrl+F` 打开搜索条、`Ctrl+H` 打开替换条。
            //
            // 两者共用一条通道（正文区顶部一行、自绘、零新窗口类）—— 见
            // `crate::search_panel` 的模块文档。`Ctrl+H` 在别处常是「退格」，
            // 但本项目的正文退格是 `Backspace`（没有 Ctrl 形态），所以不冲突。
            v if v == K::VK_F.0 => out.push(ScrollOp::OpenSearch { replace: false }),
            v if v == K::VK_H.0 => out.push(ScrollOp::OpenSearch { replace: true }),
            v if v == K::VK_A.0 => out.push(ScrollOp::Edit(EditKey::SelectAll)),
            // **FR-2.3**：`Ctrl+D` 加下一处、`Ctrl+Shift+D` 跳过一处、
            // `Ctrl+Shift+L` 选中所有匹配。
            v if v == K::VK_D.0 && shift => {
                out.push(ScrollOp::Edit(EditKey::SkipNextOccurrence))
            }
            v if v == K::VK_D.0 => out.push(ScrollOp::Edit(EditKey::AddNextOccurrence)),
            v if v == K::VK_L.0 && shift => {
                out.push(ScrollOp::Edit(EditKey::SelectAllOccurrences))
            }
            v if v == K::VK_C.0 => out.push(ScrollOp::Edit(EditKey::Copy)),
            v if v == K::VK_X.0 => out.push(ScrollOp::Edit(EditKey::Cut)),
            v if v == K::VK_V.0 => out.push(ScrollOp::Edit(EditKey::Paste)),
            v if v == K::VK_Z.0 && shift => out.push(ScrollOp::Edit(EditKey::Redo)),
            v if v == K::VK_Z.0 => out.push(ScrollOp::Edit(EditKey::Undo)),
            v if v == K::VK_Y.0 => out.push(ScrollOp::Edit(EditKey::Redo)),
            // **P5**：`Ctrl+S` 保存。
            //
            // **P6**：`Ctrl+Shift+S` 是**另存为** —— 只在这里分派，重启后弹系统
            // 对话框。`shift` 在 P5 里被刻意忽略（那时另存为还没实现，接一个什么都
            // 不做的键比不接更糟）；现在它是真的。
            v if v == K::VK_N.0 => out.push(ScrollOp::NewFile),
            v if v == K::VK_O.0 => out.push(ScrollOp::OpenFile),
            v if v == K::VK_S.0 && shift => out.push(ScrollOp::SaveAs),
            v if v == K::VK_S.0 => out.push(ScrollOp::Save),
            // **批次 1.2（FR-1.8）**：`Ctrl+R` 从磁盘重新载入当前文件。
            v if v == K::VK_R.0 => out.push(ScrollOp::Reload),
            // `Ctrl+↑/↓`：**视口**首/末（R5 的 Home/End 语义搬到这里）。
            v if v == K::VK_UP.0 => out.push(ScrollOp::Scroll(crate::scroll::ScrollRequest::Page(
                -crate::scroll::MAX_PAGE_STEP,
            ))),
            v if v == K::VK_DOWN.0 => out.push(ScrollOp::Scroll(crate::scroll::ScrollRequest::Page(
                crate::scroll::MAX_PAGE_STEP,
            ))),
            v if v == K::VK_LEFT.0 => out.push(ScrollOp::Edit(EditKey::Move(Motion::WordLeft, sel))),
            v if v == K::VK_RIGHT.0 => {
                out.push(ScrollOp::Edit(EditKey::Move(Motion::WordRight, sel)))
            }
            v if v == K::VK_BACK.0 => out.push(ScrollOp::Edit(EditKey::DeleteWordLeft)),
            v if v == K::VK_DELETE.0 => out.push(ScrollOp::Edit(EditKey::DeleteWordRight)),
            _ => {}
        }
        return out;
    }

    match vk {
        v if v == K::VK_UP.0 => out.push(ScrollOp::Edit(EditKey::Move(Motion::LineUp, sel))),
        v if v == K::VK_DOWN.0 => out.push(ScrollOp::Edit(EditKey::Move(Motion::LineDown, sel))),
        v if v == K::VK_LEFT.0 => out.push(ScrollOp::Edit(EditKey::Move(Motion::CharLeft, sel))),
        v if v == K::VK_RIGHT.0 => out.push(ScrollOp::Edit(EditKey::Move(Motion::CharRight, sel))),
        v if v == K::VK_PRIOR.0 => out.push(ScrollOp::Edit(EditKey::Move(Motion::PageUp, sel))),
        v if v == K::VK_NEXT.0 => out.push(ScrollOp::Edit(EditKey::Move(Motion::PageDown, sel))),
        v if v == K::VK_HOME.0 => out.push(ScrollOp::Edit(EditKey::Move(Motion::LineStartSmart, sel))),
        v if v == K::VK_END.0 => out.push(ScrollOp::Edit(EditKey::Move(Motion::LineEnd, sel))),
        v if v == K::VK_RETURN.0 => out.push(ScrollOp::Edit(EditKey::Enter)),
        v if v == K::VK_BACK.0 => out.push(ScrollOp::Edit(EditKey::Backspace)),
        v if v == K::VK_DELETE.0 => out.push(ScrollOp::Edit(EditKey::Delete)),
        // **0.2**：正文模式下 `Tab` 插入缩进、`Shift+Tab` 反缩进（FR-2.6）。
        //
        // # 为什么这个分支必须在这里（`key_ops` 的**最末尾**）
        //
        // 上面三层模式拦截（输入条 → 关窗对话框 → 搜索条）都已经 `return` 过了，
        // 走到这里的一定是「正文」。把它写在更前面就会污染那三层：
        // ① 输入条开着时 `Tab` 会变成「往文档里插一个缩进」而不只是被吞掉；
        // ② 搜索条（替换模式）开着时 `Tab` 会**既**切字段**又**改文档 ——
        //    用户在「替换为」框里按 `Tab` 结果正文多了一个缩进，是最后才会被发现的坑；
        // ③ 关窗对话框开着时 `Tab` 会改一个马上要退出的文档。
        // 三条都有回归测试（`tab_never_reaches_the_document_in_any_intercepting_mode`）。
        //
        // # 为什么 `Shift+Tab` 与 `Tab` 共用这个分支
        //
        // 它们的**拦截条件**完全相同（都只在正文里有效），差别只是方向；分成两个
        // `if v == K::VK_TAB.0` 会让「这一层只处理正文」这条不变量出现两处副本。
        //
        // # 为什么 `Ctrl+Tab` 不在这里
        //
        // `Ctrl` 那一支在上面就 `return out` 了，所以到不了这里 —— `Ctrl+Tab`
        // 在 `Ctrl` 分支里是 [`ScrollOp::CycleTab`]（**批次 1.2** 接上的）。
        // 这个分支留着一条 `Tab` 的语义：**不带 Ctrl 的 Tab 在正文里是缩进**。
        // 两者在键盘上相邻、在语义上毫不相干，而把它们写在同一个 `match` 里
        // 正是「用户按了 Ctrl+Tab 结果插了一个缩进」那类 bug 的来源。
        v if v == K::VK_TAB.0 => out.push(ScrollOp::Edit(if shift {
            EditKey::Outdent
        } else {
            EditKey::Indent
        })),
        _ => {}
    }
    out
}



/// `WM_KEYDOWN` 的处理：查表 → 投邮箱。**不做任何读文件的事**。
fn handle_key(hwnd: HWND, wparam: WPARAM, _lparam: LPARAM) {
    use windows::Win32::UI::Input::KeyboardAndMouse as K;
    let vk = (wparam.0 & 0xFFFF) as u16;
    // **`VK_PROCESSKEY`(0xE5)**：这个键被输入法吃掉了（它自己会去处理）。
    //
    // # 为什么要数它
    //
    // 正常输入时输入法**每个键都会送点东西出来**（合成串更新或字符）。连着被吃掉
    // 好几个键、屏幕上却一个字都没有，只可能是它自己卡住了 —— 而用户看到的是
    // 「键盘坏了」。计数在这里做，提示由消息间隙里的 `poll_ime_warning` 统一给
    // （状态栏只能在主线程改）。
    if vk == 0xE5 {
        crate::ime::note_swallowed_key();
        return;
    }
    // `GetKeyState(VK_CONTROL)` 的**最高位**才是「当前按下」；低位的「toggle」位
    // 对 Ctrl 没有意义（那是 CapsLock 之类）。用 `GetKeyState` 而不是 `GetAsyncKeyState`：
    // 前者对「正在处理这条按键消息」的上下文给出的答案与我们在处理的那次按键一致。
    // SAFETY: GetKeyState 无前置条件，任何线程可调。
    let pressed = |vk: i32| -> bool {
        (unsafe { K::GetKeyState(vk) } as u16 & 0x8000) != 0
    };
    let ctrl = pressed(0x11);
    let shift = pressed(0x10);
    // **批次 4.2**：`Alt` 只有 `Shift+Alt+1/0` 用（折到一级 / 全展），但要在这里读 ——
    // `key_ops` 是纯函数（可单测），而 `GetKeyState` 不是。
    let alt = pressed(0x12);
    let prompt_open = with_cell(|c| c.state.as_ref().is_some_and(|s| s.prompt.is_some()));
    // **P6**：关窗对话框开着时，`Ctrl` / `Shift` 不参与解释（面板只认 S / N / Esc）——
    // 否则 `Ctrl+N` 在面板上会是「不保存退出」，而用户的意图可能是「新建」。
    let (ctrl, shift) = if close_prompt_open() {
        (false, false)
    } else {
        (ctrl, shift)
    };
    // **阶段六批次 5（FR-8.12.4）**：拖标签期间键盘只认 `Esc`。必须排在菜单层
    // 与 `F10` / `Alt+助记` 之前 —— 否则拖到一半按 `F10` 会把菜单打开。
    if tab_drag_active() {
        if vk == K::VK_ESCAPE.0 {
            post_request(ScrollOp::CancelTabDrag);
        }
        return;
    }
    // **阶段六批次 3**：菜单层排在所有输入模式之后、`F6` 与正文之前。
    // 菜单开着时方向键 / `Enter` / `Esc` 由状态机处理；普通字符被吞掉。
    match menu_key_event(hwnd, vk, ctrl, shift, alt) {
        MenuKeyRoute::Handled | MenuKeyRoute::PassSystem => return,
        MenuKeyRoute::PassKeyOps | MenuKeyRoute::NotHandled => {}
    }
    let mode_open = prompt_open
        || close_prompt_open()
        || search_open()
        || quick_open()
        // **P1**：设置页也占着键盘 —— `F10` 与 `Alt+助记` 都不该在它上面弹菜单。
        || settings_open();
    // **阶段六批次 3**：`F10` 打开菜单栏（与 `Alt` 单独按一下等价）。
    if !mode_open && menu_is_available() && vk == 0x79 {
        post_request(ScrollOp::MenuBar);
        return;
    }
    // `Alt+<助记>`：没有输入模式占着键盘时打开对应的顶级菜单。
    if !mode_open && menu_is_available() && alt && !ctrl && !shift {
        if let Some(menu) = crate::menu::mnemonic_for_vk(vk) {
            with_cell(|c| {
                if let Some(s) = c.state.as_mut() {
                    s.suppress_syschar = true;
                }
            });
            post_request(ScrollOp::MenuOpen(menu));
            return;
        }
    }
    for op in key_ops(vk, ctrl, shift, alt, prompt_open) {
        post_request(op);
    }
    // 按键必须让主线程醒过来：邮箱只有在消息循环跑过一轮之后才会被取走，
    // 而 `GetMessageW` 在 `WM_KEYDOWN` 之后本来就会返回 —— 所以这里不需要
    // `PostMessage` 之类的额外唤醒。这一行注释是为了让下一个人不必再想一遍。
}

/// 请求邮箱：窗口过程投、主线程取。
///
/// 用一个 `Mutex<VecDeque>` 而不是「一个原子变量」：R5 的动作不是幂等的
/// （输入条要按顺序收字符），合并成「最后一个」会把「1」「2」「3」压成「3」。
/// 但**滚动**确实可以合并，所以取队列时滚动请求只保留最后一个（见 [`take_op`]）。
fn post_request(op: ScrollOp) {
    REQUESTS.lock().unwrap_or_else(|e| e.into_inner()).push(op);
}

static REQUESTS: Mutex<Vec<ScrollOp>> = Mutex::new(Vec::new());

/// 取一个待处理动作（滚动请求会被合并：连续 5 次 PageDown 只执行最后一次；
/// **连续拖动同理**，见下）。
///
/// # 为什么滚动可以合并
///
/// 连续滚动的**中间帧**用户看不到（DWM 只合成最后一帧），重排 5 次等于白烧
/// 4 次 128 KiB 的读取与 4 次 26 行的排版。
///
/// # 为什么**拖动**也必须合并（一条真 bug 的修复）
///
/// `WM_MOUSEMOVE`（左键按着）每来一条就投一个 `ClickAt { drag: true }`，而鼠标
/// 在 1000 Hz 的鼠标上每秒可以来**一千条**。每一条都走
/// `apply_click → refollow → rebuild_viewport（读 ≤128 KiB + 重排一屏）
/// → invalidate(UpdateWindow)（同步画一整屏）`。
///
/// 后果不是「慢」，是**闪**：`UpdateWindow` 是同步重画，于是窗口在两次重绘之间
/// 被 `FillRect` 刷成背景色再逐行画字；用户拖选时会看到边界在抖、画面在闪，
/// 而且主线程被这些必被丢弃的中间帧占满 —— 鼠标事件的积压又让「拖到哪儿」比
/// 「选区停在哪儿」慢一拍，选区因此**追不上鼠标**（选不满）。
///
/// 合并的语义是安全的：拖动只改「另一端」（`caret.head`），中间位置没有任何
/// 可观察的结果 —— 最终位置才是用户松手时看到的那一个。
pub fn take_op() -> Option<ScrollOp> {
    let mut q = REQUESTS.lock().unwrap_or_else(|e| e.into_inner());
    if q.is_empty() {
        return None;
    }
    // 从头找：跳过前面连续的同类动作，只留最后一个；一遇到别的类型就停（保序）。
    //
    // 两类可合并的动作，判据写在 `coalescible` 一处：
    //   ① `Scroll(_)`      —— 滚动（R5 起）；
    //   ② `ClickAt{drag}`  —— 拖动（本修复）。
    let mut last: Option<usize> = None;
    for (i, op) in q.iter().enumerate() {
        if coalescible(op) {
            // 前一个可合并项与它同类时，保留后面这个；不同类时先把前一段交出去。
            match last {
                Some(prev) if !same_kind(&q[prev], op) => {
                    let merged: ScrollOp = (*q)[prev].clone();
                    q.drain(0..=prev);
                    return Some(merged);
                }
                _ => last = Some(i),
            }
        } else {
            if let Some(idx) = last.take() {
                let merged: ScrollOp = (*q)[idx].clone();
                q.drain(0..=idx);
                return Some(merged);
            }
            return Some(q.remove(0));
        }
    }
    let idx = last.unwrap_or(0);
    let op: ScrollOp = (*q)[idx].clone();
    q.drain(0..=idx);
    Some(op)
}

/// 这个动作能否与**紧随其后的同类动作**合并（只保留最后一个）。
fn coalescible(op: &ScrollOp) -> bool {
    matches!(op, ScrollOp::Scroll(_)) || matches!(op, ScrollOp::ClickAt { drag: true, .. })
}

/// 两个动作是不是「同一种可合并动作」（滚动 vs 拖动 —— 这两类**不能**互相合并）。
fn same_kind(a: &ScrollOp, b: &ScrollOp) -> bool {
    matches!(
        (a, b),
        (ScrollOp::Scroll(_), ScrollOp::Scroll(_))
            | (ScrollOp::ClickAt { drag: true, .. }, ScrollOp::ClickAt { drag: true, .. })
    )
}

/// **阶段六批次 3**：把 `WindowRun` 的当前状态压成一份命令可用态快照。
///
/// 菜单打开那一刻调一次并**冻结**（FR-8.4.6）；工具栏每帧读的是另一份由
/// `AppState` 镜像算出来的快照，两者读同一个 [`crate::commands::CommandContext`]。
///
/// # 为什么这里可以读 `SearchState` 的私有字段
///
/// 因为 `SearchState` 就在本模块里。命令表刻意不依赖它 —— `commands` 只认
/// 一个纯数据结构，于是「哪一项可用」能在 `cargo test` 里脱离窗口断言。
fn command_context(run: &WindowRun) -> crate::commands::CommandContext {
    let active = run.documents.active();
    let doc = active.and_then(|b| b.doc());
    let editing = active.and_then(|b| b.editing.as_ref());
    let options = run
        .search
        .as_ref()
        .map(|s| s.panel.options())
        .unwrap_or_default();
    crate::commands::CommandContext {
        has_doc: doc.is_some(),
        can_undo: doc.is_some_and(|d| d.undo_depth() > 0),
        can_redo: doc.is_some_and(|d| d.redo_depth() > 0),
        has_selection: editing.is_some_and(|e| e.editor.has_selection()),
        multi_cursor: editing.is_some_and(|e| e.editor.cursor_count() > 1),
        tab_count: run.documents.len(),
        search_open: run.search.is_some(),
        search_has_query: run
            .search
            .as_ref()
            .is_some_and(|s| !s.panel.find_bytes().is_empty()),
        search_replace: run
            .search
            .as_ref()
            .is_some_and(|s| s.panel.is_replace_mode()),
        only_selection: run
            .search
            .as_ref()
            .is_some_and(|s| s.panel.only_selection()),
        regex: options.regex,
        case_sensitive: options.case_sensitive,
        whole_word: options.whole_word,
        has_workspace: active.is_some_and(|b| b.path().parent().is_some()),
        sidebar_open: run.sidebar_open,
        outline_open: run.outline.is_some(),
        preview_open: run.preview.is_some(),
        markdown: active.is_some_and(|b| b.lang == projectdocs_text::Lang::Markdown),
        wrap: active
            .and_then(|b| b.opened.view.wrap_columns())
            .is_some(),
    }
}

/// **阶段六批次 3**：当前是否真的有菜单层（`--chrome=modern`）。
///
/// classic 下菜单栏不在屏幕上，所以 `F10` / `Alt+<助记>` 不能抢键，也不能
/// 设置 `suppress_syschar`（否则下一条无关的 `WM_SYSCHAR` 会被白白吞掉）。
fn menu_is_available() -> bool {
    with_cell(|c| {
        c.state
            .as_ref()
            .is_some_and(|s| s.chrome_mode == crate::chrome_mode::ChromeMode::Modern)
    })
}

/// **阶段六批次 4**：把最新可用态写进 `AppState`，工具栏下一帧读它。
///
/// 只在**工具栏真的看得见的状态**变化时失效工具栏那一条带：撤销深度 / 选区
/// 这些字段在每次移动光标时都会变，但工具栏没有「剪切 / 复制」按钮 —— 无差别
/// 失效会让每次点击都多刷一条 30 px 的带。
fn publish_toolbar_ctx(hwnd: HWND, run: &WindowRun) {
    let new = command_context(run);
    let changed = with_cell(|c| {
        let Some(s) = c.state.as_mut() else {
            return false;
        };
        let old = s.toolbar_ctx;
        let before = toolbar_visible_state(&old);
        let after = toolbar_visible_state(&new);
        s.toolbar_ctx = new;
        if before == after {
            return false;
        }
        s.pending.merge(DirtyRegion::toolbar_only());
        true
    });
    if changed {
        invalidate(hwnd, DirtyRegion::toolbar_only());
    }
}

/// **阶段六批次 4**：把当前文档的完整路径交给工具栏路径条。
///
/// 与 `toolbar_ctx` 分开：路径条的文字不是命令可用态，但它同样只在「变了」时
/// 失效工具栏那一条带。
fn note_toolbar_path(hwnd: HWND, path: impl AsRef<std::path::Path>) {
    let text = view::to_wide(&path.as_ref().display().to_string());
    let changed = with_cell(|c| {
        let Some(s) = c.state.as_mut() else {
            return false;
        };
        if s.toolbar_path.as_deref() == Some(text.as_slice()) {
            return false;
        }
        s.toolbar_path = Some(text);
        s.pending.merge(DirtyRegion::toolbar_only());
        true
    });
    if changed {
        invalidate(hwnd, DirtyRegion::toolbar_only());
    }
}

/// 工具栏按钮真正读取的字段（用于「值变了才重画」的比较）。
fn toolbar_visible_state(c: &crate::commands::CommandContext) -> [bool; 8] {
    [
        c.has_doc,
        c.can_undo,
        c.can_redo,
        c.has_workspace,
        c.sidebar_open,
        c.preview_open,
        c.markdown,
        c.wrap,
    ]
}

/// **阶段六批次 3**：`Alt` / `F10` —— 菜单栏获得焦点，或收起已打开的菜单。
fn toggle_menu_bar(hwnd: HWND, run: &mut WindowRun) {
    if run.chrome != crate::chrome_mode::ChromeMode::Modern {
        return;
    }
    let open = with_cell(|c| {
        c.state
            .as_ref()
            .is_some_and(|s| s.menu.focus != crate::menu::Focus::Document)
    });
    if open {
        close_menu(hwnd);
        return;
    }
    let ctx = command_context(run);
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.menu.open_bar(ctx);
            s.pending = DirtyRegion::menu_only();
        }
    });
    invalidate(hwnd, DirtyRegion::menu_only());
}

/// **阶段六批次 3**：展开第 `i` 个顶级菜单（`Alt+<助记>` / 点击 / `↓`）。
fn open_menu_popup(hwnd: HWND, run: &mut WindowRun, menu: usize) {
    if run.chrome != crate::chrome_mode::ChromeMode::Modern {
        return;
    }
    let ctx = with_cell(|c| c.state.as_ref().and_then(|s| s.menu.freeze))
        .unwrap_or_else(|| command_context(run));
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.menu.open_popup(menu, ctx);
            s.menu.pressed = None;
            // 弹出层盖在正文上：正文那一片必须重画（否则旧位置会留下残影）。
            s.pending = DirtyRegion::menu_and_body();
        }
    });
    invalidate(hwnd, DirtyRegion::menu_and_body());
}

/// **阶段六批次 2（FR-8.3.9）**：标签右键菜单。
fn open_tab_context(hwnd: HWND, run: &mut WindowRun, x: i32, y: i32) {
    if run.chrome != crate::chrome_mode::ChromeMode::Modern {
        return;
    }
    let (layout, active, hover) = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| {
                (
                    s.tabs_last_layout.clone(),
                    s.tabs.as_ref().and_then(|t| t.active),
                    s.tab_hover,
                )
            })
            .unwrap_or_default()
    });
    let index = match crate::tabbar::hit_test_with_mode(&layout, x, y, active, hover, crate::tabbar::close_buttons()) {
        crate::tabbar::Hit::Tab(i) | crate::tabbar::Hit::Close(i) => i,
        _ => return,
    };
    let slot = layout
        .slots
        .get(index.saturating_sub(layout.first))
        .copied()
        .unwrap_or_default();
    let anchor = crate::chrome::Rect {
        left: slot.left,
        top: slot.top,
        right: slot.right,
        bottom: slot.bottom,
    };
    let ctx = command_context(run);
    let rows = crate::menu::tab_context_rows(&ctx);
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.menu
                .open_tab_popup(crate::menu::TAB_CONTEXT_MENU, &rows, anchor, Some(index), ctx, 0);
            s.pending = DirtyRegion::menu_and_body();
        }
    });
    invalidate(hwnd, DirtyRegion::menu_and_body());
}

/// **阶段六批次 2（FR-8.3.11）**：溢出钮 → 标签列表。
fn open_tab_list(hwnd: HWND, run: &mut WindowRun) {
    if run.chrome != crate::chrome_mode::ChromeMode::Modern {
        return;
    }
    let anchor = with_cell(|c| c.state.as_ref().and_then(|s| s.chrome.overflow));
    let Some(anchor) = anchor else {
        return;
    };
    let rows = tab_list_rows_from_state(0);
    if rows.is_empty() {
        return;
    }
    let scale = projectdocs_platform::dpi_scale(hwnd);
    let (_, h) = client_size(hwnd);
    let row_h = ((crate::menu::POPUP_ROW_H as f32) * scale).max(1.0) as usize;
    let max_rows = ((h as f32 - 16.0 * scale).max(1.0) as usize / row_h).max(1);
    let start = rows.len().saturating_sub(max_rows);
    let rows = &rows[start..];
    let ctx = command_context(run);
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.menu.open_tab_popup(
                crate::menu::TAB_LIST_MENU,
                rows,
                anchor,
                None,
                ctx,
                start,
            );
            s.pending = DirtyRegion::menu_and_body();
        }
    });
    invalidate(hwnd, DirtyRegion::menu_and_body());
}

/// **阶段六批次 3**：收起菜单层（`Esc` / 失焦 / 点击外部）。
///
/// 有没有弹出层决定脏区：只有菜单栏有焦点时只需重画那 24 px；弹出层开着时
/// 它盖住的正文也必须重画。
fn close_menu(hwnd: HWND) {
    let (changed, had_popup) = with_cell(|c| {
        let Some(s) = c.state.as_mut() else {
            return (false, false);
        };
        let had_popup = matches!(s.menu.focus, crate::menu::Focus::Popup(_));
        if s.menu.focus == crate::menu::Focus::Document {
            return (false, had_popup);
        }
        s.menu.close();
        s.menu.pressed = None;
        s.menu_hint = None;
        let dirty = if had_popup {
            DirtyRegion::menu_and_body()
        } else {
            DirtyRegion::menu_only()
        };
        s.pending = dirty;
        (true, had_popup)
    });
    if changed {
        invalidate(
            hwnd,
            if had_popup {
                DirtyRegion::menu_and_body()
            } else {
                DirtyRegion::menu_only()
            },
        );
    }
}

/// **阶段六批次 3**：执行一条命令（菜单 / 工具栏的唯一派发入口）。
///
/// # 为什么是「逐条投给 `run_op`」
///
/// 菜单项与快捷键必须走**同一条**动作路径：`Command::ops()` 产出的就是
/// `key_ops` 会产出的那些 `ScrollOp`。任何「菜单直接改文档」的捷径都会让
/// 「点击与快捷键行为一致」这条验收失败。
fn dispatch_command(hwnd: HWND, run: &mut WindowRun, command: crate::commands::Command) {
    // 菜单执行完就结束（菜单不是常驻模式，见 PLAN §4.6）。
    close_menu(hwnd);
    for op in command.ops() {
        run_op(hwnd, run, op);
    }
}

/// 主线程执行一个动作。
pub fn run_op(hwnd: HWND, run: &mut WindowRun, op: ScrollOp) {
    // **E12**：任何操作都让光标立即可见（闪烁从「亮」重新开始）。
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.caret_on = true;
        }
    });
    // **B10**：`Ctrl+R` 的确认只对**紧接着的下一次** `Reload` 有效。任何别的
    // 动作（移动、打字、切标签、点鼠标……）都必须把它清掉；否则用户第一次
    // Ctrl+R 后做了别的事，很久以后再按一次会直接丢掉未保存内容。
    if !matches!(op, ScrollOp::Reload) {
        run.reload_confirm = false;
    }
    match op {
        ScrollOp::Scroll(req) => apply_scroll(hwnd, run, req),
        ScrollOp::OpenPrompt => open_prompt(hwnd),
        ScrollOp::Char(c) => prompt_char(hwnd, c),
        ScrollOp::Backspace => prompt_backspace(hwnd),
        ScrollOp::Confirm => confirm_prompt(hwnd, run),
        ScrollOp::Cancel => close_prompt(hwnd),
        // ── P4b：正文区的输入 ───────────────────────────────────────────
        ScrollOp::TypeChar(c) => apply_edit(hwnd, run, EditKey::TypeChar(c)),
        ScrollOp::Edit(k) => apply_edit(hwnd, run, k),
        ScrollOp::ClickAt {
            x,
            y,
            clicks,
            drag,
            alt,
            ctrl,
            shift,
        } => apply_click(hwnd, run, x, y, clicks, drag, alt, ctrl, shift),
        // ── P5：保存 ───────────────────────────────────────────────────
        ScrollOp::RefreshTreeFromDisk => refresh_tree_from_disk(hwnd, run),
        ScrollOp::OpenFile => open_file_dialog(hwnd, run),
        ScrollOp::OpenPaths(paths) => {
            for path in paths {
                let _ = open_into_window(
                    hwnd,
                    run,
                    &path.to_string_lossy(),
                    false,
                    true,
                    None,
                    true,
                );
            }
        }
        ScrollOp::NewFile => new_untitled(hwnd, run),
        ScrollOp::SetSaveFormat(fmt) => {
            if let Some(buf) = run.documents.active_mut() {
                buf.save_format = fmt;
            }
            let source = run
                .documents
                .active()
                .and_then(|b| b.opened.conformance.as_ref())
                .map(|c| c.encoding)
                .unwrap_or(projectdocs_text::Encoding::Utf8);
            set_save_status(Some(format!("保存格式已设为 {}", fmt.label(source))));
            update_status_position(hwnd, run);
            invalidate(hwnd, DirtyRegion::status_only());
        }
        ScrollOp::Save => {
            let _ = start_save(hwnd, run);
        }
        ScrollOp::Escape => escape_action(hwnd, run),
        // ── P6：另存为 + 未保存确认 ─────────────────────────────────────
        ScrollOp::SaveAs => start_save_as(hwnd, run),
        // **阶段四 1.1d**：`Alt+Z` 开关软换行。
        ScrollOp::ToggleWrap => toggle_wrap(hwnd, run),
        // **批次 1.2（FR-1.8）**：从磁盘重新载入。
        ScrollOp::Reload => {
            if run.documents.active().is_some_and(|b| b.is_dirty()) {
                set_notice("有未保存改动，重载会丢弃它们（再按一次 Ctrl+R 确认）");
                repaint_status_bar(hwnd);
                // 两次 Ctrl+R：第一次只提示，第二次才真的重载（脏文档需要一次确认）。
                if std::mem::take(&mut run.reload_confirm) {
                    reload_active(hwnd, run);
                    set_notice("已从磁盘重新载入");
                    repaint_status_bar(hwnd);
                } else {
                    run.reload_confirm = true;
                }
            } else {
                reload_active(hwnd, run);
                run.reload_confirm = false;
                repaint_status_bar(hwnd);
            }
        }
        ScrollOp::RequestClose => request_close(hwnd, run),
        ScrollOp::CloseChoice(c) => apply_close_choice(hwnd, run, c),
        // **P6（重做）**：对话框的焦点走一格 / 按下当前焦点那个按钮。
        //
        // 两条都只在对话框真的开着时生效（`Dialog` 已经从 `AppState` 里拿掉时是
        // 一次 no-op）：邮箱里可能还躺着一条对话框关掉之前投进来的焦点请求，
        // 而它不该在对话框已经消失之后再动任何东西。
        ScrollOp::DialogFocus(delta) => {
            let moved = with_cell(|c| {
                let Some(s) = c.state.as_mut() else {
                    return false;
                };
                let Some(dialog) = s.close_dialog.as_mut() else {
                    return false;
                };
                dialog.move_focus(delta);
                true
            });
            if moved {
                invalidate(hwnd, DirtyRegion::body_only());
            }
        }
        ScrollOp::DialogConfirm => {
            let focused = with_cell(|c| {
                c.state
                    .as_ref()
                    .and_then(|s| s.close_dialog.as_ref())
                    .map(|d| d.focused())
            });
            if let Some(choice) = focused {
                apply_close_choice(hwnd, run, choice);
            }
        }
        // **输入法上屏（IMM32/CUAS 回退路径）**：与 TSF 的提交同一个落点。
        ScrollOp::CommitText(text) => {
            insert_committed_text(hwnd, run, &text);
        }
        ScrollOp::CancelClose => {
            // **A02**：Esc 必须把「这次问的是谁」一起取消。只关面板会留下
            // `closing_tab`/`close_session`，下一次关窗的 S/N 会配对上一次的标签。
            run.closing_tab = None;
            run.close_session = None;
            run.asking_ctx = None;
            note_close_prompt(run, false);
            refresh_tabs(run);
            invalidate(hwnd, DirtyRegion::body_and_status());
        }
        // ── P7：搜索 / 替换 ─────────────────────────────────────────────
        ScrollOp::OpenSearch { replace } => open_search(hwnd, run, replace),
        ScrollOp::RepeatSearch => repeat_search(hwnd, run),
        ScrollOp::SearchChar(c) => search_char(hwnd, run, c),
        ScrollOp::SearchBackspace => search_backspace(hwnd, run),
        ScrollOp::Search(a) => search_action(hwnd, run, a),
        // ── 批次 0.4：主题循环 ──────────────────────────────────────────
        ScrollOp::NextTheme => cycle_theme(hwnd),
        // ── 批次 1.2：标签 ─────────────────────────────────────────────
        ScrollOp::CycleTab { forward } => {
            let _ = cycle_tab(hwnd, run, forward);
        }
        // **阶段六批次 2（FR-8.3.12）**：位置性快捷键。
        ScrollOp::ActivateTab(i) => {
            let n = run.documents.len();
            let target = if i == usize::MAX { n.saturating_sub(1) } else { i };
            if target < n && run.documents.active_index() != target {
                activate_document(hwnd, run, target);
            }
        }
        ScrollOp::TabDragMove { x, y } => tab_drag_move(hwnd, x, y),
        ScrollOp::TabDragDrop => tab_drag_drop(hwnd, run),
        ScrollOp::CancelTabDrag => cancel_tab_drag(hwnd),
        ScrollOp::MiddleClick { x, y } => middle_click(hwnd, run, x, y),
        ScrollOp::CopyFileName => copy_active_path(hwnd, run, false),
        ScrollOp::CopyFullPath => copy_active_path(hwnd, run, true),
        ScrollOp::TabContext { x, y } => open_tab_context(hwnd, run, x, y),
        ScrollOp::CloseTab => {
            let _ = request_close_tab(hwnd, run);
        }
        // 批次 2.1：文件树侧边栏。
        ScrollOp::ToggleSidebar => toggle_sidebar(hwnd, run),
        ScrollOp::TreeScroll(lines) => tree_scroll(hwnd, run, lines),
        // 批次 2.2：快速打开。
        ScrollOp::OpenQuick => open_quick_open(hwnd, run),
        ScrollOp::QuickChar(c) => quick_char(hwnd, run, c),
        ScrollOp::QuickBackspace => quick_backspace(hwnd, run),
        ScrollOp::Quick(a) => quick_action(hwnd, run, a),
        ScrollOp::OpenPalette => open_palette(hwnd, run),
        ScrollOp::PaletteChar(c) => palette_char(hwnd, run, c),
        ScrollOp::PaletteBackspace => palette_backspace(hwnd, run),
        ScrollOp::PaletteMove(delta) => palette_move(hwnd, run, delta),
        ScrollOp::PaletteConfirm => palette_confirm(hwnd, run),
        ScrollOp::PaletteEscape => close_palette(hwnd, run),
        // **P1**：设置页。
        ScrollOp::OpenSettings => open_settings(hwnd, run),
        ScrollOp::SettingsChar(c) => settings_char(hwnd, run, c),
        ScrollOp::Settings(a) => settings_action(hwnd, run, a),
        ScrollOp::SettingsScroll(lines) => settings_scroll(hwnd, run, lines),
        // 批次 3.2：项目搜索结果列表。
        ScrollOp::OpenResults => open_results(hwnd, run),
        ScrollOp::CloseResults => close_results(hwnd, run),
        ScrollOp::ResultsSelect(delta) => results_select(hwnd, run, delta),
        ScrollOp::ResultsScroll(lines) => results_scroll(hwnd, run, lines),
        ScrollOp::ResultsConfirm => results_confirm(hwnd, run),
        // 批次 4.1：Markdown 大纲侧栏。
        ScrollOp::OpenOutline => open_outline(hwnd, run),
        ScrollOp::CloseOutline => close_outline(hwnd, run),
        ScrollOp::OutlineScroll(lines) => outline_scroll(hwnd, run, lines),
        ScrollOp::FoldOutline(all_open) => {
            fold_key(hwnd, run, all_open);
        }
        // 批次 4.3：Markdown 自绘预览。
        ScrollOp::OpenPreview => open_preview(hwnd, run),
        ScrollOp::ClosePreview => close_preview(hwnd, run),
        ScrollOp::PreviewScroll(lines) => preview_scroll(hwnd, run, lines),
        // 阶段六批次 3：菜单层。
        ScrollOp::MenuRelease { x, y } => {
            let _ = menu_click(hwnd, run, x, y, false, true);
        }
        ScrollOp::MenuBar => toggle_menu_bar(hwnd, run),
        ScrollOp::MenuOpen(menu) => open_menu_popup(hwnd, run, menu),
        ScrollOp::RunCommand(command) => dispatch_command(hwnd, run, command),
    }
    // **阶段六批次 4**：任何动作执行完都把最新可用态交给工具栏。
    // 它自己比较「工具栏看得见的状态」，没变就不重画。
    publish_toolbar_ctx(hwnd, run);
}

// ── P4b：正文区的编辑路径 ────────────────────────────────────────────────
//
// # 一条路径，四个步骤
//
// ```text
// ① 取光标与文档 → Editor::{insert, backspace, move_to, ...}
// ② 结果决定脏区（EditOutcome::Replaced / Rejected / Unchanged）
// ③ 光标离开视口时滚动（ScrollRequest::ToLine）
// ④ 状态栏位置段更新
// ```
//
// 所有输入（打字、方向键、鼠标、剪贴板、撤销）都走 `apply_edit` / `apply_click`
// 两个入口，它们共享后面三步。**没有第二条**能改文档的路径 —— 这是「坐标换算只有
// 一条链」那条纪律在应用层的对应物。

/// **批次 0.4（FR-4.4）**：`F6` —— 换到下一套主题，并立即重绘。
///
/// # 切换后**什么都不丢**（这是需求点名的三条）
///
/// | 东西 | 为什么不会丢 |
/// |---|---|
/// | 光标 / 选区 | 它们住在 `WindowRun::editing`（`&mut Document` 那一侧），本函数**不碰** |
/// | 滚动位置 | `AppState::viewport` 一行都不改 —— 主题只是一个颜色表 |
/// | 文档内容 | 同上，一次 IO 都不做 |
///
/// 本函数只做三件事：`theme = theme.next()`、重拼状态栏（主题名那一段变了）、
/// 请求整窗重绘。前两件都在**同一次** `with_cell` 里做，所以不存在
/// 「主题换了但状态栏还是旧名字」的中间帧。
///
/// # 为什么是整窗脏，而不是「只重画正文区」
///
/// 主题换的是背景、状态栏、选区、光标**全部**颜色 —— 连状态栏的底色都变了。
/// 只脏一部分会留下「一半新主题、一半旧主题」的一帧。整窗重绘的成本就是
/// 一次正常帧的成本（`scroll` 基准守的 8 ms 量级），而 `F6` 是**按一下发生一次**
/// 的动作，不值得为它做精细脏区。
fn cycle_theme(hwnd: HWND) {
    let new_name = with_cell(|c| {
        let Some(s) = c.state.as_mut() else {
            return None;
        };
        s.theme = s.theme.next();
        // 状态栏按新主题重拼（`[结构]` 那段的前缀里带着主题简称）。
        // 与 `update_status_position` 拼的是同一套段，只是这里没有 `Document`
        // 可读 —— 位置段取自 `AppState` 自己记的那一份。
        let total = s.total_segment.clone();
        s.status = s
            .status_parts
            .render_with_position(total.as_deref(), s.position_text.as_deref(), s.theme);
        s.pending = DirtyRegion::whole();
        Some(s.theme)
    });
    if let Some(name) = new_name {
        // 与 `PDC_DEBUG_THEME=1` 同一条纪律：调试输出本身在读的那一刻免费。
        if theme_debug() {
            eprintln!("theme: {} ({})", name.ascii(), name.short());
        }
        invalidate(hwnd, DirtyRegion::whole());
    }
}

/// `PDC_DEBUG_THEME=1` 是否启用（结果缓存一次）。
///
/// 为什么要它：热切换在**无法看屏幕**的环境里（CI、脚本、远程会话）只能靠
/// 一行日志证明「真的切了哪一套」。它的成本是一个缓存的 `bool` 读 ——
/// 与 `scroll_debug` / `highlight_debug` 同一个形状。
fn theme_debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("PDC_DEBUG_THEME").is_ok_and(|v| v == "1"))
}

/// 把主题简称拼进档位段（`[结构]` → `[暗·结构]`）。
///
/// # 为什么复用档位那个槽位，而不是新开一段
///
/// 与 R7 拿档位换掉 `T1` 是同一条依据（见 `view::render_status_full` 的文档）：
/// 状态栏在本机 200% 缩放下只装得下约 71 个码元，八段已经在排队。而主题名与
/// 档位都是「打开时定下、之后只在 `F6` 时变」的静态事实，都很短 —— 拼进同一段
/// 之后**总长只多 2 个码元**（`·暗`），比新开一段的 ` · 主题 暗`（8 个）省得多。
///
/// 顺序是「主题在前」：`[暗·结构]` 读起来像「暗色的结构档」，
/// 而 `[结构·暗]` 像两个并列的东西。前者才是它们的关系。
fn tier_with_theme(tier: &str, theme: crate::theme::ThemeName) -> String {
    // `[结构]` → 去掉右括号、插 `·简称`、补回来。若形状不是预期的（空串或
    // 不以 `]` 结尾），原样返回 —— 宁可少一个信息，也不要拼出 `[结构·暗`。
    match tier.strip_suffix(']') {
        Some(head) => format!("{head}·{}]", theme.short()),
        None => tier.to_string(),
    }
}

/// 正文区当前的编辑器状态（`None` = 还没有打开文件 / 打开失败）。
pub struct Editing {
    /// 光标 + 撤销批次策略。
    editor: crate::editor::Editor,
    /// 视口里已排版的行（`Frame.rows` 的来源，`scroll::Viewport` 也在这里）。
    ///
    /// 与 `AppState::viewport` 是同一份数据的两处视图：那个给 `WM_PAINT` 读
    /// （它在锁内被 clone 出来），这个给编辑路径读（它要 `&mut` 重排）。
    /// 分开是因为编辑路径要**跳过** `with_cell` 的锁去持有 `Document`。
    last_reflow_us: u64,
    /// **0.2**：这个文件怎么缩进（真 `\t` 还是 N 个空格）。
    ///
    /// # 为什么在这里，而不是每次按 `Tab` 时现算
    ///
    /// 它由**三件不会中途变的事**决定：识别出的语言（打开时定下，与
    /// [`WindowRun::highlight_lang`] 同源）、`PDC_USE_SPACES`、`PDC_TAB_WIDTH`。
    /// 现算就要在每次按键上查两次环境变量（`std::env::var` 每次都要扫进程环境块），
    /// 而且给「用户中途改了环境变量但没重开文件」留下一个说不清的行为
    /// —— 定在打开时、整场会话不变，才是用户能预期的那个答案。
    indent: crate::indent::IndentStyle,
}

impl Editing {
    /// **批次 1.1**：给测试用的最小编辑器（光标在 `offset`，LF，非只读）。
    ///
    /// 为什么需要它：`Buffer` 的测试要造「有编辑器的缓冲」才能验切换之后光标/撤销栈
    /// 互不污染，而真实的 `Editing` 由 `run_window` 按窗口行数与 conformance 拼出来
    /// —— 那需要一个真窗口。这个构造器只填三个字段，全部与会话无关。
    #[cfg(test)]
    pub(crate) fn for_test(offset: u64) -> Self {
        Self {
            editor: crate::editor::Editor::new(offset, b"\n", false),
            last_reflow_us: 0,
            indent: crate::indent::IndentStyle { tabs: false, width: 4 },
        }
    }
}

/// 编辑一次，然后把光标、视口、状态栏都跟上。
fn apply_edit(hwnd: HWND, run: &mut WindowRun, key: EditKey) {
    // **批次 4.2**：上下移动要先知道「这一屏的可见行表」，而它要 `&run`
    // （映射在大纲会话里）。所以在借出 `doc` / `ed` **之前**取好 ——
    // 只在移动键上取（其它键一律 `None`，一次都不查）。
    let page = match key {
        EditKey::Move(..) | EditKey::AddCursorUp | EditKey::AddCursorDown => {
            let grid = current_grid(hwnd);
            caret_page_now(run, &grid)
        }
        _ => crate::caret::Page::Contiguous,
    };
    // **批次 1.1**：编辑路径的「当前文档」入口。这一对 `Some` 判断同时承担了
    // 旧 `opened.doc` 与 `editing` 两处 `None` 的语义（打开失败 / 二进制档 /
    // 没有编辑器 → 整体不生效），所以下面所有分支一行都不用改。
    let Some(buf) = run.documents.active_mut() else {
        return;
    };
    let Some(ed) = buf.editing.as_mut() else {
        return;
    };
    let Some(doc) = buf.opened.doc.as_mut() else {
        return;
    };
    // **崩溃现场记录**：按键路径上只记两个数字（光标 + 文档长度），不格式化。
    // 报告里看到「edit 12 0 → edit 0 0 → edit 0 0 …」就能认出「全选删除 → 空文档
    // → 再删」这条序列，而调用栈只能说明它崩在哪一行。
    crate::crash::breadcrumb("edit", ed.editor.offset(), doc.len());
    let t0 = std::time::Instant::now();
    let outcome = match key {
        EditKey::TypeChar(ch) => {
            // 一个 `char` 编成 UTF-8 最多 4 字节 —— 栈上缓冲，不分配。
            let mut buf = [0u8; 4];
            ed.editor.insert(doc, ch.encode_utf8(&mut buf).as_bytes())
        }
        EditKey::Enter => ed.editor.insert(doc, ed.editor.eol),
        EditKey::Backspace => ed.editor.backspace(doc),
        EditKey::Delete => ed.editor.delete_forward(doc),
        EditKey::DeleteWordLeft => ed.editor.delete_word_left(doc),
        EditKey::DeleteWordRight => ed.editor.delete_word_right(doc),
        EditKey::Undo => ed.editor.undo(doc),
        EditKey::Redo => ed.editor.redo(doc),
        EditKey::SelectAll => {
            ed.editor.select_all(doc);
            crate::editor::EditOutcome::Unchanged
        }
        EditKey::Copy => {
            if !copy_selection_to_clipboard(doc, ed) {
                // **D11**：没有选区时 Ctrl+C 复制整行（含行尾）。
                copy_line_to_clipboard(doc, ed);
            }
            crate::editor::EditOutcome::Unchanged
        }
        EditKey::Cut => {
            if copy_selection_to_clipboard(doc, ed) {
                // **C01**：只删有选区的光标；零宽光标不能额外吃字符。
                ed.editor.delete_selection(doc)
            } else if let Some(deleted) = cut_line_to_clipboard(doc, ed) {
                // 整行剪切：已经从文档里删掉，返回 Replaced 让撤销/重绘走同一条路。
                crate::editor::EditOutcome::Replaced {
                    start: ed.editor.offset(),
                    inserted: 0,
                    deleted,
                }
            } else {
                crate::editor::EditOutcome::Unchanged
            }
        }
        EditKey::Paste => match paste_from_clipboard() {
            Some(bytes) => {
                // **C02**：剪贴板行尾统一成当前文档的 EOL。
                let normalized = crate::editor::normalize_paste(&bytes, ed.editor.eol);
                ed.editor.insert(doc, &normalized)
            }
            None => crate::editor::EditOutcome::Unchanged,
        },
        // **0.2**：`Tab` / `Shift+Tab`。
        //
        // # 为什么两条都交给 `Editor`，而不是在这里直接 `doc.replace(...)`
        //
        // 「改文档 → `end_edit()` → 移动光标」这三步的顺序（以及只读拒绝、撤销批次）
        // 是本项目**唯一**一条写路径，写在 `crate::editor` 里。在这里另开一条
        // `doc.replace` 会绕过 `Editor` 的只读检查与 `break_undo_batch`，
        // 于是「只读文档按 `Tab` 静默改了内容」这类 bug 就有了入口。
        //
        // # 为什么反缩进要先把「行首字节」读出来
        //
        // 只有行首才知道「这一行缩进了几级」。读的量是一行（≤ `ROW_READ` 一窗），
        // 与打字时的读量同量级 —— `keystroke` 基准守的就是「按键成本与文件大小无关」。
        // 行号查不出来（索引缺失）时**什么都不做**而不是猜：猜错就是把缩进删进了正文。
        EditKey::Indent => ed.editor.indent(doc, ed.indent),
        EditKey::Outdent => ed.editor.outdent(doc, ed.indent),
        EditKey::MoveLineUp => ed.editor.move_line(doc, true),
        EditKey::MoveLineDown => ed.editor.move_line(doc, false),
        EditKey::AddCursorUp => {
            ed.editor.add_cursor_vertical(doc, false, &page);
            crate::editor::EditOutcome::Unchanged
        }
        EditKey::AddCursorDown => {
            ed.editor.add_cursor_vertical(doc, true, &page);
            crate::editor::EditOutcome::Unchanged
        }
        EditKey::SelectAllOccurrences => {
            ed.editor.select_all_occurrences(doc);
            crate::editor::EditOutcome::Unchanged
        }
        EditKey::AddNextOccurrence => {
            ed.editor.add_next_occurrence(doc);
            crate::editor::EditOutcome::Unchanged
        }
        EditKey::SkipNextOccurrence => {
            ed.editor.skip_next_occurrence(doc);
            crate::editor::EditOutcome::Unchanged
        }
        EditKey::Move(motion, select) => {
            let grid = current_grid(hwnd);
            // **批次 4.2（坐标系表第 2 条）**：上下移动的语义是「相邻**可见**行」。
            //
            // 把这一屏的可见行表交给 `caret`，它原本的算法（`line ± 1`）
            // 一字不改 —— 变的只是「±1 之后落到第几行」。没有折叠时
            // `page_targets` 返回 `None` → `Page::Contiguous` → 与 4.1 **逐字相同**。
            ed.editor.move_to_in(doc, motion, select, &grid, &page);
            crate::editor::EditOutcome::Unchanged
        }
    };
    let edit_us = t0.elapsed().as_micros() as u64;

    match outcome {
        crate::editor::EditOutcome::Rejected { reason } => {
            // **只读文档：必须给提示**，不能静默无效（需求原文）。
            //
            // 注意这里**不能**只 `set_notice` 就 return —— 提示只是写进
            // `AppState::notice`，而状态栏文字是 `update_status_position` 拼的、
            // 重绘是 `invalidate` 触发的。两件事都不做的话提示永远不上屏
            // （实测：只读文档按 `a`，日志里有 `apply_edit`、屏幕上一点变化都没有）。
            set_notice(reason);
            update_status_position(hwnd, run);
            invalidate(hwnd, DirtyRegion::status_only());
            return;
        }
        crate::editor::EditOutcome::Unchanged => {
            // 光标可能动了（方向键）→ 仍要重绘正文与状态栏。
        }
        crate::editor::EditOutcome::Replaced { .. } => {
            clear_notice();
            // **B05**：内容变了，大纲缓存作废；下次刷新从内存重解析。
            run.outline_dirty = true;
        }
    }

    // ③ 重排一屏 + ④ 视口跟随 + 状态栏。两者共用同一个函数，鼠标路径也调它。
    refollow(hwnd, run, edit_us);
}

// ── **输入法（TSF）**：合成串的绘制镜像 + 上屏 ─────────────────────────────

/// **TSF**：光标矩形（**客户区**坐标）—— `crate::tsf` 的 `GetTextExt` 的唯一输入。
///
/// 读 `AppState::caret_client`（由 `paint` 每帧写回）。TSF 侧再 `ClientToScreen`，
/// 所以这里不需要窗口句柄，也就不存在「回调里拿了 `HWND` 却不能用」的问题。
fn current_caret_screen_rect() -> Option<(i32, i32, i32, i32)> {
    with_cell(|c| c.state.as_ref().and_then(|s| s.caret_client))
}

/// **TSF**：主线程在消息间隙调一次 —— 把输入法写进合成串的文字搬到屏幕上。
///
/// # 两件事，顺序不能反
///
/// 1. **上屏**（`take_committed`）：输入法结束了合成、给出了终稿 → 走唯一的写路径
///    （`insert_committed_text`）进文档。它可能再投一个动作，所以放在前面。
/// 2. **合成串的镜像**（`take_dirty` + `composition`）：正在拼的字画在光标处。
///
/// # 为什么用「取脏位」而不是每次都比字符串
///
/// `Composition` 每敲一个字母都会变，而 `poll_tsf` 每条消息都被调用一次
/// （鼠标移动、绘制……）。比较一次 `Vec<u16>` 是 O(n) 的，而脏位是一次原子读。
/// 脏位置位之后才 clone 那十几个字 —— 代价落在「真的变了」的那几次上。
/// **IMM32 / CUAS**：把「正在拼的串」写进 `AppState` 并标脏，返回是否真的变了。
///
/// 三条 `WM_IME_*`（开始 / 更新 / 结束）都调它：`None` = 清空（合成结束或被取消）。
/// 与 TSF 那条路共用同一个字段 `AppState::composing`，所以**画法也只有一处**
/// （`view::draw_frame` 画在光标处、带下划线）。
///
/// # 为什么「只在变了时」才标脏
///
/// 输入法会为同一个合成串发好几次 `WM_IME_COMPOSITION`（属性变、光标位置变、串没变）。
/// 每次都重画整块正文是白烧 —— 光标闪烁 530 ms 一次，那样会让合成串跟着闪。
fn set_composing(hwnd: HWND, text: Option<String>) -> bool {
    let next = text.map(|t| t.encode_utf16().collect::<Vec<u16>>());
    // 空串与 `None` 是同一件事（没有正在拼的内容）。
    let next = next.filter(|v| !v.is_empty());
    let changed = with_cell(|c| {
        let Some(s) = c.state.as_mut() else {
            return false;
        };
        if s.composing == next {
            return false;
        }
        s.composing = next;
        true
    });
    if changed {
        invalidate(hwnd, DirtyRegion::body_only());
    }
    changed
}

/// **输入法吞键检测**（两条路径共用）：连着好几个键被输入法吃掉、却一个字都没
/// 送出来时，往状态栏写一句人话。
///
/// # 为什么要专门做这个
///
/// 那种故障的表现是「键盘像坏了」：按键有反应（`VK_PROCESSKEY`），正文一个字都不动。
/// 用户没法判断是编辑器坏了、键盘坏了、还是输入法卡住了 —— 而我们的日志他也看不到。
/// 一句「输入法没送出文字 · Win+Space 换一个 / PDC_IME=imm」就把范围缩到输入法上，
/// 并给出两条立刻能走的路。
///
/// 阈值与文案在 `crate::ime`（纯逻辑 + 单测），这里只负责写状态栏与重画。
/// `poll_ime_warning` 用 `set_notice`。
pub fn poll_ime_warning(hwnd: HWND) {
    if !crate::ime::take_swallow_warning() {
        return;
    }
    set_notice(crate::ime::SWALLOWED_KEYS_NOTICE);
    crate::ime::log_line("ime-warn", crate::ime::SWALLOWED_KEYS_NOTICE);
    invalidate(hwnd, DirtyRegion::status_only());
}

pub fn poll_tsf(hwnd: HWND, run: &mut WindowRun) {    if !crate::tsf::enabled() {
        return;
    }
    if let Some(text) = crate::tsf::take_committed() {
        insert_committed_text(hwnd, run, &text);
    }
    if crate::tsf::take_dirty() {
        crate::ime::note_produced();
        let composing = crate::tsf::composition();
        let changed = with_cell(|c| {
            let Some(s) = c.state.as_mut() else {
                return false;
            };
            if s.composing == composing {
                return false;
            }
            s.composing = composing;
            true
        });
        if changed {
            invalidate(hwnd, DirtyRegion::body_only());
        }
    }
}

/// **TSF**：把一段「输入法上屏的文本」插到光标处。
///
/// # 为什么它不是另一个 `apply_edit`
///
/// 它走的是与 `Ctrl+V` **完全相同**的一步（`Editor::insert`），只是内容来自输入法
/// 而不是剪贴板；收尾的三步（清提示 / 大纲作废 / `refollow`）也逐字相同。
/// 单独一个函数是因为 `EditKey` 是 `Copy` 的按键枚举，塞不进一个 `String`。
///
/// 中途没有任何「合成串」的痕迹：合成串住在 `crate::tsf` 里，上屏这一刻才变成
/// 文档里的字 —— 于是撤销栈看到的是「一次普通的插入」（`Ctrl+Z` 一次就撤掉它）。
fn insert_committed_text(hwnd: HWND, run: &mut WindowRun, text: &str) {
    if text.is_empty() {
        return;
    }
    let Some(buf) = run.documents.active_mut() else {
        return;
    };
    let Some(ed) = buf.editing.as_mut() else {
        return;
    };
    let Some(doc) = buf.opened.doc.as_mut() else {
        return;
    };
    crate::crash::breadcrumb("ime-commit", ed.editor.offset(), doc.len());
    let normalized = crate::editor::normalize_paste(text.as_bytes(), ed.editor.eol);
    let outcome = ed.editor.insert(doc, &normalized);
    let edit_us = 0u64;
    match outcome {
        crate::editor::EditOutcome::Rejected { reason } => {
            // 只读文档：与按键路径同一条口径 —— 必须给提示，不能静默无效。
            set_notice(reason);
            update_status_position(hwnd, run);
            invalidate(hwnd, DirtyRegion::status_only());
            return;
        }
        crate::editor::EditOutcome::Unchanged => {}
        crate::editor::EditOutcome::Replaced { .. } => {
            clear_notice();
            run.outline_dirty = true;
        }
    }
    refollow(hwnd, run, edit_us);
}

/// **阶段六批次 1 / 3（FR-8.2 / 8.4 / NFR-8.7）**：更新 chrome 的 hover，
/// **只在变化时**重画受影响的那一条带。
///
/// # 为什么「只在变化时」是硬要求
///
/// `WM_MOUSEMOVE` 在 1000 Hz 的鼠标上每秒可以来上千条。无条件重画 chrome
/// 会把它变成一条持续烧 CPU 的路径，而其中 99.9% 的帧与上一帧**完全相同**。
///
/// # 三条带各脏各的（阶段六批次 3）
///
/// | 变化 | 脏区 |
/// |---|---|
/// | 窗口控件 hover | `title_only()`（**不再重画整个正文**） |
/// | 菜单栏 hover | `menu_only()` |
/// | 弹出层 hover / 换菜单 | `menu_and_body()`（弹出层盖在正文上，旧位置要盖回去） |
///
/// # 弹出层在 hover 时**不关闭**
///
/// 鼠标移出菜单栏 / 弹出层只清 hover；只有 `Esc` / `Alt` / 失焦 / 点击外部才关
/// （PLAN §4.6 的转移表：移出只清 hover，避免误关）。
fn note_chrome_hover(hwnd: HWND, x: i32, y: i32) {
    let (mode, dirty) = with_cell(|c| {
        let Some(s) = c.state.as_mut() else {
            return (crate::chrome_mode::ChromeMode::Classic, DirtyRegion::none());
        };
        if s.chrome_mode == crate::chrome_mode::ChromeMode::Classic {
            return (s.chrome_mode, DirtyRegion::none());
        }
        let bar_hit = crate::menu::hit_bar(&s.menu_bar_last_layout, x, y);
        // ── 菜单层开着：菜单优先，窗口控件不参与 ────────────────────
        if s.menu.focus != crate::menu::Focus::Document {
            let mut dirty = DirtyRegion::none();
            // 菜单层接管指针：工具栏的 hover / 按下不该留在下面。
            if s.toolbar_hover.take().is_some() {
                dirty.merge(DirtyRegion::toolbar_only());
            }
            if s.toolbar_pressed.take().is_some() {
                dirty.merge(DirtyRegion::toolbar_only());
            }
            if s.tab_hover.take().is_some() {
                dirty.merge(DirtyRegion::title_only());
            }
            // ① 菜单栏 hover（展开中**首次进入**另一个顶级项 = 切过去，FR-8.4.3）。
            //
            // 判据必须是「hover **变化**」，不能是「hover 与当前菜单不同」：
            // 键盘 `→` 切到下一个菜单之后，指针仍然停在原来那一项上；那时任何
            // 一条与指针位置无关的 `WM_MOUSEMOVE` 都会把菜单又切回去 —— 用户会
            // 看到「按右键换过去，一眨眼又弹回」。
            let hover_changed = s.menu.hover_bar != bar_hit;
            if hover_changed {
                s.menu.hover_bar = bar_hit;
                dirty.merge(DirtyRegion::menu_only());
            }
            if hover_changed {
                if let (crate::menu::Focus::Popup(open), Some(other)) = (s.menu.focus, bar_hit) {
                    if other != open {
                        if let Some(ctx) = s.menu.freeze {
                            let rows = crate::menu::rows(other, &ctx);
                            s.menu.bar_selected = other;
                            s.menu.focus = crate::menu::Focus::Popup(other);
                            s.menu.highlighted =
                                crate::menu::first_enabled(&rows, 0, 1).unwrap_or(0);
                            s.menu.hover_row = None;
                        }
                        dirty = DirtyRegion::menu_and_body();
                    }
                }
            }
            // ② 弹出层里的 hover 行。
            let row_hit = match s.menu.focus {
                crate::menu::Focus::Popup(_) => {
                    match crate::menu::hit_popup(&s.popup_last_layout, x, y) {
                        crate::menu::PopupHit::Item(i) => Some(i),
                        _ => None,
                    }
                }
                _ => None,
            };
            if s.menu.hover_row != row_hit {
                s.menu.hover_row = row_hit;
                // **E15**：悬停禁用项时把「为什么不可用」写进状态栏。
                s.menu_hint = match (s.menu.focus, row_hit) {
                    (crate::menu::Focus::Popup(menu), Some(row)) => s.menu.freeze.and_then(|ctx| {
                        // **注意**：这里在 `with_cell` 的闭包里，绝不能调用会再加锁的
                        // 函数（`tab_list_rows_from_state` 就是那种）—— 那把锁不可重入。
                        // 溢出列表的行没有命令，本来就给不出原因，直接跳过。
                        let rows = match menu {
                            crate::menu::TAB_CONTEXT_MENU => crate::menu::tab_context_rows(&ctx),
                            crate::menu::TAB_LIST_MENU => return None,
                            _ => crate::menu::rows(menu, &ctx),
                        };
                        rows.get(row).and_then(|r| {
                            r.command.and_then(|c| {
                                crate::commands::disabled_reason(c, &ctx).map(|why| {
                                    format!("{} — {why}", crate::commands::meta(c).label)
                                })
                            })
                        })
                    }),
                    _ => None,
                };
                // 弹出层那一片像素属于正文矩形（见 `DirtyRegion::menu_and_body`）。
                dirty.merge(DirtyRegion::menu_and_body());
                dirty.merge(DirtyRegion::status_only());
            }
            if !dirty.is_empty() {
                s.pending = dirty;
            }
            return (s.chrome_mode, dirty);
        }
        // ── 正文模式：菜单栏 hover + 窗口控件 hover ──────────────────
        let mut dirty = DirtyRegion::none();
        if s.menu.hover_bar != bar_hit {
            s.menu.hover_bar = bar_hit;
            dirty.merge(DirtyRegion::menu_only());
        }
        // **阶段六批次 4**：工具栏 hover（菜单栏优先；两者在 y 上不重叠）。
        let toolbar_hit = if bar_hit.is_none() {
            s.toolbar_last_layout.hit(x, y)
        } else {
            crate::toolbar::ToolbarHit::Blank
        };
        let next_toolbar = match toolbar_hit {
            crate::toolbar::ToolbarHit::Button(i) => Some(i),
            _ => None,
        };
        if s.toolbar_hover != next_toolbar {
            s.toolbar_hover = next_toolbar;
            dirty.merge(DirtyRegion::toolbar_only());
        }
        // **阶段六批次 2**：标签 hover（关闭格只在活动 / hover 标签上出现）。
        // 命中用 `hit_test`（不带关闭格）—— 关闭格是否可点由 `chrome_click` 的
        // `hit_test_with` 决定；这里只需要「指针在哪一个标签上」。
        let next_tab = match crate::tabbar::hit_test(&s.tabs_last_layout, x, y) {
            crate::tabbar::Hit::Tab(i) => Some(i),
            _ => None,
        };
        if s.tab_hover != next_tab {
            s.tab_hover = next_tab;
            dirty.merge(DirtyRegion::title_only());
        }
        let hit = crate::chrome::hit(&s.chrome, x, y);
        let next_button = match hit {
            crate::chrome::Hit::WindowButton(i)
                if bar_hit.is_none() && next_toolbar.is_none() =>
            {
                Some(i)
            }
            _ => None,
        };
        if s.hover_chrome_button != next_button {
            s.hover_chrome_button = next_button;
            // **阶段六批次 3**：标题行单独一条带，不再借 `body_only` 重画正文。
            dirty.merge(DirtyRegion::title_only());
        }
        if !dirty.is_empty() {
            s.pending = dirty;
        }
        (s.chrome_mode, dirty)
    });
    if mode == crate::chrome_mode::ChromeMode::Classic || dirty.is_empty() {
        return;
    }
    invalidate(hwnd, dirty);
}

/// **阶段六批次 1 / 3**：鼠标离开窗口时清掉全部 hover。
///
/// 没有它，指针从菜单栏直接移出窗口之后，那一项会一直亮着 —— 用户会以为
/// 菜单还开着。`WM_MOUSELEAVE` 只在 `TrackMouseEvent(TME_LEAVE)` 装过之后才来，
/// 而装它的位置是 `WM_MOUSEMOVE` 的首次进入（见 `wnd_proc`）。
fn clear_chrome_hover(hwnd: HWND) {
    let dirty = with_cell(|c| {
        let Some(s) = c.state.as_mut() else {
            return DirtyRegion::none();
        };
        if s.chrome_mode == crate::chrome_mode::ChromeMode::Classic {
            return DirtyRegion::none();
        }
        let mut dirty = DirtyRegion::none();
        if s.hover_chrome_button.take().is_some() {
            dirty.merge(DirtyRegion::title_only());
        }
        if s.menu.hover_bar.take().is_some() {
            dirty.merge(DirtyRegion::menu_only());
        }
        if s.menu.hover_row.take().is_some() {
            dirty.merge(DirtyRegion::menu_and_body());
        }
        if s.toolbar_hover.take().is_some() {
            dirty.merge(DirtyRegion::toolbar_only());
        }
        if s.toolbar_pressed.take().is_some() {
            dirty.merge(DirtyRegion::toolbar_only());
        }
        if s.tab_hover.take().is_some() {
            dirty.merge(DirtyRegion::title_only());
        }
        if !dirty.is_empty() {
            s.pending = dirty;
        }
        dirty
    });
    if !dirty.is_empty() {
        invalidate(hwnd, dirty);
    }
}

/// **阶段六批次 3（FR-8.4 / 8.7）**：菜单层上的点击。返回 `true` = 已吞掉。
///
/// # 三层优先级（这张表就是实现）
///
/// ```text
/// ① 菜单层的弹出层开着
///      命中菜单栏的另一个顶级项      → 切到那一个（冻结的上下文不变）
///      命中同一个顶级项              → 收起全部（再点一次 = 关）
///      命中可用项                    → 执行命令
///      命中分隔线 / 禁用项 / 描边    → 吞掉，不执行
///      点在弹出层外面                → 收起全部，且**吞掉这次点击**
/// ② 只有菜单栏有焦点（Alt/F10）
///      命中顶级项                    → 展开
///      点在别处                      → 收起，吞掉
/// ③ 正文模式
///      命中顶级项                    → 展开
///      其它                          → 返回 false（交给窗口控件 / 标签 / 正文）
/// ```
/// **阶段六批次 2**：从 `AppState` 的标签镜像造溢出列表的行。
fn tab_list_rows_from_state(start: usize) -> Vec<crate::menu::PopupRow> {
    with_cell(|c| {
        let Some(strip) = c.state.as_ref().and_then(|s| s.tabs.as_ref()) else {
            return Vec::new();
        };
        let titles: Vec<String> = strip
            .titles
            .iter()
            .map(|v| String::from_utf16_lossy(v))
            .collect();
        let mut rows = crate::menu::tab_list_rows(&titles, &strip.dirty, strip.active);
        rows.split_off(start.min(rows.len()))
    })
}

fn menu_click(hwnd: HWND, run: &mut WindowRun, x: i32, y: i32, drag: bool, release: bool) -> bool {
    let (mode, state, bar_layout, popup_layout) = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| (s.chrome_mode, s.menu, s.menu_bar_last_layout.clone(), s.popup_last_layout.clone()))
            .unwrap_or((
                crate::chrome_mode::ChromeMode::Classic,
                crate::menu::MenuState::default(),
                crate::menu::BarLayout::default(),
                crate::menu::PopupLayout::default(),
            ))
    });
    if mode != crate::chrome_mode::ChromeMode::Modern {
        return false;
    }
    let bar_hit = crate::menu::hit_bar(&bar_layout, x, y);
    match state.focus {
        crate::menu::Focus::Document => {
            if let Some(menu) = bar_hit {
                if !drag {
                    open_menu_popup(hwnd, run, menu);
                }
                return true;
            }
            false
        }
        crate::menu::Focus::MenuBar => {
            if let Some(menu) = bar_hit {
                if !drag {
                    open_menu_popup(hwnd, run, menu);
                }
            } else if !drag {
                close_menu(hwnd);
            }
            true
        }
        crate::menu::Focus::Popup(menu) => {
            if let Some(other) = bar_hit {
                if !drag {
                    if other == menu {
                        close_menu(hwnd);
                    } else {
                        open_menu_popup(hwnd, run, other);
                    }
                }
                return true;
            }
            match crate::menu::hit_popup(&popup_layout, x, y) {
                crate::menu::PopupHit::Item(row) => {
                    // **E15**：按下只记「按在哪」，抬起仍在同一行才执行。
                    let pressed = with_cell(|c| {
                        c.state.as_ref().and_then(|s| s.menu.pressed)
                    });
                    if !release {
                        if !drag {
                            with_cell(|c| {
                                if let Some(s) = c.state.as_mut() {
                                    s.menu.pressed = Some((menu, row));
                                }
                            });
                        }
                        return true;
                    }
                    if pressed != Some((menu, row)) {
                        return true;
                    }
                    with_cell(|c| {
                        if let Some(s) = c.state.as_mut() {
                            s.menu.pressed = None;
                        }
                    });
                    let Some(ctx) = state.freeze else {
                        return true;
                    };
                    let rows = match menu {
                        crate::menu::TAB_CONTEXT_MENU => crate::menu::tab_context_rows(&ctx),
                        crate::menu::TAB_LIST_MENU => {
                            tab_list_rows_from_state(state.tab_list_start)
                        }
                        _ => crate::menu::rows(menu, &ctx),
                    };
                    if !drag {
                        if let Some(r) = rows.get(row) {
                            if r.is_enabled_item() {
                                let command = r.command;
                                let tab = r.tab;
                                // 标签右键的「关闭」作用于**右键那个标签**，
                                // 不是「当前标签」（右键不切换活动标签）。
                                if command == Some(crate::commands::Command::CloseTab) {
                                    if let Some(i) = state.tab_target {
                                        close_menu(hwnd);
                                        request_close_tab_at(hwnd, run, i);
                                        return true;
                                    }
                                }
                                if matches!(
                                    command,
                                    Some(
                                        crate::commands::Command::CopyFileName
                                            | crate::commands::Command::CopyFullPath
                                    )
                                ) {
                                    if let Some(i) = state.tab_target {
                                        close_menu(hwnd);
                                        copy_tab_path(
                                            hwnd,
                                            run,
                                            i,
                                            command == Some(crate::commands::Command::CopyFullPath),
                                        );
                                        return true;
                                    }
                                }
                                close_menu(hwnd);
                                if let Some(i) = tab {
                                    activate_document(hwnd, run, i);
                                } else if let Some(cmd) = command {
                                    dispatch_command(hwnd, run, cmd);
                                }
                            }
                        }
                    }
                    true
                }
                // 描边 / 内边距：吞掉，不执行也不关菜单。
                crate::menu::PopupHit::Inside => true,
                // 点在外面：收起菜单，**吞掉**这次点击（不落到正文）。
                crate::menu::PopupHit::Outside => {
                    if !drag {
                        close_menu(hwnd);
                    }
                    true
                }
            }
        }
    }
}

/// **阶段六批次 1（FR-8.2 / 8.3）**：chrome 上的点击。返回 `true` = **已吞掉**。
///
/// # 它处理哪几种
///
/// | 命中 | 动作 |
/// |---|---|
/// | `WindowButton(0)` | `ShowWindow(SW_MINIMIZE)` |
/// | `WindowButton(1)` | `SW_MAXIMIZE` / `SW_RESTORE`（看当前是不是最大化） |
/// | `WindowButton(2)` | `WM_CLOSE` —— 走**已有的**未保存确认链，不新开退出路径 |
/// | `Tabs` | 交给 `tabbar::hit_test`（与 classic 那条路径同一个函数） |
/// | `Overflow` / `Menu` / `PathChip` / `ChromeBlank` / `TitleBlank` | 吞掉 |
/// | `Toolbar` | 交给 [`toolbar_click`]（按钮派发命令；路径条 / 空白吞掉） |
/// | `None` | 返回 `false`，让 `apply_click` 继续问正文 |
///
/// 菜单层先于本函数（[`menu_click`]）：弹出层是最高层的覆盖物。
/// **阶段六批次 4（FR-8.6.3 / 8.6.5）**：工具栏上的点击。返回 `true` = 已吞掉。
///
/// 与菜单项走**同一个** [`dispatch_command`]：点击工具栏的「保存」与按 `Ctrl+S`
/// 产生的动作序列逐条相同。`pressed` 只负责视觉（按下那一刻的深色底），
/// 命令仍然在按下时执行 —— 与原生按钮的「按下即触发」一致。
fn toolbar_click(hwnd: HWND, run: &mut WindowRun, x: i32, y: i32, drag: bool) -> bool {
    let (mode, in_toolbar, layout) = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| {
                (
                    s.chrome_mode,
                    s.chrome.toolbar.contains(x, y),
                    s.toolbar_last_layout.clone(),
                )
            })
            .unwrap_or((
                crate::chrome_mode::ChromeMode::Classic,
                false,
                crate::toolbar::Layout::default(),
            ))
    });
    if mode != crate::chrome_mode::ChromeMode::Modern || !in_toolbar {
        return false;
    }
    match layout.hit(x, y) {
        crate::toolbar::ToolbarHit::Button(i) => {
            if !drag {
                let enabled = with_cell(|c| {
                    c.state.as_ref().is_some_and(|s| {
                        crate::toolbar::BUTTONS.get(i).is_some_and(|b| {
                            crate::commands::enabled(b.command, &s.toolbar_ctx)
                        })
                    })
                });
                // 禁用按钮既不亮按下态，也不派发命令（与菜单里灰掉的项一致）。
                if !enabled {
                    return true;
                }
                with_cell(|c| {
                    if let Some(s) = c.state.as_mut() {
                        s.toolbar_pressed = Some(i);
                        s.pending.merge(DirtyRegion::toolbar_only());
                    }
                });
                invalidate(hwnd, DirtyRegion::toolbar_only());
                if let Some(button) = crate::toolbar::BUTTONS.get(i) {
                    dispatch_command(hwnd, run, button.command);
                }
            }
            true
        }
        // 路径条 / 空白 / 分隔线：吞掉，不落到正文。
        crate::toolbar::ToolbarHit::PathChip | crate::toolbar::ToolbarHit::Blank => true,
    }
}

/// **阶段六批次 2（FR-8.3.7）**：中键点了标签 → 走与关闭格 / `Ctrl+W`
/// 完全相同的确认链（脏标签不会静默丢改动）。
fn middle_click(hwnd: HWND, run: &mut WindowRun, x: i32, y: i32) {
    let layout = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| s.tabs_last_layout.clone())
            .unwrap_or_default()
    });
    if let crate::tabbar::Hit::Tab(i) = crate::tabbar::hit_test(&layout, x, y) {
        request_close_tab_at(hwnd, run, i);
    }
}

/// **阶段六批次 5（FR-8.12）**：在标签上按下 —— 记下起点（还没进入拖动）。
fn start_tab_drag(hwnd: HWND, index: usize, x: i32, y: i32) {
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.tab_drag = Some(crate::tabbar::Drag::begin(index, x, y));
        }
    });
    let _ = hwnd;
}

/// **阶段六批次 5（FR-8.12.1 / 8.12.4）**：拖动移动；越过阈值后更新插入位置，
/// 离开标题行则取消。
fn tab_drag_move(hwnd: HWND, x: i32, y: i32) {
    let scale = projectdocs_platform::dpi_scale(hwnd);
    let (outcome, changed) = with_cell(|c| {
        let Some(s) = c.state.as_mut() else {
            return (crate::tabbar::DragUpdate::Stay, false);
        };
        let Some(mut drag) = s.tab_drag else {
            return (crate::tabbar::DragUpdate::Stay, false);
        };
        let outcome = drag.update(&s.tabs_last_layout, x, y, scale);
        match outcome {
            crate::tabbar::DragUpdate::Cancel => {
                s.tab_drag = None;
                (outcome, true)
            }
            crate::tabbar::DragUpdate::Active => {
                let changed = s.tab_drag != Some(drag);
                s.tab_drag = Some(drag);
                (outcome, changed)
            }
            crate::tabbar::DragUpdate::Stay => (outcome, false),
        }
    });
    let _ = outcome;
    if changed {
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.pending.merge(DirtyRegion::title_only());
            }
        });
        invalidate(hwnd, DirtyRegion::title_only());
    }
}

/// **阶段六批次 5（FR-8.12.3）**：松开 —— 只有进入拖动才重排。
fn tab_drag_drop(hwnd: HWND, run: &mut WindowRun) {
    let drag = with_cell(|c| c.state.as_mut().and_then(|s| s.tab_drag.take()));
    let Some(drag) = drag else {
        return;
    };
    if drag.active {
        let to = if drag.insert > drag.from {
            drag.insert - 1
        } else {
            drag.insert
        };
        if to < run.documents.len() && to != drag.from && run.documents.move_buffer(drag.from, to) {
            refresh_tabs(run);
        }
    }
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.pending.merge(DirtyRegion::title_only());
        }
    });
    invalidate(hwnd, DirtyRegion::title_only());
}

/// **阶段六批次 5（FR-8.12.4）**：取消拖动（`Esc` / 失焦）。
fn cancel_tab_drag(hwnd: HWND) {
    let had = with_cell(|c| {
        let Some(s) = c.state.as_mut() else {
            return false;
        };
        if s.tab_drag.take().is_some() {
            s.pending.merge(DirtyRegion::title_only());
            true
        } else {
            false
        }
    });
    if had {
        invalidate(hwnd, DirtyRegion::title_only());
    }
}

/// 拖标签期间键盘只认 `Esc`。
fn tab_drag_active() -> bool {
    with_cell(|c| c.state.as_ref().is_some_and(|s| s.tab_drag.is_some()))
}

/// **阶段六批次 2（FR-8.7.6）**：复制当前标签的文件名 / 完整路径。
///
/// 只写剪贴板，**不改文档**；状态栏说一句结果（与其它「静默动作」一致）。
fn copy_active_path(hwnd: HWND, run: &mut WindowRun, full: bool) {
    let index = run.documents.active_index();
    copy_tab_path(hwnd, run, index, full);
}

/// **阶段六批次 2**：复制第 `index` 个标签的路径（右键菜单可能指向非活动标签）。
fn copy_tab_path(hwnd: HWND, run: &mut WindowRun, index: usize, full: bool) {
    let Some(buf) = run.documents.buffers().get(index) else {
        return;
    };
    let text = if full {
        buf.path().display().to_string()
    } else {
        buf.path()
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| buf.path().display().to_string())
    };
    let ok = crate::clipboard::set_text(&text);
    set_save_status(Some(if ok {
        if full {
            format!("已复制完整路径：{text}")
        } else {
            format!("已复制文件名：{text}")
        }
    } else {
        "复制失败：剪贴板被别的程序占用".into()
    }));
    update_status_position(hwnd, run);
    invalidate(hwnd, DirtyRegion::status_only());
}

fn chrome_click(hwnd: HWND, run: &mut WindowRun, x: i32, y: i32, drag: bool) -> bool {
    // **阶段六批次 3**：菜单层最先问 —— 弹出层是最高层的覆盖物。
    if menu_click(hwnd, run, x, y, drag, false) {
        return true;
    }
    // **阶段六批次 4**：工具栏。
    if toolbar_click(hwnd, run, x, y, drag) {
        return true;
    }
    let (mode, rects) = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| (s.chrome_mode, s.chrome))
            .unwrap_or((crate::chrome_mode::ChromeMode::Classic, crate::chrome::ChromeRects::default()))
    });
    if mode == crate::chrome_mode::ChromeMode::Classic {
        return false;
    }
    match crate::chrome::hit(&rects, x, y) {
        crate::chrome::Hit::WindowButton(i) => {
            if !drag {
                window_button_click(hwnd, i);
            }
            true
        }
        crate::chrome::Hit::Tabs => {
            if !drag {
                // 与 classic 那条路径**同一个函数**（含 `first` 偏移）。
                let (layout, active, hover) = with_cell(|c| {
                    c.state
                        .as_ref()
                        .map(|s| (s.tabs_last_layout.clone(), s.tabs.as_ref().and_then(|t| t.active), s.tab_hover))
                        .unwrap_or_default()
                });
                match crate::tabbar::hit_test_with_mode(&layout, x, y, active, hover, crate::tabbar::close_buttons()) {
                    crate::tabbar::Hit::Tab(i) => {
                        activate_document(hwnd, run, i);
                        start_tab_drag(hwnd, i, x, y);
                    }
                    crate::tabbar::Hit::Close(i) => {
                        request_close_tab_at(hwnd, run, i);
                    }
                    crate::tabbar::Hit::Gap | crate::tabbar::Hit::None => {}
                }
            }
            true
        }
        // **阶段六批次 2**：溢出钮 → 标签列表。
        crate::chrome::Hit::Overflow => {
            if !drag {
                open_tab_list(hwnd, run);
            }
            true
        }
        // 其余全是「chrome 里的非正文区域」—— 吞掉。
        crate::chrome::Hit::Menu
        | crate::chrome::Hit::Toolbar
        | crate::chrome::Hit::PathChip
        | crate::chrome::Hit::ChromeBlank
        | crate::chrome::Hit::TitleBlank => true,
        crate::chrome::Hit::None => false,
    }
}

/// **阶段六批次 1（FR-8.2）**：窗口控件被点击。
///
/// # 关闭为什么发 `WM_CLOSE` 而不是直接退出
///
/// `WM_CLOSE` 是**关窗请求**的既有唯一入口（`--chrome=classic` 下系统 × 也发它）。
/// 走它，未保存确认面板、崩溃备份、`--quit-without-save` 全部照常生效 ——
/// 自己调 `DestroyWindow` 会绕过那一整条链。
fn window_button_click(hwnd: HWND, index: usize) {
    use windows::Win32::UI::WindowsAndMessaging::{SW_MINIMIZE, SW_RESTORE};
    match index {
        0 => {
            // SAFETY: hwnd 有效；`SW_MINIMIZE` 只改窗口状态。
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(hwnd, SW_MINIMIZE);
            }
        }
        1 => {
            // **修复（最大化按钮点击无效 / 乱跳）**：以系统为准取当前状态。
            //
            // 旧实现读缓存 `AppState::window_maximized`。它在 `WM_SIZE` 与
            // `paint` 里刷新，理论上够用；但**点击这一下**必须绝对准确 ——
            // 判错一次就是「该还原却再最大化一次」（用户看到窗口跳一下、没反应）。
            // `refresh_maximized` 同时把结果写回缓存，于是两条路径不会各说各话。
            let maximized = refresh_maximized(hwnd);
            let cmd = if maximized {
                SW_RESTORE
            } else {
                windows::Win32::UI::WindowsAndMessaging::SW_MAXIMIZE
            };
            // SAFETY: 同上。
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(hwnd, cmd);
            }
            // 最大化状态会在紧随其后的 `WM_SIZE` 里刷新；这里不抢先写，
            // 免得「写了一个与系统不一致的值」。
        }
        _ => {
            // **走既有的关窗链**（未保存确认 / 备份 / 强制退出都在那里）。
            // SAFETY: hwnd 有效；`WM_CLOSE` 只是投一条消息（`DefWindowProcW` 会转成
            // `DestroyWindow`，而我们的 `wnd_proc` 在 `WM_CLOSE` 上是投邮箱）。
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    Some(hwnd),
                    WM_CLOSE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }
}

/// 鼠标命中 → 光标（单击定位、双击选词、三击选行、拖动扩选）。
///
/// # 批次 1.2：先问标签栏，**再**问正文
///
/// 标签栏占正文区顶部那一条，所以鼠标落在那里时**绝不能**走正文的
/// `hit_test` —— 否则点第 2 个标签会让光标跳到正文第一行（用户看到的却是
/// 「标签切过去了但内容没变」，或者更糟：`activate_document` 与 `apply_click`
/// 两件事都做了）。
///
/// 判据与顺序：
///
/// ```text
/// ① layout = AppState::tabs 里的那一份（**与绘制同一个值**）
/// ② tabbar::hit_test(&layout, x, y)
///      Tab(i) → activate_document(i)，**吞掉**这次点击
///      Gap    → 什么都不做，**吞掉**
///      None   → 走下面的正文命中测试（与批次 1.2 之前逐字节相同）
/// ```
///
/// # 为什么拖动也要过这一关
///
/// `WM_MOUSEMOVE`（左键按着）与单击走同一条 `apply_click`。若只在单击时判标签栏，
/// 用户在正文里拖选到顶部时会「顺路」点到标签栏那一条 —— 而 `activate_document`
/// 会切走整个文档。所以在**这里**（唯一的鼠标入口）判一次，三种消息就都覆盖了。
/// **B08**：点击是不是落在预览面板里（预览开着时右侧那一列不参与正文命中）。
fn preview_contains(run: &WindowRun, x: i32, y: i32) -> bool {
    if run.preview.is_none() {
        return false;
    }
    with_cell(|c| {
        c.state
            .as_ref()
            .and_then(|s| s.preview_last_layout.panel)
            .is_some_and(|p| p.contains(x, y))
    })
}

/// **E16**：状态栏「行 N」段 → 打开 ``Ctrl+G`` 输入条；编码 / EOL 段 → 打开
/// 命令面板并按「保存格式」过滤。
fn status_segment_click(hwnd: HWND, run: &mut WindowRun, x: i32, y: i32) -> bool {
    let text = with_cell(|c| {
        c.state.as_ref().and_then(|s| {
            s.status_segments
                .iter()
                .find(|(rect, _)| rect.contains(x, y))
                .map(|(_, t)| t.clone())
        })
    });
    let Some(text) = text else {
        return false;
    };
    let t = text.trim();
    if t.starts_with("行 ") {
        open_prompt(hwnd);
    } else if matches!(
        t,
        "UTF-8"
            | "UTF-8 BOM"
            | "UTF-16 LE"
            | "UTF-16 BE"
            | "GB18030"
            | "Latin-1"
            | "LF"
            | "CRLF"
            | "CR"
    ) {
        open_palette_query(hwnd, run, "保存格式");
    } else if projectdocs_text::Lang::all().any(|l| l.name() == t) {
        open_language_palette(hwnd, run);
    }
    true
}

/// **E17**：命中搜索条右侧按钮并执行对应动作。返回 `true` = 已消费这次点击。
fn search_button_click(hwnd: HWND, run: &mut WindowRun, x: i32, y: i32) -> bool {
    if run.search.is_none() {
        return false;
    }
    let id = with_cell(|c| {
        c.state
            .as_ref()
            .and_then(|s| s.search_buttons.iter().find(|b| b.rect.contains(x, y)).map(|b| b.id))
    });
    let Some(id) = id else {
        return false;
    };
    let action = match id {
        0 => crate::search_panel::Action::Escape,
        1 => crate::search_panel::Action::ToggleCase,
        2 => crate::search_panel::Action::ToggleWord,
        3 => crate::search_panel::Action::Previous,
        _ => crate::search_panel::Action::Next,
    };
    search_action(hwnd, run, action);
    true
}

/// **B08**：顶部通道（搜索条 / `Ctrl+G` 输入条）当前是否可见，且点击落在它里面。
fn top_channel_contains(hwnd: HWND, _run: &WindowRun, x: i32, y: i32) -> bool {
    let prompt_open = with_cell(|c| {
        c.state
            .as_ref()
            .is_some_and(|s| s.prompt.is_some() || s.search_bar.is_some())
    });
    if !prompt_open {
        return false;
    }
    let (w, _) = client_size(hwnd);
    let scale = projectdocs_platform::dpi_scale(hwnd);
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let bar_top = chrome_top();
    let bar_h = view::scaled_prompt_height(scale);
    x >= 0 && (w <= 0 || x < w) && y >= bar_top && y < bar_top + bar_h
}

/// **B08**：状态栏是自绘 chrome；点在它上面不能被正文当作第 N 行。
fn status_bar_contains(hwnd: HWND, _x: i32, y: i32) -> bool {
    let (_, h) = client_size(hwnd);
    let scale = projectdocs_platform::dpi_scale(hwnd);
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let status_h = view::scaled_status_bar_height(scale);
    status_bar_at(h, status_h, y)
}

/// **B08**：状态栏命中（纯几何，测试可直接断言）。
fn status_bar_at(client_h: i32, status_h: i32, y: i32) -> bool {
    y >= (client_h - status_h).max(0) && y < client_h
}

/// **D01**：滚动条命中/拖动。返回 `true` = 这次点击归滚动条。
fn scrollbar_click(hwnd: HWND, run: &mut WindowRun, x: i32, y: i32, drag: bool) -> bool {
    // **D02**：先判水平条（在正文底部）。
    let hbar = with_cell(|c| {
        c.state.as_ref().and_then(|s| {
            s.hscrollbar_last.map(|l| {
                (l, s.scroll_columns, s.viewport.columns)
            })
        })
    });
    if let Some((layout, total_cols, visible_cols)) = hbar {
        if layout.track.contains(x, y) {
            let was = with_cell(|c| {
                c.state
                    .as_ref()
                    .is_some_and(|s| s.hscrollbar_drag)
            });
            if !drag {
                with_cell(|c| {
                    if let Some(s) = c.state.as_mut() {
                        s.hscrollbar_drag = true;
                        s.scrollbar_drag = false;
                    }
                });
            } else if !was {
                return false;
            }
            let col = crate::scrollbar::column_at_x(&layout, x, visible_cols, total_cols);
            with_cell(|c| {
                if let Some(s) = c.state.as_mut() {
                    s.x_offset = col;
                }
            });
            invalidate(hwnd, DirtyRegion::body_only());
            return true;
        }
    }
    let Some((layout, total, visible)) = with_cell(|c| {
        c.state.as_ref().and_then(|s| {
            s.scrollbar_last.map(|l| {
                (
                    l,
                    s.total_lines,
                    s.viewport.page_rows as u64,
                )
            })
        })
    }) else {
        return false;
    };
    if total == 0 || !layout.track.contains(x, y) {
        return false;
    }
    let was_dragging = with_cell(|c| {
        c.state
            .as_ref()
            .is_some_and(|s| s.scrollbar_drag)
    });
    if !drag {
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.scrollbar_drag = true;
            }
        });
    } else if !was_dragging {
        return false;
    }
    let line = crate::scrollbar::line_at_y(&layout, y, visible, total);
    apply_scroll(hwnd, run, crate::scroll::ScrollRequest::ToLine(line));
    true
}

/// **E18**：双击的第二次点击不该再 toggle 一次目录（第一次已展开）。
fn tree_click_should_toggle(clicks: u8) -> bool {
    clicks == 1
}

/// **E17**：搜索条右侧按钮的几何（`id`：0 ×、1 Aa、2 全词、3 ↑、4 ↓）。
fn search_button_layout(
    left: i32,
    right: i32,
    top: i32,
    height: i32,
    scale: f32,
) -> Vec<view::SearchButton> {
    const LABELS: [&str; 5] = ["×", "Aa", "W", "↑", "↓"];
    let w = view::scaled_prompt_height(scale).max(1);
    let button_w = (w as i32).min((right - left) / 6).max(16);
    let mut out = Vec::with_capacity(5);
    let mut x = right - 4;
    // 视觉顺序（左→右）是 ↑ ↓ Aa W ×；从右往左建。
    for (slot, id) in [0u8, 2, 1, 4, 3].into_iter().enumerate() {
        let _ = slot;
        let rect = crate::chrome::Rect {
            left: (x - button_w).max(left),
            top,
            right: x,
            bottom: top + height,
        };
        out.push(view::SearchButton {
            label: LABELS[id as usize],
            rect,
            id,
        });
        x -= button_w + 2;
    }
    out.reverse();
    out
}

fn apply_click(
    hwnd: HWND,
    run: &mut WindowRun,
    x: i32,
    y: i32,
    clicks: u8,
    drag: bool,
    alt: bool,
    ctrl: bool,
    shift: bool,
) {
    // **A06**：关窗对话框是真模态 —— 点标签/树/工具栏/正文一律吞掉。
    // 否则面板问 A、用户点 B 之后按 N，回答会作用到 B（或关掉 A 的标签）。
    if run.asking_close {
        return;
    }
    // **P1**：设置页也是真模态 —— 页面里的点击只改页面自己（搜索焦点 / 分类 /
    // 选中项），页面外（标签栏 / 正文 / 工具栏）一律吞掉。
    //
    // 为什么它排在 `scrollbar_click` / `chrome_click` 之前：页面盖住了正文区的
    // 滚动条与工具栏下方的区域，而「盖住的东西不该还能点」只有一处实现
    // 才不会有漏网之鱼（与关窗对话框同一个理由）。
    if settings_open() {
        if !drag {
            settings_click(hwnd, run, x, y);
        }
        return;
    }
    // **D06**：命令面板是模态浮层；点击只吞掉（键盘 Enter 才是执行）。
    if run.palette.is_some() {
        return;
    }
    // **D01**：滚动条先于正文命中；拖动 thumb 时按 y 映射到行。
    if scrollbar_click(hwnd, run, x, y, drag) {
        return;
    }
    // ── 阶段六批次 1：窗口 chrome **最先问** ────────────────────────────
    //
    // # 为什么它在浮层之前
    //
    // chrome 是**常驻最高层**（标题行 + 窗口控件），而快速打开浮层盖的是**正文**
    // 那一片。用户在标题行上点 × 时不该被浮层截走 —— 那会让「关窗口」变成
    // 「选中一个文件」。所以 chrome 的命中排在所有正文侧元素之前。
    //
    // # 为什么这里只处理 chrome 那几种，其余 return
    //
    // 与 `apply_click` 的整条纪律一致：**吞掉 = return**。落在 chrome 里但不在
    // 任何控件上（标题行空白，但 `WM_NCHITTEST` 已经把它变成拖动窗口了 ——
    // 走到这里只可能是 classic 或极端情况）也 return，不让光标跳到正文第一行。
    if chrome_click(hwnd, run, x, y, drag) {
        return;
    }
    // **B08**：预览、搜索条、状态栏都是覆盖层；点击不能穿透到正文。
    if preview_contains(run, x, y) {
        return;
    }
    // **E17**：搜索条右侧按钮先于「整条吞掉」判定。
    if search_button_click(hwnd, run, x, y) {
        return;
    }
    // **E16**：状态栏「行 N」/ 编码 / EOL 段可点。
    if status_segment_click(hwnd, run, x, y) {
        return;
    }
    if top_channel_contains(hwnd, run, x, y) || status_bar_contains(hwnd, x, y) {
        return;
    }
    // **批次 2.2**：快速打开浮层开着时，它**最先**问，而且是**最后一道**门。
    //
    // # 为什么它排在侧边栏之前
    //
    // 层级上它比侧边栏高：浮层盖住正文，而侧边栏在正文左边 —— 两者不重叠，
    // 所以「谁先问」在正常路径上不影响结果。排在前面是为了让下面那句
    // 「浮层开着时一切点击都不许漏进正文/侧边栏/标签栏」只有一处实现。
    //
    // # 为什么它吞掉**所有**点击（包括浮层外面那一片）
    //
    // 与面板模式同一条纪律：浮层开着时用户的心思在「选哪个文件」上，而点击正文
    // 会移动光标 —— 那个光标在他按 `Esc` 之后才会显现，而那时他已经忘了自己
    // 点过哪里。唯一的例外是点到候选上：那等于选中 + 打开。
    if run.quick.is_some() {
        if !drag {
            quick_click(hwnd, run, x, y);
        }
        return;
    }
    // ── 批次 3.2：结果列表排在侧边栏那一列之前 ──────────────────────────
    //
    // 两者占**同一条**垂直通道且互斥（`open_results` / `toggle_sidebar` 保证），
    // 所以顺序在正常路径上不影响结果；写在这里是为了与 `tree` 那段共用一种形状：
    // 「点在侧边栏那一列上」这件事只在这两段里各问一次。
    //
    // 命中用的是**上一帧真的画出去**的几何（`AppState::results_last_layout`）——
    // 与标签栏 / 侧边栏 / 浮层同一条纪律：用户点的是他眼睛看到的那个矩形。
    if run.results.is_some() {
        let layout = with_cell(|c| {
            c.state
                .as_ref()
                .map(|s| s.results_last_layout.clone())
                .unwrap_or_default()
        });
        if let Some(index) = layout.row_at(x, y) {
            if !drag {
                results_click(hwnd, run, index);
            }
            return;
        }
        // 面板里的空白 / 顶栏 / 页脚：吞掉（与 `TreeHit::Gap` 同一条理由）。
        if layout
            .panel
            .is_some_and(|p| p.contains(x, y))
        {
            return;
        }
    }
    // ── 批次 4.1：大纲侧栏（同一条垂直通道，三选一）──────────────────────
    //
    // 与结果列表那一段同一条形状：三者在结构上互斥（`hide_other_sidebars`），所以
    // 这一段的次序不影响结果 —— 写在 `tree` 之前是为了让「点在第几次元那一列上」
    // 这件事在源码上按 `results` → `outline` → `tree` 排，与 `paint` 里的绘制次序一致。
    //
    // 命中用的是**上一帧真的画出去**的几何（`AppState::outline_last_layout`）——
    // 与标签栏 / 侧边栏 / 结果列表 / 浮层同一条纪律：用户点的是他眼睛看到的那个矩形。
    if run.outline.is_some() {
        let layout = with_cell(|c| {
            c.state
                .as_ref()
                .map(|s| s.outline_last_layout.clone())
                .unwrap_or_default()
        });
        match crate::outline::hit_test(&layout, x, y) {
            crate::outline::Hit::Row(i) => {
                if !drag {
                    // **批次 4.2**：先问「点的是不是折叠三角」——若不是，它自己
                    // 退回 `outline_click`（跳转）。判据只在这一处。
                    outline_toggle(hwnd, run, i, x);
                }
                return;
            }
            // 面板里的空白 / 顶栏：吞掉（与 `TreeHit::Gap` 同一条理由）。
            crate::outline::Hit::Gap => return,
            crate::outline::Hit::None => {}
        }
    }
    // ── 批次 2.1：侧边栏最先问 ──────────────────────────────────────────
    //
    // # 顺序：侧边栏 → 标签栏 → 正文
    //
    // 侧边栏在**左边一列**、标签栏在**顶部一行**，两者在客户区左上角那一个
    // 矩形里不重叠（标签栏从 `left_edge` 起画），所以顺序其实不影响谁赢。
    // 把它写在最前面是为了让「点在树上」这一条判断放在唯一一处 —— 若放在
    // 标签栏之后，将来有人给标签栏加宽就会先命中标签。
    //
    // 拖动（`drag == true`）时**不**处理：与标签栏同一条理由（拖选正文时
    // 鼠标可能经过侧边栏，那时展开一个目录会让正在拖的选区凭空消失）。
    let tree_layout = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| s.tree_last_layout.clone())
            .unwrap_or_default()
    });
    match crate::filetree::hit_test(&tree_layout, x, y) {
        crate::filetree::TreeHit::Row(i) => {
            // **E18**：双击只算一次。`WM_LBUTTONDOWN` 会对第一击和第二击各发一次；
            // 两次都 toggle 会让目录「展开又立刻收起」，净效果等于没反应。
            if !drag && tree_click_should_toggle(clicks) {
                tree_click(hwnd, run, i);
            }
            return;
        }
        // 面板里的空白 / 标题条：吞掉（与标签栏的 `Gap` 同一条理由）。
        crate::filetree::TreeHit::Gap => return,
        crate::filetree::TreeHit::None => {}
    }
    // **批次 1.2**：标签栏优先。几何取自 `AppState::tabs_last_layout` —— 那是
    // **上一帧真的画出去**的那份（见该字段的文档：用户点的是他眼睛看到的标签）。
    //
    // 拖动时**不**接受标签命中：拖选的语义是「在正文里扩选」，而用户在拖动
    // 过程中经过标签栏那一条是很常见的（往上拖到窗口边）。那时切文档会让他
    // 正在拖的那个选区凭空消失。单击（`drag == false`）才是「我要点这个标签」。
    let tabs_layout = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| s.tabs_last_layout.clone())
            .unwrap_or_default()
    });
    match crate::tabbar::hit_test(&tabs_layout, x, y) {
        crate::tabbar::Hit::Tab(i) => {
            if !drag {
                activate_document(hwnd, run, i);
            }
            return;
        }
        crate::tabbar::Hit::Close(i) => {
            if !drag {
                request_close_tab_at(hwnd, run, i);
            }
            return;
        }
        crate::tabbar::Hit::Gap => return,
        crate::tabbar::Hit::None => {}
    }
    // **批次 1.1**：鼠标定位同样只认当前文档。
    //
    // **批次 4.2**：平面要在借出 `doc` / `ed` **之前**取好（它读 `run.outline`，
    // 而借出之后 `run` 不再可用）。
    let click_plane = outline_plane(run);
    // **阶段四 1.1c**：没有折叠时，正文命中走视觉行映射（`hit_test_in`）；
    // 软换行开着时一条缓冲行占多行，旧 `Grid::line_at_y`（`top + k`）会落到
    // 错误的缓冲行上。**阶段五批次 3**：折叠 + 软换行时走合成可见段表
    // （`hit_current`），屏幕第 k 行先对应到「第几个可见段」，不再假设一行一段。
    let (vp_top, vp_rows, vp_page_rows, vp_columns) = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| {
                (
                    s.viewport.top_line,
                    s.viewport.rows.clone(),
                    s.viewport.page_rows.max(1),
                    s.viewport.columns,
                )
            })
            .unwrap_or_default()
    });
    // 列选择锚点必须在借出 `documents` **之前**读（后面 `run` 被独占借用）。
    let mut new_block_anchor = run.block_anchor;
    // 折叠可见行表 + 当前折行列宽：同样是「借出 doc 之前」取好的只读快照。
    let fold_targets = page_targets_now(
        run,
        &crate::caret::Grid {
            top_line: vp_top,
            page_rows: vp_page_rows,
            columns: vp_columns,
        },
    );
    let wrap_now = run
        .documents
        .active()
        .and_then(|b| b.opened.view.wrap_columns());
    let Some(buf) = run.documents.active_mut() else {
        return;
    };
    let Some(ed) = buf.editing.as_mut() else {
        return;
    };
    let Some(doc) = buf.opened.doc.as_mut() else {
        return;
    };
    let grid = current_grid(hwnd);
    // 正文的内边距：`view::draw_frame` 把字画在 `(gutter_w + TEXT_LEFT_PAD,
    // TEXT_TOP_PAD + 行号×行高)` 上。这里用**同一组常量**算，不另估 ——
    // 否则点到的位置会比看到的偏几个像素（而像素偏差在中文上会差一整个字）。
    let scale = projectdocs_platform::dpi_scale(hwnd);
    let (char_w, row_h, gutter_w) = metrics(hwnd);
    // **批次 2.1**：正文整体右移了侧边栏的宽度（`view::Frame::left_edge`）。
    // 侧边栏关着时它是 0，与 2.1 之前逐字节相同。
    let tree_w = tree_layout.right_edge().max(0);
    let x_offset = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| s.x_offset)
            .unwrap_or(0)
    });
    let lx = x - tree_w - gutter_w - view::scaled_text_left_pad(scale)
        + x_offset as i32 * char_w;
    // **批次 1.2**：正文整体下移了标签栏的高度（见 `view::draw_frame` 的
    // `text_top`）。所以从 y 里减掉的不只是内边距，还要减标签栏。
    //
    // 走到这一行时标签栏一定**没有**命中（上面三条 `Hit` 已经分流），但
    // 标签栏可能**画着**（点在标签栏右侧空带之外、或者点在下方的正文里）。
    // 于是这里取的是「这一帧画了多高的标签栏」，而不是「有没有标签栏」。
    let tab_h = tabs_layout
        .bar
        .map(|b| (b.bottom - b.top).max(0))
        .unwrap_or(0);
    // **B01**：modern 的正文起点是 `body.top`（标题行 + 菜单栏 + 工具栏），
    // 而 `tab_h` 只是标题行；只减 tab_h 会让点击整体上移 54 逻辑像素（2–3 行）。
    // classic 没有 chrome，仍按标签栏算 —— 与 `draw_frame` 的 `text_top` 同源。
    let chrome_top = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| s.chrome.body.top.max(0))
            .unwrap_or(0)
    });
    let body_top = if run.chrome == crate::chrome_mode::ChromeMode::Modern {
        chrome_top
    } else {
        tab_h
    };
    let ly = y - view::scaled_text_top_pad(scale) - body_top;

    let granularity = granularity_for_clicks(clicks);
    // **批次 4.2（坐标系表第 3 条）**：屏幕像素 → **显示行** → 缓冲行。
    //
    // # 为什么把 `ly` 换成「一行之内的偏移」
    //
    // `caret::hit_test` 的世界里「第 k 行 = `top + k`」。折叠世界里第 k 个屏幕行
    // 可能是缓冲行 500 —— 而 `hit_test` 不知道折叠。最省事且**只有一处换算**的做法：
    //
    //   ① 用 `plane` 把「屏幕第 k 行」翻成缓冲行 `b`；
    //   ② 让这次 `hit_test` 的网格**以 `b` 为顶、只含一行**（`page_rows = 1`），
    //      `ly` 传 0。
    //
    // 于是 `hit_test` 的 `line_at_y` 只会落到 `b` —— 它仍然走「`top + k`」那条
    // 原代码，而 `k` 恒为 0。没有折叠时 `plane` 是 `None`，`ly` 与网格原样。
    //
    // # 为什么不用 `page_rows = 1` 的网格做别的事
    //
    // 它只服务这一次命中（`hit_test` 只问 `line_at_y` 与 `column_at_x`，
    // 后者看的是 `columns`，不是 `page_rows`）。
    let fold_grid = click_plane.as_ref().map(|p| {
        let k = (ly.max(0) / row_h.max(1)) as usize;
        crate::caret::Grid {
            top_line: p.line_at(k),
            page_rows: 1,
            columns: grid.columns,
        }
    });
    let hit = hit_current(
        doc,
        fold_grid.as_ref(),
        fold_targets.as_deref(),
        wrap_now,
        &vp_rows,
        lx,
        ly,
        char_w,
        row_h,
        vp_page_rows,
        granularity,
    );
    let Some(hit) = hit else {
        return;
    };
    if alt {
        // **FR-2.3**：`Alt+拖动` = 列选择。锚点是**按下那一刻**的（缓冲行, 屏幕列），
        // 拖动只改另一头；`Alt+单击` 得到一个零宽块（每行一个光标的那一列）。
        let Some(pure) = hit_current(
            doc,
            fold_grid.as_ref(),
            fold_targets.as_deref(),
            wrap_now,
            &vp_rows,
            lx,
            ly,
            char_w,
            row_h,
            vp_page_rows,
            crate::caret::Granularity::Char,
        ) else {
            return;
        };
        let Some((line, col)) =
            line_col_of(&mut crate::editor::DocSource::new(doc), pure.head)
        else {
            return;
        };
        let anchor = if drag {
            new_block_anchor.unwrap_or((line, col))
        } else {
            (line, col)
        };
        ed.editor.set_block_selection(doc, anchor.0, anchor.1, line, col);
        new_block_anchor = Some(anchor);
    } else if ctrl && !drag {
        // **FR-2.3**：`Ctrl+单击` 加一个光标（不清掉已有的）。
        ed.editor.add_caret_as_primary(hit);
        new_block_anchor = None;
    } else if drag {
        // 拖动：保持 `anchor`，只动 `head`（这是「拖出一个选区」的定义）。
        //
        // **D08**：粒度取本次点击次数（双击后拖=按词、三击后拖=按行）；
        // 普通拖仍是字符粒度。
        let drag_granularity = with_cell(|c| {
            c.state
                .as_ref()
                .map(|s| s.drag_granularity)
                .unwrap_or(crate::caret::Granularity::Char)
        });
        let Some(pure) = hit_current(
            doc,
            fold_grid.as_ref(),
            fold_targets.as_deref(),
            wrap_now,
            &vp_rows,
            lx,
            ly,
            char_w,
            row_h,
            vp_page_rows,
            drag_granularity,
        ) else {
            return;
        };
        ed.editor.caret.head = pure.head;
        ed.editor.caret.goal = None;
    } else if shift {
        // **D08**：Shift+单击从当前 anchor 扩选到点击处；清掉多光标，
        // 与「单击 = 一处主光标」的既有语义一致。
        let anchor = ed.editor.caret.anchor;
        ed.editor.clear_extra_cursors();
        new_block_anchor = None;
        ed.editor.caret = crate::caret::Caret {
            anchor,
            head: hit.head,
            goal: None,
        };
    } else {
        // 普通单击：清掉多光标（与所有编辑器一致），把主光标放到点击处。
        ed.editor.clear_extra_cursors();
        new_block_anchor = None;
        ed.editor.caret = hit;
    }
    // **B11**：鼠标点击是一次「离开当前输入位置」的动作，必须断开撤销批次。
    // 否则「打字 → 点击 → 打字 → Ctrl+Z」会把两段字一起撤掉。
    if !drag {
        doc.break_undo_batch();
    }
    run.block_anchor = new_block_anchor;
    let _ = vp_columns;
    // **修复（拖选闪烁 / 选不满）**：拖动走**异步**重绘。
    //
    // 同步重绘（`refollow`）意味着「每条 `WM_MOUSEMOVE` 都把整屏刷成背景色再逐行画字」
    // —— 一秒上千次，用户看到的是闪；而且主线程被占满之后鼠标事件积压，
    // 选区追不上鼠标，看起来就是「选不满」。
    //
    // 单击/双击/三击/加光标仍然同步（它们是一次性动作，要立刻看到反馈）。
    refollow_with(hwnd, run, 0, !drag);
}

/// `(offset → 缓冲行, 屏幕列)`。列选择用它把鼠标命中的字节位置换成矩阵坐标。
fn line_col_of(
    src: &mut crate::editor::DocSource<'_>,
    offset: u64,
) -> Option<(u64, u32)> {
    let line = src.line_of(offset)?;
    let row = src.row_at(line);
    let start = row.start?;
    let rel = offset.saturating_sub(start).min(row.text_len() as u64) as u32;
    Some((line, row.column_of_rel(rel)))
}

/// **阶段五批次 4**：在一个合成可见段表里找 `(line, rel)` 落在哪一行。
///
/// 边界规则与 `visual::Map::row_of` 一致：段尾属于下一段；落在行尾（`rel ==
/// text_len`）时取该行最后一段。
fn composed_row(
    rows: &[crate::caret::VisualRow],
    line: u64,
    rel: u32,
) -> Option<usize> {
    rows.iter()
        .position(|r| r.line == line && rel >= r.seg_start && rel < r.seg_end)
        .or_else(|| rows.iter().rposition(|r| r.line == line))
}

/// **阶段五批次 4**：`refollow` 在合成表上的落点。
///
/// - 光标行在屏幕内 → 保持当前 `(top, top_seg)`；
/// - 超出底部 → 把光标所在段滚到**最后一行**（与旧 `row + 1 - page_rows` 一致）；
/// - 找不到（光标在表外）→ `None`，调用方退回按缓冲行滚。
fn composed_follow_target(
    rows: &[crate::caret::VisualRow],
    line: u64,
    rel: u32,
    page_rows: usize,
    top: u64,
    top_seg: u32,
) -> Option<(u64, u32)> {
    let row = composed_row(rows, line, rel)?;
    if row < page_rows {
        return Some((top, top_seg));
    }
    let target = (row + 1 - page_rows).min(rows.len().saturating_sub(1));
    let r = &rows[target];
    Some((r.line, r.seg_index))
}

/// **阶段五批次 3**：鼠标命中在「折叠 + 软换行」下的唯一分派点。
///
/// 三条路径互斥：
/// - 折叠 + 软换行 → `hit_folded_wrap`（合成可见段表）；
/// - 只有折叠 → 旧的 `plane + 单行网格`；
/// - 只有软换行 / 都没有 → `hit_test_in`（视口视觉行）。
fn hit_current(
    doc: &mut Document,
    fold_grid: Option<&crate::caret::Grid>,
    fold_targets: Option<&[u64]>,
    wrap: Option<u32>,
    vp_rows: &[projectdocs_text::RenderedRow],
    lx: i32,
    ly: i32,
    char_w: i32,
    row_h: i32,
    page_rows: usize,
    granularity: crate::caret::Granularity,
) -> Option<crate::caret::Caret> {
    if let (Some(targets), Some(wrap)) = (fold_targets, wrap) {
        return hit_folded_wrap(
            doc, targets, wrap, page_rows, lx, ly, char_w, row_h, granularity,
        );
    }
    Some(match fold_grid {
        Some(g) => crate::caret::hit_test(
            &mut crate::editor::DocSource::new(doc),
            g,
            lx,
            0,
            char_w,
            row_h,
            granularity,
        ),
        None => crate::caret::hit_test_in(
            &mut crate::editor::DocSource::new(doc),
            vp_rows,
            lx,
            ly,
            char_w,
            row_h,
            granularity,
            page_rows,
        ),
    })
}

/// 折叠 + 软换行：屏幕行 → 可见段 → 字节。
///
/// # 为什么不能复用 `hit_test`
///
/// `hit_test` 的世界是「屏幕第 k 行 = 网格第 k 行」，而这里一行可能折成 N 段、
/// 中间还跳过了折叠块。合成表 `compose_visible_rows` 已经把这些都算好；本函数
/// 只做三件事：取第 k 段、把段内列换成字节、按粒度扩成选区。
fn hit_folded_wrap(
    doc: &mut Document,
    targets: &[u64],
    wrap: u32,
    page_rows: usize,
    lx: i32,
    ly: i32,
    char_w: i32,
    row_h: i32,
    granularity: crate::caret::Granularity,
) -> Option<crate::caret::Caret> {
    use crate::caret::{Caret, Granularity};
    let mut src = crate::editor::DocSource::new(doc);
    let rows = crate::visual::compose_visible_rows(targets, wrap, &mut src);
    if rows.is_empty() {
        return None;
    }
    let k = (ly.max(0) / row_h.max(1)) as usize;
    let k = k
        .min(page_rows.max(1).saturating_sub(1))
        .min(rows.len() - 1);
    let vr = &rows[k];
    let row = src.row_at(vr.line);
    let start = row.start?;
    let col = (lx.max(0) / char_w.max(1)) as u32;
    let rel = row.offset_in(vr.seg_start, vr.seg_end, col);
    let abs = start + u64::from(rel);
    match granularity {
        Granularity::Char => Some(Caret::at(abs)),
        Granularity::Word => {
            let (a, b) = crate::caret::word_or_space_span_at(&mut src, abs)
                .unwrap_or((abs, abs));
            Some(Caret {
                anchor: a,
                head: b,
                goal: None,
            })
        }
        Granularity::Line => Some(Caret {
            anchor: start,
            head: row.end_after_eol(),
            goal: None,
        }),
    }
}

/// **阶段四 1.1d**：`Alt+Z` —— 开关当前文档的软换行。
///
/// 关掉时**不恢复**任何横向滚动位置（本项目没有横向滚动），只是回到
/// 1.1 之前的「每行截断」。开关本身记进会话偏好：新建 / 新打开的文件跟随。
fn toggle_wrap(hwnd: HWND, run: &mut WindowRun) {
    let columns = columns_for_window(hwnd).max(1);
    let now_on = {
        let Some(buf) = run.documents.active_mut() else {
            return;
        };
        if buf.opened.doc.is_none() {
            return;
        }
        let on = buf.opened.view.wrap_columns().is_none();
        buf.opened.view.set_wrap(if on { Some(columns) } else { None });
        // 顶段号只在「换行开着」时有意义；关掉/打开都从行首开始。
        buf.opened.view.set_top_segment(0);
        // `goal` 的语义随换行切换（视觉列 vs 逻辑列）—— 丢掉旧的，下一次
        // 上下移动重新取。
        if let Some(ed) = buf.editing.as_mut() {
            ed.editor.caret.goal = None;
        }
        on
    };
    set_wrap_pref(if now_on {
        WrapPref::Auto
    } else {
        WrapPref::Off
    });
    set_notice(if now_on {
        "自动换行：开（Alt+Z 关闭）"
    } else {
        "自动换行：关"
    });
    // 重排 + 光标 / 选区 / 颜色 / 状态栏全部走已有的唯一刷新路径。
    refollow(hwnd, run, 0);
    repaint_status_bar(hwnd);
}

/// 重排一屏、跟随视口、更新状态栏、失效重绘。
///
/// # 为什么「重排一屏」与「跟随视口」在同一个函数里
///
/// 编辑之后**顺序不能反**：先滚动再重排，`locate_view` 会按旧 `top_line` 排版；
/// 先重排再滚动，屏幕上是新内容但视口位置是旧的。真正需要的顺序是
/// 「算出新 `top_line` → 按它重排 → 重绘」。把这三件事写在一处，就不可能出现
/// 某条路径（比如鼠标）漏掉其中一步。
fn refollow(hwnd: HWND, run: &mut WindowRun, edit_us: u64) {
    refollow_with(hwnd, run, edit_us, true);
    // **P3**：每次编辑 / 滚动之后重置自动保存的去抖间隔（`after_delay` 模式）。
    arm_autosave(hwnd, run);
}

/// [`refollow`] 的完整版：`sync == false` 时只标脏、**不**同步重绘。
///
/// # 谁用 `false`（一条真 bug 的修复）
///
/// **鼠标拖动**（`apply_click` 的 `drag` 分支）。`WM_MOUSEMOVE` 每秒可以来上千条，
/// 而每一条都要「重排一屏 + 同步全屏重绘」：
///
/// - 同步重绘 = `WM_PAINT` 里先 `FillRect` 成背景色，再逐行画字。一秒上千次
///   「刷背景 → 画字」就是用户看到的**整片正文在闪**；
/// - 主线程被这些必被丢弃的中间帧占满 → 鼠标事件的积压 → 选区**追不上**鼠标。
///
/// 拖动与滚动的区别在于：滚动要「这一帧画完才算一帧」（`scroll` 基准量的是它），
/// 而拖动量的是**流畅度**。所以拖动走标脏、让系统合并 `WM_PAINT`。
///
/// 其余所有调用点（打字、撤销、粘贴、跳转、搜索跳转、`Ctrl+Z` …）仍然传 `true`
/// —— 它们都是**单次**动作，同步重绘让「画面立刻更新」，而且不会连成一片。
fn refollow_with(hwnd: HWND, run: &mut WindowRun, edit_us: u64, sync: bool) {
    // **P5**：标题栏的 `*` 跟着脏标记走。放在这里而不是每条编辑路径上：
    // 所有改文档的动作（打字、删除、撤销、剪切、粘贴）都会走到 `refollow`，
    // 所以这是**唯一**不会漏的地方（与「坐标换算只有一条链」同一套纪律）。
    //
    // **批次 1.2**：标签栏上的 `●` 是同一件事的第二处显示，所以它在同一个位置
    // 刷新 —— 见本函数末尾（那里已经拿到了「这次编辑之后文档脏不脏」）。
    refresh_title(hwnd, run);
    let (w, h) = client_size(hwnd);
    let scale = projectdocs_platform::dpi_scale(hwnd);
    // **锁外**取一次度量（`gutter` 后面两处 `caret_pixel` 要用；它们在那段
    // `with_cell` 闭包内部，**不能**再自己取 `CELL` —— 见 `metrics_for` 的文档）。
    let (char_w, row_h, gutter_w) = metrics(hwnd);
    // **阶段六批次 1**：正文可用高度由 `body_height_for` 给（扣 chrome 三行）——
    // 与 `draw_frame` 用的**同一份** `chrome::layout`。
    let body_h = body_height_for(w, h, scale);
    let page_rows = crate::scroll::rows_for_height(body_h, row_h);
    // **修复（选区偏移）**：列数的唯一来源，与绘制侧同一个 `text_x`。
    let columns = body_columns(hwnd, w);

    // **批次 1.1**：`(doc, editing, view)` 三样都从**同一个缓冲**借出来。
    // 这一点在单文档时与旧代码等价，在多文档时是「互不干扰」的关键：
    // 重排用的是当前文档自己的 `view`，不会把上一个文件的已排版行写进去。
    //
    // **批次 4.2**：先算出「光标在第几行」，再做「展开藏它的块」——
    // 两步都必须在借出 `doc` / `ed` **之前**完成（`reveal` 要 `&mut run`，
    // 而借出之后 `run` 不再可用）。真实语义见下面 `reveal_for_caret` 的文档。
    let caret_line = run
        .documents
        .active_mut()
        .and_then(|b| match (b.opened.doc.as_mut(), b.editing.as_mut()) {
            (Some(doc), Some(ed)) => ed.editor.caret_line(doc),
            _ => None,
        });
    // **批次 4.2（坐标系表第 6 条）**：光标落在被折叠的块里 → **先展开**。
    //
    // # 为什么这里展开、而 `ToLine` 不展开
    //
    // `refollow` 的前提是「我已经在这一行了」（刚打完字 / 刚用方向键走到），
    // 而隐藏一个光标所在的行是自相矛盾的状态：光标画不出来、打字没有反馈。
    // `ToLine` 是「跳到那一行看看」，一次跳转不该悄悄改变折叠形状 —— 两条的
    // 完整论证在 `crate::fold` 的模块文档（「为什么第 4 与第 6 条相反」）。
    if reveal_for_caret(run, caret_line) {
        sync_folds(run);
    }
    // **阶段五批次 4**：折叠 + 软换行的跟随要读同一张合成表。这两份快照必须在
    // 借出 `doc` 之前取好（`page_targets_now` 读 `run.outline`，`wrap` 读视图）。
    let (top_before, top_seg_before, mut rows_before_view) = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| {
                (
                    s.viewport.top_line,
                    s.viewport.top_seg,
                    s.viewport.rows.clone(),
                )
            })
            .unwrap_or_default()
    });
    let fold_targets = page_targets_now(
        run,
        &crate::caret::Grid {
            top_line: top_before,
            page_rows,
            columns,
        },
    );
    let wrap_before = run
        .documents
        .active()
        .and_then(|b| b.opened.view.wrap_columns());
    let Some(buf) = run.documents.active_mut() else {
        return;
    };
    let opened = &mut buf.opened;
    let (Some(doc), Some(ed)) = (opened.doc.as_mut(), buf.editing.as_mut()) else {
        return;
    };
    // ① 光标在第几行（上面已经算过一次；这里取同一份事实，不重算）。
    // ② 视口跟随：光标离开视口时把目标行滚到边缘。
    // **1.1c**：先按视觉行判断光标是否可见。旧 `Grid::scroll_for` 只知道
    // 「行」，不知道一行折成几段 —— 光标在续行、或续行超出屏幕时它会说「可见」。
    let caret = ed.editor.caret;
    // **文件尾虚拟空行**：光标在文件尾且文件以 EOL 结尾时，行号就是
    // `caret_line`（来自光标，不扫全文）。先补进当前行表，可见性判断才找得到它。
    let tail_line = if caret.head == doc.len() && crate::editor::document_ends_with_eol(doc) {
        caret_line
    } else {
        None
    };
    if let Some(tail) = tail_line {
        crate::scroll::ensure_editing_tail(&mut rows_before_view, doc.len(), tail);
    }
    let caret_rel = caret_line.and_then(|line| {
        let mut src = crate::editor::DocSource::with_tail(doc, tail_line);
        src.row_at(line)
            .start
            .map(|s| caret.head.saturating_sub(s) as u32)
    });
    let visual = crate::visual::Map::new(&rows_before_view);
    let (new_top, new_top_seg) = match (caret_line, caret_rel) {
        (Some(line), Some(rel)) => {
            if let (Some(targets), Some(wrap)) = (&fold_targets, wrap_before) {
                // **阶段五批次 4**：合成表的可见性判断。表只包含折叠可见行，
                // 与光标上下移动用的是同一张表。
                let rows = crate::visual::compose_visible_rows(
                    targets,
                    wrap,
                    &mut crate::editor::DocSource::new(doc),
                );
                match composed_follow_target(
                    &rows,
                    line,
                    rel,
                    page_rows,
                    top_before,
                    top_seg_before,
                ) {
                    Some(pos) => pos,
                    None => {
                        let grid = crate::caret::Grid {
                            top_line: top_before,
                            page_rows,
                            columns,
                        };
                        (grid.scroll_for(line).unwrap_or(top_before), 0)
                    }
                }
            } else {
                match visual.row_of(line, rel) {
                    // 可视区里：只滚动到「刚好露出」。
                    Some(row) if row >= page_rows => {
                        let target = row + 1 - page_rows;
                        match visual.at(target) {
                            Some(r) => (r.line_no, r.seg_index),
                            None => (line, visual.at(row).map(|r| r.seg_index).unwrap_or(0)),
                        }
                    }
                    Some(_) => (top_before, top_seg_before),
                    // 不在当前行表里（光标跑到视口外）：退回按行滚，顶段归零。
                    None => {
                        let grid = crate::caret::Grid {
                            top_line: top_before,
                            page_rows,
                            columns,
                        };
                        (grid.scroll_for(line).unwrap_or(top_before), 0)
                    }
                }
            }
        }
        _ => (top_before, top_seg_before),
    };

    // ③ 按新的 `(top_line, top_seg)` 重排一屏（≤ 128 KiB 读取）。
    //
    // # 这里修掉了一个既有 bug
    //
    // 旧实现把 `top_line`（**行号**）当成 `load_window` 的 `offset`（**字节偏移**）传：
    // `rebuild_viewport` 里写的是 `view.load_window(doc, top_line, 0, …)`。只有
    // `top_line == 0` 时两者碰巧相同 —— 滚动到第 5 行再打字，重排会从字节 5 开始、
    // 还把行号标成 0。下面的 `top_offset` 才是真正的字节偏移（优先查索引，
    // 查不到才退到 `offset_of_line`）。
    let top_offset = match &mut opened.index {
        IndexState::Ready(idx) => idx
            .locate_line_cached(new_top, doc, None)
            .map(|p| p.byte_offset),
        _ => None,
    }
    .unwrap_or_else(|| {
        if tail_line == Some(new_top) {
            doc.len()
        } else {
            doc.offset_of_line(new_top).unwrap_or(0)
        }
    });
    let wrap_now = opened.view.wrap_columns();
    let t0 = std::time::Instant::now();
    let rebuilt = rebuild_viewport(
        doc,
        &mut opened.view,
        new_top,
        top_offset,
        new_top_seg,
        page_rows,
        columns,
        tail_line,
    );
    ed.last_reflow_us = t0.elapsed().as_micros() as u64;

    // ④ 把重排结果与光标位置写进全局状态（`WM_PAINT` 只读它）。
    let sel = caret.selection();
    // **FR-2.3**：多光标的绘制数据一次算全 —— 选区矩形（所有光标）与额外光标矩形。
    let all_carets = ed.editor.all_carets();
    // `selection_len` 与 `selection()` 的差是「字节数 vs 区间」，状态栏报的是字符数
    // （按 `count_chars` 从区间里数），所以这里只用它做一次一致性断言。
    debug_assert_eq!(caret.selection_len(), sel.map(|(a, b)| b - a).unwrap_or(0));
    let dirty = DirtyRegion::body_and_status();
    // **崩溃报告的状态快照**：`doc.len()` 必须在下面那次 `with_cell` 之前取 ——
    // 闭包之后再碰 `doc` 会让它的借用与 `update_status_position(hwnd, run)` 冲突。
    let doc_len = doc.len();
    with_cell(|c| {
        let Some(s) = c.state.as_mut() else {
            return;
        };
        if let Some(rows) = rebuilt {
            s.viewport.top_line = rows.first().map(|r| r.line_no).unwrap_or(new_top);
            s.viewport.top_seg = rows.first().map(|r| r.seg_index).unwrap_or(new_top_seg);
            s.viewport.rows = rows;
            s.viewport.exact = true;
            s.viewport.page_rows = page_rows;
            s.viewport.columns = columns;
            s.viewport.wrap = wrap_now;
        }
        // 光标在视口里的位置（`caret_rect` 是唯一的换算点）。
        s.caret_px = caret_pixel(
            hwnd,
            doc,
            &s.viewport,
            caret.head,
            tail_line,
            char_w,
            row_h,
            gutter_w,
            s.x_offset,
        );
        // **FR-2.3**：所有光标的选区矩形 + 额外光标矩形。
        let mut selection_rows = Vec::new();
        for c in &all_carets {
            if let Some((a, b)) = c.selection() {
                selection_rows.extend(crate::caret::selection_rows_in(
                    &mut crate::editor::DocSource::new(doc),
                    &s.viewport.rows,
                    a,
                    b,
                    s.viewport.page_rows,
                    s.viewport.columns,
                ));
            }
        }
        s.selection_rows = selection_rows;
        s.extra_caret_px.clear();
        for c in all_carets.iter().skip(1) {
            if let Some(px) = caret_pixel(
                hwnd,
                doc,
                &s.viewport,
                c.head,
                tail_line,
                char_w,
                row_h,
                gutter_w,
                s.x_offset,
            ) {
                s.extra_caret_px.push(px);
            }
        }
        s.pending = dirty;
        // 状态栏的位置段：`行 N, 列 M`（1 基），有选区时加 `· 选中 K 字`。
        s.status = s
            .status_parts
            .render_with_position(s.total_segment.as_deref(), s.position_text.as_deref(), s.theme);
    });
    // **崩溃报告的状态快照 + 最后动作**：一次编辑/一次重排之后的事实。
    // `caret_visible` 正是这次修复的两个症状的判据（空文档 / 删空之后它必须是 true）。
    let (rows_len, top_line, caret_visible) = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| (s.viewport.rows.len() as u64, s.viewport.top_line, s.caret_px.is_some()))
            .unwrap_or_default()
    });
    crate::crash::set_state(doc_len, caret.head, rows_len, top_line, caret_visible);
    crate::crash::breadcrumb3("refollow", caret.head, doc_len, rows_len);
    update_status_position(hwnd, run);
    // **P7**：第 1 层（可见区）的命中数 —— 视口变了（滚动/编辑/跳转都要走
    // 这条路径），所以这里重算一次。搜索条没开时它是 no-op。
    update_search_visible(run);
    // **P8**：视口换了 → 颜色必须跟着换（见 `refresh_highlight` 的文档）。
    refresh_highlight(hwnd, run);
    // **批次 1.2**：脏标记可能刚变（打字让它脏、撤销回到保存点让它干净）。
    //
    // 为什么放在 `invalidate` 之前：与 `refresh_highlight` 同一个理由 ——
    // `invalidate` 会同步走一遍 `WM_PAINT`，而 `paint` 读的是 `AppState::tabs`。
    // 顺序反了会画出一帧「文档已经脏了但标签上还没有 `●`」。
    //
    // 为什么**每一帧编辑**都要重算（而不是只在脏标记真的翻转时）：
    // `refresh_tabs` 的成本是「N 个文件名 → UTF-16」+ 一次纯几何计算，N 通常
    // ≤ 5。`keystroke` 基准守的是「单键 ≤ 16 ms」，而这一段实测在 µs 量级。
    // 用一个「脏标记变了没有」的缓存来省它，换来的是一个必须与 `Document`
    // 保持同步的额外状态 —— 那种状态正是最难查的 bug 的温床。
    refresh_tabs(run);
    let _ = edit_us;
    if sync {
        invalidate(hwnd, dirty);
    } else {
        // **拖动路径**：只标脏。`WM_PAINT` 由系统合并 —— 连续拖动只真的画一帧，
        // 而不是每条 `WM_MOUSEMOVE` 都刷一次背景。
        invalidate_later(hwnd, dirty);
    }
}

// ── P5：保存 ──────────────────────────────────────────────────────────────
//
// # 一条路径，四步
//
// ```text
// ① Ctrl+S        → start_save：提交未提交事务 → 起后台保存线程 → 状态栏「保存中」
// ② 每轮消息间隙   → poll_save：把进度写进状态栏（并只重画状态栏那一条）
// ③ 完成           → poll_save：成功则收口文档（adopt_saved_file）+ 去标题栏 `*`，
//                    失败则把原因写进状态栏、文档保持 dirty
// ④ Esc           → cancel_save：置取消标志（保存线程在下一次块边界停手）
// ```
//
// # 为什么保存走后台线程（取舍写在这里，实现见 `save_worker`）
//
// 全量重写 1 GiB 要 0.5–2 秒。在消息循环里同步做它，窗口会连续几百毫秒不处理
// `WM_PAINT` —— 用户看到的是「窗口无响应」。三个方案与取舍见
// `crate::save_worker` 的模块文档；结论是**后台线程 + 共享进度状态**：
// 主线程照常跑消息循环（进度条在动、Esc 能收到），保存线程只碰一份不可变快照。

/// **E16**：按用户选的格式同步转码保存。
///
/// 现有 `save_convert::export_converted` 是流式的（峰值内存与文件大小无关），
/// 但接口需要 `&mut Document`，所以这里在**按键路径**上同步调用；上限默认
/// 1 GiB（`PDC_CONVERT_LIMIT_MB` 可调）。转换成功后把文档接管到新文件内容。
fn save_converted(hwnd: HWND, run: &mut WindowRun, fmt: crate::save_format::SaveFormat) -> bool {
    let Some(buf) = run.documents.active() else {
        return false;
    };
    let path = buf.path().to_path_buf();
    let source = buf
        .opened
        .conformance
        .as_ref()
        .map(|c| crate::save_convert::SourceFormat {
            encoding: c.encoding,
            eol: c.eol,
        })
        .unwrap_or(crate::save_convert::SourceFormat {
            encoding: projectdocs_text::Encoding::Utf8,
            eol: projectdocs_text::eol::Eol::Lf,
        });
    let Some(target) = fmt.target(source.encoding) else {
        set_save_status(Some("保存格式只支持 Unicode 编码（UTF-8 / UTF-16）".into()));
        update_status_position(hwnd, run);
        invalidate(hwnd, DirtyRegion::status_only());
        return false;
    };
    let limit = crate::save_format::limit_mb();
    let len = buf.len();
    if len > limit.saturating_mul(1024 * 1024) {
        set_save_status(Some(format!(
            "文件 {:.1} MiB 超过转换上限 {limit} MiB（可在设置里调整）",
            len as f64 / (1024.0 * 1024.0)
        )));
        update_status_position(hwnd, run);
        invalidate(hwnd, DirtyRegion::status_only());
        return false;
    }
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.convert = Some(ConvertUi { percent: 0, paused: false });
        }
    });
    let mut space_prev = key_down(VK_SPACE);
    let mut lb_prev = key_down(VK_LBUTTON);
    let cancel_cb = cancel.clone();
    let mut progress = |done: u64, total: u64| {
        let pct = if total == 0 { 100 } else { (done * 100 / total).min(100) as u32 };
        let mut paused = with_cell(|c| {
            c.state.as_mut().and_then(|s| s.convert.as_mut()).map(|u| {
                u.percent = pct;
                u.paused
            }).unwrap_or(false)
        });
        let space = key_down(VK_SPACE);
        if space && !space_prev {
            paused = with_cell(|c| {
                c.state.as_mut().and_then(|s| s.convert.as_mut()).map(|u| {
                    u.paused = !u.paused;
                    u.paused
                }).unwrap_or(false)
            });
        }
        space_prev = space;
        match convert_mouse_action(hwnd, &mut lb_prev) {
            Some(true) => {
                paused = with_cell(|c| {
                    c.state.as_mut().and_then(|s| s.convert.as_mut()).map(|u| {
                        u.paused = !u.paused;
                        u.paused
                    }).unwrap_or(false)
                });
            }
            Some(false) => cancel_cb.store(true, std::sync::atomic::Ordering::Relaxed),
            None => {}
        }
        if key_down(VK_ESCAPE) {
            cancel_cb.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        invalidate(hwnd, DirtyRegion::body_only());
        projectdocs_platform::repaint_now(hwnd);
        while paused && !cancel_cb.load(std::sync::atomic::Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(15));
            let space = key_down(VK_SPACE);
            if space && !space_prev {
                paused = with_cell(|c| {
                    c.state.as_mut().and_then(|s| s.convert.as_mut()).map(|u| {
                        u.paused = !u.paused;
                        u.paused
                    }).unwrap_or(false)
                });
            }
            space_prev = space;
            match convert_mouse_action(hwnd, &mut lb_prev) {
                Some(true) => {
                    paused = with_cell(|c| {
                        c.state.as_mut().and_then(|s| s.convert.as_mut()).map(|u| {
                            u.paused = !u.paused;
                            u.paused
                        }).unwrap_or(false)
                    });
                }
                Some(false) => cancel_cb.store(true, std::sync::atomic::Ordering::Relaxed),
                None => {}
            }
            if key_down(VK_ESCAPE) {
                cancel_cb.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            invalidate(hwnd, DirtyRegion::body_only());
            projectdocs_platform::repaint_now(hwnd);
        }
    };
    let report = {
        let Some(buf) = run.documents.active_mut() else {
            return false;
        };
        let Some(doc) = buf.opened.doc.as_mut() else {
            return false;
        };
        doc.end_edit();
        let out = crate::save_convert::export_converted(
            doc,
            &path,
            source,
            target,
            cancel.as_ref(),
            &mut progress,
        );
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.convert = None;
            }
        });
        invalidate(hwnd, DirtyRegion::body_only());
        projectdocs_platform::repaint_now(hwnd);
        match out {
            Ok(r) => r,
            Err(e) => {
                set_save_status(Some(crate::save_worker::failed_text(&e)));
                update_status_position(hwnd, run);
                invalidate(hwnd, DirtyRegion::status_only());
                return false;
            }
        }
    };
    let eol = fmt.eol;
    if let Some(buf) = run.documents.active_mut() {
        if let Some(doc) = buf.opened.doc.as_mut() {
            doc.adopt_saved_file(None);
        }
        if let Some(c) = buf.opened.conformance.as_mut() {
            c.encoding = report.to;
            if let Some(e) = eol {
                c.eol = match e {
                    projectdocs_text::eol::Basic::Lf => projectdocs_text::eol::Eol::Lf,
                    projectdocs_text::eol::Basic::Crlf => projectdocs_text::eol::Eol::Crlf,
                    projectdocs_text::eol::Basic::Cr => projectdocs_text::eol::Eol::Cr,
                };
            }
        }
        buf.watch.rebless(&path);
    }
    set_save_status(Some(format!(
        "已保存为 {} · {}（{} 字节）",
        report.to.name(),
        eol.map(|e| e.name()).unwrap_or("保持源 EOL"),
        report.bytes_written
    )));
    refresh_title(hwnd, run);
    refresh_tabs(run);
    set_content_from_active(run);
    invalidate(hwnd, DirtyRegion::whole());
    true
}

/// `Ctrl+S`：开始一次保存。
fn start_save(hwnd: HWND, run: &mut WindowRun) -> bool {
    // **D04**：临时文档没有真实目标路径，Ctrl+S 必须先问「另存为」。
    if run
        .documents
        .active()
        .is_some_and(|b| b.is_untitled())
    {
        start_save_as(hwnd, run);
        return false;
    }
    // **P3**：保存前整理（去行尾空白 / 补最后换行）。
    //
    // 必须在**任何一条**保存路径之前：转码写出、普通保存、另存为都读同一份
    // 缓冲区；只在其中一条做整理会让「Ctrl+S 与另存为写出的字节不一样」。
    apply_save_cleanup(run);
    // **E16**：选了保存格式 → 走转码写出（同步；上限 1 GiB，可在设置里调整）。
    let fmt = run
        .documents
        .active()
        .map(|b| b.save_format)
        .unwrap_or_default();
    if !fmt.is_plain() {
        return save_converted(hwnd, run, fmt);
    }
    // 已经有一次保存在跑：**不排队、不打断**，只提示一句。
    //
    // 为什么不做「排队等它完成再存一次」：那会引入一个待办队列，而用户连按
    // 三次 Ctrl+S 的意图几乎总是「我以为第一次没反应」。让它看到「正在保存」
    // 比让它等更诚实。
    // **批次 1.1**：保存队列是**每个文档一份**（`buffer.save_job`）。
    // 单文档时等价于旧的 `run.save_job`；多文档时「A 正在存、切到 B 按 Ctrl+S」
    // 不会把 A 的任务覆盖掉（那会让 A 的「保存完成」永远不被收口）。
    if run.documents.active().is_some_and(|b| b.save_job.is_some()) {
        set_save_status(Some("正在保存…（稍候，或按 Esc 取消）".into()));
        update_status_position(hwnd, run);
        invalidate(hwnd, DirtyRegion::status_only());
        return false;
    }
    let Some(buf) = run.documents.active_mut() else {
        return false;
    };
    let Some(doc) = buf.opened.doc.as_mut() else {
        // 没有文档（打开失败）：明确说一句，而不是静默无效（需求：不静默失败）。
        set_save_status(Some("没有可保存的文档".into()));
        invalidate(hwnd, DirtyRegion::status_only());
        return false;
    };

    // 保存期间不再允许编辑？—— **允许**。理由是 `save_worker` 的快照语义：
    // 保存写的是按下 Ctrl+S 那一刻的内容，期间的编辑留在文档里并让它继续保持
    // dirty（见 `poll_save` 里 `edited_during` 的分支）。这样用户不会被锁住。
    match crate::save_worker::SaveJob::spawn(doc, projectdocs_core::SaveOptions::new()) {
        Ok(job) => {
            let text = crate::save_worker::progress_text(job.percent(), job.strategy());
            buf.save_job = Some(job);
            set_save_status(Some(text));
            // 保存中光标照常可用，位置段要重拼。
            update_status_position(hwnd, run);
            invalidate(hwnd, DirtyRegion::status_only());
            true
        }
        Err(e) => {
            // 连快照都做不了（只读文档 / 起线程失败）—— 立刻报，别让用户等。
            set_save_status(Some(crate::save_worker::failed_text(&e)));
            update_status_position(hwnd, run);
            invalidate(hwnd, DirtyRegion::status_only());
            false
        }
    }
}

/// `Esc`：有额外光标时先收起它们；否则走原来的「取消保存」。
fn escape_action(hwnd: HWND, run: &mut WindowRun) {
    let cleared = run
        .documents
        .active_mut()
        .and_then(|b| b.editing.as_mut())
        .map(|ed| ed.editor.clear_extra_cursors())
        .unwrap_or(false);
    if cleared {
        refollow(hwnd, run, 0);
    } else {
        cancel_save(hwnd, run);
    }
}

fn cancel_save(hwnd: HWND, run: &mut WindowRun) {
    let Some(job) = run.documents.active().and_then(|b| b.save_job.as_ref()) else {
        // 没有保存在跑：`Esc` 是输入条的取消键，那条路径已经由 `key_ops` 拦下了。
        // 这里**不能**顺手关掉别的东西（用户按 Esc 不该意外丢掉选区之外的状态）。
        return;
    };
    job.cancel();
    set_save_status(Some("正在取消保存…".into()));
    update_status_position(hwnd, run);
    invalidate(hwnd, DirtyRegion::status_only());
}

/// 主线程的消息间隙：检查保存是否完成/有多少进度。
///
/// 返回 `true` 表示本次真的改变了界面（调用方不必据此再做什么，只是诊断用）。
///
/// # 为什么它要每轮都被调
///
/// 后台线程只写 `Arc<Mutex<SaveReport>>` 与一个 `AtomicBool`，不会 `PostMessage`
/// （没有窗口句柄，也不该知道有窗口）。所以进度靠主线程轮询。代价是每轮一次
/// `Mutex::lock`（无争用，几十纳秒）—— 与索引轮询同一套做法（R4）。
pub fn poll_save(hwnd: HWND, run: &mut WindowRun) -> bool {
    // **批次 1.1**：收口的是**当前文档**那次保存。
    //
    // 单文档时与旧 `run.save_job` 逐字节等价。多文档时有一个已知的窄窗口（本批次
    // 刻意不处理，留给 1.2）：若在保存期间切走，这次收口会落在新 `active` 上 ——
    // 但 `SaveJob` 是**每个缓冲持有**的，所以任务本身不会被吞掉，切回来时
    // 下一次 `poll_save` 仍然会看到它已完成并收口（`is_done` 为真、`take` 成功）。
    // 见 `documents` 模块文档的 I4 与 `Buffer::save_job`。
    let Some(job) = run.documents.active().and_then(|b| b.save_job.as_ref()) else {
        return false;
    };
    if !job.is_done() {
        // 还在跑：更新百分比（只在**变了**的时候重画，否则每个消息间隙都刷状态栏）。
        let percent = job.percent();
        let strategy = job.strategy();
        let changed = with_cell(|c| {
            let Some(s) = c.state.as_mut() else {
                return false;
            };
            let text = crate::save_worker::progress_text(percent, strategy);
            if s.save_status.as_deref() == Some(text.as_str()) {
                return false;
            }
            s.save_status = Some(text);
            true
        });
        if changed {
            update_status_position(hwnd, run);
            invalidate(hwnd, DirtyRegion::status_only());
        }
        return changed;
    }

    // ── 完成：取走任务（`Drop` 会 join，把线程收干净）。
    let Some(buf) = run.documents.active_mut() else {
        return false;
    };
    let Some(job) = buf.save_job.take() else {
        return false;
    };
    // **P6**：这次保存是不是「另存为」（`Some(目标)`）。
    //
    // 判据来自任务自身（`SaveJob::target`），不是从界面上读回来的 —— 界面状态可能
    // 已经被后来的动作改过，而「这一次保存写到了哪」是任务的事实。
    let save_as_target = job.target().map(|p| p.to_path_buf());
    let Some(finished) = job.take_finished() else {
        // 极端情形：`is_done` 为真但槽里没结果（线程 panic 过）。
        // 不猜，按失败报 —— 用户至少知道「这次保存没成功」。
        set_save_status(Some("保存失败：保存线程意外退出".into()));
        update_status_position(hwnd, run);
        invalidate(hwnd, DirtyRegion::status_only());
        return true;
    };

    // 「保存期间有没有继续编辑」必须**在** match 之前算：`match finished.result`
    // 会把 `finished` 部分 move 掉，之后不能再借它（编译器抓出来的）。
    //
    // 快照写出去的是「按下 Ctrl+S 那一刻」的内容。若期间又敲了字，就不能把文档
    // 重置成「等同于文件」—— 否则那些字会静默消失。
    let edited_during = buf
        .opened
        .doc
        .as_ref()
        .map(|d| finished.edited_during(d))
        .unwrap_or(false);
    let _elapsed_us = finished.elapsed_us;

    match finished.result {
        Ok(outcome) => {
            // ── 另存为的收口（P6）──────────────────────────────────────
            //
            // 与 `Ctrl+S` 的差别见 `settle_save_as` 的文档。这里必须在**任何**
            // 其它收口之前做：它换的就是「文档属于哪个文件」这件事。
            if let Some(target) = &save_as_target {
                if edited_during {
                    // 保存期间又敲了字：文件已写成快照内容，但文档仍是 dirty。
                    // 路径还是要换（字节确实写到新路径去了），只是不收口内容。
                    buf.set_path(target.clone());
                    run.title_base = format!("ProjectDocs — {}", target.display());
                    // **B09**：路径变了，标签名/状态栏文件名/标题模板都要跟着换；
                    // 内容仍 dirty，所以标题保留 `*`。
                    let name = target
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| target.display().to_string());
                    let bytes = buf
                        .opened
                        .doc
                        .as_ref()
                        .map(|d| d.committed_len())
                        .unwrap_or_default();
                    with_cell(|c| {
                        if let Some(s) = c.state.as_mut() {
                            s.status_parts.file_name = name;
                            s.status_parts.bytes = bytes;
                        }
                    });
                    refresh_tabs(run);
                    refresh_title(hwnd, run);
                    set_save_status(Some(
                        "已另存到磁盘（保存期间的新改动仍未保存）".into(),
                    ));
                } else {
                    settle_save_as(run, target);
                    set_save_status(Some(format!("已另存为 {}", target.display())));
                    // **E16**：另存为也要应用用户选的保存格式（与 Ctrl+S 同一条
                    // 转码路径）。期间有新编辑时不转 —— 那会把未保存的新改动
                    // 也写成「已保存」。
                    let fmt = run
                        .documents
                        .active()
                        .map(|b| b.save_format)
                        .unwrap_or_default();
                    if !fmt.is_plain() {
                        let _ = save_converted(hwnd, run, fmt);
                    }
                }
                // **阶段六批次 4**：另存为之后路径条跟着换成新路径。
                note_toolbar_path(hwnd, target);
                // 保存成功：该原文件（**新**路径）的崩溃备份已经没价值了。
                crate::recovery::discard_for(target);
                // 备份提示（如果刚才显示过）也要撤掉：内容已经落盘。
                clear_backup_notice();
                refresh_title(hwnd, run);
                update_status_position(hwnd, run);
                invalidate(hwnd, DirtyRegion::whole());
                return true;
            }
            // ── 保存期间用户有没有继续编辑？──────────────────────────────
            //
            // 那种情形下：**文件已经写成快照内容**（真实成功），文档保持 dirty
            // （用户还有未保存的改动）。状态栏要如实说这件事，否则用户会以为
            // 屏幕上的一切都已经落盘。
            if edited_during {
                set_save_status(Some(format!(
                    "已保存到磁盘（保存期间的新改动仍未保存）"
                )));
            } else {
                if let Some(doc) = buf.opened.doc.as_mut() {
                    // 这一步会清 AddBuffer、重开映射、把片段树换成单片段、记保存点。
                    // 顺序与理由见 `Document::adopt_saved_file` 的文档。
                    doc.adopt_saved_file(None);
                }
                // **批次 1.2**：自己保存也改了 len/mtime —— 必须把基线换成新文件的事实，
                // 否则下一次 `poll_reload` 会报「被外部改动」（一个假警报，见 `reload` 文档）。
                if !edited_during {
                    buf.watch.rebless(&buf.path);
                }
                set_save_status(Some(crate::save_worker::saved_text(&outcome)));
                // **P6（NFR-2.1）**：内容已经落盘 → 这个文件的崩溃备份没有价值了。
                //
                // 放在「收口成功」这一支而不是 `` 里：保存期间又有编辑时，屏幕上
                // 仍有一份没落盘的内容，那份备份可能正是救它的东西。
                if let Some(doc) = buf.opened.doc.as_ref() {
                    crate::recovery::discard_for(doc.path());
                }
                clear_backup_notice();
            }
            // 标题栏：去掉 `*`。
            refresh_title(hwnd, run);
            // **E01**：标签上的脏点也要跟着清掉（保存成功后文档变干净）。
            refresh_tabs(run);
            if edited_during {
                // 期间有编辑 → 仍然是 dirty（`adopt_saved_file` 没跑，`dirty` 还是 true）。
                refresh_title(hwnd, run);
            }
            if std::env::var("PDC_DEBUG_SAVE").is_ok() {
                eprintln!(
                    "debug_save: strategy={} bytes={} chunks={} elapsed={}us replace={} sidecar={} edited_during={edited_during}",
                    outcome.strategy.name(),
                    outcome.bytes_written,
                    outcome.chunks_written,
                    finished.elapsed_us,
                    outcome.replace_mode.map(|m| m.name()).unwrap_or("-"),
                    outcome.sidecar.name(),
                );
            }
            update_status_position(hwnd, run);
            // 保存成功可能改了行数（整份重写后行数可能变）→ 正文也可能要重排。
            // P5 只重画状态栏 + 正文：内容没变（用户看到的就是刚保存的内容），
            // 但**行号槽的宽度**可能因为行数变化而变化（例如从 9999 行变 10000 行）。
            invalidate(hwnd, DirtyRegion::body_and_status());
            // **P6**：这次保存是不是「为了退出而保存」？
            then_maybe_quit(run, true, false, edited_during);
        }
        Err(e) => {
            // 失败：**状态栏明确报错，文档保持 dirty**（需求：不静默失败）。
            set_save_status(Some(crate::save_worker::failed_text(&e)));
            // 取消是一种「用户主动的失败」，措辞要不同（不说「保存失败」）。
            if e.is_cancelled() {
                set_save_status(Some(crate::save_worker::cancelled_text()));
            }
            update_status_position(hwnd, run);
            invalidate(hwnd, DirtyRegion::status_only());
            // **P6**：为退出而保存却失败了 → **不能退出**（需求原文），
            // 关窗对话框重新出现，用户至少知道自己还在文档里。
            then_maybe_quit(run, false, e.is_cancelled(), edited_during);
        }
    }
    true
}

/// 「为退出而保存」结束之后的第二个决策（`close::decide_after_save`）。
///
/// 成功且期间没有新编辑 → 退出；否则**留在文档里**并把关窗对话框重新弹出来 ——
/// 需求原文：「保存失败时**不能**退出，回到文档并报错」。
fn then_maybe_quit(run: &mut WindowRun, ok: bool, cancelled: bool, edited_during: bool) {
    // **A01**：关窗会话正等这一次「保存并继续」。
    //
    // 只有成功且期间没有新输入才推进到下一个脏标签；失败/取消/期间编辑都留在
    // 当前标签，把同一个问题重新摆出来（与单文档关窗的 `AfterSave::Stay` 同义）。
    let awaiting_close_save = run
        .close_session
        .as_ref()
        .is_some_and(|s| s.awaiting_save);
    if awaiting_close_save {
        if let Some(session) = run.close_session.as_mut() {
            session.awaiting_save = false;
        }
        if ok && !cancelled && !edited_during {
            advance_close_session(run.hwnd, run);
        } else {
            note_close_prompt(run, true);
            refresh_tabs(run);
            invalidate(run.hwnd, DirtyRegion::body_only());
        }
        return;
    }
    // **E02**：关标签的「保存并关闭」。
    if let Some(path) = run.close_tab_after_save.clone() {
        run.close_tab_after_save = None;
        if ok && !cancelled && !edited_during {
            if let Some(index) = run.documents.position_of(&path) {
                close_tab_now(run.hwnd, run, index);
            }
        }
        return;
    }
    // 先取出「这次是不是为了退出」，无论结论如何都要清掉它 —— 一个没被消费的
    // 「保存完就退出」标志会让**下一次**保存意外关掉窗口。
    let want_quit = std::mem::take(&mut run.quit_after_save);
    if !want_quit {
        return;
    }
    match crate::close::decide_after_save(ok, cancelled, edited_during) {
        crate::close::AfterSave::Quit => {
            // 成功 → 退出。**不**写备份：内容已经落盘。
            quit_now(run, false);
        }
        crate::close::AfterSave::Stay => {
            // 失败 / 取消 / 期间有新输入 → 留在文档里，把问题重新摆到用户面前。
            note_close_prompt(run, true);
            // **修复（面板要等下一次事件才出现）**：`note_close_prompt` 只写
            // `AppState::pending`，**不**发重绘；而本函数的两个调用点都在
            // 「保存结果的状态栏重绘」**之后**才走到这里。于是那句
            // `pending = body_only` 会一直躺在账本上，直到下一次鼠标移动 /
            // 按键才被某个 `invalidate` 顺带画出来 —— 用户看到的是「保存失败，
            // 但关窗对话框没回来」。这里补一次正文重绘。
            refresh_tabs(run);
            invalidate(run.hwnd, DirtyRegion::body_only());
        }
    }
}

/// 清掉备份提示（保存成功 / 用户开始编辑时）。
fn clear_backup_notice() {
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.backup_notice = None;
        }
    });
}

/// 记住一条保存状态（`None` = 清掉）。
fn set_save_status(text: Option<String>) {
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            // **E08**：任何新提示都重新计时；持续进度会不断刷新它。
            s.status_deadline = text.as_ref().map(|_| {
                std::time::Instant::now() + std::time::Duration::from_secs(5)
            });
            s.save_status = text;
        }
    });
}

/// **E08**：状态提示到期后清掉（主线程每轮消息间隙调用）。
pub fn poll_status(hwnd: HWND, run: &mut WindowRun) {
    let expired = with_cell(|c| {
        c.state.as_mut().is_some_and(|s| {
            s.status_deadline
                .is_some_and(|deadline| std::time::Instant::now() >= deadline)
        })
    });
    if !expired {
        return;
    }
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.save_status = None;
            s.status_deadline = None;
        }
    });
    update_status_position(hwnd, run);
    invalidate(hwnd, DirtyRegion::status_only());
}

// ── P6：另存为（Ctrl+Shift+S / --save-as）──────────────────────────────────
//
// # 一条路径，四步（与 Ctrl+S 的 `start_save` 平行，而不是复用它）
//
// ```text
// ① 取目标路径：按键路径走系统对话框；`--save-as` 由命令行给（**不弹窗**）
// ② 用户取消          → 什么都不做（文档仍 dirty）
// ③ 起后台保存线程    → core::save::save_as（写字节的部分与 Ctrl+S 是同一份实现）
// ④ 完成             → 收口：path 换成新路径、清撤销栈、标题栏/状态栏跟随
// ```
//
// ① 是唯一带对话框的地方，也是「启动路径不得新增任何 IO」这条纪律的落点：
// `GetSaveFileNameW` 只可能从这里被调用。

/// `Ctrl+Shift+S`：弹系统另存为对话框，选到路径之后走后台保存。
fn start_save_as(hwnd: HWND, run: &mut WindowRun) {
    // 已有保存在跑：另存为也要**排队等它**（两件事都是写盘，交叉执行会让
    // 「文档 path 是哪个」变得难以推理）。提示一句，不弹对话框。
    if run.documents.active().is_some_and(|b| b.save_job.is_some()) {
        set_save_status(Some("正在保存…（另存为要等它完成）".into()));
        update_status_position(hwnd, run);
        invalidate(hwnd, DirtyRegion::status_only());
        return;
    }
    // 第二道：真的没有文档可用（打开失败 / 二进制档）。
    //
    // 与旧代码的差别只有一处：旧版判的是 `run.opened.doc.is_none()`，这里判的是
    // 「当前缓冲有没有文档」。单文档时两者恒等。多文档时更强的那个说法才正确
    // （有缓冲但没文档 = 打开失败，照样不该弹另存为对话框）。
    if run.documents.active().is_none_or(|b| b.doc().is_none()) {
        set_save_status(Some("没有可另存的文档".into()));
        invalidate(hwnd, DirtyRegion::status_only());
        return;
    }
    let Some(current) = run.documents.active().map(|b| b.path().to_path_buf()) else {
        set_save_status(Some("没有可另存的文档".into()));
        invalidate(hwnd, DirtyRegion::status_only());
        return;
    };
    // ① 系统对话框（**唯一的调用点**）。
    // 与打开对话框同一条：它跑自己的模态消息循环，必须豁免看门狗。
    let picked = {
        let _pause = crate::crash::pause_watchdog();
        crate::savedialog::pick(hwnd, &current)
    };
    match picked {
        crate::savedialog::Outcome::Cancelled => {
            // 需求原文：用户取消 → 什么都不做，文档仍 dirty。
            //
            // 状态栏仍然说一句「已取消」：不是「什么都没发生」，而是「我听见了，
            // 按你的意思停下了」。文档状态**一个字节都没动**（这一条由
            // `savedialog::tests` 的 `Cancelled` 类型契约与下面这条提前 return 保证）。
            set_save_status(Some("另存为已取消（文档仍是未保存状态）".into()));
            update_status_position(hwnd, run);
            invalidate(hwnd, DirtyRegion::status_only());
        }
        crate::savedialog::Outcome::Picked(target) => begin_save_to(hwnd, run, target),
    }
}

/// 起一次「写到 `target`」的后台保存（另存为与 `--save-as` 共用）。
///
/// # 为什么它自己起线程，而不是给 `SaveJob::spawn` 加一个 `target`
///
/// `SaveJob::spawn` 是 P5 的 `Ctrl+S` 路径，它的**每一行**都是围绕「保存回自己」
/// 写的（`doc.path()` 既是字节来源也是去向）。给另存为复用那个快照机制是必须的
/// （否则后台线程没有可读通道），但「写去哪」必须显式传进来 —— 所以这里另写一个
/// `spawn_to`，两者共用 `save::plan` / `rewrite_plan_with_spans` / `save_snapshot`。
fn begin_save_to(hwnd: HWND, run: &mut WindowRun, target: std::path::PathBuf) {
    // **P3**：另存为也走同一份保存前整理（与 Ctrl+S 写出的字节保持一致）。
    apply_save_cleanup(run);
    let Some(buf) = run.documents.active_mut() else {
        return;
    };
    let Some(doc) = buf.opened.doc.as_mut() else {
        return;
    };
    match crate::save_worker::SaveJob::spawn_to(doc, target.clone(), projectdocs_core::SaveOptions::new())
    {
        Ok(job) => {
            let text = format!(
                "另存到 {}（{}）",
                target
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| target.display().to_string()),
                crate::save_worker::progress_text(job.percent(), job.strategy())
            );
            buf.save_job = Some(job);
            set_save_status(Some(text));
            update_status_position(hwnd, run);
            invalidate(hwnd, DirtyRegion::status_only());
        }
        Err(e) => {
            set_save_status(Some(crate::save_worker::failed_text(&e)));
            update_status_position(hwnd, run);
            invalidate(hwnd, DirtyRegion::status_only());
        }
    }
}

/// 另存为完成之后的收口（由 [`poll_save`] 在成功分支里调）。
///
/// 与 `Ctrl+S` 的收口**只有三处不同**，每一处都是「另存为」的语义：
///
/// | # | 差异 | 为什么 |
/// |---|---|---|
/// | ① | `adopt_saved_file_with(Some(target), false)` | 路径换成新路径、撤销栈清空（见 `Document::adopt_saved_file_with` 的文档） |
/// | ② | 状态栏文件名、标题栏模板都换成新路径 | 需求原文：「状态栏文件名、标题栏、下次 Ctrl+S 都跟着变」 |
/// | ③ | 重建 `StatusParts`（文件名变了） | 只改 `opened.file_name` 不够：状态栏是**拼**出来的 |
fn settle_save_as(run: &mut WindowRun, target: &std::path::Path) {
    // **批次 1.1**：路径的权威值搬到 `Buffer::path`（标题、`recovery`、下次 Ctrl+S
    // 都从它读）。`set_path` 同时换 `OpenResult::file_name`（状态栏的短名来源），
    // 所以下面不再单独赋一次 —— 那是旧代码两处写同一个事实的残留。
    let Some(buf) = run.documents.active_mut() else {
        return;
    };
    if let Some(doc) = buf.opened.doc.as_mut() {
        doc.adopt_saved_file_with(Some(target.to_path_buf()), false);
    }
    let name = target
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| target.display().to_string());
    buf.set_path(target.to_path_buf());
    // **批次 1.2**：另存为之后文档指向新文件，基线换成新文件的事实（否则下一次
    // `poll_reload` 会对着**旧路径**比，报一个不存在的改动）。
    buf.watch.rebless(target);
    // 标题栏模板同样换掉：`ProjectDocs — <路径>`。
    run.title_base = format!("ProjectDocs — {}", target.display());
    // 状态栏的**静态段**也要换（文件名 + 字节数）。`--save-as` 之后字节数也可能变。
    let bytes = buf
        .opened
        .doc
        .as_ref()
        .map(|d| d.committed_len())
        .unwrap_or_default();
    with_cell(|c| {
        let Some(s) = c.state.as_mut() else {
            return;
        };
        s.status_parts.file_name = name;
        s.status_parts.bytes = bytes;
        s.notice = None;
        s.pending = DirtyRegion::whole();
    });
    // **阶段六批次 4**：另存为会清撤销栈（`adopt_saved_file_with(..., false)`），
    // 工具栏的撤销 / 重做可用态要立刻跟上，不能等下一次按键。
    publish_toolbar_ctx(run.hwnd, run);
    // **B09**：标签名也要跟着新路径换（状态栏静态段已在上面的 `with_cell` 里换）。
    refresh_tabs(run);
    // **E04**：另存为的新路径也要进最近文件。
    record_recent_file(run, Some(target));
}

// ── P6：未保存确认 ─────────────────────────────────────────────────────────

/// 收集关窗决策需要的一切（`WindowRun`  + 命令行开关）。
fn close_context(run: &WindowRun) -> crate::close::CloseContext {
    // **批次 1.1**：关窗问的是**当前文档**要不要保存。单文档时与旧版恒等；
    // 多文档时「任何一个 dirty 就该问」是 1.2 的产品决定（关掉整个窗口要问所有
    // 标签），本批次不改这条语义 —— 见 `documents` 模块文档的 I1。
    let active = run.documents.active();
    crate::close::CloseContext {
        dirty: active.is_some_and(|b| b.is_dirty()),
        saving: active.is_some_and(|b| b.save_job.is_some()),
        asking: run.asking_close,
        has_doc: active.is_some_and(|b| b.doc().is_some()),
        force_quit: run.force_quit,
    }
}

/// **A01**：按标签顺序收集所有**未保存**缓冲的路径（已保存的不打扰）。
///
/// 这是关窗会话的唯一输入。用路径而不是下标：关窗期间仍可能切标签/关标签
/// （A06 真模态之前），下标会漂移。
fn dirty_buffer_paths(run: &WindowRun) -> Vec<std::path::PathBuf> {
    run.documents
        .buffers()
        .iter()
        .filter(|b| b.is_dirty())
        .map(|b| b.path().to_path_buf())
        .collect()
}

/// 建一个关窗会话并问第一个脏标签。
///
/// 没有脏标签时直接退出；`force_quit` 不走这里（`request_close` 直接备份后退出）。
fn begin_close_session(hwnd: HWND, run: &mut WindowRun) {
    let paths = dirty_buffer_paths(run);
    if paths.is_empty() {
        quit_now(run, false);
        return;
    }
    run.close_session = Some(CloseSession {
        remaining: paths,
        current: None,
        awaiting_save: false,
    });
    advance_close_session(hwnd, run);
}

/// 关窗会话：处理完当前标签后，切到下一个脏标签；全部处理完才退出。
///
/// # 为什么**不**关标签
///
/// `Ctrl+W` 的「最后一个标签不可关」不适用于关窗。这里只把标签标记为「已处理」
/// （从 `remaining` 移除），不调用 `close_tab_now` —— 于是没有下标漂移、没有
/// 「关到最后一个时关不掉」的边界，也不会在用户中途按 `Esc` 时误关已经问过的标签。
/// 已保存的标签在最终 `quit_now` 时自然是干净的；选了 `N` 的标签已经写过备份。
fn advance_close_session(hwnd: HWND, run: &mut WindowRun) {
    loop {
        // 先把「当前」从 remaining 里移除（第一次进入时 current 是 None，不移除）。
        let next = {
            let Some(session) = run.close_session.as_mut() else {
                return;
            };
            if let Some(current) = session.current.take() {
                session.remaining.retain(|p| p != &current);
            }
            session.remaining.first().cloned()
        };
        let Some(path) = next else {
            // 全部处理完：面板收起，退出。备份已经按每个 N 的选择写过了。
            run.close_session = None;
            note_close_prompt(run, false);
            set_save_status(None);
            quit_now(run, false);
            return;
        };
        let Some(index) = run.documents.position_of(&path) else {
            // 路径已经不在了（被外部关掉）：从队列里删掉，继续下一个。
            if let Some(session) = run.close_session.as_mut() {
                session.remaining.retain(|p| p != &path);
            }
            continue;
        };
        // 可能已经是 active（第一个）；`activate_document` 返回 false 不是失败。
        let _ = activate_document(hwnd, run, index);
        if let Some(session) = run.close_session.as_mut() {
            session.current = Some(path);
            session.awaiting_save = false;
        }
        note_close_prompt(run, true);
        set_save_status(None);
        update_status_position(hwnd, run);
        refresh_tabs(run);
        invalidate(hwnd, DirtyRegion::whole());
        return;
    }
}

/// **A01**：面板上对「关窗会话」的一个回答。
///
/// 与关单个标签的区别：这里不调 `close_tab_now`，只推进队列；`N` 写当前标签的
/// 备份，`S` 起保存并等 `poll_save` 收口（`then_maybe_quit` 里推进）。
fn apply_close_session_choice(
    hwnd: HWND,
    run: &mut WindowRun,
    action: crate::close::Action,
) {
    match action {
        crate::close::Action::Ignore => {
            run.close_session = None;
            set_save_status(None);
            update_status_position(hwnd, run);
            refresh_tabs(run);
            invalidate(hwnd, DirtyRegion::whole());
        }
        crate::close::Action::SaveThenQuit => {
            if run
                .close_session
                .as_ref()
                .is_some_and(|s| s.awaiting_save)
            {
                return;
            }
            let already_saving = run
                .documents
                .active()
                .is_some_and(|b| b.save_job.is_some());
            if let Some(session) = run.close_session.as_mut() {
                session.awaiting_save = true;
            }
            if already_saving {
                // 关窗请求到达时已经有一次保存在跑：等它，不另起一次。
                set_save_status(Some("正在保存…（保存完继续关窗）".into()));
                update_status_position(hwnd, run);
                invalidate(hwnd, DirtyRegion::status_only());
                return;
            }
            if start_save(hwnd, run) {
                set_save_status(Some("保存中…（保存完继续关窗）".into()));
                update_status_position(hwnd, run);
                invalidate(hwnd, DirtyRegion::status_only());
            } else {
                // 起不来（只读/线程失败）：留在当前标签，把面板重新摆出来。
                if let Some(session) = run.close_session.as_mut() {
                    session.awaiting_save = false;
                }
                note_close_prompt(run, true);
                refresh_tabs(run);
                invalidate(hwnd, DirtyRegion::body_only());
            }
        }
        crate::close::Action::Quit { backup } => {
            if backup {
                // 写的是 active（= current，见 advance 的激活顺序）。
                let _ = write_exit_backup(run);
            }
            advance_close_session(hwnd, run);
        }
        crate::close::Action::Ask => {
            // resolve 不会返回 Ask；保留穷尽性。
            note_close_prompt(run, true);
            invalidate(hwnd, DirtyRegion::body_only());
        }
    }
}

/// `WM_CLOSE` 到达（主线程侧）：按 [`crate::close::decide`] 的结论行动。
fn request_close(hwnd: HWND, run: &mut WindowRun) {
    // 已经有一个关窗会话：重复按关闭键只把当前问题重画一次，不排第二个会话。
    if let Some(session) = run.close_session.as_ref() {
        if session.awaiting_save {
            set_save_status(Some("正在保存…（保存完继续关窗）".into()));
            update_status_position(hwnd, run);
            invalidate(hwnd, DirtyRegion::status_only());
        } else {
            note_close_prompt(run, true);
            update_status_position(hwnd, run);
            invalidate(hwnd, DirtyRegion::whole());
        }
        return;
    }
    // 关标签面板开着：`WM_CLOSE` 只重画，不另起一个「关窗」问题。
    if run.asking_close {
        invalidate(hwnd, DirtyRegion::body_only());
        return;
    }
    let paths = dirty_buffer_paths(run);
    if paths.is_empty() {
        quit_now(run, false);
        return;
    }
    if run.force_quit {
        // 不问，但每个脏标签都要写备份（不能只写 active）。
        quit_now(run, true);
        return;
    }
    // 已经有一次保存在跑：把这次关窗挂在它上面；保存完由 poll_save 推进。
    if run.documents.active().is_some_and(|b| b.save_job.is_some()) {
        let active_path = run.documents.active().map(|b| b.path().to_path_buf());
        run.close_session = Some(CloseSession {
            remaining: paths,
            current: active_path,
            awaiting_save: true,
        });
        note_close_prompt(run, false);
        set_save_status(Some("正在保存…（保存完继续关窗）".into()));
        update_status_position(hwnd, run);
        invalidate(hwnd, DirtyRegion::status_only());
        return;
    }
    begin_close_session(hwnd, run);
}

/// 面板上的一个选择。
///
/// # 批次 1.2：同一个面板回答两个问题
///
/// 面板上的文字、键位、`CloseChoice` 枚举**完全不变**（这是刻意的：用户在
/// 「关窗」与「关标签」两种情形下看到的是同一个问题、同样的三个选项）。
/// 差别只在**用户回答之后**：`WindowRun::closing_tab` 是 `Some(i)` 时
/// 答案是「关第 i 个标签」，`None` 时是「关窗口」。
///
/// # 为什么这个分支必须在 `resolve` **之后**、`note_close_prompt(false)` **之后**
///
/// | 步骤 | 为什么是这个顺序 |
/// |---|---|
/// | `resolve(choice, ctx)` | 「用户选了什么」与「关的是哪一个」是两个独立的事实；先把它算出来 |
/// | `note_close_prompt(run, false)` | 面板必须先消失 —— 下面的 `close_tab_now` 会触发整窗重绘，若面板还开着就会再画一帧问题 |
/// | 读 `closing_tab` | 只有在这里读，才能保证它一定与面板的**这一次**回答配对 |
fn apply_close_choice(hwnd: HWND, run: &mut WindowRun, choice: crate::close::CloseChoice) {
    // **A06**：用面板打开那一刻的上下文，不用「回答这一刻」的 active。
    let ctx = run
        .asking_ctx
        .take()
        .unwrap_or_else(|| close_context(run));
    let action = crate::close::resolve(choice, &ctx);
    // **批次 1.2**：取走「这次问的是哪个标签」。取走（而不是读）是因为它必须
    // 与面板的这一次回答**一一配对** —— 留下一个没被消费的 `Some(i)` 会让
    // 下一次「关窗」的那一面板在用户按 S 之后**关掉一个标签**。
    let tab = run.closing_tab.take();
    let in_close_session = run.close_session.is_some() && tab.is_none();
    note_close_prompt(run, false);
    if in_close_session {
        apply_close_session_choice(hwnd, run, action);
        return;
    }
    match action {
        crate::close::Action::Ignore => {
            // 「取消」：回到文档继续编辑。两种情形都得把面板撤掉并重画
            // —— 标签栏要让回来（`refresh_tabs` 会看到 `close_prompt` 已关）。
            set_save_status(None);
            update_status_position(hwnd, run);
            refresh_tabs(run);
            invalidate(hwnd, DirtyRegion::whole());
        }
        crate::close::Action::SaveThenQuit => match tab {
            // 「保存**并**关这个标签」。
            //
            // 走的是与 `Ctrl+S` 完全同一条保存路径（`start_save`），只是保存
            // 完成之后**不退出、而是关标签**。本批次**没有**这条自动重放
            // （`then_maybe_quit` 只认 `quit_after_save`），所以这里选最保守的
            // 做法：起保存、**不关**，并在状态栏说清楚下一步。
            //
            // 为什么这是安全的：`start_save` 成功之后文档变干净，用户再按一次
            // `Ctrl+W` 就走「直接关」那一条。丢数据的风险是 0 —— 代价是两步。
            Some(_) => {
                // **E02**：保存完成后自动关这个标签（不再要求按第二次 Ctrl+W）。
                run.close_tab_after_save = run
                    .documents
                    .active()
                    .map(|b| b.path().to_path_buf());
                set_save_status(Some("正在保存…（保存完自动关闭标签）".into()));
                let _ = start_save(hwnd, run);
                refresh_tabs(run);
                invalidate(hwnd, DirtyRegion::body_only());
            }
            None => {
                run.quit_after_save = true;
                start_save(hwnd, run);
                invalidate(hwnd, DirtyRegion::body_only());
            }
        },
        crate::close::Action::Quit { backup } => match tab {
            // 「不保存，**只**关这个标签」：备份要写（`backup` 为真时），
            // 但**不** `DestroyWindow` —— 那是 `quit_now` 做的事，而窗口里还有
            // 别的标签要留着。
            //
            // # 备份写在哪里
            //
            // `write_exit_backup` 读的是 `active()` 的文档 —— 而这里要关的
            // 就是 `active`（见 `closing_tab` 的文档：面板开着时切不了标签）。
            // 所以它能直接复用，不必另写一份「按标签写备份」的实现。
            //
            // 在 `close_tab_now` **之前**写：那个函数会把 `Buffer` drop 掉
            // （连同 `Document` 与它的映射），之后就再也读不到内容了。
            Some(i) => {
                if backup {
                    write_exit_backup(run);
                }
                close_tab_now(hwnd, run, i);
            }
            None => quit_now(run, backup),
        },
        crate::close::Action::Ask => {
            // `resolve` 不会返回 `Ask`；保留这一支是为了穷尽匹配。
            //
            // 注意这里**不恢复** `tab`：一个「又弹了一次面板」的路径不该把
            // 刚取走的标记放回去 —— 那种情形下已经把问题重新问了一遍，
            // 下一次回答会配对一个**新的** `closing_tab`（这里是 `None`，
            // 也就是「关窗口」，保守的那一侧）。
            note_close_prompt(run, true);
            refresh_tabs(run);
            invalidate(hwnd, DirtyRegion::whole());
        }
    }
}

/// **真的**退出：可选先写崩溃备份，然后销毁窗口（`WM_DESTROY` → `WM_QUIT`）。
///
/// # 为什么备份在这里写，而不是在保存失败时写
///
/// NFR-2.1 要的是「退出时备份未保存内容」。用户选「不保存退出」时**正是**那个
/// 时刻：他要走了，而屏幕上还有他没保存的字。写一份备份是最后一次挽留，且
/// **不改变他的决定**（不弹任何东西、不阻止退出）。
fn quit_now(run: &mut WindowRun, backup: bool) {
    if backup {
        // **A01**：关窗时每一个未保存标签都要留一份备份，不能只备份 active。
        let dir = crate::recovery::backup_dir();
        for index in 0..run.documents.len() {
            let _ = write_exit_backup_at(run, index, Some(&dir));
        }
    }
    // SAFETY: hwnd 来自 `run_window`，仍然有效。`DestroyWindow` 会派发 `WM_DESTROY`，
    // 我们的窗口过程在那里 `PostQuitMessage` —— 消息循环因此退出。
    save_last_session(run);
    save_window_geometry(run.hwnd);
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(run.hwnd);
    }
}

/// **P4**：设置项 `restore_session` 的当前值（启动装一次；影响下一次启动 / 退出）。
static RESTORE_SESSION: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn restore_session_enabled() -> bool {
    RESTORE_SESSION.load(std::sync::atomic::Ordering::Relaxed)
}

fn set_restore_session(on: bool) {
    RESTORE_SESSION.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// **P4**：把当前打开的标签收集成一份会话（只收**有路径**的缓冲）。
fn session_of(run: &WindowRun) -> Option<crate::session::Session> {
    let paths: Vec<std::path::PathBuf> = run
        .documents
        .buffers()
        .iter()
        .filter(|b| !b.is_untitled())
        .map(|b| b.path().to_path_buf())
        .filter(|p| !p.as_os_str().is_empty())
        .take(crate::session::MAX_TABS)
        .collect();
    if paths.is_empty() {
        return None;
    }
    Some(crate::session::Session {
        active: run.documents.active_index().min(paths.len() - 1),
        paths,
    })
}

/// **P4**：退出时写会话（`restore_session` 关着就什么都不做）。
fn save_last_session(run: &WindowRun) {
    if !restore_session_enabled() {
        return;
    }
    if let Some(session) = session_of(run) {
        let _ = crate::session::save(&session);
    }
}

/// **P4**：启动时恢复上次的标签（`restore_session` 关着就什么都不做）。
///
/// 不存在的文件被跳过（用户可能把项目搬走了）；活动标签按**路径**找回，
/// 找不到就停在最后打开的那个。
pub fn restore_last_session(hwnd: HWND, run: &mut WindowRun) {
    if !restore_session_enabled() {
        return;
    }
    let Some(session) = crate::session::load() else {
        return;
    };
    for path in &session.paths {
        if !path.exists() {
            continue;
        }
        let s = path.to_string_lossy().into_owned();
        let _ = open_into_window(hwnd, run, &s, false, true, None, false);
    }
    if let Some(path) = session.paths.get(session.active) {
        if let Some(index) = run.documents.position_of(path) {
            if run.documents.active_index() != index {
                run.documents.switch_to(index);
                rebuild_after_switch(hwnd, run);
            }
        }
    }
}

/// **P3**：退出时是否把未保存内容写进崩溃备份（设置 `backup_on_exit`）。
///
/// 进程级：`write_exit_backup_at` 在退出路径上被调用，拿不到 `WindowRun`；启动时
/// 装一次，设置页改完立即更新。
static BACKUP_ON_EXIT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

/// 当前是否写退出备份。
fn backup_on_exit() -> bool {
    BACKUP_ON_EXIT.load(std::sync::atomic::Ordering::Relaxed)
}

/// 装「退出时写备份」的开关。
fn set_backup_on_exit(on: bool) {
    BACKUP_ON_EXIT.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// **P3**：保存前整理缓冲区（设置 `trim_trailing_whitespace_on_save` /
/// `ensure_final_newline`）。
///
/// # 什么时候什么都不做
///
/// 两项都关、空文档、超过 [`crate::save_format::CLEANUP_MAX_BYTES`]、或整理之后
/// 与原文**逐字节相同** —— 这些情况下一次 GDI / 磁盘操作都不发。
///
/// # 为什么是「改缓冲区」而不是「改写出的字节」
///
/// 保存管线（`save_worker`）用「等长改动原位写」省掉整篇重写；如果只在写出的字节
/// 上做后处理，那个优化与 `save::plan` 的记账全部失效，而且用户看到的内容与文件
/// 内容会悄悄不同。整理成**一个可撤销单元**（`Document::replace` 一次事务），
/// 用户 `Ctrl+Z` 能退回整理之前的样子。
fn apply_save_cleanup(run: &mut WindowRun) {
    let cleanup = crate::save_format::cleanup();
    if !cleanup.any() {
        return;
    }
    let Some(buf) = run.documents.active_mut() else {
        return;
    };
    let Some(doc) = buf.opened.doc.as_mut() else {
        return;
    };
    let len = doc.committed_len();
    if len == 0 || len > crate::save_format::CLEANUP_MAX_BYTES {
        return;
    }
    doc.end_edit();
    let Ok(bytes) = doc.read_range(0, len as u32) else {
        return;
    };
    let cleaned = crate::save_format::clean_for_save(&bytes, cleanup);
    if cleaned == bytes {
        return;
    }
    let new_len = cleaned.len() as u64;
    if doc.replace(0, len, &cleaned).is_err() {
        return;
    }
    doc.end_edit();
    // 整理会改变每一行的长度：把主光标夹到新长度，多余光标清空（保留旧列号会
    // 指向别的位置 —— 那比清空更难解释）。
    if let Some(ed) = buf.editing.as_mut() {
        let offset = ed.editor.offset().min(new_len);
        ed.editor
            .set_carets(crate::caret::Caret::at(offset), Vec::new());
    }
}

/// **P4**：切回窗口时是否重读一次文件树（设置 `tree.refresh_on_activate`）。
///
/// 进程级：`WM_ACTIVATE` 的窗口过程里拿不到 `WindowRun`。
static TREE_REFRESH_ON_ACTIVATE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

fn tree_refresh_on_activate() -> bool {
    TREE_REFRESH_ON_ACTIVATE.load(std::sync::atomic::Ordering::Relaxed)
}

fn set_tree_refresh_on_activate(on: bool) {
    TREE_REFRESH_ON_ACTIVATE.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// 退出备份的块大小：与保存路径的 `WRITE_CHUNK` 同一个量级。
///
/// 一块缓冲、与文档大小无关 —— 备份之所以要流式写，就是为了不再出现
/// 「1 GiB 文档 → 1 GiB 分配」这件事（见 `recovery::write_stream_in`）。
const BACKUP_CHUNK: usize = 4 * 1024 * 1024;

/// 把**当前文档内容**写进崩溃备份（失败不报错、不阻止退出）。
///
/// 内容一块一块从 `Document` 里取（4 MiB/块）：这是退出路径上**唯一**一次全文读。
/// 对 1 GiB 文档它要 0.5–1 s，而那正是「崩溃不丢数据」的价格 —— 并且只有用户
/// **明确**选了「不保存退出」或者带着 dirty 被 `--quit-without-save` 送走时才付。
fn write_exit_backup(run: &mut WindowRun) -> Option<std::path::PathBuf> {
    let index = run.documents.active_index();
    write_exit_backup_at(run, index, None)
}

/// **A01**：对**指定**缓冲写备份（关窗会话按标签逐个写）。
///
/// 目录是参数而不是现取 `backup_dir()`：测试用临时目录注入，避免动真实
/// `%LOCALAPPDATA%`，也避免并行测试互相踩环境变量。`None` 走生产目录。
fn write_exit_backup_at(
    run: &mut WindowRun,
    index: usize,
    dir: Option<&std::path::Path>,
) -> Option<std::path::PathBuf> {
    let buf = run.documents.buffers_mut().get_mut(index)?;
    let doc = buf.opened.doc.as_mut()?;
    // **P3**：`backup_on_exit = false` 时不写（用户明确关掉了「退出时留备份」）。
    if !backup_on_exit() {
        return None;
    }
    if !doc.is_dirty() {
        return None;
    }
    doc.end_edit();
    let len = doc.committed_len();
    let origin = doc.path().to_path_buf();
    // **流式写**：一块 4 MiB，峰值额外内存与文件大小无关。
    //
    // 这里原来是 `doc.read_range(0, len)` 一次性读全文再 `fs::write` —— 1 GiB 文档
    // 写备份就要分配 1 GiB（SPEC §1.3 的预算是 50 MB）。保存路径早就是"一段一块缓冲"
    // 的写法了，备份没有理由不吃同一份红利；顺带还去掉了那份内存拷贝。
    let mut at = 0u64;
    let mut produce = |out: &mut dyn std::io::Write| -> Result<(), String> {
        let mut buf: Vec<u8> = Vec::with_capacity(BACKUP_CHUNK);
        while at < len {
            let n = (len - at).min(BACKUP_CHUNK as u64);
            buf.clear();
            doc.read_range_into(at, at + n, &mut buf)
                .map_err(|e| format!("读取文档失败：{e}"))?;
            if let Err(e) = std::io::Write::write_all(out, &buf) {
                return Err(format!("写备份失败：{e}"));
            }
            at += n;
        }
        Ok(())
    };
    let result = match dir {
        Some(dir) => crate::recovery::write_stream_in(dir, &origin, len, &mut produce),
        None => crate::recovery::write_stream(&origin, len, &mut produce),
    };
    match result {
        Ok(b) => {
            if std::env::var("PDC_DEBUG_SAVE").is_ok() {
                eprintln!(
                    "debug_recovery: 已备份 {} 字节 → {}",
                    b.bytes,
                    b.path.display()
                );
            }
            Some(b.path)
        }
        Err(e) => {
            if std::env::var("PDC_DEBUG_SAVE").is_ok() {
                eprintln!("debug_recovery: {e}");
            }
            None
        }
    }
}

/// **P6**：打开文件之后查一次「这个文件有没有上次未保存的备份」。
///
/// # 什么时候调（这是「启动路径不得新增 IO」那条纪律的落点）
///
/// 由 `main` 在**首帧提交之后**调一次（与 `--goto-line` 的跳转同一个位置）。
/// 「打开文件」本身（`Document::open` + 首屏 + 侧车）一次都没碰过它。
///
/// # 为什么不在备份存在时**自动**打开备份
///
/// 「自动打开」会让用户以为文件内容变了（而且是变成一份他没见过的东西）。
/// 需求给的是「提示 → 用户决定」，所以这里只把提示画出来，并给出备份的**完整路径**：
/// 恢复动作 = 用户自己打开那个文件（需求允许的最小实现）。
/// **批次 2.1**：在首帧之后把侧边栏打开（`--open-sidebar` 隐藏开关用）。
///
/// # 为什么它是 `toggle_sidebar` 的一层包装而不是另一条路径
///
/// 它与 `Ctrl+B` 走**完全同一条**代码（`toggle_sidebar`），区别只有「谁触发」。
/// 于是「按 `Ctrl+B` 之后屏幕上会出现什么」可以在无屏幕环境里用命令行复现 ——
/// 这正是本会话唯一能给出的视觉证据（配合 `PDC_DEBUG_TREE=1`）。
///
/// # 它**不**在启动路径上
///
/// 调用点是 `main` 里**首帧提交之后**那一段（与 `--goto-line` / `--save-as` 同一处）。
/// 所以 T1 量到的仍然是「没有侧边栏的那一帧」—— 与用户实际看到的一致
/// （默认不显示侧边栏）。
pub fn open_sidebar_after_first_frame(hwnd: HWND, run: &mut WindowRun) {
    if !run.sidebar_open {
        toggle_sidebar(hwnd, run);
    }
}

pub fn offer_backup(hwnd: HWND, run: &mut WindowRun) {
    // **批次 1.1**：备份是**按文件**的（`recovery` 用路径做键），所以问的是当前文档。
    let Some(origin) = run.documents.active().map(|b| b.path().to_path_buf()) else {
        return;
    };
    let Some(backup) = crate::recovery::find_for(&origin) else {
        return;
    };
    let long = crate::recovery::notice_text(&origin, &backup);
    run.backup_found = Some(backup);
    with_cell(|c| {
        let Some(s) = c.state.as_mut() else {
            return;
        };
        // 正文区顶部那一条（与关窗对话框同一个位置）。状态栏放不下完整文案，
        // 用短句（见 `recovery::notice_short`）。
        s.close_dialog = None;
        s.backup_notice = Some(view::to_wide(&long));
        s.save_status = Some(crate::recovery::notice_short().to_string());
        s.pending = DirtyRegion::whole();
    });
    update_status_position(hwnd, run);
    invalidate(hwnd, DirtyRegion::whole());
}

/// 按「有没有未保存改动」刷新窗口标题（`*` 前缀）。
///
/// # 为什么要一个 `*`（需求原文点名要它）
///
/// 状态栏太窄，而且用户经常把它当「次要信息」忽略。标题栏是窗口管理器负责显示的
/// 唯一位置，`*` 在那里既显眼又符合所有编辑器的惯例。
///
/// # 什么时候调
///
/// 只在「编辑之后」与「保存之后」。**不是每帧**：`SetWindowTextW` 会走一遍
/// 窗口过程（`WM_SETTEXT`），放进热路径是白花钱。`title_dirty_shown` 记住
/// 当前标题的状态，只有真的变了才发消息。
fn refresh_title(hwnd: HWND, run: &mut WindowRun) {
    // **批次 1.1**：`*` 跟着**当前文档**的脏标记。单文档时与旧版恒等。
    // 1.2 切换标签时要调一次本函数（`title_base` 会跟着换）。
    let dirty = run.documents.active().is_some_and(|b| b.is_dirty());
    // `* ` 放在**文件名之前**（`ProjectDocs — *a.txt`）还是最前面？
    //
    // 选最前面（`* ProjectDocs — a.txt`）：窗口管理器在任务栏缩略图里常把标题
    // 截成前半段，而 `* ` 是最重要的那一个字符 —— 它必须在最左边。
    let title = if dirty {
        format!("* {}", run.title_base)
    } else {
        run.title_base.clone()
    };
    // **B09**：比较整串，不只比较 dirty。另存为只换 `title_base`（dirty 不变），
    // 旧实现会在这里早退，标题停在旧路径。
    if title == run.title_shown {
        return;
    }
    let _ = projectdocs_platform::set_window_text(hwnd, &title);
    run.title_shown = title;
}

/// 打开 `Ctrl+G` 输入条。
fn open_prompt(hwnd: HWND) {
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            if s.prompt.is_none() {
                s.prompt = Some(PromptState::new());
                // 输入条在正文区顶部 → 正文区脏。
                s.pending = DirtyRegion::body_only();
            }
        }
    });
    invalidate(hwnd, DirtyRegion::body_only());
}

/// 关掉输入条（Esc / 确认之后共用）。
fn close_prompt(hwnd: HWND) {
    let changed = with_cell(|c| {
        let Some(s) = c.state.as_mut() else {
            return false;
        };
        s.prompt.take().is_some()
    });
    if changed {
        invalidate(hwnd, DirtyRegion::body_only());
    }
}

/// 输入条收一个字符。
fn prompt_char(hwnd: HWND, ch: char) {
    let changed = with_cell(|c| {
        let Some(s) = c.state.as_mut() else {
            return false;
        };
        match s.prompt.as_mut() {
            Some(p) => p.push(ch),
            None => false,
        }
    });
    if changed {
        invalidate(hwnd, DirtyRegion::body_only());
    }
}

/// 输入条退格。
fn prompt_backspace(hwnd: HWND) {
    let changed = with_cell(|c| {
        let Some(s) = c.state.as_mut() else {
            return false;
        };
        match s.prompt.as_mut() {
            Some(p) => p.backspace(),
            None => false,
        }
    });
    if changed {
        invalidate(hwnd, DirtyRegion::body_only());
    }
}

/// 输入条按 Enter：解析行号并跳转。
///
/// **没输入任何数字时按 Enter = 直接关掉**（等同于 Esc）：用户可能是误触 `Ctrl+G`。
fn confirm_prompt(hwnd: HWND, run: &mut WindowRun) {
    let target = with_cell(|c| {
        c.state
            .as_ref()
            .and_then(|s| s.prompt.as_ref())
            .and_then(|p| p.target_line())
    });
    close_prompt(hwnd);
    // 没输入任何数字时按 Enter = 直接关掉（用户可能是误触 Ctrl+G）。
    if let Some(line) = target {
        apply_scroll(hwnd, run, crate::scroll::ScrollRequest::ToLine(line));
    }
}

/// **批次 1.2**：重算标签栏**要画的内容**（标题、活动下标、脏标记），写进
/// `AppState::tabs`。
///
/// # 它**不**算几何
///
/// 布局（每个标签多宽、在哪一列）放在 [`paint`] 里算，因为它依赖客户区宽度，
/// 而客户区宽度只有绘制那一刻才是确定的（`WM_SIZE` 会改它，而主线程可能还没
/// 收到任何消息）。本函数只负责「有哪些标签、写着什么、谁是活动的、谁脏」——
/// 那四件事只随 `Documents` 变，与窗口宽度无关。
///
/// 这条分工让「拖宽窗口之后标签栏停在旧位置」不可能发生：几何永远按绘制那一刻的
/// 宽度重算。代价是 `paint` 每帧多一次纯算术（`tabbar::layout` 里只有一次除法，
/// 见那个函数的文档）。
///
/// # 什么时候调
///
/// | 类别 | 入口 |
/// |---|---|
/// | 打开 / 切换 / 关闭标签 | [`activate_document`]、[`rebuild_after_switch`]、[`close_tab_now`] |
/// | 脏标记变了 | [`refollow`]（所有改文档的动作都收敛在这里）、[`poll_save`] 的收口 |
/// | 正文顶部通道开/关 | `note_close_prompt`、`open_prompt`、`close_prompt`、`note_search`、`offer_backup` |
///
/// 最后一类是为了**让位**（`tabbar` 模块文档的「两者不共存」）：那几处改的是
/// `AppState` 的四个 `Option`，改完不刷新标签栏的话，屏幕上的标签栏会留到
/// 下一次别的原因重绘为止。
///
/// # 只有一个文档时存 `None`
///
/// 「要不要有标签栏」是产品决定（与 `Documents::cycle` 在单缓冲时返回 `false`
/// 是同一条），判据写在这里**一处**，于是 `paint` 与点击命中都不必再判一次。
fn refresh_tabs(run: &mut WindowRun) {
    // 只有一个文档时，`--chrome=classic` 下**不画**标签栏：
    // 一个标签的标签栏除了占 26 px 之外不告诉用户任何事。
    //
    // # 阶段六批次 1：`--chrome=modern` 下仍然要填
    //
    // 那时它不画在正文区顶部，而是供**标题行**里的「活动标题单元」用
    // （PLAN §2.3.1 拍板：单文档时标题行画脏标记 + 文件名 + 关闭格）。
    // 所以判据从「文档数 > 1」变成「文档数 > 1 **或** chrome 开着」——
    // 而 classic 那条路径的行为**逐字节不变**（那正是 `is_visible()` 的判据）。
    // **阶段六批次 1**：模式从 `run` 读（**不取 `CELL` 锁**）—— 本函数有 20 个
    // 调用点，其中若干个在 `with_cell` 闭包里（`set_content` / `apply_click` 那几条）。
    // 在闭包里再取一次同一把 `Mutex` 会**自我死锁** —— `app.rs` 里已经有过
    // 一次完全相同的事故（见 `metrics_for` 的文档）。
    let modern = run.chrome == crate::chrome_mode::ChromeMode::Modern;
    if run.documents.len() <= 1 && !modern {
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.tabs = None;
            }
        });
        return;
    }
    let active = run.documents.active_index();
    let mut titles: Vec<Vec<u16>> = Vec::with_capacity(run.documents.len());
    let mut dirty: Vec<bool> = Vec::with_capacity(run.documents.len());
    for b in run.documents.buffers() {
        // 打开失败的标签：文件名后面标一个 `（打不开）`，否则用户点过去只会
        // 看到正文区的一行错误，不知道是哪个标签坏着。
        let name = b.file_name();
        let title = match b.error() {
            Some(_) => format!("{name}（打不开）"),
            None => name.to_string(),
        };
        titles.push(view::to_wide(&title));
        dirty.push(b.is_dirty());
    }
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.tabs = Some(view::TabStrip {
                // 几何在 `paint` 里填（它才有客户区宽度）。这里给一个空布局，
                // 它的唯一作用是「让 `TabStrip` 这个值在 `paint` 之前就存在」——
                // 而 `is_visible()` 在这个阶段是 `false`，所以**不会被误画**。
                layout: crate::tabbar::TabLayout::default(),
                titles,
                active: Some(active),
                dirty,
                hover: None,
                drag: None,
            });
        }
    });
}

/// **修复（尺寸变化后内容不跟着刷新）**：按新的客户区尺寸重算所有**可见**面板。
///
/// # 调用点
///
/// `main` 的消息泵末尾：`take_size_pending()` 为真时调一次。位置保证了
/// 「处理完这条消息 → 重算内容 → 下一条 `WM_PAINT`」的顺序，于是用户看到的
/// 第一帧就是新高度下的内容，而不是「先按旧高度画一帧、再闪一下补上」。
///
/// # 为什么只重算看得见的那几个
///
/// 每个 `refresh_*` 都自己读 `client_size` 并夹紧滚动位置（内容变短时旧的
/// 滚动位置会越界），所以这里只需要按「开着没有」逐个调。关着的面板一份
/// 内容都不该重算 —— 那是白花钱，且会把「关闭状态」的镜像写脏。
///
/// # 代价
///
/// 树 / 大纲 / 结果列表都只摊**一屏**；预览是**一次小段读取**
/// （≤ 75,776 B，与文件大小无关，见 `preview::window_from`）。它只在尺寸
/// 真的变过之后跑一次，不在滚动 / 键入的热路径上。
pub fn refresh_after_resize(hwnd: HWND, run: &mut WindowRun) {
    let mut touched = false;
    if run.sidebar_open {
        refresh_tree(run);
        touched = true;
    }
    if run.results.is_some() {
        refresh_results(hwnd, run);
        touched = true;
    }
    if run.outline.is_some() {
        refresh_outline(run);
        touched = true;
    }
    if run.preview.is_some() {
        refresh_preview(run);
        touched = true;
    }
    if run.quick.is_some() {
        refresh_quick(hwnd, run);
        touched = true;
    }
    // **P1**：设置页的几何按客户区算 —— 窗口变了就重排（与上面五个同一条纪律）。
    if run.settings.is_some() {
        refresh_settings(hwnd, run);
        touched = true;
    }
    if touched {
        // 只有真的重算过内容才补一次重绘：否则 `WM_SIZE` 末尾那次
        // `InvalidateRect(None)` 已经足够，再逼一次是白画。
        invalidate(hwnd, DirtyRegion::whole());
    }
}

/// **批次 2.1（PLAN §4 / FR-6.1）**：`Ctrl+B` —— 开/关文件树侧边栏。
///
/// # 铁律 2 的执行点：**树在第一次按 `Ctrl+B` 时才建**
///
/// 本函数的第一件事是「树存不存在」，而 `run_window` 建出来的 `WindowRun`
/// 里它是 `None`。所以：
///
/// ```text
///   启动路径：run_window → tree: None            （零次 Tree::new，零次 read_dir）
///   第一次 Ctrl+B：Tree::new（零 IO）→ open（**一次** read_dir，读根那一层）
///   第二次 Ctrl+B：只把 sidebar_open 置 false    （零 IO，孩子都还在）
///   第三次 Ctrl+B：只把 sidebar_open 置 true     （零 IO，见下）
/// ```
///
/// 第三次那一步是本设计的**核心取舍**：关掉侧边栏**不销毁**树。于是「关掉再打开」
/// 是零次 IO，而代价是一棵展开过的树留在内存里（一个 `Vec<Entry>` 每个目录一条 +
/// 每条已读的项三个字段）。用户按 `Ctrl+B` 关掉侧边栏通常是为了「专心看代码」，
/// 过几秒还会打开 —— 让他为这次开关付一次磁盘延迟是没有道理的。
///
/// # 关掉时**必须**重绘整窗
///
/// 因为正文要左移到 `x = 0`（`Frame::left_edge` 从面板宽变回 0）。只失效正文区
/// 不够：侧边栏那块像素在旧位置上仍留着（GDI 不会替我们擦）。所以走
/// `DirtyRegion::whole()` —— 这是 `whole_window` 的合法用法之一（「旧内容的每
/// 一处都可能已经错位」），与 `WM_SIZE` 同一类。
fn toggle_sidebar(hwnd: HWND, run: &mut WindowRun) {
    // **批次 3.2**：结果列表占着同一条垂直通道 —— 开树之前先把它关掉。
    //
    // # 为什么是「关掉」而不是「收起」
    //
    // 树关掉时`Tree` 还留着（再按一次 `Ctrl+B` 零 IO 回来）；而结果列表关掉就是
    // 关掉 —— 它的扫描线程正在读磁盘，把它留在后台只为「也许用户还会再开」是
    // 白白烧 CPU。用户要它回来时按 `Ctrl+Shift+F` 重扫一次，那是他明确要求的动作。
    // （结果列表的整窗重绘由 `close_results` 自己做，这里不重复。）
    //
    // **批次 4.1**：这一段换成了 `hide_other_sidebars` —— 三个开关键共用同一个
    // 「三选一」执行点，于是本批次加进来的大纲不可能漏掉某一处的让位。
    if run.results.is_some() || run.outline.is_some() {
        hide_other_sidebars(run, hwnd, Sidebar::Tree);
    }
    if run.sidebar_open {
        // 关：树留着（见函数文档的第三次那一步）。
        run.sidebar_open = false;
        // 重绘镜像同步下线：`paint` 读不到 `WindowRun`，它只看 `AppState::tree`。
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.tree = None;
                s.tree_last_layout = crate::filetree::TreeLayout::default();
                s.pending = DirtyRegion::whole();
            }
        });
        invalidate(hwnd, DirtyRegion::whole());
        return;
    }
    // 开：第一次要建树 + 读根那一层，之后是零 IO。
    if run.tree.is_none() {
        let root = workspace_root_for_tree(run);
        let mut tree = crate::filetree::Tree::new(root);
        // 这一次 `read_dir` 是**用户请求的**（他按了 Ctrl+B 要看得见文件），
        // 而不是启动路径上的顺手扫描 —— 铁律 2 挡的是后者。
        tree.open(&crate::filetree::RealFs);
        run.tree = Some(tree);
        run.tree_scroll = 0;
    }
    run.sidebar_open = true;
    refresh_tree(run);
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.pending = DirtyRegion::whole();
        }
    });
    invalidate(hwnd, DirtyRegion::whole());
}

/// 文件树的根目录：当前文档所在目录（**不读目录**就能算出来）。
///
/// # 为什么是「当前文档的父目录」而不是「进程的工作目录」
///
/// 用户双击 `editor run.ps1` 时，工作目录可能是 `C:\Windows\System32`（资源管理器
/// 的默认），而他要看的是 `F:\srcs\ProjectDocs`。当前文档的路径是**确定的**、
/// 且用户刚刚才指出过它 —— 那才是「这里是我的项目」最可靠的信号。
///
/// 取不到时退回工作目录；再取不到退回 `.`（`Tree::open` 会给出一个「打不开」
/// 的错误行，那是可见的降级，不是 panic）。
fn workspace_root_for_tree(run: &WindowRun) -> std::path::PathBuf {
    if let Some(dir) = run
        .documents
        .active()
        .and_then(|b| b.path().parent())
        .filter(|p| !p.as_os_str().is_empty())
    {
        return dir.to_path_buf();
    }
    std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
}

/// **批次 2.1**：重算侧边栏**要画的内容**，写进 `AppState::tree`。
///
/// # 它做两件事，顺序不能反
///
/// ① 把树线性化成「一屏放得下的行」（`Tree::rows(capacity)`）——
///    这一步是**唯一**会决定「哪些行进绘制」的地方；
/// ② 把它转成 UTF-16 + 五条平行数组（`view::TreePanel` 的形状）。
///
/// # 为什么容量在这里算、而不是在 `paint` 里
///
/// 与 `refresh_tabs` 的分工不同（那个只算内容、几何留给 `paint`）：这里的
/// **行数**本身就是内容的一部分（`Tree::rows(max)` 需要它来提前停），
/// 而「一屏放得下几行」需要客户区高度 —— 主线程读得到（`client_size`），
/// `paint` 也读得到。放在这里的好处是 `paint` 那一侧只做绘制，
/// 而「线性化到多少行」这个决定不必每帧重做。
///
/// 代价：窗口刚被拉高、还没有任何一帧画出来的那一刻，行数可能少几行
/// （下一次重绘就补齐）。这与 `tabs_last_layout` 的取舍同一类，且更无害：
/// 少画几行 = 底部空白一条，不是「点到了看不见的东西」。
fn refresh_tree(run: &mut WindowRun) {
    if !run.sidebar_open {
        return;
    }
    let Some(tree) = run.tree.as_ref() else {
        return;
    };
    let (w, h) = client_size(run.hwnd);
    let scale = projectdocs_platform::dpi_scale(run.hwnd);
    let width = crate::filetree::panel_width(w, scale);
    let status_h = view::scaled_status_bar_height(scale);
    let header_h = view::scaled_line_height(scale);
    let row_h = view::scaled_line_height(scale).max(1);
    let capacity = (((h - status_h).max(0)
        - chrome_body_top(run.hwnd).max(0)
        - header_h)
        .max(0)
        / row_h) as usize;
    // 滚动夹紧：折叠之后可见行可能变少，此时旧的 `tree_scroll` 会指到末尾之外。
    let total = tree.row_count();
    let max_scroll = total.saturating_sub(capacity);
    run.tree_scroll = run.tree_scroll.min(max_scroll);
    let rows = tree.rows(run.tree_scroll + capacity.max(1));
    let rows = rows.into_iter().skip(run.tree_scroll).collect::<Vec<_>>();
    let layout = crate::filetree::layout_in(
        &rows,
        h,
        status_h,
        header_h,
        width,
        run.tree_scroll,
        row_h,
        chrome_body_top(run.hwnd),
    );
    let names: Vec<Vec<u16>> = rows.iter().map(|r| view::to_wide(&r.name)).collect();
    let depths: Vec<u32> = rows.iter().map(|r| r.depth).collect();
    let is_dir: Vec<bool> = rows.iter().map(|r| r.is_dir).collect();
    let expanded: Vec<bool> = rows.iter().map(|r| r.expanded).collect();
    let errors: Vec<Option<String>> = rows.iter().map(|r| r.error.clone()).collect();
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.tree = Some(view::TreePanel {
                layout,
                names,
                depths,
                is_dir,
                expanded,
                selected: s.tree_selected,
                errors,
            });
        }
    });
}

/// **批次 2.1**：侧边栏里点了一行。
///
/// # 目录 → 展开/折叠；文件 → 开成标签
///
/// # 展开的代价是**一次** `read_dir`
///
/// `Tree::toggle` 只读那一层（见它的文档与 `filetree` 的
/// `opening_the_root_reads_exactly_one_directory`）。这里不再做任何额外 IO ——
/// 尤其**不**递归：用户点一层，就只读一层。
/// **E18**：回到窗口时重读根目录；展开状态不保留（明确的一次刷新）。
fn refresh_tree_from_disk(hwnd: HWND, run: &mut WindowRun) {
    if !run.sidebar_open {
        return;
    }
    let Some(root) = run.tree.as_ref().map(|t| t.root().to_path_buf()) else {
        return;
    };
    let mut tree = crate::filetree::Tree::new(root);
    tree.open(&crate::filetree::RealFs);
    run.tree = Some(tree);
    run.tree_scroll = 0;
    refresh_tree(run);
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.tree_selected = None;
            s.pending = DirtyRegion::whole();
        }
    });
    invalidate(hwnd, DirtyRegion::whole());
}

fn tree_click(hwnd: HWND, run: &mut WindowRun, row: usize) {
    if !run.sidebar_open {
        return;
    }
    // **E18**：单击留下选中态（即使下面打开文件/切换目录）。
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.tree_selected = Some(row);
        }
    });
    // 用**同一个** `Tree::rows` 的结果去取那一行 —— 与绘制用的是同一份数据，
    // 于是「点到的行」与「看到的行」不可能差一行。
    let Some(tree) = run.tree.as_ref() else {
        return;
    };
    let total = tree.row_count();
    let rows = tree.rows((row + 1).min(total));
    let Some(hit) = rows.get(row) else {
        return;
    };
    let path = hit.path.clone();
    let is_dir = hit.is_dir;
    let node = hit.node;
    let depth = hit.depth;
    let name = hit.name.clone();

    if !is_dir {
        // 文件：走与 `editor a.txt b.txt` 完全同一条追加路径（标签栏可见、
        // 切换、失败也留在标签里）。它**不**改当前文档的路径基准，
        // 所以连续点几个文件会得到一排标签 —— 那正是用户想要的。
        // 只读开关沿用「当前文档」的口径：用户在只读会话里不给第二个文件写入能力
        // （与 `main` 里追加额外文件时的判据相同）。
        let readonly = run
            .documents
            .active()
            .and_then(|b| b.editing.as_ref())
            .is_some_and(|e| e.editor.readonly);
        open_into_window(hwnd, run, &path.to_string_lossy(), readonly, true, None, true);
        return;
    }
    // 目录：先登记（节点号才存在），再切换展开状态。
    let Some(tree) = run.tree.as_mut() else {
        return;
    };
    let id = node.unwrap_or_else(|| tree.intern(path, name, depth));
    if node.is_none() {
        // 登记之后 `Entry::node` 已被回写，但节点本身还没展开 —— 这一次 toggle
        // 就是它的**第一次**读（一次 `read_dir`）。
        tree.toggle(id, &crate::filetree::RealFs);
    } else {
        // 已经登记过：折叠 / 再展开（零 IO，见 `Tree::toggle` 的文档）。
        tree.toggle(id, &crate::filetree::RealFs);
    }
    refresh_tree(run);
    // 只重画正文区那一条 —— 侧边栏在脏区域上属于它（见 `view::draw_tree_panel`）。
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.pending = DirtyRegion::body_only();
        }
    });
    invalidate(hwnd, DirtyRegion::body_only());
}

/// **批次 2.1**：侧边栏滚轮（`lines` 正 = 向下）。
///
/// 侧边栏的滚动**不碰正文视口**（见 `ScrollOp::TreeScroll` 的文档）。
fn tree_scroll(hwnd: HWND, run: &mut WindowRun, lines: i32) {
    if !run.sidebar_open || lines == 0 {
        return;
    }
    let Some(tree) = run.tree.as_ref() else {
        return;
    };
    let total = tree.row_count();
    let (_, h) = client_size(run.hwnd);
    let scale = projectdocs_platform::dpi_scale(run.hwnd);
    let status_h = view::scaled_status_bar_height(scale);
    let header_h = view::scaled_line_height(scale);
    let row_h = view::scaled_line_height(scale).max(1);
    let capacity = panel_rows(h, status_h, chrome_top(), header_h, 0, row_h);
    let max_scroll = total.saturating_sub(capacity);
    let next = (run.tree_scroll as i64 + lines as i64 * 3).max(0) as usize;
    let next = next.min(max_scroll);
    if next == run.tree_scroll {
        return;
    }
    run.tree_scroll = next;
    refresh_tree(run);
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.pending = DirtyRegion::body_only();
        }
    });
    invalidate(hwnd, DirtyRegion::body_only());
}

/// 把一帧画进失效区等大的离屏位图，再一次性拷贝到窗口 DC。
fn paint_buffered(hwnd: HWND, hdc: HDC, paint_rect: crate::chrome::Rect) {
    let width = paint_rect.width();
    let height = paint_rect.height();
    if width <= 0 || height <= 0 {
        return;
    }
    // SAFETY: 所有 GDI 句柄都在本函数内配对释放；位图选回旧对象后才删除。
    unsafe {
        let memory = CreateCompatibleDC(Some(hdc));
        if memory.0.is_null() {
            paint(hwnd, hdc, paint_rect);
            return;
        }
        let bitmap = CreateCompatibleBitmap(hdc, width, height);
        if bitmap.0.is_null() {
            let _ = DeleteDC(memory);
            paint(hwnd, hdc, paint_rect);
            return;
        }
        let old = SelectObject(memory, HGDIOBJ(bitmap.0));
        if !SetViewportOrgEx(memory, -paint_rect.left, -paint_rect.top, None).as_bool() {
            SelectObject(memory, old);
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            let _ = DeleteDC(memory);
            paint(hwnd, hdc, paint_rect);
            return;
        }
        paint(hwnd, memory, paint_rect);
        // 源坐标同样受 memory 的 viewport 原点影响，不能用 (0, 0)。
        let _ = BitBlt(
            hdc,
            paint_rect.left,
            paint_rect.top,
            width,
            height,
            Some(memory),
            paint_rect.left,
            paint_rect.top,
            SRCCOPY,
        );
        SelectObject(memory, old);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(memory);
    }
}

/// 一次 `WM_PAINT` 的绘制：取客户区尺寸 → `draw_frame` → 记录首帧事实与标记。
///
/// **不碰 `Document`**：首屏的字节在 `open_file` 里就已经切分并排版好了，
/// 这里只画那份结果。这是「重绘不读文件」这条纪律的执行点 —— 拖动窗口、遮挡恢复、
/// 状态栏刷新都不会触发任何一次 `read_range`。
///
/// **批次 2.1**：它也**不碰文件树**。`paint` 只读 `AppState::tree`（主线程算好的
/// 绘制镜像），一次 `read_dir` 都不发 —— 于是「重绘不读目录」与「重绘不读文件」
/// 是同一条纪律的两个面。
fn paint(hwnd: HWND, hdc: HDC, paint_rect: crate::chrome::Rect) {
    if hdc.0.is_null() {
        return;
    }
    // **修复（窗口一直在闪烁）**：`PDC_DEBUG_PAINT=1` 时记一行「这一帧真的画了多大」。
    //
    // # 为什么需要它
    //
    // 「重画面积」是这条修复的**唯一判据**：光标闪烁本来只改变那根竖条，
    // 但旧实现让整块正文失效 —— 于是每 530 ms 整片正文被刷成背景色再重画一遍，
    // 用户看到的就是闪烁。像素 diff 看不见这件事（重画之后像素与之前一模一样），
    // 只有「这一帧的裁剪矩形」能看见。
    //
    // 一份典型的正常输出（1024×640 窗口、modern chrome）：
    //
    // ```text
    // paint: rect=(0,168)-(1024,572) [body]          ← 滚动 / 编辑：整块正文
    // paint: rect=(0,504)-(106,544) [body]           ← 光标闪烁：只有那一行那一段
    // ```
    if paint_debug() {
        let area = (paint_rect.right - paint_rect.left).max(0)
            * (paint_rect.bottom - paint_rect.top).max(0);
        dbg_log(&format!(
            "paint: rect=({},{})-({},{}) area={}",
            paint_rect.left, paint_rect.top, paint_rect.right, paint_rect.bottom, area
        ));
    }
    let (w, h) = client_size(hwnd);
    // DPI 一帧只取一次：本帧的 chrome 几何、脏区域判定与 `draw_frame` 都必须用
    // 同一个缩放值 —— 两次查询之间若跨过一次 `WM_DPICHANGED`，同一帧会算出
    // 两套几何（那正是「刷新跟不上」的另一条入口）。
    let scale = projectdocs_platform::dpi_scale(hwnd);
    // **修复（最大化状态落后一帧）**：以系统为准刷新它，见 [`refresh_maximized`]。
    // 必须在下面那次快照**之前** —— 这一帧画出来的最大化图标要读同一个值。
    refresh_maximized(hwnd);
    // 先在锁内把要画的东西 clone 出来，再在锁外绘制 —— GDI 调用要几毫秒，
    // 绝不能握着锁做（窗口过程会在同一线程上重入）。
    let Some((
        status,
        rows,
        top_line,
        total_lines,
        x_offset,
        visible_columns,
        caret_on,
        search_bar_open,
        convert_state,
        message,
        pending_dirty,
        prompt,
        caret_px,
        extra_caret_px,
        selection_rows,
        colours,
        theme,
        tabs,
        tree_panel,
        quick_panel,
        results_panel,
        outline_panel,
        preview_panel,
        settings_panel,
        close_dialog,
        composing,
        menu_state,
        toolbar_ctx,
        toolbar_path,
        toolbar_hover,
        toolbar_pressed,
        tab_hover,
        tab_drag,
        show_line_numbers,
    )) = with_cell(|c| {
        c.state.as_ref().map(|s| {
            // **注意**：这只是「主线程**请求过**重画哪几块」。
            // 真正要画的区域还要并上 `BeginPaint` 给的失效矩形 ——
            // 见下面的 `DirtyRegion::for_paint_rect` 与它文档里那条真 bug。
            (
                s.status.clone(),
                s.viewport.rows.clone(),
                s.viewport.top_line,
                s.total_lines,
                s.x_offset,
                s.viewport.columns,
                s.caret_on,
                s.search_bar.is_some(),
                s.convert.as_ref().map(|c| (c.percent, c.paused)),
                s.message.clone(),
                s.pending,
                // **P6（重做）**：关窗对话框**不再**占正文区顶部那条通道 —— 它有
                // 自己的绘制路径（居中卡片 + 三个按钮）。这条链因此只剩三档：
                // 备份提示 > `Ctrl+G` 输入条 > 搜索条，与
                // `tabbar::TopChannel::ORDER` 一一对应。
                //
                // 历史：P6 最初把关窗提示条排在这条链的最前面，于是标签栏要让位；
                // 用户说「不是在上面显示一个提示，而是弹出对话框」之后，「谁占着
                // 顶部那一条」这个问题里就没有它了。
                s.backup_notice
                    .clone()
                    .or_else(|| s.prompt.as_ref().map(|p| p.display.clone()))
                    // **P7**：搜索条排在最后（备份提示 > 输入条 > 搜索条）。
                    //
                    // **批次 1.2**：这个顺序现在是 `tabbar::TopChannel::ORDER` 的
                    // **复制品** —— `refresh_tabs` 用那张表决定标签栏让不让位，两处
                    // 若分叉就会画出「输入条与标签栏同时出现在 y=0」。所以这里
                    // 保留 `.or_else()` 链（它是取文字的**唯一**方式），而顺序由
                    // `promotion_order_is_the_contract` 单测钉住 —— 它断言那张
                    // 枚举的顺序，而下面这条链的注释指向它。
                    .or_else(|| s.search_bar.as_ref().map(|b| b.display.clone())),
                s.caret_px,
                s.extra_caret_px.clone(),
                s.selection_rows.clone(),
                // **P8**：颜色区间。clone 是必要的：绘制在锁外进行，而
                // `AppState::colours` 每帧都可能被下一帧重写。26 行的区间表
                // 总量是「几个 `SmallVec` 级」的大小（一屏几十个 `Run`），
                // 实测 clone 成本 < 1 µs。
                s.colours.clone(),
                // **批次 0.4**：主题是 `Copy` 的 1 字节下标，clone 就是一次复制。
                // 在这里取（锁内）而不是锁外读全局：与别的字段同一条纪律 ——
                // `paint` 的输入必须来自**同一次**加锁，否则一帧里可能画两种主题。
                s.theme,
                // **批次 1.2**：标签栏的绘制镜像（见 `AppState::tabs`）。
                // 与别的字段**同一次加锁**取 —— 否则一帧里可能画出「3 个标签 +
                // 第 2 个是活动的」这种来自两个不同时刻的组合。
                s.tabs.clone(),
                // **批次 2.1**：文件树侧边栏的绘制镜像（同一条纪律）。
                s.tree.clone(),
                // **批次 2.2**：快速打开浮层的绘制镜像（同一条纪律）。
                s.quick.clone(),
                // **批次 3.2**：项目搜索结果列表的绘制镜像（同一条纪律）。
                // 它只装一屏 —— 见 `AppState::results` 的文档。
                s.results.clone(),
                // **批次 4.1**：大纲侧栏的绘制镜像（同一条纪律，也只装一屏）。
                s.outline.clone(),
                // **批次 4.3**：预览的绘制镜像（同一条纪律，也只装一屏）。
                s.preview.clone(),
                // **P1**：设置页的绘制镜像（同一条纪律，也只装一屏）。
                s.settings.clone(),
                // **P6（重做）**：关窗对话框的绘制镜像 —— 与别的字段**同一次加锁**取，
                // 否则一帧里可能画出「焦点在保存 + 悬停在不保存」这种来自两个时刻的组合。
                s.close_dialog.clone(),
                // **TSF**：正在合成的串（同一次加锁取，否则一帧里可能画出两段不同的拼音）。
                s.composing.clone(),
                // **阶段六批次 3**：菜单层状态（Copy，五个字段）。
                s.menu,
                // **阶段六批次 4**：工具栏读的最新可用态 + 完整路径。
                s.toolbar_ctx,
                s.toolbar_path.clone(),
                s.toolbar_hover,
                s.toolbar_pressed,
                s.tab_hover,
                s.tab_drag,
                s.show_line_numbers,
            )
        })
    }) else {
        return;
    };
    // 主题的**颜色表**在这里展开一次（`ThemeName → Theme` 是一次数组下标 +
    // 一次 48 字节 memcpy）。`Frame::theme` 拿的是它的引用，整帧不再查表。
    let theme = theme.theme();
    // **E17**：搜索条按钮几何（只在搜索条开着时画/命中）。
    let search_buttons = if search_bar_open {
        let left = tree_panel
            .as_ref()
            .map(|p| p.layout.right_edge())
            .unwrap_or(0);
        search_button_layout(
            left,
            w,
            chrome_body_top(hwnd),
            view::scaled_prompt_height(scale),
            scale,
        )
    } else {
        Vec::new()
    };
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.search_buttons = search_buttons.clone();
        }
    });
    // **D02**：本屏可见行的最大列数（水平滚动条比例与拖动映射用）。
    let scroll_columns = if with_cell(|c| {
        c.state
            .as_ref()
            .is_some_and(|s| s.viewport.wrap.is_some())
    }) {
        0
    } else {
        rows.iter()
            .map(|r| r.line.unit_count() as u32)
            .max()
            .unwrap_or(0)
    };
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.scroll_columns = scroll_columns;
        }
    });
    // ── ①.5 批次 1.2：标签栏的几何按**这一帧**的客户区宽度算 ──────────────
    //
    // # 为什么在这里算（而不是在 `refresh_tabs` 里）
    //
    // 因为只有这里同时握着三样东西：**当前**客户区宽度（`w`）、这一帧的
    // 标签内容（`AppState::tabs`）、以及「顶部通道被谁占着」（同样是
    // `AppState` 的四个 `Option`）。`refresh_tabs` 在 `WM_SIZE` 之后那一刻
    // 可能还没被调用到（用户拖着窗口边、主线程没取到任何消息），那时若布局是
    // 旧宽度算的，标签栏就会停在旧位置 —— 而每帧重算让它不可能落后。
    //
    // # 代价
    //
    // `tabbar::layout` 里是一次除法 + 一个 N 次循环（N ≤ 5），外加一次
    // `Vec` 分配（`slots`）。滚动帧的预算 8 ms，实测这一段在 µs 以下。
    // 为了省它而引入「宽度变了没有」的缓存，换来的是又一处必须与 `WM_SIZE`
    // 保持同步的状态 —— 那份复杂度不值得。
    // ── 批次 2.1：侧边栏的左缘就是其余一切内容的左缘 ────────────────────
    //
    // 这是本批次唯一一处「侧边栏影响别人」的接线：标签栏、顶部通道、正文、
    // 行号槽全部从 `tab_left` 起画。**判据只有 `TreeLayout::right_edge()` 一处**，
    // 它关着时返回 0 —— 于是侧边栏关着的那一帧与 2.1 之前逐字节相同。
    let tab_left = tree_panel
        .as_ref()
        .map(|p| p.layout.right_edge())
        // **批次 4.1**：大纲占同一条通道（三选一），所以它也算进这个左缘。
        // 两者同时非 `None` 在结构上不可能（`hide_other_sidebars`），`.max()` 只是
        // 让「万一」变成一个确定的答案，而不是一个 0。
        .unwrap_or(0)
        .max(
            outline_panel
                .as_ref()
                .map(|p| p.layout.right_edge())
                .unwrap_or(0),
        )
        .max(
            results_panel
                .as_ref()
                .and_then(|p| p.layout.panel)
                .map(|p| p.right)
                .unwrap_or(0),
        )
        .max(0)
        .min(w);
    let tabs_frame = tabs.as_ref().map(|strip| {
        // 顶部通道被占 ⇒ `layout` 返回空布局 ⇒ `is_visible()` 为假 ⇒ 不画。
        // 「谁赢」的判据只有 `tabbar::TopChannel::winner` 一处（它读的是
        // `AppState` 当前的那三个 `Option`，与 `prompt` 那条 `.or_else()` 链同源）。
        //
        // **P6 重做**：关窗对话框**不在**这张表里 —— 它画在正文区正中，不与标签栏
        // 争同一块像素（见 `crate::close` 的模块文档）。
        let top = crate::tabbar::TopChannel::winner(
            with_cell(|c| {
                c.state
                    .as_ref()
                    .is_some_and(|s| s.backup_notice.is_some())
            }),
            // **批次 2.2**：快速打开**借用** `Prompt` 那一档（见 `quickopen` 模块
            // 文档「浮层的层级」）：它的输入条与 `Ctrl+G` 的输入条是同一个矩形、
            // 同一个绘制函数，所以「谁占着顶部那一行」的答案也应当相同。
            // 两者互斥由 `key_ops` 保证（快速打开开着时 `Ctrl+G` 被吞掉）。
            with_cell(|c| {
                c.state
                    .as_ref()
                    .is_some_and(|s| s.prompt.is_some() || s.quick.is_some())
            }),
            search_open(),
        );
        // 标题转成 `&str` 只为算宽度 —— `layout` 只数个数，不看内容。
        // 所以喂 N 个空串就够（它用 `n = titles.len()`）。
        let stub: Vec<String> = vec![String::new(); strip.titles.len()];
        // **批次 2.1**：标签栏只排在侧边栏**右侧**（见 `view::Frame::left_edge`）。
        // `tabbar::layout` 拿到的是「它可用的宽度」而不是客户区宽度 ——
        // 于是侧边栏开着时标签不会被排到树底下。`tab_left == 0` 时
        // `w - 0 == w`，与 2.1 之前逐字节相同。
        // **批次 4.3**：标签栏的右缘也要扣掉预览 —— 预览占着右边那一列的全高
        // （含标签栏那一条的水平范围？**不**：预览从 `y = 0` 开始铺到底，所以标签栏
        // 必须先让出它的宽度）。这与「侧边栏压左缘」是同一件事的两个方向。
        let tab_right = preview_panel
            .as_ref()
            .and_then(|p| p.panel)
            .map(|p| p.left)
            .unwrap_or(w)
            .max(tab_left)
            .min(w);
        let layout = crate::tabbar::layout(
            &stub,
            (tab_right - tab_left).max(0),
            scale,
            top,
        );
        view::TabStrip {
            layout,
            titles: strip.titles.clone(),
            active: strip.active,
            dirty: strip.dirty.clone(),
            hover: tab_hover,
            drag: None,
        }
    });
    // 把这一帧的几何写回去 —— 点击命中测试读它（`tabs_last_layout`），
    // 于是「点到的位置」与「看到的位置」用的是**同一个**值。
    if let Some(strip) = &tabs_frame {
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.tabs_last_layout = strip.layout.clone();
            }
        });
    }

    // ── ①.7 阶段六批次 1：窗口 chrome 的几何与内容 ──────────────────────
    //
    // # 三件事在这里一次算完
    //
    // ① 模式（`chrome_mode`）决定「哪几条带在画」；
    // ② `chrome::layout` 按**这一帧**的客户区宽高算出九个矩形 —— 唯一几何；
    // ③ 标题行里放什么：≥2 个文档放标签槽位，**1 个文档放「活动标题单元」**
    //    （你拍板的决策，PLAN §2.3.1）。
    //
    // # 与 `tabs_frame` 的互斥
    //
    // `chrome.is_some()` 时标签在标题行里，`tabs_frame` 必须是 `None` ——
    // 否则同一批标签会被画两遍（一遍在标题行、一遍在正文区顶部）。
    // 所以下面 `Frame::tabs` 的赋值要跟着改（见那里的三元表达式）。
    let (chrome_mode, maximized, hover_button) = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| (s.chrome_mode, s.window_maximized, s.hover_chrome_button))
            .unwrap_or((crate::chrome_mode::ChromeMode::Classic, false, None))
    });
    let chrome_frame = if chrome_mode == crate::chrome_mode::ChromeMode::Classic {
        None
    } else {
        // 标签数决定要不要给溢出钮留位置。`tabbar::layout` 会告诉我们「放不下」，
        // 但那是**内容层**的判断，这里只需要「有没有溢出」这个布尔。
        let n_docs = tabs.as_ref().map(|t| t.titles.len()).unwrap_or(0);
        let has_overflow = n_docs > 1 && {
            // 用同一个可用宽度问一次「挤不挤得下」：`tabbar::layout` 在放不下时
            // 返回的 `slots` 会少 —— 所以「slots 数 < 文档数」就是溢出的判据。
            let margin = (crate::chrome::TABS_MARGIN as f32 * scale).round() as i32;
            let avail = (w - margin * 2 - (crate::chrome::WINDOW_BUTTON_W as f32 * scale).round() as i32 * 3)
                .max(0);
            let stub: Vec<String> = vec![String::new(); n_docs];
            let probe = crate::tabbar::layout(&stub, avail, scale, None);
            probe.slots.len() < n_docs
        };
        let rects = crate::chrome::layout(
            w,
            h,
            scale,
            chrome_mode.rows(),
            has_overflow,
            view::scaled_status_bar_height(scale),
        );
        // ── 阶段六批次 3：菜单栏与弹出层 ────────────────────────────────
        //
        // 菜单栏的几何每帧按当前客户区宽度重算（六个等宽项），弹出层按**冻结**的
        // 上下文算行内容。两者都写回 `AppState` 供命中测试读 —— 与标签栏同一条
        // 「画在哪 = 点在哪」纪律。
        let menu_layout = crate::menu::bar_layout(rects.menu, scale);
        let menu_strip = (!rects.menu.is_empty()).then(|| view::MenuBarStrip {
            layout: menu_layout.clone(),
            selected: match menu_state.focus {
                crate::menu::Focus::MenuBar => Some(menu_state.bar_selected),
                crate::menu::Focus::Popup(i) => Some(i),
                crate::menu::Focus::Document => None,
            },
            open: match menu_state.focus {
                crate::menu::Focus::Popup(i) => Some(i),
                _ => None,
            },
            hover: menu_state.hover_bar,
        });
        let popup_strip = match menu_state.focus {
            crate::menu::Focus::Popup(i) if !rects.menu.is_empty() || i >= crate::menu::MENUS.len() => {
                let ctx = menu_state.freeze.unwrap_or_default();
                let rows = match i {
                    crate::menu::TAB_CONTEXT_MENU => crate::menu::tab_context_rows(&ctx),
                    crate::menu::TAB_LIST_MENU => {
                        tab_list_rows_from_state(menu_state.tab_list_start)
                    }
                    _ => crate::menu::rows(i, &ctx),
                };
                let anchor = menu_state.tab_anchor.unwrap_or_else(|| {
                    menu_layout
                        .items
                        .get(i)
                        .map(|item| item.rect)
                        .unwrap_or_default()
                });
                let client = crate::chrome::Rect {
                    left: 0,
                    top: 0,
                    right: w,
                    bottom: h,
                };
                let layout = crate::menu::popup_layout(anchor, &rows, client, scale);
                Some(view::PopupStrip {
                    layout,
                    rows,
                    highlighted: menu_state.highlighted,
                    hover_row: menu_state.hover_row,
                })
            }
            _ => None,
        };
        // **阶段六批次 4**：工具栏几何 + 每个按钮的可用 / 勾选态。
        //
        // 几何只依赖 rects.toolbar / scale / has_doc；可用态读 `toolbar_ctx`
        // （`ScrollOp` 执行完由 `publish_toolbar_ctx` 更新）。两者在同一帧里取，
        // 所以「按钮画成灰色但它其实可用」这种中间帧不存在。
        let toolbar_layout = crate::toolbar::layout(rects.toolbar, scale, toolbar_ctx.has_doc);
        let toolbar_enabled: [bool; crate::toolbar::BUTTONS.len()] =
            std::array::from_fn(|i| {
                crate::commands::enabled(crate::toolbar::BUTTONS[i].command, &toolbar_ctx)
            });
        let toolbar_checked: [bool; crate::toolbar::BUTTONS.len()] =
            std::array::from_fn(|i| {
                crate::commands::checked(crate::toolbar::BUTTONS[i].command, &toolbar_ctx)
            });
        let toolbar_strip = (!rects.toolbar.is_empty()).then(|| view::ToolbarStrip {
            layout: toolbar_layout,
            hover: toolbar_hover,
            pressed: toolbar_pressed,
            enabled: toolbar_enabled,
            checked: toolbar_checked,
            path: toolbar_path.filter(|_| toolbar_ctx.has_doc),
        });
        // 标题行里的内容：多文档 → 标签槽位；单文档 → 活动标题单元。
        let (tab_strip, single) = match tabs.as_ref() {
            Some(strip) if crate::tabbar::shows_tab_strip(strip.titles.len()) => {
                let stub: Vec<String> = vec![String::new(); strip.titles.len()];
                // **FR-8.3.10**：把活动标签传进去，于是「切到被挤掉的标签」时
                // 标签区会滚动到让它可见（classic 那条路径不滚动）。
                let layout = crate::tabbar::layout_in_active_with_single(
                    &rects.tabs,
                    &stub,
                    scale,
                    strip.active,
                    strip.titles.len() == 1 && crate::tabbar::show_single(),
                );
                (
                    Some(view::TabStrip {
                        layout,
                        titles: strip.titles.clone(),
                        active: strip.active,
                        dirty: strip.dirty.clone(),
                        hover: tab_hover,
                        drag: tab_drag,
                    }),
                    None,
                )
            }
            Some(strip) => (None, strip.titles.first().cloned()),
            None => (None, None),
        };
        let dirty = tabs
            .as_ref()
            .map(|t| t.dirty.first().copied().unwrap_or(false))
            .unwrap_or(false);
        Some(view::ChromeBand {
            rects,
            tabs: tab_strip,
            single_title: single,
            dirty,
            hover_button,
            maximized,
            menu: menu_strip,
            popup: popup_strip,
            toolbar: toolbar_strip,
        })
    };
    // ── ①.8 **修复（最大化后残留旧画面）**：本帧真正要画的区域 ─────────────
    //
    // `pending_dirty` 只是「主线程请求过哪几块」；`paint_rect` 是系统这一次
    // **要求**我们画的那一块（`BeginPaint` 的 `ps.rcPaint`）。两者取并集，
    // 于是「消息队列里排着一个更早的窄请求」不会把整窗失效区画成半屏。
    //
    // 场景（真窗口实测的因果）：`WM_SIZE` 末尾 `InvalidateRect(None)` 之后，
    // 一条 `WM_MOUSEMOVE` 的 hover 把 `pending` 改成 `title_only` 并同步重绘；
    // 旧实现只画标题行，而 `EndPaint` 把整窗失效区标记为已处理 —— 正文与
    // 状态栏停在旧窗口尺寸上，直到下一次整窗失效才「闪一下」恢复。
    let dirty = DirtyRegion::for_paint_rect(
        pending_dirty,
        chrome_frame.as_ref().map(|band| &band.rects),
        w,
        h,
        view::scaled_status_bar_height(scale),
        paint_rect,
    );
    // 写回这一帧的几何（命中测试与 `invalidate` 读它）。
    if let Some(band) = &chrome_frame {
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.chrome = band.rects;
                // **阶段六批次 3**：菜单栏 / 弹出层的几何也写回（命中读它）。
                // 菜单关着时 `popup_last_layout` 被清成默认值 —— 于是「菜单刚关、
                // 下一次点击」不会被一个已经不在屏幕上的旧弹出层截走。
                s.menu_bar_last_layout = band
                    .menu
                    .as_ref()
                    .map(|m| m.layout.clone())
                    .unwrap_or_default();
                s.popup_last_layout = band
                    .popup
                    .as_ref()
                    .map(|p| p.layout.clone())
                    .unwrap_or_default();
                // **阶段六批次 4**：工具栏几何也写回（窗口过程 / 命中读它）。
                s.toolbar_last_layout = band
                    .toolbar
                    .as_ref()
                    .map(|t| t.layout.clone())
                    .unwrap_or_default();
                // **标签的几何也要写回**：`chrome_click` 里的 `Tabs` 分支用
                // `tabs_last_layout` + `tabbar::hit_test`（与 classic 同一条路）。
                // chrome 开着时那份布局是**标题行里的**（含 `first` 滚动偏移）——
                // 不写的话，点第 0 个槽位会切到标签 0 而不是它真正代表的那一个。
                if let Some(strip) = &band.tabs {
                    s.tabs_last_layout = strip.layout.clone();
                } else if band.single_title.is_some() {
                    // **阶段六批次 2**：单文档没有槽位，但标题单元有一个关闭格。
                    // 命中测试需要这份「只有 close、没有 slots」的布局。
                    let close = crate::tabbar::single_close_rect(
                        &band.rects.tabs,
                        scale,
                    );
                    s.tabs_last_layout = crate::tabbar::TabLayout {
                        slots: Vec::new(),
                        close: vec![close],
                        bar: Some(crate::tabbar::TabRect {
                            left: band.rects.tabs.left,
                            top: band.rects.tabs.top,
                            right: band.rects.tabs.right,
                            bottom: band.rects.tabs.bottom,
                        }),
                        first: 0,
                    };
                } else {
                    s.tabs_last_layout = crate::tabbar::TabLayout::default();
                }
            }
        });
    }
    // **批次 2.1**：同一件事对侧边栏做一遍 —— 点击命中读的是这一份
    // （**上一帧真的画出去**的那份，见 `AppState::tree_last_layout`）。
    if let Some(panel) = &tree_panel {
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.tree_last_layout = panel.layout.clone();
            }
        });
    }
    // **批次 2.2**：两件事一起写回（同一次加锁）：
    // ① 客户区尺寸 —— `refresh_quick` 在主线程算浮层几何要用它；
    // ② 浮层的几何 —— 点击命中读的是**上一帧真的画出去**的那一份。
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.client_w_for_quick = w;
            s.client_h_for_quick = h;
            if let Some(panel) = &quick_panel {
                s.quick_last_layout = panel.layout.clone();
            }
            // **批次 3.2**：结果列表同理 —— 点击命中读的是「上一帧真的画出去」
            // 那一份几何（与 `tabs_last_layout` / `tree_last_layout` 同一条纪律）。
            if let Some(panel) = &results_panel {
                s.results_last_layout = panel.layout.clone();
            }
            // **批次 4.1**：大纲同理 —— 命中读的是「上一帧真的画出去」那一份几何。
            if let Some(panel) = &outline_panel {
                s.outline_last_layout = panel.layout.clone();
            }
            // **批次 4.3**：预览同理 —— 滚轮的命中读的是「上一帧真的画出去」那一份。
            if let Some(panel) = &preview_panel {
                s.preview_last_layout = crate::preview::Layout {
                    panel: panel.panel,
                    ..crate::preview::Layout::default()
                };
            }
            // **P1**：设置页同理 —— 点击/滚轮的命中读的是「上一帧真的画出去」
            // 那一份几何（`settings_last_layout`）。它同时是**关闭时**要清掉的
            // 那份：不清就会留下一个看不见但点得到的矩形。
            if let Some(panel) = &settings_panel {
                s.settings_last_layout = panel.layout.clone();
            }
        }
    });
    // ── **P6（重做）**：关窗对话框的几何按**这一帧**的正文区算 ─────────────
    //
    // # 为什么每帧重算（而不是打开时算一次）
    //
    // 窗口可能在对话框开着的时候被拖动 / 缩放（`WM_SIZE` 后 `paint` 会重跑）。
    // 若几何是打开那一刻算的，用户把一个窄窗口拉宽之后会看到卡片停在原来的位置，
    // 而鼠标点的却是**新**位置 —— 那不是"看起来不居中"，而是"点不中"。
    //
    // # 为什么写回 `AppState` 的是同一份
    //
    // `Dialog::layout` 既是**画的输入**也是**命中测试的输入**（`WM_LBUTTONDOWN` /
    // `WM_MOUSEMOVE` 只认它）。写回一次、用两处，于是两者不可能分叉。
    let mut close_dialog = close_dialog;
    if let Some(dialog) = close_dialog.as_mut() {
        let body_top = chrome_body_top(hwnd);
        let body_right = preview_panel
            .as_ref()
            .and_then(|p| p.panel)
            .map(|p| p.left)
            .unwrap_or(w)
            .max(tab_left)
            .min(w);
        let body = crate::chrome::Rect {
            left: tab_left,
            top: body_top,
            right: body_right,
            bottom: (h - view::scaled_status_bar_height(scale)).max(body_top),
        };
        dialog.layout = crate::close::layout(body, scale);
        // 诊断（`PDC_DEBUG_DIALOG=1`）：这一帧用的正文区、缩放与卡片矩形。
        // 截图脚本靠它核对「卡片真的居中」（`research/gui-mode/shot-close-dialog.ps1`）。
        if std::env::var_os("PDC_DEBUG_DIALOG").is_some() {
            eprintln!(
                "dialog: client={}x{} scale={} body=({},{})-({},{}) panel=({},{})-({},{})",
                w,
                h,
                scale,
                body.left,
                body.top,
                body.right,
                body.bottom,
                dialog.layout.panel.left,
                dialog.layout.panel.top,
                dialog.layout.panel.right,
                dialog.layout.panel.bottom
            );
        }
        let layout = dialog.layout;
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                if let Some(live) = s.close_dialog.as_mut() {
                    live.layout = layout;
                }
            }
        });
    }
    let frame = Frame {
        status: &status,
        rows: &rows,
        top_line,
        show_line_numbers,
        show_status_bar: view::show_status_bar(),
        scrollbar_width: view::scrollbar_width(),
        font: view::font_metrics(),
        scroll_total: total_lines,
        x_offset: x_offset,
        scroll_columns: scroll_columns,
        visible_columns: visible_columns,
        message: message.as_deref(),
        // **P4b**：光标位置由 `caret::caret_rect` 算好放在 `caret_px` 里
        // （相对正文区左上角，含行号槽与内边距）。`caret_row`/`caret_col`
        // 从 R3 起就是「当前行高亮带」的输入，现在它们由同一个矩形导出 ——
        // 两套坐标不可能再各自漂移。
        search_buttons: &search_buttons,
        convert: convert_state,
        caret_col: caret_px.map(|(x, _, _, _)| x.max(0) as u32).unwrap_or(0),
        caret_on: caret_on,
        caret_row: caret_px
            .map(|(_, y, _, h)| ((y / h.max(1)).max(0)) as u32)
            .unwrap_or(0),
        dirty,
        prompt: prompt.as_deref(),
        // **P6（重做）**：对话框（`None` = 这一帧没有对话框）。几何已经在上面
        // 按本帧正文区算好并写回 `AppState`，`view` 只照抄。
        dialog: close_dialog.as_ref(),
        selection_rows: &selection_rows,
        caret_rect: caret_px,
        extra_caret_rects: &extra_caret_px,
        // **TSF**：合成串（None = 没在合成）。坐标由 caret_rect 给，这一层只画。
        composing: composing.as_deref(),
        // **P8**：这一屏的颜色区间（与 `rows` 平行，见 `Frame::colours`）。
        colours: &colours,
        // **批次 0.4**：整套主题（语法色 + 界面色）。绘制层只认它，
        // 所以 `view.rs` 里那 11 个颜色常量改成运行时取值之后，
        // 「换主题」在绘制路径上没有增加任何分支。
        theme: &theme,
        // **批次 1.2**：标签栏。`None` = 这一帧不画（只有一个文档 / 顶部通道被占）。
        //
        // **阶段六批次 1**：chrome 开着时**恒 `None`** —— 那时标签在标题行里
        // （`chrome_frame.tabs`），把它同时填在这里会让同一批标签被画两遍。
        // 见 `view::Frame::chrome` 的文档「同一个标签列表，两种画法」。
        tabs: if chrome_frame.is_some() {
            None
        } else {
            tabs_frame.as_ref()
        },
        // **批次 2.1**：文件树侧边栏（`None` = 不画）与「其余内容的左缘」。
        // 侧边栏关着时 `tree` 是 `None`、`left_edge` 是 0 —— 绘制路径
        // 与 2.1 之前逐字节相同（见 `view::Frame::tree` 的文档）。
        tree: tree_panel.as_ref(),
        left_edge: tab_left,
        // **批次 2.2**：快速打开浮层。`None` = 不画；浮层开着时 `prompt` 已经是
        // `None`（见上面那条 `.or_else()` 链 —— 快速打开的输入条带在自己身上）。
        quick: quick_panel.as_ref(),
        // **批次 3.2**：项目搜索结果列表（`None` = 不画）。它与 `tree` 互斥
        // （同一个垂直通道），由 `open_results` / `toggle_sidebar` 保证 ——
        // 所以这一帧最多只有一个非 `None`，`left_edge` 仍然只有一个来源。
        results: results_panel.as_ref(),
        // **批次 4.1**：Markdown 大纲侧栏（`None` = 不画）。它与 `tree` / `results`
        // **同一条垂直通道、三选一**，由 `hide_other_sidebars` 一个函数保证 ——
        // 所以这一帧最多只有一个非 `None`，`left_edge` 仍然只有一个来源。
        outline: outline_panel.as_ref(),
        // **批次 4.3**：Markdown 自绘预览（`None` = 不画）。它占**右边**那一列，
        // 与左边那条侧栏通道**结构上不相交**（见 `view::Frame::preview` 的文档）——
        // 于是它可以与大纲 / 文件树 / 结果列表同时开着，`left_edge` 仍然只有一个来源。
        preview: preview_panel.as_ref(),
        // **P1**：设置页（`None` = 不画）。
        settings: settings_panel.as_ref(),
        // **阶段六批次 1**：窗口 chrome（`None` = `--chrome=classic`，今天那条路径）。
        chrome: chrome_frame.as_ref(),
    };
    // ── R5：滚动帧计时（只在 `PDC_DEBUG_SCROLL=1` 时记）────────────────
    //
    // 热路径上不能无条件取时钟：`QueryPerformanceCounter` 一次几十纳秒，
    // 而一帧的预算是 8 ms —— 万分之一，但「调试开关存在」这件事本身就该是免费的。
    // 所以整个计时块被一个 env 判断包住，判断结果缓存在 `OnceLock` 里。
    let timing = scroll_debug();
    let t0 = timing.then(std::time::Instant::now);
    let drawn = view::draw_frame(hdc, w, h, scale, &frame);
    let elapsed_us = t0.map(|t| t.elapsed().as_micros() as u64).unwrap_or(0);
    let Ok(stats) = drawn else {
        return;
    };
    // **D01**：把这一帧画出去的滚动条几何留给命中/拖动。
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.scrollbar_last = stats.scrollbar;
            s.hscrollbar_last = stats.hscrollbar;
            s.status_segments = stats
                .status_segments
                .iter()
                .map(|(l, r, t)| {
                    (
                        crate::chrome::Rect {
                            left: *l,
                            top: h - stats.status_bar_height,
                            right: *r,
                            bottom: h,
                        },
                        t.clone(),
                    )
                })
                .collect();
        }
    });
    // **批次 1.3（FR-2.6 后半）**：把输入法的合成串 / 候选窗口贴到光标处。
    //
    // # 为什么在 `paint` 里做，而不是在每次按键之后
    //
    // 光标位置 `caret_px` 只在重排之后才更新，而「贴到光标处」需要的正是它。
    // `paint` 是**唯一**一处既拿到 `caret_px`、又刚刚画完一帧的地方 —— 在别处
    // 调就要么拿不到最新光标、要么在光标还没动时多调一次 IMM。
    //
    // # 修复（输入法合成串一直闪）：只在位置**变了**时调
    //
    // 旧实现每帧都调 `ImmSetCompositionWindow` + `ImmSetCandidateWindow`。
    // 输入法收到之后会**重画**合成串与候选列表 —— 而光标闪烁是 530 ms 一帧，
    // 于是合成串每半秒被重摆重画一次，用户看到的就是「拼音一直在闪、打不了字」。
    // 现在用 `AppState::ime_point` 记住上一次给的点：没变就一次 IMM 都不调。
    //
    // # 坐标原点的两件事
    //
    // `caret_px` 是**客户区**坐标（`caret_pixel` 已经加了行号槽 / 内边距 / 顶边距），
    // 但它**不含标签栏高度**（那是 `draw_frame` 内部才减的 `tab_h`）。标签栏开着时
    // 正文整体下移了 `stats.tab_bar_height`，所以这里把 y 补上它 —— 否则候选框会
    // 比光标高出一条标签栏。
    if let Some(caret) = caret_px {
        // **阶段六批次 1**：chrome 开着时正文从 `body.top` 起（三行 chrome 的高度），
        // classic 时还是 `tab_bar_height`（标签栏那一条）。两者都是「光标上方被占掉
        // 多少像素」，所以用同一个加法 —— 只是那个数的来源随模式变。
        let above = if stats.chrome_h > 0 {
            stats.chrome_h
        } else {
            stats.tab_bar_height
        };
        let shifted = (caret.0, caret.1 + above, caret.2, caret.3);
        // **TSF**：这一帧的光标矩形（客户区坐标）写回 `AppState` —— TSF 的
        // `GetTextExt` 在任意回调里读它（它不允许重排一屏去算光标，见字段文档）。
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.caret_client = Some(shifted);
            }
        });
        if let Some(point) = crate::ime::composition_point(Some(shifted), (0, 0)) {
            // 先问「变了没有」，并在**同一次加锁**里写回新值 —— 分两次加锁会让
            // 「比较」与「记录」之间插进别的帧，于是同一点被设置两遍。
            let changed = with_cell(|c| {
                c.state.as_mut().is_some_and(|s| {
                    if s.ime_point == Some(point) {
                        false
                    } else {
                        s.ime_point = Some(point);
                        true
                    }
                })
            });
            if changed {
                crate::ime::place_at_caret(hwnd, point);
            }
        }
    }
    // **批次 1.2**：`PDC_DEBUG_TABS=1` 时打一行「标签栏这一帧到底画了什么」。
    //
    // # 为什么需要它（而不是「看一眼截图就够了」）
    //
    // 标签栏的正确性有一半是**像素**（它在哪、多高、几个、哪个是活动的），而
    // 单测只能验到「交给绘制层的数据对不对」（`refresh_tabs` 的输出）与
    // 「绘制层算的几何对不对」（`tabbar::layout`）。两者之间的那一步 ——
    // `paint` 真的把 `TabStrip` 传给 `draw_frame`、且 `stats` 真的记下了
    // 画出的个数 —— 在无屏幕环境里只能靠一行日志证明。
    //
    // 与 `PDC_DEBUG_THEME` / `PDC_DEBUG_SIZE` 同一个形状：一次环境变量查询
    // （缓存成 `OnceLock`），热路径上是一个 `bool` 读。
    if tabs_debug() {
        match frame.tabs {
            Some(strip) => eprintln!(
                "tabs: drawn={} slots={} active={:?} bar_h={} widths={:?} dirty={:?}",
                stats.tabs_drawn,
                strip.layout.slots.len(),
                strip.active,
                stats.tab_bar_height,
                strip.layout.slots.iter().map(|s| s.width()).collect::<Vec<_>>(),
                strip.dirty,
            ),
            None => eprintln!("tabs: drawn=0 (这一帧不画标签栏)"),
        }
    }
    if tree_debug() {
        match frame.tree {
            Some(panel) => eprintln!(
                "tree: rows_drawn={} panel_w={} first_row={} expanded={:?}",
                stats.tree_rows_drawn,
                stats.tree_panel_width,
                panel.layout.first_row,
                panel.expanded,
            ),
            None => eprintln!("tree: rows_drawn=0 (这一帧不画侧边栏)"),
        }
        // 同时报一次「本进程真的读过几个目录」—— 那是「启动零目录读取」这条
        // 验收在**运行期**的证据（`open` 之前它必须还是 0）。
        eprintln!("tree: fs_reads={}", crate::filetree::fs_reads());
    }
    // **批次 3.2**：`PDC_DEBUG_RESULTS=1` 时打一行「结果列表这一帧到底画了什么」。
    //
    // # 为什么需要它（而不是「看一眼截图就够了」）
    //
    // 任务书要求「列表本身要虚拟化 —— 只画可见那几十行」。单测那一条数的是
    // **格式化次数**（`results::ROWS_BUILT`）；而她在这里数的是**画出来的行数**
    // （`stats.results_rows_drawn`）。两者互为补充：一个证明「算了多少」，
    // 一个证明「画了多少」—— 而「只画可见行」这句话要的正是后者。
    if results_debug() {
        match frame.results {
            Some(panel) => eprintln!(
                "results: rows_drawn={} rows={} first_row={} selected={:?} state={:?}",
                stats.results_rows_drawn,
                panel.rows.len(),
                panel.layout.first_row,
                panel.selected,
                panel.state
            ),
            None => eprintln!("results: rows_drawn=0 (这一帧不画结果列表)"),
        }
    }    if timing {
        SCROLL_SAMPLES.with(|v| {
            let mut v = v.borrow_mut();
            if v.len() < 4096 {
                v.push(elapsed_us);
            }
        });
        // 单帧也打一行 stderr，这样「跑一次、看一行」就能确认冻结/滚动没有异常。
        eprintln!("scroll_frame {elapsed_us} us bytes={}", bytes_read_now());
    }

    let is_first = with_cell(|c| {
        let first = match c.state.as_mut() {
            Some(s) if !s.first_painted => {
                s.first_painted = true;
                true
            }
            _ => false,
        };
        if let Some(s) = c.state.as_mut() {
            // 画完之后清空待画集合：下一次请求重画时会重新置位。
            //
            // 不再记「上一帧画过什么」：本帧画了什么由 `frame.dirty`（= 请求 ∪
            // 系统失效区）决定，而下一帧若被系统要求重画，`ps.rcPaint` 会告诉我们。
            s.pending = DirtyRegion::none();
        }
        if first && c.first_stats.is_none() {
            c.first_stats = Some(stats.clone());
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

/// `PDC_DEBUG_SCROLL=1` 是否启用（结果缓存一次，热路径上只读一个 `bool`）。
fn scroll_debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("PDC_DEBUG_SCROLL").is_ok_and(|v| v == "1"))
}

/// **修复（最大化按钮点击无效）**：`PDC_DEBUG_NC=1` 时把窗口过程收到的
/// `WM_NC*` / 鼠标 / `WM_SYSCOMMAND` 消息写进 `PDC_DEBUG_FILE`（结果缓存一次）。
///
/// # 为什么需要它
///
/// 自绘标题栏的窗口控件走的是**非客户区**消息：`WM_NCHITTEST` 返回
/// `HTMAXBUTTON` 之后，系统发的是 `WM_NCLBUTTONDOWN` / `WM_NCLBUTTONUP`。
/// 这两条到底有没有来、`wParam` 里的命中码是多少，**只能靠日志**
/// —— 单元测试覆盖不到 Win32 的分派，而“点一下没反应”有两种完全不同的原因
/// （消息没来 / 消息来了但判定错了）。
///
/// 与 `PDC_DEBUG_TABS` / `PDC_DEBUG_SCROLL` 同一个形状：一次环境变量查询，
/// 热路径上是一个 `bool` 读。
fn nc_debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("PDC_DEBUG_NC").is_ok_and(|v| v == "1"))
}

/// `PDC_DEBUG_PAINT=1` 时把每一帧的裁剪矩形写进 `PDC_DEBUG_FILE`（结果缓存一次）。
///
/// 「重画面积」是「窗口一直在闪烁」这条修复的唯一判据，见 `paint` 里那段文档。
fn paint_debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("PDC_DEBUG_PAINT").is_ok_and(|v| v == "1"))
}

/// `PDC_DEBUG_NC` 开着时记一条窗口消息（只记与标题栏 / 鼠标有关的那一族）。
///
/// `WM_NCHITTEST` 会**逐像素**到达，把它也写进文件会把日志淹掉，所以它被排除
/// —— 需要时用 `click-verify` 那种「对指定点发一条」的探针单独问。
fn trace_msg(msg: u32, wparam: WPARAM) {
    if !nc_debug() {
        return;
    }
    let interesting = matches!(
        msg,
        WM_NCMOUSEMOVE
            | WM_NCLBUTTONDOWN
            | WM_NCLBUTTONUP
            | WM_NCMOUSELEAVE
            | WM_LBUTTONDOWN
            | WM_LBUTTONUP
            | WM_MOUSEMOVE
            | WM_SYSCOMMAND
            | WM_ACTIVATE
            | WM_SETCURSOR
    );
    if !interesting {
        return;
    }
    dbg_log(&format!("nc trace: msg=0x{msg:04X} wparam=0x{:X}", wparam.0));
}

/// `PDC_DEBUG_TABS=1` 是否启用（结果缓存一次）。
///
/// 见 `paint` 里那个 `if tabs_debug()` 块的文档：本会话看不到屏幕，所以
/// 「标签栏真的画出来了」这件事只能靠它给出可复跑的证据。
fn tabs_debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("PDC_DEBUG_TABS").is_ok_and(|v| v == "1"))
}

/// `PDC_DEBUG_TREE=1` 是否启用（结果缓存一次）。
///
/// # 为什么需要它
///
/// 本会话没有屏幕。文件树是否正确有一半是**像素**（面板多宽、行画在哪、
/// 缩进对不对），而单测只能验到「`filetree` 的几何算得对」与「`app` 喂给
/// 绘制层的数据对」。两者之间的那一步 —— `paint` 真的把 `TreePanel` 传给
/// `draw_frame`、`stats` 真的记下了画出的行数与面板宽 —— 只能靠一行日志。
///
/// 与 `PDC_DEBUG_TABS` 完全同一个形状（`OnceLock<bool>`，热路径上是一个
/// `bool` 读）。
fn tree_debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("PDC_DEBUG_TREE").is_ok_and(|v| v == "1"))
}

thread_local! {
    /// 本次会话累计的滚动帧耗时（只有 `PDC_DEBUG_SCROLL=1` 时才有内容）。
    ///
    /// 用 `thread_local` 而不是全局 `Mutex`：窗口过程只在主线程跑，
    /// 而 `Mutex` 在每帧都要加锁 —— 那是本模块最不该有的开销。
    static SCROLL_SAMPLES: std::cell::RefCell<Vec<u64>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// 当前视口最后一次读取的字节数（滚动帧诊断用）。
fn bytes_read_now() -> u32 {
    with_cell(|c| c.state.as_ref().map(|s| s.viewport.bytes_read).unwrap_or(0))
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

// ── R5：滚动 / 跳转 / 输入条 ──────────────────────────────────────────────

/// 滚轮一格几行（需求的取值）。设置页读它显示「滚轮一格 = 3 行」。
pub(crate) const DEFAULT_WHEEL_LINES: i32 = 3;

/// **P2**：滚轮一格滚几行（设置页可改；[`WindowRun::wheel_lines`] 的唯读法）。
///
/// 再夹一次范围：文件里的值可能被手改过（schema 只在**写**的时候校验，启动读
/// 时非法值已经回落默认），这里防的是 `run.wheel_lines` 被别处改坏。
fn wheel_lines_of(run: &WindowRun) -> i32 {
    run.wheel_lines.clamp(1, 20)
}

/// 首帧之前就要就位的运行时偏好（滚轮行数 / 光标闪烁 / 行号槽）。
#[derive(Debug, Clone)]
struct RuntimePrefs {
    wheel_lines: i32,
    caret_blink_ms: u32,
    show_line_numbers: bool,
    show_status_bar: bool,
    scrollbar_width: i32,
    font_size: i32,
    font_line_height: i32,
    font_family: &'static str,
    /// **P3**：新缓冲的默认保存格式（`save_encoding_target` / `save_eol_target`）。
    save: crate::save_format::SaveFormat,
    backup_on_exit: bool,
    backup_keep_days: u64,
    /// **P3**：保存前整理（去行尾空白 / 补最后换行）。
    cleanup: crate::save_format::Cleanup,
    /// **P3**：自动保存模式与延迟。
    autosave_mode: crate::save_format::AutoSave,
    autosave_ms: u32,
    /// **P4**：最近文件条数 / 切回窗口刷新文件树。
    recent_max: usize,
    tree_refresh_on_activate: bool,
    /// **P4**：新搜索默认值。
    search_defaults: projectdocs_core::search::SearchOptions,
    /// **P4**：标签关闭格模式。
    close_buttons: crate::tabbar::CloseButtons,
    sidebar_width: i32,
    preview_width: i32,
    preview_sync_scroll: bool,
    search_max_hits: usize,
    show_single: bool,
    max_visible_tabs: usize,
    remember_geometry: bool,
    restore_session: bool,
    results_context_lines: usize,
    project_max_files: usize,
    project_max_bytes_mb: usize,
    respect_gitignore: bool,
    outline_max_bytes_mb: usize,
    show_hidden: bool,
    keymap_custom: String,
    keymap_preset: &'static str,
}

impl Default for RuntimePrefs {
    fn default() -> Self {
        Self {
            wheel_lines: DEFAULT_WHEEL_LINES,
            caret_blink_ms: CARET_BLINK_MS,
            show_line_numbers: true,
            show_status_bar: true,
            scrollbar_width: crate::scrollbar::WIDTH,
            font_size: view::FontMetrics::DEFAULT.size_px,
            font_line_height: view::FontMetrics::DEFAULT.line_height_px,
            font_family: view::FontMetrics::DEFAULT.family,
            save: crate::save_format::SaveFormat {
                encoding: None,
                eol: None,
            },
            backup_on_exit: true,
            backup_keep_days: crate::recovery::STALE_DAYS,
            cleanup: crate::save_format::Cleanup {
                trim_trailing_ws: false,
                final_newline: false,
            },
            autosave_mode: crate::save_format::AutoSave::Off,
            autosave_ms: 1000,
            recent_max: crate::recent::MAX_ENTRIES,
            tree_refresh_on_activate: true,
            search_defaults: projectdocs_core::search::SearchOptions::default(),
            close_buttons: crate::tabbar::CloseButtons::Active,
            sidebar_width: crate::filetree::PANEL_WIDTH,
            preview_width: crate::preview::PANEL_WIDTH,
            preview_sync_scroll: true,
            search_max_hits: 1_000_000,
            show_single: false,
            max_visible_tabs: 20,
            remember_geometry: true,
            restore_session: false,
            results_context_lines: 0,
            project_max_files: crate::chain::MAX_FILES_SCANNED,
            project_max_bytes_mb: 1,
            respect_gitignore: true,
            outline_max_bytes_mb: 1,
            show_hidden: false,
            keymap_custom: String::new(),
            keymap_preset: "default",
        }
    }
}

/// `run_window` 装一次；之后只读。
///
/// # 为什么是进程级
///
/// `AppState::new` 在几个地方**惰性**创建（首帧、测试、`set_content`），它拿不到
/// `WindowRun`。而这两项在首帧之前就得是对的。装一次之后不再改：运行期的修改走
/// `AppState` 字段（设置页 P2 的 `apply_setting_live`），单测因此可以放心并行。
static RUNTIME_PREFS: std::sync::OnceLock<RuntimePrefs> = std::sync::OnceLock::new();

fn runtime_prefs() -> &'static RuntimePrefs {
    RUNTIME_PREFS.get_or_init(RuntimePrefs::default)
}

/// 从 `settings.txt` 读一次首帧前的偏好；读不到 / 非法 → 缺省值。
///
/// 这是**唯一**一处「启动时读设置」：计划允许「首帧前只读一个小文件」，而滚轮
/// 与光标闪烁若等到用户第一次按 `Ctrl+,` 才生效，就等于没接线。
fn startup_prefs() -> RuntimePrefs {
    let settings = crate::settings::load().unwrap_or_default();
    RuntimePrefs {
        wheel_lines: crate::settings_schema::int_or(
            &settings,
            "mouse_wheel_lines",
            DEFAULT_WHEEL_LINES,
        ),
        caret_blink_ms: crate::settings_schema::int_or(
            &settings,
            "caret_blink_ms",
            CARET_BLINK_MS as i32,
        )
        .max(1) as u32,
        show_line_numbers: crate::settings_schema::bool_or(&settings, "show_line_numbers", true),
        show_status_bar: crate::settings_schema::bool_or(&settings, "show_status_bar", true),
        scrollbar_width: crate::settings_schema::int_or(
            &settings,
            "scrollbar.width",
            crate::scrollbar::WIDTH,
        ),
        font_size: crate::settings_schema::int_or(
            &settings,
            "font.size",
            view::FontMetrics::DEFAULT.size_px,
        ),
        font_line_height: crate::settings_schema::int_or(
            &settings,
            "font.line_height",
            view::FontMetrics::DEFAULT.line_height_px,
        ),
        font_family: view::font_face(crate::settings_schema::enum_or(
            &settings,
            "font.family",
            "consolas",
        ))
        .unwrap_or(view::FontMetrics::DEFAULT.family),
        save: crate::save_format::defaults_from_settings(&settings),
        backup_on_exit: crate::settings_schema::bool_or(&settings, "backup_on_exit", true),
        backup_keep_days: crate::settings_schema::int_or(
            &settings,
            "backup_keep_days",
            crate::recovery::STALE_DAYS as i32,
        )
        .max(1) as u64,
        cleanup: crate::save_format::cleanup_from_settings(&settings),
        autosave_mode: crate::save_format::autosave_from_name(crate::settings_schema::enum_or(
            &settings,
            "auto_save",
            "off",
        )),
        autosave_ms: crate::settings_schema::int_or(&settings, "auto_save_ms", 1000).max(200) as u32,
        recent_max: crate::settings_schema::int_or(
            &settings,
            "recent.max",
            crate::recent::MAX_ENTRIES as i32,
        )
        .clamp(1, 50) as usize,
        tree_refresh_on_activate: crate::settings_schema::bool_or(
            &settings,
            "tree.refresh_on_activate",
            true,
        ),
        search_defaults: crate::search_panel::defaults_from_settings(&settings),
        close_buttons: crate::tabbar::close_buttons_from_name(crate::settings_schema::enum_or(
            &settings,
            "tabs.close_button",
            "active",
        )),
        sidebar_width: crate::settings_schema::int_or(
            &settings,
            "sidebar.width",
            crate::filetree::PANEL_WIDTH,
        )
        .clamp(
            crate::filetree::MIN_PANEL_WIDTH,
            crate::filetree::MAX_PANEL_WIDTH,
        ),
        preview_width: crate::settings_schema::int_or(
            &settings,
            "preview.width",
            crate::preview::PANEL_WIDTH,
        )
        .clamp(
            crate::preview::MIN_PANEL_WIDTH,
            crate::preview::MAX_PANEL_WIDTH,
        ),
        preview_sync_scroll: crate::settings_schema::bool_or(&settings, "preview.sync_scroll", true),
        search_max_hits: crate::settings_schema::int_or(&settings, "search.max_hits", 1_000_000)
            .clamp(100, 1_000_000) as usize,
        show_single: crate::settings_schema::bool_or(&settings, "tabs.show_single", false),
        max_visible_tabs: crate::settings_schema::int_or(&settings, "tabs.max_visible", 20)
            .clamp(1, 20) as usize,
        remember_geometry: crate::settings_schema::bool_or(&settings, "window.remember_geometry", true),
        restore_session: crate::settings_schema::bool_or(&settings, "restore_session", false),
        results_context_lines: crate::settings_schema::int_or(&settings, "search.context_lines", 0)
            .clamp(0, 5) as usize,
        project_max_files: crate::settings_schema::int_or(
            &settings,
            "search.project_max_files",
            crate::chain::MAX_FILES_SCANNED as i32,
        )
        .clamp(100, 50_000) as usize,
        project_max_bytes_mb: crate::settings_schema::int_or(&settings, "search.project_max_bytes", 1)
            .clamp(1, 64) as usize,
        respect_gitignore: crate::settings_schema::bool_or(&settings, "tree.respect_gitignore", true),
        outline_max_bytes_mb: crate::settings_schema::int_or(&settings, "outline.max_bytes", 1)
            .clamp(1, 64) as usize,
        show_hidden: crate::settings_schema::bool_or(&settings, "sidebar.show_hidden", false),
        keymap_custom: settings.get("keymap.custom").unwrap_or("").to_string(),
        keymap_preset: crate::settings_schema::enum_or(&settings, "keymap.preset", "default"),
    }
}

/// 一次滚动/跳转请求的入口：**主线程调用**（不是窗口过程）。
///
/// # 为什么不在窗口过程里直接干
///
/// 滚动要动 `Document`（读 128 KiB）。`Document` 由主线程独占（`&mut`），而窗口
/// 过程是裸函数指针、拿不到它。所以协议与 R4 的索引轮询一致：
///
/// - 窗口过程（`WM_MOUSEWHEEL` / `WM_KEYDOWN` / `WM_VSCROLL`）只把请求**记进
///   一个 `AtomicU32` 形式的邮箱**，然后返回；
/// - 主线程在消息循环的消息间隙取走邮箱、执行滚动、再 `InvalidateRect`。
///
/// 这样做的额外好处是**滚动天然被合并**：连按五次 PageDown 只会产生一次重排与一次重绘
/// （邮箱里只留最后一个请求），而不会画五次中间帧。
pub fn apply_scroll(hwnd: HWND, run: &mut WindowRun, request: crate::scroll::ScrollRequest) {
    // **批次 4.2**：先把折叠映射与位图同步一次（**只在状态变了时才重建**，
    // 见 `sync_folds`）。之后这一帧里的所有换算都读同一张表。
    sync_folds(run);
    // **批次 4.2**：把请求的**显示行**坐标翻译成**缓冲行**坐标。
    //
    // # 为什么在这里翻译（而不是在 `scroll` 里）
    //
    // `scroll::scroll` 与它的全部单测都建立在「`top_line` 是缓冲行、一步 = 一行」上。
    // 让折叠进那一层就要改它的语义与整套断言；而这里只需要把**三个数字**换掉：
    // `Lines(n)` 的步长变成「n 个显示行」、`Page` 的步长与之同理、`ToLine(L)` 的目标
    // 落到「藏着 L 的那一段」的上一可见行。`scroll` 收到的仍然是一个缓冲行号。
    let (request, fold_jump) = translate_scroll(run, request);
    let (page_rows, columns, current) = with_cell(|c| {
        let s = match c.state.as_ref() {
            Some(s) => s,
            None => {
                return (
                    1usize,
                    LAYOUT_MAX_COLUMNS,
                    crate::scroll::Viewport::default(),
                )
            }
        };
        (s.page_rows, s.columns, s.viewport.clone())
    });
    // **批次 1.1**：`doc`、`index`、`file_len` 取自**同一个缓冲**。这是「切换文档
    // 之后滚动位置与索引互不污染」的落点：滚动写回的是当前缓冲自己的 `view`。
    //
    // **P2**：滚轮行数先取出来（`run` 马上要按 `&mut` 借给 `documents`，
    // 借出之后不能再读 `run.wheel_lines`）。
    let wheel_lines = wheel_lines_of(run);
    let Some(buf) = run.documents.active_mut() else {
        return;
    };
    let Some(doc) = buf.opened.doc.as_mut() else {
        return;
    };
    let file_len = doc.len();
    // 索引按 `&mut` 借出去：滚动要建立当前 L1 区间的 L2 细锚点。
    // 没有 L2 时每次滚动要从 64 MiB 的锚点扫到目标行（实测 77 ms/帧）。
    let index = match &mut buf.opened.index {
        IndexState::Ready(idx) => Some(idx),
        // 索引还在后台建：「已扫过的部分」仍然可以精确回答，所以照样传进去 ——
        // `locate_line_cached` 会在没覆盖到的地方自动退化成估算。
        IndexState::Building(_) | IndexState::Disabled => None,
    };
    let mut ctx = crate::scroll::ScrollContext {
        doc,
        index,
        file_len,
    };
    let mut out = crate::scroll::scroll(&current, &mut ctx, request, wheel_lines);
    // **空文档修复**：滚动层对空内容排 0 行（它只负责字节 → 行）。视口是
    // 编辑面，必须留下一条空行 —— 否则在空文档上按 Ctrl+End / 滚轮之后，光标
    // 与当前行带都会消失（`refollow` 与打开路径已经补过同一条，这里补第三处）。
    crate::scroll::ensure_editing_line(&mut out.viewport.rows, out.viewport.top_line, 0);
    let new_top = out.viewport.top_line;
    let bytes = out.viewport.bytes_read;
    crate::crash::breadcrumb3("scroll", new_top, file_len, u64::from(bytes));
    // **批次 4.2**：目标被折叠时，状态栏说一句为什么没跳过去。
    //
    // # 为什么这句提示是必要的
    //
    // 坐标系表第 4 条定下「跳转不展开」。用户按 `Ctrl+G` 到第 500 行、屏幕上却停在
    // 折叠头上 —— 没有这句提示，那看起来就是「跳转坏了」。
    //
    // # 为什么是一句固定的话而不是带数字的
    //
    // `set_notice` 的签名是 `&'static str`（它占状态栏的位置段，约 30 个码元）。
    // 「第几行、几行」那两个数字在**侧栏**上已经有了（`[+N]` 与 `▸`），
    // 所以这里只说**发生了什么**。带数字的版本要给 `set_notice` 加一次分配，
    // 而那会让每个提示路径都付那次分配 —— 不值得。
    if fold_jump.is_some() {
        set_notice("目标被折叠：已跳到这一节的开头（按 ↓ 展开）");
    }
    // 状态栏的「行号段」是否变了：变了才重画状态栏那一条。
    let status_changed = with_cell(|c| {
        let Some(s) = c.state.as_mut() else {
            return false;
        };
        let before = s.viewport.top_line;
        let was_exact = s.viewport.exact;
        s.set_viewport(out.viewport);
        let changed = before != new_top || was_exact != s.viewport.exact;
        // **批次 4.2**：提示变了也要重画状态栏那一条（否则那句话永远不上屏）。
        let changed = changed || fold_jump.is_some();
        if changed {
            // 只换「行 M」那一段 —— **不能**碰 `total_segment`。
            // 早期版本把两者塞进同一个槽位，结果状态栏显示成「共 5000000 行」：
            // 总行数被当前行号顶掉了。见 `view::render_status` 的注释。
            let position = position_segment(s.viewport.top_line, s.viewport.exact);
            let total = s.total_segment.clone();
            s.status = s
                .status_parts
                .render_with_position(total.as_deref(), Some(&position), s.theme);
        }
        changed
    });
    // 脏区域：正文区永远脏（GDI 没有纹理平移）；状态栏只在文字变了时脏。
    let dirty = if status_changed {
        DirtyRegion::body_and_status()
    } else {
        DirtyRegion::body_only()
    };
    // **P8**：视口换了 → 重算这一屏的颜色（滚动路径）。
    //
    // 放在 `invalidate` **之前**：`invalidate` 会同步走一遍 `WM_PAINT`
    // （`UpdateWindow`），而 `paint` 读的就是 `AppState::colours` ——
    // 顺序反了会画出一帧「上一屏的颜色配这一屏的文本」。
    refresh_highlight(hwnd, run);
    // **批次 4.4**：预览跟着正文走（单向同步的接线点）。
    //
    // # 为什么挂在这里、而不是挂在滚轮消息上
    //
    // 因为「正文的视口顶变了」的所有入口都汇到这里：滚轮 / PageUp / PageDown /
    // Home / End / `Ctrl+G` / 大纲点击 / 搜索结果 / 命令行 `文件:行`。挂在消息上
    // 会让「用大纲跳了一节、预览还停在旧位置」成为一个必然的漏。
    //
    // # 它为什么**不会**让滚动变贵
    //
    // 它只是把 `run.documents` 里那份 `Document` 借出来，让 `refresh_preview` 走
    // 它在 4.3 就已经走的那**一次**小段读取（回看 + 一屏，实测最大 75,776 B，与
    // 文件大小无关）。没有新读路径、没有全文、没有缓存 —— 同步的映射是纯算术
    // （`preview::sync_target`，签名里根本没有 `Document`）。
    //
    // # 反馈环
    //
    // 本函数**不**读 `PreviewState::scroll` 去改正文，所以「预览 → 正文」这条边
    // 不存在（本批次只做单向，见 `PreviewState::follow`）。于是「正文滚 → 预览滚 →
    // 又触发正文滚」这个环在结构上不可能出现：`refresh_preview` 只写预览的状态。
    //
    // # 它同时是「回到跟随」的那一步
    //
    // 用户若在预览上自己滚过（`follow == false`），正文这一动就表示「他要看这里
    // 对应的那块」—— 于是先翻回 `true`，紧接着的刷新才会真的同步（见
    // `preview_resume_follow`）。
    preview_resume_follow(run);
    if preview_follows(&run) {
        refresh_preview(run);
    }
    invalidate(hwnd, dirty);
    if scroll_debug() {
        eprintln!("scroll move: top_line={new_top} bytes={bytes} status_changed={status_changed}");
    }
    let _ = (page_rows, columns);
}

/// **阶段六批次 1（FR-8.1）**：`WM_NCCALCSIZE` —— 决定客户区覆盖多大。
///
/// # 配方（阶段六批次 0 探针实测，三条缺一不可）
///
/// | 情形 | 返回 | 为什么 |
/// |---|---|---|
/// | `classic` | 交回 `DefWindowProcW` | 系统标题栏要它自己的 NC 区 |
/// | `modern` + `wParam == FALSE` | 交回 `DefWindowProcW` | 这条消息的 `FALSE` 形式是「告诉我默认值」，不该动 |
/// | `modern` + `wParam == TRUE` + 未最大化 | `LRESULT(0)` | **0 = 客户区覆盖整个窗口**（自绘标题栏的前提） |
/// | `modern` + `wParam == TRUE` + 最大化 | `LRESULT(0)`，但先把 `rgrc[0]` 改成工作区 | 最大化后窗口矩形比工作区大一圈，客户区必须收回工作区 |
///
/// # 最大化时为什么**直接**把客户区设成工作区（批次 1c 修正）
///
/// 批次 1b 的写法是「按 `(窗口 − 工作区) / 2` 现算内缩」，其中窗口矩形取
/// `GetWindowRect`。**这条是错的**：`WM_NCCALCSIZE` 在窗口被真正改尺寸**之前**
/// 到达，那时 `GetWindowRect` 还是**旧**窗口矩形。真实的实测（200% DPI，从
/// 1600×1000 最大化到 3840×2064 工作区）：
///
/// ```text
/// debug_nccalc: win=1600x1000@(60,40) work=3840x2064@(0,0) d=(-1120,-532)
///               rgrc0_before=(-12,-12,3852,2172)
/// ```
///
/// 内缩量算成负数 → 客户区被推到窗口左上角之外（客户区原点在窗口坐标
/// `(-1108, -520)`）→ 屏幕上只剩客户区**右下那一块**：
///
/// ```text
/// 最大化后的真实截图：左上 2720×1531 一块底色 + 一条蓝色状态栏，其余全黑
/// ```
///
/// 正确的答案与窗口矩形**无关**：最大化时客户区就是工作区（screen 坐标）。
/// 窗口矩形比工作区多出来那一圈是 resize 边框，它铺到屏幕外或被任务栏盖住，
/// 用户看不见 —— 这正是系统自己处理最大化窗口的方式。
///
/// # 为什么也不能用 `SM_CXSIZEFRAME`
///
/// 阶段六批次 0 实测：`SM_CXSIZEFRAME`(5) 与 `SM_CXPADDEDBORDER`(8) 在 96 与 192 DPI 下
/// **取值相同**（它们不随 DPI 变），而最大化时窗口溢出的那一圈随 DPI 变。
/// 用常量会得到 `client ≠ work_area`（实测差 94 px 高）。
fn nccalc(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // # 为什么读 atomic 而不是 `AppState`
    //
    // 这条消息在 `CreateWindowExW` **期间**就到，那时 `AppState` 还不存在
    // （它要到第一次 `set_content` 才建出来）。`CHROME_MODE` 是 `run_window`
    // 在建窗**之前**写好的 —— 顺序见那里 ①.5 步。
    let modern = chrome_mode_from_u8(CHROME_MODE.load(std::sync::atomic::Ordering::Relaxed))
        == crate::chrome_mode::ChromeMode::Modern;
    // classic / 没有状态 / wParam=FALSE：全部交回系统。
    if !modern || wparam.0 == 0 {
        return unsafe { DefWindowProcW(hwnd, WM_NCCALCSIZE, wparam, lparam) };
    }
    // SAFETY: `WM_NCCALCSIZE` 的 `wParam == TRUE` 形式下 lParam 是
    // `NCCALCSIZE_PARAMS*`（Win32 文档保证）。本函数只在该分支里解引用它。
    unsafe {
        if IsZoomed(hwnd).as_bool() {
            let p = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
            if let Some(work) = work_area_rect(hwnd) {
                // `work_area_rect` 给的是 `(宽, 高, 左, 上)`；本函数与判据统一用
                // `(左, 上, 右, 下)` —— 一处换算，换在紧邻调用的地方。
                let (work_w, work_h, work_l, work_t) = work;
                let work_rect = (work_l, work_t, work_l + work_w, work_t + work_h);
                // `rgrc[0]` 是系统**提议**的窗口矩形（screen 坐标）。
                let proposed = (
                    p.rgrc[0].left,
                    p.rgrc[0].top,
                    p.rgrc[0].right,
                    p.rgrc[0].bottom,
                );
                let (left, top, right, bottom) = maximized_client_rect(work_rect, proposed);
                p.rgrc[0].left = left;
                p.rgrc[0].top = top;
                p.rgrc[0].right = right;
                p.rgrc[0].bottom = bottom;
            }
        }
    }
    // 0 = 系统不再做任何 NC 计算 → 客户区 = 我们刚写进 `rgrc[0]` 的那个矩形。
    LRESULT(0)
}

/// 最大化时客户区该落在哪里 —— 输入输出统一是 `(left, top, right, bottom)`（screen 坐标）。
///
/// # 判据：提议矩形**真的盖住了工作区**才算最大化
///
/// `IsZoomed` 与窗口矩形可能互相矛盾 —— 实测（真窗口）：对一个最大化的窗口调
/// `SetWindowPos(1200×800)`，`IsZoomed` 仍然返回真，而窗口已经是 1200×800。
/// 若那时仍把客户区设成工作区（3840×2064），就是「一屏内容画进一个 1200×800
/// 的窗口」—— 用户看到的排版全乱。
///
/// 所以这里加一道**几何判据**：提议矩形（screen 坐标，系统准备给窗口的那个）
/// 必须覆盖整个工作区，才把客户区收进工作区；否则客户区 = 整窗（返回提议矩形）。
/// 最大化时系统给的提议矩形 = 屏幕 + 每边一圈边框，必然覆盖工作区；
/// 而上面那个坏状态的提议矩形是 1200×800，覆盖不了 → 判为非最大化 → 自愈。
///
/// 单测 `the_maximized_client_is_the_work_area_not_a_centered_inset` 用三个
/// **都盖住工作区**但大小各不相同的提议矩形喂它，断言答案恒等于工作区 ——
/// 造红方式是把实现换回 `(窗口 − 工作区) / 2` 的居中算法，那个算法会给出三个
/// 不同（且错）的答案。
fn maximized_client_rect(
    work: (i32, i32, i32, i32),
    proposed: (i32, i32, i32, i32),
) -> (i32, i32, i32, i32) {
    let (work_l, work_t, work_r, work_b) = work;
    let (px, py, pw, ph) = proposed;
    let covers_work_area = pw >= work_r && ph >= work_b && px <= work_l && py <= work_t;
    if covers_work_area {
        (work_l, work_t, work_r, work_b)
    } else {
        // 不是真的最大化：客户区 = 整窗（与 `LRESULT(0)` 的语义一致）。
        (px, py, pw, ph)
    }
}

/// 窗口所在显示器的工作区：`(宽, 高, 左, 上)`。
fn work_area_rect(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    // SAFETY: hwnd 是本线程窗口；MONITORINFO 的 cbSize 已按 Win32 要求初始化。
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        let r = info.rcWork;
        Some((r.right - r.left, r.bottom - r.top, r.left, r.top))
    }
}

/// **修复（最大化 / 还原状态落后一帧）**：以系统为准刷新 `window_maximized`。
///
/// # 它修的是什么
///
/// 缓存本身是对的（`WM_NCHITTEST` 每移动一个像素就来一条，不能每次都
/// `IsZoomed`）。但**写入点只有 `WM_SIZE`**，而字段文档与 `nchittest` 的
/// 注释都写着「缓存由 `paint` / `WM_SIZE` 刷新」—— `paint` 从来没写过。
///
/// 于是有一条真实的落后路径：
///
/// ```text
/// 窗口已经最大化（IsZoomed = true）
///   → 但这次状态变化没有伴随 WM_SIZE（尺寸恰好没变 / 由 SetWindowPos 只改
///     状态位 / 系统在两次 WM_SIZE 之间派发了 WM_PAINT）
///   → paint 读到 false → 标题行画「最大化」图标（而窗口已经是最大化）
///   → WM_NCHITTEST 也按 false 判「有四条可缩放边」
/// ```
///
/// 用户看到的就是「最大化之后图标 / 边缘命中还是旧状态，下一次重绘才对」。
///
/// # 为什么放在 `paint` 开头
///
/// `paint` 是**每帧必到**的唯一位置，而且它画出来的东西（最大化图标）与它
/// 写回来的缓存必须是同一时刻的事实。一次 `IsZoomed` 是几十纳秒，相对一帧
/// 的几毫秒可以忽略。
///
/// 返回值给 `WM_SIZE` 用：那一处本来就要用这个布尔判「客户区 == 窗口」的
/// 自愈分支，直接复用同一次查询，不重复调系统。
fn refresh_maximized(hwnd: HWND) -> bool {
    // SAFETY: hwnd 有效（本线程的窗口）；IsZoomed 对无效句柄返回 FALSE。
    let maximized = unsafe { IsZoomed(hwnd).as_bool() };
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.window_maximized = maximized;
        }
    });
    maximized
}

/// **阶段六批次 1（FR-8.1 / 8.2）**：`WM_NCHITTEST` —— 这一点算什么部件。
///
/// # 它决定四件事
///
/// | 返回 | 行为 |
/// |---|---|
/// | `HTCAPTION`（标题行空白） | 拖动窗口、双击最大化、**Aero Snap**（拖到屏幕边缘吸附） |
/// | `HTLEFT…HTBOTTOMRIGHT`（四周 4 逻辑像素） | 缩放窗口，光标由系统给 |
/// | `HTCLIENT`（其余） | 正常客户区（菜单栏/工具栏/正文的点击照常走 `WM_LBUTTONDOWN`） |
/// | `classic` 模式 | **一律交回 `DefWindowProcW`** —— 系统标题栏的拖动/缩放交给系统 |
///
/// # 为什么空白处必须返回 `HTCAPTION` 而不是自己实现拖动
///
/// 自己实现拖动要 `SetCapture` + 跟 `WM_MOUSEMOVE` + 自己算 `SetWindowPos`，
/// 而且**拿不到 Aero Snap**（吸附判定在系统内部的标题栏拖动循环里）。
/// 返回 `HTCAPTION` 就是把那次拖动交给系统 —— 吸附、双击最大化、拖到边缘分屏全部免费。
///
/// # 为什么这里读缓存的 `window_maximized` 而不是调 `IsZoomed`
///
/// `WM_NCHITTEST` 在鼠标每移动一个像素时就可能来一条。`IsZoomed` 是一次系统调用，
/// 而「现在是不是最大化」在两次 `WM_SIZE` 之间不会变 —— 缓存由 `paint` / `WM_SIZE` 刷新。
/// **E11**：命中最大化按钮吗（Win11 贴靠布局要求 `HTMAXBUTTON`）。
fn is_max_button_hit(hit: crate::chrome::Hit) -> bool {
    matches!(hit, crate::chrome::Hit::WindowButton(1))
}

fn nchittest(hwnd: HWND, lparam: LPARAM) -> LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{
        HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT, HTRIGHT, HTTOP,
        HTTOPLEFT, HTTOPRIGHT,
    };
    // 同 `nccalc`：读 atomic（`AppState` 可能还不存在）。
    let modern = chrome_mode_from_u8(CHROME_MODE.load(std::sync::atomic::Ordering::Relaxed))
        == crate::chrome_mode::ChromeMode::Modern;
    if !modern {
        // classic：系统标题栏的拖动/缩放/双击全交给系统。
        return unsafe { DefWindowProcW(hwnd, WM_NCHITTEST, WPARAM(0), lparam) };
    }
    // `lParam` 是**屏幕**坐标（`WM_NCHITTEST` 的约定）。
    let sx = (lparam.0 & 0xFFFF) as i16 as i32;
    let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
    let mut wr = RECT::default();
    // SAFETY: hwnd 有效；wr 是栈上结构。
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut wr);
    }
    let (maximized, band) = with_cell(|c| {
        let s = c.state.as_ref();
        let max = s.is_some_and(|s| s.window_maximized);
        let scale = s.map(|_| projectdocs_platform::dpi_scale(hwnd)).unwrap_or(1.0);
        (max, (crate::chrome::RESIZE_BAND as f32 * scale).round() as i32)
    });
    // 最大化时**没有可缩放边缘**（否则会在屏幕上拖出一个比工作区大的窗口）。
    if !maximized {
        let left = sx < wr.left + band;
        let right = sx >= wr.right - band;
        let top = sy < wr.top + band;
        let bottom = sy >= wr.bottom - band;
        let code = if top && left {
            HTTOPLEFT
        } else if top && right {
            HTTOPRIGHT
        } else if bottom && left {
            HTBOTTOMLEFT
        } else if bottom && right {
            HTBOTTOMRIGHT
        } else if left {
            HTLEFT
        } else if right {
            HTRIGHT
        } else if top {
            HTTOP
        } else if bottom {
            HTBOTTOM
        } else {
            // 落到下面「标题行空白 / 客户区」的判断。
            windows::Win32::UI::WindowsAndMessaging::HTNOWHERE
        };
        if code != windows::Win32::UI::WindowsAndMessaging::HTNOWHERE {
            return LRESULT(code as isize);
        }
    }
    // 客户区坐标（`chrome::hit` 用的是客户区坐标）。
    let mut pt = windows::Win32::Foundation::POINT { x: sx, y: sy };
    // SAFETY: hwnd 有效；pt 是栈上值。
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
    }
    let rects = with_cell(|c| c.state.as_ref().map(|s| s.chrome)).unwrap_or_default();
    let hit = crate::chrome::hit(&rects, pt.x, pt.y);
    // **批次 1c**：标签区里**有没有真的标签**？
    //
    // 只有 `Hit::Tabs` 需要它（其余命中与标签无关）。读的是「上一帧真的画出去」
    // 那份布局（`AppState::tabs_last_layout`）—— 与点击命中用的是**同一个值**，
    // 于是「拖动区」与「可点区」不可能各说各话。
    //
    // 单文档时那份布局是空的（`bar == None` → `Hit::None`），于是整条标题行
    // 都是拖动区 —— 这正是批次 1b 拖不动窗口的原因，见 `chrome::drags_window`。
    let on_tab = matches!(hit, crate::chrome::Hit::Tabs)
        && with_cell(|c| {
            c.state.as_ref().is_some_and(|s| {
                matches!(
                    crate::tabbar::hit_test(&s.tabs_last_layout, pt.x, pt.y),
                    crate::tabbar::Hit::Tab(_)
                )
            })
        });
    if crate::chrome::drags_window(hit, on_tab) {
        // **标题行空白 → 拖动窗口**（这一条是 Aero Snap 与双击最大化的来源）。
        return LRESULT(HTCAPTION as isize);
    }
    // **E11**：最大化按钮返回 `HTMAXBUTTON`，Win11 才会在悬停时弹出贴靠布局。
    if is_max_button_hit(hit) {
        return LRESULT(
            windows::Win32::UI::WindowsAndMessaging::HTMAXBUTTON as isize,
        );
    }
    match hit {
        // 其余 chrome 元素（窗口控件 / 标签 / 溢出钮 / 菜单 / 工具栏 / 路径条）
        // 都是**客户区**里的控件：返回 `HTCLIENT`，让 `WM_LBUTTONDOWN` 正常到来。
        crate::chrome::Hit::WindowButton(_)
        | crate::chrome::Hit::Overflow
        | crate::chrome::Hit::Tabs
        | crate::chrome::Hit::Menu
        | crate::chrome::Hit::Toolbar
        | crate::chrome::Hit::PathChip
        | crate::chrome::Hit::ChromeBlank
        // `TitleBlank` 走不到这里（上面 `drags_window` 已经返回了）；留着是为了
        // 让这个 `match` 在类型上仍然穷举 —— 半年后谁改了判据，编译器会提醒他。
        | crate::chrome::Hit::TitleBlank
        | crate::chrome::Hit::None => LRESULT(HTCLIENT as isize),
    }
}

/// 把脏区域翻译成 `InvalidateRect` 并同步重绘（`UpdateWindow`）。
///
/// # 为什么同步
///
/// 不同步的话，一帧的耗时会分散到「消息循环什么时候轮到这个 `WM_PAINT`」上，
/// 而「滚动帧 ≤ 8 ms」这条验收测的是**绘制本身**。`UpdateWindow` 让
/// `WM_PAINT` 在这次调用内走完，于是 `PDC_DEBUG_SCROLL` 的 `scroll_frame`
/// 读到的就是真实的一帧。
///
/// 唯一的例外也是首帧：那里同样用 `repaint_now`，理由相同。
///
/// # 异步变体见 [`invalidate_later`]（拖动路径用）
fn invalidate(hwnd: HWND, dirty: DirtyRegion) {
    invalidate_with(hwnd, dirty, true)
}

/// **修复（拖选闪烁）**：只标脏、**不**同步重绘。
///
/// # 为什么拖动必须走这一条
///
/// [`invalidate`] 末尾的 `UpdateWindow` 会**同步**走一遍 `WM_PAINT`。
/// 拖动时鼠标每秒可以投一千条 `WM_MOUSEMOVE`，每条都强制画一帧会让输入与鼠标事件积压。
///
/// 异步标脏之后，`WM_PAINT` 由系统按它自己的节奏（一次 `GetMessage` 轮转内合并）
/// 处理 —— 一帧只画一次，中间那些被覆盖的脏矩形直接消失。这也是 Win32 里
/// **拖动 / 滚动 / 调整尺寸**的标准做法：标脏即可，别自己逼一次重绘。
/// 单帧内的清底与文字绘制则由 [`paint_buffered`] 在离屏位图里完成。
///
/// # 它不改变「滚动帧 ≤ 8 ms」那条验收
///
/// 滚动走 [`invalidate`]（同步），因为那条基准量的就是「绘制本身花多久」。
/// 拖动走这一条，因为它量的是**流畅度**，而不是单帧耗时。
fn invalidate_later(hwnd: HWND, dirty: DirtyRegion) {
    invalidate_with(hwnd, dirty, false)
}

/// [`invalidate`] / [`invalidate_later`] 的共同实现。
fn invalidate_with(hwnd: HWND, dirty: DirtyRegion, sync: bool) {
    // 先记进全局状态：`WM_PAINT` 会读它决定画哪几块。
    //
    // **合并**而不是覆盖：同一个消息间隙里可能连续发生两处状态变化
    // （例如「状态栏文字变了」之后紧跟着「正文区顶部弹出了面板」），
    // 只保留最后一个会把前一块脏区域从账本上抹掉。`paint` 还有
    // `ps.rcPaint` 兜底（见 `DirtyRegion::for_paint_rect`），但账本本身
    // 也该是并集 —— 否则 `pending` 不再等于「这一批里请求过什么」。
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.pending.merge(dirty);
        }
    });
    let (w, h) = client_size(hwnd);
    let scale = projectdocs_platform::dpi_scale(hwnd);
    let status_h = view::scaled_status_bar_height(scale).min(h);
    // **阶段六批次 3**：矩形表由 `dirty::DirtyRegion::rects` 一处生成（纯函数、
    // 可单测）。它读 `ChromeRects` —— 与绘制、命中共用同一份几何。
    //
    // classic 下 `ChromeRects` 是全零（`paint` 不写回），此时 `rects()` 把正文
    // 退化成「整窗减状态栏」—— 与阶段六之前逐字节相同。
    let chrome = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| s.chrome)
            .unwrap_or_default()
    });
    let (rects, n) = dirty.rects(&chrome, w, h, status_h);
    // SAFETY: hwnd 有效；每个 rect 都是栈上结构的值的引用，只在本次调用期间有效。
    unsafe {
        for r in rects.iter().take(n) {
            let wr = RECT {
                left: r.left,
                top: r.top,
                right: r.right,
                bottom: r.bottom,
            };
            let _ = InvalidateRect(Some(hwnd), Some(&wr), false);
        }
        if sync {
            let _ = UpdateWindow(hwnd);
        }
    }
}

/// **C10**：把一次滚轮的分数格累加，返回这次真正跨过的整格数。
///
/// 触控板/精密滚轮会给 40、80 这种小于 120 的 delta。旧实现「小于一格按符号
/// 算 1」，三次 40 就滚三格；这里先攒够 120 再动，攒不够就是 0。
fn wheel_steps(delta: i32, accum: &mut i32) -> i32 {
    if delta == 0 {
        return 0;
    }
    *accum = accum.saturating_add(delta);
    let steps = *accum / 120;
    *accum -= steps * 120;
    steps
}

/// `WM_MOUSEWHEEL`：`GET_WHEEL_DELTA_WPARAM(wparam)` 的正负决定方向。
fn wheel_request(wparam: WPARAM) -> Option<crate::scroll::ScrollRequest> {
    let raw = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
    if raw == 0 {
        return None;
    }
    let lines = with_cell(|c| {
        c.state
            .as_mut()
            .map(|s| wheel_steps(raw, &mut s.wheel_accum))
            .unwrap_or(0)
    });
    (lines != 0).then_some(crate::scroll::ScrollRequest::Lines(lines))
}

/// **D08**：拖选自动滚动的方向（-1 上、1 下、0 不滚）。
///
/// `edge` 是触发带：指针进入正文顶/底这么近就滚一行；真正出窗口也按同方向。
fn drag_autoscroll_lines(y: i32, body_top: i32, body_bottom: i32, edge: i32) -> i32 {
    if y < body_top + edge {
        -1
    } else if y >= body_bottom - edge {
        1
    } else {
        0
    }
}

/// `WM_VSCROLL` 的 `LOWORD(wparam)` 翻译成滚动语义。
fn vscroll_request(wparam: WPARAM) -> Option<crate::scroll::ScrollRequest> {
    use windows::Win32::UI::WindowsAndMessaging::{
        SB_BOTTOM, SB_LINEDOWN, SB_LINEUP, SB_PAGEDOWN, SB_PAGEUP, SB_THUMBPOSITION, SB_THUMBTRACK,
        SB_TOP,
    };
    let code = (wparam.0 & 0xFFFF) as u16 as i32;
    if code == SB_LINEUP.0 {
        Some(crate::scroll::ScrollRequest::Lines(-1))
    } else if code == SB_LINEDOWN.0 {
        Some(crate::scroll::ScrollRequest::Lines(1))
    } else if code == SB_PAGEUP.0 {
        Some(crate::scroll::ScrollRequest::Page(-1))
    } else if code == SB_PAGEDOWN.0 {
        Some(crate::scroll::ScrollRequest::Page(1))
    } else if code == SB_TOP.0 {
        Some(crate::scroll::ScrollRequest::ToLine(0))
    } else if code == SB_BOTTOM.0 {
        Some(crate::scroll::ScrollRequest::ToEnd)
    } else if code == SB_THUMBTRACK.0 || code == SB_THUMBPOSITION.0 {
        // 拖动滑块：`HIWORD` 是**位置**（不是行号）。没有滚动的可滚动范围信息
        // （R5 不画真滚动条，见 `wnd_proc` 里 `WM_VSCROLL` 的注释），所以把它当成
        // 「相对方向」用 —— 这是「不显示滚动条」这一决定下的最小合理行为。
        let pos = ((wparam.0 >> 16) & 0xFFFF) as i32;
        Some(crate::scroll::ScrollRequest::Lines(pos.signum()))
    } else {
        None
    }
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

    /// 进程里**同一时刻只允许一个**测试持有 `CELL`。
    ///
    /// # 为什么需要它（本阶段最后一个阻塞项：并行下 5/8 概率误报）
    ///
    /// `CELL` 是一个 `static Mutex<WindowCell>`（窗口过程拿不到环境，状态只能放全局），
    /// 而 `cargo test` 默认**并行**跑同一二进制里的测试。锁只保护**单次**访问的顺序，
    /// 保护不了「一条测试的写入」与「另一条测试的断言」之间的顺序 —— 那才是红的来源：
    ///
    /// - `set_content_installs_rows_and_status`（装一个「打开成功」的结果）与
    ///   `open_failure_shows_a_message_instead_of_rows`（装一个「打开失败」的结果）
    ///   互相覆盖，后者读到前者留下的 `viewport.rows`，`assert!(rows.is_empty())` 红；
    /// - `tab_never_reaches_the_document_in_any_intercepting_mode` 断言「搜索条关着」，
    ///   而 `the_search_bar_intercepts_keys_before_they_reach_the_document` 正把搜索条
    ///   开着写进同一个 `CELL`；
    /// - `the_sync_reads_a_window_not_the_document` 用**增量**判读量，而 `preview::tests`
    ///   里任何一条读字节的测试都在同一个 `PREVIEW_READS` 上加一（那是**另一类**共享
    ///   状态，由 `preview::reads_lock` 管；同一个测试可以两把都要）。
    ///
    /// 实测：单跑必绿、整套跑偶发红 —— 这正是「断言共享可变状态」这一类测试的典型症状
    /// （P5 §8.8 第 4、5 条同族）。
    ///
    /// # 为什么不是「给 142 处逐个加锁」
    ///
    /// 历史版本正是那样：`with_cell` 有 142 处调用点，而 `cell_guard()` 只有 32 处。漏在
    /// 外面的那一百多处里既有「装一份 `AppState` 供自己读」的，也有「读别人留下的
    /// `AppState` 来断言」的。**逐条加锁治不了这件事**：断言与写入在**不同测试**里，
    /// 漏一个就复现，而且每加一条新测试都要重新论证一遍它该拿哪把锁。
    ///
    /// 所以反过来做 —— 让「进这个门」成为**唯一的资格**：所有读写 `CELL` 的测试都从
    /// [`with_cell_test`] 进来。它同时做三件事，且都是「一条测试」的粒度：
    /// 拿门、清入口基线、退出时把 `CELL` **复原**成进门前那一份。最后那一半是
    /// 「与顺序无关」的落点 —— 于是不同测试之间不再需要论证「谁先跑」。
    ///
    /// `Mutex` 被 poison 过也继续用（`into_inner`）：一条测试 panic 不该让其余测试
    /// 一起报错。
    static CELL_TEST_GATE: Mutex<()> = Mutex::new(());

    /// 跨测试的那把门：拿到它的测试独占 `CELL`，并且**退出时复原**。
    ///
    /// 释放顺序是「先放锁、再复原」：复原要调 `with_cell`，而那一层自己会再锁 `CELL`
    /// （`CELL_TEST_GATE` 与 `CELL` 是两把不同的锁，不冲突）。先把门还回去可以让下一个
    /// 测试在复原跑完之前就开始等 `CELL` —— 它读到的仍然是复原后的状态，因为复原的那次
    /// `with_cell` 与它的读在同一把 `Mutex` 上排队。
    struct CellGuard {
        /// 进门前那一份（`Drop` 里还回去）。
        ///
        /// `Option` 只为让 `Drop` 能把它**移出来**：那时手上有的是 `&mut Self`，而赋值给
        /// `CELL` 需要一个值而不是引用。
        saved: Option<WindowCell>,
        /// 一直持有到 `Drop` —— 即本条测试的整段运行期。
        gate: Option<std::sync::MutexGuard<'static, ()>>,
    }

    impl CellGuard {
        fn restore(&mut self) {
            if let Some(saved) = self.saved.take() {
                with_cell(|c| *c = saved);
            }
        }
    }

    impl Drop for CellGuard {
        /// 交还独占权：先开门，再把 `CELL` 复原成进门前那一份。
        ///
        /// # 为什么释放顺序是「先放锁、再复原」
        ///
        /// 复原要调 `with_cell`，而那一层自己会再锁 `CELL`（`CELL_TEST_GATE` 与 `CELL`
        /// 是两把不同的锁，不冲突）。先把门还回去可以让下一个测试在复原跑完之前就开始
        /// 等 `CELL` —— 它读到的仍然是复原后的状态，因为复原的那次 `with_cell` 与它的
        /// 读在同一把 `Mutex` 上排队。
        ///
        /// # 为什么它必须存在（而不是让测试显式收尾）
        ///
        /// 断言失败 / `unwrap` 炸时走不到测试体最后一行，而**一条**失败的测试不能把
        /// 全局状态留给后面所有测试 —— `Drop` 在 panic 展开时也会跑。
        fn drop(&mut self) {
            // `MutexGuard` 没有「显式解锁」的 API；`take` 走之后原来的 guard 当场被
            // drop、门被放掉。能这么写的前提：此刻持有者只有自己，门必然空着。
            let _released = self.gate.take();
            self.restore();
        }
    }

    /// **测试里访问 `CELL` 的唯一入口** —— 拿门、给基线、退出时复原。
    ///
    /// # 为什么是「一块区域」而不是「一次调用」
    ///
    /// 一条测试通常要调好几次 `with_cell` / 生产函数（`set_content` / `refresh_tabs` /
    /// `key_ops` …），它们**全部**得在同一段独占期里。所以这里不是给单次访问包一层，
    /// 而是给**一段区域**开一个门；区域内照旧写 `with_cell(...)`，一个字都不用改。
    ///
    /// # 它同时把 `CELL` 的**模式状态**清成「什么面板都没开」
    ///
    /// 入口基线：拿到门的那一刻，九个「上一次装进去的模式状态」字段都是空的 ——
    /// 与「新进程刚起来、什么面板都没开」一样。为什么要清：`key_ops` / `search_open` /
    /// `close_prompt_open` 读的是 `CELL`（不是 `&WindowRun`），于是「A 测试断言搜索条
    /// 关着」这件事曾经取决于 **B 测试有没有把搜索条留下**。
    ///
    /// 为什么只清这九样、不整个 `state = None`：别的测试依赖「装一次 `AppState`
    /// 之后它一直在」（`refresh_tabs` / `push_file` 都往它的镜像里写）。清掉整个
    /// 槽会让那些测试在 `unwrap` 上红 —— 那是**另一个**前置条件，不该被这里改。
    ///
    /// `tabs` / `tree` / `results` / `outline` / `preview` 与前面四样同一个病：
    /// 断言读进程级 `CELL`，而 `CELL` 的生命周期是整个测试进程。
    ///
    /// 这条不改变任何生产路径：`with_cell_test` 只在 `#[cfg(test)]` 里存在。
    ///
    /// # 用法（三行，伸缩性来自这里）
    ///
    /// ```ignore
    /// let gate = with_cell_test();      // ① 拿门 + 清基线（测试体在这里就开始了）
    /// …原有测试体，一个字不改…
    /// drop(gate);                       // ② 复位并开门
    /// ```
    ///
    /// ② 写成 `drop(gate)` 而不是靠作用域结束，是因为测试体里常有
    /// `let run = …;` 这类绑定，而 **`drop` 顺序是「后声明的先 drop」** —— `gate` 声明在
    /// 最前面，于是它会**最后**才 drop，那一刻 `CELL` 的复原要等别的绑定都拆完。
    /// 显式 `drop` 把「独占到哪一行」写在纸面上。
    ///
    /// # 为什么进门前要留一份、退出时要还
    ///
    /// 清基线只解决「上一个测试留下的脏状态」，不解决「下一个测试读到我的」。把进门前
    /// 那一份还回去之后，`CELL` 对**任何**不在门内的读者都是稳定的 —— 于是这条测试
    /// 装了什么、读到什么，与它前后跑的是谁完全无关。这是「与顺序无关」的落点，
    /// 也是「不许改断言」的前提：断言仍然断言绝对状态，只是那段绝对状态现在归它独占。
    ///
    /// # 为什么先锁门、再快照
    ///
    /// 反过来会读到别人正在写的中间态。门是唯一允许碰 `CELL` 的凭证，所以快照必须在
    /// 拿到它之后。
    ///
    /// # 不可重入
    ///
    /// 区域内**不许**再调一次本函数（门是不可重入的 `Mutex`，会自我死锁）。已有的复合
    /// 辅助函数（`run_for_sidebar_tests` 之类）因此改成「假定调用方已经拿了门」。
    fn with_cell_test() -> CellGuard {
        let gate = CELL_TEST_GATE.lock().unwrap_or_else(|e| e.into_inner());
        // 快照 = 进门前那一刻的 `CELL`（含 `state` / `first_stats` / `trace` 三项）。
        let saved = with_cell(|c| WindowCell {
            state: c.state.clone(),
            first_stats: c.first_stats.clone(),
            trace: c.trace,
        });
        // 基线：装一份**空白** `AppState`（`state` 本身在，九个模式字段全空）。
        //
        // # 为什么是「装一份干净的」而不是「清一清已有的字段」
        //
        // 历史版本只清字段，前提是「`state` 已经是 `Some`」。那个前提本身是**顺序依赖**：
        // 一条从不装 `AppState` 的测试（比如 `tab_never_reaches…`）之所以曾经绿，是因为
        // **别的**测试碰巧把 `state` 留在了槽里；一旦门的入口不再帮它兜底，它里面那句
        // `if let Some(s) = c.state.as_mut() { … }` 就静默变成空操作 —— 搜索条根本没装上，
        // `key_ops` 于是给出正文模式的 `Edit(Indent)`。
        //
        // 这不是「放宽断言」能救的：断言是对的（搜索条开着时 `Tab` 不许进正文），错的是
        // 前提没有成立过。所以门必须自己把前提造出来 —— 每条测试都从**同一个确定的起点**
        // 出发，与「窗口刚打开、什么都没装过」等价。
        with_cell(|c| {
            c.state = Some(AppState::new(Vec::new(), StatusParts::default()));
            c.first_stats = None;
            c.trace = None;
        });
        CellGuard {
            saved: Some(saved),
            gate: Some(gate),
        }
    }

    #[test]
    fn tier_thresholds_follow_spec_8_2() {
        // SPEC §8.2：< 20 MB 完整；< 200 MB 视口；≥ 200 MB 结构。
        // 这里是「只按字节数判」那条口径（`decide_tier`），行数未知、无超长行。
        use projectdocs_text::Tier;
        assert_eq!(decide_tier(0), Tier::Full.name());
        assert_eq!(decide_tier(20 * 1024 * 1024 - 1), Tier::Full.name());
        assert_eq!(decide_tier(20 * 1024 * 1024), Tier::Viewport.name());
        assert_eq!(decide_tier(200 * 1024 * 1024 - 1), Tier::Viewport.name());
        assert_eq!(decide_tier(200 * 1024 * 1024), Tier::Structural.name());
        // 1 GiB 测试文件落到「结构」档
        assert_eq!(decide_tier(1_073_741_824), Tier::Structural.name());
    }

    #[test]
    fn legacy_decide_tier_agrees_with_tier_for_open() {
        // 「只按字节数判」与「R7 的真实判定」在行数未知、无超长行时必须一致；
        // 不一致就说明 `Tier::decide` 的三条边界被改坏了。
        for bytes in [0u64, 1, 8 << 20, 20 << 20, 200 << 20, 1 << 30] {
            let via_open = tier_for_open(bytes, &IndexState::Disabled, false, None);
            assert_eq!(decide_tier(bytes), via_open.name(), "bytes={bytes}");
        }
    }

    #[test]
    fn tier_for_open_prefers_the_manual_value() {
        // `--tier` 是 SPEC §8.2 唯一允许的切换方式：它压过自动判定。
        use projectdocs_text::Tier;
        for manual in [Tier::Full, Tier::Viewport, Tier::Structural, Tier::Plain] {
            assert_eq!(
                tier_for_open(1 << 30, &IndexState::Disabled, true, Some(manual)),
                manual
            );
        }
    }

    #[test]
    fn tier_for_open_uses_exact_line_counts_only() {
        // 「≥ 200 万行」这一条只有**精确**行数才采信：小文件 + 极多行 → 结构档。
        // `Building` / `Disabled` 给不出精确行数，只能按字节数判。
        use projectdocs_text::Tier;
        // 无行数（`--no-index` / 后台未完成）：3 MiB 的文件是完整档。
        assert_eq!(
            tier_for_open(3 << 20, &IndexState::Disabled, false, None),
            Tier::Full
        );
        // 超长行把 3 MiB 的文件压到纯文本档（SPEC §8.2「超长行」那一栏）。
        assert_eq!(
            tier_for_open(3 << 20, &IndexState::Disabled, true, None),
            Tier::Plain
        );
        // 精确行数 ≥ 200 万：即使只有 3 MiB 也是结构档（`Tier::decide` 的第①条）。
        assert_eq!(
            Tier::decide(3 << 20, Some(3_000_000), false),
            Tier::Structural
        );
    }

    #[test]
    fn tier_for_open_keeps_structural_above_the_long_line_rule() {
        // 结构档压过「超长行 → 纯文本」：300 MB 的文件本来就不做完整高亮。
        use projectdocs_text::Tier;
        assert_eq!(
            tier_for_open(300 << 20, &IndexState::Disabled, true, None),
            Tier::Structural
        );
    }

    // ── 批次 1.1（PLAN §3）：多缓冲的模型层 ─────────────────────────────
    //
    // 容器的单元测试在 `crate::documents` 里（真实打开 5 个文件那一条也在那儿）。
    // 这里测的是**窗口这一侧**：`activate_document` 重建 `AppState` 的那条路径。
    // 它要一个真 `HWND`，而测试里没有窗口 —— 所以按 `set_content` 那几条测试的
    // 同一套做法：只走「不碰 HWND 的那一半」，GDI 调用留给验收脚本。

    /// 造一个能进 `WindowRun` 的单文档容器（打开真文件，走生产打开路径）。
    fn run_with_one_document(file: &projectdocs_testutil::TempPath) -> WindowRun {
        let mut trace = StartupTrace::new(std::time::Instant::now());
        let opened = open_file_indexed(file.str(), false, 10, false, None, &mut trace);
        assert!(opened.error.is_none(), "{:?}", opened.error);
        let editing = Some(Editing::for_test(0));
        let buffer = crate::documents::Buffer::new(
            opened,
            editing,
            file.path().to_path_buf(),
        );
        let run = WindowRun {
            // 窗口句柄在测试里用不到：下面只调不碰 GDI 的那几个函数。
            hwnd: HWND(std::ptr::null_mut()),
            documents: crate::documents::Documents::single(buffer),
            layer: Layer::Eager,
            // **阶段六批次 1**：测试走 classic —— 与生产缺省一致，
            // 于是这些测试测的仍是「今天那条路径」。
            chrome: crate::chrome_mode::ChromeMode::Classic,
            dpi_ok: true,
            wheel_lines: DEFAULT_WHEEL_LINES,
            caret_blink_ms: CARET_BLINK_MS,
            painted: true,
            first_frame: FrameStats::default(),
            committed: true,
            index_timer: None,
            caret_timer: None,
            autosave_mode: crate::save_format::AutoSave::Off,
            autosave_ms: 1000,
            autosave_timer: None,
            title_base: "ProjectDocs — test".into(),
            title_shown: String::new(),
            asking_close: false,
            quit_after_save: false,
            force_quit: false,
            reload_confirm: false,
            block_anchor: None,
            backup_found: None,
            search: None,
            last_search: None,
            // **批次 2.2**：测试里也不建快速打开 —— 与启动路径同一个初值。
            quick: None,
            palette: None,
            // **批次 3.2**：测试里也不建结果列表 —— 与启动路径同一个初值。
            results: None,
            // **批次 4.1**：测试里也不解析大纲 —— 与启动路径同一个初值。
            outline: None,
            outline_dirty: false,
            // **批次 4.3**：测试里也不建预览 —— 与启动路径同一个初值。
            preview: None,
            // **P1**：测试里也不建设置页 —— 与启动路径同一个初值。
            settings: None,
            settings_store: None,
            closing_tab: None,
        close_session: None,
        close_tab_after_save: None,
        asking_ctx: None,
            // **批次 2.1**：测试里也不建树 —— 与启动路径同一个初值。
            tree: None,
            tree_scroll: 0,
            sidebar_open: false,
            // **批次 2.4**：测试里也不读最近文件 —— 与启动路径同一个初值。
            recent: None,
            recent_store: None,
            startup_recent_recorded: false,
        };
        // **批次 4.4 补**：把这份初值真的装进 `CELL`，与 `push_file` 的结尾同一条纪律。
        //
        // 不装的话，`refresh_tabs` 与随后的 `with_cell` 读的是**上一个测试**留下的
        // `AppState`（或 `None`）——「单文档不画标签栏」就会取决于测试执行顺序。
        // 这与 `with_cell_test` 清字段是同一件事的两半：一个保证入口干净，一个保证初值在场。
        if let Some(buf) = run.documents.active() {
            set_content(&buf.opened, 0);
        }
        run
    }

    #[test]
    fn activate_document_rebuilds_the_window_side_from_the_new_buffer() {
        // **1.2 的接线点**：切到下标 1 之后，`AppState` 里必须是**第二个文件**的行。
        //
        // # 它怎么才会红
        //
        // 若 `activate_document` 忘了调 `set_content`（或调的是旧缓冲），
        // 下面的 `viewport.rows[0]` 仍然会是 "alpha" 而不是 "gamma" —— 用户看到的
        // 就是「切了标签但屏幕还是上一个文件」。
        let gate = with_cell_test();
        let a = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "multi-a",
            ".txt",
            b"alpha\nbeta\n",
        );
        let b = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "multi-b",
            ".txt",
            b"gamma\ndelta\n",
        );

        let mut trace = StartupTrace::new(std::time::Instant::now());
        let opened_b = open_file_indexed(b.str(), false, 10, false, None, &mut trace);
        assert!(opened_b.error.is_none());

        let mut run = run_with_one_document(&a);
        run.documents.push(crate::documents::Buffer::new(
            opened_b,
            Some(Editing::for_test(0)),
            b.path().to_path_buf(),
        ));
        assert_eq!(run.documents.active_index(), 1, "push 之后停在新的");
        // 装成「正在看第一个」：把 `active` 拨回 0，再用**生产的那一半**
        // （`set_content`）把 A 的首屏装进 `AppState`。
        //
        // 刻意不调 `activate_document(.., 0)`：那条路径末尾要 `InvalidateRect`，
        // 而这里没有窗口。测试要比的是「切过去之后屏幕上的行变了」，所以起点只要
        // 是一个**可观测的确定状态**就够 —— 用 `set_content` 装 A 的首屏正是它。
        run.documents.switch_to(0);
        {
            let first = run.documents.active().unwrap();
            set_content(&first.opened, 0);
        }
        with_cell(|c| {
            let s = c.state.as_ref().unwrap();
            let text = String::from_utf16(&s.viewport.rows[0].line.units).unwrap();
            assert_eq!(text, "alpha", "起点应当是第一个文件");
        });

        // 真的切过去（这一步要 GDI；测试里用 `PDC_NO_GDI` 的替代品 —— 见下）。
        //
        // `activate_document` 末尾会调 `invalidate`（`InvalidateRect`）与
        // `refresh_highlight`。前者在空 `HWND` 上返回错误但不会 panic（`let _ =`），
        // 后者只读文档 + 算颜色，也不碰 GDI —— 所以这个测试可以在无窗口下跑。
        assert!(activate_document(HWND(std::ptr::null_mut()), &mut run, 1));
        assert_eq!(run.documents.active_index(), 1);
        assert!(
            run.title_base.contains("multi-b"),
            "标题要跟着当前文档：{}",
            run.title_base
        );
        with_cell(|c| {
            let s = c.state.as_ref().unwrap();
            let text = String::from_utf16(&s.viewport.rows[0].line.units).unwrap();
            assert_eq!(text, "gamma", "切过去之后屏幕必须是第二个文件的行");
            assert!(
                s.status_parts.file_name.starts_with("multi-b"),
                "状态栏文件名也要换：{}",
                s.status_parts.file_name
            );
        });
        assert!(
            !run.documents.take_pending_focus(),
            "切换标记被 activate_document 消费掉了"
        );
        drop(gate);
    }

    #[test]
    fn switching_back_and_forth_never_changes_document_contents() {
        // 「切换 active 只改一个下标」这条不变量的**窗口侧**证据：
        // 在两个文档之间来回切 5 次，两个 `Document` 的长度/脏标记/撤销深度一字不变。
        let gate = with_cell_test();
        let a = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "multi-sw-a",
            ".txt",
            b"aaa\n",
        );
        let b = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "multi-sw-b",
            ".txt",
            b"bbbb\n",
        );
        let mut trace = StartupTrace::new(std::time::Instant::now());
        let opened_b = open_file_indexed(b.str(), false, 10, false, None, &mut trace);
        let mut run = run_with_one_document(&a);
        run.documents.push(crate::documents::Buffer::new(
            opened_b,
            Some(Editing::for_test(0)),
            b.path().to_path_buf(),
        ));

        // 在第一个文档里改一笔（这就是「切走之后必须还在」的东西）。
        run.documents.switch_to(0);
        {
            let doc = run.documents.active_mut().unwrap().doc_mut().unwrap();
            doc.insert(0, b"Z").unwrap();
            doc.end_edit();
        }
        let snapshot = |run: &WindowRun| -> Vec<(u64, bool, usize)> {
            run.documents
                .buffers()
                .iter()
                .map(|x| (x.len(), x.is_dirty(), x.doc().unwrap().undo_depth()))
                .collect()
        };
        let before = snapshot(&run);
        for _ in 0..5 {
            activate_document(HWND(std::ptr::null_mut()), &mut run, 1);
            activate_document(HWND(std::ptr::null_mut()), &mut run, 0);
        }
        assert_eq!(snapshot(&run), before, "来回切换不得改动任何文档");
        assert!(run.documents.buffers()[0].is_dirty(), "第一个文档仍然 dirty");
        assert!(!run.documents.buffers()[1].is_dirty());
        assert_eq!(run.documents.buffers()[0].len(), 5);
        assert_eq!(run.documents.buffers()[1].len(), 5);

        drop(gate);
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
        let gate = with_cell_test();
        // 落在仓库内的 `.pdc-tmp/`（见 `projectdocs-testutil` 的模块文档）。
        let file = projectdocs_testutil::TempPath::with_ext("shell/app", "content", ".txt", b"alpha\nbeta\n");
        let mut trace = StartupTrace::new(std::time::Instant::now());
        let r = open_file(file.str(), false, 10, &mut trace);
        assert!(r.error.is_none(), "{:?}", r.error);
        assert_eq!(r.view.rows().len(), 2);

        set_content(&r, 60);
        with_cell(|c| {
            let s = c.state.as_ref().unwrap();
            assert_eq!(s.viewport.rows.len(), 2);
            assert_eq!(s.viewport.top_line, 0);
            assert!(s.message.is_none());
            let text = String::from_utf16(&s.viewport.rows[0].line.units).unwrap();
            assert_eq!(text, "alpha");
            assert!(!s.first_painted);
        });

        drop(gate);
    }

    #[test]
    fn open_file_marks_first_screen_layout() {
        // R3 的核心可测点：`first_screen_layout` 必须在 `first_screen_scan` 之后打出来，
        // 且 `layout_us` 是一个真实测量值（不是 0 占位）。
        let mut data = Vec::new();
        for i in 0..5000 {
            data.extend_from_slice(format!("line {i}\n").as_bytes());
        }
        let file = projectdocs_testutil::TempPath::with_ext("shell/app", "layout", ".txt", &data);

        let mut trace = StartupTrace::new(std::time::Instant::now());
        let r = open_file(file.str(), false, 30, &mut trace);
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
    }

    #[test]
    fn open_failure_shows_a_message_instead_of_rows() {
        let gate = with_cell_test();
        let mut trace = StartupTrace::new(std::time::Instant::now());
        let absent = projectdocs_testutil::TempPath::missing("shell/app", "absent");
        let r = open_file(absent.str(), false, 10, &mut trace);
        assert!(r.error.is_some());
        assert!(r.view.is_empty());
        set_content(&r, 60);
        with_cell(|c| {
            let s = c.state.as_ref().unwrap();
            assert!(s.viewport.rows.is_empty());
            let msg = String::from_utf16(s.message.as_ref().unwrap()).unwrap();
            assert!(msg.contains("打不开这个文件"), "{msg}");
            let status = String::from_utf16(&s.status).unwrap();
            assert!(status.contains("打开失败"), "{status}");
        });

        drop(gate);
    }

    #[test]
    fn trace_guard_clears_slot_on_drop() {
        let gate = with_cell_test();
        let mut t = StartupTrace::new(std::time::Instant::now());
        {
            let _g = install_trace(&mut t);
            with_cell(|c| assert!(c.trace.is_some()));
        }
        with_cell(|c| assert!(c.trace.is_none(), "guard 释放后必须摘掉 trace 指针"));

        drop(gate);
    }

    // ── P6：脏标记 / 标题栏 / 关窗决策的接线 ────────────────────────────

    /// 标题栏文字（不碰 `HWND`：直接拼 `refresh_title` 用的那一条规则）。
    ///
    /// # 为什么抽一个函数
    ///
    /// `refresh_title` 里有一个 `SetWindowTextW`，测试不能调它（没有窗口）。
    /// 而「标题该长什么样」这条**规则**是可以单测的：`* ` 在**最前面**（任务栏
    /// 缩略图会截掉后半段），正文是 `ProjectDocs — <路径>`。
    fn title_for(base: &str, dirty: bool) -> String {
        if dirty {
            format!("* {base}")
        } else {
            base.to_string()
        }
    }

    #[test]
    fn title_gains_a_star_when_dirty_and_loses_it_after_save() {
        // 需求原文：「标题栏：`ProjectDocs — 文件名*`（`*` = dirty），保存后去掉。」
        //
        // 这里走一次**真实的** `Document` 与 `Document::is_dirty` —— 只把
        // 「拼标题」这一步抽出来，不碰 Win32。
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "title-dirty",
            ".txt",
            b"alpha\nbeta\n",
        );
        let mut doc = Document::open(file.path()).unwrap();
        let base = format!("ProjectDocs — {}", file.path().display());

        // ① 刚打开：不 dirty，没有 `*`。
        assert!(!doc.is_dirty());
        assert_eq!(title_for(&base, doc.is_dirty()), base);
        assert!(!title_for(&base, doc.is_dirty()).starts_with('*'));

        // ② 编辑之后：dirty，标题带 `*`。
        doc.insert(0, b"x").unwrap();
        doc.end_edit();
        assert!(doc.is_dirty(), "编辑之后必须 dirty");
        let t = title_for(&base, doc.is_dirty());
        assert!(t.starts_with("* "), "`*` 必须在最前面：{t}");
        assert!(t.contains(&base), "文件名必须还在：{t}");

        // ③ 保存之后：`*` 消失。
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let mut progress = |_: &projectdocs_core::SaveReport| {};
        projectdocs_core::save(&mut doc, Default::default(), &cancel, &mut progress)
            .expect("保存必须成功");
        assert!(!doc.is_dirty(), "保存之后必须干净");
        let t = title_for(&base, doc.is_dirty());
        assert!(!t.contains('*'), "保存之后标题不得再带 *：{t}");
        assert_eq!(t, base);
    }

    #[test]
    fn undoing_back_to_the_save_point_clears_the_dirty_mark() {
        // 需求原文：「撤销回到保存点时 is_dirty() 必须变 false（P3 已实现，你只需
        // 确认界面跟着变，加测试）」。
        //
        // 「界面跟着变」= 标题栏的 `*` 会在下一次 `refresh_title` 里消失。这里用
        // 同一个 `title_for` 规则断言它 —— 因为 `refresh_title` 的唯一输入就是
        // `doc.is_dirty()`。
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "title-undo",
            ".txt",
            b"one\n",
        );
        let mut doc = Document::open(file.path()).unwrap();
        let base = "ProjectDocs — x";
        assert_eq!(title_for(base, doc.is_dirty()), base);

        doc.insert(0, b"typo").unwrap();
        doc.end_edit();
        assert!(title_for(base, doc.is_dirty()).starts_with("* "));

        // 撤销回到打开时的状态 → 干净。
        doc.undo().expect("撤销必须成功");
        doc.end_edit();
        assert!(
            !doc.is_dirty(),
            "撤销回到保存点之后必须变干净（P3 的语义）"
        );
        assert_eq!(
            title_for(base, doc.is_dirty()),
            base,
            "标题栏必须跟着去掉 *"
        );
    }

    #[test]
    fn close_context_reads_the_three_facts_from_the_window_run() {
        // `close_context` 是「决策函数的输入」与「`WindowRun`」之间唯一的桥。
        // 它必须读到三件**独立**的事实（dirty / saving / has_doc），不能猜。
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "close-ctx",
            ".txt",
            b"a\n",
        );
        let mut doc = Document::open(file.path()).unwrap();
        let ctx = crate::close::CloseContext {
            dirty: doc.is_dirty(),
            saving: false,
            asking: false,
            has_doc: true,
            force_quit: false,
        };
        assert_eq!(ctx.dirty, false, "刚打开不 dirty");
        assert_eq!(crate::close::decide(&ctx), crate::close::Action::Quit { backup: false });

        doc.insert(0, b"z").unwrap();
        doc.end_edit();
        let ctx = crate::close::CloseContext {
            dirty: doc.is_dirty(),
            ..ctx
        };
        assert_eq!(crate::close::decide(&ctx), crate::close::Action::Ask);
    }

    // ── P7：搜索条的接线（不测 Win32，测「键走到哪」）────────────────────

    /// **第三级模式拦截**在 `key_ops` 里的接线：搜索条开着时，`key_ops` 必须
    /// 把键交给 `search_panel::key_action`，而不是落到正文。
    ///
    /// # 为什么这条测试值得存在（它是本阶段唯一碰 `CELL` 的新测试）
    ///
    /// `key_ops` 里的三级 `if` 是**唯一**决定「一个按键会改搜索框还是改文档」
    /// 的地方，而它调 `with_cell` 读全局状态 —— 写错了不会有编译错误，只会
    /// 「在搜索框里打字把文档改了」。所以这里装一份 `AppState` 进去，验证三件事：
    ///
    /// 1. 搜条关着时，`Ctrl+F` 产生 `OpenSearch`；
    /// 2. 搜条开着时，`Ctrl+F` **不**再产生 `OpenSearch`（而是被搜索条吞掉 ——
    ///    否则按第二次会重建一个空条，把用户输入的模式清掉）；
    /// 3. 搜条开着时，`Enter` 产生 `Search(Next)` 而**不是** `Edit(Enter)`
    ///    （后者会往文档里插一个换行）。
    #[test]
    fn save_then_close_tab_completes_after_save() {
        // **E02**：保存成功后自动关闭那个标签，不需要第二次 Ctrl+W。
        let gate = with_cell_test();
        let files = run_with_documents(&[
            ("save-close-a", b"aa\n"),
            ("save-close-b", b"bb\n"),
        ]);
        let mut run = run_with_one_document(&files[0]);
        push_file(&mut run, &files[1]);
        run.documents.switch_to(0);
        make_dirty(&mut run, 0);
        run.close_tab_after_save = Some(files[0].path().to_path_buf());
        then_maybe_quit(&mut run, true, false, false);
        assert_eq!(run.documents.len(), 1);
        assert_eq!(run.documents.active().unwrap().path(), files[1].path());
        assert!(run.close_tab_after_save.is_none());
        drop(gate);
    }

    #[test]
    fn reload_keeps_caret_and_selection() {
        // **E03**：重载之后光标/选区还在（偏移未变）。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "reload-caret",
            ".txt",
            b"aa\nbb\n",
        );
        let mut run = run_with_one_document(&file);
        if let Some(ed) = run
            .documents
            .active_mut()
            .and_then(|b| b.editing.as_mut())
        {
            ed.editor.caret = crate::caret::Caret {
                anchor: 2,
                head: 5,
                goal: None,
            };
        }
        reload_active(HWND(std::ptr::null_mut()), &mut run);
        let caret = run
            .documents
            .active()
            .and_then(|b| b.editing.as_ref())
            .map(|e| e.editor.caret)
            .unwrap();
        assert_eq!((caret.anchor, caret.head), (2, 5));
        drop(gate);
    }

    #[test]
    fn tab_dirty_marker_clears_after_save() {
        // **E01**：保存成功后标签上的脏点必须清掉，不能等下一次编辑。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "tab-dirty-save",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        run.chrome = crate::chrome_mode::ChromeMode::Modern;
        make_dirty(&mut run, 0);
        refresh_tabs(&mut run);
        with_cell(|c| {
            let s = c.state.as_ref().unwrap();
            assert!(s.tabs.as_ref().unwrap().dirty[0], "保存前必须是脏点");
        });
        let hwnd = HWND(std::ptr::null_mut());
        assert!(start_save(hwnd, &mut run));
        for _ in 0..2000 {
            if run
                .documents
                .active()
                .and_then(|b| b.save_job.as_ref())
                .is_none_or(|j| j.is_done())
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(poll_save(hwnd, &mut run), "保存必须完成");
        with_cell(|c| {
            let s = c.state.as_ref().unwrap();
            assert!(
                !s.tabs.as_ref().unwrap().dirty[0],
                "保存后标签脏点必须清掉"
            );
        });
        drop(gate);
    }

    #[test]
    fn save_as_applies_selected_format() {
        // **E16**：另存为后也走同一条转码路径。
        let gate = with_cell_test();
        let src = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "as-format-src",
            ".txt",
            b"a\nb\n",
        );
        let dst = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "as-format-dst",
            ".txt",
            b"old\n",
        );
        let mut run = run_with_one_document(&src);
        run.documents.active_mut().unwrap().save_format =
            crate::save_format::SaveFormat {
                encoding: Some(projectdocs_text::Encoding::Utf16Le),
                eol: Some(projectdocs_text::eol::Basic::Crlf),
            };
        let hwnd = HWND(std::ptr::null_mut());
        {
            let buf = run.documents.active_mut().unwrap();
            let doc = buf.doc_mut().unwrap();
            let job = crate::save_worker::SaveJob::spawn_to(
                doc,
                dst.path().to_path_buf(),
                projectdocs_core::SaveOptions::new(),
            )
            .unwrap();
            buf.save_job = Some(job);
        }
        for _ in 0..2000 {
            if run
                .documents
                .active()
                .and_then(|b| b.save_job.as_ref())
                .is_none_or(|j| j.is_done())
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(poll_save(hwnd, &mut run));
        let bytes = std::fs::read(dst.path()).unwrap();
        assert_eq!(&bytes[..2], &[0xFF, 0xFE], "另存为后必须是 UTF-16 LE");
        drop(gate);
    }

    #[test]
    fn hovering_a_disabled_menu_row_sets_the_status_hint() {
        // **E15**：悬停禁用项 → `menu_hint` 给出「为什么不可用」；离开 → 清空。
        // 这个测试同时守着「hover 路径不得在 `with_cell` 里再调 `with_cell`」
        // —— 那样的重入会当场自死锁（本轮真踩过一次）。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "menu-hint",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let hwnd = HWND(std::ptr::null_mut());
        with_cell(|c| {
            let s = c.state.as_mut().unwrap();
            s.chrome_mode = crate::chrome_mode::ChromeMode::Modern;
            s.menu.focus = crate::menu::Focus::Popup(0);
            // 空上下文：任何需要文档的命令都是禁用项。
            s.menu.freeze = Some(crate::commands::CommandContext::default());
            s.popup_last_layout = crate::menu::PopupLayout {
                rect: crate::chrome::Rect { left: 90, top: 90, right: 400, bottom: 300 },
                // 「保存」那一行（菜单 0 的第 2 行 = Save，前面是「新建 / 打开 / 分隔线」）。
                rows: (0..6)
                    .map(|i| crate::menu::PopupRowRect {
                        rect: crate::chrome::Rect {
                            left: 100,
                            top: 100 + i as i32 * 30,
                            right: 300,
                            bottom: 130 + i as i32 * 30,
                        },
                        row: i as usize,
                    })
                    .collect(),
            };
        });
        // 逐行悬停，至少一行会给出原因（「保存」在空上下文里不可用）。
        let mut found = None;
        for i in 0..6 {
            note_chrome_hover(hwnd, 110, 105 + i * 30);
            let hint = with_cell(|c| c.state.as_ref().unwrap().menu_hint.clone());
            if hint.is_some() {
                found = hint;
                break;
            }
        }
        let hint = found.expect("悬停到任一禁用项必须给出原因");
        assert!(hint.contains('—'), "提示要带命令名与原因：{hint}");
        // 离开弹出层 → 提示清空。
        note_chrome_hover(hwnd, 700, 700);
        assert!(with_cell(|c| c.state.as_ref().unwrap().menu_hint.is_none()));
        let _ = &mut run;
        drop(gate);
    }

    #[test]
    fn menu_command_waits_for_release() {
        // **E15**：按下菜单项只记录，不执行；抬起在别处也不执行。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "menu-release",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let hwnd = HWND(std::ptr::null_mut());
        with_cell(|c| {
            let s = c.state.as_mut().unwrap();
            s.chrome_mode = crate::chrome_mode::ChromeMode::Modern;
            s.menu.focus = crate::menu::Focus::Popup(0);
            s.menu.freeze = Some(command_context(&run));
            s.popup_last_layout = crate::menu::PopupLayout {
                rect: crate::chrome::Rect { left: 90, top: 90, right: 400, bottom: 300 },
                rows: vec![crate::menu::PopupRowRect {
                    rect: crate::chrome::Rect { left: 100, top: 100, right: 300, bottom: 130 },
                    row: 0,
                }],
            };
        });
        assert!(menu_click(hwnd, &mut run, 110, 105, false, false));
        assert_eq!(run.documents.len(), 1, "按下不能执行 New");
        assert_eq!(
            with_cell(|c| c.state.as_ref().unwrap().menu.pressed),
            Some((0, 0))
        );
        assert!(menu_click(hwnd, &mut run, 500, 500, false, true));
        assert_eq!(run.documents.len(), 1, "抬起在别处不能执行");
        drop(gate);
    }

    #[test]
    fn refresh_tree_from_disk_sees_new_files() {
        // **E18**：重新读根目录后，新文件出现在树里。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "tree-refresh-open",
            ".txt",
            b"x\n",
        );
        let root = file.path().parent().unwrap().to_path_buf();
        let mut run = run_with_one_document(&file);
        let mut tree = crate::filetree::Tree::new(root.clone());
        tree.open(&crate::filetree::RealFs);
        run.tree = Some(tree);
        run.sidebar_open = true;
        refresh_tree(&mut run);
        let new_name = format!("b-refresh-{}.txt", std::process::id());
        std::fs::write(root.join(&new_name), b"b\n").unwrap();
        refresh_tree_from_disk(HWND(std::ptr::null_mut()), &mut run);
        let names: Vec<String> = run
            .tree
            .as_ref()
            .unwrap()
            .rows(5000)
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert!(names.iter().any(|n| n == &new_name), "{names:?}");
        let _ = std::fs::remove_file(root.join(&new_name));
        drop(gate);
    }

    #[test]
    fn escape_closes_tree_sidebar() {
        // **E18**：Esc（无修饰键）关树；带修饰键或树没开时不抢。
        assert!(escape_closes_tree(0x1B, false, false, true));
        assert!(!escape_closes_tree(0x1B, true, false, true));
        assert!(!escape_closes_tree(0x1B, false, true, true));
        assert!(!escape_closes_tree(0x1B, false, false, false));
    }

    #[test]
    fn status_encoding_and_language_segments_open_pickers() {
        // **E16**：编码段打开「保存格式」过滤的命令面板；语言段打开语言列表。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "status-pickers",
            ".rs",
            b"fn main() {}\n",
        );
        let mut run = run_with_one_document(&file);
        let hwnd = HWND(std::ptr::null_mut());
        let rect = crate::chrome::Rect {
            left: 0,
            top: 500,
            right: 80,
            bottom: 600,
        };
        with_cell(|c| {
            c.state.as_mut().unwrap().status_segments =
                vec![(rect, "UTF-8".to_string())];
        });
        assert!(status_segment_click(hwnd, &mut run, 10, 520));
        let p = run.palette.as_ref().expect("必须打开命令面板");
        assert!(!p.languages);
        assert_eq!(p.query, "保存格式");
        assert!(!p.rows.is_empty(), "过滤词必须命中保存格式命令");
        close_palette(hwnd, &mut run);

        with_cell(|c| {
            c.state.as_mut().unwrap().status_segments =
                vec![(rect, "Rust".to_string())];
        });
        assert!(status_segment_click(hwnd, &mut run, 10, 520));
        assert!(run.palette.as_ref().unwrap().languages);
        close_palette(hwnd, &mut run);

        set_language(hwnd, &mut run, projectdocs_text::Lang::Markdown);
        assert_eq!(run.documents.active().unwrap().lang, projectdocs_text::Lang::Markdown);
        drop(gate);
    }

    #[test]
    fn save_with_conversion_writes_utf16_and_eol() {
        // **E16**：保存时按选择转成 UTF-16 LE + CRLF，并接管新内容。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "save-utf16",
            ".txt",
            b"a\nb\n",
        );
        let mut run = run_with_one_document(&file);
        run.documents.active_mut().unwrap().save_format =
            crate::save_format::SaveFormat {
                encoding: Some(projectdocs_text::Encoding::Utf16Le),
                eol: Some(projectdocs_text::eol::Basic::Crlf),
            };
        let hwnd = HWND(std::ptr::null_mut());
        assert!(start_save(hwnd, &mut run), "转码保存应成功");
        let bytes = std::fs::read(file.path()).unwrap();
        assert_eq!(&bytes[..2], &[0xFF, 0xFE], "必须有 UTF-16 LE BOM");
        let text = String::from_utf16(
            &bytes[2..]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(text, "a\r\nb\r\n");
        with_cell(|c| assert!(c.state.as_ref().unwrap().convert.is_none()));
        drop(gate);
    }

    #[test]
    fn status_position_segment_opens_goto() {
        // **E16**：状态栏「行 N」段可点，等价于 Ctrl+G。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "status-goto",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        with_cell(|c| {
            c.state.as_mut().unwrap().status_segments = vec![(
                crate::chrome::Rect {
                    left: 0,
                    top: 500,
                    right: 60,
                    bottom: 600,
                },
                "行 12".to_string(),
            )];
        });
        let hwnd = HWND(std::ptr::null_mut());
        assert!(status_segment_click(hwnd, &mut run, 10, 520));
        with_cell(|c| assert!(c.state.as_ref().unwrap().prompt.is_some()));
        drop(gate);
    }

    #[test]
    fn search_bar_button_click_toggles_case() {
        // **E17**：点 `Aa` 与按 Alt+C 走同一条动作。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "search-button-click",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let hwnd = HWND(std::ptr::null_mut());
        open_search(hwnd, &mut run, false);
        let buttons = search_button_layout(0, 800, 0, 28, 1.0);
        with_cell(|c| c.state.as_mut().unwrap().search_buttons = buttons.clone());
        let aa = buttons.iter().find(|b| b.id == 1).unwrap();
        assert!(!run.search.as_ref().unwrap().panel.options().case_sensitive);
        assert!(search_button_click(
            hwnd,
            &mut run,
            aa.rect.left + 2,
            aa.rect.top + 2
        ));
        assert!(run.search.as_ref().unwrap().panel.options().case_sensitive);
        drop(gate);
    }

    #[test]
    fn search_bar_buttons_have_hit_rects() {
        // **E17**：五个按钮从搜索条右缘向左排，id 与位置一一对应。
        let buttons = search_button_layout(0, 800, 28, 28, 1.0);
        assert_eq!(buttons.len(), 5);
        assert_eq!(buttons.iter().map(|b| b.id).collect::<Vec<_>>(), vec![3, 4, 1, 2, 0]);
        assert_eq!(buttons.last().unwrap().rect.right, 796, "最右是 ×");
        assert!(buttons.iter().all(|b| b.rect.contains(b.rect.left + 1, b.rect.top + 1)));
    }

    #[test]
    fn tree_double_click_toggles_once() {
        // **E18**：第一次按下 toggle，第二次（双击）不再 toggle。
        assert!(tree_click_should_toggle(1));
        assert!(!tree_click_should_toggle(2));
    }

    #[test]
    fn menu_mnemonic_works_after_alt() {
        // **E15**：Alt 之后菜单栏有焦点，裸 `F` 直接打开「文件」菜单。
        let gate = with_cell_test();
        with_cell(|c| {
            let s = c.state.as_mut().unwrap();
            s.chrome_mode = crate::chrome_mode::ChromeMode::Modern;
            s.menu.focus = crate::menu::Focus::MenuBar;
        });
        let route = menu_key_event(
            HWND(std::ptr::null_mut()),
            0x46, // F
            false,
            false,
            false,
        );
        assert_eq!(route, MenuKeyRoute::Handled);
        with_cell(|c| {
            assert!(
                matches!(
                    c.state.as_ref().unwrap().menu.focus,
                    crate::menu::Focus::Popup(0)
                ),
                "F 必须打开文件菜单"
            );
        });
        drop(gate);
    }

    #[test]
    fn results_poll_does_not_refresh_when_unchanged() {
        // **E22**：结果集没变时 poll_results 不再重排/重绘。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "results-poll",
            ".txt",
            b"x\n",
        );
        let mut run = run_with_one_document(&file);
        let root = quick_root_for(&run);
        run.results = Some(ResultsState::new(root, "needle"));
        let hwnd = HWND(std::ptr::null_mut());
        assert!(poll_results(hwnd, &mut run), "第一次要建立绘制镜像");
        assert!(
            !poll_results(hwnd, &mut run),
            "内容没变时不许再刷新"
        );
        drop(gate);
    }

    #[test]
    fn project_search_query_comes_from_document_memory() {
        // **E21**：脏文档里刚改过的选区必须按内存内容搜，不能按偏移读磁盘旧字节。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "search-memory",
            ".txt",
            b"foo\n",
        );
        let mut run = run_with_one_document(&file);
        {
            let ed = run
                .documents
                .active_mut()
                .and_then(|b| b.editing.as_mut())
                .unwrap();
            ed.editor.caret = crate::caret::Caret {
                anchor: 0,
                head: 3,
                goal: None,
            };
        }
        run.documents
            .active_mut()
            .unwrap()
            .doc_mut()
            .unwrap()
            .replace(0, 3, b"bar")
            .unwrap();
        run.documents
            .active_mut()
            .unwrap()
            .doc_mut()
            .unwrap()
            .flush();
        assert_eq!(
            selected_text_one_line(&mut run).as_deref(),
            Some("bar"),
            "查询词必须来自内存文档，而不是磁盘上的 foo"
        );
        drop(gate);
    }

    #[test]
    fn second_ctrl_p_keeps_quick_query() {
        // **E20**：第二次 Ctrl+P 不重开会话、不丢已输入查询。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "second-ctrl-p",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let hwnd = HWND(std::ptr::null_mut());
        open_quick_open(hwnd, &mut run);
        assert!(run.quick.is_some());
        quick_char(hwnd, &mut run, 'a');
        assert_eq!(run.quick.as_ref().unwrap().overlay.query(), "a");
        open_quick_open(hwnd, &mut run);
        assert_eq!(
            run.quick.as_ref().unwrap().overlay.query(),
            "a",
            "第二次 Ctrl+P 不许丢掉查询串"
        );
        close_quick_open(hwnd, &mut run);
        drop(gate);
    }

    #[test]
    fn non_markdown_commands_match_keys() {
        // **E19**：菜单禁用「大纲/预览」；键盘按同一判据不打开空侧栏。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "non-md",
            ".txt",
            b"plain\n",
        );
        let mut run = run_with_one_document(&file);
        let hwnd = HWND(std::ptr::null_mut());
        open_outline(hwnd, &mut run);
        assert!(run.outline.is_none(), "非 Markdown 不开大纲");
        open_preview(hwnd, &mut run);
        assert!(run.preview.is_none(), "非 Markdown 不开预览");
        with_cell(|c| {
            let s = c.state.as_ref().unwrap();
            assert!(
                s.save_status.as_deref().unwrap_or("").contains("Markdown"),
                "必须说明原因：{:?}",
                s.save_status
            );
        });
        drop(gate);
    }

    #[test]
    fn save_as_records_the_new_path_as_recent() {
        // **E04**：另存为之后新路径必须进最近文件。
        let gate = with_cell_test();
        let src = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "recent-src",
            ".txt",
            b"aa\n",
        );
        let dst = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "recent-dst",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&src);
        run.recent_store = Some(
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(".pdc-tmp/recent-e04"),
        );
        let _ = std::fs::remove_dir_all(run.recent_store.as_ref().unwrap());
        settle_save_as(&mut run, dst.path());
        let recent = run.recent.as_ref().expect("settle_save_as 必须刷新 recent");
        assert!(
            recent.list.entries().iter().any(|p| p == dst.path()),
            "最近文件必须包含新路径：{:?}",
            recent.list.entries()
        );
        drop(gate);
    }

    #[test]
    fn caret_blink_timer_toggles() {
        // **E12**：定时器一次切换一个相位；run_op 把相位重置为亮。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "caret-blink",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let hwnd = HWND(std::ptr::null_mut());
        assert!(with_cell(|c| c.state.as_ref().unwrap().caret_on));
        blink_caret(hwnd, &mut run);
        assert!(!with_cell(|c| c.state.as_ref().unwrap().caret_on));
        blink_caret(hwnd, &mut run);
        assert!(with_cell(|c| c.state.as_ref().unwrap().caret_on));
        blink_caret(hwnd, &mut run);
        run_op(hwnd, &mut run, ScrollOp::Scroll(crate::scroll::ScrollRequest::Lines(1)));
        assert!(with_cell(|c| c.state.as_ref().unwrap().caret_on));
        assert_eq!(blink_toggle(true), false);
        drop(gate);
    }

    /// **修复（窗口一直在闪烁）**：光标闪烁只失效「行首竖线 → 光标右缘」那一段。
    ///
    /// # 造红方式
    ///
    /// 把 `caret_band_rect` 换回「正文带整块」（`left/right/top/bottom` 全取 `body`）
    /// —— 第二条断言的面积比立刻红。这正是修之前的行为：每 530 ms 整块正文失效一次。
    #[test]
    fn the_caret_blink_invalidates_the_caret_row_not_the_whole_body() {
        let body = crate::chrome::Rect {
            left: 0,
            top: 168,
            right: 1024,
            bottom: 572,
        };
        // 光标：客户区 x=100，正文带内相对 y=160（第 5 行），4×40。
        let wr = caret_band_rect(body, 100, 160, 4, 40);

        // ① 必须盖住光标本身（含右缘那 2 px 余量）。
        assert!(wr.left <= 100, "左缘 {} 没盖住光标", wr.left);
        assert!(wr.right >= 104, "右缘 {} 没盖住光标", wr.right);
        assert!(wr.top <= 168 + 160, "上缘 {} 比光标还高", wr.top);
        assert!(wr.bottom >= 168 + 160 + 40, "下缘 {} 比光标还低", wr.bottom);
        // ② 必须盖住行首竖线：`view::draw_frame` 的 `current_edge` 从正文带左缘起画 2 px。
        assert_eq!(wr.left, body.left, "行首竖线在 body.left，左缘必须与它对齐");
        assert!(wr.right >= body.left + 2);

        // ③ 面积必须远小于正文带 —— 这条是「别再把整块正文刷一遍」的量化口径。
        let area = (wr.right - wr.left) * (wr.bottom - wr.top);
        let body_area = body.width() * body.height();
        assert!(
            area * 20 < body_area,
            "光标闪烁的失效面积 {area} 超过了正文带的 1/20（正文带 {body_area}）—— \
             这等价于「每次闪烁重画整块正文」，正文会一闪一闪"
        );
    }

    /// 正文带左侧还有别的东西（文件树侧栏 / 行号槽加宽）时，左缘取的是 `body.left`。
    #[test]
    fn the_caret_band_starts_at_the_body_left_edge() {
        let body = crate::chrome::Rect {
            left: 240,
            top: 60,
            right: 1200,
            bottom: 700,
        };
        let wr = caret_band_rect(body, 512, 80, 3, 36);
        assert_eq!(wr.left, 240, "左边有侧栏时也必须盖住行首竖线");
        assert!(wr.right >= 515);
        assert_eq!(wr.top, 60 + 80);
        assert_eq!(wr.bottom, 60 + 80 + 36);
    }

    /// 光标矩形还没算出来（`caret_px == None`）时，`blink_caret` 不能静默什么都不做：
    /// 它必须退回「整块正文」失效 —— 相位变了却没有像素更新是最难查的一类 bug。
    #[test]
    fn blinking_without_a_caret_rect_falls_back_to_the_whole_body() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "caret-blink-norect",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let hwnd = HWND(std::ptr::null_mut());
        // 没有窗口 → `caret_pixel` 拿不到度量；无论它给出 `None` 还是矩形，
        // 这一步都必须只动相位、不 panic。
        let before = with_cell(|c| c.state.as_ref().unwrap().caret_on);
        blink_caret(hwnd, &mut run);
        let after = with_cell(|c| c.state.as_ref().unwrap().caret_on);
        assert_ne!(before, after, "相位必须翻转");
        // 记账仍然是「正文」那一条带（`paint` 会再并上系统的失效矩形）。
        assert!(
            with_cell(|c| c.state.as_ref().unwrap().pending.body),
            "pending 必须记成正文带，否则 `for_paint_rect` 会漏掉这一次重画"
        );
        drop(gate);
    }

    #[test]
    fn transient_status_expires() {
        // **E08**：5 秒后提示自动消失；持续进度会刷新 deadline。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "status-expire",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        set_save_status(Some("临时提示".into()));
        with_cell(|c| {
            let s = c.state.as_mut().unwrap();
            assert!(s.save_status.is_some());
            s.status_deadline = Some(std::time::Instant::now());
        });
        poll_status(HWND(std::ptr::null_mut()), &mut run);
        with_cell(|c| {
            assert!(c.state.as_ref().unwrap().save_status.is_none());
            assert!(c.state.as_ref().unwrap().status_deadline.is_none());
        });
        drop(gate);
    }

    #[test]
    fn close_background_tab_keeps_active() {
        // **E02**：关一个干净的后台标签不切换活动文档。
        let gate = with_cell_test();
        let files = run_with_documents(&[
            ("bg-close-a", b"aa\n"),
            ("bg-close-b", b"bb\n"),
            ("bg-close-c", b"cc\n"),
        ]);
        let mut run = run_with_one_document(&files[0]);
        push_file(&mut run, &files[1]);
        push_file(&mut run, &files[2]);
        run.documents.switch_to(0);
        let hwnd = HWND(std::ptr::null_mut());
        assert!(request_close_tab_at(hwnd, &mut run, 1));
        assert_eq!(run.documents.len(), 2);
        assert_eq!(
            run.documents.active().unwrap().path(),
            files[0].path(),
            "活动标签必须还是 a"
        );
        drop(gate);
    }

    #[test]
    fn ctrl_shift_z_redoes() {
        // **D05**：Ctrl+Shift+Z 是重做；Ctrl+Z 仍是撤销。
        let _gate = with_cell_test();
        const VK_Z: u16 = 0x5A;
        assert_eq!(
            key_ops(VK_Z, true, true, false, false),
            vec![ScrollOp::Edit(EditKey::Redo)]
        );
        assert_eq!(
            key_ops(VK_Z, true, false, false, false),
            vec![ScrollOp::Edit(EditKey::Undo)]
        );
    }

    #[test]
    fn multi_cursor_keys_map_to_the_right_actions() {
        let _gate = with_cell_test();
        const VK_UP: u16 = 0x26;
        const VK_DOWN: u16 = 0x28;
        const VK_D: u16 = 0x44;
        const VK_L: u16 = 0x4C;
        const VK_ESCAPE: u16 = 0x1B;

        assert_eq!(
            key_ops(VK_UP, true, false, true, false),
            vec![ScrollOp::Edit(EditKey::AddCursorUp)],
            "Ctrl+Alt+↑ 是加光标，不是 `Ctrl+↑` 的视口滚动"
        );
        assert_eq!(
            key_ops(VK_DOWN, true, false, true, false),
            vec![ScrollOp::Edit(EditKey::AddCursorDown)]
        );
        assert_eq!(
            key_ops(VK_D, true, false, false, false),
            vec![ScrollOp::Edit(EditKey::AddNextOccurrence)]
        );
        assert_eq!(
            key_ops(VK_D, true, true, false, false),
            vec![ScrollOp::Edit(EditKey::SkipNextOccurrence)]
        );
        assert_eq!(
            key_ops(VK_L, true, true, false, false),
            vec![ScrollOp::Edit(EditKey::SelectAllOccurrences)]
        );
        assert_eq!(
            key_ops(VK_ESCAPE, false, false, false, false),
            vec![ScrollOp::Escape],
            "Esc 由 run_op 决定「先收光标还是取消保存」"
        );
    }

    #[test]
    fn the_search_bar_intercepts_keys_before_they_reach_the_document() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "search-keys",
            ".txt",
            b"alpha\nbeta\n",
        );
        let r = open_file_indexed(file.str(), false, 26, false, None, &mut StartupTrace::new(std::time::Instant::now()));
        set_content(&r, 0);

        const VK_F: u16 = 0x46;
        const VK_H: u16 = 0x48;
        const VK_RETURN: u16 = 0x0D;
        const VK_ESCAPE: u16 = 0x1B;
        const VK_X: u16 = 0x58;

        // ① 搜条关着：`Ctrl+F` / `Ctrl+H` 打开对应的条。
        assert_eq!(
            key_ops(VK_F, true, false, false, false),
            vec![ScrollOp::OpenSearch { replace: false }]
        );
        assert_eq!(
            key_ops(VK_H, true, false, false, false),
            vec![ScrollOp::OpenSearch { replace: true }]
        );

        // ② 装上搜索条（`note_search` 要 `&mut WindowRun`，所以这里直接写两处
        //    状态 —— 生产路径只有一个写入点，而这条测试要验的是**读取**那一侧）。
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.search_bar = Some(SearchBar {
                    panel: crate::search_panel::Panel::new(false),
                    display: view::to_wide("查找："),
                });
            }
        });

        // ③ 搜条开着：`Enter` 走搜索（下一处），**不是**往文档插换行。
        assert_eq!(
            key_ops(VK_RETURN, false, false, false, false),
            vec![ScrollOp::Search(crate::search_panel::Action::Next)],
            "搜索条开着时 Enter 必须是「下一处」，不能是 `Edit(Enter)`"
        );
        // ④ `Esc` 走搜索的关闭（而不是 `CancelSave`）。
        assert_eq!(
            key_ops(VK_ESCAPE, false, false, false, false),
            vec![ScrollOp::Search(crate::search_panel::Action::Escape)]
        );
        // ⑤ 普通字母键被**吞掉**（空 `Vec`），绝不落成 `TypeChar`。
        assert!(
            key_ops(VK_X, false, false, false, false).is_empty(),
            "搜索条开着时字母键必须被吞掉（否则会改文档）"
        );
        // ⑥ `Ctrl+F` 在搜条开着时不再产生 `OpenSearch`（不清空用户输入）。
        assert!(
            key_ops(VK_F, true, false, false, false).is_empty(),
            "搜条已经开着时 Ctrl+F 不该重建它"
        );
        // ⑦ 退格走搜索框。
        assert_eq!(
            key_ops(0x08, false, false, false, false),
            vec![ScrollOp::SearchBackspace]
        );

        // 收尾：把搜条关掉，免得影响同一二进制里的其它测试。
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.search_bar = None;
            }
        });
        drop(gate);
    }

    // ── 0.2：`Tab` 的四种模式（FR-2.6）──────────────────────────────────

    #[test]
    fn tab_in_the_body_inserts_an_indent_and_shift_tab_outdents() {
        // 前提：正文模式下三层拦截都不生效（关窗对话框没开、搜索条没开、输入条没开）。
        let gate = with_cell_test();
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.close_dialog = None;
                s.search_bar = None;
                s.prompt = None;
            }
        });
        const VK_TAB: u16 = 0x09;
        // 正文 + `Tab` → 插入缩进（不是滚动、不是吞掉）。
        assert_eq!(
            key_ops(VK_TAB, false, false, false, false),
            vec![ScrollOp::Edit(EditKey::Indent)],
            "正文模式 `Tab` 必须产生 Indent"
        );
        // 正文 + `Shift+Tab` → 反缩进。
        assert_eq!(
            key_ops(VK_TAB, false, true, false, false),
            vec![ScrollOp::Edit(EditKey::Outdent)],
            "正文模式 `Shift+Tab` 必须产生 Outdent"
        );
        // `Ctrl+Tab` 在 `Ctrl` 那一支就返回了 —— 它**不是**缩进，而是切标签
        // （**批次 1.2** 接上的）。这条断言的意图从 0.2 起就是「别让它落到正文
        // 的 Tab 分支」：那时答案是「什么都不做」（空 `Vec`），现在答案是一个
        // `CycleTab`。判据取「不是 Indent / Outdent」而不是「是某个具体值」——
        // 后面那半句才是这条测试真正要守的东西。
        let cycle = key_ops(VK_TAB, true, false, false, false);
        assert!(
            !cycle
                .iter()
                .any(|op| matches!(op, ScrollOp::Edit(EditKey::Indent | EditKey::Outdent))),
            "`Ctrl+Tab` 不该落到正文的 Tab 分支（插缩进）：{cycle:?}"
        );
        assert_eq!(
            cycle,
            vec![ScrollOp::CycleTab { forward: true }],
            "`Ctrl+Tab` 在正文模式下必须是切标签"
        );
        // `Ctrl+Shift+Tab` 是反向 —— 同一个分支，方向由 `shift` 决定。
        assert_eq!(
            key_ops(VK_TAB, true, true, false, false),
            vec![ScrollOp::CycleTab { forward: false }]
        );

        drop(gate);
    }

    #[test]
    fn ctrl_digits_activate_the_nth_tab_and_nine_means_last() {
        let gate = with_cell_test();
        for (vk, want) in [(0x31u16, 0usize), (0x32, 1), (0x38, 7)] {
            assert_eq!(
                key_ops(vk, true, false, false, false),
                vec![ScrollOp::ActivateTab(want)],
                "Ctrl+{}",
                vk - 0x30
            );
        }
        assert_eq!(
            key_ops(0x39, true, false, false, false),
            vec![ScrollOp::ActivateTab(usize::MAX)],
            "Ctrl+9 = 最后一个"
        );
        assert!(
            key_ops(0x31, true, true, false, false).is_empty(),
            "Ctrl+Shift+1 不是位置性快捷键"
        );
        drop(gate);
    }

    #[test]
    fn dragging_swallows_every_key_except_escape() {
        let gate = with_cell_test();
        with_cell(|c| {
            let s = c
                .state
                .get_or_insert_with(|| AppState::new(Vec::new(), StatusParts::default()));
            s.tab_drag = Some(crate::tabbar::Drag {
                from: 0,
                start_x: 0,
                start_y: 0,
                active: true,
                insert: 1,
            });
        });
        assert_eq!(
            key_ops(0x1B, false, false, false, false),
            vec![ScrollOp::CancelTabDrag],
            "Esc 取消拖动"
        );
        assert!(
            key_ops(0x41, false, false, false, false).is_empty(),
            "拖动期间字母键不能进文档"
        );
        assert!(
            key_ops(0x57, true, false, false, false).is_empty(),
            "拖动期间 Ctrl+W 不能关标签"
        );
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.tab_drag = None;
            }
        });
        drop(gate);
    }

    #[test]
    fn tab_never_reaches_the_document_in_any_intercepting_mode() {
        // **0.2 的回归护栏**：新加的 `VK_TAB` 分支必须写在三层拦截**之后**。
        // 判据是「不能产生 `Edit(Indent)` / `Edit(Outdent)`」—— 任何一条模式
        // 里出现它，就说明分支被挪到了前面。
        let gate = with_cell_test();
        const VK_TAB: u16 = 0x09;

        // ① 输入条（`Ctrl+G`）开着：保持现状 —— 吞掉（空 `Vec`）。
        //    注意 `prompt_open` 是**参数**，不读全局状态；这里直接传 `true`。
        for shift in [false, true] {
            assert!(
                key_ops(VK_TAB, false, shift, false, true).is_empty(),
                "输入条模式下 Tab（shift={shift}）必须被吞掉，不能进正文"
            );
        }

        // ② 搜索条开着：替换条切字段、查找条吞掉；两种都不能碰正文。
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.close_dialog = None;
                s.search_bar = Some(SearchBar {
                    panel: crate::search_panel::Panel::new(true),
                    display: view::to_wide("查找："),
                });
            }
        });
        assert_eq!(
            key_ops(VK_TAB, false, false, false, false),
            vec![ScrollOp::Search(crate::search_panel::Action::SwitchField)],
            "替换条里 Tab 必须是「切字段」，不能是 Indent"
        );
        assert_eq!(
            key_ops(VK_TAB, false, true, false, false),
            vec![ScrollOp::Search(crate::search_panel::Action::SwitchField)],
            "替换条里 Shift+Tab 与 Tab 同义（原文行为，本批次不改）"
        );
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.search_bar = Some(SearchBar {
                    panel: crate::search_panel::Panel::new(false),
                    display: view::to_wide("查找："),
                });
            }
        });
        for shift in [false, true] {
            assert!(
                key_ops(VK_TAB, false, shift, false, false).is_empty(),
                "查找条里 Tab（shift={shift}）必须被吞掉，不能进正文"
            );
        }

        // ③ 关窗确认对话框开着：`Tab` / `Shift+Tab` 改成**移动焦点**（P6 重做）。
        //
        // 它仍然是「不能进正文」—— 只是不再被吞掉，而是变成一条对话框内的动作
        // （`DialogFocus`）。这一条与「对话框像对话框那样用」是同一件事：
        // 三个按钮、一个焦点、`Tab` 换焦点、`Enter` 按下它。
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.search_bar = None;
                s.close_dialog = Some(crate::close::Dialog::new("测试.txt"));
            }
        });
        for (shift, want) in [(false, 1), (true, -1)] {
            assert_eq!(
                key_ops(VK_TAB, false, shift, false, false),
                vec![ScrollOp::DialogFocus(want)],
                "关窗对话框上 Tab（shift={shift}）必须是焦点移动，绝不能进正文"
            );
        }
        // `Enter` = 按下当前焦点那个按钮；`←` `→` 也是焦点移动。
        // （`VK_RETURN` / `VK_LEFT` / `VK_RIGHT` 在本测试里就地写数值 —— 与
        // `VK_TAB` 同一条纪律：单测不引 `windows` 常量，改的是「这个键位是否被认」，
        // 不是「枚举叫什么」。）
        assert_eq!(
            key_ops(0x0D, false, false, false, false),
            vec![ScrollOp::DialogConfirm]
        );
        assert_eq!(
            key_ops(0x25, false, false, false, false),
            vec![ScrollOp::DialogFocus(-1)]
        );
        assert_eq!(
            key_ops(0x27, false, false, false, false),
            vec![ScrollOp::DialogFocus(1)]
        );

        // 收尾：把面板关掉，免得影响同一二进制里的其它测试。
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.close_dialog = None;
            }
        });

        drop(gate);
    }

    /// **批次 −1.2（阶段六）**：四种模式拦截把标签 / 侧边栏的键**也吞掉**。
    ///
    /// # 它守的是什么（一条既有的文档—代码分叉）
    ///
    /// 三处文档曾写着 `Ctrl+Tab` / `Ctrl+W` / `Ctrl+B`「**不**被模式拦截吞掉」：
    /// `tabbar.rs` 的模块文档、`ScrollOp::CycleTab`、`ScrollOp::ToggleSidebar`。
    /// 而 `key_ops` 里那四层拦截各自**更早 `return`**，`Ctrl` 组根本走不到 ——
    /// 代码是对的，文档把设计意图写成了实现事实。
    ///
    /// 这条测试把「实际行为」钉住：四种模式下那三个键（+ `Ctrl+Shift+Tab`）都返回
    /// 空 `Vec`。将来谁想**改变**行为（让它们穿过拦截），必须先改这条断言并回答
    /// 「那时用户正在回答的那个问题怎么办」。
    ///
    /// # 它怎么才会红
    ///
    /// 把输入条那段 `if prompt_open { return … }` 改成只吞 `Ctrl` 之外的键 →
    /// 第 ① 组红。把搜索条 / 快速打开 / 关窗对话框任意一段的早返回挪到 `Ctrl` 组之后
    /// → 对应那一组红。
    #[test]
    fn intercepting_modes_swallow_tab_and_sidebar_keys() {
        use windows::Win32::UI::Input::KeyboardAndMouse as K;
        let gate = with_cell_test();

        let tab = K::VK_TAB.0;
        let w = K::VK_W.0;
        let b = K::VK_B.0;
        // 四个组合：(vk, ctrl, shift) —— 全部应当被吞掉。
        let combos: [(u16, bool, bool); 4] = [
            (tab, true, false), // Ctrl+Tab
            (tab, true, true),  // Ctrl+Shift+Tab
            (w, true, false),   // Ctrl+W
            (b, true, false),   // Ctrl+B
        ];

        // ① 输入条（`prompt_open` 是参数）。
        for (vk, ctrl, shift) in combos {
            assert!(
                key_ops(vk, ctrl, shift, false, true).is_empty(),
                "输入条开着时 vk={vk} ctrl={ctrl} shift={shift} 必须被吞掉"
            );
        }

        // ② 搜索条。
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.search_bar = Some(SearchBar {
                    panel: crate::search_panel::Panel::new(false),
                    display: view::to_wide("查找："),
                });
            }
        });
        for (vk, ctrl, shift) in combos {
            assert!(
                key_ops(vk, ctrl, shift, false, false).is_empty(),
                "搜索条开着时 vk={vk} ctrl={ctrl} shift={shift} 必须被吞掉"
            );
        }

        // ③ 快速打开。
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.search_bar = None;
                s.quick = Some(crate::view::QuickPanel {
                    layout: Default::default(),
                    prompt: view::to_wide("打开："),
                    rows: Vec::new(),
                    selected: None,
                    is_dir: Vec::new(),
                    is_recent: false,
                });
            }
        });
        for (vk, ctrl, shift) in combos {
            assert!(
                key_ops(vk, ctrl, shift, false, false).is_empty(),
                "快速打开开着时 vk={vk} ctrl={ctrl} shift={shift} 必须被吞掉"
            );
        }

        // ④ 关窗对话框。这一层有两重保护：`key_ops` 自己的早返回，
        //    以及 `handle_key` 在进 `key_ops` **之前**把 `Ctrl`/`Shift` 归零。
        //    这里测的是 `key_ops` 那一重（归零在 `handle_key`，不经由它）。
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.quick = None;
                s.close_dialog = Some(crate::close::Dialog::new("测试.txt"));
            }
        });
        for (vk, ctrl, shift) in combos {
            assert!(
                key_ops(vk, ctrl, shift, false, false).is_empty(),
                "关窗对话框开着时 vk={vk} ctrl={ctrl} shift={shift} 必须被吞掉"
            );
        }

        // 收尾：回到「什么都没有开」。
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.close_dialog = None;
            }
        });
        drop(gate);
    }

    #[test]
    fn dropped_paths_open_as_tabs() {
        // **E10**：WM_DROPFILES 取出的路径走同一条开放路径。
        let gate = with_cell_test();
        let a = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "drop-a",
            ".txt",
            b"aa\n",
        );
        let b = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "drop-b",
            ".txt",
            b"bb\n",
        );
        let mut run = run_with_one_document(&a);
        let hwnd = HWND(std::ptr::null_mut());
        run_op(hwnd, &mut run, ScrollOp::OpenPaths(vec![b.path().to_path_buf()]));
        assert_eq!(run.documents.len(), 2);
        assert_eq!(run.documents.active().unwrap().path(), b.path());
        drop(gate);
    }

    #[test]
    fn max_button_hit_is_htmaxbutton() {
        // **E11**：最大化按钮必须识别成 HTMAXBUTTON，其余窗口控件不是。
        assert!(is_max_button_hit(crate::chrome::Hit::WindowButton(1)));
        assert!(!is_max_button_hit(crate::chrome::Hit::WindowButton(0)));
        assert!(!is_max_button_hit(crate::chrome::Hit::WindowButton(2)));
        assert!(!is_max_button_hit(crate::chrome::Hit::Menu));
    }

    #[test]
    fn ibeam_cursor_covers_body_only() {
        // **E09**：正文区（含行号槽）是 I-beam；标题行/状态栏不是。
        assert!(cursor_is_ibeam(40, 28, 572));
        assert!(!cursor_is_ibeam(20, 28, 572));
        assert!(!cursor_is_ibeam(580, 28, 572));
    }

    #[test]
    fn window_geometry_round_trips_and_rejects_tiny() {
        // **E14**：几何文本可往返；小于最小窗口的旧值直接丢弃。
        let s = geometry_text(100, 200, 1200, 800);
        assert_eq!(parse_geometry(&s), Some((100, 200, 1200, 800)));
        assert_eq!(parse_geometry("1 2 359 800"), None);
        assert_eq!(parse_geometry("1 2 1200 199"), None);
        assert_eq!(parse_geometry("garbage"), None);
    }

    #[test]
    fn minimum_window_size_scales_with_dpi() {
        // **E13**：360×200 逻辑像素；200% 下翻倍。
        assert_eq!(minimum_window_size(1.0), (360, 200));
        assert_eq!(minimum_window_size(2.0), (720, 400));
        assert_eq!(minimum_window_size(1.5), (540, 300));
    }

    #[test]
    fn dpi_change_uses_the_suggested_window_rect() {
        // **B13**：系统建议矩形原样变成 SetWindowPos 的 x/y/w/h；退化宽高夹到 1。
        let r = RECT {
            left: 100,
            top: 200,
            right: 1100,
            bottom: 1000,
        };
        assert_eq!(dpi_suggested_window_rect(r), (100, 200, 1000, 800));
        let degenerate = RECT {
            left: 5,
            top: 6,
            right: 5,
            bottom: 6,
        };
        assert_eq!(dpi_suggested_window_rect(degenerate), (5, 6, 1, 1));
    }

    #[test]
    fn emoji_surrogate_pair_is_inserted_once() {
        // **B12**：高代理 + 低代理 → 一个非 BMP 字符；孤立代理丢弃。
        let mut pending = None;
        assert_eq!(feed_char_unit(&mut pending, 0xD83D), None);
        assert_eq!(pending, Some(0xD83D));
        assert_eq!(feed_char_unit(&mut pending, 0xDE00), Some('😀'));
        assert_eq!(pending, None, "配对后必须清掉");
        assert_eq!(feed_char_unit(&mut pending, 0xDE00), None, "孤低代理丢弃");
        assert_eq!(feed_char_unit(&mut pending, 0xD83D), None);
        assert_eq!(feed_char_unit(&mut pending, b'a' as u16), Some('a'));
        assert_eq!(pending, None, "普通字符不能留下半对");
    }

    #[test]
    fn click_then_type_is_two_undo_units() {
        // **B11**：打字 → 点击 → 打字，Ctrl+Z 只撤后一段。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "undo-click",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let hwnd = HWND(std::ptr::null_mut());
        run_op(hwnd, &mut run, ScrollOp::TypeChar('x'));
        apply_click(hwnd, &mut run, 100, chrome_top() + 4, 1, false, false, false, false);
        run_op(hwnd, &mut run, ScrollOp::TypeChar('y'));
        run_op(hwnd, &mut run, ScrollOp::Edit(EditKey::Undo));
        let text = run
            .documents
            .active_mut()
            .and_then(|b| b.doc_mut())
            .map(|d| d.read_range(0, d.committed_len() as u32).unwrap())
            .unwrap();
        let text = String::from_utf8_lossy(&text);
        assert!(text.contains('x'), "第一段必须保留：{text:?}");
        assert!(!text.contains('y'), "只撤掉点击之后的 y：{text:?}");
        drop(gate);
    }

    #[test]
    fn reload_confirmation_is_consumed_once() {
        // **B10**：第一次 Ctrl+R 只提示；中间做了别的动作后，下一次 Ctrl+R 必须
        // 重新提示，不能直接丢改动。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "reload-confirm",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        make_dirty(&mut run, 0);
        let hwnd = HWND(std::ptr::null_mut());
        run_op(hwnd, &mut run, ScrollOp::Reload);
        assert!(run.reload_confirm, "第一次只提示");
        assert!(run.documents.active().unwrap().is_dirty());
        run_op(hwnd, &mut run, ScrollOp::ToggleWrap);
        assert!(!run.reload_confirm, "别的动作必须清掉确认");
        run_op(hwnd, &mut run, ScrollOp::Reload);
        assert!(run.reload_confirm, "中间隔了动作时要重新提示");
        assert!(run.documents.active().unwrap().is_dirty(), "不能偷偷重载");
        run_op(hwnd, &mut run, ScrollOp::Reload);
        assert!(!run.documents.active().unwrap().is_dirty(), "紧接的第二次才重载");
        drop(gate);
    }

    #[test]
    fn save_as_dirty_updates_title_tabs_and_status() {
        // **B09**：另存为换了 path/title_base；标题、标签名、状态栏文件名必须
        // 同步，即使文档已经不 dirty（旧实现此时会在 refresh_title 里早退）。
        let gate = with_cell_test();
        let source = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "save-as-src",
            ".txt",
            b"aa\n",
        );
        let target = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "save-as-dst",
            ".txt",
            b"",
        );
        let mut run = run_with_one_document(&source);
        run.chrome = crate::chrome_mode::ChromeMode::Modern;
        make_dirty(&mut run, 0);
        settle_save_as(&mut run, target.path());
        refresh_title(HWND(std::ptr::null_mut()), &mut run);
        let name = target.path().file_name().unwrap().to_string_lossy();
        assert!(
            run.title_shown.contains(name.as_ref()),
            "标题必须换成新路径：{}",
            run.title_shown
        );
        assert!(
            !run.title_shown.starts_with('*'),
            "另存为成功后不应再有 *：{}",
            run.title_shown
        );
        with_cell(|c| {
            let s = c.state.as_ref().unwrap();
            let tab = s.tabs.as_ref().expect("modern 单文档也有标签标题");
            let text = String::from_utf16_lossy(&tab.titles[0]);
            assert!(text.contains(name.as_ref()), "标签名必须是新文件名：{text}");
            assert_eq!(s.status_parts.file_name, name.to_string());
        });
        drop(gate);
    }

    // ══════════════════════════════════════════════════════════════════
    // 批次 1.2（PLAN §3）：标签栏的接线
    // ══════════════════════════════════════════════════════════════════
    //
    // 这一组测的是**纯逻辑那一侧**（`tabbar` 的几何/命中/层级已有它自己的 15 条
    // 单测）。这里关心的是「接上来之后对不对」：
    //
    // | 验什么 | 为什么必须在 `app` 这一层验 |
    // |---|---|
    // | 切换后光标/选区/滚动位置都在 | 它们分别住在 `Editor` 与 `Buffer::opened.view`，只有跨缓冲才算数 |
    // | `Ctrl+Tab` 环绕 | 它经过 `key_ops` → `ScrollOp` → `run_op` → `Documents`，四层 |
    // | `Ctrl+W` 关最后一个被拒绝且有提示 | 提示走的是**状态栏**那一条已有的槽位 |
    // | 脏标签关闭走未保存确认 | 走的是 `crate::close` 的**已有**决策函数，不是新的一套 |
    // | 标签栏与正文顶部通道的层级 | `paint` 的 `.or_else()` 链与 `tabbar::TopChannel::ORDER` 必须同源 |
    //
    // 全部不碰 GDI：`HWND(std::ptr::null_mut())` 上的 `InvalidateRect` /
    // `UpdateWindow` 返回错误但不 panic（`let _ =`），与 1.1 那两条测试同一个做法。

    /// 造一个「N 个文档」的 `WindowRun`（第一个来自 `run_with_one_document`）。
    ///
    /// 每个文件的内容是 `<名字>\n`，所以「屏幕上是哪个文件」可以用
    /// `viewport.rows[0]` 的文本断言（与其他多文档测试同一个口径）。
    fn run_with_documents(names: &[(&str, &[u8])]) -> Vec<projectdocs_testutil::TempPath> {
        let mut files = Vec::new();
        for (name, bytes) in names {
            files.push(projectdocs_testutil::TempPath::with_ext(
                "shell/app",
                name,
                ".txt",
                bytes,
            ));
        }
        files
    }

    /// 往 `run` 里追加一个文件对应的缓冲（走生产打开路径）。
    ///
    /// 同时调一次 `set_content` —— 生产路径上 `AppState` 就是那样建起来的
    /// （`run_window` 里的第一步）。不调的话 `AppState` 是 `None`，而
    /// `refresh_tabs` 写进去的内容会**落到空处**（`with_cell` 里 `state`
    /// 为 `None` 时直接返回），于是测试看到的是「没有标签栏」而不是「标签栏不对」。
    fn push_file(run: &mut WindowRun, file: &projectdocs_testutil::TempPath) {
        let mut trace = StartupTrace::new(std::time::Instant::now());
        let opened = open_file_indexed(file.str(), false, 10, false, None, &mut trace);
        assert!(opened.error.is_none(), "{:?}", opened.error);
        run.documents.push(crate::documents::Buffer::new(
            opened,
            Some(Editing::for_test(0)),
            file.path().to_path_buf(),
        ));
        if let Some(buf) = run.documents.active() {
            set_content(&buf.opened, 0);
        }
    }

    /// 把第 `index` 个缓冲弄脏（走真实 `Document` 编辑，不伪造 `is_dirty`）。
    fn make_dirty(run: &mut WindowRun, index: usize) {
        let doc = run
            .documents
            .buffers_mut()
            .get_mut(index)
            .and_then(|b| b.doc_mut())
            .expect("测试缓冲必须有文档");
        doc.insert(0, b"X").unwrap();
        doc.end_edit();
        assert!(run.documents.buffers()[index].is_dirty());
    }

    // ── 批次 1.3：索引定时器跟着标签走 ──────────────────────────────────

    /// **缺陷 ② 的钉子**：切到一个「后台在建」的标签之后，定时器必须被装上。
    ///
    /// # 它怎么才会红
    ///
    /// 把 `timer_decision` 的 `(true, false)` 那一支删掉（改成 `Keep`）→
    /// 第一条断言红。这对应修之前的生产行为：定时器只按**第一个**文件决定装不装，
    /// 于是切到一个 `Building` 的标签就永远不会被 `poll_index` 轮询。
    ///
    /// # 为什么测纯函数而不是 `retarget_index_timer`
    ///
    /// 后者要 `SetTimer(HWND)`，测试里没有窗口 —— `Timer::every` 返回 `None`，
    /// 于是「装上了」与「该装但没装上」在测试里不可区分。决策是纯逻辑，钉它。
    /// 「`retarget_index_timer` 真的把决策交给 `timer_decision`」由那三行代码
    /// 本身保证（一个 `match`，没有别的分支）。
    #[test]
    fn timer_decision_installs_a_timer_for_a_building_buffer() {
        assert_eq!(
            timer_decision(true, false),
            TimerDecision::Install,
            "切到一个后台在建的标签 → 必须装定时器，否则它永远不被轮询"
        );
    }

    /// **缺陷 ③ 的钉子**：切到（或关到）一个已就绪的标签之后，定时器必须被拆掉。
    ///
    /// 它怎么才会红：把 `(false, true)` 那一支删掉 → 定时器永远留着，
    /// 每 60 ms 醒一次去轮询一个已经 `Ready` 的缓冲（空转）。
    #[test]
    fn timer_decision_removes_the_timer_when_nothing_is_building() {
        assert_eq!(
            timer_decision(false, true),
            TimerDecision::Remove,
            "当前缓冲不再建索引 → 拆掉定时器，别每 60 ms 空转"
        );
    }

    /// 两边已经一致时**一次系统调用都不做**。
    ///
    /// # 为什么这不是优化而是正确性
    ///
    /// `Timer` 的 `Drop` 是 `KillTimer`，而重新 `SetTimer` 会立刻投递一条
    /// `WM_TIMER`。每次切标签都「拆了再装」= 每次切换伪造一次「该轮询了」，
    /// 而 `INDEX_TIMER_HIT` 只是一个单标志 —— 「索引完成」那一刻会被搅乱。
    ///
    /// 它怎么才会红：把 `_ => TimerDecision::Keep` 改成随便哪一支（比如
    /// `(true, true) => Install`）→ 第一条断言红。
    #[test]
    fn timer_decision_keeps_a_timer_that_is_already_correct() {
        assert_eq!(
            timer_decision(true, true),
            TimerDecision::Keep,
            "已在建 + 已装 → 不动（重装会伪造一条 WM_TIMER）"
        );
        assert_eq!(
            timer_decision(false, false),
            TimerDecision::Keep,
            "没在建 + 没装 → 不动"
        );
    }

    /// **`is_building` 与 `background_done` 不能互换**（切标签那一刻的竞态）。
    ///
    /// # 场景
    ///
    /// 后台索引恰好在用户按 `Ctrl+Tab` 前 1 ms 完成 —— 状态是
    /// 「`Building` 但 `is_done() == true`」。此时结果还没被 `poll_index` 取走，
    /// 定时器**必须留着**；若按 `background_done` 判就会把它拆掉，于是结果
    /// 永远留在槽里直到用户再切一次（状态栏停在「100%」）。
    ///
    /// # 它怎么才会红
    ///
    /// 把 `retarget_index_timer` 的判据从 `active.opened.index.is_building()`
    /// 改成 `!active.opened.index.background_done()` → 断言红。
    ///
    /// 这里用**真的** `Building` 状态来钉：`is_building()` 必须无视 `is_done()`
    /// 为 `true` 这件事。若有人把 `is_building` 改写成「Building 且未完成」，
    /// 第二条断言立刻红。
    #[test]
    fn is_building_stays_true_for_a_finished_but_unclaimed_index() {
        // 造一个真缓冲，再让它进入 `Building` 且已 `done` 的状态。
        //
        // 用 1 GiB 的临时文件不划算；这里需要的是 `BackgroundIndex` 的**状态机**，
        // 所以直接拿一个小文件 + 一个已经跑完的后台任务。`spawn` 之后立刻
        // 等它 `is_done()`（小文件，几毫秒）。
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "finished-building",
            ".bin",
            b"one\ntwo\nthree\n",
        );
        let mut trace = StartupTrace::new(std::time::Instant::now());
        let mut doc_home = open_file_indexed(file.str(), false, 10, true, None, &mut trace);
        // 只在 `doc` 存在时才谈索引；临时文件打开必然成功。
        let doc = doc_home.doc.as_mut().expect("临时文件必须打得开");
        let bg = crate::index_worker::BackgroundIndex::spawn(doc);
        // 等它跑完（小文件：微秒到毫秒级），但**不**调用 `take()` ——
        // 于是状态正是「结果在槽里、还没人取」。
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !bg.is_done() {
            assert!(
                std::time::Instant::now() < deadline,
                "后台索引 5 秒还没跑完（小文件不该如此）"
            );
            std::thread::yield_now();
        }
        let state = IndexState::Building(bg);
        assert!(
            state.is_building(),
            "已完成但未被取走的后台索引仍然是 `Building` —— 它还需要被轮询"
        );
        assert!(
            state.background_done(),
            "前置条件：它确实已经完成（这正是那条竞态）"
        );
        // 定时器决策的依据是 `is_building()`：这一格里它必须要求装定时器。
        assert_eq!(
            timer_decision(state.is_building(), false),
            TimerDecision::Install,
            "「Building 且已完成」必须仍然装定时器，否则结果永远留在槽里"
        );
        // 反证：若判据误用 `background_done()`，这里会给出 Keep（不装）→ 结果丢失。
        assert_eq!(
            timer_decision(!state.background_done(), false),
            TimerDecision::Keep,
            "用 `background_done` 当判据就会得出「不需要定时器」—— 那是错的"
        );
    }

    /// 把某个文档的光标放好、选中一段、并把视口滚到第 3 行 —— 这就是
    /// 「切换标签**不能丢**的三件状态」。
    ///
    /// 为什么直接写字段而不是走 `apply_edit` / `apply_scroll`：那两个都要
    /// `HWND`（`current_grid` 会问客户区尺寸）。这条测试要证的是「切换不动它们」，
    /// 而不是「它们怎么被设上的」—— 起点只要是**一个确定的、可区分的状态**就够。
    fn stamp_state(run: &mut WindowRun, top_line: u64, head: u64, anchor: u64) {
        let buf = run.documents.active_mut().expect("至少一个缓冲");
        // 视口：排一屏从 `top_line` 开始的行（`rebuild_viewport` 写的就是它）。
        //
        // 为什么用 `load_window` 而不是随手改一个数字：`top_line` 只有在**真的
        // 排版过**之后才有意义（`rows[0].line_no` 必须等于它）。这条测试要的是
        // 一个**可区分的、真实的状态** —— 改数字会让「切换丢排版结果」这类 bug
        // 恰好测不出来。`load_window` 对 8 MiB 只读一窗。
        //
        // 参数顺序是 `(doc, offset, line, rows, columns, skip)`：**第一个是字节
        // 偏移、第二个才是行号**（弄反过一次：`load_window(doc, 3, 0, …)` 告诉
        // 它「从字节 3、第 0 行开始」，于是 `top_line()` 回来是 0）。
        let (Some(doc), Some(ed)) = (buf.opened.doc.as_mut(), buf.editing.as_mut()) else {
            return;
        };
        let offset = doc.offset_of_line(top_line).expect("行号在文件里");
        buf.opened
            .view
            .load_window(doc, offset, top_line, 10, 200, 0)
            .expect("排版一屏");
        debug_assert_eq!(buf.opened.view.top_line(), top_line, "排版起点必须是 top_line");
        ed.editor.caret.head = head;
        ed.editor.caret.anchor = anchor;
        ed.editor.caret.goal = None;
    }

    /// 三件状态的快照：`(top_line, head, anchor)`。
    fn state_of(run: &WindowRun) -> (u64, u64, u64) {
        let b = run.documents.active().expect("至少一个缓冲");
        let head = b.editing.as_ref().map(|e| e.editor.caret.head).unwrap_or(0);
        let anchor = b.editing.as_ref().map(|e| e.editor.caret.anchor).unwrap_or(0);
        (b.view().top_line(), head, anchor)
    }

    #[test]
    fn switching_tabs_keeps_the_caret_selection_and_scroll_of_every_document() {
        // **PLAN §3 的验收标准**：「切换标签不丢光标 / 选区 / 滚动位置」。
        //
        // # 它怎么才会红
        //
        // | 若实现错成 | 哪一条断言先红 |
        // |---|---|
        // | 切换时把 `AppState::viewport` 写回**所有**缓冲 | 第 0 个的 `top_line` 变 |
        // | `activate_document` 顺手 `rebuild_viewport`（重排到光标处） | 第一个断言 |
        // | 光标/选区存放在窗口而不是缓冲里 | 切回来之后 `head` 是别人的 |
        //
        // 起点：三个文档各按不同的 `top_line` / `head` / `anchor` 盖一个戳，
        // 于是任何一批状态被串到别人身上都能看出来。
        let gate = with_cell_test();
        let files = run_with_documents(&[
            ("tabs-a", b"a1\na2\na3\na4\na5\na6\na7\na8\na9\na10\n"),
            ("tabs-b", b"b1\nb2\nb3\nb4\nb5\nb6\nb7\nb8\nb9\nb10\n"),
            ("tabs-c", b"c1\nc2\nc3\nc4\nc5\nc6\nc7\nc8\nc9\nc10\n"),
        ]);
        let mut run = run_with_one_document(&files[0]);
        push_file(&mut run, &files[1]);
        push_file(&mut run, &files[2]);
        assert_eq!(run.documents.len(), 3, "三个文档都进了容器");

        // 每个文档一个只属于它的戳。`head`/`anchor` 取不同的字节偏移；
        // `top_line` 取 0 / 3 / 6。
        let stamps: [(u64, u64, u64); 3] = [(0, 1, 0), (3, 9, 3), (6, 15, 12)];
        for (i, stamp) in stamps.iter().enumerate() {
            assert!(run.documents.switch_to(i));
            stamp_state(&mut run, stamp.0, stamp.1, stamp.2);
        }

        // 逐个切过去，三件状态必须**逐项等于它自己那一份**。
        for round in 0..3 {
            for (i, want) in stamps.iter().enumerate() {
                // 第一轮在同一个下标上 `switch_to` 会返回 `false`（没有真的切），
                // 那不是缺陷 —— 它正是「切到同一个不算切换」。所以只在需要时切。
                if run.documents.active_index() != i {
                    assert!(run.documents.switch_to(i), "第 {round} 轮切到 {i}");
                }
                assert_eq!(
                    state_of(&run),
                    *want,
                    "第 {round} 轮：第 {i} 个文档的 (滚动, 光标, 选区锚点) 必须原封不动"
                );
            }
        }

        drop(gate);
    }

    #[test]
    fn activate_document_still_works_after_the_tab_bar_wiring() {
        // `activate_document` 在 1.2 里被重写成「switch_to + rebuild_after_switch」。
        // 这条测试是 1.1 那条 `activate_document_rebuilds_the_window_side_from_the_new_buffer`
        // 的**回归护栏**：重写之后它还能把屏幕换成新文档，且消费掉切换标记。
        //
        // 为什么另写一条而不是只留 1.1 那条：1.1 那条测的是「切过去之后
        // `viewport.rows` 换了」，这一条额外断言**标签栏的活动标记**也跟着换
        // （`refresh_tabs` 在 `rebuild_after_switch` 里，是本批次新增的一步）。
        let gate = with_cell_test();
        let files = run_with_documents(&[
            ("act-a", b"alpha\nbeta\n"),
            ("act-b", b"gamma\ndelta\n"),
            ("act-c", b"epsilon\nzeta\n"),
        ]);
        let mut run = run_with_one_document(&files[0]);
        push_file(&mut run, &files[1]);
        push_file(&mut run, &files[2]);
        // 先装成「正在看第一个」。
        run.documents.switch_to(0);
        refresh_tabs(&mut run);
        {
            let first = run.documents.active().unwrap();
            set_content(&first.opened, 0);
        }
        with_cell(|c| {
            let s = c.state.as_ref().unwrap();
            let strip = s.tabs.as_ref().expect("三个文档 ⇒ 有标签栏");
            assert_eq!(strip.titles.len(), 3);
            assert_eq!(strip.active, Some(0), "起点是第 0 个");
        });

        // 切到第 1 个。
        assert!(activate_document(HWND(std::ptr::null_mut()), &mut run, 1));
        with_cell(|c| {
            let s = c.state.as_ref().unwrap();
            let text = String::from_utf16(&s.viewport.rows[0].line.units).unwrap();
            assert_eq!(text, "gamma", "屏幕必须换成第二个文件");
            assert_eq!(
                s.tabs.as_ref().unwrap().active,
                Some(1),
                "标签栏的活动标记也必须跟着换"
            );
        });
        assert!(!run.documents.take_pending_focus(), "标记被消费掉了");

        drop(gate);
    }

    #[test]
    fn cycle_tab_wraps_forward_and_backward() {
        // **`Ctrl+Tab` 环绕**：3 个文档，正着走 3 次回到起点，反着走 3 次也回到
        // 起点，且中途一个都不重复。
        //
        // # 它测的是 `cycle_tab`（而不是只测 `Documents::cycle`）
        //
        // `Documents::cycle` 的环绕已由 1.1 的单测钉住。这里验的是**接上来之后**
        // 那条路径：`cycle_tab` 调容器走一步、再问 `active_index` 重建 —— 若它
        // 忘了重建，`AppState` 的标签活动标记会停在旧的那一个。
        let gate = with_cell_test();
        let files = run_with_documents(&[
            ("cyc-a", b"a\n"),
            ("cyc-b", b"b\n"),
            ("cyc-c", b"c\n"),
        ]);
        let mut run = run_with_one_document(&files[0]);
        push_file(&mut run, &files[1]);
        push_file(&mut run, &files[2]);
        run.documents.switch_to(0);
        refresh_tabs(&mut run);

        let hwnd = HWND(std::ptr::null_mut());
        // 正向：0 → 1 → 2 → 0。
        for want in [1usize, 2, 0] {
            assert!(cycle_tab(hwnd, &mut run, true), "正向应当真的切了");
            assert_eq!(run.documents.active_index(), want, "正向环绕");
            with_cell(|c| {
                let s = c.state.as_ref().unwrap();
                assert_eq!(
                    s.tabs.as_ref().map(|t| t.active),
                    Some(Some(want)),
                    "标签栏的活动标记必须跟着 `cycle_tab` 换"
                );
            });
        }
        // 反向：0 → 2 → 1 → 0。
        for want in [2usize, 1, 0] {
            assert!(cycle_tab(hwnd, &mut run, false), "反向应当真的切了");
            assert_eq!(run.documents.active_index(), want, "反向环绕");
        }

        drop(gate);
    }

    #[test]
    fn cycle_tab_does_nothing_with_a_single_document() {
        // 单文档时 `Ctrl+Tab` 是**明确的空操作**（不提示 —— 与 `Ctrl+W` 不同，
        // 见 `cycle_tab` 的文档）。
        let gate = with_cell_test();
        let files = run_with_documents(&[("cyc-solo", b"only\n")]);
        let mut run = run_with_one_document(&files[0]);
        let hwnd = HWND(std::ptr::null_mut());
        assert!(!cycle_tab(hwnd, &mut run, true));
        assert!(!cycle_tab(hwnd, &mut run, false));
        assert_eq!(run.documents.active_index(), 0);
        // 单文档不画标签栏（`refresh_tabs` 存 `None`）。
        refresh_tabs(&mut run);
        with_cell(|c| {
            assert!(
                c.state.as_ref().unwrap().tabs.is_none(),
                "一个标签的标签栏除了占 26 px 之外不告诉用户任何事"
            );
        });

        drop(gate);
    }

    #[test]
    fn closing_the_last_tab_is_refused_with_a_visible_message() {
        // **I4（`documents` 的不变量 I1）**：最后一个标签不可关。
        //
        // 需求：拒绝必须有**用户可见的反馈**。判据落在状态栏的描述段上
        // （`save_status`）—— 与「没有可保存的文档」同一个槽位、同一条纪律。
        //
        // # 它怎么才会红
        //
        // 若 `request_close_tab` 忘了 `len() <= 1` 那道判断，`Documents::close`
        // 会返回 `false`（I1 在容器里也守着一道），但**提示不会出现** ——
        // 那时用户按 `Ctrl+W` 看不到任何反应。所以这条测试既要断言「容器没变」，
        // 也要断言「提示出现了」。
        let gate = with_cell_test();
        let files = run_with_documents(&[("last-only", b"x\n")]);
        let mut run = run_with_one_document(&files[0]);
        let hwnd = HWND(std::ptr::null_mut());

        assert!(!request_close_tab(hwnd, &mut run), "最后一个标签关不掉");
        assert_eq!(run.documents.len(), 1, "容器里必须还有一个（I1）");
        assert_eq!(run.documents.active_index(), 0);
        let msg = with_cell(|c| c.state.as_ref().and_then(|s| s.save_status.clone()));
        let msg = msg.expect("拒绝关最后一个标签时必须给一条提示");
        assert!(
            msg.contains("最后一个标签"),
            "提示要说明为什么关不掉，实际：{msg}"
        );
        assert!(
            msg.contains("Alt+F4"),
            "提示要给出下一步（怎么真的关窗口），实际：{msg}"
        );

        drop(gate);
    }

    #[test]
    fn closing_a_clean_tab_just_closes_it() {
        // 干净的标签：**不打扰**（不问「要保存吗」），直接关。
        //
        // 判据：① 容器少了一个；② `asking_close` 仍是 `false`（面板没弹）；
        // ③ `AppState::tabs` 跟着少一个。
        let gate = with_cell_test();
        let files = run_with_documents(&[
            ("clean-a", b"aa\n"),
            ("clean-b", b"bb\n"),
        ]);
        let mut run = run_with_one_document(&files[0]);
        push_file(&mut run, &files[1]);
        refresh_tabs(&mut run);
        let hwnd = HWND(std::ptr::null_mut());
        // 停在「看第一个」上，这样关掉它之后容器该剩下 b。
        run.documents.switch_to(0);
        refresh_tabs(&mut run);
        let kept = run.documents.buffers()[1].path().to_path_buf();

        assert!(request_close_tab(hwnd, &mut run), "干净的标签应当直接关掉");
        assert_eq!(run.documents.len(), 1);
        assert!(!run.asking_close, "干净的文档不该弹未保存确认");
        assert_eq!(
            run.documents.active().unwrap().path(),
            kept.as_path(),
            "关掉第 0 个之后，剩下的是原来第 1 个"
        );
        with_cell(|c| {
            let s = c.state.as_ref().unwrap();
            assert!(
                s.tabs.is_none(),
                "只剩一个文档时标签栏要收起来（`refresh_tabs` 存 `None`）"
            );
        });

        drop(gate);
    }

    #[test]
    fn closing_a_non_active_tab_keeps_the_active_document() {
        // **阶段六批次 2**：中键 / 关闭格可以关一个**不是当前**的标签。
        // 判据：① 容器少一个；② 活动标签仍是原来那个文件（不是「关掉后顶上来」）；
        // ③ 被关的缓冲真的 drop（`position_of` 找不到它）。
        let gate = with_cell_test();
        let files = run_with_documents(&[
            ("nactive-a", b"aa\n"),
            ("nactive-b", b"bb\n"),
            ("nactive-c", b"cc\n"),
        ]);
        let mut run = run_with_one_document(&files[0]);
        push_file(&mut run, &files[1]);
        push_file(&mut run, &files[2]);
        refresh_tabs(&mut run);
        let hwnd = HWND(std::ptr::null_mut());
        let active_path = run.documents.active().unwrap().path().to_path_buf();
        let closed_path = run.documents.buffers()[0].path().to_path_buf();
        assert_eq!(run.documents.active_index(), 2);

        close_tab_now(hwnd, &mut run, 0);
        assert_eq!(run.documents.len(), 2);
        assert_eq!(
            run.documents.active().unwrap().path(),
            active_path.as_path(),
            "关掉左边的标签不能把用户正在看的文档换掉"
        );
        assert!(
            run.documents.position_of(&closed_path).is_none(),
            "被关的缓冲必须真的从容器里消失"
        );
        drop(gate);
    }

    #[test]
    fn dropping_a_tab_reorders_the_documents_and_keeps_the_active_file() {
        let gate = with_cell_test();
        let files = run_with_documents(&[
            ("drag-a", b"aa\n"),
            ("drag-b", b"bb\n"),
            ("drag-c", b"cc\n"),
        ]);
        let mut run = run_with_one_document(&files[0]);
        push_file(&mut run, &files[1]);
        push_file(&mut run, &files[2]);
        run.documents.switch_to(0);
        refresh_tabs(&mut run);
        let active = run.documents.active().unwrap().path().to_path_buf();
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.tab_drag = Some(crate::tabbar::Drag {
                    from: 0,
                    start_x: 10,
                    start_y: 10,
                    active: true,
                    insert: 3,
                });
            }
        });
        tab_drag_drop(HWND(std::ptr::null_mut()), &mut run);
        let order: Vec<_> = run
            .documents
            .buffers()
            .iter()
            .map(|b| b.file_name().to_string())
            .collect();
        assert_eq!(order.len(), 3);
        assert!(
            order[0].contains("drag-b") && order[1].contains("drag-c") && order[2].contains("drag-a"),
            "拖到末尾后顺序应是 b,c,a：{order:?}"
        );
        assert_eq!(
            run.documents.active().unwrap().path(),
            active.as_path(),
            "活动文件必须跟着被拖的 a"
        );
        drop(gate);
    }

    #[test]
    fn cancel_close_prompt_clears_pending_tab() {
        // **A02**：Esc 取消关标签后，`closing_tab` 不能留下；否则下一次关窗的
        // S/N 会关掉上一次那个标签，而不是退出。
        let gate = with_cell_test();
        let files = run_with_documents(&[
            ("cancel-tab-a", b"aa\n"),
            ("cancel-tab-b", b"bb\n"),
        ]);
        let mut run = run_with_one_document(&files[0]);
        push_file(&mut run, &files[1]);
        run.documents.switch_to(0);
        make_dirty(&mut run, 0);
        let hwnd = HWND(std::ptr::null_mut());
        assert!(!request_close_tab(hwnd, &mut run));
        assert_eq!(run.closing_tab, Some(0));
        assert!(run.asking_close);

        run_op(hwnd, &mut run, ScrollOp::CancelClose);
        assert!(!run.asking_close, "面板必须关掉");
        assert_eq!(run.closing_tab, None, "待关标签必须一起清掉");
        assert!(run.close_session.is_none(), "不能留下关窗会话");

        // 再关窗（B 干净、A 仍脏）必须重新问 A，而不是沿用旧状态。
        request_close(hwnd, &mut run);
        assert!(run.asking_close);
        assert_eq!(
            run.close_session.as_ref().and_then(|s| s.current.clone()),
            Some(files[0].path().to_path_buf())
        );
        drop(gate);
    }

    #[test]
    fn cancel_close_session_clears_window_session() {
        // **A02**：关窗会话的 Esc 也要清 `close_session`；否则下一次关窗的 N
        // 会直接关掉旧标签。
        let gate = with_cell_test();
        let files = run_with_documents(&[
            ("cancel-session-a", b"aa\n"),
            ("cancel-session-b", b"bb\n"),
        ]);
        let mut run = run_with_one_document(&files[0]);
        push_file(&mut run, &files[1]);
        make_dirty(&mut run, 0);
        make_dirty(&mut run, 1);
        let hwnd = HWND(std::ptr::null_mut());
        request_close(hwnd, &mut run);
        assert!(run.close_session.is_some());

        run_op(hwnd, &mut run, ScrollOp::CancelClose);
        assert!(run.close_session.is_none(), "关窗会话必须整体取消");
        assert!(!run.asking_close);
        assert_eq!(run.documents.len(), 2, "取消不关任何标签");
        drop(gate);
    }

    #[test]
    fn switching_tabs_closes_search_session() {
        // **A05**：搜索条属于当前文档；切标签必须关闭它，旧 hits 不能留给新文档。
        let gate = with_cell_test();
        let files = run_with_documents(&[
            ("search-switch-a", b"alpha foo\n"),
            ("search-switch-b", b"beta bar\n"),
        ]);
        let mut run = run_with_one_document(&files[0]);
        push_file(&mut run, &files[1]);
        run.documents.switch_to(0);
        let hwnd = HWND(std::ptr::null_mut());
        open_search(hwnd, &mut run, false);
        assert!(run.search.is_some(), "搜索条必须先打开");
        with_cell(|c| {
            assert!(
                c.state.as_ref().is_some_and(|s| s.search_bar.is_some()),
                "绘制镜像也要开着"
            );
        });

        assert!(activate_document(hwnd, &mut run, 1));
        assert!(run.search.is_none(), "切标签后搜索会话必须关闭");
        with_cell(|c| {
            assert!(
                c.state.as_ref().is_some_and(|s| s.search_bar.is_none()),
                "切标签后搜索条必须消失"
            );
        });
        drop(gate);
    }

    #[test]
    fn dirty_buffer_paths_reports_background_dirty_and_skips_clean() {
        // **A01 的输入**：关窗会话只看 dirty；已保存的标签不打扰。
        let gate = with_cell_test();
        let files = run_with_documents(&[
            ("close-input-a", b"aa\n"),
            ("close-input-b", b"bb\n"),
            ("close-input-c", b"cc\n"),
        ]);
        let mut run = run_with_one_document(&files[0]);
        push_file(&mut run, &files[1]);
        push_file(&mut run, &files[2]);
        make_dirty(&mut run, 0);
        make_dirty(&mut run, 2);
        let paths = dirty_buffer_paths(&run);
        assert_eq!(paths.len(), 2, "只有 0 与 2 脏，1 已保存：{paths:?}");
        assert_eq!(paths[0], files[0].path());
        assert_eq!(paths[1], files[2].path());
        drop(gate);
    }

    #[test]
    fn discard_close_tab_keeps_the_backup_it_wrote() {
        // **B14**：N 先写备份再关标签；关标签不能把刚写的备份删掉。
        let gate = with_cell_test();
        let files = run_with_documents(&[
            ("keep-backup-a", b"aa\n"),
            ("keep-backup-b", b"bb\n"),
        ]);
        let mut run = run_with_one_document(&files[0]);
        push_file(&mut run, &files[1]);
        run.documents.switch_to(0);
        make_dirty(&mut run, 0);
        let backup = crate::recovery::write(files[0].path(), b"unsaved").expect("写备份");
        assert!(crate::recovery::find_for(files[0].path()).is_some());
        close_tab_now(HWND(std::ptr::null_mut()), &mut run, 0);
        assert!(
            crate::recovery::find_for(files[0].path()).is_some(),
            "关掉脏标签后备份必须还在（否则 N 等于没备份）"
        );
        crate::recovery::discard_for(files[0].path());
        let _ = backup;
        drop(gate);
    }

    #[test]
    fn opening_file_with_backup_offers_recovery() {
        // **B14**：运行期打开带备份的文件也要提示恢复。
        let gate = with_cell_test();
        let files = run_with_documents(&[
            ("open-backup-a", b"aa\n"),
            ("open-backup-b", b"bb\n"),
        ]);
        let mut run = run_with_one_document(&files[0]);
        let backup = crate::recovery::write(files[1].path(), b"unsaved").expect("写备份");
        let path = files[1].path().to_string_lossy().into_owned();
        assert!(open_into_window(
            HWND(std::ptr::null_mut()),
            &mut run,
            &path,
            false,
            false,
            None,
            false,
        ));
        assert!(
            run.backup_found.is_some(),
            "打开带备份的文件必须提示恢复"
        );
        crate::recovery::discard_for(files[1].path());
        let _ = backup;
        drop(gate);
    }

    #[test]
    fn close_session_asks_each_dirty_buffer_once() {
        // 两个脏标签：先问第一个；保存完成后推进到第二个；再完成才退出。
        // 不真的写盘：把 `awaiting_save` 置起来后直接喂 `then_maybe_quit`。
        let gate = with_cell_test();
        let files = run_with_documents(&[
            ("close-session-a", b"aa\n"),
            ("close-session-b", b"bb\n"),
        ]);
        let mut run = run_with_one_document(&files[0]);
        push_file(&mut run, &files[1]);
        make_dirty(&mut run, 0);
        make_dirty(&mut run, 1);
        run.documents.switch_to(0);
        let hwnd = HWND(std::ptr::null_mut());

        request_close(hwnd, &mut run);
        assert!(run.asking_close, "第一个脏标签必须问");
        assert_eq!(
            run.close_session.as_ref().and_then(|s| s.current.clone()),
            Some(files[0].path().to_path_buf()),
            "先问标签 0"
        );

        // 第一次保存成功 → 推进到标签 1。
        if let Some(session) = run.close_session.as_mut() {
            session.awaiting_save = true;
        }
        then_maybe_quit(&mut run, true, false, false);
        assert!(run.asking_close, "第二个脏标签必须继续问");
        assert_eq!(run.documents.active_index(), 1, "已经切到第二个脏标签");
        assert_eq!(
            run.close_session.as_ref().and_then(|s| s.current.clone()),
            Some(files[1].path().to_path_buf())
        );

        // 第二次保存成功 → 全部处理完，会话结束。
        if let Some(session) = run.close_session.as_mut() {
            session.awaiting_save = true;
        }
        then_maybe_quit(&mut run, true, false, false);
        assert!(run.close_session.is_none(), "全部处理完后会话必须结束");
        assert!(!run.asking_close);
        drop(gate);
    }

    #[test]
    fn close_session_stays_on_current_after_failed_or_edited_save() {
        // 保存失败 / 期间有新输入：不能推进，必须把同一个问题重新摆出来。
        let gate = with_cell_test();
        let files = run_with_documents(&[
            ("close-stay-a", b"aa\n"),
            ("close-stay-b", b"bb\n"),
        ]);
        let mut run = run_with_one_document(&files[0]);
        push_file(&mut run, &files[1]);
        make_dirty(&mut run, 0);
        make_dirty(&mut run, 1);
        run.documents.switch_to(0);
        let hwnd = HWND(std::ptr::null_mut());
        request_close(hwnd, &mut run);

        if let Some(session) = run.close_session.as_mut() {
            session.awaiting_save = true;
        }
        then_maybe_quit(&mut run, false, false, false); // 保存失败
        assert_eq!(
            run.close_session.as_ref().and_then(|s| s.current.clone()),
            Some(files[0].path().to_path_buf()),
            "失败后仍停在第一个"
        );
        assert!(run.asking_close, "面板必须重新出现");

        if let Some(session) = run.close_session.as_mut() {
            session.awaiting_save = true;
        }
        then_maybe_quit(&mut run, true, false, true); // 保存期间又编辑
        assert_eq!(
            run.close_session.as_ref().and_then(|s| s.current.clone()),
            Some(files[0].path().to_path_buf()),
            "edited_during 时也不能推进"
        );
        drop(gate);
    }

    #[test]
    fn backup_writes_every_dirty_buffer_not_just_active() {
        // **A01**：关窗的备份要对每个脏缓冲各写一份，不能只写 active。
        let gate = with_cell_test();
        let files = run_with_documents(&[
            ("backup-all-a", b"aa\n"),
            ("backup-all-b", b"bb\n"),
        ]);
        let mut run = run_with_one_document(&files[0]);
        push_file(&mut run, &files[1]);
        make_dirty(&mut run, 0);
        make_dirty(&mut run, 1);
        let dir = projectdocs_testutil::process_dir("shell/backup-all");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(write_exit_backup_at(&mut run, 0, Some(&dir)).is_some());
        assert!(write_exit_backup_at(&mut run, 1, Some(&dir)).is_some());
        let n = std::fs::read_dir(&dir).unwrap().count();
        assert_eq!(n, 2, "两个脏缓冲必须各有一份备份");
        drop(gate);
    }

    #[test]
    fn quick_catalog_build_does_not_hold_the_shared_lock() {
        // **B04**：扫描线程在私有 Catalog 里构建；构建期间主线程必须能锁一下
        // 共享槽（否则按键卡到扫描结束）。
        use std::sync::mpsc;
        use std::sync::{Arc, Mutex};

        struct Blocking {
            started: Mutex<Option<mpsc::Sender<()>>>,
            release: Mutex<mpsc::Receiver<()>>,
        }
        impl crate::filetree::DirReader for Blocking {
            fn read_dir(&self, _path: &std::path::Path) -> std::io::Result<Vec<(String, bool)>> {
                if let Some(tx) = self.started.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                let _ = self.release.lock().unwrap().recv();
                Ok(vec![("a.txt".into(), false)])
            }
        }

        let gate = with_cell_test();
        let root = projectdocs_testutil::process_dir("shell/quick-lock");
        let job = Arc::new(Mutex::new(crate::quickopen::Catalog::new(root.clone())));
        let progress = job.lock().unwrap().progress();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let scanner = Blocking {
            started: Mutex::new(Some(started_tx)),
            release: Mutex::new(release_rx),
        };
        let handle = spawn_catalog_build(
            HWND(std::ptr::null_mut()),
            job.clone(),
            root,
            progress,
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
            scanner,
        )
        .expect("线程必须起得来");
        started_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("扫描线程必须已经进入 read_dir");
        assert!(
            job.try_lock().is_ok(),
            "构建期间共享锁必须可用（主线程要能跑 rank）"
        );
        release_tx.send(()).unwrap();
        handle.join().unwrap();
        assert!(
            job.lock().unwrap().is_complete(),
            "构建完成后清单必须换进共享槽"
        );
        drop(gate);
    }

    #[test]
    fn preview_click_is_swallowed() {
        // **B08**：点预览那一列不能把光标移到正文对应行。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "preview-click",
            ".md",
            b"# A\n\nbody\n",
        );
        let mut run = run_with_preview(&file);
        with_cell(|c| {
            let s = c.state.as_mut().unwrap();
            s.preview_last_layout.panel = Some(crate::preview::Rect {
                left: 300,
                top: 100,
                right: 700,
                bottom: 500,
            });
        });
        let before = run.documents.active().and_then(|b| b.editing.as_ref()).map(|e| e.editor.offset()).unwrap();
        apply_click(HWND(std::ptr::null_mut()), &mut run, 400, 200, 1, false, false, false, false);
        let after = run.documents.active().and_then(|b| b.editing.as_ref()).map(|e| e.editor.offset()).unwrap();
        assert_eq!(before, after, "点预览不能移动正文光标");
        drop(gate);
    }

    #[test]
    fn search_bar_click_is_swallowed() {
        // **B08**：点搜索条那一条不能漏进正文。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "searchbar-click",
            ".txt",
            b"aa\nbb\n",
        );
        let mut run = run_with_one_document(&file);
        open_search(HWND(std::ptr::null_mut()), &mut run, false);
        assert!(run.search.is_some(), "搜索条必须真的打开");
        assert!(with_cell(|c| c.state.as_ref().is_some_and(|s| s.search_bar.is_some())));
        let bar_y = chrome_top() + 5;
        assert!(top_channel_contains(HWND(std::ptr::null_mut()), &run, 0, bar_y), "顶部通道命中");
        let before = run.documents.active().and_then(|b| b.editing.as_ref()).map(|e| e.editor.offset()).unwrap();
        apply_click(HWND(std::ptr::null_mut()), &mut run, 0, bar_y, 1, false, false, false, false);
        let after = run.documents.active().and_then(|b| b.editing.as_ref()).map(|e| e.editor.offset()).unwrap();
        assert_eq!(before, after, "点搜索条不能移动正文光标");
        drop(gate);
    }

    #[test]
    fn double_click_drag_uses_word_granularity() {
        // **D08**：点击次数决定拖动粒度；第二次按下是 Word、第三次是 Line。
        assert_eq!(
            granularity_for_clicks(1),
            crate::caret::Granularity::Char
        );
        assert_eq!(
            granularity_for_clicks(2),
            crate::caret::Granularity::Word
        );
        assert_eq!(
            granularity_for_clicks(3),
            crate::caret::Granularity::Line
        );
    }

    #[test]
    fn ctrl_shift_p_opens_the_command_palette() {
        // **D06**：Ctrl+Shift+P 是命令面板；Ctrl+P 仍是快速打开。
        let gate = with_cell_test();
        const VK_P: u16 = 0x50;
        assert_eq!(
            key_ops(VK_P, true, true, false, false),
            vec![ScrollOp::OpenPalette]
        );
        assert_eq!(
            key_ops(VK_P, true, false, false, false),
            vec![ScrollOp::OpenQuick]
        );
        let mut p = PaletteState::new();
        assert_eq!(p.rows.len(), crate::commands::table().len());
        p.query = "保存".into();
        p.refilter();
        assert!(
            p.rows.contains(&crate::commands::Command::Save),
            "中文标签必须能过滤：{:?}",
            p.rows
        );

        // 打开/关闭走同一条面板状态。
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "palette-open",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let hwnd = HWND(std::ptr::null_mut());
        open_palette(hwnd, &mut run);
        assert!(run.palette.is_some());
        with_cell(|c| {
            let s = c.state.as_ref().unwrap();
            assert!(s.palette_open);
            assert!(s.quick.is_some(), "命令面板复用 QuickPanel 绘制");
        });
        close_palette(hwnd, &mut run);
        assert!(run.palette.is_none());
        with_cell(|c| assert!(!c.state.as_ref().unwrap().palette_open));
        drop(gate);
    }

    // ── P1：设置页 ────────────────────────────────────────────────────

    #[test]
    fn ctrl_comma_opens_the_settings_page_with_a_snapshot() {
        use windows::Win32::UI::Input::KeyboardAndMouse as K;
        let gate = with_cell_test();
        // 正文模式下 `Ctrl+,` 是「打开设置页」；裸逗号是字符（走 WM_CHAR）。
        assert_eq!(
            key_ops(K::VK_OEM_COMMA.0, true, false, false, false),
            vec![ScrollOp::OpenSettings]
        );
        assert!(
            key_ops(K::VK_OEM_COMMA.0, false, false, false, false).is_empty(),
            "裸逗号不是快捷键"
        );
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-open",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        assert!(run.settings.is_none(), "构造出来的 WindowRun 里设置页是关着的");
        let hwnd = HWND(std::ptr::null_mut());
        open_settings(hwnd, &mut run);
        let page = run.settings.as_ref().expect("必须打开");
        assert!(page.len() >= 20, "快照里应当有整张设置表");
        with_cell(|c| {
            let s = c.state.as_ref().unwrap();
            let panel = s.settings.as_ref().expect("绘制镜像必须同时写");
            assert_eq!(
                panel.categories.len(),
                crate::settings_page::Category::COUNT + 1,
                "分类列 = 全部 + 9 个分类"
            );
            assert!(
                !panel.search.is_empty(),
                "搜索行文字必须准备好（空查询也要有操作提示）"
            );
        });
        // 再按一次 = 关闭，且命中的几何一起清掉。
        run_op(hwnd, &mut run, ScrollOp::OpenSettings);
        assert!(run.settings.is_none());
        with_cell(|c| {
            let s = c.state.as_ref().unwrap();
            assert!(s.settings.is_none());
            assert_eq!(
                s.settings_last_layout.panel, None,
                "关闭必须清掉命中几何（否则会点到一个看不见的矩形）"
            );
        });
        drop(gate);
        let _ = run;
    }

    #[test]
    fn settings_page_owns_the_keyboard_and_escape_closes_it() {
        use windows::Win32::UI::Input::KeyboardAndMouse as K;
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-keys",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        assert!(run.settings.is_none(), "构造出来的 WindowRun 里设置页是关着的");
        let hwnd = HWND(std::ptr::null_mut());
        open_settings(hwnd, &mut run);
        // 页面开着时，正文的键一个都不能漏下去：字母、Ctrl+S、F3。
        for (vk, ctrl) in [
            (K::VK_A.0, false),
            (K::VK_S.0, true),
            (K::VK_F3.0, false),
        ] {
            assert!(
                key_ops(vk, ctrl, false, false, false).is_empty(),
                "设置页开着时 vk=0x{vk:02X} 必须被吞掉"
            );
        }
        // 它认得的那几个键
        assert_eq!(
            key_ops(K::VK_ESCAPE.0, false, false, false, false),
            vec![ScrollOp::Settings(crate::settings_page::Action::Escape)]
        );
        assert_eq!(
            key_ops(K::VK_OEM_COMMA.0, true, false, false, false),
            vec![ScrollOp::Settings(crate::settings_page::Action::Escape)],
            "Ctrl+, 是切换：开着时它等于关闭"
        );
        assert_eq!(
            key_ops(K::VK_DOWN.0, false, false, false, false),
            vec![ScrollOp::Settings(crate::settings_page::Action::Move(1))]
        );
        // 字符进搜索词，文档一个字都不变。
        let before = run
            .documents
            .active()
            .and_then(|b| b.doc().map(|d| d.len()));
        run_op(hwnd, &mut run, ScrollOp::SettingsChar('t'));
        run_op(hwnd, &mut run, ScrollOp::SettingsChar('h'));
        assert_eq!(run.settings.as_ref().unwrap().query(), "th");
        assert_eq!(
            run.documents
                .active()
                .and_then(|b| b.doc().map(|d| d.len())),
            before,
            "搜索词绝不能进文档"
        );
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Escape));
        assert!(run.settings.is_none(), "Esc 必须关掉页面");
        drop(gate);
    }

    #[test]
    fn settings_navigation_moves_selection_scrolls_and_switches_category() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-nav",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        assert!(run.settings.is_none(), "构造出来的 WindowRun 里设置页是关着的");
        let hwnd = HWND(std::ptr::null_mut());
        open_settings(hwnd, &mut run);
        use crate::settings_page::Action;
        run_op(hwnd, &mut run, ScrollOp::Settings(Action::Move(1)));
        assert_eq!(run.settings.as_ref().unwrap().selected(), 1);
        // 滚轮向下（`SettingsScroll(-1)`）= 选中项向后 3 项。
        run_op(hwnd, &mut run, ScrollOp::SettingsScroll(-1));
        assert_eq!(
            run.settings.as_ref().unwrap().selected(),
            1 + wheel_lines_of(&run) as usize
        );
        run_op(hwnd, &mut run, ScrollOp::Settings(Action::Home));
        assert_eq!(run.settings.as_ref().unwrap().selected(), 0);
        // 换分类：选中与滚动都归零，且只剩该分类的项。
        run_op(hwnd, &mut run, ScrollOp::Settings(Action::Category(1)));
        let page = run.settings.as_ref().unwrap();
        assert_eq!(page.category(), 1);
        assert_eq!(page.selected(), 0);
        assert!(page
            .visible()
            .iter()
            .all(|i| page.items()[*i].category == crate::settings_page::Category::ALL[0]));
        // 键盘翻页不会把选中项推出列表。
        run_op(hwnd, &mut run, ScrollOp::Settings(Action::End));
        let page = run.settings.as_ref().unwrap();
        assert_eq!(page.selected(), page.len() - 1);
        drop(gate);
    }

    #[test]
    fn settings_click_picks_category_and_row_without_moving_the_caret() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-click",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        assert!(run.settings.is_none(), "构造出来的 WindowRun 里设置页是关着的");
        let hwnd = HWND(std::ptr::null_mut());
        open_settings(hwnd, &mut run);
        // 测试环境没有真窗口，`client_size` 是 0×0 —— 这里注入一份 800×600 的
        // 合成几何，模拟「上一帧真的画出去」的那一份。**每次状态变化之后都要
        // 重新注入**：`refresh_settings` 会按真实客户区把它重算成 0×0。
        let area = crate::settings_page::Rect {
            left: 0,
            top: 0,
            right: 800,
            bottom: 600,
        };
        fn inject_layout(
            run: &WindowRun,
            area: crate::settings_page::Rect,
        ) -> crate::settings_page::Layout {
            let page = run.settings.as_ref().expect("页面开着");
            let layout = crate::settings_page::layout_in(
                area,
                1.0,
                34,
                20,
                crate::settings_page::Category::COUNT + 1,
                page.len(),
                page.selected(),
                page.first_row(),
                page.category(),
            );
            with_cell(|c| {
                c.state.as_mut().unwrap().settings_last_layout = layout.clone();
            });
            layout
        }
        let layout = inject_layout(&run, area);
        let caret_before = run
            .documents
            .active()
            .and_then(|b| b.editing.as_ref().map(|e| e.editor.caret.head));
        // ① 点第 3 个分类（下标 2）。
        let cat = layout.categories[2];
        apply_click(
            hwnd,
            &mut run,
            (cat.left + cat.right) / 2,
            (cat.top + cat.bottom) / 2,
            1,
            false,
            false,
            false,
            false,
        );
        assert_eq!(run.settings.as_ref().unwrap().category(), 2);
        // ② 点第 3 项（当前分类有 5 项，够用）。
        let layout = inject_layout(&run, area);
        let row = layout.rows[2];
        apply_click(
            hwnd,
            &mut run,
            (row.left + row.right) / 2,
            (row.top + row.bottom) / 2,
            1,
            false,
            false,
            false,
            false,
        );
        assert_eq!(
            run.settings.as_ref().unwrap().selected(),
            2,
            "点第 3 行必须选中第 3 项"
        );
        assert_eq!(
            run.documents
                .active()
                .and_then(|b| b.editing.as_ref().map(|e| e.editor.caret.head)),
            caret_before,
            "点设置页绝不能移动正文光标"
        );
        drop(gate);
    }

    #[test]
    fn settings_page_shadows_other_overlays_and_menu() {
        // 页面开着时快速打开 / 命令面板 / 搜索条 / F10 都被吞掉 —— 它们与页面
        // 同时出现只会留下一个说不清的中间态。
        use windows::Win32::UI::Input::KeyboardAndMouse as K;
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-modal",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        assert!(run.settings.is_none(), "构造出来的 WindowRun 里设置页是关着的");
        let hwnd = HWND(std::ptr::null_mut());
        open_settings(hwnd, &mut run);
        assert!(key_ops(K::VK_P.0, true, false, false, false).is_empty());
        assert!(key_ops(K::VK_P.0, true, true, false, false).is_empty());
        assert!(key_ops(K::VK_F.0, true, false, false, false).is_empty());
        assert!(key_ops(K::VK_B.0, true, false, false, false).is_empty());
        // 关掉之后恢复：`Ctrl+P` 又是快速打开。
        run.settings = None;
        with_cell(|c| {
            let s = c.state.as_mut().unwrap();
            s.settings = None;
            s.settings_last_layout = crate::settings_page::Layout::default();
        });
        assert_eq!(
            key_ops(K::VK_P.0, true, false, false, false),
            vec![ScrollOp::OpenQuick]
        );
        drop(gate);
    }

    #[test]
    fn settings_page_snapshot_agrees_with_the_save_path_limit() {
        // 设置页显示的 `convert_limit_mb` 与真正保存时用的是**同一个**解析函数 ——
        // 页面说 1024 MB 而保存按别的上限转码是最糟的一类「文档说谎」。
        let items = crate::settings_page::collect(
            &crate::settings_page::Env::from_pairs(&[("PDC_CONVERT_LIMIT_MB", "7")]),
            Some(&crate::settings::Settings::parse("convert_limit_mb=3\n")),
            &crate::settings_page::Live {
                theme: crate::theme::ThemeName::DEFAULT,
                chrome: crate::chrome_mode::ChromeMode::DEFAULT,
                indent: crate::indent::Prefs {
                    use_spaces: None,
                    width: None,
                },
                wrap: WrapPref::Off,
            },
        );
        let shown = items
            .iter()
            .find(|i| i.key == "convert_limit_mb")
            .expect("必须有这一项");
        let saved = crate::settings::resolve_convert_limit(Some("7"), Some("convert_limit_mb=3\n"));
        assert_eq!(shown.value, format!("{} MB", saved.value));
        assert_eq!(shown.source.label(), saved.origin.label());
    }

    // ── P2：设置页编辑（写盘 + 生效）────────────────────────────────

    /// 用**测试指定路径**打开设置页（不碰真实 `LOCALAPPDATA`）。
    ///
    /// 与 `open_settings` 的差别只有「设置文件在哪」：页面 / 写通道 / 镜像的接线
    /// 全部走生产函数，所以下面几条测的是真实路径。
    fn open_settings_at(run: &mut WindowRun, path: std::path::PathBuf) -> HWND {
        let hwnd = HWND(std::ptr::null_mut());
        let store = crate::settings_store::Store::at(path);
        let (theme, chrome) = with_cell(|c| {
            let s = c.state.as_ref().expect("测试必须先装好 AppState");
            (s.theme, s.chrome_mode)
        });
        let live = crate::settings_page::Live::capture(theme, chrome);
        let items = crate::settings_page::collect(
            &crate::settings_page::Env::default(),
            Some(store.settings()),
            &live,
        );
        run.settings = Some(crate::settings_page::Page::new(items));
        run.settings_store = Some(store);
        refresh_settings(hwnd, run);
        hwnd
    }

    /// 在页面里输入查询（走与真实按键同一条 `ScrollOp` 路径）。
    fn settings_query(run: &mut WindowRun, hwnd: HWND, needle: &str) {
        for c in needle.chars() {
            run_op(hwnd, run, ScrollOp::SettingsChar(c));
        }
    }

    /// 测试期间临时改软换行的进程级偏好 —— 离开作用域还原，避免污染并行测试。
    struct WrapPrefGuard(WrapPref);
    impl WrapPrefGuard {
        fn new() -> Self {
            Self(wrap_pref())
        }
    }
    impl Drop for WrapPrefGuard {
        fn drop(&mut self) {
            set_wrap_pref(self.0);
        }
    }

    #[test]
    fn settings_edit_theme_writes_the_file_applies_live_and_updates_the_row() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-theme",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-edit-theme");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        // 过滤到 theme 并把焦点交给列表（与用户按键同一条路径）。
        settings_query(&mut run, hwnd, "theme");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        let item = run.settings.as_ref().unwrap().selected_item().unwrap();
        assert_eq!(item.key, "theme", "查询 theme 后第一项必须就是它");
        assert_eq!(item.value, "dark");

        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));

        // ① 盘上真的有 theme=light。
        let text = std::fs::read_to_string(&path).expect("设置文件必须被创建");
        assert!(text.contains("theme=light"), "{text}");
        // ② 立即生效：屏幕上的主题已经换了。
        assert_eq!(
            with_cell(|c| c.state.as_ref().unwrap().theme),
            crate::theme::ThemeName::parse("light").unwrap(),
            "Apply::Live 的键必须立即生效"
        );
        // ③ 页面上那一行更新了值 / 文件形态 / 来源。
        let item = run.settings.as_ref().unwrap().selected_item().unwrap();
        assert_eq!(item.value, "light");
        assert_eq!(item.raw.as_deref(), Some("light"));
        assert_eq!(item.source, crate::settings_page::Source::File);
        // ④ 状态栏说「已保存」。
        with_cell(|c| {
            let status = c
                .state
                .as_ref()
                .unwrap()
                .save_status
                .clone()
                .unwrap_or_default();
            assert!(status.contains("设置已保存"), "状态栏：{status}");
        });
        drop(gate);
    }

    #[test]
    fn settings_reset_removes_the_key_from_the_file() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-reset-theme",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-reset-theme");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "theme");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path).unwrap().contains("theme=light"));

        // Backspace = 恢复默认：删掉这一行（不是写一个和默认一样的值）。
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Backspace));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("theme="), "默认值不该留在文件里：{text}");
        let item = run.settings.as_ref().unwrap().selected_item().unwrap();
        assert_eq!(item.value, "dark");
        assert_eq!(item.source, crate::settings_page::Source::Default);
        assert_eq!(
            with_cell(|c| c.state.as_ref().unwrap().theme),
            crate::theme::ThemeName::DEFAULT,
            "恢复默认必须立即切回默认主题"
        );
        drop(gate);
    }

    #[test]
    fn a_failed_settings_write_keeps_the_row_and_reports_it() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-write-fail",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-write-fail");
        // 设置文件的位置是一个**目录**：原子替换必然失败。
        let path = dir.path().join("settings.txt");
        std::fs::create_dir(&path).unwrap();
        let hwnd = open_settings_at(&mut run, path);
        settings_query(&mut run, hwnd, "theme");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));

        // 页面保持原值（与磁盘一致），状态栏说明没保存。
        let item = run.settings.as_ref().unwrap().selected_item().unwrap();
        assert_eq!(item.value, "dark", "写盘失败时页面不能显示一个没保存的值");
        assert_eq!(item.source, crate::settings_page::Source::Default);
        assert_eq!(
            with_cell(|c| c.state.as_ref().unwrap().theme),
            crate::theme::ThemeName::DEFAULT,
            "写盘失败时不能悄悄生效"
        );
        with_cell(|c| {
            let status = c
                .state
                .as_ref()
                .unwrap()
                .save_status
                .clone()
                .unwrap_or_default();
            assert!(status.contains("没有保存"), "状态栏：{status}");
        });
        drop(gate);
    }

    #[test]
    fn settings_edit_wheel_lines_persists_and_updates_the_scroll_step() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-wheel",
            ".txt",
            b"l0\nl1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\n",
        );
        let mut run = run_for_sidebar_tests(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-edit-wheel");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "mouse_wheel_lines");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        assert_eq!(
            run.settings.as_ref().unwrap().selected_item().unwrap().key,
            "mouse_wheel_lines"
        );
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        // ① 盘上 3 → 4，`WindowRun` 也更新了（下一次滚动就读到 4）。
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("mouse_wheel_lines=4"));
        assert_eq!(run.wheel_lines, 4);
        // ② 滚一格真的走 4 行（不是常量 3）。
        {
            let mut run = run;
            with_cell(|c| {
                let s = c.state.as_mut().unwrap();
                s.viewport.top_line = 0;
                s.viewport.page_rows = 4;
                s.viewport.columns = 80;
            });
            apply_scroll(hwnd, &mut run, crate::scroll::ScrollRequest::Lines(1));
            assert_eq!(viewport_top_line(&run), 4, "一格 = 设置里的 4 行");
            run.wheel_lines = 1;
            apply_scroll(hwnd, &mut run, crate::scroll::ScrollRequest::Lines(-1));
            assert_eq!(viewport_top_line(&run), 3, "把设置改小，步长立刻跟着变");
        }
        drop(gate);
    }

    #[test]
    fn settings_edit_caret_blink_persists_and_updates_the_interval() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-caret",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-edit-caret");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "caret_blink_ms");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("caret_blink_ms=531"));
        assert_eq!(run.caret_blink_ms, 531);
        // 测试里没有窗口：`rearm_caret_timer` 不装定时器（否则会留下线程定时器），
        // 但字段已经按新间隔更新。
        assert!(run.caret_timer.is_none());
        drop(gate);
    }

    #[test]
    fn settings_edit_line_numbers_persists_and_updates_the_mirror() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-gutter",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-edit-gutter");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "show_line_numbers");
        assert_eq!(
            run.settings.as_ref().unwrap().selected_item().unwrap().key,
            "show_line_numbers"
        );
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        // 默认是「开」→ 改成「关」：盘上落 `false`，镜像也变（绘制与命中同一字段）。
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("show_line_numbers=false"));
        assert!(!with_cell(|c| c.state.as_ref().unwrap().show_line_numbers));
        let item = run.settings.as_ref().unwrap().selected_item().unwrap();
        assert_eq!(item.value, "关");
        assert_eq!(item.source, crate::settings_page::Source::File);

        // 再改一次 → 回到「开」。
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(with_cell(|c| c.state.as_ref().unwrap().show_line_numbers));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("show_line_numbers=true"));
        drop(gate);
    }

    #[test]
    fn settings_edit_status_bar_persists_and_is_marked_restart() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-statusbar",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-edit-statusbar");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "show_status_bar");
        assert_eq!(
            run.settings.as_ref().unwrap().selected_item().unwrap().key,
            "show_status_bar"
        );
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        // 盘上落 false；这一行标「需重启」，本次运行的布局**不动**。
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("show_status_bar=false"));
        let page = run.settings.as_ref().unwrap();
        let item = page.selected_item().unwrap();
        assert_eq!(item.value, "关");
        assert_eq!(item.source, crate::settings_page::Source::File);
        assert_eq!(
            page.selected_spec().unwrap().apply,
            crate::settings_schema::Apply::Restart
        );
        assert!(
            crate::view::show_status_bar(),
            "重启项：本次运行里的状态栏仍然在"
        );
        drop(gate);
    }

    #[test]
    fn settings_edit_scrollbar_width_persists_and_updates_the_pref() {
        let gate = with_cell_test();
        /// 进程级滚动条宽度：测试结束还原，避免污染并行的绘制测试。
        struct Guard(i32);
        impl Drop for Guard {
            fn drop(&mut self) {
                crate::view::set_scrollbar_width(self.0);
            }
        }
        let _guard = Guard(crate::view::scrollbar_width());
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-scrollbar",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-edit-scrollbar");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "scrollbar.width");
        assert_eq!(
            run.settings.as_ref().unwrap().selected_item().unwrap().key,
            "scrollbar.width"
        );
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("scrollbar.width=15"));
        assert_eq!(crate::view::scrollbar_width(), 15, "立即生效");
        let item = run.settings.as_ref().unwrap().selected_item().unwrap();
        assert_eq!(item.value, "15 px");
        drop(gate);
    }

    #[test]
    fn settings_edit_font_size_persists_and_is_marked_restart() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-font",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-edit-font");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "font.size");
        assert_eq!(
            run.settings.as_ref().unwrap().selected_item().unwrap().key,
            "font.size"
        );
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("font.size=16"));
        let page = run.settings.as_ref().unwrap();
        let item = page.selected_item().unwrap();
        assert_eq!(item.value, "16 px");
        assert_eq!(
            page.selected_spec().unwrap().apply,
            crate::settings_schema::Apply::Restart
        );
        assert_eq!(
            crate::view::font_metrics().size_px,
            15,
            "重启项：本次运行的字号不变"
        );
        drop(gate);
    }

    #[test]
    fn settings_edit_font_family_persists_and_is_marked_restart() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-family",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-edit-family");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "font.family");
        assert_eq!(
            run.settings.as_ref().unwrap().selected_item().unwrap().key,
            "font.family"
        );
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("font.family=cascadia"));
        let page = run.settings.as_ref().unwrap();
        let item = page.selected_item().unwrap();
        assert_eq!(item.value, "Cascadia Mono");
        assert_eq!(
            page.selected_spec().unwrap().apply,
            crate::settings_schema::Apply::Restart
        );
        assert_eq!(
            crate::view::font_metrics().family,
            "Consolas",
            "重启项：本次运行的字体族不变"
        );
        drop(gate);
    }

    #[test]
    fn settings_edit_save_target_persists_and_is_marked_next_open() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-save-target",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-edit-save-target");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "save_encoding_target");
        assert_eq!(
            run.settings.as_ref().unwrap().selected_item().unwrap().key,
            "save_encoding_target"
        );
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("save_encoding_target=utf8"));
        let page = run.settings.as_ref().unwrap();
        let item = page.selected_item().unwrap();
        assert_eq!(item.value, "UTF-8");
        assert_eq!(
            page.selected_spec().unwrap().apply,
            crate::settings_schema::Apply::NextOpen
        );
        // **P3**：新缓冲的默认保存格式以同一份 Store 底稿为准（本次编辑已生效）。
        assert_eq!(
            crate::save_format::defaults().encoding,
            Some(projectdocs_text::Encoding::Utf8),
            "改完就应该影响之后打开的缓冲"
        );
        crate::save_format::set_defaults(crate::save_format::SaveFormat {
            encoding: None,
            eol: None,
        });
        drop(gate);
    }

    #[test]
    fn settings_edit_backup_toggles_apply_immediately() {
        let gate = with_cell_test();
        /// 备份两项都是进程级开关：测试结束还原，避免污染并行的退出路径测试。
        struct Guard {
            on: bool,
            days: u64,
        }
        impl Drop for Guard {
            fn drop(&mut self) {
                set_backup_on_exit(self.on);
                crate::recovery::set_stale_days(self.days);
            }
        }
        let _guard = Guard {
            on: backup_on_exit(),
            days: crate::recovery::stale_days(),
        };
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-backup",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-edit-backup");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());

        // ① 关掉「退出时备份」：立即生效，且退出路径真的不写。
        settings_query(&mut run, hwnd, "backup_on_exit");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("backup_on_exit=false"));
        assert!(!backup_on_exit(), "关掉之后退出路径必须看得到");
        make_dirty(&mut run, 0);
        let backup_dir = dir.path().join("backups");
        std::fs::create_dir_all(&backup_dir).unwrap();
        assert!(
            write_exit_backup_at(&mut run, 0, Some(&backup_dir)).is_none(),
            "关掉之后不能写退出备份"
        );

        // ② 保留天数：30 → 31（默认 30，`→` 加一）。
        //    先把查询清掉：焦点从列表退回搜索框，退格删掉 `backup_on_exit`。
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Focus(-1)));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Focus(-1)));
        for _ in 0.."backup_on_exit".len() {
            run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Backspace));
        }
        settings_query(&mut run, hwnd, "backup_keep_days");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("backup_keep_days=31"));
        assert_eq!(crate::recovery::stale_days(), 31, "立即生效");
        drop(gate);
    }

    #[test]
    fn save_cleanup_trims_and_adds_a_final_newline_before_writing() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "save-cleanup",
            ".txt",
            b"a  \nb\t\nc",
        );
        let mut run = run_with_one_document(&file);
        // 关着时一个字节都不动。
        apply_save_cleanup(&mut run);
        assert_eq!(doc_bytes(&mut run), b"a  \nb\t\nc");

        crate::save_format::set_cleanup(crate::save_format::Cleanup {
            trim_trailing_ws: true,
            final_newline: true,
        });
        apply_save_cleanup(&mut run);
        assert_eq!(
            doc_bytes(&mut run),
            b"a\nb\nc\n",
            "行尾空白删掉、末尾补一个换行"
        );
        // 整理是一个可撤销单元。
        let buf = run.documents.active_mut().unwrap();
        let ed = buf.editing.as_mut().unwrap();
        ed.editor.undo(buf.opened.doc.as_mut().unwrap());
        assert_eq!(doc_bytes(&mut run), b"a  \nb\t\nc", "Ctrl+Z 退回整理前");
        crate::save_format::set_cleanup(crate::save_format::Cleanup::default());
        drop(gate);
    }

    /// 当前文档全文（测试用）。
    fn doc_bytes(run: &mut WindowRun) -> Vec<u8> {
        let doc = run
            .documents
            .active_mut()
            .and_then(|b| b.opened.doc.as_mut())
            .expect("测试必须有文档");
        doc.end_edit();
        let len = doc.committed_len();
        doc.read_range(0, len as u32).unwrap_or_default()
    }

    #[test]
    fn settings_edit_save_cleanup_toggles_apply_immediately() {
        let gate = with_cell_test();
        struct Guard(crate::save_format::Cleanup);
        impl Drop for Guard {
            fn drop(&mut self) {
                crate::save_format::set_cleanup(self.0);
            }
        }
        let _guard = Guard(crate::save_format::cleanup());
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-cleanup",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-edit-cleanup");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "ensure_final_newline");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("ensure_final_newline=true"));
        assert!(
            crate::save_format::cleanup().final_newline,
            "下次保存就用新开关"
        );
        assert!(
            !crate::save_format::cleanup().trim_trailing_ws,
            "只翻了被改的那一项"
        );
        drop(gate);
    }

    #[test]
    fn autosave_tick_and_focus_lost_respect_the_mode() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "autosave-tick",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        make_dirty(&mut run, 0);
        // 关着：定时器到点也不写盘。
        run.autosave_mode = crate::save_format::AutoSave::Off;
        autosave_tick(hwnd_null(), &mut run);
        assert!(run.documents.active().unwrap().save_job.is_none());

        // after_delay：到点就保存（复用 Ctrl+S 的路径）。
        run.autosave_mode = crate::save_format::AutoSave::AfterDelay;
        autosave_tick(hwnd_null(), &mut run);
        assert!(
            run.documents.active().unwrap().save_job.is_some(),
            "after_delay 到点必须真的起保存任务"
        );

        // 失焦只在 on_focus_lost 模式下动手；after_delay 模式下失焦不重复保存。
        let mut run = run_with_one_document(&file);
        make_dirty(&mut run, 0);
        run.autosave_mode = crate::save_format::AutoSave::AfterDelay;
        autosave_on_focus_lost(hwnd_null(), &mut run);
        assert!(run.documents.active().unwrap().save_job.is_none());
        run.autosave_mode = crate::save_format::AutoSave::OnFocusLost;
        autosave_on_focus_lost(hwnd_null(), &mut run);
        assert!(
            run.documents.active().unwrap().save_job.is_some(),
            "失焦模式必须保存"
        );
        drop(gate);
    }

    #[test]
    fn settings_edit_autosave_applies_immediately() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-autosave",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-edit-autosave");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "auto_save_ms");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("auto_save_ms=1001"));
        assert_eq!(run.autosave_ms, 1001, "立即生效");

        // 再把模式改成「停止输入后」：文件里存的是设置值名。
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Focus(-1)));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Focus(-1)));
        for _ in 0.."auto_save_ms".len() {
            run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Backspace));
        }
        settings_query(&mut run, hwnd, "auto_save");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("auto_save=after_delay"));
        assert_eq!(run.autosave_mode, crate::save_format::AutoSave::AfterDelay);
        drop(gate);
    }

    #[test]
    fn settings_edit_p4_recent_and_tree_apply_immediately() {
        let gate = with_cell_test();
        struct Guard {
            recent: usize,
            tree: bool,
        }
        impl Drop for Guard {
            fn drop(&mut self) {
                crate::recent::set_max_entries(self.recent);
                set_tree_refresh_on_activate(self.tree);
            }
        }
        let _guard = Guard {
            recent: crate::recent::max_entries(),
            tree: tree_refresh_on_activate(),
        };
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-p4",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-edit-p4");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());

        settings_query(&mut run, hwnd, "recent.max");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("recent.max=31"));
        assert_eq!(crate::recent::max_entries(), 31, "立即生效");

        // 清掉查询再改下一项（焦点从列表退回搜索框）。
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Focus(-1)));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Focus(-1)));
        for _ in 0.."recent.max".len() {
            run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Backspace));
        }
        settings_query(&mut run, hwnd, "tree.refresh_on_activate");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("tree.refresh_on_activate=false"));
        assert!(!tree_refresh_on_activate(), "立即生效");
        drop(gate);
    }

    #[test]
    fn settings_edit_search_defaults_apply_to_the_next_search() {
        let gate = with_cell_test();
        struct Guard(projectdocs_core::search::SearchOptions);
        impl Drop for Guard {
            fn drop(&mut self) {
                crate::search_panel::set_defaults(self.0);
            }
        }
        let _guard = Guard(crate::search_panel::defaults());
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-search-defaults",
            ".txt",
            b"aa\nbb\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new(
            "shell/app",
            "settings-edit-search-defaults",
        );
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "search.default_case_sensitive");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("search.default_case_sensitive=true"));
        // 新默认值只在**下一次**打开搜索条时生效。
        open_search(hwnd_null(), &mut run, false);
        let options = run.search.as_ref().unwrap().panel.options();
        assert!(options.case_sensitive, "新搜索必须带上设置的默认值");
        assert!(!options.regex, "没改的那一项保持默认");
        drop(gate);
    }

    #[test]
    fn settings_edit_tabs_close_button_applies_immediately() {
        let gate = with_cell_test();
        struct Guard(crate::tabbar::CloseButtons);
        impl Drop for Guard {
            fn drop(&mut self) {
                crate::tabbar::set_close_buttons(self.0);
            }
        }
        let _guard = Guard(crate::tabbar::close_buttons());
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-tabs-close",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-edit-tabs-close");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "tabs.close_button");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("tabs.close_button=always"));
        assert_eq!(
            crate::tabbar::close_buttons(),
            crate::tabbar::CloseButtons::Always,
            "绘制与命中下一次就用新模式"
        );
        drop(gate);
    }

    #[test]
    fn settings_edit_sidebar_width_applies_immediately() {
        let gate = with_cell_test();
        struct Guard(i32);
        impl Drop for Guard {
            fn drop(&mut self) {
                crate::filetree::set_panel_width(self.0);
            }
        }
        let _guard = Guard(crate::filetree::panel_width_setting());
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-sidebar",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-edit-sidebar");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "sidebar.width");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("sidebar.width=241"));
        assert_eq!(crate::filetree::panel_width_setting(), 241, "立即生效");
        // 绘制与命中同源：同一个函数按新宽度排版，窄窗口仍然只占一半。
        assert_eq!(crate::filetree::panel_width(1920, 1.0), 241);
        assert_eq!(crate::filetree::panel_width(400, 1.0), 200);
        drop(gate);
    }

    #[test]
    fn settings_edit_preview_width_applies_immediately() {
        let gate = with_cell_test();
        struct Guard(i32);
        impl Drop for Guard {
            fn drop(&mut self) {
                crate::preview::set_panel_width(self.0);
            }
        }
        let _guard = Guard(crate::preview::panel_width_setting());
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-preview",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-edit-preview");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "preview.width");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("preview.width=561"));
        assert_eq!(crate::preview::panel_width_setting(), 561, "立即生效");
        assert_eq!(crate::preview::panel_width(1920, 1.0), 561, "绘制与命中共用同一个数");
        drop(gate);
    }

    #[test]
    fn settings_edit_preview_sync_scroll_applies_immediately() {
        let gate = with_cell_test();
        struct Guard(bool);
        impl Drop for Guard {
            fn drop(&mut self) {
                crate::preview::set_sync_scroll(self.0);
            }
        }
        let _guard = Guard(crate::preview::sync_scroll());
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-preview-sync",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-edit-preview-sync");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "preview.sync_scroll");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("preview.sync_scroll=false"));
        assert!(!crate::preview::sync_scroll(), "下一次刷新预览就不再跟随");
        drop(gate);
    }

    #[test]
    fn search_hit_limit_keeps_only_the_first_hits() {
        let gate = with_cell_test();
        struct Guard(usize);
        impl Drop for Guard {
            fn drop(&mut self) {
                crate::search_panel::set_max_hits(self.0);
            }
        }
        let _guard = Guard(crate::search_panel::max_hits());
        let content = "MARK\n".repeat(300);
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "search-hit-limit",
            ".txt",
            content.as_bytes(),
        );
        let mut run = run_with_one_document(&file);
        crate::search_panel::set_max_hits(100);
        let mut st = SearchState::new(
            false,
            crate::search_panel::range::Snapshot {
                selection: None,
                doc_len: 0,
            },
        );
        for ch in "MARK".chars() {
            st.panel.push(ch);
        }
        run.search = Some(st);
        restart_search(hwnd_null(), &mut run);
        for _ in 0..2000 {
            poll_search(hwnd_null(), &mut run);
            if run.search.as_ref().is_some_and(|s| s.job.is_none()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let st = run.search.as_ref().unwrap();
        assert_eq!(st.hits.len(), 100, "只保留前 100 处（上限来自设置）");
        assert_eq!(st.hit_count, 300, "计数不受上限影响，仍然准确");
        drop(gate);
    }

    #[test]
    fn settings_edit_search_max_hits_applies_immediately() {
        let gate = with_cell_test();
        struct Guard(usize);
        impl Drop for Guard {
            fn drop(&mut self) {
                crate::search_panel::set_max_hits(self.0);
            }
        }
        let _guard = Guard(crate::search_panel::max_hits());
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-max-hits",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-edit-max-hits");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "search.max_hits");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(-1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("search.max_hits=999999"));
        assert_eq!(crate::search_panel::max_hits(), 999_999, "下一次搜索就用新上限");
        drop(gate);
    }

    #[test]
    fn settings_edit_tabs_show_single_applies_immediately() {
        let gate = with_cell_test();
        struct Guard(bool);
        impl Drop for Guard {
            fn drop(&mut self) {
                crate::tabbar::set_show_single(self.0);
            }
        }
        let _guard = Guard(crate::tabbar::show_single());
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-show-single",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-edit-show-single");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "tabs.show_single");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("tabs.show_single=true"));
        assert!(crate::tabbar::show_single(), "下一帧就按标签槽位画");
        assert!(crate::tabbar::shows_tab_strip(1));
        drop(gate);
    }

    #[test]
    fn settings_edit_tabs_max_visible_applies_immediately() {
        let gate = with_cell_test();
        struct Guard(usize);
        impl Drop for Guard {
            fn drop(&mut self) {
                crate::tabbar::set_max_visible(self.0);
            }
        }
        let _guard = Guard(crate::tabbar::max_visible());
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-max-visible",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-edit-max-visible");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "tabs.max_visible");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(-1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("tabs.max_visible=19"));
        assert_eq!(crate::tabbar::max_visible(), 19, "下一帧就按新上限排");
        drop(gate);
    }

    #[test]
    fn settings_edit_remember_geometry_applies_immediately() {
        let gate = with_cell_test();
        struct Guard(bool);
        impl Drop for Guard {
            fn drop(&mut self) {
                set_remember_geometry(self.0);
            }
        }
        let _guard = Guard(remember_geometry());
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-geometry",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-edit-geometry");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "window.remember_geometry");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("window.remember_geometry=false"));
        assert!(!remember_geometry(), "下一次退出不再写 window.txt");
        drop(gate);
    }

    #[test]
    fn session_snapshot_lists_saved_documents_and_the_active_tab() {
        let gate = with_cell_test();
        let files = run_with_documents(&[
            ("session-a", b"aa\n"),
            ("session-b", b"bb\n"),
            ("session-c", b"cc\n"),
        ]);
        let mut run = run_with_one_document(&files[0]);
        push_file(&mut run, &files[1]);
        push_file(&mut run, &files[2]);
        run.documents.switch_to(1);
        let session = session_of(&run).expect("三个有路径的文档");
        assert_eq!(session.paths.len(), 3);
        assert_eq!(session.active, 1);
        assert_eq!(session.paths[0], files[0].path());
        // 关着时退出不写会话；开着时才写（这里只验证快照本身）。
        drop(gate);
    }

    #[test]
    fn settings_edit_restore_session_applies_immediately() {
        let gate = with_cell_test();
        struct Guard(bool);
        impl Drop for Guard {
            fn drop(&mut self) {
                set_restore_session(self.0);
            }
        }
        let _guard = Guard(restore_session_enabled());
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-restore-session",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new(
            "shell/app",
            "settings-edit-restore-session",
        );
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "restore_session");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("restore_session=true"));
        assert!(restore_session_enabled(), "下一次退出就会写会话");
        drop(gate);
    }

    #[test]
    fn settings_edit_search_context_lines_applies_immediately() {
        let gate = with_cell_test();
        struct Guard(usize);
        impl Drop for Guard {
            fn drop(&mut self) {
                crate::results::set_context_lines(self.0);
            }
        }
        let _guard = Guard(crate::results::context_lines());
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-context-lines",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new(
            "shell/app",
            "settings-edit-context-lines",
        );
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "search.context_lines");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("search.context_lines=1"));
        assert_eq!(crate::results::context_lines(), 1, "下一次刷新结果列表就用新值");
        drop(gate);
    }

    #[test]
    fn settings_edit_chain_budgets_apply_immediately() {
        let gate = with_cell_test();
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                crate::chain::set_max_files_scanned(crate::chain::MAX_FILES_SCANNED);
                crate::chain::set_max_bytes_per_file_mb(1);
            }
        }
        let _guard = Guard;
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-chain-budget",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-edit-chain-budget");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "search.project_max_files");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("search.project_max_files=2001"));
        assert_eq!(crate::chain::max_files_scanned(), 2001, "立即生效");

        // 清查询再改字节上限。
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Focus(-1)));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Focus(-1)));
        for _ in 0.."search.project_max_files".len() {
            run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Backspace));
        }
        settings_query(&mut run, hwnd, "search.project_max_bytes");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("search.project_max_bytes=2"));
        assert_eq!(crate::chain::max_bytes_per_file(), 2 << 20);
        drop(gate);
    }

    #[test]
    fn settings_edit_tree_and_outline_data_apply_immediately() {
        let gate = with_cell_test();
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                crate::traverse::set_respect_gitignore(true);
                crate::outline::set_max_bytes_mb(1);
            }
        }
        let _guard = Guard;
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-tree-outline",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-edit-tree-outline");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "tree.respect_gitignore");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("tree.respect_gitignore=false"));
        assert!(!crate::traverse::respect_gitignore(), "立即生效");

        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Focus(-1)));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Focus(-1)));
        for _ in 0.."tree.respect_gitignore".len() {
            run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Backspace));
        }
        settings_query(&mut run, hwnd, "outline.max_bytes");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("outline.max_bytes=2"));
        assert_eq!(crate::outline::max_bytes(), 2 << 20);
        drop(gate);
    }

    #[test]
    fn settings_edit_sidebar_show_hidden_applies_immediately() {
        let gate = with_cell_test();
        struct Guard(bool);
        impl Drop for Guard {
            fn drop(&mut self) {
                crate::filetree::set_show_hidden(self.0);
            }
        }
        let _guard = Guard(crate::filetree::show_hidden());
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-show-hidden",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-edit-show-hidden");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "sidebar.show_hidden");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("sidebar.show_hidden=true"));
        assert!(crate::filetree::show_hidden(), "下一次展开就重读");
        assert!(run.tree.is_none(), "已建的树被丢掉，下一次展开按新值读");
        drop(gate);
    }

    #[test]
    fn custom_chords_run_before_the_hardcoded_table() {
        let gate = with_cell_test();
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) {
                crate::keymap::set_custom("");
            }
        }
        let _guard = Guard;
        // 缺省：Ctrl+Shift+U 什么都不做。
        assert!(key_ops(0x55, true, true, false, false).is_empty());
        crate::keymap::set_custom("ctrl+shift+u=undo");
        assert_eq!(
            key_ops(0x55, true, true, false, false),
            crate::commands::Command::Undo.ops(),
            "命中自定义就走对应命令"
        );
        // 其他的仍走硬编码：Ctrl+Z 还是撤销。
        assert_eq!(
            key_ops(0x5A, true, false, false, false),
            crate::commands::Command::Undo.ops()
        );
        // 无 Ctrl / Alt 的自定义不会被查（正文输入不受影响）。
        assert!(key_ops(0x55, false, true, false, false).is_empty());
        drop(gate);
    }

    #[test]
    fn reset_all_deletes_known_keys_but_keeps_comments_and_unknown() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "reset-all-doc",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "reset-all");
        let path = dir.path().join("settings.txt");
        std::fs::write(
            &path,
            "theme=light\nwrap=true\nfuture.key=1\n# keep me\nversion=1\n",
        )
        .unwrap();
        let hwnd = open_settings_at(&mut run, path.clone());
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::ResetAll));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("theme=light"), "已知键被删掉：{text}");
        assert!(!text.contains("wrap=true"), "已知键被删掉：{text}");
        assert!(text.contains("future.key=1"), "未知键保留：{text}");
        assert!(text.contains("# keep me"), "注释保留：{text}");
        assert!(text.contains("version=1"), "版本号保留：{text}");
        assert!(run.settings.is_none(), "重置后页面关闭（下一次打开按新值读）");
        let status = with_cell(|c| c.state.as_ref().and_then(|s| s.save_status.clone()));
        assert!(
            status.as_deref().unwrap_or("").contains("已恢复全部默认"),
            "状态栏要说明发生了什么：{status:?}"
        );
        drop(gate);
    }

    #[test]
    fn the_vscode_preset_switches_tabs_with_page_keys() {
        let gate = with_cell_test();
        struct Guard(crate::keymap::Preset);
        impl Drop for Guard {
            fn drop(&mut self) {
                crate::keymap::set_preset(self.0);
            }
        }
        let _guard = Guard(crate::keymap::preset());
        assert_eq!(
            key_ops(0x09, true, false, false, false),
            crate::commands::Command::NextTab.ops(),
            "缺省 Ctrl+Tab 是下一个标签"
        );
        crate::keymap::set_preset(crate::keymap::Preset::Vscode);
        assert!(
            key_ops(0x09, true, false, false, false).is_empty(),
            "vscode 组取消 Ctrl+Tab"
        );
        assert_eq!(
            key_ops(0x22, true, false, false, false),
            crate::commands::Command::NextTab.ops(),
            "vscode 组用 Ctrl+PageDown 切下一个"
        );
        assert_eq!(
            key_ops(0x53, true, false, false, false),
            crate::commands::Command::Save.ops()
        );
        drop(gate);
    }

    #[test]
    fn settings_edit_wrap_persists_and_flips_the_active_document() {
        let gate = with_cell_test();
        let _wrap = WrapPrefGuard::new();
        // 软换行偏好是**进程级**的（`WRAP_PREF`），而 `reload_confirmation_is_consumed_once`
        // 会在另一个测试里真的 `Alt+Z` 一次并留下 `Auto`。这里显式从「关」开始，
        // 否则本测试的结果取决于两个测试谁先跑 —— 那种测试比没有更糟。
        set_wrap_pref(WrapPref::Off);
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "settings-edit-wrap",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        let dir = projectdocs_testutil::TempDir::new("shell/app", "settings-edit-wrap");
        let path = dir.path().join("settings.txt");
        let hwnd = open_settings_at(&mut run, path.clone());
        settings_query(&mut run, hwnd, "wrap");
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Activate));
        assert_eq!(
            run.settings.as_ref().unwrap().selected_item().unwrap().key,
            "wrap"
        );
        run_op(hwnd, &mut run, ScrollOp::Settings(crate::settings_page::Action::Adjust(1)));
        assert!(std::fs::read_to_string(&path).unwrap().contains("wrap=true"));
        assert_eq!(wrap_pref(), WrapPref::Auto);
        assert!(
            run.documents
                .active()
                .and_then(|b| b.opened.view.wrap_columns())
                .is_some(),
            "当前文档必须真的开上软换行"
        );
        drop(gate);
    }

    #[test]
    fn new_document_is_untitled() {
        // **D04**：新建后标签/标题/状态栏都显示「无标题」，不暴露临时路径。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "new-untitled",
            ".txt",
            b"aa\n",
        );
        let mut run = run_with_one_document(&file);
        new_untitled(HWND(std::ptr::null_mut()), &mut run);
        assert_eq!(run.documents.len(), 2, "新建必须追加一个标签");
        assert_eq!(
            run.documents.active().unwrap().file_name(),
            "无标题",
            "标签名必须是「无标题」"
        );
        assert!(run.title_base.contains("无标题"), "标题模板必须是无标题");
        with_cell(|c| {
            assert_eq!(
                c.state.as_ref().unwrap().status_parts.file_name,
                "无标题"
            );
        });
        drop(gate);
    }

    #[test]
    fn drag_autoscroll_triggers_near_edges() {
        // **D08**：正文顶/底 8 px 带内触发滚动，中间不触发。
        assert_eq!(drag_autoscroll_lines(84, 84, 572, 8), -1);
        assert_eq!(drag_autoscroll_lines(300, 84, 572, 8), 0);
        assert_eq!(drag_autoscroll_lines(570, 84, 572, 8), 1);
        assert_eq!(drag_autoscroll_lines(999, 84, 572, 8), 1);
    }

    #[test]
    fn shift_click_extends_selection() {
        // **D08**：Shift+单击保留原 anchor，把 head 放到点击处。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "shift-click",
            ".txt",
            b"abcdef\n",
        );
        let mut run = run_with_one_document(&file);
        if let Some(ed) = run
            .documents
            .active_mut()
            .and_then(|b| b.editing.as_mut())
        {
            ed.editor.caret = crate::caret::Caret::at(2);
        }
        let (char_w, row_h, gutter_w) = metrics(HWND(std::ptr::null_mut()));
        let x = gutter_w
            + view::scaled_text_left_pad(1.0)
            + char_w * 4
            + 2;
        let y = chrome_top() + view::scaled_text_top_pad(1.0) + row_h / 2;
        apply_click(
            HWND(std::ptr::null_mut()),
            &mut run,
            x,
            y,
            1,
            false,
            false,
            false,
            true,
        );
        let selection = run
            .documents
            .active()
            .and_then(|b| b.editing.as_ref())
            .and_then(|e| e.editor.caret.selection());
        let Some((anchor, head)) = selection else {
            panic!("Shift+单击后必须有选区");
        };
        assert_eq!(anchor, 2, "anchor 必须留在原光标");
        assert!(head > 2, "head 必须扩到点击处：{head}");
        drop(gate);
    }

    #[test]
    fn current_line_range_covers_the_whole_line() {
        // **D11**：无选区 Ctrl+C/X 的整行范围：含行尾，最后一行到文件尾。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "line-range",
            ".txt",
            b"aa\nbb\ncc",
        );
        let mut run = run_with_one_document(&file);
        let doc = run.documents.active_mut().unwrap().doc_mut().unwrap();
        assert_eq!(current_line_range(doc, 0), Some((0, 3)));
        assert_eq!(current_line_range(doc, 3), Some((3, 6)));
        assert_eq!(current_line_range(doc, 6), Some((6, 8)));
        drop(gate);
    }

    #[test]
    fn ctrl_f_prefills_selection_and_f3_reopens_last_query() {
        // **D09**：Ctrl+F 有选区时预填选区；关闭后 F3 重开上一次查询。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "search-prefill",
            ".txt",
            b"alpha beta\n",
        );
        let mut run = run_with_one_document(&file);
        if let Some(ed) = run
            .documents
            .active_mut()
            .and_then(|b| b.editing.as_mut())
        {
            ed.editor.caret = crate::caret::Caret {
                anchor: 0,
                head: 5,
                goal: None,
            };
        }
        let hwnd = HWND(std::ptr::null_mut());
        open_search(hwnd, &mut run, false);
        assert_eq!(
            run.search.as_ref().unwrap().panel.find_bytes(),
            b"alpha",
            "Ctrl+F 必须预填选中的词"
        );
        close_search(hwnd, &mut run);
        assert_eq!(
            run.last_search.as_ref().unwrap().find_bytes(),
            b"alpha",
            "关闭时留下上一次查询"
        );
        run_op(hwnd, &mut run, ScrollOp::RepeatSearch);
        assert!(run.search.is_some(), "F3 必须重开搜索条");
        assert_eq!(
            run.search.as_ref().unwrap().panel.find_bytes(),
            b"alpha",
            "F3 重用上一次查询"
        );
        drop(gate);
    }

    #[test]
    fn only_selection_fallback_respects_clamps() {
        // **C07**：全文结果还没到时，第 2 层兜底也必须只搜选区。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "search-only-selection",
            ".txt",
            b"foo foo\n",
        );
        let mut run = run_with_one_document(&file);
        let mut st = SearchState::new(
            false,
            crate::search_panel::range::Snapshot {
                selection: Some((0, 4)),
                doc_len: 8,
            },
        );
        for ch in "foo".chars() {
            st.panel.push(ch);
        }
        st.panel.toggle_only_selection();
        run.search = Some(st);
        // 光标在第二处（选区外）。兜底若没夹范围会跳到 7。
        if let Some(ed) = run
            .documents
            .active_mut()
            .and_then(|b| b.editing.as_mut())
        {
            ed.editor.caret = crate::caret::Caret::at(5);
        }
        goto_hit(HWND(std::ptr::null_mut()), &mut run, true);
        let selection = run
            .documents
            .active()
            .and_then(|b| b.editing.as_ref())
            .and_then(|e| e.editor.caret.selection());
        if let Some((a, b)) = selection {
            assert!(b <= 4, "仅选区兜底不能选中第二处：{a}..{b}");
        }
        drop(gate);
    }

    #[test]
    fn replace_current_advances_and_keeps_its_status() {
        // **C04**：替换当前后跳到下一处；「已替换」提示不能被搜索刷新冲掉。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "replace-next",
            ".txt",
            b"foo\nfoo\n",
        );
        let mut run = run_with_one_document(&file);
        let mut st = SearchState::new(
            true,
            crate::search_panel::range::Snapshot {
                selection: None,
                doc_len: 0,
            },
        );
        for ch in "foo".chars() {
            st.panel.push(ch);
        }
        assert!(st.panel.tab(), "切到替换字段");
        for ch in "bar".chars() {
            st.panel.push(ch);
        }
        st.hits = vec![
            projectdocs_core::Hit { offset: 0, len: 3 },
            projectdocs_core::Hit { offset: 4, len: 3 },
        ];
        st.hit_count = 2;
        st.complete = true;
        st.current = Some(0);
        run.search = Some(st);
        replace_current(HWND(std::ptr::null_mut()), &mut run);
        let text = {
            let doc = run.documents.active_mut().unwrap().doc_mut().unwrap();
            let len = doc.committed_len() as u32;
            String::from_utf8(doc.read_range(0, len).unwrap()).unwrap()
        };
        assert_eq!(text, "bar\nfoo\n", "只替换第一处");
        let status = with_cell(|c| c.state.as_ref().and_then(|s| s.save_status.clone()));
        assert!(
            status.as_deref().is_some_and(|s| s.contains("已替换")),
            "替换提示不能被搜索刷新冲掉：{status:?}"
        );
        let st = run.search.as_ref().unwrap();
        assert_eq!(st.current, Some(0), "当前项应指向下一处（移位后 index 0）");
        assert_eq!(st.hits.len(), 1);

        replace_current(HWND(std::ptr::null_mut()), &mut run);
        let text = {
            let doc = run.documents.active_mut().unwrap().doc_mut().unwrap();
            let len = doc.committed_len() as u32;
            String::from_utf8(doc.read_range(0, len).unwrap()).unwrap()
        };
        assert_eq!(text, "bar\nbar\n", "第二次替换下一处");
        drop(gate);
    }

    #[test]
    fn escape_cancel_keeps_partial_hits() {
        // **C03**：Esc 取消正在跑的搜索时，已找到的命中必须留下。
        let gate = with_cell_test();
        let mut content = Vec::with_capacity(8 * 1024 * 1024);
        while content.len() < 8 * 1024 * 1024 {
            content.extend_from_slice(b"MARK");
            content.extend(std::iter::repeat(b'.').take(8191));
        }
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "search-cancel",
            ".txt",
            &content,
        );
        let mut run = run_with_one_document(&file);
        let mut st = SearchState::new(
            false,
            crate::search_panel::range::Snapshot {
                selection: None,
                doc_len: 0,
            },
        );
        for ch in "MARK".chars() {
            st.panel.push(ch);
        }
        let pattern = st.panel.pattern().expect("MARK 是合法模式");
        let source = projectdocs_core::SearchSource::capture(
            run.documents.active_mut().unwrap().doc_mut().unwrap(),
        );
        st.job = Some(projectdocs_core::SearchJob::spawn_with_max_hits(
        source,
        pattern,
        crate::search_panel::max_hits(),
    ));
        run.search = Some(st);
        for _ in 0..500 {
            if run
                .search
                .as_ref()
                .and_then(|s| s.job.as_ref())
                .is_some_and(|j| j.hit_count() >= 4)
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(cancel_search(HWND(std::ptr::null_mut()), &mut run));
        let st = run.search.as_ref().unwrap();
        assert!(!st.hits.is_empty(), "取消后已找到的命中不能丢");
        assert!(!st.complete, "取消不是完整扫完");
        drop(gate);
    }

    #[test]
    fn status_shows_visible_hit_count() {
        // **C08**：状态栏要出现「本屏 N 处」，而不是只显示全文命中数。
        let mut st = SearchState::new(
            false,
            crate::search_panel::range::Snapshot {
                selection: None,
                doc_len: 0,
            },
        );
        st.complete = true;
        st.hit_count = 5;
        st.visible_hits = 2;
        st.panel.push('x');
        let text = search_status_text(&st);
        assert!(text.contains("共 5 处"), "{text}");
        assert!(text.contains("本屏 2 处"), "{text}");
    }

    #[test]
    fn truncated_status_uses_hit_count_not_vec_len() {
        // **C05**：命中被截断时 hits 只有 MAX_HITS 条；状态栏要显示真实总数。
        let mut st = SearchState::new(
            false,
            crate::search_panel::range::Snapshot {
                selection: None,
                doc_len: 0,
            },
        );
        st.hits = vec![projectdocs_core::Hit { offset: 0, len: 1 }];
        st.complete = true;
        st.hit_count = 2_000_000;
        let (n, pct, complete) = st.progress().expect("已完成");
        assert_eq!(n, 2_000_000, "必须用 hit_count，不是 hits.len()");
        assert_eq!(pct, 100);
        assert!(complete);
    }

    #[test]
    fn fractional_wheel_delta_accumulates() {
        // **C10**：三次 40 只滚一格（不是三格）；反向同理。
        let mut acc = 0;
        assert_eq!(wheel_steps(40, &mut acc), 0);
        assert_eq!(wheel_steps(40, &mut acc), 0);
        assert_eq!(wheel_steps(40, &mut acc), 1);
        assert_eq!(acc, 0);
        let mut acc = 0;
        assert_eq!(wheel_steps(80, &mut acc), 0);
        assert_eq!(wheel_steps(80, &mut acc), 1);
        assert_eq!(acc, 40, "余数必须留到下一次");
        let mut acc = 0;
        assert_eq!(wheel_steps(-40, &mut acc), 0);
        assert_eq!(wheel_steps(-40, &mut acc), 0);
        assert_eq!(wheel_steps(-40, &mut acc), -1);
    }

    #[test]
    fn status_bar_click_is_swallowed() {
        // **B08**：状态栏不是正文的最后几行。
        assert!(status_bar_at(600, 28, 590), "状态栏里的点");
        assert!(!status_bar_at(600, 28, 500), "正文里的点不能算状态栏");
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "statusbar-click",
            ".txt",
            b"aa\nbb\n",
        );
        let run = run_with_one_document(&file);
        // 无效 HWND 的客户区不可靠；纯几何两条断言已覆盖状态栏边界。
        drop(run);
        drop(gate);
    }

    #[test]
    fn project_search_without_selection_is_idle() {
        // **B07**：没有选区时不是「正在搜索…」，而是一个明确的空态。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "results-idle",
            ".txt",
            b"TODO\n",
        );
        let mut run = run_with_one_document(&file);
        assert!(selected_text_one_line(&mut run).is_none(), "默认没有选区");
        open_results(HWND(std::ptr::null_mut()), &mut run);
        let state = run.results.as_ref().expect("列表开着");
        assert!(state.job.is_none(), "空查询不应起后台扫描");
        let list = state.list.lock().unwrap();
        assert_eq!(list.state(), crate::results::State::Idle);
        assert_eq!(list.state().placeholder(), Some("先选中要搜索的文本"));
        drop(list);
        drop(gate);
    }

    #[test]
    fn typing_while_results_are_idle_does_not_edit_the_document() {
        // **B07**：空态列表没有输入框；字符要被吞掉，不能进正文。
        assert_eq!(
            char_route(false, false, false, false, false, false, true, false),
            CharRoute::Swallow
        );
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "results-idle-typing",
            ".txt",
            b"TODO\n",
        );
        let mut run = run_with_one_document(&file);
        open_results(HWND(std::ptr::null_mut()), &mut run);
        use windows::Win32::UI::Input::KeyboardAndMouse as K;
        assert_eq!(
            key_ops(K::VK_X.0, false, false, false, false),
            Vec::<ScrollOp>::new(),
            "空态列表吞掉字母键"
        );
        drop(run);
        drop(gate);
    }

    #[test]
    fn quick_open_owns_enter_above_results() {
        // **B03**：快速打开画在结果列表上面；Enter 必须先归它，不能打开一条仓库结果。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "focus-quick",
            ".txt",
            b"aa\n",
        );
        let _run = run_with_one_document(&file);
        with_cell(|c| {
            let s = c.state.as_mut().unwrap();
            s.quick = Some(view::QuickPanel {
                layout: crate::quickopen::QuickLayout::default(),
                prompt: vec![],
                rows: vec![],
                selected: None,
                is_dir: vec![],
                is_recent: false,
            });
            s.results = Some(view::ResultsPanel {
                layout: crate::results::Layout::default(),
                title: vec![],
                rows: vec![],
                hits: vec![],
                selected: None,
                footer: None,
                state: crate::results::State::Empty,
            });
        });
        use windows::Win32::UI::Input::KeyboardAndMouse as K;
        assert_eq!(
            key_ops(K::VK_RETURN.0, false, false, false, false),
            vec![ScrollOp::Quick(crate::quickopen::Action::Confirm)],
            "快速打开必须赢过结果列表的 Enter"
        );
        assert_eq!(
            key_ops(K::VK_ESCAPE.0, false, false, false, false),
            vec![ScrollOp::Quick(crate::quickopen::Action::Escape)],
            "Esc 也必须先关快速打开"
        );
        drop(gate);
    }

    #[test]
    fn results_without_a_selected_row_leave_enter_to_the_document() {
        // **B03**：结果列表开着但没有选中行时，Enter 必须还是正文换行；不能
        // 静默调用 ResultsConfirm。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "focus-results",
            ".txt",
            b"aa\n",
        );
        let _run = run_with_one_document(&file);
        with_cell(|c| {
            let s = c.state.as_mut().unwrap();
            s.results = Some(view::ResultsPanel {
                layout: crate::results::Layout::default(),
                title: vec![],
                rows: vec![],
                hits: vec![],
                selected: None,
                footer: None,
                state: crate::results::State::Empty,
            });
        });
        use windows::Win32::UI::Input::KeyboardAndMouse as K;
        assert_eq!(
            key_ops(K::VK_RETURN.0, false, false, false, false),
            vec![ScrollOp::Edit(EditKey::Enter)],
            "没有选中结果时 Enter 归正文"
        );
        drop(gate);
    }

    #[test]
    fn panel_rows_subtracts_chrome_and_own_header_footer() {
        // **B02**：600 高、状态栏 28、modern chrome 84、顶栏 20、页脚 20、行高 20：
        // (600−28−84−20−20)/20 = 22 行；classic 不扣 chrome，是 26 行。
        assert_eq!(panel_rows(600, 28, 84, 20, 20, 20), 22);
        assert_eq!(panel_rows(600, 28, 0, 20, 20, 20), 26);
        assert_eq!(panel_rows(40, 28, 84, 20, 20, 20), 0, "极小窗口夹到 0，不 panic");
    }

    #[test]
    fn modern_body_click_lands_on_the_clicked_line() {
        // **B01**：modern 正文从 `chrome.body.top` 起画；点击必须减同一个值。
        // 只减标题行（54 px 差值）会让点在第二行落到第四行。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "modern-click",
            ".txt",
            b"aa\nbb\ncc\n",
        );
        let mut run = run_with_one_document(&file);
        let hwnd = HWND(std::ptr::null_mut());
        let (char_w, row_h, gutter_w) = metrics(hwnd);
        let status_h = view::scaled_status_bar_height(1.0);
        let rects = crate::chrome::layout(
            800,
            600,
            1.0,
            crate::chrome::ChromeRows::ALL,
            false,
            status_h,
        );
        run.chrome = crate::chrome_mode::ChromeMode::Modern;
        with_cell(|c| {
            let s = c.state.as_mut().unwrap();
            s.chrome_mode = crate::chrome_mode::ChromeMode::Modern;
            s.chrome = rects;
        });
        let y = rects.body.top + view::scaled_text_top_pad(1.0) + row_h + 2;
        let x = gutter_w + view::scaled_text_left_pad(1.0) + char_w + 2;
        apply_click(hwnd, &mut run, x, y, 1, false, false, false, false);
        let offset = run
            .documents
            .active()
            .and_then(|b| b.editing.as_ref())
            .map(|e| e.editor.offset())
            .unwrap();
        let line = run
            .documents
            .active_mut()
            .and_then(|b| b.doc_mut())
            .and_then(|doc| doc.line_of_offset(offset));
        assert_eq!(line, Some(1), "点第二行必须落在第二行（offset={offset}）");
        drop(gate);
    }

    #[test]
    fn close_prompt_owns_escape_over_overlays() {
        // **A06**：结果列表 / 预览都排在关窗对话框之前过；面板开着时 Esc 必须只取消面板。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "close-modal-key",
            ".txt",
            b"aa\nbb\n",
        );
        let mut run = run_with_one_document(&file);
        with_cell(|c| {
            let s = c.state.as_mut().unwrap();
            s.close_dialog = Some(crate::close::Dialog::new("测试.txt"));
            s.results = Some(view::ResultsPanel {
                layout: crate::results::Layout::default(),
                title: vec![],
                rows: vec![],
                hits: vec![],
                selected: None,
                footer: None,
                state: crate::results::State::Empty,
            });
            s.preview = Some(view::PreviewPanel {
                panel: None,
                title: vec![],
                header_height: 0,
                rows: vec![],
                first_row: 0,
                scroll: 0,
                total_rows: None,
                empty_reason: None,
            });
        });
        use windows::Win32::UI::Input::KeyboardAndMouse as K;
        assert_eq!(
            key_ops(K::VK_ESCAPE.0, false, false, false, false),
            vec![ScrollOp::CancelClose],
            "关窗对话框必须抢在预览/结果之前收 Esc"
        );
        // **P6 重做**：`Enter` 现在是「按下当前焦点那个按钮」（焦点默认在「保存」）——
        // 关键是它**不能**穿透到结果列表去「打开选中的那一处」。
        assert_eq!(
            key_ops(K::VK_RETURN.0, false, false, false, false),
            vec![ScrollOp::DialogConfirm],
            "对话框里的 Enter 只能按下它自己的按钮，不能打开结果"
        );
        drop(gate);
    }

    #[test]
    fn char_route_swallows_everything_under_the_close_prompt() {
        // **A06**：字符通道与按键通道同一张表；面板/菜单开着时一律 Swallow。
        // 参数顺序：(菜单, 关窗对话框, 设置页, 输入条, 搜索条, 快速打开, 结果空态, 命令面板)。
        assert_eq!(
            char_route(true, false, false, false, false, false, false, false),
            CharRoute::Swallow
        );
        assert_eq!(
            char_route(false, true, false, false, false, false, false, false),
            CharRoute::Swallow
        );
        assert_eq!(
            char_route(false, true, true, true, true, false, false, false),
            CharRoute::Swallow,
            "关窗对话框压过设置页与其他浮层"
        );
        // **P1**：设置页压过其余浮层（它盖住整个正文区）。
        assert_eq!(
            char_route(false, false, true, true, true, true, false, false),
            CharRoute::Settings
        );
        assert_eq!(
            char_route(false, false, true, true, true, true, true, true),
            CharRoute::Settings
        );
        assert_eq!(
            char_route(false, false, false, true, true, true, false, false),
            CharRoute::Prompt
        );
        assert_eq!(
            char_route(false, false, false, false, true, true, false, false),
            CharRoute::Search
        );
        assert_eq!(
            char_route(false, false, false, false, false, true, false, false),
            CharRoute::Quick
        );
        assert_eq!(
            char_route(false, false, false, false, false, false, true, false),
            CharRoute::Swallow
        );
        assert_eq!(
            char_route(false, false, false, false, false, false, false, false),
            CharRoute::Type
        );
    }

    #[test]
    fn close_prompt_blocks_body_mouse() {
        // **A06**：面板开着时点正文不能移动光标（否则用户点 B 的选区再回答）。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "close-modal-mouse",
            ".txt",
            b"aa\nbb\ncc\ndd\n",
        );
        let mut run = run_with_one_document(&file);
        make_dirty(&mut run, 0);
        let hwnd = HWND(std::ptr::null_mut());
        request_close(hwnd, &mut run);
        assert!(run.asking_close);
        let before = run
            .documents
            .active()
            .and_then(|b| b.editing.as_ref())
            .map(|e| e.editor.offset())
            .unwrap();
        apply_click(hwnd, &mut run, 40, 200, 1, false, false, false, false);
        let after = run
            .documents
            .active()
            .and_then(|b| b.editing.as_ref())
            .map(|e| e.editor.offset())
            .unwrap();
        assert_eq!(before, after, "面板开着时点正文不能移动光标");
        assert!(run.asking_close);
        drop(gate);
    }

    #[test]
    fn closing_a_dirty_tab_goes_through_the_existing_unsaved_confirmation() {
        // **脏标签必须走已有的未保存确认路径**（`crate::close` 的 `CloseChoice`），
        // 不另开一套。判据三条：
        //
        // ① `crate::close::decide` 的结论是 `Ask`（这条用纯函数直接断言，
        //    证明我们喂给它的上下文是对的）；
        // ② `asking_close` 被置起来（面板真的开着了）；
        // ③ `closing_tab` 记住了「关的是哪一个」—— 用户按 `S` / `N` 之后由它
        //    决定「关标签还是关窗口」；
        // ④ 标签**没有**被关掉（面板开着时它还应该在）。
        //
        // 然后模拟用户按 `N`（不保存退出这一支）—— 走 `apply_close_choice`，
        // 断言标签真的关了、而且**没有**退出窗口（`quit_after_save` 仍为假）。
        let gate = with_cell_test();
        let files = run_with_documents(&[
            ("dirty-a", b"aa\nbb\n"),
            ("dirty-b", b"cc\n"),
        ]);
        let mut run = run_with_one_document(&files[0]);
        push_file(&mut run, &files[1]);
        // 回到第 0 个并把它弄脏。
        run.documents.switch_to(0);
        {
            let doc = run.documents.active_mut().unwrap().doc_mut().unwrap();
            doc.insert(0, b"Z").unwrap();
            doc.end_edit();
        }
        assert!(run.documents.active().unwrap().is_dirty());
        refresh_tabs(&mut run);

        // ① 决策函数（纯逻辑）对这个上下文给的是 `Ask`。
        let ctx = crate::close::CloseContext {
            dirty: true,
            saving: false,
            asking: false,
            has_doc: true,
            force_quit: false,
        };
        assert_eq!(crate::close::decide(&ctx), crate::close::Action::Ask);

        let hwnd = HWND(std::ptr::null_mut());
        assert!(
            !request_close_tab(hwnd, &mut run),
            "脏标签不会直接关 —— 这一轮只把问题摆出来"
        );
        assert!(run.asking_close, "面板必须真的开着");
        assert_eq!(
            run.closing_tab,
            Some(0),
            "面板要记住关的是第 0 个（不是「关窗口」）"
        );
        assert_eq!(run.documents.len(), 2, "用户还没回答，标签不许少");
        // 面板开着时标签栏让位（`paint` 读不到 `bar` ⇒ 不画）。
        with_cell(|c| {
            let s = c.state.as_ref().unwrap();
            // `refresh_tabs` 存的是内容，几何在 `paint` 里算 —— 所以这里断言
            // 「内容还在」，而「让位」由 `tabbar` 的层级单测与 `paint` 的
            // `TopChannel::winner` 覆盖。
            assert!(s.close_dialog.is_some(), "关窗对话框的镜像也必须开着");
        });

        // ④ 用户按 `N`（不保存）—— 走**已有**的 `apply_close_choice`。
        apply_close_choice(hwnd, &mut run, crate::close::CloseChoice::DiscardAndQuit);
        assert!(!run.asking_close, "回答之后面板要关掉");
        assert_eq!(run.closing_tab, None, "标记必须与这一次回答一起被取走");
        assert_eq!(run.documents.len(), 1, "标签真的关了");
        assert!(
            !run.quit_after_save,
            "关标签**不是**关窗口 —— 这条路径绝不能把窗口送走"
        );

        drop(gate);
    }

    #[test]
    fn cancelling_the_close_panel_keeps_the_tab_and_clears_the_marker() {
        // 用户按 `Esc`：标签还在，`closing_tab` 被清掉。
        //
        // # 为什么这条必须单独测
        //
        // 一个没被消费的 `closing_tab` 会让**下一次**「关窗口」的面板在用户按
        // `S` 之后去关一个标签 —— 而那个标签可能正是用户想保存的那个。
        // `apply_close_choice` 用 `take()` 保证了一次一配，这条测试钉住它。
        let gate = with_cell_test();
        let files = run_with_documents(&[
            ("cancel-a", b"aa\n"),
            ("cancel-b", b"bb\n"),
        ]);
        let mut run = run_with_one_document(&files[0]);
        push_file(&mut run, &files[1]);
        run.documents.switch_to(0);
        {
            let doc = run.documents.active_mut().unwrap().doc_mut().unwrap();
            doc.insert(0, b"Q").unwrap();
            doc.end_edit();
        }
        let hwnd = HWND(std::ptr::null_mut());
        assert!(!request_close_tab(hwnd, &mut run));
        assert_eq!(run.closing_tab, Some(0));

        apply_close_choice(hwnd, &mut run, crate::close::CloseChoice::Cancel);
        assert_eq!(run.documents.len(), 2, "取消之后标签一个都不能少");
        assert_eq!(run.closing_tab, None, "取消也要消费掉标记");
        assert!(!run.asking_close);

        drop(gate);
    }

    #[test]
    fn the_top_channel_chain_and_the_promotion_table_agree() {
        // **层级优先级**：`paint` 那条 `.or_else()` 链与 `tabbar::TopChannel::ORDER`
        // 必须是同一个顺序。
        //
        // # 为什么这条断言值得写
        //
        // 两处表达同一件事（「谁占着正文区顶部那一条」）：
        // ① `paint` 用 `.or_else()` 取文字；
        // ② `refresh_tabs` 用 `TopChannel::winner` 决定标签栏让不让位。
        //
        // 若 ① 是「输入条 > 搜索条」而 ② 是「搜索条 > 输入条」，屏幕上就会出现
        // **输入条的字 + 标签栏都没画**，或者**搜索条的字 + 标签栏也没让位**。
        // 这条测试把两者的输入喂成一样、断言结论一致。
        //
        // # 它测的是「同一份输入下两处给出的赢家相同」
        //
        // 链本身在 `paint` 里（那段代码无法脱离 GDI 调用），所以这里把它**抄**成
        // 一个等价的纯函数 —— 而抄的那一份必须与 `paint` 里的字面一致。若有人
        // 改了 `paint` 的链而忘了改这里，`the_backup_notice_beats_the_prompt_...`
        // 那一组仍然会红（它断言的是 `ORDER`），而这条会在「两处给出不同赢家」时红。
        //
        // **P6 重做**：关窗对话框从这张表里消失了（它画在正文区正中），
        // 所以这里的自变量从四个变成三个。
        fn chain_winner(
            backup: bool,
            prompt: bool,
            search: bool,
        ) -> Option<crate::tabbar::TopChannel> {
            // 与 `paint` 里那句 `.or_else()` 链**逐项对应**（备份提示 > 输入条 > 搜索条）。
            if backup {
                Some(crate::tabbar::TopChannel::BackupNotice)
            } else if prompt {
                Some(crate::tabbar::TopChannel::Prompt)
            } else if search {
                Some(crate::tabbar::TopChannel::Search)
            } else {
                None
            }
        }
        // 8 种组合全对拍。
        for bits in 0u8..8 {
            let (bk, pr, se) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0);
            assert_eq!(
                chain_winner(bk, pr, se),
                crate::tabbar::TopChannel::winner(bk, pr, se),
                "组合 {bits:03b}（备份={bk} 输入条={pr} 搜索={se}）两处结论不一致"
            );
        }
        // 而且：**任何一个**占着通道时，标签栏都必须让位。
        for bits in 1u8..8 {
            let (bk, pr, se) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0);
            let winner = crate::tabbar::TopChannel::winner(bk, pr, se);
            assert!(
                !crate::tabbar::tabbar_visible(winner),
                "组合 {bits:03b} 有占据者时标签栏必须让位"
            );
        }
        // 空着时标签栏是常态。
        assert!(crate::tabbar::tabbar_visible(
            crate::tabbar::TopChannel::winner(false, false, false)
        ));
    }

    #[test]
    fn the_tab_bar_only_appears_with_two_or_more_documents() {
        // 「一个标签的标签栏没有意义」这条产品决定的接线证据。
        //
        // 判据：`refresh_tabs` 在单文档时存 `None`、多文档时存 `Some`，
        // 且 `titles` 的顺序与 `Documents::buffers` 一致（标签的顺序 = 打开顺序）。
        let gate = with_cell_test();
        let files = run_with_documents(&[
            ("vis-a", b"a\n"),
            ("vis-b", b"b\n"),
            ("vis-c", b"c\n"),
        ]);
        let mut run = run_with_one_document(&files[0]);
        refresh_tabs(&mut run);
        with_cell(|c| assert!(c.state.as_ref().unwrap().tabs.is_none(), "单文档不画"));

        push_file(&mut run, &files[1]);
        push_file(&mut run, &files[2]);
        refresh_tabs(&mut run);
        with_cell(|c| {
            let strip = c.state.as_ref().unwrap().tabs.as_ref().expect("三个文档要画");
            assert_eq!(strip.titles.len(), 3, "三个标签");
            // 顺序 = 打开顺序：a / b / c（文件名带进程内序号，所以看前缀）。
            for (i, want) in ["vis-a-", "vis-b-", "vis-c-"].iter().enumerate() {
                let text = String::from_utf16(&strip.titles[i]).unwrap();
                assert!(
                    text.starts_with(want),
                    "第 {i} 个标签应当是 {want}…，实际 {text}"
                );
            }
            assert_eq!(strip.active, Some(2), "最后打开的那个是活动的");
        });

        drop(gate);
    }

    #[test]
    fn a_dirty_tab_gets_the_dirty_flag_in_the_strip() {
        // 脏标记：`TabStrip::dirty` 与 `Buffer::is_dirty` 逐项对应 ——
        // 这是「标签上的 ● 与标题栏的 * 同源」的可执行形式。
        let gate = with_cell_test();
        let files = run_with_documents(&[
            ("dflag-a", b"a\n"),
            ("dflag-b", b"b\n"),
        ]);
        let mut run = run_with_one_document(&files[0]);
        push_file(&mut run, &files[1]);
        run.documents.switch_to(0);
        refresh_tabs(&mut run);
        with_cell(|c| {
            let strip = c.state.as_ref().unwrap().tabs.as_ref().unwrap();
            assert_eq!(strip.dirty, vec![false, false], "刚打开时都干净");
        });
        // 弄脏第 1 个。
        run.documents.switch_to(1);
        {
            let doc = run.documents.active_mut().unwrap().doc_mut().unwrap();
            doc.insert(0, b"W").unwrap();
            doc.end_edit();
        }
        refresh_tabs(&mut run);
        with_cell(|c| {
            let strip = c.state.as_ref().unwrap().tabs.as_ref().unwrap();
            assert_eq!(
                strip.dirty,
                vec![false, true],
                "只有被编辑的那个带脏标记"
            );
        });

        drop(gate);
    }

    #[test]
    fn open_into_window_appends_a_tab_and_switches_to_it() {
        // **多文件打开**（`editor a.txt b.txt`）的接线：`open_into_window` 追加
        // 一个缓冲、`active` 停在新那个、标签栏多一个。
        //
        // # 同一个路径打开两次
        //
        // 第一次追加 → 容器多一个；第二次传同一个路径 → **切过去**而不是再开一个
        // （否则两个 `Document` 映射同一个文件，谁保存都覆盖谁）。
        let gate = with_cell_test();
        let files = run_with_documents(&[
            ("oo-a", b"aa\n"),
            ("oo-b", b"bb\n"),
        ]);
        let mut run = run_with_one_document(&files[0]);
        let hwnd = HWND(std::ptr::null_mut());
        assert!(open_into_window(hwnd, &mut run, files[1].str(), false, false, None, false));
        assert_eq!(run.documents.len(), 2, "第二个文件变成了一个标签");
        assert_eq!(run.documents.active_index(), 1, "新开的那个是活动的");
        with_cell(|c| {
            let strip = c.state.as_ref().unwrap().tabs.as_ref().expect("两个文档 ⇒ 有标签栏");
            assert_eq!(strip.titles.len(), 2);
            assert_eq!(strip.active, Some(1));
        });
        // 同一个路径再来一次：**不**多开。
        open_into_window(hwnd, &mut run, files[1].str(), false, false, None, false);
        assert_eq!(run.documents.len(), 2, "同一路径不该开第二个标签");

        drop(gate);
    }

    #[test]
    fn open_into_window_keeps_a_failed_open_as_a_visible_tab() {
        // **打不开的文件也进容器**（I1 允许空缓冲）。理由：`editor a.txt 不存在.txt`
        // 的用户期望看到两个标签，其中一个说明打不开 —— 而不是「第二个被静默忽略」。
        //
        // 这也顺带证明了标签标题带 `（打不开）` 那个后缀（`refresh_tabs` 里的分支）。
        let gate = with_cell_test();
        let files = run_with_documents(&[("fail-a", b"aa\n")]);
        let mut run = run_with_one_document(&files[0]);
        let absent = projectdocs_testutil::TempPath::missing("shell/app", "fail-absent");
        let hwnd = HWND(std::ptr::null_mut());
        assert!(open_into_window(hwnd, &mut run, absent.str(), false, false, None, false));
        assert_eq!(run.documents.len(), 2, "打开失败也要有一个标签");
        assert!(
            run.documents.active().unwrap().error().is_some(),
            "第二个缓冲必须是「打开失败」的状态"
        );
        with_cell(|c| {
            let strip = c.state.as_ref().unwrap().tabs.as_ref().unwrap();
            let second = String::from_utf16(&strip.titles[1]).unwrap();
            assert!(
                second.contains("打不开"),
                "打不开的标签要有可辨认的标记，实际：{second}"
            );
        });

        drop(gate);
    }

    // ── 阶段四 §3：T3 的根因（`Editing` 的起点不该是一次全文件行扫描）──────────
    //
    // 三条测试，各自钉住这件事的一面：
    //
    // | 测试 | 钉什么 | 它怎么才会红 |
    // |---|---|---|
    // | `editing_start_equals_offset_of_line_zero_on_every_shape` | **等价性**：改完之后起点逐字节不变 | 把 `start_of_view_top` 改成 `return 0` 之外任何东西（或让它读 `head`/`caret` 而不是 `top_line`）|
    // | `the_open_path_never_scans_the_file_for_line_numbers` | **性能**：打开路径一次行扫描都没做 | 把 `start_of_view_top` 改回 `doc.offset_of_line(view.top_line())`（无条件）→ 计数器从 0 变成整个文件 |
    // | `start_of_view_top_falls_back_when_the_view_top_is_not_zero` | **通用性**：非 0 时回退查询 | 删掉 `if top == 0` 的 `else` 分支（无条件返回 0）→ 断言红 |
    //
    // 第二条用的是 `crates/core` 里**现成**的计数器
    // （`Document::line_query_reads()`，`line_of_offset` / `offset_of_line` 的
    // 每一次字节读取都会加进去），不是为这条测试新造的全局计数 —— 它是 P3/P4a
    // 就有的诊断读数，`document.rs` 里那几条「不读全文」的断言用的是同一个。

    /// 三种真实形状的文件：空 / 单行无尾换行 / 多行有尾换行 / 多行无尾换行。
    ///
    /// 名字里带 `t3start` 以便与 `.pdc-tmp/shell/app/` 下别的测试文件区分。
    fn t3_start_shapes() -> [(&'static str, &'static [u8]); 4] {
        [
            ("t3start-empty", b""),
            ("t3start-one-line", b"only one line, no trailing newline"),
            ("t3start-multi-lf", b"alpha\nbeta\ngamma\n"),
            ("t3start-multi-no-eol", b"alpha\nbeta\ngamma"),
        ]
    }

    /// **等价型（最重要的一条）**：改完之后 `Editing` 拿到的起点与「用
    /// `offset_of_line(0)` 算出来的值」**逐字节相同**。
    ///
    /// # 它怎么才会红
    ///
    /// 它是**对照**断言：右边（`want`）是修复前那一行代码的**同一个调用**，
    /// 左边是被测的 `start_of_view_top`。所以只要被测函数与「文档实际第 0 行的
    /// 行首偏移」有任何偏差 —— 返回 `doc.len()`、返回光标 `head`、返回
    /// `top_line + 1`、或者在空文档上 panic —— 都会红。
    ///
    /// # 为什么右边保留那个「慢」的调用
    ///
    /// 因为要防的正是「把某个真的需要偏移量的路径改坏」。用一个更快的近似去当
    /// 基准，等于把同一个错误抄两遍。这四个文件都只有几十字节，慢路径在这里
    /// 是微秒级 —— 这一条测试的**代价**与它防的**风险**不成比例地便宜。
    #[test]
    fn editing_start_equals_offset_of_line_zero_on_every_shape() {
        for (name, bytes) in t3_start_shapes() {
            let file = projectdocs_testutil::TempPath::with_ext("shell/app", name, ".txt", bytes);
            let mut trace = StartupTrace::new(std::time::Instant::now());
            // `index_enabled = false`：这条测试问的是**片段树**的答案，
            // 不让侧车/后台索引有任何机会参与（那会让「等价」变成两个变量的比较）。
            let mut opened = open_file_indexed(file.str(), false, 10, false, None, &mut trace);
            assert!(opened.error.is_none(), "{name}: {:?}", opened.error);

            // 左边：生产路径上 `Editor::new` 真正会拿到的那个数。
            let got = start_of_view_top(&mut opened);

            // 右边：修复前那一行的**原样**（`offset_of_line(view.top_line())`，
            // `.unwrap_or(0)` 处理空文档）。
            let want = {
                let doc = opened.doc.as_mut().expect("刚判过");
                doc.offset_of_line(opened.view.top_line()).unwrap_or(0)
            };
            assert_eq!(got, want, "{name}: 起点必须与 offset_of_line(0) 逐字节相同");

            // 再钉一次「这个数确实就是第 0 行的行首」：任何非空文档都是 0。
            // 空文档两边都靠 `.unwrap_or(0)` 得到 0，也一并钉住。
            assert_eq!(got, 0, "{name}: 打开时视口顶行是第 0 行，起点必须是 0");

            // 顺带证明「`Editor::new` 真的就是用这个数」—— 否则上面两条只测了
            // 一个没人用的函数。`Editor::new` 把它交给 `Caret::at`，读回来必须相同。
            let ed = crate::editor::Editor::new(got, b"\n", false);
            assert_eq!(ed.offset(), got, "{name}: Editor::new 的 start 就是光标起点");
        }
    }

    /// **性能型**：打开路径上**一次行扫描都没有**。
    ///
    /// # 它怎么才会红（实测过，见下面的数字）
    ///
    /// 把 `start_of_view_root`… 也就是把 `start_of_view_top` 的 `if top == 0`
    /// 那一支删掉、回到无条件 `doc.offset_of_line(opened.view.top_line())`：
    /// `line_query_reads()` 的增量就从 **0** 变成**整个文件**（1 GiB 上是
    /// 1,073,741,824）。那不是「大约多少」，是「一字节不差地读完了整份文档」。
    ///
    /// # 为什么用计数器而不是时间
    ///
    /// 时间判据（「这一步 < 1 ms」）在慢机器上会假红、在快机器上会假绿，而且
    /// CI 上跑一次 1 GiB 的启动要 1 秒以上 —— 一条单元测试不该付那个代价。
    /// 计数器是**因果**的：`offset_of_line` 的慢，来源就是它读的字节数；
    /// 读 0 字节 ⇒ 不可能有那 1 秒。这个计数器是 `crates/core` 早就有的
    /// （`line_query_reads`，P3/P4a 的「不读全文」断言用的同一个），
    /// 所以这条测试**没有**为它引入任何新状态。
    ///
    /// # 为什么用 4 MiB 而不是 1 GiB
    ///
    /// 缺陷的形状与文件大小无关：`offset_of_line` 在行数未知时读的就是整份文档。
    /// 4 MiB 足够让「读全文」与「读 0 字节」区分得开（4,194,304 vs 0），
    /// 而它建文件 + 打开的代价是毫秒级 —— 跑一次 `cargo test` 不该被一条
    /// 回归测试拖几秒。1 GiB 的那次测量属于 `-Verify`（真启动一次窗口）。
    #[test]
    fn the_open_path_never_scans_the_file_for_line_numbers() {
        let big = vec![b'a'; 4 * 1024 * 1024];
        let file = projectdocs_testutil::TempPath::with_ext("shell/app", "t3start-scan", ".bin", &big);
        let mut trace = StartupTrace::new(std::time::Instant::now());
        let mut opened = open_file_indexed(file.str(), false, 10, false, None, &mut trace);
        assert!(opened.error.is_none(), "{:?}", opened.error);

        // 前置条件：打开**不**数行（SPEC §6.1「打开不读内容」）。这条若红了，
        // 说明有人把全文扫描挪到了打开路径上 —— 那是另一个缺陷，不是这条测试的。
        assert!(
            !opened.doc.as_ref().unwrap().tree_lines_known(),
            "打开后片段树的行数必须是未知的（否则这条测试测不到慢路）"
        );
        let before = opened.doc.as_ref().unwrap().line_query_reads();
        let start = start_of_view_top(&mut opened);
        let reads = opened.doc.as_ref().unwrap().line_query_reads() - before;

        assert_eq!(start, 0, "视口顶行是第 0 行");
        // # 为什么判据是「远小于文件」而**不是**「恰好 0」
        //
        // 这条测试要证明的是「没有全文件级的行扫描」，不是「一次 `line_of_bytes`
        // 都没发生」。两者在今天等价（实测增量就是 0），但前者是**缺陷的形状**，
        // 后者绑死了一个实现细节。实测过的两种红：
        //
        // | 代码 | 增量 | 判定 |
        // |---|---|---|
        // | 修复后 | **0** | 绿 |
        // | 改回 `offset_of_line(top_line)` | **4,194,304**（= 文件字节数） | 红 |
        //
        // 两个数差四个数量级，没有中间地带 —— 所以「< 文件大小」这个判据既不会
        // 漏掉真缺陷，也不会因为将来某次打开路径多读了几个诊断字节而假红。
        // 这正是本项目「判据要盯住缺陷的形状、不要盯住一个魔数」那条纪律
        // （同族：`line_query_reads_at_most_one_piece_per_call` 用的是同一个
        // 「量级」而不是「精确值」的写法）。
        assert!(
            reads < big.len() as u64,
            "打开路径上算 `Editing` 的起点不该读整个文件 —— 实测读了 {reads} B（文件 {} B）。\
             读全文就说明又回到了 `offset_of_line(top_line)` 那条路（1 GiB ≈ 1 秒）",
            big.len()
        );
    }

    /// **通用性**：视口顶行不为 0 时，起点必须回退到真的查询。
    ///
    /// # 它怎么才会红
    ///
    /// 把 `start_of_view_top` 改成无条件 `return 0` → 这里期望的
    /// `offset_of_line(2)` 变成 0，断言红。那条「无条件 0」的写法今天在生产路径上
    /// 恰好也给出正确答案，所以**没有这条测试的话，那个过度收紧的改法会悄悄通过**
    /// —— 而它在「恢复上次滚动位置再打开」这类将来的路径上就是错的。
    ///
    /// # 它同时钉住回退分支真的能用
    ///
    /// `TextView::load_window` 是生产代码（`rebuild_viewport` 用的就是它），
    /// 用它把 `top_line` 搬到 2 不需要任何只活在测试里的接口。然后把片段行数
    /// **显式数出来**（`total_lines()`）—— 与 §2 说的「保留查询就要让它走快路」
    /// 同一条口径：数过之后 `offset_of_line` 不再扫全文。
    #[test]
    fn start_of_view_top_falls_back_when_the_view_top_is_not_zero() {
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "t3start-scrolled",
            ".txt",
            b"line0\nline1\nline2\nline3\n",
        );
        let mut trace = StartupTrace::new(std::time::Instant::now());
        let mut opened = open_file_indexed(file.str(), false, 10, false, None, &mut trace);
        assert!(opened.error.is_none(), "{:?}", opened.error);
        assert_eq!(opened.view.top_line(), 0, "打开时是第 0 行");

        // 把视口搬到第 2 行（`line2` 从偏移 12 开始）。
        {
            // `TextView::load_window` 是**生产**接口：`rebuild_viewport`（`refollow`
            // 与「切标签之后重排一屏」都走它）用的就是这一个。参数顺序是
            // 「偏移、行号」—— 弄反过一次，那条注释还在 `stamp_state` 旁边。
            let doc = opened.doc.as_mut().unwrap();
            opened
                .view
                .load_window(doc, 12, 2, 10, LAYOUT_MAX_COLUMNS, 0)
                .expect("4 行文档的第 2 行偏移 12 一定读得出来");
        }
        assert_eq!(opened.view.top_line(), 2, "视口顶行现在是第 2 行");

        // §2 那一半：让「片段行数已知」，于是回退分支不会退化成全文扫描。
        //
        // 这里断言的是**顺序**，不是某个魔数：`total_lines()` 返回精确值 ⇒
        // `tree_lines_known()` 为真（`total_lines` 内部会 `mark_lines` 回填每一片）。
        // 不钉读量：那几个字节的来路（mmap 读 vs 修改缓冲）不该被一条
        // 「起点等价」的测试绑住。
        let (total, exact) = opened.doc.as_mut().unwrap().total_lines();
        assert_eq!((total, exact), (4, true), "4 行且数得精确");
        assert!(
            opened.doc.as_ref().unwrap().tree_lines_known(),
            "数过之后片段行数必须已知 —— 否则下面那条「读 0 字节」会假绿"
        );

        let before = opened.doc.as_ref().unwrap().line_query_reads();
        let start = start_of_view_top(&mut opened);
        let reads = opened.doc.as_ref().unwrap().line_query_reads() - before;
        assert_eq!(start, 12, "第 2 行的行首在偏移 12（`line0\\n` + `line1\\n`）");
        // **读量上界，不是 0**：`PieceTree::offset_of_line` 在行数已知之后仍然
        // 逐片读一遍字节（它按字节游标推进 —— 见那里的注释：旧实现「每片起点都是
        // 行首」那个前提在编辑之后不成立，所以必须真的看字节）。所以这里的成本是
        // **整份文档**，与 §1 的缺陷**同一个量级**。
        //
        // 这正是「快路必须在调用点、而不是在 `offset_of_line` 里」的直接证据：
        // 数过行数省不掉 `offset_of_line` 的扫描，只能靠**不调用它**来省。
        // 这条分支今天在生产路径上走不到（视口顶行恒为 0），所以它是一个**正确但慢**
        // 的保险；这条断言把「它慢在哪」写在纸面上 —— 谁将来真的需要它，得先
        // 接上索引（`LineIndex::offset_of_line`，带 L1/L2 锚点），而不是直接调树。
        assert!(
            reads <= 28,
            "回退分支的读量上界是整份文档（28 B）—— 实测 {reads} B"
        );
    }

    // ── 批次 2.3：链式查询的**接线**测试 ─────────────────────────────────
    //
    // `chain::tests` 钉住的是纯逻辑（解析 / 在候选里找命中）。这里钉的是
    // **接线**：`app` 把那三样东西接到了哪条既有的路径上。三条测试各对应
    // 一份说明书（PLAN §4 的 2.3）。

    /// 一个「像仓库」的 harness：一个根目录 + 若干文件，清单建好。
    ///
    /// # 为什么不复用 `run_with_one_document`
    ///
    /// 那一个建的是**打开了一个文件**的窗口（`AppState` 有内容、有标签栏），
    /// 而链式查询要测的是「清单里有什么」。两者共用一个 harness 会让
    /// 「这次失败到底是因为清单没建好，还是因为窗口没建好」变成一个要读代码的
    /// 问题 —— 而那是测试最难用的状态。所以这里造一个**最小**的：根 + 一份清单，
    /// 不打开任何文件。
    fn chain_catalog(root: &std::path::Path) -> crate::quickopen::Catalog {
        let mut c = crate::quickopen::Catalog::new(root);
        let never = std::sync::atomic::AtomicBool::new(false);
        c.build(&crate::quickopen::RealScanner, &never);
        c
    }

    #[test]
    fn quick_file_line_reuses_the_ctrl_g_jump_path() {
        // **这一条是本项最关键的一条断言**（PLAN 的「复用命令行那条路径」）。
        //
        // # 它断言的是什么
        //
        // 不是我「看过两边代码」，而是**同一个函数**：
        //   - `Ctrl+G` 的接线（`confirm_prompt`）调的是
        //     `apply_scroll(ScrollRequest::ToLine(line))`；
        //   - `文件:行` 的接线（`open_selected_quick_file` 末尾）调的是
        //     `apply_scroll(ScrollRequest::ToLine(line_index(…)))`；
        //   - 而命令行的 `editor a.txt:12` 在 `main` 里调的也是
        //     `apply_scroll(ScrollRequest::ToLine(line.saturating_sub(1)))`。
        //
        // 三者**都是 `ToLine`**，而 `ToLine` 只有 `scroll::jump_to_line`
        // 一个实现（见那个函数的文档：越界夹到 `total - 1`、无索引时用估算）。
        // 所以「`文件:行` 能做的事」与「命令行能做的事」是**同一个集合** —— 包括
        // 越界、无索引、大文件这三个边界。
        //
        // # 这里怎么测
        //
        // 直接验 `apply_scroll(ToLine)` 在一个**真的** `WindowRun` 上把你的
        // 视口挪到目标行。这条测试同时证明「`文件:行` 要用的那个动作是可用的」——
        // 而不是「它的注释声称它调了某个东西」。
        let gate = with_cell_test();
        let mut lines = Vec::new();
        for i in 1..=200 {
            lines.extend_from_slice(format!("line {i}\n").as_bytes());
        }
        let files = run_with_documents(&[("chain-goto", &lines)]);
        let mut run = run_with_one_document(&files[0]);
        let hwnd = HWND(std::ptr::null_mut());
        // # 为什么先装一份 `AppState`
        //
        // `apply_scroll` 读 `AppState::page_rows` / `columns` / `viewport`（见它
        // 开头那一段）——那是「窗口有多大」的知识，而 `run_with_one_document`
        // 只建了文档与容器，没建窗口状态（`set_content` 才是那一步）。
        // 不装的话 `with_cell` 拿不到 `state`，`apply_scroll` 用默认视口（1 行/屏、
        // 400 列），于是 `ToLine(119)` 之后 `top_line` 仍然是 0 —— 那是**环境缺失**，
        // 不是「跳转坏了」。
        set_content(&run.documents.active().unwrap().opened, 0);
        // 第 120 行（1 基）→ `ToLine(119)`（0 基）。这正是 `chain::line_index(120)`
        // 与 `main` 里 `line.saturating_sub(1)` 算出来的那个数。
        apply_scroll(
            hwnd,
            &mut run,
            crate::scroll::ScrollRequest::ToLine(crate::chain::line_index(120)),
        );
        assert_eq!(
            viewport_top_line(&run),
            119,
            "`ToLine` 之后视口首行必须是 0 基的第 119 行（= 1 基的第 120 行）"
        );
        // **越界**：`ToLine(99999)` 的行为取决于**有没有索引**。
        //
        // # 这条断言为什么是「不崩 + 不后退」而不是「夹到末行」
        //
        // `scroll::jump_to_line` 的夹取判据是
        // `index.total_lines().map(|t| t - 1).unwrap_or(u64::MAX)` ——
        // **没有索引时它不夹**（`unwrap_or(u64::MAX)`），因为「总行数」这件事
        // 它不知道，而"猜一个"会让视口停在一个用户没请求的位置。这里（`index: false`）
        // 正是无索引路径，所以它把 99999 原样交给视口 —— 而绘制层读到文件尾时
        // 自然只画得出内容（`Viewport::rows` 为空就画空白）。
        //
        // 真正「夹到末行」的那条由 `scroll::tests::` 里带索引的用例钉住
        // （`to_line_past_the_end_clamps_to_the_last_line`）。本测试在这里的
        // **职责**只是证明一件事：**`文件:行` 走的 `ToLine` 对越界不 panic、
        // 不回到首行** —— 也就是它把决定权交给了那条既有路径，而不是自己另写一套。
        apply_scroll(
            hwnd,
            &mut run,
            crate::scroll::ScrollRequest::ToLine(99_999),
        );
        let top = viewport_top_line(&run);
        assert!(
            top >= 119,
            "越界行号不该让视口**往回**跳（那是「忽略输入」而不是「复用 ToLine」）：{top}"
        );

        drop(gate);
    }

    #[test]
    fn quick_chain_parses_the_three_forms_from_the_overlay_text() {
        // 三种写法在**输入框那一侧**是同一件事：它们都只是 `Overlay::query()`
        // 的一段文本，由 `chain::parse` 决定「属于哪一种」。这条测试钉住那件事，
        // 并顺带说明「输入框本身不需要为链式查询改一个字」。
        //
        // 怎么才会红：有人给 `Overlay` 加一个「模式」字段（那会让 `@符号` 与
        // 文件名查询变成两条并行的状态机，而它们在输入条上是同一个东西）。
        let mut o = crate::quickopen::Overlay::open();
        for ch in "main.rs:120".chars() {
            o.push(ch);
        }
        assert!(matches!(
            crate::chain::parse(o.query()),
            crate::chain::Query::FileLine { .. }
        ));
        // 退格到 `@`，再敲一个名字 —— 同一个 `Overlay`，另一种写法。
        for _ in 0.."main.rs:120".len() {
            o.backspace();
        }
        o.push('@');
        for ch in "update_status".chars() {
            o.push(ch);
        }
        assert!(matches!(
            crate::chain::parse(o.query()),
            crate::chain::Query::Symbol { .. }
        ));
        for _ in 0.."@update_status".len() {
            o.backspace();
        }
        o.push('#');
        for ch in "TODO".chars() {
            o.push(ch);
        }
        assert!(matches!(
            crate::chain::parse(o.query()),
            crate::chain::Query::Text { .. }
        ));
        // 退格回到 `#` 单独一个字符：退回文件名匹配（见 `chain::parse` 的表格）。
        for _ in 0.."TODO".len() {
            o.backspace();
        }
        assert!(matches!(
            crate::chain::parse(o.query()),
            crate::chain::Query::File { .. }
        ));
    }

    #[test]
    fn quick_file_line_resolves_against_a_real_catalog() {
        // `文件:行` 的**清单查找**在一次真实的 `read_dir` 上跑一遍。
        //
        // # 为什么这条测试值得存在
        //
        // `chain::tests` 用的是可控的替身 `FakeScanner`（零 IO）。这里用
        // **`RealScanner`**：它证明「池子里存的是 `/` 分隔的相对路径」这个
        // 约定与 `resolve_file` 的比较口径真的对得上 —— 而那一对不上正是
        // 本项目 2.2 里最容易出的一类 bug（Windows 上 `\` 与 `/` 混用）。
        let gate = with_cell_test();
        // **先拿 `real_fs_lock`**：`RealScanner` 会加 `quickopen::FS_READS`，
        // 而别的测试（`real_scanner_reads_one_layer_and_counts_the_read`）断言的是
        // **精确增量**。两者并发会让那条测试偶发地红（2.2 已经踩过一次）。
        let _fs = crate::filetree::real_fs_lock();
        // 而且 `chain_catalog` 真的从磁盘读文件（`RealTextSource`），会让
        // `chain::FILE_READS` 加一 —— 而 `main::tests` 那条启动断言要求它**恰好 0**。
        let _reads = crate::chain::file_reads_lock();
        let dir = projectdocs_testutil::TempDir::new("shell/app", "chain-resolve");
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src").join("main.rs"), b"fn main() {}\n").unwrap();
        let c = chain_catalog(dir.path());
        // 整条相对路径（池子口径：`/`）。
        assert!(
            matches!(
                crate::chain::resolve_file(&c, "src/main.rs", 12),
                crate::chain::FileLineHit::Found { line: 12, .. }
            ),
            "整条相对路径必须命中，实际清单：{:?}",
            (0..c.len()).map(|i| c.path(i)).collect::<Vec<_>>()
        );
        // 用户从命令行粘进来的反斜杠形态也认。
        assert!(matches!(
            crate::chain::resolve_file(&c, r"src\main.rs", 1),
            crate::chain::FileLineHit::Found { .. }
        ));
        // 只打文件名（唯一）也认。
        assert!(matches!(
            crate::chain::resolve_file(&c, "main.rs", 1),
            crate::chain::FileLineHit::Found { .. }
        ));
        // 不在清单里：`Missing`。
        assert_eq!(
            crate::chain::resolve_file(&c, "nope.rs", 1),
            crate::chain::FileLineHit::Missing
        );

        drop(gate);
    }

    // ── 批次 2.4：最近文件的**接线**测试 ────────────────────────────────
    //
    // `recent::tests` 钉住的是纯逻辑（工作区定义 / 上限 / 容错 / 已删除条目）。
    // 这里钉的是 **`app` 把哪些东西改成了它**：
    //
    // | # | 接线 | 哪条测试 |
    // |---|---|---|
    // | ① | `open_into_window` 之后**真的**记了一次（且记在文件所在的工作区） | `opening_a_file_records_it_in_its_own_workspace` |
    // | ② | 「最近文件」的候选**不是**清单的下标（`QuickPanel::is_recent`） | `the_recent_panel_is_marked_as_recent` |
    //
    // # 为什么这些测试**不写**真实的 `%LOCALAPPDATA%`
    //
    // `record_recent_file` 内部的 `recent_dir()` 会读环境变量，所以**测试不调它**：
    // 它们一律调 [`record_recent_in`]（目录是参数）并传一个 `.pdc-tmp/` 下的
    // 沙箱目录。于是本进程的 `%LOCALAPPDATA%\ProjectDocs\recent\` 里**不会**多出
    // 测试垃圾 —— 这是任务书「不要在用户的真实目录里留垃圾」的落点，
    // 与 `recovery::tests` 用 `write_in` 同一条纪律。

    #[test]
    fn opening_a_file_records_it_in_its_own_workspace() {
        let gate = with_cell_test();
        // # 这条测试走**生产**那条路径（`open_into_window` → `record_recent_file`），
        // 因此它用的是 `recent_dir()` —— 一个**进程级共享**的目录。两条纪律因此必须：
        //
        // ① 与所有碰 `RECENT_READS` 的测试共用 `reads_lock`（`record_recent_in`
        //    内部会调 `recent::load`，让计数器加一，而 `main::tests` 的启动断言
        //    要求它恰好 0）；
        // ② **先把那个工作区的 store 清干净**。不清会发生什么（实测过）：
        //    上一次运行留下的 `rec-second-*.bin` / `rec-third-*.bin` 仍在磁盘上，
        //    于是 `load` 读回它们、`prune_missing` 认为它们都还在（它们确实还在）、
        //    `merged` 把它们并进列表 —— `len()` 变成 3，而下面断言的是 1。
        //    那是**读了别人的状态**，与 `9c4cbda` 修的那批同一条病根，
        //    只是这里漏在「文件系统」而不是 `static` 上。
        //
        // 这条注释写这么长，是因为这个红**曾经被误判成语法表改动引入的回归**
        // （在 `039c5c4` 上必现、单独跑也红）。真相是：它是环境残留，
        // 而残留最容易被当成回归。判据是「父提交 + 同一份残留也红」——
        // 做过这个对照才敢说它无关。
        let _reads = crate::recent::reads_lock();
        // 让 `key_ops` 的「搜索条开着吗」回到基线：`rebuild_after_switch` 会写 `AppState`，
        // 而 `key_ops` 读的是 `CELL` 里的全局状态。别的测试（`open_search`）可能已经
        // 留下一个开着的搜索条 —— 那会让后续测试「搜条关着」那几条断言变红。
        reset_cell_state();
        let files = run_with_documents(&[("rec-base", b"a\n")]);
        let mut run = run_with_one_document(&files[0]);
        // `run_with_one_document` 是**启动路径的形态**：第一个文件已经进了容器，
        // 而 `run.recent` 是生产那个初值 `None`（= 启动没读过最近文件）。
        assert!(run.recent.is_none(), "启动后手上没有最近文件");
        let hwnd = hwnd_null();
        // **打开一个还不在容器里的文件** —— 走的是生产那条「真的要打开」的路径
        // （`open_file_indexed` + `push`）。不能拿 `files[0]` 来试：它已经在
        // 容器里，`open_into_window` 会走「已经开着就切过去」那一条。
        let second = projectdocs_testutil::TempPath::with_name("shell/app", "rec-second", b"b\n");
        // 清掉这个工作区在 store 里的历史（见上面 ②）。传**文件**路径，
        // 让 `workspace_of` 与生产路径算出同一个键。
        clear_recent_store_for(second.path());
        assert!(open_into_window(hwnd, &mut run, second.str(), false, false, None, true));
        // ① 这次打开**记下了**：列表里第一条是刚打开的那个。
        let recent = run.recent.as_ref().expect("打开之后要有一份最近文件");
        assert_eq!(recent.list.get(0), Some(second.path()), "刚打开的必须在第一位");
        assert_eq!(recent.list.len(), 1, "第一次记的时候只有它自己");
        // ② 记在**文件所在的工作区**（没有树时 = 文件所在目录）。
        assert_eq!(
            recent.workspace,
            second.path().parent().unwrap(),
            "工作区应当是文件所在目录（没有树的时候）"
        );
        // ③ 再打开**另一个**（同目录）文件：它跳到第一位，两个都在。
        let third = projectdocs_testutil::TempPath::with_name("shell/app", "rec-third", b"c\n");
        assert!(open_into_window(hwnd, &mut run, third.str(), false, false, None, true));
        let recent = run.recent.as_ref().unwrap();
        assert_eq!(recent.list.get(0), Some(third.path()), "后打开的在前");
        assert_eq!(recent.list.get(1), Some(second.path()), "先打开的在后面");
        assert_eq!(recent.list.len(), 2, "同一个工作区的两个文件都在");

        drop(gate);
    }

    #[test]
    fn the_record_is_persisted_to_the_store_and_reloaded() {
        // 落盘那一半（**沙箱目录**，不碰真实的 `%LOCALAPPDATA%`）：
        // `record_recent_in` 读 → 合并 → 触碰 → 写；再登记一个**新**的 `WindowRun`
        // （= 下次启动），它应当从同一个文件里读回同一份列表。
        let gate = with_cell_test();
        // `record_recent_in` 内部会调 `recent::load`（真实出口），让 `RECENT_READS` 加一 ——
        // 而 `main::tests` 那条启动断言要求它**恰好 0**。所以两边共用 `recent::reads_lock`。
        let _reads = crate::recent::reads_lock();
        let store = projectdocs_testutil::TempDir::new("shell/app", "recent-store");
        let ws = projectdocs_testutil::TempDir::new("shell/app", "recent-ws");
        let a = ws.write("a.txt", b"a\n");
        let b = ws.write("b.txt", b"b\n");
        let files = run_with_documents(&[("rec-persist", b"x\n")]);
        let mut run = run_with_one_document(&files[0]);
        // 两次记录：a 然后 b（b 更新，应当在第一位）。
        record_recent_in(&mut run, store.path(), &a);
        record_recent_in(&mut run, store.path(), &b);
        assert_eq!(
            run.recent.as_ref().unwrap().list.entries(),
            &[b.clone(), a.clone()]
        );
        // 「下次启动」：一个新的 `WindowRun`（列表是空的）从那一个文件读回来。
        let mut next = run_with_one_document(&files[0]);
        record_recent_in(&mut next, store.path(), &a);
        assert_eq!(
            next.recent.as_ref().unwrap().list.entries(),
            &[a.clone(), b.clone()],
            "读回磁盘上的两份，再把刚触碰的 a 提到第一位"
        );
        // 文件真的在沙箱里（而不是别处）。
        let stored = store.path().join(crate::recent::file_name(ws.path()));
        assert!(stored.is_file(), "沙箱里应当有一个 {} 文件", stored.display());
        assert!(
            !stored.to_string_lossy().contains("LOCALAPPDATA"),
            "测试绝不许写真实的应用数据目录：{}",
            stored.display()
        );

        drop(gate);
    }

    /// 一个空句柄（测试里任何 GDI 调用都不会走，但签名要一个）。
    fn hwnd_null() -> HWND {
        HWND(std::ptr::null_mut())
    }

    /// 把 `CELL` 里的 `AppState` 卸掉（＝「还没画过任何一帧」）。
    ///
    /// # 为什么需要它
    ///
    /// `key_ops` / `search_open` / `close_prompt_open` 读的是 `CELL` 里的**全局**
    /// 窗口状态，而不是 `&WindowRun`。所以一条会装 `AppState` 的测试（比如
    /// `rebuild_after_switch` 里的 `set_content`）会把「搜索条开着」这类状态留给
    /// **之后**跑的测试（`key_ops` 那几条，顺序由测试框架决定）。
    ///
    /// 这条重置让「装完就没卸」不可能跨测试泄漏：调它的测试结束之后，
    /// `key_ops` 看到的仍然是「什么都没有画过」那个初态。
    fn reset_cell_state() {
        with_cell(|c| {
            c.state = None;
        });
    }

    /// 删掉某个工作区在**进程级共享 store** 里的记录。只给「走生产路径」的测试用。
    ///
    /// # 为什么需要它
    ///
    /// 走 `open_into_window` 的测试没法选目录（那正是「走生产路径」的全部意义）：
    /// `record_recent_file` 自己取 `recent_dir()`，而它在开发和 CI 上是同一个
    /// 目录。于是**上一次运行留下的条目**会被 `load` 读回来、被 `merged` 并进去 ——
    /// 一次断言「只有 1 条」的测试就变成了「这次跑的时候磁盘上还有几条」的函数。
    ///
    /// 这不是「测试写得脆」，是**测了别人的状态**：与 `9c4cbda` 修的 `CELL` /
    /// 六个 IO 计数器同一类缺陷，只是介质从 `static` 换成了文件系统。
    ///
    /// # 参数是**文件路径**，与生产同源
    ///
    /// `record_recent_file` 拿到的也是文件路径，交给 `workspace_of` 取 `parent()`。
    /// 若这里先自己推一个目录再算键，两边的规范化一旦不同（`TempPath::path()` 与
    /// `str()` 就未必逐字相同），键就会算错、删掉一个不存在的文件，而缺陷照旧。
    /// 抄生产的算法，就不会算出第二个键。
    ///
    /// 调用方必须已经持有 `recent::reads_lock()`。
    fn clear_recent_store_for(file: &std::path::Path) {
        use crate::recent::{file_name, workspace_of};
        let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        let workspace = workspace_of(Some(file), None, &cwd);
        let dir = crate::recent::recent_dir();
        let _ = std::fs::remove_file(dir.join(file_name(&workspace)));
        // 上一行删的是「按这个工作区算出来的那个键」。但**残留可能躺在别的键里**：
        // 上一次运行用的是同名但带不同 pid 的临时目录，`workspace_of` 取 parent
        // 之后仍可能落到同一个目录 —— 也可能不。实测：只删一个键时，植入残留
        // 后仍红（`left: 3`），因为脏数据在另一个键的文件里。
        //
        // 所以再扫一遍：把**含本工作区下文件**的行从每个 store 里摘掉。
        // 只摘行、不删整个文件，也不碰不含本工作区的文件 —— 并行跑的其它测试
        // 自己那一份因此不受影响。
        if let Ok(entries) = std::fs::read_dir(&dir) {
            let prefix = workspace.to_string_lossy().replace('\\', "/");
            for e in entries.flatten() {
                let p = e.path();
                if !p.is_file() {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(&p) else {
                    continue;
                };
                let total = text.lines().count();
                let kept: Vec<&str> = text
                    .lines()
                    .filter(|l| !l.replace('\\', "/").starts_with(&prefix))
                    .collect();
                if kept.len() != total {
                    let _ = std::fs::write(&p, kept.join("\n"));
                }
            }
        }
    }

    #[test]
    fn the_recent_panel_is_marked_as_recent() {
        // 判据 `QuickPanel::is_recent` 是「打开时从哪个坐标系取候选」的唯一来源。
        // 它由 `refresh_quick` 在**算出候选的那一帧**写下来 —— 这条测试证明两个
        // 分支各写各的值（最近文件 = true，清单 = false），于是 `Enter` 不可能
        // 拿最近列表的下标去清单里查。
        let gate = with_cell_test();
        let files = run_with_documents(&[("recpanel-base", b"a\n")]);
        let mut run = run_with_one_document(&files[0]);
        // 装一份 `AppState`（`refresh_quick` 要写它）。
        set_content(&run.documents.active().unwrap().opened, 0);
        let hwnd = HWND(std::ptr::null_mut());
        // ① 清单分支：`run.recent` 是 `None`（= 没有最近文件）→ 走清单。
        run.quick = Some(QuickState::new(files[0].path().parent().unwrap().to_path_buf()));
        refresh_quick(hwnd, &mut run);
        let is_recent = with_cell(|c| {
            c.state
                .as_ref()
                .and_then(|s| s.quick.as_ref())
                .map(|p| p.is_recent)
        });
        assert_eq!(is_recent, Some(false), "没有最近文件时画的是清单");
        // ② 最近文件分支：给一份非空的最近列表 → 画的是最近文件。
        let mut list = crate::recent::List::empty();
        assert!(list.touch(&second_abs_path(files[0].path())));
        run.recent = Some(RecentState {
            workspace: files[0].path().parent().unwrap().to_path_buf(),
            list,
        });
        refresh_quick(hwnd, &mut run);
        let (is_recent, first_row) = with_cell(|c| {
            let p = c.state.as_ref().and_then(|s| s.quick.as_ref());
            (p.map(|p| p.is_recent), p.map(|p| p.rows.len()))
        });
        assert_eq!(is_recent, Some(true), "最近文件非空时画的是最近文件");
        assert_eq!(first_row, Some(1), "画出来一行候选（那一条最近文件）");

        drop(gate);
    }

    // ══════════════════════════════════════════════════════════════════
    // 批次 4.1：三条侧栏的「三选一」
    // ══════════════════════════════════════════════════════════════════

    /// 装一份 `AppState` 并把「三样侧栏都没开」摆好（`hide_other_sidebars` 要写它）。
    ///
    /// # 它**不**拿门，调用方必须已经拿了
    ///
    /// 门的持有单位是**一整条测试**（否则 `CELL` 会在两条断言之间被别的测试改掉），
    /// 而本函数只是那条测试里的一步。它自己取门会和调用方已经持有的那把撞上 ——
    /// 不可重入的 `Mutex` 当场自死锁（本测试第一版就是这样，挂了 10 分钟没输出）。
    fn run_for_sidebar_tests(file: &projectdocs_testutil::TempPath) -> WindowRun {
        let run = run_with_one_document(file);
        set_content(&run.documents.active().unwrap().opened, 0);
        run
    }

    /// 当前有哪几样侧栏开着（按「垂直通道」的顺序报）。
    ///
    /// 判据读的是 `WindowRun`（权威值）**和** `AppState`（绘制镜像）两处 ——
    /// 两者若分叉，屏幕上就会画出「已经关掉的那个」，所以两处一起断言。
    fn open_sidebars(run: &WindowRun) -> (bool, bool, bool) {
        let mirror = with_cell(|c| {
            let s = c.state.as_ref();
            (
                s.is_some_and(|s| s.tree.is_some()),
                s.is_some_and(|s| s.outline.is_some()),
                s.is_some_and(|s| s.results.is_some()),
            )
        });
        let authority = (run.sidebar_open, run.outline.is_some(), run.results.is_some());
        assert_eq!(
            mirror, authority,
            "绘制镜像与权威值分叉了 —— 屏幕上会画出已经关掉的那一个"
        );
        authority
    }

    #[test]
    fn folding_nothing_changes_every_coordinate() {
        let gate = with_cell_test();
        // **批次 4.2 最重要的一条**：没有折叠时，坐标系与 4.1 逐字相同。
        //
        // # 它量的是哪几件事
        //
        // | 坐标 | 断言 |
        // |---|---|
        // | `ToLine` 落点 | 折与不折（空位图）给出**同一个** `top_line` |
        // | 滚动步长 | `Lines(3)` 落到同一行 |
        // | 屏表 | `plane` 是 `top + k`（连续），`page_targets` 是 `None` |
        // | `Map` 恒等 | `disp` / `screen_of` 逐行等于自己 |
        //
        // # 为什么这比「两次输出相等」更强
        //
        // 前者可能在「两侧同时错」时假绿。所以这里同时断言**结构性质**
        // （`is_identity()`、`page_targets() == None`）—— 那两条决定了生产路径走
        // 的是**另一条分支**（`Page::Contiguous`），而不是「碰巧相等的表」。
        // `run_for_sidebar_tests` **自己**不拿门（那是一个不可重入的 Mutex，而调用方
        // 已经拿着了）—— 这里再拿一次会自我死锁（本测试第一版就是，跑了 10 分钟
        // 一行输出都没有）。
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "fold-equivalence",
            ".md",
            b"# A\n\nbody a\n## A1\n\nbody a1\n# B\n\nbody b\n",
        );
        let mut run = run_for_sidebar_tests(&file);
        // 装一份真的解析结果（不按 `Ctrl+Shift+O` —— 那不是单测能做的）。
        run.outline = Some(OutlineState::new(file.path().to_path_buf(), {
            let read = crate::outline::read_file(file.path()).expect("读得到");
            crate::outline::Tree::from_bytes(&read.bytes, read.truncated)
        }));
        sync_folds(&mut run);
        // ① 映射是恒等的，且**没有**可见行表。
        {
            let st = run.outline.as_ref().unwrap();
            assert!(st.folds.is_identity(), "一个都没折 → 恒等映射");
            assert_eq!(st.set.count(), 0);
            assert!(
                st.folds.page_targets(0, 10).is_none(),
                "恒等时必须给 None —— 那是 `Page::Contiguous` 那条分支"
            );
            // ② 逐行恒等。
            let total = st.tree.nodes().last().map(|n| n.line).unwrap_or(0) as u64 + 2;
            for b in 0..total {
                assert_eq!(st.folds.disp(b), b, "disp({b}) 必须恒等");
                assert_eq!(st.folds.screen_of(b), b, "screen_of({b}) 必须恒等");
                assert!(st.folds.hiding(b).is_none());
            }
        }
        // ③ 空位图时 `translate_scroll` **原样转发**（这是等价的落点）。
        //
        // # 为什么这条断言写作「请求不变」而不是「落点相同」
        //
        // `AppState` 是进程级的（`static CELL`），所以「两个 WindowRun 各跑一遍
        // 再比落点」是做不到的 —— 它们共用同一个视口（实测 `Lines(1)` 报 7 是
        // 因为上一次运行的视口还在）。而真正要证明的性质更简单、也更硬：
        // **空位图时这个函数什么都不做**。请求原样交给 `scroll`，于是 4.1 的
        // 每一条行为都自动成立（不需要一条一条重测）。
        for cmd in [
            crate::scroll::ScrollRequest::Lines(1),
            crate::scroll::ScrollRequest::Lines(-3),
            crate::scroll::ScrollRequest::Page(1),
            crate::scroll::ScrollRequest::Page(-1),
            crate::scroll::ScrollRequest::ToLine(5),
            crate::scroll::ScrollRequest::ToEnd,
        ] {
            let (out, jump) = translate_scroll(&mut run, cmd);
            assert_eq!(
                out, cmd,
                "空位图时 `translate_scroll` 必须原样转发（{cmd:?} 被改成了 {out:?}）"
            );
            assert!(jump.is_none(), "空位图时永远没有「目标被折叠」这回事");
        }
        // 而且**关掉大纲**也走同一条短路（`outline == None`）。
        run.outline = None;
        let cmd = crate::scroll::ScrollRequest::Lines(2);
        assert_eq!(translate_scroll(&mut run, cmd).0, cmd);
        drop(gate);
    }

    #[test]
    fn outline_click_after_fold_jumps_to_the_displayed_heading() {
        // **B06**：折叠后显示行 1 是节点 2（# B），不是节点 1（被折掉的 ## A1）。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "outline-click-fold",
            ".md",
            b"# A\n\nbody a\n## A1\n\nbody a1\n# B\n\nbody b\n",
        );
        let mut run = run_for_sidebar_tests(&file);
        open_outline(HWND(std::ptr::null_mut()), &mut run);
        sync_folds(&mut run);
        {
            let st = run.outline.as_mut().unwrap();
            let unit = st.folds.unit_of_node(0).expect("A 可折");
            st.folds.set_folded(&mut st.set, unit, true);
        }
        sync_folds(&mut run);
        refresh_outline(&mut run);
        let b_line = run.outline.as_ref().unwrap().tree.nodes()[2].line;
        outline_click(HWND(std::ptr::null_mut()), &mut run, 1);
        let offset = run
            .documents
            .active()
            .and_then(|b| b.editing.as_ref())
            .map(|e| e.editor.offset())
            .unwrap();
        let line = run
            .documents
            .active_mut()
            .and_then(|b| b.doc_mut())
            .and_then(|doc| doc.line_of_offset(offset));
        assert_eq!(
            line,
            Some(b_line.saturating_sub(1)),
            "折叠后点第 2 个显示行必须跳到 # B"
        );
        drop(gate);
    }

    #[test]
    fn outline_reads_buffer_not_disk() {
        // **B05**：打开大纲读的是内存文档；磁盘上还是旧标题。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "outline-memory",
            ".md",
            b"# Disk\n\nbody\n",
        );
        let mut run = run_for_sidebar_tests(&file);
        {
            let doc = run.documents.active_mut().unwrap().doc_mut().unwrap();
            let len = doc.len();
            doc.replace(0, len, b"# Memory\n\nbody\n").unwrap();
            doc.end_edit();
        }
        open_outline(HWND(std::ptr::null_mut()), &mut run);
        let node = run
            .outline
            .as_ref()
            .and_then(|s| s.tree.nodes().first())
            .expect("大纲至少有一个标题");
        assert_eq!(node.text, "Memory", "必须读内存，不是磁盘上的 Disk");
        assert_eq!(
            std::fs::read(file.path()).unwrap(),
            b"# Disk\n\nbody\n",
            "磁盘内容没有因为打开大纲而改变"
        );
        drop(gate);
    }

    #[test]
    fn outline_refreshes_after_heading_edit() {
        // **B05**：编辑后标脏，下一次 refresh_outline 从内存重解析。
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "outline-refresh",
            ".md",
            b"# A\n\nbody\n",
        );
        let mut run = run_for_sidebar_tests(&file);
        open_outline(HWND(std::ptr::null_mut()), &mut run);
        assert_eq!(run.outline.as_ref().unwrap().tree.nodes()[0].text, "A");
        {
            let doc = run.documents.active_mut().unwrap().doc_mut().unwrap();
            let len = doc.len();
            doc.replace(0, len, b"# B\n\nbody\n").unwrap();
            doc.end_edit();
        }
        run.outline_dirty = true;
        refresh_outline(&mut run);
        assert_eq!(
            run.outline.as_ref().unwrap().tree.nodes()[0].text,
            "B",
            "刷新后必须看到新标题"
        );
        drop(gate);
    }

    #[test]
    fn a_folded_section_hides_its_body_from_the_viewport() {
        let gate = with_cell_test();
        // 折叠之后：`ToLine` 落到被折的那一段里 → 视口顶停在**折叠头**，
        // 且状态栏给出解释（坐标系表第 4 条）。
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "fold-jump",
            ".md",
            b"# A\n\nl2\nl3\nl4\n# B\n\nl7\n",
        );
        let mut run = run_for_sidebar_tests(&file);
        run.outline = Some(OutlineState::new(file.path().to_path_buf(), {
            let read = crate::outline::read_file(file.path()).expect("读得到");
            crate::outline::Tree::from_bytes(&read.bytes, read.truncated)
        }));
        sync_folds(&mut run);
        // 折第 0 个单元（`# A`，它在第 0 行）。先确认它可折。
        {
            let st = run.outline.as_mut().unwrap();
            let unit = st.folds.unit_of_node(0).expect("`# A` 是一个单元");
            assert!(
                st.folds.set_folded(&mut st.set, unit, true),
                "`# A` 下面有正文，可折"
            );
        }
        sync_folds(&mut run);
        {
            let st = run.outline.as_ref().unwrap();
            assert!(!st.folds.is_identity(), "折上了");
            let span = st.folds.spans()[0];
            assert_eq!(span.head, 0, "折叠头是第一行");
            assert!(span.rows() >= 3, "至少藏住了三段正文");
        }
        // 跳到被藏起来的第 3 行 → 视口顶 = 折叠头（第 0 行）。
        apply_scroll(hwnd_null(), &mut run, crate::scroll::ScrollRequest::ToLine(3));
        assert_eq!(
            viewport_top_line(&run),
            0,
            "被折叠的目标必须落到折叠头，而不是看不见的第 3 行"
        );
        // 折叠状态**没变**（跳转不展开）。
        assert_eq!(run.outline.as_ref().unwrap().set.count(), 1, "跳转不许展开");
        drop(gate);
    }

    #[test]
    fn fold_plus_wrap_composes_one_visible_segment_table() {
        let gate = with_cell_test();
        // `OUTLINE_READS` 是进程级计数器：与启动路径那条断言抢跑会把它弄红。
        let _serial = crate::outline::outline_reads_lock();
        // **阶段五批次 3**：折叠给出「哪些缓冲行」，软换行给出「几段」。
        // `caret_page_now` 必须合成一张**可见段**表：被折的正文不出现，
        // 可见的行按 3 列展开。它怎么才会红：让 `caret_page_now` 继续优先
        // 返回 `Page::Visible`（旧行为）—— 表里只会有 3 个缓冲行、没有续段。
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "fold-wrap",
            ".md",
            b"# A\nabcdef\n# B\nijkl\n",
        );
        let mut run = run_for_sidebar_tests(&file);
        run.documents
            .active_mut()
            .unwrap()
            .opened
            .view
            .set_wrap(Some(3));
        run.outline = Some(OutlineState::new(file.path().to_path_buf(), {
            let read = crate::outline::read_file(file.path()).expect("读得到");
            crate::outline::Tree::from_bytes(&read.bytes, read.truncated)
        }));
        sync_folds(&mut run);
        {
            let st = run.outline.as_mut().unwrap();
            let unit = st.folds.unit_of_node(0).expect("`# A` 是一个单元");
            st.folds.set_folded(&mut st.set, unit, true);
        }
        sync_folds(&mut run);

        let grid = crate::caret::Grid {
            top_line: 0,
            page_rows: 4,
            columns: 80,
        };
        let page = caret_page_now(&mut run, &grid);
        let crate::caret::Page::Visual(rows) = page else {
            panic!("折叠 + 软换行必须给出 Page::Visual，得到 {page:?}");
        };
        let got: Vec<_> = rows
            .iter()
            .map(|r| (r.line, r.seg_start, r.seg_end, r.columns))
            .collect();
        assert_eq!(
            got,
            vec![
                (0, 0, 3, 3), // "# A"
                (2, 0, 3, 3), // "# B"（line 1 被折叠跳过）
                (3, 0, 3, 3), // "ijk"
                (3, 3, 4, 1), // "l"
            ],
            "合成表必须跳过折叠行、并按 3 列展开"
        );

        // **阶段五批次 4**：滚动合成。当前顶 0/0，滚一格 = 3 个可见段；
        // 表 [0/0, 2/0, 3/0, 3/1] → 目标 3/1。
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.viewport.top_line = 0;
                s.viewport.top_seg = 0;
                s.viewport.page_rows = 4;
                s.viewport.columns = 80;
            }
        });
        let (req, span) = translate_scroll(
            &mut run,
            crate::scroll::ScrollRequest::Lines(1),
        );
        assert_eq!(
            req,
            crate::scroll::ScrollRequest::ToPosition { line: 3, seg: 1 },
            "滚一格 = 3 个可见段，不是一个缓冲行"
        );
        assert!(span.is_none());
        // 跳到被折叠的 line1 → 落到折叠头 0，并带 span。
        let (req, span) = translate_scroll(
            &mut run,
            crate::scroll::ScrollRequest::ToLine(1),
        );
        assert_eq!(
            req,
            crate::scroll::ScrollRequest::ToPosition { line: 0, seg: 0 }
        );
        assert!(span.is_some(), "被折叠的目标必须在状态栏解释");
        // refollow 的合成落点：光标在 line3 的 seg1、一屏 2 段 → 顶到 3/0。
        assert_eq!(
            composed_follow_target(&rows, 3, 3, 2, 0, 0),
            Some((3, 0))
        );
        assert_eq!(composed_follow_target(&rows, 2, 0, 2, 0, 0), Some((0, 0)));
        assert_eq!(
            composed_follow_target(&rows, 1, 0, 2, 0, 0),
            None,
            "被折叠的行不在合成表里"
        );
        drop(gate);
    }

    #[test]
    fn fold_plus_wrap_hit_test_maps_screen_rows_to_visible_segments() {
        let gate = with_cell_test();
        let _serial = crate::outline::outline_reads_lock();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "fold-wrap-hit",
            ".md",
            b"# A\nabcdef\n# B\nijkl\n",
        );
        let mut run = run_for_sidebar_tests(&file);
        run.documents
            .active_mut()
            .unwrap()
            .opened
            .view
            .set_wrap(Some(3));
        run.outline = Some(OutlineState::new(file.path().to_path_buf(), {
            let read = crate::outline::read_file(file.path()).expect("读得到");
            crate::outline::Tree::from_bytes(&read.bytes, read.truncated)
        }));
        sync_folds(&mut run);
        {
            let st = run.outline.as_mut().unwrap();
            let unit = st.folds.unit_of_node(0).expect("`# A` 是一个单元");
            st.folds.set_folded(&mut st.set, unit, true);
        }
        sync_folds(&mut run);

        let grid = crate::caret::Grid {
            top_line: 0,
            page_rows: 4,
            columns: 80,
        };
        let targets = page_targets_now(&run, &grid).expect("折叠生效");
        let Some(buf) = run.documents.active_mut() else {
            return;
        };
        let Some(doc) = buf.opened.doc.as_mut() else {
            return;
        };
        let mut hit = |lx: i32, ly: i32, g| {
            hit_folded_wrap(doc, &targets, 3, 4, lx, ly, 8, 16, g)
                .expect("每一行都应当命中")
                .head
        };
        let g = crate::caret::Granularity::Char;
        // 与现有鼠标命中同一条「宽字符落在哪一半」规则：列 0 的 `adv/2 == 0`
        // 会把落点放到该字符**之后**（`offset_at_column` 的既有语义）。
        assert_eq!(hit(0, 0, g), 1, "第 0 屏行 = `# A`，落在 `#` 之后");
        assert_eq!(hit(0, 16, g), 12, "第 1 屏行 = `# B`（跳过被折的 abcdef）");
        assert_eq!(hit(0, 32, g), 16, "第 2 屏行 = `ijk` 的 `i` 之后");
        assert_eq!(hit(0, 48, g), 19, "第 3 屏行 = `l` 之后");
        drop(gate);
    }

    #[test]
    fn refollow_unfolds_a_block_that_hides_the_caret() {
        let gate = with_cell_test();
        // 坐标系表第 6 条：光标落在被折叠的行上 → `refollow` **展开**。
        //
        // 它怎么才会红：`refollow` 忘了调 `reveal_for_caret`（于是光标画不出来，
        // 打字没有反馈 —— 那类 bug 在肉眼下看起来像「编辑器卡住了」）。
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "fold-refollow",
            ".md",
            b"# A\n\nl2\nl3\nl4\n# B\n\nl7\n",
        );
        let mut run = run_for_sidebar_tests(&file);
        run.outline = Some(OutlineState::new(file.path().to_path_buf(), {
            let read = crate::outline::read_file(file.path()).expect("读得到");
            crate::outline::Tree::from_bytes(&read.bytes, read.truncated)
        }));
        sync_folds(&mut run);
        {
            let st = run.outline.as_mut().unwrap();
            let unit = st.folds.unit_of_node(0).expect("`# A` 是一个单元");
            st.folds.set_folded(&mut st.set, unit, true);
        }
        sync_folds(&mut run);
        assert_eq!(run.outline.as_ref().unwrap().set.count(), 1);
        // 把光标放到第 3 行（被藏着的那一段里）。
        let offset = run
            .documents
            .active_mut()
            .and_then(|b| b.opened.doc.as_mut())
            .and_then(|d| d.offset_of_line(3))
            .expect("第 3 行存在");
        run.documents.active_mut().unwrap().editing.as_mut().unwrap().editor =
            crate::editor::Editor::new(offset, b"\n", false);
        // `refollow` 会算出「光标在第 3 行被折着」→ 展开。
        refollow(hwnd_null(), &mut run, 0);
        assert_eq!(
            run.outline.as_ref().unwrap().set.count(),
            0,
            "光标所在的行必须被展开 —— 否则光标画不出来"
        );
        drop(gate);
    }

    #[test]
    fn an_empty_document_still_has_a_visible_caret() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "empty-caret",
            ".txt",
            b"",
        );
        let mut run = run_with_one_document(&file);
        refollow(hwnd_null(), &mut run, 0);
        let (rows, caret) = with_cell(|c| {
            let s = c.state.as_ref().unwrap();
            (s.viewport.rows.len(), s.caret_px)
        });
        assert_eq!(rows, 1, "空文档也必须有一行（不然光标无处可画）");
        assert!(caret.is_some(), "空文档的光标必须画得出来");
        drop(gate);
    }

    #[test]
    fn prime_caret_gives_an_opened_empty_document_a_caret() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "prime-empty-caret",
            ".txt",
            b"",
        );
        let mut run = run_with_one_document(&file);
        // `run_with_one_document` 只调 `set_content`（打开路径的前半）——
        // 那时 `caret_px` 还是 `None`，正是「打开空文档看不到光标」的状态。
        prime_caret(hwnd_null(), &mut run);
        let caret = with_cell(|c| c.state.as_ref().unwrap().caret_px);
        assert!(caret.is_some(), "空文档打开之后必须算得出第一个光标");
        drop(gate);
    }

    #[test]
    fn repeated_new_empty_documents_and_delete_all_do_not_hang() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "repeat-empty-start",
            ".txt",
            b"",
        );
        let mut run = run_with_one_document(&file);
        let mut made = Vec::new();
        for i in 0..25 {
            new_untitled(hwnd_null(), &mut run);
            if let Some(path) = run.documents.active().map(|b| b.path().to_path_buf()) {
                made.push(path);
            }
            // 打一个字，再全选删掉 —— 正是用户报的那条操作序列。
            apply_edit(hwnd_null(), &mut run, EditKey::TypeChar('x'));
            apply_edit(hwnd_null(), &mut run, EditKey::SelectAll);
            apply_edit(hwnd_null(), &mut run, EditKey::Delete);
            assert_eq!(
                run.documents
                    .active()
                    .and_then(|b| b.doc())
                    .map(|d| d.len())
                    .unwrap_or(1),
                0,
                "第 {i} 轮必须删空"
            );
            refollow(hwnd_null(), &mut run, 0);
            let (rows, caret) = with_cell(|c| {
                let s = c.state.as_ref().unwrap();
                (s.viewport.rows.len(), s.caret_px)
            });
            assert_eq!(rows, 1, "第 {i} 轮：空文档必须还有一行");
            assert!(caret.is_some(), "第 {i} 轮：光标必须还在");
        }
        for p in made {
            let _ = std::fs::remove_file(p);
        }
        drop(gate);
    }

    #[test]
    fn a_caret_at_the_end_of_a_trailing_newline_is_visible() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "trailing-newline-caret",
            ".txt",
            b"a\n",
        );
        let mut run = run_with_one_document(&file);
        {
            let buf = run.documents.active_mut().unwrap();
            let ed = buf.editing.as_mut().unwrap();
            // `"a\n"` 的编辑面有第 2 行（空的），光标在文件尾 = 2。
            ed.editor.caret = crate::caret::Caret::at(2);
        }
        refollow(hwnd_null(), &mut run, 0);
        let caret = with_cell(|c| c.state.as_ref().unwrap().caret_px);
        assert!(caret.is_some(), "光标停在文件尾时也必须可见");
        drop(gate);
    }

    #[test]
    fn deleting_everything_keeps_the_caret_visible() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "delete-all-caret",
            ".txt",
            b"abc\n",
        );
        let mut run = run_with_one_document(&file);
        // 全选 + 删除：文档变空。
        {
            let buf = run.documents.active_mut().unwrap();
            let doc = buf.opened.doc.as_mut().unwrap();
            let ed = buf.editing.as_mut().unwrap();
            ed.editor.select_all(doc);
            ed.editor.delete_selection(doc);
            assert_eq!(doc.len(), 0, "必须真的删空");
        }
        refollow(hwnd_null(), &mut run, 0);
        let (rows, caret) = with_cell(|c| {
            let s = c.state.as_ref().unwrap();
            (s.viewport.rows.len(), s.caret_px)
        });
        assert_eq!(rows, 1, "删空之后仍然要有一行");
        assert!(caret.is_some(), "删空之后光标必须还在");
        drop(gate);
    }

    // ══════════════════════════════════════════════════════════════════
    // 阶段四 1.1c：重排必须用「行号 + 字节偏移 + 顶段」三个坐标
    // ══════════════════════════════════════════════════════════════════

    #[test]
    fn rebuild_viewport_uses_the_byte_offset_and_top_segment() {
        // 旧实现把行号当字节偏移传给 `load_window`：top_line=1 时会从**字节 1**
        // 开始读，还把行号标成 0。这条测试同时钉住三件事：
        // ① 真正从第 1 行的行首读；② 行号是 1；③ 顶段是第 1 段（续行）。
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "wrap-rebuild",
            ".txt",
            b"aaaaaaaaaa\nbbbbbbbbbb\ncccccccccc\n",
        );
        let mut doc = Document::open(file.path()).unwrap();
        let offset = doc.offset_of_line(1).expect("第 1 行存在");
        let mut view = TextView::new();
        view.set_wrap(Some(5));
        let rows = rebuild_viewport(&mut doc, &mut view, 1, offset, 1, 2, 400, None)
            .expect("重排成功");
        assert_eq!(rows[0].line_no, 1, "不是第 0 行（旧实现会标成 0）");
        assert_eq!(rows[0].seg_index, 1, "从第 1 段开始");
        assert_eq!(
            String::from_utf16(&rows[0].line.units).unwrap(),
            "bbbbb",
            "读的是第 1 行的后半段，不是字节 1 开始的乱码"
        );
        assert_eq!(rows[0].offset, offset + 5, "视觉行携带绝对字节偏移");
    }

    // ══════════════════════════════════════════════════════════════════
    // 批次 4.4：预览 ↔ 正文单向滚动同步
    // ══════════════════════════════════════════════════════════════════

    /// 造一份带标题的 Markdown 并起一个**开着预览**的 `WindowRun`。
    ///
    /// # 为什么预览要真的开（而不是手搓一个 `PreviewState`）
    ///
    /// 因为这条测试要证明的是**接线**：`apply_scroll` 之后 `PreviewState::scroll`
    /// 与 `flow` 跟着动。手搓一个会话会绕过 `PreviewState::new` 与 `refresh_preview`
    /// 的初始化，于是「第一次同步」那条分支永远走不到 —— 而那正是最容易漏的一条。
    ///
    /// # 为什么它自己**不**取门
    ///
    /// 调用方（每条 4.4 的测试）开头已经取了 — 而门是一把**不可重入**的
    /// `std::sync::Mutex`。第一版这里又取了一次，整个测试进程当场死锁（`cargo test`
    /// 挂住 10 分钟没有任何输出）。所以预览相关的测试**不调** `run_for_sidebar_tests`
    /// （那是给「已经拿了门、但只差装一份 `AppState`」的测试用的），而是直接走
    /// `run_with_one_document` + `set_content`。
    fn run_with_preview(file: &projectdocs_testutil::TempPath) -> WindowRun {
        let mut run = run_with_one_document(file);
        set_content(&run.documents.active().unwrap().opened, 0);
        run.preview = Some(PreviewState::new(file.path().to_path_buf()));
        refresh_preview(&mut run);
        run
    }

    /// 预览当前滚到流里的第几行，以及这一屏第一行属于哪个块。
    fn preview_position(run: &WindowRun) -> (u64, Option<u64>) {
        let state = run.preview.as_ref().expect("预览开着");
        let first_block_line = state
            .flow
            .rows
            .first()
            .and_then(|r| state.flow.blocks.get(r.block))
            .map(|b| b.first_line);
        (state.scroll, first_block_line)
    }

    #[test]
    fn scrolling_the_body_moves_the_preview_forward() {
        // **4.4 的主断言**：正文往下滚，预览的流位置跟着往下。
        //
        // # 它怎么才会红
        //
        // ① `apply_scroll` 里的 `refresh_preview` 那一行被删掉 → 预览永远停在 0；
        // ② `sync_delta` / `sync_target` 算错 → 位置变了但方向或量不对。
        let gate = with_cell_test();
        let mut body = String::new();
        for i in 0..200 {
            body.push_str(&format!("## 第 {i} 节\n\n这是第 {i} 节的内容。\n\n"));
        }
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "preview-sync",
            ".md",
            body.as_bytes(),
        );
        let mut run = run_with_preview(&file);
        // 起点：两处都在文档头。
        let (start_scroll, start_block) = preview_position(&run);
        assert_eq!(start_scroll, 0, "第一帧预览从流第 0 行开始");
        assert_eq!(start_block, Some(0), "第一帧预览画的是第一块");

        // 正文往下滚 40 行（每块占 4 个缓冲行：标题 + 空行 + 正文 + 空行）。
        apply_scroll(
            hwnd_null(),
            &mut run,
            crate::scroll::ScrollRequest::ToLine(40),
        );
        let (after_scroll, after_block) = preview_position(&run);
        assert!(
            after_scroll > start_scroll,
            "正文滚到第 40 行之后，预览的流位置必须往下走（{} → {}）",
            start_scroll,
            after_scroll
        );
        assert!(
            after_block.is_some_and(|b| b > 0),
            "预览这一屏画的不再是第 0 块（实际 {:?}）",
            after_block
        );
        // **不断言精确值**：它取决于这一帧的折行列数（测试里没有窗口，面板宽度按
        // 默认值算），而那些是 `preview` 自己的口径 —— 那边有自己的测试钉住
        // 「一个块摊几行」。这里只钉两件事：位置**前进了**，且量与「跨过的块数」
        // 同一个方向、同一个量级（40 个缓冲行 ≈ 10 个块；一屏 80 列宽下每块 1–5 行）。
        assert!(
            (10..=200).contains(&after_scroll),
            "40 个缓冲行应当前进 10–200 个流行（实际 {after_scroll}）"
        );
        reset_cell_state();

        drop(gate);
    }

    #[test]
    fn scrolling_back_up_moves_the_preview_back_up() {
        // 反向：正文回到文档头，预览也要回到头。**这条防的是「同步只增不减」**
        // —— 那看起来像「预览卡在下面了」，而用户在正文里明明已经回到开头。
        let gate = with_cell_test();
        let mut body = String::new();
        for i in 0..200 {
            body.push_str(&format!("## 第 {i} 节\n\n这是第 {i} 节的内容。\n\n"));
        }
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "preview-sync-back",
            ".md",
            body.as_bytes(),
        );
        let mut run = run_with_preview(&file);
        apply_scroll(
            hwnd_null(),
            &mut run,
            crate::scroll::ScrollRequest::ToLine(120),
        );
        let (down, _) = preview_position(&run);
        eprintln!("DBG down={down}");
        assert!(down > 0, "先滚下去（实际 {down}）");
        apply_scroll(
            hwnd_null(),
            &mut run,
            crate::scroll::ScrollRequest::ToLine(0),
        );
        let (back, block) = preview_position(&run);
        // **不断言精确的流行号**：它取决于这一帧的折行列数（测试里没有窗口，面板
        // 宽度取默认值），而那是 `preview` 自己的口径（那边有专门的测试）。
        //
        // 这里钉两件事：
        //   ① 位置**倒回去**了（`back < down`）——「同步只增不减」是这条最容易犯的错；
        //   ② 预览这一屏画的是**文档开头附近的块**（`block` 是个很小的下标）——
        //      否则「倒回去」只是数字变了、画面还在原处。
        assert!(
            back < down,
            "正文回到第 0 行之后预览必须往回走（{down} → {back}）"
        );
        assert!(
            block.is_some_and(|b| b <= 4),
            "预览这一屏必须回到文档开头的几块（实际 {block:?}）"
        );
        reset_cell_state();

        drop(gate);
    }

    #[test]
    fn the_preview_wheel_takes_over_from_the_sync() {
        // **4.4 的接线要点**：在预览上滚一格之后，同步不再把位置拉回去。
        //
        // # 它怎么才会红
        //
        // `preview_scroll` 忘了把 `follow` 翻成 `false` → 下面的 `ToLine(80)` 会把
        // 预览直接拉回正文所在的位置，用户「在预览上滚动」看起来**没有反应**。
        let gate = with_cell_test();
        let mut body = String::new();
        for i in 0..200 {
            body.push_str(&format!("## 第 {i} 节\n\n这是第 {i} 节的内容。\n\n"));
        }
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "preview-wheel",
            ".md",
            body.as_bytes(),
        );
        let mut run = run_with_preview(&file);
        // ① 先在正文里滚到一个确定的位置，让同步生效。
        apply_scroll(
            hwnd_null(),
            &mut run,
            crate::scroll::ScrollRequest::ToLine(40),
        );
        // ② 用户在预览上自己滚 3 行 —— 预览离开跟随。
        preview_scroll(hwnd_null(), &mut run, 3);
        let (own, _) = preview_position(&run);
        assert!(
            !run.preview.as_ref().unwrap().follow,
            "滚了预览就不再跟随（否则下一次正文滚动会把它拉回去）"
        );
        // ③ 正文**不动**时，预览自己的滚动必须留得住。
        //
        // 这条是本批次「单向同步」与「预览能自己读」共存的关键：一个在预览上滚了
        // 几百行找细节的用户，不该被一次其他原因触发的 `refresh_preview`（切主题、
        // 改窗口大小）拽回正文那一块。
        refresh_preview(&mut run);
        let (still, _) = preview_position(&run);
        assert_eq!(
            still, own,
            "正文没动时，预览自己的位置必须留得住（{own} → {still}）"
        );
        // ④ 用户在**正文区**再滚一格 → 回到跟随，同步立刻生效。
        //
        // 「正文区滚动 = 我要看这里」是这条设计的核心判据：正文的滚动是**用户对
        // 正文表达意图**的唯一动作，而预览上的滚轮表达的是相反意图。两者用同一块
        // 像素，所以只能靠「哪一个窗格收到滚动」区分（见 `PreviewState::follow`）。
        apply_scroll(
            hwnd_null(),
            &mut run,
            crate::scroll::ScrollRequest::ToLine(84),
        );
        assert!(run.preview.as_ref().unwrap().follow, "正文一动就回到跟随");
        let (resumed, _) = preview_position(&run);
        assert!(
            resumed != own,
            "回到跟随之后预览必须重新同步（仍是 {own} 说明没接上）"
        );
        reset_cell_state();

        drop(gate);
    }

    #[test]
    fn the_sync_reads_a_window_not_the_document() {
        // **本批次最不能破的一条**：同步一屏的读量与文档大小无关。
        //
        // 这份语料是「4 万块」的 Markdown（约 1.5 MB），从文档中段同步一次读量必须
        // 仍然是一个常数级窗口 —— 也就是 4.3 的「读量与文档大小无关」没有被 4.4
        // 破坏。判据用与 `--preview-probe` 同一个结构性上界。
        //
        // # 为什么它也要 `preview::reads_lock()`
        //
        // 它读的是**增量**（`after > before`），本来不需要独占计数器；但它也会让
        // `PREVIEW_READS` 加一 —— 而 `main::tests` 里那条
        // `the_startup_path_never_reads_anything_for_the_preview` 断言的是**恰好为 0**。
        // 只拿门是不够的：门管的是 `CELL`，与这把计数器锁是两件事。所以「凡是要碰
        // `PREVIEW_READS` 的测试」一律拿它 —— 不管自己是断言方还是打扰方。
        let _reads = crate::preview::reads_lock();
        let gate = with_cell_test();
        let mut body = String::new();
        for i in 0..40_000 {
            body.push_str(&format!("## 第 {i} 节\n\n这是第 {i} 节的内容。\n\n"));
        }
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "preview-sync-reads",
            ".md",
            body.as_bytes(),
        );
        let mut run = run_with_preview(&file);
        // 中段（第 10 万行附近）。
        let before = preview_reads_for_test();
        apply_scroll(
            hwnd_null(),
            &mut run,
            crate::scroll::ScrollRequest::ToLine(100_000),
        );
        let after = preview_reads_for_test();
        assert!(after > before, "同步真的读了字节（否则下面的上界是假的）");
        let last = run.preview.as_ref().unwrap().last_read_bytes;
        let ceiling =
            u64::from(crate::preview::LOOKBACK_BYTES) + 20 * 256 * 4;
        assert!(
            last > 0 && last <= ceiling,
            "同步一屏读了 {last} 字节，结构性上界是 {ceiling} \
             （文档本身 {} 字节）—— 这就是「同步吃全文」",
            body.len()
        );
        assert!(
            last * 10 < body.len() as u64,
            "一屏读 {last} 字节，文档 {} 字节 —— 这不是「与文档大小无关」",
            body.len()
        );
        reset_cell_state();

        drop(gate);
    }

    #[test]
    fn folding_does_not_hide_anything_from_the_preview() {
        // **4.4 关于折叠的决定（写在提交正文里）**：预览**不**跟随折叠。
        //
        // # 为什么这是对的
        //
        // 折叠是**正文的视图状态**（哪几行这一刻看不见），而预览展示的是**文档的
        // 逻辑结构**（有几个块、每块是什么）。让预览跟着折叠会让「同一份文档、
        // 折叠与否」在预览里长得不一样 —— 那等于把两个窗格耦合在一件与内容无关的
        // 事情上。而且折叠的映射链（`fold::Folds` / `Plane`）与预览的（`preview::Flow`）
        // 单位不同，硬接会把两套坐标系统缠在一起（`preview::Flow` 的模块文档那一段
        // 「与 `fold::Plane` 的关系」讲的就是这件事）。
        //
        // # 这条测试断言的是什么
        //
        // 折上第一节之后，预览的**块数与那一屏的内容**一个字节都不变。它怎么才会红：
        // 有人让 `refresh_preview` 去读 `run.outline` 的折叠位图（那会立刻让「同一份
        // 文档」在两种折叠状态下给出两个不同的预览）。
        let gate = with_cell_test();
        let body = b"# A\n\nl2\nl3\nl4\n\n## B\n\nl7\n\n## C\n\nl9\n";
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "preview-fold",
            ".md",
            body,
        );
        let mut run = run_with_preview(&file);
        let before_blocks = run.preview.as_ref().unwrap().flow.blocks.len();
        let before_scroll = run.preview.as_ref().unwrap().scroll;
        let before_rows = run.preview.as_ref().unwrap().flow.rows.len();
        assert!(before_blocks >= 3, "这份 Markdown 至少 3 块");
        // 打开大纲并折上 `# A`。
        run.outline = Some(OutlineState::new(file.path().to_path_buf(), {
            let read = crate::outline::read_file(file.path()).expect("读得到");
            crate::outline::Tree::from_bytes(&read.bytes, read.truncated)
        }));
        sync_folds(&mut run);
        {
            let st = run.outline.as_mut().unwrap();
            let unit = st.folds.unit_of_node(0).expect("`# A` 是一个单元");
            assert!(st.folds.set_folded(&mut st.set, unit, true), "可折");
        }
        sync_folds(&mut run);
        assert_eq!(run.outline.as_ref().unwrap().set.count(), 1, "折上了");
        // 重摊一帧预览（正文没动，只是折叠状态变了）—— 内容必须**逐字节相同**。
        refresh_preview(&mut run);
        assert_eq!(
            run.preview.as_ref().unwrap().flow.blocks.len(),
            before_blocks,
            "预览的块数不该受折叠影响（预览展示文档结构，不是正文的视图状态）"
        );
        assert_eq!(run.preview.as_ref().unwrap().scroll, before_scroll);
        assert_eq!(run.preview.as_ref().unwrap().flow.rows.len(), before_rows);
        reset_cell_state();

        drop(gate);
    }

    #[test]
    fn the_preview_never_writes_back_to_the_body() {
        // **单向的铁证**：预览自己滚多少，正文的视口顶一个字都不变。
        //
        // 它怎么才会红：有人做了「预览 → 正文」那一条边（那正是本批次**刻意没做**的
        // 双向同步；PLAN §6 / 4.4 说「只做单向也不影响交付」）。
        let gate = with_cell_test();
        let mut body = String::new();
        for i in 0..200 {
            body.push_str(&format!("## 第 {i} 节\n\n这是第 {i} 节的内容。\n\n"));
        }
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "preview-oneway",
            ".md",
            body.as_bytes(),
        );
        let mut run = run_with_preview(&file);
        apply_scroll(
            hwnd_null(),
            &mut run,
            crate::scroll::ScrollRequest::ToLine(40),
        );
        let top_before = viewport_top_line(&run);
        for _ in 0..5 {
            preview_scroll(hwnd_null(), &mut run, 3);
        }
        assert_eq!(
            viewport_top_line(&run),
            top_before,
            "预览滚了 5 格，正文的视口顶却变了 —— 那是双向同步，本批次没有做"
        );
        reset_cell_state();

        drop(gate);
    }

    #[test]
    fn the_three_sidebars_are_mutually_exclusive() {
        let gate = with_cell_test();
        // 批次 4.1 的验收：「侧栏与文件树 / 结果列表**共用同一条垂直通道**（互斥）」。
        //
        // # 它怎么才会红
        //
        // ① 有人给某个开关键写了「只管自己，不管别人」（比如 `open_outline` 里
        //    没调 `hide_other_sidebars`）→ 下面第三段会看到两样同时开着；
        // ② 有人只改了 `WindowRun` 而忘了清 `AppState` 的镜像（或反过来）→
        //    `open_sidebars` 里那句「分叉」断言直接失败。
        //
        // 注意这里**不**断言「文件树的孩子还在」——那是 2.1 的 `toggle_sidebar`
        // 自己的测试（`a_collapsed_directory_keeps_its_children_so_re_expanding_is_free`），
        // 而本条的职责只有「同一时刻只有一样占着那一列」。
        let f = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "sidebar-exclusive",
            ".md",
            b"# Title\n\n## Section\n\nbody\n",
        );
        let mut run = run_for_sidebar_tests(&f);
        assert_eq!(open_sidebars(&run), (false, false, false), "起点：三样都没开");

        // ① 大纲 → 只有大纲。
        run.outline = Some(OutlineState::new(f.path().to_path_buf(), {
            let read = crate::outline::read_file(f.path()).expect("读得到");
            crate::outline::Tree::from_bytes(&read.bytes, read.truncated)
        }));
        refresh_outline(&mut run);
        assert_eq!(open_sidebars(&run), (false, true, false), "只有大纲");

        // ② 树 → 大纲必须让位。`toggle_sidebar` 会读一次目录（真实 IO），所以先
        //    拿一把 `real_fs_lock`（与所有碰 `RealFs` 的测试同一条纪律）。
        {
            let _fs = crate::filetree::real_fs_lock();
            toggle_sidebar(hwnd_null(), &mut run);
        }
        assert_eq!(
            open_sidebars(&run),
            (true, false, false),
            "开树必须收起大纲（同一条垂直通道）"
        );

        // ③ 大纲 → 树必须让位。
        run.outline = Some(OutlineState::new(f.path().to_path_buf(), {
            let read = crate::outline::read_file(f.path()).expect("读得到");
            crate::outline::Tree::from_bytes(&read.bytes, read.truncated)
        }));
        refresh_outline(&mut run);
        // `open_outline` 会先收起别人再判断；这里大纲已经手工装上，所以直接调
        // `hide_other_sidebars` —— 它才是「三选一」的执行点。
        hide_other_sidebars(&mut run, hwnd_null(), Sidebar::Outline);
        assert_eq!(
            open_sidebars(&run),
            (false, true, false),
            "开大纲必须收起树"
        );

        // ④ 结果列表 → 大纲必须让位。`open_results` 会起线程找选区，这里没有
        //    选区，所以它只会建一个空列表 —— 零 IO。
        open_results(hwnd_null(), &mut run);
        assert_eq!(
            open_sidebars(&run),
            (false, false, true),
            "开结果列表必须收起大纲"
        );

        // ⑤ 再开大纲 → 结果列表必须让位（并**关掉**它的扫描线程）。
        run.outline = Some(OutlineState::new(f.path().to_path_buf(), {
            let read = crate::outline::read_file(f.path()).expect("读得到");
            crate::outline::Tree::from_bytes(&read.bytes, read.truncated)
        }));
        refresh_outline(&mut run);
        hide_other_sidebars(&mut run, hwnd_null(), Sidebar::Outline);
        assert_eq!(
            open_sidebars(&run),
            (false, true, false),
            "开大纲必须关掉结果列表"
        );
        drop(gate);
    }

    #[test]
    fn every_menu_accelerator_reaches_the_same_first_action_as_the_menu_command() {
        // **阶段六批次 3**：菜单与快捷键的**唯一**交叉断言。
        //
        // 对 `commands::TABLE` 里每一条登记了真实键位的命令：
        // `key_ops(该键位)` 的**第一个**动作 == `Command::ops()` 的第一个动作。
        //
        // 为什么只比第一个：有的命令是「先关掉某个面板再开另一个」的两步，
        // 而快捷键路径与菜单路径必须从同一步出发；后续步骤由该动作自己的
        // `run_op` 负责。比整条 Vec 会把「两步命令」误判成不一致。
        let _gate = with_cell_test();
        for meta in crate::commands::table() {
            if meta.in_search_only {
                continue;
            }
            let Some(chord) = meta.key else {
                continue;
            };
            let got = key_ops(chord.vk, chord.ctrl, chord.shift, chord.alt, false);
            let want = meta.command.ops();
            assert_eq!(
                got.first(),
                want.first(),
                "菜单项「{}」({}) 的快捷键路径与命令路径不一致：key_ops={:?}",
                meta.label,
                meta.accel,
                got
            );
        }
    }

    #[test]
    fn the_menu_less_keys_are_really_absent_from_the_menu_table() {
        // 反向：`MENU_LESS_KEYS` 里的每一条都必须**真的**不在 `TABLE` 里 ——
        // 否则「例外清单」会悄悄变成「重复清单」。
        let _gate = with_cell_test();
        for (accel, why) in crate::commands::MENU_LESS_KEYS {
            assert!(
                !crate::commands::table()
                    .iter()
                    .filter_map(|m| m.key)
                    .any(|k| k.accel() == *accel),
                "`{accel}` 在 MENU_LESS_KEYS 里，但 TABLE 里也有同名字段（{why}）"
            );
        }
    }

    #[test]
    fn the_outline_key_is_shadowed_by_the_close_prompt_only() {
        // `key_ops` 会读 `tab_drag_active()`（进程级 AppState）：不拿锁的话，
        // 并行的拖标签测试正好把 `tab_drag` 设成 `Some` 的那一瞬间会被这里看见 ——
        // 拖标签期间键盘只认 `Esc`，于是 `Ctrl+Shift+O` 返回空，断言随机变红。
        let _gate = with_cell_test();
        // 批次 4.1：`Ctrl+Shift+O` 的**拦截关系**。
        //
        // | 哪一层 | `Ctrl+Shift+O` | 为什么 |
        // |---|---|---|
        // | 关窗对话框 | **吞掉** | 它问一个现在必须回答的问题（`handle_key` 把修饰键归零）|
        // | 输入条 | **不吞** | 它只管顶部那一行，大纲在左边一列 |
        // | 搜索条 | **不吞** | 同上 |
        // | 快速打开 | **不吞** | 同上（浮层在顶部，大纲在左侧 —— 两者可以同时存在）|
        //
        // 这里断言的是**后面四行的实现**（关窗对话框那一支在 `handle_key` 里，
        // 它把 `ctrl`/`shift` 归零，所以从 `key_ops` 的视角看根本没有这个组合键）。
        use windows::Win32::UI::Input::KeyboardAndMouse as K;
        let ops = key_ops(K::VK_O.0, true, true, false, false);
        assert_eq!(ops, vec![ScrollOp::OpenOutline], "无面板时必须能开大纲");
        // 输入条开着：它只认三个键，其余一律吞掉 —— 包括 `Ctrl+Shift+O`。
        //
        // **这是有意的**：输入条开着时用户正在输入一个行号，此时开一个侧栏会让
        // 「按 Enter 跳到哪一行」这个问题失去对象（与 `Ctrl+Tab` 被吞同一条理由）。
        assert!(key_ops(K::VK_O.0, true, true, false, true).is_empty(), "输入条吞掉它");
        // `Ctrl+O` 是「打开文件」；`Ctrl+Shift+F` 仍然开结果列表。
        assert_eq!(
            key_ops(K::VK_O.0, true, false, false, false),
            vec![ScrollOp::OpenFile],
            "`Ctrl+O` 不是大纲，而是打开文件"
        );
        assert_eq!(
            key_ops(K::VK_F.0, true, true, false, false),
            vec![ScrollOp::OpenResults],
            "`Ctrl+Shift+F` 仍然开结果列表"
        );
        // 没有 Ctrl 的 `O` 是一个普通字符 —— 交给正文（`key_ops` 在这一层只管
        // 非编辑键，`O` 不在其中）。
        assert!(key_ops(K::VK_O.0, false, false, false, false).is_empty());
    }

    /// 与 `p` 同目录但**确定存在**的另一个路径。
    ///
    /// `refresh_quick` 本身不 `stat`，但「最近文件」的语义要求条目真实存在 ——
    /// 用一个新建的文件免得与将来的 `prune_missing` 一致性问题纠缠。
    /// 名字带进程内序列号 + pid，并在**同一个测试的工作区目录之外**不留东西：
    /// 父目录就是那个工作区（`files[0]` 所在目录，`.pdc-tmp/shell/app/` 下），
    /// 所以它不会出现在仓库的任何真实目录里。
    fn second_abs_path(p: &std::path::Path) -> std::path::PathBuf {
        let dir = p.parent().unwrap();
        let name = format!("rec-panel-{}-{}.txt", std::process::id(), RECENT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let f = dir.join(name);
        std::fs::write(&f, b"x").unwrap();
        f
    }

    /// `second_abs_path` 的序列号（同进程内并行测试不撞名）。
    static RECENT_SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    // ══════════════════════════════════════════════════════════════════
    // 邮箱合并（`take_op`）—— 一条真 bug 的回归断言
    // ══════════════════════════════════════════════════════════════════
    //
    // # 它守的是什么
    //
    // `WM_MOUSEMOVE`（左键按着）每来一条就投一个 `ClickAt { drag: true }`。
    // 1000 Hz 的鼠标一秒能投一千条，而每一条都走「整屏重排 + `UpdateWindow`
    // 同步全屏重绘」—— 用户看到的是**闪**，而且选区追不上鼠标。
    //
    // 合并之后：连续的拖动只执行最后一个。中间位置没有任何可观察的结果。
    //
    // # 它怎么才会红
    //
    // 把 `coalescible()` 里那条 `ClickAt { drag: true }` 删掉 → 第一条断言红
    // （6 次拖动会逐个交出，而不是合并成 1 次）。

    /// 把一串动作一次投进邮箱（测试用小工具 —— `post_request` 是私有的，
    /// 但在同一模块里可见）。
    fn post_all(ops: &[ScrollOp]) {
        for op in ops {
            post_request(op.clone());
        }
    }

    /// `REQUESTS` 那把门：**一次只允许一条测试**用邮箱。
    ///
    /// # 为什么需要它（本批次跑全量 `cargo test --workspace` 时抓到的既有竞态）
    ///
    /// `REQUESTS` 是进程级的 `Mutex<Vec<ScrollOp>>`（窗口过程唯一的出口），而下面
    /// 五条「合并 / 保序」测试各自 `post_all(…)` 再 `drain_all()` 一次。
    /// `cargo test` 默认**并行**跑它们，于是 A 的 `drain_all` 会把 B 刚投进去的 op
    /// 一起取走。实测红：
    ///
    /// ```text
    /// a_click_that_is_not_a_drag_is_never_coalesced
    ///   期望 3，实际 [Click(1), Click(1), Click(1), Click(1), Save]
    /// a_non_coalescible_action_flushes_what_came_before_it
    ///   期望 2，实际 3
    /// ```
    ///
    /// 与 `CELL` 那条是同一类病（断言共享可变状态），只是共享的是**另一个**静态变量
    /// —— `with_cell_test` 那把门管不到它，所以这里给它自己一把。五条测试的第一行
    /// 都取它：拿到门的那条独占邮箱，其余排队。
    static MAILBOX_GATE: Mutex<()> = Mutex::new(());

    /// 进 `MAILBOX_GATE`。被 poison 过也继续用（一条测试 panic 不该让其余一起报错）——
    /// 与 [`CELL_TEST_GATE`] 同一条。
    fn mailbox_guard() -> std::sync::MutexGuard<'static, ()> {
        MAILBOX_GATE.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn drain_all() -> Vec<ScrollOp> {
        let mut out = Vec::new();
        while let Some(op) = take_op() {
            out.push(op);
        }
        out
    }

    fn drag(x: i32) -> ScrollOp {
        ScrollOp::ClickAt {
            x,
            y: 0,
            clicks: 1,
            drag: true,
            alt: false,
            ctrl: false,
            shift: false,
        }
    }

    #[test]
    fn consecutive_drags_coalesce_into_the_last_one() {
        let _mailbox = mailbox_guard();
        post_all(&[drag(1), drag(2), drag(3), drag(4), drag(5), drag(6)]);
        let got = drain_all();
        assert_eq!(got.len(), 1, "连续的拖动必须合并成一次，实际 {got:?}");
        assert!(
            matches!(got[0], ScrollOp::ClickAt { x: 6, drag: true, .. }),
            "留下的必须是**最后**那一个（松手时的位置），实际 {got:?}"
        );
    }

    #[test]
    fn consecutive_scrolls_still_coalesce() {
        let _mailbox = mailbox_guard();
        // R5 起就有的行为，本修复不得让它退化。
        use crate::scroll::ScrollRequest;
        post_all(&[
            ScrollOp::Scroll(ScrollRequest::Lines(3)),
            ScrollOp::Scroll(ScrollRequest::Lines(6)),
            ScrollOp::Scroll(ScrollRequest::Lines(9)),
        ]);
        let got = drain_all();
        assert_eq!(got.len(), 1);
        assert!(matches!(got[0], ScrollOp::Scroll(ScrollRequest::Lines(9))));
    }

    #[test]
    fn scroll_and_drag_do_not_merge_with_each_other() {
        let _mailbox = mailbox_guard();
        // 两类动作语义不同（一个改视口、一个改选区），合并会丢掉其中一件。
        use crate::scroll::ScrollRequest;
        post_all(&[
            ScrollOp::Scroll(ScrollRequest::Lines(3)),
            drag(7),
            ScrollOp::Scroll(ScrollRequest::Lines(9)),
        ]);
        let got = drain_all();
        assert_eq!(got.len(), 3, "不同类不许合并，实际 {got:?}");
        assert!(matches!(got[0], ScrollOp::Scroll(ScrollRequest::Lines(3))));
        assert!(matches!(got[1], ScrollOp::ClickAt { x: 7, .. }));
        assert!(matches!(got[2], ScrollOp::Scroll(ScrollRequest::Lines(9))));
    }

    #[test]
    fn a_non_coalescible_action_flushes_what_came_before_it() {
        let _mailbox = mailbox_guard();
        // 保序：`Save` 之前的拖动必须先执行完，否则「拖动途中按 Ctrl+S」
        // 会把选区停在旧位置。
        post_all(&[drag(1), drag(2), ScrollOp::Save]);
        let got = drain_all();
        assert_eq!(got.len(), 2, "实际 {got:?}");
        assert!(matches!(got[0], ScrollOp::ClickAt { x: 2, .. }), "拖动已合并");
        assert!(matches!(got[1], ScrollOp::Save));
    }

    #[test]
    fn a_click_that_is_not_a_drag_is_never_coalesced() {
        let _mailbox = mailbox_guard();
        // 单击是**独立**事件（双击/三击靠它计数），合并会吃掉计数。
        let click = ScrollOp::ClickAt {
            x: 1,
            y: 0,
            clicks: 1,
            drag: false,
            alt: false,
            ctrl: false,
            shift: false,
        };
        post_all(&[click.clone(), click.clone(), click]);
        let got = drain_all();
        assert_eq!(got.len(), 3, "单击不许合并，实际 {got:?}");
    }

    // ══════════════════════════════════════════════════════════════════
    // 阶段六批次 1c：最大化时的客户区几何（`WM_NCCALCSIZE`）
    // ══════════════════════════════════════════════════════════════════

    /// **批次 1c 的真 bug**：最大化后只有左上角一块有内容，其余全黑。
    ///
    /// # 造红方式
    ///
    /// 把 `maximized_client_rect` 换回批次 1b 的「居中内缩」算法：
    ///
    /// ```ignore
    /// let dx = (proposed.2 - work.0) / 2;
    /// let dy = (proposed.3 - work.1) / 2;
    /// (work.2 + dx, work.3 + dy, work.2 + dx + work.0, work.3 + dy + work.1)
    /// ```
    ///
    /// 三种窗口矩形会给出三个**不同**的答案，其中两个把客户区推到窗口之外 ——
    /// 本测试立刻红。真窗口截图（200% DPI，1600×1000 → 工作区 3840×2064）当时是
    /// 「左上 2720×1531 一块底色 + 一条蓝色状态栏，其余全黑」。
    #[test]
    fn the_maximized_client_is_the_work_area_not_a_centered_inset() {
        let work = (0, 0, 3840, 2064);
        // 三个**都盖住工作区**、但大小各不相同的提议矩形：
        // ① 真实的最大化窗口矩形（屏幕 + 每边 12 px 边框）
        // ② 恰好等于屏幕（比工作区高出一个任务栏）
        // ③ 更夸张的一圈边框
        //
        // 旧的「(窗口 − 工作区) / 2 居中」算法在这三种输入下给出
        // (12,60,…) / (0,48,…) / (80,118,…) 三个**不同**的答案，全都不是工作区 ——
        // 本测试会逐个红。这正是批次 1b 在真窗口上暴露的 bug。
        for proposed in [
            (-12, -12, 3852, 2172),
            (0, 0, 3840, 2160),
            (-80, -118, 3920, 2182),
        ] {
            assert_eq!(
                maximized_client_rect(work, proposed),
                (0, 0, 3840, 2064),
                "proposed={proposed:?}：客户区必须等于工作区（与窗口矩形无关）"
            );
        }
        // 有任务栏偏移的工作区：客户区要跟着它，而不是跟着屏幕原点。
        assert_eq!(
            maximized_client_rect((0, 40, 1920, 1080), (-8, -8, 1928, 1088)),
            (0, 40, 1920, 1080),
            "工作区不在原点时（顶边任务栏）客户区必须落在工作区里"
        );
    }

    /// `IsZoomed` 与窗口矩形**互相矛盾**时（实测：最大化后被人 `SetWindowPos`
    /// 改成 1200×800），不许把客户区设成工作区 —— 那会让一屏内容画进一个小窗口。
    #[test]
    fn a_zoomed_window_that_is_smaller_than_the_work_area_is_not_treated_as_maximized() {
        let work = (0, 0, 3840, 2064);
        // 提议矩形 1200×800：盖不住工作区 → 客户区 = 整窗（自愈）。
        assert_eq!(
            maximized_client_rect(work, (100, 80, 1300, 880)),
            (100, 80, 1300, 880),
            "盖不住工作区时客户区必须等于窗口（否则排版会按 3840×2064 算）"
        );
        // 单方向也够：只盖住宽、不够高 → 仍不算最大化。
        assert_eq!(
            maximized_client_rect(work, (0, 0, 3840, 1200)),
            (0, 0, 3840, 1200)
        );
        // 位置错开（尺寸够但没盖住工作区第一列/第一行）也算「盖不住」。
        assert_eq!(
            maximized_client_rect(work, (100, 100, 3940, 2164)),
            (100, 100, 3940, 2164)
        );
    }

    // ══════════════════════════════════════════════════════════════════
    // 修复（状态变了、画面跟不上）：最大化状态 / 尺寸变化后的内容
    // ══════════════════════════════════════════════════════════════════

    /// **造红方式**：让 `refresh_maximized` 只读缓存、不调 `IsZoomed`。
    ///
    /// 那正是修复前的状态：`window_maximized` 只由 `WM_SIZE` 写。而字段文档与
    /// `nchittest` 的注释都写着「缓存由 `paint` / `WM_SIZE` 刷新」—— `paint`
    /// 从没写过。于是「窗口已经是最大化、但没有伴随 `WM_SIZE`」的那一帧会画出
    /// 旧状态的最大化图标，`WM_NCHITTEST` 也会按旧状态返回四条可缩放边。
    ///
    /// 无效句柄上的 `IsZoomed` 返回 `FALSE`（与 `InvalidateRect` / `UpdateWindow`
    /// 那几条测试同一个做法），所以这里能断言「缓存被系统值覆盖」。
    #[test]
    fn the_maximized_cache_follows_the_system_every_frame() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "maximized-cache",
            ".txt",
            b"alpha\nbeta\n",
        );
        let _run = run_with_one_document(&file);
        // 装一个「缓存说已最大化」的假状态。
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.window_maximized = true;
            }
        });
        let hwnd = HWND(std::ptr::null_mut());
        let from_system = refresh_maximized(hwnd);
        assert!(!from_system, "无效句柄上的 IsZoomed 必须是 FALSE");
        let cached = with_cell(|c| c.state.as_ref().is_some_and(|s| s.window_maximized));
        assert!(
            !cached,
            "paint 每帧都要把系统值回写缓存（只读缓存 = 修复前那个 bug）"
        );
        drop(gate);
    }

    /// `WM_SIZE` 必须给主线程留一个「重算内容」的信号。
    ///
    /// **造红方式**：把 `WM_SIZE` 末尾的 `SIZE_PENDING.store(true, …)` 删掉。
    /// 那样侧栏 / 预览 / 浮层的「一屏几行」永远不会在尺寸变化后重算，用户看到
    /// 的是「最大化后侧栏底部一条空白 / 预览少几行」，直到下一次滚动或按键。
    #[test]
    fn wm_size_tells_the_main_thread_to_recompute_the_panels() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "resize-signal",
            ".txt",
            b"alpha\n",
        );
        let _run = run_with_one_document(&file);
        // 清掉进入本测试之前可能残留的信号（全局原子，与 `CELL` 同一条纪律）。
        let _ = take_size_pending();
        // 800×600 客户区（低字宽、高字高）—— 走的是与真窗口同一条解码路径。
        let lparam = LPARAM(((600u32) << 16 | 800u32) as isize);
        // SAFETY: `wnd_proc` 对无效句柄上的系统调用一律 `let _ =`（与 1.1
        // 那几条测试同一个做法）；本测试只断言它置的标志。
        let _ = unsafe { wnd_proc(HWND(std::ptr::null_mut()), WM_SIZE, WPARAM(0), lparam) };
        assert!(
            take_size_pending(),
            "WM_SIZE 之后主线程必须知道「内容是旧尺寸算的」"
        );
        assert!(!take_size_pending(), "标志只能被消费一次");
        drop(gate);
    }

    /// **造红方式**：删掉 `refresh_after_resize` 里的 `refresh_outline(run)`。
    ///
    /// 断言的是「主线程消费信号之后，真的按当前尺寸重建了可见面板的镜像」：
    /// 先把镜像清掉、把滚动位置推到末尾之外，再调一次；镜像必须回来。
    #[test]
    fn a_resize_rebuilds_the_visible_panel_mirrors() {
        let gate = with_cell_test();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/app",
            "resize-refresh",
            ".md",
            b"# A\n\nbody a\n## A1\n\nbody a1\n",
        );
        let mut run = run_for_sidebar_tests(&file);
        run.outline = Some(OutlineState::new(file.path().to_path_buf(), {
            let read = crate::outline::read_file(file.path()).expect("读得到");
            crate::outline::Tree::from_bytes(&read.bytes, read.truncated)
        }));
        let hwnd = HWND(std::ptr::null_mut());
        refresh_outline(&mut run);
        assert!(
            with_cell(|c| c
                .state
                .as_ref()
                .and_then(|s| s.outline.as_ref())
                .is_some()),
            "前置：镜像先有内容"
        );
        // 模拟「尺寸变了，但镜像还是旧尺寸算的」：清镜像 + 越界的滚动位置。
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.outline = None;
            }
        });
        run.outline.as_mut().unwrap().scroll = 10_000;
        refresh_after_resize(hwnd, &mut run);
        assert!(
            with_cell(|c| c
                .state
                .as_ref()
                .and_then(|s| s.outline.as_ref())
                .is_some()),
            "尺寸变化后必须重建大纲镜像（否则侧栏停在旧高度）"
        );
        assert!(
            run.outline.as_ref().unwrap().scroll < 10_000,
            "重算时必须夹紧越界的滚动位置 —— 这条同时证明 refresh_outline 真的跑了"
        );
        drop(gate);
    }
}


// ── P7：搜索 / 替换（SPEC §6.4 / FR-3.1·3.2·3.4·3.6）────────────────────────
//
// # 一条路径，五步
//
// ```text
// ① Ctrl+F / Ctrl+H  → open_search：建 SearchState → 开条 → 状态栏
// ② 每次按键/选项变   → restart_search：第 3 层重起（后台线程），第 1/2 层按需重算
// ③ 每轮消息间隙      → poll_search：进度写状态栏（`搜索中 42% (1,234 处)`）
// ④ Enter / Shift+Enter / F3 → goto_hit：在 hits 里挑一处，选区高亮 + 滚动
// ⑤ Ctrl+Enter / Alt+Enter   → replace_one / replace_all（一个撤销单元）
// ```
//
// # 第 1 / 2 / 3 层各自什么时候跑
//
// | 层 | 时机 | 谁调 |
// |---|---|---|
// | 1（可见区） | 每次按键 + 每次滚动之后 | `update_search_visible`（由 `refollow` / `apply_scroll` 调） |
// | 2（一屏） | 按键之后要「就近跳一处」时 | `goto_hit` 的回退路径 |
// | 3（全文件） | 每次模式/选项变化 | `restart_search`（后台线程） |
//
// 第 1 层的命中用来做**即时反馈**（状态栏的 `本屏 N 处`），第 2 层用来「就近
// 找下一处」（全文件结果还没到、或者用户就在附近编辑时），第 3 层用来「共 N 处」
// 与后面所有跳转。

/// `Ctrl+F` / `Ctrl+H`：打开搜索条。
///
/// # 已经是同一模式时「重新聚焦」而不是「重置」
///
/// 用户按第二次 `Ctrl+F` 时想的是「回到搜索框」，不是「把上次搜的东西清掉」——
/// 所以已经开着就只重画一次（不清内容）。但**从查找条按 `Ctrl+H`** 要升级成
/// 替换条（保留已输入的模式），这是唯一需要改模式的情形。
fn open_search(hwnd: HWND, run: &mut WindowRun, replace: bool) {
    // **批次 1.1**：搜索的对象是**当前文档**。
    if run
        .documents
        .active()
        .is_none_or(|b| b.doc().is_none())
    {
        // 没有文档（打开失败 / 二进制档）：明确说一句，而不是静默无效。
        set_save_status(Some("没有可搜索的文档".into()));
        invalidate(hwnd, DirtyRegion::status_only());
        return;
    }
    let existing = match run.search.as_mut() {
        Some(st) => {
            // 已经在跑了：`Ctrl+F` 只重画；`Ctrl+H` 升级成替换条并重新起任务
            // （选项没变，所以那股后台任务其实可以留着 —— 内容与选项都没动，
            // 命中集仍然有效）。
            if replace {
                // **C06**：原地升级。旧的「重建 Panel + 逐字节搬 find」会丢掉
                // CJK（`from_utf8(&[b])` 对多字节字符返回 Err）以及「仅选区」等选项。
                st.panel.upgrade_to_replace();
            }
            true
        }
        None => false,
    };
    if !existing {
        // **0.5**：新会话拍一次选区快照（「仅在选区」的范围来源）。
        //
        // # 为什么在这里拍，而不是每次 `restart_search` 时拍
        //
        // `restart_search` 在**每次按键**后都会跑。若在那儿拍快照，范围就会跟着
        // 「上一次按键之后的光标位置」漂 —— 而 `goto_hit` 会把光标移到命中处，
        // 于是「仅在选区」的范围会缩成那一处命中。见 `SearchState::snapshot` 的注释。
        //
        // 选区取 `Editor::caret.selection()`（`caret` 是 pub 字段，与
        // `update_status_position` 里同一个读法）；文档长度取 `Document::len()`。
        // 两者都是 O(1)，不在打开路径上（`Ctrl+F` 是用户按的）。
        let snapshot = match run.documents.active_mut() {
            Some(buf) => match (buf.editing.as_ref(), buf.opened.doc.as_mut()) {
                (Some(ed), Some(doc)) => {
                    crate::search_panel::range::Snapshot::new(ed.editor.caret.selection(), doc.len())
                }
                // 没有编辑器（打开失败 / 二进制档）：空快照 —— `resolve` 会给出
                // `Degraded(NoSelection)`，状态栏照实说。
                _ => crate::search_panel::range::Snapshot::new(None, 0),
            },
            None => crate::search_panel::range::Snapshot::new(None, 0),
        };
        let mut st = SearchState::new(replace, snapshot);
        // **D09**：有选区时用选区预填 Ctrl+F；否则沿用上一次查询（若有）。
        if let Some(seed) = selected_text_one_line(run) {
            for ch in seed.chars() {
                st.panel.push(ch);
            }
        } else if let Some(last) = run.last_search.clone() {
            st.panel = last;
            if replace {
                st.panel.upgrade_to_replace();
            }
        }
        // **P4**：新搜索默认值 —— 只影响**之后打开**的搜索条。
        st.panel.set_defaults(crate::search_panel::defaults());
        run.search = Some(st);
    }
    note_search(run, true);
    invalidate(hwnd, DirtyRegion::body_and_status());
    // 一开条就起第 3 层（模式为空时它会立刻报「请输入」，不起线程）。
    restart_search(hwnd, run);
}

/// **D09**：`F3` —— 搜索条开着就跳下一处；关着就用上一次查询重开并跳一处。
fn repeat_search(hwnd: HWND, run: &mut WindowRun) {
    if run.search.is_some() {
        search_action(hwnd, run, crate::search_panel::Action::Next);
        return;
    }
    if run.last_search.is_none() {
        set_save_status(Some("没有上一次搜索".into()));
        invalidate(hwnd, DirtyRegion::status_only());
        return;
    }
    open_search(hwnd, run, false);
    goto_hit(hwnd, run, true);
}

/// 打开 / 关闭搜索条（**唯一的写入点**：`WindowRun::search` 与 `AppState`
/// 的两处状态一起改 —— 与 `note_close_prompt` 同一纪律）。
fn note_search(run: &mut WindowRun, open: bool) {
    let bar = if open {
        run.search
            .as_ref()
            .map(|st| SearchBar {
                panel: st.panel.clone(),
                display: view::to_wide(&st.panel.title()),
            })
    } else {
        None
    };
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.search_bar = bar;
            s.pending = DirtyRegion::body_and_status();
        }
    });
}

/// 关掉搜索条：取消后台任务、清掉结果、回正文。
///
/// # 为什么要 `cancel` 而不是直接 `drop`
///
/// `SearchJob::drop` 会取消并 join —— 那会在**主线程**上等一个最长 1 MiB 的
/// 窗口扫描（约 0.3 ms，可接受）。但显式 `cancel` 让「先置标志再 drop」的
/// 意图可读，也让将来改成「不 join」时不必改调用点。
fn close_search(hwnd: HWND, run: &mut WindowRun) {
    if let Some(mut st) = run.search.take() {
        // **D09**：留下查询与选项，供 F3 / 下一次 Ctrl+F 重用。
        run.last_search = Some(st.panel.clone());
        if let Some(job) = st.job.take() {
            job.cancel();
        }
    }
    note_search(run, false);
    invalidate(hwnd, DirtyRegion::body_and_status());
}

/// 搜索条收一个字符。
fn search_char(hwnd: HWND, run: &mut WindowRun, ch: char) {
    let changed = match run.search.as_mut() {
        Some(st) => st.panel.push(ch),
        None => false,
    };
    if changed {
        after_panel_edit(hwnd, run);
    }
}

/// 搜索条退格。
fn search_backspace(hwnd: HWND, run: &mut WindowRun) {
    let changed = match run.search.as_mut() {
        Some(st) => st.panel.backspace(),
        None => false,
    };
    if changed {
        after_panel_edit(hwnd, run);
    }
}

/// 面板内容/选项变了之后：重画条 + 重起第 3 层 + 刷状态栏。
///
/// # 为什么每次按键都重起全文搜索
///
/// 因为「查什么」变了，旧结果全部失效。重起的代价是**一次窗口扫描**（1 MiB，
/// 0.3 ms）—— 而界面不必等它：`restart_search` 只是取消旧任务、起新线程、
/// 立刻返回。用户打字时第 3 层永远在「追」最新那个模式，而第 1 层（可见区）
/// 是同步的，所以屏幕上永远有即时反馈。
fn after_panel_edit(hwnd: HWND, run: &mut WindowRun) {
    if let Some(bar) = with_cell(|c| {
        c.state
            .as_mut()
            .and_then(|s| s.search_bar.as_mut())
            .map(|b| {
                if let Some(st) = run.search.as_ref() {
                    b.panel = st.panel.clone();
                }
                b.refresh();
            })
    }) {
        let _ = bar;
    }
    restart_search(hwnd, run);
    invalidate(hwnd, DirtyRegion::body_and_status());
}

/// 重起第 3 层（全文件搜索）。
///
/// # 为什么要 `SearchSource::capture`
///
/// 后台线程不能持有 `Document`（主线程要拿它画屏幕）。`capture` 拍一份
/// 「片段序列 + 两条只读通道」的快照，代价 = 拷一份修改缓冲（**不是文件大小**）。
/// 1 GiB 未编辑的文档上它是**零字节**（修改缓冲为空）。
///
/// # 模式非法时不起线程
///
/// 空模式 / 正则元字符都不该跑一遍全文 —— 那会让「按了一个 `(` 然后 2 秒 CPU
/// 满载」变成用户能感觉到的事。状态栏会显示 `PatternError::message()`。
fn restart_search(hwnd: HWND, run: &mut WindowRun) {
    let Some(st) = run.search.as_mut() else {
        return;
    };
    // 旧任务先取消（它可能还在跑）。
    if let Some(job) = st.job.take() {
        job.cancel();
    }
    st.hits.clear();
    st.complete = false;
    st.truncated = false;
    st.hit_count = 0;
    st.current = None;

    // 先校验模式合法（空模式 / 元字符非法）。**这一步的返回值不用**，但必须走：
    // `Panel::ranged_pattern` 内部是 `self.pattern().unwrap()` —— 它在模式非法时会
    // panic。所以「校验」与「取范围模式」是两次调用，而 boot 这次调用的唯一职责
    // 就是在非法时提前 `return`，别让下一次调用撞上 `unwrap`。
    if st.panel.pattern().is_err() {
        // 模式非法：没有可跳的，状态栏显示错误（`panel.status` 会给我们那句字）。
        refresh_search_status(hwnd, run);
        return;
    }
    // **批次 1.1**：第 3 层扫的是**当前文档**。`run.search` 仍在窗口这一侧
    // （见 `WindowRun::search` 的字段文档：每个标签一个搜索会话是 1.2 的决定）。
    let Some(buf) = run.documents.active_mut() else {
        return;
    };
    let Some(doc) = buf.opened.doc.as_mut() else {
        return;
    };
    // **0.5**：「仅在选区」的范围解析（`range::resolve` 的三条规则，可单测）。
    //
    // # 为什么范围**同时**要 influence 两件事（模式与数据源）
    //
    // `Pattern` 上钉着 `<起><止>` 前缀（`Pattern::clamped`），它让第 1/2 层
    // （可见区 / 一屏）也在范围内判命中；`SearchSource::with_range` 让第 3 层
    // （全文件流式）只在范围内扫。只做其中之一会出现「本屏报 3 处、全文件报 300 处」
    // 这种自相矛盾的数字 —— 而两个数字都在状态栏上。
    //
    // # 降级原因写回面板（不是写进 `SearchState` 的另一个字段）
    //
    // 状态栏那一行由 `panel.status` 拼；`set_degrade(None)` 在开关关着时自动清空，
    // 所以「关掉开关后还挂着一句过时的『没有选区』」不会发生（见 `set_degrade` 文档）。
    let doc_len = doc.len();
    let choice = st.panel.choice(&st.snapshot, doc_len);
    st.panel.set_degrade(match choice {
        crate::search_panel::range::Choice::Degraded(d) => Some(d),
        _ => None,
    });
    let pattern = st.panel.ranged_pattern(&st.snapshot, doc_len);
    let source = match choice {
        crate::search_panel::range::Choice::Selection(start, end) => {
            projectdocs_core::SearchSource::with_range(doc, start, end)
        }
        // 全文档与降级都是「扫全文」：降级只是界面上多一句话，扫描行为与没开开关相同。
        crate::search_panel::range::Choice::WholeDocument
        | crate::search_panel::range::Choice::Degraded(_) => projectdocs_core::SearchSource::capture(doc),
    };
    st.job = Some(projectdocs_core::SearchJob::spawn_with_max_hits(
        source,
        pattern,
        crate::search_panel::max_hits(),
    ));
    refresh_search_status(hwnd, run);
}

/// 主线程的消息间隙：把第 3 层的进度写进状态栏，跑完就收结果。
///
/// 返回 `true` 表示这一次真的改了什么（诊断用；与 `poll_save` 同一形状）。
///
/// # 只在**文字变了**的时候重画
///
/// `搜索中 42%` → `搜索中 43%` 是每 0.3 ms 一次的事，若每次都整窗失效，
/// 状态栏会以 3000 Hz 重画。判据是「要显示的那句字变了没有」—— 百分比本身
/// 就是粗粒度的，所以一秒钟大约变几十次，而不是几千次。
pub fn poll_search(hwnd: HWND, run: &mut WindowRun) -> bool {
    let Some(st) = run.search.as_mut() else {
        return false;
    };
    let Some(job) = st.job.as_ref() else {
        return false;
    };
    if !job.is_done() {
        return refresh_search_status(hwnd, run);
    }
    // ── 完成：取走结果（`take` 之后 `Drop` 不再 join，线程已经结束了）──
    let job = st.job.take().expect("上面刚判断过");
    let outcome = job.take_finished();
    if let Some(out) = outcome {
        st.hits = out.hits;
        st.hit_count = out.hit_count.max(st.hits.len() as u64);
        st.complete = out.complete;
        st.truncated = out.truncated;
        // 截断时状态栏要如实说 —— 「共 1,234 处」而其实有两千万处是骗人。
        if out.truncated {
            st.hits.shrink_to_fit();
        }
    }
    refresh_search_status(hwnd, run);
    true
}

/// `Esc`：取消正在跑的全文件搜索（保留已找到的命中）。
///
/// 返回 `true` 表示真的取消了什么（`false` = 没有搜索在跑，`Esc` 应当关闭条）。
fn cancel_search(hwnd: HWND, run: &mut WindowRun) -> bool {
    let Some(st) = run.search.as_mut() else {
        return false;
    };
    let Some(job) = st.job.take() else {
        return false;
    };
    job.cancel();
    // `take_finished` 在「已取消」时也会成功 —— 拿回已完成的那部分。
    if let Some(out) = job.take_finished() {
        st.hits = out.hits;
        st.hit_count = out.hit_count.max(st.hits.len() as u64);
        st.complete = false;
        st.truncated = out.truncated;
    }
    refresh_search_status(hwnd, run);
    invalidate(hwnd, DirtyRegion::status_only());
    true
}

/// 搜索条的键盘动作。
fn search_action(hwnd: HWND, run: &mut WindowRun, action: crate::search_panel::Action) {
    use crate::search_panel::Action;
    match action {
        Action::Escape => {
            // 先取消（若在跑），再关 —— 两次 `Esc` 的语义见 `search_panel` 的模块文档。
            if !cancel_search(hwnd, run) {
                close_search(hwnd, run);
            }
        }
        Action::Next => goto_hit(hwnd, run, true),
        Action::Previous => goto_hit(hwnd, run, false),
        Action::ReplaceOne => replace_current(hwnd, run),
        Action::ReplaceAll => replace_all(hwnd, run),
        // **阶段四 2.2**：全量替换预览（`Alt+P`）。
        Action::PreviewDiff => open_replace_preview(hwnd, run),
        Action::ToggleCase | Action::ToggleWord | Action::ToggleRegex => {
            let changed = match run.search.as_mut() {
                Some(st) => {
                    match action {
                        Action::ToggleCase => {
                            st.panel.toggle_case();
                        }
                        Action::ToggleWord => {
                            st.panel.toggle_word();
                        }
                        _ => {
                            st.panel.toggle_regex();
                        }
                    }
                    true
                }
                None => false,
            };
            if changed {
                after_panel_edit(hwnd, run);
            }
        }
        // **批次 0.5**：「仅在选区」（`Alt+R`，FR-3.5）的**最小接线**。
        //
        // # 为什么它先只到这里，而不是一次接完
        //
        // 完整的 `Alt+R` 行为要三件事：把开关落进面板、让搜索条按选区**重解析**
        // 范围（`range::resolve` + 降级原因写进 `SearchState`）、以及重起搜索。
        // 那 25 行接线按分工归批次 0.2 的 `app.rs` 改动（与 `ToggleSelection`
        // 在 `search_panel.rs` 里一起落地）。本提交的职责只是让 `Action`
        // 枚举与 `match` **重新穷尽**：`search_panel.rs` 加了 `ToggleSelection`
        // 而 `app.rs` 还没接时，`cargo build` 是红的 —— 那会挡住后面所有批次。
        //
        // 所以这里先做「开关翻转 + 面板刷新」这一半：它是**确定的、可测的**，
        // 而「重解析范围」明确留给 0.2。加一个虚假的 `_ => {}` 通配分支会更糟：
        // 那会让「将来再加一个 Action 忘了接」变成静默失败，而这正是本项目
        // 反复强调要避免的那类缺陷。
        Action::ToggleSelection => {
            let changed = match run.search.as_mut() {
                Some(st) => {
                    st.panel.toggle_only_selection();
                    true
                }
                None => false,
            };
            if changed {
                after_panel_edit(hwnd, run);
            }
        }
        Action::SwitchField => {
            let changed = match run.search.as_mut() {
                Some(st) => st.panel.tab(),
                None => false,
            };
            if changed {
                if let Some(bar) = with_cell(|c| {
                    c.state
                        .as_mut()
                        .and_then(|s| s.search_bar.as_mut())
                        .map(|b| {
                            if let Some(st) = run.search.as_ref() {
                                b.panel = st.panel.clone();
                            }
                            b.refresh();
                        })
                }) {
                    let _ = bar;
                }
                invalidate(hwnd, DirtyRegion::body_only());
            }
        }
        Action::Swallow => {}
    }
}

/// 跳一处命中：**选区高亮** + 滚动到可见。
///
/// # 三层在这里汇合（顺序有讲究）
///
/// 1. 有全文件结果（`hits` 非空）→ 在它里面挑（`core::search::pick`）；
/// 2. 没有（还在跑 / 模式刚变）→ 用**第 2 层** `search_around` 就近找一处；
/// 3. 连附近都没有 → 状态栏说「无结果」（不静默）。
///
/// 「有全文件结果就只用它」而不是「两层混着挑」：混着来会让「下一处」的顺序
/// 依赖后台线程跑到哪了 —— 用户按两次 `Enter` 可能得到同一处（一次来自附近、
/// 一次来自全文）。所以第 2 层只在**没有**全文结果时当兜底。
fn goto_hit(hwnd: HWND, run: &mut WindowRun, forward: bool) {
    let Some(st) = run.search.as_ref() else {
        return;
    };
    let target = {
        // **批次 1.1**：光标与文档都取自**当前缓冲**。
        let mut active = run.documents.active_mut();
        let caret = active
            .as_ref()
            .and_then(|b| b.editing.as_ref())
            .map(|e| e.editor.offset())
            .unwrap_or(0);
        match projectdocs_core::pick(&st.hits, caret, forward, true) {
            Some(h) => Some((
                h.offset,
                h.len,
                st.hits.iter().position(|x| x.offset == h.offset),
            )),
            None => {
                // 第 2 层兜底：光标附近。模式非法或没有文档时**返回 `None`**
                // （而不是 `?` —— 本函数要负责把「无结果」说给用户听）。
                let nearby = match (active.as_mut().and_then(|b| b.doc_mut()), st.snapshot.doc_len) {
                    (Some(doc), _) => {
                        // **C07**：兜底也要用**夹过范围**的模式；否则「仅选区」
                        // 在全文结果还没到时会把光标附近选区外的命中跳出来。
                        let pattern = st
                            .panel
                            .ranged_pattern(&st.snapshot, doc.len());
                        projectdocs_core::search_around(doc, &pattern, caret)
                    }
                    _ => Vec::new(),
                };
                projectdocs_core::pick(&nearby, caret, forward, true)
                    .map(|h| (h.offset, h.len, None))
            }
        }
    };
    let Some((offset, len, index)) = target else {
        // 没有可跳的：状态栏说「无结果」（而不是让 `Enter` 看起来没反应）。
        set_save_status(Some("无结果".into()));
        update_status_position(hwnd, run);
        invalidate(hwnd, DirtyRegion::status_only());
        return;
    };
    if let Some(st) = run.search.as_mut() {
        st.current = index;
    }
    // ① 选区高亮（复用 `caret::Caret` 的选区与 `view` 的选区底色）。
    if let Some(ed) = run
        .documents
        .active_mut()
        .and_then(|b| b.editing.as_mut())
    {
        ed.editor.caret = crate::caret::Caret {
            anchor: offset,
            head: offset + u64::from(len),
            goal: None,
        };
    }
    // ② 滚动到可见 + 重排 + 状态栏。走 `refollow` —— 它是「光标之后的一切」的
    //    唯一实现（选区矩形、滚动、位置段都在里面）。
    refollow(hwnd, run, 0);
}

/// `Ctrl+Enter`：替换**当前**这处，然后跳到下一处。
fn replace_current(hwnd: HWND, run: &mut WindowRun) {
    let Some(st) = run.search.as_ref() else {
        return;
    };
    if !st.panel.is_replace_mode() {
        return;
    }
    let Some(index) = st.current else {
        // 还没跳到任何一处：先跳一处（这是「Ctrl+Enter 在没跳的时候」最合理的动作）。
        goto_hit(hwnd, run, true);
        return;
    };
    let Some(hit) = st.hits.get(index).copied() else {
        return;
    };
    let pattern = match st.panel.pattern() {
        Ok(p) => p,
        Err(e) => {
            set_save_status(Some(e.message()));
            invalidate(hwnd, DirtyRegion::status_only());
            return;
        }
    };
    let replacement = st.panel.replace_bytes().to_vec();
    // **批次 1.1**：替换写回的是**当前缓冲**的文档。
    let replace_result = match run
        .documents
        .active_mut()
        .and_then(|b| b.opened.doc.as_mut())
    {
        Some(doc) => Some(projectdocs_core::replace_hits_pattern(
            doc,
            &pattern,
            &[hit],
            &replacement,
        )),
        None => None,
    };
    let Some(result) = replace_result else {
        return;
    };
    match result {
        Ok(report) => {
            // **C04**：不要整场 `restart_search`。那会清空 hits/current，并把
            // 状态栏改成「搜索中」，既不会跳到下一处，也把「已替换」提示冲掉。
            // 这里从结果集里移除这一处，后面命中的偏移按替换的净长度平移，
            // 然后把光标/当前项推进到下一处。
            let delta = replacement.len() as i64 - i64::from(hit.len);
            let mut next = None;
            if let Some(st) = run.search.as_mut() {
                st.hits.remove(index);
                for h in st.hits.iter_mut().skip(index) {
                    h.offset = (h.offset as i64 + delta).max(0) as u64;
                }
                st.hit_count = st.hit_count.saturating_sub(1);
                next = if st.hits.is_empty() {
                    None
                } else {
                    Some(index.min(st.hits.len() - 1))
                };
                st.current = next;
            }
            if next.is_some() {
                goto_hit(hwnd, run, true);
            }
            // 状态必须最后写：`goto_hit` 会刷新「第 n/m 处」。
            set_save_status(Some(format!(
                "已替换 1 处（{} 字节）",
                report.len_delta + i64::from(hit.len)
            )));
            // 替换之后偏移变了：重算本屏命中数（不重起全文搜索）。
            update_search_visible(run);
            refollow(hwnd, run, 0);
        }
        Err(e) => {
            set_save_status(Some(format!("替换失败：{e}")));
            invalidate(hwnd, DirtyRegion::status_only());
        }
    }
}

/// `Alt+Enter`：**全部替换**（一个撤销单元）。
///
/// # 替换之前先给预览
///
/// FR-3.6 要求「预览差异」。最小实现是**在状态栏报「将替换 N 处」并列出前 K 处
/// 的前后片段**（`core::search::preview_replace`）。状态栏放不下 K 段，所以：
///
/// - 状态栏：`将替换 N 处`（执行之后变成 `已替换 N 处（可 Ctrl+Z 撤销）`）；
/// - `PDC_DEBUG_SEARCH=1` 时把前 5 处的前后片段打到 stderr（开发期验收用）。
///
/// 全量 diff 不做，如实标注在 `core::search::ReplacePreview::DIFF_NOTE`。
fn replace_all(hwnd: HWND, run: &mut WindowRun) {
    let Some(st) = run.search.as_ref() else {
        return;
    };
    if !st.panel.is_replace_mode() {
        return;
    }
    if st.job.is_some() {
        set_save_status(Some("搜索还在进行，等一下再全部替换".into()));
        invalidate(hwnd, DirtyRegion::status_only());
        return;
    }
    if st.hits.is_empty() {
        set_save_status(Some("无结果：没有可替换的命中".into()));
        invalidate(hwnd, DirtyRegion::status_only());
        return;
    }
    let replacement = st.panel.replace_bytes().to_vec();
    let hits = st.hits.clone();
    let truncated = st.truncated;
    let pattern = match st.panel.pattern() {
        Ok(p) => p,
        Err(e) => {
            set_save_status(Some(e.message()));
            invalidate(hwnd, DirtyRegion::status_only());
            return;
        }
    };
    // **批次 1.1**：全部替换写回的是**当前缓冲**的文档。
    //
    // 这一段刻意保持「一个 `&mut doc` 的作用域」：预览（读）与执行（写）必须落在
    // 同一个文档上，否则「预览说将替换 3 处、实际替换在另一个文件里」这种 bug
    // 就有了入口。`doc` 只在这里借出一次，两个动作都在这一个借用里完成。
    let replace_outcome = {
        let Some(doc) = run
            .documents
            .active_mut()
            .and_then(|b| b.opened.doc.as_mut())
        else {
            return;
        };

        // ① 预览（前 5 处）：开发期打到 stderr。
        if std::env::var("PDC_DEBUG_SEARCH").is_ok() {
            let pv = projectdocs_core::preview_replace(doc, &pattern, &hits, &replacement, 5);
            eprintln!("debug_search: {}", pv.summary(replacement.len()));
            for it in &pv.items {
                eprintln!("  @{} 「{}」→「{}」", it.hit.offset, it.matched, it.after_replace);
            }
        }

        // ② 执行（**一个**撤销单元，见 `core::search::replace_hits`）。
        projectdocs_core::replace_hits_pattern(doc, &pattern, &hits, &replacement)
    };
    match replace_outcome {
        Ok(report) => {
            let tail = if truncated {
                "（结果曾截断，只替换了已找到的部分）"
            } else {
                ""
            };
            set_save_status(Some(format!(
                "已替换 {} 处{tail}（Ctrl+Z 一次撤销）",
                report.replaced
            )));
            let total = doc_len(run);
            if let Some(ed) = run
                .documents
                .active_mut()
                .and_then(|b| b.editing.as_mut())
            {
                let at = hits.last().map(|h| h.offset).unwrap_or(0);
                ed.editor.caret = crate::caret::Caret::at(at.min(total));
            }
            restart_search(hwnd, run);
            refollow(hwnd, run, 0);
        }
        Err(e) => {
            set_save_status(Some(format!("替换失败：{e}")));
            invalidate(hwnd, DirtyRegion::status_only());
        }
    }
}

/// **阶段四 2.2**：`Alt+P` —— 把「全部替换会变成什么样」写成只读的 `*.diff` 标签页。
///
/// # 流程
///
/// ① 取当前替换条的 `hits` 与替换串（**同一份命中集**，不重新搜索）；
/// ② `core::preview_replace_diff` 按命中窗口生成真 hunk（不读全文）；
/// ③ `replace_preview::write_preview` 写成一份统一 diff 快照；
/// ④ `open_into_window(..., readonly=true, record_recent=false)` 打开它。
///
/// # 为什么先 `close_search`
///
/// 预览是一个**独立的只读标签**。搜索条属于「上一个文档的编辑会话」，带着它切到
/// 预览标签会让用户以为可以在预览里继续按 `Alt+Enter`（那会去替换预览文件 —— 而它
/// 是只读的）。所以打开预览之前先收起搜索条；`hits` / 替换串已经拷出来了。
///
/// # 没有可见差异时
///
/// 不写文件、不开标签，只在状态栏说「没有可见的行级差异」—— 一份空 diff 文件对用户
/// 没有价值，只会让 `.pdc-tmp` 多一个垃圾。
fn open_replace_preview(hwnd: HWND, run: &mut WindowRun) {
    let Some(st) = run.search.as_ref() else {
        return;
    };
    if !st.panel.is_replace_mode() {
        return;
    }
    if st.job.is_some() {
        set_save_status(Some("搜索还在进行，等一下再预览".into()));
        invalidate(hwnd, DirtyRegion::status_only());
        return;
    }
    if st.hits.is_empty() {
        set_save_status(Some("没有可预览的命中".into()));
        invalidate(hwnd, DirtyRegion::status_only());
        return;
    }
    let replacement = st.panel.replace_bytes().to_vec();
    let hits = st.hits.clone();
    let pattern = match st.panel.pattern() {
        Ok(p) => p,
        Err(e) => {
            set_save_status(Some(e.message()));
            invalidate(hwnd, DirtyRegion::status_only());
            return;
        }
    };
    let Some(path) = run.documents.active().map(|b| b.path().to_path_buf()) else {
        set_save_status(Some("当前没有可预览的文档".into()));
        invalidate(hwnd, DirtyRegion::status_only());
        return;
    };
    let diff = {
        let Some(doc) = run
            .documents
            .active_mut()
            .and_then(|b| b.opened.doc.as_mut())
        else {
            set_save_status(Some("当前文档还没打开".into()));
            invalidate(hwnd, DirtyRegion::status_only());
            return;
        };
        projectdocs_core::preview_replace_diff(doc, &pattern, &hits, &replacement, 3)
    };
    if diff.hunks.is_empty() {
        set_save_status(Some(format!(
            "替换预览：没有可见的行级差异（命中 {} 处）",
            hits.len()
        )));
        invalidate(hwnd, DirtyRegion::status_only());
        return;
    }
    let (old_label, new_label) = crate::replace_preview::labels(&path);
    let file = match crate::replace_preview::write_preview(&diff, &old_label, &new_label, &path) {
        Ok(p) => p,
        Err(e) => {
            set_save_status(Some(format!("替换预览写不出：{e}")));
            invalidate(hwnd, DirtyRegion::status_only());
            return;
        }
    };
    close_search(hwnd, run);
    let ok = open_into_window(
        hwnd,
        run,
        &file.to_string_lossy(),
        true,
        false,
        None,
        false,
    );
    let tail = if diff.truncated {
        format!("；输出截断：还有 {} 个 hunk 未显示", diff.omitted_hunks)
    } else {
        String::new()
    };
    if ok {
        set_save_status(Some(format!(
            "替换预览：{} 个 hunk（+{} −{}）{tail}",
            diff.hunks.len(),
            diff.added,
            diff.removed
        )));
    } else {
        set_save_status(Some(format!("预览文件打不开：{}", file.display())));
    }
    invalidate(hwnd, DirtyRegion::status_only());
}

/// 当前文档长度（`0` = 没有文档）。替换之后把光标夹回合法范围要用它。
fn doc_len(run: &WindowRun) -> u64 {
    run.documents.active().map(|b| b.len()).unwrap_or(0)
}

/// **C08**：搜索状态栏那一整句（含本屏命中数）。
fn search_status_text(st: &SearchState) -> String {
    let mut text = if st.truncated {
        match st.progress() {
            Some((n, _, true)) => format!("共 {} 处（已截断，只保留前 100 万处）", group_u64(n)),
            _ => st.panel.status(st.progress()),
        }
    } else {
        st.panel.status(st.progress())
    };
    // 本屏命中数是第 1 层的唯一产物，必须让用户看见；它是「当前这一屏有几处」，
    // 与全文命中数不是同一个量，所以用 `·` 分开说。
    if st.visible_hits > 0 {
        text.push_str(&format!(" · 本屏 {} 处", group_u64(st.visible_hits)));
    }
    text
}

/// 把搜索那一句写进状态栏（只在**文字变了**的时候重画）。
///
/// # 为什么占用 `save_status` 那个槽位
///
/// 状态栏的每个槽位各管一件事（P4b / P5 / P6 一路下来定下的纪律）：「搜索中
/// 42%」是**用户正在等待的状态**，与「保存中 42%」同类，比「UTF-8 · LF」重要。
/// 复用同一个字段而不是新开一个：两个过程不可能同时有意义（搜索时按 `Ctrl+S`
/// 会覆盖它，那时用户更关心保存）。
fn refresh_search_status(hwnd: HWND, run: &mut WindowRun) -> bool {
    let Some(st) = run.search.as_ref() else {
        return false;
    };
    let text = search_status_text(st);
    let changed = with_cell(|c| {
        let Some(s) = c.state.as_mut() else {
            return false;
        };
        if s.save_status.as_deref() == Some(text.as_str()) {
            return false;
        }
        s.save_status = Some(text);
        true
    });
    if changed {
        update_status_position(hwnd, run);
        invalidate(hwnd, DirtyRegion::status_only());
    }
    changed
}

/// 千分位分组（与 `search_panel` 里那个同口径；`app` 这边也要用一次）。
fn group_u64(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// **第 1 层**：把「本屏有几处命中」算出来（供状态栏即时反馈）。
///
/// # 为什么它不返回命中
///
/// 第 1 层的命中**不存**：它每帧都可能变（滚动、编辑），而存下来就要处理
/// 「什么时候失效」——那是第二套生命周期。这里只算**一个数字**给状态栏，
/// 真正的跳转由第 2/3 层负责。这也是「三层成本各不同」在代码里的样子：
/// 第 1 层只值一个计数器。
///
/// # 它必须极便宜
///
/// 它由 `refollow` / `apply_scroll` 调 —— 每次滚动一帧就来一次。范围是**视口**
/// （`grid.top_line ..= grid.last_line()`），上限 [`VISIBLE_CAP`]（1 MiB）。
/// 实测 26 行 ≈ 2 KiB 的内容上它是**几微秒**。
fn update_search_visible(run: &mut WindowRun) {
    let doc_len = run.documents.active().map(|b| b.len()).unwrap_or(0);
    let Some(st) = run.search.as_mut() else {
        return;
    };
    if st.job.is_some() {
        // 第 3 层在跑时状态栏显示进度，第 1 层的数字没人看 —— 省掉这次扫描。
        return;
    }
    if st.panel.pattern().is_err() {
        return;
    }
    // **C07**：可见层也用夹过范围的模式（见 `goto_hit` 的同一条注释）。
    let pattern = st.panel.ranged_pattern(&st.snapshot, doc_len);
    // **批次 1.1**：第 1 层扫的是**当前缓冲**的视口。
    let Some(doc) = run
        .documents
        .active_mut()
        .and_then(|b| b.opened.doc.as_mut())
    else {
        return;
    };
    // 视口的字节区间：顶行行首 ..= 末行行尾。
    let (top, bottom) = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| (s.viewport.top_line, s.viewport.top_line + s.viewport.page_rows as u64))
            .unwrap_or((0, 0))
    });
    let (Some(start), Some(end)) = (doc.offset_of_line(top), doc.offset_of_line(bottom)) else {
        return;
    };
    let hits = projectdocs_core::search_visible(doc, &pattern, start, end);
    st.visible_hits = hits.len() as u64;
}

/// 搜索条开着时，正文顶部那一条要画什么（`paint` 用）。
///
/// 优先级与 `close_prompt` / `backup_notice` / `prompt` 同一张表：关窗对话框 >
/// 备份提示 > 输入条 > **搜索条**。搜索条排最后是因为它是用户自己叫出来的、
/// 且最容易再叫一次（`Ctrl+F`）。
/// 搜索条开着时，正文顶部那一条要画什么（`paint` 用）。
///
/// 优先级与 `close_prompt` / `backup_notice` / `prompt` 同一张表：关窗对话框 >
/// 备份提示 > 输入条 > **搜索条**。搜索条排最后是因为它是用户自己叫出来的、
/// 且最容易再叫一次（`Ctrl+F`）。
///
/// 这里只读 `AppState::search_bar`（窗口过程那一侧的镜像）—— 搜索的结果集与
/// 后台任务不在这条链上，所以「画一帧」不碰任何搜索状态。



/// **阶段六批次 3**：面板 / 顶部通道的起点（客户区 y）。
///
/// modern 下是 `ChromeRects::body.top`（标题行 + 菜单栏 + 工具栏的高度）；
/// classic 下是 0（侧边栏 / 预览 / 快速打开从窗口顶起，与阶段六之前一致）。
fn chrome_body_top(hwnd: HWND) -> i32 {
    let _ = hwnd;
    with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| match s.chrome_mode {
                crate::chrome_mode::ChromeMode::Modern => s.chrome.body.top.max(0),
                crate::chrome_mode::ChromeMode::Classic => 0,
            })
            .unwrap_or(0)
    })
}

/// **阶段六批次 1（FR-8.11 / PLAN §1.6）**：正文可用高度（物理像素）。
///
/// # 它扣什么
///
/// `客户区高 − chrome 三行 − 状态栏` —— 三者都来自**同一个** `chrome::layout`。
/// 这是 `page_rows` 的唯一来源（`WM_SIZE`、`refollow`、`current_grid` 三处都调它）。
///
/// # 它修掉的那条既有偏差
///
/// 批次 1 之前这里是 `h − 状态栏`，而 `draw_frame` 又把正文下移了标签栏高度 ——
/// 于是「`page_rows` 以为能显示 N 行、实际只画得下 N-1 行」，`PageDown` 每次
/// 少走一行。`view.rs` 里那段注释如实记着这个取舍（「版本 A 多排一行」）。
///
/// chrome 变成三行之后那条偏差会放大到两三行，所以本批次把它改对：
/// **绘制与 `page_rows` 用同一份几何**（`chrome::layout` 算的那个 `body`）。
///
/// # 为什么 classic 下与昨天逐字节相同
///
/// `ChromeRows::NONE` 时 `chrome_h == 0`，于是 `body.top == 0`、
/// `body.height() == h − 状态栏` —— 与批次 1 之前那个表达式**完全相等**。
/// # 为什么它不收 `HWND`
///
/// 它只依赖「客户区宽高 + DPI + chrome 模式 + 状态栏高」四个数，而 `HWND` 在这里
/// 唯一的用途是取 DPI —— 那是调用方每次都已经握着的值（`scale`）。
fn body_height_for(w: i32, h: i32, scale: f32) -> i32 {
    let rows = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| s.chrome_mode.rows())
            .unwrap_or(crate::chrome::ChromeRows::NONE)
    });
    let rects = crate::chrome::layout(
        w,
        h,
        scale,
        rows,
        false,
        view::scaled_status_bar_height(scale),
    );
    rects.body.height()
}

/// 正文字体的实际像素度量：`(字宽, 行高, 行号槽宽)`。
///
/// # 数据来源：**GDI 实测**，不是猜（这是一条真 bug 的修复）
///
/// 过去这里写的是 `row_h = scale_px(LINE_HEIGHT, scale)` 与
/// `char_w = row_h * 0.55`，而绘制侧（`view::Geometry::measure`）用的是
/// `GetTextMetricsW` 的 `tmAveCharWidth` / `tmHeight`。造红实验打出来的实测差：
///
/// | 量 | 绘制（真实） | 本函数（旧） | 后果 |
/// |---|---:|---:|---|
/// | 字宽 | 8 | 11 | 命中列偏左 → 选区不贴文字 |
/// | 行号槽 | 100 | 88 | 正文左缘偏移 → 选不满一行 |
///
/// 现在整条换算的唯一来源是 [`view::body_metrics`] —— 它与绘制用的是同一支字体、
/// 同一台度量、同一行算式。
///
/// # 为什么**不**自己取 `CELL`（这条曾经让整个测试进程死锁）
///
/// 行号槽宽度取决于「当前行号有几位」，所以第一版在这里调 `with_cell` 去读
/// `viewport.top_line`。但本函数有一个调用点在
/// **`with_cell` 的闭包内部**（`refollow_with` 里的 `caret_pixel`）——
/// 而 `CELL` 是一把**不可重入**的 `std::sync::Mutex`，同一线程再取一次就是
/// **自我死锁**：`cargo test` 挂住十几分钟、CPU 占用 0.02 s、没有任何输出。
///
/// 所以把「行号到第几行」这件事交给**调用方**：它要么已经持有锁（那就顺手把
/// `top_line` 传进来），要么在锁外先取一次。见 [`metrics_global`] 与
/// [`metrics_for`]。
fn metrics_for(
    scale: f32,
    top_line: u64,
    rows_drawn: usize,
    show_line_numbers: bool,
) -> (i32, i32, i32) {
    view::body_metrics(scale, top_line, rows_drawn, show_line_numbers)
}

/// 在**锁外**取一次视口信息，再算度量。
///
/// 只允许在「当前线程没有持有 `CELL`」的地方调用 —— 见 [`metrics_for`] 的文档。
fn metrics_global(hwnd: HWND) -> (i32, i32, i32) {
    let scale = projectdocs_platform::dpi_scale(hwnd);
    let (top_line, rows_drawn, show_line_numbers) = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| (s.viewport.top_line, s.viewport.rows.len(), s.show_line_numbers))
            .unwrap_or((0, 0, true))
    });
    metrics_for(scale, top_line, rows_drawn, show_line_numbers)
}

/// [`metrics_global`] 的旧名字（绝大多数调用点在锁外，用这个更顺）。
fn metrics(hwnd: HWND) -> (i32, i32, i32) {
    metrics_global(hwnd)
}

/// 当前视口的网格（不看全局状态里的旧值，直接按窗口尺寸重算）。
fn current_grid(hwnd: HWND) -> crate::caret::Grid {
    let (w, h) = client_size(hwnd);
    let scale = projectdocs_platform::dpi_scale(hwnd);
    let (_, row_h, _) = metrics(hwnd);
    // **阶段六批次 1**：与 `WM_SIZE` / `refollow` 同一个正文高度来源。
    let body_h = body_height_for(w, h, scale);
    let top = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| s.viewport.top_line)
            .unwrap_or(0)
    });
    crate::caret::Grid {
        top_line: top,
        page_rows: crate::scroll::rows_for_height(body_h, row_h),
        columns: body_columns(hwnd, w),
    }
}

/// 光标在视口里的像素矩形（相对**正文区**左上角）。
///
/// `gutter` 由调用方给（与 `char_w` / `row_h` 同源，来自 [`metrics_for`]）——
/// **本函数绝不自己取 `CELL`**：它唯一的调用点在 `with_cell` 的闭包内部
/// （见 [`metrics_for`] 的文档里那条自我死锁的教训）。
fn caret_pixel(
    hwnd: HWND,
    doc: &mut Document,
    vp: &crate::scroll::Viewport,
    offset: u64,
    tail_line: Option<u64>,
    char_w: i32,
    row_h: i32,
    gutter: i32,
    x_offset: u32,
) -> Option<(i32, i32, i32, i32)> {
    let scale = projectdocs_platform::dpi_scale(hwnd);
    // **阶段四 1.1c**：光标位置走视觉行映射（`caret_rect` 的 Grid 版假设
    // 「一缓冲行 = 一屏幕行」，软换行之后不再成立）。不换行时两者逐值相同
    // （`unwrapped_visual_functions_match_the_buffer_line_versions` 钉住）。
    let mut src = crate::editor::DocSource::with_tail(doc, tail_line);
    let (x, y, w, h) = crate::caret::caret_rect_in(
        &mut src,
        &vp.rows,
        offset,
        char_w,
        row_h,
        vp.page_rows,
        vp.columns,
    )?;
    Some((
        gutter + view::scaled_text_left_pad(scale) + x - x_offset as i32 * char_w,
        view::scaled_text_top_pad(scale) + y,
        w,
        h,
    ))
}

/// 只重算「光标矩形 + 选区行」（不重排视口、不滚动）。
///
/// # 为什么需要它（首帧看不到光标）
///
/// 编辑器的创建被刻意放在首帧之后（T1 预算，见 `run_window` 的「P4b」一节），
/// 而 `caret_px` 只在 `refollow` / `apply_scroll` 里更新。于是「打开一个文件、
/// 什么都不按」时 `caret_px` 是 `None` —— 屏幕上没有光标。空文档尤其明显：
/// 用户看到的是一个没有任何落点的空白编辑面。
///
/// 本函数补的就是这一格：按**当前**视口算一次光标矩形，然后由调用方标脏。
/// 它不重排、不滚动、不读新的一屏字节（`caret_pixel` 只读光标所在那一行，
/// ≤ `ROW_READ`），所以放在打开路径的尾部不会改变 T1/T3 的量级。
///
/// 切换标签也走它：`rebuild_after_switch` 不重排（每个缓冲保留自己的视口），
/// 但光标必须换成新缓冲自己那个 —— 否则切过去之后屏幕上留着上一个文档的光标。
fn prime_caret(hwnd: HWND, run: &mut WindowRun) {
    let (char_w, row_h, gutter_w) = metrics(hwnd);
    let Some(buf) = run.documents.active_mut() else {
        return;
    };
    let (Some(doc), Some(ed)) = (buf.opened.doc.as_mut(), buf.editing.as_mut()) else {
        // 打开失败 / 二进制档：没有编辑面，也就不该有光标。
        with_cell(|c| {
            if let Some(s) = c.state.as_mut() {
                s.caret_px = None;
                s.extra_caret_px.clear();
            }
        });
        return;
    };
    let all_carets = ed.editor.all_carets();
    let primary = all_carets
        .first()
        .copied()
        .unwrap_or_else(|| crate::caret::Caret::at(0));
    let extra_offsets: Vec<crate::caret::Caret> = all_carets.iter().skip(1).copied().collect();
    // 文件尾虚拟空行：光标就在文件尾且文档以 EOL 结尾时，补一条可绘制行。
    // 行号来自光标（`caret_line`），不扫全文。
    let tail_line = if primary.head == doc.len() && crate::editor::document_ends_with_eol(doc) {
        ed.editor.caret_line(doc)
    } else {
        None
    };
    with_cell(|c| {
        let Some(s) = c.state.as_mut() else {
            return;
        };
        if let Some(tail) = tail_line {
            crate::scroll::ensure_editing_tail(&mut s.viewport.rows, doc.len(), tail);
        }
        s.caret_px = caret_pixel(
            hwnd,
            doc,
            &s.viewport,
            primary.head,
            tail_line,
            char_w,
            row_h,
            gutter_w,
            s.x_offset,
        );
        s.extra_caret_px.clear();
        for c in &extra_offsets {
            if let Some(px) = caret_pixel(
                hwnd,
                doc,
                &s.viewport,
                c.head,
                tail_line,
                char_w,
                row_h,
                gutter_w,
                s.x_offset,
            ) {
                s.extra_caret_px.push(px);
            }
        }
        s.pending = DirtyRegion::body_only();
    });
    // 首帧之后的第一份状态快照（崩溃报告里能看到「刚打开、还没按键」时的状态）。
    let doc_len = doc.len();
    let (rows_len, top_line, caret_visible) = with_cell(|c| {
        c.state
            .as_ref()
            .map(|s| (s.viewport.rows.len() as u64, s.viewport.top_line, s.caret_px.is_some()))
            .unwrap_or_default()
    });
    crate::crash::set_state(doc_len, primary.head, rows_len, top_line, caret_visible);
    crate::crash::breadcrumb3("prime_caret", primary.head, doc_len, rows_len);
}

/// 上次运行异常退出时，在状态栏提醒一次（详情在崩溃目录的 `latest-crash.log`）。
///
/// # 为什么只提醒、不弹模态框
///
/// 崩溃后的第一个画面应该是**用户要编辑的内容**，不是我们的对话框。状态栏那一格
/// 与只读拒绝提示共用（`AppState::notice`），第一次成功编辑就会被清掉；而完整
/// 报告已经落在 `%LOCALAPPDATA%\ProjectDocs\crash\` 下，**同时**打一行到 stderr
/// （命令行启动时能立刻看到路径）。
pub fn notice_previous_crash(hwnd: HWND) {
    let Some(path) = crate::crash::previous_crash() else {
        return;
    };
    eprintln!("editor: 上次运行未正常退出，崩溃报告：{}", path.display());
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.notice = Some("⚠ 上次异常退出（崩溃报告已保存）".to_string());
        }
    });
    // 异步标脏：这次提示发生在 T3 打点之前，同步 `UpdateWindow` 会把一次
    // 状态栏重画算进「启动到可输入」的预算里。
    invalidate_later(hwnd, DirtyRegion::status_only());
}

/// 重排一屏，返回新的已排版行。
///
/// # 参数为什么是**两个**坐标（`top_line` 与 `top_offset`）
///
/// `top_line` 是行号（`u64` 文档坐标），`top_offset` 是这一行行首的**字节偏移**。
/// 旧实现只传行号，然后在内部把它当成 `load_window` 的 `offset` —— 只有第 0 行
/// 碰巧对。1.1c 接软换行时一并修掉：滚动到第 N 行再编辑，重排必须从**那一行
/// 的那个字节**开始。
///
/// `top_seg` 是这一行折行后的第几段（不换行时恒 0）。
fn rebuild_viewport(
    doc: &mut Document,
    view: &mut TextView,
    top_line: u64,
    top_offset: u64,
    top_seg: u32,
    page_rows: usize,
    columns: u32,
    tail_line: Option<u64>,
) -> Option<Vec<projectdocs_text::RenderedRow>> {
    view.set_top_segment(top_seg);
    view.load_window(doc, top_offset, top_line, page_rows, columns, 0)
        .ok()?;
    let mut rows = view.rows().to_vec();
    // **空文档修复**：`TextView` 对空内容排 0 行是「读文件」的正确口径，但编辑面
    // 必须有一条空行，否则光标矩形算不出来、`draw_frame` 也会因 `caret_row <
    // rows.len()` 不成立而不画光标 —— 用户看到的就是「删完东西光标消失了」。
    crate::scroll::ensure_editing_line(&mut rows, top_line, top_offset);
    if let Some(tail) = tail_line {
        crate::scroll::ensure_editing_tail(&mut rows, doc.len(), tail);
    }
    Some(rows)
}

/// 状态栏位置段：`行 N, 列 M`（**1 基**），有选区时 `· 选中 K 字`。
///
/// # 为什么要读光标所在行与列，而不是视口顶行
///
/// R5 的「行 M」是**视口顶行**（滚动用）；P4b 之后用户关心的是「光标在哪」。
/// 两者是不同的量：按一下 `↓` 光标走一行、视口不动，状态栏必须变。
/// 列号用光标所在行的**屏幕列 + 1**（CJK 占 2，与屏幕上看到的列一致）。
fn update_status_position(hwnd: HWND, run: &mut WindowRun) {
    // **批次 1.1**：状态栏的「行 N, 列 M」报的是**当前文档**的光标位置。
    let Some(buf) = run.documents.active_mut() else {
        return;
    };
    let (Some(doc), Some(ed)) = (buf.opened.doc.as_mut(), buf.editing.as_mut()) else {
        return;
    };
    let offset = ed.editor.offset();
    let (char_w, _, _) = metrics(hwnd);
    let _ = char_w;
    let mut src = crate::editor::DocSource::new(doc);
    let Some(line) = src.line_of(offset) else {
        return;
    };
    let row = src.row_at(line);
    let rel = offset.saturating_sub(row.start.unwrap_or(offset)) as u32;
    // 列按**屏幕列**报：用户数的是「第几个字宽」的位置，不是第几个字节。
    let col = row.column_of_rel(rel);
    // **不要**在这里写 `行 ` 前缀：`view::render_status_fitted` 已经在位置段前面
    // 拼了 `" · 行 "`。P4b 的第一版又写了一次，状态栏显示成 `· 行 行 3, 列 15`
    // —— 多了两个字，把文件名挤成了 `…`（截图验收时抓到的）。
    // 这里只提供 `N, 列 M`，与 R5 的 `position_segment` 同口径。
    let mut text = format!(
        "{}, 列 {}",
        index_worker::grouped(line.saturating_add(1)),
        index_worker::grouped(u64::from(col).saturating_add(1)),
    );
    if let Some(len) = ed.editor.caret.selection().map(|(a, b)| b - a) {
        // 选区段：`· 选 K 字`（不是 `· 选中 K 字`，省 1 个码元）。
        //
        // # 它会挤掉描述段（这是有意的取舍）
        //
        // 状态栏在本机 200% 缩放下约 71 个码元。P4b 加进来的
        // `· 行 3, 列 15 · 选 28 字` 要 15 个，于是 `render_status_fitted`
        // 会先丢掉 `编码 · 换行`（P4b 新增的那一级），保住文件名、总行数、
        // 光标位置、选区字数。
        //
        // 为什么这个优先级是对的：光标位置与选区是**用户正在操作的量**，
        // 而 `UTF-8 · LF` 是打开文件时看一眼就够的属性 —— 它在
        // `render_status_full` 的完整版里仍然完整，也在 `--startuptime` 里。
        // `· 选中 K 字`（需求原文的措辞）。为了让它在本机 200% 缩放下不被
        // 状态栏右缘切掉，位置段本身已经压到最短（`行 3, 列 15` —— `N, 列 M`
        // 的长度由 `render_status_fitted` 的 `" · 行 "` 前缀决定，这里不重复）。
        text.push_str(&format!(
            " · 选中 {} 字",
            index_worker::grouped(count_chars(&mut src, len, ed.editor.caret.start()))
        ));
    }
    // **FR-2.3**：多光标个数。`选中 K 字` 报的是**主光标**的选区（多选区各自计数会
    // 让状态栏在每次按键时读 N 段），而 `N 个光标` 让用户知道还有哪些地方会一起改。
    let cursors = ed.editor.cursor_count();
    if cursors > 1 {
        text.push_str(&format!(" · {cursors} 个光标"));
    }
    let notice = with_cell(|c| c.state.as_ref().and_then(|s| s.notice.clone()));
    // 容量必须按**当前客户区宽度**重算，不能沿用 `status_parts.max_units` 里的旧值。
    // 启动路径上它是 0（`StatusParts` 的初值），只有 `WM_SIZE` 会填它 ——
    // 而编辑路径可能在 `WM_SIZE` 之前就跑到，那时用 0 去拼会把**所有段**截成空，
    // 状态栏整条空白（实测：首次编辑后状态栏消失）。
    let capacity = {
        let (w, _) = client_size(hwnd);
        view::status_capacity_units(w, projectdocs_platform::dpi_scale(hwnd))
    };
    // 有选区时**主动不填**描述段（`UTF-8 · 混合 (LF 主导)`）。
    //
    // # 为什么在这里做，而不是让 `render_status_fitted` 去降级
    //
    // 那个函数的降级链是「丢档位 → 丢文件名 → 硬截」，而容量是按**拉丁**码元
    // 反解的（0.49 系数）。`· 选中 28 字` 里的中文比拉丁宽一倍，估算因此认为
    // 放得下，`DrawTextW` 却用 `DT_END_ELLIPSIS` 把结尾切成 `· 选…`
    // （实测截图）。要么改容量公式（会撞坏 R7 的八段验收断言），要么由调用方
    // 在「多出来一段」时自己让位 —— 这里选后者。
    //
    // 取舍依据：光标位置与选区是**用户正在操作的量**，`UTF-8 · 混合 (LF 主导)`
    // 是打开时看一眼就够的属性；它在 `render_status_full`（`--startuptime`、
    // 单测）里仍然是完整的。
    let has_selection = ed.editor.has_selection();
    let save_status = with_cell(|c| c.state.as_ref().and_then(|s| s.save_status.clone()));
    with_cell(|c| {
        let Some(s) = c.state.as_mut() else {
            return;
        };
        s.status_parts.max_units = capacity.max(s.status_parts.max_units);
        s.position_text = Some(text.clone());
        // `parts` 只在**这一次拼接**时改，`s.status_parts` 自身保持完整 ——
        // 否则「有选区」或「一条提示」会把 `describe` 永久抹掉。
        let mut parts = s.status_parts.clone();
        // 提示替换**整个**位置段，但 `render_with_position` 会在它前面拼
        // `" · 行 "` —— 那条前缀对一条提示毫无意义，还会挤掉提示的后半句
        // （实测 `· 行 ⛔ 只读文档：不…`）。所以有提示时把位置段设为 `None`，
        // 把提示塞进 `describe` 那个更靠前的槽位。
        let pos = match &notice {
            Some(n) => {
                parts.describe = Some(n.clone());
                None
            }
            None => Some(text),
        };
        if has_selection {
            parts.describe = None;
        }
        // **P5**：保存状态优先占用描述槽位（与上面 `notice` 是同一条纪律：
        // 「用户正在等待的状态」比「UTF-8 · LF」重要）。
        //
        // 它排在 `notice` **之后**：一条「只读文档不能编辑」的提示是关于**刚才
        // 那一按键**的，而保存状态是关于一个更长过程的；先显示前者更符合
        // 「刚发生的事最重要」。两者都在 `render_status_fitted` 的降级链里
        // 属于「描述段」，放不下时先丢，不会挤掉文件名/行号/档位。
        if let Some(save) = &save_status {
            parts.describe = Some(save.clone());
        }
        // **E15**：悬停禁用菜单项时的原因说明优先级最高 —— 用户此刻正指着它。
        // 这里已经在 `with_cell` 的闭包里，直接读 `s.menu_hint`（不可再调 `with_cell`：
        // 那把锁不可重入，重入会当场自死锁）。
        if let Some(h) = s.menu_hint.clone() {
            parts.describe = Some(h);
        }
        s.status = parts.render_with_position(s.total_segment.as_deref(), pos.as_deref(), s.theme);
    });
}

/// 选区里有多少个**字符**（不是字节）—— 状态栏报「选中 K 字」。
///
/// 按一窗一窗读，所以「选中 1 GiB」也只会在读的时候花一窗。
fn count_chars(src: &mut crate::editor::DocSource<'_>, len: u64, start: u64) -> u64 {
    let bytes = crate::editor::read_span(src, start, start + len);
    // `chars()` 会把非法 UTF-8 当错误；用 `from_utf8_lossy` 得到「用户看到的字符数」
    // —— 与排版层替换 U+FFFD 的口径一致。
    String::from_utf8_lossy(&bytes).chars().count() as u64
}

/// 记住一条提示（只读文档拒绝编辑时用）。
fn set_notice(reason: &'static str) {
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            // 提示占用状态栏的**位置段**，所以它必须短：本机 200% 缩放下位置段
            // 只有约 30 个码元。`⛔ 只读文档，不能编辑` = 11 个，放得下。
            s.notice = Some(format!("⛔ {reason}"));
        }
    });
}

/// 清掉提示（下一次成功的编辑）。
fn clear_notice() {
    with_cell(|c| {
        if let Some(s) = c.state.as_mut() {
            s.notice = None;
        }
    });
}

/// 把选区写进剪贴板。返回是否真的写了东西。
///
/// # **绝不在启动路径上访问剪贴板**
///
/// `OpenClipboard` 会去问剪贴板的所有者窗口（一次跨进程的 `SendMessage`），
/// 在窗口刚建好、前台权还在移交时可能阻塞几十毫秒。所以它只在这里被调用 ——
/// 这个函数只在用户按了 `Ctrl+C` / `Ctrl+X` 时执行，启动路径一次都不会走到。
fn copy_selection_to_clipboard(doc: &mut Document, ed: &mut Editing) -> bool {
    // **FR-2.3**：多选区用 `selection_bytes_all`（单个选区时逐字节等价）。
    let Some(bytes) = ed.editor.selection_bytes_all(doc) else {
        return false;
    };
    crate::clipboard::set_text(&String::from_utf8_lossy(&bytes))
}

/// **D11**：当前光标所在整行的字节区间（含行尾；最后一行可以不含 EOL）。
fn current_line_range(doc: &mut Document, offset: u64) -> Option<(u64, u64)> {
    let line = doc.line_of_offset(offset)?;
    let start = doc.offset_of_line(line)?;
    let end = doc.offset_of_line(line + 1).unwrap_or_else(|| doc.len());
    Some((start, end.max(start)))
}

/// 没有选区时复制整行（含行尾）。
fn copy_line_to_clipboard(doc: &mut Document, ed: &Editing) -> bool {
    let Some((start, end)) = current_line_range(doc, ed.editor.offset()) else {
        return false;
    };
    let len = u32::try_from(end - start).unwrap_or(u32::MAX);
    let Ok(bytes) = doc.read_range(start, len) else {
        return false;
    };
    crate::clipboard::set_text(&String::from_utf8_lossy(&bytes))
}

/// 没有选区时剪切整行：复制成功才删，返回删掉的字节数。
fn cut_line_to_clipboard(doc: &mut Document, ed: &mut Editing) -> Option<u64> {
    if !copy_line_to_clipboard(doc, ed) {
        return None;
    }
    let (start, end) = current_line_range(doc, ed.editor.offset())?;
    doc.break_undo_batch();
    doc.delete(start, end).ok()?;
    doc.end_edit();
    ed.editor.caret = crate::caret::Caret::at(start.min(doc.len()));
    Some(end - start)
}

/// 读剪贴板文本（`None` = 剪贴板里没有文本 / 打不开）。
fn paste_from_clipboard() -> Option<Vec<u8>> {
    crate::clipboard::get_text().map(|s| s.into_bytes())
}






/// 从鼠标消息的 `lParam` 取出客户区坐标 `(x, y)`。
///
/// # 必须做**符号扩展**（这一条错过一次就会点偏很远）
///
/// `lParam` 里是两个 16 位有符号数（低字 x、高字 y）。若直接按无符号取低 16 位，
/// 负数会被读成 6553x —— 而鼠标移到客户区左上方（或多屏布局里主屏左侧的屏幕）
/// 时坐标**就是**负数。正确做法是先截到 `i16` 再 `as i32`，让符号位跟着走。
fn mouse_xy(lparam: LPARAM) -> (i32, i32) {
    let v = lparam.0 as u32;
    let x = (v & 0xFFFF) as u16 as i16 as i32;
    let y = ((v >> 16) & 0xFFFF) as u16 as i16 as i32;
    (x, y)
}

/// **批次 2.1**：把鼠标消息里的**屏幕**坐标转成客户区坐标。
///
/// # 为什么只有滚轮需要这一步
///
/// `WM_MOUSEWHEEL` 是**唯一**一条「`lParam` 给屏幕坐标」的鼠标消息（`WM_LBUTTONDOWN`
/// / `WM_MOUSEMOVE` 给的都是客户区坐标）。这一点 Win32 文档里写着，但两种坐标在
/// 单屏、窗口位于 (0,0) 且没有标题栏偏移时**恰好相同** —— 于是「忘了转换」
/// 在本机能跑，换一台机器（DPI 不同 / 窗口位置不同）就偏。
///
/// 所以这个函数只在 `WM_MOUSEWHEEL` 里出现一次，名字里带 `screen` 就是为了让
/// 下一个人不会把它当成另一个 `mouse_xy` 用在别处。
fn screen_to_client(hwnd: HWND, lparam: LPARAM) -> (i32, i32) {
    use windows::Win32::Foundation::POINT;
    let (x, y) = mouse_xy(lparam);
    let mut pt = POINT { x, y };
    // SAFETY: hwnd 有效；pt 是栈上值，调用期间有效。
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
    }
    (pt.x, pt.y)
}

/// **批次 2.1**：滚轮一次滚了几**行**（正 = 向下）。
///
/// 与 [`wheel_request`] 的区别：那个把格数折成 `ScrollRequest`（正文的三种粒度），
/// 这个只要一个整数（侧边栏只有「从第几行开始画」一种粒度）。
/// 小于一格（触控板）按符号算 1 —— 与 `wheel_request` 同一条处理。
fn wheel_lines(wparam: WPARAM) -> Option<i32> {
    let raw = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
    if raw == 0 {
        return None;
    }
    let lines = with_cell(|c| {
        c.state
            .as_mut()
            .map(|s| wheel_steps(raw, &mut s.wheel_accum))
            .unwrap_or(0)
    });
    (lines != 0).then_some(lines)
}

/// **D08**：点击次数 → 选区粒度（双击按词、三击按行）。
fn granularity_for_clicks(clicks: u8) -> crate::caret::Granularity {
    match clicks {
        2 => crate::caret::Granularity::Word,
        n if n >= 3 => crate::caret::Granularity::Line,
        _ => crate::caret::Granularity::Char,
    }
}

/// **E16**：全局键状态（转换进度条用；不依赖消息循环）。
const VK_SPACE: u16 = 0x20;
const VK_ESCAPE: u16 = 0x1B;
const VK_LBUTTON: u16 = 0x01;

/// **E16**：进度框的点击区（左半 = 暂停/继续，右半 = 取消）。返回 `true` = 暂停。
fn convert_mouse_action(hwnd: HWND, prev: &mut bool) -> Option<bool> {
    let now = key_down(VK_LBUTTON);
    if !now || *prev {
        *prev = now;
        return None;
    }
    *prev = now;
    let mut pt = windows::Win32::Foundation::POINT::default();
    // SAFETY: 只读全局光标位置；hwnd 有效时换算到客户区。
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt);
        let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
    }
    let (w, _) = client_size(hwnd);
    if pt.x >= 0 && pt.x < w {
        Some(pt.x < w / 2)
    } else {
        None
    }
}

fn key_down(vk: u16) -> bool {
    // SAFETY: GetAsyncKeyState 只读全局键盘状态，无前置条件。
    (unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(vk as i32) } as u16
        & 0x8000)
        != 0
}

/// 这次点击是第几次（1 = 单击、2 = 双击、3 = 三击）。
///
/// # 为什么自己数而不是靠 `CS_DBLCLKS`
///
/// `CS_DBLCLKS` 在窗口类注册时声明，它把第二次按下标成 `WM_LBUTTONDBLCLK`；
/// 三击它就管不了了。而需求要「双击选词、三击选行」，需要**三个**级别。
///
/// 自己数：记下上一次按下的时刻，与 `GetDoubleClickTime()` 比较 —— 这就是系统
/// 判定双击的同一套口径（所以手感一致）。计数放在全局里，因为 `wnd_proc` 是
/// 无状态的裸函数、拿不到 `WindowRun`。
fn click_count() -> u8 {
    use std::sync::atomic::{AtomicI64, AtomicU8, Ordering};
    static LAST_MS: AtomicI64 = AtomicI64::new(-100_000);
    static COUNT: AtomicU8 = AtomicU8::new(0);
    // SAFETY: `GetMessageTime` / `GetDoubleClickTime` 无前置条件，任何线程可调。
    let now = unsafe { windows::Win32::UI::WindowsAndMessaging::GetMessageTime() } as i64;
    let span = win_double_click_time() as i64;
    let last = LAST_MS.swap(now, Ordering::Relaxed);
    if now.saturating_sub(last) > span.max(1) {
        // 超时：重新从单击开始数。
        COUNT.store(1, Ordering::Relaxed);
        1
    } else {
        // 连击：1 → 2 → 3 → 回到 1（第四击当新一轮单击重新开始）。
        let n = (COUNT.load(Ordering::Relaxed) + 1).min(3);
        let n = if n == 0 { 1 } else { n };
        COUNT.store(n, Ordering::Relaxed);
        n
    }
}

/// `GetDoubleClickTime()`（毫秒）。
fn win_double_click_time() -> u32 {
    // SAFETY: 无前置条件。
    unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() }
}



/// 诊断日志（只有 `PDC_DEBUG_FILE` 设了才写）。
///
/// # 为什么写文件而不是 stderr
///
/// P4b 排查「只读文档按键后状态栏没变化」时踩的坑：`Start-Process
/// -RedirectStandardError` 的重定向线程会等子进程退出，而子进程在等窗口关闭 ——
/// 死锁，脚本挂十几分钟。写文件没有这个问题，而且截图脚本可以事后读它。
///
/// # 为什么热路径上不调它
///
/// `std::env::var` 每次都要查进程环境块，`OpenOptions::open` 是一次系统调用。
/// 一次按键 83 µs，两次系统调用就占掉可观的一部分 —— 所以编辑路径上**没有**
/// 常驻的 `dbg_log` 调用，需要时手动加、查完删（这是刻意的：留着就是给未来的
/// 自己一个「随手打日志」的口子，而这个口子会悄悄吃掉性能预算）。
#[allow(dead_code)]
pub fn dbg_log(msg: &str) {
    use std::io::Write;
    let Ok(path) = std::env::var("PDC_DEBUG_FILE") else {
        return;
    };
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(f, "{msg}");
    }
}








