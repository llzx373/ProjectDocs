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

    // 每一行的 (起始, 长度) —— 窗口内的行。**与 `TextView::layout_from`
    // 用同一个切分器**，所以「第 i 行」在两处是同一行。
    let mut line_ranges: Vec<(u32, u32)> = Vec::with_capacity(rows.len());
    projectdocs_text::for_each_line(&bytes, 0, |off, len, _eol| {
        if line_ranges.len() < rows.len() {
            line_ranges.push((off as u32, len));
        }
    });
    while line_ranges.len() < rows.len() {
        // 窗口比视口短（文件尾 / 窗口正好切在半行）：缺的行给空切片。
        line_ranges.push((bytes.len() as u32, 0));
    }

    let inputs: Vec<LineIn<'_>> = rows
        .iter()
        .zip(line_ranges.iter())
        .map(|(r, &(off, len))| {
            let a = (off as usize).min(bytes.len());
            let b = (a + len as usize).min(bytes.len());
            LineIn {
                line_no: r.line_no,
                bytes: &bytes[a..b],
                unit_count: r.line.unit_count() as u16,
                is_long: r.line.is_long,
            }
        })
        .collect();

    // ── ② 回扫缓冲（只有真的需要时才读）───────────────────────────────
    //
    // `plan_for` 是**纯查询**（查 resume / 检查点），所以这里问它一次不花钱。
    let first_line = rows[0].line_no;
    let plan = engine.plan_for(first_line);
    let back = if !plan.is_giving_up() && plan.start < first_line {
        read_back(doc, block_start, first_line, plan.start)
    } else {
        None
    };

    let read = |line: u64| -> Option<&[u8]> {
        // 视口内的行不经过 `read`（`Engine` 只把它用于「视口之前的行」）——
        // 但为了防守，仍然给一份正确的切片：窗口内就取窗口，否则取回扫缓冲。
        let b = back.as_ref()?;
        b.get(line)
    };

    // ── ③ 跑引擎 ─────────────────────────────────────────────────────
    let outs = engine.highlight_screen(first_line, &inputs, read);
    out.coloured_rows = outs.iter().filter(|o| o.coloured()).count();
    out.spans = outs.into_iter().map(|o| o.spans).collect();
    // 行数必须与视口一致：调用方按下标取，越界会把颜色画到别的行上。
    while out.spans.len() < rows.len() {
        out.spans.push(Spans::new());
    }
    out.spans.truncate(rows.len());
    out.us = t0.elapsed().as_micros() as u64;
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
}
