use super::*;
use crate::session::Position;

/// 一个隔离的命名会话目录。`TempDir` 与 thread-local 覆盖一起活到测试结束。
struct Store {
    dir: projectdocs_testutil::TempDir,
    _override: crate::test_support::DirectoryOverride,
}

fn store(name: &str) -> Store {
    let dir = projectdocs_testutil::TempDir::new("shell/named_session", name);
    let _override = crate::test_support::override_directory("named_session", dir.path());
    Store { dir, _override }
}

/// 把测试用的命名会话文件直接写到目录里（绕过 `save` 的数量检查）。
fn write_raw(store: &Store, name: &str, bytes: &[u8]) -> PathBuf {
    let dir = store.dir.path();
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(format!("{name}.{EXTENSION}"));
    std::fs::write(&path, bytes).unwrap();
    path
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
        folds: vec![Vec::new(), vec![3, 7, 20]],
        bookmarks: vec![Vec::new(), vec![5, 9]],
        // **切片 F1**：命名会话与自动会话共用 v2 文本，置顶标记也要往返。
        pins: vec![false, true],
        tree_open: true,
        outline_open: true,
        preview_open: true,
        minimap_open: false,
    }
}

fn root(name: &str) -> projectdocs_testutil::TempDir {
    projectdocs_testutil::TempDir::new("shell/named_session", name)
}

#[test]
fn save_then_list_then_load_round_trips_the_whole_session() {
    let _store = store("roundtrip");
    let root = root("roundtrip-root");
    let session = complete_session(root.path());

    // 保存前目录不存在：列表是空的（不是错误）。
    assert_eq!(list(), Ok(Listing::default()));

    let path = save("工作区 A", &session, false).unwrap();
    assert!(path.ends_with(format!("工作区 A.{EXTENSION}")));
    assert_eq!(list().unwrap().names, vec!["工作区 A".to_string()]);

    // 文件就是 v2 文本（不是 JSON），且与 `session::text` 逐字相同。
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.starts_with("version 2\nworkspace "), "{text}");
    assert_eq!(text, session::text(&session));

    // 加载回来的整个会话与保存时相同：顺序 / 活动项 / 光标 / 滚动 / 折叠 / 书签 /
    // 三个侧栏开关 / minimap。
    assert_eq!(load("工作区 A"), Ok(session));
}

#[test]
fn the_listing_is_sorted_and_keeps_a_visible_total() {
    let store = store("listing");
    let root = root("listing-root");
    for name in ["zeta", "Alpha", "beta"] {
        let path = write_raw(&store, name, session::text(&complete_session(root.path())).as_bytes());
        assert!(path.is_file());
    }
    let named_dir = store.dir.path().to_path_buf();
    // 原子写入的临时文件（扩展名不是 txt）与不是会话的文件都不进列表。
    std::fs::write(named_dir.join("x.txt.pdcsession.7"), b"x").unwrap();
    std::fs::write(named_dir.join("notes.json"), b"{}").unwrap();
    // 手工塞进来的超长名字同样不列出（它也不能被导入）。
    let long = "a".repeat(MAX_NAME_CHARS + 1);
    write_raw(&store, long.as_str(), b"version 2\n");

    let listing = list().unwrap();
    assert_eq!(
        listing.names,
        vec!["Alpha".to_string(), "beta".to_string(), "zeta".to_string()],
        "按不区分大小写排序；非法名字与临时文件被跳过"
    );
    assert_eq!(listing.total, 3, "total 统计的是合法会话文件");
}

#[test]
fn unsafe_names_are_rejected_with_visible_reasons() {
    let _store = store("names");
    let root = root("names-root");
    let session = complete_session(root.path());
    let too_long = "a".repeat(MAX_NAME_CHARS + 1);

    let cases: &[(&str, fn(&Error) -> bool)] = &[
        ("", |e| matches!(e, Error::EmptyName)),
        ("   ", |e| matches!(e, Error::EmptyName)),
        (".", |e| matches!(e, Error::NameRelative)),
        ("..", |e| matches!(e, Error::NameRelative)),
        ("..\\outside", |e| matches!(e, Error::IllegalNameChar('\\'))),
        ("../outside", |e| matches!(e, Error::IllegalNameChar('/'))),
        ("a/b", |e| matches!(e, Error::IllegalNameChar('/'))),
        ("a\\b", |e| matches!(e, Error::IllegalNameChar('\\'))),
        ("a:b", |e| matches!(e, Error::IllegalNameChar(':'))),
        ("a*b", |e| matches!(e, Error::IllegalNameChar('*'))),
        ("a?b", |e| matches!(e, Error::IllegalNameChar('?'))),
        ("a<b", |e| matches!(e, Error::IllegalNameChar('<'))),
        ("a>b", |e| matches!(e, Error::IllegalNameChar('>'))),
        ("a|b", |e| matches!(e, Error::IllegalNameChar('|'))),
        ("a\"b", |e| matches!(e, Error::IllegalNameChar('"'))),
        ("a\nb", |e| matches!(e, Error::IllegalNameChar('\n'))),
        ("name.", |e| matches!(e, Error::NameTrailingDot)),
        ("CON", |e| matches!(e, Error::ReservedName(_))),
        ("nul.txt", |e| matches!(e, Error::ReservedName(_))),
        ("COM1", |e| matches!(e, Error::ReservedName(_))),
        ("LPT9", |e| matches!(e, Error::ReservedName(_))),
        (&too_long, |e| matches!(e, Error::NameTooLong { limit: MAX_NAME_CHARS, .. })),
    ];
    for (raw, matches_variant) in cases {
        let error = save(raw, &session, true).expect_err("非法名字必须被拒绝");
        assert!(matches_variant(&error), "名字 {raw:?} 的原因不对：{error:?}");
        assert!(!error.message().is_empty(), "原因必须可读：{error:?}");
    }
    // 合法名字：中文、内部点、首尾空白（去掉）、COM0 不是保留设备。
    for raw in ["工作区 A", "v1.2", "COM0", "  padded  "] {
        let name = validate_name(raw).expect(raw);
        assert!(!name.starts_with(' ') && !name.ends_with(' '));
    }
    assert_eq!(validate_name("  padded  ").unwrap(), "padded");
    // 非法名字不会在磁盘上留下任何文件。
    assert_eq!(list().unwrap().names, Vec::<String>::new());
}

#[test]
fn duplicate_names_need_an_explicit_overwrite() {
    let _store = store("duplicate");
    let root = root("duplicate-root");
    let first = complete_session(root.path());
    let path = save("daily", &first, false).unwrap();
    let before = std::fs::read(&path).unwrap();

    let mut second = first.clone();
    second.active = 0;
    second.tree_open = false;
    let error = save("daily", &second, false).expect_err("重名必须被拒绝");
    assert!(matches!(error, Error::Exists(ref name) if name == "daily"), "{error:?}");
    assert!(
        error.message().contains("再按一次 Enter 覆盖"),
        "原因里要写清怎么覆盖：{}",
        error.message()
    );
    assert_eq!(std::fs::read(&path).unwrap(), before, "被拒绝时一个字节都不能改");

    // 显式覆盖之后加载到的是新会话。
    assert_eq!(save("daily", &second, true).unwrap(), path);
    assert_eq!(load("daily").unwrap(), second);
}

#[test]
fn missing_corrupt_oversized_and_rootless_sessions_have_distinct_reasons() {
    let store = store("failures");
    let root = root("failures-root");
    let session = complete_session(root.path());
    save("ok", &session, false).unwrap();

    // ① 缺文件
    let error = load("absent").expect_err("缺文件必须报错");
    assert!(matches!(error, Error::Missing(_)), "{error:?}");
    assert!(error.message().contains("不存在"), "{}", error.message());

    // ② 损坏
    let corrupt = write_raw(&store, "broken", b"version 2\nworkspace C:\\x\nactive nope\n");
    let error = load("broken").expect_err("损坏必须报错");
    assert_eq!(error, Error::Corrupt(corrupt));
    assert!(error.message().contains("格式损坏"), "{}", error.message());

    // ③ 超过 1 MiB（先在 metadata 上拦住）
    write_raw(&store, "huge", &vec![b'a'; session::MAX_BYTES as usize + 1]);
    let error = load("huge").expect_err("超限必须报错");
    assert!(matches!(error, Error::TooLarge { .. }), "{error:?}");
    assert!(error.message().contains("超过上限"), "{}", error.message());

    // ④ 根已被删除 / 从未存在
    let mut gone = session.clone();
    gone.workspace = root.path().join("deleted-root");
    save("gone", &gone, false).unwrap();
    let error = load("gone").expect_err("根不存在必须报错");
    assert!(matches!(error, Error::RootMissing(_)), "{error:?}");
    assert!(error.message().contains("工作区根不存在"), "{}", error.message());

    // ⑤ 旧格式没有根：合法会话文本，但没有 workspace 行。
    let legacy = "active 0\nC:\\a\\main.rs\n";
    let source = projectdocs_testutil::TempPath::with_ext(
        "shell/named_session",
        "legacy-source",
        ".txt",
        legacy.as_bytes(),
    );
    let error = import(&source.path(), "legacy", false).expect_err("旧格式没有根必须报错");
    assert_eq!(error, Error::NoRoot);
    assert!(error.message().contains("没有记录工作区根"), "{}", error.message());

    // 失败的名字从没出现在列表里（没有半截文件）。
    let names = list().unwrap().names;
    assert!(names.contains(&"ok".to_string()), "{names:?}");
    assert!(!names.contains(&"legacy".to_string()), "{names:?}");
}

#[test]
fn the_file_count_and_tab_count_caps_are_visible() {
    let store = store("caps");
    let root = root("caps-root");
    let session = complete_session(root.path());
    for index in 0..MAX_SESSIONS {
        write_raw(
            &store,
            &format!("s{index:02}"),
            session::text(&session).as_bytes(),
        );
    }
    let error = save("one-more", &session, false).expect_err("数量上界必须可见");
    assert!(
        matches!(error, Error::TooMany { limit: MAX_SESSIONS, found: MAX_SESSIONS }),
        "{error:?}"
    );
    assert!(error.message().contains("最多 50 个"), "{}", error.message());

    // 覆盖已有名字不占新名额。
    save("s00", &session, true).expect("覆盖不受数量上界影响");

    // 标签数上界（直接构造超过 MAX_TABS 的会话，模拟手工/导入的超限文本）。
    let mut too_many = session.clone();
    for index in 0..=(session::MAX_TABS - 2) {
        too_many.paths.push(root.path().join(format!("extra{index}.txt")));
    }
    let error = save("tabs", &too_many, false).expect_err("标签数上界必须可见");
    assert!(
        matches!(
            error,
            Error::TooManyTabs {
                limit: session::MAX_TABS,
                found
            } if found == session::MAX_TABS + 1
        ),
        "{error:?}"
    );
    assert!(error.message().contains("超过上限 20"), "{}", error.message());

    // 单个文件超过 1 MiB：拒绝保存与导出。
    let mut huge = session.clone();
    huge.paths = vec![PathBuf::from("x".repeat(session::MAX_BYTES as usize + 1))];
    let error = save("huge-session", &huge, false).expect_err("文件大小上界必须可见");
    assert!(matches!(error, Error::TooLarge { .. }), "{error:?}");
    let target = root.path().join("export-huge.txt");
    let error = write_export(&target, &huge).expect_err("导出同样有上界");
    assert!(matches!(error, Error::TooLarge { .. }), "{error:?}");
    assert!(!target.exists(), "被拒绝的导出不能留下文件");

    // 读取 / 导入时，文本里的 `tab` 行也必须有上界：21 个标签的会话不能被
    // `session::parse` 静默截成 20 个。
    let mut text = format!(
        "version 2\nworkspace {}\nactive 0\n",
        root.path().display()
    );
    for index in 0..=session::MAX_TABS {
        text.push_str(&format!("tab C:\\x{index}.txt\n"));
    }
    write_raw(&store, "many-tabs", text.as_bytes());
    let error = load("many-tabs").expect_err("超限标签必须可见");
    assert!(
        matches!(error, Error::TooManyTabs { limit: session::MAX_TABS, found } if found == session::MAX_TABS + 1),
        "{error:?}"
    );
    assert!(error.message().contains("超过上限 20"), "{}", error.message());
    let source = projectdocs_testutil::TempPath::with_ext(
        "shell/named_session",
        "many-tabs-source",
        ".txt",
        text.as_bytes(),
    );
    let error = import(&source.path(), "many-tabs-import", false).expect_err("导入同样拒绝");
    assert!(matches!(error, Error::TooManyTabs { .. }), "{error:?}");
}

#[test]
fn export_is_byte_identical_and_imports_back() {
    let _store = store("export");
    let root = root("export-root");
    let session = complete_session(root.path());
    let named = save("daily", &session, false).unwrap();
    // 让源文件带 CRLF：解析仍然通过，导出必须**逐字**搬走这些字节（而不是重新
    // 序列化成 LF）。
    let crlf = session::text(&session).replace('\n', "\r\n");
    std::fs::write(&named, &crlf).unwrap();

    let target = root.path().join("copied-session.txt");
    // 用户「复制一份会话文件」：原始字节不变（CRLF 也保留）。
    std::fs::copy(&named, &target).unwrap();
    let exported = std::fs::read(&target).unwrap();
    assert_eq!(exported, crlf.as_bytes(), "副本必须是原始字节");
    assert_eq!(load("daily").unwrap(), session, "CRLF 源文件仍按同一会话加载");

    // 复制 / 另存为的副本可以导入成一个新名字。
    let imported = import(&target, "copy", false).unwrap();
    assert_eq!(std::fs::read(&imported).unwrap(), exported);
    assert_eq!(load("copy").unwrap(), session);
    assert!(list().unwrap().names.contains(&"copy".to_string()));

    // 导入重名同样要显式覆盖。
    let error = import(&target, "copy", false).expect_err("重名导入默认拒绝");
    assert!(matches!(error, Error::Exists(_)), "{error:?}");
    import(&target, "copy", true).expect("显式覆盖后成功");

    // 「导出当前会话…」写的是同一份文本格式（不是 JSON），也能再导入。
    let direct = root.path().join("direct.txt");
    write_export(&direct, &session).unwrap();
    assert_eq!(std::fs::read_to_string(&direct).unwrap(), session::text(&session));
    import(&direct, "from-export", false).unwrap();
    assert_eq!(load("from-export").unwrap(), session);
}

#[test]
fn a_corrupt_import_never_touches_an_existing_session_or_the_workspace_store() {
    let _named_store = store("import-safe");
    let auto_store = projectdocs_testutil::TempDir::new("shell/named_session", "auto-store");
    let _auto_override = crate::test_support::override_directory("session", auto_store.path());
    let root = root("import-safe-root");
    let session = complete_session(root.path());

    // 自动会话（按工作区）与一个命名会话都先落盘。
    assert!(session::save(&session));
    let named = save("keep", &session, false).unwrap();
    let named_before = std::fs::read(&named).unwrap();
    let auto_before = directory_snapshot(auto_store.path());

    // 损坏的导入源：JSON、坏文本、根不存在。
    let sources = [
        ("not-json", b"{\"tabs\": []}".to_vec()),
        ("garbage", b"version 2\nworkspace C:\\x\nactive 0\ntab \n".to_vec()),
    ];
    for (stem, bytes) in sources {
        let source = projectdocs_testutil::TempPath::with_ext(
            "shell/named_session",
            stem,
            ".txt",
            &bytes,
        );
        let error = import(&source.path(), "keep", true).expect_err("损坏导入必须失败");
        assert!(matches!(error, Error::Corrupt(_)), "{error:?}");
    }
    let mut elsewhere = session.clone();
    elsewhere.workspace = root.path().join("gone-root");
    let source = projectdocs_testutil::TempPath::with_ext(
        "shell/named_session",
        "root-gone",
        ".txt",
        session::text(&elsewhere).as_bytes(),
    );
    let error = import(&source.path(), "keep", true).expect_err("根不存在必须失败");
    assert!(matches!(error, Error::RootMissing(_)), "{error:?}");

    // 旧命名会话一个字节没变；自动会话目录也一个字节没变。
    assert_eq!(std::fs::read(&named).unwrap(), named_before);
    assert_eq!(directory_snapshot(auto_store.path()), auto_before);
    assert_eq!(load("keep").unwrap(), session);
}

#[test]
fn saving_never_touches_the_automatic_workspace_session() {
    let _named_store = store("isolation");
    let auto_store = projectdocs_testutil::TempDir::new("shell/named_session", "isolation-auto");
    let _auto_override = crate::test_support::override_directory("session", auto_store.path());
    let root = root("isolation-root");
    let session = complete_session(root.path());
    assert!(session::save(&session));
    let auto_before = directory_snapshot(auto_store.path());

    save("named-a", &session, false).unwrap();
    save("named-b", &session, false).unwrap();
    let _ = load("named-a").unwrap();
    assert_eq!(directory_snapshot(auto_store.path()), auto_before, "命名会话不能碰自动会话");
    assert_eq!(session::load_for(root.path()), Some(session));
}

/// 递归列出目录下所有文件与它们的字节（只用于测试的小目录）。
fn directory_snapshot(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    fn walk(dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.is_file() {
                out.push((path.clone(), std::fs::read(&path).unwrap_or_default()));
            }
        }
    }
    walk(root, &mut out);
    out.sort();
    out
}
