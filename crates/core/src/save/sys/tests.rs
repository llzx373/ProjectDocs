//! 保存路径三个系统动作的验收测试：可用空间、落盘、原子替换。
//!
//! 三条纪律（与全仓库一致）：
//!
//! 1. 临时文件落在仓库内的 `.pdc-tmp/`（`projectdocs_testutil`）——本机的测试二进制
//!    写仓库外会被拒；
//! 2. 不碰 `benchdata/` 里的任何真实文件；
//! 3. 每条失败路径都断言「原文件内容不变」——那是 NFR-2.2 的可执行形式。

use super::*;
use projectdocs_testutil::TempPath;

#[test]
fn free_space_reports_a_plausible_number() {
    // 对测试目录查空间：任何真实盘都必须给出「总量 > 0」。
    // 取不到（`None`）也算通过 —— 那正是 UNC/虚拟盘上的合法结果，
    // 上层据此退化成「不做预检」（见 `free_space` 的文档）。
    let t = TempPath::with_name("core/save-sys", "space", b"x");
    let got = free_space(t.path()).unwrap();
    if let Some(s) = got {
        assert!(s.total > 0, "卷总量应当 > 0：{s:?}");
        assert!(s.free <= s.total, "可用不应超过总量：{s:?}");
    }
}

#[test]
fn free_space_on_a_missing_directory_does_not_fail() {
    // 父目录都不存在时也**不许**报错：保存路径上的预检不能因为「目标还不存在」
    // 就把一次本来能成功的保存挡下来。
    let t = TempPath::missing("core/save-sys", "no-such-dir");
    let deep = t.path().join("deeper").join("file.txt");
    assert!(free_space(&deep).is_ok());
}

#[test]
fn flush_to_disk_succeeds_on_a_written_file() {
    use std::io::Write;
    let t = TempPath::with_name("core/save-sys", "flush", b"");
    let mut f = std::fs::OpenOptions::new().write(true).open(t.path()).unwrap();
    f.write_all(b"hello").unwrap();
    flush_to_disk(&f, t.path()).unwrap();
    drop(f);
    assert_eq!(std::fs::read(t.path()).unwrap(), b"hello");
}

#[test]
fn replace_file_swaps_contents_and_removes_the_replacement() {
    let target = TempPath::with_name("core/save-sys", "replace-target", b"OLD");
    let repl = TempPath::with_name("core/save-sys", "replace-new", b"NEW-CONTENT");
    let mode = replace_file(target.path(), repl.path()).unwrap();
    // Windows 上目标存在 → 首选 ReplaceFileW；POSIX 上只有 rename。
    if cfg!(windows) {
        assert_eq!(mode, ReplaceMode::ReplaceFile);
    }
    assert_eq!(std::fs::read(target.path()).unwrap(), b"NEW-CONTENT");
    assert!(!repl.path().exists(), "替换之后临时文件必须消失");
}

#[test]
fn replace_file_creates_a_target_that_did_not_exist() {
    // 「第一次保存」：目标不存在。`ReplaceFileW` 会失败，第二步必须接住。
    let target = TempPath::missing("core/save-sys", "created-target");
    let repl = TempPath::with_name("core/save-sys", "created-new", b"FRESH");
    let mode = replace_file(target.path(), repl.path()).unwrap();
    if cfg!(windows) {
        assert_eq!(mode, ReplaceMode::MoveFileEx);
    }
    assert_eq!(std::fs::read(target.path()).unwrap(), b"FRESH");
    let _ = std::fs::remove_file(target.path());
}

#[test]
fn replace_file_failure_keeps_the_target_intact() {
    // 失败路径：替换者不存在 → 两个 API 都会失败。
    // 断言两件事：① 返回的是可读错误；② **目标内容一个字节都没变**（NFR-2.2）。
    let target = TempPath::with_name("core/save-sys", "keep-target", b"KEEP-ME");
    let ghost = TempPath::missing("core/save-sys", "ghost");
    let err = replace_file(target.path(), ghost.path()).unwrap_err();
    assert_eq!(std::fs::read(target.path()).unwrap(), b"KEEP-ME");
    let msg = err.to_string();
    assert!(msg.contains("原子替换失败"), "{msg}");
    if cfg!(windows) {
        // 两个错误码都要出现在消息里 —— 否则「为什么 ReplaceFileW 不行」就丢了。
        assert!(msg.contains("ReplaceFileW"), "{msg}");
        assert!(msg.contains("MoveFileExW"), "{msg}");
    }
}

#[test]
fn replace_mode_names_are_stable() {
    // 名字会进诊断输出与文档，不可随意改。
    assert_eq!(ReplaceMode::ReplaceFile.name(), "ReplaceFileW");
    assert_eq!(ReplaceMode::MoveFileEx.name(), "MoveFileExW");
    assert_eq!(ReplaceMode::Rename.name(), "rename");
}
