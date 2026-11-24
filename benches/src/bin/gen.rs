//! `gen` — 生成指定大小与行密度的测试文件（SPEC §13）。
//!
//! **回答的问题**：能不能在秒级造出一个 1 GiB、行宽固定的文本文件，让 `open`
//! 的测量有可复现的输入？
//!
//! **用法**：`gen --path <p> --bytes <N> [--line-width <W>] [--line-ending lf|crlf]`
//!
//! **为什么按行宽而不是按行数**：行宽决定「1 GiB 里有多少行」。行越密（行宽小），
//! 同样的字节数里有越多行尾，越考验将来的行索引；行越疏，越考验长行保护。
//! 基准要能把这两个维度分开测，所以参数是**行宽**（每行字节数，含行尾）。
//!
//! **输出**：一行 JSON 到 stdout，其余诊断走 stderr。文件本身写到 `--path`。
//!
//! 生成用固定内容的重复块而不是随机数：可复现、可比较、且不依赖 `rand`。

use std::io::{BufWriter, Write};
use std::process::ExitCode;

use projectdocs_text::newline_len;

/// 生成内容的填充字节：可见 ASCII 的一小段回环，便于肉眼确认文件没写错。
const FILLER: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("gen: {e}");
            ExitCode::FAILURE
        }
    }
}

/// 解析后的参数。
struct Args {
    path: String,
    bytes: u64,
    line_width: u32,
    crlf: bool,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut path = None;
    let mut bytes = None;
    let mut line_width = 80u32;
    let mut crlf = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--path" => {
                path = Some(value(args, i, "--path")?);
                i += 2;
            }
            "--bytes" => {
                let v = value(args, i, "--bytes")?;
                bytes = Some(
                    v.parse::<u64>()
                        .map_err(|_| format!("--bytes 需要非负整数，得到 {v:?}"))?,
                );
                i += 2;
            }
            "--line-width" => {
                let v = value(args, i, "--line-width")?;
                line_width = v
                    .parse::<u32>()
                    .map_err(|_| format!("--line-width 需要正整数，得到 {v:?}"))?;
                if line_width < 2 {
                    return Err("--line-width 至少为 2（1 个内容字节 + 1 个行尾）".into());
                }
                i += 2;
            }
            "--line-ending" => {
                let v = value(args, i, "--line-ending")?;
                crlf = match v.as_str() {
                    "lf" => false,
                    "crlf" => true,
                    other => {
                        return Err(format!("--line-ending 只能是 lf 或 crlf，得到 {other:?}"))
                    }
                };
                i += 2;
            }
            "--help" | "-h" => {
                print_help();
                std::process::exit(0);
            }
            other => return Err(format!("未知参数：{other}")),
        }
    }

    Ok(Args {
        path: path.ok_or("缺少 --path")?,
        bytes: bytes.ok_or("缺少 --bytes")?,
        line_width,
        crlf,
    })
}

fn value(args: &[String], i: usize, opt: &str) -> Result<String, String> {
    args.get(i + 1)
        .cloned()
        .ok_or_else(|| format!("{opt} 缺少取值"))
}

fn print_help() {
    println!(
        "\
gen — 生成指定大小/行密度的测试文件

用法：
  gen --path <文件> --bytes <N> [--line-width <W>] [--line-ending lf|crlf]

选项：
  --path <文件>       输出路径（父目录须已存在）
  --bytes <N>         目标文件大小（字节）
  --line-width <W>    每行字节数（含行尾），默认 80
  --line-ending <E>   lf（默认）或 crlf"
    );
}

fn run(args: &[String]) -> Result<(), String> {
    let a = parse(args)?;
    let written = generate(&a)?;
    // 一行 JSON：与 open 的输出一样可被脚本直接收集。
    println!(
        "{{\"probe\":\"gen\",\"path\":\"{}\",\"file_bytes\":{},\"line_width\":{},\"line_ending\":\"{}\",\"bytes_written\":{}}}",
        escape(&a.path),
        a.bytes,
        a.line_width,
        if a.crlf { "crlf" } else { "lf" },
        written
    );
    Ok(())
}

/// 写文件，返回实际写入字节数。
///
/// 用 `BufWriter` + 1 MiB 缓冲、按块重复写：1 GiB 只需约 1000 次 `write_all`，
/// 不构造任何大缓冲（内存占用恒定）。
fn generate(a: &Args) -> Result<u64, String> {
    let file = std::fs::File::create(&a.path).map_err(|e| format!("创建 {}: {e}", a.path))?;
    let mut out = BufWriter::with_capacity(1 << 20, file);

    // 预造一行（含行尾）。
    let eol: &[u8] = if a.crlf { b"\r\n" } else { b"\n" };
    debug_assert_eq!(newline_len(eol[0]), 1);
    let content_len = a.line_width as usize - eol.len();
    let mut line = Vec::with_capacity(a.line_width as usize);
    for i in 0..content_len {
        line.push(FILLER[i % FILLER.len()]);
    }
    line.extend_from_slice(eol);

    // 一块 = 若干整行，目标 1 MiB，保证写入次数与文件大小成正比但系数很小。
    //
    // **必须夹到 ≥ 1 行**：`run.ps1` 造「单行 100 MB」时 `--line-width` 比文件还大，
    // 于是 `line.len()` > 1 MiB、整除结果是 **0** → `chunk` 为空 → 下面的
    // `while written + 0 <= bytes` 永不前进、`rest` 也永不减少，**死循环**且文件停在
    // 0 字节（P9 复跑时实测烧掉 1400 秒 CPU、产物 0 字节）。夹到 1 之后，
    // 「一块 = 一行」，写入次数 = 行数，对本场景（1 行）就是 1 次。
    let lines_per_chunk = ((1 << 20) / line.len().max(1)).max(1);
    let mut chunk = Vec::with_capacity(lines_per_chunk * line.len());
    for _ in 0..lines_per_chunk {
        chunk.extend_from_slice(&line);
    }

    let mut written = 0u64;
    while written + chunk.len() as u64 <= a.bytes {
        out.write_all(&chunk).map_err(|e| format!("写入: {e}"))?;
        written += chunk.len() as u64;
    }
    // 收尾：不足一块的部分按整行写，再补齐尾部残行（保证精确等于 --bytes）。
    let mut rest = (a.bytes - written) as usize;
    while rest >= line.len() {
        out.write_all(&line).map_err(|e| format!("写入: {e}"))?;
        rest -= line.len();
    }
    if rest > 0 {
        out.write_all(&line[..rest])
            .map_err(|e| format!("写入: {e}"))?;
    }
    out.flush().map_err(|e| format!("flush: {e}"))?;

    let total = out
        .into_inner()
        .map_err(|e| format!("收尾: {e}"))?
        .metadata()
        .map_err(|e| format!("stat: {e}"))?
        .len();
    Ok(total)
}

/// JSON 字符串转义（只处理路径里可能出现的反斜杠与引号）。
fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> String {
        // 落在仓库内的 `.pdc-tmp/`（见 `projectdocs-testutil` 的模块文档：
        // 本机的测试二进制写 `%TEMP%` 会被拒，写仓库内正常）。
        projectdocs_testutil::process_dir("benches/gen")
            .join(format!("{}-{}.bin", name, std::process::id()))
            .to_string_lossy()
            .into_owned()
    }

    fn args(path: &str, bytes: u64, line_width: u32, crlf: bool) -> Args {
        Args {
            path: path.to_string(),
            bytes,
            line_width,
            crlf,
        }
    }

    #[test]
    fn writes_exactly_the_requested_size() {
        for bytes in [0u64, 1, 79, 80, 81, 1000, 1_000_000] {
            let p = temp(&format!("exact-{bytes}"));
            generate(&args(&p, bytes, 80, false)).unwrap();
            assert_eq!(std::fs::metadata(&p).unwrap().len(), bytes, "bytes={bytes}");
            let _ = std::fs::remove_file(&p);
        }
    }

    #[test]
    fn line_width_controls_density() {
        // 1 MiB 下，行宽 8 的文件行尾远多于行宽 256。
        let pn = temp("dense");
        let pw = temp("sparse");
        generate(&args(&pn, 1 << 20, 8, false)).unwrap();
        generate(&args(&pw, 1 << 20, 256, false)).unwrap();
        let dense = std::fs::read(&pn).unwrap();
        let sparse = std::fs::read(&pw).unwrap();
        let dn = dense.iter().filter(|&&b| b == b'\n').count();
        let sn = sparse.iter().filter(|&&b| b == b'\n').count();
        assert!(dn > sn * 10, "dense={dn} sparse={sn}");
        let _ = std::fs::remove_file(&pn);
        let _ = std::fs::remove_file(&pw);
    }

    #[test]
    fn line_width_larger_than_one_mib_terminates() {
        // P9 抓到的死循环：`--line-width` 大于 1 MiB 时 `lines_per_chunk` 整除成 0，
        // 空 `chunk` 让两个 `while` 都不前进。这个形状正是 `run.ps1 -Bench` 造
        // 「单行 100 MB」用的（`--bytes 104857600 --line-width 209715200`）。
        // 用 1 MiB+1 的规模复现，几毫秒内必须结束。
        let p = temp("wide-line");
        // 这里刻意用「行宽 >> 文件大小」而不是真的 100 MB，避免测试本身变慢；
        // 触发条件只取决于「line.len() > 1 MiB」，与文件大小无关。
        let n = generate(&args(&p, 4096, 2_097_152, false)).unwrap();
        assert_eq!(n, 4096);
        let data = std::fs::read(&p).unwrap();
        assert_eq!(data.len(), 4096);
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn crlf_ending_uses_two_bytes() {
        let p = temp("crlf");
        generate(&args(&p, 4096, 80, true)).unwrap();
        let data = std::fs::read(&p).unwrap();
        let crlf = data.windows(2).filter(|w| w == b"\r\n").count();
        assert!(crlf > 0);
        // 不应出现裸 LF（每个 LF 前面都是 CR）
        for (i, &b) in data.iter().enumerate() {
            if b == b'\n' {
                assert_eq!(data[i - 1], b'\r', "位置 {i} 的 LF 前不是 CR");
            }
        }
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn parse_rejects_bad_input() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(parse(&s(&["--path", "a", "--bytes", "x"])).is_err());
        assert!(parse(&s(&["--path", "a"])).is_err());
        assert!(parse(&s(&["--bytes", "1"])).is_err());
        assert!(parse(&s(&["--path", "a", "--bytes", "1", "--line-width", "1"])).is_err());
        assert!(parse(&s(&["--nope"])).is_err());
    }

    #[test]
    fn escape_handles_windows_paths() {
        assert_eq!(escape(r"C:\tmp\a.bin"), r"C:\\tmp\\a.bin");
        assert_eq!(escape(r#"a"b"#), r#"a\"b"#);
    }
}
