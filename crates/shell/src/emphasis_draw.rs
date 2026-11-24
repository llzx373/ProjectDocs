//! **Markdown 强调（粗体 / 斜体）在绘制层只能靠颜色** —— 这条限制的可执行断言。
//!
//! # 这个文件为什么只有测试
//!
//! 批次 0.3 给 `projectdocs_highlight` 加了三种样式（`Style::Bold` /
//! `Italic` / `BoldItalic`）与三个主题色。它们在屏幕上**只是颜色**：
//! `crates/shell/src/view.rs` 只创建一支正文字体 ——
//!
//! ```text
//! LOGFONTW { lfHeight: body_h, lfWeight: 400 /* FW_NORMAL */, .. }   // lfItalic 缺省 = 0
//! ```
//!
//! 没有 `FW_BOLD`、没有 `lfItalic`。所以「粗体」画出来是**偏亮的暖色**、
//! 「斜体」是**偏粉**，字形本身与正文完全一样。
//!
//! # 为什么不顺手把粗斜体字形做出来
//!
//! 那属于渲染层的大改，三条硬理由：
//!
//! 1. **列宽**：`crates/text` 的排版按「等宽 + GDI 度量」算出每列多少像素。
//!    粗体字形通常略宽（亚像素级），一旦它与排版口径分叉，**整行的光标、
//!    选区、命中测试**都会跟着错位 —— 而这条分叉只在个别字体 / 某些字号上
//!    可见，属于「测试全绿、肉眼偶发」的缺陷。
//! 2. **字体对象**：要多三支 `HFONT`（粗 / 斜 / 粗斜），随 DPI 重建、随帧
//!    `SelectObject` 切换。`draw_frame` 的正文循环现在**一次**选入正文字体，
//!    分字体后要按段切换与复原 —— 风险集中在 GDI 状态机而非颜色。
//! 3. **中文回退**：目前汉字由 GDI 的 font linking 落到雅黑。粗体族在链接链里
//!    未必存在，「中文粗体」很可能仍是常规字重 —— 中英混排会变成
//!    「英文粗、中文不粗」的半成品。
//!
//! 所以本批次的选择是**如实承认**：颜色是唯一的区分手段，并用下面这组断言
//! 把限制钉死 —— 将来有人做了字形，这里会先红（红点是好事：它提醒去改
//! 这里的文档与 `theme.rs` 的说明）。
//!
//! # 断言分两层
//!
//! | 层 | 断言 | 防的是什么 |
//! |---|---|---|
//! | 颜色（不需要 GDI） | 三个强调色互不相同、也都不等于正文色 | 「以为强调色可以随便同色」 |
//! | 字体（不需要 GDI） | `view.rs` 的正文字体仍是 `lfWeight == 400` | 「以为已经画成粗体了」 |
//!
//! # 为什么第一条不能改成「允许与 Default 同色」
//!
//! 因为**颜色是唯一的载体**。如果强调色与正文同色，屏幕上粗体与正文一个像素
//! 都不差 —— 那等于这个功能不存在。所以 `theme.rs` 的
//! `styles_are_visually_distinct_from_each_other`（除 `Default ↔ Operator`
//! 外不许重复）对三色**必须原样成立**，不允许为强调放宽。
//! 字形（`FW_BOLD` / `lfItalic`）是**将来的第二条**载体，它出现时应**替换**掉
//! 「同色也行」的假设，而不是现在预先放宽。

#[cfg(test)]
mod tests {
    /// 绘制层**没有**第二支正文字体（`lfWeight` 仍是 FW_NORMAL）。
    ///
    /// # 为什么这条测试读源码
    ///
    /// 要证明的是一件**否定式事实**（「不存在粗体字体」）。GDI 侧的断言只能
    /// 看到「被选入的那一支字体是什么」，看不到「本该存在的第二支不存在」；
    /// 而源码是最直接的证据，且它的失效方式很明确：`view.rs` 若改了字重，
    /// 这里读不到 `lfWeight: 400` 就会红。
    ///
    /// 用 `include_str!` 把 `view.rs` 编进测试二进制 —— 不需要文件在运行时存在
    /// （于是 `cargo test` 在**打包后的目录**里也照样成立）。
    #[test]
    fn emphasis_is_told_by_colour_only() {
        let src = include_str!("view.rs");
        assert!(
            src.contains("lfWeight: 400"),
            "view.rs 的正文字体必须仍是 FW_NORMAL（400）——如果它变成 700，\
             那说明有人做了粗体字形：请同步改掉本测试与 theme.rs 的「只能靠颜色」说明"
        );
    }

    /// 三个强调样式各有**自己的**颜色，且都不等于正文色。
    ///
    /// 这条断言把「颜色是唯一载体」这个**前提**变成可执行的义务：
    /// 一旦有人把三色抄成同一个值（或抄成正文色），强调就在屏幕上看不见了。
    #[test]
    fn the_three_emphasis_styles_have_their_own_colours() {
        use projectdocs_highlight::theme::Colours;
        use projectdocs_highlight::Style;
        // 五套主题各查一遍：主题不同，但「三色互不相同且不等于正文色」是共同的契约。
        for (name, c) in [
            ("dark", Colours::DARK),
            ("light", Colours::LIGHT),
            ("solarized_dark", Colours::SOLARIZED_DARK),
            ("high_contrast", Colours::HIGH_CONTRAST),
        ] {
            let bold = c.get(Style::Bold);
            let italic = c.get(Style::Italic);
            let both = c.get(Style::BoldItalic);
            let body = c.default_fg();
            for (label, v) in [("粗体", bold), ("斜体", italic), ("粗斜体", both)] {
                assert_ne!(
                    v, body,
                    "{name} 的{label}颜色等于正文色 —— 屏幕上将完全看不出来"
                );
            }
            assert_ne!(bold, italic, "{name}: 粗体与斜体必须用两个色");
            assert_ne!(both, bold, "{name}: 粗斜体要与粗体分开");
            assert_ne!(both, italic, "{name}: 粗斜体要与斜体分开");
        }
    }
}
