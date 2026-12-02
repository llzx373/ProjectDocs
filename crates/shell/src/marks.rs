//! **切片 A2（ROADMAP §4.1）**：Mark All 的命中区间 —— 纯数据，零 Win32。
//!
//! # 它是什么、不是什么
//!
//! 「把全部命中做临时高亮」只需要一份**排序、合并后的字节区间**。它不拥有文档、
//! 不读字节、不参与编辑决策 —— 这样「视图状态不改变文档字节」在类型上就成立：
//! 本模块没有任何修改 `Document` 的接口。
//!
//! | 属性 | 谁保证 |
//! |---|---|
//! | 不写文档、不进撤销栈 | 本类型只存区间，`app` 只在绘制层读它 |
//! | 有上界 | [`MAX_RANGES`]；撞界时 `set` 截断并返回 `true`（调用方报「已截断」） |
//! | 清除语义 | [`Marks::clear`]；新搜索前由 `app` 调（固定策略） |
//! | 编辑后不漂 | `app` 在整个文档发生变化时清空（一个被编辑过的文档的区间没有意义） |
//!
//! # 为什么合并重叠区间
//!
//! 正则的相邻命中（`a` 在 `aaa` 上是三处）与「同一行两处重叠」会让绘制重复填充
//! 同一块像素；合并之后「一段连续的黄色下划线」正是用户想看到的。合并在
//! [`Marks::set`] 里做一次，绘制层不再做第二份判断。
//!
//! # 红法
//!
//! - `set_merges_overlaps_and_touching_ranges`：删掉合并循环 → 重叠区间留两份。
//! - `set_is_bounded`：删掉 `MAX_RANGES` 判据 → 一百万个区间全收下。

use projectdocs_core::ByteOffset;

/// 最多保留多少段区间（一段 = 一次高亮）。
pub const MAX_RANGES: usize = 10_000;

/// 一份文档的临时高亮区间。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Marks {
    /// 排序、合并且互不相交的区间。
    ranges: Vec<(ByteOffset, ByteOffset)>,
    /// 输入区间是否被上界截断了。
    truncated: bool,
}

impl Marks {
    /// 空标记。
    pub fn new() -> Self {
        Self::default()
    }

    /// 全部区间。
    pub fn ranges(&self) -> &[(ByteOffset, ByteOffset)] {
        &self.ranges
    }

    /// 有没有标记。
    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    /// 区间数。
    pub fn len(&self) -> usize {
        self.ranges.len()
    }

    /// 设置一批区间（越界/空区间丢弃，重叠合并，超限截断）。
    ///
    /// 返回 `true` 表示撞了上界（调用方据此说「只标记了前 N 处」）。
    pub fn set(&mut self, ranges: &[(ByteOffset, ByteOffset)])
    -> bool {
        self.ranges.clear();
        self.truncated = ranges.len() > MAX_RANGES;
        let mut input: Vec<(ByteOffset, ByteOffset)> = ranges
            .iter()
            .copied()
            .filter(|(a, b)| b > a)
            .collect();
        input.sort_unstable_by_key(|(a, _)| *a);
        for (start, end) in input {
            if self.ranges.len() >= MAX_RANGES {
                self.truncated = true;
                break;
            }
            match self.ranges.last_mut() {
                Some(last) if start <= last.1 => {
                    last.1 = last.1.max(end);
                }
                _ => self.ranges.push((start, end)),
            }
        }
        self.truncated
    }

    /// 清空。
    pub fn clear(&mut self) -> bool {
        if self.ranges.is_empty() {
            return false;
        }
        self.ranges.clear();
        self.truncated = false;
        true
    }

    /// 输入被截断过吗。
    pub fn is_truncated(&self) -> bool {
        self.truncated
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_merges_overlaps_and_touching_ranges() {
        let mut marks = Marks::new();
        let truncated = marks.set(&[(10, 20), (15, 25), (25, 30), (40, 50), (5, 10)]);
        assert!(!truncated);
        assert_eq!(marks.ranges(), &[(5, 30), (40, 50)]);
    }

    #[test]
    fn empty_and_inverted_ranges_are_dropped() {
        let mut marks = Marks::new();
        marks.set(&[(5, 5), (9, 3), (0, 1)]);
        assert_eq!(marks.ranges(), &[(0, 1)]);
    }

    #[test]
    fn set_is_bounded() {
        let mut marks = Marks::new();
        let input: Vec<(u64, u64)> = (0..(MAX_RANGES as u64 + 10))
            .map(|i| (i * 4, i * 4 + 2))
            .collect();
        assert!(marks.set(&input));
        assert_eq!(marks.len(), MAX_RANGES);
        assert!(marks.is_truncated());
        assert!(marks.clear());
        assert!(!marks.is_truncated());
        assert!(marks.is_empty());
    }
}
