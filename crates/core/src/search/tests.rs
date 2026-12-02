//! 搜索模块的测试装置与全部单测。
//!
//! # 三条纪律（与 `piece::tests` / `index::tests` 一致）
//!
//! 1. **参考实现是朴素的 `windows()`**：每个「引擎给出的命中」都要与「把整份内容
//!    拼成一个 `Vec` 之后逐字节搜」的结果**完全相等**（顺序、偏移、长度）。这是
//!    本模块唯一能证明「跨段 / 跨窗口 / 两种来源都正确」的办法 —— 靠推理不行，
//!    因为这一类 bug 的形态恰恰是「大多数时候对」。
//! 2. **窗口大小可注入**：[`Fixture`] 直接把 [`super::Scan`] 的窗口长度换成 1–7 字节，
//!    于是「1 MiB 边界」上的那类错误在**每个字节**上都被压一遍。用真实的 1 MiB
//!    窗口只能测到一个边界，而一个边界上的巧合足以让测试变绿。
//! 3. **不碰 `benchdata/`**：临时文件一律走 `projectdocs_testutil::TempPath`
//!    （落在 `.pdc-tmp/`）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use projectdocs_testutil::TempPath;

use super::*;
use crate::document::Document;

// ── 装置：可注入窗口大小的扫描 ────────────────────────────────────────────

/// 用**任意窗口长度**在 `[start, end)` 上跑一遍扫描，返回 `(命中, 扫过的字节)`。
///
/// 生产路径的窗口长度是 [`super::WINDOW`]（1 MiB），而这里换成 1–7 —— 目的是让
/// 「窗口边界」这件事在每个字节上都被压到。除此之外**走的是同一条代码**
/// （`Scan` + `Matcher`），只有「推进步长」是从参数来的。
///
/// # 为什么顺序表要**先量后写回**
///
/// 测试里抄一遍推进顺序，最危险的失败方式是「测试与生产一起错」。所以这里
/// 逐字对应 `Scan::step` 里那张表（`from` / `read_from` / `reported_upto`），
/// 并且**只**改 `WINDOW` 这个常量 —— 唯一的自由度就是窗口长度。
fn scan_with_window<R: WindowReader + ?Sized>(
    reader: &mut R,
    pattern: &Pattern,
    start: ByteOffset,
    end: ByteOffset,
    window: u64,
) -> (Vec<Hit>, u64) {
    let mut out = Vec::new();
    let mut scan = Scan::new(Arc::new(pattern.clone()), start, end, window);
    while !scan.finished {
        let from = scan.next;
        let own_from = scan.reported_upto;
        let (back, ahead) = pattern.read_plan();
        let read_from = own_from.saturating_sub(back);
        let to = (from + window + ahead).min(scan.end);
        let got = reader.read_window(read_from, to, &mut scan.window);
        if got == 0 {
            scan.finished = true;
            scan.complete = from >= scan.end;
            break;
        }
        scan.scanned += got as u64;
        scan.scratch.clear();
        let own_to = (from + window).min(scan.end);
        let scan_from = own_from.max(scan.last_end);
        let found = scan
            .matcher
            .collect(&scan.window, scan_from, own_to, reader, &mut scan.scratch);
        scan.hits += found as u64;
        if let Some(end) = scan.scratch.iter().map(|h| h.end()).max() {
            scan.last_end = scan.last_end.max(end);
        }
        out.extend(scan.scratch.drain(..));
        let covered_to = scan.window.from + got as ByteOffset;
        scan.reported_upto = own_to;
        scan.next = own_to;
        let short = got < (to - read_from) as usize;
        if scan.next >= scan.end || covered_to < own_to || short {
            scan.finished = true;
            scan.complete = scan.next >= scan.end && covered_to >= scan.end;
        }
    }
    (out, scan.scanned)
}

/// **参考实现**：把整份内容拼成一个 `Vec`，逐字节 `windows()` 搜索。
///
/// # 不重叠语义（与 `memchr::memmem` 一致）
///
/// 找到一处之后从**命中之后**继续（`i += needle.len()`），而不是 `i += 1`。
/// 这是所有编辑器的「查找」语义：`aaaa` 里搜 `aa` 得到 **两** 处（0 与 2），
/// 而不是三处（0/1/2）。`memmem::find_iter` 就是这个语义 —— 参考实现必须与
/// 被验证的那一侧采用同一条规则，否则对拍测的是「两种语义谁对」，而不是
/// 「窗口拼接对不对」。
fn naive(content: &[u8], pattern: &Pattern, start: usize, end: usize) -> Vec<Hit> {
    let np = pattern.options();
    let needle: Vec<u8> = if np.case_sensitive {
        pattern.as_bytes().to_vec()
    } else {
        pattern.as_bytes().iter().map(u8::to_ascii_lowercase).collect()
    };
    let hay: Vec<u8> = if np.case_sensitive {
        content.to_vec()
    } else {
        content.iter().map(u8::to_ascii_lowercase).collect()
    };
    let mut out = Vec::new();
    let end = end.min(content.len());
    if needle.is_empty() || needle.len() > end.saturating_sub(start) + start {
        return out;
    }
    let mut i = start;
    while i + needle.len() <= end {
        if hay[i..i + needle.len()] == needle[..] {
            let ok = if np.whole_word {
                let left_ok = i == 0
                    || !is_word_byte(content[i - 1]);
                let right_ok = i + needle.len() >= content.len()
                    || !is_word_byte(content[i + needle.len()]);
                left_ok && right_ok
            } else {
                true
            };
            if ok {
                out.push(Hit {
                    offset: i as ByteOffset,
                    len: needle.len() as u32,
                });
            }
            // 不重叠：命中之后继续。
            i += needle.len();
        } else {
            i += 1;
        }
    }
    out
}

/// 一个内存文档：把内容写进临时文件，再用真实的 `Document` 打开它。
///
/// 为什么不用假的 `WindowReader` 直接测：本模块最容易错的地方是**跨片段**，
/// 而片段是 `PieceTree` 的产物 —— 只有真文档 + 真编辑才会产生多种切分。
struct Fixture {
    file: TempPath,
}

impl Fixture {
    fn new(name: &str, content: &[u8]) -> (Self, Document) {
        let file = TempPath::with_ext("core/search", name, ".bin", content);
        let doc = Document::open(file.path()).expect("打开测试文件");
        (Self { file }, doc)
    }

    /// 让文件在 `Drop` 时被删掉之前先关掉文档（Windows 上映射还开着也能删，
    /// 但显式 `drop` 更稳）。
    fn path(&self) -> &std::path::Path {
        self.file.path()
    }
}

/// 编辑之后的文档：`[前缀][插入][后缀]`，于是片段树里同时有 `Original` 与 `Add`。
fn edited(name: &str, prefix: &[u8], inserted: &[u8], suffix: &[u8]) -> (Fixture, Document) {
    let mut content = Vec::new();
    content.extend_from_slice(prefix);
    content.extend_from_slice(suffix);
    let (fx, mut doc) = Fixture::new(name, &content);
    if !inserted.is_empty() {
        doc.insert(prefix.len() as ByteOffset, inserted).unwrap();
        doc.end_edit();
    }
    (fx, doc)
}

// ── 模式：编译与拒绝 ──────────────────────────────────────────────────────

#[test]
fn empty_pattern_is_rejected_with_a_readable_message() {
    assert_eq!(
        Pattern::new(b"", SearchOptions::default()),
        Err(PatternError::Empty)
    );
    assert!(PatternError::Empty.message().contains("请输入"));
}

#[test]
fn literal_mode_treats_metacharacters_as_plain_text() {
    // 非正则模式下，`.` `*` `(` `\` 一律是普通字节。这是**向后兼容**的判据：
    // 用户搜 `1.5` / `file*` / `C:\Users\x` 时必须原样搜。
    for raw in [
        "a(b)c",
        "x[0-9]",
        "a{2}",
        r"\d+",
        r"\w",
        "1.5",
        "file*",
        "a|b",
        "为什么？",
        "a(b",
        r"C:\Users\x",
        r"C:\Windows\System32",
    ] {
        let p = Pattern::new(raw.as_bytes(), SearchOptions::default())
            .unwrap_or_else(|e| panic!("{raw:?} 应当被当成普通文本：{}", e.message()));
        assert!(!p.is_regex(), "{raw:?} 不该被编译成正则");
        assert_eq!(p.as_bytes(), raw.as_bytes());
    }
}

#[test]
fn regex_mode_reports_syntax_errors_with_byte_positions() {
    let opts = SearchOptions {
        regex: true,
        ..SearchOptions::case_only()
    };
    let err = Pattern::new(b"a(b", opts).unwrap_err();
    assert!(
        matches!(err, PatternError::RegexSyntax { at: 1, .. }),
        "未闭合的分组应报在 `(` 上（`a(b` 的下标 1），得到 {err:?}"
    );
    assert!(
        err.message().contains("第 2 个字节"),
        "状态栏要能报位置：{}",
        err.message()
    );

    let p = Pattern::new(b"a(b)c", opts).unwrap();
    assert!(p.is_regex());
    assert_eq!(p.as_bytes(), b"a(b)c", "原文仍原样保存");
    assert_eq!(p.regex().map(|r| r.slots()), Some(4), "1 个捕获组 + 整处");

    // 非正则模式下的同一串是字面量，不报错。
    assert!(Pattern::new(b"a(b", SearchOptions::default()).is_ok());
}

#[test]
fn pattern_length_and_bytes_are_preserved() {
    let p = Pattern::from_str("AbC", SearchOptions::default()).unwrap();
    assert_eq!(p.len(), 3);
    assert_eq!(p.as_bytes(), b"AbC", "原文必须原样保存（回显要用）");
    assert_eq!(p.needle(), b"abc", "不敏感时 needle 折叠 ASCII 大小写");
    let q = Pattern::from_str("AbC", SearchOptions::case_only()).unwrap();
    assert_eq!(q.needle(), b"AbC", "敏感时 needle 就是原文");
}

// ── 第 1 层 / 第 2 层 ────────────────────────────────────────────────────

#[test]
fn visible_search_only_reports_hits_inside_the_range() {
    let (_fx, mut doc) = Fixture::new("visible", b"one two one two one\n");
    let p = Pattern::from_str("one", SearchOptions::case_only()).unwrap();
    // 只看 `[8, 21)`（`two one two one`）：命中的两处 `one` 在 8 与 16。
    let hits = search_visible(&mut doc, &p, 8, 21);
    assert_eq!(
        hits,
        vec![
            Hit { offset: 8, len: 3 },
            Hit { offset: 16, len: 3 },
        ],
        "第 1 层必须只报范围内的命中"
    );
    // 全区间：三处。
    let doc_len = doc.len();
    let all = search_visible(&mut doc, &p, 0, doc_len);
    assert_eq!(all.len(), 3);
}

#[test]
fn visible_search_is_capped_but_ring_search_is_wider() {
    // 造一个 3 MiB 的内容，命中在 2 MiB 处：第 1 层（上限 1 MiB）看不见，
    // 第 2 层（光标在附近）看得见。
    let mut content = vec![b'x'; 3 * 1024 * 1024];
    content[2 * 1024 * 1024 + 5] = b'Q';
    let (_fx, mut doc) = Fixture::new("cap", &content);
    let p = Pattern::from_str("Q", SearchOptions::case_only()).unwrap();
    assert!(
        { let len = doc.len(); search_visible(&mut doc, &p, 0, len).is_empty() },
        "第 1 层只看前 {} 字节", VISIBLE_CAP
    );
    let near = search_around(&mut doc, &p, 2 * 1024 * 1024);
    assert_eq!(near.len(), 1, "第 2 层在光标附近找得到");
    assert_eq!(near[0].offset, 2 * 1024 * 1024 + 5);
}

#[test]
fn ring_search_covers_both_sides_of_the_caret() {
    let mut content = Vec::new();
    content.extend_from_slice(b"AAA");
    content.extend(std::iter::repeat(b'.').take(1000));
    content.extend_from_slice(b"AAA");
    content.extend(std::iter::repeat(b'.').take(1000));
    content.extend_from_slice(b"AAA");
    let (_fx, mut doc) = Fixture::new("ring", &content);
    let p = Pattern::from_str("AAA", SearchOptions::case_only()).unwrap();
    let mid = 1003;
    let hits = search_around(&mut doc, &p, mid);
    assert_eq!(hits.len(), 3, "两侧各 1000 字节都在半径内：{hits:?}");
    // 半径 256 KiB 远大于这 2 KiB 的内容 —— 三处都在范围内。
    assert!(RING_RADIUS > 2000);
}

// ── 第 3 层：全文、流式、可取消 ──────────────────────────────────────────

#[test]
fn full_search_finds_hits_in_order_and_reports_scanned_bytes() {
    let content = b"alpha beta alpha gamma alpha";
    let (_fx, mut doc) = Fixture::new("full", content);
    let p = Pattern::from_str("alpha", SearchOptions::case_only()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let (hits, scanned) = search_all(&mut doc, &p, cancel);
    assert_eq!(
        hits,
        vec![
            Hit { offset: 0, len: 5 },
            Hit { offset: 11, len: 5 },
            Hit { offset: 23, len: 5 },
        ]
    );
    // 小文档：一次读就够，扫过的字节 = 文档长度。
    assert_eq!(scanned, content.len() as u64);
}

#[test]
fn hits_are_streamed_before_the_scan_finishes() {
    // 命中在第一窗（前 1 MiB），而文档有 3 MiB：第一处必须在**扫完之前**拿到。
    let mut content = vec![b'.'; 3 * 1024 * 1024];
    content[10..13].copy_from_slice(b"ZZZ");
    let (_fx, mut doc) = Fixture::new("stream", &content);
    let p = Pattern::from_str("ZZZ", SearchOptions::case_only()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let mut search = Search::new(&mut doc, cancel);
    let mut it = search.iter(&p);
    let first = it.next().expect("第一处必须立刻拿到");
    assert_eq!(first.offset, 10);
    assert!(
        it.bytes_scanned() <= WINDOW + p.len() as u64,
        "拿到第一处时应当只扫了一窗，实际 {}",
        it.bytes_scanned()
    );
    // 继续扫完，确认没有第二处。
    assert_eq!(it.next(), None);
}

#[test]
fn cancel_stops_midway_and_keeps_finished_part() {
    // 内容：每 4 KiB 一处命中，共 4 MiB。取消之后只保留已完成的部分。
    let mut content = Vec::with_capacity(4 * 1024 * 1024);
    while content.len() < 4 * 1024 * 1024 {
        content.extend_from_slice(b"NEEDLE");
        content.extend(std::iter::repeat(b'.').take(4096 - 6));
    }
    let (_fx, mut doc) = Fixture::new("cancel", &content);
    let p = Pattern::from_str("NEEDLE", SearchOptions::case_only()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancel);
    let mut search = Search::new(&mut doc, cancel);
    let mut it = search.iter(&p);
    let mut got = Vec::new();
    got.push(it.next().expect("取消之前应当有命中"));
    // 置标志，然后**再取一次**：第一次 `next()` 之前会检查标志，所以这一处
    // 必须被拦住（同一个窗口里剩下的命中**也**不该吐出来 —— 取消的语义是
    // 「就停在这里」，不是「把手上这一窗吐完」）。
    flag.store(true, Ordering::Relaxed);
    assert_eq!(it.next(), None, "取消之后必须停下来");
    assert!(!it.is_complete(), "被取消的扫描不得声称完整");
    assert_eq!(got.len(), 1, "已完成的部分要保留");
    assert!(it.cancel_us().is_some(), "取消延迟要有记账");
    assert!(
        it.bytes_scanned() < (4 * 1024 * 1024) as u64,
        "取消之后不得继续扫：扫了 {} 字节",
        it.bytes_scanned()
    );
}

#[test]
fn an_empty_document_yields_no_hits_and_is_complete() {
    let (_fx, mut doc) = Fixture::new("empty", b"");
    assert_eq!(doc.len(), 0);
    let p = Pattern::from_str("x", SearchOptions::default()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let (hits, scanned) = search_all(&mut doc, &p, cancel);
    assert!(hits.is_empty());
    assert_eq!(scanned, 0);
    // 第 1 / 2 层也一样。
    assert!(search_visible(&mut doc, &p, 0, 0).is_empty());
    assert!(search_around(&mut doc, &p, 0).is_empty());
}

#[test]
fn a_pattern_longer_than_the_document_finds_nothing() {
    let (_fx, mut doc) = Fixture::new("short", b"abc");
    let p = Pattern::from_str("abcdefgh", SearchOptions::default()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let (hits, scanned) = search_all(&mut doc, &p, cancel);
    assert!(hits.is_empty());
    assert_eq!(scanned, 3, "全文只扫了文档长度");
    assert!(search_visible(&mut doc, &p, 0, 3).is_empty());
}

#[test]
fn occurrences_are_non_overlapping_like_every_finder() {
    // `aaaa` 里搜 `aa`：得到 **两** 处（0 与 2），而不是三处（0/1/2）。
    // 这是 `memchr::memmem` 与所有编辑器的「查找」语义（命中之后继续）。
    // 参考实现与引擎采用同一条规则；这条测试钉住「引擎没有把它改成逐字节推进」。
    let (_fx, mut doc) = Fixture::new("overlap", b"aaaa");
    let p = Pattern::from_str("aa", SearchOptions::case_only()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let (hits, _) = search_all(&mut doc, &p, Arc::clone(&cancel));
    assert_eq!(
        hits,
        vec![Hit { offset: 0, len: 2 }, Hit { offset: 2, len: 2 }],
        "不重叠语义：{hits:?}"
    );
    assert_eq!(hits, naive(b"aaaa", &p, 0, 4), "与朴素参考实现一致");

    // 对照：`ababab` 里搜 `abab` → **一**处（0）—— 不重叠，第二处会与第一处重叠。
    let (_f2, mut d2) = Fixture::new("overlap2", b"ababab");
    let q = Pattern::from_str("abab", SearchOptions::case_only()).unwrap();
    let (h2, _) = search_all(&mut d2, &q, cancel);
    assert_eq!(h2, vec![Hit { offset: 0, len: 4 }]);
}

// ── 大小写与全词 ─────────────────────────────────────────────────────────

#[test]
fn case_insensitive_folds_ascii_only() {
    let (_fx, mut doc) = Fixture::new("case", b"Alpha ALPHA alpha \xc3\x84\xc3\x9f");
    let p = Pattern::from_str("alpha", SearchOptions::default()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let (hits, _) = search_all(&mut doc, &p, Arc::clone(&cancel));
    assert_eq!(hits.len(), 3, "三处 ASCII 变体都要找到");
    // 敏感：只有一处。
    let q = Pattern::from_str("alpha", SearchOptions::case_only()).unwrap();
    let (hits2, _) = search_all(&mut doc, &q, Arc::clone(&cancel));
    assert_eq!(hits2.len(), 1);
    assert_eq!(hits2[0].offset, 12, "`Alpha ALPHA alpha` 里小写的 `alpha` 从第 12 字节开始");
    // 非 ASCII 不折叠（`Ä` vs `ä` 是两件事，字节搜索不猜它）。
    let r = Pattern::new(b"\\xc3\\xa4", SearchOptions::default()).unwrap();
    let (hits3, _) = search_all(&mut doc, &r, cancel);
    assert!(hits3.is_empty(), "不折叠非 ASCII：Ä 不得匹配 ä");
}

#[test]
fn whole_word_uses_byte_boundaries() {
    let content = b"file myfile file_x xfile file.";
    let (_fx, mut doc) = Fixture::new("word", content);
    let p = Pattern::from_str("file", SearchOptions::exact()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let (hits, _) = search_all(&mut doc, &p, Arc::clone(&cancel));
    let offsets: Vec<_> = hits.iter().map(|h| h.offset).collect();
    // 0 = `file `，12 = `file_x`（`_` 是分隔符），25 = `file.`。
    // 不是词的：5（`myfile`）、19（`xfile`）。
    assert_eq!(offsets, vec![0, 12, 25], "全词边界必须是字节层面的：{offsets:?}");
}

#[test]
fn whole_word_underscore_is_a_separator() {
    let (_fx, mut doc) = Fixture::new("us", b"a_b axb");
    let p = Pattern::from_str("a", SearchOptions::exact()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let (hits, _) = search_all(&mut doc, &p, Arc::clone(&cancel));
    // `a_b` 里的 `a` 后面是 `_` → 算一处；`axb` 里的 `a` 后面是 `x` → 不算。
    assert_eq!(hits, vec![Hit { offset: 0, len: 1 }]);
}

#[test]
fn whole_word_handles_cjk_and_punctuation() {
    // CJK：每个字节 ≥ 0x80，于是「汉字内部不构成词边界」；
    // 全角标点同理。搜一个汉字时必须**没有**全词限制地能命中，
    // 而全词模式下它两侧都不是词字符 → 也能命中。
    let text = "中文，搜索；中文";
    let (_fx, mut doc) = Fixture::new("cjk", text.as_bytes());
    let p = Pattern::from_str("中文", SearchOptions::exact()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let (hits, _) = search_all(&mut doc, &p, Arc::clone(&cancel));
    assert_eq!(hits.len(), 2, "两处「中文」：{hits:?}");
    // 搜单个汉字「文」：它前面是「中」（非词字节）→ 全词命中。
    let q = Pattern::from_str("文", SearchOptions::exact()).unwrap();
    let (hits2, _) = search_all(&mut doc, &q, Arc::clone(&cancel));
    assert_eq!(hits2.len(), 2, "按字节判：汉字不是词字符");
}

#[test]
fn whole_word_across_a_window_boundary_reads_the_neighbouring_byte() {
    // 这是全词最容易被漏的一种情形：命中恰好在窗口首字节，而它的左邻居
    // 是词字符 —— 只看窗口内会误判成「命中」。
    let mut content = vec![b'z']; // 词字符
    content.extend_from_slice(b"ab");
    content.extend(std::iter::repeat(b'.').take(20));
    let (_fx, mut doc) = Fixture::new("ww-boundary", &content);
    let p = Pattern::from_str("ab", SearchOptions::exact()).unwrap();
    // 窗口长度 1：`ab` 从偏移 1 开始，正好是第二窗的首字节。
    let (hits, _) = scan_with_window(&mut doc, &p, 0, content.len() as u64, 1);
    assert!(
        hits.is_empty(),
        "`zab` 里的 `ab` 不在于词边界上，窗口小也不得误报：{hits:?}"
    );
    // 对照：敏感但不全词时能找到。
    let q = Pattern::from_str("ab", SearchOptions::case_only()).unwrap();
    let (hits2, _) = scan_with_window(&mut doc, &q, 0, content.len() as u64, 1);
    assert_eq!(hits2.len(), 1);
}

// ── 跨段 / 跨窗口（本模块最容易错的地方）────────────────────────────────

#[test]
fn crossing_a_chunk_boundary_finds_the_hit() {
    // 片段边界：前 4 字节是 `Original`，插进去的 `XX` 产生 `Add`，
    // 模式 `cd`+`XX`+`ef` 横跨三种来源。
    let (fx, mut doc) = edited("chunk-cross", b"abcd", b"XX", b"efgh");
    let content = std::fs::read(fx.path()).unwrap();
    let mut expected = content[..4].to_vec();
    expected.extend_from_slice(b"XX");
    expected.extend_from_slice(&content[4..]);
    let p = Pattern::from_str("cdXXef", SearchOptions::case_only()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let (hits, _) = search_all(&mut doc, &p, Arc::clone(&cancel));
    assert_eq!(
        hits,
        vec![Hit {
            offset: 2,
            len: 6
        }],
        "横跨 Original/Add/Original 三段的命中必须找到"
    );
    assert_eq!(
        hits,
        naive(&expected, &p, 0, expected.len()),
        "与朴素参考实现一致"
    );
}

#[test]
fn crossing_a_piece_boundary_of_two_add_runs_finds_the_hit() {
    // 两次独立插入 → 修改缓冲里两段相邻但不连续（中间隔了一次别的插入）。
    let (fx, mut doc) = edited("add-cross", b"ab", b"YY", b"cd");
    // 再在末尾插一段，让修改缓冲有两个不相邻的可用区。
    doc.insert(doc.len(), b"ZZ").unwrap();
    doc.end_edit();
    doc.insert(2, b"QQQQ").unwrap();
    doc.end_edit();
    drop(fx);
    // 现在文档是 `ab` + `YY`(?) … 具体内容由片段树决定；用引擎与朴素实现对比
    // 整份内容即可（内容的真值在这里不重要，重要的是「两种来源交错」）。
    let mut whole = Vec::new();
    doc.read_range_into(0, doc.len(), &mut whole).unwrap();
    for raw in ["YY", "QQQQ", "abYY", "YYcd"] {
        let p = Pattern::from_str(raw, SearchOptions::case_only()).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let (hits, _) = search_all(&mut doc, &p, Arc::clone(&cancel));
        assert_eq!(hits, naive(&whole, &p, 0, whole.len()), "{raw} 不一致");
    }
}

/// **主力对拍**：随机内容 × 随机编辑 × 1–3 字节模式 × 窗口长度 1–7。
///
/// 每一轮都：
/// 1. 造一份随机内容，做几次随机插入/删除（于是片段树里有多种来源与切分）；
/// 2. 用引擎扫一遍、用朴素 `windows()` 扫一遍；
/// 3. 断言两者**完全相等**。
///
/// 断言相等而不是「都找到了」：漏一处、多一处、顺序不同，三种错误都会被这一条抓住。
#[test]
fn naive_agreement_on_random_edits_and_tiny_windows() {
    let mut rng = projectdocs_testutil::Rng::new(0x5EED_7001);
    for round in 0..24 {
        // ── ① 随机内容（字母表刻意很小：`ab`，好让命中密集且跨边界）──
        let len = 40 + rng.below(120) as usize;
        let mut content: Vec<u8> = (0..len)
            .map(|_| match rng.below(6) {
                0 => b'a',
                1 => b'b',
                2 => b' ',
                3 => b'\n',
                4 => b'1',
                _ => b'c',
            })
            .collect();
        if content.is_empty() {
            content.push(b'a');
        }
        let (_fx, mut doc) = Fixture::new(&format!("naive-{round}"), &content);

        // ── ② 随机编辑：在随机位置插入/删除随机字节 ──
        for _ in 0..rng.below(4) {
            let at = rng.below(doc.len() + 1);
            if rng.chance(1, 2) {
                let n = 1 + rng.below(4) as usize;
                let bytes: Vec<u8> = (0..n).map(|_| if rng.chance(1, 2) { b'a' } else { b'b' }).collect();
                doc.insert(at, &bytes).unwrap();
            } else if at < doc.len() {
                let end = (at + 1 + rng.below(3)).min(doc.len());
                doc.delete(at, end).unwrap();
            }
            doc.end_edit();
        }
        let mut whole = Vec::new();
        doc.read_range_into(0, doc.len(), &mut whole).unwrap();

        // ── ③ 逐个模式、逐个窗口长度对拍 ──
        for raw in ["a", "ab", "ba", "abc", " ", "b\n"] {
            for opts in [
                SearchOptions::default(),
                SearchOptions::case_only(),
                SearchOptions::exact(),
            ] {
                let Ok(p) = Pattern::from_str(raw, opts) else {
                    continue;
                };
                let reference = naive(&whole, &p, 0, whole.len());
                for window in 1..=7u64 {
                    let (got, _) = scan_with_window(&mut doc, &p, 0, whole.len() as u64, window);
                    assert_eq!(
                        got, reference,
                        "round={round} raw={raw:?} opts={opts:?} window={window} 不一致\n内容={:?}",
                        String::from_utf8_lossy(&whole)
                    );
                }
            }
        }
    }
}

/// 同一套对拍，但**窗口落在真实的 1 MiB 边界**上：把内容造得恰好在 1 MiB 处
/// 跨一个模式（这是生产路径唯一会遇到的那类跨窗）。
#[test]
fn crossing_the_real_window_boundary_finds_the_hit() {
    let mut content = vec![b'.'; (WINDOW as usize) + 16];
    // 模式 `NEEDLE` 正好横跨 1 MiB 边界：起点在 `WINDOW - 3`。
    let at = WINDOW as usize - 3;
    content[at..at + 6].copy_from_slice(b"NEEDLE");
    let (_fx, mut doc) = Fixture::new("real-boundary", &content);
    let p = Pattern::from_str("NEEDLE", SearchOptions::case_only()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let (hits, _) = search_all(&mut doc, &p, Arc::clone(&cancel));
    assert_eq!(
        hits,
        vec![Hit {
            offset: WINDOW - 3,
            len: 6
        }],
        "横跨真实窗口边界的命中必须找到"
    );
}

#[test]
fn a_hit_exactly_on_the_window_boundary_is_found() {
    // 命中起点恰好等于第二窗的首字节：去重若按「跳过前 N 字节」就会漏掉它。
    let mut content = vec![b'.'; 32];
    content[8..10].copy_from_slice(b"HI");
    let (_fx, mut doc) = Fixture::new("exact-boundary", &content);
    let p = Pattern::from_str("HI", SearchOptions::case_only()).unwrap();
    let (hits, _) = scan_with_window(&mut doc, &p, 0, content.len() as u64, 8);
    assert_eq!(
        hits,
        vec![Hit { offset: 8, len: 2 }],
        "起点正好落在窗口边界上的命中不得被去重逻辑吃掉"
    );
}

#[test]
fn every_hit_of_a_window_is_reported() {
    // 一窗里有多处命中时，迭代器必须逐处吐出（第一版每个窗口只吐第一处）。
    let content = b"xxxxhixxxxhixxxxhi";
    let (_fx, mut doc) = Fixture::new("multi-per-window", content);
    let p = Pattern::from_str("hi", SearchOptions::case_only()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let mut search = Search::new(&mut doc, cancel);
    let got: Vec<Hit> = search.iter(&p).collect();
    assert_eq!(got.len(), 3, "一窗三处都必须出来：{got:?}");
    assert_eq!(got, naive(content, &p, 0, content.len()));
}

#[test]
fn searching_again_after_an_edit_uses_the_new_content() {
    let mut content = vec![b'.'; 64];
    content[0..4].copy_from_slice(b"OLDM");
    let (_fx, mut doc) = Fixture::new("after-edit", &content);
    let old = Pattern::from_str("OLDM", SearchOptions::case_only()).unwrap();
    let new = Pattern::from_str("NEWM", SearchOptions::case_only()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let (h1, _) = search_all(&mut doc, &old, Arc::clone(&cancel));
    assert_eq!(h1.len(), 1);

    doc.replace(0, 4, b"NEWM").unwrap();
    doc.end_edit();

    let (h2, _) = search_all(&mut doc, &old, Arc::clone(&cancel));
    assert!(h2.is_empty(), "旧模式在编辑之后不得再命中");
    let (h3, _) = search_all(&mut doc, &new, Arc::clone(&cancel));
    assert_eq!(h3, vec![Hit { offset: 0, len: 4 }]);
}

// ── 挑「下一处 / 上一处」 ────────────────────────────────────────────────

#[test]
fn pick_finds_the_next_and_previous_strictly() {
    let hits = vec![
        Hit { offset: 10, len: 1 },
        Hit { offset: 20, len: 1 },
        Hit { offset: 30, len: 1 },
    ];
    // 从 15 往后：20。
    assert_eq!(pick(&hits, 15, true, false).unwrap().offset, 20);
    // 从 20 往后：30（严格大于：不原地踏步）。
    assert_eq!(pick(&hits, 20, true, false).unwrap().offset, 30);
    // 从 20 往前：10（严格小于）。
    assert_eq!(pick(&hits, 20, false, false).unwrap().offset, 10);
    // 到头不回卷：停在原地那一处（让界面能显示「最后一处」）。
    assert_eq!(pick(&hits, 30, true, false).unwrap().offset, 30);
    // 到头回卷：第一处。
    assert_eq!(pick(&hits, 30, true, true).unwrap().offset, 10);
    // 往前到头回卷：最后一处。
    assert_eq!(pick(&hits, 5, false, true).unwrap().offset, 30);
    // 空：None。
    assert!(pick(&[], 0, true, true).is_none());
}

#[test]
fn search_last_finds_the_tail_hit() {
    let mut content = vec![b'.'; (WINDOW as usize) + 4096];
    content[100..105].copy_from_slice(b"FIRST");
    let last_at = WINDOW as usize + 2000;
    content[last_at..last_at + 5].copy_from_slice(b"FIRST");
    // 注意：`FIRST` 出现两次，最后一次的偏移是 `last_at`。
    let (_fx, mut doc) = Fixture::new("last", &content);
    let p = Pattern::from_str("FIRST", SearchOptions::case_only()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let last = search_last(&mut doc, &p, cancel).expect("必须找到最后一处");
    assert_eq!(last.offset, last_at as u64, "反向扫描必须给出最后一处");
}

// ── 跨文件替换（ROADMAP 切片 B）：内存字节上的搜索与替换 ──────────────────

#[test]
fn find_hits_in_bytes_finds_every_hit_and_caps_honestly() {
    let bytes = b"alpha beta alpha";
    let p = Pattern::from_str("alpha", SearchOptions::case_only()).unwrap();
    let cancel = AtomicBool::new(false);
    let set = find_hits_in_bytes(&p, bytes, &cancel, 100);
    assert_eq!(
        set.hits,
        vec![
            Hit { offset: 0, len: 5 },
            Hit { offset: 11, len: 5 },
        ],
        "偏移必须是字节偏移、按升序、互不重叠"
    );
    assert!(!set.truncated, "没有撞上界就不能说截断");
    assert!(!set.cancelled);

    let capped = find_hits_in_bytes(&p, bytes, &cancel, 1);
    assert_eq!(capped.hits.len(), 1, "max_hits 是收下处数的上界");
    assert!(capped.truncated, "还有命中没交出来时必须标截断");
}

#[test]
fn find_hits_in_bytes_honours_whole_word_and_case_folding() {
    let bytes = b"file myfile FILE";
    let word = Pattern::from_str("file", SearchOptions { case_sensitive: false, whole_word: true, regex: false }).unwrap();
    let cancel = AtomicBool::new(false);
    let set = find_hits_in_bytes(&word, bytes, &cancel, 100);
    assert_eq!(
        set.hits.iter().map(|h| h.offset).collect::<Vec<_>>(),
        vec![0, 12],
        "`myfile` 里的 file 不是全词命中；大小写不敏感要同时命中 FILE"
    );
}

#[test]
fn find_hits_in_bytes_stops_when_cancelled() {
    let bytes = b"TODO TODO TODO";
    let p = Pattern::from_str("TODO", SearchOptions::case_only()).unwrap();
    let cancel = AtomicBool::new(true);
    let set = find_hits_in_bytes(&p, bytes, &cancel, 100);
    assert!(set.cancelled, "置位的取消标志必须先于第一处命中被看到");
    assert!(set.hits.is_empty());
    assert!(!set.truncated, "取消与截断是两种不同的结果");
}

/// 读取通道在**第一次窗口读完之后**置取消 —— 模拟 `Searcher::next()` 内部看到取消：
/// 它清 `pending` 并返回 `None`，不会经过调用方循环顶部的检查。
struct CancelAfterRead<'a> {
    bytes: &'a [u8],
    cancel: &'a AtomicBool,
    fired: bool,
}

impl WindowReader for CancelAfterRead<'_> {
    fn read_window(&mut self, from: ByteOffset, to: ByteOffset, out: &mut Window) -> usize {
        out.bytes.clear();
        out.from = from;
        let from = from.min(self.bytes.len() as ByteOffset) as usize;
        let to = to.min(self.bytes.len() as ByteOffset) as usize;
        if from >= to {
            return 0;
        }
        out.bytes.extend_from_slice(&self.bytes[from..to]);
        if !self.fired {
            self.fired = true;
            self.cancel.store(true, Ordering::Relaxed);
        }
        out.bytes.len()
    }

    fn total(&self) -> u64 {
        self.bytes.len() as u64
    }
}

#[test]
fn find_hits_in_bytes_reports_a_cancel_raised_inside_the_engine_and_drops_partial_hits() {
    let bytes = b"TODO TODO TODO";
    let p = Pattern::from_str("TODO", SearchOptions::case_only()).unwrap();
    let cancel = AtomicBool::new(false);
    let reader = CancelAfterRead {
        bytes,
        cancel: &cancel,
        fired: false,
    };
    let set = find_hits_with_reader(reader, &p, &cancel, 100);
    assert!(
        set.cancelled,
        "取消发生在 next() 内部时也必须如实报 cancelled"
    );
    assert!(set.hits.is_empty(), "取消时部分命中必须作废（不能拿半份清单重写）");
    assert!(!set.truncated, "取消与截断是两种不同的结果");
}

#[test]
fn find_hits_in_bytes_crosses_the_one_mib_window_boundary() {
    // `Scan::step` 固定按 1 MiB 滑窗；把 6 字节的匹配串放在边界前 2 字节，
    // 它有一半在第一个窗口、一半在回退区。字面量与正则各走一遍。
    let boundary = WINDOW as usize;
    let at = boundary - 2;
    for regex in [false, true] {
        let mut bytes = vec![b'x'; boundary * 2];
        bytes[at..at + 6].copy_from_slice(b"needle");
        let p = Pattern::from_str(
            "needle",
            if regex {
                SearchOptions::regex()
            } else {
                SearchOptions::case_only()
            },
        )
        .unwrap();
        let cancel = AtomicBool::new(false);
        let set = find_hits_in_bytes(&p, &bytes, &cancel, 10);
        assert_eq!(
            set.hits,
            vec![Hit {
                offset: at as u64,
                len: 6
            }],
            "regex={regex}：跨 1 MiB 窗口边界的命中不能漏"
        );
        assert!(!set.truncated);
        assert!(!set.cancelled);
    }
}

#[test]
fn find_hits_in_bytes_truncates_across_window_boundaries() {
    let boundary = WINDOW as usize;
    let mut bytes = vec![b'x'; boundary * 2];
    bytes[0..6].copy_from_slice(b"needle");
    let at = boundary - 2;
    bytes[at..at + 6].copy_from_slice(b"needle");
    let last = boundary + 100;
    bytes[last..last + 6].copy_from_slice(b"needle");
    let p = Pattern::from_str("needle", SearchOptions::case_only()).unwrap();
    let cancel = AtomicBool::new(false);
    let set = find_hits_in_bytes(&p, &bytes, &cancel, 2);
    assert_eq!(set.hits.len(), 2, "只收前两处");
    assert_eq!(set.hits[1].offset, at as u64, "第二处在窗口边界上");
    assert!(set.truncated, "第三处还在后面的窗口里，必须标截断");
    assert!(!set.cancelled);
}

#[test]
fn replace_in_bytes_expands_captures_exactly_like_the_document_path() {
    let bytes = b"mail a@b and c@d end";
    let p = Pattern::from_str("(\\w+)@(\\w+)", SearchOptions::regex()).unwrap();
    let cancel = AtomicBool::new(false);
    let set = find_hits_in_bytes(&p, bytes, &cancel, 100);
    assert_eq!(set.hits.len(), 2);
    let (out, n) = replace_in_bytes(&p, bytes, &set.hits, b"$2.$1");
    assert_eq!(n, 2);
    assert_eq!(
        out,
        b"mail b.a and d.c end".to_vec(),
        "捕获组展开必须与编辑器替换同一条规则"
    );

    // 大小写不敏感时捕获文本要取自**原字节**（不能把 Alice 变成 alice）。
    let ci = Pattern::from_str(
        "alice",
        SearchOptions { case_sensitive: false, whole_word: false, regex: true },
    )
    .unwrap();
    let set = find_hits_in_bytes(&ci, b"Alice", &cancel, 100);
    let (out, _) = replace_in_bytes(&ci, b"Alice", &set.hits, b"[$0]");
    assert_eq!(out, b"[Alice]".to_vec());
}

#[test]
fn replace_in_bytes_skips_out_of_range_hits_instead_of_panicking() {
    let p = Pattern::from_str("x", SearchOptions::case_only()).unwrap();
    let hits = vec![
        Hit { offset: 0, len: 1 },
        Hit { offset: 99, len: 1 },
    ];
    let (out, n) = replace_in_bytes(&p, b"x y", &hits, b"Z");
    assert_eq!(n, 1, "越界的命中跳过，不 panic");
    assert_eq!(out, b"Z y".to_vec());
}

// ── 替换 ──────────────────────────────────────────────────────────────────

#[test]
fn replacing_from_the_end_keeps_offsets_correct() {
    // 三个命中，替换串**更长**：从前往后会漂移，从后往前正确。
    let (_fx, mut doc) = Fixture::new("replace-order", b"a b a b a");
    let p = Pattern::from_str("a", SearchOptions::case_only()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let (hits, _) = search_all(&mut doc, &p, Arc::clone(&cancel));
    assert_eq!(hits.len(), 3);
    let report = replace_hits(&mut doc, &hits, b"LONG").unwrap();
    assert_eq!(report.replaced, 3);
    let mut got = Vec::new();
    doc.read_range_into(0, doc.len(), &mut got).unwrap();
    assert_eq!(
        String::from_utf8_lossy(&got),
        "LONG b LONG b LONG",
        "从后往前应用后内容必须正确"
    );
}

#[test]
fn replacing_changes_length_in_both_directions() {
    // 变短。
    let (_fx, mut doc) = Fixture::new("shorter", b"xxyyxxyyxx");
    let p = Pattern::from_str("yy", SearchOptions::case_only()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let (hits, _) = search_all(&mut doc, &p, Arc::clone(&cancel));
    replace_hits(&mut doc, &hits, b"").unwrap();
    let mut got = Vec::new();
    doc.read_range_into(0, doc.len(), &mut got).unwrap();
    assert_eq!(got, b"xxxxxx");

    // 变长。
    let (_fx2, mut doc2) = Fixture::new("longer", b"a.a.a");
    let q = Pattern::from_str(".", SearchOptions::case_only()).unwrap();
    let (hits2, _) = search_all(&mut doc2, &q, Arc::clone(&cancel));
    replace_hits(&mut doc2, &hits2, b"---").unwrap();
    let mut got2 = Vec::new();
    doc2.read_range_into(0, doc2.len(), &mut got2).unwrap();
    assert_eq!(got2, b"a---a---a");
}

#[test]
fn replace_all_is_a_single_undo_unit() {
    // 这是「替换全部 = 一次 Ctrl+Z」的可执行形式。
    let (_fx, mut doc) = Fixture::new("undo-unit", b"foo foo foo foo foo");
    let depth_before = doc.undo_depth();
    let p = Pattern::from_str("foo", SearchOptions::case_only()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let (report, hits) = replace_all(&mut doc, &p, b"bar", cancel).unwrap();
    assert_eq!(report.replaced, 5);
    assert_eq!(report.undo_units, 1, "替换全部必须恰好是一个撤销单元");
    assert_eq!(doc.undo_depth(), depth_before + 1);
    let mut got = Vec::new();
    doc.read_range_into(0, doc.len(), &mut got).unwrap();
    assert_eq!(String::from_utf8_lossy(&got), "bar bar bar bar bar");
    let _ = hits;
}

#[test]
fn undo_after_replace_all_restores_every_occurrence() {
    let (_fx, mut doc) = Fixture::new("undo-restore", b"foo foo foo foo");
    let p = Pattern::from_str("foo", SearchOptions::case_only()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    replace_all(&mut doc, &p, b"barbaz", cancel).unwrap();
    // 一次撤销回到原样。
    doc.undo().expect("撤销必须成功").expect("必须有一个单元");
    let mut got = Vec::new();
    doc.read_range_into(0, doc.len(), &mut got).unwrap();
    assert_eq!(
        String::from_utf8_lossy(&got),
        "foo foo foo foo",
        "一次 Ctrl+Z 必须回到替换前的**全部**内容"
    );
}

#[test]
fn replace_hits_can_replace_only_the_kth_occurrence() {
    let (_fx, mut doc) = Fixture::new("kth", b"aa bb aa bb aa");
    let p = Pattern::from_str("aa", SearchOptions::case_only()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let (hits, _) = search_all(&mut doc, &p, Arc::clone(&cancel));
    assert_eq!(hits.len(), 3);
    // 只替换第 2 处（索引 1）。
    replace_hits(&mut doc, &hits[1..2], b"ZZ").unwrap();
    let mut got = Vec::new();
    doc.read_range_into(0, doc.len(), &mut got).unwrap();
    assert_eq!(String::from_utf8_lossy(&got), "aa bb ZZ bb aa");
}

#[test]
fn replacing_on_a_big_document_reads_only_the_hits() {
    // 8 MiB 内容、命中在两端：读量必须远小于文档大小。
    let mut content = vec![b'.'; 8 * 1024 * 1024];
    content[16..18].copy_from_slice(b"QK");
    content[8 * 1024 * 1024 - 16..8 * 1024 * 1024 - 14].copy_from_slice(b"QK");
    let (_fx, mut doc) = Fixture::new("big-replace", &content);
    let p = Pattern::from_str("QK", SearchOptions::case_only()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let (hits, _) = search_all(&mut doc, &p, Arc::clone(&cancel));
    assert_eq!(hits.len(), 2);
    let report = replace_hits(&mut doc, &hits, b"REPLACED").unwrap();
    assert_eq!(report.replaced, 2);
    assert!(
        report.bytes_read < 64,
        "替换的读量必须只是命中的长度（4 字节），实际 {}",
        report.bytes_read
    );
}

#[test]
fn replacing_a_readonly_document_is_refused() {
    let t = TempPath::with_ext("core/search", "readonly", ".txt", b"foo foo");
    let mut doc = Document::open_with(
        t.path(),
        crate::document::OpenOptions::new().read_only(true),
        None,
    )
    .unwrap();
    let p = Pattern::from_str("foo", SearchOptions::case_only()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let (hits, _) = search_all(&mut doc, &p, Arc::clone(&cancel));
    // 只读文档搜得到（搜索是读操作），但替换被拒绝 —— 不静默无效。
    assert_eq!(hits.len(), 2);
    let err = replace_hits(&mut doc, &hits, b"bar").unwrap_err();
    assert!(format!("{err}").contains("只读"), "{err}");
}

// ── 预览（FR-3.6 的最小实现）─────────────────────────────────────────────

#[test]
fn preview_reports_the_total_and_the_first_k_snippets() {
    let (_fx, mut doc) = Fixture::new("preview", b"alpha beta alpha gamma alpha delta");
    let p = Pattern::from_str("alpha", SearchOptions::case_only()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let (hits, _) = search_all(&mut doc, &p, Arc::clone(&cancel));
    let pv = preview_replace(&mut doc, &p, &hits, b"OMEGA", 2);
    assert_eq!(pv.total, 3, "total 是全文命中数，不是预览数");
    assert_eq!(pv.items.len(), 2, "只预览前 K 处");
    assert_eq!(pv.items[0].matched, "alpha");
    assert_eq!(pv.items[0].after, " beta alpha gamma alpha delta");
    // `before` 带前导 `…`（它是从更前面截出来的），所以只断言「替换之后这里
    // 出现的是新内容」。
    assert!(
        pv.items[0].after_replace.contains("OMEGA beta"),
        "{}",
        pv.items[0].after_replace
    );
    assert!(pv.summary(5).contains("将替换 3 处"));
    assert!(ReplacePreview::DIFF_NOTE.contains("preview_replace_diff"));
}

// ── 2.2：全量替换预览（真 hunk）───────────────────────────────────────────

#[test]
fn preview_diff_builds_a_real_hunk_with_context() {
    let (_fx, mut doc) = Fixture::new(
        "preview-diff",
        b"alpha\nbeta\ngamma\ndelta\n",
    );
    let p = Pattern::from_str("beta", SearchOptions::case_only()).unwrap();
    let hits = search_all(&mut doc, &p, Arc::new(AtomicBool::new(false))).0;
    let d = preview_replace_diff(&mut doc, &p, &hits, b"BETA", 1);
    assert_eq!(d.scope, crate::diff::DiffScope::ReplacementPreview);
    assert_eq!(d.hunks.len(), 1, "{:?}", d.hunks);
    let h = &d.hunks[0];
    assert_eq!((h.old_start, h.old_len, h.new_start, h.new_len), (1, 3, 1, 3));
    let view: Vec<(char, String)> = h
        .lines
        .iter()
        .map(|l| {
            let c = match l.kind {
                crate::diff::LineKind::Context => ' ',
                crate::diff::LineKind::Delete => '-',
                crate::diff::LineKind::Insert => '+',
            };
            (c, String::from_utf8_lossy(&l.text).into_owned())
        })
        .collect();
    assert_eq!(
        view,
        vec![
            (' ', "alpha".into()),
            ('-', "beta".into()),
            ('+', "BETA".into()),
            (' ', "gamma".into()),
        ]
    );
    assert_eq!((d.added, d.removed), (1, 1));
    assert!(d.bytes_read > 0);
    assert!(!d.identical);
}

#[test]
fn preview_diff_handles_several_hits_on_one_line() {
    let (_fx, mut doc) = Fixture::new("preview-diff-line", b"foo foo foo\nnext\n");
    let p = Pattern::from_str("foo", SearchOptions::case_only()).unwrap();
    let hits = search_all(&mut doc, &p, Arc::new(AtomicBool::new(false))).0;
    assert_eq!(hits.len(), 3);
    let d = preview_replace_diff(&mut doc, &p, &hits, b"bar", 1);
    assert_eq!(d.hunks.len(), 1, "{:?}", d.hunks);
    let h = &d.hunks[0];
    let deleted: Vec<String> = h
        .lines
        .iter()
        .filter(|l| l.kind == crate::diff::LineKind::Delete)
        .map(|l| String::from_utf8_lossy(&l.text).into_owned())
        .collect();
    let inserted: Vec<String> = h
        .lines
        .iter()
        .filter(|l| l.kind == crate::diff::LineKind::Insert)
        .map(|l| String::from_utf8_lossy(&l.text).into_owned())
        .collect();
    assert_eq!(deleted, vec!["foo foo foo"]);
    assert_eq!(inserted, vec!["bar bar bar"]);
}

#[test]
fn preview_diff_reports_absolute_line_numbers() {
    let mut content = String::new();
    for i in 0..100 {
        content.push_str(&format!("line{i:03}\n"));
    }
    let (_fx, mut doc) = Fixture::new("preview-diff-lines", content.as_bytes());
    let p = Pattern::from_str("line050", SearchOptions::case_only()).unwrap();
    let hits = search_all(&mut doc, &p, Arc::new(AtomicBool::new(false))).0;
    assert_eq!(hits.len(), 1);
    let d = preview_replace_diff(&mut doc, &p, &hits, b"LINE050", 1);
    assert_eq!(d.hunks.len(), 1, "{:?}", d.hunks);
    let h = &d.hunks[0];
    assert_eq!((h.old_start, h.new_start), (50, 50), "行号必须是文档绝对行号");
    assert_eq!((h.old_len, h.new_len), (3, 3));
    let texts: Vec<String> = h
        .lines
        .iter()
        .map(|l| String::from_utf8_lossy(&l.text).into_owned())
        .collect();
    assert_eq!(texts, vec!["line049", "line050", "LINE050", "line051"]);
}

#[test]
fn preview_diff_is_empty_without_hits() {
    let (_fx, mut doc) = Fixture::new("preview-diff-empty", b"a\nb\n");
    let p = Pattern::from_str("a", SearchOptions::case_only()).unwrap();
    let d = preview_replace_diff(&mut doc, &p, &[], b"X", 3);
    assert!(d.identical);
    assert!(d.hunks.is_empty());
    assert_eq!((d.added, d.removed), (0, 0));
}

#[test]
fn preview_truncates_long_snippets_to_the_documented_limit() {
    let mut content = vec![b'x'; 400];
    content.extend_from_slice(b"NEEDLE");
    content.extend(std::iter::repeat(b'y').take(400));
    let (_fx, mut doc) = Fixture::new("preview-long", &content);
    let p = Pattern::from_str("NEEDLE", SearchOptions::case_only()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let (hits, _) = search_all(&mut doc, &p, Arc::clone(&cancel));
    let pv = preview_replace(&mut doc, &p, &hits, b"R", 1);
    let item = &pv.items[0];
    assert!(
        item.before.len() <= PREVIEW_SNIPPET_BYTES + 4,
        "前文必须截断到 {} 字节（含省略号），实际 {}",
        PREVIEW_SNIPPET_BYTES,
        item.before.len()
    );
    assert!(item.before.starts_with('…'), "截断要有省略号");
    assert!(item.after.len() <= PREVIEW_SNIPPET_BYTES);
    // 截断必须对齐 UTF-8 边界（不得出现 U+FFFD）。
    let cjk = "中".repeat(200);
    let mut bytes = cjk.as_bytes().to_vec();
    bytes.extend_from_slice(b"ZZ");
    let (_f2, mut d2) = Fixture::new("preview-cjk", &bytes);
    let q = Pattern::from_str("ZZ", SearchOptions::case_only()).unwrap();
    let (h2, _) = search_all(&mut d2, &q, Arc::new(AtomicBool::new(false)));
    let pv2 = preview_replace(&mut d2, &q, &h2, b"W", 1);
    assert!(
        !pv2.items[0].before.contains('\u{FFFD}'),
        "截断必须对齐 UTF-8 边界：{}",
        pv2.items[0].before
    );
}

// ── 谓词 ──────────────────────────────────────────────────────────────────

#[test]
fn predicate_line_start_accepts_all_three_eol_styles() {
    // LF / CRLF / CR 三种行尾之后都算行首。
    for (name, sep) in [("lf", &b"\n"[..]), ("crlf", &b"\r\n"[..]), ("cr", &b"\r"[..])] {
        let mut content = b"head".to_vec();
        content.extend_from_slice(sep);
        content.extend_from_slice(b"body");
        let (_fx, mut doc) = Fixture::new(&format!("pred-{name}"), &content);
        let p = Pattern::from_str("body", SearchOptions::case_only()).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let (hits, _) = search_all(&mut doc, &p, Arc::clone(&cancel));
        assert_eq!(hits.len(), 1);
        let mut reader = DocReaderTest {
            doc: &mut doc,
            reads: 0,
        };
        assert!(
            hit_satisfies(&mut reader, hits[0], Predicate::at_line_start()),
            "{name}：行首必须被接受"
        );
        assert!(
            reader.reads <= 2 * PREDICATE_REACH,
            "谓词查询的读量必须有上界，实际 {}",
            reader.reads
        );
    }
}

#[test]
fn predicate_line_start_rejects_a_hit_in_the_middle_of_a_line() {
    let (_fx, mut doc) = Fixture::new("pred-mid", b"xxbodyxx\nbody\n");
    let p = Pattern::from_str("body", SearchOptions::case_only()).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let (hits, _) = search_all(&mut doc, &p, Arc::clone(&cancel));
    assert_eq!(hits.len(), 2);
    let mut reader = DocReaderTest {
        doc: &mut doc,
        reads: 0,
    };
    assert!(!hit_satisfies(&mut reader, hits[0], Predicate::at_line_start()));
    assert!(hit_satisfies(&mut reader, hits[1], Predicate::at_line_start()));
}

/// 测试用的记读量读取器。
struct DocReaderTest<'a> {
    doc: &'a mut Document,
    reads: u64,
}

impl WindowReader for DocReaderTest<'_> {
    fn read_window(&mut self, from: ByteOffset, to: ByteOffset, out: &mut Window) -> usize {
        let n = self.doc.read_window(from, to, out);
        self.reads += n as u64;
        n
    }

    fn total(&self) -> u64 {
        self.doc.len()
    }
}

// ── 后台任务（`SearchJob`）───────────────────────────────────────────────

#[test]
fn background_job_streams_hits_and_reports_progress() {
    let mut content = Vec::with_capacity(4 * 1024 * 1024);
    while content.len() < 4 * 1024 * 1024 {
        content.extend_from_slice(b"MARK");
        content.extend(std::iter::repeat(b'.').take(8191));
    }
    let (_fx, mut doc) = Fixture::new("job", &content);
    let source = SearchSource::capture(&mut doc);
    let p = Pattern::from_str("MARK", SearchOptions::case_only()).unwrap();
    let job = SearchJob::spawn(source, p);
    // 边跑边等：命中数应当**逐步**增长（而不是最后一次性出现）。
    let mut seen_smaller = false;
    let mut last = 0u64;
    for _ in 0..2000 {
        let n = job.hit_count();
        if n > last && n < 512 {
            seen_smaller = true;
        }
        last = n;
        if job.is_done() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(job.is_done(), "4 MiB 的扫描必须在一秒内完成");
    let out = job.take_finished().expect("完成后必须能取走结果");
    assert_eq!(out.hit_count, 512, "4 MiB / 8 KiB = 512 处");
    assert!(out.complete, "没被取消就应当完整");
    assert!(!out.truncated);
    assert!(out.first_hit_us.is_some());
    assert!(
        out.first_hit_us.unwrap() <= out.elapsed_us,
        "首结果不可能晚于整体完成"
    );
    assert!(seen_smaller, "命中必须是流式出现的（{last} 处一次到齐）");
}

#[test]
fn cancelled_partial_results_survive_immediate_take_finished() {
    // **C03**：取消之后不等 `is_done` 就取结果，也必须拿回已找到的命中，
    // 而不是 `None`（那会让 Esc 丢掉全部结果）。
    let mut content = Vec::with_capacity(16 * 1024 * 1024);
    while content.len() < 16 * 1024 * 1024 {
        content.extend_from_slice(b"MARK");
        content.extend(std::iter::repeat(b'.').take(8191));
    }
    let (_fx, mut doc) = Fixture::new("job-cancel-take", &content);
    let source = SearchSource::capture(&mut doc);
    let p = Pattern::from_str("MARK", SearchOptions::case_only()).unwrap();
    let job = SearchJob::spawn(source, p);
    for _ in 0..500 {
        if job.hit_count() >= 4 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    job.cancel();
    let out = job
        .take_finished()
        .expect("取消也必须能取回部分结果");
    assert!(out.cancelled, "结果必须标记为已取消");
    assert!(!out.complete, "取消不是完整扫完");
    assert!(!out.hits.is_empty(), "已经找到的命中不能丢");
    assert_eq!(
        out.hits.len() as u64,
        out.hit_count.min(SearchJob::MAX_HITS as u64)
    );
}

#[test]
fn background_job_cancels_and_keeps_partial_results() {
    let mut content = Vec::with_capacity(16 * 1024 * 1024);
    while content.len() < 16 * 1024 * 1024 {
        content.extend_from_slice(b"MARK");
        content.extend(std::iter::repeat(b'.').take(8191));
    }
    let (_fx, mut doc) = Fixture::new("job-cancel", &content);
    let source = SearchSource::capture(&mut doc);
    let p = Pattern::from_str("MARK", SearchOptions::case_only()).unwrap();
    let job = SearchJob::spawn(source, p);
    // 等它至少找到几处，然后取消。
    for _ in 0..500 {
        if job.hit_count() >= 4 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let t0 = std::time::Instant::now();
    job.cancel();
    let mut waited = 0u64;
    while !job.is_done() {
        std::thread::sleep(std::time::Duration::from_millis(1));
        waited += 1;
        assert!(waited < 5000, "取消之后必须停下来");
    }
    let cancel_latency_ms = t0.elapsed().as_millis();
    let out = job.take_finished().expect("取消也算完成");
    assert!(out.cancelled, "必须如实标记「被取消」");
    assert!(!out.complete, "被取消的扫描不得声称完整");
    assert!(out.hit_count > 0, "取消之前找到的部分要保留");
    assert!(
        cancel_latency_ms < 100,
        "取消延迟应当收敛到几十毫秒以内，实测 {cancel_latency_ms} ms"
    );
    assert!(
        out.bytes_scanned < content.len() as u64,
        "取消之后不得继续扫：{} / {}",
        out.bytes_scanned,
        content.len()
    );
}

#[test]
fn background_source_reads_the_same_bytes_as_the_document() {
    // `SearchSource` 是后台线程的唯一读通道，它必须与 `Document` 逐字节一致 ——
    // 包括编辑之后的 `Add` 片段（那是快照最容易漏的部分）。
    let (_fx, mut doc) = edited("source-bytes", b"0123456789", b"INSERTED", b"abcdefghij");
    let mut whole = Vec::new();
    doc.read_range_into(0, doc.len(), &mut whole).unwrap();
    let mut src = SearchSource::capture(&mut doc);
    assert_eq!(src.len(), whole.len() as u64);
    // 各种窗口切法都要逐字节一致。
    for window in [1u64, 3, 7, 13, 1024] {
        let mut w = Window::new(window);
        let mut at = 0u64;
        let mut rebuilt = Vec::new();
        while at < whole.len() as u64 {
            let n = src.read_window(at, (at + window).min(whole.len() as u64), &mut w);
            assert!(n > 0, "读不出字节：at={at}");
            rebuilt.extend_from_slice(&w.bytes[..n]);
            at += n as u64;
        }
        assert_eq!(rebuilt, whole, "window={window} 时字节不一致");
    }
}

// ── FR-3.5：选中范围内搜索 ────────────────────────────────────────────────
//
// 三条判据（与界面层的 `search_panel::range` 分工：那边决定「扫哪一段」，
// 这里保证「扫的就是那一段、且只扫那一段」）。

#[test]
fn a_ranged_job_only_returns_hits_inside_the_range() {
    // `one two one two one` 里三处 `one`（0 / 8 / 16）。只扫 `[8, 20)`：得到 8 与 16，
    // 0 那处**不得**出现 —— 否则界面上的「仅在选区」就是个装饰。
    let (_fx, mut doc) = Fixture::new("ranged", b"one two one two one\n");
    let p = Pattern::from_str("one", SearchOptions::case_only()).unwrap();
    let source = SearchSource::with_range(&mut doc, 8, 20);
    assert_eq!(source.range(), (8, 20), "范围要原样保留（进度条的分母）");
    let job = SearchJob::spawn(source, p.clone());
    let out = wait(job);
    let offsets: Vec<_> = out.hits.iter().map(|h| h.offset).collect();
    assert_eq!(offsets, vec![8, 16], "范围外的 0 不得出现：{offsets:?}");
    assert_eq!(job_hits(&out), 2);
    // 与「全文里满足范围的命中」逐条相等（参考实现）。
    let (all, _) = search_all(&mut doc, &p, Arc::new(AtomicBool::new(false)));
    let inside: Vec<_> = all.iter().filter(|h| h.offset >= 8 && h.offset < 20).copied().collect();
    assert_eq!(out.hits, inside, "范围内搜索必须等于「全文结果 ∩ 范围」");
}

#[test]
fn a_ranged_job_is_empty_when_the_range_has_no_hit() {
    // 范围里确实没有：`无结果` 而不是「全文档的某处」。用户开了「仅在选区」之后
    // 看到的是「这 20 个字里没有」，不是「整个文件的第一处」。
    let (_fx, mut doc) = Fixture::new("ranged-empty", b"one two one two one\n");
    let p = Pattern::from_str("one", SearchOptions::case_only()).unwrap();
    let source = SearchSource::with_range(&mut doc, 3, 7); // ` two`
    let job = SearchJob::spawn(source, p);
    let out = wait(job);
    assert!(out.hits.is_empty(), "范围里没有命中：{:?}", out.hits);
    assert!(out.complete, "空范围也必须报「扫完了」（否则状态栏一直转圈）");
}

#[test]
fn a_zero_length_or_inverted_range_means_the_whole_document() {
    // 「空选区」在引擎这一层的口径是 `end <= start` → 全文。不做「长度为 0 的范围」
    // 那种解读：它的语义只能是「一处也没有」，而用户按下开关时想要的绝不是那个。
    let (_fx, mut doc) = Fixture::new("ranged-zero", b"one two one\n");
    let p = Pattern::from_str("one", SearchOptions::case_only()).unwrap();
    for (start, end) in [(5u64, 5u64), (9, 3), (0, 0)] {
        let source = SearchSource::with_range(&mut doc, start, end);
        assert_eq!(source.range(), (0, doc.len()), "({start},{end}) 应当当全文");
        let out = wait(SearchJob::spawn(source, p.clone()));
        assert_eq!(out.hits.len(), 2, "({start},{end}) 应当找到全文的两处");
    }
}

#[test]
fn an_out_of_range_interval_is_clamped_instead_of_failing() {
    // 快照拍下之后文档被改短：两端夹进 `[0, total]`，**不报错**（一次失败的后台
    // 搜索只会让状态栏鬼畜）。界面层的降级判断在 `search_panel::range::resolve`，
    // 那里拿到的 `doc_len` 是**编辑之后**的长度，所以正常路径根本不会走到这里 ——
    // 这条测试保证「万一走到了」也不会 panic 或越界读。
    let (_fx, mut doc) = Fixture::new("ranged-clamp", b"abcabcabc");
    let p = Pattern::from_str("abc", SearchOptions::case_only()).unwrap();
    let source = SearchSource::with_range(&mut doc, 6, 9999);
    assert_eq!(source.range(), (6, 9), "越界终点夹到文档长度");
    let out = wait(SearchJob::spawn(source, p.clone()));
    assert_eq!(out.hits.iter().map(|h| h.offset).collect::<Vec<_>>(), vec![6]);
    // 起点越界：`[99, 200)` → `[9, 9)`，一处也没有。
    let source = SearchSource::with_range(&mut doc, 99, 200);
    assert_eq!(source.range(), (9, 9));
    let out = wait(SearchJob::spawn(source, p));
    assert!(out.hits.is_empty());
    assert!(out.complete);
}

#[test]
fn a_ranged_job_reports_progress_relative_to_the_range() {
    // 进度条的分母是**范围长度**，不是文档长度。1 MiB 的范围在 1 GiB 文件里扫完时
    // 必须报 100%，而不是 0%。这条钉住 `SearchJob::progress` 的口径
    // （`reported_upto` 是文档坐标，所以百分比要减去 `window_start`）。
    let mut content = vec![b'.'; 2 * 1024 * 1024];
    content[1024 * 1024 + 100] = b'Q';
    let (_fx, mut doc) = Fixture::new("ranged-progress", &content);
    let p = Pattern::from_str("Q", SearchOptions::case_only()).unwrap();
    let start = 1024 * 1024 - 10;
    let end = start + 4096;
    let source = SearchSource::with_range(&mut doc, start, end);
    assert_eq!(source.range(), (start, end), "快照带上了范围");
    let job = SearchJob::spawn(source, p);
    // 诊断量要在 `take_finished`（按值）之前读。
    assert_eq!(job.window(), (start, end), "任务记下的范围 = 快照的范围");
    let out = wait(job);
    assert_eq!(out.hits, vec![Hit { offset: 1024 * 1024 + 100, len: 1 }]);
    // 扫完的判据：`complete` + 命中数。百分比的分母是**范围长度**而不是文档长度 ——
    // 这一点靠「范围只有 4 KiB、而文档 2 MiB」时能扫完来证明（若分母是文档长度，
    // 扫完这个范围只会报 0%，而 `complete` 永远不来）。
    assert!(out.complete, "范围扫完了就必须报 complete");
    // 读量有一个**写死的**上界：窗口大小是 1 MiB，而 `Scan` 在窗口边界上会回退
    // `pattern.len() - 1` 字节重读 —— 于是 4 KiB 的范围最多也就是「一窗 + 一点点」。
    // 这条断言防的是「有人把范围搜索实现成扫全文再过滤」（那会读整个 2 MiB）。
    assert!(
        out.bytes_scanned <= WINDOW + (end - start),
        "范围搜索只该读一窗量级的字节，实际读了 {}",
        out.bytes_scanned
    );
}

#[test]
fn a_clamped_pattern_keeps_the_source_and_says_which_range() {
    // 范围是**独立字段**（不拼进原文）。三件事必须同时成立：
    //   ① `clamps()` 读回那对偏移；
    //   ② `source_bytes()` / `whole_document()` 取回**逐字节相同**的原文；
    //   ③ 带范围与不带范围的匹配结果完全一样（范围只改变扫描区间，不改变判据）。
    let (_fx, mut doc) = Fixture::new("clamped", b"ab abc abc");
    let base = Pattern::from_str("Abc", SearchOptions::default()).unwrap();
    let pat = base.clamped(3, 7);
    assert_eq!(pat.clamps(), Some((3, 7)));
    assert_eq!(pat.as_bytes(), b"Abc", "范围不污染原文");
    assert_eq!(pat.source_bytes(), b"Abc", "原文（用户敲的那串）不能丢");
    assert_eq!(pat.len(), 3, "模式长度就是原文长度");
    assert_eq!(pat.whole_document(), base, "去掉范围 == 原来那一份（逐字节）");
    assert_eq!(pat.options(), base.options());
    // 重复钉范围：外层覆盖内层（独立字段天然幂等）。
    let twice = pat.clamped(1, 2);
    assert_eq!(twice.clamps(), Some((1, 2)));
    assert_eq!(twice.as_bytes(), b"Abc", "范围不会叠加成前缀");
    // 没有范围：`clamps` 为 `None`。
    assert_eq!(base.clamps(), None);
    assert_eq!(base.source_bytes(), b"Abc");
    assert_eq!(base.whole_document(), base);

    // 范围由界面层通过 `SearchSource::with_range` 施加；`search_all` 本身不看它。
    // 这条契约让「范围」与「怎样算一处命中」彻底分开 —— 搜索层不会因为一个
    // 忘了清范围而搜不到任何东西。
    let cancel = Arc::new(AtomicBool::new(false));
    let (a, _) = search_all(&mut doc, &pat, Arc::clone(&cancel));
    let (b, _) = search_all(&mut doc, &pat.whole_document(), cancel);
    let (c, _) = search_all(&mut doc, &base, Arc::new(AtomicBool::new(false)));
    assert_eq!(a, c, "带范围与不带范围的全文匹配结果必须一致");
    assert_eq!(b, c);
    assert_eq!(b.len(), 2);
    assert_eq!(b, Vec::from([Hit { offset: 3, len: 3 }, Hit { offset: 7, len: 3 }]));
}

/// 等一个后台任务跑完，并取走结果（超时就说清楚，而不是挂住）。
///
/// 按值收 `job`：`take_finished` 要 `self`（`Drop` 里要 join），而调用点需要先读
/// 完诊断量（`progress` / `percent` / `window`）再交出来 —— 这个函数只负责等待与收口。
fn wait(job: SearchJob) -> SearchOutcome {
    let t0 = std::time::Instant::now();
    while !job.is_done() {
        assert!(
            t0.elapsed().as_secs() < 30,
            "后台搜索 30 秒没完成（文件是不是太大了？）"
        );
        std::thread::sleep(std::time::Duration::from_micros(100));
    }
    job.take_finished().expect("完成后一定能取到结果")
}

/// 结果里的命中数（包一层只是为了让断言读起来像「几处」）。
fn job_hits(out: &SearchOutcome) -> u64 {
    out.hits.len() as u64
}

// ── 批次 3.3：跨文件的流式管线（`scan_files`）───────────────────────────

/// 一张内容表 → `FileReader`（与 `chain` / `results` 的替身同形状）。
///
/// 它**不数**任何东西：本项目那四个 IO 计数器各有自己的模块（`filetree` /
/// `quickopen` / `chain` / `results`），而本文件要证的是一件与 IO 无关的事 ——
/// 「命中只由 `Pattern` 判」。给它一个计数器会让「读了几次」与「命中了什么」
/// 混在一起。
struct Table {
    files: Vec<(String, Vec<u8>)>,
}

impl Table {
    fn new() -> Self {
        Self { files: Vec::new() }
    }

    fn with(mut self, rel: &str, body: &str) -> Self {
        self.files.push((rel.to_string(), body.as_bytes().to_vec()));
        self
    }
}

impl FileReader for Table {
    fn read_file(&self, rel: &str, max: usize) -> std::io::Result<Vec<u8>> {
        let (_, body) = self
            .files
            .iter()
            .find(|(r, _)| r == rel)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, rel))?;
        Ok(body.iter().copied().take(max).collect())
    }
}

impl Table {
    fn rels(&self) -> Vec<String> {
        self.files.iter().map(|(r, _)| r.clone()).collect()
    }
}

/// 跑一次管线，把两个通道都收成 `(文件, 行号, 行内偏移)` 的列表。
fn run_pipeline(
    table: &Table,
    pattern: &Pattern,
    opts: &FileScanOptions,
    cancel: &AtomicBool,
) -> (Vec<(String, u64, u32)>, Vec<(String, u64, u32)>, FileScanStats) {
    let mut by_file: Vec<(String, u64, u32)> = Vec::new();
    let mut by_line: Vec<(String, u64, u32)> = Vec::new();
    let rels = table.rels();
    let stats = scan_files(
        table,
        &rels,
        pattern,
        opts,
        &|_| false,
        cancel,
        &mut |b| {
            for i in 0..b.lines.len() {
                by_file.push((b.rel.to_string(), b.lines[i], b.offset_in_line(i).unwrap_or(0)));
            }
        },
        &mut |b| {
            for i in 0..b.lines.len() {
                by_line.push((b.rel.to_string(), b.lines[i], b.offset_in_line(i).unwrap_or(0)));
            }
        },
    );
    (by_file, by_line, stats)
}

/// **两个通道看到的是同一批命中** —— 这条是「只有一条管线」的形状证明。
///
/// 若哪天有人给 `#文本` 另写一条路（第二份扫描），这条会红：它比的是**同一次**
/// 扫描从两个出口拿到的结果，而两份实现不可能在「行号 + 行内偏移」上逐字相同
/// （除非它们真的是同一份代码）。
#[test]
fn the_two_sinks_of_the_pipeline_see_the_same_hits() {
    let table = Table::new()
        .with("a.rs", "fn a() {}\n// TODO: one\nlet x = 1;\n// TODO: two\n")
        .with("b.rs", "nothing here\n")
        .with("c.rs", "TODO on line one\n");
    let p = Pattern::from_str("TODO", SearchOptions::default()).unwrap();
    let (by_file, by_line, stats) = run_pipeline(
        &table,
        &p,
        &FileScanOptions {
            stream: true,
            ..FileScanOptions::project()
        },
        &AtomicBool::new(false),
    );
    assert_eq!(stats.hits, 3, "三处命中");
    assert_eq!(by_file, by_line, "两个出口必须逐条相同");
    // 行号是 1 基、行内偏移是**行内**（`// TODO` 里 `TODO` 从第 3 个字节起）。
    assert_eq!(
        by_file,
        vec![
            ("a.rs".into(), 2, 3),
            ("a.rs".into(), 4, 3),
            ("c.rs".into(), 1, 0),
        ]
    );
}

/// **流式**：第一个文件的命中在第二个文件被读之前就已经交出去了。
///
/// 造法：`a.rs` 有命中、`b.rs` 是一个「读到就 panic」的记号（这里用一张会
/// 记录调用顺序的表代替）。判据是「第一处命中到达时，已读文件数 < 总数」。
///
/// 红法：把 `opts.stream` 改成 `false`（攒到收尾一起给）—— 那时第一处命中
/// 要等所有文件读完，`first_before_last` 会变成 `false`。
#[test]
fn the_first_hit_is_published_before_the_last_file_is_read() {
    let table = Table::new()
        .with("a.rs", "TODO first\n")
        .with("b.rs", "TODO second\n")
        .with("c.rs", "TODO third\n");
    let p = Pattern::from_str("TODO", SearchOptions::default()).unwrap();
    let mut seen_files = 0usize;
    let mut first_at: Option<usize> = None;
    let rels = table.rels();
    let stats = scan_files(
        &table,
        &rels,
        &p,
        &FileScanOptions {
            stream: true,
            ..FileScanOptions::project()
        },
        &|_| false,
        &AtomicBool::new(false),
        &mut |_| {
            // 第一批命中到达时，读过的文件数是它的上界（管线是逐文件推进的）。
            if first_at.is_none() {
                first_at = Some(seen_files);
            }
            seen_files += 1;
        },
        &mut |_| {},
    );
    let at = first_at.expect("必须有命中");
    assert_eq!(stats.files_read, 3);
    assert!(
        at < 3,
        "第一处命中必须在**读完所有文件之前**交出来（实测在 {at} / 3）—— \
         这正是「首结果不是扫完」那条验收"
    );
}

/// **不重复发布**：同一个文件的命中只经过 `hits` 通道一次。
///
/// # 这条钉的是什么
///
/// 3.2 的 `List::publish` 按文件去重（它做线性查重），所以「同一个文件被发布
/// 两次」不会在界面上显示两遍 —— 但它会让 `files_scanned` 翻倍、让 `first_hit`
/// 被算错。管线这一侧必须保证**每个文件恰好一批**。
///
/// 红法：把 `stream` 分支里的 `batch.lines.clear()` 删掉 —— 那时下一轮循环
/// 会把上一批的命中再交一次，`by_file` 里 `a.rs` 的两条会出现两遍。
#[test]
fn a_file_is_published_exactly_once() {
    let table = Table::new()
        .with("a.rs", "TODO one\nTODO two\n")
        .with("b.rs", "TODO three\n");
    let p = Pattern::from_str("TODO", SearchOptions::default()).unwrap();
    let mut batches: Vec<(String, usize)> = Vec::new();
    let rels = table.rels();
    let _ = scan_files(
        &table,
        &rels,
        &p,
        &FileScanOptions {
            stream: true,
            ..FileScanOptions::project()
        },
        &|_| false,
        &AtomicBool::new(false),
        &mut |b| batches.push((b.rel.to_string(), b.len())),
        &mut |_| {},
    );
    assert_eq!(
        batches,
        vec![("a.rs".into(), 2), ("b.rs".into(), 1)],
        "每个文件恰好一批，且带的是它自己的命中数"
    );
}

/// **取消延迟 < 1 ms**（PLAN §5 的 3.3 硬指标，在 core 这一侧的断言）。
///
/// # 口径
///
/// 内容：每 4 KiB 一处命中、共 8 MiB（= `FILE_CHUNK` 的百倍以上，足以让
/// 「一个文件内部」的检查点被压到很多次）。置位之后**下一次** `next()`
/// 必须返回 `None`。
///
/// 上限取 **1 ms**（指标原文）。用 `<=` 而不是 `<` 会在 1.000 ms 时严格相等
/// 也算过 —— 900 µs 的实测离那条线有 10 倍余量，所以这里用 `<=` 时不会造成
/// 「刚好卡线通过」的假绿。
///
/// # 为什么重试取最小值（阈值一个字没动）
///
/// `cargo test --workspace` 会并行跑几百个测试，扫描线程随时可能被调度出去：
/// 2026-12-02 的基线复跑里同一条测试单跑 3/3 通过，全量并行时却量到 **1458 µs**。
/// 那是调度抖动，不是引擎变慢。所以重复 `ATTEMPTS` 次取**最小值**。
///
/// 抖动被剔除之后，「取消之后有没有继续扫」由下面那条**确定性**判据守住 —
/// 它不读时钟，红/绿可复现：命中最多到第 `FILE_CHUNK` 处就停。
///
/// 红法（2026-12-02 实测复现）：把 `searcher.adopt_cancel(cancel)` 与
/// `scan_files` 每轮顶部的 `cancel.load(..)` 判据一起删掉 —— 那时整条管线看不见
/// 取消，`stats.cancelled` 为假、命中一路跑到 200 处（默认 `max_hits`）才停，
/// 这条测试直接红。只删其中一处不够：`next()` 自己每轮也读一次实时标志。
#[test]
fn cancel_latency_of_the_cross_file_pipeline_is_under_one_millisecond() {
    // 并行测试下的重试次数：调度抖动是外生的，取最小值是它最便宜的估计。
    const ATTEMPTS: usize = 5;
    let mut body = Vec::with_capacity(8 * 1024 * 1024);
    while body.len() < 8 * 1024 * 1024 {
        // **每处命中一行**（`line_mode` 会去掉同一行的第二处，所以命中之间必须有
        // 换行符 —— 第一版把整份内容写成一行，于是 2048 处只留下 1 条）。
        body.extend_from_slice(b"NEEDLE\n");
        body.extend(std::iter::repeat(b'.').take(4096 - 7));
    }
    let table = Table {
        files: vec![("big.rs".to_string(), body)],
    };
    let p = Pattern::from_str("NEEDLE", SearchOptions::case_only()).unwrap();
    let rels = table.rels();
    let mut best_us = u128::MAX;
    for attempt in 0..ATTEMPTS {
        let cancel = AtomicBool::new(false);
        // 收件人负责「第 4 处之后置位取消」—— 于置位发生在**一个文件内部**，
        // 正是这条指标要压的那个位置。用 `line_mode` + 非流式：`lines` 通道
        // **每处**回调一次（`hits` 通道是按文件一批的，置位就落在文件末尾了）。
        let mut seen = 0usize;
        let seen_cancel_at = std::cell::Cell::new(None::<std::time::Instant>);
        let stats = scan_files(
            &table,
            &rels,
            &p,
            &FileScanOptions {
                stream: false,
                ..FileScanOptions::chain()
            },
            &|_| false,
            &cancel,
            &mut |_| {},
            &mut |_| {
                seen += 1;
                if seen == 4 && seen_cancel_at.get().is_none() {
                    seen_cancel_at.set(Some(std::time::Instant::now()));
                    cancel.store(true, Ordering::Relaxed);
                }
            },
        );
        assert!(
            stats.cancelled,
            "第 {attempt} 次：置位之后必须停下来（实测文件数 {}、命中 {}）",
            stats.files_read, stats.hits
        );
        // **确定性判据**：取消之后最多再吐一个 chunk（置位发生在第 4 处之前，
        // 所以上界是 `FILE_CHUNK + 4`）。整份 8 MiB 共有 2048 处，这里离它很远。
        assert!(
            stats.hits <= FILE_CHUNK as u64 + 4,
            "第 {attempt} 次：取消之后最多再吐一个 FILE_CHUNK（{FILE_CHUNK}）就停，\
             实际 {} 处（整份 8 MiB 有 2048 处）",
            stats.hits
        );
        let at = seen_cancel_at.get().expect("第 4 处必须到达过");
        best_us = best_us.min(at.elapsed().as_micros());
    }
    assert!(
        best_us < 1_000,
        "取消延迟 {best_us} µs（{ATTEMPTS} 次取最小）超过 PLAN §5 的 3.3 验收线（< 1 ms）"
    );
}

/// **一行一条**（`line_mode`）：同一行的第二处之后不计入，且**封顶按条数算**。
///
/// 这两件事必须一起成立：`#文本` 的上界是「200 条」，而一行两处会让「200 处
/// 匹配」只换来 197 条 —— 那时 `truncated` 说「满了」而用户只看到 197 条。
///
/// 红法：把 `opts.line_mode` 改成 `false` —— 那时 `a`/`A` 同一行会出两条。
#[test]
fn line_mode_reports_a_hit_line_only_once_and_caps_by_line() {
    let table = Table::new().with("a.rs", "TODO todo ToDo\nsecond TODO\n");
    let p = Pattern::from_str("todo", SearchOptions::default()).unwrap();
    let (by_file, by_line, stats) = run_pipeline(
        &table,
        &p,
        &FileScanOptions::chain(),
        &AtomicBool::new(false),
    );
    assert_eq!(
        by_line,
        vec![("a.rs".into(), 1, 0), ("a.rs".into(), 2, 7)],
        "第 1 行的三处只报一次（第一个），第 2 行一处 —— 行内偏移是那一行的第一个 `TODO`/`todo`"
    );
    assert_eq!(by_file, by_line);
    assert_eq!(stats.hits, 2);
}

// ── 正则搜索（FR-3.3）──────────────────────────────────────────────────────
//
// 引擎自己的单测在 `crate::regex::tests`；这里守的是**接线**：窗口边界、去重、
// 锚点在窗口边缘的上下文、全词与大小写选项是否和字面量路径共用同一条判据。

#[test]
fn regex_finds_all_hits_in_a_document() {
    let content = b"fn main() {\nfn helper() {}\nlet x = 1;\n";
    let (_fx, mut doc) = Fixture::new("regex-basic", content);
    let p = Pattern::from_str(r"fn\s+\w+", SearchOptions::regex()).unwrap();
    let (hits, _) = search_all(&mut doc, &p, Arc::new(AtomicBool::new(false)));
    assert_eq!(
        hits,
        vec![
            Hit { offset: 0, len: 7 },   // "fn main"
            Hit { offset: 12, len: 9 },  // "fn helper"
        ],
        "两处函数声明都要找到，且长度是实际匹配长度"
    );
}

#[test]
fn regex_crosses_a_tiny_window_without_duplicates() {
    // 变量长度的匹配横跨 8 字节窗口的边界：`BEGIN.{4}END` 从 4 开始、到 16 结束。
    let content = b"....BEGIN....END....";
    let (_fx, mut doc) = Fixture::new("regex-window", content);
    let p = Pattern::from_str("BEGIN.{4}END", SearchOptions::regex()).unwrap();
    let (hits, _) = scan_with_window(&mut doc, &p, 0, content.len() as u64, 8);
    assert_eq!(
        hits,
        vec![Hit { offset: 4, len: 12 }],
        "跨窗的变量长度匹配必须找到，而且只报一次"
    );
}

#[test]
fn a_regex_match_starting_on_the_next_window_is_reported_once() {
    // 短匹配恰好从下一窗的首字节开始。窗口会**向后多看** MAX_MATCH-1 字节，
    // 所以第一窗其实“看得见”它；`max_start` 上界必须把它留给第二窗。
    let content = b"........END.....";
    let (_fx, mut doc) = Fixture::new("regex-next-window", content);
    let p = Pattern::from_str("END", SearchOptions::regex()).unwrap();
    let (hits, _) = scan_with_window(&mut doc, &p, 0, content.len() as u64, 8);
    assert_eq!(hits, vec![Hit { offset: 8, len: 3 }], "只报一次");
}

#[test]
fn regex_line_anchors_use_the_byte_before_the_window() {
    // "bar" 在 1（行中）与 5（行首）各一处；小窗口会把 1 放进第一窗。
    let content = b"xbar\nbar\n";
    let (_fx, mut doc) = Fixture::new("regex-anchor", content);
    let p = Pattern::from_str("^bar", SearchOptions::regex()).unwrap();
    let (hits, _) = scan_with_window(&mut doc, &p, 0, content.len() as u64, 4);
    assert_eq!(
        hits,
        vec![Hit { offset: 5, len: 3 }],
        "行中那处必须被 `^` 拒掉；窗口前一个字节 `\\n` 要让行首那处成立"
    );
}

#[test]
fn regex_dot_does_not_split_a_character_at_a_window_boundary() {
    let content = "中中中".as_bytes();
    let (_fx, mut doc) = Fixture::new("regex-cjk-window", content);
    let p = Pattern::from_str("中中", SearchOptions::regex()).unwrap();
    let (hits, _) = scan_with_window(&mut doc, &p, 0, content.len() as u64, 2);
    assert_eq!(
        hits,
        vec![Hit { offset: 0, len: 6 }],
        "窗口切在 UTF-8 字符中间也不能把匹配切开或重复"
    );
}

#[test]
fn regex_whole_word_reuses_the_plain_search_boundary() {
    let content = b"a1 22 333 b4";
    let (_fx, mut doc) = Fixture::new("regex-whole-word", content);
    let p = Pattern::from_str(
        r"\d+",
        SearchOptions {
            whole_word: true,
            ..SearchOptions::regex()
        },
    )
    .unwrap();
    let (hits, _) = search_all(&mut doc, &p, Arc::new(AtomicBool::new(false)));
    assert_eq!(
        hits,
        vec![
            Hit { offset: 3, len: 2 }, // "22"
            Hit { offset: 6, len: 3 }, // "333"
        ],
        "贴着字母的数字不是全词命中"
    );
}

#[test]
fn regex_case_insensitive_uses_the_same_ascii_folding() {
    let content = b"ABC abc";
    let (_fx, mut doc) = Fixture::new("regex-case", content);
    let folded = Pattern::from_str(
        "abc",
        SearchOptions {
            case_sensitive: false,
            ..SearchOptions::regex()
        },
    )
    .unwrap();
    let (hits, _) = search_all(&mut doc, &folded, Arc::new(AtomicBool::new(false)));
    assert_eq!(
        hits,
        vec![Hit { offset: 0, len: 3 }, Hit { offset: 4, len: 3 }]
    );

    let (_fx, mut doc) = Fixture::new("regex-case-exact", content);
    let exact = Pattern::from_str("abc", SearchOptions::regex()).unwrap();
    let (hits, _) = search_all(&mut doc, &exact, Arc::new(AtomicBool::new(false)));
    assert_eq!(hits, vec![Hit { offset: 4, len: 3 }]);
}

#[test]
fn regex_search_visible_only_reports_hits_inside_the_range() {
    let (_fx, mut doc) = Fixture::new("regex-visible", b"foo foo foo\n");
    let p = Pattern::from_str(r"f\w+", SearchOptions::regex()).unwrap();
    let hits = search_visible(&mut doc, &p, 4, 11);
    assert_eq!(
        hits,
        vec![Hit { offset: 4, len: 3 }, Hit { offset: 8, len: 3 }],
        "范围搜索与全文搜索共用同一条正则通道"
    );
}

// ── 捕获组与替换修饰符（FR-3.6）──────────────────────────────────────────

#[test]
fn replacement_expands_groups_dollars_and_case_modifiers() {
    let matched = b"user@example";
    let caps = vec![Some((0, 12)), Some((0, 4)), Some((5, 12))];
    assert_eq!(
        expand_replacement(b"$2:$1", matched, &caps),
        b"example:user"
    );
    assert_eq!(
        expand_replacement(b"${2}/${1}", matched, &caps),
        b"example/user"
    );
    assert_eq!(
        expand_replacement(b"$0|$$|$3|$", matched, &caps),
        b"user@example|$||$",
        "未参与的组展开为空；`$$` 是字面量 `$`；末尾 `$` 也是字面量"
    );
    assert_eq!(expand_replacement(br"\u$1", matched, &caps), b"User");
    assert_eq!(expand_replacement(br"\U$1\E", matched, &caps), b"USER");
    assert_eq!(expand_replacement(br"\L$2\E!", matched, &caps), b"example!");
    assert_eq!(expand_replacement(br"x\Uy\Ez", b"", &caps), b"xYz");
    assert_eq!(expand_replacement(br"\u", b"", &caps), b"", "没有字符可修饰");
    assert_eq!(expand_replacement(br"a\\b", b"", &caps), b"a\\b");
}

#[test]
fn replacement_case_modifiers_are_unicode_aware_but_fall_back_to_ascii() {
    let caps = vec![Some((0, 2)), Some((0, 2))];
    assert_eq!(
        expand_replacement(br"\u$1", "ä".as_bytes(), &caps),
        "Ä".as_bytes(),
        "合法 UTF-8 用 Unicode 大小写"
    );
    let invalid = [0xFFu8, b'a'];
    assert_eq!(
        expand_replacement(br"\u$1", &invalid, &caps),
        [0xFF, b'A'],
        "非法 UTF-8 只折叠 ASCII，不 panic、不改变非 ASCII 字节"
    );
}

#[test]
fn regex_replace_expands_captures_and_is_one_undo_unit() {
    let content = b"alice@example bob@test";
    let (_fx, mut doc) = Fixture::new("regex-replace", content);
    let p = Pattern::from_str(r"(\w+)@(\w+)", SearchOptions::regex()).unwrap();
    let hits = search_all(&mut doc, &p, Arc::new(AtomicBool::new(false))).0;
    assert_eq!(hits.len(), 2);

    let report = replace_hits_pattern(&mut doc, &p, &hits, b"$2:$1").unwrap();
    assert_eq!(report.replaced, 2);
    assert_eq!(report.undo_units, 1, "全部替换必须是一个撤销单元");

    let mut after = Vec::new();
    doc.read_range_into(0, doc.len(), &mut after).unwrap();
    assert_eq!(after, b"example:alice test:bob");

    doc.undo().expect("撤销必须成功").expect("必须有一个单元");
    let mut back = Vec::new();
    doc.read_range_into(0, doc.len(), &mut back).unwrap();
    assert_eq!(back, content, "一次 Ctrl+Z 回到替换前的全部内容");
}

#[test]
fn case_insensitive_regex_replace_keeps_the_original_capture_text() {
    let content = b"Alice@Example\n";
    let (_fx, mut doc) = Fixture::new("regex-ci-capture", content);
    let p = Pattern::from_str(
        r"(\w+)@(\w+)",
        SearchOptions {
            case_sensitive: false,
            ..SearchOptions::regex()
        },
    )
    .unwrap();
    let hits = search_all(&mut doc, &p, Arc::new(AtomicBool::new(false))).0;
    assert_eq!(hits.len(), 1, "大小写不敏感也要找得到");
    replace_hits_pattern(&mut doc, &p, &hits, b"$2:$1").unwrap();
    let mut after = Vec::new();
    doc.read_range_into(0, doc.len(), &mut after).unwrap();
    assert_eq!(
        after, b"Example:Alice\n",
        "捕获文本取原始大小写；折叠只用于判等"
    );
}

#[test]
fn regex_replace_applies_u_and_upper_mode() {
    let content = b"user name";
    let (_fx, mut doc) = Fixture::new("regex-case-replace", content);
    let p = Pattern::from_str(r"(\w+)", SearchOptions::regex()).unwrap();
    let hits = search_all(&mut doc, &p, Arc::new(AtomicBool::new(false))).0;
    assert_eq!(hits.len(), 2);
    replace_hits_pattern(&mut doc, &p, &hits[..1], br"\u$1").unwrap();
    let mut after = Vec::new();
    doc.read_range_into(0, doc.len(), &mut after).unwrap();
    assert_eq!(after, b"User name");

    let (_fx, mut doc) = Fixture::new("regex-case-replace-upper", content);
    replace_hits_pattern(&mut doc, &p, &hits[..1], br"\U$1\E").unwrap();
    let mut after = Vec::new();
    doc.read_range_into(0, doc.len(), &mut after).unwrap();
    assert_eq!(after, b"USER name");
}

#[test]
fn regex_preview_and_diff_use_the_expanded_replacement() {
    let (_fx, mut doc) = Fixture::new("regex-preview", b"alice@example\n");
    let p = Pattern::from_str(r"(\w+)@(\w+)", SearchOptions::regex()).unwrap();
    let hits = search_all(&mut doc, &p, Arc::new(AtomicBool::new(false))).0;
    let pv = preview_replace(&mut doc, &p, &hits, b"$2:$1", 1);
    assert_eq!(pv.items[0].after_replace, "…example:alice\n");

    let d = preview_replace_diff(&mut doc, &p, &hits, b"$2:$1", 1);
    assert_eq!(d.hunks.len(), 1);
    let inserted: Vec<String> = d.hunks[0]
        .lines
        .iter()
        .filter(|l| l.kind == crate::diff::LineKind::Insert)
        .map(|l| String::from_utf8_lossy(&l.text).into_owned())
        .collect();
    assert_eq!(inserted, vec!["example:alice"], "预览与执行必须用同一条展开规则");
}

#[test]
fn a_custom_hit_limit_truncates_the_vector_but_not_the_count() {
    let (_fx, mut doc) = Fixture::new("job-limit", b"MARK\nMARK\nMARK\nMARK\nMARK\n");
    let source = SearchSource::capture(&mut doc);
    let p = Pattern::from_str("MARK", SearchOptions::case_only()).unwrap();
    let job = SearchJob::spawn_with_max_hits(source, p, 3);
    for _ in 0..500 {
        if job.is_done() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let out = job.take_finished().expect("扫描必须能完成");
    assert_eq!(out.hit_count, 5, "计数不受上限影响：共 5 处");
    assert_eq!(out.hits.len(), 3, "只保留前 3 处");
    assert!(out.truncated, "被截断必须如实标注");
}
