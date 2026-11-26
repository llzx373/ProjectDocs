//! **阶段六批次 4（FR-8.6）**：工具栏的纯几何与按钮表。
//!
//! # 这个模块为什么零 Win32
//!
//! 它只做三件事：八个按钮的**常量宽度**、收缩顺序、命中。三者都能在
//! `cargo test` 里断言 —— 尤其「hover 时按钮不位移」这条：宽度一旦来自
//! `GetTextExtentPoint32W`，同一个按钮在两种字体状态下就会有两个矩形，
//! 而 hover 恰好会换字体（加粗）或换底色，用户会看到按钮在指针下抖。
//!
//! 图标也只是**折线数据**：`Icon::strokes()` 给 16×16 网格里的线段，绘制层用
//! `MoveToEx/LineTo` 画。于是「图标至少两段、全部落在 16×16 内」是一条纯数据断言。
//!
//! # 收缩顺序（FR-8.6.7）
//!
//! ```text
//! ① 路径条先消失（它只是「看全路径」的便利，不是功能）
//! ② 仍放不下：从右端整组 / 整按钮让出（不切半个按钮）
//! ③ 任何时候都不出现「只有图标」的按钮（FR-8.6.8：文字标签始终显示）
//! ```

use crate::chrome::Rect;
use crate::commands::Command;

/// 按钮左右内边距（逻辑像素，96 DPI）。
pub(crate) const BUTTON_PAD_X: i32 = 6;
/// 图标边长（逻辑像素）。
pub(crate) const ICON_SIZE: i32 = 16;
/// 图标与文字之间的间隔。
pub(crate) const ICON_GAP: i32 = 4;
/// 按钮高度（逻辑像素；工具栏带高 30，上下各留 3）。
const BUTTON_H: i32 = 24;
/// 组间分隔线的宽度（1 px 线 + 两侧各 4 px 空白）。
const SEPARATOR_W: i32 = 9;
/// 工具栏内容与窗口左右缘的留白。
const TOOLBAR_PAD_X: i32 = 6;
/// 路径条的最小宽度（低于它就不显示 —— 一个只剩省略号的路径条没有信息量）。
const PATH_CHIP_MIN_W: i32 = 120;

/// 八个按钮的图标。**纯几何**：每个图标是若干条线段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Save,
    Undo,
    Redo,
    Tree,
    Wrap,
    Preview,
    Find,
    ProjectSearch,
}

/// 一个 16×16 图标的线段表（坐标是 0..=16，左上角原点）。
pub type Stroke = ((i8, i8), (i8, i8));

impl Icon {
    /// 这个图标的线段。全部落在 `0..=16` 里，且每个图标至少两段。
    pub fn strokes(self) -> &'static [Stroke] {
        match self {
            // 软盘：外框 + 上沿缺口 + 下方标签框。
            Icon::Save => &[
                ((2, 2), (12, 2)),
                ((12, 2), (14, 4)),
                ((14, 4), (14, 14)),
                ((14, 14), (2, 14)),
                ((2, 14), (2, 2)),
                ((5, 2), (5, 6)),
                ((5, 6), (11, 6)),
                ((11, 6), (11, 2)),
                ((5, 10), (11, 10)),
                ((11, 10), (11, 13)),
                ((11, 13), (5, 13)),
                ((5, 13), (5, 10)),
            ],
            // 撤销：左弯箭头 + 尾巴。
            Icon::Undo => &[
                ((6, 4), (2, 8)),
                ((2, 8), (6, 12)),
                ((2, 8), (10, 8)),
                ((10, 8), (13, 11)),
                ((10, 8), (13, 5)),
            ],
            // 重做：与撤销镜像。
            Icon::Redo => &[
                ((10, 4), (14, 8)),
                ((14, 8), (10, 12)),
                ((14, 8), (6, 8)),
                ((6, 8), (3, 11)),
                ((6, 8), (3, 5)),
            ],
            // 文件树：一根竖干 + 两个分支 + 三个节点。
            Icon::Tree => &[
                ((4, 2), (4, 13)),
                ((4, 6), (9, 6)),
                ((9, 6), (9, 5)),
                ((4, 11), (9, 11)),
                ((9, 11), (9, 10)),
                ((2, 2), (6, 2)),
                ((8, 4), (11, 4)),
                ((8, 9), (11, 9)),
            ],
            // 换行：一条长横线到右缘后向下折回。
            Icon::Wrap => &[
                ((2, 4), (13, 4)),
                ((13, 4), (13, 8)),
                ((13, 8), (4, 8)),
                ((4, 8), (7, 5)),
                ((4, 8), (7, 11)),
                ((2, 12), (11, 12)),
            ],
            // 预览：一页纸 + 一只眼睛。
            Icon::Preview => &[
                ((3, 2), (11, 2)),
                ((11, 2), (13, 4)),
                ((13, 4), (13, 13)),
                ((13, 13), (3, 13)),
                ((3, 13), (3, 2)),
                ((5, 7), (11, 7)),
                ((5, 10), (10, 10)),
            ],
            // 查找：放大镜。
            Icon::Find => &[
                ((7, 2), (11, 2)),
                ((11, 2), (13, 4)),
                ((13, 4), (13, 8)),
                ((13, 8), (11, 10)),
                ((11, 10), (7, 10)),
                ((7, 10), (5, 8)),
                ((5, 8), (5, 4)),
                ((5, 4), (7, 2)),
                ((11, 10), (14, 13)),
            ],
            // 项目搜索：文件夹 + 放大镜。
            Icon::ProjectSearch => &[
                ((2, 4), (2, 12)),
                ((2, 12), (9, 12)),
                ((2, 4), (6, 4)),
                ((6, 4), (7, 6)),
                ((7, 6), (9, 6)),
                ((9, 6), (9, 8)),
                ((10, 7), (12, 7)),
                ((12, 7), (13, 9)),
                ((13, 9), (11, 11)),
                ((11, 11), (9, 9)),
                ((9, 9), (10, 7)),
                ((12, 10), (14, 12)),
            ],
        }
    }
}

/// 工具栏上的一个按钮。宽度是**常量表**（`label_w` 来自 `menu::text_w` 的估算，
/// 不调 GDI）。
#[derive(Debug, Clone, Copy)]
pub struct Button {
    /// 点击时派发的命令（与菜单项同一个枚举）。
    pub command: Command,
    /// 中文标签（始终显示）。
    pub label: &'static str,
    /// 完整宽度（逻辑像素，96 DPI）。
    pub width: i32,
    /// 16×16 图标。
    pub icon: Icon,
    /// 这个按钮是否**开始一个新组**（组与组之间画一条分隔线）。
    pub group_start: bool,
}

/// 八个按钮，顺序 = 从左到右。
pub const BUTTONS: [Button; 8] = [
    Button {
        command: Command::Save,
        label: "保存",
        width: button_width("保存"),
        icon: Icon::Save,
        group_start: false,
    },
    Button {
        command: Command::Undo,
        label: "撤销",
        width: button_width("撤销"),
        icon: Icon::Undo,
        group_start: true,
    },
    Button {
        command: Command::Redo,
        label: "重做",
        width: button_width("重做"),
        icon: Icon::Redo,
        group_start: false,
    },
    Button {
        command: Command::ToggleSidebar,
        label: "文件树",
        width: button_width("文件树"),
        icon: Icon::Tree,
        group_start: true,
    },
    Button {
        command: Command::ToggleWrap,
        label: "换行",
        width: button_width("换行"),
        icon: Icon::Wrap,
        group_start: false,
    },
    Button {
        command: Command::TogglePreview,
        label: "预览",
        width: button_width("预览"),
        icon: Icon::Preview,
        group_start: false,
    },
    Button {
        command: Command::Find,
        label: "查找",
        width: button_width("查找"),
        icon: Icon::Find,
        group_start: true,
    },
    Button {
        command: Command::ProjectSearch,
        label: "项目搜索",
        width: button_width("项目搜索"),
        icon: Icon::ProjectSearch,
        group_start: false,
    },
];

/// 一个按钮的常量宽度：左右内边距 + 图标 + 间隔 + 标签。
const fn button_width(label: &str) -> i32 {
    BUTTON_PAD_X * 2 + ICON_SIZE + ICON_GAP + label_width(label)
}

/// 标签宽度的**估算**（与 `menu::text_w` 同一个口径：ASCII 7、CJK 13）。
///
/// 不调 `GetTextExtentPoint32W`：宽度必须与「这一帧字体是什么状态」无关，
/// 否则 hover 换字重时按钮会位移。
const fn label_width(label: &str) -> i32 {
    let bytes = label.as_bytes();
    let mut i = 0;
    let mut w = 0;
    while i < bytes.len() {
        // 非 ASCII 一律按 13（与 `menu::char_w` 相同）。
        if bytes[i] < 0x80 {
            w += 7;
            i += 1;
        } else {
            w += 13;
            // 跳过 UTF-8 续字节。
            i += 1;
            while i < bytes.len() && (bytes[i] & 0xC0) == 0x80 {
                i += 1;
            }
        }
    }
    w
}

/// 工具栏这一帧的布局。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Layout {
    /// 这一帧真的画出来的按钮（`(矩形, BUTTONS 下标)`）。
    pub buttons: Vec<(Rect, usize)>,
    /// 组间分隔线。
    pub separators: Vec<Rect>,
    /// 右端路径条（空矩形 = 不显示）。
    pub path_chip: Rect,
}

impl Layout {
    /// 命中：按钮 / 路径条 / 空白。
    pub fn hit(&self, x: i32, y: i32) -> ToolbarHit {
        if let Some((_, i)) = self
            .buttons
            .iter()
            .find(|(rect, _)| rect.contains(x, y))
        {
            return ToolbarHit::Button(*i);
        }
        if self.path_chip.contains(x, y) {
            return ToolbarHit::PathChip;
        }
        ToolbarHit::Blank
    }
}

/// 工具栏命中结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarHit {
    /// 命中了第 `i` 个按钮（`BUTTONS` 下标）。
    Button(usize),
    /// 命中了右侧路径条（吞掉点击，不做动作）。
    PathChip,
    /// 空白 / 分隔线（吞掉）。
    Blank,
}

/// 算工具栏布局。
///
/// `has_doc` 决定路径条是否可能有内容（没有文档时留空）。
pub fn layout(region: Rect, scale: f32, has_doc: bool) -> Layout {
    if region.is_empty() {
        return Layout::default();
    }
    let pad = scale_px(TOOLBAR_PAD_X, scale).max(0);
    let button_h = scale_px(BUTTON_H, scale).min(region.height()).max(1);
    let top = region.top + (region.height() - button_h).max(0) / 2;
    let width = region.width();

    // 从「全显示」开始，从右端整按钮让出，直到放得下。
    let mut visible = BUTTONS.len();
    while visible > 0 && content_width(visible, scale) + pad * 2 > width {
        visible -= 1;
    }

    let mut x = region.left + pad;
    let mut buttons = Vec::with_capacity(visible);
    let mut separators = Vec::new();
    for (i, button) in BUTTONS.iter().take(visible).enumerate() {
        if i > 0 && button.group_start {
            let sep_w = scale_px(SEPARATOR_W, scale).max(1);
            let line = scale_px(1, scale).max(1);
            separators.push(Rect {
                left: x + (sep_w - line) / 2,
                top: top + scale_px(4, scale),
                right: x + (sep_w - line) / 2 + line,
                bottom: top + button_h - scale_px(4, scale),
            });
            x += sep_w;
        }
        let w = scale_px(button.width, scale).max(1);
        buttons.push((
            Rect {
                left: x,
                top,
                right: (x + w).min(region.right),
                bottom: top + button_h,
            },
            i,
        ));
        x += w;
    }

    // 路径条：只有在按钮之后仍留得下 `PATH_CHIP_MIN_W` 时才出现。
    // 它就是收缩顺序的**第一步** —— 按钮放不下时 `visible` 先减少，路径条根本
    // 不会进入这一次计算的条件。
    let chip_left = x + pad;
    let chip_right = region.right - pad;
    let path_chip = if has_doc
        && chip_right - chip_left >= scale_px(PATH_CHIP_MIN_W, scale).max(1)
    {
        Rect {
            left: chip_left,
            top: region.top,
            right: chip_right,
            bottom: region.bottom,
        }
    } else {
        Rect::default()
    };

    Layout {
        buttons,
        separators,
        path_chip,
    }
}

/// 前 `visible` 个按钮连同它们之间的分隔线占多宽（逻辑像素）。
fn content_width(visible: usize, scale: f32) -> i32 {
    let mut total = 0;
    for (i, button) in BUTTONS.iter().take(visible).enumerate() {
        if i > 0 && button.group_start {
            total += scale_px(SEPARATOR_W, scale).max(1);
        }
        total += scale_px(button.width, scale).max(1);
    }
    total
}

/// 一个**恒定**的提示：布局永远不会把按钮压到比「保存」还窄。
#[cfg_attr(not(test), allow(dead_code))]
pub const MIN_WIDTH: i32 = BUTTONS[0].width;

fn scale_px(v96: i32, scale: f32) -> i32 {
    if v96 == 0 {
        0
    } else {
        (v96 as f32 * scale).round() as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(width: i32) -> Rect {
        Rect {
            left: 0,
            top: 108,
            right: width,
            bottom: 138,
        }
    }

    #[test]
    fn eight_buttons_in_four_groups_with_positive_label_widths() {
        assert_eq!(BUTTONS.len(), 8);
        assert_eq!(
            BUTTONS.iter().filter(|b| b.group_start).count(),
            3,
            "三处分隔线把 8 个按钮分成四组"
        );
        for b in &BUTTONS {
            assert!(b.label.chars().all(|c| !c.is_ascii()), "标签是中文");
            assert!(b.width > ICON_SIZE + BUTTON_PAD_X * 2, "必须留出文字宽度");
            assert!(label_width(b.label) > 0, "FR-8.6.8：标签宽度必须为正");
        }
    }

    #[test]
    fn toggle_buttons_and_menu_checkmarks_read_the_same_context() {
        let ctx = crate::commands::CommandContext {
            has_doc: true,
            has_workspace: true,
            sidebar_open: true,
            preview_open: true,
            wrap: true,
            markdown: true,
            ..crate::commands::CommandContext::default()
        };
        for (i, button) in BUTTONS.iter().enumerate() {
            let is_toggle = matches!(
                button.command,
                crate::commands::Command::ToggleSidebar
                    | crate::commands::Command::ToggleWrap
                    | crate::commands::Command::TogglePreview
            );
            assert_eq!(
                crate::commands::checked(button.command, &ctx),
                is_toggle,
                "第 {i} 个按钮的勾选态来自 ctx（只有三个开关项）"
            );
            if !is_toggle {
                continue;
            }
            // 菜单里每一项都读同一个 `commands::checked`；这里把「菜单那一侧」
            // 也真的展开一遍，防止将来有人给菜单另写一份判据。
            let mut found = false;
            for menu in 0..6 {
                for row in crate::menu::rows(menu, &ctx) {
                    if row.command == Some(button.command) {
                        assert_eq!(
                            row.checked,
                            crate::commands::checked(button.command, &ctx),
                            "菜单与工具栏的勾选态必须同源"
                        );
                        found = true;
                    }
                }
            }
            assert!(found, "开关项必须在菜单里有对应项");
        }
    }

    #[test]
    fn every_icon_has_at_least_two_segments_inside_the_grid() {
        for icon in [
            Icon::Save,
            Icon::Undo,
            Icon::Redo,
            Icon::Tree,
            Icon::Wrap,
            Icon::Preview,
            Icon::Find,
            Icon::ProjectSearch,
        ] {
            let strokes = icon.strokes();
            assert!(strokes.len() >= 2, "{icon:?} 至少两段");
            for &((x1, y1), (x2, y2)) in strokes {
                for (x, y) in [(x1, y1), (x2, y2)] {
                    assert!(
                        (0..=16).contains(&x) && (0..=16).contains(&y),
                        "{icon:?} 的线段 ({x},{y}) 跑出 16×16"
                    );
                }
            }
        }
    }

    #[test]
    fn layout_never_overlaps_and_keeps_every_visible_button_inside() {
        for width in [1024, 800, 700, 600, 520, 460, 400, 300, 100] {
            let l = layout(region(width), 1.0, true);
            let mut prev_right = -1;
            for (rect, _) in &l.buttons {
                assert!(rect.left >= prev_right, "宽度 {width}：按钮重叠");
                assert!(rect.right <= width, "宽度 {width}：按钮越界");
                assert!(rect.width() > 0);
                prev_right = rect.right;
            }
            for s in &l.separators {
                assert!(s.left >= 0 && s.right <= width);
            }
            if !l.path_chip.is_empty() {
                assert!(l.path_chip.left >= prev_right, "路径条不能盖住按钮");
                assert!(l.path_chip.right <= width);
            }
        }
    }

    #[test]
    fn path_chip_disappears_before_any_button_does() {
        // 全显示 + 路径条：1024 宽足够。
        let wide = layout(region(1024), 1.0, true);
        assert_eq!(wide.buttons.len(), 8);
        assert!(!wide.path_chip.is_empty(), "1024 宽应当有路径条");

        // 700 宽：仍够 8 个按钮 + 路径条（总宽 543 + 12 + 120 = 675）。
        let mid = layout(region(700), 1.0, true);
        assert_eq!(mid.buttons.len(), 8);
        assert!(!mid.path_chip.is_empty());

        // 650 宽：路径条先消失，按钮一个都不少。
        let narrow = layout(region(650), 1.0, true);
        assert_eq!(narrow.buttons.len(), 8, "先挤掉路径条，不挤按钮");
        assert!(narrow.path_chip.is_empty());

        // 500 宽：必须从右端让出按钮，但每个留下的按钮都有完整文字。
        let tighter = layout(region(500), 1.0, true);
        assert!(tighter.buttons.len() < 8, "500 宽放不下 8 个");
        assert!(!tighter.buttons.is_empty());
        let last = tighter.buttons.last().unwrap().1;
        assert!(last < 7, "让出的是右端按钮");
    }

    #[test]
    fn no_document_means_no_path_chip_but_buttons_stay() {
        let l = layout(region(1024), 1.0, false);
        assert_eq!(l.buttons.len(), 8);
        assert!(l.path_chip.is_empty());
    }

    #[test]
    fn hit_finds_buttons_and_swallows_the_rest() {
        let l = layout(region(1024), 1.0, true);
        let (rect, i) = l.buttons[3];
        assert_eq!(l.hit(rect.left + 2, rect.top + 2), ToolbarHit::Button(i));
        assert_eq!(l.hit(l.path_chip.left + 2, l.path_chip.top + 2), ToolbarHit::PathChip);
        assert_eq!(l.hit(0, 0), ToolbarHit::Blank, "工具栏之外是空白");
    }

    #[test]
    fn min_width_is_the_save_button() {
        assert_eq!(MIN_WIDTH, BUTTONS[0].width);
        assert_eq!(layout(region(MIN_WIDTH - 1), 1.0, true).buttons.len(), 0);
    }
}
