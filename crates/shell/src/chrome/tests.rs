//! `chrome` 的单测：三条不变量 + 命中归属。
//!
//! 全部**零 Win32**：输入是几个数字，输出是矩形与枚举。

use super::*;

/// `--chrome=modern` 批次 1 的默认形态（只有标题行）。
fn title_only(w: i32, h: i32, scale: f32) -> ChromeRects {
    layout(w, h, scale, ChromeRows::TITLE_ONLY, false, 34)
}

// ══════════════════════════════════════════════════════════════════════
// 不变量 1：带不重叠且顺序固定
// ══════════════════════════════════════════════════════════════════════

#[test]
fn bands_are_stacked_in_order_without_overlap() {
    let r = layout(1024, 640, 1.0, ChromeRows::ALL, false, 34);
    assert_eq!(r.title.top, 0, "标题行从客户区顶边开始");
    assert_eq!(r.title.bottom, r.menu.top, "菜单栏紧贴标题行下缘");
    assert_eq!(r.menu.bottom, r.toolbar.top, "工具栏紧贴菜单栏下缘");
    assert_eq!(r.toolbar.bottom, r.body.top, "正文紧贴工具栏下缘");
    assert_eq!(r.body.bottom, r.status.top, "状态栏紧贴正文下缘");
    assert_eq!(r.status.bottom, 640, "状态栏贴客户区底边");
    // 三条带的高度就是那三个常量。
    assert_eq!(r.title.height(), TITLE_H);
    assert_eq!(r.menu.height(), MENU_H);
    assert_eq!(r.toolbar.height(), TOOLBAR_H);
    assert_eq!(r.chrome_h, TITLE_H + MENU_H + TOOLBAR_H);
}

#[test]
fn every_band_spans_the_full_client_width() {
    let r = layout(1024, 640, 1.0, ChromeRows::ALL, false, 34);
    for (name, band) in [
        ("title", r.title),
        ("menu", r.menu),
        ("toolbar", r.toolbar),
        ("body", r.body),
        ("status", r.status),
    ] {
        assert_eq!(band.left, 0, "{name} 必须从 0 开始（整宽）");
        assert_eq!(band.right, 1024, "{name} 必须铺满客户区宽度");
    }
}

// ══════════════════════════════════════════════════════════════════════
// 不变量 2：高度守恒
// ══════════════════════════════════════════════════════════════════════

#[test]
fn heights_add_up_exactly_without_gaps() {
    // 三种形态 × 两种 DPI × 三种窗口尺寸 —— 一条都不能差 1 px。
    //
    // `status_h` 按生产路径的**缩放后**值传（`view::scaled_status_bar_height` 的口径），
    // 否则测的就是一个生产路径不会出现的组合。
    for rows in [ChromeRows::NONE, ChromeRows::TITLE_ONLY, ChromeRows::ALL] {
        for scale in [1.0f32, 2.0] {
            for (w, h) in [(1024, 640), (360, 200), (3840, 2160)] {
                let status_h = (34.0 * scale).round() as i32;
                let r = layout(w, h, scale, rows, false, status_h);
                assert_eq!(
                    r.chrome_h + r.body.height() + r.status.height(),
                    h,
                    "rows={rows:?} scale={scale} {w}x{h}：三段之和必须等于客户区高"
                );
            }
        }
    }
}

#[test]
fn a_disabled_band_has_zero_height_and_an_empty_rect() {
    let r = title_only(1024, 640, 1.0);
    assert_eq!(r.menu.height(), 0, "菜单栏没开 → 高 0");
    assert_eq!(r.toolbar.height(), 0, "工具栏没开 → 高 0");
    assert!(r.menu.is_empty());
    assert!(r.toolbar.is_empty());
    // 正文从标题行下缘开始（批次 1：chrome 只占 30 px）。
    assert_eq!(r.body.top, TITLE_H);
    assert_eq!(r.chrome_h, TITLE_H);
}

#[test]
fn classic_mode_has_no_chrome_at_all() {
    // `--chrome=classic`：三条带全关 → chrome_h == 0，正文从 0 开始。
    let r = layout(1024, 640, 1.0, ChromeRows::NONE, false, 34);
    assert!(r.is_classic(), "三条带全关时 chrome_h 必须是 0");
    assert_eq!(r.body.top, 0, "classic 下正文从客户区顶边开始（与今天一致）");
    assert!(r.title.is_empty(), "标题行不画时矩形必须为空");
}

// ══════════════════════════════════════════════════════════════════════
// 不变量 3：DPI 缩放
// ══════════════════════════════════════════════════════════════════════

#[test]
fn every_height_scales_with_dpi() {
    let a = layout(1024, 640, 1.0, ChromeRows::ALL, false, 34);
    let b = layout(2048, 1280, 2.0, ChromeRows::ALL, false, 68);
    assert_eq!(b.title.height(), a.title.height() * 2);
    assert_eq!(b.menu.height(), a.menu.height() * 2);
    assert_eq!(b.toolbar.height(), a.toolbar.height() * 2);
    assert_eq!(b.chrome_h, a.chrome_h * 2);
    assert_eq!(b.window_buttons[2].width(), a.window_buttons[2].width() * 2);
}

// ══════════════════════════════════════════════════════════════════════
// 标题行内部：窗口控件 / 溢出钮 / 标签区
// ══════════════════════════════════════════════════════════════════════

#[test]
fn the_close_button_is_flush_with_the_right_edge() {
    let r = title_only(1024, 640, 1.0);
    let [min, max, close] = r.window_buttons;
    assert_eq!(close.right, 1024, "关闭按钮必须贴客户区右缘");
    assert_eq!(close.width(), WINDOW_BUTTON_W);
    assert_eq!(max.right, close.left, "最大化紧贴关闭的左边");
    assert_eq!(min.right, max.left, "最小化紧贴最大化的左边");
    // 三个都不重叠（左闭右开）。
    assert!(!close.contains(close.right, close.top), "右缘属于客户区之外");
    assert!(close.contains(close.right - 1, close.top), "右缘前一列仍属于它");
}

#[test]
fn the_tabs_area_stops_before_the_window_buttons() {
    let r = title_only(1024, 640, 1.0);
    assert_eq!(r.tabs.left, TABS_MARGIN, "标签区从左边距开始");
    assert!(
        r.tabs.right <= r.window_buttons[0].left,
        "标签区必须停在三控件左侧（实际 {} vs {}）",
        r.tabs.right,
        r.window_buttons[0].left
    );
    assert_eq!(r.tabs.height(), TITLE_H, "标签区占满标题行高");
}

#[test]
fn the_overflow_button_sits_between_the_tabs_and_the_buttons() {
    let with = layout(400, 640, 1.0, ChromeRows::TITLE_ONLY, true, 34);
    let without = layout(400, 640, 1.0, ChromeRows::TITLE_ONLY, false, 34);
    let ov = with.overflow.expect("has_overflow=true 时必须有溢出钮");
    assert_eq!(ov.width(), OVERFLOW_W);
    assert_eq!(ov.right, with.window_buttons[0].left, "溢出钮紧贴最小化按钮");
    assert_eq!(ov.left, with.tabs.right + TABS_MARGIN, "标签区与溢出钮之间留边距");
    // 没有溢出时不画，且标签区更宽。
    assert!(without.overflow.is_none());
    assert!(
        without.tabs.width() > with.tabs.width(),
        "没有溢出钮时标签区应当更宽"
    );
}

#[test]
fn the_tabs_area_never_inverts_on_a_tiny_window() {
    // 极窄窗口：标签区不能变成「右缘在左缘左边」。
    for w in [1, 10, 50, 100, 200] {
        let r = layout(w, 300, 1.0, ChromeRows::TITLE_ONLY, true, 34);
        assert!(
            r.tabs.right >= r.tabs.left,
            "w={w}：标签区右缘 {} 不得小于左缘 {}",
            r.tabs.right,
            r.tabs.left
        );
    }
}

#[test]
fn a_window_shorter_than_the_chrome_still_keeps_body_and_status_sane() {
    // 客户区比 chrome + 状态栏还矮：正文可以是空的，但**不能有负数高度**。
    let r = layout(400, 40, 1.0, ChromeRows::ALL, false, 34);
    assert!(r.body.height() >= 0, "正文高度不得为负：{}", r.body.height());
    assert!(r.body.bottom >= r.body.top, "正文上下缘不得倒置");
    assert_eq!(r.status.bottom, 40, "状态栏仍贴底");
}

/// **极小窗口时 chrome 让位**：先砍工具栏，再砍菜单栏，最后才砍标题行。
///
/// # 为什么要有这一条
///
/// 200% DPI 下「三条带 168 + 状态栏 68」= 236 > 一个 200 px 高的客户区。
/// 如果不砍，`chrome_h + body + status != client_h` —— 而那是**高度守恒**这条
/// 不变量（`heights_add_up_exactly_without_gaps` 守着）。第一版正是这样红的：
/// 三段之和 202 vs 客户区 200。
///
/// # 砍的顺序为什么是这个
///
/// 极小窗口里用户最先能让步的是工具栏（它只是快捷方式），然后是菜单栏
/// （键盘全都能做），**最后**才是标题行 —— 没有标题行就拖不动窗口了。
#[test]
fn tiny_windows_shrink_the_chrome_from_the_bottom_up() {
    // 200% DPI：三条带想要 60+48+60 = 168，客户区 200、状态栏 68 → 预算只剩 132，
    // 要砍掉 36。按「从下往上」的顺序，这 36 全部落在工具栏上（它 60 高，砍完还剩 24）。
    let r = layout(400, 200, 2.0, ChromeRows::ALL, false, 68);
    assert_eq!(r.status.height(), 68, "状态栏优先，不能被砍");
    assert_eq!(r.chrome_h, 132, "chrome 必须正好用满预算（不是更少）");
    assert_eq!(r.toolbar.height(), 60 - 36, "先在工具栏上砍掉那 36");
    assert_eq!(r.menu.height(), 48, "菜单栏没被碰到");
    assert_eq!(r.title.height(), 60, "标题行没被碰到");

    // 再矮一点：工具栏砍光之后轮到菜单栏。
    // 预算 = 150 - 68 = 82；想要 168 → 砍 86。工具栏 60 全没，剩下 26 从菜单栏砍，
    // 于是菜单栏只剩 48 - 26 = 22，标题行（60）完好。
    let r2 = layout(400, 150, 2.0, ChromeRows::ALL, false, 68);
    assert_eq!(r2.chrome_h, 82, "预算 = 150 - 68");
    assert_eq!(r2.toolbar.height(), 0, "工具栏应当先被砍光");
    assert_eq!(r2.menu.height(), 22, "剩下的 26 从菜单栏砍");
    assert_eq!(r2.title.height(), 60, "标题行仍然完好");
    assert!(r2.title.height() > 0, "标题行必须留到最后（否则拖不动窗口）");

    // 客户区比状态栏还矮：chrome 全部让位。
    let tiny = layout(400, 30, 1.0, ChromeRows::ALL, false, 34);
    assert_eq!(tiny.chrome_h, 0, "客户区比状态栏还矮时 chrome 全部让位");
    assert_eq!(tiny.status.height(), 30, "状态栏吃满整个客户区");
}

// ══════════════════════════════════════════════════════════════════════
// 命中归属
// ══════════════════════════════════════════════════════════════════════

#[test]
fn clicking_the_three_buttons_hits_the_right_index() {
    let r = layout(1024, 640, 1.0, ChromeRows::ALL, false, 34);
    let names = ["最小化", "最大化", "关闭"];
    for (i, b) in r.window_buttons.iter().enumerate() {
        let cx = (b.left + b.right) / 2;
        let cy = (b.top + b.bottom) / 2;
        assert_eq!(hit(&r, cx, cy), Hit::WindowButton(i), "{} 的中点", names[i]);
    }
}

#[test]
fn clicking_the_tab_area_is_tabs_not_blank() {
    let r = title_only(1024, 640, 1.0);
    let cx = (r.tabs.left + r.tabs.right) / 2;
    let cy = (r.tabs.top + r.tabs.bottom) / 2;
    assert_eq!(hit(&r, cx, cy), Hit::Tabs);
}

#[test]
fn clicking_between_the_tabs_and_the_buttons_is_blank_not_the_body() {
    // 标签区右缘与三控件左缘之间那一段：不属于标签、也不该穿透到正文。
    // 那里正是 `tabs.right` 到 `window_buttons[0].left` 的**左边距**。
    let r = title_only(1024, 640, 1.0);
    let x = r.tabs.right + TABS_MARGIN / 2;
    assert_eq!(
        hit(&r, x, TITLE_H / 2),
        Hit::TitleBlank,
        "标题行里的空白应当是「拖动窗口」，不是正文"
    );
}

#[test]
fn clicking_the_menu_or_toolbar_blank_is_swallowed() {
    let r = layout(1024, 640, 1.0, ChromeRows::ALL, false, 34);
    let y_menu = (r.menu.top + r.menu.bottom) / 2;
    let y_tool = (r.toolbar.top + r.toolbar.bottom) / 2;
    assert_eq!(hit(&r, 500, y_menu), Hit::Menu, "菜单栏整条归菜单");
    // 工具栏右端是路径条。
    assert_eq!(hit(&r, 1000, y_tool), Hit::PathChip);
    // 工具栏中段（批次 4 之前没有按钮）—— 仍归工具栏，不是正文。
    assert_eq!(hit(&r, 200, y_tool), Hit::Toolbar);
}

#[test]
fn clicking_the_body_falls_through_to_none() {
    let r = layout(1024, 640, 1.0, ChromeRows::ALL, false, 34);
    assert_eq!(hit(&r, 500, r.body.top + 10), Hit::None);
    assert_eq!(hit(&r, 500, 600), Hit::None, "状态栏下方也算「不在 chrome 里」");
}

#[test]
fn classic_mode_never_hits_any_chrome_control() {
    // 最要紧的一条：classic 下**任何**坐标都不许命中 chrome —— 否则
    // 「一个看不见的控件吃掉了一次点击」。
    let r = layout(1024, 640, 1.0, ChromeRows::NONE, false, 34);
    for y in [0, 5, 20, 100, 639] {
        for x in [0, 5, 500, 1000, 1023] {
            assert_eq!(
                hit(&r, x, y),
                Hit::None,
                "classic 模式下 ({x},{y}) 不该命中任何 chrome 元素"
            );
        }
    }
}

// ══════════════════════════════════════════════════════════════════════
// 「这一点能不能拖动窗口」（`WM_NCHITTEST` → `HTCAPTION`）
// ══════════════════════════════════════════════════════════════════════

/// **批次 1c 的真 bug**：整条标题行都拖不动窗口。
///
/// # 造红方式
///
/// 把 [`drags_window`] 的 `Hit::Tabs` 那一支改回 `false`（批次 1b 的行为），
/// 本测试立刻红。当时的真窗口探针打出来的正是这个：
///
/// ```text
/// y=20…58（整条标题行）：x=10 → HTCAPTION，x=100…974 → HTCLIENT
/// ```
///
/// 标签区在单文档时铺满整条标题行，而 `Hit::Tabs` 一律 `HTCLIENT` ——
/// 于是用户抓哪儿都拖不动，只有左边 8 px 的边距能拖。
#[test]
fn the_empty_part_of_the_title_row_drags_the_window() {
    let r = title_only(1024, 640, 1.0);
    // 标签区中点：单文档时这里**没有标签**（布局是空的）→ 应当能拖。
    let cx = (r.tabs.left + r.tabs.right) / 2;
    let cy = (r.tabs.top + r.tabs.bottom) / 2;
    assert_eq!(hit(&r, cx, cy), Hit::Tabs, "（前提）命中仍然是 Tabs");
    assert!(
        drags_window(Hit::Tabs, false),
        "标签区里没有标签的地方必须能拖动窗口 —— 批次 1b 正是这里拖不动"
    );
    // 标题行右侧的空白（标签区右缘与三控件之间）本来就能拖。
    assert!(drags_window(Hit::TitleBlank, false));
    assert!(drags_window(Hit::TitleBlank, true), "on_tab 对 TitleBlank 无意义");
}

#[test]
fn a_real_tab_is_a_control_not_a_drag_handle() {
    // 真指着标签：点击要切文档，绝不能变成拖窗口。
    assert!(!drags_window(Hit::Tabs, true));
}

#[test]
fn buttons_and_chrome_bands_never_drag_the_window() {
    for h in [
        Hit::WindowButton(0),
        Hit::WindowButton(1),
        Hit::WindowButton(2),
        Hit::Overflow,
        Hit::Menu,
        Hit::Toolbar,
        Hit::PathChip,
        Hit::ChromeBlank,
        Hit::None,
    ] {
        // `on_tab` 两个取值都试：这些命中与标签无关，不该受它影响。
        assert!(!drags_window(h, false), "{h:?} 不该拖动窗口");
        assert!(!drags_window(h, true), "{h:?} 不该拖动窗口（on_tab=true）");
    }
}

/// classic 下 `nchittest` 根本不会问这个函数（一律交回 `DefWindowProcW`），
/// 但仍要钉住「chrome 关着时任何点都命不中 `TitleBlank`」—— 否则
/// 一个 `chrome_h == 0` 的窗口会有半屏像素「能拖」。这条是 `hit` 侧的守卫。
#[test]
fn classic_has_no_drag_handle_anywhere() {
    let r = layout(1024, 640, 1.0, ChromeRows::NONE, false, 34);
    let mut dragged = Vec::new();
    for y in [0, 5, 20, 40, 100] {
        for x in [0, 8, 500, 1000, 1023] {
            let h = hit(&r, x, y);
            if drags_window(h, false) {
                dragged.push((x, y, h));
            }
        }
    }
    assert!(
        dragged.is_empty(),
        "classic 模式不该有任何拖动区，却命中了：{dragged:?}"
    );
}
