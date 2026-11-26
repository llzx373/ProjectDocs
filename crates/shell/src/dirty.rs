//! **脏矩形**：一帧到底要重画哪一块（R5 / SPEC §7.2 / GDI-ASSESSMENT §3.3）。
//!
//! # 为什么必须精确到矩形（这不是优化，是纪律）
//!
//! GDI 没有可编程纹理，**滚动无法「平移已有像素」**（GDI-ASSESSMENT §3.3 的结论）。
//! 所以一次滚动的正文区必然要整片重画 —— 26 行 × 一次 `ExtTextOutW`，按实测
//! 0.084 ms/行算是 2.2 ms 量级。这条路没得选。
//!
//! 但**别的地方一点都不能碰**：标题栏、菜单栏、工具栏、状态栏都不该被重画。
//! 理由有两条，都必须写下来：
//!
//! 1. **整窗 `InvalidateRect(None)` 会让 DWM 合成整个客户区**。实测 R4 里「索引完成
//!    只失效状态栏那一条」与「整窗失效」的差别是肉眼可见的一次闪烁。
//! 2. **整窗重画把「这一条带有没有变」这件事淹没掉**。菜单 hover 只该重画菜单栏
//!    那 24 px；滚动只该重画正文。
//!
//! # 六条带（阶段六批次 3 起）
//!
//! | 区域 | 什么时候算脏 |
//! |---|---|
//! | [`DirtyRegion::chrome_title`] | 窗口控件 hover / 标签切换 / 标签脏标记变化 |
//! | [`DirtyRegion::chrome_menu`] | 菜单 hover / 打开 / 关闭 / 高亮移动 |
//! | [`DirtyRegion::chrome_toolbar`] | 工具按钮 hover / 按下 / 开关态变化 |
//! | [`DirtyRegion::body`] | 滚动 / 编辑 / 浮层 / 侧栏 |
//! | [`DirtyRegion::status_bar`] | 状态栏文字变了 |
//! | [`DirtyRegion::whole_window`] | 首帧 / 尺寸变化 / 主题切换 |
//!
//! 本模块只做**记账**：`DirtyRegion` 自己不知道窗口多大，也不知道怎么画。
//! 它记录「哪些区域脏了」，由 `app::invalidate` 翻译成 `InvalidateRect` 的矩形。
//! 这样「重绘面积」是一个可以被单测断言的值，而不是散落在各处的 `InvalidateRect` 调用。

/// 一帧的脏区域集合。
///
/// 默认「全部干净」；任何一次要求重画的动作都要显式地把某个区域标脏 ——
/// **没有「默认全脏」**，因为那正是「整窗全刷」的来源。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DirtyRegion {
    /// 标题行（标签 + 窗口控件）。
    pub chrome_title: bool,
    /// 菜单栏（不含弹出层；弹出层覆盖正文时要把 `body` 也标脏）。
    pub chrome_menu: bool,
    /// 工具栏（按钮 + 路径条）。
    pub chrome_toolbar: bool,
    /// 正文区 + 行号槽 + 侧栏 / 预览 / 顶部通道（作为**一个**矩形一起重画）。
    ///
    /// 为什么行号槽与正文必须一起：行号槽的竖直分隔带紧贴正文左缘，分两次
    /// `FillRect` 会在交界处露出一条 1 px 的旧像素。它们一起脏、一起画。
    pub body: bool,
    /// 状态栏那一条。
    pub status_bar: bool,
    /// 整窗（**只在首帧、尺寸变化与主题切换时**用）。
    pub whole_window: bool,
}

impl DirtyRegion {
    /// 什么都不脏（这一帧不必重画）。
    pub const fn none() -> Self {
        Self {
            chrome_title: false,
            chrome_menu: false,
            chrome_toolbar: false,
            body: false,
            status_bar: false,
            whole_window: false,
        }
    }

    /// 整窗脏（首帧 / 尺寸变化 / 主题切换）。
    pub const fn whole() -> Self {
        Self {
            chrome_title: true,
            chrome_menu: true,
            chrome_toolbar: true,
            body: true,
            status_bar: true,
            whole_window: true,
        }
    }

    /// 只脏正文区与行号槽（滚动、跳转、光标移动）。
    pub const fn body_only() -> Self {
        Self {
            chrome_title: false,
            chrome_menu: false,
            chrome_toolbar: false,
            body: true,
            status_bar: false,
            whole_window: false,
        }
    }

    /// 正文 + 状态栏（状态栏文字变了，例如行号位数变化）。
    pub const fn body_and_status() -> Self {
        Self {
            body: true,
            status_bar: true,
            ..Self::none()
        }
    }

    /// 正文 + 状态栏 + 工具栏（一次编辑改动了撤销 / 重做可用态）。
    ///
    /// 批次 4 的工具栏会用；现在只有单测读它（`#[allow(dead_code)]` 只关警告）。
    #[allow(dead_code)]
    pub const fn body_status_and_toolbar() -> Self {
        Self {
            body: true,
            status_bar: true,
            chrome_toolbar: true,
            ..Self::none()
        }
    }

    /// 只脏状态栏（索引完成回填行数这类「正文没动、只有一行字变了」）。
    pub const fn status_only() -> Self {
        Self {
            status_bar: true,
            ..Self::none()
        }
    }

    /// 只脏标题行（窗口控件 hover / 标签脏标记变化）。
    pub const fn title_only() -> Self {
        Self {
            chrome_title: true,
            ..Self::none()
        }
    }

    /// 标题行 + 正文（切换标签：标题里的活动项变了、正文换成另一个文件）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub const fn title_and_body() -> Self {
        Self {
            chrome_title: true,
            body: true,
            ..Self::none()
        }
    }

    /// 只脏菜单栏（hover / 顶级菜单打开关闭，没有弹出层覆盖正文）。
    pub const fn menu_only() -> Self {
        Self {
            chrome_menu: true,
            ..Self::none()
        }
    }

    /// 菜单栏 + 正文（弹出层打开/关闭/换菜单/高亮移动：弹出层盖在正文上，
    /// 旧位置必须被正文重画盖回去）。
    pub const fn menu_and_body() -> Self {
        Self {
            chrome_menu: true,
            body: true,
            ..Self::none()
        }
    }

    /// 只脏工具栏。
    #[cfg_attr(not(test), allow(dead_code))]
    pub const fn toolbar_only() -> Self {
        Self {
            chrome_toolbar: true,
            ..Self::none()
        }
    }

    /// 工具栏 + 正文（换行 / 侧栏开关会同时改变正文排版）。
    #[allow(dead_code)]
    pub const fn toolbar_and_body() -> Self {
        Self {
            chrome_toolbar: true,
            body: true,
            ..Self::none()
        }
    }

    /// 是否没有任何区域脏（这一帧可以完全跳过绘制）。
    pub const fn is_empty(&self) -> bool {
        !self.chrome_title
            && !self.chrome_menu
            && !self.chrome_toolbar
            && !self.body
            && !self.status_bar
            && !self.whole_window
    }

    /// 把 `other` 并进来（同一帧内多个动作叠加时用）。
    pub fn merge(&mut self, other: DirtyRegion) {
        self.chrome_title |= other.chrome_title;
        self.chrome_menu |= other.chrome_menu;
        self.chrome_toolbar |= other.chrome_toolbar;
        self.body |= other.body;
        self.status_bar |= other.status_bar;
        self.whole_window |= other.whole_window;
    }

    /// 重画**面积**（以「条」为单位：三条 chrome 带 + 正文 + 状态栏）。
    ///
    /// 单测用它在不碰 GDI 的前提下断言「一次滚动只重画一条正文区」。
    /// 整窗时是 5（全部条），而不是某个魔数。
    #[cfg_attr(not(test), allow(dead_code))]
    pub const fn strip_count(&self) -> u8 {
        if self.whole_window {
            return 5;
        }
        let mut n = 0;
        if self.chrome_title {
            n += 1;
        }
        if self.chrome_menu {
            n += 1;
        }
        if self.chrome_toolbar {
            n += 1;
        }
        if self.body {
            n += 1;
        }
        if self.status_bar {
            n += 1;
        }
        n
    }

    /// 这一帧要失效的矩形（**纯函数**，单测直接断言）。
    ///
    /// # 为什么它不直接调 `InvalidateRect`
    ///
    /// 因为「失效了哪几块」是本模块唯一的价值。把它变成矩形表之后，
    /// 「一次滚动 = 1 个矩形且等于 `body`」这类断言不需要 GDI 也能跑。
    ///
    /// `chrome` 是 `chrome::ChromeRects`（唯一几何）。classic 下它可能是全零 ——
    /// 那时正文矩形退化成「整窗减状态栏」，与阶段六之前逐字节相同。
    pub fn rects(
        &self,
        chrome: &crate::chrome::ChromeRects,
        client_w: i32,
        client_h: i32,
        status_h: i32,
    ) -> ([crate::chrome::Rect; 5], usize) {
        use crate::chrome::Rect;
        let mut out = [Rect::default(); 5];
        if self.whole_window {
            out[0] = Rect {
                left: 0,
                top: 0,
                right: client_w,
                bottom: client_h,
            };
            return (out, 1);
        }
        let mut n = 0;
        let mut push = |r: Rect| {
            if !r.is_empty() && n < out.len() {
                out[n] = r;
                n += 1;
            }
        };
        // 三条 chrome 带：优先用唯一几何；geometry 还没写回时退化成空（不失效）。
        if self.chrome_title {
            push(chrome.title);
        }
        if self.chrome_menu {
            push(chrome.menu);
        }
        if self.chrome_toolbar {
            push(chrome.toolbar);
        }
        if self.body {
            if chrome.body.is_empty() {
                // classic / 首帧前：正文 = 整窗减状态栏。
                push(Rect {
                    left: 0,
                    top: 0,
                    right: client_w,
                    bottom: (client_h - status_h).max(0),
                });
            } else {
                push(chrome.body);
            }
        }
        if self.status_bar {
            push(Rect {
                left: 0,
                top: (client_h - status_h).max(0),
                right: client_w,
                bottom: client_h,
            });
        }
        (out, n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::{ChromeRows, Rect};

    fn rects() -> crate::chrome::ChromeRects {
        crate::chrome::layout(1024, 640, 1.0, ChromeRows::ALL, false, 34)
    }

    #[test]
    fn default_is_nothing_dirty() {
        // 默认「全干净」是刻意的：任何「默认全脏」的实现都会退化成整窗全刷。
        let d = DirtyRegion::default();
        assert!(d.is_empty());
        assert_eq!(d.strip_count(), 0);
    }

    #[test]
    fn scrolling_dirties_the_body_only() {
        // 一次滚动：只有正文区 + 行号槽脏。状态栏与三条 chrome 带都不脏。
        let d = DirtyRegion::body_only();
        assert!(!d.is_empty());
        assert!(d.body);
        assert!(!d.status_bar, "滚动不应重画状态栏");
        assert!(!d.chrome_title, "滚动不应重画标题行");
        assert!(!d.chrome_menu, "滚动不应重画菜单栏");
        assert!(!d.chrome_toolbar, "滚动不应重画工具栏");
        assert!(!d.whole_window, "滚动绝不允许整窗全刷");
        assert_eq!(d.strip_count(), 1);
        // 只失效 1 个矩形，而且它 == `ChromeRects::body`。
        let (rs, n) = d.rects(&rects(), 1024, 640, 34);
        assert_eq!(n, 1);
        assert_eq!(rs[0], rects().body);
    }

    #[test]
    fn whole_window_is_every_strip_and_one_rectangle() {
        let d = DirtyRegion::whole();
        assert!(d.whole_window);
        assert_eq!(d.strip_count(), 5);
        assert!(!DirtyRegion::whole().is_empty());
        let (rs, n) = d.rects(&rects(), 1024, 640, 34);
        assert_eq!(n, 1, "整窗只需要一个矩形");
        assert_eq!(rs[0].right, 1024);
        assert_eq!(rs[0].bottom, 640);
    }

    #[test]
    fn status_only_does_not_touch_the_body() {
        // R4 的「索引完成只重画状态栏」必须仍然成立。
        let d = DirtyRegion::status_only();
        assert!(d.status_bar);
        assert!(!d.body);
        assert_eq!(d.strip_count(), 1);
        let (_, n) = d.rects(&rects(), 1024, 640, 34);
        assert_eq!(n, 1);
    }

    #[test]
    fn menu_hover_only_repaints_the_menu_band() {
        let d = DirtyRegion::menu_only();
        assert_eq!(d.strip_count(), 1);
        let (rs, n) = d.rects(&rects(), 1024, 640, 34);
        assert_eq!(n, 1);
        assert_eq!(rs[0], rects().menu);
    }

    #[test]
    fn a_popup_marks_menu_and_body() {
        // 弹出层盖在正文上：只重画菜单栏会把旧弹出层留在屏幕上。
        let d = DirtyRegion::menu_and_body();
        assert!(d.chrome_menu && d.body);
        let (_, n) = d.rects(&rects(), 1024, 640, 34);
        assert_eq!(n, 2, "菜单栏 + 正文两条矩形");
    }

    #[test]
    fn switching_tabs_repaints_title_and_body_not_the_menu() {
        let d = DirtyRegion::title_and_body();
        assert!(d.chrome_title && d.body);
        assert!(!d.chrome_menu && !d.chrome_toolbar);
        assert_eq!(d.strip_count(), 2);
    }

    #[test]
    fn toolbar_hover_only_repaints_the_toolbar_band() {
        let d = DirtyRegion::toolbar_only();
        let (rs, n) = d.rects(&rects(), 1024, 640, 34);
        assert_eq!(n, 1);
        assert_eq!(rs[0], rects().toolbar);
    }

    #[test]
    fn merge_is_a_union() {
        let mut d = DirtyRegion::body_only();
        d.merge(DirtyRegion::status_only());
        assert_eq!(d, DirtyRegion::body_and_status());
        // 并进一个空的不会改变什么
        let before = d;
        d.merge(DirtyRegion::none());
        assert_eq!(d, before);
        // 三条 chrome 带各自可以并进来。
        d.merge(DirtyRegion::title_only());
        d.merge(DirtyRegion::menu_only());
        d.merge(DirtyRegion::toolbar_only());
        assert!(d.chrome_title && d.chrome_menu && d.chrome_toolbar);
    }

    #[test]
    fn strip_count_monotone_under_merge() {
        // 任何合并都只会让重绘面积不减少 —— 这是「只重绘脏矩形」可被推理的前提。
        let all = [
            DirtyRegion::none(),
            DirtyRegion::body_only(),
            DirtyRegion::status_only(),
            DirtyRegion::title_only(),
            DirtyRegion::menu_only(),
            DirtyRegion::toolbar_only(),
            DirtyRegion::body_and_status(),
            DirtyRegion::menu_and_body(),
            DirtyRegion::whole(),
        ];
        for a in all {
            for b in all {
                let mut m = a;
                m.merge(b);
                assert!(m.strip_count() >= a.strip_count().max(b.strip_count()));
            }
        }
    }

    #[test]
    fn classic_geometry_falls_back_to_the_whole_body_rectangle() {
        // classic：`ChromeRects` 全零 → 正文矩形必须退化成「整窗减状态栏」。
        let d = DirtyRegion::body_only();
        let (rs, n) = d.rects(&crate::chrome::ChromeRects::default(), 800, 600, 68);
        assert_eq!(n, 1);
        assert_eq!(
            rs[0],
            Rect {
                left: 0,
                top: 0,
                right: 800,
                bottom: 532
            }
        );
    }
}
