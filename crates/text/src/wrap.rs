//! **阶段四 1.1**：自动换行（软换行）的**纯布局层** —— 「一整行字节 → 若干视觉行」。
//!
//! # 一句话
//!
//! 一个缓冲行（buffer line）在屏幕上可以占**多个视觉行**（visual row）。本模块只回答
//! 一件事：**给定一行的字节与视口宽度，把它切成几段、每段是哪几个字节**。
//! 它零 Win32、零像素、零 IO，所以整套单测跑得过。
//!
//! # 关掉换行时**逐字节等价**（本模块的第一条纪律）
//!
//! [`segments`] 在「宽度足够放下整行」时返回**恰好一段** `[(0, len)]` —— 那正是
//! 「没有换行」的形态。调用方（`TextView`）据此走原来那条排版路径，输出的
//! `RenderedRow` 与 1.1 之前**逐字节相同**。这条由
//! `wide_enough_returns_one_segment_covering_the_whole_line` 与
//! `no_wrap_is_byte_identical_to_the_old_layout` 从两个层面钉住。
//!
//! # 为什么按**列**断而不是按**字符数**断
//!
//! 排版层的宽度规则是「CJK 2 列、ASCII 1 列、Tab 推到下一个 4 列制表位」
//! （[`crate::width`]）。按字符数断会让一行中文明明只有 40 个字却占了 80 列 ——
//! 屏幕右半边空着、左边溢出。所以断点必须按**列**算，与 [`crate::layout`] 用
//! **同一套** `char_width` / `tab_advance`（本模块直接复用它们，不重写）。
//!
//! # 为什么不拆宽字符（与截断那条同一条纪律）
//!
//! 一个 2 列的汉字若只剩 1 列，本模块**不**把它画进去（会变成半个字形），而是把它
//! 整个推到下一视觉行 —— 与 [`crate::layout::layout_line`]「截断不拆宽字符」完全
//! 一致。代价是视觉行右缘可能空 1 列，收益是永远不出现半个字。
//!
//! # 上界（超长行保护仍然有效）
//!
//! 换行**不**取消 [`crate::layout::DEFAULT_MAX_COLUMNS`] 的截断保护：单行 100 MB 仍然
//! 会在 5120 列处停手（`segments` 的总列数有上界），只是那 5120 列现在会被**折成
//! 多个视觉行**而不是一行横向截断。也就是说「换行」改变的是**显示形态**，不是
//! 「最多排多少列」那条安全阀。

use crate::width::{char_width, next_char, tab_advance, Utf8Stream};

/// 一个视觉行：这一整行字节里的一个**字节区间** `[start, end)`。
///
/// `start`/`end` 是**相对这一行行首**的下标（不是文档偏移 —— 那是调用方的事）。
/// 相邻两段首尾相接（`segments[i].end == segments[i+1].start`），拼起来覆盖
/// `[0, 行长度)` 的前缀（可能因为 5120 列上界而**不**覆盖到行尾，见模块文档）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Segment {
    /// 段起点（行内字节下标，含）。
    pub start: u32,
    /// 段终点（行内字节下标，不含）。
    pub end: u32,
}

impl Segment {
    /// 这一段的字节长度。
    pub fn len(&self) -> u32 {
        self.end - self.start
    }

    /// 空段（不该出现，但给个判据）。
    pub fn is_empty(&self) -> bool {
        self.end <= self.start
    }
}

/// 把一行字节按 `max_columns` 切成若干视觉行。
///
/// # 参数
///
/// - `bytes`：这一行的**正文**（不含行尾）。
/// - `max_columns`：一个视觉行最多几列。`0` 会被当成 `1`（防守：不能让断点停在原地）。
///
/// # 返回
///
/// 至少一段。宽度够放整行时**恰好一段** `[Segment { start: 0, end: len }]`。
///
/// # 复杂度与上界
///
/// 逐字符走一遍这一行，遇列数到顶就断。总列数封顶在
/// [`crate::layout::DEFAULT_MAX_COLUMNS`]（与截断保护同一个上界），所以**一条 100 MB
/// 的行**在这里的代价是「5120 列那么多个字符」而不是「整行」—— 与排版层的截断同量级。
///
/// # 断点位置的字节下标从哪来
///
/// `next_char` 自己不报「吃了几个字节」，但它会推进 `Utf8Stream::pos`。所以这里
/// 读 `pos` 的前后差，而**不是**另写一个字节长度函数 —— 后者一旦与 `next_char`
/// 的解码规则有一处分叉，段边界就会落在字符中间（半个汉字）。用同一个 `pos`
/// 就等于「段边界与排版层逐字节一致」，这是构造性的保证。
pub fn segments(bytes: &[u8], max_columns: u32) -> Vec<Segment> {
    let limit = max_columns.max(1);
    let cap = crate::layout::DEFAULT_MAX_COLUMNS;

    // 快路径：先量一下整行宽度。够放就是一段 —— 这是「关掉换行时逐字节等价」的落点，
    // 也是绝大多数短行（源码、日志）的路径（量一遍 + 一次比较，没有分段分配）。
    if crate::layout::measure_columns(bytes, limit) < limit {
        return vec![Segment {
            start: 0,
            end: bytes.len() as u32,
        }];
    }

    let mut out: Vec<Segment> = Vec::new();
    let mut seg_start = 0usize; // 当前段在 `bytes` 里的起点
    let mut col = 0u32; // 当前段内已用列数（段起点算作 0）
    let mut total_cols = 0u32; // 整行累计列数（5120 上界）
    let mut stream = Utf8Stream::new();
    while stream.pos() < bytes.len() {
        if total_cols >= cap {
            // 撞上超长行上界：与截断保护同一个 5120 列。
            break;
        }
        let char_start = stream.pos();
        let Some((ch, _)) = next_char(bytes, &mut stream) else {
            break;
        };
        let char_end = stream.pos();
        let adv = if ch == '\t' {
            tab_advance(col) - col
        } else {
            u32::from(char_width(ch))
        };
        // 段内放不下这个字符 → 在**这个字符之前**断，它成为下一段的开头。
        // `adv == 0`（零宽控制符）永不触发断行（它不占列）。
        // `char_start == seg_start`（段是空的）时不断 —— 否则会空转（一个比 `limit`
        // 还宽的字符独占一段，见下面的防御）。
        if adv > 0 && col + adv > limit && char_start > seg_start {
            out.push(Segment {
                start: seg_start as u32,
                end: char_start as u32,
            });
            seg_start = char_start;
            // 在新段起点重算这个字符的推进（Tab 尤其：新段起点不同，制表位也不同）。
            col = if ch == '\t' {
                tab_advance(0) - 0
            } else {
                u32::from(char_width(ch))
            };
            total_cols += col;
            // 防御：单个字符比 `limit` 还宽（`limit == 1` 且是个汉字）—— 让它独占
            // 一段，而不是无限把它推到下一段（那时 `char_start == seg_start`，上面的
            // 条件会挡住，于是它会一直停在原地）。
            if col >= limit {
                out.push(Segment {
                    start: seg_start as u32,
                    end: char_end as u32,
                });
                seg_start = char_end;
                col = 0;
            }
            continue;
        }
        col += adv;
        total_cols += adv;
    }
    // 最后一段到**行尾**（撞了上界时 `stream.pos() < bytes.len()`，就截在 `stream.pos()`）。
    if out.last().map(|s| s.end as usize) != Some(stream.pos()) {
        out.push(Segment {
            start: seg_start as u32,
            end: stream.pos() as u32,
        });
    }
    if out.is_empty() {
        // 空行 / 全是零宽符：一段空区间，与「一行不换行」的形态一致。
        out.push(Segment {
            start: 0,
            end: bytes.len() as u32,
        });
    }
    out
}

#[cfg(test)]
mod tests;
