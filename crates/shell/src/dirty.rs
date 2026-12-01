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

    /// 菜单栏 + 工具栏 + 正文（弹出层打开/关闭/换菜单/高亮移动）。
    ///
    /// 弹出层从菜单栏下缘起画，会先跨过工具栏再进入正文。三块都必须失效：
    /// 打开时让弹出层能画过工具栏，关闭/移动时把旧弹出层覆盖的像素全部恢复。
    pub const fn menu_and_body() -> Self {
        Self {
            chrome_menu: true,
            chrome_toolbar: true,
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

    /// **修复（最大化 / 拉伸后残留旧画面）**：一帧**实际**要重画的区域。
    ///
    /// # 为什么不能只信 `pending`
    ///
    /// `pending` 是「我们**请求过**重画哪几块」，而 `BeginPaint` 给出的失效矩形
    /// 才是「系统**要求**我们画哪几块」。同步重绘时两者相同，但排进消息队列的
    /// `WM_PAINT` 可能比 `pending` **更大** —— 这就是那条真 bug：
    ///
    /// ```text
    /// WM_SIZE   → pending = whole，InvalidateRect(None)      （系统失效区 = 整窗）
    /// WM_MOUSEMOVE → pending = title_only，invalidate() 同步画
    /// WM_PAINT  → 旧实现只画标题行；BeginPaint 却把**整窗**失效区标记为已处理
    ///           → 正文 / 状态栏 / 菜单栏保留旧窗口尺寸的像素，直到下一次整窗失效
    /// ```
    ///
    /// 用户看到的就是「最大化时保留原先的状态，闪一下才消失」。所以本函数把
    /// `paint_rect` 覆盖到的带**并进** `pending`：只会多画，绝不会少画
    /// （多的部分会被 `BeginPaint` 的裁剪区挡住，不产生像素）。
    ///
    /// # 为什么整窗要退化成 `whole_window`
    ///
    /// `draw_frame` 在 `whole_window` 时会先铺一层整窗背景再各画各的带；
    /// 只置五个布尔虽然也能画全，但「整窗」这个事实在 `strip_count` /
    /// 统计 / 单测里应当只有一个表示。
    pub fn for_paint_rect(
        pending: Self,
        chrome: Option<&crate::chrome::ChromeRects>,
        client_w: i32,
        client_h: i32,
        status_h: i32,
        paint_rect: crate::chrome::Rect,
    ) -> Self {
        use crate::chrome::Rect;
        if paint_rect.is_empty() {
            // 没有失效区：保留调用方请求过的那一份（理论上它也该是空的）。
            return pending;
        }
        let client = Rect {
            left: 0,
            top: 0,
            right: client_w.max(1),
            bottom: client_h.max(1),
        };
        // 注意参数顺序：要问的是「失效矩形盖住了整个客户区」，
        // 不是「失效矩形落在客户区里」（后者恒真，会把每一帧都变成整窗）。
        if contains(paint_rect, client) {
            return Self::whole();
        }
        // classic（`chrome == None` 或 `chrome_h == 0`）没有三条 chrome 带，
        // 正文 / 状态栏退化成「整窗减状态栏」—— 与 `draw_frame` 同一口径。
        let fallback_status = Rect {
            left: 0,
            top: (client.bottom - status_h).max(0),
            right: client.right,
            bottom: client.bottom,
        };
        let fallback_body = Rect {
            left: 0,
            top: 0,
            right: client.right,
            bottom: fallback_status.top,
        };
        let (title, menu, toolbar, body, status) = match chrome {
            Some(c) if !c.is_classic() => (
                c.title,
                c.menu,
                c.toolbar,
                if c.body.is_empty() {
                    fallback_body
                } else {
                    c.body
                },
                if c.status.is_empty() {
                    fallback_status
                } else {
                    c.status
                },
            ),
            _ => (
                Rect::default(),
                Rect::default(),
                Rect::default(),
                fallback_body,
                fallback_status,
            ),
        };
        let mut dirty = pending;
        let mut hit = false;
        if overlaps(paint_rect, title) {
            dirty.chrome_title = true;
            hit = true;
        }
        if overlaps(paint_rect, menu) {
            dirty.chrome_menu = true;
            hit = true;
        }
        if overlaps(paint_rect, toolbar) {
            dirty.chrome_toolbar = true;
            hit = true;
        }
        if overlaps(paint_rect, body) {
            dirty.body = true;
            hit = true;
        }
        if overlaps(paint_rect, status) {
            dirty.status_bar = true;
            hit = true;
        }
        // 五条带按 `chrome::layout` 的不变量铺满客户区，所以「一处都不沾」在
        // 几何上不可能。真发生了（几何被改坏 / 极小窗口的夹紧）也**不能赌**：
        // 整窗重画是唯一不会留下旧像素的答案。
        if !hit {
            dirty.whole_window = true;
        }
        dirty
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

/// `outer` 是否把 `inner` 整个包住（用来判「这次失效区就是整窗」）。
fn contains(outer: crate::chrome::Rect, inner: crate::chrome::Rect) -> bool {
    outer.left <= inner.left
        && outer.top <= inner.top
        && outer.right >= inner.right
        && outer.bottom >= inner.bottom
}

/// 两个矩形是否相交（半开区间，空矩形不沾任何东西）。
fn overlaps(a: crate::chrome::Rect, b: crate::chrome::Rect) -> bool {
    !a.is_empty()
        && !b.is_empty()
        && a.left < b.right
        && b.left < a.right
        && a.top < b.bottom
        && b.top < a.bottom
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
    fn a_popup_marks_menu_toolbar_and_body() {
        // 弹出层从菜单栏下缘起画，会盖住工具栏与正文。少失效工具栏时，
        // 系统裁剪区会把弹出层最上面的项目切掉，看起来就像工具栏压住菜单。
        let d = DirtyRegion::menu_and_body();
        assert!(d.chrome_menu && d.chrome_toolbar && d.body);
        let (rs, n) = d.rects(&rects(), 1024, 640, 34);
        assert_eq!(n, 3, "菜单栏 + 工具栏 + 正文三条矩形");
        assert_eq!(rs[0], rects().menu);
        assert_eq!(rs[1], rects().toolbar);
        assert_eq!(rs[2], rects().body);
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

    // ══════════════════════════════════════════════════════════════════
    // 修复（最大化后残留旧画面）：`for_paint_rect`
    // ══════════════════════════════════════════════════════════════════

    /// 一个「整窗」的失效矩形（`BeginPaint` 在 `InvalidateRect(None)` 之后给的）。
    fn whole_rect(w: i32, h: i32) -> Rect {
        Rect {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        }
    }

    /// **本修复的核心断言（造红方式：把实现换回「只用 pending」）**。
    ///
    /// `pending` 只有标题行脏，而系统给的失效区是整窗 —— 场景就是
    /// 「`WM_SIZE` 刚 `InvalidateRect(None)`，一条 `WM_MOUSEMOVE` 把 pending
    /// 改成 `title_only` 并同步重绘」。旧实现只画标题行，`EndPaint` 却把整窗
    /// 失效区标记为已处理 → 其余四条带永远是旧窗口的像素。
    #[test]
    fn a_narrow_pending_never_shrinks_a_whole_window_paint_rect() {
        let d = DirtyRegion::for_paint_rect(
            DirtyRegion::title_only(),
            Some(&rects()),
            1024,
            640,
            34,
            whole_rect(1024, 640),
        );
        assert_eq!(d, DirtyRegion::whole(), "整窗失效必须整窗重画");
    }

    /// 整窗失效时，哪怕 `pending` 是空/窄的，也要铺满整窗背景。
    #[test]
    fn a_whole_client_paint_rect_is_whole_window() {
        let d = DirtyRegion::for_paint_rect(
            DirtyRegion::none(),
            Some(&rects()),
            1024,
            640,
            34,
            whole_rect(1024, 640),
        );
        assert!(d.whole_window);
        assert_eq!(d.strip_count(), 5);
    }

    /// 只失效标题行那一条时，不该顺手重画正文/状态栏（R5 的「只重绘脏矩形」）。
    #[test]
    fn a_title_band_paint_rect_repaints_only_the_title() {
        let d = DirtyRegion::for_paint_rect(
            DirtyRegion::none(),
            Some(&rects()),
            1024,
            640,
            34,
            rects().title,
        );
        assert!(d.chrome_title);
        assert!(!d.chrome_menu && !d.chrome_toolbar);
        assert!(!d.body && !d.status_bar);
        assert_eq!(d.strip_count(), 1);
    }

    /// 正文区的失效矩形只该重画正文那一条（滚动帧的常规情形）。
    #[test]
    fn a_body_paint_rect_repaints_only_the_body() {
        let d = DirtyRegion::for_paint_rect(
            DirtyRegion::none(),
            Some(&rects()),
            1024,
            640,
            34,
            rects().body,
        );
        assert!(d.body);
        assert!(!d.chrome_title && !d.chrome_menu && !d.chrome_toolbar);
        assert!(!d.status_bar);
    }

    /// `pending` 比失效区**宽**时不能被缩窄（宁可多画，不能少画）。
    #[test]
    fn a_wide_pending_is_never_narrowed() {
        let d = DirtyRegion::for_paint_rect(
            DirtyRegion::whole(),
            Some(&rects()),
            1024,
            640,
            34,
            rects().status,
        );
        assert_eq!(d, DirtyRegion::whole());
    }

    /// classic：没有 chrome 三带，正文 = 整窗减状态栏、状态栏 = 贴底那一条。
    #[test]
    fn classic_paint_rects_map_to_body_and_status() {
        let classic = crate::chrome::ChromeRects::default();
        let status = DirtyRegion::for_paint_rect(
            DirtyRegion::none(),
            Some(&classic),
            800,
            600,
            68,
            Rect {
                left: 0,
                top: 532,
                right: 800,
                bottom: 600,
            },
        );
        assert!(status.status_bar);
        assert!(!status.body, "状态栏那一条不该把正文也拖进来");
        let body = DirtyRegion::for_paint_rect(
            DirtyRegion::none(),
            Some(&classic),
            800,
            600,
            68,
            Rect {
                left: 0,
                top: 10,
                right: 800,
                bottom: 100,
            },
        );
        assert!(body.body);
        assert!(!body.status_bar);
    }

    /// 五条带必须铺满客户区 —— 否则「按失效矩形推带」会留下覆盖不到的缝。
    /// 这条不变量是 `for_paint_rect` 的兜底分支存在的前提，而兜底本身不该被走到。
    #[test]
    fn the_five_bands_tile_the_whole_client() {
        let r = rects();
        assert_eq!(r.title.top, 0);
        assert_eq!(r.menu.top, r.title.bottom);
        assert_eq!(r.toolbar.top, r.menu.bottom);
        assert_eq!(r.body.top, r.toolbar.bottom);
        assert_eq!(r.status.top, r.body.bottom);
        assert_eq!(r.status.bottom, 640);
        assert_eq!(
            r.title.height() + r.menu.height() + r.toolbar.height() + r.body.height(),
            640 - 34
        );
    }
}
