//! 滚动/跳转逻辑的单测（R5）。
//!
//! 这一组测试要钉住三件事，它们都是验收里的硬指标：
//!
//! 1. **每次滚动的读取量与文件大小无关**（1 GiB 与 8 MiB 读到同样多）；
//! 2. **`top_line` 是 `u64`，且滚动/跳转后与真实行号一致**；
//! 3. **无索引时跳到第 N 行不崩、不读全文**。

use super::*;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

static SEQ: AtomicU32 = AtomicU32::new(0);

struct TempFile {
    path: PathBuf,
}

impl TempFile {
    fn new(name: &str, bytes: &[u8]) -> Self {
        // 落在仓库内的 `.pdc-tmp/`（见 `projectdocs-testutil` 的模块文档）。
        let dir = projectdocs_testutil::process_dir("shell/scroll");
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("{name}-{}-{n}.txt", std::process::id()));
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

/// 造一个 `n` 行、每行 `width` 字节的文件。
fn numbered(n: u64, width: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity((n as usize) * (width + 1));
    for i in 0..n {
        let tag = format!("L{i:09}");
        let mut line = tag.clone();
        while line.len() + tag.len() <= width {
            line.push_str(&tag);
        }
        line.truncate(width);
        out.extend_from_slice(line.as_bytes());
        out.push(b'\n');
    }
    out
}

fn open(bytes: &[u8]) -> (TempFile, Document) {
    let f = TempFile::new("s", bytes);
    let doc = Document::open(f.path()).unwrap();
    (f, doc)
}

fn ctx<'a>(
    doc: &'a mut Document,
    index: Option<&'a mut LineIndex>,
    file_len: u64,
) -> ScrollContext<'a> {
    ScrollContext {
        doc,
        index,
        file_len,
    }
}

fn viewport(top: u64, page: usize) -> Viewport {
    Viewport {
        top_line: top,
        page_rows: page,
        columns: 200,
        ..Viewport::default()
    }
}

// ── 按行滚动 ────────────────────────────────────────────────────────────

#[test]
fn scrolling_down_moves_top_line_by_the_wheel_step() {
    let data = numbered(10_000, 40);
    let (f, mut doc) = open(&data);
    let mut idx = projectdocs_core::IndexBuild::new()
        .build(&mut doc, None)
        .unwrap();
    let vp = viewport(100, 20);
    let mut c = ctx(&mut doc, Some(&mut idx), data.len() as u64);

    let out = scroll(&vp, &mut c, ScrollRequest::Lines(1), 3);
    // 滚轮一格 = 3 行
    assert_eq!(out.viewport.top_line, 103);
    assert!(out.viewport.exact, "有完整索引时必须精确");
    // 内容确实是第 103 行（行号槽从 0 基换成 1 基显示，这里比 0 基）
    assert_eq!(out.viewport.rows[0].line_no, 103);
    let text = String::from_utf16(&out.viewport.rows[0].line.units).unwrap();
    assert!(text.starts_with("L000000103"), "{text}");
    let _ = f;
}

#[test]
fn scrolling_up_saturates_at_the_first_line() {
    let data = numbered(1_000, 40);
    let (f, mut doc) = open(&data);
    let mut idx = projectdocs_core::IndexBuild::new()
        .build(&mut doc, None)
        .unwrap();
    let vp = viewport(1, 20);
    let mut c = ctx(&mut doc, Some(&mut idx), data.len() as u64);
    let out = scroll(&vp, &mut c, ScrollRequest::Lines(-1), 3);
    assert_eq!(out.viewport.top_line, 0, "不能滚到负行号");
    let _ = f;
}

#[test]
fn page_down_moves_exactly_one_screen() {
    let data = numbered(5_000, 40);
    let (f, mut doc) = open(&data);
    let mut idx = projectdocs_core::IndexBuild::new()
        .build(&mut doc, None)
        .unwrap();
    let vp = viewport(50, 24);
    assert_eq!(vp.page_step(), 24);
    let mut c = ctx(&mut doc, Some(&mut idx), data.len() as u64);
    let out = scroll(&vp, &mut c, ScrollRequest::Page(1), 3);
    assert_eq!(out.viewport.top_line, 74);
    let _ = f;
}

#[test]
fn scrolling_past_the_end_clamps_to_the_last_line() {
    let data = numbered(500, 40);
    let (f, mut doc) = open(&data);
    let mut idx = projectdocs_core::IndexBuild::new()
        .build(&mut doc, None)
        .unwrap();
    let total = idx.total_lines().unwrap();
    let vp = viewport(0, 20);
    let mut c = ctx(&mut doc, Some(&mut idx), data.len() as u64);
    let out = scroll(&vp, &mut c, ScrollRequest::ToLine(total + 10_000), 3);
    // 夹到最后一行的附近：绝不给出超出文件的行号
    assert!(
        out.viewport.top_line < total,
        "top_line={} total={total}",
        out.viewport.top_line
    );
    let _ = f;
}

// ── 读取量 ──────────────────────────────────────────────────────────────

#[test]
fn every_scroll_reads_at_most_the_scroll_budget() {
    let data = numbered(20_000, 40);
    let (f, mut doc) = open(&data);
    let mut idx = projectdocs_core::IndexBuild::new()
        .build(&mut doc, None)
        .unwrap();
    let mut vp = viewport(0, 24);
    let mut c = ctx(&mut doc, Some(&mut idx), data.len() as u64);
    for _ in 0..50 {
        let out = scroll(&vp, &mut c, ScrollRequest::Lines(1), 3);
        assert!(
            out.viewport.bytes_read <= projectdocs_text::SCROLL_READ_BYTES,
            "一帧读了 {} 字节",
            out.viewport.bytes_read
        );
        vp = out.viewport;
    }
    let _ = f;
}

#[test]
fn scroll_read_cost_is_independent_of_file_size() {
    // 8 MiB 与 64 MiB 的同构文件：从各自第 1000 行滚同一段，读量必须相同。
    let small = numbered(8 * 1024 * 1024 / 41, 40);
    let big = numbered(64 * 1024 * 1024 / 41, 40);
    let (fs, mut ds) = open(&small);
    let (fb, mut db) = open(&big);
    let mut is = projectdocs_core::IndexBuild::new()
        .build(&mut ds, None)
        .unwrap();
    let mut ib = projectdocs_core::IndexBuild::new()
        .build(&mut db, None)
        .unwrap();
    let vs = viewport(1_000, 24);
    let vb = viewport(1_000, 24);
    let mut cs = ctx(&mut ds, Some(&mut is), small.len() as u64);
    let mut cb = ctx(&mut db, Some(&mut ib), big.len() as u64);
    let os = scroll(&vs, &mut cs, ScrollRequest::Lines(1), 3);
    let ob = scroll(&vb, &mut cb, ScrollRequest::Lines(1), 3);
    assert_eq!(
        os.viewport.bytes_read, ob.viewport.bytes_read,
        "滚动的读量必须与文件大小无关"
    );
    assert_eq!(os.viewport.top_line, ob.viewport.top_line);
    let _ = fs;
    let _ = fb;
}

// ── 跳转到行 ────────────────────────────────────────────────────────────

#[test]
fn jump_to_line_is_exact_with_a_complete_index() {
    let data = numbered(50_000, 40);
    let (f, mut doc) = open(&data);
    let mut idx = projectdocs_core::IndexBuild::new()
        .build(&mut doc, None)
        .unwrap();
    let vp = viewport(0, 24);
    let mut c = ctx(&mut doc, Some(&mut idx), data.len() as u64);
    for target in [1u64, 1_000, 12_345, 49_999] {
        let out = scroll(&vp, &mut c, ScrollRequest::ToLine(target), 3);
        assert!(out.viewport.exact, "target={target} 应精确");
        assert_eq!(out.viewport.top_line, target, "target={target}");
        let text = String::from_utf16(&out.viewport.rows[0].line.units).unwrap();
        assert!(
            text.starts_with(&format!("L{target:09}")),
            "target={target} text={text}"
        );
    }
    let _ = f;
}

#[test]
fn jump_to_line_without_index_never_panics_and_stays_in_file() {
    // `--no-index`：没有任何锚点。跳到第 100 万行也必须给出一个合法落点。
    let data = numbered(200_000, 40);
    let (f, mut doc) = open(&data);
    let file_len = data.len() as u64;
    let vp = viewport(0, 24);
    let mut c = ctx(&mut doc, None, file_len);
    for target in [0u64, 1, 1_000, 199_999, 1_000_000] {
        let out = scroll(&vp, &mut c, ScrollRequest::ToLine(target), 3);
        assert!(!out.viewport.exact, "无索引时不能声称精确");
        assert!(
            out.viewport.bytes_read <= projectdocs_text::SCROLL_READ_BYTES + 64 * 1024,
            "一次跳转读了 {} 字节",
            out.viewport.bytes_read
        );
        // 落点必须真的在文件里：排出的第一行必须能解析
        assert!(
            !out.viewport.rows.is_empty(),
            "target={target} 应排出至少一行"
        );
    }
    let _ = f;
}

#[test]
fn jump_to_line_with_an_incomplete_index_marks_the_result_as_estimated() {
    // 索引只覆盖前 1 个 L1 区间：跳到一个远超覆盖范围的行 → 估算。
    let data = numbered(200_000, 40);
    let (f, mut doc) = open(&data);
    // 建好的索引只用来取锚点，之后不再查它 —— 所以不需要 `mut`。
    let idx = projectdocs_core::IndexBuild::new()
        .build(&mut doc, None)
        .unwrap();
    let mut anchors: Vec<projectdocs_core::Anchor> = idx.anchors().to_vec();
    anchors.truncate(1);
    let mut partial = LineIndex::from_anchors(anchors, false, data.len() as u64, None);
    let vp = viewport(0, 24);
    let mut c = ctx(&mut doc, Some(&mut partial), data.len() as u64);
    let out = scroll(&vp, &mut c, ScrollRequest::ToLine(150_000), 3);
    assert!(!out.viewport.exact, "索引未覆盖的部分必须标成估算");
    assert!(!out.viewport.rows.is_empty());
    let _ = f;
}

// ── 跳到末尾 ────────────────────────────────────────────────────────────

#[test]
fn jump_to_end_shows_the_true_last_lines() {
    let mut data = numbered(100_000, 40);
    // 让最后三行有可辨认的标记
    data.extend_from_slice(b"THE-END-1\nTHE-END-2\nTHE-END-3\n");
    let (f, mut doc) = open(&data);
    let mut idx = projectdocs_core::IndexBuild::new()
        .build(&mut doc, None)
        .unwrap();
    let total = idx.total_lines().unwrap();
    let vp = viewport(0, 24);
    let mut c = ctx(&mut doc, Some(&mut idx), data.len() as u64);
    let out = scroll(&vp, &mut c, ScrollRequest::ToEnd, 3);
    assert!(out.viewport.exact, "完整索引应给出精确行号");
    // 末尾视图 = 最后 (一屏 + SCROLL_MARGIN) 行，第一行 = 总行数 − 这一屏的行数。
    // `picked.len()` 是本次实际取到的行数（不足一屏时就是全部）。
    let shown = out.viewport.rows.len() as u64;
    assert!(
        out.viewport.top_line + shown == total || out.viewport.top_line + shown + 1 == total,
        "top_line={} shown={shown} total={total}",
        out.viewport.top_line
    );
    // 最后三行必须在排出来的行里，且内容正确
    let texts: Vec<String> = out
        .viewport
        .rows
        .iter()
        .map(|r| String::from_utf16(&r.line.units).unwrap())
        .collect();
    assert!(texts.iter().any(|t| t == "THE-END-1"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "THE-END-3"), "{texts:?}");
    // 读量：与文件大小无关的 ≤ 64 KiB
    assert!(out.viewport.bytes_read <= TAIL_WINDOW);
    let _ = f;
}

#[test]
fn jump_to_end_reads_the_same_amount_regardless_of_size() {
    let mut small = numbered(10_000, 40);
    small.extend_from_slice(b"tail-marker\n");
    let mut big = numbered(500_000, 40);
    big.extend_from_slice(b"tail-marker\n");
    let (fs, mut ds) = open(&small);
    let (fb, mut db) = open(&big);
    let vs = viewport(0, 24);
    let vb = viewport(0, 24);
    let mut cs = ctx(&mut ds, None, small.len() as u64);
    let mut cb = ctx(&mut db, None, big.len() as u64);
    let os = scroll(&vs, &mut cs, ScrollRequest::ToEnd, 3);
    let ob = scroll(&vb, &mut cb, ScrollRequest::ToEnd, 3);
    assert_eq!(
        os.viewport.bytes_read, ob.viewport.bytes_read,
        "跳转到末尾的读量必须与文件大小无关"
    );
    let ts: Vec<String> = os
        .viewport
        .rows
        .iter()
        .map(|r| String::from_utf16(&r.line.units).unwrap())
        .collect();
    let tb: Vec<String> = ob
        .viewport
        .rows
        .iter()
        .map(|r| String::from_utf16(&r.line.units).unwrap())
        .collect();
    // 两个文件的行**内容**不同（编号不同），但形态与末尾必须一致：
    // 都以同一个 marker 结尾，且行数相同。
    assert_eq!(ts.len(), tb.len());
    assert_eq!(ts.last().unwrap(), "tail-marker");
    assert_eq!(tb.last().unwrap(), "tail-marker");
    assert_eq!(ts[0].len(), tb[0].len(), "行宽一致");
    let _ = fs;
    let _ = fb;
}

#[test]
fn jump_to_end_without_index_does_not_claim_a_line_number() {
    let data = numbered(20_000, 40);
    let (f, mut doc) = open(&data);
    let vp = viewport(0, 24);
    let mut c = ctx(&mut doc, None, data.len() as u64);
    let out = scroll(&vp, &mut c, ScrollRequest::ToEnd, 3);
    assert!(!out.viewport.exact, "无索引时末尾的行号是估算的");
    assert!(!out.viewport.rows.is_empty(), "但仍然必须显示末尾内容");
    let _ = f;
}

// ── 杂项 ────────────────────────────────────────────────────────────────

#[test]
fn empty_file_scrolling_stays_quiet() {
    let (f, mut doc) = open(b"");
    let vp = viewport(0, 24);
    let mut c = ctx(&mut doc, None, 0);
    for req in [
        ScrollRequest::Lines(1),
        ScrollRequest::Page(1),
        ScrollRequest::ToLine(100),
        ScrollRequest::ToEnd,
    ] {
        let out = scroll(&vp, &mut c, req, 3);
        assert!(out.viewport.rows.is_empty(), "{req:?} 不该排出任何行");
        assert_eq!(out.viewport.top_line, 0);
    }
    let _ = f;
}

#[test]
fn resolve_target_matches_scroll_semantics() {
    let vp = viewport(100, 20);
    assert_eq!(resolve_target(&vp, ScrollRequest::Lines(1), 3), 103);
    assert_eq!(resolve_target(&vp, ScrollRequest::Lines(-1), 3), 97);
    assert_eq!(resolve_target(&vp, ScrollRequest::Page(1), 3), 120);
    assert_eq!(resolve_target(&vp, ScrollRequest::Page(-1), 3), 80);
    assert_eq!(resolve_target(&vp, ScrollRequest::ToLine(7), 3), 7);
    // 饱和而不是回绕
    let top = viewport(1, 20);
    assert_eq!(resolve_target(&top, ScrollRequest::Lines(-1), 3), 0);
}

#[test]
fn scrolling_reaches_the_right_line_after_many_steps() {
    // 连续滚 200 次（每次 3 行）：行号必须精确地停在 600，且每次都读了 ≤ 128 KiB。
    // 这条测试同时守着「越滚越偏」这类累积误差 —— 它是滚动最容易出的错。
    let data = numbered(20_000, 40);
    let (f, mut doc) = open(&data);
    let mut idx = projectdocs_core::IndexBuild::new()
        .build(&mut doc, None)
        .unwrap();
    let mut vp = viewport(0, 24);
    let mut c = ctx(&mut doc, Some(&mut idx), data.len() as u64);
    for step in 0..200u64 {
        let out = scroll(&vp, &mut c, ScrollRequest::Lines(1), 3);
        assert_eq!(out.viewport.top_line, (step + 1) * 3, "step={step}");
        assert!(out.viewport.exact);
        assert!(out.viewport.bytes_read <= projectdocs_text::SCROLL_READ_BYTES);
        vp = out.viewport;
    }
    let _ = f;
}

#[test]
fn jumping_to_a_line_inside_the_current_window_is_cheap() {
    // 跳到当前视口内的行：应该只读一个窗口，不碰索引的大范围扫描。
    let data = numbered(50_000, 40);
    let (f, mut doc) = open(&data);
    let mut idx = projectdocs_core::IndexBuild::new()
        .build(&mut doc, None)
        .unwrap();
    let vp = viewport(1_000, 24);
    let mut c = ctx(&mut doc, Some(&mut idx), data.len() as u64);
    let out = scroll(&vp, &mut c, ScrollRequest::ToLine(1_010), 3);
    assert_eq!(out.viewport.top_line, 1_010);
    assert!(out.viewport.exact);
    assert_eq!(out.viewport.bytes_read, projectdocs_text::SCROLL_READ_BYTES);
    let _ = f;
}

#[test]
fn viewport_last_line_uses_the_page_size() {
    let vp = viewport(10, 24);
    assert_eq!(vp.top_line, 10);
    assert_eq!(vp.last_line(), 33);
    // 饱和：不会因为 page_rows 极端而溢出
    let vp = viewport(u64::MAX, 24);
    assert_eq!(vp.last_line(), u64::MAX);
}

#[test]
fn measure_line_height_agrees_with_the_average() {
    let data = numbered(1_000, 40); // 每行 41 字节（含 \n）
    let (f, mut doc) = open(&data);
    let bpl = measure_line_height(&mut doc).unwrap();
    assert!((bpl - 41.0).abs() < 0.01, "{bpl}");
    let _ = f;
}

#[test]
fn measure_line_height_returns_none_only_for_an_empty_file() {
    // 没有任何行尾的文件：切分器仍然给出「一行」（整份文件就是那一行），
    // 所以平均值是 `len / 1` —— 不是 `None`。`None` 只留给空文件。
    let (f, mut doc) = open(&vec![b'a'; 10_000]);
    let bpl = measure_line_height(&mut doc).expect("整份文件是一行，仍能量出平均行长");
    assert!((bpl - 10_000.0).abs() < 0.01, "{bpl}");
    let _ = f;

    let (f, mut doc) = open(b"");
    assert!(measure_line_height(&mut doc).is_none());
    let _ = f;
}

#[test]
fn rows_for_height_never_returns_zero() {
    assert_eq!(rows_for_height(600 - 34, 20), 28);
    assert_eq!(rows_for_height(0, 20), 1, "至少一行，否则分页会除零");
}

// ── 阶段四 1.1c：按视觉行滚动 ─────────────────────────────────────────

/// 6 行 × 20 列；列宽 10 → 每行 2 个视觉行。
fn wrapped_ctx(
    doc: &mut Document,
    data_len: u64,
) -> (
    Viewport,
    projectdocs_core::LineIndex,
    u64,
) {
    let idx = projectdocs_core::IndexBuild::new().build(doc, None).unwrap();
    let vp = Viewport {
        page_rows: 2,
        columns: 10,
        wrap: Some(10),
        ..Viewport::default()
    };
    (vp, idx, data_len)
}

#[test]
fn visual_wheel_scroll_moves_by_visual_rows() {
    let data = numbered(6, 20);
    let (f, mut doc) = open(&data);
    let (vp0, mut idx, len) = wrapped_ctx(&mut doc, data.len() as u64);
    let mut c = ctx(&mut doc, Some(&mut idx), len);
    let warm = scroll(&vp0, &mut c, ScrollRequest::ToLine(0), 1);
    assert_eq!((warm.viewport.top_line, warm.viewport.top_seg), (0, 0));
    assert!(warm.viewport.rows.len() >= 2);
    let out = scroll(&warm.viewport, &mut c, ScrollRequest::Lines(1), 1);
    assert_eq!(
        (out.viewport.top_line, out.viewport.top_seg),
        (0, 1),
        "滚轮一格 = 一个视觉行，不是一整个缓冲行"
    );
    assert_eq!(out.viewport.rows[0].seg_index, 1);
    assert!(
        out.viewport.bytes_read as u64 <= u64::from(projectdocs_text::SCROLL_READ_BYTES),
        "视觉行滚动的读取量仍受 128 KiB 约束"
    );
    let _ = f;
}

#[test]
fn visual_page_down_moves_exactly_one_screen_of_visual_rows() {
    let data = numbered(6, 20);
    let (f, mut doc) = open(&data);
    let (vp0, mut idx, len) = wrapped_ctx(&mut doc, data.len() as u64);
    let mut c = ctx(&mut doc, Some(&mut idx), len);
    let warm = scroll(&vp0, &mut c, ScrollRequest::ToLine(0), 1);
    let out = scroll(&warm.viewport, &mut c, ScrollRequest::Page(1), 1);
    // 一屏 2 个视觉行：从 (0,0) 往下 2 行 = 第 1 条的段 0。
    assert_eq!((out.viewport.top_line, out.viewport.top_seg), (1, 0));
    assert_eq!(out.viewport.rows[0].line_no, 1);
    assert_eq!(out.viewport.rows[0].seg_index, 0);
    let _ = f;
}

#[test]
fn visual_scroll_up_goes_back_one_visual_row_across_lines() {
    let data = numbered(6, 20);
    let (f, mut doc) = open(&data);
    let (vp0, mut idx, len) = wrapped_ctx(&mut doc, data.len() as u64);
    let mut c = ctx(&mut doc, Some(&mut idx), len);
    let warm = scroll(&vp0, &mut c, ScrollRequest::ToLine(2), 1);
    assert_eq!(warm.viewport.top_line, 2);
    let out = scroll(&warm.viewport, &mut c, ScrollRequest::Lines(-1), 1);
    assert_eq!(
        (out.viewport.top_line, out.viewport.top_seg),
        (1, 1),
        "上滚一格 = 上一行的最后一个视觉行"
    );
    assert!(
        out.viewport.bytes_read as u64 <= u64::from(projectdocs_text::SCROLL_READ_BYTES),
        "回看窗口也必须 ≤ 128 KiB"
    );
    let _ = f;
}

#[test]
fn visual_scroll_up_inside_the_top_line_lands_on_the_previous_segment() {
    let data = numbered(6, 20);
    let (f, mut doc) = open(&data);
    let (vp0, mut idx, len) = wrapped_ctx(&mut doc, data.len() as u64);
    let mut c = ctx(&mut doc, Some(&mut idx), len);
    let warm = scroll(&vp0, &mut c, ScrollRequest::ToLine(0), 1);
    let down = scroll(&warm.viewport, &mut c, ScrollRequest::Lines(1), 1);
    assert_eq!((down.viewport.top_line, down.viewport.top_seg), (0, 1));
    let up = scroll(&down.viewport, &mut c, ScrollRequest::Lines(-1), 1);
    assert_eq!((up.viewport.top_line, up.viewport.top_seg), (0, 0));
    assert_eq!(up.viewport.rows[0].seg_index, 0);
    let _ = f;
}

#[test]
fn to_position_lands_on_the_requested_wrap_segment() {
    let data = b"abcdef\ngh\n";
    let (f, mut doc) = open(data);
    let mut idx = projectdocs_core::IndexBuild::new()
        .build(&mut doc, None)
        .unwrap();
    let current = Viewport {
        top_line: 0,
        top_seg: 0,
        page_rows: 4,
        columns: 80,
        wrap: Some(3),
        ..Default::default()
    };
    let mut c = ctx(&mut doc, Some(&mut idx), data.len() as u64);
    let out = scroll(
        &current,
        &mut c,
        ScrollRequest::ToPosition { line: 0, seg: 1 },
        1,
    );
    assert_eq!(
        (out.viewport.top_line, out.viewport.top_seg),
        (0, 1),
        "ToPosition 必须落在请求的段上，而不是行首"
    );
    assert_eq!(
        out.viewport
            .rows
            .first()
            .map(|r| (r.line_no, r.seg_index)),
        Some((0, 1)),
        "重排的第一条视觉行就是该段"
    );
    let _ = f;
}

#[test]
fn jump_to_end_shows_the_last_visual_rows_when_wrapped() {
    let data = numbered(6, 20);
    let (f, mut doc) = open(&data);
    let (vp0, mut idx, len) = wrapped_ctx(&mut doc, data.len() as u64);
    let mut c = ctx(&mut doc, Some(&mut idx), len);
    let out = scroll(&vp0, &mut c, ScrollRequest::ToEnd, 1);
    assert_eq!(out.viewport.rows.len(), 4, "一屏 2 行 + 2 行余量");
    let last = out.viewport.rows.last().unwrap();
    assert_eq!(last.line_no, 5, "最后一行必须在屏幕上");
    assert_eq!(last.seg.end, 20, "最后一段必须覆盖到行尾");
    assert_eq!(
        out.viewport.top_line, 4,
        "顶行是「最后 4 个视觉行」的第一条（第 4 条的段 0）"
    );
    let _ = f;
}
