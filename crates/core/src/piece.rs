//! 文档的**片段序列**：一棵以「不可变来源的区间引用」为元素的平衡树。
//!
//! # 为什么是树（SPEC §5.1 / §6.2）
//!
//! SPEC §5.1 把「为什么选片段树而不是连续缓冲/绳索」讲透了：只有「引用不可变来源」
//! 才能让**打开是 O(1)** —— 打开时整棵树只有 1 个片段，指向整个原文件。
//!
//! R1 的实现是 `Vec<Piece>` + 前缀和数组，够用，因为那时片段数**恒为 1**。
//! 编辑一开工，这个形状就不够用了：`Vec` 版本每按一次键都要把插入点之后所有片段的
//! 前缀和重写一遍。
//!
//! # 形状：按节点数平衡的二叉搜索树
//!
//! 每个节点缓存**左子树的两个汇总**，这是两类查询都能 O(log n) 的前提：
//!
//! | 汇总 | 类型 | 用途 |
//! |---|---|---|
//! | `sub_bytes` | `u64` | 文档偏移 → 片段 |
//! | `sub_lines` | `u64` | 行号 → 文档偏移（P3 起用） |
//!
//! 存「左子树」而不是「整棵子树」的汇总，是为了让 [`Node::total_bytes`] 一次算完：
//! `sub_bytes + 自身 + 右子树`。
//!
//! # 平衡：**重建**，不是旋转（这条必须看）
//!
//! [`PieceTree::insert_at`] 与 [`PieceTree::remove_range`] 走的都是同一条路：
//!
//! ```text
//! 收集全部片段 → 改那一条序列 → normalize_pieces → build_balanced（中点递归）
//! ```
//!
//! 因此**每次结构性变更是 O(k)**（k = 当前片段数），不是 O(log n)。
//!
//! 这是本阶段（P1）**已知且经过测量的取舍**，不是疏忽：
//!
//! - k 与**文件大小无关**（1 GiB 文件打开后 k = 1）。所以「打开/读取与文件大小无关」
//!   这条核心主张完全不受影响 —— `benches/open` 复跑仍是 183 µs；
//! - 中点递归建出的树天然满足「左右子树节点数最多差 1」，树高 `⌈log₂(k+1)⌉`，
//!   由 [`PieceTree::check_invariants`] 逐节点验；
//! - 正确性只依赖一个循环。本模块尝试过「就地拆分 + 局部删 + 旋转」的增量写法，
//!   在行尾数缓存与删除下标上各错了一次 —— 两次都是单测抓出来的，不是推导出来的。
//!
//! **代价有实测数字**：`benches/edit` 在 1 GiB 文件上做 2000 次编辑（片段数涨到
//! 3000），第 N 次编辑从 9 µs 涨到 197 µs（**21.9 倍**）。也就是说在「片段数上万」
//! 之前，单次编辑仍远低于 NFR-1.5 的 16 ms；但它是线性增长的，迟早会撞线。
//!
//! **P3 开工前必须先解决它**：逐键编辑的 O(k) 修复方案是把同一事务内的多次编辑
//! 累积起来、结束时规范化一次（用户敲 10 个字符只付一次 O(k)），而不是先去做旋转。
//! 若那时实测仍不够，再引入增量路径 —— `check_invariants` 与 `benches/edit`
//! 就是为那一天准备的度量工具。
//!
//! # 对外契约（R1 定下的，继续遵守）
//!
//! 所有查询只经 [`PieceTree::chunks`] / [`PieceTree::total_bytes`] /
//! [`PieceTree::piece_count`] / [`PieceTree::at`]，节点结构一律私有。
//! `chunks()` 返回**值**（[`PieceRef`]，12 字节），不借用内部容器 ——
//! 所以从 `Vec` 换到树，`document.rs` 与 `index.rs` 的调用点一行都没改。
//!
//! # 单片上限 4 GiB（SPEC §5.3）
//!
//! `Piece::len` 是 `u32`，所以一段超过 4 GiB 的区间必须由多个片段表示。
//! [`PieceTree::push_piece`] 负责自动拆分，调用方不需要知道这个上限存在。
//! 1 GiB 的测试文件仍然只有 1 个片段；只有 > 4 GiB 的文件才会在打开时产生多个片段
//! —— 那个拆分是 O(片段数) 的，与文件大小无关（10 GiB 只有 3 片）。
//!
//! # 不变量
//!
//! 1. 每个片段的 `len > 0`（空片段不入树）；
//! 2. **相邻片段不同源，或同源但偏移不连续**（否则应已合并，见 [`can_merge`]）；
//! 3. 每个节点的 `sub_bytes` / `sub_lines` 等于其左子树的真值；
//! 4. 每个节点的左右子树节点数都不超过总量的 3/4（见 [`DELTA`]）。
//!
//! 后两条由 [`PieceTree::check_invariants`] 自检；测试在每个结构性操作后调用它。
//!
//! # P4a：行号查询的代价只与**一次窗口扫描**有关，与文档大小无关
//!
//! P3 的 `line_of_offset` 在下降之前调 `ensure_all_lines`：**先把所有未知行数的
//! 片段数出来**。1 GiB 文件只有 1 个片段，于是「第几行」这个问题要扫 1 GiB ——
//! 实测 **765 ms / 读 1.61 GB**（第二次还要再扫一遍，见下一条）。
//!
//! 这与「打开/查询与文件大小无关」直接冲突，而且**连语义都不需要**：行号跳到
//! 500 MiB 处只需要知道光标**附近**有多少行尾，不需要全文的总数。
//!
//! ## 锚点：`(文档偏移, 行号)` 的稀疏数组
//!
//! 树上加了 `anchors: Vec<Anchor>`，元素是 [`LineAnchor`] = `(偏移, 全局绝对行号)`，
//! 与 [`crate::index::Anchor`] 同一口径（**绝对**行号，不是相对值 —— 相对值在
//! 插入锚点时要把后面全部重算，那正是要避免的事）。一条查询变成：
//!
//! ```text
//! 6 处 [①0 ②P1 ③P2 d ④P3 ⑤P4 c ⑥P5]        （P = 片段起点，d/c = 活动区间的锚点）
//!           └────── 锚点 ≤ 查询点 ──────┘
//!                ↑ 取最后一个：二分
//!   line = anchor.line + ([anchor.offset, query) 里的行尾数)
//! ```
//!
//! **成本 = 二分 O(log A) + 一次 `ANCHOR_WINDOW`（8 MiB）窗口扫描 + 片内扫描**，
//! 与文档长度无关。断言在
//! `line_of_offset_on_a_big_file_reads_at_most_one_anchor_window` 上。
//!
//! ### 为什么这样不会算错（三条）
//!
//! 1. **锚点的行号只在它自己之前的内容变化时才失效。** 本树只在**一棵叶子**上改
//!    内容（一个片段）：插入把它劈成 H/T、删除改成左残段/右残段/空。所以
//!    「内容变了的最小偏移」是一个点 `c`（插入）或 `d`（删除，锚点落在被删区间内
//!    就作废）。凡是 `offset <= c`（或 `offset <= d`）的锚点，它**之前**的字节一个
//!    都没变，行号仍然正确；只有落在裂缝之后的锚点需要平移 `c`（插入后文档变长，
//!    那些位置整体右移）+ 行号修正（插入/删除的字节自己带来多少行尾 —— 这一点
//!    恰恰是**数的**，不是猜的）。
//! 2. **平移的锚点记成「暂定」**（[`LineAnchor::line`] = [`LINE_COUNT_UNKNOWN`]）。
//!    平移之后重新数锚点之前那一段的行尾要 `ANCHOR_WINDOW` 字节的扫描，而一次编辑
//!    之后的查询往往只需要**一处**（光标附近）；把几百个锚点全部重数等于把
//!    编辑变成 O(文档/8 MiB)。于是平移的锚点只承诺「位置对」，查询命中它时会
//!    把它到下一个确定锚点之间的行尾数出来、并**把那些暂定锚点定下来**（同一个
//!    `count` 通道、同一套口径）。代价第一次付，之后是确定值。
//! 3. **数不出来就返回 `None`**，不猜。与 [`PieceTree::line_of_offset`] 里
//!    「行号偏一行就是几十万行错误」是同一条纪律。
//!
//! ### 失效策略的代价（如实记录）
//!
//! - 一次纯插入只作废/平移 O(1) 个锚点（二分 + 一次 `splice`），**不重数**；
//! - 但「暂定」锚点会让**下一次**命中它的查询多扫 ≤ 8 MiB。逐键输入时光标附近的
//!   锚点总在暂定区里，所以每个事务之后的那一次查询是 ~8 MiB 扫描而不是 ~64 KiB
//!   —— 这是一个有意的取舍（8 MiB 的扫描实测是百微秒量级，而重数全部锚点在 1 GiB
//!   上是几十毫秒）。
//! - 一次非空删除先作废被删区间内的锚点，而新插入的锚点要**重数整段文档**才知道
//!   行号（否则「第 0 行锚点 + 首个锚点」之间可能是 500 MB，查询会退化成扫描）。
//!   所以删除是「失效 + 下一次查询重建首个锚点」，成本一次 ≤ 一次全文扫描 ——
//!   与 P3 的每查一次都全文扫描相比仍是数量级的改善，但它确实不是 O(1)。
//!   原因见 [`PieceTree::resync_anchors`] 的注释：删除让内容整体左移，
//!   **所有**锚点的行号都可能变，没有一个能便宜地对齐。
//!
//! ### 行号口径不许变
//!
//! 锚点只影响「从哪开始数」，不影响数出来的数：查询尾部仍然调
//! [`count_eols_prefix`]，与 `index::count_eols_in` 同一判据（CRLF 算一条、
//! 行尾起点 = `\r`、`limit` 压在 CRLF 中间时那条不算）。回归护栏是
//! `line_of_offset_matches_the_reference_on_edge_cases` 与
//! `line_of_offset_matches_the_reference_on_random_content`（逐偏移对拍）。

use crate::ids::ByteOffset;

/// 片段的来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    /// 未修改的原文件。
    Original,
    /// 追加式修改缓冲（P2 起使用）。
    Add,
}

/// 一个片段：`Source` 中的 `[offset, offset + len)`。
///
/// `offset` 是 `u64`（SPEC §5.3：全系统偏移统一 `u64`），`len` 是 `u32`
/// （单片上限 4 GiB，超出由 [`PieceTree::push_piece`] 自动拆分）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Piece {
    /// 来源。
    pub source: Source,
    /// 在来源中的起始偏移。
    pub offset: ByteOffset,
    /// 长度（≤ 4 GiB）。
    pub len: u32,
    /// 片段内部**已确认**的行尾数；[`LINE_COUNT_UNKNOWN`] 表示还没数过。
    ///
    /// 为什么缓存它：行号 ↔ 偏移的查询（P3 起每个按键都要用）不必为了知道
    /// 「左边有多少行」而扫描片段内容。`u64` 而不是 `u32`：单片可以到 4 GiB，
    /// 极端情况下（全是 `\n`）能有 40 亿条行尾，超出 `u32`。
    ///
    /// `Original` 片段在打开时是**未知的**（SPEC §6.1：打开不读内容），
    /// 所以它是 [`LINE_COUNT_UNKNOWN`]；索引建完后由 `Document` 回填。
    pub lines: u64,
}

impl Piece {
    /// 片段在来源中的结束偏移（不含）。
    #[inline]
    pub const fn end(&self) -> ByteOffset {
        self.offset + self.len as ByteOffset
    }

    /// 行尾数是否已知。
    #[inline]
    pub const fn lines_known(&self) -> bool {
        self.lines != LINE_COUNT_UNKNOWN
    }

    /// 供树汇总用的行尾数：未知时按 **0** 计。
    ///
    /// # 为什么按 0 而不是按字节数估
    ///
    /// 估算会让同一个偏移算出**两个不同的行号**（估一次、数一次），而 `u64` 行号一旦
    /// 偏了就是静默的几十万行错误（R5 踩过：`offset_of_line` 差 1 就让整屏错位）。
    /// 所以未知就是 0，并且 [`PieceTree::lines_known`] 会如实报 `false` ——
    /// 调用方据此降级为「估算行号」并显示 `≈`，与 R4 的 `LineLookup{exact:false}` 同口径。
    #[inline]
    pub const fn countable_lines(&self) -> u64 {
        if self.lines == LINE_COUNT_UNKNOWN {
            0
        } else {
            self.lines
        }
    }
}

/// 「本片段的 `lines` 还没有被数过」。
///
/// 用一个**不可能被数出来**的值当哨兵：`u64::MAX` 条行尾需要 16 EB 的片段，
/// 而单片上限是 4 GiB。所以它不会与真实值混淆。
pub const LINE_COUNT_UNKNOWN: u64 = u64::MAX;

/// 行号锚点的扫描窗口：8 MiB。
///
/// # 为什么是 8 MiB 而不是 `index::L1_STEP` 的 64 MiB
///
/// 64 MiB 是**索引**的口径（后台建、可取消、内存账要小）。这里是**查询时**的窗口，
/// 它的成本直接落在一次按键的延迟上：64 MiB 的顺序扫描实测约 40 ms（单字节判据），
/// 8 MiB 约 5 ms 量级，丢「一帧内」而 64 MiB 不能。
///
/// 它同时是「读数上限」这条断言的量：一次 [`PieceTree::line_of_offset`] 的读量
/// 必须 ≤ `ANCHOR_WINDOW` + 一片。取 8 MiB 而不是更小，是因为锚点数组的内存是
/// `文档长度 / ANCHOR_WINDOW` 个 `LineAnchor`（16 字节）：1 GiB → 128 项 = 2 KiB，
/// 4 GiB → 512 项 = 8 KiB。再小就会让 1 TiB 文件的锚点数组进到 MB 级。
pub const ANCHOR_WINDOW: u64 = 8 * 1024 * 1024;

/// 一次查询最多产出多少个锚点（防止「超长文档 + 极小窗口」把锚点数组撑爆）。
///
/// 128 项 × 8 MiB = 1 GiB 的覆盖范围。超过这个数就不再产出新锚点（查询质量
/// 退化，但绝不 OOM）；4 TiB 文档才会有 512 个锚点需要被砍，砍掉的是**末尾**
/// 那些 —— 而查询只需要目标之前最近的一个锚点，所以「不产出」只会让末尾
/// 那一段退化回「从上一个锚点开始扫」。
pub const MAX_ANCHORS: usize = 512;

/// 一个行号锚点：**行首**的文档偏移 + 该行首的**全局绝对行号**。
///
/// # 绝对行号（不是相对值）
///
/// 与 [`crate::index::Anchor`] 同一口径，理由也一样：相对值在插入锚点时要把
/// 后面全部重算，而插入是热路径。绝对值的另一个好处是「平移」只是一次加法。
///
/// # 两个字段
///
/// 一个锚点是否存在就看 `line`：`line != LINE_COUNT_UNKNOWN` 表示这个锚点的
/// 行号是**数出来的**（确定）；`line == LINE_COUNT_UNKNOWN` 表示它是被平移
/// 过来的**暂定**锚点（位置对、行号待定，见模块文档的「为什么不会算错」第 2 条）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineAnchor {
    /// 行首的文档偏移（升序，唯一）。
    pub offset: ByteOffset,
    /// 该行首的**绝对**行号（0 基）；[`LINE_COUNT_UNKNOWN`] = 暂定。
    pub line: u64,
}

impl LineAnchor {
    /// 锚点的行号是否已定（`false` = 平移出来的暂定锚点）。
    #[inline]
    pub const fn is_settled(&self) -> bool {
        self.line != LINE_COUNT_UNKNOWN
    }
}

/// 往锚点数组尾部追加，**保证偏移唯一**（升序由调用方保证）。
///
/// # 为什么必须有它（真窗口里的一次 CPU 100%）
///
/// `remap_anchors` 在**纯删除**时会把「裂缝之后」的锚点平移到裂缝处，而裂缝处
/// 本来就可能已经有一个锚点（`offset == start` 那个被保留下来）。第一版直接
/// `push`，于是数组里出现**两个相同偏移**：先是保留的那个（确定），后是平移来的
/// （暂定）。`settled_anchor_count` 把「确定」当数组前缀，于是某个确定锚点被
/// 挤在前缀之外；`line_of_offset` 的循环每轮都从同一个 `from` 出发，`record_anchor`
/// 又把那个「前缀之外」的锚点再确定一遍 —— 原地转，窗口不再响应。
///
/// 去重规则：同偏移时**保留已确定的那个**（它的行号是数出来的；暂定那个只有位置）。
fn push_anchor_unique(out: &mut Vec<LineAnchor>, a: LineAnchor) {
    if let Some(last) = out.last_mut() {
        if last.offset == a.offset {
            if !last.is_settled() && a.is_settled() {
                *last = a;
            }
            return;
        }
    }
    out.push(a);
}

/// 一次查询得到的一段：`(来源, 来源内偏移, 长度)`。
///
/// 刻意用**值**返回而不是 `&Piece`：调用方只该知道「这段字节从哪来」，
/// 不该知道内部怎么存。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PieceRef {
    /// 来源。
    pub source: Source,
    /// 在来源中的起始偏移。
    pub offset: ByteOffset,
    /// 长度。
    pub len: u32,
    /// 这一片的行尾数（[`LINE_COUNT_UNKNOWN`] = 还没数过）。
    ///
    /// # 为什么 R1 定下的「片段描述只有三个字段」多了第四个
    ///
    /// P3 之后「编辑后的行号」只能靠片段树自己数（全量索引在文档变脏时明确拒绝，
    /// 见 [`crate::index::IndexBuild::build`]）。而**数一片就要读它的字节**，所以调用方
    /// 必须先知道「这一片还要不要读」—— 否则「查一个偏移的行号」会退化成「把途中
    /// 所有片段都读一遍」，那正是「打开/查询与文件大小无关」要消灭的东西。
    ///
    /// 加字段而不是加一个平行查询函数：`chunks` 的每个调用点拿到的就是 `PieceRef`，
    /// 再回去问树「这一片数过没有」要再下降一次、且中间可能被别的编辑改掉。
    /// 现有调用点（`document.rs` / `index.rs`）都用字段名访问，**没有一行需要改**。
    pub lines: u64,
}

impl PieceRef {
    /// 结束偏移（不含）。
    #[inline]
    pub const fn end(&self) -> ByteOffset {
        self.offset + self.len as ByteOffset
    }
}

/// 单片长度上限：4 GiB（SPEC §5.3，`Piece::len` 是 `u32`）。
pub const MAX_PIECE_LEN: u64 = u32::MAX as u64;

/// 平衡判据的容差参数：`DELTA = 3` 即「任一子树的**节点数** ≤ 总量的 3/4」。
///
/// 判据按节点数而不是字节数：本模块靠 `build_balanced` 的中点递归建树，
/// 它保证的是「左右子树节点数最多差 1」。片段长度可以相差几百万倍，按字节判会
/// 让一棵完全正确的树报错（实测踩过：`left=1932 total=2403`，但树高仍是 O(log n)）。
///
/// `#[cfg(debug_assertions)]`：唯一用它在 [`check_node`] 里验平衡，而那是 debug-only。
/// 留在 release 只会得到一条「未使用」警告，并让人误以为平衡判据还在运行时跑。
#[cfg(debug_assertions)]
const DELTA: u64 = 3;

// ── 节点 ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
struct Node {
    piece: Piece,
    /// **左子树**的字节数（不是整棵子树 —— 这样 [`Node::total_bytes`] 能一次算完）。
    sub_bytes: u64,
    /// **左子树**的行尾数。
    sub_lines: u64,
    left: Option<Box<Node>>,
    right: Option<Box<Node>>,
}

impl Node {
    fn new(piece: Piece) -> Self {
        Self {
            piece,
            sub_bytes: 0,
            sub_lines: 0,
            left: None,
            right: None,
        }
    }

    /// 子树总字节数。
    #[inline]
    fn total_bytes(&self) -> u64 {
        self.sub_bytes + u64::from(self.piece.len) + total_bytes(&self.right)
    }

    /// 子树总行尾数。
    #[inline]
    fn total_lines(&self) -> u64 {
        self.sub_lines + self.piece.countable_lines() + total_lines(&self.right)
    }

    /// 重算 `sub_bytes` / `sub_lines`。**任何子指针变化之后必须调用**。
    fn refresh(&mut self) {
        self.sub_bytes = total_bytes(&self.left);
        self.sub_lines = total_lines(&self.left);
    }

    /// 子树节点数。
    fn count(&self) -> usize {
        1 + node_count(&self.left) + node_count(&self.right)
    }
}

#[inline]
fn total_bytes(n: &Option<Box<Node>>) -> u64 {
    n.as_ref().map_or(0, |x| x.total_bytes())
}

#[inline]
fn total_lines(n: &Option<Box<Node>>) -> u64 {
    n.as_ref().map_or(0, |x| x.total_lines())
}

#[inline]
fn node_count(n: &Option<Box<Node>>) -> usize {
    n.as_ref().map_or(0, |x| x.count())
}

// ── 树 ────────────────────────────────────────────────────────────────────

/// 片段序列：一棵缓存在左子树字节数 / 行尾数的平衡二叉搜索树。
///
/// 空文档是**空树**（`root == None`），不是「一个零长片段的树」——
/// 零长片段会让 `chunks` 与 `piece_count` 两处都要特殊处理。
#[derive(Clone, Default)]
pub struct PieceTree {
    root: Option<Box<Node>>,
    /// 稀疏行号锚点：按文档偏移升序的 `(偏移, 绝对行号)`（见模块文档「P4a」一节）。
    ///
    /// **永远是 `root` 的快照**：每次改动 `root` 之后，锚点要么被作废到「只剩
    /// 偏移 0」，要么被整体重建。挂在树外面而不是塞进 `Node`：锚点是「查询加速」
    /// 而不是「结构」，重建树（`build_balanced`）时不必关心它；反过来，
    /// 任何改动树的函数都必须显式地告诉锚点发生了什么（`resync_anchors` 的调用点
    /// 一共四处：插入、删除、整体替换、批量应用）—— 这比「自动维护」容易查错。
    anchors: Vec<LineAnchor>,
}

impl PieceTree {
    /// 建一棵只含指向原文件全文的片段树。
    ///
    /// 片段数只与文件大小的 4 GiB 粒度有关（10 GiB → 3 片，1 TiB → 256 片），
    /// 与内容无关。打开路径的这一步**不读任何字节**：`len` 来自 `stat`。
    pub fn open_whole(len: u64) -> Self {
        let mut tree = Self::default();
        let mut offset = 0u64;
        while offset < len {
            let take = (len - offset).min(MAX_PIECE_LEN);
            tree.append_raw(Piece {
                source: Source::Original,
                offset,
                len: take as u32,
                lines: LINE_COUNT_UNKNOWN,
            });
            offset += take;
        }
        // 锚点 0：第 0 行从文档头开始，行号 0 —— 不读任何字节就知道（恒等式）。
        if !tree.is_empty() {
            tree.anchors.push(LineAnchor {
                offset: 0,
                line: 0,
            });
        }
        tree
    }

    /// 建一棵空树。
    pub fn empty() -> Self {
        Self::default()
    }

    /// 文档总字节数。
    #[inline]
    pub fn total_bytes(&self) -> u64 {
        total_bytes(&self.root)
    }

    /// 片段数。
    #[inline]
    pub fn piece_count(&self) -> usize {
        node_count(&self.root)
    }

    /// 是否为空文档。
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    /// 全部片段的行尾数是否都已数过（决定行号是否精确）。
    ///
    /// 打开后立刻是 `false`（SPEC §6.1：打开不读内容）。
    pub fn lines_known(&self) -> bool {
        Self::all_known(&self.root)
    }

    fn all_known(n: &Option<Box<Node>>) -> bool {
        match n {
            None => true,
            Some(node) => {
                node.piece.lines_known()
                    && Self::all_known(&node.left)
                    && Self::all_known(&node.right)
            }
        }
    }

    /// 整个序列的行尾数（未知片段按 0 计）。
    #[inline]
    pub fn total_lines(&self) -> u64 {
        total_lines(&self.root)
    }

    /// 按字节偏移查行号（0 基）。**代价与文档长度无关**（P4a）。
    ///
    /// # 口径（与 [`crate::index`] 逐字节一致，不许自己发明）
    ///
    /// 行号 = `[0, offset)` 内**整条**落下的行尾条数：
    ///
    /// - 一条行尾占 `[首字节, 首字节 + 宽度)`（LF=1、CRLF=2、CR=1）；
    /// - 它属于本范围的条件是 `首字节 + 宽度 <= offset`。
    ///
    /// 于是「光标停在 CRLF 中间」（`offset` 指着那个 `\n`）仍算**上一行** ——
    /// 这正是 `index::count_eols_in` 的口径，两侧同一个判据
    /// （单测 `line_of_offset_matches_index_on_a_clean_document` 对拍）。
    ///
    /// # 复杂度（P4a 之前这里是「整份文档」）
    ///
    /// ```text
    /// 二分锚点 O(log A)  +  一次 ANCHOR_WINDOW（8 MiB）扫描  +  片内扫描
    /// ```
    ///
    /// P3 的版本在下降之前调 `ensure_all_lines`（**先把所有未知行数的片段数出来**）。
    /// 1 GiB 文件只有 1 个片段，于是「第几行」要扫 1 GiB：实测 765 ms / 读 1.61 GB。
    /// 现在读量的上界是 `ANCHOR_WINDOW` + 一片，见
    /// `line_of_offset_on_a_big_file_reads_at_most_one_anchor_window`。
    ///
    /// # resolver：谁负责读一片
    ///
    /// [`PieceSource`] 是「从片段取字节」的通道：`count(&Piece)` 数一整片的行尾，
    /// `bytes(&Piece)` 借出一整片。为什么不在本模块里直接读：`Original` 片段要走 mmap
    /// （那是 `Document` 与 `SegmentedMap` 的事），`Add` 片段要走修改缓冲 ——
    /// 树不持有任何字节来源。把这件事留给调用方，本模块就仍然是一个
    /// 「纯结构 + 缓存」的模块；测试可以塞一个直接数 `&[u8]` 的实现，不必造文件。
    ///
    /// 任何一步返回 `None` 表示「这一片读不出来」（I/O 失败）。那时**不猜**：
    /// 整条查询返回 `None`。行号偏一行就是静默的几十万行错误（R5 踩过），
    /// 宁可让调用方显示 `≈`。
    pub fn line_of_offset<S: PieceSource + ?Sized>(
        &mut self,
        offset: ByteOffset,
        src: &mut S,
    ) -> Option<u64> {
        let total = self.total_bytes();
        let offset = offset.min(total);
        if offset == 0 {
            return Some(0);
        }
        // 没有确定锚点（空树 / 刚被删除作废）：兜底走 P3 的路径。那一次也会
        // 建出首个锚点（见 `settle_anchors_from_start`），之后就走快路径。
        if self.settled_anchor_count() == 0 {
            if !self.ensure_first_anchor(src)? {
                return self.line_of_offset_without_anchors(offset, src);
            }
        }
        // ── 循环：每轮吃掉一个「确定锚点 → 下一个截断点」的区段 ──────────
        //
        // 为什么是循环而不是一次算完：一次查询可能跨过很多个 `ANCHOR_WINDOW`
        // （8 MiB）。每轮把区间收缩到「最近的确定锚点 → min(下一个锚点, +8 MiB)」，
        // 数完这一段就把结果**落成一个新的确定锚点**，下一轮从它出发。
        // 于是每轮最多 8 MiB，且每轮都把结果记下来（后续查询直接命中）。
        let mut last_from: Option<ByteOffset> = None;
        loop {
            let settled = self.settled_anchor_count();
            let idx = self.anchors[..settled].partition_point(|a| a.offset <= offset);
            // 每轮开始时 `settled > 0` 且 `anchors[0].offset == 0`，所以 idx ≥ 1。
            debug_assert!(idx >= 1);
            let from = self.anchors[idx - 1].offset;
            let line = self.anchors[idx - 1].line;
            // **防死循环的最后一道闸**（真窗口里踩过一次：锚点数组里出现重复
            // 偏移之后，`record_anchor` 可能把一个已经确定的锚点又「确定」一遍，
            // 而 `settled_anchor_count` 的前缀里仍卡在重复的那个上 —— 循环原地转，
            // CPU 100%、窗口不响应）。正确的修法在 `remap_anchors` 的去重里；
            // 这里只保证「就算再出现一次，也不会变成用户看到的卡死」。
            if last_from == Some(from) {
                self.invalidate_all_anchors();
                return self.line_of_offset_without_anchors(offset, src);
            }
            last_from = Some(from);
            // 终点：`offset`、`+ANCHOR_WINDOW`、下一个锚点（无论确定与否）三者取最小。
            let next = self.anchors.get(idx).map(|a| a.offset);
            let mut stop = from.saturating_add(ANCHOR_WINDOW).min(offset);
            if let Some(next) = next {
                stop = stop.min(next);
            }
            // # 必须前进（这里死循环过一次，锁住它）
            //
            // `stop` 可能等于 `from`（下一个锚点正好压在 `from` 处，或者
            // `record_anchor` 之后数组里出现了一个「等于上一次 `from` 的确定锚点」）。
            // 那时 `bytes_upto_from(from, from)` 是空、`stop < offset` 仍成立，
            // 循环会原地转 —— 单测 `line_number_is_correct_after_inserting_and_
            // deleting_lines` 直接挂住（不报错，只是不退）。
            //
            // 修法：`stop == from` 时强制走「至少一个字节」。那是必然正确的：
            // 从 `from` 数到 `from + 1` 只会把一条行尾整条算进或不算进，
            // 而 `count_eols_prefix` 的判据本身能处理「窗口只有 1 字节」。
            if stop <= from {
                stop = (from + 1).min(offset);
            }
            let window = self.bytes_upto_from(from, stop, src)?;
            let got_n = count_eols_prefix(&window, stop - from);
            if stop < offset {
                // 没到目标：这一段的结果落成一个确定锚点（**就在 `stop` 处**），
                // 然后从它继续。若 `stop` 处已有一个暂定锚点，直接定住它；
                // 否则（被 `ANCHOR_WINDOW` 截断）插一个新的。
                self.record_anchor(stop, line + got_n);
                continue;
            }
            // 到目标了。**也把结果记下来** —— 这一点是实测出来的：
            //
            // 第一版只在「没到目标」时记锚点，于是「查一次 500 MB 处的行号」
            // 数了 64 个窗口（正确），但一个锚点都没留下；紧接着「再查 500 MB+1」
            // 又数了同样的 64 个窗口（512 MB 读量）—— 而它只需要 1 个字节。
            // 1 GiB 上实测两次都是 536,870,976 字节。
            //
            // 记下来之后，第二次查询从「目标附近的锚点」出发，读量是几字节。
            // 代价只有一个锚点（16 字节），换来的是「同一个位置重复查询不重复扫描」，
            // 而光标每帧都在同一个位置附近 —— 这正是要的形状。
            self.record_anchor(offset, line + got_n);
            return Some(line + got_n);
        }
    }

    /// 把 `(offset, line)` 记成锚点：已存在就覆盖，否则按序插入。
    ///
    /// # 为什么可以直接覆盖
    ///
    /// 调用点只有两处，且都在「`offset` 之前的内容已经数完、行号已确定」之后：
    /// `line_of_offset` 的循环里（数到窗口终点）与 `settle_anchors_from_start`
    /// （建首个锚点）。两处给出的 `line` 都是**数出来的**，不是猜的。
    ///
    /// 覆盖而不是「只增不改」：同一个偏移上可能先有一个**暂定**锚点
    /// （`LINE_COUNT_UNKNOWN`，插入/删除留下），现在数出来了就该定住它 ——
    /// 这正是「暂定锚点在第一次查询命中时变成确定」的那一步。
    fn record_anchor(&mut self, offset: ByteOffset, line: u64) {
        let pos = self.anchors.partition_point(|a| a.offset < offset);
        if self.anchors.get(pos).is_some_and(|a| a.offset == offset) {
            // **同一偏移上的锚点必须一起定住**：`settled_anchor_count` 把
            // 「确定」当成数组前缀，只改其中一个是给后续循环留一个永远
            // 不会进入前缀的确定锚点 —— 真窗口里那次 CPU 100% 就是这样来的。
            let mut i = pos;
            while i < self.anchors.len() && self.anchors[i].offset == offset {
                self.anchors[i].line = line;
                i += 1;
            }
            return;
        }
        if self.anchors.len() >= MAX_ANCHORS {
            // 满了：**替换最接近的一半**而不是直接丢弃。
            //
            // # 为什么不是「满了就不记」（第一版）
            //
            // 直接丢弃的后果实测过：1 GiB 文档第一次查 500 MB 处要数 64 个锚点，
            // 而 `MAX_ANCHORS = 512` 允许 4 GiB 文档各 8 MiB 一个 —— 但这里数的是
            // **这次查询经过的** 64 个锚点，它们全部被记下来，数组立刻就满了。
            // 之后 `record_anchor(目标)` 被拒，于是「再查同一个位置」又数 64 个窗口
            // （512 MB 读量），而它只需要 1 个字节。
            //
            // 正确做法：满了就**稀疏化** —— 隔一个丢一个，把「8 MiB 一个」变成
            // 「16 MiB 一个」，腾出空间。查询质量降一档（窗口翻倍），但
            // **永远不会失效**，且新锚点（刚才数的那些）保留下来。
            self.thin_anchors();
        }
        let pos = self.anchors.partition_point(|a| a.offset < offset);
        self.anchors.insert(
            pos,
            LineAnchor {
                offset,
                line,
            },
        );
    }

    /// 锚点数组满了时的稀疏化：丢掉一半，保留首个与最新的一批。
    ///
    /// 保留 `anchors[0]`（偏移 0 的恒等式锚点）以及**后半段** —— 后半段是最近
    /// 查询经过的、最可能被重复命中的那些（光标就在那里）。
    fn thin_anchors(&mut self) {
        let half = self.anchors.len() / 2;
        let mut out: Vec<LineAnchor> = Vec::with_capacity(half + 1);
        // 保留首个，然后从中间往后每隔一个留一个。
        out.push(self.anchors[0]);
        let mut i = half;
        while i < self.anchors.len() {
            out.push(self.anchors[i]);
            i += 2;
        }
        self.anchors = out;
    }

    /// 兜底路径：没有任何确定锚点时，走 P3 的「补齐所有未知片段再下降」。
    ///
    /// # 什么时候会走到
    ///
    /// - 空树上的第一问（`anchors` 为空）；
    /// - 一次**删除**之后的第一次查询（删除作废了所有锚点，见
    ///   [`PieceTree::invalidate_anchors_at`]）—— 那一次会重建首个锚点，
    ///   之后就走快路径。
    ///
    /// 它是「正确性永远有保证」的那条退路：慢，但不会算错。P3 的全部单测
    /// （`line_of_offset_matches_the_reference_on_*`）主要压在这条路径上。
    fn line_of_offset_without_anchors<S: PieceSource + ?Sized>(
        &mut self,
        offset: ByteOffset,
        src: &mut S,
    ) -> Option<u64> {
        self.ensure_all_lines(src)?;
        let mut lines = 0u64;
        let mut cur = self.root.as_deref();
        let mut remaining = offset;
        loop {
            let Some(node) = cur else {
                return Some(lines);
            };
            if remaining < node.sub_bytes {
                cur = node.left.as_deref();
                continue;
            }
            lines += node.sub_lines;
            remaining -= node.sub_bytes;
            let plen = u64::from(node.piece.len);
            if remaining < plen {
                if remaining == 0 {
                    return Some(lines);
                }
                let bytes = src.bytes_upto(&node.piece, remaining)?;
                return Some(lines + count_eols_prefix(&bytes, remaining));
            }
            remaining -= plen;
            lines += node.piece.countable_lines();
            cur = node.right.as_deref();
        }
    }

    /// 读**窗口** `[from, to)` 的字节（跨片段拼接），外加末尾 1 个前瞻字节。
    ///
    /// 返回长度 ∈ `[to - from, to - from + 1]`。调用方数行尾时传 `to - from` 当
    /// `limit`，多出来的那个字节只参与 CRLF 的宽度裁决。
    ///
    /// # 片内偏移 ≠ 来源偏移（这里混用过一次，值得记）
    ///
    /// [`PieceSource::bytes_upto`] 的 `upto` 是**片内**偏移（从片头算），而
    /// `chunks()` 给的 `PieceRef.offset` 是**来源**偏移（从原文件 / 修改缓冲的
    /// 哪个字节开始）。两者只有在「这一片恰好从来源偏移 0 开始」时才相等
    /// （`Original` 首片、`Add` 缓冲首片）。
    ///
    /// 第一版写成 `local = chunk.offset - piece.offset`，于是窗口里混进
    /// `Original[6..]` 之后 `local` 被算成 6，从 `Original` 第 6 个字节读起 ——
    /// 读到的是 `L2\nL3\n` 而不是 `new1\n`。症状是「插入之后 offset=9 算成第 3 行」。
    ///
    /// 正确做法：`piece_doc`（片段在**文档**里的起点）用累加器拿，
    /// `local = chunk_doc - piece_doc`。`chunks()` 按文档顺序给，
    /// 所以 `piece_doc = chunk_doc - (chunk.offset - piece.offset)` 成立
    /// （片内偏移就是从片头数到窗口起点）。
    ///
    /// # 「多 1 个」只在窗口末尾要
    ///
    /// 中间片的额外字节是下一片的第 0 字节，下一轮会读到 —— 拼进来就重复。
    /// 所以中间片只问 `upto = local + want - 1`（`bytes_upto` 的 +1 正好补足），
    /// 最后一片问 `local + want` 并单独取那 1 个前瞻字节。
    fn bytes_upto_from<S: PieceSource + ?Sized>(
        &self,
        from: ByteOffset,
        to: ByteOffset,
        src: &mut S,
    ) -> Option<Vec<u8>> {
        let chunks: Vec<_> = self.chunks(from, to).collect();
        let mut out = Vec::with_capacity((to - from) as usize + 1);
        let mut chunk_doc = from;
        for (i, chunk) in chunks.iter().enumerate() {
            let want = u64::from(chunk.len);
            let is_last = i + 1 == chunks.len();
            let piece = self.piece_at_offset(chunk_doc)?;
            let piece_doc = chunk_doc - (chunk.offset - piece.offset);
            let local = chunk_doc - piece_doc;
            // 用 `bytes_at`（从片内 `local` 起读 `want`）：**不**从片头读。
            // 见 `PieceSource::bytes_at` 的注释 —— 用 `bytes_upto` 会让一次
            // 8 MiB 的窗口读掉「片头到窗口末尾」的全部字节（1 GiB 文档上 17 GB）。
            let got = src.bytes_at(&piece, local, want)?;
            if (got.len() as u64) < want {
                return None;
            }
            out.extend_from_slice(&got[..want as usize]);
            if is_last && got.len() as u64 > want {
                out.push(got[want as usize]);
            }
            chunk_doc += want;
        }
        Some(out)
    }

    /// 找「来源偏移 `offset` 落在哪一片」的完整 `Piece`。
    ///
    /// 只在 `bytes_upto_from` 里用（那里手上只有 `PieceRef`，需要片头的完整
    /// 描述才能算片内偏移）。按文档偏移下降，`O(log k)`。
    fn piece_at_offset(&self, offset: ByteOffset) -> Option<Piece> {
        let mut cur = self.root.as_deref();
        let mut remaining = offset;
        loop {
            let node = cur?;
            if remaining < node.sub_bytes {
                cur = node.left.as_deref();
                continue;
            }
            remaining -= node.sub_bytes;
            let plen = u64::from(node.piece.len);
            if remaining < plen {
                return Some(node.piece);
            }
            remaining -= plen;
            cur = node.right.as_deref();
        }
    }

    /// 把树上还未知行数的片段**全部**数出来并回填（P3 的兜底路径用）。
    ///
    /// 遍历顺序不影响结果（每片独立），但中序让「连续几片都要数」时的读取偏移
    /// 单调递增 —— 对 mmap 与 page cache 都友好。
    fn ensure_all_lines<S: PieceSource + ?Sized>(&mut self, src: &mut S) -> Option<()> {
        if self.lines_known() {
            return Some(());
        }
        let unknown: Vec<Piece> = self
            .all_pieces_full()
            .filter(|p| !p.lines_known())
            .collect();
        for piece in unknown {
            let n = src.count(&piece)?;
            self.store_lines(piece, n);
        }
        // 写回之后必须整体刷新：上面每次 `store_lines` 已经刷过一遍，这里再确认一次
        // 只是为了让「本函数返回后缓存一定正确」成为本函数的**契约**，而不是
        // 依赖 `store_lines` 的实现细节。
        refresh_all(&mut self.root);
        Some(())
    }

    /// 把一片的行数写回树，并刷新受影响的汇总。返回是否写到了。
    ///
    /// 「刷新汇总」是必需的：`sub_lines` 定义是「左子树的行尾数」，被写回的那片
    /// 若是某个祖先的左子树的一部分，那个祖先就过期了。`check_invariants` 会当场抓到
    /// 漏刷的情形（`cached_line_counts_survive_untouched_pieces` 之后调它）。
    ///
    /// # 锚点要不要跟着动
    ///
    /// **不用**：本函数只改一片的 `lines`，不改任何字节位置；锚点的行号是
    /// 「从文档头数到该偏移」的结论，与某一片的数法无关。
    fn store_lines(&mut self, piece: Piece, lines: u64) -> bool {
        let hit = match find_by_source(&mut self.root, piece) {
            Some(node) => {
                node.piece.lines = lines;
                true
            }
            None => false,
        };
        if hit {
            refresh_all(&mut self.root);
        }
        hit
    }

    // ── P4a：行号锚点的维护 ───────────────────────────────────────────────

    /// 锚点数组（诊断、单测与探针用）。
    pub fn anchors(&self) -> &[LineAnchor] {
        &self.anchors
    }

    /// 确定锚点（行号已定）的个数。它们**总是**数组的前缀。
    ///
    /// 为什么是前缀：每次失效都把「第一个受影响的位置」之后的锚点全部打成暂定
    /// （[`LineAnchor::line`] = [`LINE_COUNT_UNKNOWN`]），而那个位置之前的全是
    /// 确定的 —— 于是「确定的在前、暂定的在后」，二分只需要在前缀里做。
    fn settled_anchor_count(&self) -> usize {
        self.anchors.partition_point(|a| a.is_settled())
    }

    /// 确保 `anchors[0]` 存在且确定（偏移 0、行号 0）。
    ///
    /// 偏移 0 的行号**永远是 0**（第 0 行从文档头开始）—— 这是一条恒等式，
    /// 所以这个锚点不需要读任何字节，也就不需要 `src`。参数留着是为了与
    /// 其它「可能读字节」的锚点函数保持同一条签名，将来若锚点 0 需要校准
    /// （例如「文件开头是 BOM」这类语义变化）不必改调用点。
    ///
    /// 返回 `false` 表示**当前树连第一个锚点都没有**（空文档），调用方走兜底。
    fn ensure_first_anchor<S: PieceSource + ?Sized>(&mut self, _src: &mut S) -> Option<bool> {
        if self.root.is_none() {
            self.anchors.clear();
            return Some(false);
        }
        if self.anchors.is_empty() {
            self.anchors.push(LineAnchor {
                offset: 0,
                line: 0,
            });
        } else if self.anchors[0].offset == 0 {
            // `anchors[0]` 始终是偏移 0；「确定」只需要行号归位。
            self.anchors[0].line = 0;
        } else {
            // 首个锚点不在 0（理论上不该出现；出现了也**不要覆盖**它 —— 那是
            // 唯一一份位置正确、只是行号待定的信息）。在它前面补恒等式锚点。
            self.anchors.insert(
                0,
                LineAnchor {
                    offset: 0,
                    line: 0,
                },
            );
        }
        Some(true)
    }

    /// 插入之后：作废「裂缝之后」的锚点，让它们整体右移 `len`。
    ///
    /// 语义就是 [`remap_anchors`](Self::remap_anchors) 的「纯插入」特例
    /// （`end == start`），单独一个名字是因为调用点读起来更清楚：
    /// `insert_at` 里那句 `anchors_after_insert(pos, piece.len)` 说的是「一次插入」，
    /// 而不是「一个零长区间被替换」。
    ///
    /// # 为什么这样不会算错（逐条对应代码）
    ///
    /// 1. 偏移 `<= at` 的锚点：它之前的内容一个字节都没变 → 行号仍然正确，保留。
    /// 2. 偏移 `> at` 的锚点：插入让它们整体右移，新坐标 `offset + len` 是**算得出来
    ///    的**（数据没动，只是位置变了）；但行号 = 旧行号 + 插入字节里的行尾数，
    ///    这要读字节 —— 所以不在这里猜，标成**暂定**，第一次被查询命中时再数
    ///    （`line_of_offset` 的循环里那句 `anchors[settled].line = ...`）。
    /// 3. 就算插入的东西恰好是「一堆整行」，锚点本来能靠推断活下来，也照样标暂定：
    ///    定住它只需要一次 `count`，而猜错会让行号静默偏 —— 「行号偏一行就是
    ///    几十万行错误」是 R5 留下的纪律。
    fn anchors_after_insert(&mut self, at: ByteOffset, len: u64) {
        self.remap_anchors(at, at, len as i64);
    }

    /// 把锚点全部作废，只留偏移 0 那个（行号恒 0）。
    ///
    /// 用在「整篇内容都可能变了」的路径上（[`replace_all`](Self::replace_all)）。
    fn invalidate_all_anchors(&mut self) {
        self.anchors.clear();
        if !self.is_empty() {
            self.anchors.push(LineAnchor {
                offset: 0,
                line: 0,
            });
        }
    }

    /// 一次结构性改动之后，把锚点数组按「旧坐标 → 新坐标」重映射一遍（O(A)）。
    ///
    /// `[start, end)` 是**旧坐标**里被替换掉的区间；`delta` 是新旧长度差。
    /// - 纯插入：`end == start`、`delta > 0`（新内容在 `start` 处）；
    /// - 删除：`delta = -(end - start)`；
    /// - 整体替换：`start = 0, end = 旧总长`，于是所有锚点被丢掉，只剩偏移 0 那个。
    ///
    /// # 为什么只保留 `offset <= start` 的锚点（这是「不会算错」的核心）
    ///
    /// `start` 之后的内容整体平移了 `delta`，它新位置上的行号 =
    /// 旧行号 +「被替换掉的那段字节里有多少行尾」。后半句**能数**（一次
    /// `count` / `bytes_upto`，≤ `ANCHOR_WINDOW` 量级），但不该在写路径上算：
    /// 一次批量事务里可能有几千条操作，每条都数一遍就退回了「编辑读全文」。
    /// 所以这里只做一件必然正确的事 —— **平移位置、标暂定**，等第一次查询命中
    /// 它时再数（`line_of_offset` 循环里那句 `anchors[settled].line = ...`）。
    ///
    /// 代价：一次 `insert+flush` 之后，光标附近那个查询要多扫 ≤ `ANCHOR_WINDOW`
    /// （8 MiB）而不是几十 KiB。实测 8 MiB 的顺序扫描是**百微秒**量级，
    /// 而 P3 的「重数整片」在 1 GiB 上是**秒级** —— 不是一个量级的问题。
    fn remap_anchors(&mut self, start: ByteOffset, end: ByteOffset, delta: i64) {
        let old_len = end - start;
        let new_len = (old_len as i64 + delta).max(0) as u64;
        let mut out: Vec<LineAnchor> = Vec::with_capacity(self.anchors.len() + 1);
        for a in self.anchors.iter().copied() {
            if a.offset <= start {
                // 裂缝之前：位置与行号都还有效。
                push_anchor_unique(&mut out, a);
            } else if a.offset < end {
                // 落在被替换区间内：那个位置连同它的行首已经不存在了。
                continue;
            } else {
                // 区间之后：整体平移，行号待数。
                push_anchor_unique(
                    &mut out,
                    LineAnchor {
                        offset: a.offset - end + start + new_len,
                        line: LINE_COUNT_UNKNOWN,
                    },
                );
            }
        }
        // 裂缝处的锚点：位置是**新内容的终点**（= 后缀的起点），行号暂定。
        // 它让「查询落在新内容之后」时不必从 `start` 之前的锚点起扫 ≤ 8 MiB。
        if out.len() < MAX_ANCHORS {
            let at = start + new_len;
            if out.last().is_none_or(|a| a.offset < at) {
                push_anchor_unique(
                    &mut out,
                    LineAnchor {
                        offset: at,
                        line: LINE_COUNT_UNKNOWN,
                    },
                );
            }
        }
        debug_assert!(
            out.windows(2).all(|w| w[0].offset < w[1].offset),
            "锚点偏移必须严格升序且唯一：{:?}",
            out
        );
        self.anchors = out;
    }

    /// 批量事务之后：只作废/平移活动区间之后的锚点，并在裂缝处补一个锚点。
    ///
    /// `lo` 是活动区间起点（**事务开始时**的文档坐标），`old_total` / `new_total`
    /// 是事务前后的文档长度。`lo` 之前的锚点**一个都不动**。
    ///
    /// # 与 `replace_range` 的关系（这里差点写重）
    ///
    /// 两者做的是同一件事：`[lo, old_total)` 被换掉、后面整体平移。
    /// 区别只在**调用方**：`replace_range` 自己就调 `remap_anchors`（逐条编辑路径），
    /// 而 `apply_ops` 需要显式控制「其它操作已经改过树」的场合。
    ///
    /// **不要两边都调**：`remap_anchors` 不是幂等的 —— 第二遍会把第一次平移过的
    /// 锚点当「旧坐标」再平移一次，同时把 `[lo, old_total)` 里的锚点丢掉。
    /// 第一版正是这样：`replace_range` 调了一遍，`apply_ops` 又调了一遍，
    /// 于是 1 GiB 文档一次编辑之后锚点数从 64 变成 **1**（探针的 `②b` 抓到的），
    /// 下一次查询又读 536 MB。
    pub fn retarget_anchors(&mut self, lo: ByteOffset, old_total: u64, new_total: u64) {
        self.remap_anchors(lo, old_total.max(lo), new_total as i64 - old_total as i64);
    }

    /// 把某一片的行数**显式**写回（`Document` 在索引建好之后批量回填用）。
    ///
    /// 返回是否真的写到了（`false` = 树上已经没有那一片了）。
    /// 写回之后若整棵树的行数都已知，[`lines_known`](Self::lines_known) 就变 `true`。
    pub fn mark_lines(&mut self, piece: Piece, lines: u64) -> bool {
        if lines == LINE_COUNT_UNKNOWN {
            return false;
        }
        self.store_lines(piece, lines)
    }

    /// 按行号查这一行的**行首字节偏移**（0 基）。行号越界返回 `None`。
    ///
    /// [`line_of_offset`](Self::line_of_offset) 的逆运算，同一套口径：
    /// 第 `n` 行 = 「第 `n` 条行尾之后的那个位置」。所以最后一条行尾之后必须
    /// **真实存在**字节，否则那一行不存在 —— `"a\n"` 只有第 0 行，
    /// `offset_of_line(1)` 是 `None`（与 `index::offset_of_line` 一致）。
    ///
    /// 空文档连第 0 行都没有（`index` 的同名函数也如此：`total_lines() == Some(0)`）。
    pub fn offset_of_line<S: PieceSource + ?Sized>(
        &mut self,
        line: u64,
        src: &mut S,
    ) -> Option<ByteOffset> {
        let total = self.total_bytes();
        if total == 0 {
            return None;
        }
        // 第 0 行是常量答案，不能为了回答它先扫完整份文件。
        if line == 0 {
            return Some(0);
        }
        // 与 `line_of_offset` 同一条纪律：先把未知行数的片段补齐，之后全程只读下降。
        //
        // # 为什么这里仍然走 P3 的「补齐全部」
        //
        // `line_of_offset` 的锚点回答的是「这个偏移是第几行」，而 `offset_of_line`
        // 问的是反方向：「第 n 行的行首在哪」。锚点同样能用（二分到「最后一个
        // 行号 ≤ n 的确定锚点」，再扫到第 n 行），但「第 n 行」还很远时那一扫就是
        // 整篇 —— 与「补齐全部」同一笔账，没有收益。
        //
        // 更实际的判据：**生产路径不常问它**。P5 的滚动/跳转有全量索引
        // （`index::LineIndex::offset_of_line`，带 L2 细锚点）；树这条路是编辑之后的
        // 兜底，而编辑之后的调用点是「一屏之内的一行」，那时 `ensure_all_lines`
        // 要补的也只剩光标附近那一两片。所以这里保持 P3 的形状，把复杂度预算
        // 全部押在 `line_of_offset` 上（P4 的光标每条按键都问它）。
        self.ensure_all_lines(src)?;
        // ── P4b：整段重写（旧实现有一个只在「编辑之后」才出现的错位 bug）────
        //
        // # 旧实现错在哪
        //
        // 它按「每片有多少条行尾」在树上按行号下降（`want -= sub_lines` / `-= in_piece`），
        // 命中之后再在这片里找第 `rel` 条行尾之后的位置。听起来对，但它有一个
        // **隐含前提：每一片的起点都是一个行首**。编辑之后这个前提立刻不成立 ——
        // 删除会把一片切成两半，后半截的起点在原来那一行的中间。
        //
        // 实测（`offset_of_line_reports_real_line_starts_after_an_edit`）：
        // 10 行、每行 5 字节的文件删掉偏移 17 的一个字节之后，
        // `offset_of_line(3)` 返回 **17**（删除点）而不是 15，之后每一行都错位。
        // 症状是「光标上下移动时光标落到行中间」「连续退格退不动」。
        //
        // # 新实现：按**字节游标**逐片推进
        //
        // 不再用行号下降，而是：游标从 0 开始，逐片读字节、边读边数行尾 ——
        // 数到第 `line` 条行尾之后的那个字节就是答案。这与
        // `line_of_offset_without_anchors` 是**同一个方向**的扫描，正确性只依赖
        // 「`chunks()` 按文档顺序给出所有字节」这一条。
        //
        // 成本：`ensure_all_lines` 已经让每片的 `countable_lines()` 可信，所以只有
        // **最后那一片**要真的读字节（前面的片用行数直接跳过）。这正是旧实现想做的
        // 那件事，只是它把「片起点是行首」当成了前提。
        let mut remaining = line;
        let mut at = 0u64;
        // 游标驱动（不是 `for chunk in chunks(0, total)`）：跨片 CRLF 的补偿会让
        // `at` 一次前进 1 个**额外**字节（跳过下一片开头那个 `\n`），而迭代器
        // 只会按片段边界前进、不会跟着那个额外字节走。
        while at < total {
            let Some(chunk) = self.chunks(at, total).next() else {
                break;
            };
            let piece = Piece {
                source: chunk.source,
                offset: chunk.offset,
                len: chunk.len,
                lines: chunk.lines,
            };
            let bytes = src.bytes(&piece)?;
            // ── 跨片段边界的 CRLF：把「半条行尾」补成一条 ────────────────
            //
            // 片 A 以 `\r` 结尾、片 B 以 `\n` 开头时，判据是**分片看的**：
            //
            // | 位置 | `count_eols_prefix` | 真实 |
            // |---|---|---|
            // | A 末尾那个 `\r` | 后继不可知 → 不计 | 是 CRLF 的一半 |
            // | B 开头那个 `\n`  | 数成一条 **裸 LF** | 是**同一条** CRLF 的后半 |
            //
            // 于是这条 CRLF 被记成 **1 条**（记在 B 上）、位置也记偏了一个字节。
            // 这里把它纠正成「记在 A 上、占 A 的 `\r` + B 的 `\n` 两个字节」：
            // 本片的有效行数 +1，跳过的字节数 +1。
            //
            // 实测症状（`offset_of_line_matches_the_reference_on_random_edit_histories`
            // 的 case=3）：10 个片段的树里 `offset_of_line(27..29)` 全部差 1，
            // 而差的那 1 个字节正是某一片开头被当成裸 LF 的那个 `\n`。
            let mut in_piece = piece.countable_lines();
            let mut advance = u64::from(piece.len);
            if bytes.last() == Some(&b'\r') {
                let next_head = self
                    .chunks(at + u64::from(piece.len), total)
                    .next()
                    .map(|c| Piece {
                        source: c.source,
                        offset: c.offset,
                        len: c.len,
                        lines: c.lines,
                    })
                    .and_then(|head| src.bytes_at(&head, 0, 0))
                    .and_then(|v| v.first().copied());
                if next_head == Some(b'\n') {
                    // 这一片的最后一条行尾是 CRLF 的前半：把它算进本片，
                    // 并让游标跳过下一片那个 `\n`。
                    in_piece += 1;
                    advance += 1;
                }
            }
            if remaining > in_piece {
                // 整片的行尾都在目标之前：跳过这一片，不读字节（已经读了，但只读一片）。
                remaining -= in_piece;
                at += advance;
                continue;
            }
            if let Some(off) = nth_line_start(&bytes, remaining) {
                let abs = at + off;
                return (abs < total).then_some(abs);
            }
            // `remaining == in_piece` 时整片的行尾都在本片里、但最后一条行尾之后
            // 没有字节：目标行首在**下一片的开头**（或文档末尾 —— 那一行不存在）。
            remaining = remaining.saturating_sub(in_piece);
            at += advance;
        }
        // 走完了所有片段：目标行号超出了文档的总行数。
        let _ = src;
        None
    }

    /// 读第 `index` 个片段（0 基）。越界返回 `None`。
    ///
    /// 存在的理由：**让测试能验证树的序列语义**（第 i 个片段是什么）。
    /// 复杂度 O(log n)，与 `chunks` 同一个下降规程。
    pub fn at(&self, index: usize) -> Option<PieceRef> {
        let mut cur = self.root.as_deref();
        let mut want = index;
        loop {
            let node = cur?;
            let left = node_count(&node.left);
            if want < left {
                cur = node.left.as_deref();
            } else if want == left {
                return Some(PieceRef {
                    source: node.piece.source,
                    offset: node.piece.offset,
                    len: node.piece.len,
                    lines: node.piece.lines,
                });
            } else {
                want -= left + 1;
                cur = node.right.as_deref();
            }
        }
    }

    /// 遍历全部片段（诊断与测试用）。
    pub fn all_pieces(&self) -> AllPieces<'_> {
        let mut stack = Vec::with_capacity(16);
        push_left_spine(&mut stack, self.root.as_deref());
        AllPieces { stack }
    }

    /// 把 `[start, end)` 切成 `(来源, 偏移, 长度)` 序列，**不复制任何字节**。
    ///
    /// 区间按 `total_bytes` 裁剪：`end` 超出末尾时截到末尾，`start >= end` 时为空。
    /// 这是读取的唯一入口 —— 渲染、索引、搜索都从这里拿到「要读哪些段」。
    ///
    /// 复杂度 `O(log n + k)`（`k` = 命中的片段数）。
    pub fn chunks(&self, start: ByteOffset, end: ByteOffset) -> Chunks<'_> {
        let total = self.total_bytes();
        let start = start.min(total);
        let end = end.min(total);
        if start >= end {
            return Chunks::done_iter();
        }
        // 下降定位：`remaining` 是 `start` 相对当前子树起点的偏移。
        let mut remaining = start;
        let mut cur = self.root.as_deref();
        let mut stack: Vec<&Node> = Vec::with_capacity(16);
        let node = loop {
            let Some(node) = cur else {
                // `start < total_bytes` 保证到不了这里（防御性返回空）。
                return Chunks::done_iter();
            };
            let left_bytes = node.sub_bytes;
            let piece_end = left_bytes + u64::from(node.piece.len);
            if remaining < left_bytes {
                stack.push(node);
                cur = node.left.as_deref();
            } else if remaining < piece_end {
                break node;
            } else {
                remaining -= piece_end;
                cur = node.right.as_deref();
            }
        };
        let local = remaining - node.sub_bytes;
        // 迭代顺序：本片段 → 其右子树 → 栈里往上走的祖先（及其右子树）。
        stack.push(node);
        Chunks {
            stack,
            local,
            pos: start,
            end,
        }
    }

    /// 追加一个片段到**末尾**，必要时拆分（单片 ≤ 4 GiB）并合并（SPEC §6.2）。
    ///
    /// 合并规则：**若新片段与前一片段同源且偏移连续，则合并。**
    pub fn push_piece(&mut self, piece: Piece) -> &mut Self {
        let mut offset = piece.offset;
        let mut remaining = u64::from(piece.len);
        while remaining > 0 {
            let take = remaining.min(MAX_PIECE_LEN);
            // 拆分时行尾数无法均分：只有**完整保留原值**的最后一段能继承它。
            let lines = if remaining == take {
                piece.lines
            } else {
                LINE_COUNT_UNKNOWN
            };
            self.append_raw(Piece {
                source: piece.source,
                offset,
                len: take as u32,
                lines,
            });
            offset += take;
            remaining -= take;
        }
        self
    }

    /// 在末尾追加一个片段，并尝试与前邻合并。
    fn append_raw(&mut self, piece: Piece) {
        if piece.len == 0 {
            return;
        }
        // 与前邻合并（只在「末尾追加」这一条路径上做，成本 O(1) 摊到总长上）。
        let merged = self.last_piece_mut().filter(|prev| can_merge(prev, &piece));
        if let Some(prev) = merged {
            prev.lines = if prev.lines_known() && piece.lines_known() {
                prev.lines + piece.lines
            } else {
                LINE_COUNT_UNKNOWN
            };
            prev.len += piece.len;
            refresh_all(&mut self.root);
            return;
        }
        let pieces: Vec<Piece> = self.all_pieces_full().chain([piece]).collect();
        self.rebuild_keeping_anchors(&pieces);
    }

    /// 末尾那个片段（可变）。O(log n)。
    fn last_piece_mut(&mut self) -> Option<&mut Piece> {
        let mut cur = self.root.as_mut()?;
        loop {
            if cur.right.is_none() {
                return Some(&mut cur.piece);
            }
            cur = cur.right.as_mut()?;
        }
    }

    /// 在文档偏移 `pos` 处**插入**一个片段（`pos` 必须落在片段边界上，或等于总长）。
    ///
    /// 复杂度 O(k)（k = 片段数）—— 见模块文档的「平衡：重建，不是旋转」。
    /// 追加是它在 `pos == total_bytes` 时的特例，走同一条路径而不是两份实现：
    /// 分两份迟早有一份先烂。
    ///
    /// # 合并
    ///
    /// 插入后由 [`normalize_pieces`] 统一合并（**唯一的合并实现**）。第一版在
    /// 这里就地做了「改左邻长度 + 删右邻」，行尾数由另一条分支算，结果与
    /// `normalize` 的口径不一致（合并后行数丢了）—— 单测抓出来的。
    pub fn insert_at(&mut self, pos: ByteOffset, piece: Piece) -> &mut Self {
        debug_assert!(piece.len > 0, "空片段不该入树");
        debug_assert!(pos <= self.total_bytes(), "插入点越界：{pos} > {}", self.total_bytes());
        let pieces: Vec<Piece> = {
            let mut out: Vec<Piece> = Vec::with_capacity(self.piece_count() + 2);
            let mut acc = 0u64;
            let mut inserted = false;
            for p in self.all_pieces_full() {
                let p_start = acc;
                let p_end = acc + u64::from(p.len);
                acc = p_end;
                if !inserted && pos == p_start {
                    out.push(piece);
                    inserted = true;
                }
                if !inserted && p_start < pos && pos < p_end {
                    // 落在片段内部：一分为二，缝里插新片段。
                    let local = (pos - p_start) as u32;
                    out.push(Piece {
                        len: local,
                        lines: LINE_COUNT_UNKNOWN,
                        ..p
                    });
                    out.push(piece);
                    out.push(Piece {
                        offset: p.offset + u64::from(local),
                        len: p.len - local,
                        lines: LINE_COUNT_UNKNOWN,
                        ..p
                    });
                    inserted = true;
                } else {
                    out.push(p);
                }
            }
            if !inserted {
                // `pos == total_bytes`：追加。
                out.push(piece);
            }
            out
        };
        self.rebuild_keeping_anchors(&normalize_pieces(pieces));
        // 锚点：**就地平移**而不是整体重算。一条 `insert_at` 只在一个位置加了字节，
        // 所以 O(A) 的 `remap_anchors` 就够 —— 见那里与 `retarget_anchors` 的分工
        // （逐条编辑走这条便宜路；`apply_ops` 走「只动活动区间」那条）。
        self.anchors_after_insert(pos, u64::from(piece.len));
        self
    }

    /// 把 `[start, end)` 从序列里**删除**。返回被删掉的字节数（区间按总长裁剪）。
    ///
    /// 复杂度 O(k)。见模块文档。用「收集 → 重建」而不是「逐个原地删」，理由是：
    /// 后者要求「删掉一段之后，后面所有偏移立刻失效」这条修正处处正确，极易错一位
    /// （本模块第一版就错了：删 5 片里的 20 字节，结果总长少了 25）。一次收集 +
    /// 一次重建，**正确性只依赖一个循环**。
    pub fn remove_range(&mut self, start: ByteOffset, end: ByteOffset) -> u64 {
        let total = self.total_bytes();
        let start = start.min(total);
        let end = end.min(total);
        if start >= end {
            return 0;
        }
        let removed = end - start;
        let mut out: Vec<Piece> = Vec::with_capacity(self.piece_count());
        let mut pos = 0u64;
        for p in self.all_pieces_full() {
            let p_start = pos;
            let p_end = pos + u64::from(p.len);
            pos = p_end;
            if p_end <= start || p_start >= end {
                // 完全不在删除区间内：原样保留。
                out.push(p);
                continue;
            }
            // 左残段：区间起点之前的字节。
            if p_start < start {
                out.push(Piece {
                    len: (start - p_start) as u32,
                    // 切点可能落在行尾中间 —— 残段的行尾数不可信。
                    lines: LINE_COUNT_UNKNOWN,
                    ..p
                });
            }
            // 右残段：区间终点之后的字节。
            if p_end > end {
                let skip = (end - p_start) as u32;
                out.push(Piece {
                    offset: p.offset + u64::from(skip),
                    len: p.len - skip,
                    lines: LINE_COUNT_UNKNOWN,
                    ..p
                });
            }
        }
        // 重建后相邻残段可能变得可合并（例如删掉的正好是中间那段 Add），
        // 交给 `normalize_pieces` 一并处理。
        self.rebuild_keeping_anchors(&normalize_pieces(out));
        // 锚点：被删区间里的丢掉、之后的左移，全部标暂定（见 `remap_anchors`）。
        self.remap_anchors(start, end, -(removed as i64));
        removed
    }

    /// 规范化：合并所有可合并的相邻片段，丢掉空片段。幂等。
    ///
    /// O(n)。`insert_at` / `remove_range` 内部已经调过它，所以这个公开入口留给
    /// 「编辑事务结束」这类需要显式收口的场合。
    pub fn normalize(&mut self) -> &mut Self {
        let pieces: Vec<Piece> = self.all_pieces_full().collect();
        self.rebuild_keeping_anchors(&normalize_pieces(pieces));
        self
    }

    /// 中序遍历出**完整** `Piece`（含 `lines`）。
    fn all_pieces_full(&self) -> AllPiecesFull<'_> {
        let mut stack = Vec::with_capacity(16);
        push_left_spine(&mut stack, self.root.as_deref());
        AllPiecesFull { stack }
    }

    /// 由一条**已规范化**的片段序列建一棵平衡树。O(n)。
    ///
    /// 用「中点递归」而不是逐个插入：逐个插入是 O(n log n)，中点法是 O(n)
    /// 且天然平衡（左右子树节点数最多差 1）。
    ///
    /// **不带锚点**：锚点是「查询加速」，与结构无关。所以**生产路径不要直接用它** ——
    /// 用 [`rebuild_keeping_anchors`](Self::rebuild_keeping_anchors)，否则
    /// `anchors` 会被静默清空（P4a 踩过：1 GiB 上一次编辑之后锚点全丢）。
    fn build_balanced(pieces: &[Piece]) -> Self {
        Self {
            root: balanced_from(pieces),
            anchors: Vec::new(),
        }
    }

    /// 用一条新序列重建树，但**留住现有的锚点数组**。
    ///
    /// # 为什么要专门一个函数（这是一条实测出来的坑）
    ///
    /// `*self = Self::build_balanced(...)` 是一次整体赋值 —— 它连 `anchors`
    /// 一起换成空数组。而所有编辑路径（`insert_at` / `remove_range` /
    /// `replace_range` / `replace_all`）都是这么重建树的，于是「重建之后调
    /// `remap_anchors`」就变成了「在空数组上映射」：锚点全丢，下次查询回到
    /// 全文扫描（1 GiB 上 536 MB / 600 ms）。
    ///
    /// 把所有重建收口到这一个函数，就不可能有哪条路径再忘掉这一步 ——
    /// 与「唯一的合并实现」是同一条纪律。
    fn rebuild_keeping_anchors(&mut self, pieces: &[Piece]) {
        let old = std::mem::take(&mut self.anchors);
        *self = Self::build_balanced(pieces);
        self.anchors = old;
    }

    /// 按文档顺序摊平全部片段（含 `lines`）。O(k)。
    ///
    /// 供 [`crate::edit::apply_ops`] 用：一次事务只摊平**一次**、重建**一次**，
    /// 而不是逐条编辑各付一次 —— 那正是 P1 留下的 O(n·k) 债。
    pub fn pieces_in_order(&self) -> Vec<Piece> {
        self.all_pieces_full().collect()
    }

    /// 用一条新序列**整体替换**内容（规范化 + 中点重建各一次）。O(k)。
    ///
    /// 调用方保证 `pieces` 的字节顺序就是文档顺序；本函数会做规范化（合并相邻的
    /// 同源连续片段），所以传进来「该合的没合」也没关系。
    ///
    /// # 锚点
    ///
    /// 整体替换意味着**内容可能整篇都变了**，锚点的行号全部不可信 → 只留偏移 0
    /// 那个（行号恒为 0）。P4a 起的生产路径不再走这里做编辑（`edit::apply_ops`
    /// 改用 [`replace_range`](Self::replace_range)，只动活动区间），但它是
    /// `normalize` 一类「重建整棵树」的出口，语义上必须这么保守。
    pub fn replace_all(&mut self, pieces: Vec<Piece>) {
        self.rebuild_keeping_anchors(&normalize_pieces(pieces));
        self.invalidate_all_anchors();
    }

    /// 只换掉 `[start, end)` 覆盖的片段，前后缀**原样保留**（P4a：`apply_ops` 的生产路径）。
    ///
    /// `active` 是这段区间**替换之后**的内容（长度可以与 `end - start` 不同）。
    ///
    /// # 为什么需要它（实测出来的性能缺陷）
    ///
    /// `apply_ops` 原本的做法是「`pieces_in_order()` 摊平整棵树 → 在 `Vec` 上模拟 →
    /// `replace_all`」。逻辑正确，但开销是 **O(k) 次按值拷节点**：1 GiB 文件上
    /// 按键之后片段数是 2–3、常驻节点约 90 个，可每次提交仍然**摊平 90 个节点**，
    /// 实测 **220–240 ms/次**。`benches/edit` 用裸 `PieceTree`（1 片段）测不出来，
    /// 所以 P2/P3 的报告里它一直是 29–37 µs —— 基准测的那棵树不是用户的那棵树。
    ///
    /// 改成「只取活动区间」之后，同一次提交的成本是 `O(log k + 活动区间内的片段数)`。
    ///
    /// # 三个坐标坑（都踩过，写在这里省下一个人的两次调试）
    ///
    /// 1. **右后缀从旧内容的 `end` 取**，不是「新内容的终点」。用 `start + active_len`
    ///    会在纯插入时把后缀拼两遍、在删除时漏掉 `[新终点, end)`。
    /// 2. **活动区间的包络要取两种坐标的并集**：调用方给的 `EditOp::at` 是「应用当时」
    ///    的坐标，而这里的 `start`/`end` 是「事务开始时」的坐标。见 `edit::ops_envelope`。
    /// 3. **空区间必须向左扩一个字节**，否则 `chunks(a, a)` 返回空、插入点落在片段
    ///    内部时那一片根本不进活动序列 → 长度对、内容错位。同样在 `edit` 里处理。
    ///
    /// # 锚点
    ///
    /// 只作废 `[start, end)` 之后的那些（见 `remap_anchors`）。前后缀里的锚点
    /// **一个都不动** —— 那正是「只改活动区间」在查询侧的等价物。
    pub fn replace_range(&mut self, start: ByteOffset, end: ByteOffset, active: Vec<Piece>) {
        let total = self.total_bytes();
        let start = start.min(total);
        let end = end.min(total).max(start);
        let mut out: Vec<Piece> = Vec::with_capacity(self.piece_count() + active.len() + 2);
        // 前缀：`[0, start)`（跨 `start` 的那一片被切成两半，切过的一半行数未知）。
        self.extend_range(&mut out, 0, start);
        out.extend(active);
        // 后缀：**旧内容**的 `[end, total)` —— 三个坐标坑的第 1 条。
        self.extend_range(&mut out, end, total);
        // ── 先留住旧锚点，再换树（顺序错了会静默丢光锚点）──────────────
        //
        // `build_balanced` 造出的是一棵**不带锚点**的树（见它的注释），所以
        // `*self = Self::build_balanced(...)` 会把 `self.anchors` 一次清空。
        // 第一版就在这之后调 `remap_anchors`，等于在空数组上做映射 ——
        // 1 GiB 实测：编辑之后锚点数 = 1（只有「裂缝处」补的那个），
        // 下一次查询又读了 536 MB。
        self.rebuild_keeping_anchors(&normalize_pieces(out));
        // 锚点：`start` 之前的全部保留（内容没变），之后的全部平移/作废。
        let after = self.total_bytes();
        let delta = after as i64 - total as i64;
        self.remap_anchors(start, end, delta);
    }

    /// 把 `[start, end)` 覆盖的片段（两端切成精确边界）追加进 `out`。
    ///
    /// 与 [`chunks`](Self::chunks) 的区别：那个返回借用的 `PieceRef`（读取用），
    /// 这个把**拥有**的 `Piece` 推进调用方的容器（要拿去重建树）。`lines` 的语义
    /// 与 `Chunks` 一致：只有整片时才沿用，切过的一半是未知 —— 切点可能落在行尾中间。
    pub fn pieces_in_range_full(&self, start: ByteOffset, end: ByteOffset) -> Vec<Piece> {
        let mut out = Vec::new();
        self.extend_range(&mut out, start, end);
        out
    }

    /// [`pieces_in_range_full`](Self::pieces_in_range_full) 的内部形态。
    fn extend_range(&self, out: &mut Vec<Piece>, start: ByteOffset, end: ByteOffset) {
        for c in self.chunks(start, end) {
            out.push(Piece {
                source: c.source,
                offset: c.offset,
                len: c.len,
                lines: c.lines,
            });
        }
    }

    /// 结构性自检：汇总正确 + 平衡判据成立 + 相邻片段不可合并。
    ///
    /// 只在 `debug_assertions` 下真的检查（release 里是空函数）。
    /// **所有单测**在每个结构性操作之后调它；生产代码不调（成本 O(n)）。
    #[cfg(debug_assertions)]
    pub fn check_invariants(&self) {
        let (bytes, lines, _nodes, _last) = check_node(&self.root);
        debug_assert_eq!(bytes, self.total_bytes(), "根汇总与 total_bytes 不符");
        debug_assert_eq!(lines, self.total_lines(), "根汇总与 total_lines 不符");
    }

    /// release 下的空实现，让调用点不必写 `cfg`。
    #[cfg(not(debug_assertions))]
    pub fn check_invariants(&self) {}

    /// 供测试构造「中间有可合并对」的局面（绕过 `normalize`）。
    #[cfg(test)]
    fn rebuild_from(&mut self, pieces: Vec<Piece>) {
        self.rebuild_keeping_anchors(&normalize_pieces(pieces));
    }

    /// 供测试直接建一棵**未规范化**的树（验证 `normalize` 真的在合并）。
    #[cfg(test)]
    fn build_unchecked(pieces: Vec<Piece>) -> Self {
        Self::build_balanced(&pieces)
    }

    /// 供测试把锚点清空，强制下一次查询走 P3 的兜底路径。
    ///
    /// 唯一用途是「两条路径不能分叉」那条对拍
    /// （`backfilling_line_counts_keeps_the_tree_consistent`）：
    /// 锚点路径与 `ensure_all_lines` 路径必须给出同一个答案。
    #[cfg(test)]
    fn force_all_lines_known_for_test(&mut self) {
        self.anchors.clear();
    }
}

impl std::fmt::Debug for PieceTree {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PieceTree")
            .field("pieces", &self.piece_count())
            .field("bytes", &self.total_bytes())
            .field("lines", &self.total_lines())
            .field("lines_known", &self.lines_known())
            .finish()
    }
}

// ── 迭代器 ────────────────────────────────────────────────────────────────

/// [`PieceTree::all_pieces`] 的迭代器（只给 `PieceRef`）。
pub struct AllPieces<'a> {
    stack: Vec<&'a Node>,
}

impl Iterator for AllPieces<'_> {
    type Item = PieceRef;

    fn next(&mut self) -> Option<PieceRef> {
        let n = self.stack.pop()?;
        push_left_spine(&mut self.stack, n.right.as_deref());
        Some(PieceRef {
            source: n.piece.source,
            offset: n.piece.offset,
            len: n.piece.len,
            lines: n.piece.lines,
        })
    }
}

/// [`PieceTree::all_pieces_full`] 的迭代器（带 `lines`）。
struct AllPiecesFull<'a> {
    stack: Vec<&'a Node>,
}

impl Iterator for AllPiecesFull<'_> {
    type Item = Piece;

    fn next(&mut self) -> Option<Piece> {
        let n = self.stack.pop()?;
        push_left_spine(&mut self.stack, n.right.as_deref());
        Some(n.piece)
    }
}

/// 把 `node` 及其左子树全部压栈（中序遍历的标准起手）。
fn push_left_spine<'a>(stack: &mut Vec<&'a Node>, mut node: Option<&'a Node>) {
    while let Some(n) = node {
        stack.push(n);
        node = n.left.as_deref();
    }
}

/// [`PieceTree::chunks`] 的迭代器。
pub struct Chunks<'a> {
    /// 中序栈。栈顶是下一个要产出的节点（或下一个还要往上走的祖先）。
    stack: Vec<&'a Node>,
    /// 栈顶节点内「从哪开始取」的局部偏移（只有第一个非 0）。
    local: u64,
    /// 当前文档位置。
    pos: u64,
    /// 区间终点（文档坐标）。
    end: u64,
}

impl Chunks<'_> {
    fn done_iter() -> Self {
        Self {
            stack: Vec::new(),
            local: 0,
            pos: 0,
            end: 0,
        }
    }
}

impl Iterator for Chunks<'_> {
    type Item = PieceRef;

    fn next(&mut self) -> Option<PieceRef> {
        if self.pos >= self.end {
            return None;
        }
        let n = self.stack.pop()?;
        let local = std::mem::take(&mut self.local);

        let piece_remaining = u64::from(n.piece.len) - local;
        let take = piece_remaining.min(self.end - self.pos);
        debug_assert!(take > 0, "空片段不该出现在树里");

        // 弹出本节点后：压它的右子树的左脊（中序后继）。
        push_left_spine(&mut self.stack, n.right.as_deref());

        let out = PieceRef {
            source: n.piece.source,
            offset: n.piece.offset + local,
            // take ≤ piece.len ≤ u32::MAX，转换安全。
            len: take as u32,
            // 行数只对**整片**有意义：取了一半的片段无法报出「这一半有几行」
            // （切点可能落在行尾中间）。报「未知」而不是按比例摊 —— 摊出来的数字
            // 会被上层当成真值，而它是猜的（见 `Piece::countable_lines` 的注释）。
            lines: if local == 0 && take == u64::from(n.piece.len) {
                n.piece.lines
            } else {
                LINE_COUNT_UNKNOWN
            },
        };
        self.pos += take;
        debug_assert!(
            take == piece_remaining || self.pos >= self.end,
            "片段取了一半却还没到区间终点"
        );
        Some(out)
    }
}

// ── 规范化与自检 ──────────────────────────────────────────────────────────

/// 相邻两个片段能否合并（SPEC §6.2 的合并规则）。
#[inline]
fn can_merge(prev: &Piece, next: &Piece) -> bool {
    prev.source == next.source
        && prev.len > 0
        && next.len > 0
        // 偏移连续，且合并后不超过单片上限
        && prev.offset + prev.len as u64 == next.offset
        && (prev.len as u64 + next.len as u64) <= MAX_PIECE_LEN
}

/// 合并所有可合并的相邻片段、丢掉空片段。返回新序列（不建树）。
///
/// **本模块唯一的合并实现。** 插入/删除都经它，所以两条路径不可能给出不同答案。
fn normalize_pieces(pieces: Vec<Piece>) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::with_capacity(pieces.len());
    for p in pieces {
        if p.len == 0 {
            continue;
        }
        match out.last_mut() {
            Some(prev) if can_merge(prev, &p) => {
                // 两段都数过行尾才认总数，否则未知。
                prev.lines = if prev.lines_known() && p.lines_known() {
                    prev.lines + p.lines
                } else {
                    LINE_COUNT_UNKNOWN
                };
                prev.len += p.len;
            }
            _ => out.push(p),
        }
    }
    out
}

/// 中点递归建平衡树。
fn balanced_from(pieces: &[Piece]) -> Option<Box<Node>> {
    if pieces.is_empty() {
        return None;
    }
    let mid = pieces.len() / 2;
    let mut node = Node::new(pieces[mid]);
    node.left = balanced_from(&pieces[..mid]);
    node.right = balanced_from(&pieces[mid + 1..]);
    node.refresh();
    Some(Box::new(node))
}

/// 全树重算汇总（只在前邻合并时调用：那一步改了某片段的长度，它的祖先缓存全失效）。
fn refresh_all(node: &mut Option<Box<Node>>) {
    let Some(n) = node.as_mut() else {
        return;
    };
    refresh_all(&mut n.left);
    refresh_all(&mut n.right);
    n.refresh();
}

// ── 行号查询的辅助 ────────────────────────────────────────────────────────

/// 「从片段取字节」的通道 —— 行号查询唯一需要的外部能力。
///
/// # 为什么是一个 trait 而不是两个闭包参数
///
/// [`PieceTree::line_of_offset`] 要两件东西：一片的**行尾数**（缓存用）与一片的**字节**
/// （偏移落在一片中间时做片内扫描）。两者来自同一个地方（mmap 或修改缓冲），
/// 拆成两个 `FnMut` 参数会让调用方写两份几乎相同的闭包，而且无法共享内部状态
/// （例如「最近一次读过的片段」）。
///
/// 用它还能让单测塞一个**直接数 `&[u8]`** 的实现，于是「行号语义」可以在没有文件、
/// 没有 `Document` 的情况下逐字节对拍 —— 这是本模块最重要的那条测试的支点。
pub trait PieceSource {
    /// 这一片**整片**的行尾数（未知时数一遍）。读不出来返回 `None`。
    fn count(&mut self, piece: &Piece) -> Option<u64>;

    /// 这一片的全部字节（副本）。读不出来返回 `None`。
    ///
    /// 返回 `Vec<u8>` 而不是借用：`Original` 片段的字节在 mmap 窗口里，
    /// 窗口可能在扫这一片的过程中被换掉（`SegmentedMap::read_at` 收 `&mut self`），
    /// 借用活不过下一次读取。
    fn bytes(&mut self, piece: &Piece) -> Option<Vec<u8>>;

    /// 这一片**从片内偏移 `from` 起、最多 `len` 个字节**（外加 1 个前瞻字节）。
    ///
    /// # 为什么不能只用 `bytes_upto`（P4a 的第二次实测）
    ///
    /// `bytes_upto(piece, upto)` 只能表达「从**片头**读到 `upto`」。锚点窗口长 8 MiB，
    /// 而 1 GiB 的文档只有 1 个片段 —— 「读窗口」若走 `bytes_upto`，就等于「从片头
    /// 读到窗口末尾」，128 个窗口要读 128 × 平均 512 MiB = **17 GB**。实测正是这个数
    /// （`probe_1gib_p4a` 的 ①：17,448,304,704 字节）。
    ///
    /// 所以锚点路径必须能表达「片内**区间**」。约定：
    ///
    /// - 返回 `min(len + 1, 片内剩余)` 个字节（多 1 个给末尾 CRLF 的宽度裁决）；
    /// - 少于 `len` 表示读不出来（`None` 或短读都算失败，调用方不猜）。
    fn bytes_at(&mut self, piece: &Piece, from: u64, len: u64) -> Option<Vec<u8>> {
        // 默认实现：读整片再切。**生产路径（`Document`）会覆盖它**，只读需要的那段；
        // 这里退化成整片是「正确但慢」，测试装置与一次性调用点够用。
        //
        // 切出来的长度必须**恰好**是 `min(len + 1, 片内剩余)`：多 1 个给末尾 CRLF 的
        // 宽度裁决，且**不能**多给（多给的字节会被当成「窗口之后还有字节」，
        // 而那会让 `count_eols_prefix` 把窗口末端的 `\r` 当 CRLF 数进去）。
        let all = self.bytes(piece)?;
        let start = (from as usize).min(all.len());
        let end = ((from + len) as usize).min(all.len());
        let n = (end - start + 1).min(all.len() - start);
        Some(all[start..start + n].to_vec())
    }

    /// 这一片**前 `upto + 1` 个字节**（多了不要）。
    ///
    /// # 为什么必须只读这一段
    ///
    /// 片内扫描要知道「片内前 `upto` 字节里有几条行尾」。若为此读**整片**，
    /// 「查一个偏移的行号」在单片 4 GiB 的文档上就要读 4 GiB —— 那与「读全文」
    /// 没有区别，正是本项目要消灭的东西。所以传 `upto` 下去，由调用方只读需要的那段。
    ///
    /// # 契约是「**恰好** `min(upto + 1, 片长)` 个字节」
    ///
    /// 多读的 1 字节是为 [`count_eols_prefix`] 服务的：`upto` 恰好落在 CRLF 的 `\r`
    /// 与 `\n` 之间时，必须看到那个 `\n` 才能判断这条行尾「整条是否落在范围内」。
    ///
    /// # 为什么第一版是「默认退回 `bytes`（整片）」—— 那次踩坑
    ///
    /// 默认实现曾经是 `self.bytes(piece)`，于是**返回整片**。看起来无害（多给字节
    /// 总能截），但它丢掉了「`upto` 之后没有字节了」这个信息：`"a\r\n"` 查偏移 2
    /// 时整片给 `[97, 13, 10]`，截到 `limit = 2` 后仍能看到那个 `\n`，于是这条
    /// CRLF 被当成「整条落在 `[0, 2)` 内」数进去 —— 答案 1，而真值是 0。
    /// 修法是让默认实现**也遵守截断契约**（见下），于是「多 1 个」永远是
    /// 「窗口之外还有字节」的证据，而不是「原本就在同一片里」。
    fn bytes_upto(&mut self, piece: &Piece, upto: u64) -> Option<Vec<u8>> {
        let all = self.bytes(piece)?;
        // `upto + 1`：末尾那条 CRLF 的行尾宽度要看 `upto` 之后那一个字节。
        let n = ((upto as usize).saturating_add(1)).min(all.len());
        Some(all[..n].to_vec())
    }
}

/// 闭包形式的 [`PieceSource`]：`(数行数, 取字节)`。
///
/// 给测试与一次性调用点用 —— 生产路径（`Document`）自己实现那个 trait。
pub struct FnSource<C, B>
where
    C: FnMut(&Piece) -> Option<u64>,
    B: FnMut(&Piece) -> Option<Vec<u8>>,
{
    /// 数一整片的行尾。
    pub count: C,
    /// 借出一整片。
    pub bytes: B,
}

impl<C, B> PieceSource for FnSource<C, B>
where
    C: FnMut(&Piece) -> Option<u64>,
    B: FnMut(&Piece) -> Option<Vec<u8>>,
{
    fn count(&mut self, piece: &Piece) -> Option<u64> {
        (self.count)(piece)
    }

    fn bytes(&mut self, piece: &Piece) -> Option<Vec<u8>> {
        (self.bytes)(piece)
    }

    fn bytes_upto(&mut self, piece: &Piece, upto: u64) -> Option<Vec<u8>> {
        let all = (self.bytes)(piece)?;
        // `upto + 1`：末尾那条 CRLF 的行尾宽度要看 `upto` 之后那一个字节。
        // 只截到 `upto` 会让 `"a\r\n"` 在 `upto = 2` 时把 `\r` 当成裸 CR 数进去
        // （正确结果是 0，因为那条 CRLF 整条没有落在 `[0,2)` 内）——
        // 被 `line_of_offset_matches_the_reference_on_edge_cases` 抓出来。
        let n = ((upto as usize).saturating_add(1)).min(all.len());
        Some(all[..n].to_vec())
    }
}

/// 按 `(来源, 来源偏移, 长度)` 精确找节点（第二次下降）。
///
/// 用「来源 + 偏移 + 长度」而不是文档偏移：调用方手上只有 `Piece`，没有它在文档里的
/// 位置，而回填正是从 `Piece` 出发的。三字段相同必然唯一（同源同偏移同长的两片不可能
/// 同时存在 —— 那样它们会被规范化合并）。
fn find_by_source<'a>(node: &'a mut Option<Box<Node>>, piece: Piece) -> Option<&'a mut Node> {
    let n = node.as_mut()?;
    if same_piece(&n.piece, &piece) {
        return Some(n);
    }
    if let Some(hit) = find_by_source(&mut n.left, piece) {
        return Some(hit);
    }
    find_by_source(&mut n.right, piece)
}

/// 两片是否「同一片」：同源、同偏移、同长度。
///
/// 三字段相同必然唯一 —— 同源同偏移同长的两片若同时存在，`normalize_pieces`
/// 会把它们合并掉（不变量 2），所以这个判据可以当作「精确找回那一片」。
#[inline]
fn same_piece(a: &Piece, b: &Piece) -> bool {
    a.source == b.source && a.offset == b.offset && a.len == b.len
}

/// 数 `bytes[..limit)` 里**整条**落下的行尾条数（与 `index::count_eols_in` 同口径）。
///
/// # 判据（这一条对拍过，不要改）
///
/// 一条行尾占 `[首字节, 首字节 + 宽度)`，它属于 `[0, limit)` 的条件是
/// **`首字节 + 宽度 <= limit`**。宽度取的是**真实宽度**（要看 `limit` 之后那个字节）：
///
/// - `limit` 指着 CRLF 里的 `\n`（`limit = 首字节(CR) + 1`）时，这条 CRLF **不算**；
/// - 同理，`limit` 指着那个 `\r`（`limit = 首字节`）时也不算 —— 它还没开始。
///
/// # 这里的第一版是错的（值得记）
///
/// 第一版把「`\r` 后面是不是 `\n`」判成 `i + 1 < limit`，也就是**只看范围内**的字节。
/// 于是 `"aa\nbbb\r\ncc"` 在 `limit = 7`（指着那个 `\n`）时，那个 `\r` 被当成裸 CR
/// 数了一条，答案 2 —— 而 `index::count_eols_in` 给的是 1。
///
/// 正确的读法是：宽度由**真实的后继字节**决定（哪怕它在 `limit` 之外），
/// 然后才判断「整条是否落在范围内」。`index` 的 `EolCounter` 收尾时
/// `resolve_against` 多读 1 字节就是这个意思。所以这里也要读 `bytes[limit]`。
///
/// # 但「后继字节不可用」与「后继不是 `\n`」是两件事
///
/// `limit == bytes.len()` 意味着调用方**没有**提供后继字节 —— 那不是「后继不是
/// `\n`」，而是「不知道」。本函数的约定是：**窗口必须覆盖完整的那条行尾**，
/// 所以末位 `\r` 一律**不算**（它整条不可能落在 `[0, limit)` 内：`\r` 的宽度
/// 至少是 1，而 `limit == 首字节 + 1` 时它已经超界；若它后面什么都没有，
/// 那它是文件最后一个字节，`limit` 也已经到末尾，同样不该算 —— 那条行尾之后
/// 没有字节，「下一行」不存在）。
///
/// 这一条被 `line_of_offset_matches_the_reference_on_edge_cases` 的
/// `case=[97, 13, 10] offset=2` 钉住：`"a\r\n"` 查偏移 2 必须是 0 行尾
/// （CRLF 整条占 `[1, 3)`，`1 + 2 > 2`）。
fn count_eols_prefix(bytes: &[u8], limit: u64) -> u64 {
    let limit = (limit as usize).min(bytes.len());
    let mut n = 0u64;
    let mut i = 0usize;
    while i < limit {
        let w = match bytes[i] {
            // 真实宽度：`\r` 后面是不是 `\n` —— 即使在 `limit` 之外也要看。
            b'\r' if bytes.get(i + 1) == Some(&b'\n') => 2,
            b'\r' => 1,
            b'\n' => 1,
            _ => {
                i += 1;
                continue;
            }
        };
        if i + w > limit {
            // 这条行尾整条没有落在范围内（CRLF 的后半越界，或 CR 恰好压在边界上）。
            break;
        }
        n += 1;
        i += w;
    }
    n
}

/// 数**整片**的行尾数（`count_eols_prefix` 的 `limit = len` 特例）。
///
/// 单独一个函数是因为它比带 `limit` 的版本少一次边界判断，而它跑在
/// 「第一次访问某一片」的热路径上。
pub fn count_lines_of_bytes(bytes: &[u8]) -> u64 {
    count_eols_prefix(bytes, bytes.len() as u64)
}

/// 第 `n` 条行尾之后的那个位置（片内相对偏移）。不存在（`n` 超出或后面没有字节）返回 `None`。
fn nth_line_start(bytes: &[u8], n: u64) -> Option<u64> {
    if n == 0 {
        return Some(0);
    }
    let mut seen = 0u64;
    let mut i = 0usize;
    while i < bytes.len() {
        let w = match bytes[i] {
            // 与 `count_eols_prefix` **同一套判据**：宽度看真实后继字节。
            b'\r' if i + 1 < bytes.len() && bytes[i + 1] == b'\n' => 2,
            // 末尾的裸 `\r`：后继不可知 → **不算一条行尾**。
            //
            // 这条和 `count_eols_prefix` 的第 1866–1877 行注释是同一个约定：
            // 「后继字节不可用」与「后继不是 `\n`」是两件事，本层只能假设
            // 「不知道」。若这里把它算成一条，就会出现「数行尾时不算、找行首时算」
            // ——于是 `in_piece` 与按照本函数走的扫描对不上，后面每一行错一位。
            //
            // P4b 实测：随机编辑历史里 `offset_of_line(27)` 差 1，根因正是这两处
            // 判据不一致（片段以 `\r` 结尾时）。
            b'\r' if i + 1 >= bytes.len() => {
                break;
            }
            b'\r' | b'\n' => 1,
            _ => {
                i += 1;
                continue;
            }
        };
        i += w;
        seen += 1;
        if seen == n {
            // 最后一条行尾之后没有字节 → 那一行不存在（`"a\n"` 只有一行）。
            return (i < bytes.len()).then_some(i as u64);
        }
    }
    None
}

/// 递归自检：返回 `(子树字节数, 子树行尾数, 子树节点数, 最后一片)`。
#[cfg(debug_assertions)]
fn check_node(node: &Option<Box<Node>>) -> (u64, u64, u64, Option<Piece>) {
    let Some(n) = node else {
        return (0, 0, 0, None);
    };
    assert!(n.piece.len > 0, "空片段不该入树");
    let (lb, ll, lb_nodes, l_last) = check_node(&n.left);
    let (rb, rl, rb_nodes, r_last) = check_node(&n.right);
    assert_eq!(n.sub_bytes, lb, "缓存 sub_bytes 与左子树不符");
    assert_eq!(n.sub_lines, ll, "缓存 sub_lines 与左子树不符");

    // 相邻片段不可合并（不变量 2）。
    if let Some(prev) = l_last {
        assert!(!can_merge(&prev, &n.piece), "可合并的相邻片段出现在左边界");
    }
    if let Some(first) = first_piece(&n.right) {
        assert!(!can_merge(&n.piece, &first), "可合并的相邻片段出现在右边界");
    }

    let total_nodes = lb_nodes + 1 + rb_nodes;
    // 平衡判据按**节点数**：`build_balanced` 的中点递归保证「左右节点数最多差 1」。
    assert!(
        lb_nodes * 4 <= total_nodes * DELTA + 1,
        "左子树过重：left={lb_nodes} total={total_nodes}"
    );
    assert!(
        rb_nodes * 4 <= total_nodes * DELTA + 1,
        "右子树过重：right={rb_nodes} total={total_nodes}"
    );

    let last = r_last.or(Some(n.piece));
    (
        lb + u64::from(n.piece.len) + rb,
        ll + n.piece.countable_lines() + rl,
        total_nodes,
        last,
    )
}

#[cfg(debug_assertions)]
fn first_piece(node: &Option<Box<Node>>) -> Option<Piece> {
    let mut cur = node.as_deref();
    loop {
        let n = cur?;
        if n.left.is_none() {
            return Some(n.piece);
        }
        cur = n.left.as_deref();
    }
}

#[cfg(test)]
mod tests;
















