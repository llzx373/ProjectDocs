//! **D01**：自绘垂直滚动条的纯几何。
//!
//! 滚动条覆盖在正文**右缘**（宽 14 逻辑像素），不改变正文排版宽度 —— 与
//! 「先有正文、后加 chrome」的既有坐标链保持一个来源。所有矩形都是客户区物理像素。

/// 滚动条宽度（96 DPI 逻辑像素）。
pub const WIDTH: i32 = 14;
/// thumb 最小高度（物理像素；窗口很矮时也要能抓住）。
pub const MIN_THUMB: i32 = 20;

/// 一个小矩形（左闭右开）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
    pub fn height(&self) -> i32 {
        (self.bottom - self.top).max(0)
    }
}

/// 一帧的滚动条几何。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub track: Rect,
    pub thumb: Rect,
}

/// 算一帧的滚动条；`total <= visible`（不需要滚）时返回 `None`。
///
/// **仅测试用**：生产路径一律走 [`layout_with_width`]（宽度来自设置
/// `scrollbar.width`）；保留这个缺省宽度的版本是为了让「既有几何」有一个
/// 不依赖设置的参照物（单测拿它与 `WIDTH` 对拍）。
#[cfg(test)]
pub fn layout(
    body_left: i32,
    body_top: i32,
    body_right: i32,
    body_bottom: i32,
    first: u64,
    visible: u64,
    total: u64,
) -> Option<Layout> {
    layout_with_width(
        body_left,
        body_top,
        body_right,
        body_bottom,
        first,
        visible,
        total,
        WIDTH,
    )
}

/// 同 [`layout`]，但显式给定竖直滚动条宽度（设置 `scrollbar.width`，8–24）。
///
/// # 为什么要一个带宽度参数的版本
///
/// 宽度决定了「轨道占正文右边多少像素」——绘制侧算出的 `track`/`thumb` 会经
/// `FrameStats` 缓存下来供点击命中使用，而命中的矩形必须就是用户看到的那个。
/// 于是宽度只能从**一处**来：缺省 `layout` 走常量，设置页改过的值走这个函数。
#[allow(clippy::too_many_arguments)]
pub fn layout_with_width(
    body_left: i32,
    body_top: i32,
    body_right: i32,
    body_bottom: i32,
    first: u64,
    visible: u64,
    total: u64,
    width: i32,
) -> Option<Layout> {
    let width = width.max(1);
    let track_h = (body_bottom - body_top).max(0);
    if track_h <= 0 || total <= visible || body_right - body_left <= width {
        return None;
    }
    let track = Rect {
        left: body_right - width,
        top: body_top,
        right: body_right,
        bottom: body_bottom,
    };
    let thumb_h = ((i64::from(track_h) * visible as i64) / total as i64)
        .clamp(i64::from(MIN_THUMB.min(track_h)), i64::from(track_h)) as i32;
    let max_first = total.saturating_sub(visible);
    let y = if max_first == 0 {
        0
    } else {
        ((i64::from(track_h - thumb_h) * first.min(max_first) as i64) / max_first as i64) as i32
    };
    let thumb = Rect {
        left: track.left + 2,
        top: track.top + y,
        right: track.right - 2,
        bottom: track.top + y + thumb_h,
    };
    Some(Layout { track, thumb })
}

/// 拖到 `y` 时应把视口顶行放到第几行。
pub fn line_at_y(layout: &Layout, y: i32, visible: u64, total: u64) -> u64 {
    let max_first = total.saturating_sub(visible);
    if max_first == 0 {
        return 0;
    }
    let usable = (layout.track.height() - layout.thumb.height()).max(1);
    let rel = (y - layout.track.top - layout.thumb.height() / 2)
        .max(0)
        .min(usable) as i64;
    ((rel * max_first as i64) / usable as i64) as u64
}

/// 水平滚动条高度（物理像素）。
pub const H_HEIGHT: i32 = 10;

/// **D02**：底部水平滚动条；`total <= visible` 时不画。
pub fn horizontal_layout(
    body_left: i32,
    body_right: i32,
    body_bottom: i32,
    first_col: u32,
    visible: u32,
    total: u32,
) -> Option<Layout> {
    let track_w = (body_right - body_left).max(0);
    if track_w <= 0 || total <= visible {
        return None;
    }
    let track = Rect {
        left: body_left,
        top: body_bottom - H_HEIGHT,
        right: body_right,
        bottom: body_bottom,
    };
    let thumb_w = ((i64::from(track_w) * i64::from(visible)) / i64::from(total))
        .clamp(i64::from(MIN_THUMB.min(track_w)), i64::from(track_w)) as i32;
    let max_first = total - visible;
    let x = if max_first == 0 {
        0
    } else {
        ((i64::from(track_w - thumb_w) * i64::from(first_col.min(max_first))) / i64::from(max_first))
            as i32
    };
    let thumb = Rect {
        left: track.left + x,
        top: track.top + 2,
        right: track.left + x + thumb_w,
        bottom: track.bottom - 2,
    };
    Some(Layout { track, thumb })
}

/// 水平拖动/点击的 x → 起始列。
pub fn column_at_x(layout: &Layout, x: i32, visible: u32, total: u32) -> u32 {
    let max_first = total.saturating_sub(visible);
    if max_first == 0 {
        return 0;
    }
    let usable = (layout.track.right - layout.track.left - layout.thumb.width()).max(1);
    let rel = (x - layout.track.left - layout.thumb.width() / 2)
        .max(0)
        .min(usable);
    ((i64::from(rel) * i64::from(max_first)) / i64::from(usable)) as u32
}

impl Rect {
    pub fn width(&self) -> i32 {
        (self.right - self.left).max(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_scrollbar_when_everything_fits() {
        assert!(layout(0, 0, 800, 600, 0, 26, 26).is_none());
        assert!(layout(0, 0, 12, 600, 0, 10, 100).is_none(), "太窄不画");
    }

    #[test]
    fn thumb_moves_from_top_to_bottom() {
        let l = layout(0, 0, 800, 600, 0, 26, 260).unwrap();
        assert_eq!(l.track, Rect { left: 786, top: 0, right: 800, bottom: 600 });
        assert_eq!(l.thumb.top, 0);
        assert_eq!(l.thumb.height(), 60, "600 * 26 / 260");
        let bottom = layout(0, 0, 800, 600, 234, 26, 260).unwrap();
        assert_eq!(
            bottom.thumb.bottom,
            600,
            "滚到底时 thumb 必须贴住轨道底"
        );
        assert_eq!(line_at_y(&bottom, 600, 26, 260), 234);
    }

    #[test]
    fn a_tiny_file_still_has_a_grabbable_thumb() {
        let l = layout(0, 0, 800, 600, 0, 1, 10_000).unwrap();
        assert!(l.thumb.height() >= MIN_THUMB);
        assert!(l.thumb.height() <= l.track.height());
    }

    /// **P2**：设置里的 `scrollbar.width`（8–24）直接改轨道宽度。
    #[test]
    fn the_track_width_follows_the_setting() {
        for width in [8, 14, 24] {
            let l = layout_with_width(0, 0, 800, 600, 0, 26, 260, width).unwrap();
            assert_eq!(
                l.track.width(),
                width,
                "轨道宽度必须等于设置值（{width}）"
            );
            assert_eq!(l.track.right, 800);
            assert_eq!(l.thumb.left, 800 - width + 2);
            assert_eq!(l.thumb.right, 800 - 2);
        }
        // 缺省 `layout` 与显式给 `WIDTH` 完全一致。
        assert_eq!(
            layout(0, 0, 800, 600, 0, 26, 260),
            layout_with_width(0, 0, 800, 600, 0, 26, 260, WIDTH)
        );
    }

    #[test]
    fn horizontal_thumb_moves_and_maps_back() {
        let l = horizontal_layout(0, 800, 600, 0, 80, 400).unwrap();
        assert_eq!(l.track.top, 590);
        assert_eq!(l.thumb.left, 0);
        let end = horizontal_layout(0, 800, 600, 320, 80, 400).unwrap();
        assert_eq!(end.thumb.right, 800, "滚到最右时贴住轨道右缘");
        assert_eq!(column_at_x(&end, 800, 80, 400), 320);
        assert!(horizontal_layout(0, 800, 600, 0, 80, 80).is_none());
    }
}
