use super::*;
use std::sync::atomic::AtomicBool;

/// 建一个临时文件并打开成 `Document`。
fn open(name: &str, bytes: &[u8]) -> (PathBuf, Document) {
    let dir = projectdocs_testutil::process_dir("shell/save_convert");
    let path = dir.join(format!("{}-{}.txt", name, std::process::id()));
    std::fs::write(&path, bytes).unwrap();
    let doc = Document::open(&path).unwrap();
    (path, doc)
}

fn no_cancel() -> CancelFlag {
    AtomicBool::new(false)
}

fn source(encoding: Encoding, eol: Eol) -> SourceFormat {
    SourceFormat { encoding, eol }
}

#[test]
fn verbatim_export_copies_bytes_and_does_not_adopt_the_document() {
    // **E24**：`--save-as` 不带转换时 = 逐字节导出。
    //
    // 三条断言各自守一件事：
    // ① 字节原样（含**非法 UTF-8**：转码档会用 U+FFFD 替换，这里必须照抄）；
    // ② 文档仍指向原文件（没被接管）；
    // ③ 原文件一个字节都没动。
    let original = b"abc\xFF\xFEdef\n\xE4\xB8\xAD\n";
    let (path, mut doc) = open("verbatim", original);
    let dest = path.with_file_name("verbatim.out");
    let report = export_verbatim(
        &mut doc,
        &dest,
        source(Encoding::Utf8, Eol::Lf),
        &no_cancel(),
        &mut |_, _| {},
    )
    .unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), original, "字节必须原样照抄");
    assert_eq!(report.bytes_read, original.len() as u64);
    assert_eq!(report.bytes_written, original.len() as u64);
    assert_eq!(report.replaced, 0, "逐字节导出不做替换");
    assert_eq!(doc.path(), path.as_path(), "导出不接管文档");
    assert_eq!(std::fs::read(&path).unwrap(), original, "原文件不能被动");
    let _ = std::fs::remove_file(&dest);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn utf8_crlf_to_utf8_lf_writes_the_expected_bytes() {
    let (path, mut doc) = open("crlf-to-lf", b"a\r\nb\r\nc\r\n");
    let dest = path.with_file_name("crlf-to-lf.out");
    let report = export_converted(
        &mut doc,
        &dest,
        source(Encoding::Utf8, Eol::Crlf),
        Target::eol(Encoding::Utf8, Basic::Lf),
        &no_cancel(),
        &mut |_, _| {},
    )
    .unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"a\nb\nc\n");
    assert_eq!(report.from, Encoding::Utf8);
    assert_eq!(report.to, Encoding::Utf8);
    assert_eq!(report.bytes_read, 9);
    assert_eq!(report.bytes_written, 6);
    let _ = std::fs::remove_file(&dest);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn utf8_to_utf16le_adds_a_bom_and_doubles_ascii() {
    let (path, mut doc) = open("to-utf16", b"ab\n");
    let dest = path.with_file_name("to-utf16.out");
    export_converted(
        &mut doc,
        &dest,
        source(Encoding::Utf8, Eol::Lf),
        Target::encoding(Encoding::Utf16Le),
        &no_cancel(),
        &mut |_, _| {},
    )
    .unwrap();
    let bytes = std::fs::read(&dest).unwrap();
    assert_eq!(bytes, vec![0xFF, 0xFE, b'a', 0, b'b', 0, b'\n', 0]);
    let _ = std::fs::remove_file(&dest);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn document_state_is_not_adopted() {
    // **本项最重要的语义断言**：导出不改文档的路径、不改 dirty、不动撤销栈。
    let (path, mut doc) = open("not-adopted", b"hello\n");
    let dest = path.with_file_name("not-adopted.out");
    let before_path = doc.path().to_path_buf();
    let before_dirty = doc.is_dirty();
    export_converted(
        &mut doc,
        &dest,
        source(Encoding::Utf8, Eol::Lf),
        Target::encoding(Encoding::Utf8Bom),
        &no_cancel(),
        &mut |_, _| {},
    )
    .unwrap();
    assert_eq!(doc.path(), before_path, "导出不接管文档路径");
    assert_eq!(doc.is_dirty(), before_dirty, "导出不改 dirty");
    assert!(dest.exists(), "目标文件写出来了");
    let _ = std::fs::remove_file(&dest);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn converted_save_never_produces_a_mixed_encoding_file() {
    // 反证「绝不能原位写」：源是 UTF-8 的中文（每字 3 字节），目标是 GB18030（每字 2 字节）。
    // 若实现偷偷用了原位写，文件会留下「前面是新编码、后面是旧编码」的混合垃圾。
    // 这里断言：整份输出能被当 GB18030 完整解码回原文。
    let text = "第一行\n第二行内容比较长一些\n第三行\n";
    let (path, mut doc) = open("no-mixed", text.as_bytes());
    let dest = path.with_file_name("no-mixed.out");
    export_converted(
        &mut doc,
        &dest,
        source(Encoding::Utf8, Eol::Lf),
        Target::eol(Encoding::Gb18030, Basic::Lf),
        &no_cancel(),
        &mut |_, _| {},
    )
    .unwrap();
    let bytes = std::fs::read(&dest).unwrap();
    // 原件会残留一部分在目标文件里？原位写会，全量重写不会 —— 逐字节判定。
    let (round_trip, _) = projectdocs_text::convert_all(
        &bytes,
        Encoding::Gb18030,
        Target::encoding(Encoding::Utf8),
    )
    .unwrap();
    assert_eq!(round_trip, text.as_bytes(), "整份文件必须是纯 GB18030");
    let _ = std::fs::remove_file(&dest);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn latin1_export_reports_lossy_substitutions() {
    let (path, mut doc) = open("latin1", "中文 abc".as_bytes());
    let dest = path.with_file_name("latin1.out");
    let report = export_converted(
        &mut doc,
        &dest,
        source(Encoding::Utf8, Eol::Lf),
        Target::encoding(Encoding::Latin1),
        &no_cancel(),
        &mut |_, _| {},
    )
    .unwrap();
    assert_eq!(report.replaced, 2, "两个汉字表示不了");
    assert_eq!(std::fs::read(&dest).unwrap(), b"?? abc");
    assert!(report.notice().contains("2 个字符无法表示"));
    let _ = std::fs::remove_file(&dest);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn cancellation_leaves_the_target_untouched_and_no_temp_file() {
    let big: Vec<u8> = vec![b'x'; 3 * CONVERT_READ_CHUNK as usize];
    let (path, mut doc) = open("cancel", &big);
    let dest = path.with_file_name("cancel.out");
    std::fs::write(&dest, b"ORIGINAL").unwrap();
    let cancel = AtomicBool::new(false);
    let mut calls = 0;
    let err = export_converted(
        &mut doc,
        &dest,
        source(Encoding::Utf8, Eol::Lf),
        Target::encoding(Encoding::Utf16Le),
        &cancel,
        &mut |done, _| {
            calls += 1;
            if done > 0 {
                cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        },
    )
    .unwrap_err();
    assert!(err.is_cancelled());
    assert_eq!(std::fs::read(&dest).unwrap(), b"ORIGINAL", "取消后目标文件不变");
    assert!(calls >= 1, "确实读到了块才取消");
    // 临时文件必须清干净。
    let tmp = tmp_path_for(&dest);
    assert!(!tmp.exists(), "取消后不得留下临时文件");
    let _ = std::fs::remove_file(&dest);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn progress_is_monotonic_and_ends_at_total() {
    let data: Vec<u8> = b"line\n".repeat((2 * CONVERT_READ_CHUNK as usize) / 5 + 1);
    let (path, mut doc) = open("progress", &data);
    let dest = path.with_file_name("progress.out");
    let mut seen: Vec<(u64, u64)> = Vec::new();
    export_converted(
        &mut doc,
        &dest,
        source(Encoding::Utf8, Eol::Lf),
        Target::encoding(Encoding::Utf8),
        &no_cancel(),
        &mut |done, total| seen.push((done, total)),
    )
    .unwrap();
    assert!(!seen.is_empty());
    for w in seen.windows(2) {
        assert!(w[1].0 >= w[0].0, "进度必须单调不减");
    }
    assert_eq!(seen.last().unwrap().0, seen.last().unwrap().1, "最后一块读完");
    let _ = std::fs::remove_file(&dest);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn an_empty_document_to_a_bom_encoding_writes_just_the_bom() {
    let (path, mut doc) = open("empty", b"");
    let dest = path.with_file_name("empty.out");
    export_converted(
        &mut doc,
        &dest,
        source(Encoding::Utf8, Eol::Lf),
        Target::encoding(Encoding::Utf16Le),
        &no_cancel(),
        &mut |_, _| {},
    )
    .unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), vec![0xFF, 0xFE]);
    let _ = std::fs::remove_file(&dest);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn no_conversion_requested_is_a_byte_identical_copy() {
    // 目标编码 == 源编码、且不指定换行 → 导出文件与原件**逐字节相同**。
    // 这是「`--save-as` 不带 `--encoding`/`--eol` 时行为与 1.4 之前一致」的判据
    // （虽然那条路径走的是窗口保存，不是本模块 —— 但本模块若被误用也不该改字节）。
    let bytes = "第一行\r\nsecond\r\n😀\n".as_bytes();
    let (path, mut doc) = open("identical", bytes);
    let dest = path.with_file_name("identical.out");
    export_converted(
        &mut doc,
        &dest,
        source(Encoding::Utf8, Eol::Mixed { dominant: Basic::Crlf }),
        Target::encoding(Encoding::Utf8),
        &no_cancel(),
        &mut |_, _| {},
    )
    .unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), bytes, "不换编码不换行 = 原样拷贝");
    let _ = std::fs::remove_file(&dest);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn write_bytes_atomic_replaces_the_target_and_leaves_no_temp_file() {
    let dir = projectdocs_testutil::process_dir("shell/save_convert");
    let dest = dir.join(format!("bytes-atomic-{}.txt", std::process::id()));
    std::fs::write(&dest, b"OLD").unwrap();
    let mode = write_bytes_atomic(&dest, b"NEW BYTES", &no_cancel()).unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"NEW BYTES");
    let _ = mode;
    assert!(
        !tmp_path_for(&dest).exists(),
        "成功替换之后不得留下临时文件"
    );
    let _ = std::fs::remove_file(&dest);
}

#[test]
fn write_bytes_atomic_cancel_leaves_the_target_untouched() {
    let dir = projectdocs_testutil::process_dir("shell/save_convert");
    let dest = dir.join(format!("bytes-cancel-{}.txt", std::process::id()));
    std::fs::write(&dest, b"ORIGINAL").unwrap();
    let cancel = AtomicBool::new(true);
    let err = write_bytes_atomic(&dest, b"NEW", &cancel).unwrap_err();
    assert!(err.is_cancelled(), "置位的取消标志必须先于任何写入被看到");
    assert_eq!(std::fs::read(&dest).unwrap(), b"ORIGINAL", "取消后目标必须原样");
    assert!(!tmp_path_for(&dest).exists(), "取消后不得留下临时文件");
    let _ = std::fs::remove_file(&dest);
}

#[test]
fn write_bytes_atomic_creates_a_new_file_too() {
    let dir = projectdocs_testutil::process_dir("shell/save_convert");
    let dest = dir.join(format!("bytes-new-{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&dest);
    write_bytes_atomic(&dest, b"fresh\n", &no_cancel()).unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"fresh\n");
    let _ = std::fs::remove_file(&dest);
}

#[test]
fn multi_chunk_input_is_converted_identically_to_a_single_shot() {
    // 3 MiB、含中文与 CRLF 的文档：分块转码的结果必须与一次性转码逐字节相同。
    let mut text = String::new();
    while text.len() < 3 * CONVERT_READ_CHUNK as usize {
        text.push_str("第一行中文 content\r\n");
    }
    let (path, mut doc) = open("multichunk", text.as_bytes());
    let dest = path.with_file_name("multichunk.out");
    export_converted(
        &mut doc,
        &dest,
        source(Encoding::Utf8, Eol::Crlf),
        Target::eol(Encoding::Utf16Le, Basic::Lf),
        &no_cancel(),
        &mut |_, _| {},
    )
    .unwrap();
    let got = std::fs::read(&dest).unwrap();
    let (expected, _) = projectdocs_text::convert_all(
        text.as_bytes(),
        Encoding::Utf8,
        Target::eol(Encoding::Utf16Le, Basic::Lf),
    )
    .unwrap();
    assert_eq!(got, expected, "分块与整段的结果必须逐字节相同");
    let _ = std::fs::remove_file(&dest);
    let _ = std::fs::remove_file(&path);
}
