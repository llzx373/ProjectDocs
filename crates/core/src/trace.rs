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
}
