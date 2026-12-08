//! **F1-1**：文件树遵守 `.gitignore`。
//!
//! 这一组测试钉的是三件事，缺一件都会被别的实现偷工：
//!
//! 1. **判据真的生效**：被排除的条目不在 `rows` 里，关掉开关又回来；
//! 2. **规则是逐级合并的**：子目录的 `.gitignore` 叠在父目录之上（否定规则能救回来），
//!    而父级的规则**不会被重读**；
//! 3. **铁律 2 没被破坏**：读一层仍然是**一次** `read_dir`，`.gitignore` 是**零或一次**
//!    额外读取，且它的存在性来自同一次 `read_dir`（不额外 stat）。
//!
//! 这些断言在 F1-1 之前的代码上会红：那时 `read_layer` 只过滤点开头的隐藏项，
//! `ignored/` 一定出现在行里。

use super::tests::FakeFs;
use super::*;

fn row_names(tree: &Tree) -> Vec<String> {
    tree.rows(usize::MAX)
        .into_iter()
        .map(|row| row.name)
        .collect()
}

fn child_names(tree: &Tree) -> Vec<String> {
    let mut names: Vec<String> = tree
        .rows(usize::MAX)
        .into_iter()
        .filter(|row| row.depth > 0)
        .map(|row| row.name)
        .collect();
    names.sort();
    names
}

#[test]
fn ignored_entries_are_hidden_by_the_root_gitignore() {
    let fs = FakeFs::default()
        .with(
            "root",
            &[("ignored", true), ("visible.txt", false), ("build", true)],
        )
        .with_gitignore("root", "ignored/\nbuild/\n");
    let mut tree = Tree::new(PathBuf::from("root"));
    tree.set_respect_gitignore(true);
    tree.open(&fs);
    let names = row_names(&tree);
    assert!(
        names.iter().any(|n| n == "visible.txt"),
        "没被忽略的文件必须还在：{names:?}"
    );
    assert!(
        !names.iter().any(|n| n == "ignored"),
        "被 `ignored/` 排除的目录不该出现：{names:?}"
    );
    assert!(
        !names.iter().any(|n| n == "build"),
        "第二条规则同样生效：{names:?}"
    );
    assert_eq!(
        fs.cfg_reads.get(),
        1,
        "根这一层有两个规则文件？只有一份 .gitignore，应当只读一次"
    );
}

#[test]
fn gitignore_off_lists_everything_again() {
    let fs = FakeFs::default()
        .with("root", &[("ignored", true), ("visible.txt", false)])
        .with_gitignore("root", "ignored/\n");
    let mut tree = Tree::new(PathBuf::from("root"));
    tree.set_respect_gitignore(false);
    assert!(!tree.respect_gitignore(), "开关是每棵树的一份快照");
    tree.open(&fs);
    let names = row_names(&tree);
    assert!(
        names.iter().any(|n| n == "ignored"),
        "关掉 `tree.respect_gitignore` 之后连被忽略的目录也能看到：{names:?}"
    );
    assert_eq!(
        fs.cfg_reads.get(),
        0,
        "关掉开关时一个 .gitignore 都不该读（不是读了不用）"
    );
}

#[test]
fn nested_gitignore_reincludes_without_rereading_ancestors() {
    let fs = FakeFs::default()
        .with("root", &[("sub", true), ("a.log", false)])
        .with_gitignore("root", "*.log\n")
        .with(
            "root/sub",
            &[
                ("keep.log", false),
                ("drop.log", false),
                ("note.txt", false),
            ],
        )
        .with_gitignore("root/sub", "!keep.log\n");
    let mut tree = Tree::new(PathBuf::from("root"));
    tree.set_respect_gitignore(true);
    tree.open(&fs);
    // 根这一层：`a.log` 被 `*.log` 拿走，只剩 `sub`。
    assert_eq!(child_names(&tree), vec!["sub".to_string()], "根层只该剩 sub");
    assert_eq!(fs.cfg_reads.get(), 1, "根层只读了自己的 .gitignore");

    // 生产路径里 `app::tree_click` 先 `intern` 再 `toggle`（节点号是登记出来的）。
    let sub = tree.intern(PathBuf::from("root/sub"), "sub".to_string(), 1);
    assert!(tree.toggle(sub, &fs), "sub 应当能展开");

    let names = child_names(&tree);
    assert!(
        names.contains(&"keep.log".to_string()),
        "子目录的否定规则必须把 keep.log 救回来：{names:?}"
    );
    assert!(
        !names.contains(&"drop.log".to_string()),
        "父级的 `*.log` 在子目录里继续生效：{names:?}"
    );
    assert!(
        names.contains(&"note.txt".to_string()),
        "没有任何规则提到 note.txt：{names:?}"
    );
    assert_eq!(
        fs.cfg_reads.get(),
        2,
        "展开子目录只该多读它自己那一份 .gitignore（父级规则是继承来的，不重读）"
    );
}

#[test]
fn a_directory_without_a_gitignore_reads_no_config_file() {
    let fs = FakeFs::default().with("root", &[("sub", true), ("a.txt", false)]);
    let mut tree = Tree::new(PathBuf::from("root"));
    tree.set_respect_gitignore(true);
    tree.open(&fs);
    assert_eq!(
        fs.cfg_reads.get(),
        0,
        "目录里没有 .gitignore 时不该有任何配置文件读取"
    );
}

#[test]
fn the_gitignore_file_itself_stays_hidden_by_the_dot_rule() {
    // 与 `hidden_tests` 里的那条同一件事的另一半：`.gitignore` 是点开头的文件，
    // 所以它**不显示**（无论 `tree.respect_gitignore` 是开是关）。
    let fs = FakeFs::default()
        .with("root", &[("visible.txt", false)])
        .with_gitignore("root", "nothing-here\n");
    for respect in [true, false] {
        let mut tree = Tree::new(PathBuf::from("root"));
        tree.set_respect_gitignore(respect);
        tree.open(&fs);
        let names = row_names(&tree);
        assert!(
            !names.iter().any(|n| n == ".gitignore"),
            "点开头的配置文件名不该出现在树里（respect={respect}）：{names:?}"
        );
    }
}

/// **铁律 2 的回归**：带上 `.gitignore` 之后，展开一层仍然是「一次 `read_dir`
/// + 至多一次配置读取」。
///
/// 用 `RealFs` 真读一个目录：`FS_READS` / `CFG_READS` 两个计数器都只有真实实现
/// 才会加，于是这条断言量的就是生产路径。
#[test]
fn expanding_a_directory_with_a_gitignore_still_reads_one_directory() {
    let _guard = real_fs_lock();
    let dir = projectdocs_testutil::TempDir::new("shell/filetree", "gitignore-count");
    dir.write(".gitignore", b"*.tmp\n");
    dir.write("keep.txt", b"k");
    dir.write("drop.tmp", b"d");

    let mut tree = Tree::new(dir.path().to_path_buf());
    tree.set_respect_gitignore(true);
    let fs_before = fs_reads();
    let cfg_before = cfg_reads();
    tree.open(&RealFs);
    assert_eq!(fs_reads() - fs_before, 1, "展开根只允许一次 read_dir");
    assert_eq!(cfg_reads() - cfg_before, 1, "根里有一份 .gitignore：读一次");
    let names = row_names(&tree);
    assert!(
        names.iter().any(|n| n == "keep.txt"),
        "未被忽略的文件要在：{names:?}"
    );
    assert!(
        !names.iter().any(|n| n == "drop.tmp"),
        "被 `*.tmp` 排除的文件不该出现：{names:?}"
    );
}
