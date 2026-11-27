//! 后台保存的验收测试：进度、取消、状态栏文案、以及「保存期间继续编辑」的语义。
//!
//! # 这一层测什么、不测什么
//!
//! **不测**「写出去的字节对不对」—— 那是 `core::save` 的测试（`save::tests` 里有
//! 几十条对拍）。本模块测的是**接线**：
//!
//! - 后台线程真的把活干完了（`is_done`）、进度真的单调；
//! - `Esc` 能真的停手且不留残留；
//! - 状态栏文案的措辞（需求要求「明确报出用了哪一档、为什么」）；
//! - 「保存期间继续编辑」这条语义（`edited_during`）—— 它决定要不要收口文档。
//!
//! 不开窗口：这些函数都不需要 `HWND`。`app.rs` 里画状态栏的那几步由
//! `app::tests` 的既有测试与截图脚本覆盖。

use super::*;
use projectdocs_core::save::SaveOptions;
use projectdocs_core::SidecarDisposition;
use projectdocs_testutil::TempPath;

/// 建一个内容确定的测试文件（落在仓库内的 `.pdc-tmp/shell/save_worker/`）。
fn fixture(name: &str, bytes: &[u8]) -> TempPath {
    TempPath::with_ext("shell/save_worker", name, ".txt", bytes)
}

/// 等任务完成并取走结果（**有界等待**，最多 10 秒）。
///
/// # 为什么需要它（这是被测试抓出来的第一件事）
///
/// 第一版直接 `job.take_finished().unwrap()` —— 后台线程通常还没跑完一微秒，
/// 于是 `take_finished` 返回 `None`，四条测试一起红。真实界面里没有这个问题：
/// `app::poll_save` 每轮消息间隙查一次 `is_done()`，等它变真才取结果。
/// 所以这里复现的是「轮询」这件事，而不是「立刻就有」。
///
/// 等待用 `yield_now` 而不是 `sleep`：保存常在几十微秒内完成，固定 sleep 会把
/// 这几条测试拖成秒级。「有界」保证不会挂住（真挂住就是 bug，要报出来）。
fn wait(job: SaveJob) -> FinishedSave {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !job.is_done() {
        if std::time::Instant::now() > deadline {
            panic!("保存 10 秒还没完成");
        }
        std::thread::yield_now();
    }
    job.take_finished().expect("is_done 为真时必须有结果")
}

#[test]
fn job_writes_the_file_and_reports_success() {
    let t = fixture("ok", b"hello world\n");
    let mut doc = Document::open(t.path()).unwrap();
    doc.insert(0, b"NEW ").unwrap();
    doc.end_edit();

    let job = SaveJob::spawn(&mut doc, SaveOptions::new()).unwrap();
    // 策略在开工时就定了（状态栏文案要用它）。
    assert!(job.strategy().is_full_rewrite(), "插入 → 全量档");
    let finished = wait(job);
    let out = finished.result.as_ref().unwrap();
    assert_eq!(out.strategy.name(), "rewrite");
    assert_eq!(std::fs::read(t.path()).unwrap(), b"NEW hello world\n");
}

#[test]
fn job_pending_edits_are_committed_by_the_job() {
    // 需求：「有未提交事务时必须先 end_edit()」。`SaveJob::spawn` 必须自己提交，
    // 否则写出去的文件会少掉刚敲的字。
    let t = fixture("pending", b"abc\n");
    let mut doc = Document::open(t.path()).unwrap();
    doc.insert(0, b"XYZ").unwrap();
    assert!(doc.has_pending_edit());

    let job = SaveJob::spawn(&mut doc, SaveOptions::new()).unwrap();
    assert!(!doc.has_pending_edit(), "spawn 必须提交未提交事务");
    let finished = wait(job);
    assert!(finished.result.is_ok());
    assert_eq!(std::fs::read(t.path()).unwrap(), b"XYZabc\n");
}

#[test]
fn readonly_document_is_rejected_before_any_thread_starts() {
    // 连快照都做不了的情形必须在**开工之前**报出来（用户不该先看到进度条）。
    let t = fixture("readonly", b"locked\n");
    let mut doc =
        Document::open_with(t.path(), projectdocs_core::OpenOptions::new().read_only(true), None)
            .unwrap();
    let err = SaveJob::spawn(&mut doc, SaveOptions::new()).expect_err("只读文档必须拒绝");
    assert!(matches!(err, SaveError::ReadOnly { .. }), "{err:?}");
    assert_eq!(std::fs::read(t.path()).unwrap(), b"locked\n", "文件不得被动过");
}

#[test]
fn progress_text_distinguishes_the_two_tiers() {
    // 等长档只写几段，显示百分比只会闪一下；全量档才有真进度。
    assert_eq!(
        progress_text(42, SaveStrategy::Rewrite),
        "保存中 42%",
        "需求原文的例子"
    );
    assert_eq!(
        progress_text(42, SaveStrategy::InPlace),
        "保存中（只写改动）",
        "等长档要说清「为什么这么快」"
    );
    // 兜底档也走百分比（它与 `Rewrite` 同一条路径）。
    assert_eq!(progress_text(7, SaveStrategy::RewriteCrossVolume), "保存中 7%");
}

#[test]
fn saved_text_names_the_tier_and_the_reason() {
    // 需求：「明确报出用了哪一档、为什么」。
    let out = SaveOutcome {
        strategy: SaveStrategy::InPlace,
        replace_mode: None,
        len_delta: 0,
        bytes_written: 3,
        chunks_written: 1,
        wal_written: false,
        sidecar: SidecarDisposition::Absent,
        elapsed_us: 42,
        doc_len: 10,
        file_len: 10,
    };
    let text = saved_text(&out);
    assert!(text.contains("已保存"), "{text}");
    assert!(text.contains("等长"), "必须报出档位理由：{text}");
    assert!(text.contains("ms"), "带上耗时：{text}");

    let out = SaveOutcome {
        strategy: SaveStrategy::Rewrite,
        replace_mode: Some(projectdocs_core::save::sys::ReplaceMode::ReplaceFile),
        ..out
    };
    let text = saved_text(&out);
    assert!(text.contains("长度"), "全量档的理由要出现：{text}");
}

#[test]
fn failed_and_cancelled_text_are_different_and_readable() {
    let err = SaveError::NoSpace {
        need: 2 << 30,
        free: 1 << 30,
        path: "x.txt".into(),
    };
    let failed = failed_text(&err);
    assert!(failed.starts_with("保存失败："), "{failed}");
    assert!(failed.contains("磁盘空间不足"), "{failed}");

    let cancelled = cancelled_text();
    assert!(cancelled.contains("取消"), "{cancelled}");
    assert!(
        cancelled.contains("只写了一部分"),
        "等长档取消可能已写一半，不能声称文件未改动：{cancelled}"
    );
    assert!(
        cancelled.contains("重新保存"),
        "取消后要告诉用户下一步：{cancelled}"
    );
    assert_ne!(failed, cancelled, "两种结果的措辞必须不同");
}

#[test]
fn job_reports_cancellation_and_leaves_no_temp_file() {
    // 全量档 + 立即取消：目标不变、无残留、错误是 `Cancelled`。
    //
    // 用 > `WRITE_CHUNK` 的文件保证多段，取消才有意义（一段之内取消是「还没开始」）。
    let data = vec![b'a'; (projectdocs_core::WRITE_CHUNK + 4096) as usize];
    let t = fixture("cancel", &data);
    let mut doc = Document::open(t.path()).unwrap();
    doc.insert(0, b"X").unwrap(); // → 全量档
    doc.end_edit();

    let job = SaveJob::spawn(&mut doc, SaveOptions::new()).unwrap();
    job.cancel();
    let finished = wait(job);
    let err = finished.result.expect_err("取消必须报错");
    assert!(err.is_cancelled(), "{err:?}");
    assert_eq!(std::fs::read(t.path()).unwrap(), data, "目标文件不得变");

    // # 残留检查必须**只查本 fixture 的临时文件**（这条被并行测试打红过）
    //
    // 第一版扫描整个 `.pdc-tmp/shell/save_worker/` 目录里的 `*pdtmp*`。单跑这条
    // 测试是通过的，但 `cargo test` 并行跑时**别的测试自己正在保存**，它们的
    // 临时文件当然还在目录里 —— 于是这条测试报「有残留」，而实际要验的那个
    // 临时文件早就删了。判据必须限定在「本测试那个目标文件的临时文件」上。
    let stem = t.path().file_name().unwrap().to_string_lossy().into_owned();
    let leftovers: Vec<_> = std::fs::read_dir(t.path().parent().unwrap())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(&stem) && n.contains("pdtmp"))
        .collect();
    assert!(leftovers.is_empty(), "取消后不该留本任务的临时文件：{leftovers:?}");
}

#[test]
fn edited_during_detects_concurrent_input() {
    // 「保存期间用户继续编辑」这条语义的**判据**：撤销栈位置变了。
    //
    // 为什么它重要：快照写出去的是按下 Ctrl+S 那一刻的内容。若期间又敲了字，
    // `app::poll_save` 就**不能**调 `adopt_saved_file`（那会把那些字静默丢掉）。
    let t = fixture("edited-during", b"base\n");
    let mut doc = Document::open(t.path()).unwrap();
    doc.insert(0, b"A").unwrap();
    doc.end_edit();

    let job = SaveJob::spawn(&mut doc, SaveOptions::new()).unwrap();
    let finished = wait(job);
    assert!(!finished.edited_during(&doc), "保存期间没编辑 → 应当收口");

    // 再起一次任务，这次在「保存期间」敲一个字。
    doc.insert(0, b"B").unwrap();
    doc.end_edit();
    let job = SaveJob::spawn(&mut doc, SaveOptions::new()).unwrap();
    // 模拟并发输入：`spawn` 之后主线程继续编辑（真实场景就是用户在进度条期间打字）。
    doc.insert(0, b"C").unwrap();
    doc.end_edit();
    let finished = wait(job);
    assert!(
        finished.edited_during(&doc),
        "保存期间编辑了 → 必须检测到（否则那些字会被静默丢掉）"
    );
}

#[test]
fn drop_cancels_and_joins() {
    // 任务被丢弃时必须**取消并 join**：否则线程还在写文件时，测试（或退出时的
    // 关窗路径）就可能删掉目标文件 —— 那是 Windows 上真的会发生的「无法删除」。
    let data = vec![b'z'; (projectdocs_core::WRITE_CHUNK * 2) as usize];
    let t = fixture("drop", &data);
    let mut doc = Document::open(t.path()).unwrap();
    doc.insert(0, b"Q").unwrap();
    doc.end_edit();
    let job = SaveJob::spawn(&mut doc, SaveOptions::new()).unwrap();
    drop(job); // 不等它完成就丢弃
    // `Drop` 已经 join，所以这里删文件必须成功（线程不再持有句柄）。
    std::fs::remove_file(t.path()).expect("Drop 之后目标文件必须可以被删掉");
}

// ── P6：另存为的后台保存（`spawn_to`） ────────────────────────────────────

#[test]
fn spawn_to_writes_the_target_and_reports_it() {
    // 「另存为」的后台路径：写的是**另一个**文件，而 `ctrl+s` 的那个文件不动。
    let src = fixture("as-src", b"source\n");
    let dst = projectdocs_testutil::TempPath::missing("shell/save_worker", "as-dst");
    let mut doc = Document::open(src.path()).unwrap();
    doc.insert(0, b"new ").unwrap();
    doc.end_edit();

    let job = SaveJob::spawn_to(&mut doc, dst.path().to_path_buf(), SaveOptions::new()).unwrap();
    // 任务自己报出「写到哪」——`poll_save` 靠它决定收口方式（不猜界面状态）。
    assert_eq!(job.target(), Some(dst.path()), "任务必须记住目标路径");
    assert!(job.strategy().is_full_rewrite(), "另存到别的文件 → 全量档");

    let finished = wait(job);
    let out = finished.result.as_ref().expect("另存为必须成功");
    assert_eq!(std::fs::read(dst.path()).unwrap(), b"new source\n");
    assert_eq!(
        std::fs::read(src.path()).unwrap(),
        b"source\n",
        "源文件不得被改"
    );
    // **文档在后台路径上不被收口**（那是主线程的事）：`spawn_to` 之后文档仍然
    // 指向旧路径、仍然 dirty。这一条防止「后台线程偷改 `Document`」。
    assert_eq!(doc.path(), src.path());
    assert!(doc.is_dirty());
    let _ = out;
}

#[test]
fn spawn_has_no_target_but_spawn_to_does() {
    // 两个入口的分工在类型上可见：`spawn` 是「保存回自己」（`target() == None`），
    // `spawn_to` 才是另存为。
    let t = fixture("target-none", b"x\n");
    let mut doc = Document::open(t.path()).unwrap();
    doc.insert(0, b"y").unwrap();
    doc.end_edit();
    let job = SaveJob::spawn(&mut doc, SaveOptions::new()).unwrap();
    assert_eq!(job.target(), None, "Ctrl+S 没有另存目标");
    let _ = wait(job);
}

#[test]
fn save_as_to_another_volume_reports_the_cross_volume_tier() {
    // 真有一个可写卷时验一遍跨卷档真的被报出来；没有就跳过（不写环境相关的断言）。
    let Some(other) = other_volume() else {
        return;
    };
    let t = fixture("xv-src", b"cross\n");
    let mut doc = Document::open(t.path()).unwrap();
    doc.insert(0, b"*").unwrap();
    doc.end_edit();
    let dst = other.join(format!("pdc-as-xv-{}.txt", std::process::id()));
    let job = SaveJob::spawn_to(&mut doc, dst.clone(), SaveOptions::new()).unwrap();
    let finished = wait(job);
    let out = finished.result.expect("跨卷另存为必须成功");
    assert_eq!(out.strategy.name(), "rewrite-cross-volume");
    assert_eq!(std::fs::read(&dst).unwrap(), b"*cross\n");
    let _ = std::fs::remove_file(&dst);
}

/// 找一个与仓库不同卷的可写目录（没有就 `None`）。
fn other_volume() -> Option<std::path::PathBuf> {
    let here = projectdocs_testutil::workspace_root().canonicalize().ok()?;
    let here_vol = here.to_string_lossy().chars().next()?.to_ascii_uppercase();
    for letter in ['C', 'D', 'E', 'F', 'G'] {
        if letter == here_vol {
            continue;
        }
        let dir = std::path::PathBuf::from(format!("{letter}:\\"));
        if !dir.is_dir() {
            continue;
        }
        let probe = dir.join(format!(".pdc-probe-{}", std::process::id()));
        if std::fs::write(&probe, b"x").is_ok() {
            let _ = std::fs::remove_file(&probe);
            return Some(dir);
        }
    }
    None
}
