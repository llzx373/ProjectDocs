//! **阶段四 1.3（FR-2.6 后半 / 阶段二 E3）**：输入法合成串与候选窗口的定位。
//!
//! # 一句话
//!
//! 打开输入法（中文 / 日文 / 韩文）时，系统要在**光标附近**画出拼音串与候选列表。
//! 默认它会自己挑一个位置 —— 常常盖住光标所在的那一行。本模块算出「该画在哪」，
//! 再由调用方通过 `ImmSetCompositionWindow` / `ImmSetCandidateWindow` 告诉系统。
//!
//! # 现状（1.3 之前）与它缺的那一块
//!
//! 阶段二记的原文（[RESULTS §17 E3](../phase-2/RESULTS.md)）：
//!
//! > `WM_CHAR` 只收可打印字符，`Enter`/`Esc`/`Backspace` 走 `WM_KEYDOWN`，所以
//! > **不丢字符、不吞字符**这两条最低要求满足；但**没有** `WM_IME_*` 处理，
//! > 候选窗口位置由系统决定（可能盖住光标附近）。
//!
//! 也就是说：**上屏的字符本来就对**（`WM_CHAR` 在合成结束时给出最终结果），
//! 缺的只是「候选框画在哪」。所以本批次**不改输入路径**（那条已经是好的），
//! 只补位置这一件事 —— 这也是为什么它比「重写一遍 IME」便宜得多。
//!
//! # 两类窗口，两个原点（这是最容易写错的地方）
//!
//! | 窗口 | API | 坐标原点 |
//! |---|---|---|
//! | 合成串（拼音本身）| `ImmSetCompositionWindow` | **客户区**左上角 |
//! | 候选列表 | `ImmSetCandidateWindow` | **屏幕**左上角 |
//!
//! 两者原点不同是 Win32 的历史遗留：`COMPOSITIONFORM.ptCurrentPos` 用客户区坐标，
//! `CANDIDATEFORM.ptCurrentPos` 用屏幕坐标。把它们弄混的后果是「候选框跑到窗口外
//! 或被标题栏吃掉」—— 一个只在特定 DPI / 窗口位置上才露头的 bug。所以本模块把
//! 「客户区坐标 → 屏幕坐标」这一步显式写成一个函数（[`candidate_point`]），
//! 并**只在这里**做 `ClientToScreen`。
//!
//! # 为什么定位逻辑可以完整单测
//!
//! [`composition_point`] 与 [`candidate_point`] 都是**纯算术**（输入是光标矩形 +
//! 客户区原点，输出是一个点），一个 Win32 类型都不出现。真正调 `ImmSet*` 的只有
//! [`place_at_caret`]，而它只是一层薄壳。于是「候选框该在光标的下一行」这条判据
//! 能在 `cargo test` 里钉住，而不是靠肉眼在中文输入法下看。

/// 合成串相对光标顶部的**下移量**（逻辑像素，96 DPI）。
///
/// # 为什么是「光标底 + 一点点」而不是「与光标同一行」
///
/// 合成串（正在输入的拼音）若与正文**同一行**，它会盖住光标右边的字 —— 而用户
/// 往往正是在看着那几个字判断自己拼得对不对。放到下一行行首附近（几像素）既不挡
/// 正文，又紧跟光标。3 px 是「视觉上贴着、又确实在下面」的最小量。
pub const COMPOSITION_GAP: i32 = 3;

/// 算出**合成串窗口**的点（**客户区坐标**）。
///
/// # 参数
///
/// - `caret`：光标矩形 `(x, y, w, h)`，**相对正文区左上角**（就是
///   `AppState::caret_px` 那个值，由 `caret::caret_rect` 产出）。
/// - `text_origin`：正文区（文字起点）相对**客户区**左上角的偏移 `(x, y)`。
///   行号槽宽度 + 左边距 + 标签栏高度都折算在这里。
///
/// # 返回
///
/// 合成串窗口左上角的客户区坐标 `(x, y)`：与光标**左缘对齐**、在光标**底部之下**
/// [`COMPOSITION_GAP`] 像素处。
///
/// 光标不可见（`caret == None`）时返回 `None` —— 那时调 `ImmSet*` 没有意义
/// （系统会用自己的位置，与「我们不知道光标在哪」是同一件事）。
pub fn composition_point(caret: Option<(i32, i32, i32, i32)>, text_origin: (i32, i32)) -> Option<(i32, i32)> {
    let (cx, cy, _cw, ch) = caret?;
    Some((
        text_origin.0 + cx,
        text_origin.1 + cy + ch + COMPOSITION_GAP,
    ))
}

/// 输入法问「光标在屏幕上哪儿」时的答案（`IMR_QUERYCHARPOSITION`）。
///
/// # 为什么这条消息是「豆包打不进字」的真正原因
///
/// `WM_IME_REQUEST`（**0x0288**）是**输入法发问、窗口回答**的消息，`wParam` 是
/// `IMR_*`。合成串摆在哪里，靠的是这个提问的答案 —— `wParam = 6`
/// （`IMR_QUERYCHARPOSITION`）时窗口必须把 `IMECHARPOSITION` 填好并返回 `TRUE`；
/// 返回 `FALSE`（`DefWindowProc` 的默认行为）等于告诉输入法「我不知道光标在哪」。
///
/// 本程序原来就是那个「不知道」：日志里那一串被误读成
/// `WM_IME_STARTCOMPOSITION wparam=0x6` 的行，其实是豆包在连问
/// `IMR_QUERYCHARPOSITION`，而每一问都被 `DefWindowProc` 回了 0。它拿不到位置，
/// 就把合成收起来不干了 —— 用户看到的就是「拼音打不进去」。
///
/// # 字段（`IMECHARPOSITION`）
///
/// | 字段 | 这里给什么 |
/// |---|---|
/// | `dwSize` | 结构体大小（输入法用它校验版本，必须填） |
/// | `dwCharPos` | 光标在文档里的字符偏移 —— 我们不提供（填 0），只被「重转换」用 |
/// | `pt` | **屏幕**坐标：光标左上角（`ClientToScreen` 之后，由调用方加） |
/// | `cLineHeight` | 一行的高度（光标矩形的高度就是行高） |
/// | `rcDocument` | 文档窗口的**客户区**矩形（屏幕坐标） |
///
/// 返回的是**客户区**坐标的那一半；屏幕转换留给调用方（`ClientToScreen` 要窗口
/// 句柄，而这里保持纯算术、可单测）。
pub fn char_position(caret: (i32, i32, i32, i32)) -> CharPosition {
    let (x, y, _w, h) = caret;
    CharPosition {
        x,
        y,
        line_height: h.max(1),
        char_pos: 0,
    }
}

/// [`char_position`] 的答案（客户区坐标）。
///
/// 定义在 `char_position` **之后**（先看「怎么算」，再看「算出什么」），
/// 与 `composition_point` / `candidate_point` 同一节。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CharPosition {
    /// 光标左上角的 x（客户区）。
    pub x: i32,
    /// 光标左上角的 y（客户区）。
    pub y: i32,
    /// 行高（`cLineHeight`）。
    pub line_height: i32,
    /// 光标在文档里的字符偏移（`dwCharPos`）。
    pub char_pos: u32,
}
/// 算出**候选列表**的点（**屏幕坐标**）。
///
/// # 为什么它不是 `composition_point` 的直接复用
///
/// 原点不同（见模块文档的表）：候选列表要**屏幕**坐标，所以这里是「客户区点 →
/// 屏幕点」。把 `ClientToScreen` 的结果作为参数传进来（而不是在这里调 Win32），
/// 是为了让这个函数保持纯算术、可单测。
///
/// # 参数
///
/// - `composition`：`composition_point` 的输出（客户区坐标）。
/// - `client_to_screen`：客户区原点在屏幕上的位置 `(x, y)`（由 `ClientToScreen((0,0))` 得到）。
pub fn candidate_point(composition: (i32, i32), client_to_screen: (i32, i32)) -> (i32, i32) {
    (
        client_to_screen.0 + composition.0,
        client_to_screen.1 + composition.1,
    )
}

#[cfg(test)]
mod tests;

// ── 诊断：`PDC_IME_LOG=<文件>`（只在这条环境变量被设成非空路径时才写）────────
//
// # 为什么输入法问题要有一个**消息级**日志
//
// 用户报的是「豆包输入法打不进字，Windows 自带输入法正常」。这两者在本机
// **都是 TSF 文本服务**（注册表里都只有 `HKCU\Software\Microsoft\CTF\TIP\{clsid}`
// 一项，没有 IMM32 的 `Keyboard Layouts` 入口），差别只在于：
//
// | 输入法 | 实现 | 在「不是 TSF 的应用」里靠什么工作 |
// |---|---|---|
// | 微软拼音 | TSF | 系统的 CUAS 桥（把 TSF 事件翻译成 `WM_IME_*` + `WM_CHAR`）|
// | 豆包输入法 | TSF（`tsf-oime.dll` + `tsf-oime-core.dll`）| 同样只能走 CUAS —— 但它**没走通** |
//
// 「没走通」可能是三种完全不同的原因，而它们对应的**修法完全不同**：
//
// 1. 输入法根本没拿到键盘事件 → 日志里只有 `WM_KEYDOWN`（字母原样进文档）；
// 2. 拿到了但没有文本存储可写（CUAS 没接上）→ 日志里**连** `WM_IME_*` 都没有；
// 3. 写进去了但结果没送回来 → 日志里有 `WM_IME_COMPOSITION` 而没有 `WM_CHAR`。
//
// 猜不出来，只能看。所以这里是「一条消息一行」的日志：谁来过、带着什么参数。
// 它不进 `--help`（诊断开关，与 `PDC_DEBUG_*` 同一族），也不改变任何行为：
// 没设环境变量时 `logging()` 是一次原子读，每条消息多几纳秒。

/// 这条消息值不值得记（输入法相关的那一小撮）。
///
/// 只记这几类：按键（`WM_KEYDOWN` / `WM_KEYUP` / `WM_SYSKEYDOWN`）、字符
/// （`WM_CHAR` / `WM_SYSCHAR` / `WM_IME_CHAR`）、输入法自己的消息（`WM_IME_*`）、
/// 焦点（`WM_SETFOCUS` / `WM_KILLFOCUS` / `WM_ACTIVATE`）与输入法切换
/// （`WM_INPUTLANGCHANGE` / `WM_INPUTLANGCHANGEREQUEST`）。
///
/// 其余消息（鼠标、绘制、定时器）一律不记：它们每秒几十条，会把那几行关键证据
/// 冲掉 —— 而这条日志唯一的价值是「一眼看出输入法到底有没有说话」。
pub fn interesting_message(msg: u32) -> bool {
    matches!(
        msg,
        // WM_KEYDOWN / WM_KEYUP / WM_CHAR / WM_SYSKEYDOWN / WM_SYSKEYUP / WM_SYSCHAR
        0x0100..=0x0106
        // WM_SETFOCUS / WM_KILLFOCUS
        | 0x0007 | 0x0008
        // WM_ACTIVATE
        | 0x0006
        // WM_IME_*：0x0281..=0x0286 那一段（SETCONTEXT / NOTIFY / CONTROL /
        // COMPOSITIONFULL / SELECT / CHAR）、WM_IME_REQUEST(0x0288)、
        // WM_IME_KEYDOWN/UP(0x0290/0x0291)，以及**不在这两段里**的
        // WM_IME_STARTCOMPOSITION / ENDCOMPOSITION / COMPOSITION(0x010D..=0x010F)。
        // 头一行那个 `..=0x0106` 的区间**不含**它们 —— 少了这一条，
        // 「合成串开始/结束」这两个关键事件在日志里根本不会出现。
        | 0x010D..=0x010F
        | 0x0281..=0x028D
        | 0x0290..=0x0291
        // WM_INPUTLANGCHANGE / WM_INPUTLANGCHANGEREQUEST
        | 0x0051 | 0x0050
    )
}

#[cfg(windows)]
mod diag {
    use std::io::Write;
    use std::sync::{Mutex, OnceLock};

    static SINK: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();
    static T0: OnceLock<std::time::Instant> = OnceLock::new();

    /// 日志目的地（`PDC_IME_LOG` 指的文件）；没设时返回 `None`。
    fn sink() -> Option<&'static Mutex<std::fs::File>> {
        SINK.get_or_init(|| {
            let path = std::env::var_os("PDC_IME_LOG")?;
            if path.is_empty() {
                return None;
            }
            let file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(std::path::Path::new(&path))
                .ok()?;
            T0.get_or_init(std::time::Instant::now);
            Some(Mutex::new(file))
        })
        .as_ref()
    }

    /// 日志开着吗（热路径上只问这个：一次原子读）。
    #[inline]
    pub fn logging() -> bool {
        sink().is_some()
    }

    /// 写一行：`<ms>\t<事件>\t<细节>`，**立刻 flush** —— 崩溃/被杀的进程也要留下证据。
    pub fn line(event: &str, detail: &str) {
        let Some(sink) = sink() else {
            return;
        };
        let ms = T0.get_or_init(std::time::Instant::now).elapsed().as_millis();
        if let Ok(mut f) = sink.lock() {
            let _ = writeln!(f, "{ms}\t{event}\t{detail}");
            let _ = f.flush();
        }
    }

    /// 一条窗口消息。
    pub fn message(msg: u32, wparam: usize, lparam: isize) {
        // 消息号带名字（读日志的人不必背 `0x281` = `WM_IME_SETCONTEXT`）。
        //
        // # 这张表的第一版是错的，而那条错误把诊断带偏了一整天
        //
        // 第一版按「`WM_IME_*` 从 0x0281 起连续排」推出来的，于是把
        // `0x0288` 写成 `WM_IME_STARTCOMPOSITION`。真实的表里
        // **`WM_IME_STARTCOMPOSITION` 是 0x010D**（紧挨着 `WM_IME_COMPOSITION`
        // 那两个），`0x0288` 是 **`WM_IME_REQUEST`** —— 一个**由输入法发问、
        // 由窗口回答**的消息。于是那天所有「豆包只发了 STARTCOMPOSITION 就没了」
        // 的结论都建立在错误的名字上：它其实一直在问 `IMR_QUERYCHARPOSITION`
        // （`wparam = 6`），而我们用 `DefWindowProc` 回了 0 —— 输入法拿不到
        // 光标位置，就不再往下走了。
        //
        // 教训写在这里：**消息号要照 winuser.h 抄，不要按「看起来连续」推**。
        // 值见 `windows` crate 的 `Win32::UI::Input::Ime`（`WM_IME_*` 常量）。
        let name = match msg {
            0x0100 => "WM_KEYDOWN",
            0x0101 => "WM_KEYUP",
            0x0102 => "WM_CHAR",
            0x0103 => "WM_CHAR(dead?)",
            0x0104 => "WM_SYSKEYDOWN",
            0x0105 => "WM_SYSKEYUP",
            0x0106 => "WM_SYSCHAR",
            0x0006 => "WM_ACTIVATE",
            0x0007 => "WM_SETFOCUS",
            0x0008 => "WM_KILLFOCUS",
            0x0050 => "WM_INPUTLANGCHANGEREQUEST",
            0x0051 => "WM_INPUTLANGCHANGE",
            0x010D => "WM_IME_STARTCOMPOSITION",
            0x010E => "WM_IME_ENDCOMPOSITION",
            0x010F => "WM_IME_COMPOSITION",
            0x0281 => "WM_IME_SETCONTEXT",
            0x0282 => "WM_IME_NOTIFY",
            0x0283 => "WM_IME_CONTROL",
            0x0284 => "WM_IME_COMPOSITIONFULL",
            0x0285 => "WM_IME_SELECT",
            0x0286 => "WM_IME_CHAR",
            0x0288 => "WM_IME_REQUEST",
            0x0290 => "WM_IME_KEYDOWN",
            0x0291 => "WM_IME_KEYUP",
            _ => "?",
        };
        // `WM_IME_REQUEST` 的 `wParam` 是 `IMR_*`：不打出来的话日志里只有
        // 「`WM_IME_REQUEST wparam=0x6`」，读的人还得去查表才知道那是「问光标位置」。
        let extra = match (msg, wparam as u32) {
            (0x0288, 0x0001) => " (IMR_COMPOSITIONWINDOW)",
            (0x0288, 0x0002) => " (IMR_CANDIDATEWINDOW)",
            (0x0288, 0x0003) => " (IMR_COMPOSITIONFONT)",
            (0x0288, 0x0004) => " (IMR_RECONVERTSTRING)",
            (0x0288, 0x0005) => " (IMR_CONFIRMRECONVERTSTRING)",
            (0x0288, 0x0006) => " (IMR_QUERYCHARPOSITION)",
            (0x0288, 0x0007) => " (IMR_DOCUMENTFEED)",
            _ => "",
        };
        line(
            name,
            &format!("msg=0x{msg:04x} wparam=0x{wparam:x} lparam=0x{lparam:x}{extra}"),
        );
    }
}

#[cfg(windows)]
pub use diag::{line as log_line, logging as log_enabled, message as log_message};

/// 非 Windows 构建：没有 IME 消息，诊断也什么都不做。
#[cfg(not(windows))]
pub fn log_enabled() -> bool {
    false
}

#[cfg(not(windows))]
pub fn log_line(_event: &str, _detail: &str) {}

#[cfg(not(windows))]
pub fn log_message(_msg: u32, _wparam: usize, _lparam: isize) {}

#[cfg(windows)]
mod win32 {
    use windows::Win32::Foundation::{HWND, POINT};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::Input::Ime::{
        ImmGetContext, ImmReleaseContext, ImmSetCandidateWindow, ImmSetCompositionWindow,
        CANDIDATEFORM, COMPOSITIONFORM, CFS_CANDIDATEPOS, CFS_POINT,
    };

    /// 把合成串窗口与候选列表都放到 `composition`（客户区坐标）那个点。
    ///
    /// # 失败一律静默
    ///
    /// `ImmGetContext` 在没有输入法上下文时返回空句柄（比如焦点在别的窗口、或这个
    /// 窗口根本没打开 IME）。那时**什么都不做**是正确行为 —— 系统会用它自己的位置，
    /// 而「报错」只会把一个正常情形当成异常。本函数因此不返回 `Result`。
    ///
    /// # 只在这个函数里碰 `Imm*`
    ///
    /// 与模块文档同一条纪律：定位的**算术**在上面的纯函数里，这里只有「拿到上下文 →
    /// 设置 → 释放」三步。单测覆盖不到 GDI/IMM，但覆盖得到「该传到哪个点」。
    pub fn place_at_caret(hwnd: HWND, composition: (i32, i32)) {
        // SAFETY: hwnd 是本线程的窗口；ImmGetContext 在无 IME 时返回空句柄，
        // 下面每个分支都先判空。ImmSet* 只读我们提供的栈上结构。
        unsafe {
            let himc = ImmGetContext(hwnd);
            if himc.0.is_null() {
                return;
            }
            let form = COMPOSITIONFORM {
                dwStyle: CFS_POINT,
                ptCurrentPos: POINT {
                    x: composition.0,
                    y: composition.1,
                },
                rcArea: Default::default(),
            };
            let _ = ImmSetCompositionWindow(himc, &form);
            // 候选列表要**屏幕**坐标：先把客户区原点转到屏幕，再用**被测的那个纯函数**
            // 算点（而不是在这里另写一遍加法 —— 那样单测覆盖的就不是生产路径了）。
            let mut origin = POINT { x: 0, y: 0 };
            let screen = if ClientToScreen(hwnd, &mut origin).as_bool() {
                super::candidate_point(composition, (origin.x, origin.y))
            } else {
                // 转不了（窗口不在任何显示器的可见区域）：退回客户区坐标。
                // 候选框位置可能不对，但比 panic 好，且这是极罕见的瞬态。
                composition
            };
            let cand = CANDIDATEFORM {
                dwIndex: 0,
                dwStyle: CFS_CANDIDATEPOS,
                ptCurrentPos: POINT {
                    x: screen.0,
                    y: screen.1,
                },
                rcArea: Default::default(),
            };
            let _ = ImmSetCandidateWindow(himc, &cand);
            let _ = ImmReleaseContext(hwnd, himc);
        }
    }

    /// **诊断**：把「这个进程眼里输入法是什么状态」写进 `PDC_IME_LOG`。
    ///
    /// # 记什么，以及每一条为什么值得记
    ///
    /// | 项 | 它回答的问题 |
    /// |---|---|
    /// | `hkl` / `klid` | 系统认为当前挂的是哪个键盘布局（TSF 输入法共用同一个「替代布局」，所以它**区分不出**豆包与微软拼音 —— 这一条本身就是证据）|
    /// | `imm_ctx` / `imm_open` | 本窗口有没有 IMM 上下文、输入法是否处于打开状态（CUAS 桥的前提）|
    /// | `msctf` / `tsf-oime*` | 输入法的 TSF DLL **有没有被加载进本进程**（最硬的一条：没加载 = 系统根本没让它接管）|
    /// | `active_profile` | TSF 自己认为的活动 TIP（CLSID + GUID + 人类可读描述）|
    pub fn startup_report(hwnd: isize) {
        if !super::log_enabled() {
            return;
        }
        let hwnd = HWND(hwnd as *mut core::ffi::c_void);
        // SAFETY: hwnd 由调用方保证是本线程的窗口；其余都是只读查询。
        unsafe {
            use windows::Win32::UI::Input::Ime::ImmGetOpenStatus;
            let hkl = windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout(0);
            super::log_line(
                "hkl",
                &format!(
                    "hkl=0x{:08x} tid={}",
                    hkl.0 as usize,
                    windows::Win32::System::Threading::GetCurrentThreadId()
                ),
            );
            // `KLID` 是 8 个十六进制字符 + NUL —— 这个 API 的缓冲区长度是**规定的** 9。
            let mut name = [0u16; 9];
            if windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayoutNameW(&mut name).is_ok()
            {
                let len = name.iter().position(|c| *c == 0).unwrap_or(name.len());
                super::log_line("klid", &String::from_utf16_lossy(&name[..len]));
            }
            let himc = ImmGetContext(hwnd);
            super::log_line(
                "imm",
                &format!(
                    "ctx_null={} open={}",
                    himc.0.is_null(),
                    if himc.0.is_null() { false } else { ImmGetOpenStatus(himc).as_bool() }
                ),
            );
            if !himc.0.is_null() {
                let _ = ImmReleaseContext(hwnd, himc);
            }
        }
        module_report("startup");
        profile_report();
    }

    /// **诊断**：进程退出前再报一次模块表。
    ///
    /// 输入法的 TSF DLL 是**按需加载**的（系统把活动 TIP 注入进程的那一刻才
    /// `LoadLibrary`）。所以「启动时没有、退出时有」正是「它确实被激活过」的证据，
    /// 而两次都没有就是「系统从来没让它进这个进程」。
    pub fn finish_report() {
        if !super::log_enabled() {
            return;
        }
        module_report("finish");
        // 退出时再报一次活动输入法：诊断「Win+Space 到底切到了谁」时，
        // 启动那条已经过期了（用户可能在窗口里切过）。
        profile_report();
    }

    /// 固定的几个模块名（**不枚举**：SPEC §7.1 的纪律，且诊断不需要全表）。
    fn module_report(when: &str) {
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        let mut parts = Vec::new();
        for name in [
            "msctf.dll",
            "msctfime.ime",
            "tsf-oime.dll",
            "tsf-oime-core.dll",
            "imebroker.exe",
        ] {
            let wide = windows::core::HSTRING::from(name);
            // SAFETY: 只查句柄，不加载、不释放。
            let loaded = unsafe { GetModuleHandleW(&wide) }.is_ok();
            parts.push(format!("{name}={}", if loaded { 1 } else { 0 }));
        }
        super::log_line("modules", &format!("{when}: {}", parts.join(" ")));
    }

    /// **诊断**：滚动到 TSF 的活动输入法（`ITfInputProcessorProfiles`）。
    ///
    /// # 为什么这不等于让本进程变成 TSF 应用
    ///
    /// `CLSID_TF_InputProcessorProfiles` 是一个**全局的**输入法配置管理器
    /// （与「本线程的 TSF 文档管理器」是两件事）。查它不会让本进程被当成 TSF 应用，
    /// 所以它是一次安全的观察 —— 这正是诊断阶段需要的东西。
    ///
    /// 失败一律静默：没有 TSF、或 COM 起不来，都只是「这条证据缺了」，
    /// 不该影响窗口里的任何行为。
    fn profile_report() {
        use windows::Win32::System::Com::{
            CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
        };
        use windows::Win32::UI::TextServices::{
            ITfInputProcessorProfiles, CLSID_TF_InputProcessorProfiles,
        };
        // SAFETY: COM 只在这里初始化一次；失败（已经初始化过）也继续 —— 查询是只读的。
        unsafe {
            let _hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let profiles: windows::core::Result<ITfInputProcessorProfiles> =
                CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER);
            match profiles {
                Ok(profiles) => {
                    // SAFETY: 只读查询；输出参数都是栈上变量。
                    //
                    // 注意接口的形状：`GetActiveLanguageProfile` 的第一个参数是
                    // **输入法的 CLSID**（不是 HKL）—— 所以它回答的是「这个 CLSID
                    // 在这个语言下当前是哪个 profile」。
                    let mut desc_seen = 0usize;
                    for clsid in [
                        // 豆包输入法（本机注册表里的 `Doubao IME Text Service`）
                        windows::core::GUID::from_u128(
                            0x9D2B2E2B_3C93_4D2F_9D35_6EEB85F0D2B0,
                        ),
                        // 微软拼音（新）
                        windows::core::GUID::from_u128(
                            0x81D4E9C9_1D3B_41BC_9E6C_4B40BF79E35E,
                        ),
                        // 微软五笔
                        windows::core::GUID::from_u128(
                            0x82590C13_F4E1_44F5_88E5_F2A3B8D4B6F2,
                        ),
                    ] {
                        let (mut langid, mut guid) = (0u16, Default::default());
                        let active = profiles
                            .GetActiveLanguageProfile(&clsid, &mut langid, &mut guid)
                            .is_ok();
                        let text = if active {
                            profiles
                                .GetLanguageProfileDescription(&clsid, langid, &guid)
                                .map(|b| b.to_string())
                                .unwrap_or_default()
                        } else {
                            String::new()
                        };
                        super::log_line(
                            "profile",
                            &format!(
                                "clsid={{{:?}}} langid=0x{langid:04x} guid={{{:?}}} active={active} desc={text}",
                                clsid, guid
                            ),
                        );
                        desc_seen += 1;
                    }
                    super::log_line("profile", &format!("checked={desc_seen}"));
                }
                Err(e) => super::log_line("profile", &format!("cocreate failed: {e}")),
            }
        }
    }
}

#[cfg(windows)]
pub use win32::{finish_report, place_at_caret, startup_report};

/// 非 Windows 构建：没有 IMM，什么也不做（架构预留跨平台，见 SPEC §2.1）。
#[cfg(not(windows))]
pub fn place_at_caret(_hwnd: isize, _composition: (i32, i32)) {}

/// 非 Windows 构建：没有 TSF，诊断报空。
#[cfg(not(windows))]
pub fn startup_report(_hwnd: isize) {}

#[cfg(not(windows))]
pub fn finish_report() {}
