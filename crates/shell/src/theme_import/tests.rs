use super::*;
use crate::theme::ThemeName;

fn base() -> Theme {
    ThemeName::DEFAULT.theme()
}

const SAMPLE: &str = r##"{
  "name": "Imported & Test",
  "colors": {
    "editor.background": "#101010",
    "editor.foreground": "#F0F0F0",
    "editorLineNumber.foreground": "#707070",
    "unknown.ui.key": "#123456"
  },
  "tokenColors": [
    { "scope": "comment", "settings": { "foreground": "#808080" } },
    { "scope": "punctuation", "settings": { "foreground": "#AAAAAA" } },
    { "scope": ["keyword", "keyword.operator"], "settings": { "foreground": "#FF00FF" } },
    { "scope": "string", "settings": { "foreground": "#00FF00" } },
    { "scope": "constant.numeric", "settings": { "foreground": "#FFFF00" } },
    { "scope": "entity.name.function", "settings": { "foreground": "#00FFFF" } },
    { "scope": "variable", "settings": { "foreground": "#F0F0F0" } },
    { "scope": "constant", "settings": { "foreground": "#FF0000" } },
    { "scope": "entity.name.type", "settings": { "foreground": "#FF8800" } },
    { "scope": "entity.name.tag", "settings": { "foreground": "#FF00FF" } },
    { "scope": "entity.other.attribute-name", "settings": { "foreground": "#CCCCCC" } },
    { "scope": "markup.heading", "settings": { "foreground": "#00AAFF" } },
    { "scope": "markup.underline.link", "settings": { "foreground": "#0000FF" } },
    { "scope": "markup.bold", "settings": { "foreground": "#FFAA00", "fontStyle": "bold" } },
    { "scope": "markup.italic", "settings": { "foreground": "#AA00FF", "fontStyle": "italic" } },
    { "scope": "markup.bold.italic", "settings": { "foreground": "#00FFAA", "fontStyle": "bold italic" } },
    { "scope": "weird.scope", "settings": { "foreground": "#123456" } },
    { "scope": "another.unknown, even.more", "settings": { "foreground": "#123456" } }
  ]
}"##;

#[test]
fn importing_vscode_token_colors_maps_scopes_and_reports_ignored_ones() {
    let imported = parse(SAMPLE, &base()).expect("示例主题必须能导入");
    let theme = imported.theme;
    assert_eq!(imported.name, "Imported & Test");
    assert_eq!(
        theme.syntax.get(Style::Comment),
        parse_colour("#808080").unwrap()
    );
    assert_eq!(
        theme.syntax.get(Style::Keyword),
        parse_colour("#FF00FF").unwrap()
    );
    assert_eq!(
        theme.syntax.get(Style::String),
        parse_colour("#00FF00").unwrap()
    );
    assert_eq!(
        theme.syntax.get(Style::Number),
        parse_colour("#FFFF00").unwrap()
    );
    assert_eq!(
        theme.syntax.get(Style::Function),
        parse_colour("#00FFFF").unwrap()
    );
    assert_eq!(
        theme.syntax.get(Style::Type),
        parse_colour("#FF8800").unwrap()
    );
    assert_eq!(
        theme.syntax.get(Style::Operator),
        parse_colour("#FF00FF").unwrap(),
        "keyword.operator 必须在 keyword 之前命中"
    );
    assert_eq!(
        theme.syntax.get(Style::Meta),
        parse_colour("#CCCCCC").unwrap()
    );
    assert_eq!(
        theme.syntax.get(Style::Markup),
        parse_colour("#0000FF").unwrap(),
        "后写的 link 覆盖先写的 heading（两条都映射 Markup）"
    );
    assert_eq!(
        theme.syntax.get(Style::Bold),
        parse_colour("#FFAA00").unwrap()
    );
    assert_eq!(
        theme.syntax.get(Style::Italic),
        parse_colour("#AA00FF").unwrap()
    );
    assert_eq!(
        theme.syntax.get(Style::BoldItalic),
        parse_colour("#00FFAA").unwrap()
    );
    assert_eq!(theme.ui.bg, parse_colour("#101010").unwrap());
    assert_eq!(theme.ui.fg, parse_colour("#F0F0F0").unwrap());
    assert_eq!(theme.ui.gutter_fg, parse_colour("#707070").unwrap());

    assert_eq!(imported.report.mapped_scopes, 17);
    assert_eq!(imported.report.ignored_scopes, 3);
    assert!(
        imported
            .report
            .ignored_scope_examples
            .iter()
            .any(|scope| scope == "weird.scope"),
        "未知 scope 必须留下示例：{:?}",
        imported.report.ignored_scope_examples
    );
    assert_eq!(imported.report.mapped_ui_colours, 3);
    assert_eq!(imported.report.ignored_ui_colours, 1);
    let summary = imported.report.summary(&imported.name);
    assert!(summary.contains("忽略了 3 个 scope"), "{summary}");
    assert!(summary.contains("weird.scope"), "{summary}");
    assert!(
        summary.contains("忽略了 1 个不支持的界面颜色键"),
        "{summary}"
    );
    assert!(summary.contains("临时生效"), "{summary}");
}

#[test]
fn missing_colors_fall_back_to_the_current_theme() {
    let base = base();
    let imported = parse(
        r##"{
          "colors": { "editor.background": "#101010" },
          "tokenColors": [
            { "scope": "comment", "settings": { "foreground": "#AABBCC" } }
          ]
        }"##,
        &base,
    )
    .expect("缺色主题必须仍能导入");
    assert_eq!(
        imported.theme.syntax.get(Style::Comment),
        parse_colour("#AABBCC").unwrap()
    );
    assert_eq!(
        imported.theme.syntax.get(Style::String),
        base.syntax.get(Style::String),
        "未写的语法色必须沿用当前主题"
    );
    assert_eq!(
        imported.theme.ui.gutter_fg, base.ui.gutter_fg,
        "未写的界面色必须沿用当前主题"
    );
    assert_eq!(
        imported.theme.syntax.get(Style::Default),
        imported.theme.ui.fg,
        "正文色与语法默认色必须是同一个值"
    );
    assert_eq!(imported.report.style_fallbacks, 12);
    assert_eq!(imported.report.ui_fallbacks, 26);
    let summary = imported.report.summary(&imported.name);
    assert!(summary.contains("语法色沿用当前主题"), "{summary}");
    assert!(summary.contains("界面色沿用当前主题"), "{summary}");
}

#[test]
fn failed_imports_have_distinct_visible_reasons() {
    let cases = [
        ("not json", "this is not json", "不是合法 JSON"),
        (
            "no tokenColors",
            r##"{ "colors": { "editor.background": "#101010" } }"##,
            "没有 tokenColors",
        ),
        (
            "invalid colour",
            r##"{ "colors": { "editor.background": "#12345" }, "tokenColors": [ { "scope": "comment", "settings": { "foreground": "#808080" } } ] }"##,
            "颜色",
        ),
        (
            "all scopes unknown",
            r##"{ "tokenColors": [ { "scope": "does.not.exist", "settings": { "foreground": "#808080" } } ] }"##,
            "没有任何可识别",
        ),
        (
            "bad shape",
            r#"{ "tokenColors": {} }"#,
            "tokenColors 必须是数组",
        ),
    ];
    for (what, text, needle) in cases {
        let error = parse(text, &base()).expect_err(what);
        let message = error.message();
        assert!(message.contains(needle), "{what}：{message}");
    }
    assert_ne!(
        parse("nope", &base()).unwrap_err().message(),
        parse("{}", &base()).unwrap_err().message(),
        "不同失败必须给不同原因"
    );
}

#[test]
fn the_three_limits_are_enforced_before_any_mapping() {
    let huge = " ".repeat(MAX_BYTES as usize + 1);
    assert!(matches!(parse(&huge, &base()), Err(Error::TooLarge { .. })));

    let mut many = String::from("{ \"tokenColors\": [");
    for i in 0..=MAX_TOKEN_COLORS {
        if i > 0 {
            many.push(',');
        }
        many.push_str(r##"{ "scope": "comment", "settings": { "foreground": "#808080" } }"##);
    }
    many.push_str("] }");
    assert!(
        many.len() < MAX_BYTES as usize,
        "边界的构造必须小于文件上界"
    );
    assert!(matches!(
        parse(&many, &base()),
        Err(Error::TooManyTokenColors {
            limit: MAX_TOKEN_COLORS,
            found: 2001
        })
    ));

    let long_scope = "a".repeat(MAX_SCOPE_CHARS + 1);
    let text = format!(
        r##"{{ "tokenColors": [ {{ "scope": "{long_scope}", "settings": {{ "foreground": "#808080" }} }} ] }}"##
    );
    assert!(matches!(
        parse(&text, &base()),
        Err(Error::ScopeTooLong {
            limit: MAX_SCOPE_CHARS,
            found: 201
        })
    ));
}

#[test]
fn export_round_trips_to_the_same_theme() {
    let imported = parse(SAMPLE, &base()).expect("示例主题必须能导入");
    let exported = export(&imported.theme, &imported.name);
    let again = parse(&exported, &base()).expect("导出必须能再次导入");
    assert_eq!(again.theme, imported.theme, "导出再导入必须逐字段相同");
    assert_eq!(again.name, imported.name);
    assert_eq!(again.report.ignored_scopes, 0);
    assert_eq!(again.report.ui_fallbacks, 0);
    assert_eq!(again.report.style_fallbacks, 0);
    assert_eq!(again.report.repaired_colours, 0);
    for needle in [
        "\"name\"",
        "\"colors\"",
        "\"tokenColors\"",
        "\"editor.background\"",
        "\"markup.bold.italic\"",
    ] {
        assert!(exported.contains(needle), "导出缺少 {needle}：{exported}");
    }
}

#[test]
fn unsupported_token_backgrounds_and_font_styles_are_reported() {
    let imported = parse(
        r##"{
          "tokenColors": [
            { "scope": "comment", "settings": { "foreground": "#808080", "background": "#000000", "fontStyle": "underline bold" } },
            { "scope": "keyword", "settings": { "foreground": "#FF00FF", "fontStyle": "bold" } },
            { "scope": "markup.bold", "settings": { "foreground": "#FFAA00", "fontStyle": "bold" } }
          ]
        }"##,
        &base(),
    )
    .expect("不支持的颜色必须只降级，不失败");
    assert_eq!(imported.report.token_backgrounds, 1);
    assert_eq!(
        imported.report.font_styles, 2,
        "comment 的 underline+bold 与 keyword 的 bold 各算一处；markup.bold 能表示"
    );
    let summary = imported.report.summary(&imported.name);
    assert!(summary.contains("token 背景色不支持"), "{summary}");
    assert!(summary.contains("字体样式不支持"), "{summary}");
}

#[test]
fn unreadable_colors_are_repaired_to_the_current_theme() {
    let base = base();
    let imported = parse(
        r##"{
          "colors": { "editor.background": "#FFFFFF", "editor.foreground": "#FFFFFF" },
          "tokenColors": [
            { "scope": "comment", "settings": { "foreground": "#FFFFFF" } }
          ]
        }"##,
        &base,
    )
    .expect("对比度不足必须降级而不是失败");
    assert_eq!(imported.theme.ui.fg, 0x0000_0000, "白字白底必须回退成黑字");
    assert_eq!(
        imported.theme.syntax.get(Style::Comment),
        base.syntax.get(Style::Comment),
        "注释色在白底上读不清时必须回退到当前主题的注释色"
    );
    assert!(
        imported.report.repaired_colours >= 2,
        "至少正文与注释两处修复：{:?}",
        imported.report
    );
    let summary = imported.report.summary(&imported.name);
    assert!(summary.contains("对比度不足"), "{summary}");
}

#[test]
fn the_exported_json_is_strict_json_with_the_required_shape() {
    let theme = ThemeName::DEFAULT.theme();
    let text = export(&theme, "A \"quoted\" \\ theme");
    assert!(!text.contains("//") && !text.contains("/*"), "导出不写注释");
    assert!(text.ends_with("\n"), "导出必须以 LF 结尾");
    let parsed = parse(&text, &base()).expect("导出的严格 JSON 必须能解析");
    assert_eq!(parsed.name, "A \"quoted\" \\ theme");
    assert_eq!(parsed.theme, theme);
    assert!(
        !text.contains("window.closeButtonHoverBackground"),
        "固定的关闭红不导出"
    );
}

#[test]
fn jsonc_comments_and_trailing_commas_are_accepted() {
    let text = "\u{feff}{
      // VS Code 的主题文件经常带注释
      \"colors\": { \"editor.background\": \"#101010\", },
      /* 块注释也可以 */
      \"tokenColors\": [
        { \"scope\": \"comment\", \"settings\": { \"foreground\": \"#808080\", }, },
      ],
    }";
    let imported = parse(text, &base()).expect("JSONC 必须能导入");
    assert_eq!(
        imported.theme.syntax.get(Style::Comment),
        parse_colour("#808080").unwrap()
    );
}

#[test]
fn loading_a_missing_file_reports_the_path() {
    let missing = projectdocs_testutil::TempPath::missing("theme-import", "missing");
    let error = load(missing.path(), &base()).expect_err("不存在的主题必须失败");
    let message = error.message();
    assert!(message.contains("读取主题失败"), "{message}");
    assert!(message.contains("missing"), "{message}");
}

#[test]
fn loading_rejects_oversized_non_utf8_and_bad_files() {
    let big = projectdocs_testutil::TempPath::with_name(
        "theme-import",
        "oversized",
        &vec![b' '; MAX_BYTES as usize + 1],
    );
    assert!(matches!(
        load(big.path(), &base()),
        Err(Error::TooLarge { .. })
    ));

    let binary =
        projectdocs_testutil::TempPath::with_name("theme-import", "non-utf8", &[0xFF, 0xFE, 0x00]);
    assert!(matches!(load(binary.path(), &base()), Err(Error::NotUtf8)));

    let bad = projectdocs_testutil::TempPath::with_ext(
        "theme-import",
        "bad-json",
        ".json",
        b"{ not json }",
    );
    let error = load(bad.path(), &base()).expect_err("坏 JSON 必须失败");
    assert!(
        error.message().contains("不是合法 JSON"),
        "{}",
        error.message()
    );
}

#[test]
fn scope_matching_is_prefix_based_and_specific_rules_win() {
    assert_eq!(style_for_scope("keyword.operator"), Some(Style::Operator));
    assert_eq!(
        style_for_scope("keyword.operator.arithmetic"),
        Some(Style::Operator)
    );
    assert_eq!(style_for_scope("keyword.control"), Some(Style::Keyword));
    assert_eq!(style_for_scope("markup.bold"), Some(Style::Bold));
    assert_eq!(
        style_for_scope("markup.bold.italic"),
        Some(Style::BoldItalic)
    );
    assert_eq!(style_for_scope("markup.italic"), Some(Style::Italic));
    assert_eq!(style_for_scope("markup.heading.1"), Some(Style::Markup));
    assert_eq!(style_for_scope("entity.name.tag"), Some(Style::Keyword));
    assert_eq!(
        style_for_scope("entity.other.attribute-name"),
        Some(Style::Meta)
    );
    assert_eq!(style_for_scope("constant.numeric"), Some(Style::Number));
    assert_eq!(style_for_scope("constant.language"), Some(Style::Type));
    assert_eq!(
        style_for_scope("support.type.property-name"),
        Some(Style::Meta)
    );
    assert_eq!(
        style_for_scope("variable.other.constant"),
        Some(Style::Type)
    );
    assert_eq!(style_for_scope("source.js"), Some(Style::Default));
    assert_eq!(style_for_scope("totally.unknown"), None);
    // 后代选择器取最后一段。
    assert_eq!(
        style_for_scope(&concrete_scope(
            "source.js meta.function entity.name.function"
        )),
        Some(Style::Function)
    );
}
