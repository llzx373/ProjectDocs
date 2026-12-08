//! **设置项的 schema（P2）**：键 → 类型 / 默认值 / 合法范围 / 应用时机。
//!
//! # 为什么需要一份独立的 schema
//!
//! P1 是只读页，值可以是任何字符串 —— 最坏结果是「显示了一个看不懂的值」。P2 起
//! 用户能改，于是「什么值算合法」必须是一份**可执行的**定义：`convert_limit_mb=0`
//! 如果被写进设置文件，下一次保存就会静默地拒绝转码（`settings::get_u64` 把 0
//! 当成「没设置」）。schema 是唯一的判据 —— 页面校验、写盘、将来的迁移都读它，
//! 而不是各处再写一遍 `if !(1..=4096).contains(&n)`。
//!
//! # 为什么只有「已接线」的键在这里
//!
//! 一个键进了 schema、页面就能改它，用户会期待「改了有用」。所以本表只收已经接线的键，
//! 包括主题、软换行、默认只读、缩进、转码、外观、保存与导航偏好。
//! 计划里其余几十项留在 `settings_page` 的展示表里标「未接线」，等对应的 P3/P4
//! 批次接上读写路径后再搬进来 —— 那比提前声明一堆「能改但没用」的键诚实。
//!
//! # 应用时机（`Apply`）
//!
//! schema 里写死每个键**什么时候生效**，页面据此在值后面标注「立即 / 下次打开 /
//! 下次保存 / 需重启」。这是 SETTINGS-PLAN §5「应用时机」那张表的可执行版本。

// P2 的编辑 UI 在下一步接（与 `settings.rs` / `settings_page.rs` 同一写法）。
#![allow(dead_code)]

use crate::settings::Settings;

/// 一个设置项的值类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// 开关（`true` / `false`）。
    Bool,
    /// 整数，闭区间 `min..=max`。
    Int {
        /// 下界。
        min: u32,
        /// 上界。
        max: u32,
    },
    /// 枚举；`allowed[0]` 必须等于 [`Spec::default`]。
    Enum(&'static [&'static str]),
    /// 单行文本（字节上限）。
    Text {
        /// 最大字节数。
        max: usize,
        /// 空串是否合法（`keymap.custom` 的「什么都没绑」就是空串）。
        allow_empty: bool,
    },
}

impl Kind {
    /// 类型的中文短名（页面「类型」列与错误提示用）。
    pub fn label(self) -> &'static str {
        match self {
            Kind::Bool => "开关",
            Kind::Int { .. } => "整数",
            Kind::Enum(_) => "枚举",
            Kind::Text { .. } => "文本",
        }
    }
}

/// 改完什么时候生效。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Apply {
    /// 立即（改完这一帧就重排 / 重绘）。
    Live,
    /// 下一次打开文件才生效（缩进在打开时定下 —— 见 `Editing::indent` 的文档）。
    NextOpen,
    /// 下一次保存才生效（转码上限只在保存路径上读）。
    NextSave,
    /// 下一次启动才生效（启动期读一次的键）。
    Restart,
}

impl Apply {
    /// 页面上的短标注。
    pub fn label(self) -> &'static str {
        match self {
            Apply::Live => "立即",
            Apply::NextOpen => "下次打开",
            Apply::NextSave => "下次保存",
            Apply::Restart => "需重启",
        }
    }
}

/// 一个设置项的定义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spec {
    /// 键名（设置文件里的拼写）。
    pub key: &'static str,
    /// 值类型与范围。
    pub kind: Kind,
    /// 默认值（必须是该类型的合法值）。
    pub default: &'static str,
    /// 应用时机。
    pub apply: Apply,
}

/// 主题的 5 个 ASCII 名（与 `theme::ThemeName::ASCII` 同一组）。
const THEME_NAMES: &[&str] = &[
    "dark",
    "light",
    "solarized-dark",
    "high-contrast",
    "monokai",
];

/// 缩进风格：`language` = 按语言（FR-2.6）。
const INDENT_STYLES: &[&str] = &["language", "spaces", "tabs"];

/// P2 已接线的全部设置项。
///
/// 顺序 = 页面「外观 / 编辑器 / 文件与编码」各分类里的显示顺序（`settings_page`
/// 的展示表按分类排；这里按「先外观、后编辑器、再文件」排，与之一致）。
pub static SPECS: &[Spec] = &[
    Spec {
        key: "theme",
        kind: Kind::Enum(THEME_NAMES),
        default: "dark",
        apply: Apply::Live,
    },
    Spec {
        key: "wrap",
        kind: Kind::Bool,
        default: "false",
        apply: Apply::Live,
    },
    Spec {
        key: "indent.style",
        kind: Kind::Enum(INDENT_STYLES),
        default: "language",
        apply: Apply::NextOpen,
    },
    Spec {
        key: "indent.width",
        kind: Kind::Int { min: 1, max: 16 },
        default: "4",
        apply: Apply::NextOpen,
    },
    Spec {
        key: "match_brackets",
        kind: Kind::Bool,
        default: "true",
        apply: Apply::Live,
    },
    Spec {
        key: "auto_indent",
        kind: Kind::Bool,
        default: "true",
        apply: Apply::Live,
    },
    Spec {
        key: "reader.default_read_only",
        kind: Kind::Bool,
        default: "true",
        apply: Apply::NextOpen,
    },
    Spec {
        key: "convert_limit_mb",
        kind: Kind::Int {
            min: 1,
            max: 4096,
        },
        default: "1024",
        apply: Apply::NextSave,
    },
    // **P2 第二轮**：滚轮行数与光标闪烁 —— 两项都是「启动时读、改完立即生效」的
    // 运行时偏好（见 `app::startup_prefs` 与 `app::apply_setting_live`）。
    Spec {
        key: "mouse_wheel_lines",
        kind: Kind::Int { min: 1, max: 20 },
        default: "3",
        apply: Apply::Live,
    },
    Spec {
        key: "caret_blink_ms",
        kind: Kind::Int {
            min: 200,
            max: 2000,
        },
        default: "530",
        apply: Apply::Live,
    },
    // **P2 第三轮**：外观开关。行号槽关掉时 `Geometry::measure` 与 `body_metrics`
    // 一起把槽宽算成 0（两处同一条分支，错位 56 px 是这里的典型 bug）。
    Spec {
        key: "show_line_numbers",
        kind: Kind::Bool,
        default: "true",
        apply: Apply::Live,
    },
    // **P2 第四轮**：状态栏显隐。**重启生效**：它参与大量布局缓存（`page_rows`、
    // 四个侧栏容量、状态栏命中矩形），运行期改要重算的东西太多，先做成诚实的
    // 重启项（页面显示「需重启」），而不是一个改了没反应的开关。
    Spec {
        key: "show_status_bar",
        kind: Kind::Bool,
        default: "true",
        apply: Apply::Restart,
    },
    Spec {
        key: "scrollbar.width",
        kind: Kind::Int { min: 8, max: 24 },
        default: "14",
        apply: Apply::Live,
    },
    // **ROADMAP 切片 H3**：右栏 minimap 的开关与宽度。
    //
    // 两项都是 `Live`：绘制与命中都读进程级开关（`minimap::enabled` / `width_setting`），
    // 改完下一个事件就重排 + 重绘；宽度只影响方块的水平比例，**不触发密度层重建**。
    Spec {
        key: "minimap",
        kind: Kind::Bool,
        default: "true",
        apply: Apply::Live,
    },
    Spec {
        key: "minimap.width",
        kind: Kind::Int {
            min: 60,
            max: 160,
        },
        default: "90",
        apply: Apply::Live,
    },
    // **P2 第五轮 / 切片 F2**：正文字体度量为**立即生效**。
    //
    // 字号 / 行高只影响 `view::FontMetrics` 这一份进程级度量（字体每帧按它重建，
    // 命中与排版读的是同一份），所以改完重排一屏就够 —— 由 `apply_font_live` 做。
    // `font.family` 仍是重启项：换字族会牵动列宽缓存与 `GetTextMetricsW` 的测量表，
    // 而 F2 没有要求它。
    Spec {
        key: "font.size",
        kind: Kind::Int { min: 8, max: 32 },
        default: "15",
        apply: Apply::Live,
    },
    Spec {
        key: "font.line_height",
        kind: Kind::Int {
            min: 12,
            max: 48,
        },
        default: "20",
        apply: Apply::Live,
    },
    // **P2 第六轮**：字体族 —— 白名单（等宽字体），重启生效。
    Spec {
        key: "font.family",
        kind: Kind::Enum(crate::view::FONT_FAMILY_KEYS),
        default: "consolas",
        apply: Apply::Restart,
    },
    // **P3**：新缓冲的默认保存格式（`auto` = 保持源格式）。应用时机是「下次打开」：
    // 改动只影响之后打开 / 新建的缓冲，已经在编辑的缓冲保留自己的 `SaveFormat`。
    Spec {
        key: "save_encoding_target",
        kind: Kind::Enum(crate::save_format::ENCODING_TARGETS),
        default: "auto",
        apply: Apply::NextOpen,
    },
    Spec {
        key: "save_eol_target",
        kind: Kind::Enum(crate::save_format::EOL_TARGETS),
        default: "auto",
        apply: Apply::NextOpen,
    },
    // **P3**：备份两项 —— 都是立即生效（下一次退出 / 下一次查备份就用新值）。
    Spec {
        key: "backup_on_exit",
        kind: Kind::Bool,
        default: "true",
        apply: Apply::Live,
    },
    Spec {
        key: "backup_keep_days",
        kind: Kind::Int { min: 1, max: 365 },
        default: "30",
        apply: Apply::Live,
    },
    // **P3**：保存前整理两项 —— 立即生效（下一次 Ctrl+S 就按新开关走）。
    Spec {
        key: "trim_trailing_whitespace_on_save",
        kind: Kind::Bool,
        default: "false",
        apply: Apply::Live,
    },
    Spec {
        key: "ensure_final_newline",
        kind: Kind::Bool,
        default: "false",
        apply: Apply::Live,
    },
    // **P3**：自动保存 —— 立即生效（定时器 / 失焦行为下一次就按新设置走）。
    Spec {
        key: "auto_save",
        kind: Kind::Enum(crate::save_format::AUTOSAVE_MODES),
        default: "off",
        apply: Apply::Live,
    },
    Spec {
        key: "auto_save_ms",
        kind: Kind::Int {
            min: 200,
            max: 60000,
        },
        default: "1000",
        apply: Apply::Live,
    },
    // **P4**：最近文件条数与切回窗口刷新文件树 —— 都是立即生效。
    Spec {
        key: "recent.max",
        kind: Kind::Int { min: 1, max: 50 },
        default: "30",
        apply: Apply::Live,
    },
    Spec {
        key: "tree.refresh_on_activate",
        kind: Kind::Bool,
        default: "true",
        apply: Apply::Live,
    },
    // **P4**：新搜索的三个默认开关 —— 立即生效（下一次 `Ctrl+F` 就用新默认值）。
    Spec {
        key: "search.default_case_sensitive",
        kind: Kind::Bool,
        default: "false",
        apply: Apply::Live,
    },
    Spec {
        key: "search.default_whole_word",
        kind: Kind::Bool,
        default: "false",
        apply: Apply::Live,
    },
    Spec {
        key: "search.default_regex",
        kind: Kind::Bool,
        default: "false",
        apply: Apply::Live,
    },
    // **P4**：标签关闭格的显示时机 —— 立即生效（绘制与命中同源）。
    Spec {
        key: "tabs.close_button",
        kind: Kind::Enum(crate::tabbar::CLOSE_MODES),
        default: "active",
        apply: Apply::Live,
    },
    // **P4**：侧栏宽度 —— 立即生效（绘制与命中都经过 `filetree::panel_width`）。
    Spec {
        key: "sidebar.width",
        kind: Kind::Int {
            min: 120,
            max: 600,
        },
        default: "240",
        apply: Apply::Live,
    },
    // **P4**：预览面板宽度 —— 立即生效（绘制与命中都经过 `preview::panel_width`）。
    // 范围取 240–900：规划里写的 240–1200 超过引擎的 `MAX_PANEL_WIDTH`（900），
    // 写到 1200 也不会真的更宽 —— 页面只提供**真的会生效**的范围。
    Spec {
        key: "preview.width",
        kind: Kind::Int {
            min: 240,
            max: 900,
        },
        default: "560",
        apply: Apply::Live,
    },
    // **P4**：正文滚动是否带动预览（单向同步）—— 立即生效。
    Spec {
        key: "preview.sync_scroll",
        kind: Kind::Bool,
        default: "true",
        apply: Apply::Live,
    },
    // **切片 G**：预览引擎。`auto` = 运行时可用且文档未超阈值时用 WebView2，
    // 否则自绘预览（`native`）。改完立即生效（预览开着就重建一次）。
    Spec {
        key: "preview.engine",
        kind: Kind::Enum(&["auto", "webview", "native"]),
        default: "auto",
        apply: Apply::Live,
    },
    // **切片 G**：WebView 的字节阈值（MiB）。超过它**不读全文、不塞原文**，
    // 回退自绘预览并在状态栏说明（SPEC FR-5.5d）。
    Spec {
        key: "preview.web_max_mb",
        kind: Kind::Int {
            min: 1,
            max: 64,
        },
        default: "8",
        apply: Apply::Live,
    },
    // **切片 G**：WebView 的行数阈值。与字节阈值同时生效（任一超出即回退）。
    Spec {
        key: "preview.web_max_lines",
        kind: Kind::Int {
            min: 10_000,
            max: 2_000_000,
        },
        default: "200000",
        apply: Apply::Live,
    },
    // **P4**：命中保留上限 —— 立即生效（下一次搜索就用新上限）。
    Spec {
        key: "search.max_hits",
        kind: Kind::Int {
            min: 100,
            max: 1_000_000,
        },
        default: "1000000",
        apply: Apply::Live,
    },
    // **P4**：单文档是否也显示标签槽位 —— 立即生效（画帧路径重启算）。
    Spec {
        key: "tabs.show_single",
        kind: Kind::Bool,
        default: "false",
        apply: Apply::Live,
    },
    // **P4**：同时可见的槽位上限（20 = 不额外限制）—— 立即生效。
    Spec {
        key: "tabs.max_visible",
        kind: Kind::Int {
            min: 1,
            max: 20,
        },
        default: "20",
        apply: Apply::Live,
    },
    // **P4**：退出时记住窗口位置 / 尺寸 —— 立即生效（下一次退出 / 启动就用新值）。
    Spec {
        key: "window.remember_geometry",
        kind: Kind::Bool,
        default: "true",
        apply: Apply::Live,
    },
    // **P4**：启动恢复上次的标签（在启动 / 退出路径上读，故标「需重启」）。
    Spec {
        key: "restore_session",
        kind: Kind::Bool,
        default: "false",
        apply: Apply::Restart,
    },
    // **P4**：结果列表每处命中上下各显示几行上下文 —— 立即生效。
    Spec {
        key: "search.context_lines",
        kind: Kind::Int { min: 0, max: 5 },
        default: "0",
        apply: Apply::Live,
    },
    // **P4**：链式查询（`#` / `@`）的预算 —— 立即生效。
    Spec {
        key: "search.project_max_files",
        kind: Kind::Int {
            min: 100,
            max: 50_000,
        },
        default: "2000",
        apply: Apply::Live,
    },
    Spec {
        key: "search.project_max_bytes",
        kind: Kind::Int { min: 1, max: 64 },
        default: "1",
        apply: Apply::Live,
    },
    // **P4**：文件树 / 大纲的两个数据项 —— 立即生效。
    Spec {
        key: "tree.respect_gitignore",
        kind: Kind::Bool,
        default: "true",
        apply: Apply::Live,
    },
    // **F2-3**：已读层的排序方向与「目录优先」—— 立即生效（丢掉已建的树、按新顺序重读）。
    //
    // 只提供**真的会生效**的两种：按名字升 / 降。按 mtime / size 排序要 `mtime` / `len`，
    // 而 `DirReader::read_dir` 的契约里没有它们 —— 摆一个「点了没反应」的选项比不摆更糟。
    Spec {
        key: "tree.sort",
        kind: Kind::Enum(&["name", "name_desc"]),
        default: "name",
        apply: Apply::Live,
    },
    Spec {
        key: "tree.sort_dirs_first",
        kind: Kind::Bool,
        default: "true",
        apply: Apply::Live,
    },
    Spec {
        key: "outline.max_bytes",
        kind: Kind::Int { min: 1, max: 64 },
        default: "1",
        apply: Apply::Live,
    },
    // **P4**：侧栏是否显示隐藏文件 —— 立即生效（下一次读目录时过滤）。
    Spec {
        key: "sidebar.show_hidden",
        kind: Kind::Bool,
        default: "false",
        apply: Apply::Live,
    },
    // **P5**：键位预设（当前只影响标签切换：vscode 组用 Ctrl+PageDown / PageUp）。
    Spec {
        key: "keymap.preset",
        kind: Kind::Enum(crate::keymap::PRESETS),
        default: "default",
        apply: Apply::Restart,
    },
    // **P5**：自定义键位（`组合键=命令;...`；空串 = 什么都没绑）。
    Spec {
        key: "keymap.custom",
        kind: Kind::Text {
            max: 4096,
            allow_empty: true,
        },
        default: "",
        apply: Apply::Restart,
    },
    // **ROADMAP 切片 F4（§4.6）**：打印的六项 —— 全部「立即生效」（下一次
    // `Ctrl+Alt+P` 就按新值分页；打印本身不缓存任何设置）。
    //
    // `print.paper` 是**兜底**：纸张由系统打印对话框里的打印机（DEVMODE）决定，
    // 驱动报告了页面大小时以驱动为准；驱动不报时（少数驱动）才用这里的 A4 / Letter。
    Spec {
        key: "print.paper",
        kind: Kind::Enum(&crate::print::Paper::KEYS),
        default: "a4",
        apply: Apply::Live,
    },
    Spec {
        key: "print.margins",
        kind: Kind::Enum(&crate::print::MarginPreset::KEYS),
        default: "normal",
        apply: Apply::Live,
    },
    Spec {
        key: "print.font_size",
        kind: Kind::Int {
            min: crate::print::MIN_FONT_PT as u32,
            max: crate::print::MAX_FONT_PT as u32,
        },
        default: "10",
        apply: Apply::Live,
    },
    Spec {
        key: "print.header",
        kind: Kind::Bool,
        default: "true",
        apply: Apply::Live,
    },
    Spec {
        key: "print.footer",
        kind: Kind::Bool,
        default: "true",
        apply: Apply::Live,
    },
    Spec {
        key: "print.line_numbers",
        kind: Kind::Bool,
        default: "false",
        apply: Apply::Live,
    },
];

/// 按键名找定义。
pub fn spec(key: &str) -> Option<&'static Spec> {
    SPECS.iter().find(|s| s.key == key)
}

/// 一个合法的设置值。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// 开关。
    Bool(bool),
    /// 整数。
    Int(u32),
    /// 枚举（存 `allowed` 里的那个规范拼写，不是用户输入的原文）。
    Enum(&'static str),
    /// 文本。
    Text(String),
}

impl Value {
    /// 写进设置文件时的那一行（`key=value` 的右边）。
    pub fn render(&self) -> String {
        match self {
            Value::Bool(b) => (if *b { "true" } else { "false" }).to_string(),
            Value::Int(n) => n.to_string(),
            Value::Enum(s) => (*s).to_string(),
            Value::Text(s) => s.clone(),
        }
    }
}

/// 值不合法的原因（每一种都能变成一句给用户看的话）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Invalid {
    /// 开关只认 `true` / `false`（以及 `1` / `0`、`on` / `off`、`yes` / `no`）。
    NotBool,
    /// 不是整数（或带了负号 / 小数）。
    NotInt,
    /// 整数越界。
    IntRange {
        /// 下界。
        min: u32,
        /// 上界。
        max: u32,
    },
    /// 不在枚举的允许值里。
    EnumNotAllowed,
    /// 文本为空（或只有空白）。
    Empty,
    /// 文本超过字节上限。
    TooLong {
        /// 上限。
        max: usize,
    },
}

impl Invalid {
    /// 一句能显示在设置页说明行里的话。
    pub fn message(self, spec: &Spec) -> String {
        match self {
            Invalid::NotBool => format!("{} 只认 true / false", spec.key),
            Invalid::NotInt => format!("{} 必须是整数", spec.key),
            Invalid::IntRange { min, max } => {
                format!("{} 必须是 {min}–{max} 之间的整数", spec.key)
            }
            Invalid::EnumNotAllowed => match spec.kind {
                Kind::Enum(allowed) => format!("{} 只能是 {}", spec.key, allowed.join(" | ")),
                _ => format!("{} 的取值不在允许范围内", spec.key),
            },
            Invalid::Empty => format!("{} 不能为空", spec.key),
            Invalid::TooLong { max } => format!("{} 最多 {max} 字节", spec.key),
        }
    }
}

/// 把设置文件里的一行原文解析成合法值。
///
/// 大小写不敏感（枚举存的是**规范拼写**，所以用户写 `Dark` 也会落成 `dark`）；
/// 整数只认十进制非负整数（`+5` / `0x10` 都拒绝 —— 设置文件是给人读的，
/// 接受太多写法只会让「看起来一样的两行」行为不同）。
pub fn parse(spec: &Spec, raw: &str) -> Result<Value, Invalid> {
    let raw = raw.trim();
    match spec.kind {
        Kind::Bool => parse_bool(raw)
            .map(Value::Bool)
            .ok_or(Invalid::NotBool),
        Kind::Int { min, max } => {
            if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
                return Err(Invalid::NotInt);
            }
            let n: u64 = raw.parse().map_err(|_| Invalid::NotInt)?;
            if n < u64::from(min) || n > u64::from(max) {
                return Err(Invalid::IntRange { min, max });
            }
            Ok(Value::Int(n as u32))
        }
        Kind::Enum(allowed) => allowed
            .iter()
            .find(|a| a.eq_ignore_ascii_case(raw))
            .copied()
            .map(Value::Enum)
            .ok_or(Invalid::EnumNotAllowed),
        Kind::Text { max, allow_empty } => {
            if raw.is_empty() && !allow_empty {
                return Err(Invalid::Empty);
            }
            if raw.len() > max {
                return Err(Invalid::TooLong { max });
            }
            Ok(Value::Text(raw.to_string()))
        }
    }
}

/// 开关的接受写法。**不**接受空串（空值应该当作「没设置」由调用方处理）。
fn parse_bool(raw: &str) -> Option<bool> {
    match raw.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// 读一个键的当前值：缺省 → 默认值；写了但非法 → `Err`（**不悄悄回落**）。
///
/// 「写了但非法」与「没写」是两件事：前者是用户犯了个错，页面要标红；后者只是
/// 用默认值。`settings.rs` 的 `get_u64` 把两者都变成 `None` —— 那对保存路径够用，
/// 对设置页不够（用户会看到一个默认值，却不知道自己那一行被忽略了）。
pub fn read(settings: &Settings, spec: &Spec) -> Result<Value, Invalid> {
    match settings.get(spec.key) {
        Some(raw) => parse(spec, raw),
        None => parse(spec, spec.default),
    }
}

/// 写一个键：**先校验再落内存**；非法值不会进 `Settings`。
pub fn write(settings: &mut Settings, spec: &Spec, value: &Value) -> Result<(), Invalid> {
    let rendered = value.render();
    parse(spec, &rendered)?;
    settings.set(spec.key, rendered);
    Ok(())
}

/// 值的「下一个」（`→` / `Enter`）：开关翻转、整数 +1（夹紧）、枚举循环、文本不变。
///
/// 文本没有「下一个」—— 它需要输入框，而 P2 还没有；返回原值是刻意的，
/// 于是调用方拿到的是「没有变化」，不会制造一个假的编辑。
pub fn next(spec: &Spec, value: &Value) -> Value {
    match (spec.kind, value) {
        (Kind::Bool, Value::Bool(b)) => Value::Bool(!*b),
        (Kind::Int { min, max }, Value::Int(n)) => {
            Value::Int((*n).saturating_add(1).clamp(min, max))
        }
        (Kind::Enum(allowed), Value::Enum(cur)) => {
            let i = allowed.iter().position(|a| a == cur).unwrap_or(0);
            Value::Enum(allowed[(i + 1) % allowed.len()])
        }
        _ => value.clone(),
    }
}

/// 值的「上一个」（`←`）：与 [`next`] 对称（枚举反向循环、整数 -1 夹紧）。
pub fn prev(spec: &Spec, value: &Value) -> Value {
    match (spec.kind, value) {
        (Kind::Bool, Value::Bool(b)) => Value::Bool(!*b),
        (Kind::Int { min, max }, Value::Int(n)) => {
            Value::Int(n.saturating_sub(1).clamp(min, max))
        }
        (Kind::Enum(allowed), Value::Enum(cur)) => {
            let i = allowed.iter().position(|a| a == cur).unwrap_or(0);
            Value::Enum(allowed[(i + allowed.len() - 1) % allowed.len()])
        }
        _ => value.clone(),
    }
}

/// 这个值是不是默认值（页面的「恢复默认」只在它上面才有意义）。
pub fn is_default(spec: &Spec, value: &Value) -> bool {
    parse(spec, spec.default).map(|d| d == *value).unwrap_or(false)
}

/// 读一个整数设置；缺失或非法 → `fallback`。
///
/// 启动路径用它（`startup_prefs`）：那里没有地方显示错误，也不该因为一行手改坏
/// 的设置就拒绝启动 —— 与 [`read`] 的「写了但非法 = 错误」不同，这一条是
/// 「**读不到就用默认值**」的显式版本。
pub fn int_or(settings: &Settings, key: &str, fallback: i32) -> i32 {
    let Some(spec) = spec(key) else {
        return fallback;
    };
    match read(settings, spec) {
        Ok(Value::Int(n)) => n as i32,
        _ => fallback,
    }
}

/// 读一个布尔设置；缺失或非法 → `fallback`（与 [`int_or`] 同一条纪律）。
pub fn bool_or(settings: &Settings, key: &str, fallback: bool) -> bool {
    let Some(spec) = spec(key) else {
        return fallback;
    };
    match read(settings, spec) {
        Ok(Value::Bool(on)) => on,
        _ => fallback,
    }
}

/// 读一个枚举设置；缺失或非法 → `fallback`。
pub fn enum_or(settings: &Settings, key: &str, fallback: &'static str) -> &'static str {
    let Some(spec) = spec(key) else {
        return fallback;
    };
    match read(settings, spec) {
        Ok(Value::Enum(name)) => name,
        _ => fallback,
    }
}

#[cfg(test)]
mod tests;
