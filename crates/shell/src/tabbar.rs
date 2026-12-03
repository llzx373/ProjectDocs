//! **批次 1.2（PLAN §3）**：标签栏的**纯逻辑** —— 布局、命中测试、层级判据。
//!
//! # 这一层的边界（与 `documents` 同一条纪律）
//!
//! 本模块**不认识** `HWND` / `HDC` / `Buffer` / `Document`。它的输入是几条
//! 已经算好的数字与字符串，输出是「几个矩形」与「点到了哪一个」。于是标签栏里
//! 最容易错的三件事 —— 宽度分配、边界归属、层级优先级 —— 全部可以在
//! `cargo test` 里钉住，而不需要开一个窗口去点它。
//!
//! ```text
//!   app::paint / app::ClickAt
//!         │  给出：客户区宽、缩放、N 个标题、dpi
//!         ▼
//!   ┌─────────────┐   纯函数（本模块）
//!   │ layout(...) │ → TabLayout { slots: [Rect], bar_h }
//!   │ hit_test(…) │ → Hit { Tab(i) | Gap | None }
//!   └─────────────┘
//! ```
//!
//! # 位置：正文区**顶部一行**，高 26 逻辑像素
//!
//! ## 为什么是顶部
//!
//! 1. **它盖住的正好是最不重要的那 26 px**。正文区顶部在滚动之后没有固定语义
//!    （用户看的是光标附近），而底部已经被状态栏占了 34 px —— 再加一行到状态栏
//!    上面会让「状态栏 → 正文」的相邻关系断掉，而那条关系是 R5 脏矩形算法的前提
//!    （`dirty::DirtyRegion` 只有 body / status_bar 两个区域，`invalidate` 按
//!    `h - status_h` 切一刀）。**把标签栏放进 body 内部**，`dirty` 模块一行都不用改。
//! 2. **它是「这个窗口里有什么」的回答**，与标题栏回答「当前是哪一个」在同一侧。
//!    用户的眼睛从标题栏往下扫，先看到「有 3 个文件」，再看到「第 2 个是活动的那
//!    个」。
//!
//! ## 为什么 26 px
//!
//! 与 `view::PROMPT_HEIGHT`（输入条 28 px）同一量级、略矮：标签栏是**常驻**的，
//! 输入条是临时的；常驻的东西要更省地方。26 px 在 96 DPI 下装得下 14 px 的雅黑
//! 与上下各 5 px 的留白，在 200% 下是 52 px —— 与正文行高（36 px）相比仍只占
//! 一行的 1.4 倍。
//!
//! # 与正文区顶部那条通道（`Frame::prompt`）的层级：**两者不共存**
//!
//! 这是一个**真实的冲突点**：`Ctrl+G` 输入条、关窗对话框、备份提示、搜索条
//! 全都画在正文区**最顶上的那一条**（`view::draw_frame` 的 `y = 0`）。标签栏如果
//! 也画在那里，就会和它们抢同一块像素。
//!
//! 解法不是「谁先画」，而是**把两者放在不同的 y 区间**：
//!
//! ```text
//!   y = 0 ┌──────────────────────────────────────┐
//!         │ 关窗对话框 / 备份提示 / 输入条 / 搜索条  │  ← 只有一条，用完就关
//!         │        （Frame::prompt，28 px）       │
//!         ├──────────────────────────────────────┤  ← 这 4 px 是两者之间的分隔带
//!         │ [a.txt] [b.txt*] [c.txt]              │  ← 标签栏，常驻
//!         ├──────────────────────────────────────┤
//!         │  行号 │ 正文 …                         │
//! ```
//!
//! **输入条出现时标签栏让位**（`layout` 的 `prompt` 参数为 `true` 时整条不画），
//! 而不是把它们叠成两层。理由三条：
//!
//! 1. **那条通道是全窗口最高的交互优先级**。用户按了 `Ctrl+G` 或关窗对话框弹出来时，
//!    他要回答的就是那一行 —— 把标签栏留在它下面只会让「这一行字是标签还是问题」
//!    多一次辨认。
//! 2. **省一次绘制**。让位就是「少画 N 个矩形 + N 次 `DrawTextW`」，而输入条出现
//!    的那些帧本来就不是热路径。
//! 3. **它可测**。[`promotion`] 把这个判据写成**一张表**（谁赢、为什么），
//!    `hit_test` 在 `prompt` 为 `true` 时对**任何** y 都返回
//!    [`Hit::None`](Hit::None) —— 于是「输入条开着时点到标签」这件事在类型上
//!    就不可能发生：那时根本没有标签可点。
//!
//! # 让位只影响**像素**，但键盘确实会被模式拦截吞掉
//!
//! 「让位」让的是绘制：这一帧不画标签栏、`hit_test` 对任何坐标都返回 `None`。
//! 而键盘是**另一条路**，它由 `app::key_ops` 的模式拦截决定，与标签栏是否绘制无关。
//!
//! ## 实际行为（以 `key_ops` 为准，2026-11-26 逐行核对）
//!
//! `Ctrl+Tab` / `Ctrl+Shift+Tab` / `Ctrl+W` / `Ctrl+B` 在**输入条（`Ctrl+G`）、
//! 关窗对话框、搜索条、快速打开**这四种模式下**都会被吞掉**（返回空 `Vec`）——
//! 那四段在 `key_ops` 里各自 `return`，`Ctrl` 组根本走不到。
//!
//! 这不是疏忽，是**有意的**：那四种模式各自代表「用户正在回答一个问题」
//! （跳到哪一行 / 要不要保存 / 搜索什么 / 打开哪个文件），切走标签会让那个问题的
//! 对象消失。`app.rs` 里 `Ctrl+Tab` 那一支的注释把理由写得更细。
//!
//! 所以「标签栏没画」与「标签切不过去」是**两件不同的事**，不要混成一件：
//!
//! - 「标签栏没画」**不**等于「标签不存在」—— 标签仍然在 `Documents` 里，
//!   键盘（在没有模式拦截时）照样能切过去；
//! - 但**模式开着时**，键盘也确实被吞掉了 —— 那时用户要先 `Esc` 关掉那一层。
//!
//! 早期版本这里只写了前半句（「让位只影响像素，不影响 `Ctrl+Tab` / `Ctrl+W`」），
//! 而代码从来是吞掉的。那是一条**没有断言守着的文档**，于是它安静地错了很久。
//! 现在由 `key_ops` 的 `intercepting_modes_swallow_tab_and_sidebar_keys` 钉住。

/// 标签栏的逻辑高度（96 DPI，与 `view::PROMPT_HEIGHT` 同一量级）。
///
/// 见模块文档「为什么 26 px」。
pub const TAB_BAR_HEIGHT: i32 = 26;

/// 单个标签的最小宽度（逻辑像素）。低于这个宽度，`a.txt` 都会被截成 `a…`，
/// 而「一个只显示一个字母的标签」比没有标签更糟。
pub const MIN_TAB_WIDTH: i32 = 72;

/// 单个标签的最大宽度（逻辑像素）。
///
/// 没有上限的话，一个 `very-long-name-for-a-file-that-happens-to-be-first.txt`
/// 会独占整条标签栏，把另外 4 个挤成最小宽度 —— 而用户更需要**看到有几个文件**。
pub const MAX_TAB_WIDTH: i32 = 220;

/// 标签之间的间隙（逻辑像素）。
///
/// 它同时是**命中测试的「间隙」归属**：落在间隙里的点击算什么，见 [`Hit::Gap`]。
pub const TAB_GAP: i32 = 2;

/// **阶段六批次 2（FR-8.3.5）**：右侧关闭格的宽度（逻辑像素）。
///
/// 它是**固定格**：显示与不显示都不改变标签宽度，只影响文件名右缘。
pub const TAB_CLOSE_W: i32 = 16;

/// 标签栏左边距（第一个标签距客户区左缘）。
pub const TAB_MARGIN: i32 = 6;

/// 一个逻辑矩形（客户区坐标，物理像素 —— 由调用方乘好 `scale`）。
///
/// 刻意不用 `RECT`：那是 Win32 类型，而本模块要能在**不引入 windows crate 的
/// 单测**里被断言。`view::draw_frame` 拿到它之后再转成 `RECT`（两行转换，
/// 不构成第二条坐标链）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TabRect {
    /// 左缘（含）。
    pub left: i32,
    /// 上缘（含）。
    pub top: i32,
    /// 右缘（不含）。
    pub right: i32,
    /// 下缘（不含）。
    pub bottom: i32,
}

impl TabRect {
    /// 宽度（可能为 0 —— 一个被完全挤掉的标签）。
    ///
    /// 生产路径不调它（`draw_tab_strip` 直接用 `slot.left/right`）：它是**单测**
    /// 表达「等宽」那条许诺的入口。留在这里而不是 `#[cfg(test)]`，因为
    /// `TabRect` 是一个值类型，测试之外多看一个只读方法不影响任何东西。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn width(&self) -> i32 {
        (self.right - self.left).max(0)
    }

    /// 命中的点是否落在**内部**（左闭右开、上闭下开）。
    ///
    /// 右/下开区间不是随意选的：相邻两个标签 `[0, 100)` 与 `[102, 202)` 的边界
    /// 归属必须是**唯一**的，否则 100 这个 x 会同时命中两个（或一个都不命中）。
    /// 这里有 2 px 的间隙（[`TAB_GAP`]），所以真正的边界是间隙，但**同一个判据
    /// 必须用在所有矩形上** —— 包括将来可能出现的「0 宽的标签」。
    ///
    /// 生产路径走的是 [`TabLayout::tab_at_x`]（它把同一个判据内联在自己的
    /// `position` 里），见那里的文档。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

/// 一帧的标签栏布局。
///
/// 由 [`layout`] 产出，`app::paint` 直接照着画、`app::ClickAt` 直接照着测。
/// **两者用的是同一个值** —— 这是「点到的位置与看到的位置不可能偏」的执行点
/// （与 `caret::caret_rect` 是唯一的字节→像素换算点同一条纪律）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TabLayout {
    /// 每个标签占的矩形（长度 = 标签数，顺序 = `Documents::buffers` 的顺序）。
    pub slots: Vec<TabRect>,
    /// **阶段六批次 2（FR-8.3.5）**：每个槽位右侧的关闭格（与 `slots` 一一对应）。
    ///
    /// 关闭格**总是**占这 16 px（固定格）；画不画 `×` 由活动 / hover 决定。
    /// 命中测试只在「这一格真的画着」时才把它当成关闭，见 [`hit_test_with`]。
    pub close: Vec<TabRect>,
    /// 整条标签栏的矩形（`None` = 这一帧不画标签栏）。
    ///
    /// 它比所有 `slots` 宽（从 0 到客户区右缘）：标签栏的**底色**要铺满整条，
    /// 否则右边那截空带会露出正文背景，看起来像「标签栏断了一截」。
    pub bar: Option<TabRect>,
    /// **阶段六批次 1（FR-8.3.10）**：第一个**画出来的**槽位对应第几个标签。
    ///
    /// # 为什么它必须是一个字段
    ///
    /// `--chrome=modern` 下标签会在标题行里**滚动**（活动标签必可见）。于是
    /// 「屏幕上第 0 个槽位」可能属于第 7 个标签 —— 命中测试必须知道这个偏移，
    /// 否则点第 0 个槽位会切到标签 0 而不是 7。
    ///
    /// classic 路径（`layout`）恒为 0（不滚动）。
    pub first: usize,
}

impl TabLayout {
    /// 这一帧画不画标签栏。
    ///
    /// 生产路径不调它（`refresh_tabs` 只判「有几个文档」，而 `paint` 判
    /// `bar.is_some()`）—— 它是单测里「让位」那条断言的入口
    /// （`the_tab_bar_yields_to_every_occupant_of_the_top_channel`）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_visible(&self) -> bool {
        self.bar.is_some()
    }

    /// 某个 `x` 落在第几个标签里（**不含间隙与空白**）。
    ///
    /// 与 [`hit_test`] 分开：那个还看 `y`，这个只回答「这一列属于谁」。
    /// 分开是为了让「间隙里点一下该怎么办」那个决策只写在**一处**
    /// （`hit_test`），而不是在两个条件下各写一次。
    ///
    /// 生产路径不调它（`hit_test` 用的是带 `y` 的 [`TabLayout::tab_at`]）——
    /// 它是 `the_gap_between_tabs_belongs_to_no_tab` 那条断言的入口：那条测试
    /// 只关心「这一列属于谁」，把它和 `y` 的判据混在一起会让断言读起来像
    /// 在测两件事。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn tab_at_x(&self, x: i32) -> Option<usize> {
        self.slots.iter().position(|r| x >= r.left && x < r.right)
    }

    /// `(x, y)` 落在第几个**标签**里（含 `y` 的判据）。
    ///
    /// 它是 [`TabRect::contains`] 的**唯一**生产调用点 —— 两个函数一起构成
    /// 「一个点属于哪个标签」的全部判据。
    ///
    /// # 阶段六批次 1：返回值已加上 `first` 偏移
    ///
    /// `--chrome=modern` 下标签会在标题行里滚动，于是「屏幕上第 0 个槽位」可能
    /// 属于第 7 个标签。返回的是**标签号**（不是槽位号）—— 调用方拿去
    /// `activate_document(i)` 时不需要再换算。classic 路径 `first` 恒 0，所以
    /// 这条偏移在那里是恒等变换（与批次 1.2 逐字节相同）。
    pub fn tab_at(&self, x: i32, y: i32) -> Option<usize> {
        self.slots
            .iter()
            .position(|r| r.contains(x, y))
            .map(|i| i + self.first)
    }
}

/// 一次点击命中了什么。
///
/// # 为什么「间隙」是一个**独立**的变体，而不是 `None`
///
/// 因为两者的正确处理**相反**：落在间隙里说明用户想点标签但点歪了 1 px，
/// 那时「什么都不做」是最不打扰的（用户会看到自己点在了两个标签之间，
/// 不会以为程序坏了）；而落在标签栏之外（正文区）要**穿透**给正文的点击处理。
/// 把它们合并成 `None` 会让「点间隙 ⇒ 光标跳到正文第一行」这种荒唐结果有入口。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    /// 点在第 `index` 个标签上 —— 切过去。
    Tab(usize),
    /// **阶段六批次 2**：点在第 `index` 个标签的关闭格上 —— 关这个标签。
    ///
    /// 只有活动标签或 hover 的标签才会返回它（关闭格在其它时刻不画）。
    Close(usize),
    /// 点在标签栏里、但没落在任何标签上（间隙 / 右侧空带 / 上下留白）——
    /// **吞掉**这次点击，不动光标。
    Gap,
    /// 不在标签栏里（或者这一帧标签栏没画）—— 交给正文的命中测试。
    None,
}

/// 正文区顶部那条通道的占据者（`Frame::prompt` 画的是它）。
///
/// 这张枚举只做一件事：把「谁在占那条通道」变成**可枚举的**，从而
/// [`promotion`] 可以是一张表而不是一段 `if` 链。加新的占据者时编译器会
/// 逼着你回答「它排在哪儿」。
///
/// # P6 重做：关窗确认**不再是**这里的占据者
///
/// 它当初是第一个变体（`ClosePanel`）—— 因为它那时候就画在**这条通道**上
/// （一条与 `Ctrl+G` 输入条同款的横条）。用户的原话是「不是在上面显示一个提示，
/// 而是弹出对话框」，于是它改成了一个画在正文区正中的模态对话框
/// （`crate::close::Dialog` + `Frame::dialog`）：**不再与标签栏争同一块像素**，
/// 所以它从这张表里消失了，标签栏也不必再为它让位。
///
/// 留在表里的三个都是「正文区顶部的一条字」，它们之间仍然互斥。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopChannel {
    /// 打开时的崩溃备份提示（`P6`）。
    BackupNotice,
    /// `Ctrl+G` 跳转行输入条（`R5`）。
    Prompt,
    /// 搜索 / 替换条（`P7`）。
    Search,
}

impl TopChannel {
    /// 三个占据者的**优先级表**（越靠前越优先）。
    ///
    /// 这张表就是 `app::paint` 里那串 `.or_else()` 的**权威定义**：
    /// 那边的链只负责按这个顺序取第一个 `Some`，顺序本身写在这里，
    /// 于是它可以被单测断言（`promotion_order_is_the_contract`）。
    ///
    /// 顺序的理由（每一档都比后一档"更要求用户现在回答"）：
    ///
    /// | 序 | 谁 | 为什么在这一档 |
    /// |---|---|---|
    /// | 1 | 备份提示 | 用户刚打开文件、还没动手，这是**唯一**一个「不读就再也看不到」的提示 |
    /// | 2 | 输入条 | 用户自己叫出来的、且带一个明确的 `Esc` 出口 |
    /// | 3 | 搜索条 | 同上，但它可以再叫一次（`Ctrl+F`），且内容不会丢 |
    pub const ORDER: [TopChannel; 3] = [
        TopChannel::BackupNotice,
        TopChannel::Prompt,
        TopChannel::Search,
    ];

    /// 在这一档里排第几（0 = 最高）。
    ///
    /// 生产路径不调它（`winner` 直接按 `ORDER` 遍历）—— 它是单测
    /// `promotion_order_is_the_contract` 用来断言「rank 与 ORDER 一致」的入口，
    /// 而那条断言守的是「顺序只有一处定义」这件事。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn rank(self) -> usize {
        Self::ORDER
            .iter()
            .position(|c| *c == self)
            .expect("ORDER 必须包含全部三个变体")
    }

    /// 这一帧占据那条通道的是谁（`None` = 那条通道空着）。
    ///
    /// 参数是三个 `bool`（每个占据者在这一帧是否"想显示"）：`app::paint` 手里
    /// 是三个 `Option<Vec<u16>>`，它只要各自 `.is_some()` 一下就能喂进来。
    /// 用 `bool` 而不是泛型 `Option<&T>`：本模块不该知道那三条文字的类型。
    pub fn winner(backup: bool, prompt: bool, search: bool) -> Option<Self> {
        let want = [
            (Self::BackupNotice, backup),
            (Self::Prompt, prompt),
            (Self::Search, search),
        ];
        // 按 ORDER 走一遍，取第一个想显示的 —— 顺序**只有一处**（就是 `ORDER`），
        // 于是「改了 ORDER 却忘了改 winner」在结构上不可能发生。
        Self::ORDER
            .iter()
            .copied()
            .find(|c| want.iter().any(|(w, on)| w == c && *on))
    }
}

/// 这一帧的层级判据：正文区顶部那条通道与标签栏怎么共存。
///
/// # 这张表就是本批次的「层级设计」的可执行形式
///
/// | 状况 | 通道 | 标签栏 | 为什么 |
/// |---|---|---|---|
/// | 通道空着 | 不画 | **画** | 常态：标签栏是唯一的顶部信息 |
/// | 通道被占 | 画 | **不画**（让位） | 见模块文档「两者不共存」 |
///
/// 返回 `true` 表示标签栏这一帧**要画**。
///
/// # 为什么标签栏永远是输的那一方
///
/// 三个占据者（输入条 / 搜索条 / 关窗对话框）都是**临时**的：它们出现的那一刻
/// 用户有一件明确的事要做，而这件事只需要几秒钟。标签栏是持久的、随时可以再看 ——
/// 让持久的东西给临时的东西让路，是这一整条纪律的最短表述。
///
/// 反过来的设计（标签栏压在上面、输入条往下挪）会让 `Frame::prompt` 的
/// `y = 0` 这个前提失效，而那个前提被 `draw_frame`、`invalidate` 的
/// `body` 区域、以及「输入条盖住第一行」的用户预期同时依赖着。
pub fn tabbar_visible(top_channel: Option<TopChannel>) -> bool {
    top_channel.is_none()
}

/// **阶段六批次 1（FR-8.3 / 8.3.10）**：在**标题行里的那块区域**排标签槽位。
///
/// # 与 [`layout`] 的关系：同一个算法的两个入口
///
/// `layout(client_width, …, top_channel)` 是批次 1.2 那条「标签栏在正文区顶部、
/// 要给顶部通道让位」的入口 —— `--chrome=classic` 仍然用它。
/// 本函数是 `--chrome=modern` 的入口：区域由 `chrome::ChromeRects::tabs` 给定，
/// **不让位**（标签在标题行，与正文顶部通道不在同一块像素上）。
///
/// # 三处与 `layout` 的实质差异
///
/// | 项 | `layout`（classic） | 本函数（modern） |
/// |---|---|---|
/// | 坐标 | 从 0 起（相对客户区） | 从 `region.left` 起（相对客户区，**已是绝对坐标**） |
/// | 让位 | `top_channel` 被占 → 空布局 | **永不让位** |
/// | 溢出 | 挤不下就不画（`break`） | 同样不画，但调用方会看到 `slots.len() < n` 从而给 `▾` 留位置 |
///
/// # 活动标签必在可见窗口内（FR-8.3.10）
///
/// 这是本函数与 `layout` 唯一**行为上**的加强：`layout` 从第一个标签开始排，
/// 排不下就停 —— 于是第 20 个标签被 `Ctrl+Tab` 选中时它**根本不存在**（用户看不到
/// 自己切到了哪）。
///
/// 本函数的做法是**滚动窗口**：先按等宽算出能放几个（`visible`），
/// 再让 `first` 保证 `active ∈ [first, first + visible)`。
///
/// 返回布局本身；`first` 与「总共几个」由调用方从 `slots` 与 `titles.len()` 推。
/// 为了让命中测试能正确处理「第 2 个槽位其实是第 7 个标签」，
/// `TabLayout` 需要一个新的 `first` 字段 —— 见它的文档。
///
/// # 两个入口
///
/// | 函数 | 什么时候用 |
/// |---|---|
/// | [`layout_in_active`] | **生产路径**（`app::paint` 总把活动标签传进去） |
/// | [`layout_in`] | 单测 / 「不滚动」形态（从第一个标签开始排） |
pub fn layout_in_active(
    region: &crate::chrome::Rect,
    titles: &[String],
    scale: f32,
    active: Option<usize>,
) -> TabLayout {
    layout_in_active_with_single(region, titles, scale, active, false)
}

/// **P4**：`allow_single = true` 时也允许单文档排出一个槽位（设置
/// `tabs.show_single`）。其余规则与 [`layout_in_active`] 逐字相同。
pub fn layout_in_active_with_single(
    region: &crate::chrome::Rect,
    titles: &[String],
    scale: f32,
    active: Option<usize>,
    allow_single: bool,
) -> TabLayout {
    if titles.is_empty() || region.is_empty() {
        return TabLayout::default();
    }
    // FR-8.3.1 / 8.3a.1：单文档**不分配槽位**，标题行由 `draw_single_title_unit`
    // 画成「活动标题单元」。生产路径也按 `titles.len() >= 2` 分支，这里再守一次
    // 是为了让 `layout_in` 自己的契约与需求一致（单测直接调它）。
    if titles.len() == 1 && !allow_single {
        return TabLayout::default();
    }
    let gap = scale_px(TAB_GAP, scale).max(0);
    let n = titles.len();
    let total_w = region.width();
    // 每个标签的宽度：等宽，夹在 [MIN, MAX]。
    let min_w = scale_px(MIN_TAB_WIDTH, scale).max(1);
    let max_w = scale_px(MAX_TAB_WIDTH, scale).max(min_w);
    // 「能放几个」按最小宽度算（保守）—— 于是不会出现「半个标签」。
    // **P4**：同时可见的槽位上限（设置 `tabs.max_visible`；20 = 不额外限制）。
    // 宽度按**可见个数**摊，而不是按标签总数：上限 3 时三个槽位应当摊满整条，
    // 而不是只占前三个「窄槽」、右边留一大块空。
    let n_eff = n.min(max_visible());
    let each = {
        let want = (total_w - gap * (n_eff as i32 - 1).max(0)) / n_eff as i32;
        want.clamp(min_w, max_w)
    };
    // 实际能放几个。
    let visible = {
        let mut k = 0i32;
        let mut used = 0i32;
        while (k as usize) < n_eff {
            let need = if k == 0 { each } else { each + gap };
            if used + need > total_w {
                break;
            }
            used += need;
            k += 1;
        }
        k.max(0) as usize
    };
    if visible == 0 {
        return TabLayout::default();
    }
    // 滚动窗口：让活动标签落在 [first, first + visible)。
    let first = match active {
        Some(a) if a >= visible => (a + 1 - visible).min(n - visible),
        _ => 0,
    };
    let mut slots = Vec::with_capacity(visible);
    let mut x = region.left;
    for _ in 0..visible {
        slots.push(TabRect {
            left: x,
            top: region.top,
            right: x + each,
            bottom: region.bottom,
        });
        x += each + gap;
    }
    let close_w = scale_px(TAB_CLOSE_W, scale).max(1);
    let close = slots
        .iter()
        .map(|s| TabRect {
            left: (s.right - close_w).max(s.left),
            top: s.top,
            right: s.right,
            bottom: s.bottom,
        })
        .collect();
    TabLayout {
        slots,
        close,
        // **标签区整块当底带**：`draw_tab_strip` 靠 `bar` 定位「文字那一行」的
        // 上下缘，且 `bar` 为 `None` 时它会**直接 return**（不画任何东西）。
        // 标题行里的这块区域正是「底色铺满、文字垂直居中」那个矩形 ——
        // 与 classic 那条路径的 `bar` 是同一个角色，只是坐标由 `chrome` 给。
        bar: Some(TabRect {
            left: region.left,
            top: region.top,
            right: region.right,
            bottom: region.bottom,
        }),
        first,
    }
}

/// [`layout_in_active`] 的便捷入口：不滚动（从第一个标签开始排）。
///
/// `dead_code` 的理由：生产路径全部走 `layout_in_active`（`app::paint` 总要把
/// 活动标签传进去，否则 `Ctrl+Tab` 切到被挤掉的标签时用户看不到它）。
/// 本函数是它的「无活动标签」形态，只被单测用来验证「不滚动时 `first == 0`」。
#[allow(dead_code)]
pub fn layout_in(region: &crate::chrome::Rect, titles: &[String], scale: f32) -> TabLayout {
    layout_in_active(region, titles, scale, None)
}

/// **阶段六批次 2（FR-8.3a.3）**：单文档「活动标题单元」的关闭格。
///
/// 单元宽度取「如果有两个标签，第一个槽位会有多宽」—— 于是 `1 → 2` 时
/// 关闭格**不动**（8.3a.7 的同一类许诺），不会从靠左跳到右边。
pub fn single_close_rect(region: &crate::chrome::Rect, scale: f32) -> TabRect {
    if region.is_empty() {
        return TabRect::default();
    }
    let gap = scale_px(TAB_GAP, scale).max(0);
    let min_w = scale_px(MIN_TAB_WIDTH, scale).max(1);
    let max_w = scale_px(MAX_TAB_WIDTH, scale).max(min_w);
    let unit_w = ((region.width() - gap) / 2)
        .clamp(min_w, max_w)
        .min(region.width());
    let close_w = scale_px(TAB_CLOSE_W, scale).max(1);
    TabRect {
        left: (region.left + unit_w - close_w).max(region.left),
        top: region.top,
        right: (region.left + unit_w).min(region.right),
        bottom: region.bottom,
    }
}

/// 算一帧的标签栏布局（**classic** 路径：标签在正文区顶部）。
///
/// # 输入
///
/// - `titles`：每个文档的标签标题（顺序 = `Documents::buffers` 的顺序）。
/// - `client_width`：客户区宽度（物理像素）。
/// - `scale`：DPI 缩放（96 DPI = 1.0）。
/// - `top_channel`：这一帧占着正文区顶部那条通道的是谁（`None` = 空着）。
///
/// # 返回
///
/// 不画时 `bar` 与 `slots` 都是空 —— 调用方因此**不需要**再看一次
/// [`tabbar_visible`]（它已经在这里被消费掉了）。这一点很重要：判据只在一处，
/// 绘制与命中测试就不可能对同一帧给出两个答案。
///
/// # 宽度分配（这是本函数唯一的"算法"）
///
/// ```text
/// 可用宽 = 客户区宽 - 左边距 - 右边距(同样是 TAB_MARGIN)
/// 每格 = 可用宽 / N        （N ≥ 1）
/// 每格 = clamp(每格, MIN_TAB_WIDTH, MAX_TAB_WIDTH)
/// 超出部分：**不压缩**，直接不画（标签数太多时右边被截掉）
/// ```
///
/// 三条取舍，都值得单独说：
///
/// 1. **等宽而不是按标题长度自适应**。自适应宽度（像浏览器那样）需要一次
///    `GetTextExtentPoint32W` 拿每个标题的像素宽 —— 那是 N 次 GDI 调用，而
///    本函数是**每帧**都要跑的（`WM_PAINT` 与每次点击）。等宽只需要一次除法，
///    而且它有一个更好的性质：**标签的位置不随标题变化而移动**（用户按
///    `Ctrl+W` 关掉一个之后，剩下的标签会重排，但在两次重排之间它们是不动的）。
///    代价是长文件名被 `DT_END_ELLIPSIS` 截断 —— 而完整路径本来就在标题栏里。
/// 2. **不压缩到 `MIN_TAB_WIDTH` 以下**。宁可让第 9 个标签画不出来，也不要
///    让 9 个标签各显示 2 个字母 —— 后者对用户毫无用处，还会让点击变得不可能准。
/// 3. **上限 `MAX_TAB_WIDTH`**（见该常量的文档）：1～2 个标签时不要把整条铺满。
///
/// 不画标签栏（`top_channel` 被占 / 没有标题）时返回空布局：`slots` 空 ⇒
/// [`hit_test`] 一定给 `None` ⇒ 点击穿透给正文。三条推论都由这一行的返回保证。
pub fn layout(
    titles: &[String],
    client_width: i32,
    scale: f32,
    top_channel: Option<TopChannel>,
) -> TabLayout {
    layout_with_pins(titles, client_width, scale, top_channel, &[])
}

/// **切片 F1（ROADMAP §4.6）**：带**置顶**的 classic 布局。
///
/// # 与 [`layout`] 的关系：同一个算法的两个入口
///
/// `pins` 为空（或全 `false`）时与 [`layout`] **逐字节相同** —— 单视图、
/// 没有置顶标签的那条路径一个分支都不多走（既有那批标签栏断言继续测它）。
///
/// # 置顶标签「宽度压缩」
///
/// | 标签 | 宽度 |
/// |---|---|
/// | 未置顶 | `each`（`layout` 里那条等宽公式的结果，夹在 `[MIN, MAX]`） |
/// | 置顶 | `min(each, tabmanage::PIN_TAB_WIDTH)` |
///
/// 压缩**只减不增**：置顶标签永远不会比同一条标签栏里的普通标签更宽，于是
/// 「pin 之后总占用 ≤ pin 之前」恒成立。置顶标签仍然带关闭格（`close` 表照旧
/// 一一对应）—— 关闭一个置顶标签与关闭普通标签是**同一件事**（见 USER-MANUAL）。
///
/// # 为什么压缩不改等宽公式本身
///
/// 等宽那条公式（`usable / n`）是标签栏「位置不随标题变化而移动」的全部来源。
/// 置顶是用户显式的排序动作，只有它有权改变一个槽位的宽度 —— 于是压缩发生在
/// **算出 `each` 之后**的一步 `min`，而不是重写分配算法。代价是右边可能多出
/// 一小截空带（压缩省下的宽度不回收给别的标签）：那一截露的是标签栏底色，
/// 比「每次 pin 之后所有标签都跳一次位置」更容易理解。
pub fn layout_with_pins(
    titles: &[String],
    client_width: i32,
    scale: f32,
    top_channel: Option<TopChannel>,
    pins: &[bool],
) -> TabLayout {
    if titles.is_empty() || !tabbar_visible(top_channel) || client_width <= 0 {
        return TabLayout::default();
    }
    let bar_h = scale_px(TAB_BAR_HEIGHT, scale);
    let margin = scale_px(TAB_MARGIN, scale);
    let gap = scale_px(TAB_GAP, scale);
    let n = titles.len() as i32;
    // 可用宽要扣掉两端的边距与 (N-1) 个间隙。
    let usable = client_width - margin * 2 - gap * (n - 1).max(0);
    if usable <= 0 {
        // 窗口窄到放不下任何东西：仍然返回一条空底带（不给 `slots`），
        // 于是「标签栏在，但没有可点的标签」—— 比整条消失更诚实。
        return TabLayout {
            slots: Vec::new(),
            close: Vec::new(),
            bar: Some(TabRect {
                left: 0,
                top: 0,
                right: client_width,
                bottom: bar_h,
            }),
            // classic 路径不滚动。
            first: 0,
        };
    }
    let min_w = scale_px(MIN_TAB_WIDTH, scale).max(1);
    let max_w = scale_px(MAX_TAB_WIDTH, scale).max(min_w);
    let each = (usable / n).clamp(min_w, max_w);

    let mut slots = Vec::with_capacity(titles.len());
    let mut x = margin;
    for i in 0..titles.len() {
        let pinned = pins.get(i).copied().unwrap_or(false);
        let width = crate::tabmanage::slot_width(each, pinned);
        // 剩下的宽度放不下一个完整标签就停 —— 宁可少画，也不画半个。
        if x + width > client_width - margin {
            break;
        }
        slots.push(TabRect {
            left: x,
            top: 0,
            right: x + width,
            bottom: bar_h,
        });
        x += width + gap;
    }
    TabLayout {
        slots,
        // classic 路径不画关闭格（本批次只改 modern 标题行）。
        close: Vec::new(),
        bar: Some(TabRect {
            left: 0,
            top: 0,
            right: client_width,
            bottom: bar_h,
        }),
        // classic 路径不滚动。
        first: 0,
    }
}

/// 命中测试：客户区坐标 `(x, y)` 落在标签栏的哪里。
///
/// # 它是纯函数，而且只认 [`TabLayout`]
///
/// 这就是「命中测试不要塞进 `WM_LBUTTONDOWN`」那条纪律的落点：窗口过程只知道
/// 坐标，`app::ClickAt` 用**绘制同一个** `TabLayout` 调这个函数。于是
/// 「看到的位置」与「点到的位置」共用一个布局值，第二种坐标换算是不可表达的。
///
/// # 三种结果与各自的处理
///
/// | 结果 | 处理 | 为什么 |
/// |---|---|---|
/// | [`Hit::Tab(i)`](Hit::Tab) | `Ctrl+Tab` 那条切换路径（`activate_document`） | 键盘与鼠标走同一条路，状态重建不会只对一种输入有效 |
/// | [`Hit::Gap`](Hit::Gap) | **吞掉**，不动光标 | 用户想点标签但点歪了 1 px；跳光标是「程序坏了」的观感 |
/// | [`Hit::None`](Hit::None) | 交给正文的 `apply_click` | 标签栏之外就是正文，点击语义不变 |
///
/// 落在 `y < 0`（窗口上缘之外）或 `y >= bar.bottom` 一律是 `None`：
/// 标签栏只占顶部那一条，它**不向下延伸**。
pub fn hit_test(layout: &TabLayout, x: i32, y: i32) -> Hit {
    hit_test_with(layout, x, y, None, None)
}

/// **阶段六批次 2**：带「关闭格是否画着」的命中。
///
/// `active` / `hover` 是标签下标；关闭格只在 `i == active || i == hover` 时可见
/// （FR-8.3.5）。可见性与绘制共用这一条判据 —— 用户不会点到看不见的关闭格。
pub fn hit_test_with(
    layout: &TabLayout,
    x: i32,
    y: i32,
    active: Option<usize>,
    hover: Option<usize>,
) -> Hit {
    hit_test_with_mode(layout, x, y, active, hover, CloseButtons::Active)
}

/// **P4**：可选的「关闭格何时出现」三种模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CloseButtons {
    /// 每个标签都显示（等宽排布下会挤占文件名宽度）。
    Always,
    /// 活动标签 + 鼠标悬停的标签（缺省，今天的形状）。
    #[default]
    Active,
    /// 只有鼠标悬停的那个标签（最省空间，但活动标签也不显示）。
    Hover,
}

/// `tabs.close_button` 的可选值（设置值名；顺序 = 设置页 `←→` 的顺序）。
pub const CLOSE_MODES: &[&str] = &["active", "always", "hover"];

/// **P4**：设置项 `tabs.show_single` 的当前值（启动装一次；改设置立即生效）。
///
/// `true` 时单文档也画成「一个标签槽位」，而不是「活动标题单元」—— 两者视觉相近，
/// 但槽位有悬停 / 关闭格的标签语义（与多文档一致）。
static SHOW_SINGLE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 单文档是否也显示标签槽位。
pub fn show_single() -> bool {
    SHOW_SINGLE.load(std::sync::atomic::Ordering::Relaxed)
}

/// **P4**：设置项 `tabs.max_visible` 的当前值（启动装一次；改设置立即生效）。
///
/// 取值 1–20；**20 = 不额外限制**（只受窗口宽度的物理限制）。
static MAX_VISIBLE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(20);

/// 同时可见的槽位上限（1–20）。
pub fn max_visible() -> usize {
    MAX_VISIBLE
        .load(std::sync::atomic::Ordering::Relaxed)
        .clamp(1, 20)
}

/// 装同时可见的槽位上限。
pub fn set_max_visible(n: usize) {
    MAX_VISIBLE.store(n.clamp(1, 20), std::sync::atomic::Ordering::Relaxed);
}

/// 装「单文档也显示标签槽位」开关。
pub fn set_show_single(on: bool) {
    SHOW_SINGLE.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// **P4**：这一帧要不要按「标签槽位」画（而不是单文档的标题单元）。
///
/// 多文档永远是标签栏；单文档看设置。
pub fn shows_tab_strip(count: usize) -> bool {
    count >= 2 || (count == 1 && show_single())
}

/// 设置值名 → 模式（未知 → `Active`）。
pub fn close_buttons_from_name(name: &str) -> CloseButtons {
    match name {
        "always" => CloseButtons::Always,
        "hover" => CloseButtons::Hover,
        _ => CloseButtons::Active,
    }
}

/// 设置值名（测试与页面显示用）。
#[cfg(test)]
pub fn close_buttons_name(mode: CloseButtons) -> &'static str {
    match mode {
        CloseButtons::Always => "always",
        CloseButtons::Active => "active",
        CloseButtons::Hover => "hover",
    }
}

/// 运行时模式（启动装一次；设置页改完立即生效）。
///
/// # 为什么是进程级而不是 `Frame` 字段
///
/// 绘制（`view::draw_tab_strip`）与命中（`app` 的鼠标路径）必须读**同一个**数，
/// 而它们中间隔着一条「画帧」的通道；把模式放进 `Frame` 会让「这一帧用的是哪套」
/// 与「这次点击用的是哪套」变成两个时间点（用户的鼠标不会等下一帧）。
static CLOSE_BUTTONS: std::sync::Mutex<CloseButtons> =
    std::sync::Mutex::new(CloseButtons::Active);

/// 装当前的关闭格模式。
pub fn set_close_buttons(mode: CloseButtons) {
    *CLOSE_BUTTONS.lock().unwrap_or_else(|e| e.into_inner()) = mode;
}

/// 当前的关闭格模式。
pub fn close_buttons() -> CloseButtons {
    *CLOSE_BUTTONS.lock().unwrap_or_else(|e| e.into_inner())
}

/// 第 `i` 个标签的关闭格是否可见（绘制与命中**共用**这一条）。
pub fn close_visible(
    mode: CloseButtons,
    i: usize,
    active: Option<usize>,
    hover: Option<usize>,
) -> bool {
    match mode {
        CloseButtons::Always => true,
        CloseButtons::Active => Some(i) == active || Some(i) == hover,
        CloseButtons::Hover => Some(i) == hover,
    }
}

/// **P4**：按指定模式做命中（`hit_test_with` 是「缺省模式」的简写）。
pub fn hit_test_with_mode(
    layout: &TabLayout,
    x: i32,
    y: i32,
    active: Option<usize>,
    hover: Option<usize>,
    mode: CloseButtons,
) -> Hit {
    let Some(bar) = layout.bar else {
        return Hit::None;
    };
    if y < bar.top || y >= bar.bottom {
        return Hit::None;
    }
    // 先问关闭格：它压在标签右缘，属于「标签内部」的一个更小的热区。
    if let Some(i) = layout
        .close
        .iter()
        .enumerate()
        .find(|(i, r)| close_visible(mode, *i, active, hover) && r.contains(x, y))
        .map(|(i, _)| i)
    {
        return Hit::Close(i);
    }
    match layout.tab_at(x, y) {
        Some(i) => Hit::Tab(i),
        // 在条里、但不在任何标签上：间隙 / 右侧空带 / 两端边距。
        None => Hit::Gap,
    }
}

/// 把逻辑像素乘上缩放系数（与 `view::scale_px` 同一个口径）。
///
/// 为什么在这里复制一份而不是用 `view::scale_px`：那个是 `pub(crate)` 的，
/// 用它会让本模块依赖 `view`（进而依赖 Win32 的类型），而本模块的整条价值
/// 就在于「零 Win32」。四行算术换一个干净的依赖方向，值得。
fn scale_px(v96: i32, scale: f32) -> i32 {
    if v96 == 0 {
        return 0;
    }
    (v96 as f32 * scale).round() as i32
}

/// **阶段六批次 5（FR-8.12）**：拖动标签的纯状态机。
///
/// 它只记「从哪个标签开始、是否已经过阈值、松手时插到第几个位置」，
/// 不碰 `Documents`、不画像素。`Esc` / 拖出标题行由 [`Drag::update`] 的
/// `Cancel` 或调用方显式清除。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Drag {
    /// 被拖的标签（按下那一刻的下标）。
    pub from: usize,
    /// 按下点（客户区 x）。
    pub start_x: i32,
    /// 按下点（客户区 y）。
    pub start_y: i32,
    /// 是否已超过 4 逻辑像素阈值。
    pub active: bool,
    /// 松手时的**插入位置**（`0..=titles.len()`；不是最终下标）。
    pub insert: usize,
}

/// [`Drag::update`] 的结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragUpdate {
    /// 还没过阈值 / 已过阈值但位置没变。
    Stay,
    /// 进入或更新了拖动。
    Active,
    /// 指针离开了标题行 —— 取消。
    Cancel,
}

impl Drag {
    /// 按下时开始（还没进入拖动）。
    pub fn begin(from: usize, x: i32, y: i32) -> Self {
        Self {
            from,
            start_x: x,
            start_y: y,
            active: false,
            insert: from,
        }
    }

    /// 鼠标移动。`layout.bar` 是当前标题行的标签区；`scale` 用于把 4 逻辑像素
    /// 换成物理像素。
    pub fn update(&mut self, layout: &TabLayout, x: i32, y: i32, scale: f32) -> DragUpdate {
        let Some(bar) = layout.bar else {
            return DragUpdate::Cancel;
        };
        if y < bar.top || y >= bar.bottom {
            return DragUpdate::Cancel;
        }
        if !self.active {
            let threshold = (4.0 * scale).round().max(1.0) as i32;
            if (x - self.start_x).abs() < threshold && (y - self.start_y).abs() < threshold {
                return DragUpdate::Stay;
            }
            self.active = true;
        }
        self.insert = insertion_at(layout, x);
        DragUpdate::Active
    }

    /// 2 px 指示线应该画在哪（`None` = 还没进入拖动）。
    pub fn indicator_x(&self, layout: &TabLayout) -> Option<i32> {
        if !self.active {
            return None;
        }
        let last = layout.first + layout.slots.len();
        if self.insert < last {
            layout
                .slots
                .get(self.insert.saturating_sub(layout.first))
                .map(|s| s.left)
        } else {
            layout.slots.last().map(|s| s.right)
        }
    }
}

/// 插入位置：按「槽位中心」判定，返回**绝对标签下标**（含 `first` 偏移）。
fn insertion_at(layout: &TabLayout, x: i32) -> usize {
    for (i, slot) in layout.slots.iter().enumerate() {
        if x < (slot.left + slot.right) / 2 {
            return layout.first + i;
        }
    }
    layout.first + layout.slots.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 造 `n` 个标题（`a.txt` / `b.txt` …）。
    fn titles(n: usize) -> Vec<String> {
        (0..n)
            .map(|i| format!("{}.txt", (b'a' + i as u8) as char))
            .collect()
    }

    // ══════════════════════════════════════════════════════════════════
    // 布局：宽度分配
    // ══════════════════════════════════════════════════════════════════

    // ══════════════════════════════════════════════════════════════════
    // 切片 F1：置顶标签的宽度压缩
    // ══════════════════════════════════════════════════════════════════

    #[test]
    fn layout_with_pins_matches_layout_when_nothing_is_pinned() {
        // **验收原文**：「单视图时既有行为逐字节等价」。没有置顶标签时
        // `layout_with_pins` 必须与 `layout` 给出**完全相同**的布局。
        let titles = titles(4);
        let plain = layout(&titles, 640, 1.0, None);
        for pins in [vec![false; 4], Vec::new()] {
            let with_pins = layout_with_pins(&titles, 640, 1.0, None, &pins);
            assert_eq!(with_pins, plain, "没有置顶标签时布局必须逐字段相同");
        }
        // 置顶压缩只影响那一个槽位，其余槽位的**左缘**保持不动（不整体重排）。
        let pinned = layout_with_pins(&titles, 640, 1.0, None, &[true, false, false, false]);
        assert_eq!(
            pinned.slots[1].left,
            pinned.slots[0].right + crate::tabbar::TAB_GAP,
            "第二个槽位紧接在压缩后的置顶槽位之后"
        );
        assert!(pinned.slots[0].width() < plain.slots[0].width());
        // 压缩之后每个槽位仍然互不重叠、顺序不变。
        let mut x = i32::MIN;
        for slot in &pinned.slots {
            assert!(slot.left > x, "槽位必须从左到右严格递增");
            assert!(slot.right > slot.left);
            x = slot.right;
        }
    }

    #[test]
    fn drag_needs_four_logical_pixels_before_it_reorders() {        let region = crate::chrome::Rect {
            left: 8,
            top: 0,
            right: 808,
            bottom: 30,
        };
        let l = layout_in_active(&region, &titles(3), 1.0, Some(0));
        let mut d = Drag::begin(0, l.slots[0].left + 10, 15);
        assert_eq!(d.update(&l, l.slots[0].left + 13, 15, 1.0), DragUpdate::Stay);
        assert!(!d.active, "3 px 还是点击");
        assert_eq!(d.update(&l, l.slots[1].left + 5, 15, 1.0), DragUpdate::Active);
        assert!(d.active);
        assert_eq!(d.insert, 1, "指针在第二个槽的左半边 → 插到 1");
        assert_eq!(
            d.update(&l, l.slots[2].right + 10, 15, 1.0),
            DragUpdate::Active
        );
        assert_eq!(d.insert, 3, "最右槽的右边 → 插到末尾");
    }

    #[test]
    fn drag_cancels_outside_the_title_row_and_has_no_indicator_before_the_threshold() {
        let region = crate::chrome::Rect {
            left: 8,
            top: 0,
            right: 808,
            bottom: 30,
        };
        let l = layout_in_active(&region, &titles(3), 1.0, Some(0));
        let mut d = Drag::begin(1, 200, 15);
        assert_eq!(d.indicator_x(&l), None);
        assert_eq!(d.update(&l, 201, 31, 1.0), DragUpdate::Cancel);
        assert_eq!(d.update(&l, 201, 15, 1.0), DragUpdate::Stay);
    }

    #[test]
    fn drag_indicator_points_at_the_insertion_slot_left_edge() {
        let region = crate::chrome::Rect {
            left: 8,
            top: 0,
            right: 808,
            bottom: 30,
        };
        let l = layout_in_active(&region, &titles(3), 1.0, Some(0));
        let mut d = Drag::begin(0, 20, 15);
        d.update(&l, 700, 15, 1.0);
        assert_eq!(d.indicator_x(&l), Some(l.slots.last().unwrap().right));
    }

    #[test]
    fn modern_layout_has_no_slot_for_a_single_document_but_has_a_close_cell() {
        let region = crate::chrome::Rect {
            left: 8,
            top: 0,
            right: 408,
            bottom: 30,
        };
        let l = layout_in_active(&region, &titles(1), 1.0, Some(0));
        assert!(l.slots.is_empty(), "单文档不分配槽位（FR-8.3.1）");
        assert!(l.bar.is_none());
        let single = single_close_rect(&region, 1.0);
        // 单文档的关闭格与「两个标签时第一个槽位」的关闭格同 x（FR-8.3a.3）。
        let two = layout_in_active(&region, &titles(2), 1.0, Some(0));
        assert_eq!(single.left, two.close[0].left);
        assert_eq!(single.right, two.close[0].right);
    }

    #[test]
    fn the_visible_slot_cap_scrolls_to_the_active_tab() {
        struct Guard(usize);
        impl Drop for Guard {
            fn drop(&mut self) {
                super::set_max_visible(self.0);
            }
        }
        let _g = Guard(super::max_visible());
        let region = crate::chrome::Rect {
            left: 0,
            top: 0,
            right: 1200,
            bottom: 30,
        };
        let titles: Vec<String> = (0..6).map(|i| format!("t{i}")).collect();
        // 缺省（20）时 1200 px 足够放下全部 6 个。
        assert_eq!(
            super::layout_in_active(&region, &titles, 1.0, Some(0))
                .slots
                .len(),
            6
        );
        super::set_max_visible(3);
        let l = super::layout_in_active(&region, &titles, 1.0, Some(5));
        assert_eq!(l.slots.len(), 3, "上限 3 时只画 3 个槽位");
        assert_eq!(l.first, 3, "活动标签是第 6 个 → 窗口滚到 [3,6)");
        assert_eq!(l.close.len(), 3, "关闭格与槽位一一对应");
        let l0 = super::layout_in_active(&region, &titles, 1.0, Some(0));
        assert_eq!((l0.slots.len(), l0.first), (3, 0), "活动标签在前 → 不滚动");
        // 上限按 1–20 夹。
        super::set_max_visible(0);
        assert_eq!(super::max_visible(), 1);
        super::set_max_visible(99);
        assert_eq!(super::max_visible(), 20);
    }

    #[test]
    fn a_single_document_shows_a_strip_only_when_asked() {
        assert!(super::shows_tab_strip(2), "多文档永远是标签栏");
        assert!(!super::shows_tab_strip(1), "缺省：单文档用活动标题单元");
        assert!(!super::shows_tab_strip(0));
        struct Guard(bool);
        impl Drop for Guard {
            fn drop(&mut self) {
                super::set_show_single(self.0);
            }
        }
        let _g = Guard(super::show_single());
        super::set_show_single(true);
        assert!(super::shows_tab_strip(1), "打开设置后单文档也走标签槽位");
    }

    #[test]
    fn close_visibility_follows_the_mode() {
        use super::CloseButtons::*;
        // (mode, i, active, hover) -> 可见？
        let cases = [
            (Always, 1, Some(0), None, true),
            (Always, 0, Some(0), None, true),
            (Active, 1, Some(0), None, false),
            (Active, 0, Some(0), None, true),
            (Active, 1, Some(0), Some(1), true),
            (Hover, 0, Some(0), None, false),
            (Hover, 1, Some(0), Some(1), true),
            (Hover, 1, Some(0), None, false),
        ];
        for (mode, i, active, hover, want) in cases {
            assert_eq!(
                super::close_visible(mode, i, active, hover),
                want,
                "mode={mode:?} i={i} active={active:?} hover={hover:?}"
            );
        }
        for mode in [Always, Active, Hover] {
            assert_eq!(super::close_buttons_from_name(super::close_buttons_name(mode)), mode);
        }
        assert_eq!(super::CLOSE_MODES, &["active", "always", "hover"]);
    }

    #[test]
    fn hit_testing_follows_the_close_mode() {
        let region = crate::chrome::Rect {
            left: 0,
            top: 0,
            right: 400,
            bottom: 30,
        };
        let l = super::layout_in_active(&region, &["a".into(), "b".into()], 1.0, Some(0));
        let c = l.close[1];
        // 非活动标签的关闭格：缺省（Active）不吞，Always 才可点。
        assert_eq!(
            hit_test_with(&l, c.left + 1, c.top + 1, Some(0), None),
            Hit::Tab(1),
            "Active 模式下非活动标签的关闭格不可点"
        );
        assert_eq!(
            super::hit_test_with_mode(&l, c.left + 1, c.top + 1, Some(0), None, super::CloseButtons::Always),
            Hit::Close(1),
            "Always 模式下每一格都可点"
        );
        // Hover 模式：活动标签的关闭格反而不可点（除非正悬停）。
        let act = l.close[0];
        assert_eq!(
            super::hit_test_with_mode(&l, act.left + 1, act.top + 1, Some(0), None, super::CloseButtons::Hover),
            Hit::Tab(0),
            "Hover 模式下活动标签不显示关闭格"
        );
    }
    #[test]
    fn close_cells_are_only_hit_for_active_or_hovered_tabs() {
        let region = crate::chrome::Rect {
            left: 8,
            top: 0,
            right: 608,
            bottom: 30,
        };
        let l = layout_in_active(&region, &titles(3), 1.0, Some(0));
        let c = l.close[1];
        assert_eq!(
            hit_test_with(&l, c.left + 1, c.top + 1, Some(0), None),
            Hit::Tab(1),
            "非活动、非 hover 的关闭格不画，点击属于标签"
        );
        assert_eq!(
            hit_test_with(&l, c.left + 1, c.top + 1, Some(0), Some(1)),
            Hit::Close(1),
            "hover 后关闭格可点"
        );
        assert_eq!(
            hit_test_with(&l, c.left + 1, c.top + 1, Some(1), None),
            Hit::Close(1),
            "活动标签的关闭格始终可点"
        );
    }

    #[test]
    fn every_close_cell_is_right_aligned_inside_its_slot() {
        let region = crate::chrome::Rect {
            left: 8,
            top: 0,
            right: 1008,
            bottom: 30,
        };
        let l = layout_in_active(&region, &titles(4), 2.0, Some(2));
        for (slot, close) in l.slots.iter().zip(&l.close) {
            assert_eq!(close.right, slot.right);
            assert_eq!(close.left, slot.right - TAB_CLOSE_W * 2);
            assert!(close.left >= slot.left);
        }
    }

    #[test]
    fn the_active_tab_is_always_inside_the_scrolled_window() {
        for width in [400, 640, 900] {
            for active in [0, 7, 19] {
                let region = crate::chrome::Rect {
                    left: 8,
                    top: 0,
                    right: width,
                    bottom: 30,
                };
                let l = layout_in_active(&region, &titles(20), 1.0, Some(active));
                assert!(
                    active >= l.first && active < l.first + l.slots.len(),
                    "宽度 {width}、活动 {active}：first={} slots={}",
                    l.first,
                    l.slots.len()
                );
            }
        }
    }

    #[test]
    fn three_tabs_get_equal_width_and_never_overlap() {
        let l = layout(&titles(3), 800, 1.0, None);
        assert_eq!(l.slots.len(), 3);
        assert!(l.is_visible());
        // 等宽：三个标签的宽度必须逐像素相同（等宽的许诺是可断言的那一条）。
        let w0 = l.slots[0].width();
        for (i, s) in l.slots.iter().enumerate() {
            assert_eq!(s.width(), w0, "第 {i} 个标签宽度不等");
            assert_eq!(s.top, 0, "标签栏从客户区顶边开始");
            assert_eq!(s.bottom, TAB_BAR_HEIGHT, "高度就是 26 逻辑像素");
        }
        // 严格递增且互不重叠（左缘必须大于前一个的右缘 —— 中间隔着 gap）。
        for pair in l.slots.windows(2) {
            assert!(
                pair[1].left > pair[0].right,
                "相邻标签之间必须有间隙：{} vs {}",
                pair[0].right,
                pair[1].left
            );
            assert_eq!(pair[1].left - pair[0].right, TAB_GAP);
        }
        // 底带铺满客户区宽度（否则右边会露一条正文底）。
        assert_eq!(l.bar.unwrap().right, 800);
    }

    #[test]
    fn a_single_tab_is_clamped_to_the_maximum_width() {
        // 只有一个标签时不要把整条铺满：`MAX_TAB_WIDTH` 就是那个上限。
        let l = layout(&titles(1), 1920, 1.0, None);
        assert_eq!(l.slots.len(), 1);
        assert_eq!(
            l.slots[0].width(),
            MAX_TAB_WIDTH,
            "单个标签应被夹到上限，而不是吃掉整个 1920 px"
        );
    }

    #[test]
    fn many_tabs_are_clamped_to_the_minimum_and_the_overflow_is_not_drawn() {
        // 40 个标签塞进 400 px：每个都会被夹到 `MIN_TAB_WIDTH`，于是画不下全部
        // —— 判据是「要么画满，要么不画」，绝没有半个标签。
        let l = layout(&titles(40), 400, 1.0, None);
        assert!(!l.slots.is_empty(), "至少画得出一个");
        assert!(l.slots.len() < 40, "40 个标签不可能全塞进 400 px");
        for s in &l.slots {
            assert_eq!(s.width(), MIN_TAB_WIDTH, "挤不下时按最小宽度画");
            assert!(s.right <= 400 - TAB_MARGIN, "每个标签都要在右边距之内");
        }
    }

    #[test]
    fn the_gap_between_tabs_belongs_to_no_tab() {
        // 间隙的归属必须唯一：`[left, right)` 半开区间。
        let l = layout(&titles(3), 800, 1.0, None);
        let gap_x = l.slots[0].right; // 恰好是第一个标签右缘 = 间隙第一列
        assert_eq!(l.tab_at_x(gap_x), None, "间隙不该属于任何标签");
        assert_eq!(l.tab_at_x(l.slots[0].right - 1), Some(0), "右缘前一列仍属第一个");
        assert_eq!(l.tab_at_x(l.slots[1].left), Some(1), "第二个标签的左缘属第二个");
    }

    #[test]
    fn layout_scales_with_dpi() {
        // 200% 下每一样长度都翻倍 —— 与 `view::scale_px` 同一个口径。
        let l = layout(&titles(3), 1600, 2.0, None);
        assert_eq!(l.slots[0].bottom, TAB_BAR_HEIGHT * 2);
        assert_eq!(l.slots[0].left, TAB_MARGIN * 2);
        assert_eq!(
            l.slots[0].width(),
            layout(&titles(3), 800, 1.0, None).slots[0].width() * 2,
            "宽度也要跟着缩放"
        );
    }

    #[test]
    fn a_window_too_narrow_for_any_tab_still_shows_an_empty_bar() {
        // 极端：客户区 10 px。底带仍然在（标签栏"存在"），但没有可点的标签
        // —— 比整条消失更诚实（后者会让用户以为标签丢了）。
        let l = layout(&titles(5), 10, 1.0, None);
        assert!(l.slots.is_empty());
        assert!(l.is_visible(), "窄窗口仍然画出底带");
        assert_eq!(hit_test(&l, 5, 5), Hit::Gap, "点在空条里是 Gap，不是正文");
    }

    // ══════════════════════════════════════════════════════════════════
    // 命中测试：标签上 / 间隙 / 空白区
    // ══════════════════════════════════════════════════════════════════

    #[test]
    fn clicking_a_tab_hits_that_tab() {
        let l = layout(&titles(3), 800, 1.0, None);
        for (i, s) in l.slots.iter().enumerate() {
            let mid_x = (s.left + s.right) / 2;
            let mid_y = (s.top + s.bottom) / 2;
            assert_eq!(hit_test(&l, mid_x, mid_y), Hit::Tab(i), "第 {i} 个标签的中点");
            // 两个角也必须命中它自己（半开区间的下界）。
            assert_eq!(hit_test(&l, s.left, s.top), Hit::Tab(i), "左上角");
        }
    }

    #[test]
    fn clicking_below_the_bar_falls_through_to_the_body() {
        // 标签栏只占顶部那一条；`y` 超出就**不是**标签栏的事 —— 这一条是
        // 「标签栏不能吃掉正文点击」的断言。
        let l = layout(&titles(3), 800, 1.0, None);
        let x = (l.slots[0].left + l.slots[0].right) / 2;
        assert_eq!(hit_test(&l, x, TAB_BAR_HEIGHT), Hit::None, "下缘那一列已经出了标签栏");
        assert_eq!(hit_test(&l, x, TAB_BAR_HEIGHT + 100), Hit::None);
        assert_eq!(hit_test(&l, x, -1), Hit::None, "上缘之外也不是标签栏");
    }

    #[test]
    fn clicking_the_blank_area_right_of_the_last_tab_is_a_gap_not_the_body() {
        // 右侧空带在**标签栏里面** —— 它在 y 上是标签栏的范围，所以必须吞掉，
        // 不能让光标跳到正文第一行。
        let l = layout(&titles(1), 800, 1.0, None);
        let last_right = l.slots[0].right;
        assert!(last_right < 800);
        assert_eq!(hit_test(&l, last_right + 10, 5), Hit::Gap);
        assert_eq!(hit_test(&l, 799, 5), Hit::Gap);
    }

    #[test]
    fn clicking_the_left_margin_is_a_gap() {
        let l = layout(&titles(3), 800, 1.0, None);
        assert_eq!(hit_test(&l, 0, 5), Hit::Gap, "左边距里点一下什么都不该发生");
        assert_eq!(hit_test(&l, TAB_MARGIN - 1, 5), Hit::Gap);
    }

    #[test]
    fn without_a_bar_every_click_falls_through() {
        // 没有标题 / 输入条开着 ⇒ 没有布局 ⇒ 任何点击都是 `None`（穿透给正文）。
        // 这一条保证「标签栏没画 = 标签不存在」，也就不会出现「点到了看不见的标签」。
        let empty = layout(&[], 800, 1.0, None);
        assert!(!empty.is_visible());
        assert_eq!(hit_test(&empty, 40, 5), Hit::None);
        let hidden = layout(&titles(3), 800, 1.0, Some(TopChannel::Prompt));
        assert!(!hidden.is_visible());
        assert_eq!(hit_test(&hidden, 40, 5), Hit::None, "输入条开着时标签栏不可点");
    }

    // ══════════════════════════════════════════════════════════════════
    // 层级：标签栏 vs 正文区顶部那条通道
    // ══════════════════════════════════════════════════════════════════

    #[test]
    fn promotion_order_is_the_contract() {
        // 这张表是 `app::paint` 那串 `.or_else()` 的权威定义。
        assert_eq!(
            TopChannel::ORDER,
            [
                TopChannel::BackupNotice,
                TopChannel::Prompt,
                TopChannel::Search,
            ]
        );
        // rank 必须与 ORDER 一致且严格递增。
        for (i, c) in TopChannel::ORDER.iter().enumerate() {
            assert_eq!(c.rank(), i);
        }
    }

    #[test]
    fn the_backup_notice_beats_the_prompt_and_search_loses() {
        // 三个同时想显示：备份提示赢。
        assert_eq!(
            TopChannel::winner(true, true, true),
            Some(TopChannel::BackupNotice)
        );
        // 去掉备份提示：输入条赢。
        assert_eq!(
            TopChannel::winner(false, true, true),
            Some(TopChannel::Prompt)
        );
        // 只剩搜索条。
        assert_eq!(
            TopChannel::winner(false, false, true),
            Some(TopChannel::Search)
        );
        // 一个都没有：那条通道空着。
        assert_eq!(TopChannel::winner(false, false, false), None);
    }

    #[test]
    fn the_tab_bar_yields_to_every_occupant_of_the_top_channel() {
        // 层级设计的可执行形式：**任何**占据者出现，标签栏就让位。
        assert!(tabbar_visible(None), "通道空着时标签栏是常态");
        for c in TopChannel::ORDER {
            assert!(
                !tabbar_visible(Some(c)),
                "{c:?} 占着顶部通道时标签栏必须让位"
            );
        }
    }

    #[test]
    fn the_bar_and_the_top_channel_never_share_pixels() {
        // 冲突点的直接断言：输入条写着的那一帧，布局里没有任何标签矩形。
        // 若将来有人把「让位」改成「叠两层」，这一条会红。
        // 起点：一种**有布局**的常态。
        let normal = layout(&titles(3), 800, 1.0, None);
        assert_eq!(normal.slots.len(), 3);
        for c in TopChannel::ORDER {
            let occupied = layout(&titles(3), 800, 1.0, Some(c));
            assert!(occupied.slots.is_empty(), "{c:?} 占着通道时不该有标签矩形");
            assert!(occupied.bar.is_none(), "{c:?} 占着通道时连底带都不画");
        }
    }
}
