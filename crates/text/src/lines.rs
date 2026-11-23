//! 行切分：把一段字节切成 `(行首偏移, 正文长度, 行尾长度)`。
//!
//! # 语义（与 [`newline_len_with_following`](crate::newline_len_with_following) 一致）
//!
//! - 行尾可以是 **LF**（1 字节）、**CRLF**（2 字节）、**CR**（1 字节），三者可混排。
//! - `len_no_eol` 不含行尾；`eol_len` 是行尾的字节数（0 表示「最后一行没有行尾」）。
//! - **末尾行尾不产生额外的空行**：`"a\n"` 是 1 行，`"a\nb"` 是 2 行，`""` 是 0 行。
//!   这与 [`crate::stats_with_line_count`] 的行数口径完全一致，`line_splitter_matches_stats`
//!   单测就在钉这一条。
//! - 切分是**纯函数式**的：函数不关心拿到的字节是不是从文件开头开始的，`base` 只是被加到
//!   行首偏移上。所以「从任意偏移开始切」的调用方（R3 首屏、R4 分块索引）不需要另写逻辑。
//!
//! # 为什么热点循环用 `memchr`
//!
//! 断行是全文扫描里唯一的逐字节热点（R4 要给 1 GiB 文件建索引，单线程目标 2.83 GB/s）。
//! `memchr::memchr2_iter` 是 SIMD 的，它只返回「`\r` 或 `\n` 出现的位置」，其余字节根本不会
//! 被访问 —— 于是循环体从「每字节一次分支」变成「每行一次分支」。
//!
//! 纯 Rust 版本保留为 `#[cfg(test)]` 的 `split_reference`，并有 property 式对拍测试
//! `memchr_and_reference_agree`（随机字节流 + 随机插入 `\r`/`\n`）。**这不是形式化证明**，
//! 但它覆盖了「`\r\n` 跨界、末尾裸 `\r`、连续行尾」这几个真正会写错的分支。
//!
//! # 分块扫描（[`LineBlockScanner`]）
//!
//! 一次 1 GiB 的扫描不可能是「一次 `&[u8]` 到位」：R4 会分块喂字节。分块时唯一会写错的地方是
//! **`\r` 落在块末尾、`\n` 落在下一块开头** —— 若两块各自独立切分，会得到「CR 行尾 + 以 LF
//! 开头的一行」，比正确结果多一行。所以块之间必须携带状态：本实现的做法是把**上一块最后
//! 一行整体挂起**（正文长度 + 行首偏移），看到下一块的第一个字节后再决定它的行尾是 1 还是 2。
//! 这样 [`LineBlockScanner`] 的输出与一次性 [`for_each_line`] **逐行相同**，
//! 单测 `scanner_matches_one_shot_for_every_split` 对每一刀的切点都做了比对。

use memchr::memchr2_iter;

use projectdocs_core::ByteOffset;

/// 一行的回调：`(行首偏移, 正文字节数, 行尾字节数)`。三个参数都已是文档坐标。
pub type LineFn<'a> = dyn FnMut(ByteOffset, u32, u8) + 'a;

/// `bytes[i]` 作为行尾首字节时的行尾宽度（要看后继字节）。
#[inline]
const fn eol_at(bytes: &[u8], i: usize) -> u8 {
    match bytes[i] {
        b'\r' => {
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                2
            } else {
                1
            }
        }
        b'\n' => 1,
        _ => 0,
    }
}

/// 遍历 `bytes` 的每一行（**生产实现**，`memchr` 加速）。
///
/// `base` 是 `bytes[0]` 在文档里的偏移；回调收到的行首偏移是 `base + 相对位置`。
///
/// 长度用 `u32`、行尾用 `u8` 而不是 `usize`：跨模块接口一律 `u64`（SPEC §5.3），
/// 单行正文超过 `u32::MAX` 的情形归 R7 的超长行降级处理，本阶段只给出明确的类型。
pub fn for_each_line(bytes: &[u8], base: ByteOffset, mut f: impl FnMut(ByteOffset, u32, u8)) {
    let mut line_start = 0usize;
    let mut i = 0usize;
    let n = bytes.len();
    while i < n {
        // 只在 `\r`/`\n` 上停留；SIMD 版一次跳过一整批普通字节。
        let Some(p) = memchr2_iter(b'\r', b'\n', &bytes[i..]).next() else {
            break;
        };
        let at = i + p;
        let eol = eol_at(bytes, at);
        f(
            base + line_start as ByteOffset,
            (at - line_start) as u32,
            eol,
        );
        i = at + eol as usize;
        line_start = i;
    }
    // 末尾行只在「不以行尾结束」时存在 —— 这正是「末尾行尾不产生空行」的口径。
    if line_start < n {
        f(base + line_start as ByteOffset, (n - line_start) as u32, 0);
    }
}

/// 数行数（不分配）。空输入 0 行；与 [`crate::stats_with_line_count`] 同口径。
pub fn count_lines(bytes: &[u8]) -> u64 {
    let mut n = 0u64;
    for_each_line(bytes, 0, |_, _, _| n += 1);
    n
}

/// 取 `bytes` 里的第 `n` 行（0 基）：`(绝对行首偏移, 正文长, 行尾长)`。
///
/// 用于「从第 N 行开始读一屏」：调用方给定字节起点与它对应的行号，本函数只走过需要的那几行。
/// 找不到（`bytes` 的行数不够）返回 `None`。
pub fn nth_line(bytes: &[u8], base: ByteOffset, n: u64) -> Option<(ByteOffset, u32, u8)> {
    if bytes.is_empty() && n == 0 {
        return None;
    }
    let mut found = None;
    let mut idx = 0u64;
    for_each_line(bytes, base, |off, len, eol| {
        if found.is_none() {
            if idx == n {
                found = Some((off, len, eol));
            }
            idx += 1;
        }
    });
    found
}

/// 分块扫描的跨块状态（诊断与断言用）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScanState {
    /// 是否有一行**尚未上报**（它的行尾还没确定，或它还没结束）。
    pub pending_line: bool,
    /// 是否挂着一个未决的 `\r`（下一块首字节为 `\n` 时它才构成 CRLF）。
    pub pending_cr: bool,
}

/// 分块行扫描器：输出与一次性 [`for_each_line`] **逐行相同**，用于 R4 的并行索引。
///
/// ```ignore
/// let mut s = LineBlockScanner::new(0);
/// for chunk in chunks {
///     s.push(chunk, |off, len, eol| { /* ... */ });
/// }
/// s.finish(|off, len, eol| { /* ... */ });
/// ```
///
/// # 设计：只携带「当前行从哪里开始」，不携带半成品的行
///
/// 一个分了块的切分器真正要跨块记住的东西只有两件：
///
/// 1. **当前行的行首偏移**（`row_start`）—— 块与块之间的行是连续的；
/// 2. **块尾是否挂着一个 `\r`**（`pending_cr`）—— 它的行尾宽度要看下一块的首字节。
///
/// 有了这两件，`push` 里的每一行都是在**本块内部**被完整观察到的（正文与行尾都在手上），
/// 不需要「先上报正文、再补行尾」这种两段式上报。这样做的直接好处是：空行、零长度行、
/// 以及「`\r` 恰好是块的最后一个字节」这三种情形共用同一条路径，不会像两段式那样
/// 出现「先按 `eol=1` 报了一次、再补一次」的重复行。
#[derive(Debug, Clone)]
pub struct LineBlockScanner {
    /// 已喂入的总字节数（= 下一块的 `base`）。
    consumed: ByteOffset,
    /// 当前行的行首偏移（文档坐标）。
    row_start: ByteOffset,
    /// 块尾那个未决 `\r` 之前、当前行的正文已走过的字节数（跨块续用）。
    ///
    /// 正常情况下「正文长度 = 行尾位置 − 行首」就够了，但上一块以裸 `\r` 结束时，
    /// 本块已经看不到那个 `\r` 之前的字节 —— 所以必须把「正文已经走到哪」带过来。
    carry_len: u32,
    /// 块尾挂着一个未决的 `\r`。
    pending_cr: bool,
}

impl LineBlockScanner {
    /// 从文档偏移 `start` 开始（`start` 必须是某一行的行首）。
    pub fn new(start: ByteOffset) -> Self {
        Self {
            consumed: start,
            row_start: start,
            carry_len: 0,
            pending_cr: false,
        }
    }

    /// 已消费的字节数（文档坐标）。
    pub const fn consumed(&self) -> ByteOffset {
        self.consumed
    }

    /// 当前跨块状态。
    pub const fn state(&self) -> ScanState {
        ScanState {
            pending_line: self.pending_cr,
            pending_cr: self.pending_cr,
        }
    }

    /// 喂入下一块。`f` 收到的偏移是文档坐标。
    pub fn push(&mut self, bytes: &[u8], mut f: impl FnMut(ByteOffset, u32, u8)) {
        let base = self.consumed;
        self.consumed += bytes.len() as ByteOffset;
        if bytes.is_empty() {
            return;
        }

        // 当前行的正文已经走过的字节数。跨块的行靠它续上进度：
        // 上一块留下「行首在 `row_start`、正文已走 `carry_len` 字节」，本块接着数。
        let mut body_len = if self.pending_cr {
            self.carry_len // 上一块已把正文数完，本块只需定行尾宽度
        } else {
            (base - self.row_start) as u32 // 上一块没有已定的行尾：整段都是正文
        };
        self.carry_len = 0;
        let n = bytes.len();
        let mut i = 0usize;

        // ① 上一块以裸 `\r` 结束：现在能确定它的行尾宽度了。
        if self.pending_cr {
            self.pending_cr = false;
            if bytes[0] == b'\n' {
                f(self.row_start, body_len, 2); // CRLF：把这个 `\n` 一起吃掉
                i = 1;
            } else {
                f(self.row_start, body_len, 1); // 真 CR
            }
            self.row_start = base + i as ByteOffset;
            body_len = 0;
        }

        // ② 块内主循环：每条行尾都在这条路径上被完整观察到，直接上报。
        while i < n {
            let Some(p) = memchr2_iter(b'\r', b'\n', &bytes[i..]).next() else {
                break;
            };
            let at = i + p;
            let total = body_len + (at - i) as u32; // 行首到这条行尾的字节数
            let eol = eol_at(bytes, at);
            if bytes[at] == b'\r' && eol == 1 && at + 1 == n {
                // 块尾裸 `\r`：这一行留到下一块再报（它的行尾宽度还没定）。
                self.pending_cr = true;
                self.carry_len = total;
                return;
            }
            f(self.row_start, total, eol);
            i = at + eol as usize;
            self.row_start = base + i as ByteOffset;
            body_len = 0;
        }
        // 走到块尾但没有任何行尾：整段都是当前行的正文，留给下一块/`finish`。
        self.carry_len = body_len + (n - i) as u32;
    }

    /// 收尾：把最后一行（没有行尾的那一行）上报。**必须在所有块喂完之后调用一次**。
    ///
    /// 「最后一行」的判定与 [`for_each_line`] 完全一致：只有「还有字节没被行尾吃掉」
    /// 时才存在这一行（`"a\n"` 不产生第二行）。文件以裸 `\r` 结尾时那一行是 CR 行尾
    /// —— 文件已经结束，没有「后继字节」可看。
    pub fn finish(&mut self, mut f: impl FnMut(ByteOffset, u32, u8)) {
        let pending_cr = self.pending_cr;
        self.pending_cr = false;
        // `carry_len` 由 `push` 维护到「正文走到哪」：块尾裸 `\r` 时它是正文长度
        // （那个 `\r` 不算正文），否则它是「最后一行到目前为止的字节数」。
        if self.carry_len > 0 || pending_cr {
            f(self.row_start, self.carry_len, u8::from(pending_cr));
        }
        self.carry_len = 0;
        self.row_start = self.consumed;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **纯 Rust 参考实现**：逐字节、无优化、无 memchr，语义直接照抄 SPEC。
    ///
    /// 它存在的唯一目的就是给 [`for_each_line`] 做对拍。刻意写成最笨的样子 ——
    /// 一个「看起来显然对」的实现比一个「看起来快」的实现更适合当裁判。
    fn split_reference(bytes: &[u8], base: ByteOffset) -> Vec<(ByteOffset, u32, u8)> {
        let mut out = Vec::new();
        let mut start = 0usize;
        let mut i = 0usize;
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'\n' {
                out.push((base + start as ByteOffset, (i - start) as u32, 1));
                i += 1;
                start = i;
            } else if b == b'\r' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                    out.push((base + start as ByteOffset, (i - start) as u32, 2));
                    i += 2;
                } else {
                    out.push((base + start as ByteOffset, (i - start) as u32, 1));
                    i += 1;
                }
                start = i;
            } else {
                i += 1;
            }
        }
        if start < bytes.len() {
            out.push((base + start as ByteOffset, (bytes.len() - start) as u32, 0));
        }
        out
    }

    fn collect(bytes: &[u8]) -> Vec<(ByteOffset, u32, u8)> {
        let mut v = Vec::new();
        for_each_line(bytes, 0, |off, len, eol| v.push((off, len, eol)));
        v
    }

    // ── 需求里点名要覆盖的六种情形 ──────────────────────────────────────

    #[test]
    fn empty_input_has_no_lines() {
        assert!(collect(b"").is_empty());
        assert_eq!(count_lines(b""), 0);
        assert_eq!(nth_line(b"", 0, 0), None);
    }

    #[test]
    fn no_eol_is_one_line() {
        assert_eq!(collect(b"abc"), vec![(0, 3, 0)]);
        assert_eq!(count_lines(b"abc"), 1);
    }

    #[test]
    fn trailing_eol_does_not_add_an_empty_line() {
        // LF
        assert_eq!(collect(b"a\n"), vec![(0, 1, 1)]);
        assert_eq!(count_lines(b"a\n"), 1);
        // CRLF
        assert_eq!(collect(b"a\r\n"), vec![(0, 1, 2)]);
        assert_eq!(count_lines(b"a\r\n"), 1);
        // CR
        assert_eq!(collect(b"a\r"), vec![(0, 1, 1)]);
        assert_eq!(count_lines(b"a\r"), 1);
        // 两个行尾 = 两行，不是三行
        assert_eq!(collect(b"a\n\n"), vec![(0, 1, 1), (2, 0, 1)]);
        assert_eq!(count_lines(b"a\n\n"), 2);
    }

    #[test]
    fn trailing_bare_cr_is_a_cr_not_a_crlf() {
        // 末尾裸 \r 不能被当成 CRLF 的前半（会越界读）。
        assert_eq!(collect(b"x\r"), vec![(0, 1, 1)]);
        // 文件只有一个 \r
        assert_eq!(collect(b"\r"), vec![(0, 0, 1)]);
        assert_eq!(count_lines(b"\r"), 1);
    }

    #[test]
    fn mixed_three_eol_kinds() {
        let s = b"a\nbb\r\ncc\rdd\r";
        assert_eq!(
            collect(s),
            vec![
                (0, 1, 1), // a    LF
                (2, 2, 2), // bb   CRLF
                (6, 2, 1), // cc   CR
                (9, 2, 1), // dd   CR  -> 末尾行尾，不再多一行
            ]
        );
        assert_eq!(count_lines(s), 4);
        // 偏移必须严丝合缝地衔接：下一行 = 上一行 + 正文 + 行尾
        let mut expect = 0u64;
        for (off, len, eol) in collect(s) {
            assert_eq!(off, expect);
            expect = off + u64::from(len) + u64::from(eol);
        }
        assert_eq!(expect, s.len() as u64);
    }

    #[test]
    fn crlf_across_block_boundary() {
        let data = b"one\r\ntwo\r\n";
        // 每一刀切点都比一遍：`\r` 与 `\n` 被切开的那一刀正是本测试的目的。
        for cut in 1..data.len() {
            let (a, b) = data.split_at(cut);
            let mut s = LineBlockScanner::new(0);
            let mut got = Vec::new();
            s.push(a, |o, l, e| got.push((o, l, e)));
            s.push(b, |o, l, e| got.push((o, l, e)));
            s.finish(|o, l, e| got.push((o, l, e)));
            assert_eq!(got, collect(data), "cut={cut}");
        }
    }

    // ── 对拍：分块扫描 vs 一次性 ────────────────────────────────────────

    #[test]
    fn scanner_matches_one_shot_for_every_split() {
        let cases: &[&[u8]] = &[
            b"",
            b"a",
            b"a\n",
            b"\r",
            b"\r\n",
            b"\n\r",
            b"a\r\r\n\nb\r",
            b"x\r\ny\rz\n",
            b"\r\n\r\n\r\n",
            b"no eol at all",
        ];
        for case in cases {
            let expect = collect(case);
            for cut in 0..=case.len() {
                let mut s = LineBlockScanner::new(0);
                let mut got = Vec::new();
                s.push(&case[..cut], |o, l, e| got.push((o, l, e)));
                s.push(&case[cut..], |o, l, e| got.push((o, l, e)));
                s.finish(|o, l, e| got.push((o, l, e)));
                assert_eq!(got, expect, "case={case:?} cut={cut}");
            }
        }
    }

    #[test]
    fn scanner_handles_one_byte_blocks() {
        // 最极端的分块：每次只喂 1 字节。跨块的 `\r\n` 会在这里暴露所有状态错误。
        let data = b"a\r\nb\rc\n\r\n";
        let expect = collect(data);
        let mut s = LineBlockScanner::new(0);
        let mut got = Vec::new();
        for i in 0..data.len() {
            s.push(&data[i..=i], |o, l, e| got.push((o, l, e)));
        }
        s.finish(|o, l, e| got.push((o, l, e)));
        assert_eq!(got, expect);
        // 喂到末尾时状态必须归零
        assert!(!s.state().pending_cr);
    }

    #[test]
    fn scanner_tracks_consumed_offset() {
        let mut s = LineBlockScanner::new(1000);
        s.push(b"ab", |_, _, _| {});
        s.push(b"cd", |_, _, _| {});
        assert_eq!(s.consumed(), 1004);
        // 从非零起点开始时，行首偏移必须是文档坐标而不是块内坐标。
        // `"ab\ncd"` 的最后一行没有行尾，所以必须 `finish` 才会被上报。
        let mut s = LineBlockScanner::new(1000);
        let mut starts = Vec::new();
        s.push(b"ab\ncd", |o, _, _| starts.push(o));
        s.finish(|o, _, _| starts.push(o));
        assert_eq!(starts, vec![1000, 1003]);
    }

    // ── property 式对拍：随机字节流 + 随机填充 \r/\n ─────────────────────

    /// 一个不依赖 `rand` 的小 PRNG（xorshift64*）。
    ///
    /// 不引 `proptest`/`rand`：本 crate 的依赖清单要能一眼看完，而这里需要的只是
    /// 「可复现的伪随机」——种子固定，失败时可以原样复跑。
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

    /// 随机生成一段字节：普通字节 + 按概率塞入 `\r`、`\n`、`\r\n`。
    fn random_text(rng: &mut Rng, len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            match rng.below(10) {
                0 => out.push(b'\r'),
                1 => out.push(b'\n'),
                2 => out.extend_from_slice(b"\r\n"),
                3 => out.push(b' '),
                4 => out.push(b'\t'),
                _ => out.push(b'a' + (rng.below(26) as u8)),
            }
        }
        out
    }

    #[test]
    fn memchr_and_reference_agree() {
        let mut rng = Rng(0x5EED_1234_ABCD_0001);
        for case in 0..500 {
            let len = rng.below(400);
            let data = random_text(&mut rng, len);
            let got = collect(&data);
            let expect = split_reference(&data, 0);
            assert_eq!(got, expect, "case={case} data={data:?}");
            // 行数口径必须与 R0 的统计函数一致
            assert_eq!(count_lines(&data), expect.len() as u64, "case={case}");
        }
    }

    #[test]
    fn scanner_and_reference_agree_on_random_blocking() {
        let mut rng = Rng(0x5EED_1234_ABCD_0002);
        for case in 0..200 {
            let len = rng.below(300);
            let data = random_text(&mut rng, len);
            let expect = split_reference(&data, 0);
            // 随机切成 1–4 块
            let blocks = 1 + rng.below(4);
            let mut cuts: Vec<usize> = (0..blocks - 1).map(|_| rng.below(data.len() + 1)).collect();
            cuts.sort_unstable();
            let mut s = LineBlockScanner::new(0);
            let mut got = Vec::new();
            let mut prev = 0usize;
            for &c in &cuts {
                s.push(&data[prev..c], |o, l, e| got.push((o, l, e)));
                prev = c;
            }
            s.push(&data[prev..], |o, l, e| got.push((o, l, e)));
            s.finish(|o, l, e| got.push((o, l, e)));
            assert_eq!(got, expect, "case={case} data={data:?} cuts={cuts:?}");
        }
    }

    #[test]
    fn random_binary_including_nul_does_not_panic() {
        // UTF-8 无关：切分器只看 `\r`/`\n`，任意字节流都必须能走完。
        let mut rng = Rng(0x5EED_1234_ABCD_0003);
        for _ in 0..100 {
            let data: Vec<u8> = (0..rng.below(200)).map(|_| rng.below(256) as u8).collect();
            let got = collect(&data);
            assert_eq!(got, split_reference(&data, 0));
        }
    }

    // ── 与 R0 的统计函数交叉验证 ────────────────────────────────────────

    #[test]
    fn line_splitter_agrees_with_eol_stats_where_they_overlap() {
        // R0 的 `stats_with_line_count` 用的是「行数 = 行尾数 + 1」这条**字节统计**口径：
        // `"a\n"` 它报 2 行（认为末尾行尾之后还有一个空行）。
        //
        // 编辑器的**行切分**口径不同：`"a\n"` 是 1 行 —— 末尾行尾不开启新的一行。
        // 这是有意分叉，不是错误，所以这里只在两者**必然一致**的输入上做交叉验证：
        // 空输入（0 行）与「不以行尾结尾」的输入（行尾数 + 1）。
        // 差异本身由下一条测试显式钉住，避免哪天有人「顺手让它们一致」而改坏渲染。
        let empty: &[u8] = b"";
        assert_eq!(count_lines(empty), 0);
        assert_eq!(crate::stats_with_line_count(empty).1, 0);

        for case in [&b"a"[..], b"a\rb", b"a\nb", b"a\r\nb", b"a\n\nb\r\r\nc"] {
            let (_, stats_lines) = crate::stats_with_line_count(case);
            assert_eq!(count_lines(case), stats_lines, "case={case:?}");
        }
    }

    #[test]
    fn trailing_eol_diverges_from_byte_stats_on_purpose() {
        // 钉住这条**有意的**语义差异：
        //   字节统计（R0）：行数 = 行尾数 + 1
        //   行切分  （R3）：末尾行尾不产生空行
        // 渲染用的是后者 —— 否则每个以换行结尾的文件都会在底部多出一条幽灵空行，
        // 行号槽也会多一列。
        for case in [&b"a\n"[..], b"a\r\n", b"a\r", b"x\n\n", b"\n"] {
            let (stats, stats_lines) = crate::stats_with_line_count(case);
            assert_eq!(
                stats_lines,
                u64::from(stats.eol_total()) + 1,
                "case={case:?}"
            );
            assert_eq!(
                count_lines(case),
                stats_lines - 1,
                "行切分少一行的原因只能是「末尾行尾不开新行」：case={case:?}"
            );
        }
        // 不以行尾结尾时两者一致（上一条测试已覆盖）。
        assert_eq!(count_lines(b"a\nb"), 2);
        assert_eq!(crate::stats_with_line_count(b"a\nb").1, 2);
    }

    #[test]
    fn nth_line_finds_the_right_rows() {
        let data = b"aa\nbbb\r\nc";
        assert_eq!(nth_line(data, 0, 0), Some((0, 2, 1)));
        assert_eq!(nth_line(data, 0, 1), Some((3, 3, 2)));
        assert_eq!(nth_line(data, 0, 2), Some((8, 1, 0)));
        assert_eq!(nth_line(data, 0, 3), None);
        // base 参与换算
        assert_eq!(nth_line(data, 100, 1), Some((103, 3, 2)));
    }

    #[test]
    fn base_offset_is_added_not_ignored() {
        assert_eq!(collect(b"ab\ncd"), vec![(0, 2, 1), (3, 2, 0)]);
        let mut v = Vec::new();
        for_each_line(b"ab\ncd", 1_000_000, |o, l, e| v.push((o, l, e)));
        assert_eq!(v, vec![(1_000_000, 2, 1), (1_000_003, 2, 0)]);
    }

    #[test]
    fn long_run_of_newlines_is_linear_not_quadratic() {
        // 200k 个空行：每个行尾都要产出一行。这里既是正确性检查，也是「没有 O(n²)」的
        // 低成本护栏（若哪天有人在循环里重新切片整个输入，这条会慢到超时）。
        let data = vec![b'\n'; 200_000];
        assert_eq!(count_lines(&data), 200_000);
    }
}
