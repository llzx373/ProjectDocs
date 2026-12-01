//! 行索引的单测。
//!
//! 三组要求（本需求点名）：
//!
//! 1. **两级与只有 L1 时的结果一致** —— 同一个偏移，`ensure_l2` 前后答案必须相同；
//! 2. **并行与串行一致** —— 切点专门挑在 `\r\n` 中间，逐字节对拍；
//! 3. **取消** —— 保留已完成部分、`complete == false`、行号变估算。

use super::*;

use projectdocs_testutil::process_dir;
use std::path::PathBuf;
use std::sync::atomic::AtomicU32;

static SEQ: AtomicU32 = AtomicU32::new(0);

/// 临时文件。落在仓库内的 `.pdc-tmp/`（见 `projectdocs-testutil`：
/// 本机的测试二进制写 `%TEMP%` 会被拒，写仓库内正常）。
struct TempFile {
    path: PathBuf,
}

impl TempFile {
    fn new(name: &str, bytes: &[u8]) -> Self {
        let dir = process_dir("core/index");
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("{name}-{}-{n}.bin", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        Self { path }
    }

    fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// 可复现的小 PRNG（xorshift64*）。不引 `rand`：种子固定，失败可原样复跑。
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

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

/// 随机文本：普通字节 + 按概率塞入 `\r` / `\n` / `\r\n`。
fn random_text(rng: &mut Rng, len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        match rng.below(10) {
            0 => out.push(b'\r'),
            1 => out.push(b'\n'),
            2 => out.extend_from_slice(b"\r\n"),
            3 => out.push(b' '),
            _ => out.push(b'a' + (rng.below(26) as u8)),
        }
    }
    out
}

/// 构建（默认线程池 = 核数）。
fn build(doc: &mut Document) -> LineIndex {
    IndexBuild::new().build(doc, None).unwrap()
}

/// 纯 Rust 参考实现：数 `[start, end)` 的**完整**行尾（CRLF 算 1）。
///
/// 「完整」的口径见 `count_eols_in` 的文档：行尾占 `[首字节, 首字节+宽度)`，
/// 它属于本范围的条件是整条都落在范围内。这决定了「偏移在 CRLF 中间」
/// （例如 `\n` 那一字节）仍属于上一行。
///
/// 本项目里唯一「看起来显然对」的裁判 —— **刻意不用**生产代码里的 `EolCounter`，
/// 否则对拍就成了自证。
fn reference_eols(data: &[u8], start: u64, end: u64) -> u64 {
    let start = start as usize;
    let end = (end as usize).min(data.len());
    let mut n = 0u64;
    let mut i = start;
    while i < end {
        match data[i] {
            b'\r' => {
                let w = if i + 1 < data.len() && data[i + 1] == b'\n' {
                    2
                } else {
                    1
                };
                // 整条行尾必须落在 [start, end) 内
                if i + w <= end {
                    n += 1;
                }
                i += w;
            }
            b'\n' => {
                n += 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    n
}

/// 参考实现的行数（与 `for_each_line` 同口径：末尾行尾不产生空行）。
fn reference_total_lines(data: &[u8]) -> u64 {
    if data.is_empty() {
        return 0;
    }
    let ends_with_eol = matches!(data.last(), Some(b'\n') | Some(b'\r'));
    reference_eols(data, 0, data.len() as u64) + u64::from(!ends_with_eol)
}

/// 参考实现：第 `line` 行的行首偏移。
fn reference_offset_of_line(data: &[u8], line: u64) -> Option<u64> {
    if line == 0 {
        return (!data.is_empty()).then_some(0);
    }
    let mut seen = 0u64;
    let mut i = 0usize;
    while i < data.len() {
        let w = match data[i] {
            b'\r' if i + 1 < data.len() && data[i + 1] == b'\n' => 2,
            b'\r' | b'\n' => 1,
            _ => {
                i += 1;
                continue;
            }
        };
        seen += 1;
        i += w;
        if seen == line {
            return (i < data.len()).then_some(i as u64);
        }
    }
    None
}

// ── 基础结构 ────────────────────────────────────────────────────────────

#[test]
fn anchor_is_sixteen_bytes() {
    // SPEC §5.2 写死 16 字节：这是「1 TB 索引 262 KB」的来源，值得钉住。
    assert_eq!(std::mem::size_of::<Anchor>(), 16);
}

#[test]
fn empty_file_has_zero_lines_and_one_sentinel_anchor() {
    let f = TempFile::new("empty", b"");
    let mut doc = Document::open(f.path()).unwrap();
    let idx = build(&mut doc);
    assert!(idx.is_complete());
    assert_eq!(idx.total_lines(), Some(0));
    // 只有文件尾哨兵
    assert_eq!(idx.anchor_count(), 1);
    assert_eq!(
        idx.anchors()[0],
        Anchor {
            byte_offset: 0,
            line_no: 0
        }
    );
}

#[test]
fn single_line_without_eol_is_one_line() {
    let f = TempFile::new("one-line", b"abc");
    let mut doc = Document::open(f.path()).unwrap();
    let idx = build(&mut doc);
    assert_eq!(idx.total_lines(), Some(1));
}

#[test]
fn trailing_eol_does_not_add_an_empty_line() {
    // 与 `projectdocs_text::lines` 同口径：`"a\n"` 是 1 行，不是 2 行。
    for case in [&b"a\n"[..], b"a\r\n", b"a\r"] {
        let f = TempFile::new("tail", case);
        let mut doc = Document::open(f.path()).unwrap();
        let idx = build(&mut doc);
        assert_eq!(idx.total_lines(), Some(1), "case={case:?}");
    }
}

#[test]
fn leading_eol_is_an_empty_first_line() {
    // `"\na"` 是 2 行：第一行是空的。
    let f = TempFile::new("lead", b"\na");
    let mut doc = Document::open(f.path()).unwrap();
    let idx = build(&mut doc);
    assert_eq!(idx.total_lines(), Some(2));
}

#[test]
fn total_lines_matches_reference_on_random_text() {
    let mut rng = Rng::new(0x5EED_0001);
    for case in 0..60 {
        let data = {
            let n = 1 + rng.below(5000);
            random_text(&mut rng, n)
        };
        let f = TempFile::new("total", &data);
        let mut doc = Document::open(f.path()).unwrap();
        let idx = build(&mut doc);
        assert_eq!(
            idx.total_lines(),
            Some(reference_total_lines(&data)),
            "case={case} data={:?}",
            String::from_utf8_lossy(&data)
        );
    }
}

// ── 查询：line_of_offset / offset_of_line ──────────────────────────────

#[test]
fn line_of_offset_is_exact_on_a_small_file() {
    let data = b"aa\nbbb\r\nc";
    let f = TempFile::new("lookup", data);
    let mut doc = Document::open(f.path()).unwrap();
    let idx = build(&mut doc);

    // 偏移 2（第一个 `\n`）属于第 0 行：行尾属于它结束的那一行。
    for (off, want) in [(0u64, 0u64), (1, 0), (2, 0), (3, 1), (6, 1), (7, 1), (8, 2)] {
        let got = idx.line_of_offset(off, &mut doc);
        assert_eq!(got.line, want, "offset={off}");
        assert!(got.exact, "完整索引必须给精确值：offset={off}");
    }
}

#[test]
fn line_of_offset_agrees_with_reference_across_the_whole_file() {
    let mut rng = Rng::new(0x5EED_0002);
    for case in 0..25 {
        let data = {
            let n = 1 + rng.below(3000);
            random_text(&mut rng, n)
        };
        let f = TempFile::new("scan", &data);
        let mut doc = Document::open(f.path()).unwrap();
        let idx = build(&mut doc);
        for off in 0..=data.len() as u64 {
            let want = reference_eols(&data, 0, off);
            let got = idx.line_of_offset(off, &mut doc);
            assert_eq!(
                got.line, want,
                "case={case} offset={off} exact={}",
                got.exact
            );
        }
    }
}

#[test]
fn offset_of_line_is_the_inverse_of_line_of_offset() {
    let mut rng = Rng::new(0x5EED_0003);
    for case in 0..25 {
        let data = {
            let n = 1 + rng.below(3000);
            random_text(&mut rng, n)
        };
        let f = TempFile::new("inverse", &data);
        let mut doc = Document::open(f.path()).unwrap();
        let idx = build(&mut doc);
        let total = idx.total_lines().unwrap();
        for line in 0..total {
            let want = reference_offset_of_line(&data, line);
            let got = idx.offset_of_line(line, &mut doc);
            assert_eq!(got, want, "case={case} line={line}");
            // 往返：拿回来的偏移再查行号，必须回到同一行。
            if let Some(off) = got {
                assert_eq!(idx.line_of_offset(off, &mut doc).line, line);
            }
        }
        // 越界行号必须是 None，而不是「随便给一个偏移」。
        assert_eq!(idx.offset_of_line(total, &mut doc), None, "case={case}");
    }
}

#[test]
fn every_line_boundary_starts_a_new_line() {
    // 钉住「行首的偏移查回来是它自己」这条不变量：锚点与查询用同一个口径。
    let mut data = Vec::new();
    for i in 0..3000 {
        data.extend_from_slice(format!("line {:03}\r\n", i % 1000).as_bytes());
    }
    let f = TempFile::new("boundaries", &data);
    let mut doc = Document::open(f.path()).unwrap();
    let idx = build(&mut doc);
    let total = idx.total_lines().unwrap();
    assert_eq!(total, 3000);
    for line in [0u64, 1, 2, 999, 2998, 2999] {
        let off = idx.offset_of_line(line, &mut doc).expect("行必须存在");
        assert_eq!(off, line * 10, "line={line}（`line NNN\\r\\n` = 10 字节）");
        assert_eq!(idx.line_of_offset(off, &mut doc).line, line);
    }
}

// ── 两级：L2 建立前后答案一致（本需求点名要求）────────────────────────

#[test]
fn l2_and_l1_only_agree_on_a_large_file() {
    // 需要 > 1 MiB 才能触发 L2（L2 步长 1 MiB）。用 3 MiB + 尾部残行。
    let mut rng = Rng::new(0x5EED_0004);
    let data = random_text(&mut rng, 3 * 1024 * 1024 + 17);
    let f = TempFile::new("l2", &data);
    let mut doc = Document::open(f.path()).unwrap();
    let mut idx = build(&mut doc);

    // 挑一批跨区域、跨 1 MiB 边界的偏移（含边界前后各 1 字节）。
    let mut probes: Vec<u64> = vec![0, 1, 1024, data.len() as u64 - 1];
    for mb in 0..4u64 {
        for d in [0u64, 1, 2, 77, L2_STEP - 2, L2_STEP - 1] {
            let off = mb * L2_STEP + d;
            if off < data.len() as u64 {
                probes.push(off);
            }
        }
    }
    probes.sort_unstable();
    probes.dedup();

    let before: Vec<LineLookup> = probes
        .iter()
        .map(|&o| idx.line_of_offset(o, &mut doc))
        .collect();

    // 只有 L1 时，各区域的 L2 都不存在。
    for r in 0..4u64 {
        assert!(!idx.has_l2(r * L2_STEP), "初始不应有 L2：region={r}");
    }

    // 建 L2：3 MiB 区域内应有 2 个 1 MiB 边界。
    let n = idx.ensure_l2(0, &mut doc).unwrap();
    assert!(idx.has_l2(0));
    assert!(
        idx.has_l2(3 * 1024 * 1024 + 5),
        "任意偏移都应落到同一区域（区域 = 一个 L1 区间）"
    );
    assert!(n >= 2, "3 MiB 区域内应有至少 2 个 L2 锚点，实得 {n}");
    assert_eq!(idx.fine_region_count(), 1);
    // 幂等
    assert_eq!(idx.ensure_l2(0, &mut doc).unwrap(), n);

    // 建立 L2 之后，同一个偏移的答案必须**逐字节相同**（本需求点名要求的一致性）。
    for (k, &o) in probes.iter().enumerate() {
        assert_eq!(
            idx.line_of_offset(o, &mut doc),
            before[k],
            "offset={o} 在 L2 建立前后答案必须一致"
        );
    }
}

#[test]
fn l2_anchors_carry_absolute_line_numbers() {
    // 守「锚点行号是全局绝对行号」这条语义：若存成相对行号，
    // 1 MiB 处的 L2 锚点行号会是小数字，而正确答案是 5 位数。
    let mut data = Vec::new();
    for i in 0..90_000 {
        data.extend_from_slice(format!("line {i:06}\n").as_bytes());
    }
    let f = TempFile::new("abs", &data);
    let mut doc = Document::open(f.path()).unwrap();
    let mut idx = build(&mut doc);
    idx.ensure_l2(0, &mut doc).unwrap();

    let fine = idx.fine.get(&0).expect("区域 0 应有 L2").clone();
    assert!(!fine.is_empty(), "1 MiB 之后应至少有 1 个 L2 锚点");
    let a = fine[0];
    assert!(a.byte_offset >= L2_STEP, "{a:?}");
    assert!(
        a.line_no > 1000,
        "绝对行号在 1 MiB 处应是 5 位数（实得 {}）—— 小数字说明存成了相对行号",
        a.line_no
    );
    // 锚点自包含：拿它当起点扫出来的行号就是最终答案。
    assert_eq!(idx.line_of_offset(a.byte_offset, &mut doc).line, a.line_no);
    if let Some(b) = fine.get(1) {
        assert!(b.line_no > a.line_no, "L2 锚点行号必须递增");
    }
}

// ── 并行 vs 串行（本需求点名要求）──────────────────────────────────────

#[test]
fn parallel_and_sequential_agree() {
    // 1 线程与 8 线程必须给出逐锚点相同的结果。
    let mut rng = Rng::new(0x5EED_0005);
    let data = random_text(&mut rng, 5 * 1024 * 1024 + 7);
    let f = TempFile::new("par", &data);

    let one = {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap();
        let mut doc = Document::open(f.path()).unwrap();
        IndexBuild::new().build(&mut doc, Some(&pool)).unwrap()
    };
    let eight = {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(8)
            .build()
            .unwrap();
        let mut doc = Document::open(f.path()).unwrap();
        IndexBuild::new().build(&mut doc, Some(&pool)).unwrap()
    };
    assert_eq!(one.anchors(), eight.anchors(), "并行与串行必须逐锚点相同");
    assert_eq!(one.total_lines(), eight.total_lines());
    assert_eq!(one.total_lines(), Some(reference_total_lines(&data)));
}

#[test]
fn chunked_scan_matches_single_pass() {
    // 「分块独立 → 全局合并」的核心测试：把同一份字节切成 N 段，每段独立扫
    // （模拟 N 个并行任务，跨块状态手工交接），结果必须与一次性扫描相同。
    let mut rng = Rng::new(0x5EED_0006);
    let data = random_text(&mut rng, 200_000);
    let whole = reference_eols(&data, 0, data.len() as u64);

    // 切点包含「每一个 `\r\n` 中间」：找所有 `\r\n` 并取 `\r` 之后的位置。
    let mut crlf_cuts: Vec<usize> = data
        .windows(2)
        .enumerate()
        .filter(|(_, w)| w == b"\r\n")
        .map(|(i, _)| i + 1)
        .take(500)
        .collect();
    crlf_cuts.push(data.len() / 2);
    crlf_cuts.push(1);
    crlf_cuts.push(data.len() - 1);

    for cut_set in [
        vec![data.len() / 2],
        crlf_cuts.clone(),
        (0..data.len()).step_by(7919).skip(1).collect::<Vec<_>>(),
    ] {
        let mut bounds = vec![0usize];
        bounds.extend(cut_set.iter().copied().filter(|&c| c > 0 && c < data.len()));
        bounds.push(data.len());
        bounds.sort_unstable();
        bounds.dedup();

        let mut total = 0u64;
        let mut carried_cr = false;
        for (k, w) in bounds.windows(2).enumerate() {
            let (a, b) = (w[0], w[1]);
            let mut n = 0u64;
            // 上一段留下的裸 `\r` 需要在本段首字节裁决 —— 这是并行任务之间
            // **唯一**的耦合（`scan_chunk` 靠「前一段少算 1、后一段补 1」处理）。
            let body = if carried_cr {
                carried_cr = false;
                if data[a] == b'\n' {
                    n += 1; // CRLF 成立：补齐上一段少算的那一条
                    &data[a + 1..b]
                } else {
                    n += 1; // 上一段的裸 CR 自成一条
                    &data[a..b]
                }
            } else {
                &data[a..b]
            };
            if k == bounds.len() - 2 {
                // 最后一段：裸 `\r` 在文件尾就是 CR。
                let mut c = EolCounter::new(a as u64);
                c.push(body, &mut |_, _| n += 1);
                c.finish(&mut |_, _| n += 1);
            } else {
                let mut c = EolCounter::new(a as u64);
                c.push(body, &mut |_, _| n += 1);
                // 段尾裸 `\r`：本段不能把它算成 CR（可能与下一段首字节构成 CRLF）。
                if b < data.len() && data[b - 1] == b'\r' && n > 0 {
                    // `EolCounter` 已经把块尾 `\r` 挂起、没有上报，所以这里不需要回退。
                }
                // 判断挂起状态：最后一块字节是 `\r` 且它没被上报过。
                if b < data.len() && data[b - 1] == b'\r' && data[b] == b'\n' {
                    carried_cr = true;
                } else if b < data.len() && data[b - 1] == b'\r' {
                    // 裸 CR（下一字节不是 \n）：`EolCounter` 挂起了它，本段补报。
                    n += 1;
                }
            }
            total += n;
        }
        assert_eq!(
            total,
            whole,
            "分块扫描与一次性扫描必须一致；切点数={}",
            cut_set.len()
        );
    }
}

#[test]
fn crlf_split_across_chunk_boundary_counts_once() {
    // 最小的边界用例：`"a\r\nb"` 的切点在 `\r` 与 `\n` 之间。
    let data = b"a\r\nb";

    let mut c = EolCounter::new(0);
    let mut n = 0u64;
    c.push(&data[..2], &mut |_, _| n += 1); // "a\r"（挂起）
    c.push(&data[2..], &mut |_, _| n += 1); // "\nb"（补齐成 CRLF）
    c.finish(&mut |_, _| n += 1);
    assert_eq!(n, 1, "跨块 CRLF 只能算 1 条行尾");

    // 整个文件仍应是 2 行。
    let f = TempFile::new("split-crlf", data);
    let mut doc = Document::open(f.path()).unwrap();
    let idx = build(&mut doc);
    assert_eq!(idx.total_lines(), Some(2));
}

#[test]
fn prefix_sums_are_absolute_line_numbers() {
    // 直接对 merge_prefix_sums 做单测：三个区间、行数互不相同。
    let chunks = vec![
        ChunkResult {
            first_anchor_byte: 0,
            line_count_in_chunk: 10,
        },
        ChunkResult {
            first_anchor_byte: L1_STEP,
            line_count_in_chunk: 25,
        },
        ChunkResult {
            first_anchor_byte: 2 * L1_STEP,
            line_count_in_chunk: 3,
        },
    ];
    let (anchors, total) = merge_prefix_sums(&chunks, 3 * L1_STEP);
    assert_eq!(total, 38);
    // 锚点行号是**前缀和**（绝对行号），不是各区间自己的行数。
    assert_eq!(anchors[0].line_no, 0);
    assert_eq!(anchors[1].line_no, 10);
    assert_eq!(anchors[2].line_no, 35);
    assert_eq!(anchors[3].line_no, 38, "末项是文件尾哨兵");
    assert_eq!(anchors[3].byte_offset, 3 * L1_STEP);
}

// ── 取消与进度（本需求点名要求）────────────────────────────────────────

#[test]
fn cancelled_build_keeps_what_it_scanned_and_reports_estimate() {
    // 先取消再构建：区间立刻停下，索引 complete=false。
    let mut rng = Rng::new(0x5EED_0007);
    let data = random_text(&mut rng, 200_000);
    let f = TempFile::new("cancel", &data);
    let mut doc = Document::open(f.path()).unwrap();

    let b = IndexBuild::new();
    b.cancel();
    assert!(b.is_cancelled());
    let idx = b.build(&mut doc, None).unwrap();
    assert!(!idx.is_complete(), "取消后 index 不能自称完成");
    assert_eq!(idx.total_lines(), None, "未完成时 total_lines 必须是 None");
    // 但查询仍然可用，只是 exact=false。
    let got = idx.line_of_offset(1000, &mut doc);
    assert!(!got.exact, "未完成索引的行号必须是估算");
}

#[test]
fn progress_tracks_done_and_total_bytes() {
    let mut rng = Rng::new(0x5EED_0008);
    let data = random_text(&mut rng, 300_000);
    let f = TempFile::new("progress", &data);
    let mut doc = Document::open(f.path()).unwrap();

    let b = IndexBuild::new();
    b.set_total(doc.len());
    assert_eq!(b.percent(), 0);
    let idx = b.build(&mut doc, None).unwrap();
    let (done, total) = b.progress();
    assert_eq!(total, data.len() as u64);
    assert_eq!(done, data.len() as u64, "完成时已扫字节数应等于文件大小");
    assert_eq!(b.percent(), 100);
    assert!(idx.is_complete());
}

#[test]
fn cancel_is_cheap_and_repeatable() {
    let b = IndexBuild::new();
    assert!(!b.is_cancelled());
    b.cancel();
    b.cancel();
    assert!(b.is_cancelled());
    // 没有总字节时进度是 100%（没有可扫的字节），不是除零。
    assert_eq!(b.percent(), 100);
}

#[test]
fn approx_total_lines_scales_with_coverage() {
    // 未完成时的估算 = 「已扫字节 / 已扫行数」外推到整个文件。
    // 这里用一份**已扫过一半**的假索引验证它的语义：估算值应当接近精确值。
    let mut data = Vec::new();
    for i in 0..200_000 {
        data.extend_from_slice(format!("line {i:06}\n").as_bytes());
    }
    let file_len = data.len() as u64;
    let half = file_len / 2;
    // 前半恰好覆盖多少行（用参考实现算，不靠索引）。
    let half_lines = reference_eols(&data, 0, half);
    let coarse = vec![
        Anchor {
            byte_offset: 0,
            line_no: 0,
        },
        Anchor {
            byte_offset: half,
            line_no: half_lines,
        },
    ];
    let idx = LineIndex::from_anchors(coarse, false, file_len, None);
    let approx = idx.approx_total_lines().expect("有锚点就应该能估算");
    let exact = reference_total_lines(&data);
    // 行长恒定 → 外推应当相当准（1% 以内）。
    let err = (approx as f64 - exact as f64).abs() / exact as f64;
    assert!(err < 0.01, "估算 {approx} vs 精确 {exact}，误差 {err:.4}");
    // 未完成索引不给精确值。
    assert_eq!(idx.total_lines(), None);
}

// ── 内存（本需求点名要求：用 size_of 精确算）──────────────────────────

#[test]
fn memory_bytes_is_anchors_plus_structures() {
    let mut rng = Rng::new(0x5EED_0009);
    let data = random_text(&mut rng, 1 << 20);
    let f = TempFile::new("mem", &data);
    let mut doc = Document::open(f.path()).unwrap();
    let idx = build(&mut doc);

    // 1 MiB 文件只有 1 个 L1 锚点 + 1 个哨兵 = 2 × 16 B，再加结构体与 Vec 头。
    assert_eq!(idx.anchor_count(), 2);
    let bytes = idx.memory_bytes();
    assert!(
        bytes <= 512,
        "1 MiB 文件的索引内存应只有几百字节，实得 {bytes}"
    );
    // 精确性：必须等于「锚点容量 × 16 + 结构体大小」（尚未建 L2）。
    let expect =
        idx.anchor_count() * std::mem::size_of::<Anchor>() + std::mem::size_of::<LineIndex>();
    assert_eq!(bytes, expect);
}

// ── 大文件（benchdata 存在时才跑）────────────────────────────────────

#[test]
fn one_gib_file_total_lines_is_plausible() {
    // 1 GiB / 120 字节行宽 ≈ 8.9M 行。文件由 `gen --line-width 120` 生成。
    let path = std::path::Path::new("benchdata/s1g.bin");
    if !path.exists() {
        eprintln!("跳过：benchdata/s1g.bin 不存在");
        return;
    }
    let mut doc = Document::open(path).unwrap();
    let idx = build(&mut doc);
    let total = idx.total_lines().expect("1 GiB 应能在测试时限内扫完");
    // 8–10M 之间都算合理（行宽 120 → 8,947,849 行左右）。
    assert!(
        (8_000_000..10_000_000).contains(&total),
        "1 GiB/120 字节的行数应在 8–10M 量级，实得 {total}"
    );
    // 16 个 L1 + 1 个哨兵 × 16 B。
    assert_eq!(idx.anchor_count(), 17);
    assert!(idx.memory_bytes() < 1024, "{}", idx.memory_bytes());
}

// ── R5：跳转到行（locate_line）与跳转到末尾（last_lines）─────────────

/// 索引完整时，`locate_line` 必须与参考实现给出**同一个行首**，且 `exact == true`。
#[test]
fn locate_line_is_exact_with_a_complete_index() {
    let data = random_text(&mut Rng::new(0x0005_0000_0000_0001), 200_000);
    let f = TempFile::new("locate-exact", &data);
    let mut doc = Document::open(f.path()).unwrap();
    let idx = build(&mut doc);
    let total = idx.total_lines().unwrap();
    assert!(total > 100);
    for line in [0u64, 1, 2, total / 2, total - 1] {
        let got = idx
            .locate_line(line, &mut doc, None)
            .expect("完整索引必须能定位");
        assert!(got.exact, "line={line} 应精确");
        assert_eq!(got.line, line);
        assert_eq!(
            Some(got.byte_offset),
            reference_offset_of_line(&data, line),
            "line={line}"
        );
    }
}

/// 索引**完全为空**时（`--no-index`），`locate_line` 仍然返回一个落点：不崩、边界合法、
/// 且 `exact == false`（绝不冒充精确值）。
#[test]
fn locate_line_without_any_index_is_an_estimate_that_never_panics() {
    let data = random_text(&mut Rng::new(0x0005_0000_0000_0002), 100_000);
    let f = TempFile::new("locate-empty", &data);
    let mut doc = Document::open(f.path()).unwrap();
    let empty = LineIndex::new();

    // 有估算依据：线性外推，落在文件内。
    let est = LineEstimate::new(
        data.len() as f64 / reference_total_lines(&data) as f64,
        data.len() as u64,
    );
    for line in [0u64, 1, 1000, 5000, 1_000_000] {
        let got = empty
            .locate_line(line, &mut doc, Some(est))
            .expect("有估算依据时必须给出落点");
        assert!(!got.exact, "无索引时绝不能声称精确");
        assert_eq!(got.line, line);
        assert!(got.byte_offset < doc.len(), "{got:?} 越界");
    }
    // 目标行越远，估算偏移越大（单调），这是外推的基本性质。
    // 取两个都还没触到文件尾的行号（100,000 字节的文件装不下 10,000 行 × 24 字节）。
    let near = empty.locate_line(10, &mut doc, Some(est)).unwrap();
    let far = empty.locate_line(1_000, &mut doc, Some(est)).unwrap();
    assert!(
        far.byte_offset > near.byte_offset,
        "near={near:?} far={far:?}"
    );

    // 目标行远超文件行数：外推结果被夹在文件尾，仍然合法（不越界、不 panic）。
    let beyond = empty.locate_line(9_999_999, &mut doc, Some(est)).unwrap();
    assert!(beyond.byte_offset < doc.len());

    // 没有任何估算依据：第 0 行给出偏移 0（但**不声称精确**），其余行给 None。
    // 注意 `total_lines()` 对空索引报 `Some(0)`（哨兵缺失时按 0 算），所以这里用
    // 「索引里有没有锚点」来区分「第 0 行能不能被精确回答」。
    assert!(empty.anchors().is_empty());
    let zero = empty.locate_line(0, &mut doc, None).unwrap();
    assert_eq!(zero.byte_offset, 0);
    assert!(!zero.exact, "空的索引给不出「第 1 行就是这里」的精确答案");
    assert!(empty.locate_line(5, &mut doc, None).is_none());
}

/// 索引**未完成**（取消后）时：已扫过的区间仍然精确，未扫到的部分退化为估算。
#[test]
fn locate_line_falls_back_to_estimate_when_the_index_is_incomplete() {
    let data = random_text(&mut Rng::new(0x0005_0000_0000_0003), 3 << 20);
    let f = TempFile::new("locate-partial", &data);
    let mut doc = Document::open(f.path()).unwrap();
    let idx = build(&mut doc);
    // 伪造一个「取消后」的索引：只保留前两个 L1 锚点，complete = false。
    let mut anchors: Vec<Anchor> = idx.anchors().to_vec();
    anchors.truncate(2);
    if let Some(a) = anchors.last_mut() {
        a.line_no = a.line_no.max(1);
    }
    let partial = LineIndex::from_anchors(anchors, false, doc.len(), None);

    // 已覆盖的区域：精确。
    let first = partial
        .locate_line(1, &mut doc, None)
        .expect("第 1 行必须能定位");
    assert!(first.exact, "已扫过的区间应精确");
    // 未覆盖的区域：估算，不 panic、不越界。
    let file_len = doc.len();
    let far = partial
        .locate_line(1_000_000, &mut doc, Some(LineEstimate::new(30.0, file_len)))
        .expect("未覆盖区域应退化为估算");
    assert!(!far.exact);
    assert!(far.byte_offset < doc.len());
}

/// `split_reverse` 与正向切分器逐行相同（这是「跳转到末尾不跳错一行」的唯一守卫）。
#[test]
fn split_reverse_matches_forward_splitter() {
    let cases: &[&[u8]] = &[
        b"",
        b"a",
        b"a\n",
        b"a\r\n",
        b"a\r",
        b"\n\n\n",
        b"a\nb\r\nc\rd",
        b"x\r\ny\r\n",
        b"\r\n\r\n",
        b"line1\nline2\nline3\n",
    ];
    for case in cases {
        let got = split_reverse(case, 0, case.len() as u64);
        let mut want = Vec::new();
        forward_lines(case, &mut want);
        assert_eq!(got, want, "case={case:?}");
    }
    // 随机字节流再对拍 200 例（含跨窗口的半行情形由下面的 last_lines 测试覆盖）
    let mut rng = Rng::new(0x0005_0000_0000_0004);
    for _ in 0..200 {
        let n = rng.below(300);
        let data = random_text(&mut rng, n);
        let got = split_reverse(&data, 0, data.len() as u64);
        let mut want = Vec::new();
        forward_lines(&data, &mut want);
        assert_eq!(got, want, "data={data:?}");
    }
}

/// 正向参考切分（与 `for_each_line` 同口径），测试专用。
fn forward_lines(data: &[u8], out: &mut Vec<(u64, u32, u8)>) {
    let mut start = 0usize;
    let mut i = 0usize;
    while i < data.len() {
        let w: u8 = match data[i] {
            b'\r' if i + 1 < data.len() && data[i + 1] == b'\n' => 2,
            b'\r' | b'\n' => 1,
            _ => {
                i += 1;
                continue;
            }
        };
        out.push((start as u64, (i - start) as u32, w));
        i += usize::from(w);
        start = i;
    }
    if start < data.len() {
        out.push((start as u64, (data.len() - start) as u32, 0));
    }
}

/// `last_lines` 取到的末尾几行，必须与「完整切分后的最后几行」完全相同。
#[test]
fn last_lines_returns_the_true_tail_of_the_file() {
    let mut rng = Rng::new(0x0005_0000_0000_0005);
    for _ in 0..50 {
        let n = 10_000 + rng.below(60_000);
        let data = random_text(&mut rng, n);
        let f = TempFile::new("tail", &data);
        let mut doc = Document::open(f.path()).unwrap();
        let mut want = Vec::new();
        forward_lines(&data, &mut want);
        for rows in [1usize, 5, 26, 100] {
            if rows > want.len() {
                continue;
            }
            let tail = last_lines(&mut doc, rows, TAIL_WINDOW).unwrap();
            let got = tail.last(rows);
            assert_eq!(got, &want[want.len() - rows..], "rows={rows}");
            assert!(
                tail.bytes_read as u64 <= u64::from(TAIL_WINDOW),
                "首次读取不得超过一个窗口：{}",
                tail.bytes_read
            );
        }
    }
}

/// 「读取量与文件大小无关」：同一段尾部内容放在 8 MiB 与 1 GiB 的文件里，
/// `last_lines` 读的字节数必须一样。
#[test]
fn last_lines_read_cost_is_independent_of_file_size() {
    let mut rng = Rng::new(0x0005_0000_0000_0006);
    let tail_part = random_text(&mut rng, 40_000);
    let mut small = vec![b'z'; 4 << 20];
    small.extend_from_slice(&tail_part);
    let mut big = vec![b'z'; 8 << 20];
    big.extend_from_slice(&tail_part);
    let fs = TempFile::new("tail-small", &small);
    let fb = TempFile::new("tail-big", &big);
    let mut ds = Document::open(fs.path()).unwrap();
    let mut db = Document::open(fb.path()).unwrap();
    let a = last_lines(&mut ds, 26, TAIL_WINDOW).unwrap();
    let b = last_lines(&mut db, 26, TAIL_WINDOW).unwrap();
    assert_eq!(a.bytes_read, b.bytes_read, "读量必须与文件大小无关");
    assert_eq!(a.bytes_read, TAIL_WINDOW);
    // 末尾 26 行内容相同，但**行首偏移**不同（文件起点不同）——这正是「与大小无关」的意思。
    assert_eq!(a.last(26).len(), b.last(26).len());
}

/// 文件末尾是一大段空行 + 超长行：`last_lines` 必须能返回，不能卡住、不能 panic。
#[test]
fn last_lines_survives_pathological_tails() {
    // ① 末尾 10 万个空行
    let mut data = vec![b'\n'; 100_000];
    data.extend_from_slice(b"last-line\n");
    let f = TempFile::new("tail-blank", &data);
    let mut doc = Document::open(f.path()).unwrap();
    let tail = last_lines(&mut doc, 26, TAIL_WINDOW).unwrap();
    assert_eq!(tail.last(1).len(), 1);
    // 最末那行正文是 "last-line"（没有行尾的那一行不存在：文件以 \n 结尾）
    let last_but_real = &tail.last(2);
    assert!(!last_but_real.is_empty());

    // ② 末尾是一段 2 MiB 没有行尾的超长行：整份文件只有一行。
    //
    // 这一例钉住的是「**有界重试**」而不是「一定退到文件头」：窗口上限
    // `TAIL_WINDOW × TAIL_MAX_WINDOWS` = 1 MiB < 2 MiB，所以我们会停在一个
    // 已知近似的起点（1 MiB 处），并如实把 `more_before` 标成真。跳转到末尾
    // **永远不能**为了求精确而退化成「把整份文件扫一遍」—— 那正是 R5 要消灭的操作。
    let mut data = vec![b'a'; 2 << 20];
    data.extend_from_slice(b"no-eol-at-all");
    let f = TempFile::new("tail-long", &data);
    let mut doc = Document::open(f.path()).unwrap();
    let tail = last_lines(&mut doc, 26, TAIL_WINDOW).unwrap();
    assert!(!tail.lines.is_empty(), "超长行也必须给出至少一行");
    assert_eq!(tail.lines.len(), 1, "一个行尾都没有 → 只能是一行");
    assert!(tail.more_before, "停在中途时必须如实说明前面还有内容");
    assert!(
        tail.bytes_read as u32 <= TAIL_WINDOW * TAIL_MAX_WINDOWS as u32,
        "重试总量必须有上界：{}",
        tail.bytes_read
    );
    assert!(
        tail.lines[0].0 <= u64::from(TAIL_WINDOW * TAIL_MAX_WINDOWS as u32) + 64,
        "起点必须落在「一个有界的尾部窗口」里：{:?}",
        tail.lines[0]
    );
    assert_eq!(
        tail.lines[0].1 as u64,
        doc.len() - tail.lines[0].0,
        "这一行的正文必须一直延伸到文件尾"
    );

    // ③ 同样的超长行，但窗口能覆盖到文件头：必须精确报到偏移 0。
    let mut data = vec![b'a'; 300 * 1024];
    data.extend_from_slice(b"no-eol");
    let f = TempFile::new("tail-long-short", &data);
    let mut doc = Document::open(f.path()).unwrap();
    let tail = last_lines(&mut doc, 26, TAIL_WINDOW).unwrap();
    assert_eq!(tail.lines.len(), 1);
    assert_eq!(tail.lines[0].0, 0, "退到文件头时首行必须从 0 开始");
    assert_eq!(tail.lines[0].1 as u64, doc.len());
    assert!(!tail.more_before);
}

/// `TailWindow::last` 的边界。
#[test]
fn tail_window_last_clamps() {
    let w = TailWindow {
        lines: vec![(0, 1, 1), (2, 1, 1), (4, 1, 0)],
        bytes_read: 5,
        more_before: false,
    };
    assert_eq!(w.last(0).len(), 0);
    assert_eq!(w.last(1), &[(4, 1, 0)]);
    assert_eq!(w.last(99).len(), 3);
    assert_eq!(w.last(99)[0], (0, 1, 1));
}

// ── R5：L2 细锚点让「跳到第 N 行」与文件大小无关 ──────────────────────

/// `ensure_l2` 建出来的细锚点，必须让 `offset_of_line` 给出**与没有 L2 时相同**的答案。
///
/// 这是「加速不能改变结果」的守门测试：L2 只是把扫描起点挪近了，行号基准与 L1
/// 必须完全一致（`ensure_l2` 用 `l1_anchor_byte_for` 算基准）。
#[test]
fn l2_accelerates_without_changing_the_answer() {
    // 3 MiB（> 3 个 L2 区间）的随机文本。
    let data = random_text(&mut Rng::new(0x0005_0000_0000_000A), 3 << 20);
    let f = TempFile::new("l2-answer", &data);
    let mut doc = Document::open(f.path()).unwrap();
    let mut idx = build(&mut doc);
    let total = idx.total_lines().unwrap();

    // 先在没有 L2 的情况下取样（每个区间的几个行号）。
    let probes: Vec<u64> = (0..total).step_by((total / 7).max(1) as usize).collect();
    let without: Vec<Option<u64>> = probes
        .iter()
        .map(|&l| idx.offset_of_line(l, &mut doc))
        .collect();

    // 给所有 L2 区间建好细锚点，再问同样的行。
    for region in 0..3u64 {
        idx.ensure_l2(region << 20, &mut doc).unwrap();
    }
    assert!(idx.fine_region_count() >= 1);
    let with: Vec<Option<u64>> = probes
        .iter()
        .map(|&l| idx.offset_of_line(l, &mut doc))
        .collect();
    assert_eq!(without, with, "L2 不能改变 offset_of_line 的答案");
    let _ = f;
}

/// 有 L2 时，`offset_of_line` 的耗时必须与「离细锚点有多远」有关，而不是与区间大小有关。
///
/// 这条测试不测绝对耗时（那会被 CI 机器影响），只测**相对**：建好 L2 后的 1000 次
/// 查询必须比「冷启动时第一次查询」快一个数量级上。它就是「滚动帧 ≤ 8 ms」的
/// 可执行形式 —— 没有它，L2 迟早会被某次重构悄悄绕过（本轮就绕过过一次：
/// 细锚点建了，但查询按字节偏移去找，一条都用不上）。
#[test]
fn l2_makes_repeated_lookups_much_cheaper_than_the_first_one() {
    let data = random_text(&mut Rng::new(0x0005_0000_0000_000B), 8 << 20);
    let f = TempFile::new("l2-speed", &data);
    let mut doc = Document::open(f.path()).unwrap();
    let mut idx = build(&mut doc);
    let total = idx.total_lines().unwrap();
    let mid = total / 2;

    // 冷：第一次（没有 L2，L1 区间内正向扫）
    let t0 = std::time::Instant::now();
    let first = idx.offset_of_line(mid, &mut doc);
    let cold = t0.elapsed();

    // 建 L2（一次性成本）
    idx.ensure_l2(first.unwrap_or(0), &mut doc).unwrap();

    // 热：同一 1 MiB 内连续 200 次
    let t0 = std::time::Instant::now();
    for k in 0..200u64 {
        let _ = idx.offset_of_line(mid + k % 1000, &mut doc).unwrap();
    }
    let warm_each = t0.elapsed() / 200;

    assert_eq!(idx.offset_of_line(mid, &mut doc), first, "L2 不能改变答案");
    assert!(
        warm_each < cold,
        "有 L2 的查询（{warm_each:?}）必须比冷查询（{cold:?}）快"
    );
    // 实测是 100× 以上；这里只要求 5×，给 CI 抖动留余量。
    assert!(
        warm_each * 5 < cold,
        "有 L2 的查询（{warm_each:?}）应显著快于冷查询（{cold:?}）"
    );
    let _ = f;
}

#[test]
fn nearby_l1_lines_do_not_build_an_entire_l2_region() {
    let data = random_text(&mut Rng::new(0x0005_0000_0000_000D), 2 << 20);
    let f = TempFile::new("l2-nearby", &data);
    let mut doc = Document::open(f.path()).unwrap();
    let mut idx = build(&mut doc);

    let got = idx.offset_of_line_l2(8, &mut doc).unwrap();
    assert_eq!(got, reference_offset_of_line(&data, 8));
    assert!(!idx.has_l2(0), "第 8 行不需要为整个 L1 区间预建 L2");

    let far = idx.total_lines().unwrap().saturating_sub(2);
    let _ = idx.offset_of_line_l2(far, &mut doc).unwrap();
    assert!(idx.has_l2(0), "远距离查询仍按需建立 L2");
}

/// 小的 `ensure_l2` × `offset_of_line` 与「一次性全扫」的答案必须逐行一致。
#[test]
fn l2_and_l1_agree_on_every_line() {
    let data = random_text(&mut Rng::new(0x0005_0000_0000_000C), 2 << 20);
    let f = TempFile::new("l2-all", &data);
    let mut doc = Document::open(f.path()).unwrap();
    let mut idx = build(&mut doc);
    let total = idx.total_lines().unwrap().min(5_000);
    idx.ensure_l2(0, &mut doc).unwrap();
    for line in 0..total {
        let got = idx.offset_of_line(line, &mut doc);
        assert_eq!(
            got,
            reference_offset_of_line(&data, line),
            "line={line}（有 L2）"
        );
    }
    let _ = f;
}
