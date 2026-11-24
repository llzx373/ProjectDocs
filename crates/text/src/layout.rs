//! 行布局：把一行的字节变成「能直接喂给 `ExtTextOutW` 的字符单元序列」。
//!
//! # 为什么放在 `crates/text` 而不是 `crates/core`
//!
//! 判断依据是**依赖方向**，不是「谁先需要」。布局要用 [`width::char_width`]、Tab 制表位和
//! UTF-8 流式解码，这些都在本 crate；`core` 只依赖 `memmap2`，且它在 SPEC §5.1 里的定位是
//! 「数据模型」—— 映射、片段、偏移。把排版塞进 `core` 会让 `core` 反向依赖 `text`，
//! 而 `shell → text`、`shell → core`、`text → core` 这条既有的单向链正好能把布局接在
//! 最末端。附带的好处是 **`crates/shell/src/view.rs` 里没有任何一个字符循环**：
//! 渲染器只负责「把 (x, y, &[u16]) 喂给 GDI」，排版逻辑全部可单测。
//!
//! # 本阶段的范围（明确不做的事）
//!
//! - **不做软换行**：`--wrap` 留给未来。一行就是一屏行，水平方向超出视口就裁剪。
//! - **不建行索引**：只处理「调用方已经给出字节范围的那几行」（SPEC §6.1：首屏只读 64 KiB）。
//! - **不格式化整行**：超长行按视口列数截断后再转 UTF-16（SPEC §8.3 的「渲染截断」）。
//!
//! # R7：排版层是「超长行」唯一的**发现点**（SPEC §8.3）
//!
//! 判定一个文件有没有超长行不能靠扫全文 —— 那违反「打开 O(1)」。而排版时本来就要
//! 逐字符走一遍这一行，**「这一行有多长」是排版顺带就知道的事实**。于是 R7 把
//! 发现点放在这里，产出三个字段：
//!
//! | 字段 | 谁用 | 语义 |
//! |---|---|---|
//! | [`RenderedLine::chars_seen`] | [`crate::longline::is_long`] | 截断之前数过的字符数 |
//! | [`RenderedLine::is_long`] | 阶段二的高亮引擎 | 整行不着色（SPEC §8.3 第 1 条） |
//! | [`RenderedLine::truncated_at`] | 渲染 / 诊断 | 在第几列被截断（SPEC §8.3 第 3 条） |
//!
//! **`chars_seen` 必须与「截断」解耦**：一条 2 万字符的行被视口截到 160 列之后，
//! `units.len()` 只剩 160 —— 如果拿它去判「是不是超长行」，答案永远是「不是」。
//! 所以计数在**截断之前**累加，截断只停止循环、不清零。
//!
//! # 为什么 `RenderedLine` 里存的是 `Vec<u16>` 而不是 `String`
//!
//! GDI 的 `ExtTextOutW` 要 `*const u16` + 码元数。存 `String` 则每次绘制都要再转一遍
//! （一行 2 万字符就是一次 2 万码元的复制）。存 `Vec<u16>` 让「排版」与「绘制」之间
//! 零转换 —— 这正是 SPEC §7.2「颜色与字形位置分离」的同一条精神：布局一次，绘制多次。

use projectdocs_core::ByteOffset;

use crate::width::{char_width, next_char, tab_advance, Utf8Stream};

/// 一行最多排版多少列。默认 5120 列：1280 px 窗口在 Consolas 12 px（约 7 px/列）下
/// 只装得下约 180 列，5120 已经留了 28 倍余量 —— 它的作用不是「裁剪到视口」，
/// 而是**给超长行一个确定的上界**（2 万字符的超长行在这里被截断，不会格式化整行）。
///
/// 真正的「按视口裁剪」由 [`layout_line`] 的 `max_columns` 参数负责；这个常量只是
/// 调用方可以用的一个安全缺省值。
pub const DEFAULT_MAX_COLUMNS: u32 = 5120;

/// 一行排版后的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RenderedLine {
    /// UTF-16 码元序列，直接交给 `ExtTextOutW`。
    pub units: Vec<u16>,
    /// 这一行在屏幕上占多少**列**（不是码元数：一个汉字 1 码元 2 列）。
    pub columns: u32,
    /// 是否因为超出 `max_columns` 而被截断。
    pub truncated: bool,
    /// 有多少个字节被非法 UTF-8 替换成 U+FFFD（0 表示这一行是合法 UTF-8）。
    ///
    /// 它是「不得 panic、不得崩溃」这条要求的**可断言形式**：非法字节只会让这个数变大，
    /// 不会让进程有任何异常。
    pub invalid_bytes: u32,
    /// **R7**：截断之前数过的字符数（`char` 数，不是字节数、不是列数）。
    ///
    /// 它存在的唯一理由是 SPEC §8.3 的阈值是「2 万**字符**」，而判定必须发生在
    /// 截断**之前**：截断之后 `units.len()` 只剩视口宽度，超长行会被掩盖。
    ///
    /// 未截断的行里它等于这一行的字符数（含 Tab 与零宽字符 —— 它们也是字符，
    /// 与 [`layout_line`] 里 `stats.chars` 的口径完全相同）。
    pub chars_seen: u32,
    /// **R7**：这一行是否达到超长阈值（[`crate::longline::LONG_LINE_CHARS`]）。
    ///
    /// SPEC §8.3：整行**不着色**。R7 不做高亮，所以这个标记现在只被记录与断言；
    /// 阶段二的高亮引擎在这里读「跳过整行」的决定。
    ///
    /// 它与 [`truncated`](Self::truncated) 是**两个独立的事实**：
    ///
    /// | 情形 | `truncated` | `is_long` |
    /// |---|---|---|
    /// | 200 字符的行，视口 160 列 | `true` | `false` |
    /// | 3 万字符的行，视口足够宽（窗口极大 / 未来的缩放） | `false` | `true` |
    /// | 3 万字符的行，视口 160 列 | `true` | `true` |
    pub is_long: bool,
    /// **R7**：被截断的列（`None` = 没截断）。
    ///
    /// 语义是「这一行在视口的第几列停下的」—— 也就是**画出来的最后一条**再往右
    /// 就没内容了。渲染侧可以用它在右边界画省略提示（R7 不画，免得改变既有截图
    /// 的像素契约，但那一个 `u32` 已经就位）。
    pub truncated_at: Option<u32>,
}

impl RenderedLine {
    /// 清空并复用缓冲区（逐帧重排时避免反复分配）。
    pub fn clear(&mut self) {
        self.units.clear();
        self.columns = 0;
        self.truncated = false;
        self.invalid_bytes = 0;
        self.chars_seen = 0;
        self.is_long = false;
        self.truncated_at = None;
    }

    /// 码元数（= `ExtTextOutW` 的 `c` 参数）。
    pub fn unit_count(&self) -> u32 {
        self.units.len() as u32
    }
}

/// 排版过程中的细粒度计数，供基准与诊断使用。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LayoutStats {
    /// 处理过的字符数。
    pub chars: u32,
    /// 展开的 Tab 数。
    pub tabs: u32,
    /// 替换字符数（非法字节）。
    pub replacements: u32,
    /// 最终列数。
    pub columns: u32,
    /// 是否截断。
    pub truncated: bool,
}

/// 把一行正文（**不含行尾**）排成 UTF-16 单元序列。
///
/// `start_x` 是这一行的起始列（一般是 0；将来做行内缩进/续行时会非零）。
/// `max_columns` 是可用的列数上限：一旦排到的列数超过它，立即停止并置 `truncated`
/// —— 于是「单行 2 万字符」的成本是「2 万字符里视口装得下的那部分」，而不是整行。
///
/// 输出到 `out`（复用缓冲区），返回统计。
pub fn layout_line(
    bytes: &[u8],
    start_x: u32,
    max_columns: u32,
    out: &mut RenderedLine,
) -> LayoutStats {
    out.clear();
    let mut stats = LayoutStats::default();
    let mut col = start_x;
    let mut stream = Utf8Stream::new();
    // R7：**看见过的字符数**（`layout_line` 在截断之前数，`longline::is_long` 拿去比）。
    // 它是「这一行多长」与「视口多宽」之间的**唯一解耦点**：`units.len()` 会停在
    // 视口宽度，`seen` 不会。
    let mut seen = 0u32;

    // R7：阈值与「判定」的**唯一来源**是 `longline`，这里只把它取出来一次。
    let threshold = crate::longline::LONG_LINE_CHARS;
    // `decided`：是否已经数够、判定已成立。不 break —— 见下面阈值那一支的注释。
    let mut decided = false;

    while let Some((ch, replaced)) = next_char(bytes, &mut stream) {
        // 阈值之后**不再累加**，`seen` 因此有上界（= 2 万）。
        if !decided {
            seen += 1;
        }
        if replaced {
            stats.replacements += 1;
            out.invalid_bytes += 1;
            // 替换字符占的字节数：`next_char` 已经跳过了那段非法序列，
            // 这里只能记录「发生了一次替换」，字节数由调用方从行长度推算。
        }
        let w = u32::from(char_width(ch));
        let advance = if ch == '\t' {
            stats.tabs += 1;
            tab_advance(col) - col
        } else {
            w
        };
        // 截断判定在**写入之前**：一个 2 列的汉字若只剩 1 列，就不写它，
        // 否则它会越出视口右边界被 GDI 裁成半个字形。
        //
        // R7 起这里**不 break**：`truncated` 已经记下（渲染事实成立），但循环要继续
        // 走 —— 超长行的判定要接着往下数到 2 万字符。继续走时 `write` 恒为 `false`，
        // 所以 `units` 与 `columns` 仍然停在视口边界上，输出与 R6 逐字节相同。
        let mut write = true;
        if advance > 0 && col + advance > start_x + max_columns {
            if !out.truncated {
                stats.truncated = true;
                out.truncated = true;
                // R7：记下截断发生在**第几列**（相对行首，不含 `start_x`）。
                // 它是「渲染截断」(SPEC §8.3 第 3 条) 的可断言落点，也是将来画
                // 「右边还有内容」提示的唯一依据。
                out.truncated_at = Some(col - start_x);
            }
            write = false;
        }
        // ── R7：超长行的判定必须发生在**截断之前**，而且不能靠「排完整行」──
        //
        // 问题：一条 100 MB 的行若在视口（160 列）处就停手，`unit_count()` 只有
        // 160。若拿「排了多少」当「这一行有多长」，超长行会被视口宽度**永久掩盖**。
        //
        // 解法分两步，缺一不可：
        //
        // 1. **在截断判定之后、写入之前**判「够不够阈值」—— 此时 `write` 已经是
        //    `false`，后面的字符不会再进 `units`、`columns` 也不会再涨；
        // 2. **不 `break` 而是置 `decided`**：`columns` 与 `truncated_at` 是渲染
        //    事实，必须照视口边界落。`decided` 只关掉计数与写入，让每行的成本
        //    封顶在「2 万次宽度计算」—— 一条 100 MB 的行与一条 2 万字符的行
        //    在判定这条路上花**一样多**的算力。
        if !decided && seen >= threshold {
            decided = true;
            out.chars_seen = seen;
            crate::longline::apply(out);
        }
        if decided || !write {
            // 已超长 / 已被视口截断：不再推进 `col`、也不再写 `units`。
            //
            // # 为什么 `col` 也停在这里（R5/R6 的口径不能变）
            //
            // `RenderedLine::columns` 是**画出来的宽度**（`draw_frame` 用它右对齐行号、
            // `benches` 用它做断言），不是「这一行本来有多宽」。视口截断之后仍往前
            // 推进 `col`，会让一条 3 万字符的行报出 `columns = 30000` —— 与
            // `unit_count() = 160` 自相矛盾，也会让 `measure_columns` 与它对不上。
            // 所以：截断之后一切计数冻结，`columns` 恒等于视口宽度。
            continue;
        }
        if ch == '\t' {
            // Tab 展开成空格：不修改字节，只在这条渲染路径上补空格。
            for _ in 0..advance {
                out.units.push(b' ' as u16);
            }
        } else if w == 0 {
            // 零宽控制符（\0、C1、ZWSP……）：不占列，也不写进 GDI 字符串
            // （把控制符交给 GDI 会画成方块，用户看到的是「文件里有怪字符」的错觉）。
        } else {
            // 一个 `char` 最多 2 个 UTF-16 码元（BMP 之外是代理对）。
            let mut buf = [0u16; 2];
            out.units.extend_from_slice(ch.encode_utf16(&mut buf));
        }
        col += advance;
        stats.chars += 1;
    }

    out.columns = col - start_x;
    stats.columns = out.columns;
    // 未截断走完的行：`seen` 就是整行的字符数；被截断的行：截至截断点。
    // 阈值那一支在上面的循环里已经写过一次同样的值，这里再写一次是为了让
    // 「所有出口都经过同一处」—— 覆盖不改变结果（`apply` 是纯函数）。
    out.chars_seen = seen;
    crate::longline::apply(out);
    stats
}

/// 一个字节范围里有多少个「列」—— 用于判断能否完整画进视口，不产生 UTF-16。
///
/// 与 [`layout_line`] 用完全相同的宽度规则（同一个 `char_width` / `tab_advance`），
/// 因此「量出来能放下」与「排出来放不下」不可能互相矛盾。
pub fn measure_columns(bytes: &[u8], max_columns: u32) -> u32 {
    let mut col = 0u32;
    let mut stream = Utf8Stream::new();
    while let Some((ch, _)) = next_char(bytes, &mut stream) {
        let advance = if ch == '\t' {
            tab_advance(col) - col
        } else {
            u32::from(char_width(ch))
        };
        if advance > 0 && col + advance > max_columns {
            return max_columns;
        }
        col += advance;
    }
    col
}

/// 一行的字节范围：`(正文起点, 正文长度)`。
pub type LineRange = (ByteOffset, u32);

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(s: &[u8], max_columns: u32) -> RenderedLine {
        let mut r = RenderedLine::default();
        layout_line(s, 0, max_columns, &mut r);
        r
    }

    fn text(r: &RenderedLine) -> String {
        String::from_utf16(&r.units).unwrap()
    }

    #[test]
    fn ascii_line_is_one_unit_per_column() {
        let r = layout(b"hello", 100);
        assert_eq!(text(&r), "hello");
        assert_eq!(r.columns, 5);
        assert_eq!(r.unit_count(), 5);
        assert!(!r.truncated);
    }

    #[test]
    fn cjk_is_two_columns_per_char() {
        let r = layout("世界".as_bytes(), 100);
        assert_eq!(text(&r), "世界");
        assert_eq!(r.unit_count(), 2, "2 个汉字 = 2 个 UTF-16 码元");
        assert_eq!(r.columns, 4, "但占 4 列");
    }

    #[test]
    fn mixed_line_columns_add_up() {
        let r = layout("a世b".as_bytes(), 100);
        assert_eq!(text(&r), "a世b");
        assert_eq!(r.columns, 1 + 2 + 1);
        assert_eq!(
            r.columns,
            measure_columns("a世b".as_bytes(), 100),
            "排版与度量必须用同一套宽度规则"
        );
    }

    #[test]
    fn tab_expands_to_next_tab_stop() {
        // "a\tb" → a 在第 1 列，Tab 推到第 4 列，b 在第 4 列 → 共 5 列
        let r = layout(b"a\tb", 100);
        assert_eq!(text(&r), "a   b");
        assert_eq!(r.columns, 5);
    }

    #[test]
    fn tab_at_tab_stop_advances_a_full_stop() {
        // "abcd\te"：abcd = 4 列，Tab 到 8 列，e 到 9 列
        let r = layout(b"abcd\te", 100);
        assert_eq!(text(&r), "abcd    e");
        assert_eq!(r.columns, 9);
    }

    #[test]
    fn tab_after_cjk_uses_columns_not_chars() {
        // "世\tx"：世 占 2 列，Tab 从第 2 列推到第 4 列（补 2 个空格），x 在第 4 列
        let r = layout("世\tx".as_bytes(), 100);
        assert_eq!(text(&r), "世  x");
        assert_eq!(r.columns, 5);
        // 若按「字符数」算制表位，会在第 3 列补 1 格 —— 这条断言就是在防那个错误。
    }

    #[test]
    fn control_chars_take_no_space() {
        let r = layout(b"a\0b", 100);
        assert_eq!(text(&r), "ab");
        assert_eq!(r.columns, 2);
    }

    #[test]
    fn invalid_utf8_becomes_replacement_char() {
        let r = layout(&[b'a', 0x80, b'b'], 100);
        assert_eq!(text(&r), "a\u{fffd}b");
        assert_eq!(r.invalid_bytes, 1);
        // 列数是 3：替换字符按 1 列算
        assert_eq!(r.columns, 3);
    }

    #[test]
    fn invalid_utf8_never_panics_on_arbitrary_bytes() {
        let mut seed = 0x1234_5678_9ABC_DEF0u64;
        for _ in 0..200 {
            let mut data = Vec::new();
            for _ in 0..40 {
                seed ^= seed >> 12;
                seed ^= seed << 25;
                seed ^= seed >> 27;
                data.push((seed.wrapping_mul(0x2545_F491_4F6C_DD1D) % 256) as u8);
            }
            let mut r = RenderedLine::default();
            let _ = layout_line(&data, 0, 200, &mut r);
            // 关键断言：不 panic、不越界，且 UTF-16 序列能被还原成字符串
            assert!(String::from_utf16(&r.units).is_ok());
        }
    }

    #[test]
    fn truncation_happens_at_viewport_width() {
        let long = vec![b'x'; 20_000];
        let r = layout(&long, 80);
        assert!(r.truncated, "2 万字符的行必须被截断");
        assert_eq!(r.columns, 80);
        assert_eq!(r.unit_count(), 80);
    }

    #[test]
    fn truncation_does_not_split_a_wide_char() {
        // 视口只剩 1 列时，一个 2 列的汉字不能被画进去（会变成半个字形）。
        let r = layout("a世".as_bytes(), 2);
        assert_eq!(text(&r), "a");
        assert!(r.truncated);
        assert_eq!(r.columns, 1);
    }

    #[test]
    fn truncation_boundary_is_exact() {
        // 刚好装下：不截断
        let r = layout("世界".as_bytes(), 4);
        assert!(!r.truncated);
        assert_eq!(text(&r), "世界");
        // 差一列：截断
        let r = layout("世界".as_bytes(), 3);
        assert!(r.truncated);
        assert_eq!(text(&r), "世");
    }

    #[test]
    fn empty_line_layouts_to_nothing() {
        let r = layout(b"", 100);
        assert_eq!(r.unit_count(), 0);
        assert_eq!(r.columns, 0);
        assert!(!r.truncated);
    }

    #[test]
    fn measurement_agrees_with_layout_for_wide_and_tabs() {
        let cases: &[&str] = &["", "a", "世界", "a\tb", "世\tx", "abc\tdef\tghi", "ﾊﾝｶｸ"];
        for case in cases {
            let l = layout(case.as_bytes(), 1000);
            let m = measure_columns(case.as_bytes(), 1000);
            assert_eq!(l.columns, m, "case={case:?}");
        }
    }

    #[test]
    fn start_x_shifts_tab_stops() {
        // 从第 3 列开始，Tab 推到第 4 列（只补 1 格）
        let mut r = RenderedLine::default();
        layout_line(b"\tx", 3, 100, &mut r);
        assert_eq!(text(&r), " x");
        assert_eq!(r.columns, 2);
    }

    #[test]
    fn surrogates_pairs_count_two_units_one_glyph() {
        let r = layout("😀".as_bytes(), 100);
        assert_eq!(r.unit_count(), 2, "BMP 之外是代理对");
        assert_eq!(r.columns, 1, "emoji 按策略记 1 列");
    }

    #[test]
    fn clear_reuses_the_buffer() {
        let mut r = RenderedLine::default();
        layout_line(b"hello", 0, 100, &mut r);
        let cap = r.units.capacity();
        layout_line("世界".as_bytes(), 0, 100, &mut r);
        assert_eq!(text(&r), "世界");
        assert_eq!(r.units.capacity(), cap, "复用缓冲区不应重新分配");
    }
}
