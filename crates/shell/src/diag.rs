//! **诊断输出**：写不进去就不写 —— 但**绝不 panic**。
//!
//! # 为什么需要这一层（2026-12-10 的实测事故）
//!
//! Rust 的 `println!` / `eprintln!` 在写失败时执行的是
//! `panic!("failed printing to {label}: {e}")`（`library/std/src/io/stdio.rs`），
//! **不是**返回 `Err`。本项目的发行配置是 `panic = "abort"`（`Cargo.toml`），
//! 所以「往一个已经断掉的 stderr 打一行字」= 进程当场死掉。
//!
//! 这不是假设：本机留下过一份真实报告 ——
//!
//! ```text
//! 类型: panic     版本: 0.1.3     线程: main     已运行 771 s
//! 位置: library/std\src\io\stdio.rs:1209:9
//! 消息: Rust panic：failed printing to stderr: 管道正在被关闭。 (os error 232)
//! 最近动作（最后一条）: [771.145s] scroll a=0 b=2574 c=2574
//! ```
//!
//! `os error 232` = `ERROR_NO_DATA`：管道的**读端**没了。什么时候会没？
//!
//! - 从终端 `start /b` 启动、抓输出的那个父进程先退出了（`installer/pdc.cmd` 正是这个形状）；
//! - `editor --json ... | head -1` 这类「读够了就关」的消费者；
//! - IDE / 测试夹具把子进程的 stderr 接进一条它自己会关的管道。
//!
//! 这三种都**无法在启动时判断**（写句柄看起来一直有效，`GetFileType` 仍报 `FILE_TYPE_PIPE`），
//! 所以 [`crate::console::plan`] 只能保留管道。真正的防线是**写的这一侧永不信任何一次写**。
//!
//! # 做法
//!
//! - [`note`] / [`note_inline`]：`writeln!` / `write!` 到锁住的 `stderr`，**忽略返回值**；
//! - 第一次写失败就把 `stderr` 重挂到 `NUL`（[`crate::console::discard_stderr`]），
//!   此后所有写都成功 —— 也就不用每次都试错；
//! - [`diagln!`] / [`diagf!`] 是给调用方用的宏，形状与 `eprintln!` / `eprint!` 相同。
//!
//! # 用法纪律
//!
//! **稳态代码（绘制 / 滚动 / 按键 / 定时器 / 后台线程）里的诊断一律用 `diagln!`。**
//! 命令行**载荷**（`--json` 的 JSON、`--diff` 的 diff）仍走 `println!` —— 那是
//! 调用方要消费的结果，写不进去应该体现在退出码上，而不是被悄悄吞掉。
//!
//! `std::io::set_output_capture` 不是替代品：它是 `#[unstable]` 的测试夹具，
//! 而本工作区的 `rust-version` 钉在 1.80。

use std::fmt;
use std::io::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};

/// `stderr` 已经确认写不进去（此后直接跳过，省掉每次写失败的往返）。
static STDERR_DEAD: AtomicBool = AtomicBool::new(false);

/// 写一条带换行的诊断到 `stderr`（失败即放弃，不 panic）。
pub fn note(args: fmt::Arguments<'_>) {
    emit(args, true);
}

/// 写一条**不带**换行的诊断到 `stderr`（给「分几段拼一行」的调用方）。
pub fn note_inline(args: fmt::Arguments<'_>) {
    emit(args, false);
}

fn emit(args: fmt::Arguments<'_>, newline: bool) {
    if STDERR_DEAD.load(Ordering::Relaxed) {
        return;
    }
    let mut err = std::io::stderr().lock();
    let written = if newline {
        writeln!(err, "{args}")
    } else {
        write!(err, "{args}")
    };
    // `flush` 也要看：管道满 / 读端消失有时直到 flush 才报错。
    if written.and_then(|()| err.flush()).is_err() {
        STDERR_DEAD.store(true, Ordering::Relaxed);
        crate::console::discard_stderr();
    }
}

/// `eprintln!` 的安全替代：形状相同，**写失败不会 panic**。
///
/// ```ignore
/// crate::diagln!("highlight: rows={} spans={}", rows, spans);
/// ```
#[macro_export]
macro_rules! diagln {
    ($($arg:tt)*) => {
        $crate::diag::note(format_args!($($arg)*))
    };
}

/// `eprint!` 的安全替代（不自动换行）。
#[macro_export]
macro_rules! diagf {
    ($($arg:tt)*) => {
        $crate::diag::note_inline(format_args!($($arg)*))
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 「已经死了」之后仍然可以调用（幂等、无副作用）—— 防止某处把它写成会 panic。
    #[test]
    fn emitting_after_a_dead_stream_is_a_no_op() {
        STDERR_DEAD.store(true, Ordering::Relaxed);
        note(format_args!("不会出现"));
        note_inline(format_args!("也不会出现"));
        // 复原，免得影响同进程里的其它测试。
        STDERR_DEAD.store(false, Ordering::Relaxed);
    }

    /// 宏展开后仍然只求值一次参数（与 `eprintln!` 的直觉一致）。
    #[test]
    fn macros_format_like_println() {
        let n = std::cell::Cell::new(0);
        let bump = || {
            n.set(n.get() + 1);
            n.get()
        };
        crate::diagln!("{}", bump());
        assert_eq!(n.get(), 1);
    }
}
