//! `core::diff` 的判据。
//!
//! # 纪律
//!
//! 1. **每个断言都对着「用户能看到的统一 diff」或「重建出的 B」**，不对着内部计数
//!    —— 唯一的例外是 `bytes_read` / `table_bytes` 那两个上界量，它们本身就是 2.1
//!    验收要读的数字。
//! 2. 大文件不在这里造：需要 1 GiB 的判据在 `benches/diff`（那里有内存记账器）。
//! 3. 每个测试都用 [`TempPath`] 落在仓库内（`crates/testutil` 的理由见它自己的文档）。

use super::*;
use projectdocs_testutil::{Rng, TempPath};

fn fixture(name: &str, old: &[u8], new: &[u8]) -> (TempPath, TempPath) {
    (
        TempPath::with_ext("core/diff", &format!("{name}-old"), ".txt", old),
        TempPath::with_ext("core/diff", &format!("{name}-new"), ".txt", new),
    )
}

fn run(name: &str, old: &[u8], new: &[u8]) -> FileDiff {
    run_with(name, old, new, DiffOptions::default())
}

fn run_with(name: &str, old: &[u8], new: &[u8], options: DiffOptions) -> FileDiff {
    let (a, b) = fixture(name, old, new);
    diff_files(a.path(), b.path(), options).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// 把 hunk 压成 `(角色, 正文)`，断言比整段统一 diff 更耐排版变化。
fn view(h: &Hunk) -> Vec<(char, String)> {
    h.lines
        .iter()
        .map(|l| {
            let c = match l.kind {
                LineKind::Context => ' ',
                LineKind::Delete => '-',
                LineKind::Insert => '+',
            };
            (c, String::from_utf8_lossy(&l.text).into_owned())
        })
        .collect()
}

fn lines_of(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\n' || bytes[i] == b'\r' {
            let eol = if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                2
            } else {
                1
            };
            out.push(bytes[start..i].to_vec());
            i += eol;
            start = i;
        } else {
            i += 1;
        }
    }
    if start < bytes.len() {
        out.push(bytes[start..].to_vec());
    }
    out
}

/// 用 hunk 把 `old` 重建为 B 的行文本序列。
///
/// 这是「编辑序列真的对」的独立判据：它只看统一 diff 的行角色与行号，不看内部 Edit。
fn reconstruct(old: &[Vec<u8>], diff: &FileDiff) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut a_pos = 0usize;
    for h in &diff.hunks {
        let insert_at = if h.old_len == 0 {
            h.old_start as usize
        } else {
            (h.old_start - 1) as usize
        };
        assert!(insert_at >= a_pos, "hunk 行号倒退：{insert_at} < {a_pos}");
        out.extend_from_slice(&old[a_pos..insert_at]);
        a_pos = insert_at;
        for line in &h.lines {
            match line.kind {
                LineKind::Context => {
                    assert_eq!(
                        line.text, old[a_pos],
                        "上下文行与旧文件不一致（行号 {}）",
                        a_pos + 1
                    );
                    out.push(line.text.clone());
                    a_pos += 1;
                }
                LineKind::Delete => {
                    assert_eq!(
                        line.text, old[a_pos],
                        "- 行与旧文件不一致（行号 {}）",
                        a_pos + 1
                    );
                    a_pos += 1;
                }
                LineKind::Insert => out.push(line.text.clone()),
            }
        }
        a_pos = insert_at + h.old_len as usize;
    }
    out.extend_from_slice(&old[a_pos..]);
    out
}

#[test]
fn identical_files_have_no_hunks_and_count_lines() {
    let d = run("same", b"a\nb\nc\n", b"a\nb\nc\n");
    assert!(d.identical);
    assert!(!d.eol_only);
    assert!(d.hunks.is_empty());
    assert_eq!((d.old_lines, d.new_lines), (3, 3));
    assert_eq!((d.added, d.removed), (0, 0));
    assert!(d.bytes_read > 0, "相同文件也必须证明自己真的读过");
    assert!(d.unified_bytes("a", "b").is_empty(), "相同的文件不输出任何行");
}

#[test]
fn an_inserted_line_is_one_hunk_with_context() {
    let d = run("insert", b"a\nb\nc\n", b"a\nx\nb\nc\n");
    assert!(!d.identical);
    assert_eq!(d.hunks.len(), 1);
    let h = &d.hunks[0];
    assert_eq!((h.old_start, h.old_len, h.new_start, h.new_len), (1, 3, 1, 4));
    assert_eq!(
        view(h),
        vec![
            (' ', "a".into()),
            ('+', "x".into()),
            (' ', "b".into()),
            (' ', "c".into()),
        ]
    );
    assert_eq!((d.added, d.removed), (1, 0));

    let u = String::from_utf8(d.unified_bytes("old.txt", "new.txt")).unwrap();
    assert_eq!(
        u,
        "--- old.txt\n+++ new.txt\n@@ -1,3 +1,4 @@\n a\n+x\n b\n c\n"
    );
}

#[test]
fn a_deleted_line_is_one_hunk() {
    let d = run("delete", b"a\nb\nc\n", b"a\nc\n");
    assert_eq!(d.hunks.len(), 1);
    let h = &d.hunks[0];
    assert_eq!((h.old_start, h.old_len, h.new_start, h.new_len), (1, 3, 1, 2));
    assert_eq!(
        view(h),
        vec![(' ', "a".into()), ('-', "b".into()), (' ', "c".into())]
    );
    assert_eq!((d.added, d.removed), (0, 1));
}

#[test]
fn a_replaced_line_shows_minus_then_plus() {
    let d = run("replace", b"a\nb\nc\n", b"a\nB\nc\n");
    assert_eq!(d.hunks.len(), 1);
    let h = &d.hunks[0];
    assert_eq!((h.old_len, h.new_len), (3, 3));
    assert_eq!(
        view(h),
        vec![
            (' ', "a".into()),
            ('-', "b".into()),
            ('+', "B".into()),
            (' ', "c".into()),
        ]
    );
    assert_eq!((d.added, d.removed), (1, 1));
}

#[test]
fn far_apart_changes_become_two_hunks() {
    let mut old = Vec::new();
    for i in 0..12 {
        old.extend_from_slice(format!("line{i}\n").as_bytes());
    }
    let new = String::from_utf8(old.clone())
        .unwrap()
        .replace("line1\n", "LINE1\n")
        .replace("line10\n", "LINE10\n");
    let d = run_with(
        "two-hunks",
        &old,
        new.as_bytes(),
        DiffOptions {
            context: 1,
            ..DiffOptions::default()
        },
    );
    assert_eq!(d.hunks.len(), 2, "相隔 7 行、上下文 1 行 → 两个 hunk");
    assert_eq!((d.added, d.removed), (2, 2));
}

#[test]
fn nearby_changes_share_one_hunk() {
    let old = b"0\n1\n2\n3\n4\n5\n6\n7\n8\n";
    let new = b"0\n1\nX\n3\n4\n5\nY\n7\n8\n";
    let d = run_with(
        "one-hunk",
        old,
        new,
        DiffOptions {
            context: 3,
            ..DiffOptions::default()
        },
    );
    assert_eq!(d.hunks.len(), 1, "相隔 3 行、上下文 3 行 → 合成一个");
    assert_eq!((d.added, d.removed), (2, 2));
}

#[test]
fn the_context_is_clamped_at_the_file_boundaries() {
    let d = run("edges", b"a\nb\n", b"a\nX\nb\n");
    let h = &d.hunks[0];
    assert_eq!((h.old_start, h.old_len, h.new_start, h.new_len), (1, 2, 1, 3));
}

#[test]
fn a_missing_trailing_newline_is_marked() {
    let d = run("no-newline", b"a", b"a\n");
    assert_eq!(d.hunks.len(), 1);
    let h = &d.hunks[0];
    assert_eq!(
        view(h),
        vec![('-', "a".into()), ('+', "a".into())],
        "最后一行有没有行尾必须参与比较"
    );
    assert!(h.lines[0].no_newline, "- 行来自没有行尾的旧文件");
    assert!(!h.lines[1].no_newline, "+ 行来自有行尾的新文件");
    let u = String::from_utf8(d.unified_bytes("a", "b")).unwrap();
    assert!(
        u.contains("-a\n\\ No newline at end of file\n+a\n"),
        "{u}"
    );
}

#[test]
fn eol_style_alone_is_reported_as_eol_only() {
    let d = run("eol-only", b"a\r\nb\r\n", b"a\nb\n");
    assert!(d.identical, "行尾风格不参与行比较");
    assert!(d.eol_only, "字节确实不同，必须如实标出来");
    assert!(d.hunks.is_empty(), "不能输出看起来一模一样的 -/+ 对");
}

#[test]
fn crlf_and_lf_lines_compare_equal() {
    let d = run("mixed-eol", b"a\r\nb\r\nc\r\n", b"a\nB\nc\n");
    assert!(!d.identical);
    assert_eq!(
        view(&d.hunks[0]),
        vec![
            (' ', "a".into()),
            ('-', "b".into()),
            ('+', "B".into()),
            (' ', "c".into()),
        ]
    );
}

#[test]
fn invalid_utf8_survives_in_bytes_and_is_lossy_in_text() {
    let old = [0xFFu8, b'\n'];
    let new = [0xFEu8, b'\n'];
    let d = run("invalid-utf8", &old, &new);
    let bytes = d.unified_bytes("a", "b");
    assert!(bytes.windows(2).any(|w| w == [b'-', 0xFF]), "原始字节必须保留");
    assert!(bytes.windows(2).any(|w| w == [b'+', 0xFE]));
    let text = d.unified_lossy("a", "b");
    assert!(text.contains('\u{FFFD}'), "{text}");
}

#[test]
fn empty_to_nonempty_uses_the_unified_zero_range_form() {
    let d = run("empty-new", b"", b"x\ny\n");
    assert_eq!((d.old_lines, d.new_lines), (0, 2));
    assert_eq!(d.hunks.len(), 1);
    let h = &d.hunks[0];
    assert_eq!((h.old_start, h.old_len, h.new_start, h.new_len), (0, 0, 1, 2));
    let u = String::from_utf8(d.unified_bytes("a", "b")).unwrap();
    assert!(u.contains("@@ -0,0 +1,2 @@"), "{u}");
    assert_eq!(reconstruct(&[], &d), lines_of(b"x\ny\n"));
}

#[test]
fn nonempty_to_empty_deletes_everything() {
    let d = run("empty-old", b"x\ny\n", b"");
    assert_eq!((d.old_lines, d.new_lines), (2, 0));
    assert_eq!(d.hunks.len(), 1);
    assert_eq!(d.removed, 2);
    let h = &d.hunks[0];
    assert_eq!((h.old_start, h.old_len, h.new_start, h.new_len), (1, 2, 0, 0));
    assert_eq!(reconstruct(&lines_of(b"x\ny\n"), &d), Vec::<Vec<u8>>::new());
}

#[test]
fn hunk_lines_reconstruct_the_new_file() {
    let old = b"alpha\nbeta\ngamma\ndelta\nepsilon\nzeta\neta\ntheta\n";
    let new = b"alpha\nBETA\ngamma\ndelta\nepsilon\nzeta\nETA\ntheta\niota\n";
    let d = run("reconstruct", old, new);
    assert_eq!(reconstruct(&lines_of(old), &d), lines_of(new));
}

#[test]
fn greedy_edits_reconstruct_b_for_random_inputs() {
    // 小字母表 + 短文档 = 大量重复行，正是贪心最容易走偏的形状。
    let alphabet = ["a", "b", "c", "d", ""];
    let mut rng = Rng::new(0x2b1d_0000_0000_0001);
    for case in 0..120 {
        let n = rng.below(18) as usize;
        let m = rng.below(18) as usize;
        let mut a = Vec::with_capacity(n);
        let mut b = Vec::with_capacity(m);
        for _ in 0..n {
            a.push(alphabet[rng.below(alphabet.len() as u64) as usize]);
        }
        for _ in 0..m {
            b.push(alphabet[rng.below(alphabet.len() as u64) as usize]);
        }
        let mut old = Vec::new();
        for line in &a {
            old.extend_from_slice(line.as_bytes());
            old.push(b'\n');
        }
        let mut new = Vec::new();
        for line in &b {
            new.extend_from_slice(line.as_bytes());
            new.push(b'\n');
        }
        let d = run(&format!("random-{case}"), &old, &new);
        let got = reconstruct(&lines_of(&old), &d);
        let want = lines_of(&new);
        assert_eq!(got, want, "case {case}: a={a:?} b={b:?}\n{}", d.unified_lossy("a", "b"));
    }
}

#[test]
fn a_change_inside_duplicate_lines_stays_one_hunk() {
    // 这是 `s1g.bin` 的缩小版：每一行都相同，只改中间一行。前瞻贪心会命中
    // 后面的同文行（代价 1）而把一处替换拆成两个 hunk；Myers 给出最小编辑。
    let mut old = Vec::new();
    for i in 0..200 {
        if i == 100 {
            old.extend_from_slice(b"OLD\n");
        } else {
            old.extend_from_slice(b"same\n");
        }
    }
    let mut new = old.clone();
    let pos = new
        .windows(4)
        .position(|w| w == b"OLD\n")
        .expect("构造的样本里一定有 OLD");
    new.splice(pos..pos + 4, b"NEW\n".iter().copied());
    let d = run("duplicates", &old, &new);
    assert_eq!(d.hunks.len(), 1, "一个替换必须落在一个 hunk 里");
    assert_eq!(
        view(&d.hunks[0]),
        vec![
            (' ', "same".into()),
            (' ', "same".into()),
            (' ', "same".into()),
            ('-', "OLD".into()),
            ('+', "NEW".into()),
            (' ', "same".into()),
            (' ', "same".into()),
            (' ', "same".into()),
        ]
    );
    assert_eq!(reconstruct(&lines_of(&old), &d), lines_of(&new));
}

#[test]
fn the_output_cap_keeps_only_complete_hunks() {
    let old = b"0\n1\n2\n3\n4\n5\n6\n7\n8\n9\n";
    let new = b"X\n1\n2\n3\n4\n5\n6\n7\nY\n9\n";
    let d = run_with(
        "cap",
        old,
        new,
        DiffOptions {
            context: 0,
            max_output_lines: 2,
            ..DiffOptions::default()
        },
    );
    assert!(d.truncated, "两个 2 行 hunk 在 2 行上限下只能留一个");
    assert_eq!(d.omitted_hunks, 1);
    assert_eq!(d.hunks.len(), 1, "留下来的那个 hunk 必须是完整的");
    assert_eq!(view(&d.hunks[0]), vec![('-', "0".into()), ('+', "X".into())]);
}

#[test]
fn too_many_lines_degrades_instead_of_lying() {
    let old = b"0\n1\n2\n3\n4\n5\n6\n7\n8\n9\n";
    let new = b"A\nB\nC\nD\nE\nF\nG\nH\nI\nJ\n";
    let d = run_with(
        "degraded",
        old,
        new,
        DiffOptions {
            max_table_lines: 3,
            ..DiffOptions::default()
        },
    );
    assert!(d.degraded, "超过行表上界必须降级并如实报出");
    assert!(!d.identical);
    assert!(d.hunks.is_empty(), "降级时不假装有逐行结果");
    assert_eq!((d.added, d.removed), (10, 10), "行数统计仍然要准");
    assert_eq!((d.old_lines, d.new_lines), (10, 10));
}

#[test]
fn table_and_read_counters_are_reported() {
    let d = run("counters", b"a\nb\nc\n", b"a\nB\nc\n");
    assert!(d.bytes_read > 0);
    assert!(d.table_bytes > 0, "这一行改动只有中间一行，但行表必须存在");
}
