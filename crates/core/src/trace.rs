//! 启动耗时记录器。
//!
//! 目标只有一个：让 `editor --startuptime` 输出**可读、可 diff、可进 CI** 的分阶段耗时，
//! 从而把 SPEC §7.1 的「增量压到 60 ms 内」这条目标变成每次提交都能测的数字。
//!
//! 设计取舍：
//!
//! - **不引第三方**（不用 `tracing` / `tracing-subscriber`）。启动路径上每一个依赖都要付
//!   静态初始化与代码体积的代价，而这个记录器本身就 40 行。
//! - **名字用 `&'static str`**，不做格式化、不做堆分配：`mark()` 只 push 一个 24 字节的元组。
//! - **首条标记是 `proc_start`**，由 shell 在 `main` 第一行取 `Instant::now()` 后传入。
//!   进程创建到这个 `Instant` 之间的时间属于操作系统/加载器，本记录器测不到，也不假装测到。

use std::time::Instant;

/// 启动阶段的时间戳序列。
///
/// 记录 `(名字, 时刻)` 的原始序列，`report()` 时才计算 delta —— 这样同一份数据
/// 既可用于打印，也可在后续阶段（R8 基准）被程序化读取。
#[derive(Debug, Clone)]
pub struct StartupTrace {
    marks: Vec<(&'static str, Instant)>,
}

impl StartupTrace {
    /// 以进程内最早可获得的时刻开始追踪。
    ///
    /// 约定 `proc_start` 作为第 0 条标记，这样 `report()` 的第一行 elapsed 就是
    /// 「`main` 开始 → `proc_start` 打点」，通常为 0。
    pub fn new(proc_start: Instant) -> Self {
        Self {
            marks: vec![("proc_start", proc_start)],
        }
    }

    /// 打一个标记。`name` 应当是稳定字符串字面量，便于跨次对比。
    #[inline]
    pub fn mark(&mut self, name: &'static str) {
        self.marks.push((name, Instant::now()));
    }

    /// 起点的时刻（= `proc_start`）。没有标记时取 `Instant::now()`。
    ///
    /// 给「复刻一份 trace 到某个中间状态」的测试用：`StartupTrace::new(start)`
    /// 之后逐条 `mark_at` 就能得到一份与原件**逐标记相同**的副本。
    pub fn start(&self) -> Instant {
        self.marks
            .first()
            .map(|(_, at)| *at)
            .unwrap_or_else(Instant::now)
    }

    /// 以**指定的时刻**打一个标记（而不是 `Instant::now()`）。
    ///
    /// 只用于测试：把一份已有 trace 的前缀复制到新记录器里，从而在不依赖
    /// 真实窗口的情况下复现 `main` 里「先打点、后取值」的顺序。生产路径一律
    /// 用 [`StartupTrace::mark`]。
    #[inline]
    pub fn mark_at(&mut self, name: &'static str, at: Instant) {
        self.marks.push((name, at));
    }

    /// 全部标记（按打点顺序），每项是 `(name, at)`。
    pub fn marks(&self) -> impl Iterator<Item = (&'static str, Instant)> + '_ {
        self.marks.iter().copied()
    }

    /// 至今为止的标记数（含 `proc_start`）。
    pub fn len(&self) -> usize {
        self.marks.len()
    }

    /// 是否只有 `proc_start` 一条标记。
    pub fn is_empty(&self) -> bool {
        self.marks.len() <= 1
    }

    /// 从 `proc_start` 到最新一条标记的微秒数。
    pub fn elapsed_us(&self) -> u64 {
        match (self.marks.first(), self.marks.last()) {
            (Some((_, start)), Some((_, last))) => us_between(*start, *last),
            _ => 0,
        }
    }

    /// 从 `proc_start` 到名为 `name` 的**最后一条**标记的微秒数。
    ///
    /// 返回 `None` 表示该标记没打过。取最后一条而不是第一条：同名标记重复出现时
    /// （R2 起会反复打 `frame` 之类），调用方关心的通常是「最近那次的累计耗时」。
    ///
    /// 存在的理由：`--startuptime` 与基准工具都要报「映射花了多久 / 整体花了多久」，
    /// 而它们分别是 `map_open`、`doc_ready` 两个标记的 elapsed。让这些数字从同一份
    /// 原始时间戳推出来，比在各个调用点各自计时要可靠。
    pub fn us_at(&self, name: &str) -> Option<u64> {
        let (_, start) = self.marks.first()?;
        self.marks
            .iter()
            .rev()
            .find(|(n, _)| *n == name)
            .map(|(_, at)| us_between(*start, *at))
    }

    /// 两条标记之间的微秒数（`from` 的最后一条 → `to` 的最后一条）。
    ///
    /// 用于回答「映射这一步本身花了多久」这类区间问题，
    /// 例如 `delta_us_between("main_enter", "map_open")`。
    pub fn delta_us_between(&self, from: &str, to: &str) -> Option<u64> {
        let at = |name: &str| {
            self.marks
                .iter()
                .rev()
                .find(|(n, _)| *n == name)
                .map(|(_, at)| *at)
        };
        Some(us_between(at(from)?, at(to)?))
    }

    /// 渲染成多行报告，每行 `name<占位>elapsed_us<占位>delta_us`。
    ///
    /// 用空格对齐而不是制表符：对齐在窄等宽字体下也能读，且不依赖终端 tab 宽度。
    /// 第一行形如 `proc_start 0 0`。
    pub fn report(&self) -> String {
        let Some((_, start)) = self.marks.first() else {
            return String::new();
        };

        let name_width = self
            .marks
            .iter()
            .map(|(name, _)| name.len())
            .max()
            .unwrap_or(0)
            .max("elapsed_us".len());

        let mut out = String::with_capacity(32 + self.marks.len() * 48);
        let mut prev = *start;
        for (name, at) in &self.marks {
            let elapsed = us_between(*start, *at);
            let delta = us_between(prev, *at);
            // 手写 padding，保持 report() 不依赖要格式化的宽度参数
            out.push_str(name);
            for _ in name.len()..name_width {
                out.push(' ');
            }
            out.push(' ');
            out.push_str(&elapsed.to_string());
            out.push(' ');
            out.push_str(&delta.to_string());
            out.push('\n');
            prev = *at;
        }
        out
    }
}

/// 两个时刻之间的微秒差，饱和到 `u64`（`Instant` 单调，故不会为负）。
#[inline]
fn us_between(from: Instant, to: Instant) -> u64 {
    // as_micros() 是 u128；一个进程的生命周期远小于 u64::MAX 微秒（≈58 万年）。
    to.saturating_duration_since(from).as_micros() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread::sleep;
    use std::time::Duration;

    #[test]
    fn starts_with_proc_start_only() {
        let t = StartupTrace::new(Instant::now());
        assert_eq!(t.len(), 1);
        assert!(t.is_empty());
        let report = t.report();
        assert!(report.starts_with("proc_start"));
        assert!(report.lines().count() == 1);
    }

    #[test]
    fn report_has_one_line_per_mark_and_is_ordered() {
        let mut t = StartupTrace::new(Instant::now());
        sleep(Duration::from_micros(200));
        t.mark("args_parsed");
        sleep(Duration::from_micros(200));
        t.mark("cli_done");

        let report = t.report();
        let names: Vec<&str> = report
            .lines()
            .map(|l| l.split_whitespace().next().unwrap())
            .collect();
        assert_eq!(names, ["proc_start", "args_parsed", "cli_done"]);

        // 每行必须是 3 列：name elapsed_us delta_us，且全为数字
        for line in report.lines() {
            let cols: Vec<&str> = line.split_whitespace().collect();
            assert_eq!(cols.len(), 3, "bad line: {line:?}");
            assert!(cols[1].parse::<u64>().is_ok(), "bad elapsed: {line:?}");
            assert!(cols[2].parse::<u64>().is_ok(), "bad delta: {line:?}");
        }

        assert!(t.elapsed_us() >= 400, "elapsed={}", t.elapsed_us());
    }

    #[test]
    fn elapsed_is_monotonic() {
        let mut t = StartupTrace::new(Instant::now());
        let first = t.elapsed_us();
        sleep(Duration::from_micros(100));
        t.mark("x");
        assert!(t.elapsed_us() >= first);
    }

    #[test]
    fn us_at_finds_named_marks_and_reports_last() {
        let mut t = StartupTrace::new(Instant::now());
        t.mark("a");
        sleep(Duration::from_micros(200));
        t.mark("b");
        sleep(Duration::from_micros(200));
        t.mark("a"); // 重复的 a：应取最后一条

        let a = t.us_at("a").expect("a 存在");
        let b = t.us_at("b").expect("b 存在");
        assert!(a > b, "最后一条 a 应晚于 b：a={a} b={b}");
        assert_eq!(t.us_at("没打过"), None);
        // proc_start 在 0
        assert_eq!(t.us_at("proc_start"), Some(0));
    }

    #[test]
    fn delta_between_names() {
        let mut t = StartupTrace::new(Instant::now());
        t.mark("from");
        sleep(Duration::from_micros(300));
        t.mark("to");
        let d = t.delta_us_between("from", "to").expect("两条都在");
        assert!(d >= 300, "d={d}");
        assert_eq!(t.delta_us_between("from", "缺失"), None);
    }
}
