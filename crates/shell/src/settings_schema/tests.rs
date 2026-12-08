//! 设置 schema 的纯逻辑测试：默认值可解析、范围/枚举/文本校验、next/prev、
//! 读写的「非法值不落盘」与错误文案。

use super::*;
use crate::settings::Settings;

fn by_key(key: &str) -> &'static Spec {
    spec(key).unwrap_or_else(|| panic!("{key} 不在 schema 里"))
}

#[test]
fn every_default_parses_and_enum_default_is_the_first_allowed() {
    for spec in SPECS {
        let value = parse(spec, spec.default)
            .unwrap_or_else(|e| panic!("{} 的默认值 {:?} 不合法：{e:?}", spec.key, spec.default));
        assert_eq!(value.render(), spec.default, "{} 的默认值必须已经是规范拼写", spec.key);
        if let Kind::Enum(allowed) = spec.kind {
            assert_eq!(
                allowed[0], spec.default,
                "{} 的枚举默认值必须是 allowed[0]",
                spec.key
            );
        }
    }
}

#[test]
fn specs_have_unique_lowercase_keys() {
    let mut keys: Vec<&str> = SPECS.iter().map(|s| s.key).collect();
    keys.sort_unstable();
    let n = keys.len();
    keys.dedup();
    assert_eq!(n, keys.len(), "schema 里有重复键：{keys:?}");
    for spec in SPECS {
        assert!(
            spec.key
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'.'),
            "键名只允许小写字母 / 数字 / `_` / `.`：{}",
            spec.key
        );
    }
}

#[test]
fn bool_accepts_the_documented_spellings() {
    let spec = by_key("wrap");
    for raw in ["true", "TRUE", "1", "yes", "on", " true "] {
        assert_eq!(parse(spec, raw), Ok(Value::Bool(true)), "raw={raw:?}");
    }
    for raw in ["false", "False", "0", "no", "off"] {
        assert_eq!(parse(spec, raw), Ok(Value::Bool(false)), "raw={raw:?}");
    }
    for raw in ["", "maybe", "2", "tru"] {
        assert_eq!(parse(spec, raw), Err(Invalid::NotBool), "raw={raw:?}");
    }
}

#[test]
fn int_rejects_negative_decimal_hex_and_out_of_range() {
    let spec = by_key("convert_limit_mb");
    assert_eq!(parse(spec, "64"), Ok(Value::Int(64)));
    assert_eq!(parse(spec, " 4096 "), Ok(Value::Int(4096)));
    for raw in ["0", "4097"] {
        assert!(
            matches!(parse(spec, raw), Err(Invalid::IntRange { .. })),
            "raw={raw:?} 必须越界"
        );
    }
    for raw in ["", "-1", "1.5", "0x10", "+5", "abc"] {
        assert_eq!(parse(spec, raw), Err(Invalid::NotInt), "raw={raw:?}");
    }
    // 缩进宽度 1..=16，上界 16。
    let width = by_key("indent.width");
    assert_eq!(parse(width, "16"), Ok(Value::Int(16)));
    assert!(matches!(parse(width, "17"), Err(Invalid::IntRange { min: 1, max: 16 })));
}

#[test]
fn enum_is_case_insensitive_but_stores_the_canonical_spelling() {
    let theme = by_key("theme");
    assert_eq!(parse(theme, "Monokai"), Ok(Value::Enum("monokai")));
    assert_eq!(parse(theme, "solarized-dark"), Ok(Value::Enum("solarized-dark")));
    assert_eq!(parse(theme, "Dark"), Ok(Value::Enum("dark")));
    assert_eq!(parse(theme, "nord"), Err(Invalid::EnumNotAllowed));
    // 写入的是规范拼写，不是用户输入的原文。
    let mut settings = Settings::default();
    write(&mut settings, theme, &Value::Enum("monokai")).unwrap();
    assert_eq!(settings.get("theme"), Some("monokai"), "不能存成 Monokai");
}

#[test]
fn text_requires_non_empty_and_bounded() {
    let spec = Spec {
        key: "font.family",
        kind: Kind::Text { max: 8, allow_empty: false },
        default: "Consolas",
        apply: Apply::Restart,
    };
    assert_eq!(
        parse(&spec, " Consolas "),
        Ok(Value::Text("Consolas".to_string()))
    );
    assert_eq!(parse(&spec, "   "), Err(Invalid::Empty));
    assert_eq!(
        parse(&spec, "123456789"),
        Err(Invalid::TooLong { max: 8 })
    );
}

#[test]
fn next_and_prev_cycle_enums_and_clamp_ints() {
    let theme = by_key("theme");
    let mut value = Value::Enum("dark");
    value = next(theme, &value);
    assert_eq!(value, Value::Enum("light"));
    value = prev(theme, &Value::Enum("dark"));
    assert_eq!(value, Value::Enum("monokai"), "从第一个往回绕到最后一个");

    let limit = by_key("convert_limit_mb");
    assert_eq!(next(limit, &Value::Int(4096)), Value::Int(4096), "上界夹紧");
    assert_eq!(prev(limit, &Value::Int(1)), Value::Int(1), "下界夹紧");
    assert_eq!(next(limit, &Value::Int(63)), Value::Int(64));

    let wrap = by_key("wrap");
    assert_eq!(next(wrap, &Value::Bool(false)), Value::Bool(true));
    assert_eq!(prev(wrap, &Value::Bool(false)), Value::Bool(true));

    // 文本没有「下一个」—— 原样返回（调用方据此判断「没有变化」）。
    let text = Spec {
        key: "font.family",
        kind: Kind::Text { max: 8, allow_empty: false },
        default: "Consolas",
        apply: Apply::Restart,
    };
    let v = Value::Text("Consolas".into());
    assert_eq!(next(&text, &v), v);
    assert_eq!(prev(&text, &v), v);
}

#[test]
fn read_missing_key_returns_default_and_bad_value_is_an_error() {
    let settings = Settings::default();
    let theme = by_key("theme");
    assert_eq!(read(&settings, theme), Ok(Value::Enum("dark")));
    let settings = Settings::parse("theme=nord\n");
    assert_eq!(
        read(&settings, theme),
        Err(Invalid::EnumNotAllowed),
        "写了但非法必须报错，不能悄悄回落（页面要标红）"
    );
}

#[test]
fn write_rejects_invalid_and_leaves_settings_untouched() {
    let mut settings = Settings::parse("theme=light\n");
    let limit = by_key("convert_limit_mb");
    let err = write(&mut settings, limit, &Value::Int(0)).expect_err("0 必须被拒绝");
    assert_eq!(err, Invalid::IntRange { min: 1, max: 4096 });
    assert_eq!(
        settings.get("convert_limit_mb"),
        None,
        "非法值不能进 Settings"
    );
    assert_eq!(settings.get("theme"), Some("light"), "别动其他键");
}

#[test]
fn write_then_read_roundtrips() {
    let mut settings = Settings::default();
    for spec in SPECS {
        let value = parse(spec, spec.default).unwrap();
        let bumped = next(spec, &value);
        if bump_text_is_noop(spec) {
            continue;
        }
        write(&mut settings, spec, &bumped).unwrap();
        assert_eq!(
            read(&settings, spec),
            Ok(bumped),
            "{} 写入之后必须读回同一个值",
            spec.key
        );
    }
}

/// 文本类的 `next` 是恒等变换（见 `next` 的文档），跳过它。
fn bump_text_is_noop(spec: &Spec) -> bool {
    matches!(spec.kind, Kind::Text { .. })
}

#[test]
fn invalid_messages_name_the_key_and_the_range() {
    let limit = by_key("convert_limit_mb");
    let msg = Invalid::IntRange { min: 1, max: 4096 }.message(limit);
    assert!(msg.contains("convert_limit_mb"), "{msg}");
    assert!(msg.contains('1') && msg.contains("4096"), "{msg}");

    let theme = by_key("theme");
    let msg = Invalid::EnumNotAllowed.message(theme);
    assert!(msg.contains("dark"), "枚举错误必须列出允许值：{msg}");
    assert!(msg.contains("monokai"), "{msg}");

    let msg = Invalid::NotBool.message(by_key("wrap"));
    assert!(msg.contains("true"), "{msg}");
}

#[test]
fn apply_labels_are_stable() {
    assert_eq!(Apply::Live.label(), "立即");
    assert_eq!(Apply::NextOpen.label(), "下次打开");
    assert_eq!(Apply::NextSave.label(), "下次保存");
    assert_eq!(Apply::Restart.label(), "需重启");
    // P2 只收已接线的键：每个键都必须声明应用时机。
    for spec in SPECS {
        match spec.key {
            "theme" | "wrap" | "match_brackets" => {
                assert_eq!(spec.apply, Apply::Live, "{}", spec.key)
            }
            "indent.style" | "indent.width" | "reader.default_read_only" => {
                assert_eq!(spec.apply, Apply::NextOpen, "{}", spec.key)
            }
            "convert_limit_mb" => assert_eq!(spec.apply, Apply::NextSave),
            "mouse_wheel_lines" | "caret_blink_ms" | "show_line_numbers" => {
                assert_eq!(spec.apply, Apply::Live, "{}", spec.key)
            }
            "show_status_bar" => assert_eq!(spec.apply, Apply::Restart),
            "scrollbar.width" => assert_eq!(spec.apply, Apply::Live),
            // **切片 F2**：字号 / 行高改成立即生效（改完重排一屏）；字体族仍是重启项。
            "font.size" | "font.line_height" => {
                assert_eq!(spec.apply, Apply::Live, "{}", spec.key)
            }
            "font.family" => assert_eq!(spec.apply, Apply::Restart),
            "save_encoding_target" | "save_eol_target" => {
                assert_eq!(spec.apply, Apply::NextOpen, "{}", spec.key)
            }
            "backup_on_exit" | "backup_keep_days" => {
                assert_eq!(spec.apply, Apply::Live, "{}", spec.key)
            }
            "trim_trailing_whitespace_on_save" | "ensure_final_newline" => {
                assert_eq!(spec.apply, Apply::Live, "{}", spec.key)
            }
            "auto_save" | "auto_save_ms" => {
                assert_eq!(spec.apply, Apply::Live, "{}", spec.key)
            }
            "recent.max" | "tree.refresh_on_activate" => {
                assert_eq!(spec.apply, Apply::Live, "{}", spec.key)
            }
            "search.default_case_sensitive"
            | "search.default_whole_word"
            | "search.default_regex" => assert_eq!(spec.apply, Apply::Live, "{}", spec.key),
            "tabs.close_button" => assert_eq!(spec.apply, Apply::Live, "{}", spec.key),
            "sidebar.width" => assert_eq!(spec.apply, Apply::Live, "{}", spec.key),
            "preview.width" => assert_eq!(spec.apply, Apply::Live, "{}", spec.key),
            "preview.sync_scroll" => assert_eq!(spec.apply, Apply::Live, "{}", spec.key),
            // **切片 G**：预览引擎与 WebView 阈值都立即生效（预览开着就重建一次）。
            "preview.engine" | "preview.web_max_mb" | "preview.web_max_lines" => {
                assert_eq!(spec.apply, Apply::Live, "{}", spec.key)
            }
            // **切片 H3**：minimap 开关与宽度都立即生效。
            "minimap" | "minimap.width" => assert_eq!(spec.apply, Apply::Live, "{}", spec.key),
            "search.max_hits" => assert_eq!(spec.apply, Apply::Live, "{}", spec.key),
            "tabs.show_single" => assert_eq!(spec.apply, Apply::Live, "{}", spec.key),
            "tabs.max_visible" => assert_eq!(spec.apply, Apply::Live, "{}", spec.key),
            "window.remember_geometry" => assert_eq!(spec.apply, Apply::Live, "{}", spec.key),
            "restore_session" => assert_eq!(spec.apply, Apply::Restart, "{}", spec.key),
            "search.context_lines" => assert_eq!(spec.apply, Apply::Live, "{}", spec.key),
            "search.project_max_files" | "search.project_max_bytes" => {
                assert_eq!(spec.apply, Apply::Live, "{}", spec.key)
            }
            "tree.respect_gitignore" | "outline.max_bytes" => {
                assert_eq!(spec.apply, Apply::Live, "{}", spec.key)
            }
            "sidebar.show_hidden" => assert_eq!(spec.apply, Apply::Live, "{}", spec.key),
            // **F2-3**：树的排序两项 —— 改完当场重建（立即生效）。
            "tree.sort" | "tree.sort_dirs_first" => {
                assert_eq!(spec.apply, Apply::Live, "{}", spec.key)
            }
            // **切片 F4**：打印六项都是「下一次打印就按新值」——立即生效。
            "print.paper"
            | "print.margins"
            | "print.font_size"
            | "print.header"
            | "print.footer"
            | "print.line_numbers" => assert_eq!(spec.apply, Apply::Live, "{}", spec.key),
            "keymap.custom" | "keymap.preset" => {
                assert_eq!(spec.apply, Apply::Restart, "{}", spec.key)
            }
            // **P1**：`Enter` 自动缩进总开关 —— 改完下一次 `Enter` 就按新值算。
            "auto_indent" => assert_eq!(spec.apply, Apply::Live, "{}", spec.key),
            other => panic!("schema 里多了一个没有应用时机的键：{other}"),
        }
    }
}

#[test]
fn int_or_falls_back_on_missing_invalid_or_unknown_keys() {
    let settings = Settings::default();
    assert_eq!(int_or(&settings, "mouse_wheel_lines", 3), 3, "没写 = 默认");
    let settings = Settings::parse("mouse_wheel_lines=7\n");
    assert_eq!(int_or(&settings, "mouse_wheel_lines", 3), 7);
    let settings = Settings::parse("mouse_wheel_lines=99\n");
    assert_eq!(
        int_or(&settings, "mouse_wheel_lines", 3),
        3,
        "越界必须回落默认（启动路径没有地方显示错误）"
    );
    let settings = Settings::parse("mouse_wheel_lines=abc\n");
    assert_eq!(int_or(&settings, "mouse_wheel_lines", 3), 3);
    assert_eq!(int_or(&Settings::default(), "not_a_key", 9), 9);
}

#[test]
fn is_default_compares_values_not_raw_strings() {
    let theme = by_key("theme");
    assert!(is_default(theme, &Value::Enum("dark")));
    assert!(!is_default(theme, &Value::Enum("light")));
    // 手写的 `Dark` 解析之后就是默认值 —— 「恢复默认」按钮不该亮着。
    let parsed = parse(theme, "Dark").unwrap();
    assert!(is_default(theme, &parsed));
}
