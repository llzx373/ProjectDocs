//! 文件「是什么」的一次性判定（SPEC FR-1.2 ~ FR-1.8 的汇合点）。
//!
//! # 为什么要有这一层
//!
//! R6 要回答六个问题：编码、换行符、语言、是否二进制、是否只读、是否需要落盘模式。
//! 它们**各自的判据不同、但共用同一份字节**（文件开头那一段）。如果每个问题各自
//! 去调 `Document::read_range`，那就是六次读取、六次跨窗口检查；如果每个问题各自
//! 往状态栏里塞一段文字，那就是 R5 那个 bug 的重演（两个信息挤一个槽位）。
//!
//! 所以本模块做两件事：
//!
//! 1. **一次读、一次判定**：[`load`] 只读一次 `min(文件大小, 1 MiB)`，把字节分给
//!    编码 / 换行 / 语言三个检测器；
//! 2. **每段信息一个独立字段**：[`FileConformance`] 的字段与状态栏的槽位一一对应，
//!    [`FileConformance::status_flags`] 产出的 `Vec<String>` 里**每一项都是一个独立槽位**，
//!    单测逐个断言 —— 谁都不会把谁顶掉。
//!
//! # 二进制检测与编码判定的先后（FR-1.6 最容易写错的一条）
//!
//! [`encoding::detect`] 内部已经保证「先判编码、UTF-16 不触发 NUL 判定」。
//! 本模块**不再自己扫一遍 NUL** —— 那样就会绕过那条规则。它只读 `nul_at`
//! 这个已经判好的结果。
//!
//! # 超大文件（FR-1.7）：只做分类，不落盘
//!
//! > **现状（2026-12-08 口径统一）**：`> 2 GiB` 时 `OverSizeMode::Spill` 只用来
//! > **分类与标记**，没有任何字节被写到临时文件 —— 超大文件照样是 mmap + 有界读取，
//! > 内存不随文件大小增长。
//! >
//! > 因此界面上的标记是 **[`[超大文件]`](FileConformance::status_flags)**，而不是
//! > 需求原文的 `[落盘模式]`：后者是一个不存在的行为，写出来就是撒谎；`--help`
//! > 的「还没有的功能」里也明写着「落盘模式」未实现。等真正落盘落地时，再把标记
//! > 改回 `[落盘模式]`，并把这条说明删掉。
//! >
//! > 为什么不现在就把落盘做掉：落盘模式的接口（谁的写入走磁盘、要不要 fsync、
//! > 崩溃后怎么恢复）必须与撤销栈一起设计，单独实现一次会返工 —— 这件事仍挂在
//! > docs/FEATURES.md 的「未实现」表里。

use projectdocs_core::Document;

use crate::encoding::{self, Encoding};
use crate::eol::{self, Eol};
use crate::lang::{self, Lang, Source as LangSource};

/// 判定用的读取上界：`min(文件大小, 1 MiB)`。
///
/// 为什么是 1 MiB 而不是 64 KiB：换行符识别（FR-1.3）的口径就是前 1 MiB。
/// 一次读 1 MiB 的代价是**一次** `read_range`（内部按 64 KiB 窗口拷一次），
/// 实测几十微秒；而分别读 64 KiB + 1 MiB 要两倍。取两者之最、只读一次。
pub const CONFORMANCE_PROBE_BYTES: u32 = 1024 * 1024;

/// 超大文件阈值（FR-1.7）：2 GiB。
pub const SPILL_THRESHOLD_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// 超大文件的处理模式（FR-1.7）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverSizeMode {
    /// 常规：文件 ≤ 2 GiB，一切在映射里读。
    Normal,
    /// **超大文件**（FR-1.7 原文叫「落盘模式」）：文件 > 2 GiB。只做分类与标记，\n    /// **不落盘** —— 界面因此也只说 `[超大文件]`（见 [`FileConformance::status_flags`]）。
    Spill,
}

impl OverSizeMode {
    /// 按文件大小判定。
    pub const fn for_size(bytes: u64) -> Self {
        if bytes > SPILL_THRESHOLD_BYTES {
            Self::Spill
        } else {
            Self::Normal
        }
    }

    /// 是否落盘模式。
    pub const fn is_spill(self) -> bool {
        matches!(self, Self::Spill)
    }
}

/// 一个文件的全部「它是什么」的判定结果。
///
/// **每个字段对应状态栏的一个槽位**（见 [`Self::status_flags`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileConformance {
    /// 编码（FR-1.2）。
    pub encoding: Encoding,
    /// 编码判定的置信度 0–100。
    pub encoding_confidence: u8,
    /// BOM 字节数（渲染层要跳过）。
    pub bom_len: u32,
    /// 换行符（FR-1.3）。
    pub eol: Eol,
    /// 语言（FR-1.4）。
    pub lang: Lang,
    /// 语言是怎么认出来的。
    pub lang_source: LangSource,
    /// 疑似二进制：`Some(偏移)` 表示在这个偏移看到 `\0`（FR-1.6）。
    pub nul_at: Option<usize>,
    /// 超大文件处理模式（FR-1.7）。
    pub over_size: OverSizeMode,
    /// 是否是 `--readonly` 打开的（FR-1.5）。
    pub read_only: bool,
    /// 判定实际看了多少字节（≤ [`CONFORMANCE_PROBE_BYTES`]）。
    ///
    /// 它是「打开不读全文」的直接证据：1 GiB 文件与 8 MiB 文件报出的这个数相同。
    pub probe_bytes: u32,
    /// 判定本身的耗时（µs，调用方外部计时；`load` 里不用 `Instant` —— 见那个函数的注释）。
    pub detect_us: u64,
}

impl FileConformance {
    /// 一个空文件 / 打开失败时的占位（状态栏不该显示任何标记）。
    pub fn empty() -> Self {
        Self {
            encoding: Encoding::Utf8,
            encoding_confidence: 0,
            bom_len: 0,
            eol: Eol::Lf,
            lang: Lang::PlainText,
            lang_source: LangSource::None,
            nul_at: None,
            over_size: OverSizeMode::Normal,
            read_only: false,
            probe_bytes: 0,
            detect_us: 0,
        }
    }

    /// 是否疑似二进制（FR-1.6）。
    pub fn is_binary(&self) -> bool {
        self.nul_at.is_some()
    }

    /// **状态栏的标记段**：每一项都是独立的一段，互不覆盖。
    ///
    /// 顺序与需求给的格式一致：`[只读] [二进制] [超大文件]`——状态标记在前，
    /// 因为它们比编码更能改变用户对这个文件的态度。
    ///
    /// # 为什么第三段是 `[超大文件]` 而不是需求原文的 `[落盘模式]`
    ///
    /// FR-1.7 的原文是「> 2 GiB 进入落盘模式」。**我们没有落盘**：超大文件照样是
    /// mmap + 有界读取，没有任何字节被写到临时文件。界面若写 `[落盘模式]`，就是
    /// 声称一个不存在的模式 —— 而 `--help` 的「还没有的功能」清单里同时列着
    /// 「落盘模式」（见 `shell::cli::UNIMPLEMENTED_FEATURES`），一个程序里两句话
    /// 自相矛盾。所以这里只陈述**能确定的事实**：这个文件很大。
    ///
    /// 判据由 `spill_flag_states_the_size_and_never_claims_a_spill` 钉住。
    ///
    /// 「文件已变更」不在这个列表里：它的来源是**外部状态**（mtime），
    /// 不是文件内容，由 shell 在轮询时追加（见 `crate::conformance` 之外的
    /// `shell::watch`）。把它放进来会让 `FileConformance` 依赖文件系统时间。
    pub fn status_flags(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(3);
        if self.read_only {
            out.push("[只读]".to_string());
        }
        if self.is_binary() {
            out.push("[二进制]".to_string());
        }
        if self.over_size.is_spill() {
            out.push("[超大文件]".to_string());
        }
        out
    }

    /// 状态栏的「编码」槽位文字。
    pub fn encoding_segment(&self) -> String {
        self.encoding.name().to_string()
    }

    /// 状态栏的「换行符」槽位文字。
    pub fn eol_segment(&self) -> String {
        self.eol.name().to_string()
    }

    /// 状态栏的「语言」槽位文字。
    pub fn lang_segment(&self) -> String {
        self.lang.name().to_string()
    }

    /// 状态栏里「编码 · 换行 · 语言」**三段合一**的那一段。
    ///
    /// 合成一个字符串而不是让调用方拼三次：这三段总是一起出现，
    /// 而状态栏的拼接顺序是契约（截图比对、日志 grep 都依赖它），
    /// 分散到调用方去拼就会出现「某个调用点忘了加一"·"」这种不一致。
    ///
    /// # R7：纯文本语言不再进状态栏
    ///
    /// 状态栏的末段现在是**降级档位**（`[完整]` / `[视口]` / `[结构]` / `[纯文本]`）。
    /// 当语言识别结果是「纯文本」时，「语言 = 纯文本」与「档位 = 纯文本」在读者眼里
    /// 是同一个词，却表达两件不同的事（前者是文件类型，后者是高亮预算）——
    /// 并排放着只会让人以为重复了。
    ///
    /// 更重要的是**宽度**：实测（`debug_probe_real_width`，998 px 客户区 / 200%）
    /// 保留那一段时整行 998 px，**恰好等于客户区宽度**，于是 `DT_END_ELLIPSIS`
    /// 把末尾的 `[结构]` 切成 `[…` —— NFR-3.4「降级状态可见」直接失守。
    /// 去掉这 4 个字符后是 891 px，稳稳放得下。
    ///
    /// 代价：读者看不到「纯文本」这个语言判定。可接受 —— 它本来就是缺省值
    /// （`Lang::PlainText` 表示「没认出任何语言」），而真正的语言（Rust / Markdown……）
    /// 仍然照常显示。
    pub fn describe_segment(&self) -> String {
        let lang = self.lang_segment();
        if self.lang == Lang::PlainText {
            format!("{} · {}", self.encoding_segment(), self.eol_segment())
        } else {
            format!(
                "{} · {} · {}",
                self.encoding_segment(),
                self.eol_segment(),
                lang
            )
        }
    }

    /// 二进制判定的说明（把它写进正文区的提示行时用）。
    pub fn binary_message(&self) -> Option<String> {
        self.nul_at.map(|at| {
            format!(
                "疑似二进制文件：第 {} 个字节是 NUL。仍可强制打开（当前按文本显示）。",
                at + 1
            )
        })
    }
}

/// 一次判定读多少字节（`min(文件大小, 1 MiB)`）的纯函数形式，便于单测与报告。
pub fn probe_len(file_len: u64) -> u32 {
    file_len.min(u64::from(CONFORMANCE_PROBE_BYTES)) as u32
}

/// 对一段**已经从文件头读出来的字节**做全部判定（不做 IO、不开计时）。
///
/// `path` 用于语言识别的扩展名 / 文件名判据；`file_len` 用于超大文件判定
/// （它必须来自 `Document::len()`，不能用 `head.len()` —— 后者被 1 MiB 截断了）。
///
/// # 为什么单独拆出这个函数
///
/// 基准与单测都要在「没有 `Document`」的情况下跑判定（造一段字节即可）。
/// [`load`] 只是「读一次 + 调这个」。
pub fn classify(path: &str, head: &[u8], file_len: u64, read_only: bool) -> FileConformance {
    let enc = encoding::detect(head);
    // 换行符与语言识别都必须在**解码后**的文本上做，不能直接扫原始字节。
    //
    // # 为什么（`utf16_file_gets_encoding_but_no_binary_flag` 暴露的 bug）
    //
    // UTF-16 LE 的 `\r\n` 在字节上是 `0D 00 0A 00`。直接对原始字节扫描时：
    //   - `0D` 后面跟的是 `00` 而不是 `0A`，于是 CRLF 判不出来，只数到一个 `0A`；
    //   - 结果状态栏把一份 CRLF 文件报成「LF」。
    // 同一个错误也让语言识别失效（`f\0n\0 \0m\0a\0i\0n\0` 里当然找不到 `fn main(`）。
    //
    // 修法：先按判定出的编码解码前 `PROBE_DECODE_CAP` 字节（UTF-8/GB18030/Latin-1
    // 走同一条 `LineDecoder`），再拿解码结果去判换行与语言。额外开销只在上限之内，
    // 与文件大小无关。
    let decoded = decode_head(&enc, head);
    let eol = eol_of_window(&decoded);
    // 语言识别要看的是**跳过 BOM 之后**的字节：BOM 会让「首行是 `<?xml`」这类判据失配。
    // `decode_head` 已经吃掉了 BOM，所以这里直接用解码结果。
    let lang = lang::detect(path, decoded.as_bytes());
    FileConformance {
        encoding: enc.encoding,
        encoding_confidence: enc.confidence,
        bom_len: enc.bom_len,
        eol,
        lang: lang.lang,
        lang_source: lang.source,
        // **不自己扫 NUL**：编码层已经按「UTF-16 不算二进制」判过了。
        nul_at: enc.nul_at,
        over_size: OverSizeMode::for_size(file_len),
        read_only,
        probe_bytes: head.len() as u32,
        detect_us: 0,
    }
}

/// 解码用于判定的前若干字节，供换行 / 语言识别使用。
///
/// 只解 [`PROBE_DECODE_CAP`]（64 KiB）就够：换行符的统计上限是 1 MiB，但「主导类型」
/// 在 64 KiB 内已经稳定；语言识别更是只看首行与前几 KB。
///
/// # R7 的归因记录：为什么这里仍然只解 64 KiB
///
/// `CONFORMANCE_PROBE_BYTES`（1 MiB）是**读取**上限，不是**解码**上限。
/// R7 实测：把换行统计改成在 1 MiB 解码结果上做，一个 100 MB 的**单行**文件
/// 打开要多花 **51 ms**（`benches/open` 的 `layout_us_p50` 从 0 变成 51,015 µs）——
/// 因为那条行里没有任何换行符，统计器会走满整段 1 MiB，而长行保护
/// （`longline` 的 2 万字符上界）管不到这条路径。
///
/// 所以 R7 保持 R6 的口径（64 KiB 窗口），并把它明确成 [`eol_of_window`]：
/// 换行符风格只影响状态栏一个词，不值得为它往打开路径上加 51 ms。
fn decode_head(enc: &encoding::Detected, head: &[u8]) -> String {
    let body = &head[(enc.bom_len as usize).min(head.len())..];
    let cap = body.len().min(PROBE_DECODE_CAP);
    let mut dec = encoding::LineDecoder::new(enc.encoding);
    dec.decode_all(&body[..cap])
}

/// 换行识别：在**解码后的 64 KiB 窗口**上判（R6 的口径，R7 保留）。
///
/// # 这条取值的边界（写下来以便被质疑）
///
/// 一个 100 MB 的**单行**文件在这里会报出「LF」—— 窗口里一条行尾都没有，
/// `eol::detect` 落到它的缺省值。真正的那条行尾在几十 MB 之外，不在证据范围内。
///
/// 为什么接受这个不精确：换成「扫 1 MiB」要多花 51 ms（见 [`decode_head`]），
/// 而 SPEC §11 阶段一的验收是「单行 100 MB 不卡死」，不是「单行 100 MB 的换行符
/// 也判对」。**没有证据时不猜、有证据时按证据判** —— 窗口里看得到行尾时，
/// 结论与扫 1 MiB 完全一致（换行风格是文件的属性，不会在第 65 KiB 处改变）。
fn eol_of_window(decoded: &str) -> Eol {
    eol::detect(decoded.as_bytes()).eol
}

/// 判定阶段最多解码多少字节。
const PROBE_DECODE_CAP: usize = 64 * 1024;

/// 从一个已打开的 `Document` 读一次头字节并做判定。
///
/// # 读多少
///
/// `min(doc.len(), 1 MiB)`，**一次 `read_range`**。这就是 R6 在打开路径上新增的
/// 全部 IO。`detect_us` 由调用方（shell / 基准）计时并填回，因为：
///
/// - 本 crate 的 `#![forbid(unsafe_code)]` 与「零依赖」纪律下，加 `Instant` 没问题，
///   但**在打开路径上无条件取两次时钟**（一次 `QueryPerformanceCounter` 几十纳秒）
///   对一个只是「识别一下文件」的函数来说不值得；
/// - 更重要：基准要报的是「从 read_range 开始到 classify 结束」这一段，
///   而 `read_range` 在调用方看来是它自己发起的 —— 计时放在调用方语义更清楚。
///
/// 调用方填 `detect_us` 的方式见 `shell::open::OpenReport`。
pub fn load(doc: &mut Document) -> Result<FileConformance, String> {
    let file_len = doc.len();
    let want = probe_len(file_len);
    let head = doc.read_range(0, want).map_err(|e| e.to_string())?;
    let path = doc.path().display().to_string();
    let read_only = doc.options().read_only;
    Ok(classify(&path, &head, file_len, read_only))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    static SEQ: AtomicU32 = AtomicU32::new(0);

    fn temp(name: &str, bytes: &[u8]) -> PathBuf {
        // 落在仓库内的 `.pdc-tmp/`（见 `projectdocs-testutil` 的模块文档）。
        let dir = projectdocs_testutil::process_dir("text/conformance");
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("{}-{}-{}.txt", name, std::process::id(), n));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn probe_len_caps_at_one_mebibyte() {
        assert_eq!(probe_len(0), 0);
        assert_eq!(probe_len(100), 100);
        assert_eq!(
            probe_len(CONFORMANCE_PROBE_BYTES as u64),
            CONFORMANCE_PROBE_BYTES
        );
        assert_eq!(probe_len(1 << 40), CONFORMANCE_PROBE_BYTES);
    }

    #[test]
    fn load_reads_at_most_one_mebibyte_regardless_of_file_size() {
        // 「打开不读全文」在编码层的可执行断言：512 KiB 与 1 MiB 与 1 GiB 报出同一个上界。
        for size in [4096u64, 512 * 1024, 8 << 20] {
            let data = vec![b'a'; size as usize];
            let path = temp("probe", &data);
            let mut doc = Document::open(&path).unwrap();
            let c = load(&mut doc).unwrap();
            assert_eq!(c.probe_bytes, size.min(1 << 20) as u32, "size={size}");
            let _ = std::fs::remove_file(&path);
        }
    }

    #[test]
    fn classify_sees_encoding_eol_and_language_together() {
        let head = b"fn main() {\r\n    let mut x = 1;\r\n}\r\n";
        let c = classify("src/main.rs", head, head.len() as u64, false);
        assert_eq!(c.encoding, Encoding::Utf8);
        assert_eq!(c.eol, Eol::Crlf);
        assert_eq!(c.lang, Lang::Rust);
        assert_eq!(c.lang_source, LangSource::Extension);
        assert!(!c.is_binary());
        assert!(!c.over_size.is_spill());
        assert!(c.status_flags().is_empty());
    }

    #[test]
    fn flags_are_independent_slots() {
        // R5 的教训：每一段是独立槽位，谁都不顶掉谁。
        let c = FileConformance {
            read_only: true,
            nul_at: Some(7),
            over_size: OverSizeMode::Spill,
            ..FileConformance::empty()
        };
        let flags = c.status_flags();
        assert_eq!(flags.len(), 3, "{flags:?}");
        assert_eq!(flags[0], "[只读]");
        assert_eq!(flags[1], "[二进制]");
        assert_eq!(flags[2], "[超大文件]");
        // 逐个单独出现时也只能有一段。
        let only_ro = FileConformance {
            read_only: true,
            ..FileConformance::empty()
        };
        assert_eq!(only_ro.status_flags(), vec!["[只读]".to_string()]);
        let only_bin = FileConformance {
            nul_at: Some(0),
            ..FileConformance::empty()
        };
        assert_eq!(only_bin.status_flags(), vec!["[二进制]".to_string()]);
        let only_spill = FileConformance {
            over_size: OverSizeMode::Spill,
            ..FileConformance::empty()
        };
        assert_eq!(only_spill.status_flags(), vec!["[超大文件]".to_string()]);
    }

    /// **P1（口径统一，2026-12-08）**：状态栏**不许**声称一个不存在的行为。
    ///
    /// 这条测试是「能造红」的：把 `status_flags` 里那段改回 `[落盘模式]` 就会失败，
    /// 并直接说出理由 —— 我们没有落盘。真做了落盘之后再改回来（连同模块文档里
    /// 那一段说明一起删）。
    #[test]
    fn spill_flag_states_the_size_and_never_claims_a_spill() {
        let c = FileConformance {
            over_size: OverSizeMode::Spill,
            ..FileConformance::empty()
        };
        assert_eq!(
            c.status_flags(),
            vec!["[超大文件]".to_string()],
            "超大文件只陈述它很大这一个事实"
        );
        for flag in c.status_flags() {
            assert!(
                !flag.contains("落盘"),
                "{flag} 声称了「落盘」，而代码里没有任何落盘路径"
            );
        }
        // FR-1.7 的**分类**判据本身没变：阈值仍是 2 GiB，接口 `is_spill` 保留。
        assert!(OverSizeMode::for_size(SPILL_THRESHOLD_BYTES + 1).is_spill());
        assert!(!OverSizeMode::for_size(SPILL_THRESHOLD_BYTES).is_spill());
    }

    #[test]
    fn segments_are_separate_strings() {
        // 编码 / 换行 / 语言是三段**独立**文字，不能拼在一起。
        let head = "# 标题\r\n\r\n正文\r\n".as_bytes();
        let c = classify("notes.md", head, head.len() as u64, false);
        assert_eq!(c.encoding_segment(), "UTF-8");
        assert_eq!(c.eol_segment(), "CRLF");
        assert_eq!(c.lang_segment(), "Markdown");
        assert_ne!(c.encoding_segment(), c.eol_segment());
        assert_ne!(c.eol_segment(), c.lang_segment());
    }

    #[test]
    fn over_size_threshold_is_two_gib() {
        assert_eq!(OverSizeMode::for_size(0), OverSizeMode::Normal);
        assert_eq!(
            OverSizeMode::for_size(SPILL_THRESHOLD_BYTES),
            OverSizeMode::Normal,
            "恰好 2 GiB 不算超过"
        );
        assert_eq!(
            OverSizeMode::for_size(SPILL_THRESHOLD_BYTES + 1),
            OverSizeMode::Spill
        );
        assert_eq!(SPILL_THRESHOLD_BYTES, 2 * 1024 * 1024 * 1024);
        // 1 GiB 的基准文件不触发落盘模式。
        assert!(!OverSizeMode::for_size(1_073_741_824).is_spill());
    }

    #[test]
    fn utf16_file_gets_encoding_but_no_binary_flag() {
        // 端到端：UTF-16 LE 文件（含 BOM）→ 编码 UTF-16 LE、**无二进制标记**。
        let mut data = vec![0xFF, 0xFE];
        for u in "hello 中文\r\n".encode_utf16() {
            data.extend_from_slice(&u.to_le_bytes());
        }
        let path = temp("utf16", &data);
        let mut doc = Document::open(&path).unwrap();
        let c = load(&mut doc).unwrap();
        assert_eq!(c.encoding, Encoding::Utf16Le);
        assert_eq!(c.bom_len, 2);
        assert!(!c.is_binary(), "{c:?}");
        assert!(c.status_flags().is_empty(), "{:?}", c.status_flags());
        assert_eq!(c.eol, Eol::Crlf);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn binary_file_gets_the_flag_with_offset() {
        let path = temp("bin", b"abc\0def");
        let mut doc = Document::open(&path).unwrap();
        let c = load(&mut doc).unwrap();
        assert!(c.is_binary());
        assert_eq!(c.nul_at, Some(3));
        assert!(c.binary_message().unwrap().contains("第 4 个字节"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn readonly_comes_from_open_options() {
        let path = temp("ro", b"hello");
        let mut doc = Document::open_with(
            &path,
            projectdocs_core::OpenOptions::new().read_only(true),
            None,
        )
        .unwrap();
        let c = load(&mut doc).unwrap();
        assert!(c.read_only);
        assert_eq!(c.status_flags(), vec!["[只读]".to_string()]);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn language_detection_skips_the_bom() {
        // BOM 之后是 `<?xml`：语言必须是 XML 而不是纯文本。
        let mut data = vec![0xEF, 0xBB, 0xBF];
        data.extend_from_slice(b"<?xml version=\"1.0\"?>\n<a/>\n");
        let c = classify("weird.dat", &data, data.len() as u64, false);
        assert_eq!(c.encoding, Encoding::Utf8Bom);
        assert_eq!(c.bom_len, 3);
        assert_eq!(c.lang, Lang::Xml, "{c:?}");
    }
}
