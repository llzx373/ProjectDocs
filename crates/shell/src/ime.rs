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
}

#[cfg(windows)]
pub use win32::place_at_caret;

/// 非 Windows 构建：没有 IMM，什么也不做（架构预留跨平台，见 SPEC §2.1）。
#[cfg(not(windows))]
pub fn place_at_caret(_hwnd: isize, _composition: (i32, i32)) {}
