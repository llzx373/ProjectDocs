//! **四档降级在高亮引擎里的落点**（SPEC §8.2 / FR-4.5）。
//!
//! `projectdocs_text::Tier` 负责「打开时一次决定档位」（那是纯决策，与本 crate
//! 无关）。本模块只回答一个不同的问题：**给定这一档，这一屏每一行怎么着色？**
//!
//! # SPEC §8.2 的四档逐条落到参数上
//!
//! | 档位 | 回扫预算 | 着色范围 | 结构色 only | 依据 |
//! |---|---|---|---|---|
//! | `Full` | 256 行 | 视口 + 回扫 | 否 | 「完整高亮」= SPEC §8.1 的默认协议 |
//! | `Viewport` | **64 行** | 只高亮可见区 | 否 | 「只高亮可见区，限制回扫」 |
//! | `Structural` | **0 行** | 只高亮可见区；**仅结构色** | 是 | 「仅结构色（关键字/字符串/注释）」|
//! | `Plain` | 0 | 不着色 | —— | 「不着色」 |
//!
//! # 视口档的 64 是**估的**，这个数必须如实标注
//!
//! SPEC 只说「限制回扫」，没给数字。选 64 的依据是**一屏的高度**：
//! 26 行的视口最多回扫到「上一屏的顶部」，64 = 2.5 屏，足够覆盖「滚动一屏
//! 后仍然能看到的那一段」。它比完整档的 256 严 4 倍，于是在超大文件上
//! 「滚到一个没有检查点的地方」时，最多扫 64 行而不是 256 行 —— 那是
//! 视口档存在的唯一理由（字节数大意味着「行可能很长」，回扫代价更高）。
//!
//! 结构档的 0 是**定义性的**，不是估的：结构档承诺「不做嵌套上下文」，
//! 而回扫存在的唯一目的是「求出这一行开头在哪个上下文里」。没有嵌套上下文
//! 就没有回扫的必要 —— 每一行独立着色（`//` 就是注释、`"` 就是字符串），
//! 只有「整行落在块注释里」这种情形会失去颜色（那是正确的降级：
//! 结构档**不承诺**跨行上下文准确）。

use projectdocs_text::Tier;

use crate::spans::StyleSet;

/// 一档在高亮引擎里的全部参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Profile {
    /// 回扫预算（行）。`0` = 只接受「检查点正好落在这一行」。
    pub backtrack: u64,
    /// 是否允许「没有检查点时从文件开头扫」。
    ///
    /// 完整档 `true`（首屏就是这么来的）；其余档 `false` —— 视口档的语义是
    /// 「只高亮可见区」，从文件开头扫 200 行不算「只高亮可见区」。
    pub from_start: bool,
    /// 要上色的样式集合。
    pub styles: StyleSet,
    /// 是否只保留结构色（额外的闸门，见 [`StyleSet`] 的文档）。
    pub structural_only: bool,
    /// 是否整档不着色（纯文本档）。
    pub plain: bool,
}

impl Profile {
    /// 这一档的完整参数。
    pub const fn for_tier(tier: Tier) -> Profile {
        match tier {
            Tier::Full => Profile {
                backtrack: crate::state::MAX_BACKTRACK,
                from_start: true,
                styles: StyleSet::ALL,
                structural_only: false,
                plain: false,
            },
            Tier::Viewport => Profile {
                backtrack: VIEWPORT_BACKTRACK,
                // **允许从文件开头扫**，但只在 `target <= backtrack` 时。
                //
                // # 为什么这里也要 `true`（第一版是 `false`，被
                // `the_four_tiers_differ_exactly_as_the_spec_says` 抓到）
                //
                // 视口档的语义是「只高亮可见区，**限制回扫**」—— 限制的是
                // 回扫的**距离**（64 行而不是 256 行），不是「不许从第 0 行开始」。
                // 写成 `false` 的后果是：任何小文件（比如一屏就看得完的
                // `#include "x.h"`）在视口档下**首屏整屏不着色**，而它明明
                // 只要扫 0 行。那不是「限制回扫」，是「没有检查点就不干活」。
                from_start: true,
                styles: StyleSet::ALL,
                structural_only: false,
                plain: false,
            },
            Tier::Structural => Profile {
                backtrack: 0,
                from_start: false,
                styles: StyleSet::STRUCTURAL,
                structural_only: true,
                plain: false,
            },
            Tier::Plain => Profile {
                backtrack: 0,
                from_start: false,
                styles: StyleSet::NONE,
                structural_only: false,
                plain: true,
            },
        }
    }

    /// **回扫不到时是否「就地按无上下文开始」而不是降级。**
    ///
    /// # 只有结构档是 `true`（这是 §8.2 那条「仅结构色」的直接后果）
    ///
    /// 结构档**不承诺跨行上下文准确** —— 那是「只做结构色、不做嵌套上下文」
    /// 这句话的字面含义。既然不承诺上下文，那「不知道这一行开头在哪个上下文里」
    /// 就不是一个失败，而是**这一档的常态**：每一行独立着色（`//` 是注释、
    /// `"` 是字符串、`let` 是关键字），跨行的块注释中间那几行就变成普通代码。
    ///
    /// 完整档 / 视口档**不能**这么做：它们承诺上下文准确，就地开始会给出
    /// **错**的颜色（整段注释被画成代码），那比不着色更糟。
    ///
    /// 这个字段是 `the_four_tiers_differ_exactly_as_the_spec_says` 逼出来的：
    /// 第一版让结构档在「回扫预算 0 + 没有检查点」时整屏降级，
    /// 于是 **打开任何文件都是全灰** —— 那等于结构档什么都没做。
    pub const fn restart_in_place(self) -> bool {
        self.structural_only
    }

    /// 是否根本不必跑状态机（纯文本档）。
    ///
    /// 这是纯文本档的**唯一**实际效果：连扫描都不做（省下的不是时间，是
    /// 那条路径上的所有代码 —— 于是「纯文本档不可能有高亮 bug」是结构性的）。
    pub const fn skip_scan(self) -> bool {
        self.plain
    }
}

/// 视口档的回扫上限（见模块文档「64 是估的」）。
pub const VIEWPORT_BACKTRACK: u64 = 64;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::MAX_BACKTRACK;

    #[test]
    fn full_tier_uses_the_spec_backtrack() {
        let p = Profile::for_tier(Tier::Full);
        assert_eq!(p.backtrack, MAX_BACKTRACK, "完整档 = SPEC §8.1 的 256");
        assert!(p.from_start, "完整档允许从文件开头扫（首屏靠它）");
        assert_eq!(p.styles, StyleSet::ALL);
        assert!(!p.structural_only);
        assert!(!p.plain);
    }

    #[test]
    fn viewport_tier_limits_the_backtrack_harder() {
        let p = Profile::for_tier(Tier::Viewport);
        assert!(p.backtrack < MAX_BACKTRACK, "视口档必须比完整档更严");
        assert_eq!(p.backtrack, VIEWPORT_BACKTRACK);
        assert!(p.from_start, "视口档允许 ≤64 行的「从文件开头扫」（只限制距离）");
        assert_eq!(p.styles, StyleSet::ALL, "视口档仍然给全部颜色");
    }

    #[test]
    fn structural_tier_keeps_only_structural_colour_and_no_backtrack() {
        let p = Profile::for_tier(Tier::Structural);
        assert_eq!(p.backtrack, 0, "结构档不做嵌套上下文 → 不需要回扫");
        assert!(!p.from_start);
        assert!(p.structural_only);
        assert_eq!(p.styles, StyleSet::STRUCTURAL);
    }

    #[test]
    fn plain_tier_scans_nothing() {
        let p = Profile::for_tier(Tier::Plain);
        assert!(p.plain);
        assert!(p.styles.is_empty());
        assert!(p.skip_scan());
    }

    #[test]
    fn tiers_are_strictly_ordered_by_backtrack_budget() {
        // 四档的回扫预算是**单调递减**的 —— 这是「降级」这个词的字面意思，
        // 也是「不会有一档比更强的那一档更贵」的可执行断言。
        let full = Profile::for_tier(Tier::Full).backtrack;
        let viewport = Profile::for_tier(Tier::Viewport).backtrack;
        let structural = Profile::for_tier(Tier::Structural).backtrack;
        let plain_scan = Profile::for_tier(Tier::Plain).skip_scan();
        assert!(full > viewport);
        assert!(viewport > structural);
        assert!(structural == 0);
        assert!(plain_scan, "纯文本档连扫描都不做");
    }

    #[test]
    fn style_sets_shrink_monotonically_across_tiers() {
        // 「结构色 ⊂ 全部颜色」且「纯文本 = 空集」：降级只会**丢**颜色，不会多出来。
        let all = Profile::for_tier(Tier::Full).styles;
        let structural = Profile::for_tier(Tier::Structural).styles;
        for s in crate::syntax::Style::ALL {
            if structural.contains(s) {
                assert!(all.contains(s), "{:?} 在结构档里有、在完整档里却没有", s);
            }
        }
        assert!(Profile::for_tier(Tier::Plain).styles.is_empty());
    }
}
