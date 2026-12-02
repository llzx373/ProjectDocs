//! **切片 A3（ROADMAP §4.1）**：行级书签 —— 纯逻辑，零 Win32 / 零 `Document`。
//!
//! # 书签存的是「行首字节偏移」，不是行号
//!
//! 行号是一个**会漂**的坐标：在书签上面敲一行回车，第 120 行的书签就该变成第
//! 121 行。折叠与软换行不会改变缓冲行，所以它们不影响书签；真正的威胁是编辑。
//! 因此本模块存的是**行首的字节偏移**（[`Set::offsets`]），并在每次文档变化后由
//! `app::apply_edit` 调 [`Set::after_edit`] 平移它们。行号只在两个地方出现：
//!
//! | 场合 | 为什么用行号 |
//! |---|---|
//! | 会话持久化 | 跨进程的字节偏移只在「文件一个字节都没变」时才有意义；行号更能承受外部改动 |
//! | 绘制 / 跳转 | 视口、`Ctrl+G`、折叠都按缓冲行工作，换算由 `Document` 那一层做 |
//!
//! # 平移规则（编辑之后书签指向哪一行）
//!
//! `after_edit(start, inserted, deleted)` 的输入是**改动之后**的坐标：`[start,
//! start+inserted)` 是插入的字节，`[start+inserted, start+inserted+deleted)` 是
//! 被删掉的旧字节。三条规则，每条都有单测：
//!
//! | 书签偏移 `b` | 结果 | 例子 |
//! |---|---|---|
//! | `b < start` | 不动 | 在书签**上面**编辑，书签跟着原来那一行走 |
//! | `b >= start + inserted` | `b + inserted - deleted` | 在书签**上面**插入/删除，整行平移 |
//! | `b ∈ [start, start + inserted)` | 落到 `start` | 编辑正好落在行首：书签留在替换后的文本上 |
//!
//! `b` 落在被删区间（`inserted == 0` 时）也归到第三行：删除跨过书签行首时，
//! 书签退到删除点 —— 指向「现在从那儿开始的那一行」，而不是一条不复存在的行。
//!
//! # 上界
//!
//! 每个文档最多 [`MAX_BOOKMARKS`] 条。撞界时 [`Set::toggle`] **拒绝新增**并返回
//! `false`（调用方据此在状态栏说「书签已满」），不静默丢掉旧书签。
//!
//! # 红法（怎么让这些测试失败）
//!
//! - `edits_above_shift_the_bookmark`：把 `after_edit` 的前两行判据删掉（返回原值）
//!   → 书签会指到上一行。
//! - `toggle_is_idempotent_per_line_start`：把 `toggle` 的二分查找改成线性 push
//!   → 同一行按两次会得到两条书签，`next` 原地打转。
//! - `session_lines_are_sorted_and_deduplicated`：去掉 `normalize` 的 `sort/dedup`
//!   → 会话文件里出现重复行号（读回时排序但不去重就是第二个来源）。

/// 每个文档的书签上限（与会话里每标签的折叠上限同一个量级）。
pub const MAX_BOOKMARKS: usize = 512;

/// 一个文档的书签集合（按字节偏移升序、无重复）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Set {
    /// 行首字节偏移（升序、去重）。
    offsets: Vec<u64>,
}

impl Set {
    /// 空集合。
    pub fn new() -> Self {
        Self::default()
    }

    /// 书签条数。
    pub fn len(&self) -> usize {
        self.offsets.len()
    }

    /// 没有书签吗。
    pub fn is_empty(&self) -> bool {
        self.offsets.is_empty()
    }

    /// 全部行首偏移（升序）。
    pub fn offsets(&self) -> &[u64] {
        &self.offsets
    }

    /// 某个行首有没有书签。
    pub fn contains(&self, line_start: u64) -> bool {
        self.offsets.binary_search(&line_start).is_ok()
    }

    /// 切换一行：没有就加，有就删。
    ///
    /// 返回 `Some(true)` = 现在是**有**书签；`Some(false)` = 删掉了；
    /// `None` = 撞上 [`MAX_BOOKMARKS`]，什么都没变。
    pub fn toggle(&mut self, line_start: u64) -> Option<bool> {
        match self.offsets.binary_search(&line_start) {
            Ok(i) => {
                self.offsets.remove(i);
                Some(false)
            }
            Err(i) => {
                if self.offsets.len() >= MAX_BOOKMARKS {
                    return None;
                }
                self.offsets.insert(i, line_start);
                Some(true)
            }
        }
    }

    /// 清空全部书签。返回是否有东西被清掉。
    pub fn clear(&mut self) -> bool {
        if self.offsets.is_empty() {
            return false;
        }
        self.offsets.clear();
        true
    }

    /// 严格在某偏移**之后**（含该偏移之后下一个）的第一条书签。
    pub fn next_after(&self, offset: u64) -> Option<u64> {
        let i = self.offsets.partition_point(|b| *b <= offset);
        self.offsets.get(i).copied()
    }

    /// 严格在某偏移**之前**的最后一条书签。
    pub fn prev_before(&self, offset: u64) -> Option<u64> {
        let i = self.offsets.partition_point(|b| *b < offset);
        i.checked_sub(1).and_then(|i| self.offsets.get(i)).copied()
    }

    /// 编辑之后平移书签（规则见模块文档）。
    ///
    /// `start` / `inserted` / `deleted` 与 `editor::EditOutcome::Replaced` 逐字同义。
    /// 平移之后**重新排序去重**：一次删除可能把两条书签压到同一行首。
    pub fn after_edit(&mut self, start: u64, inserted: u64, deleted: u64) {
        if self.offsets.is_empty() {
            return;
        }
        let inserted_end = start.saturating_add(inserted);
        let removed_end = inserted_end.saturating_add(deleted);
        for b in &mut self.offsets {
            if *b < start {
                continue;
            }
            if *b < inserted_end || *b < removed_end {
                // 落在插入区间或被删区间：退到替换起点。
                *b = start;
            } else {
                *b = b.saturating_add(inserted).saturating_sub(deleted);
            }
        }
        // 删除可能把两条压到同一处；同时保证升序（第三条规则会把一簇压到 `start`）。
        self.offsets.sort_unstable();
        self.offsets.dedup();
    }

    /// 用**行号**快照恢复（会话读回）。行号会排序去重并夹到 `total_lines`。
    ///
    /// `line_start_of` 把 0 基行号换成字节偏移；文档还没打开时返回 `None`，
    /// 调用方应当把结果留到打开之后再应用（本函数只收 `&[u64]` 与一个换算器，
    /// 不碰 `Document`）。
    pub fn from_lines(
        lines: &[u64],
        total_lines: u64,
        mut line_start_of: impl FnMut(u64) -> Option<u64>,
    ) -> Self {
        let mut lines: Vec<u64> = lines
            .iter()
            .copied()
            .filter(|line| *line < total_lines)
            .take(MAX_BOOKMARKS)
            .collect();
        lines.sort_unstable();
        lines.dedup();
        let mut offsets: Vec<u64> = lines.into_iter().filter_map(&mut line_start_of).collect();
        offsets.sort_unstable();
        offsets.dedup();
        Self { offsets }
    }

    /// 导出成会话要的**行号**列表（升序、去重）。
    ///
    /// `line_of` 把字节偏移换成 0 基行号（`Document::line_of_offset`）。换算失败
    /// （偏移越界）的那一条**丢掉**：写一个不存在的行号进去，下次读回会指向
    /// 另一行，那是比丢掉更糟的静默错误。
    pub fn to_lines(&self, mut line_of: impl FnMut(u64) -> Option<u64>) -> Vec<u64> {
        let mut lines: Vec<u64> = self.offsets.iter().filter_map(|b| line_of(*b)).collect();
        lines.sort_unstable();
        lines.dedup();
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_is_idempotent_per_line_start() {
        let mut set = Set::new();
        assert_eq!(set.toggle(10), Some(true));
        assert!(set.contains(10));
        assert_eq!(set.toggle(10), Some(false));
        assert!(!set.contains(10));
        assert!(set.is_empty());
    }

    #[test]
    fn toggles_keep_the_offsets_sorted() {
        let mut set = Set::new();
        for start in [40, 10, 30, 20] {
            assert_eq!(set.toggle(start), Some(true));
        }
        assert_eq!(set.offsets(), &[10, 20, 30, 40]);
    }

    #[test]
    fn edits_above_shift_the_bookmark() {
        let mut set = Set::new();
        set.toggle(100);
        // 在第 0 行插入 3 个字节：书签行整体后移 3。
        set.after_edit(0, 3, 0);
        assert_eq!(set.offsets(), &[103]);
        // 在书签**下面**编辑：不动。
        set.after_edit(500, 5, 0);
        assert_eq!(set.offsets(), &[103]);
        // 删除书签上面的 10 个字节：前移 10。
        set.after_edit(0, 0, 10);
        assert_eq!(set.offsets(), &[93]);
    }

    #[test]
    fn an_edit_at_the_line_start_keeps_the_bookmark_there() {
        let mut set = Set::new();
        set.toggle(100);
        // 正好在行首插入一个字符：书签留在行首（这一行还是这一行）。
        set.after_edit(100, 1, 0);
        assert_eq!(set.offsets(), &[100]);
        // 正好从行首删掉一个字符：仍然落在 `start`。
        set.after_edit(100, 0, 1);
        assert_eq!(set.offsets(), &[100]);
    }

    #[test]
    fn deleting_across_a_bookmark_moves_it_to_the_deletion_point() {
        let mut set = Set::new();
        set.toggle(120);
        // 删除 [100, 130) 这一段：书签在删除区间里面 → 退到 100。
        set.after_edit(100, 0, 30);
        assert_eq!(set.offsets(), &[100]);
    }

    #[test]
    fn a_deletion_can_merge_two_bookmarks_into_one() {
        let mut set = Set::new();
        set.toggle(100);
        set.toggle(200);
        // 删除 [50, 150)：第一条书签在删除区间里 → 50；第二条前移 100 → 100。
        // 两条不再是同一处 → 两个都留着。
        set.after_edit(50, 0, 100);
        assert_eq!(set.offsets(), &[50, 100]);
        // 再来一次覆盖两条的删除：都退到 0，合并成一条。
        set.after_edit(0, 0, 500);
        assert_eq!(set.offsets(), &[0]);
    }

    #[test]
    fn next_and_prev_are_strict_and_do_not_wrap() {
        let mut set = Set::new();
        for start in [10, 20, 30] {
            set.toggle(start);
        }
        assert_eq!(set.next_after(0), Some(10));
        assert_eq!(set.next_after(10), Some(20), "严格之后");
        assert_eq!(set.next_after(30), None, "不环绕");
        assert_eq!(set.prev_before(30), Some(20));
        assert_eq!(set.prev_before(10), None);
        assert_eq!(set.prev_before(31), Some(30));
    }

    #[test]
    fn the_cap_refuses_new_bookmarks_and_keeps_the_old_ones() {
        let mut set = Set::new();
        for i in 0..MAX_BOOKMARKS as u64 {
            assert_eq!(set.toggle(i * 10), Some(true), "第 {i} 条应当能加");
        }
        assert_eq!(set.toggle(MAX_BOOKMARKS as u64 * 10), None, "撞界要如实拒绝");
        assert_eq!(set.len(), MAX_BOOKMARKS);
        assert_eq!(set.toggle(0), Some(false), "满了仍然可以删");
    }

    #[test]
    fn session_lines_are_sorted_and_deduplicated() {
        let set = Set::from_lines(&[9, 3, 9, 100], 10, |line| Some(line * 10));
        assert_eq!(set.offsets(), &[30, 90], "100 越界、9 重复");
        let mut set = Set::new();
        set.toggle(30);
        set.toggle(90);
        assert_eq!(set.to_lines(|b| Some(b / 10)), vec![3, 9]);
    }
}
