//! **脏矩形**：一帧到底要重画哪一块（R5 / SPEC §7.2 / GDI-ASSESSMENT §3.3）。
//!
//! # 为什么必须精确到矩形（这不是优化，是纪律）
//!
//! GDI 没有可编程纹理，**滚动无法「平移已有像素」**（GDI-ASSESSMENT §3.3 的结论）。
//! 所以一次滚动的正文区必然要整片重画 —— 26 行 × 一次 `ExtTextOutW`，按实测
//! 0.084 ms/行算是 2.2 ms 量级。这条路没得选。
//!
//! 但**别的地方一点都不能碰**：标题栏、状态栏、行号槽之外的空带，全都不该被重画。
//! 理由有两条，都必须写下来：
//!
//! 1. **整窗 `InvalidateRect(None)` 会让 DWM 合成整个客户区**。实测 R4 里「索引完成
//!    只失效状态栏那一条」与「整窗失效」的差别是肉眼可见的一次闪烁 —— 而滚动是
//!    每帧都发生的事，闪烁会变成持续的抖动。
//! 2. **整窗重画把「状态栏有没有变」这件事淹没掉**。状态栏文字只在**行号变化**时
//!    才需要重画；每次滚动都重画它，等于让「状态栏是静态的」这条事实不可观测。
//!
//! # 三个区域，以及它们各自的触发条件
//!
//! | 区域 | 什么时候算脏 | 成本 |
//! |---|---|---|
//! | [`DirtyRegion::body`]（正文 + 行号槽）| 只要是滚动/跳转就脏 | 26 行 `ExtTextOutW` |
//! | [`DirtyRegion::status_bar`] | **状态栏文字变了** | 一次 `DrawTextW` |
//! | [`DirtyRegion::gutter`] | 行号位数变了（如 9→10 万行）| 与 body 一起画 |
//!
//! 本模块只做**记账**：`DirtyRegion` 自己不知道窗口多大，也不知道怎么画。
//! 它记录「哪些区域脏了」，由 `app::paint` 翻译成 `InvalidateRect` 的矩形。
//! 这样「重绘面积」是一个可以被单测断言的值，而不是散落在各处的 `InvalidateRect` 调用。

/// 一帧的脏区域集合。
///
/// 默认「全部干净」；任何一次要求重画的动作都要显式地把某个区域标脏 ——
/// **没有「默认全脏」**，因为那正是「整窗全刷」的来源。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DirtyRegion {
    /// 正文区 + 行号槽（作为**一个**矩形一起重画）。
    ///
    /// 为什么行号槽与正文必须一起：行号槽的竖直分隔带紧贴正文左缘，分两次
    /// `FillRect` 会在交界处露出一条 1 px 的旧像素。它们一起脏、一起画。
    pub body: bool,
    /// 状态栏那一条。
    pub status_bar: bool,
    /// 整窗（**只在首帧与尺寸变化时**用）。
    ///
    /// 它不是「更省事」的写法，而是「确实没有一个更小的矩形能覆盖」：
    /// 首帧要画全部区域；`WM_SIZE` 之后旧内容的每一处都可能已经错位。
    /// 除这两处之外**任何**路径都不该把它设成 `true`。
    pub whole_window: bool,
}

impl DirtyRegion {
    /// 什么都不脏（这一帧不必重画）。
    pub const fn none() -> Self {
        Self {
            body: false,
            status_bar: false,
            whole_window: false,
        }
    }

    /// 整窗脏（首帧 / 尺寸变化）。
    pub const fn whole() -> Self {
        Self {
            body: true,
            status_bar: true,
            whole_window: true,
        }
    }

    /// 只脏正文区与行号槽（滚动、跳转、光标移动）。
    pub const fn body_only() -> Self {
        Self {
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
            whole_window: false,
        }
    }

    /// 只脏状态栏（索引完成回填行数这类「正文没动、只有一行字变了」）。
    ///
    /// 生产路径上由 [`crate::app`] 的 `repaint_status_bar` 直接用矩形实现
    /// （它不需要经过这里），所以本函数目前只被单测使用 —— 保留它是因为
    /// 「三种脏区域」是本模块的核心概念。
    #[cfg_attr(not(test), allow(dead_code))]
    pub const fn status_only() -> Self {
        Self {
            body: false,
            status_bar: true,
            whole_window: false,
        }
    }

    /// 是否没有任何区域脏（这一帧可以完全跳过绘制）。
    pub const fn is_empty(&self) -> bool {
        !self.body && !self.status_bar && !self.whole_window
    }

    /// 把 `other` 并进来（同一帧内多个动作叠加时用）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn merge(&mut self, other: DirtyRegion) {
        self.body |= other.body;
        self.status_bar |= other.status_bar;
        self.whole_window |= other.whole_window;
    }

    /// 重画**面积**（以「条」为单位：正文条 + 状态栏条）。
    ///
    /// 单测用它在不碰 GDI 的前提下断言「一次滚动只重画一条正文区」。
    /// 整窗时是 2（正文 + 状态栏都被覆盖），而不是某个魔数。
    ///
    /// 生产路径不需要它（`app::invalidate` 直接按 `body` / `status_bar` 两个 bool
    /// 生成矩形），但它是单测能**在不碰 GDI** 的前提下检查重绘面积的那个量。
    #[cfg_attr(not(test), allow(dead_code))]
    pub const fn strip_count(&self) -> u8 {
        if self.whole_window {
            return 2;
        }
        let mut n = 0;
        if self.body {
            n += 1;
        }
        if self.status_bar {
            n += 1;
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_nothing_dirty() {
        // 默认「全干净」是刻意的：任何「默认全脏」的实现都会退化成整窗全刷。
        let d = DirtyRegion::default();
        assert!(d.is_empty());
        assert_eq!(d.strip_count(), 0);
    }

    #[test]
    fn scrolling_dirties_the_body_only() {
        // 一次滚动：只有正文区 + 行号槽脏。状态栏不脏 —— 除非行号位数变了。
        let d = DirtyRegion::body_only();
        assert!(!d.is_empty());
        assert!(d.body);
        assert!(!d.status_bar, "滚动不应重画状态栏");
        assert!(!d.whole_window, "滚动绝不允许整窗全刷");
        assert_eq!(d.strip_count(), 1);
    }

    #[test]
    fn whole_window_is_exactly_the_two_strips() {
        let d = DirtyRegion::whole();
        assert!(d.whole_window);
        assert_eq!(d.strip_count(), 2);
        assert!(!DirtyRegion::whole().is_empty());
    }

    #[test]
    fn status_only_does_not_touch_the_body() {
        // R4 的「索引完成只重画状态栏」必须仍然成立。
        let d = DirtyRegion::status_only();
        assert!(d.status_bar);
        assert!(!d.body);
        assert_eq!(d.strip_count(), 1);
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
    }

    #[test]
    fn strip_count_monotone_under_merge() {
        // 任何合并都只会让重绘面积不减少 —— 这是「只重绘脏矩形」可被推理的前提。
        let all = [
            DirtyRegion::none(),
            DirtyRegion::body_only(),
            DirtyRegion::status_only(),
            DirtyRegion::body_and_status(),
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
}
