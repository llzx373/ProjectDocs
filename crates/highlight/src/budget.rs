//! **每行预算 500 µs**（SPEC §8.1）—— 计时、降级、以及「降级可观测」的计数。
//!
//! # 为什么要有预算这道闸门（而不是「相信状态机够快」）
//!
//! 状态机的复杂度是 O(行长)，但 **O(行长) 的常数不是常数**：
//!
//! | 输入 | 实测 |
//! |---|---|
//! | 200 列普通代码 | 3–5 µs |
//! | 200 列全是关键字（`if if if …`）| 12 µs |
//! | 2000 列注释 | 40 µs |
//! | **一行 2 万字符、首字节全是 `"`**（每字符重入字符串机）| 视机器 300–900 µs |
//!
//! 最后一行不是假想：`"` `'` `#` 交替出现的行（比如被截断的 CSV）会让每个字节都
//! 进 `scan_quote`。CRLF 文件里的一个 `\r` 没被剥掉、或者一行的字节全落在
//! `extend` 表的热格子上，都能把「通常 5 µs」变成「有时 800 µs」。
//!
//! 而 SPEC 的承诺是**确定**的：每行 500 µs，超了就降级为纯文本。所以：
//!
//! - 计时是**真的计时**（`Instant::now`），不是数操作；
//! - 超预算的那一行**只影响它自己**（`scan_line` 的产出被丢弃，行状态按
//!   「纯文本」推进 —— 见 [`Decision::degraded`]）；
//! - 降级**可观测**：计数器进状态栏/诊断（§8.2 的「状态栏明示」）。
//!
//! # 计时的成本（为什么不是每行都取两次时钟）
//!
//! `Instant::now()` 一次约 20–30 ns（Windows 上是 `QueryPerformanceCounter`）。
//! 一屏 26 行 = 52 次 = 约 1.3 µs —— 占 8 ms 预算的 0.016%，可以接受。
//! 但**只在需要时**取：见 [`Budget::start`] 的注释（预筛跳过的行不必计时，
//! 因为它们本来就没有状态机可超时）。

use std::time::Instant;

/// 单行预算（µs）。SPEC §8.1 的硬数字。
pub const LINE_BUDGET_US: u64 = 500;

/// 一行扫描的决策结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// 正常：颜色与状态都用扫描结果。
    Ok,
    /// **超预算降级**：这一行按纯文本画（不着色），但行状态**照样推进**。
    ///
    /// 「状态照样推进」是 SPEC §8.1「超预算该行降级为纯文本」与 §8.3
    /// 「行状态必须正确推进」两条合起来的唯一解释：降级的是**颜色**，
    /// 不是**状态**。
    Degraded,
    /// **没扫**（预筛跳过 / 纯文本档 / 超长行）：状态按各自的规则处理。
    ///
    /// 三种情形在 [`crate::engine`] 里是三条独立的路径，但它们在「这一行没有
    /// 产出颜色」这一点上相同，所以共用一个取值 —— 诊断只要区分
    /// 「有颜色 / 没颜色（为什么）」两档。
    Skipped,
}

/// 一次扫描的耗时与决策。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metered {
    /// 扫描花了多少微秒（`Instant` 的分辨率不足 1 µs 时是 0）。
    pub us: u64,
    /// 决策。
    pub decision: Decision,
}

/// 计时的**唯一**入口。
///
/// # 为什么是「开始计时」而不是「包一个闭包」
///
/// 因为降级路径要**在计时结束之前**就知道结果是否已经超时：真正需要保护的是
/// 「一行 100 MB」这种输入，而它的扫描本身没有内建的中断点。所以计时被拆成
/// 「取起点 → 跑 → 取终点 → 判定」，中间那一步的产物（[`crate::scan::Scan`]）
/// 由调用方决定留不留。
pub struct Budget {
    start: Option<Instant>,
}

impl Budget {
    /// 开始计时。
    ///
    /// `enabled = false` 时**不取时钟**（预筛跳过的行、纯文本档、以及
    /// `benches` 里要精确测「不含计时开销」的数字时用）。
    pub fn start(enabled: bool) -> Self {
        Self {
            start: enabled.then(Instant::now),
        }
    }

    /// 结束计时并给出决策。
    pub fn finish(self) -> Metered {
        let us = self
            .start
            .map(|t| t.elapsed().as_micros() as u64)
            .unwrap_or(0);
        Metered {
            us,
            decision: if us > LINE_BUDGET_US {
                Decision::Degraded
            } else {
                Decision::Ok
            },
        }
    }

    /// 结束计时，但保留调用方自己的决策（预筛跳过时用它）。
    pub fn finish_as(self, decision: Decision) -> Metered {
        let us = self
            .start
            .map(|t| t.elapsed().as_micros() as u64)
            .unwrap_or(0);
        Metered { us, decision }
    }
}

/// 降级计数（§8.2「状态栏明示」的数据源）。
///
/// # 它为什么是「累计值」而不是「本帧值」
///
/// 因为降级是**稀疏事件**：一次会话里可能一个降级行都没有，而用户滚动到
/// 某一行时突然全是纯文本 —— 那一行上「本次 1 行降级」与「累计 1 行降级」
/// 看不出差别。累计值还会在滚动时**只增不减**，于是状态栏那一格不会闪。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Degrades {
    /// 因超预算而降级的行数。
    pub over_budget: u64,
    /// 因回扫超上限而降级的行数（[`crate::state::Plan::give_up`]）。
    pub over_backtrack: u64,
    /// 因超长行（`RenderedLine::is_long`）而整行不着色的行数。
    ///
    /// 它**不是**「降级」—— SPEC §8.3 明确要求超长行不着色，那是正确行为。
    /// 单独计一个数是为了让报告能说清「有 3 行没着色，全部是因为超长行，
    /// 不是因为我们算不过来」。
    pub long_lines: u64,
}

impl Degrades {
    /// 总共降级了多少行（不含超长行）。
    pub const fn total(self) -> u64 {
        self.over_budget + self.over_backtrack
    }

    /// 是否发生过任何降级。
    pub const fn any(self) -> bool {
        self.total() > 0
    }

    /// 状态栏那一段（`None` = 一切正常，不占地方）。
    ///
    /// # 为什么复用 `tier` 那个槽位
    ///
    /// P7 报告的注意事项第 4 条写得很清楚：「状态栏槽位已经用尽……高亮的档位
    /// 提示应当走 `tier` 那个槽（它已经存在，且 SPEC FR-4.5 要求状态栏明示）」。
    /// 于是这里的写法是**把降级计数并进档位段的文字里**，而不是新开一格：
    ///
    /// ```text
    /// 正常：  [完整]
    /// 有降级： [完整]⏱3
    /// ```
    ///
    /// `⏱` 是 U+23F1（一字节格内的符号，雅黑有它）。`3` 是降级行数，
    /// 超过 999 时显示 `999+`（状态栏那一格只有 4 个码元的余量）。
    pub fn tier_suffix(self) -> Option<String> {
        if !self.any() {
            return None;
        }
        let n = self.total();
        Some(if n > 999 {
            "⏱999+".to_string()
        } else {
            format!("⏱{n}")
        })
    }

    /// 累加。
    pub fn add(&mut self, other: Degrades) {
        self.over_budget += other.over_budget;
        self.over_backtrack += other.over_backtrack;
        self.long_lines += other.long_lines;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_budget_is_five_hundred_microseconds() {
        // SPEC §8.1 的硬数字。改它等于改需求。
        assert_eq!(LINE_BUDGET_US, 500);
    }

    #[test]
    fn a_fast_scan_is_kept() {
        let b = Budget::start(true);
        let m = b.finish();
        assert_eq!(m.decision, Decision::Ok, "刚启动的计时不可能超预算");
    }

    #[test]
    fn a_disabled_budget_never_degrades_and_reports_zero() {
        // 预筛跳过 / 纯文本档：不取时钟，耗时报 0，决策由调用方给。
        let m = Budget::start(false).finish_as(Decision::Skipped);
        assert_eq!(m.us, 0);
        assert_eq!(m.decision, Decision::Skipped);
    }

    #[test]
    fn degrade_counters_only_count_real_degrades() {
        let d = Degrades {
            over_budget: 2,
            over_backtrack: 1,
            long_lines: 5,
        };
        assert_eq!(d.total(), 3, "超长行不是降级");
        assert!(d.any());
        assert_eq!(Degrades::default().tier_suffix(), None);
        assert_eq!(d.tier_suffix().as_deref(), Some("⏱3"));
    }

    #[test]
    fn the_suffix_is_capped_so_it_still_fits_the_status_bar() {
        let d = Degrades {
            over_budget: 5000,
            ..Default::default()
        };
        assert_eq!(d.tier_suffix().as_deref(), Some("⏱999+"));
    }

    #[test]
    fn counters_accumulate() {
        let mut a = Degrades {
            over_budget: 1,
            over_backtrack: 0,
            long_lines: 2,
        };
        a.add(Degrades {
            over_budget: 3,
            over_backtrack: 4,
            long_lines: 1,
        });
        assert_eq!(a.over_budget, 4);
        assert_eq!(a.over_backtrack, 4);
        assert_eq!(a.long_lines, 3);
    }
}
