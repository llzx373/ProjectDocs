//! `lineops` 的单测：一张纯文本 + 一组光标 → 一次替换后的纯文本。
//!
//! 这一组**不需要 `Document`、不需要窗口**：`Geometry` 是纯数据，计划是纯函数。
//! 夹具 [`apply`] 扮演 `editor.rs` 的角色（读块几何 → 调 `plan` → 把计划拼回去），
//! 于是每条断言都是「输入字节 → 输出字节」的一对一比较。

use super::*;

/// 把文本切成 `(行首偏移, 整行字节含 EOL)`。
fn lines_of(text: &str) -> Vec<(u64, Vec<u8>)> {
    let bytes = text.as_bytes();
    let mut out: Vec<(u64, Vec<u8>)> = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let eol = match bytes[i] {
            b'\r' if bytes.get(i + 1) == Some(&b'\n') => 2,
            b'\r' | b'\n' => 1,
            _ => {
                i += 1;
                continue;
            }
        };
        out.push((start as u64, bytes[start..i + eol].to_vec()));
        i += eol;
        start = i;
    }
    if start < bytes.len() || out.is_empty() {
        out.push((start as u64, bytes[start..].to_vec()));
    }
    out
}

/// 光标偏移落在第几行。
fn line_index(lines: &[(u64, Vec<u8>)], at: u64) -> usize {
    let mut pick = 0;
    for (i, (start, bytes)) in lines.iter().enumerate() {
        if at >= *start {
            pick = i;
        }
        if at < start + bytes.len() as u64 {
            return i;
        }
    }
    pick
}

/// 「整个文档」的光标集（块 = 全文）。
fn all(text: &str) -> Vec<u64> {
    vec![0, text.len() as u64]
}
/// 夹具：读几何 → `plan` → 拼回去。返回 `(新文本, 新光标, 结果种类)`。
fn run(
    text: &str,
    carets: &[u64],
    op: LineOp,
    comment: Option<&str>,
    doc_eol: &str,
) -> (String, Vec<u64>, &'static str) {
    let lines = lines_of(text);
    let idx: Vec<usize> = carets.iter().map(|c| line_index(&lines, *c)).collect();
    let first = *idx.iter().min().unwrap();
    let last = *idx.iter().max().unwrap();
    let start = lines[first].0;
    let end = lines[last].0 + lines[last].1.len() as u64;
    let geometry = Geometry {
        start,
        end,
        bytes: text.as_bytes()[start as usize..end as usize].to_vec(),
        eol: doc_eol.as_bytes().to_vec(),
        prev: first.checked_sub(1).map(|p| Neighbour {
            start: lines[p].0,
            bytes: lines[p].1.clone(),
        }),
        next: lines.get(last + 1).map(|(s, b)| Neighbour {
            start: *s,
            bytes: b.clone(),
        }),
        carets: carets.to_vec(),
    };
    match plan(op, &geometry, comment) {
        Outcome::Unchanged => (text.to_string(), carets.to_vec(), "unchanged"),
        Outcome::Refused(why) => (text.to_string(), carets.to_vec(), why),
        Outcome::Plan(p) => {
            let mut out = text.as_bytes()[..p.start as usize].to_vec();
            out.extend_from_slice(&p.bytes);
            out.extend_from_slice(&text.as_bytes()[p.end as usize..]);
            (
                String::from_utf8(out).expect("测试夹具里都是合法 UTF-8"),
                p.carets,
                "plan",
            )
        }
    }
}

#[test]
fn duplicate_writes_the_block_twice_and_lands_on_the_copy() {
    // 中间一行（带 EOL）：副本紧跟在后面，光标落在副本同一列。
    let (text, carets, kind) = run("aa\nbb\ncc\n", &[4], LineOp::Duplicate, None, "\n");
    assert_eq!(kind, "plan");
    assert_eq!(text, "aa\nbb\nbb\ncc\n");
    assert_eq!(carets, vec![7], "光标落在副本的同一列（bb 的第 0 列）");

    // 块尾没有 EOL：副本会先给原块补一个行尾，**文件尾仍然没有空行**。
    let (text, carets, _) = run("aa\nbb", &[0], LineOp::Duplicate, None, "\n");
    assert_eq!(text, "aa\naa\nbb", "只复制 aa，且文件尾不多空行");
    assert_eq!(carets, vec![3], "光标在副本的列 0");

    // 多行块：整块复制。
    let (text, _, _) = run("a\nb\nc", &[0, 2], LineOp::Duplicate, None, "\n");
    assert_eq!(text, "a\nb\na\nb\nc");
}

#[test]
fn delete_removes_the_block_and_never_leaves_a_blank_last_line() {
    let (text, carets, _) = run("aa\nbb\ncc\n", &[4], LineOp::Delete, None, "\n");
    assert_eq!(text, "aa\ncc\n");
    assert_eq!(carets, vec![3], "光标落到被删掉的位置（现在的行首）");

    // 删最后一行、且它没有 EOL：连同上一行的 EOL 一起删，不留空行。
    let (text, _, _) = run("aa\nbb", &[3], LineOp::Delete, None, "\n");
    assert_eq!(text, "aa");

    // 删最后一行、但它有 EOL：只删这一行。
    let (text, _, _) = run("aa\nbb\n", &[3], LineOp::Delete, None, "\n");
    assert_eq!(text, "aa\n");

    // 删整个文档。
    let (text, _, _) = run("aa\nbb", &[0, 3], LineOp::Delete, None, "\n");
    assert_eq!(text, "");
}

#[test]
fn move_up_and_down_swap_exactly_one_neighbour_line() {
    // 上移：`bb` 与 `aa` 交换，光标跟着行走。
    let (text, carets, _) = run("aa\nbb\ncc\n", &[4], LineOp::MoveUp, None, "\n");
    assert_eq!(text, "bb\naa\ncc\n");
    assert_eq!(carets, vec![1], "光标落在 bb 的新行首 + 原列");

    // 下移：`aa` 与 `bb` 交换。
    let (text, carets, _) = run("aa\nbb\ncc\n", &[0], LineOp::MoveDown, None, "\n");
    assert_eq!(text, "bb\naa\ncc\n");
    assert_eq!(carets, vec![3], "光标落到 aa 的新行首");

    // 首行再上移 / 末行再下移 = 什么都不做。
    assert_eq!(run("aa\nbb\n", &[0], LineOp::MoveUp, None, "\n").2, "unchanged");
    assert_eq!(run("aa\nbb\n", &[3], LineOp::MoveDown, None, "\n").2, "unchanged");

    // 末行没有 EOL 时上移：文件尾仍然没有 EOL（尾部不变量）。
    let (text, _, _) = run("aa\nbb", &[3], LineOp::MoveUp, None, "\n");
    assert_eq!(text, "bb\naa");
}

#[test]
fn sort_and_dedupe_take_the_same_block_and_collapse_the_caret() {
    let (text, carets, _) = run("bb\naa\ncc\n", &all("bb\naa\ncc\n"), LineOp::Sort, None, "\n");
    assert_eq!(text, "aa\nbb\ncc\n");
    assert!(carets.iter().all(|c| *c == 0), "排序后光标收到块首：{carets:?}");

    // 已经是升序 → `Unchanged`（不压撤销单元）。
    assert_eq!(run("aa\nbb\n", &all("aa\nbb\n"), LineOp::Sort, None, "\n").2, "unchanged");

    let (text, _, _) = run("b\na\nb\nc\na\n", &all("b\na\nb\nc\na\n"), LineOp::Dedupe, None, "\n");
    assert_eq!(text, "b\na\nc\n", "保留首现、保持顺序");

    // 没有重复 → `Unchanged`。
    assert_eq!(run("a\nb\n", &all("a\nb\n"), LineOp::Dedupe, None, "\n").2, "unchanged");
}

#[test]
fn trim_only_touches_the_ends_of_lines() {
    let (text, carets, _) = run("a  \nb\t\nc  ", &all("a  \nb\t\nc  "), LineOp::Trim, None, "\n");
    assert_eq!(text, "a\nb\nc", "末行没有 EOL 时也 trim");
    assert_eq!(carets, vec![0, 5], "块首不动；文件尾那个夹到新行尾");

    // 光标在被删掉的空白里 → 夹到行尾；在空白之前 → 不动。
    let (_, carets, _) = run("ab  \n", &[3], LineOp::Trim, None, "\n");
    assert_eq!(carets, vec![2], "光标夹到新行尾");
    let (_, carets, _) = run("ab  \n", &[1], LineOp::Trim, None, "\n");
    assert_eq!(carets, vec![1], "空白之前的光标不动");

    // 没有可 trim 的空白 → `Unchanged`。
    assert_eq!(run("a b\n", &all("a b\n"), LineOp::Trim, None, "\n").2, "unchanged");
    // 行内空白不动。
    let (text, _, _) = run("  a b  \n", &[0], LineOp::Trim, None, "\n");
    assert_eq!(text, "  a b\n");
}

#[test]
fn case_mapping_is_exact_for_ascii_and_uses_unicode_otherwise() {
    let (text, _, _) = run("aBc\n", &[0], LineOp::Upper, None, "\n");
    assert_eq!(text, "ABC\n");
    let (text, _, _) = run("aBc\n", &[0], LineOp::Lower, None, "\n");
    assert_eq!(text, "abc\n");
    let (text, _, _) = run("äöü\n", &[0], LineOp::Upper, None, "\n");
    assert_eq!(text, "ÄÖÜ\n", "合法 UTF-8 走 Unicode 大小写");
    // 光标跟着变换后的前缀长度走。
    let (_, carets, _) = run("äöü\n", &[2], LineOp::Upper, None, "\n");
    assert_eq!(carets, vec![2], "UTF-8 变长不变下光标列不变");
}

#[test]
fn toggle_comment_round_trips_and_keeps_the_indent() {
    let (text, carets, _) = run("  fn a() {}\n", &[6], LineOp::ToggleComment, Some("//"), "\n");
    assert_eq!(text, "  // fn a() {}\n", "前缀插在缩进之后，并补一个空格");
    assert_eq!(carets, vec![9], "光标按插入的 3 个字节右移");

    // 再按一次 = 反注释，逐字节回到原样。
    let (back, carets, _) = run(&text, &[9], LineOp::ToggleComment, Some("//"), "\n");
    assert_eq!(back, "  fn a() {}\n");
    assert_eq!(carets, vec![6]);

    // 已经是注释的行再按 = 去掉；混合状态按「全部已注释」才算反注释。
    let (text, _, _) = run("// a\nb\n", &all("// a\nb\n"), LineOp::ToggleComment, Some("//"), "\n");
    assert_eq!(text, "// // a\n// b\n", "混合状态一律当注释处理");

    // Python 用 `#`。
    let (text, _, _) = run("x = 1\n", &[0], LineOp::ToggleComment, Some("#"), "\n");
    assert_eq!(text, "# x = 1\n");
}

#[test]
fn blank_lines_are_never_commented() {
    let (text, _, _) = run("a\n\nb\n", &all("a\n\nb\n"), LineOp::ToggleComment, Some("//"), "\n");
    assert_eq!(text, "// a\n\n// b\n", "空行保持空行");
    // 全是空行 → 没有任何变化。
    assert_eq!(run("\n\n", &all("\n\n"), LineOp::ToggleComment, Some("//"), "\n").2, "unchanged");
}

#[test]
fn toggle_comment_without_a_prefix_is_refused() {
    let (text, _, kind) = run("a\n", &[0], LineOp::ToggleComment, None, "\n");
    assert_eq!(kind, "这个语言没有行注释前缀");
    assert_eq!(text, "a\n");
    // 表格本身：有前缀的语言给出前缀，没有的给 None。
    assert_eq!(comment_prefix(Lang::Rust), Some("//"));
    assert_eq!(comment_prefix(Lang::Python), Some("#"));
    assert_eq!(comment_prefix(Lang::Lua), Some("--"));
    assert_eq!(comment_prefix(Lang::Html), None);
    assert_eq!(comment_prefix(Lang::Markdown), None);
    assert_eq!(comment_prefix(Lang::PlainText), None);
    // JSON 不是 Jsonc：标准 JSON 没有注释。
    assert_eq!(comment_prefix(Lang::Json), None);
    assert_eq!(comment_prefix(Lang::Jsonc), Some("//"));
}

#[test]
fn mixed_eol_is_preserved_and_only_new_breaks_use_the_doc_eol() {
    // 块里两行：一行 CRLF、一行 LF。复制之后两份都保留各自的 EOL。
    let (text, _, _) = run("a\r\nb\nc\n", &[0, 3], LineOp::Duplicate, None, "\n");
    assert_eq!(text, "a\r\nb\na\r\nb\nc\n");
    // 排序保留每行自己的 EOL。
    let (text, _, _) = run("b\r\na\n", &all("b\r\na\n"), LineOp::Sort, None, "\n");
    assert_eq!(text, "a\nb\r\n");
    // 「新造出来的行尾」用文档 EOL：末行无 EOL 时复制，原块补的是 `\r\n`。
    let (text, _, _) = run("aa", &[0], LineOp::Duplicate, None, "\r\n");
    assert_eq!(text, "aa\r\naa");
}

#[test]
fn a_plan_never_reaches_outside_the_block_and_its_neighbours() {
    // 每个操作各跑一遍：只要能算出计划，替换区间就必须落在 `[prev.start, next.end)`
    // 里、光标必须落在新文本之内 —— 否则「行操作只碰这一块」是假的。
    let text = "zz\r\nBb \r\nbB\r\nbB\r\ncc\r\n";
    let lines = lines_of(text);
    let carets = vec![lines[1].0, lines[3].0];
    let bounds = (lines[0].0, lines[4].0 + lines[4].1.len() as u64);
    let mut planned = Vec::new();
    for op in [
        LineOp::Duplicate,
        LineOp::Delete,
        LineOp::MoveUp,
        LineOp::MoveDown,
        LineOp::Sort,
        LineOp::Dedupe,
        LineOp::Trim,
        LineOp::Upper,
        LineOp::Lower,
        LineOp::ToggleComment,
    ] {
        let (out, new_carets, kind) = run(text, &carets, op, Some("//"), "\n");
        if kind != "plan" {
            assert_eq!(kind, "unchanged", "{} 只能要么有计划要么无变化：{kind}", op.label());
            continue;
        }
        planned.push(op);
        assert!(!out.is_empty(), "{} 不能把整个文档吃空", op.label());
        for c in new_carets {
            assert!(c as usize <= out.len(), "{} 的光标越界：{c}", op.label());
        }
    }
    // 这八条在任何非空块上都必须有结果（`Sort` / `Dedupe` 在「已经是对的」时
    // 返回 `Unchanged`，所以不在这张硬名单里）。
    for op in [
        LineOp::Duplicate,
        LineOp::Delete,
        LineOp::MoveUp,
        LineOp::MoveDown,
        LineOp::Trim,
        LineOp::Upper,
        LineOp::Lower,
        LineOp::ToggleComment,
    ] {
        assert!(planned.contains(&op), "{} 应当产生计划", op.label());
    }
    // 计划永远只覆盖块本身：用一个「块 + 两侧邻居」的几何再确认一次区间方向。
    let block_start = lines[1].0;
    let block_end = lines[3].0 + lines[3].1.len() as u64;
    let p = match plan(
        LineOp::Trim,
        &Geometry {
            start: block_start,
            end: block_end,
            bytes: text.as_bytes()[block_start as usize..block_end as usize].to_vec(),
            eol: b"\n".to_vec(),
            prev: Some(Neighbour {
                start: lines[0].0,
                bytes: lines[0].1.clone(),
            }),
            next: Some(Neighbour {
                start: lines[4].0,
                bytes: lines[4].1.clone(),
            }),
            carets: carets.clone(),
        },
        None,
    ) {
        Outcome::Plan(p) => p,
        other => panic!("trim 应当有计划：{other:?}"),
    };
    assert!(p.start >= bounds.0 && p.end <= bounds.1, "计划越出块的邻域");
}

#[test]
fn the_same_input_always_gives_the_same_plan() {
    // 纯函数：连续两次调用必须逐字节相同（防止内部藏了随机 / 全局状态）。
    let text = "b  \na\nb\t\n";
    for op in [LineOp::Sort, LineOp::Dedupe, LineOp::Trim, LineOp::Upper] {
        let a = run(text, &[0], op, None, "\n");
        let b = run(text, &[0], op, None, "\n");
        assert_eq!(a, b, "{} 不是纯函数", op.label());
    }
}

#[test]
fn comments_are_kept_for_every_language_that_has_them() {
    // 只钉住「表里写了前缀的语言确实有一个非空、无空白的行注释符」。
    use Lang::*;
    for lang in [
        Rust, C, Cpp, CSharp, Java, Kotlin, Scala, Go, Swift, ObjC, JavaScript, TypeScript,
        Jsonc, Dart, Zig, Groovy, Php, Gradle, Python, Ruby, Perl, R, Shell, PowerShell, Yaml,
        Toml, Makefile, CMake, Dockerfile, Elixir, Nim, Julia, VimScript, Lua, Sql, Haskell, Ada,
        Erlang, Latex, Clojure, Ini, Fortran, Batch, Protobuf, GraphQl,
    ] {
        let prefix = comment_prefix(lang).unwrap_or_else(|| panic!("{} 必须有行注释", lang.name()));
        assert!(!prefix.is_empty(), "{} 的前缀不能为空", lang.name());
        assert!(
            !prefix.contains(char::is_whitespace),
            "{} 的前缀不能含空白：{prefix:?}",
            lang.name()
        );
    }
}

/// **切片 D2（审查修正）**：行数上界 —— 8 MiB 的短行块可以有 419 万行，必须有上界。
#[test]
fn a_block_over_the_line_cap_is_refused() {
    // 构造 `MAX_LINEOP_LINES + 1` 行（每行 1 字节 + 一个 `\n`）。
    let mut text = String::with_capacity((MAX_LINEOP_LINES + 1) * 2);
    for _ in 0..=MAX_LINEOP_LINES {
        text.push_str("a\n");
    }
    let (out, _, kind) = run(
        &text,
        &[0, text.len() as u64],
        LineOp::Sort,
        None,
        "\n",
    );
    assert!(
        kind.contains("上界"),
        "超过行数上界必须拒绝并给原因，实际：{kind}"
    );
    assert_eq!(out, text, "被拒绝时一个字节都不能改");
    // 恰好在上界之内仍然可以做（不是「差一行就禁」）。
    let mut ok = String::with_capacity(MAX_LINEOP_LINES * 2);
    for _ in 0..MAX_LINEOP_LINES {
        ok.push_str("a\n");
    }
    let (_, _, kind) = run(&ok, &[0, ok.len() as u64], LineOp::Trim, None, "\n");
    assert_eq!(kind, "unchanged", "上界之内应当照常处理（这里没有可 trim 的）");
}

/// **切片 D2（审查修正）**：`Dedupe` 必须是线性的 —— 5 万行不能是 25 亿次比较。
#[test]
fn dedupe_handles_a_huge_block_without_quadratic_time() {
    // 5 万**互不相同**的行：`Vec::contains` 会做约 1.25e9 次比较（实测十几秒），
    // 哈希集合是每行一次。判据给 5 s 的宽余量 —— 负载再高，O(n²) 也过不了。
    let mut text = String::new();
    for i in 0..50_000u32 {
        text.push_str(&format!("line-{i:05}\n"));
    }
    let started = std::time::Instant::now();
    let (out, _, kind) = run(&text, &[0, text.len() as u64], LineOp::Dedupe, None, "\n");
    let took = started.elapsed();
    assert_eq!(kind, "unchanged", "没有重复行时不该产生计划");
    assert_eq!(out, text);
    assert!(
        took < std::time::Duration::from_secs(5),
        "去重用了 {took:?} —— 像是退回了 O(n²)"
    );
}

/// **切片 D2（审查修正）**：字母数字前缀不能吞掉单词的前几个字母。
///
/// 批处理的 `REM` 前缀与 `REMOVE` 共享前三个字母：裸 `starts_with` 会把 `REMOVE`
/// 当成「已注释」，反注释按前缀长度切掉 → 得到 `OVE`（**静默数据损坏**）。
#[test]
fn a_word_prefix_never_swallows_the_first_letters_of_a_word() {
    let (out, _, kind) = run("REMOVE\nREM done\n", &all("REMOVE\nREM done\n"), LineOp::ToggleComment, Some("REM"), "\n");
    // 第一行不是注释（`REMOVE` 后面是 `O`，不是空白），所以整体按「注释」处理：
    // 两行都**在前面加**前缀，`REMOVE` 一个字都不能少。
    assert_eq!(kind, "plan");
    assert_eq!(out, "REM REMOVE\nREM REM done\n");
    // 反过来：两行都是真注释时，反注释得到原样（`REMOVE` 不在其中）。
    let (back, _, _) = run("REM a\nREM b\n", &all("REM a\nREM b\n"), LineOp::ToggleComment, Some("REM"), "\n");
    assert_eq!(back, "a\nb\n");
    // 前缀后面直接行尾也算注释（`REM` 单独一行）。
    let (back, _, _) = run("REM\nx\n", &all("REM\nx\n"), LineOp::ToggleComment, Some("REM"), "\n");
    assert_eq!(back, "REM REM\nREM x\n", "不是全部已注释 → 两行都加前缀（`REM` 那行也再加一层）");
    // 符号前缀不受这条限制（`#include` 是注释，不是「# 后必须空白」）。
    let (out, _, _) = run("#include <a>\n", &[0], LineOp::ToggleComment, Some("#"), "\n");
    assert_eq!(out, "include <a>\n", "符号前缀不受「词边界」限制：`#include` 就是一条注释");
}

/// **切片 D2（审查修正）**：只含空格 / Tab 的行不注释（与「空行不注释」一致）。
#[test]
fn whitespace_only_lines_are_never_commented() {
    let (out, _, kind) = run(
        "a\n   \n\t\nb\n",
        &all("a\n   \n\t\nb\n"),
        LineOp::ToggleComment,
        Some("//"),
        "\n",
    );
    assert_eq!(kind, "plan");
    assert_eq!(out, "// a\n   \n\t\n// b\n", "纯空白行原样保留");
    // 再按一次：回到原样（纯空白行从未被改过）。
    let (back, _, _) = run(&out, &all(&out), LineOp::ToggleComment, Some("//"), "\n");
    assert_eq!(back, "a\n   \n\t\nb\n");
}