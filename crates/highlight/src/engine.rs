//! **高亮引擎**：把「一屏的行」变成「一屏的颜色区间」。
//!
//! # 一次滚动帧上的完整链路
//!
//! ```text
//! ① 调用方给出 (语言, 档位, 视口第一行, 视口里那些行的字节与码元数)
//! ② 求第一行的进入状态：续扫信息 → 检查点 → 从文件开头（≤ 256 行）→ 都没有就降级
//! ③ 逐行：预筛 → 状态机 → 预算 → 位图 → 码元映射 → 颜色区间
//! ④ 顺带把经过的 256 行整点写进检查点表
//! ```
//!
//! 本模块**不认识 `Document`、不做任何 IO**（NFR-4.1 的精神）：回扫要的字节由
//! 调用方通过 `read` 回调给。于是测试可以在内存里构造任意行序列。
//!
//! # 失败路径全部收敛成「不着色」
//!
//! | 失败 | 结果 | 依据 |
//! |---|---|---|
//! | 回扫超上限 | **整屏**不着色 + 计数 | §8.2「降级」而不是「猜」|
//! | 回扫时读不到字节 | 同上 | 渲染路径不能 panic |
//! | 单行超 500 µs | **该行**不着色，状态照常推进 | §8.1 |
//! | 超长行（≥ 2 万字符）| **该行**不着色，状态照常推进 | §8.3 |
//! | 码元数与字节对不上 | 该行不着色 | 真实 bug，但不许崩 |

use crate::attach::unit_starts;
use crate::budget::{Budget, Decision, Degrades};
use crate::langs::definition;
use crate::scan::{scan_line, Scan};
use crate::spans::Spans;
use crate::state::{plan, Checkpoints, LineState, Plan};
use crate::syntax::{Definition, Style};
use crate::tier::Profile;

use projectdocs_text::Lang;

/// **扫描的最大字节数**（确定性上界，见 [`scan_line`] 的 `max_scan_bytes`）。
///
/// 16 KiB：一屏最多画 400 列，而 400 列的一行最多 1600 字节（4 字节/字符），
/// 16 KiB 是它的 10 倍。超出的部分不扫（颜色用 `Scan::overflow` 铺满），
/// 于是**同一行在任何机器上都得到同样的颜色**，不会因为 CPU 忙闲而变。
pub const MAX_SCAN_BYTES: usize = crate::syntax::SPAN_BYTES;

/// 一行高亮的输入：调用方能给出的全部事实。
#[derive(Debug, Clone, Copy)]
pub struct LineIn<'a> {
    /// 行号（0 基，文档坐标）。
    pub line_no: u64,
    /// 这一行的**字节**（不含行尾）。
    pub bytes: &'a [u8],
    /// 排版产出的码元数（`RenderedLine::unit_count()`）。
    ///
    /// **它可能小于 `bytes` 能产出的码元数**：视口截断之后这就是画出来的那些。
    /// 高亮只给这一部分着色 —— 剩下的没画出来。
    pub unit_count: u16,
    /// **超长行**（SPEC §8.3）：整行不着色，但状态照样推进。
    pub is_long: bool,
}

/// 一行的产出。
#[derive(Debug, Clone)]
pub struct LineOut {
    /// 行号。
    pub line_no: u64,
    /// 颜色区间（见 [`crate::spans`]）。
    pub spans: Spans,
    /// 这一行开始时的状态（诊断 / 测试用）。
    pub enter: LineState,
    /// 这一行结束时的状态。
    pub leave: LineState,
    /// 扫描耗时（µs）。
    pub scan_us: u64,
    /// 决策（[`Decision`]）。
    pub decision: Decision,
}

impl LineOut {
    /// 这一行是否**有任何颜色**。
    pub fn coloured(&self) -> bool {
        !self.spans.is_empty()
    }

    /// 一个空的/降级的产出。
    fn blank(line_no: u64, enter: LineState, decision: Decision) -> Self {
        Self {
            line_no,
            spans: Spans::new(),
            enter,
            leave: enter,
            scan_us: 0,
            decision,
        }
    }
}

/// 引擎：持有检查点表、复用缓冲区、累计降级计数。
///
/// # 一个文档一个引擎
///
/// 换文件时必须 [`Self::reset`]（否则检查点表里会有上一个文件的状态 ——
/// 「同一行号不同内容」的经典错位）。
///
/// # 它有多重
///
/// `Checkpoints`（一个 `BTreeMap`，空时 0 分配）+ 两个 `Vec`（码元映射表与
/// 区间表，容量在第一次滚动之后稳定在「一屏」大小）。实测常驻 < 4 KiB。
pub struct Engine {
    /// 这个文件的语法定义（`&'static`，零成本）。
    def: &'static Definition,
    /// 语言（诊断与「换文件时是否要 reset」用）。
    lang: Lang,
    /// 当前档位的参数。
    profile: Profile,
    /// 稀疏检查点。
    checkpoints: Checkpoints,
    /// 降级计数（累计）。
    degrades: Degrades,
    /// 码元映射缓冲（复用）。
    starts: Vec<u32>,
    /// 逐行扫描的复用缓冲。
    scan: Scan,
    /// 上一帧最后一行的结束状态 + 行号（「续扫」的快路径）。
    ///
    /// # 为什么需要它
    ///
    /// 滚动 3 行时，新视口的第一行就是上一帧的第 3 行 —— 它的状态**刚刚算过**。
    /// 记住「上一帧扫到哪一行、状态是什么」就能跳过 3 行回扫。`None` 表示
    /// 没有连续信息（跳转、首次打开、换文件）。
    resume: Option<(u64, LineState)>,
}

impl Engine {
    /// 为一个语言 + 档位建引擎。
    pub fn new(lang: Lang, tier: projectdocs_text::Tier) -> Self {
        Self {
            def: definition(lang),
            lang,
            profile: Profile::for_tier(tier),
            checkpoints: Checkpoints::new(),
            degrades: Degrades::default(),
            starts: Vec::new(),
            scan: Scan::default(),
            resume: None,
        }
    }

    /// 换语言与档位（实际用法是「换文件」），清掉全部状态。
    pub fn reset(&mut self, lang: Lang, tier: projectdocs_text::Tier) {
        self.def = definition(lang);
        self.lang = lang;
        self.profile = Profile::for_tier(tier);
        self.checkpoints.clear();
        self.degrades = Degrades::default();
        self.starts.clear();
        self.resume = None;
    }

    /// 当前语言。
    pub const fn lang(&self) -> Lang {
        self.lang
    }

    /// 当前档位参数。
    pub const fn profile(&self) -> Profile {
        self.profile
    }

    /// 语法定义（诊断 / 基准用）。
    pub const fn definition(&self) -> &'static Definition {
        self.def
    }

    /// 检查点表（诊断 / 基准用）。
    pub const fn checkpoints(&self) -> &Checkpoints {
        &self.checkpoints
    }

    /// 累计降级计数。
    pub const fn degrades(&self) -> Degrades {
        self.degrades
    }

    /// 丢掉「续扫」信息（换文件、大跳转之后调用）。
    pub fn forget_resume(&mut self) {
        self.resume = None;
    }

    /// 为「从第 `target` 行开始着色」规划一次回扫。
    ///
    /// 优先用「续扫」信息（上一帧的末行恰好是它前面几行之一），其次查检查点。
    /// 两者都没有时按 [`plan`] 的规则。
    pub fn plan_for(&self, target: u64) -> Plan {
        if let Some((line, state)) = self.resume {
            if line <= target {
                let dist = target - line;
                if dist <= self.profile.backtrack {
                    return Plan {
                        start: line,
                        state,
                        lines: dist,
                        give_up: false,
                    };
                }
            }
        }
        plan(
            target,
            self.checkpoints.latest_at_or_before(target),
            self.profile.backtrack,
            self.profile.from_start,
        )
    }

    /// **给一屏着色**。
    ///
    /// # 参数
    ///
    /// - `first_line`：视口第一行的行号（= `rows[0].line_no`）。
    /// - `rows`：视口里那些行（按行号升序；折叠后可以稀疏）。
    /// - `read`：按行号取回扫行或折叠间隙里的字节。返回 `None` = 读不到，
    ///   剩余行降级为空颜色，不用不确定的上下文猜颜色。
    ///
    /// 返回的 `Vec<LineOut>` **长度一定等于 `rows.len()`**，行号一一对应 ——
    /// 降级的行也有一条（`spans` 为空），否则调用方无法把颜色对回行号。
    ///
    /// # 为什么返回 `Vec` 而不是写进 `&mut Vec`
    ///
    /// 调用方（`app.rs`）每帧要把结果搬进 `AppState`（`WM_PAINT` 只读它），
    /// 所以它本来就要一份新的 `Vec`。省下的那次 clone 不值得让签名多一个参数。
    pub fn highlight_screen<'r, F>(
        &mut self,
        first_line: u64,
        rows: &[LineIn<'_>],
        mut read: F,
    ) -> Vec<LineOut>
    where
        F: FnMut(u64) -> Option<&'r [u8]>,
    {
        if rows.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(rows.len());
        // 纯文本档：**从不回扫、从不降级**（`Profile::skip_scan`）。
        //
        // 这一支必须在 `reach` 之前：纯文本档的回扫预算是 0，走 `reach` 会因为
        // 「没有检查点」而整屏降级 + 计一个 `over_backtrack` —— 而「纯文本档
        // 不着色」不是降级，是**这一档的正常行为**（`plain_tier_never_touches_
        // the_state_machine` 抓到的）。
        if self.profile.skip_scan() {
            for r in rows {
                out.push(LineOut::blank(r.line_no, LineState::NONE, Decision::Skipped));
            }
            return out;
        }
        let Some(enter) = self.reach(first_line, &mut read) else {
            // 回扫超上限（或读不到）。
            if self.profile.restart_in_place() {
                // **结构档**：就地按「无上下文」开始，每一行独立着色
                // （见 `Profile::restart_in_place` 的文档 —— 结构档本来就不
                // 承诺跨行上下文准确）。
                self.degrades.over_backtrack += 1;
                let mut state = LineState::NONE;
                for r in rows {
                    let lo = self.scan_one(r, state);
                    state = lo.leave;
                    out.push(lo);
                }
                if let Some(last) = rows.last() {
                    self.resume = Some((last.line_no.wrapping_add(1), state));
                }
                return out;
            }
            // 完整 / 视口档：**整屏降级**。
            //
            // # 为什么不「退而求其次，从视口第一行当无上下文开始」
            //
            // 那会在「视口恰好落在一段块注释中间」时给出**错误**的颜色
            // （整段注释被画成代码）。SPEC §8.2 要的是「降级」而不是「猜」：
            // 不着色是正确行为，猜错是错误行为。
            self.degrades.over_backtrack += rows.len() as u64;
            self.resume = None;
            for r in rows {
                out.push(LineOut::blank(r.line_no, LineState::NONE, Decision::Degraded));
            }
            return out;
        };
        let mut state = enter;
        let mut next_line = first_line;
        for (index, row) in rows.iter().enumerate() {
            while next_line < row.line_no {
                let Some(bytes) = read(next_line) else {
                    self.degrades.over_backtrack += (rows.len() - index) as u64;
                    self.resume = None;
                    for row in &rows[index..] {
                        out.push(LineOut::blank(row.line_no, state, Decision::Degraded));
                    }
                    return out;
                };
                state = scan_line(self.def, bytes, state, MAX_SCAN_BYTES).end;
                next_line += 1;
            }
            let lo = self.scan_one(row, state);
            state = lo.leave;
            next_line = row.line_no.saturating_add(1);
            out.push(lo);
        }
        // 记「续扫」信息：下一帧若从这一屏的中间开始，可以直接从这里接上。
        if let Some(last) = rows.last() {
            self.resume = Some((last.line_no.wrapping_add(1), state));
        }
        out
    }

    /// 求「第 `first_line` 行开始时的状态」，必要时回扫。
    ///
    /// 返回 `None` 表示无法在预算内到达（调用方降级整屏）。
    fn reach<'r, F>(&mut self, first_line: u64, read: &mut F) -> Option<LineState>
    where
        F: FnMut(u64) -> Option<&'r [u8]>,
    {
        let p = self.plan_for(first_line);
        if p.is_giving_up() {
            return None;
        }
        let mut state = p.state;
        let mut line = p.start;
        while line < first_line {
            let Some(bytes) = read(line) else {
                // 读不到就放弃（不猜、不 panic）。
                return None;
            };
            // 回扫行**只推进状态**、不保留颜色。
            //
            // # 为什么回扫行不受 500 µs 预算约束
            //
            // 预算是「这一行的**着色**成本」，而回扫行不产出颜色 —— 它只推进
            // 状态。若回扫行也按预算降级（即「不推进状态」），后面每一行的着色
            // 都会错。所以这里用 `MAX_SCAN_BYTES` 的**长度**上界（确定性）而不是
            // 时间上界：一串回扫行最多 256 × 16 KiB，实测 < 3 ms（见
            // `benches/highlight` 的 `backtrack_us`），仍在 8 ms 帧预算内，
            // 且与机器忙闲无关。
            self.checkpoints.put(line, state);
            state = scan_line(self.def, bytes, state, MAX_SCAN_BYTES).end;
            line += 1;
        }
        self.checkpoints.put(line, state);
        Some(state)
    }

    /// 扫视口里的一行。
    fn scan_one(&mut self, row: &LineIn<'_>, enter: LineState) -> LineOut {
        // ① 纯文本档：连扫描都不做。
        //
        // 此时「状态」没有任何消费者（整屏都不着色），而推进它要扫全屏 ——
        // 那正是纯文本档要避免的。所以原样返回 `enter`。
        if self.profile.skip_scan() {
            return LineOut::blank(row.line_no, enter, Decision::Skipped);
        }

        // ② 超长行（SPEC §8.3）：整行不着色，但**状态照样推进**。
        //
        // 这是 P8 最容易漏的地方：下一行仍然要知道自己在不在块注释里。
        // 实现是「照常扫、丢掉颜色」；扫描有 `MAX_SCAN_BYTES` 的长度上界，
        // 所以一行 100 MB 也只扫 16 KiB。
        if row.is_long {
            self.degrades.long_lines += 1;
            self.checkpoints.put(row.line_no, enter);
            let end = scan_line(self.def, row.bytes, enter, MAX_SCAN_BYTES).end;
            return LineOut {
                line_no: row.line_no,
                spans: Spans::new(),
                enter,
                leave: end,
                scan_us: 0,
                decision: Decision::Skipped,
            };
        }

        // ③ 预筛（SPEC §8.1）：无上下文 + 一个必含字符都没有
        //    → 状态不变、不着色、**连时钟都不取**。
        //
        //    判据用**整行字节**：预筛要回答的是「这一行有没有可能改变状态的
        //    字节」，那要看全行，而不是排版看过的那部分。
        if enter.is_none() && !self.def.markup_prefixes && !self.def.has_any_trigger(row.bytes) {
            self.checkpoints.put(row.line_no, enter);
            return LineOut::blank(row.line_no, enter, Decision::Skipped);
        }

        // ④ 正常扫描（计时）。
        let budget = Budget::start(true);
        let scan = scan_line(self.def, row.bytes, enter, MAX_SCAN_BYTES);
        let metered = budget.finish();
        self.checkpoints.put(row.line_no, enter);
        self.scan = scan;

        // ⑤ 超预算 → 这一行降级为纯文本（颜色丢掉，**状态保留**）。
        if metered.decision == Decision::Degraded {
            self.degrades.over_budget += 1;
            return LineOut {
                line_no: row.line_no,
                spans: Spans::new(),
                enter,
                leave: self.scan.end,
                scan_us: metered.us,
                decision: Decision::Degraded,
            };
        }

        // ⑥ 位图 → 颜色区间。
        let mut spans = Spans::new();
        self.fill_spans(row, &mut spans);
        LineOut {
            line_no: row.line_no,
            spans,
            enter,
            leave: self.scan.end,
            scan_us: metered.us,
            decision: Decision::Ok,
        }
    }

    /// 把**最近一次** `scan_line` 的位图变成颜色区间（写进 `spans`）。
    fn fill_spans(&mut self, row: &LineIn<'_>, spans: &mut Spans) {
        let wanted = self.profile.styles;
        if !self.scan.scanned || wanted.is_empty() {
            spans.clear();
            return;
        }
        match unit_starts(row.bytes, row.unit_count, &mut self.starts) {
            Some(()) => {
                spans.build(&self.scan, &self.starts, &wanted, self.profile.structural_only)
            }
            None => spans.clear(), // 码元数与字节不一致：不着色，不 panic
        }
    }
}

/// 一个样式在**默认主题**下的颜色（绘制层的快捷入口）。
///
/// 它存在是为了让 `view.rs` 不必同时 `use` `theme` 与 `Style`。
pub const fn colour(style: Style) -> u32 {
    crate::theme::Colours::DARK.get(style)
}
