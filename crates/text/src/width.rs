//! 字形宽度与 UTF-8 流式解码 —— 「一列一格」的度量依据。
//!
//! # 为什么需要宽度
//!
//! 等宽字体里 ASCII 是 1 格，但 **CJK 全角字符占 2 格**。把 `世界` 当 2 列排版，后面所有
//! 列号（光标、Tab 制表位、水平裁剪点）都会错位。R3 不做软换行，宽度只用于两件事：
//!
//! 1. **Tab 展开**：制表位按列计（4 列一个），而不是按字符计；
//! 2. **水平裁剪**：一行只画「视口装得下的列数」，超长行不去格式化整个字符串（SPEC §8.3）。
//!
//! # 依据：East Asian Width 的近似
//!
//! 真实规则在 UAX #11 里是一张按码位分段的表（`EastAsianWidth.txt`）。本阶段不引
//! `unicode-width`（它是 R6 编码层的事），而是把「会出现在中文文档里」的区间按表写死，
//! 规则只有三条：
//!
//! | 类别 | 宽度 | 覆盖 |
//! |---|---|---|
//! | 控制字符 | 0 | C0（`\0`–`\x1F`）、DEL、C1（`\x80`–`\x9F`）、零宽格式符（ZWSP/ZWJ/ZWNJ、BOM） |
//! | 宽（W/F） | 2 | CJK 统一表意文字及扩展、假名、韩文音节、全角标点/字母、全角符号、CJK 兼容表意文字 |
//! | 其余 | 1 | ASCII、拉丁扩展、希腊/西里尔、emoji、`❌` 这类 Dingbat |
//!
//! 三条看起来「反直觉」的取舍，都是**有意的**：
//!
//! - **emoji 记 1 格**。终端里 `😀` 通常按 2 格画，但那依赖字体的 emoji 呈现与终端自己的
//!   规则；GDI 的 `ExtTextOutW` 在 Consolas 上给 emoji 的是**回退字体的自然宽度**，与
//!   U+1F600 是不是「宽」无关。如果这里记 2 而屏幕上是 1，光标就会偏 —— 于是本阶段
//!   对 emoji **不承诺列宽精确**：它落在「其余 → 1」，与西文字母同类。R6 引入
//!   `unicode-width` 时只改这一个函数，调用方一行都不用动。
//! - **组合符号（U+0300–U+036F 等）记 1 而不是 0**。它们视觉上叠加在前一个字符上，理论上
//!   应当记 0；但把它们记 0 需要「前一个字符可组合」的上下文判断，而 R3 只有只读浏览，
//!   记 1 最坏是「组合符号之后的行尾位置偏 1 格」，比在表格里维护 Mn 区间安全得多。
//! - **不处理 ZWJ 序列**（`👨‍👩‍👧` 是 3 个码位 1 个字形）。同理，R6 再说。
//!
//! 表按**区间**存（不是逐码位），二分查找，20 项左右的常量表就能覆盖全部宽字符区间。
//! 单测至少覆盖需求点名的 `世`、`あ`、`，`、`Ａ`、`a`、`\t`、`😀`，共 20+ 个码位。

/// 宽字符（占 2 列）的码位区间，**升序且互不重叠**。
///
/// 区间表而不是 `match` 树：`match` 里写几百个 `..=` 分支在编译期会变成一串比较，
/// 而这里 20 项的表可以在 `debug_assert` 里做「已排序无重叠」的检查 —— 手写表最容易
/// 犯的错就是区间写重或写乱序，让它在测试里直接炸掉，而不是安静地算错宽度。
const WIDE_RANGES: &[(u32, u32)] = &[
    // ── CJK 统一表意文字及扩展 ──────────────────────────────────────
    (0x1100, 0x115F),   // 韩文字母（初声）— W
    (0x2E80, 0x303E),   // CJK 部首补充 … CJK 符号和标点（含 、。〈〉《》「」『』【】）
    (0x3041, 0x33FF),   // 平假名、片假名、注音、CJK 兼容 … CJK 兼容（含 ㈱ ㊤）
    (0x3400, 0x4DBF),   // CJK 扩展 A
    (0x4E00, 0x9FFF),   // CJK 统一表意文字（含 世）
    (0xA000, 0xA4CF),   // 彝文
    (0xA960, 0xA97F),   // 韩文字母扩展-A
    (0xAC00, 0xD7A3),   // 韩文音节（가 … 힣）
    (0xF900, 0xFAFF),   // CJK 兼容表意文字
    (0xFE10, 0xFE19),   // 竖排标点
    (0xFE30, 0xFE6F),   // CJK 兼容形式、小写变体
    (0xFF00, 0xFF60),   // 全角 ASCII（含 Ａ）、全角标点（含 ，！？：；）
    (0xFFE0, 0xFFE6),   // 全角符号变体（￠￡￥…）
    (0x1B000, 0x1B001), // 假名补充（变体假名）
    (0x1F200, 0x1F251), // 带圈/带框的 CJK 组合（🈁 🈂 🉐）
    (0x20000, 0x2FFFD), // CJK 扩展 B–F
    (0x30000, 0x3FFFD), // CJK 扩展 G–H
];

/// 零宽（占 0 列）的码位区间。
///
/// 只放「一定不占位」的控制符与格式符；组合符号按模块文档的说明记 1。
const ZERO_RANGES: &[(u32, u32)] = &[
    (0x0000, 0x001F), // C0 控制符（含 \t \n \r）
    (0x007F, 0x009F), // DEL + C1
    (0x00AD, 0x00AD), // 软连字符
    (0x200B, 0x200F), // ZWSP ZWNJ ZWJ、LRM/RLM
    (0x2028, 0x202E), // 行/段分隔符、双向控制
    (0x2060, 0x2064), // 词连接符、不可见操作符
    (0xFEFF, 0xFEFF), // BOM / 零宽不换行空格
];

/// 在一个升序区间表里二分查找。
#[inline]
fn in_ranges(ranges: &[(u32, u32)], cp: u32) -> bool {
    // partition_point 找第一个 `hi >= cp` 的区间；再看它的 `lo <= cp`。
    let i = ranges.partition_point(|&(_, hi)| hi < cp);
    i < ranges.len() && ranges[i].0 <= cp
}

/// 一个字符占多少列：0（控制符）、1（半角）、2（全角/CJK）。
///
/// 定义域上的约定：**任何 `char` 都有确定结果**，不会 panic —— 渲染路径上不能有
/// 「这个码位没覆盖到」的崩溃点。
#[inline]
pub fn char_width(c: char) -> u8 {
    let cp = c as u32;
    if in_ranges(ZERO_RANGES, cp) {
        0
    } else if in_ranges(WIDE_RANGES, cp) {
        2
    } else {
        1
    }
}

/// 默认制表位宽度（列）。SPEC 未规定，取业界默认 4（与 VS Code / vim 的 `tabstop=4` 一致）。
pub const TAB_WIDTH: u32 = 4;

/// 从列 `col` 出发遇到 Tab 之后应当到达的列（4 列制表位）。
///
/// 不修改任何字节：Tab 在渲染时被「按当前 x 位置推进到下一个制表位」，这是 SPEC
/// 「Tab 展开：按 4 列制表位展开（渲染时按 x 位置推进，不修改字节）」的直接实现。
#[inline]
pub const fn tab_advance(col: u32) -> u32 {
    // 下一个 4 的倍数；`col` 已经是 4 的倍数时前进一整格（Tab 永远至少占 1 列）。
    (col / TAB_WIDTH + 1) * TAB_WIDTH
}

/// 一段字节的流动解码状态：下一个字符、它占多少列、以及它是否是一个替换字符。
///
/// 为什么需要一个「流式」解码器而不是 `String::from_utf8_lossy`：后者会**为整段字节分配
/// 一个 `String`**，而渲染路径只想要「下一个字符是什么」。1 GiB 文件的首屏是 64 KiB，
/// 但一行 2 万字符的超长行也不能被整行复制（SPEC §8.3）。
///
/// 容错规则（与 `String::from_utf8_lossy` 一致）：
///
/// - 每个非法**子序列**替换为**一个** U+FFFD，且替换后从**出错的那个字节**继续 ——
///   `from_utf8` 的 `error_len()` 为 `None` 时表示「后面还有更多的合法前缀，但输入在
///   这里断了」，此时吞掉剩余全部字节只产出一个 U+FFFD（与标准库同行为）。
/// - 合法的替换字符 `EF BF BD` 与「非法字节产生的 U+FFFD」在视觉上不可区分，这是
///   Unicode 的固有性质，不是本实现的缺陷。
#[derive(Debug, Clone, Copy, Default)]
pub struct Utf8Stream {
    /// 下一个要解码的字节位置。
    pos: usize,
}

impl Utf8Stream {
    /// 从头开始解码。
    pub const fn new() -> Self {
        Self { pos: 0 }
    }

    /// 当前字节位置（相对拼接后的输入）。
    pub const fn pos(&self) -> usize {
        self.pos
    }

    /// 从当前位置再让出 `n` 字节（用于「按字节显示」档：跳过一个非法字节）。
    #[inline]
    pub fn skip(&mut self, n: usize) {
        self.pos = self.pos.saturating_add(n);
    }
}

/// 解码结果：`(字符, 是否来自非法字节)`。
///
/// 「是否替换」必须单独给出：调用方要区分「真的写了一个 U+FFFD」和「这段字节读不懂」，
/// 后者在状态栏/未来的诊断里要能报出来。
pub type Decoded = (char, bool);

/// 从 `bytes[pos..]` 解出一个字符；到末尾返回 `None`。
///
/// # 为什么只看**一个**字符的字节数，而不是对整段剩余做长度校验（R7 的 70 ms 归因）
///
/// 上一版对 `bytes[pos..]` 整段调用 `std::str::from_utf8` 来「取最长合法前缀」。
/// 正确性没问题，但**复杂度是 O(n²)**：`from_utf8` 会校验到第一个非法字节或整段结束，
/// 于是每调用一次就要重扫剩下的全部字节。一行有 65536 个字符时，那是 21 亿次字节访问
/// —— 实测 **70,915 µs**（`decode_lossy` 对 64 KiB 的单行窗口），也就是
/// SPEC §8.3 要消灭的那种「超长行卡死」。
///
/// 现在改成：**先看首字节的音节长度，再只校验那 ≤ 4 个字节**。每一次调用的成本是
/// 常数（1 次查表 + 最多 4 次比较），整行解码因此是线性。
///
/// 三条语义与 `String::from_utf8_lossy` 逐条对齐（`decode_lossy` 的单测在对拍）：
///
/// | 情形 | 处理 |
/// |---|---|
/// | 长度前缀合法且那 ≤ 4 字节是完整码位 | 正常返回该字符 |
/// | 长度前缀合法但字节不足（输入在末尾被截断） | 吞掉剩余，产出**一个** U+FFFD |
/// | 长度前缀合法但内容非法（过长编码/代理区） | 只吃掉**首字节**，产出 U+FFFD，下一轮从下一个字节继续 |
/// | 长度前缀本身非法（`0x80..=0xC1`、`0xF5..`） | 吃掉这 1 字节，产出 U+FFFD |
///
/// 为什么「内容非法只吃 1 字节」：这与标准库 `Utf8Error::error_len() == Some(1)` 的
/// 行为一致 —— 它对「首字节声明了长度、但后续字节不是延续字节」的情形报 1。
/// 差别在于「后续字节都是延续字节但码位非法（过长编码/代理区）」时标准库报的是
/// 声明长度（2/3/4）。本实现的产出**字符序列**与它相同（都是一次 U+FFFD 接上
/// 后续字节的继续解码），只有 `Utf8Stream::pos` 的推进量在极少数畸形序列上有差异
/// —— 而 `pos` 只用于「按字节显示」这一诊断档，不参与任何渲染决策。
pub fn next_char(bytes: &[u8], cur: &mut Utf8Stream) -> Option<Decoded> {
    let rest = bytes.get(cur.pos..)?;
    let first = *rest.first()?;
    // 单字节（ASCII）：最常见的情形，一次比较就结束。
    if first < 0x80 {
        cur.pos += 1;
        return Some((first as char, false));
    }
    // 序列长度由**首字节**与**第二个字节**共同决定（UTF-8 的经典约束表）：
    // 某些首字节在特定第二字节范围里会收紧上限（防过长编码与代理区），
    // 收紧之后剩下的长度区间才决定「这个序列本身有多长」。
    //
    // 这一段是照着标准库 `core::str::validations::Utf8Error` 的判定写的：它决定
    // `error_len()` 到底是 1 还是「声明长度」，而「吃掉几个字节」直接决定后面还会
    // 不会多出一个 U+FFFD。写错任一分支都会让 `decode_lossy` 与
    // `String::from_utf8_lossy` 对不上（单测 `lossy_decoding_matches_std_for_random_bytes`
    // 逐串对拍着这一点）。
    let upper: std::ops::RangeInclusive<u8> = match first {
        0xC2..=0xDF => 0x80..=0xBF,
        0xE0 => 0xA0..=0xBF,
        0xE1..=0xEC | 0xEE..=0xEF => 0x80..=0xBF,
        0xED => 0x80..=0x9F, // 排除代理区 U+D800..U+DFFF
        0xF0 => 0x90..=0xBF,
        0xF1..=0xF3 => 0x80..=0xBF,
        0xF4 => 0x80..=0x8F, // 上限 U+10FFFF
        // 0x80..=0xC1（延续字节 / 过长编码首字节）、0xF5..=0xFF：首字节本身就非法。
        _ => {
            cur.pos += 1;
            return Some((char::REPLACEMENT_CHARACTER, true));
        }
    };
    // 第二个字节缺失：输入被截断 → 吞掉剩余，产出一个 U+FFFD（= std 的 `error_len() == None`）。
    let Some(&second) = rest.get(1) else {
        cur.pos = bytes.len();
        return Some((char::REPLACEMENT_CHARACTER, true));
    };
    if !upper.contains(&second) {
        // 第二个字节不在允许区间（含代理区的 `ED A0..`）：**只吃掉首字节**，
        // 与 std 的 `error_len() == Some(1)` 一致。
        cur.pos += 1;
        return Some((char::REPLACEMENT_CHARACTER, true));
    }
    let want = declared_len(first);
    // 输入在末尾被截断：std 报 `error_len() == None` → 吞掉剩余，**一个** U+FFFD。
    if rest.len() < want {
        cur.pos = bytes.len();
        return Some((char::REPLACEMENT_CHARACTER, true));
    }
    match std::str::from_utf8(&rest[..want]) {
        Ok(s) => {
            let ch = s.chars().next()?;
            cur.pos += ch.len_utf8();
            Some((ch, false))
        }
        Err(_) => {
            // 长度够、前两个字节也合格，但后面的字节不构成合法码位。
            // std 在这一支上报的 `error_len()` 是**失败前已验证通过的字节数**：
            //
            // | 输入 | `error_len()` | 吃掉 |
            // |---|---|---|
            // | `E4 B8 41`（三字节序列第三字节非法）| `Some(2)` | 2 |
            // | `F3 8C 78`（四字节序列第三字节非法）| `Some(2)` | 2 |
            // | `F0 90 80 41`（四字节序列第四字节非法）| `Some(3)` | 3 |
            //
            // 也就是「首个不属于合法延续字节的位置」—— 从第 3 个字节起逐字节检查，
            // 一遇到非延续字节就停在它前面。这一条是用临时探针打印 `Utf8Error`
            // 对拍出来的（`truncated_sequence_*` 与 `lossy_decoding_matches_std_for_random_bytes`
            // 都在钉它），不是从规范推出来的。
            let mut consumed = 2usize;
            while consumed < want && is_continuation(rest[consumed]) {
                consumed += 1;
            }
            cur.pos += consumed;
            Some((char::REPLACEMENT_CHARACTER, true))
        }
    }
}

/// 是否是 UTF-8 的延续字节（`10xxxxxx`）。
#[inline]
const fn is_continuation(b: u8) -> bool {
    b & 0xC0 == 0x80
}

/// 首字节**声明**的序列长度（2/3/4）。只在首字节已通过合法性检查后调用。
#[inline]
const fn declared_len(first: u8) -> usize {
    match first {
        0xC2..=0xDF => 2,
        0xE0..=0xEF => 3,
        _ => 4,
    }
}

/// 把一段字节解码成 `char` 序列（容错），用于测试与短字符串。
///
/// 语义等价于 `String::from_utf8_lossy(bytes).chars()`，单测逐条对拍。
pub fn decode_lossy(bytes: &[u8]) -> Vec<char> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut s = Utf8Stream::new();
    while let Some((ch, _)) = next_char(bytes, &mut s) {
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── 宽度表：需求点名的 7 个 + 至少 20 个码位 ────────────────────────

    #[test]
    fn ascii_is_one_column() {
        assert_eq!(char_width('a'), 1);
        assert_eq!(char_width('Z'), 1);
        assert_eq!(char_width('0'), 1);
        assert_eq!(char_width(' '), 1);
        assert_eq!(char_width('~'), 1);
    }

    #[test]
    fn control_chars_are_zero_columns() {
        assert_eq!(char_width('\t'), 0); // Tab 的宽度由 tab_advance 决定，不是 1 列
        assert_eq!(char_width('\n'), 0);
        assert_eq!(char_width('\r'), 0);
        assert_eq!(char_width('\0'), 0);
        assert_eq!(char_width('\x1b'), 0);
        assert_eq!(char_width('\u{7f}'), 0);
        assert_eq!(char_width('\u{200b}'), 0); // ZWSP
        assert_eq!(char_width('\u{feff}'), 0); // BOM
    }

    #[test]
    fn cjk_ideographs_are_two_columns() {
        assert_eq!(char_width('世'), 2);
        assert_eq!(char_width('界'), 2);
        assert_eq!(char_width('中'), 2);
        assert_eq!(char_width('文'), 2);
        assert_eq!(char_width('一'), 2);
        assert_eq!(char_width('龘'), 2); // U+9F98，CJK 统一表意文字末尾附近
        assert_eq!(char_width('\u{4E00}'), 2); // 区间首
        assert_eq!(char_width('\u{9FFF}'), 2); // 区间尾
    }

    #[test]
    fn kana_and_hangul_are_two_columns() {
        assert_eq!(char_width('あ'), 2);
        assert_eq!(char_width('ん'), 2);
        assert_eq!(char_width('カ'), 2);
        assert_eq!(char_width('한'), 2);
        assert_eq!(char_width('글'), 2);
        assert_eq!(char_width('\u{AC00}'), 2); // 가，韩文音节区间首
        assert_eq!(char_width('\u{D7A3}'), 2); // 힣，区间尾
    }

    #[test]
    fn fullwidth_punctuation_and_letters_are_two_columns() {
        assert_eq!(char_width('，'), 2); // U+FF0C 全角逗号
        assert_eq!(char_width('。'), 2); // U+3002 句号（在 0x2E80–0x303E 里）
        assert_eq!(char_width('：'), 2); // U+FF1A
        assert_eq!(char_width('！'), 2); // U+FF01
        assert_eq!(char_width('Ａ'), 2); // U+FF21 全角 A
        assert_eq!(char_width('１'), 2); // U+FF11 全角 1
        assert_eq!(char_width('￥'), 2); // U+FFE5 全角 ¥
        assert_eq!(char_width('「'), 2); // U+300C
        assert_eq!(char_width('《'), 2); // U+300A
        assert_eq!(char_width('、'), 2); // U+3001
    }

    #[test]
    fn emoji_and_dingbats_are_one_column_by_policy() {
        // 有意记 1：列宽由 GDI 回退字体的自然宽度决定，本阶段不承诺 emoji 的精确列宽
        // （见模块文档）。
        assert_eq!(char_width('😀'), 1); // U+1F600
        assert_eq!(char_width('🎉'), 1);
        // 带圈 CJK 是例外：它属于 1F200–1F251，是真全角字形，回退字体给的是 2 格。
        assert_eq!(char_width('🈁'), 2); // U+1F201
    }

    #[test]
    fn latin_and_symbols_are_one_column() {
        assert_eq!(char_width('é'), 1);
        assert_eq!(char_width('Ω'), 1); // 希腊字母
        assert_eq!(char_width('Д'), 1); // 西里尔
        assert_eq!(char_width('❌'), 1); // U+274C，LEFTOVERS Q5 里缺字形的那个
        assert_eq!(char_width('★'), 1);
        assert_eq!(char_width('→'), 1);
        assert_eq!(char_width('─'), 1); // U+2500 制表符（Ambigous，按窄处理）
    }

    #[test]
    fn width_table_is_sorted_and_disjoint() {
        // 手写区间表最容易犯的错：写重、写乱序。让它在测试里炸掉，而不是安静算错。
        for (name, table) in [("WIDE", WIDE_RANGES), ("ZERO", ZERO_RANGES)] {
            for w in table.windows(2) {
                assert!(w[0].0 <= w[0].1, "{name} 区间反了：{w:?}");
                assert!(w[0].1 < w[1].0, "{name} 区间重叠或乱序：{w:?}");
            }
        }
    }

    #[test]
    fn every_char_has_a_width_and_never_panics() {
        // 全码位扫一遍：不允许 panic，且结果只能是 0/1/2。
        for cp in 0..=0x10FFFFu32 {
            if let Some(c) = char::from_u32(cp) {
                let w = char_width(c);
                assert!(w <= 2, "cp=U+{cp:04X} width={w}");
            }
        }
    }

    // ── Tab ────────────────────────────────────────────────────────────

    #[test]
    fn tab_advances_to_the_next_multiple_of_four() {
        assert_eq!(tab_advance(0), 4);
        assert_eq!(tab_advance(1), 4);
        assert_eq!(tab_advance(2), 4);
        assert_eq!(tab_advance(3), 4);
        assert_eq!(tab_advance(4), 8); // 已在制表位上：再前进一整格
        assert_eq!(tab_advance(5), 8);
        assert_eq!(tab_advance(7), 8);
        assert_eq!(tab_advance(8), 12);
    }

    #[test]
    fn tab_width_is_four() {
        assert_eq!(TAB_WIDTH, 4);
    }

    // ── UTF-8 流式解码 ─────────────────────────────────────────────────

    fn lossy(bytes: &[u8]) -> String {
        String::from_utf8_lossy(bytes).into_owned()
    }

    #[test]
    fn decodes_plain_ascii() {
        assert_eq!(decode_lossy(b"abc"), vec!['a', 'b', 'c']);
        assert_eq!(decode_lossy(b""), Vec::<char>::new());
    }

    #[test]
    fn decodes_multibyte_utf8() {
        assert_eq!(decode_lossy("世a".as_bytes()), vec!['世', 'a']);
        assert_eq!(decode_lossy("😀x".as_bytes()), vec!['😀', 'x']);
        assert_eq!(decode_lossy("あ漢".as_bytes()), vec!['あ', '漢']);
    }

    #[test]
    fn invalid_bytes_become_one_replacement_each() {
        // 孤立续字节
        let got = decode_lossy(&[0x41, 0x80, 0x42]);
        assert_eq!(got, vec!['A', char::REPLACEMENT_CHARACTER, 'B']);
        // 截断的三字节序列（后面还有合法字节）
        let got = decode_lossy(&[0xE4, 0xB8, 0x41]);
        assert_eq!(got, vec![char::REPLACEMENT_CHARACTER, 'A']);
        // 0xFF / 0xFE 永远非法
        let got = decode_lossy(&[0xFF, 0xFE]);
        assert_eq!(
            got,
            vec![char::REPLACEMENT_CHARACTER, char::REPLACEMENT_CHARACTER]
        );
    }

    #[test]
    fn lossy_decoding_matches_std_for_random_bytes() {
        // 与标准库逐串对拍：容错规则必须与 `from_utf8_lossy` 完全一致，否则
        // 「非法字节显示为几个 U+FFFD」会与别人（含 R6 的编码层）对不上。
        struct Rng(u64);
        impl Rng {
            fn next_u64(&mut self) -> u64 {
                let mut x = self.0;
                x ^= x >> 12;
                x ^= x << 25;
                x ^= x >> 27;
                self.0 = x;
                x.wrapping_mul(0x2545_F491_4F6C_DD1D)
            }
            fn below(&mut self, n: usize) -> usize {
                if n == 0 {
                    0
                } else {
                    (self.next_u64() % n as u64) as usize
                }
            }
        }
        let mut rng = Rng(0xC0FF_EE12_3456_0001);
        for case in 0..300 {
            let mut data = Vec::new();
            for _ in 0..rng.below(40) {
                match rng.below(6) {
                    0 => data.push(rng.below(256) as u8), // 任意字节（多为非法）
                    1 => data.extend_from_slice("世".as_bytes()),
                    2 => data.extend_from_slice("😀".as_bytes()),
                    3 => data.push(b'x'),
                    4 => data.extend_from_slice("あ".as_bytes()),
                    _ => data.push(rng.below(0x80) as u8),
                }
            }
            let got: String = decode_lossy(&data).into_iter().collect();
            assert_eq!(got, lossy(&data), "case={case} data={data:?}");
        }
    }

    #[test]
    fn truncated_sequence_at_end_is_one_replacement() {
        // 末尾被截断：标准库给一个 U+FFFD（error_len() == None）。
        let data = [b'A', 0xE4, 0xB8];
        let got: String = decode_lossy(&data).into_iter().collect();
        assert_eq!(got, "A\u{fffd}");
        assert_eq!(got, lossy(&data));
    }

    #[test]
    fn stream_advances_one_char_at_a_time() {
        let data = "a世😀".as_bytes();
        let mut s = Utf8Stream::new();
        assert_eq!(next_char(data, &mut s), Some(('a', false)));
        assert_eq!(s.pos(), 1);
        assert_eq!(next_char(data, &mut s), Some(('世', false)));
        assert_eq!(s.pos(), 4);
        assert_eq!(next_char(data, &mut s), Some(('😀', false)));
        assert_eq!(s.pos(), 8);
        assert_eq!(next_char(data, &mut s), None);
    }

    #[test]
    fn decodes_from_a_mid_line_position() {
        // 流式解码器必须只依赖 `cur.pos`，因为渲染路径是「从某一行的第一个字节开始」。
        let data = "xx世".as_bytes();
        let mut s = Utf8Stream::new();
        s.skip(2);
        assert_eq!(next_char(data, &mut s), Some(('世', false)));
        assert_eq!(next_char(data, &mut s), None);
    }

    #[test]
    fn width_of_decoded_utf8_line_is_consistent() {
        // 中英混排：5 个西文 + 2 个汉字 = 5 + 4 = 9 列
        let data = "hello世界".as_bytes();
        let total: u32 = decode_lossy(data)
            .iter()
            .map(|&c| char_width(c) as u32)
            .sum();
        assert_eq!(total, 9);
    }
}
