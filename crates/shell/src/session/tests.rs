use super::*;

fn p(s: &str) -> PathBuf {
    PathBuf::from(s)
}

fn complete_session(root: &Path) -> Session {
    Session {
        workspace: root.to_path_buf(),
        roots: Vec::new(),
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
        // **切片 F1**：第二个标签置顶（`pin` 行只在置顶时写）。
        pins: vec![false, true],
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
    assert!(
        !encoded.contains("\nroot "),
        "单根会话不写 root 行（与旧版本逐字节相同）：{encoded}"
    );
    assert!(encoded.contains("position 99 90 12 0\n"));
    assert!(encoded.contains("folds 3,7,20\n"));
    assert!(encoded.contains("bookmarks 5,9\n"));
    assert_eq!(parse(&encoded), Some(session));
}

// ══════════════════════════════════════════════════════════════════════
// **切片 F1**：pin 行（只写置顶的；旧会话没有这一行）
// ══════════════════════════════════════════════════════════════════════

#[test]
fn pin_lines_are_written_only_for_pinned_tabs_and_read_back() {
    let session = complete_session(Path::new(r"C:\work"));
    let encoded = text(&session);
    assert_eq!(
        encoded.matches("pin 1\n").count(),
        1,
        "只有置顶的那个标签写一行 pin 1：{encoded}"
    );
    assert!(
        encoded.contains("bookmarks 5,9\npin 1\n"),
        "pin 行跟在它那个标签的 bookmarks 之后：{encoded}"
    );
    let parsed = parse(&encoded).expect("带 pin 行的会话必须能读回");
    assert_eq!(parsed.pins, vec![false, true]);
    // **v2 兼容**：没有 pin 行的旧会话 = 全部未置顶，且文本里一个 `pin` 都没有。
    let mut plain = complete_session(Path::new(r"C:\work"));
    plain.pins = vec![false, false];
    let encoded = text(&plain);
    assert!(
        !encoded.contains("pin "),
        "没有置顶标签时不能写出 pin 行（与旧版本逐字节相同）：{encoded}"
    );
    let parsed = parse(&encoded).expect("旧会话必须可读");
    assert_eq!(parsed.pins, vec![false, false], "读回按未置顶处理");
    assert!(!parsed.is_pinned(0) && !parsed.is_pinned(9), "越界也是未置顶");
    // 旧 v2 文本（没有 pins 字段的那种）同样读成未置顶。
    let old = "version 2\nworkspace C:\\work\nactive 0\ntree 1\noutline 0\npreview 0\n\
               tab C:\\work\\main.rs\nposition 0 0 0 0\nfolds \n";
    let parsed = parse(old).expect("旧 v2 会话必须可读");
    assert!(!parsed.is_pinned(0));
}

#[test]
fn a_multi_root_session_round_trips_the_root_list() {
    let mut session = complete_session(Path::new(r"C:\work"));
    session.roots = vec![p(r"C:\work"), p(r"C:\shared"), p(r"D:\docs")];
    let encoded = text(&session);
    assert!(
        encoded.contains("\nroot C:\\work\nroot C:\\shared\nroot D:\\docs\nactive 1\n"),
        "根列表写在 workspace 与 active 之间：{encoded}"
    );
    let parsed = parse(&encoded).expect("多根会话必须能读回");
    assert_eq!(parsed.roots, session.roots);
    assert_eq!(parsed.workspace, session.workspace);
    assert_eq!(parsed, session);
    assert_eq!(
        parsed.root_list(),
        vec![
            Path::new(r"C:\work"),
            Path::new(r"C:\shared"),
            Path::new(r"D:\docs")
        ]
    );
}

#[test]
fn an_old_single_root_session_has_no_root_lines_and_reads_as_one_root() {
    // 旧 v2 文本（E1 之前写出来的）必须原样解析，`root_list` 退回 `workspace`。
    let old = "version 2\nworkspace C:\\work\nactive 0\ntree 1\noutline 0\npreview 0\n\
               tab C:\\work\\main.rs\nposition 0 0 0 0\nfolds \n";
    let parsed = parse(old).expect("旧 v2 会话必须可读");
    assert!(parsed.roots.is_empty(), "旧会话没有被写入假 root 行");
    assert_eq!(parsed.root_list(), vec![Path::new(r"C:\work")]);
}

#[test]
fn a_broken_root_header_is_rejected_instead_of_guessed() {
    for bad in [
        // 第一条 root 与 workspace 不一致（文件被改坏 / 半截写入）。
        "version 2\nworkspace C:\\a\nroot C:\\b\nactive 0\ntab C:\\a\\x.rs\n",
        // 空 root 行。
        "version 2\nworkspace C:\\a\nroot \nactive 0\ntab C:\\a\\x.rs\n",
    ] {
        assert_eq!(parse(bad), None, "应拒绝损坏的多根会话：{bad:?}");
    }
    // 根列表超限：第一条与 workspace 相同，再补 MAX_ROOTS 条 → 第 17 条被拒绝。
    let mut over = String::from("version 2\nworkspace C:\\a\nroot C:\\a\n");
    for index in 0..MAX_ROOTS {
        over.push_str(&format!("root C:\\extra{index}\n"));
    }
    over.push_str("active 0\ntab C:\\a\\x.rs\n");
    assert_eq!(parse(&over), None, "超过 MAX_ROOTS 的会话整份拒绝");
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
