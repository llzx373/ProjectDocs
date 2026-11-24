//! **未保存确认**：关窗时该弹什么、该做什么（P6 / NFR-2.1 / FR-2.7 收尾）。
//!
//! # 这一层为什么是**纯逻辑**（这是本模块存在的全部理由）
//!
//! `WM_CLOSE` 到达时窗口过程只有 `HWND`，而「要不要问用户」「问完该做什么」是**决策**，
//! 不是 Win32 调用。把决策抽成一个不碰 `HWND`、不碰 GDI、不碰文件系统的函数
//! （[`decide`]），于是三个分支（有 dirty / 无 dirty / 保存在进行 / 保存失败）
//! 可以在 `cargo test` 里被逐个钉住 —— 而不是靠「手动关一下窗口看看」。
//!
//! # 交互方案：**正文区三选一面板**，不是模态子窗口
//!
//! 两个候选与取舍：
//!
//! | 方案 | 做法 | 代价 |
//! |---|---|---|
//! | 模态子窗口（自绘 `CreateWindowExW` + 自己的消息循环） | 一个**真的**窗口，`EnableWindow(owner, FALSE)` | 要多一个窗口类、一个窗口过程、一套焦点/键盘路由，还要在 `WM_CLOSE` 里跑一个**嵌套消息循环** —— 而 `WM_CLOSE` 里跑嵌套循环正是「关不掉窗口」这类 bug 的温床（用户在嵌套循环里再点关闭键） |
//! | **正文区三选一面板**（本模块选的） | 复用 `Ctrl+G` 输入条那条已经存在的「画在正文区顶部」的机制 | **不是模态的**：`WM_CLOSE` 里我们**不**退出，只把面板画出来；用户改主意可以按 `Esc` 继续编辑。真实模态性靠「面板开着时 `WM_CLOSE` 只重新画面板」这一点达成 —— 连续按关闭键不会绕过它 |
//!
//! 选后者。三条理由：
//!
//! 1. **零新窗口类**：本仓库不引入 GUI 框架（需求原文），而子窗口方案等于自己再写
//!    半个框架。面板方案复用 `view::draw_frame` 已有的输入条绘制（一次 `FillRect` +
//!    一行 `DrawTextW`）。
//! 2. **键盘即答案**：三个选项各有一个键（`S` 保存并退出 / `N` 不保存退出 / `Esc` 取消），
//!    面板上直接印出来。子窗口方案里用户要么按 Tab 找按钮、要么我们手写焦点逻辑。
//! 3. **不嵌套消息循环**：`WM_CLOSE` 只是「投一个请求给主线程」（与 R5 起所有输入
//!    同一条邮箱），主线程在消息间隙画面板。**任何回调里都不跑第二个循环**。
//!
//! 被否决的第三个方案（用系统 `MessageBoxW`）：它满足「自绘」的反面 —— 需求明确说
//! 「本仓库不引入现成 GUI 框架；用一个模态子窗口或正文区的三选一面板，二选一」，
//! 而 `MessageBoxW` 既不是自绘也不是本仓库的绘制路径，且它自带一个嵌套循环。
//!
//! # 保存失败时不能退出（需求原文）
//!
//! [`Action::SaveThenQuit`] 只表示「请求保存」。保存是**异步**的（后台线程，见
//! `save_worker`），所以「保存成功后退出」由 [`decide_after_save`] 在保存完成的那一刻
//! 再判一次：成功 + 期间没有新编辑 → `Quit`；失败 → **`Stay`**，并让状态栏报错。

/// 用户在确认面板上的选择。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseChoice {
    /// 保存并退出。
    SaveAndQuit,
    /// 不保存退出（**仍然会写崩溃备份**，见 `recovery`）。
    DiscardAndQuit,
    /// 取消（回到文档继续编辑）。
    Cancel,
}

impl CloseChoice {
    /// 面板上印的键位与文字（测试断言它们的**稳定性**：截图脚本按这些字找面板）。
    ///
    /// 顺序是渲染顺序：`S` / `N` / `Esc`。为什么把「取消」放最后：它是**最安全**的
    /// 那个，读者的眼睛从左到右扫到它时已经看过两条要丢东西的选项。
    pub const ITEMS: [(&'static str, CloseChoice); 3] = [
        ("S 保存并退出", CloseChoice::SaveAndQuit),
        ("N 不保存退出", CloseChoice::DiscardAndQuit),
        ("Esc 取消", CloseChoice::Cancel),
    ];

    /// 按下的键 → 选择。只认三个键（大小写都收：`S` / `s`）。
    ///
    /// 为什么不收别的键（比如 `Y` / `N` 的 yes/no 惯例）：`N` 在这里是「不保存」，
    /// 而在一个「要不要保存」的问题里 `Y`/`N` 的答案含义相反（`N` = 不保存退出 vs
    /// `Y` = 保存？）。用**动词**的首字母（Save / No）比 yes/no 少一次歧义。
    pub fn from_key(ch: char) -> Option<Self> {
        match ch.to_ascii_lowercase() {
            's' => Some(Self::SaveAndQuit),
            'n' => Some(Self::DiscardAndQuit),
            _ => None,
        }
    }

    /// 面板上那一行文字（`保存并退出（S） · 不保存退出（N） · 取消（Esc）`）。
    pub fn panel_text(file_name: &str) -> String {
        format!(
            "「{file_name}」有未保存的改动 —— {} ／ {} ／ {}",
            Self::ITEMS[0].0, Self::ITEMS[1].0, Self::ITEMS[2].0
        )
    }
}

/// 关窗时要做的**一件事**。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// 直接退出（没有未保存改动，或用户明确要求不保存）。
    ///
    /// 参数是「要不要**先写崩溃备份**」（NFR-2.1）。两种情况要写：
    /// ① 文档 dirty 且用户选了「不保存退出」；② 只读文档被编辑过（不该发生，但写了无害）。
    Quit {
        /// 是否在退出前把未保存内容写进备份。
        backup: bool,
    },
    /// 弹确认面板，**不退出**。
    Ask,
    /// 请求保存，**保存成功之后**再决定退不退（见 [`decide_after_save`]）。
    SaveThenQuit,
    /// 什么都不做：已经有一个确认面板开着（用户又按了一次关闭键），或保存已经在跑。
    ///
    /// # 为什么这比「再弹一次」正确
    ///
    /// 「点关闭 → 弹窗 → 再点关闭」在模态会话里很常见。若第二条 `WM_CLOSE` 也变成
    /// `Ask`，就会有两条「请确认」的请求排在邮箱里，用户按一次 `S` 只消费掉一条 ——
    /// 面板关掉、窗口还在，用户以为保存并退出了。所以第二条必须是 no-op。
    Ignore,
}

/// 关窗时的**全部输入**（一个值，让决策函数是纯的）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloseContext {
    /// 文档是否 dirty（`Document::is_dirty()`）。
    pub dirty: bool,
    /// 是否有保存在进行（`WindowRun::save_job.is_some()`）。
    pub saving: bool,
    /// 确认面板是否已经开着。
    pub asking: bool,
    /// 有没有文档（打开失败 / 没有文件时没有可保存的东西）。
    pub has_doc: bool,
    /// 命令行要求「不问就走」（`--quit-without-save`）。
    ///
    /// 它**仍然写备份**：脚本要的是「不要卡在一个对话框上」，不是「丢掉我的数据」。
    /// 这个区别写在这里，也写在 `--help` 的「风险」那一行里。
    pub force_quit: bool,
}

/// 决策：关窗时该做什么。
///
/// 判据的顺序**就是优先级**，四条都值得单独说：
///
/// ```text
/// ① asking        → Ignore       （用户连按关闭键；不能排两条 Ask）
/// ② !dirty        → Quit{false}  （没有改动 → 什么都不问，最短路）
/// ③ force_quit    → Quit{true}   （--quit-without-save：不问，但写备份）
/// ④ saving        → SaveThenQuit? 不 —— 见下
/// ⑤ dirty         → Ask
/// ```
///
/// 第 ④ 条的真实规则是：**保存正在进行时不弹新面板**，而是让「保存 + 关窗」这件事
/// 挂在那个已经在跑的保存上。`Action::SaveThenQuit` 在那种情形下会让 `app` 置一个
/// 「保存完成后退出」的标志；如果用户想连保存一起取消，面板里给的是 `Esc 取消` ——
/// 也就是「回到文档」，此时状态栏上「保存中…（Esc 取消）」仍然有效。
pub fn decide(ctx: &CloseContext) -> Action {
    if ctx.asking {
        return Action::Ignore;
    }
    if !ctx.has_doc {
        // 打开失败 / 根本没有文档：没有东西可保存，也没有东西要问。
        return Action::Quit { backup: false };
    }
    if !ctx.dirty && !ctx.saving {
        return Action::Quit { backup: false };
    }
    if ctx.force_quit {
        // `--quit-without-save`：不问，但**写备份**。
        return Action::Quit {
            backup: ctx.dirty,
        };
    }
    if ctx.saving {
        // 保存已经在跑：不弹新面板，直接把它变成「保存完就退出」。
        return Action::SaveThenQuit;
    }
    Action::Ask
}

/// 用户的按钮 → 动作。
pub fn resolve(choice: CloseChoice, ctx: &CloseContext) -> Action {
    match choice {
        CloseChoice::Cancel => Action::Ignore,
        CloseChoice::SaveAndQuit => {
            if !ctx.has_doc {
                // 没有文档可保存（打开失败）：「保存并退出」退化成「退」。
                Action::Quit { backup: false }
            } else {
                Action::SaveThenQuit
            }
        }
        CloseChoice::DiscardAndQuit => Action::Quit {
            // dirty 才需要备份；不 dirty 时「不保存退出」== 直接退出。
            backup: ctx.dirty,
        },
    }
}

/// 一次「为退出而保存」结束之后的第二个决策。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterSave {
    /// 保存成功 → 退出。
    Quit,
    /// 保存失败 / 被取消 → **不退出**，回文档并报错（需求原文）。
    Stay,
}

/// 保存结束之后：能不能退。
///
/// `edited_during` 来自 `save_worker::FinishedSave::edited_during`：保存写的是
/// **快照那一刻**的内容，若期间用户又敲了字，磁盘上的内容比屏幕上的旧 ——
/// 此时退出就是丢那些字。所以那种情形**不能退**（与 `poll_save` 的收口语义一致）。
pub fn decide_after_save(ok: bool, cancelled: bool, edited_during: bool) -> AfterSave {
    if cancelled || !ok || edited_during {
        AfterSave::Stay
    } else {
        AfterSave::Quit
    }
}

