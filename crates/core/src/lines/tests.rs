//! `core::lines` 的判据。
//!
//! # 纪律
//!
//! 1. **参照实现是朴素的 `for_each_line`**：每次查询都必须与「切一遍全文再取第 N 行」
//!    给出**同一个偏移**。这是唯一能证明锚点推迟、CRLF 跨块、末尾无行尾三处都正确的
//!    办法 —— 它们各自只影响一条边界。
//! 2. **读量上界是判据本身**：`offset_of_line` 的返回值里带 `bytes_read`，测试直接
//!    断言它 ≤ [`READ_CAP`]。
//! 3. 大文件不在这里造：1 GiB 的判据在 `benches/lines`。

use super::*;
use projectdocs_testutil::TempPath;

fn fixture(name: &str, bytes: &[u8]) -> TempPath {
    TempPath::with_ext("core/lines", name, ".txt", bytes)
}

/// 朴素参照：按字节切一遍，取第 `line` 行（0 基）的行首。
///
/// 刻意**不用** `text::for_each_line`：那是另一个 crate，而 `core` 不依赖 `text`
/// （依赖方向是 `text → core`）。这里要的只是一个独立的一遍扫描。
fn reference_offset(bytes: &[u8], line: u64) -> Option<u64> {
    let mut n = 0u64;
    let mut start = 0u64;
    let mut i = 0usize;
    while i < bytes.len() {
        if n == line {
            return Some(start);
        }
        if bytes[i] == b'\n' || bytes[i] == b'\r' {
            let w = if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                2
            } else {
                1
            };
            i += w;
            start = i as u64;
            n += 1;
        } else {
            i += 1;
        }
    }
    if n == line && start < bytes.len() as u64 {
        Some(start)
    } else {
        None
    }
}

fn check_against_reference(name: &str, bytes: &[u8]) {
    let file = fixture(name, bytes);
    let anchors = build(file.path()).expect("建锚点");
    let mut line = 0u64;
    while let Some(want) = reference_offset(bytes, line) {
        let got = offset_of_line(file.path(), &anchors, line)
            .unwrap_or_else(|e| panic!("{name} 第 {line} 行：{e}"));
        match got {
            Some((off, reads)) => {
                assert_eq!(off, want, "{name} 第 {line} 行的行首");
                assert!(
                    reads <= READ_CAP,
                    "{name} 第 {line} 行读了 {reads} 字节（上界 {READ_CAP}）"
                );
            }
            None => panic!("{name} 第 {line} 行：查询返回 None，参照是 {want}"),
        }
        line += 1;
    }
    // 越界：参照也没有这一行。
    assert!(
        offset_of_line(file.path(), &anchors, line).unwrap().is_none(),
        "{name} 第 {line} 行越界时应当返回 None"
    );
}

#[test]
fn every_line_offset_matches_the_text_layer() {
    check_against_reference("lf", b"alpha\nbeta\ngamma\ndelta\n");
    check_against_reference("no-trailing", b"alpha\nbeta\ngamma");
    check_against_reference("crlf", b"a\r\nb\r\nc\r\n");
    check_against_reference("cr", b"a\rb\rc\r");
    check_against_reference("mixed", b"a\r\nb\nc\rd\n");
    check_against_reference("empty", b"");
    check_against_reference("single", b"only");
    check_against_reference("blank-lines", b"\n\n\na\n\n");
    check_against_reference("cjk", "中文\n第二行\n第三行\n".as_bytes());
}

#[test]
fn a_big_file_still_matches_and_reads_at_most_two_steps() {
    // 3 MiB / 每行 64 字节 ≈ 49k 行：锚点步长 64 KiB 会命中几十条。
    let mut bytes = Vec::new();
    let mut n = 0u64;
    while bytes.len() < 3 * 1024 * 1024 {
        bytes.extend_from_slice(format!("{n:06} ").as_bytes());
        bytes.extend_from_slice(&[b'x'; 57]);
        bytes.push(b'\n');
        n += 1;
    }
    let file = fixture("big", &bytes);
    let anchors = build(file.path()).expect("建锚点");
    assert!(anchors.len() > 40, "3 MiB / 64 KiB 应当有 ~48 条锚点");
    assert_eq!(anchors.total_lines(), n, "总行数必须精确");

    for line in [0, 1, 100, 1000, n / 2, n - 2, n - 1] {
        let want = reference_offset(&bytes, line).expect("参照有这个行");
        let (got, reads) = offset_of_line(file.path(), &anchors, line).unwrap().expect("查到");
        assert_eq!(got, want, "第 {line} 行");
        assert!(reads <= READ_CAP, "第 {line} 行读了 {reads} 字节");
    }
}

#[test]
fn read_line_range_returns_exactly_those_lines() {
    let bytes = b"one\ntwo\nthree\nfour\n";
    let file = fixture("range", bytes);
    let anchors = build(file.path()).expect("建锚点");
    let (got, start, end, _) = read_line_range(file.path(), &anchors, 2, 3)
        .unwrap()
        .expect("读到区间");
    assert_eq!(got, b"two\nthree\n");
    assert_eq!((start, end), (4, 14));
}

#[test]
fn read_line_range_can_end_on_the_last_line_without_a_trailing_newline() {
    // 这一格曾经是 bug：右端用 `offset_of_line(last)` 取「最后一行的行首」，
    // 于是 `--lines 1:4` 在 4 行的文件上少还了最后一行（甚至报越界）。
    let bytes = b"a\nb\nc\nd";
    let file = fixture("range-last", bytes);
    let anchors = build(file.path()).expect("建锚点");
    assert_eq!(anchors.total_lines(), 4, "末尾没有行尾也是一行");
    let (got, start, end, _) = read_line_range(file.path(), &anchors, 1, 4)
        .unwrap()
        .expect("读到整份文件");
    assert_eq!(got, bytes);
    assert_eq!((start, end), (0, bytes.len() as u64));

    // 只取最后一行。
    let (got, _, _, _) = read_line_range(file.path(), &anchors, 4, 4)
        .unwrap()
        .expect("读到第 4 行");
    assert_eq!(got, b"d");
}

#[test]
fn read_line_range_rejects_an_out_of_range_tail() {
    let file = fixture("range-oob", b"a\nb\n");
    let anchors = build(file.path()).expect("建锚点");
    assert!(read_line_range(file.path(), &anchors, 1, 3).unwrap().is_none());
    assert!(read_line_range(file.path(), &anchors, 0, 1).unwrap().is_none());
    assert!(read_line_range(file.path(), &anchors, 2, 1).unwrap().is_none());
}

#[test]
fn a_sidecar_roundtrips_and_rejects_a_changed_file() {
    let bytes = b"a\nb\nc\n";
    let file = fixture("sidecar", bytes);
    let anchors = build(file.path()).expect("建锚点");
    save(file.path(), &anchors).expect("写侧车");
    let loaded = load(file.path()).expect("侧车应当可信");
    assert_eq!(loaded, anchors);

    // 改内容（等长）：mtime 变 → 不再可信。
    std::thread::sleep(std::time::Duration::from_millis(10));
    std::fs::write(file.path(), b"A\nb\nc\n").expect("覆写");
    assert!(load(file.path()).is_none(), "文件变了，侧车必须不可信");
}

#[test]
fn invalidate_removes_the_sidecar() {
    let file = fixture("invalidate", b"a\n");
    let anchors = build(file.path()).expect("建锚点");
    save(file.path(), &anchors).expect("写侧车");
    assert!(lines_path(file.path()).exists());
    invalidate(file.path());
    assert!(!lines_path(file.path()).exists());
}
