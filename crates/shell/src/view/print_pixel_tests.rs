//! **ROADMAP 切片 F4（§4.6）**：打印页的**像素验收** —— 把一页真的画进内存 DIB，
//! 再读像素断言页眉 / 正文 / 页脚 / 分页线与边距留白。
//!
//! # 为什么打印也要像素断言
//!
//! 「分页算对了」不等于「纸上画对了」：`print::Plan` 可以说「第 1 页有 40 行」，
//! 而 `draw_print_page` 完全可能把页眉画到正文上、把页脚画到纸外、或者把长行
//! 画进页边距里。这里走的是**生产绘制函数**（`view::draw_print_page`）与
//! **生产分页函数**（`crate::print::plan`），唯一替换掉的是 DC ——
//! 打印机换成一页 A4 大小的内存 DIB。
//!
//! # 口径（这里不做什么）
//!
//! - 不断言字形：字体版本不同，逐像素比对会「换台机器就红」；
//! - 不调系统打印对话框：分页与页面渲染都是纯逻辑 / off-screen DC，只有
//!   「取消 / 没有打印机」的**文案**由 `print::status_text` 的纯逻辑单测守；
//! - 不验证打印机驱动：真机打印是人工验收项，写进 FEATURES 的「不能干什么」。
//!
//! # 红法（怎么才会红）
//!
//! | 断言 | 把哪里改坏会红 |
//! |---|---|
//! | `a_page_has_header_body_footer_and_two_rules` | 少画页眉 / 页脚 / 分隔线 |
//! | `margins_stay_blank_even_with_a_very_long_line` | 长行画进页边距 |
//! | `page_two_prints_the_lines_page_one_left_out` | 每页都从第 0 行开始 |
//! | `line_numbers_only_touch_the_gutter` | 行号压到正文上 / 槽位关不掉 |
//! | `an_empty_document_prints_rules_but_no_body_ink` | 空文档把页眉页脚也省了 |

use windows::Win32::Graphics::Gdi::GdiFlush;

use super::pixel_tests::{ink, Canvas};
use super::{draw_print_page, PRINT_PAPER, PRINT_RULE};
use crate::print;

/// 一页的假行源：行号 = 下标。
struct Lines(Vec<String>);

impl print::LineSource for Lines {
    fn line(&mut self, line: u64) -> Option<Vec<u8>> {
        self.0.get(line as usize).map(|s| s.clone().into_bytes())
    }
}

fn settings() -> print::Settings {
    print::Settings::default()
}

fn metrics() -> print::Metrics {
    // 96 DPI、10 pt：与 `print::tests::metrics` 同一组数字（A4 = 794×1123）。
    print::Metrics::a4_at_96dpi(13, 16, 8)
}

fn page(kind: print::Paper) -> (print::Plan, print::Metrics) {
    let mut metrics = metrics();
    let (w, h) = kind.size_mm10();
    metrics.page_w = print::mm10_to_px(w, metrics.dpi_x);
    metrics.page_h = print::mm10_to_px(h, metrics.dpi_y);
    (print::plan(&settings(), &metrics, 90, print::Range::new(0, 90)), metrics)
}

fn render(plan: &print::Plan, page_no: u32, lines: &mut Lines) -> Canvas {
    let content = print::page_content(plan, page_no, lines, "示例.txt", Some("C:\\work\\示例.txt"), projectdocs_text::Encoding::Utf8);
    let canvas = Canvas::new(plan.geometry.page.width(), plan.geometry.page.height());
    draw_print_page(canvas.hdc, plan, &content);
    // SAFETY: GDI 会批处理绘制；读像素前必须 flush。
    unsafe {
        let _ = GdiFlush();
    }
    canvas
}

fn rows_rect(r: crate::chrome::Rect) -> (i32, i32, i32, i32) {
    (r.left, r.top, r.right, r.bottom)
}

/// 页眉 / 正文 / 页脚都有墨迹，且两条分隔线是**规则的中灰**（不是白、不是黑）。
#[test]
fn a_page_has_header_body_footer_and_two_rules() {
    let (plan, _) = page(print::Paper::A4);
    let g = plan.geometry;
    let mut lines = Lines((0..90).map(|i| format!("line {i}")).collect());
    let canvas = render(&plan, 0, &mut lines);

    // ① 页眉文字真的有墨。
    assert!(
        ink(&canvas, rows_rect(g.header.expect("页眉")), PRINT_PAPER) > 0,
        "页眉必须画出来"
    );
    // ② 正文第一行真的有墨。
    let first = crate::chrome::Rect {
        left: g.body.left,
        top: g.body.top,
        right: g.body.right,
        bottom: g.body.top + g.line_h,
    };
    assert!(ink(&canvas, rows_rect(first), PRINT_PAPER) > 0, "正文必须画出来");
    // ③ 页脚（第 N / 共 M 页）真的有墨。
    assert!(
        ink(&canvas, rows_rect(g.footer.expect("页脚")), PRINT_PAPER) > 0,
        "页脚必须画出来"
    );
    // ④ 两条「分页线」就在算出来的位置，颜色是中灰。
    let header_rule = g.header_rule.expect("页眉线");
    for x in [header_rule.left + 2, header_rule.left + 40, header_rule.right - 2] {
        assert_eq!(canvas.at(x, header_rule.top), PRINT_RULE, "页眉线在 x={x}");
    }
    let footer_rule = g.footer_rule.expect("页脚线");
    for x in [footer_rule.left + 2, footer_rule.right - 2] {
        assert_eq!(canvas.at(x, footer_rule.top), PRINT_RULE, "页脚线在 x={x}");
    }
    // ⑤ 页眉线在页眉下方、正文上方；页脚线在正文下方。
    assert!(header_rule.top > g.header.expect("页眉").bottom);
    assert!(header_rule.bottom <= g.body.top);
    assert!(footer_rule.top >= g.body.bottom);
    assert!(footer_rule.bottom <= g.footer.expect("页脚").top);
    // ⑥ 正文最后一行与页脚线之间是留白（没有墨溢出去）。
    let last_bottom = g.body.top + g.line_h * plan.page_rows(0).len() as i32;
    assert!(last_bottom <= footer_rule.top);
    let gap = (g.body.left, last_bottom, g.body.right, footer_rule.top);
    assert_eq!(ink(&canvas, gap, PRINT_PAPER), 0, "正文不许压到页脚线");
}

/// 页边距（含左右）保持纸白：长行被截断在正文右缘内。
#[test]
fn margins_stay_blank_even_with_a_very_long_line() {
    let (plan, _) = page(print::Paper::A4);
    let g = plan.geometry;
    let long = "x".repeat(5000);
    let mut lines = Lines(vec![long; 90]);
    let canvas = render(&plan, 0, &mut lines);
    // 左右边距：从纸边到正文左缘、正文右缘到纸右缘。
    assert_eq!(
        ink(&canvas, (0, 0, g.content.left, g.page.bottom), PRINT_PAPER),
        0,
        "左边距必须空白"
    );
    assert_eq!(
        ink(&canvas, (g.content.right, 0, g.page.right, g.page.bottom), PRINT_PAPER),
        0,
        "右边距必须空白"
    );
    assert_eq!(
        ink(&canvas, (0, 0, g.page.right, g.content.top), PRINT_PAPER),
        0,
        "上边距必须空白"
    );
    assert_eq!(
        ink(&canvas, (0, g.content.bottom, g.page.right, g.page.bottom), PRINT_PAPER),
        0,
        "下边距必须空白"
    );
}

/// 第 2 页画的是第 1 页剩下的行 —— 不是又从第 0 行开始。
#[test]
fn page_two_prints_the_lines_page_one_left_out() {
    let (plan, _) = page(print::Paper::A4);
    let g = plan.geometry;
    let mut lines = Lines((0..90).map(|i| format!("line {i}")).collect());
    let first = render(&plan, 0, &mut lines);
    let second = render(&plan, 1, &mut lines);
    let first_rows = plan.page_rows(0);
    let second_rows = plan.page_rows(1);
    assert_eq!(first_rows.start, 0);
    assert_eq!(second_rows.start, first_rows.end, "第 2 页从第 1 页的下一行开始");
    // 两页的正文都有墨（第二页确实画了东西）。
    let body = (g.body.left, g.body.top, g.body.right, g.body.top + g.line_h);
    assert!(ink(&first, body, PRINT_PAPER) > 0);
    assert!(ink(&second, body, PRINT_PAPER) > 0);
    // 页眉里的文件名一样（两张都有），页脚文字不同但都有墨 ——
    // 页脚位置在两张画布上相同，页面数相同、页码不同，所以**墨量**不必相同，
    // 这里只断言「都有页脚墨迹」。
    assert!(ink(&second, rows_rect(g.footer.expect("页脚")), PRINT_PAPER) > 0);
    // 90 行在 A4 上正好两页：第 2 页只装剩下的那些行，不满一页。
    assert_eq!(plan.pages, 2);
    assert_eq!(plan.page_rows(1).len(), plan.range.len() - plan.page_rows(0).len());
    assert!(plan.page_rows(1).len() < u64::from(g.rows));
}

/// 行号只占左侧槽位：关掉时正文左缘那一条没有墨，打开时槽位里有墨。
#[test]
fn line_numbers_only_touch_the_gutter() {
    let (mut plan, metrics) = page(print::Paper::A4);
    let with = print::Settings {
        line_numbers: true,
        ..settings()
    };
    plan.geometry = print::geometry(&with, &metrics, 90);
    assert!(plan.geometry.gutter > 0);
    let g = plan.geometry;
    let mut lines = Lines((0..90).map(|i| format!("line {i}")).collect());
    let canvas = render(&plan, 0, &mut lines);
    let gutter = (g.body.left, g.body.top, g.body.left + g.gutter - g.char_w / 2, g.body.bottom);
    assert!(ink(&canvas, gutter, PRINT_PAPER) > 0, "行号必须画在槽位里");

    // 关掉行号：同一个槽位应当干净。
    let (plain, _) = page(print::Paper::A4);
    let pg = plain.geometry;
    assert_eq!(pg.gutter, 0);
    let mut lines = Lines((0..90).map(|i| format!("line {i}")).collect());
    let bare = render(&plain, 0, &mut lines);
    let left_band = (pg.body.left, pg.body.top, pg.body.left + pg.char_w, pg.body.bottom);
    let ink_with = ink(&canvas, (g.body.left, g.body.top, g.body.left + g.char_w * 6, g.body.bottom), PRINT_PAPER);
    let ink_without = ink(&bare, left_band, PRINT_PAPER);
    assert!(ink_with > ink_without, "打开行号后左侧槽位应有更多墨");
}

/// 空文档也打一页：有页眉 / 页脚 / 两条线，但正文区**没有墨**。
#[test]
fn an_empty_document_prints_rules_but_no_body_ink() {
    let metrics = metrics();
    let plan = print::plan(&settings(), &metrics, 0, print::Range::new(0, 0));
    assert_eq!(plan.pages, 1);
    let mut lines = Lines(Vec::new());
    let canvas = render(&plan, 0, &mut lines);
    let g = plan.geometry;
    assert!(ink(&canvas, rows_rect(g.header.expect("页眉")), PRINT_PAPER) > 0);
    assert!(ink(&canvas, rows_rect(g.footer.expect("页脚")), PRINT_PAPER) > 0);
    assert_eq!(
        ink(&canvas, rows_rect(g.body), PRINT_PAPER),
        0,
        "空文档的正文区不该有墨"
    );
}
