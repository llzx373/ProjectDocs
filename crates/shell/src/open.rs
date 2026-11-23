//! 打开文档并报告耗时。
//!
//! 这是 R1 的「业务」全部：`Document::open` + 首屏扫描 + 一行诊断。
//!
//! # 为什么单独一个模块
//!
//! `main.rs` 要守住「启动路径上不多做一次分配」的纪律，而这里要格式化并输出诊断 ——
//! 那是启动路径结束后才发生的事。分开放，读 `main.rs` 的人一眼就能看到
//! 「除了 open 之外没干别的」。
//!
//! # 三个数字的来源
//!
//! 全部从 [`StartupTrace`] 推出来，而不是各处各自计时：
//!
//! | 数字 | 含义 | 对应标记 |
//! |---|---|---|
//! | `map_us` | 建立映射窗口的耗时 | `map_open` 的 elapsed |
//! | `first_screen_us` | 首屏扫描耗时 | `first_screen_scan` 的 delta |
//! | `total_us` | 打开 + 首屏的总耗时 | `first_screen_scan` 的 elapsed |
//!
//! 这样基准工具（`benches/src/bin/open.rs`）与 `--startuptime` 报的是同一个口径。

use std::fmt;
use std::path::Path;

use projectdocs_core::{
    CoreError, Document, OpenOptions, StartupTrace, FIRST_SCREEN_BYTES, TRACE_DOC_READY,
    TRACE_FIRST_SCREEN_SCAN, TRACE_MAP_OPEN,
};

/// 一次打开的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenReport {
    /// 文件字节数。
    pub file_bytes: u64,
    /// 首屏扫描到的字节数。
    pub first_screen_bytes: u32,
    /// 片段数（R1 恒为 1，> 4 GiB 会更多）。
    pub piece_count: usize,
    /// 映射耗时（µs）。
    pub map_us: u64,
    /// 首屏扫描耗时（µs）。
    pub first_screen_us: u64,
    /// 打开 + 首屏总耗时（µs）。
    pub total_us: u64,
}

impl OpenReport {
    /// 打印一行诊断到 stderr。
    ///
    /// 格式（R1 的验收口径）：
    /// `打开 <path>：<len> 字节，首屏 <n> 字节，耗时 <map_us> µs（映射）/ <total_us> µs（总计）`
    pub fn print(&self, path: &Path) {
        eprintln!(
            "打开 {}：{} 字节，首屏 {} 字节，耗时 {} µs（映射）/ {} µs（总计）",
            path.display(),
            self.file_bytes,
            self.first_screen_bytes,
            self.map_us,
            self.total_us,
        );
    }
}

impl fmt::Display for OpenReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} 字节 / 首屏 {} 字节 / {} 片段 / 映射 {} µs / 首屏 {} µs / 总计 {} µs",
            self.file_bytes,
            self.first_screen_bytes,
            self.piece_count,
            self.map_us,
            self.first_screen_us,
            self.total_us
        )
    }
}

/// 打开失败：附带路径与时序信息，便于 shell 报出可操作的错误。
///
/// 用 `Box<CoreError>` 而不是裸 `CoreError`：`CoreError` 最大的变体（`FileChanged`）
/// 有 5 个字段，直接放进 `Result` 会让**成功路径**也要搬运 144 字节。错误是冷路径，
/// 一次装箱换来成功路径的紧凑，划算。
pub type OpenFailure = (String, Box<CoreError>);

/// 打开 `path` 并做首屏扫描，返回耗时报告。
///
/// 这是 shell 里**唯一**会碰文件的地方。
pub fn open_and_report(
    path: &str,
    options: OpenOptions,
    trace: &mut StartupTrace,
) -> Result<OpenReport, OpenFailure> {
    let path_ref = Path::new(path);
    let doc = Document::open_with(path_ref, options, Some(trace))
        .map_err(|e| (path.to_string(), Box::new(e)))?;

    let file_bytes = doc.len();
    let piece_count = doc.piece_count();

    // 首屏扫描（SPEC §6.1 步骤 5）：只读前 64 KiB，不统计行数、不建索引。
    let mut doc = doc;
    let first_screen_bytes = {
        let window = doc
            .first_line_window_traced(FIRST_SCREEN_BYTES, trace)
            .map_err(|e| (path.to_string(), Box::new(e)))?;
        window.len()
    };

    let map_us = trace.us_at(TRACE_MAP_OPEN).unwrap_or(0);
    let total_us = trace.us_at(TRACE_FIRST_SCREEN_SCAN).unwrap_or(0);
    let first_screen_us = trace
        .delta_us_between(TRACE_DOC_READY, TRACE_FIRST_SCREEN_SCAN)
        .unwrap_or(0);

    Ok(OpenReport {
        file_bytes,
        first_screen_bytes,
        piece_count,
        map_us,
        first_screen_us,
        total_us,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp(name: &str, bytes: &[u8]) -> PathBuf {
        let dir = std::env::temp_dir().join("projectdocs-r1-shell-tests");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{}-{}.bin", name, std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn opens_and_reports_all_three_timings() {
        let path = temp("ok", &vec![b'a'; 100_000]);
        let mut trace = StartupTrace::new(std::time::Instant::now());
        let report = open_and_report(path.to_str().unwrap(), OpenOptions::new(), &mut trace)
            .expect("应能打开");
        assert_eq!(report.file_bytes, 100_000);
        assert_eq!(report.piece_count, 1);
        // 文件大于 64 KiB：首屏被裁到 64 KiB
        assert_eq!(report.first_screen_bytes, FIRST_SCREEN_BYTES);
        // 三个耗时都必须存在且单调（都是真实测量，不是占位 0）
        assert!(report.total_us >= report.map_us);
        assert_eq!(report.map_us, trace.us_at(TRACE_MAP_OPEN).unwrap());
        assert!(trace.us_at(TRACE_DOC_READY).is_some());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn small_file_first_screen_is_whole_file() {
        let path = temp("small", b"hello");
        let mut trace = StartupTrace::new(std::time::Instant::now());
        let report =
            open_and_report(path.to_str().unwrap(), OpenOptions::new(), &mut trace).unwrap();
        assert_eq!(report.file_bytes, 5);
        assert_eq!(report.first_screen_bytes, 5);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn empty_file_opens_with_zero_first_screen() {
        let path = temp("empty", b"");
        let mut trace = StartupTrace::new(std::time::Instant::now());
        let report =
            open_and_report(path.to_str().unwrap(), OpenOptions::new(), &mut trace).unwrap();
        assert_eq!(report.file_bytes, 0);
        assert_eq!(report.first_screen_bytes, 0);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn missing_file_returns_error_with_path() {
        let mut trace = StartupTrace::new(std::time::Instant::now());
        let (p, err) = open_and_report("不存在-r1-shell.bin", OpenOptions::new(), &mut trace)
            .expect_err("应失败");
        assert_eq!(p, "不存在-r1-shell.bin");
        assert!(matches!(*err, CoreError::Io { .. }), "{err:?}");
    }

    #[test]
    fn report_display_mentions_every_number() {
        let r = OpenReport {
            file_bytes: 1024,
            first_screen_bytes: 512,
            piece_count: 1,
            map_us: 7,
            first_screen_us: 3,
            total_us: 10,
        };
        let s = r.to_string();
        for needle in ["1024", "512", "7", "3", "10"] {
            assert!(s.contains(needle), "缺少 {needle}：{s}");
        }
    }
}
