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
pub fn layout(
    body_left: i32,
    body_top: i32,
    body_right: i32,
    body_bottom: i32,
    first: u64,
    visible: u64,
    total: u64,
) -> Option<Layout> {
    let track_h = (body_bottom - body_top).max(0);
    if track_h <= 0 || total <= visible || body_right - body_left <= WIDTH {
        return None;
    }
    let track = Rect {
        left: body_right - WIDTH,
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
}
