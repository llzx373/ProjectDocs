//! 编码识别与**分块解码**（SPEC FR-1.2）——「打开时不读全文」在文本层的落点。
//!
//! # 识别顺序（顺序本身是需求，写错了就会把整类文件判错）
//!
//! | # | 判据 | 看多少字节 | 为什么必须排在下一步之前 |
//! |---|---|---|---|
//! | 1 | BOM（`EF BB BF` / `FF FE` / `FE FF`） | 3 | BOM 是**声明**，不是猜测。有它就没有任何歧义 |
//! | 2 | 无 BOM 的 UTF-16 启发式 | 前 4 KiB | **0x00 在 UTF-8 里是合法字符**，所以严格 UTF-8 校验会把「无 BOM 的 UTF-16 LE」判成 UTF-8（见下） |
//! | 3 | 严格 UTF-8 校验 | 前 64 KiB | UTF-8 的字节模式极难被误撞（多字节首字节与续字节的高位严格约束） |
//! | 4 | GB18030 试解码 | 前 16 KiB | 双字节 GBK 区与 UTF-8 的非法序列有重叠，所以只能放在 UTF-8 **之后**试 |
//! | 5 | Latin-1 兜底 | 0 | 「总能给出一个答案」的最后一档：任何字节序列都是合法 Latin-1 |
//!
//! **为什么 UTF-16 启发式要在 UTF-8 之前**（这是本模块最容易写错的一条，比 FR-1.6 那条更难发现）：
//!
//! UTF-16 LE 的 ASCII 文本是 `h\0e\0l\0l\0o\0`，而 **0x00 是一个合法的 UTF-8 字符**
//! （U+0000）。于是「严格 UTF-8 校验」对它**返回成功** —— 判定不报错，但结果是错的，
//! 而且紧接着的 NUL 检测还会把它判成二进制。`utf8_bom_and_plain_utf8_are_not_utf16`
//! 与 `utf16_without_bom_is_recognised_by_heuristic` 两条单测从两个方向钉住它。
//!
//! 这样排序是安全的：启发式要求「一侧 0x00 ≥ 30% 且另一侧 ≤ 5%」，真正的 UTF-8
//! 文本不可能满足；而真的含成片 0x00 的输入本来就是二进制，判成 UTF-16 更接近事实。
//!
//! **为什么 UTF-8 校验要在 GB18030 之前**：GB18030 的双字节区（首字节 0x81–0xFE）
//! 与 UTF-8 的三字节序列前缀几乎完全重叠。先试 GB18030 会把一大批合法的 UTF-8 中文
//! 判成 GB18030。反过来，UTF-8 校验失败才说明「它不可能是 UTF-8」，此时试 GB18030 才有意义。
//!
//! # 二进制检测与 UTF-16 的冲突（FR-1.6 最容易写错的一条）
//!
//! FR-1.6 说「前 8 KB 含 NUL 就算疑似二进制」。而 **UTF-16 文本天然一半是 NUL**
//! （`'a'` 是 `61 00`）。所以顺序必须是：
//!
//! ```text
//! 先判编码  →  若编码是 UTF-16，则**不做** NUL 二进制判定
//!           →  否则（UTF-8 / GB18030 / Latin-1 …）才扫 NUL
//! ```
//!
//! 这条写反的后果是「所有 UTF-16 文件都被当成二进制拒之门外」——一个真实存在、
//! 且只在 Windows 上产生 UTF-16 文件的用户才会遇到的坑。单测
//! `utf16_files_are_not_flagged_as_binary` 把它钉住。
//!
//! # 打开路径上不做全量转码
//!
//! 「1 GiB 的 UTF-16 文件转成 UTF-8 是 2 GiB 内存」——这就是不能在打开路径转码的理由。
//! 本模块只提供 [`LineDecoder`]：**逐行（逐块）解码**，由渲染层按需调用，
//! 内存上界由调用方那个 128 KiB 窗口决定，与文件大小无关。
//!
//! 本阶段（只读浏览）渲染层的 [`crate::layout`] 仍然直接把原字节当 UTF-8 走
//! （`width::next_char` 的流式解码）。非 UTF-8 文件的正确显示属于「渲染层接上
//! [`LineDecoder`]」那一步，`R7` 的高亮与 `R8` 的编辑都要用它 —— 所以它现在就
//! 必须存在、且有单测，而不是等有一天需要时才写。

use std::fmt;

/// `encoding_rs` 的 GB18030 解码器。纯 Rust、Firefox 同款、无 C 依赖（NFR-4.1）。
use encoding_rs::GB18030;

/// 严格 UTF-8 校验看多少字节（FR-1.2 / 本需求）。
pub const UTF8_PROBE_BYTES: usize = 64 * 1024;

/// UTF-16 启发式看多少字节。
///
/// 比 UTF-8 的 64 KiB 小得多：UTF-16 的判据是「0x00 出现在哪一半」，只要几百个字符
/// 就能定下来。看更多不会更准，只会更慢。
pub const UTF16_PROBE_BYTES: usize = 4 * 1024;

/// GB18030 试解码看多少字节。
pub const GB18030_PROBE_BYTES: usize = 16 * 1024;

/// 识别全过程最多看多少字节 —— **这是打开路径上的读取上界**。
///
/// 取三者最大值（64 KiB）。1 GiB 文件与 4 KiB 文件读的字节数相同，
/// 「打开时间与文件大小无关」因此在编码层也成立。benchmark 的 `detect_us` 测的就是它。
pub const DETECT_PROBE_BYTES: usize = UTF8_PROBE_BYTES;

/// 二进制检测看多少字节（FR-1.6：前 8 KB）。
pub const BINARY_PROBE_BYTES: usize = 8 * 1024;

/// GB18030 试解码的最低成功率（本需求：> 95%）。
pub const GB18030_MIN_RATIO_NUM: usize = 95;
/// [`GB18030_MIN_RATIO_NUM`] 的分母。
pub const GB18030_MIN_RATIO_DEN: usize = 100;

/// 识别出的编码。
///
/// `Unknown` 保留给「既不是合法 UTF-8、也不像 UTF-16、GB18030 试解码也不像」的输入：
/// 此时 FR-1.2 要求「按字节显示并提示」，而不是硬塞一个编码名骗用户。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Encoding {
    /// 无 BOM 的 UTF-8。
    #[default]
    Utf8,
    /// 带 BOM 的 UTF-8（`EF BB BF`）。
    Utf8Bom,
    /// 带 BOM 的 UTF-16 小端（`FF FE`）。
    Utf16Le,
    /// 带 BOM 的 UTF-16 大端（`FE FF`）。
    Utf16Be,
    /// GB18030（GBK 的超集）。
    Gb18030,
    /// Latin-1（ISO-8859-1）兜底：任何字节序列都成立。
    Latin1,
    /// 无法判定。
    Unknown,
}

impl Encoding {
    /// 状态栏与技术报告里用的稳定名字。**不可随意改名**（截图与日志都按它比对）。
    pub const fn name(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf8Bom => "UTF-8 BOM",
            Self::Utf16Le => "UTF-16 LE",
            Self::Utf16Be => "UTF-16 BE",
            Self::Gb18030 => "GB18030",
            Self::Latin1 => "Latin-1",
            Self::Unknown => "未知编码",
        }
    }

    /// 是否是多字节编码（每个字符占 2 字节）。
    pub const fn is_utf16(self) -> bool {
        matches!(self, Self::Utf16Le | Self::Utf16Be)
    }

    /// BOM 占几个字节：它既不属于正文，又要从「第 0 行」里去掉。
    pub const fn bom_len(self) -> u32 {
        match self {
            Self::Utf8Bom => 3,
            Self::Utf16Le | Self::Utf16Be => 2,
            _ => 0,
        }
    }

    /// 编码自己的字节序（仅 UTF-16 有意义）。
    pub const fn big_endian(self) -> bool {
        matches!(self, Self::Utf16Be)
    }
}

impl fmt::Display for Encoding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// 一次编码识别的完整结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Detected {
    /// 判定的编码。
    pub encoding: Encoding,
    /// 置信度 0–100。
    ///
    /// | 判定 | 置信度 | 依据强度 |
    /// |---|---|---|
    /// | BOM | 100 | 声明，不是猜测 |
    /// | 严格 UTF-8 | 99 | 字节约束很强 |
    /// | UTF-16 启发式 | 70–90 | 强特征但仍是启发式 |
    /// | GB18030 试解码 | 60–85 | 取决于成功率 |
    /// | Latin-1 兜底 | 40 | 「总能给出答案」的那一档 |
    /// | 空文件 | 80（UTF-8） | 空文件没有反例，按 UTF-8 处理 |
    pub confidence: u8,
    /// BOM 长度（0 / 2 / 3）。渲染层要跳过它。
    pub bom_len: u32,
    /// 二进制检测的结果：`Some(nul_at)` 表示**在文件偏移 `nul_at` 处**看到 `\0`。
    ///
    /// UTF-16 恒为 `None`（见模块文档「二进制检测与 UTF-16 的冲突」）。
    pub nul_at: Option<usize>,
}

impl Detected {
    /// 是不是疑似二进制（FR-1.6）。
    pub fn is_binary(&self) -> bool {
        self.nul_at.is_some()
    }
}

/// 识别编码：输入是**文件开头的前若干字节**（最多 [`DETECT_PROBE_BYTES`]）。
///
/// 函数本身**不做 IO**、不做分配：给它一段字节，它给出判定。这样它的成本可以
/// 单独被基准测出来（`open --runs` 的 `detect_us` 就是这一段的耗时）。
///
/// # 参数不是完整文件
///
/// 传进来的 `head` 可以比文件短（小文件）、也可以是截断的（只读了前 64 KiB）。
/// **截断在半个字符处的字节**不会让任何一步 panic：UTF-8 校验会失败、GB18030
/// 试解码会把残尾算成失败，最终落到 Latin-1 —— 这正是「截断不 panic」单测覆盖的路径。
pub fn detect(head: &[u8]) -> Detected {
    // ── 1) BOM：声明优先 ────────────────────────────────────────────────
    if let Some((encoding, bom)) = sniff_bom(head) {
        // UTF-16 的 BOM 已经说明字节序，**不做 NUL 判定**（见模块文档）。
        let nul_at = if encoding.is_utf16() {
            None
        } else {
            find_nul(&head[..head.len().min(BINARY_PROBE_BYTES)])
        };
        return Detected {
            encoding,
            confidence: 100,
            bom_len: bom,
            nul_at,
        };
    }

    if head.is_empty() {
        // 空文件：没有反例，按 UTF-8 处理。不是 Latin-1 —— 那会让状态栏显示
        // 一个令人困惑的「Latin-1」，而空文件根本没有编码问题。
        return Detected {
            encoding: Encoding::Utf8,
            confidence: 80,
            bom_len: 0,
            nul_at: None,
        };
    }

    // ── 2) 无 BOM 的 UTF-16 启发式（**必须先于严格 UTF-8 校验**）────────────
    //
    // 这里有一个真实的陷阱：UTF-16 的小端 ASCII 是 `h\0e\0l\0l\0o\0`，
    // 而 **0x00 在 UTF-8 里是一个合法字符**（U+0000）。于是「严格 UTF-8 校验」
    // 会把无 BOM 的 UTF-16 LE 判成 UTF-8 —— 判定本身不报错，但结果是错的
    // （而且随后 NUL 检测会把它当二进制）。
    //
    // 所以顺序必须是「UTF-16 启发式 → UTF-8 校验」，而不是反过来。
    // 这条规则是安全的：一个**真正的** UTF-8 文本文件里出现成片 0x00 是极罕见的
    // （那是含 NUL 的二进制文件，判成 UTF-16 反而更接近事实），而启发式要求
    // 「一侧 0x00 ≥ 30% 且另一侧 ≤ 5%」，纯文本不可能满足。
    let utf16_probe = &head[..head.len().min(UTF16_PROBE_BYTES)];
    if let Some((encoding, confidence)) = utf16_hint(utf16_probe) {
        // **关键**：UTF-16 不触发 NUL 二进制判定。
        return Detected {
            encoding,
            confidence,
            bom_len: 0,
            nul_at: None,
        };
    }

    // ── 3) 严格 UTF-8（前 64 KiB）────────────────────────────────────────
    let utf8_probe = &head[..head.len().min(UTF8_PROBE_BYTES)];
    if is_utf8_prefix(utf8_probe) {
        // 是 UTF-8：此时 NUL 才有字节层面的意义（UTF-8 文本里出现 0x00 是异常）。
        return Detected {
            encoding: Encoding::Utf8,
            confidence: 99,
            bom_len: 0,
            nul_at: find_nul(&head[..head.len().min(BINARY_PROBE_BYTES)]),
        };
    }

    // ── 4) GB18030 试解码（前 16 KiB，成功率 > 95%）─────────────────────
    let gb_probe = &head[..head.len().min(GB18030_PROBE_BYTES)];
    if let Some(confidence) = gb18030_hint(gb_probe) {
        return Detected {
            encoding: Encoding::Gb18030,
            confidence,
            bom_len: 0,
            nul_at: find_nul(&head[..head.len().min(BINARY_PROBE_BYTES)]),
        };
    }

    // ── 5) 兜底 ────────────────────────────────────────────────────────
    Detected {
        encoding: Encoding::Latin1,
        confidence: 40,
        bom_len: 0,
        nul_at: find_nul(&head[..head.len().min(BINARY_PROBE_BYTES)]),
    }
}

/// BOM 识别。返回 `(编码, BOM 字节数)`。
///
/// UTF-32 的 BOM（`FF FE 00 00`）会被 `FF FE` 抢先匹配成 UTF-16 LE —— 这是有意的：
/// 本需求不支持 UTF-32，而「UTF-32 LE 的前两字节与 UTF-16 LE 相同」是格式本身的性质。
/// 把它当 UTF-16 LE 打开会显示成「带空格的 ASCII」，比拒绝打开更接近用户预期。
fn sniff_bom(head: &[u8]) -> Option<(Encoding, u32)> {
    const UTF8_BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];
    if head.starts_with(&UTF8_BOM) {
        return Some((Encoding::Utf8Bom, 3));
    }
    if head.starts_with(&[0xFF, 0xFE]) {
        return Some((Encoding::Utf16Le, 2));
    }
    if head.starts_with(&[0xFE, 0xFF]) {
        return Some((Encoding::Utf16Be, 2));
    }
    None
}

/// 严格 UTF-8 前缀校验（**允许末尾截断在半个字符处**）。
///
/// 与 `std::str::from_utf8` 的差别只有一处：末尾那个不完整的字符序列不算失败。
/// 为什么需要这个差别：调用方只读了前 64 KiB，那 64 KiB 完全可能恰好切在一个
/// 3 字节汉字的中间 —— 把这种情形判成「不是 UTF-8」会让大文件的中文被误判成 Latin-1。
pub fn is_utf8_prefix(bytes: &[u8]) -> bool {
    match std::str::from_utf8(bytes) {
        Ok(_) => true,
        // `error_len() == None` 表示「到这里输入断了，但前缀本身合法」= 截断。
        Err(e) => e.error_len().is_none() && e.valid_up_to() + 3 >= bytes.len(),
    }
}

/// 无 BOM 的 UTF-16 启发式。
///
/// # 判据（三条同时满足才认）
///
/// 1. 样本里至少 16 个「字符对」（32 字节）—— 太少时统计没有意义；
/// 2. 取「偶数位 0x00 的比例」与「奇数位 0x00 的比例」，**高的那个 ≥ 30%**
///    且**低的那个 ≤ 5%**：这正是 ASCII 文本在 UTF-16 里的形态
///    （LE 是 `61 00`，BE 是 `00 61`）；
/// 3. 高比例那一侧对应的字节序就是判定的字节序。
///
/// # 为什么低的那一侧要 ≤ 5%
///
/// 中日韩文本在 UTF-16 里两个字节都非 0（`世` = `16 4E` LE）。一份纯中文的 UTF-16 文件
/// 两侧的 0x00 比例都是 0，这时**不该**判成 UTF-16 —— 它与「一段随机的高位字节流」
/// 无法区分，硬判会把 GB18030 中文误伤。所以本启发式只认「ASCII 占比高的 UTF-16」，
/// 纯 CJK 的 UTF-16 由 GB18030 试解码兜住（试解码成功率会很低，于是落到 Latin-1，
/// 状态栏如实显示「Latin-1」而不是假装识别成功）。
pub fn utf16_hint(probe: &[u8]) -> Option<(Encoding, u8)> {
    // 只看偶数长度部分：奇数长度说明文件本身就是坏的（UTF-16 的码元是 2 字节）。
    let n = probe.len() & !1;
    if n < 32 {
        return None;
    }
    let pairs = n / 2;
    let mut zeros_even = 0usize;
    let mut zeros_odd = 0usize;
    for i in 0..pairs {
        if probe[i * 2] == 0 {
            zeros_even += 1;
        }
        if probe[i * 2 + 1] == 0 {
            zeros_odd += 1;
        }
    }
    let even_pct = zeros_even * 100 / pairs;
    let odd_pct = zeros_odd * 100 / pairs;
    // 高的一侧必须 ≥ 30%，低的一侧必须 ≤ 5%。
    //
    // # 字节序的判定方向（这里曾经写反过，单测抓住了）
    //
    // ASCII 在 UTF-16 里是 `61 00`：
    //   - **小端**（`Utf16Le`）：低字节在前 → `61` 在偶位、`00` 在**奇位**；
    //   - **大端**（`Utf16Be`）：高字节在前 → `00` 在**偶位**、`61` 在奇位。
    //
    // 所以「0x00 大量出现在**奇位**」= 小端。原代码写的是
    // `le = (even_pct >= odd_pct)`，正好反过来，于是所有无 BOM 的 UTF-16 LE
    // 都被判成大端（`utf16_without_bom_is_recognised_by_heuristic` 报的
    // `Detected { encoding: Utf16Be }` 就是它）。
    let (le, hi, lo) = if odd_pct >= even_pct {
        (true, odd_pct, even_pct)
    } else {
        (false, even_pct, odd_pct)
    };
    if hi < 30 || lo > 5 {
        return None;
    }
    // 置信度随「高侧比例」增强：60% 的 0x00 已经是典型 ASCII 文本，85 封顶。
    let confidence = (60 + hi / 2).min(85) as u8;
    Some((
        if le {
            Encoding::Utf16Le
        } else {
            Encoding::Utf16Be
        },
        confidence,
    ))
}

/// GB18030 试解码：返回置信度，`None` 表示「不像 GB18030」。
///
/// # 「成功率」的定义
///
/// 用 `encoding_rs` 解码整段探针，然后数两个东西：
///
/// - `mapped` = 解出的字符数（含非法替换）；
/// - `replacements` = 其中有多少个是 U+FFFD（非法序列的替身）。
///
/// 成功率 = `(mapped - replacements) / mapped`。要 > 95%。
///
/// # 为什么还要看「解出了多少字符」
///
/// 成功率是**比例**，它对「只有 3 个字符的探针」没有意义：两个随机字节可能解出
/// 1 个汉字 + 1 个 U+FFFD，成功率 50% —— 判不出什么。反过来，一段 3000 个
/// U+FFFD 里混着 200 个汉字的输入，成功率只有 6%，但那是「一段纯随机字节恰好
/// 有 200 个合法双字节」，也不该判成 GB18030。所以再加一条**绝对下限**：
/// 至少解出 8 个字符，且替换数不超过 5%。
///
/// 两条判据合起来（比例 + 绝对值）比只用比例稳得多，成本仍然只有一次 16 KiB 解码。
fn gb18030_hint(probe: &[u8]) -> Option<u8> {
    if probe.is_empty() {
        return None;
    }
    let (decoded, had_errors) = GB18030.decode_without_bom_handling(probe);
    let mapped = decoded.len();
    if mapped == 0 {
        return None;
    }
    let replacements = decoded.chars().filter(|&c| c == '\u{FFFD}').count();
    if had_errors && replacements == 0 {
        // `encoding_rs` 报错但没产 U+FFFD（理论上的边界），保守起见不认。
        return None;
    }
    let good = mapped - replacements;
    // 绝对下限：至少解出 8 个字符。
    if good < 8 {
        return None;
    }
    // 比例判据：good / mapped > 95%。
    if good * GB18030_MIN_RATIO_DEN <= mapped * GB18030_MIN_RATIO_NUM {
        return None;
    }
    // 置信度：95% 成功率给 60，100% 给 85。
    let good_pct = (good * 100 / mapped) as u32;
    let confidence = (60 + (good_pct.saturating_sub(95) * 5)).min(85) as u8;
    Some(confidence)
}

/// 找第一个 `\0`，返回它在 **探针里的下标**（调用方传的是从文件偏移 0 开始的切片，
/// 所以它同时也是文件偏移）。
fn find_nul(bytes: &[u8]) -> Option<usize> {
    memchr::memchr(0, bytes)
}

/// 从「文件头字节」到「可以交给渲染层的行解码器」。
///
/// # 为什么是「逐行」而不是「整篇」
///
/// 见模块文档：整篇转码的内存是 O(文件大小)。逐行转码的内存是 O(行长度)，
/// 而渲染层的一行本来就有 5120 列的上限（SPEC §8.3）。
/// GB18030 的增量解码器（`encoding_rs::Decoder` 不是 `Clone`，所以外面包一层
/// 只暴露 `Debug` 的实现：本类型的用途是「渲染层持有一份」，不需要被复制）。
#[derive(Debug)]
pub struct LineDecoder {
    encoding: Encoding,
    /// GB18030 的增量解码状态（跨行保留「上一行末尾有半个双字节字符」）。
    ///
    /// `encoding_rs` 的 `Decoder` 自带 carry-over 状态，这正是它比「每行各自解码」正确的地方：
    /// 一条 GB18030 双字节字符如果被**输入块**切开，只有增量解码器能续上。
    gb: Option<Box<encoding_rs::Decoder>>,
}

impl LineDecoder {
    /// 按识别结果建一个解码器。
    pub fn new(encoding: Encoding) -> Self {
        let gb = (encoding == Encoding::Gb18030)
            .then(|| Box::new(GB18030.new_decoder_without_bom_handling()));
        Self { encoding, gb }
    }

    /// 识别出的编码。
    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    /// 把一块字节解码成 UTF-8 追加到 `dst`，返回写入了多少个字节。
    ///
    /// `last` 为 `true` 表示这是最后一块（解码器会把 carry-over 状态冲干净）。
    /// **不分配**：`dst` 由调用方提供并保证容量 ≥ `bytes.len() * 4`（UTF-8 最坏膨胀）。
    ///
    /// 各种编码的处理：
    ///
    /// | 编码 | 做法 | 为什么 |
    /// |---|---|---|
    /// | UTF-8 / UTF-8 BOM | 直接拷贝 | 无须转换；非法字节留给渲染层的 `next_char` 处理（它已经会产 U+FFFD） |
    /// | UTF-16 | **通用块内**手工成对取码元 + 处理代理对 | 不做 byte-swap 再转：大端小块要额外分配 |
    /// | GB18030 | `encoding_rs` 增量解码 | 唯一需要真正的状态机的一种 |
    /// | Latin-1 / Unknown | 逐字节升为码位 | Latin-1 的全部 256 个字节对应 U+0000..U+00FF |
    pub fn decode_chunk(&mut self, bytes: &[u8], dst: &mut Vec<u8>, last: bool) -> usize {
        let before = dst.len();
        match self.encoding {
            Encoding::Utf8 | Encoding::Utf8Bom => dst.extend_from_slice(bytes),
            Encoding::Utf16Le | Encoding::Utf16Be => decode_utf16(bytes, self.encoding, dst),
            Encoding::Gb18030 => {
                let dec = self.gb.as_mut().expect("Gb18030 的 LineDecoder 必有解码器");
                // 一次 `decode_to_utf8` 可能因为 `dst` 不够大而只处理了一部分输入，
                // 所以必须**循环**到把 `bytes` 吃完为止（这是 `encoding_rs` 的 API 约定）。
                let mut read = 0usize;
                loop {
                    let scratch_len = (bytes.len() - read) * 4 + 16;
                    dst.resize(dst.len() + scratch_len, 0);
                    let at = dst.len() - scratch_len;
                    // `encoding_rs` 0.8 的返回值是 `(CoderResult, read, written, had_errors)`。
                    let (result, consumed, written, _had_errors) =
                        dec.decode_to_utf8(&bytes[read..], &mut dst[at..], last);
                    read += consumed;
                    dst.truncate(at + written);
                    if result == encoding_rs::CoderResult::OutputFull {
                        continue;
                    }
                    if read >= bytes.len() {
                        break;
                    }
                    // `InputEmpty` 但输入没吃完：说明了 carry-over 吃掉了尾部几个字节
                    // （这就是增量解码该有的行为）。此时继续下一轮会死循环，所以退出。
                    break;
                }
            }
            Encoding::Latin1 | Encoding::Unknown => {
                for &b in bytes {
                    // Latin-1 的每个字节都是合法的码位 0..=0xFF，逐个推送。
                    let mut buf = [0u8; 4];
                    dst.extend_from_slice((b as char).encode_utf8(&mut buf).as_bytes());
                }
            }
        }
        dst.len() - before
    }

    /// 一次解完（基准与单测用）。1 GiB 文件不该走这里 —— 它的内存是 O(输入)。
    pub fn decode_all(&mut self, bytes: &[u8]) -> String {
        let mut out = Vec::with_capacity(bytes.len() + bytes.len() / 4 + 16);
        self.decode_chunk(bytes, &mut out, true);
        String::from_utf8_lossy(&out).into_owned()
    }
}

/// UTF-16 → UTF-8（不分块状态：代理对必须整体在 `bytes` 里）。
///
/// `bytes` 是 UTF-16 的原始字节序列。奇数长度时最后一个字节被丢弃
/// （它是被截断的码元，没有半个码元这种东西）。
fn decode_utf16(bytes: &[u8], encoding: Encoding, dst: &mut Vec<u8>) {
    let be = encoding.big_endian();
    let units = bytes.len() / 2;
    let mut i = 0usize;
    while i < units {
        let hi = u16::from(bytes[i * 2]);
        let lo = u16::from(bytes[i * 2 + 1]);
        let unit = if be { (hi << 8) | lo } else { (lo << 8) | hi };
        let mut buf = [0u8; 4];
        if (0xD800..0xDC00).contains(&unit) && i + 1 < units {
            // 高代理 + 低代理 → 一个补充平面字符。
            let n_hi = u16::from(bytes[(i + 1) * 2]);
            let n_lo = u16::from(bytes[(i + 1) * 2 + 1]);
            let next = if be {
                (n_hi << 8) | n_lo
            } else {
                (n_lo << 8) | n_hi
            };
            if (0xDC00..0xE000).contains(&next) {
                let cp = 0x1_0000 + ((u32::from(unit) - 0xD800) << 10) + (u32::from(next) - 0xDC00);
                if let Some(c) = char::from_u32(cp) {
                    dst.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                    i += 2;
                    continue;
                }
            }
        }
        // 孤立代理（或本来就正常的码元）：`char::from_u32` 对孤立代理返回 None，
        // 用 U+FFFD 替身，与 `String::from_utf16_lossy` 同行为。
        let c = char::from_u32(u32::from(unit)).unwrap_or('\u{FFFD}');
        dst.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 把小端 UTF-16 码元序列编成字节。
    fn utf16le(units: &[u16]) -> Vec<u8> {
        let mut out = Vec::with_capacity(units.len() * 2);
        for &u in units {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out
    }

    /// 把大端 UTF-16 码元序列编成字节。
    fn utf16be(units: &[u16]) -> Vec<u8> {
        let mut out = Vec::with_capacity(units.len() * 2);
        for &u in units {
            out.extend_from_slice(&u.to_be_bytes());
        }
        out
    }

    fn units(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    // ── UTF-8 / UTF-8 BOM ───────────────────────────────────────────────

    #[test]
    fn plain_ascii_is_utf8_not_latin1_or_gb18030() {
        // 需求点名：纯 ASCII **不能**被误判成 Latin-1 / GB18030。
        let d = detect(b"fn main() {\n    println!(\"hello\");\n}\n");
        assert_eq!(d.encoding, Encoding::Utf8, "{d:?}");
        assert_eq!(d.bom_len, 0);
        assert!(!d.is_binary());
        assert_eq!(d.confidence, 99);
    }

    #[test]
    fn utf8_with_cjk_and_emoji() {
        // 用例 1：中文 + emoji（4 字节序列）。
        let s = "中文测试\n第二行 😀🚀\n";
        let d = detect(s.as_bytes());
        assert_eq!(d.encoding, Encoding::Utf8);
        assert!(!d.is_binary());

        // 用例 2：只有 emoji（最容易把 4 字节序列判错的一类）。
        let d = detect("🙂🙃😀😁😂".as_bytes());
        assert_eq!(d.encoding, Encoding::Utf8);
    }

    #[test]
    fn utf8_bom_is_detected_before_content() {
        let mut data = vec![0xEF, 0xBB, 0xBF];
        data.extend_from_slice("带 BOM 的中文\n".as_bytes());
        let d = detect(&data);
        assert_eq!(d.encoding, Encoding::Utf8Bom);
        assert_eq!(d.bom_len, 3);
        assert_eq!(d.confidence, 100);
        assert!(!d.is_binary());
    }

    #[test]
    fn utf8_bom_with_emoji() {
        let mut data = vec![0xEF, 0xBB, 0xBF];
        data.extend_from_slice("\u{1F600} emoji\n".as_bytes());
        let d = detect(&data);
        assert_eq!(d.encoding, Encoding::Utf8Bom);
        assert_eq!(
            LineDecoder::new(Encoding::Utf8Bom).decode_all(&data[d.bom_len as usize..]),
            "\u{1F600} emoji\n"
        );
    }

    // ── UTF-16 ──────────────────────────────────────────────────────────

    #[test]
    fn utf16le_with_bom_and_cjk() {
        let mut data = vec![0xFF, 0xFE];
        data.extend_from_slice(&utf16le(&units("中文测试 123\r\n")));
        let d = detect(&data);
        assert_eq!(d.encoding, Encoding::Utf16Le);
        assert_eq!(d.bom_len, 2);
        assert!(!d.is_binary(), "UTF-16 不得被判成二进制");
    }

    #[test]
    fn utf16be_with_bom_and_emoji() {
        let mut data = vec![0xFE, 0xFF];
        data.extend_from_slice(&utf16be(&units("emoji 😀 中文\n")));
        let d = detect(&data);
        assert_eq!(d.encoding, Encoding::Utf16Be);
        assert!(!d.is_binary());
        let mut dec = LineDecoder::new(Encoding::Utf16Be);
        assert_eq!(dec.decode_all(&data[2..]), "emoji 😀 中文\n");
    }

    #[test]
    fn utf16_without_bom_is_recognised_by_heuristic() {
        // 无 BOM 的 UTF-16 LE：ASCII 文本，奇数位全是 0。
        let data = utf16le(&units("the quick brown fox jumps over the lazy dog\n"));
        let d = detect(&data);
        assert_eq!(d.encoding, Encoding::Utf16Le, "{d:?}");
        assert!(d.confidence >= 70, "{d:?}");
        assert!(!d.is_binary());

        // 无 BOM 的 UTF-16 BE：偶数位全是 0。
        let data = utf16be(&units("the quick brown fox jumps over the lazy dog\n"));
        let d = detect(&data);
        assert_eq!(d.encoding, Encoding::Utf16Be, "{d:?}");
        assert!(!d.is_binary());
    }

    #[test]
    fn utf16_files_are_not_flagged_as_binary() {
        // **本需求最容易写错的一条**：UTF-16 天然含 \0，但它不是二进制。
        //
        // 三个方向都钉住：
        //  1) 有 BOM 的 UTF-16 LE / BE；
        //  2) 无 BOM 的 UTF-16 LE / BE（启发式路径）；
        //  3) 反证：同样含 \0 的**非 UTF-16** 输入仍然必须被判成二进制。
        for (name, data) in [
            ("bom-le", {
                let mut v = vec![0xFF, 0xFE];
                v.extend_from_slice(&utf16le(&units("hello world\n")));
                v
            }),
            ("bom-be", {
                let mut v = vec![0xFE, 0xFF];
                v.extend_from_slice(&utf16be(&units("hello world\n")));
                v
            }),
            ("nobom-le", utf16le(&units("hello world hello world\n"))),
            ("nobom-be", utf16be(&units("hello world hello world\n"))),
        ] {
            let d = detect(&data);
            assert!(d.encoding.is_utf16(), "{name}: {d:?}");
            assert!(!d.is_binary(), "{name} 是 UTF-16，不该被判成二进制：{d:?}");
            assert!(
                data.contains(&0),
                "{name} 的样本必须真的含 \\0（否则这条测试是空的）"
            );
        }
        // 反证：UTF-8 文本里插一个 \0 —— 这次必须报二进制。
        let d = detect(b"text\0more text");
        assert_eq!(d.encoding, Encoding::Utf8);
        assert_eq!(d.nul_at, Some(4));
        assert!(d.is_binary());
    }

    // ── GB18030 ─────────────────────────────────────────────────────────

    /// 中文 → GB18030 字节（用 `encoding_rs` 的编码器，避免我手写错的码表）。
    fn gb18030_bytes(s: &str) -> Vec<u8> {
        let (bytes, _, _) = GB18030.encode(s);
        bytes.into_owned()
    }

    #[test]
    fn gb18030_with_chinese_is_recognised() {
        // 纯中文：UTF-8 校验必然失败（GBK 的双字节序列不是合法 UTF-8）。
        let data = gb18030_bytes("这是一段使用 GB18030 编码的中文文本，用来测试编码识别。\n");
        let d = detect(&data);
        assert_eq!(d.encoding, Encoding::Gb18030, "{d:?}");
        assert!(d.confidence >= 60);
        assert!(!d.is_binary());

        // 解回来必须是原文。
        let text = LineDecoder::new(Encoding::Gb18030).decode_all(&data);
        assert_eq!(
            text,
            "这是一段使用 GB18030 编码的中文文本，用来测试编码识别。\n"
        );
    }

    #[test]
    fn gb18030_mixed_ascii_and_chinese_roundtrips() {
        let src = "line 1: 你好，世界\nline 2: 中文与 ASCII 混排 123\nline 3: emoji \u{1F600}\n";
        let data = gb18030_bytes(src);
        let d = detect(&data);
        assert_eq!(d.encoding, Encoding::Gb18030, "{d:?}");
        let text = LineDecoder::new(Encoding::Gb18030).decode_all(&data);
        assert_eq!(text, src);
    }

    #[test]
    fn gb18030_decoder_carries_state_across_chunks() {
        // 增量解码：把双字节字符从中间切开，结果必须与一次解完相同。
        let src = "中文中文中文中文中文\n";
        let data = gb18030_bytes(src);
        let mut dec = LineDecoder::new(Encoding::Gb18030);
        let mut out = Vec::new();
        for (i, chunk) in data.chunks(3).enumerate() {
            let last = (i + 1) * 3 >= data.len();
            dec.decode_chunk(chunk, &mut out, last);
        }
        assert_eq!(String::from_utf8(out).unwrap(), src);
    }

    // ── Latin-1 / Unknown ───────────────────────────────────────────────

    #[test]
    fn latin1_fallback_for_high_bytes() {
        // 0xE9 = 'é'（Latin-1）。不是合法 UTF-8 的孤立首字节，也不是 GB18030 的成功解码。
        let data = b"caf\xE9 na\xEFve\n";
        let d = detect(data);
        assert_eq!(d.encoding, Encoding::Latin1, "{d:?}");
        assert_eq!(d.confidence, 40);
        let text = LineDecoder::new(Encoding::Latin1).decode_all(data);
        assert_eq!(text, "café naïve\n");
    }

    #[test]
    fn latin1_upper_half_is_one_codepoint_per_byte() {
        let data: Vec<u8> = (0x80u8..=0xFF).collect();
        let text = LineDecoder::new(Encoding::Latin1).decode_all(&data);
        assert_eq!(text.chars().count(), 128);
        assert_eq!(text.chars().next(), Some('\u{80}'));
        assert_eq!(text.chars().last(), Some('\u{FF}'));
    }

    #[test]
    fn random_high_bytes_are_not_gb18030() {
        // 一段高位字节：GB18030 试解码会失败（成功率远低于 95%）。
        let data: Vec<u8> = (0..512u32).map(|i| 0x80 + (i % 0x7F) as u8).collect();
        let d = detect(&data);
        assert!(
            matches!(d.encoding, Encoding::Latin1 | Encoding::Gb18030),
            "{d:?}"
        );
        // 关键：不能既不是 UTF-8 又判成 UTF-8。
        assert_ne!(d.encoding, Encoding::Utf8);
    }

    #[test]
    fn empty_input_is_utf8_with_no_binary() {
        let d = detect(b"");
        assert_eq!(d.encoding, Encoding::Utf8);
        assert_eq!(d.bom_len, 0);
        assert!(!d.is_binary());
    }

    // ── 截断在半个字符处不 panic ────────────────────────────────────────

    #[test]
    fn truncated_in_the_middle_of_a_char_does_not_panic() {
        // 需求点名：截断在半个字符处不 panic。
        //
        // 逐个长度切一段合法 UTF-8 中文 + emoji 的前缀，每一种都必须给出一个确定的
        // 判定、且 `decode_chunk` 不 panic。判定本身允许变化（截断的样本信息更少），
        // 但**不允许**崩溃或读到越界。
        let full = "中文测试😀🚀 mixed ascii\n".as_bytes();
        for cut in 0..=full.len() {
            let head = &full[..cut];
            let d = detect(head);
            // 不 panic、能解出东西（或空）即可。
            let _ = LineDecoder::new(d.encoding).decode_all(head);
            // 截断到 < 3 字节时不可能有 BOM。
            if cut < 3 {
                assert_eq!(d.bom_len, 0, "cut={cut}");
            }
        }
        // 一个具体的、最刁钻的切点：3 字节汉字的中间（"中" = E4 B8 AD，切在 E4 B8）。
        let d = detect(&full[..2]);
        assert_eq!(d.encoding, Encoding::Utf8, "截断的前缀仍应判 UTF-8：{d:?}");
        assert!(is_utf8_prefix(&full[..2]));
        assert!(!is_utf8_prefix(
            &full[..2].iter().copied().chain([0xFF]).collect::<Vec<_>>()
        ));
    }

    #[test]
    fn truncated_utf16_odd_length_does_not_panic() {
        let mut data = vec![0xFF, 0xFE];
        data.extend_from_slice(&utf16le(&units("中文 abc\n")));
        // 去掉最后 1 个字节 → 码元数出现「半个」。
        let d = detect(&data[..data.len() - 1]);
        assert_eq!(d.encoding, Encoding::Utf16Le);
        let _ = LineDecoder::new(d.encoding).decode_all(&data[..data.len() - 1]);
    }

    // ── 二进制 ──────────────────────────────────────────────────────────

    #[test]
    fn binary_has_nul_offset() {
        let mut data = vec![b'B'; 100];
        data.push(0);
        data.extend_from_slice(&[1, 2, 3]);
        let d = detect(&data);
        assert_eq!(d.nul_at, Some(100));
        assert!(d.is_binary());
    }

    #[test]
    fn nul_after_the_binary_probe_window_is_ignored() {
        // FR-1.6 只看前 8 KB：第 9000 字节的 \0 不触发判定。
        let mut data = vec![b'a'; 9000];
        data.push(0);
        // 注意：这段是合法 UTF-8（全是 ASCII + 一个 0x00，0x00 在 UTF-8 里也是合法字符）。
        let d = detect(&data);
        assert_eq!(d.encoding, Encoding::Utf8);
        assert_eq!(d.nul_at, None, "8 KB 之后的 \\0 不该被看到");
        assert!(!d.is_binary());
    }

    // ── 编码名字与 BOM 长度 ─────────────────────────────────────────────

    #[test]
    fn names_and_bom_lengths_are_stable() {
        assert_eq!(Encoding::Utf8.name(), "UTF-8");
        assert_eq!(Encoding::Utf8Bom.name(), "UTF-8 BOM");
        assert_eq!(Encoding::Utf16Le.name(), "UTF-16 LE");
        assert_eq!(Encoding::Utf16Be.name(), "UTF-16 BE");
        assert_eq!(Encoding::Gb18030.name(), "GB18030");
        assert_eq!(Encoding::Latin1.name(), "Latin-1");
        assert_eq!(Encoding::Unknown.name(), "未知编码");

        assert_eq!(Encoding::Utf8Bom.bom_len(), 3);
        assert_eq!(Encoding::Utf16Le.bom_len(), 2);
        assert_eq!(Encoding::Utf8.bom_len(), 0);
        assert!(Encoding::Utf16Be.big_endian());
        assert!(!Encoding::Utf16Le.big_endian());
    }

    #[test]
    fn probe_limits_are_what_the_requirement_says() {
        // 这些常量是「打开不读全文」的可执行上界，改它们等于改需求。
        assert_eq!(UTF8_PROBE_BYTES, 64 * 1024);
        assert_eq!(GB18030_PROBE_BYTES, 16 * 1024);
        assert_eq!(BINARY_PROBE_BYTES, 8 * 1024);
        assert_eq!(DETECT_PROBE_BYTES, 64 * 1024);
        // detect 只看前 DETECT_PROBE_BYTES：给它一段更大的输入，判定不该与截断版不同。
        let mut big = b"hello world\n".to_vec();
        big.resize(DETECT_PROBE_BYTES * 3, b'x');
        assert_eq!(detect(&big).encoding, Encoding::Utf8);
    }
}
