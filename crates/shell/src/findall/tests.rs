//! `findall` 的单元测试：分组、虚拟化、截断、导航与来源标记。

use super::*;
use std::time::Instant;

/// 计数器断言要串行，否则并行测试会互相污染（`ROWS_BUILT` 是进程级的）。
static COUNTER: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn hit(line: u64, offset: u64) -> Hit {
    Hit::new(
        line,
        line * 100,
        offset,
        4,
        format!("line {line} preview"),
    )
}

fn results_with(groups: usize, per_group: usize) -> Results {
    let mut r = Results::start(Scope::Document, HARD_MAX_HITS, Instant::now());
    for g in 0..groups {
        r.begin_group(SourceMeta::new(
            format!("file{g}.rs"),
            SourceKind::Saved,
            Some(std::path::PathBuf::from(format!("C:/w/file{g}.rs"))),
        ));
        let hits: Vec<Hit> = (0..per_group).map(|i| hit(i as u64, 0)).collect();
        r.push_batch(&hits);
    }
    r.finish(false);
    r
}

#[test]
fn headers_carry_the_source_tag() {
    let mut r = Results::start(Scope::OpenDocuments, 100, Instant::now());
    r.push_group(
        SourceMeta::new("a.rs", SourceKind::Dirty, None),
        &[hit(0, 0)],
    );
    r.push_group(
        SourceMeta::new("b.rs", SourceKind::External, None),
        &[hit(1, 0)],
    );
    r.push_group(
        SourceMeta::new("无标题", SourceKind::Untitled, None),
        &[hit(2, 0)],
    );
    let rows = r.rows(0, 10, 200);
    let headers: Vec<&str> = rows
        .iter()
        .filter(|row| row.kind() == RowKind::Header)
        .map(Row::text)
        .collect();
    assert_eq!(
        headers,
        vec!["a.rs  (1 处) [未保存]", "b.rs  (1 处) [外部已修改]", "无标题  (1 处) [无标题]"]
    );
}

#[test]
fn the_cap_is_reported_as_truncated() {
    let mut r = Results::start(Scope::Document, 3, Instant::now());
    r.begin_group(SourceMeta::new("a", SourceKind::Saved, None));
    r.push_batch(&[hit(0, 0), hit(1, 0), hit(2, 0), hit(3, 0), hit(4, 0)]);
    assert_eq!(r.len(), 3, "只留上界那么多");
    assert_eq!(r.total(), 5, "找到的总数不受影响");
    assert!(r.is_truncated(), "撞界必须如实标记");
    r.finish(false);
    assert_eq!(r.state(), State::Done);
    // 二次追加也撞界。
    r.push_batch(&[hit(5, 0)]);
    assert!(r.is_truncated());
}

#[test]
fn a_streaming_group_keeps_its_first_row_stable() {
    let mut r = Results::start(Scope::Document, 100, Instant::now());
    r.begin_group(SourceMeta::new("a", SourceKind::Saved, None));
    r.push_batch(&[hit(0, 0)]);
    r.push_batch(&[hit(1, 0), hit(2, 0)]);
    r.begin_group(SourceMeta::new("b", SourceKind::Saved, None));
    r.push_batch(&[hit(3, 0)]);
    assert_eq!(r.row_count(), 6, "两个组头 + 四处命中");
    let rows = r.rows(3, 10, 80);
    assert_eq!(rows[0].kind(), RowKind::Hit);
    assert_eq!(rows[0].text(), "  行 3: line 2 preview");
    assert_eq!(rows[1].kind(), RowKind::Header);
    assert!(rows[1].text().starts_with("b  (1 处)"));
    assert_eq!(rows[2].text(), "  行 4: line 3 preview");
}

#[test]
fn rows_only_touches_the_visible_slice() {
    let _guard = COUNTER.lock().unwrap_or_else(|e| e.into_inner());
    let r = results_with(10, 500);
    assert_eq!(r.row_count(), 10 * 501);
    let before = rows_built();
    let rows = r.rows(100, 30, 80);
    let delta = rows_built() - before;
    assert_eq!(rows.len(), 30);
    assert_eq!(rows[0].index(), 100);
    assert_eq!(rows[29].index(), 129);
    assert_eq!(delta, 30, "5000 条只该格式化一屏 30 行，实测 {delta}");
}

#[test]
fn navigation_skips_group_headers() {
    let r = results_with(2, 2);
    // 行 0 = 组头、1/2 = 命中、3 = 第二个组头、4/5 = 命中。
    assert!(r.navigation(0).is_none(), "组头不可跳转");
    assert_eq!(r.navigation(1).unwrap().line, 0);
    assert_eq!(r.navigation(2).unwrap().line, 1);
    assert!(r.navigation(3).is_none());
    assert_eq!(r.navigation(4).unwrap().line, 0);
    assert!(r.navigation(6).is_none());
}

#[test]
fn selection_is_absolute_and_clamped() {
    let mut r = Results::start(Scope::Document, 10, Instant::now());
    r.begin_group(SourceMeta::new("a", SourceKind::Saved, None));
    // 第 3 行（0 基 2），行首 200，行内偏移 4，长 3。
    r.push_batch(&[Hit::new(2, 200, 4, 3, "x")]);
    let nav = r.navigation(1).expect("命中行");
    assert_eq!(nav.selection(10), (204, 207));
    assert_eq!(nav.selection(5), (204, 205), "夹到行尾");
}

#[test]
fn ranges_for_only_returns_the_matching_source() {
    let mut r = Results::start(Scope::Document, 10, Instant::now());
    r.push_group(SourceMeta::new("a", SourceKind::Saved, None), &[
        Hit::new(0, 0, 1, 2, "x"),
        Hit::new(0, 0, 5, 2, "y"),
    ]);
    r.push_group(
        SourceMeta::new("b", SourceKind::Saved, Some(std::path::PathBuf::from("b"))),
        &[Hit::new(0, 10, 1, 2, "z")],
    );
    assert_eq!(r.ranges_for(None), vec![(1, 3), (5, 7)]);
    assert_eq!(
        r.ranges_for(Some(std::path::Path::new("b"))),
        vec![(11, 13)]
    );
    assert!(r.ranges_for(Some(std::path::Path::new("nope"))).is_empty());
}

#[test]
fn scope_cycles_through_all_three() {
    assert_eq!(Scope::Document.next(), Scope::OpenDocuments);
    assert_eq!(Scope::OpenDocuments.next(), Scope::Workspace);
    assert_eq!(Scope::Workspace.next(), Scope::Document);
    assert_eq!(Scope::Document.prev(), Scope::Workspace);
    assert_eq!(Scope::ALL.len(), 3);
}

#[test]
fn an_empty_scan_finishes_as_empty_not_cancelled() {
    let mut r = Results::start(Scope::Workspace, 10, Instant::now());
    r.finish(false);
    assert_eq!(r.state(), State::Empty);
    let mut r = Results::start(Scope::Workspace, 10, Instant::now());
    r.finish(true);
    assert_eq!(r.state(), State::CancelledEmpty);
}

/// 工作区扫描的假目录：根下有 `a.txt` / `b.txt`。
struct FakeFs;
impl crate::filetree::DirReader for FakeFs {
    fn read_dir(&self, path: &std::path::Path) -> std::io::Result<Vec<(String, bool)>> {
        if path == std::path::Path::new("C:/root") {
            Ok(vec![("a.txt".into(), false), ("b.txt".into(), false)])
        } else {
            Ok(Vec::new())
        }
    }
}

/// 工作区扫描的假内容。
struct FakeText;
impl crate::chain::TextSource for FakeText {
    fn read(&self, path: &std::path::Path, max: usize) -> std::io::Result<Vec<u8>> {
        let body: &[u8] = if path.to_string_lossy().ends_with("a.txt") {
            b"alpha\nneedle here\n"
        } else {
            b"needle again\n"
        };
        Ok(body[..body.len().min(max)].to_vec())
    }
}

#[test]
fn workspace_scan_groups_hits_by_file_and_marks_truncation() {
    let results = std::sync::Mutex::new(Results::start(
        Scope::Workspace,
        1,
        Instant::now(),
    ));
    let pattern = Pattern::new(b"needle", projectdocs_core::SearchOptions::default()).unwrap();
    let stats = scan_workspace(
        &results,
        std::path::Path::new("C:/root"),
        &FakeFs,
        &FakeText,
        &pattern,
        &AtomicBool::new(false),
        &crate::traverse::Progress::new(),
        &mut || {},
    );
    let guard = results.lock().unwrap();
    assert_eq!(guard.group_count(), 1, "上界 1 处 → 只有一个文件组");
    assert_eq!(guard.len(), 1);
    assert!(guard.is_truncated(), "撞上界必须标截断");
    assert_eq!(guard.state(), State::Done, "截断不是取消：扫描正常结束");
    assert_eq!(stats.files_seen, 2);
    assert_eq!(stats.hits, 1, "撞上界后核心管线就停，只回报已收下的命中");
    let nav = guard.navigation(1).expect("组头之后第一条命中");
    assert_eq!(nav.line, 1);
    assert_eq!(nav.offset_in_line, 0);
    drop(guard);
}

#[test]
fn empty_groups_are_skipped_and_untitled_buffers_do_not_merge() {
    let mut r = Results::start(Scope::OpenDocuments, 100, Instant::now());
    // 0 命中：不建组头。
    r.push_group(
        SourceMeta::new("无标题", SourceKind::Untitled, None).with_buffer(0),
        &[],
    );
    assert_eq!(r.group_count(), 0, "0 命中不能留下空组头");
    r.push_group(
        SourceMeta::new("无标题", SourceKind::Untitled, None).with_buffer(0),
        &[Hit::new(0, 0, 0, 1, "a")],
    );
    r.push_group(
        SourceMeta::new("无标题", SourceKind::Untitled, None).with_buffer(1),
        &[Hit::new(0, 10, 0, 1, "b")],
    );
    assert_eq!(r.group_count(), 2, "两个无标题缓冲必须各占一组");
    assert_eq!(r.ranges_for_source(None, Some(1)), vec![(10, 11)]);
}

#[test]
fn a_sparse_hit_is_spread_across_polls_instead_of_reading_the_whole_document() {
    let mut body = vec![b'a'; 5 * 1024 * 1024];
    body.extend_from_slice(b"needle");
    let file = projectdocs_testutil::TempPath::with_ext(
        "shell/findall",
        "sparse-hit",
        ".txt",
        &body,
    );
    let mut doc = projectdocs_core::Document::open(file.path()).unwrap();
    let hit = projectdocs_core::Hit {
        offset: body.len() as u64 - 6,
        len: 6,
    };
    let mut cursor = LineCursor::default();
    let mut calls = 0usize;
    loop {
        calls += 1;
        assert!(calls < 10, "5 MiB 的间隔应在几次 poll 内走完");
        let (hits, used) =
            hits_from_document_stream(&mut doc, None, std::slice::from_ref(&hit), 6, &mut cursor)
                .expect("临时文件可读");
        assert!(cursor.consumed <= (calls as u64) * MAX_ADVANCE_PER_POLL);
        if used == 1 {
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].line, 0);
            break;
        }
        assert!(hits.is_empty(), "没走到命中前不能产出半条");
        assert_eq!(used, 0);
        if calls == 1 {
            assert_eq!(
                cursor.consumed, MAX_ADVANCE_PER_POLL,
                "第一次 poll 只推进预算那么多"
            );
        }
    }
    assert!(calls >= 3, "5 MiB / 2 MiB 至少分三次");
}
