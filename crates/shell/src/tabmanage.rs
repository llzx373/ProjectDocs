//! **ROADMAP 切片 F1（§4.6）**：标签管理 —— tooltip / pin / 批量关闭 / 重新打开。
//!
//! # 这一层是什么
//!
//! 四件事各有自己的状态机，而它们的**判据**都不该住在窗口过程里：
//!
//! | 能力 | 本模块给的 | `app.rs` 只做 |
//! |---|---|---|
//! | tooltip | 延迟 / 收起 / 文本 / 几何（[`Tooltip`]、[`tip_text`]、[`tip_rect`]） | 装一次 `SetTimer`、每帧画那个矩形 |
//! | pin | 宽度压缩（[`slot_width`]）与「置顶优先」的稳定分区（[`pinned_first`]） | 改 `Documents` 的顺序、画一个竖条 |
//! | 关闭其他/左侧/右侧 | [`close_plan`]（关谁、能不能点、为什么不能点）+ [`batch_order`] | 走既有的未保存确认、真的关 |
//! | 重新打开 | [`Reopen`]（有上界的栈） | 打开路径、恢复光标/滚动 |
//!
//! 本模块**不认识** `HWND` / `HDC` / `Document` / `WindowRun`：输入是下标、布尔、
//! 字符串与毫秒，输出是「谁在显示」「关哪几个」「弹到哪」。于是这四件事里最容易
//! 错的部分 —— tooltip 什么时候该消失、批量关闭时下标怎么漂、重开栈的上界 ——
//! 全部能在 `cargo test` 里钉住，不需要开窗口去点。
//!
//! ```text
//!   app.rs（接线）                          本模块（纯函数 / 纯状态机）
//!   ─────────────────                     ──────────────────────────
//!   WM_MOUSEMOVE hover(i) ───────────→ Tooltip::hover(i, now)  → 要不要装定时器
//!   WM_TIMER（600 ms）    ───────────→ Tooltip::tick(now)      → 这一帧画不画
//!   点击 / 拖动 / 开菜单   ───────────→ Tooltip::hide()         → 立刻收起
//!   右键菜单三项          ───────────→ close_plan(strip, active, scope)
//!   关闭一个标签之后       ───────────→ Reopen::push(ClosedTab)
//!   Ctrl+Shift+T         ───────────→ Reopen::pop()
//! ```
//!
//! # tooltip：**延迟出现、离开/点击即消失**
//!
//! 表格就是 [`Tooltip`] 的转移表（每一行有一条单测）：
//!
//! | 事件 | `target` | `shown` | 为什么 |
//! |---|---|---|---|
//! | 指针进入另一个标签 | 新下标 | `false` | 换了对象就重新计时，不能把上一个标签的等待时间送给下一个 |
//! | 指针停在同一个标签 | 不变 | 不变 | 真实路径每秒来几十条 `WM_MOUSEMOVE`；每一条都重置计时会让 tooltip 永远不出现 |
//! | 满 [`TIP_DELAY_MS`] | 不变 | **`true`** | 只有这一条会把提示显示出来 |
//! | 指针离开标签栏 | `None` | `false` | 离开即消失 |
//! | 单击 / 开始拖动 / 打开右键菜单 | `None` | `false` | 用户已经在**动作**了，提示只会挡路 |
//!
//! ## 为什么延迟是 600 ms
//!
//! 与 `caret_blink_ms` 同一个量级（530 ms）但略长：光标闪烁是**状态**，提示是
//! **补充信息**。短于 400 ms 时「扫一眼标签栏」会连续弹出好几个提示；长于 1 s
//! 时用户会以为没有这个功能。600 ms 是「手指没有离开、眼睛确认过名字」的时间。
//!
//! ## 它不抢命中、不遮挡菜单
//!
//! - **不抢命中**：提示框画在标签栏**下面**，而命中的判据只有 `tabbar::hit_test`
//!   （它只认标签槽位与关闭格）。点击提示框所在的像素 = 点正文，与没有提示时
//!   逐字节相同；
//! - **不遮挡菜单**：打开任何菜单层之前先 [`Tooltip::hide`]（`app::note_chrome_hover`
//!   与 `open_tab_context` 的第一件事）。提示是「补充」，菜单是「用户正在回答
//!   一个问题」—— 后者必须盖住前者。
//!
//! # pin：固定在**标签栏最左**，宽度压缩
//!
//! 置顶不是「给标签加一个图标」这么简单：它要改**顺序**，而顺序在本项目里是
//! `Documents::buffers` 的物理顺序（`split` 的 A 视图是它的补集，B 视图是显式表）。
//! 所以置顶的实现是**把缓冲搬到置顶区末尾**（[`pinned_first`] 表达的就是那个
//! 稳定分区），而不是在绘制时另排一份 —— 后者会让「点到的第 3 个槽位」与
//! 「第 3 个缓冲」在两条路径上各算一次。
//!
//! | 动作 | 顺序结果 |
//! |---|---|
//! | 置顶第 i 个 | 它移到「已有置顶标签之后、未置顶标签之前」 |
//! | 取消置顶 | 它移到「全部置顶标签之后」的第一个位置 |
//! | 拖动落点跨过置顶边界 | 落点被夹回它所在的那一段（见 `Documents::move_buffer`） |
//!
//! 宽度上，置顶标签取 `min(每格, PIN_TAB_WIDTH)`：标签少时明显更窄（压缩），
//! 标签多到每格已经很窄时不再额外压。**绘制**用自绘的一条 3 px 竖条标出，
//! 不依赖任何字形（字体里没有 `📌` 时不会画出豆腐块）。
//!
//! # 关闭其他 / 左侧 / 右侧：**只作用于活动视图**
//!
//! [`close_plan`] 的输入是**活动视图的标签表**（单视图时就是全部文档；分屏时是
//! `strip_a` / `strip_b` 之一）。于是：
//!
//! | 情形 | 结果 |
//! |---|---|
//! | 单视图，三个标签，活动是第 0 个，`Others` | 关 1、2 |
//! | 分屏，活动在 B，`Others` | **只**关 B 里的其余标签；A 一个都不动 |
//! | 没有可关的标签 | `enabled == false` + 一句可见原因（菜单项灰着并画原因） |
//!
//! 关的顺序是 [`batch_order`]（**降序**）：从右往左关，前面的下标就不会漂。
//! 这一点是可断言的 —— `closing_right_to_left_keeps_indices_valid` 用一个
//! 模拟的 `Vec` 走一遍，断言每一步都关掉「原本想关的那一个」。
//!
//! 「有脏文档时不能批量静默丢弃」由 `app::start_scoped_close` 负责：它先把
//! 目标分成「干净」与「脏」，脏的逐个走**既有**的保存/放弃/取消确认；任何一个
//! 回答「取消」，整批一个都不关（`app::apply_scoped_close_choice` 的 `Ignore` 支）。
//!
//! # 重新打开：有上界、**不跨会话**
//!
//! [`Reopen`] 是一个最多 [`REOPEN_LIMIT`] 条的栈（末尾 = 最近关闭）。它住在
//! `WindowRun` 里，不写盘：会话（`session.rs`）记的是「现在开着什么」，而重开栈
//! 记的是「刚刚关掉了什么」—— 后者跨进程没有意义（那份内容可能已经不存在，
//! 也可能用户下次启动根本不想看见它）。窗口关掉 = 进程结束 = 栈消失，
//! 这条写在 USER-MANUAL 的「不能干什么」里。
//!
//! 恢复的是一条**路径 + 光标 + 滚动的起点**，恢复后是**未置顶**（置顶是用户
//! 对「当前工作集」的排序决定，不该由一次重开悄悄继承）。
//!
//! # 红法（每条测试怎么失败 —— 测试名与 `tabmanage/tests.rs` 逐字对应）
//!
//! | 测试 | 红法 |
//! |---|---|
//! | `a_tooltip_needs_the_delay_and_then_stays_while_the_pointer_rests` | `tick` 不看 `since`（立刻显示）/ 每次 `hover` 都重置计时（永不显示） |
//! | `leaving_the_tab_hides_the_tooltip_at_once` | 离开时只清 `target` 不清 `shown` |
//! | `clicking_or_opening_a_menu_hides_a_shown_tooltip` | `hide` 只对未显示的提示有效 |
//! | `the_tip_text_falls_back_to_an_untitled_name_and_marks_state` | 无标题时拼空串 / 不拼只读与脏标记 |
//! | `the_tip_text_is_bounded_and_drops_control_characters` | 不夹长度 / 把换行原样塞进一行字 |
//! | `the_tip_box_stays_inside_the_client_and_below_the_tab` | 直接返回 `anchor` / 不夹右缘（提示跑出窗口） |
//! | `close_other_selects_everything_but_the_active_tab` | 把活动标签也算进去（用户点「关闭其他」后没有标签了） |
//! | `close_left_and_right_only_touch_their_own_side` | 左侧把右边也关了 |
//! | `a_scope_with_nothing_to_close_is_disabled_with_a_reason` | 空集合仍返回 `enabled`，菜单项可以点 |
//! | `a_split_view_only_closes_its_own_strip` | 用全部文档而不是活动视图的标签表 |
//! | `closing_right_to_left_keeps_indices_valid` | 用升序关（第二个目标已经漂走） |
//! | `dirty_targets_follow_the_closing_order` | 按升序给脏目标（与真的关闭顺序不一致） |
//! | `the_reopen_stack_is_lifo_and_bounded` | 用 `Vec::remove(0)` / 上界写成 0 |
//! | `only_pinned_tabs_are_compressed_and_they_come_first` | 宽度不压 / 分区不稳定（顺序被打乱） |
//! | `a_pin_marker_needs_a_real_rect_and_never_overlaps_the_title` | 标记与标题起点重叠（字被竖条盖住） |
//! | `landing_after_a_batch_close_prefers_the_surviving_active_tab` | 总是返回 0（跳回第一个标签） |

pub use crate::chrome::Rect;

use crate::tabbar::TabRect;

/// tooltip 的延迟（毫秒）。见模块文档「为什么延迟是 600 ms」。
pub const TIP_DELAY_MS: u64 = 600;

/// tooltip 里一行字最多显示多少个字符（不是字节）。
///
/// 上界存在的理由与 `named_session::MAX_NAME_CHARS` 同一个：提示是一个**单行框**，
/// 而路径可以长到几百个字符（深目录 + 长文件名）。撞界时保留**尾部**加前导省略号
/// —— 用户找的是文件名，而它在最右边（与快速打开的 `DT_PATH_ELLIPSIS` 同一条口径）。
pub const TIP_MAX_CHARS: usize = 180;

/// 置顶标签的宽度上界（逻辑像素）。见模块文档「宽度压缩」。
pub const PIN_TAB_WIDTH: i32 = 88;

/// 置顶标记（自绘竖条）的宽度（逻辑像素）。
pub const PIN_MARK_W: i32 = 3;

/// 重开栈的上界。见模块文档「有上界、不跨会话」。
pub const REOPEN_LIMIT: usize = 20;

// ══════════════════════════════════════════════════════════════════════
// tooltip
// ══════════════════════════════════════════════════════════════════════

/// 一个标签在提示框里要说的**事实**（由 `app` 收集，本模块只负责排版）。
///
/// 为什么不是直接传 `&Buffer`：那会让本模块依赖 `documents`（进而依赖 `Document`
/// 与 `OpenResult`），而这一层的价值恰恰是「几条字符串就能测」。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TabFacts<'a> {
    /// 标签上显示的名字（已截断/已带「（打不开）」后缀也无妨 —— 提示里不重复它）。
    pub title: &'a str,
    /// 完整路径（`None` = 无标题缓冲，提示里用「未命名 N」）。
    pub path: Option<&'a str>,
    /// 无标题缓冲的序号（1 基）。`path` 为 `None` 时用它拼「未命名 N」。
    pub untitled_ordinal: usize,
    /// 有未保存改动（脏）。
    pub dirty: bool,
    /// 只读（`--readonly` 或工作区未解锁）。
    pub readonly: bool,
    /// 已置顶。
    pub pinned: bool,
}

impl TabFacts<'_> {
    /// 提示框的第一行（与标题栏同一条「名字 + 全路径」的口径）。
    pub fn head(&self) -> String {
        match self.path {
            Some(path) if !path.is_empty() => path.to_string(),
            _ => format!("未命名 {}", self.untitled_ordinal.max(1)),
        }
    }

    /// 状态标记（`只读` / `未保存` / `已置顶`），按固定顺序拼。
    ///
    /// 顺序是**固定**的（不是「谁先发现谁先写」）：同一条标签在两次悬停之间
    /// 文字不该变化，否则用户会以为状态变了。
    pub fn marks(&self) -> Vec<&'static str> {
        let mut out = Vec::with_capacity(3);
        if self.pinned {
            out.push("已置顶");
        }
        if self.readonly {
            out.push("只读");
        }
        if self.dirty {
            out.push("未保存");
        }
        out
    }
}

/// 把一段可能带控制字符的路径收拾成**一行**可见文本。
///
/// # 三条规则
///
/// | 输入 | 输出 | 为什么 |
/// |---|---|---|
/// | 换行 / 制表 / 其它控制字符 | 一个空格 | 提示框是单行 `DrawTextW`；`\n` 会画出半个方框 |
/// | 多于 [`TIP_MAX_CHARS`] 个字符 | `…` + 尾部 | 用户找的是文件名，而它在右边 |
/// | 空串 | `（空路径）` | 一个空框比一句实话更难理解 |
///
/// 不做任何「路径规范化」：提示要显示的是**这个标签到底打开了什么**，符号链接
/// 就该显示链接自己的路径（而 `Documents::position_of` 已经保证「同一个文件的
/// 两种拼写会复用同一个标签」）。也不做 `canonicalize` —— 那是一次 I/O，而这是
/// 鼠标悬停路径。
pub fn sane_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(TIP_MAX_CHARS * 4));
    for ch in text.chars() {
        // `char::is_control` 覆盖 `\n` `\r` `\t` 与 C0/C1；替换成一个空格。
        out.push(if ch.is_control() { ' ' } else { ch });
    }
    if out.trim().is_empty() {
        return "（空路径）".into();
    }
    let count = out.chars().count();
    if count <= TIP_MAX_CHARS {
        return out;
    }
    let keep = TIP_MAX_CHARS.saturating_sub(1);
    let tail: String = out.chars().skip(count - keep).collect();
    format!("…{tail}")
}

/// 提示框里那一行完整的字（路径/未命名 + 状态标记）。
///
/// 拼法：`head — 标记1 · 标记2`（没有标记时不带那一段）。`—` 与 `·` 都是
/// 项目里已经在用的一行字符（`status` 段用它分隔），不依赖新字体。
pub fn tip_text(facts: &TabFacts<'_>) -> String {
    let head = sane_line(&facts.head());
    let marks = facts.marks();
    if marks.is_empty() {
        return head;
    }
    format!("{head} — {}", marks.join(" · "))
}

/// tooltip 的状态机。见模块文档的转移表。
///
/// `now_ms` 由调用方给（单调毫秒）：本模块**不读时钟**，于是「延迟 600 ms」
/// 这件事可以在单测里用 0 / 599 / 600 三个数钉住，不需要 `sleep`。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Tooltip {
    /// 指针停在哪个标签上（`None` = 不在任何标签上）。
    target: Option<usize>,
    /// 这一次悬停的开始时刻（毫秒）。
    since_ms: u64,
    /// 已经显示出来了吗。
    shown: bool,
}

impl Tooltip {
    /// 空的提示状态（一帧都没显示过）。
    pub fn new() -> Self {
        Self::default()
    }

    /// 指针停在哪个标签上。
    pub fn target(&self) -> Option<usize> {
        self.target
    }

    /// 现在是不是「显示着」。	ick 之后、hide 之前为真。
    ///
    /// 生产路径不调它（`visible()` 才是绘制判据）—— 它是单测与 `PDC_DEBUG` 的入口。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_shown(&self) -> bool {
        self.shown
    }

    /// 这一帧要画的标签（`None` = 不画）。
    ///
    /// 与 `target()` 的区别是**它包含延迟**：只有 `shown` 为真时才给出下标。
    pub fn visible(&self) -> Option<usize> {
        if self.shown {
            self.target
        } else {
            None
        }
    }

    /// 指针在当前标签上换了位置（或离开）。
    ///
    /// 返回 `true` 表示**状态变了**（调用方要重画 / 要重装定时器）。
    ///
    /// # 同一个标签上的重复调用**不重置计时**
    ///
    /// `WM_MOUSEMOVE` 在指针不动时也会因为别的消息而被系统重发；每次都重置
    /// `since_ms` 会让提示永远差一点出现（这是一条真 bug 的形态：`SetTimer`
    /// 每来一条移动消息就被重装一次）。
    pub fn hover(&mut self, index: Option<usize>, now_ms: u64) -> bool {
        if self.target == index {
            return false;
        }
        self.target = index;
        self.since_ms = now_ms;
        self.shown = false;
        true
    }

    /// 时间推进：到点就把提示显示出来。返回 `true` 表示**这一下变成了显示**。
    pub fn tick(&mut self, now_ms: u64) -> bool {
        if self.shown || self.target.is_none() {
            return false;
        }
        if now_ms.saturating_sub(self.since_ms) < TIP_DELAY_MS {
            return false;
        }
        self.shown = true;
        true
    }

    /// 立刻收起（点击 / 拖动 / 打开菜单 / 失焦 / 标签集合变化）。返回 `true` = 之前是显示着的。
    ///
    /// `target` 也一起清掉：收起之后指针若还在标签上，下一次 `WM_MOUSEMOVE`
    /// 会重新 `hover(...)` 并重新计时 —— 这是对的（用户刚点完一个标签，
    /// 提示不该立刻又弹出来）。
    pub fn hide(&mut self) -> bool {
        let was = self.shown;
        self.target = None;
        self.since_ms = 0;
        self.shown = false;
        was
    }

    /// 还要等多少毫秒才会显示（`None` = 不需要定时器：没悬停 / 已经显示）。
    ///
    /// 调用方用它决定 `SetTimer` 的间隔 —— 于是「600 ms」这个数只有一处定义。
    pub fn delay_left(&self, now_ms: u64) -> Option<u64> {
        if self.shown {
            return None;
        }
        self.target
            .map(|_| TIP_DELAY_MS.saturating_sub(now_ms.saturating_sub(self.since_ms)))
    }
}

/// 提示框的矩形：贴在标签**下缘之下**，左右夹在客户区里。
///
/// | 项 | 值 |
/// |---|---|
/// | 上缘 | `anchor.bottom`（标签下缘；不压标签本身） |
/// | 高度 | `TIP_HEIGHT` 个逻辑像素 × 缩放 |
/// | 左缘 | 从标签左缘起，夹到 `client.right - width` |
/// | 右缘 | 左缘 + 文本宽 + 两侧内边距 |
///
/// 返回空矩形（`width <= 0`）时调用方不画 —— 与 `tabbar::layout` 的「画不出来
/// 就不画」同一条纪律。
pub fn tip_rect(
    anchor: TabRect,
    text_w: i32,
    client: Rect,
    scale: f32,
) -> TabRect {
    let pad = scale_i32(TIP_PAD, scale).max(0) * 2;
    let h = scale_i32(TIP_HEIGHT, scale).max(1);
    // 没有字就不画框：一个只剩内边距的空框比没有框更让人困惑。
    if text_w <= 0 {
        return TabRect::default();
    }
    let want_w = text_w + pad;
    let max_w = (client.right - client.left).max(0);
    let w = want_w.min(max_w);
    if w <= 0 {
        return TabRect::default();
    }
    let left = anchor
        .left
        .max(client.left)
        .min((client.right - w).max(client.left));
    let top = anchor.bottom;
    TabRect {
        left,
        top,
        right: left + w,
        bottom: (top + h).min(client.bottom.max(top)),
    }
}

/// 提示框的高度（逻辑像素）。比标签栏（26）略矮：它是两行字里的一行。
pub const TIP_HEIGHT: i32 = 22;

/// 提示框左右内边距（逻辑像素）。
pub const TIP_PAD: i32 = 6;

fn scale_i32(v96: i32, scale: f32) -> i32 {
    if v96 == 0 {
        return 0;
    }
    (v96 as f32 * scale).round() as i32
}

// ══════════════════════════════════════════════════════════════════════
// 批量关闭
// ══════════════════════════════════════════════════════════════════════

/// 三个批量关闭的语义。见模块文档「只作用于活动视图」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// 关闭其它（活动标签左边的 + 右边的）。
    Others,
    /// 关闭左侧（活动标签之前的全部）。
    Left,
    /// 关闭右侧（活动标签之后的全部）。
    Right,
}

impl Scope {
    /// 菜单项文案（`menu::tab_context_rows` 用它，单测也用它）。
    pub fn label(self) -> &'static str {
        match self {
            Scope::Others => "关闭其他标签",
            Scope::Left => "关闭左侧标签",
            Scope::Right => "关闭右侧标签",
        }
    }

    /// 没有可关的标签时给的原因（画在菜单行右端，也进状态栏）。
    pub fn empty_reason(self) -> &'static str {
        match self {
            Scope::Others => "没有其它标签可关",
            Scope::Left => "左边没有标签",
            Scope::Right => "右边没有标签",
        }
    }

    /// `commands::Command` 的三种变体在这里的对应物（顺序 = 菜单顺序）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub const ALL: [Scope; 3] = [Scope::Others, Scope::Left, Scope::Right];
}

/// 一次批量关闭的**计划**（还没有任何副作用）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClosePlan {
    /// 要关的文档下标（**升序**；不含活动标签）。
    pub targets: Vec<usize>,
    /// 菜单项能不能点。
    pub enabled: bool,
    /// 不能点的原因（`enabled == false` 时一定 `Some`）。
    pub reason: Option<&'static str>,
}

/// 算出一次批量关闭要关哪些标签。
///
/// # 输入是**活动视图的标签表**（不是全部文档）
///
/// `strip` 是文档下标的一个排列（单视图 = `0..len`；分屏 = `strip_a` / `strip_b`）。
/// `active_doc` 是活动文档的**下标**（不是它在 strip 里的位置）—— 本函数自己在
/// strip 里找位置，找不到（活动文档不在这个视图里）时返回一个空计划 + 原因：
/// 那种情形说明调用方拿错了视图，什么都不关比关错安全。
pub fn close_plan(strip: &[usize], active_doc: usize, scope: Scope) -> ClosePlan {
    let Some(pos) = strip.iter().position(|d| *d == active_doc) else {
        return ClosePlan {
            targets: Vec::new(),
            enabled: false,
            reason: Some("活动标签不在这个视图里"),
        };
    };
    let targets: Vec<usize> = match scope {
        Scope::Others => strip
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != pos)
            .map(|(_, d)| *d)
            .collect(),
        Scope::Left => strip[..pos].to_vec(),
        Scope::Right => strip[pos + 1..].to_vec(),
    };
    if targets.is_empty() {
        return ClosePlan {
            targets,
            enabled: false,
            reason: Some(scope.empty_reason()),
        };
    }
    ClosePlan {
        targets,
        enabled: true,
        reason: None,
    }
}

/// 真正关闭时的顺序：**降序**（从右往左）。
///
/// 理由只有一条，但它是硬的：`Documents::close(i)` 会让右边所有下标左移一格。
/// 升序关 `[1, 3]` 时，关掉 1 之后原来的 3 变成了 2 —— 第二个目标下标已经失效。
/// 降序关则前面那些下标一个都不动。
pub fn batch_order(targets: &[usize]) -> Vec<usize> {
    let mut out = targets.to_vec();
    out.sort_unstable();
    out.reverse();
    out
}

/// 批量关闭之后活动标签落在哪（返回**文档下标**；`None` = 没有可落的了）。
///
/// # 规则（按优先级）
///
/// | 顺序 | 落点 | 为什么 |
/// |---|---|---|
/// | 1 | 活动标签自己（它不在 `targets` 里） | 「关闭其他」之后用户还在看原来那一个 |
/// | 2 | 活动标签在 strip 里的**右邻**里第一个没被关的 | 与 `Ctrl+W` 的「右边的顶上来」一致 |
/// | 3 | **左邻**里第一个没被关的 | 关的是最右边的标签时只能往左落 |
/// | 4 | `None` | 全部关掉了（生产路径上不会发生：活动标签总留下） |
pub fn landing_after_close(strip: &[usize], active_doc: usize, targets: &[usize]) -> Option<usize> {
    let closed = |d: usize| targets.contains(&d);
    if !closed(active_doc) {
        return Some(active_doc);
    }
    let pos = strip.iter().position(|d| *d == active_doc)?;
    strip[pos + 1..]
        .iter()
        .chain(strip[..pos].iter().rev())
        .copied()
        .find(|d| !closed(*d))
}

/// 目标里哪些是**脏**的（按 `batch_order` 的降序 —— 与真的关闭顺序一致）。
///
/// 判据只有 `dirty` 一个布尔（由调用方从 `Buffer::is_dirty()` 填）。「正在保存」
/// 的标签也算脏：那一份内容还没落盘，静默关掉就丢了。
pub fn dirty_targets(targets: &[usize], dirty: &[bool]) -> Vec<usize> {
    batch_order(targets)
        .into_iter()
        .filter(|d| dirty.get(*d).copied().unwrap_or(false))
        .collect()
}

// ══════════════════════════════════════════════════════════════════════
// 重新打开
// ══════════════════════════════════════════════════════════════════════

/// 一条「刚关掉的标签」的恢复起点。
///
/// `path` 是**原样字符串**（不规范化）：重开要打开的是用户刚才关掉的那个入口，
/// 而不是它的另一种拼写。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClosedTab {
    /// 完整路径。
    pub path: String,
    /// 光标 anchor（字节偏移）。
    pub anchor: u64,
    /// 光标 head（字节偏移）。
    pub head: u64,
    /// 首屏顶行。
    pub top_line: u64,
    /// 首屏顶行的段号。
    pub top_segment: u32,
}

/// 最近关闭的标签栈（末尾 = 最近关闭）。见模块文档「有上界、不跨会话」。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Reopen {
    items: Vec<ClosedTab>,
    /// 因为撞上界而被**丢掉**的条数（`PDC_DEBUG` 与状态栏用来「不假装完整」）。
    dropped: usize,
}

impl Reopen {
    /// 空栈。
    pub fn new() -> Self {
        Self::default()
    }

    /// 压入一条（`O(1)` 摊还；撞上界时丢掉**最旧**的那一条）。
    pub fn push(&mut self, tab: ClosedTab) {
        if tab.path.is_empty() {
            return;
        }
        if self.items.len() >= REOPEN_LIMIT {
            self.items.remove(0);
            self.dropped = self.dropped.saturating_add(1);
        }
        self.items.push(tab);
    }

    /// 弹出最近的一条。
    pub fn pop(&mut self) -> Option<ClosedTab> {
        self.items.pop()
    }

    /// 现在有几条。
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// 空吗。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 撞上界丢掉的条数（单调递增，直到栈被清空）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// 清空（`--new-window` 之类「从零开始」的入口用；也用于单测）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// 上界（与 [`REOPEN_LIMIT`] 同值；单测用它断言 `len <= cap`）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn cap(&self) -> usize {
        REOPEN_LIMIT
    }
}

// ══════════════════════════════════════════════════════════════════════
// pin
// ══════════════════════════════════════════════════════════════════════

/// 一个槽位的宽度：置顶取 `min(each, PIN_TAB_WIDTH)`，其余取 `each`。
///
/// `each` 是「按等宽算出来的那一格」—— 本函数只做**压缩**，不重新分配总额。
/// 于是「pin 之后的标签栏总宽 ≤ pin 之前」恒成立（不会被压缩撑宽）。
pub fn slot_width(each: i32, pinned: bool) -> i32 {
    if pinned {
        each.min(scale_free_pin_width()).max(0)
    } else {
        each.max(0)
    }
}

/// [`PIN_TAB_WIDTH`] 的逻辑值（抽出来只为让 `slot_width` 读起来更直白）。
fn scale_free_pin_width() -> i32 {
    PIN_TAB_WIDTH
}

/// 稳定分区：置顶的排前面，其余保持原顺序。
///
/// `pinned[i]` 对应 `order` 里的第 i 项（不是文档下标）—— 调用方按自己的坐标
/// 喂进来。返回的 `Vec` 长度与 `order` 相同。
pub fn pinned_first(order: &[usize], pinned: &[bool]) -> Vec<usize> {
    let mut out = Vec::with_capacity(order.len());
    out.extend(
        order
            .iter()
            .enumerate()
            .filter(|(i, _)| pinned.get(*i).copied().unwrap_or(false))
            .map(|(_, d)| *d),
    );
    out.extend(
        order
            .iter()
            .enumerate()
            .filter(|(i, _)| !pinned.get(*i).copied().unwrap_or(false))
            .map(|(_, d)| *d),
    );
    out
}

/// 置顶之后，第 `index` 个标签应该搬到哪个位置（最终下标）。
///
/// 置顶 = 搬到「已有置顶标签之后」的第一个位置；取消置顶 = 搬到「全部置顶标签
/// 之后」的第一个位置。两种都是**稳定**的：同类标签之间的相对顺序不变。
pub fn pin_destination(pinned: &[bool], index: usize, on: bool) -> usize {
    if index >= pinned.len() {
        return index;
    }
    let others = pinned
        .iter()
        .enumerate()
        .filter(|(i, p)| **p && *i != index)
        .count();
    if on {
        // 已有置顶标签有几个（都在 index 左边 —— 置顶区是前缀），就排在它们之后。
        others.min(index)
    } else {
        // 取消置顶：排在全部置顶标签之后（= 剩下的置顶个数）。
        others.min(pinned.len().saturating_sub(1))
    }
}

/// 置顶标记的矩形（自绘那条 3 px 竖条）：槽位左缘内缩 1 px、上下各留 4 px。
///
/// 返回空矩形（`width <= 0`）时调用方不画 —— 窄到放不下的标签上不硬塞一个标记。
pub fn pin_mark_rect(slot: TabRect, scale: f32) -> TabRect {
    let w = scale_i32(PIN_MARK_W, scale).max(1);
    let inset = scale_i32(4, scale).max(1);
    let left = slot.left + scale_i32(1, scale).max(0);
    if slot.right - left < w {
        return TabRect::default();
    }
    TabRect {
        left,
        top: slot.top + inset,
        right: left + w,
        bottom: slot.bottom - inset,
    }
}

/// 标题文字的起点：跳过置顶标记（标记与文字**不重叠**）。
///
/// 未置顶时恒等于 `text_left`（于是没有置顶标签的标签栏与 F1 之前逐字节相同）。
/// 置顶时在 `text_left` 上再加「标记本身 + 2 px 间隙」—— 于是脏标记 `●` 与文件名
/// 都从竖条右边起，不会被它压住。
pub fn title_left(slot: TabRect, text_left: i32, pinned: bool, scale: f32) -> i32 {
    if !pinned {
        return text_left;
    }
    let mark = pin_mark_rect(slot, scale);
    if mark.width() <= 0 {
        return text_left;
    }
    let shift = (mark.right - slot.left).max(0) + scale_i32(2, scale).max(0);
    text_left + shift
}

#[cfg(test)]
mod tests;

