//! **字节 ↔ 码元**：把扫描得到的「每字节颜色」搬到「每码元颜色」。
//!
//! # 为什么这是整条链上最容易出错的一环
//!
//! 三个口径同时存在：
//!
//! | 口径 | `世界` | `😀` | `a\t` |
//! |---|---|---|---|
//! | 字节（UTF-8）| 6 | 4 | 2 |
//! | 码元（UTF-16，`units`）| 2 | 2（代理对）| 2（Tab 展开成 1 个空格 + `a`）|
//! | 列（屏幕）| 4 | 1 | 4 |
//!
//! 高亮的**扫描**是按字节的（UTF-8 的字节序列里 `"` `#` `/` 这些 ASCII
//! 定界符不会出现在多字节序列的中间，所以按字节扫是安全的 —— 这一点由
//! [`projectdocs_text::next_char`] 的解码规则保证：ASCII 字节永远是单字节字符）。
//! 高亮的**绘制**是按码元的。两者之间的映射只能由**一个**函数给出，
//! 否则就是两个换算点（R7/P6 报告里那条纪律的原话）。
//!
//! # 映射怎么算：重放 `layout_line` 的字符循环
//!
//! [`unit_starts`] 用**与 `layout_line` 完全相同的规则**走一遍这一行的字节：
//!
//! | `layout_line` 做的事 | 这里做的事 |
//! |---|---|
//! | `next_char` 解码 | 同一个 `next_char` |
//! | `char_width == 0` → 不写 `units` | 不写映射项（零宽字符没有码元）|
//! | Tab → 写 `advance` 个空格 | 写 `advance` 项，全部指向 Tab 那个字节 |
//! | 其他 → `encode_utf16`（1 或 2 个码元）| 写 1 或 2 项，都指向同一个字节 |
//! | 截断后不写 | 传进来的 `bytes` 已经是**排版看过的那些字节**（见下）|
//!
//! 于是「第 i 个码元属于第几个字节」与 `layout_line` 的产出**逐项对齐**，
//! 不需要任何反查。
//!
//! # 为什么入参是「排版看过的字节」而不是整行
//!
//! 因为 `layout_line` 会在视口边界处截断：一条 3 万字符的行只排出 160 个码元。
//! 若 `unit_starts` 走完 3 万字符，会得到 3 万个映射项，而 `units` 只有 160 个
//! —— 两者长度不等，`Spans::build` 的下标立刻就越界。
//!
//! 所以调用方（[`crate::engine`]）给的是 `layout_line` 实际**写进 `units`** 的
//! 那些字符所对应的字节前缀 —— 具体做法是「走一遍字节，直到产出的码元数达到
//! `units.len()` 为止」。这样映射表的长度恰好是 `units.len() + 1`（末尾哨兵 =
//! 走过的字节数）。

use projectdocs_text::width::{next_char, tab_advance, Utf8Stream};
use projectdocs_text::char_width;

/// 第 i 个码元在这一行里的起始字节下标，外加一个哨兵。
///
/// 长度 = `units.len() + 1`；最后一项是**走过的字节总数**（不是这一行的长度，
/// 因为排版可能只看了前面一部分）。
///
/// 返回 `None` 只在一种情形：**码元数与字节流不一致**（`chars` 数比
/// `unit_count` 少）。它意味着调用方给的 `unit_count` 与这一行的字节不匹配 ——
/// 那是真实 bug，但渲染路径**不能 panic**，所以调用方按「整行默认色」处理
/// （见 [`crate::engine`]）。
pub fn unit_starts(bytes: &[u8], unit_count: u16, out: &mut Vec<u32>) -> Option<()> {
    out.clear();
    if unit_count == 0 {
        out.push(0);
        return Some(());
    }
    // 容量一次给够：ASCII 行是 1 项/字节，CJK 是 1 项/3 字节。`unit_count * 4`
    // 是「全是 4 字节字符」的上界，超过之后 `Vec` 自己长 —— 这条只是省一两次 realloc。
    out.reserve(unit_count as usize + 1);
    let mut stream = Utf8Stream::new();
    let mut col = 0u32;
    let mut emitted = 0u16;
    // 上一个**真的产出码元**的字符的结束字节位置 —— 哨兵用它，不用 `stream.pos()`。
    //
    // # 为什么不能用 `stream.pos()`（这是被单测抓到的一个真 bug）
    //
    // 循环的退出条件是「`emitted >= unit_count`」，而它是在**下一次迭代开头**检查的
    // —— 也就是说最后一次 `next_char` 已经把下一个字符解码出来了，`stream.pos()`
    // 因此**越过了**这个码元应有的字节范围。对 ASCII 行多算了 1 字节，对 CJK 多算了
    // 3 字节。后果是 `Spans::build` 用「这一行的字节长度」算出来的溢出区起点偏后，
    // 于是「截断的行」最后几个码元的颜色会取自错误的字节。
    //
    // 正确做法：记录「最后一个产出码元的字符结束在哪」，哨兵就用它。
    let mut consumed = 0u32;
    loop {
        // 先记下解码前的位置 —— **不能**用 `stream.pos() - ch.len_utf8()` 反推：
        // 非法字节解出的 U+FFFD 是 3 字节的字符，而它只消费了 1 个输入字节
        // （见 `width::next_char` 的容错表），反推会算成负数
        // （单测 `invalid_utf8_is_mapped_like_a_replacement_char` 抓到的）。
        let before = stream.pos();
        let Some((ch, _replaced)) = next_char(bytes, &mut stream) else {
            break;
        };
        if emitted >= unit_count {
            break;
        }
        let char_start = before;
        let char_end = stream.pos() as u32;
        let byte = char_start as u32;
        let w = u32::from(char_width(ch));
        if ch == '\t' {
            // Tab 展开成 `advance` 个空格码元，全部属于**同一个**字节。
            //
            // 这一条与 `layout_line` 的 `for _ in 0..advance { push(' ') }`
            // 逐项对应：`layout_line` 在那里写了 N 个码元，这里就给 N 项
            // —— 它们的颜色当然应当是同一个（一个 Tab 不可能是半个注释）。
            let advance = tab_advance(col) - col;
            for _ in 0..advance {
                if emitted >= unit_count {
                    break;
                }
                out.push(byte);
                emitted += 1;
            }
            col += advance;
            consumed = char_end;
            continue;
        }
        if w == 0 {
            // 零宽控制符：`layout_line` 不写它，这里也不占映射项。
            //
            // 但**字节要走**：`consumed` 不前移，因为「最后一个产出码元」不是它。
            // 若零宽字符在行尾，哨兵会停在最后一个真字符之后 —— 那是正确的：
            // 这一行「有码元的那些字节」就到那里为止。
            continue;
        }
        // 一个 `char` 是 1 或 2 个码元（BMP 之外是代理对）。代理对的**两个**码元
        // 都指向同一个字节 —— 它们必然同色（一个 emoji 不可能是半注释）。
        let units = ch.len_utf16() as u16;
        for _ in 0..units {
            if emitted >= unit_count {
                break;
            }
            out.push(byte);
            emitted += 1;
        }
        col += w;
        consumed = char_end;
    }
    // 哨兵：**最后一个产出码元的字符**结束在哪。
    out.push(consumed);
    if emitted == unit_count {
        Some(())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use projectdocs_text::layout::layout_line;
    use projectdocs_text::RenderedLine;

    /// 排一行，再算映射；断言映射长度与码元数一致（这是两者对齐的定义）。
    fn attach(text: &str) -> (RenderedLine, Vec<u32>) {
        let mut line = RenderedLine::default();
        layout_line(text.as_bytes(), 0, 1000, &mut line);
        let mut starts = Vec::new();
        let ok = unit_starts(text.as_bytes(), line.unit_count() as u16, &mut starts);
        assert!(ok.is_some(), "映射必须与排版对齐: {text:?}");
        assert_eq!(starts.len(), line.units.len() + 1);
        (line, starts)
    }

    #[test]
    fn ascii_is_one_unit_per_byte() {
        let (_, starts) = attach("hello");
        assert_eq!(starts, vec![0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn cjk_units_point_at_the_byte_start_of_each_char() {
        // "世界" → 2 个码元，字节 0 与 3。
        let (_, starts) = attach("世界");
        assert_eq!(starts, vec![0, 3, 6]);
    }

    #[test]
    fn mixed_width_line_maps_each_unit_correctly() {
        // "a世b"：a@0, 世@1, b@4
        let (_, starts) = attach("a世b");
        assert_eq!(starts, vec![0, 1, 4, 5]);
    }

    #[test]
    fn a_tab_maps_to_one_byte_and_many_units() {
        // "a\tb"：a@0, Tab@1 展开成 3 个空格（列 1→4），b@2
        let (line, starts) = attach("a\tb");
        assert_eq!(
            String::from_utf16(&line.units).unwrap(),
            "a   b",
            "排版侧把 Tab 展开成 3 个空格"
        );
        assert_eq!(starts, vec![0, 1, 1, 1, 2, 3]);
    }

    #[test]
    fn an_emoji_surrogate_pair_shares_one_byte() {
        // "😀"：4 字节、2 码元（代理对），两个码元都指向字节 0。
        let (line, starts) = attach("😀");
        assert_eq!(line.unit_count(), 2);
        assert_eq!(starts, vec![0, 0, 4]);
    }

    #[test]
    fn zero_width_chars_take_no_unit_and_no_mapping_entry() {
        // "a\u{200b}b"：ZWSP 是零宽、不写进 units，也不占映射项。
        let (line, starts) = attach("a\u{200b}b");
        assert_eq!(String::from_utf16(&line.units).unwrap(), "ab");
        // 码元：0→a@0，1→b@4（"a"=1 字节 + ZWSP=3 字节）。哨兵 = b 之后 = 5。
        assert_eq!(starts, vec![0, 4, 5]);
    }

    #[test]
    fn only_the_layouted_prefix_is_mapped() {
        // 一行 26 个字符但视口只有 10 列：映射只覆盖排版看过的前 10 个字符。
        let text = "abcdefghijklmnopqrstuvwxyz";
        let mut line = RenderedLine::default();
        layout_line(text.as_bytes(), 0, 10, &mut line);
        assert_eq!(line.unit_count(), 10);
        let mut starts = Vec::new();
        assert!(unit_starts(text.as_bytes(), 10, &mut starts).is_some());
        // 哨兵 = 第 10 个字符（`j`，字节 9..10）之后 = 10 —— **不是** 11。
        // 这一条正是「用 `stream.pos()` 当哨兵会多算一个字符」那个 bug 的回归断言。
        assert_eq!(starts, vec![0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
    }

    #[test]
    fn a_cjk_line_truncated_mid_way_maps_only_what_was_layouted() {
        // "世" × 5，视口 4 列 = 2 个汉字。
        let text = "世世世世世";
        let mut line = RenderedLine::default();
        layout_line(text.as_bytes(), 0, 4, &mut line);
        assert_eq!(line.unit_count(), 2);
        let mut starts = Vec::new();
        assert!(unit_starts(text.as_bytes(), 2, &mut starts).is_some());
        // 世@0..3、世@3..6，哨兵 = 6（第二个汉字之后）—— 不是 9。
        assert_eq!(starts, vec![0, 3, 6]);
    }

    #[test]
    fn invalid_utf8_is_mapped_like_a_replacement_char() {
        // 一个非法字节 → U+FFFD → 1 码元 1 字节。
        let bytes = [b'a', 0x80, b'b'];
        let mut line = RenderedLine::default();
        layout_line(&bytes, 0, 100, &mut line);
        let mut starts = Vec::new();
        assert!(unit_starts(&bytes, line.unit_count() as u16, &mut starts).is_some());
        assert_eq!(starts, vec![0, 1, 2, 3]);
    }

    #[test]
    fn a_unit_count_that_disagrees_with_the_bytes_is_reported() {
        // 说 10 个码元但只有 3 个字节：返回 `None`（调用方降级为默认色，不 panic）。
        let mut starts = Vec::new();
        assert!(unit_starts(b"abc", 10, &mut starts).is_none());
    }

    #[test]
    fn an_empty_line_has_only_the_sentinel() {
        let mut starts = Vec::new();
        assert!(unit_starts(b"", 0, &mut starts).is_some());
        assert_eq!(starts, vec![0]);
    }

    #[test]
    fn mapping_is_complete_for_every_unit_of_a_mixed_line() {
        // 随机混排的对拍：对每个码元，它指向的字节必须是某个字符的**首字节**。
        let text = "fn 世界(x: &str) -> 😀 { \"s\" } // 注释";
        let (line, starts) = attach(text);
        let bytes = text.as_bytes();
        for (u, &b) in starts.iter().enumerate().take(line.units.len()) {
            let at = b as usize;
            assert!(
                at < bytes.len(),
                "码元 {u} 指向越界字节 {at}（行长 {}）",
                bytes.len()
            );
            // 首字节的判据：不是 UTF-8 延续字节（`10xx_xxxx`）。
            let continuation = bytes[at] & 0xC0 == 0x80;
            // Tab 展开出来的空格码元指向 Tab 那个字节，它也不是延续字节。
            assert!(!continuation, "码元 {u} 指向了延续字节 {at}");
        }
    }
}
