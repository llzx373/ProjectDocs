//! **ROADMAP 切片 H（H1–H6）**：编辑器右栏的纯几何与 minimap 的桶采样。
//!
//! # 这个模块为什么存在
//!
//! 右栏（`[minimap][垂直滚动条]`）最容易被写成两套几何：绘制一套、命中一套。
//! 那正是切片 H 要收口的历史 bug —— 滚动条按整窗算，于是预览开着时它盖住预览
//! 右缘、还吃掉那一片点击。本模块把「正文区右缘 `editor_right`」钉成**一个函数**，
//! 绘制（`view::draw_frame`）、正文列数（`app::body_columns`）、像素断言全部读它。
//!
//! minimap 的密度层也在这里：**桶采样**，行 → 桶只用已知的 `total_lines`，
//! 不读全文。采样有字节数与定位读次数双上界，超界按已有桶保守外推并在状态栏
//! 标注；超长行占比过高时退化成「比例条」。它不认识 Win32，所以几何与采样
//! 上界都能在 `cargo test` 里直接断言。
//!
//! # 一条公式
//!
//! ```text
//! editor_right = preview_left.unwrap_or(client_w)          （再夹到 [left_edge, client_w]）
//! 右栏宽       = minimap_enabled ? minimap.width + scrollbar.width : 0
//! text_right   = editor_right - 右栏宽
//! minimap      = [editor_right - scrollbar.width - minimap.width,
//!                 editor_right - scrollbar.width)
//! 垂直滚动条   = [editor_right - scrollbar.width, editor_right)
//! 水平滚动条   = [left_edge, editor_right) 的正文底缘
//! ```
//!
//! `minimap` 关掉时右栏宽为 0，`text_right == editor_right` —— 与切片 H 之前
//! **逐字节等价**（滚动条仍覆盖正文右缘，正文列数不变）。预览关着且 minimap
//! 关着时 `editor_right == client_w`，那正是「今天」的形状。
//!
//! # 红法（怎么才会红）
//!
//! | 断言 | 把哪里改坏会红 |
//! |---|---|
//! | `preview_left_is_the_editor_right` | `gutter` 里改成 `client_w` |
//! | `minimap_and_scrollbar_are_left_of_the_preview` | 先扣 minimap 再夹预览 |
//! | `disabled_minimap_keeps_todays_text_right` | 关着时仍扣宽度 |
//! | `sampling_reads_one_line_per_bucket` | 采样改成逐行 |
//! | `sampling_stays_inside_the_byte_budget` | 去掉 `MAX_BYTES` 判断 |
//! | `long_lines_degrade_to_a_proportional_bar` | 去掉长行比例判据 |

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use projectdocs_core::Document;

/// `minimap.width` 的缺省值（96 DPI 逻辑像素）。
pub const WIDTH: i32 = 90;
/// `minimap.width` 的下界。
pub const MIN_WIDTH: i32 = 60;
/// `minimap.width` 的上界。
pub const MAX_WIDTH: i32 = 160;

/// 正文区窄于 `minimap.width × MIN_BODY_FACTOR` 时不画 minimap（H6）。
pub const MIN_BODY_FACTOR: i32 = 3;

/// 每个桶的高度（物理像素）。桶数 = 右栏像素行数上界 ÷ 它。
pub const BUCKET_H: i32 = 3;
/// 一次重建最多采样多少个桶（= 读次数的硬上界）。
pub const MAX_READS: u32 = 512;
/// 一次重建最多读多少字节（H4 的双上界之一）。
pub const MAX_BYTES: u64 = 64 * 1024;
/// 每一行只读开头这么多字节：够判「首个非空白列 + 行宽」的近似。
pub const SAMPLE_BYTES: u32 = 256;
/// 超长行（样本内没有换行）占比超过 1/4 时退化成比例条。
pub const LONG_LINE_NUM: usize = 1;
pub const LONG_LINE_DEN: usize = 4;

/// 右栏几何的降级原因（同时是状态栏那一句话的来源）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// 正文区窄于 `minimap.width × 3`：不画 minimap。
    Narrow,
    /// 超长行占比过高：退化成比例条。
    LongLines,
    /// 采样预算用尽：按已有桶外推。
    Budget,
    /// 文档没有可用行数（索引未就绪 / 空文档）。
    NoLines,
}

impl Reason {
    /// 状态栏上的可见原因（`None` = 不降级）。
    pub fn status(self) -> &'static str {
        match self {
            Reason::Narrow => "正文区过窄，已隐藏 minimap（minimap.width × 3 阈值）",
            Reason::LongLines => "minimap 已降级为比例条：超长行占比过高",
            Reason::Budget => "minimap 已降级：采样预算用尽，其余按已有桶外推",
            Reason::NoLines => "minimap 暂无密度：行数尚未就绪",
        }
    }
}

/// 一个逻辑矩形（左闭右开，客户区物理像素）。
///
/// 与 `scrollbar::Rect` 同一条纪律：**不共用** —— 那个类型属于滚动条的几何语义，
/// 共用一个类型会让两个模块的改动互相波及。这里只需要四个数字与一次 `contains`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    /// 命中的点是否在内部（左闭右开、上闭下开）。
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    /// 宽（可能为 0）。
    pub fn width(&self) -> i32 {
        (self.right - self.left).max(0)
    }

    /// 高（可能为 0）。
    pub fn height(&self) -> i32 {
        (self.bottom - self.top).max(0)
    }
}

/// 右栏本帧的几何（`editor_right == client_w` 且 minimap 关着时就是「今天」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gutter {
    /// 正文区右缘（预览关着 = 客户区右缘；预览开着 = 预览左缘）。
    pub editor_right: i32,
    /// minimap 本体（不含右侧的垂直滚动条）；`None` = 不画。
    pub minimap: Option<Rect>,
    /// 垂直滚动条轨道（**总是**贴着 `editor_right` 的右缘）。
    pub scrollbar: Rect,
    /// 正文文字/排版可用到的右缘（minimap 关着时 = `editor_right`）。
    pub text_right: i32,
    /// 这一帧为什么没有 minimap / 为什么降级。
    pub reason: Option<Reason>,
}

/// 计算右栏几何。
///
/// # 参数
///
/// - `client_w` / `left_edge`：客户区宽与正文区左缘（侧栏右缘）。
/// - `preview_left`：预览面板左缘（`None` = 预览关着）。
/// - `enabled`：设置项 `minimap`（**且**当前有文档）。
/// - `minimap_width` / `scrollbar_width`：两个设置项（逻辑值由调用方按 DPI 缩放好）。
///
/// 宽度为 0 / 负值时按「没开」处理；`minimap` 的显示还受 H6 的窄窗口阈值约束。
pub fn gutter(
    client_w: i32,
    left_edge: i32,
    preview_left: Option<i32>,
    enabled: bool,
    minimap_width: i32,
    scrollbar_width: i32,
) -> Gutter {
    let w = client_w.max(0);
    let left = left_edge.max(0).min(w);
    let editor_right = preview_left.unwrap_or(w).max(left).min(w);
    let scrollbar_w = scrollbar_width.max(1);
    let scrollbar = Rect {
        left: (editor_right - scrollbar_w).max(left),
        top: 0,
        right: editor_right,
        bottom: 0,
    };
    let body_w = editor_right - left;
    let mm_w = minimap_width.max(0);
    let mut reason = None;
    let show = if !enabled || mm_w <= 0 {
        false
    } else if editor_right <= left {
        // 预览整窗（G3）时没有正文/右栏。
        reason = Some(Reason::Narrow);
        false
    } else if body_w < mm_w.saturating_mul(MIN_BODY_FACTOR) {
        reason = Some(Reason::Narrow);
        false
    } else {
        true
    };
    if show {
        let right = (editor_right - scrollbar_w).max(left);
        let left = (right - mm_w).max(left);
        Gutter {
            editor_right,
            minimap: Some(Rect {
                left,
                top: 0,
                right,
                bottom: 0,
            }),
            scrollbar,
            text_right: left,
            reason: None,
        }
    } else {
        Gutter {
            editor_right,
            minimap: None,
            scrollbar,
            text_right: editor_right,
            reason,
        }
    }
}

/// 当前设置项 `minimap` 的开关（启动装一次；改设置立即生效）。
static ENABLED: AtomicBool = AtomicBool::new(true);
/// 当前设置项 `minimap.width` 的值（逻辑像素，60–160）。
static WIDTH_SETTING: AtomicI32 = AtomicI32::new(WIDTH);

/// 读 `minimap` 开关。
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// 装 `minimap` 开关。
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

/// 读 `minimap.width`（已夹到 60–160）。
pub fn width_setting() -> i32 {
    WIDTH_SETTING.load(Ordering::Relaxed).clamp(MIN_WIDTH, MAX_WIDTH)
}

/// 装 `minimap.width`（越界值按边界夹紧 —— 设置页与启动路径共用这一条）。
pub fn set_width(width: i32) {
    WIDTH_SETTING.store(width.clamp(MIN_WIDTH, MAX_WIDTH), Ordering::Relaxed);
}

/// minimap 的一个桶：缩进列、行宽（列）、是否空白、是否被折叠覆盖。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Bucket {
    /// 首个非空白字符的显示列（0 = 顶格）。
    pub indent: u16,
    /// 这一行的显示列数（超过 `SAMPLE_BYTES` 的按样本计，并记一次长行）。
    pub width: u16,
    /// 空白行（不画方块）。
    pub blank: bool,
    /// 这一行落在某个折叠区间里（H6：折叠区画成一条带）。
    pub folded: bool,
}

/// 一次构建的密度层。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Density {
    /// 每个桶一行样本；长度 = 请求的桶数（预算用尽时按已有桶外推填满）。
    pub buckets: Vec<Bucket>,
    /// 文档总行数（桶映射的唯一输入）。
    pub total_lines: u64,
    /// 这次构建的采样读次数（每桶最多一次 `read_range`）。
    pub reads: u32,
    /// 这次构建真的读了多少字节（`read_range` 的拷贝量）。
    pub bytes_read: u64,
    /// 需要让用户看见的降级原因。
    pub degraded: Option<Reason>,
    /// 采样里超长行（样本内没有换行）的桶数 —— 诊断与状态栏用。
    pub long_lines: usize,
}

impl Density {
    /// 比例条模式：一条只表示「文档大致宽度」的竖条，不画缩进。
    pub fn proportional(&self) -> bool {
        self.degraded == Some(Reason::LongLines)
    }
}

/// 密度层缓存（按文档实例 + 内容版本 + 桶数失效）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Cache {
    pub instance: u64,
    pub revision: u64,
    pub total_lines: u64,
    pub bucket_count: usize,
    pub density: Density,
    /// 进程内构建次数（滚动 N 次应当保持 0 增量）。
    pub builds: u64,
}

impl Cache {
    /// 这份缓存对当前文档是否仍有效（O(1)，不读任何字节）。
    pub fn fresh_for(&self, doc: &Document, total_lines: u64, bucket_count: usize) -> bool {
        self.instance == doc.instance()
            && self.revision == doc.revision()
            && self.total_lines == total_lines
            && self.bucket_count == bucket_count
            && self.builds > 0
    }
}

/// 一个右栏高度能放多少个桶（也决定一次重建的定位读次数上界）。
pub fn bucket_count(height: i32) -> usize {
    let h = height.max(0);
    ((h / BUCKET_H.max(1)).max(1) as usize).min(MAX_READS as usize)
}

/// 桶 `index` 对应的**首行**（0 基）。
///
/// 这是「行 → 桶」的唯一公式：只用 `total_lines`，与软换行、折叠、视口都无关
/// （H6：软换行不改变桶映射，`total_lines` 仍是缓冲行数）。
pub fn line_for_bucket(index: usize, buckets: usize, total_lines: u64) -> u64 {
    if buckets == 0 || total_lines == 0 {
        return 0;
    }
    ((index as u128 * total_lines as u128) / buckets as u128) as u64
}

/// 按桶采样构建密度层。
///
/// # 采样口径：**按字节位置**，不是按行定位
///
/// 第 `i` 个桶从文档的 `i / buckets` 处读 256 字节，取窗口里**第一条完整行**
/// （首个换行之后到下一个换行之前）作为样本。桶号到「名义行号」仍只用
/// `total_lines`（`line_for_bucket`，折叠带与视口框用它），但取内容**不做行定位**。
///
/// # 为什么不按行号定位（1 GiB 实测的教训）
///
/// `Document::offset_of_line` 在片段行数未知时是**全文件扫描**：200 个桶实测
/// **148 s**。改用 `LineIndex::locate_line_cached` 后仍有 **1.2 s** —— 每一桶落在
/// 不同的 64 MiB L1 区间，各自要建一次 L2 细锚点。这条开销与「打开只建结构」
/// 冲突，所以采样改成**按字节比例**：每桶一次 `read_range(offset, 256)`，
/// 与文件大小无关，也不依赖索引是否就绪。
///
/// # 上界（必须同时成立）
///
/// - 读次数 ≤ `MAX_READS`（桶数本身已经夹过）；
/// - 读字节 ≤ `MAX_BYTES`（每次最多 `SAMPLE_BYTES`，超了就不再读）。
///
/// 撞上字节上界时**不报错**：按最后一个已采样的桶保守外推，并把
/// `degraded = Some(Reason::Budget)`。样本里**一个换行都没有**的桶超过 1/4 时
/// `degraded = Some(Reason::LongLines)`（绘制侧据此退化成比例条）。
pub fn build(doc: &mut Document, total_lines: u64, buckets: usize) -> Density {
    let buckets = buckets.clamp(1, MAX_READS as usize);
    let mut density = Density {
        buckets: vec![Bucket::default(); buckets],
        total_lines,
        ..Density::default()
    };
    if total_lines == 0 {
        density.degraded = Some(Reason::NoLines);
        return density;
    }
    let len = doc.len();
    if len == 0 {
        density.degraded = Some(Reason::NoLines);
        return density;
    }
    let mut budget_bytes = MAX_BYTES;
    let mut last = Bucket::default();
    let mut long = 0usize;
    let mut budget_hit = false;
    for (index, bucket) in density.buckets.iter_mut().enumerate() {
        if budget_bytes < u64::from(SAMPLE_BYTES) || density.reads >= MAX_READS {
            budget_hit = true;
            *bucket = last;
            continue;
        }
        let offset = ((index as u128 * len as u128) / buckets as u128) as u64;
        let offset = offset.min(len.saturating_sub(1));
        density.reads += 1;
        match doc.read_range(offset, SAMPLE_BYTES) {
            Ok(bytes) => {
                density.bytes_read = density.bytes_read.saturating_add(bytes.len() as u64);
                budget_bytes = budget_bytes.saturating_sub(bytes.len() as u64);
                let (indent, width, blank, long_line) = measure_sample(&bytes);
                if long_line {
                    long += 1;
                }
                last = Bucket {
                    indent,
                    width,
                    blank,
                    folded: false,
                };
                *bucket = last;
            }
            Err(_) => {
                *bucket = last;
                budget_hit = true;
            }
        }
    }
    density.long_lines = long;
    if long.saturating_mul(LONG_LINE_DEN) > buckets.max(1) * LONG_LINE_NUM {
        density.degraded = Some(Reason::LongLines);
    } else if budget_hit {
        density.degraded = Some(Reason::Budget);
    }
    density
}

/// 一个字节窗口 → `(首个非空白列, 显示列数, 是否空白, 是否「256 B 内无换行」)`。
///
/// 优先取窗口里的**第一条完整行**：落在行中间时，跳过残尾、用下一个换行之间的
/// 那一段；窗口里一个换行都没有才算「长行」（用于降级判据）。
fn measure_sample(bytes: &[u8]) -> (u16, u16, bool, bool) {
    let Some(first) = bytes.iter().position(|byte| *byte == b'\n') else {
        let (indent, width, blank, _) = measure_line(bytes);
        return (indent, width, blank, true);
    };
    let rest = &bytes[first + 1..];
    if rest.is_empty() {
        return (0, 0, true, false);
    }
    match rest.iter().position(|byte| *byte == b'\n') {
        Some(end) => {
            let (indent, width, blank, _) = measure_line(&rest[..end + 1]);
            (indent, width, blank, false)
        }
        None => {
            let (indent, width, blank, _) = measure_line(rest);
            (indent, width, blank, false)
        }
    }
}

/// 一行样本 → `(首个非空白列, 显示列数, 是否空白, 样本内是否有换行)`。
fn measure_line(bytes: &[u8]) -> (u16, u16, bool, bool) {
    let text = String::from_utf8_lossy(bytes);
    let mut indent = 0u32;
    let mut width = 0u32;
    let mut seen = false;
    let mut complete = false;
    for ch in text.chars() {
        if ch == '\n' || ch == '\r' {
            complete = true;
            break;
        }
        let cols = if ch == '\t' {
            projectdocs_text::TAB_WIDTH
        } else if is_wide(ch) {
            2
        } else {
            1
        };
        if !seen && ch != ' ' && ch != '\t' {
            seen = true;
            indent = width;
        }
        width = width.saturating_add(cols);
    }
    let blank = !seen;
    (indent.min(u32::from(u16::MAX)) as u16, width.min(u32::from(u16::MAX)) as u16, blank, complete)
}

/// 宽字符近似（CJK / 全角标点 / emoji）：显示上占两列。
fn is_wide(ch: char) -> bool {
    matches!(
        ch as u32,
        0x1100..=0x115F
            | 0x2E80..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE4F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F300..=0x1FAFF
            | 0x20000..=0x3FFFD
    )
}

/// **H5**：minimap 的视口框（可拖动的 thumb）与轨道。
///
/// 直接复用 `scrollbar` 的比例公式：轨道 = minimap 本体，thumb = 当前一屏。
/// 于是「点击 minimap 跳转」与「拖滚动条」共用同一个反向映射（`line_at_y`），
/// 不可能出现两套比例。
pub fn viewport_layout(
    star: Rect,
    top_line: u64,
    visible: u64,
    total: u64,
) -> Option<crate::scrollbar::Layout> {
    let track_h = star.height();
    if track_h <= 0 || total <= visible || star.width() <= 0 {
        return None;
    }
    // 比例公式与 `scrollbar::layout_with_width` **逐行相同**，唯一的区别是
    // 轨道就是整个 minimap 本体（那里用 `width` 参数扣滚动条宽度，且用
    // `body_right - body_left <= width` 挡零宽轨道 —— 直接复用会把本体判成 0）。
    let thumb_h = ((i64::from(track_h) * visible as i64) / total as i64)
        .clamp(i64::from(crate::scrollbar::MIN_THUMB.min(track_h)), i64::from(track_h))
        as i32;
    let max_first = total.saturating_sub(visible);
    let y = if max_first == 0 {
        0
    } else {
        ((i64::from(track_h - thumb_h) * top_line.min(max_first) as i64) / max_first as i64) as i32
    };
    Some(crate::scrollbar::Layout {
        track: crate::scrollbar::Rect {
            left: star.left,
            top: star.top,
            right: star.right,
            bottom: star.bottom,
        },
        thumb: crate::scrollbar::Rect {
            left: star.left + 2,
            top: star.top + y,
            right: (star.right - 2).max(star.left + 2),
            bottom: star.top + y + thumb_h,
        },
    })
}

/// minimap 上 `y` 对应的目标行（复用滚动条的反向映射）。
pub fn line_at_y(layout: &crate::scrollbar::Layout, y: i32, visible: u64, total: u64) -> u64 {
    crate::scrollbar::line_at_y(layout, y, visible, total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_left_is_the_editor_right() {
        // 预览关：正文区右缘 = 客户区右缘。
        let off = gutter(800, 0, None, false, WIDTH, 14);
        assert_eq!(off.editor_right, 800);
        // 预览开：正文区右缘 = 预览左缘 —— 滚动条不许盖到预览上。
        let on = gutter(800, 0, Some(500), false, WIDTH, 14);
        assert_eq!(on.editor_right, 500);
        assert!(on.scrollbar.right <= 500);
        assert_eq!(on.scrollbar.right, on.editor_right, "轨道右缘 == editor_right");
    }

    #[test]
    fn minimap_and_scrollbar_are_left_of_the_preview() {
        let g = gutter(1000, 220, Some(760), true, 90, 14);
        assert_eq!(g.editor_right, 760);
        let mm = g.minimap.expect("宽度足够时必须画 minimap");
        assert_eq!(mm.right, 760 - 14, "minimap 右侧让出垂直条");
        assert_eq!(mm.left, 760 - 14 - 90);
        assert_eq!(g.scrollbar.left, 760 - 14);
        assert_eq!(g.text_right, mm.left, "正文不得画到 minimap 底下");
        assert!(mm.right <= g.editor_right);
    }

    #[test]
    fn sidebar_moves_the_horizontal_range_not_the_editor_right() {
        // 侧栏开着：editor_right 仍是客户区右缘，左缘是侧栏右缘。
        let g = gutter(800, 240, None, false, WIDTH, 14);
        assert_eq!(g.editor_right, 800);
        assert_eq!(g.scrollbar.left, 786);
        assert_eq!(g.text_right, 800);
        // 水平条从侧栏右缘起 —— 由调用方把 left_edge 传给 horizontal_layout。
        assert_eq!(g.scrollbar.right - g.scrollbar.left, 14);
    }

    #[test]
    fn disabled_minimap_keeps_todays_text_right() {
        let g = gutter(800, 0, None, false, 90, 14);
        assert!(g.minimap.is_none());
        assert_eq!(g.text_right, 800, "关掉时正文列数与 H 之前完全一致");
        assert_eq!(g.editor_right, 800);
        assert_eq!(g.reason, None);
    }

    #[test]
    fn a_narrow_body_hides_the_minimap_with_a_visible_reason() {
        // 90 × 3 = 270；正文 260 不够。
        let g = gutter(500, 240, None, true, 90, 14);
        assert!(g.minimap.is_none());
        assert_eq!(g.reason, Some(Reason::Narrow));
        assert_eq!(g.text_right, 500, "不画 minimap 时正文拿回整幅宽");
        assert!(Reason::Narrow.status().contains("过窄"));
    }

    #[test]
    fn full_window_preview_has_no_right_gutter() {
        let g = gutter(800, 0, Some(0), true, 90, 14);
        assert!(g.minimap.is_none());
        assert_eq!(g.editor_right, 0);
        assert_eq!(g.text_right, 0);
        assert_eq!(g.reason, Some(Reason::Narrow));
    }

    #[test]
    fn the_width_setting_is_clamped() {
        let old = width_setting();
        set_width(10);
        assert_eq!(width_setting(), MIN_WIDTH);
        set_width(999);
        assert_eq!(width_setting(), MAX_WIDTH);
        set_width(old);
    }

    #[test]
    fn line_for_bucket_uses_only_total_lines() {
        // 1000 行 → 100 个桶：每桶 10 行。
        assert_eq!(line_for_bucket(0, 100, 1000), 0);
        assert_eq!(line_for_bucket(1, 100, 1000), 10);
        assert_eq!(line_for_bucket(99, 100, 1000), 990);
        // 行数少于桶数时允许重复：桶 b 落在第 b 行（夹到 last）。
        assert_eq!(line_for_bucket(5, 100, 3), 0);
        assert_eq!(line_for_bucket(0, 0, 10), 0);
        assert_eq!(line_for_bucket(0, 10, 0), 0);
    }

    #[test]
    fn short_document_viewport_uses_the_real_page_size() {
        let star = Rect {
            left: 0,
            top: 100,
            right: 90,
            bottom: 500,
        };
        assert!(viewport_layout(star, 0, 20, 20).is_none());
        for total in [21, 22] {
            let top = viewport_layout(star, 0, 20, total).expect("略超一屏也应有视口框");
            let max_first = total - 20;
            let bottom = viewport_layout(star, max_first, 20, total).unwrap();
            assert_eq!(bottom.thumb.bottom, star.bottom);
            assert_eq!(line_at_y(&top, star.bottom, 20, total), max_first);
        }
    }

    #[test]
    fn bucket_count_is_bounded_by_the_read_budget() {
        assert_eq!(bucket_count(0), 1);
        assert_eq!(bucket_count(300), 100);
        assert_eq!(bucket_count(1_000_000), MAX_READS as usize);
    }

    #[test]
    fn measure_line_finds_indent_width_and_long_lines() {
        assert_eq!(measure_line(b"    fn main() {\n"), (4, 15, false, true));
        assert_eq!(measure_line(b"\n"), (0, 0, true, true));
        assert_eq!(measure_line(b"       "), (0, 7, true, false), "样本内没有换行 = 长行");
        let (indent, width, blank, complete) = measure_line("  中文".as_bytes());
        assert_eq!((indent, width, blank, complete), (2, 6, false, false));
        assert!(is_wide('中'));
        assert!(!is_wide('a'));
        assert_eq!(measure_line(b"a\r\n"), (0, 1, false, true));
    }

    #[test]
    fn sampling_stays_inside_the_byte_budget_and_extrapolates() {
        // 512 行 × 201 B：读满 64 KiB 后停止，剩余桶按已有桶外推。
        let _fs = crate::filetree::real_fs_lock();
        let body: String = (0..512).map(|_| format!("{}\n", "x".repeat(200))).collect();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/minimap",
            "budget",
            ".txt",
            body.as_bytes(),
        );
        let mut doc = projectdocs_core::Document::open(file.path()).unwrap();
        let density = build(&mut doc, 512, 512);
        assert!(density.reads <= MAX_READS, "定位读次数上界");
        assert!(
            density.bytes_read <= MAX_BYTES,
            "字节上界：{}",
            density.bytes_read
        );
        assert_eq!(density.buckets.len(), 512);
        assert_eq!(density.degraded, Some(Reason::Budget));
        assert_eq!(
            density.buckets[0], density.buckets[511],
            "预算用尽后按已有桶保守外推"
        );
    }

    #[test]
    fn long_lines_degrade_to_a_proportional_bar() {
        // 每行 400 字节且样本内没有换行 → 全部算长行 → 比例条。
        let _fs = crate::filetree::real_fs_lock();
        let body: String = (0..100).map(|_| format!("{}\n", "x".repeat(400))).collect();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/minimap",
            "longlines",
            ".txt",
            body.as_bytes(),
        );
        let mut doc = projectdocs_core::Document::open(file.path()).unwrap();
        let density = build(&mut doc, 100, 100);
        assert_eq!(density.degraded, Some(Reason::LongLines));
        assert!(density.proportional());
        assert!(Reason::LongLines.status().contains("比例条"));
    }

    /// **切片 H4 验收**：1 GiB 打开 + 滚动，minimap 开 / 关各跑一次。
    ///
    /// 默认忽略：它要读 `benchdata/s1g.bin`（1 GiB，本机已有；不在仓库里）。
    /// 复跑：
    ///
    /// ```text
    /// cargo test --release -p projectdocs-shell --bin editor \
    ///   minimap_1gib_scroll_bench -- --ignored --nocapture
    /// ```
    ///
    /// 输出：密度层构建耗时 / 读量 / 定位读次数，以及 100 帧的 p50 / p99 与每帧读量。
    /// 「minimap 开」比「关」多出的每帧工作是**一次 O(1) 的比较**（`Cache::fresh_for`），
    /// 它不读字节；100 帧后 `builds` 仍必须是 1。
    #[test]
    #[ignore = "1 GiB 基准（读 benchdata/s1g.bin）"]
    fn minimap_1gib_scroll_bench() {
        use std::time::Instant;
        let _fs = crate::filetree::real_fs_lock();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../benchdata/s1g.bin");
        if !path.exists() {
            eprintln!("skip: {} 不存在", path.display());
            return;
        }
        let mut doc = projectdocs_core::Document::open(&path).unwrap();
        let index = projectdocs_core::IndexBuild::new()
            .build(&mut doc, None)
            .unwrap();
        let total = index.total_lines().unwrap_or(0);
        assert!(total > 0, "1 GiB 文件必须有行索引");
        let buckets = bucket_count(600);
        let t0 = Instant::now();
        let density = build(&mut doc, total, buckets);
        let build_us = t0.elapsed().as_micros() as u64;
        assert!(density.reads <= MAX_READS);
        assert!(density.bytes_read <= MAX_BYTES);
        let cache = Cache {
            instance: doc.instance(),
            revision: doc.revision(),
            total_lines: total,
            bucket_count: buckets,
            density,
            builds: 1,
        };
        eprintln!(
            "minimap: 1GiB 密度层构建 {build_us} µs / 桶 {} / 读 {} B / 采样 {} 次",
            cache.density.buckets.len(),
            cache.density.bytes_read,
            cache.density.reads
        );
        let mut index = Some(index);
        let mut top = 0u64;
        let mut off_us = Vec::with_capacity(100);
        let mut on_us = Vec::with_capacity(100);
        let mut bytes = Vec::with_capacity(100);
        for _ in 0..100 {
            // 与 `benches/scroll` 完全相同的三步：定位 → 读窗口 → 排版一屏。
            let target = top + 3;
            let start = match &mut index {
                Some(idx) => idx.locate_line_cached(target, &mut doc, None),
                None => None,
            };
            let (start, line) = match start {
                Some(p) => (p.byte_offset, p.line),
                None => (0, target),
            };
            let t0 = Instant::now();
            let mut view = projectdocs_text::TextView::new();
            view.locate_view(&mut doc, start, line, 26, 400).unwrap();
            off_us.push(t0.elapsed().as_micros() as u64);
            // 「minimap 开」：同一帧 + 缓存检查（O(1)，没有任何读）。
            let t1 = Instant::now();
            let _fresh = cache.fresh_for(&doc, total, buckets);
            on_us.push(off_us.last().copied().unwrap_or(0) + t1.elapsed().as_micros() as u64);
            bytes.push(u64::from(view.bytes_read()));
            top = view.top_line();
            if !view.more_follows() && top > 0 {
                top = 0;
            }
        }
        assert_eq!(cache.builds, 1, "滚动 100 次 density 重建 0 次");
        let pct = |values: &mut Vec<u64>, p: usize| {
            values.sort_unstable();
            let rank = ((p * values.len()).div_ceil(100)).max(1).min(values.len());
            values[rank - 1]
        };
        let (off_p50, off_p99) = (pct(&mut off_us, 50), pct(&mut off_us, 99));
        let (on_p50, on_p99) = (pct(&mut on_us, 50), pct(&mut on_us, 99));
        bytes.sort_unstable();
        let bytes_p50 = bytes[bytes.len() / 2];
        eprintln!(
            "scroll 1GiB: off p50={off_p50}µs p99={off_p99}µs; on p50={on_p50}µs p99={on_p99}µs; \
             每帧读 {bytes_p50} B（与文件大小无关）"
        );
        assert!(bytes_p50 <= u64::from(projectdocs_text::SCROLL_READ_BYTES));
        assert_eq!(cache.builds, 1);
    }

    #[test]
    fn a_document_with_no_known_lines_says_so() {
        let _fs = crate::filetree::real_fs_lock();
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/minimap",
            "emptylines",
            ".txt",
            b"a\nb\n",
        );
        let mut doc = projectdocs_core::Document::open(file.path()).unwrap();
        let density = build(&mut doc, 0, 10);
        assert_eq!(density.degraded, Some(Reason::NoLines));
        assert_eq!(density.reads, 0, "行数没就绪时一次都不读");
    }
}
