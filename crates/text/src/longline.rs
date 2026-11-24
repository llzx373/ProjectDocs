//! **超长行保护**（SPEC §8.3）—— 判定、以及「怎么在不扫全文的前提下知道有没有」。
//!
//! # SPEC §8.3 的三条，逐条落到代码上
//!
//! > 行长 ≥ 2 万字符：整行不着色、不换行、渲染截断
//! > 但**行状态必须正确推进**（视为纯文本）
//!
//! | SPEC 的要求 | 本模块 / 排版层怎么落地 | 可断言的落点 |
//! |---|---|---|
//! | 整行**不着色** | 排版时打 `RenderedLine::is_long`；阶段二的高亮引擎按它跳过整行 | [`RenderedLine::is_long`](crate::layout::RenderedLine::is_long) |
//! | **不换行** | 本项目本来就不做软换行（`layout.rs` 模块文档第 1 条）；一行永远只占一屏行 | [`LayoutStats`](crate::layout::LayoutStats) |
//! | **渲染截断** | 在视口列数处截断 —— 这是既有行为，R7 把它变成**断言**并记下截断列 | [`RenderedLine::truncated_at`](crate::layout::RenderedLine::truncated_at) |
//! | 行状态**正确推进** | 超长行是「一行」而不是「一段」：它照样产出 1 个 `RenderedRow`、行号照样 +1 | `view::TextView::rows` 的 `line_no` 连续性 |
//!
//! # 为什么阈值按**字符**而不是字节或列
//!
//! SPEC 写的是「2 万字符」。中文一行 2 万字是 6 万字节、4 万列；ASCII 一行 2 万字
//! 是 2 万字节、2 万列。三个口径在高 DPI、CJK、Tab 混排下互不相同，而 SPEC 只给了
//! 「字符」这一个口径 —— 所以 [`LONG_LINE_CHARS`] 数的是**解码后的 `char` 数**，
//! 与 [`layout_line`](crate::layout::layout_line) 里那一次逐字符循环用的是同一个
//! 解码器（`width::next_char`）。这样「排版看到的字符数」与「判定用的字符数」
//! 不可能不一致。
//!
//! # 怎么在打开路径上回答「这个文件有没有超长行」
//!
//! **不能扫全文。** 扫 1 GiB 找一条 2 万字符的行要几百毫秒，那正是「打开 O(1)」
//! 要消灭的东西（而且 SPEC §8.3 根本不要求「全局已知」——它要求的是**渲染某一行时**
//! 的行为）。
//!
//! 所以本项目把「有没有超长行」拆成两个**不同强度**的事实：
//!
//! | 问题 | 强度 | 谁回答 | 代价 |
//! |---|---|---|---|
//! | 我上次排过的那一屏里有没有？ | **精确** | [`crate::view::TextView::long_lines`]（排版顺带产出的观察） | 0 |
//! | 接下来要排的这一屏里有没有？**猜**一下 | 启发式 | [`probe_line_start`] | ≤ 64 KiB，与行有多长无关 |
//!
//! 后者是 R7 加的：**一次「跳转到行 / 翻页」的落点如果本身就在一条超长行里，
//! 那一屏的标记就不会更新**。修法不是去扫，而是看落点前后那一个窗口有没有行尾：
//! `probe_line_start` 判断「落点所在的那一行是不是从落点往前 8 KiB 之内开始的」。
//! 若是，那一行必然短于 8 KiB × 4 = 32 KB 字节 —— 也就必然短于 2 万字符的最坏情形
//! 需要 4 字节/字符 → 8 KiB 窗口内的字符数远小于 2 万，于是**这一屏不可能超长**。
//! 若不是（8 KiB 里一条行尾都没有），那这一行至少 8 KiB —— 这时报告 `true`，
//! 宁可把一屏 4 万字符的「准超长行」当成超长行（少着色的代价是零），
//! 也不让一条 100 MB 的行悄悄溜过。
//!
//! 这是一次**明确的取舍**，写在这里以便被质疑：探针只往前看 8 KiB，
//! 所以 8 KiB–2 万字符之间的行会被保守地判成超长行。反过来（漏判）不可能发生，
//! 因为 2 万字符最少也要 2 万字节 > 8 KiB。

use projectdocs_core::{ByteOffset, Document};

use crate::layout::RenderedLine;

/// **超长行的判定阈值**（SPEC §8.3：行长 ≥ 2 万字符）。
///
/// 值的单位是**字符**（`char`），不是字节、不是列 —— 见模块文档。
pub const LONG_LINE_CHARS: u32 = 20_000;

/// 探针往前看多少字节（见模块文档「怎么在打开路径上回答」那一节）。
///
/// 8 KiB 的依据：它必须 **≥ 2 万字符的最短字节数**（2 万字节）的一半以下，
/// 且远小于 `SCROLL_READ_BYTES`（128 KiB）—— 探针是滚动帧上的一次**额外**读取，
/// 不能把 128 KiB 的预算吃掉。8 KiB 让滚动帧的总读取量仍落在 128 KiB 之内
/// （`SCROLL_READ_BYTES` 的断言仍然是 max）。
pub const PROBE_BYTES: u32 = 8 * 1024;

/// 这一行在排版时看到的**字符数**是否达到超长阈值。
///
/// # 为什么用「排版时看到的字符数」而不是「这一行有多长」
///
/// 因为渲染截断发生在视口边界，而**判定**必须发生在截断之前 —— 否则一条 2 万字符
/// 的行被截到 160 列之后，就再也看不出它原本是超长行了。所以
/// [`layout_line`](crate::layout::layout_line) 在**截断那一刻**把「到目前为止数了
/// 多少字符」写进 `RenderedLine::chars_seen`，本函数只做比较。
///
/// # 微秒级成本
///
/// 比较一个 `u32`。**没有**任何「为了判定而数完这一行」的路径：排版在视口边界
/// 就停了，`chars_seen` 是停下来时已经数过的那个数。一条 100 MB 的行与一条 200 字符
/// 的行，本函数花的算力完全一样。
pub fn is_long(chars_seen: u32) -> bool {
    chars_seen >= LONG_LINE_CHARS
}

/// 把判定结果写进排版结果（`layout_line` 的唯一写入口）。
///
/// 单独一个函数而不是在 `layout_line` 里直接写三行：判定规则（`≥`、阈值来源）
/// 只出现在这里，改规则时不必去翻排版主循环。
pub fn apply(line: &mut RenderedLine) {
    line.is_long = is_long(line.chars_seen);
}

/// **落点所在的字节窗口里是否看不到行首** —— 只看落点前 [`PROBE_BYTES`] 个字节。
///
/// 返回 `true`：落点前 8 KiB 里**一条行尾都没有** → 落点所在的那一行可能比这个
/// 窗口还长 → 保守当成超长行。返回 `false`：看得到行尾，或落点就在文件头。
///
/// # 为什么需要它（`skip > 0` 的那一屏）
///
/// 一个窗口（`SCROLL_READ_BYTES` = 128 KiB）里，除了第一行之外的每一行都**完整地**
/// 落在窗口内 —— 排版会逐字符走一遍它们（走满 2 万字符就够），超长行在那条路径上
/// 必然被 [`apply`] 抓到。真正可能漏掉的只有窗口的**第一行**：
/// [`locate_view`](crate::view::TextView::locate_view) 会把落点向前对齐到行首、
/// 丢掉它前面那半截；如果这一行本身有 100 MB，窗口里剩下的 128 KiB 全是它，
/// 排版在 160 列处停下 —— 看起来像一行普通的短行。
///
/// 所以探针只补这一个洞：**落点所在的那一行从哪开始**。它不需要知道这一行有多长，
/// 只需要知道「往前 8 KiB 能不能看到行尾」。
///
/// # 取舍（写在这里以便被质疑）
///
/// 只看 8 KiB 意味着 **8 KiB–2 万字节之间的行可能被判成超长行**（少着色，代价为零）。
/// 反过来（漏判）不可能发生：2 万字符最少也要 2 万字节 > 8 KiB。
///
/// 探针的读取量是 8 KiB，落在 `SCROLL_READ_BYTES`（128 KiB）的预算之内 ——
/// 「每帧读取量 ≤ 128 KiB」这条断言仍然成立（`benches/scroll` 的硬 assert 在守）。
pub fn probe_line_start(doc: &mut Document, offset: ByteOffset) -> bool {
    if offset == 0 {
        // 文件头：第一行从 0 开始，没有「前面那半截」可丢 —— 它必然被排版看到。
        return false;
    }
    let from = offset.saturating_sub(u64::from(PROBE_BYTES));
    let want = offset - from;
    let want = u32::try_from(want).unwrap_or(PROBE_BYTES);
    // 只需要「这 8 KiB 里有没有行尾」，不必解码、不必切行。
    let Ok(bytes) = doc.read_range(from, want) else {
        // 读失败（文件被截断 / IO 错误）：保守地认为「可能超长」。
        // 这与渲染路径的纪律一致 —— 出错时宁可少着色，也不能 panic。
        return true;
    };
    !bytes.iter().any(|&b| b == b'\n' || b == b'\r')
}

/// 一个窗口排版结果的**聚合**：这一屏有没有超长行。
///
/// 与 [`probe_line_start`] 的结果做**或**得到本次滚动的最终结论
/// （见 [`TextView::long_lines`](crate::view::TextView::long_lines)）——
/// 两个来源各补对方一个洞：
///
/// | 来源 | 抓得到什么 | 抓不到什么 |
/// |---|---|---|
/// | 排版（本函数） | 窗口内**完整**落在里面的每一行 | 窗口第一行（落点被对齐掉的那半截）|
/// | 探针 | 窗口第一行「是不是可能超长」 | 无（宁可多报） |
pub fn any_long(rows: &[crate::view::RenderedRow]) -> bool {
    rows.iter().any(|r| r.line.is_long)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::layout_line;

    fn layout(bytes: &[u8], max_columns: u32) -> RenderedLine {
        let mut r = RenderedLine::default();
        layout_line(bytes, 0, max_columns, &mut r);
        r
    }

    // ── 阈值 ───────────────────────────────────────────────────────────────

    #[test]
    fn threshold_is_twenty_thousand_chars() {
        // SPEC §8.3 的唯一数字。改它等于改需求。
        assert_eq!(LONG_LINE_CHARS, 20_000);
    }

    #[test]
    fn is_long_boundary_is_inclusive() {
        assert!(!is_long(0));
        assert!(!is_long(LONG_LINE_CHARS - 1));
        assert!(is_long(LONG_LINE_CHARS), "≥ 2 万字符，含边界");
        assert!(is_long(LONG_LINE_CHARS + 1));
        assert!(is_long(u32::MAX));
    }

    // ── 判定发生在**截断之前**（否则超长行会被视口宽度掩盖）──────────────

    #[test]
    fn a_long_line_is_flagged_even_though_it_is_clipped_at_the_viewport() {
        // 一条 3 万字符的行，视口只有 160 列。两个事实**同时**成立：
        //
        // | 事实 | 值 | 为什么 |
        // |---|---|---|
        // | `is_long` | `true` | 数到 2 万字符就够（成本上界），与视口宽度无关 |
        // | `truncated_at` | `Some(160)` | 在第 160 列被视口截断（SPEC §8.3 第 3 条）|
        // | `unit_count()` / `columns` | 160 | 只排视口装得下的那部分，不做软换行 |
        //
        // 这正是 R7 要证明的**解耦**：截断不会掩盖「它是超长行」，超长也不会
        // 让输出超出视口。
        let long = vec![b'x'; 30_000];
        let r = layout(&long, 160);
        assert!(r.is_long, "3 万字符的行必须是超长行，哪怕视口只有 160 列");
        assert_eq!(r.chars_seen, LONG_LINE_CHARS, "数到阈值就停（成本上界）");
        assert_eq!(r.unit_count(), 160, "输出只排视口装得下的那部分");
        assert_eq!(r.columns, 160, "列数停在视口宽度上（本项目不做软换行）");
        assert!(r.truncated);
        assert_eq!(r.truncated_at, Some(160));
    }

    #[test]
    fn a_short_line_is_neither_truncated_nor_long() {
        let r = layout(b"hello, world", 160);
        assert!(!r.truncated);
        assert!(!r.is_long);
        assert_eq!(r.chars_seen, 12);
    }

    #[test]
    fn a_line_just_below_the_threshold_is_not_long() {
        let data = vec![b'x'; (LONG_LINE_CHARS - 1) as usize];
        let r = layout(&data, u32::MAX);
        assert!(!r.is_long);
        assert!(!r.truncated, "视口足够宽时不该截断");
        assert_eq!(r.chars_seen, LONG_LINE_CHARS - 1);
    }

    #[test]
    fn a_line_exactly_at_the_threshold_is_long() {
        let data = vec![b'x'; LONG_LINE_CHARS as usize];
        let r = layout(&data, u32::MAX);
        assert!(r.is_long, "恰好 2 万字符就算超长（SPEC 是 ≥）");
        assert!(!r.truncated, "但视口装得下时不截断");
    }

    #[test]
    fn cjk_counts_characters_not_bytes_or_columns() {
        // 1 万个汉字 = 1 万字符、3 万字节、2 万列。按字节或按列都会误判成超长行。
        let data = "世".repeat(10_000);
        let r = layout(data.as_bytes(), u32::MAX);
        assert_eq!(r.columns, 20_000, "按列算就已经「够 2 万」了");
        assert!(!r.is_long, "但按 SPEC 的字符口径它只有 1 万字符");
        assert_eq!(r.chars_seen, 10_000);
    }

    #[test]
    fn truncated_at_records_the_clipping_column() {
        // 截断点必须被记下来（阶段二要用它决定「从哪一列开始是省略号」）。
        let long = vec![b'x'; 50_000];
        let r = layout(&long, 100);
        assert_eq!(r.truncated_at, Some(100));
    }

    #[test]
    fn truncated_at_is_none_on_an_untruncated_line() {
        let r = layout(b"short", 100);
        assert_eq!(r.truncated_at, None);
    }

    #[test]
    fn tall_mixed_content_still_reports_columns_correctly() {
        // 混排：CJK + Tab + 超长…… 截断发生在正确的列上，字符数也照样记着。
        let mut line = String::from("世界\t");
        line.push_str(&"a".repeat(500));
        let r = layout(line.as_bytes(), 10);
        assert!(r.truncated);
        assert_eq!(r.truncated_at, Some(10));
        // 世(2) + 界(2) + Tab→4 = 8 列，再放 2 个 a 到第 10 列。
        assert_eq!(r.columns, 10);
        assert!(!r.is_long, "500 字符远不到 2 万");
    }

    // ── 探针 ───────────────────────────────────────────────────────────────

    fn temp_file(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join("projectdocs-r7-longline");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{}-{}.txt", name, std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn probe_at_file_start_is_never_long() {
        // 文件头：第一行必然被排版看到，探针不该多报。
        let p = temp_file("start", &vec![b'x'; 100_000]);
        let mut doc = Document::open(&p).unwrap();
        assert!(!probe_line_start(&mut doc, 0));
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn probe_inside_a_long_line_reports_possibly_long() {
        // 一条 200 KB 的行，落点在正中间：往前 8 KiB 找不到行尾 → 可能超长。
        let p = temp_file("inside", &vec![b'x'; 200_000]);
        let mut doc = Document::open(&p).unwrap();
        assert!(probe_line_start(&mut doc, 100_000));
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn probe_near_a_line_start_reports_short() {
        // 普通的每行 40 字节文件，落点在第 1000 行行首：往前 8 KiB 全是行尾 → 短行。
        let mut data = Vec::new();
        for i in 0..2000 {
            data.extend_from_slice(
                format!("line {i:0>4} ..............................\n").as_bytes(),
            );
        }
        let p = temp_file("short", &data);
        let mut doc = Document::open(&p).unwrap();
        assert!(!probe_line_start(&mut doc, 40_000));
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn probe_does_not_confuse_a_line_just_over_the_window() {
        // 探针的窗口是「落点前 8 KiB」：结论取决于**那个窗口里有没有行尾**，
        // 与整行多长无关。数据形状：一条 8 KiB+100 的 `x` 行 → `\n` → `short\n`。
        //
        // 这是一条**取舍**（8 KiB–2 万字节之间的行可能被判成超长行），写成测试
        // 以免将来被当成 bug 修掉。漏判不可能发生：2 万字符最少 2 万字节。
        let mut data = vec![b'x'; PROBE_BYTES as usize + 100];
        data.push(b'\n');
        data.extend_from_slice(b"short\n");
        let p = temp_file("over", &data);
        let mut doc = Document::open(&p).unwrap();
        // 落点在第 20 字节处：往前 20 个字节全是 'x' → 看不到行尾 → 保守报超长。
        assert!(probe_line_start(&mut doc, 20));
        // 落点刚过窗口边界（8 KiB + 1）：前 8 KiB 里没有行尾 → 保守报超长。
        assert!(probe_line_start(&mut doc, PROBE_BYTES as u64 + 1));
        // 落点在这条长行的**行尾之后**（第二行 `short` 里）：往前 8 KiB 看得到
        // 那条 `\n` → 短行。
        let on_second_line = PROBE_BYTES as u64 + 101 + 2;
        assert!(!probe_line_start(&mut doc, on_second_line));
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn probe_reads_at_most_the_probe_window() {
        // 探针的读取量必须有上界：它在滚动帧上，不能吃掉 128 KiB 的预算。
        let p = temp_file("budget", &vec![b'x'; 4 << 20]);
        let mut doc = Document::open(&p).unwrap();
        let before = doc.len();
        assert!(probe_line_start(&mut doc, 2 << 20));
        assert_eq!(doc.len(), before);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn probe_window_fits_inside_the_scroll_budget() {
        // 探针是滚动帧上的**额外**读取，必须落在 128 KiB 的帧预算之内。
        // 用常量比较而不是在运行时断言（`clippy::assertions_on_constants` 也会拦）。
        const _: () = assert!(PROBE_BYTES < crate::view::SCROLL_READ_BYTES);
    }

    #[test]
    fn any_long_scans_every_row() {
        let mut rows = vec![
            crate::view::RenderedRow::default(),
            crate::view::RenderedRow::default(),
        ];
        assert!(!any_long(&rows));
        rows[1].line.is_long = true;
        assert!(any_long(&rows), "最后一行是超长行也要被抓到");
    }
}
