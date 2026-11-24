//! **行状态**（SPEC §8.1「行状态 = 不可变、可比较的状态栈」）与**稀疏检查点**。
//!
//! # 为什么行状态必须是 `Copy + Eq` 且 O(1)
//!
//! 高亮的回扫协议是：
//!
//! ```text
//! 想要第 N 行 → 查检查点（每 256 行一个）→ 从最近的检查点往下扫 → 扫到 N 为止
//! ```
//!
//! 每一天用户滚动 3 行，这个协议就执行一次。若「行状态」是一个 `Vec<String>`
//! （很多高亮实现真的这么做），那么：
//!
//! - **比较**变成 O(深度 × 串长)，而比较是检查点命中判定的核心；
//! - **复制**变成一次堆分配 —— 每帧每行一次；
//! - 它就不能 `Copy`，于是「扫描器内部保存一份、调用方保存一份」变成两处所有权。
//!
//! 本项目把它压成 **1 个字节**（[`Context`] 的编号）。这是「状态栈」这个词
//! 在本项目里的全部实际内容：一个栈深度不超过 2 的栈。代价写在
//! [`Context`](super::syntax::Context) 的文档里（Rust 三层以上块注释会退化），
//! 收益是**检查点判定是一次 `u8` 比较**。
//!
//! # 为什么检查点存在内存里而不是边算边丢
//!
//! 「打开时间与文件大小无关」意味着打开时**不扫全文**，所以第 10000 行的状态
//! 一开始是**未知**的。有两种办法得到它：
//!
//! | 办法 | 打开成本 | 滚动到深处时 |
//! |---|---|---|
//! | 打开时扫全文建检查点 | O(文件大小) | 快 | ❌ 违反核心主张 |
//! | **懒建 + 边扫边填**（本项目）| 0 | 第一次去那里时付 256 行的回扫 |
//!
//! 于是检查点表是**随滚动长大的稀疏表**：`BTreeMap<行号, LineState>`，每
//! 256 行一个。它的内存上界是「用户真的访问过的行数 / 256」——
//! 1 GiB 文件（约 900 万行）全访问一遍是 3.5 万个检查点 × 16 字节 ≈ 560 KB。
//! 而**只看到一屏**的会话只有 1 个检查点。
//!
//! # 256 这个数是怎么定的
//!
//! SPEC §8.1 直接给了两个 256：**检查点间隔 256 行**、**回扫上限 256 行**。
//! 两者相等不是巧合 —— 它保证了「只要落点之前有任何一个检查点，回扫就够」：
//! 最近的检查点至多在 255 行之前。反过来若回扫上限小于间隔（比如 64 < 256），
//! 就存在「最近的检查点在 200 行之前，回扫只允许 64 行」的死角，那一段只能
//! 降级不着色。本项目严格按 SPEC 取 256/256，于是**死角不存在**。
//!
//! 回扫真的超过 256 行时（只可能发生在「文件开头 → 第 300 行之前还没有检查点」
//! 这类冷启动情形，以及结构档的更严限制），本模块**降级该行**而不是扫全文 ——
//! 这是 SPEC §8.2 与 [`crate::budget`] 共同要求的。

use std::collections::BTreeMap;

use super::syntax::Context;

/// 检查点间隔（SPEC §8.1：每 256 行一个）。
pub const CHECKPOINT_INTERVAL: u64 = 256;

/// 回扫上限（SPEC §8.1：视口回扫上限 256 行）。
pub const MAX_BACKTRACK: u64 = 256;

/// 一格行状态：一个上下文（见模块文档）。
///
/// `Copy + Eq + Hash`，1 字节。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
pub struct LineState(pub Context);

impl LineState {
    /// 「正常代码」（没有未闭合的上下文）。
    pub const NONE: LineState = LineState(Context::NONE);

    /// 是否没有上下文。
    pub const fn is_none(self) -> bool {
        self.0.is_none()
    }

    /// 编号（检查点序列化 / 诊断用）。
    pub const fn value(self) -> u8 {
        self.0.value()
    }
}

/// 一个检查点：`(行号, 那一行**开始**时的状态)`。
///
/// 语义是「第 `line` 行**之前**的状态」，与 [`Scan`] 的输入一致 —— 这样
/// 「从检查点恢复」就是一次赋值，不需要任何 ±1 的推理。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Checkpoint {
    /// 行号（0 基）。
    pub line: u64,
    /// 这一行开始时的状态。
    pub state: LineState,
}

/// **稀疏检查点表**。
///
/// # 为什么 `BTreeMap` 而不是 `Vec<Option<LineState>>`
///
/// 后者在 900 万行的文件上要 900 万项（即使 `Option<LineState>` 是 2 字节
/// 也是 18 MB），而用户**永远只看得到几十行**。`BTreeMap` 的键是「用户访问
/// 过的那些 256 行区间的起点」，条目数 = 访问过的区间数。
///
/// 查找是 `range(..=line).next_back()` —— 一次 B 树下降，`O(log k)`，`k` 是
/// 访问过的区间数（真实使用中个位数到几十）。
#[derive(Debug, Default, Clone)]
pub struct Checkpoints {
    map: BTreeMap<u64, LineState>,
    /// 因为「同一个区间被重复写入」而省下的写入次数（诊断用）。
    ///
    /// 它的存在意义：单测要断言「检查点是**幂等**的」—— 同一行重复到达时
    /// 不覆盖已有值（覆盖会把一次错误的中间状态永久写进表里）。
    pub skipped: u64,
}

impl Checkpoints {
    /// 空表。
    pub fn new() -> Self {
        Self::default()
    }

    /// 有多少个检查点。
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// 是否一个都没有。
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// 一个 `LineState` 的内存占用（字节，不含 B 树节点开销）。
    ///
    /// 报告里用「每检查点 16 字节」这个数（`u64` 键 + 1 字节值，B 树节点
    /// 分摊后的约数）。
    pub fn memory_bytes(&self) -> usize {
        self.map.len() * 16
    }

    /// 写入第 `line` 行开始时的状态。
    ///
    /// # 只在「区间起点」存
    ///
    /// 检查点的定义是「每 256 行一个」，所以只有 `line % 256 == 0` 的行才
    /// 会真的进表。中间行调用本函数是**无操作**（而不是报错）：调用方是扫描
    /// 循环，它每行都会调一次，让它自己判断 `% 256` 只会把同一个条件写在两处。
    pub fn put(&mut self, line: u64, state: LineState) {
        if line % CHECKPOINT_INTERVAL != 0 {
            return;
        }
        // 幂等：已有的值不覆盖。理由是「同一个行号的状态必须是同一个值」——
        // 若两次到达它给出了不同值，说明某处状态推进错了，而覆盖会让那个
        // 错误**看起来**是对的（后续行全按新值算）。保留旧值 + 不 panic，
        // 让错误在别处（对拍测试）暴露，而不是在这里掩盖。
        if self.map.contains_key(&line) {
            self.skipped += 1;
            return;
        }
        self.map.insert(line, state);
    }

    /// 查「第 `line` 行之前最近的检查点」（含 `line` 自己那一行）。
    ///
    /// 返回 `None` 表示 `line` 之前一个检查点都没有 —— 此时调用方只能从
    /// 文件开头扫（而 [`Scan`] 会用 [`MAX_BACKTRACK`] 限制它，超了就降级）。
    pub fn latest_at_or_before(&self, line: u64) -> Option<Checkpoint> {
        self.map
            .range(..=line)
            .next_back()
            .map(|(&l, &s)| Checkpoint { line: l, state: s })
    }

    /// 清空（换文件时）。
    pub fn clear(&mut self) {
        self.map.clear();
        self.skipped = 0;
    }
}

/// 一次「从某行往下扫」的结果：起始点与要走多少行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    /// 从哪里开始扫（行号）。
    pub start: u64,
    /// 那一行的起始状态。
    pub state: LineState,
    /// 要扫多少行（`target - start`，不含 target 那一行本身）。
    pub lines: u64,
    /// 是否**无法**在预算内到达目标行（此时调用方降级：目标行不着色）。
    ///
    /// 出现 `true` 的唯一情形是「回扫距离 > [`MAX_BACKTRACK`] 且没有检查点」。
    /// 它被写成字段而不是 `Option<Plan>` 的 `None`：调用方需要知道「我试过，
    /// 差多远」—— 那个距离要进诊断计数（§8.2 的「降级可观测」）。
    pub give_up: bool,
}

impl Plan {
    /// 这个计划是否根本无法给出答案。
    pub const fn is_giving_up(&self) -> bool {
        self.give_up
    }
}

/// 为「想给第 `target` 行着色」规划一次回扫。
///
/// # 规则（三档，从上到下）
///
/// 1. **检查点命中**：`target` 之前 256 行内有检查点 → 从检查点起扫
///    `target - checkpoint.line` 行（≤ 255）。这是热路径的常态。
/// 2. **从文件开头**：`target ≤ MAX_BACKTRACK` → 从第 0 行扫起（≤ 256 行）。
///    首屏就是这一支（`target` 是 0）。
/// 3. **超过 256 行且无检查点** → `give_up`。调用方降级该行。
///
/// `budget` 是**这一档允许的回扫行数**（四档的差别就落在这个参数上，见
/// [`crate::tier::plan_for_tier`]）：完整档 256、视口档 64、结构档 0
/// （只用检查点命中的那一支，回扫距离为 0 时才算命中）。
pub fn plan(
    target: u64,
    checkpoint: Option<Checkpoint>,
    budget: u64,
    allow_from_start: bool,
) -> Plan {
    if let Some(cp) = checkpoint {
        let dist = target.saturating_sub(cp.line);
        if dist <= budget {
            return Plan {
                start: cp.line,
                state: cp.state,
                lines: dist,
                give_up: false,
            };
        }
        // 检查点在预算之外：**不再退回文件开头**。理由：文件开头离得更远。
        return Plan {
            start: target,
            state: LineState::NONE,
            lines: 0,
            give_up: true,
        };
    }
    if allow_from_start && target <= budget {
        return Plan {
            start: 0,
            state: LineState::NONE,
            lines: target,
            give_up: false,
        };
    }
    Plan {
        start: target,
        state: LineState::NONE,
        lines: 0,
        give_up: true,
    }
}

/// 一组连续行的高亮结果里的**状态推进记录**（测试与诊断用）。
///
/// 它只记「每行的**进入**状态」，不记颜色 —— 颜色在
/// [`StyleBits`](super::syntax::StyleBits) 里。把这个分开的理由是单测：
/// 「状态机对不对」与「颜色区间对不对」是两个独立的问题，混在一个结构里
/// 会让失败信息说不清是哪一半错了。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StateTrace {
    /// 每一行开始时的状态（下标 0 = 起始行）。
    pub entries: Vec<LineState>,
}

impl StateTrace {
    /// 第 `i` 行的进入状态。
    pub fn entry(&self, i: usize) -> LineState {
        self.entries.get(i).copied().unwrap_or(LineState::NONE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::Context;

    fn st(n: u8) -> LineState {
        LineState(Context::new(n))
    }

    #[test]
    fn constants_match_the_spec() {
        // SPEC §8.1 两个 256 都是硬数字。改它等于改需求。
        assert_eq!(CHECKPOINT_INTERVAL, 256);
        assert_eq!(MAX_BACKTRACK, 256);
        // 两者相等才有「只要前面有检查点就够得着」这个性质（见模块文档）。
        assert_eq!(CHECKPOINT_INTERVAL, MAX_BACKTRACK);
    }

    #[test]
    fn line_state_is_one_byte_and_copy() {
        // 这是「O(1) 比较」的**类型层面**证据：大小是 1。
        assert_eq!(std::mem::size_of::<LineState>(), 1);
        // Copy / Eq 的实际用法（编译即证明）。
        let a = st(1);
        let b = a;
        assert_eq!(a, b);
        assert_ne!(a, st(2));
    }

    #[test]
    fn none_state_is_zero() {
        // 状态 0 = 无上下文。这个值被 `StyleBits`/位图的默认值依赖，
        // 也被「检查点没命中时按无上下文开始」依赖。
        assert!(LineState::NONE.is_none());
        assert_eq!(LineState::default().value(), 0);
    }

    // ── 检查点表 ───────────────────────────────────────────────────────────

    #[test]
    fn only_interval_starts_are_stored() {
        let mut cps = Checkpoints::new();
        cps.put(0, st(1));
        cps.put(1, st(2)); // 不在区间起点：被忽略
        cps.put(255, st(3));
        cps.put(256, st(4));
        assert_eq!(cps.len(), 2, "只有 0 与 256 该进表");
        assert_eq!(cps.latest_at_or_before(300), Some(Checkpoint { line: 256, state: st(4) }));
    }

    #[test]
    fn latest_at_or_before_finds_the_nearest_checkpoint() {
        let mut cps = Checkpoints::new();
        cps.put(0, st(1));
        cps.put(256, st(2));
        cps.put(512, st(3));
        assert_eq!(cps.latest_at_or_before(0).unwrap().line, 0);
        assert_eq!(cps.latest_at_or_before(100).unwrap().line, 0);
        assert_eq!(cps.latest_at_or_before(256).unwrap().line, 256);
        assert_eq!(cps.latest_at_or_before(511).unwrap().line, 256);
        assert_eq!(cps.latest_at_or_before(512).unwrap().line, 512);
    }

    #[test]
    fn an_empty_table_has_no_checkpoint() {
        let cps = Checkpoints::new();
        assert!(cps.is_empty());
        assert_eq!(cps.latest_at_or_before(10_000), None);
    }

    #[test]
    fn put_is_idempotent_and_does_not_overwrite() {
        // 同一个检查点被重复写入时不覆盖：一个错误值不能顶掉先前那个正确的
        // （见 `put` 的注释）。`skipped` 让这一点可断言。
        let mut cps = Checkpoints::new();
        cps.put(256, st(1));
        cps.put(256, st(9));
        assert_eq!(cps.skipped, 1);
        assert_eq!(cps.latest_at_or_before(256).unwrap().state, st(1));
    }

    #[test]
    fn memory_is_bounded_by_visited_intervals_not_by_file_size() {
        // 只访问一个区间 → 一个检查点。这是「内存与文件大小无关」的可执行形式。
        let mut cps = Checkpoints::new();
        cps.put(0, LineState::NONE);
        assert!(cps.memory_bytes() <= 16);
        for i in 0..64 {
            cps.put(i * 256, LineState::NONE);
        }
        assert_eq!(cps.len(), 64);
        assert!(cps.memory_bytes() <= 64 * 16);
    }

    // ── 回扫规划 ───────────────────────────────────────────────────────────

    #[test]
    fn a_checkpoint_hit_scans_only_few_lines() {
        // 热路径：第 10000 行，前面 256 行内有检查点（9984 = 39×256）。
        let cp = Checkpoint {
            line: 9_984,
            state: st(1),
        };
        let p = plan(10_000, Some(cp), MAX_BACKTRACK, true);
        assert!(!p.is_giving_up());
        assert_eq!(p.start, 9_984);
        assert_eq!(p.lines, 16);
        assert_eq!(p.state, st(1));
    }

    #[test]
    fn without_a_checkpoint_a_near_line_scans_from_the_start() {
        // 第 100 行、没有任何检查点 → 从 0 扫 100 行（在 256 预算内）。
        let p = plan(100, None, MAX_BACKTRACK, true);
        assert!(!p.is_giving_up());
        assert_eq!(p.start, 0);
        assert_eq!(p.lines, 100);
        assert!(p.state.is_none());
    }

    #[test]
    fn beyond_the_backtrack_limit_without_a_checkpoint_gives_up() {
        // 第 10000 行、没有检查点：10000 > 256 → **降级**，而不是扫 10000 行。
        // 这条断言就是「超过 256 行回扫时降级而不是扫全文」。
        let p = plan(10_000, None, MAX_BACKTRACK, true);
        assert!(p.is_giving_up());
        assert_eq!(p.lines, 0, "不许出现「扫 10000 行」这种计划");
    }

    #[test]
    fn an_out_of_budget_checkpoint_gives_up_rather_than_scanning_from_zero() {
        // 检查点在 300 行之前、预算是 64：不能退回去从第 0 行扫（那更远）。
        let cp = Checkpoint {
            line: 9_728,
            state: st(1),
        };
        let p = plan(10_000, Some(cp), 64, true);
        assert!(p.is_giving_up());
    }

    #[test]
    fn structural_tier_requires_an_exact_checkpoint_hit() {
        // 结构档的预算是 0：只有「检查点就在这一行」才算命中，
        // 其他一律降级 —— 结构档不做回扫（SPEC §8.2）。
        let exact = Checkpoint {
            line: 9_984,
            state: st(1),
        };
        assert!(!plan(9_984, Some(exact), 0, false).is_giving_up());
        let behind = Checkpoint {
            line: 9_984,
            state: st(1),
        };
        let p = plan(10_000, Some(behind), 0, false);
        assert!(p.is_giving_up());
        // 文件开头也不算（`allow_from_start = false`）。
        assert!(plan(0, None, 0, false).is_giving_up());
    }

    #[test]
    fn line_zero_is_always_plannable_in_full_tier() {
        // 首屏：第 0 行不需要扫任何东西。
        let p = plan(0, None, MAX_BACKTRACK, true);
        assert!(!p.is_giving_up());
        assert_eq!(p.lines, 0);
        assert_eq!(p.start, 0);
    }
}
