//! **ROADMAP 切片 E3**：双视图的**纯逻辑**层 —— 分栏几何 / 标签归属 / 同步滚动 /
//! 拖放状态机。
//!
//! # 这个模块是什么，不是什么
//!
//! ```text
//!   app.rs（HWND / Document / GDI）
//!        │  只在这里「接线」：把 px、文档下标、当前滚动位置递进来
//!        ▼
//!   split.rs ── 没有任何 Win32、没有任何 Document、没有任何全局状态
//!        │
//!        ├── Geometry：两个面板矩形 + 分栏线（左边/上边先，右边/下边后）
//!        ├── Panes：哪个标签属于哪个视图、各自的活标签
//!        ├── TabDrag：按下 → 移动 → 松开/Esc 的状态机（跨视图搬运）
//!        └── SyncScroll：垂直/水平同步的**比例映射** + 反馈环的判据
//! ```
//!
//! **是**：所有「应该落在哪个视图 / 落到第几行第几列」的算术。
//! **不是**：绘制（`view`）、文档读取（`documents`）、滚动像素（`scroll`）。
//! 这一层可以**零窗口**单测，所以 E3 的验收有一半在这里就钉住了。
//!
//! # 不变量（改这个模块之前先读这张表）
//!
//! | # | 不变量 | 由谁保证 |
//! |---|---|---|
//! | S1 | `a.left == area.left`、`b.right == area.right`（Columns）；`a.top == area.top`、`b.bottom == area.bottom`（Rows） | [`allocate`] 只有一条分配公式 |
//! | S2 | 两个面板都不小于 `min_pane_px`（除非整个区域本来就装不下 —— 那时按 1:1 切并允许越界） | [`clamp_ratio`] |
//! | S3 | 分栏线是**一条**矩形，且 `a` 与 `b` 不相交（`a.right == divider.left`、`b.left == divider.right`） | [`allocate`] |
//! | S4 | 一个文档在 A 里出现的条件是「它不在 B 的非克隆条目里」—— A 的标签表永远是打开顺序的子序列 | [`Panes::strip_a`] |
//! | S5 | 拖动**松开在对方视图**才改归属；`Esc` / 拖回原视图 / 拖到编辑器外都不改 | [`TabDrag::drop`] |
//! | S6 | 同步滚动只由**活视图**的手势发起（`SyncScroll::plan` 的第一个参数是 `live`），跟随方不回写 | [`SyncScroll::plan`] |
//! | S7 | 映射是**纯比例**：`src_total == dst_total` 时逐行相等（同一文档的两视图同步后完全对齐） | [`sync_vertical`] / [`sync_horizontal`] |
//!
//! # 「红法」（每条不变量都写过一条会红的断言）
//!
//! | 若实现错成 | 哪条测试先红 |
//! |---|---|
//! | 分栏线两边的面板各自多占 1 px（重叠） | `panes_never_overlap_and_leave_one_divider` |
//! | 比值不夹紧（拖到 0 / 1000） | `ratio_is_clamped_so_both_panes_keep_their_minimum` |
//! | `strip_a` 把 B 的标签也列出来 | `moving_a_tab_to_b_takes_it_out_of_a` |
//! | 拖回原视图也改归属 | `dropping_back_on_the_same_pane_only_reorders` |
//! | `Esc` 之后仍按指针位置落点 | `cancelling_a_drag_changes_nothing` |
//! | 同步按「行号拷贝」而不是比例 | `sync_between_two_documents_is_proportional` |
//! | 跟随方把结果再广播一次 | `a_plan_is_idempotent_and_never_rebroadcasts` |
//!
//! 这些断言的写法与 `minimap.rs` / `named_session.rs` 的一致性测试同一个形状：
//! **只喂纯数据**，不建窗口、不读文件、不碰 `CELL`。

// ── 几何 ──────────────────────────────────────────────────────────────────

/// 矩形（左闭右开，客户区坐标）。与 `crate::chrome::Rect` 同构，但**零 Win32**。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    /// 造一个矩形。
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    /// 宽（可能为 0）。
    pub fn width(&self) -> i32 {
        (self.right - self.left).max(0)
    }

    /// 高（可能为 0）。
    pub fn height(&self) -> i32 {
        (self.bottom - self.top).max(0)
    }

    /// 点是否落在矩形里（左闭右开，与命中测试的其它面板一致）。
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

/// 分栏方向。
///
/// | 取值 | 面板 A | 面板 B | 分栏线 | 用户说法 |
/// |---|---|---|---|---|
/// | [`Axis::Columns`] | 左 | 右 | 竖线（`x = 常数`） | 左右分屏 |
/// | [`Axis::Rows`] | 上 | 下 | 横线（`y = 常数`） | 上下分屏 |
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    /// 左右分屏（A 在左、B 在右，分栏线是竖的）。
    Columns,
    /// 上下分屏（A 在上、B 在下，分栏线是横的）。
    Rows,
}

/// 哪一个视图。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Pane {
    /// 第一个视图（左 / 上）。
    A,
    /// 第二个视图（右 / 下）。
    B,
}

impl Pane {
    /// 另一个视图（`Ctrl+F6` / `F6` 的落点）。
    pub fn other(self) -> Pane {
        match self {
            Pane::A => Pane::B,
            Pane::B => Pane::A,
        }
    }

    /// 下标（0 / 1），给 `[T; 2]` 用。
    pub fn index(self) -> usize {
        match self {
            Pane::A => 0,
            Pane::B => 1,
        }
    }

    /// 从下标还原（越界 → `None`）。
    ///
    /// # 为什么生产路径暂时不用它
    ///
    /// `WindowRun::split.cache` 是 `[Option<PaneCache>; 2]`，而写它的地方都已经握着
    /// 一个 `Pane` 了。留着它是因为它是 `index` 的逆运算 —— 两者放在一起才能让
    /// 「下标与视图是双射」这件事在类型上可见；单测直接用它钉住这一点。
    #[allow(dead_code)]
    pub fn from_index(i: usize) -> Option<Pane> {
        match i {
            0 => Some(Pane::A),
            1 => Some(Pane::B),
            _ => None,
        }
    }

    /// 状态栏/调试用的短名。
    pub fn name(self) -> &'static str {
        match self {
            Pane::A => "A",
            Pane::B => "B",
        }
    }
}

/// 一次分栏的几何结果：两个面板 + 分栏线。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub a: Rect,
    pub b: Rect,
    pub divider: Rect,
    pub axis: Axis,
}

impl Layout {
    /// 取一个面板的矩形。
    pub fn pane(&self, pane: Pane) -> Rect {
        match pane {
            Pane::A => self.a,
            Pane::B => self.b,
        }
    }

    /// 命中：面板 / 分栏线 / 区域外。
    ///
    /// # 为什么分栏线先判
    ///
    /// 它与两个面板**不相交**（S3），所以判序其实无关；先判它只是让
    /// 「拖着分栏线经过自己」这件事在代码里一眼可见。
    pub fn hit(&self, x: i32, y: i32) -> Hit {
        if self.divider.contains(x, y) {
            return Hit::Divider;
        }
        if self.a.contains(x, y) {
            return Hit::Pane(Pane::A);
        }
        if self.b.contains(x, y) {
            return Hit::Pane(Pane::B);
        }
        Hit::Outside
    }
}

/// [`Layout::hit`] 的三种结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    /// 落在某个视图里。
    Pane(Pane),
    /// 落在分栏线上（可拖动）。
    Divider,
    /// 落在可编辑区域之外（chrome / 状态栏 / 侧栏）。
    Outside,
}

/// 分栏线宽度（**绘制**像素，96 DPI）。调用方按 DPI 缩放后传进来。
///
/// 4 px 而不是 1 px：拖动热区就是它自己（见 [`Layout::hit`]），1 px 的线在
/// 200% DPI 下也只有 2 px，用户点不中；而「画一条 1 px 的线 + 一个看不见的
/// 8 px 热区」会让「鼠标变成调整大小」的位置偏离视觉上的线 —— 这里选
/// **所见即所拖**，线本身就是热区。
pub const DIVIDER_PX: i32 = 4;

/// 一个面板的最小宽度/高度（**逻辑**像素，调用方按 DPI 缩放）。
///
/// 160 逻辑像素 = 96 DPI 下 20 个半角字符。低于它，行号槽（约 56 px）之后
/// 只剩十来个字，双视图就变成「两个都不能读」。
pub const MIN_PANE_PX: i32 = 160;

/// 默认分栏位置（千分比，500 = 正中）。
pub const DEFAULT_RATIO: u16 = 500;

/// 千分比的上界。
pub const RATIO_MAX: u16 = 1000;

/// 把千分比夹到「两个面板都不小于 `min_pane_px`」的范围里。
///
/// # 区域太窄时怎么办
///
/// 两个面板 + 分栏线都放不下 `2 * min_pane_px` 时，**允许面板小于最小值**：
/// 返回 `DEFAULT_RATIO`（正中）。理由与「窗口可以缩到很小」一致 ——
/// 用户把窗口拖到 200 px 宽的时候，正确的行为是「两个窄面板」，
/// 而不是「分栏线跑到窗外」或「拒绝分屏」。
pub fn clamp_ratio(area: Rect, axis: Axis, divider_px: i32, min_pane_px: i32, ratio: u16) -> u16 {
    let ratio = ratio.min(RATIO_MAX);
    let (start, span) = match axis {
        Axis::Columns => (area.left, area.width()),
        Axis::Rows => (area.top, area.height()),
    };
    let _ = start;
    let usable = span - divider_px.max(0);
    let min = min_pane_px.max(0);
    if usable < min.saturating_mul(2) || usable <= 0 {
        return DEFAULT_RATIO;
    }
    // 千分比 → 面板 A 的像素数：`usable * ratio / 1000`。
    // 夹紧的判据用像素而不是千分比（整数除法下两者不完全等价：
    // 1000 px 的区域、1 px 分栏、160 px 最小值时，千分比 160 只对应 159 px）。
    let lo = ((min as i64 * RATIO_MAX as i64 + usable as i64 - 1) / usable as i64) as u16;
    let hi = RATIO_MAX - lo;
    if lo >= hi {
        return DEFAULT_RATIO;
    }
    ratio.clamp(lo, hi)
}

/// 按千分比切分一个区域（**唯一**的分配公式，S1–S3 的实现）。
///
/// # 取整口径
///
/// `a` 的长度 = `usable * ratio / 1000`（向下取整），`b` 吃掉剩下的**全部**
/// 像素（含取整余数）。于是 `a + divider + b` 逐像素等于 `area` ——
/// 不会出现「右边少 1 px 没画」。
pub fn allocate(area: Rect, axis: Axis, ratio: u16, divider_px: i32, min_pane_px: i32) -> Layout {
    let divider_px = divider_px.max(0);
    let ratio = clamp_ratio(area, axis, divider_px, min_pane_px, ratio);
    match axis {
        Axis::Columns => {
            let usable = (area.width() - divider_px).max(0);
            let first = ((usable as i64 * ratio as i64) / RATIO_MAX as i64) as i32;
            let divider_left = area.left + first;
            Layout {
                a: Rect::new(area.left, area.top, divider_left, area.bottom),
                b: Rect::new(divider_left + divider_px, area.top, area.right, area.bottom),
                divider: Rect::new(
                    divider_left,
                    area.top,
                    divider_left + divider_px,
                    area.bottom,
                ),
                axis,
            }
        }
        Axis::Rows => {
            let usable = (area.height() - divider_px).max(0);
            let first = ((usable as i64 * ratio as i64) / RATIO_MAX as i64) as i32;
            let divider_top = area.top + first;
            Layout {
                a: Rect::new(area.left, area.top, area.right, divider_top),
                b: Rect::new(area.left, divider_top + divider_px, area.right, area.bottom),
                divider: Rect::new(area.left, divider_top, area.right, divider_top + divider_px),
                axis,
            }
        }
    }
}

/// 指针位置 → 千分比（拖动分栏线时用）。
///
/// 只取分栏方向上的那个坐标；另一个坐标不影响结果（用户上下晃着拖竖线也该有效）。
/// 结果经过 [`clamp_ratio`]，所以拖到窗口边缘时面板不会小于最小值。
pub fn ratio_for_pointer(
    area: Rect,
    axis: Axis,
    divider_px: i32,
    min_pane_px: i32,
    x: i32,
    y: i32,
) -> u16 {
    let divider_px = divider_px.max(0);
    let (offset, span) = match axis {
        Axis::Columns => (x - area.left, area.width()),
        Axis::Rows => (y - area.top, area.height()),
    };
    let usable = span - divider_px;
    if usable <= 0 {
        return DEFAULT_RATIO;
    }
    // 分栏线的**中心**跟着指针走（指针按在线的哪一侧都不跳）。
    let ratio = ((offset as i64 - divider_px as i64 / 2) * RATIO_MAX as i64) / usable as i64;
    let ratio = ratio.clamp(0, RATIO_MAX as i64) as u16;
    clamp_ratio(area, axis, divider_px, min_pane_px, ratio)
}

/// 切分方向的中文名（状态栏 / 菜单文案的唯一来源）。
pub fn axis_name(axis: Axis) -> &'static str {
    match axis {
        Axis::Columns => "左右",
        Axis::Rows => "上下",
    }
}

// ── 标签归属 ──────────────────────────────────────────────────────────────

/// 面板 B 的一个标签条目。
///
/// `cloned == true` 表示这个文档在 A 里**同时**有一个标签（「克隆同一文档可以后置」）：
/// 两个视图看的是同一个 `Document`（同一份缓冲、同一个光标），但各有各的滚动位置。
/// `cloned == false` 表示它是从 A **搬**过来的（A 的标签表里不再有它）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    /// 文档下标（`Documents` 的全局下标）。
    pub doc: usize,
    /// 是否与 A 共享同一个文档（克隆视图）。
    pub cloned: bool,
}

/// 两个视图的标签归属（**只有 B 是显式表**，A 是补集 —— 见 S4）。
///
/// # 为什么 A 不存一份显式表
///
/// `Documents` 的顺序就是 A 的标签顺序（打开顺序、拖拽重排都写在那里）。
/// 再存一份 A 的下标表就等于把「A 的标签顺序」变成两个事实，两者一旦分叉
/// 就会出现「标签栏画的是这个、点击切到那个」。所以 A 只存**例外**：
/// B 独占的那些文档。判据只有 [`Panes::strip_a`] 一个函数。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Panes {
    b: Vec<Entry>,
    /// B 的活标签在 `b` 里的下标（不是文档下标）。
    active_b: usize,
}

impl Panes {
    /// 空的分栏（B 没有标签）。
    pub fn new() -> Self {
        Self::default()
    }

    /// B 的条目（只读）。
    ///
    /// 生产路径读的是 [`Panes::strip_b`]（它只要文档下标）；留着切片是给
    /// 「谁被克隆了」这类诊断用的 —— 与 `documents::Buffer::view` 同一个理由：
    /// 它在**生产**分支里，只是当前没有调用点。
    #[allow(dead_code)]
    pub fn entries_b(&self) -> &[Entry] {
        &self.b
    }

    /// B 的标签数（诊断 / 测试）。
    #[allow(dead_code)]
    pub fn len_b(&self) -> usize {
        self.b.len()
    }

    /// B 是空的吗（空 ⇔ 分栏该收起来）。
    pub fn is_empty_b(&self) -> bool {
        self.b.is_empty()
    }

    /// A 的标签表：`0..docs` 里不在 B 的**非克隆**条目中的那些，保持打开顺序。
    ///
    /// 克隆条目（`cloned == true`）**不**从 A 里去掉 —— 那正是「同一文档两个视图」。
    pub fn strip_a(&self, docs: usize) -> Vec<usize> {
        (0..docs)
            .filter(|doc| !self.b.iter().any(|e| e.doc == *doc && !e.cloned))
            .collect()
    }

    /// B 的标签表（文档下标，按 B 自己的顺序）。
    pub fn strip_b(&self) -> Vec<usize> {
        self.b.iter().map(|e| e.doc).collect()
    }

    /// B 的活标签（文档下标）。
    pub fn active_doc_b(&self) -> Option<usize> {
        self.b.get(self.active_b).map(|e| e.doc)
    }

    /// B 是否显示某个文档（诊断 / 测试）。
    #[allow(dead_code)]
    pub fn shows_b(&self, doc: usize) -> bool {
        self.b.iter().any(|e| e.doc == doc)
    }

    /// 把 B 的活标签设成某个文档（不存在 → `false`，不夹紧）。
    pub fn set_active_b(&mut self, doc: usize) -> bool {
        match self.b.iter().position(|e| e.doc == doc) {
            Some(i) => {
                self.active_b = i;
                true
            }
            None => false,
        }
    }

    /// 把一个文档放到 B（`clone == false` 时它从 A 的标签表里消失）。
    ///
    /// 返回 `true` 表示真的改了归属。已经显示在 B 里 → 只把它设成活标签，返回
    /// `false`（不是一次归属变化）。
    pub fn open_in_b(&mut self, doc: usize, clone: bool) -> bool {
        if let Some(i) = self.b.iter().position(|e| e.doc == doc) {
            self.active_b = i;
            // 已存在的克隆条目被「搬过来」时升级成独占（否则 A 里会同时留着它）。
            if !clone && self.b[i].cloned {
                self.b[i].cloned = false;
                return true;
            }
            return false;
        }
        self.b.push(Entry { doc, cloned: clone });
        self.active_b = self.b.len() - 1;
        true
    }

    /// 把 B 里的某个文档移出 B（回 A）。
    pub fn remove_from_b(&mut self, doc: usize) -> bool {
        let Some(i) = self.b.iter().position(|e| e.doc == doc) else {
            return false;
        };
        self.b.remove(i);
        if self.active_b >= self.b.len() {
            self.active_b = self.b.len().saturating_sub(1);
        }
        true
    }

    /// `Ctrl+Tab` / `Ctrl+Shift+Tab` 在 B 里走一格（B 少于 2 个标签 → `false`）。
    ///
    /// 生产路径的 `cycle_tab` 直接按 `strip_b` 走一格（最小改动的做法）；
    /// 这个方法连同它的单测保留下来，是因为「归属模型能自己走一格」是
    /// [`Panes::check`] 之外的另一条不变量。
    #[allow(dead_code)]
    pub fn cycle_b(&mut self, forward: bool) -> bool {
        if self.b.len() <= 1 {
            return false;
        }
        self.active_b = if forward {
            (self.active_b + 1) % self.b.len()
        } else {
            (self.active_b + self.b.len() - 1) % self.b.len()
        };
        true
    }

    /// 关掉一个文档之后重排下标（`Documents::close` 让后面所有下标 -1）。
    ///
    /// 被关掉的那个从 B 里消失；比它大的下标各减一。**不**改 A（A 是补集，
    /// 由 `Documents` 自己维护）。
    pub fn after_close(&mut self, closed: usize) {
        self.b.retain(|e| e.doc != closed);
        for e in &mut self.b {
            if e.doc > closed {
                e.doc -= 1;
            }
        }
        if self.active_b >= self.b.len() {
            self.active_b = self.b.len().saturating_sub(1);
        }
    }

    /// 当前状态的一份不变量快照（测试与 `debug_assert` 用）。
    ///
    /// | 检查 | 为什么 |
    /// |---|---|
    /// | 每个文档在 B 里最多一条 | 两条同文档的 B 标签会让 `set_active_b` 指向歧义 |
    /// | `active_b` 在范围内（空表时为 0） | 越界的活标签会在绘制时静默回退到 0 |
    pub fn check(&self) -> Result<(), String> {
        for (i, a) in self.b.iter().enumerate() {
            if self.b[i + 1..].iter().any(|b| b.doc == a.doc) {
                return Err(format!("文档 {} 在视图 B 里出现了两次", a.doc));
            }
        }
        if !self.b.is_empty() && self.active_b >= self.b.len() {
            return Err(format!(
                "活标签 {} 越界（B 有 {} 个标签）",
                self.active_b,
                self.b.len()
            ));
        }
        Ok(())
    }
}

// ── 拖动标签跨视图 ────────────────────────────────────────────────────────

/// 拖动的阶段结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragUpdate {
    /// 还没过阈值，或者位置没变。
    Stay,
    /// 正在拖（目标视图或插入位置变了）。
    Active,
    /// 指针离开了整个编辑区 —— 这一次拖动作废。
    Cancel,
}

/// 松手的结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragOutcome {
    /// 不改任何归属（`Esc` / 拖回原视图 / 拖到编辑区外）。
    Cancelled,
    /// 把某个文档搬到另一个视图（跨视图）。
    Moved {
        /// 被拖的文档。
        doc: usize,
        /// 来自哪个视图。
        from: Pane,
        /// 落到哪个视图。
        to: Pane,
    },
}

/// 一次标签拖动（纯状态机，与 `tabbar::Drag` 并存：那个管同视图内的重排）。
///
/// # 与 `tabbar::Drag` 的分工
///
/// | 场景 | 谁处理 |
/// |---|---|
/// | 在同一个标签栏里左右挪 | `tabbar::Drag`（已有，字节级不变） |
/// | 拖到**另一个视图**的标签栏/正文区 | 本类型 |
///
/// 两者共用同一个鼠标手势：按下时记位置，移动超过阈值才算拖动，松手时由
/// 指针落点决定归谁。`app` 在 `tab_drag_drop` 里先问本类型「跨视图吗」，
/// 不是就交回 `tabbar::Drag` 的老路径 —— 于是单视图的拖动路径逐字节不变。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TabDrag {
    /// 被拖的文档下标。
    pub doc: usize,
    /// 来自哪个视图。
    pub from: Pane,
    /// 按下点（客户区）。
    pub start: (i32, i32),
    /// 最近一次指针位置（客户区）。
    pub pointer: (i32, i32),
    /// 是否已经超过阈值。
    pub active: bool,
    /// 当前的落点视图（`None` = 还没进入拖动 / 在分栏线上 / 在编辑区外）。
    pub target: Option<Pane>,
}

impl TabDrag {
    /// 按下时开始（还没进入拖动）。
    pub fn begin(doc: usize, from: Pane, x: i32, y: i32) -> Self {
        Self {
            doc,
            from,
            start: (x, y),
            pointer: (x, y),
            active: false,
            target: None,
        }
    }

    /// 鼠标移动。`layout` 是**整个编辑区**的分栏几何（不是某个标签栏）。
    ///
    /// - 没过阈值（`threshold` 物理像素）→ `Stay`；
    /// - 指针在分栏线上 → `Active`，`target = None`（松手 = 取消）；
    /// - 指针在某个视图里 → `Active`，`target = Some(那个视图)`；
    /// - 指针在整个编辑区外（chrome / 状态栏 / 侧栏 / 窗外）→ `Cancel`。
    pub fn update(&mut self, layout: &Layout, x: i32, y: i32, threshold: i32) -> DragUpdate {
        self.pointer = (x, y);
        let threshold = threshold.max(1);
        if !self.active {
            if (x - self.start.0).abs() < threshold && (y - self.start.1).abs() < threshold {
                return DragUpdate::Stay;
            }
            self.active = true;
        }
        match layout.hit(x, y) {
            Hit::Pane(pane) => {
                self.target = Some(pane);
                DragUpdate::Active
            }
            // 分栏线上：还在拖，但落点未定（松手不改归属）。
            Hit::Divider => {
                self.target = None;
                DragUpdate::Active
            }
            Hit::Outside => {
                self.target = None;
                DragUpdate::Cancel
            }
        }
    }

    /// 松手（消费自己）。返回归属变化或取消。
    ///
    /// # 取消的三种情形（S5）
    ///
    /// | 情形 | 结果 |
    /// |---|---|
    /// | 没进入拖动 | `Cancelled` |
    /// | 落点是自己那个视图 | `Cancelled`（同视图重排由 `tabbar::Drag` 负责） |
    /// | 落点是分栏线 / 编辑区外 | `Cancelled` |
    ///
    /// 也就是说：**只有「松开在对方视图里」才改归属**。用户拖到一半按 `Esc`
    /// 时 `app` 直接丢掉本结构（`drop` 不被调用），于是同样什么都不改。
    pub fn drop(self) -> DragOutcome {
        if !self.active {
            return DragOutcome::Cancelled;
        }
        match self.target {
            Some(to) if to != self.from => DragOutcome::Moved {
                doc: self.doc,
                from: self.from,
                to,
            },
            _ => DragOutcome::Cancelled,
        }
    }

    /// 拖动指示：这一帧该高亮哪个视图（`None` = 不高亮）。
    ///
    /// v1 的实现把「正在拖到对面」画成状态栏的一句话（`标签已移到视图 B` 是松手后的
    /// 结果），而**没有**在对面那一块上画高亮框 —— 那要动 `Frame` 与像素断言，留给
    /// 后续。这个方法连同它的单测留着，是因为「落点视图」是拖动状态机的一部分。
    #[allow(dead_code)]
    pub fn highlight(&self) -> Option<Pane> {
        if !self.active {
            return None;
        }
        self.target.filter(|t| *t != self.from)
    }
}

// ── 同步滚动 ──────────────────────────────────────────────────────────────

/// 一个视图的滚动位置（垂直 = 缓冲行，水平 = 列）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScrollPos {
    pub top_line: u64,
    pub x_offset: u32,
}

/// 同步滚动的开关。
///
/// # 为什么只是一个 `bool` + 两个纯函数
///
/// 「同步」这件事没有状态：它把「源视图的滚动位置」按比例映射成「目标的滚动
/// 位置」。**唯一**需要小心的是反馈环 —— 而反馈环不是靠一个「正在同步」的
/// 标志位挡住的（标志位会漏掉重入），而是靠**方向**：只有活视图的手势能产生
/// 映射（[`SyncScroll::plan`] 的第一个参数就是活视图），跟随方的写入永远不经过
/// 这里。见 S6 与 `a_plan_is_idempotent_and_never_rebroadcasts`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SyncScroll {
    /// 开关（`false` = 一个像素都不动）。
    pub enabled: bool,
    /// **水平**也同步吗（`false` 时只同步垂直 —— 「左右对照」通常要的是行对齐）。
    pub horizontal: bool,
}

/// 垂直映射：`src_top / src_total` 的比例落到 `dst_total` 上。
///
/// # 口径
///
/// | 情形 | 结果 |
/// |---|---|
/// | `dst_total == 0` | `0`（目标没有行可对） |
/// | `src_total == dst_total` | `src_top`（逐行相等 —— 同一文档的两视图必须完全对齐，S7） |
/// | 其它 | `round(src_top * dst_total / src_total)`，夹到 `dst_total - 1` |
///
/// 「夹到 `dst_total - 1`」而不是 `dst_total`：目标的最顶行最多是最后一行
/// （再往后就是空白，滚进去会露出「没有内容」的底），而 `scroll` 层自己也会
/// 夹一次 —— 这里夹是为了让映射**单独看也合法**（测试不看 `scroll`）。
pub fn sync_vertical(src_top: u64, src_total: u64, dst_total: u64) -> u64 {
    if dst_total == 0 || src_total == 0 {
        return 0;
    }
    if src_total == dst_total {
        return src_top.min(dst_total.saturating_sub(1));
    }
    let scaled = (src_top as u128 * dst_total as u128 + src_total as u128 / 2) / src_total as u128;
    (scaled.min(u128::from(dst_total.saturating_sub(1))) as u64).min(dst_total.saturating_sub(1))
}

/// 水平映射：`src_x / src_cols` 的比例落到 `dst_cols` 上。
///
/// 口径与 [`sync_vertical`] 同形（同一份比例公式），只是单位从行换成列。
pub fn sync_horizontal(src_x: u32, src_cols: u32, dst_cols: u32) -> u32 {
    if dst_cols == 0 || src_cols == 0 {
        return 0;
    }
    if src_cols == dst_cols {
        return src_x.min(dst_cols.saturating_sub(1));
    }
    let scaled =
        (u64::from(src_x) * u64::from(dst_cols) + u64::from(src_cols) / 2) / u64::from(src_cols);
    (scaled.min(u64::from(dst_cols.saturating_sub(1))) as u32).min(dst_cols.saturating_sub(1))
}

impl SyncScroll {
    /// 一次滚动手势之后，「跟随方」应该被写到哪儿。
    ///
    /// # 参数为什么是「活视图」而不是「目标视图」
    ///
    /// 只有**活**视图能被用户滚（滚轮 / Page / `Ctrl+G` / refollow 都作用在
    /// `Documents::active` 上）。把活视图作为第一个参数，就等于在类型上要求
    /// 「发起方必须是活的那个」—— 跟随方的写入不经过本函数（它直接写缓存），
    /// 于是「A 滚 → B 滚 → A 又滚」这个环在结构上不存在。
    ///
    /// 返回 `None` = 这次不动（同步关着 / 目标就是自己 / 目标没有内容）。
    #[allow(clippy::too_many_arguments)]
    pub fn plan(
        &self,
        live: Pane,
        src: ScrollPos,
        src_total: u64,
        src_cols: u32,
        dst_total: u64,
        dst_cols: u32,
    ) -> Option<(Pane, ScrollPos)> {
        if !self.enabled {
            return None;
        }
        let dst = live.other();
        if dst_total == 0 {
            return None;
        }
        let top_line = sync_vertical(src.top_line, src_total, dst_total);
        let x_offset = if self.horizontal {
            sync_horizontal(src.x_offset, src_cols, dst_cols)
        } else {
            0
        };
        Some((dst, ScrollPos { top_line, x_offset }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一块 1000×800 的编辑区（左边 0、上面 0）—— 断言里的数字都对着它读。
    fn area() -> Rect {
        Rect::new(0, 0, 1000, 800)
    }

    fn cols(ratio: u16) -> Layout {
        allocate(area(), Axis::Columns, ratio, DIVIDER_PX, MIN_PANE_PX)
    }

    fn rows(ratio: u16) -> Layout {
        allocate(area(), Axis::Rows, ratio, DIVIDER_PX, MIN_PANE_PX)
    }

    // ══════════════════════════════════════════════════════════════════
    // 1. 几何：两个面板 + 一条分栏线
    // ══════════════════════════════════════════════════════════════════

    #[test]
    fn columns_split_leaves_two_panes_and_one_divider() {
        let l = cols(500);
        assert_eq!(l.a.left, 0, "A 贴左缘");
        assert_eq!(l.a.right, 498, "(1000 - 4) / 2 = 498");
        assert_eq!(l.divider.left, 498);
        assert_eq!(l.divider.right, 502, "分栏线宽 4 px");
        assert_eq!(l.b.left, 502);
        assert_eq!(l.b.right, 1000, "B 吃完剩下的像素");
        // 高度方向不切。
        assert_eq!(l.a.top, 0);
        assert_eq!(l.a.bottom, 800);
        assert_eq!(l.b.top, 0);
        assert_eq!(l.b.bottom, 800);
    }

    #[test]
    fn rows_split_leaves_two_panes_and_one_divider() {
        let l = rows(500);
        assert_eq!(l.a.top, 0);
        assert_eq!(l.a.bottom, 398);
        assert_eq!(l.divider.top, 398);
        assert_eq!(l.divider.bottom, 402);
        assert_eq!(l.b.top, 402);
        assert_eq!(l.b.bottom, 800);
        // 宽度方向不切。
        assert_eq!(l.a.right, 1000);
        assert_eq!(l.b.right, 1000);
    }

    #[test]
    fn panes_never_overlap_and_leave_one_divider() {
        // 任何比值下：A 的右缘 == 分栏线左缘，分栏线右缘 == B 的左缘。
        for ratio in [0u16, 1, 137, 500, 863, 999, 1000] {
            let l = cols(ratio);
            assert_eq!(l.a.right, l.divider.left, "ratio={ratio}");
            assert_eq!(l.divider.right, l.b.left, "ratio={ratio}");
            assert!(l.a.width() > 0 && l.b.width() > 0, "ratio={ratio}");
            assert_eq!(l.divider.width(), DIVIDER_PX, "ratio={ratio}");
            // 三段之和 == 整个区域（没有丢像素）。
            assert_eq!(
                l.a.width() + l.divider.width() + l.b.width(),
                1000,
                "ratio={ratio}"
            );
        }
    }

    #[test]
    fn ratio_is_clamped_so_both_panes_keep_their_minimum() {
        // 0 与 1000 都会被夹到「两边各 160 px」的边界上。
        let l = cols(0);
        assert!(
            l.a.width() >= MIN_PANE_PX && l.b.width() >= MIN_PANE_PX,
            "A={} B={}",
            l.a.width(),
            l.b.width()
        );
        let l = cols(1000);
        assert!(l.a.width() >= MIN_PANE_PX && l.b.width() >= MIN_PANE_PX);
        // 夹紧之后 A 的宽度**恰好**能通过 `usable * ratio / 1000` 还原出来。
        let clamped = clamp_ratio(area(), Axis::Columns, DIVIDER_PX, MIN_PANE_PX, 0);
        let usable = 1000 - DIVIDER_PX;
        assert!(
            (usable as i64 * clamped as i64) / 1000 >= MIN_PANE_PX as i64,
            "夹紧后的比值 {clamped} 仍让 A 小于最小值"
        );
    }

    #[test]
    fn a_too_narrow_area_falls_back_to_the_middle_instead_of_a_negative_pane() {
        // 100 px 宽 + 4 px 分栏：两个 160 px 的面板放不下 → 正中，且不为负。
        let small = Rect::new(0, 0, 100, 800);
        let l = allocate(small, Axis::Columns, 900, DIVIDER_PX, MIN_PANE_PX);
        assert!(l.a.width() > 0 && l.b.width() > 0);
        assert_eq!(l.a.width(), 48, "(100 - 4) / 2");
        assert_eq!(l.b.width(), 48);
        assert_eq!(l.divider.width(), 4);
        // 更极端：连分栏线都放不下。
        let tiny = Rect::new(0, 0, 2, 800);
        let l = allocate(tiny, Axis::Columns, 500, DIVIDER_PX, MIN_PANE_PX);
        assert_eq!(l.divider.width(), 4, "分栏线不缩 —— 它只有 4 px");
        assert_eq!(l.a.width(), 0);
        assert_eq!(l.b.width(), 0);
    }

    #[test]
    fn the_area_origin_is_respected() {
        // 侧栏 / chrome 之下：area 不从 (0,0) 开始，面板也要跟着偏移。
        let inner = Rect::new(240, 96, 1240, 896);
        let l = allocate(inner, Axis::Columns, 500, DIVIDER_PX, MIN_PANE_PX);
        assert_eq!(l.a.left, 240);
        assert_eq!(l.b.right, 1240);
        assert_eq!(l.divider.left, 240 + 498);
        let l = allocate(inner, Axis::Rows, 250, DIVIDER_PX, MIN_PANE_PX);
        assert_eq!(l.a.top, 96);
        assert_eq!(l.b.bottom, 896);
        assert_eq!(l.divider.top, 96 + (800 - 4) * 250 / 1000);
    }

    #[test]
    fn pointer_drag_moves_the_divider_and_clamps_at_both_ends() {
        // 拖到中间：分栏线中心跟着指针。
        let r = ratio_for_pointer(area(), Axis::Columns, DIVIDER_PX, MIN_PANE_PX, 500, 400);
        assert_eq!(r, 500, "正中");
        let l = allocate(area(), Axis::Columns, r, DIVIDER_PX, MIN_PANE_PX);
        assert_eq!(l.divider.left + DIVIDER_PX / 2, 500);
        // 拖到最左：夹到最小值，不会出现负宽面板。
        let r = ratio_for_pointer(area(), Axis::Columns, DIVIDER_PX, MIN_PANE_PX, -50, 400);
        let l = allocate(area(), Axis::Columns, r, DIVIDER_PX, MIN_PANE_PX);
        assert!(l.a.width() >= MIN_PANE_PX);
        // 拖到最右：同理。
        let r = ratio_for_pointer(area(), Axis::Columns, DIVIDER_PX, MIN_PANE_PX, 5000, 400);
        let l = allocate(area(), Axis::Columns, r, DIVIDER_PX, MIN_PANE_PX);
        assert!(l.b.width() >= MIN_PANE_PX);
        // 竖着拖竖线（y 变化）不影响比值 —— 用户上下晃手不该改分栏位置。
        let a = ratio_for_pointer(area(), Axis::Columns, DIVIDER_PX, MIN_PANE_PX, 300, 10);
        let b = ratio_for_pointer(area(), Axis::Columns, DIVIDER_PX, MIN_PANE_PX, 300, 700);
        assert_eq!(a, b);
    }

    #[test]
    fn hit_test_separates_panes_divider_and_outside() {
        let l = cols(500);
        assert_eq!(l.hit(10, 10), Hit::Pane(Pane::A));
        assert_eq!(l.hit(990, 700), Hit::Pane(Pane::B));
        assert_eq!(l.hit(499, 400), Hit::Divider);
        assert_eq!(l.hit(-1, 400), Hit::Outside, "左边界之外");
        assert_eq!(l.hit(1000, 400), Hit::Outside, "右边界是开区间");
        assert_eq!(l.hit(500, 800), Hit::Outside, "下边界之外");
    }

    // ══════════════════════════════════════════════════════════════════
    // 2. 标签归属
    // ══════════════════════════════════════════════════════════════════

    #[test]
    fn an_empty_split_shows_all_documents_in_a() {
        let panes = Panes::new();
        assert_eq!(panes.strip_a(3), vec![0, 1, 2]);
        assert!(panes.strip_b().is_empty());
        assert!(panes.is_empty_b());
        assert_eq!(panes.active_doc_b(), None);
        assert!(!panes.shows_b(1));
        assert!(panes.check().is_ok());
    }

    #[test]
    fn moving_a_tab_to_b_takes_it_out_of_a() {
        // 「拖动标签到另一视图」= 归属从 A 变成 B（不是复制）。
        let mut panes = Panes::new();
        assert!(panes.open_in_b(1, false), "第一次搬：真的改了归属");
        assert_eq!(panes.strip_a(3), vec![0, 2], "A 里少了 1");
        assert_eq!(panes.strip_b(), vec![1]);
        assert_eq!(panes.active_doc_b(), Some(1), "搬过来的那个成为 B 的活标签");
        // 再搬一次：只设活标签，不算归属变化。
        assert!(!panes.open_in_b(1, false));
        assert_eq!(panes.active_doc_b(), Some(1));
        assert!(panes.check().is_ok());
    }

    #[test]
    fn cloning_a_document_keeps_its_tab_in_a() {
        // 「克隆同一文档可以后置」：B 里的克隆条目不从 A 里拿掉。
        let mut panes = Panes::new();
        assert!(panes.open_in_b(2, true));
        assert_eq!(panes.strip_a(3), vec![0, 1, 2], "克隆时 A 一份不少");
        assert_eq!(panes.strip_b(), vec![2]);
        assert!(panes.shows_b(2));
        // 把克隆「搬」过来（clone=false）→ A 才失去它。
        assert!(panes.open_in_b(2, false));
        assert_eq!(panes.strip_a(3), vec![0, 1]);
        assert_eq!(panes.strip_b(), vec![2]);
    }

    #[test]
    fn removing_from_b_returns_the_tab_to_a_in_open_order() {
        let mut panes = Panes::new();
        panes.open_in_b(0, false);
        panes.open_in_b(2, false);
        assert_eq!(panes.strip_a(3), vec![1]);
        assert!(panes.remove_from_b(0));
        assert_eq!(
            panes.strip_a(3),
            vec![0, 1],
            "A 的顺序是打开顺序，不是回搬顺序"
        );
        assert_eq!(panes.strip_b(), vec![2]);
        // 移出一个不存在的 → false（不夹紧、不 panic）。
        assert!(!panes.remove_from_b(0));
    }

    #[test]
    fn closing_a_document_remaps_both_the_b_entries_and_the_active_index() {
        let mut panes = Panes::new();
        panes.open_in_b(1, false);
        panes.open_in_b(3, false);
        panes.set_active_b(3);
        // 关掉文档 0：B 里的 1 / 3 各减一 → 0 / 2。
        panes.after_close(0);
        assert_eq!(panes.strip_b(), vec![0, 2]);
        assert_eq!(
            panes.active_doc_b(),
            Some(2),
            "活标签跟着它自己走，不是跟着下标"
        );
        // 关掉 B 的活标签：B 收缩，活标签落到新的最后一个。
        panes.after_close(2);
        assert_eq!(panes.strip_b(), vec![0]);
        assert_eq!(panes.active_doc_b(), Some(0));
        assert!(panes.check().is_ok());
    }

    #[test]
    fn cycling_in_b_wraps_and_needs_two_tabs() {
        let mut panes = Panes::new();
        panes.open_in_b(0, false);
        assert!(!panes.cycle_b(true), "只有一个标签时不切");
        panes.open_in_b(2, false);
        assert_eq!(panes.active_doc_b(), Some(2));
        assert!(panes.cycle_b(true));
        assert_eq!(panes.active_doc_b(), Some(0), "环绕到第一个");
        assert!(panes.cycle_b(false));
        assert_eq!(panes.active_doc_b(), Some(2), "反向回到最后一个");
    }

    #[test]
    fn check_rejects_duplicates_and_out_of_range_active() {
        let mut panes = Panes::new();
        panes.b = vec![
            Entry {
                doc: 1,
                cloned: false,
            },
            Entry {
                doc: 1,
                cloned: true,
            },
        ];
        assert!(panes.check().is_err(), "同文档两条必须被拒");
        let mut panes = Panes::new();
        panes.b = vec![Entry {
            doc: 0,
            cloned: false,
        }];
        panes.active_b = 5;
        assert!(panes.check().is_err(), "越界的活标签必须被拒");
    }

    // ══════════════════════════════════════════════════════════════════
    // 3. 拖动跨视图
    // ══════════════════════════════════════════════════════════════════

    #[test]
    fn dragging_across_the_divider_targets_the_other_pane() {
        let l = cols(500);
        let mut d = TabDrag::begin(4, Pane::A, 100, 30);
        // 还没过阈值：不算拖动。
        assert_eq!(d.update(&l, 101, 31, 4), DragUpdate::Stay);
        assert_eq!(d.highlight(), None);
        // 拖到 B 的正文区。
        assert_eq!(d.update(&l, 700, 300, 4), DragUpdate::Active);
        assert_eq!(d.highlight(), Some(Pane::B));
        assert_eq!(
            d.drop(),
            DragOutcome::Moved {
                doc: 4,
                from: Pane::A,
                to: Pane::B
            }
        );
    }

    #[test]
    fn dropping_back_on_the_same_pane_only_reorders() {
        let l = cols(500);
        let mut d = TabDrag::begin(2, Pane::B, 700, 30);
        assert_eq!(d.update(&l, 720, 30, 4), DragUpdate::Active);
        assert_eq!(d.target, Some(Pane::B));
        assert_eq!(d.highlight(), None, "拖在自己视图里不高亮对面的视图");
        assert_eq!(
            d.drop(),
            DragOutcome::Cancelled,
            "同视图重排由 tabbar::Drag 处理，本类型不改归属"
        );
    }

    #[test]
    fn cancelling_a_drag_changes_nothing() {
        // 拖到编辑区外 → update 返回 Cancel；app 会直接丢掉这个状态。
        let l = cols(500);
        let mut d = TabDrag::begin(1, Pane::A, 100, 30);
        assert_eq!(d.update(&l, 600, 900, 4), DragUpdate::Cancel, "状态栏之下");
        assert_eq!(d.target, None);
        assert_eq!(d.drop(), DragOutcome::Cancelled);
        // `Esc`：app 不调 `drop`，但即使调了也只有 `Cancelled`（没进入拖动）。
        let d = TabDrag::begin(1, Pane::A, 100, 30);
        assert_eq!(d.drop(), DragOutcome::Cancelled);
        // 分栏线上松手同样不改归属。
        let mut d = TabDrag::begin(1, Pane::A, 100, 30);
        assert_eq!(d.update(&l, 500, 300, 4), DragUpdate::Active);
        assert_eq!(d.target, None);
        assert_eq!(d.drop(), DragOutcome::Cancelled);
    }

    #[test]
    fn a_drag_that_moves_back_and_forth_ends_where_it_is_released() {
        let l = cols(500);
        let mut d = TabDrag::begin(0, Pane::A, 100, 30);
        d.update(&l, 700, 300, 4); // 到 B
        assert_eq!(d.target, Some(Pane::B));
        d.update(&l, 200, 300, 4); // 拖回 A
        assert_eq!(d.target, Some(Pane::A));
        assert_eq!(
            d.drop(),
            DragOutcome::Cancelled,
            "拖回原处 = 不改归属（用户反悔了）"
        );
    }

    #[test]
    fn the_threshold_scales_with_dpi() {
        let l = cols(500);
        // 4 逻辑像素在 200% 下是 8 物理像素。
        let mut d = TabDrag::begin(0, Pane::A, 100, 30);
        assert_eq!(d.update(&l, 106, 30, 8), DragUpdate::Stay, "6 px < 8 px");
        assert_eq!(d.update(&l, 109, 30, 8), DragUpdate::Active, "9 px ≥ 8 px");
    }

    // ══════════════════════════════════════════════════════════════════
    // 4. 同步滚动
    // ══════════════════════════════════════════════════════════════════

    #[test]
    fn sync_is_off_by_default_and_does_nothing() {
        let sync = SyncScroll::default();
        assert_eq!(
            sync.plan(
                Pane::A,
                ScrollPos {
                    top_line: 500,
                    x_offset: 40
                },
                1000,
                200,
                1000,
                200
            ),
            None
        );
    }

    #[test]
    fn sync_between_two_documents_is_proportional() {
        // A 是 1000 行、B 是 5000 行：A 的 10% 位置 → B 的 10% 位置。
        assert_eq!(sync_vertical(100, 1000, 5000), 500);
        assert_eq!(sync_vertical(500, 1000, 5000), 2500);
        // 99.9% 的位置落在 4995（比例取整），**不是**「最后一行」——
        // 目标文档的最后一行只有源也滚到最后时才对得上。
        assert_eq!(sync_vertical(999, 1000, 5000), 4995);
        // 越界的源（`top_line == total`，正常路径不会有）夹在 `dst_total - 1`。
        assert_eq!(sync_vertical(1000, 1000, 5000), 4999);
        // 反向（B 是 1000 行的那个视图被滚）：5000 行里的 2500 → 1000 行里的 500。
        assert_eq!(sync_vertical(2500, 5000, 1000), 500);
        // 目标没有行 → 0（不 panic、不越界）。
        assert_eq!(sync_vertical(7, 100, 0), 0);
        // 源没有行 → 0。
        assert_eq!(sync_vertical(0, 0, 100), 0);
    }

    #[test]
    fn sync_between_the_same_document_is_line_for_line() {
        // S7：同一文档的两个视图同步之后必须**完全对齐**（不能因为取整差一行）。
        for line in [0u64, 1, 17, 499, 999] {
            assert_eq!(sync_vertical(line, 1000, 1000), line, "line={line}");
        }
        for x in [0u32, 3, 80, 199] {
            assert_eq!(sync_horizontal(x, 200, 200), x);
        }
    }

    #[test]
    fn sync_plans_the_other_pane_and_only_when_enabled() {
        let on = SyncScroll {
            enabled: true,
            horizontal: true,
        };
        let src = ScrollPos {
            top_line: 200,
            x_offset: 60,
        };
        let planned = on
            .plan(Pane::A, src, 1000, 300, 2000, 600)
            .expect("同步开着");
        assert_eq!(planned.0, Pane::B, "跟随方永远是另一个视图");
        assert_eq!(planned.1.top_line, 400);
        assert_eq!(planned.1.x_offset, 120);
        // 活视图换成 B 时，跟随方是 A。
        let planned = on.plan(Pane::B, src, 1000, 300, 2000, 600).unwrap();
        assert_eq!(planned.0, Pane::A);
        // 垂直关不掉（它是主语义），水平可关：关掉时 x 归 0（不保留旧偏移）。
        let vertical_only = SyncScroll {
            enabled: true,
            horizontal: false,
        };
        let planned = vertical_only
            .plan(Pane::A, src, 1000, 300, 2000, 600)
            .unwrap();
        assert_eq!(planned.1.x_offset, 0);
        assert_eq!(planned.1.top_line, 400);
    }

    #[test]
    fn a_plan_is_idempotent_and_never_rebroadcasts() {
        // 反馈环的判据：把「跟随方的结果」再喂给 plan 时，**跟随方会变成活视图**。
        // 而 app 只在活视图被用户滚时调 plan —— 于是第二跳根本不会发生。
        // 这里断言两件事：
        //   ① plan 是幂等的：同一个源连续算两次得到同一个落点；
        //   ② 跟随方那一侧**没有**可以自发触发的入口（plan 的第一个参数是活视图，
        //      而落点一定不是活视图 —— 想再同步一次必须先把焦点切过去）。
        let sync = SyncScroll {
            enabled: true,
            horizontal: true,
        };
        let src = ScrollPos {
            top_line: 300,
            x_offset: 10,
        };
        let first = sync.plan(Pane::A, src, 1000, 100, 4000, 400).unwrap();
        let again = sync.plan(Pane::A, src, 1000, 100, 4000, 400).unwrap();
        assert_eq!(first, again, "同一个源必须算出同一个落点（幂等）");
        assert_eq!(first.0, Pane::B);
        // 用落点当源、**但活视图仍是 A**：结果不是「A 被改」，而是「B 再被算一次」。
        // 也就是说 plan 永远不会写回活视图 —— 环在这里断掉。
        let second = sync.plan(Pane::A, first.1, 4000, 400, 1000, 100).unwrap();
        assert_eq!(second.0, Pane::B, "plan 的目标恒为活视图的另一侧");
        assert!(
            second.1.top_line <= first.1.top_line,
            "把放大后的位置映射回小文档不会越界"
        );
    }

    #[test]
    fn horizontal_sync_is_proportional_and_clamped() {
        assert_eq!(sync_horizontal(50, 200, 400), 100);
        assert_eq!(sync_horizontal(199, 200, 400), 398);
        assert_eq!(sync_horizontal(200, 200, 400), 399, "越界夹在 dst_cols-1");
        assert_eq!(sync_horizontal(199, 200, 0), 0);
        assert_eq!(sync_horizontal(0, 0, 400), 0);
    }

    #[test]
    fn pane_helpers_are_symmetric() {
        assert_eq!(Pane::A.other(), Pane::B);
        assert_eq!(Pane::B.other(), Pane::A);
        assert_eq!(Pane::from_index(0), Some(Pane::A));
        assert_eq!(Pane::from_index(1), Some(Pane::B));
        assert_eq!(Pane::from_index(2), None);
        assert_eq!(Pane::A.index(), 0);
        assert_eq!(Pane::B.index(), 1);
        assert_eq!(axis_name(Axis::Columns), "左右");
        assert_eq!(axis_name(Axis::Rows), "上下");
    }
}
