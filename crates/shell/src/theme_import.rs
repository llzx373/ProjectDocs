//! **ROADMAP 切片 F3（§4.6）**：VS Code `tokenColors` 主题导入 / 当前主题导出。
//!
//! # 这一层是什么
//!
//! 一个主题文件从磁盘进来，先被**有界**地读成文本，再由本模块的 JSON 解析器
//! （零第三方依赖）拆成 `name` / `colors` / `tokenColors`，然后把外部 scope 映射到
//! 本项目现有的 13 个语义色与 27 个可导入界面色（第 28 个窗口关闭红固定）。
//! 映射结果直接是一个 [`crate::theme::Theme`]
//! —— `view::draw_frame` 不需要知道「这套主题是内置的还是导入的」。
//!
//! ```text
//!   用户选中的 .json/.jsonc
//!        │  read（≤ 256 KiB）
//!        ▼
//!   parse ──→ 根对象 / name / colors / tokenColors（≤ 2000 条、scope ≤ 200 字符）
//!        │
//!        ├─ colors 的已知键 → UiColours 字段；未知键只计数
//!        └─ tokenColors 的 scope → Style；未知 scope 计数并给示例
//!        │
//!        ▼
//!   fallback（缺的界面色 / 语法色沿用当前主题）
//!        │
//!        ▼
//!   对比度修复（读不清的前景回退到当前主题或黑/白，计数）
//!        │
//!        ▼
//!   Imported { theme, name, report }
//! ```
//!
//! # 支持什么、不支持什么
//!
//! | 输入 | 行为 |
//! |---|---|
//! | VS Code `tokenColors` JSON（`colors` + `tokenColors[].scope` / `settings.foreground` / `fontStyle`） | ✅ 导入 |
//! | `.jsonc` 注释与尾逗号 | ✅ 读（VS Code 自己的主题文件就是 JSONC） |
//! | `tmTheme`（plist） | ❌ 明确拒绝并说明；不假装支持 |
//! | `tokenColors[].settings.background` | ⚠️ 只计数并报告（本项目没有逐 token 底色） |
//! | `fontStyle` 的 `bold` / `italic` | ⚠️ 只对 `markup.*` 强调映射成专门的强调色；普通 token 的字形不变 |
//! | `underline` / `strikethrough` | ⚠️ 只计数并报告（绘制层没有这些字形） |
//! | `colors` 里不认识的键 | ⚠️ 只计数并报告（真实主题通常有几百个 UI 键） |
//! | `#RGB` / `#RRGGBB` | ✅；`#RGBA` / `#RRGGBBAA` 明确拒绝（本项目的 `COLORREF` 没有 alpha 混合） |
//!
//! # 映射表
//!
//! 下表是 [`style_for_scope`] 的顺序（**具体规则在前，通用规则在后**，所以
//! `keyword.operator` 不会被 `keyword` 抢走）：
//!
//! | 外部 scope（前缀） | 本项目语义色 |
//! |---|---|
//! | `comment` | `Comment` |
//! | `keyword` / `storage` | `Keyword` |
//! | `string` | `String` |
//! | `constant.numeric` | `Number` |
//! | `constant` / `entity.name.type` / `entity.name.class` / `support.type` | `Type` |
//! | `entity.name.function` / `support.function` | `Function` |
//! | `meta` / `entity.other.attribute-name` / `entity.name.function.decorator` | `Meta` |
//! | `markup` / `markup.heading` / `markup.underline.link` | `Markup` |
//! | `keyword.operator` / `punctuation` / `operator` | `Operator` |
//! | `markup.bold` / `markup.italic` / `markup.bold.italic` | `Bold` / `Italic` / `BoldItalic` |
//! | `variable` / `source` / `text` | `Default`（正文色） |
//! | 其余 | **不映射**：计数 + 最多 8 个示例 |
//!
//! `scope` 允许是字符串或字符串数组；一个字符串里的逗号列表与「后代选择器」
//! （`source.js meta.function entity.name.function`）都按**最后一个选择器**处理。
//! 同一语义色被多条规则命中时，**后写的覆盖先写的**（与 VS Code 的规则顺序一致）。
//!
//! # 界面色从哪来
//!
//! | VS Code `colors` 键 | 本项目字段 |
//! |---|---|
//! | `editor.background` / `editor.foreground` | `ui.bg` / `ui.fg` |
//! | `editorLineNumber.foreground` / `editorGutter.background` | `gutter_fg` / `gutter_bg` |
//! | `editor.lineHighlightBackground` / `editor.lineHighlightBorder` | `current_line_bg` / `current_line_edge` |
//! | `statusBar.background` / `statusBar.foreground` | `status_bg` / `status_fg` |
//! | `editorCursor.foreground` / `editor.selectionBackground` | `caret_fg` / `selection_bg` |
//! | `quickInput.background` / `focusBorder` | `prompt_bg` / `prompt_edge` |
//! | `editorGroupHeader.tabsBackground` / `tab.*` | 标签栏字段 |
//! | `sideBar.background` / `sideBar.foreground` / `errorForeground` | 文件树字段 |
//! | `titleBar.activeBackground` / `menu.*` / `toolbar.*` / `disabledForeground` | chrome 字段 |
//!
//! `window_close_hover_bg` **不导入也不导出**：它在 5 套内置主题里固定为 Windows 的
//! 关闭红 `#C42B1C`，主题化它会让「关掉一个脏窗口」的按钮变得难以辨认。
//!
//! # 缺色、对比度与失败
//!
//! | 情形 | 结果 |
//! |---|---|
//! | 某界面色没写 | 用**当前主题**的同一个字段；计入 `ui_fallbacks` |
//! | 某语法色没写 | 用**当前主题**的同一个样式；计入 `style_fallbacks` |
//! | 前景/背景对比度不足（三通道和差 < 200） | 前景回退到当前主题的该色；若仍不足则取黑/白；计入 `repaired_colours` |
//! | 文件 > 256 KiB / tokenColors > 2000 / scope > 200 字符 | 拒绝整个文件，**当前主题一个字段都不改** |
//! | 不是 JSON / 没有 `tokenColors` / 颜色非法 / scope 全不认识 | 拒绝并给出具体原因 |
//!
//! 「拒绝整个文件」是结构性的：解析先完成、映射在局部变量上做完，只有
//! `Ok(Imported)` 才会被 `app` 装进 `AppState`。没有「先改一半再报错」的路径。
//!
//! # 导出
//!
//! [`export`] 把当前的 [`Theme`] 写成同一格式的严格 JSON（`name` / `colors` /
//! `tokenColors`，每个语义色一条、每个界面字段一个键）。它**不写**
//! `window_close_hover_bg`，也不写用户不认识的本项目私有键；[`parse`] 能吃回去，
//! 且 [`theme`](Imported::theme) 逐字段相同（`export_round_trips_to_the_same_theme`）。
//!
//! # 入口与持久化（**二选一：导入即临时生效**）
//!
//! 入口是「查看 > 导入主题…」与命令面板的「导入主题… / 导出当前主题…」（同一个
//! [`crate::commands::Command`]）。导入**不写** `settings.txt` 的 `theme` 项，也不
//! 写任何主题缓存：它只是给当前窗口装一层 `AppState::custom_theme`。重启后按
//! `PDC_THEME` > `settings.txt` 的 `theme` 重新解析，导入的主题消失。
//! 这一条由 app 级测试 `a_restart_drops_the_imported_theme_because_it_is_not_persisted`
//! 钉住，并在 FEATURES / USER-MANUAL 的「不能干什么」里写明。
//!
//! # 红法（每条测试怎么失败 —— 与 `theme_import/tests.rs` 逐字对应）
//!
//! | 测试 | 红法 |
//! |---|---|
//! | `importing_vscode_token_colors_maps_scopes_and_reports_ignored_ones` | 映射顺序错（`keyword.operator` 被 `keyword` 抢）/ 不统计未知 scope |
//! | `missing_colors_fall_back_to_the_current_theme` | 缺色时写成黑色 / 不报告 `*_fallbacks` |
//! | `failed_imports_have_distinct_visible_reasons` | 任一失败折成同一句 / 失败路径改动主题 |
//! | `the_three_limits_are_enforced_before_any_mapping` | 去掉文件 / 条数 / scope 上界 |
//! | `export_round_trips_to_the_same_theme` | 导出少写一个字段 / 导出名字没转义 |
//! | `unsupported_token_backgrounds_and_font_styles_are_reported` | 静默丢掉背景或字形 |
//! | `unreadable_colors_are_repaired_to_the_current_theme` | 不做对比度检查（白字白底） |
//! | `the_exported_json_is_strict_json_with_the_required_shape` | 导出写出 JSONC 注释 / 缺 `name` / `colors` / `tokenColors` |
//! | `jsonc_comments_and_trailing_commas_are_accepted` | 只接受严格 JSON |
//! | `loading_a_missing_file_reports_the_path` | 读盘失败折成「不是 JSON」 |
//! | `loading_rejects_oversized_non_utf8_and_bad_files` | `load` 不查元数据大小 / 把非 UTF-8 当文本 |
//! | `scope_matching_is_prefix_based_and_specific_rules_win` | 规则表改成通用在前 / 只做完全相等 |

use std::path::Path;

use projectdocs_highlight::{Colours, Style};

use crate::theme::{Theme, UiColours};

/// 主题文件字节上界（256 KiB）。
pub const MAX_BYTES: u64 = 256 * 1024;

/// `tokenColors` 条数上界。
pub const MAX_TOKEN_COLORS: usize = 2000;

/// 单个 scope 字符串的字符上界（不是字节）。
pub const MAX_SCOPE_CHARS: usize = 200;

/// 未知 scope 在报告里最多保留几个示例。
pub const MAX_SCOPE_EXAMPLES: usize = 8;

/// 主题名最多保留多少个字符（状态栏与导出文件头都不该被一个超长名字撑爆）。
pub const MAX_NAME_CHARS: usize = 80;

/// 前景 / 背景的「读得清」下界：三通道和相差 ≥ 200（与 `theme.rs` 的单测同一口径）。
pub const MIN_CONTRAST: i32 = 200;

/// 一次导入的统计。所有 `*_fallbacks` / `ignored_*` 都会被 [`Report::summary`]
/// 变成一句用户能看懂的话。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// 成功映射的 scope 个数（同一个 scope 出现在两条规则里会各算一次）。
    pub mapped_scopes: usize,
    /// 不认识、因而被忽略的 scope 个数。
    pub ignored_scopes: usize,
    /// 未知 scope 的示例（最多 [`MAX_SCOPE_EXAMPLES`] 个）。
    pub ignored_scope_examples: Vec<String>,
    /// 成功映射的界面颜色键个数。
    pub mapped_ui_colours: usize,
    /// 不认识、因而被忽略的界面颜色键个数。
    pub ignored_ui_colours: usize,
    /// 没有写、沿用当前主题的界面字段个数。
    pub ui_fallbacks: usize,
    /// 没有写、沿用当前主题的语法色个数。
    pub style_fallbacks: usize,
    /// token 背景色个数（不支持，只报告）。
    pub token_backgrounds: usize,
    /// 无法呈现的字体样式条目数（普通 token 的粗/斜、下划线、删除线）。
    pub font_styles: usize,
    /// 因对比度不足而回退的前景个数。
    pub repaired_colours: usize,
}

impl Report {
    /// 状态栏那一句话。它必须同时回答「导入了什么」「忽略了几个 scope」「哪些
    /// 东西没被支持」「是不是临时生效」。
    pub fn summary(&self, name: &str) -> String {
        let mut text = format!("已导入主题「{name}」：映射 {} 个 scope", self.mapped_scopes);
        if self.ignored_scopes > 0 {
            text.push_str(&format!("；忽略了 {} 个 scope", self.ignored_scopes));
            if !self.ignored_scope_examples.is_empty() {
                text.push_str("（例如 ");
                text.push_str(&self.ignored_scope_examples.join(", "));
                text.push('）');
            }
        }
        if self.ignored_ui_colours > 0 {
            text.push_str(&format!(
                "；忽略了 {} 个不支持的界面颜色键",
                self.ignored_ui_colours
            ));
        }
        if self.ui_fallbacks > 0 {
            text.push_str(&format!("；{} 个界面色沿用当前主题", self.ui_fallbacks));
        }
        if self.style_fallbacks > 0 {
            text.push_str(&format!("；{} 个语法色沿用当前主题", self.style_fallbacks));
        }
        if self.token_backgrounds > 0 {
            text.push_str(&format!(
                "；{} 个 token 背景色不支持（只保留前景色）",
                self.token_backgrounds
            ));
        }
        if self.font_styles > 0 {
            text.push_str(&format!(
                "；{} 处字体样式不支持（只保留颜色）",
                self.font_styles
            ));
        }
        if self.repaired_colours > 0 {
            text.push_str(&format!(
                "；{} 处颜色对比度不足，已回退到当前主题",
                self.repaired_colours
            ));
        }
        text.push_str("（临时生效，重启回到设置的主题）");
        text
    }
}

/// 一次成功导入的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imported {
    /// 可以直接装进 `AppState` 的主题。
    pub theme: Theme,
    /// 文件里的 `name`（缺失 / 空白时是「未命名主题」）。
    pub name: String,
    /// 忽略 / 回退 / 修复的统计。
    pub report: Report,
}

/// 导入失败的原因。**每个变体都给得出用户能读的中文原因。**
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// 文件超过 [`MAX_BYTES`]。
    TooLarge {
        /// 上限。
        limit: u64,
        /// 实际。
        found: u64,
    },
    /// 文件不是 UTF-8。
    NotUtf8,
    /// 不是合法 JSON（或 JSONC）。
    NotJson(String),
    /// 根不是对象。
    BadShape(&'static str),
    /// 没有 `tokenColors` 数组。
    NoTokenColors,
    /// `tokenColors` 超过 [`MAX_TOKEN_COLORS`]。
    TooManyTokenColors {
        /// 上限。
        limit: usize,
        /// 实际。
        found: usize,
    },
    /// 某个 scope 超过 [`MAX_SCOPE_CHARS`]。
    ScopeTooLong {
        /// 上限。
        limit: usize,
        /// 实际。
        found: usize,
    },
    /// 颜色不是 `#RGB` / `#RRGGBB`。
    InvalidColour {
        /// 字段名（`editor.background` / `tokenColors[3].foreground` 之类）。
        field: String,
        /// 原始值（已截断）。
        value: String,
    },
    /// 有 `tokenColors`，但没有任何可识别的 scope / 默认前景。
    NoKnownScopes,
    /// 读盘失败。
    Io(String),
    /// 写盘失败（导出）。
    WriteIo(String),
}

impl Error {
    /// 唯一的原因出口：状态栏与测试都读这一句。
    pub fn message(&self) -> String {
        match self {
            Error::TooLarge { limit, found } => format!(
                "主题文件超过 {} KiB（当前 {found} 字节），没有导入",
                limit / 1024
            ),
            Error::NotUtf8 => "主题文件不是 UTF-8 文本，没有导入".to_string(),
            Error::NotJson(detail) => format!("主题文件不是合法 JSON：{detail}"),
            Error::BadShape(what) => format!("主题结构不对：{what}"),
            Error::NoTokenColors => "主题里没有 tokenColors 数组，没有导入（tmTheme/plist \
                不支持，请用 VS Code tokenColors JSON）"
                .to_string(),
            Error::TooManyTokenColors { limit, found } => {
                format!("tokenColors 有 {found} 条，超过上限 {limit}，没有导入")
            }
            Error::ScopeTooLong { limit, found } => {
                format!("有一个 scope 有 {found} 个字符，超过上限 {limit}，没有导入")
            }
            Error::InvalidColour { field, value } => {
                format!("颜色 {value}（{field}）不是 #RGB / #RRGGBB，没有导入")
            }
            Error::NoKnownScopes => {
                "tokenColors 里没有任何可识别的 scope，没有导入（支持 comment / keyword / \
                 string / number / function / type / constant / operator / tag / attribute / \
                 heading / link / emphasis 等）"
                    .to_string()
            }
            Error::Io(detail) => format!("读取主题失败：{detail}"),
            Error::WriteIo(detail) => format!("写入主题失败：{detail}"),
        }
    }
}

/// 从磁盘读一个主题。**先看元数据大小，再读**；读完再核一次（防止读的过程中长大）。
pub fn load(path: &Path, base: &Theme) -> Result<Imported, Error> {
    let metadata =
        std::fs::metadata(path).map_err(|e| Error::Io(format!("{}：{e}", path.display())))?;
    if metadata.len() > MAX_BYTES {
        return Err(Error::TooLarge {
            limit: MAX_BYTES,
            found: metadata.len(),
        });
    }
    let bytes = std::fs::read(path).map_err(|e| Error::Io(format!("{}：{e}", path.display())))?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(Error::TooLarge {
            limit: MAX_BYTES,
            found: bytes.len() as u64,
        });
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| Error::NotUtf8)?;
    parse(text, base)
}

/// 解析一份主题文本。`base` 是**当前主题**（缺色与对比度回退都从它取）。
pub fn parse(text: &str, base: &Theme) -> Result<Imported, Error> {
    if text.len() as u64 > MAX_BYTES {
        return Err(Error::TooLarge {
            limit: MAX_BYTES,
            found: text.len() as u64,
        });
    }
    // VS Code 的 JSONC 文件常带 BOM；它不是 JSON 的一部分，先剥掉。
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let root = parse_json(text).map_err(|error| Error::NotJson(error.describe()))?;
    if !matches!(root, Json::Object(_)) {
        return Err(Error::BadShape("根必须是 JSON 对象"));
    }

    let name = root
        .get("name")
        .and_then(Json::as_str)
        .map(|raw| clean_text(raw, MAX_NAME_CHARS))
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "未命名主题".to_string());

    let mut report = Report::default();
    let mut ui = base.ui;
    let mut ui_set = [false; UiField::COUNT];

    // ── 1. colors：认识的键落到字段，其余只计数 ────────────────────────
    if let Some(colors) = root.get("colors") {
        let Json::Object(entries) = colors else {
            return Err(Error::BadShape("colors 必须是 JSON 对象"));
        };
        for (key, value) in entries {
            let Some(field) = UiField::from_key(key) else {
                report.ignored_ui_colours += 1;
                continue;
            };
            let Some(raw) = value.as_str() else {
                return Err(Error::InvalidColour {
                    field: key.clone(),
                    value: "(不是字符串)".to_string(),
                });
            };
            let Some(colour) = parse_colour(raw) else {
                return Err(Error::InvalidColour {
                    field: key.clone(),
                    value: clean_text(raw, 32),
                });
            };
            field.set(&mut ui, colour);
            ui_set[field.index()] = true;
            report.mapped_ui_colours += 1;
        }
    }

    // ── 2. tokenColors：scope → 语义色 ─────────────────────────────────
    let Some(tokens) = root.get("tokenColors") else {
        return Err(Error::NoTokenColors);
    };
    let Json::Array(entries) = tokens else {
        return Err(Error::BadShape("tokenColors 必须是数组"));
    };
    if entries.len() > MAX_TOKEN_COLORS {
        return Err(Error::TooManyTokenColors {
            limit: MAX_TOKEN_COLORS,
            found: entries.len(),
        });
    }

    let mut style_table = *base.syntax.table();
    let mut style_set = [false; Style::COUNT];
    let mut recognised = false;

    for (index, entry) in entries.iter().enumerate() {
        let Json::Object(fields) = entry else {
            return Err(Error::BadShape("tokenColors 的每一项都必须是对象"));
        };
        let _ = fields;

        let settings = match entry.get("settings") {
            Some(Json::Object(settings)) => Some(settings.as_slice()),
            Some(_) => return Err(Error::BadShape("settings 必须是 JSON 对象")),
            None => None,
        };
        let foreground =
            settings.and_then(|settings| settings.iter().find(|(k, _)| k == "foreground"));
        let foreground = match foreground {
            Some((_, value)) => {
                let Some(raw) = value.as_str() else {
                    return Err(Error::InvalidColour {
                        field: format!("tokenColors[{index}].foreground"),
                        value: "(不是字符串)".to_string(),
                    });
                };
                Some(parse_colour(raw).ok_or_else(|| Error::InvalidColour {
                    field: format!("tokenColors[{index}].foreground"),
                    value: clean_text(raw, 32),
                })?)
            }
            None => None,
        };

        // 背景色本项目没有地方放：只计数，不改任何字段。
        if settings
            .and_then(|settings| settings.iter().find(|(k, _)| k == "background"))
            .is_some()
        {
            // 即使值为空 / 不是字符串也只计数一次：本项目没有逐 token 底色的落点。
            report.token_backgrounds += 1;
        }

        let font_style = settings
            .and_then(|settings| settings.iter().find(|(k, _)| k == "fontStyle"))
            .map(|(_, value)| {
                value
                    .as_str()
                    .ok_or(Error::BadShape("settings.fontStyle 必须是字符串"))
            })
            .transpose()?
            .unwrap_or("");
        let font = FontStyle::parse(font_style);

        let mut scopes = Vec::new();
        if let Some(scope) = entry.get("scope") {
            collect_scopes(scope, &mut scopes)?;
        }
        // scope 为空 = VS Code 的「默认 token 前景」（没有这一条时 `source` 也不一定写）。
        if scopes.is_empty() {
            if let Some(colour) = foreground {
                style_table[Style::Default as usize] = colour;
                style_set[Style::Default as usize] = true;
                recognised = true;
            }
            if font.unsupported_for(Style::Default) {
                report.font_styles += 1;
            }
            continue;
        }

        let mut entry_style_unsupported = false;
        for scope in scopes {
            if scope.chars().count() > MAX_SCOPE_CHARS {
                return Err(Error::ScopeTooLong {
                    limit: MAX_SCOPE_CHARS,
                    found: scope.chars().count(),
                });
            }
            let concrete = concrete_scope(&scope);
            if concrete.is_empty() {
                continue;
            }
            let Some(style) = style_for_scope(&concrete) else {
                report.ignored_scopes += 1;
                if report.ignored_scope_examples.len() < MAX_SCOPE_EXAMPLES {
                    report
                        .ignored_scope_examples
                        .push(clean_text(&concrete, 40));
                }
                continue;
            };
            recognised = true;
            report.mapped_scopes += 1;
            let target = font.emphasis(style);
            if let Some(colour) = foreground {
                // `markup.heading` 带 `fontStyle: bold` 时，heading 的正文色仍要
                // 落到 `Markup`（标题这一类的颜色），粗体的强调色另落一格。
                // `markup.bold` 自己已经映射到 `Bold`，不会重复写 `Markup`。
                if style == Style::Markup && target != Style::Markup {
                    style_table[Style::Markup as usize] = colour;
                    style_set[Style::Markup as usize] = true;
                }
                style_table[target as usize] = colour;
                style_set[target as usize] = true;
            }
            if font.unsupported_for(target) {
                entry_style_unsupported = true;
            }
        }
        if entry_style_unsupported {
            report.font_styles += 1;
        }
    }

    if !recognised {
        return Err(Error::NoKnownScopes);
    }

    // ── 3. `editor.foreground` 与 token 默认前景只能有一个正文色 ──────
    //
    // 本项目不同时维护「UI 正文色」与「语法默认色」——`body_segments` 用 `ui.fg`
    // 补空隙，而 `Style::Default` 又必须等于它。两条外部来源冲突时
    // `editor.foreground` 优先（VS Code 的正文色比 token 默认色更“官方”）。
    if ui_set[UiField::Fg.index()] {
        style_table[Style::Default as usize] = ui.fg;
        style_set[Style::Default as usize] = true;
    } else if style_set[Style::Default as usize] {
        ui.fg = style_table[Style::Default as usize];
        ui_set[UiField::Fg.index()] = true;
    }

    // ── 4. 缺色统计（在修复之前，报告的是「文件里没写」）──────────────
    report.ui_fallbacks = ui_set.iter().filter(|set| !**set).count();
    report.style_fallbacks = style_set.iter().filter(|set| !**set).count();

    // ── 5. 对比度修复：宁可回退，也不产生不可读配色 ────────────────────
    ui.fg = repair(ui.fg, &[ui.bg], base.ui.fg, &mut report);
    // 当前行带与选区是**底色**：让它们给正文让路，而不是反过来逼正文选一个
    // 在两种底上都读不清的颜色。只有真的读不清时才改，并计入 `repaired_colours`。
    if contrast(ui.fg, ui.current_line_bg) < MIN_CONTRAST {
        ui.current_line_bg = surface_near(ui.bg, ui.fg);
        report.repaired_colours += 1;
    }
    if contrast(ui.fg, ui.selection_bg) < MIN_CONTRAST {
        ui.selection_bg = surface_near(ui.bg, ui.fg);
        report.repaired_colours += 1;
    }
    style_table[Style::Default as usize] = ui.fg;

    ui.gutter_fg = repair(
        ui.gutter_fg,
        &[ui.gutter_bg],
        base.ui.gutter_fg,
        &mut report,
    );
    ui.status_fg = repair(
        ui.status_fg,
        &[ui.status_bg, ui.prompt_bg],
        base.ui.status_fg,
        &mut report,
    );
    ui.caret_fg = repair(ui.caret_fg, &[ui.bg], base.ui.caret_fg, &mut report);
    ui.tab_active_fg = repair(
        ui.tab_active_fg,
        &[ui.tab_active_bg],
        base.ui.tab_active_fg,
        &mut report,
    );
    ui.tab_fg = repair(ui.tab_fg, &[ui.tabbar_bg], base.ui.tab_fg, &mut report);
    ui.tab_dirty_fg = repair(
        ui.tab_dirty_fg,
        &[ui.tab_active_bg, ui.tabbar_bg],
        base.ui.tab_dirty_fg,
        &mut report,
    );
    ui.tree_fg = repair(ui.tree_fg, &[ui.tree_bg], base.ui.tree_fg, &mut report);
    ui.tree_error_fg = repair(
        ui.tree_error_fg,
        &[ui.tree_bg],
        base.ui.tree_error_fg,
        &mut report,
    );
    ui.chrome_fg = repair(
        ui.chrome_fg,
        &[
            ui.chrome_bg,
            ui.chrome_hover_bg,
            ui.chrome_active_bg,
            ui.menu_popup_bg,
        ],
        base.ui.chrome_fg,
        &mut report,
    );
    ui.chrome_fg_disabled = repair(
        ui.chrome_fg_disabled,
        &[ui.chrome_bg, ui.menu_popup_bg],
        base.ui.chrome_fg_disabled,
        &mut report,
    );

    // 语义色对正文底：缺色回退到当前主题之后，若当前主题的那一色在新背景上
    // 也读不出来（典型：把亮色主题的正文底搬进暗色主题），退到正文色。
    for style in Style::ALL {
        if style == Style::Default {
            continue;
        }
        let current = style_table[style as usize];
        if contrast(current, ui.bg) >= MIN_CONTRAST {
            continue;
        }
        let base_colour = base.syntax.get(style);
        let replacement = if contrast(base_colour, ui.bg) >= MIN_CONTRAST {
            base_colour
        } else {
            ui.fg
        };
        style_table[style as usize] = replacement;
        report.repaired_colours += 1;
    }

    let theme = Theme {
        syntax: Colours::from_table(style_table),
        ui,
    };
    Ok(Imported {
        theme,
        name,
        report,
    })
}

/// 把一套主题导出成可再次导入的严格 JSON（`name` / `colors` / `tokenColors`）。
pub fn export(theme: &Theme, name: &str) -> String {
    let mut out = String::with_capacity(4096);
    out.push_str("{\n  \"name\": ");
    push_json_string(&mut out, name);
    out.push_str(",\n  \"colors\": {\n");
    for (index, field) in UiField::ALL.iter().enumerate() {
        out.push_str("    ");
        push_json_string(&mut out, field.key());
        out.push_str(": ");
        push_json_string(&mut out, &colour_text(field.get(&theme.ui)));
        if index + 1 < UiField::COUNT {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("  },\n  \"tokenColors\": [\n");
    for (index, entry) in TOKEN_EXPORT.iter().enumerate() {
        out.push_str("    {\n      \"scope\": ");
        push_json_string(&mut out, entry.scope);
        out.push_str(",\n      \"settings\": {\n        \"foreground\": ");
        push_json_string(&mut out, &colour_text(theme.syntax.get(entry.style)));
        if !entry.font_style.is_empty() {
            out.push_str(",\n        \"fontStyle\": ");
            push_json_string(&mut out, entry.font_style);
        }
        out.push_str("\n      }\n    }");
        if index + 1 < TOKEN_EXPORT.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("  ]\n}\n");
    out
}

/// 把 [`export`] 的结果写到磁盘。失败原因与 [`Error::Io`] 同一个出口。
pub fn write(path: &Path, theme: &Theme, name: &str) -> Result<(), Error> {
    std::fs::write(path, export(theme, name))
        .map_err(|e| Error::WriteIo(format!("{}：{e}", path.display())))
}

// ══════════════════════════════════════════════════════════════════════
// UI 字段
// ══════════════════════════════════════════════════════════════════════

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum UiField {
    Bg,
    Fg,
    GutterFg,
    GutterBg,
    CurrentLineBg,
    CurrentLineEdge,
    StatusBg,
    StatusFg,
    CaretFg,
    SelectionBg,
    PromptBg,
    PromptEdge,
    TabbarBg,
    TabActiveBg,
    TabActiveFg,
    TabFg,
    TabDirtyFg,
    TreeBg,
    TreeFg,
    TreeErrorFg,
    ChromeBg,
    ChromeFg,
    ChromeFgDisabled,
    ChromeHoverBg,
    ChromeActiveBg,
    MenuPopupBg,
    MenuPopupEdge,
}

impl UiField {
    const ALL: [UiField; 27] = [
        UiField::Bg,
        UiField::Fg,
        UiField::GutterFg,
        UiField::GutterBg,
        UiField::CurrentLineBg,
        UiField::CurrentLineEdge,
        UiField::StatusBg,
        UiField::StatusFg,
        UiField::CaretFg,
        UiField::SelectionBg,
        UiField::PromptBg,
        UiField::PromptEdge,
        UiField::TabbarBg,
        UiField::TabActiveBg,
        UiField::TabActiveFg,
        UiField::TabFg,
        UiField::TabDirtyFg,
        UiField::TreeBg,
        UiField::TreeFg,
        UiField::TreeErrorFg,
        UiField::ChromeBg,
        UiField::ChromeFg,
        UiField::ChromeFgDisabled,
        UiField::ChromeHoverBg,
        UiField::ChromeActiveBg,
        UiField::MenuPopupBg,
        UiField::MenuPopupEdge,
    ];
    const COUNT: usize = Self::ALL.len();

    const fn index(self) -> usize {
        self as usize
    }

    fn get(self, ui: &UiColours) -> u32 {
        match self {
            UiField::Bg => ui.bg,
            UiField::Fg => ui.fg,
            UiField::GutterFg => ui.gutter_fg,
            UiField::GutterBg => ui.gutter_bg,
            UiField::CurrentLineBg => ui.current_line_bg,
            UiField::CurrentLineEdge => ui.current_line_edge,
            UiField::StatusBg => ui.status_bg,
            UiField::StatusFg => ui.status_fg,
            UiField::CaretFg => ui.caret_fg,
            UiField::SelectionBg => ui.selection_bg,
            UiField::PromptBg => ui.prompt_bg,
            UiField::PromptEdge => ui.prompt_edge,
            UiField::TabbarBg => ui.tabbar_bg,
            UiField::TabActiveBg => ui.tab_active_bg,
            UiField::TabActiveFg => ui.tab_active_fg,
            UiField::TabFg => ui.tab_fg,
            UiField::TabDirtyFg => ui.tab_dirty_fg,
            UiField::TreeBg => ui.tree_bg,
            UiField::TreeFg => ui.tree_fg,
            UiField::TreeErrorFg => ui.tree_error_fg,
            UiField::ChromeBg => ui.chrome_bg,
            UiField::ChromeFg => ui.chrome_fg,
            UiField::ChromeFgDisabled => ui.chrome_fg_disabled,
            UiField::ChromeHoverBg => ui.chrome_hover_bg,
            UiField::ChromeActiveBg => ui.chrome_active_bg,
            UiField::MenuPopupBg => ui.menu_popup_bg,
            UiField::MenuPopupEdge => ui.menu_popup_edge,
        }
    }

    fn set(self, ui: &mut UiColours, colour: u32) {
        match self {
            UiField::Bg => ui.bg = colour,
            UiField::Fg => ui.fg = colour,
            UiField::GutterFg => ui.gutter_fg = colour,
            UiField::GutterBg => ui.gutter_bg = colour,
            UiField::CurrentLineBg => ui.current_line_bg = colour,
            UiField::CurrentLineEdge => ui.current_line_edge = colour,
            UiField::StatusBg => ui.status_bg = colour,
            UiField::StatusFg => ui.status_fg = colour,
            UiField::CaretFg => ui.caret_fg = colour,
            UiField::SelectionBg => ui.selection_bg = colour,
            UiField::PromptBg => ui.prompt_bg = colour,
            UiField::PromptEdge => ui.prompt_edge = colour,
            UiField::TabbarBg => ui.tabbar_bg = colour,
            UiField::TabActiveBg => ui.tab_active_bg = colour,
            UiField::TabActiveFg => ui.tab_active_fg = colour,
            UiField::TabFg => ui.tab_fg = colour,
            UiField::TabDirtyFg => ui.tab_dirty_fg = colour,
            UiField::TreeBg => ui.tree_bg = colour,
            UiField::TreeFg => ui.tree_fg = colour,
            UiField::TreeErrorFg => ui.tree_error_fg = colour,
            UiField::ChromeBg => ui.chrome_bg = colour,
            UiField::ChromeFg => ui.chrome_fg = colour,
            UiField::ChromeFgDisabled => ui.chrome_fg_disabled = colour,
            UiField::ChromeHoverBg => ui.chrome_hover_bg = colour,
            UiField::ChromeActiveBg => ui.chrome_active_bg = colour,
            UiField::MenuPopupBg => ui.menu_popup_bg = colour,
            UiField::MenuPopupEdge => ui.menu_popup_edge = colour,
        }
    }

    /// VS Code `colors` 里的键。导出与导入**共用这张表**，于是往返不会漏字段。
    const fn key(self) -> &'static str {
        match self {
            UiField::Bg => "editor.background",
            UiField::Fg => "editor.foreground",
            UiField::GutterFg => "editorLineNumber.foreground",
            UiField::GutterBg => "editorGutter.background",
            UiField::CurrentLineBg => "editor.lineHighlightBackground",
            UiField::CurrentLineEdge => "editor.lineHighlightBorder",
            UiField::StatusBg => "statusBar.background",
            UiField::StatusFg => "statusBar.foreground",
            UiField::CaretFg => "editorCursor.foreground",
            UiField::SelectionBg => "editor.selectionBackground",
            UiField::PromptBg => "quickInput.background",
            UiField::PromptEdge => "focusBorder",
            UiField::TabbarBg => "editorGroupHeader.tabsBackground",
            UiField::TabActiveBg => "tab.activeBackground",
            UiField::TabActiveFg => "tab.activeForeground",
            UiField::TabFg => "tab.inactiveForeground",
            UiField::TabDirtyFg => "gitDecoration.modifiedResourceForeground",
            UiField::TreeBg => "sideBar.background",
            UiField::TreeFg => "sideBar.foreground",
            UiField::TreeErrorFg => "errorForeground",
            UiField::ChromeBg => "titleBar.activeBackground",
            UiField::ChromeFg => "menu.foreground",
            UiField::ChromeFgDisabled => "disabledForeground",
            UiField::ChromeHoverBg => "toolbar.hoverBackground",
            UiField::ChromeActiveBg => "toolbar.activeBackground",
            UiField::MenuPopupBg => "menu.dropdownBackground",
            UiField::MenuPopupEdge => "menu.border",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|field| field.key().eq_ignore_ascii_case(key))
    }
}

// ══════════════════════════════════════════════════════════════════════
// scope → Style
// ══════════════════════════════════════════════════════════════════════

/// `(scope 前缀, 语义色)`，**顺序有意义**（具体在前，通用在后）。
const SCOPE_RULES: &[(&str, Style)] = &[
    ("markup.bold.italic", Style::BoldItalic),
    ("markup.bold", Style::Bold),
    ("markup.italic", Style::Italic),
    ("markup.heading", Style::Markup),
    ("markup.underline.link", Style::Markup),
    ("markup.link", Style::Markup),
    ("markup", Style::Markup),
    ("string.other.link", Style::Markup),
    ("entity.name.tag", Style::Keyword),
    ("entity.other.attribute-name", Style::Meta),
    ("entity.name.function.decorator", Style::Meta),
    ("entity.name.function", Style::Function),
    ("support.function", Style::Function),
    ("entity.name.type", Style::Type),
    ("entity.name.class", Style::Type),
    ("entity.name.struct", Style::Type),
    ("entity.name.enum", Style::Type),
    ("entity.name.interface", Style::Type),
    ("entity.name.trait", Style::Type),
    ("entity.name.namespace", Style::Type),
    ("entity.name.module", Style::Type),
    ("entity.other.inherited-class", Style::Type),
    ("support.type.property-name", Style::Meta),
    ("support.type", Style::Type),
    ("support.class", Style::Type),
    ("support.constant", Style::Type),
    ("variable.other.constant", Style::Type),
    ("constant.numeric", Style::Number),
    ("constant", Style::Type),
    ("variable", Style::Default),
    ("keyword.operator", Style::Operator),
    ("keyword", Style::Keyword),
    ("storage", Style::Keyword),
    ("string", Style::String),
    ("comment", Style::Comment),
    ("punctuation", Style::Operator),
    ("operator", Style::Operator),
    ("meta", Style::Meta),
    ("invalid", Style::Meta),
    ("source", Style::Default),
    ("text", Style::Default),
    ("entity.name", Style::Type),
];

/// 把外部 scope 映射到现有语义色；不认识的返回 `None`（调用方负责计数）。
pub fn style_for_scope(scope: &str) -> Option<Style> {
    let scope = scope.trim();
    if scope.is_empty() {
        return None;
    }
    for (prefix, style) in SCOPE_RULES {
        if scope.eq_ignore_ascii_case(prefix)
            || scope.get(prefix.len()..).is_some_and(|rest| {
                rest.starts_with('.') && scope[..prefix.len()].eq_ignore_ascii_case(prefix)
            })
        {
            return Some(*style);
        }
    }
    None
}

/// 一个 scope 选择器里「真正要着的那个 token」：取最后一个以空白分隔的部分。
///
/// `source.js meta.function entity.name.function` 的最后一段才是函数名；逗号列表由
/// [`collect_scopes`] 先拆开。
fn concrete_scope(scope: &str) -> String {
    scope
        .split_whitespace()
        .last()
        .unwrap_or(scope)
        .trim_start_matches('-')
        .to_string()
}

// ══════════════════════════════════════════════════════════════════════
// 颜色 / 对比度 / 小工具
// ══════════════════════════════════════════════════════════════════════

/// 解析 `#RGB` / `#RRGGBB` → `COLORREF`（`0x00BBGGRR`）。
pub fn parse_colour(text: &str) -> Option<u32> {
    let text = text.trim();
    let hex = text.strip_prefix('#')?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let (r, g, b) = match hex.len() {
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()?;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()?;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()?;
            (r * 17, g * 17, b * 17)
        }
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            (r, g, b)
        }
        _ => return None,
    };
    Some((u32::from(b) << 16) | (u32::from(g) << 8) | u32::from(r))
}

/// `COLORREF` → `#RRGGBB`（导出用）。
pub fn colour_text(colour: u32) -> String {
    let r = colour & 0xFF;
    let g = (colour >> 8) & 0xFF;
    let b = (colour >> 16) & 0xFF;
    format!("#{r:02X}{g:02X}{b:02X}")
}

fn lum(colour: u32) -> i32 {
    (((colour >> 16) & 0xFF) + ((colour >> 8) & 0xFF) + (colour & 0xFF)) as i32
}

fn contrast(a: u32, b: u32) -> i32 {
    (lum(a) - lum(b)).abs()
}

fn readable(colour: u32, backgrounds: &[u32]) -> bool {
    backgrounds
        .iter()
        .all(|background| contrast(colour, *background) >= MIN_CONTRAST)
}

/// 在当前正文底上混入 12% 的前景色，得到一个「看得出是一块带、又不会吃掉字」的底色。
fn surface_near(bg: u32, fg: u32) -> u32 {
    let mix = |shift: u32| -> u32 {
        let b = (bg >> shift) & 0xFF;
        let f = (fg >> shift) & 0xFF;
        ((b * 88 + f * 12) / 100) & 0xFF
    };
    (mix(16) << 16) | (mix(8) << 8) | mix(0)
}

/// 前景在任一背景上读不清时，按「当前主题该色 → 纯白 → 纯黑」顺序换一个。
fn repair(colour: u32, backgrounds: &[u32], base_colour: u32, report: &mut Report) -> u32 {
    if readable(colour, backgrounds) {
        return colour;
    }
    for candidate in [base_colour, 0x00FF_FFFF, 0x0000_0000] {
        if readable(candidate, backgrounds) {
            report.repaired_colours += 1;
            return candidate;
        }
    }
    // 极端情形：背景里同时有纯黑与纯白（任何前景都不满足三通道差 200）。
    // 取「最不坏」的那个，仍然计数，绝不静默。
    let chosen = [base_colour, 0x00FF_FFFF, 0x0000_0000]
        .into_iter()
        .max_by_key(|candidate| {
            backgrounds
                .iter()
                .map(|background| contrast(*candidate, *background))
                .min()
                .unwrap_or(0)
        })
        .unwrap_or(0x00FF_FFFF);
    report.repaired_colours += 1;
    chosen
}

fn clean_text(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut last_space = false;
    for ch in raw.trim().chars() {
        let ch = if ch.is_control() { ' ' } else { ch };
        if ch == ' ' {
            if !last_space && !out.is_empty() {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(ch);
            last_space = false;
        }
        if out.chars().count() >= max_chars {
            break;
        }
    }
    out.trim_end().to_string()
}

#[derive(Debug, Clone, Copy, Default)]
struct FontStyle {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
}

impl FontStyle {
    fn parse(raw: &str) -> Self {
        let mut style = Self::default();
        for word in raw.split_whitespace() {
            match word.to_ascii_lowercase().as_str() {
                "bold" => style.bold = true,
                "italic" => style.italic = true,
                "underline" => style.underline = true,
                "strikethrough" => style.strike = true,
                _ => {}
            }
        }
        style
    }

    /// 把 `markup` 的粗/斜映射到三个强调色；其他样式原样返回。
    fn emphasis(self, style: Style) -> Style {
        if style != Style::Markup {
            return style;
        }
        match (self.bold, self.italic) {
            (true, true) => Style::BoldItalic,
            (true, false) => Style::Bold,
            (false, true) => Style::Italic,
            (false, false) => Style::Markup,
        }
    }

    /// 这个条目有没有「本项目的绘制层呈现不了」的样式。
    fn unsupported_for(self, style: Style) -> bool {
        if self.underline || self.strike {
            return true;
        }
        let flags = self.bold || self.italic;
        let emphasis = style.is_emphasis();
        flags && !emphasis
    }
}

// ══════════════════════════════════════════════════════════════════════
// 导出表
// ══════════════════════════════════════════════════════════════════════

struct TokenExport {
    scope: &'static str,
    style: Style,
    font_style: &'static str,
}

const TOKEN_EXPORT: &[TokenExport] = &[
    TokenExport {
        scope: "source",
        style: Style::Default,
        font_style: "",
    },
    TokenExport {
        scope: "comment",
        style: Style::Comment,
        font_style: "",
    },
    TokenExport {
        scope: "keyword",
        style: Style::Keyword,
        font_style: "",
    },
    TokenExport {
        scope: "entity.name.type",
        style: Style::Type,
        font_style: "",
    },
    TokenExport {
        scope: "string",
        style: Style::String,
        font_style: "",
    },
    TokenExport {
        scope: "constant.numeric",
        style: Style::Number,
        font_style: "",
    },
    TokenExport {
        scope: "entity.name.function",
        style: Style::Function,
        font_style: "",
    },
    TokenExport {
        scope: "meta",
        style: Style::Meta,
        font_style: "",
    },
    TokenExport {
        scope: "markup",
        style: Style::Markup,
        font_style: "",
    },
    TokenExport {
        scope: "keyword.operator",
        style: Style::Operator,
        font_style: "",
    },
    TokenExport {
        scope: "markup.bold",
        style: Style::Bold,
        font_style: "bold",
    },
    TokenExport {
        scope: "markup.italic",
        style: Style::Italic,
        font_style: "italic",
    },
    TokenExport {
        scope: "markup.bold.italic",
        style: Style::BoldItalic,
        font_style: "bold italic",
    },
];

fn push_json_string(out: &mut String, text: &str) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            ch if ch < '\u{20}' => out.push_str(&format!("\\u{:04X}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
}

// ══════════════════════════════════════════════════════════════════════
// 极简 JSON / JSONC 解析器（零第三方依赖）
// ══════════════════════════════════════════════════════════════════════

#[derive(Debug, Clone, PartialEq)]
enum Json {
    Object(Vec<(String, Json)>),
    Array(Vec<Json>),
    String(String),
    Other,
}

impl Json {
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(items) => items
                .iter()
                .rev()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(value) => Some(value),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
struct ParseError {
    at: usize,
    message: String,
}

impl ParseError {
    fn describe(&self) -> String {
        format!("第 {} 个字节附近：{}", self.at + 1, self.message)
    }
}

const MAX_JSON_DEPTH: usize = 64;

struct Parser<'a> {
    src: &'a str,
    at: usize,
    depth: usize,
}

fn parse_json(text: &str) -> Result<Json, ParseError> {
    let mut parser = Parser {
        src: text,
        at: 0,
        depth: 0,
    };
    let value = parser.value()?;
    parser.skip_ws()?;
    if parser.at != parser.src.len() {
        return Err(parser.error("JSON 结束后还有多余内容"));
    }
    Ok(value)
}

impl<'a> Parser<'a> {
    fn error(&self, message: &str) -> ParseError {
        ParseError {
            at: self.at,
            message: message.to_string(),
        }
    }

    fn peek(&self) -> Option<u8> {
        self.src.as_bytes().get(self.at).copied()
    }

    fn bump(&mut self) {
        self.at += 1;
    }

    fn skip_ws(&mut self) -> Result<(), ParseError> {
        loop {
            while self.peek().is_some_and(|b| b.is_ascii_whitespace()) {
                self.bump();
            }
            let rest = &self.src[self.at..];
            if rest.starts_with("//") {
                self.at += 2;
                while self.peek().is_some_and(|b| b != b'\n') {
                    self.bump();
                }
                continue;
            }
            if rest.starts_with("/*") {
                self.at += 2;
                let Some(end) = self.src[self.at..].find("*/") else {
                    return Err(self.error("块注释没有结束"));
                };
                self.at += end + 2;
                continue;
            }
            return Ok(());
        }
    }

    fn value(&mut self) -> Result<Json, ParseError> {
        self.skip_ws()?;
        match self.peek() {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => self.string().map(Json::String),
            Some(b't') => {
                self.literal("true")?;
                Ok(Json::Other)
            }
            Some(b'f') => {
                self.literal("false")?;
                Ok(Json::Other)
            }
            Some(b'n') => {
                self.literal("null")?;
                Ok(Json::Other)
            }
            Some(b'-') | Some(b'0'..=b'9') => self.number(),
            Some(_) => Err(self.error("这里应当是一个 JSON 值")),
            None => Err(self.error("JSON 意外结束")),
        }
    }

    fn literal(&mut self, text: &str) -> Result<(), ParseError> {
        if self.src[self.at..].starts_with(text) {
            self.at += text.len();
            Ok(())
        } else {
            Err(self.error("不是合法的字面量"))
        }
    }

    fn object(&mut self) -> Result<Json, ParseError> {
        self.bump(); // {
        self.enter()?;
        let mut items = Vec::new();
        loop {
            self.skip_ws()?;
            if self.peek() == Some(b'}') {
                self.bump();
                self.depth -= 1;
                return Ok(Json::Object(items));
            }
            let key = self.string()?;
            self.skip_ws()?;
            if self.peek() != Some(b':') {
                return Err(self.error("对象的键后面应当是 `:`"));
            }
            self.bump();
            let value = self.value()?;
            items.push((key, value));
            self.skip_ws()?;
            match self.peek() {
                Some(b',') => {
                    self.bump();
                    self.skip_ws()?;
                    // JSONC：允许尾逗号。
                    if self.peek() == Some(b'}') {
                        self.bump();
                        self.depth -= 1;
                        return Ok(Json::Object(items));
                    }
                }
                Some(b'}') => {
                    self.bump();
                    self.depth -= 1;
                    return Ok(Json::Object(items));
                }
                _ => return Err(self.error("对象成员之间应当是 `,` 或 `}`")),
            }
        }
    }

    fn array(&mut self) -> Result<Json, ParseError> {
        self.bump(); // [
        self.enter()?;
        let mut items = Vec::new();
        loop {
            self.skip_ws()?;
            if self.peek() == Some(b']') {
                self.bump();
                self.depth -= 1;
                return Ok(Json::Array(items));
            }
            items.push(self.value()?);
            self.skip_ws()?;
            match self.peek() {
                Some(b',') => {
                    self.bump();
                    self.skip_ws()?;
                    if self.peek() == Some(b']') {
                        self.bump();
                        self.depth -= 1;
                        return Ok(Json::Array(items));
                    }
                }
                Some(b']') => {
                    self.bump();
                    self.depth -= 1;
                    return Ok(Json::Array(items));
                }
                _ => return Err(self.error("数组元素之间应当是 `,` 或 `]`")),
            }
        }
    }

    fn enter(&mut self) -> Result<(), ParseError> {
        self.depth += 1;
        if self.depth > MAX_JSON_DEPTH {
            return Err(self.error("JSON 嵌套太深"));
        }
        Ok(())
    }

    fn string(&mut self) -> Result<String, ParseError> {
        if self.peek() != Some(b'"') {
            return Err(self.error("这里应当是一个字符串"));
        }
        self.bump();
        let mut out = String::new();
        loop {
            let Some(byte) = self.peek() else {
                return Err(self.error("字符串没有结束"));
            };
            match byte {
                b'"' => {
                    self.bump();
                    return Ok(out);
                }
                b'\\' => {
                    self.bump();
                    let Some(escape) = self.peek() else {
                        return Err(self.error("转义序列没有结束"));
                    };
                    self.bump();
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{08}'),
                        b'f' => out.push('\u{0C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let high = self.hex4()?;
                            let value = if (0xD800..=0xDBFF).contains(&high) {
                                // 代理对：后面必须紧跟 `\uXXXX` 低位。
                                if self.src[self.at..].starts_with("\\u") {
                                    self.at += 2;
                                    let low = self.hex4()?;
                                    if !(0xDC00..=0xDFFF).contains(&low) {
                                        return Err(self.error("代理对的低位不合法"));
                                    }
                                    0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00)
                                } else {
                                    return Err(self.error("代理对缺少低位"));
                                }
                            } else if (0xDC00..=0xDFFF).contains(&high) {
                                return Err(self.error("孤立的代理对低位"));
                            } else {
                                high
                            };
                            let Some(ch) = char::from_u32(value) else {
                                return Err(self.error("\\u 转义不是合法的 Unicode 标量"));
                            };
                            out.push(ch);
                        }
                        _ => return Err(self.error("不认识的转义字符")),
                    }
                }
                0x00..=0x1F => return Err(self.error("字符串里有未转义的控制字符")),
                b if b < 0x80 => {
                    out.push(b as char);
                    self.bump();
                }
                _ => {
                    let Some(ch) = self.src[self.at..].chars().next() else {
                        return Err(self.error("字符串没有结束"));
                    };
                    out.push(ch);
                    self.at += ch.len_utf8();
                }
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, ParseError> {
        let Some(end) = self.at.checked_add(4) else {
            return Err(self.error("\\u 转义不完整"));
        };
        let Some(text) = self.src.get(self.at..end) else {
            return Err(self.error("\\u 转义不完整"));
        };
        if !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(self.error("\\u 转义里有非十六进制字符"));
        }
        let value = u32::from_str_radix(text, 16).map_err(|_| self.error("\\u 转义不合法"))?;
        self.at = end;
        Ok(value)
    }

    fn number(&mut self) -> Result<Json, ParseError> {
        let start = self.at;
        if self.peek() == Some(b'-') {
            self.bump();
        }
        let mut digits = 0usize;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.bump();
            digits += 1;
        }
        if digits == 0 {
            return Err(self.error("数字不合法（缺少整数部分）"));
        }
        if self.peek() == Some(b'.') {
            self.bump();
            let mut fraction = 0usize;
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.bump();
                fraction += 1;
            }
            if fraction == 0 {
                return Err(self.error("数字不合法（小数点后没有数字）"));
            }
        }
        if self.peek().is_some_and(|b| b == b'e' || b == b'E') {
            self.bump();
            if self.peek().is_some_and(|b| b == b'+' || b == b'-') {
                self.bump();
            }
            let mut exponent = 0usize;
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.bump();
                exponent += 1;
            }
            if exponent == 0 {
                return Err(self.error("数字不合法（指数没有数字）"));
            }
        }
        if self.at == start {
            return Err(self.error("数字不合法"));
        }
        Ok(Json::Other)
    }
}

fn collect_scopes(scope: &Json, out: &mut Vec<String>) -> Result<(), Error> {
    match scope {
        Json::String(text) => {
            for part in text.split(',') {
                let part = part.trim();
                if !part.is_empty() {
                    out.push(part.to_string());
                }
            }
            Ok(())
        }
        Json::Array(items) => {
            for item in items {
                collect_scopes(item, out)?;
            }
            Ok(())
        }
        Json::Other => Err(Error::BadShape("scope 必须是字符串或字符串数组")),
        Json::Object(_) => Err(Error::BadShape("scope 必须是字符串或字符串数组")),
    }
}

#[cfg(test)]
mod tests;
