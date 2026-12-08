//! **F1-5**：在树里定位（`Tree::reveal`）。
//!
//! 这一组测试钉三件事：
//!
//! 1. **只展开祖先链**：目标文件的每一层祖先各读一次，兄弟目录一个都不读；
//! 2. **找不到时说清楚**：路径不在根下 / 某一层没有这个组件，停在那里并给出原因；
//! 3. **有界**：超过 `REVEAL_MAX_DEPTH` 就停（不深扫）；已经展开过的层零次读。
//!
//! 旧代码上全红：`Tree` 里没有 `reveal`，用户只能自己一层层点开去找。

use super::tests::FakeFs;
use super::*;

/// 造一棵 `root/a/b/file.txt` 的树（全部未展开）。
fn deep_fs() -> FakeFs {
    FakeFs::default()
        .with("root", &[("a", true), ("other", true), ("readme.md", false)])
        .with("root/a", &[("b", true), ("a-only.txt", false)])
        .with("root/a/b", &[("file.txt", false), ("b-only.txt", false)])
        .with("root/other", &[("x.txt", false)])
}

#[test]
fn row_index_of_agrees_with_rows_and_reports_missing_paths() {
    // **F2-1**：`row_index_of` 必须与 `rows()` 的行序逐条一致 —— 它是「按路径找回
    // 行号」的唯一实现，错一位就等于选中了隔壁那一项。
    let fs = deep_fs();
    let mut tree = Tree::new(PathBuf::from("root"));
    let report = tree.reveal(Path::new("root/a/b/file.txt"), &fs);
    assert_eq!(report.row, Some(4), "根 / a / b / file.txt 之外还有 a-only、b-only");
    let rows = tree.rows(usize::MAX);
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(
            tree.row_index_of(&row.path),
            Some(index),
            "第 {index} 行（{}）按路径找回的位置不对",
            row.name
        );
    }
    assert_eq!(
        tree.row_index_of(Path::new("root/nowhere.txt")),
        None,
        "不在树里的路径必须返回 None（不许退回 0）"
    );
}

#[test]
fn revealing_a_file_expands_only_its_ancestors() {
    let fs = deep_fs();
    let mut tree = Tree::new(PathBuf::from("root"));
    let report = tree.reveal(Path::new("root/a/b/file.txt"), &fs);
    assert_eq!(report.error, None, "{report:?}");
    assert_eq!(report.reads, 3, "根 + a + b：恰好三层，other 不读");
    let row = report.row.expect("必须定位到行");
    let rows = tree.rows(usize::MAX);
    assert_eq!(rows[row].name, "file.txt");
    assert_eq!(rows[row].depth, 3);
    // 兄弟目录 `other` 没有被展开（它的孩子一行都没有）。
    assert!(
        !rows.iter().any(|r| r.name == "x.txt"),
        "定位不许顺带展开兄弟目录：{:?}",
        rows.iter().map(|r| r.name.clone()).collect::<Vec<_>>()
    );
}

#[test]
fn revealing_an_already_expanded_file_reads_nothing() {
    let fs = deep_fs();
    let mut tree = Tree::new(PathBuf::from("root"));
    let first = tree.reveal(Path::new("root/a/b/file.txt"), &fs);
    assert_eq!(first.reads, 3);
    let second = tree.reveal(Path::new("root/a/b/file.txt"), &fs);
    assert_eq!(second.reads, 0, "第二遍零次读（祖先都开着）");
    assert_eq!(second.row, first.row, "行号不变");
}

#[test]
fn revealing_a_path_outside_the_roots_says_so() {
    let fs = deep_fs();
    let mut tree = Tree::new(PathBuf::from("root"));
    let report = tree.reveal(Path::new("elsewhere/a.txt"), &fs);
    assert_eq!(report.row, None);
    assert_eq!(report.reads, 0, "不在根下就一个目录都不读");
    assert_eq!(report.error.as_deref(), Some("不在工作区里"));
}

#[test]
fn revealing_a_missing_component_stops_at_that_level() {
    let fs = deep_fs();
    let mut tree = Tree::new(PathBuf::from("root"));
    let report = tree.reveal(Path::new("root/a/nope/file.txt"), &fs);
    assert_eq!(report.row, None);
    assert_eq!(report.reads, 2, "根与 a：到 a 就没这一个组件了，不再往下读");
    let error = report.error.expect("必须有原因");
    assert!(error.contains("nope"), "原因里要写缺哪一段：{error}");
    assert!(error.contains('a'), "也要写在哪一层缺的：{error}");
}

#[test]
fn a_file_hidden_by_gitignore_cannot_be_revealed() {
    // 被忽略的目录在树里根本不存在，于是「定位」停在上一层 —— 这与「文件不在盘上」
    // 是同一个答案，也正是用户该看到的（树里没有它，不是「展开了却看不见」）。
    let fs = FakeFs::default()
        .with("root", &[("target", true), ("src", true)])
        .with_gitignore("root", "target/\n")
        .with("root/target", &[("junk.txt", false)])
        .with("root/src", &[("main.rs", false)]);
    let mut tree = Tree::new(PathBuf::from("root"));
    tree.set_respect_gitignore(true);
    let report = tree.reveal(Path::new("root/target/junk.txt"), &fs);
    assert_eq!(report.row, None);
    let error = report.error.expect("必须有原因");
    assert!(error.contains("target"), "{error}");
}

#[test]
fn revealing_a_root_row_reads_nothing() {
    let fs = deep_fs();
    let mut tree = Tree::new(PathBuf::from("root"));
    let report = tree.reveal(Path::new("root"), &fs);
    assert_eq!(report.row, Some(0), "根自己就是第 0 行");
    assert_eq!(report.reads, 0, "定位到根本身不读任何目录");
    assert_eq!(report.error, None);
}

#[test]
fn revealing_beyond_the_depth_cap_stops_instead_of_scanning() {
    let mut fs = FakeFs::default();
    let mut path = String::from("root");
    fs = fs.with(&path, &[("d0", true)]);
    for i in 0..(REVEAL_MAX_DEPTH + 5) {
        let child = format!("d{i}");
        let next = format!("{path}/{child}");
        let deeper = format!("d{}", i + 1);
        fs = fs.with(&path, &[(&deeper, true)]);
        path = next;
    }
    let mut tree = Tree::new(PathBuf::from("root"));
    let target = format!("{path}/leaf.txt");
    let report = tree.reveal(Path::new(&target), &fs);
    assert_eq!(report.row, None);
    assert_eq!(report.reads, 0, "超深度时连第一层都不读（先判界，再动作）");
    let error = report.error.expect("必须有原因");
    assert!(error.contains(&REVEAL_MAX_DEPTH.to_string()), "{error}");
}
