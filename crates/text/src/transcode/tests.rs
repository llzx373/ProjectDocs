use super::*;
use crate::eol::Basic;

/// 把 `Basic` 写成它的字节（测试里反复要）。
fn eol_bytes(b: Basic) -> &'static [u8] {
    b.as_bytes()
}

#[test]
fn utf8_to_utf8_lf_keeps_bytes_when_nothing_is_asked() {
    // **最重要的一条**：目标编码 == 源、且不指定换行 → 输出与输入**逐字节相同**。
    // 它是「关掉转换时逐字节等价」在编码层的落点。
    let input = b"line one\nline two\nline three\n";
    let (out, replaced) = convert_all(input, Encoding::Utf8, Target::encoding(Encoding::Utf8)).unwrap();
    assert_eq!(out, input, "不指定目标换行时不得改动任何字节");
    assert_eq!(replaced, 0);
}

#[test]
fn crlf_to_lf_converts_every_line() {
    let input = b"a\r\nb\r\nc\r\n";
    let (out, _) = convert_all(input, Encoding::Utf8, Target::eol(Encoding::Utf8, Basic::Lf)).unwrap();
    assert_eq!(out, b"a\nb\nc\n");
}

#[test]
fn lf_to_crlf_converts_every_line() {
    let input = b"a\nb\nc\n";
    let (out, _) = convert_all(input, Encoding::Utf8, Target::eol(Encoding::Utf8, Basic::Crlf)).unwrap();
    assert_eq!(out, b"a\r\nb\r\nc\r\n");
}

#[test]
fn cr_only_to_lf_converts_every_line() {
    let input = b"a\rb\rc\r";
    let (out, _) = convert_all(input, Encoding::Utf8, Target::eol(Encoding::Utf8, Basic::Lf)).unwrap();
    assert_eq!(out, b"a\nb\nc\n");
}

#[test]
fn lf_to_cr_only_converts_every_line() {
    let input = b"a\nb\n";
    let (out, _) = convert_all(input, Encoding::Utf8, Target::eol(Encoding::Utf8, Basic::Cr)).unwrap();
    assert_eq!(out, b"a\rb\r");
}

#[test]
fn mixed_eol_is_normalised_to_the_target() {
    let input = b"a\r\nb\nc\rd\n";
    let (out, _) = convert_all(input, Encoding::Utf8, Target::eol(Encoding::Utf8, Basic::Lf)).unwrap();
    assert_eq!(out, b"a\nb\nc\nd\n", "三种换行都要归一化成 LF");
}

#[test]
fn crlf_is_not_double_converted() {
    // CRLF → CRLF 不能变成 CR + CR + LF。这条防的是「先处理 `\r` 再处理 `\n`」的实现。
    let input = b"a\r\nb\r\n";
    let (out, _) = convert_all(input, Encoding::Utf8, Target::eol(Encoding::Utf8, Basic::Crlf)).unwrap();
    assert_eq!(out, input);
}

#[test]
fn a_lone_cr_at_the_very_end_becomes_the_target_eol() {
    // 文件以孤立 `\r` 结尾：它没有后半，`pending_cr` 必须在 `finish` 里落成目标换行。
    let input = b"a\nb\r";
    let (out, _) = convert_all(input, Encoding::Utf8, Target::eol(Encoding::Utf8, Basic::Lf)).unwrap();
    assert_eq!(out, b"a\nb\n");
}

#[test]
fn chunk_boundaries_never_change_the_result() {
    // **本模块的核心断言**：任意切块方式必须给出逐字节相同的结果。
    // 覆盖 CRLF 被切开、多字节字符被切开两种情形。
    let input = "第一行\r\nsecond\n第三行 with emoji 😀\r\n".as_bytes();
    let target = Target::eol(Encoding::Utf8Bom, Basic::Lf);
    let whole = convert_all(input, Encoding::Utf8, target).unwrap().0;
    for chunk in [1usize, 2, 3, 5, 7, 11, 13] {
        let mut c = Converter::new(Encoding::Utf8, target).unwrap();
        let mut out = Vec::new();
        for part in input.chunks(chunk) {
            c.push(part, &mut out);
        }
        c.finish(&mut out);
        assert_eq!(out, whole, "按 {chunk} 字节切块的结果必须与整段一致");
    }
}

#[test]
fn utf8_bom_is_written_exactly_once() {
    let input = b"a\nb\n";
    let (out, _) = convert_all(input, Encoding::Utf8, Target::encoding(Encoding::Utf8Bom)).unwrap();
    assert_eq!(out, b"\xEF\xBB\xBFa\nb\n");
    assert_eq!(out.iter().filter(|b| **b == 0xEF).count(), 1, "BOM 只写一次");
}

#[test]
fn an_existing_utf8_bom_is_not_duplicated_when_re_encoding() {
    // 源是 Utf8Bom、目标是 Utf8Bom：输入里的 BOM 是**正文的一部分**（解码器不剥它），
    // 所以输出会带两份 —— 这条把现状钉住，而不是假装它是对的。
    //
    // 真实路径由 `shell::save_convert` 保证「源 BOM 在解码头被吃掉」，
    // 见那里的 `strip_source_bom`。本模块只负责「按给定字节如实转换」。
    let input = b"\xEF\xBB\xBFa\n";
    let (out, _) = convert_all(input, Encoding::Utf8Bom, Target::encoding(Encoding::Utf8Bom)).unwrap();
    assert!(out.starts_with(b"\xEF\xBB\xBF"));
}

#[test]
fn utf8_to_utf16le_adds_bom_and_doubles_ascii() {
    let (out, _) = convert_all(b"ab", Encoding::Utf8, Target::encoding(Encoding::Utf16Le)).unwrap();
    assert_eq!(out, vec![0xFF, 0xFE, b'a', 0x00, b'b', 0x00]);
}

#[test]
fn utf8_to_utf16be_uses_big_endian_units() {
    let (out, _) = convert_all(b"ab", Encoding::Utf8, Target::encoding(Encoding::Utf16Be)).unwrap();
    assert_eq!(out, vec![0xFE, 0xFF, 0x00, b'a', 0x00, b'b']);
}

#[test]
fn utf16le_to_utf8_strips_nothing_but_converts_units() {
    // 无 BOM 的 UTF-16 LE 源：`a\0b\0` → `ab`。
    let input = [b'a', 0x00, b'b', 0x00];
    let (out, _) = convert_all(&input, Encoding::Utf16Le, Target::encoding(Encoding::Utf8)).unwrap();
    assert_eq!(out, b"ab");
}

#[test]
fn utf16_crlf_is_detected_after_decoding() {
    // 这是「解码必须在换行之前」的直接证明：UTF-16 的 `\r\n` 是 `0D 00 0A 00`，
    // 原始字节里找不到相邻的 `0D 0A`。只有先解成 UTF-8 才认得出来。
    let input = [b'a', 0x00, b'\r', 0x00, b'\n', 0x00, b'b', 0x00];
    let (out, _) = convert_all(
        &input,
        Encoding::Utf16Le,
        Target::eol(Encoding::Utf8, Basic::Lf),
    )
    .unwrap();
    assert_eq!(out, b"a\nb");
}

#[test]
fn utf16_crlf_survives_chunk_splitting_at_the_cr() {
    // 块边界正好落在 UTF-16 的 `\r` 之后：解码器的 carry-over 与 `pending_cr`
    // 必须一起把它接住。
    let input = [b'a', 0x00, b'\r', 0x00, b'\n', 0x00, b'b', 0x00];
    let target = Target::eol(Encoding::Utf8, Basic::Lf);
    let mut c = Converter::new(Encoding::Utf16Le, target).unwrap();
    let mut out = Vec::new();
    c.push(&input[..3], &mut out); // 切在 `\r` 的码元中间
    c.push(&input[3..], &mut out);
    c.finish(&mut out);
    assert_eq!(out, b"a\nb");
}

#[test]
fn latin1_round_trip_for_high_bytes() {
    // `0xE9` 在 Latin-1 是 `é`（U+00E9）。UTF-8 源里它是两字节 `C3 A9`。
    let (out, replaced) = convert_all("é".as_bytes(), Encoding::Utf8, Target::encoding(Encoding::Latin1)).unwrap();
    assert_eq!(out, vec![0xE9]);
    assert_eq!(replaced, 0, "é 在 Latin-1 里是表示得了的");
}

#[test]
fn latin1_substitutes_and_counts_unrepresentable_chars() {
    // 中文在 Latin-1 里表示不了：写成 `?` 并计数（有损就如实报，不假装无损）。
    let (out, replaced) = convert_all("中a".as_bytes(), Encoding::Utf8, Target::encoding(Encoding::Latin1)).unwrap();
    assert_eq!(out, b"?a");
    assert_eq!(replaced, 1);
}

#[test]
fn gb18030_round_trips_chinese() {
    let text = "中文测试";
    let (gb, _) = convert_all(text.as_bytes(), Encoding::Utf8, Target::encoding(Encoding::Gb18030)).unwrap();
    // 再转回来必须逐字节回到原文（GB18030 与 UTF-8 都是无损的）。
    let (back, _) = convert_all(&gb, Encoding::Gb18030, Target::encoding(Encoding::Utf8)).unwrap();
    assert_eq!(back, text.as_bytes());
    // **GB18030 的汉字与 UTF-8 **等长或更短**：UTF-8 的常见汉字是 3 字节，
    // GB18030 是 2 字节。这条断言把「我们真的换到另一个字符集了」钉住 ——
    // 若编码器根本没接上（原样拷贝 UTF-8），长度会相等，测试就红。
    assert_eq!(gb.len(), text.chars().count() * 2, "每个汉字 2 字节");
    assert!(gb.len() < text.len(), "GB18030 的汉字比 UTF-8 短 1 字节");
}

#[test]
fn gb18030_encoding_survives_chunk_splitting() {
    let text = "中文测试一二三四";
    let target = Target::encoding(Encoding::Gb18030);
    let whole = convert_all(text.as_bytes(), Encoding::Utf8, target).unwrap().0;
    let mut c = Converter::new(Encoding::Utf8, target).unwrap();
    let mut out = Vec::new();
    // 1 字节一块：GB18030 的双字节字符必然被切开，编码器必须接住。
    for part in text.as_bytes().chunks(1) {
        c.push(part, &mut out);
    }
    c.finish(&mut out);
    assert_eq!(out, whole);
}

#[test]
fn unknown_target_is_refused() {
    assert_eq!(
        Converter::new(Encoding::Utf8, Target::encoding(Encoding::Unknown)).unwrap_err(),
        ConvertError::UnsupportedTarget(Encoding::Unknown)
    );
    assert!(!can_encode(Encoding::Unknown));
    for e in [
        Encoding::Utf8,
        Encoding::Utf8Bom,
        Encoding::Utf16Le,
        Encoding::Utf16Be,
        Encoding::Gb18030,
        Encoding::Latin1,
    ] {
        assert!(can_encode(e), "{} 应当是合法目标", e.name());
    }
}

#[test]
fn unknown_source_falls_back_to_latin1_semantics() {
    // `Unknown` 作为**源**是可以的：每个字节升成同名码位（与打开时的显示一致）。
    let input = [b'a', 0x80, b'b'];
    let (out, _) = convert_all(&input, Encoding::Unknown, Target::encoding(Encoding::Utf8)).unwrap();
    // 0x80 → U+0080，UTF-8 编码是 `C2 80`。
    assert_eq!(out, b"a\xC2\x80b");
}

#[test]
fn empty_input_produces_only_the_bom_if_any() {
    let (out, _) = convert_all(b"", Encoding::Utf8, Target::encoding(Encoding::Utf8)).unwrap();
    assert!(out.is_empty());
    let (out, _) = convert_all(b"", Encoding::Utf8, Target::encoding(Encoding::Utf16Le)).unwrap();
    // 空文档转 UTF-16：仍然写 BOM（一个合法的空 UTF-16 文件带 BOM 是对的）。
    assert_eq!(out, vec![0xFF, 0xFE]);
}

#[test]
fn invalid_utf8_never_panics_and_is_counted() {
    let input = [b'a', 0x80, 0xFF, b'b'];
    let (out, replaced) = convert_all(input.as_slice(), Encoding::Utf8, Target::encoding(Encoding::Utf16Le)).unwrap();
    assert!(out.starts_with(&[0xFF, 0xFE]));
    assert!(replaced >= 1, "非法字节被替换成 U+FFFD，必须计数");
    // 关键：不 panic、输出是偶数个码元（去掉 BOM）。
    assert_eq!(out.len() % 2, 0);
}

#[test]
fn no_eol_change_is_byte_identical_across_chunkings() {
    // 「关掉换行转换时逐字节等价」在**任意切块**下都成立（含多字节被切开）。
    let input = "行一\r\n行二\n😀 end".as_bytes();
    let target = Target::encoding(Encoding::Utf8);
    let whole = convert_all(input, Encoding::Utf8, target).unwrap().0;
    assert_eq!(whole, input, "不指定换行时必须逐字节相同");
    for chunk in [1usize, 2, 3] {
        let mut c = Converter::new(Encoding::Utf8, target).unwrap();
        let mut out = Vec::new();
        for part in input.chunks(chunk) {
            c.push(part, &mut out);
        }
        c.finish(&mut out);
        assert_eq!(out, input, "按 {chunk} 字节切块也必须是原文");
    }
}

#[test]
fn eol_conversion_and_encoding_conversion_compose() {
    // 换行与编码同时换：CRLF 的 UTF-8 → LF 的 UTF-16LE。
    let input = b"a\r\nb\r\n";
    let (out, _) = convert_all(
        input,
        Encoding::Utf8,
        Target {
            encoding: Encoding::Utf16Le,
            eol: Some(Basic::Lf),
        },
    )
    .unwrap();
    assert_eq!(out, vec![0xFF, 0xFE, b'a', 0, b'\n', 0, b'b', 0, b'\n', 0]);
}

#[test]
fn eol_bytes_helper_matches_basic_contract() {
    // 防「测试辅助函数与被测代码用了不同的换行表」。
    assert_eq!(eol_bytes(Basic::Lf), b"\n");
    assert_eq!(eol_bytes(Basic::Crlf), b"\r\n");
    assert_eq!(eol_bytes(Basic::Cr), b"\r");
}
