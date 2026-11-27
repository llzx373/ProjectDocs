//! 崩溃备份的验收测试：写备份 → 发现备份 → 提示文案里必须有原文件名与时间。
//!
//! # 这一层测的边界
//!
//! - **不测**「备份目录在哪」（那由 `LOCALAPPDATA` 决定，环境相关）；
//! - **测**「文件名里有没有原文件名与时间戳」「同一个原文件能不能被找回来」
//!   「保存成功之后备份有没有被清掉」「别人家的备份会不会被误删」。
//!
//! # 为什么所有断言都走显式的 `dir` 参数
//!
//! `backup_dir()` 读 `%LOCALAPPDATA%`，而**改自己的进程环境**在并行测试里是雷区
//! （P5 的教训之一就是「断言外部可变状态」必然 flaky）。所以生产函数都长成
//! `write_in(dir, origin, bytes)`，公开的 `write(origin, bytes)` 只是
//! `write_in(backup_dir(), …)` 的一行包装 —— 测试因此**一次都不碰**环境变量，
//! 每个测试用自己的 `.pdc-tmp/recovery/<name>/`。

use super::*;
use projectdocs_testutil::process_dir;

// ── 文件名：原文件名 + 时间戳 + 稳定哈希 ──────────────────────────────────

fn stamp() -> Stamp {
    Stamp {
        year: 2026,
        month: 11,
        day: 24,
        hour: 15,
        minute: 30,
        second: 12,
    }
}

/// 一次测试专用的备份目录（`Drop` 时清空里面本进程建的文件）。
struct Dir {
    path: PathBuf,
}

impl Dir {
    fn new(name: &str) -> Self {
        let path = process_dir("recovery").join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[test]
fn backup_file_name_contains_origin_name_and_timestamp() {
    // 需求原文：「文件名含原文件名与时间戳」。
    let origin = Path::new(r"F:\work\report.txt");
    let name = backup_file_name(origin, &stamp(), 4242);
    assert!(name.starts_with("report.txt."), "必须从原文件名开头：{name}");
    assert!(name.contains("20261124-153012"), "必须含时间戳：{name}");
    assert!(name.ends_with(".pdcbak"), "扩展名要能一眼辨认：{name}");
    assert!(name.contains("4242"), "必须含 pid（同秒两次崩溃不互撞）：{name}");
}

#[test]
fn same_origin_gets_the_same_hash_and_different_origins_do_not() {
    // 同名不同目录的两个 `report.txt` 必须对应两份备份 —— 否则在一个目录里崩溃
    // 会把另一个目录的备份顶掉。
    let a = path_hash(Path::new(r"F:\a\report.txt"));
    let b = path_hash(Path::new(r"F:\b\report.txt"));
    assert_eq!(a.len(), 8);
    assert_ne!(a, b, "同名不同目录必须哈希不同");
    // 大小写不同的**同一路径**必须哈希相同（Windows 大小写不敏感）。
    assert_eq!(
        path_hash(Path::new(r"F:\A\Report.TXT")),
        path_hash(Path::new("f:\\a\\report.txt")),
        "大小写不同是同一个文件"
    );
    // 同输入必须同输出（**稳定**：换工具链也不能变）。
    assert_eq!(
        path_hash(Path::new(r"F:\a\report.txt")),
        path_hash(Path::new(r"F:\a\report.txt"))
    );
    assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
}

#[test]
fn hostile_file_names_are_sanitized_but_still_recognizable() {
    // 路径里的非法字符必须被替换，否则备份文件建不出来（Windows）。
    let name = backup_file_name(Path::new(r"F:\weird\a<b>c:d|e?f*g.txt"), &stamp(), 1);
    assert!(name.starts_with("a_b_c_d_e_f_g.txt."), "{name}");
    assert!(!name.contains('<') && !name.contains('|') && !name.contains('?'));
    // 没有文件名（`F:\`）时给一个可读的默认值，而不是空。
    let name = backup_file_name(Path::new("F:\\"), &stamp(), 1);
    assert!(name.starts_with("未命名."), "{name}");
}

#[test]
fn very_long_names_are_truncated_to_stay_under_the_path_limit() {
    let long = format!("{}.txt", "a".repeat(300));
    let name = backup_file_name(Path::new(&format!(r"F:\{long}")), &stamp(), 1);
    assert!(name.len() < 160, "文件名太长：{}", name.len());
    assert!(name.contains("20261124-153012"), "截断不该吃掉时间戳：{name}");
}

#[test]
fn parse_rejects_files_that_are_not_backups() {
    // 一个偶然叫 `a.b.c.d.pdcbak` 的文件不能被当成备份（否则会被 `discard_for` 删掉）。
    assert!(
        parse_backup_name("report.txt.20261124-153012.1.pdcbak").is_none(),
        "缺哈希段"
    );
    assert!(
        parse_backup_name("report.txt.a1b2c3d4.20261124.1.pdcbak").is_none(),
        "时间戳形状不符"
    );
    assert!(
        parse_backup_name("report.txt.a1b2c3d4.20261124-153012.1.txt").is_none(),
        "扩展名不符"
    );
    assert!(parse_backup_name("notabackup").is_none());
    assert!(
        parse_backup_name(".a1b2c3d4.20261124-153012.1.pdcbak").is_none(),
        "空的原文件名"
    );
}

#[test]
fn round_trip_through_name_and_parse() {
    let origin = Path::new(r"F:\work\我的 笔记.md");
    let mut s = stamp();
    s.second = 7; // 一位数的秒也要补成两位
    let name = backup_file_name(origin, &s, 99);
    let parsed = parse_backup_name(&name).expect("自己生成的名字必须能被自己解析");
    assert_eq!(parsed.origin_name, "我的 笔记.md");
    assert_eq!(parsed.stamp, "20261124-153007");
    assert_eq!(parsed.hash, path_hash(origin));
    assert_eq!(parsed.human_time(), "2026-11-24 15:30:07");
}

#[test]
fn human_time_keeps_the_raw_text_when_it_cannot_be_parsed() {
    // 一份格式奇怪的备份**仍然要能被提示出来** —— 它的内容可能正是用户唯一的一份。
    let b = BackupName {
        origin_name: "x".into(),
        stamp: "???".into(),
        hash: "00000000".into(),
    };
    assert_eq!(b.human_time(), "???");
}

// ── 写 / 发现 / 清理（每个测试自己的目录） ────────────────────────────────

#[test]
fn write_then_find_returns_the_backup_for_that_file() {
    let d = Dir::new("write-find");
    let origin = d.path.join("notes.md");
    std::fs::write(&origin, b"on disk\n").unwrap();

    let written = write_in(&d.path, &origin, b"unsaved content\n").expect("写备份必须成功");
    assert_eq!(written.bytes, 16);
    assert!(written.path.exists());
    assert_eq!(std::fs::read(&written.path).unwrap(), b"unsaved content\n");

    let found = find_in(&d.path, &origin).expect("刚写的备份必须能被发现");
    assert_eq!(found.path, written.path);
    assert_eq!(found.bytes, 16);
    assert_eq!(found.stamp.text().len(), 15);
}

#[test]
fn find_does_not_return_another_files_backup() {
    let d = Dir::new("find-other");
    let a = d.path.join("a.md");
    let b = d.path.join("b.md");
    std::fs::write(&a, b"a\n").unwrap();
    std::fs::write(&b, b"b\n").unwrap();

    write_in(&d.path, &a, b"aaa\n").unwrap();
    assert!(find_in(&d.path, &a).is_some());
    assert!(
        find_in(&d.path, &b).is_none(),
        "b.md 没崩溃过，不该看到 a.md 的备份"
    );
}

#[test]
fn a_newer_backup_wins_and_the_older_one_is_pruned() {
    let d = Dir::new("prune");
    let origin = d.path.join("once.txt");
    std::fs::write(&origin, b"v0\n").unwrap();

    // 两次写入必须在**不同秒**（时间戳精度是秒）；同一秒内靠 pid 区分，
    // 而 pid 在同一个测试进程里是一样的 —— 所以这里显式等过整秒边界。
    let first = write_in(&d.path, &origin, b"v1\n").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let second = write_in(&d.path, &origin, b"v2-longer\n").unwrap();
    assert_ne!(first.path, second.path, "两次崩溃必须是两个不同的文件");

    // 规则 2：写完新的要清掉同一原文件更早的备份（只留最新那份）。
    assert!(!first.path.exists(), "更早的备份应当被清掉");
    let found = find_in(&d.path, &origin).expect("最新的备份必须还在");
    assert_eq!(found.path, second.path);
    assert_eq!(std::fs::read(&found.path).unwrap(), b"v2-longer\n");
}

#[test]
fn discard_for_removes_only_that_files_backups() {
    let d = Dir::new("discard");
    let a = d.path.join("keep-a.txt");
    let b = d.path.join("keep-b.txt");
    std::fs::write(&a, b"x\n").unwrap();
    std::fs::write(&b, b"x\n").unwrap();
    let ba = write_in(&d.path, &a, b"A\n").unwrap();
    let bb = write_in(&d.path, &b, b"B\n").unwrap();

    // 保存成功之后：只清 a 的。
    let removed = discard_in(&d.path, &a);
    assert_eq!(removed, 1, "只该删掉 a 的那一份");
    assert!(!ba.path.exists());
    assert!(bb.path.exists(), "b 的备份不得被误删");
    assert!(find_in(&d.path, &a).is_none());
    // 重复调用是幂等的。
    assert_eq!(discard_in(&d.path, &a), 0);
}

#[test]
fn stale_backups_are_not_reported_but_are_not_deleted_either() {
    let d = Dir::new("stale");
    let origin = d.path.join("old.txt");
    std::fs::write(&origin, b"x\n").unwrap();

    // 手工造一份很久以前的备份（不经过 `write`，因为 `write` 用的是「现在」）。
    let old_stamp = Stamp {
        year: 2020,
        month: 1,
        day: 1,
        hour: 0,
        minute: 0,
        second: 0,
    };
    let path = d.path.join(backup_file_name(&origin, &old_stamp, 7));
    std::fs::write(&path, b"ancient\n").unwrap();

    assert!(
        find_in(&d.path, &origin).is_none(),
        "太旧的备份不再提示（一条三个月前的提示只会训练用户无脑点掉它）"
    );
    assert!(
        path.exists(),
        "但它**不该被删** —— 那可能是用户唯一的一份"
    );
}

#[test]
fn notice_text_names_the_file_and_the_time_and_the_path() {
    // 需求原文：「提示『发现上次未保存的备份，是否恢复？』」+
    // 测试要求「提示文案有原文件名与时间」。
    let origin = Path::new(r"F:\work\report.txt");
    let b = Backup {
        path: PathBuf::from(
            r"C:\Users\u\AppData\Local\ProjectDocs\backup\report.txt.a1b2c3d4.20261124-153012.1.pdcbak",
        ),
        bytes: 2048,
        stamp: stamp(),
    };
    let text = notice_text(origin, &b);
    assert!(text.contains("report.txt"), "必须出现原文件名：{text}");
    assert!(text.contains("2026-11-24 15:30:12"), "必须出现时间：{text}");
    assert!(text.contains("未保存"), "{text}");
    assert!(text.contains("是否恢复"), "需求原文的措辞：{text}");
    // 恢复动作 = 「打开备份文件」，所以完整路径必须在文案里（用户要能自己去找）。
    assert!(text.contains("pdcbak"), "必须给出备份路径：{text}");
    assert!(
        text.contains("2.0 KiB"),
        "给出大小，用户能判断值不值得恢复：{text}"
    );
}

#[test]
fn status_bar_short_notice_fits_the_narrow_bar() {
    // 本机 200% 缩放下状态栏只有约 71 个码元；短版本必须明显短于正文区那条。
    let short = notice_short();
    assert!(short.contains("备份"), "{short}");
    assert!(
        short.chars().count() <= 44,
        "状态栏短句必须够短（{} 个字符）：{short}",
        short.chars().count()
    );
}

#[test]
fn stamp_text_is_fixed_width_and_sorts_lexicographically() {
    // 定宽 + 字典序 = 时间序：`find_for` 靠这一点挑「最新的一份」。
    let a = Stamp {
        year: 2026,
        month: 11,
        day: 24,
        hour: 9,
        minute: 5,
        second: 3,
    };
    assert_eq!(a.text(), "20261124-090503");
    assert_eq!(a.text().len(), 15);
    let b = Stamp {
        year: 2026,
        month: 11,
        day: 24,
        hour: 15,
        minute: 0,
        second: 0,
    };
    assert!(a.text() < b.text(), "09:05 必须排在 15:00 前面");
    // `day_number` 单调：同一年里后一天大，跨年也成立。
    assert!(a.day_number() <= b.day_number());
    let y2 = Stamp {
        year: 2027,
        month: 1,
        day: 1,
        hour: 0,
        minute: 0,
        second: 0,
    };
    assert!(y2.day_number() > b.day_number());
}

#[test]
fn the_retention_window_has_a_pure_predicate_and_a_clamped_setter() {
    assert!(!super::is_stale(30, 30), "恰好 30 天不算老");
    assert!(super::is_stale(31, 30), "超过保留天数才算老");
    assert!(!super::is_stale(1, 1));
    assert!(super::is_stale(2, 1));
    // 设置值 0 / 1000 都夹到 1–365（页面只给 1–365，手改文件也不会失控）。
    assert!(!super::is_stale(365, 1000), "超过 365 按 365 算");
    assert!(super::is_stale(366, 1000));
    assert!(!super::is_stale(1, 0), "下界夹到 1 天");
}