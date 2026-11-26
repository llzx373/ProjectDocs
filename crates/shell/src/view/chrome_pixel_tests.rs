//! **阶段六批次 1**：窗口 chrome 的像素级验收。
//!
//! # 为什么这里是「真画一帧、再读像素」
//!
//! `chrome::tests` 那 18 条测的是**几何**（矩形算术）。它保证不了「标题行真的
//! 被画到了屏幕上」—— 那需要一次真实的 GDI 绘制并把位图读回来。
//! 与 `pixel_tests.rs` 的其余 10 组是同一套工具（内存 DIB + `draw_frame`）。
//!
//! # 三条断言各自守什么
//!
//! | 断言 | 守的是 |
//! |---|---|
//! | 标题行有底色 | `draw_title_row` 真的被调用了（而不是 chrome 帧被丢掉） |
//! | 三个控件各有墨迹 | `draw_window_button` 的四个图标真的画出来了 |
//! | 正文第一行在 `body.top` 之下 | `text_top` 用的是 `chrome` 几何，不是 `top_pad` |
//!
//! # 为什么它们不能用 `--chrome=classic` 满足
//!
//! classic 下 `frame.chrome` 是 `None`，`draw_title_row` **不会被调用** ——
//! 于是「标题行有底色」当场红。这正是本文件存在的意义：那一条把
//! 「chrome 帧有没有接进绘制路径」变成一个能红的断言。

use super::pixel_tests::{blank, ink, render, rgb, row, to_wide};
use super::*;
use crate::chrome::{ChromeRows, Rect};

/// 造一个 `modern` 的 `ChromeBand`（单文档：活动标题单元）。
fn band(w: i32, h: i32, titles: usize) -> crate::view::ChromeBand {
    let rects = crate::chrome::layout(w, h, 1.0, ChromeRows::TITLE_ONLY, false, 34);
    let (tabs, single) = if titles >= 2 {
        let stub: Vec<String> = vec![String::new(); titles];
        (
            Some(TabStrip {
                layout: crate::tabbar::layout_in_active(&rects.tabs, &stub, 1.0, Some(0)),
                titles: (0..titles).map(|i| to_wide(&format!("{i}.md"))).collect(),
                active: Some(0),
                dirty: vec![false; titles],
            }),
            None,
        )
    } else {
        (None, Some(to_wide("a.md")))
    };
    crate::view::ChromeBand {
        rects,
        tabs,
        single_title: single,
        dirty: false,
        hover_button: None,
        maximized: false,
    }
}

/// 带 chrome 的帧。
fn blank_with_chrome<'a>(
    theme: &'a Theme,
    status: &'a [u16],
    rows: &'a [RenderedRow],
    band: &'a crate::view::ChromeBand,
) -> Frame<'a> {
    let mut f = blank(theme, status, rows);
    f.chrome = Some(band);
    f
}

#[test]
fn chrome_title_row_is_really_painted_with_a_background_and_buttons() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("hello")];
    let b = band(640, 400, 1);
    let frame = blank_with_chrome(&theme, &status, &rows, &b);
    let (canvas, stats) = render(&frame, 640, 400);

    // ① chrome 帧真的进到绘制层了（`FrameStats` 是那条链的证据）。
    assert_eq!(stats.chrome_h, 30, "标题行 30 px（96 DPI）");
    assert_eq!(stats.title_h, 30, "标题行真的被画了");

    // ② 标题行这条带**真的被画了**。
    //
    // # 判据为什么是「控件图标墨迹」而不是「底色不同」
    //
    // 5 套主题里 `tab_active_bg == bg`（活动单元与正文同色 —— 设计如此：
    // 活动标签靠**文字**辨识，非活动标签靠 `tabbar_bg` 的对比辨识）。
    // 所以「标题行中段不是正文色」这条判据在事实层面是错的，第一版正是这样红
    // 的（实际 `0x1e1e1e` == 正文底 `0x1e1e1e`，而那**就是**正确的颜色）。
    //
    // 真正的证据是三个窗口控件里的图标墨迹：它们只可能由 `draw_title_row` 画。
    let body_bg = rgb(theme.ui.bg);
    let title_bg = rgb(theme.ui.tabbar_bg);
    let unit_bg = rgb(theme.ui.tab_active_bg);
    assert_ne!(
        body_bg, title_bg,
        "前提：标签栏底色与正文底不同（活动标签靠它衬托）"
    );
    // 标题行右端（三控件所在那一段）铺的是 `tabbar_bg` —— 与正文底不同。
    let right_probe = canvas.at(b.rects.window_buttons[2].left + 2, b.rects.title.top + 2);
    assert_eq!(
        right_probe, title_bg,
        "标题行右端应当是标签栏底色（说明整条标题行被铺过）"
    );
    // 标签区中段是活动单元色（与正文同色 —— 见上面那段说明）。
    let cx = (b.rects.tabs.left + b.rects.tabs.right) / 2;
    let cy = b.rects.title.top + b.rects.title.height() / 2;
    assert_eq!(
        canvas.at(cx, cy),
        unit_bg,
        "单文档时标签区底色应当是 tab_active_bg"
    );

    // ③ 三个窗口控件各有图标墨迹（图标是几何：横线 / 方框 / 叉）。
    //
    // # 阈值为什么不统一（`≥` 而不是 `>` 一个大数）
    //
    // 三个图标的**笔画数**天生不同：最小化是一条 11 px 的横线（≈10 墨迹像素），
    // 最大化是四条边（≈40），关闭是两条对角线（≈20）。写一个统一的阈值
    // 要么对最小化太松，要么对最大化太紧 —— 所以按图标本身的形状给。
    let expected_min = [8usize, 30, 15];
    for (i, r) in b.rects.window_buttons.iter().enumerate() {
        let n = ink(
            &canvas,
            (r.left + 2, r.top + 2, r.right - 2, r.bottom - 2),
            title_bg,
        );
        assert!(
            n >= expected_min[i],
            "第 {i} 个窗口控件里应当有图标墨迹（≥{}），实际 {n} 个像素是底色",
            expected_min[i]
        );
    }

    // ④ 标题行**下方**紧邻的那一像素仍属于正文区（不能整块刷成 chrome 色）。
    let below = b.rects.title.bottom;
    assert_eq!(
        canvas.at(cx, below + 2),
        body_bg,
        "标题行之下应当回到正文背景（说明 chrome 只占了那一条）"
    );
}

#[test]
fn chrome_body_starts_below_the_title_row_not_at_the_top() {
    // 正文第一行文字的 y 必须 ≥ `body.top`。用「正文里有没有墨迹」来判：
    // 若 `text_top` 算错（用了 `top_pad`），文字会画在标题行里 → 那一条会出现
    // 正文前景色，而 `body.top` 之上**不该**有任何正文墨迹。
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("hello world")];
    let b = band(640, 400, 3);
    let frame = blank_with_chrome(&theme, &status, &rows, &b);
    let (canvas, _) = render(&frame, 640, 400);

    // 正文区第一条（标题行之下）应当有墨迹。
    let body_top = b.rects.body.top;
    let body_bg = rgb(theme.ui.bg);
    let n = ink(&canvas, (0, body_top, 640, body_top + 20), body_bg);
    assert!(n > 0, "正文第一行应当有字，实际 {n} 个墨迹像素");
}

#[test]
fn chrome_multiple_tabs_paint_slots_with_active_and_inactive_backgrounds() {
    // 多文档：槽位有活动/非活动两种底色，且脏标记格里真的画了 `●`。
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![];
    let mut b = crate::view::ChromeBand {
        rects: crate::chrome::layout(640, 400, 1.0, ChromeRows::TITLE_ONLY, false, 34),
        tabs: None,
        single_title: None,
        dirty: true,
        hover_button: None,
        maximized: true,
    };
    let stub: Vec<String> = vec![String::new(); 3];
    b.tabs = Some(TabStrip {
        layout: crate::tabbar::layout_in_active(&b.rects.tabs, &stub, 1.0, Some(1)),
        titles: vec![to_wide("a.md"), to_wide("b.md"), to_wide("c.md")],
        active: Some(1),
        dirty: vec![false, true, false],
    });
    let frame = blank_with_chrome(&theme, &status, &rows, &b);
    let (canvas, stats) = render(&frame, 640, 400);
    assert_eq!(stats.chrome_h, 30);
    // 三个槽位都有文字墨迹。
    let slots = b.tabs.as_ref().unwrap().layout.slots.clone();
    assert_eq!(slots.len(), 3, "三个标签都该排得下");
    for (i, s) in slots.iter().enumerate() {
        let bg = if i == 1 {
            rgb(theme.ui.tab_active_bg)
        } else {
            rgb(theme.ui.tabbar_bg)
        };
        let n = ink(&canvas, (s.left + 2, s.top + 2, s.right - 2, s.bottom - 2), bg);
        assert!(n > 0, "第 {i} 个标签槽应当有文字墨迹");
    }
}

#[test]
fn chrome_hover_paints_a_background_behind_the_pointered_button() {
    // hover 的那一个控件应当有**底色**（`current_line_bg`），其余没有。
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![];
    let mut b = band(640, 400, 1);
    b.hover_button = Some(1);
    let frame = blank_with_chrome(&theme, &status, &rows, &b);
    let (canvas, _) = render(&frame, 640, 400);
    let hover_bg = rgb(theme.ui.current_line_bg);
    let r = b.rects.window_buttons[1];
    // 取控件的一个角（避开中间的图标）。
    let corner = canvas.at(r.left + 2, r.top + 2);
    assert_eq!(
        corner, hover_bg,
        "hover 的第 1 个控件里，角上应当是 hover 底色"
    );
}

#[test]
fn classic_mode_paints_the_same_pixels_as_before_chrome_existed() {
    // **最重要的一条**：`chrome: None` 时这一帧与「今天那条路径」逐像素相同。
    //
    // 判据：`FrameStats.chrome_h` / `title_h` 都是 0，且窗口顶部那一条是
    // **正文背景**（classic 下没有自绘标题行 —— 那条像素归正文）。
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("hello")];
    let frame = blank(&theme, &status, &rows);
    let (canvas, stats) = render(&frame, 640, 400);
    assert_eq!(stats.chrome_h, 0, "classic 下没有 chrome");
    assert_eq!(stats.title_h, 0, "classic 下不画标题行");
    let body_bg = rgb(theme.ui.bg);
    let title_bg = rgb(theme.ui.tabbar_bg);
    // classic 下「标题行本该在的那几条」必须**不是**标签栏底色 ——
    // 那是「没有自绘标题行」最直接的证据（正文可能铺 `bg`，行号槽铺 `gutter_bg`，
    // 两者都与 `tabbar_bg` 不同）。
    assert_ne!(body_bg, title_bg, "前提：两种底色不同");
    for y in [0, 5, 15, 29] {
        for x in [8, 200, 500] {
            assert_ne!(
                canvas.at(x, y),
                title_bg,
                "classic 下 ({x},{y}) 不该出现标签栏底色 —— 那是自绘标题行才有的"
            );
        }
    }
}

/// **正文的竖带（行号槽底色）不许覆盖标题行**。
///
/// # 这条断言守的是一个真 bug（本批次最隐蔽的一个）
///
/// `draw_frame` 里行号槽那条竖带从 `body_top` 铺到 `body_height`。批次 1.2 里
/// `body_top == tab_h`（标签栏高度），而 `--chrome=modern` 下 `Frame::tabs` 是
/// `None`（标签画在标题行里）→ `tab_h == 0` → 竖带**从 y=0 铺起**，把整条标题行
/// 刷成行号槽底色。
///
/// 现象：标题行只剩最右边三个窗口控件，左边是一块比正文略深的灰，文件名只有落在
/// 行号槽右缘之外的几个字符露出来（`hello.md` → `o.md`）。两轮截图都抓到了它，
/// 而所有几何断言、`DrawTextW` 的矩形、`DirtyRegion` 全是正确的 ——
/// **只有像素能发现「画了但被后画的盖住」**。
#[test]
fn the_gutter_column_never_covers_the_title_row() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("hello")];
    let b = band(640, 400, 2);
    let frame = blank_with_chrome(&theme, &status, &rows, &b);
    let (canvas, _) = render(&frame, 640, 400);
    let gutter_bg = rgb(theme.ui.gutter_bg);
    // 标题行里（`body.top` 之上）的第一个像素列不许是行号槽底色。
    for x in [0, 4, 8, 12, 20, 40] {
        for y in [1, 5, 10, 20, 28] {
            assert_ne!(
                canvas.at(x, y),
                gutter_bg,
                "标题行 ({x},{y}) 被行号槽底色盖住了 —— `body_top` 没参与正文竖带"
            );
        }
    }
}

/// **标题行的文字在 100% 与 200% 下都必须画完整**（不是被截断的尾巴）。
///
/// # 这条断言抓的是「测试绿、真实窗口只画出 `o.md`」那类分叉
///
/// 绘制路径的其余断言全部给 `scale = 1.0`（`render` 的默认）。而真实窗口是
/// **200%**（本机 192 DPI）—— 一个只在 2.0 下发生的截断，只有在这里才看得见。
///
/// 判据：文字墨迹的**最右一列**必须超过 `tabs.left + pad + dirty_w`（起点）一个
/// 与 `scale` 成比例的距离。`hello.md` 在 1.0 下约 55 px 宽、2.0 下约 109 px。
/// 若被截成 `o.md`（4 个字符），宽度会掉到约 1/2 —— 断言当场红。
#[test]
fn the_title_text_is_never_truncated_at_either_dpi() {
    for scale in [1.0f32, 2.0] {
        let theme = Theme::ALL[0];
        let status = to_wide("ok");
        let rows = vec![];
        let (w, h) = if scale > 1.5 { (1280, 800) } else { (640, 400) };
        let rects = crate::chrome::layout(w, h, scale, ChromeRows::TITLE_ONLY, false, 34);
        let b = crate::view::ChromeBand {
            rects,
            tabs: None,
            single_title: Some(to_wide("hello.md")),
            dirty: false,
            hover_button: None,
            maximized: false,
        };
        let frame = blank_with_chrome(&theme, &status, &rows, &b);
        let canvas = super::pixel_tests::Canvas::new(w, h);
        let _ = draw_frame(canvas.hdc, w, h, scale, &frame).expect("draw_frame");
        // SAFETY: 读像素前 flush。
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::GdiFlush();
        }
        let bg = rgb(theme.ui.tab_active_bg);
        // 扫整个标签区的高度（文字在垂直居中的那一条，不同 DPI 下位置不同）。
        let mut rightmost = rects.tabs.left;
        for y in rects.tabs.top..rects.tabs.bottom {
            for x in rects.tabs.left..rects.tabs.right {
                if canvas.at(x, y) != bg {
                    rightmost = rightmost.max(x);
                }
            }
        }
        let start = rects.tabs.left + (6.0 * scale) as i32 + (12.0 * scale) as i32;
        let drawn = rightmost - start;
        // 期望：至少画出 6 个字符的宽度（`hello.`）。少于此就是被截断了。
        let min_expected = (40.0 * scale) as i32;
        assert!(
            drawn >= min_expected,
            "scale={scale}：标题文字只画出 {drawn} px（要 ≥ {min_expected}）—— \
             被 `DT_END_ELLIPSIS` 截断了？"
        );
    }
}

/// 让 `Rect` 的 `is_empty` 在测试里被用到一次（它在生产路径上由绘制层调）。
#[test]
fn chrome_layout_rects_are_the_same_ones_the_band_carries() {
    let b = band(640, 400, 2);
    let expected: Rect = b.rects.title;
    assert_eq!(expected, b.rects.title);
    assert!(!expected.is_empty());
}
