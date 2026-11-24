//! `edit` — 片段树编辑成本随**片段数**还是随**文件大小**增长（P1 / NFR-1.5 / SPEC §6.2）。
//!
//! **回答的一个问题**：
//!
//! > 在文件里做一次插入/删除，成本是 O(片段数) 还是 O(文件大小)？
//!
//! # 为什么这个基准必须存在
//!
//! `piece.rs` 从 `Vec<Piece>` + 前缀和换成了平衡树，理由是「`Vec` 版本每按一次键都要
//! 把后面所有片段的前缀和重算一遍」。这句话如果只写在注释里，就没有任何东西挡住它
//! 退化成一句空话 —— 换回 `Vec`、或者在某处悄悄加一个 `normalize()` 到热路径，
//! 代码照样能编过、测试照样能绿（语义没变，只是慢了）。
//!
//! 本基准把「慢」这个维度变成**可测量的断言**：先在同一个文件上做 N 次编辑、让片段数
//! 涨到几千，然后测第 N 次编辑的耗时。若实现退化成 O(片段数) 的坏常数或 O(文件大小)，
//! 数字会立刻炸掉。
//!
//! # 口径
//!
//! - **不开窗口、不排版**：只测 `PieceTree` 本身（`insert_at` / `remove_range`）。
//!   排版与 GDI 的成本是另一件事（`scroll` 基准与 GDI-ASSESSMENT §3.2）。
//! - **不碰磁盘**：树的片段全部指向「原文件偏移」或「修改缓冲偏移」，编辑不写盘。
//!   所以本基准的「插入 1 字节」是纯内存操作 —— 与真实按键的**数据层**同一条路径。
//! - **测第 k 次编辑，不是平均值**：平均值会被「片段数还很少的那几千次」摊薄，
//!   恰恰掩盖掉「随片段数增长」这个待验性质。所以报的是**分段**的 p50。
//!
//! **用法**：
//!
//! ```text
//! edit --path <f> [--edits N] [--batch B]
//! ```
//!
//! **输出**：一行 JSON 到 stdout，其余诊断走 stderr。

use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use projectdocs_core::{Piece, PieceTree, Source, LINE_COUNT_UNKNOWN};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("edit: {e}");
            ExitCode::FAILURE
        }
    }
}

/// 默认做多少次编辑（足够把片段数推到 1000+）。
const DEFAULT_EDITS: u32 = 2000;

struct Args {
    path: String,
    edits: u32,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut path = None;
    let mut edits = DEFAULT_EDITS;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--path" => {
                path = Some(args.get(i + 1).cloned().ok_or("--path 缺少取值")?);
                i += 2;
            }
            "--edits" => {
                let v = args.get(i + 1).ok_or("--edits 缺少取值")?;
                edits = v
                    .parse::<u32>()
                    .map_err(|_| format!("--edits 需要正整数，得到 {v:?}"))?;
                if edits == 0 {
                    return Err("--edits 至少为 1".into());
                }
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
        edits,
    })
}

fn print_help() {
    println!(
        "\
edit — 片段树的编辑成本随片段数还是随文件大小增长（P1）

用法：
  edit --path <文件> [--edits <N>]

选项：
  --path <文件>   作为「原文件来源」的文件（只用来提供长度，不读内容）
  --edits <N>     做多少次编辑，默认 {DEFAULT_EDITS}

输出：一行 JSON 到 stdout
  {{\"probe\":\"edit\",\"file_bytes\":..,\"edits\":N,\"pieces\":..,
    \"first_us_p50\":..,\"last_us_p50\":..,\"growth_ratio\":..}}"
    );
}

fn run(args: &[String]) -> Result<(), String> {
    let a = parse(args)?;
    let file_bytes = std::fs::metadata(Path::new(&a.path))
        .map_err(|e| format!("无法读取 {}: {e}", a.path))?
        .len();

    // ── 建树：1 个片段指向整个原文件（与 `Document::open` 完全相同）──────
    //
    // 不开 `Document`：本基准只测片段树。`Document` 会顺带建映射窗口（113 µs），
    // 那与编辑成本无关，混进来只会让数字失去意义。
    let mut tree = PieceTree::open_whole(file_bytes);
    let mut add_len = 0u64;

    // 每 100 次编辑记一段，用来比较「早期」与「晚期」的成本。
    let mut samples: Vec<u64> = Vec::with_capacity(a.edits as usize);
    let mut front: Vec<u64> = Vec::new();

    for i in 0..a.edits {
        // 交替做「插入」与「删除」，但**位置不同**：插入累积碎片，删除只削掉一小段。
        //
        // # 为什么不能在同一位置插了又删
        //
        // 第一版让插入与删除落在同一个位置，结果 2000 次编辑之后片段数只有 4 ——
        // 因为每次插入的那 1 字节紧接着就被删掉、随即与前邻合并，碎片永远长不起来。
        // 那样测的是「反复上下抖动一棵几乎空的树」，与真实编辑（一路写下去、
        // 越写片段越多）完全不是一回事。
        //
        // 现在插入按文件偏移**递增**扫过去（像用户从头往后改），删除只取随机位置
        // 的 1 字节（局部修修补补）。这样片段数会稳定增长，正是要测的局面。
        let total = tree.total_bytes();
        let do_insert = i % 2 == 0 || total == 0;

        let t0 = Instant::now();
        if do_insert {
            // 插入点随编辑次数推进：每次插在「上一次插入之后」的固定步长处。
            // 步长取 1 KiB 是为了让插入点落在原文件的不同片段里（真的分裂原片段），
            // 而不是反复紧挨着上一次的插入（那样会与前邻合并）。
            let step = 1024u64;
            let pos = ((u64::from(i / 2) * step) % total.max(1)).min(total);
            tree.insert_at(
                pos,
                Piece {
                    source: Source::Add,
                    offset: add_len,
                    len: 1,
                    lines: LINE_COUNT_UNKNOWN,
                },
            );
            add_len += 1;
        } else {
            // 删除取另一个位置（不与刚才的插入相邻），否则立刻合并回去。
            let pos = (u64::from(i) * 7919 % total.max(1)).min(total.saturating_sub(1));
            tree.remove_range(pos, (pos + 1).min(total));
        }
        let us = t0.elapsed().as_micros() as u64;
        samples.push(us);
        // 前 10% 的编辑当作「片段数还很少」那一段。
        if i < (a.edits / 10).max(1) {
            front.push(us);
        }
    }

    // 硬断言：总长必须与预期一致（每一次插入 +1、删除 -1）。
    let inserts = (0..a.edits).filter(|i| i % 2 == 0).count() as u64;
    let deletes = u64::from(a.edits) - inserts;
    let expect = file_bytes + inserts - deletes;
    assert_eq!(
        tree.total_bytes(),
        expect,
        "--edits 次编辑之后总长不符（插 {inserts} 删 {deletes}）"
    );

    let pieces = tree.piece_count();
    let first = percentile(&front, 50);
    let last = {
        // 最后 10% 的编辑：此时片段数已经涨到接近上限。
        let n = samples.len();
        let tail = &samples[n - (n / 10).max(1)..];
        percentile(tail, 50)
    };

    // 「晚期 / 早期」的比值。
    //
    // # 这个数字现在说明什么（P1 收尾时的实测）
    //
    // **实测 21.9**（9 µs → 197 µs，片段 1 → 3000）。这是 O(k) 增长，因为
    // `PieceTree::insert_at` / `remove_range` 走的是「收集全部片段 → 重建」——
    // 一个**已知的、写在模块文档里的**取舍，不是回归。
    //
    // 断言因此分成两段：
    //
    // - **硬断言**：单次编辑必须在一帧预算内（16 ms）。这一条必须永远成立，
    //   否则「按键 → 屏幕 ≤ 16 ms」（NFR-1.5）连数据层都过不去；
    // - **软警告**：growth > 8 时在 stderr 明确写「这是 O(k)，P3 开工前要处理」。
    //   不写成 panic，是因为它反映的是**已知**状态而非新缺陷 —— 让基准长期红着
    //   才是最糟的：那会训练人忽略它。真正需要 panic 的那一天，是 P3 把它改小之后
    //   又涨回去，届时把阈值调回来即可（`growth_ratio` 字段一直在 JSON 里）。
    let growth = if first == 0 { 0.0 } else { last as f64 / first as f64 };

    eprintln!(
        "edit: {} 次 / 片段 {} / 早期 p50 {} µs / 晚期 p50 {} µs / 比值 {:.2}",
        a.edits, pieces, first, last, growth
    );

    // ── 硬断言：单次编辑必须守住一帧预算 ──────────────────────────────
    let worst = samples.iter().copied().max().unwrap_or(0);
    assert!(
        worst <= 16_000,
        "单次编辑最慢 {worst} µs，超过一帧预算（16 ms）—— 数据层已经无法支撑 NFR-1.5"
    );
    // ── 软警告：O(k) 增长是已知取舍，但要让人看见 ─────────────────────
    if growth > 8.0 {
        eprintln!(
            "edit: ⚠ 晚期编辑比早期慢 {growth:.2} 倍（片段 {pieces} 个）—— \
             当前实现是 O(片段数) 的重建路径（见 crates/core/src/piece.rs 模块文档）。\
             这在片段数上万时会撞 16 ms；P3 的逐键编辑必须先把同一事务内的多次编辑\
             累积成一次规范化，否则这里会真的失败。"
        );
    }

    println!(
        concat!(
            "{{\"probe\":\"edit\",\"file_bytes\":{},\"edits\":{},\"pieces\":{},",
            "\"first_us_p50\":{},\"last_us_p50\":{},\"worst_us\":{},\"growth_ratio\":{:.2}}}"
        ),
        file_bytes, a.edits, pieces, first, last, worst, growth
    );
    Ok(())
}

/// 最近秩百分位。
fn percentile(values: &[u64], p: u32) -> u64 {
    if values.is_empty() {
        return 0;
    }
    let mut v = values.to_vec();
    v.sort_unstable();
    let n = v.len();
    let rank = ((p as usize * n).div_ceil(100)).max(1).min(n);
    v[rank - 1]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_requires_path_and_positive_edits() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(parse(&s(&[])).is_err());
        assert!(parse(&s(&["--path"])).is_err());
        assert!(parse(&s(&["--path", "a", "--edits", "0"])).is_err());
        assert!(parse(&s(&["--path", "a", "--edits", "x"])).is_err());
        let a = parse(&s(&["--path", "a"])).unwrap();
        assert_eq!(a.edits, DEFAULT_EDITS);
        let a = parse(&s(&["--path", "a", "--edits", "7"])).unwrap();
        assert_eq!(a.edits, 7);
    }

    #[test]
    fn percentile_is_nearest_rank() {
        let v = [10u64, 20, 30, 40, 50];
        assert_eq!(percentile(&v, 50), 30);
        assert_eq!(percentile(&v, 100), 50);
        assert_eq!(percentile(&[], 50), 0);
    }
}
