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

/// 一行在视图里的形态。
#[derive(Debug, Clone, Default)]
pub struct RenderedRow {
    /// 行号（0 基，文档坐标）。
    pub line_no: u64,
    /// 排版结果（UTF-16 + 列数 + 是否截断）。
    pub line: RenderedLine,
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
}

impl TextView {
    /// 空视图（打开失败或还没加载时用）。
    pub fn new() -> Self {
        Self::default()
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

    /// 是否什么都没排（空文件 / 打开失败）。
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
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
        let want = rows.saturating_add(SCROLL_MARGIN);
        let max_cols = max_columns.clamp(1, DEFAULT_MAX_COLUMNS);

        self.rows.clear();
        self.top_line = base_line;
        self.scanned_lines = 0;

        // 预算：只在需要的前 `want` 行上做排版。`for_each_line` 会把整段都切一遍
        // （R4 的索引需要那个），但**布局**只做前 `want` 行 —— 省下的是排版与 UTF-16 转换。
        let mut row_buf = RenderedLine::default();
        for_each_line(bytes, base, |off, len, _eol| {
            self.scanned_lines += 1;
            if self.rows.len() >= want {
                return;
            }
            // 只把这一行的字节再取出来排版。`off` 是文档坐标，转回切片下标。
            let rel = (off - base) as usize;
            let slice = &bytes[rel..rel + len as usize];
            layout_line(slice, 0, max_cols, &mut row_buf);
            self.rows.push(RenderedRow {
                line_no: base_line + self.rows.len() as u64,
                line: row_buf.clone(),
            });
        });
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
        let dir = std::env::temp_dir().join("projectdocs-r3-textview");
        std::fs::create_dir_all(&dir).unwrap();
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
}
