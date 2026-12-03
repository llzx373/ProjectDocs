//! **批次 3.2（PLAN §5 / FR-3.7）**：项目搜索的**结果列表**（自绘、虚拟化）+ 点击导航。
//!
//! 本模块与 [`crate::quickopen`] / [`crate::chain`] / [`crate::filetree`] 是**同一个
//! 形状**：零 Win32 类型、零 `HWND` / `HDC` / `Document`。于是这里最要紧的五件事
//! 都能在 `cargo test` 里钉住，而不必开一个窗口去点：
//!
//! | 容易错的事 | 在这里被谁钉住 |
//! |---|---|
//! | 列表在绘制路径上做全量布局（几千条结果 = 每帧几毫秒） | [`List::rows`] 只产出**一屏**，见「虚拟化」一节 |
//! | 首结果要等全仓库扫完才出现 | [`Session::publish`] 是**流式**的：第一处命中一出现就在列表里 |
//! | 「搜索中 / 空 / 已取消」三种状态被画成同一张空列表 | [`List::state`] + 三条 `*_state_*` 测试 |
//! | CJK 预览把一行撑成两行宽、截断位置错位 | [`fit_columns`]（按**列**而不是按字符数截断） |
//! | 点击落到一条与眼睛看到的不一致的结果上 | [`Layout::row_at`] 与 [`List::rows`] 用**同一个** `first` |
//!
//! ```text
//!   用户按 Ctrl+Shift+F 并敲入一个词
//!         │
//!         ▼
//!   ┌──────────────────────────────────────────────────────┐  纯逻辑（本模块）
//!   │ Session::start(root, pat)  → Status::Scanning…       │
//!   │ Session::publish(批次)      → 流式追加（可取消）        │
//!   │ Session::finish(cancelled)  → List::state            │
//!   │ List::rows(first, max, …)   → Row（**一屏**，已按列截断）│
//!   │ layout(…) / Layout::row_at  → 每行矩形 / 点击命中       │
//!   └──────────────────────────────────────────────────────┘
//!                 │
//!                 ▼
//!   search_files::run（**唯一的 IO 出口**：`traverse::walk` + `chain::TextSource`）
//! ```
//!
//! # 结果列表放在**侧边栏**，占垂直通道 —— 与 `TopChannel::ORDER` 无关，与文件树互斥
//!
//! 任务书要求说清「放浮层还是侧边栏」以及它与 `TopChannel::ORDER`、侧边栏垂直通道的
//! 关系。三条理由选侧边栏：
//!
//! 1. **规模**。`Ctrl+P` 的候选一屏 12 行、用户挑一条就走；项目搜索结果是要**逐条看、
//!    逐条跳**的，一屏 12 行不够 —— 侧边栏的高度是整个正文区（本机默认窗口 ≈ 30 行），
//!    且它是常驻的（用户跳过去看一段、再回来接着看下一条）。浮层必须关掉才能读正文，
//!    那正是「结果列表」与「候选列表」在用途上最大的差别。
//! 2. **它不占 `y = 0` 那一条**。`tabbar::TopChannel::ORDER` 管的是**水平**通道
//!    （关窗对话框 / 备份提示 / 输入条 / 搜索条，规则是「独占」）；结果列表占的是
//!    **左边那一列**，与文件树同一条垂直通道。所以它**不进** `TopChannel::ORDER` ——
//!    加进去会让那张表里出现一个不与前三者争同一块像素的成员，而那张表的价值恰恰
//!    在于「表里每一档都在争同一块像素」。
//! 3. **与文件树互斥，不是并排**。两条都用 `x = 0` 起画的那一列；并排会把正文挤到
//!    中间，而用户此刻要的东西（结果）反而只得到半屏。互斥还带来一条结构性保证：
//!    `filetree::TreeLayout::right_edge()` 仍然是「其余内容唯一的左缘」，本模块的
//!    布局用**同一个** `left`/宽度口径 —— 于是「结果列表画在哪儿」与「正文从哪儿起」
//!    不可能分叉。互斥由 `app` 保证（打开结果列表时收起树，反之亦然）。
//!
//! 输入的**那一行**仍然是顶部通道的 `Prompt` 档（`Ctrl+Shift+F` 的查询输入条与 `Ctrl+P`
//! 借的是同一个矩形、同一个绘制函数，见 [`crate::quickopen`] 模块文档）。也就是说：
//! **查询在水平通道，结果在垂直通道** —— 两件事各占一条通道，一张表管一条。
//!
//! # 虚拟化：只画可见的那几十行，怎么证
//!
//! 与 [`crate::filetree::Tree::rows`] 完全同一条手法 —— 那个函数用 `max` 参数把
//! 「一个 2 万文件的目录」摊成一屏 37 行（`layout_only_gives_rects_to_the_rows_that_fit`）。
//! 本模块把它用在了**结果**这一侧：
//!
//! ```text
//! List::rows(first, max, cols) -> Vec<Row>      长度 ≤ max，且只碰 results[first..first+max]
//! layout(left, top, …, count, first, …) -> Layout { rows: ≤ 一屏的矩形 }
//! ```
//!
//! 两条可执行的证据（**都能红**）：
//!
//! - `rows_only_walks_the_visible_slice`：结果里有 5000 条，`rows(0, 30, …)` 只返回 30
//!   条，且**第一条**是结果里第 0 条、**最后一条**是第 29 条。红法：把
//!   `rows` 改成「先 `map` 全部再 `take`」——那一版不会返回 30 条以外的行，
//!   但它会**碰**每一条；所以真正的红线是下面那个计数器。
//! - `rows_touches_only_the_visible_slice`：`List` 里每一条被**格式化过**的记录都会
//!   让进程级计数器 [`ROWS_BUILT`] 加一，5000 条结果 + `rows(100, 30, …)` 之后增量
//!   必须**恰好 30**。红法：去掉 `skip(first)`，或者把 `take(max)` 挪到 `map` 之后。
//!   这条与 2.1/2.2/2.3 的四个 IO 计数器同一个形状，只是它数的是**绘制路径上的格式化
//!   次数**，因为这里最容易犯的错不是「多读了一个文件」，而是「多排了几千行」。
//!
//! 「不 clone 大 Vec」也由此成立：`rows` 返回的是**一屏**（≤ 一屏的 `Row`，每个带一个
//! 短 `String` 预览），而不是整份结果集的克隆。`app::refresh_results` 把它的产物写进
//! `AppState::results`（绘制镜像），`paint` 只 clone 那几十行 —— 与 `paint` 里
//! 「先在锁内 clone 要画的、锁外绘制」的既有纪律一致（`s.quick.clone()` 同一类）。
//!
//! # 平铺，不按文件分组：一条论证
//!
//! 选**平铺**（一行一个命中，按发现顺序）。四条理由：
//!
//! 1. **每一行必须自带完整的定位信息**。点击任何一行都要能「打开文件 + 跳转 + 选中命中」，
//!    所以 `路径:行号: 预览` 这一行**本身**就是完整的（见 [`Row::text`]）。分组只是
//!    在这之上再叠一层标题行，而它对「跳到哪儿」零贡献。
//! 2. **虚列表 + 分组 = 第二种行类型**。分组必然引入「标题行」这个不可点击的行，
//!    而虚拟化（[`List::rows`] 按 `first..first+max` 切片）是为**等高的数据行**设计的。
//!    混进标题行之后，「第 N 个屏幕行对应结果集里的第几条」需要一个前缀和 —— 那是
//!    一个每帧都要维护的映射，而它只为了视觉分组。
//! 3. **发现顺序本身就是一个有意义的分组**（按文件）。扫描是逐文件进行的，所以同一个
//!    文件的命中天然连在一起；文件换了，`路径` 那一列就变了 —— 眼睛沿着那一列看就是
//!    分组。「同一文件第 100 处命中」与「另一个文件的第 1 处」在一条平铺列表里没有
//!    任何损失，因为每一行都写着路径。
//! 4. **排序换成「按路径再按行号」会把流式毁掉**。按文件分组意味着先收齐再排序 ——
//!    而「首结果 < 1 s」的验收要求**第一条命中一出现就发布**。要让分组与流式共存，
//!    就得对每个文件做一遍小排序（文件内的行号本来就是递增的：扫描按行推进），
//!    收益只是「同一个文件的命中挨在一起」—— 而它们在发现顺序里本来就挨着。
//!
//! 代价（如实写下）：同一个文件被**两个不相邻的阶段**扫到时（本批次没有这种情况：
//! [`search_files::run`] 顺序扫文件），它的命中会分成两段。以及用户不能「折叠一个
//! 文件」。两者都不影响 FR-3.7 的验收（「结果列表可导航」）。
//!
//! # 三种状态各有明确显示
//!
//! | 状态 | [`List::state`] | 列表区画什么 | 顶栏那一行 |
//! |---|---|---|---|
//! | 搜索中、还没有命中 | [`State::Searching`] | 一行灰字「正在搜索…（已扫 N 个文件）」 | `项目搜索：<词>  ⏳` |
//! | 搜索中、命中陆续到达 | [`State::Streaming`] | 命中，底部一行「…仍在搜索（已扫 N 个文件）」 | `项目搜索：<词>  （N 处，搜索中）` |
//! | 取消、有命中 | [`State::Cancelled`] | 命中，底部一行「已取消 —— 结果可能不全」 | `（N 处 · 已取消）` |
//! | 取消、无命中 | [`State::CancelledEmpty`] | 一行「已取消，没有找到」 | `（已取消，无命中）` |
//! | 扫完、有命中 | [`State::Done`] | 命中，无页脚 | `（N 处）` |
//! | 扫完、无命中 | [`State::Empty`] | 一行「没有找到」 | `（无匹配）` |
//!
//! 「搜索中」与「已取消」**必须**与「空」分开画：一个空列表在两种状态下含义完全相反
//! （「还在找」vs「找完了没有」vs「你打断了它」），而画成同一张空表会让用户以为
//! 搜索失败。这一条是 `search --expect-hit` 那个教训的直接延续（阶段三批次 0.1：
//! 一个静默通过的空结果比没有结果更糟）。

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use projectdocs_core::Pattern;

// ══════════════════════════════════════════════════════════════════════
// 1. 格式化与截断（纯函数，零 IO）
// ══════════════════════════════════════════════════════════════════════

/// 本模块至今把**多少条结果**格式化成了显示行（进程级计数）。
///
/// # 为什么它是绘制路径的计数器，而不是又一个 IO 计数器
///
/// 2.1–2.3 的三个计数器数的都是 IO（读目录 / 读文件），因为那三个批次的验收是
/// 「启动不许偷偷读」。本批次的验收多了一条**与 IO 无关**的：「列表本身要虚拟化 ——
/// 只画可见那几十行，不要在绘制里对所有结果做布局」。
///
/// 一个「只画可见行」的实现**看起来**对（返回值只有一屏），但它完全可以在内部先把
/// 5000 条全部 `format!` 一遍再 `take(30)` —— 那正是本项目在 `filetree::rows` 那里
/// 踩过的形状（第一版每帧分配 2 万个 `TreeRow`）。所以这里数的是**格式化次数**：
/// 它只在 [`Row::new`] 里加一，而那一步是「构造一条要显示的记录」的唯一入口。
///
/// 与 `filetree::FS_READS` / `quickopen::FS_READS` / `chain::FILE_READS` /
/// `recent::RECENT_READS` 是**独立的计数**（互不干扰：一个数目录、一个数文件内容、
/// 一个数最近列表、这一个数显示行）。
pub(crate) static ROWS_BUILT: AtomicU64 = AtomicU64::new(0);

/// 本模块至今格式化了几条结果（见 [`ROWS_BUILT`]）。
///
/// 它在生产分支里而不是 `#[cfg(test)]`：`--search-probe` 把它印出来 ——
/// 「绘制路径只碰了可见那几十行」在运行期也该看得见，不只存在于 `cargo test`
/// （与另外四个计数器同一个理由）。
pub(crate) fn rows_built() -> u64 {
    ROWS_BUILT.load(Ordering::Relaxed)
}

/// 把一段文本截断到**最多 `cols` 列**，超出时末尾加 `…`。
///
/// 返回 `(截断后的串, 是不是真的截断了)`。第二个值让调用方可以把「截断」画成一档
/// 更暗的颜色（本批次不做，但它是「这一行后面还有内容」的唯一信号）。
///
/// # 为什么按**列**而不是按字符数（`chain::PREVIEW_CHARS` 那样）
///
/// 2.3 的预览是「最多 60 个字符」—— 在纯 ASCII 的源码里那差不多是 60 列，但一行
/// `// 这是一个很长很长的中文注释…` 的 60 个字符是 **120 列**。侧边栏只有三四十列宽，
/// 结果列表的一行还要同时放「路径 + 行号 + 预览」，按字符截断会让中文行与英文行
/// **显示成不同长度**（一行撑到右边框外面、一行还剩一半）。
///
/// 所以本函数按 [`projectdocs_text::char_width`] 累计**列宽**再截断 —— 那是项目里
/// 已有的 CJK 宽度口径（CJK 记 2 列、ASCII 记 1 列），与正文字体的列宽同源。于是
/// 「截断位置」在中文与英文行上是同一个**视觉**位置。
///
/// # 三条边界
///
/// 1. **零宽字符**（控制符 / ZWSP / BOM）记 0 列，照收 —— 丢弃它们会让
///    「`a\u{200b}b`」在界面上变成 `ab`，而那与原文不同。
/// 2. **宽字符**（CJK / 全角标点）记 2 列。一个宽字符若会越过 `cols`，**整个**丢掉
///    再加 `…` —— 半个汉字画不出来（会得到一个替换符号）。
/// 3. `cols == 0` 时返回空串且 `truncated = true`（如果原文非空）—— 调用方据此知道
///    「这一格放不下任何东西」，而不是拿到一个「恰好为空」的串去猜原因。
pub fn fit_columns(text: &str, cols: usize) -> (String, bool) {
    // 先把整串的列宽算出来：只有「真的装不下」时才需要给 `…` 留一列。
    // 先算再填而不是「边填边省」，因为「刚好放满」与「差一列」这两件事必须
    // 给出不同的结果（前者原样返回、后者要少吃一个字符）—— 边填边省会把
    // 恰好放得下的那一行也吃掉一个字符，那是错的。
    let mut total = 0usize;
    for ch in text.chars() {
        total += projectdocs_text::char_width(ch) as usize;
    }
    if total <= cols {
        return (text.to_string(), false);
    }
    // 装不下：`…` 自己占 1 列，所以正文只放 `cols - 1` 列。
    let budget = cols.saturating_sub(1);
    let mut used = 0usize;
    let mut out = String::with_capacity(text.len().min(cols * 4 + 4));
    for ch in text.chars() {
        let w = projectdocs_text::char_width(ch) as usize;
        if used + w > budget {
            break;
        }
        out.push(ch);
        used += w;
    }
    if cols > 0 {
        out.push('…');
    }
    (out, true)
}

/// 一条命中的**显示形态**：`路径:行号: 预览`，预览已按当前列宽截断。
///
/// # 为什么它是一条**扁平**的字符串，而不是 `(path, line, preview)` 三个字段
///
/// 绘制层只有一次 `DrawTextW`（`DT_SINGLELINE`），而三元组会让绘制层自己在中间拼
/// 分隔符 —— 那就是第二处「结果长什么样」的定义。更实际的一点：**截断必须按整行
/// 算**。`路径:行号: ` 这一段本身就有几十列，预览只能在**剩下的**列里截断；
/// 若分三段传给绘制层，`DT_END_ELLIPSIS` 只会截最后那一段，用户看到的是
/// 「`src/very/deep/path/main.rs:1234: 这是一段很长很长的…`」里**路径**被吃掉。
///
/// 路径本身的截断方向与快速打开一致（保留尾部）：用户找的是文件名与预览。
/// 这里用 [`fit_columns`] 从**左**吃掉一部分路径 —— 与 `filetree` 的
/// `DT_END_ELLIPSIS` 相反，理由同 [`crate::view::draw_quick_panel`] 的文档：
/// 左侧那几十个字符（`F:\srcs\ProjectDocs\`）对每一条结果都一样。
pub struct Row {
    /// 已经拼好、已经按列截断的整行文字。
    text: String,
    /// 这一行在结果集里的下标（点击命中的答案）。
    ///
    /// # 为什么它要与 `text` 一起存
    ///
    /// [`Layout::row_at`] 返回的是**屏幕行号**（`first + i`），而打开文件需要的是
    /// 「结果集里的第几条」。两者在本模块里始终相等（虚拟化的切片是连续的），
    /// 但把它带在 `Row` 上让「点到的行 ↔ 要打开的那一条」这件事在类型上是显式的，
    /// 而不是靠调用方自己加偏移 —— 那是「点了 A 跳去 B」这类 bug 的标准入口。
    index: usize,
    /// **命中在那一行里的字节列区间**（`(start_col, end_col)`，相对整行文字的列）。
    ///
    /// # 它给谁用
    ///
    /// 点击导航之后要**选中并高亮**那一处命中。本批次的高亮走的是既有的选区机制
    /// （`caret::Caret::anchor/head` + `view` 的选区底色），所以这里只需要给
    /// 「命中在那一行的第几列到第几列」—— 而**整行**文字是 `路径:行号: 预览` 的拼接，
    /// 命中的位置因此必须在这里算好（否则调用方要重新拼一遍、还要重新算列宽，
    /// 那就会出现两份「这一行的预览从第几列开始」的实现）。
    ///
    /// `None` = 这一行不是命中（状态行 / 页脚行），或者命中的位置已经被截断掉。
    hit_cols: Option<(usize, usize)>,
}

impl Row {
    /// 造一条显示行。**这是全模块唯一给 [`ROWS_BUILT`] 加一的地方。**
    ///
    /// 参数是「原始素材」，本函数负责三件事，顺序不能反：
    /// 1. 拼前缀 `路径:行号: `；
    /// 2. 在**剩下的列**里放预览（[`fit_columns`]）；
    /// 3. 把命中的列区间换算到整行坐标上（越界则 `None`）。
    fn new(index: usize, path: &str, line: u64, preview: &str, cols: usize) -> Self {
        // 计数与「构造一行」在同一行：这一行是「绘制路径只碰可见行」那条断言的开关。
        // 谁把 `List::rows` 改成「先全量 map 再 take」，这个数就会从 30 变成 5000。
        ROWS_BUILT.fetch_add(1, Ordering::Relaxed);
        let head = format!("{path}:{line}: ");
        let head_cols = columns(&head);
        // 前缀自己已经放不下：整行就是前缀的截断（预览一个字符都不画）。
        // 这条分支在窄窗口上真的会发生（侧边栏被拖到 8 列宽），而它给出的仍然是
        // 「这是哪个文件的第几行」—— 那比空白有用。
        if head_cols >= cols {
            let (text, _) = fit_columns(&head, cols);
            return Self {
                text,
                index,
                hit_cols: None,
            };
        }
        let (body, _) = fit_columns(preview, cols - head_cols);
        let mut text = head;
        text.push_str(&body);
        // 命中在**预览里**的哪一段：`preview` 回调已经把「命中 + 上下文」切好并插了
        // 哨兵（见 [`preview_of`]），`split_markers` 把那一段读回来。于是
        // 「命中在预览的哪个位置」只有**一**个定义处。
        let hit_cols = split_markers(preview)
            .1
            .map(|(a, b)| (head_cols + a, head_cols + b));
        // 截断之后落在整行之外的命中区间要丢掉（否则选中会跑到行尾之外）。
        let total = columns(&text);
        let hit_cols = hit_cols.filter(|(_, b)| *b <= total);
        Self {
            text,
            index,
            hit_cols,
        }
    }

    /// 这一行要画的字（已截断）。
    pub fn text(&self) -> &str {
        &self.text
    }


    /// 命中在整行里的列区间（`None` = 不是命中行 / 已截断）。
    pub fn hit_cols(&self) -> Option<(usize, usize)> {
        self.hit_cols
    }

    /// **P4**：这一行点下去要跳到**第几处命中**（上下文行与命中行同值）。
    #[cfg(test)]
    pub fn index(&self) -> usize {
        self.index
    }
}

impl std::fmt::Debug for Row {
    /// 手写而不是 `derive`：`text` 已经截断过，但一条 5000 条的列表在 `{:?}` 里
    /// 打出来仍然是几千行 —— 而这个类型只会在诊断里被 `{:?}` 一次。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Row")
            .field("index", &self.index)
            .field("text", &self.text)
            .finish()
    }
}

/// 一段文字的列宽（[`projectdocs_text::char_width`] 的累加）。
pub fn columns(text: &str) -> usize {
    text.chars().map(|c| projectdocs_text::char_width(c) as usize).sum()
}

/// 预览里那个**可真红**的命中区间标记。
///
/// # 为什么要一段「标记」而不是直接把区间算出来
///
/// 命中在原文里的字节偏移在**扫描**时才拿得到（[`search_files`] 里按行匹配），
/// 而预览是截断过的（`search_files::preview_of` 会把命中两侧各留 N 列）。
/// 两者之间隔着一个截断步，最省事又不会分叉的做法是：截断时顺手插两个哨兵，
/// 由本函数把它读回来 —— 于是「命中在预览里的位置」只有**一**个来源。
///
/// 哨兵用 U+0001 / U+0002（C0 控制符，正常文本里不会出现，而且
/// [`projectdocs_text::char_width`] 给它们 0 列，`fit_columns` 会原样保留）。
/// 选它们而不是 `\u{FF01}` 这类可见字符：控制符不可能出现在源码里，而可见字符会。
pub const HIT_OPEN: char = '\u{1}';
/// 命中区间的右哨兵（见 [`HIT_OPEN`]）。
pub const HIT_CLOSE: char = '\u{2}';

/// 从带哨兵的预览里读出命中区间（列坐标），并去掉哨兵。
///
/// 返回 `(去掉哨兵的文本, 命中列区间)`。没有哨兵时区间是 `None` —— 那表示
/// 「这一行是标题 / 上下文，不是命中」。
fn split_markers(text: &str) -> (String, Option<(usize, usize)>) {
    let mut out = String::with_capacity(text.len());
    let mut col = 0usize;
    let mut open = None;
    let mut close = None;
    for ch in text.chars() {
        match ch {
            HIT_OPEN if open.is_none() => open = Some(col),
            HIT_CLOSE if open.is_some() && close.is_none() => close = Some(col),
            _ => {
                out.push(ch);
                col += projectdocs_text::char_width(ch) as usize;
            }
        }
    }
    (out, open.zip(close))
}


// ══════════════════════════════════════════════════════════════════════
// 2. 运行期状态：一次项目搜索的列表 + 三种状态
// ══════════════════════════════════════════════════════════════════════

/// 一次项目搜索在界面上的状态。
///
/// # 为什么是六个变体而不是「两个布尔」
///
/// 「有没有命中」与「扫完没有」两个布尔能表达 4 种组合，而这里要区分的是 **6** 种
/// —— 因为「已取消」是第三种结束原因，它既不是「扫完了」（结果不全）也不是
/// 「还在扫」（不会有新结果了）。三值 × 两个命中数 = 六种，全部都有明确的文案
/// （见模块文档那张表）。用布尔组合会允许「取消 && 还在扫」这种画得出来但说不通的
/// 状态存在，而枚举上它写不出来 —— 与 [`crate::chain::Query`] 的取舍同一条理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// 搜索中，还没有任何命中。
    Searching,
    /// 搜索中，命中陆续到达（流式）。
    Streaming,
    /// 用户取消了，已有命中（结果不全）。
    Cancelled,
    /// 用户取消了，一条都没有。
    CancelledEmpty,
    /// 扫完了，有命中。
    Done,
    /// 扫完了，一条都没有。
    Empty,
    /// 还没开始搜（查询为空），输入条接受文本，Enter 启动。
    Idle,
}

impl State {
    /// 列表区底部的页脚文字（`None` = 不画页脚）。
    ///
    /// # 为什么页脚与「空状态那一行」是两个东西
    ///
    /// 空状态是**替代**列表的那一行（列表里一条都没有时它占据第 0 行）；
    /// 页脚在列表**下方**（有命中时才存在）。两者不可能同时出现 —— 一个「有命中 +
    /// 正在搜」的列表不该用一行灰字盖住结果，而一个「还没有命中」的列表没有页脚
    /// 可挂。
    pub fn footer(self) -> Option<&'static str> {
        match self {
            Self::Streaming => Some("…仍在搜索"),
            Self::Cancelled => Some("已取消 —— 结果可能不全"),
            Self::Searching | Self::CancelledEmpty | Self::Done | Self::Empty | Self::Idle => None,
        }
    }

    /// 空列表时列表区第 0 行那一句话（`None` = 有命中，不画）。
    pub fn placeholder(self) -> Option<&'static str> {
        match self {
            Self::Searching => Some("正在搜索…"),
            Self::CancelledEmpty => Some("已取消，没有找到"),
            Self::Empty => Some("没有找到"),
            Self::Idle => Some("输入要搜索的文本，Enter 开始"),
            Self::Streaming | Self::Cancelled | Self::Done => None,
        }
    }

}

/// 一处命中 —— 结果列表的元素。
///
/// # 为什么它不带 `preview`
///
/// [`crate::chain::TextHit`] 带 `preview`（一个 `String`），因为它的消费者是
/// 浮层，一次只有 200 条。本类型的消费者是**全仓库**的结果集（可能有几万条），
/// 所以只存「哪一行、命中在哪一列」——预览在 [`List::rows`] 那一屏里才去读文件。
///
/// 这同时解决了一个隐蔽的问题：**预览会随窗口宽度变化**。存下来的 `String` 是按
/// 生成时的列宽截的，窗口拉宽之后那几条就永远是旧的。存位置、画的时候再截，
/// 就让「截断」只发生在 [`Row::new`] 里一处。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Match {
    /// 文件在结果集里的**序号**（[`List::files`] 的下标）—— 一个文件只存一次名字。
    pub file: u32,
    /// 1 基行号（与 [`crate::chain::LineNo`] 同口径；显示要它，跳转要减一）。
    pub line: u64,
    /// 命中在那一行里的**字节偏移**（相对行首）。
    pub offset: u32,
}

/// 多根结果行的**根短名**（单根不用；多根时 `label/rel:line:`）。
///
/// 规则与 `workspace::Workspace` 的根显示名同一口径：目录名，重名时退回整条路径。
/// 结果列表单独算一份而不是读 `Workspace`：本模块必须保持「零工作区依赖」，
/// 而 `List::start_roots` 只收路径（测试与探针可以传任意根）。
fn root_labels(roots: &[std::path::PathBuf]) -> Vec<String> {
    if roots.len() <= 1 {
        return vec![String::new()];
    }
    let names: Vec<String> = roots
        .iter()
        .map(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| path.display().to_string())
        })
        .collect();
    let duplicated = |index: usize| {
        names
            .iter()
            .enumerate()
            .any(|(other, name)| other != index && name.eq_ignore_ascii_case(&names[index]))
    };
    roots
        .iter()
        .enumerate()
        .map(|(index, path)| {
            if duplicated(index) {
                path.display().to_string()
            } else {
                names[index].clone()
            }
        })
        .collect()
}

/// 一次项目搜索的**结果集 + 状态**。
///
/// # 为什么文件名字与命中分开存
///
/// 一个 `TODO` 在 20 万文件里命中 3500 万处（SPEC 提到的那个数），若每条命中存一份
/// 路径 `String`，那是几十万到几百万次分配 —— 而 `quickopen::FileEntry` 已经为
/// 「20 万条路径」这件事给过答案：**只存偏移、池子拼一次**。这里更简单：一个文件
/// 只存**一次**路径，命中记它的下标。
#[derive(Debug)]
pub struct List {
    /// 扫的根（`roots[0]` 是主根；点击打开时按每条记录自己的根拼绝对路径）。
    ///
    /// **切片 E1**：从「一个根」扩展成「多个顶层根」；单根时 `roots.len() == 1`，
    /// 全部行为与旧版逐字节相同。
    roots: Vec<std::path::PathBuf>,
    /// 每个根在结果行里显示用的短名（单根不用；多根时 `label/rel:line:`）。
    labels: Vec<String>,
    /// **E1**：`files` 里每个文件属于第几个根（空 = 单根，全部属于 `roots[0]`）。
    file_roots: Vec<u16>,
    /// 查询词（顶栏与状态栏显示，以及「结果还是不是这一次查询的」）。
    needle: String,
    /// 去重后的文件相对路径（池子，`/` 分隔）。
    files: Vec<String>,
    /// 命中（按发现顺序 = 先文件后行号）。
    matches: Vec<Match>,
    /// 当前状态。
    state: State,
    /// 已扫文件数 / 已扫字节（页脚与诊断）。
    files_scanned: u64,
    /// 已扫字节。
    bytes_scanned: u64,
    /// 撞到上限了吗（结果不全 —— 与「已取消」是两个原因，但都不全）。
    truncated: bool,
    /// 扫描耗时（`finish` 写入）。
    took: Option<Duration>,
    /// 第一处命中到达的时刻（**「首结果」验收就是它**）。
    ///
    /// # 为什么要记在类型里，而不是让基准自己掐表
    ///
    /// 「首结果 < 1 s」的计时起点是「用户按下回车那一刻」，而那一刻发生在
    /// `Session::start` 里。基准若在调用 `run` 之前掐表，它量到的是「调用 + 扫描」；
    /// 若在 `publish` 之后掐表，它量到的是「差点错过」。把起点与终点都记在类型里
    /// 之后，探针只需要 `list.first_hit_after()` —— 于是「测到的」与「用户等到的」
    /// 是同一段时间（`quickopen::time_rank` 那条「测到的路必须是跑到的路」的延伸）。
    started: Instant,
    /// 首结果耗时（`None` = 还没有任何命中）。
    first_hit: Option<Duration>,
}

impl List {
    /// 一次新的搜索（状态 = [`State::Searching`]，零结果）。
    ///
    /// `started` 由调用方给：基准与生产用的是同一个值来源（`Instant::now()`
    /// 在「用户按下回车」那一刻取），而本函数不自己取 —— 那样探针就无法把
    /// 「调用之前的准备时间」排除或包含进去。
    pub fn start(root: impl Into<std::path::PathBuf>, needle: &str, started: Instant) -> Self {
        Self::start_roots(vec![root.into()], needle, started)
    }

    /// **切片 E1**：在**多个根**上起一次搜索。
    ///
    /// 根的顺序 = 结果的分组顺序（先扫第一个根）。空列表退回一个空根（防御）。
    pub fn start_roots(
        roots: Vec<std::path::PathBuf>,
        needle: &str,
        started: Instant,
    ) -> Self {
        let mut roots = roots;
        if roots.is_empty() {
            roots.push(std::path::PathBuf::new());
        }
        let labels = root_labels(&roots);
        Self {
            roots,
            labels,
            file_roots: Vec::new(),
            needle: needle.to_string(),
            files: Vec::new(),
            matches: Vec::new(),
            state: State::Searching,
            files_scanned: 0,
            bytes_scanned: 0,
            truncated: false,
            took: None,
            started,
            first_hit: None,
        }
    }

    /// **B07**：没有查询词时把列表置为空态，而不是永远「正在搜索」。
    pub fn idle(&mut self) {
        self.state = State::Idle;
    }

    /// 扫的主根（旧访问器；单根时就是「那个根」）。
    ///
    /// **切片 E1** 之后生产路径用 [`List::roots`]（多根）；这一个留给测试与诊断。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn root(&self) -> &Path {
        &self.roots[0]
    }

    /// **E1**：全部扫描根。
    pub fn roots(&self) -> &[std::path::PathBuf] {
        &self.roots
    }

    /// **E1**：这次搜索覆盖多个根吗。
    pub fn is_multi_root(&self) -> bool {
        self.roots.len() > 1
    }

    /// **E1**：第 `file` 个文件（[`List::files`] 的下标）属于第几个根。
    pub fn root_of_file(&self, file: usize) -> usize {
        if self.file_roots.is_empty() {
            0
        } else {
            self.file_roots.get(file).copied().unwrap_or(0) as usize
        }
    }

    /// **E1**：第 `index` 处命中属于第几个根。
    ///
    /// 生产路径从 [`List::rows`] 的显示前缀里已经知道归属；这个访问器给测试与
    /// 诊断用（`--search-probe` 的「每个根各几处」）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn root_of(&self, index: usize) -> Option<usize> {
        let m = self.matches.get(index)?;
        Some(self.root_of_file(m.file as usize))
    }

    /// **E1**：第 `file` 个文件在结果行里的显示路径。
    ///
    /// 单根：相对路径（与旧版逐字节相同）。多根：`根短名/相对路径` —— 两处
    /// `src/main.rs` 必须能一眼看出分别属于哪个根。
    fn display_file(&self, file: usize) -> String {
        let rel = self.files.get(file).map(String::as_str).unwrap_or("");
        if !self.is_multi_root() {
            return rel.to_string();
        }
        match self.labels.get(self.root_of_file(file)) {
            Some(label) => format!("{label}/{rel}"),
            None => rel.to_string(),
        }
    }

    /// 查询词。
    pub fn needle(&self) -> &str {
        &self.needle
    }

    /// 当前状态。
    pub fn state(&self) -> State {
        self.state
    }

    /// 命中条数。
    pub fn len(&self) -> usize {
        self.matches.len()
    }

    /// 结果不完整吗（撞了上限，或被取消时由 `finish` 置位）。
    pub fn is_truncated(&self) -> bool {
        self.truncated
    }


    /// 整个扫描耗时（`None` = 还没结束）。
    pub fn took(&self) -> Option<Duration> {
        self.took
    }

    /// **首结果耗时**（`None` = 还没命中）。这就是「20 万文件首结果 < 1 s」量的那个数。
    pub fn first_hit(&self) -> Option<Duration> {
        self.first_hit
    }

    /// 第一个命中的文件（相对路径）—— 诊断用。
        pub fn first_hit_file(&self) -> Option<&str> {
        let m = self.matches.first()?;
        self.files.get(m.file as usize).map(|s| s.as_str())
    }

    /// 把一批命中**流式**追加进来（扫描线程每扫完一个文件调一次）。
    ///
    /// # 返回 `true` 表示「这是第一处命中」
    ///
    /// 调用方（`search_files::run`）据此决定要不要立刻通知主线程 —— 那一行
    /// `PostMessageW` 就是「首结果 1 s 内出现在界面上」的执行点。返回值而不是让
    /// 调用方自己看 `len() == 0`：两次 `publish` 之间列表可能被 `cancel` 过，
    /// 而「第一处」这件事只该由本类型回答一次。
    /// **切片 E1** 之后生产路径用 [`List::publish_at`]；单根入口留给测试与诊断。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn publish(&mut self, batch: Batch) -> bool {
        self.publish_at(0, batch)
    }

    /// **切片 E1**：把一批命中记在**第 `root` 个根**名下。
    ///
    /// 单根路径（`publish`）仍然走 `root == 0` —— 于是既有测试与调用点的语义不变。
    /// 多根时文件名去重必须带上根：两个根下的 `src/main.rs` 是**两个**文件。
    pub fn publish_at(&mut self, root: usize, batch: Batch) -> bool {
        let first = self.matches.is_empty() && !batch.matches.is_empty();
        self.files_scanned = self.files_scanned.saturating_add(batch.matches_scanned);
        self.bytes_scanned = self.bytes_scanned.saturating_add(batch.bytes);
        if batch.truncated {
            self.truncated = true;
        }
        // 文件名去重：同一个文件在一批里只出现一次，而不同批次之间**不会**重复
        // （扫描按文件推进，一个文件只被 publish 一次）。仍然做一次线性查重是因为
        // `publish` 是公开的，而「同一文件两段命中」会让 `file` 下标指向两处
        // （第二处指向一个新的重复条目 —— 显示上只是路径出现两次，不会错位）。
        //
        // **E1**：多根时判据是 `(根, 相对路径)`；单根时 `file_roots` 为空，判据
        // 退回逐字相同的 `rel` 比较（不新增任何一次比较）。
        let mut index_of = Vec::with_capacity(batch.matches.len());
        for (rel, ms) in batch.files.iter().zip(batch.matches.iter()) {
            let file = match self
                .files
                .iter()
                .enumerate()
                .position(|(i, f)| f == rel && self.root_of_file(i) == root)
            {
                Some(i) => i as u32,
                None => {
                    self.files.push(rel.clone());
                    if self.is_multi_root() {
                        self.file_roots.push(root as u16);
                    }
                    (self.files.len() - 1) as u32
                }
            };
            for m in ms {
                index_of.push(Match {
                    file,
                    line: m.line,
                    offset: m.offset,
                });
            }
        }
        if !index_of.is_empty() && self.first_hit.is_none() {
            // **首结果**：计时终点就是这一行。它与「用户第一次看见结果」之间只差
            // 一次 `PostMessageW` + 一次重绘（都 < 1 帧）。
            self.first_hit = Some(self.started.elapsed());
        }
        self.matches.extend(index_of);
        if self.state == State::Searching && !self.matches.is_empty() {
            self.state = State::Streaming;
        }
        first
    }

    /// 扫描结束（`cancelled` = 用户按了 `Esc`）。
    pub fn finish(&mut self, cancelled: bool) {
        self.took = Some(self.started.elapsed());
        let empty = self.matches.is_empty();
        self.state = match (cancelled, empty) {
            (true, true) => State::CancelledEmpty,
            (true, false) => State::Cancelled,
            (false, true) => State::Empty,
            (false, false) => State::Done,
        };
    }

    /// 用户取消（`Esc` / 关窗）：状态立刻变成「已取消」，扫描线程随后看到取消标志。
    ///
    /// # 为什么它不调 `finish`
    ///
    /// 因为「用户按了 `Esc`」与「扫描线程真的停了」是两个时刻，中间可能有一个文件的
    /// 延迟（`chain::scan_text_cancellable` 的粒度是**一个文件**）。界面必须立刻
    /// 变成「已取消」（用户的动作要有反馈），而 `took` 要等线程真的停下才准
    /// （`finish` 写它）。两件事分开之后，不存在「界面上说取消了、后台还在写」的
    /// 数据竞争 —— 后台写的是它自己那份 `List`，主线程看到的是这一份。
    pub fn cancel(&mut self) {
        self.truncated = true;
        let empty = self.matches.is_empty();
        self.state = if empty {
            State::CancelledEmpty
        } else {
            State::Cancelled
        };
    }

    /// 某个命中（结果集下标）指向的**绝对路径**。
    ///
    /// # 为什么它在这里而不是在 `app`
    ///
    /// `root.join(rel.replace('/', MAIN_SEPARATOR))` 是**唯一**一处容易写错的地方
    /// （漏了 `replace` 会在 Windows 上得到 `root/src/main.rs` 这种混合分隔符路径 ——
    /// `File::open` 能接受，但一条要断言的测试不能）。`chain::Root::join_file` 已经
    /// 是那个形状，这里直接调它，于是「相对路径 → 绝对路径」全项目只有一份实现。
    ///
    /// **E1**：拼的是**这条命中自己的根**（`file_roots[file]`）—— 多根时拿
    /// `roots[0]` 拼会把第二个根的点击导航指向第一个根下的同名路径。
    pub fn path_of(&self, index: usize) -> Option<std::path::PathBuf> {
        let m = self.matches.get(index)?;
        let rel = self.files.get(m.file as usize)?;
        let root = self.roots.get(self.root_of_file(m.file as usize))?;
        Some(crate::chain::Root(root).join_file(&crate::chain::FileRef {
            index: m.file as usize,
            rel: rel.clone(),
        }))
    }

    /// 点击 / `Enter` 一条结果时该怎么做 —— **纯逻辑**，不碰文档也不碰窗口。
    ///
    /// # 为什么它必须是一个能被单测的函数，而不是 `app` 里的一段 `if`
    ///
    /// 「跳到某一行」在 `app` 里有**两**条实现（都是既有的，本批次不新增第三条）：
    ///
    /// | 去向 | 走哪条 | 它会做什么 |
    /// |---|---|---|
    /// | **另一个文件** | `open_into_window` + `apply_scroll(ToLine)` | 打开、滚到那一行、选中那一处 |
    /// | **当前已经打开的这个文件** | 同一条 `apply_scroll(ToLine)` | 滚到那一行 —— 但**它什么都不返回** |
    ///
    /// 第二条是本批次真实踩到的坑：`apply_scroll` 的执行步骤是
    /// 「重排视口 → 换颜色 → 重绘」，而**光标不动**（它的文档从头到尾没说过它会动
    /// 光标，因为 `Ctrl+G` / 命令行那两条路径的光标已经由 `apply_edit` 的
    /// `Move(Motion::...)` 摆好了）。于是「点自己已经打开的那个文件里的第 120 行」
    /// 会得到：视野滚过去了，光标还在第 3 行 —— 然后按 `Esc` 或移一下方向键，
    /// 视口**跳回**第 3 行。
    ///
    /// 所以本函数把「跳哪儿」与「要不要落地光标/选区」分成两个答案，让 `app` 的
    /// 两段代码都读同一份判据：同文件时**必须**显式摆光标，跨文件时
    /// `open_into_window` 已经把选区设好了。
    ///
    /// # 返回
    ///
    /// `None` = 这一条结果已经无法导航（结果集里没有它 —— 点击坐标来自上一帧）。
    pub fn navigation(&self, row: usize) -> Option<Nav> {
        // **P4**：调用方给的是**虚拟行**（每处命中占 `2c+1` 行）；换算成命中下标。
        let stride = 2 * context_lines() + 1;
        let index = row / stride;
        let path = self.path_of(index)?;
        let line = self.line_of(index)?;
        let m = self.matches.get(index)?;
        Some(Nav {
            path,
            // 1 基 → 0 基的换算只有 `chain::line_index` 一处实现（与 `Ctrl+G` /
            // `文件:行` 共用）。这里显式调它而不是写 `line - 1`：那是第二份公式。
            line: crate::chain::line_index(line),
            offset: m.offset as u32,
            needle_len: self.needle.len() as u32,
        })
    }
}

/// 「跳到这一条结果」需要知道的全部事实（见 [`List::navigation`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nav {
    /// 目标文件的绝对路径。
    pub path: std::path::PathBuf,
    /// 目标行（**0 基**，`ScrollRequest::ToLine` 的口径）。
    pub line: u64,
    /// 命中在那一行里的字节偏移（相对行首）。
    pub offset: u32,
    /// 查询词的字节长度（选区的长度）。
    pub needle_len: u32,
}

impl Nav {
    /// 这一条结果指向的**文档字节区间**（`anchor` = 命中起点，`head` = 终点）。
    ///
    /// `line_start` 是那一行在文档里的起始字节偏移 —— 由调用方查（本模块不该
    /// 知道 `Document` 怎么把行号变成偏移，那要一次索引查询）。
    ///
    /// 返回 `(anchor, head)`，两者都夹在 `[line_start, line_end]` 之内：命中偏移
    /// 已经在 `preview_of` / 显示路径上被同一套判据用过，这里再做一次夹取是为了
    /// 「索引说这一行只有 3 个字节，文件里那 40 个字节的偏移」这种**行被改过**的
    /// 情形不会把一个选区拖到下一行去。
    pub fn selection(&self, line_start: u64, line_len: u64) -> (u64, u64) {
        let start = line_start.saturating_add(u64::from(self.offset));
        let end = start.saturating_add(u64::from(self.needle_len));
        let line_end = line_start.saturating_add(line_len);
        let end = end.min(line_end);
        let start = start.min(end);
        (start, end)
    }
}

impl List {
    /// 某个命中（结果集下标）的行号（**1 基**）。
    pub fn line_of(&self, index: usize) -> Option<u64> {        self.matches.get(index).map(|m| m.line)
    }

    /// 某个命中（结果集下标）的命中列区间（相对那一行原文的**列**，不是字节）。
    ///
    /// # 为什么它要读文件才算得出来
    ///
    /// 命中位置存的是**字节偏移**（扫描时才知道），而选区要的是字节偏移 ——
    /// 但 [`Row::hit_cols`] 要的是**列**（给高亮用）。两者之间的换算需要那一行的
    /// 原文，而原文在绘制/导航那一刻才读（只有一行，几十字节）。所以这个函数
    /// 收一个「读一行」的闭包，而不是自己读 —— 于是「读文件」这件事仍然只有一个
    /// 出口（[`crate::chain::TextSource`]），本模块零 IO。
        #[cfg(test)]
    pub fn hit_columns(
        &self,
        index: usize,
        line_text: &str,
    ) -> Option<(usize, usize)> {
        let m = self.matches.get(index)?;
        let start = m.offset as usize;
        if start > line_text.len() || !line_text.is_char_boundary(start) {
            return None;
        }
        // 命中长度 = 查询词的字节长度（`Pattern::needle` 已折叠大小写，长度不变）。
        // 用 `needle` 的**字节**长度在原文上切片在大小写折叠下也成立：折叠只换字节值，
        // 不改长度（`core::search` 的 `Matcher` 用的是同一个判据 —— 折叠不改变
        // 命中长度，这是「偏移与长度在扫描之后仍然对得上原文」的前提）。
        let end = (start + self.needle.len()).min(line_text.len());
        let end = if line_text.is_char_boundary(end) {
            end
        } else {
            line_text.len()
        };
        let a = columns(&line_text[..start]);
        let b = a + columns(&line_text[start..end]);
        Some((a, b))
    }

    /// **虚拟化的唯一入口**：把第 `first` 条起的 `max` 条摊成显示行。
    ///
    /// # 这个函数的价值全在它的参数上
    ///
    /// 与 [`crate::filetree::Tree::rows`] 逐字同一条纪律：一个 5000 条（或者 3500 万条）
    /// 的结果集若被整段线性化，每一帧都要分配同样多的 `Row` —— 而屏幕上只画得下
    /// 三十来行。`max` 让「画一屏」的成本只与**窗口高度**有关，与结果集大小无关。
    ///
    /// `preview` 是「读某一行的原文」的回调：本模块零 IO，所以由调用方给。
    /// 它只会被调用 ≤ `max` 次（见 `rows_touches_only_the_visible_slice`）。
    ///
    /// # 回调的第一个参数是**绝对路径**（切片 E1）
    ///
    /// 单根时它等于 `root + 相对路径`，与旧版的行为一致；多根时它按每条命中
    /// **自己的根**拼 —— 拿主根拼会把第二个根的预览读到第一个根的同名文件上。
    /// 显示路径仍由本模块补根短名（[`List::display_file`]），所以「读哪个文件」
    /// 与「这一行属于哪个根」是同一个答案。
    ///
    /// # 空列表时返回一行占位
    ///
    /// 三种「空」各有自己的一句话（[`State::placeholder`]）—— 一个空白的列表区
    /// 会让用户分不清「还在搜」与「搜完了没有」。那一行的 `index` 是 `usize::MAX`
    /// （点击它不该打开任何文件）。
    pub fn rows(
        &self,
        first: usize,
        max: usize,
        cols: usize,
        preview: &mut impl FnMut(&Path, u64) -> String,
    ) -> Vec<Row> {
        if max == 0 {
            return Vec::new();
        }
        if self.matches.is_empty() {
            // 空列表：**恰好一行**占位（每一种「空」都有自己的话，见
            // [`State::placeholder`]）。没有话可说时返回空 —— 那时调用方也不该
            // 给 `layout` 一个非零的 count（两者都读 [`rows_to_count`]）。
            return self
                .state
                .placeholder()
                .map(|s| {
                    let (text, _) = fit_columns(s, cols);
                    Row {
                        text,
                        index: usize::MAX,
                        hit_cols: None,
                    }
                })
                .into_iter()
                .collect();
        }
        // **P4**：每处命中占 `2c+1` 个虚拟行（c = `search.context_lines`）。
        // `c == 0` 时与旧实现逐字等价；上下文行与命中行共用同一个 `index`，
        // 于是「点上下文行」等于「跳到那一处命中」。
        let context = context_lines();
        let stride = 2 * context + 1;
        let total = self.matches.len().saturating_mul(stride);
        let end = (first.saturating_add(max)).min(total);
        let mut out = Vec::with_capacity(end.saturating_sub(first));
        for v in first..end {
            let i = v / stride;
            let k = v % stride;
            let Some(m) = self.matches.get(i) else {
                break;
            };
            let file = m.file as usize;
            let shown = self.display_file(file);
            let offset = k as isize - context as isize;
            let line = m.line as isize + offset;
            if line < 1 {
                // 文件开头之前的「上下文」不存在：仍然占一个虚拟行（长度与
                // `rows_to_count` 一致），但不格式化 —— 返回空行。
                out.push(Row {
                    text: String::new(),
                    index: i,
                    hit_cols: None,
                });
                continue;
            }
            let Some(abs) = self.path_of(i) else {
                break;
            };
            let raw = preview(&abs, line as u64);
            out.push(Row::new(i, &shown, line as u64, &raw, cols));
        }
        out
    }
}

// ══════════════════════════════════════════════════════════════════════
// 3. 流式扫描的「批」：一个文件一次 publish
// ══════════════════════════════════════════════════════════════════════

/// 一个文件里的全部命中（一次 `publish` 的负载）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Batch {
    /// 这一批涉及的文件（当前实现恒为 1 个 —— 保留成 `Vec` 是为了让「并行扫描时
    /// 一个线程交一批多个文件」不必改签名，而那是 3.3 的事）。
    pub files: Vec<String>,
    /// 每个文件里的命中（`matches[i]` 对应 `files[i]`）。
    pub matches: Vec<Vec<Hit>>,
    /// 这一批扫了几个文件（**不含**被黑名单 / 二进制跳过的）。
    pub matches_scanned: u64,
    /// 这一批读了多少字节。
    pub bytes: u64,
    /// 这一批撞到了上限（单个文件被字节上限截断）。
    pub truncated: bool,
}

/// 一处命中在**文件内**的位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hit {
    /// 1 基行号。
    pub line: u64,
    /// 命中在那一行里的**字节偏移**（相对行首，不含行首本身）。
    pub offset: u32,
}

// ══════════════════════════════════════════════════════════════════════
// 4. 布局：结果列表画在哪（与命中测试共用同一个值）
// ══════════════════════════════════════════════════════════════════════

/// 一个矩形（客户区坐标）。与 [`crate::quickopen::Rect`] 同口径（右下为开区间）。
///
/// 为什么不复用那个类型：`quickopen::Rect` 的文档写着「本模块零 Win32」，而它本身
/// 是一个 16 字节的值类型 —— 复用不会引入任何依赖。不共用的理由是**两个模块的
/// 几何语义不同**（浮层的行是「候选」，这里是「结果」），而共享一个类型会让将来
/// 「结果的每一行要多一个右侧的列（行号）」这种改动波及浮层。16 个字节的复制
/// 比一处跨模块耦合便宜。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    /// 左。
    pub left: i32,
    /// 上。
    pub top: i32,
    /// 右（不含）。
    pub right: i32,
    /// 下（不含）。
    pub bottom: i32,
}

impl Rect {
    /// 这个点在矩形里吗（右下为开区间 —— 与 `Win32::RECT` 的口径一致）。
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    /// 边界的机器形态 `(left, top, right, bottom)` —— 给 `RECT` 用。
    pub fn edges(&self) -> (i32, i32, i32, i32) {
        (self.left, self.top, self.right, self.bottom)
    }
}

/// 侧边栏宽度（逻辑像素，96 DPI）。
///
/// # 为什么比文件树的宽
///
/// `filetree::PANEL_WIDTH` 放的是「缩进 + 一个文件名」，而结果列表一行要放
/// 「路径 + 行号 + 预览」—— 那是**三**段信息。30 列在 12 px 等宽字体下约 220 px，
/// 那条路径（`crates/shell/src/app.rs:1234`）自己就要吃掉它。所以这里给 44 列左右
/// （96 DPI 下 360 px），并在窄窗口上按客户区宽度夹住（[`panel_width`]）。
pub const PANEL_WIDTH: i32 = 360;

/// 侧边栏最窄多少（逻辑像素）：再窄就连「路径:行号」都放不下，只能画个位数。
pub const MIN_PANEL_WIDTH: i32 = 160;

/// 按客户区宽度夹出这一帧的侧边栏宽度（物理像素）。
///
/// # 上限是「客户区的一半」而不是「一个固定值」
///
/// 结果列表是**辅助**面板 —— 用户的主要注意力还在正文上（他要跳过去看命中的上下文）。
/// 占超过一半会让「看结果」与「看代码」这件事反过来。这与文件树不同：树 220 px
/// 在 4K 屏上也是那个宽度，而结果的 360 px 在大屏上仍然只占很小一块。
pub fn panel_width(client_w: i32, scale: f32) -> i32 {
    let want = scale_px(PANEL_WIDTH, scale);
    let min = scale_px(MIN_PANEL_WIDTH, scale);
    let cap = (client_w / 2).max(min);
    want.min(cap).max(min).min(client_w.max(0))
}

/// 一帧的结果列表布局。
///
/// 与 [`crate::quickopen::QuickLayout`] / [`crate::filetree::TreeLayout`] 同一个用法：
/// `app::paint` 照着它画，`app::apply_click` 照着它测 —— **两者用的是同一个值**。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Layout {
    /// 整块面板（`None` = 这一帧不画结果列表）。
    pub panel: Option<Rect>,
    /// 每一行结果的矩形（长度 = 这一帧画得出来的行数）。最后一项可能是页脚的矩形。
    pub rows: Vec<Rect>,
    /// 这一帧从**结果集**的第几条开始画（滚动的行偏移）。
    pub first_row: usize,
    /// 页脚那一行的矩形（`None` = 不画页脚）。
    pub footer: Option<Rect>,
}

impl Layout {
    /// 这一帧画不画结果列表（panel.is_some()）。
    ///
    /// 生产路径不调它（app::paint 判 frame.results.is_some()，而那正是本方法的
    /// 返回值）—— 它是单测里「关掉时没有面板」那条断言的入口，与
    /// TreeLayout::is_visible / TabLayout::is_visible 同一个用法。
    #[cfg(test)]
    pub fn is_visible(&self) -> bool {
        self.panel.is_some()
    }

    /// 点中了**结果集**里的第几条（`None` = 不在任何一行上）。
    ///
    /// 返回的已经是绝对下标（`first_row + i`），调用方可以直接拿去
    /// [`List::path_of`]。页脚不参与命中（点它什么都不会发生）—— 这是对的：
    /// 页脚是**说明**，不是一条结果。
    pub fn row_at(&self, x: i32, y: i32) -> Option<usize> {
        if let Some(f) = self.footer {
            if f.contains(x, y) {
                return None;
            }
        }
        self.rows
            .iter()
            .position(|r| r.contains(x, y))
            .map(|i| i + self.first_row)
    }
}

/// 算一帧的结果列表几何。
///
/// # 输入
///
/// - `client_h`：客户区高度（物理像素）。
/// - `status_h`：状态栏高度（结果列表不进状态栏那一条）。
/// - `header_h`：顶栏（「项目搜索：<词>（N 处）」那一行）的高度（0 = 不要顶栏）。
/// - `width`：面板宽度（由 [`panel_width`] 夹出来）。
/// - `count`：平铺的结果行数（**不是**结果集大小 —— 空列表时是 `placeholder` 那一行，
///   即 1；调用方用 [`rows_to_count`] 算它）。
/// - `first`：从第几条开始画（滚动位置）。
/// - `row_h`：行高（物理像素）。
/// - `footer_h`：页脚高度（0 = 不画页脚）。
///
/// # 为什么只给放得下的那些行分配矩形
///
/// 与 `filetree::layout` 逐字同一条理由：`count` 可能是几万，而窗口只放得下三十行。
/// 全部算出来意味着每帧几万个 `Rect`（每个 16 字节 = 几百 KB）。
/// `layout_only_gives_rects_to_the_rows_that_fit` 钉住这件事。
/// [`layout_in`] 的经典入口：面板从客户区 `y = 0` 起。
#[cfg_attr(not(test), allow(dead_code))]
pub fn layout(
    client_h: i32,
    status_h: i32,
    header_h: i32,
    width: i32,
    count: usize,
    first: usize,
    row_h: i32,
    footer_h: i32,
) -> Layout {
    layout_in(
        client_h, status_h, header_h, width, count, first, row_h, footer_h, 0,
    )
}

/// **阶段六批次 3**：与 [`layout`] 相同，但面板从 `top_offset` 起
/// （`ChromeRects::body.top`；classic 传 0）。
pub fn layout_in(
    client_h: i32,
    status_h: i32,
    header_h: i32,
    width: i32,
    count: usize,
    first: usize,
    row_h: i32,
    footer_h: i32,
    top_offset: i32,
) -> Layout {
    if width <= 0 || client_h <= 0 {
        return Layout::default();
    }
    let bottom = (client_h - status_h).max(0);
    let base = top_offset.max(0).min(bottom);
    let top = (base + header_h.max(0)).min(bottom);
    let panel = Rect {
        left: 0,
        top: base,
        right: width,
        bottom,
    };
    let row_h = row_h.max(1);
    // 页脚从**底部**往上占：它必须贴在面板底缘，而不是紧跟在最后一行之后 ——
    // 否则列表短的时候页脚会悬在中间，看起来像一条结果。
    let footer_h = footer_h.max(0).min((bottom - top).max(0));
    let body_bottom = (bottom - footer_h).max(top);
    let capacity = ((body_bottom - top) / row_h) as usize;
    let mut rows = Vec::with_capacity(capacity.min(count.saturating_sub(first)));
    let mut y = top;
    let n = capacity.min(count.saturating_sub(first));
    for _ in 0..n {
        if y + row_h > body_bottom {
            break;
        }
        rows.push(Rect {
            left: 0,
            top: y,
            right: width,
            bottom: y + row_h,
        });
        y += row_h;
    }
    let footer = (footer_h > 0 && bottom > top).then(|| Rect {
        left: 0,
        top: body_bottom,
        right: width,
        bottom,
    });
    Layout {
        panel: Some(panel),
        rows,
        first_row: first,
        footer,
    }
}

/// 这一帧「列表里有几行可画」（含空状态占位那一行）。
///
/// 交给 [`layout`] 的 `count`。空列表时最多是 **1**（占位行），而不是 0 —— 否则
/// `layout` 会给零个矩形，而空状态就一个字都画不出来。
///
/// # 为什么 `Searching` 也要那一行
///
/// 刚按下回车的那一帧，列表里一条都没有、状态是 [`State::Searching`]。此时若
/// `count == 0`，`layout` 给出的是「面板 + 零行」—— 界面上是一块空的侧边栏，
/// 而用户刚敲完一个词，会以为搜索没启动。给它一行「正在搜索…」是那个瞬间唯一的
/// 反馈（真正有内容的反馈要等第一处命中，那可能是零点几秒之后）。
pub fn rows_to_count(list: &List) -> usize {
    let n = list.len();
    if n == 0 {
        // 空列表也要一行：每一种「空」都有自己的话（见 `State::placeholder`），
        // 连「搜索中」也不例外 —— 它那一句是「正在搜索…」。
        1
    } else {
        // **P4**：每处命中占 `2c+1` 个虚拟行（与 [`List::rows`] 同一条算术）。
        n.saturating_mul(2 * context_lines() + 1)
    }
}

/// **P4**：设置项 `search.context_lines` 的当前值（0–5）。
///
/// 结果列表里每处命中上下各显示几行上下文；`0` = 只显示命中行（旧行为）。
static CONTEXT_LINES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// 当前上下文行数（0–5）。
pub fn context_lines() -> usize {
    CONTEXT_LINES
        .load(std::sync::atomic::Ordering::Relaxed)
        .min(5)
}

/// 装当前上下文行数。
pub fn set_context_lines(n: usize) {
    CONTEXT_LINES.store(n.min(5), std::sync::atomic::Ordering::Relaxed);
}

/// 把逻辑像素乘上缩放系数（与 `tabbar` / `filetree` / `quickopen` 里那三个副本同一个口径）。
fn scale_px(v96: i32, scale: f32) -> i32 {
    if v96 == 0 {
        return 0;
    }
    (v96 as f32 * scale).round() as i32
}

// ══════════════════════════════════════════════════════════════════════
// 5. 预览：命中那一行 + 上下文（纯逻辑，输入是字节）
// ══════════════════════════════════════════════════════════════════════

/// 一行预览的截断口径：命中**左侧**最多保留多少列。
///
/// # 为什么不是「从行首开始截」
///
/// 一条 `if let Some(x) = map.get(&key) { /* TODO: ... */ }` 里的 `TODO` 在第 45 列，
/// 而侧边栏只有 40 列预览宽 —— 从行首截会让用户**看不到那处命中**，只看到
/// `if let Some(x) = map.get(&key) { /`。所以截断窗口要**以命中为中心**：
/// 左侧最多 12 列上下文，剩下的全给命中与右侧。
///
/// 12 的依据：足够看出「这一行是什么结构」（`let x = ` / `// note: `），
/// 又不至于把命中挤到看不见。
pub const LEFT_CONTEXT_COLUMNS: usize = 12;

/// 把一行原文做成**带哨兵**的预览（[`HIT_OPEN`] / [`HIT_CLOSE`] 标出命中）。
///
/// # 输入是字节而不是 `&str`
///
/// 因为扫描时手里是 `&[u8]`（`chain::scan_text_cancellable` 按 `\n` 切成行），
/// 而不是 `String` —— 让调用方先 `from_utf8_lossy` 会把每一行都复制一遍，而
/// 20 万个文件里绝大多数行不是命中（那些连预览都不需要）。所以本函数收字节、
/// 自己决定要不要 `lossy`。
///
/// # `offset` 是命中的**字节**偏移
///
/// 大小写折叠不影响长度（`Pattern` 只换字节值），所以 `offset` 在原文上是准的。
pub fn preview_of(line: &[u8], offset: usize, needle_len: usize) -> String {
    // 去掉行尾 `\r`（CRLF）与首尾空白 —— 保持与 `chain::preview` 同一口径。
    let mut end = line.len();
    while end > 0 && matches!(line[end - 1], b'\r' | b' ' | b'\t') {
        end -= 1;
    }
    let start_trim = {
        let mut s = 0;
        while s < end && matches!(line[s], b' ' | b'\t') {
            s += 1;
        }
        s
    };
    let text = String::from_utf8_lossy(&line[start_trim..end]);
    let offset = offset.saturating_sub(start_trim).min(text.len());
    let hit_end = (offset + needle_len).min(text.len());
    // 命中两侧都要落在字符边界上（偏移来自字节搜索，天然是；`lossy` 之后可能不是）。
    let (offset, hit_end) = snap_bounds(&text, offset, hit_end);
    // 左侧上下文：从命中往前数 `LEFT_CONTEXT_COLUMNS` 列，退到字符边界。
    let left_start = back_columns(&text, offset, LEFT_CONTEXT_COLUMNS);
    let mut out = String::with_capacity(text.len().min(256) + 2);
    if left_start > 0 {
        out.push('…');
    }
    out.push_str(&text[left_start..offset]);
    out.push(HIT_OPEN);
    out.push_str(&text[offset..hit_end]);
    out.push(HIT_CLOSE);
    out.push_str(&text[hit_end..]);
    out
}

/// 把 `(a, b)` 夹到 `text` 的字符边界上。
fn snap_bounds(text: &str, a: usize, b: usize) -> (usize, usize) {
    let mut a = a.min(text.len());
    let mut b = b.clamp(a, text.len());
    while a < text.len() && !text.is_char_boundary(a) {
        a -= 1;
    }
    while b < text.len() && !text.is_char_boundary(b) {
        b += 1;
    }
    (a, b.max(a))
}

/// 从 `end` 往前数 `cols` 列，返回那个字节下标（退到字符边界）。
fn back_columns(text: &str, end: usize, cols: usize) -> usize {
    let mut used = 0usize;
    let mut i = end;
    while i > 0 {
        let ch = text[..i].chars().next_back().unwrap_or(' ');
        let w = projectdocs_text::char_width(ch) as usize;
        if used + w > cols {
            break;
        }
        used += w;
        i -= ch.len_utf8();
    }
    i
}

/// 去掉预览里的哨兵（显示用的形态）。
///
/// 给 `List::rows` 的 `preview` 回调之外的调用方用（例如诊断打印）。
#[cfg(test)]
pub fn plain_preview(preview: &str) -> String {
    split_markers(preview).0
}

/// 从**已经打开的文件**里取一行、做成带哨兵的预览。
///
/// # 它给谁用、以及本批次为什么**没有**生产调用点
///
/// 结果列表显示的是「仓库里文件的第 N 行」。最省的读法是先从当前 `Document` 取
/// （那是零 IO 的），只有「不是当前文件」的那些行才去读磁盘。本批次的生产路径
/// 走的是后者（`app::preview_for_results`，它的文档解释了原因：`Document` 的两个
/// 方法要 `&mut`，而 `refresh_results` 手里 `run.results` 已经是可变借用）。
///
/// **所以本函数目前只有测试在用** —— 留着它而不是删掉，是因为它是「预览应该优先
/// 问已经打开的文档」这条设计的可执行形式：3.3 把 `refresh_results` 的签名理顺
/// （它本来也要改成能拿到 `&mut Document`）之后，这里就是那条路的落点。
/// 留着一段**有测试**的纯函数，比留一句「将来要优化」的注释诚实。
///
/// # 为什么它收 `Document` 而不是路径
///
/// 结果列表显示的是「仓库里文件的第 N 行」，而**大多数**命中所在的文件本来就是
/// **当前打开的那个**（用户正是从它出发去搜的）—— 先问 `Document` 是免费的。
/// 于是「预览」这件事不必为每一行付一次 `File::open`。
///
/// # 一条必须守住的边界：它**不是**启动路径也不是绘制路径
///
/// 它只在 `refresh_results` 里被调（那是一次 `Ctrl+Shift+F` 之后的刷新），
/// 所以「启动零读取」那三条断言看不到它（启动路径上根本没有结果列表）。
#[cfg(test)]
pub fn preview_from_doc(
    doc: &mut projectdocs_core::Document,
    line: u64,
    hit: Option<(u32, u32)>,
) -> String {
    // 行号 0 基（`Document` 的口径），而结果集里存的是 1 基。
    let zero = line.saturating_sub(1);
    let Some(start) = doc.offset_of_line(zero) else {
        return String::new();
    };
    let len = doc.len().saturating_sub(start).min(u64::from(crate::caret::ROW_READ)) as u32;
    let bytes = doc.read_range(start, len).unwrap_or_default();
    // 没有命中位置（例如以行首开头的命中）：整行当上下文，不加哨兵。
    match hit {
        Some((offset, needle_len)) => preview_of(&bytes, offset as usize, needle_len as usize),
        None => preview_of(&bytes, 0, 0),
    }
}

// ══════════════════════════════════════════════════════════════════════
// 6. 扫描：唯一的 IO 出口（遍历器 + 逐文件按行匹配）
// ══════════════════════════════════════════════════════════════════════

/// 一次项目搜索最多收多少处命中。
///
/// # 为什么是 2 万而不是「不限」
///
/// 20 万文件的仓库里 `TODO` 可能有几百万处（SPEC 提到 1 GB 文件里 3500 万处）。
/// 全收会让内存与「滚到底」这两件事都失去意义 —— 用户不会翻到第 100 万条，
/// 而每一条都要一次 8 字节的 `Match` + 一次格式化。
///
/// 2 万的依据：① 它远大于用户真正会翻的行数（一屏 30 行、滚 100 屏是 3000 条）；
/// ② 2 万 × 8 字节 = 160 KB，可以忽略；③ 撞到它时 [`List::is_truncated`] 为真，
/// 界面**如实**说「已找到前 2 万处」—— 而不是假装扫完了（与 `chain::MAX_HITS`
/// 同一条纪律，只是那个数是 200，因为它服务的是一个 12 行的浮层）。
pub const MAX_MATCHES: usize = 20_000;

/// 单个文件最多读多少字节（与 [`crate::chain::MAX_BYTES_PER_FILE`] 同口径）。
///
/// 直接复用那个常量而不是再造一个：两边若分叉，用户会看到「`#` 在这个文件里找得到、
/// 项目搜索找不到」—— 一条没法解释的不一致。
pub const MAX_BYTES_PER_FILE: usize = crate::chain::MAX_BYTES_PER_FILE;

/// 一次项目搜索的**收尾统计**（探针与诊断用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScanStats {
    /// 遍历收下的文件数。
    pub files_seen: u64,
    /// 真的打开并扫过的文件数。
    pub files_read: u64,
    /// 读了几个字节。
    pub bytes: u64,
    /// 命中几处。
    pub hits: u64,
    /// **首结果耗时**（`None` = 一处都没命中）。
    pub first_hit: Option<Duration>,
    /// 总耗时。
    pub took: Duration,
    /// 被取消了。
    pub cancelled: bool,
    /// 结果不全（撞了 [`MAX_MATCHES`] / 字节上限）。
    pub truncated: bool,
    /// **取消延迟**（µs）：从「看到取消标志已经置位」到「扫描循环真的停下」。
    ///
    /// # 口径（PLAN §5 的 3.3 硬指标就是它）
    ///
    /// 起点在 [`run`] 里**取在循环之前的那一刻** —— 不是「用户按下 `Esc`」，
    /// 因为置位与「循环看见它」之间隔着调用方的调度（`--search-probe` 用一次
    /// 50 µs 的 sleep 轮询，那一段不是引擎的延迟）。
    ///
    /// 终点是管线返回、`cancelled` 写进返回值。于是它量的是**引擎一侧**的延迟：
    /// 一次 `AtomicBool::load` + 当前这个窗口里剩下的那几十处命中。
    ///
    /// `None` = 这一轮没被取消（正常扫完）。
    pub cancel_us: Option<u64>,
}

/// 在 `list` 上跑一次项目搜索：遍历（遵守 `.gitignore`）+ 逐文件按行匹配。
///
/// # 它做的三件事，顺序不能反
///
/// ```text
/// ① traverse::walk 收集文件名（可取消、有进度、遵守 .gitignore）
/// ② 逐个文件：读前 MAX_BYTES_PER_FILE 字节 → 按行匹配 → publish（**流式**）
/// ③ finish（cancelled）
/// ```
///
/// # 为什么第 ① 步要「先收齐文件名」而不是边遍历边扫
///
/// 因为「首结果 < 1 s」的瓶颈**不是**遍历（20 万文件 ≈ 0.12 s，见 `--quickopen-probe`
/// 实测），而是读文件内容（20 万个文件 × 几 KB = 几百 MB）。先收齐名字之后，
/// 第 ② 步可以按「浅层优先」的顺序扫 —— 而那个顺序正是遍历器给的（[`traverse::walk`]
/// 是广度优先，`README.md` / `src/*.rs` 排在 `logs/` 前面）。**第一条命中因此几乎
/// 总在头几百个文件里出现**，而流式发布让它在那一瞬间就出现在界面上，不必等
/// 剩下的 19.9 万个文件。
///
/// # 为什么遍历收文件名时不收目录
///
/// `traverse::Options::want_dirs = false`：结果列表的每一行都是「文件里的某一行」，
/// 一条目录命中不存在。而遍历**仍然会进目录**（那个开关只跳过「收下它」）。
///
/// # `on_publish` 是什么
///
/// 「这一批结果到了」的通知。生产路径传的是「`PostMessageW` 一条 `WM_PDC_QUICK_READY`」
/// —— 主线程据此在**下一帧**就把命中画出来。基准传的是空闭包（它读的是 `list`
/// 本身的 `first_hit`）。
///
/// 它只在**第一处命中**与**结束**时被调（不是每批都调）：每批一条消息会让消息队列
/// 里堆几千条无用的唤醒，而「结果变了」这件事对界面只需要一个提示 —— 主线程下一次
/// 刷新时会看到全部。
pub fn run(
    list: &mut List,
    fs: &impl crate::filetree::DirReader,
    source: &impl crate::chain::TextSource,
    cancel: &AtomicBool,
    progress: &crate::traverse::Progress,
    on_publish: &mut impl FnMut(),
) -> ScanStats {
    run_with_options(
        list,
        fs,
        source,
        cancel,
        progress,
        on_publish,
        projectdocs_core::SearchOptions::default(),
        &crate::path_filters::PathFilters::default(),
    )
}

pub fn run_with_options(
    list: &mut List,
    fs: &impl crate::filetree::DirReader,
    source: &impl crate::chain::TextSource,
    cancel: &AtomicBool,
    progress: &crate::traverse::Progress,
    on_publish: &mut impl FnMut(),
    options: projectdocs_core::SearchOptions,
    filters: &crate::path_filters::PathFilters,
) -> ScanStats {
    let opts = crate::traverse::Options {
        // **`want_dirs = false`**：见本函数文档。
        want_dirs: false,
        // **P4**：项目搜索跟随设置 `tree.respect_gitignore`。
        respect_gitignore: crate::traverse::respect_gitignore(),
        ..crate::traverse::Options::quick_open()
    };
    let pattern = match Pattern::new(list.needle().as_bytes(), options) {
        Ok(p) => p,
        // 模式非法（空 / 含正则元字符）：不起扫描。状态由调用方在此之前就拦下
        // （与 `maybe_start_chain` 的 `Err(e)` 分支同一个处理）。这里给一个
        // **空且截断**的结果，界面会说「结果可能不全」而不是静默地「无匹配」。
        Err(_) => {
            list.truncated = true;
            list.finish(cancel.load(Ordering::Relaxed));
            on_publish();
            return ScanStats::default();
        }
    };
    let mut stats = ScanStats::default();
    let mut files_seen_budget = opts.max_entries;
    // **切片 E1**：逐个根扫（根的顺序 = 结果的分组顺序）。单根时循环只跑一次，
    // 与旧版逐字节相同；多根时 `.gitignore` / 黑名单 / 二进制 / 包含排除的口径
    // 全部沿用同一份 `opts` 与同一个 `Pattern`（每个根各读自己的 `.gitignore`，
    // 这正是「每根一套口径」的正确含义）。
    for (root_index, root) in list.roots().to_vec().into_iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            stats.cancelled = true;
            break;
        }
        if files_seen_budget == 0 {
            list.truncated = true;
            stats.truncated = true;
            break;
        }
        let mut root_opts = opts;
        root_opts.max_entries = files_seen_budget;
        let mut files: Vec<String> = Vec::new();
        let walk_stats =
            crate::traverse::walk(&root, fs, &root_opts, cancel, progress, &mut |rel, is_dir| {
                if !is_dir {
                    files.push(rel.to_string());
                }
            });
        files_seen_budget = files_seen_budget.saturating_sub(files.len());
        stats.files_seen += files.len() as u64;
        stats.cancelled |= walk_stats.cancelled;
        stats.truncated |= walk_stats.truncated;
        files.retain(|rel| filters.allows(Path::new(rel)));
        // **批次 3.3 的收敛点**：从这里往下不再有本模块自己的扫描循环。
        //
        // 管线（`projectdocs_core::scan_files`）做完了以前这个 `for` 循环做的**每一件
        // 事**：跳过谓词、`read_file`（唯一的 IO 出口，`chain::FILE_READS` 仍在它里面
        // 加一）、二进制判据、字节上限、命中封顶、取消、以及「按文件一批」地回调。
        // 本模块剩下的只有**翻译**：`FileHits` → [`Batch`] → [`List::publish_at`]。
        let scan_opts = projectdocs_core::FileScanOptions {
            max_bytes_per_file: MAX_BYTES_PER_FILE,
            // 上界是**整个结果集**共用的：第二个根不能把命中数翻倍。
            max_hits: MAX_MATCHES.saturating_sub(list.len()).max(1),
            stream: true,
            ..projectdocs_core::FileScanOptions::project()
        };
        let reader = crate::chain::Rooted::new(crate::chain::Root(&root), source);
        // 每一批**有命中**的文件经过 `hits` 那条通道多少字节 —— 页脚的「已扫 N 个
        // 文件」要它。用 `Cell` 而不是把 `list` 拆开：`publish` 要 `&mut self`，
        // 而「这一批读了多少字节」是收件人自己知道的事。
        let hit_files = std::cell::Cell::new((0u64, 0u64));
        let scan = projectdocs_core::scan_files(
            &reader,
            &files,
            &pattern,
            &scan_opts,
            // 黑名单 / 二进制扩展名的**第二道**判据（遍历器已经剪过一遍，这里让本函数
            // 对任何调用方都成立 —— 与 `chain::scan_text_cancellable` 同一个理由）。
            &|rel| {
                crate::chain::is_skipped(rel)
                    || crate::traverse::binary_ext(rel.rsplit('/').next().unwrap_or(rel))
            },
            cancel,
            &mut |batch| {
                // 一个文件一批（`stream = true`）。这一批就是 [`List::publish_at`] 要的
                // 形状：文件名一次、命中按行号排好。
                let hits: Vec<Hit> = batch
                    .lines
                    .iter()
                    .enumerate()
                    .map(|(i, line)| Hit {
                        line: *line,
                        offset: batch.offset_in_line(i).unwrap_or(0),
                    })
                    .collect();
                let (f, b) = hit_files.get();
                hit_files.set((f + 1, b + batch.bytes.len() as u64));
                let first = list.publish_at(
                    root_index,
                    Batch {
                        files: vec![batch.rel.to_string()],
                        matches: vec![hits],
                        matches_scanned: 1,
                        bytes: batch.bytes.len() as u64,
                        truncated: batch.capped,
                    },
                );
                if first {
                    // **首结果**：立刻通知主线程。这一行是「首结果 1 s 内出现在界面上」
                    // 的执行点 —— 它发生在第一个命中的文件被扫完的那一刻，而不是全仓库
                    // 扫完之后。
                    on_publish();
                }
            },
            &mut |_| {},
        );
        // **没有命中的文件**也要让进度往前走（否则页脚上的「已扫 N 个文件」会一直停在
        // 最后一个有命中的文件上）。它们不走 `hits` 那条通道，所以差额在这里补 ——
        // 这是本函数唯一一处「为了让进度准确而多发一批」，而它不产生任何命中。
        let (hit_f, hit_b) = hit_files.get();
        let miss_f = scan.files_read.saturating_sub(hit_f);
        let miss_b = scan.bytes.saturating_sub(hit_b);
        if miss_f > 0 || miss_b > 0 {
            list.publish_at(
                root_index,
                Batch {
                    matches_scanned: miss_f,
                    bytes: miss_b,
                    ..Default::default()
                },
            );
        }
        if scan.truncated {
            list.truncated = true;
        }
        stats.files_read += scan.files_read;
        stats.bytes += scan.bytes;
        stats.truncated |= scan.truncated;
        stats.cancelled |= scan.cancelled;
        if scan.cancel_us.is_some() {
            stats.cancel_us = scan.cancel_us;
        }
        if list.len() >= MAX_MATCHES {
            list.truncated = true;
            stats.truncated = true;
            break;
        }
    }
    stats.hits = list.len() as u64;
    stats.first_hit = list.first_hit();
    list.finish(stats.cancelled);
    stats.took = list.took().unwrap_or_default();
    on_publish();
    stats
}

// ══════════════════════════════════════════════════════════════════════
// 7. 测试
// ══════════════════════════════════════════════════════════════════════

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::atomic::AtomicBool;

    /// 一个可控的文件系统（与 `traverse` / `filetree` 的替身同形状）。
    ///
    /// 它**不碰**任何计数器：这正是「绘制路径只碰可见行」那条断言能有一个干净基线的
    /// 前提（与 `quickopen::tests::FakeScanner` 同一条纪律）。
    #[derive(Default)]
    pub(super) struct FakeFs {
        dirs: BTreeMap<String, Vec<(String, bool)>>,
    }

    impl FakeFs {
        pub(super) fn dir(mut self, rel: &str) -> Self {
            self.dirs.entry(rel.to_string()).or_default();
            self
        }
        pub(super) fn file(mut self, parent: &str, name: &str) -> Self {
            let v = self.dirs.entry(parent.to_string()).or_default();
            v.push((name.to_string(), false));
            v.sort_by(|a, b| a.0.cmp(&b.0));
            self
        }
    }

    impl crate::filetree::DirReader for FakeFs {
        fn read_dir(&self, path: &Path) -> std::io::Result<Vec<(String, bool)>> {
            // 与 `traverse::tests::FakeFs` **逐字相同**的一行：假根叫 `root`，
            // 去掉它剩下的就是相对路径（根是 `""`）。两份判据分叉会让
            // 「一个测试跑得通、另一个查不到文件」这种最难查的错出现。
            let s = path.to_string_lossy().replace('\\', "/");
            let rel = s.strip_prefix("root").unwrap_or("").trim_start_matches('/');
            Ok(self.dirs.get(rel).cloned().unwrap_or_default())
        }
    }

    /// 一个可控的「文件内容」源（与 `chain::tests` 的替身同形状）。
    #[derive(Default)]
    pub(super) struct FakeText {
        files: BTreeMap<String, Vec<u8>>,
    }

    impl FakeText {
        pub(super) fn with(mut self, rel: &str, body: &str) -> Self {
            self.files.insert(rel.to_string(), body.as_bytes().to_vec());
            self
        }
    }

    impl crate::chain::TextSource for FakeText {
        fn read(&self, path: &Path, max: usize) -> std::io::Result<Vec<u8>> {
            let s = path.to_string_lossy().replace('\\', "/");
            let rel = s.strip_prefix("root").unwrap_or("").trim_start_matches('/');
            match self.files.get(rel) {
                Some(b) => Ok(b[..b.len().min(max)].to_vec()),
                None => Err(std::io::Error::new(std::io::ErrorKind::NotFound, rel.to_string())),
            }
        }
    }

    pub(super) fn root() -> std::path::PathBuf {
        std::path::PathBuf::from("root")
    }

    // ══════════════════════════════════════════════════════════════════
    // **切片 E1**：多根结果（归属 / 绝对路径 / 行前缀 / 每个根都扫到）
    // ══════════════════════════════════════════════════════════════════

    /// 两处同名文件、两个根：结果集必须把它们当成两条独立的命中。
    #[test]
    fn hits_from_two_roots_keep_their_own_paths_and_row_prefixes() {
        let mut list = List::start_roots(
            vec![
                std::path::PathBuf::from("a"),
                std::path::PathBuf::from("b"),
            ],
            "TODO",
            Instant::now(),
        );
        assert!(list.is_multi_root());
        // 第二个根先发布：它必须落在 `root_of == 1` 上。
        list.publish_at(1, Batch {
            files: vec!["src/main.rs".into()],
            matches: vec![vec![Hit { line: 7, offset: 0 }]],
            matches_scanned: 1,
            bytes: 10,
            truncated: false,
        });
        list.publish_at(0, Batch {
            files: vec!["src/main.rs".into()],
            matches: vec![vec![Hit { line: 3, offset: 0 }]],
            matches_scanned: 1,
            bytes: 12,
            truncated: false,
        });
        assert_eq!(list.len(), 2, "两个根的同名文件是两处命中");
        assert_eq!(list.root_of(0), Some(1));
        assert_eq!(list.root_of(1), Some(0));
        assert_eq!(
            list.path_of(0),
            Some(std::path::PathBuf::from("b").join("src").join("main.rs")),
            "命中 0 的绝对路径必须拼第二个根"
        );
        assert_eq!(
            list.path_of(1),
            Some(std::path::PathBuf::from("a").join("src").join("main.rs"))
        );
        let rows = list.rows(0, 10, 60, &mut |abs, _| {
            // 预览回调拿到的也必须是**自己那个根**的绝对路径。
            assert!(abs.starts_with("a") || abs.starts_with("b"));
            String::from("preview")
        });
        assert_eq!(rows.len(), 2);
        assert!(rows[0].text().starts_with("b/src/main.rs:7:"), "{}", rows[0].text());
        assert!(rows[1].text().starts_with("a/src/main.rs:3:"), "{}", rows[1].text());
    }

    /// 项目搜索真的**扫每一个根**：两个根的文件都进结果，归属各自正确。
    #[test]
    fn a_scan_covers_every_root_and_attributes_each_hit() {
        let fs = FakeFs::default()
            .dir("a")
            .file("a", "same.txt")
            .file("a", "only-a.txt")
            .dir("b")
            .file("b", "same.txt")
            .file("b", "only-b.txt");
        let text = FakeText::default()
            .with("a/same.txt", "one TODO\n")
            .with("a/only-a.txt", "TODO a\n")
            .with("b/same.txt", "two TODO\n")
            .with("b/only-b.txt", "TODO b\n");
        let roots = vec![
            std::path::PathBuf::from("root").join("a"),
            std::path::PathBuf::from("root").join("b"),
        ];
        let mut list = List::start_roots(roots, "TODO", Instant::now());
        let never = AtomicBool::new(false);
        let stats = run_with_options(
            &mut list,
            &fs,
            &text,
            &never,
            &crate::traverse::Progress::new(),
            &mut || {},
            projectdocs_core::SearchOptions::default(),
            &crate::path_filters::PathFilters::default(),
        );
        assert_eq!(stats.hits, 4, "两个根共四处命中");
        assert_eq!(list.len(), 4);
        assert_eq!(list.state(), State::Done);
        let roots_of: Vec<usize> = (0..list.len())
            .map(|i| list.root_of(i).unwrap_or(usize::MAX))
            .collect();
        assert!(
            roots_of.contains(&0) && roots_of.contains(&1),
            "{roots_of:?}"
        );
        // 点击导航：两个 `same.txt` 各自指向自己根下的绝对路径。
        let paths: Vec<String> = (0..list.len())
            .map(|i| list.path_of(i).unwrap().display().to_string())
            .collect();
        assert!(paths.iter().any(|p| p.ends_with("a\\same.txt") || p.ends_with("a/same.txt")));
        assert!(paths.iter().any(|p| p.ends_with("b\\same.txt") || p.ends_with("b/same.txt")));
        let rows = list.rows(0, 10, 80, &mut |_, _| String::from("TODO"));
        assert!(rows.iter().any(|r| r.text().starts_with("a/same.txt:")));
        assert!(rows.iter().any(|r| r.text().starts_with("b/same.txt:")));
    }

    /// 单根仍是旧口径：`root_of` 恒 0、行前缀不带根名。
    #[test]
    fn a_single_root_list_keeps_the_old_row_format() {
        let mut list = List::start(root(), "TODO", Instant::now());
        list.publish(Batch {
            files: vec!["a.rs".into()],
            matches: vec![vec![Hit { line: 1, offset: 0 }]],
            matches_scanned: 1,
            bytes: 1,
            truncated: false,
        });
        assert!(!list.is_multi_root());
        assert_eq!(list.root_of(0), Some(0));
        let rows = list.rows(0, 10, 40, &mut |_, _| String::from("TODO"));
        assert!(rows[0].text().starts_with("a.rs:1:"), "{}", rows[0].text());
    }

    // ── 截断与列宽 ────────────────────────────────────────────────────

    /// ASCII 里按列截断 == 按字符截断。
    #[test]
    fn fit_columns_cuts_ascii_at_exactly_the_column_count() {
        // 10 个字符要放进 4 列：`…` 占 1 列，所以正文只放 3 个字符。
        let (s, t) = fit_columns("abcdefghij", 4);
        assert_eq!(s, "abc…");
        assert!(t);
        // 恰好放得下：原样返回，**不**吃掉一个字符。
        let (s, t) = fit_columns("abcd", 4);
        assert_eq!(s, "abcd");
        assert!(!t);
        let (s, t) = fit_columns("abc", 10);
        assert_eq!(s, "abc");
        assert!(!t);
        // 0 列：什么都没有（连 `…` 都放不下）。
        let (s, t) = fit_columns("abc", 0);
        assert_eq!(s, "");
        assert!(t);
    }

    /// **CJK 宽度**：一个汉字占 2 列，所以 10 列的格子里放得下 4 个汉字 + `…`。
    ///
    /// 红法：把 `char_width` 换成 `1`（按字符数截断）—— 那时会得到 9 个汉字，
    /// 而那一行在屏幕上会撑到两倍宽。
    #[test]
    fn fit_columns_counts_cjk_as_two_columns() {
        let (s, t) = fit_columns("一二三四五六七八九十", 10);
        // `…` 占 1 列 ⇒ 正文 9 列 ⇒ `一二三四`（8 列）+ `…` = 9 列；第五个汉字会到 10 列，
        // 而 10 + 1（省略号）= 11 > 10 —— 所以它放不下。
        assert_eq!(s, "一二三四…", "10 列里只放得下 4 个汉字 + 省略号");
        assert!(t);
        // 恰好放得下时不加省略号。
        let (s, t) = fit_columns("一二三四五", 10);
        assert_eq!(s, "一二三四五");
        assert!(!t);
    }

    /// 一个宽字符**不许**被切成半个（那会画成替换符号），也不许被硬塞进半列。
    #[test]
    fn fit_columns_never_splits_a_wide_character() {
        // 5 列：`…` 占 1 ⇒ 正文 4 列 ⇒ `一二`（4 列）+ `…` = 5 列。**不能**是
        // `一二` 之后跟着半个汉字，也不能是 `一` + `…`（那白白浪费 2 列）。
        let (s, _) = fit_columns("一二三", 5);
        assert_eq!(s, "一二…");
        // 7 列：正文 6 列 ⇒ 三个汉字正好放得下（6 列），再补 `…` = 7 列，正好放满。
        let (s, t) = fit_columns("一二三四", 7);
        assert_eq!(s, "一二三…");
        assert!(t);
        // **4 列里的两个汉字**：整串正好 4 列，放得下 —— 那就不该出现省略号
        // （「恰好放满」与「差一列」必须给出不同结果，见 `fit_columns` 的文档）。
        let (s, _) = fit_columns("一二", 4);
        assert_eq!(s, "一二");
        // **3 列里的两个汉字**：放不下。`…` 要 1 列 ⇒ 正文预算 2 列 ⇒ `一`（2 列）。
        let (s, _) = fit_columns("一二", 3);
        assert_eq!(s, "一…");
        // 全局恒等式：截断结果的列宽**永远不超过**给定的列数，且永不含替换符号。
        for text in ["一二三四五六七八九十", "中文字符混合abc", "ab中cd文ef"] {
            for cols in 0..12usize {
                let (s, _) = fit_columns(text, cols);
                assert!(
                    columns(&s) <= cols,
                    "{text:?} 截到 {cols} 列时得到 {s:?}（{} 列）",
                    columns(&s)
                );
                assert!(s.chars().all(|c| c != '\u{FFFD}'));
            }
        }
        // 宽字符的**中间**永远不该是截断点：把整串切开也拼不出半个汉字。
        let (s, _) = fit_columns("中文字符", 5);
        assert!(s.ends_with('…'));
        assert_eq!(s.trim_end_matches('…').chars().count(), 2, "5 列 = 两个汉字 + …");
    }

    // ── 虚拟化：只碰可见那几十行 ──────────────────────────────────────

    /// 造一个有 `n` 条命中、`files` 个文件的列表（不走扫描，纯内存）。
    fn list_with(n: usize, files: usize) -> List {
        let mut list = List::start(root(), "TODO", Instant::now());
        let per = n.div_ceil(files.max(1));
        let mut left = n;
        for f in 0..files {
            let take = left.min(per);
            if take == 0 {
                break;
            }
            left -= take;
            let hits: Vec<Hit> = (0..take)
                .map(|i| Hit {
                    line: i as u64 + 1,
                    offset: 0,
                })
                .collect();
            list.publish(Batch {
                files: vec![format!("f{f}.rs")],
                matches: vec![hits],
                matches_scanned: 1,
                bytes: 10,
                truncated: false,
            });
        }
        list
    }

    /// `rows` 只返回一屏，且回来的正好是 `first..first+max` 那一段。
    #[test]
    fn rows_only_walks_the_visible_slice() {
        let list = list_with(5000, 50);
        assert_eq!(list.len(), 5000);
        let rows = list.rows(100, 30, 40, &mut |_, _| String::from("x"));
        assert_eq!(rows.len(), 30, "一屏三十行就是三十行");
        assert_eq!(rows[0].index, 100);
        assert_eq!(rows[29].index, 129);
    }

    /// **只画可见行**的硬断言：5 万个结果、取 30 行，格式化次数必须**恰好 30**。
    ///
    /// 红法（两条，都试过会红）：
    /// - 把 `skip(first)` 挪到 `map` 之后 → 增量变成 50000；
    /// - 把 `take(max)` 挪到 `map` 之后 → 增量变成 49900（`skip` 之后还剩多少就格式化多少）。
    #[test]
    fn rows_touches_only_the_visible_slice() {
        let list = list_with(50_000, 200);
        assert_eq!(list.len(), 50_000);
        let before = rows_built();
        let rows = list.rows(1000, 30, 40, &mut |_, _| String::from("x"));
        let delta = rows_built() - before;
        assert_eq!(rows.len(), 30);
        assert_eq!(
            delta, 30,
            "5 万个结果里只该格式化一屏 30 行，实测格式化了 {delta} 行"
        );
    }

    /// "只画可见行" 的补集：**空列表**时只格式化占位那一行。
    #[test]
    fn rows_of_an_empty_list_build_exactly_one_placeholder_row() {
        let list = List::start(root(), "zzz", Instant::now());
        let before = rows_built();
        let rows = list.rows(0, 30, 40, &mut |_, _| String::from("x"));
        assert_eq!(rows.len(), 1);
        // 占位行**不**经过 `Row::new`（它没有路径与行号，也没有命中区间），所以
        // 计数增量是 **0** —— 这一点同样重要：它证明「虚拟化」那条断言数的是
        // **结果行**，不会被一个占位行污染。
        assert_eq!(rows_built(), before, "占位行不该算作一条结果行");
        assert_eq!(rows[0].text(), "正在搜索…");
        assert_eq!(rows[0].index, usize::MAX);
        assert_eq!(rows_to_count(&list), 1, "空列表也要给占位留一行");
    }

    /// 一行的字是 `路径:行号: 预览`，且整行不超过给定列数。
    #[test]
    fn a_row_reads_path_line_then_preview_and_fits_the_columns() {
        let mut list = List::start(root(), "TODO", Instant::now());
        list.publish(Batch {
            files: vec!["src/main.rs".into()],
            matches: vec![vec![Hit {
                line: 42,
                offset: 4,
            }]],
            matches_scanned: 1,
            bytes: 10,
            truncated: false,
        });
        let rows = list.rows(0, 10, 30, &mut |_, _| {
            preview_of(b"// ... TODO: fix", 7, 4)
        });
        assert_eq!(rows.len(), 1);
        let text = rows[0].text();
        assert!(text.starts_with("src/main.rs:42: "), "实测：{text}");
        assert!(text.contains("TODO"), "预览要带上命中本身：{text}");
        assert!(
            columns(text) <= 30,
            "整行 {} 列，超过给定的 30 列：{text}",
            columns(text)
        );
        // 命中列区间落在整行里，且那一段正是 `TODO`。
        let (a, b) = rows[0].hit_cols().expect("命中区间");
        assert!(b <= columns(text));
        assert_eq!(b - a, 4, "`TODO` 是 4 列");
    }

    /// **P4**：上下文行把每处命中摊成 `2c+1` 行；第 1 行命中的上方占一个空行。
    #[test]
    fn context_lines_expand_rows_around_each_hit() {
        struct Guard(usize);
        impl Drop for Guard {
            fn drop(&mut self) {
                super::set_context_lines(self.0);
            }
        }
        let _g = Guard(super::context_lines());
        super::set_context_lines(0);
        let mut list = List::start(root(), "TODO", Instant::now());
        list.publish(Batch {
            files: vec!["a.rs".into()],
            matches: vec![vec![
                Hit { line: 5, offset: 0 },
                Hit { line: 9, offset: 0 },
            ]],
            matches_scanned: 1,
            bytes: 1,
            truncated: false,
        });
        assert_eq!(super::rows_to_count(&list), 2, "缺省只显示命中行");
        assert!(list.rows(0, 2, 40, &mut |_, _| String::new())[0]
            .text()
            .starts_with("a.rs:5:"));

        super::set_context_lines(1);
        assert_eq!(super::rows_to_count(&list), 6, "每处命中 3 行");
        let rows = list.rows(0, 6, 40, &mut |_, line| format!("L{line}"));
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0].text(), "a.rs:4: L4", "命中行上方一行");
        assert_eq!(rows[1].text(), "a.rs:5: L5");
        assert_eq!(rows[2].text(), "a.rs:6: L6");
        assert_eq!(rows[3].text(), "a.rs:8: L8", "第二处命中的上方一行");
        assert_eq!(rows[4].text(), "a.rs:9: L9");
        assert_eq!(rows[5].text(), "a.rs:10: L10");
        assert_eq!(rows[0].index(), rows[1].index(), "上下文行跳到同一处命中");
        assert_ne!(rows[0].index(), rows[3].index());
        // 导航同样按虚拟行换算：上下两行上下文都跳回命中行本身。
        let n0 = list.navigation(0).expect("第 0 行可导航");
        let n1 = list.navigation(1).expect("命中行可导航");
        let n2 = list.navigation(2).expect("下方上下文可导航");
        assert_eq!(n0.line, n1.line);
        assert_eq!(n2.line, n1.line);
        assert_ne!(list.navigation(3).unwrap().line, n1.line, "下一处的行号不同");

        // 命中在第 1 行：上方没有上下文，但仍占一个空行（行数与计数同源）。
        let mut list = List::start(root(), "TODO", Instant::now());
        list.publish(Batch {
            files: vec!["b.rs".into()],
            matches: vec![vec![Hit { line: 1, offset: 0 }]],
            matches_scanned: 1,
            bytes: 1,
            truncated: false,
        });
        let rows = list.rows(0, 3, 40, &mut |_, line| format!("L{line}"));
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].text(), "", "第 1 行上方没有上下文");
        assert_eq!(rows[1].text(), "b.rs:1: L1");
        assert_eq!(rows[2].text(), "b.rs:2: L2");
    }
    /// **窄到放不下前缀**时行仍然可读（画的是 `路径:行号` 的截断）。
    #[test]
    fn a_row_narrower_than_its_prefix_still_says_which_file() {
        let mut list = List::start(root(), "TODO", Instant::now());
        list.publish(Batch {
            files: vec!["a/very/deep/path/main.rs".into()],
            matches: vec![vec![Hit {
                line: 7,
                offset: 0,
            }]],
            matches_scanned: 1,
            bytes: 1,
            truncated: false,
        });
        let rows = list.rows(0, 10, 8, &mut |_, _| String::from("TODO"));
        assert_eq!(rows.len(), 1);
        assert!(rows[0].text().starts_with("a/very/"), "实测 {:?}", rows[0].text());
        assert!(columns(rows[0].text()) <= 8);
        assert_eq!(rows[0].hit_cols(), None, "预览整段被截掉了，就没有命中区间");
    }

    // ── 三种状态 ──────────────────────────────────────────────────────

    /// 搜索中（还没有命中）：占位是「正在搜索…」，且 `is_running`。
    #[test]
    fn searching_state_says_it_is_searching_not_empty() {
        let list = List::start(root(), "TODO", Instant::now());
        assert_eq!(list.state(), State::Searching);
        assert_eq!(list.state().placeholder(), Some("正在搜索…"));
        assert_eq!(list.state().footer(), None);
        assert_eq!(rows_to_count(&list), 1, "空列表要给占位留一行");
    }

    /// 流式：有命中之后状态变 `Streaming`，页脚说「仍在搜索」。
    #[test]
    fn streaming_state_shows_hits_and_says_it_is_still_running() {
        let list = list_with(1, 1);
        assert_eq!(list.state(), State::Streaming);
        assert_eq!(list.state().placeholder(), None, "有命中了就不再是空");
        assert_eq!(list.state().footer(), Some("…仍在搜索"));
        assert_eq!(rows_to_count(&list), 1);
    }

    /// 已取消：两种（有命中 / 无命中）各有自己的文案，且**都不说**「无匹配」。
    #[test]
    fn cancelled_state_is_never_drawn_like_an_empty_result() {
        let mut empty = List::start(root(), "TODO", Instant::now());
        empty.cancel();
        assert_eq!(empty.state(), State::CancelledEmpty);
        assert_eq!(empty.state().placeholder(), Some("已取消，没有找到"));
        assert!(empty.is_truncated(), "取消 = 结果不全（那一行灰字要说出来）");

        let mut some = list_with(3, 1);
        some.cancel();
        assert_eq!(some.state(), State::Cancelled);
        assert_eq!(some.state().footer(), Some("已取消 —— 结果可能不全"));
        assert_eq!(some.state().placeholder(), None);
    }

    /// 扫完：有命中 / 无命中，页脚都不画。
    #[test]
    fn done_and_empty_states_are_distinct_and_have_no_footer() {
        let mut empty = List::start(root(), "zzz", Instant::now());
        empty.finish(false);
        assert_eq!(empty.state(), State::Empty);
        assert_eq!(empty.state().placeholder(), Some("没有找到"));
        assert_eq!(empty.state().footer(), None);

        let mut some = list_with(2, 1);
        some.finish(false);
        assert_eq!(some.state(), State::Done);
        assert_eq!(some.state().footer(), None);
        assert_eq!(some.state().placeholder(), None);
    }

    // ── 布局与命中 ────────────────────────────────────────────────────

    /// `preview_from_doc` 与 `preview_of` 同一条口径；它只是「先从已经打开的文档
    /// 取那一行」的包装。这条测试同时钉住「结果集里是 1 基行号、`Document` 是
    /// 0 基」这个换算 —— 那是点击导航最容易偏一行的地方。
    #[test]
    fn preview_from_doc_reads_the_requested_one_based_line() {
        // 用一个**真实的临时文件**（项目的测试文件一律落在仓库内，见 `testutil`）——
        // 不自己拼 `Document`：那会多出一条「从字节建文档」的路，而这条测试问的是「行号怎么换算」。
        let file = projectdocs_testutil::TempPath::with_name(
            "shell/results",
            "preview-from-doc",
            b"line one\n// TODO: here\nline three\n",
        );
        let mut doc = projectdocs_core::Document::open(file.path()).expect("打开测试文件");
        let p = preview_from_doc(&mut doc, 2, Some((3, 4)));
        assert!(p.contains(&format!("{HIT_OPEN}TODO{HIT_CLOSE}")), "实测 {p:?}");
        // 行号越界：空串 —— 不是 panic，也不是别的行。
        assert_eq!(preview_from_doc(&mut doc, 99, None), "");
    }

    /// 宽度为 0 时**不画**（`panel` 是 `None`）—— 与 `TreeLayout::default()` 同一条
    /// 语义：关掉 / 极窄窗口时面板不存在，于是 `paint` 里那一个 `if let` 直接跳过。
    #[test]
    fn a_zero_width_layout_has_no_panel() {
        let l = layout(800, 34, 20, 0, 100, 0, 20, 20);
        assert!(!l.is_visible());
        assert!(l.rows.is_empty());
        assert_eq!(l.row_at(1, 1), None);
        let l = layout(800, 34, 20, 360, 100, 0, 20, 20);
        assert!(l.is_visible());
    }

    /// 一屏只给放得下的那些行分配矩形（5 万条结果也只给三十来个矩形）。
    #[test]
    fn layout_only_gives_rects_to_the_rows_that_fit() {
        let l = layout(800, 34, 20, 360, 50_000, 0, 20, 20);
        // (800 - 34 - 20 - 20) / 20 = 36 行。
        assert_eq!(l.rows.len(), 36, "实测给了 {} 个矩形", l.rows.len());
        assert_eq!(l.first_row, 0);
        assert!(l.footer.is_some());
        assert_eq!(l.footer.unwrap().bottom, 800 - 34);
    }

    /// 命中测试与绘制用**同一个** `first_row` —— 点第 i 行拿到 `first + i`。
    #[test]
    fn layout_hit_test_returns_the_absolute_result_index() {
        let l = layout(400, 0, 0, 300, 1000, 500, 20, 0);
        assert_eq!(l.rows.len(), 20);
        let r = l.rows[3];
        assert_eq!(l.row_at(r.left + 1, r.top + 1), Some(503));
        assert_eq!(l.row_at(-1, -1), None, "面板外什么都不命中");
    }

    /// 点页脚**不**打开任何结果（页脚是说明，不是一条命中）。
    #[test]
    fn clicking_the_footer_hits_nothing() {
        let l = layout(200, 0, 0, 300, 3, 0, 20, 20);
        let f = l.footer.expect("页脚");
        assert_eq!(l.row_at(f.left + 1, f.top + 1), None);
    }

    /// 面板宽度随客户区夹紧（窄窗口不许把正文挤没）。
    #[test]
    fn panel_width_never_takes_more_than_half_the_client() {
        assert_eq!(panel_width(2000, 1.0), PANEL_WIDTH);
        // 400 px 的窗口：一半是 200，比 MIN(160) 大，所以 200。
        assert_eq!(panel_width(400, 1.0), 200);
        // 200 px 的窗口：一半是 100 < MIN，夹到 MIN（160），但仍不超过客户区。
        assert_eq!(panel_width(200, 1.0), 160);
        assert_eq!(panel_width(100, 1.0), 100);
    }

    // ── 解析与预览 ────────────────────────────────────────────────────

    /// 命中位置能换算成列区间（CJK 前缀按 2 列算）。
    #[test]
    fn hit_columns_account_for_wide_characters_before_the_hit() {
        let mut list = List::start(root(), "TODO", Instant::now());
        // `中文 TODO` —— `TODO` 在字节 7 上，列 5 上（两个汉字 = 4 列 + 一个空格）。
        list.publish(Batch {
            files: vec!["a.rs".into()],
            matches: vec![vec![Hit {
                line: 1,
                offset: 7,
            }]],
            matches_scanned: 1,
            bytes: 1,
            truncated: false,
        });
        assert_eq!(list.hit_columns(0, "中文 TODO"), Some((5, 9)));
    }

    /// 预览以命中为中心：左侧最多 12 列，命中的两侧有哨兵。
    #[test]
    fn preview_keeps_context_around_the_hit_and_marks_it() {
        let line = b"0123456789012345678901234567890 TODO tail";
        let p = preview_of(line, 32, 4);
        assert!(p.contains(&format!("{HIT_OPEN}TODO{HIT_CLOSE}")), "实测 {p:?}");
        let plain = plain_preview(&p);
        assert!(plain.starts_with('…'), "左侧上下文被截断时要留省略号：{plain:?}");
        assert!(plain.ends_with("tail"));
    }

    /// `preview_of` 去掉 CRLF 的行尾 `\r`。
    #[test]
    fn preview_strips_the_carriage_return() {
        let p = preview_of(b"x TODO y\r", 2, 4);
        assert!(!p.contains('\r'), "实测 {p:?}");
        assert!(plain_preview(&p).ends_with('y'));
    }

    // ── 扫描：流式 + 三种结局 ──────────────────────────────────────────

    fn fs_with_two_files() -> FakeFs {
        FakeFs::default()
            .dir("")
            .file("", "a.rs")
            .file("", "b.rs")
            .dir("sub")
            .file("sub", "c.rs")
    }

    /// 三个文件 × 三处命中（`a.rs` 两处、`sub/c.rs` 一处）。
    ///
    /// # 为什么把两处命中放进 `a.rs`
    ///
    /// 「同一个文件的多处命中」与「多个文件各一处」是两条不同的路径（前者测
    /// [`List::publish`] 的去重，后者测它给每个文件分配一个下标）。一个文件两处
    /// 命中的形状最容易把「命中条数」与「文件数」混为一谈，所以它必须在场。
    ///
    /// `b.rs` 里那个 `NOTHING HERE` 是**反例**（不含 `TODO`），它保证「每个文件都
    /// 命中」不是这个替身的性质。
    fn text_with_hits() -> FakeText {
        FakeText::default()
            .with("a.rs", "// TODO: one\nline2\n\t// TODO: two\n")
            .with("b.rs", "NOTHING HERE\n")
            .with("sub/c.rs", "x\n\ny TODO: three\n")
    }

    /// 流式：**第一条命中一出现** `first_hit` 就有值，且此时列表还没扫完。
    ///
    /// 红法：把 `publish` 里的 `first_hit` 挪到 `finish` —— 那时它等于「全仓库扫完」，
    /// 而「首结果 < 1 s」这句话就变成了「全部扫完 < 1 s」（一条更严但**不是同一个问题**
    /// 的断言，正是 `search --expect-hit` 那个教训的形状）。
    #[test]
    fn the_first_hit_is_timed_when_it_arrives_not_when_the_scan_ends() {
        let fs = fs_with_two_files();
        let text = text_with_hits();
        let mut list = List::start(root(), "TODO", Instant::now());
        let cancel = AtomicBool::new(false);
        let progress = crate::traverse::Progress::new();
        let mut published = 0;
        let stats = run(&mut list, &fs, &text, &cancel, &progress, &mut || published += 1);
        assert!(stats.hits >= 2, "实测命中 {}", stats.hits);
        assert!(list.first_hit().is_some(), "首结果必须被记下来");
        assert!(list.took().is_some(), "总耗时也要记");
        assert!(
            list.first_hit().unwrap() <= list.took().unwrap(),
            "首结果不可能晚于总耗时"
        );
        assert_eq!(list.state(), State::Done);
        // 通知至少两次：首结果一次、结束一次。
        assert!(published >= 2, "实测通知 {published} 次");
    }

    /// 一处命中的导航信息完整：路径、1 基行号、以及那一行里 `TODO` 的字节偏移。
    #[test]
    fn every_hit_carries_what_click_navigation_needs() {
        let fs = fs_with_two_files();
        let text = text_with_hits();
        let mut list = List::start(root(), "TODO", Instant::now());
        let cancel = AtomicBool::new(false);
        let progress = crate::traverse::Progress::new();
        run(&mut list, &fs, &text, &cancel, &progress, &mut || {});
        assert!(list.len() >= 2, "实测命中 {}", list.len());
        // 第一条：`a.rs` 的第 1 行（1 基）。预览里的偏移指向行内的 `TODO`。
        let first = list.first_hit_file().expect("第一个命中的文件");
        assert_eq!(first, "a.rs", "广度优先 + 名字序：a.rs 在最前");
        assert_eq!(list.line_of(0), Some(1));
        assert_eq!(
            list.path_of(0),
            Some(std::path::PathBuf::from("root").join("a.rs"))
        );
        // 命中的列区间（`// TODO` 里 `TODO` 从第 3 列起）。
        assert_eq!(list.hit_columns(0, "// TODO: one"), Some((3, 7)));
    }

    /// 无命中：状态是 `Empty`，而**不是** `Searching`（否则界面永远「正在搜索」）。
    #[test]
    fn a_scan_without_hits_ends_in_the_empty_state() {
        let fs = fs_with_two_files();
        let text = FakeText::default()
            .with("a.rs", "aaa\n")
            .with("b.rs", "bbb\n")
            .with("sub/c.rs", "ccc\n");
        let mut list = List::start(root(), "TODO", Instant::now());
        let cancel = AtomicBool::new(false);
        let progress = crate::traverse::Progress::new();
        let stats = run(&mut list, &fs, &text, &cancel, &progress, &mut || {});
        assert_eq!(list.state(), State::Empty);
        assert_eq!(stats.hits, 0);
        assert!(list.first_hit().is_none());
        assert!(stats.files_read >= 1, "真的读过文件（不是「没扫」）");
    }

    /// 取消：已经找到的**保留**，状态是 `Cancelled`，且如实标「不全」。
    #[test]
    fn cancelling_keeps_what_was_found_and_says_it_is_incomplete() {
        let fs = fs_with_two_files();
        let text = text_with_hits();
        let mut list = List::start(root(), "TODO", Instant::now());
        // 一开始就置取消：`run` 在第一个文件之前就停。
        let cancel = AtomicBool::new(true);
        let progress = crate::traverse::Progress::new();
        let stats = run(&mut list, &fs, &text, &cancel, &progress, &mut || {});
        assert!(stats.cancelled);
        assert_eq!(list.state(), State::CancelledEmpty);
        assert_eq!(list.len(), 0);
        // 取消 = 结果不全（`List::cancel` 与 `finish` 都置这一位；界面据此说
        // 「已取消 —— 结果可能不全」而不是「没有找到」）。
        list.cancel();
        assert!(list.is_truncated());
        assert_eq!(list.state().placeholder(), Some("已取消，没有找到"));
    }

    /// **在扫描中途取消**：已经找到的命中保留下来，状态是 `Cancelled`（不是空）。
    ///
    /// 与上一条的区别是「取消得太晚，已经有命中了」—— 那时界面必须画结果 + 一行
    /// 「已取消，可能不全」，而不是把结果丢掉。
    #[test]
    fn cancelling_after_some_hits_keeps_them_and_marks_the_list_incomplete() {
        let fs = fs_with_two_files();
        let text = text_with_hits();
        let mut list = List::start(root(), "TODO", Instant::now());
        // 先扫一轮（不取消），拿到结果；再模拟「用户在扫描中按了 Esc」。
        let never = AtomicBool::new(false);
        let progress = crate::traverse::Progress::new();
        run(&mut list, &fs, &text, &never, &progress, &mut || {});
        let found = list.len();
        assert!(found >= 2, "先要有命中，实测 {found}");
        list.cancel();
        assert_eq!(list.state(), State::Cancelled);
        assert!(list.is_truncated());
        assert_eq!(list.len(), found, "取消**不**丢已经找到的结果");
        assert_eq!(list.state().footer(), Some("已取消 —— 结果可能不全"));
    }

    /// 大小写折叠与 `Ctrl+F` 同一口径（`Pattern` 的默认选项）。
    #[test]
    fn the_scan_folds_ascii_case_like_ctrl_f() {
        let fs = FakeFs::default().dir("").file("", "a.rs");
        let text = FakeText::default().with("a.rs", "todo\nToDo\nTODO\n");
        let mut list = List::start(root(), "TODO", Instant::now());
        let cancel = AtomicBool::new(false);
        let progress = crate::traverse::Progress::new();
        let stats = run(&mut list, &fs, &text, &cancel, &progress, &mut || {});
        assert_eq!(stats.hits, 3, "三行都是同一处词的三种写法");
    }

    /// 二进制文件跳过（含 NUL）。
    #[test]
    fn binary_files_are_skipped() {
        let fs = FakeFs::default().dir("").file("", "a.bin");
        let text = FakeText::default().with("a.bin", "TODO\0\0\0");
        let mut list = List::start(root(), "TODO", Instant::now());
        let cancel = AtomicBool::new(false);
        let progress = crate::traverse::Progress::new();
        let stats = run(&mut list, &fs, &text, &cancel, &progress, &mut || {});
        // 扩展名 `.bin` 不在二进制扩展名表里（表里是 .png/.exe/…），所以它被读了 ——
        // 而 `looks_binary` 在读到 NUL 之后把它剔掉。
        assert_eq!(stats.hits, 0);
        assert_eq!(list.state(), State::Empty);
    }

    // ── 点击导航：跳哪儿 + 选中什么 ────────────────────────────────────

    /// 一条结果的导航信息：绝对路径 + **0 基**行号 + 命中在行内的字节区间。
    ///
    /// 「1 基 → 0 基」这一环走的是 `chain::line_index`（与 `Ctrl+G` / `文件:行`
    /// 同一个函数），所以这里断言的是「它与那个函数逐字一致」，而不是「减一了」。
    #[test]
    fn navigation_turns_a_hit_into_a_zero_based_jump_with_a_selection() {
        let fs = FakeFs::default().dir("").file("", "a.rs");
        let text = FakeText::default().with("a.rs", "1\n2\n  // TODO: x\n");
        let mut list = List::start(root(), "TODO", Instant::now());
        let cancel = AtomicBool::new(false);
        let progress = crate::traverse::Progress::new();
        run(&mut list, &fs, &text, &cancel, &progress, &mut || {});
        let nav = list.navigation(0).expect("第 0 条可导航");
        assert_eq!(nav.path, root().join("a.rs"));
        assert_eq!(nav.line, 2, "第 3 行（1 基）→ 2（0 基）");
        assert_eq!(nav.offset, 5, "`  // TODO` 里 `TODO` 从第 5 个字节起");
        assert_eq!(nav.needle_len, 4);
        // 选区：行首偏移 100、行长 20 ⇒ 100+5 .. 100+9。
        assert_eq!(nav.selection(100, 20), (105, 109));
    }

    /// 选区被夹在**那一行之内**：命中偏移越界（行被改短了）时不拖到下一行。
    ///
    /// 红法：把 `selection` 里的两个 `min` 去掉 —— 那时跨过行尾的选区会把下一行的
    /// 内容也选进来（`Ctrl+C` 会多带一段别的行）。
    #[test]
    fn navigation_selection_is_clamped_to_the_line() {
        let nav = Nav {
            path: root().join("a.rs"),
            line: 0,
            offset: 40,
            needle_len: 4,
        };
        // 行只有 10 个字节：起点夹到行尾（10），终点也夹到行尾。
        assert_eq!(nav.selection(0, 10), (10, 10));
        // 起点在行内、终点越界：终点夹到行尾。
        assert_eq!(nav.selection(0, 42), (40, 42));
    }

    /// 结果集里没有的条目 → `None`（点击坐标来自上一帧时的安全出口）。
    #[test]
    fn navigation_of_a_stale_index_is_none() {
        let list = List::start(root(), "TODO", Instant::now());
        assert!(list.navigation(0).is_none());
    }

    /// 命中的行号是**1 基**，且 `chain::line_index` 把它变成 0 基（点击导航要那个）。
    #[test]
    fn hit_lines_are_one_based_and_convert_to_a_zero_based_jump() {
        let fs = FakeFs::default().dir("").file("", "a.rs");
        let text = FakeText::default().with("a.rs", "1\n2\n3\nTODO\n");
        let mut list = List::start(root(), "TODO", Instant::now());
        let cancel = AtomicBool::new(false);
        let progress = crate::traverse::Progress::new();
        run(&mut list, &fs, &text, &cancel, &progress, &mut || {});
        assert_eq!(list.line_of(0), Some(4));
        assert_eq!(crate::chain::line_index(list.line_of(0).unwrap()), 3);
    }
}


#[cfg(test)]
mod option_tests {
    use super::*;
    use super::tests::{root, FakeFs, FakeText};

    #[test]
    fn path_filters_and_match_options_reach_the_real_scan() {
        let fs = FakeFs::default()
            .dir("")
            .file("", "a.rs")
            .file("", "b.js")
            .dir("sub")
            .file("sub", "c.rs");
        let text = FakeText::default()
            .with("a.rs", "TODO\nTODOO\ntodo\n")
            .with("b.js", "TODO\n")
            .with("sub/c.rs", "TODO\n");
        let filters = crate::path_filters::PathFilters::parse("*.rs", "sub/**").unwrap();
        let mut list = List::start(root(), "TODO", Instant::now());
        let stats = run_with_options(
            &mut list,
            &fs,
            &text,
            &AtomicBool::new(false),
            &crate::traverse::Progress::new(),
            &mut || {},
            projectdocs_core::SearchOptions::exact(),
            &filters,
        );
        assert_eq!(list.len(), 1, "只接受 a.rs 里的精确全词大写命中");
        assert_eq!(stats.files_read, 1, "被排除的文件不应读取内容");
        assert_eq!(list.first_hit_file(), Some("a.rs"));
    }

    #[test]
    fn regex_option_reaches_the_real_scan() {
        let fs = FakeFs::default().dir("").file("", "a.rs");
        let text = FakeText::default().with("a.rs", "TDO\nTODO\n");
        let mut list = List::start(root(), "T.DO", Instant::now());
        run_with_options(
            &mut list,
            &fs,
            &text,
            &AtomicBool::new(false),
            &crate::traverse::Progress::new(),
            &mut || {},
            projectdocs_core::SearchOptions::regex(),
            &crate::path_filters::PathFilters::default(),
        );
        assert_eq!(list.len(), 1);
    }
}
