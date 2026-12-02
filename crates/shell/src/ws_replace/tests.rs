//! 跨文件替换的验收测试（ROADMAP 切片 B）。
//!
//! 两条测试装置：
//!
//! | 装置 | 用来证明什么 | 为什么不用另一种 |
//! |---|---|---|
//! | [`FakeFs`]（内存文件表 + 可计数写入） | 「预览阶段 `write_atomic` 调用次数 == 0」「取消后哪个文件变了、哪个没变」「写入失败目标不变」 | 真实磁盘上没法证明「一次写都没发生」，只能证明「内容没变」 |
//! | 真实临时目录（`TempDir`） | 编码 / EOL 逐字节保持、mtime / 内容在预览前后不变 | 内存替身不经过真正的编码器与文件系统 |
//!
//! 所有临时文件都走 `projectdocs_testutil`（落在 `.pdc-tmp/`），不碰 `benchdata/`。

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use projectdocs_testutil::TempDir;
use projectdocs_text::transcode::Target;
use projectdocs_text::Encoding;

use projectdocs_core::search::SearchOptions;

use super::*;

// ── 装置 1：内存文件系统（可计数写入）────────────────────────────────────

struct FakeFs {
    dirs: RefCell<BTreeMap<String, Vec<(String, bool)>>>,
    files: RefCell<BTreeMap<String, Vec<u8>>>,
    fps: RefCell<BTreeMap<String, Fingerprint>>,
    readonly: RefCell<BTreeSet<String>>,
    fail_writes: RefCell<BTreeSet<String>>,
    writes: RefCell<Vec<(String, Vec<u8>)>>,
    write_calls: Cell<u64>,
    /// 下一次 `read` 之后把取消标志置位（测「重算期间取消」的唯一钩子）。
    cancel_on_read: RefCell<Option<std::sync::Arc<AtomicBool>>>,
}

fn key(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn fp(len: u64, mtime: i128) -> Fingerprint {
    Fingerprint {
        len,
        mtime_nanos: Some(mtime),
        identity: Some((1, 1)),
        exists: true,
    }
}

impl FakeFs {
    fn new() -> Self {
        let mut dirs = BTreeMap::new();
        dirs.insert(
            "root".to_string(),
            vec![
                ("a.txt".into(), false),
                ("b.txt".into(), false),
                ("c.bin".into(), false),
                ("sub".into(), true),
            ],
        );
        dirs.insert("root/sub".to_string(), vec![("d.txt".into(), false)]);
        let mut files = BTreeMap::new();
        files.insert("root/a.txt".to_string(), b"foo foo\n".to_vec());
        files.insert("root/b.txt".to_string(), b"foo\n".to_vec());
        files.insert("root/c.bin".to_string(), b"foo\0bar\n".to_vec());
        files.insert("root/sub/d.txt".to_string(), b"bar foo\n".to_vec());
        let mut fps = BTreeMap::new();
        for (path, bytes) in &files {
            fps.insert(path.clone(), fp(bytes.len() as u64, 1));
        }
        Self {
            dirs: RefCell::new(dirs),
            files: RefCell::new(files),
            fps: RefCell::new(fps),
            readonly: RefCell::new(BTreeSet::new()),
            fail_writes: RefCell::new(BTreeSet::new()),
            writes: RefCell::new(Vec::new()),
            write_calls: Cell::new(0),
            cancel_on_read: RefCell::new(None),
        }
    }

    fn content(&self, rel: &str) -> Vec<u8> {
        self.files
            .borrow()
            .get(&format!("root/{rel}"))
            .cloned()
            .unwrap_or_default()
    }

    /// 模拟「外部有人改了文件」：内容与指纹一起换。
    fn external_edit(&self, rel: &str, bytes: &[u8]) {
        let path = format!("root/{rel}");
        self.files.borrow_mut().insert(path.clone(), bytes.to_vec());
        self.fps
            .borrow_mut()
            .insert(path, fp(bytes.len() as u64, 99));
    }

    fn set_readonly(&self, rel: &str) {
        self.readonly.borrow_mut().insert(format!("root/{rel}"));
    }

    fn fail_write(&self, rel: &str) {
        self.fail_writes.borrow_mut().insert(format!("root/{rel}"));
    }

    /// **只改内容、不改指纹**：长度不变，mtime / identity 保持原样。
    ///
    /// 用来打中 [`apply`] 的第二道网：指纹对得上，但重算输出与预览哈希不同。
    fn edit_content_keeping_fingerprint(&self, rel: &str, bytes: &[u8]) {
        let path = format!("root/{rel}");
        let old_len = self.files.borrow()[&path].len();
        assert_eq!(bytes.len(), old_len, "这个助手只做等长替换");
        self.files.borrow_mut().insert(path, bytes.to_vec());
    }

    /// 下一次 `read` 之后置位这个标志（模拟取消发生在重算阶段）。
    fn cancel_on_next_read(&self, flag: &std::sync::Arc<AtomicBool>) {
        *self.cancel_on_read.borrow_mut() = Some(std::sync::Arc::clone(flag));
    }
}

impl crate::filetree::DirReader for FakeFs {
    fn read_dir(&self, path: &Path) -> std::io::Result<Vec<(String, bool)>> {
        Ok(self
            .dirs
            .borrow()
            .get(&key(path))
            .cloned()
            .unwrap_or_default())
    }
}

impl ReplaceFs for FakeFs {
    fn fingerprint(&self, path: &Path) -> Fingerprint {
        self.fps.borrow().get(&key(path)).copied().unwrap_or(Fingerprint {
            len: 0,
            mtime_nanos: None,
            identity: None,
            exists: false,
        })
    }

    fn read(&self, path: &Path, max: usize) -> std::io::Result<Vec<u8>> {
        let files = self.files.borrow();
        let bytes = files.get(&key(path)).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "fake: missing")
        })?;
        let out = bytes[..bytes.len().min(max)].to_vec();
        drop(files);
        if let Some(flag) = self.cancel_on_read.borrow_mut().take() {
            flag.store(true, Ordering::Relaxed);
        }
        Ok(out)
    }

    fn write_atomic(&self, path: &Path, bytes: &[u8], _cancel: &AtomicBool) -> Result<(), String> {
        self.write_calls.set(self.write_calls.get() + 1);
        let k = key(path);
        if self.fail_writes.borrow().contains(&k) {
            return Err("模拟写入失败".into());
        }
        self.writes.borrow_mut().push((k.clone(), bytes.to_vec()));
        self.files.borrow_mut().insert(k.clone(), bytes.to_vec());
        let old = self.fpr(&k);
        let mtime = old.mtime_nanos.unwrap_or(0) + 1;
        self.fps
            .borrow_mut()
            .insert(k, fp(bytes.len() as u64, mtime));
        Ok(())
    }

    fn is_read_only(&self, path: &Path) -> bool {
        self.readonly.borrow().contains(&key(path))
    }
}

impl FakeFs {
    fn fpr(&self, key: &str) -> Fingerprint {
        self.fps.borrow().get(key).copied().unwrap_or(Fingerprint {
            len: 0,
            mtime_nanos: None,
            identity: None,
            exists: false,
        })
    }
}

// ── 通用小工具 ───────────────────────────────────────────────────────────

fn request(query: &str, replacement: &str) -> Request {
    Request {
        root: PathBuf::from("root"),
        query: query.into(),
        replacement: replacement.into(),
        options: SearchOptions::case_only(),
        filters: crate::path_filters::PathFilters::default(),
    }
}

fn scan_fake(fs: &FakeFs, req: &Request, limits: &Limits) -> Plan {
    let cancel = AtomicBool::new(false);
    scan(req, fs, &|_| false, &cancel, limits, &mut |_| {}).expect("模式合法")
}

fn apply_fake(fs: &FakeFs, plan: &Plan) -> ApplyReport {
    let cancel = AtomicBool::new(false);
    apply(plan, fs, &|_| false, &cancel, &mut |_| {})
}

fn text_of(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).expect("预览/报告是 UTF-8")
}

// ── B1：清单 + 不写工作区 ───────────────────────────────────────────────────

#[test]
fn plan_counts_files_and_hits_and_writes_nothing() {
    let fs = FakeFs::new();
    let plan = scan_fake(&fs, &request("foo", "bar"), &Limits::default());
    assert_eq!(plan.file_count(), 3, "a / b / sub/d 三个文件有命中");
    assert_eq!(plan.hits, 4, "a 两处 + b 一处 + d 一处");
    assert!(
        plan.skipped
            .iter()
            .any(|s| s.rel == "c.bin" && s.reason == SkipReason::Binary),
        "二进制跳过必须有名字与原因：{:?}",
        plan.skipped
    );
    assert!(
        fs.writes.borrow().is_empty(),
        "扫描阶段一次 write_atomic 都不能发生"
    );
    assert_eq!(fs.write_calls.get(), 0, "可计数的写入探针必须为 0");
    assert_eq!(plan.headline(), "将修改 3 个文件 / 4 处；跳过 1 个文件");
}

#[test]
fn preview_contains_the_full_list_and_real_diffs() {
    let fs = FakeFs::new();
    let plan = scan_fake(&fs, &request("foo", "bar"), &Limits::default());
    let preview = text_of(preview_bytes(&plan));
    assert!(preview.contains("没有写任何工作区文件"), "{preview}");
    assert!(preview.contains("将修改 3 个文件 / 4 处"), "{preview}");
    // 清单完整：每个文件一行（跳过区也以 `#   ` 开头，所以按 `·` 过滤）。
    assert_eq!(
        preview.lines().filter(|l| l.starts_with("#   ") && l.contains("·")).count(),
        3,
        "清单必须逐文件列出"
    );
    // 真 hunk（与 --diff 同一套渲染）。
    assert_eq!(preview.matches("--- a/").count(), 3, "每个文件一份 diff");
    assert!(preview.contains("+++ b/root/a.txt（替换后）") || preview.contains("+++ b/a.txt（替换后）"));
    assert!(preview.contains("@@ -1,1 +1,1 @@"), "{preview}");
    assert!(preview.contains("-foo foo"), "{preview}");
    assert!(preview.contains("+bar bar"), "{preview}");
    assert!(
        preview.contains("c.bin") && preview.contains("二进制"),
        "二进制跳过必须出现在清单里（有名字、有原因）：{preview}"
    );
}

#[test]
fn plan_reuses_include_exclude_filters_before_reading() {
    let fs = FakeFs::new();
    let mut req = request("foo", "bar");
    req.filters = crate::path_filters::PathFilters::parse("*.txt", "sub/**").unwrap();
    let plan = scan_fake(&fs, &req, &Limits::default());
    assert_eq!(plan.filters, req.filters, "计划必须记住 filters（应用前要重校验）");
    let preview = text_of(preview_bytes(&plan));
    assert!(preview.contains("# 工作区：root"), "{preview}");
    assert!(preview.contains("包含：*.txt"), "{preview}");
    assert!(preview.contains("排除：sub/**"), "{preview}");
    assert_eq!(
        plan.files.iter().map(|f| f.rel.as_str()).collect::<Vec<_>>(),
        vec!["a.txt", "b.txt"],
        "包含/排除必须在读内容之前生效"
    );
}

#[test]
fn plan_marks_truncation_instead_of_pretending_completeness() {
    let fs = FakeFs::new();
    let limits = Limits {
        max_plan_files: 1,
        ..Limits::default()
    };
    let plan = scan_fake(&fs, &request("foo", "bar"), &limits);
    assert_eq!(plan.file_count(), 1);
    assert!(plan.truncated.is_some(), "撞清单上界必须标截断");
    assert!(plan.headline().contains("已截断"), "{}", plan.headline());
    // 预览里也必须有这句（不能只藏在状态栏）。
    assert!(text_of(preview_bytes(&plan)).contains("清单不完整"));
}

#[test]
fn plan_byte_budget_bounds_hunk_memory() {
    let fs = FakeFs::new();
    let limits = Limits {
        max_plan_bytes: 1,
        ..Limits::default()
    };
    let plan = scan_fake(&fs, &request("foo", "bar"), &limits);
    assert_eq!(plan.file_count(), 0, "预算只够 0 个文件");
    let why = plan.truncated.as_deref().unwrap_or("");
    assert!(why.contains("字节上界"), "{why}");
}

#[test]
fn too_large_files_are_skipped_with_a_visible_reason() {
    let fs = FakeFs::new();
    let limits = Limits {
        max_file_bytes: 4,
        ..Limits::default()
    };
    let plan = scan_fake(&fs, &request("foo", "bar"), &limits);
    assert_eq!(plan.file_count(), 1, "只有 b.txt 仍在 4 字节上限之内");
    assert_eq!(plan.files[0].rel, "b.txt");
    let skip = plan
        .skipped
        .iter()
        .find(|s| s.rel == "a.txt")
        .expect("a.txt 必须出现在跳过清单里");
    assert!(
        matches!(skip.reason, SkipReason::TooLarge { .. }),
        "{:?}",
        skip.reason
    );
    assert!(skip.reason.text().contains("超过单文件替换上限"));
}

#[test]
fn files_with_unsaved_editor_changes_are_skipped() {
    let fs = FakeFs::new();
    let cancel = AtomicBool::new(false);
    let blocked = |p: &Path| key(p).ends_with("b.txt");
    let plan = scan(
        &request("foo", "bar"),
        &fs,
        &blocked,
        &cancel,
        &Limits::default(),
        &mut |_| {},
    )
    .unwrap();
    assert!(plan.files.iter().all(|f| f.rel != "b.txt"));
    assert!(plan
        .skipped
        .iter()
        .any(|s| s.rel == "b.txt" && s.reason == SkipReason::OpenDirty));
    assert!(
        fs.writes.borrow().is_empty(),
        "跳过脏缓冲时不得写盘"
    );
}

#[test]
fn read_only_files_are_skipped_at_plan_time() {
    let fs = FakeFs::new();
    fs.set_readonly("a.txt");
    let plan = scan_fake(&fs, &request("foo", "bar"), &Limits::default());
    assert!(plan.files.iter().all(|f| f.rel != "a.txt"));
    assert!(plan
        .skipped
        .iter()
        .any(|s| s.rel == "a.txt" && s.reason == SkipReason::ReadOnly));
}

#[test]
fn replacing_with_the_same_text_is_reported_as_no_write() {
    let fs = FakeFs::new();
    let plan = scan_fake(&fs, &request("foo", "foo"), &Limits::default());
    assert_eq!(plan.file_count(), 0);
    assert!(plan.hits == 0);
    assert!(plan
        .skipped
        .iter()
        .any(|s| s.reason == SkipReason::SameBytes));
}

// ── B3：应用 ────────────────────────────────────────────────────────────

#[test]
fn apply_rewrites_each_file_and_reports_the_same_numbers_as_the_plan() {
    let fs = FakeFs::new();
    let plan = scan_fake(&fs, &request("foo", "bar"), &Limits::default());
    let report = apply_fake(&fs, &plan);
    assert_eq!(report.applied.len(), 3);
    assert_eq!(report.applied_hits(), plan.hits, "应用处数必须与清单一致");
    assert!(report.failed.is_empty());
    assert_eq!(report.accounted_files(), plan.file_count());
    assert_eq!(report.bytes_written, 8 + 4 + 8, "三个文件的新长度之和");
    assert_eq!(fs.content("a.txt"), b"bar bar\n");
    assert_eq!(fs.content("b.txt"), b"bar\n");
    assert_eq!(fs.content("sub/d.txt"), b"bar bar\n");
    assert_eq!(fs.write_calls.get(), 3, "每个文件恰好一次原子写");
}

#[test]
fn apply_skips_a_file_changed_after_the_preview() {
    let fs = FakeFs::new();
    let plan = scan_fake(&fs, &request("foo", "bar"), &Limits::default());
    // 预览之后、应用之前，别人改了 b.txt。
    fs.external_edit("b.txt", b"someone else wrote foo here\n");
    let report = apply_fake(&fs, &plan);
    assert_eq!(report.applied.len(), 2, "没变的两个文件照常写");
    let failed = report
        .failed
        .iter()
        .find(|f| f.rel == "b.txt")
        .expect("b.txt 必须出现在失败清单里");
    assert_eq!(failed.reason, SkipReason::ChangedSincePreview);
    assert!(!failed.halfway, "原子替换失败时不存在「写了一半」");
    assert_eq!(
        fs.content("b.txt"),
        b"someone else wrote foo here\n",
        "外部改动必须原样保留"
    );
    assert_eq!(report.accounted_files(), plan.file_count());
}

#[test]
fn apply_rejects_content_that_no_longer_matches_the_planned_output() {
    let fs = FakeFs::new();
    let plan = scan_fake(&fs, &request("foo", "bar"), &Limits::default());
    // 长度 / mtime / 身份都不变（指纹核对会放行），但内容变了：
    // 命中数仍是 2，重算输出却是 "bar baz\n"，与预览哈希不同。
    fs.edit_content_keeping_fingerprint("a.txt", b"foo baz\n");
    let report = apply_fake(&fs, &plan);
    let failed = report
        .failed
        .iter()
        .find(|f| f.rel == "a.txt")
        .expect("a.txt 必须进失败清单");
    assert_eq!(
        failed.reason,
        SkipReason::ContentMismatch,
        "输出哈希对不上时必须走 ContentMismatch"
    );
    assert_eq!(
        fs.content("a.txt"),
        b"foo baz\n",
        "内容对不上时目标文件必须原样"
    );
    assert_eq!(fs.write_calls.get(), 2, "对不上的文件不能尝试写入");
    assert_eq!(report.applied.len(), 2, "其余两个文件照常写");
}

#[test]
fn apply_honours_the_live_blocked_predicate_before_any_write() {
    let fs = FakeFs::new();
    let plan = scan_fake(&fs, &request("foo", "bar"), &Limits::default());
    let cancel = AtomicBool::new(false);
    let report = apply(&plan, &fs, &|_| true, &cancel, &mut |_| {});
    assert_eq!(report.applied.len(), 0);
    assert_eq!(report.failed.len(), plan.file_count());
    assert!(report
        .failed
        .iter()
        .all(|f| f.reason == SkipReason::OpenDirty));
    assert_eq!(fs.write_calls.get(), 0, "脏缓冲判据为真时一次写都不能发生");
    assert_eq!(fs.content("a.txt"), b"foo foo\n");
    assert_eq!(fs.content("b.txt"), b"foo\n");
}

#[test]
fn apply_cancel_inside_recompute_is_not_reported_as_content_mismatch() {
    let fs = FakeFs::new();
    let plan = scan_fake(&fs, &request("foo", "bar"), &Limits::default());
    let cancel = std::sync::Arc::new(AtomicBool::new(false));
    fs.cancel_on_next_read(&cancel);
    let report = apply(&plan, &fs, &|_| false, &cancel, &mut |_| {});
    assert!(report.cancelled, "重算期间取消必须走取消分支");
    assert!(report.applied.is_empty());
    assert!(
        report.failed.is_empty(),
        "取消不能伪装成失败（尤其不能报 ContentMismatch）"
    );
    assert_eq!(report.not_attempted.len(), plan.file_count());
    assert_eq!(report.not_attempted[0], "a.txt");
    assert_eq!(fs.write_calls.get(), 0);
}

#[test]
fn scan_cancel_after_the_first_confirmed_file_keeps_only_complete_files() {
    let fs = FakeFs::new();
    let cancel = AtomicBool::new(false);
    let plan = scan(
        &request("foo", "bar"),
        &fs,
        &|_| false,
        &cancel,
        &Limits::default(),
        &mut |p| {
            if p.planned_files >= 1 {
                cancel.store(true, Ordering::Relaxed);
            }
        },
    )
    .unwrap();
    assert!(plan.cancelled, "progress 里置位也必须被看见");
    assert_eq!(plan.file_count(), 1, "只保留取消前完整确认的文件");
    assert_eq!(plan.files[0].rel, "a.txt");
    assert_eq!(plan.files[0].hits, 2, "留下的文件必须是完整命中集");
    assert_eq!(plan.hits, 2);
}

#[test]
fn cancel_mid_apply_leaves_written_files_complete() {
    let fs = FakeFs::new();
    let plan = scan_fake(&fs, &request("foo", "bar"), &Limits::default());
    let cancel = AtomicBool::new(false);
    let report = apply(&plan, &fs, &|_| false, &cancel, &mut |p| {
        if p.done == 1 {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    assert!(report.cancelled);
    assert_eq!(report.applied.len(), 1, "取消前恰好写完一个文件");
    assert_eq!(
        fs.content("a.txt"),
        b"bar bar\n",
        "已写文件必须是完整的新内容"
    );
    assert_eq!(fs.content("b.txt"), b"foo\n", "未写文件必须原样");
}

#[test]
fn cancel_mid_apply_marks_the_rest_not_attempted_and_untouched() {
    let fs = FakeFs::new();
    let plan = scan_fake(&fs, &request("foo", "bar"), &Limits::default());
    let cancel = AtomicBool::new(false);
    let report = apply(&plan, &fs, &|_| false, &cancel, &mut |p| {
        if p.done == 1 {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    assert_eq!(report.accounted_files(), plan.file_count());
    assert_eq!(
        report.not_attempted.len(),
        2,
        "取消之后的两个文件必须进「未尝试」而不是「失败」"
    );
    // 文件顺序是 a、b、sub/d（遍历顺序）：已写的是 a，未写的是 b 与 d。
    assert_eq!(fs.content("a.txt"), b"bar bar\n");
    assert_eq!(fs.content("b.txt"), b"foo\n");
    assert_eq!(fs.content("sub/d.txt"), b"bar foo\n", "未写文件必须是原文");
}

#[test]
fn a_write_failure_leaves_the_target_byte_identical_and_never_claims_halfway() {
    let fs = FakeFs::new();
    let plan = scan_fake(&fs, &request("foo", "bar"), &Limits::default());
    fs.fail_write("b.txt");
    let report = apply_fake(&fs, &plan);
    assert_eq!(report.applied.len(), 2);
    let failed = report
        .failed
        .iter()
        .find(|f| f.rel == "b.txt")
        .expect("b.txt 必须失败");
    assert!(matches!(failed.reason, SkipReason::Write(_)));
    assert!(!failed.halfway);
    assert_eq!(fs.content("b.txt"), b"foo\n", "写失败时目标保持原样");
    let report_text = text_of(report_bytes(&plan, &report));
    assert!(report_text.contains("不存在写了一半的文件"), "{report_text}");
    assert!(report_text.contains("不是一个跨文件事务"), "{report_text}");
    assert!(report_text.contains("跨文件不可整体撤销"), "{report_text}");
}

#[test]
fn apply_time_read_only_is_skipped_even_if_the_plan_allowed_it() {
    let fs = FakeFs::new();
    let plan = scan_fake(&fs, &request("foo", "bar"), &Limits::default());
    fs.set_readonly("a.txt");
    let report = apply_fake(&fs, &plan);
    let failed = report
        .failed
        .iter()
        .find(|f| f.rel == "a.txt")
        .expect("a.txt 必须失败");
    assert_eq!(failed.reason, SkipReason::ReadOnly);
    assert_eq!(fs.content("a.txt"), b"foo foo\n");
}

// ── 编码 / EOL 保持 + 预览不写工作区（真实临时目录）──────────────────────────

fn utf16le_with_bom(text: &str) -> Vec<u8> {
    let (bytes, _) = projectdocs_text::convert_all(
        text.as_bytes(),
        Encoding::Utf8,
        Target::encoding(Encoding::Utf16Le),
    )
    .unwrap();
    bytes
}

fn decode_utf16le(bytes: &[u8]) -> String {
    let (decoded, _) = projectdocs_text::convert_all(
        bytes,
        Encoding::Utf16Le,
        Target::encoding(Encoding::Utf8),
    )
    .unwrap();
    String::from_utf8(decoded)
        .unwrap()
        .trim_start_matches('\u{feff}')
        .to_string()
}

#[test]
fn encoding_and_eol_are_preserved_per_file() {
    // 这条测试真读目录 / 文件（`RealReplaceFs`）：按仓库既有顺序拿门 ——
    // `with_cell_test` → `real_fs_lock` → `file_reads_lock`（见 `app.rs` 的
    // `chain_resolve` 测试）。不碰 `CELL` 的纯逻辑测试不拿这些锁。
    let _cell = crate::app::test_gate::with_cell_test();
    let _fs = crate::filetree::real_fs_lock();
    let _reads = crate::chain::file_reads_lock();
    let dir = TempDir::new("shell", "ws-replace-encoding");
    dir.write("u8lf.txt", b"foo one\nfoo two\n");
    dir.write("u8bom.txt", b"\xEF\xBB\xBFfoo bom\r\n");
    dir.write("u16le.txt", &utf16le_with_bom("foo wide\r\n"));
    let (gb, _) = projectdocs_text::convert_all(
        "foo 中文\n".as_bytes(),
        Encoding::Utf8,
        Target::encoding(Encoding::Gb18030),
    )
    .unwrap();
    dir.write("gb.txt", &gb);

    // 预览之前拍下「内容 + mtime」；扫描与预览之后必须一模一样。
    let snapshot = || -> Vec<(PathBuf, Vec<u8>, Option<std::time::SystemTime>)> {
        ["u8lf.txt", "u8bom.txt", "u16le.txt", "gb.txt"]
            .iter()
            .map(|name| {
                let p = dir.path().join(name);
                let bytes = std::fs::read(&p).unwrap();
                let mtime = std::fs::metadata(&p).unwrap().modified().ok();
                (p, bytes, mtime)
            })
            .collect()
    };
    let before = snapshot();
    let req = Request {
        root: dir.path().to_path_buf(),
        query: "foo".into(),
        replacement: "BAR".into(),
        options: SearchOptions::case_only(),
        filters: crate::path_filters::PathFilters::default(),
    };
    let cancel = AtomicBool::new(false);
    let plan = scan(&req, &RealReplaceFs, &|_| false, &cancel, &Limits::default(), &mut |_| {})
        .unwrap();
    let preview = preview_bytes(&plan);
    assert!(
        text_of(preview).contains("将修改 4 个文件 / 5 处"),
        "{} files={:?} skipped={:?}",
        plan.headline(),
        plan.files.iter().map(|f| f.rel.clone()).collect::<Vec<_>>(),
        plan.skipped
    );
    assert_eq!(before, snapshot(), "预览阶段不得改动工作区任何字节/mtime");

    let report = apply(&plan, &RealReplaceFs, &|_| false, &cancel, &mut |_| {});
    assert_eq!(report.applied.len(), 4, "{:?}", report.failed);

    // UTF-8 + LF：只改了替换串，行尾原样。
    assert_eq!(std::fs::read(dir.path().join("u8lf.txt")).unwrap(), b"BAR one\nBAR two\n");
    // UTF-8 BOM + CRLF：BOM 与 CRLF 都必须还在。
    let bom = std::fs::read(dir.path().join("u8bom.txt")).unwrap();
    assert_eq!(&bom[..3], b"\xEF\xBB\xBF", "UTF-8 BOM 必须保留");
    assert_eq!(&bom[3..], b"BAR bom\r\n", "CRLF 必须保留");
    // UTF-16 LE + BOM + CRLF：按 UTF-16 保存，BOM 与 CRLF 都在。
    let wide = std::fs::read(dir.path().join("u16le.txt")).unwrap();
    assert_eq!(&wide[..2], b"\xFF\xFE", "UTF-16LE BOM 必须保留");
    assert_eq!(decode_utf16le(&wide), "BAR wide\r\n");
    // GB18030：替换后的中文仍是 GB18030（用同一条解码路径读回来）。
    let gb_after = std::fs::read(dir.path().join("gb.txt")).unwrap();
    let (decoded, _) = projectdocs_text::convert_all(
        &gb_after,
        Encoding::Gb18030,
        Target::encoding(Encoding::Utf8),
    )
    .unwrap();
    assert_eq!(String::from_utf8(decoded).unwrap(), "BAR 中文\n");
}

#[test]
fn encoding_helpers_roundtrip_and_refuse_lossy_conversions() {
    // 原样往返：Latin-1 的 é 与无 BOM 的 UTF-16LE 都必须逐字节还原。
    let latin1 = decode_file(b"caf\xE9\n").expect("Latin-1 可解");
    assert_eq!(latin1.encoding, Encoding::Latin1);
    assert_eq!(latin1.text, "café\n".as_bytes());
    let again = encode_body(Encoding::Latin1, &latin1.text, false)
        .unwrap()
        .bytes;
    assert_eq!(again, b"caf\xE9\n");

    // 无 BOM 的 UTF-16LE 写回时不能凭空加 BOM（编码器总会先写 BOM，我们切掉它）。
    let no_bom = encode_body(Encoding::Utf16Le, "wide\r\n".as_bytes(), false)
        .unwrap()
        .bytes;
    assert_eq!(&no_bom[..2], b"w\0", "无 BOM 的 UTF-16LE 必须以首字符开始");
    // 短的无 BOM UTF-16 会被既有的编码识别判成二进制（UTF-16 启发式需要足够的
    // 证据）；此时替换**跳过并说明**，而不是把它当 UTF-8 改坏。这是既有的编码
    // 判据边界，不是本模块新增的。
    assert_eq!(decode_file(&no_bom).unwrap_err(), SkipReason::Binary);

    // 目标编码表示不了替换文本时必须拒绝，而不是写出 `?`。
    let err = encode_file(Encoding::Latin1, "中".as_bytes(), false).unwrap_err();
    assert!(matches!(err, SkipReason::Encoding(_)), "{err:?}");
    assert!(err.text().contains("无法用 Latin-1 表示"));
}

// ── B4：清单对账与撤销声明 ──────────────────────────────────────────────

#[test]
fn plan_numbers_match_the_preview_list_and_the_apply_report() {
    let fs = FakeFs::new();
    let plan = scan_fake(&fs, &request("foo", "bar"), &Limits::default());
    let preview = text_of(preview_bytes(&plan));
    let listed: Vec<&str> = preview
        .lines()
        .filter(|l| l.starts_with("#   ") && l.contains("·"))
        .collect();
    assert_eq!(listed.len(), plan.file_count());
    let listed_hits: u64 = listed
        .iter()
        .map(|l| {
            l.rsplit("· ").next().unwrap().trim_end_matches(" 处").parse::<u64>().unwrap()
        })
        .sum();
    assert_eq!(listed_hits, plan.hits, "清单里的处数之和必须等于 headline");

    let report = apply_fake(&fs, &plan);
    assert_eq!(report.applied_hits(), plan.hits);
    assert_eq!(report.accounted_files(), plan.file_count());
}

#[test]
fn report_declares_no_cross_file_undo_and_lists_all_three_groups() {
    let fs = FakeFs::new();
    let plan = scan_fake(&fs, &request("foo", "bar"), &Limits::default());
    fs.external_edit("b.txt", b"changed\n");
    let cancel = AtomicBool::new(false);
    let report = apply(&plan, &fs, &|_| false, &cancel, &mut |p| {
        if p.done == 1 {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    let text = text_of(report_bytes(&plan, &report));
    assert!(text.contains("成功："), "{text}");
    assert!(text.contains("失败 / 跳过："), "{text}");
    assert!(text.contains("未尝试"), "{text}");
    assert!(text.contains("跨文件不可整体撤销"), "{text}");
    assert!(text.contains("不是一个跨文件事务"), "{text}");
    assert!(text.contains("# 工作区：root"), "{text}");
    assert!(text.contains("包含：（无）   排除：（无）"), "{text}");
    assert!(report.failed.iter().all(|f| !f.halfway));
}
