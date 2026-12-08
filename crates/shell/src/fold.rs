//! **批次 4.2（PLAN §6 / 4.2）**：按标题层级折叠 —— 「显示行 ↔ 缓冲行」的坐标层。
//!
//! # 一句话
//!
//! 折叠让某些缓冲行**看不见**，于是全项目「显示行 = 缓冲行」那条隐含假设失效。
//! 本模块是那张**双向映射**（[`Folds`]）、全部换算、以及折叠状态的唯一实现；
//! `scroll` / `caret` 的缓冲行坐标保持不变；`app` 把可见行交给 `TextView`，
//! 最终稀疏 `RenderedRow` 同时供绘制、高亮、光标与命中使用。
//!
//! ```text
//!   ┌───────── 既有坐标层（本批次**不改**）──────────┐
//!   │ scroll::Viewport.top_line / caret::Grid / Grid │  ← 一律「缓冲行」
//!   └──────────────────────▲─────────────────────────┘
//!                          │  显示行 ⇄ 缓冲行（唯一换算点，本模块）
//!   ┌──────────────────────┴─────────────────────────┐
//!   │ app: paint / apply_scroll / refollow / 点击     │  ← 只说「显示行」
//!   └────────────────────────────────────────────────┘
//! ```
//!
//! # 一、坐标系设计表（本批次的核心交付物 —— 先有这张表，后有代码）
//!
//! 记号：`T` = 视口顶的**显示**行号；`P` = 一屏几行；`disp[b]` = 第 `b` 个显示行
//! 对应的缓冲行（`b - disp` 单调不减，恒等时 `disp[b] == b`）。
//!
//! | # | 动作 | 折叠世界的语义 | 落点 |
//! |---|---|---|---|
//! | 1 | **滚动**（滚轮 / `PageUp/Down` / 滚动条）| 步长单位是**显示行**：`T' = T ± n`，再换算 `top_line = disp[T']`。一屏 `P` 个**可见**行，折叠块无论多高只占 1 行 | [`Folds::walk`] + [`Folds::window`] |
//! | 2 | **光标移动**（`↑`/`↓`/`PageUp/Down`）| 语义是「**相邻可见行**」，所以喂给 `caret` 的不是 `top+1` 而是「这一屏的可见行表」`[disp[T], disp[T+1], …]`。`caret` 仍按 `line ± 1` 查表 → 它根本不知道折叠存在 | [`Folds::page_targets`] + `app::move_caret` |
//! | 3 | **点击 / 拖动** | 屏幕第 k 行 → `plane.lines[k]`。点在某折叠头上**且落在三角里** → 折叠/展开；点在行的其他位置 → 跳到那个缓冲行。点空处夹到最后一个显示行（与 `Grid::line_at_y` 的「夹到视口底」同一条纪律）| [`fold::plane`] + `app::apply_click` |
//! | 4 | **`ToLine(L)`**（`Ctrl+G` / `文件:行` / 搜索结果 / 大纲点击）| `L` 是缓冲行。若 `L` 被折叠：**不展开**，`top_line` 落到「藏着它的那一段」的**上一可见行**（= 折叠头），并把那一行标成 `（已折叠 N 行）`。用户看到「目标就在这一节里」，按一次展开键（或直接在正文里按 `↓`）就到位 | [`Folds::resolve`] + `app::scroll_to_line` |
//! | 5 | **选中 / 复制 / `Ctrl+A`** | **完全不受影响**：它们是字节偏移上的操作（`Caret { anchor, head }`）。`Ctrl+A` 仍选全文，折叠的行照样被复制 —— 折叠是**视图状态**，不是「那一段被删了」。同理撤销/保存/搜索都不看折叠 | 不改（`Folds` 不参与）|
//! | 6 | **`refollow`**（编辑后视口跟随光标）| 目标行若被折叠 → **自动展开它的全部祖先**（一次重建，成本只与标题数有关），再跟随。理由：用户刚在那一行打了字，隐藏它等于「打字了但屏幕上什么都没变」 | [`Folds::revealing`] + `app::refollow` |
//!
//! ## 为什么第 4 条与第 6 条**故意相反**
//!
//! | | 第 4 条（跳转不展开）| 第 6 条（跟随要展开）|
//! |---|---|---|
//! | 用户意图 | 「**跳到**那一行看看」 | 「我已经**在**那一行了」 |
//! | 展开的代价 | 侧栏与正文一起变形，而用户只是想去看看 | 无：那一行本来就必须可见 |
//! | 不展开的代价 | 一次可见的提示 + 一次按键 | 光标画不出来、打字没有反馈 |
//!
//! 再补一条工程理由：真实的 `ToLine` 之后**紧接着**就是 `refollow`（大纲点击 →
//! `ToLine` → 用户按一下方向键 → `refollow` 展开）。所以「跳转不展开」不是一个
//! 会把人卡住的状态，它只是把「展开」这件事推迟到用户真的要往那里去的那一刻。
//!
//! 于是全局只有**一种**会改动折叠的动作：光标落到被折叠的行上（`refollow` /
//! 方向键越界）。一条可预测的规则，而不是「某些跳转会展开、某些不会」。
//!
//! # 二、映射表的结构与重建成本
//!
//! [`Folds`] 的一切只依赖**标题节点**（[`crate::outline::Tree`] 的 `Vec<Node>`，
//! 上界 [`crate::outline::MAX_NODES`] = 2000），**与文档有多少行、多少字节无关**：
//!
//! | 字段 | 内容 | 规模 |
//! |---|---|---|
//! | `units` | 可折单元表（哪一节、折起来藏到第几行）| ≤ 标题数 |
//! | `spans` | 当前生效的折叠块，`first` 升序、**互不相交** | ≤ 标题数 |
//! | `prefix` | 前缀和 `prefix[i]` = 前 `i` 个 span 一共藏了几行 | ≤ 标题数 + 1 |
//!
//! **没有 `Vec<u32>` 那样的「每个缓冲行一格」的表** —— 一张 3 万行的表是 120 KB，
//! 而且每次折叠都要重建它。前缀和只有标题数那么多项（2000 项 = 16 KB），却
//! **两个方向都能回答**（各一次二分）：
//!
//! - 显示行 → 缓冲行：`disp[b] = b + prefix[在 b 之前结束的 span 数]`
//! - 缓冲行 → 显示行：`screen_of[l] = l − prefix[在 l 之前开始的 span 数]`
//!
//! **重建**（[`Folds::rebuild`]）= 走一遍标题节点（O(标题数)）+ 对每个生效的折叠块
//! 数一遍行（`memchr3`）。所有 span **互不相交**，所以数行的总量 ≤ 被折叠区域的
//! 字节数 ≤ 读进大纲的那 1 MiB；而端点没变的块一次都不数（展开再折叠是零成本）。
//! **最坏情形**只有「2000 个标题、每个都各折一段 1 MiB」这种 2 GB 的文档 ——
//! 那时单块还有 [`MAX_COUNTED_ROWS`] 兜底，并**如实标** `（已折叠 1000000+ 行）`。
//!
//! 实测（`fold::tests::rebuild_cost_is_independent_of_document_size`，5 万行 vs
//! 800 万行、同一批标题）：重建耗时**与文档总行数无关**，只跟「被折叠区域有多大」
//! 和标题数有关 —— 数字在提交正文里。
//!
//! # 三、折叠状态属于谁：**文档的结构状态**，住在 `OutlineState`（跟着文件走）
//!
//! 四条理由：
//!
//! 1. **语义**：折叠说的是「我关心哪几节」，与「我看到文档的哪个位置」不是一件事。
//!    `scroll` / 光标是**位置**（一滚动就变），折叠是**结构**（滚十屏也还在）。
//! 2. **生命周期**：`AppState`（绘制镜像）每帧被重写；`Viewport` 挂在
//!    `Buffer.opened.view` 上、跟着文档走；`OutlineState` 也挂在 `WindowRun` 上、
//!    由 `sync_outline` 按**路径**绑定。折叠与它们同寿 —— 切标签回来还在，
//!    而「切回来之后全部展开」会让用户以为自己的操作丢了。
//! 3. **数据来源**：折叠的粒度是「标题节点」，而节点表在 `OutlineState::tree` 里。
//!    把它放进 `Viewport`（纯滚动坐标系，不认识标题）会让那个类型反向依赖大纲。
//! 4. **代价**：`OutlineState` 只在按 `Ctrl+Shift+O` 时存在，所以「关掉大纲再开」
//!    = 全部展开。这是刻意的取舍：4.1 已经定下「`outline = None` 表示没有解析结果」，
//!    而重新解析得到的是**新的节点表**，拿着旧位图去索引新表会在标题数变少时错位
//!    （位图只增不减，但「第 3 个单元」已经不是同一节了）。宁可全部展开，
//!    也不要一个「折叠了错的那一节」。
//!
//! 本批次**不落盘**（没有 `.pdc-fold` 之类）：那是「跨会话记住偏好」的需求，
//! 与「关了再开」同一条取舍，已记入遗留。
//!
//! # 四、「不折叠时逐字节等价」怎么保证（最重要的一条）
//!
//! 不是一句承诺，是「每个换算函数在 `is_identity()` 时都短路成恒等」+ 三条断言：
//!
//! | 断言 | 守的是 |
//! |---|---|
//! | `identity_maps_every_line_to_itself` | `disp` / `screen_of` / `window` / `page_targets` 在零折叠时逐行恒等 |
//! | `an_unfolded_document_keeps_the_old_behaviour` | 空映射时 `window()` 恰好是 `(top, top+n-1)`、`page_targets()` 是 `None`（于是 `caret` 走 4.1 那条分支）|
//! | `app::tests::folding_nothing_changes_every_coordinate` | 端到端：空位图时 `scroll_to_line` / `refollow` / `plane` 给出的 `top_line`、屏表与「没有本模块」时**逐个相等** |
//!
//! 另外还有结构上的一条：有折叠时 `Viewport::rows` 是最终可见的稀疏行表；
//! 零折叠在 `rebuild_viewport` 中直接走原连续窗口，绘制输入与旧路径逐项等价。

use crate::caret;
use crate::outline;

// ══════════════════════════════════════════════════════════════════════
// 1. 上界
// ══════════════════════════════════════════════════════════════════════

/// 一次重建里，**一个折叠块**最多数多少行。
///
/// # 为什么需要上界
///
/// 大纲只读文件的前 1 MiB，但**折叠区域可以延伸到文件尾**：一个 1 GiB 的日志文件
/// 开头写着 `# 2026-01-01`，折起来的那一节就是 1 GiB（约 900 万行）。数它要
/// 几十毫秒，而重建发生在「按下折叠键」这种用户可感的动作上。
///
/// 100 万行 ≈ `memchr3` 0.5 ms 量级（2 GB/s）。撞到它时侧栏**如实**标
/// `（已折叠 1000000+ 行）` —— 与 2.3 的「读满标截断」同一条纪律：不静默给一个
/// 错数字。
pub const MAX_COUNTED_ROWS: u64 = 1_000_000;

// ══════════════════════════════════════════════════════════════════════
// 2. 折叠状态：位图
// ══════════════════════════════════════════════════════════════════════

/// 折叠状态：**属于文档**的那个位图（第 i 位 = 第 i 个折叠单元折叠了）。
///
/// # 为什么是位图而不是 `HashSet<usize>`
///
/// 单元总数就是标题数（≤ 2000），位图是 `2000 / 64 = 32` 个字 = **256 B**，
/// 一次 `clone` 就是一次 256 B 复制；而查它的地方是「每帧 × 每个单元」。
/// 另一个好处是 [`FoldSet::default`] 就是「全部展开」，于是「没有折叠状态」与
/// 「空位图」是同一样东西 —— 4.1 的 `OutlineState::default()` 因此不用改写。
///
/// # 为什么只增不减
///
/// 位图**不会**因为标题变少而缩短。于是「折叠过第 5 节 → 编辑之后标题少了一个 →
/// 第 5 节变成了第 4 节」不会让某个无关的节突然折叠（越界的位就是「没折叠」）。
/// 代价是「标题换了之后折叠的可能不是同一节」—— 这一点由 `app::sync_folds`
/// 用「节点表变了就整张重建」挡住，见 [`Folds::same_outline_as`]。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FoldSet {
    /// 第 i 位 = 第 i 个折叠单元折叠了。
    bits: Vec<u64>,
}

impl FoldSet {
    /// 空状态（全部展开）。
    pub fn new() -> Self {
        Self::default()
    }

    /// 第 `unit` 个单元折叠了吗（越界 = 没折叠）。
    pub fn is_folded(&self, unit: usize) -> bool {
        let w = unit / 64;
        self.bits
            .get(w)
            .is_some_and(|word| word & (1u64 << (unit % 64)) != 0)
    }

    /// 设/清某一位，返回**是否真的变了**（空动作不重绘）。
    fn set(&mut self, unit: usize, on: bool) -> bool {
        let w = unit / 64;
        if self.bits.len() <= w {
            self.bits.resize(w + 1, 0);
        }
        let mask = 1u64 << (unit % 64);
        let before = self.bits[w] & mask != 0;
        if before == on {
            return false;
        }
        if on {
            self.bits[w] |= mask;
        } else {
            self.bits[w] &= !mask;
        }
        true
    }

    /// 折叠了几个单元。
    pub fn count(&self) -> usize {
        self.bits.iter().map(|w| w.count_ones() as usize).sum()
    }

    /// 一个都没折叠吗。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_empty(&self) -> bool {
        self.bits.iter().all(|w| *w == 0)
    }

    /// 全部展开（`Shift+Alt+0`）。
    pub fn clear(&mut self) {
        self.bits.iter_mut().for_each(|w| *w = 0);
    }
}

// ══════════════════════════════════════════════════════════════════════
// 3. 折叠单元与折叠块
// ══════════════════════════════════════════════════════════════════════

/// 一个**可折单元** = 一个标题「那一节」。位置全部是**0 基**缓冲行。
///
/// # 为什么单元是「节点下标」而不是「层级」
///
/// 粒度是**一节**（那个标题直到下一个同级或更高级标题）。节点下标正好定义了一节：
/// 它的子孙是 `parent == i` 的传递闭包，而 4.1 的 [`outline::Node::parent`] 已经
/// 算好了。用层级表示会丢掉「哪一节」—— 同级的第二节与第一节互不相干。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unit {
    /// 折叠头所在的行（0 基）。
    pub head: u64,
    /// 层级 1..=6（「下一个同级或更高级」的判据来自它）。
    pub level: u8,
    /// 这一节的最后一行（0 基，**含**）。
    pub last: u64,
    /// 可折吗（`last > head` —— 至少藏得住一行）。
    pub foldable: bool,
}

impl Unit {
    /// 折叠起来会藏掉几行（不可折时是 0）。
    #[allow(dead_code)] // 目前没有调用者：留着当诊断 / 测试的入口（见上面的说明）
    pub fn hidden_rows(&self) -> u64 {
        if self.foldable {
            self.last.saturating_sub(self.head)
        } else {
            0
        }
    }
}

/// 一个**生效的**折叠块：缓冲行 `[first, last]`（两端都含）被藏起来。
///
/// `first == head + 1` 恒成立：折叠头本身必须可见（否则用户看不出这里折了东西），
/// 而标题与正文之间的空行属于这一节，一起折掉 —— 只折正文会让屏幕上留下一段
/// 「折了但还是空的」区域，那看起来像 bug。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    /// 藏起来的第一行（含）。
    pub first: u64,
    /// 藏起来的最后一行（含）。
    pub last: u64,
    /// 折叠头（那个标题）的行号（0 基）—— 「点这一行能不能展开」的判据。
    pub head: u64,
    /// 哪个单元折出来的（展开时反查）。
    pub unit: usize,
    /// 有没有撞上 [`MAX_COUNTED_ROWS`]（侧栏标 `N+`）。
    pub partial: bool,
}

impl Span {
    /// 藏了几行（含两端）。
    pub fn rows(&self) -> u64 {
        self.last.saturating_sub(self.first) + 1
    }
}

// ══════════════════════════════════════════════════════════════════════
// 4. 单元表：从大纲节点推出「哪一节能折、折到第几行」
// ══════════════════════════════════════════════════════════════════════

/// 从大纲节点表推出全部单元（顺序与节点顺序相同）。
///
/// # 一节的终点：**子树之后第一个同级或更高级标题**
///
/// 与 4.1 的 [`outline::Tree`] 是同一棵树，所以「同级或更高级」直接由 `level` 判。
/// 找不到（它是最后一节）就一直到文件尾（`total_lines − 1`）。
///
/// # 复杂度
///
/// 每个单元向后扫，但**每个节点最多被扫过一次**：被跳过时它在某个节点的子树里，
/// 而每个节点只有一个父。所以整张表是 O(标题数) ——
/// `units_are_built_in_linear_time` 用 2000 个节点钉住它。
pub fn units(nodes: &[outline::Node], total_lines: u64) -> Vec<Unit> {
    let tail = total_lines.saturating_sub(1);
    let mut out = Vec::with_capacity(nodes.len());
    for (i, n) in nodes.iter().enumerate() {
        let head = n.line.saturating_sub(1);
        let last = match nodes[i + 1..].iter().find(|m| m.level <= n.level) {
            // 下一个同级/更高级标题那一行**不属于**这一节。
            Some(next) => next.line.saturating_sub(2),
            None => tail,
        };
        out.push(Unit {
            head,
            level: n.level,
            last: last.max(head),
            foldable: last > head,
        });
    }
    out
}

// ══════════════════════════════════════════════════════════════════════
// 5. 映射表
// ══════════════════════════════════════════════════════════════════════

/// **批次 4.2 的核心**：显示行 ↔ 缓冲行的映射。
///
/// 建好之后所有换算都是只读的 `O(log 折叠数)`。它刻意**不持有** `FoldSet`：
/// 状态在 `OutlineState` 里（见模块文档第三节），这里只有「由状态算出来的形状」。
#[derive(Debug, Clone, Default)]
pub struct Folds {
    /// 全部单元（顺序与大纲节点相同）。
    units: Vec<Unit>,
    /// 生效的折叠块，`first` 升序、互不相交。
    spans: Vec<Span>,
    /// `prefix[i]` = `spans[..i]` 一共藏了几行（长度 = `spans.len() + 1`）。
    prefix: Vec<u64>,
    /// 上次重建时的总行数（[`Folds::same_outline_as`] 用它判「文档变长/变短了」）。
    total_lines: u64,
    /// 最近一次重建耗时（µs；`PDC_DEBUG_FOLD=1` 与提交正文的实测表都读它）。
    pub rebuild_us: u64,
    /// 最近一次重建数了多少行。
    pub counted_rows: u64,
}

impl Folds {
    /// 空映射 —— 「文档没有标题 / 没有折叠」时就是它，[`Folds::is_identity`] 恒真。
    pub fn new() -> Self {
        Self::default()
    }

    /// 全部单元（`app` 点三角、展开祖先时用）。
    pub fn units(&self) -> &[Unit] {
        &self.units
    }

    /// 生效的折叠块（点数 / 诊断）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn spans(&self) -> &[Span] {
        &self.spans
    }

    /// 一个折叠都没生效吗 = **所有换算是恒等**。
    pub fn is_identity(&self) -> bool {
        self.spans.is_empty()
    }

    /// 一共藏了几行。
    pub fn hidden(&self) -> u64 {
        *self.prefix.last().unwrap_or(&0)
    }

    /// 前缀和的只读视图（**诊断与测试**用：提交正文里那张「重建成本」表就靠它验证
    /// 映射的形状，而不是只靠黑盒的 `disp`）。
    #[allow(dead_code)] // 目前没有调用者：留着当诊断 / 测试的入口（见上面的说明）
    pub fn prefix(&self) -> &[u64] {
        &self.prefix
    }

    // ── 重建 ────────────────────────────────────────────────────────

    /// **本模块唯一的写入口**：按大纲、总行数、折叠位图重建映射。
    ///
    /// # `count_from` 是「从某行起数行数」
    ///
    /// 签名 `(first, want) -> (数到的行数, 撞上界了吗)`。由调用方实现成一次
    /// `memchr3` 分块扫描（`app::count_lines_from`）—— 于是「数行」这条路径与
    /// 「重排一屏」完全分开：重建不需要 `TextView`、不排版、不碰视口。
    ///
    /// # 跳过没有变化的块
    ///
    /// 展开一个块、又折回去，或改了另一个单元 —— 端点（`head` / `last`）没变的块
    /// **一次计数都不做**，直接复用上次的结果。这是「展开再折叠是零成本」的落点。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn rebuild(
        &mut self,
        nodes: &[outline::Node],
        total_lines: u64,
        set: &FoldSet,
        count_from: impl FnMut(u64, u64) -> (u64, bool),
    ) {
        // **切片 C1**：Markdown 标题折叠与语言折叠共用同一条重建路径。标题
        // 先摊成 `Unit`，再走 `rebuild_units` —— 于是「分段 / 计数 / 上界」
        // 只有一份实现。
        let units = units(nodes, total_lines);
        self.rebuild_units(&units, total_lines, set, count_from);
    }

    /// **切片 C1**：按一张**现成的**单元表重建映射（语言折叠的入口）。
    ///
    /// `units` 必须按 `head` 升序、互不重叠（嵌套可以，`[first, last]` 相交的
    /// 兄弟不行）。Markdown 与 `codefold` 都满足这条；`rebuild` 就是它的
    /// 「先算标题单元」包装。
    ///
    /// # 与 [`Folds::rebuild`] 的唯一差别
    ///
    /// 单元表由调用方给，而不是从大纲节点推出来。除此之外的计数、前缀和、
    /// 祖先覆盖判断**逐行相同** —— 于是语言折叠不会出现第二套坐标语义。
    pub fn rebuild_units(
        &mut self,
        units: &[Unit],
        total_lines: u64,
        set: &FoldSet,
        mut count_from: impl FnMut(u64, u64) -> (u64, bool),
    ) {
        let t0 = std::time::Instant::now();
        self.units = units.to_vec();
        self.total_lines = total_lines;
        let old = std::mem::take(&mut self.spans);
        let mut spans: Vec<Span> = Vec::with_capacity(old.len().min(self.units.len()) + 1);
        let mut counted = 0u64;
        // 上一个生效的 span 的终点。一个单元的折叠头若落在它里面，那个单元
        // **已经被藏起来了** —— 它不能再产生第二个块（块必须互不相交，否则同一段
        // 行会被数两遍，「滚一屏」就变成「滚半屏」）。
        //
        // 因为单元是行的升序，所以「被前面某个块盖住」只需要和**最后一个**块比。
        let mut covered_until = None::<u64>;
        for (unit, u) in self.units.iter().enumerate() {
            if !u.foldable || !set.is_folded(unit) {
                continue;
            }
            if covered_until.is_some_and(|end| u.head <= end) {
                // 折叠头在别人的块里：位图仍然记着它（将来祖先解开时它直接生效），
                // 但**不占第二个块**。
                continue;
            }
            let first = u.head + 1;
            // 端点没变 → 复用上次数出来的 `last`。
            let reused = old.iter().find(|p| p.unit == unit && p.first == first);
            let (last, partial) = match reused {
                Some(prev) => (prev.last, prev.partial),
                None => {
                    // 上界：`u.last` 与「最多数 N 行」取小。
                    let ceiling = u.last.min(first.saturating_add(MAX_COUNTED_ROWS - 1));
                    let want = ceiling.saturating_sub(first) + 1;
                    let (got, hit_cap) = count_from(first, want);
                    // `count_from` 说「数到几行」；它不该超过 `want`（防守，不 panic）。
                    let got = got.clamp(1, want.max(1));
                    counted += got;
                    (first + got - 1, hit_cap || got < want)
                }
            };
            spans.push(Span {
                first,
                last,
                head: u.head,
                unit,
                partial,
            });
            covered_until = Some(last);
        }
        spans.sort_by_key(|s| s.first);
        // 前缀和：所有查询都靠它（一处分摊，没有第二份）。
        let mut prefix = Vec::with_capacity(spans.len() + 1);
        let mut acc = 0u64;
        prefix.push(0);
        for s in &spans {
            acc = acc.saturating_add(s.rows());
            prefix.push(acc);
        }
        self.spans = spans;
        self.prefix = prefix;
        self.counted_rows = counted;
        self.rebuild_us = t0.elapsed().as_micros() as u64;
    }

    /// 大纲与总行数都没变吗 —— `app::sync_folds` 用它跳过整次重建。
    ///
    /// # 为什么比的是「端点」而不是「整个节点表」
    ///
    /// 映射的一切只由两类东西决定：**单元端点**与**折叠位图**。节点文字（标题文本）
    /// 变了但行号没变时，映射是同一个 —— 而比整个节点表要逐字比 2000 个 `String`
    /// （那是每帧一次，滚动 8 ms 预算里没有它的位置）。
    pub fn same_outline_as(&self, nodes: &[outline::Node], total_lines: u64) -> bool {
        if self.units.len() != nodes.len() || self.total_lines != total_lines {
            return false;
        }
        // 只比每个节点的「行」与「层级」—— 单元端点只由这两者决定。
        nodes
            .iter()
            .zip(self.units.iter())
            .all(|(n, u)| u.head == n.line.saturating_sub(1) && u.level == n.level)
    }

    /// **切片 C1**：单元表与总行数都没变吗（语言折叠的廉价重建判据）。
    ///
    /// 与 [`Folds::same_outline_as`] 同一条纪律：比的是**端点**而不是文本；
    /// 四个字段一起比，因为语言折叠的终点不是「下一个同级标题」推出来的，
    /// 它本身就是解析结果。
    pub fn same_units_as(&self, units: &[Unit], total_lines: u64) -> bool {
        self.total_lines == total_lines
            && self.units.len() == units.len()
            && self
                .units
                .iter()
                .zip(units.iter())
                .all(|(a, b)| a.head == b.head && a.last == b.last && a.level == b.level)
    }

    // ── 查询：显示行 ⇄ 缓冲行 ────────────────────────────────────────

    /// 第 `b` 个**显示行** → 缓冲行。恒等映射时是 `b` 本身。
    ///
    /// # 公式的一处关键：比较用 `first <= b`，但**藏掉的行数要减 1**
    ///
    /// 折叠头（`span.head == first − 1`）本身是可见的，所以第 `b` 个显示行能往前
    /// 推进「`b` 个可见缓冲行」。若 `b` 落在某个块**内部或块头上**，它到块的第一行
    /// 之间只藏了 `b − first` 行（不是 `b − first + 1`）—— 第一版少减了 1，
    /// `disp(1) == 1`（期望 10）就是它：第 1 个显示行本该跨过整块。
    ///
    /// 用「完全在 `a` 之前的块」来写更不容易错：`a = b + prefix[起点 ≤ b 的块数]`，
    /// 然后**若 `a` 正好落在某个块的内部，就跳到那个块的下一行**（否则它会返回一个
    /// 隐藏行 —— 而 `disp` 的契约是「返回可见行」）。
    pub fn disp(&self, b: u64) -> u64 {
        if self.spans.is_empty() {
            return b;
        }
        // 起点 ≤ b 的块数（`first` 升序 ⇒ 谓词单调，可以二分）。
        let covering = self.spans.partition_point(|s| s.first <= b);
        let mut a = b.saturating_add(self.prefix[covering]);
        // `a` 落在某个块里（`first ≤ a ≤ last`）→ 跳到块之后。
        // 这一段**最多跑两次**：跳出去之后 `a` 就 ≥ 那个块的 `last + 1`，而下一块
        // 的 `first > last + 1` 只可能再盖住它一次（块互不相交，且 `covering` 已经
        // 把「起点在 b 之前」的块全算过了）。
        while let Some(s) = self.spans.iter().find(|s| s.first <= a && a <= s.last) {
            a = s.last.saturating_add(1);
        }
        a
    }

    /// 缓冲行 `line` 是第几个显示行（被藏着时给它「本该在」的位置）。
    ///
    /// # 与 [`Folds::disp`] 严格互逆
    ///
    /// 对可见行 `l`：`disp(screen_of(l)) == l`（`disp_and_screen_of_are_inverse_
    /// on_visible_lines` 钉住）。推导：`line` 之前的块（`span.last < line`）藏了多少行
    /// 全要减；若 `line` 落在某块**内部**，它只比块的第一行多走了 `line − first` 步
    /// —— 而块头自己的显示行是 `first − 1 − prefix[之前]`，所以「本该在」的位置是
    /// 块头的显示行号（这与 `disP` 的「跳到块之后」是对偶的）。
    pub fn screen_of(&self, line: u64) -> u64 {
        if self.spans.is_empty() {
            return line;
        }
        // 起点 ≤ line 的块数。
        let covering = self.spans.partition_point(|s| s.first <= line);
        // 完全在 line 之前的块藏的行（不含「盖住 line 的那一个」）。
        let whole = covering.saturating_sub(1);
        // 三种情形各给一个 `hidden`（一次赋值，分支里不再回写 —— 那会让
        // 「初值」成为一个永远用不到的死值）。
        let hidden = match self.spans.get(whole) {
            // 那个块也整个在 line 之前 —— 它藏的行要全减。
            Some(s) if line > s.last => self.prefix[covering],
            // line 在这个块里（或就是块头）：只减到块头为止。
            Some(s) => self
                .prefix[whole]
                .saturating_add(s.first.saturating_sub(1).saturating_sub(s.head)),
            // line 在所有块之前。
            None => self.prefix[covering],
        };
        line.saturating_sub(hidden)
    }

    /// 缓冲行 `line` 被谁藏着（`None` = 它可见）。
    pub fn hiding(&self, line: u64) -> Option<Span> {
        if self.spans.is_empty() {
            return None;
        }
        // 起点 ≤ line 的最后一个块（二分）；它若也盖到 line，那就是答案。
        //
        // # 为什么判据是 `line >= first && line <= last` 而不是只比 `first`
        //
        // 块是 `[head+1, last]`，而 `first − 1 == head` 是**可见的折叠头**。
        // 只比 `first` 会把 `line == head` 判成「被藏着」——于是 `reveal(head)`
        // 会去解一个根本没盖住它的块（`refollow` 每次滚到折叠头都白解一次）。
        let i = self.spans.partition_point(|s| s.first <= line);
        let s = self.spans.get(i.checked_sub(1)?)?;
        (line >= s.first && line <= s.last).then_some(*s)
    }

    /// 缓冲行 `line` 是折叠头吗（它下面紧跟一个折叠块）。
#[allow(dead_code)] // 目前没有调用者：留着当诊断 / 测试的入口（见上面的说明）
    pub fn is_head(&self, line: u64) -> Option<usize> {
        self.spans
            .iter()
            .position(|s| s.head == line && s.first == line + 1)
    }

    /// **一次跳转的落点**（坐标系表第 4 条）：`(视口顶的缓冲行, 藏着目标的那一段)`。
    ///
    /// 返回 `None` = 目标可见（或没有折叠）→ 调用方走**原来那条路**，
    /// 这次跳转因此与 4.1 逐字节相同。
    pub fn resolve(&self, target: u64) -> Option<(u64, Span)> {
        let span = self.hiding(target)?;
        // 折叠头上一行是可见的（`span.first == head + 1`）。
        Some((span.head, span))
    }

    // ── 查询：滚动与一屏行表 ────────────────────────────────────────

    /// 一屏 `n` 个显示行对应的缓冲行窗口。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn window(&self, top: u64, n: usize) -> Window {
        let n = u64::try_from(n.max(1)).unwrap_or(1);
        let first = self.disp(top);
        let last = self.disp(top.saturating_add(n - 1));
        Window { first, last, rows: n }
    }

    /// 一屏 `n` 个显示行对应的**可见缓冲行表**（`caret` 的上下移动要它）。
    ///
    /// 返回 `None` = **就是连续的 `top..top+n`** → 调用方传 `None` 给 [`caret`]，
    /// 于是那条调用链与 4.1 逐字相同（连一次分配都不会发生）。
    pub fn page_targets(&self, top: u64, n: usize) -> Option<Vec<u64>> {
        if self.spans.is_empty() {
            return None;
        }
        let n = n.max(1);
        let mut v = Vec::with_capacity(n);
        let mut b = top;
        for _ in 0..n {
            v.push(b);
            b = self.step_down(b);
        }
        Some(v)
    }

    /// `b` 之后的下一个**可见**缓冲行。
    ///
    /// # 为什么不能只 `+1` 一次
    ///
    /// `b` 本身可能**可见**（折叠头），而 `b + 1` 已经被折进它自己的块里 —— 只
    /// `+1` 会给出一个隐藏行，`caret` 的 `↓` 就停在一个看不见的位置上。
    /// 所以要一直跳到「结果不再是隐藏行」为止。
    ///
    /// 循环跑几次是确定的：块互不相交，且每次跳都跳到某个块的 `last + 1`，
    /// 所以最多跳 `块数 + 1` 次（块数 ≤ 标题数）。为防守加一个上界。
    pub fn step_down(&self, b: u64) -> u64 {
        let mut a = b.saturating_add(1);
        let mut guard = 0usize;
        while let Some(s) = self.hiding(a) {
            a = s.last.saturating_add(1);
            guard += 1;
            if guard > self.spans.len() + 1 {
                break;
            }
        }
        a
    }

    /// `b` 之前的上一个**可见**缓冲行。
    ///
    /// 与 [`Folds::step_down`] 对称：`b − 1` 可能被折进某个块，那就跳到那个块的
    /// **头**（折叠头是可见的），而不是继续减 1（那会停在块内）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn step_up(&self, b: u64) -> Option<u64> {
        if b == 0 {
            return None;
        }
        let mut a = b - 1;
        let mut guard = 0usize;
        while let Some(s) = self.hiding(a) {
            a = s.head;
            guard += 1;
            if guard > self.spans.len() + 1 {
                break;
            }
        }
        Some(a)
    }

    /// 视口顶若落在被藏起来的块里，它该被夹到哪一行（`None` = 不用动）。
    ///
    /// 只在「折起来的那一段正好盖住顶行」时发生（先展开、把视口滚进块内、再折回去）。
    /// 不夹的话 `locate_view` 会从一个隐藏行起排版，屏幕上出现一个「从中间截断的块」。
    pub fn clamp_top(&self, top: u64) -> Option<u64> {
        self.hiding(top).map(|s| s.head)
    }

    /// **侧栏用**：哪些大纲节点是可见的（按节点下标升序）。
    ///
    /// 一个标题被藏 ⟺ 它的**行**落在某个折叠块的 `[first, last]` 里。折叠头本身
    /// 永远可见（`first == head + 1`），所以**折叠的那一节仍然显示它自己**，只是下面
    /// 的子标题不显示了。
    ///
    /// 返回 `None` = 没有折叠（调用方直接按 `0..len` 走）。
    pub fn visible_nodes(&self, nodes: &[outline::Node]) -> Option<Vec<usize>> {
        if self.spans.is_empty() {
            return None;
        }
        Some(
            nodes
                .iter()
                .enumerate()
                .filter(|(_, n)| self.hiding(n.line.saturating_sub(1)).is_none())
                .map(|(i, _)| i)
                .collect(),
        )
    }

    /// 折叠头（节点下标）现在折上了吗 —— 侧栏画 `▸`/`▾` 与 `[+N]`。
    pub fn is_collapsed(&self, unit: usize) -> Option<Span> {
        self.spans.iter().find(|s| s.unit == unit).copied()
    }

    /// 一个单元在「可见节点表」里的位置（侧栏点击把行号换成单元时用）。
    ///
    /// `None` = 那个单元当前不可见（被祖先折着）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn unit_of_node(&self, node: usize) -> Option<usize> {
        // `units()` 与大纲节点同序且一一对应；标题行号不是节点下标。
        self.units.get(node).map(|_| node)
    }

    /// **切片 C1/C2**：缓冲行 `line` 是哪个单元的折叠头（`None` = 不是折叠头）。
    ///
    /// # 为什么侧栏与正文折 margin 都改用它
    ///
    /// Markdown 的「节点下标 = 单元下标」只是**巧合**：代码符号树里一个符号
    /// 不一定对应一个折叠区间（一个 `fn` 可能没有可折的体，一个 `if` 可能不是
    /// 符号）。判据必须是**行**，而 `head` 在单元表里升序且唯一。
    pub fn unit_at_head(&self, line: u64) -> Option<usize> {
        let i = self.units.partition_point(|u| u.head <= line);
        let i = i.checked_sub(1)?;
        (self.units.get(i)?.head == line).then_some(i)
    }

    // ── 状态变更 ────────────────────────────────────────────────────

    /// 折叠 / 展开一个单元。返回**是否真的变了**（空动作不重绘）。
    pub fn set_folded(&self, set: &mut FoldSet, unit: usize, on: bool) -> bool {
        match self.units.get(unit) {
            Some(u) if u.foldable => set.set(unit, on),
            _ => false,
        }
    }

    /// 折叠一个单元，**并保证它的折叠头看得见**。
    ///
    /// 祖先折着时这个单元自己就在别人的块里 —— 那时折它是个看不见的空动作，
    /// 所以先把 `head` 那一行露出来（[`Folds::reveal`]），再折。返回变了几个单元
    /// （0 = 空动作，不重绘）。
    pub fn fold_unit(&self, set: &mut FoldSet, unit: usize) -> usize {
        let Some(u) = self.units.get(unit) else {
            return 0;
        };
        if !u.foldable {
            return 0;
        }
        let mut changed = self.reveal(set, u.head);
        if set.set(unit, true) {
            changed += 1;
        }
        changed
    }
    /// 展开一个单元。返回**是否真的变了**。
    pub fn unfold_unit(&self, set: &mut FoldSet, unit: usize) -> bool {
        self.set_folded(set, unit, false)
    }

    /// 把 `line` 所在的**所有**折叠块解开，让这一行可见。返回变了几个单元。
    ///
    /// 用于 `refollow`（坐标系表第 6 条）：光标在里面，就必须看得见。
    /// 循环是安全的 —— 一个块 ≤ 标题数，而每解开一层 `hiding` 就少一层。
    pub fn reveal(&self, set: &mut FoldSet, line: u64) -> usize {
        let mut changed = 0;
        let mut guard = 0usize;
        while let Some(span) = self.hiding(line) {
            if !set.set(span.unit, false) {
                break;
            }
            changed += 1;
            guard += 1;
            if guard > self.units.len() + 1 {
                // 防守：`hiding` 与位图不一致时不死循环（正常路径到不了这里）。
                break;
            }
        }
        changed
    }

    /// 展开 `unit` 的全部祖先。
    ///
    /// # 为什么要靠 `hiding` 而不是靠 `outline::Node::parent`
    ///
    /// 祖先关系在 `parent` 链里，但本模块只认「单元」。而「一个单元是否被另一个
    /// 单元折着」这个事实**已经在映射里**了：祖先折着 ⟺ 我的 `head` 被藏着。
    /// 于是不需要第二份父子关系，也就不会出现「位图说折了、映射说不折」的分叉。
    /// 代价是每层一次二分（`hiding`），而层数 ≤ 6。
    #[allow(dead_code)] // 目前没有调用者：留着当诊断 / 测试的入口（见上面的说明）
    fn reveal_ancestors(&self, set: &mut FoldSet, unit: usize) -> usize {
        let Some(u) = self.units.get(unit) else {
            return 0;
        };
        self.reveal(set, u.head)
    }

    /// 把层级 ≤ `max_level` 的单元全部折叠（`Shift+Alt+1`：只留大纲的骨架）。
    /// 返回变了几个。
    pub fn fold_to_level(&self, set: &mut FoldSet, max_level: u8) -> usize {
        let mut changed = 0;
        for (unit, u) in self.units.iter().enumerate() {
            if u.foldable && u.level <= max_level && set.set(unit, true) {
                changed += 1;
            }
        }
        changed
    }

    /// 展开全部（`Shift+Alt+0`）。返回变了几个。
    pub fn unfold_all(&self, set: &mut FoldSet) -> usize {
        let before = set.count();
        set.clear();
        before
    }

    /// 折叠全部可折的单元。返回变了几个。
    pub fn fold_all(&self, set: &mut FoldSet) -> usize {
        let mut changed = 0;
        for (unit, u) in self.units.iter().enumerate() {
            if u.foldable && set.set(unit, true) {
                changed += 1;
            }
        }
        changed
    }

    /// **切片 C1**：折叠光标所在的**当前层**（最内层可折块）。返回变了几个。
    ///
    /// # 「当前层」怎么选
    ///
    /// 在 `head <= line <= last` 的可折单元里取**最内层**（`head` 最大）。
    /// 光标在 `fn` 体内、体内还有 `if`，按一次折的是 `if`；把光标放到 `if`
    /// 之外再按，折的才是 `fn`。若光标落在某单元自己的折叠头上（`line == head`），
    /// 折的就是它 —— 那正是「光标在 function 行，折这个 function」。
    ///
    /// 光标不在任何可折块里时什么都不做（返回 0），而不是「找最近的上一块」：
    /// 后者会让一次误触把屏幕上方十几行折掉。
    pub fn fold_current(&self, set: &mut FoldSet, line: u64) -> usize {
        let Some(unit) = self.innermost_foldable_at(line) else {
            return 0;
        };
        self.fold_unit(set, unit)
    }

    /// **切片 C1**：展开光标所在的当前层。返回是否真的变了。
    ///
    /// 光标被祖先折着时先展开**所有**藏住它的块（与 `refollow` 同一个
    /// [`Folds::reveal`]），否则「展开当前层」会把一个看不见的内层块解开而屏幕
    /// 毫无变化。
    pub fn unfold_current(&self, set: &mut FoldSet, line: u64) -> bool {
        if self.hiding(line).is_some() {
            return self.reveal(set, line) > 0;
        }
        let Some(unit) = self.innermost_foldable_at(line) else {
            return false;
        };
        self.unfold_unit(set, unit)
    }

    fn innermost_foldable_at(&self, line: u64) -> Option<usize> {
        let mut best = None;
        for (i, u) in self.units.iter().enumerate() {
            if u.foldable && u.head <= line && line <= u.last {
                best = Some(i);
            }
        }
        best
    }
}

/// 一屏显示行对应的一段缓冲行（[`Folds::window`] 的输出）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    /// 第一行（含）—— 视口顶。
    pub first: u64,
    /// 最后一行（含）—— 可能是一个折叠块的**头**。
    pub last: u64,
    /// 这一屏有几个**显示**行。
    pub rows: u64,
}

impl Window {
    /// 要「灌」给绘制/排版的缓冲行数（含折叠头，所以 ≥ `rows`）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn span(&self) -> u64 {
        self.last.saturating_sub(self.first) + 1
    }
}

// ══════════════════════════════════════════════════════════════════════
// 6. 平面：一屏的「显示行 → 缓冲行」表（绘制、点击、光标共用）
// ══════════════════════════════════════════════════════════════════════

/// 一屏的「显示行 → 缓冲行」平面：`lines[k]` = 屏幕第 k 行是哪个缓冲行。
///
/// # 为什么要有它，而不是三处各自调 `Folds::disp`
///
/// 绘制要问 P 次「第 k 行是谁」、点击要问一次、`caret` 要问 P 次。三处各调
/// `disp` 就有三份**可能不一致**的偏移（`first_row` 的加减各写一次）——
/// 与 `caret` 模块「单一坐标转换」同一条纪律：一次算一屏，三处共读同一张表。
///
/// 恒等时 `lines[k] == top + k` —— 数字与 4.1 逐格相同。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plane {
    /// 视口顶的**显示**行号。
    pub top: u64,
    /// 每一显示行对应的缓冲行。
    pub lines: Vec<u64>,
    /// 每一显示行是不是折叠头（`Some(单元)` 时可点三角 / 可展开）。
    pub heads: Vec<Option<usize>>,
    /// **切片 C1**：每一显示行是不是**可折**的折叠头（`Some` = 画 fold margin
    /// 标记、点击可折/展）。与 `heads` 的差别：`heads` 只标**已经折上**的块，
    /// 这一列标的是「这一行能不能折」—— 没有它，用户第一次折东西时屏幕上
    /// 根本没有可点的标记。
    pub foldable: Vec<Option<usize>>,
}

impl Plane {
    /// 屏幕第 `k` 行是哪个缓冲行（越界 → 最后一行；空 → `top`）。
    pub fn line_at(&self, k: usize) -> u64 {
        match self.lines.get(k) {
            Some(l) => *l,
            None => self.lines.last().copied().unwrap_or(self.top),
        }
    }

    /// 屏幕第 `k` 行上的折叠单元（`Some` = 这是一个折叠头）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn head_at(&self, k: usize) -> Option<usize> {
        self.heads.get(k).copied().flatten()
    }

    /// 屏幕上有几行。
    #[allow(dead_code)] // 目前没有调用者：留着当诊断 / 测试的入口（见上面的说明）
    pub fn len(&self) -> usize {
        self.lines.len()
    }

    /// 空吗。
#[allow(dead_code)] // 目前没有调用者：留着当诊断 / 测试的入口（见上面的说明）
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

/// 摊一张 [`Plane`]（绘制 / 点击 / `caret` 共用）。
pub fn plane(folds: &Folds, top: u64, n: usize) -> Plane {
    let n = n.max(1);
    let mut lines = Vec::with_capacity(n);
    let mut heads = Vec::with_capacity(n);
    let mut foldable = Vec::with_capacity(n);
    let mut b = folds.disp(top);
    for _ in 0..n {
        // 这一行是一个折叠块的头吗（`span.first == b + 1`）?
        let head = folds.spans.iter().position(|s| s.head == b && s.first == b + 1);
        lines.push(b);
        heads.push(head);
        foldable.push(folds.unit_at_head(b).filter(|i| {
            folds
                .units
                .get(*i)
                .is_some_and(|u| u.foldable)
        }));
        b = match head {
            // 折叠头之后整块都被藏了 → 下一个显示行在块之后。
            Some(h) => folds.spans[h].last.saturating_add(1),
            None => b.saturating_add(1),
        };
    }
    Plane {
        top,
        lines,
        heads,
        foldable,
    }
}

// ══════════════════════════════════════════════════════════════════════
// 7. 与光标层的接线（唯一一处）
// ══════════════════════════════════════════════════════════════════════

/// 把「一屏可见行表」包成 `caret` 要的那个参数。
///
/// 恒等（`None`）时返回 `caret::Page::Contiguous` —— `caret` 侧那条分支就是 4.1 的
/// 原代码，于是「不折叠时逐字节等价」在类型上就成立（走的不是另一段逻辑，
/// 而是同一个 `match` 的另一支）。
pub fn caret_page(targets: Option<Vec<u64>>) -> caret::Page {
    match targets {
        Some(t) => caret::Page::Visible(t),
        None => caret::Page::Contiguous,
    }
}

#[cfg(test)]
mod tests;
