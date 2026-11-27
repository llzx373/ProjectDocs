use super::*;

fn p(s: &str) -> PathBuf {
    PathBuf::from(s)
}

#[test]
fn the_session_round_trips_through_text() {
    let session = Session {
        paths: vec![p(r"C:\a\main.rs"), p(r"C:\b with space\lib.rs")],
        active: 1,
    };
    let text = text(&session);
    assert_eq!(text, "active 1\nC:\\a\\main.rs\nC:\\b with space\\lib.rs\n");
    assert_eq!(parse(&text), Some(session));
}

#[test]
fn a_bad_session_is_none_rather_than_partial() {
    assert_eq!(parse(""), None);
    assert_eq!(parse("active 0\n"), None, "没有路径");
    assert_eq!(parse("C:\\a\n"), None, "缺 active 头");
    assert_eq!(parse("active x\nC:\\a\n"), None);
    // active 越界 → 夹到最后一个（不是丢弃整份会话）。
    let s = parse("active 9\nC:\\a\nC:\\b\n").unwrap();
    assert_eq!(s.active, 1);
    // 空行被跳过。
    let s = parse("active 0\n\nC:\\a\n\n").unwrap();
    assert_eq!(s.paths, vec![p(r"C:\a")]);
}

#[test]
fn the_session_has_a_tab_cap() {
    let mut s = String::from("active 0\n");
    for i in 0..(MAX_TABS + 5) {
        s.push_str(&format!("C:\\f{i}\n"));
    }
    let got = parse(&s).unwrap();
    assert_eq!(got.paths.len(), MAX_TABS);
}

#[test]
fn saving_and_loading_uses_the_given_path() {
    let dir = projectdocs_testutil::TempDir::new("shell/session", "roundtrip");
    let path = dir.path().join("session.txt");
    let session = Session {
        paths: vec![p(r"C:\x\a.txt")],
        active: 0,
    };
    assert!(save_at(&path, &session).is_ok());
    assert_eq!(load_at(&path), Some(session));
    // 空会话不写盘（返回错误而不是留下一个空文件）。
    assert!(save_at(&path, &Session::default()).is_err());
    // 坏文件 → None。
    std::fs::write(&path, "garbage").unwrap();
    assert_eq!(load_at(&path), None);
}
