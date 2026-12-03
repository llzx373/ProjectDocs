//! **ROADMAP 切片 F4（§4.6）**：文件摘要 —— 行数 / 字符数 / 词数 / 字节数的**有界**统计。
//!
//! # 这个模块为什么存在
//!
//! 「这个文件多大、有多少字」看起来是 `wc` 一行的事，放进编辑器里却有三个坑：
//!
//! | 坑 | 表现 | 本模块的答案 |
//! |---|---|---|
//! | 读全文 | 在 1 GiB 文件上按一次「文件摘要」= 一次全文扫描，窗口卡死几秒 | **只读前 1 MiB**，撞界标「已截断」 |
//! | 第二套口径 | 摘要说 12,345 行、状态栏说 12,344 行 | 行数**只**来自 [`Source::line_count`]（与状态栏同一个索引口径），不从前缀字节里数换行 |
//! | 假装完整 | 截断后仍报「共 98,765 字」 | 截断时状态栏原话带「只统计前 1 MiB」，数字一个都不外推 |
//!
//! # 一张表（口径即契约）
//!
//! | 项 | 口径 |
//! |---|---|
//! | 行数 | [`Source::line_count`]：生产路径是 `Document::total_lines`（「行尾数 + 末尾无行尾时 +1」），与行索引 / 状态栏「共 N 行」同一个数 |
//! | 字节数 | `Document::len()`，**含** BOM；另外报「不含 BOM = 总字节 − BOM 长度」 |
//! | 字符数 | 扫描范围内解码后的 Unicode 标量值个数，**不含 CR / LF**（换行不是「字」，CRLF 不该让字符数虚高） |
//! | 词数 | 按 Unicode 空白 / 换行切分；CJK 表意文字与假名 / 谚文**每字一个词**；CJK 标点当分隔符（不计词） |
//! | 上界 | 前缀 **1 MiB**（[`SCAN_LIMIT`]）；超出的部分不读、不猜，`truncated = true` |
//! | 编码 | 用 `projectdocs_text::LineDecoder` 按**打开时识别出的编码**解码（UTF-16 / GB18030 也数得对） |
//! | 只读 / 脏 | 由调用方给（`Buffer` / `Document` 的状态），本模块不读窗口 |
//!
//! # 为什么词数要「CJK 按字符计」
//!
//! 中文没有空格，`if s.split_whitespace()` 会把一整段中文算成 1 个词 —— 那个数字对
//! 用户毫无意义。所以本模块把「CJK 表意文字 / 假名 / 谚文」逐字计词，而拉丁字母
//! 仍按空白切分：`你好 world` = 2 + 1 = 3 个词。这条规则写在 [`count_text`] 里，
//! 并有 `cjk_counts_per_character_and_latin_by_whitespace` 钉住。
//!
//! # 零 Win32
//!
//! 本模块不 `use windows::*`、不碰 `Document`：输入是一个 [`Source`]（字节 + 行数），
//! 输出是几个数字与一句话。于是「只读 1 MiB」「截断可见」「行数来自索引」都能在
//! `cargo test` 里用假数据源钉死。
//!
//! # 红法（怎么才会红）
//!
//! | 断言 | 把哪里改坏会红 |
//! |---|---|
//! | `the_scan_stops_at_one_mebibyte_and_says_so` | 去掉 `SCAN_LIMIT`，改为读 `byte_len` |
//! | `the_line_count_comes_from_the_index_not_the_prefix` | 从前缀字节里数 `\n` 当行数 |
//! | `cjk_counts_per_character_and_latin_by_whitespace` | 退回 `split_whitespace` |
//! | `crlf_does_not_inflate_the_character_count` | 把 CR 当普通字符计数 |
//! | `the_bom_is_reported_both_ways` | 只报总字节、不报「不含 BOM」 |
//! | `utf16_is_decoded_with_the_document_encoding` | 一律按 UTF-8 解码 |

use projectdocs_text::Encoding;

/// 统计只读的**前缀**字节数（1 MiB）。
///
/// 选 1 MiB 的依据：它与「首屏 / 快速打开 / 主题导入」的既有上界同一量级，
/// 一次读取是毫秒级；再大就会让「按一下菜单」变成可感知的等待。
pub const SCAN_LIMIT: u64 = 1024 * 1024;

/// 摘要要的**数据源**。
///
/// 生产路径的实现在 `app::SummarySource`（`Document` + 行索引 + `Buffer` 标志位）；
/// 测试里是一个只记「你向我要了多长」的假数据源。分成 trait 而不是让本模块
/// 直接吃 `Document`，是为了让「只读 1 MiB」在没有文件系统的情况下也能断言。
pub trait Source {
    /// 文件总字节数（含 BOM）。
    fn byte_len(&self) -> u64;
    /// 文档总行数与「这个数是否精确」（与 `Document::total_lines` 同一个二元组）。
    fn line_count(&mut self) -> (u64, bool);
    /// 读**至多** `max` 字节的文件前缀；返回实际读到的字节。
    fn read_prefix(&mut self, max: u32) -> Vec<u8>;
}

/// 一次统计的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Summary {
    /// 文档总行数（来自 [`Source::line_count`]）。
    pub lines: u64,
    /// 行数是否精确（`false` = 索引还没建完 / 有片段读不出来，状态栏带 `≈`）。
    pub lines_exact: bool,
    /// 扫描范围内的字符数（不含 CR / LF）。
    pub chars: u64,
    /// 扫描范围内的词数（CJK 按字计）。
    pub words: u64,
    /// 文件总字节数（含 BOM）。
    pub bytes: u64,
    /// BOM 字节数（0 / 2 / 3）。
    pub bom_bytes: u32,
    /// 实际扫描了多少字节（`≤ SCAN_LIMIT`）。
    pub scanned: u64,
    /// 是否因为撞上 [`SCAN_LIMIT`] 而截断。
    pub truncated: bool,
    /// 文档是只读的。
    pub readonly: bool,
    /// 文档有未保存改动。
    pub dirty: bool,
}

impl Summary {
    /// 不含 BOM 的字节数。
    pub fn text_bytes(&self) -> u64 {
        self.bytes.saturating_sub(u64::from(self.bom_bytes))
    }

    /// 状态栏那一句话。
    ///
    /// 顺序刻意固定（截图比对 / 日志 grep 都依赖它）：行 → 字符 → 词 → 字节 →
    /// 状态标记 → 截断说明。放不下时由状态栏自己的降级链截断，本函数不预截。
    pub fn status_text(&self) -> String {
        use crate::index_worker::grouped;
        let mut out = String::from("摘要：");
        if self.lines_exact {
            out.push_str(&format!("{} 行", grouped(self.lines)));
        } else {
            out.push_str(&format!("≈ {} 行", grouped(self.lines)));
        }
        out.push_str(&format!(
            " · {} 字符 · {} 词 · ",
            grouped(self.chars),
            grouped(self.words)
        ));
        if self.bom_bytes == 0 {
            out.push_str(&format!("{} 字节（无 BOM）", grouped(self.bytes)));
        } else {
            out.push_str(&format!(
                "{} 字节（含 BOM；不含 BOM {}）",
                grouped(self.bytes),
                grouped(self.text_bytes())
            ));
        }
        if self.readonly {
            out.push_str(" · 只读");
        }
        out.push_str(if self.dirty {
            " · 未保存改动"
        } else {
            " · 干净"
        });
        if self.truncated {
            out.push_str(&format!(
                " · 已截断（只统计前 {}）",
                human_bytes(SCAN_LIMIT)
            ));
        }
        out
    }
}

/// 人类可读的字节数（只用于状态栏那句话；固定 MiB / KiB 两种写法）。
fn human_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 && bytes % (1024 * 1024) == 0 {
        format!("{} MiB", bytes / (1024 * 1024))
    } else if bytes >= 1024 && bytes % 1024 == 0 {
        format!("{} KiB", bytes / 1024)
    } else {
        format!("{bytes} 字节")
    }
}

/// 统计一个数据源。
///
/// 只读 `min(SCAN_LIMIT, byte_len)` 字节 —— **不**读全文，也**不**因为截断而外推
/// 字符 / 词数。行数单独来自 [`Source::line_count`]，与扫描范围无关。
pub fn collect(
    source: &mut dyn Source,
    encoding: Encoding,
    bom_bytes: u32,
    readonly: bool,
    dirty: bool,
) -> Summary {
    let total = source.byte_len();
    let want = total.min(SCAN_LIMIT) as u32;
    let bytes = source.read_prefix(want);
    let scanned = bytes.len() as u64;
    let truncated = total > scanned;
    // BOM 属于文件字节，但不属于「正文」：解码前剪掉，字符数才不会把 U+FEFF
    // 算成一个字。BOM 只可能在文件头，所以从**前缀**里剪就够。
    let skip = (bom_bytes as usize).min(bytes.len());
    let body = &bytes[skip..];
    let text = decode(body, encoding, truncated);
    let (chars, words) = count_text(&text);
    let (lines, lines_exact) = source.line_count();
    Summary {
        lines,
        lines_exact,
        chars,
        words,
        bytes: total,
        bom_bytes,
        scanned,
        truncated,
        readonly,
        dirty,
    }
}

/// 按文档编码解码前缀。
///
/// 截断发生在**字节**边界上：UTF-8 可能在多字节字符中间被切开，UTF-16 可能只剩
/// 半个码元。这里把尾巴修剪到合法边界再解码，否则末尾会多出一个 U+FFFD
/// （字符数 +1）—— 那是「统计工具把文件读坏了」的假象。
fn decode(bytes: &[u8], encoding: Encoding, truncated: bool) -> String {
    let bytes = if truncated {
        match encoding {
            Encoding::Utf8 | Encoding::Utf8Bom => trim_utf8_tail(bytes),
            Encoding::Utf16Le | Encoding::Utf16Be => &bytes[..bytes.len() - bytes.len() % 2],
            _ => bytes,
        }
    } else {
        bytes
    };
    projectdocs_text::LineDecoder::new(encoding).decode_all(bytes)
}

/// 把一段可能是「合法 UTF-8 前缀 + 半个字符」的字节修剪到合法字符边界。
fn trim_utf8_tail(bytes: &[u8]) -> &[u8] {
    let mut end = bytes.len();
    // 最多回退 3 个字节（UTF-8 单字符最长 4 字节，缺 1–3 个续字节）。
    let floor = end.saturating_sub(3);
    while end > floor && (bytes[end - 1] & 0xC0) == 0x80 {
        end -= 1;
    }
    // `end` 现在指向最后一个非续字节之后；检查从它开始的序列是否完整。
    if end > 0 {
        let lead = bytes[end - 1];
        let need = if lead >= 0xF0 {
            4
        } else if lead >= 0xE0 {
            3
        } else if lead >= 0xC0 {
            2
        } else {
            1
        };
        if end + need - 1 > bytes.len() {
            return &bytes[..end - 1];
        }
    }
    &bytes[..end]
}

/// 字符数 + 词数。
///
/// - 字符：Unicode 标量值，`\r` / `\n` 不计；
/// - 词：Unicode 空白 / 换行切分；CJK 表意文字、假名、谚文每字一个词；
///   CJK 标点（`、。〈〉「」` 等）与全角标点当分隔符。
pub fn count_text(text: &str) -> (u64, u64) {
    let mut chars = 0u64;
    let mut words = 0u64;
    let mut in_word = false;
    for c in text.chars() {
        if c == '\r' || c == '\n' {
            in_word = false;
            continue;
        }
        chars += 1;
        if is_cjk_word_char(c) {
            // CJK 每字一个词；它同时结束前面那个拉丁词。
            in_word = false;
            words += 1;
        } else if c.is_whitespace() || is_cjk_punctuation(c) {
            in_word = false;
        } else if !in_word {
            in_word = true;
            words += 1;
        }
    }
    (chars, words)
}

/// 是否「一个字就是一个词」的表意文字（汉字 / 假名 / 谚文）。
fn is_cjk_word_char(c: char) -> bool {
    let cp = c as u32;
    matches!(cp,
        0x3040..=0x30FF      // 平假名 / 片假名
        | 0x3400..=0x4DBF    // CJK 扩展 A
        | 0x4E00..=0x9FFF    // CJK 基本区
        | 0xAC00..=0xD7AF    // 谚文音节
        | 0xF900..=0xFAFF    // CJK 兼容表意文字
        | 0x20000..=0x2FFFD  // CJK 扩展 B–F
        | 0x30000..=0x3FFFD  // CJK 扩展 G–H
    )
}

/// CJK 标点 / 全角标点：当分隔符，不计词也不并进拉丁词。
///
/// **只列标点区段**：`U+FF10–FF19`（全角数字）与 `U+FF21–FF3A` /
/// `U+FF41–FF5A`（全角拉丁字母）是**字母数字**，属于词，不能当分隔符。
fn is_cjk_punctuation(c: char) -> bool {
    let cp = c as u32;
    matches!(
        cp,
        0x3000..=0x303F   // CJK 符号与标点（、。〈〉「」…）
        | 0xFF01..=0xFF0F // ！＂＃＄％＆＇（）＊＋，－．／
        | 0xFF1A..=0xFF20 // ：；＜＝＞？＠
        | 0xFF3B..=0xFF40 // ［＼］＾＿｀
        | 0xFF5B..=0xFF65 // ｛｜｝～｡｢｣､･
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 假数据源：记下每一次 `read_prefix` 要了多长，返回给定字节。
    struct Fake {
        bytes: Vec<u8>,
        total: u64,
        lines: u64,
        exact: bool,
        requests: Vec<u32>,
    }

    impl Fake {
        fn new(bytes: &[u8], total: u64, lines: u64) -> Self {
            Self {
                bytes: bytes.to_vec(),
                total,
                lines,
                exact: true,
                requests: Vec::new(),
            }
        }
    }

    impl Source for Fake {
        fn byte_len(&self) -> u64 {
            self.total
        }

        fn line_count(&mut self) -> (u64, bool) {
            (self.lines, self.exact)
        }

        fn read_prefix(&mut self, max: u32) -> Vec<u8> {
            self.requests.push(max);
            let n = (max as usize).min(self.bytes.len());
            self.bytes[..n].to_vec()
        }
    }

    /// 只读前 1 MiB：10 MiB 的文件只向数据源要 1 MiB，并标「已截断」。
    #[test]
    fn the_scan_stops_at_one_mebibyte_and_says_so() {
        let mut fake = Fake::new(b"hello world\n", 10 * 1024 * 1024, 500_000);
        let summary = collect(&mut fake, Encoding::Utf8, 0, false, false);
        assert_eq!(fake.requests, vec![SCAN_LIMIT as u32], "只该读一次 1 MiB");
        assert_eq!(summary.scanned, 12, "假数据源只有 12 字节可给");
        assert!(summary.truncated);
        assert_eq!(summary.bytes, 10 * 1024 * 1024);
        let text = summary.status_text();
        assert!(text.contains("已截断"), "{text}");
        assert!(text.contains("只统计前 1 MiB"), "{text}");
    }

    /// 行数来自索引口径，**不是**前缀里的 `\n` 数。
    #[test]
    fn the_line_count_comes_from_the_index_not_the_prefix() {
        let mut fake = Fake::new(b"a\nb\nc\n", 6, 3);
        let summary = collect(&mut fake, Encoding::Utf8, 0, false, false);
        assert_eq!(summary.lines, 3);
        assert!(summary.lines_exact);
        fake.exact = false;
        let summary = collect(&mut fake, Encoding::Utf8, 0, false, false);
        assert!(!summary.lines_exact);
        assert!(summary.status_text().contains("≈ 3 行"));
    }

    /// 词数：拉丁按空白切、CJK 逐字计。
    #[test]
    fn cjk_counts_per_character_and_latin_by_whitespace() {
        assert_eq!(count_text("hello world"), (11, 2));
        assert_eq!(count_text("你好"), (2, 2));
        assert_eq!(count_text("你好 world"), (8, 3));
        assert_eq!(count_text("中文abc"), (5, 3), "CJK 两字 + 一个拉丁词");
        assert_eq!(count_text("你好，世界。"), (6, 4), "CJK 标点只分隔，不计词");
        assert_eq!(
            count_text("ＡＢＣ１２３"),
            (6, 1),
            "全角字母 / 数字是词的一部分，不是标点"
        );
        assert_eq!(count_text("  \t\n "), (4, 0), "只有空白时没有词（换行不计字符）");
    }

    /// CRLF 的 CR 不计字符，也不产生空词。
    #[test]
    fn crlf_does_not_inflate_the_character_count() {
        assert_eq!(count_text("a\r\nb"), (2, 2));
        assert_eq!(count_text("a\nb"), (2, 2));
        assert_eq!(count_text("a\rb"), (2, 2));
    }

    /// BOM 两个数都报：总字节含它、`text_bytes` 不含它，且它不被算成一个字符。
    #[test]
    fn the_bom_is_reported_both_ways() {
        let mut fake = Fake::new(b"\xEF\xBB\xBFabc", 6, 1);
        let summary = collect(&mut fake, Encoding::Utf8Bom, 3, true, false);
        assert_eq!(summary.bytes, 6);
        assert_eq!(summary.text_bytes(), 3);
        assert_eq!(summary.chars, 3);
        let text = summary.status_text();
        assert!(text.contains("6 字节"), "{text}");
        assert!(text.contains("不含 BOM 3"), "{text}");
        assert!(text.contains("只读"), "{text}");
        assert!(text.contains("干净"), "{text}");
    }

    /// 无 BOM 时说「无 BOM」，而不是「不含 BOM 0」。
    #[test]
    fn no_bom_says_so_plainly() {
        let mut fake = Fake::new(b"abc", 3, 1);
        let summary = collect(&mut fake, Encoding::Utf8, 0, false, true);
        assert_eq!(summary.text_bytes(), 3);
        let text = summary.status_text();
        assert!(text.contains("3 字节（无 BOM）"), "{text}");
        assert!(text.contains("未保存改动"), "{text}");
    }

    /// UTF-16 用文档的编码解码：字符数不会变成「字节数 / 2 个乱码」。
    #[test]
    fn utf16_is_decoded_with_the_document_encoding() {
        // "你好" 的 UTF-16 LE 字节（不含 BOM）。
        let bytes = [0x60, 0x4F, 0x7D, 0x59];
        let mut fake = Fake::new(&bytes, 4, 1);
        let summary = collect(&mut fake, Encoding::Utf16Le, 0, false, false);
        assert_eq!(summary.chars, 2);
        assert_eq!(summary.words, 2);
    }

    /// 截断落在字符中间时，末尾不产生多余的替换字符。
    #[test]
    fn a_cut_in_the_middle_of_a_character_is_not_counted() {
        // "ab你" = 61 62 E4 BD A0；只要前 4 字节 → 应当解成 "ab"（2 字符）。
        let bytes = [0x61, 0x62, 0xE4, 0xBD];
        let mut fake = Fake::new(&bytes, 5, 1);
        let summary = collect(&mut fake, Encoding::Utf8, 0, false, false);
        assert_eq!(summary.chars, 2, "被切开的字符不计、也不补 U+FFFD");
        assert!(summary.truncated);
    }

    /// 摘要文本固定顺序：行 → 字符 → 词 → 字节（截图与日志都依赖）。
    #[test]
    fn the_status_text_keeps_the_documented_order() {
        let mut fake = Fake::new(b"one two\n", 8, 1);
        let summary = collect(&mut fake, Encoding::Utf8, 0, false, false);
        let text = summary.status_text();
        let line = text.find("1 行").expect("行数");
        let chars = text.find("7 字符").expect("字符数");
        let words = text.find("2 词").expect("词数");
        let bytes = text.find("8 字节").expect("字节数");
        assert!(line < chars && chars < words && words < bytes, "{text}");
        assert!(text.starts_with("摘要："), "{text}");
    }
}
