//! `lines` — **1 GiB 改第 100 万行：读 ≤ 128 KiB、写 ≤ 改动字节**（阶段四 2.3）。
//!
//! **回答的问题**（PLAN §5 的 2.3，也是 PLAN §7 要求新增的那条硬断言）：
//!
//! 1. 定位第 100 万行**读了多少字节**？（细粒度行锚点 `.pdlines`，步长 48 KiB）
//! 2. 等长改写**写了多少字节**？（应当 == 改动字节）
//! 3. 变长改写走哪一档、写多少？（如实报告 `rewrite`，不假装只写改动字节）
//!
//! # 口径
//!
//! - 读量 = `lines::reads()` 的**增量**（定位器） + `Document::read_bytes()` 的增量
//!   （文档内容）。两者是分开的账，判据看它们的和。
//! - **建索引那一遍不算**（它与 `LineIndex` 的全文扫描同一笔账，只发生一次）；
//!   `index_build_reads` 如实单列。
//! - 硬断言：
//!   - `locate_bytes_read <= 128 * 1024`（PLAN §7）；
//!   - 等长改写 `bytes_written == 改动字节数`；
//!   - `doc_bytes_read == 0`（无撤销提交不读全文）。
//!
//! **用法**：
//!
//! ```text
//! lines --path benchdata\s1g.bin [--line 1000000] [--json]
//! ```
//!
//! 它**复制**一份到 `.pdc-tmp/bench-lines/` 再改（`benchdata/` 是复跑基准，不能动）。

use std::path::PathBuf;
use std::process::ExitCode;

use projectdocs_core::{build_line_anchors, load_line_anchors, read_line_range, Document};

/// 定位读量的预算（PLAN §7 的那条硬断言）。
const LOCATE_BUDGET: u64 = 128 * 1024;

struct Args {
    path: String,
    line: u64,
    json: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut path = None;
    let mut line = 1_000_000u64;
    let mut json = false;
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--path" => path = Some(it.next().ok_or("--path 缺少取值")?),
            "--line" => {
                line = it
                    .next()
                    .ok_or("--line 缺少取值")?
                    .parse()
                    .map_err(|_| "--line 需要正整数")?;
            }
            "--json" => json = true,
            other => return Err(format!("未知参数：{other}")),
        }
    }
    Ok(Args {
        path: path.ok_or("缺少 --path <文件>")?,
        line: line.max(1),
        json,
    })
}

/// 把源文件复制到 `.pdc-tmp/bench-lines/`，返回拷贝路径。
fn scratch_copy(src: &str, tag: &str) -> Result<PathBuf, String> {
    let dir = projectdocs_testutil::process_dir("bench-lines");
    let name = std::path::Path::new(src)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("copy.bin");
    let dst = dir.join(format!("{tag}-{name}"));
    std::fs::copy(src, &dst).map_err(|e| format!("复制 {src} 失败：{e}"))?;
    Ok(dst)
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("lines：{e}\n用法：lines --path <文件> [--line N] [--json]");
            return ExitCode::from(2);
        }
    };
    if !std::path::Path::new(&args.path).is_file() {
        eprintln!("lines：--path 不是文件：{}", args.path);
        return ExitCode::from(1);
    }

    // ① 读：定位 + 取那一行。
    let src = match scratch_copy(&args.path, "read") {
        Ok(p) => p,
        Err(e) => {
            eprintln!("lines：{e}");
            return ExitCode::from(1);
        }
    };
    let anchors = match load_line_anchors(&src).or_else(|| build_line_anchors(&src).ok()) {
        Some(a) => a,
        None => {
            eprintln!("lines：建不出行锚点：{}", src.display());
            return ExitCode::from(1);
        }
    };
    let build_reads = projectdocs_core::lines::reads();
    let was_cached = load_line_anchors(&src).is_some();
    let total_lines = anchors.total_lines();
    if args.line > total_lines {
        eprintln!(
            "lines：{} 只有 {total_lines} 行，--line {} 越界",
            src.display(),
            args.line
        );
        return ExitCode::from(1);
    }

    let before = projectdocs_core::lines::reads();
    let got = match read_line_range(&src, &anchors, args.line, args.line) {
        Ok(Some((bytes, start, end, _))) => (bytes, start, end),
        Ok(None) => {
            eprintln!("lines：定位第 {} 行失败", args.line);
            return ExitCode::from(1);
        }
        Err(e) => {
            eprintln!("lines：读第 {} 行失败：{e}", args.line);
            return ExitCode::from(1);
        }
    };
    let locate_reads = projectdocs_core::lines::reads() - before;

    // ② 写：等长（把那一行换成**同样长度**的另一行）与变长各跑一次。
    let equal_payload: Vec<u8> = if got.0.is_empty() {
        Vec::new()
    } else {
        // 同长度、不同内容（首字节换掉，其余原样）—— 这样它才**等长**。
        let mut p = got.0.clone();
        p[0] = if p[0] == b'X' { b'Y' } else { b'X' };
        p
    };
    let (equal_written, equal_strategy, equal_doc_reads) =
        replace_and_measure(&src, args.line, &equal_payload, &got.0);
    let (varlen_written, varlen_strategy, varlen_doc_reads) =
        replace_and_measure(&src, args.line, b"X\n", &got.0);

    let mut failures = Vec::new();
    if locate_reads > LOCATE_BUDGET {
        failures.push(format!(
            "locate_bytes_read = {locate_reads} 超过 {LOCATE_BUDGET}（PLAN §7）"
        ));
    }
    if equal_written != got.0.len() as u64 {
        failures.push(format!(
            "等长改写写了 {equal_written} 字节，改动是 {} 字节",
            got.0.len()
        ));
    }
    if equal_doc_reads != 0 {
        failures.push(format!(
            "等长改写的文档读量是 {equal_doc_reads} 字节（无撤销提交应当零读）"
        ));
    }
    let ok = failures.is_empty();

    // **JSON 永远走 stdout**（`run.ps1` 靠「以 `{` 开头」挑行）；人读摘要走 stderr。
    // `--json` 只用来抑制人读摘要 —— 与其他基准的版式一致。
    println!(
        concat!(
            "{{\"probe\":\"lines\",\"path\":\"{}\",\"line\":{},\"total_lines\":{},",
            "\"line_bytes\":{},\"start\":{},\"end\":{},",
            "\"locate_bytes_read\":{},\"locate_budget\":{},",
            "\"index_build_reads\":{},\"anchors\":{},\"anchors_cached\":{},",
            "\"equal_bytes_written\":{},\"equal_strategy\":\"{}\",",
            "\"equal_doc_bytes_read\":{},",
            "\"varlen_bytes_written\":{},\"varlen_strategy\":\"{}\",",
            "\"varlen_doc_bytes_read\":{},\"ok\":{}}}"
        ),
        escape(&args.path),
        args.line,
        total_lines,
        got.0.len(),
        got.1,
        got.2,
        locate_reads,
        LOCATE_BUDGET,
        build_reads,
        anchors.len(),
        was_cached,
        equal_written,
        equal_strategy,
        equal_doc_reads,
        varlen_written,
        varlen_strategy,
        varlen_doc_reads,
        ok
    );
    if !args.json {
        eprintln!(
            "{} 第 {} 行（共 {} 行）：{} 字节，偏移 {}–{}",
            args.path, args.line, total_lines, got.0.len(), got.1, got.2
        );
        eprintln!(
            "  **定位读量**：{locate_reads} 字节（预算 {LOCATE_BUDGET}）；\
             行锚点 {} 条（{}），建索引那一遍读了 {build_reads} 字节（不计入判据）",
            anchors.len(),
            if was_cached { "命中侧车" } else { "新建" },
        );
        eprintln!(
            "  等长改写：写 {equal_written} 字节（{}），文档读 {equal_doc_reads} 字节",
            equal_strategy
        );
        eprintln!(
            "  变长改写：写 {varlen_written} 字节（{}），文档读 {varlen_doc_reads} 字节",
            varlen_strategy
        );
    }

    if !ok {
        for f in &failures {
            eprintln!("lines：{f}");
        }
        return ExitCode::from(1);
    }
    ExitCode::from(0)
}

/// 用 `payload` 替换第 `line` 行（**在拷贝上**），返回 `(写出字节, 档位, 文档读量)`。
///
/// `original` 是那一行原来的字节；拷贝名按「等长 / 变长」分开，避免两次跑互相踩。
fn replace_and_measure(
    src: &std::path::Path,
    line: u64,
    payload: &[u8],
    original: &[u8],
) -> (u64, String, u64) {
    let tag = if payload.len() == original.len() {
        "eq"
    } else {
        "var"
    };
    let copy = match scratch_copy(&src.to_string_lossy(), tag) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("lines：{e}");
            return (0, "error".into(), 0);
        }
    };
    // 拷贝的侧车不沿用（它的 `len`/`mtime` 与源文件不同）—— 重建。
    let anchors = match build_line_anchors(&copy) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("lines：给拷贝建锚点失败：{e}");
            return (0, "error".into(), 0);
        }
    };
    let (_, start, end, _) = match read_line_range(&copy, &anchors, line, line) {
        Ok(Some(v)) => v,
        _ => return (0, "error".into(), 0),
    };
    let mut doc = match Document::open(&copy) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("lines：打开拷贝失败：{e}");
            return (0, "error".into(), 0);
        }
    };
    let doc_before = doc.read_bytes();
    if doc.replace(start, end, payload).is_err() {
        return (0, "error".into(), 0);
    }
    doc.end_edit_without_undo();
    let doc_reads = doc.read_bytes() - doc_before;
    let cancel = projectdocs_core::CancelFlag::new(false);
    match projectdocs_core::save(&mut doc, projectdocs_core::SaveOptions::default(), &cancel, &mut |_| {}) {
        Ok(o) => (o.bytes_written, o.strategy.name().to_string(), doc_reads),
        Err(e) => {
            eprintln!("lines：保存拷贝失败：{e}");
            (0, "error".into(), doc_reads)
        }
    }
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}
