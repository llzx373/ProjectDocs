use super::*;

fn p(s: &str) -> PathBuf {
    PathBuf::from(s)
}

fn complete_session(root: &Path) -> Session {
    Session {
        workspace: root.to_path_buf(),
        paths: vec![root.join("main.rs"), root.join("文档 with space.md")],
        active: 1,
        positions: vec![
            Position {
                anchor: 2,
                head: 8,
                top_line: 40,
                top_segment: 2,
            },
            Position {
                anchor: 99,
                head: 90,
                top_line: 12,
                top_segment: 0,
            },
        ],
        folds: vec![vec![], vec![3, 7, 20]],
        bookmarks: vec![vec![], vec![5, 9]],
        tree_open: true,
        outline_open: true,
        preview_open: true,
        minimap_open: true,
    }
}

#[test]
fn version_two_round_trips_the_complete_reading_session() {
    let session = complete_session(Path::new(r"C:\work"));
    let encoded = text(&session);
    assert!(encoded.starts_with("version 2\nworkspace C:\\work\n"));
    assert!(encoded.contains("position 99 90 12 0\n"));
    assert!(encoded.contains("folds 3,7,20\n"));
    assert!(encoded.contains("bookmarks 5,9\n"));
    assert_eq!(parse(&encoded), Some(session));
}

#[test]
fn an_empty_bookmark_table_writes_no_bookmarks_line() {
    let mut session = complete_session(Path::new(r"C:\work"));
    session.bookmarks = vec![vec![], vec![]];
    let encoded = text(&session);
    assert!(
        !encoded.contains("bookmarks"),
        "没有书签的会话必须与旧版本逐字节兼容：{encoded}"
    );
    assert_eq!(parse(&encoded).unwrap().bookmarks, vec![vec![], vec![]]);
}

#[test]
fn the_minimap_switch_is_written_only_when_off_and_reads_back() {
    // **切片 H3**：缺省开 = 不写行（旧版本逐字节兼容）；关过才写 `minimap 0`。
    let session = complete_session(Path::new(r"C:\work"));
    let encoded = text(&session);
    assert!(
        !encoded.contains("minimap "),
        "默认开着的会话不该多出一行：{encoded}"
    );
    assert!(parse(&encoded).unwrap().minimap_open);

    let mut off = complete_session(Path::new(r"C:\work"));
    off.minimap_open = false;
    let encoded = text(&off);
    assert!(encoded.contains("minimap 0\n"), "{encoded}");
    assert_eq!(parse(&encoded).unwrap().minimap_open, false);

    // 旧格式（没有这一行）也读成开。
    let legacy = "active 0\nC:\\a\\main.rs\n";
    assert!(parse(legacy).unwrap().minimap_open);
}

#[test]
fn the_legacy_session_is_still_readable() {
    let legacy = "active 9\nC:\\a\\main.rs\n\nC:\\b with space\\lib.rs\n";
    let parsed = parse(legacy).unwrap();
    assert_eq!(
        parsed.paths,
        vec![p(r"C:\a\main.rs"), p(r"C:\b with space\lib.rs")]
    );
    assert_eq!(parsed.active, 1, "旧格式越界下标夹到最后一个");
    assert_eq!(parsed.position(0), Position::default());
    assert!(parsed.workspace.as_os_str().is_empty());
}

#[test]
fn a_bad_or_oversized_session_is_rejected_without_partial_state() {
    for bad in [
        "",
        "active 0\n",
        "C:\\a\n",
        "version 1\n",
        "version 2\nworkspace C:\\a\nactive x\n",
        "version 2\nworkspace C:\\a\nactive 0\nposition 0 0 0 0\n",
        "version 2\nworkspace C:\\a\nactive 0\ntab C:\\a\nfolds nope\n",
    ] {
        assert_eq!(parse(bad), None, "应拒绝损坏会话：{bad:?}");
    }
}

#[test]
fn tabs_and_folds_are_bounded() {
    let root = Path::new(r"C:\cap");
    let mut session = Session {
        workspace: root.to_path_buf(),
        ..Session::default()
    };
    for index in 0..(MAX_TABS + 5) {
        session.paths.push(root.join(format!("f{index}")));
    }
    session.folds = vec![(0..2000).collect(); MAX_TABS];
    let parsed = parse(&text(&session)).unwrap();
    assert_eq!(parsed.paths.len(), MAX_TABS);
    assert_eq!(
        parsed.folds.iter().map(Vec::len).sum::<usize>(),
        MAX_FOLDS_TOTAL
    );
    assert!(
        parsed
            .folds
            .iter()
            .all(|folds| folds.len() <= MAX_FOLDS_PER_TAB)
    );
}

#[test]
fn saving_replaces_an_existing_file_and_loads_the_same_workspace() {
    let dir = projectdocs_testutil::TempDir::new("shell/session", "roundtrip");
    let path = dir.path().join("session.txt");
    let session = complete_session(dir.path());
    save_at(&path, &session).unwrap();
    assert_eq!(load_at(&path), Some(session.clone()));

    let mut changed = session;
    changed.active = 0;
    save_at(&path, &changed).unwrap();
    assert_eq!(load_at(&path), Some(changed), "Windows 覆盖旧会话不能失败");
    assert!(save_at(&path, &Session::default()).is_err());
    std::fs::write(&path, "garbage").unwrap();
    assert_eq!(load_at(&path), None);
    std::fs::write(&path, vec![b'x'; MAX_BYTES as usize + 1]).unwrap();
    assert_eq!(load_at(&path), None);
}

#[test]
fn different_workspaces_have_different_files() {
    let store = projectdocs_testutil::TempDir::new("shell/session", "isolated-store");
    let _override = crate::test_support::override_directory("session", store.path());
    let dir = projectdocs_testutil::TempDir::new("shell/session", "workspace-keys");
    let first = dir.subdir("one");
    let second = dir.subdir("two");
    let a = file_for(&first).unwrap();
    let b = file_for(&second).unwrap();
    assert_ne!(a, b);
    save_at(&a, &complete_session(&first)).unwrap();
    save_at(&b, &complete_session(&second)).unwrap();
    assert_eq!(load_for(&first).unwrap().workspace, first);
    assert_eq!(load_for(&second).unwrap().workspace, second);
}

/// **ROADMAP 切片 E2**：命名会话在 `sessions\named\`，与自动会话的文件**不重叠**。
#[test]
fn named_sessions_live_below_sessions_but_apart_from_the_automatic_ones() {
    let store = projectdocs_testutil::TempDir::new("shell/session", "named-layout");
    let _override = crate::test_support::override_directory("session", store.path());
    let named = named_directory().unwrap();
    assert_eq!(named, store.path().join("sessions").join("named"));
    assert_eq!(file_for(Path::new(r"C:\work")).unwrap().parent().unwrap(), store.path().join("sessions"));
    assert_eq!(named.parent().unwrap(), store.path().join("sessions"));
    assert_ne!(named, store.path().join("sessions"), "命名会话不能与自动会话同层");
}
