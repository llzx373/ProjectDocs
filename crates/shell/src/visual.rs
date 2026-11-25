//! **阶段四 1.1c**：视觉行映射 —— 「缓冲行里的第几列 / 第几个字节」⇄「屏幕第几行」。
//!
//! # 一句话
//!
//! 软换行之后，`viewport.rows` 里的一个 `RenderedRow` 不再是「一整条缓冲行」，
//! 而是它的一段。本模块把这张表包成一个**双向映射**：
//!
//! ```text
//! (line_no, 行内字节)  ──row_of──▶  屏幕行下标
//! (line_no, 行内列)    ──row_of_col──▶ 屏幕行下标
//! 屏幕行下标 + 段内列  ──at / buffer_col──▶ (line_no, 行内列)
//! y 像素               ──row_at_y──▶ 屏幕行下标
//! ```
//!
//! 它是光标、鼠标命中、选区、当前行高亮、滚动的**唯一换算点**。不换行时
//! 每行只有一段（`seg_index == 0`、`start_col == 0`、`seg` 覆盖整行），映射退化成
//! 「`line - top_line`」—— 于是 1.1 之前的逐字节等价仍然成立。
//!
//! # 为什么映射必须读 `RenderedRow`，不能自己重算折行
//!
//! 折行的 Tab 制表位在续行会从 0 重算（见 `projectdocs_text::wrap`）。如果这里再用
//! 整行字节算一遍列号，就会与屏幕上的字形位置分叉 —— 那正是「光标比字偏半格」
//! 这类 bug 的唯一来源。所以本模块只读排版层的产出，一个字符都不解码。

use projectdocs_text::RenderedRow;

/// 一屏的视觉行表（与 `Viewport::rows` 同源）。
#[derive(Clone, Copy)]
pub struct Map<'a> {
    rows: &'a [RenderedRow],
}

// 有些方法只在测试里用（双向映射的细粒度查询）；生产路径只调 `row_of` /
// `row_at_y` / `line_rows` / `col_in_row` 的一部分。保留它们是为了让映射的
// 全部方向都有可断言的形式，而不是只留「刚好被生产代码用到」的那几个。
#[cfg_attr(not(test), allow(dead_code))]
impl<'a> Map<'a> {
    /// 包一张已排版的行表。
    pub fn new(rows: &'a [RenderedRow]) -> Self {
        Self { rows }
    }

    /// 底层的行表（诊断 / 绘制用）。
    pub fn rows(&self) -> &'a [RenderedRow] {
        self.rows
    }

    /// 有几行。
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// 空吗。
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// 这一屏真的折过行吗（有任何续行就是）。
    ///
    /// 只用于诊断/测试与「不换行时走旧分支」的短路，**不**参与坐标换算 ——
    /// 换算在两种形态下都读同一张表。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_wrapped(&self) -> bool {
        self.rows.iter().any(|r| r.seg_index > 0)
    }

    /// 屏幕第 `row` 行是哪一条（越界 → `None`）。
    pub fn at(&self, row: usize) -> Option<&'a RenderedRow> {
        self.rows.get(row)
    }

    /// **字节 → 行**：`line` 的第 `rel` 个字节落在哪个视觉行。
    ///
    /// 边界规则：`rel` 恰好在两段之间时算**下一段**（光标落在续行的行首），
    /// `rel == 行尾` 时算**最后一段**（光标在行尾）。空行只有一段，任何 `rel`
    /// （只可能是 0）都落到它。
    pub fn row_of(&self, line: u64, rel: u32) -> Option<usize> {
        let start = self.first_row_of(line)?;
        let mut last = start;
        for (i, r) in self.rows[start..]
            .iter()
            .enumerate()
            .take_while(|(_, r)| r.line_no == line)
        {
            last = start + i;
            if rel < r.seg.end {
                // 空段（`0..0`）也要能接住 `rel == 0`：否则空行会掉到下一行。
                if rel >= r.seg.start || r.seg.start == r.seg.end {
                    return Some(start + i);
                }
            }
        }
        // 行尾（以及所有段都覆盖不到的情形）：最后一段。
        Some(last)
    }

    /// **列 → 行**：`line` 的第 `col` 个**缓冲行屏幕列**落在哪个视觉行。
    ///
    /// 与 [`row_of`](Self::row_of) 同一条边界规则：列恰好在两段之间 → 下一段。
    pub fn row_of_col(&self, line: u64, col: u32) -> Option<usize> {
        let start = self.first_row_of(line)?;
        let mut last = start;
        for (i, r) in self.rows[start..]
            .iter()
            .enumerate()
            .take_while(|(_, r)| r.line_no == line)
        {
            last = start + i;
            if col < r.start_col.saturating_add(r.line.columns) {
                return Some(start + i);
            }
        }
        Some(last)
    }

    /// `line` 的第一个视觉行下标（不存在 → `None`）。
    pub fn first_row_of(&self, line: u64) -> Option<usize> {
        let i = self.rows.partition_point(|r| r.line_no < line);
        (self.rows.get(i)?.line_no == line).then_some(i)
    }

    /// `line` 占的视觉行范围 `[first, last]`（含两端；不存在 → `None`）。
    pub fn line_rows(&self, line: u64) -> Option<(usize, usize)> {
        let first = self.first_row_of(line)?;
        let mut last = first;
        while last + 1 < self.rows.len() && self.rows[last + 1].line_no == line {
            last += 1;
        }
        Some((first, last))
    }

    /// 鼠标 y（相对正文区顶，像素）→ 屏幕行下标。
    ///
    /// 与 `caret::Grid::line_at_y` 同一条纪律：`y < 0` 夹到顶行，超出底部夹到
    /// 最后一个**可见**行；空表 → `None`。
    pub fn row_at_y(&self, y: i32, line_height: i32, page_rows: usize) -> Option<usize> {
        if self.rows.is_empty() {
            return None;
        }
        if line_height <= 0 {
            return Some(0);
        }
        let rel = (y.max(0) / line_height) as usize;
        // 与 `Grid::line_at_y` **逐字一致**：夹到「一屏的第几行」，而不是夹到
        // 「实际排出来的行数」。后者会让「点在文档下方空白处」从旧行为的
        // 「回到文档首」变成「落到最后一行」—— 不换行时必须逐字节等价。
        Some(rel.min(page_rows.max(1).saturating_sub(1)))
    }

    /// 屏幕行下标 + 段内列 → 缓冲行内列（`start_col + 段内列`）。
    pub fn buffer_col(&self, row: usize, col_in_row: u32) -> Option<u32> {
        let r = self.rows.get(row)?;
        Some(r.start_col.saturating_add(col_in_row))
    }

    /// 屏幕行下标 + 缓冲行内列 → 段内列（夹到这一段的宽度）。
    pub fn col_in_row(&self, row: usize, buffer_col: u32) -> Option<u32> {
        let r = self.rows.get(row)?;
        Some(
            buffer_col
                .saturating_sub(r.start_col)
                .min(r.line.columns),
        )
    }

    /// 屏幕行下标 → `(行号, 段内列起点, 段终点)`，给「这一行从哪里开始/结束」用。
    pub fn bounds(&self, row: usize) -> Option<(u64, u32, u32, u32)> {
        let r = self.rows.get(row)?;
        Some((r.line_no, r.start_col, r.start_col + r.line.columns, r.seg.end))
    }

    /// 第一段的字节起点（不换行时是 0）。
    pub fn seg_start(&self, row: usize) -> Option<u32> {
        self.rows.get(row).map(|r| r.seg.start)
    }
}

#[cfg(test)]
mod tests;
