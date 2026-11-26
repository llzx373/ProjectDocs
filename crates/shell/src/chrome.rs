//! **阶段六批次 1（FR-8.1 / 8.2 / 8.11）**：窗口 chrome 的**唯一几何**。
//!
//! # 这一层是什么
//!
//! 它把「客户区里每一块矩形在哪」算成一个值 [`ChromeRects`]，然后**所有**消费者都读它：
//!
//! ```text
//!   ┌──────────────────────────────────────────┐ 0
//!   │ [ ◆ a.txt ×][ b.txt* ×]      [▾][－][□][×] │ ← title（30）
//!   ├──────────────────────────────────────────┤
//!   │  文件  编辑  选择  搜索  查看  转到        │ ← menu（24，批次 3 才开）
//!   ├──────────────────────────────────────────┤
//!   │ [保存][撤销][重做] │ …        F:\srcs\a.txt │ ← toolbar（30，批次 4 才开）
//!   ├──────────────────────────────────────────┤
//!   │  行号 │ 正文 …                             │ ← body
//!   ├──────────────────────────────────────────┤
//!   │ 状态栏                                    │ ← status（34）
//!   └──────────────────────────────────────────┘ client_h
//! ```
//!
//! | 消费者 | 读哪一项 | 为什么必须同一个值 |
//! |---|---|---|
//! | `view::draw_frame` | 全部 | 画在哪 |
//! | `app::apply_click` / `chrome::hit` | 全部 | **点在哪** —— 与「画在哪」必须逐像素一致 |
//! | `app::invalidate` | `body` / `title` / … | 只失效该失效的那几条 |
//! | `app::paint` 的 IME 贴位 | `body.top` | 候选框要贴在正文第一行的坐标系里 |
//! | `WM_SIZE` 的 `page_rows` | `body.height()` | 一屏几行必须与真正画得下的行数一致 |
//!
//! 五处**同一来源**这件事，与 `caret::caret_rect` 是唯一的字节→像素换算是同一条纪律：
//! 一旦有第二处自己算，用户就会「点到标签却跳了光标」。
//!
//! # 零 Win32
//!
//! 本模块**不** `use windows::*`：输入是四个数字与三个布尔，输出是若干矩形与一个命中枚举。
//! 于是「宽度分配、边界归属、层级」全部能在 `cargo test` 里钉住，不必开窗口。
//! 与 `tabbar` / `filetree` / `results` 同一条纪律。
//!
//! # 与 `tabbar` / `filetree` 的分工
//!
//! 那两者管的是**自己那一块里面**怎么排（标签槽位、树的缩进）；
//! 本模块只管「那一块**在哪**」。所以 [`ChromeRects::tabs`] 给出标签**可用区**，
//! 槽位由 `tabbar::layout_in` 在这个区里排。

/// 标题行高度（96 DPI 逻辑像素）。
///
/// 30 px = Windows 标准 caption 按钮高。里面标签 24 高（上下各留 3），
/// 于是标签的底色不会顶到窗口上缘。
pub const TITLE_H: i32 = 30;

/// 菜单栏高度（96 DPI）。
///
/// 24 px 与 `view::PROMPT_HEIGHT`（28）同一量级、略矮：它是**常驻** chrome。
pub const MENU_H: i32 = 24;

/// 工具栏高度（96 DPI）。
///
/// 30 px 装得下 24 高的按钮与 16×16 图标（上下各 3）。
pub const TOOLBAR_H: i32 = 30;

/// 窗口可缩放边缘的带宽（96 DPI 逻辑像素）。
///
/// 鼠标落在离客户区边缘这么近的位置时，`WM_NCHITTEST` 返回 `HTLEFT…HTBOTTOMRIGHT`。
/// 4 px 是 Windows 自己的默认手感（`SM_CXSIZEFRAME` 在 96 DPI 下是 4–5）。
///
/// `dead_code` 的理由：批次 1 的这一半（`app::nchittest`）用它，而本模块的单测
/// 不覆盖 `WM_NCHITTEST`（那是 Win32 的分派，只能在真窗口上验）。
#[allow(dead_code)]
pub const RESIZE_BAND: i32 = 4;

/// 每个窗口控件（最小化 / 最大化 / 关闭）的宽度（96 DPI 逻辑像素）。
///
/// 46 px 是 Win10/11 的 caption 按钮宽（`SM_CXSIZEFRAME` + 41 左右）。
pub const WINDOW_BUTTON_W: i32 = 46;

/// 标签溢出按钮的宽度（96 DPI 逻辑像素）。只在有溢出时出现。
pub const OVERFLOW_W: i32 = 20;

/// 标签区左侧边距（96 DPI）。
pub const TABS_MARGIN: i32 = 8;

/// 一个小矩形（客户区坐标，物理像素）。
///
/// 刻意不用 `RECT`：那是 Win32 类型，而本模块要能在**不引入 windows crate 的单测**里
/// 被断言 —— 与 `tabbar::TabRect` 同一条理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    /// 左缘（含）。
    pub left: i32,
    /// 上缘（含）。
    pub top: i32,
    /// 右缘（不含）。
    pub right: i32,
    /// 下缘（不含）。
    pub bottom: i32,
}

impl Rect {
    /// 宽（可能为 0 或负 —— 极小窗口；调用方应当用 [`Rect::is_empty`] 判）。
    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    /// 高。
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }

    /// 是否是空矩形（宽或高 ≤ 0）。
    pub fn is_empty(&self) -> bool {
        self.width() <= 0 || self.height() <= 0
    }

    /// 点是否落在**内部**（左闭右开、上闭下开）。
    ///
    /// 半开区间不是随意选的：相邻两块 `[0, 100)` 与 `[100, 200)` 的边界归属必须唯一，
    /// 否则 100 这一列会同时命中两块（或都不命中）。与 `tabbar::TabRect::contains`
    /// 逐字相同。
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    /// 一条水平带（整宽，给定上下缘）。
    fn band(top: i32, bottom: i32, width: i32) -> Self {
        Self {
            left: 0,
            top,
            right: width,
            bottom,
        }
    }
}

/// 三条 chrome 带各自是否启用。
///
/// # 为什么用三个布尔而不是一个枚举
///
/// 批次 1 只开 `title`，批次 3 打开 `menu`，批次 4 打开 `toolbar`。
/// 三个布尔让「哪几条带在画」是**数据**，于是 [`layout`] 的公式一次写完、
/// 后面两批只翻转一个 `true` —— 不可能出现「批次 3 顺手改了批次 1 的算术」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChromeRows {
    /// 标题行（标签 + 窗口控件）。
    pub title: bool,
    /// 菜单栏。
    pub menu: bool,
    /// 工具栏。
    pub toolbar: bool,
}

impl ChromeRows {
    /// `--chrome=modern` 的批次 1 形态：只有标题行。
    #[cfg_attr(not(test), allow(dead_code))]
    pub const TITLE_ONLY: Self = Self {
        title: true,
        menu: false,
        toolbar: false,
    };

    /// `--chrome=modern` 的批次 3 形态：标题行 + 菜单栏。
    #[cfg_attr(not(test), allow(dead_code))]
    pub const TITLE_AND_MENU: Self = Self {
        title: true,
        menu: true,
        toolbar: false,
    };

    /// 三条全开（批次 4 之后的最终形态）。
    ///
    /// `dead_code` 的理由：它现在只被 `--chrome-probe --all` 与单测用到，
    /// 而生产路径要等批次 3（菜单栏）与批次 4（工具栏）各自打开自己那一条。
    /// 留着它是因为「三条全开」这组几何**现在**就必须正确 —— `chrome` 的单测
    /// 用它验证「带不重叠 / 高度守恒」，而那两条不变量与「哪几条带已实现」无关。
    #[allow(dead_code)]
    pub const ALL: Self = Self {
        title: true,
        menu: true,
        toolbar: true,
    };

    /// 一条都不开（`--chrome=classic`：走今天那条路径，chrome 区域高度为 0）。
    pub const NONE: Self = Self {
        title: false,
        menu: false,
        toolbar: false,
    };
}

impl Default for ChromeRows {
    fn default() -> Self {
        // 缺省 = classic（批次 6 之前缺省的 `--chrome` 就是 classic）。
        Self::NONE
    }
}

/// 一帧的 chrome 几何。**所有** chrome 消费者只读这个值。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ChromeRects {
    /// 标题行整体（含窗口控件与右侧空白）。
    pub title: Rect,
    /// 标签**可用区**（标题行内，已扣掉左边距、溢出钮与三个窗口控件）。
    ///
    /// `tabbar::layout_in` 在这个区里排槽位。
    pub tabs: Rect,
    /// 三个窗口控件：`[最小化, 最大化/还原, 关闭]`。
    ///
    /// 顺序即从左到右。关闭在**最右**（贴客户区右缘）。
    pub window_buttons: [Rect; 3],
    /// 溢出按钮（`▾`）。`None` = 这一帧不需要（标签都放得下）。
    pub overflow: Option<Rect>,
    /// 菜单栏整体。
    pub menu: Rect,
    /// 工具栏整体。
    pub toolbar: Rect,
    /// 工具栏右端的路径条。
    pub path_chip: Rect,
    /// 正文区（行号槽 + 正文；**不含**左侧栏与右侧预览 —— 那两者在 body 内部再切）。
    pub body: Rect,
    /// 状态栏。
    pub status: Rect,
    /// 三条 chrome 带的总高 = `body.top`。
    pub chrome_h: i32,
}

impl ChromeRects {
    /// 三条 chrome 带是不是都没开（= 今天那条路径）。
    ///
    /// 生产路径不调它（`draw_frame` 判 `Frame::chrome` 是否为 `None`）——
    /// 它是单测里「classic 时 chrome_h == 0」那条断言的入口。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_classic(&self) -> bool {
        self.chrome_h == 0
    }
}

/// 算一帧的 chrome 几何。
///
/// # 输入
///
/// - `client_w` / `client_h`：客户区尺寸（**物理像素**）。
/// - `scale`：DPI 缩放（96 DPI = 1.0）。
/// - `rows`：哪几条带在画（见 [`ChromeRows`]）。
/// - `has_overflow`：标签是否放不下（决定要不要给溢出钮留位置）。
/// - `status_h`：状态栏高度（物理像素，由 `view::scaled_status_bar_height` 给）。
///
/// # 三条不变量（单测钉住）
///
/// 1. **带不重叠且顺序固定**：`title ⊂ [0, title_h)`、`menu` 紧跟其后、`toolbar` 再后、
///    `body` 从三者之和开始、`status` 贴底。
/// 2. **`body.height() + chrome_h + status_h == client_h`**（没有空隙、没有重叠）。
/// 3. **禁用的带高 0 且矩形为空** —— 于是批次 1 那一帧与「今天的路径」在 y 上等价。
///
/// # 为什么窗口控件**永远**存在
///
/// 即使 `rows.title == false`（classic），三个控件的矩形也照算 —— 但那时它们是空矩形
/// （`title` 高 0，控件跟着高 0）。调用方只看 `title.is_empty()` 就知道该不该画。
/// 让「控件是否存在」与「title 是否启用」是同一个事实，避免两种真值。
pub fn layout(
    client_w: i32,
    client_h: i32,
    scale: f32,
    rows: ChromeRows,
    has_overflow: bool,
    status_h: i32,
) -> ChromeRects {
    let w = client_w.max(1);
    let h = client_h.max(1);

    let mut title_h = if rows.title { scale_px(TITLE_H, scale) } else { 0 };
    let mut menu_h = if rows.menu { scale_px(MENU_H, scale) } else { 0 };
    let mut toolbar_h = if rows.toolbar { scale_px(TOOLBAR_H, scale) } else { 0 };

    // # 极小窗口：三条带必须**让位**给状态栏与正文
    //
    // 高度守恒（`chrome_h + body + status == client_h`）是一条不变量，
    // 而 200% DPI 下「三条带 + 状态栏」= 168 + 68 = 236 已经超过一个 200 px 高的客户区。
    // 若只夹紧状态栏，chrome 就会把正文挤成负高度、并让三段之和超出客户区。
    //
    // 取舍：状态栏优先（它是常驻信息），**其次**是正文至少留 1 px，
    // 剩下的才给 chrome —— 从**最下面那条带**开始砍（工具栏 → 菜单栏 → 标题行）。
    // 这样极小窗口里用户先失去的是工具栏，最后才是标题行（窗口还能拖）。
    let status_h = status_h.clamp(0, h);
    let budget = (h - status_h).max(0);
    let want = title_h + menu_h + toolbar_h;
    if want > budget {
        // 从下往上砍。
        let mut over = want - budget;
        let cut = toolbar_h.min(over);
        toolbar_h -= cut;
        over -= cut;
        if over > 0 {
            let cut = menu_h.min(over);
            menu_h -= cut;
            over -= cut;
        }
        if over > 0 {
            title_h -= title_h.min(over);
        }
    }

    let mut y = 0;
    let title = Rect::band(y, y + title_h, w);
    y += title_h;
    let menu = Rect::band(y, y + menu_h, w);
    y += menu_h;
    let toolbar = Rect::band(y, y + toolbar_h, w);
    y += toolbar_h;
    let chrome_h = y;

    // 状态栏贴底。
    let status = Rect::band(h - status_h, h, w);
    // 正文 = chrome 之下、状态栏之上。
    let body = Rect::band(chrome_h.min(h), (h - status_h).max(chrome_h.min(h)), w);

    // ── 标题行内部：从右往左摆窗口控件 ────────────────────────────────────
    //
    // 顺序是**关闭在最右**（贴客户区右缘），向左依次是最大化、最小化。
    // 这与 Windows / 所有主流桌面一致，用户闭着眼也能点中。
    let btn_w = scale_px(WINDOW_BUTTON_W, scale).max(1);
    let close = Rect {
        left: (w - btn_w).max(0),
        top: title.top,
        right: w,
        bottom: title.bottom,
    };
    let maximize = Rect {
        left: (close.left - btn_w).max(0),
        top: title.top,
        right: close.left,
        bottom: title.bottom,
    };
    let minimize = Rect {
        left: (maximize.left - btn_w).max(0),
        top: title.top,
        right: maximize.left,
        bottom: title.bottom,
    };

    // 溢出钮紧贴窗口控件左侧（只在需要时留位置）。
    let overflow = if has_overflow && !title.is_empty() {
        let ow = scale_px(OVERFLOW_W, scale).max(1);
        let right = minimize.left;
        Some(Rect {
            left: (right - ow).max(0),
            top: title.top,
            right,
            bottom: title.bottom,
        })
    } else {
        None
    };

    // 标签可用区：左边距 → 溢出钮（或窗口控件）左缘，右侧再留一个左边距。
    let margin = scale_px(TABS_MARGIN, scale).max(0);
    let tabs_right = overflow
        .map(|r| r.left)
        .unwrap_or(minimize.left)
        .saturating_sub(margin);
    let tabs = Rect {
        left: margin.min(w),
        top: title.top,
        right: tabs_right.max(margin.min(w)),
        bottom: title.bottom,
    };

    // ── 工具栏内部的路径条 ────────────────────────────────────────────────
    //
    // 右端固定宽度（`路径条最宽 = 客户区宽的 1/3`）。批次 4 才真正用；
    // 现在算出来是为了让「三条全开」的几何一次正确。
    let chip_w = (w / 3).max(0);
    let path_chip = Rect {
        left: (w - chip_w).max(0),
        top: toolbar.top,
        right: w,
        bottom: toolbar.bottom,
    };

    ChromeRects {
        title,
        tabs,
        window_buttons: [minimize, maximize, close],
        overflow,
        menu,
        toolbar,
        path_chip,
        body,
        status,
        chrome_h,
    }
}

/// 一次鼠标点击命中了 chrome 的哪一块。
///
/// # 为什么「空白」是一个独立变体，而不是 `None`
///
/// 因为两者的处理**相反**：落在标题行的空白处 = 拖动窗口（`HTCAPTION`），
/// 落在菜单栏/工具栏的空隙里 = **吞掉**（什么都不做），而落在 chrome 之外
/// = 交给正文的命中测试。把它们合并成 `None` 会让「点工具栏空隙 → 光标跳到正文第一行」
/// 这种荒唐结果有入口。与 `tabbar::Hit` 的 `Gap` / `None` 同一套理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    /// 第 `index` 个窗口控件（0 最小化 / 1 最大化-还原 / 2 关闭）。
    WindowButton(usize),
    /// 溢出钮。
    Overflow,
    /// 标签区里（具体哪一块由 `tabbar::hit_test` 再判）。
    Tabs,
    /// 菜单栏里（具体哪一项由 `menu::hit` 再判）。
    Menu,
    /// 工具栏里（具体哪个按钮由 `toolbar::hit` 再判）。
    Toolbar,
    /// 工具栏右端路径条（**吞掉**：它只是显示，但也不能穿透到正文）。
    PathChip,
    /// 标题行的空白处 —— **拖动窗口**（`HTCAPTION`）。
    TitleBlank,
    /// chrome 里、但不属于任何控件（菜单栏/工具栏的空隙）—— **吞掉**。
    ChromeBlank,
    /// 不在 chrome 里 —— 交给正文。
    None,
}

/// 命中测试：客户区坐标 `(x, y)` 落在 chrome 的哪里。
///
/// # 判据顺序（唯一一处定义）
///
/// 1. 三个窗口控件（它们在标题行**最右**，且互相紧贴）
/// 2. 溢出钮
/// 3. 标签可用区
/// 4. 菜单栏
/// 5. 工具栏的路径条
/// 6. 工具栏
/// 7. 标题行空白 → [`Hit::TitleBlank`]
/// 8. chrome 内其余（菜单栏/工具栏的空隙）→ [`Hit::ChromeBlank`]
/// 9. 其它 → [`Hit::None`]
///
/// **顺序只影响「重叠时谁赢」**，而按 [`layout`] 的不变量它们本不重叠 ——
/// 所以这里的顺序是一份**双保险**，不是功能。
pub fn hit(rects: &ChromeRects, x: i32, y: i32) -> Hit {
    // ① 窗口控件（关闭在最右，所以从上到下第一个命中的就是它）。
    for (i, r) in rects.window_buttons.iter().enumerate() {
        if r.contains(x, y) {
            return Hit::WindowButton(i);
        }
    }
    // ② 溢出钮。
    if let Some(r) = rects.overflow {
        if r.contains(x, y) {
            return Hit::Overflow;
        }
    }
    // ③ 标签可用区（具体槽位由 `tabbar::hit_test` 再判）。
    if rects.tabs.contains(x, y) {
        return Hit::Tabs;
    }
    // ④ 菜单栏。
    if rects.menu.contains(x, y) {
        return Hit::Menu;
    }
    // ⑤ 路径条（在工具栏内部，先判它才不会当成「工具栏空隙」）。
    if rects.path_chip.contains(x, y) {
        return Hit::PathChip;
    }
    // ⑥ 工具栏。
    if rects.toolbar.contains(x, y) {
        return Hit::Toolbar;
    }
    // ⑦ 标题行空白 → 拖动。
    if rects.title.contains(x, y) {
        return Hit::TitleBlank;
    }
    // ⑧ chrome 内其余（菜单栏/工具栏的左右两端留白）。
    if y >= 0 && y < rects.chrome_h && x >= 0 && x < rects.body.right {
        return Hit::ChromeBlank;
    }
    Hit::None
}

/// **阶段六批次 1c（FR-8.1 / 8.2 修正）**：这一点要不要让**窗口跟着鼠标走**。
///
/// # 它修的是哪个 bug
///
/// 批次 1b 把「标题行空白」判给了 `HTCAPTION`，但 `Hit::Tabs` 一律判成
/// `HTCLIENT`。而**标签区**（`rects.tabs`）在单文档时铺满整条标题行 ——
/// 于是用户看到的是「一整条标题栏，抓哪儿都拖不动」，只有左边那 8 px 边距能拖。
/// 探针实测（`--chrome=modern`，200% DPI，1024×640 客户区）：
///
/// ```text
/// y=20…58（整条标题行）：x=10 → HTCAPTION，x=100…974 → HTCLIENT
/// ```
///
/// # 判据
///
/// | `hit` | `on_tab` | 拖动窗口吗 | 为什么 |
/// |---|---|---|---|
/// | `TitleBlank` | — | **是** | 标题行的空白（标签区之右、边距里）本来就是拖动区 |
/// | `Tabs` | `false` | **是** | 标签区里**没有标签**的地方 = 空白 —— 用户眼里它就是标题栏 |
/// | `Tabs` | `true` | 否 | 真的指着标签：点击要切文档、中键要关标签 |
/// | 其它 | — | 否 | 三控件 / 溢出钮 / 菜单 / 工具栏 / 正文 |
///
/// 「标签区里的空白」与「标签区之外的空白」在用户眼里是同一块像素：
/// 都是标题栏的底色。VS Code、资源管理器、Chrome 都是这个手感。
///
/// # 为什么单文档时整条标题行都能拖
///
/// 单文档不画槽位（PLAN §2.3.1），`tabbar::hit_test` 拿到的是空布局
/// （`bar == None`）→ `on_tab` 恒 `false` → 整条标题行都是拖动区。
/// 那份「活动标题单元」画的是一个标签的样子，但它是**唯一的**一个：
/// 它没有可切换的目标，也没有关闭格（批次 1 不画），拖它不会丢任何操作。
///
/// 调用点：`app::nchittest`（把 `true` 翻成 `HTCAPTION`，`false` 翻成 `HTCLIENT`）。
/// 拆成纯函数是为了让这条判据能在 `cargo test` 里钉住 —— `WM_NCHITTEST`
/// 本身只能在真窗口上验。
pub fn drags_window(hit: Hit, on_tab: bool) -> bool {
    match hit {
        Hit::TitleBlank => true,
        Hit::Tabs => !on_tab,
        _ => false,
    }
}

/// 把 96 DPI 的逻辑像素乘上缩放系数（与 `view::scale_px` 同一个口径）。
///
/// 为什么在这里复制一份而不是用 `view::scale_px`：那个是 `pub(crate)` 的，
/// 用它会让本模块依赖 `view`（进而依赖 Win32 的类型），而本模块的整条价值
/// 就在于「零 Win32」。四行算术换一个干净的依赖方向，值得。
/// 与 `tabbar::scale_px` / `filetree::scale_px` 是同一份的三个副本 —— **刻意不合并**
/// （见 `tabbar` 里那段说明）。
fn scale_px(v96: i32, scale: f32) -> i32 {
    if v96 == 0 {
        return 0;
    }
    (v96 as f32 * scale).round() as i32
}

#[cfg(test)]
mod tests;
