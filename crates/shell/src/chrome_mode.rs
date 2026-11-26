//! **阶段六批次 1（FR-8.10）**：`--chrome=modern|classic` 与 `PDC_CHROME` 的解析。
//!
//! # 为什么单独一个模块（而不是塞进 `chrome.rs`）
//!
//! `chrome.rs` 是**几何**（矩形算术），本模块是**模式**（一个二值开关 + 两条来源）。
//! 两者被不同的东西依赖：几何被绘制与命中依赖，模式被建窗与 `AppState` 依赖。
//! 混在一起会让「只想算几个矩形」的地方也拖上一个环境变量读取。
//!
//! # 优先级（与 `theme` / 缩进偏好同一条纪律）
//!
//! ```text
//! --chrome=<值>（命令行，一次进程一次）
//!     ↓ 没有时看
//! PDC_CHROME=<值>（环境变量，缺省来源）
//!     ↓ 都没有时
//! 缺省值
//! ```
//!
//! **缺省值在批次 1–5 是 `classic`，批次 6 才翻成 `modern`**（PLAN §5 的收尾项）。
//! 这样前五批任何一批出问题，用户/CI 看到的行为都不变。
//!
//! # 为什么是 `Copy` 的枚举而不是 `bool`
//!
//! `bool` 在调用点读起来是 `if modern { … } else { … }` —— 半年后没人记得
//! `true` 是哪一种。枚举让每个 `match` 必须写出两个名字，与 `WindowStyle` 同一条理由。

/// 窗口 chrome 的模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChromeMode {
    /// 系统标题栏 + 标签栏在正文区顶部（**今天的行为**，一行不改）。
    #[default]
    Classic,
    /// 自绘标题栏 + 标签在标题行里 + 菜单栏 + 工具栏。
    Modern,
}

impl ChromeMode {
    /// 解析一个字符串（`"modern"` / `"classic"`，大小写不敏感）。
    ///
    /// 未知值返回 `None` —— 调用方负责把它变成一条**可用性错误**而不是静默回退
    /// （「拼错 `--chrome=modren` 却什么都能用」是最难查的一类配置问题）。
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "modern" => Some(Self::Modern),
            "classic" => Some(Self::Classic),
            _ => None,
        }
    }

    /// 名字（`--chrome-probe` 与诊断输出用）。
    pub fn name(self) -> &'static str {
        match self {
            Self::Classic => "classic",
            Self::Modern => "modern",
        }
    }

    /// `--chrome` 的缺省值。
    ///
    /// **批次 1–5 是 `classic`**（新路径先以 opt-in 形态存在）；批次 6 翻成 `modern`。
    /// 这个常量是那一行翻转**唯一的落点**（见 PLAN §5 批次 6）。
    pub const DEFAULT: Self = Self::Classic;

    /// 从环境变量解析（`PDC_CHROME`）。
    ///
    /// 未知值返回 `None`（调用方应当报错而非静默回退，见 [`ChromeMode::parse`]）。
    pub fn from_env() -> Option<Self> {
        std::env::var("PDC_CHROME").ok().as_deref().and_then(Self::parse)
    }

    /// 这一模式下三条 chrome 带各自是否启用。
    ///
    /// # 为什么批次 1 只开标题行
    ///
    /// 菜单栏（批次 3）与工具栏（批次 4）还没实现。把它们的布尔置 `false`，
    /// 于是**几何是 0 高**、那一帧与「只有标题行」逐像素一致 ——
    /// 不需要在绘制层写 `if menu_ready` 这类判据。
    pub fn rows(self) -> crate::chrome::ChromeRows {
        match self {
            Self::Classic => crate::chrome::ChromeRows::NONE,
            Self::Modern => crate::chrome::ChromeRows {
                title: true,
                // 批次 3 打开菜单栏时改这里。
                menu: false,
                // 批次 4 打开工具栏时改这里。
                toolbar: false,
            },
        }
    }

    /// 建窗用的外观配方。
    pub fn window_style(self) -> projectdocs_platform::WindowStyle {
        match self {
            Self::Classic => projectdocs_platform::WindowStyle::Classic,
            Self::Modern => projectdocs_platform::WindowStyle::Modern,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_both_names_case_insensitively() {
        for s in ["modern", "Modern", "MODERN", " modern "] {
            assert_eq!(ChromeMode::parse(s), Some(ChromeMode::Modern), "{s}");
        }
        for s in ["classic", "Classic", " CLASSIC "] {
            assert_eq!(ChromeMode::parse(s), Some(ChromeMode::Classic), "{s}");
        }
    }

    #[test]
    fn an_unknown_value_is_none_not_a_silent_fallback() {
        // 「拼错 `--chrome=modren` 却什么都能用」是最难查的一类配置问题。
        for s in ["modren", "modern2", "", " ", "true", "1"] {
            assert_eq!(ChromeMode::parse(s), None, "{s:?} 不该被接受");
        }
    }

    #[test]
    fn the_default_is_classic_until_batch_six() {
        // PLAN §5 批次 6 会把这一行翻成 Modern。它是**唯一的落点**。
        assert_eq!(ChromeMode::DEFAULT, ChromeMode::Classic);
    }

    #[test]
    fn classic_enables_no_chrome_bands_and_modern_enables_the_title_row() {
        assert_eq!(
            ChromeMode::Classic.rows(),
            crate::chrome::ChromeRows::NONE,
            "classic 必须一条带都不开（= 今天那条路径）"
        );
        let m = ChromeMode::Modern.rows();
        assert!(m.title, "modern 必须开标题行");
        assert!(!m.menu, "批次 1 还没实现菜单栏");
        assert!(!m.toolbar, "批次 1 还没实现工具栏");
    }

    #[test]
    fn names_round_trip() {
        for m in [ChromeMode::Classic, ChromeMode::Modern] {
            assert_eq!(ChromeMode::parse(m.name()), Some(m));
        }
    }
}
