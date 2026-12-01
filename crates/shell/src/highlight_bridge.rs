//! **P8：把高亮引擎接到屏幕上**（`crates/highlight` 与 `app` / `view` 之间的桥）。
//!
//! # 这一层只做三件事
//!
//! ```text
//! ① 读一个窗口，把视口每一行的**字节**切出来（一次读取，不是每行一次）
//! ② 交给 Engine::highlight_screen → 每行一组颜色区间
//! ③ 搬进 AppState::colours（与 viewport.rows 一一对应）
//! ```
//!
//! # 读字节为什么不走索引
//!
//! 因为**不需要**：`scroll::Viewport` 携带的 `rows` 就是「从 `block_start` 起
//! 128 KiB 窗口里切出来的那些行」。本模块用**同一个切分器**（`for_each_line`）
//! 重切一遍同一个窗口，得到的就是与排版**逐行对齐**的字节 —— 行尾规则只有一处
//! （`crates/text::lines`），所以两边的「第 i 行」不可能是不同的行。
//!
//! # 回扫怎么办（这一层的取舍，必须说清）
//!
//! 回扫要「视口**之前**那几行」的字节，而窗口里只有从 `block_start` 起的内容。
//! 三条事实决定了这里的做法：
//!
//! 1. **滚动是最常见的情形**：`Engine` 记着上一帧的末行状态（`resume`），
//!    向下滚动 3 行时回扫距离**正好是 0**；
//! 2. **检查点**：跳过检查点整点时回扫 ≤ 255 行，而这些行绝大多数已经在
//!    窗口里（窗口是视口的 5–20 倍）；
//! 3. **回扫真的需要窗口外**时（大跳转），本模块**按行号顺序读一个额外的
//!    128 KiB 窗口**，从它的末尾往前数需要的行数。
//!
//! 第三条的实现见 [`read_back`]：它只用 `doc.read_range`，不查索引 ——
//! 索引在滚动路径上已经被 `scroll()` 借走了，这一层不能要第二次 `&mut`。
//!
//! # 所有失败都收敛成「这一行没颜色」
//!
//! 读不到 / 窗口切不出那一行 / 码元数对不上 —— 每一种都只是让那一行的
//! `Spans` 空着。窗口照常画，最坏的结果是「这一屏没颜色」。

use projectdocs_core::{ByteOffset, Document};
use projectdocs_highlight::{Engine, LineIn, Spans};
use projectdocs_text::RenderedRow;

/// 为着色**额外**读多少字节（回扫用；与排版窗口同一个量级）。
///
/// 独立常量而不复用 `SCROLL_READ_BYTES`：那个是**排版**预算，这个是**着色**
/// 预算。两者现在恰好都用 128 KiB，但它们是两个可以独立调整的量
/// （排版读多少由视口大小决定，回扫读多少由回扫行数 × 行长决定）。
pub const HIGHLIGHT_WINDOW: u32 = 128 * 1024;

/// 一屏高亮的结果。
#[derive(Debug, Default)]
pub struct Highlighted {
    /// 每行的颜色区间（与输入 `rows` 一一对应，长度已对齐）。
    pub spans: Vec<Spans>,
    /// 这次计算花了多少微秒（`PDC_DEBUG_HIGHLIGHT` 会打印）。
    pub us: u64,
    /// 有多少行**有颜色**（诊断：整屏灰色说明引擎降级了）。
    pub coloured_rows: usize,
}

/// 给一屏的每一行算颜色。
///
/// # 参数
///
/// - `doc`：读字节的唯一来源。
/// - `engine`：这个文件的高亮引擎（持有检查点表与复用缓冲）。
/// - `rows`：视口里已排版的行。
/// - `block_start`：视口第一行的**字节偏移**（`scroll` 路径已经算过）。
pub fn highlight_rows(
    doc: &mut Document,
    engine: &mut Engine,
    rows: &[RenderedRow],
    block_start: ByteOffset,
) -> Highlighted {
    let t0 = std::time::Instant::now();
    let mut out = Highlighted::default();
    if rows.is_empty() {
        return out;
    }

    // ── ① 读一个窗口，按行切出每一行的字节 ────────────────────────────
    let remaining = doc.len().saturating_sub(block_start);
    let want = HIGHLIGHT_WINDOW.min(u32::try_from(remaining).unwrap_or(u32::MAX));
    let Ok(bytes) = doc.read_range(block_start, want) else {
        // 读不到：整屏不着色（渲染路径不能 panic）。
        out.spans = rows.iter().map(|_| Spans::new()).collect();
        return out;
    };

    // 窗口内每一条**缓冲行**的 (起始, 长度)。**与 `TextView::layout_from`
    // 用同一个切分器**，所以「第 i 行」在两处是同一行。
    let mut line_ranges: Vec<(u32, u32)> = Vec::new();
    projectdocs_text::for_each_line(&bytes, 0, |off, len, _eol| {
        line_ranges.push((off as u32, len));
    });

    // ── ① b：按**缓冲行**分组（软换行时一条缓冲行可能是多个 `RenderedRow`）──
    //
    // # 为什么必须分组扫
    //
    // `Engine` 的状态机是「一行推进一次」。若把同一缓冲行的两段当成两条输入，
    // 块注释 / 三引号 / Markdown 围栏的状态会被推进两次 —— 屏幕上第二段以后
    // 的颜色会整体错位。所以：每组只建一个 `LineIn`（整行字节），扫完再把
    // 颜色区间切回各段。
    let mut groups: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    while i < rows.len() {
        let start = i;
        let line = rows[i].line_no;
        while i < rows.len() && rows[i].line_no == line {
            i += 1;
        }
        groups.push((start, i));
    }

    let first_line = rows[0].line_no;
    let mut inputs: Vec<LineIn<'_>> = Vec::with_capacity(groups.len());
    for &(start, end) in &groups {
        let source_line = rows[start].line_no.saturating_sub(first_line) as usize;
        let (off, len) = line_ranges
            .get(source_line)
            .copied()
            .unwrap_or((bytes.len() as u32, 0));
        let a = (off as usize).min(bytes.len());
        let b = (a + len as usize).min(bytes.len());
        let line_bytes = &bytes[a..b];
        // 单行（不换行 / 这一行没有折）：保持原来的口径，逐字节等价。
        // 多段：`unit_count` 取**整行**排版的码元数，引擎的区间才是整行坐标。
        let unit_count = if end - start == 1 {
            rows[start].line.unit_count() as u16
        } else {
            let mut whole = projectdocs_text::RenderedLine::default();
            projectdocs_text::layout::layout_line(
                line_bytes,
                0,
                projectdocs_text::DEFAULT_MAX_COLUMNS,
                &mut whole,
            );
            whole.unit_count().min(u16::MAX as u32) as u16
        };
        inputs.push(LineIn {
            line_no: rows[start].line_no,
            bytes: line_bytes,
            unit_count,
            is_long: rows[start..end].iter().any(|r| r.line.is_long),
        });
    }

    // ── ② 回扫缓冲（只有真的需要时才读）───────────────────────────────
    //
    // `plan_for` 是**纯查询**（查 resume / 检查点），所以这里问它一次不花钱。
    let plan = engine.plan_for(first_line);
    let back = if !plan.is_giving_up() && plan.start < first_line {
        read_back(doc, block_start, first_line, plan.start)
    } else {
        None
    };

    let read = |line: u64| -> Option<&[u8]> {
        if line >= first_line {
            let index = line.saturating_sub(first_line) as usize;
            if let Some((off, len)) = line_ranges.get(index).copied() {
                let a = (off as usize).min(bytes.len());
                let b = (a + len as usize).min(bytes.len());
                return Some(&bytes[a..b]);
            }
        }
        back.as_ref()?.get(line)
    };

    // ── ③ 跑引擎，并把整行的区间切回各段 ─────────────────────────────
    let outs = engine.highlight_screen(first_line, &inputs, read);
    out.spans = Vec::with_capacity(rows.len());
    for (g, &(start, end)) in groups.iter().enumerate() {
        let Some(line_out) = outs.get(g) else {
            for _ in start..end {
                out.spans.push(Spans::new());
            }
            continue;
        };
        if end - start == 1 {
            out.spans.push(line_out.spans.clone());
            continue;
        }
        // 整行的码元 → 字节映射（引擎的区间是整行码元坐标）。
        let mut whole_starts = Vec::new();
        let whole_units = inputs[g].unit_count;
        let whole_ok = projectdocs_highlight::attach::unit_starts(
            inputs[g].bytes,
            whole_units,
            &mut whole_starts,
        )
        .is_some();
        for r in start..end {
            out.spans.push(slice_spans_for_segment(
                &rows[r],
                &inputs[g].bytes,
                &line_out.spans,
                &whole_starts,
                whole_ok,
            ));
        }
    }
    out.coloured_rows = out.spans.iter().filter(|s| !s.is_empty()).count();
    // 行数必须与视口一致：调用方按下标取，越界会把颜色画到别的行上。
    while out.spans.len() < rows.len() {
        out.spans.push(Spans::new());
    }
    out.spans.truncate(rows.len());
    out.us = t0.elapsed().as_micros() as u64;
    out
}

/// 把「整行码元坐标」的颜色区间切到**一个视觉行段**上。
///
/// # 为什么走字节而不是直接按码元数拼
///
/// 续行的 Tab 制表位从段首重算（`wrap` 的纪律），于是同一个字符在「整行排版」
/// 与「段排版」里的码元下标可能不同（`abcde\tX`：Tab 补 3 格 vs 4 格）。
/// 用字节做中间量就能精确定位到同一个字符：整行区间 → 字节 → 段内码元。
fn slice_spans_for_segment(
    row: &RenderedRow,
    line_bytes: &[u8],
    whole: &Spans,
    whole_starts: &[u32],
    whole_ok: bool,
) -> Spans {
    let mut out = Spans::new();
    if !whole_ok || whole.is_empty() {
        return out;
    }
    let a = (row.seg.start as usize).min(line_bytes.len());
    let b = (row.seg.end as usize).min(line_bytes.len()).max(a);
    let seg_bytes = &line_bytes[a..b];
    let mut seg_starts = Vec::new();
    if projectdocs_highlight::attach::unit_starts(
        seg_bytes,
        row.line.unit_count() as u16,
        &mut seg_starts,
    )
    .is_none()
    {
        return out;
    }
    for run in whole.as_slice() {
        let Some(&rb0) = whole_starts.get(run.start as usize) else {
            continue;
        };
        let Some(&rb1) = whole_starts.get(run.end as usize) else {
            continue;
        };
        // 整行字节坐标 → 段内字节坐标。
        let lo = rb0.max(row.seg.start);
        let hi = rb1.min(row.seg.end);
        if hi <= lo {
            continue;
        }
        let lo = (lo - row.seg.start) as u32;
        let hi = (hi - row.seg.start) as u32;
        let s0 = seg_starts.partition_point(|&x| x < lo);
        let s1 = seg_starts.partition_point(|&x| x < hi);
        if s1 > s0 {
            out.push(projectdocs_highlight::Run {
                start: s0.min(u16::MAX as usize) as u16,
                end: s1.min(u16::MAX as usize) as u16,
                style: run.style,
            });
        }
    }
    out
}

/// 回扫用的一小段字节（按行号索引）。
struct BackBytes {
    buf: Vec<u8>,
    /// 每一行：`(行号, 在这一缓冲里的起始偏移)`，按行号升序。
    lines: Vec<(u64, u32)>,
}

impl BackBytes {
    /// 取第 `line` 行的字节（到下一行首为止；最后一行到缓冲尾）。
    fn get(&self, line: u64) -> Option<&[u8]> {
        let pos = self.lines.binary_search_by_key(&line, |&(l, _)| l).ok()?;
        let start = self.lines[pos].1 as usize;
        let end = if pos + 1 < self.lines.len() {
            self.lines[pos + 1].1 as usize
        } else {
            self.buf.len()
        };
        self.buf.get(start..end)
    }
}

/// 读「第 `first_line` 行之前的那 `first_line - want_from` 行」的字节。
///
/// # 做法：读 `block_start` 之前的一个窗口，从**末尾**往前数行
///
/// 为什么从末尾数：回扫要的是「离视口最近的那几行」，而窗口是按字节读的 ——
/// 末尾的那几行正是最近的那几行。往前多读 8 KiB 是为了避免窗口正好切在
/// 那一行的中间（切在半行上的行会被当成一行，行号会整体偏一格）。
///
/// 返回 `None` 表示读不到（IO 失败 / `block_start` 就在文件头）——
/// 调用方（`Engine::reach`）会因此降级，而不是猜。
fn read_back(
    doc: &mut Document,
    block_start: ByteOffset,
    first_line: u64,
    want_from: u64,
) -> Option<BackBytes> {
    let need = first_line.checked_sub(want_from)?;
    if need == 0 || block_start == 0 {
        return None;
    }
    let want = HIGHLIGHT_WINDOW.min(u32::try_from(block_start).unwrap_or(u32::MAX));
    let from = block_start.saturating_sub(u64::from(want));
    let buf = doc.read_range(from, (block_start - from) as u32).ok()?;

    // 行首偏移（在 `buf` 里的下标）。
    let mut heads: Vec<u32> = Vec::new();
    projectdocs_text::for_each_line(&buf, 0, |off, _len, _eol| heads.push(off as u32));
    if heads.is_empty() {
        return None;
    }
    // 从末尾取 `need` 个行首 —— 它们就是「离视口最近的那几行」。
    let take = (need as usize).min(heads.len());
    let tail = heads.len() - take;
    let lines: Vec<(u64, u32)> = heads[tail..]
        .iter()
        .enumerate()
        .map(|(i, &off)| (want_from + i as u64, off))
        .collect();
    Some(BackBytes { buf, lines })
}

#[cfg(test)]
mod tests {
    use super::*;
    use projectdocs_text::{layout_line, Lang, RenderedLine, Tier};

    /// 造临时文件并排版前 `rows_wanted` 行。
    fn screen(text: &str, rows_wanted: usize) -> (std::path::PathBuf, Document, Vec<RenderedRow>) {
        let dir = projectdocs_testutil::process_dir("shell/highlight");
        let path = dir.join(format!(
            "screen-{}-{}.rs",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::write(&path, text).unwrap();
        let doc = Document::open(&path).unwrap();
        let mut rows = Vec::new();
        let b = text.as_bytes();
        projectdocs_text::for_each_line(b, 0, |off, len, _| {
            if rows.len() >= rows_wanted {
                return;
            }
            let mut line = RenderedLine::default();
            layout_line(&b[off as usize..(off as usize + len as usize)], 0, 400, &mut line);
            rows.push(RenderedRow {
                line_no: rows.len() as u64,
                line,
                seg: projectdocs_text::WrapSegment {
                    start: 0,
                    end: len,
                },
                ..RenderedRow::default()
            });
        });
        (path, doc, rows)
    }

    #[test]
    fn a_rust_screen_gets_keyword_colours() {
        let (path, mut doc, rows) = screen("fn main() {\n    let x = 1;\n}\n", 3);
        let mut engine = Engine::new(Lang::Rust, Tier::Full);
        let out = highlight_rows(&mut doc, &mut engine, &rows, 0);
        assert_eq!(out.spans.len(), 3, "每行一个区间表");
        assert!(out.coloured_rows >= 2, "至少两行有颜色");
        assert!(!out.spans[0].is_empty(), "`fn` 必须着色");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn plain_text_has_no_colours() {
        let (path, mut doc, rows) = screen("hello\nworld\n", 2);
        let mut engine = Engine::new(Lang::PlainText, Tier::Full);
        let out = highlight_rows(&mut doc, &mut engine, &rows, 0);
        assert_eq!(out.spans.len(), 2);
        assert_eq!(out.coloured_rows, 0, "纯文本档一个颜色都没有");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_block_comment_spanning_lines_is_coloured_on_every_line() {
        let (path, mut doc, rows) = screen("/* a\nb\nc */\nx\n", 4);
        let mut engine = Engine::new(Lang::Rust, Tier::Full);
        let out = highlight_rows(&mut doc, &mut engine, &rows, 0);
        for i in 0..3 {
            assert!(!out.spans[i].is_empty(), "第 {i} 行在注释里");
        }
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn an_empty_screen_is_harmless() {
        let (path, mut doc, _rows) = screen("a\n", 1);
        let mut engine = Engine::new(Lang::Rust, Tier::Full);
        let out = highlight_rows(&mut doc, &mut engine, &[], 0);
        assert!(out.spans.is_empty());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn spans_length_always_matches_the_rows_given() {
        // 视口要 5 行但文件只有 1 行：行数必须仍然对齐（否则会画到别的行上）。
        let (path, mut doc, rows) = screen("fn a() {}\n", 1);
        let mut engine = Engine::new(Lang::Rust, Tier::Full);
        let out = highlight_rows(&mut doc, &mut engine, &rows, 0);
        assert_eq!(out.spans.len(), rows.len());
        let _ = std::fs::remove_file(path);
    }

    /// 造一个**折过行**的屏（与 `TextView` 生产路径同一个排版器）。
    fn wrapped_screen(
        text: &str,
        columns: u32,
    ) -> (std::path::PathBuf, Document, Vec<RenderedRow>) {
        let dir = projectdocs_testutil::process_dir("shell/highlight");
        let path = dir.join(format!(
            "wrap-{}-{}.rs",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::write(&path, text).unwrap();
        let mut doc = Document::open(&path).unwrap();
        let mut view = projectdocs_text::TextView::new();
        view.set_wrap(Some(columns));
        view.load_first_screen(&mut doc, 40, columns).unwrap();
        (path, doc, view.rows().to_vec())
    }

    #[test]
    fn a_wrapped_line_gets_the_same_colours_on_every_segment() {
        let text = "fn main() { let x = 1; }\n";
        let (path, mut doc, rows) = wrapped_screen(text, 10);
        assert!(rows.len() >= 3, "这一行必须真的折了几段（实际 {}）", rows.len());
        let mut engine = Engine::new(Lang::Rust, Tier::Full);
        let out = highlight_rows(&mut doc, &mut engine, &rows, 0);
        assert_eq!(out.spans.len(), rows.len(), "每个视觉行一份区间");
        // 第一段以 `fn` 开头：关键字在码元 0..2。
        assert_eq!(out.spans[0].style_at(0), projectdocs_highlight::Style::Keyword);
        // 找到含 `let` 的那一段（字节 12..15）。分组扫描之后它必须仍有颜色。
        let row = rows
            .iter()
            .position(|r| r.seg.start <= 12 && 12 < r.seg.end)
            .expect("`let` 落在某一视觉行里");
        let rel = 12 - rows[row].seg.start;
        assert_eq!(
            out.spans[row].style_at(rel as u16),
            projectdocs_highlight::Style::Keyword,
            "`let` 在其所在段的第 {rel} 个码元上必须还是关键字"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_segment_after_a_restarted_tab_gets_its_colours_rebased() {
        // `abcde\t// comment`：整行排版里 Tab 补 3 格，续行（段首）补 4 格。
        // 颜色区间若按码元数直接拼接，`//` 会错开 1 格；按字节切才对。
        let text = "abcde\t// comment\n";
        let (path, mut doc, rows) = wrapped_screen(text, 5);
        assert_eq!(rows.len(), 4, "abcde / Tab+/ / / com / ment → 四段");
        assert_eq!(rows[1].seg.start, 5, "第二段从 Tab 开始");
        let mut engine = Engine::new(Lang::Rust, Tier::Full);
        let out = highlight_rows(&mut doc, &mut engine, &rows, 0);
        assert_eq!(out.spans.len(), 4);
        // 第二段：4 个 Tab 空格码元 + 第一个 `/`。注释从码元 4 开始。
        assert_eq!(
            out.spans[1].style_at(0),
            projectdocs_highlight::Style::Default,
            "Tab 展开的空格不是注释"
        );
        assert_eq!(
            out.spans[1].style_at(4),
            projectdocs_highlight::Style::Comment,
            "`//` 在续行第 4 个码元（这里错 1 格就会被抓到）"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn colours_survive_a_nonzero_block_start() {
        // 从第 100 行的字节偏移开始读：切出来的行仍然是正确的那一行。
        let mut text = String::new();
        for i in 0..200 {
            text.push_str(&format!("let v{i} = {i};\n"));
        }
        let (path, mut doc, _) = screen(&text, 1);
        let mut rows = Vec::new();
        let mut line = RenderedLine::default();
        layout_line(b"let target = 1;", 0, 400, &mut line);
        rows.push(RenderedRow {
            line_no: 100,
            line,
            seg: projectdocs_text::WrapSegment {
                start: 0,
                end: b"let target = 1;".len() as u32,
            },
            ..RenderedRow::default()
        });
        // 第 100 行的字节偏移 = 前 100 个 `\n` 之后。
        let off = text
            .match_indices('\n')
            .nth(99)
            .map(|(i, _)| i as u64 + 1)
            .unwrap_or(0);
        let mut engine = Engine::new(Lang::Rust, Tier::Full);
        let out = highlight_rows(&mut doc, &mut engine, &rows, off);
        assert_eq!(out.spans.len(), 1);
        assert_eq!(
            out.spans[0].as_slice()[0].style,
            projectdocs_highlight::Style::Keyword,
            "`let` 必须被认成关键字（说明窗口切到了正确的那一行）"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn sparse_rows_keep_hidden_fence_state_and_real_line_bytes() {
        let text = "# A\n```rust\nlet hidden = true;\n```\n# B\n";
        let (path, mut doc, all) = screen(text, 5);
        let rows = vec![all[0].clone(), all[4].clone()];
        let mut engine = Engine::new(Lang::Markdown, Tier::Full);
        let out = highlight_rows(&mut doc, &mut engine, &rows, 0);
        assert_eq!(out.spans.len(), 2);
        assert_eq!(out.spans[0].style_at(0), projectdocs_highlight::Style::Markup);
        assert_eq!(
            out.spans[1].style_at(0),
            projectdocs_highlight::Style::Markup,
            "隐藏围栏必须推进状态，且第二个标题必须读真实第 4 行"
        );
        let _ = std::fs::remove_file(path);
    }
}
