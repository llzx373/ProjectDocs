//! **颜色区间**：把 [`StyleBits`] 变成「绘制时按区间切」的那份数据。
//!
//! # 这一层为什么存在（SPEC §7.2「颜色与字形位置分离」）
//!
//! 排版层（`projectdocs_text::layout`）产出一行 `units: Vec<u16>`，绘制层
//! 把它一次性交给 `ExtTextOutW`。加高亮时**绝不能**改那个 `units` ——
//! 一旦为了着色去动排版结果，「一行的字形位置」就有两个来源，光标、选区、
//! 命中测试全都要跟着改。
//!
//! 所以高亮只多出一份**旁路数据**：
//!
//! ```text
//! RenderedLine { units: Vec<u16>, columns: u32, … }   ← 排版结果（不变）
//!            +  &[Run { start: u16, end: u16, style }]  ← 颜色区间（新增）
//! ```
//!
//! `start` / `end` 是 **`units` 的下标**（UTF-16 码元序号），不是字节、不是列。
//! 这是本模块的**唯一**契约，理由见下。
//!
//! # 为什么切分点是码元下标而不是字节或列
//!
//! | 口径 | 一行的「第 5 个位置」是什么 | 能不能直接喂给 `ExtTextOutW` |
//! |---|---|---|
//! | 字节 | `世` 的第二个字节 | ❌ 会切在字符中间 |
//! | 列 | `世` 的第 2 列（1 个字符占 2 列）| ❌ 要再换算 |
//! | **码元（`units` 下标）** | `世` 的下一个码元 | ✅ `&units[start..end]` |
//!
//! CJK 的「1 码元 2 列」与 emoji 的「2 码元 1 字符」在另外两个口径下都会错位，
//! 而在码元口径下**自动正确** —— 因为 `units` 本来就是这个口径。
//!
//! # 字节 → 码元的映射从哪来
//!
//! 扫描是**按字节**的（那是唯一能便宜地做 UTF-8 感知扫描的口径），绘制是
//! **按码元**的。两者的桥是 [`crate::attach::unit_starts`]：它按与
//! `layout_line` **完全相同的解码规则**（同一个 `next_char`）走一遍这一行的
//! 字节，给出「第 i 个码元对应第几个字节」。
//!
//! 「走一遍」这个词是真的走一遍：一个 200 列的行 = 约 200 次解码，
//! 这就是本方案的全部额外成本（实测见 `benches/highlight` 的 `attach_us`）。
//! 换来的是一条**不会漂移**的保证：`units` 与 `bits` 由同一个字节流生成，
//! 不存在「两套规则各算一遍」的错位可能。

use super::scan::Scan;
use super::syntax::Style;

/// 一个颜色区间：`units[start..end]` 用 `style` 画。
///
/// `start` / `end` 都是 [`projectdocs_text::RenderedLine::units`] 的下标。
/// 区间**左闭右开**且按 `start` 升序，相邻同色区间**已合并**
/// （绘制时「一行最多 3–5 次 `ExtTextOutW`」靠的就是这个合并）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Run {
    /// 起始码元下标。
    pub start: u16,
    /// 结束码元下标（不含）。
    pub end: u16,
    /// 颜色类。
    pub style: Style,
}

impl Run {
    /// 长度（码元数）。
    pub const fn len(&self) -> u16 {
        self.end.saturating_sub(self.start)
    }

    /// 是否空区间。
    pub const fn is_empty(&self) -> bool {
        self.end <= self.start
    }
}

/// 一行的颜色区间表（复用缓冲区，避免逐帧分配）。
#[derive(Debug, Default, Clone)]
pub struct Spans {
    runs: Vec<Run>,
}

impl Spans {
    /// 空表。
    pub fn new() -> Self {
        Self::default()
    }

    /// 区间切片。
    pub fn as_slice(&self) -> &[Run] {
        &self.runs
    }

    /// 有多少个区间。
    pub fn len(&self) -> usize {
        self.runs.len()
    }

    /// 是否一个区间都没有（整行默认色）。
    pub fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }

    /// 清空。
    pub fn clear(&mut self) {
        self.runs.clear();
    }

    /// 直接塞一个区间（测试与特殊情形用；生产路径走 [`Self::from_scan`]）。
    pub fn push(&mut self, run: Run) {
        self.runs.push(run);
    }

    /// **从一次扫描 + 码元起点表生成区间。**
    ///
    /// # 参数
    ///
    /// - `scan`：这一行的扫描结果（位图 + 溢出样式）。
    /// - `unit_starts`：**第 i 个码元在这一行里的起始字节下标**，外加一个哨兵
    ///   （长度 = `unit_count + 1`，最后一项 = 这一行的字节长度）。
    ///
    ///   它由 [`crate::attach::unit_starts`] 产出 —— **与 `layout_line`
    ///   用同一个解码器**，所以「第 i 个码元的字节偏移」不会与排版错位。
    /// - `wanted`：哪些样式要上色（纯文本档 / 结构档靠换这张表降级，
    ///   绘图代码一行都不用改）。
    /// - `structural_only`：额外的「只保留结构色」开关。它与 `wanted` 是**两道**
    ///   闸门而不是一道：`wanted` 表达「这个主题定义了哪些颜色」（将来多主题会用），
    ///   `structural_only` 表达「§8.2 的这一档只要结构色」。合并成一道会让
    ///   「结构档 + 自定义主题」这种组合无法表达。
    ///
    /// # 合并规则
    ///
    /// 相邻码元同色 → 合并成一个区间。合并让「一行 26 个字符全是注释」变成
    /// **1** 个区间（一次 `ExtTextOutW`），而不是 26 个。这是「同一行最多 3–5
    /// 次调用」这条要求的全部实现。
    ///
    /// # 为什么不给 `Style::Default` 区间
    ///
    /// 不给：默认色是绘制时的**底色**，调用方只要在「区间之外」保持默认色即可。
    /// 少写这些区间让「一段普通代码的一行」得到**空表**（零成本），
    /// 也让 `runs` 的长度只与「这一行有多少段彩色」有关，而不是与行等长。
    pub fn build(
        &mut self,
        scan: &Scan,
        unit_starts: &[u32],
        wanted: &StyleSet,
        structural_only: bool,
    ) {
        self.runs.clear();
        if unit_starts.len() < 2 || !scan.scanned {
            // 没扫（预筛跳过）或行是空的：整行默认色。
            //
            // 预筛跳过的行**整行都是默认色**吗？不是 —— 它可能含一个字符串，
            // 但那要求 must_include 里有 `"`，所以「被预筛跳过」本身就证明了
            // 「这一行没有任何一个可能开扩展的字符」。见 `scan_line` 的预筛分支。
            return;
        }
        let units = (unit_starts.len() - 1) as u16;
        let line_bytes = unit_starts[unit_starts.len() - 1] as usize;
        let mut open: Option<Run> = None;
        for u in 0..units {
            let byte = unit_starts[u as usize] as usize;
            // 码元落在扫描范围之外（`clipped` 的行）：用溢出样式。
            let style = if byte < scan.bits.len() {
                scan.bits.get(byte)
            } else if byte < line_bytes {
                scan.overflow
            } else {
                Style::Default
            };
            let style = if wanted.contains(style) && (!structural_only || style.is_structural()) {
                style
            } else {
                Style::Default
            };
            match &mut open {
                Some(run) if run.style == style && style != Style::Default => {
                    run.end = u + 1;
                }
                _ => {
                    if let Some(run) = open.take() {
                        if !run.is_empty() {
                            self.runs.push(run);
                        }
                    }
                    if style != Style::Default {
                        open = Some(Run {
                            start: u,
                            end: u + 1,
                            style,
                        });
                    }
                }
            }
        }
        if let Some(run) = open {
            if !run.is_empty() {
                self.runs.push(run);
            }
        }
    }

    /// 码元 `u` 的样式（没有区间覆盖时是 `Default`）。测试与诊断用。
    pub fn style_at(&self, u: u16) -> Style {
        for r in &self.runs {
            if u >= r.start && u < r.end {
                return r.style;
            }
        }
        Style::Default
    }

    /// 一行需要多少次 `ExtTextOutW`（区间数 + 默认色的段数）。
    ///
    /// # 为什么不是「区间数」
    ///
    /// 因为区间之间夹着的**默认色**也要画（`let a = 1;` 里 `let` 是关键字、
    /// ` ` 是默认色、`a` 是默认色……）。这个函数按「相邻区间是否接壤」数出
    /// 真正要发的调用次数 —— 它正是「同一行最多 3–5 次」这条要求的可断言形式
    /// （单测 `a_typical_line_needs_at_most_five_calls` 在守）。
    pub fn draw_calls(&self, units: u16) -> u32 {
        if self.runs.is_empty() || units == 0 {
            return if units == 0 { 0 } else { 1 };
        }
        let mut calls = 0u32;
        let mut cursor = 0u16;
        for r in &self.runs {
            if r.start > cursor {
                calls += 1; // 默认色那一段
            }
            calls += 1; // 彩色那一段
            cursor = r.end;
        }
        if cursor < units {
            calls += 1;
        }
        calls
    }
}

/// 「哪些样式要上色」的集合。
///
/// # 为什么需要它（而不是「所有非 `Default` 的都上色」）
///
/// 两条现实需求：
///
/// 1. **纯文本档**：`Tier::Plain` 下整行不着色 —— 用一张全空的 `StyleSet`
///    就能让 [`Spans::build`] 产出空表，而不必在绘制路径上加一个 `if`。
/// 2. **结构档**：只保留关键字/字符串/注释（+ 数字），其余样式降级为默认色。
///    同样是一张表的事。
///
/// 于是「四档降级」在绘制层只是**换一张 10 项的表**，绘图代码一行都不用改。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StyleSet {
    /// `mask & (1 << style as u8) != 0` 表示这个样式要上色。
    mask: u16,
}

impl StyleSet {
    /// 什么样式都不上色（纯文本档）。
    pub const NONE: StyleSet = StyleSet { mask: 0 };

    /// 除 `Default` 之外全部上色（完整档 / 视口档）。
    ///
    /// # 为什么写成 `Style::COUNT` 算出来的值而不是一个字面量
    ///
    /// 第一版是 `0b11_1111_1110`（10 个样式时的「除第 0 位之外全 1」）。
    /// 批次 0.3 把样式数从 10 加到 13（`Bold` / `Italic` / `BoldItalic`），
    /// 而**手写字面量不会跟着变** —— 后果是三个新样式在完整档里被静默丢掉：
    /// 主题里明明有颜色，却永远画不出来（`markdown_bold_is_bold` 抓到的
    /// 就是这件事）。用 `Style::COUNT` 算出来，这条对齐关系就不可能再漂。
    pub const ALL: StyleSet = StyleSet {
        mask: ((1u16 << Style::COUNT) - 1) & !1,
    };

    /// 只有结构色（结构档，SPEC §8.2）。
    pub const STRUCTURAL: StyleSet = StyleSet {
        mask: (1 << Style::Keyword as u8)
            | (1 << Style::Type as u8)
            | (1 << Style::String as u8)
            | (1 << Style::Comment as u8)
            | (1 << Style::Number as u8),
    };

    /// 加一个样式。
    pub fn with(mut self, style: Style) -> Self {
        self.mask |= 1 << style as u8;
        self
    }

    /// 去掉一个样式。
    pub fn without(mut self, style: Style) -> Self {
        self.mask &= !(1 << style as u8);
        self
    }

    /// 这个样式是否要上色（`Default` 永远是 `false` —— 它是底色）。
    pub const fn contains(self, style: Style) -> bool {
        style as u8 != 0 && (self.mask & (1 << style as u8)) != 0
    }

    /// 是否为空集。
    pub const fn is_empty(self) -> bool {
        self.mask == 0
    }
}

impl Default for StyleSet {
    fn default() -> Self {
        Self::ALL
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::StyleBits;

    /// 造一个「ASCII 行」的码元起点表：每字节一个码元。
    fn ascii_starts(len: usize) -> Vec<u32> {
        (0..=len as u32).collect()
    }

    fn scan_with(bits: StyleBits, overflow: Style, scanned: bool) -> Scan {
        Scan {
            bits,
            overflow,
            scanned,
            ..Default::default()
        }
    }

    #[test]
    fn successive_same_style_units_merge_into_one_run() {
        // 整行注释 → 1 个区间（不是 20 个）。这是「一行 3–5 次调用」的基础。
        let mut bits = StyleBits::default();
        bits.fill(0, 20, Style::Comment);
        let scan = scan_with(bits, Style::Default, true);
        let mut spans = Spans::new();
        spans.build(&scan, &ascii_starts(20), &StyleSet::ALL, false);
        assert_eq!(
            spans.as_slice(),
            &[Run {
                start: 0,
                end: 20,
                style: Style::Comment
            }]
        );
        assert_eq!(spans.draw_calls(20), 1);
    }

    #[test]
    fn default_coloured_units_produce_no_runs() {
        // 一整行普通代码：0 个区间（零成本），绘制 1 次。
        let scan = scan_with(StyleBits::default(), Style::Default, true);
        let mut spans = Spans::new();
        spans.build(&scan, &ascii_starts(10), &StyleSet::ALL, false);
        assert!(spans.is_empty());
        assert_eq!(spans.draw_calls(10), 1);
    }

    #[test]
    fn an_empty_line_needs_no_calls() {
        let scan = scan_with(StyleBits::default(), Style::Default, true);
        let mut spans = Spans::new();
        spans.build(&scan, &ascii_starts(0), &StyleSet::ALL, false);
        assert!(spans.is_empty());
        assert_eq!(spans.draw_calls(0), 0);
    }

    #[test]
    fn a_prescreened_line_has_no_runs() {
        // 预筛跳过的行（`scanned == false`）：整行默认色。
        let mut bits = StyleBits::default();
        bits.fill(0, 5, Style::Keyword); // 就算位图里有东西也不该用
        let scan = scan_with(bits, Style::Default, false);
        let mut spans = Spans::new();
        spans.build(&scan, &ascii_starts(5), &StyleSet::ALL, false);
        assert!(spans.is_empty());
    }

    #[test]
    fn cjk_units_still_split_at_unit_boundaries() {
        // "fn 世界()" —— 5 个字符、7 个码元（汉字是 1 码元 2 列）。
        // 字节：f(0) n(1) ' '(2) 世(3..6) 界(6..9) ((9) )(10)
        // 码元：0→f 1→n 2→空格 3→世 4→界 5→( 6→)
        let starts = vec![0u32, 1, 2, 3, 6, 9, 10, 11];
        let mut bits = StyleBits::default();
        bits.fill(0, 2, Style::Keyword); // "fn"
        let scan = scan_with(bits, Style::Default, true);
        let mut spans = Spans::new();
        spans.build(&scan, &starts, &StyleSet::ALL, false);
        // 关键字占码元 0..2；汉字与括号是默认色（函数名在 `(` 之前 —— 中文标识符
        // 后面紧跟 `(` 会被判成函数名，但这里位图只标了 `fn`）。
        assert_eq!(
            spans.as_slice(),
            &[Run {
                start: 0,
                end: 2,
                style: Style::Keyword
            }]
        );
        // 这条断言就是「CJK 不会错位」：若按字节切，`bits` 的 2 会落在码元 1.5 上。
        assert_eq!(spans.style_at(2), Style::Default);
        assert_eq!(spans.style_at(0), Style::Keyword);
    }

    #[test]
    fn clipped_lines_use_the_overflow_style() {
        // 一行 200 字节落在块注释里：位图只有前 64 字节，之后用 `overflow`。
        let mut bits = StyleBits::default();
        bits.fill(0, 64, Style::Comment);
        let scan = scan_with(bits, Style::Comment, true);
        let mut spans = Spans::new();
        spans.build(&scan, &ascii_starts(200), &StyleSet::ALL, false);
        assert_eq!(spans.len(), 1, "整行一个颜色 → 一个区间");
        assert_eq!(spans.as_slice()[0].end, 200);
        assert_eq!(spans.style_at(150), Style::Comment);
    }

    #[test]
    fn plain_tier_produces_no_runs_at_all() {
        // 纯文本档：一张空的 `StyleSet` 让所有样式降级为默认色。
        let mut bits = StyleBits::default();
        bits.fill(0, 10, Style::Keyword);
        bits.fill(10, 20, Style::String);
        let scan = scan_with(bits, Style::Default, true);
        let mut spans = Spans::new();
        spans.build(&scan, &ascii_starts(20), &StyleSet::NONE, false);
        assert!(spans.is_empty());
        assert_eq!(spans.draw_calls(20), 1);
    }

    #[test]
    fn structural_tier_keeps_only_structural_styles() {
        // 结构档：关键字 / 字符串 / 注释 / 数字 保留，函数名 / 元数据 / Markup 丢弃。
        let mut bits = StyleBits::default();
        bits.fill(0, 4, Style::Keyword); // 0..4   保留
        bits.fill(4, 8, Style::Function); // 4..8   丢弃
        bits.fill(8, 12, Style::String); // 8..12  保留
        let scan = scan_with(bits, Style::Default, true);
        let mut spans = Spans::new();
        spans.build(&scan, &ascii_starts(12), &StyleSet::STRUCTURAL, true);
        assert_eq!(
            spans.as_slice(),
            &[
                Run {
                    start: 0,
                    end: 4,
                    style: Style::Keyword
                },
                Run {
                    start: 8,
                    end: 12,
                    style: Style::String
                },
            ]
        );
        assert_eq!(spans.style_at(5), Style::Default, "函数名在结构档里不着色");
    }

    #[test]
    fn draw_calls_counts_the_default_gaps_too() {
        // `let x = "s";` 形态：关键字 + 默认 + 字符串 + 默认 = 4 次调用。
        let mut bits = StyleBits::default();
        bits.fill(0, 3, Style::Keyword); // "let"
        bits.fill(8, 11, Style::String); // "\"s\""
        let scan = scan_with(bits, Style::Default, true);
        let mut spans = Spans::new();
        spans.build(&scan, &ascii_starts(12), &StyleSet::ALL, false);
        assert_eq!(spans.len(), 2);
        assert_eq!(spans.draw_calls(12), 4);
    }

    #[test]
    fn run_len_is_half_open() {
        let r = Run {
            start: 3,
            end: 7,
            style: Style::Comment,
        };
        assert_eq!(r.len(), 4);
        assert!(!r.is_empty());
        assert!(Run {
            start: 3,
            end: 3,
            style: Style::Comment
        }
        .is_empty());
    }

    #[test]
    fn style_set_never_contains_default() {
        assert!(!StyleSet::ALL.contains(Style::Default));
        assert!(!StyleSet::STRUCTURAL.contains(Style::Default));
        assert!(StyleSet::ALL.contains(Style::Markup));
        assert!(!StyleSet::STRUCTURAL.contains(Style::Markup));
        assert!(StyleSet::NONE.is_empty());
    }
}
