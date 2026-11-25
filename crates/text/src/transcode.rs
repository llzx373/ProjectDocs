//! **阶段四 1.4（FR-2.8 后半段）**：另存为时的**编码 / 换行符转换**。
//!
//! # 一句话
//!
//! 本模块只做一件事：把「一段原始字节（某种编码、某种换行符）」变成「另一段字节
//! （另一种编码、另一种换行符）」。它是**纯逻辑**（零 Win32、零文件系统），
//! 所以可以做整套单测；真正写盘、进度、原子替换在 `shell::save_convert`。
//!
//! # 三段流水线（顺序不可换）
//!
//! ```text
//! 原字节 ──① 解码──▶ UTF-8 字节 ──② 换行归一化──▶ UTF-8 字节 ──③ 编码──▶ 目标字节
//! ```
//!
//! 为什么解码必须在换行之前：UTF-16 的 `\r\n` 是 `0D 00 0A 00`，在**原始字节**上
//! 找不到相邻的 `0D 0A`。只有先解成 UTF-8，`\r` 与 `\n` 才是相邻的单字节。
//!
//! 为什么换行必须在编码之前：目标若是 UTF-16 / GB18030，换行符的字节表示会变；
//! 在 UTF-8 上归一化一次，编码阶段只负责「每个字符怎么写」，不必再认识换行。
//!
//! # 为什么是流式的（这是本模块与「一行 `String::from_utf8`」的根本区别）
//!
//! 另存为可以作用在 1 GiB 文件上（README 的核心主张是「打开时间与文件大小无关」，
//! 保存那条对应物是「峰值内存与文件大小无关」——`benches/save` 的
//! `peak_extra_memory` 守的就是它）。所以本模块**不提供**「把整份文档读进来再转」
//! 的接口：它提供 [`Converter`]，由调用方按块喂字节、按块取字节。任何一块的大小
//! 都由调用方决定（`shell::save_convert` 用 1 MiB），本模块自身不持有整份内容。
//!
//! # `Unknown` 不能做目标
//!
//! 识别出的 `Unknown` 意思是「我不知道这是什么编码」，把它当**目标**毫无意义
//! （要往哪个字符集写？）。[`Converter::new`] 对它返回 [`ConvertError::UnsupportedTarget`]。
//! 作为**源**它是可以的：`LineDecoder` 会把每个字节升成同名码位（与打开时的显示一致）。
//!
//! # Latin-1 作为目标是**有损**的，而且如实报出来
//!
//! Latin-1 只能表示 U+0000..U+00FF。超出这个范围的字符（中文、emoji）在
//! [`Converter`] 里被写成 `?`，并把「发生了多少次替换」记在
//! [`Converter::replaced`] 上 —— 与 `RenderedLine::invalid_bytes` 同一条纪律：
//! 有损就记一个数，不假装无损。

use std::fmt;

use crate::encoding::{Encoding, LineDecoder};
use crate::eol::Basic;

/// 一次转换要写出的**目标格式**：编码 + 换行符（`None` = 保持原样）。
///
/// 换行符用 [`Basic`] 而不是 [`crate::eol::Eol`]：`Eol::Mixed` 不是一个可以「转成」
/// 的目标（你没法写一个「混合」的文件），它是**观察结果**，不是**指令**。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    /// 目标编码。
    pub encoding: Encoding,
    /// 目标换行符；`None` = 不改换行。
    pub eol: Option<Basic>,
}

impl Target {
    /// 只换编码、不动换行。
    pub const fn encoding(encoding: Encoding) -> Self {
        Self {
            encoding,
            eol: None,
        }
    }

    /// 只换换行、不动编码（编码给 `from` 本身）。
    pub const fn eol(encoding: Encoding, eol: Basic) -> Self {
        Self {
            encoding,
            eol: Some(eol),
        }
    }
}

/// 转换失败的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConvertError {
    /// 目标编码无法表示（`Unknown`）。
    UnsupportedTarget(Encoding),
}

impl fmt::Display for ConvertError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedTarget(e) => write!(
                f,
                "不能存成「{}」：它不是一种可写出的编码",
                e.name()
            ),
        }
    }
}

impl std::error::Error for ConvertError {}

/// 目标编码能不能写出来。
///
/// 与 [`Converter::new`] 的判据是**同一个**（都由这个函数回答），所以「菜单里列出的」
/// 与「真的能存的」不会分叉 —— 这正是阶段四 §1.3 那条「两份清单各自维护会分叉」的
/// 教训在编码上的落点。
pub const fn can_encode(encoding: Encoding) -> bool {
    !matches!(encoding, Encoding::Unknown)
}

/// **本模块的核心**：一段流式转换器。
///
/// # 用法（三段调用，顺序固定）
///
/// ```text
/// let mut c = Converter::new(from, Target { encoding, eol })?;
/// for chunk in chunks { c.push(chunk, &mut out); }   // push 可以是任意块大小
/// c.finish(&mut out);                                 // 冲刷尾部状态
/// ```
///
/// # 状态只有两项
///
/// | 字段 | 为什么要跨块保留 |
/// |---|---|
/// | `pending_cr` | 一块的结尾是 `\r`、下一块开头是 `\n` —— 只有留着它才能判成 CRLF |
/// | `decoder` | GB18030 / UTF-16 的多字节字符可能被块边界切开（`encoding_rs` 自带 carry-over）|
///
/// 除此之外没有任何缓冲：`push` 处理完就写出，不累积。这是「峰值内存与文件大小无关」
/// 的结构性保证 —— 不是靠调用方自觉，而是本类型里根本没有一个「攒着的地方」。
pub struct Converter {
    /// 目标格式。
    target: Target,
    /// 源编码（决定「一块结尾那几个字节是不是半个字符」怎么判）。
    from: Encoding,
    /// 解码器（原编码 → UTF-8）。UTF-8 源时它只是 `extend_from_slice`。
    decoder: LineDecoder,
    /// 上一块结尾那几个**还不完整**的源字节（UTF-8 的半个字符 / UTF-16 的半个码元）。
    ///
    /// # 为什么必须在这里而不是靠 `LineDecoder`
    ///
    /// `LineDecoder` 只为 GB18030 维护 carry-over（`encoding_rs` 的增量解码器），
    /// UTF-8 / UTF-16 两条支路是**无状态**的：UTF-8 直接 `extend_from_slice`、UTF-16
    /// 按两个字节一对取码元。于是块边界切在半个字符上时，那半个字符会被当成非法字节
    /// （UTF-8 → U+FFFD）或被直接丢掉（UTF-16 的奇数字节）。本字段把它接住，下一块
    /// 拼回去再解 —— 这是「任意切块结果相同」那条断言的结构保证。
    carry: Vec<u8>,
    /// 上一块的结尾是不是一个**还不确定**的 `\r`（可能是 CR 也可能是 CRLF 的半个）。
    pending_cr: bool,
    /// 目标 BOM 是否已经写出过（只在第一段输出前写一次）。
    bom_written: bool,
    /// 目标若是 GB18030，这是它的增量编码器（块边界可能切开双字节字符）。
    gb: Option<Box<encoding_rs::Encoder>>,
    /// 有多少个字符因为目标编码表示不了而被替换（Latin-1 专属；其余编码恒 0）。
    replaced: u64,
    /// 已经吐出的字节数（进度与断言用）。
    written: u64,
}

impl fmt::Debug for Converter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Converter")
            .field("target", &self.target)
            .field("pending_cr", &self.pending_cr)
            .field("bom_written", &self.bom_written)
            .field("replaced", &self.replaced)
            .field("written", &self.written)
            .finish()
    }
}

impl Converter {
    /// 建一个从 `from` 到 `target` 的转换器。
    ///
    /// 目标不可写（`Unknown`）→ [`ConvertError::UnsupportedTarget`]。
    pub fn new(from: Encoding, target: Target) -> Result<Self, ConvertError> {
        if !can_encode(target.encoding) {
            return Err(ConvertError::UnsupportedTarget(target.encoding));
        }
        let gb = (target.encoding == Encoding::Gb18030)
            .then(|| Box::new(encoding_rs::GB18030.new_encoder()));
        Ok(Self {
            target,
            from,
            decoder: LineDecoder::new(from),
            carry: Vec::new(),
            pending_cr: false,
            bom_written: false,
            gb,
            replaced: 0,
            written: 0,
        })
    }

    /// 目标格式。
    pub fn target(&self) -> Target {
        self.target
    }

    /// 因为目标编码表示不了而被替换掉的字符数（Latin-1 专属）。
    pub fn replaced(&self) -> u64 {
        self.replaced
    }

    /// 已经吐出的字节数。
    pub fn written(&self) -> u64 {
        self.written
    }

    /// 喂一块原字节，把能确定的目标字节追加进 `out`。
    ///
    /// **不要求块边界落在字符或行边界上**：多字节字符由 `decoder` 的 carry-over
    /// 接住，行尾的半个 CRLF 由 `pending_cr` 接住。
    pub fn push(&mut self, input: &[u8], out: &mut Vec<u8>) {
        // ① 解码：原编码 → UTF-8（`last = false`，因为后面可能还有块）。
        //
        // 先把「上一块留下的半个字符」与本块拼起来。`carry` 只在非 GB18030 源时非空
        // （GB18030 的 carry-over 由 `LineDecoder` 内部的增量解码器负责，见字段文档）。
        let mut combined;
        let input = if self.carry.is_empty() {
            input
        } else {
            combined = std::mem::take(&mut self.carry);
            combined.extend_from_slice(input);
            combined.as_slice()
        };
        // 切出「这一块里能安全解码的完整前缀」，把尾部那几个字节留到下一块。
        let safe = self.safe_prefix_len(input);
        if safe < input.len() {
            self.carry.extend_from_slice(&input[safe..]);
        }
        let input = &input[..safe];
        let mut utf8: Vec<u8> = Vec::with_capacity(input.len() + input.len() / 4 + 16);
        self.decoder.decode_chunk(input, &mut utf8, false);
        // ② + ③：换行归一化 + 目标编码。两件事在同一个循环里做完，因为换行归一化
        //       之后紧接着就是「一个字符写给目标」，多一次中间缓冲没有意义。
        self.emit(&utf8, false, out);
    }

    /// 一块输入里「完整到可以安全交给 `LineDecoder`」的前缀长度。
    ///
    /// 只对 UTF-8 / UTF-16 两类源有话要说（它们的 carry-over 由本模块负责）：
    ///
    /// | 源 | 尾部要留下什么 |
    /// |---|---|
    /// | UTF-8 / Utf8Bom | 末尾那个**不完整的多字节序列**（1–3 字节）|
    /// | Utf16Le / Utf16Be | 末尾那个**半个码元**（1 字节，偶数长度时 0）|
    /// | 其余 | 不切（GB18030 由 `encoding_rs` 自己 carry-over；Latin-1 / Unknown 每字节独立）|
    fn safe_prefix_len(&self, input: &[u8]) -> usize {
        match self.from {
            Encoding::Utf8 | Encoding::Utf8Bom => utf8_safe_prefix_len(input),
            Encoding::Utf16Le | Encoding::Utf16Be => input.len() - (input.len() % 2),
            _ => input.len(),
        }
    }

    /// 冲刷尾部状态（最后一块之后调用一次）。
    ///
    /// 会处理「整份文档以一个孤立 `\r` 结尾」这种情形，并把 GB18030 编码器的
    /// carry-over 冲干净。
    pub fn finish(&mut self, out: &mut Vec<u8>) {
        // 尾部那个还挂着的 `\r` 现在可以确定了：它就是文件最后一个字符。
        if self.pending_cr {
            self.pending_cr = false;
            let normalized = self.normalized_eol_bytes();
            self.encode_text(normalized, out);
        }
        // 上一块留下的半个字符：最后一块之后它就是文件尾的残片，交给解码器冲干净
        // （UTF-8 的残片变成 U+FFFD，UTF-16 的半个码元被丢弃 —— 与 `LineDecoder` 的
        // 既有语义一致，不 panic）。
        if !self.carry.is_empty() {
            let carry = std::mem::take(&mut self.carry);
            let mut utf8: Vec<u8> = Vec::with_capacity(carry.len() + 16);
            self.decoder.decode_chunk(&carry, &mut utf8, true);
            if !utf8.is_empty() {
                self.emit(&utf8, true, out);
            }
        }
        // 解码器与编码器都结束（`last = true`）：把各自内部剩下的半个字符吐出来。
        let mut utf8: Vec<u8> = Vec::with_capacity(8);
        self.decoder.decode_chunk(&[], &mut utf8, true);
        if !utf8.is_empty() {
            self.emit(&utf8, true, out);
        }
        // 空文档转成带 BOM 的编码：一个字节都没写过，BOM 还是要写（合法的空文件）。
        self.ensure_bom(out);
        self.flush_encoder(out);
    }

    /// 换行归一化之后要写出的字节（`pending_cr` 那一支专用）。
    fn normalized_eol_bytes(&self) -> &'static [u8] {
        match self.target.eol {
            Some(b) => b.as_bytes(),
            // 不改换行：那个 `\r` 原样写出（它后面确实没有 `\n`）。
            None => b"\r",
        }
    }

    /// 把一段 UTF-8 字节按「换行归一化 → 目标编码」写出。
    ///
    /// `last` 只影响 GB18030 编码器的冲刷（内部已单独处理，这里保留参数是为了
    /// 让「最后一块」这个事实在签名上可见）。
    fn emit(&mut self, utf8: &[u8], last: bool, out: &mut Vec<u8>) {
        // ── ② 换行归一化（在 UTF-8 字节上做，CR/LF 是 ASCII，不会落在多字节字符内部）──
        //
        // 没有指定目标换行时**完全不碰字节**：这是「关掉换行转换时逐字节等价」的
        // 结构保证 —— 走的是 `encode_text` 的直通分支，连一次拆分都没有。
        let Some(target_eol) = self.target.eol else {
            // 不改换行：`pending_cr` 与本块开头那一个字节组成 CRLF 时也要原样写出。
            let mut owned;
            let slice = if self.pending_cr {
                self.pending_cr = false;
                owned = Vec::with_capacity(utf8.len() + 1);
                owned.push(b'\r');
                owned.extend_from_slice(utf8);
                owned.as_slice()
            } else {
                utf8
            };
            self.encode_text(slice, out);
            return;
        };

        // 归一化：把 CRLF / CR / LF 全部换成 `target_eol`。
        //
        // `pending_cr` 的语义：上一块最后那个字节是 `\r`，还不知道它是不是 CRLF 的一半。
        let eol_bytes = target_eol.as_bytes();
        let mut start = 0usize;
        let mut i = 0usize;
        if self.pending_cr {
            self.pending_cr = false;
            // 上一块遗留的 `\r`：本块开头若是 `\n`，它是 CRLF；否则是孤立 CR。
            if utf8.first() == Some(&b'\n') {
                // CRLF 整体归一化。
                self.encode_text(eol_bytes, out);
                start = 1;
                i = 1;
            } else {
                self.encode_text(eol_bytes, out);
                // `start` 保持 0：本块从新字符开始。
            }
        }
        while i < utf8.len() {
            match utf8[i] {
                b'\r' => {
                    // 先把 `\r` 之前的内容原样写出。
                    self.encode_text(&utf8[start..i], out);
                    if i + 1 < utf8.len() {
                        if utf8[i + 1] == b'\n' {
                            i += 1; // 吃掉 CRLF 的 `\n`
                        }
                        self.encode_text(eol_bytes, out);
                        i += 1;
                        start = i;
                    } else {
                        // 块边界：这个 `\r` 可能是 CRLF 的前半，留到下一块再判。
                        self.pending_cr = true;
                        i += 1;
                        start = i;
                        // 循环结束。
                    }
                }
                b'\n' => {
                    self.encode_text(&utf8[start..i], out);
                    self.encode_text(eol_bytes, out);
                    i += 1;
                    start = i;
                }
                _ => i += 1,
            }
        }
        if start < utf8.len() {
            self.encode_text(&utf8[start..], out);
        }
        if last {
            self.flush_encoder(out);
        }
    }

    /// ③ 编码：把一段 UTF-8 字节写成目标编码，追加进 `out`。
    fn encode_text(&mut self, utf8: &[u8], out: &mut Vec<u8>) {
        if utf8.is_empty() {
            return;
        }
        self.ensure_bom(out);
        match self.target.encoding {
            Encoding::Utf8 => out.extend_from_slice(utf8),
            Encoding::Utf8Bom => out.extend_from_slice(utf8),
            Encoding::Utf16Le | Encoding::Utf16Be => {
                encode_utf16(utf8, self.target.encoding, out, &mut self.replaced);
            }
            Encoding::Gb18030 => self.encode_gb18030(utf8, out),
            Encoding::Latin1 => {
                for ch in String::from_utf8_lossy(utf8).chars() {
                    let cp = ch as u32;
                    if cp <= 0xFF {
                        out.push(cp as u8);
                    } else {
                        out.push(b'?');
                        self.replaced += 1;
                    }
                }
            }
            // `Unknown` 在 `new` 里已经被拒绝，这里不可达；写出 0 字节而不是 panic。
            Encoding::Unknown => {}
        }
        self.written = out.len() as u64;
    }

    /// 目标 BOM（只在第一次写出前写一次）。
    fn ensure_bom(&mut self, out: &mut Vec<u8>) {
        if self.bom_written {
            return;
        }
        self.bom_written = true;
        match self.target.encoding {
            Encoding::Utf8Bom => out.extend_from_slice(&[0xEF, 0xBB, 0xBF]),
            Encoding::Utf16Le => out.extend_from_slice(&[0xFF, 0xFE]),
            Encoding::Utf16Be => out.extend_from_slice(&[0xFE, 0xFF]),
            _ => {}
        }
    }

    /// GB18030 增量编码（块边界可能切开双字节字符，所以必须用编码器而不是逐字查表）。
    fn encode_gb18030(&mut self, utf8: &[u8], out: &mut Vec<u8>) {
        let enc = self.gb.as_mut().expect("Gb18030 的 Converter 必有编码器");
        let text = String::from_utf8_lossy(utf8);
        let mut read = 0usize;
        loop {
            let before = out.len();
            // 目标缓冲按「UTF-8 字节数 × 4 + 16」预留（GB18030 最多 4 字节一字符，
            // UTF-8 至少 1 字节一字符 —— 这个上界足够，且与 `decode_chunk` 同一口径）。
            out.resize(before + text.len() * 4 + 16, 0);
            let (result, consumed, written, _had_errors) =
                enc.encode_from_utf8(&text[read..], &mut out[before..], false);
            read += consumed;
            out.truncate(before + written);
            if result == encoding_rs::CoderResult::OutputFull {
                continue;
            }
            break;
        }
    }

    /// 冲刷 GB18030 编码器的 carry-over。
    fn flush_encoder(&mut self, out: &mut Vec<u8>) {
        if let Some(enc) = self.gb.as_mut() {
            let before = out.len();
            out.resize(before + 16, 0);
            let (_result, _consumed, written, _had_errors) =
                enc.encode_from_utf8("", &mut out[before..], true);
            out.truncate(before + written);
        }
    }
}

/// UTF-8 → UTF-16（`target` 决定字节序）。
///
/// 无效 UTF-8 用 U+FFFD 顶替（与渲染层 `next_char` 同一条纪律：不 panic、不丢字符位置）。
fn encode_utf16(utf8: &[u8], target: Encoding, out: &mut Vec<u8>, replaced: &mut u64) {
    let be = target.big_endian();
    let push_unit = |unit: u16, out: &mut Vec<u8>| {
        let hi = (unit >> 8) as u8;
        let lo = unit as u8;
        if be {
            out.push(hi);
            out.push(lo);
        } else {
            out.push(lo);
            out.push(hi);
        }
    };
    // `from_utf8_lossy` 把非法序列变成 U+FFFD，且**不丢长度语义**之外的任何东西。
    // 对合法输入它就是零拷贝借用。
    let text = String::from_utf8_lossy(utf8);
    let mut buf = [0u16; 2];
    for ch in text.chars() {
        if ch == '\u{FFFD}' && !utf8_is_valid(utf8) {
            *replaced += 1;
        }
        for unit in ch.encode_utf16(&mut buf) {
            push_unit(*unit, out);
        }
    }
}

/// `utf8` 是不是完全合法（用来判断 U+FFFD 是「原文本来就有的」还是「替换出来的」）。
///
/// 只在统计 `replaced` 时用，不在热路径的关键判断上：合法输入直接 `true`。
fn utf8_is_valid(utf8: &[u8]) -> bool {
    std::str::from_utf8(utf8).is_ok()
}

/// UTF-8 字节序列里「完整前缀」的长度（末尾不完整的多字节序列被排除）。
///
/// 例：`[0xE4, 0xB8]`（三字节汉字的头两字节）→ 0；`[0xE4, 0xB8, 0xAD]` → 3；
/// `[b'a', 0xE4, 0xB8]` → 1（`a` 完整，尾巴留到下一块）。
///
/// # 为什么不用 `str::from_utf8` 的 `valid_up_to`
///
/// 也可以，但那个要对**每个**前缀重新扫描一次；这里从末尾往回数最多 3 个字节，
/// 是 O(1) 的。两块的成本都很小，但这一段在「每 1 MiB 一块」的保存路径上会被调用很多次。
fn utf8_safe_prefix_len(input: &[u8]) -> usize {
    let n = input.len();
    // 从末尾往回找最多 3 个「续字节」（0b10xxxxxx），再往前那个是首字节。
    let mut i = n;
    let mut continuation = 0usize;
    while i > 0 && continuation < 3 && (input[i - 1] & 0xC0) == 0x80 {
        i -= 1;
        continuation += 1;
    }
    if i == 0 {
        // 整段都是续字节：没有首字节可判，全部当不完整（极端输入，下一块再说）。
        return 0;
    }
    let lead = input[i - 1];
    let need = match lead {
        0x00..=0x7F => 1,
        0xC2..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF4 => 4,
        // 非法首字节：不是「不完整」，交给解码器当非法序列处理。
        _ => return n,
    };
    let have = continuation + 1; // 首字节 + 已有的续字节
    if have >= need {
        n // 末尾这个字符已经完整
    } else {
        i - 1 // 首字节的位置：它及其后的续字节留到下一块
    }
}

/// **测试与短路径用**：一次性转换一整段字节。
///
/// 大文件**不要**走这里（它的内存是 O(输入)）—— 那是 [`Converter`] 存在的理由。
/// 它内部就是建一个 `Converter`、`push` 一次、`finish` 一次，所以语义与大文件
/// 路径**逐字节相同**（`convert_all_matches_streaming` 对拍）。
pub fn convert_all(
    input: &[u8],
    from: Encoding,
    target: Target,
) -> Result<(Vec<u8>, u64), ConvertError> {
    let mut c = Converter::new(from, target)?;
    let mut out = Vec::with_capacity(input.len() + 16);
    c.push(input, &mut out);
    c.finish(&mut out);
    Ok((out, c.replaced()))
}

#[cfg(test)]
mod tests;
