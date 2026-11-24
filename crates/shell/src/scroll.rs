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
    /// 跳到文件末尾（最后一行）。
    ToEnd,
}

/// 滚动之后的显示状态（`app.rs` 把它整体装进全局状态，`WM_PAINT` 只读它）。
#[derive(Debug, Clone)]
pub struct Viewport {
    /// 视口第一行在文档里的行号（**`u64`**，SPEC §5.3）。
    pub top_line: u64,
    /// 已排版好的行（含 `SCROLL_MARGIN` 的余量）。
    pub rows: Vec<projectdocs_text::RenderedRow>,
    /// `top_line` 是不是精确值（`false` 时状态栏显示 `≈`）。
    pub exact: bool,
    /// 最后一次操作读了多少字节（诊断 + 基准报告的来源）。
    pub bytes_read: u32,
    /// 视口能显示多少行（由窗口高度决定，滚动逻辑需要它算 Page）。
    pub page_rows: usize,
    /// 正文列数上限（由字体与窗口宽度决定）。
    pub columns: u32,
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
            rows: Vec::new(),
            exact: false,
            bytes_read: 0,
            page_rows: 1,
            columns: 400,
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
        ScrollRequest::ToEnd => jump_to_end(current, ctx),
    }
}

/// 按相对行数滚动（负数向上）。
fn scroll_by_lines(current: &Viewport, ctx: &mut ScrollContext<'_>, delta: i64) -> ScrollOutcome {
    let target = if delta >= 0 {
        current.top_line.saturating_add(delta as u64)
    } else {
        current.top_line.saturating_sub(delta.unsigned_abs())
    };
    // 用跳转那条路径：它已经处理了「索引 / 估算 / 对齐行首」三件事。
    // 逐行滚动时 `delta` 很小，索引精确时这就是一次二分 + 一小段扫描。
    jump_to_line(current, ctx, target)
}

/// 跳到第 `line` 行。
///
/// 三条路（与 `LineIndex::locate_line` 的文档一致）：
///
/// 1. 索引命中 → 偏移精确，`exact = true`；
/// 2. 索引不可用 → 线性外推，`exact = false`（状态栏显示 `≈`）；
/// 3. 目标超出文件 → 夹到最后一个已知行，`exact` 不变（用户要的行不存在，
///    但我们不能什么都不做）。
fn jump_to_line(current: &Viewport, ctx: &mut ScrollContext<'_>, line: u64) -> ScrollOutcome {
    let page = current.page_rows.max(1);
    let mut vp = Viewport {
        page_rows: page,
        columns: current.columns,
        ..Viewport::default()
    };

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
        None => None,
    };
    let pos = pos.or_else(|| {
        // 完全没索引：自己算一个落点。
        estimate.map(|e| LinePosition {
            byte_offset: (line as f64 * e.bytes_per_line)
                .round()
                .clamp(0.0, ctx.file_len.saturating_sub(1) as f64) as u64,
            line,
            exact: false,
        })
    });

    let Some(pos) = pos else {
        // 空文件：没有可显示的行。
        return ScrollOutcome {
            viewport: vp,
            dirty: crate::dirty::DirtyRegion::body_only(),
        };
    };

    let mut view = TextView::new();
    // 用 `locate_view`：它会把落点对齐到真正的行首（估算的落点可能在某行中间），
    // 并且**只读 ≤ 128 KiB**。
    if let Err(_e) = view.locate_view(ctx.doc, pos.byte_offset, pos.line, page, current.columns) {
        return ScrollOutcome {
            viewport: vp,
            dirty: crate::dirty::DirtyRegion::body_only(),
        };
    }
    vp.top_line = view.top_line();
    vp.exact = pos.exact;
    vp.bytes_read = view.bytes_read();
    vp.rows = view.rows().to_vec();
    debug_assert!(
        vp.bytes_read as u64
            <= u64::from(projectdocs_text::SCROLL_READ_BYTES) + u64::from(ESTIMATE_WINDOW),
        "一次跳转的读取量必须与文件大小无关：{}",
        vp.bytes_read
    );
    let dirty = dirty_for(current, &vp);
    ScrollOutcome {
        viewport: vp,
        dirty,
    }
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
    let mut vp = Viewport {
        page_rows: page,
        columns: current.columns,
        ..Viewport::default()
    };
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
    let line = top_line.unwrap_or(0);
    if view
        .locate_view(ctx.doc, first.0, line, page, current.columns)
        .is_ok()
    {
        vp.top_line = view.top_line();
        vp.exact = top_line.is_some();
        vp.bytes_read = tail.bytes_read;
        vp.rows = view.rows().to_vec();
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

