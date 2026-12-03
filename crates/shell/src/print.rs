//! **ROADMAP 切片 F4（§4.6）**：打印 / PDF 的**纯分页模型** —— 纸张、边距、每页行数、
//! 页眉页脚、打印范围与「第 N / 共 M 页」。
//!
//! # 这个模块为什么存在
//!
//! 打印最容易错的地方不是 GDI 调用，而是**页码与行号的对应**：页脚写着「第 3 / 共 7 页」
//! 而正文从第 200 行开始时，第 3 页到底该是文档的哪几行？页眉占掉的那一行算不算一页的
//! 行数？选区打印时页码是从 1 重数还是接着原文？这些问题的答案只要有一处散落在
//! `paint` / `WndProc` / 打印循环里，就会出现「预览时是一页、打出来是两页」。
//!
//! 所以本模块把**全部算术**收进一个纯结构：输入是纸、边距、字体度量与一个行范围，
//! 输出是「每页哪几行」与「页眉页脚写什么」。`app` 只负责取字节、`view` 只负责把
//! 算好的结果画到 DC 上。
//!
//! # 一张表（口径即契约）
//!
//! | 项 | 规则 |
//! |---|---|
//! | 纸张 | A4 `210×297 mm`、Letter `215.9×279.4 mm`；驱动报告了纸张大小时**以驱动为准**（系统打印对话框里换纸），本模块的 [`Paper`] 是驱动不报时的兜底与像素测试的输入 |
//! | 边距 | 三档：`normal` 20 mm、`narrow` 10 mm、`wide` 左右 30 mm / 上下 25 mm（`0.1 mm` 为单位，按 DPI 换算） |
//! | 页眉 | 一行 `文件名 — 完整路径`（无路径时只有文件名），过长按**列**截断并加 `…` |
//! | 页脚 | 一行 `第 N / 共 M 页`，N 从 1 起、M 是**本次打印**的页数（选区打印也是 1..M） |
//! | 每页行数 | `rows = floor((内容高 − 页眉高 − 页脚高) / 行高)`，至少 1 |
//! | 页数 | `pages = max(1, ceil(范围内的行数 / rows))`；空文档也打一页（页眉页脚仍在） |
//! | 长行 | **按缓冲行打印**：一行就是一行，超出列宽截断并加 `…`；**不按软换行折页**（软换行是屏幕上的排版，不是文件里的行） |
//! | Tab | 按 4 列制表位展开（与正文渲染同一个 `text::TAB_WIDTH`） |
//! | 范围 | 全部 / 当前选区 / 页码范围（来自系统打印对话框的 `All / Pages / Selection`） |
//! | 上界 | 单次最多 [`MAX_PAGES`] 页；超过就**拒绝并说明**，不静默只打一部分 |
//! | 每行读取 | 至多 [`LINE_BYTE_CAP`] 字节（打印一行不需要整条 100 MB 的超长行） |
//!
//! # 零 Win32
//!
//! 本模块不 `use windows::*`：纸张、矩形、行号都是数字。GDI 那一半在
//! `view::draw_print_page`（把 [`PageContent`] 画进任意 DC）与
//! `projectdocs_platform::print_dialog`（系统打印对话框 + `StartDoc` 生命周期）。
//! 于是分页、页眉页脚、范围、长行截断全部能在 `cargo test` 里钉死，不必有打印机。
//!
//! # 红法（怎么才会红）
//!
//! | 断言 | 把哪里改坏会红 |
//! |---|---|
//! | `pagination_is_the_ceiling_of_lines_over_rows` | 页数改成 `lines / rows`（少一页） |
//! | `the_footer_numbers_pages_one_based_inside_the_range` | 页脚用绝对行号、或从 0 起 |
//! | `header_and_footer_shrink_the_body_instead_of_overlapping_it` | 页眉页脚不占正文高度 |
//! | `a_zero_line_document_still_prints_one_page` | 空文档页数算成 0 |
//! | `selection_and_page_ranges_resolve_to_line_ranges` | 页码范围按 0 基、或忘记裁剪到行数 |
//! | `long_lines_are_truncated_not_wrapped` | 按列宽折行（会把一行打成一页） |
//! | `page_content_reads_only_the_lines_of_one_page` | 每页都从第 0 行读 |
//! | `the_page_cap_refuses_instead_of_truncating_silently` | 超限时只打前 500 页 |

use projectdocs_text::Encoding;

/// `0.1 mm` 与英寸的换算：1 英寸 = 25.4 mm = 254 个 `0.1 mm`。
pub const MM10_PER_INCH: i32 = 254;

/// 打印字号下限（pt）。
pub const MIN_FONT_PT: i32 = 6;
/// 打印字号上限（pt）。
pub const MAX_FONT_PT: i32 = 18;

/// 单次打印的页数上界。
///
/// 500 页 A4 已经是一本小册子；再往上多半是「误按了 Ctrl+Alt+P」或者选错了文件。
/// 撞界时**拒绝整次打印**并提示用页码范围 —— 不静默只打前 500 页（那会把
/// 「我以为打完了」变成一次丢纸）。
pub const MAX_PAGES: u32 = 500;

/// 打印一行时最多读多少字节。
///
/// 屏幕上的一条 100 MB 长行在纸上最多也就几十个字符；[`fit_line`] 会截断到列宽，
/// 所以读 8 KiB 已经绰绰有余。上界写在这里（最靠近文件的那一层），调用方绕不过去。
pub const LINE_BYTE_CAP: u32 = 8 * 1024;

/// 没有行索引时，允许打印的最大行数。
///
/// 打印要按行取字节，而 `Document::offset_of_line` 在没有行索引时会退化成
/// 「从片段头数过去」。小文件上那是一次内存扫描（毫秒级），大文件上就是
/// **把打印变成全文扫描** —— 与「打开只建结构、不读全文」的不变量冲突。
/// 所以撞到这个上界时拒绝打印并说明「等行索引就绪再打」，而不是悄悄卡几秒。
pub const UNINDEXED_MAX_LINES: u64 = 200_000;

/// 没有行索引、行数又超过 [`UNINDEXED_MAX_LINES`] 时的拒绝理由。
pub fn index_required_reason(total_lines: u64, has_index: bool) -> Option<String> {
    if has_index || total_lines <= UNINDEXED_MAX_LINES {
        None
    } else {
        Some(format!(
            "行索引不可用（还没建好，或用了 --no-index）：这个文件有 {} 行，打印会变成全文扫描；等状态栏的行数出来再试",
            crate::index_worker::grouped(total_lines)
        ))
    }
}

/// 打印纸张。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Paper {
    /// A4 210×297 mm。
    #[default]
    A4,
    /// Letter 215.9×279.4 mm。
    Letter,
}

impl Paper {
    /// 设置文件 / 测试里写的名字。
    pub const KEYS: [&'static str; 2] = ["a4", "letter"];

    /// 名字 → 纸张（大小写不敏感）。
    pub fn parse(text: &str) -> Option<Self> {
        Self::KEYS
            .iter()
            .position(|k| k.eq_ignore_ascii_case(text.trim()))
            .map(|i| if i == 0 { Paper::A4 } else { Paper::Letter })
    }

    /// 给人看的名字。
    pub fn label(self) -> &'static str {
        match self {
            Paper::A4 => "A4",
            Paper::Letter => "Letter",
        }
    }

    /// 纸张尺寸（`0.1 mm`，宽 × 高）。
    pub fn size_mm10(self) -> (i32, i32) {
        match self {
            Paper::A4 => (2100, 2970),
            Paper::Letter => (2159, 2794),
        }
    }
}

/// 边距档位（设置项 `print.margins`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MarginPreset {
    /// 20 mm 四边。
    #[default]
    Normal,
    /// 10 mm 四边。
    Narrow,
    /// 左右 30 mm、上下 25 mm。
    Wide,
}

impl MarginPreset {
    /// 设置文件 / 测试里写的名字。
    pub const KEYS: [&'static str; 3] = ["normal", "narrow", "wide"];

    /// 名字 → 档位（大小写不敏感）。
    pub fn parse(text: &str) -> Option<Self> {
        Self::KEYS
            .iter()
            .position(|k| k.eq_ignore_ascii_case(text.trim()))
            .map(|i| match i {
                0 => MarginPreset::Normal,
                1 => MarginPreset::Narrow,
                _ => MarginPreset::Wide,
            })
    }

    /// 给人看的名字。
    pub fn label(self) -> &'static str {
        match self {
            MarginPreset::Normal => "标准（20 mm）",
            MarginPreset::Narrow => "窄（10 mm）",
            MarginPreset::Wide => "宽（左右 30 mm / 上下 25 mm）",
        }
    }

    /// 四边边距（`0.1 mm`）。
    pub fn margins(self) -> Margins {
        match self {
            MarginPreset::Normal => Margins {
                left: 200,
                top: 200,
                right: 200,
                bottom: 200,
            },
            MarginPreset::Narrow => Margins {
                left: 100,
                top: 100,
                right: 100,
                bottom: 100,
            },
            MarginPreset::Wide => Margins {
                left: 300,
                top: 250,
                right: 300,
                bottom: 250,
            },
        }
    }
}

/// 四边边距（`0.1 mm`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Margins {
    /// 左。
    pub left: i32,
    /// 上。
    pub top: i32,
    /// 右。
    pub right: i32,
    /// 下。
    pub bottom: i32,
}

/// 一份打印设置（`app::print_settings` 从设置文件读；纯逻辑也能直接构造）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// 驱动不报告纸张大小时用的纸型。
    pub paper: Paper,
    /// 边距档位。
    pub margins: MarginPreset,
    /// 打印字号（pt）。
    pub font_pt: i32,
    /// 画页眉（`文件名 — 路径`）。
    pub header: bool,
    /// 画页脚（`第 N / 共 M 页`）。
    pub footer: bool,
    /// 印行号。
    pub line_numbers: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            paper: Paper::A4,
            margins: MarginPreset::Normal,
            font_pt: 10,
            header: true,
            footer: true,
            line_numbers: false,
        }
    }
}

impl Settings {
    /// 夹进合法范围（设置文件写了 200 pt 也不会把纸打爆）。
    pub fn clamped(mut self) -> Self {
        self.font_pt = self.font_pt.clamp(MIN_FONT_PT, MAX_FONT_PT);
        self
    }
}

/// 打印机 DC 的度量（由 `view::print_metrics` 用 `GetDeviceCaps` + `GetTextMetricsW` 填）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metrics {
    /// 页面宽（设备像素；0 = 驱动没报，按 [`Settings::paper`] 换算）。
    pub page_w: i32,
    /// 页面高（设备像素）。
    pub page_h: i32,
    /// 水平 DPI（`LOGPIXELSX`）。
    pub dpi_x: i32,
    /// 垂直 DPI（`LOGPIXELSY`）。
    pub dpi_y: i32,
    /// 字体高度（设备像素，正数；进 GDI 时取负）。
    pub font_h: i32,
    /// 行高（设备像素）。
    pub line_h: i32,
    /// 平均字宽（设备像素）。
    pub char_w: i32,
}

impl Metrics {
    /// 按纸型与 DPI 算页面尺寸（驱动不报告时用）。
    pub fn for_paper(paper: Paper, dpi_x: i32, dpi_y: i32, font_h: i32, line_h: i32, char_w: i32) -> Self {
        let (w, h) = paper.size_mm10();
        Self {
            page_w: mm10_to_px(w, dpi_x.max(1)),
            page_h: mm10_to_px(h, dpi_y.max(1)),
            dpi_x: dpi_x.max(1),
            dpi_y: dpi_y.max(1),
            font_h: font_h.max(1),
            line_h: line_h.max(1),
            char_w: char_w.max(1),
        }
    }

    /// 一份用于像素测试 / 纯逻辑测试的 96 DPI A4 度量。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn a4_at_96dpi(font_h: i32, line_h: i32, char_w: i32) -> Self {
        Self::for_paper(Paper::A4, 96, 96, font_h, line_h, char_w)
    }
}

/// `0.1 mm` → 设备像素（四舍五入；整数运算）。
pub fn mm10_to_px(mm10: i32, dpi: i32) -> i32 {
    if mm10 <= 0 || dpi <= 0 {
        return 0;
    }
    (mm10 * dpi + MM10_PER_INCH / 2) / MM10_PER_INCH
}

/// 一页纸的几何。**所有矩形都在设备像素里**，绘制层一个坐标都不用再算。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Geometry {
    /// 整张纸。
    pub page: crate::chrome::Rect,
    /// 四边边距内的一块（页眉页脚都在这块里）。
    pub content: crate::chrome::Rect,
    /// 页眉文字矩形（`None` = 不画页眉）。
    pub header: Option<crate::chrome::Rect>,
    /// 页眉下面那条 1 px 分隔线（「分页线」）。
    pub header_rule: Option<crate::chrome::Rect>,
    /// 正文矩形。
    pub body: crate::chrome::Rect,
    /// 页脚上面那条 1 px 分隔线。
    pub footer_rule: Option<crate::chrome::Rect>,
    /// 页脚文字矩形。
    pub footer: Option<crate::chrome::Rect>,
    /// 行号槽宽（0 = 不印行号）。
    pub gutter: i32,
    /// 行高。
    pub line_h: i32,
    /// 平均字宽。
    pub char_w: i32,
    /// 字体高度（设备像素，正数；绘制层取负交给 GDI）。
    pub font_h: i32,
    /// 每页行数（≥ 1）。
    pub rows: u32,
    /// 每行可用的**文本**列数（不含行号槽；≥ 1）。
    pub columns: u32,
    /// 是否印行号。
    pub line_numbers: bool,
}

/// 页眉 / 页脚与分隔线之间留的空隙（行高的四分之一，至少 2 px）。
fn rule_gap(line_h: i32) -> i32 {
    (line_h / 4).max(2)
}

/// 算一页的几何。
///
/// `total_lines` 只影响行号槽宽度（印行号时按总行数的位数留位）。
pub fn geometry(settings: &Settings, metrics: &Metrics, total_lines: u64) -> Geometry {
    let settings = settings.clamped();
    let page_w = if metrics.page_w > 0 {
        metrics.page_w
    } else {
        let (w, _) = settings.paper.size_mm10();
        mm10_to_px(w, metrics.dpi_x)
    };
    let page_h = if metrics.page_h > 0 {
        metrics.page_h
    } else {
        let (_, h) = settings.paper.size_mm10();
        mm10_to_px(h, metrics.dpi_y)
    };
    let margins = settings.margins.margins();
    let left = mm10_to_px(margins.left, metrics.dpi_x);
    let right = mm10_to_px(margins.right, metrics.dpi_x);
    let top = mm10_to_px(margins.top, metrics.dpi_y);
    let bottom = mm10_to_px(margins.bottom, metrics.dpi_y);
    let content = crate::chrome::Rect {
        left,
        top,
        right: (page_w - right).max(left),
        bottom: (page_h - bottom).max(top),
    };
    let line_h = metrics.line_h.max(1);
    let char_w = metrics.char_w.max(1);
    let gap = rule_gap(line_h);

    let header_h = if settings.header { line_h + gap } else { 0 };
    let footer_h = if settings.footer { line_h + gap } else { 0 };
    let header = settings.header.then(|| crate::chrome::Rect {
        left: content.left,
        top: content.top,
        right: content.right,
        bottom: content.top + line_h,
    });
    let header_rule = settings.header.then(|| crate::chrome::Rect {
        left: content.left,
        top: content.top + line_h + gap / 2,
        right: content.right,
        bottom: content.top + line_h + gap / 2 + 1,
    });
    let footer = settings.footer.then(|| crate::chrome::Rect {
        left: content.left,
        top: content.bottom - line_h,
        right: content.right,
        bottom: content.bottom,
    });
    let footer_rule = settings.footer.then(|| crate::chrome::Rect {
        left: content.left,
        top: content.bottom - line_h - gap / 2 - 1,
        right: content.right,
        bottom: content.bottom - line_h - gap / 2,
    });
    let body = crate::chrome::Rect {
        left: content.left,
        top: content.top + header_h,
        right: content.right,
        bottom: (content.bottom - footer_h).max(content.top + header_h),
    };
    let gutter = if settings.line_numbers {
        let digits = digit_count(total_lines).max(1) as i32;
        digits * char_w + 2 * char_w
    } else {
        0
    };
    let rows = (body.height() / line_h).max(1) as u32;
    let columns = ((body.width() - gutter).max(char_w) / char_w).max(1) as u32;
    Geometry {
        page: crate::chrome::Rect {
            left: 0,
            top: 0,
            right: page_w.max(1),
            bottom: page_h.max(1),
        },
        content,
        header,
        header_rule,
        body,
        footer_rule,
        footer,
        gutter,
        line_h,
        char_w,
        font_h: metrics.font_h.max(1),
        rows,
        columns,
        line_numbers: settings.line_numbers,
    }
}

/// `n` 的十进制位数（0 算 1 位）。
fn digit_count(mut n: u64) -> u32 {
    let mut d = 1;
    while n >= 10 {
        n /= 10;
        d += 1;
    }
    d
}

/// 一个行范围（0 基、左闭右开）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Range {
    /// 起始行（含）。
    pub start: u64,
    /// 结束行（不含）。
    pub end: u64,
}

impl Range {
    /// 新范围（`end` 自动夹到 `start` 之后）。
    pub fn new(start: u64, end: u64) -> Self {
        Self {
            start,
            end: end.max(start),
        }
    }

    /// 行数。
    pub fn len(self) -> u64 {
        self.end.saturating_sub(self.start)
    }

    /// 是否为空。
    pub fn is_empty(self) -> bool {
        self.len() == 0
    }
}

/// 系统打印对话框选的范围（与 `PRINTDLG` 的 `All / Pages / Selection` 一一对应）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Requested {
    /// 全部。
    #[default]
    All,
    /// 当前选区（没有选区时退回全部）。
    Selection,
    /// 页码范围（**1 基**，闭区间；与对话框里看到的一致）。
    Pages {
        /// 第一页。
        from: u32,
        /// 最后一页。
        to: u32,
    },
}

/// 把「用户要求的范围」解析成行范围。
///
/// `rows` 是每页行数（页码范围 → 行范围必须知道它）；`selection` 是选区覆盖的行。
/// 返回值一定落在 `0..=total_lines` 里。
pub fn resolve_range(
    requested: Requested,
    total_lines: u64,
    selection: Option<Range>,
    rows: u32,
) -> Range {
    let rows = u64::from(rows.max(1));
    let clamp = |r: Range| Range::new(r.start.min(total_lines), r.end.min(total_lines));
    match requested {
        Requested::All => Range::new(0, total_lines),
        Requested::Selection => clamp(selection.unwrap_or(Range::new(0, total_lines))),
        Requested::Pages { from, to } => {
            let from = from.max(1) as u64;
            let to = to.max(1) as u64;
            let (lo, hi) = if from <= to { (from, to) } else { (to, from) };
            let start = (lo - 1).saturating_mul(rows);
            let end = hi.saturating_mul(rows);
            Range::new(start.min(total_lines), end.min(total_lines))
        }
    }
}

/// 一次打印任务的完整分页计划。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    /// 页面几何。
    pub geometry: Geometry,
    /// 要打印的行范围。
    pub range: Range,
    /// 文档总行数（行号与「共 N 页」的参照）。
    pub total_lines: u64,
    /// 本次打印的页数（≥ 1）。
    pub pages: u32,
}

/// 算分页。
pub fn plan(settings: &Settings, metrics: &Metrics, total_lines: u64, range: Range) -> Plan {
    let geometry = geometry(settings, metrics, total_lines);
    let range = Range::new(
        range.start.min(total_lines),
        range.end.min(total_lines),
    );
    let rows = u64::from(geometry.rows);
    let pages = if range.is_empty() {
        1
    } else {
        range.len().div_ceil(rows).min(u64::from(u32::MAX)) as u32
    };
    Plan {
        geometry,
        range,
        total_lines,
        pages: pages.max(1),
    }
}

impl Plan {
    /// 第 `page` 页（0 基）覆盖的行范围（绝对行号，左闭右开）。
    pub fn page_rows(&self, page: u32) -> Range {
        let rows = u64::from(self.geometry.rows.max(1));
        let start = self.range.start + u64::from(page).saturating_mul(rows);
        if start >= self.range.end {
            return Range::new(self.range.end, self.range.end);
        }
        Range::new(start, (start + rows).min(self.range.end))
    }

    /// 页脚那一句：`第 N / 共 M 页`（N 从 1 起）。
    pub fn footer_text(&self, page: u32) -> String {
        format!("第 {} / 共 {} 页", page.saturating_add(1), self.pages)
    }

    /// 页眉那一句：文件名 + 完整路径（过长截断到列宽）。
    pub fn header_text(&self, name: &str, path: Option<&str>) -> String {
        let text = match path {
            Some(path) if !path.is_empty() => format!("{name} — {path}"),
            _ => name.to_string(),
        };
        fit_text(&text, self.geometry.columns)
    }

    /// 页数超过单次上界时的说明（`None` = 可以打）。
    pub fn page_cap_reason(&self) -> Option<String> {
        if self.pages > MAX_PAGES {
            Some(format!(
                "共 {} 页，超过单次打印上限 {MAX_PAGES} 页；请在打印对话框里指定页码范围",
                self.pages
            ))
        } else {
            None
        }
    }
}

/// 页面上的一行文字。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageLine {
    /// 文档行号（0 基）。
    pub number: u64,
    /// 已经展开 Tab、截断到列宽的文字。
    pub text: String,
    /// 是否因为太长而被截断（末尾有 `…`）。
    pub truncated: bool,
    /// 字节读不出来（文件被截断 / I/O 失败）—— 页面上留一行提示，不静默丢行。
    pub missing: bool,
}

/// 一页要画什么（绘制层只读它）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PageContent {
    /// 页眉文字（页眉关着时为空串）。
    pub header: String,
    /// 页脚文字。
    pub footer: String,
    /// 正文行。
    pub lines: Vec<PageLine>,
    /// 被截断的行数（页眉/页脚之外，正文里末尾带 `…` 的行数）。
    pub truncated: u32,
}

/// 页内容的行来源：**只**按行号取一行字节（不含行尾）。
///
/// 生产实现是 `app::DocLineSource`（走行索引 + `Document::read_range` 的
/// [`LINE_BYTE_CAP`] 上界）；测试里是一个记录「你向我要了哪几行」的假数据源。
pub trait LineSource {
    /// 取第 `line` 行的字节（不含行尾）；读不出来返回 `None`。
    fn line(&mut self, line: u64) -> Option<Vec<u8>>;
}

/// 生成一页的内容：**只读这一页覆盖的行**。
///
/// 这是「打印不读全文」的落点：500 页的任务只会按页读，每页最多 `rows` 行、
/// 每行最多 [`LINE_BYTE_CAP`] 字节。
pub fn page_content(
    plan: &Plan,
    page: u32,
    source: &mut dyn LineSource,
    name: &str,
    path: Option<&str>,
    encoding: Encoding,
) -> PageContent {
    let rows = plan.page_rows(page);
    let mut lines = Vec::with_capacity(rows.len() as usize);
    let mut truncated = 0u32;
    for number in rows.start..rows.end {
        match source.line(number) {
            Some(bytes) => {
                let (text, cut) = fit_line(&bytes, plan.geometry.columns, encoding);
                if cut {
                    truncated += 1;
                }
                lines.push(PageLine {
                    number,
                    text,
                    truncated: cut,
                    missing: false,
                });
            }
            None => lines.push(PageLine {
                number,
                text: "（这一行读不出来）".to_string(),
                truncated: false,
                missing: true,
            }),
        }
    }
    PageContent {
        header: if plan.geometry.header.is_some() {
            plan.header_text(name, path)
        } else {
            String::new()
        },
        footer: if plan.geometry.footer.is_some() {
            plan.footer_text(page)
        } else {
            String::new()
        },
        lines,
        truncated,
    }
}

/// 把一行字节变成「纸上那一行」：解码、展开 Tab、截断到 `columns` 列。
///
/// 返回 `(文字, 是否截断)`。截断时末尾加一个 `…`（占一列）。
pub fn fit_line(bytes: &[u8], columns: u32, encoding: Encoding) -> (String, bool) {
    fit_str(&decode_line(bytes, encoding), columns)
}

/// 同上，但输入已经是文字（页眉 / 单元测试用）。
pub fn fit_text(text: &str, columns: u32) -> String {
    let (out, _) = fit_str(text, columns);
    out
}

/// [`fit_text`] 的内部版本（带截断标志）。
fn fit_str(text: &str, columns: u32) -> (String, bool) {
    let columns = columns.max(1);
    // 逐字符记录（字符, 占的列数），截断时要从尾部退格 —— `String` 本身不记得列宽。
    let mut kept: Vec<(char, u32)> = Vec::with_capacity(columns as usize);
    let mut col = 0u32;
    let mut cut = false;
    for c in text.chars() {
        if c == '\r' || c == '\n' {
            continue;
        }
        let width = if c == '\t' {
            projectdocs_text::tab_advance(col) - col
        } else {
            u32::from(projectdocs_text::char_width(c))
        };
        if width == 0 {
            // 控制符 / 零宽字符在纸面上没有像素，直接丢掉（不计列、也不触发截断）。
            continue;
        }
        if col + width > columns {
            cut = true;
            break;
        }
        if c == '\t' {
            for _ in 0..width {
                kept.push((' ', 1));
            }
        } else {
            kept.push((c, width));
        }
        col += width;
    }
    if cut {
        // 末尾的 `…` 也要占一列：满了就先退掉尾部字符，保证不越界。
        while col + 1 > columns {
            match kept.pop() {
                Some((_, w)) => col = col.saturating_sub(w),
                None => break,
            }
        }
        kept.push(('…', 1));
    }
    (kept.into_iter().map(|(c, _)| c).collect(), cut)
}

/// 按文档编码解一行（`projectdocs_text` 的解码器，UTF-16 / GB18030 都能解）。
fn decode_line(bytes: &[u8], encoding: Encoding) -> String {
    projectdocs_text::LineDecoder::new(encoding).decode_all(bytes)
}

/// 一次打印的结局（状态栏文案的唯一来源）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// 用户在系统对话框里取消了。
    Cancelled,
    /// 没有可用的打印机 / 对话框打不开；参数是平台层给的原因。
    Unavailable(String),
    /// 本模块拒绝（页数超限 / 没有行索引的大文件）——**没有**开始打印。
    Refused(String),
    /// 已经交给打印机。
    Sent {
        /// 送出了多少页。
        pages: u32,
        /// 打印机名字（`Printer` 是平台层读不到设备名时的兜底）。
        device: String,
    },
}

/// 状态栏那一句话。**取消与失败都必须可见**（铁律：失败不静默）。
pub fn status_text(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Cancelled => "打印已取消（文档未改动）".to_string(),
        Outcome::Unavailable(reason) => format!("打印失败：{reason}"),
        Outcome::Refused(reason) => format!("没有打印：{reason}"),
        Outcome::Sent { pages, device } => {
            format!("已发送 {pages} 页到 {device}（文档未改动）")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metrics() -> Metrics {
        // 96 DPI、10 pt：行高 16 px、字宽 8 px。页面 794×1123（A4）。
        Metrics::a4_at_96dpi(13, 16, 8)
    }

    fn settings() -> Settings {
        Settings::default()
    }

    /// 纸张尺寸就是文档里写的毫米数（换算是整数四舍五入）。
    #[test]
    fn a4_and_letter_have_the_documented_sizes() {
        assert_eq!(Paper::A4.size_mm10(), (2100, 2970));
        assert_eq!(Paper::Letter.size_mm10(), (2159, 2794));
        assert_eq!(mm10_to_px(2100, 96), 794);
        assert_eq!(mm10_to_px(2970, 96), 1123);
        assert_eq!(Paper::parse("LETter"), Some(Paper::Letter));
        assert_eq!(Paper::parse("a3"), None);
    }

    /// 页数 = ceil(行数 / 每页行数)，页脚是「第 N / 共 M 页」。
    #[test]
    fn pagination_is_the_ceiling_of_lines_over_rows() {
        let geometry = geometry(&settings(), &metrics(), 100);
        let rows = geometry.rows;
        assert!(rows > 0);
        let layout = plan(&settings(), &metrics(), 100, Range::new(0, 100));
        assert_eq!(layout.pages, 100u32.div_ceil(rows));
        assert_eq!(layout.footer_text(0), format!("第 1 / 共 {} 页", layout.pages));
        assert_eq!(
            layout.footer_text(layout.pages - 1),
            format!("第 {} / 共 {} 页", layout.pages, layout.pages)
        );
        // 每一页的行数之和 = 总行数；最后一页可能不满。
        let mut total = 0;
        for page in 0..layout.pages {
            total += layout.page_rows(page).len();
        }
        assert_eq!(total, 100);
        assert_eq!(layout.page_rows(0).start, 0);
        assert_eq!(layout.page_rows(0).end, u64::from(rows));
    }

    /// 页眉页脚**占**正文高度，而不是压在正文上。
    #[test]
    fn header_and_footer_shrink_the_body_instead_of_overlapping_it() {
        let g = geometry(&settings(), &metrics(), 10);
        let header = g.header.expect("默认画页眉");
        let footer = g.footer.expect("默认画页脚");
        assert!(header.bottom <= g.body.top, "页眉不能压到正文");
        assert!(g.body.bottom <= footer.top, "正文不能压到页脚");
        assert!(g.body.bottom <= g.footer_rule.expect("页脚线").top);
        // 关掉页眉页脚 → 正文变高、页数变少（或至少每页行数变多）。
        let bare = Settings {
            header: false,
            footer: false,
            ..settings()
        };
        let g2 = geometry(&bare, &metrics(), 10);
        assert!(g2.body.height() > g.body.height());
        assert!(g2.rows > g.rows);
        assert!(g2.header.is_none() && g2.footer.is_none());
    }

    /// 边距三档真的不同，且窄边距每页装得下更多行。
    #[test]
    fn margin_presets_widen_and_narrow_the_body() {
        let normal = geometry(&settings(), &metrics(), 10);
        let narrow = geometry(
            &Settings {
                margins: MarginPreset::Narrow,
                ..settings()
            },
            &metrics(),
            10,
        );
        let wide = geometry(
            &Settings {
                margins: MarginPreset::Wide,
                ..settings()
            },
            &metrics(),
            10,
        );
        assert!(narrow.body.width() > normal.body.width());
        assert!(wide.body.width() < normal.body.width());
        assert!(narrow.rows > normal.rows);
        assert!(wide.rows < normal.rows);
        assert_eq!(MarginPreset::parse("Narrow"), Some(MarginPreset::Narrow));
        assert_eq!(MarginPreset::parse("huge"), None);
    }

    /// 空文档也打一页（页眉页脚仍在）；页脚写「第 1 / 共 1 页」。
    #[test]
    fn a_zero_line_document_still_prints_one_page() {
        let layout = plan(&settings(), &metrics(), 0, Range::new(0, 0));
        assert_eq!(layout.pages, 1);
        assert!(layout.page_rows(0).is_empty());
        assert_eq!(layout.footer_text(0), "第 1 / 共 1 页");
    }

    /// 选区与页码范围都解析成行范围（1 基页码、裁剪到总行数）。
    #[test]
    fn selection_and_page_ranges_resolve_to_line_ranges() {
        let rows = geometry(&settings(), &metrics(), 1000).rows;
        let pages = resolve_range(Requested::Pages { from: 2, to: 3 }, 1000, None, rows);
        assert_eq!(pages.start, u64::from(rows));
        assert_eq!(pages.end, u64::from(rows) * 3);
        // 超出总行数 → 裁剪。
        let clipped = resolve_range(Requested::Pages { from: 1, to: 9999 }, 50, None, rows);
        assert_eq!(clipped, Range::new(0, 50));
        // 反着写页码也接受（系统对话框允许 from > to 的输入）。
        let reversed = resolve_range(Requested::Pages { from: 3, to: 2 }, 1000, None, rows);
        assert_eq!(reversed.start, u64::from(rows));
        // 选区。
        let selection = resolve_range(
            Requested::Selection,
            1000,
            Some(Range::new(30, 45)),
            rows,
        );
        assert_eq!(selection, Range::new(30, 45));
        // 没有选区时退回全部。
        let fallback = resolve_range(Requested::Selection, 1000, None, rows);
        assert_eq!(fallback, Range::new(0, 1000));
        // 全部。
        assert_eq!(
            resolve_range(Requested::All, 77, None, rows),
            Range::new(0, 77)
        );
    }

    /// 页数超过上界时**拒绝**并说明，而不是只打前 500 页。
    #[test]
    fn the_page_cap_refuses_instead_of_truncating_silently() {
        let rows = u64::from(geometry(&settings(), &metrics(), 1).rows);
        let lines = rows * u64::from(MAX_PAGES) + 1;
        let layout = plan(&settings(), &metrics(), lines, Range::new(0, lines));
        assert!(layout.pages > MAX_PAGES);
        let reason = layout.page_cap_reason().expect("超限必须给原因");
        assert!(reason.contains("500"), "{reason}");
        assert!(reason.contains("页码范围"), "{reason}");
        assert!(plan(&settings(), &metrics(), 10, Range::new(0, 10))
            .page_cap_reason()
            .is_none());
        // 拒绝文案走 `Refused`，状态栏上说得清「没有打印」。
        let text = status_text(&Outcome::Refused(reason));
        assert!(text.starts_with("没有打印："), "{text}");
    }

    /// 长行按列宽截断（`…`），**不**折行；Tab 按 4 列展开；CJK 占 2 列。
    #[test]
    fn long_lines_are_truncated_not_wrapped() {
        let (text, cut) = fit_line(b"abcdefgh", 4, Encoding::Utf8);
        assert!(cut);
        assert_eq!(text, "abc…");
        let (text, cut) = fit_line("你好世界".as_bytes(), 4, Encoding::Utf8);
        assert!(cut, "4 列只放得下两个汉字，但 `…` 也要占一列");
        assert_eq!(text, "你…");
        let (text, cut) = fit_line(b"a\tb", 8, Encoding::Utf8);
        assert!(!cut);
        assert_eq!(text, "a   b", "Tab 从第 1 列推进到第 4 列");
        let (text, cut) = fit_line(b"short", 80, Encoding::Utf8);
        assert!(!cut && text == "short");
    }

    /// UTF-16 / GB18030 的行也能打印（用文档自己的编码解码）。
    #[test]
    fn non_utf8_lines_are_decoded_with_the_document_encoding() {
        let (text, _) = fit_line(&[0x60, 0x4F, 0x7D, 0x59], 10, Encoding::Utf16Le);
        assert_eq!(text, "你好");
    }

    /// 页眉带文件名与路径；页脚在选区打印里也是 1..M。
    #[test]
    fn the_header_names_the_file_and_the_path() {
        let layout = plan(&settings(), &metrics(), 10, Range::new(0, 10));
        assert_eq!(
            layout.header_text("main.rs", Some(r"C:\work\main.rs")),
            r"main.rs — C:\work\main.rs"
        );
        assert_eq!(layout.header_text("无标题", None), "无标题");
        // 超长路径被截断到列宽。
        let header = layout.header_text("x", Some(&"a".repeat(1000)));
        assert!(header.chars().count() <= layout.geometry.columns as usize, "{header:?}");
        assert!(header.ends_with('…'));
        // 选区打印的页码从 1 起。
        let selection = plan(&settings(), &metrics(), 100, Range::new(50, 60));
        assert_eq!(selection.footer_text(0), "第 1 / 共 1 页");
    }

    /// 每页只读自己那几行：第 2 页不会从第 0 行读起。
    #[test]
    fn page_content_reads_only_the_lines_of_one_page() {
        struct Fake {
            asked: Vec<u64>,
        }
        impl LineSource for Fake {
            fn line(&mut self, line: u64) -> Option<Vec<u8>> {
                self.asked.push(line);
                Some(format!("line {line}").into_bytes())
            }
        }
        let layout = plan(&settings(), &metrics(), 100, Range::new(20, 100));
        let rows = layout.geometry.rows;
        let expected = layout.page_rows(1).len();
        assert!(expected > 0 && expected <= u64::from(rows));
        let mut fake = Fake { asked: Vec::new() };
        let content = page_content(
            &layout,
            1,
            &mut fake,
            "f.txt",
            Some("f.txt"),
            Encoding::Utf8,
        );
        let start = 20 + u64::from(rows);
        assert_eq!(fake.asked.len(), expected as usize, "只读第 2 页覆盖的行");
        assert_eq!(fake.asked[0], start);
        assert_eq!(content.lines[0].number, start);
        assert_eq!(content.lines[0].text, format!("line {start}"));
        assert_eq!(content.header, "f.txt — f.txt");
        assert_eq!(content.footer, format!("第 2 / 共 {} 页", layout.pages));
        assert_eq!(content.truncated, 0);
    }

    /// 读不出来的行在页面上留一行提示（不静默消失）。
    #[test]
    fn a_missing_line_is_visible_on_the_page() {
        struct Broken;
        impl LineSource for Broken {
            fn line(&mut self, _line: u64) -> Option<Vec<u8>> {
                None
            }
        }
        let layout = plan(&settings(), &metrics(), 5, Range::new(0, 5));
        let content = page_content(&layout, 0, &mut Broken, "x", None, Encoding::Utf8);
        assert_eq!(content.lines.len(), 5);
        assert!(content.lines.iter().all(|l| l.missing));
        assert!(content.lines[0].text.contains("读不出来"));
    }

    /// 取消 / 失败 / 成功三种结局都有**可见**的一句话。
    #[test]
    fn outcomes_are_visible_in_the_status_bar() {
        assert!(status_text(&Outcome::Cancelled).contains("取消"));
        let text = status_text(&Outcome::Unavailable(
            "没有可用的打印机（先安装一台，或选择 Microsoft Print to PDF）".into(),
        ));
        assert!(text.starts_with("打印失败："), "{text}");
        assert!(text.contains("打印机"), "{text}");
        let text = status_text(&Outcome::Sent {
            pages: 3,
            device: "Microsoft Print to PDF".into(),
        });
        assert!(text.contains("已发送 3 页"), "{text}");
        assert!(text.contains("文档未改动"), "{text}");
    }

    /// 字号被夹在 6–18 pt：设置文件里写 200 不会把纸打爆。
    #[test]
    fn the_font_size_is_clamped_to_the_documented_range() {
        let wild = Settings {
            font_pt: 200,
            ..settings()
        };
        assert_eq!(wild.clamped().font_pt, MAX_FONT_PT);
        let tiny = Settings {
            font_pt: 1,
            ..settings()
        };
        assert_eq!(tiny.clamped().font_pt, MIN_FONT_PT);
    }

    /// 行号槽按总行数位数留宽；关掉时正文列数变多。
    #[test]
    fn line_numbers_take_a_gutter_and_can_be_turned_off() {
        let with = Settings {
            line_numbers: true,
            ..settings()
        };
        let g_with = geometry(&with, &metrics(), 123_456);
        let g_without = geometry(&settings(), &metrics(), 123_456);
        assert!(g_with.gutter > 0);
        assert_eq!(g_without.gutter, 0);
        assert!(g_with.columns < g_without.columns);
        assert!(g_with.gutter >= 6 * g_with.char_w, "6 位行号至少 6 个字宽");
    }

    /// 没有行索引的大文件**拒绝打印**（否则按行取字节会退化成全文扫描）。
    #[test]
    fn a_large_unindexed_document_is_refused_instead_of_scanned() {
        assert!(index_required_reason(1_000, false).is_none());
        let reason = index_required_reason(UNINDEXED_MAX_LINES + 1, false)
            .expect("超过上界必须给原因");
        assert!(reason.contains("行索引"), "{reason}");
        assert!(
            index_required_reason(5_000_000, true).is_none(),
            "有索引时多大都能打"
        );
    }
}
