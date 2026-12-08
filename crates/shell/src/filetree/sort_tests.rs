//! **F2-3**：已读层排序（`sort_entries_with`）。
//!
//! 四条：升序（缺省，行为与 F2-3 之前逐字节相同）、降序、目录优先可关、
//! 同名不同大小写仍确定性。纯内核收参数，所以不碰进程级的开关（并行测试安全）。

use super::*;

fn entries(raw: &[(&str, bool)]) -> Vec<Entry> {
    raw.iter()
        .map(|(name, is_dir)| Entry::plain((*name).to_string(), *is_dir, PathBuf::from(name)))
        .collect()
}

fn names(list: &[Entry]) -> Vec<&str> {
    list.iter().map(|entry| entry.name.as_str()).collect()
}

#[test]
fn ascending_keeps_directories_first_and_folds_case() {
    let mut list = entries(&[
        ("zeta.md", false),
        ("src", true),
        ("Alpha.txt", false),
        ("crates", true),
    ]);
    sort_entries_with(&mut list, SortOrder::NameAsc, true);
    assert_eq!(names(&list), vec!["crates", "src", "Alpha.txt", "zeta.md"]);
}

#[test]
fn descending_reverses_names_but_still_puts_directories_first() {
    let mut list = entries(&[
        ("zeta.md", false),
        ("src", true),
        ("Alpha.txt", false),
        ("crates", true),
    ]);
    sort_entries_with(&mut list, SortOrder::NameDesc, true);
    assert_eq!(
        names(&list),
        vec!["src", "crates", "zeta.md", "Alpha.txt"],
        "目录之间、文件之间各自倒序；目录仍整体在前"
    );
}

#[test]
fn turning_dirs_first_off_mixes_names_by_pure_order() {
    let mut list = entries(&[("src", true), ("Alpha.txt", false), ("beta.md", false)]);
    sort_entries_with(&mut list, SortOrder::NameAsc, false);
    assert_eq!(
        names(&list),
        vec!["Alpha.txt", "beta.md", "src"],
        "关掉「目录优先」之后按名字混排"
    );
}

#[test]
fn equal_folded_names_stay_deterministic() {
    let mut list = entries(&[("a", false), ("A", false)]);
    sort_entries_with(&mut list, SortOrder::NameAsc, true);
    let first = names(&list);
    let mut again = entries(&[("a", false), ("A", false)]);
    sort_entries_with(&mut again, SortOrder::NameAsc, true);
    assert_eq!(first, names(&again), "同一次比较两次给出同一顺序");
    assert_eq!(first, vec!["A", "a"], "兜底按原名逐字节（大写在前）");
}
