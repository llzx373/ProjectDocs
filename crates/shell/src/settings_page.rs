//! **设置页面 P1（只读）**：设置快照 + 分类 / 搜索 / 滚动 / 布局 —— 纯逻辑，零 Win32 类型。
//!
//! # P1 做什么、不做什么
//!
//! [RESEARCH/SETTINGS-PLAN.MD] 把设置页拆成六个阶段；P1 是**只读页**：
//! 打开时把「当前真正生效的值」连同**来源**收集成一份快照，按分类列出、可搜索、
//! 可滚动，**一个字节都不写盘**。写入（`settings.txt` 回写 / 即时生效 / 原子替换）
//! 从 P2 才开始。
//!
//! 这一层刻意不知道窗口、GDI、DPI 之外的任何东西：
//!
//! | 职责 | 入口 |
//! |---|---|
//! | 收集「值 + 来源」 | [`collect`]（输入 [`Env`] / 设置文件文本 / [`Live`]） |
//! | 查询过滤 / 分类 / 选中 / 滚动 | [`Page`] |
//! | 虚拟键 → 动作 | [`key_action`] |
//! | 页面几何与命中 | [`layout_in`] / [`Layout::row_at`] / [`layout::Layout::category_at`] |
//!
//! # 为什么「来源」是类型而不是字符串
//!
//! 设置页的价值有一半在「这一项现在到底谁说了算」：`convert_limit_mb` 可能是
//! 环境变量、可能是设置文件、也可能只是默认值；用户改了设置文件却没生效时，
//! 他要看见的第一个东西就是这行字。来源用 [`Source`] 枚举表示，于是
//! 「环境变量压过设置文件」这条优先级可以被单测**比较**，而不是被肉眼比对。
//!
//! # 为什么快照在**打开时**拍
//!
//! 因为 P1 只读：打开页面之后的改动都不该被它看见（那会让「我明明没改」变成
//! 一次假象）。同时这也避开了启动预算：设置文件在**用户按 `Ctrl+,` 之后**才读，
//! 首帧与 T3 打点之前一次 IO 都没有（[SETTINGS-PLAN §1] 的「不破坏启动预算」）。
//!
//! # 如实标注「未接线」
//!
//! 计划里列了七十多项设置，代码里真正可调的只有一小撮。本模块把**没有接线的
//! 项**也列出来，但来源标成 [`Source::NotImplemented`]：一个只显示已实现项的
//! 设置页会让用户以为「没这一项」，而一个把默认值说成「可改」的页面更糟。
//! 这一条由 `every_planned_item_is_honestly_marked` 钉住。
//!
//! [RESEARCH/SETTINGS-PLAN.MD]: ../../research/SETTINGS-PLAN.md
//! [SETTINGS-PLAN §1]: ../../research/SETTINGS-PLAN.md

use crate::settings::Origin;

/// 页面内边距（96 DPI 下的逻辑像素，绘制/布局都过 [`crate::view::scale_px`]）。
pub const PAD: i32 = 8;

/// 左侧分类列的宽度（96 DPI）。
///
/// 与设置计划的「左侧 220 px」一致；窄窗口下由 [`layout_in`] 压到面板宽度的一半，
/// 否则分类列会把右侧表单挤成一条缝。
pub const CATEGORY_WIDTH: i32 = 220;

/// 页面分类（顺序即左侧列表的顺序，也是 [`Category::ALL`] 的下标）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    /// 外观：主题 / 字体 / 行号 / 状态栏。
    Appearance,
    /// 编辑器：缩进 / 换行 / 滚轮 / 多光标。
    Editor,
    /// 文件与编码：默认编码 / EOL / 转码上限 / 大文件档位。
    Files,
    /// 保存与备份：自动保存 / 备份保留 / 原子替换。
    Saving,
    /// 搜索：默认选项 / 命中与扫描上限。
    Search,
    /// 标签与工作区：最近文件 / 窗口几何 / 会话恢复。
    Tabs,
    /// 文件树 / 大纲 / 预览：侧栏宽度 / 解析上限 / 同步滚动。
    Panels,
    /// 键位：预设（P1 只读）。
    Keys,
    /// 高级 / 性能：索引线程 / 启动诊断 / 预留项。
    Advanced,
}

impl Category {
    /// 全部分类（下标 = [`Category::index`]）。
    pub const ALL: [Category; 9] = [
        Category::Appearance,
        Category::Editor,
        Category::Files,
        Category::Saving,
        Category::Search,
        Category::Tabs,
        Category::Panels,
        Category::Keys,
        Category::Advanced,
    ];

    /// 分类个数。
    pub const COUNT: usize = Self::ALL.len();

    /// 左侧列表里的名字（也是搜索时匹配的关键字之一）。
    pub fn name(self) -> &'static str {
        match self {
            Category::Appearance => "外观",
            Category::Editor => "编辑器",
            Category::Files => "文件与编码",
            Category::Saving => "保存与备份",
            Category::Search => "搜索",
            Category::Tabs => "标签与工作区",
            Category::Panels => "文件树 / 大纲 / 预览",
            Category::Keys => "键位",
            Category::Advanced => "高级 / 性能",
        }
    }

    /// 在 [`Category::ALL`] 里的下标（0 基）。
    pub fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|c| *c == self)
            .expect("Category::ALL 必须列出全部分类")
    }
}

/// 一个设置值的来源。
///
/// `Env` / `File` / `Default` 与 [`Origin`] 一一对应（前三个就是文件模型的三种
/// 来源）；后三个是**设置页自己的**分类：运行期状态、代码常量、以及「计划里有、
/// 代码里没有」的未接线项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// 环境变量（`PDC_*`）。
    Env,
    /// `%LOCALAPPDATA%\ProjectDocs\settings.txt`。
    File,
    /// 代码里的默认值。
    Default,
    /// 当前会话的运行期状态（例如 `Alt+Z` 改过的软换行），**不持久化**。
    Runtime,
    /// 代码里写死的常量 —— 有真实值、但用户改不了。
    Builtin,
    /// 计划里有这一项，代码里没有接线（显示默认值并如实标注）。
    ///
    /// 现在没有项落到这一档（`auto_indent` 接线之后）；留着它是「如实标注」的载体，
    /// 见 [`Builder::planned`] 的说明。
    #[allow(dead_code)] // 目前没有未接线的项
    NotImplemented,
    /// **切片 H3**：设置文件里写了这一项，但值越界 / 不是数字 —— 运行期按默认值，
    /// 页面把来源标成这一档，用户能看到「我写的那行被忽略了」。
    Invalid,
}

impl Source {
    /// 设置页上显示的短标签。
    pub fn label(self) -> &'static str {
        match self {
            Source::Env => "环境变量",
            Source::File => "设置文件",
            Source::Default => "默认值",
            Source::Runtime => "当前会话",
            Source::Builtin => "内置常量",
            Source::NotImplemented => "未接线",
            Source::Invalid => "非法值（按默认）",
        }
    }

    /// 文件模型的来源 → 页面来源。
    pub fn from_origin(origin: Origin) -> Self {
        match origin {
            Origin::Env => Source::Env,
            Origin::File => Source::File,
            Origin::Default => Source::Default,
        }
    }
}

/// 一条设置项（**打开页面那一刻的快照**）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// 键名（英文，与设置文件里的键同一套拼写）。
    pub key: &'static str,
    /// 所属分类。
    pub category: Category,
    /// 当前值（已格式化，含单位 —— 给人看的那一列）。
    pub value: String,
    /// 当前值的**文件形态**（`key=value` 的右边；`None` = 这项没有设置键）。
    ///
    /// # 为什么显示值与文件形态分开
    ///
    /// 页面显示 `1024 MB` / `开` / `按语言`，而设置文件里存的是 `1024` / `true` /
    /// `language`。编辑时要拿**文件形态**去喂 schema（`parse`），拿显示值去画 ——
    /// 两者混在一起就会出现「把『1024 MB』当整数解析」这种只在编辑时才暴露的错。
    pub raw: Option<String>,
    /// 这个值由谁提供。
    pub source: Source,
    /// 默认值（设置页的「默认」一列）。
    pub default: &'static str,
    /// 一句话说明它影响什么。
    pub note: &'static str,
    /// 改完要不要重启才生效（**旧的展示字段**；应用时机现在由
    /// `settings_schema::Apply` 给出）。
    pub restart: bool,
}

impl Item {
    /// 这一项现在能被用户改吗。
    ///
    /// 三个条件：① schema 认识这个键（已接线）；② 有文件形态可解析；
    /// ③ 来源不是「压过文件的东西」—— 环境变量优先时改文件不会生效，
    /// 内置常量与未接线的项根本没有设置键。
    pub fn editable(&self) -> bool {
        self.raw.is_some()
            && crate::settings_schema::spec(self.key).is_some()
            && matches!(
                self.source,
                Source::Default | Source::File | Source::Runtime | Source::Invalid
            )
    }

    /// **切片 H3**：设置文件里的值非法时那句可见原因（不影响编辑）。
    pub fn invalid_reason(&self) -> Option<&'static str> {
        (self.source == Source::Invalid).then_some(
            "设置文件里的值越界或不是数字：运行期按默认值处理（←→ 可写回合法值）",
        )
    }

    /// 不可改的原因（可改时 `None`）。页面把这句话放进说明行 —— 一个「看着能点
    /// 但改了没反应」的控件比一个说明了原因的只读值糟得多。
    pub fn blocked_reason(&self) -> Option<&'static str> {
        if self.editable() {
            return None;
        }
        Some(match self.source {
            Source::Env => "环境变量优先，改设置文件不会生效",
            Source::Builtin => "内置常量，当前不可改",
            Source::NotImplemented => "未接线（计划里有，代码里还没有读写路径）",
            Source::Invalid => "设置文件里的值越界或不是数字，运行期按默认值处理（改一下即可写回合法值）",
            _ => "这一项暂时不可改",
        })
    }
}

/// 打开页面时抓的环境变量快照（**只为可测试**：`collect` 不读全局环境）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Env {
    values: std::collections::BTreeMap<String, String>,
}

/// 设置页关心的全部环境变量（其余 `PDC_*` 是诊断开关，不进设置页）。
pub const ENV_KEYS: [&str; 5] = [
    "PDC_CONVERT_LIMIT_MB",
    "PDC_THEME",
    "PDC_CHROME",
    "PDC_USE_SPACES",
    "PDC_TAB_WIDTH",
];

impl Env {
    /// 从当前进程环境读一份快照（打开设置页时调一次）。
    pub fn capture() -> Self {
        let mut values = std::collections::BTreeMap::new();
        for key in ENV_KEYS {
            if let Some(v) = std::env::var(key).ok().filter(|v| !v.is_empty()) {
                values.insert(key.to_string(), v);
            }
        }
        Self { values }
    }

    /// 测试用：从一组键值对造一份快照。
    ///
    /// 生产路径只有 [`Env::capture`] 一个入口（它读进程环境）；这里显式 `cfg(test)`，
    /// 免得「造快照」变成第二个能被生产代码调用的入口。
    #[cfg(test)]
    pub fn from_pairs(pairs: &[(&str, &str)]) -> Self {
        let mut values = std::collections::BTreeMap::new();
        for (k, v) in pairs {
            values.insert((*k).to_string(), (*v).to_string());
        }
        Self { values }
    }

    /// 取一个环境变量。
    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }
}

/// 打开页面那一刻的**运行期**状态（来自 `AppState` / `WindowRun`，不是环境变量）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Live {
    /// 屏幕上的主题（可能已被 `F6` 改过）。
    pub theme: crate::theme::ThemeName,
    /// 当前 chrome 形态。
    pub chrome: crate::chrome_mode::ChromeMode,
    /// 缩进偏好（`PDC_USE_SPACES` / `PDC_TAB_WIDTH` 的解析结果）。
    pub indent: crate::indent::Prefs,
    /// 软换行偏好。
    pub wrap: crate::app::WrapPref,
}

impl Live {
    /// 用当前进程的真实状态造一份（`app::open_settings` 的入口）。
    pub fn capture(theme: crate::theme::ThemeName, chrome: crate::chrome_mode::ChromeMode) -> Self {
        Self {
            theme,
            chrome,
            indent: crate::indent::Prefs::from_env()
                .with_file(&crate::settings::load().unwrap_or_default()),
            wrap: crate::app::wrap_pref(),
        }
    }
}

/// 把「环境变量 + 设置文件 + 运行期状态」收集成一张设置项表（顺序 = 分类顺序）。
///
/// `file` 是设置文件的**模型**（`None` = 读不到 / 不存在）。这里不读盘 ——
/// 读盘只有 [`crate::app::open_settings`] 一处（它同时把同一份 `Settings` 交给
/// 写通道），于是「打开页面之前零 IO」是一条看得见的形状。
pub fn collect(env: &Env, file: Option<&crate::settings::Settings>, live: &Live) -> Vec<Item> {
    let mut b = Builder::default();
    // **P2**：两项运行时偏好的当前值与来源（缺省 = 默认值，文件里有 = 设置文件）。
    let (caret_blink, caret_blink_source) =
        pref_int(file, "caret_blink_ms", crate::app::CARET_BLINK_MS as i32);
    let (wheel_lines, wheel_lines_source) =
        pref_int(file, "mouse_wheel_lines", crate::app::DEFAULT_WHEEL_LINES);
    let (line_numbers, line_numbers_source) = pref_bool(file, "show_line_numbers", true);
    let (status_bar, status_bar_source) = pref_bool(file, "show_status_bar", true);
    let (scrollbar_width, scrollbar_width_source) =
        pref_int(file, "scrollbar.width", crate::scrollbar::WIDTH);
    let (font_size, font_size_source) = pref_int(
        file,
        "font.size",
        crate::view::FontMetrics::DEFAULT.size_px,
    );
    let (font_line_height, font_line_height_source) = pref_int(
        file,
        "font.line_height",
        crate::view::FontMetrics::DEFAULT.line_height_px,
    );
    let (font_family, font_family_source) = pref_enum(file, "font.family", "consolas");
    let (match_brackets, match_brackets_source) = pref_bool(file, "match_brackets", true);
    let (auto_indent, auto_indent_source) = pref_bool(file, "auto_indent", true);
    let (default_read_only, default_read_only_source) =
        pref_bool(file, "reader.default_read_only", true);
    let (save_encoding, save_encoding_source) =
        pref_enum(file, "save_encoding_target", "auto");
    let (save_eol, save_eol_source) = pref_enum(file, "save_eol_target", "auto");
    let (backup_on_exit, backup_on_exit_source) = pref_bool(file, "backup_on_exit", true);
    let (backup_keep_days, backup_keep_days_source) = pref_int(
        file,
        "backup_keep_days",
        crate::recovery::STALE_DAYS as i32,
    );
    let (trim_on_save, trim_on_save_source) =
        pref_bool(file, "trim_trailing_whitespace_on_save", false);
    let (final_newline, final_newline_source) = pref_bool(file, "ensure_final_newline", false);
    let (autosave_mode, autosave_mode_source) = pref_enum(file, "auto_save", "off");
    let (autosave_ms, autosave_ms_source) = pref_int(file, "auto_save_ms", 1000);
    let (recent_max, recent_max_source) =
        pref_int(file, "recent.max", crate::recent::MAX_ENTRIES as i32);
    let (close_mode, close_mode_source) = pref_enum(file, "tabs.close_button", "active");
    let (show_single, show_single_source) = pref_bool(file, "tabs.show_single", false);
    let (max_visible_tabs, max_visible_tabs_source) = pref_int(file, "tabs.max_visible", 20);
    let (remember_geometry, remember_geometry_source) =
        pref_bool(file, "window.remember_geometry", true);
    let (restore_session, restore_session_source) = pref_bool(file, "restore_session", false);
    let (sidebar_width, sidebar_width_source) =
        pref_int(file, "sidebar.width", crate::filetree::PANEL_WIDTH);
    let (preview_width, preview_width_source) = pref_int(file, "preview.width", crate::preview::PANEL_WIDTH);
    let (preview_sync_scroll, preview_sync_scroll_source) =
        pref_bool(file, "preview.sync_scroll", true);
    // **切片 G**：预览引擎与 WebView 阈值（`auto` 缺省：能用 WebView2 就用）。
    let (preview_engine, preview_engine_source) = pref_enum(file, "preview.engine", "auto");
    let (web_max_mb, web_max_mb_source) = pref_int(file, "preview.web_max_mb", 8);
    let (web_max_lines, web_max_lines_source) =
        pref_int(file, "preview.web_max_lines", 200_000);
    // **切片 H3**：minimap 的两项。原来它在「高级」里是 `planned`（未实现）；
    // 接线之后搬到这里（与预览同一条「右栏/阅读面板」分类），页面可改并立即生效。
    let (minimap, minimap_source) = pref_bool(file, "minimap", true);
    let (minimap_width, minimap_width_source) =
        pref_int(file, "minimap.width", crate::minimap::WIDTH);
    let (search_max_hits, search_max_hits_source) = pref_int(file, "search.max_hits", 1_000_000);
    let (context_lines, context_lines_source) = pref_int(file, "search.context_lines", 0);
    let (project_max_files, project_max_files_source) = pref_int(
        file,
        "search.project_max_files",
        crate::chain::MAX_FILES_SCANNED as i32,
    );
    let (project_max_bytes_mb, project_max_bytes_mb_source) =
        pref_int(file, "search.project_max_bytes", 1);
    let (respect_gitignore, respect_gitignore_source) =
        pref_bool(file, "tree.respect_gitignore", true);
    // **F2-3**：树的排序方向与「目录优先」。
    let (tree_sort, tree_sort_source) = pref_enum(file, "tree.sort", "name");
    let (tree_sort_dirs_first, tree_sort_dirs_first_source) =
        pref_bool(file, "tree.sort_dirs_first", true);
    let (outline_max_bytes_mb, outline_max_bytes_mb_source) =
        pref_int(file, "outline.max_bytes", 1);
    let (show_hidden, show_hidden_source) = pref_bool(file, "sidebar.show_hidden", false);
    let (keymap_custom, keymap_custom_source) = match file.and_then(|s| s.get("keymap.custom")) {
        Some(text) => (text.to_string(), Source::File),
        None => (String::new(), Source::Default),
    };
    let (tree_refresh_on_activate, tree_refresh_on_activate_source) =
        pref_bool(file, "tree.refresh_on_activate", true);
    let (search_case, search_case_source) = pref_bool(file, "search.default_case_sensitive", false);
    let (search_whole, search_whole_source) = pref_bool(file, "search.default_whole_word", false);
    let (search_regex, search_regex_source) = pref_bool(file, "search.default_regex", false);
    // **ROADMAP 切片 F4**：打印六项（下一次打印生效）。
    let (print_paper, print_paper_source) = pref_enum(file, "print.paper", "a4");
    let (print_margins, print_margins_source) = pref_enum(file, "print.margins", "normal");
    let (print_font_size, print_font_size_source) = pref_int(file, "print.font_size", 10);
    let (print_header, print_header_source) = pref_bool(file, "print.header", true);
    let (print_footer, print_footer_source) = pref_bool(file, "print.footer", true);
    let (print_line_numbers, print_line_numbers_source) =
        pref_bool(file, "print.line_numbers", false);

    // ── 1. 外观 ──────────────────────────────────────────────────────────
    // 主题：环境变量给的**启动值**与屏幕上的**当前值**可能是两个（`F6` 改过）。
    // 三个来源的判据写在一处：
    //   ① 环境变量认得出、且与屏幕一致 → 环境变量；
    //   ② 屏幕就是内置默认（dark） → 默认值；
    //   ③ 其余（`F6` 改过） → 当前会话（不写盘）。
    let env_theme = env.get("PDC_THEME").and_then(crate::theme::ThemeName::parse);
    let file_theme = file
        .and_then(|settings| settings.get("theme"))
        .and_then(crate::theme::ThemeName::parse);
    let theme_source = if env_theme == Some(live.theme) {
        Source::Env
    } else if file_theme == Some(live.theme) {
        Source::File
    } else if live.theme == crate::theme::ThemeName::DEFAULT {
        Source::Default
    } else {
        Source::Runtime
    };
    b.add_raw(
        "theme",
        Category::Appearance,
        live.theme.ascii(),
        live.theme.ascii(),
        theme_source,
        "dark",
        // **缺陷修复（「改主题要重启」的误导）**：这一项从 P2 起就是 `Apply::Live`
        // （`set_theme_named` 立刻换色），但展示用的 `restart` 标记还留着 `true`，
        // 页面于是显示「dark（重启）」—— 用户会以为必须重启，而实际上不是。
        "启动主题：PDC_THEME > settings.txt；**改这里立即生效**；无侧栏时 F6 循环；导入主题走命令面板 / 查看菜单（临时生效）",
        false,
    );
    b.add_raw(
        "font.family",
        Category::Appearance,
        crate::view::font_face(font_family).unwrap_or(crate::view::BODY_FACE),
        font_family,
        font_family_source,
        "consolas",
        "正文字体族（白名单里的等宽字体）；**重启生效**",
        true,
    );
    b.add_raw(
        "font.size",
        Category::Appearance,
        format!("{font_size} px"),
        font_size.to_string(),
        font_size_source,
        "15",
        "正文字号（像素高度；随 DPI 缩放）；**重启生效**",
        true,
    );
    b.add_raw(
        "font.line_height",
        Category::Appearance,
        format!("{font_line_height} px"),
        font_line_height.to_string(),
        font_line_height_source,
        "20",
        "正文行高（px）；小于字号时按字号算；**重启生效**",
        true,
    );
    b.builtin(
        "ui_scale",
        Category::Appearance,
        "自动（跟随 DPI）",
        "自动",
        "界面缩放；进程是 per-monitor-v2，切换显示器会跟着变",
    );
    b.add_raw(
        "show_status_bar",
        Category::Appearance,
        if status_bar { "开" } else { "关" },
        if status_bar { "true" } else { "false" },
        status_bar_source,
        "true",
        "状态栏显隐；**重启生效**（它参与大量布局缓存，故在首帧前装）",
        true,
    );
    b.add_raw(
        "show_line_numbers",
        Category::Appearance,
        if line_numbers { "开" } else { "关" },
        if line_numbers { "true" } else { "false" },
        line_numbers_source,
        "true",
        "行号槽开关；关掉后正文从左侧内边距起画，列数随之变多",
        false,
    );
    b.add_raw(
        "caret_blink_ms",
        Category::Appearance,
        format!("{caret_blink} ms"),
        caret_blink.to_string(),
        caret_blink_source,
        "530",
        "光标闪烁半周期；改完立即按新间隔重装定时器",
        false,
    );
    b.add_raw(
        "scrollbar.width",
        Category::Appearance,
        format!("{scrollbar_width} px"),
        scrollbar_width.to_string(),
        scrollbar_width_source,
        "14",
        "自绘垂直滚动条宽度；水平条厚度另算",
        false,
    );

    // ── 2. 编辑器 ────────────────────────────────────────────────────────
    let indent_style = match live.indent.use_spaces {
        Some(true) => "空格",
        Some(false) => "Tab",
        None => "按语言",
    };
    let indent_style_source = if env
        .get("PDC_USE_SPACES")
        .and_then(crate::indent::parse_bool)
        .is_some()
    {
        Source::Env
    } else if file.is_some_and(|settings| {
        matches!(settings.get("indent.style"), Some("spaces" | "tabs"))
    }) {
        Source::File
    } else {
        Source::Default
    };
    // 缩进风格的文件形态与显示形态是两套词：`language` / `spaces` / `tabs`
    // 对应用户看到的「按语言 / 空格 / Tab」。
    let indent_raw = match live.indent.use_spaces {
        Some(true) => "spaces",
        Some(false) => "tabs",
        None => "language",
    };
    b.add_raw(
        "indent.style",
        Category::Editor,
        indent_style,
        indent_raw,
        indent_style_source,
        "language",
        "Tab 键插入什么；按语言判定，环境变量可强制",
        false,
    );
    let indent_width = live.indent.width.unwrap_or(crate::indent::DEFAULT_WIDTH);
    let indent_width_source = if env
        .get("PDC_TAB_WIDTH")
        .and_then(|value| value.parse::<u32>().ok())
        .is_some_and(|width| (1..=crate::indent::MAX_WIDTH).contains(&width))
    {
        Source::Env
    } else if file.is_some_and(|settings| {
        settings
            .get("indent.width")
            .and_then(|value| value.parse::<u32>().ok())
            .is_some_and(|width| (1..=crate::indent::MAX_WIDTH).contains(&width))
    }) {
        Source::File
    } else {
        Source::Default
    };
    b.add_raw(
        "indent.width",
        Category::Editor,
        format!("{indent_width} 空格"),
        indent_width.to_string(),
        indent_width_source,
        "4",
        "一级缩进的空格数；**显示**制表位仍按项目常量算（见 tab_width）",
        false,
    );
    b.builtin(
        "tab_width",
        Category::Editor,
        format!("{} 列", projectdocs_text::TAB_WIDTH),
        "4 列",
        "正文里一个制表位显示成几列（显示宽度，不是插入宽度）",
    );
    let wrap_text = match live.wrap {
        crate::app::WrapPref::Off => "关".to_string(),
        crate::app::WrapPref::Auto => "开（跟随窗口）".to_string(),
        crate::app::WrapPref::Fixed(n) => format!("开（固定 {n} 列）"),
    };
    let (wrap_file, wrap_file_source) = pref_bool(file, "wrap", false);
    let wrap_source = if !matches!(live.wrap, crate::app::WrapPref::Fixed(_))
        && wrap_file == !matches!(live.wrap, crate::app::WrapPref::Off)
    {
        wrap_file_source
    } else {
        Source::Runtime
    };
    b.add_raw(
        "wrap",
        Category::Editor,
        wrap_text,
        if matches!(live.wrap, crate::app::WrapPref::Off) {
            "false"
        } else {
            "true"
        },
        wrap_source,
        "false",
        "软换行；启动读 PDC_WRAP / settings.txt，Alt+Z 切换当前文档",
        false,
    );
    b.add_raw(
        "mouse_wheel_lines",
        Category::Editor,
        format!("{wheel_lines} 行/格"),
        wheel_lines.to_string(),
        wheel_lines_source,
        "3",
        "滚轮一格的正文行数（高精度滚轮按分数累积）；改完立即生效",
        false,
    );
    b.builtin(
        "multi_cursor_limit",
        Category::Editor,
        format!("{}", crate::editor::MAX_CURSORS),
        "10000",
        "多光标上限；撞上界时新加的光标被拒绝",
    );
    b.add_raw(
        "auto_indent",
        Category::Editor,
        if auto_indent { "开" } else { "关" },
        if auto_indent { "true" } else { "false" },
        auto_indent_source,
        "true",
        "Enter 自动缩进：复制行首空白、括号后加一级、闭括号落回基缩进；关掉后 Enter 只换行；立即生效",
        false,
    );
    b.add_raw(
        "match_brackets",
        Category::Editor,
        if match_brackets { "开" } else { "关" },
        if match_brackets { "true" } else { "false" },
        match_brackets_source,
        "true",
        "视口内 ()[]{} 词法配对；排除字符串/注释，超长行降级；立即生效",
        false,
    );

    // ── 3. 文件与编码 ────────────────────────────────────────────────────
    b.add_raw(
        "reader.default_read_only",
        Category::Files,
        if default_read_only { "只读" } else { "允许编辑" },
        if default_read_only { "true" } else { "false" },
        default_read_only_source,
        "true",
        "工作区默认只读；--edit 或 文件 > 允许编辑 显式解锁；改动对下次打开生效",
        false,
    );
    b.add_raw(
        "save_encoding_target",
        Category::Files,
        display_value(
            "save_encoding_target",
            &crate::settings_schema::Value::Enum(save_encoding),
        ),
        save_encoding,
        save_encoding_source,
        "auto",
        "新开 / 新建缓冲默认保存为哪种编码；**下次打开**生效（仍受转码上限约束）",
        false,
    );
    b.add_raw(
        "save_eol_target",
        Category::Files,
        display_value(
            "save_eol_target",
            &crate::settings_schema::Value::Enum(save_eol),
        ),
        save_eol,
        save_eol_source,
        "auto",
        "新开 / 新建缓冲默认保存为哪种行尾；**下次打开**生效",
        false,
    );
    b.builtin(
        "default_encoding",
        Category::Files,
        "UTF-8",
        "UTF-8",
        "无 BOM 且识别不出时的编码；打开已有文件按识别结果",
    );
    b.builtin(
        "default_eol",
        Category::Files,
        "LF",
        "LF",
        "没有换行符的新文件用什么行尾",
    );
    let limit = crate::settings::resolve_convert_limit_in(env.get("PDC_CONVERT_LIMIT_MB"), file);
    b.add_raw(
        "convert_limit_mb",
        Category::Files,
        format!("{} MB", limit.value),
        limit.value.to_string(),
        Source::from_origin(limit.origin),
        "1024",
        "保存时转码的大小上限；超过则不转码，只按原格式写",
        false,
    );
    b.builtin(
        "large_file_tier",
        Category::Files,
        "自动判定（--tier 可覆盖）",
        "自动",
        "大文件降级档位；打开时一次决定，永不提升",
    );
    b.builtin(
        "long_line_chars",
        Category::Files,
        format!("{} 字符", projectdocs_text::longline::LONG_LINE_CHARS),
        "20000 字符",
        "单行超过它就按纯文本处理（不着色）",
    );
    // **ROADMAP 切片 F4（§4.6）**：打印六项。它们只影响**下一次**打印的分页 /
    // 页眉页脚 / 行号；打印不缓存设置，改完不用重开文档。
    b.add_raw(
        "print.paper",
        Category::Files,
        display_value("print.paper", &crate::settings_schema::Value::Enum(print_paper)),
        print_paper,
        print_paper_source,
        "a4",
        "打印纸型的兜底值（A4 / Letter）；打印机驱动报告了页面大小时以驱动为准",
        false,
    );
    b.add_raw(
        "print.margins",
        Category::Files,
        display_value("print.margins", &crate::settings_schema::Value::Enum(print_margins)),
        print_margins,
        print_margins_source,
        "normal",
        "打印边距：标准 20 mm / 窄 10 mm / 宽（左右 30 mm、上下 25 mm）",
        false,
    );
    b.add_raw(
        "print.font_size",
        Category::Files,
        display_value(
            "print.font_size",
            &crate::settings_schema::Value::Int(print_font_size as u32),
        ),
        print_font_size.to_string(),
        print_font_size_source,
        "10",
        "打印字号（6–18 pt）；行高按字体的真实度量算，不用屏幕上的像素行高",
        false,
    );
    b.add_raw(
        "print.header",
        Category::Files,
        display_value("print.header", &crate::settings_schema::Value::Bool(print_header)),
        if print_header { "true" } else { "false" },
        print_header_source,
        "true",
        "页眉：`文件名 — 完整路径`（无路径时只有文件名）",
        false,
    );
    b.add_raw(
        "print.footer",
        Category::Files,
        display_value("print.footer", &crate::settings_schema::Value::Bool(print_footer)),
        if print_footer { "true" } else { "false" },
        print_footer_source,
        "true",
        "页脚：`第 N / 共 M 页`（选区打印也从 1 起）",
        false,
    );
    b.add_raw(
        "print.line_numbers",
        Category::Files,
        display_value(
            "print.line_numbers",
            &crate::settings_schema::Value::Bool(print_line_numbers),
        ),
        if print_line_numbers { "true" } else { "false" },
        print_line_numbers_source,
        "false",
        "打印时在正文左侧印行号（按总行数位数留槽）",
        false,
    );

    // ── 4. 保存与备份 ────────────────────────────────────────────────────
    b.add_raw(
        "auto_save",
        Category::Saving,
        display_value(
            "auto_save",
            &crate::settings_schema::Value::Enum(autosave_mode),
        ),
        autosave_mode,
        autosave_mode_source,
        "off",
        "自动保存：关 / 停止输入后 / 失焦时；只对已有路径的文档生效",
        false,
    );
    b.add_raw(
        "auto_save_ms",
        Category::Saving,
        format!("{autosave_ms} ms"),
        autosave_ms.to_string(),
        autosave_ms_source,
        "1000",
        "「停止输入后」的等待时间（200–60000 ms）",
        false,
    );
    b.add_raw(
        "trim_trailing_whitespace_on_save",
        Category::Saving,
        if trim_on_save { "开" } else { "关" },
        if trim_on_save { "true" } else { "false" },
        trim_on_save_source,
        "false",
        "保存前删掉每行末尾的空格 / 制表符（≤ 32 MiB 的文档；一次可撤销编辑）",
        false,
    );
    b.add_raw(
        "ensure_final_newline",
        Category::Saving,
        if final_newline { "开" } else { "关" },
        if final_newline { "true" } else { "false" },
        final_newline_source,
        "false",
        "保存时若文件末尾没有换行就补一个（用文件自己的行尾风格）",
        false,
    );
    b.add_raw(
        "backup_on_exit",
        Category::Saving,
        if backup_on_exit { "开" } else { "关" },
        if backup_on_exit { "true" } else { "false" },
        backup_on_exit_source,
        "true",
        "退出时把未保存内容写进崩溃备份（下次启动提示恢复）；立即生效",
        false,
    );
    b.add_raw(
        "backup_keep_days",
        Category::Saving,
        format!("{backup_keep_days} 天"),
        backup_keep_days.to_string(),
        backup_keep_days_source,
        "30",
        "崩溃备份的保留天数；更老的备份不再提示恢复；立即生效",
        false,
    );
    b.builtin(
        "atomic_replace",
        Category::Saving,
        "开（ReplaceFileW）",
        "true",
        "全量写用临时文件 + 原子替换；等长改动仍是原位写",
    );
    b.builtin(
        "confirm_quit_with_unsaved",
        Category::Saving,
        "开",
        "true",
        "关窗 / 关标签时逐个确认未保存的文档",
    );

    // ── 5. 搜索 ──────────────────────────────────────────────────────────
    b.add_raw(
        "search.default_case_sensitive",
        Category::Search,
        if search_case { "开" } else { "关" },
        if search_case { "true" } else { "false" },
        search_case_source,
        "false",
        "新搜索的大小写敏感默认；搜索条里 Alt+C 仍可逐次覆盖",
        false,
    );
    b.add_raw(
        "search.default_whole_word",
        Category::Search,
        if search_whole { "开" } else { "关" },
        if search_whole { "true" } else { "false" },
        search_whole_source,
        "false",
        "新搜索的全词匹配默认；Alt+W 仍可逐次覆盖",
        false,
    );
    b.add_raw(
        "search.default_regex",
        Category::Search,
        if search_regex { "开" } else { "关" },
        if search_regex { "true" } else { "false" },
        search_regex_source,
        "false",
        "新搜索的正则默认；Alt+E 仍可逐次覆盖",
        false,
    );
    b.add_raw(
        "search.max_hits",
        Category::Search,
        format!("{search_max_hits} 处"),
        search_max_hits.to_string(),
        search_max_hits_source,
        "1000000",
        "单文档搜索保留的命中上限（100–1000000）；计数仍准确，超出时如实标截断",
        false,
    );
    b.add_raw(
        "search.context_lines",
        Category::Search,
        format!("{context_lines} 行"),
        context_lines.to_string(),
        context_lines_source,
        "0",
        "结果列表里每处命中上下各显示几行上下文（0–5）；0 = 只显示命中行；立即生效",
        false,
    );
    b.add_raw(
        "search.project_max_files",
        Category::Search,
        format!("{project_max_files} 个文件"),
        project_max_files.to_string(),
        project_max_files_source,
        "2000",
        "链式查询 `#文本` 最多扫多少候选文件（100–50000）；撞界标截断；立即生效",
        false,
    );
    b.add_raw(
        "search.project_max_bytes",
        Category::Search,
        format!("{project_max_bytes_mb} MiB"),
        project_max_bytes_mb.to_string(),
        project_max_bytes_mb_source,
        "1",
        "链式查询单文件扫描上限（1–64 MiB）；超过的部分不读；立即生效",
        false,
    );

    // ── 6. 标签与工作区 ──────────────────────────────────────────────────
    b.add_raw(
        "tabs.max_visible",
        Category::Tabs,
        format!("{max_visible_tabs} 个"),
        max_visible_tabs.to_string(),
        max_visible_tabs_source,
        "20",
        "同时可见的标签槽位上限（1–20，20 = 不额外限制）；超出时随活动标签滚动；立即生效",
        false,
    );
    b.add_raw(
        "tabs.show_single",
        Category::Tabs,
        if show_single { "开" } else { "关" },
        if show_single { "true" } else { "false" },
        show_single_source,
        "false",
        "单文档时也显示标签槽位（与多文档同一套关闭格 / 悬停语义）；立即生效",
        false,
    );
    b.add_raw(
        "tabs.close_button",
        Category::Tabs,
        display_value(
            "tabs.close_button",
            &crate::settings_schema::Value::Enum(close_mode),
        ),
        close_mode,
        close_mode_source,
        "active",
        "标签上的关闭按钮何时出现；单文档时始终显示；立即生效",
        false,
    );
    b.add_raw(
        "recent.max",
        Category::Tabs,
        format!("{recent_max} 条"),
        recent_max.to_string(),
        recent_max_source,
        "30",
        "最近文件条数（1–50）；按工作区隔离，零配置；立即生效",
        false,
    );
    b.add_raw(
        "window.remember_geometry",
        Category::Tabs,
        if remember_geometry { "开" } else { "关" },
        if remember_geometry { "true" } else { "false" },
        remember_geometry_source,
        "true",
        "退出时记住窗口位置/尺寸，下次启动读回；关掉之后两边都不读写 window.txt；立即生效",
        false,
    );
    b.add_raw(
        "restore_session",
        Category::Tabs,
        if restore_session { "开" } else { "关" },
        if restore_session { "true" } else { "false" },
        restore_session_source,
        "false",
        "启动恢复上次打开的标签（**光标位置暂不恢复**）；需重启",
        true,
    );

    // ── 7. 文件树 / 大纲 / 预览 ──────────────────────────────────────────
    b.add_raw(
        "tree.refresh_on_activate",
        Category::Panels,
        if tree_refresh_on_activate { "开" } else { "关" },
        if tree_refresh_on_activate { "true" } else { "false" },
        tree_refresh_on_activate_source,
        "true",
        "切回窗口时重读一次文件树（外部新建 / 删除可见）；立即生效",
        false,
    );
    b.add_raw(
        "sidebar.width",
        Category::Panels,
        format!("{sidebar_width} px（文件树）"),
        sidebar_width.to_string(),
        sidebar_width_source,
        "240",
        "侧栏宽度（120–600）；窄窗口仍按客户区一半夹住；立即生效",
        false,
    );
    b.add_raw(
        "sidebar.show_hidden",
        Category::Panels,
        if show_hidden { "开" } else { "关" },
        if show_hidden { "true" } else { "false" },
        show_hidden_source,
        "false",
        "文件树显示隐藏文件（点开头的名字）；关掉后它们不出现；立即生效",
        false,
    );
    b.add_raw(
        "tree.sort",
        Category::Panels,
        if tree_sort == "name_desc" {
            "按名称（倒序）"
        } else {
            "按名称"
        },
        tree_sort,
        tree_sort_source,
        "name",
        "已读层的排序方向：按名称 / 按名称（倒序）；立即生效（丢掉已建的树、按新顺序重读）",
        false,
    );
    b.add_raw(
        "tree.sort_dirs_first",
        Category::Panels,
        if tree_sort_dirs_first { "开" } else { "关" },
        if tree_sort_dirs_first { "true" } else { "false" },
        tree_sort_dirs_first_source,
        "true",
        "目录排在文件前面；关掉后按名字混排；立即生效",
        false,
    );
    b.add_raw(
        "tree.respect_gitignore",
        Category::Panels,
        if respect_gitignore { "开" } else { "关" },
        if respect_gitignore { "true" } else { "false" },
        respect_gitignore_source,
        "true",
        "文件树 / 项目搜索遵守 `.gitignore`（逐级合并）；关掉后连被忽略的文件也能看到；立即生效",
        false,
    );
    b.add_raw(
        "outline.max_bytes",
        Category::Panels,
        format!("{outline_max_bytes_mb} MiB"),
        outline_max_bytes_mb.to_string(),
        outline_max_bytes_mb_source,
        "1",
        "大纲解析上限（1–64 MiB）；超过的部分不参与标题抽取；立即生效",
        false,
    );
    b.add_raw(
        "preview.width",
        Category::Panels,
        format!("{preview_width} px"),
        preview_width.to_string(),
        preview_width_source,
        "560",
        "预览面板宽度（240–900）；窗口窄时退化成整窗预览；立即生效",
        false,
    );
    b.add_raw(
        "preview.sync_scroll",
        Category::Panels,
        if preview_sync_scroll { "开" } else { "关" },
        if preview_sync_scroll { "true" } else { "false" },
        preview_sync_scroll_source,
        "true",
        "正文滚动带动预览（单向同步）；关掉之后预览停在你滚到的地方；立即生效",
        false,
    );
    // **切片 G**：预览引擎。缺省 `auto`：WebView2 可用且文档未超阈值时用浏览器排版，
    // 否则回退自绘预览（状态栏给原因）。
    b.add_raw(
        "preview.engine",
        Category::Panels,
        match preview_engine {
            "webview" => "强制 WebView2",
            "native" => "强制自绘",
            _ => "自动（可用就用 WebView2）",
        },
        preview_engine.to_string(),
        preview_engine_source,
        "auto",
        "预览引擎：auto = 运行时可用且文档未超阈值时用 WebView2，否则自绘；\
         webview = 强制 WebView2（运行时缺失仍回退）；native = 总是自绘；立即生效",
        false,
    );
    b.add_raw(
        "preview.web_max_mb",
        Category::Panels,
        format!("{web_max_mb} MiB"),
        web_max_mb.to_string(),
        web_max_mb_source,
        "8",
        "WebView 的字节阈值（1–64 MiB）；超过就回退自绘预览并在状态栏说明；立即生效",
        false,
    );
    b.add_raw(
        "preview.web_max_lines",
        Category::Panels,
        format!("{web_max_lines} 行"),
        web_max_lines.to_string(),
        web_max_lines_source,
        "200000",
        "WebView 的行数阈值（10000–2000000）；与字节阈值任一超出即回退；立即生效",
        false,
    );
    // **ROADMAP 切片 H3**：编辑器右栏的 minimap（原来在「高级」里标「未实现」）。
    b.add_raw(
        "minimap",
        Category::Panels,
        if minimap { "开" } else { "关" },
        if minimap { "true" } else { "false" },
        minimap_source,
        "true",
        "编辑器右栏的缩略图（滚动条左侧）；关掉后右栏宽度为 0、正文列数恢复；立即生效",
        false,
    );
    b.add_raw(
        "minimap.width",
        Category::Panels,
        format!("{minimap_width} px"),
        minimap_width.to_string(),
        minimap_width_source,
        "90",
        "minimap 宽度（60–160）；正文区窄于它的 3 倍时不画并在状态栏说明；立即生效",
        false,
    );

    // ── 8. 键位 ──────────────────────────────────────────────────────────
    let (keymap_preset, keymap_preset_source) =
        pref_enum(file, "keymap.preset", "default");
    let custom_report = crate::keymap::Report::from_text(&keymap_custom);
    b.add_raw(
        "keymap.custom",
        Category::Keys,
        custom_report.summary(),
        keymap_custom.clone(),
        keymap_custom_source,
        "（空）",
        "自定义键位：在设置文件里写 `keymap.custom=ctrl+shift+p=quick_open;alt+s=save`；页面只读显示条数 / 写错行 / 冲突；需重启",
        true,
    );
    b.add_raw(
        "keymap.preset",
        Category::Keys,
        keymap_preset,
        keymap_preset,
        keymap_preset_source,
        "default",
        "键位预设：default（Ctrl+Tab 切标签）/ vscode（Ctrl+PageDown / PageUp 切标签）；其余键位与自定义见 `keymap.custom`；需重启",
        true,
    );

    // ── 9. 高级 / 性能 ───────────────────────────────────────────────────
    b.builtin(
        "perf.index_threads",
        Category::Advanced,
        "每文档 1 线程",
        "1",
        "后台建索引的线程数；多个文档各自一条",
    );
    b.builtin(
        "perf.index_sidecar",
        Category::Advanced,
        "开",
        "true",
        "行索引侧车缓存（`.pdindex`）；命中时跳过重新扫描",
    );
    b.builtin(
        "debug.startup_trace",
        Category::Advanced,
        "关（--startuptime）",
        "false",
        "启动各阶段耗时；命令行开关打开，不进常驻设置",
    );

    b.items
}

/// 收集表的小工具：把「来源」的三种常见形状收成三个方法，让上面那张表读起来像表。
#[derive(Default)]
struct Builder {
    items: Vec<Item>,
}

impl Builder {
    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        key: &'static str,
        category: Category,
        value: impl Into<String>,
        source: Source,
        default: &'static str,
        note: &'static str,
        restart: bool,
    ) {
        self.items.push(Item {
            key,
            category,
            value: value.into(),
            // 没有 schema 的项（内置常量 / 未接线）没有文件形态。
            raw: None,
            source,
            default,
            note,
            restart,
        });
    }

    /// 有设置键的项：显示值 + **文件形态** + 来源。
    #[allow(clippy::too_many_arguments)]
    fn add_raw(
        &mut self,
        key: &'static str,
        category: Category,
        value: impl Into<String>,
        raw: impl Into<String>,
        source: Source,
        default: &'static str,
        note: &'static str,
        restart: bool,
    ) {
        self.items.push(Item {
            key,
            category,
            value: value.into(),
            raw: Some(raw.into()),
            source,
            default,
            note,
            restart,
        });
    }

    /// 代码常量：值 == 默认值（用户改不了，但值得让他看见）。
    fn builtin(
        &mut self,
        key: &'static str,
        category: Category,
        value: impl Into<String>,
        default: &'static str,
        note: &'static str,
    ) {
        self.add(key, category, value, Source::Builtin, default, note, false);
    }

    /// 计划里有、代码里没有：如实说「未接线」。
    ///
    /// # 现在没有调用者（`auto_indent` 接线之后）
    ///
    /// 它上一用户是 `auto_indent`：那个开关一直标着「未接线」，直到 2026-12-08 真正
    /// 接上启动读设置、设置页改值、`editor::newline` 三条路径。**保留这个方法与
    /// [`Source::NotImplemented`]**：它们是「如实标注」这条纪律的载体 —— 以后再有
    /// 计划项没接线时，应当继续用它标出来，而不是让页面假装那里有东西。
    #[allow(dead_code)] // 目前没有未接线的项（见上面的说明）
    fn planned(
        &mut self,
        key: &'static str,
        category: Category,
        value: impl Into<String>,
        default: &'static str,
        note: &'static str,
    ) {
        self.add(key, category, value, Source::NotImplemented, default, note, false);
    }
}

/// 键盘焦点落在哪个控件（`Tab` 循环）。
///
/// 三个控件对应页面上的三块：搜索框、左侧分类列、右侧设置项列表。`Tab` 按
/// [`Focus::ORDER`] 循环 —— 与 SETTINGS-PLAN §6「`Tab` 在控件间移动」同一条。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    /// 搜索框：字符进查询。
    Search,
    /// 左侧分类列：`↑↓` / `←→` 选分类。
    Categories,
    /// 右侧设置项列表：`↑↓` 选行、`←→` 改值、`Backspace` 恢复默认。
    List,
}

impl Focus {
    /// 循环顺序（`Tab` 正向、`Shift+Tab` 反向）。
    pub const ORDER: [Focus; 3] = [Focus::Search, Focus::Categories, Focus::List];

    /// 下一个焦点（`dir > 0` 正向、`dir < 0` 反向）。
    pub fn cycle(self, dir: i32) -> Focus {
        let i = Self::ORDER
            .iter()
            .position(|f| *f == self)
            .unwrap_or(0) as i32;
        let n = Self::ORDER.len() as i32;
        Self::ORDER[(i + dir).rem_euclid(n) as usize]
    }
}

/// 一次**待落盘**的设置修改（`app` 负责校验 → 写盘 → 再更新页面）。
///
/// # 为什么 `Page::apply` 只算出它、不直接改值
///
/// 写盘可能失败。若先改显示再写盘、失败再改回来，用户会看到值跳了两下；而
/// 「先算出新值 → 写盘成功 → 才更新页面」只有一种状态变化，且失败时屏幕上是
/// 原来那个值（与磁盘一致）。这条纪律由 `Store` 的回滚与页面这两半共同保证。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    /// 键名。
    pub key: &'static str,
    /// 新值（已按 schema 规范化）。
    pub value: crate::settings_schema::Value,
    /// 应用时机（`app` 据此决定要不要立即重排）。
    pub apply: crate::settings_schema::Apply,
    /// 这是不是「恢复默认」。
    ///
    /// `true` 时 `app` 要把键**从文件里删掉**，而不是写一个与默认值相同的值 ——
    /// 否则文件里会长期留着一行用户从没选过的设置，以后默认值改了它就把旧默认
    /// 钉死（见 [`crate::settings::Settings::remove`] 的文档）。
    pub reset: bool,
}

/// 一个动作落实之后发生了什么。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// 什么都没变（不用重绘）。
    None,
    /// 页面状态变了（焦点 / 选中 / 分类 / 查询）—— 重画镜像即可。
    Changed,
    /// 用户要改一个设置：`app` 先写盘，成功后才调 [`Page::commit_edit`]。
    Edit(Edit),
}

/// 设置页的一项动作（由 [`key_action`] 产出，`app::run_op` 消费）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// 关闭页面（`Esc` / 再按一次 `Ctrl+,`）。
    Escape,
    /// `Tab` / `Shift+Tab`：焦点循环（`+1` / `-1`）。
    Focus(i32),
    /// `Backspace`：搜索框删查询字符 / 列表恢复默认 / 分类列无操作。
    Backspace,
    /// `↑` / `↓`：移动选中项。
    Move(i32),
    /// `PgUp` / `PgDn`：按一屏移动。
    Page(i32),
    /// `Home`：第一项。
    Home,
    /// `End`：最后一项。
    End,
    /// `←` / `→`（分类列有焦点时）：切换分类。
    Category(i32),
    /// `←` / `→`（列表有焦点时）：改值（`-1` 上一个 / `+1` 下一个）。
    Adjust(i32),
    /// `Enter`：列表 = 下一个值；其他焦点 = 把焦点交给列表。
    Activate,
    /// `Ctrl+Backspace`：全部恢复默认（删掉设置文件里的全部已知键）。
    ResetAll,
    /// 这个键属于页面，但什么都不做。
    Swallow,
}

/// **设置页收键**：虚拟键 → [`Action`]。
///
/// 与 `search_panel::key_action` 同一个形状与同一条纪律：页面开着时**其余键一律
/// 吞掉**（返回 [`Action::Swallow`] 而不是 `None`），否则用户在页面上按 `a`
/// 会把字符送进正文。
///
/// # 左右键的含义随焦点走
///
/// `←/→` 在分类列里切分类、在列表里改值。这不是含糊，而是**控件的语义**：
/// 左右键在「一行分类」上就是左右移动，在「一个值」上就是减小 / 增大。
/// 搜索框里没有光标（P2 还没有文本输入），所以左右键在那里被吞掉。
///
/// | 键 | 动作 |
/// |---|---|
/// | `Esc` / `Ctrl+,` | 关闭（`Ctrl+,` 是再次切换） |
/// | `Ctrl+Backspace` | 全部恢复默认（删掉设置文件里的已知键；状态栏确认） |
/// | `Tab` / `Shift+Tab` | 焦点循环（搜索 → 分类 → 列表） |
/// | `↑` / `↓` | 移动选中项 |
/// | `PgUp` / `PgDn` | 按一屏移动 |
/// | `Home` / `End` | 第一项 / 最后一项 |
/// | `←` / `→` | 分类列：切分类；列表：上一个 / 下一个值；搜索框：吞掉 |
/// | `Enter` | 列表：下一个值；其他：焦点交给列表 |
/// | `Backspace` | 搜索框：删一个字符；列表：恢复默认；分类：吞掉 |
/// | 其余 | 吞掉 |
pub fn key_action(vk: u16, ctrl: bool, shift: bool, alt: bool, focus: Focus) -> Action {
    use windows::Win32::UI::Input::KeyboardAndMouse as K;
    // `Ctrl+,`（`VK_OEM_COMMA`）：**不带** `Ctrl` 时它是普通字符 `,`，会走
    // `WM_CHAR` 的字符通道进搜索词；这里只认带 `Ctrl` 的那一个。
    if ctrl && !alt && vk == K::VK_OEM_COMMA.0 {
        return Action::Escape;
    }
    let _ = alt;
    if vk == K::VK_ESCAPE.0 {
        return Action::Escape;
    }
    if ctrl && !alt && vk == K::VK_BACK.0 {
        return Action::ResetAll;
    }
    if vk == K::VK_TAB.0 {
        return Action::Focus(if shift { -1 } else { 1 });
    }
    match vk {
        v if v == K::VK_UP.0 => Action::Move(-1),
        v if v == K::VK_DOWN.0 => Action::Move(1),
        v if v == K::VK_PRIOR.0 => Action::Page(-1),
        v if v == K::VK_NEXT.0 => Action::Page(1),
        v if v == K::VK_HOME.0 => Action::Home,
        v if v == K::VK_END.0 => Action::End,
        v if v == K::VK_RETURN.0 => Action::Activate,
        v if v == K::VK_BACK.0 => Action::Backspace,
        v if v == K::VK_LEFT.0 || v == K::VK_RIGHT.0 => {
            let dir = if v == K::VK_LEFT.0 { -1 } else { 1 };
            match focus {
                Focus::Categories => Action::Category(dir),
                Focus::List => Action::Adjust(dir),
                Focus::Search => Action::Swallow,
            }
        }
        _ => Action::Swallow,
    }
}

/// 设置页的**可交互状态**：查询、焦点、分类、选中、滚动。
///
/// 它不含 [`Item`] 之外的任何 IO —— 打开页面时由 `collect` 填一次，之后只在
/// 本结构里过滤与移动。`app::refresh_settings` 把它翻译成「这一帧画什么」，
/// 绘制层不读这个类型（它只读 `view::SettingsPanel`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    items: Vec<Item>,
    query: String,
    focus: Focus,
    /// 0 = 「全部」，1..=9 = `Category::ALL[i-1]`。
    category: usize,
    /// 选中项在 `visible` 里的下标。
    selected: usize,
    /// 第一条可见项在 `visible` 里的下标（滚动偏移）。
    first_row: usize,
    visible: Vec<usize>,
}

impl Page {
    /// 用一份快照建页面：默认「全部」分类、查询为空、选中第一项。
    pub fn new(items: Vec<Item>) -> Self {
        let mut page = Self {
            items,
            query: String::new(),
            focus: Focus::Search,
            category: 0,
            selected: 0,
            first_row: 0,
            visible: Vec::new(),
        };
        page.refilter();
        page
    }

    /// 全部设置项（未过滤）。
    ///
    /// 生产路径不需要它（页面只画过滤后的那一屏），但它是「快照里到底有什么」
    /// 的**唯一**读法 —— 单测用它断言分类覆盖、键唯一性与「未接线」的标注。
    #[cfg(test)]
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// 当前过滤结果（`items` 的下标表）。
    ///
    /// 与 [`Page::items`] 同一条理由：绘制只读 `selected_item`，而单测要能断言
    /// 「这一页到底剩下哪几项」。
    #[cfg(test)]
    pub fn visible(&self) -> &[usize] {
        &self.visible
    }

    /// 过滤后的项数。
    pub fn len(&self) -> usize {
        self.visible.len()
    }

    /// 过滤后没有一项（搜索词没有命中）。
    pub fn is_empty(&self) -> bool {
        self.visible.is_empty()
    }

    /// 查询词。
    pub fn query(&self) -> &str {
        &self.query
    }

    /// 焦点在哪一半。
    pub fn focus(&self) -> Focus {
        self.focus
    }

    /// 当前分类（0 = 全部）。
    pub fn category(&self) -> usize {
        self.category
    }

    /// 选中项在 `visible` 里的下标。
    pub fn selected(&self) -> usize {
        self.selected
    }

    /// 滚动偏移（第一条可见项的 `visible` 下标）。
    pub fn first_row(&self) -> usize {
        self.first_row
    }

    /// 过滤结果里的第 `i` 项。
    pub fn item_at(&self, i: usize) -> Option<&Item> {
        self.visible.get(i).and_then(|raw| self.items.get(*raw))
    }

    /// 选中的那一项（空结果时 `None`）。
    pub fn selected_item(&self) -> Option<&Item> {
        self.item_at(self.selected)
    }

    /// 每个分类当前的匹配数（下标 0 = 全部）。
    ///
    /// 分类列要显示 `名称 (N)`：不显示计数的话，用户输入查询后只能逐个分类点过去
    /// 才知道哪一栏有命中 —— 那正是「可发现」想避免的动作。
    pub fn counts(&self) -> Vec<usize> {
        let needle = self.query.to_lowercase();
        let mut out = vec![0usize; Category::COUNT + 1];
        for item in &self.items {
            if !needle.is_empty() && !haystack(item).contains(&needle) {
                continue;
            }
            out[0] += 1;
            out[item.category.index() + 1] += 1;
        }
        out
    }

    /// 一个字符进查询（只在焦点搜索框时）。返回「要重画吗」。
    pub fn char(&mut self, c: char) -> bool {
        if self.focus != Focus::Search || c.is_control() {
            return false;
        }
        self.query.push(c);
        self.refilter();
        true
    }

    /// 退格（只在焦点搜索框时）。
    pub fn backspace(&mut self) -> bool {
        if self.focus != Focus::Search || self.query.is_empty() {
            return false;
        }
        self.query.pop();
        self.refilter();
        true
    }

    /// `Tab` / `Shift+Tab`：焦点循环。
    pub fn cycle_focus(&mut self, dir: i32) -> bool {
        let next = self.focus.cycle(dir);
        if next == self.focus {
            return false;
        }
        self.focus = next;
        true
    }

    /// 直接把焦点交给某个控件（点击用）。
    pub fn set_focus(&mut self, focus: Focus) -> bool {
        if self.focus == focus {
            return false;
        }
        self.focus = focus;
        true
    }

    /// 选中的那一项如果**可以改**，返回它的 schema 定义。
    ///
    /// 「可以改」的判据只有 [`Item::editable`] 一处（schema 认不认识 +
    /// 来源是不是环境变量/内置常量/未接线），这里不重复判断。
    pub fn selected_spec(&self) -> Option<&'static crate::settings_schema::Spec> {
        let item = self.selected_item()?;
        if !item.editable() {
            return None;
        }
        crate::settings_schema::spec(item.key)
    }

    /// 算出「上一个 / 下一个值」（**不落盘、不改显示**）。
    ///
    /// 返回 `None` 的三种情形都是「没有变化」：不可改、值本身不是合法 schema 值、
    /// 或者已经到了端点（整数夹紧后与当前相同）。
    pub fn adjust_intent(&self, dir: i32) -> Option<Edit> {
        let spec = self.selected_spec()?;
        let item = self.selected_item()?;
        let current = crate::settings_schema::parse(spec, item.raw.as_deref()?).ok()?;
        let value = if dir >= 0 {
            crate::settings_schema::next(spec, &current)
        } else {
            crate::settings_schema::prev(spec, &current)
        };
        if value == current {
            return None;
        }
        Some(Edit {
            key: spec.key,
            value,
            apply: spec.apply,
            reset: false,
        })
    }

    /// 算出「恢复默认」的意图（`app` 会把它变成「从设置文件里删掉这一行」）。
    pub fn reset_intent(&self) -> Option<Edit> {
        let spec = self.selected_spec()?;
        let item = self.selected_item()?;
        let value = crate::settings_schema::parse(spec, spec.default).ok()?;
        let current = item
            .raw
            .as_deref()
            .and_then(|raw| crate::settings_schema::parse(spec, raw).ok());
        if current.as_ref() == Some(&value) {
            return None;
        }
        Some(Edit {
            key: spec.key,
            value,
            apply: spec.apply,
            reset: true,
        })
    }

    /// 写盘成功之后：把这一项的值 / 文件形态 / 来源改掉（并重算可见集）。
    ///
    /// 来源按「是不是默认值」变成 `默认值` 或 `设置文件` —— 用户改完再看这一行，
    /// 能看到自己的改动现在**由文件提供**。
    pub fn commit_edit(&mut self, edit: &Edit) -> bool {
        let Some(spec) = crate::settings_schema::spec(edit.key) else {
            return false;
        };
        let Some(item) = self.items.iter_mut().find(|i| i.key == edit.key) else {
            return false;
        };
        item.value = display_value(edit.key, &edit.value);
        item.raw = Some(edit.value.render());
        item.source = if crate::settings_schema::is_default(spec, &edit.value) {
            Source::Default
        } else {
            Source::File
        };
        self.refilter();
        true
    }

    /// 选中第 `index` 个分类（0 = 全部）。切分类把选中与滚动都归零 ——
    /// 保留旧的行号会让用户落在「新分类的第 37 项」这种莫名其妙的位置。
    pub fn set_category(&mut self, index: usize) -> bool {
        let index = index.min(Category::COUNT);
        if index == self.category {
            return false;
        }
        self.category = index;
        self.selected = 0;
        self.first_row = 0;
        self.refilter();
        true
    }

    /// `←` / `→`：循环切换分类（到两端会绕回去 —— 与命令面板的上下移动一致）。
    pub fn switch_category(&mut self, delta: i32) -> bool {
        let n = (Category::COUNT + 1) as i32;
        let next = (self.category as i32 + delta).rem_euclid(n) as usize;
        self.set_category(next)
    }

    /// 把选中项移到第 `index` 项（点击用）。
    pub fn select(&mut self, index: usize) -> bool {
        if index >= self.len() || index == self.selected {
            return false;
        }
        self.selected = index;
        true
    }

    /// 移动选中项 `delta` 项（不跨出边界）。
    pub fn move_selection(&mut self, delta: i32, capacity: usize) -> bool {
        if self.is_empty() {
            return false;
        }
        let last = self.len() as i64 - 1;
        let next = (self.selected as i64 + i64::from(delta)).clamp(0, last) as usize;
        if next == self.selected {
            return false;
        }
        self.selected = next;
        self.ensure_visible(capacity);
        true
    }

    /// 按一屏移动（`PgUp` / `PgDn`）。
    pub fn page(&mut self, delta: i32, capacity: usize) -> bool {
        let step = capacity.max(1) as i32;
        self.move_selection(delta * step, capacity)
    }

    /// 选中第一项（并把滚动窗口拉回顶部）。
    pub fn home(&mut self, capacity: usize) -> bool {
        let changed = self.select(0);
        self.ensure_visible(capacity);
        changed
    }

    /// 选中最后一项（并把滚动窗口拉到底）。
    pub fn end(&mut self, capacity: usize) -> bool {
        if self.is_empty() {
            return false;
        }
        let changed = self.select(self.len() - 1);
        self.ensure_visible(capacity);
        changed
    }

    /// 把选中项保持在 `capacity` 行的可见窗口里。
    ///
    /// `capacity` 由 `app` 按当前客户区算（与 [`layout_in`] 同一公式——
    /// `app::settings_capacity`），所以「键盘滚到的位置」与「画出来的窗口」同源。
    pub fn ensure_visible(&mut self, capacity: usize) {
        if capacity == 0 || self.is_empty() {
            return;
        }
        if self.selected < self.first_row {
            self.first_row = self.selected;
        } else if self.selected >= self.first_row + capacity {
            self.first_row = self.selected + 1 - capacity;
        }
        let max_first = self.len().saturating_sub(capacity);
        self.first_row = self.first_row.min(max_first);
    }

    /// 落实一个 [`Action`]（`Escape` 由 `app` 处理，这里不动）。
    ///
    /// 返回 [`Outcome::Edit`] 时**页面状态没有变** —— `app` 要先写盘，成功后再调
    /// [`Page::commit_edit`]。见 [`Edit`] 的文档。
    pub fn apply(&mut self, action: Action, capacity: usize) -> Outcome {
        match action {
            Action::Escape => Outcome::None,
            Action::Focus(dir) => changed(self.cycle_focus(dir)),
            Action::Backspace => match self.focus {
                Focus::Search => changed(self.backspace()),
                Focus::List => self
                    .reset_intent()
                    .map(Outcome::Edit)
                    .unwrap_or(Outcome::None),
                // 分类列没有「删除」语义：吞掉。
                Focus::Categories => Outcome::None,
            },
            Action::Move(delta) => changed(self.move_selection(delta, capacity)),
            Action::Page(delta) => changed(self.page(delta, capacity)),
            Action::Home => changed(self.home(capacity)),
            Action::End => changed(self.end(capacity)),
            Action::Category(delta) => changed(self.switch_category(delta)),
            Action::Adjust(dir) => {
                if self.focus != Focus::List {
                    return Outcome::None;
                }
                self.adjust_intent(dir)
                    .map(Outcome::Edit)
                    .unwrap_or(Outcome::None)
            }
            Action::Activate => match self.focus {
                Focus::List => self
                    .adjust_intent(1)
                    .map(Outcome::Edit)
                    .unwrap_or(Outcome::None),
                // 搜索框 / 分类列里按 Enter = 把焦点交给列表（下一步就能改值）。
                _ => changed(self.set_focus(Focus::List)),
            },
            Action::Swallow => Outcome::None,
            // 由 `app::settings_action` 处理（它要碰磁盘）：页面自己不改文件。
            Action::ResetAll => Outcome::None,
        }
    }

    /// 按「查询 + 分类」重算可见集；选中项夹紧到合法范围。
    fn refilter(&mut self) {
        let needle = self.query.to_lowercase();
        let category = self.category;
        self.visible = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                (category == 0 || item.category.index() + 1 == category)
                    && (needle.is_empty() || haystack(item).contains(&needle))
            })
            .map(|(i, _)| i)
            .collect();
        self.selected = self.selected.min(self.len().saturating_sub(1));
        self.first_row = self.first_row.min(self.len().saturating_sub(1));
    }
}

/// 读一项整数设置 → `(值, 来源)`。
///
/// 非法值按默认值算 —— 与启动路径（`settings_schema::int_or`）同一条判据：
/// 页面显示的那个数必须就是**真正生效**的那个数。
fn pref_int(
    file: Option<&crate::settings::Settings>,
    key: &str,
    default: i32,
) -> (i32, Source) {
    let Some(spec) = crate::settings_schema::spec(key) else {
        return (default, Source::Default);
    };
    match file {
        Some(settings) => match crate::settings_schema::read(settings, spec) {
            Ok(crate::settings_schema::Value::Int(n)) => (n as i32, Source::File),
            Err(_) => (default, Source::Invalid),
            _ => (default, Source::Default),
        },
        None => (default, Source::Default),
    }
}

/// 读一项布尔设置 → `(值, 来源)`。非法值按默认值算（与 [`pref_int`] 同一条纪律）。
fn pref_bool(
    file: Option<&crate::settings::Settings>,
    key: &str,
    default: bool,
) -> (bool, Source) {
    let Some(spec) = crate::settings_schema::spec(key) else {
        return (default, Source::Default);
    };
    match file {
        Some(settings) => match crate::settings_schema::read(settings, spec) {
            Ok(crate::settings_schema::Value::Bool(on)) => (on, Source::File),
            Err(_) => (default, Source::Invalid),
            _ => (default, Source::Default),
        },
        None => (default, Source::Default),
    }
}

/// 读一项枚举设置 → `(值名, 来源)`。非法值按默认值算。
fn pref_enum(
    file: Option<&crate::settings::Settings>,
    key: &str,
    default: &'static str,
) -> (&'static str, Source) {
    let Some(spec) = crate::settings_schema::spec(key) else {
        return (default, Source::Default);
    };
    match file {
        Some(settings) => match crate::settings_schema::read(settings, spec) {
            Ok(crate::settings_schema::Value::Enum(name)) => (name, Source::File),
            _ => (default, Source::Default),
        },
        None => (default, Source::Default),
    }
}

/// 布尔结果 → [`Outcome`]。
fn changed(changed: bool) -> Outcome {
    if changed {
        Outcome::Changed
    } else {
        Outcome::None
    }
}

/// 一个合法值在页面上的**显示形态**（与 `Item::value` 同一条格式）。
///
/// 读它的地方只有两处：`collect`（首次快照）与 [`Page::commit_edit`]（改完之后
/// 重写这一行）—— 两处若各写一套格式，改一次值就会看到同一项换了种写法。
pub fn display_value(key: &str, value: &crate::settings_schema::Value) -> String {
    use crate::settings_schema::Value;
    match (key, value) {
        ("wrap", Value::Bool(true)) => "开".to_string(),
        ("wrap", Value::Bool(false)) => "关".to_string(),
        ("show_line_numbers", Value::Bool(true)) => "开".to_string(),
        ("show_line_numbers", Value::Bool(false)) => "关".to_string(),
        // **P1**：`auto_indent` 接线之后，提交时状态栏与页面上的值都用这两个显示名。
    ("auto_indent", Value::Bool(true)) => "开".to_string(),
    ("auto_indent", Value::Bool(false)) => "关".to_string(),
    ("show_status_bar", Value::Bool(true)) => "开".to_string(),
        ("show_status_bar", Value::Bool(false)) => "关".to_string(),
        ("indent.style", Value::Enum("language")) => "按语言".to_string(),
        ("indent.style", Value::Enum("spaces")) => "空格".to_string(),
        ("indent.style", Value::Enum("tabs")) => "Tab".to_string(),
        ("indent.width", Value::Int(n)) => format!("{n} 空格"),
        ("convert_limit_mb", Value::Int(n)) => format!("{n} MB"),
        ("mouse_wheel_lines", Value::Int(n)) => format!("{n} 行/格"),
        ("caret_blink_ms", Value::Int(n)) => format!("{n} ms"),
        ("scrollbar.width", Value::Int(n)) => format!("{n} px"),
        ("font.size", Value::Int(n)) => format!("{n} px"),
        ("font.line_height", Value::Int(n)) => format!("{n} px"),
        ("font.family", Value::Enum(name)) => crate::view::font_face(name)
            .unwrap_or(crate::view::BODY_FACE)
            .to_string(),
        ("save_encoding_target", Value::Enum("auto")) => "自动（保持源编码）".to_string(),
        ("save_encoding_target", Value::Enum("utf8")) => "UTF-8".to_string(),
        ("save_encoding_target", Value::Enum("utf8-bom")) => "UTF-8 BOM".to_string(),
        ("save_encoding_target", Value::Enum("utf16le")) => "UTF-16 LE".to_string(),
        ("save_encoding_target", Value::Enum("utf16be")) => "UTF-16 BE".to_string(),
        ("save_eol_target", Value::Enum("auto")) => "自动（保持源行尾）".to_string(),
        ("save_eol_target", Value::Enum("lf")) => "LF".to_string(),
        ("save_eol_target", Value::Enum("crlf")) => "CRLF".to_string(),
        ("save_eol_target", Value::Enum("cr")) => "CR".to_string(),
        ("backup_on_exit", Value::Bool(true)) => "开".to_string(),
        ("backup_on_exit", Value::Bool(false)) => "关".to_string(),
        ("backup_keep_days", Value::Int(n)) => format!("{n} 天"),
        ("trim_trailing_whitespace_on_save", Value::Bool(true)) => "开".to_string(),
        ("trim_trailing_whitespace_on_save", Value::Bool(false)) => "关".to_string(),
        ("ensure_final_newline", Value::Bool(true)) => "开".to_string(),
        ("ensure_final_newline", Value::Bool(false)) => "关".to_string(),
        ("auto_save", Value::Enum("off")) => "关".to_string(),
        ("auto_save", Value::Enum("after_delay")) => "停止输入后".to_string(),
        ("auto_save", Value::Enum("on_focus_lost")) => "失焦时".to_string(),
        ("auto_save_ms", Value::Int(n)) => format!("{n} ms"),
        ("recent.max", Value::Int(n)) => format!("{n} 条"),
        ("tabs.close_button", Value::Enum("always")) => "始终".to_string(),
        ("tabs.close_button", Value::Enum("active")) => "活动 + 悬停".to_string(),
        ("tabs.close_button", Value::Enum("hover")) => "仅悬停".to_string(),
        ("tabs.show_single", Value::Bool(true)) => "开".to_string(),
        ("tabs.show_single", Value::Bool(false)) => "关".to_string(),
        ("tabs.max_visible", Value::Int(n)) => format!("{n} 个"),
        ("window.remember_geometry", Value::Bool(true)) => "开".to_string(),
        ("window.remember_geometry", Value::Bool(false)) => "关".to_string(),
        ("restore_session", Value::Bool(true)) => "开".to_string(),
        ("restore_session", Value::Bool(false)) => "关".to_string(),
        ("sidebar.width", Value::Int(n)) => format!("{n} px（文件树）"),
        ("preview.width", Value::Int(n)) => format!("{n} px"),
        // **切片 G**：预览引擎与 WebView 阈值。
        ("preview.engine", Value::Enum("webview")) => "强制 WebView2".to_string(),
        ("preview.engine", Value::Enum("native")) => "强制自绘".to_string(),
        ("preview.engine", Value::Enum(_)) => "自动（可用就用 WebView2）".to_string(),
        ("preview.web_max_mb", Value::Int(n)) => format!("{n} MiB"),
        ("preview.web_max_lines", Value::Int(n)) => format!("{n} 行"),
        ("preview.sync_scroll", Value::Bool(true)) => "开".to_string(),
        ("preview.sync_scroll", Value::Bool(false)) => "关".to_string(),
        ("search.max_hits", Value::Int(n)) => format!("{n} 处"),
        ("search.context_lines", Value::Int(n)) => format!("{n} 行"),
        ("search.project_max_files", Value::Int(n)) => format!("{n} 个文件"),
        ("search.project_max_bytes", Value::Int(n)) => format!("{n} MiB"),
        ("tree.respect_gitignore", Value::Bool(true)) => "开".to_string(),
        ("tree.respect_gitignore", Value::Bool(false)) => "关".to_string(),
        ("outline.max_bytes", Value::Int(n)) => format!("{n} MiB"),
        ("sidebar.show_hidden", Value::Bool(true)) => "开".to_string(),
        ("sidebar.show_hidden", Value::Bool(false)) => "关".to_string(),
        // **F2-3**：树排序的两项。
        ("tree.sort", Value::Enum("name")) => "按名称".to_string(),
        ("tree.sort", Value::Enum("name_desc")) => "按名称（倒序）".to_string(),
        ("tree.sort_dirs_first", Value::Bool(true)) => "开".to_string(),
        ("tree.sort_dirs_first", Value::Bool(false)) => "关".to_string(),
        ("keymap.preset", Value::Enum(name)) => name.to_string(),
        ("keymap.custom", Value::Text(text)) => crate::keymap::Report::from_text(text).summary(),
        ("tree.refresh_on_activate", Value::Bool(true)) => "开".to_string(),
        ("tree.refresh_on_activate", Value::Bool(false)) => "关".to_string(),
        ("search.default_case_sensitive", Value::Bool(true)) => "开".to_string(),
        ("search.default_case_sensitive", Value::Bool(false)) => "关".to_string(),
        ("search.default_whole_word", Value::Bool(true)) => "开".to_string(),
        ("search.default_whole_word", Value::Bool(false)) => "关".to_string(),
        ("search.default_regex", Value::Bool(true)) => "开".to_string(),
        ("search.default_regex", Value::Bool(false)) => "关".to_string(),
        // **ROADMAP 切片 F4**：打印六项。
        ("print.paper", Value::Enum(name)) => crate::print::Paper::parse(name)
            .map(|paper| paper.label().to_string())
            .unwrap_or_else(|| name.to_string()),
        ("print.margins", Value::Enum(name)) => crate::print::MarginPreset::parse(name)
            .map(|preset| preset.label().to_string())
            .unwrap_or_else(|| name.to_string()),
        ("print.font_size", Value::Int(n)) => format!("{n} pt"),
        ("print.header", Value::Bool(true)) => "开".to_string(),
        ("print.header", Value::Bool(false)) => "关".to_string(),
        ("print.footer", Value::Bool(true)) => "开".to_string(),
        ("print.footer", Value::Bool(false)) => "关".to_string(),
        ("print.line_numbers", Value::Bool(true)) => "开".to_string(),
        ("print.line_numbers", Value::Bool(false)) => "关".to_string(),
        (_, other) => other.render(),
    }
}

/// 一项的搜索文本（键 + 值 + 说明 + 分类名，全部小写）。
///
/// 分类名也进去：用户输入「编码」时，`convert_limit_mb` 的说明里没有「编码」，
/// 但它属于「文件与编码」—— 不把分类名算进去，搜索就会漏掉一整栏。
fn haystack(item: &Item) -> String {
    let mut s = String::with_capacity(
        item.key.len() + item.value.len() + item.note.len() + item.category.name().len() + 3,
    );
    for part in [item.key, &item.value, item.note, item.category.name()] {
        s.push_str(part);
        s.push(' ');
    }
    s.to_lowercase()
}

/// 一个矩形（左闭右开）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rect {
    /// 左缘。
    pub left: i32,
    /// 上缘。
    pub top: i32,
    /// 右缘（不含）。
    pub right: i32,
    /// 下缘（不含）。
    pub bottom: i32,
}

impl Rect {
    /// 宽（可能为 0）。
    pub fn width(self) -> i32 {
        (self.right - self.left).max(0)
    }

    /// 高（可能为 0）。
    pub fn height(self) -> i32 {
        (self.bottom - self.top).max(0)
    }

    /// 空矩形（没有面积）。
    pub fn is_empty(self) -> bool {
        self.width() == 0 || self.height() == 0
    }

    /// 点在矩形里吗（左闭右开，与 GDI / `quickopen::Rect` 同一口径）。
    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

/// 一帧要画的设置页几何（绘制与命中共用**同一份**，见模块文档）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Layout {
    /// 整个页面的矩形（`None` = 不画）。
    pub panel: Option<Rect>,
    /// 顶部搜索行。
    pub search: Rect,
    /// 左侧分类列的底板。
    pub category_column: Rect,
    /// 分类行（下标 0 = 「全部」）。
    pub categories: Vec<Rect>,
    /// 一屏可见的设置项行。
    pub rows: Vec<Rect>,
    /// 底部说明行（选中项的「它影响什么」+ 默认值）。
    pub footer: Rect,
    /// 第一条可见项在过滤结果里的下标。
    pub first_row: usize,
    /// 选中项在过滤结果里的下标。
    pub selected: usize,
    /// 当前分类（0 = 全部）。
    pub category: usize,
    /// 一屏能放几行（滚动/翻页与它同源）。
    pub capacity: usize,
}

impl Layout {
    /// 命中了第几项（返回**过滤结果里的绝对下标**）。
    pub fn row_at(&self, x: i32, y: i32) -> Option<usize> {
        self.rows
            .iter()
            .position(|r| r.contains(x, y))
            .map(|i| self.first_row + i)
    }

    /// 命中了第几个分类（0 = 全部）。
    pub fn category_at(&self, x: i32, y: i32) -> Option<usize> {
        self.categories.iter().position(|r| r.contains(x, y))
    }

    /// 点在搜索行上吗。
    pub fn in_search(&self, x: i32, y: i32) -> bool {
        self.search.contains(x, y)
    }

    /// 点在页面里吗（页面开着时**页面内**的空白也要吞掉点击）。
    pub fn contains(&self, x: i32, y: i32) -> bool {
        self.panel.is_some_and(|p| p.contains(x, y))
    }
}

/// 一屏能放几行设置项。
///
/// # 为什么它单独成一个函数（而不是只由 [`layout_in`] 算）
///
/// 因为「键盘滚动」发生在**绘制之前**：`app` 需要先知道一屏几行才能把选中项
/// 拉进可见窗口。两处若各算一遍，就会出现「键盘翻一页、屏幕上少一行」的偏差 ——
/// 与 `panel_rows` 抽出来解决的是同一类问题（B02）。
///
/// 公式：面板高 − 上下内边距 − 搜索行 − 两处间隙 − 说明行。
pub fn list_capacity(panel_h: i32, prompt_h: i32, row_h: i32, scale: f32) -> usize {
    let pad = crate::view::scale_px(PAD, scale).max(1);
    let row_h = row_h.max(1);
    let footer_h = row_h + 2 * pad;
    let usable = (panel_h - 2 * pad - prompt_h - 2 * pad - footer_h).max(0);
    (usable / row_h) as usize
}

/// 算一帧的设置页几何。
///
/// 布局（从上到下）：
///
/// ```text
/// ┌──────────────────────────────────────────────┐  panel
/// │  [pad] 搜索行（prompt_h）                     │  search
/// │  [pad]                                       │
/// │  ┌───────────┐  ┌──────────────────────────┐ │
/// │  │ 分类列     │  │ 设置项列表（row_h × N）   │ │  category_column / rows
/// │  └───────────┘  └──────────────────────────┘ │
/// │  [pad] 说明行（row_h + 2×pad）                │  footer
/// └──────────────────────────────────────────────┘
/// ```
///
/// # 分类列为什么可能变窄
///
/// 窗口很窄时 220 px 的分类列会把列表挤成一条缝。这里把它夹到面板宽度的一半
/// （留出 3 个 pad 的间隙），于是「分类还能读、列表还能看」在最小窗口下也成立。
#[allow(clippy::too_many_arguments)]
pub fn layout_in(
    area: Rect,
    scale: f32,
    prompt_h: i32,
    row_h: i32,
    category_count: usize,
    count: usize,
    selected: usize,
    first_row: usize,
    category: usize,
) -> Layout {
    if area.is_empty() {
        return Layout::default();
    }
    let pad = crate::view::scale_px(PAD, scale).max(1);
    let row_h = row_h.max(1);
    let prompt_h = prompt_h.max(1);
    let search = Rect {
        left: area.left + pad,
        top: area.top + pad,
        right: (area.right - pad).max(area.left + pad),
        bottom: area.top + pad + prompt_h,
    };
    let footer_h = row_h + 2 * pad;
    let footer = Rect {
        left: area.left + pad,
        top: (area.bottom - pad - footer_h).max(search.bottom),
        right: (area.right - pad).max(area.left + pad),
        bottom: (area.bottom - pad).max(search.bottom),
    };
    let middle_top = search.bottom + pad;
    let middle_bottom = (footer.top - pad).max(middle_top);
    let category_width = crate::view::scale_px(CATEGORY_WIDTH, scale)
        .max(pad * 4)
        .min(((area.right - area.left) / 2).max(pad * 4));
    let category_column = Rect {
        left: area.left + pad,
        top: middle_top,
        right: (area.left + pad + category_width).min(area.right - pad),
        bottom: middle_bottom,
    };
    let mut categories = Vec::with_capacity(category_count.min(16));
    let mut y = category_column.top;
    for _ in 0..category_count {
        if y + row_h > category_column.bottom {
            break;
        }
        categories.push(Rect {
            left: category_column.left,
            top: y,
            right: category_column.right,
            bottom: y + row_h,
        });
        y += row_h;
    }
    let capacity = list_capacity(area.height(), prompt_h, row_h, scale);
    let first_row = first_row.min(count.saturating_sub(capacity.max(1)));
    let list_left = category_column.right + pad;
    let list_right = (area.right - pad).max(list_left);
    let mut rows = Vec::with_capacity(capacity.min(count));
    let mut y = middle_top;
    for _ in 0..capacity.min(count.saturating_sub(first_row)) {
        rows.push(Rect {
            left: list_left,
            top: y,
            right: list_right,
            bottom: y + row_h,
        });
        y += row_h;
    }
    Layout {
        panel: Some(area),
        search,
        category_column,
        categories,
        rows,
        footer,
        first_row,
        selected,
        category,
        capacity,
    }
}

#[cfg(test)]
mod tests;
