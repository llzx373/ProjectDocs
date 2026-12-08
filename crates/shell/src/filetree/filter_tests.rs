//! **F2-2**：树内过滤的纯逻辑（`filter_rows`）。
//!
//! 三条规则各有一条断言：只匹配已加载的行（函数本身不碰 IO，调用方保证零 `read_dir`）、
//! 命中项连同祖先链保留、大小写不敏感子串；外加两条边界（截断只截命中、空串不过滤）。
//!
//! 旧代码上全红：`filetree` 里没有 `filter_rows`，树的行列表只有一种来源。

use super::*;

fn row(name: &str, depth: u32, is_dir: bool, path: &str) -> TreeRow {
    TreeRow {
        name: name.to_string(),
        depth,
        is_dir,
        expanded: is_dir,
        node: is_dir.then_some(0),
        path: PathBuf::from(path),
        error: None,
    }
}

fn names(rows: &[TreeRow]) -> Vec<String> {
    rows.iter().map(|row| row.name.clone()).collect()
}

fn sample() -> Vec<TreeRow> {
    vec![
        row("root", 0, true, "root"),
        row("docs", 1, true, "root/docs"),
        row("guide.md", 2, false, "root/docs/guide.md"),
        row("notes.md", 2, false, "root/docs/notes.md"),
        row("src", 1, true, "root/src"),
        row("main.rs", 2, false, "root/src/main.rs"),
    ]
}

#[test]
fn a_matching_row_keeps_its_ancestors() {
    let filtered = filter_rows(&sample(), "guide", FILTER_MAX_HITS);
    assert_eq!(
        names(&filtered.rows),
        vec!["root", "docs", "guide.md"],
        "命中行必须带着祖先链一起保留（否则看不出它在哪个目录）"
    );
    assert_eq!(filtered.hits, 1);
    assert!(!filtered.truncated);
}

#[test]
fn matching_is_case_insensitive_and_substring() {
    let filtered = filter_rows(&sample(), "MAIN", FILTER_MAX_HITS);
    assert_eq!(names(&filtered.rows), vec!["root", "src", "main.rs"]);
    // 后缀也算子串。
    let filtered = filter_rows(&sample(), ".md", FILTER_MAX_HITS);
    assert_eq!(
        names(&filtered.rows),
        vec!["root", "docs", "guide.md", "notes.md"]
    );
}

#[test]
fn an_empty_needle_changes_nothing() {
    let filtered = filter_rows(&sample(), "   ", FILTER_MAX_HITS);
    assert_eq!(filtered.rows, sample(), "空串不过滤（原样返回）");
    assert_eq!(filtered.hits, 0);
}

#[test]
fn truncation_counts_hits_not_ancestors_and_drops_their_ancestors() {
    let filtered = filter_rows(&sample(), ".md", 1);
    assert_eq!(
        names(&filtered.rows),
        vec!["root", "docs", "guide.md"],
        "截断之后第二条命中（notes.md）不出现；它的祖先仍因第一条命中而保留"
    );
    assert_eq!(filtered.hits, 1);
    assert!(filtered.truncated, "撞上界必须如实标「截断了」");

    // 全部命中被截掉时不会剩下一棵只有目录的空树。
    let filtered = filter_rows(&sample(), "nothing-matches-this", 10);
    assert!(filtered.rows.is_empty());
    assert_eq!(filtered.hits, 0);
}

#[test]
fn filters_across_two_roots_keep_each_root_row() {
    let rows = vec![
        row("A", 0, true, "A"),
        row("a.md", 1, false, "A/a.md"),
        row("B", 0, true, "B"),
        row("b.md", 1, false, "B/b.md"),
    ];
    let filtered = filter_rows(&rows, ".md", FILTER_MAX_HITS);
    assert_eq!(names(&filtered.rows), vec!["A", "a.md", "B", "b.md"]);
    assert_eq!(filtered.hits, 2);
}
