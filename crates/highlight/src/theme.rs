//! **内置深色主题**（一个，与 `crates/shell/src/view.rs` 的 `FG`/`BG` 常量同源）。
//!
//! # 范围：这是 1 个主题，不是 FR-4.4 的 5 个
//!
//! FR-4.4 要求「≥ 5 内置主题 + 支持导入标准格式主题」，那是 **P1**，不是 P8。
//! 本模块只做一个：`dark`（VS Code Dark+ 的配色）。它存在的意义是把
//! **「颜色不属于绘制代码」** 这条结构定下来 —— 颜色是一张
//! `[u32; Style::COUNT]` 表，绘制层只按下标取色。
//!
//! 于是将来加主题是「再多一张同样形状的表」，而**不需要动 `draw_frame`**。
//! 这一点比「现在有几个主题」重要得多。
//!
//! # `COLORREF` 是 `0x00BBGGRR`，不是 RGB
//!
//! 与 `view.rs` 的常量同一套编码（那里有一整节解释，以及单测
//! `colors_are_bgr_not_rgb`）。本模块的色值抄自 VS Code Dark+ 的
//! `tokenColors`，并按 BGR 重排。
//!
//! | 样式 | 十六进制（RGB）| `COLORREF` |
//! |---|---|---|
//! | 默认 | `#D4D4D4` | `0x00D4D4D4` |
//! | 关键字 | `#569CD6` | `0x00D69C56` |
//! | 类型 | `#4EC9B0` | `0x00B0C94E` |
//! | 字符串 | `#CE9178` | `0x009891CE` |
//! | 注释 | `#6A9955` | `0x0055996A` |
//! | 数字 | `#B5CEA8` | `0x00A8CEB5` |
//! | 函数名 | `#DCDCAA` | `0x00AADCDC` |
//! | 元数据 | `#C586C0` | `0x00C086C5` |
//! | 文档标记 | `#D7BA7D` | `0x007DBAD7` |
//! | 运算符 | `#D4D4D4` | `0x00D4D4D4` |

use crate::syntax::Style;

/// 一张主题：`Style → COLORREF`。
///
/// 数组而不是 `HashMap`：下标就是 `Style as usize`，取色是一次数组访问
/// （绘制路径上一行要取 3–5 次）。顺序由 `Style::ALL` 钉住，单测对齐。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Colours {
    table: [u32; Style::COUNT],
}

impl Colours {
    /// **内置深色主题**（VS Code Dark+ 配色）。
    pub const DARK: Colours = Colours {
        table: [
            0x00D4_D4D4, // Default   #D4D4D4
            0x00D6_9C56, // Keyword   #569CD6
            0x00B0_C94E, // Type      #4EC9B0
            0x0098_91CE, // String    #CE9178
            0x0055_996A, // Comment   #6A9955
            0x00A8_CEB5, // Number    #B5CEA8
            0x00AA_DCDC, // Function  #DCDCAA
            0x00C0_86C5, // Meta      #C586C0
            0x007D_BAD7, // Markup    #D7BA7D
            0x00D4_D4D4, // Operator  #D4D4D4
        ],
    };

    /// 取一个样式的颜色。
    pub const fn get(&self, style: Style) -> u32 {
        self.table[style as usize]
    }

    /// 默认正文色（`Style::Default`）。
    ///
    /// 它**必须**等于 `view.rs` 的 `FG`（否则「不着色的行」与「默认色的区间」
    /// 会是两种灰，屏幕上看得出来）。由 `view.rs` 的单测对拍。
    pub const fn default_fg(&self) -> u32 {
        self.get(Style::Default)
    }

    /// 全部色值（单测与诊断用）。
    pub const fn table(&self) -> &[u32; Style::COUNT] {
        &self.table
    }
}

impl Default for Colours {
    fn default() -> Self {
        Self::DARK
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_style_has_a_colour_and_the_order_matches_style_all() {
        // `Style::ALL` 的下标必须等于 `Style as usize` —— 否则取色会错位，
        // 而错位的表现是「关键字显示成字符串色」这种看起来像调色板错的 bug。
        for (i, s) in Style::ALL.iter().enumerate() {
            assert_eq!(*s as usize, i, "Style::ALL 的顺序必须与 repr(u8) 一致");
        }
        assert_eq!(Colours::DARK.table().len(), Style::COUNT);
    }

    #[test]
    fn the_default_colour_is_the_body_foreground() {
        // 与 view.rs 的 `FG` 同值（那里有 `colors_are_bgr_not_rgb` 守着 BGR 编码）。
        assert_eq!(Colours::DARK.default_fg(), 0x00D4_D4D4);
    }

    #[test]
    fn colour_values_are_bgr_and_have_zero_high_byte() {
        // 与 view.rs 同一条纪律：`COLORREF` 是 0x00BBGGRR，高字节必须为 0
        // （GDI 用它表示 CLR_INVALID 之外的保留位，非零会出未定义行为）。
        for (i, c) in Colours::DARK.table().iter().enumerate() {
            assert_eq!(c & 0xFF00_0000, 0, "样式 {i} 的高字节非零：{c:#010x}");
        }
        // 逐条对回模块文档里的表（防手抄错）。
        assert_eq!(Colours::DARK.get(Style::Keyword), 0x00D6_9C56);
        assert_eq!(Colours::DARK.get(Style::Type), 0x00B0_C94E);
        assert_eq!(Colours::DARK.get(Style::String), 0x0098_91CE);
        assert_eq!(Colours::DARK.get(Style::Comment), 0x0055_996A);
        assert_eq!(Colours::DARK.get(Style::Number), 0x00A8_CEB5);
        assert_eq!(Colours::DARK.get(Style::Function), 0x00AA_DCDC);
        assert_eq!(Colours::DARK.get(Style::Meta), 0x00C0_86C5);
        assert_eq!(Colours::DARK.get(Style::Markup), 0x007D_BAD7);
    }

    #[test]
    fn styles_are_visually_distinct_from_each_other() {
        // 十种样式里唯一允许重复的是 Default / Operator（都是正文色）。
        // 这条断言防的是「抄表时两行抄成同一个色」——那会让两类语法看起来一样，
        // 而屏幕上不会报错。
        let t = Colours::DARK.table();
        for (i, a) in t.iter().enumerate() {
            for (j, b) in t.iter().enumerate() {
                if i == j {
                    continue;
                }
                // 允许的重复：Default↔Operator。
                let allowed = (i == Style::Default as usize && j == Style::Operator as usize)
                    || (i == Style::Operator as usize && j == Style::Default as usize);
                if !allowed {
                    assert_ne!(a, b, "样式 {i} 与 {j} 用了同一个颜色");
                }
            }
        }
    }
}
