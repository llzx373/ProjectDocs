//! 最近文件的验收测试：工作区隔离、上限淘汰、损坏容错、已删除条目、零配置三条边界。
//!
//! # 这一层测的边界
//!
//! - **测**「两个不同目录的最近文件互不干扰」「超过上限怎么裁」「被截断的文件
//!   读出来是什么」「已经不存在的条目怎么办」「第一次运行 / 无配置 / 只有一个
//!   文件」这三条 NFR-3.1 的边界；
//! - **不测**「`recent_dir()` 到底落在哪个盘」（那由环境变量决定，环境相关）。
//!
//! # 为什么所有断言都走显式的 `dir` 参数
//!
//! 与 `recovery/tests.rs` 同一条纪律：`recent_dir()` 读 `%LOCALAPPDATA%`，而
//! **改自己的进程环境**在并行测试里是雷区（P5 的教训：「断言外部可变状态」必然
//! flaky）。所以生产函数都长成 `load(dir, ws)` / `write(dir, ws, list)`，公开的
//! 包装里才用 `recent_dir()`。测试因此**一次都不碰环境变量**，每个测试用自己的
//! `.pdc-tmp/recent/<name>/` —— 也**不会**在用户的真实 `%LOCALAPPDATA%` 里留下垃圾。

use super::*;
use projectdocs_testutil::process_dir;
use std::path::{Path, PathBuf};

/// 一个测试专用的存储目录（`Drop` 时整个删掉）。
struct Dir {
    path: PathBuf,
}

impl Dir {
    fn new(name: &str) -> Self {
        let path = process_dir("recent").join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    /// 建一个子目录并返回它的路径（工作区隔离测试要用「父/子」两层）。
    fn subdir(&self, rel: &str) -> PathBuf {
        let p = self.path.join(rel);
        std::fs::create_dir_all(&p).unwrap();
        p
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// 一个**存在的**文件（让 `prune_missing` 留下它）。
fn real_file(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&p, b"x").unwrap();
    p
}

// ── 「工作区」的定义 ──────────────────────────────────────────────────────

#[test]
fn workspace_is_the_file_parent_when_there_is_no_tree() {
    // NFR-3.1 的关键情形：用户只 `editor a.txt` 打开一个文件，没按过 Ctrl+B。
    let cwd = Path::new(r"C:\elsewhere");
    let ws = workspace_of(Some(Path::new(r"F:\proj\src\a.txt")), None, cwd);
    assert_eq!(ws, PathBuf::from(r"F:\proj\src"));
    assert_ne!(ws, cwd.to_path_buf(), "不能退回 cwd —— 那会串工作区");
}

#[test]
fn the_tree_root_wins_over_the_file_parent() {
    // 方案 (a)：用户按过 Ctrl+B 时，树根是他**显式**说过的「这个项目在这里」。
    let ws = workspace_of(
        Some(Path::new(r"F:\proj\src\deep\a.txt")),
        Some(Path::new(r"F:\proj")),
        Path::new(r"C:\elsewhere"),
    );
    assert_eq!(ws, PathBuf::from(r"F:\proj"));
}

#[test]
fn the_tree_root_and_the_file_parent_agree_in_the_only_case_that_matters() {
    // 这是模块文档里「(a) 与 (b) 在本批次实际上给出同一个值」的可执行版本：
    // 生产路径上树根 = `workspace_root_for_tree` = 当前文档的父目录。
    let file = Path::new(r"F:\proj\src\a.txt");
    let tree = Path::new(r"F:\proj\src");
    assert_eq!(workspace_of(Some(file), Some(tree), Path::new("C:")),
               workspace_of(Some(file), None, Path::new("C:")));
}

#[test]
fn an_untitled_document_falls_back_to_the_working_directory() {
    // 双击启动、没有文件、也没有树：与 `workspace_root_for_tree` 的最后一条回退相同。
    let cwd = Path::new(r"F:\proj");
    assert_eq!(workspace_of(None, None, cwd), cwd.to_path_buf());
    // 空路径的树根不算数（`Tree::new("")` 不该把所有人塞进同一个工作区）。
    assert_eq!(workspace_of(Some(Path::new(r"F:\p\a.txt")), Some(Path::new("")), cwd),
               PathBuf::from(r"F:\p"));
}

#[test]
fn the_workspace_key_ignores_case_but_not_directory() {
    // 与 `recovery::path_hash` 同一条：Windows 大小写不敏感。
    assert_eq!(workspace_key(Path::new(r"F:\Proj")), workspace_key(Path::new("f:\\proj")));
    assert_ne!(workspace_key(Path::new(r"F:\Proj")), workspace_key(Path::new(r"F:\Proj2")));
    // 文件名可辨（用户手动清理时要认得出这是谁的）。
    let n = file_name(Path::new(r"F:\Proj"));
    assert!(n.starts_with("w-"), "{n}");
    assert!(n.ends_with(".txt"), "{n}");
}

// ── 按工作区隔离 ─────────────────────────────────────────────────────────

#[test]
fn two_directories_do_not_see_each_other() {
    // 验收要求：「两个不同目录的最近文件互不干扰」。
    let store = Dir::new("isolation");
    let a = Dir::new("isolation-a");
    let b = Dir::new("isolation-b");
    let fa = real_file(a.path(), "a.txt");
    let fb = real_file(b.path(), "b.txt");

    let mut la = List::empty();
    assert!(la.touch(&fa));
    write(&store.path, a.path(), &la).unwrap();
    let mut lb = List::empty();
    assert!(lb.touch(&fb));
    write(&store.path, b.path(), &lb).unwrap();

    let ra = load(&store.path, a.path()).unwrap();
    let rb = load(&store.path, b.path()).unwrap();
    assert_eq!(ra.entries(), std::slice::from_ref(&fa), "A 只该看到 A 的文件");
    assert_eq!(rb.entries(), std::slice::from_ref(&fb), "B 只该看到 B 的文件");
    // 两个工作区落在**两个文件**里（不是一个共享文件 —— 那会让并发写互相覆盖）。
    assert_ne!(file_name(a.path()), file_name(b.path()));
}

#[test]
fn a_parent_and_a_child_directory_are_different_workspaces() {
    // 刻意的边界：本模块**不**做「向上合并」。一个父目录与它的子目录是两个工作区
    // ——「把整个盘符下的文件混在一起」比「看不到隔壁目录的最近文件」坏得多。
    let store = Dir::new("parent-child");
    let root = Dir::new("parent-child-root");
    let child = root.subdir("src");
    assert_ne!(file_name(root.path()), file_name(&child));
    let f = real_file(&child, "c.txt");
    let mut l = List::empty();
    l.touch(&f);
    write(&store.path, &child, &l).unwrap();
    assert!(load(&store.path, root.path()).is_none(), "父目录不该看到子目录的列表");
}

// ── 上限与淘汰 ───────────────────────────────────────────────────────────

#[test]
fn touching_more_than_the_limit_keeps_the_newest() {
    let store = Dir::new("limit");
    let ws = Dir::new("limit-ws");
    let mut l = List::empty();
    for i in 0..(MAX_ENTRIES + 5) {
        let p = real_file(ws.path(), &format!("f{i}.txt"));
        assert!(l.touch(&p), "第一次触碰必须返回 true");
    }
    assert_eq!(l.len(), MAX_ENTRIES, "超过上限必须裁到上限");
    // 第一条第最新（最后一个触碰的），最早的那 5 条已经出局。
    assert_eq!(l.get(0), Some(real_file(ws.path(), &format!("f{}.txt", MAX_ENTRIES + 4)).as_path()));
    let earliest = real_file(ws.path(), "f0.txt");
    assert!(!l.entries().contains(&earliest), "最久没碰的必须被淘汰");

    // 写盘 + 读回之后仍然是 30 条（文件不会无限增长）。
    write(&store.path, ws.path(), &l).unwrap();
    let back = load(&store.path, ws.path()).unwrap();
    assert_eq!(back.len(), MAX_ENTRIES);
    assert_eq!(back.entries(), l.entries());
}

#[test]
fn an_oversized_file_is_truncated_at_read_time() {
    // 文件被别的版本/手动追加到超过上限时，读出来的也只能是 MAX_ENTRIES 条。
    let mut text = String::new();
    for i in 0..(MAX_ENTRIES * 2) {
        text.push_str(&format!("F:\\some\\proj\\f{i}.txt\n"));
    }
    assert_eq!(parse(&text).len(), MAX_ENTRIES);
    // 而且留下的是**最前面**（最新）的那些。
    assert_eq!(parse(&text).get(0), Some(Path::new(r"F:\some\proj\f0.txt")));
}

#[test]
fn touching_an_existing_entry_only_moves_it() {
    let ws = Dir::new("touch-move");
    let a = real_file(ws.path(), "a.txt");
    let b = real_file(ws.path(), "b.txt");
    let mut l = List::empty();
    l.touch(&a);
    l.touch(&b);
    assert_eq!(l.entries(), &[b.clone(), a.clone()]);
    assert!(l.touch(&a), "触碰已在列表里的条目要挪位置");
    assert_eq!(l.entries(), &[a.clone(), b.clone()]);
    assert_eq!(l.len(), 2, "不许重复");
    // 已经在第一位：什么都没变（调用方据此不写盘）。
    assert!(!l.touch(&a));
    // 大小写不同的同一路径也不算新条目（Windows 大小写不敏感）。
    let upper = PathBuf::from(a.to_string_lossy().to_uppercase());
    assert!(!l.touch(&upper), "大小写不同是同一个文件");
    assert_eq!(l.len(), 2);
}

#[test]
fn a_relative_path_is_never_recorded() {
    // 相对路径在下一次启动时可能指向另一个文件 —— 那是最近文件最不该给的结果。
    let mut l = List::empty();
    assert!(!l.touch(Path::new(r"src\main.rs")));
    assert!(l.is_empty());
}

// ── 已不存在的条目 ───────────────────────────────────────────────────────

#[test]
fn entries_that_no_longer_exist_are_skipped_at_read_time() {
    let store = Dir::new("missing");
    let ws = Dir::new("missing-ws");
    let kept = real_file(ws.path(), "kept.txt");
    let gone = ws.path().join("gone.txt");
    assert!(!gone.exists());
    let mut l = List::empty();
    // 先把「删掉的」放进去（模拟：上次运行时它还在）。
    l.touch(&gone);
    l.touch(&kept);
    write(&store.path, ws.path(), &l).unwrap();
    let text = std::fs::read_to_string(store.path.join(file_name(ws.path()))).unwrap();
    assert!(text.contains("gone.txt"), "写盘时**保留**已不存在的条目");

    let back = load(&store.path, ws.path()).unwrap();
    assert_eq!(back.entries(), std::slice::from_ref(&kept), "读时跳过已不存在的条目");
    // 而磁盘上那一行还在（「跳过不等于遗忘」）。
    let text2 = std::fs::read_to_string(store.path.join(file_name(ws.path()))).unwrap();
    assert_eq!(text, text2, "读不得改写文件");
}

#[test]
fn pruning_happens_on_read_not_on_every_rank() {
    // 每按一次 `Ctrl+P` 查 30 次 stat 可以接受；每帧查不行。所以判据只在 `load`。
    // 这里用一个「删掉之后再 rank」的序列证明 rank 不碰磁盘：删完之后 rank 仍然
    // 给全部条目（列表是内存里的事实），只有下一次 load 才会少一条。
    let store = Dir::new("prune-once");
    let ws = Dir::new("prune-once-ws");
    let a = real_file(ws.path(), "a.txt");
    let b = real_file(ws.path(), "b.txt");
    let mut l = List::empty();
    l.touch(&a);
    l.touch(&b);
    write(&store.path, ws.path(), &l).unwrap();
    let loaded = load(&store.path, ws.path()).unwrap();
    std::fs::remove_file(&b).unwrap();
    let mut rows = Vec::new();
    loaded.rank(&mut rows);
    assert_eq!(rows, vec![0, 1], "rank 只看内存，不 stat");
    assert_eq!(load(&store.path, ws.path()).unwrap().len(), 1, "下一次 load 才跳过");
}

// ── 损坏容错 ─────────────────────────────────────────────────────────────

#[test]
fn a_truncated_file_yields_the_lines_that_survive() {
    // 文件在写入中途被截断：末行是半个路径。
    let full = "F:\\p\\a.txt\nF:\\p\\b.txt\nF:\\p\\c.txt\n";
    let cut = &full[..full.len() - 6]; // 切掉 "c.txt\n" 的一部分
    assert!(cut.ends_with("c.tx") || cut.ends_with('\\'), "cut={cut:?}");
    let l = parse(cut);
    // "F:\p\c.tx" 仍然是绝对路径，所以它**会**被当成一条 —— 但 `load` 的
    // `prune_missing` 会把它丢掉（那才是真正的判据）。纯解析这一层只保证：
    // 前面的两条一条不少。
    assert!(l.len() >= 2, "截断不该让前面的条目消失：{l:?}");
    assert_eq!(l.get(0), Some(Path::new(r"F:\p\a.txt")));
    assert_eq!(l.get(1), Some(Path::new(r"F:\p\b.txt")));
}

#[test]
fn a_corrupt_file_yields_the_valid_lines_and_drops_the_junk() {
    // 四种坏行，各有一种来源：
    let text = [
        "F:\\p\\good1.txt",       // 好
        "",                       // 空行（截断落在换行上）
        "   ",                    // 纯空白
        "roj\\half.txt",          // 不是绝对路径（前半段被吃了）
        "F:\\p\\bad\u{7}.txt",    // 控制字符（二进制垃圾）
        "F:\\p\\good2.txt\r",     // 行尾多一个 \r —— trim 之后是好的
        "F:\\p\\good3.txt",       // 好
    ]
    .join("\n");
    let l = parse(&text);
    assert_eq!(
        l.entries(),
        &[
            PathBuf::from(r"F:\p\good1.txt"),
            PathBuf::from(r"F:\p\good2.txt"),
            PathBuf::from(r"F:\p\good3.txt"),
        ],
        "坏行丢掉，好行照用"
    );
}

#[test]
fn a_binary_file_does_not_panic_and_yields_no_entry() {
    // 最后一道容错：整个文件是二进制垃圾。`from_utf8_lossy` 之后大部分是替换
    // 字符，而行里含控制字符 → 全丢。关键是**不 panic**、不给出一条乱码路径。
    let bytes: Vec<u8> = (0u8..=255).cycle().take(4096).collect();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let l = parse(&text);
    assert!(l.is_empty(), "二进制垃圾不该变成条目：{l:?}");
    // 一条超长的单行也被丢掉（不让一个坏文件变成一条巨型字符串）。
    let long = format!("F:\\{}", "x".repeat(MAX_LINE_CHARS + 10));
    assert!(parse(&long).is_empty());
}

#[test]
fn a_missing_store_or_workspace_file_is_none_not_an_error() {
    // NFR-3.1 第一条边界的机制层：第一次运行时目录与文件都不存在。
    let store = Dir::new("first-run");
    let ws = Path::new(r"F:\never\seened");
    assert!(load(&store.path, ws).is_none(), "文件不存在 → 空列表，不是错误");
    // 连目录都不存在也一样（用户在装好之后第一次跑，目录还没被建出来）。
    assert!(load(&store.path.join("nope").join("deeper"), ws).is_none());
}

#[test]
fn write_creates_the_directory_and_never_leaves_a_tmp_behind() {
    let store = Dir::new("write-mkdir");
    let target = store.path.join("nested").join("dir");
    let ws = Dir::new("write-mkdir-ws");
    let f = real_file(ws.path(), "a.txt");
    let mut l = List::empty();
    l.touch(&f);
    assert!(write(&target, ws.path(), &l).is_ok());
    assert!(load(&target, ws.path()).is_some());
    let leftovers: Vec<String> = std::fs::read_dir(&target)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "不许留下 tmp：{leftovers:?}");
}

#[test]
fn rewriting_replaces_the_previous_content_completely() {
    // `rename` 的语义：读者看到的是**新全文**，不是新旧混合。
    let store = Dir::new("replace");
    let ws = Dir::new("replace-ws");
    let a = real_file(ws.path(), "a.txt");
    let b = real_file(ws.path(), "b.txt");
    let mut l1 = List::empty();
    l1.touch(&a);
    write(&store.path, ws.path(), &l1).unwrap();
    let mut l2 = List::empty();
    l2.touch(&b);
    write(&store.path, ws.path(), &l2).unwrap();
    let back = load(&store.path, ws.path()).unwrap();
    assert_eq!(back.entries(), std::slice::from_ref(&b), "旧内容必须被整份替换");
}

// ── NFR-3.1 的三条边界（零配置） ─────────────────────────────────────────

#[test]
fn nfr_3_1_first_run_with_one_file_and_no_configuration_works() {
    // 这一条把三条边界合成一个场景，逐条断言「不报错、不崩、不要求先配置」：
    //
    //   ① 第一次运行：存储目录是**新建的**（`Dir::new` 刚建的空目录）
    //   ② 无配置：本模块没有任何配置面 —— 这里一个参数都没多给
    //   ③ 只有一个文件：`editor a.txt`，没有树、没有第二个文件
    let store = Dir::new("nfr31");
    let work = Dir::new("nfr31-work");
    let a = real_file(work.path(), "a.txt");
    // ② 工作区从「这一个文件」算出来 —— 不需要用户声明任何东西。
    let ws = workspace_of(Some(&a), None, Path::new(r"C:\nope"));
    assert_eq!(ws, work.path());
    // ① 第一次运行：此前什么都没有 → 空列表，不是错误。
    assert!(load(&store.path, &ws).is_none());
    let mut list = load(&store.path, &ws).unwrap_or_else(List::empty);
    assert!(list.is_empty());
    // ③ 只有一个文件：记下它。
    assert!(list.touch(&a));
    assert!(write(&store.path, &ws, &list).is_ok(), "写失败也不许打断打开");
    let back = load(&store.path, &ws).unwrap_or_else(List::empty);
    assert_eq!(back.entries(), std::slice::from_ref(&a));
    // 空查询给一条候选，且它就是要打开的那个文件。
    let mut rows = Vec::new();
    back.rank(&mut rows);
    assert_eq!(rows, vec![0]);
    assert_eq!(back.get(0), Some(a.as_path()));
}

#[test]
fn an_empty_list_still_produces_a_usable_quick_open() {
    // 「可以是空的，但不能报错、不能崩溃、不能要求先配置」的另一半：
    // 空列表时 rank / filter / title 各有确定答案。
    let l = List::empty();
    let mut rows = vec![9usize]; // 复用调用方的 Vec：必须被清空
    l.rank(&mut rows);
    assert!(rows.is_empty());
    l.filter("mrs", &mut rows);
    assert!(rows.is_empty());
    assert_eq!(l.to_text(), "", "空列表的文本形式是空字符串");
    // 再去解析它：还是空列表（往返闭合）。
    assert!(parse(&l.to_text()).is_empty());
    // 提示文案在 count=0 时也不该出现（调用方只在非空时用），但它是可构造的。
    assert!(super::title(0).contains("最近文件"));
}

// ── 接进快速打开 ─────────────────────────────────────────────────────────

#[test]
fn filtering_reuses_the_quick_open_scorer_and_keeps_recency_as_the_tiebreak() {
    let ws = Dir::new("filt");
    let main = real_file(ws.path(), "main.rs");
    let mrs = real_file(&ws.subdir("aaa"), "mystery.rs");
    // 文件名与**目录名**都刻意不含 `r` / `s`：模糊匹配是「按顺序出现即算命中」，
    // 而临时目录的 `Users` / `Temp` 里就有这两个字母 —— `rs` 于是会命中任何一条。
    // 这个坑正是 `quickopen::score` 的真实语义（`Ctrl+F` 不这样，但那个不是模糊匹配）。
    let other = real_file(ws.path(), "other.md");
    let mut l = List::empty();
    l.touch(&main);
    l.touch(&mrs);
    l.touch(&other);
    // 顺序：other(最新) main mrs
    let mut rows = Vec::new();
    // ① 唯一命中：`main` 只在 main.rs 里。
    l.filter("main", &mut rows);
    assert_eq!(rows, vec![2], "'main' 只该命中 main.rs");
    // ② 一个都不命中。
    l.filter("zzzz", &mut rows);
    assert!(rows.is_empty());
    // ③ **同分时按条目顺序**（= 最近优先）。用**等长**的文件名造三条同分路径 ——
    //    分数由命中奖励与路径字节数决定，等长的名字让长度惩罚也相等。
    //    若次级键丢了（只按分数排），`sort_unstable_by` 对相等元素不作承诺，
    //    这条断言就会在多次运行之间闪红 —— 那正是它要钉住的东西。
    //    `ab` 在三条上都是「路径首的 a + 它旁边的 b」—— 位置奖励全部落在 `a` 上，
    //    `b` 的奖励与长度惩罚三条也相同。
    let mut tie = List::empty();
    for name in ["ab-aa.txt", "ab-ba.txt", "ab-cc.txt"] {
        tie.touch(&real_file(ws.path(), name));
    }
    let q = crate::quickopen::compile("ab");
    let scores: Vec<i32> = tie
        .entries()
        .iter()
        .map(|p| crate::quickopen::score(&p.to_string_lossy(), &q).unwrap_or(i32::MIN))
        .collect();
    assert!(
        scores.windows(2).all(|w| w[0] == w[1]),
        "前提：三条同分 {scores:?}"
    );
    tie.filter("ab", &mut rows);
    assert_eq!(rows, vec![0, 1, 2], "同分时必须按最近优先：{rows:?}");
    // ④ 空查询（以及只有空白的查询）：全部条目，最近优先，一条不排除。
    l.rank(&mut rows);
    assert_eq!(rows, vec![0, 1, 2]);
    l.filter("   ", &mut rows);
    assert_eq!(rows, vec![0, 1, 2]);
}

#[test]
fn row_text_shows_the_name_first_and_the_full_path_after_it() {
    let p = Path::new(r"F:\proj\src\main.rs");
    let t = row_text(p);
    assert!(t.starts_with("main.rs"), "{t}");
    assert!(t.contains(r"F:\proj\src\main.rs"), "{t}");
    // 文件名取不到时退回完整路径（不许 panic、不许空串）。
    assert_eq!(row_text(Path::new(r"F:\")), format!("F:\\  —  {}", Path::new(r"F:\").display()));
}

// ── 读写往返 ─────────────────────────────────────────────────────────────

// ── 两份列表合并（「读盘 → 合并」而不是「读盘 → 替换」）─────────────────

#[test]
fn merging_keeps_disk_order_and_appends_memory_only_entries() {
    // 这一条对应一个**真实踩到过的缺陷**：`record_recent_file` 第一版在「换工作区」
    // 时用磁盘上的列表**替换**内存里的，于是另一个窗口刚记下的条目被覆盖 ——
    // 表现是「打开过的文件不在最近列表里」，而且完全没有报错。
    let ws = Dir::new("merge");
    let a = real_file(ws.path(), "a.txt");
    let b = real_file(ws.path(), "b.txt");
    let c = real_file(ws.path(), "c.txt");
    let mut disk = List::empty();
    disk.touch(&a);
    disk.touch(&b); // disk: b, a
    let mut mem = List::empty();
    mem.touch(&c); // mem: c（还没写盘的那一条）
    let merged = List::merged(&disk, &mem);
    assert_eq!(
        merged.entries(),
        &[b.clone(), a.clone(), c.clone()],
        "磁盘顺序在前，内存独有的接在后面（不能丢）"
    );
    // 两边都有的条目只出现一次（按磁盘的位置）。
    let mut mem2 = List::empty();
    mem2.touch(&a);
    mem2.touch(&b); // mem2: b, a —— 与磁盘同集合但顺序相反
    assert_eq!(
        List::merged(&disk, &mem2).entries(),
        &[b.clone(), a.clone()],
        "重复条目按磁盘的顺序，不新增"
    );
    // 合并也受上限约束（不会因为合并而超过 30 条）。
    let mut big = List::empty();
    for i in 0..(MAX_ENTRIES + 10) {
        big.touch(&real_file(ws.path(), &format!("m{i}.txt")));
    }
    assert_eq!(List::merged(&big, &mem2).len(), MAX_ENTRIES);
}

#[test]
fn text_round_trip_is_stable() {    let ws = Dir::new("roundtrip");
    let mut l = List::empty();
    for name in ["a.txt", "b b.txt", "c.中文.txt"] {
        l.touch(&real_file(ws.path(), name));
    }
    let text = l.to_text();
    assert_eq!(text.lines().count(), 3, "一行一条");
    assert!(text.ends_with('\n'), "每行都有换行（含最后一条）");
    assert_eq!(parse(&text).entries(), l.entries(), "往返必须闭合");
    // 再写一遍：字节完全一样（幂等 —— 文件不会因为「写两次」而变形）。
    assert_eq!(parse(&text).to_text(), text);
}

#[test]
fn the_recent_limit_is_range_checked() {
    assert_eq!(super::max_entries(), super::MAX_ENTRIES, "缺省仍是 30");
    assert_eq!(super::clamp_max(0), 1);
    assert_eq!(super::clamp_max(1), 1);
    assert_eq!(super::clamp_max(50), 50);
    assert_eq!(super::clamp_max(51), 50);
    assert_eq!(super::clamp_max(usize::MAX), 50);
}