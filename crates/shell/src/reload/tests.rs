use super::*;

fn fp(len: u64, mtime: Option<i128>, exists: bool) -> Fingerprint {
    Fingerprint {
        len,
        mtime_nanos: mtime,
        identity: None,
        exists,
    }
}

#[test]
fn identical_fingerprints_are_unchanged() {
    let w = Watch::with_baseline(fp(100, Some(5), true));
    assert_eq!(w.compare(&fp(100, Some(5), true)), Change::Unchanged);
}

#[test]
fn a_length_change_is_modified() {
    let w = Watch::with_baseline(fp(100, Some(5), true));
    assert_eq!(w.compare(&fp(101, Some(5), true)), Change::Modified);
}

#[test]
fn an_equal_length_overwrite_is_detected_by_mtime() {
    // **本模块存在的核心理由**：等长覆写不改 len。只比 len 会漏掉它。
    let w = Watch::with_baseline(fp(100, Some(5), true));
    assert_eq!(w.compare(&fp(100, Some(6), true)), Change::Modified);
}

#[test]
fn atomic_replacement_is_detected_even_with_the_same_len_and_mtime() {
    let dir = projectdocs_testutil::TempDir::new("shell/reload", "identity");
    let path = dir.write("document.txt", b"same-old");
    let before = Fingerprint::of(&path);
    let replacement = dir.write("replacement.txt", b"same-new");
    let modified = std::time::UNIX_EPOCH
        + std::time::Duration::from_nanos(before.mtime_nanos.unwrap().try_into().unwrap());
    std::fs::File::options()
        .write(true)
        .open(&replacement)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    let old = dir.path().join("old.txt");
    std::fs::rename(&path, &old).unwrap();
    std::fs::rename(&replacement, &path).unwrap();
    let after = Fingerprint::of(&path);
    assert_eq!(before.len, after.len);
    assert_eq!(before.mtime_nanos, after.mtime_nanos);
    assert!(before.identity.is_some());
    assert_ne!(before.identity, after.identity);
    let watch = Watch::with_baseline(before);
    assert_eq!(watch.compare(&after), Change::Modified);
}

#[test]
fn a_disappeared_file_is_gone() {
    let w = Watch::with_baseline(fp(100, Some(5), true));
    assert_eq!(w.compare(&fp(0, None, false)), Change::Gone);
}

#[test]
fn a_file_that_appears_where_there_was_none_is_modified() {
    let w = Watch::with_baseline(fp(0, None, false));
    assert_eq!(w.compare(&fp(10, Some(1), true)), Change::Modified);
}

#[test]
fn still_absent_is_unchanged_not_gone() {
    // 打开失败（文件本来就不存在）的缓冲不该反复报「文件不见了」。
    let w = Watch::with_baseline(fp(0, None, false));
    assert_eq!(w.compare(&fp(0, None, false)), Change::Unchanged);
}

#[test]
fn a_clean_document_auto_reloads_and_a_dirty_one_prompts() {
    assert_eq!(decide(Change::Unchanged, false), Decision::Ignore);
    assert_eq!(decide(Change::Unchanged, true), Decision::Ignore);
    // 干净 → 静默跟上（AI 写完、人看的工作流）。
    assert_eq!(decide(Change::Modified, false), Decision::AutoReload);
    // 脏 → 提示（自动重载会丢掉用户刚敲的字）。
    assert_eq!(decide(Change::Modified, true), Decision::Prompt);
    // 文件消失：无论脏不脏都提示（干净文档也不该假装内容还在）。
    assert_eq!(decide(Change::Gone, false), Decision::PromptGone);
    assert_eq!(decide(Change::Gone, true), Decision::PromptGone);
}

#[test]
fn needs_attention_is_true_for_everything_but_unchanged() {
    assert!(!Change::Unchanged.needs_attention());
    assert!(Change::Modified.needs_attention());
    assert!(Change::Gone.needs_attention());
}

#[test]
fn rebless_after_a_save_prevents_a_false_alarm() {
    // 真踩过的坑：自己保存改了 len/mtime，不 rebless 就会报「被外部改动」。
    let dir = projectdocs_testutil::process_dir("shell/reload");
    let path = dir.join(format!("rebless-{}.txt", std::process::id()));
    std::fs::write(&path, b"first").unwrap();
    let mut w = Watch::new(&path);
    assert_eq!(w.baseline().len, 5);
    // 模拟「自己保存」：改内容与 mtime。
    std::fs::write(&path, b"second-content").unwrap();
    // 还没 rebless：它确实变了（这就是那次假警报）。
    assert_eq!(w.compare(&Fingerprint::of(&path)), Change::Modified);
    // rebless 之后：不再报。
    w.rebless(&path);
    assert_eq!(w.compare(&Fingerprint::of(&path)), Change::Unchanged);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn poll_is_throttled_by_the_check_interval() {
    // 刚建好的 watch：`last_check` 是 now，所以第一次 poll 被节流掉。
    let dir = projectdocs_testutil::process_dir("shell/reload");
    let path = dir.join(format!("throttle-{}.txt", std::process::id()));
    std::fs::write(&path, b"x").unwrap();
    let mut w = Watch::new(&path);
    assert!(w.poll(&path).is_none(), "刚刚查过，应当被节流");
    // 手动把 last_check 拨回过去，模拟「时间到了」。
    w.last_check = std::time::Instant::now() - CHECK_INTERVAL - Duration::from_millis(1);
    assert_eq!(w.poll(&path), Some(Change::Unchanged));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_real_on_disk_change_is_seen_by_poll_after_the_interval() {
    let dir = projectdocs_testutil::process_dir("shell/reload");
    let path = dir.join(format!("ondisk-{}.txt", std::process::id()));
    std::fs::write(&path, b"aaaa").unwrap();
    let mut w = Watch::new(&path);
    std::fs::write(&path, b"bbbb!").unwrap(); // 长度变了
    w.last_check = std::time::Instant::now() - CHECK_INTERVAL - Duration::from_millis(1);
    assert_eq!(w.poll(&path), Some(Change::Modified));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn deleting_a_real_file_is_seen_as_gone() {
    let dir = projectdocs_testutil::process_dir("shell/reload");
    let path = dir.join(format!("deleted-{}.txt", std::process::id()));
    std::fs::write(&path, b"x").unwrap();
    let w = Watch::new(&path);
    std::fs::remove_file(&path).unwrap();
    assert_eq!(w.compare(&Fingerprint::of(&path)), Change::Gone);
}
