//! `probe` — 进程启动地板测量（SPEC §13）。
//!
//! **回答的问题**：本机上一个「什么都不做」的 ProjectDocs 进程，从 `main` 进入到
//! 退出要多久？目标 < 20 ms（附录 A 实测空 Rust 程序 17.8 ms）。
//!
//! **口径**：只算进程内部 —— `main` 第一行取 `Instant`，到输出前为止。
//! 进程创建、PE 加载、CRT 初始化都在这个 `Instant` 之前，因此**测不到**，
//! 本工具也不假装测到（跨进程口径见 `research/gui-mode/` 的探针）。
//!
//! **输出**：一行 JSON 到 stdout，其余诊断走 stderr。这样可以直接被 CI 脚本
//! 收集并在多次提交之间做回归比较。
//!
//! R8 会把 `gen`/`open`/`bw`/`tb2` 等基准补进本 crate；本阶段只有 `probe`。

use std::io::Write;
use std::time::Instant;

use projectdocs_core::StartupTrace;

fn main() {
    let proc_start = Instant::now();
    let mut trace = StartupTrace::new(proc_start);
    trace.mark("probe_enter");

    // 测量「main 里干完一件小事」的成本上限：分配 + 格式化一次。
    // 这不是业务，只是想确认启动路径上的分配不会意外变成瓶颈。
    let label = format!("probe/{}", std::env::consts::ARCH);
    trace.mark("label_built");

    let elapsed = proc_start.elapsed();
    let probe_ms = elapsed.as_secs_f64() * 1000.0;

    // 用 BufWriter + 一次 write_all：避免 println! 的逐次加锁与多次系统调用干扰测量。
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let _ = writeln!(out, "{{\"probe_ms\": {probe_ms:.3}}}");
    let _ = out.flush();

    // 诊断信息走 stderr，保持 stdout 只有一行 JSON。
    eprintln!("probe: label={label}");
    eprint!("{}", trace.report());
}

#[cfg(test)]
mod tests {
    #[test]
    fn json_shape_is_parseable_by_eye_and_by_simple_parsers() {
        // 只验证格式约定（键名 + 3 位小数），不启动真正的测量。
        let sample = format!("{{\"probe_ms\": {:.3}}}", 1.5_f64);
        assert_eq!(sample, "{\"probe_ms\": 1.500}");
        assert!(sample.starts_with("{\"probe_ms\": "));
        assert!(sample.ends_with('}'));
    }
}
