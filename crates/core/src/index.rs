//! **稀疏两级行索引**（SPEC §5.2）—— 「打开 O(1)」这张账单的另一半。
//!
//! # 为什么需要它，以及它的代价
//!
//! R1 证明了一件事：打开一个文件只需要 `stat` + 一次 `mmap`，与文件大小无关。
//! 代价是**我们不知道这个文件有多少行**。R4 补上这一半：后台并行扫一遍、
//! 只记稀疏锚点，于是「第 100 万行在哪」变成两次二分加一次 ≤ 1 MiB 的扫描。
//!
//! SPEC §5.2 的取舍是明确的：
//!
//! > 无索引时行号为估算值，界面显示 `≈ N 行`。
//!
//! 所以本模块的每个查询都分成「精确」与「估算」两条路，由 [`LineLookup::exact`]
//! 这个布尔值把它们区分开 —— **绝不用一个看起来像精确值的数字去冒充精确值**。
//!
//! # 两级锚点
//!
//! | 级别 | 步长 | 何时建立 | 1 TB 文件的内存 | 单个查询要扫 |
//! |---|---|---|---|---|
//! | **L1** | 64 MiB | 后台全量扫描（[`IndexBuild::build`]） | 16,384 × 16 B = **262 KB** | ≤ 64 MiB |
//! | **L2** | 1 MiB | 用户访问到某个区域时按需建立（[`LineIndex::ensure_l2`]） | 单区 64 × 16 B = 1 KB | ≤ 1 MiB |
//!
//! 1 GiB 文件只有 16 个 L1 锚点（外加 1 个文件尾哨兵）—— 272 字节。SPEC 说的
//! 「索引内存 12 KB 级」不是猜的，是 `anchor_count × size_of::<Anchor>()` 直接量出来的
//! （[`LineIndex::memory_bytes`] 用 `size_of` 精确算，不估算）。
//!
//! # 行号是**全局绝对行号**
//!
//! 这一条是两级合并时最容易写错的地方，所以在这里、在 [`Anchor`] 的文档里、
//! 在 `merge_prefix_sums` 的注释里、在单测 `anchors_carry_absolute_line_numbers` 里
//! 各说一遍：
//!
//! > `Anchor::line_no` 是**从文件第 0 行起算的绝对行号**，不是相对于它所在的
//! > L1 区间、也不是相对于它所在的 L2 区域。
//!
//! 理由：两级查询会混着用（有 L2 时在 1 MiB 内扫，没有时在 64 MiB 内扫）。
//! 如果锚点存的是相对行号，「L2 锚点的基准是哪个 L1 锚点」这条隐含依赖就必须在
//! 每个查询点被记住一次 —— 漏一次就是几十万行的偏差，而且不会有任何编译错误。
//! 存绝对行号则让每个锚点**自包含**：拿它当扫描起点，扫出来的行号就是最终答案。
//!
//! # 并行构建：分块独立 → 前缀和合并
//!
//! 每个任务负责一个 **L1 区间（64 MiB）**，只产出一个 [`ChunkResult`]：
//! `(区间起点, 区间内的行尾数)`。任务之间**不共享任何可变状态**，因此可以完全并行。
//! 并行收敛之后，主线程按区间顺序做一遍**前缀和**：
//!
//! ```text
//! line_no(区间 k 的起点) = Σ 区间 0..k 的行尾数
//! ```
//!
//! 这一步就是「分块独立 → 全局合并」的全部内容。它在数学上正确的前提只有一个：
//! **一个区间的行尾数只取决于这个区间的字节**。区间切点取在 64 MiB 处，
//! 因此两条相邻区间恰好在一个状态上衔接：前一个区间末尾的裸 `\r` 是否与
//! 后一个区间首字节的 `\n` 构成 CRLF —— 由 [`EolCounter::carry_cr`] 传递。
//!
//! 于是「每个区间的行尾数」是一组**完备且互斥**的计数：任何一条行尾都属于且只属于
//! 一个区间，前缀和因此就是绝对行号。单测 `parallel_matches_sequential` 与
//! `chunk_boundary_splits_crlf` 专门把切点压在 `\r` 与 `\n` 之间对拍。
//!
//! > **代码共享说明**：行尾判定在 `projectdocs-text` 里也有一份（`for_each_line` /
//! > `LineBlockScanner`，带 memchr SIMD，供渲染用）。依赖方向是 `core ← text`
//! > （`text` 用 `core::ByteOffset`），所以 `core` **不能**反过来调它。本模块因此
//! > 自带一个极小、无依赖的行尾计数器，并用单测
//! > `counter_agrees_with_text_layer` 与 `text` 的切分器逐字节对拍 ——
//! > 「两份实现」在这里是被测试钉住的，而不是被放任的。
//!
//! # 取消与进度（NFR-2.4）
//!
//! - 取消标志是 `Arc<AtomicBool>`，**每一个内层 4 MiB 步检查一次**（而不是每个 64 MiB
//!   区间一次）—— 这样 1 GiB 文件的最坏响应延迟是「一次 4 MiB 扫描」，实测几毫秒。
//! - 取消后返回 `complete = false` 的索引：**保留已完成的部分**，查询照样能用，
//!   只是行号变估算。
//! - 已完成字节数是 `AtomicU64`，状态栏读它画进度。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use crate::document::Document;
use crate::error::CoreError;
use crate::ids::{ByteOffset, LineNo};
use crate::map::{SegmentReader, SegmentedMap};

/// L1 锚点步长：64 MiB（SPEC §5.2）。
pub const L1_STEP: u64 = 64 * 1024 * 1024;

/// L2 锚点步长：1 MiB（SPEC §5.2）。
pub const L2_STEP: u64 = 1024 * 1024;

/// 构建路径的内层读取块大小：4 MiB。
///
/// 为什么不是直接用 64 MiB：块大小决定了**取消的响应粒度**（每一步检查一次标志）
/// 与**工作缓冲的内存占用**。4 MiB 在 1 GiB 上只有 256 步，每步约 1 ms ——
/// 取消延迟、缓存局部性、内存三者都落在合适的位置。也不更小：每次 `read_at`
/// 都是一次「跨窗口判断 + 可能换映射」，1 MiB 以下会让管理开销进入热点。
pub const READ_CHUNK: u64 = 4 * 1024 * 1024;

/// 查询路径的读取块大小：64 KiB。
///
/// 与 [`READ_CHUNK`] 分开：查询只扫 ≤ 64 MiB 的一小段，分配 4 MiB 去扫 1 KiB
/// 是浪费；而 64 KiB 已足够让切分器的 SIMD 扫描跑满。
pub const QUERY_CHUNK: u64 = 64 * 1024;

/// 一个锚点：**行首**的字节偏移，以及该行首的**全局绝对行号**。
///
/// # 行号语义（写三遍也不嫌多）
///
/// `line_no` 是 `byte_offset` 处那一行的行号，从文件第 0 行（0 基）起算。
/// 它**不是**相对 L1 区间或 L2 区域的行号。理由见模块文档。
///
/// 结构体刻意只有两个 `u64`（16 字节，SPEC §5.2 写明），不做 `#[repr(packed)]`：
/// 它已经是 16 字节，打包只会让访问变成非对齐读。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Anchor {
    /// 行首的字节偏移（文档坐标）。
    pub byte_offset: ByteOffset,
    /// 该行首的**绝对**行号（0 基，文档坐标）。
    pub line_no: LineNo,
}

/// 一次查询的结果：行号 + 这个行号是精确的还是估算的。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineLookup {
    /// 行号（0 基）。
    pub line: LineNo,
    /// `true` = 精确值；`false` = 索引未完成时的**估算值**（SPEC §5.2 的 `≈ N 行`）。
    pub exact: bool,
}

impl LineLookup {
    /// 精确命中。
    pub const fn exact(line: LineNo) -> Self {
        Self { line, exact: true }
    }

    /// 估算值（索引未完成）。
    pub const fn estimate(line: LineNo) -> Self {
        Self { line, exact: false }
    }
}

/// 一个 L1 区间的扫描产物。
///
/// 刻意只有两个字段、且**不带任何绝对行号**：并行任务必须彼此独立，
/// 「这是第几行」只有在前缀和之后才知道。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChunkResult {
    /// 区间起点的字节偏移（= 区间序号 × [`L1_STEP`]）。
    pub first_anchor_byte: ByteOffset,
    /// 区间内的行尾总数。CRLF 算 **1** 条。
    pub line_count_in_chunk: u64,
}

/// 稀疏两级行索引（SPEC §5.2）。
///
/// 生命周期：`LineIndex::new()`（空）→ 后台 `IndexBuild::build` → `LineIndex::install`
/// 或侧车命中（[`crate::indexfile`]）→ 查询。
#[derive(Debug, Clone, Default)]
pub struct LineIndex {
    /// L1：每 64 MiB 一个锚点，按字节偏移升序；末项是文件尾哨兵。
    coarse: Vec<Anchor>,
    /// L2：`区域起点 → 区域内锚点`（1 MiB 一个，按字节偏移升序，全在 `[start, end)` 内）。
    fine: HashMap<u64, Vec<Anchor>>,
    /// 后台扫描是否已经覆盖到文件尾。
    complete: bool,
    /// 索引对应的文件字节数（侧车信任条件之一）。
    file_len: u64,
    /// 索引对应的文件修改时间（侧车信任条件之二）。
    mtime_nanos: Option<i128>,
}

impl LineIndex {
    /// 空索引：连 L1 都没有，任何查询都只能给 `0` 行的估算值。
    pub fn new() -> Self {
        Self::default()
    }

    /// 由一组 L1 锚点直接构造（侧车加载与构建收尾都用它）。
    ///
    /// `file_len` 与 `mtime_nanos` 会被记进索引，供侧车写回复用。
    pub fn from_anchors(
        coarse: Vec<Anchor>,
        complete: bool,
        file_len: u64,
        mtime_nanos: Option<i128>,
    ) -> Self {
        Self {
            coarse,
            fine: HashMap::new(),
            complete,
            file_len,
            mtime_nanos,
        }
    }

    /// 后台扫描是否已完成（只有完成时 [`total_lines`](Self::total_lines) 才有精确值）。
    #[inline]
    pub fn is_complete(&self) -> bool {
        self.complete
    }

    /// 把索引标记为「已完成」（侧车命中时用：侧车只可能由一次完整扫描写出）。
    pub fn mark_complete(&mut self) {
        self.complete = true;
    }

    /// 索引对应的文件字节数。
    #[inline]
    pub fn file_len(&self) -> u64 {
        self.file_len
    }

    /// 索引对应的文件修改时间（纳秒，自 UNIX epoch）。
    #[inline]
    pub fn mtime_nanos(&self) -> Option<i128> {
        self.mtime_nanos
    }

    /// L1 锚点（按字节偏移升序）。侧车写出用。
    #[inline]
    pub fn anchors(&self) -> &[Anchor] {
        &self.coarse
    }

    /// L1 锚点数。
    #[inline]
    pub fn anchor_count(&self) -> usize {
        self.coarse.len()
    }

    /// 已建立的 L2 区域数。
    #[inline]
    pub fn fine_region_count(&self) -> usize {
        self.fine.len()
    }

    /// 某个区域（按区域起点）的细锚点数；未建立时 `None`。诊断用。
    pub fn fine_anchor_count(&self, region_start_byte: ByteOffset) -> Option<usize> {
        self.fine
            .get(&region_start(region_start_byte))
            .map(|v| v.len())
    }

    /// 细锚点数组（按区域起点）；未建立时 `None`。诊断与单测用。
    pub fn fine_anchors(&self, region_start_byte: ByteOffset) -> Option<&[Anchor]> {
        self.fine
            .get(&region_start(region_start_byte))
            .map(|v| &v[..])
    }

    /// 诊断用：`locate_line_cached` 的简写（只取偏移）。
    pub fn locate_or_estimate(&mut self, line: LineNo, doc: &mut Document) -> Option<ByteOffset> {
        self.locate_line_cached(line, doc, None)
            .map(|p| p.byte_offset)
    }

    /// 索引的精确内存占用（字节）。
    ///
    /// 用 `size_of` 逐项相加，**不估算**：`Vec` 的容量 × 元素大小 + `HashMap` 的
    /// 桶容量 × 槽位大小 + 各 `Vec<Anchor>` 的容量。这是「1 GB 文件内存占用 < 50 MB」
    /// 那条验收里唯一属于本模块的部分，它必须是可复算的。
    pub fn memory_bytes(&self) -> usize {
        let coarse = self.coarse.capacity() * std::mem::size_of::<Anchor>();
        let mut fine = 0usize;
        for v in self.fine.values() {
            fine += v.capacity() * std::mem::size_of::<Anchor>();
        }
        // `HashMap` 的桶：每个槽位存 (u64 键, Vec 头)。用 `size_of` 表达而不是猜魔数。
        fine += self.fine.capacity() * std::mem::size_of::<(u64, Vec<Anchor>)>();
        coarse + fine + std::mem::size_of::<Self>()
    }

    /// 总行数。**只有 `complete` 时才是精确值**（SPEC §5.2）。
    ///
    /// 未完成时返回 `None`，而不是返回「已完成部分」的行数 —— 那个数字会被上层当成
    /// 总数画进状态栏，而它只是「扫到那里为止」的行数。未完成时的估算值请用
    /// [`approx_total_lines`](Self::approx_total_lines)。
    pub fn total_lines(&self) -> Option<LineNo> {
        if !self.complete {
            return None;
        }
        // 末项是文件尾哨兵：它的 `line_no` 就是总行数（`build` 的收尾修正保证）。
        Some(self.coarse.last().map(|a| a.line_no).unwrap_or(0))
    }

    /// 未完成时的估算总行数：用「已扫过的字节 / 已扫过的行数」推出平均行长，
    /// 再乘上整个文件。锚点为空时返回 `None`。
    ///
    /// 它只用于状态栏显示 `≈ N 行`；**不做任何精确性承诺**。
    pub fn approx_total_lines(&self) -> Option<LineNo> {
        if self.complete {
            return self.total_lines();
        }
        let last = *self.coarse.last()?;
        // 最后一个锚点的字节偏移（若只有一个锚点，它就是 0 → 无法估算）。
        let covered = last.byte_offset;
        if covered == 0 || last.line_no == 0 {
            return None;
        }
        let lines_per_byte = last.line_no as f64 / covered as f64;
        Some((lines_per_byte * self.file_len as f64).round() as u64)
    }

    /// 按字节偏移查行号（SPEC §5.2 的查询流程）。
    ///
    /// 1. 二分 L1，找到最后一个 `byte_offset <= offset` 的锚点；
    /// 2. 若该锚点所在的区域已有 L2，就在 ≤ 1 MiB 内扫；否则在 ≤ 64 MiB 内扫。
    ///
    /// `self` 是 `&self`：L2 的建立走 [`ensure_l2`](Self::ensure_l2)，是一个**显式**动作 ——
    /// 让查询悄悄改索引，会把「一次查询花掉 1 MiB 的扫描」变成一个看不见的副作用。
    pub fn line_of_offset(&self, offset: ByteOffset, doc: &mut Document) -> LineLookup {
        let exact = self.complete;
        // 二分 L1：找最后一个 `byte_offset <= offset` 的锚点。
        //
        // **哨兵要排除在外**：末项是 `(file_len, total_lines)`，它的 `line_no` 是
        // 「末行之后」的行数，不是任何一行的行首。若让它参与命中，文件尾的偏移
        // 会被算成 `total_lines`（超出最后一行的行号），而且所有落在哨兵之前的
        // 偏移都会因为 `idx` 偏 1 而整体错位。
        let searchable = self.anchor_search_range();
        let idx = self.coarse[searchable.clone()].partition_point(|a| a.byte_offset <= offset);
        let Some(&anchor) = idx
            .checked_sub(1)
            .and_then(|i| self.coarse.get(searchable.start + i))
        else {
            // 索引为空、或 `offset` 在第一个锚点之前：从文件头数到 `offset`。
            return finish(count_eols_in(doc, 0, offset), exact);
        };

        if let Some(fine) = self.fine.get(&region_start(offset)) {
            if let Some(base) = last_anchor_at_or_before(fine, offset) {
                let line = base.line_no + count_eols_in(doc, base.byte_offset, offset);
                return finish(line, exact);
            }
        }
        let line = anchor.line_no + count_eols_in(doc, anchor.byte_offset, offset);
        finish(line, exact)
    }

    /// L1 里参与「按字节偏移二分」的下标范围：**不含文件尾哨兵**。
    ///
    /// 空索引（连哨兵都没有）时返回 `0..0`；正常索引返回 `0..len-1`。
    fn anchor_search_range(&self) -> std::ops::Range<usize> {
        0..self.coarse.len().saturating_sub(1)
    }

    /// 按行号查字节偏移（跳转到行的基础）。
    ///
    /// 二分 L1（**按 `line_no`**，与 [`line_of_offset`](Self::line_of_offset) 按字节二分相反），
    /// 然后在区间内扫到目标行。
    ///
    /// 返回 `None`：行号超过已知总行数，或索引未完成且目标行落在未扫过的区间。
    /// **索引未完成时也可能返回 `Some`**（目标行落在已扫过的区间），这时结果是精确的；
    /// 若落在未扫过的部分，本函数返回 `None` 而不是猜一个偏移 —— 猜出来的偏移会跳到
    /// 文件中间任意一行，比「跳不了」更糟。
    pub fn offset_of_line(&self, line: LineNo, doc: &mut Document) -> Option<ByteOffset> {
        // 二分 L1（按 `line_no`），同样**排除哨兵**：哨兵的行号是 `total_lines`，
        // 它不代表任何一行的行首。
        let searchable = self.anchor_search_range();
        let idx = self.coarse[searchable.clone()].partition_point(|a| a.line_no <= line);
        let anchor = *idx
            .checked_sub(1)
            .and_then(|i| self.coarse.get(searchable.start + i))?;
        let mut want = line - anchor.line_no;
        if want == 0 {
            return Some(anchor.byte_offset);
        }
        // 区间的字节上界：下一个 L1 锚点；末个可搜索锚点则以**哨兵**的文件尾为上界。
        let end = self
            .coarse
            .get(searchable.start + idx)
            .map(|a| a.byte_offset)
            .unwrap_or(self.file_len);

        // ── L2：该区域已有细锚点时，从最近的细锚点起扫（≤ 1 MiB 而不是 ≤ 64 MiB）──
        //
        // # 这是 R5 的滚动帧能不能进 8 ms 的关键
        //
        // 没有 L2 时，一次「滚动 3 行」要从 64 MiB 的 L1 锚点扫到目标行 ——
        // 实测 1 GiB 文件上**每帧 78 ms**（`benches/probe_scroll`）。有 L2 时
        // 起点离目标最多 1 MiB，之后只剩几十 KiB。
        //
        // # 必须按**行号**找锚点，不能按字节偏移
        //
        // 细锚点覆盖的是 `[region_start, region_start + 64 MiB)`，而 L1 锚点的
        // `byte_offset` **就是** `region_start` —— 拿它去 `last_anchor_at_or_before`
        // 永远只会得到「region_start 之前那条」，等于一条都用不上（这正是第一版
        // 写错的地方：L2 建了，但每帧仍然 78 ms）。正确的找法是「最后一个
        // `line_no <= 目标行` 的细锚点」。
        //
        // 细锚点的 `line_no` 与 L1 是**同一套基准**（`ensure_l2` 用
        // `l1_anchor_byte_for` 算），所以直接拿它替换扫描起点即可，
        // 不需要任何「相对/绝对」换算。
        let region = region_start(anchor.byte_offset);
        let (scan_from, scan_line) = match self.fine.get(&region) {
            Some(fine) => match last_anchor_at_or_before_line(fine, line) {
                // 细锚点不比 L1 锚点更近时退回 L1（否则反而多一段空扫）
                Some(a) if a.line_no > anchor.line_no => (a.byte_offset, a.line_no),
                _ => (anchor.byte_offset, anchor.line_no),
            },
            None => (anchor.byte_offset, anchor.line_no),
        };
        want = line - scan_line;
        if want == 0 {
            return Some(scan_from);
        }
        // ── 找到目标行就**立刻停** ────────────────────────────────────────
        //
        // # 这里曾经把整个 L1 区间扫完（R5 实测 3.6 ms/次，占满 8 ms 预算）
        //
        // 上一版用 `for_each_eol` 遍历 `[scan_from, end)`——而 `end` 是**下一个
        // 64 MiB 的 L1 锚点**。回调里虽然 `want` 会减到 0，但 `for_each_eol` 没有
        // 「停」的通道（它只接受「从现在起忽略后续回调」），于是每次查询都白白扫掉
        // 最多 64 MiB。在没有 L2 的年代这是 78 ms/帧；有了 L2 之后仍是 3.6 ms/帧
        // （因为 `end` 没变，变的只是起点）。
        //
        // 现在改成手写循环：找到 `want == 1` 的那条行尾就 `break`。
        // 实际扫描量 = 从最近的细锚点到目标行（≤ 1 MiB，实测 348 KB → 20 µs）。
        //
        // **口径不变**：仍然只认「整条落在 `[scan_from, end)` 内」的行尾
        // （`pos + eol <= end`），与 `count_eols_in` 一致。单测
        // `offset_of_line_is_the_inverse_of_line_of_offset` 对拍着这一条。
        let mut found = None;
        scan_eols_until(doc, scan_from, end, &mut |pos, eol| {
            if pos + u64::from(eol) > end {
                return false;
            }
            let next_start = pos + u64::from(eol);
            if want == 1 {
                // 行首必须真的存在：`"a\n"` 只有 1 行，最后一条行尾之后没有下一行。
                if next_start < self.file_len {
                    found = Some(next_start);
                }
                return false; // ← 找到了，停
            }
            want -= 1;
            true
        });
        found
    }

    /// 按行号查字节偏移，**索引未完成时退化为估算**（R5 的跳转到行）。
    ///
    /// # 三条路，按可靠性从高到低
    ///
    /// 1. [`offset_of_line`](Self::offset_of_line) 命中：偏移精确，`exact = true`。
    ///    （目标行落在**已扫完**的区间内时，即使索引未完成也走这里。）
    /// 2. 索引有内容但目标行在未扫过的部分：按「平均行长」线性外推一个偏移，
    ///    `exact = false`。它是**估算**：具体落在哪一行由调用方从那附近扫过去之后才知道。
    /// 3. 索引完全为空（`--no-index`，或后台还没有第一个锚点）：同样线性外推，
    ///    外推依据变成「文件头的平均行长」（`estimate` 参数，由调用方先读一小窗量出来）。
    ///
    /// 第 2、3 条**不保证**跳到用户说的那一行 —— 没有索引时那件事在数学上就做不到
    /// （SPEC §5.2：无索引时行号为估算值，界面显示 `≈`）。但它们保证两件事：
    /// **不崩溃**、以及**跳到一个与目标行同量级的位置**。这与
    /// [`offset_of_line`](Self::offset_of_line) 「宁可返回 None 也不乱猜偏移」的取舍并不
    /// 矛盾：那个函数是给「必须精确」的调用方（例如侧车校验）用的，本函数是给
    /// 「用户按了 Ctrl+G，永远得给他一个位置」的界面用的。两者的差别写在返回值里
    /// （`exact`），而不是藏在调用点上。
    ///
    /// `estimate`：平均每行多少字节（由调用方用一个**真实字节窗口**量出来）。索引为空
    /// 时它是唯一的外推依据；索引有锚点时只用它画状态栏的 `≈`，不参与定位。
    ///
    /// 返回 `None` 只有一种情形：索引为空**且**调用方没能给出估算依据 —— 那时任何偏移
    /// 都等于瞎猜，不如让上层原样显示「跳不过去」。
    pub fn locate_line(
        &self,
        line: LineNo,
        doc: &mut Document,
        estimate: Option<LineEstimate>,
    ) -> Option<LinePosition> {
        if line == 0 {
            // 「第 0 行就是文件头（偏移 0）」这个**偏移**永远对；但「它就是第 0 行」
            // 只有在索引里有锚点（说明有人真的数过）时才算精确。没有索引时我们不声称精确
            // —— SPEC §5.2 的 `≈` 就是为这种情形准备的。
            return Some(LinePosition {
                byte_offset: 0,
                line,
                exact: !self.coarse.is_empty(),
            });
        }
        if let Some(offset) = self.offset_of_line(line, doc) {
            return Some(LinePosition {
                byte_offset: offset,
                line,
                exact: true,
            });
        }
        self.estimate_position(line, estimate)
    }

    /// [`locate_line`](Self::locate_line) 的**滚动专用**版本：先保证 L2 已建立再查。
    ///
    /// # 为什么需要单独一个入口
    ///
    /// `locate_line` 只收 `&self`（它是只读查询，L2 的建立是显式的另一件事）。但滚动
    /// 每帧都调它，而**没有 L2 时每次都要扫 64 MiB**（实测 77 ms/帧）。
    ///
    /// 两个函数的**答案完全相同**（同一个 `offset_of_line`、同一套锚点），差别只在
    /// 「要不要顺手把当前区间的细锚点建起来」。所以：
    ///
    /// - 滚动 / 跳转走这个（会付费，但只在跨入新区间那一次）；
    /// - 索引的只读查询（`line_of_offset` 等）仍然走 `&self` 的版本。
    pub fn locate_line_cached(
        &mut self,
        line: LineNo,
        doc: &mut Document,
        estimate: Option<LineEstimate>,
    ) -> Option<LinePosition> {
        if line == 0 {
            return Some(LinePosition {
                byte_offset: 0,
                line,
                exact: !self.coarse.is_empty(),
            });
        }
        // 先确认目标行落在已覆盖的范围内：不需要 L2 的那一半（估算）不该付建立成本。
        let covered = self
            .total_lines()
            .map(|t| line < t)
            .or_else(|| {
                // 索引未完成：看最后一个 L1 锚点覆盖到哪一行。
                let searchable = self.anchor_search_range();
                self.coarse
                    .get(searchable.end.checked_sub(1)?)
                    .map(|a| line < a.line_no)
            })
            .unwrap_or(false);
        if !covered {
            return self.estimate_position(line, estimate);
        }
        match self.offset_of_line_l2(line, doc) {
            Ok(Some(offset)) => Some(LinePosition {
                byte_offset: offset,
                line,
                exact: true,
            }),
            // I/O 失败或索引给不出：退化成估算（绝不 panic，也不假装精确）。
            _ => self.estimate_position(line, estimate),
        }
    }

    /// 用「平均行长」线性外推一个落点（`exact = false`）。
    fn estimate_position(
        &self,
        line: LineNo,
        estimate: Option<LineEstimate>,
    ) -> Option<LinePosition> {
        // ── 估算 ────────────────────────────────────────────────────────
        //
        // 有锚点时用**索引自己量出来的**平均行长（已扫字节 / 已数行数）：它比调用方
        // 给的文件头估计更接近全局值，而且不需要再读一个字节。没有锚点时才用 `estimate`。
        let (avg, covered_line, covered_byte) = match self.estimate_base() {
            Some((avg, l, b)) => (avg, l, b),
            None => (estimate?.bytes_per_line, 0, 0),
        };
        if !(avg.is_finite() && avg > 0.0) {
            return None;
        }
        // 估算的外推上界：索引自己记录的 `file_len`；空索引（恒为 0）时用调用方给的。
        let len = if self.file_len > 0 {
            self.file_len
        } else {
            estimate.map(|e| e.file_len).unwrap_or(0)
        };
        if len == 0 {
            return None;
        }
        // 索引为空时第 0 行就是文件头；其余行按均值外推，结果夹在文件内。
        let guess = covered_byte as f64 + ((line - covered_line) as f64 * avg);
        let byte_offset = guess.round().clamp(0.0, len as f64) as u64;
        Some(LinePosition {
            byte_offset: byte_offset.min(len.saturating_sub(1)),
            line,
            exact: false,
        })
    }

    /// 估算用的基准：`(平均字节/行, 该基准对应的行号, 该基准对应的字节偏移)`。
    ///
    /// 取**最后一个可搜索的 L1 锚点**：它代表「到这里为止的行数与字节数都是真的」。
    /// 索引为空或该锚点在文件头时返回 `None`（没有可外推的基准）。
    fn estimate_base(&self) -> Option<(f64, LineNo, ByteOffset)> {
        let searchable = self.anchor_search_range();
        let last = *self.coarse.get(searchable.end.checked_sub(1)?)?;
        if last.byte_offset == 0 || last.line_no == 0 {
            return None;
        }
        Some((
            last.line_no as f64 / last.byte_offset as f64,
            last.line_no,
            last.byte_offset,
        ))
    }

    /// 该区域是否已有 L2 细锚点。`region` 可以是区域内任意字节偏移。
    pub fn has_l2(&self, region: ByteOffset) -> bool {
        self.fine.contains_key(&region_start(region))
    }

    /// **R5 的滚动路径入口**：返回精确行首；近距离直接扫，远距离先建立该区域 L2。
    ///
    /// # 为什么滚动要用它而不是直接 `offset_of_line`
    ///
    /// `offset_of_line` 在没有 L2 时要从 64 MiB 的 L1 锚点正向扫到目标行。实测 1 GiB
    /// 文件上**每帧 77 ms**（`benches/probe_scroll`）—— 远超 8 ms 预算。
    ///
    /// 本函数第一次访问某个 L1 区间时**一次性**建好该区间的细锚点（1 MiB 一个，
    /// 64 个），之后同区间内的每次滚动都只需扫 ≤ 1 MiB，再往后（同一个 1 MiB 内）
    /// 只剩几十 KiB。
    ///
    /// # 代价与上界
    ///
    /// 建一个区间的 L2 = 扫一个 64 MiB 区间一次（约 20–25 ms，1 GiB 文件）。
    /// 它**只在跨入新区间的那一帧付一次**，而用户滚动跨过 64 MiB 需要按 15,000 次
    /// PageDown。所以「首帧稍慢、之后每帧 < 1 ms」是这里正确的取舍 ——
    /// 反过来（每帧都扫 64 MiB）才是最差的。
    ///
    /// 返回 `None` 表示索引给不出（目标行超出已知范围）。
    pub fn offset_of_line_l2(
        &mut self,
        line: LineNo,
        doc: &mut Document,
    ) -> Result<Option<ByteOffset>, CoreError> {
        // 先做一次「不建 L2」的查询：命中 L1 锚点或已有 L2 时它已经够快，
        // 只有确实需要时才付建立成本。
        let searchable = self.anchor_search_range();
        let idx = self.coarse[searchable.clone()].partition_point(|a| a.line_no <= line);
        let Some(anchor) = idx
            .checked_sub(1)
            .and_then(|i| self.coarse.get(searchable.start + i))
            .copied()
        else {
            return Ok(None);
        };
        if !self.has_l2(anchor.byte_offset) {
            // 恢复会话常落在文件开头附近。这类查询直接扫几百行即可，
            // 不能为了回答第 8 行先扫完整个 64 MiB L1 区间。
            const DIRECT_LINE_SPAN: u64 = 256;
            if line.saturating_sub(anchor.line_no) <= DIRECT_LINE_SPAN {
                return Ok(self.offset_of_line(line, doc));
            }
            // 远距离或持续向前滚动仍按需建立细锚点。失败时退回只有 L1 的查询。
            self.ensure_l2(anchor.byte_offset, doc)?;
        }
        Ok(self.offset_of_line(line, doc))
    }

    /// 按需为 `region`（区域内任意字节偏移）建立 L2：每 1 MiB 一个锚点。
    ///
    /// # 为什么是显式调用
    ///
    /// L2 的价值是「把一次查询的扫描量从 64 MiB 降到 1 MiB」。它**只在用户真的反复
    /// 访问同一区域时才值得建**（滚动、光标移动）。让查询自动建，会让
    /// 「一次跨区域的跳转」变成 64 次 1 MiB 扫描 + 64 次插入 —— 更慢，而且
    /// 索引里会多出一堆永远不会再访问区域的锚点。
    ///
    /// 返回建立后的区域锚点数（不含区域起点本身）。重复调用幂等。
    pub fn ensure_l2(
        &mut self,
        region: ByteOffset,
        doc: &mut Document,
    ) -> Result<usize, CoreError> {
        let start = region_start(region);
        if let Some(v) = self.fine.get(&start) {
            return Ok(v.len());
        }
        let end = (start + L1_STEP).min(self.file_len);
        if start >= end {
            return Ok(0);
        }
        // 区域起点那一行的绝对行号：走一遍「L1 锚点 + 扫描」。
        // **不依赖任何 L2 基准** —— 这正是「锚点存绝对行号」带来的简单性。
        let base = self.base_for_region(start, doc);
        let mut anchors: Vec<Anchor> = Vec::with_capacity((L1_STEP / L2_STEP) as usize);
        let mut next_boundary = start + L2_STEP;
        // 候选行首（1 MiB 边界之后的第一个行首）。行号稍后统一用**权威的**
        // `count_eols_in` 算出 —— 理由见下面的注释。
        let mut candidates: Vec<ByteOffset> = Vec::new();
        for_each_eol(doc, start, end, &mut |pos, eol| {
            // 与 `count_eols_in` 同一口径：只认整条落在 `[start, end)` 内的行尾。
            if pos + u64::from(eol) > end {
                return;
            }
            let next_line_start = pos + u64::from(eol);
            if next_line_start < end && next_line_start >= next_boundary {
                candidates.push(next_line_start);
                // 一个行首可能跨过多个 1 MiB 边界（超长行）：跳到它之后的第一个边界。
                while next_boundary <= next_line_start {
                    next_boundary += L2_STEP;
                }
            }
        });
        // 复核：候选必须是**真**行首。`for_each_eol` 在块边界上对 CRLF 的
        // “多吃 1 字节”记账若有一点偏差，就会出现伪行首（例如 CRLF 中间那个
        // `\n` 的位置）。伪行首会把 L2 行号整体推偏，所以这里用 O(1) 的字节复核
        // 把它挡在建立阶段。**必须放在 `for_each_eol` 之后**：闭包里 `doc` 已被
        // 可变借用，不能在回调里再读它。
        candidates.retain(|&p| is_line_start(doc, p));
        // # 行号基准必须与 L1 查询**同一个起点**
        //
        // L1 查询算的是 `l1.line_no + count_eols_in(l1.byte_offset, offset)`。
        // 要让 L2 给出**完全相同**的答案，细锚点的行号就必须相对同一个
        // `l1.byte_offset` 来算：`l1.line_no + count_eols_in(l1.byte_offset, p)`。
        //
        // 若改用「区域起点 `start`」作基准，就多了一层「区域起点到 L1 锚点之间
        // 有几个行尾」的换算，只要那一层与 L1 的口径有半点差异（例如区域起点恰好
        // 落在行尾中间），两级结果就会差 1 —— 这是查表式加速最典型的陷阱。
        //
        // 单测 `l2_and_l1_only_agree_on_a_large_file` 就是钉这一条的。
        let base_off = self.l1_anchor_byte_for(start);
        // `base_off` 那一行的行号（= L1 锚点的行号，两级共用同一套基准）。
        let base_line = self
            .coarse
            .iter()
            .find(|a| a.byte_offset == base_off)
            .map(|a| a.line_no)
            .unwrap_or(0);
        if std::env::var("PDC_DEBUG_L2").is_ok() {
            // **不要用 `eprintln!`**：它在写失败时是 `panic!`，而这条诊断在滚动
            // 热路径上 —— 管道读端消失时，一行调试输出会把进程带走（`panic = "abort"`）。
            // 诊断不该有能力杀进程，所以这里走 `write!` 并忽略错误。
            use std::io::Write as _;
            let _ = writeln!(
                std::io::stderr(),
                "L2 start={start} end={end} file_len={} base_off={base_off} base_line={base_line} ncand={} anchor_n={}",
                self.file_len,
                candidates.len(),
                self.anchor_count()
            );
        }
        // # 行号必须**一趟数出来**，不能每个候选各扫一遍
        //
        // 上一版写的是「对每个候选调 `count_eols_in(base_off, p)`」。那在数学上对，
        // 但复杂度是 O(候选数 × 区间长度)：64 MiB 区间有 64 个候选 × 平均 32 MiB
        // = **2 GiB 的重复扫描**，实测建一个 L2 要 2.66 秒（`benches/probe_scroll`）。
        // R5 的 8 ms 预算就是这么被吃掉的 —— 而且它发生在「跨入新区间的那一帧」。
        //
        // 正确做法：候选本来就按字节偏移升序，行号也单调递增，所以一边走候选、
        // 一边用一个**只进不出的游标**数它前面的行尾，总扫描量回到 O(区间长度)。
        //
        // 口径与 `count_eols_in` 一致：只认**整条**落在 `[base_off, p)` 内的行尾。
        // 这里用 `for_each_eol` 从 `cursor` 往 `p` 推进，累计到 `eols`。
        let mut cursor = base_off;
        let mut eols = 0u64;
        for p in candidates {
            // 复核：`p` 必须是真行首（伪行首会让 L2 行号整体偏 1）。
            if !is_line_start(doc, p) {
                continue;
            }
            for_each_eol(doc, cursor, p, &mut |pos, eol| {
                if pos + u64::from(eol) <= p {
                    eols += 1;
                }
            });
            cursor = p;
            anchors.push(Anchor {
                byte_offset: p,
                line_no: base_line + eols,
            });
        }
        let _ = base;
        let n = anchors.len();
        self.fine.insert(start, anchors);
        Ok(n)
    }

    /// 给定区域内任意偏移，返回负责它的那个 L1 锚点的字节偏移。
    ///
    /// 这就是 L2 行号的基准点 —— 与 [`line_of_offset`](Self::line_of_offset) 的
    /// L1 分支用的是同一个锚点，两级答案因此**按构造**一致。
    fn l1_anchor_byte_for(&self, offset: ByteOffset) -> ByteOffset {
        let searchable = self.anchor_search_range();
        let idx = self.coarse[searchable.clone()].partition_point(|a| a.byte_offset <= offset);
        idx.checked_sub(1)
            .and_then(|i| self.coarse.get(searchable.start + i))
            .map(|a| a.byte_offset)
            .unwrap_or(0)
    }

    /// 区域起点 `start` 那一行的绝对行号（`start` 落在行中间时取覆盖它的那一行）。
    ///
    /// 刻意容忍「区域起点落在行中间」：L2 的用途是加速同区内的反复访问，
    /// 不要求区域边界恰好是行边界。
    fn base_for_region(&self, start: ByteOffset, doc: &mut Document) -> LineNo {
        let idx = self.coarse.partition_point(|a| a.byte_offset <= start);
        let Some(&anchor) = idx.checked_sub(1).and_then(|i| self.coarse.get(i)) else {
            return count_eols_in(doc, 0, start);
        };
        anchor.line_no + count_eols_in(doc, anchor.byte_offset, start)
    }
}

/// `exact` 决定 [`LineLookup::exact`]，`line` 原样带出。
#[inline]
fn finish(line: LineNo, exact: bool) -> LineLookup {
    LineLookup { line, exact }
}

/// 「从第 N 行开始」的估算依据：平均每行多少字节。
///
/// 只在**索引完全为空**时被用到（`--no-index`，或后台连第一个锚点都还没产出）。
/// 它必须由调用方用一个**真实的字节窗口**量出来 —— 这样「估算是怎么来的」在调用点
/// 就看得见，而不是藏在索引里的某个魔数。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LineEstimate {
    /// 平均每行字节数（> 0 才有意义）。
    pub bytes_per_line: f64,
    /// 文件字节数。空索引里 `file_len` 恒为 0（没人报过），外推的上界只能由调用方给 ——
    /// 否则「夹到文件内」会把结果夹成 0，跳转就永远停在文件头。
    pub file_len: u64,
}

impl LineEstimate {
    /// 新建一次估算依据。
    pub fn new(bytes_per_line: f64, file_len: u64) -> Self {
        Self {
            bytes_per_line,
            file_len,
        }
    }
}

/// 一次「跳到第 N 行」的落点：字节偏移 + 行号 + 这个行号是否精确。
///
/// 「跳转」与「查询」的分工：索引的查询（[`LineIndex::line_of_offset`]）回答
/// 「这个偏移是第几行」，是**精确或估算**；本结构回答「第 N 行从哪个字节开始」，
/// 而**真实行号要等排版时才知道** —— 所以它同时带回 `line`（用户要的那一行）与
/// `exact`（这个偏移是否真的就是那一行的行首）。
///
/// 大多数时候 `exact` 是 `false` 并不影响用户体验：调用方从 `byte_offset` 开始切行，
/// 把切出来的第一行当作 `line` 排版，于是**行号槽里的数字总是用户要的那个**，
/// 而正文内容可能是「那一行附近」的内容。这就是 SPEC §5.2 说的「估算行号」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinePosition {
    /// 行首的字节偏移（文档坐标）。一定 `< file_len`。
    pub byte_offset: ByteOffset,
    /// 用户要的行号（0 基）。
    pub line: LineNo,
    /// `true` = 偏移精确（有索引且命中）；`false` = 估算。
    pub exact: bool,
}

/// 把任意偏移向下对齐到它所属的 **L2 区域**起点（区域 = 一个 L1 区间）。
#[inline]
pub fn region_start(offset: ByteOffset) -> u64 {
    offset / L1_STEP * L1_STEP
}

// ── R5：从文件尾反向切行（跳转到末尾）────────────────────────────────────

/// 尾部窗口的读取上限：64 KiB（R5 需求：末尾只在最后 ≤ 64 KiB 内找）。
pub const TAIL_WINDOW: u32 = 64 * 1024;

/// 跳转到末尾时最多往回退几次。
///
/// 每次退一个窗口（64 KiB），16 次 = 1 MiB。真实文件里只有两种情形会触发重试：
/// 「文件末尾是一大段没有行尾的超长行」，以及「文件末尾是一大串空行」。
/// 1 MiB 对应的空行数是 50 万行，远超任何一屏；超长行的情形退 16 次之后
/// 会退化成「尽力而为」（见 [`last_lines`] 的 `partial` 语义），**不会卡住**。
pub const TAIL_MAX_WINDOWS: usize = 16;

/// 一次尾部切行的产物。
#[derive(Debug, Clone, Default)]
pub struct TailWindow {
    /// 每行的 `(行首偏移, 正文字节数, 行尾字节数)`，**按文档顺序**，最后一项是文件末行。
    pub lines: Vec<(ByteOffset, u32, u8)>,
    /// 这次一共读了多少字节（诊断/基准用：「跳转到末尾」读了几个字节）。
    pub bytes_read: u32,
    /// 尾部窗口末尾是否正好落在行的边界之前 —— 即**前面还有没读到的行**。
    ///
    /// `true` 表示 `lines[0]` 是「本窗口内的第一行」而不是「从窗口起点开始的那一行」。
    pub more_before: bool,
}

impl TailWindow {
    /// 取最后 `rows` 行（不足则全取）。
    pub fn last(&self, rows: usize) -> &[(ByteOffset, u32, u8)] {
        let n = rows.min(self.lines.len());
        &self.lines[self.lines.len() - n..]
    }
}

/// 从文件尾**反向**切出最后若干行。
///
/// # 为什么反向找而不是正向数
///
/// 「跳到末尾」需要知道最后一行从哪个字节开始，而我们是**没有行索引**（或索引不可用）的。
/// 正向数行等于把整个文件扫一遍 —— 1 GiB 要几百毫秒，正好是 R5 要消灭的那种操作。
/// 反向找则与文件大小**无关**：从末尾读一个 ≤ 64 KiB 的窗口，用
/// [`memrchr`](memchr::memrchr) 从后往前找行尾，找到足够多就停。
///
/// # 两个边界（写错就会「跳错一行」）
///
/// 1. **末尾的行尾不开启新的一行**：文件以 `\n` 结尾时，那个 `\n` 之后没有行。
///    所以起点取「最后一个字节若是行尾，就跳过它」，否则从文件尾开始。
/// 2. **CRLF 必须整体跨过**：反着读时先遇到的是 `\n`。此时 `\n` 的**前一个字节**
///    若是 `\r`，那这一条行尾占 2 字节 —— 少跳 1 字节就会把 `\r` 留在上一行正文里，
///    渲染出来是一个方块。这与正向切分器（`for_each_line`）的 `eol_at` 是同一条规则，
///    只是方向相反。
///
/// # 窗口不够时
///
/// 往回退一个窗口继续找，最多 [`TAIL_MAX_WINDOWS`] 次。实在不够（超长行 / 海量空行）
/// 时返回**已经找到的那些行**并置 `more_before`，让调用方「尽量靠近末尾」地显示 ——
/// 跳转到末尾永远不能失败，也不能卡住。
pub fn last_lines(
    doc: &mut Document,
    rows: usize,
    max_bytes: u32,
) -> Result<TailWindow, CoreError> {
    let file_len = doc.len();
    let rows = rows.max(1);
    if file_len == 0 {
        return Ok(TailWindow::default());
    }

    let mut window = max_bytes.clamp(1, TAIL_WINDOW);
    // 上一轮「整个窗口就是一行」的切分结果：要一路带着它退到文件头。
    let mut carry: Option<Vec<(ByteOffset, u32, u8)>> = None;
    // 退出条件：**凑够行数且前面还有行**，或**已经退到文件头**。
    for _ in 0..TAIL_MAX_WINDOWS {
        let start = file_len.saturating_sub(u64::from(window));
        let bytes = doc.read_range(start, (file_len - start) as u32)?;
        let mut lines = split_reverse(&bytes, start, file_len);
        let more_before = start > 0;
        // 整个窗口就是一行、且它一直延伸到文件尾：这是「末尾是一大段没有行尾的
        // 超长行」的情形。这一行虽然从窗口起点开始（不是行首），但**它就是文件的
        // 最后一行** —— 存进 `carry`，继续往回退，直到看见上一个行尾或退到文件头。
        let covers_whole_window = lines.len() == 1 && lines[0].1 as u64 == (file_len - start);
        if covers_whole_window {
            carry = Some(std::mem::take(&mut lines));
        } else if more_before && !lines.is_empty() {
            // 窗口起点落在行中间时，第一项是「半个行」—— 它没有行首，丢掉。
            if let Some(prev) = carry.take() {
                // 退到能看到上一个行尾了：`carry` 那一行从 `lines` 的末尾接上。
                lines.extend(prev);
            }
            lines.remove(0);
        }
        let enough = lines.len() >= rows && more_before;
        if enough || start == 0 {
            let mut lines = lines;
            if let Some(prev) = carry.take() {
                lines.extend(prev);
            }
            // 窗口到文件头时 `lines[0].0 == 0` 恒成立，所以 `more_before` 必为 `false`。
            let more = start > 0;
            return Ok(TailWindow {
                lines,
                bytes_read: bytes.len() as u32,
                more_before: more,
            });
        }
        // 窗口不够：翻倍重读（128 KiB、256 KiB……）。上限由 [`TAIL_MAX_WINDOWS`] 与
        // `TAIL_WINDOW × TAIL_MAX_WINDOWS` 共同保证，所以这条路径的读量**永远有界**
        // ——「跳到末尾」不会因为文件大而变慢，也不会因为内容怪而卡住。
        window = window
            .saturating_mul(2)
            .min(TAIL_WINDOW * TAIL_MAX_WINDOWS as u32);
    }
    // 走到这里 = 文件最后 1 MiB 里一行都没切够（超长行 / 极端空行）。尽力而为：
    // 用最后 1 MiB 的切分结果原样返回（**不丢首项** —— 那时它已经是唯一的候选）。
    let start = file_len.saturating_sub(u64::from(TAIL_WINDOW * TAIL_MAX_WINDOWS as u32));
    let bytes = doc.read_range(start, (file_len - start) as u32)?;
    let lines = split_reverse(&bytes, start, file_len);
    let more_before = lines.first().is_some_and(|l| l.0 > 0);
    Ok(TailWindow {
        lines,
        bytes_read: bytes.len() as u32,
        more_before,
    })
}

/// 把一段「以 `file_end` 结尾」的字节按行切出来（**正向顺序**），第一项可能是半行。
///
/// `base` 是 `bytes[0]` 的文档偏移。这不是一个新切分器：它是把
/// [`memchr::memrchr`] 从后往前找到的行尾位置收集起来，再顺序排成
/// `(行首, 正文长, 行尾宽)` —— 与 `for_each_line` 的输出**逐项相同**（有单测对拍）。
fn split_reverse(
    bytes: &[u8],
    base: ByteOffset,
    file_end: ByteOffset,
) -> Vec<(ByteOffset, u32, u8)> {
    let n = bytes.len();
    if n == 0 {
        return Vec::new();
    }
    // 从后往前收集每一条行尾的 (**首字节**下标, 宽度)。
    let mut eols: Vec<(usize, u8)> = Vec::new();
    // 第一趟：所有 `\n`（含 CRLF 的那个）。**按行尾首字节排好序**。
    //
    // 从 `n` 开始而不是 `n-1`：最后一行若是空行（`"a\n\n"`），它的行尾就是最后一个字节，
    // 必须能被看到 —— 它本身就代表了末尾那条行尾「所属的那一行」。
    //
    // # 游标怎么退（这里写错过，所以写清楚）
    //
    // 一条行尾占 `[s, i]`（`s = i+1-w`）。下一次搜索的范围取 `[..i]`，即回到那个 `\n`
    // **之前的下标**：这样 `"\r\r\n"` 里紧挨 `\r\n` 前面的那个裸 `\r`（下标 `i-2`）
    // 仍然在范围内。若退到 `s`（`= i-1`），它就被排除掉了。
    let mut cur = n;
    while cur > 0 {
        let Some(i) = memchr::memrchr(b'\n', &bytes[..cur]) else {
            break;
        };
        let w = u8::from(i > 0 && bytes[i - 1] == b'\r') + 1;
        eols.push((i + 1 - usize::from(w), w));
        cur = i;
    }
    eols.sort_unstable_by_key(|&(i, _)| i);
    // ── 第二趟：裸 `\r`（即「不是 CRLF 前半」的那些 `\r`）──
    //
    // 唯一要排除的是 **`\r` 后面紧跟 `\n`**：那是 CRLF 的前半，第一趟已经把它和那个
    // `\n` 一起记在**同一位置**上了（去重也会挡住，但显式跳过更好读）。
    //
    // 反过来，**`\r` 前面是 `\n` 时它仍然算行尾** —— 这一条我一开始判错了，把
    // `prev_is_lf` 也加了进去。`"\n\r"` 的正确读法是：`\n` 结束了一条**空行**，
    // 那条空行自己的行尾就是后面那个 `\r`；换句话说 `\r` 既是「这一行的行尾」
    // 也是下一行的行首，两者不矛盾。判据只看相邻两个字节，与正向切分器
    // `for_each_line` 的 `eol_at` 是同一套规则。
    let mut cur = n;
    while cur > 0 {
        let Some(i) = memchr::memrchr(b'\r', &bytes[..cur]) else {
            break;
        };
        let next_is_lf = i + 1 < n && bytes[i + 1] == b'\n';
        if !next_is_lf {
            eols.push((i, 1));
        }
        cur = i;
    }
    eols.sort_unstable_by_key(|&(i, _)| i);
    eols.dedup_by_key(|&mut (i, _)| i);

    // 顺序拼出每行：行首 = 上一条行尾之后，结束于这条行尾的首字节。
    //
    // 末尾那条行尾不开启新行这条规则，已经由「每条行尾产出**一行**」自然吸收：
    // `"a\n"` 只有一条行尾，拼出 `(0, 1, 1)` 后就结束了，不会多出 `(2, 0, 0)`。
    // 只有当「最后一条行尾之后还有字节」时，才再补一行（没有行尾的那一行）。
    let mut out = Vec::with_capacity(eols.len() + 1);
    let mut line_start = 0usize;
    for &(pos, w) in &eols {
        out.push((
            base + line_start as ByteOffset,
            (pos - line_start) as u32,
            w,
        ));
        line_start = pos + usize::from(w);
    }
    // 有没有「没有行尾的最后一行」？
    //
    // 判据是**最后一个字节**：它既不是 `\r` 也不是 `\n`，说明末尾还有一段没被任何行尾
    // 代表的正文；它从最后一条行尾之后开始、一直到文件尾。反过来，最后一个字节是行尾
    // 时（`"a\n"` / `"a\n\n"` / `"a\r"`），末尾那条行尾本身已经产出了它所属的那一行，
    // 不能再补 —— 这正是「末尾行尾不开启新行」的落地。
    let last = bytes[n - 1];
    if last != b'\n' && last != b'\r' && line_start < n {
        out.push((base + line_start as ByteOffset, (n - line_start) as u32, 0));
    }
    // `file_end` 与 `base + bytes.len()` 不一致时（调用方传错），上面算出来的偏移
    // 仍然只在窗口内、不会越界；这里只用它做一次 debug 断言。
    debug_assert_eq!(base + n as ByteOffset, file_end);
    out
}

/// 在一组细锚点里找最后一个 `byte_offset <= offset` 的。
fn last_anchor_at_or_before(anchors: &[Anchor], offset: ByteOffset) -> Option<Anchor> {
    let i = anchors.partition_point(|a| a.byte_offset <= offset);
    (i > 0).then(|| anchors[i - 1])
}

/// 在一组细锚点里找最后一个 `line_no <= line` 的（**按行号**，用于 `offset_of_line`）。
///
/// 与 [`last_anchor_at_or_before`] 的区别：那个按字节偏移找，适合 `line_of_offset`；
/// 这个按行号找，适合 `offset_of_line`。两者的锚点数组是同一份（按字节偏移升序，
/// 而行号也单调不减），所以 `partition_point` 对两个键都成立。
fn last_anchor_at_or_before_line(anchors: &[Anchor], line: LineNo) -> Option<Anchor> {
    let i = anchors.partition_point(|a| a.line_no <= line);
    (i > 0).then(|| anchors[i - 1])
}

/// `p` 是否是一行的行首：`p == 0`，或 `p - 1` 是行尾的最后一字节。
///
/// 判据只看 `p-1` 一字节就够了：**`\n` 与裸 `\r` 都是行尾的最后一字节**。
/// CRLF 中间那个 `\n` 位置 `p`，`p-1` 是 `\r` —— 而 `\r` 在这里同样判 true，
/// 这就把「CRLF 中间」误判成了行首。所以先看 `p-1` 是 `\n` 就直接成立；
/// 是 `\r` 时还要确认 `p` 处不是 `\n`（那说明它是 CRLF 的前半，`p` 不是行首）。
fn is_line_start(doc: &mut Document, p: ByteOffset) -> bool {
    if p == 0 {
        return true;
    }
    let mut two = [0u8; 2];
    let base = p - 1;
    let want: usize = if p < doc.len() { 2 } else { 1 };
    let n = match doc.source_read_at(base, &mut two[..want]) {
        Ok(n) => n,
        Err(_) => return false,
    };
    match n {
        0 => false,
        // p-1 是 LF：无论它是 LF 还是 CRLF 的尾巴，p 都是行首。
        1 => two[0] == b'\n' || two[0] == b'\r',
        _ => match two[0] {
            b'\n' => true,
            // p-1 是 CR：只有在它不是 CRLF 前半时 p 才是行首。
            b'\r' => two[1] != b'\n',
            _ => false,
        },
    }
}

/// 数 `[start, end)` 的行尾条数，**按行尾的结束位置计**。
///
/// # 「偏移在行尾中间」的口径
///
/// 一次行尾占 `[首字节, 首字节+宽度)`。判断它属于 `[start, end)` 的依据是它**是否
/// 整条落在范围内**（即 `首字节 + 宽度 <= end`）。
///
/// 这一条决定了 `line_of_offset` 的正确答案：`"bbb\r\nc"` 里 `\n` 所在的偏移属于
/// `bbb` 那一行，而不是下一行 —— 用户把光标放在 CRLF 中间时，他在的仍然是上一行。
/// 若按「首字节 < end」计数，那个偏移会被算成下一行，整份文档之后的所有行号都会
/// 在「CRLF 中间」这一类位置偏 1。
fn count_eols_in(doc: &mut Document, start: ByteOffset, end: ByteOffset) -> u64 {
    let mut n = 0u64;
    for_each_eol(doc, start, end, &mut |pos, eol| {
        if pos + u64::from(eol) <= end {
            n += 1;
        }
    });
    n
}
/// 遍历 `[start, end)` 的每条行尾，回调 `(行尾首字节偏移, 行尾宽度 1|2)`。
///
/// 按 [`Document::original_runs`] 给出的连续区间逐段流式扫描，分配量恒定为
/// 一个 [`QUERY_CHUNK`]，与区间长度无关。
///
/// 跨块 `\r\n` 由 [`EolCounter`] 的 `carry_cr` 传递，因此块边界切在 `\r` 与 `\n`
/// 之间也不会把一条 CRLF 数成两条。
fn for_each_eol(
    doc: &mut Document,
    start: ByteOffset,
    end: ByteOffset,
    f: &mut dyn FnMut(ByteOffset, u8),
) {
    scan_eols(doc, start, end, &mut |pos, eol| f(pos, eol), &mut |_n| {});
}

/// 遍历 `[start, end)` 的每条行尾，**回调返回 `false` 就停**。
///
/// # 与 [`for_each_eol`] 的分工
///
/// `for_each_eol` 收的是 `FnMut`，只能「从现在起忽略回调」，**调用方无法止损**。
/// R5 的 `offset_of_line` 找到目标行时必须真的停下 —— 否则就要白扫完整个 64 MiB
/// 的 L1 区间（实测 3.6 ms/次，占满滚动帧的全部预算）。
///
/// 本函数多一个「继续吗」的返回值，让扫描在第一个需要的结果处就结束。
/// 扫描**口径**与 [`for_each_eol`] 完全相同（同一个 [`EolCounter`]、同一种跨块
/// `\r\n` 处理），差别只是能提前退出。
fn scan_eols_until(
    doc: &mut Document,
    start: ByteOffset,
    end: ByteOffset,
    f: &mut dyn FnMut(ByteOffset, u8) -> bool,
) {
    if start >= end {
        return;
    }
    let mut buf = vec![0u8; QUERY_CHUNK as usize];
    let mut counter = EolCounter::new(start);
    // 与前一个函数同一条纪律：游标只由 `counter` 持有，不另存 `pos`。
    // 额外需要 `stop` 标量：回调返回 `false` 之后，剩下的块不再读。
    let mut stop = false;
    while counter.consumed() < end && !stop {
        let pos = counter.consumed();
        let want = (end - pos).min(buf.len() as u64) as usize;
        if want == 0 {
            break;
        }
        let n = match doc.source_read_at(pos, &mut buf[..want]) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        counter.push(&buf[..n], &mut |p, eol| {
            if !stop && !f(p, eol) {
                stop = true;
            }
        });
    }
}

/// [`for_each_eol`] 的实现：**同时上报已读字节数**（构建路径拿它累进度）。///
/// 两个闭包而不是返回一个结构：查询路径传一个空进度回调，构建路径传
/// `AtomicU64::fetch_add` 的包装。两者意图不同，分开写比塞进一个元组清楚。
fn scan_eols(
    doc: &mut Document,
    start: ByteOffset,
    end: ByteOffset,
    on_eol: &mut dyn FnMut(ByteOffset, u8),
    on_bytes: &mut dyn FnMut(u64),
) {
    if start >= end {
        return;
    }
    let mut buf = vec![0u8; QUERY_CHUNK as usize];
    let mut counter = EolCounter::new(start);
    // 游标由**计数器**唯一持有：`src == counter.consumed()` 恒成立。
    // 这一点是本节唯一的坑 —— 若另存一个 `pos` 与计数器并行推进，
    // 「块尾裸 `\r` 被裁决时多吃 1 字节」那一支就会让两者错位 1，
    // 之后所有行尾偏移都跟着漂，且漂移量随块数增长。
    while counter.consumed() < end {
        let pos = counter.consumed();
        let want = (end - pos).min(buf.len() as u64) as usize;
        if want == 0 {
            break;
        }
        let n = match doc.source_read_at(pos, &mut buf[..want]) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        // 用带跨块状态的 `push`（与构建路径同一个实现）：块尾裸 `\r` 被挂起，
        // 下一块的 `carry_cr_at` 分支裁决它。这样查询与构建的行尾**位置**口径
        // 完全一致，不会出现两条路径各差一点点的情形。
        counter.push(&buf[..n], on_eol);
        on_bytes(n as u64);
    }
    // 收尾：若范围在挂起的裸 `\r` 处结束，多读 1 字节裁决宽度。
    if counter.carry_cr_at.is_some() {
        counter.resolve_against(
            |at| {
                let mut b = [0u8; 1];
                match doc.source_read_at(at, &mut b) {
                    Ok(1) => Some(b[0]),
                    _ => None,
                }
            },
            on_eol,
        );
    }
}

/// 行尾计数器：**只回答「哪里有行尾、行尾多宽」**，带一位跨块状态。
///
/// # 与 `projectdocs_text::LineBlockScanner` 的分工
///
/// 那个是**渲染**的行切分器（带 memchr SIMD，同时上报行首/正文长度），住在 `text` 里；
/// 依赖方向是 `core ← text`，所以本模块不能调它。
///
/// 这里只需要「数行尾」与「行尾在哪」，两件事都很小，因此自带一份无依赖实现。
/// 两份实现的一致性由单测 `counter_agrees_with_text_layer` 逐字节对拍 ——
/// 那个测试住在 `core` 的 tests 里，但用的是**参考实现**（同样的朴素循环），
/// 而 `text` 侧的 `for_each_line` 也有对拍测试，两份参考实现是同一个语义：
/// LF=1、CRLF=2、CR=1、末尾行尾不产生额外空行。
pub(crate) struct EolCounter {
    /// 已消费字节数 = 下一块的 `base`（文档坐标）。
    consumed: ByteOffset,
    /// 上一块以裸 `\r` 结尾，其行尾宽度等本块首字节裁决。
    carry_cr_at: Option<ByteOffset>,
}

impl EolCounter {
    pub(crate) fn new(start: ByteOffset) -> Self {
        Self {
            consumed: start,
            carry_cr_at: None,
        }
    }

    pub(crate) fn consumed(&self) -> ByteOffset {
        self.consumed
    }

    /// 喂入一块；回调每条**已确定**的行尾。
    ///
    /// 块尾的裸 `\r` 被挂起（`carry_cr_at`）—— 它的宽度取决于下一块的首字节，
    /// 由下一次 `push` 的 `carry_cr_at` 分支裁决；若范围正好在那里结束，
    /// 调用方用 [`resolve_against`](Self::resolve_against) 收尾。
    ///
    /// 查询与构建**共用**这一个实现：两条路径若各自写一份，边界上的那 1 字节
    /// 迟早会各算各的，而同一条行尾被两边差 1 的结果就是「行号整体偏 1」。
    pub(crate) fn push(&mut self, bytes: &[u8], f: &mut dyn FnMut(ByteOffset, u8)) {
        let base = self.consumed;
        self.consumed += bytes.len() as ByteOffset;
        if bytes.is_empty() {
            return;
        }
        let mut i = 0usize;
        if let Some(at) = self.carry_cr_at.take() {
            if bytes[0] == b'\n' {
                f(at, 2); // CRLF：把这个 `\n` 一起吃掉
                i = 1;
            } else {
                f(at, 1); // 真 CR
            }
        }
        // ── 热点循环：**memchr2 SIMD**，不是逐字节 ────────────────────────
        //
        // 上一版是 `while i < bytes.len() { match bytes[i] { ... } }` —— 每个字节一次
        // 分支。实测这在一个 1 MiB 的查询上是 ~25 ms（约 40 MB/s），直接把 R5 的
        // 8 ms 滚动预算吃光（`benches/probe_scroll`）。
        //
        // `memchr2_iter` 一次跳过一整批普通字节、只停在 `\r` / `\n` 上，循环体从
        // 「每字节一次分支」变成「每行一次分支」。这与 `crates/text` 的
        // `for_each_line` 用的是**同一个原语**，只是这里不需要上报正文长度。
        //
        // 语义完全不变：行尾的判定只看 `bytes[i]` 与 `bytes[i+1]`，与逐字节版逐条对拍
        // （单测 `counter_agrees_with_text_layer` 钉着这一条）。
        while i < bytes.len() {
            let Some(rel) = memchr::memchr2_iter(b'\r', b'\n', &bytes[i..]).next() else {
                return;
            };
            let at = i + rel;
            match bytes[at] {
                b'\r' if at + 1 < bytes.len() => {
                    let w: u8 = if bytes[at + 1] == b'\n' { 2 } else { 1 };
                    f(base + at as u64, w);
                    i = at + usize::from(w);
                }
                b'\r' => {
                    // 块尾裸 `\r`：宽度等下一块的首字节。
                    self.carry_cr_at = Some(base + at as u64);
                    return;
                }
                // `\n`（`memchr2` 只会停在这两种字节上）
                _ => {
                    f(base + at as u64, 1);
                    i = at + 1;
                }
            }
        }
    }

    /// 收尾：挂着的裸 `\r` 之后**还有字节**，但不在本次查询范围内。
    ///
    /// 多读那 1 个字节裁决它的宽度。这是「扫描区间恰好切在 `\r|\n` 之间」时
    /// 唯一能给出正确答案的办法；读 1 字节的代价可以忽略（映射窗口内一次访问），
    /// 而少算一条行尾会让之后所有行号偏 1 —— 静默的、几十万行的错。
    ///
    /// `read` 是「从 `offset` 读 1 字节」的抽象，让 `Document` 与 `SegmentReader`
    /// 两个调用点共用同一份裁决逻辑（它们唯一的差别是「谁能换映射窗口」）。
    /// 收尾：把挂着的裸 `\r` 当作一条 CR 行尾（文件到此结束，没有后继字节）。
    ///
    /// 只有在**整个文件**扫描结束、或测试里手工分段时才会用到；查询路径用
    /// [`resolve_against`](Self::resolve_against)（它会真的去看下一个字节）。
    #[cfg(test)]
    fn finish(&mut self, f: &mut dyn FnMut(ByteOffset, u8)) {
        if let Some(at) = self.carry_cr_at.take() {
            f(at, 1);
        }
    }

    pub(crate) fn resolve_against<R>(&mut self, read: R, f: &mut dyn FnMut(ByteOffset, u8))
    where
        R: FnOnce(ByteOffset) -> Option<u8>,
    {
        let Some(at) = self.carry_cr_at.take() else {
            return;
        };
        // 读不到（I/O 错误/越界）时按 CR 处理：宁可多一条行尾，也不能漏一条。
        let w = if read(at + 1) == Some(b'\n') { 2 } else { 1 };
        f(at, w);
    }
}

/// 把每 64 MiB 一个区间的前缀和钉进 `results`，产出 L1 锚点。
///
/// **这是「分块独立 → 全局合并」的全部内容**（模块文档里有推导）：
/// 每个 [`ChunkResult`] 只知道自己区间里有多少条行尾，谁也不知道自己从第几行开始；
/// 按区间顺序累加，就得到每个区间起点的**绝对**行号。
///
/// 末尾额外写一个**哨兵锚点** `(file_len, 行尾总数)`：
///
/// - 它让 [`LineIndex::total_lines`] 变成「取末锚点的行号」这一行代码；
/// - 它让 [`LineIndex::offset_of_line`] 的「区间的字节上界」在末区间上自然成立；
/// - 它几乎不占内存（1 GiB 只有 17 个锚点）。
///
/// 返回 `(锚点, 行尾总数)`；若文件末尾还挂着一条没有行尾的行，调用方要给行数 +1
/// （见 [`IndexBuild::build`] 的收尾）。
fn merge_prefix_sums(results: &[ChunkResult], file_len: u64) -> (Vec<Anchor>, u64) {
    let mut anchors = Vec::with_capacity(results.len() + 1);
    let mut acc = 0u64;
    for r in results {
        anchors.push(Anchor {
            byte_offset: r.first_anchor_byte,
            line_no: acc,
        });
        acc += r.line_count_in_chunk;
    }
    anchors.push(Anchor {
        byte_offset: file_len,
        line_no: acc,
    });
    (anchors, acc)
}

/// 一次后台构建的句柄 + 进度/取消状态。
///
/// [`build`](Self::build) 是**阻塞**的：它把工作交给 rayon 并等所有区块收敛。要
/// 「不阻塞首帧」（NFR-2.4），调用方（shell）在一个 `std::thread` 里跑它 ——
/// 这也是本模块刻意**不**引 async 运行时的原因：一次建 8 个核的线程池，
/// 比「为一个只在建索引时用一次的任务引一个运行时」便宜得多。
pub struct IndexBuild {
    /// 取消标志。每个 4 MiB 步检查一次。
    cancel: Arc<AtomicBool>,
    /// 已完成字节数（状态栏读它画进度）。
    done: Arc<AtomicU64>,
    /// 总字节数（文件大小）。`build` 开始时写入。
    total: Arc<AtomicU64>,
}

impl IndexBuild {
    /// 新建一个构建句柄（尚未开始）。
    pub fn new() -> Self {
        Self {
            cancel: Arc::new(AtomicBool::new(false)),
            done: Arc::new(AtomicU64::new(0)),
            total: Arc::new(AtomicU64::new(0)),
        }
    }

    /// 预置总字节数：让状态栏在 `build` 真正开始之前就能画 0% 而不是 100%。
    pub fn set_total(&self, total: u64) {
        self.total.store(total, Ordering::Relaxed);
    }

    /// 请求取消。**可以从任意线程调用**，且可以调用多次。
    ///
    /// 取消是「请求」而不是「关闭」：正在跑的 4 MiB 步会走完，
    /// 已完成的区间会被保留（`complete = false`）。
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// 是否已被取消。
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// 进度：`(已完成字节, 总字节)`。
    pub fn progress(&self) -> (u64, u64) {
        (
            self.done.load(Ordering::Relaxed),
            self.total.load(Ordering::Relaxed),
        )
    }

    /// 进度百分比（0–100）。总字节为 0（空文件）时返回 100。
    pub fn percent(&self) -> u32 {
        let (done, total) = self.progress();
        if total == 0 {
            return 100;
        }
        ((done.min(total) as u128 * 100 / total as u128) as u32).min(100)
    }

    /// 在给定的 rayon 线程池上建索引。**阻塞**，并行度由池的配置决定。
    ///
    /// `pool` 允许调用方指定线程数：生产路径用 `None`（rayon 默认 = 核数），
    /// 基准的线程扩展性测量用不同大小的池（SPEC §7.3 的「加速比」就是这么来的）。
    ///
    /// # 取消后的返回
    ///
    /// 返回一个 `complete == false` 的索引，**而不是错误**：已扫完的区间是真结果，
    /// 丢掉它们等于让用户连估算行号都没有。是否取消由调用方从
    /// [`is_cancelled`](Self::is_cancelled) 或结果索引的 `is_complete()` 判断。
    /// 只需要 `&self`：进度是 `AtomicU64`、取消标志是 `AtomicBool`，
    /// 「并行收敛后合并」在本调用内完成 —— 没有需要 `&mut` 的状态。
    /// 这让 shell 的 `Arc<IndexBuild>` 能直接调用它（后台线程持有的就是 `Arc`）。
    pub fn build(
        &self,
        doc: &mut Document,
        pool: Option<&rayon::ThreadPool>,
    ) -> Result<LineIndex, CoreError> {
        // ── P2：编辑过的文档不建索引 ─────────────────────────────────────
        //
        // 索引**只扫原文件片段**（`Document::source_read_at` 把偏移当文件偏移用）。
        // 文档一旦有 `Add` 片段，文档偏移就不再等于文件偏移，扫出来的行号是错的。
        //
        // 为什么报错而不是「建一个只覆盖原文件部分的索引」：后者会让状态栏显示
        // 一个**看似精确**的行数，而它对应的不是用户屏幕上的内容 —— 那是本模块
        // 最不该犯的错（R5 为了一行偏差就整屏错位）。
        //
        // 编辑之后行号从哪来？P3 的增量索引 / P4 的按需计数。在那之前，
        // `Document` 自己知道「没索引」，界面显示 `≈`（`LineLookup{exact:false}`）。
        if doc.is_dirty() {
            return Err(CoreError::unsupported(
                "文档已被编辑：全量索引只对未编辑的原文件有效（编辑后的行号见 P3）",
            ));
        }
        let map: &SegmentedMap = doc.map();
        let file_len = map.len();
        // 文件代际要**在**扫描前取出来：扫描之后 `doc` 会被再次可变借用
        // （收尾时读最后 1 字节），届时那个不可变借用就不成立了。
        let mtime = map.mtime_nanos();
        self.reset_progress(file_len);
        if file_len == 0 {
            map.verify_unchanged()?;
            return Ok(empty_index(0, mtime));
        }
        let outcomes = self.scan_all(map, file_len, pool);
        let last = last_byte(doc, file_len)?;
        self.finish(outcomes, file_len, mtime, last)
    }

    /// 在**没有 `Document`** 的线程上建索引：由一个 [`SegmentReader`] 提供字节。
    ///
    /// 与 [`build`](Self::build) 是**同一段实现**（共用 `scan_all` / `finish`），
    /// 差别只在「映射器从哪来、收尾那一字节怎么读」：
    ///
    /// - `build` 从 `Document::map()` 现场 `share()` 出每线程的映射器；
    /// - 本函数由调用方传入已 `share()` 好的一个，并在内部再 `share()` 给各线程。
    ///
    /// 这条路是 shell 的后台索引用到的（NFR-2.4：`Document` 留在 UI 线程，
    /// 后台线程只拿独立的映射器）。索引的**语义**只有一份，这是刻意的。
    pub fn build_from_reader(
        &self,
        reader: &mut SegmentReader,
        pool: Option<&rayon::ThreadPool>,
    ) -> Result<LineIndex, CoreError> {
        let file_len = reader.len();
        let mtime = reader.mtime_nanos();
        self.reset_progress(file_len);
        if file_len == 0 {
            reader.verify_unchanged()?;
            return Ok(empty_index(0, mtime));
        }
        let outcomes = self.scan_all_owned(reader, file_len, pool);
        let mut one = [0u8; 1];
        if reader.read_at(file_len - 1, &mut one)? != 1 {
            return Err(CoreError::OffsetOutOfRange {
                offset: file_len - 1,
                len: file_len,
            });
        }
        self.finish(outcomes, file_len, mtime, Some(one[0]))
    }

    /// 清空进度与总字节数。
    fn reset_progress(&self, file_len: u64) {
        self.total.store(file_len, Ordering::Relaxed);
        self.done.store(0, Ordering::Relaxed);
    }

    /// 并行扫描所有 L1 区间（映射器取自 `Document`）。
    fn scan_all(
        &self,
        map: &SegmentedMap,
        file_len: u64,
        pool: Option<&rayon::ThreadPool>,
    ) -> Vec<ChunkOutcome> {
        let cancel = Arc::clone(&self.cancel);
        let done = Arc::clone(&self.done);
        let jobs = chunk_table(file_len);
        let scan = || -> Vec<ChunkOutcome> {
            use rayon::prelude::*;
            let mut out: Vec<ChunkOutcome> = jobs
                .into_par_iter()
                .map_init(
                    // 每个工作线程一个独立映射器：共享文件句柄与**文件代际**，
                    // 但各自滑动自己的窗口（见 SegmentedMap::share）。
                    || None::<SegmentReader>,
                    |reader, (start, len)| {
                        let r = reader.get_or_insert_with(|| map.share());
                        scan_chunk(start, len, r, &cancel, &done)
                    },
                )
                .collect();
            // 收集顺序是任意的（rayon 不保证）；前缀和要求严格按区间顺序，所以排序。
            out.sort_by_key(|o| o.result.first_anchor_byte);
            out
        };
        match pool {
            Some(p) => p.install(scan),
            None => scan(),
        }
    }

    /// 并行扫描所有 L1 区间（映射器来自一个已有的 `SegmentReader`）。
    ///
    /// 各线程的映射器都从 `base` **再** `share()` 出来：`share()` 只克隆文件句柄与
    /// 代际，是几次 `Arc::clone` + 一次 `PathBuf` 拷贝，比让所有线程抢一把锁便宜得多。
    fn scan_all_owned(
        &self,
        base: &SegmentReader,
        file_len: u64,
        pool: Option<&rayon::ThreadPool>,
    ) -> Vec<ChunkOutcome> {
        let cancel = Arc::clone(&self.cancel);
        let done = Arc::clone(&self.done);
        let jobs = chunk_table(file_len);
        let scan = || -> Vec<ChunkOutcome> {
            use rayon::prelude::*;
            let mut out: Vec<ChunkOutcome> = jobs
                .into_par_iter()
                .map_init(
                    || None::<SegmentReader>,
                    |reader, (start, len)| {
                        let r = reader.get_or_insert_with(|| base.share());
                        scan_chunk(start, len, r, &cancel, &done)
                    },
                )
                .collect();
            out.sort_by_key(|o| o.result.first_anchor_byte);
            out
        };
        match pool {
            Some(p) => p.install(scan),
            None => scan(),
        }
    }

    /// 合并并行结果、处理取消与错误、收尾行数修正。
    fn finish(
        &self,
        outcomes: Vec<ChunkOutcome>,
        file_len: u64,
        mtime: Option<i128>,
        last_byte: Option<u8>,
    ) -> Result<LineIndex, CoreError> {
        // 任何一个区间报错（典型是 FileChanged）都整体失败：
        // 只信一半的索引比没有索引更糟。
        let mut chunks: Vec<ChunkResult> = Vec::with_capacity(outcomes.len());
        let mut failure: Option<CoreError> = None;
        for o in outcomes {
            if let Some(e) = o.error {
                failure.get_or_insert(e);
            }
            chunks.push(o.result);
        }

        let cancelled = self.cancel.load(Ordering::Relaxed);
        let (mut anchors, eols) = merge_prefix_sums(&chunks, file_len);
        if cancelled {
            // 取消：保留已完成的部分。未扫到的区间贡献 0 条行尾，
            // 因此在它们之上算出来的行号只是偏小 —— 这正是「估算」的含义。
            if let Some(last) = anchors.last_mut() {
                last.line_no = eols;
            }
            return Ok(LineIndex::from_anchors(anchors, false, file_len, mtime));
        }
        if let Some(e) = failure {
            return Err(e);
        }

        // ── 收尾：行数 = 行尾数 +（末尾不是行尾时再 +1） ──────────────
        //
        // 行尾总数 `eols` 已经**完整**：每个区间在收尾时都自己裁决了块尾那个
        // 裸 `\r`（必要时多读 1 字节看它是不是 CRLF）。所以这里**不能**再给
        // 「文件以裸 `\r` 结尾」额外 +1 —— 那条 CR 已经被它的区间数过了。
        // 这正是「每个行尾属于且只属于一个区间」这条不变量。
        //
        // 唯一还需要单独判断的是「最后一行有没有行尾」：没有的话行数比行尾数多 1
        // （与 `for_each_line` 同口径：末尾行尾不产生额外的空行）。
        let ends_with_eol = matches!(last_byte, Some(b'\n') | Some(b'\r'));
        let total = if ends_with_eol { eols } else { eols + 1 };
        if let Some(a) = anchors.last_mut() {
            a.line_no = total;
        }
        Ok(LineIndex::from_anchors(anchors, true, file_len, mtime))
    }
}

/// 空文件的索引：只有一个 `(0, 0)` 哨兵。
fn empty_index(file_len: u64, mtime: Option<i128>) -> LineIndex {
    let (anchors, _) = merge_prefix_sums(&[], file_len);
    LineIndex::from_anchors(anchors, true, file_len, mtime)
}

/// L1 区间表：`(起点, 长度)`。最后一段可能短于 [`L1_STEP`]。
fn chunk_table(file_len: u64) -> Vec<(ByteOffset, u64)> {
    (0..file_len.div_ceil(L1_STEP) as usize)
        .map(|i| {
            let start = i as u64 * L1_STEP;
            (start, L1_STEP.min(file_len - start))
        })
        .collect()
}

impl Default for IndexBuild {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for IndexBuild {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IndexBuild")
            .field("cancelled", &self.is_cancelled())
            .field("progress", &self.progress())
            .finish()
    }
}

/// 一个区间的扫描结果 + 可能的错误（错误不 panic，也不丢弃已数的行尾）。
struct ChunkOutcome {
    result: ChunkResult,
    error: Option<CoreError>,
}

/// 扫描一个 L1 区间，**只数行尾**。
///
/// 返回 `(产物, 错误)`：错误不 panic、不早退，而是照样返回已经数到的行数 ——
/// 这样「文件在扫描途中被改动」不会让已完成的部分丢失。
///
/// # 区间边界与 CRLF
///
/// 区间末尾那一行若没有行尾，是因为它被下一个区间接着写 —— 而**行尾本身**
/// 一定落在某一个区间里。唯一跨边界的情形是 `\r` 在区间 K 末尾、`\n` 在区间 K+1 开头：
/// [`EolCounter`] 会把它挂在 `carry_cr_at` 上，于是区间 K 少算 1 条行尾、
/// 区间 K+1 在首字节看到 `\n` 时补上这 1 条（宽度 2）。两边合计正好 1 条，
/// 前缀和因此不变。
///
/// 区间 K 结束时**不调用** `finish`：挂了裸 `\r` 就意味着它属于「与下一段衔接」
/// 的情形，不能在这里当成 CR 报出去。只有全文件末尾才 `finish`（见 `build`）。
fn scan_chunk(
    start: ByteOffset,
    len: u64,
    reader: &mut SegmentReader,
    cancel: &AtomicBool,
    done: &AtomicU64,
) -> ChunkOutcome {
    let mut buf = vec![0u8; READ_CHUNK as usize];
    let mut counter = EolCounter::new(start);
    let mut eols = 0u64;
    let mut pos = start;
    let end = start + len;
    let mut first_err = None;

    while pos < end && first_err.is_none() {
        // **取消检查点**：每个 4 MiB 步一次。1 GiB 最坏响应 = 一次 4 MiB 扫描。
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let want = ((end - pos) as usize).min(buf.len());
        match reader.read_at(pos, &mut buf[..want]) {
            Ok(0) => break,
            Ok(n) => {
                counter.push(&buf[..n], &mut |_off, _w| eols += 1);
                pos += n as u64;
                done.fetch_add(n as u64, Ordering::Relaxed);
            }
            Err(e) => first_err = Some(e),
        }
    }

    // ── 收尾：块尾被挂起的裸 `\r` ───────────────────────────────────
    //
    // 区间末尾的裸 `\r` 的宽度取决于**下一个字节**，而那个字节可能属于下一个区间。
    // 并行扫描时不能「交给下一个区间裁决」（下一个区间在另一线程上，且它不知道
    // 自己前面挂了一个 `\r`），所以这里直接多读 1 字节自己裁决 —— 一次 1 字节的
    // 读取，换来「每个区间完全独立、前缀和必然正确」。
    //
    // 这一条是「分块独立 → 全局合并」能成立的**全部**前提：任何一条行尾都完整地
    // 落在某一区间内、且只被那个区间计数一次。
    if first_err.is_none() && counter.carry_cr_at.is_some() {
        counter.resolve_against(
            |at| {
                let mut b = [0u8; 1];
                match reader.read_at(at, &mut b) {
                    Ok(1) => Some(b[0]),
                    _ => None,
                }
            },
            &mut |_off, _w| eols += 1,
        );
    }

    ChunkOutcome {
        result: ChunkResult {
            first_anchor_byte: start,
            line_count_in_chunk: eols,
        },
        error: first_err,
    }
}

/// 读文件的**最后 1 字节**（空文件返回 `None`）。
///
/// 只读 1 字节而不是整个区间：收尾只需要知道「文件是不是以行尾结束」，
/// 而这是唯一一件扫描过程无法自己回答的事（见 `build` 的收尾注释）。
fn last_byte(doc: &mut Document, file_len: u64) -> Result<Option<u8>, CoreError> {
    if file_len == 0 {
        return Ok(None);
    }
    let mut last = [0u8; 1];
    let n = doc.source_read_at(file_len - 1, &mut last)?;
    Ok((n > 0).then_some(last[0]))
}

#[cfg(test)]
mod tests;
