//! **滚动与跳转的核心逻辑**（R5）—— 与 Win32 无关的那一半。
//!
//! # 为什么把这一半单独写成一个模块
//!
//! 「滚动帧 ≤ 8 ms」这条验收里，一半是 GDI 的成本（`ExtTextOutW` × 行数，实测可控），
//! 另一半是**我们的逻辑有没有偷偷读文件**。后者必须能被**单元测试**钉住：
//! 一次 `PageDown` 到底读了几个字节、`top_line` 变成了多少、状态栏文字变了没有。
//!
//! 所以本模块只依赖 `projectdocs_core` / `projectdocs_text`，一个 Win32 类型都不出现。
//! `app.rs` 负责把消息翻译成 [`ScrollRequest`]、把结果翻译成 `InvalidateRect`；
//! 本模块负责「滚动之后应该显示什么」。
//!
//! # `top_line` 是 `u64`
//!
//! SPEC §5.3：行号全系统统一 `u64`。1 GiB / 120 字节的文件有 894 万行，`u32` 装得下，
//! 但 1 TB 文件有 89 亿行 —— 换成 `u32` 会在 4.29e9 行处静默回绕。
//! 本模块所有行号参数与字段都是 `u64`，**没有一处 `as usize` 参与行号运算**
//! （`rows` 这种「一屏几行」的量才用 `usize`，它的上界是窗口高度，不是文件大小）。
//!
//! # 三种「跳到第 N 行」的来源，成本完全不同
//!
//! | 来源 | 是否有精确偏移 | 每次滚动读多少 |
//! |---|---|---|
//! | 逐行/整页滚动 | 有（上一帧的 `top_line` 已知，偏移要重新查） | ≤ 128 KiB |
//! | `Ctrl+G` 跳到某行 | 有索引则精确，无索引则谎称精确（`≈`） | ≤ 128 KiB + 一次行首探测 |
//! | `Ctrl+End` | 不需要：从文件尾反向切 | ≤ 64 KiB |
//!
//! 三者都**不读全文**，这是本模块存在的意义。

use projectdocs_core::{last_lines, Document, LineEstimate, LineIndex, LinePosition, TAIL_WINDOW};
use projectdocs_text::{visible_rows, TextView};

/// 「跳到视口首/末行」用的极大页步长（`Ctrl+↑` / `Ctrl+↓`）。
///
/// `ScrollRequest::Page(n)` 的 `n` 是「几屏」，而 `apply` 会把它与 `top_line`
/// 相加并饱和到 `[0, total]`。取一个比任何文档行数都大的数就是「跳到头/尾」——
/// 比新增一个 `ScrollRequest::ViewportStart` 变体更省代码，语义也一样清楚：
/// **它会饱和**，不会越界。
///
/// P4b 之前这个语义挂在裸 `Home`/`End` 上；加了光标之后那两个键必须回到
/// 「行首/行尾」，于是这条能力搬到了 `Ctrl+↑`/`Ctrl+↓`。
pub const MAX_PAGE_STEP: i32 = 1_000_000;

/// 一次滚动的语义（由 `WM_MOUSEWHEEL` / `WM_VSCROLL` / 键盘翻译而来）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollRequest {
    /// 向上/向下滚 `lines` 行（负数为向上）。鼠标滚轮是 ±3，键盘是 ±1。
    Lines(i32),
    /// 整页（`±` 一屏）。`PageUp` 为负。
    Page(i32),
    /// 跳到第 `line` 行（0 基）。
    ToLine(u64),
    /// **阶段五批次 4**：跳到第 `line` 行的第 `seg` 段视觉行。
    ///
    /// 折叠 + 软换行时，`translate_scroll` 用合成可见段表算出落点；不换行时
    /// `seg` 恒为 0，与 [`ScrollRequest::ToLine`] 等价。把「行 + 段」放进请求
    /// 而不是让调用方自己设 `top_seg`，是为了让滚动层仍然只有一个执行点。
    ToPosition {
        /// 缓冲行号（0 基）。
        line: u64,
        /// 行内段号（0 基，0 = 行首段）。
        seg: u32,
    },
    /// 跳到文件末尾（最后一行）。
    ToEnd,
}

/// 光标停在文件尾的**虚拟空行**时，给视口补一条空行。
///
/// `"a\n"` 在「读文件」口径下只有 1 行（`TextView::rows` 也排 1 行），但编辑面
/// 把光标放在文件尾时它在第 2 行（空行）。少了这一条，`caret_rect_in` 找不到
/// 行号对应的视觉行，光标会在**文件尾**消失 —— 与空文档同一条根因。
///
/// 只在「视口已经排到最后一条实际行的最后一个视觉段」时补；否则会把虚拟空行
/// 插在长行/折行的中间。`last.line.truncated` 与 `last.seg.end < unit_count`
/// 一起排除「最后一行没排完」。
///
/// 参数 `tail_line` 由调用方从**光标当前行**取得（不是扫全文算出来的），
/// 所以 1 GiB 文档的按键路径也不会多读一个字节。
pub fn ensure_editing_tail(
    rows: &mut Vec<projectdocs_text::RenderedRow>,
    doc_len: u64,
    tail_line: u64,
) -> bool {
    if doc_len == 0 || tail_line == 0 {
        return false;
    }
    let Some(last) = rows.last() else {
        return false;
    };
    if last.line_no + 1 != tail_line {
        return false;
    }
    if last.line.truncated || last.seg.end < last.line.unit_count() {
        return false;
    }
    rows.push(projectdocs_text::RenderedRow {
        line_no: tail_line,
        line: projectdocs_text::RenderedLine::default(),
        seg: projectdocs_text::wrap::Segment::default(),
        seg_index: 0,
        start_col: 0,
        offset: doc_len,
        folded_rows: None,
    });
    true
}

/// 视口里**一条行都没有**时，给编辑面补一条空行（光标/当前行带的落点）。
///
/// # 为什么排版层不给它，而这里给
///
/// `TextView` 对空文件排 0 行是**正确**的：文件里确实一行都没有，而 `--json`
/// 的 `rows`、打开探针与 `benches/open` 都在读那个数，改它会让「空文件 0 行」
/// 这条诊断口径整体变味。
///
/// 但编辑器不是「读文件」，是「一块可输入的面」：空文档里光标必须有一个落脚点，
/// 主流编辑器也都把空缓冲区显示成「一行空行 + 光标」。所以这一条**只加在视口层**
/// （`top_line` 那一条空行），排版层一个字都不改。
///
/// # 判据是「这一屏一条行都没有」，不是「文件 0 字节」
///
/// 只有 BOM 的 UTF-16 文件也是「空文档」（解码后 0 个字符），但 `Document::len()`
/// 是 2–3；只用字节数判会漏掉它。反过来，这个函数只在三个「编辑面」入口被调用
/// （打开 / 重排 / 滚动），调用方已经保证有 `Document`，所以「没有行」在这里
/// 只可能是「没有可画的内容」——补一条空行正是编辑面该有的兜底。
///
/// # 参数
///
/// - `rows`：排版结果；**非空时什么都不做**。
/// - `line` / `offset`：补出来的空行在文档里的行号与行首字节偏移。
///
/// 返回是否真的补了一行（诊断/测试用）。
pub fn ensure_editing_line(
    rows: &mut Vec<projectdocs_text::RenderedRow>,
    line: u64,
    offset: u64,
) -> bool {
    if !rows.is_empty() {
        return false;
    }
    rows.push(projectdocs_text::RenderedRow {
        line_no: line,
        // 空行的排版结果：0 个码元、0 列、未截断。绘制层按它画行号与当前行带。
        line: projectdocs_text::RenderedLine::default(),
        // 空段 `0..0`：`visual::Map::row_of` 专门为它留了一条「空段也要接住
        // `rel == 0`」的分支，所以光标能落进这一行。
        seg: projectdocs_text::wrap::Segment::default(),
        seg_index: 0,
        start_col: 0,
        offset,
        folded_rows: None,
    });
    true
}

/// 滚动之后的显示状态（`app.rs` 把它整体装进全局状态，`WM_PAINT` 只读它）。
#[derive(Debug, Clone)]
pub struct Viewport {
    /// 视口第一行在文档里的行号（**`u64`**，SPEC §5.3）。
    pub top_line: u64,
    /// **阶段四 1.1c**：视口顶是 `top_line` 的第几段视觉行（0 = 行首）。
    ///
    /// 软换行之后「顶行」可能是某条长行的中间段。不换行时恒为 0。
    pub top_seg: u32,
    /// 已排版好的行（含 `SCROLL_MARGIN` 的余量）。每项是**一个视觉行**。
    pub rows: Vec<projectdocs_text::RenderedRow>,
    /// `top_line` 是不是精确值（`false` 时状态栏显示 `≈`）。
    pub exact: bool,
    /// 最后一次操作读了多少字节（诊断 + 基准报告的来源）。
    pub bytes_read: u32,
    /// 视口能显示多少行（由窗口高度决定，滚动逻辑需要它算 Page）。
    pub page_rows: usize,
    /// 正文列数上限（由字体与窗口宽度决定）。
    pub columns: u32,
    /// **阶段四 1.1c**：软换行的列宽（`None` = 不换行）。
    ///
    /// 进入滚动层的理由与 `columns` 一样：重排一屏要按同一个列宽折行，否则
    /// 「滚动之后换行突然关了」。
    pub wrap: Option<u32>,
}

/// 滚动/跳转的上下文：一次操作需要的全部外部状态。
pub struct ScrollContext<'a> {
    /// 文档（读取的唯一来源）。
    pub doc: &'a mut Document,
    /// 行索引（`None` 或未完成时降级为估算）。
    ///
    /// **可变借用**：滚动要建立当前 L1 区间的 L2 细锚点 —— 没有 L2 时
    /// `offset_of_line` 要从 64 MiB 的 L1 锚点扫到目标行，实测 1 GiB 上 **77 ms/帧**
    /// （`benches/probe_scroll`）。`ensure_l2` 是 `&mut self`，所以这里必须是 `&mut`。
    pub index: Option<&'a mut LineIndex>,
    /// 文件字节数（给「无索引时的线性外推」当上界）。
    pub file_len: u64,
}

/// 一次滚动/跳转的执行结果。
pub struct ScrollOutcome {
    /// 新的视口状态。
    pub viewport: Viewport,
    /// 这一帧的**最小**脏区域（正文区）。
    ///
    /// 调用方（`app::apply_scroll`）会在它之上补上「状态栏是否变了」的判断 ——
    /// 那一步需要状态栏文字的前后对比，只有 app 侧才有。保留这个字段是为了让
    /// 「滚动至少脏一块」这件事在类型上可见，也方便单测直接断言。
    #[allow(dead_code)] // 只有单测读它（app 侧自己按状态栏比对生成矩形）
    pub dirty: crate::dirty::DirtyRegion,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            top_line: 0,
            top_seg: 0,
            rows: Vec::new(),
            exact: false,
            bytes_read: 0,
            page_rows: 1,
            columns: 400,
            wrap: None,
        }
    }
}

impl Viewport {
    /// 建一个空视口（打开失败 / 还没打开时）。
    pub fn new(page_rows: usize, columns: u32) -> Self {
        Self {
            page_rows: page_rows.max(1),
            columns: columns.max(1),
            ..Self::default()
        }
    }

    /// 可见区最后一行的行号（`top_line + page_rows - 1`，饱和）。
    ///
    /// 目前只有单测用得到它 —— 保留是因为「视口覆盖哪些行」是这一层的核心概念，
    /// 去掉它会让 `top_line + page_rows - 1` 这个算式散落到调用方去。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn last_line(&self) -> u64 {
        self.top_line
            .saturating_add(self.page_rows.saturating_sub(1) as u64)
    }

    /// 整页行数（`PageUp`/`PageDown` 的步长）。
    pub fn page_step(&self) -> u64 {
        self.page_rows.max(1) as u64
    }
}

/// 无索引时估算平均行长要读多少字节。
///
/// 与首屏同一个口径（64 KiB）：足够量出平均行长，且与文件大小无关。
const ESTIMATE_WINDOW: u32 = 64 * 1024;

/// 从文件头读一个小窗口，量出「平均每行多少字节」。
///
/// 只在**索引完全不可用**（`--no-index`）时才调用，而且只在**跳转**时调用
/// —— 逐行滚动不需要它（下一行的偏移由当前窗口覆盖）。
///
/// 返回 `None`：文件为空，或窗口里连一条行尾都没有（整个文件是一行）。
pub fn measure_line_height(doc: &mut Document) -> Option<f64> {
    let file_len = doc.len();
    if file_len == 0 {
        return None;
    }
    let want = ESTIMATE_WINDOW.min(u32::try_from(file_len).unwrap_or(u32::MAX));
    let bytes = doc.read_range(0, want).ok()?;
    let mut lines = 0u64;
    for_each_line_count(&bytes, &mut lines);
    if lines == 0 {
        return None;
    }
    // 平均行长 = 读到的字节数 / 读到的行数。窗口读满时最后一行可能被截断，
    // 那会让平均值偏小一点点 —— 对一个「估算」来说无所谓，且**不会**影响精确路径。
    Some(bytes.len() as f64 / lines as f64)
}

/// 数一个字节窗口里有多少行（与 `for_each_line` 同口径，但不分配、不排版）。
fn for_each_line_count(bytes: &[u8], out: &mut u64) {
    projectdocs_text::for_each_line(bytes, 0, |_, _, _| *out += 1);
}

/// 执行一次滚动/跳转。**这是唯一会读字节的地方**（每次 ≤ 128 KiB）。
///
/// # 参数
///
/// - `current`：当前视口（提供 `top_line` / `page_rows` / `columns`）。
/// - `ctx`：文档 + 索引。
/// - `lines_per_wheel`：滚轮一格几行（需求给的 3）。
///
/// # 为什么「向下滚 `n` 行」不需要索引
///
/// 当前窗口里已经排好了 `page_rows + 2` 行。滚 `n` 行之后的新 `top_line` 是
/// `top_line + n`，而它的字节偏移**就在当前窗口里**（`rows[n]` 的行首）——
/// 前提是 `n <= SCROLL_MARGIN`（2）。超过时（滚轮 3 行、PageDown 一屏）
/// 就需要重新查偏移：有索引走索引，没有索引就**从当前窗口的末尾往后找**
/// （`locate_view` 的对齐逻辑会把落点向前对齐到行首）。
pub fn scroll(
    current: &Viewport,
    ctx: &mut ScrollContext<'_>,
    request: ScrollRequest,
    lines_per_wheel: i32,
) -> ScrollOutcome {
    match request {
        ScrollRequest::Lines(n) => {
            let step = i64::from(n) * i64::from(lines_per_wheel).max(1);
            scroll_by_lines(current, ctx, step)
        }
        ScrollRequest::Page(pages) => {
            let step = i64::from(pages) * current.page_step() as i64;
            scroll_by_lines(current, ctx, step)
        }
        ScrollRequest::ToLine(line) => jump_to_line(current, ctx, line),
        ScrollRequest::ToPosition { line, seg } => jump_to_position(current, ctx, line, seg),
        ScrollRequest::ToEnd => jump_to_end(current, ctx),
    }
}

/// 按相对**视觉行**滚动（负数向上）。
///
/// # 不换行时与旧路径逐字相同
///
/// `current.wrap == None` → 直接 `jump_to_line(top_line ± delta)`，一次读取
/// ≤ 128 KiB，`resolve_target` 的语义一字未改。
///
/// # 换行时
///
/// - **向下**：当前窗口里已经排好了 `page + 2` 个视觉行，`rows[k]` 就是目标顶行；
///   它自带绝对字节偏移（`RenderedRow::offset`），所以重排**不需要查索引**。
/// - **向上**：先看当前顶行内部能不能退（`top_seg >= k`）；不能时读**一个**
///   ≤ 128 KiB 的回看窗口，从窗口里取最后 `k` 个视觉行。窗口不够就退到窗口里
///   最早的那一行（比请求多滚一点，但读取量与文件大小无关这条不被破坏）。
fn scroll_by_lines(current: &Viewport, ctx: &mut ScrollContext<'_>, delta: i64) -> ScrollOutcome {
    if current.wrap.is_none() || delta == 0 {
        return jump_to_line(current, ctx, apply_delta(current.top_line, delta));
    }
    if delta > 0 {
        let k = delta as usize;
        if let Some(target) = current.rows.get(k) {
            return jump_to_row(current, ctx, target);
        }
        // 超出当前窗口：退回按行跳（少见：只有 MAX_PAGE_STEP 那种超大步长）。
        return jump_to_line(current, ctx, apply_delta(current.top_line, delta));
    }
    let k = delta.unsigned_abs() as u32;
    if current.top_seg >= k {
        // 顶行内部就能退：不必读任何字节，用当前行表前移即可。
        let top = current.rows.first();
        let mut vp = base_viewport(current);
        vp.top_line = current.top_line;
        vp.top_seg = current.top_seg - k;
        vp.exact = current.exact;
        vp.bytes_read = 0;
        vp.rows = current.rows.to_vec();
        if top.is_none() {
            return ScrollOutcome {
                viewport: vp,
                dirty: crate::dirty::DirtyRegion::body_only(),
            };
        }
        // `top_seg` 变小但这一帧的行表还是从旧顶段排的；下一次重排会按
        // `top_seg` 重新排（`rebuild_viewport` / `load_window` 都读它）。
        // 为了让**这一帧**立刻正确，按新顶段重排一次（≤ 128 KiB）。
        if let Some(top) = top {
            let line_start = top.offset.saturating_sub(u64::from(top.seg.start));
            if line_start != 0 || current.top_line == 0 {
                return jump_to_exact(
                    current,
                    ctx,
                    line_start,
                    current.top_line,
                    current.top_seg - k,
                );
            }
        }
        return ScrollOutcome {
            viewport: vp,
            dirty: crate::dirty::DirtyRegion::body_only(),
        };
    }
    match rows_before(current, ctx, k) {
        Some((before, bytes_read)) => ScrollOutcome {
            // **不重读**：回看窗口排出来的行 + 当前窗口的行正好接上，拼够一屏即可。
            // 这样一帧的读取量仍然 ≤ 128 KiB（bench 的硬断言守着）。
            viewport: prepend_view(current, before, bytes_read),
            dirty: crate::dirty::DirtyRegion::body_only(),
        },
        None => jump_to_line(current, ctx, apply_delta(current.top_line, delta)),
    }
}

/// 把「回看窗口里的最后 k 行」接到当前行表前面，拼出新的视口。
fn prepend_view(
    current: &Viewport,
    before: Vec<projectdocs_text::RenderedRow>,
    bytes_read: u32,
) -> Viewport {
    let mut vp = base_viewport(current);
    vp.bytes_read = bytes_read;
    vp.exact = current.exact;
    if let Some(first) = before.first() {
        vp.top_line = first.line_no;
        vp.top_seg = first.seg_index;
    }
    vp.rows = before;
    vp.rows.extend_from_slice(&current.rows);
    vp.rows.truncate(vp.page_rows + projectdocs_text::SCROLL_MARGIN);
    vp
}

/// 跳到第 `line` 行（行首，`top_seg = 0`）。
fn jump_to_line(current: &Viewport, ctx: &mut ScrollContext<'_>, line: u64) -> ScrollOutcome {
    jump_to_position(current, ctx, line, 0)
}

/// 跳到第 `line` 行的第 `seg` 段视觉行（落点可能要按索引/估算查）。
///
/// 估算落点不精确时**不假装能定位到段**：`seg` 被夹成 0（落在行首附近）——
/// 比「把第 3 段画成第 0 段」诚实。
fn jump_to_position(
    current: &Viewport,
    ctx: &mut ScrollContext<'_>,
    line: u64,
    seg: u32,
) -> ScrollOutcome {
    let page = current.page_rows.max(1);
    let mut vp = base_viewport(current);
    let Some(pos) = position_of_line(ctx, line) else {
        return ScrollOutcome {
            viewport: vp,
            dirty: crate::dirty::DirtyRegion::body_only(),
        };
    };
    let seg = if pos.exact { seg } else { 0 };
    let mut view = TextView::new();
    view.set_wrap(current.wrap);
    view.set_top_segment(seg);
    if view
        .locate_view(ctx.doc, pos.byte_offset, pos.line, page, current.columns)
        .is_err()
    {
        return ScrollOutcome {
            viewport: vp,
            dirty: crate::dirty::DirtyRegion::body_only(),
        };
    }
    vp.top_line = view.top_line();
    vp.top_seg = view.top_segment_effective();
    vp.exact = pos.exact;
    vp.bytes_read = view.bytes_read();
    vp.rows = view.rows().to_vec();
    debug_assert!(
        vp.bytes_read as u64
            <= u64::from(projectdocs_text::SCROLL_READ_BYTES) + u64::from(ESTIMATE_WINDOW),
        "一次跳转的读取量必须与文件大小无关：{}",
        vp.bytes_read
    );
    ScrollOutcome {
        dirty: dirty_for(current, &vp),
        viewport: vp,
    }
}

/// 从**已知的行首字节偏移**重排（视觉行自带的 `offset`，不查索引）。
fn jump_to_exact(
    current: &Viewport,
    ctx: &mut ScrollContext<'_>,
    line_start: u64,
    line: u64,
    seg: u32,
) -> ScrollOutcome {
    let page = current.page_rows.max(1);
    let mut vp = base_viewport(current);
    let mut view = TextView::new();
    view.set_wrap(current.wrap);
    view.set_top_segment(seg);
    if view
        .load_window(ctx.doc, line_start, line, page, current.columns, 0)
        .is_err()
    {
        return ScrollOutcome {
            viewport: vp,
            dirty: crate::dirty::DirtyRegion::body_only(),
        };
    }
    vp.top_line = view.top_line();
    vp.top_seg = view.top_segment_effective();
    vp.exact = current.exact;
    vp.bytes_read = view.bytes_read();
    vp.rows = view.rows().to_vec();
    ScrollOutcome {
        dirty: dirty_for(current, &vp),
        viewport: vp,
    }
}

/// 用视觉行自带的**绝对字节偏移**重排（不查索引）。向下滚动的热路径。
fn jump_to_row(
    current: &Viewport,
    ctx: &mut ScrollContext<'_>,
    row: &projectdocs_text::RenderedRow,
) -> ScrollOutcome {
    // 解码路径的 offset 填的是 0（字节与原文件不对应）→ 退回按行查偏移。
    if row.offset == 0 && (row.line_no != 0 || row.seg.start != 0) {
        return jump_to_position(current, ctx, row.line_no, row.seg_index);
    }
    let line_start = row.offset.saturating_sub(u64::from(row.seg.start));
    jump_to_exact(current, ctx, line_start, row.line_no, row.seg_index)
}

/// 一个只带「窗口尺寸」、其余全默认的新视口（所有滚动路径共用）。
fn base_viewport(current: &Viewport) -> Viewport {
    Viewport {
        page_rows: current.page_rows.max(1),
        columns: current.columns,
        wrap: current.wrap,
        top_seg: 0,
        ..Viewport::default()
    }
}

/// 目标行的精确/估算偏移（与 `LineIndex::locate_line` 的三条路一致）。
fn position_of_line(
    ctx: &mut ScrollContext<'_>,
    line: u64,
) -> Option<projectdocs_core::LinePosition> {
    // 目标行不可能超过总行数：有索引就夹到 `total - 1`，没有就用估算值兜底。
    let max_line = ctx
        .index
        .as_deref()
        .and_then(|idx| idx.total_lines())
        .map(|t| t.saturating_sub(1))
        .unwrap_or(u64::MAX);
    let line = line.min(max_line);

    // 无索引时的外推依据：读一次 64 KiB 量平均行长。**只在索引给不出落点时**发生，
    // 所以「有索引 → 滚动不读额外字节」这条性质没被破坏。
    let need_estimate = match ctx.index.as_deref() {
        Some(idx) => !ctx_has_offset(idx, line),
        None => true,
    };
    let estimate = if need_estimate {
        measure_line_height(ctx.doc).map(|bpl| LineEstimate::new(bpl, ctx.file_len))
    } else {
        None
    };

    let pos = match ctx.index.as_deref_mut() {
        Some(idx) => idx.locate_line_cached(line, ctx.doc, estimate),
        // C05：小文件可以花至多 1 MiB 的真实读取换精确定位；大文件仍不得
        // 为了一次跳转回退到全文数行。
        None if ctx.file_len <= 1024 * 1024 => {
            ctx.doc.offset_of_line(line).map(|byte_offset| {
                projectdocs_core::LinePosition {
                    byte_offset,
                    line,
                    exact: true,
                }
            })
        }
        None => None,
    };
    pos.or_else(|| {
        // 完全没索引：自己算一个落点。
        estimate.map(|e| LinePosition {
            byte_offset: (line as f64 * e.bytes_per_line)
                .round()
                .clamp(0.0, ctx.file_len.saturating_sub(1) as f64) as u64,
            line,
            exact: false,
        })
    })
}

/// 当前视口之前 `k` 个视觉行（向上滚动用）。
///
/// 只读**一个** ≤ 128 KiB 的窗口（从 `top_line` 的行首往前）。窗口里的完整行
/// 按行号顺序排版，取最后 `k` 行；不够就全给（多滚一点，读取预算不破）。
/// 返回 `(rows, bytes_read)`；`None` = 已经到文件头或读不到。
fn rows_before(
    current: &Viewport,
    ctx: &mut ScrollContext<'_>,
    k: u32,
) -> Option<(Vec<projectdocs_text::RenderedRow>, u32)> {
    if k == 0 || current.top_line == 0 {
        return None;
    }
    let top = current.rows.first()?;
    // 解码路径没有可用的绝对偏移 → 退回按行跳。
    if top.offset == 0 {
        return None;
    }
    let top_line_start = top.offset.saturating_sub(u64::from(top.seg.start));
    if top_line_start == 0 {
        return None;
    }
    let want = projectdocs_text::SCROLL_READ_BYTES.min(u32::try_from(top_line_start).ok()?);
    let from = top_line_start - u64::from(want);
    let buf = ctx.doc.read_range(from, want).ok()?;
    // 只使用**完整的行**：`from > 0` 时第一段可能是某行的尾巴，跳过它。
    let mut first = 0usize;
    if from > 0 {
        let mut i = 0usize;
        while i < buf.len() {
            match buf[i] {
                b'\r' => {
                    let crlf = usize::from(buf.get(i + 1) == Some(&b'\n'));
                    first = i + crlf + 1;
                    break;
                }
                b'\n' => {
                    first = i + 1;
                    break;
                }
                _ => i += 1,
            }
        }
        if first == 0 {
            return None; // 一窗里连一条行尾都没有（超长行）：交给按行跳。
        }
    }
    let body = &buf[first..];
    let base_off = from + first as u64;
    let mut lines = 0u64;
    projectdocs_text::for_each_line(body, 0, |_, _, _| lines += 1);
    if lines == 0 {
        return None;
    }
    let base_line = current.top_line.checked_sub(lines)?;
    let mut view = TextView::new();
    view.set_wrap(current.wrap);
    // 只排这一窗，预算给足（窗口 ≤ 128 KiB，行数/视觉行数都有界）。
    view.layout_from(
        base_off,
        base_line,
        body,
        usize::MAX,
        current.columns,
    );
    let rows = view.rows();
    if rows.is_empty() {
        return None;
    }
    let take = (k as usize).min(rows.len());
    Some((
        rows[rows.len() - take..].to_vec(),
        buf.len() as u32,
    ))
}

/// 索引能否给出这一行的精确偏移（不真的去查，只看它覆盖到哪）。
///
/// 用 `offset_of_line` 的代价是它**会扫**（最多 64 MiB）。这里只是判断「要不要
/// 准备估算依据」，用一个廉价的覆盖判断就够：`total_lines` 精确且目标在其中
/// → 不需要估算。其余情况都准备一份（多读 64 KiB 不影响滚动，因为滚动走的是
/// `Lines` 分支里的小目标，通常命中索引）。
fn ctx_has_offset(idx: &LineIndex, line: u64) -> bool {
    match idx.total_lines() {
        Some(total) => line < total,
        None => false,
    }
}

/// 跳到文件末尾。
///
/// # 为什么这里**不**从文件头数行
///
/// 数行 = 全文扫描 = 分钟级操作（SPEC §1.2 第 3 条：任何需要读完整文件的操作都必须
/// 可取消、有进度）。而「跳到末尾」是用户按 `Ctrl+End` 的即时动作，必须与文件大小无关。
/// 做法是 `core::last_lines`：从文件尾反向读 ≤ 64 KiB，用 `memrchr` 找行尾。
///
/// # 行号从哪来
///
/// 从索引：`total_lines - rows`。索引不可用时就**没有行号**（`None`），
/// 状态栏显示 `≈`。这是 SPEC §5.2 的取舍，本函数不试图藏起它。
fn jump_to_end(current: &Viewport, ctx: &mut ScrollContext<'_>) -> ScrollOutcome {
    let page = current.page_rows.max(1);
    let mut vp = base_viewport(current);
    let Ok(tail) = last_lines(ctx.doc, page + 2, TAIL_WINDOW) else {
        return ScrollOutcome {
            viewport: vp,
            dirty: crate::dirty::DirtyRegion::body_only(),
        };
    };
    if tail.lines.is_empty() {
        return ScrollOutcome {
            viewport: vp,
            dirty: crate::dirty::DirtyRegion::body_only(),
        };
    }
    // 取最后 `page + 2` 行；不足则全取。
    let picked = tail.last(page + 2).to_vec();
    let first = &picked[0];
    // 行号：索引给出总行数时，这一屏第一行 = 总数 − 本屏行数。
    //
    // `saturating_sub` 已经处理了「文件比一屏还短」（结果是 0，正好对）。
    // 这里**不需要**再看 `more_before`：那个标志说明「尾部窗口之外还有内容」，
    // 而一屏行数是从文件尾往回数的，与窗口大小无关。
    let top_line = ctx
        .index
        .as_deref()
        .and_then(|idx| idx.total_lines())
        .map(|total| total.saturating_sub(picked.len() as u64));
    // 从这一屏的第一行重新排版：跳转与滚动共用同一条渲染路径，避免两套行号逻辑。
    let mut view = TextView::new();
    view.set_wrap(current.wrap);
    let line = top_line.unwrap_or(0);
    // **1.1c**：换行时尾部这几行会折成**多于** `page + 2` 个视觉行。要看到真正的
    // 文件尾，就得先把尾部窗口排完，再取**最后** `page + 2` 个视觉行 —— 而不是
    // 从第一行起只排一屏（那会停在文件尾之前好几行）。预算 = 行数 × 每行最多段数。
    let budget = match current.wrap {
        Some(w) => picked
            .len()
            .saturating_mul((usize::try_from(projectdocs_text::DEFAULT_MAX_COLUMNS / w.max(1)).unwrap_or(0)) + 2)
            .min(200_000),
        None => page,
    };
    if view
        .locate_view(ctx.doc, first.0, line, budget, current.columns)
        .is_ok()
    {
        let rows = view.rows();
        if current.wrap.is_some() && rows.len() > page + 2 {
            let take = page + 2;
            vp.rows = rows[rows.len() - take..].to_vec();
            if let Some(first) = vp.rows.first() {
                vp.top_line = first.line_no;
                vp.top_seg = first.seg_index;
            }
        } else {
            vp.top_line = view.top_line();
            vp.top_seg = view.top_segment_effective();
            vp.rows = rows.to_vec();
        }
        vp.exact = top_line.is_some();
        vp.bytes_read = tail.bytes_read;
    } else {
        vp.bytes_read = tail.bytes_read;
    }
    let dirty = dirty_for(current, &vp);
    ScrollOutcome {
        viewport: vp,
        dirty,
    }
}

/// 一次滚动之后脏哪几块。
///
/// **正文区永远脏**（GDI 没有纹理平移，整片正文必须重画 —— GDI-ASSESSMENT §3.3）。
/// 状态栏只在**它的文字会变**时脏：行号段的文字变了，或者精确/估算标记变了。
/// 这就是「一次滚动的重绘面积 = 状态栏 + 视口整体，或更小」这句话的落地。
fn dirty_for(old: &Viewport, new: &Viewport) -> crate::dirty::DirtyRegion {
    let _ = old;
    let _ = new;
    // 行号段的文字由 `app::status_parts` 逐次比对；本模块不复制那份逻辑，
    // 所以这里保守地只报正文脏 —— 状态栏由调用方按自己的比对结果补上。
    crate::dirty::DirtyRegion::body_only()
}

/// 把一个相对滚动请求换算成**目标行号**（不读文件、不排版）。
///
/// 它是 [`scroll`] 的语义基准：`scroll` 要先知道「滚到哪一行」才去查偏移。
/// 单测用它把「滚轮一格 = 3 行」「PageUp = 减一屏」「滚过头要饱和」这三条
/// 独立于任何 IO 地钉住。
#[cfg_attr(not(test), allow(dead_code))]
pub fn resolve_target(current: &Viewport, request: ScrollRequest, lines_per_wheel: i32) -> u64 {
    match request {
        ScrollRequest::Lines(n) => {
            let step = i64::from(n) * i64::from(lines_per_wheel).max(1);
            apply_delta(current.top_line, step)
        }
        ScrollRequest::Page(p) => {
            apply_delta(current.top_line, i64::from(p) * current.page_step() as i64)
        }
        ScrollRequest::ToLine(line) => line,
        ScrollRequest::ToPosition { line, .. } => line,
        // 末尾不是「一个行号」能表达的（它由索引或反向扫描决定），用饱和上界表示。
        ScrollRequest::ToEnd => u64::MAX,
    }
}

/// 行号加减（饱和，不 panic、不回绕）。
fn apply_delta(from: u64, delta: i64) -> u64 {
    if delta >= 0 {
        from.saturating_add(delta as u64)
    } else {
        from.saturating_sub(delta.unsigned_abs())
    }
}

/// `rows` 与 `body_height` 的换算（供 `app.rs` 在 `WM_SIZE` 之后重算）。
pub fn rows_for_height(body_height: i32, line_height: i32) -> usize {
    visible_rows(body_height, line_height).max(1)
}

#[cfg(test)]
mod tests;

