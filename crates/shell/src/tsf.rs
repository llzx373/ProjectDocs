//! **输入法（TSF）接线**：让本窗口成为 **TSF 应用** —— 豆包输入法这类「只实现 TSF」的
//! 输入法才能把字写进来。
//!
//! # 为什么需要它（实测证据，不是推测）
//!
//! 本机（2026-11-30）用 `PDC_IME_LOG` + `research/gui-mode/drive-keys.ps1` 跑出来的
//! 三份日志，回答了「豆包输入法为什么打不进字」：
//!
//! | 输入法 | 日志里发生了什么 | 结论 |
//! |---|---|---|
//! | 微软拼音 | `WM_IME_STARTCOMPOSITION` → 若干 `WM_IME_NOTIFY` → **`WM_IME_CHAR`（你/好）** → `WM_CHAR` | CUAS 桥把 TSF 事件翻译成 IMM32 消息，本程序靠 `WM_CHAR` 收字 |
//! | 豆包输入法 | `WM_IME_STARTCOMPOSITION` ×N + `WM_IME_NOTIFY`，**再没有任何 `WM_IME_COMPOSITION`/`WM_IME_CHAR`**；按键是 `WM_KEYDOWN wparam=0xE5`（`VK_PROCESSKEY`） | 合成**开不起来**：它需要一个真正的文本存储来写 |
//! | 豆包输入法 | 退出时模块表里 `tsf-oime.dll=1 tsf-oime-core.dll=1` | 它**确实被注入**进了本进程 —— 不是「没加载」问题 |
//!
//! 也就是说：两个输入法都是 TSF 文本服务（注册表里只有 `CTF\TIP\{clsid}`，没有 IMM32 的
//! `Keyboard Layouts` 入口），微软拼音经 CUAS 桥能走通，豆包走不通。CUAS 是系统给
//! **非 TSF 应用**的兼容层，它对「需要完整文本存储语义」的输入法支持不全。
//!
//! **唯一可靠的修法**：自己当 TSF 应用 —— 建 `ITfThreadMgr` / `ITfDocumentMgr` /
//! `ITfContext`，并实现 `ITextStoreACP`（文本存储）。于是输入法**直接**往我们的存储里
//! 写合成串，不再经过 CUAS。
//!
//! # 本实现的形状：一个「只装合成串」的文本存储
//!
//! `ITextStoreACP` 的完整语义是「整篇文档都住在这个存储里」（ACP 是文档内的字符偏移）。
//! 本程序没有那样做，理由是本项目的**核心约束**：打开 1 GiB 文件是 O(1) 的，而
//! ACP 要求「从文档头开始数第几个 UTF-16 码元」—— 那正是本项目刻意避免的那类开销。
//!
//! 所以这里的存储只装**一段正在输入的合成串**（通常 0–20 个字）：
//!
//! ```text
//! 输入法视角                                本程序
//! ──────────────────────────────────────────────────────────────────────
//! ACP 0 ─────────── n（合成串本身）         crate::tsf::State::comp
//! GetSelection() → (n, n)                  合成串末尾（光标在合成串之后）
//! InsertTextAtSelection("ni") → [0,2)      合成串变成 "ni"
//! GetTextExt(0, 2) → 屏幕矩形              正文光标矩形（候选框因此贴住光标）
//! OnEndComposition                         把合成串交给 app → 走唯一的写路径进文档
//! ```
//!
//! **输入法不需要知道文档有多大**：它只读写合成串，上屏的那一刻我们才把文字交给
//! 文档（`ScrollOp::CommitText`）。这条取舍换来两件事：
//!
//! 1. 打开路径一个字节都不多读（`ACP` 与文件大小无关）；
//! 2. 合成串不进文档 → 不碰撤销栈、不弄脏文档、不需要 `ACP ↔ 字节偏移` 的映射。
//!
//! 代价：输入法的「上下文感知」（联网整句、联想）看不到光标前后的正文。对「能输入」
//! 这条验收标准没有影响，写在这里是为了让下一个人知道这是**已知取舍**，不是遗漏。
//!
//! # 回退（一条命令就能退回今天的行为）
//!
//! `PDC_IME=imm` → 不建 TSF 会话，走 CUAS（今天的路径，微软拼音可用）。
//! 初始化失败（拿不到 `TF_CreateThreadMgr`、`CreateContext` 报错……）也自动回退。
//! 回退不需要重启：`enabled()` 为假时 `filter_key` 直接返回「没吃掉」，按键照旧走
//! `WM_KEYDOWN`/`WM_CHAR`。
//!
//! # 为什么不把合成串画在文档里
//!
//! 真实编辑器（记事本、Word）把合成串插入缓冲区并加下划线。本项目的排版是「一屏
//! 26 行的行格子 + 软换行 + 折叠」合成的可见行表，往缓冲区里临时插入文字要动那条
//! 表与撤销栈 —— 那是「一次改两层」。本批次的做法是：合成串**画在光标位置**（一层
//! 覆盖绘制，见 `view::draw_composition`），上屏时才进文档。于是候选框位置正确、
//! 用户看得见自己在拼什么，而文档模型一行都没改。

use std::sync::Mutex;

/// 合成串的上限（UTF-16 码元）。超过就丢弃新的插入 —— 一段合成串不可能这么长，
/// 这是「输入法疯了也不会把内存吃光」的护栏。
pub const MAX_COMPOSITION: usize = 4096;

/// 跨线程可见的合成状态（只有数据，**没有** COM 指针 —— 于是它可以是 `Send + Sync`）。
pub struct State {
    /// 文档里**光标之前**的正文（UTF-16 码元，由 app 通过
    /// [`set_document_provider`] 提供，截到最近若干千码元）。
    ///
    /// # 为什么存储必须能回答「光标前是什么」
    ///
    /// 只装合成串的存储，对输入法来说就是一个**空文档**：`GetText([0,-1))` 永远返回空。
    /// 联网/整句输入的输入法（豆包就是这一类）通常先读上下文再决定怎么切词 ——
    /// 读到「什么都没有」时，它的行为完全可能是不合成（它的调用序列里确实有
    /// `GetText [0,-1) req=128`）。
    before: Vec<u16>,
    /// 文档里**光标之后**的正文（同上）。
    after: Vec<u16>,
    /// 合成串（UTF-16 码元；在 ACP 空间里位于
    /// `[before.len(), before.len() + comp.len())`）。
    comp: Vec<u16>,
    /// 合成串内的选区（ACP）。`(n, n)` = 光标在末尾、没有选中。
    sel: (i32, i32),
    /// 输入法已经决定上屏、但 app 还没取走的文本。
    committed: Option<String>,
    /// 状态版本号：每次合成串/选区变化 +1（app 用它决定要不要重画）。
    version: u64,
    /// 宿主窗口（`GetWnd` 与诊断用）。
    hwnd: isize,
    /// 「合成串变化」的通知目标（app 在 `paint` 时读；见 [`set_notify`]）。
    /// 这里只记一个**提示位**：`true` = 有一个尚未被 app 取走的变化。
    dirty: bool,
}

impl State {
    /// 合成串起点在 ACP 空间里的下标（= 光标前正文的长度）。
    fn comp_start(&self) -> i32 {
        self.before.len() as i32
    }

    /// ACP 空间总长（光标前正文 + 合成串 + 光标后正文）。
    fn acp_len(&self) -> usize {
        self.before.len() + self.comp.len() + self.after.len()
    }

    /// 把 ACP 区间切成实际文本（跨三段拼接：前文 / 合成串 / 后文）。
    fn acp_text(&self, start: i32, end: i32) -> Vec<u16> {
        // **负数 ACP 的约定**：输入法用 `-1` 表示「到末尾/从开头」。豆包实测就发
        // `GetText [0,-1) req=128`；如果照字面夹成 `[0,0)`，它读到的就是「这个文档
        // 是空的」—— 一个联网/整句输入法很可能因此不作合成。所以这里把负数解释成
        // 边界，而不是「夹到 0」。
        let len = self.acp_len() as i32;
        let start = if start < 0 { 0 } else { start };
        let end = if end < 0 { len } else { end };
        let (a, b) = clamp_range(start, end, len as usize);
        let mut out = Vec::with_capacity(b - a);
        let mut push = |src: &[u16], base: usize| {
            let from = a.saturating_sub(base);
            let to = b.saturating_sub(base);
            if from < to && from < src.len() {
                out.extend_from_slice(&src[from..to.min(src.len())]);
            }
        };
        push(&self.before, 0);
        push(&self.comp, self.before.len());
        push(&self.after, self.before.len() + self.comp.len());
        out
    }

    /// 把 ACP 区间压进合成串的**相对**坐标（越界部分夹到边界）。
    fn to_comp_range(&self, start: i32, end: i32) -> (usize, usize) {
        let base = self.before.len() as i32;
        clamp_range(start - base, end - base, self.comp.len())
    }

    const fn new() -> Self {
        Self {
            before: Vec::new(),
            after: Vec::new(),
            comp: Vec::new(),
            sel: (0, 0),
            committed: None,
            version: 0,
            hwnd: 0,
            dirty: false,
        }
    }
}

/// 全局状态。`Mutex` 的临界区里**只**碰这个结构体：绝不调 TSF、绝不进 app 的锁。
static STATE: Mutex<State> = Mutex::new(State::new());

/// 「TSF 会话已经建好」这个事实（`init` 成功后置位；只读热路径用）。
static ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 光标矩形提供者（**客户区**坐标）：`GetTextExt` 靠它把候选框贴到光标上。
///
/// 用函数指针而不是闭包：它只在 `init` 时设一次，且必须是 `Send + Sync`
/// （`GetTextExt` 可能在 TSF 的任意回调里被问到）。返回的是**客户区**坐标 ——
/// client → screen 那一步在 `text_ext` 里做（TSF 要屏幕坐标）。
static CARET: Mutex<Option<fn() -> Option<(i32, i32, i32, i32)>>> = Mutex::new(None);

/// 文档上下文提供者：返回 `(光标前的正文, 光标后的正文)`（UTF-16 码元）。
///
/// # 为什么要给输入法看正文
///
/// `ITextStoreACP` 里的 ACP 是**整个文档**的坐标；输入法读 `GetText([0,-1))` 时
/// 期待拿到光标附近的正文（用来做上下文联想、整句输入）。本编辑器的存储原来只有
/// 合成串，等于告诉输入法「这个文档是空的」。联网/整句输入法（豆包）的调用序列里
/// 确实有 `GetText [0,-1) req=128` —— 读到空就可能是它不作合成的原因之一。
///
/// 由 app 注册（它能读文档），存储只负责把两段拼进 ACP 空间。
static DOC: Mutex<Option<fn() -> Option<(Vec<u16>, Vec<u16>)>>> = Mutex::new(None);

/// 注册文档上下文提供者（app 在窗口建好之后调一次）。
///
/// 目前**还没有调用点**：存储侧的 ACP 空间已经按「光标前正文 + 合成串 + 光标后正文」
/// 改好了（见 [`State::acp_text`] / [`State::to_comp_range`]），接上它只差 app 侧一个
/// 「读光标附近字节」的入口。留成 `allow(dead_code)` 是为了让这一步有迹可循。
#[allow(dead_code)]
pub fn set_document_provider(f: fn() -> Option<(Vec<u16>, Vec<u16>)>) {
    if let Ok(mut slot) = DOC.lock() {
        *slot = Some(f);
    }
}

/// 把最新的光标前后正文拉进存储状态。
///
/// 每次输入法要锁（= 每次它准备读写）时刷新一次：既够新，又不必在绘制路径上干活。
/// 提供者返回 `None`（没有文档/没有光标）时保持上一次的快照 —— 合成过程中文档不会变，
/// 变的是合成串本身。
fn refresh_document() {
    // 实验开关 `doc`：即使 app 没提供上下文，也塞一段示例正文，用来单独验证
    // 「输入法在没有上下文时不肯合成」这条假设（见 `variant` 的表）。
    if variant("doc") {
        if let Ok(mut s) = STATE.lock() {
            if s.before.is_empty() {
                s.before = "这是一个用来测试输入法的示例文件，前面有一些中文正文。"
                    .encode_utf16()
                    .collect();
                s.after = "后面也有一点。".encode_utf16().collect();
            }
        }
    }
    let provider = DOC.lock().ok().and_then(|f| *f);
    let Some(provider) = provider else {
        return;
    };
    let Some((before, after)) = provider() else {
        return;
    };
    // 上限：只保留光标附近的这些码元。太长的上下文对输入法没用，却会让每次
    // `GetText` 都多拷一份。
    const KEEP: usize = 4096;
    let before = if before.len() > KEEP {
        before[before.len() - KEEP..].to_vec()
    } else {
        before
    };
    let after = if after.len() > KEEP {
        after[..KEEP].to_vec()
    } else {
        after
    };
    if let Ok(mut s) = STATE.lock() {
        s.before = before;
        s.after = after;
    }
}

/// 是否要启用 TSF（`PDC_IME=imm` 关闭）。
fn wanted() -> bool {
    match std::env::var("PDC_IME") {
        Ok(v) => !matches!(v.trim().to_ascii_lowercase().as_str(), "imm" | "0" | "off"),
        Err(_) => true,
    }
}

/// TSF 会话可用吗（`init` 成功之后恒为真）。
#[inline]
pub fn enabled() -> bool {
    ACTIVE.load(std::sync::atomic::Ordering::Relaxed)
}

/// **实验开关**（`PDC_TSF_VARIANT`）：给存储的几个答案换一种口径，用来定位
/// 「某个输入法为什么拿到光标位置就停下」。
///
/// # 为什么要有这个东西
///
/// 实测豆包（1.1.3.3）每按一键只做四件事：`GetStatus` → `GetActiveView` →
/// `GetTextExt` → `RequestLock(读)`，然后**什么都不写**。它到底卡在哪个答案上，
/// 光看日志分不出来 —— 只能把答案换掉再试一次：哪一种换法能让它开始合成，
/// 就说明它在意哪一个。
///
/// 取值（逗号分隔，可叠加）：
///
/// | 值 | 换的是什么 |
/// |---|---|
/// | `seed` | 空存储也报「有 1 个字符」（`GetEndACP`/`GetSelection`/`GetText` 一致地多一个空格），试「空文档不收字」这条 |
/// | `static` | `GetStatus` 报 `TS_SD_INPUTMODECOMPARTMENT`，试「它想要 compartment 式输入模式」这条 |
/// | `acp` | `GetACPFromPoint` 返回光标 ACP（而不是 `TS_E_NOLAYOUT`），试「它要按坐标查字符」这条 |
/// | `screen` | `GetTextExt` 返回整个客户区（而不是光标那一格），试「它要文档矩形」这条 |
///
/// 诊断开关，不在 `--help` 里；正常使用不需要设它。
pub fn variant(name: &str) -> bool {
    static RAW: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let raw = RAW.get_or_init(|| std::env::var("PDC_TSF_VARIANT").ok());
    match raw.as_deref() {
        Some(v) => v.split(',').any(|part| part.trim().eq_ignore_ascii_case(name)),
        None => false,
    }
}

/// 注册光标矩形提供者（app 在窗口建好之后调一次）。
pub fn set_caret_provider(f: fn() -> Option<(i32, i32, i32, i32)>) {    if let Ok(mut slot) = CARET.lock() {
        *slot = Some(f);
    }
}

/// 当前光标矩形（**屏幕**坐标）。没有提供者/光标不可见时 `None`。
///
/// 提供者给的是客户区坐标（`app::paint` 每帧写进 `AppState::caret_client` 的那份），
/// 这里补一次 `ClientToScreen` —— TSF 的 `GetTextExt` 要屏幕坐标。
fn caret_rect_screen() -> Option<(i32, i32, i32, i32)> {
    let provider = CARET.lock().ok().and_then(|f| *f)?;
    let (x, y, w, h) = provider()?;
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{HWND, POINT};
        use windows::Win32::Graphics::Gdi::ClientToScreen;
        let hwnd = HWND(STATE.lock().map(|s| s.hwnd).unwrap_or(0) as *mut core::ffi::c_void);
        if hwnd.0.is_null() {
            return Some((x, y, w, h));
        }
        let mut pt = POINT { x, y };
        // SAFETY: hwnd 是本线程的窗口；pt 是栈上结构。
        if unsafe { ClientToScreen(hwnd, &mut pt) }.as_bool() {
            return Some((pt.x, pt.y, w, h));
        }
    }
    Some((x, y, w, h))
}

/// 当前合成串（`None` = 没有正在合成的内容）。
///
/// 只在版本号变化时调用 —— 它要 clone 一次短字符串。
pub fn composition() -> Option<Vec<u16>> {
    STATE.lock().ok().and_then(|s| {
        if s.comp.is_empty() {
            None
        } else {
            Some(s.comp.clone())
        }
    })
}

/// 取走「已经决定上屏」的文本（`None` = 没有）。
///
/// # 为什么是「取走」而不是「读」
///
/// 上屏是一件事，只能发生一次。app 在消息间隙调它一次，插入文档；
/// 之后的调用拿到 `None`。
pub fn take_committed() -> Option<String> {
    STATE.lock().ok().and_then(|mut s| s.committed.take())
}

/// 合成串变化过吗（且还没被 app 取走）—— 让 app 少做一次 `composition()` 的 clone。
pub fn take_dirty() -> bool {
    STATE
        .lock()
        .map(|mut s| std::mem::replace(&mut s.dirty, false))
        .unwrap_or(false)
}

// ── 存储的纯逻辑（可单测；不碰 COM、不碰 Win32）─────────────────────────────

/// 把 ACP 区间夹进 `[0, len]` 并保证 `start <= end`。
///
/// 输入法给的 ACP 可能越界（它自己的合成记录与我们的存储短暂不同步时就会这样）。
/// 夹紧而不是报错：报错会让输入法把整段合成丢掉（用户看到「打不进去字」），
/// 而夹紧最坏也只是少一个字符。
pub fn clamp_range(start: i32, end: i32, len: usize) -> (usize, usize) {
    let len = len as i32;
    let s = start.clamp(0, len) as usize;
    let e = end.clamp(0, len) as usize;
    if s <= e {
        (s, e)
    } else {
        (e, s)
    }
}

/// 在合成串里做一次替换，返回 `(新合成串, 选区, TS_TEXTCHANGE 的三个数)`。
///
/// 纯函数：输入是旧串 + `[start, end)` + 要插入的新串，输出是替换后的串。
/// `ITextStoreACP::SetText` 与 `InsertTextAtSelection` 走**同一份**替换语义
/// （两者的差别只在「区间从哪来」），所以替换逻辑只有这一处。
pub fn replace_range(
    comp: &mut Vec<u16>,
    start: i32,
    end: i32,
    text: &[u16],
) -> (i32, i32, i32) {
    let (s, e) = clamp_range(start, end, comp.len());
    let inserted = text.len().min(MAX_COMPOSITION.saturating_sub(comp.len() - (e - s)));
    let text = &text[..inserted];
    comp.splice(s..e, text.iter().copied());
    let new_end = s + text.len();
    (s as i32, e as i32, new_end as i32)
}

#[cfg(test)]
mod tests;

// ── Win32 / COM ────────────────────────────────────────────────────────────

#[cfg(windows)]
mod win32 {
    use super::*;
    use windows::core::{implement, Interface, Ref, Result as WinResult, BOOL, GUID, HRESULT, PCWSTR, PWSTR};
    use windows::Win32::Foundation::{HWND, POINT, RECT, S_OK};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::TextServices::{
        ITextStoreACP, ITextStoreACP_Impl, ITextStoreACPSink, ITfContext,
        ITfContextOwnerCompositionSink, ITfContextOwnerCompositionSink_Impl, ITfContextView,
        ITfContextView_Impl, ITfDocumentMgr, ITfKeystrokeMgr, ITfRange, ITfSource, ITfThreadMgr,
        TS_RUNINFO, TS_RT_PLAIN, TS_SELECTION_ACP, TS_STATUS, TS_TEXTCHANGE, TS_VCOOKIE_NUL,
        TF_IAS_QUERYONLY, TEXT_STORE_LOCK_FLAGS,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

    thread_local! {
        /// 本线程的 TSF 会话（TSF 是**单线程套间**：所有对象只在这个线程上用）。
        static SESSION: std::cell::RefCell<Option<Session>> = const { std::cell::RefCell::new(None) };
        /// `ITextStoreACPSink`（由 TSF 在 `AdviseSink` 时给出）。
        static SINK: std::cell::RefCell<Option<ITextStoreACPSink>> = const { std::cell::RefCell::new(None) };
        /// 我们自己的 `ITfContextView`（`GetActiveView` 要还一个）。
        static VIEW: std::cell::RefCell<Option<ITfContextView>> = const { std::cell::RefCell::new(None) };
    }

    /// 一个活着的 TSF 会话：线程管理器 / 文档管理器 / 上下文 / 存储 / 按键管理器。
    ///
    /// 全部存活到进程退出（`Drop` 时 `Deactivate`）：本程序只有一个窗口，
    /// 建两次/销两次只会带来「上下文被 push 了两次」这类 bug。
    struct Session {
        mgr: ITfThreadMgr,
        doc: ITfDocumentMgr,
        ctx: ITfContext,
        keys: ITfKeystrokeMgr,
        #[allow(dead_code)]
        store: ITextStoreACP,
        /// `ITfThreadMgr::Activate` 返回的客户端 id —— **也是**写 compartment 要的 `tid`。
        tid: u32,
        cookie: u32,
        // 上一次 push 是否已经做过（`on_focus(true)` 幂等）。
        pushed: bool,
    }

    impl Drop for Session {
        fn drop(&mut self) {
            // SAFETY: 对象仍有效；`SetFocus(None)` 允许。
            unsafe {
                let _ = self.mgr.SetFocus(None::<&ITfDocumentMgr>);
                if self.cookie != TS_VCOOKIE_NUL {
                    if let Ok(src) = self.ctx.cast::<ITfSource>() {
                        let _ = src.UnadviseSink(self.cookie);
                    }
                }
                let _ = self.mgr.Deactivate();
            }
        }
    }

    // ── 文本存储 ───────────────────────────────────────────────────────────


    impl ITfContextOwnerCompositionSink_Impl for Store_Impl {
        fn OnStartComposition(
            &self,
            _pcomposition: Ref<windows::Win32::UI::TextServices::ITfCompositionView>,
        ) -> WinResult<BOOL> {
            crate::ime::log_line("tsf", "OnStartComposition");
            if let Ok(mut s) = STATE.lock() {
                if !s.comp.is_empty() {
                    s.comp.clear();
                    s.sel = (0, 0);
                }
            }
            touch();
            Ok(BOOL(1))
        }

        fn OnUpdateComposition(
            &self,
            _pcomposition: Ref<windows::Win32::UI::TextServices::ITfCompositionView>,
            _prangenew: Ref<ITfRange>,
        ) -> WinResult<()> {
            crate::ime::log_line("tsf", "OnUpdateComposition");
            touch();
            Ok(())
        }

        fn OnEndComposition(
            &self,
            _pcomposition: Ref<windows::Win32::UI::TextServices::ITfCompositionView>,
        ) -> WinResult<()> {
            let mut text = String::new();
            if let Ok(mut s) = STATE.lock() {
                if !s.comp.is_empty() {
                    text = String::from_utf16_lossy(&s.comp);
                    s.comp.clear();
                }
                s.sel = (0, 0);
                if !text.is_empty() {
                    s.committed = Some(text);
                }
            }
            crate::ime::log_line("tsf", "OnEndComposition");
            touch();
            Ok(())
        }
    }

    /// 我们的文本存储：`ITextStoreACP` **+** `ITfContextOwnerCompositionSink`。
    ///
    /// # 为什么两个接口必须在**同一个对象**上
    ///
    /// MSDN（`ITfContextOwnerCompositionSink` 的接口文档）：
    ///
    /// > When the application calls `ITfDocumentMgr::CreateContext`, the TSF manager
    /// > queries **the object** for this interface. If the object supports this
    /// > interface, the advise sink is installed.
    ///
    /// 也就是说：合成通知**不需要**（也不能）手动 advise —— `CreateContext` 传进去的
    /// `punk` 自己支持这个接口，TSF 就会装上。手动 `AdviseSink` 反而会被判
    /// `TS_E_NOOBJECT`（实测 0x80040202）。
    #[implement(ITextStoreACP, ITfContextOwnerCompositionSink)]
    struct Store {
        /// 非零大小的载荷：`#[implement]` 的对象标识器按字段偏移找 `Identity`，
        /// 一个 ZST 在这里没有坏处，但留一个字段让「对象在堆上有实体」这件事
        /// 在调试器里看得见（TSF 调试时最常见的困惑是「我的对象在哪」）。
        #[allow(dead_code)] // 只在调试器里看，不参与逻辑。
        tag: u32,
    }

    /// 记一条存储方法调用（`PDC_IME_LOG` 打开时才写）。
    ///
    /// # 为什么值得给每个方法都插一行
    ///
    /// 「输入法什么都不做」有两种完全不同的原因，只有完整调用序列能分清：
    /// ① 它**没被叫到**（按键根本没送到它的键处理器）；
    /// ② 它**被叫到了但半路放弃**（比如先问 `GetFormattedText` / `GetACPFromPoint`
    ///    拿到 `TS_E_...` 就收手）。少了这几行日志，两种现象在日志里长得一模一样。
    fn store_trace(method: &str) {
        if crate::ime::log_enabled() {
            crate::ime::log_line("tsf-call", method);
        }
    }

    /// 把 `State.dirty`/`version` 标脏（app 下一轮取走并重画）。
    fn touch() {
        if let Ok(mut s) = STATE.lock() {
            s.version = s.version.wrapping_add(1);
            s.dirty = true;
        }
    }

    /// 通知 TSF「文本变了」（`[start, old_end) → [start, new_end)`）。
    ///
    /// # 为什么要通知
    ///
    /// `ITextStoreACP` 的约定是：存储自己改完文本要 `OnTextChange` 一声 ——
    /// 输入法靠它知道「我的写入真的生效了」（不通知，某些输入法会一直等）。
    fn notify_change(start: i32, old_end: i32, new_end: i32) {
        let sink = SINK.with(|s| s.borrow().clone());
        if let Some(sink) = sink {
            let change = TS_TEXTCHANGE {
                acpStart: start,
                acpOldEnd: old_end,
                acpNewEnd: new_end,
            };
            // SAFETY: 指针指向本次调用栈上的结构体，调用期间有效。
            unsafe {
                let _ = sink.OnTextChange(
                    windows::Win32::UI::TextServices::TS_ST_NONE,
                    &change,
                );
            }
        }
    }

    impl ITextStoreACP_Impl for Store_Impl {
        fn AdviseSink(&self, _riid: *const GUID, punk: Ref<windows::core::IUnknown>, _dwmask: u32) -> WinResult<()> {
            crate::ime::log_line("tsf-step", "store.AdviseSink");
            let sink: Option<ITextStoreACPSink> = punk.as_ref().and_then(|u| u.cast().ok());
            SINK.with(|s| *s.borrow_mut() = sink);
            Ok(())
        }

        fn UnadviseSink(&self, _punk: Ref<windows::core::IUnknown>) -> WinResult<()> {
            SINK.with(|s| *s.borrow_mut() = None);
            Ok(())
        }

        /// 锁请求：**当场**把锁交给 sink（TSF 的约定：`OnLockGranted` 里才是真正干活的地方）。
        ///
        /// 返回值是「这次会话的结果」，写进 TSF 的 `phrsession`：`S_OK` = 已同步完成。
        ///
        /// # 这里**不能**把会话的错误往外抛（曾经的 bug）
        ///
        /// 第一版写的是 `sink.OnLockGranted(..)?;` —— 会话里输入法返回失败时，
        /// `RequestLock` 本身就以失败告终。但 TSF 的约定是：`RequestLock` 的**返回值**
        /// 是「锁给了没有」，**会话的结果**走 `phrsession`。方法自身报错会让 msctf
        /// 认为「这个存储的锁机制坏了」，之后它就再也不来要锁了 —— 输入法于是
        /// **静悄悄地什么都不做**（正是豆包那半天的现象：只看到 `RequestLock`
        /// 之后就没了）。现在把会话结果原样返回、并记进日志，一眼就能看出
        /// 会话里到底失败在哪一步。
        fn RequestLock(&self, dwlockflags: u32) -> WinResult<HRESULT> {
            // 输入法要读写之前刷新一次「光标前后正文」，让 `GetText` 答得出来。
            super::refresh_document();
            let sink = SINK.with(|s| s.borrow().clone());
            let Some(sink) = sink else {
                return Ok(S_OK);
            };
            // SAFETY: 只转发标志位；不为这次会话分配任何资源。
            let session = unsafe { sink.OnLockGranted(TEXT_STORE_LOCK_FLAGS(dwlockflags)) };
            let hr = match &session {
                Ok(()) => S_OK,
                Err(e) => e.code(),
            };
            if crate::ime::log_enabled() {
                crate::ime::log_line(
                    "tsf-store",
                    &format!("RequestLock flags=0x{dwlockflags:x} session={hr:?}"),
                );
            }
            Ok(hr)
        }

        fn GetStatus(&self) -> WinResult<TS_STATUS> {
            // 实验开关 `static`：额外报 `TS_SD_INPUTMODECOMPARTMENT`
            // （「输入模式用 compartment 管」），见 `variant` 的表格。
            let dynamic = if super::variant("static") { 0x0000_0004 } else { 0 };
            Ok(TS_STATUS {
                dwDynamicFlags: dynamic,
                dwStaticFlags: 0,
            })
        }
        fn QueryInsert(
            &self,
            acpteststart: i32,
            acptestend: i32,
            _cch: u32,
            pacpresultstart: *mut i32,
            pacpresultend: *mut i32,
        ) -> WinResult<()> {
            store_trace("QueryInsert");
            let len = STATE.lock().map(|s| s.acp_len()).unwrap_or(0);
            let (start, end) = clamp_range(acpteststart, acptestend, len);
            // SAFETY: 两个出参由 TSF 提供。
            unsafe {
                if !pacpresultstart.is_null() {
                    *pacpresultstart = start as i32;
                }
                if !pacpresultend.is_null() {
                    *pacpresultend = end as i32;
                }
            }
            Ok(())
        }

        fn GetSelection(
            &self,
            ulindex: u32,
            _ulcount: u32,
            pselection: *mut TS_SELECTION_ACP,
            pcfetched: *mut u32,
        ) -> WinResult<()> {
            // 只有一个选区（合成串里的那一段）；`TS_DEFAULT_SELECTION` 与 0 都认。
            if ulindex != 0 && ulindex != windows::Win32::UI::TextServices::TS_DEFAULT_SELECTION {
                // SAFETY: 出参由 TSF 提供。
                unsafe {
                    if !pcfetched.is_null() {
                        *pcfetched = 0;
                    }
                }
                return Err(windows::core::Error::from_hresult(
                    windows::Win32::UI::TextServices::TS_E_NOSELECTION,
                ));
            }
            let sel = STATE
                .lock()
                .map(|s| {
                    let base = s.comp_start();
                    (base + s.sel.0, base + s.sel.1)
                })
                .unwrap_or((0, 0));
            if pselection.is_null() {
                return Ok(());
            }
            // SAFETY: 出参由 TSF 提供，且它保证长度 ≥ 1（ulcount ≥ 1）。
            unsafe {
                *pselection = TS_SELECTION_ACP {
                    acpStart: sel.0,
                    acpEnd: sel.1,
                    style: Default::default(),
                };
                if !pcfetched.is_null() {
                    *pcfetched = 1;
                }
            }
            Ok(())
        }

        fn SetSelection(&self, ulcount: u32, pselection: *const TS_SELECTION_ACP) -> WinResult<()> {
            store_trace("SetSelection");
            if ulcount == 0 || pselection.is_null() {
                return Ok(());
            }
            // SAFETY: TSF 保证 pselection 指向 ulcount 个结构体。
            let sel0 = unsafe { *pselection };
            if let Ok(mut s) = STATE.lock() {
                // 输入法给的是**绝对** ACP（含光标前正文），这里压回合成串的相对坐标。
                let (a, b) = s.to_comp_range(sel0.acpStart, sel0.acpEnd);
                s.sel = (a as i32, b as i32);
            }
            touch();
            // 选区变化也要通知（否则输入法的候选窗位置可能停在旧光标上）。
            let sink = SINK.with(|s| s.borrow().clone());
            if let Some(sink) = sink {
                // SAFETY: 无参数的通知。
                unsafe {
                    let _ = sink.OnSelectionChange();
                }
            }
            Ok(())
        }

        fn GetText(
            &self,
            acpstart: i32,
            acpend: i32,
            pchplain: PWSTR,
            cchplainreq: u32,
            pcchplainret: *mut u32,
            prgruninfo: *mut TS_RUNINFO,
            cruninforeq: u32,
            pcruninforet: *mut u32,
            pacpnext: *mut i32,
        ) -> WinResult<()> {
            let copy = {
                let s = STATE.lock().map_err(|_| windows::core::Error::from_hresult(windows::Win32::UI::TextServices::TS_E_NOLOCK))?;
                s.acp_text(acpstart, acpend)
            };
            let n = copy.len().min(cchplainreq as usize);
            // SAFETY: TSF 保证 `pchplain` 至少有 `cchplainreq` 个码元的空间。
            unsafe {
                if !pchplain.is_null() && n > 0 {
                    std::ptr::copy_nonoverlapping(copy.as_ptr(), pchplain.0, n);
                }
                if !pcchplainret.is_null() {
                    *pcchplainret = n as u32;
                }
                if !pcruninforet.is_null() {
                    if !prgruninfo.is_null() && cruninforeq > 0 {
                        *prgruninfo = TS_RUNINFO {
                            uCount: n as u32,
                            r#type: TS_RT_PLAIN,
                        };
                        *pcruninforet = 1;
                    } else {
                        *pcruninforet = 0;
                    }
                }
                if !pacpnext.is_null() {
                    *pacpnext = acpstart.saturating_add(n as i32);
                }
            }
            Ok(())
        }

        fn SetText(
            &self,
            _dwflags: u32,
            acpstart: i32,
            acpend: i32,
            pchtext: &PCWSTR,
            cch: u32,
        ) -> WinResult<TS_TEXTCHANGE> {
            // SAFETY: TSF 保证 `pchtext` 指向 cch 个码元。
            let text: Vec<u16> = unsafe { std::slice::from_raw_parts(pchtext.0, cch as usize) }.to_vec();
            crate::ime::log_line(
                "tsf-store",
                &format!(
                    "SetText [{acpstart},{acpend}) cch={cch} text={:?}",
                    String::from_utf16_lossy(&text)
                ),
            );
            let (start, old_end, new_end) = {
                let mut s = STATE.lock().map_err(|_| windows::core::Error::from_hresult(windows::Win32::UI::TextServices::TS_E_NOLOCK))?;
                // 绝对 ACP → 合成串相对坐标（写操作只落进合成串，正文由 app 负责）。
                let (a, b) = s.to_comp_range(acpstart, acpend);
                let r = replace_range(&mut s.comp, a as i32, b as i32, &text);
                let base = s.comp_start();
                s.sel = (r.2, r.2);
                (r.0 + base, r.1 + base, r.2 + base)
            };
            touch();
            notify_change(start, old_end, new_end);
            Ok(TS_TEXTCHANGE {
                acpStart: start,
                acpOldEnd: old_end,
                acpNewEnd: new_end,
            })
        }

        fn GetFormattedText(&self, _acpstart: i32, _acpend: i32) -> WinResult<windows::Win32::System::Com::IDataObject> {
            store_trace("GetFormattedText");
            Err(windows::core::Error::from_hresult(
                windows::Win32::UI::TextServices::TS_E_FORMAT,
            ))
        }

        fn GetEmbedded(
            &self,
            _acppos: i32,
            _rguidservice: *const GUID,
            _riid: *const GUID,
        ) -> WinResult<windows::core::IUnknown> {
            Err(windows::core::Error::from_hresult(
                windows::Win32::UI::TextServices::TS_E_NOOBJECT,
            ))
        }

        fn QueryInsertEmbedded(
            &self,
            _pguidservice: *const GUID,
            _pformatetc: *const windows::Win32::System::Com::FORMATETC,
        ) -> WinResult<BOOL> {
            Ok(BOOL(0))
        }

        fn InsertEmbedded(
            &self,
            _dwflags: u32,
            _acpstart: i32,
            _acpend: i32,
            _pdataobject: Ref<windows::Win32::System::Com::IDataObject>,
        ) -> WinResult<TS_TEXTCHANGE> {
            Err(windows::core::Error::from_hresult(
                windows::Win32::UI::TextServices::TS_E_FORMAT,
            ))
        }

        fn InsertTextAtSelection(
            &self,
            dwflags: u32,
            pchtext: &PCWSTR,
            cch: u32,
            pacpstart: *mut i32,
            pacpend: *mut i32,
            pchange: *mut TS_TEXTCHANGE,
        ) -> WinResult<()> {
            if crate::ime::log_enabled() {
                // SAFETY: 日志只读这段文本；TSF 保证它至少 cch 个码元。
                let peek = unsafe { std::slice::from_raw_parts(pchtext.0, cch as usize) };
                crate::ime::log_line(
                    "tsf-store",
                    &format!(
                        "InsertTextAtSelection flags=0x{dwflags:x} cch={cch} text={:?}",
                        String::from_utf16_lossy(peek)
                    ),
                );
            }
            // SAFETY: TSF 保证 `pchtext` 指向 cch 个码元。
            let text: Vec<u16> = unsafe { std::slice::from_raw_parts(pchtext.0, cch as usize) }.to_vec();
            let sel = STATE
                .lock()
                .map(|s| {
                    let base = s.comp_start();
                    (base + s.sel.0, base + s.sel.1)
                })
                .unwrap_or((0, 0));
            // `TF_IAS_QUERYONLY`：只问「会插到哪」，不改文本。
            if dwflags & TF_IAS_QUERYONLY.0 != 0 {
                // SAFETY: 出参由 TSF 提供。
                unsafe {
                    if !pacpstart.is_null() {
                        *pacpstart = sel.0;
                    }
                    if !pacpend.is_null() {
                        *pacpend = sel.0 + text.len() as i32;
                    }
                }
                return Ok(());
            }
            let (start, old_end, new_end) = {
                let mut s = STATE.lock().map_err(|_| windows::core::Error::from_hresult(windows::Win32::UI::TextServices::TS_E_NOLOCK))?;
                let (a, b) = s.to_comp_range(sel.0, sel.1);
                let r = replace_range(&mut s.comp, a as i32, b as i32, &text);
                let base = s.comp_start();
                s.sel = (r.2, r.2);
                (r.0 + base, r.1 + base, r.2 + base)
            };
            touch();
            // SAFETY: 出参由 TSF 提供。
            unsafe {
                if !pacpstart.is_null() {
                    *pacpstart = start;
                }
                if !pacpend.is_null() {
                    *pacpend = new_end;
                }
                if !pchange.is_null() {
                    *pchange = TS_TEXTCHANGE {
                        acpStart: start,
                        acpOldEnd: old_end,
                        acpNewEnd: new_end,
                    };
                }
            }
            notify_change(start, old_end, new_end);
            Ok(())
        }

        fn InsertEmbeddedAtSelection(
            &self,
            _dwflags: u32,
            _pdataobject: Ref<windows::Win32::System::Com::IDataObject>,
            _pacpstart: *mut i32,
            _pacpend: *mut i32,
            _pchange: *mut TS_TEXTCHANGE,
        ) -> WinResult<()> {
            Err(windows::core::Error::from_hresult(
                windows::Win32::UI::TextServices::TS_E_FORMAT,
            ))
        }

        // 显示属性（字体/下划线/颜色）：本存储不提供任何属性 —— 合成串由我们自己画。
        fn RequestSupportedAttrs(&self, _dwflags: u32, _cfilterattrs: u32, _pafilterattrs: *const GUID) -> WinResult<()> {
            store_trace("RequestSupportedAttrs");
            Ok(())
        }

        fn RequestAttrsAtPosition(
            &self,
            _acppos: i32,
            _cfilterattrs: u32,
            _pafilterattrs: *const GUID,
            _dwflags: u32,
        ) -> WinResult<()> {
            Ok(())
        }

        fn RequestAttrsTransitioningAtPosition(
            &self,
            _acppos: i32,
            _cfilterattrs: u32,
            _pafilterattrs: *const GUID,
            _dwflags: u32,
        ) -> WinResult<()> {
            Ok(())
        }

        fn FindNextAttrTransition(
            &self,
            _acpstart: i32,
            _acphalt: i32,
            _cfilterattrs: u32,
            _pafilterattrs: *const GUID,
            _dwflags: u32,
            pacpnext: *mut i32,
            pffound: *mut BOOL,
            _plfoundoffset: *mut i32,
        ) -> WinResult<()> {
            // SAFETY: 出参由 TSF 提供。
            unsafe {
                if !pacpnext.is_null() {
                    *pacpnext = 0;
                }
                if !pffound.is_null() {
                    *pffound = BOOL(0);
                }
            }
            Ok(())
        }

        fn RetrieveRequestedAttrs(&self, _ulcount: u32, _paattrvals: *mut windows::Win32::UI::TextServices::TS_ATTRVAL, pcfetched: *mut u32) -> WinResult<()> {
            // SAFETY: 出参由 TSF 提供。
            unsafe {
                if !pcfetched.is_null() {
                    *pcfetched = 0;
                }
            }
            Ok(())
        }

        fn GetEndACP(&self) -> WinResult<i32> {
            // 实验开关 `seed`：空存储也报「有 1 个字符」（见 `variant` 的表格）。
            let seed = i32::from(super::variant("seed"));
            let len = STATE.lock().map(|s| s.acp_len()).unwrap_or(0) as i32;
            crate::ime::log_line("tsf-store", &format!("GetEndACP len={len}"));
            Ok(len + seed)
        }

        fn GetActiveView(&self) -> WinResult<u32> {
            store_trace("GetActiveView");
            Ok(get_view())
        }

        fn GetACPFromPoint(
            &self,
            _vcview: u32,
            _ptscreen: *const POINT,
            _dwflags: u32,
        ) -> WinResult<i32> {
            store_trace("GetACPFromPoint");
            // 实验开关 `acp`：不管问哪个点都回「光标所在的 ACP」（见 `variant` 的表）。
            if super::variant("acp") {
                let len = STATE.lock().map(|s| s.comp.len()).unwrap_or(0) as i32;
                return Ok(len + i32::from(super::variant("seed")));
            }
            // 本存储没有排版信息（合成串由 app 画），所以「屏幕点 → ACP」不实现。
            Err(windows::core::Error::from_hresult(
                windows::Win32::UI::TextServices::TS_E_NOLAYOUT,
            ))
        }

        fn GetTextExt(
            &self,
            _vcview: u32,
            _acpstart: i32,
            _acpend: i32,
            prc: *mut RECT,
            pfclipped: *mut BOOL,
        ) -> WinResult<()> {
            store_trace("GetTextExt");
            // 实验开关 `screen`：把整个客户区当作文本矩形（见 `variant` 的表）。
            if super::variant("screen") {
                let r = screen_ext().unwrap_or_default();
                // SAFETY: 出参由 TSF 提供。
                unsafe {
                    if !prc.is_null() {
                        *prc = r;
                    }
                    if !pfclipped.is_null() {
                        *pfclipped = BOOL(0);
                    }
                }
                return Ok(());
            }
            text_ext(prc, pfclipped)
        }

        fn GetScreenExt(&self, _vcview: u32) -> WinResult<RECT> {
            screen_ext()
        }

        fn GetWnd(&self, _vcview: u32) -> WinResult<HWND> {
            Ok(HWND(STATE.lock().map(|s| s.hwnd).unwrap_or(0) as *mut core::ffi::c_void))
        }
    }


    // ── 视图（候选框位置靠它）───────────────────────────────────────────────

    /// `ITfContextView`：TSF 问「文字在屏幕上哪一块」的地方。
    ///
    /// 只实现「取光标矩形」这一件事就够：输入法用 `GetTextExt` 决定候选列表放在
    /// 光标下方还是上方（与 IMM32 的 `ImmSetCandidateWindow` 是同一个用途）。
    #[implement(ITfContextView)]
    struct View;

    /// 把「光标矩形（屏幕坐标）」写进 `prc`。
    fn text_ext(prc: *mut RECT, pfclipped: *mut BOOL) -> WinResult<()> {
        let rect = caret_rect_screen().unwrap_or((0, 0, 1, 1));
        // SAFETY: 出参由 TSF 提供。
        unsafe {
            if !prc.is_null() {
                *prc = RECT {
                    left: rect.0,
                    top: rect.1,
                    right: rect.0 + rect.2.max(1),
                    bottom: rect.1 + rect.3.max(1),
                };
            }
            if !pfclipped.is_null() {
                *pfclipped = BOOL(0);
            }
        }
        Ok(())
    }

    /// 客户区在屏幕上的矩形（`GetScreenExt`）。取不到时返回全 0（TSF 会当它无效）。
    fn screen_ext() -> WinResult<RECT> {
        use windows::Win32::Graphics::Gdi::ClientToScreen;
        let hwnd = HWND(STATE.lock().map(|s| s.hwnd).unwrap_or(0) as *mut core::ffi::c_void);
        if hwnd.0.is_null() {
            return Ok(RECT::default());
        }
        let mut client = RECT::default();
        // SAFETY: hwnd 是本线程的窗口；`client` 是栈上结构。
        unsafe {
            if GetClientRect(hwnd, &mut client).is_err() {
                return Ok(RECT::default());
            }
            let mut origin = POINT { x: 0, y: 0 };
            let ok = ClientToScreen(hwnd, &mut origin).as_bool();
            Ok(RECT {
                left: if ok { origin.x } else { 0 },
                top: if ok { origin.y } else { 0 },
                right: if ok { origin.x + client.right } else { client.right },
                bottom: if ok { origin.y + client.bottom } else { client.bottom },
            })
        }
    }

    /// 本线程的 `ITfContextView` 单例（TSF 要求 `GetActiveView` 返回一个**稳定**的 cookie）。
    fn get_view() -> u32 {
        VIEW.with(|v| {
            if v.borrow().is_none() {
                let view: ITfContextView = View.into();
                *v.borrow_mut() = Some(view);
            }
            0 // 视图 cookie：只支持一个视图，所以恒为 0（`TS_VCOOKIE_NUL` 之外的任意值）
        })
    }

    impl ITfContextView_Impl for View_Impl {
        fn GetRangeFromPoint(&self, _ec: u32, _ppt: *const POINT, _dwflags: u32) -> WinResult<ITfRange> {
            Err(windows::core::Error::from_hresult(
                windows::Win32::UI::TextServices::TS_E_NOLAYOUT,
            ))
        }

        fn GetTextExt(&self, _ec: u32, _prange: Ref<ITfRange>, prc: *mut RECT, pfclipped: *mut BOOL) -> WinResult<()> {
            text_ext(prc, pfclipped)
        }

        fn GetScreenExt(&self) -> WinResult<RECT> {
            screen_ext()
        }

        fn GetWnd(&self) -> WinResult<HWND> {
            Ok(HWND(STATE.lock().map(|s| s.hwnd).unwrap_or(0) as *mut core::ffi::c_void))
        }
    }

    // ── 会话生命周期 ───────────────────────────────────────────────────────

    /// `TF_CreateThreadMgr` 的签名（`msctf.dll` 导出；windows crate 没有绑定它）。
    type CreateThreadMgr = unsafe extern "system" fn(*mut Option<ITfThreadMgr>) -> HRESULT;

    fn create_thread_mgr() -> Option<ITfThreadMgr> {
        use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        // SAFETY: msctf.dll 是系统组件；`GetProcAddress` 只查符号。
        unsafe {
            let module = LoadLibraryW(windows::core::w!("msctf.dll")).ok()?;
            let proc = GetProcAddress(module, windows::core::s!("TF_CreateThreadMgr"))?;
            let create: CreateThreadMgr = core::mem::transmute(proc);
            let mut mgr: Option<ITfThreadMgr> = None;
            let hr = create(&mut mgr);
            if hr.is_err() {
                return None;
            }
            mgr
        }
    }

    /// 把 `i32` 包成 `VT_I4` 的 `VARIANT`（compartment 的值就是它）。
    fn variant_i4(v: i32) -> windows::Win32::System::Variant::VARIANT {
        use windows::Win32::System::Variant::{VARIANT, VARIANT_0_0, VT_I4};
        // 直接**构造**整个结构，而不是「先 default 再逐字段赋值」：`VARIANT` 里那些
        // 字段在 `ManuallyDrop` 之后，逐字段写会被 rustc 拦下来（「给引用赋值会析构
        // 旧值」）。整份构造既没有那个问题，也保证 `vt` 与成员**同时**就位。
        let mut inner = VARIANT_0_0::default();
        inner.vt = VT_I4;
        // union 的字段写对 `Copy` 成员是**安全**的（不需要 `unsafe`），前提是
        // `vt` 已经指向同一支 —— 上面刚设好。
        inner.Anonymous.lVal = v;
        let mut out = VARIANT::default();
        out.Anonymous = windows::Win32::System::Variant::VARIANT_0 {
            Anonymous: core::mem::ManuallyDrop::new(inner),
        };
        out
    }

    /// 读一个 compartment 的值（`VT_I4` / `VT_BOOL` 都认；空值/别的类型给 `None`）。
    fn compartment_i32(v: &windows::Win32::System::Variant::VARIANT) -> Option<i32> {
        use windows::Win32::System::Variant::{VT_BOOL, VT_I4};
        // SAFETY: 先看 `vt`，只在匹配时读对应成员。
        unsafe {
            let inner = &*v.Anonymous.Anonymous;
            match inner.vt {
                t if t == VT_I4 => Some(inner.Anonymous.lVal),
                t if t == VT_BOOL => Some(i32::from(inner.Anonymous.boolVal.as_bool())),
                _ => None,
            }
        }
    }

    /// 给上下文的两个关键 compartment 上初值，并把「改前 / 改后」写进诊断日志。
    ///
    /// # 为什么这是 TSF 应用的**义务**（而不是可选的润色）
    ///
    /// TSF 把「这个输入上下文现在是开还是关 / 中英哪种转换模式」存在上下文的
    /// **compartment** 里，键是 `GUID_COMPARTMENT_KEYBOARD_OPENCLOSE` 与
    /// `GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION`。文本服务（输入法）
    /// 读它们决定「这一键要不要吃、要不要开合成串」。
    ///
    /// 应用自己建的上下文里这两个 compartment **一开始是空的**。空值对不同的
    /// 输入法意味着不同的事：微软拼音当作「默认开、中文」，而豆包这类输入法会当成
    /// 「关闭 / 英文」—— 于是它把按键吃掉却不产出合成串，用户看到的就是
    /// 「拼音打不进去，字母也不出现」。
    ///
    /// # 为什么只在**没有值**时写
    ///
    /// 用户按 `Shift` 主动切到英文时，输入法会把 `KEYBOARD_OPENCLOSE` 置成 `FALSE`。
    /// 那是用户的选择，`WM_ACTIVATE` 回来时**不该**被我们改回去。
    fn init_compartments(ctx: &ITfContext, tid: u32) {
        use windows::Win32::UI::TextServices::{
            GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION, GUID_COMPARTMENT_KEYBOARD_OPENCLOSE,
            ITfCompartmentMgr,
        };
        let Ok(mgr) = ctx.cast::<ITfCompartmentMgr>() else {
            crate::ime::log_line("tsf", "compartment manager: 拿不到（上下文不支持）");
            return;
        };
        // `IME_CMODE_NATIVE` = 0x1：中文（本地）输入模式。
        // `IME_CMODE_FULLSHAPE` = 0x8：全角。
        // `IME_CMODE_ALPHANUMERIC` = 0x0：英文。
        //
        // 初值取 `NATIVE`（0x1）：实测本机系统自己报出来的中文状态就是
        // `conversion=0x1`（见日志里的 `imm-status` 行），所以这是**照抄系统的值**，
        // 而不是「猜一个更全的位」。试过 0x9（`NATIVE|FULLSHAPE`）：豆包一样不做
        // 合成，微软拼音一样正常 —— 那一版没有必要留着。
        for (name, guid, default) in [
            ("openclose", &GUID_COMPARTMENT_KEYBOARD_OPENCLOSE, 1i32),
            ("conversion", &GUID_COMPARTMENT_KEYBOARD_INPUTMODE_CONVERSION, 1i32),
        ] {
            let comp = match unsafe { mgr.GetCompartment(guid) } {
                Ok(c) => c,
                Err(e) => {
                    crate::ime::log_line("tsf", &format!("compartment {name}: 取不到 {e}"));
                    continue;
                }
            };
            let before = unsafe { comp.GetValue() }.ok();
            let current = before.as_ref().and_then(compartment_i32);
            match current {
                Some(v) => crate::ime::log_line(
                    "tsf",
                    &format!("compartment {name} 已有值 {v}（保持用户的选择）"),
                ),
                None => {
                    let value = variant_i4(default);
                    // SAFETY: `value` 是本地栈上的 `VARIANT`，调用期间有效。
                    let set = unsafe { comp.SetValue(tid, &value) };
                    crate::ime::log_line(
                        "tsf",
                        &format!("compartment {name} 空 → 写初值 {default}（{set:?}）"),
                    );
                }
            }
        }
    }
    /// 本线程的 COM 套间类型（诊断用：TSF 要求 STA）。
    fn apartment() -> windows::Win32::System::Com::APTTYPE {
        use windows::Win32::System::Com::{CoGetApartmentType, APTTYPE, APTTYPEQUALIFIER};
        let (mut at, mut q) = (APTTYPE::default(), APTTYPEQUALIFIER::default());
        // SAFETY: 两个出参都是栈上变量。
        unsafe {
            let _ = CoGetApartmentType(&mut at, &mut q);
        }
        at
    }

    /// 把这个线程的**输入法 profile** 真正激活（`ITfInputProcessorProfileMgr::ActivateProfile`）。
    ///
    /// # 为什么宿主需要管这件事
    ///
    /// 一个文本服务（输入法）要被用起来，得先有人对**本线程**激活它 —— 之后 msctf 才会把
    /// 它实例化、调 `ITfTextInputProcessor::Activate(tid, threadmgr)`，它自己的引擎状态
    /// 才会就位。切输入法（`Win+Space`）时系统会做这件事，但应用自建线程管理器
    /// （`TF_CreateThreadMgr`）时**不一定**轮得到：实测本程序里豆包 DLL 确实加载了、
    /// 也拿到了读锁，却只在 `GetStatus` / `GetActiveView` / `GetTextExt` 之后就没了 ——
    /// 这正是「对象在、但没被激活」的样子（微软拼音是系统默认，哪条路都带着它，所以
    /// 它不受影响）。
    ///
    /// # 只对**本进程**生效
    ///
    /// 标志用 `TF_IPPMF_FORPROCESS`（**不能**用 `…FORSESSION`：那会改掉用户的全局输入法）。
    /// 已经激活过就什么都不做（`GetActiveProfile` 会告诉我们）。
    fn activate_profile() {
        use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
        use windows::Win32::UI::TextServices::{
            ITfInputProcessorProfileMgr, ITfInputProcessorProfiles,
            CLSID_TF_InputProcessorProfiles, GUID_TFCAT_TIP_KEYBOARD,
            TF_IPPMF_DONTCARECURRENTINPUTLANGUAGE, TF_IPPMF_FORPROCESS,
            TF_PROFILETYPE_INPUTPROCESSOR, TF_INPUTPROCESSORPROFILE,
        };
        // SAFETY: 标准 COM 用法；所有出参都是本栈帧上的变量。
        unsafe {
            // 一个对象两个接口：`ITfInputProcessorProfiles` 查默认 profile，
            // `ITfInputProcessorProfileMgr` 真正激活它。
            let Ok(profiles) = CoCreateInstance::<_, ITfInputProcessorProfiles>(
                &CLSID_TF_InputProcessorProfiles,
                None,
                CLSCTX_INPROC_SERVER,
            ) else {
                crate::ime::log_line("tsf", "profile mgr: 拿不到（跳过激活）");
                return;
            };
            let Ok(mgr) = profiles.cast::<ITfInputProcessorProfileMgr>() else {
                crate::ime::log_line("tsf", "profile mgr: 拿不到 Mgr 接口（跳过激活）");
                return;
            };
            let mut active = TF_INPUTPROCESSORPROFILE::default();
            let got = mgr.GetActiveProfile(&GUID_TFCAT_TIP_KEYBOARD, &mut active);
            if got.is_ok() && active.dwProfileType == TF_PROFILETYPE_INPUTPROCESSOR {
                crate::ime::log_line(
                    "tsf",
                    &format!(
                        "profile 已激活：lang=0x{:04x} clsid={:?} guid={:?}",
                        active.langid, active.clsid, active.guidProfile
                    ),
                );
                return;
            }
            // 没有激活的 profile：把**当前输入语言**的默认键盘 profile 激活起来。
            let hkl = windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout(0);
            let langid = (hkl.0 as usize & 0xFFFF) as u16;
            let mut clsid = windows::core::GUID::zeroed();
            let mut guid = windows::core::GUID::zeroed();
            if profiles
                .GetDefaultLanguageProfile(langid, &GUID_TFCAT_TIP_KEYBOARD, &mut clsid, &mut guid)
                .is_err()
            {
                crate::ime::log_line("tsf", "profile 激活失败：查不到默认语言 profile");
                return;
            }
            let flags = TF_IPPMF_FORPROCESS | TF_IPPMF_DONTCARECURRENTINPUTLANGUAGE;
            let r = mgr.ActivateProfile(
                TF_PROFILETYPE_INPUTPROCESSOR,
                langid,
                &clsid,
                &guid,
                hkl,
                flags,
            );
            crate::ime::log_line(
                "tsf",
                &format!("profile 激活 lang=0x{langid:04x} clsid={clsid:?} guid={guid:?} -> {r:?}"),
            );
        }
    }

    /// 建一个 TSF 会话（**只调一次**，在窗口建好之后）。
    ///
    /// 返回 `true` = 从此这个线程是 TSF 线程（CUAS 不再介入）；`false` = 没建成，
    /// 调用方应继续用 CUAS/IMM32 那条老路（`PDC_IME=imm` 的行为）。
    pub fn init(hwnd: isize) -> bool {
        if ACTIVE.load(std::sync::atomic::Ordering::Relaxed) {
            return true;
        }
        if !wanted() {
            return false;
        }
        if let Ok(mut s) = STATE.lock() {
            s.hwnd = hwnd;
        }
        // COM 先初始化成 STA（TSF 要求）；已经初始化过（`RPC_E_CHANGED_MODE` 等）
        // 也算成功 —— 后面的 `TF_CreateThreadMgr` 用的是 msctf 自己的机制。
        let _co = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        // 线程套间：TSF 要求 STA。若主线程早已被别的组件初始化成 MTA，
        // `CreateContext` 会以 `E_INVALIDARG` 告败 —— 这一行是那条线索。
        crate::ime::log_line("tsf-step", &format!("apartment={:?}", apartment()));
        let Some(mgr) = create_thread_mgr() else {
            crate::ime::log_line("tsf", "TF_CreateThreadMgr failed");
            return false;
        };
        // SAFETY: 以下都是 TSF 的标准初始化序列，失败一律返回 false（回退 CUAS）。
        let built = unsafe {
            (|| -> WinResult<Session> {
                // **文档说的就是这一句**：应用的 `tidOwner` 来自 `ITfThreadMgr::Activate`
                // 的返回值（不是 `ITfClientId::GetClientId` —— 那个拿到的是另一种 id，
                // 拿它去 `CreateContext` 会被判 `E_INVALIDARG`，实测如此）。
                // **`ITfThreadMgr2::ActivateEx`**：老接口 `Activate` 不给 TIP 准备 UI 元素
                // （候选窗由输入法通过 `ITfUIElementMgr` 交给我们管），现代输入法
                // （豆包这类自带 WebView2 候选界面的）可能因此**静默放弃合成**。
                // 有 `ITfThreadMgr2` 就用它；没有就退回 `Activate`，行为与以前一致。
                let mut tid = 0u32;
                let mut activated_ex = false;
                if let Ok(mgr2) = mgr.cast::<windows::Win32::UI::TextServices::ITfThreadMgr2>() {
                    // SAFETY: 出参 tid 是栈上变量。
                    match mgr2.ActivateEx(&mut tid, 0) {
                        Ok(()) => activated_ex = true,
                        Err(e) => {
                            crate::ime::log_line("tsf", &format!("ActivateEx 失败：{e}"));
                        }
                    }
                }
                if !activated_ex {
                    tid = mgr.Activate()?;
                }
                crate::ime::log_line("tsf", &format!("activate ok tid={tid} ActivateEx={activated_ex}"));
                // UI 元素管理器在不在：这是「输入法能不能把候选界面交给我们」的关键。
                match mgr.cast::<windows::Win32::UI::TextServices::ITfUIElementMgr>() {
                    Ok(_) => crate::ime::log_line("tsf", "UIElementMgr: 可用"),
                    Err(e) => crate::ime::log_line("tsf", &format!("UIElementMgr: 不可用（{e}）")),
                }
                // 把本线程的输入法 profile 真正激活（见 `activate_profile` 的文档）。
                activate_profile();
                crate::ime::log_line("tsf-step", &format!("activate ok tid={tid}"));
                let doc = mgr.CreateDocumentMgr()?;
                crate::ime::log_line("tsf-step", "docmgr ok");
                let store: ITextStoreACP = Store { tag: 1 }.into();
                let mut ctx: Option<ITfContext> = None;
                let mut ectextstore = 0u32;
                let store_unk: windows::core::IUnknown = store.cast()?;
                crate::ime::log_line("tsf-step", &format!("store ptr={:?}", store_unk.as_raw()));
                // 起作用的只有一条（实测把三条都记下来，省得下次再猜）。
                let first = doc.CreateContext(tid, 0, &store_unk, &mut ctx, &mut ectextstore);
                crate::ime::log_line("tsf-step", &format!("createcontext(tid={tid}) -> {first:?}"));
                if first.is_err() {
                    ctx = None;
                    let second = doc.CreateContext(0, 0, &store_unk, &mut ctx, &mut ectextstore);
                    crate::ime::log_line("tsf-step", &format!("createcontext(tid=0) -> {second:?}"));
                    second?;
                }
                crate::ime::log_line("tsf-step", &format!("context ok ectextstore={ectextstore}"));
                let ctx = ctx.ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::UI::TextServices::TS_E_NOINTERFACE))?;
                // **不 advise 合成观察者**：MSDN 原话是「When the application calls
                // `ITfDocumentMgr::CreateContext`, the TSF manager queries the object
                // for this interface. If the object supports this interface, the advise
                // sink is installed.」——也就是说它由 TSF **在 CreateContext 时自动装**。
                //
                // 手动 `ITfContext->ITfSource->AdviseSink(IID_ITfContextOwnerCompositionSink, …)`
                // 会被判 `TS_E_NOOBJECT`（实测 0x80040202），因为那条路只对
                // `ITfTextEditSink` / `ITfStatusSink` / … 那几个 sink 开放。
                // 这也是为什么 `Store` 要同时实现 `ITextStoreACP` 与
                // `ITfContextOwnerCompositionSink`：CreateContext 的 `punk` 必须就是
                // 那个「也支持合成通知」的对象。
                // **这里不 push**：`on_focus(true)` 会在窗口真正拿到焦点时 push 一次。
                // 两处都 push 会让同一个上下文在文档管理器的栈上**出现两次** ——
                // 输入法/msctf 通过 `GetTop` 找「当前上下文」时就会拿到重复项，
                // 那是一种只在某些输入法上才发作的怪问题（微软拼音与豆包的反应就不同）。
                // **把文档管理器与窗口绑定**（`ITfThreadMgr::AssociateFocus`）。
                //
                // # 为什么这条不能少
                //
                // TSF 内部要回答「这个 `HWND` 当前用的是哪个文档管理器」。应用自己建的
                // 文档管理器**不会**自动绑定到窗口上 —— 不调这一句，`GetFocus()` 与
                // 「按窗口找上下文」的那条路是空的。有的输入法（豆包就是）会先顺着
                // 窗口找上下文，找不到就什么都不做（按键照吃、合成串不出来）。
                //
                // 文档里的用法就是在 `Push` 之后、`SetFocus` 之前调它：此后这个窗口
                // 的焦点与这个文档管理器成对出现。返回的「上一个文档管理器」我们不需要。
                // SAFETY: `hwnd` 是本线程的窗口；`doc` 仍存活。
                let _ = mgr.AssociateFocus(HWND(hwnd as *mut core::ffi::c_void), &doc);
                // **状态舱（compartment）**：TSF 应用必须给上下文的「键盘开/关」与
                // 「转换模式」一个初值，否则输入法可能把这个上下文当成**英文/关闭**
                // 状态 —— 按键照吃、合成串永远不出来（见 `init_compartments`）。
                init_compartments(&ctx, tid);
                let keys = mgr.cast::<ITfKeystrokeMgr>()?;
                Ok(Session {
                    mgr,
                    doc,
                    ctx,
                    keys,
                    store,
                    tid,
                    cookie: TS_VCOOKIE_NUL,
                    pushed: false,
                })
            })()
        };
        match built {
            Ok(session) => {
                SESSION.with(|s| *s.borrow_mut() = Some(session));
                ACTIVE.store(true, std::sync::atomic::Ordering::Relaxed);
                crate::ime::log_line("tsf", "session ready (CUAS no longer used)");
                true
            }
            Err(e) => {
                crate::ime::log_line("tsf", &format!("init failed: {e} (fallback to CUAS/IMM32)"));
                false
            }
        }
    }

    /// 窗口获得 / 失去焦点：把上下文 push / pop（TSF 只在有焦点的上下文上收键）。
    pub fn on_focus(focused: bool) {
        if !ACTIVE.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        SESSION.with(|s| {
            let mut slot = s.borrow_mut();
            let Some(session) = slot.as_mut() else {
                return;
            };
            if focused {
                if session.pushed {
                    return;
                }
                // SAFETY: 对象有效；先 push 上下文再要焦点（顺序反过来输入法拿不到上下文）。
                let ok = unsafe {
                    session.doc.Push(Some(&session.ctx)).is_ok()
                        && session.mgr.SetFocus(Some(&session.doc)).is_ok()
                };
                session.pushed = ok;
                crate::ime::log_line("tsf", &format!("push+focus ok={ok}"));
                // 上下文刚被 push 上来：再核一次两个 compartment 有没有值
                // （`init_compartments` 只在**空**时写，所以用户按 Shift 切英文的
                // 状态不会被这里改掉，但「拿回焦点后输入法处于关闭态」能被兜住）。
                if ok {
                    init_compartments(&session.ctx, session.tid);
                }
            } else if session.pushed {
                // SAFETY: 对象有效；`SetFocus(None)` 是「本线程暂时没有焦点文档」。
                unsafe {
                    let _ = session.mgr.SetFocus(None::<&ITfDocumentMgr>);
                }
                session.pushed = false;
            }
        });
    }

    /// 这条按键被输入法吃掉了吗（吃掉 → 调用方**不要** `TranslateMessage`/`DispatchMessage`）。
    ///
    /// # 为什么必须在消息循环里、`TranslateMessage` 之前问
    ///
    /// 输入法（`ITfKeyEventSink`）决定「这个键我要不要」。要了的话，`TranslateMessage`
    /// 还会把 `WM_KEYDOWN` 翻成 `WM_CHAR` —— 于是用户敲的拼音会同时进文档。
    /// 所以被吃掉的键必须**整条丢掉**（连 dispatch 都不做）。
    pub fn filter_key(msg: u32, wparam: usize, lparam: isize) -> bool {
        if !ACTIVE.load(std::sync::atomic::Ordering::Relaxed) {
            return false;
        }
        let down = match msg {
            0x0100 | 0x0104 => true,  // WM_KEYDOWN / WM_SYSKEYDOWN
            0x0101 | 0x0105 => false, // WM_KEYUP / WM_SYSKEYUP
            _ => return false,
        };
        let pressed = |vk: i32| {
            // SAFETY: GetKeyState 只读当前消息上下文里的修饰键状态。
            (unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(vk) } as u16
                & 0x8000) != 0
        };
        let scan = ((lparam >> 16) & 0xFF) as u16;
        let ctrl = pressed(0x11);
        let alt = pressed(0x12);
        let modified = ctrl || alt;
        let vk = (wparam & 0xFFFF) as u16;
        let is_command = modified
            || crate::app::editor_navigation_vk(vk)
            || crate::app::ime_shortcut_vk(vk, scan, ctrl, alt).is_some();
        if crate::ime::log_enabled() {
            crate::ime::log_line(
                "tsf-route",
                &format!("vk=0x{vk:x} scan=0x{scan:x} ctrl={ctrl} alt={alt} command={is_command}"),
            );
        }
        if is_command && (modified || composition().is_none()) {
            return false;
        }
        let wparam = windows::Win32::Foundation::WPARAM(wparam);
        let lparam = windows::Win32::Foundation::LPARAM(lparam);
        SESSION.with(|s| {
            let slot = s.borrow();
            let Some(session) = slot.as_ref() else {
                return false;
            };
            // SAFETY: 只读查询 + 转发；`eaten` 是栈上 BOOL。
            unsafe {
                let test = if down {
                    session.keys.TestKeyDown(wparam, lparam)
                } else {
                    session.keys.TestKeyUp(wparam, lparam)
                };
                let eaten = matches!(test, Ok(v) if v.as_bool());
                if crate::ime::log_enabled() {
                    crate::ime::log_line(
                        "tsf-key",
                        &format!("down={down} test={:?} eaten={eaten}", test.is_ok()),
                    );
                }
                if eaten {
                    let _ = if down {
                        session.keys.KeyDown(wparam, lparam)
                    } else {
                        session.keys.KeyUp(wparam, lparam)
                    };
                }
                eaten
            }
        })
    }
}

#[cfg(windows)]
pub use win32::{filter_key, init, on_focus};

/// 非 Windows 构建：没有 TSF，全部退化（架构预留跨平台，见 SPEC §2.1）。
#[cfg(not(windows))]
pub fn init(_hwnd: isize) -> bool {
    false
}

#[cfg(not(windows))]
pub fn on_focus(_focused: bool) {}

#[cfg(not(windows))]
pub fn filter_key(_msg: u32, _wparam: usize, _lparam: isize) -> bool {
    false
}
