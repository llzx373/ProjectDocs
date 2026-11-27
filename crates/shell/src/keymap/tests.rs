use super::*;

#[test]
fn every_action_has_a_key_a_label_and_a_command() {
    for a in ACTIONS {
        assert!(!a.key().is_empty());
        assert!(!a.label().is_empty());
        assert_eq!(Action::from_key(a.key()), Some(*a));
        // 命令是同一份清单：能构造出来即可（行为由 `commands` 的测试负责）。
        let _ = a.command();
    }
    // 缺省组合键互不相同 —— 否则「缺省」自己就有冲突。
    let mut seen = std::collections::HashMap::new();
    for a in ACTIONS {
        assert!(
            seen.insert(a.default_chord(), *a).is_none(),
            "{} 的缺省组合键与 {:?} 重复",
            a.key(),
            seen.get(&a.default_chord())
        );
    }
}

#[test]
fn chords_round_trip_through_text() {
    for (text, chord) in [
        ("ctrl+s", Chord::ctrl(0x53)),
        ("Ctrl+Shift+Z", Chord::ctrl_shift(0x5A)),
        ("shift+ctrl+f", Chord::ctrl_shift(0x46)),
        ("alt+f4", Chord {
            vk: 0x73,
            ctrl: false,
            shift: false,
            alt: true,
        }),
        ("ctrl+comma", Chord::ctrl(0xBC)),
        ("tab", Chord::parse("tab").unwrap()),
    ] {
        assert_eq!(Chord::parse(text), Some(chord), "{text}");
        assert_eq!(Chord::parse(&chord.display()), Some(chord), "{}", chord.display());
    }
    assert_eq!(Chord::parse("ctrl+"), None);
    assert_eq!(Chord::parse("ctrl+ab"), None);
    assert_eq!(Chord::parse("ctrl+nope"), None);
    assert_eq!(Chord::parse("ctrl+f13"), None);
    assert_eq!(Chord::parse("ctrl+n"), Some(Chord::ctrl(0x4E)));
}

#[test]
fn custom_text_parses_into_bindings_and_issues() {
    let (b, issues) = parse_custom("ctrl+shift+p=quick_open; alt+1 = find ;bad;ctrl+?=save;ctrl+s=nope");
    assert_eq!(b.len(), 2, "只收两行合法的");
    assert_eq!(b[0].action, Action::QuickOpen);
    assert_eq!(b[1].action, Action::Find);
    assert_eq!(issues.len(), 3, "三行坏数据都要如实报");
    assert!(matches!(issues[0], Issue::Syntax(_)));
    assert!(matches!(issues[1], Issue::BadChord(_)));
    assert!(matches!(issues[2], Issue::UnknownAction(_)));
    // 空串 / 只有分隔符 → 空报告。
    assert_eq!(Report::from_text("").summary(), "空");
    assert_eq!(Report::from_text(" ; ; ").summary(), "空");
}

#[test]
fn conflicts_are_reported_once_per_chord() {
    let report = Report::from_text("ctrl+p=quick_open;ctrl+p=find;ctrl+p=save;alt+s=save_as");
    assert_eq!(report.conflicts.len(), 1);
    assert_eq!(report.conflicts[0].chord, Chord::ctrl(0x50));
    assert_eq!(
        report.conflicts[0].actions,
        vec![Action::QuickOpen, Action::Find, Action::Save]
    );
    // 同一个动作写两遍不算冲突（也算一条冗余，但仍不报冲突）。
    let report = Report::from_text("ctrl+p=quick_open;ctrl+p=quick_open");
    assert!(report.conflicts.is_empty());
    assert_eq!(report.summary(), "2 条");
}

#[test]
fn the_report_summary_counts_bindings_issues_and_conflicts() {
    let report = Report::from_text("ctrl+p=quick_open;ctrl+p=find;bad");
    assert_eq!(report.summary(), "2 条，1 行写错，1 处冲突");
    assert!(report.issues[0].message().contains("不是"));
    assert!(report.conflicts[0].actions.len() == 2);
}

#[test]
fn modifierless_bindings_are_rejected_and_resolve_only_installs_ok() {
    let report = Report::from_text("f2=save;ctrl+shift+u=undo");
    assert_eq!(report.bindings.len(), 1, "f2 会抢正文输入，必须拒收");
    assert!(matches!(report.issues[0], Issue::NeedsModifier(_)));

    set_custom("ctrl+shift+u=undo");
    assert_eq!(resolve(0x55, true, true, false), Some(Action::Undo));
    assert_eq!(resolve(0x55, true, false, false), None);
    assert_eq!(resolve(0x55, false, true, false), None, "无 Ctrl/Alt 不查自定义");
    set_custom("");
    assert!(custom_bindings().is_empty());
    assert_eq!(resolve(0x55, true, true, false), None);
}
#[test]
fn the_vscode_preset_switches_tabs_with_page_keys() {
    assert_eq!(Preset::from_key("default"), Preset::Default);
    assert_eq!(Preset::from_key("vscode"), Preset::Vscode);
    assert_eq!(Preset::from_key("nope"), Preset::Default, "未知名字回落缺省");
    assert_eq!(Preset::default().key(), "default");
    assert_eq!(Preset::Vscode.label(), "VS Code 风格");
    // Ctrl+Tab（0x09）在 vscode 组被取消；Ctrl+PageDown / PageUp 接管。
    assert_eq!(
        preset_override(Preset::Vscode, 0x09, true, false, false),
        Override::Suppress
    );
    assert_eq!(
        preset_override(Preset::Vscode, 0x22, true, false, false),
        Override::Run(Action::NextTab)
    );
    assert_eq!(
        preset_override(Preset::Vscode, 0x21, true, false, false),
        Override::Run(Action::PrevTab)
    );
    assert_eq!(
        preset_override(Preset::Default, 0x09, true, false, false),
        Override::NotHandled
    );
    assert_eq!(
        preset_override(Preset::Vscode, 0x53, true, false, false),
        Override::NotHandled,
        "Ctrl+S 不受预设影响"
    );
}