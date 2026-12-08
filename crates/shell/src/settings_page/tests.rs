//! 设置页 P1 的纯逻辑测试：收集 / 过滤 / 分类 / 滚动 / 布局 / 收键。
//!
//! 这一层**不碰 Win32**（`key_action` 只用 `VK_*` 常量），所以下面每一条都能在
//! 无屏幕环境里跑 —— 这正是把设置页拆成 `settings_page` 与 `view` 两半的理由。

use super::*;
use crate::app::WrapPref;
use crate::chrome_mode::ChromeMode;
use crate::indent::Prefs;
use crate::theme::ThemeName;

fn default_live() -> Live {
    Live {
        theme: ThemeName::DEFAULT,
        chrome: ChromeMode::Modern,
        indent: Prefs {
            use_spaces: None,
            width: None,
        },
        wrap: WrapPref::Off,
    }
}

fn fresh_page() -> Page {
    Page::new(collect(&Env::default(), None, &default_live()))
}

fn find<'a>(items: &'a [Item], key: &str) -> &'a Item {
    items
        .iter()
        .find(|i| i.key == key)
        .unwrap_or_else(|| panic!("设置项 {key} 不在表里"))
}

// ── 收集：值 + 来源 ───────────────────────────────────────────────────────

#[test]
fn collect_covers_every_category_with_unique_keys() {
    let items = collect(&Env::default(), None, &default_live());
    for category in Category::ALL {
        assert!(
            items.iter().any(|i| i.category == category),
            "分类「{}」一项都没有",
            category.name()
        );
    }
    let mut keys: Vec<&str> = items.iter().map(|i| i.key).collect();
    keys.sort_unstable();
    let unique = keys.len();
    keys.dedup();
    assert_eq!(unique, keys.len(), "设置有重复键：{keys:?}");
    for item in &items {
        assert!(!item.key.is_empty(), "空键");
        assert!(!item.value.is_empty(), "{} 没有当前值", item.key);
        assert!(!item.default.is_empty(), "{} 没有默认值", item.key);
        assert!(!item.note.is_empty(), "{} 没有说明", item.key);
    }
}

#[test]
fn convert_limit_reports_env_then_file_then_default() {
    let env = Env::from_pairs(&[("PDC_CONVERT_LIMIT_MB", "64")]);
    let items = collect(&env, Some(&crate::settings::Settings::parse("convert_limit_mb=2048\n")), &default_live());
    let limit = find(&items, "convert_limit_mb");
    assert_eq!(limit.value, "64 MB");
    assert_eq!(limit.source, Source::Env, "环境变量必须压过设置文件");

    let items = collect(&Env::default(), Some(&crate::settings::Settings::parse("convert_limit_mb=2048\n")), &default_live());
    let limit = find(&items, "convert_limit_mb");
    assert_eq!(limit.value, "2048 MB");
    assert_eq!(limit.source, Source::File);

    let items = collect(&Env::default(), None, &default_live());
    let limit = find(&items, "convert_limit_mb");
    assert_eq!(limit.value, "1024 MB");
    assert_eq!(limit.source, Source::Default);
}

#[test]
fn invalid_convert_limit_falls_back_to_the_next_source() {
    // 环境变量是 0（非法）→ 用设置文件的 8；设置文件也是 0 → 用默认。
    let env = Env::from_pairs(&[("PDC_CONVERT_LIMIT_MB", "0")]);
    let items = collect(&env, Some(&crate::settings::Settings::parse("convert_limit_mb=8\n")), &default_live());
    assert_eq!(find(&items, "convert_limit_mb").value, "8 MB");
    let items = collect(&env, Some(&crate::settings::Settings::parse("convert_limit_mb=0\n")), &default_live());
    assert_eq!(find(&items, "convert_limit_mb").value, "1024 MB");
    assert_eq!(find(&items, "convert_limit_mb").source, Source::Default);
}

#[test]
fn theme_source_tracks_env_default_and_f6() {
    // ① 环境变量与屏幕一致 → 环境变量。
    let env = Env::from_pairs(&[("PDC_THEME", "monokai")]);
    let live = Live {
        theme: ThemeName::parse("monokai").unwrap(),
        ..default_live()
    };
    let items = collect(&env, None, &live);
    let theme = find(&items, "theme");
    assert_eq!(theme.value, "monokai");
    assert_eq!(theme.source, Source::Env);

    // ② 没有环境变量、屏幕是默认 → 默认值。
    let items = collect(&Env::default(), None, &default_live());
    let theme = find(&items, "theme");
    assert_eq!(theme.value, "dark");
    assert_eq!(theme.source, Source::Default);

    // ③ 没有环境变量、但 F6 改过 → 当前会话（不写盘）。
    let live = Live {
        theme: ThemeName::parse("light").unwrap(),
        ..default_live()
    };
    let items = collect(&Env::default(), None, &live);
    assert_eq!(find(&items, "theme").source, Source::Runtime);

    // ④ 环境变量给了 monokai，但 F6 又改成 light → 屏幕上的才是真值。
    let env = Env::from_pairs(&[("PDC_THEME", "monokai")]);
    let items = collect(&env, None, &live);
    let theme = find(&items, "theme");
    assert_eq!(theme.value, "light");
    assert_eq!(theme.source, Source::Runtime);
    assert!(
        !theme.restart,
        "theme 是 Apply::Live（set_theme_named 立刻换色）：页面不能再显示「（重启）」"
    );

    let file = crate::settings::Settings::parse("theme=light\n");
    let items = collect(&Env::default(), Some(&file), &live);
    assert_eq!(find(&items, "theme").source, Source::File);
}

#[test]
fn indent_values_track_the_environment() {
    let env = Env::from_pairs(&[("PDC_USE_SPACES", "tabs"), ("PDC_TAB_WIDTH", "8")]);
    let live = Live {
        indent: Prefs {
            use_spaces: Some(false),
            width: Some(8),
        },
        ..default_live()
    };
    let items = collect(&env, None, &live);
    let style = find(&items, "indent.style");
    assert_eq!(style.value, "Tab");
    assert_eq!(style.source, Source::Env);
    let width = find(&items, "indent.width");
    assert_eq!(width.value, "8 空格");
    assert_eq!(width.source, Source::Env);
    // 显示宽度是另一个键，且与插入宽度是两件事（显示仍按项目常量）。
    assert_eq!(
        find(&items, "tab_width").value,
        format!("{} 列", projectdocs_text::TAB_WIDTH)
    );

    let items = collect(&Env::default(), None, &default_live());
    assert_eq!(find(&items, "indent.style").value, "按语言");
    assert_eq!(find(&items, "indent.style").source, Source::Default);
    assert_eq!(find(&items, "indent.width").source, Source::Default);
}

#[test]
fn wrap_value_reflects_the_session_preference() {
    for (pref, want, source) in [
        (WrapPref::Off, "关", Source::Default),
        (WrapPref::Auto, "开（跟随窗口）", Source::Runtime),
        (WrapPref::Fixed(90), "开（固定 90 列）", Source::Runtime),
    ] {
        let live = Live {
            wrap: pref,
            ..default_live()
        };
        let items = collect(&Env::default(), None, &live);
        let wrap = find(&items, "wrap");
        assert_eq!(wrap.value, want);
        assert_eq!(wrap.source, source);
    }
    let file = crate::settings::Settings::parse("wrap=true\n");
    let live = Live {
        wrap: WrapPref::Auto,
        ..default_live()
    };
    let items = collect(&Env::default(), Some(&file), &live);
    assert_eq!(find(&items, "wrap").source, Source::File);
}

#[test]
fn every_planned_item_is_honestly_marked() {
    let items = collect(&Env::default(), None, &default_live());
    for item in &items {
        let planned = item.source == Source::NotImplemented;
        if planned {
            assert!(
                item.value.contains("未实现") || item.value.contains("未接线"),
                "{} 标了「未接线」，但当前值 {:?} 没说清楚",
                item.key,
                item.value
            );
        } else {
            assert!(
                !item.value.contains("未实现") && !item.value.contains("未接线"),
                "{} 的值说「未实现」，来源却是 {:?}",
                item.key,
                item.source
            );
        }
    }
    // 「未接线」清单**现在是空的**：最后一项 `auto_indent` 已于 2026-12-08 接线
    // （启动读设置 / 设置页改值 / `editor::newline` 三条路径，见 CHANGELOG 0.1.1）。
    //
    // 这条断言刻意反过来钉住：**一旦有人把某个项标成 `NotImplemented`，就必须同时
    // 给出「未接线」的字样**（上面那个循环已经逐项检查了），而这里保证「没有项
    // 悄悄落进这一档」。机制本身保留 —— 见 `Builder::planned` 的说明。
    let planned: Vec<&str> = items
        .iter()
        .filter(|i| i.source == Source::NotImplemented)
        .map(|i| i.key)
        .collect();
    assert!(
        planned.is_empty(),
        "现在没有计划项：{:?} 不该标「未接线」",
        planned
    );
}

#[test]
fn source_labels_are_stable() {
    for (source, label) in [
        (Source::Env, "环境变量"),
        (Source::File, "设置文件"),
        (Source::Default, "默认值"),
        (Source::Runtime, "当前会话"),
        (Source::Builtin, "内置常量"),
        (Source::NotImplemented, "未接线"),
        (Source::Invalid, "非法值（按默认）"),
    ] {
        assert_eq!(source.label(), label);
    }
}

// ── 过滤 / 分类 / 选中 / 滚动 ─────────────────────────────────────────────

#[test]
fn filter_matches_key_value_note_and_category() {
    let mut page = fresh_page();
    assert_eq!(page.focus(), Focus::Search);

    // 键名
    assert!(page.char('c'));
    assert!(page.char('o'));
    assert!(page.char('n'));
    assert!(page.char('v'));
    assert!(
        page.visible()
            .iter()
            .all(|i| page.items()[*i].key.contains("conv")),
        "`conv` 只该命中 convert_limit_mb，实际：{:?}",
        page.visible()
            .iter()
            .map(|i| page.items()[*i].key)
            .collect::<Vec<_>>()
    );

    // 分类名：搜「键位」应命中键位分类里的项（说明里没有「键位」两个字）。
    let mut page = fresh_page();
    for c in "键位".chars() {
        assert!(page.char(c));
    }
    assert!(!page.is_empty(), "分类名必须参与匹配");
    assert!(page
        .visible()
        .iter()
        .any(|i| page.items()[*i].category == Category::Keys));
}

#[test]
fn filter_is_case_insensitive_for_ascii() {
    let mut page = fresh_page();
    for c in "Theme".chars() {
        page.char(c);
    }
    assert!(page
        .visible()
        .iter()
        .any(|i| page.items()[*i].key == "theme"));
}

#[test]
fn switching_category_filters_and_resets_the_selection() {
    let mut page = fresh_page();
    page.move_selection(5, 10);
    assert_eq!(page.selected(), 5);

    let saving = Category::Saving.index() + 1;
    assert!(page.set_category(saving));
    assert_eq!(page.category(), saving);
    assert_eq!(page.selected(), 0, "换分类必须回到第一项");
    assert_eq!(page.first_row(), 0);
    assert!(page
        .visible()
        .iter()
        .all(|i| page.items()[*i].category == Category::Saving));
    assert!(!page.visible().is_empty());

    // 再选同一个分类：没有变化（调用方据此决定要不要重画）。
    assert!(!page.set_category(saving));

    // 「全部」把每一条都放回来（查询为空时）。
    assert!(page.set_category(0));
    assert_eq!(page.len(), page.items().len());

    // 循环切换：从「全部」向左 → 最后一个分类；向右绕回「全部」。
    assert!(page.switch_category(-1));
    assert_eq!(page.category(), Category::COUNT);
    assert!(page.switch_category(1));
    assert_eq!(page.category(), 0);
}

#[test]
fn category_counts_follow_the_query() {
    let mut page = fresh_page();
    let before = page.counts();
    assert_eq!(before.len(), Category::COUNT + 1);
    assert_eq!(before[0], page.items().len(), "空查询时「全部」= 项数");
    assert!(
        before[1..].iter().sum::<usize>() == before[0],
        "分类计数之和必须等于总数"
    );

    for c in "wrap".chars() {
        page.char(c);
    }
    let after = page.counts();
    assert!(after[0] < before[0], "过滤之后总数必须变小");
    assert_eq!(after[0], page.len());
    assert!(
        after[Category::Editor.index() + 1] >= 1,
        "wrap 属于编辑器分类"
    );
}

#[test]
fn focus_cycles_search_categories_list_and_back() {
    let mut page = fresh_page();
    assert_eq!(page.focus(), Focus::Search, "默认焦点在搜索框");
    assert!(page.cycle_focus(1));
    assert_eq!(page.focus(), Focus::Categories);
    assert!(page.cycle_focus(1));
    assert_eq!(page.focus(), Focus::List);
    assert!(page.cycle_focus(1));
    assert_eq!(page.focus(), Focus::Search, "循环回搜索框");
    assert!(page.cycle_focus(-1));
    assert_eq!(page.focus(), Focus::List, "Shift+Tab 反向");
    // 点击式的直接设焦点。
    assert!(page.set_focus(Focus::Categories));
    assert_eq!(page.focus(), Focus::Categories);
    assert!(!page.set_focus(Focus::Categories), "设成同一个焦点 = 没变化");
}

#[test]
fn typing_only_goes_into_the_query_when_the_search_box_has_focus() {
    let mut page = fresh_page();
    assert!(page.set_focus(Focus::List));
    assert!(!page.char('x'), "列表有焦点时字符必须被吞掉");
    assert_eq!(page.query(), "");
    assert!(page.set_focus(Focus::Categories));
    assert!(!page.char('y'), "分类列有焦点时字符也被吞掉");
    assert_eq!(page.query(), "");
    assert!(page.set_focus(Focus::Search));
    assert!(page.char('z'));
    assert_eq!(page.query(), "z");
}

#[test]
fn backspace_only_edits_the_query_and_stops_at_empty() {
    let mut page = fresh_page();
    assert!(!page.backspace(), "空查询时退格无事可做");
    page.char('a');
    assert_eq!(page.query(), "a");
    assert!(page.backspace());
    assert_eq!(page.query(), "");
    assert!(!page.backspace());
}

#[test]
fn no_match_leaves_an_empty_list_without_panicking() {
    let mut page = fresh_page();
    for c in "zzzzzz".chars() {
        page.char(c);
    }
    assert!(page.is_empty());
    assert_eq!(page.len(), 0);
    assert_eq!(page.selected_item(), None);
    assert!(!page.move_selection(1, 10));
    assert!(!page.end(10));
    // 换回「全部」也不该恢复 —— 查询还在。
    page.set_category(0);
    assert!(page.is_empty());
}

#[test]
fn page_move_keeps_the_selection_inside_the_visible_window() {
    let mut page = fresh_page();
    let capacity = 5;
    assert!(page.move_selection(10, capacity));
    assert_eq!(page.selected(), 10);
    assert_eq!(page.first_row(), 6, "选中项在最下面一行时窗口跟到 6");
    assert!(page.selected() < page.first_row() + capacity);
    assert!(page.selected() >= page.first_row());

    assert!(page.home(capacity));
    assert_eq!(page.selected(), 0);
    assert_eq!(page.first_row(), 0, "回到第一项时窗口也要回顶");

    assert!(page.end(capacity));
    assert_eq!(page.selected(), page.len() - 1);
    assert!(page.selected() < page.first_row() + capacity);

    // 上移一个：窗口不动（还在可见范围里）。
    let first = page.first_row();
    assert!(page.move_selection(-1, capacity));
    assert_eq!(page.first_row(), first);

    // `Page` 按一屏走。
    assert!(page.home(capacity));
    assert!(page.page(1, capacity));
    assert_eq!(page.selected(), capacity);
    assert_eq!(page.first_row(), 1);
}

#[test]
fn key_actions_cover_every_documented_key() {
    use windows::Win32::UI::Input::KeyboardAndMouse as K;
    // (vk, ctrl, shift, focus) → 期望动作。
    let cases = [
        (K::VK_ESCAPE.0, false, false, Focus::Search, Action::Escape),
        (K::VK_OEM_COMMA.0, true, false, Focus::Search, Action::Escape),
        (K::VK_TAB.0, false, false, Focus::Search, Action::Focus(1)),
        (K::VK_TAB.0, false, true, Focus::Search, Action::Focus(-1)),
        (K::VK_UP.0, false, false, Focus::List, Action::Move(-1)),
        (K::VK_DOWN.0, false, false, Focus::Categories, Action::Move(1)),
        (K::VK_PRIOR.0, false, false, Focus::Search, Action::Page(-1)),
        (K::VK_NEXT.0, false, false, Focus::Search, Action::Page(1)),
        (K::VK_HOME.0, false, false, Focus::List, Action::Home),
        (K::VK_END.0, false, false, Focus::List, Action::End),
        // 左右键的含义随焦点走：分类列切分类、列表改值、搜索框吞掉。
        (K::VK_LEFT.0, false, false, Focus::Categories, Action::Category(-1)),
        (K::VK_RIGHT.0, false, false, Focus::Categories, Action::Category(1)),
        (K::VK_LEFT.0, false, false, Focus::List, Action::Adjust(-1)),
        (K::VK_RIGHT.0, false, false, Focus::List, Action::Adjust(1)),
        (K::VK_LEFT.0, false, false, Focus::Search, Action::Swallow),
        (K::VK_RETURN.0, false, false, Focus::List, Action::Activate),
        (K::VK_BACK.0, false, false, Focus::Search, Action::Backspace),
        (K::VK_S.0, true, false, Focus::List, Action::Swallow),
    ];
    for (vk, ctrl, shift, focus, want) in cases {
        assert_eq!(
            key_action(vk, ctrl, shift, false, focus),
            want,
            "vk=0x{vk:02X} focus={focus:?}"
        );
    }
    // 裸逗号是字符而不是快捷键（它要走 `WM_CHAR` 进搜索词）。
    assert_eq!(
        key_action(K::VK_OEM_COMMA.0, false, false, false, Focus::Search),
        Action::Swallow
    );
}

#[test]
fn apply_reports_navigation_changes_and_never_edits_itself() {
    let mut page = fresh_page();
    assert_eq!(page.apply(Action::Escape, 10), Outcome::None);
    assert_eq!(page.apply(Action::Move(1), 10), Outcome::Changed);
    assert_eq!(page.selected(), 1);
    assert_eq!(page.apply(Action::Home, 10), Outcome::Changed);
    assert_eq!(page.selected(), 0);
    assert_eq!(page.apply(Action::Category(1), 10), Outcome::Changed);
    assert_eq!(page.category(), 1);
    assert_eq!(page.apply(Action::Swallow, 10), Outcome::None);
    // `Enter` 在搜索框里 = 把焦点交给列表（不是改值）。
    assert_eq!(page.apply(Action::Activate, 10), Outcome::Changed);
    assert_eq!(page.focus(), Focus::List);
}

// ── 编辑（P2）─────────────────────────────────────────────────────────────

use crate::settings_schema::{Apply, Value};

/// 把查询设成 `needle` 并把焦点交给列表（测试里选中某一项的最短路径）。
fn focus_item(page: &mut Page, needle: &str) {
    page.set_focus(Focus::Search);
    for c in needle.chars() {
        page.char(c);
    }
    page.set_focus(Focus::List);
}

fn edit_of(outcome: Outcome) -> Edit {
    match outcome {
        Outcome::Edit(edit) => edit,
        other => panic!("期望一次 Edit，得到 {other:?}"),
    }
}

#[test]
fn adjusting_a_value_returns_an_edit_and_only_commit_changes_the_row() {
    let mut page = fresh_page();
    focus_item(&mut page, "theme");
    assert_eq!(page.selected_item().unwrap().key, "theme");
    let before = page.selected_item().unwrap().clone();
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.key, "theme");
    assert_eq!(edit.value, Value::Enum("light"));
    assert_eq!(edit.apply, Apply::Live);
    // 还没 commit：页面上的值必须没变（写盘失败时屏幕就得是原值）。
    assert_eq!(page.selected_item().unwrap(), &before);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "light");
    assert_eq!(page.selected_item().unwrap().raw.as_deref(), Some("light"));
    assert_eq!(page.selected_item().unwrap().source, Source::File);
}

#[test]
fn enum_adjustment_wraps_and_integer_adjustment_clamps() {
    // 从第一项往回 = 最后一项。
    let mut page = fresh_page();
    focus_item(&mut page, "theme");
    let edit = edit_of(page.apply(Action::Adjust(-1), 10));
    assert_eq!(edit.value, Value::Enum("monokai"));
    // 整数到界不再变化（返回 None 而不是一个「没有变化的修改」）。
    let mut page = Page::new(collect(
        &Env::default(),
        Some(&crate::settings::Settings::parse("convert_limit_mb=1\n")),
        &default_live(),
    ));
    focus_item(&mut page, "convert_limit_mb");
    assert_eq!(page.apply(Action::Adjust(-1), 10), Outcome::None);
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Int(2));
    assert_eq!(edit.apply, Apply::NextSave);
}

#[test]
fn runtime_prefs_are_editable_ints_with_live_apply() {
    let mut page = fresh_page();
    focus_item(&mut page, "mouse_wheel_lines");
    assert_eq!(page.selected_item().unwrap().key, "mouse_wheel_lines");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Int(4));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    let item = page.selected_item().unwrap();
    assert_eq!(item.value, "4 行/格");
    assert_eq!(item.raw.as_deref(), Some("4"));
    assert_eq!(item.source, Source::File);

    let mut page = fresh_page();
    focus_item(&mut page, "caret_blink_ms");
    assert_eq!(page.selected_item().unwrap().key, "caret_blink_ms");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Int(531));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "531 ms");

    // 状态栏开关是**重启项**：同一套编辑意图、不同的应用时机。
    let mut page = fresh_page();
    focus_item(&mut page, "show_status_bar");
    assert_eq!(page.selected_item().unwrap().key, "show_status_bar");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Bool(false));
    assert_eq!(
        edit.apply,
        Apply::Restart,
        "状态栏要重算大量布局，P2 先做成诚实的重启项"
    );
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "关");
}

#[test]
fn scrollbar_width_is_an_editable_live_int_in_pixels() {
    let mut page = fresh_page();
    focus_item(&mut page, "scrollbar.width");
    assert_eq!(page.selected_item().unwrap().key, "scrollbar.width");
    assert_eq!(page.selected_item().unwrap().value, "14 px");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Int(15));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "15 px");
    assert_eq!(page.selected_item().unwrap().raw.as_deref(), Some("15"));
    assert_eq!(page.selected_item().unwrap().source, Source::File);
}

#[test]
fn font_metrics_are_live_ints_in_pixels() {
    // **切片 F2**：字号 / 行高从「需重启」改为「立即」；值仍是「N px」。
    let mut page = fresh_page();
    focus_item(&mut page, "font.size");
    assert_eq!(page.selected_item().unwrap().value, "15 px");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Int(16));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "16 px");

    let mut page = fresh_page();
    focus_item(&mut page, "font.line_height");
    assert_eq!(page.selected_item().unwrap().value, "20 px");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Int(21));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "21 px");
}

#[test]
fn font_family_cycles_through_the_whitelist_with_readable_labels() {
    let mut page = fresh_page();
    focus_item(&mut page, "font.family");
    assert_eq!(page.selected_item().unwrap().value, "Consolas");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Enum("cascadia"));
    assert_eq!(edit.apply, Apply::Restart);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "Cascadia Mono");
    assert_eq!(
        page.selected_item().unwrap().raw.as_deref(),
        Some("cascadia"),
        "文件里存的是设置值名，不是 GDI 字体名"
    );
    // 从第一项往回 = 最后一项。
    let mut page = fresh_page();
    focus_item(&mut page, "font.family");
    let edit = edit_of(page.apply(Action::Adjust(-1), 10));
    assert_eq!(edit.value, Value::Enum("courier"));
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "Courier New");
}

#[test]
fn save_targets_cycle_through_the_documented_names() {
    let mut page = fresh_page();
    focus_item(&mut page, "save_encoding_target");
    assert_eq!(
        page.selected_item().unwrap().value,
        "自动（保持源编码）"
    );
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Enum("utf8"));
    assert_eq!(edit.apply, Apply::NextOpen);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "UTF-8");
    assert_eq!(page.selected_item().unwrap().raw.as_deref(), Some("utf8"));

    let mut page = fresh_page();
    focus_item(&mut page, "save_eol_target");
    assert_eq!(page.selected_item().unwrap().value, "自动（保持源行尾）");
    let edit = edit_of(page.apply(Action::Adjust(-1), 10));
    assert_eq!(edit.value, Value::Enum("cr"));
    assert_eq!(edit.apply, Apply::NextOpen);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "CR");
}

#[test]
fn backup_settings_are_editable_and_live() {
    let mut page = fresh_page();
    focus_item(&mut page, "backup_on_exit");
    assert_eq!(page.selected_item().unwrap().value, "开");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Bool(false));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "关");

    let mut page = fresh_page();
    focus_item(&mut page, "backup_keep_days");
    assert_eq!(page.selected_item().unwrap().value, "30 天");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Int(31));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "31 天");
}

#[test]
fn save_cleanup_toggles_are_editable_and_live() {
    let mut page = fresh_page();
    focus_item(&mut page, "trim_trailing_whitespace_on_save");
    assert_eq!(page.selected_item().unwrap().value, "关");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Bool(true));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "开");

    let mut page = fresh_page();
    focus_item(&mut page, "ensure_final_newline");
    assert_eq!(page.selected_item().unwrap().value, "关");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Bool(true));
    assert_eq!(edit.apply, Apply::Live);
}

#[test]
fn autosave_settings_are_editable_and_live() {
    let mut page = fresh_page();
    focus_item(&mut page, "auto_save");
    assert_eq!(page.selected_item().unwrap().value, "关");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Enum("after_delay"));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "停止输入后");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Enum("on_focus_lost"));
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "失焦时");

    let mut page = fresh_page();
    focus_item(&mut page, "auto_save_ms");
    assert_eq!(page.selected_item().unwrap().value, "1000 ms");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Int(1001));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "1001 ms");
}

#[test]
fn p4_recent_and_tree_settings_are_editable_and_live() {
    let mut page = fresh_page();
    focus_item(&mut page, "recent.max");
    assert_eq!(page.selected_item().unwrap().value, "30 条");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Int(31));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "31 条");

    let mut page = fresh_page();
    focus_item(&mut page, "tree.refresh_on_activate");
    assert_eq!(page.selected_item().unwrap().value, "开");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Bool(false));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "关");
}

#[test]
fn search_defaults_are_editable_and_live() {
    let mut page = fresh_page();
    focus_item(&mut page, "search.default_case_sensitive");
    assert_eq!(page.selected_item().unwrap().value, "关");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Bool(true));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "开");

    let mut page = fresh_page();
    focus_item(&mut page, "search.default_regex");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Bool(true));
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "开");
}

#[test]
fn tabs_close_button_mode_is_editable_and_live() {
    let mut page = fresh_page();
    focus_item(&mut page, "tabs.close_button");
    assert_eq!(page.selected_item().unwrap().value, "活动 + 悬停");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Enum("always"));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "始终");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Enum("hover"));
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "仅悬停");
    // 再往回一项回到缺省。
    let edit = edit_of(page.apply(Action::Adjust(-1), 10));
    assert_eq!(edit.value, Value::Enum("always"));
    assert!(page.commit_edit(&edit));
    let edit = edit_of(page.apply(Action::Adjust(-1), 10));
    assert_eq!(edit.value, Value::Enum("active"));
    assert!(page.commit_edit(&edit));
}

#[test]
fn sidebar_width_is_editable_and_live() {
    let mut page = fresh_page();
    focus_item(&mut page, "sidebar.width");
    assert_eq!(page.selected_item().unwrap().value, "240 px（文件树）");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Int(241));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "241 px（文件树）");
}

#[test]
fn preview_width_is_editable_and_live() {
    let mut page = fresh_page();
    focus_item(&mut page, "preview.width");
    assert_eq!(page.selected_item().unwrap().value, "560 px");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Int(561));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "561 px");
}

#[test]
fn preview_sync_scroll_is_editable_and_live() {
    let mut page = fresh_page();
    focus_item(&mut page, "preview.sync_scroll");
    assert_eq!(page.selected_item().unwrap().value, "开");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Bool(false));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "关");
}

#[test]
fn search_max_hits_is_editable_and_live() {
    let mut page = fresh_page();
    focus_item(&mut page, "search.max_hits");
    assert_eq!(page.selected_item().unwrap().value, "1000000 处");
    let edit = edit_of(page.apply(Action::Adjust(-1), 10));
    assert_eq!(edit.value, Value::Int(999999));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "999999 处");
}

#[test]
fn tabs_show_single_is_editable_and_live() {
    let mut page = fresh_page();
    focus_item(&mut page, "tabs.show_single");
    assert_eq!(page.selected_item().unwrap().value, "关");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Bool(true));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "开");
}

#[test]
fn tabs_max_visible_is_editable_and_live() {
    let mut page = fresh_page();
    focus_item(&mut page, "tabs.max_visible");
    assert_eq!(page.selected_item().unwrap().value, "20 个");
    let edit = edit_of(page.apply(Action::Adjust(-1), 10));
    assert_eq!(edit.value, Value::Int(19));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "19 个");
}

#[test]
fn remember_geometry_is_editable_and_live() {
    let mut page = fresh_page();
    focus_item(&mut page, "window.remember_geometry");
    assert_eq!(page.selected_item().unwrap().value, "开");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Bool(false));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "关");
}

#[test]
fn restore_session_is_editable_and_marked_restart() {
    let mut page = fresh_page();
    focus_item(&mut page, "restore_session");
    assert_eq!(page.selected_item().unwrap().value, "关");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Bool(true));
    assert_eq!(edit.apply, Apply::Restart);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "开");
    // 说明里必须如实写着「光标位置暂不恢复」。
    assert!(page
        .selected_item()
        .unwrap()
        .note
        .contains("光标位置暂不恢复"));
}

#[test]
fn search_context_lines_is_editable_and_live() {
    let mut page = fresh_page();
    focus_item(&mut page, "search.context_lines");
    assert_eq!(page.selected_item().unwrap().value, "0 行");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Int(1));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "1 行");
}

#[test]
fn chain_budgets_are_editable_and_live() {
    let mut page = fresh_page();
    focus_item(&mut page, "search.project_max_files");
    assert_eq!(page.selected_item().unwrap().value, "2000 个文件");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Int(2001));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "2001 个文件");

    let mut page = fresh_page();
    focus_item(&mut page, "search.project_max_bytes");
    assert_eq!(page.selected_item().unwrap().value, "1 MiB");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Int(2));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "2 MiB");
}

#[test]
fn tree_and_outline_data_settings_are_editable_and_live() {
    let mut page = fresh_page();
    focus_item(&mut page, "tree.respect_gitignore");
    assert_eq!(page.selected_item().unwrap().value, "开");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Bool(false));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "关");

    let mut page = fresh_page();
    focus_item(&mut page, "outline.max_bytes");
    assert_eq!(page.selected_item().unwrap().value, "1 MiB");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Int(2));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "2 MiB");
}

#[test]
fn sidebar_show_hidden_is_editable_and_live() {
    let mut page = fresh_page();
    focus_item(&mut page, "sidebar.show_hidden");
    assert_eq!(page.selected_item().unwrap().value, "关");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Bool(true));
    assert_eq!(edit.apply, Apply::Live);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "开");
}

#[test]
fn keymap_custom_shows_a_read_only_summary() {
    let mut page = fresh_page();
    focus_item(&mut page, "keymap.custom");
    assert_eq!(page.selected_item().unwrap().value, "空");
    assert_eq!(page.selected_item().unwrap().source, Source::Default);
    // 文本项没有「下一个」：`Adjust` 不会制造一个假编辑。
    assert!(matches!(
        page.apply(Action::Adjust(1), 10),
        Outcome::None
    ));
}

#[test]
fn env_sourced_items_refuse_edits_and_explain_why() {
    let env = Env::from_pairs(&[("PDC_THEME", "monokai")]);
    let live = Live {
        theme: ThemeName::parse("monokai").unwrap(),
        ..default_live()
    };
    let mut page = Page::new(collect(&env, None, &live));
    focus_item(&mut page, "theme");
    let item = page.selected_item().unwrap();
    assert_eq!(item.source, Source::Env);
    assert!(!item.editable());
    assert!(
        item.blocked_reason().unwrap().contains("环境变量"),
        "必须说明为什么改不了：{:?}",
        item.blocked_reason()
    );
    assert_eq!(page.apply(Action::Adjust(1), 10), Outcome::None);
    assert_eq!(page.apply(Action::Backspace, 10), Outcome::None);
}

#[test]
fn backspace_in_the_list_returns_the_default_edit() {
    let mut page = fresh_page();
    focus_item(&mut page, "theme");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert!(page.commit_edit(&edit));
    let reset = edit_of(page.apply(Action::Backspace, 10));
    assert_eq!(reset.value, Value::Enum("dark"));
    assert!(page.commit_edit(&reset));
    assert_eq!(page.selected_item().unwrap().source, Source::Default);
    // 已经是默认值时再按一次 = 没有变化。
    assert_eq!(page.apply(Action::Backspace, 10), Outcome::None);
}

#[test]
fn backspace_in_the_search_box_still_edits_the_query() {
    let mut page = fresh_page();
    page.char('a');
    assert_eq!(page.apply(Action::Backspace, 10), Outcome::Changed);
    assert_eq!(page.query(), "");
    // 分类列里的退格没有语义：吞掉。
    page.set_focus(Focus::Categories);
    assert_eq!(page.apply(Action::Backspace, 10), Outcome::None);
}

#[test]
fn display_value_is_the_same_format_as_the_snapshot() {
    assert_eq!(display_value("wrap", &Value::Bool(true)), "开");
    assert_eq!(display_value("wrap", &Value::Bool(false)), "关");
    assert_eq!(
        display_value("indent.style", &Value::Enum("language")),
        "按语言"
    );
    assert_eq!(display_value("indent.style", &Value::Enum("tabs")), "Tab");
    assert_eq!(display_value("indent.width", &Value::Int(8)), "8 空格");
    assert_eq!(display_value("convert_limit_mb", &Value::Int(256)), "256 MB");
    assert_eq!(display_value("theme", &Value::Enum("monokai")), "monokai");
}

#[test]
fn only_schema_backed_items_are_editable() {
    let page = fresh_page();
    let builtin = page
        .items()
        .iter()
        .find(|i| i.key == "ui_scale")
        .unwrap();
    assert!(
        !builtin.editable(),
        "字体 / 字号是 P2 后半段才接线的项（当前仍是内置常量）"
    );
    assert!(builtin.blocked_reason().unwrap().contains("内置"));
    // `auto_indent` 已于 2026-12-08 接线：现在它像别的已接线项一样可改。
    let auto_indent = page.items().iter().find(|i| i.key == "auto_indent").unwrap();
    assert!(
        auto_indent.editable(),
        "auto_indent 必须已接线（可改），不再标「未接线」"
    );
    // **切片 H3**：minimap 已接线，页面可改。
    let minimap = page.items().iter().find(|i| i.key == "minimap").unwrap();
    assert!(minimap.editable(), "minimap 必须已接线（可改）");
    // 四十个已接线的键都可改（默认来源）。
    for key in [
        "theme",
        "wrap",
        "indent.style",
        "indent.width",
        "convert_limit_mb",
        // **P2 第二轮**：两项运行时偏好。
        "mouse_wheel_lines",
        "caret_blink_ms",
        // **P2 第三轮**：行号槽开关。
        "show_line_numbers",
        // **P2 第四轮**：状态栏开关（重启生效）。
        "show_status_bar",
        // **P2 第五轮**：正文字号 / 行高（重启生效）。
        "font.size",
        "font.line_height",
        // **P2 第六轮**：字体族（重启生效）。
        "font.family",
        // **P3**：新缓冲默认保存格式（下次打开）。
        "save_encoding_target",
        "save_eol_target",
        // **P3**：备份两项（立即生效）。
        "backup_on_exit",
        "backup_keep_days",
        // **P3**：保存前整理两项（立即生效）。
        "trim_trailing_whitespace_on_save",
        "ensure_final_newline",
        // **P3**：自动保存（立即生效）。
        "auto_save",
        "auto_save_ms",
        // **P4**：最近文件条数 / 切回窗口刷新文件树（立即生效）。
        "recent.max",
        "tree.refresh_on_activate",
        // **P4**：新搜索默认值（立即生效）。
        "search.default_case_sensitive",
        "search.default_whole_word",
        "search.default_regex",
        // **P4**：标签关闭格模式（立即生效）。
        "tabs.close_button",
        // **P4**：侧栏宽度（立即生效）。
        "sidebar.width",
        // **P4**：预览宽度（立即生效）。
        "preview.width",
        // **P4**：预览跟随正文（立即生效）。
        "preview.sync_scroll",
        // **P4**：命中保留上限（立即生效）。
        "search.max_hits",
        // **P4**：单文档也显示标签槽位（立即生效）。
        "tabs.show_single",
        // **P4**：同时可见的槽位上限（立即生效）。
        "tabs.max_visible",
        // **P4**：记住窗口位置 / 尺寸（立即生效）。
        "window.remember_geometry",
        // **P4**：启动恢复上次的标签（需重启）。
        "restore_session",
        // **P4**：结果列表上下文行数（立即生效）。
        "search.context_lines",
        // **P4**：链式查询预算（立即生效）。
        "search.project_max_files",
        "search.project_max_bytes",
        // **P4**：文件树 / 大纲数据项（立即生效）。
        "tree.respect_gitignore",
        "outline.max_bytes",
        "sidebar.show_hidden",
    ] {
        let item = page.items().iter().find(|i| i.key == key).unwrap();
        assert!(item.editable(), "{key} 应该可改（来源 {:?}）", item.source);
        assert!(item.blocked_reason().is_none());
    }
}

// ── 布局与命中 ────────────────────────────────────────────────────────────

fn area(w: i32, h: i32) -> Rect {
    Rect {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    }
}

fn layout_800x600(scale: f32) -> Layout {
    let page = fresh_page();
    layout_in(
        area(800, 600),
        scale,
        34,
        20,
        Category::COUNT + 1,
        page.len(),
        page.selected(),
        page.first_row(),
        page.category(),
    )
}

#[test]
fn layout_bands_are_ordered_and_inside_the_panel() {
    let layout = layout_800x600(1.0);
    let panel = layout.panel.expect("800×600 必须给出面板");
    assert!(!layout.search.is_empty());
    assert!(!layout.footer.is_empty());
    assert!(layout.search.top >= panel.top);
    assert!(layout.search.bottom < layout.footer.top);
    assert!(layout.footer.bottom <= panel.bottom);
    assert!(layout.categories.len() >= Category::COUNT, "10 个分类行都放得下");
    let first_row = layout.rows.first().expect("至少要有一行");
    let last_row = layout.rows.last().unwrap();
    assert!(
        first_row.top >= layout.search.bottom,
        "列表不能压住搜索行"
    );
    assert!(
        last_row.bottom <= layout.footer.top,
        "列表不能压住说明行"
    );
    assert!(
        first_row.left > layout.category_column.right,
        "列表在分类列右边"
    );
    assert!(layout.category_column.width() >= 100, "分类列不能挤没了");
    assert_eq!(
        layout.capacity,
        list_capacity(panel.height(), 34, 20, 1.0),
        "布局与滚动必须用同一个容量公式"
    );
    // 行是连续的（相邻两行没有缝）：绘制时不涂底也不会露出旧像素。
    for pair in layout.rows.windows(2) {
        assert_eq!(pair[0].bottom, pair[1].top);
    }
}

#[test]
fn layout_scales_with_dpi_and_stays_consistent() {
    let a = layout_800x600(1.0);
    let b = layout_in(
        area(1600, 1200),
        2.0,
        68,
        40,
        Category::COUNT + 1,
        fresh_page().len(),
        0,
        0,
        0,
    );
    // 200% 下所有几何翻倍（±1 px 舍入），行数不变。
    assert_eq!(a.rows.len().max(1), b.rows.len().max(1));
    assert_eq!(a.categories.len(), b.categories.len());
    assert!((b.search.top - a.search.top * 2).abs() <= 2);
    assert!((b.rows[0].top - a.rows[0].top * 2).abs() <= 2);
}

#[test]
fn layout_hit_tests_use_absolute_rows() {
    let page = fresh_page();
    let layout = layout_in(
        area(800, 600),
        1.0,
        34,
        20,
        Category::COUNT + 1,
        page.len(),
        12,
        7,
        0,
    );
    let row = layout.rows[2];
    let (cx, cy) = ((row.left + row.right) / 2, (row.top + row.bottom) / 2);
    assert_eq!(layout.row_at(cx, cy), Some(7 + 2), "返回的是过滤结果里的绝对下标");
    assert_eq!(layout.row_at(row.left, row.top), Some(9), "左闭");
    assert_eq!(layout.row_at(row.left - 1, cy), None);
    assert_eq!(
        layout.row_at(cx, layout.rows.last().unwrap().bottom),
        None,
        "最后一行下面没有行"
    );

    let cat = layout.categories[3];
    let (kx, ky) = ((cat.left + cat.right) / 2, cat.top + 2);
    assert_eq!(layout.category_at(kx, ky), Some(3));
    // 分类行也是连续的：下一行的上缘就是这一行的下缘（右开区间）。
    assert_eq!(layout.category_at(kx, cat.bottom), Some(4));
    let last = layout.categories.last().unwrap();
    assert_eq!(layout.category_at(kx, last.bottom), None);

    assert!(layout.in_search(layout.search.left + 1, layout.search.top + 1));
    assert!(!layout.in_search(layout.search.left - 1, layout.search.top + 1));
    assert!(layout.contains(cx, cy));
    assert!(!layout.contains(9000, 9000));
}

#[test]
fn narrow_windows_shrink_the_category_column_instead_of_the_list() {
    let layout = layout_in(
        area(320, 400),
        1.0,
        34,
        20,
        Category::COUNT + 1,
        fresh_page().len(),
        0,
        0,
        0,
    );
    let panel = layout.panel.unwrap();
    assert!(layout.category_column.width() < CATEGORY_WIDTH);
    assert!(
        layout.rows[0].width() >= 40,
        "320 px 宽下列表还要能看（实际 {} px）",
        layout.rows[0].width()
    );
    assert!(layout.rows[0].right <= panel.right);
}

#[test]
fn empty_area_paints_nothing() {
    let layout = layout_in(
        Rect::default(),
        1.0,
        34,
        20,
        10,
        5,
        0,
        0,
        0,
    );
    assert_eq!(layout.panel, None);
    assert_eq!(layout.rows.len(), 0);
    assert_eq!(layout.row_at(0, 0), None);
}

#[test]
fn ctrl_backspace_means_reset_all() {
    use windows::Win32::UI::Input::KeyboardAndMouse as K;
    assert_eq!(
        crate::settings_page::key_action(K::VK_BACK.0, false, false, false, Focus::List),
        Action::Backspace
    );
    assert_eq!(
        crate::settings_page::key_action(K::VK_BACK.0, true, false, false, Focus::List),
        Action::ResetAll
    );
    // 页面自己不碰磁盘：ResetAll 在 `apply` 里是 no-op。
    let mut page = fresh_page();
    assert_eq!(page.apply(Action::ResetAll, 10), Outcome::None);
}
/// **P6 收尾**：schema 里的**每一个键**都必须在页面上出现，且默认值能显示。
///
/// 这条测试是「文档与代码一致」的守卫：新增一个 Spec 却忘了加页面行（或忘了给
/// `display_value` 加分支）时，它会在 CI 里红，而不是等用户打开页面才发现缺一项。
#[test]
fn every_schema_key_is_listed_and_displays_its_default() {
    let page = fresh_page();
    let mut missing = Vec::new();
    for spec in crate::settings_schema::SPECS {
        let Some(item) = page.items().iter().find(|i| i.key == spec.key) else {
            missing.push(spec.key);
            continue;
        };
        assert!(
            !item.value.is_empty(),
            "{} 的当前值是空的（页面说谎）",
            spec.key
        );
        let value = crate::settings_schema::parse(spec, spec.default)
            .unwrap_or_else(|e| panic!("{} 的默认值解析不了：{e:?}", spec.key));
        let shown = crate::settings_page::display_value(spec.key, &value);
        assert!(
            !shown.is_empty(),
            "{} 没有可显示的文案（display_value 缺分支）",
            spec.key
        );
    }
    assert!(missing.is_empty(), "页面缺这些键：{missing:?}");
    // 可改的行数必须等于 schema 的键数：多出来的可改行 = 没有 schema 的野键，
    // 少掉的 = 有 schema 却不让改（页面与写通道不一致）。
    let editable = page.items().iter().filter(|i| i.editable()).count();
    assert_eq!(
        editable,
        crate::settings_schema::SPECS.len(),
        "可改行数与 schema 键数不一致"
    );
}
#[test]
fn keymap_preset_is_editable_and_restart_only() {
    let mut page = fresh_page();
    focus_item(&mut page, "keymap.preset");
    assert_eq!(page.selected_item().unwrap().value, "default");
    let edit = edit_of(page.apply(Action::Adjust(1), 10));
    assert_eq!(edit.value, Value::Enum("vscode"));
    assert_eq!(edit.apply, Apply::Restart);
    assert!(page.commit_edit(&edit));
    assert_eq!(page.selected_item().unwrap().value, "vscode");
}