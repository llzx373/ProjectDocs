//! **未保存确认**：关窗时该弹什么、该做什么（P6 / NFR-2.1 / FR-2.7 收尾）。
//!
//! # 这一层为什么是**纯逻辑**（这是本模块存在的全部理由）
//!
//! `WM_CLOSE` 到达时窗口过程只有 `HWND`，而「要不要问用户」「问完该做什么」是**决策**，
//! 不是 Win32 调用。把决策抽成一个不碰 `HWND`、不碰 GDI、不碰文件系统的函数
//! （[`decide`]），于是三个分支（有 dirty / 无 dirty / 保存在进行 / 保存失败）
//! 可以在 `cargo test` 里被逐个钉住 —— 而不是靠「手动关一下窗口看看」。
//!
//! # 交互方案：**自绘的模态对话框**（居中卡片 + 三个按钮）
//!
//! 用户给的验收口径（原文）：
//!
//! > 关闭的时候应该是弹出对话框，而不是在上面显示一个提示，让我选择放弃修改，
//! > 还是保存，还是取消这种操作。
//!
//! 所以本模块交付的是一个**看得见是"对话框"的东西**：正文区正中一块卡片，
//! 一行标题、一行说明（哪个文件有未保存改动）、三个**按钮**（保存 / 放弃修改 / 取消）。
//! 按钮可以**鼠标点**，也可以 `Tab` / `←` `→` 移动焦点后按 `Enter`，还可以按各按钮上
//! 印着的加速键（`S` / `N` / `Esc`）—— 三条路通向同一个 [`CloseChoice`]。
//!
//! ## 与三个被否决方案的对比（都写在代码之前，免得后来者再试一遍）
//!
//! | 方案 | 为什么不用 |
//! |---|---|
//! | ~~正文区顶部提示条~~（本模块的旧实现） | 用户明确说不要它：「不是在上面显示一个提示」。一条与 `Ctrl+G` 输入条同款的横条看起来像**状态提示**，而不像「现在必须回答的问题」；它也没有可点的按钮 |
//! | 系统 `MessageBoxW` / `TaskDialog` | 不是自绘（需求原文：不引入现成 GUI 框架），且**自带嵌套消息循环** —— 应用在 `WM_CLOSE` 里跑第二个循环，用户在循环里再按关闭键就是「关不掉的窗口」的经典来源 |
//! | 真的子窗口（`CreateWindowExW` + `EnableWindow(owner, FALSE)`） | 要多一个窗口类、一个窗口过程、一套焦点/键盘路由、一套 DPI 处理，等于自己再写半个框架；而本仓库的绘制路径全部是 `view::draw_frame` 里的 `FillRect` + `DrawTextW` |
//!
//! ## 「模态」是怎么做到的（**不**靠嵌套循环）
//!
//! 对话框开着时：
//!
//! - `WM_CLOSE` 只重画对话框，**不**退出（[`decide`] 的 `asking` 分支）；
//! - 键盘只回答这个问题（`app::key_ops` 的 `close_prompt_open()` 早返回）；
//! - 字符一个都不进文档（`app::char_route` 的同一档）；
//! - 鼠标点正文/侧栏/标签栏全都被吞掉（`app::wnd_proc` 的 `WM_LBUTTONDOWN` 分支）。
//!
//! 于是「连续按关闭键」绕不过它 —— 这就是需求要的模态语义，而主线程**一次**
//! 消息循环都没有嵌套。
//!
//! # 布局为什么也在这个模块里（而不是 `view`）
//!
//! 因为**点到的矩形**与**画出的矩形**必须来自同一次计算。`view` 只按这里给出的矩形
//! 填色写字，`app` 只按同一份矩形做命中测试 —— 两边都不自己算坐标，于是
//! 「按钮画在左边、点起来却在右边」在结构上不可能发生。这一层仍是纯算术
//! （`crate::chrome::Rect` + 一个 `f32` 缩放），所以居中/边界/命中都能在 `cargo test`
//! 里钉住，不必靠肉眼点一遍。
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
    /// 按下的键 → 选择。只认两个字母键（大小写都收：`S` / `s`）。
    ///
    /// 为什么不收别的键（比如 `Y` / `N` 的 yes/no 惯例）：`N` 在这里是「不保存」，
    /// 而在一个「要不要保存」的问题里 `Y`/`N` 的答案含义相反（`N` = 不保存退出 vs
    /// `Y` = 保存？）。用**动词**的首字母（Save / No）比 yes/no 少一次歧义。
    ///
    /// `Esc`（取消）不在这张表里：它是**对话框级**的出口（[`BUTTONS`] 里那个按钮的
    /// 加速键是 `Esc` 这个事实由 `Dialog` 的实现单独处理），而 `from_key` 只回答
    /// 「这个**字符**是不是某个选项」。
    pub fn from_key(ch: char) -> Option<Self> {
        match ch.to_ascii_lowercase() {
            's' => Some(Self::SaveAndQuit),
            'n' => Some(Self::DiscardAndQuit),
            _ => None,
        }
    }
}

/// 对话框上的一个按钮：文字 + 加速键 + 它代表的答案。
///
/// # 为什么加速键是独立字段而不是塞进 `label`
///
/// 按钮文字（`保存`）要**居中**画，而加速键（`S`）画在它右边一点点、颜色淡一档 ——
/// 那是两个不同的绘制动作。把它们拼成一个字符串（`保存(S)`）会让居中的是
/// 「保存(S)」而不是「保存」，五个字的按钮看起来会歪。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Button {
    /// 这个按钮代表哪个答案。
    pub choice: CloseChoice,
    /// 按钮上的字（**稳定契约**：截图脚本与 `close::tests` 按这些字找按钮）。
    pub label: &'static str,
    /// 印在右边那一小格里的加速键。
    pub accel: &'static str,
}

/// 对话框上的三个按钮，**顺序就是渲染顺序、`Tab` 顺序、命中顺序**。
///
/// 顺序的理由（Windows 自己的惯例 + 一个安全理由）：
///
/// 1. `保存` 在最左：它是这条路径上**最常见**的答案（改了东西就是想存下来）；
/// 2. `放弃修改` 在中间：它是有破坏性的那个，放在中间而不是最右，让它既不
///    紧挨着默认焦点（误按 `Enter` 打到它），也不在用户"顺手往右下角点"的位置；
/// 3. `取消` 在最右：`Esc` 的对应按钮，位置与系统对话框一致。
///
/// 默认焦点是 `保存`（[`Dialog::new`]），于是 `Enter` = 保存 —— 与用户按下关闭键
/// 时的意图一致；而 `Esc` 永远是取消，所以"想反悔"永远有一个零成本出口。
pub const BUTTONS: [Button; 3] = [
    Button {
        choice: CloseChoice::SaveAndQuit,
        label: "保存",
        accel: "S",
    },
    Button {
        choice: CloseChoice::DiscardAndQuit,
        label: "放弃修改",
        accel: "N",
    },
    Button {
        choice: CloseChoice::Cancel,
        label: "取消",
        accel: "Esc",
    },
];

/// 对话框的标题（画在卡片顶部，比正文重一档的颜色）。
pub const TITLE: &str = "有未保存的改动";

/// 对话框的说明行（说出**是哪个文件**，以及要用户做什么）。
///
/// 文件名放在最前面并加书名号：用户的视线一进对话框就先确认"是这份文件吗"，
/// 而这一条正是「我刚才改的是不是它」的答案。
pub fn message(file_name: &str) -> String {
    format!("「{file_name}」有未保存的改动。要保存它吗？")
}

// ── 几何：纯算术，可单测 ────────────────────────────────────────────────────
//
// 尺寸全部以**逻辑像素（96 DPI）**给出，由 `px()` 按当帧的 `scale` 换算 ——
// 与 `view::scale_px` 同一个口径，但这里不依赖 `view`（`close` 是纯模块，
// 连 `windows` 都不认识）。

/// 卡片的目标宽度（逻辑像素）。窄到一个长文件名的说明行放得下，又不至于占满整屏。
pub const WIDTH: i32 = 460;
/// 卡片的最小宽度：窗口被拖得很窄时先让它变窄，但不再小于这个值（再窄按钮就挤不下）。
pub const MIN_WIDTH: i32 = 300;
/// 卡片与正文区边缘的最小距离（窗口极窄/极矮时保证卡片不贴边）。
pub const MARGIN: i32 = 12;
/// 卡片内边距。
pub const PAD: i32 = 20;
/// 标题行高。
pub const TITLE_H: i32 = 24;
/// 说明行高。
pub const MESSAGE_H: i32 = 24;
/// 标题与说明之间。
pub const GAP_TITLE: i32 = 6;
/// 说明与按钮行之间。
pub const GAP_BUTTONS: i32 = 18;
/// 按钮高。
pub const BUTTON_H: i32 = 30;
/// 按钮最小宽度（与 `PAD` 一起决定按钮行的总宽）。
pub const BUTTON_MIN_W: i32 = 96;
/// 按钮之间的缝隙。
pub const BUTTON_GAP: i32 = 10;

/// 把逻辑像素换算成当帧的物理像素（四舍五入，与 `view::scale_px` 同一条规则）。
fn px(v: i32, scale: f32) -> i32 {
    (v as f32 * scale).round() as i32
}

/// 对话框的几何：卡片、标题、说明、三个按钮。
///
/// # 全部相对**客户区**（不是正文区）
///
/// 传入的 `body` 是正文区（`chrome` 之下、状态栏之上、侧边栏之右）的矩形，
/// 而卡片在它内部居中 —— 输出仍是客户区坐标，于是 `app` 的命中测试
/// （`WM_LBUTTONDOWN` 给的是客户区坐标）不需要任何换算。
///
/// # 极小窗口
///
/// 卡片宽先夹到 `MIN_WIDTH`，再夹到「正文区宽度 − 2×`MARGIN`」；正文区比
/// `MIN_WIDTH` 还窄时取后者（可能比 `MIN_WIDTH` 小，甚至 ≤ 0）。按钮行同理：
/// 每个按钮的宽度取 `BUTTON_MIN_W` 与「内宽均分后的槽位宽」中**较小**的那个 ——
/// 窗口很窄时三个按钮一起变窄，而不是互相重叠或跑到卡片外面。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    /// 卡片（含边框）。
    pub panel: crate::chrome::Rect,
    /// 标题行。
    pub title: crate::chrome::Rect,
    /// 说明行。
    pub message: crate::chrome::Rect,
    /// 三个按钮，顺序与 [`BUTTONS`] 一致。
    pub buttons: [(CloseChoice, crate::chrome::Rect); 3],
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            panel: crate::chrome::Rect::default(),
            title: crate::chrome::Rect::default(),
            message: crate::chrome::Rect::default(),
            buttons: [
                (BUTTONS[0].choice, crate::chrome::Rect::default()),
                (BUTTONS[1].choice, crate::chrome::Rect::default()),
                (BUTTONS[2].choice, crate::chrome::Rect::default()),
            ],
        }
    }
}

impl Layout {
    /// 有没有真的画出去（空布局 = 这一帧没画过对话框，命中测试必须返回 `None`）。
    pub fn is_empty(&self) -> bool {
        self.panel.is_empty()
    }

    /// 点在哪个按钮上（`None` = 不在任何按钮上；卡片内的空白也算 `None`）。
    ///
    /// 故意**不做**「点卡片外面 = 取消」：那会让"想看看后面那行字，于是点了一下"
    /// 变成一次静默的取消。关掉这个问题的只有三个按钮与 `Esc`。
    pub fn hit(&self, x: i32, y: i32) -> Option<CloseChoice> {
        self.buttons
            .iter()
            .find(|(_, r)| r.contains(x, y))
            .map(|(c, _)| *c)
    }

    /// 某个答案的按钮矩形（测试与像素断言用）。
    #[allow(dead_code)] // 目前没有调用者：留着当诊断 / 测试的入口（见上面的说明）
    pub fn button(&self, choice: CloseChoice) -> Option<crate::chrome::Rect> {
        self.buttons
            .iter()
            .find(|(c, _)| *c == choice)
            .map(|(_, r)| *r)
    }

    /// 第 `index` 个按钮的矩形（`focus` 索引 → 矩形）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn button_at(&self, index: usize) -> Option<crate::chrome::Rect> {
        self.buttons.get(index).map(|(_, r)| *r)
    }
}

/// 算出对话框的几何（纯算术：输入是正文区矩形 + DPI 缩放）。
pub fn layout(body: crate::chrome::Rect, scale: f32) -> Layout {
    let margin = px(MARGIN, scale);
    let pad = px(PAD, scale);
    let gap_t = px(GAP_TITLE, scale);
    let gap_b = px(GAP_BUTTONS, scale);
    let title_h = px(TITLE_H, scale);
    let message_h = px(MESSAGE_H, scale);
    let button_h = px(BUTTON_H, scale);
    let button_gap = px(BUTTON_GAP, scale);
    let button_min = px(BUTTON_MIN_W, scale);

    // 宽：目标宽度 → 不小于最小宽度 → 不大于「正文区宽度 − 两倍边距」。
    let avail = (body.width() - margin * 2).max(0);
    let w = px(WIDTH, scale).max(px(MIN_WIDTH, scale)).min(avail).max(0);
    let h = (pad * 2 + title_h + gap_t + message_h + gap_b + button_h).max(0);
    // 居中（窗口比卡片还小时左/上缘贴到正文区起点，不画到负数坐标上）。
    let left = body.left + ((body.width() - w) / 2).max(0);
    let top = body.top + ((body.height() - h) / 2).max(0);
    let panel = crate::chrome::Rect {
        left,
        top,
        right: left + w,
        bottom: top + h,
    };

    let inner_left = left + pad;
    let inner_right = (left + w - pad).max(inner_left);
    let title = crate::chrome::Rect {
        left: inner_left,
        top: top + pad,
        right: inner_right,
        bottom: top + pad + title_h,
    };
    let message = crate::chrome::Rect {
        left: inner_left,
        top: title.bottom + gap_t,
        right: inner_right,
        bottom: title.bottom + gap_t + message_h,
    };
    // 按钮行：右对齐（与 Windows 对话框一致），三个等宽。
    //
    // 宽度 = `BUTTON_MIN_W`，但不超过「内宽均分之后的槽位宽」(`slot_w`)：窗口很窄时
    // 三个按钮会一起变窄而不是互相重叠 —— 一个跑到卡片外面的按钮比一个窄按钮糟得多。
    let inner_w = (inner_right - inner_left).max(0);
    let slot_w = ((inner_w - button_gap * 2) / 3).max(0);
    let bw = button_min.min(slot_w).max(0);
    let buttons_top = message.bottom + gap_b;
    let mut buttons = [
        (BUTTONS[0].choice, crate::chrome::Rect::default()),
        (BUTTONS[1].choice, crate::chrome::Rect::default()),
        (BUTTONS[2].choice, crate::chrome::Rect::default()),
    ];
    for (i, slot) in buttons.iter_mut().enumerate() {
        let i = i as i32;
        // 从右往左排：最后一个贴住内右缘，前面的依次左移 —— 于是窗口变窄时
        // 先被压的是左边那两个（右缘永远与内边距对齐，视觉上不"飘"）。
        let right = inner_right - (2 - i) * (bw + button_gap);
        let left = (right - bw).max(inner_left);
        slot.1 = crate::chrome::Rect {
            left,
            top: buttons_top,
            right: right.max(left),
            bottom: buttons_top + button_h,
        };
    }
    Layout {
        panel,
        title,
        message,
        buttons,
    }
}

/// `Tab` / `←` `→` 的焦点移动（三个按钮之间**循环**）。
///
/// 循环而不是"到头停住"：对话框里只有三个东西，循环让 `Shift+Tab` 从第一个直接
/// 跳到最后一个 —— 而"到头停住"会让用户以为键盘坏了（焦点没了）。
pub fn step_focus(focus: usize, delta: i32) -> usize {
    let n = BUTTONS.len() as i32;
    ((focus as i32 + delta).rem_euclid(n)) as usize
}

/// 对话框的**运行时状态**（要画什么 + 焦点在哪 + 上一帧画出去的几何）。
///
/// # 为什么它同时装「文字」与「几何」
///
/// 文字是主线程在 `WM_CLOSE` 那一刻定下的（哪个文件、什么问题），几何是**每一帧**
/// 由 `paint` 重算并写回来的（窗口可能在这期间被拖动/缩放）。两者都在这里，
/// 于是 `AppState` 只需要一个 `Option<Dialog>` 就能让窗口过程回答三个问题：
/// 键盘往哪走（焦点）、鼠标点到了谁（几何）、这一帧画不画（`Some`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dialog {
    /// 标题（UTF-16，已经是"要画的那份"）。
    pub title: Vec<u16>,
    /// 说明行。
    pub message: Vec<u16>,
    /// 焦点落在第几个按钮（下标，`0..3`）。
    pub focus: usize,
    /// 鼠标悬停在第几个按钮（`None` = 没悬停在按钮上）。
    pub hover: Option<usize>,
    /// **上一帧真的画出去**的那份几何 —— 命中测试只认它（与 `tabs_last_layout`
    /// 同一条纪律：用户点的是他眼睛看到的那个矩形）。
    pub layout: Layout,
}

impl Dialog {
    /// 为一个文件建一个对话框（焦点默认在 `保存`）。
    pub fn new(file_name: &str) -> Self {
        Self {
            title: TITLE.encode_utf16().collect(),
            message: message(file_name).encode_utf16().collect(),
            focus: 0,
            hover: None,
            layout: Layout::default(),
        }
    }

    /// 焦点所在的答案。
    pub fn focused(&self) -> CloseChoice {
        BUTTONS[self.focus.min(BUTTONS.len() - 1)].choice
    }

    /// 移动焦点（`→`/`Tab` = +1，`←`/`Shift+Tab` = −1）。
    pub fn move_focus(&mut self, delta: i32) {
        self.focus = step_focus(self.focus, delta);
        // 焦点一动，悬停就不再是"鼠标指着谁"的答案了 —— 但保留 hover 也无害
        // （两者是不同的高亮：焦点是实心，悬停是浅一档）。这里只清掉越界值。
        if self.hover.is_some_and(|h| h >= BUTTONS.len()) {
            self.hover = None;
        }
    }

    /// 鼠标悬停在哪个按钮（下标）。
    pub fn set_hover(&mut self, hover: Option<usize>) -> bool {
        if self.hover == hover {
            return false;
        }
        self.hover = hover;
        true
    }

    /// 点在哪个按钮上（用**上一帧画出去**的几何）。
    pub fn hit(&self, x: i32, y: i32) -> Option<CloseChoice> {
        self.layout.hit(x, y)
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

// `tests.rs` 是本模块的验收测试。
//
// # 为什么它直到 P6 重做才真的被执行
//
// 这个文件从 P6 起就在仓库里（`git log` 能追到 `feat: 另存为 + 未保存确认 …`），
// 但 `close.rs` 里**没有** `#[cfg(test)] mod tests;` 这一行 —— 也就是说那些
// 决策断言在 `cargo test` 里**一次都没跑过**。本批次顺手补上：关窗是「可能丢数据」
// 的那条路径，它上面的每一条断言都该真的被执行。
#[cfg(test)]
mod tests;

