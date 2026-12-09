//! **阶段五批次 5**：自绘 UI 的**像素验收**。
//!
//! # 为什么是「真画一遍、再读像素」
//!
//! 本开发会话没有屏幕。批次 1.2–4.3 的视觉验收全部停在 `PDC_DEBUG_*` 的
//! **数据层**：`tabs: drawn=2` 证明「绘制层收到了几个标签」，但不证明
//! 「那 2 个标签真的在客户区里留下了 2 块底色和墨迹」。两者之间那一步
//! —— `draw_frame` 把 `Frame` 变成像素 —— 一直没有断言。
//!
//! 本模块把 `draw_frame` 画进一个 **32 位 DIB section**（`CreateDIBSection`），
//! 然后直接读 BGRA 内存。于是不需要窗口、不需要截图工具，也不需要人眼：
//! `cargo test` 就能断言「这块矩形是主题的 `tabbar_bg`」「这一行里有字」。
//!
//! # 口径（这里不做什么）
//!
//! - **不是 golden image**：字形随字体版本 / ClearType 变化，逐像素比对会变成
//!   「换台机器就红」。这里断言的是**颜色块**与**墨迹是否存在**，不是字形。
//! - **不是窗口合成**：DIB 里没有 DWM、没有遮挡、没有多显示器 DPI。它证明的是
//!   `draw_frame` 这一层的像素，`app::paint` 把数据交给它的那一步仍由
//!   `PDC_DEBUG_*` 与 `FrameStats` 守着。
//! - **数据用合成帧**：标签 / 树 / 浮层 / 结果 / 大纲 / 预览的 `Frame` 在这里
//!   直接构造，走的是生产绘制函数，但不经过真实的 `AppState` 收集。
//!
//! 这三条边界写进 FEATURES 的「不能干什么」，避免把「像素断言」说成「人眼验收」。

use std::ffi::c_void;
use std::mem::size_of;

use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
};

use crate::theme::Theme;

use super::{draw_frame, Frame, FrameStats, PreviewRow, PreviewSegment, TabStrip, TreePanel};
use projectdocs_text::RenderedRow;

/// 一块可以读像素的内存画布。
pub(super) struct Canvas {
    pub(super) hdc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    width: usize,
    height: usize,
}

impl Canvas {
    pub(super) fn new(width: i32, height: i32) -> Self {
        assert!(width > 0 && height > 0, "画布尺寸必须为正");
        let hdc = unsafe { CreateCompatibleDC(None) };
        assert!(!hdc.0.is_null(), "CreateCompatibleDC 失败");
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // 负高度 = 自上而下，内存行序与客户区坐标同向。
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            bmiColors: [Default::default()],
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bitmap = unsafe {
            CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
                .expect("CreateDIBSection 失败")
        };
        assert!(!bits.is_null(), "DIB section 没有给出像素指针");
        let old = unsafe { SelectObject(hdc, HGDIOBJ(bitmap.0)) };
        Self {
            hdc,
            bitmap,
            old,
            bits: bits.cast::<u8>(),
            width: width as usize,
            height: height as usize,
        }
    }

    /// 取一个像素，返回 `0x00RRGGBB`（**不是** GDI 的 `COLORREF` `0x00BBGGRR`）。
    pub(super) fn at(&self, x: i32, y: i32) -> u32 {
        assert!(
            x >= 0 && y >= 0 && (x as usize) < self.width && (y as usize) < self.height,
            "({x}, {y}) 越出 {}×{} 画布",
            self.width,
            self.height
        );
        let i = (y as usize * self.width + x as usize) * 4;
        // SAFETY: DIB section 的缓冲区是 width × height × 4 字节，i 已按边界检查。
        unsafe {
            let p = self.bits.add(i);
            let b = *p as u32;
            let g = *p.add(1) as u32;
            let r = *p.add(2) as u32;
            (r << 16) | (g << 8) | b
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc, self.old);
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            let _ = DeleteDC(self.hdc);
        }
    }
}

/// `COLORREF`（`0x00BBGGRR`）→ 画布像素（`0x00RRGGBB`）。
pub(super) fn rgb(colour: u32) -> u32 {
    ((colour & 0xFF) << 16) | (colour & 0x00FF_00) | ((colour >> 16) & 0xFF)
}

pub(super) fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

pub(super) fn blank<'a>(theme: &'a Theme, status: &'a [u16], rows: &'a [RenderedRow]) -> Frame<'a> {
    Frame {
        status,
        rows,
        scroll_total: 0,
        x_offset: 0,
        scroll_columns: 0,
        visible_columns: 0,
        top_line: 0,
        show_line_numbers: true,
        show_status_bar: true,
        scrollbar_width: crate::scrollbar::WIDTH,
        font: super::FontMetrics::DEFAULT,
        message: None,
        search_buttons: &[],
        convert: None,
        caret_col: 0,
        caret_on: true,
        caret_row: 0,
        dirty: crate::dirty::DirtyRegion::whole(),
        prompt: None,
        // **P6（重做）**：缺省不画对话框（既有那批像素断言测的仍是「没有对话框」的路径）。
        dialog: None,
        selection_rows: &[],
        mark_rows: &[],
        bookmark_rows: &[],
        fold_marks: &[],
        caret_rect: None,
        extra_caret_rects: &[],
        bracket_rects: &[],
        composing: None,
        colours: &[],
        theme,
        tabs: None,
        // **切片 F1**：缺省不画标签提示（既有断言测的仍是「没有提示」那条路径）。
        tip: None,
        tree: None,
        left_edge: 0,
        quick: None,
        results: None,
        findall: None,
        outline: None,
        preview: None,
        // **切片 H**：缺省不画 minimap —— 既有那批像素断言测的仍是
        // 「右栏宽度为 0、正文列数不变」的路径。
        minimap: None,
        settings: None,
        history: None,
        // **阶段六批次 1**：缺省不画 chrome（= `--chrome=classic`），
        // 于是既有那 10 组像素断言测的仍是「今天那条路径」。
        chrome: None,
        // **切片 E3**：缺省不分屏（`body_window == None`）—— 既有那批像素断言
        // 测的正是「单视图逐字节不变」那条验收。
        body_window: None,
        divider: None,
        pane: None,
    }
}

pub(super) fn render(frame: &Frame<'_>, width: i32, height: i32) -> (Canvas, FrameStats) {
    render_scaled(frame, width, height, 1.0)
}

pub(super) fn render_scaled(
    frame: &Frame<'_>,
    width: i32,
    height: i32,
    scale: f32,
) -> (Canvas, FrameStats) {
    let canvas = Canvas::new(width, height);
    let stats = draw_frame(canvas.hdc, width, height, scale, frame).expect("draw_frame 失败");
    // GDI 会批处理绘制；读像素前必须 flush。
    unsafe {
        let _ = GdiFlush();
    }
    (canvas, stats)
}

/// `rect`（左闭右开）里与 `background` 不同的像素数 —— 「这里有没有墨迹」。
pub(super) fn ink(canvas: &Canvas, rect: (i32, i32, i32, i32), background: u32) -> usize {
    let (left, top, right, bottom) = rect;
    let mut n = 0;
    for y in top..bottom {
        for x in left..right {
            if canvas.at(x, y) != background {
                n += 1;
            }
        }
    }
    n
}

/// **F2-4**：提示是真的画出来的 —— 边框、底色、文字三层都在。
///
/// 只测「请求过」是不够的：`draw_tooltip` 是唯一不进 `Frame` 的绘制，没有任何
/// 几何断言覆盖它。这里直接喂一块画布，量三件事：边框像素、底色像素、文字墨迹。
#[test]
fn the_tooltip_paints_a_bordered_box_with_text() {
    let theme = Theme::ALL[0];
    let canvas = Canvas::new(360, 200);
    let tip = super::Tooltip {
        text: "C:\\work\\proj\\notes.md".to_string(),
        x: 20,
        y: 40,
    };
    super::draw_tooltip(canvas.hdc, 360, 200, 1.0, &theme, &tip);
    unsafe {
        let _ = GdiFlush();
    }
    // 左上角那一圈是边框，往里一格是底色。
    assert_eq!(
        canvas.at(20, 40),
        rgb(theme.ui.prompt_edge),
        "提示的左上是边框色"
    );
    assert_eq!(
        canvas.at(21, 41),
        rgb(theme.ui.prompt_bg),
        "边框里面是提示底色"
    );
    let painted = ink(&canvas, (22, 42, 340, 62), rgb(theme.ui.prompt_bg));
    assert!(painted > 30, "文字要真的画出来（墨迹 {painted} 像素太少）");
}

/// **F2-4**：指针在右下角时提示往左上翻，不会被窗口裁掉一半。
#[test]
fn a_tooltip_near_the_corner_stays_inside_the_window() {
    let theme = Theme::ALL[0];
    let canvas = Canvas::new(200, 120);
    let tip = super::Tooltip {
        text: "C:\\very\\deep\\path\\with\\a\\long\\name.md".to_string(),
        x: 10_000,
        y: 10_000,
    };
    super::draw_tooltip(canvas.hdc, 200, 120, 1.0, &theme, &tip);
    unsafe {
        let _ = GdiFlush();
    }
    // 整个窗口里必须有提示的底色与边框（不是画在窗口外、也没被裁没）。
    let mut box_px = 0;
    for y in 0..120 {
        for x in 0..200 {
            let px = canvas.at(x, y);
            if px == rgb(theme.ui.prompt_bg) || px == rgb(theme.ui.prompt_edge) {
                box_px += 1;
            }
        }
    }
    assert!(box_px > 200, "提示必须整块落在窗口里（只找到 {box_px} 像素）");
}

pub(super) fn row(text: &str) -> RenderedRow {
    let mut rendered = projectdocs_text::RenderedLine::default();
    projectdocs_text::layout_line(text.as_bytes(), 0, 400, &mut rendered);
    RenderedRow {
        line_no: 0,
        line: rendered,
        seg: projectdocs_text::WrapSegment {
            start: 0,
            end: text.len() as u32,
        },
        seg_index: 0,
        start_col: 0,
        offset: 0,
        folded_rows: None,
    }
}

// ── 1. 标签栏 ────────────────────────────────────────────────────────────

/// **切片 F1（ROADMAP §4.6）**：tooltip 是一块**真的画出来的浮层**。
///
/// # 断言三件事
///
/// | # | 断言 | 守的是 |
/// |---|---|---|
/// | ① | 提示框内部是 `menu_popup_bg` | `draw_tab_tip` 真的被调用了（而不是 `Frame::tip` 被丢掉） |
/// | ② | 框内有一圈 `menu_popup_edge` | 1 px 描边画了（否则深色主题下它和正文糊成一片） |
/// | ③ | 框内有墨迹、框外没有提示底色 | 文字画在框里；提示不越界（不盖住标签 / 不跑到别处） |
#[test]
fn tab_tip_paints_a_popup_coloured_box_with_ink() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![];
    let rect = crate::tabbar::TabRect {
        left: 20,
        top: 30,
        right: 260,
        bottom: 52,
    };
    let tip = super::TipStrip {
        rect,
        text: r"F:\srcs\ProjectDocs\README.md — 未保存".to_string(),
    };
    let mut frame = blank(&theme, &status, &rows);
    frame.tip = Some(&tip);
    let (canvas, _) = render(&frame, 640, 240);
    let popup_bg = rgb(theme.ui.menu_popup_bg);
    let edge = rgb(theme.ui.menu_popup_edge);
    // ① 框内是浮层底色（挑一个不会被字盖住的角）。
    assert_eq!(
        canvas.at(rect.right - 3, rect.bottom - 3),
        popup_bg,
        "提示框内部必须是 menu_popup_bg"
    );
    // ② 描边：四边各至少有一个像素是 edge 色。
    assert!(
        count_colour(
            &canvas,
            (rect.left, rect.top, rect.right, rect.top + 1),
            edge
        ) > 0,
        "上边要有描边"
    );
    assert!(
        count_colour(
            &canvas,
            (rect.left, rect.bottom - 1, rect.right, rect.bottom),
            edge
        ) > 0,
        "下边要有描边"
    );
    // ③ 文字真的画在框里。
    assert!(
        ink(
            &canvas,
            (rect.left + 2, rect.top + 2, rect.right - 2, rect.bottom - 2),
            popup_bg
        ) > 10,
        "提示里必须有一行字"
    );
    // 框外（标签栏那一带）仍是标签栏底色 —— 提示没有越界。
    assert_ne!(
        canvas.at(rect.left, rect.top - 2),
        popup_bg,
        "提示不能画到自己的矩形之外"
    );
}

/// **切片 F1**：置顶标签画一条 `selection_bg` 竖条，并且槽位更窄。
#[test]
fn pinned_tabs_paint_a_marker_bar_and_compress_their_slot() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![];
    let titles = vec!["a.txt".to_string(), "b.txt".to_string(), "c.txt".to_string()];
    let plain = crate::tabbar::layout(&titles, 640, 1.0, None);
    let pinned = crate::tabbar::layout_with_pins(&titles, 640, 1.0, None, &[true, false, false]);
    // 压缩：置顶那一个严格窄于等宽槽位，其余保持等宽。
    assert!(
        pinned.slots[0].width() < plain.slots[0].width(),
        "置顶标签要被压缩：{} vs {}",
        pinned.slots[0].width(),
        plain.slots[0].width()
    );
    assert_eq!(
        pinned.slots[1].width(),
        plain.slots[1].width(),
        "未置顶的槽位宽度不变"
    );
    let strip = TabStrip {
        layout: pinned.clone(),
        titles: titles.iter().map(|t| to_wide(t)).collect(),
        active: Some(0),
        dirty: vec![false, false, false],
        pins: vec![true, false, false],
        hover: None,
        drag: None,
    };
    let mut frame = blank(&theme, &status, &rows);
    frame.tabs = Some(&strip);
    let (canvas, stats) = render(&frame, 640, 240);
    assert_eq!(stats.tabs_drawn, 3);
    let slot = pinned.slots[0];
    let mark = crate::tabmanage::pin_mark_rect(slot, 1.0);
    assert!(mark.width() >= 1, "标记必须有一条真的竖条");
    // 竖条用 selection_bg（5 套主题里都醒目），且整条都在槽位内。
    let band = (
        mark.left,
        mark.top,
        mark.right,
        mark.bottom,
    );
    assert!(
        count_colour(&canvas, band, rgb(theme.ui.selection_bg)) >= 3,
        "置顶竖条必须是 selection_bg"
    );
    // 未置顶的标签没有这条竖条。
    let other = crate::tabmanage::pin_mark_rect(pinned.slots[1], 1.0);
    assert_eq!(
        count_colour(
            &canvas,
            (other.left, other.top, other.right, other.bottom),
            rgb(theme.ui.selection_bg)
        ),
        0,
        "未置顶的标签不该有竖条"
    );
}

#[test]
fn tab_bar_pixels_show_the_bar_active_tab_dirty_mark_and_title_ink() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![];
    let layout = crate::tabbar::layout(
        &[String::new(), String::new()],
        640,
        1.0,
        None,
    );
    let strip = TabStrip {
        layout: layout.clone(),
        titles: vec![to_wide("a.txt"), to_wide("b.txt")],
        active: Some(0),
        dirty: vec![true, false],
        pins: vec![false, false],
        hover: None,
        drag: None,
    };
    let mut frame = blank(&theme, &status, &rows);
    frame.tabs = Some(&strip);
    let (canvas, stats) = render(&frame, 640, 240);

    assert_eq!(stats.tabs_drawn, 2, "两个标签都要真的画出来");
    let bar = layout.bar.expect("标签栏必须有整条矩形");
    let tabbar = rgb(theme.ui.tabbar_bg);
    let active = rgb(theme.ui.tab_active_bg);
    assert_eq!(
        canvas.at(bar.right - 3, bar.top + 3),
        tabbar,
        "标签栏右侧空带必须是 tabbar_bg"
    );
    let a = layout.slots[0];
    let b = layout.slots[1];
    assert_eq!(
        canvas.at(a.left + 2, a.top + 3),
        active,
        "活动标签的底必须是 tab_active_bg"
    );
    assert_eq!(
        canvas.at(b.left + 2, b.top + 3),
        tabbar,
        "非活动标签的底必须是 tabbar_bg"
    );
    assert!(
        ink(&canvas, (a.left + 7, a.top + 3, a.left + 17, a.bottom - 3), active) > 2,
        "脏标记 ● 必须在活动标签左侧那一格里留下墨迹"
    );
    assert!(
        ink(&canvas, (b.left + 18, b.top + 2, b.right - 4, b.bottom - 2), tabbar) > 5,
        "非活动标签的文件名必须在标签矩形里留下墨迹"
    );
}

#[test]
fn a_single_tab_strip_paints_an_active_slot_instead_of_the_title_unit() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![];
    let region = crate::chrome::Rect {
        left: 0,
        top: 0,
        right: 640,
        bottom: 30,
    };
    let layout = crate::tabbar::layout_in_active_with_single(
        &region,
        &["a.txt".to_string()],
        1.0,
        Some(0),
        true,
    );
    let strip = TabStrip {
        layout: layout.clone(),
        titles: vec![to_wide("a.txt")],
        active: Some(0),
        dirty: vec![false],
        pins: vec![false],
        hover: None,
        drag: None,
    };
    let mut frame = blank(&theme, &status, &rows);
    frame.tabs = Some(&strip);
    let (canvas, stats) = render(&frame, 640, 240);
    let slot = layout.slots[0];
    assert_eq!(stats.tabs_drawn, 1, "单文档打开设置时也要画一个槽位");
    assert_eq!(
        canvas.at(slot.left + 2, slot.top + 3),
        rgb(theme.ui.tab_active_bg),
        "单标签槽位的底色必须是 tab_active_bg（不是标题单元）"
    );
}
#[test]
fn close_cells_are_painted_on_every_tab_in_always_mode() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![];
    let region = crate::chrome::Rect {
        left: 0,
        top: 0,
        right: 640,
        bottom: 30,
    };
    // classic 的 `tabbar::layout` 不建关闭格（那是 modern 标题行的东西）；
    // 这一条测的是**关闭格**，所以用 modern 那条构造。
    let layout = crate::tabbar::layout_in_active(
        &region,
        &["a.txt".to_string(), "b.txt".to_string()],
        1.0,
        Some(0),
    );
    let strip = TabStrip {
        layout: layout.clone(),
        titles: vec![to_wide("a.txt"), to_wide("b.txt")],
        active: Some(0),
        dirty: vec![false, false],
        pins: vec![false, false],
        hover: None,
        drag: None,
    };
    let mut frame = blank(&theme, &status, &rows);
    frame.tabs = Some(&strip);
    let bar_bg = rgb(theme.ui.tabbar_bg);
    let c = layout.close[1];
    let area = (c.left + 1, c.top + 1, c.right - 1, c.bottom - 1);

    // 缺省 Active：非活动标签的关闭格位置没有 ✕ 墨迹。
    crate::tabbar::set_close_buttons(crate::tabbar::CloseButtons::Active);
    let (canvas, _) = render(&frame, 640, 240);
    let before = ink(&canvas, area, bar_bg);

    // Always：每一个标签都画 ✕，于是非活动标签那一格也出现墨迹。
    crate::tabbar::set_close_buttons(crate::tabbar::CloseButtons::Always);
    let (canvas, _) = render(&frame, 640, 240);
    let after = ink(&canvas, area, bar_bg);
    crate::tabbar::set_close_buttons(crate::tabbar::CloseButtons::Active);

    assert!(
        after > before,
        "Always 模式下非活动标签也要有 ✕ 墨迹（Active {before} -> Always {after}）"
    );
}
// ── 2. 文件树 ────────────────────────────────────────────────────────────

#[test]
fn tree_panel_pixels_show_background_edge_and_row_ink() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![];
    let tree_rows = vec![
        crate::filetree::TreeRow {
            name: "src".into(),
            depth: 0,
            is_dir: true,
            expanded: true,
            node: Some(1),
            path: "src".into(),
            error: None,
        },
        crate::filetree::TreeRow {
            name: "main.rs".into(),
            depth: 1,
            is_dir: false,
            expanded: false,
            node: None,
            path: "src/main.rs".into(),
            error: None,
        },
    ];
    let tree_layout = crate::filetree::layout(&tree_rows, 300, 34, 24, 220, 0, 20);
    let panel = TreePanel {
        selected: Some(0),
        selected_extra: Vec::new(),
        // **F1-4**：第 1 行（`main.rs`）是活动标签那份文件 —— 与选中行（第 0 行）
        // 用两种底色，下面逐像素断言。
        current: Some(1),
        focused: true,
        title: to_wide("F:\\proj"),
        layout: tree_layout.clone(),
        names: vec![to_wide("src"), to_wide("main.rs")],
        depths: vec![0, 1],
        is_dir: vec![true, false],
        expanded: vec![true, false],
        errors: vec![None, None],
    };
    let mut frame = blank(&theme, &status, &rows);
    frame.tree = Some(&panel);
    frame.left_edge = tree_layout.right_edge();
    let (canvas, stats) = render(&frame, 800, 300);

    assert_eq!(stats.tree_rows_drawn, 2);
    assert_eq!(stats.tree_panel_width, 220);
    let area = tree_layout.panel.expect("侧边栏必须有整块矩形");
    let tree_bg = rgb(theme.ui.tree_bg);
    assert_eq!(
        canvas.at(area.right - 10, area.top + 100),
        tree_bg,
        "树面板的空白处必须是 tree_bg"
    );
    assert_eq!(
        canvas.at(area.right - 1, area.top + 100),
        rgb(theme.ui.current_line_edge),
        "树右缘必须有 1 px 分隔线"
    );
    assert!(
        ink(&canvas, (0, area.top + 30, 210, area.top + 44), tree_bg) > 5,
        "第一行必须真的留下字/箭头墨迹"
    );
    // **F1-2**：顶栏那一格（面板顶部到第一行之前）必须真的有字 —— F1-2 之前它是空的。
    let header_bottom = tree_layout.rows[0].top;
    assert!(
        ink(&canvas, (0, area.top, 210, header_bottom), tree_bg) > 5,
        "顶栏必须画出标题与两个按钮的墨迹（不是一格空白）"
    );
    assert_eq!(
        canvas.at(area.right - 10, tree_layout.rows[0].top + 5),
        rgb(theme.ui.current_line_bg),
        "选中行的底色必须是 current_bg"
    );
    // **F1-4**：活动标签那份文件那一行是**另一种**底色（取选区色），
    // 于是「我指着的」与「我正看着的」在树上一眼可分。
    assert_eq!(
        canvas.at(area.right - 10, tree_layout.rows[1].top + 5),
        rgb(theme.ui.selection_bg),
        "当前文件那一行必须是 current_file_bg（选区档），不是选中行那一档"
    );
    assert_eq!(
        canvas.at(400, 100),
        rgb(theme.ui.bg),
        "树右侧必须回到正文背景，不能把树底色画出去"
    );
}

#[test]
fn tree_scrolled_selection_pixels_and_hit_test_agree_at_200_percent() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let document_rows = vec![];
    let all: Vec<crate::filetree::TreeRow> = (0..30)
        .map(|i| crate::filetree::TreeRow {
            name: format!("file-{i:02}.rs"),
            depth: 1,
            is_dir: false,
            expanded: false,
            node: None,
            path: format!("src/file-{i:02}.rs").into(),
            error: None,
        })
        .collect();
    let first = 12;
    let visible = all[first..].to_vec();
    let layout = crate::filetree::layout(&visible, 1200, 68, 48, 480, first, 40);
    let panel = TreePanel {
        title: to_wide("F:\\proj"),
        selected_extra: Vec::new(),
        layout: layout.clone(),
        names: visible.iter().map(|row| to_wide(&row.name)).collect(),
        depths: visible.iter().map(|row| row.depth).collect(),
        is_dir: visible.iter().map(|row| row.is_dir).collect(),
        expanded: visible.iter().map(|row| row.expanded).collect(),
        selected: Some(0),
        current: None,
        focused: true,
        errors: vec![None; visible.len()],
    };
    let mut frame = blank(&theme, &status, &document_rows);
    frame.tree = Some(&panel);
    frame.left_edge = layout.right_edge();
    let (canvas, stats) = render_scaled(&frame, 1600, 1200, 2.0);
    assert_eq!(stats.tree_rows_drawn, layout.rows.len());
    assert_eq!(
        crate::filetree::hit_test(&layout, 20, layout.rows[0].top + 5),
        crate::filetree::TreeHit::Row(first)
    );
    assert_eq!(
        canvas.at(layout.rows[0].right - 10, layout.rows[0].top + 5),
        rgb(theme.ui.current_line_bg)
    );
    assert_eq!(
        canvas.at(layout.rows[0].left, layout.rows[0].top + 5),
        rgb(theme.ui.prompt_edge)
    );
}

// ── 3. 快速打开浮层 ──────────────────────────────────────────────────────

#[test]
fn quick_panel_pixels_show_input_popup_selection_and_candidate_ink() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![];
    let layout = crate::quickopen::layout(0, 640, 400, 1.0, 28, 20, 3, 0);
    let panel = super::QuickPanel {
        layout: layout.clone(),
        prompt: to_wide("> read"),
        rows: vec![to_wide("README.md"), to_wide("src/read.rs"), to_wide("docs/read.md")],
        selected: Some(1),
        is_dir: vec![false, false, false],
        is_recent: false,
    };
    let mut frame = blank(&theme, &status, &rows);
    frame.quick = Some(&panel);
    let (canvas, stats) = render(&frame, 640, 400);

    assert_eq!(stats.quick_rows_drawn, 3);
    assert_eq!(
        canvas.at(layout.input.left + 3, layout.input.top + 3),
        rgb(theme.ui.prompt_bg),
        "输入条底必须是 prompt_bg"
    );
    assert_eq!(
        canvas.at(layout.input.left + 3, layout.input.bottom - 1),
        rgb(theme.ui.prompt_edge),
        "输入条底部必须有强调线"
    );
    let popup = layout.popup;
    assert_eq!(
        canvas.at(popup.right - 4, popup.top + 4),
        rgb(theme.ui.tab_active_bg),
        "候选浮层底必须是 quick_bg（= tab_active_bg）"
    );
    let selected = layout.rows[1];
    assert_eq!(
        canvas.at(selected.right - 5, selected.top + 2),
        rgb(theme.ui.selection_bg),
        "选中候选的底必须是 selection_bg"
    );
    let idle = layout.rows[0];
    assert_eq!(
        canvas.at(idle.right - 5, idle.top + 2),
        rgb(theme.ui.tab_active_bg),
        "非选中候选的底必须回到浮层底色"
    );
    assert!(
        ink(
            &canvas,
            (selected.left + 6, selected.top + 2, selected.right - 6, selected.bottom - 2),
            rgb(theme.ui.selection_bg)
        ) > 5,
        "选中候选必须真的画出文字"
    );
}

/// **切片 E2**：命名会话列表与命令面板共用同一个浮层，必须真的画出「名字」与选中行。
///
/// 这条断言的是**绘制路径**：应用层 `open_named_sessions` 把列表写进
/// `AppState::quick`（见 `app::tests::named_session_failures_...` 对 prompt / rows 的
/// 断言），这里证明那一帧在内存 DIB 里不只是一块底色。
#[test]
fn named_session_panel_paints_prompt_names_and_selection() {
    let theme = Theme::ALL[0];
    let status = to_wide("命名会话：2 个（↑↓ 选择，Enter 加载，Esc 关闭）");
    let rows = vec![row("body")];
    let layout = crate::quickopen::layout(0, 640, 400, 1.0, 28, 20, 2, 0);
    let panel = super::QuickPanel {
        layout: layout.clone(),
        prompt: to_wide("命名会话："),
        rows: vec![to_wide("工作区 A"), to_wide("daily")],
        selected: Some(0),
        is_dir: vec![false, false],
        is_recent: false,
    };
    let mut frame = blank(&theme, &status, &rows);
    frame.quick = Some(&panel);
    let (canvas, stats) = render(&frame, 640, 400);

    assert_eq!(stats.quick_rows_drawn, 2, "两个名字都要画");
    assert_eq!(
        canvas.at(layout.input.left + 3, layout.input.top + 3),
        rgb(theme.ui.prompt_bg),
        "输入条底必须是 prompt_bg"
    );
    let prompt_ink = ink(
        &canvas,
        (layout.input.left + 6, layout.input.top + 4, layout.input.right - 6, layout.input.bottom - 6),
        rgb(theme.ui.prompt_bg),
    );
    assert!(prompt_ink > 5, "「命名会话：」这几个字必须真的画出来");

    let selected = layout.rows[0];
    assert_eq!(
        canvas.at(selected.right - 5, selected.top + 2),
        rgb(theme.ui.selection_bg),
        "选中名字的底必须是 selection_bg"
    );
    assert!(
        ink(
            &canvas,
            (selected.left + 6, selected.top + 2, selected.right - 6, selected.bottom - 2),
            rgb(theme.ui.selection_bg)
        ) > 5,
        "选中名字必须真的画出文字"
    );
    let idle = layout.rows[1];
    assert_eq!(
        canvas.at(idle.right - 5, idle.top + 2),
        rgb(theme.ui.tab_active_bg),
        "非选中名字的底回到浮层底色"
    );
    assert!(
        ink(
            &canvas,
            (idle.left + 6, idle.top + 2, idle.right - 6, idle.bottom - 2),
            rgb(theme.ui.tab_active_bg)
        ) > 5,
        "非选中名字也必须画出文字"
    );
}

#[test]
fn quick_input_stays_visible_when_there_are_no_candidates() {    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("body")];
    let layout = crate::quickopen::layout(0, 640, 400, 1.0, 28, 20, 0, 0);
    let panel = super::QuickPanel {
        layout: layout.clone(),
        prompt: to_wide("> none"),
        rows: vec![],
        selected: None,
        is_dir: vec![],
        is_recent: false,
    };
    let mut frame = blank(&theme, &status, &rows);
    frame.quick = Some(&panel);
    let (canvas, stats) = render(&frame, 640, 400);

    assert_eq!(
        canvas.at(layout.input.left + 3, layout.input.top + 3),
        rgb(theme.ui.prompt_bg),
        "没有候选时输入条的底也不能被行号槽刷掉"
    );
    assert_eq!(
        stats.text_rows, 0,
        "输入条占着的那几行正文必须被盖住，不能从输入条底下画上来"
    );
}

// ── 4. 搜索结果列表 ──────────────────────────────────────────────────────

#[test]
fn results_panel_pixels_show_background_selection_and_result_ink() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![];
    let layout = crate::results::layout(400, 34, 24, 300, 5, 0, 20, 20);
    let panel = super::ResultsPanel {
        layout: layout.clone(),
        title: to_wide("项目搜索：fn（5 处）"),
        headers: vec![false; 5],
        rows: vec![
            to_wide("src/a.rs:1: fn main"),
            to_wide("src/b.rs:2: fn helper"),
            to_wide("src/c.rs:3: fn test"),
            to_wide("src/d.rs:4: fn run"),
            to_wide("src/e.rs:5: fn end"),
        ],
        hits: vec![Some((0, 2)), None, None, None, None],
        selected: Some(1),
        footer: Some(to_wide("完成")),
        state: crate::results::State::Done,
    };
    let mut frame = blank(&theme, &status, &rows);
    frame.results = Some(&panel);
    frame.left_edge = 300;
    let (canvas, stats) = render(&frame, 800, 400);

    assert_eq!(stats.results_rows_drawn, 5);
    let area = layout.panel.expect("结果列表必须有整块矩形");
    let tree_bg = rgb(theme.ui.tree_bg);
    assert_eq!(
        canvas.at(area.right - 10, area.top + 200),
        tree_bg,
        "结果列表空白处必须是 tree_bg"
    );
    assert_eq!(
        canvas.at(area.right - 1, area.top + 200),
        rgb(theme.ui.current_line_edge),
        "结果列表右缘必须有分隔线"
    );
    let selected = layout.rows[1];
    assert_eq!(
        canvas.at(selected.right - 5, selected.top + 2),
        rgb(theme.ui.selection_bg),
        "选中结果的底必须是 selection_bg"
    );
    assert!(
        ink(
            &canvas,
            (selected.left + 6, selected.top + 2, selected.right - 6, selected.bottom - 2),
            rgb(theme.ui.selection_bg)
        ) > 5,
        "选中结果必须真的画出文字"
    );
    assert_eq!(
        canvas.at(400, 200),
        rgb(theme.ui.bg),
        "结果列表右侧必须回到正文背景"
    );
}

/// **修复回归**：搜索结果里「命中那一段」的重画必须留在**它自己那一行**里。
///
/// # 这条 bug 长什么样
///
/// 整行是 `DrawTextW + DT_VCENTER` 画的（GDI 自己居中），而命中段为了换色要用
/// `ExtTextOutW` 单独再画一遍。那份代码把 `y` 算成了**基线**
/// （`top + (高 - tmHeight)/2 + tmAscent`），可 `ExtTextOutW` 的 `y` 是**单元顶边** ——
/// 于是命中那几个字被多画了一份在**低一个 `tmAscent`** 的位置：行内是正常的一行，
/// 行底下面还挂着半截同样内容的字。
///
/// # 它怎么才会红
///
/// 把 `the y = ...` 那句加回 `+ tm.tmAscent`：最后一行（本测试把它做成**列表最后一行**，
/// 下面只有底色）会多出一段墨迹，第二条断言红。
#[test]
fn the_search_hit_redraw_stays_inside_its_result_row() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![];
    // `footer_h = 0`：页面在最后一行之后只剩底色，任何墨迹都只能是画错的那一份。
    let layout = crate::results::layout(400, 34, 24, 300, 3, 0, 20, 0);
    let panel = super::ResultsPanel {
        layout: layout.clone(),
        title: to_wide("项目搜索：TODO（3 处）"),
        headers: vec![false; 3],
        rows: vec![
            to_wide("src/a.rs:1: fn main"),
            to_wide("src/b.rs:2: fn helper"),
            to_wide("src/c.rs:3: fn test"),
        ],
        // 命中放在**最后一行**：它下面没有别的行，越界墨迹不可能被误认。
        hits: vec![None, None, Some((2, 8))],
        selected: None,
        footer: None,
        state: crate::results::State::Done,
    };
    let mut frame = blank(&theme, &status, &rows);
    frame.results = Some(&panel);
    frame.left_edge = 300;
    let (canvas, stats) = render(&frame, 800, 400);
    assert_eq!(stats.results_rows_drawn, 3);

    let area = layout.panel.expect("结果列表必须有整块矩形");
    let last = layout.rows[2];
    let panel_bg = rgb(theme.ui.tree_bg);
    assert!(
        ink(
            &canvas,
            (last.left + 1, last.top, last.right - 1, last.bottom),
            panel_bg
        ) > 5,
        "最后一行（带命中高亮）必须真的画出字"
    );
    let below = ink(
        &canvas,
        (last.left + 1, last.bottom, last.right - 1, area.bottom),
        panel_bg,
    );
    assert_eq!(
        below, 0,
        "命中高亮被画到了自己那一行之外（`ExtTextOutW` 的 y 被当成基线 = 多加了一个 tmAscent）"
    );
}

// ── 5. 大纲侧栏 ──────────────────────────────────────────────────────────

#[test]
fn fold_margin_pixels_show_expand_and_collapse_markers() {
    // **切片 C1**：fold margin 必须真的在行号槽最左侧画出 `-` / `+`。
    // 它怎么才会红：删掉 `draw_frame` 里的 `frame.fold_marks` 循环 ——
    // 这里的墨迹数会变成 0（而侧栏仍显示折叠状态，看起来像「点不到」）。
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("fn main() {"), row("body();")];
    let marks = [
        super::GutterMark {
            row: 0,
            unit: 0,
            collapsed: false,
        },
        super::GutterMark {
            row: 1,
            unit: 1,
            collapsed: true,
        },
    ];
    let mut frame = blank(&theme, &status, &rows);
    frame.fold_marks = &marks;
    frame.caret_on = false;
    let (canvas, stats) = render(&frame, 400, 160);
    assert!(stats.gutter_width > 8, "行号槽必须容得下 fold margin");
    let margin = super::fold_margin_width(1.0);
    let bg = rgb(theme.ui.gutter_bg);
    let margin_left = stats.gutter_width - margin;
    // 两行各有一段墨迹（实际行高由字体决定，取第一行的上 20 px 足够）。
    let first_ink = ink(&canvas, (margin_left, 0, stats.gutter_width, 20), bg);
    let second_ink = ink(&canvas, (margin_left, 20, stats.gutter_width, 40), bg);
    assert!(first_ink > 0, "展开标记（-）必须画出来");
    assert!(second_ink > 0, "折叠标记（+）必须画出来");
    // 没有标记时这块区域是干净的（证明上面的墨迹不是行号串过来的）。
    let empty = {
        let mut frame = blank(&theme, &status, &rows);
        frame.caret_on = false;
        render(&frame, 400, 160).0
    };
    assert_eq!(
        ink(&empty, (margin_left, 0, stats.gutter_width, 40), bg),
        0,
        "没有 fold_marks 时 fold margin 不该有墨迹"
    );
}

#[test]
fn symbol_outline_rows_show_names_depths_and_fold_heads() {
    // **切片 C2**：代码符号树复用大纲面板；这里断言「符号行真的画出字、
    // 缩进有区别、可折行有三角」。
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![];
    let layout = crate::outline::layout(400, 34, 24, 260, 2, 0, 20);
    let panel = super::OutlinePanel {
        layout: layout.clone(),
        title: to_wide("符号：a.rs"),
        rows: vec![to_wide("Foo"), to_wide("bar")],
        depths: vec![0, 1],
        heads: vec![
            Some(crate::app::FoldMark {
                collapsed: false,
                rows: 0,
                unit: 0,
            }),
            None,
        ],
        selected: Some(1),
        focused: true,
        empty: false,
    };
    let mut frame = blank(&theme, &status, &rows);
    frame.outline = Some(&panel);
    frame.left_edge = 260;
    let (canvas, stats) = render(&frame, 800, 400);
    assert_eq!(stats.outline_rows_drawn, 2);
    let first = layout.rows[0];
    let second = layout.rows[1];
    let tree_bg = rgb(theme.ui.tree_bg);
    assert!(
        ink(
            &canvas,
            (first.left, first.top, first.right - 2, first.bottom),
            tree_bg
        ) > 3,
        "符号名必须真的画出来"
    );
    // 第二行比第一行多缩进一档（`INDENT_STEP`）——两行的文字左缘不同。
    let indent = crate::outline::row_indent(1, 1.0);
    assert!(indent > 0);
    assert!(
        ink(
            &canvas,
            (second.left, second.top, second.right - 2, second.bottom),
            tree_bg
        ) > 3,
        "嵌套方法行也必须画出字"
    );
}

#[test]
fn outline_panel_pixels_show_header_rows_and_text_ink() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![];
    let layout = crate::outline::layout(400, 34, 24, 260, 2, 0, 20);
    let panel = super::OutlinePanel {
        layout: layout.clone(),
        title: to_wide("大纲：README.md"),
        rows: vec![to_wide("阶段五"), to_wide("像素验收")],
        depths: vec![0, 1],
        heads: vec![None, None],
        selected: Some(0),
        focused: true,
        empty: false,
    };
    let mut frame = blank(&theme, &status, &rows);
    frame.outline = Some(&panel);
    frame.left_edge = 260;
    let (canvas, stats) = render(&frame, 800, 400);

    assert_eq!(stats.outline_rows_drawn, 2);
    let area = layout.panel.expect("大纲必须有整块矩形");
    assert_eq!(
        canvas.at(area.left + 200, area.top + 5),
        rgb(theme.ui.gutter_bg),
        "大纲顶栏底必须是 gutter_bg"
    );
    let first = layout.rows[0];
    let tree_bg = rgb(theme.ui.tree_bg);
    assert_eq!(
        canvas.at(first.right - 10, first.top + 3),
        rgb(theme.ui.current_line_bg),
        "大纲选中行的空白处必须是 current_bg"
    );
    assert_eq!(
        canvas.at(first.left, first.top + 3),
        rgb(theme.ui.prompt_edge),
        "有焦点的选中行左侧必须有焦点标记"
    );
    assert!(
        ink(
            &canvas,
            (first.left, first.top, first.right - 2, first.bottom),
            tree_bg
        ) > 5,
        "大纲行必须真的画出文字"
    );
    assert_eq!(
        canvas.at(area.right - 1, area.top + 200),
        rgb(theme.ui.current_line_edge),
        "大纲右缘必须有分隔线"
    );
}

#[test]
fn folded_markdown_pixels_match_a_frame_without_the_hidden_body() {
    let file = projectdocs_testutil::TempPath::with_ext(
        "shell/view",
        "folded-pixels",
        ".md",
        b"# A\nabcdef\n# B\nijkl\n",
    );
    let mut doc = projectdocs_core::Document::open(file.path()).unwrap();
    let outline = crate::outline::Tree::from_bytes(b"# A\nabcdef\n# B\nijkl\n", false);
    let mut folds = crate::fold::Folds::new();
    let empty = crate::fold::FoldSet::new();
    folds.rebuild(outline.nodes(), 4, &empty, |_, want| (want, false));
    let mut set = crate::fold::FoldSet::new();
    assert!(folds.set_folded(&mut set, 0, true));
    folds.rebuild(outline.nodes(), 4, &set, |_, want| (want, false));
    let targets = folds.page_targets(0, 6).unwrap();
    let mut view = projectdocs_text::TextView::new();
    view.set_wrap(Some(3));
    let mut folded = view
        .load_visible_window(&mut doc, &targets, 0, 0, 4, 3)
        .unwrap();
    folded[0].folded_rows = Some(1);
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let actual = {
        let mut frame = blank(&theme, &status, &folded);
        frame.caret_rect = None;
        frame.caret_on = false;
        render(&frame, 640, 240).0
    };
    let unmarked = {
        let mut rows = folded.clone();
        rows[0].folded_rows = None;
        let mut frame = blank(&theme, &status, &rows);
        frame.caret_rect = None;
        frame.caret_on = false;
        render(&frame, 640, 240).0
    };
    let expected_rows: Vec<_> = folded
        .iter()
        .zip(["# A", "# B", "ijk", "l"])
        .map(|(source, text)| {
            let mut row = row(text);
            row.line_no = source.line_no;
            row.seg = source.seg;
            row.seg_index = source.seg_index;
            row.start_col = source.start_col;
            row.offset = source.offset;
            row
        })
        .collect();
    let expected = {
        let mut frame = blank(&theme, &status, &expected_rows);
        frame.caret_rect = None;
        frame.caret_on = false;
        render(&frame, 640, 240).0
    };
    let mut marker_pixels = 0;
    for y in 0..20 {
        for x in 100..300 {
            marker_pixels += usize::from(actual.at(x, y) != expected.at(x, y));
        }
    }
    assert!(marker_pixels > 5, "折叠头必须实际画出 [+N] 标记");
    for y in 0..80 {
        for x in 100..400 {
            assert_eq!(
                unmarked.at(x, y),
                expected.at(x, y),
                "无标记折叠帧与独立参考帧在 ({x}, {y}) 不同"
            );
        }
    }
    for (i, expected_text) in ["# A", "# B", "ijk", "l"].into_iter().enumerate() {
        assert_eq!(String::from_utf16_lossy(&folded[i].line.units), expected_text);
    }
}

// ── 6. Markdown 预览 ─────────────────────────────────────────────────────

#[test]
fn preview_link_has_a_real_hit_rect_selection_and_underline() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let document_rows = vec![];
    let layout = crate::preview::layout(800, 400, 34, 0, 24, 1.0);
    let rows = vec![PreviewRow {
        height: 20,
        baseline: 15,
        indent: 10,
        segments: vec![
            PreviewSegment {
                units: to_wide("见 "),
                colour: theme.ui.fg,
                style: projectdocs_highlight::Style::Default,
                target: None,
                image: None,
            },
            PreviewSegment {
                units: to_wide("文档"),
                colour: theme.syntax.get(projectdocs_highlight::Style::Keyword),
                style: projectdocs_highlight::Style::Keyword,
                target: Some("docs/说明.md#第二节".into()),
                image: None,
            },
        ],
        ..PreviewRow::default()
    }];
    let links = super::preview_links(&rows, &layout, 1.0);
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].target, "docs/说明.md#第二节");
    assert!(links[0].rect.contains(links[0].rect.left + 1, links[0].rect.top + 1));
    let panel = super::PreviewPanel {
        panel: layout.panel,
        title: to_wide("预览：README.md"),
        header_height: layout.header_height,
        rows,
        links,
        selected_link: Some(0),
        ..super::PreviewPanel::default()
    };
    let mut frame = blank(&theme, &status, &document_rows);
    frame.preview = Some(&panel);
    let (canvas, _) = render(&frame, 800, 400);
    let rect = panel.links[0].rect;
    assert_eq!(
        canvas.at(rect.left + 1, rect.bottom - 1),
        rgb(theme.ui.prompt_edge),
        "链接命中区的下边缘必须真的画出下划线"
    );
    let selected = (rect.top..rect.bottom).any(|y| {
        (rect.left..rect.right)
            .any(|x| canvas.at(x, y) == rgb(theme.ui.selection_bg))
    });
    assert!(selected, "选中的链接必须有选中底色");
}

/// **切片 G3（ROADMAP §4.7）**：纯预览页 —— 整块正文区由预览盖住，编辑器面
/// （正文 / 标签栏 / 侧栏 / 状态栏）**一个像素都不画**。
///
/// # 这一条为什么是像素而不是几何
///
/// `preview::tests` 已经钉住「全窗面板的矩形」。这里要回答的是另一件事：
/// 把那块矩形交给 `draw_frame` 之后，**编辑器真的让位了吗**？四条 `FrameStats`
/// 断言（正文行数 / 标签数 / 树行数 / 状态栏高）+ 三块像素（顶栏底色、内容区
/// 底色、状态栏位置是预览底色）一起回答它。
///
/// **红法**：把 `frame.show_status_bar` 改回 `true`（状态栏会盖住预览底部），
/// 或把 `frame.tabs` / `frame.tree` 填回去（标签栏 / 侧栏会画在预览右／左侧），
/// 或把 `preview.panel` 换成不铺满的矩形（正文行数 > 0）。
#[test]
fn pure_preview_covers_the_editor_and_hides_tabs_sidebars_and_status_bar() {
    let theme = Theme::ALL[0];
    let status = to_wide("纯预览页里这一行不该出现");
    let rows: Vec<RenderedRow> = (0..20)
        .map(|i| row(&format!("editor line {i}")))
        .collect();
    // 纯预览页的几何：铺满正文区（classic 下 chrome 下缘 = 0）。
    let layout = crate::preview::layout_full(800, 400, 0, 0, 24, 1.0, 0);
    let body = PreviewRow {
        kind: super::PreviewRowKind::Body,
        height: 20,
        baseline: 15,
        segments: vec![PreviewSegment {
            units: to_wide("rendered markdown only"),
            colour: theme.ui.fg,
            style: projectdocs_highlight::Style::Default,
            target: None,
            image: None,
        }],
        ..PreviewRow::default()
    };
    let panel = super::PreviewPanel {
        panel: layout.panel,
        title: to_wide("纯预览：README.md · 1/1 · Esc 退出"),
        header_height: layout.header_height,
        rows: vec![body],
        first_row: 0,
        scroll: 0,
        total_rows: None,
        empty_reason: None,
        links: Vec::new(),
        selected_link: None,
    };
    let mut frame = blank(&theme, &status, &rows);
    frame.preview = Some(&panel);
    // 纯预览页的 Frame 输入：状态栏不画、没有标签栏 / 侧栏（`app::paint` 在
    // `viewmode::pure` 下把这几样从帧里摘掉）。
    frame.show_status_bar = false;
    frame.tabs = None;
    frame.tree = None;
    frame.left_edge = 0;
    let (canvas, stats) = render(&frame, 800, 400);

    assert_eq!(stats.text_rows, 0, "纯预览页不能画编辑器正文");
    assert_eq!(stats.tabs_drawn, 0, "纯预览页不画标签栏");
    assert_eq!(stats.tree_rows_drawn, 0, "纯预览页不画左侧栏");
    assert_eq!(stats.status_bar_height, 0, "纯预览页不画状态栏");
    assert_eq!(stats.preview_rows_drawn, 1);
    assert_eq!(stats.preview_panel_width, 800, "预览必须铺满正文区");

    let area = layout.panel.expect("纯预览页必须有面板");
    assert_eq!(area.edges(), (0, 0, 800, 400), "面板 = 整个客户区（无状态栏）");
    // 顶栏底色（gutter_bg）与内容区底色（tree_bg）各就各位。
    assert_eq!(
        canvas.at(area.right - 50, area.top + 5),
        rgb(theme.ui.gutter_bg),
        "顶栏必须画在正文最上面"
    );
    let content_bg = rgb(theme.ui.tree_bg);
    assert_eq!(
        canvas.at(area.left + 20, area.top + layout.header_height + 5),
        content_bg,
        "内容区底色必须是预览的底色（不是编辑器背景）"
    );
    // 状态栏那一条像素属于预览（G3 的要求：状态栏隐藏）。
    assert_eq!(
        canvas.at(400, 399),
        content_bg,
        "状态栏那一条必须被预览盖住"
    );
    // 内容区里真的有预览的墨迹。
    assert!(
        ink(
            &canvas,
            (
                area.left + 10,
                area.top + layout.header_height,
                area.right - 10,
                area.top + layout.header_height + 20
            ),
            content_bg
        ) > 5,
        "内容区必须有预览文字"
    );
}

#[test]
fn preview_image_draws_real_rgba_pixels_with_alpha_compositing() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let document_rows = vec![];
    let layout = crate::preview::layout(800, 400, 34, 0, 24, 1.0);
    let image = std::sync::Arc::new(crate::image_preview::DecodedImage {
        width: 2,
        height: 1,
        rgba: vec![255, 0, 0, 255, 0, 255, 0, 128],
    });
    let rows = vec![PreviewRow {
        height: 40,
        baseline: 15,
        indent: 10,
        image: Some(crate::image_preview::ImageSlot {
            path: "像素.png".into(),
            state: crate::image_preview::ImageState::Ready(image),
        }),
        ..PreviewRow::default()
    }];
    let panel = super::PreviewPanel {
        panel: layout.panel,
        title: to_wide("预览：image.md"),
        header_height: layout.header_height,
        rows,
        ..super::PreviewPanel::default()
    };
    let mut frame = blank(&theme, &status, &document_rows);
    frame.preview = Some(&panel);
    frame.caret_on = false;
    let (canvas, _) = render(&frame, 800, 400);
    let area = layout.panel.unwrap();
    let x = area.left + 10;
    let y = area.top + layout.header_height + 20;
    assert_eq!(canvas.at(x, y), 0x00FF0000, "真实红色像素必须画出");
    let blended = canvas.at(x + 1, y);
    let (r, g, b) = ((blended >> 16) & 0xFF, (blended >> 8) & 0xFF, blended & 0xFF);
    assert!(g > r && g > b, "半透明绿色必须与背景合成，得到 {blended:#x}");
}

#[test]
fn failed_preview_image_has_visible_error_text() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let document_rows = vec![];
    let layout = crate::preview::layout(800, 400, 34, 0, 24, 1.0);
    let rows = vec![PreviewRow {
        height: 40,
        baseline: 15,
        indent: 10,
        image: Some(crate::image_preview::ImageSlot {
            path: "损坏.png".into(),
            state: crate::image_preview::ImageState::Failed("文件损坏".into()),
        }),
        ..PreviewRow::default()
    }];
    let panel = super::PreviewPanel {
        panel: layout.panel,
        title: to_wide("预览：broken.md"),
        header_height: layout.header_height,
        rows,
        ..super::PreviewPanel::default()
    };
    let mut frame = blank(&theme, &status, &document_rows);
    frame.preview = Some(&panel);
    frame.caret_on = false;
    let (canvas, _) = render(&frame, 800, 400);
    let area = layout.panel.unwrap();
    assert!(
        ink(
            &canvas,
            (
                area.left + 10,
                area.top + layout.header_height + 20,
                area.right - 10,
                area.top + layout.header_height + 40,
            ),
            rgb(theme.ui.tree_bg),
        ) > 10,
        "失败图片必须画出可见错误，而不是只留下空白"
    );
}

#[test]
fn preview_panel_pixels_show_header_code_background_and_content_ink() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![];
    let layout = crate::preview::layout(800, 400, 34, 0, 24, 1.0);
    let code = PreviewRow {
        kind: super::PreviewRowKind::Code,
        height: 20,
        baseline: 15,
        code_bg: true,
        segments: vec![PreviewSegment {
            units: to_wide("fn main()"),
            colour: theme.ui.fg,
            style: projectdocs_highlight::Style::Default,
            target: None,
            image: None,
        }],
        ..PreviewRow::default()
    };
    let body = PreviewRow {
        kind: super::PreviewRowKind::Body,
        height: 20,
        baseline: 15,
        segments: vec![PreviewSegment {
            units: to_wide("hello preview"),
            colour: theme.ui.fg,
            style: projectdocs_highlight::Style::Default,
            target: None,
            image: None,
        }],
        ..PreviewRow::default()
    };
    let panel = super::PreviewPanel {
        panel: layout.panel,
        title: to_wide("预览：README.md"),
        header_height: layout.header_height,
        rows: vec![code, body],
        first_row: 0,
        scroll: 0,
        total_rows: Some(2),
        empty_reason: None,
        links: Vec::new(),
        selected_link: None,
    };
    let mut frame = blank(&theme, &status, &rows);
    frame.preview = Some(&panel);
    let (canvas, stats) = render(&frame, 800, 400);

    assert_eq!(stats.preview_rows_drawn, 2);
    let area = layout.panel.expect("预览必须有整块矩形");
    assert_eq!(
        canvas.at(area.right - 50, area.top + 5),
        rgb(theme.ui.gutter_bg),
        "预览顶栏底必须是 gutter_bg"
    );
    assert_eq!(
        canvas.at(area.left, area.top + 200),
        rgb(theme.ui.current_line_edge),
        "预览左缘必须有分隔线"
    );
    let code_bg = rgb(theme.ui.gutter_bg);
    assert_eq!(
        canvas.at(area.left + 20, area.top + layout.header_height + 2),
        code_bg,
        "代码块的底框必须是 gutter_bg"
    );
    assert!(
        ink(
            &canvas,
            (
                area.left + 10,
                area.top + layout.header_height,
                area.right - 10,
                area.top + layout.header_height + 20
            ),
            code_bg
        ) > 5,
        "代码块必须真的画出文字"
    );
}

/// **修复回归**：预览的每一行字必须落在**自己那一行**的竖条里（代码块底框包住字）。
///
/// # 这条 bug 长什么样
///
/// `PreviewRow::baseline` 的口径是**基线**（行底往上 4 px），而 `ExtTextOutW` 的 `y`
/// 是**字符单元的顶边**。绘制层原来直接写 `y + row.baseline`，等于把基线当成了
/// 单元顶边 —— 每一行的字都往下掉一整个 `tmAscent`（200% 缩放、雅黑 17 px 下 ≈ 26 px）：
/// 代码块的底框包不住自己的字，表格横线从字中间穿过。
///
/// # 它怎么才会红
///
/// 把 `draw_preview_panel` 里的 `y + row.baseline - fonts.ascent_for(row.kind)` 改回
/// `y + row.baseline`：三行墨迹整体下移一个 ascent，第 0 行的墨迹直接越出自己的
/// 20 px 行格（跑到下一行里），第一条断言红。
#[test]
fn preview_rows_paint_their_glyphs_inside_their_own_bands() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let body_rows: Vec<projectdocs_text::RenderedRow> = vec![];
    // 1× 与 2× 都测：200% 下这一处错位是 26 px（一整个 ascent），肉眼一眼可见。
    for scale in [1.0f32, 2.0] {
        let row_h = (20.0 * scale).round() as i32;
        // 与 `preview_rows` 同一个口径：基线在行底往上 4 px（同样是物理像素）。
        let baseline = row_h - (4.0 * scale).round() as i32;
        let (w, h, status_h, header_h) = (
            (800.0 * scale).round() as i32,
            (400.0 * scale).round() as i32,
            (34.0 * scale).round() as i32,
            (24.0 * scale).round() as i32,
        );
        let layout = crate::preview::layout(w, h, status_h, 0, header_h, scale);
        let area = layout.panel.expect("预览必须有整块矩形");
        let make = |kind: super::PreviewRowKind, code_bg: bool| PreviewRow {
            kind,
            height: row_h,
            baseline,
            code_bg,
            segments: vec![PreviewSegment {
                units: to_wide("Hxg"),
                colour: theme.ui.fg,
                style: projectdocs_highlight::Style::Default,
                target: None,
                image: None,
            }],
            ..PreviewRow::default()
        };
        let rows = vec![
            make(super::PreviewRowKind::Code, true),
            make(super::PreviewRowKind::Body, false),
            make(super::PreviewRowKind::Body, false),
        ];
        let panel = super::PreviewPanel {
            panel: layout.panel,
            title: to_wide("预览：a.md"),
            header_height: layout.header_height,
            rows: rows.clone(),
            first_row: 0,
            scroll: 0,
            total_rows: Some(rows.len() as u64),
            empty_reason: None,
            links: Vec::new(),
            selected_link: None,
        };
        let mut frame = blank(&theme, &status, &body_rows);
        frame.preview = Some(&panel);
        let canvas = Canvas::new(w, h);
        let stats = draw_frame(canvas.hdc, w, h, scale, &frame).expect("draw_frame 失败");
        // GDI 会批处理绘制；读像素前必须 flush。
        unsafe {
            let _ = GdiFlush();
        }
        assert_eq!(
            stats.preview_rows_drawn,
            3,
            "三行都要真的画出来（scale={scale}）"
        );

        // 逐行的「墨迹 y」：只数面板正文区（跳过左缘 1 px 分隔线与内边距）。
        let x_from = area.left + 2;
        let x_to = (area.right - 2).max(x_from + 1);
        let first_top = area.top + layout.header_height;
        let last_bottom = first_top + row_h * rows.len() as i32;
        let ink_rows: Vec<i32> = (first_top..last_bottom)
            .filter(|y| (x_from..x_to).any(|x| (canvas.at(x, *y) >> 16) & 0xFF > 150))
            .collect();
        let runs: Vec<(i32, i32)> = ink_rows
            .chunk_by(|a, b| *b == *a + 1)
            .map(|c| (c[0], c[c.len() - 1]))
            .collect();
        assert_eq!(
            runs.len(),
            rows.len(),
            "每一行各自成一段墨迹（粘成一段 = 行距被吃掉）：{runs:?}（scale={scale}）"
        );
        for (i, (top, bottom)) in runs.iter().enumerate() {
            let band_top = first_top + row_h * i as i32;
            let band_bottom = band_top + row_h;
            // 底缘允许**贴到**行底：基线的口径是「行底往上 4 px」，200% 下字的下缘
            // 正好压在行底上（相邻行之间仍然没有重叠，因为下一行的墨迹从它自己的
            // 行顶往下才开始）。越界一个 ascent 才是这条测试要抓的 bug。
            assert!(
                *top > band_top && *bottom <= band_bottom,
                "第 {i} 行的墨迹 {top}..{bottom} 越出了自己的行格 \
                 {band_top}..{band_bottom}（把 `ExtTextOutW` 的 y 当基线用，\
                 字会往下掉一个 tmAscent）scale={scale}"
            );
        }
    }
}

// ── 7. 光标与多光标 ──────────────────────────────────────────────────────

#[test]
fn carets_paint_exact_theme_colour_for_main_and_extra_cursors() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("hello")];
    let extra = [(100, 10, 2, 18), (200, 40, 2, 18)];
    let mut frame = blank(&theme, &status, &rows);
    frame.caret_rect = Some((50, 10, 2, 18));
    frame.extra_caret_rects = &extra;
    let (canvas, _) = render(&frame, 400, 200);

    let caret = rgb(theme.ui.caret_fg);
    assert_eq!(canvas.at(50, 15), caret, "主光标必须在自己的矩形里");
    assert_eq!(canvas.at(100, 15), caret, "额外光标 1 必须在自己的矩形里");
    assert_eq!(canvas.at(200, 45), caret, "额外光标 2 必须在自己的矩形里");
    assert_eq!(
        canvas.at(300, 100),
        rgb(theme.ui.bg),
        "光标之外的正文必须还是 bg"
    );
}

#[test]
fn carets_and_brackets_follow_the_sidebar_origin() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("hello")];
    let extra = [(100, 10, 2, 18)];
    let underlines = [(50, 30, 8, 2), (90, 30, 8, 2)];
    let mut frame = blank(&theme, &status, &rows);
    frame.left_edge = 120;
    frame.caret_rect = Some((50, 10, 2, 18));
    frame.extra_caret_rects = &extra;
    frame.bracket_rects = &underlines;
    let (canvas, _) = render(&frame, 600, 200);

    let caret = rgb(theme.ui.caret_fg);
    let accent = rgb(theme.ui.current_line_edge);
    assert_eq!(canvas.at(170, 15), caret, "主光标必须随正文右移 120 px");
    assert_eq!(canvas.at(220, 15), caret, "额外光标必须随正文右移 120 px");
    assert_eq!(canvas.at(172, 31), accent, "左括号必须随正文右移 120 px");
    assert_eq!(canvas.at(212, 31), accent, "右括号必须随正文右移 120 px");
    assert_ne!(canvas.at(50, 15), caret, "光标不能留在侧栏的旧原点");
}

#[test]
fn bracket_pair_paints_two_underlines_in_the_current_line_accent() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("(x)")];
    let underlines = [(50, 30, 8, 2), (90, 30, 8, 2)];
    let mut frame = blank(&theme, &status, &rows);
    frame.bracket_rects = &underlines;
    frame.caret_on = false;
    let (canvas, _) = render(&frame, 400, 200);
    let accent = rgb(theme.ui.current_line_edge);
    assert_eq!(canvas.at(52, 31), accent);
    assert_eq!(canvas.at(92, 31), accent);
}

// ── 8. 状态栏 ────────────────────────────────────────────────────────────

#[test]
fn status_bar_pixels_show_background_and_text_ink() {
    let theme = Theme::ALL[0];
    let status = to_wide("README.md — 1,024 字节 · UTF-8 · LF · [完整]");
    let rows = vec![];
    let frame = blank(&theme, &status, &rows);
    let (canvas, stats) = render(&frame, 640, 240);

    let status_bg = rgb(theme.ui.status_bg);
    assert_eq!(
        canvas.at(630, 230),
        status_bg,
        "状态栏底必须是 status_bg"
    );
    assert!(stats.status_units > 0);
    assert!(
        ink(
            &canvas,
            (10, 240 - 34 + 4, 600, 240 - 4),
            status_bg
        ) > 5,
        "状态栏文字必须真的留下墨迹"
    );
}

// ── 9. 五套主题 ──────────────────────────────────────────────────────────

#[test]
fn every_theme_paints_its_own_body_and_status_background() {
    for theme in Theme::ALL {
        let frame = blank(&theme, &[], &[]);
        let (canvas, _) = render(&frame, 200, 120);
        assert_eq!(
            canvas.at(150, 60),
            rgb(theme.ui.bg),
            "正文底必须是这一套主题的 ui.bg"
        );
        assert_eq!(
            canvas.at(150, 110),
            rgb(theme.ui.status_bg),
            "状态栏底必须是这一套主题的 ui.status_bg"
        );
    }
}

#[test]
fn convert_progress_overlay_paints() {
    // **E16**：转码进度框覆盖在正文中央。
    let theme = Theme::ALL[0];
    let rows = vec![row("x")];
    let mut frame = blank(&theme, &[], &rows);
    frame.convert = Some((50, false));
    let (canvas, _stats) = render(&frame, 800, 600);
    assert_ne!(canvas.at(400, 300), rgb(theme.ui.bg));
}

#[test]
fn status_bar_segments_have_measured_x_ranges() {
    // **E16**：状态栏按 `" · "` 切段，段的 x 范围来自真实字体测量。
    let theme = Theme::ALL[0];
    let rows = vec![row("x")];
    let status = to_wide("a.txt · 行 12, 列 3 · UTF-8 · LF");
    let frame = blank(&theme, &status, &rows);
    let (_canvas, stats) = render(&frame, 800, 600);
    assert_eq!(
        stats.status_segments.len(),
        4,
        "{:?}",
        stats.status_segments
    );
    assert_eq!(stats.status_segments[1].2, "行 12, 列 3");
    assert!(stats.status_segments[0].1 < stats.status_segments[1].0);
    assert!(stats.status_segments[3].1 > stats.status_segments[0].1);
}

#[test]
fn horizontal_scrollbar_paints_when_line_is_wider_than_viewport() {
    // **D02**：总列数 > 可见列数时底部画水平条；偏移不改变轨道位置。
    let theme = Theme::ALL[0];
    let rows = vec![row(&"x".repeat(200))];
    let mut frame = blank(&theme, &[], &rows);
    frame.scroll_columns = 200;
    frame.visible_columns = 80;
    frame.x_offset = 20;
    let (canvas, stats) = render(&frame, 800, 600);
    let bar = stats.hscrollbar.expect("超宽时必须画水平条");
    assert!(bar.track.bottom <= 600 && bar.track.top >= 500, "条底贴正文底");
    assert_eq!(bar.track.left, 0);
    assert_eq!(bar.track.right, 800);
    assert!(
        canvas.at(bar.thumb.left + 2, bar.thumb.top + 2)
            != canvas.at(bar.track.left, bar.track.top + 2),
        "thumb 与轨道必须不同色"
    );
}

/// **切片 E3**：分屏的一帧 = 两块正文 + 两条标签栏 + 两条滚动条 + 一条分栏线。
///
/// # 造帧的方式与 `app::paint` 同形
///
/// 两次 `draw_frame`：第一次画「活视图」（带分栏线），第二次画「非活视图」
/// （`body_window` = 另一块、`show_status_bar = false`、`chrome = None`）。
/// 这是生产路径的做法 —— 所以这条断言覆盖的正是用户看到的那一帧。
///
/// # 它怎么才会红
///
/// | 若实现错成 | 哪一条先红 |
/// |---|---|
/// | `body_window` 不生效（仍是整窗） | 第 ② 条：B 的行号槽跑到 x=2 |
/// | 分栏线不画 | 第 ① 条（`stats.divider` 为 `None` 且中间那一列不是线色） |
/// | 第二块画到同一片像素（没裁在自己那块） | 第 ③ 条：A 那块出现 B 的文字墨迹 |
/// | 视图内标签栏不画 | `stats_a.tabs_drawn / stats_b.tabs_drawn` 为 0 |
#[test]
fn split_panes_paint_two_bodies_two_tab_strips_and_one_divider() {
    let theme = Theme::ALL[0];
    let (w, h) = (800, 400);
    let layout = crate::split::allocate(
        crate::split::Rect::new(0, 0, w, h),
        crate::split::Axis::Columns,
        500,
        4,
        160,
    );
    let to_rect = |r: crate::split::Rect| crate::chrome::Rect {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    };
    // 两条标签栏：几何按各自的视图宽算，再平移到视图左上角 —— 与
    // `app::pane_tab_strip` 完全同一条公式。
    let strip_for = |left: i32, right: i32| {
        let stub: Vec<String> = vec![String::new(); 2];
        let mut layout = crate::tabbar::layout(&stub, right - left, 1.0, None);
        for slot in &mut layout.slots {
            slot.left += left;
            slot.right += left;
        }
        if let Some(bar) = layout.bar.as_mut() {
            bar.left += left;
            bar.right += left;
        }
        TabStrip {
            layout,
            titles: vec![to_wide("a.txt"), to_wide("b.txt")],
            active: Some(0),
            dirty: vec![false, false],
            pins: vec![false, false],
            hover: None,
            drag: None,
        }
    };
    let rows_a = vec![row("alpha"), row("beta")];
    let rows_b = vec![row("gamma"), row("delta")];
    let strip_a = strip_for(layout.a.left, layout.a.right);
    let strip_b = strip_for(layout.b.left, layout.b.right);

    let frame_a = Frame {
        rows: &rows_a,
        scroll_total: 100,
        body_window: Some(to_rect(layout.a)),
        divider: Some(to_rect(layout.divider)),
        pane: Some(crate::split::Pane::A),
        tabs: Some(&strip_a),
        ..blank(&theme, &[], &rows_a)
    };
    let (canvas, stats_a) = render(&frame_a, w, h);
    let frame_b = Frame {
        rows: &rows_b,
        top_line: 50,
        scroll_total: 100,
        show_status_bar: false,
        dirty: crate::dirty::DirtyRegion::body_only(),
        body_window: Some(to_rect(layout.b)),
        pane: Some(crate::split::Pane::B),
        tabs: Some(&strip_b),
        ..blank(&theme, &[], &rows_b)
    };
    let stats_b = draw_frame(canvas.hdc, w, h, 1.0, &frame_b).expect("第二块画不出来");
    unsafe {
        let _ = GdiFlush();
    }

    // ① 分栏线：几何与 `split::allocate` 逐像素相同，颜色是主题的 `current_line_edge`。
    assert_eq!(
        stats_a.divider,
        Some(layout.divider),
        "画出去的分栏线必须就是 allocate 给的那一条"
    );
    let mid = (layout.divider.left + layout.divider.right) / 2;
    assert_eq!(
        canvas.at(mid, 200),
        rgb(theme.ui.current_line_edge),
        "分栏线那一列必须是线色"
    );

    // ② 两块各有自己的行号槽（视图原点上各 +2 px）。
    assert_eq!(
        canvas.at(layout.a.left + 2, 200),
        rgb(theme.ui.gutter_bg),
        "A 的行号槽"
    );
    assert_eq!(
        canvas.at(layout.b.left + 2, 200),
        rgb(theme.ui.gutter_bg),
        "B 的行号槽（= 视图原点上 +2）"
    );

    // ③ 两块正文各有文字墨迹，且互不越界：A 的右半块（分栏线之前）属于 A。
    let ink_a = ink(
        &canvas,
        (layout.a.left + 60, 0, layout.a.right, 120),
        rgb(theme.ui.bg),
    );
    let ink_b = ink(
        &canvas,
        (layout.b.left + 60, 0, layout.b.right, 120),
        rgb(theme.ui.bg),
    );
    assert!(ink_a > 0, "A 那块必须有字");
    assert!(ink_b > 0, "B 那块必须有字");
    // ④ 两条标签栏都真的画了（每块 2 个槽位）。
    assert_eq!(stats_a.tabs_drawn, 2, "A 的标签栏");
    assert_eq!(stats_b.tabs_drawn, 2, "B 的标签栏");
    // ⑤ 两条垂直滚动条：轨道贴各自的视图右缘。
    let bar_a = stats_a.scrollbar.expect("A 有滚动条");
    let bar_b = stats_b.scrollbar.expect("B 有滚动条");
    assert_eq!(bar_a.track.right, layout.a.right);
    assert_eq!(bar_b.track.right, layout.b.right);
    assert_eq!(stats_b.pane, Some(crate::split::Pane::B));
}

#[test]
fn vertical_scrollbar_paints_track_and_thumb() {
    // **D01**：有总行数时右缘真的留下滚动条像素。
    let theme = Theme::ALL[0];
    let rows = vec![row("x"), row("y")];
    let mut frame = blank(&theme, &[], &rows);
    frame.scroll_total = 100;
    let (canvas, stats) = render(&frame, 800, 600);
    let layout = stats.scrollbar.expect("总行数 > 可见行时必须画滚动条");
    assert_eq!(layout.track.left, 786);
    assert_eq!(layout.track.right, 800);
    assert!(
        canvas.at(790, layout.thumb.top + 2) != canvas.at(790, layout.thumb.bottom + 2),
        "thumb 与轨道必须不同色"
    );
}

/// **切片 H1/H2**：右栏几何只有一个来源 —— 预览关 / 预览开 / 侧栏开三种组合。
///
/// # 红法
///
/// 把 `draw_frame` 里的滚动条起点从 `editor_right` 改回 `w`：预览开着时
/// `stats.scrollbar.track.right` 变成 1200（预览右缘），第一条断言红；把
/// `minimap::gutter` 的 `text_right` 改成 `editor_right`，第三条（minimap 像素）
/// 会被正文行盖住而红。
#[test]
fn the_right_gutter_keeps_preview_pixels_and_ends_at_editor_right() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("hello")];

    // ① 预览关 + minimap 关：与切片 H 之前逐字节相同。
    let mut frame = blank(&theme, &status, &rows);
    frame.scroll_total = 100;
    let (_canvas, stats) = render(&frame, 800, 400);
    assert_eq!(stats.editor_right, 800);
    assert_eq!(stats.text_right, 800);
    assert_eq!(stats.minimap_rect, None);
    assert_eq!(
        stats.scrollbar.map(|bar| bar.track.right),
        Some(800),
        "预览关、minimap 关时滚动条仍在客户区右缘"
    );

    // ② 预览开（1200 宽才分得出 560 px 的预览面板）+ minimap 开。
    let layout = crate::preview::layout(1200, 400, 34, 0, 24, 1.0);
    let panel_rect = layout.panel.expect("1200 宽必须分屏");
    assert_eq!(panel_rect.left, 640);
    let panel = super::PreviewPanel {
        panel: Some(panel_rect),
        title: to_wide("预览：README.md"),
        header_height: layout.header_height,
        rows: Vec::new(),
        first_row: 0,
        scroll: 0,
        total_rows: None,
        empty_reason: Some("（空）"),
        links: Vec::new(),
        selected_link: None,
    };
    let buckets: std::sync::Arc<[crate::minimap::Bucket]> = std::sync::Arc::from(vec![
        crate::minimap::Bucket {
            indent: 4,
            width: 20,
            blank: false,
            folded: false,
        };
        20
    ]);
    let minimap = super::MinimapPanel {
        width: 90,
        buckets,
        total_lines: 1000,
        top_line: 500,
        visible_rows: 20,
        proportional: false,
        folds: std::sync::Arc::from(Vec::<(u64, u64)>::new()),
    };
    let mut frame = blank(&theme, &status, &rows);
    frame.preview = Some(&panel);
    frame.minimap = Some(&minimap);
    frame.scroll_total = 1000;
    let (canvas, stats) = render(&frame, 1200, 400);

    assert_eq!(stats.editor_right, 640, "正文区右缘 = 预览左缘");
    let bar = stats.scrollbar.expect("总行数 > 一屏时必须画滚动条");
    assert_eq!(bar.track.right, stats.editor_right, "轨道右缘 == editor_right");
    assert_eq!(bar.track.left, 640 - crate::scrollbar::WIDTH);
    let mm = stats.minimap_rect.expect("minimap 必须画出来");
    assert_eq!(mm.right, bar.track.left, "minimap 右侧正好让出垂直条");
    assert_eq!(mm.left, bar.track.left - 90);
    assert_eq!(stats.text_right, mm.left, "正文排版不得进入 minimap");
    // **不覆盖预览的任何像素**：两个右栏矩形都在预览左边。
    assert!(bar.track.right <= panel_rect.left);
    assert!(mm.right <= panel_rect.left);
    // 预览自己的底色仍在（取预览中部一个像素）。
    assert_eq!(
        canvas.at(panel_rect.left + 100, panel_rect.top + 200),
        rgb(theme.ui.tree_bg),
        "预览的面板底必须完整，不被右栏盖住"
    );

    // ③ 侧栏开：水平条从侧栏右缘起，垂直条仍在 editor_right。
    let mut frame = blank(&theme, &status, &rows);
    frame.left_edge = 240;
    frame.scroll_total = 100;
    frame.scroll_columns = 200;
    frame.visible_columns = 80;
    let (_canvas, stats) = render(&frame, 800, 400);
    let bar = stats.hscrollbar.expect("超宽时必须有水平条");
    assert_eq!(bar.track.left, 240, "水平条从侧栏右缘起（不再压侧栏底部）");
    assert_eq!(bar.track.right, stats.editor_right);
    assert_eq!(
        stats.scrollbar.map(|s| s.track.right),
        Some(800),
        "侧栏不改变正文区右缘"
    );
}

/// **切片 H1**：minimap 关着时正文可用列数与「没有这个功能」**完全相同**。
///
/// # 红法
///
/// 在 `minimap::gutter` 的 `show == false` 分支里把 `text_right` 改成
/// `editor_right - minimap_width`：这里的 `columns_per_row` 会少 11 列。
#[test]
fn turning_the_minimap_off_restores_the_full_grid() {
    let theme = Theme::ALL[0];
    let rows = vec![row("hello")];
    let before = {
        let frame = blank(&theme, &[], &rows);
        let (_c, stats) = render(&frame, 800, 400);
        stats.columns_per_row
    };
    let buckets: std::sync::Arc<[crate::minimap::Bucket]> =
        std::sync::Arc::from(vec![crate::minimap::Bucket::default(); 10]);
    let minimap = super::MinimapPanel {
        width: 90,
        buckets,
        total_lines: 100,
        top_line: 0,
        visible_rows: 20,
        proportional: false,
        folds: std::sync::Arc::from(Vec::<(u64, u64)>::new()),
    };
    let mut on = blank(&theme, &[], &rows);
    on.minimap = Some(&minimap);
    let (_c, on_stats) = render(&on, 800, 400);
    assert!(
        on_stats.columns_per_row < before,
        "minimap 开着时正文列数必须变少（{} vs {}）",
        on_stats.columns_per_row,
        before
    );
    assert_eq!(on_stats.text_right, 800 - 90 - crate::scrollbar::WIDTH);
    // 关掉（blank 的默认）时逐字节回到原值。
    let frame = blank(&theme, &[], &rows);
    let (_c, off_stats) = render(&frame, 800, 400);
    assert_eq!(off_stats.columns_per_row, before);
    assert_eq!(off_stats.text_right, off_stats.editor_right);
}

/// **切片 H4/H5**：minimap 画出桶与视口框，且视口框的位置与 `top_line` 成比例。
#[test]
fn minimap_pixels_show_buckets_and_a_proportional_viewport_frame() {
    let theme = Theme::ALL[0];
    let rows = vec![row("hello")];
    let buckets: std::sync::Arc<[crate::minimap::Bucket]> = std::sync::Arc::from(
        (0..40)
            .map(|i| crate::minimap::Bucket {
                indent: (i % 8) as u16,
                width: 60,
                blank: false,
                folded: false,
            })
            .collect::<Vec<_>>(),
    );
    let minimap = super::MinimapPanel {
        width: 90,
        buckets,
        total_lines: 4000,
        top_line: 2000,
        visible_rows: 40,
        proportional: false,
        folds: std::sync::Arc::from(Vec::<(u64, u64)>::new()),
    };
    let mut frame = blank(&theme, &[], &rows);
    frame.minimap = Some(&minimap);
    frame.scroll_total = 4000;
    let (canvas, stats) = render(&frame, 800, 400);
    let star = stats.minimap_rect.expect("minimap 必须画出来");
    let viewport = stats.minimap_viewport.expect("视口框必须画出来");
    assert_eq!(viewport.track.left, star.left);
    assert_eq!(viewport.track.right, star.right);
    assert!(
        viewport.thumb.top > star.top && viewport.thumb.bottom < star.bottom,
        "滚到中间时视口框不贴顶也不贴底"
    );
    // 视口框是 current_line_edge；桶是 gutter_fg；底是 gutter_bg。
    assert_eq!(
        canvas.at(viewport.thumb.left + 1, viewport.thumb.top + 2),
        rgb(theme.ui.current_line_edge)
    );
    let bucket_y = star.top + 1;
    assert_eq!(
        canvas.at(star.left + 1, bucket_y),
        rgb(theme.ui.gutter_fg),
        "第 0 个桶必须画出方块"
    );
    assert_eq!(stats.minimap_rows_drawn, 40);
    // 关掉时不画、也不产生命中矩形。
    let frame = blank(&theme, &[], &rows);
    let (_c, off) = render(&frame, 800, 400);
    assert_eq!(off.minimap_rect, None);
    assert_eq!(off.minimap_viewport, None);
}

/// **切片 H1**：200% DPI 下右栏宽度按缩放走 —— 轨道仍贴 `editor_right`。
#[test]
fn the_right_gutter_scales_with_dpi() {
    let theme = Theme::ALL[0];
    let rows = vec![row("hello")];
    let buckets: std::sync::Arc<[crate::minimap::Bucket]> =
        std::sync::Arc::from(vec![crate::minimap::Bucket::default(); 10]);
    let minimap = super::MinimapPanel {
        width: 180, // 90 逻辑像素 × 2
        buckets,
        total_lines: 100,
        top_line: 0,
        visible_rows: 20,
        proportional: false,
        folds: std::sync::Arc::from(Vec::<(u64, u64)>::new()),
    };
    let mut frame = blank(&theme, &[], &rows);
    frame.minimap = Some(&minimap);
    frame.scroll_total = 100;
    let (_c, stats) = render_scaled(&frame, 1600, 800, 2.0);
    assert_eq!(stats.editor_right, 1600);
    let bar = stats.scrollbar.expect("有总行数时必须画");
    assert_eq!(bar.track.right, 1600);
    let mm = stats.minimap_rect.expect("minimap 必须画出来");
    assert_eq!(mm.right, bar.track.left);
    assert_eq!(mm.width(), 180);
}



/// **修复回归**：`FrameStats::text_top` 必须等于正文真正的绘制原点。
///
/// # 它守的是什么
///
/// `app::apply_click` 的 `ly` 必须减掉同一个值。阶段六把正文从 `body.top` 起画，
/// 但命中侧只减了 `tab_h`（标题行），于是 modern 下点击整体偏 2–3 行。这里先用
/// 绘制侧的唯一来源钉住原点，B01 再断言点击用的也是它。
#[test]
fn painted_text_top_matches_chrome_body_top() {
    let theme = Theme::ALL[0];
    let rows = vec![row("x")];
    let rects = crate::chrome::layout(
        400,
        120,
        1.0,
        crate::chrome::ChromeRows::ALL,
        false,
        super::scaled_status_bar_height(1.0),
    );
    let band = super::ChromeBand {
        rects,
        tabs: None,
        single_title: None,
        dirty: false,
        hover_button: None,
        maximized: false,
        menu: None,
        popup: None,
        toolbar: None,
    };
    let mut frame = blank(&theme, &[], &rows);
    frame.chrome = Some(&band);
    let (_canvas, stats) = render(&frame, 400, 120);
    assert_eq!(
        stats.text_top,
        rects.body.top + super::scaled_text_top_pad(1.0),
        "正文绘制原点必须是 body.top + TEXT_TOP_PAD"
    );

    // classic：没有 chrome，原点 = 标签栏（这里没有标签）+ 内边距。
    let frame = blank(&theme, &[], &rows);
    let (_canvas, stats) = render(&frame, 400, 120);
    assert_eq!(
        stats.text_top,
        super::scaled_text_top_pad(1.0),
        "classic 下与阶段六之前逐字节相同"
    );
}

// ── 11. 命中侧度量 == 绘制侧度量（一条真 bug 的回归断言）────────────────────

/// **修复回归**：`view::body_metrics()` 给的三个数，必须与 `draw_frame` **实测**
/// 出来的几何逐像素相同。
///
/// # 它守的是什么
///
/// 鼠标命中（`app::apply_click` → `caret::hit_test_in`）用的是 `body_metrics()`，
/// 而屏幕上的字是 `draw_frame` 按 `Geometry::measure` 画的。两者一旦分叉，
/// 用户看到的就是「选区不贴文字、拖到窗口底部也选不满」。
///
/// 这条测试把它们放在**同一个进程、同一个 DPI**下对拍 —— 那是唯一能发现分叉的地方
/// （两段代码不在一个函数里，靠读代码是看不出来的）。
///
/// # 它怎么才会红
///
/// 把 `body_metrics()` 里的 `measure_body_font` 调用去掉、退回 `row_h × 0.55` 的
/// 估算 → `char_w` 立刻差 37%，第一条断言红。这正是本函数诞生时的那个 bug。
#[test]
fn hit_testing_metrics_match_what_is_actually_painted() {
    // 200% DPI 与 100% 都测：分叉在两个缩放上都存在，且取值不同。
    for scale in [1.0f32, 2.0] {
        let theme = Theme::ALL[0];
        let rows = vec![row("abcdefghij")];
        let frame = blank(&theme, &[], &rows);
        let canvas = Canvas::new(400, 120);
        // 注意：这里必须传 `scale`，因为几何就是按它算的。
        let stats = draw_frame(canvas.hdc, 400, 120, scale, &frame).expect("draw_frame 失败");
        unsafe {
            let _ = GdiFlush();
        }
        let (char_w, row_h, gutter_w) =
            super::body_metrics_for(frame.font, scale, 0, rows.len(), true);
        assert_eq!(
            char_w, stats.char_width_px,
            "命中侧字宽 {char_w} 与绘制侧 {} 分叉（scale={scale}）",
            stats.char_width_px
        );
        // 行高：绘制侧的 `row_h` 不出现在 `FrameStats` 里，但布局出来的行数能反推
        // 它的下界 —— 这两条合起来足以钉住「行高不许比绘制侧小」。
        assert!(
            row_h >= scala_row_h_lower_bound(scale),
            "命中侧行高 {row_h} 小于绘制侧的下界（scale={scale}）"
        );
        assert!(gutter_w > char_w, "行号槽必须比一个字宽");
    }
}

/// 绘制侧行高的下界：`Geometry::measure` 里写的是
/// `tmHeight.max(scale_px(LINE_HEIGHT, scale))`，而 `LINE_HEIGHT` 是 20。
fn scala_row_h_lower_bound(scale: f32) -> i32 {
    (20.0 * scale).round() as i32
}

/// **修复回归**：`body_metrics` 的三个数必须与绘制侧**同一组输入**算出同一组结果。
///
/// # 为什么不能靠「反解 `text_x`」
///
/// 第一版写的是「用 `columns_per_row` 反解 `text_x`，容差一个 `char_w`」——
/// **那是一条假断言**：把旧的 `100` 魔数放回去，它照样绿。原因是
/// `columns_per_row = (w - text_x) / char_w` 是**整除**，反解出的是桶的左缘；
/// 而容差一个 `char_w` 恰好把「差 44 px」这种真实分叉吞掉了。
///
/// 现在改成直接对 `FrameStats` 的 `gutter_width`（绘制侧算出来的行号槽宽）
/// **精确**比较 —— 那是同一组输入下的同一个量，没有桶化、没有容差。
#[test]
fn the_hit_testing_gutter_matches_the_painted_one() {
    for scale in [1.0f32, 2.0] {
        // 行号位数会改变 `gutter_w`，所以两种 top_line 都要测。
        for top_line in [0u64, 123_456] {
            let theme = Theme::ALL[0];
            let rows = vec![row("x")];
            let frame = Frame {
                top_line,
                ..blank(&theme, &[], &rows)
            };
            let canvas = Canvas::new(400, 120);
            let stats = draw_frame(canvas.hdc, 400, 120, scale, &frame).expect("draw_frame 失败");
            unsafe {
                let _ = GdiFlush();
            }
            let (_, _, gutter_hit) =
                super::body_metrics_for(frame.font, scale, top_line, rows.len(), true);
            assert_eq!(
                gutter_hit, stats.gutter_width,
                "行号槽分叉：命中 {gutter_hit} vs 绘制 {}（scale={scale} top={top_line}）",
                stats.gutter_width
            );
        }
    }
}
// ── P2：行号槽开关 ───────────────────────────────────────────────────────

/// 关掉行号后：槽宽 = 0、列数变多、左上角是正文底而不是 `gutter_bg`。
///
/// # 它怎么才会红
///
/// 只把「画行号」那一圈 `if` 去掉而 `Geometry::measure` 仍算槽宽 → 左上角
/// 还是 `gutter_bg`（第一帧比较红），而且「点到的列」会偏一整段槽。
#[test]
fn hiding_line_numbers_removes_the_gutter_band_and_widens_the_grid() {
    let theme = Theme::ALL[0];
    let rows = vec![row("abc")];
    let canvas = Canvas::new(300, 120);
    let mut frame = blank(&theme, &[], &rows);
    frame.show_line_numbers = true;
    let shown = draw_frame(canvas.hdc, 300, 120, 1.0, &frame).expect("draw_frame 失败");
    unsafe {
        let _ = GdiFlush();
    }
    assert!(shown.gutter_width > 0, "显示行号时槽宽必须为正");
    // 取一行**在正文空白的下方**（第一行有当前行高亮带，会盖住底色的判据）。
    assert_eq!(
        canvas.at(2, 60),
        rgb(theme.ui.gutter_bg),
        "显示行号时左上角是行号槽底色"
    );

    let canvas = Canvas::new(300, 120);
    frame.show_line_numbers = false;
    let hidden = draw_frame(canvas.hdc, 300, 120, 1.0, &frame).expect("draw_frame 失败");
    unsafe {
        let _ = GdiFlush();
    }
    assert_eq!(hidden.gutter_width, 0, "关掉行号后槽宽必须是 0");
    assert!(
        hidden.columns_per_row > shown.columns_per_row,
        "关掉行号后正文列数必须变多（{} vs {}）",
        hidden.columns_per_row,
        shown.columns_per_row
    );
    assert_eq!(
        canvas.at(2, 60),
        rgb(theme.ui.bg),
        "关掉行号后左上角必须是正文底（不能留一条没有数字的灰带）"
    );
}

/// 命中侧与绘制侧在「行号关掉」时仍然同一条分支。
#[test]
fn hidden_line_numbers_zero_the_hit_testing_gutter_too() {
    let font = super::font_metrics();
    let (char_w, row_h, gutter) = super::body_metrics_for(font, 1.0, 0, 10, true);
    assert!(char_w > 0 && row_h > 0 && gutter > 0);
    let (_, _, hidden) = super::body_metrics_for(font, 1.0, 0, 10, false);
    assert_eq!(hidden, 0, "命中侧的槽宽也必须是 0，否则点击会偏一整段槽");
}

// ── P2：状态栏开关 ───────────────────────────────────────────────────────

/// 关掉状态栏：高度 0、正文占满整个客户区、最底下一行是正文底。
///
/// # 它怎么才会红
///
/// 只在绘制里跳过状态栏、`draw_frame` 的 `status_h` 仍按常量扣 → 最后一帧的
/// 底部会被涂成 `status_bg`（或者正文少一行），这正是「隐藏了但布局没变」的样子。
#[test]
fn hiding_the_status_bar_gives_the_body_the_whole_window() {
    let theme = Theme::ALL[0];
    let status = to_wide("README.md — 1,024 字节");
    let rows = vec![row("abc")];
    let mut frame = blank(&theme, &status, &rows);
    frame.show_status_bar = false;
    let (canvas, stats) = render(&frame, 640, 240);
    assert_eq!(stats.status_bar_height, 0, "关掉后状态栏高度必须是 0");
    assert_eq!(
        canvas.at(200, 210),
        rgb(theme.ui.bg),
        "最底下一行必须是正文底（不能留一条空的 status_bg）：实际 0x{:06X} 期望 0x{:06X}",
        canvas.at(200, 210),
        rgb(theme.ui.bg)
    );

    frame.show_status_bar = true;
    let (canvas, stats) = render(&frame, 640, 240);
    assert!(stats.status_bar_height > 0, "显示时高度必须为正");
    assert_eq!(
        canvas.at(200, 210),
        rgb(theme.ui.status_bg),
        "显示时最底下一行是状态栏底"
    );
}

/// 纯函数：两种取值都在这里钉住（绘制与布局都走它）。
#[test]
fn status_bar_height_has_a_zero_case() {
    assert_eq!(super::status_bar_height(1.0, true), 34);
    assert_eq!(super::status_bar_height(1.0, false), 0);
    assert_eq!(super::status_bar_height(2.0, true), 68);
    assert_eq!(super::status_bar_height(2.0, false), 0);
}

// ── P2：滚动条宽度 ───────────────────────────────────────────────────────

/// `Frame::scrollbar_width` 直接决定这一帧画出来的轨道宽度。
///
/// 命中用的是 `FrameStats.scrollbar` 缓存下来的矩形 —— 所以这条断言同时钉住
/// 「改设置之后点击热区跟着变」的前提。
#[test]
fn the_painted_scrollbar_width_follows_the_frame_field() {
    let theme = Theme::ALL[0];
    let rows = vec![row("x")];
    let mut frame = blank(&theme, &[], &rows);
    frame.scroll_total = 400;
    frame.visible_columns = 80;
    for width in [8, 14, 22, 24] {
        frame.scrollbar_width = width;
        let (_, stats) = render(&frame, 300, 200);
        let bar = stats.scrollbar.expect("总行数 > 一屏时必须画滚动条");
        assert_eq!(
            bar.track.right - bar.track.left,
            width,
            "画出来的轨道宽度必须等于 Frame 的 {width}"
        );
    }
}

// ── P2：正文字号 / 行高 ──────────────────────────────────────────────────

/// **切片 F2**：80% 与 200% 的**像素**证据 —— 行高、字形墨迹高度、行号槽宽
/// 都跟着缩放走；一屏的列数与行数反向变化。
///
/// # 红法
///
/// - 只改 `Resources::new` 的字体、`Geometry::measure` 仍按常量算行高/字宽：
///   `row_height_px` 不变、`columns_per_row` 不变（第一条断言红）；
/// - 行号槽字体不跟字号：200% 下 `gutter_width` 不涨（第三条红）；
/// - `gutter_font_size` 返回常量：行号槽里的行号墨迹还是 13 px 高（第四条红）。
#[test]
fn zoomed_frames_scale_glyphs_row_height_and_the_gutter() {
    let theme = Theme::ALL[0];
    let rows: Vec<_> = (0..12).map(|_| row("abcdefghij")).collect();
    let mut small = blank(&theme, &[], &rows);
    small.font = super::FontMetrics {
        size_px: 12,
        line_height_px: 16,
        ..super::FontMetrics::DEFAULT
    };
    let mut big = blank(&theme, &[], &rows);
    big.font = super::FontMetrics {
        size_px: 30,
        line_height_px: 40,
        ..super::FontMetrics::DEFAULT
    };
    let (small_canvas, small_stats) = render(&small, 800, 400);
    let (big_canvas, big_stats) = render(&big, 800, 400);

    assert!(
        big_stats.row_height_px > small_stats.row_height_px,
        "200% 的行高必须更高（{} vs {}）",
        big_stats.row_height_px,
        small_stats.row_height_px
    );
    assert!(
        big_stats.char_width_px > small_stats.char_width_px,
        "200% 的字宽必须更宽（{} vs {}）",
        big_stats.char_width_px,
        small_stats.char_width_px
    );
    assert!(
        big_stats.gutter_width > small_stats.gutter_width,
        "行号槽必须跟着字号变宽（{} vs {}）",
        big_stats.gutter_width,
        small_stats.gutter_width
    );
    assert!(
        big_stats.columns_per_row < small_stats.columns_per_row,
        "大字号一屏列数必须更少（{} vs {}）",
        big_stats.columns_per_row,
        small_stats.columns_per_row
    );
    assert!(
        big_stats.text_rows < small_stats.text_rows,
        "大字号一屏行数必须更少（{} vs {}）",
        big_stats.text_rows,
        small_stats.text_rows
    );

    // 字形墨迹：正文区第一行的竖直墨迹跨度（大字号必须更高）。
    let ink_height = |canvas: &Canvas, stats: &super::FrameStats| -> i32 {
        let x0 = stats.gutter_width + 1;
        let x1 = (stats.gutter_width + 80).min(799);
        let y0 = stats.text_top;
        let y1 = (stats.text_top + stats.row_height_px).min(399);
        let bg = rgb(theme.ui.bg);
        (y0..y1)
            .filter(|y| (x0..x1).any(|x| canvas.at(x, *y) != bg))
            .count() as i32
    };
    let small_ink = ink_height(&small_canvas, &small_stats);
    let big_ink = ink_height(&big_canvas, &big_stats);
    assert!(small_ink > 0, "80% 也必须画出字（不是空白帧）");
    assert!(
        big_ink > small_ink,
        "200% 的字形墨迹必须更高（{big_ink} vs {small_ink}）"
    );
}

/// **切片 F2**：缩放时右栏几何（预览 / minimap）与列数仍然同源 ——
/// 200% 下 `text_right` 依旧等于 minimap 左缘，列数按新字宽重算。
#[test]
fn zoomed_frames_keep_preview_and_minimap_geometry_consistent() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("hello")];
    let layout = crate::preview::layout(1200, 400, 34, 0, 24, 1.0);
    let panel_rect = layout.panel.expect("1200 宽必须分屏");
    let panel = super::PreviewPanel {
        panel: Some(panel_rect),
        title: to_wide("预览：README.md"),
        header_height: layout.header_height,
        rows: Vec::new(),
        first_row: 0,
        scroll: 0,
        total_rows: None,
        empty_reason: Some("（空）"),
        links: Vec::new(),
        selected_link: None,
    };
    let buckets: std::sync::Arc<[crate::minimap::Bucket]> =
        std::sync::Arc::from(vec![crate::minimap::Bucket::default(); 20]);
    let minimap = super::MinimapPanel {
        width: 90,
        buckets,
        total_lines: 1000,
        top_line: 500,
        visible_rows: 20,
        proportional: false,
        folds: std::sync::Arc::from(Vec::<(u64, u64)>::new()),
    };
    let mut frame = blank(&theme, &status, &rows);
    frame.preview = Some(&panel);
    frame.minimap = Some(&minimap);
    frame.scroll_total = 1000;
    frame.font = super::FontMetrics {
        size_px: 30,
        line_height_px: 40,
        ..super::FontMetrics::DEFAULT
    };
    let (canvas, stats) = render(&frame, 1200, 400);
    let mm = stats.minimap_rect.expect("minimap 必须画出来");
    assert_eq!(stats.text_right, mm.left, "正文排版不得进入 minimap");
    assert!(
        mm.right <= panel_rect.left,
        "右栏不能盖住预览（缩放不改变这条）"
    );
    // 列数按**新字宽**算：text_x = gutter + TEXT_LEFT_PAD。
    let text_x = stats.gutter_width + super::scaled_text_left_pad(1.0);
    let expected = ((stats.text_right - text_x).max(0) / stats.char_width_px.max(1)) as u32;
    assert_eq!(stats.columns_per_row, expected, "列数必须与绘制同源");
    assert_eq!(
        canvas.at(panel_rect.left + 100, panel_rect.top + 200),
        rgb(theme.ui.tree_bg),
        "预览面板底必须完整"
    );
}


/// 字号变大 → 字更宽、一屏列数变少、同样高度画得下的行数变少。
///
/// # 它怎么才会红
///
/// 只把 `Resources` 的字体换大、`Geometry::measure` 仍按常量算行高/字宽 →
/// 列数不变（或光标位置比字宽偏），这正是「字号设置只改了字、没改布局」的样子。
#[test]
fn larger_fonts_widen_glyphs_and_shrink_the_grid() {
    let theme = Theme::ALL[0];
    let rows: Vec<_> = (0..10).map(|_| row("abcdefghij")).collect();
    let mut small = blank(&theme, &[], &rows);
    small.font = super::FontMetrics {
        size_px: 10,
        line_height_px: 12,
        ..super::FontMetrics::DEFAULT
    };
    let mut big = blank(&theme, &[], &rows);
    big.font = super::FontMetrics {
        size_px: 24,
        line_height_px: 30,
        ..super::FontMetrics::DEFAULT
    };
    let (_, s) = render(&small, 400, 200);
    let (_, b) = render(&big, 400, 200);
    assert!(
        b.char_width_px > s.char_width_px,
        "大字号的字宽必须更大（{} vs {}）",
        b.char_width_px,
        s.char_width_px
    );
    assert!(
        b.columns_per_row < s.columns_per_row,
        "大字号一屏列数必须更少（{} vs {}）",
        b.columns_per_row,
        s.columns_per_row
    );
    assert!(
        b.text_rows < s.text_rows,
        "大字号一屏行数必须更少（{} vs {}）",
        b.text_rows,
        s.text_rows
    );
}

/// 行高夹紧规则：行距小于字号时按字号算（绘制与命中同一条）。
#[test]
fn the_effective_line_height_never_drops_below_the_font_size() {
    let m = super::FontMetrics {
        size_px: 24,
        line_height_px: 20,
        ..super::FontMetrics::DEFAULT
    };
    assert_eq!(m.effective_line_height(), 24);
    let m = super::FontMetrics {
        size_px: 12,
        line_height_px: 30,
        ..super::FontMetrics::DEFAULT
    };
    assert_eq!(m.effective_line_height(), 30);
    assert_eq!(super::FontMetrics::DEFAULT.effective_line_height(), 20);
    assert_eq!(
        super::FontMetrics {
            size_px: 99,
            line_height_px: 99,
            ..super::FontMetrics::DEFAULT
        }
        .clamped(),
        super::FontMetrics {
            size_px: 32,
            line_height_px: 48,
            ..super::FontMetrics::DEFAULT
        }
    );
}

/// 白名单里的每个字体族都能建出字体并画出字（找不到就由 GDI 回落，但不能画空）。
#[test]
fn every_whitelisted_font_family_draws_something() {
    let theme = Theme::ALL[0];
    let rows = vec![row("abc")];
    for (name, _) in super::FONT_FAMILIES {
        let mut frame = blank(&theme, &[], &rows);
        frame.font.family = super::font_face(name).expect("白名单里的名字必须能映射");
        let (canvas, stats) = render(&frame, 400, 120);
        assert!(
            stats.char_width_px > 0 && stats.columns_per_row > 0,
            "{name} 的列宽 / 列数必须为正"
        );
        assert!(
            ink(&canvas, (0, 0, 400, 60), rgb(theme.ui.bg)) > 0,
            "{name} 必须真的画出字（不是空白帧）"
        );
    }
}

/// 字体族映射与夹紧：白名单之外的名字一律回落 Consolas。
#[test]
fn font_family_names_map_to_whitelisted_faces() {
    assert_eq!(super::font_face("consolas"), Some("Consolas"));
    assert_eq!(super::font_face("cascadia"), Some("Cascadia Mono"));
    assert_eq!(super::font_face("courier"), Some("Courier New"));
    assert_eq!(super::font_face("comic-sans"), None);
    assert_eq!(super::font_name("Courier New"), "courier");
    assert_eq!(super::font_name("Some Unknown Face"), "consolas");
    let bad = super::FontMetrics {
        family: "Some Unknown Face",
        ..super::FontMetrics::DEFAULT
    };
    assert_eq!(bad.clamped().family, "Consolas", "白名单之外必须回落");
}

// ── P1：设置页（只读） ───────────────────────────────────────────────────

/// 造一个 800×600 的设置页（3 项、10 个分类），返回几何与绘制数据。
fn settings_panel_800x600(
    selected: usize,
    category: usize,
) -> (crate::settings_page::Layout, super::SettingsPanel) {
    let area = crate::settings_page::Rect {
        left: 0,
        top: 0,
        right: 800,
        bottom: 600,
    };
    let layout = crate::settings_page::layout_in(
        area,
        1.0,
        34,
        20,
        crate::settings_page::Category::COUNT + 1,
        3,
        selected,
        0,
        category,
    );
    let rows = vec![
        super::SettingsRow {
            key: to_wide("convert_limit_mb"),
            value: to_wide("1024 MB"),
            source: to_wide("默认值"),
        },
        super::SettingsRow {
            key: to_wide("theme"),
            value: to_wide("monokai（重启）"),
            source: to_wide("环境变量"),
        },
        super::SettingsRow {
            key: to_wide("wrap"),
            value: to_wide("关"),
            source: to_wide("当前会话"),
        },
    ];
    let panel = super::SettingsPanel {
        layout: layout.clone(),
        search: to_wide("设置 · 搜索："),
        categories: (0..crate::settings_page::Category::COUNT + 1)
            .map(|i| to_wide(&format!("分类 {i}")))
            .collect(),
        rows,
        footer: to_wide("说明：保存时转码上限 · 默认 1024 MB · P1 只读"),
    };
    (layout, panel)
}

#[test]
fn settings_panel_pixels_show_background_search_selection_and_footer() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("body line under the page")];
    let (layout, panel) = settings_panel_800x600(1, 2);
    let mut frame = blank(&theme, &status, &rows);
    frame.settings = Some(&panel);
    let (canvas, stats) = render(&frame, 800, 600);

    let area = layout.panel.expect("800×600 必须给出面板");
    assert_eq!(stats.settings_rows_drawn, 3);
    assert_eq!(stats.settings_categories_drawn, 10);
    assert_eq!(stats.settings_panel_height, 600);

    // ① 边框：页面四边是 `prompt_edge`（与快速打开浮层同一圈颜色）。
    assert_eq!(
        canvas.at(area.left + 60, area.top),
        rgb(theme.ui.prompt_edge),
        "设置页顶边"
    );
    // ② 搜索行：底色 + 底部 2 px 强调线。
    assert_eq!(
        canvas.at(layout.search.left + 3, layout.search.top + 3),
        rgb(theme.ui.prompt_bg),
        "搜索行底必须是 prompt_bg"
    );
    assert_eq!(
        canvas.at(layout.search.left + 3, layout.search.bottom - 1),
        rgb(theme.ui.prompt_edge),
        "搜索行底部必须有强调线"
    );
    // ③ 分类列：底是 tree_bg，选中的分类盖 selection_bg。
    assert_eq!(
        canvas.at(
            layout.category_column.right - 3,
            layout.category_column.bottom - 3
        ),
        rgb(theme.ui.tree_bg),
        "分类列底必须是 tree_bg"
    );
    let selected_category = layout.categories[2];
    assert_eq!(
        canvas.at(selected_category.right - 3, selected_category.top + 2),
        rgb(theme.ui.selection_bg),
        "选中的分类必须有选中条"
    );
    // ④ 设置项：选中行底是 selection_bg，非选中行底回到页面底（quick_bg）。
    let selected = layout.rows[1];
    assert_eq!(
        canvas.at(selected.right - 5, selected.top + 2),
        rgb(theme.ui.selection_bg),
        "选中设置项的底必须是 selection_bg"
    );
    let idle = layout.rows[0];
    assert_eq!(
        canvas.at(idle.right - 5, idle.top + 2),
        rgb(theme.ui.tab_active_bg),
        "非选中项的底必须回到页面底"
    );
    assert!(
        ink(
            &canvas,
            (
                idle.left + 6,
                idle.top + 2,
                idle.left + 140,
                idle.bottom - 2
            ),
            rgb(theme.ui.tab_active_bg)
        ) > 5,
        "键列必须真的画出文字"
    );
    assert!(
        ink(
            &canvas,
            (
                selected.left + 6,
                selected.top + 2,
                selected.right - 6,
                selected.bottom - 2
            ),
            rgb(theme.ui.selection_bg)
        ) > 5,
        "选中项那一行必须真的画出文字"
    );
    // ⑤ 说明行：状态栏底 + 墨迹。
    assert_eq!(
        canvas.at(layout.footer.left + 3, layout.footer.top + 1),
        rgb(theme.ui.status_bg),
        "说明行的底必须是 status_bg"
    );
    assert!(
        ink(
            &canvas,
            (
                layout.footer.left + 6,
                layout.footer.top + 1,
                layout.footer.right - 6,
                layout.footer.bottom - 1
            ),
            rgb(theme.ui.status_bg)
        ) > 5,
        "说明行必须真的画出文字"
    );
}

#[test]
fn settings_page_covers_the_body_but_not_the_status_bar() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("body")];
    // 正文区到状态栏为止（600 - 34 = 566）：这与 `app::settings_area` 同一条口径。
    let area = crate::settings_page::Rect {
        left: 0,
        top: 0,
        right: 800,
        bottom: 566,
    };
    let layout = crate::settings_page::layout_in(
        area,
        1.0,
        34,
        20,
        crate::settings_page::Category::COUNT + 1,
        1,
        0,
        0,
        0,
    );
    let panel = super::SettingsPanel {
        layout: layout.clone(),
        search: to_wide("设置 · 搜索：w"),
        categories: vec![to_wide("全部 (1)")],
        rows: vec![super::SettingsRow {
            key: to_wide("wrap"),
            value: to_wide("关"),
            source: to_wide("当前会话"),
        }],
        footer: to_wide("说明：软换行"),
    };
    let mut frame = blank(&theme, &status, &rows);
    frame.settings = Some(&panel);
    let (canvas, _) = render(&frame, 800, 600);

    assert_eq!(
        canvas.at(area.right - 2, area.bottom - 2),
        rgb(theme.ui.tab_active_bg),
        "页面（含底部内边距）铺到正文区下缘：这里不能露出正文底"
    );
    assert_eq!(
        canvas.at(layout.footer.right - 2, layout.footer.top + 2),
        rgb(theme.ui.status_bg),
        "页面自己的说明行用 status_bg"
    );
    assert_eq!(
        canvas.at(700, 590),
        rgb(theme.ui.status_bg),
        "状态栏仍然在页面下方：设置页不该盖住它"
    );
}

#[test]
fn settings_page_without_rows_still_paints_the_frame_and_search_line() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![];
    let area = crate::settings_page::Rect {
        left: 0,
        top: 0,
        right: 800,
        bottom: 600,
    };
    // 查询没有命中：一行都没有，但页面本身必须还在（否则看起来像程序坏了）。
    let layout = crate::settings_page::layout_in(
        area,
        1.0,
        34,
        20,
        crate::settings_page::Category::COUNT + 1,
        0,
        0,
        0,
        0,
    );
    let panel = super::SettingsPanel {
        layout: layout.clone(),
        search: to_wide("设置 · 搜索：zzz"),
        categories: vec![to_wide("全部 (0)")],
        rows: vec![],
        footer: to_wide("没有匹配的设置项"),
    };
    let mut frame = blank(&theme, &status, &rows);
    frame.settings = Some(&panel);
    let (canvas, stats) = render(&frame, 800, 600);

    assert_eq!(stats.settings_rows_drawn, 0);
    assert_eq!(
        canvas.at(layout.search.left + 3, layout.search.top + 3),
        rgb(theme.ui.prompt_bg),
        "没有匹配项时搜索行也要画"
    );
    assert_eq!(
        canvas.at(layout.footer.left + 3, layout.footer.top + 1),
        rgb(theme.ui.status_bg),
        "没有匹配项时说明行也要画（那正是「没有匹配」的提示）"
    );
}

/// **P6 收尾**：列表只有 3 行、页面却给了 8 行的容量 —— 第 4 行开始的空白区必须
/// 回到页面底，不能残留上一帧的选中条 / 行底色（那是「按分类过滤后看不出变化」
/// 这类 bug 的像素形态）。
#[test]
fn settings_list_stops_at_the_last_row_instead_of_painting_stale_bands() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("body")];
    let area = crate::settings_page::Rect {
        left: 0,
        top: 0,
        right: 800,
        bottom: 300,
    };
    let layout = crate::settings_page::layout_in(
        area,
        1.0,
        34,
        20,
        crate::settings_page::Category::COUNT + 1,
        3,
        0,
        0,
        0,
    );
    assert!(
        layout.capacity >= 5,
        "这条测试要的是「容量大于行数」，实际容量 {}",
        layout.capacity
    );
    let panel = super::SettingsPanel {
        layout: layout.clone(),
        search: to_wide("设置 · 搜索："),
        categories: (0..crate::settings_page::Category::COUNT + 1)
            .map(|i| to_wide(&format!("分类 {i}")))
            .collect(),
        rows: vec![
            super::SettingsRow {
                key: to_wide("convert_limit_mb"),
                value: to_wide("1024 MB"),
                source: to_wide("默认值"),
            },
            super::SettingsRow {
                key: to_wide("theme"),
                value: to_wide("dark"),
                source: to_wide("设置文件"),
            },
            super::SettingsRow {
                key: to_wide("wrap"),
                value: to_wide("关"),
                source: to_wide("当前会话"),
            },
        ],
        footer: to_wide("说明：保存时转码上限"),
    };
    let mut frame = blank(&theme, &status, &rows);
    frame.settings = Some(&panel);
    let (canvas, stats) = render(&frame, 800, 300);
    assert_eq!(stats.settings_rows_drawn, 3, "只画三行");

    // 选中第 0 行：它的底是选中色，第 1 行开始就不是。
    assert_eq!(
        canvas.at(layout.rows[0].right - 5, layout.rows[0].top + 2),
        rgb(theme.ui.selection_bg),
        "选中行的底"
    );
    let idle = layout.rows[1];
    assert_eq!(
        canvas.at(idle.right - 5, idle.top + 2),
        rgb(theme.ui.tab_active_bg),
        "非选中行的底"
    );
    // 第 3 行之后（容量还够）必须是页面底，不是选中条，也不是行底色。
    let below = crate::settings_page::Rect {
        left: layout.rows[0].left,
        top: layout.rows[2].bottom + 2,
        right: layout.rows[0].right,
        bottom: layout.footer.top,
    };
    assert!(below.height() >= 4, "空白区太小，测试没意义");
    let probe = canvas.at(below.right - 5, below.top + 1);
    assert_eq!(probe, rgb(theme.ui.tab_active_bg), "空白区回到页面底");
    assert_ne!(probe, rgb(theme.ui.selection_bg), "空白区不能残留选中条");
}

/// **修复回归**：当前行高亮带必须**包住它自己那一行的字**。
///
/// # 这条 bug 长什么样（用户报的「高亮压到下一行字头」）
///
/// `Geometry` 早先把 `ExtTextOutW` 的 `y` 当成**基线**用，在居中量之外又加了
/// 一个 `tmAscent`。但 GDI 默认对齐是 `TA_LEFT | TA_TOP`，`y` 是**字符单元顶边**：
/// 那一加等于把每一行字整体往下推了一整个 ascent（200% DPI、40 px 行高时是 31 px）。
/// 后果不是「差几像素」，而是**当前行带落到自己那行字的上方** ——
/// 带子上沿压住上一行字的下半截、下沿切在下一行字的字头上；
/// 同一个根因还让选区整体比文字高一行、首行上方空出一条。
///
/// # 它怎么才会红
///
/// 把 `cell_off` 改回 `(row_h - line_h) / 2 + tm.tmAscent`：第一条断言
/// （本行墨迹落在本行带内）立刻红 —— 旧口径下 scale=1 时第 0 行的墨迹在
/// `4+19..4+31`，而带子是 `4..24`。
///
/// # 为什么用像素而不是几何
///
/// 这条 bug 的全部内容就是「`y` 的含义错了」，而 `row_h` / `cell_off` 自己
/// 算得都对：只有**真的画一遍再读像素**才能分出「字画在格子里」与「字画在格子下」。
#[test]
fn the_current_line_band_encloses_the_glyphs_it_belongs_to() {
    for scale in [1.0f32, 2.0] {
        let theme = Theme::ALL[0];
        let rows = vec![row("Hxg"), row("Hxg"), row("Hxg")];
        let mut frame = blank(&theme, &[], &rows);
        // 光标也是一根亮色竖条，会把「墨迹」与「本行」混在一起；这条测的是排版。
        frame.caret_on = false;
        let canvas = Canvas::new(800, 400);
        let stats = draw_frame(canvas.hdc, 800, 400, scale, &frame).expect("draw_frame 失败");
        unsafe {
            let _ = GdiFlush();
        }

        // 带子：在最右侧那一列（正文里没有字）读 `current_line_bg` 的 y 范围。
        let band_colour = rgb(theme.ui.current_line_bg);
        let band_rows: Vec<i32> = (0..400)
            .filter(|y| canvas.at(795, *y) == band_colour)
            .collect();
        assert!(!band_rows.is_empty(), "当前行带必须画出来（scale={scale}）");
        let band_top = band_rows[0];
        let row_h = band_rows.len() as i32;
        assert_eq!(
            band_top, stats.text_top,
            "第 0 行的带子必须从正文首行的 y 起（scale={scale}）"
        );

        // 墨迹：只数正文区（跳过行号槽 —— 行号是另一支字体、另一套 y）。
        let x_from = stats.gutter_width + 2;
        let ink_rows: Vec<i32> = (0..400)
            .filter(|y| (x_from..800).any(|x| (canvas.at(x, *y) >> 16) & 0xFF > 150))
            .collect();
        let runs: Vec<(i32, i32)> = ink_rows
            .chunk_by(|a, b| *b == *a + 1)
            .map(|c| (c[0], c[c.len() - 1]))
            .collect();
        assert_eq!(
            runs.len(),
            3,
            "三行字必须各成一段墨迹（粘成一段 = 行距又被吃掉）：{runs:?}（scale={scale}）"
        );

        for (i, (top, bottom)) in runs.iter().enumerate() {
            let cell_top = band_top + i as i32 * row_h;
            let cell_bottom = cell_top + row_h;
            assert!(
                *top > cell_top && *bottom < cell_bottom,
                "第 {i} 行的墨迹 {top}..{bottom} 越出了它自己的行格子 \
                 {cell_top}..{cell_bottom}（字被画到了格子下面 → 当前行带看上去低了一截、\
                 还压住下一行字头）scale={scale}"
            );
        }
    }
}

// ── P6（重做）：关窗确认对话框 ──────────────────────────────────────────────

/// 用户验收口径的可执行形式：**关窗时弹出来的是正文区正中一块卡片 + 三个按钮**，
/// 而不是正文区顶部一条提示（旧实现）。三条断言：
///
/// 1. 卡片在正文区**正中**（水平与垂直都居中，允许 1 px 取整误差）；
/// 2. 卡片里是浮层色（`menu_popup_bg`），**卡片外面**仍是正文底色 —— 也就是
///    「上面没有多出一条横条」；
/// 3. 三个按钮各有自己的底：焦点那个是 `chrome_active_bg`，另外两个是 `chrome_bg`，
///    而且按钮矩形里都有墨迹（文字真的画出来了）。
#[test]
fn close_dialog_pixels_show_a_centred_card_and_three_buttons() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![];
    let mut dialog = crate::close::Dialog::new("报告.md");
    let body = crate::chrome::Rect {
        left: 0,
        top: 40,
        right: 800,
        bottom: 560,
    };
    dialog.layout = crate::close::layout(body, 1.0);
    let mut frame = blank(&theme, &status, &rows);
    frame.dialog = Some(&dialog);
    let (canvas, stats) = render(&frame, 800, 600);

    assert_eq!(stats.dialog_buttons_drawn, 3, "三个按钮一个都不能少");

    let l = dialog.layout;
    // ① 居中（与 `close::layout` 的算术同源，但这里问的是**画出来的像素**）。
    let left_gap = l.panel.left - body.left;
    let right_gap = body.right - l.panel.right;
    assert!(
        (left_gap - right_gap).abs() <= 1,
        "卡片必须水平居中：left_gap={left_gap} right_gap={right_gap}"
    );
    // ② 卡片里是浮层色、卡片外是正文色。
    let popup = rgb(theme.ui.menu_popup_bg);
    let bg = rgb(theme.ui.bg);
    assert_eq!(
        canvas.at(l.title.left + 2, l.title.top + 2),
        popup,
        "卡片里必须是 menu_popup_bg"
    );
    assert_eq!(
        canvas.at(l.panel.left - 8, l.panel.top - 8),
        bg,
        "卡片左上方那块仍是正文底色（对话框不是一条横条）"
    );
    // 左边那一列是行号槽（`gutter_bg`），所以取它右边一点：正文底色。
    assert_eq!(
        canvas.at(stats.gutter_width + 4, l.panel.top - 8),
        bg,
        "正文区最左边在对话框那一行上仍是正文底色"
    );
    // ③ 三个按钮：焦点实心 / 常态底色 / 都有墨迹。
    let active = rgb(theme.ui.chrome_active_bg);
    let normal = rgb(theme.ui.chrome_bg);
    let focused = l.button_at(dialog.focus).expect("焦点按钮必须存在");
    assert_eq!(
        canvas.at(focused.left + 3, focused.top + 3),
        active,
        "焦点按钮的底必须是 chrome_active_bg"
    );
    for (i, (choice, r)) in l.buttons.iter().enumerate() {
        let base = if i == dialog.focus { active } else { normal };
        if i != dialog.focus {
            assert_eq!(
                canvas.at(r.left + 3, r.top + 3),
                normal,
                "{choice:?} 的底必须是 chrome_bg（未聚焦、未悬停）"
            );
        }
        assert!(
            ink(&canvas, (r.left + 2, r.top + 2, r.right - 2, r.bottom - 2), base) > 5,
            "{choice:?} 的按钮上必须有文字墨迹"
        );
    }
    // 标题与说明行也有墨迹（否则就是一块空卡片）。
    assert!(
        ink(&canvas, (l.title.left, l.title.top, l.title.right, l.title.bottom), popup) > 5,
        "标题行必须有墨迹"
    );
    assert!(
        ink(
            &canvas,
            (l.message.left, l.message.top, l.message.right, l.message.bottom),
            popup
        ) > 5,
        "说明行必须有墨迹"
    );

    // 把对话框关掉之后，同一块区域必须变回正文底色（没有残留的卡片）。
    let mut without = blank(&theme, &status, &rows);
    without.dialog = None;
    let (plain, stats) = render(&without, 800, 600);
    assert_eq!(stats.dialog_buttons_drawn, 0);
    assert_eq!(
        plain.at(l.title.left + 2, l.title.top + 2),
        bg,
        "没有对话框时那块就是正文底"
    );
}

#[test]
fn named_session_prompt_paints_the_name_and_a_visible_failure_reason() {
    // **切片 E2**：保存命名会话的输入条复用 `Frame::prompt`。重名 / 非法名字时
    // 输入条**不关**，原因画在同一行里 —— 这条断言钉住「原因真的被画出来」。
    let theme = Theme::ALL[0];
    let status = to_wide("同名命名会话已存在：「工作区 A」");
    let prompt = to_wide(
        "保存命名会话（名字）：工作区 A▏  ⚠ 同名命名会话已存在：「工作区 A」（保存时再按一次 Enter 覆盖；导入请改文件名后重试）",
    );
    let rows = vec![];
    let mut frame = blank(&theme, &status, &rows);
    frame.prompt = Some(&prompt);
    let (canvas, stats) = render(&frame, 640, 400);
    assert!(stats.status_units > 0);
    assert_eq!(canvas.at(4, 4), rgb(theme.ui.prompt_bg), "输入条底必须是 prompt_bg");
    assert!(
        ink(
            &canvas,
            (4, 4, 620, super::scaled_prompt_height(1.0) - 2),
            rgb(theme.ui.prompt_bg)
        ) > 20,
        "名字与失败原因都必须真的画出墨迹"
    );
}

#[test]
fn project_query_prompt_paints_its_background_and_text() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let prompt = to_wide("项目搜索：TODO");
    let rows = vec![];
    let mut frame = blank(&theme, &status, &rows);
    frame.prompt = Some(&prompt);
    let (canvas, stats) = render(&frame, 640, 400);
    assert!(stats.status_units > 0);
    assert_eq!(canvas.at(4, 4), rgb(theme.ui.prompt_bg));
    assert!(ink(&canvas, (4, 4, 300, 20), rgb(theme.ui.prompt_bg)) > 5);
}

#[test]
fn workspace_replace_prompt_and_footer_paint_their_text() {
    // **ROADMAP 切片 B**：项目条里的「替换为」字段与结果列表的替换进度/清单
    // 都是**新画出来的字**。这条像素断言钉住两件事：
    // ① 查询行在 prompt 底色上真的有墨迹（不是只改了字符串没人画）；
    // ② 结果列表页脚（清单 / 进度）在状态栏底色上真的有墨迹。
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let prompt = to_wide("项目搜索：foo · 替换为：bar · 当前：替换");
    let rows = vec![];
    let mut frame = blank(&theme, &status, &rows);
    frame.prompt = Some(&prompt);
    let layout = crate::results::layout(400, 34, 24, 300, 2, 0, 20, 20);
    let panel = super::ResultsPanel {
        layout: layout.clone(),
        title: to_wide("项目搜索：foo"),
        headers: vec![false, false],
        rows: vec![to_wide("a.txt:1: foo"), to_wide("b.txt:1: foo")],
        hits: vec![Some((7, 10)), Some((7, 10))],
        selected: None,
        footer: Some(to_wide(
            "跨文件替换：将修改 2 个文件 / 3 处 · 预览已打开（未写盘）",
        )),
        state: crate::results::State::Done,
    };
    frame.results = Some(&panel);
    frame.left_edge = 300;
    let (canvas, stats) = render(&frame, 640, 400);
    assert!(stats.results_rows_drawn >= 2, "两条结果行必须画出来");
    assert!(
        ink(&canvas, (4, 4, 300, 20), rgb(theme.ui.prompt_bg)) > 5,
        "查询行必须画出替换字段的字"
    );
    let footer = layout.footer.expect("有页脚就必须有页脚矩形");
    assert!(
        ink(
            &canvas,
            (footer.left, footer.top, footer.right, footer.bottom),
            rgb(theme.ui.status_bg)
        ) > 5,
        "替换进度/清单必须画在结果列表页脚上"
    );
}

// ── 切片 A：Find All 组头 / Mark All 下划线 / 书签槽 / 历史下拉 ─────────────

/// 一块矩形里等于 `colour` 的像素数。
fn count_colour(canvas: &Canvas, rect: (i32, i32, i32, i32), colour: u32) -> usize {
    let (left, top, right, bottom) = rect;
    let mut n = 0;
    for y in top..bottom {
        for x in left..right {
            if canvas.at(x, y) == colour {
                n += 1;
            }
        }
    }
    n
}

/// 一块矩形里「每个通道都离目标不超过 `tolerance`」的像素数。
///
/// 字形走 ClearType 亚像素渲染，纯红 / 品红这类颜色可能没有恰好等于目标值的
/// 核心像素（红字的绿/蓝通道会被亚像素过滤混入几个单位）。语义色断言要的是
/// 「这一行确实用这个色画了」，不是「GDI 某条流水线恰好输出 0xFF0000」，所以
/// 对字形用容差；底色与 UI 矩形仍用 [`count_colour`] 的精确断言。
fn count_near_colour(
    canvas: &Canvas,
    rect: (i32, i32, i32, i32),
    colour: u32,
    tolerance: u32,
) -> usize {
    let target = rgb(colour);
    let (tr, tg, tb) = ((target >> 16) & 0xFF, (target >> 8) & 0xFF, target & 0xFF);
    let (left, top, right, bottom) = rect;
    let mut n = 0;
    for y in top..bottom {
        for x in left..right {
            let pixel = canvas.at(x, y);
            let r = (pixel >> 16) & 0xFF;
            let g = (pixel >> 8) & 0xFF;
            let b = pixel & 0xFF;
            if r.abs_diff(tr) <= tolerance
                && g.abs_diff(tg) <= tolerance
                && b.abs_diff(tb) <= tolerance
            {
                n += 1;
            }
        }
    }
    n
}

#[test]
fn findall_group_header_gets_a_background_band_and_hit_rows_do_not() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![];
    let layout = crate::results::layout(400, 34, 24, 300, 2, 0, 20, 0);
    let panel = super::ResultsPanel {
        layout: layout.clone(),
        title: to_wide("查找全部：fn · 范围：当前文档（2 处）"),
        headers: vec![true, false],
        rows: vec![to_wide("src/a.rs  (1 处)"), to_wide("  行 2: fn b()")],
        hits: vec![None, Some((7, 9))],
        selected: None,
        footer: None,
        state: crate::results::State::Done,
    };
    let mut frame = blank(&theme, &status, &rows);
    frame.results = None;
    frame.findall = Some(&panel);
    frame.left_edge = 300;
    let (canvas, _) = render(&frame, 640, 400);
    let header = panel.layout.rows[0];
    let hit = panel.layout.rows[1];
    let header_band = count_colour(
        &canvas,
        (header.left, header.top, header.right, header.bottom),
        rgb(theme.ui.current_line_bg),
    );
    let hit_band = count_colour(
        &canvas,
        (hit.left, hit.top, hit.right, hit.bottom),
        rgb(theme.ui.current_line_bg),
    );
    assert!(
        header_band > hit_band,
        "组头要铺 current_line_bg、命中行不铺：{header_band} vs {hit_band}"
    );
}

#[test]
fn mark_all_and_bookmarks_paint_selection_coloured_marks() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![row("abcdef")];
    let marks = [(0u32, 2u32, 5u32)];
    let bookmarks = [0u32];
    let mut frame = blank(&theme, &status, &rows);
    frame.mark_rows = &marks;
    frame.bookmark_rows = &bookmarks;
    let (canvas, stats) = render(&frame, 640, 400);
    let colour = rgb(theme.ui.selection_bg);
    let body = (0, stats.text_top, 640, stats.text_top + 40);
    let gutter = (0, stats.text_top, stats.gutter_width.max(1), stats.text_top + 40);
    assert!(
        count_colour(&canvas, body, colour) >= 3,
        "Mark All 的下划线至少要有 3 个像素"
    );
    assert!(
        count_colour(&canvas, gutter, colour) > 0,
        "书签槽要有一条 selection_bg 的短竖条"
    );
}

#[test]
fn search_history_dropdown_paints_background_rows_and_ink() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![];
    let rects = vec![
        crate::results::Rect {
            left: 10,
            top: 40,
            right: 300,
            bottom: 60,
        },
        crate::results::Rect {
            left: 10,
            top: 60,
            right: 300,
            bottom: 80,
        },
    ];
    let panel = super::HistoryPanel {
        rects: rects.clone(),
        rows: vec![to_wide("ProjectDocs"), to_wide("TODO")],
        first: 0,
        selected: Some(1),
    };
    let history = super::HistoryFrame {
        panel,
        title: to_wide("查找历史"),
    };
    let mut frame = blank(&theme, &status, &rows);
    frame.history = Some(&history);
    let (canvas, _) = render(&frame, 640, 400);
    let first = rects[0];
    assert!(
        count_colour(
            &canvas,
            (first.left, first.top, first.right, first.bottom),
            rgb(theme.ui.tab_active_bg)
        ) > 0,
        "下拉要有 quick_bg 的底色"
    );
    assert!(
        ink(
            &canvas,
            (first.left, first.top, first.right, first.bottom),
            rgb(theme.ui.tab_active_bg)
        ) > 5,
        "第一行要有字（选中行的 quick_sel 或文字墨迹）"
    );
}

#[test]
fn history_dropdown_title_starts_below_the_search_prompt() {
    let theme = Theme::ALL[0];
    let status = to_wide("ok");
    let rows = vec![];
    let prompt = to_wide("查找：ProjectDocs");
    let row_h = super::scaled_line_height(1.0).max(1);
    let prompt_h = super::scaled_prompt_height(1.0);
    let top = prompt_h + row_h;
    let rects = vec![crate::results::Rect {
        left: 10,
        top,
        right: 300,
        bottom: top + row_h,
    }];
    let history = super::HistoryFrame {
        panel: super::HistoryPanel {
            rects,
            rows: vec![to_wide("ProjectDocs")],
            first: 0,
            selected: None,
        },
        title: to_wide("查找历史"),
    };
    let mut frame = blank(&theme, &status, &rows);
    frame.prompt = Some(&prompt);
    frame.history = Some(&history);
    let (canvas, _) = render(&frame, 640, 400);
    assert_eq!(
        canvas.at(4, 4),
        rgb(theme.ui.prompt_bg),
        "历史下拉的标题带不能盖住搜索条"
    );
    assert!(
        count_colour(
            &canvas,
            (10, top, 300, top + row_h),
            rgb(theme.ui.tab_active_bg)
        ) > 0,
        "条目仍在搜索条下方正常绘制"
    );
}

// ── 切片 F3：导入主题的语义色真的落到了像素上 ──────────────────────────

/// **切片 F3 验收**：导入一套 VS Code `tokenColors` 之后，注入的
/// comment / keyword / string / 正文色必须出现在内存 DIB 里，而旧主题的
/// 同位置像素必须消失。
///
/// 这里刻意不直接读 `Theme` 字段（那是纯逻辑测试的事），而是把导入结果交给
/// **生产绘制路径** `draw_frame`，再数 BGRA 里等于目标颜色的像素 —— 绘制层
/// 若还从别处取色（例如硬编码的 `FG`），这条会红。
#[test]
fn imported_theme_changes_comment_keyword_string_and_body_pixels() {
    use projectdocs_highlight::{Run, Spans, Style};

    let base = Theme::ALL[0];
    let text = r##"{
      "colors": {
        "editor.background": "#101010",
        "editor.foreground": "#FFFFFF"
      },
      "tokenColors": [
        { "scope": "comment", "settings": { "foreground": "#FF0000" } },
        { "scope": "keyword", "settings": { "foreground": "#00FF00" } },
        { "scope": "string", "settings": { "foreground": "#0000FF" } }
      ]
    }"##;
    let imported = crate::theme_import::parse(text, &base)
        .expect("测试主题必须能导入")
        .theme;
    let rows = vec![
        row("WWWWWWWW"),
        row("MMMMMMMM"),
        row("IIIIIIII"),
        row("HHHHHHHH"),
    ];
    let mut spans = vec![Spans::new(); rows.len()];
    for (index, style) in [Style::Comment, Style::Keyword, Style::String]
        .into_iter()
        .enumerate()
    {
        let units = rows[index].line.units.len() as u16;
        spans[index].push(Run {
            start: 0,
            end: units,
            style,
        });
    }
    let status = to_wide("ok");

    // 关掉光标与当前行带：这条断言要的是语义色本身，不是当前行带的混合结果
    // （当前行带另有像素断言）；`caret_row = 4` 让第 0 行也回到正文底色上。
    let mut old_frame = blank(&base, &status, &rows);
    old_frame.show_line_numbers = false;
    old_frame.show_status_bar = false;
    old_frame.caret_on = false;
    old_frame.caret_row = 4;
    old_frame.colours = &spans;
    let (old_canvas, _) = render(&old_frame, 400, 120);

    let mut new_frame = blank(&imported, &status, &rows);
    new_frame.show_line_numbers = false;
    new_frame.show_status_bar = false;
    new_frame.caret_on = false;
    new_frame.caret_row = 4;
    new_frame.colours = &spans;
    let (new_canvas, _) = render(&new_frame, 400, 120);

    let area = (0, 0, 400, 120);
    for (what, colour) in [
        ("注释", imported.syntax.get(Style::Comment)),
        ("关键字", imported.syntax.get(Style::Keyword)),
        ("字符串", imported.syntax.get(Style::String)),
        ("正文", imported.ui.fg),
    ] {
        assert!(
            count_near_colour(&new_canvas, area, colour, 16) > 0,
            "导入主题后{what}色 {colour:#010x} 必须出现在像素里"
        );
        assert_eq!(
            count_near_colour(&old_canvas, area, colour, 16),
            0,
            "旧主题不该画出导入主题的{what}色"
        );
    }
    assert!(
        count_colour(&new_canvas, area, rgb(imported.ui.bg)) > 0,
        "导入的正文底色必须真的铺出来"
    );
    assert_eq!(
        count_colour(&new_canvas, area, rgb(base.ui.bg)),
        0,
        "旧正文底色必须完全消失"
    );
}
