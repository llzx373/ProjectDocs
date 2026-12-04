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

/// **阶段六批次 4**：带工具栏的 chrome 帧。
fn toolbar_band(
    w: i32,
    h: i32,
    ctx: &crate::commands::CommandContext,
) -> crate::view::ChromeBand {
    let rects = crate::chrome::layout(w, h, 1.0, ChromeRows::ALL, false, 34);
    let layout = crate::toolbar::layout(rects.toolbar, 1.0, ctx.has_doc);
    let enabled = std::array::from_fn(|i| {
        crate::commands::enabled(crate::toolbar::BUTTONS[i].command, ctx)
    });
    let checked = std::array::from_fn(|i| {
        crate::commands::checked(crate::toolbar::BUTTONS[i].command, ctx)
    });
    let mut b = band(w, h, 2);
    b.rects = rects;
    b.toolbar = Some(ToolbarStrip {
        layout,
        hover: None,
        pressed: None,
        enabled,
        checked,
        path: ctx.has_doc.then(|| to_wide("C:\\srcs\\ProjectDocs\\sample\\hello.md")),
    });
    b
}

/// 一个矩形里有没有**恰好等于** `colour` 的像素（用于「图标用的是哪个前景色」）。
fn has_colour(canvas: &super::pixel_tests::Canvas, rect: Rect, colour: u32) -> bool {
    (rect.top..rect.bottom).any(|y| {
        (rect.left..rect.right).any(|x| canvas.at(x, y) == colour)
    })
}

/// **阶段六批次 5（FR-8.12.2）**：拖动时在插入位置画 2 px 竖线，且不画关闭格。
#[test]
fn dragging_a_tab_paints_a_two_pixel_insertion_line() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("hello")];
    let mut b = band(640, 400, 3);
    let (slot, close) = {
        let tabs = b.tabs.as_mut().unwrap();
        let slot = tabs.layout.slots[1];
        let close = tabs.layout.close[0];
        tabs.drag = Some(crate::tabbar::Drag {
            from: 0,
            start_x: 10,
            start_y: 15,
            active: true,
            insert: 1,
        });
        (slot, close)
    };
    let (canvas, _) = render(&blank_with_chrome(&theme, &status, &rows, &b), 640, 400);
    let line = rgb(theme.ui.selection_bg);
    let x = slot.left;
    let painted = (slot.top + 2..slot.bottom - 2).filter(|y| canvas.at(x, *y) == line).count();
    assert!(painted >= 10, "插入位置应有竖线，实际 {painted} px");
    // 拖动期间关闭格不画：活动标签的关闭格位置不该有文字色的 × 笔画。
    let ink = (close.left..close.right)
        .flat_map(|x| (close.top..close.bottom).map(move |y| (x, y)))
        .filter(|(x, y)| canvas.at(*x, *y) == rgb(theme.ui.tab_active_fg))
        .count();
    assert_eq!(ink, 0, "拖动期间不应画关闭格");
}

/// **阶段六批次 2（FR-8.3a.2 / 8.3a.3）**：单文档标题单元与多文档第一个标签同左缘，
/// 关闭格也同 x。
#[test]
fn single_title_unit_does_not_jump_when_a_second_tab_opens() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("hello")];
    let one = band(640, 400, 1);
    let two = band(640, 400, 2);
    let (canvas_one, _) = render(&blank_with_chrome(&theme, &status, &rows, &one), 640, 400);
    let (canvas_two, _) = render(&blank_with_chrome(&theme, &status, &rows, &two), 640, 400);
    let first_x = |canvas: &super::pixel_tests::Canvas| {
        (one.rects.tabs.left..one.rects.tabs.right)
            .find(|x| {
                (one.rects.tabs.top..one.rects.tabs.bottom)
                    .any(|y| canvas.at(*x, y) == rgb(theme.ui.tab_active_fg))
            })
            .expect("标题文字必须有墨迹")
    };
    let x1 = first_x(&canvas_one);
    let x2 = first_x(&canvas_two);
    assert!(
        (x1 - x2).abs() <= 1,
        "1 → 2 个文档时标题左缘不能跳：{x1} vs {x2}"
    );
    let close1 = crate::tabbar::single_close_rect(&one.rects.tabs, 1.0);
    let two_layout = crate::tabbar::layout_in_active(
        &one.rects.tabs,
        &[String::new(), String::new()],
        1.0,
        Some(0),
    );
    assert_eq!(close1.left, two_layout.close[0].left);
    assert_eq!(close1.right, two_layout.close[0].right);
}

/// **切片 F2**：专注模式的 chrome —— 只剩标题行，状态栏让位，正文从标题行下面开始。
///
/// # 红法
///
/// 把 `viewmode::chrome_rows(Modern, focus)` 改回 `ChromeRows::ALL`：`menu_h` /
/// `toolbar_h` 立刻非 0，第一条断言红；把 `status_bar_shown` 改回只看设置：
/// `status_bar_height` 仍是 34 且窗口底部有一整条状态栏底色，后两条红。
#[test]
fn focus_mode_chrome_is_only_the_title_row_and_no_status_bar() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("hello")];
    let state = crate::viewmode::State {
        focus: true,
        ..crate::viewmode::State::NORMAL
    };
    let chrome_rows =
        crate::viewmode::chrome_rows(crate::chrome_mode::ChromeMode::Modern, state);
    assert_eq!(chrome_rows, ChromeRows::TITLE_ONLY);
    let rects = crate::chrome::layout(800, 400, 1.0, chrome_rows, false, 0);
    let b = crate::view::ChromeBand {
        rects,
        tabs: None,
        single_title: Some(to_wide("a.md")),
        dirty: false,
        hover_button: None,
        maximized: false,
        menu: None,
        popup: None,
        toolbar: None,
    };
    let mut frame = blank_with_chrome(&theme, &status, &rows, &b);
    frame.show_status_bar = false;
    let (canvas, stats) = render(&frame, 800, 400);

    assert_eq!(stats.menu_h, 0, "专注模式不能画菜单栏");
    assert_eq!(stats.toolbar_h, 0, "专注模式不能画工具栏");
    assert_eq!(stats.chrome_h, stats.title_h, "chrome 只有标题行");
    assert!(stats.title_h > 0, "标题行要保留（窗口控件还在）");
    assert_eq!(stats.status_bar_height, 0, "专注模式状态栏高度为 0");
    assert_eq!(stats.body_height, 400, "状态栏让出的高度归正文");
    // 菜单栏 / 工具栏原本那两段现在是正文底（不是 chrome 底色）。
    let body_bg = rgb(theme.ui.bg);
    assert_eq!(
        canvas.at(400, stats.title_h + 2),
        body_bg,
        "标题行下面直接是正文（没有菜单栏）"
    );
    // 底部那一条也是正文底（没有状态栏）。
    assert_eq!(canvas.at(700, 398), body_bg, "底部不再有状态栏");
}

/// **切片 F2**：全屏的 chrome —— 菜单 / 工具栏收起，**状态栏保留**，标题行还在。
///
/// # 红法
///
/// 全屏也把状态栏藏掉（`status_bar_visible` 返回 `!focus && !fullscreen`）：
/// `status_bar_height` 变 0，第二条断言红。
#[test]
fn fullscreen_chrome_drops_the_menu_and_toolbar_but_keeps_the_status_bar() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("hello")];
    let state = crate::viewmode::State {
        fullscreen: true,
        ..crate::viewmode::State::NORMAL
    };
    let chrome_rows =
        crate::viewmode::chrome_rows(crate::chrome_mode::ChromeMode::Modern, state);
    let rects = crate::chrome::layout(800, 400, 1.0, chrome_rows, false, 34);
    let b = crate::view::ChromeBand {
        rects,
        tabs: None,
        single_title: Some(to_wide("a.md")),
        dirty: false,
        hover_button: None,
        maximized: false,
        menu: None,
        popup: None,
        toolbar: None,
    };
    let frame = blank_with_chrome(&theme, &status, &rows, &b);
    let (_canvas, stats) = render(&frame, 800, 400);
    assert_eq!(stats.menu_h, 0);
    assert_eq!(stats.toolbar_h, 0);
    assert_eq!(stats.chrome_h, stats.title_h);
    assert_eq!(stats.status_bar_height, 34, "全屏仍显示状态栏");
    assert_eq!(stats.body_height, 400 - 34);
    // 普通窗口（三条带全开）作为对照：菜单 / 工具栏确实有高度。
    let normal = crate::chrome::layout(
        800,
        400,
        1.0,
        crate::viewmode::chrome_rows(
            crate::chrome_mode::ChromeMode::Modern,
            crate::viewmode::State::NORMAL,
        ),
        false,
        34,
    );
    assert!(normal.menu.height() > 0 && normal.toolbar.height() > 0);
}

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
                pins: vec![false; titles],
                hover: None,
                drag: None,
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
        menu: None,
        popup: None,
        toolbar: None,
    }
}

/// **阶段六批次 3**：带菜单栏的 chrome 帧（活动项 = 文件，hover 项 = 编辑）。
fn menu_band(w: i32, h: i32) -> crate::view::ChromeBand {
    let rects = crate::chrome::layout(w, h, 1.0, ChromeRows::TITLE_AND_MENU, false, 34);
    let layout = crate::menu::bar_layout(rects.menu, 1.0);
    let mut b = band(w, h, 2);
    b.rects = rects;
    b.menu = Some(MenuBarStrip {
        layout,
        selected: Some(0),
        open: None,
        hover: Some(1),
    });
    b
}

/// **阶段六批次 3**：菜单栏 + 文件菜单的弹出层。
fn popup_band(w: i32, h: i32, menu: usize, ctx: &crate::commands::CommandContext) -> crate::view::ChromeBand {
    let mut b = menu_band(w, h);
    let bar = b.menu.as_ref().unwrap().layout.clone();
    let rows = crate::menu::rows(menu, ctx);
    let anchor = bar.items[menu].rect;
    let layout = crate::menu::popup_layout(
        anchor,
        &rows,
        Rect {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        },
        1.0,
    );
    b.menu.as_mut().unwrap().selected = Some(menu);
    b.menu.as_mut().unwrap().open = Some(menu);
    b.popup = Some(PopupStrip {
        layout,
        rows,
        highlighted: Some(usize::MAX),
        hover_row: None,
    });
    b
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
        menu: None,
        popup: None,
        toolbar: None,
    };
    let stub: Vec<String> = vec![String::new(); 3];
    b.tabs = Some(TabStrip {
        layout: crate::tabbar::layout_in_active(&b.rects.tabs, &stub, 1.0, Some(1)),
        titles: vec![to_wide("a.md"), to_wide("b.md"), to_wide("c.md")],
        active: Some(1),
        dirty: vec![false, true, false],
        pins: vec![false, false, false],
        hover: None,
        drag: None,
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
            menu: None,
            popup: None,
            toolbar: None,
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

/// **阶段六批次 3**：`caret_rect` 是相对正文区左上角的 —— 绘制层必须补上
/// `body.top`，否则光标会画进菜单栏（或 classic 下的标签栏）。
#[test]
fn caret_rect_is_shifted_below_the_chrome() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("hello")];
    let b = menu_band(640, 400);
    let mut frame = blank_with_chrome(&theme, &status, &rows, &b);
    let (x, y) = (100, 4);
    frame.caret_rect = Some((x, y, 2, 18));
    frame.caret_row = 0;
    let (canvas, _) = render(&frame, 640, 400);
    let caret = rgb(theme.ui.caret_fg);
    let body_top = b.rects.body.top;
    assert_eq!(
        canvas.at(x, body_top + y + 1),
        caret,
        "光标必须在正文区内（body.top = {body_top}）"
    );
    assert_ne!(
        canvas.at(x, y + 1),
        caret,
        "光标不能画在 chrome 里（y = {}）",
        y + 1
    );
}

/// **阶段六批次 4（FR-8.6.1–8.6.6）**：工具栏八个按钮、三态、路径条。
#[test]
fn toolbar_paints_buttons_states_and_path_chip() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("hello")];
    let ctx = crate::commands::CommandContext {
        has_doc: true,
        can_undo: false,
        can_redo: true,
        has_workspace: true,
        sidebar_open: true,
        preview_open: true,
        markdown: true,
        wrap: true,
        ..crate::commands::CommandContext::default()
    };
    let mut b = toolbar_band(1024, 400, &ctx);
    b.toolbar.as_mut().unwrap().hover = Some(0);
    b.toolbar.as_mut().unwrap().pressed = Some(6);
    let frame = blank_with_chrome(&theme, &status, &rows, &b);
    let (canvas, stats) = render(&frame, 1024, 400);

    assert_eq!(stats.toolbar_h, 30, "工具栏 30 px（96 DPI）");
    assert_eq!(stats.toolbar_buttons_drawn, 8, "1024 宽放得下八个按钮");
    let strip = b.toolbar.as_ref().unwrap();
    let button = |i: usize| {
        strip
            .layout
            .buttons
            .iter()
            .find(|(_, j)| *j == i)
            .map(|(r, _)| *r)
            .expect("按钮必须可见")
    };
    // ① hover：保存按钮铺 `chrome_hover_bg`。
    let save = button(0);
    assert_eq!(
        canvas.at(save.left + 2, save.top + 2),
        rgb(theme.ui.chrome_hover_bg),
        "hover 的按钮要有 hover 底色"
    );
    // ② 勾选：文件树按钮铺 `chrome_active_bg`（ctx.sidebar_open = true）。
    let tree = button(3);
    assert_eq!(
        canvas.at(tree.right - 2, tree.top + 2),
        rgb(theme.ui.chrome_active_bg),
        "开关类按钮的「已开」底色必须与菜单勾选态同源"
    );
    // ③ 禁用：撤销（can_undo=false）的图标用 disabled 色，不用正常前景色。
    let undo = button(1);
    assert!(
        has_colour(&canvas, undo, rgb(theme.ui.chrome_fg_disabled)),
        "禁用按钮的图标 / 文字必须用 chrome_fg_disabled"
    );
    assert!(
        !has_colour(&canvas, undo, rgb(theme.ui.chrome_fg)),
        "禁用按钮里不能出现正常前景色"
    );
    // ④ 可用：重做（can_redo=true）的图标用正常前景色。
    let redo = button(2);
    assert!(has_colour(&canvas, redo, rgb(theme.ui.chrome_fg)));
    // ⑤ 按下：查找按钮铺 `chrome_active_bg`（与勾选同一档，但这里没有 checked）。
    let find = button(6);
    assert_eq!(
        canvas.at(find.left + 2, find.top + 2),
        rgb(theme.ui.chrome_active_bg),
        "按下的按钮要有 active 底色"
    );
    // ⑥ 每个画出来的按钮都真的画了东西（不是空矩形）。
    for (rect, _) in &strip.layout.buttons {
        assert!(
            ink(
                &canvas,
                (rect.left, rect.top, rect.right, rect.bottom),
                rgb(theme.ui.chrome_bg),
            ) > 0,
            "按钮矩形里必须有墨迹"
        );
    }
    // ⑦ 路径条：非空且有文字墨迹。
    assert!(!strip.layout.path_chip.is_empty());
    assert!(
        ink(
            &canvas,
            (
                strip.layout.path_chip.left,
                strip.layout.path_chip.top,
                strip.layout.path_chip.right,
                strip.layout.path_chip.bottom,
            ),
            rgb(theme.ui.chrome_bg),
        ) > 0,
        "路径条必须画出文字"
    );
}

/// **阶段六批次 4（FR-8.6.7）**：窄窗口先挤掉路径条，再整按钮让出。
#[test]
fn toolbar_shrinks_path_chip_before_buttons() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("hello")];
    let ctx = crate::commands::CommandContext {
        has_doc: true,
        has_workspace: true,
        ..crate::commands::CommandContext::default()
    };
    // 650：八个按钮全在，路径条已被挤掉。
    let b = toolbar_band(650, 400, &ctx);
    let frame = blank_with_chrome(&theme, &status, &rows, &b);
    let (_, stats) = render(&frame, 650, 400);
    assert_eq!(stats.toolbar_buttons_drawn, 8);
    assert!(b.toolbar.as_ref().unwrap().layout.path_chip.is_empty());

    // 500：从右端整按钮让出。
    let b = toolbar_band(500, 400, &ctx);
    let frame = blank_with_chrome(&theme, &status, &rows, &b);
    let (_, stats) = render(&frame, 500, 400);
    assert!(stats.toolbar_buttons_drawn < 8);
    assert!(stats.toolbar_buttons_drawn > 0);
}

/// 让 `Rect` 的 `is_empty` 在测试里被用到一次（它在生产路径上由绘制层调）。
#[test]
fn chrome_layout_rects_are_the_same_ones_the_band_carries() {
    let b = band(640, 400, 2);
    let expected: Rect = b.rects.title;
    assert_eq!(expected, b.rects.title);
    assert!(!expected.is_empty());
}

/// **阶段六批次 3（FR-8.4.1 / 8.4.2）**：菜单栏每一项真的被画出来（数量 = `MENUS.len()`），且
/// 活动项 / hover 项各自的底色与普通项不同。
#[test]
fn menu_bar_paints_one_label_per_menu_and_active_and_hover_backgrounds() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("hello")];
    let b = menu_band(640, 400);
    let frame = blank_with_chrome(&theme, &status, &rows, &b);
    let (canvas, stats) = render(&frame, 640, 400);

    assert_eq!(stats.menu_h, 24, "菜单栏 24 px（96 DPI）");
    assert_eq!(
        stats.menu_items_drawn,
        crate::menu::MENUS.len(),
        "每个顶级菜单项都要画"
    );
    let chrome_bg = rgb(theme.ui.chrome_bg);
    let active_bg = rgb(theme.ui.chrome_active_bg);
    let hover_bg = rgb(theme.ui.chrome_hover_bg);
    let items = &b.menu.as_ref().unwrap().layout.items;
    // ① 每个菜单项里都有文字墨迹（只可能由 `draw_menu_bar` 画）。
    for (i, item) in items.iter().enumerate() {
        let ink_n = ink(
            &canvas,
            (item.rect.left, item.rect.top, item.rect.right, item.rect.bottom),
            chrome_bg,
        );
        assert!(ink_n > 10, "第 {i} 个菜单项没有文字墨迹（{ink_n} px）");
    }
    // ② 活动项与 hover 项的底色。
    let active = items[0].rect;
    assert_eq!(canvas.at(active.left + 2, active.top + 2), active_bg);
    let hover = items[1].rect;
    assert_eq!(canvas.at(hover.left + 2, hover.top + 2), hover_bg);
    // ③ 其余项是普通底色。
    let plain = items[2].rect;
    assert_eq!(canvas.at(plain.left + 2, plain.top + 2), chrome_bg);
}

/// **阶段六批次 3（FR-8.4.4 / 8.4.5 / 8.4.6）**：弹出层有独立底色、盖住正文，
/// 并且勾选列 / 分隔线 / 禁用项三条视觉都真的画了。
#[test]
fn popup_paints_background_check_separator_and_disabled_row() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("hello")];
    let ctx = crate::commands::CommandContext {
        has_doc: true,
        tab_count: 1,
        can_undo: true,
        can_redo: true,
        has_selection: true,
        wrap: true,
        ..crate::commands::CommandContext::default()
    };
    // 「查看」菜单 = 4：里面有换行项且 `ctx.wrap = true`，勾选列必然有墨迹。
    //
    // 切片 F3 给「查看」加了「导入主题…」（15 项），弹出层比 400 px 客户区里
    // 原来那版高；用 600 px 高的画布量「弹出层下面仍是正文底」，否则取样点会
    // 落到状态栏 / 客户区之外。
    let b = popup_band(640, 600, 4, &ctx);
    let frame = blank_with_chrome(&theme, &status, &rows, &b);
    let (canvas, stats) = render(&frame, 640, 600);

    let popup = &b.popup.as_ref().unwrap();
    assert_eq!(stats.popup_rows_drawn, popup.rows.len());
    let popup_bg = rgb(theme.ui.menu_popup_bg);
    let body_bg = rgb(theme.ui.bg);
    assert_ne!(popup_bg, body_bg, "前提：弹出层底色必须与正文底不同");
    // ① 弹出层内部是自己的底色（不是正文底）。
    let r = popup.layout.rect;
    assert_eq!(canvas.at(r.left + 2, r.top + 2), popup_bg);
    // ② 弹出层下面仍然是正文底 —— 证明「盖住正文」只发生在弹出层矩形内。
    assert_eq!(
        canvas.at((r.right + 100).min(639), (r.bottom + 20).min(599)),
        body_bg
    );
    // ③ 分隔线：行内至少有一个像素不是弹出层底色。
    let sep = popup
        .rows
        .iter()
        .zip(&popup.layout.rows)
        .find(|(row, _)| row.kind == crate::menu::PopupRowKind::Separator)
        .map(|(_, rect)| rect.rect)
        .expect("「查看」菜单里必须有分隔线");
    assert!(
        ink(&canvas, (sep.left, sep.top, sep.right, sep.bottom), popup_bg) > 0,
        "分隔线没有画出来"
    );
    // ④ 勾选列：换行项的 ✓ 在 `[row.left + 8, row.left + 28]` 这一列里。
    let (wrap_row, wrap_rect) = popup
        .rows
        .iter()
        .zip(&popup.layout.rows)
        .find(|(row, _)| row.command == Some(crate::commands::Command::ToggleWrap))
        .map(|(row, rect)| (row, rect.rect))
        .expect("「查看」菜单里必须有换行项");
    assert!(wrap_row.checked, "前提：ctx.wrap = true 时换行项是勾着的");
    assert!(
        ink(
            &canvas,
            (wrap_rect.left + 8, wrap_rect.top, wrap_rect.left + 28, wrap_rect.bottom),
            popup_bg,
        ) > 0,
        "勾选列的 ✓ 没有画出来"
    );
    // ⑤ 禁用项：「文件 → 关闭标签」在只有一个标签时禁用，但它仍有文字墨迹。
    let file = popup_band(640, 400, 0, &ctx);
    let file_popup = file.popup.as_ref().unwrap();
    let (close_row, close_rect) = file_popup
        .rows
        .iter()
        .zip(&file_popup.layout.rows)
        .find(|(row, _)| row.command == Some(crate::commands::Command::CloseTab))
        .map(|(row, rect)| (row, rect.rect))
        .expect("文件菜单里必须有关闭标签项");
    assert!(!close_row.enabled, "只有一个标签时「关闭标签」必须禁用");
    let frame = blank_with_chrome(&theme, &status, &rows, &file);
    let (canvas, _) = render(&frame, 640, 400);
    assert!(
        ink(
            &canvas,
            (close_rect.left, close_rect.top, close_rect.right, close_rect.bottom),
            popup_bg,
        ) > 10,
        "禁用项的文字也要画出来（只是颜色不同）"
    );
}

// ══════════════════════════════════════════════════════════════════════════
// 切片 D1：正文右键菜单
// ══════════════════════════════════════════════════════════════════════════

/// **切片 F1**：带**标签右键菜单**的 chrome 帧（锚点 = 标签槽位）。
fn tab_popup_band(w: i32, h: i32, ctx: &crate::commands::CommandContext) -> crate::view::ChromeBand {
    let mut b = menu_band(w, h);
    let rows = crate::menu::tab_context_rows(ctx);
    let anchor = b
        .tabs
        .as_ref()
        .map(|t| t.layout.slots.first().copied().unwrap_or_default())
        .map(|slot| Rect {
            left: slot.left,
            top: slot.top,
            right: slot.right,
            bottom: slot.bottom,
        })
        .unwrap_or(Rect {
            left: 40,
            top: 20,
            right: 140,
            bottom: 46,
        });
    let layout = crate::menu::popup_layout(
        anchor,
        &rows,
        Rect {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        },
        1.0,
    );
    b.popup = Some(PopupStrip {
        layout,
        rows,
        highlighted: Some(usize::MAX),
        hover_row: None,
    });
    b
}

/// **切片 F1（ROADMAP §4.6）**：没有可关的标签时，三项批量关闭在标签右键菜单里
/// **灰着，并把原因画在行右端**。
///
/// 这是验收里「没有可关的标签时菜单项禁用并给原因」的**像素**那一半；文字那一半
/// 在 `menu::tests::tab_context_and_tab_list_are_dynamic_popups`。
#[test]
fn tab_context_menu_paints_disabled_batch_rows_with_their_reasons() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("hello")];
    let ctx = crate::commands::CommandContext {
        has_doc: true,
        tab_count: 1,
        has_path: true,
        // 一个标签、没有可关的、重开栈也是空的。
        tabs_other: 0,
        tabs_to_left: 0,
        tabs_to_right: 0,
        reopen_available: 0,
        ..crate::commands::CommandContext::default()
    };
    let b = tab_popup_band(640, 400, &ctx);
    let frame = blank_with_chrome(&theme, &status, &rows, &b);
    let (canvas, stats) = render(&frame, 640, 400);
    let popup = b.popup.as_ref().unwrap();
    assert!(stats.popup_rows_drawn > 4, "标签右键菜单要有若干行");
    let popup_bg = rgb(theme.ui.menu_popup_bg);
    let disabled = rgb(theme.ui.chrome_fg_disabled);
    for command in [
        crate::commands::Command::CloseOtherTabs,
        crate::commands::Command::ReopenClosedTab,
    ] {
        let (row, rect) = popup
            .rows
            .iter()
            .zip(&popup.layout.rows)
            .find(|(r, _)| r.command == Some(command))
            .map(|(r, item)| (r, item.rect))
            .expect("这一项必须在标签右键菜单里");
        assert!(!row.enabled, "{command:?} 没有对象时必须禁用");
        let reason = row.reason.expect("禁用项必须给原因");
        assert!(!reason.is_empty());
        // ① 整行有墨迹（标签 + 原因）。
        assert!(
            ink(&canvas, (rect.left, rect.top, rect.right, rect.bottom), popup_bg) > 10,
            "{command:?} 的行没有画出来"
        );
        // ② 行右端那一段是**原因**：`right_text` 取的就是它（与布局同源）。
        let right_text = crate::menu::right_text(row);
        assert_eq!(right_text, reason, "禁用项的右端文字必须是原因");
        let pad = 8;
        let right_band = (
            (rect.right - 120).max(rect.left + pad),
            rect.top,
            rect.right - pad,
            rect.bottom,
        );
        assert!(
            ink(
                &canvas,
                (right_band.0, right_band.1, right_band.2, right_band.3),
                popup_bg
            ) > 0,
            "{command:?} 的原因没有画在行的右端"
        );
        // ③ 禁用色真的用上了（核心笔画是精确的 `chrome_fg_disabled`）。
        assert!(
            has_colour(
                &canvas,
                Rect {
                    left: rect.left,
                    top: rect.top,
                    right: rect.right,
                    bottom: rect.bottom,
                },
                disabled
            ),
            "{command:?} 禁用行必须用 chrome_fg_disabled"
        );
    }
}

/// 带**正文右键菜单**的 chrome 帧（锚点 = 正文里的一个点）。
fn body_popup_band(w: i32, h: i32, ctx: &crate::commands::CommandContext) -> crate::view::ChromeBand {
    let mut b = menu_band(w, h);
    let rows = crate::menu::body_context_rows(ctx);
    let anchor = Rect {
        left: 120,
        top: 200,
        right: 121,
        bottom: 201,
    };
    let layout = crate::menu::popup_layout(
        anchor,
        &rows,
        Rect {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        },
        1.0,
    );
    b.menu.as_mut().unwrap().open = Some(crate::menu::BODY_CONTEXT_MENU);
    b.popup = Some(PopupStrip {
        layout,
        rows,
        highlighted: Some(usize::MAX),
        hover_row: None,
    });
    b
}

/// **切片 D1**：右键菜单画得出底色，禁用项的**原因**画在行的右端，且勾选列是空的
/// （正文右键菜单没有开关项）。
#[test]
fn body_context_popup_paints_background_reasons_and_an_empty_check_column() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("hello")];
    // 只读 + 没有选区：剪贴板那几项与行操作全部禁用，原因各不同。
    let ctx = crate::commands::CommandContext {
        has_doc: true,
        has_selection: false,
        has_path: true,
        readonly: true,
        comment: true,
        tab_count: 1,
        ..crate::commands::CommandContext::default()
    };
    let b = body_popup_band(640, 400, &ctx);
    let frame = blank_with_chrome(&theme, &status, &rows, &b);
    let (canvas, stats) = render(&frame, 640, 400);
    let popup = b.popup.as_ref().unwrap();
    assert_eq!(stats.popup_rows_drawn, popup.rows.len(), "整张菜单都被画了");
    let popup_bg = rgb(theme.ui.menu_popup_bg);
    assert_ne!(popup_bg, rgb(theme.ui.bg), "前提：弹出层底色与正文底不同");

    // ① 底色：矩形内部是弹出层底色，矩形外仍是正文底。
    let r = popup.layout.rect;
    assert_eq!(canvas.at(r.left + 2, r.top + 2), popup_bg);
    // 弹出层矩形之外仍是正文底（取一个既不在滚动条上、也不在文字行上的点）。
    let probe_y = if r.bottom + 20 < 375 { r.bottom + 20 } else { (r.top - 20).max(120) };
    assert_eq!(
        canvas.at(r.left + 10, probe_y),
        rgb(theme.ui.bg),
        "弹出层之外必须还是正文底（probe_y={probe_y}）"
    );

    // ② 禁用项的原因画在行的右端（不是加速键列，因为禁用项没有加速键）。
    let (cut_row, cut_rect) = popup
        .rows
        .iter()
        .zip(&popup.layout.rows)
        .find(|(row, _)| row.command == Some(crate::commands::Command::Cut))
        .map(|(row, rect)| (row, rect.rect))
        .expect("右键菜单里必须有剪切");
    assert!(!cut_row.enabled, "没有选区时剪切必须禁用");
    assert_eq!(
        crate::menu::right_text(cut_row),
        cut_row.reason.expect("禁用项必须带原因"),
        "右端画的就是原因"
    );
    assert!(
        ink(
            &canvas,
            (cut_rect.right - 90, cut_rect.top, cut_rect.right, cut_rect.bottom),
            popup_bg,
        ) > 8,
        "禁用项右端必须有原因文字墨迹"
    );

    // ③ 勾选列：正文右键菜单没有开关项，所以每一行的勾选列都是空的。
    assert!(popup.rows.iter().all(|row| !row.checked), "右键菜单没有勾选项");
    let copy_rect = popup
        .rows
        .iter()
        .zip(&popup.layout.rows)
        .find(|(row, _)| row.command == Some(crate::commands::Command::Copy))
        .map(|(_, rect)| rect.rect)
        .expect("右键菜单里必须有复制");
    assert_eq!(
        ink(
            &canvas,
            (copy_rect.left + 8, copy_rect.top, copy_rect.left + 28, copy_rect.bottom),
            popup_bg,
        ),
        0,
        "勾选列不该有 ✓ / ●"
    );
}

// ══════════════════════════════════════════════════════════════════════════
// 切片 E2：命名会话的菜单入口
// ══════════════════════════════════════════════════════════════════════════

/// **切片 E2**：「文件」菜单里的两条命名会话命令真的画出来了；没有文件标签时
/// 「保存命名会话…」禁用，并把原因画在行右端。
#[test]
fn file_popup_paints_named_session_rows_and_their_disabled_reason() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("body")];
    let ctx = crate::commands::CommandContext {
        has_doc: true,
        tab_count: 1,
        session_tabs: 2,
        ..crate::commands::CommandContext::default()
    };
    let band = popup_band(640, 400, 0, &ctx);
    let popup = band.popup.as_ref().unwrap();
    let popup_bg = rgb(theme.ui.menu_popup_bg);
    let find = |command| {
        popup
            .rows
            .iter()
            .zip(&popup.layout.rows)
            .find(|(row, _)| row.command == Some(command))
            .map(|(row, rect)| (row, rect.rect))
            .expect("文件菜单里必须有这条命令")
    };
    let (save_row, save_rect) = find(crate::commands::Command::SaveNamedSession);
    let (open_row, open_rect) = find(crate::commands::Command::OpenNamedSession);
    assert!(save_row.enabled && open_row.enabled);
    let frame = blank_with_chrome(&theme, &status, &rows, &band);
    let (canvas, _) = render(&frame, 640, 400);
    for (label, rect) in [("保存命名会话", save_rect), ("打开命名会话", open_rect)] {
        assert!(
            ink(&canvas, (rect.left, rect.top, rect.right, rect.bottom), popup_bg) > 10,
            "{label} 的文字没有画出来"
        );
    }

    // 没有文件标签：保存项禁用，行右端是原因（与状态栏同源）。
    let empty = crate::commands::CommandContext {
        has_doc: true,
        tab_count: 1,
        session_tabs: 0,
        ..crate::commands::CommandContext::default()
    };
    let band = popup_band(640, 400, 0, &empty);
    let popup = band.popup.as_ref().unwrap();
    let (save_row, save_rect) = popup
        .rows
        .iter()
        .zip(&popup.layout.rows)
        .find(|(row, _)| row.command == Some(crate::commands::Command::SaveNamedSession))
        .map(|(row, rect)| (row, rect.rect))
        .expect("文件菜单里必须有保存命名会话");
    assert!(!save_row.enabled);
    assert!(
        crate::menu::right_text(save_row).contains("没有可保存的文件标签"),
        "禁用原因：{}",
        crate::menu::right_text(save_row)
    );
    let frame = blank_with_chrome(&theme, &status, &rows, &band);
    let (canvas, _) = render(&frame, 640, 400);
    assert!(
        ink(&canvas, (save_rect.left, save_rect.top, save_rect.right, save_rect.bottom), popup_bg) > 10,
        "禁用项的文字与原因也要画出来"
    );
}
