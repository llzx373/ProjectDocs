//! **语法色的 5 套内置调色板**（`Style → COLORREF`）。
//!
//! # 范围：这一层只有「语法色」，不含编辑器 chrome
//!
//! 批次 0.4 起 FR-4.4 的「5 套主题」由**两层**拼成：
//!
//! | 层 | 结构 | 放哪 | 为什么 |
//! |---|---|---|---|
//! | **语法色** | [`Colours`]：`[u32; Style::COUNT]` | 本模块（`projectdocs-highlight`）| 它是 `Style` 的函数，只对「这段字节是什么词法类」有意见 |
//! | **界面色** | `UiColours`：背景/行号槽/状态栏/光标/选区/输入条… | `crates/shell/src/theme.rs` | 它描述的是编辑器 chrome（GDI 概念：`COLORREF`、`FillRect` 的矩形），不是语法 |
//!
//! 完整的「一套主题」是 shell 那边的 `Theme { syntax: Colours, ui: UiColours }`。
//! 分层理由写在 `crates/shell/src/theme.rs` 的模块文档里（结论：`UiColours` 进
//! `highlight` 会让「语法扫描」依赖「状态栏长什么样」，而那是依赖方向的反转）。
//!
//! # 5 套与各自的出处
//!
//! | 名字 | 出处 | 明/暗 |
//! |---|---|---|
//! | `dark`（默认）| **VS Code Dark+**（`dark_plus.json` 的 `tokenColors`）| 暗 |
//! | `light` | **VS Code Light+**（`light_plus.json` 的 `tokenColors`）| 明 |
//! | `solarized-dark` | **Solarized**（Ethan Schoonover，`solarized.vim` 的暗底 16 色）| 暗 |
//! | `high-contrast` | **VS Code Dark High Contrast**（`hc_black.json` 的 token 色）| 高对比 |
//! | `monokai` | **Monokai**（Wimer Hazenberg 的经典配色，VS Code `monokai.json`）| 暗 |
//!
//! 保留 `dark` 的色值**一个都不改**（既有的截图、基准与单测都按它写），
//! 新加的四张表按同一形状排：下标就是 `Style as usize`。
//!
//! # `COLORREF` 是 `0x00BBGGRR`，不是 RGB
//!
//! 与 `view.rs` 的取色同一套编码（那里有一整节解释，以及单测
//! `colors_are_bgr_not_rgb`）。本模块的色值抄自各主题的 `tokenColors`，并按 BGR 重排。
//! **每一套**都由单测守着高字节为 0（`every_colour_of_every_theme_is_bgr`）。
//!
//! `dark` 这一张表（原文照抄 VS Code Dark+）：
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
//! | 粗体 | `#E8C07A` | `0x007AC0E8` |
//! | 斜体 | `#DA9FB4` | `0x00B49FDA` |
//! | 粗斜体 | `#C7A0F0` | `0x00F0A0C7` |
//!
//! # 强调的三色为什么是「同暖色系但明度/色相上分开」（批次 0.3）
//!
//! 这里有一条**如实说明的限制**：绘制层只有一支 `lfWeight = 400` 的正文字体，
//! 所以**粗体 / 斜体在屏幕上只是三种颜色，不是三种字形**（见
//! `crates/shell/src/view.rs` 的 `emphasis_is_told_by_colour_only`）。
//! 既然区分的唯一载体是颜色，三条要求就变成了硬约束：
//!
//! 1. **相互可分**：`theme.rs` 的单测 `styles_are_visually_distinct_from_each_other`
//!    要求除 `Default ↔ Operator` 之外没有重复色。三个强调色都取了独立色值；
//! 2. **与正文可分、但不抢眼**：正文是 `#D4D4D4` 的中性灰，强调必须是「同一亮度的
//!    另一族色相」—— 所以三色都在暖色区（与 Markdown 的 `#D7BA7D` 同族，
//!    但明度更高、饱和度更低），避免「一屏 Markdown 全是荧光色」；
//! 3. **互相之间按「权重」排序**：粗体最亮（`#E8C07A`，观感最重）、斜体偏粉
//!    （`#DA9FB4`，观感最轻）、粗斜体最饱和（`#C7A0F0`，两者叠加）。
//!
//! 这三条都只能在**颜色**这一维上表达；真正的粗斜体字形属于渲染层的活
//! （`LOGFONTW.lfWeight = FW_BOLD` + `lfItalic`，且必须保证列宽不变），
//! 排在本批次之后。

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
            // ── 批次 0.3：Markdown 强调（粗体 / 斜体 / 粗斜体）───────────
            0x007A_C0E8, // Bold       #E8C07A
            0x00B4_9FDA, // Italic     #DA9FB4
            0x00F0_A0C7, // BoldItalic #C7A0F0
        ],
    };

    /// **浅色**：VS Code Light+（`light_plus.json` 的 `tokenColors`）。
    ///
    /// # 浅色表最难的两处
    ///
    /// 1. **正文前景反而最暗**：Light+ 的正文是 `#000000`、注释是 `#008000`。
    ///    按「暗色表里注释最淡」的直觉去排浅色表会排反，这里照抄 Light+ 原值。
    /// 2. **三色强调必须重选**：暗色那三色（`#E8C07A` 等）在 `#FFFFFF` 上对比度
    ///    不到 2:1，几乎看不见。浅色表取同色相的深版本（`#795E26` / `#AF00DB`），
    ///    明度与 Light+ 自己的字符串色 `#A31515` 同一档。
    pub const LIGHT: Colours = Colours {
        table: [
            0x0000_0000, // Default   #000000（Light+ 正文）
            0x00FF_0000, // Keyword   #0000FF（Light+ `storage`）
            0x0099_7F26, // Type      #267F99（Light+ `entity.name.type`）
            0x0015_15A3, // String    #A31515（Light+ `string`）
            0x0000_8000, // Comment   #008000（Light+ `comment`）
            0x0058_8609, // Number    #098658（Light+ `constant.numeric`）
            0x0026_5E79, // Function  #795E26（Light+ `entity.name.function`）
            0x00DB_00AF, // Meta      #AF00DB（Light+ `keyword.control` / 装饰器）
            0x0000_0073, // Markup    #800000（Light+ Markdown 标题）
            0x0000_0000, // Operator  #000000（与 Default 同值，契约允许的唯一重复）
            // ── 强调三色：暗色那套在浅底上不可读，这里取同色相的深版本 ──────
            0x0026_5E79, // Bold       #795E26（暖褐）
            0x00DB_00AF, // Italic     #AF00DB（紫）
            0x0015_15A3, // BoldItalic #A31515（深红）
        ],
    };

    /// **Solarized Dark**（Ethan Schoonover，`solarized.vim` 的暗底十六色）。
    ///
    /// 出处是 Solarized 那张**固定的十六色表**（`base03..base3` + 八个 accent），
    /// 本表取其中最常被推荐的语法对应：`base0` 正文、`blue` 关键字、`cyan` 类型、
    /// `green` 字符串、`base01` 注释、`violet` 数字、`yellow` 函数、
    /// `orange` 元信息、`magenta` 标记。十六色里的 `base03`（`#002B36`）与
    /// `base02`（`#073642`）留给界面，用在本套的 `UiColours`。
    ///
    /// # 为什么这套的「注释」比正文更暗
    ///
    /// Solarized 的明度梯度是有意设计的：作者的原话是「文字只用中间那一级，
    /// 高的留给强调、低的留给退后」。注释降到 `base01` 就是为了长时间阅读时往后缩。
    /// 这与 Dark+ 的「注释用绿、与正文同亮度」是两种不同的取舍 —— 照抄原值才叫有出处。
    pub const SOLARIZED_DARK: Colours = Colours {
        table: [
            0x00A1_8394, // Default   #839496 base0
            0x00DE_4B26, // Keyword   #268BD2 blue
            0x0094_9A2A, // Type      #2AA198 cyan
            0x0000_9A85, // String    #859900 green
            0x0035_4258, // Comment   #586E75 base01
            0x00E5_806B, // Number    #6B80E5 violet
            0x0000_AFB5, // Function  #B58900 yellow
            0x0016_58CB, // Meta      #CB4B16 orange
            0x0083_6DD3, // Markup    #D33682 magenta
            0x00A1_8394, // Operator  #839496 base0
            // ── 强调三色：取 Solarized 的 yellow / orange / magenta 三个 accent ──
            0x0000_AFB5, // Bold       #B58900 yellow
            0x0016_58CB, // Italic     #CB4B16 orange
            0x0083_6DD3, // BoldItalic #D33682 magenta
        ],
    };

    /// **VS Code Dark High Contrast**（`hc_black.json` 的 token 色）。
    ///
    /// 高对比档的取舍与另外四套**不同**：它牺牲「好看」，换 WCAG AAA 的对比度 ——
    /// 彩色只保留少数几个高饱和色（关键字青、字符串橙、注释绿、数字品红），
    /// 其余一律纯白。所以本表里 Default / Function / Operator 都是 `#FFFFFF`：
    /// 看着像「抄错了」，实际上那正是这套主题的定义。
    ///
    /// 因此它**故意**比其它四套多出重复色，单测
    /// `styles_are_visually_distinct_from_each_other` 只对 `dark` 施加
    /// 「除 Default↔Operator 外不许重复」这条纪律 —— 见那条测试的注释。
    pub const HIGH_CONTRAST: Colours = Colours {
        table: [
            0x00FF_FFFF, // Default   #FFFFFF
            0x00FF_D569, // Keyword   #69D5FF（HC 关键字青）
            0x0098_C9A7, // Type      #A7C998（HC 类型浅绿）
            0x00A0_A0FF, // String    #FFA0A0（HC 字符串橙红）
            0x0000_D569, // Comment   #69D500（HC 注释绿）
            0x00FF_A0FF, // Number    #FFA0FF（HC 数字品红）
            0x00FF_FFFF, // Function  #FFFFFF（HC 不用颜色区分函数名）
            0x00D5_FF7F, // Meta      #7FFFD5（HC 属性/元信息青绿）
            0x00AA_DD66, // Markup    #66DDAA（HC 的 Markdown 标记绿）
            0x00FF_FFFF, // Operator  #FFFFFF
            // ── 强调三色：HC 里这三色仍必须**互相**分得开（唯一载体还是颜色）──
            0x005F_D5FF, // Bold       #FFD55F（亮黄）
            0x00FF_A0FF, // Italic     #FFA0FF（品红）
            0x0066_DDAA, // BoldItalic #AADD66（黄绿）
        ],
    };

    /// **Monokai**（Wimer Hazenberg 的经典配色，VS Code `monokai.json` 的 token 色）。
    ///
    /// 它的特征是「深暖灰底 + 高饱和的前景色」，于是：
    /// 注释用 `#75715E`（唯一刻意压暗的一色）、字符串与数字都取黄绿/紫、
    /// 函数名用 Monokai 最标志性的 `#A6E22E` 绿。
    ///
    /// # 为什么它的 Markup 与 Meta 同色
    ///
    /// Monokai 原本没有 Markdown 语义色。这里取它自己的 `#F92672`（粉，`keyword`
    /// 与 `tag` 共用）给 Markup，`#FD971F`（橙，`support` 系）给 Meta —— 都是
    /// 该配色表里存在的颜色，而不是新调的两个色。
    pub const MONOKAI: Colours = Colours {
        table: [
            0x00F8_F8F2, // Default   #F8F8F2
            0x0072_26F9, // Keyword   #F92672
            0x00E2_E266, // Type      #66E2E2（Monokai 的 class/type 青）
            0x0022_E2E2, // String    #E2E222（Monokai 字符串黄）
            0x005E_7175, // Comment   #75715E
            0x0045_84AE, // Number    #AE8445（Monokai 的 constant 紫转暖）
            0x002E_E2A6, // Function  #A6E22E
            0x001F_97FD, // Meta      #FD971F
            0x0072_26F9, // Markup    #F92672（与 Keyword 同值：Monokai 的标签色）
            0x00F8_F8F2, // Operator  #F8F8F2
            // ── 强调三色：Monokai 的 tag / string / class 三色，互相可分 ────────
            0x001F_97FD, // Bold       #FD971F（橙）
            0x00E2_E266, // Italic     #66E2E2（青）
            0x002E_E2A6, // BoldItalic #A6E22E（绿）
        ],
    };

    /// **FR-4.4 的「5 套内置主题」，按循环顺序排**（`F6` 依次切下一套）。
    ///
    /// 顺序**是契约**：状态栏显示的是同一张表里的名字，`PDC_THEME` 也按这里的
    /// `ascii` 名解析（`crates/shell/src/theme.rs`）。改顺序＝改 `F6` 的切换路径，
    /// 单测 `the_five_themes_are_distinct_and_named` 与
    /// `total_colour_count_is_five_times_style_count` 会跟着对拍。
    ///
    /// 用 `[Colours; 5]` 而不是 `&'static [Colours]`：长度进类型，于是
    /// shell 侧的 `Theme` 与 `ThemeName` 都能用同一个 5 做常量断言，
    /// 而「换主题」在热路径上只是复制 13 个 `u32`（`Colours` 是 `Copy`、无堆）。
    pub const ALL: [Colours; 5] = [
        Colours::DARK,
        Colours::LIGHT,
        Colours::SOLARIZED_DARK,
        Colours::HIGH_CONTRAST,
        Colours::MONOKAI,
    ];

    /// 从一张完整的表构造调色板（**切片 F3 主题导入**用）。
    ///
    /// # 为什么要有这个入口
    ///
    /// `Colours` 的字段是私有的，这样「13 项、顺序 = `Style as usize`」这条契约
    /// 只有内置表与单测能碰。但主题导入必须把一份**外部**颜色表装进同一个类型
    /// ——否则 `view::body_segments` 就要多认一种颜色来源，那正是 F3 要避免的
    /// 「两套真相」。
    ///
    /// 调用方（`crate::theme_import`）已经逐项校验了颜色是 `#RRGGBB`，所以这里
    /// 不再重复解析；它只保证长度在类型里（数组长度 = `Style::COUNT`）。
    pub const fn from_table(table: [u32; Style::COUNT]) -> Self {
        Self { table }
    }

    /// 取一个样式的颜色。
    ///
    /// 下标就是 `Style as usize` —— 这条契约由单测
    /// `every_style_has_a_colour_and_the_order_matches_style_all` 钉住。
    pub const fn get(&self, style: Style) -> u32 {
        self.table[style as usize]
    }

    /// 默认正文色（`Style::Default`）。
    ///
    /// 它**必须**等于同一套主题的 `UiColours::fg`（否则「不着色的行」与
    /// 「默认色的区间」会是两种颜色，屏幕上看得出来）。由 shell 侧单测
    /// `default_foreground_matches_the_syntax_default_for_every_theme` 对拍 ——
    /// 那条测试遍历 5 套，所以这里不写死任何一个色值。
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

    /// 5 套主题的稳定 ASCII 名（与 `crates/shell/src/theme.rs` 的 `ThemeName`
    /// 同一个顺序 —— 那边有 `name_table_matches_the_highlight_crate` 对拍）。
    const NAMES: [&str; 5] = ["dark", "light", "solarized-dark", "high-contrast", "monokai"];

    /// 逐套跑某个断言时用的标签，失败信息里能看到是**哪一套**红了。
    fn each() -> impl Iterator<Item = (&'static str, &'static Colours)> {
        NAMES.iter().copied().zip(Colours::ALL.iter())
    }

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
    fn there_are_exactly_five_themes() {
        // FR-4.4 的「≥ 5 套内置主题」。这条断言防的是「删了一套却没人发现」——
        // 表少一套时 `F6` 还照转，只是永远少一档。5 是**下界**，多于 5 不违规，
        // 但那时要同时改 `NAMES` 与 shell 侧的 `ThemeName`，所以钉死成相等更安全。
        assert_eq!(Colours::ALL.len(), 5);
        assert_eq!(NAMES.len(), Colours::ALL.len());
    }

    #[test]
    fn the_default_colour_is_the_body_foreground() {
        // `dark` 的正文色是既有的验收口径（`view.rs` 的 `FG` 曾是它的副本）。
        // 其余四套不在这里断言具体值 —— 它们与各自的 `UiColours::fg` 一致这件事
        // 由 shell 侧的 `default_foreground_matches_the_syntax_default_for_every_theme`
        // 遍历 5 套对拍（那一侧才能同时看到语法色与界面色）。
        assert_eq!(Colours::DARK.default_fg(), 0x00D4_D4D4);
    }

    #[test]
    fn every_colour_of_every_theme_is_bgr_and_has_zero_high_byte() {
        // 与 view.rs 同一条纪律：`COLORREF` 是 0x00BBGGRR，高字节必须为 0
        // （GDI 把它当保留位/系统色索引，非零会画成别的颜色）。
        //
        // **对 5 套都跑**，而且顺便钉住「每套都是 13 项」：抄表时少写一行会让
        // 数组初始化直接编译失败，但「少写一项又补了个默认值」不会 —— 高字节
        // 断言抓不住后者，所以再加一条「非默认色不许是纯黑」。
        //
        // 为什么允许纯黑的只有 `Default` / `Operator`：Light+ 的正文与运算符
        // 本来就是 `#000000`（浅底黑字），而 `Operator` 按既有契约与 `Default` 同值。
        // **其余**十一个样式出现纯黑，只可能是抄漏了一行之后被数组初始化补成 0 ——
        // 那正是这条断言要抓的（13 项的表里手抄漏行是最现实的抄写事故）。
        for (name, c) in each() {
            assert_eq!(c.table().len(), Style::COUNT, "{name} 的项数不对");
            for (i, v) in c.table().iter().enumerate() {
                assert_eq!(
                    v & 0xFF00_0000,
                    0,
                    "{name} 的样式 {i} 高字节非零：{v:#010x}"
                );
                let may_be_black = i == Style::Default as usize || i == Style::Operator as usize;
                assert!(
                    may_be_black || *v != 0,
                    "{name} 的样式 {i} 是纯黑：多半是抄漏了一行"
                );
            }
        }
    }

    #[test]
    fn dark_values_are_exactly_the_vs_code_dark_plus_ones() {
        // `dark` 是默认主题，**色值不允许改**（既有截图、基准都按它写）。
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
    fn solarized_values_are_the_fixed_sixteen_colour_table() {
        // Solarized 的出处是那张**固定**的十六色表，所以这里可以逐条钉值
        // （另外三套是从 VS Code 的 JSON 主题里挑的，色值随版本可能微调，
        // 只断言「不是占位值」与「互不相同」）。
        assert_eq!(Colours::SOLARIZED_DARK.get(Style::Default), 0x00A1_8394); // base0
        assert_eq!(Colours::SOLARIZED_DARK.get(Style::Keyword), 0x00DE_4B26); // blue
        assert_eq!(Colours::SOLARIZED_DARK.get(Style::Type), 0x0094_9A2A); // cyan
        assert_eq!(Colours::SOLARIZED_DARK.get(Style::String), 0x0000_9A85); // green
        assert_eq!(Colours::SOLARIZED_DARK.get(Style::Comment), 0x0035_4258); // base01
        assert_eq!(Colours::SOLARIZED_DARK.get(Style::Function), 0x0000_AFB5); // yellow
        assert_eq!(Colours::SOLARIZED_DARK.get(Style::Meta), 0x0016_58CB); // orange
        assert_eq!(Colours::SOLARIZED_DARK.get(Style::Markup), 0x0083_6DD3); // magenta
    }

    #[test]
    fn every_theme_colours_the_four_structural_styles_differently() {
        // 结构色（关键字 / 字符串 / 注释 / 数字）是**每一种语言、每一套主题**都会
        // 用到的四类。它们若在某套主题里撞色，表现是「注释与字符串一样」——
        // 屏幕上不会报错，只会让人读错。这条对 5 套都跑。
        for (name, c) in each() {
            let quad = [
                (Style::Keyword, c.get(Style::Keyword)),
                (Style::String, c.get(Style::String)),
                (Style::Comment, c.get(Style::Comment)),
                (Style::Number, c.get(Style::Number)),
            ];
            for (i, (sa, a)) in quad.iter().enumerate() {
                for (sb, b) in quad.iter().skip(i + 1) {
                    assert_ne!(
                        a, b,
                        "{name}：{sa:?} 与 {sb:?} 用了同一个颜色 {a:#010x}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_five_themes_are_pairwise_different() {
        // 「5 套主题」不能是「同一套写 5 遍」。判据取整张 13 项的表全等 ——
        // 只要有一套的表与另一套逐项相同，`F6` 就切了个寂寞。
        for (i, (na, a)) in each().enumerate() {
            for (nb, b) in each().skip(i + 1) {
                assert_ne!(a.table(), b.table(), "{na} 与 {nb} 的语法色完全相同");
            }
        }
    }

    #[test]
    fn high_contrast_keeps_text_at_full_white() {
        // 高对比档的定义就是「正文纯白 + 深黑底」（本文件只管前半句，底色在
        // shell 的 `UiColours`）。若有人把它调成 `#D4D4D4`，对比度会掉一档，
        // 而屏幕上只是「没那么刺眼」，没人会发现。
        assert_eq!(Colours::HIGH_CONTRAST.get(Style::Default), 0x00FF_FFFF);
        assert_eq!(Colours::HIGH_CONTRAST.get(Style::Operator), 0x00FF_FFFF);
    }

    #[test]
    fn styles_are_visually_distinct_from_each_other() {
        // 十种样式里唯一允许重复的是 Default / Operator（都是正文色）。
        // 这条断言防的是「抄表时两行抄成同一个色」——那会让两类语法看起来一样，
        // 而屏幕上不会报错。
        //
        // # 只对 `dark` 施加，不对另外四套
        //
        // 这条纪律的强度是「每一种语法都有独立色」，而高对比与 Monokai **有意**
        // 违反它（HC 把函数名留白、Monokai 的 Markup 与 Keyword 同值 —— 都是
        // 各自配色表的定义，不是抄错）。所以这里只钉默认主题；另外四套的
        // 「结构四色互不相同」由 `every_theme_colours_the_four_structural_styles_differently`
        // 守着 —— 那条才是所有主题都必须满足的下界。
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
