//! ProjectDocs 文本层。
//!
//! R0 阶段只落两件「后面每个阶段都要用、且必须先定死语义」的东西：
//!
//! 1. [`newline_len`]：一个字节位置上的行尾宽度（0/1/2）。文本可以是 LF、CRLF、CR 三种，
//!    这在字节级判定上是 2 个字节 vs 1 个字节的差别，写错就会让偏移与行号错位。
//! 2. [`TextStats`]：对一段字节统计 `\r` / `\n` / `\r\n` 出现次数，用来自检
//!    「行数 = LF + CR + CRLF - CRLF」这类恒等式，也是 R1 行索引的先行验证。
//!
//! R3 在本 crate 上长出四件事：
//!
//! 3. [`lines`]：**行切分器**（`for_each_line` / `LineBlockScanner`）。热点循环换成
//!    `memchr::memchr2_iter`（SIMD），纯 Rust 版本保留为测试里的参考实现并逐字节对拍。
//! 4. [`width`]：`char_width`（East Asian Width 近似表）+ Tab 制表位 + **流式 UTF-8 解码**
//!    （非法字节 → U+FFFD，不 panic、不为整行分配）。
//! 5. [`layout`]：把「一行的字节 → UTF-16 单元序列」这一步固定下来（Tab 展开、CJK 2 列、
//!    按视口列数截断）。
//! 6. [`view`]：首屏文本视图 —— 从 `Document` **只读可见区那点字节**，排成可以直接交给 GDI
//!    的行。它放在 `text` 而不是 `shell`，是为了让基准（`benches/open`）能测「首屏布局」的
//!    纯 CPU 成本而不必开窗口。
//!
//! R0 的「零第三方依赖」纪律在 R3 被**有理由地**打破一次：`memchr` 是本 crate 唯一的依赖，
//! 且只出现在 `lines` 的热点循环里（SPEC §7.3 的扫描吞吐目标决定了必须 SIMD）。
//!
//! # R6 补上的「这个文件是什么」（SPEC FR-1.2 ~ FR-1.8）
//!
//! 四个模块，全部只读**文件开头那一小段字节**，因此打开成本与文件大小无关：
//!
//! | 模块 | 回答什么 | 看多少字节 |
//! |---|---|---|
//! | [`encoding`] | 这是什么编码？怎么按块解码？ | 前 64 KiB（BOM 只 3 字节） |
//! | [`eol`] | 换行符是 LF / CRLF / CR / 混合？ | 前 1 MiB |
//! | [`lang`] | 这是什么语言（给 R7 的高亮用）？ | 路径 + 前 8 KiB |
//! | [`conformance`] | 上面三条 + 二进制 / 只读 / 超大文件，一次给全 | 三者之最 |
//!
//! `conformance` 之所以是一个**独立类型**而不是三个字段散着传：状态栏要按固定顺序
//! 显示六段信息（编码 / 换行 / 语言 / 二进制 / 只读 / 落盘），而 R5 的教训是
//! 「两个信息挤进一个槽位，其中一个会把另一个顶掉」。把它们装进一个结构、由
//! [`conformance::FileConformance::status_flags`] 统一产出标记列表，每一段就是**独立
//! 的一项**，测试逐段断言。

#![forbid(unsafe_code)]

use projectdocs_core::ByteOffset;

pub mod conformance;
pub mod encoding;
pub mod eol;
pub mod lang;
pub mod layout;
pub mod lines;
pub mod longline;
pub mod tier;
pub mod transcode;
pub mod view;
pub mod width;
pub mod wrap;

pub use conformance::{load as load_conformance, FileConformance, OverSizeMode};

pub use encoding::{
    detect as detect_encoding, Detected as DetectedEncoding, Encoding, LineDecoder,
};
pub use eol::{detect as detect_eol, Detected as DetectedEol, Eol};
pub use lang::{detect as detect_lang, Detected as DetectedLang, Lang, Source as LangSource};
pub use layout::{layout_line, LayoutStats, RenderedLine, DEFAULT_MAX_COLUMNS};
pub use lines::{count_lines, for_each_line, nth_line, LineBlockScanner, LineFn, ScanState};
pub use longline::{probe_line_start, LONG_LINE_CHARS, PROBE_BYTES as LONG_LINE_PROBE_BYTES};
pub use tier::{Tier, FULL_MAX_BYTES, FULL_MAX_LINES, STRUCTURAL_MIN_LINES, VIEWPORT_MAX_BYTES};
pub use transcode::{can_encode, convert_all, ConvertError, Converter, Target as TranscodeTarget};
pub use view::{
    visible_rows, RenderedRow, TextView, FIRST_SCREEN_READ_BYTES, SCROLL_MARGIN, SCROLL_READ_BYTES,
};
pub use width::{char_width, decode_lossy, next_char, tab_advance, Decoded, Utf8Stream, TAB_WIDTH};
pub use wrap::{segments as wrap_segments, Segment as WrapSegment};

/// 判定 `b` 作为行尾首字节时**至少**占多少字节。
///
/// - `\n` → 1（LF）
/// - `\r` → 1（CR；若后面紧跟 `\n` 则应改用 [`newline_len_with_following`] 得到 2）
/// - 其他 → 0
///
/// 单独调用它无法区分 CR 与 CRLF，因为判定 CRLF 需要看后继字节；
/// 行迭代器请用 [`newline_len_with_following`]。
///
/// 结果是 `u8` 而不是 `usize`：这个值会被加到 `u64` 偏移上，
/// 让它停留在 `u8` 就不会出现 `usize` 泄漏到跨模块接口的情况（SPEC §5.3）。
#[inline]
pub const fn newline_len(b: u8) -> u8 {
    match b {
        b'\n' => 1,
        b'\r' => 1, // 单看这一个字节；CRLF 的宽度由下面的 with_following 决定
        _ => 0,
    }
}

/// 结合后继字节判定行尾宽度（0/1/2）。
///
/// 这是真正会被行迭代器调用的版本：`next` 为 `None` 表示「文件末尾」，
/// 此时 `\r` 只能算 1 字节（不存在 `\r\n` 的后半）。
#[inline]
pub const fn newline_len_with_following(b: u8, next: Option<u8>) -> u8 {
    match b {
        b'\n' => 1,
        b'\r' => match next {
            Some(b'\n') => 2,
            _ => 1,
        },
        _ => 0,
    }
}

/// 一段字节的换行统计。
///
/// 恒等式（单元测试即在验证它）：
/// - `lf + crlf` = `\n` 的个数 = 用 LF/CRLF 规则切分时的行数（无尾行尾时为行数 - 1）
/// - `cr + crlf` = `\r` 的个数
/// - `crlf` ≤ min(`cr`, `lf`)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TextStats {
    /// 总字节数。
    pub bytes: u64,
    /// 单独的 CR（后面不是 LF）的行尾个数。
    pub cr: u32,
    /// 单独的 LF（前面不是 CR）的行尾个数。
    pub lf: u32,
    /// CRLF 行尾个数。
    pub crlf: u32,
}

impl TextStats {
    /// `\n` 的总个数（含 CRLF 里的那个）。
    #[inline]
    pub const fn lf_total(&self) -> u32 {
        self.lf + self.crlf
    }

    /// `\r` 的总个数（含 CRLF 里的那个）。
    #[inline]
    pub const fn cr_total(&self) -> u32 {
        self.cr + self.crlf
    }

    /// 行尾总数。
    #[inline]
    pub const fn eol_total(&self) -> u32 {
        self.cr + self.lf + self.crlf
    }
}

/// 统计一段字节的行尾分布。
///
/// 单趟扫描、无分配；绝大多数字节落在 `_ => {}` 分支上，分支预测友好。
///
/// 这里刻意用显式索引的 `while` 而不是迭代器，是为了让 R1 换成
/// `memchr::memchr_iter` 时能逐行对照（届时 `\r\n` 的跨越判定逻辑保持不变）：
/// 换成 memchr 后只在命中位置做 `\r`/`\n` 的判别，其余字节根本不会被访问。
pub fn stats(bytes: &[u8]) -> TextStats {
    let mut cr = 0u32;
    let mut lf = 0u32;
    let mut crlf = 0u32;
    let mut i = 0usize;
    let n = bytes.len();

    while i < n {
        match bytes[i] {
            b'\r' => {
                if i + 1 < n && bytes[i + 1] == b'\n' {
                    crlf += 1;
                    i += 2;
                    continue;
                }
                cr += 1;
            }
            b'\n' => lf += 1,
            _ => {}
        }
        i += 1;
    }

    TextStats {
        bytes: bytes.len() as u64,
        cr,
        lf,
        crlf,
    }
}

/// 统计一段字节的行尾分布，同时返回「按行切分得到多少行」。
///
/// 空输入是 0 行；`"a"` 是 1 行；`"a\n"` 是 1 行（末尾行尾不产生空行）。
#[inline]
pub fn stats_with_line_count(bytes: &[u8]) -> (TextStats, u64) {
    let stats = stats(bytes);
    let lines = if bytes.is_empty() {
        0
    } else {
        stats.eol_total() as u64 + 1
    };
    (stats, lines)
}

/// 把 `usize` 的切片长度安全地转成 `ByteOffset`。
///
/// 存在的理由是给调用方一个**唯一**的转换点：跨模块接口一律 `u64`，
/// 而 `&[u8]::len()` 是 `usize`。转换只发生在这里，不在各处随手 `as u64`。
#[inline]
pub const fn bytes_len(bytes: &[u8]) -> ByteOffset {
    bytes.len() as ByteOffset
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lf_only() {
        let s = b"a\nbb\nccc"; // 2 行尾，3 行
        let (st, lines) = stats_with_line_count(s);
        assert_eq!(
            st,
            TextStats {
                bytes: 8,
                cr: 0,
                lf: 2,
                crlf: 0
            }
        );
        assert_eq!(lines, 3);
        assert_eq!(st.lf_total(), 2);
        assert_eq!(st.cr_total(), 0);
        assert_eq!(st.eol_total(), 2);
    }

    #[test]
    fn crlf_only() {
        let s = b"a\r\nbb\r\nccc"; // 2 个 CRLF，3 行
        let (st, lines) = stats_with_line_count(s);
        assert_eq!(
            st,
            TextStats {
                bytes: 10,
                cr: 0,
                lf: 0,
                crlf: 2
            }
        );
        assert_eq!(lines, 3);
        // CRLF 不会在 cr/lf 里重复计数
        assert_eq!(st.cr_total(), 2);
        assert_eq!(st.lf_total(), 2);
    }

    #[test]
    fn cr_only() {
        let s = b"a\rbb\rccc"; // 老 Mac 风格，2 个 CR，3 行
        let (st, lines) = stats_with_line_count(s);
        assert_eq!(
            st,
            TextStats {
                bytes: 8,
                cr: 2,
                lf: 0,
                crlf: 0
            }
        );
        assert_eq!(lines, 3);
        assert_eq!(st.lf_total(), 0);
    }

    #[test]
    fn mixed() {
        // 混合：LF + CRLF + CR，末尾还有裸 \r
        let s = b"a\nbb\r\ncc\rdd\r";
        let (st, lines) = stats_with_line_count(s);
        assert_eq!(
            st,
            TextStats {
                bytes: 12,
                cr: 2,
                lf: 1,
                crlf: 1
            }
        );
        // 4 条行尾 → 5 行（最后一行是空的，因为末尾有行尾）
        assert_eq!(lines, 5);
        assert_eq!(st.cr_total(), 3);
        assert_eq!(st.lf_total(), 2);
        assert_eq!(st.eol_total(), 4);
        // 交叉校验：数 \r 与 \n 的原始字节数
        assert_eq!(
            st.cr_total() as usize,
            s.iter().filter(|&&b| b == b'\r').count()
        );
        assert_eq!(
            st.lf_total() as usize,
            s.iter().filter(|&&b| b == b'\n').count()
        );
    }

    #[test]
    fn empty_and_single_byte_edges() {
        let (st, lines) = stats_with_line_count(b"");
        assert_eq!(st, TextStats::default());
        assert_eq!(lines, 0);

        let (_, lines) = stats_with_line_count(b"x");
        assert_eq!(lines, 1);

        // 末尾裸 \r 必须算 CR，不能越界读
        let (st, lines) = stats_with_line_count(b"x\r");
        assert_eq!(st.cr, 1);
        assert_eq!(st.crlf, 0);
        assert_eq!(lines, 2);

        // 仅 \n
        let (st, _) = stats_with_line_count(b"\n");
        assert_eq!(st.lf, 1);

        // 仅 \r\n
        let (st, _) = stats_with_line_count(b"\r\n");
        assert_eq!(st.crlf, 1);
        assert_eq!(st.eol_total(), 1);
    }

    #[test]
    fn newline_len_semantics() {
        assert_eq!(newline_len(b'\n'), 1);
        assert_eq!(newline_len(b'\r'), 1);
        assert_eq!(newline_len(b'a'), 0);
        assert_eq!(newline_len(0), 0);

        assert_eq!(newline_len_with_following(b'\r', Some(b'\n')), 2);
        assert_eq!(newline_len_with_following(b'\r', Some(b'a')), 1);
        assert_eq!(newline_len_with_following(b'\r', None), 1);
        assert_eq!(newline_len_with_following(b'\n', Some(b'a')), 1);
        assert_eq!(newline_len_with_following(b'a', Some(b'\n')), 0);
    }

    #[test]
    fn bytes_len_is_u64() {
        let off: ByteOffset = bytes_len(b"abc");
        assert_eq!(off, 3u64);
    }
}
