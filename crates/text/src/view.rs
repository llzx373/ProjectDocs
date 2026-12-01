//! 首屏文本视图：**只读可见区的那几行字节**，把它们排成可以直接交给 GDI 的行。
//!
//! # 这一层的职责边界（SPEC §6.1 / §7.3）
//!
//! ```text
//! Document (映射 + 片段)
//!     ↓  read_range(top_line 附近 64 KiB)      ← 唯一一次的字节读取
//! TextView::load_first_screen
//!     ↓  切分 + 布局（只排 rows+2 行）
//! Vec<RenderedRow>  (行号, UTF-16, 列数)
//!     ↓
//! view::draw_frame → ExtTextOutW 逐行
//! ```
//!
//! 三条纪律：
//!
//! 1. **读字节的上限与文件大小无关**：首屏只 `read_range(0, 64 KiB)`，这是 SPEC §6.1
//!    步骤 5 的原始口径。1 GiB 文件与 8 MiB 文件读到的是同样多的字节。
//! 2. **不建行索引**：`top_line` 与「第 0 个字节」之间的对应关系在 R3 只可能是
//!    「首屏从 0 开始」（`top_line == 0`）。R4 有了行索引之后，这里会改成
//!    「按索引定位到第 N 行的字节偏移 + 预读一个窗口」，**接口已经按那个形状写好了**：
//!    [`TextView::load_from`] 收的是「字节偏移 + 该偏移对应的行号」。
//! 3. **布局行数 = 可见行数 + 2**：多两行是为了在将来做半行滚动（R5）时不必重新读字节。
//!    本阶段这两行排出来但不画。
//!
//! # 为什么「读 64 KiB 就够」
//!
//! 1280×620 的客户区在 16 px 行高下约 30 行；每行平均 80 字节就是 2.4 KiB。
//! 64 KiB 能装下 819 行，是可见行数的 27 倍 —— 即使整个首屏都是长行也够。
//! 读多了不花钱（映射页是按需缺页的），但**上限必须存在**，否则「首屏成本与文件大小
//! 无关」这句话就没有守卫。

use crate::layout::{layout_line, RenderedLine, DEFAULT_MAX_COLUMNS};
use crate::lines::for_each_line;
use projectdocs_core::{ByteOffset, Document};

/// 首屏最多读多少字节（SPEC §6.1 步骤 5 的 64 KiB）。
pub const FIRST_SCREEN_READ_BYTES: u32 = 64 * 1024;

/// **滚动 / 跳转时每帧最多读多少字节**（R5 的核心约束）。
///
/// 128 KiB 是需求给的硬上界。它与文件大小**无关**：1 GiB 与 8 MiB 的滚动帧读的
/// 字节数相同 —— 这一点由 `benches/scroll` 的 `bytes_read_per_frame_p50` 直接量出来。
///
/// # 为什么 128 KiB 而不是「可见行那么多行」
///
/// 可见区约 26 行，平均 120 字节/行 ≈ 3 KiB。128 KiB 是它的 40 倍，专门用来兜住两种
/// 极端内容：**超长行**（一句 100 KB 的 JSON）与**大量空行**（一万个空行也才 10 KB，
/// 但行数远超一屏）。宁可多读几十 KiB 的映射页（按需缺页、几乎不花钱），也不要
/// 为了「恰好够」而引入「读不够就再读一段」的循环 —— 那种循环一旦写错就会退化成
/// 「读到文件尾」。
pub const SCROLL_READ_BYTES: u32 = 128 * 1024;

/// 一行在视图里的形态。
///
/// # 阶段四 1.1b：一个 `RenderedRow` 是**一个视觉行**，不是一整个缓冲行
///
/// 不换行时它们一一对应（`seg_index == 0`、`seg` 覆盖整行）。换行时同一个缓冲行
/// 会产出多个 `RenderedRow`，它们 `line_no` 相同、`seg_index` 递增、`seg` 首尾相接。
/// 这三个字段是「视觉行 ↔ 缓冲行」映射的**唯一数据来源** —— 光标、选区、点击、
/// 高亮分片、滚动都必须读它们，不能靠 `row_index == line - top_line` 那条旧假设。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RenderedRow {
    /// 行号（0 基，文档坐标；同一缓冲行的所有视觉行共用它）。
    pub line_no: u64,
    /// 排版结果（UTF-16 + 列数 + 是否截断）。
    pub line: RenderedLine,
    /// 这个视觉行覆盖缓冲行内的字节区间 `[seg.start, seg.end)`。
    ///
    /// 不换行时是 `0..整行字节数`；换行时相邻两段首尾相接。
    pub seg: crate::wrap::Segment,
    /// 段序号（同一缓冲行的第几段，从 0 起）。
    pub seg_index: u32,
    /// 段起点在**缓冲行内**的屏幕列（第一段是 0，续行是前面各段的列数之和）。
    ///
    /// 它让「缓冲行第几列」与「这个视觉行第几列」之间只差一次加法，而不用把
    /// 前面各段重新排一遍。Tab 在续行会重算制表位，所以这个值是**折行后**的
    /// 真实列，不是整行排版时的列。
    pub start_col: u32,
    /// 本视觉行在**文档**里的起始字节偏移（= 行首 + `seg.start`）。
    ///
    /// 滚动到「某条长行的中间段」时用它直接重排：`行首 = offset − seg.start`，
    /// 不必再查一次 `offset_of_line`（无索引时那一步是估算，会让落点漂）。
    /// 非 UTF-8 解码路径的字节偏移与原文件不对应，那里填 0（滚动退回按行查偏移）。
    pub offset: u64,
    /// 折叠头藏起的行数；只用于绘制标记，不参与文本或光标坐标。
    pub folded_rows: Option<u64>,
}

/// 首屏视图。
#[derive(Debug, Default)]
pub struct TextView {
    /// 已排版的行（长度 ≥ 可见行数）。
    rows: Vec<RenderedRow>,
    /// 首屏第一个可见行在文档里的行号（R3 恒为 0）。
    top_line: u64,
    /// 一共读了多少字节（诊断/状态栏用）。
    bytes_read: u32,
    /// 读了这么多字节之后**是否还有剩余**（即首屏没有覆盖到文件尾）。
    more_follows: bool,
    /// 切分出的行总数（仅在读到的字节范围内）。
    scanned_lines: u64,
    /// **R6**：本文件的编码。非 UTF-8 时排版前要先解码这个窗口。
    ///
    /// 为什么存在 `TextView` 上而不是每次调用都传：滚动 / 跳转 / 首屏三个入口
    /// 都必须用**同一个**编码，否则同一个文件在不同滚动位置会被按不同方式解码。
    /// 它由打开路径（`load_first_screen` 之前）设定一次，之后只读。
    encoding: crate::encoding::Encoding,
    /// **R7**：这一屏有没有超长行（SPEC §8.3 → §8.2 的「纯文本」档触发器）。
    ///
    /// 它是**排版顺带产出的观察**，不是扫全文算出来的：
    ///
    /// ```text
    /// long_lines = (窗口里的某一行 is_long)          ← 排版时逐字符走一遍就知道了
    ///            || !probe_line_start(落点)          ← 落点所在的那一行可能比窗口还长
    /// ```
    ///
    /// 两个来源缺一不可：排版看得到窗口内**完整**的行，但窗口的第一行是被
    /// `locate_view` 对齐掉的半截；探针专门补那半截（见 `longline` 模块文档）。
    /// 代价是「窗口第一行」被保守对待（8 KiB 内没有行尾就算超长），
    /// 而收益是**多读 8 KiB 而不是多扫一行**（一行可以是 100 MB）。
    long_lines: bool,
    /// **阶段四 1.1**：这一屏是否按视觉行（软换行）排版。
    ///
    /// `None`（缺省）= 不换行：每一缓冲行排成一行 `RenderedRow`，与 1.1 之前**逐字节
    /// 相同**。`Some(limit)` = 按最多 `limit` 列折行：一个缓冲行可能产出**多个**
    /// `RenderedRow`，它们的 `line_no` 相同（都是那个缓冲行），渲染层据此画多行。
    ///
    /// 这个开关由打开时决定一次（`--wrap` 或语言/档位策略），整屏一致 —— 与
    /// `encoding` 同一条纪律：同一屏的行不能一半折一半不折。
    wrap_columns: Option<u32>,
    /// **阶段四 1.1b**：视口顶是 `top_line` 的**第几段视觉行**（0 = 行首）。
    ///
    /// 滚动到一条长行的中间时用它：`top_line` 仍然是那个缓冲行，但排版从
    /// `seg_index == top_segment` 的那一段开始。不换行时恒为 0（且**不生效**）——
    /// 于是 1.1 之前的调用点一行都不用改。
    top_segment: u32,
}

impl TextView {
    /// 空视图（打开失败或还没加载时用）。
    pub fn new() -> Self {
        Self::default()
    }

    /// **R7**：这一屏有没有超长行（SPEC §8.3）。
    ///
    /// 语义是「**我排过的这一屏**里有没有」，不是「整个文件里有没有」——
    /// 后者要扫全文，与「打开 O(1)」冲突（见模块文档）。
    ///
    /// `Tier::decide` 的第三个参数就是它。这也解释了「打开时定档」与「滚动到
    /// 别处才发现超长行」为什么不矛盾：**档位是打开那一刻的事实决定的预算**，
    /// 而 SPEC §8.3 要求的是**渲染某一行时**的行为，那一条由
    /// `RenderedLine::is_long` 按行保证。
    pub fn long_lines(&self) -> bool {
        self.long_lines
    }

    /// 已排版的行。
    pub fn rows(&self) -> &[RenderedRow] {
        &self.rows
    }

    /// 首屏第一个可见行的行号。
    pub fn top_line(&self) -> u64 {
        self.top_line
    }

    /// 首屏读了多少字节。
    pub fn bytes_read(&self) -> u32 {
        self.bytes_read
    }

    /// 首屏之后是否还有内容。
    pub fn more_follows(&self) -> bool {
        self.more_follows
    }

    /// 这一屏点亮了多少行（诊断用）。
    pub fn scanned_lines(&self) -> u64 {
        self.scanned_lines
    }

    /// **R6**：设定本文件的编码。必须在任何 `load_*` / `layout_*` 之前调用。
    ///
    /// 默认是 [`Encoding::Utf8`]，所以 R1–R5 的既有调用点行为完全不变。
    pub fn set_encoding(&mut self, encoding: crate::encoding::Encoding) {
        self.encoding = encoding;
    }

    /// 本文件当前的编码。
    pub fn encoding(&self) -> crate::encoding::Encoding {
        self.encoding
    }

    /// **阶段四 1.1**：设定软换行的列宽（`None` = 不换行）。
    ///
    /// 必须在任何 `load_*` / `layout_*` 之前调用一次（与 [`set_encoding`] 同一条纪律）。
    /// 缺省是 `None` —— 那正是「1.1 之前」的形态，所以既有调用点一行都不用改。
    pub fn set_wrap(&mut self, columns: Option<u32>) {
        self.wrap_columns = columns.map(|c| c.max(1));
    }

    /// **阶段四 1.1**：当前的软换行列宽（`None` = 不换行）。
    pub fn wrap_columns(&self) -> Option<u32> {
        self.wrap_columns
    }

    /// **阶段四 1.1b**：从 `top_line` 的第 `segment` 段视觉行开始排版。
    ///
    /// 与 [`set_wrap`](Self::set_wrap) 同一条纪律：在任何 `load_*` / `layout_*`
    /// 之前调用。不换行时这个值不生效（不会丢行）。
    pub fn set_top_segment(&mut self, segment: u32) {
        self.top_segment = segment;
    }

    /// 当前设定的顶段号（诊断 / 视口回写用）。
    pub fn top_segment(&self) -> u32 {
        self.top_segment
    }

    /// **1.1c**：实际排出来的第一行是哪一段。
    ///
    /// 与 [`top_segment`](Self::top_segment) 的区别只在防守情形：设定的段号超出
    /// 这一行实际段数时，排版会落到下一缓冲行 —— 视口必须跟着落点走，不能停在
    /// 一个不存在的段号上。
    pub fn top_segment_effective(&self) -> u32 {
        self.rows
            .first()
            .map(|r| r.seg_index)
            .unwrap_or(self.top_segment)
    }

    /// 是否什么都没排（空文件 / 打开失败）。
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// 从任意字节偏移开始排版，**自动把落点对齐到行首**（R5 的滚动与跳转共用）。
    ///
    /// 与 [`load_window`](Self::load_window) 的区别：那个要求调用方自己保证
    /// 「`offset` 是行首」并自己算 `skip`；这个把「对齐」这一步收进来，于是
    /// **估算的落点**（索引不全、跳转到行）也能直接用。
    ///
    /// # 对齐要沿字节往前找吗
    ///
    /// 不找。往回找行首需要从 `offset` 往前扫，而往前扫多远是不知道的（超长行可以是
    /// 几十 MB）。这里的做法是**向后**找：从 `offset` 往后找到第一条行尾，把那条行尾
    /// 之后的字节当作新起点。代价是丢掉「`offset` 所在的那一行」剩下的部分，
    /// 收益是**成本只与窗口内那几十 KiB 有关**、与行有多长无关。
    ///
    /// 当 `offset` 本身恰好是行首时（滚动路径的正常情形），`skip` 为 0，
    /// 一切与 [`load_window`](Self::load_window) 完全相同 —— 这个函数不会让滚动变慢。
    ///
    /// 返回实际读了几个字节（基准报告用）。
    pub fn locate_view(
        &mut self,
        doc: &mut Document,
        offset: ByteOffset,
        line: u64,
        rows: usize,
        max_columns: u32,
    ) -> Result<u32, String> {
        // 先读一个字节，判断 `offset` 是不是行首：它是 0，或者它的前一个字节是行尾。
        let is_start = if offset == 0 {
            true
        } else {
            let mut one = [0u8; 1];
            match doc.source_read_at(offset - 1, &mut one) {
                Ok(1) => one[0] == b'\n' || one[0] == b'\r',
                _ => false,
            }
        };
        if is_start {
            return self.load_window(doc, offset, line, rows, max_columns, 0);
        }
        // 不是行首：读窗口，在窗口里向后找到第一条行尾，用它算 `skip`。
        let want = SCROLL_READ_BYTES.min(u32::try_from(doc.len()).unwrap_or(u32::MAX));
        let bytes = doc.read_range(offset, want).map_err(|e| e.to_string())?;
        self.bytes_read = bytes.len() as u32;
        self.more_follows = offset + u64::from(self.bytes_read) < doc.len();
        let mut i = 0usize;
        let mut skip = bytes.len() as u32;
        while i < bytes.len() {
            match bytes[i] {
                b'\r' => {
                    let crlf = usize::from(i + 1 < bytes.len() && bytes[i + 1] == b'\n');
                    skip = (i + crlf) as u32;
                    break;
                }
                b'\n' => {
                    skip = i as u32;
                    break;
                }
                _ => i += 1,
            }
        }
        self.layout_from_at(offset, line, skip, &bytes, rows, max_columns);
        // ── R7：落点所在的那一行可能是超长行（见 `TextView::long_lines`）──────
        //
        // `skip` 就是「这个窗口的第一行被丢掉的那半截」的长度。若它非零，那一行的
        // 行首在 `offset` **之前**，排版永远看不到它 —— 一条 100 MB 的行会在
        // 160 列处被截断，`chars_seen` 只有 160，看起来像一行普通短行。
        //
        // 探针只读 ≤ 8 KiB（`longline::PROBE_BYTES`），落在 `SCROLL_READ_BYTES`
        // 的预算之内，因此「每帧读取量 ≤ 128 KiB」这条断言不受影响
        // （`benches/scroll` 的硬 assert 仍在守着这一点）。
        if skip > 0 {
            let long = !crate::longline::probe_line_start(doc, offset);
            self.long_lines |= long;
        }
        Ok(self.bytes_read)
    }

    /// 从文档开头加载首屏（R3 的唯一入口）。
    ///
    /// `rows` 是视口能显示的行数；内部会多排 [`SCROLL_MARGIN`] 行。
    ///
    /// 返回 `Err` 只在底层读取失败时发生（文件被截断、I/O 错误）。**渲染路径不能 panic**，
    /// 所以调用方应当把错误变成正文区的一行提示，而不是向上抛。
    pub fn load_first_screen(
        &mut self,
        doc: &mut Document,
        rows: usize,
        max_columns: u32,
    ) -> Result<(), String> {
        let want = FIRST_SCREEN_READ_BYTES.min(u32::try_from(doc.len()).unwrap_or(u32::MAX));
        let bytes = doc.read_range(0, want).map_err(|e| e.to_string())?;
        self.bytes_read = bytes.len() as u32;
        self.more_follows = doc.len() > u64::from(self.bytes_read);
        self.layout_from(0, 0, &bytes, rows, max_columns);
        Ok(())
    }

    /// 从一个**已知行首的字节偏移**读一个窗口并排版（R5 的滚动与跳转共用这一个入口）。
    ///
    /// # 为什么滚动与跳转必须共用这一个函数
    ///
    /// 「滚动不读全文」这条要求不能靠每个调用点自己自觉：只要有一处写成
    /// `read_range(0, len)`，它就在 1 GiB 上变成几百毫秒。把读取收进这一个函数，
    /// **读量上限（[`SCROLL_READ_BYTES`]）就成了全项目唯一的一处常量**，
    /// 谁想让滚动多读一点，都得先改这里 —— 而这里的注释写着为什么不能改。
    ///
    /// # 返回读了几个字节
    ///
    /// 基准要报告「每帧读了多少字节」（`bytes_read_per_frame_p50`），这是
    /// 「滚动与文件大小无关」的直接证据。返回值就是那个数，不做任何换算。
    pub fn load_window(
        &mut self,
        doc: &mut Document,
        offset: ByteOffset,
        line: u64,
        rows: usize,
        max_columns: u32,
        skip: u32,
    ) -> Result<u32, String> {
        let want = SCROLL_READ_BYTES.min(u32::try_from(doc.len()).unwrap_or(u32::MAX));
        let bytes = doc.read_range(offset, want).map_err(|e| e.to_string())?;
        self.bytes_read = bytes.len() as u32;
        self.more_follows = offset + u64::from(self.bytes_read) < doc.len();
        self.layout_from_at(offset, line, skip, &bytes, rows, max_columns);
        Ok(self.bytes_read)
    }

    pub fn load_visible_window(
        &mut self,
        doc: &mut Document,
        targets: &[u64],
        top_offset: ByteOffset,
        top_segment: u32,
        rows: usize,
        max_columns: u32,
    ) -> Result<Vec<RenderedRow>, String> {
        let want = rows.saturating_add(SCROLL_MARGIN);
        let mut visible = Vec::with_capacity(want);
        for (index, line) in targets.iter().copied().enumerate() {
            if visible.len() >= want {
                break;
            }
            let offset = if index == 0 {
                top_offset
            } else {
                let Some(offset) = doc.offset_of_line(line) else {
                    continue;
                };
                offset
            };
            self.set_top_segment(if index == 0 { top_segment } else { 0 });
            self.load_window(doc, offset, line, want, max_columns, 0)?;
            visible.extend(
                self.rows
                    .iter()
                    .filter(|row| row.line_no == line)
                    .take(want.saturating_sub(visible.len()))
                    .cloned(),
            );
        }
        self.set_top_segment(top_segment);
        Ok(visible)
    }

    /// 从「字节偏移 + 该偏移对应的行号」开始排版 `rows + SCROLL_MARGIN` 行。
    ///
    /// 现在只有 [`load_first_screen`](Self::load_first_screen) 调它（`base = 0`）；
    /// R4 有了行索引之后，滚动路径会用「索引给出的偏移 + 行号」直接调这里，
    /// 接口因此不必再改。
    pub fn layout_from(
        &mut self,
        base: ByteOffset,
        base_line: u64,
        bytes: &[u8],
        rows: usize,
        max_columns: u32,
    ) {
        self.layout_from_at(base, base_line, 0, bytes, rows, max_columns);
    }

    /// [`layout_from`](Self::layout_from) 的完整版本：可以丢弃 `bytes` 开头的 `skip` 个字节。
    ///
    /// # 为什么需要 `skip`（R5 的跳转到行）
    ///
    /// 跳转是**估算**的（SPEC §5.2：无索引时行号是估算值）。估算给出的偏移可能落在
    /// 某一行的中间 —— 那一行只有后半截在我们的窗口里，直接排版会把半行当成一行。
    ///
    /// `skip` 的语义是：**`base + skip` 处必须是「那个被截断的行的行尾之后」**。
    /// 于是切分出来的第一项就是那半行的残余（通常长度 0），丢掉它即可 ——
    /// 剩下的每一行都是完整的。调用方（`TextView::locate_view`）负责先找行尾。
    ///
    /// # 行号的记账
    ///
    /// - 丢掉的那半行**属于 `base_line`**（用户要的那一行），所以它占据行号
    ///   `base_line`，剩下的第一行是 `base_line + 1`。
    /// - `skip == 0` 时没有任何丢弃，`base` 本身就是一个行首，行号从 `base_line` 起。
    ///
    /// `skip` 必须 `<= bytes.len()`；超出时原样当作 `bytes.len()`（防守，不 panic）。
    pub fn layout_from_at(
        &mut self,
        base: ByteOffset,
        base_line: u64,
        skip: u32,
        bytes: &[u8],
        rows: usize,
        max_columns: u32,
    ) {
        let want = rows.saturating_add(SCROLL_MARGIN);
        let max_cols = max_columns.clamp(1, DEFAULT_MAX_COLUMNS);
        let start = (skip as usize).min(bytes.len());
        // 丢弃前缀后，剩余部分的文档偏移与行号。
        let rest = &bytes[start..];
        let skip_off = base + start as ByteOffset;
        // 有丢弃时，跳过的那些字节属于「被截断的半行」= `base_line`，
        // 所以从 `rest` 切出来的第一项（那半行的尾巴）也算 `base_line`。
        let first_line = base_line;

        self.rows.clear();
        self.top_line = first_line;
        self.scanned_lines = 0;
        // R7：每次重新排版都重置观察 —— 「这一屏」指的是**这一次**排出来的行，
        // 而不是「这个视图历史上排过的所有行」。
        self.long_lines = false;

        // ── R6：非 UTF-8 先解码这个窗口 ────────────────────────────────
        //
        // 解码是**逐窗口**的（不是整个文件）：`rest` 最多 128 KiB，解出来的 UTF-8
        // 也只有几百 KiB，与 1 GiB 的文件无关。
        //
        // 注意这里再走一遍 `for_each_line` 而不是复用下面那条路径：解码后的字节
        // 与 `rest` 的下标不再一一对应，硬塞进同一次遍历会让「`rel + len` 越界
        // 防护」失效。两路分开、共用 `layout_line`，比在一路里塞条件清楚得多。
        if self.encoding != crate::encoding::Encoding::Utf8
            && self.encoding != crate::encoding::Encoding::Utf8Bom
        {
            self.layout_decoded(rest, skip_off, first_line, want, max_cols, skip > 0);
            return;
        }

        // 预算：只在需要的前 `want` 行上做排版。`for_each_line` 会把整段都切一遍
        // （R4 的索引需要那个），但**布局**只做前 `want` 行 —— 省下的是排版与 UTF-16 转换。
        //
        // **阶段四 1.1**：换行开着时「一行」可能产出多个视觉行。这里用两个计数：
        // `buffer_line`（逐个缓冲行 +1）与 `rows`（逐个视觉行 +1，`want` 管的是它）。
        let mut row_buf = RenderedLine::default();
        let mut buffer_line = first_line;
        for_each_line(rest, skip_off, |off, len, _eol| {
            self.scanned_lines += 1;
            if self.rows.len() >= want {
                return;
            }
            // 只把这一行的字节再取出来排版。`off` 是文档坐标，转回切片下标。
            let rel = (off - skip_off) as usize;
            // 防御：窗口可能在最后一行中途被截断（`read_range` 只读了 128 KiB），
            // 此时 `rel + len` 会越出切片 —— 那半行不排，一屏下部留空总比 panic 好。
            // 正常情况下 `len` 覆盖整行，这条分支一次都不走。
            if rel + len as usize > rest.len() {
                return;
            }
            let slice = &rest[rel..rel + len as usize];
            // **1.1b**：只有 `top_line` 那一条缓冲行可以「从中间段开始」；它之后
            // 的行都从第 0 段起。`skip > 0` 时顶行本来就是半截行，顶段概念不叠加。
            let skip_seg = if skip == 0 && buffer_line == first_line {
                self.top_segment
            } else {
                0
            };
            self.push_buffer_line(
                slice,
                buffer_line,
                off,
                want,
                max_cols,
                &mut row_buf,
                skip_seg,
            );
            buffer_line += 1;
        });
        // **1.1b**：`top_segment` 若把顶行整段跳过了（防御：段号来自上一帧，内容
        // 可能已经变短），视口顶要落到实际排出来的第一条。正常情形下它相等。
        if skip == 0 && self.top_segment > 0 {
            if let Some(first) = self.rows.first() {
                self.top_line = first.line_no;
            }
        }
        // 丢掉「被截断的那半行」本身 —— 它是 `rest` 的第一项，且只有在 `skip > 0`
        // 且它确实是 `base_line` 的尾巴时才该丢。判据是「它没有行首」：
        // 它的行号就是 `base_line`，而用户要看的 `base_line` 那一行我们只拿到了后半截。
        //
        // **阶段四 1.1**：换行开着时 `base_line` 那半行可能已经折出**多个**视觉行
        // （全带着 `line_no == first_line`）。要丢掉的是**它们全部**，而不是只删
        // index 0 —— 否则会留下一段「没有行首的续行」浮在顶上。而剩下的行号是
        // `push_buffer_line` 逐个设好的（同一个缓冲行的所有视觉行共享 `line_no`），
        // 所以这里**不再重编号**：重编号会把续行压成连续的假行号。
        if skip > 0 && !self.rows.is_empty() {
            let drop = self
                .rows
                .iter()
                .take_while(|r| r.line_no == first_line)
                .count()
                .max(1);
            self.rows.drain(0..drop.min(self.rows.len()));
            self.top_line = first_line + 1;
        }
        // R7：把「这一屏有没有超长行」收敛成一个布尔值。`apply()` 在 `layout_line`
        // 里已经按行打过标记，这里只是把它们聚起来（`RenderedLine` 才是判定点）。
        self.long_lines |= crate::longline::any_long(&self.rows);
    }

    /// **阶段四 1.1**：把一个缓冲行排成一或**多个**视觉行，追加进 `self.rows`。
    ///
    /// # 不换行时与 1.1 之前逐字节相同
    ///
    /// `wrap_columns == None`（或这一行放得下）时，`wrap::segments` 只给一段覆盖整行
    /// —— 于是这里就是原来那句 `layout_line(...)` + `push`，输出**逐字节相同**
    /// （`wrap_off_matches_the_pre_wrap_layout` 钉住这一点）。
    ///
    /// # 换行时
    ///
    /// 一行切成 N 段 → 推 N 个 `RenderedRow`，每个的 `line_no` 都是**同一个**缓冲行号
    /// （渲染层靠它画行号、靠顺序画位置）。`want` 是「还要几行」，不够就停 ——
    /// 一屏底部允许被一个折行的后半截截住。
    fn push_buffer_line(
        &mut self,
        slice: &[u8],
        line_no: u64,
        line_offset: u64,
        want: usize,
        max_cols: u32,
        row_buf: &mut RenderedLine,
        skip_segments: u32,
    ) {
        // 不换行时「顶段」不生效（否则会静默丢行，破坏 1.1 之前的逐字节等价）。
        let skip = if self.wrap_columns.is_some() {
            skip_segments
        } else {
            0
        };
        let segs = match self.wrap_columns {
            // 不换行：一段覆盖整行（与 1.1 之前完全相同）。
            None => vec![crate::wrap::Segment {
                start: 0,
                end: slice.len() as u32,
            }],
            Some(limit) => crate::wrap::segments(slice, limit.min(max_cols)),
        };
        // 这一缓冲行内、当前段之前一共有多少列。被 `skip_segments` 跳过的段也要
        // 真的排一遍：下一段的 `start_col` 必须等于前面各段列数之和（Tab 在续行
        // 会重算制表位，不能拿整行排版的结果代替）。
        let mut start_col = 0u32;
        for (index, seg) in segs.into_iter().enumerate() {
            let seg_index = index as u32;
            let visible = seg_index >= skip;
            if visible && self.rows.len() >= want {
                return;
            }
            let seg_bytes = &slice[seg.start as usize..seg.end as usize];
            // 续行（不是这一行的第一段）从**第 0 列**开始排版：视觉上是新的一行，
            // Tab 制表位也从 0 起算（与「新起一行」一致）。
            //
            // `max(2)`：列宽 1 时一个汉字仍占 2 列，而 `segments` 会把它单独成段。
            // 若这里按 1 列排版，`layout_line` 会把它判成截断并**整字吞掉** ——
            // 折行不能因为列宽窄就把字符画丢（1.1b 的单测钉住）。
            layout_line(seg_bytes, 0, max_cols.max(2), row_buf);
            if visible {
                self.rows.push(RenderedRow {
                    line_no,
                    line: row_buf.clone(),
                    seg,
                    seg_index,
                    start_col,
                    offset: line_offset.saturating_add(u64::from(seg.start)),
                    folded_rows: None,
                });
            }
            start_col = start_col.saturating_add(row_buf.columns);
        }
    }

    /// **R6**：把一段非 UTF-8 字节解码成 UTF-8，再按行排版。
    ///
    /// # 与 UTF-8 路径的差异（必须知道的两条）
    ///
    /// 1. **字节偏移不再等于 UTF-8 偏移**。`skip_off` 只用来给 `for_each_line`
    ///    一个非零起点（它不影响行号），所以这里传 `0` 更诚实 —— 那个偏移属于
    ///    原始字节，与解码后的切片无关。
    /// 2. **`skip > 0` 仍然要丢掉第一项**：调用方给的 `skip` 是「原始字节里
    ///    那条被截断的行尾之后」，解码后同样的语义仍然成立（第一项是那半行的尾巴）。
    ///
    /// 解码用 [`LineDecoder`](crate::encoding::LineDecoder)：它内部维护跨块的
    /// 半个字符状态，所以窗口边界落在多字节字符中间时不会产生替换字符。
    fn layout_decoded(
        &mut self,
        rest: &[u8],
        _skip_off: ByteOffset,
        first_line: u64,
        want: usize,
        max_cols: u32,
        drop_first: bool,
    ) {
        let mut dec = crate::encoding::LineDecoder::new(self.encoding);
        let text = dec.decode_all(rest);
        let mut row_buf = RenderedLine::default();
        let mut buffer_line = first_line;
        for_each_line(text.as_bytes(), 0, |off, len, _eol| {
            self.scanned_lines += 1;
            if self.rows.len() >= want {
                return;
            }
            let rel = off as usize;
            if rel + len as usize > text.len() {
                return;
            }
            let slice = &text.as_bytes()[rel..rel + len as usize];
            // **阶段四 1.1**：解码路径同样支持换行（与 UTF-8 路径共用 `push_buffer_line`）。
            let skip_seg = if !drop_first && buffer_line == first_line {
                self.top_segment
            } else {
                0
            };
            self.push_buffer_line(slice, buffer_line, 0, want, max_cols, &mut row_buf, skip_seg);
            buffer_line += 1;
        });
        if !drop_first && self.top_segment > 0 {
            if let Some(first) = self.rows.first() {
                self.top_line = first.line_no;
            }
        }
        if drop_first && !self.rows.is_empty() {
            let drop = self
                .rows
                .iter()
                .take_while(|r| r.line_no == first_line)
                .count()
                .max(1);
            self.rows.drain(0..drop.min(self.rows.len()));
            self.top_line = first_line + 1;
        }
        // R7：解码路径同样要聚合（非 UTF-8 文件里的超长行一样要保护）。
        self.long_lines |= crate::longline::any_long(&self.rows);
    }
}

/// 可见行数之外多排的行数（R5 半行滚动用；本阶段不画）。
pub const SCROLL_MARGIN: usize = 2;

/// 一屏能显示多少行（给定客户区高度与行高）。
pub fn visible_rows(body_height: i32, line_height: i32) -> usize {
    if line_height <= 0 {
        return 0;
    }
    (body_height.max(0) as usize) / (line_height as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// 每次调用都拿一个不同的文件名：测试是并行跑的，同名文件会互相踩。
    static SEQ: AtomicU32 = AtomicU32::new(0);

    fn temp(name: &str, bytes: &[u8]) -> PathBuf {
        let dir = projectdocs_testutil::process_dir("text/view");
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("{}-{}-{}.txt", name, std::process::id(), n));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn open(bytes: &[u8]) -> (PathBuf, Document) {
        let p = temp("v", bytes);
        let doc = Document::open(&p).unwrap();
        (p, doc)
    }

    #[test]
    fn lays_out_the_first_rows_of_a_small_file() {
        let (p, mut doc) = open(b"one\ntwo\nthree\n");
        let mut v = TextView::new();
        v.load_first_screen(&mut doc, 10, 200).unwrap();
        let texts: Vec<String> = v
            .rows()
            .iter()
            .map(|r| String::from_utf16(&r.line.units).unwrap())
            .collect();
        assert_eq!(texts, vec!["one", "two", "three"]);
        assert_eq!(v.rows()[0].line_no, 0);
        assert_eq!(v.rows()[2].line_no, 2);
        assert!(!v.more_follows(), "小文件首屏读完即为全部");
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn visible_window_keeps_sparse_line_and_segment_coordinates() {
        let (p, mut doc) = open(b"# A\nabcdef\n# B\nijkl\n");
        let mut v = TextView::new();
        v.set_wrap(Some(3));
        let rows = v
            .load_visible_window(&mut doc, &[0, 2, 3], 0, 0, 4, 3)
            .unwrap();
        let actual: Vec<_> = rows
            .iter()
            .map(|row| {
                (
                    row.line_no,
                    row.seg_index,
                    String::from_utf16_lossy(&row.line.units),
                    row.offset,
                )
            })
            .collect();
        assert_eq!(
            actual,
            vec![
                (0, 0, "# A".to_string(), 0),
                (2, 0, "# B".to_string(), 11),
                (3, 0, "ijk".to_string(), 15),
                (3, 1, "l".to_string(), 18),
            ]
        );
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn does_not_layout_more_than_viewport_plus_margin() {
        // 1000 行文件，视口只显示 10 行：只排 12 行。
        let mut data = Vec::new();
        for i in 0..1000 {
            data.extend_from_slice(format!("line {i}\n").as_bytes());
        }
        let (p, mut doc) = open(&data);
        let mut v = TextView::new();
        v.load_first_screen(&mut doc, 10, 200).unwrap();
        assert_eq!(v.rows().len(), 10 + SCROLL_MARGIN);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn reads_at_most_64_kib_regardless_of_file_size() {
        // 512 KiB 文件：只读 64 KiB。这是「首屏成本与文件大小无关」的可执行断言。
        let data = vec![b'a'; 512 * 1024];
        let (p, mut doc) = open(&data);
        let mut v = TextView::new();
        v.load_first_screen(&mut doc, 30, 200).unwrap();
        assert_eq!(v.bytes_read(), FIRST_SCREEN_READ_BYTES);
        assert!(v.more_follows());
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn empty_file_lays_out_nothing() {
        let (p, mut doc) = open(b"");
        let mut v = TextView::new();
        v.load_first_screen(&mut doc, 30, 200).unwrap();
        assert!(v.is_empty());
        assert_eq!(v.bytes_read(), 0);
        assert!(!v.more_follows());
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn cjk_columns_are_doubled_in_layout() {
        let (p, mut doc) = open("世界abc\n".as_bytes());
        let mut v = TextView::new();
        v.load_first_screen(&mut doc, 5, 200).unwrap();
        assert_eq!(v.rows()[0].line.columns, 2 + 2 + 3);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn long_line_is_truncated_at_viewport_columns() {
        let data = vec![b'x'; 50_000];
        let (p, mut doc) = open(&data);
        let mut v = TextView::new();
        v.load_first_screen(&mut doc, 5, 100).unwrap();
        let row = &v.rows()[0];
        assert!(row.line.truncated, "超长行必须被截断");
        assert_eq!(row.line.unit_count(), 100);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn invalid_utf8_in_a_file_does_not_break_layout() {
        let (p, mut doc) = open(&[b'o', b'k', 0x80, 0xFF, b'!', b'\n']);
        let mut v = TextView::new();
        v.load_first_screen(&mut doc, 5, 200).unwrap();
        let text = String::from_utf16(&v.rows()[0].line.units).unwrap();
        assert!(text.starts_with("ok\u{fffd}"), "{text}");
        assert_eq!(v.rows()[0].line.invalid_bytes, 2);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn visible_rows_rounds_down() {
        assert_eq!(visible_rows(620 - 34, 20), 29);
        assert_eq!(visible_rows(0, 20), 0);
        assert_eq!(visible_rows(100, 0), 0);
        assert_eq!(visible_rows(19, 20), 0);
        assert_eq!(visible_rows(40, 20), 2);
    }

    #[test]
    fn layout_from_can_start_at_a_nonzero_line() {
        // R4 的形状：给定字节偏移与它对应的行号，从那里排。
        let data = b"aa\nbb\ncc\n";
        let mut v = TextView::new();
        v.layout_from(3, 1, &data[3..], 5, 200);
        let texts: Vec<String> = v
            .rows()
            .iter()
            .map(|r| String::from_utf16(&r.line.units).unwrap())
            .collect();
        assert_eq!(texts, vec!["bb", "cc"]);
        assert_eq!(v.rows()[0].line_no, 1);
        assert_eq!(v.top_line(), 1);
    }

    // ── R5：滚动窗口与跳转 ──────────────────────────────────────────────

    #[test]
    fn load_window_reads_at_most_the_scroll_budget() {
        // 16 MiB 文件：滚动一帧只读 128 KiB。这是「滚动不读全文」的可执行断言。
        let data = vec![b'x'; 16 << 20];
        let (p, mut doc) = open(&data);
        let mut v = TextView::new();
        let got = v.load_window(&mut doc, 1_000_000, 100, 26, 200, 0).unwrap();
        assert_eq!(got, SCROLL_READ_BYTES);
        assert_eq!(v.bytes_read(), SCROLL_READ_BYTES);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn load_window_read_cost_does_not_depend_on_file_size() {
        // 同一段内容放在 4 MiB 与 64 MiB 的文件里：读量必须完全一样。
        let mut tail = Vec::new();
        for i in 0..20_000 {
            tail.extend_from_slice(format!("line number {i}\n").as_bytes());
        }
        let mut small = vec![b'z'; 4 << 20];
        small.extend_from_slice(&tail);
        let mut big = vec![b'z'; 64 << 20];
        big.extend_from_slice(&tail);
        let (ps, mut ds) = open(&small);
        let (pb, mut db) = open(&big);
        let mut vs = TextView::new();
        let mut vb = TextView::new();
        let a = vs
            .load_window(
                &mut ds,
                (small.len() - tail.len() + 100) as u64,
                7,
                26,
                200,
                0,
            )
            .unwrap();
        let b = vb
            .load_window(
                &mut db,
                (big.len() - tail.len() + 100) as u64,
                7,
                26,
                200,
                0,
            )
            .unwrap();
        assert_eq!(a, b, "读量必须与文件大小无关");
        assert_eq!(a, SCROLL_READ_BYTES);
        // 排出来的行内容也必须一样（行号从请求的那一行开始算）。
        let ta: Vec<String> = vs
            .rows()
            .iter()
            .take(5)
            .map(|r| String::from_utf16(&r.line.units).unwrap())
            .collect();
        let tb: Vec<String> = vb
            .rows()
            .iter()
            .take(5)
            .map(|r| String::from_utf16(&r.line.units).unwrap())
            .collect();
        assert_eq!(ta, tb);
        assert_eq!(vs.rows()[0].line_no, 7);
        let _ = std::fs::remove_file(ps);
        let _ = std::fs::remove_file(pb);
    }

    #[test]
    fn layout_from_at_skips_a_partial_first_line() {
        // 估算的落点可能在一行中间。调用方把 `skip` 设为「那一行的行尾之后」
        // （这里：偏移 2 落在 "aaaa" 中间，行尾在 4，所以 skip = 2，base+skip = 4）。
        let data = b"aaaa\nbbbb\ncccc\n";
        let mut v = TextView::new();
        v.layout_from_at(2, 0, 2, &data[2..], 5, 200);
        let texts: Vec<String> = v
            .rows()
            .iter()
            .map(|r| String::from_utf16(&r.line.units).unwrap())
            .collect();
        assert_eq!(texts, vec!["bbbb", "cccc"]);
        // 被截断的那半行属于第 0 行，所以剩下的第一行是第 1 行。
        assert_eq!(v.rows()[0].line_no, 1);
        assert_eq!(v.top_line(), 1);
    }

    #[test]
    fn layout_from_at_handles_a_skip_that_lands_exactly_on_a_line_end() {
        // skip 让 base+skip 恰好落在 `\n` 上：切出来的第一项是空行（那半行的尾巴），
        // 丢掉它之后正文从下一行开始。
        let data = b"aaaa\nbbbb\n";
        let mut v = TextView::new();
        v.layout_from_at(2, 5, 2, &data[2..], 5, 200);
        let texts: Vec<String> = v
            .rows()
            .iter()
            .map(|r| String::from_utf16(&r.line.units).unwrap())
            .collect();
        assert_eq!(texts, vec!["bbbb"]);
        assert_eq!(v.rows()[0].line_no, 6);
    }

    #[test]
    fn layout_from_at_without_skip_keeps_the_line_number() {
        let data = b"aaaa\nbbbb\n";
        let mut v = TextView::new();
        v.layout_from_at(5, 3, 0, &data[5..], 5, 200);
        assert_eq!(v.rows()[0].line_no, 3);
        assert_eq!(String::from_utf16(&v.rows()[0].line.units).unwrap(), "bbbb");
    }

    #[test]
    fn layout_from_at_clamps_an_oversized_skip() {
        // 防守：`skip` 比窗口还大时不能 panic，最多排不出行。
        let mut v = TextView::new();
        v.layout_from_at(0, 0, 9_999, b"abc\n", 5, 200);
        assert!(v.is_empty());
    }

    #[test]
    fn load_window_on_an_empty_document_is_harmless() {
        let (p, mut doc) = open(b"");
        let mut v = TextView::new();
        let got = v.load_window(&mut doc, 0, 0, 26, 200, 0).unwrap();
        assert_eq!(got, 0);
        assert!(v.is_empty());
        let _ = std::fs::remove_file(p);
    }

    // ── 阶段四 1.1：软换行 ───────────────────────────────────────────────

    /// 把视图排出来的行拍成 `(line_no, 文本)`，便于比较换行开关前后。
    fn rows_of(v: &TextView) -> Vec<(u64, String)> {
        v.rows()
            .iter()
            .map(|r| (r.line_no, String::from_utf16(&r.line.units).unwrap()))
            .collect()
    }

    #[test]
    fn wrap_off_matches_the_pre_wrap_layout_byte_for_byte() {
        // **最重要的等价断言**：不调 `set_wrap`（= 1.1 之前的形态）时，输出与
        // 逐行 `layout_line` 完全相同。
        let (p, mut doc) = open(b"hello\nlonger line here\nshort\n");
        let mut v = TextView::new();
        assert_eq!(v.wrap_columns(), None, "缺省不换行");
        v.load_first_screen(&mut doc, 10, 200).unwrap();
        assert_eq!(
            rows_of(&v),
            vec![
                (0, "hello".to_string()),
                (1, "longer line here".to_string()),
                (2, "short".to_string()),
            ]
        );
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn wrapping_a_long_line_yields_multiple_rows_sharing_one_line_number() {
        // 宽度 10：一行 25 个字符折成 3 个视觉行，都带 line_no = 0。
        let (p, mut doc) = open(b"aaaaaaaaaaaaaaaaaaaaaaaaa\nnext\n");
        let mut v = TextView::new();
        v.set_wrap(Some(10));
        v.load_first_screen(&mut doc, 10, 400).unwrap();
        let rows = rows_of(&v);
        assert_eq!(rows[0], (0, "aaaaaaaaaa".to_string()));
        assert_eq!(rows[1], (0, "aaaaaaaaaa".to_string()));
        assert_eq!(rows[2], (0, "aaaaa".to_string()));
        // 下一缓冲行还是 line_no = 1。
        assert_eq!(rows[3], (1, "next".to_string()));
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn wrapping_a_short_line_is_one_row() {
        let (p, mut doc) = open(b"hi\n");
        let mut v = TextView::new();
        v.set_wrap(Some(80));
        v.load_first_screen(&mut doc, 10, 400).unwrap();
        assert_eq!(rows_of(&v), vec![(0, "hi".to_string())]);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn wrapping_respects_the_visible_row_budget() {
        // 一屏只要 3 行：一行折出很多视觉行时，填满就停。
        let line = vec![b'x'; 200];
        let (p, mut doc) = open(&line);
        let mut v = TextView::new();
        v.set_wrap(Some(10));
        v.load_first_screen(&mut doc, 3, 400).unwrap();
        assert!(v.rows().len() <= 3 + SCROLL_MARGIN, "不超过可见行 + 余量");
        let _ = std::fs::remove_file(p);
    }

    // ── 阶段四 1.1b：视觉行的段元数据 ─────────────────────────────────

    /// 拍下每个视觉行的 `(行号, 段号, 段起始列, 段字节区间)`。
    fn meta_of(v: &TextView) -> Vec<(u64, u32, u32, u32, u32)> {
        v.rows()
            .iter()
            .map(|r| (r.line_no, r.seg_index, r.start_col, r.seg.start, r.seg.end))
            .collect()
    }

    #[test]
    fn wrapped_rows_carry_segment_metadata() {
        let (p, mut doc) = open(b"aaaaaaaaaaaaaaaaaaaaaaaaa\nnext\n");
        let mut v = TextView::new();
        v.set_wrap(Some(10));
        v.load_first_screen(&mut doc, 10, 400).unwrap();
        assert_eq!(
            meta_of(&v),
            vec![
                (0, 0, 0, 0, 10),
                (0, 1, 10, 10, 20),
                (0, 2, 20, 20, 25),
                (1, 0, 0, 0, 4),
            ],
            "同一缓冲行的段号递增、字节区间首尾相接、start_col 是前面各段列数之和"
        );
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn wrap_off_rows_carry_the_whole_line_segment() {
        let (p, mut doc) = open(b"hello\nworld\n");
        let mut v = TextView::new();
        v.load_first_screen(&mut doc, 10, 400).unwrap();
        assert_eq!(meta_of(&v), vec![(0, 0, 0, 0, 5), (1, 0, 0, 0, 5)]);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn top_segment_starts_mid_line_and_still_fills_the_budget() {
        // 100 个字符、宽 10：顶段设成第 2 段（字节 20..30），且仍然要排满 3 行。
        let line = vec![b'x'; 100];
        let (p, mut doc) = open(&line);
        let mut v = TextView::new();
        v.set_wrap(Some(10));
        v.set_top_segment(2);
        v.load_first_screen(&mut doc, 3, 400).unwrap();
        assert_eq!(
            meta_of(&v),
            vec![
                (0, 2, 20, 20, 30),
                (0, 3, 30, 30, 40),
                (0, 4, 40, 40, 50),
                (0, 5, 50, 50, 60),
                (0, 6, 60, 60, 70),
            ],
            "从中间段开始，且预算（rows+2）不是被跳过的段吃掉的"
        );
        assert_eq!(v.top_line(), 0, "顶行仍是那个缓冲行");
        assert_eq!(v.top_segment(), 2);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn top_segment_is_ignored_when_wrap_is_off() {
        // 不换行时设了顶段也不能丢行 —— 那是 1.1 之前的逐字节等价。
        let (p, mut doc) = open(b"aa\nbb\ncc\n");
        let mut v = TextView::new();
        v.set_top_segment(2);
        v.load_first_screen(&mut doc, 10, 400).unwrap();
        assert_eq!(
            rows_of(&v),
            vec![
                (0, "aa".to_string()),
                (1, "bb".to_string()),
                (2, "cc".to_string())
            ]
        );
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn a_wide_char_survives_a_one_column_wrap() {
        // 列宽 1 时汉字独占一段；排版不能让 layout_line 把它截掉
        // （`max_cols.max(2)` 的落点）。
        let (p, mut doc) = open("世界\n".as_bytes());
        let mut v = TextView::new();
        v.set_wrap(Some(1));
        v.load_first_screen(&mut doc, 10, 400).unwrap();
        assert_eq!(
            rows_of(&v),
            vec![(0, "世".to_string()), (0, "界".to_string())],
            "折行不能吞掉比列宽还宽的字符"
        );
        assert!(v.rows().iter().all(|r| r.line.columns == 2));
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn segments_cover_each_buffer_line_without_gaps() {
        // 混合 CJK / Tab / ASCII：按 line_no 分组，段必须从 0 开始、首尾相接、
        // 到整行字节长度结束。
        let text = "a世界\tbc，def😀ghi\nsecond\tline\n";
        let (p, mut doc) = open(text.as_bytes());
        let mut v = TextView::new();
        v.set_wrap(Some(7));
        v.load_first_screen(&mut doc, 20, 400).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let mut i = 0;
        while i < v.rows().len() {
            let line_no = v.rows()[i].line_no;
            let mut expect_start = 0u32;
            while i < v.rows().len() && v.rows()[i].line_no == line_no {
                let r = &v.rows()[i];
                assert_eq!(r.seg.start, expect_start, "段之间不能有空隙: {r:?}");
                expect_start = r.seg.end;
                i += 1;
            }
            assert_eq!(
                expect_start as usize,
                lines[line_no as usize].len(),
                "最后一段必须覆盖到整行行尾（行 {line_no}）"
            );
        }
        let _ = std::fs::remove_file(p);
    }
}
