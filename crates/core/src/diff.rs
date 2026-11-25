//! 行级文件差异（阶段四 2.1 / 2.2 的共同模型）。
//!
//! # 它回答什么
//!
//! 「两个文件从哪一行开始不同、不同成什么样」—— 产物是**行级 hunk**，可以直接渲染成
//! 统一 diff（`@@ -a,b +c,d @@`）。它与 UI 无关：只有字节、偏移与行号，所以可以在
//! 没有窗口的地方逐项对拍。
//!
//! # 内存纪律（PLAN §5 的 2.1 验收）
//!
//! 「1 GiB vs 1 GiB 的内存上界要实测」。本模块不是「把两个文件读进内存再比」：
//!
//! 1. **先做字节级公共前缀 / 公共后缀裁剪**。两边完全相同时，只付两个 1 MiB 缓冲；
//!    只改一行时，中间只剩那一行附近，行表也只建那一小段。
//! 2. 只有中间段才建**行哈希表**（每行 `hash: u64` + `offset: u64`）。中间行数超过
//!    [`DiffOptions::max_table_lines`] 时不建表，如实报 `degraded = true` —— 这不是
//!    「假装比过了」，而是「这次没有逐行比较」。
//! 3. hunk 的正文按**行区间**读取，输出行数 / 字节数各有上界；超了就停止收集并报
//!    `truncated = true`。已经收集的 hunk 仍然是完整的、行号自洽的统一 diff。
//!
//! # 行比较的口径
//!
//! - **行尾风格不参与比较**：`\r\n` / `\n` / 裸 `\r` 视为同一条行尾。两个文件只有
//!   行尾不同时，[`FileDiff::eol_only`] 为真、`hunks` 为空（渲染不出「看起来一样的
//!   删除 + 插入」）。
//! - **最后一行有没有行尾**参与比较：`"a"` 与 `"a\n"` 是两个不同的文件内容，后者在
//!   统一 diff 里会多一行 `\ No newline at end of file`。
//! - 行内容按**字节**比较（不是 Unicode 规范化）。非 UTF-8 在 [`FileDiff::unified_bytes`]
//!   里原样保留；JSON 版走 `from_utf8_lossy`，由调用方如实告知。
//!
//! # 对齐算法
//!
//! 中间段用**前瞻贪心**（默认 64 行）：当前位置不相同时，分别看「A 的当前行在 B 的
//! 后面第几行出现」与「B 的当前行在 A 的后面第几行出现」，先走更近的那一侧。它不保证
//! **最少编辑数**（那不是本模块的判据），但保证产出的编辑序列**按顺序应用后逐字节
//! 重建 B** —— 这条由 `edits_reconstruct_b` 系列测试盯着。好处是额外内存只有编辑序列
//! 本身，不随文件大小增长。
//!
//! 为什么不用 Myers：本项目的 1 GiB 场景要的是「有上界、可解释」，而不是「最小编辑
//! 脚本」。Myers 的 `O(D²)` 回溯表在十万级改动上就会吃掉几百 MB；前瞻贪心是 `O(W)`
//! 的额外空间，代价是偶尔多几行 `-`/`+`。取舍写在这里，不在文档里偷偷藏。

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::error::CoreError;

/// 统一 diff 默认的上下文行数（与 GNU diff 的 `-u` 一致）。
pub const DEFAULT_CONTEXT: usize = 3;
/// 前瞻贪心默认看多少行。
pub const DEFAULT_LOOKAHEAD: usize = 64;
/// 中间段最多建多少行的表。超过就不逐行比较（`degraded`）。
/// 12,000,000 行 × 16 字节 × 2 边 ≈ 384 MB 的上界；1 GiB / 120 字节约 8.9M 行，
/// 正好在界内。这个数不是「性能调优」，是**内存上界**：超了就必须诚实降级。
pub const DEFAULT_MAX_TABLE_LINES: u64 = 12_000_000;
/// 最多收集多少行 hunk 正文（防止一个全不同的 1 GiB 对把输出撑成 2 GiB）。
pub const DEFAULT_MAX_OUTPUT_LINES: usize = 200_000;
/// 最多收集多少字节 hunk 正文（粗略值；含行前缀与 hunk 头）。
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;

/// 小中间段走 Myers 的行数上限（`n + m`）。
///
/// 2 万行的文件用 Myers 是几毫秒；它的价值是**在重复行里也能给出最小编辑**——
/// 那正是 `s1g.bin` 那种「每行都长得差不多」的文件最容易把贪心带偏的形状。
const MYERS_MAX_LINES: usize = 20_000;
/// Myers 的编辑距离上限。超过就回退到前瞻贪心（不存巨大的回溯表）。
const MYERS_MAX_D: usize = 1024;

/// 一次 I/O 的块大小（两个文件各一块，所以峰值是 2 MiB）。
const IO_CHUNK: usize = 1024 * 1024;
/// 向前/向后找行边界的窗口。超过这个距离就当作「没有更早/更晚的行边界」。
const ALIGN_WINDOW: u64 = 1024 * 1024;
/// 裁剪后额外带上的上下文窗口（保证 hunk 的 3 行上下文有东西可读）。
const CONTEXT_BYTES: u64 = 64 * 1024;

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
/// 最后一行没有行尾时混进哈希的标记。
const NO_NEWLINE_MIX: u64 = 0x9e37_79b9_7f4a_7c15;

/// 差异选项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiffOptions {
    /// 上下文行数。
    pub context: usize,
    /// 前瞻贪心的窗口（行）。
    pub lookahead: usize,
    /// 中间段行表的上界。
    pub max_table_lines: u64,
    /// 输出 hunk 正文的行数上界。
    pub max_output_lines: usize,
    /// 输出 hunk 正文的字节上界。
    pub max_output_bytes: usize,
}

impl Default for DiffOptions {
    fn default() -> Self {
        Self {
            context: DEFAULT_CONTEXT,
            lookahead: DEFAULT_LOOKAHEAD,
            max_table_lines: DEFAULT_MAX_TABLE_LINES,
            max_output_lines: DEFAULT_MAX_OUTPUT_LINES,
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
        }
    }
}

/// 一行在 diff 里的角色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// 两边都有、内容相同。
    Context,
    /// 只在旧文件里（`-`）。
    Delete,
    /// 只在新文件里（`+`）。
    Insert,
}

/// 统一 diff 里的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    /// 角色。
    pub kind: LineKind,
    /// 正文（**不含行尾**，字节原样）。
    pub text: Vec<u8>,
    /// 这一行在文件末尾且没有行尾（渲染时输出 `\ No newline at end of file`）。
    pub no_newline: bool,
}

/// 一个 hunk（`@@ -old_start,old_len +new_start,new_len @@` 与它的行）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    /// 旧文件起始行（**1 基**；`old_len == 0` 时是插入点前一行，按统一 diff 约定）。
    pub old_start: u64,
    /// 旧文件行数（上下文 + 删除）。
    pub old_len: u64,
    /// 新文件起始行（1 基）。
    pub new_start: u64,
    /// 新文件行数（上下文 + 插入）。
    pub new_len: u64,
    /// 行序列：上下文的旧行、删除的旧行、插入的新行。
    pub lines: Vec<DiffLine>,
}

/// 一次文件比较的结果。
#[derive(Debug, Clone, Default)]
pub struct FileDiff {
    /// 这份差异覆盖的范围：整个文件，还是「替换预览」的几个命中窗口。
    pub scope: DiffScope,
    /// 收集到的 hunk（按行号升序）。
    pub hunks: Vec<Hunk>,
    /// 旧文件总行数。
    pub old_lines: u64,
    /// 新文件总行数。
    pub new_lines: u64,
    /// 新增行数（全部编辑的 `+` 行，不受输出上界影响）。
    pub added: u64,
    /// 删除行数（全部编辑的 `-` 行，不受输出上界影响）。
    pub removed: u64,
    /// **行内容**是否完全相同（行尾风格不参与）。
    pub identical: bool,
    /// 字节不同但去掉行尾后逐行相同（只有 EOL 风格差异）。
    pub eol_only: bool,
    /// 中间段行数超过 [`DiffOptions::max_table_lines`]，**没有逐行比较**。
    pub degraded: bool,
    /// 输出上界命中了（`hunks` 只是完整 hunk 的前缀）。
    pub truncated: bool,
    /// 因输出上界而没有收集的 hunk 数。
    pub omitted_hunks: u64,
    /// 读了多少字节（两个文件的所有遍历之和，如实计数）。
    pub bytes_read: u64,
    /// 行表占用的字节数（`hash` + `offset` 的 `len`，不含 `Vec` 容量余量）。
    pub table_bytes: usize,
}

impl FileDiff {
    /// 渲染成统一 diff（字节版，非 UTF-8 原样保留）。
    ///
    /// `old_label` / `new_label` 是 `---` / `+++` 后面的名字（调用方给路径或 `a`/`b`）。
    pub fn unified_bytes(&self, old_label: &str, new_label: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.approx_unified_bytes());
        if self.hunks.is_empty() {
            return out;
        }
        out.extend_from_slice(b"--- ");
        out.extend_from_slice(old_label.as_bytes());
        out.push(b'\n');
        out.extend_from_slice(b"+++ ");
        out.extend_from_slice(new_label.as_bytes());
        out.push(b'\n');
        for h in &self.hunks {
            out.extend_from_slice(format!(
                "@@ -{},{} +{},{} @@\n",
                h.old_start, h.old_len, h.new_start, h.new_len
            )
            .as_bytes());
            for line in &h.lines {
                out.push(match line.kind {
                    LineKind::Context => b' ',
                    LineKind::Delete => b'-',
                    LineKind::Insert => b'+',
                });
                out.extend_from_slice(&line.text);
                out.push(b'\n');
                if line.no_newline {
                    out.extend_from_slice(b"\\ No newline at end of file\n");
                }
            }
        }
        out
    }

    /// 渲染成统一 diff（UTF-8 有损版，给 JSON / 日志用）。
    ///
    /// 非 UTF-8 字节会变成 `U+FFFD`；要逐字节比对请用 [`unified_bytes`](Self::unified_bytes)。
    pub fn unified_lossy(&self, old_label: &str, new_label: &str) -> String {
        String::from_utf8_lossy(&self.unified_bytes(old_label, new_label)).into_owned()
    }

    /// 渲染 + 文件头的粗略字节数（容量预估用）。
    fn approx_unified_bytes(&self) -> usize {
        self.hunks
            .iter()
            .map(|h| h.lines.iter().map(|l| l.text.len() + 2).sum::<usize>() + 64)
            .sum::<usize>()
            + 128
    }
}

/// [`FileDiff`] 覆盖的范围。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DiffScope {
    /// 两个完整文件（`--diff`）。
    #[default]
    WholeFile,
    /// 替换预览：只覆盖命中所在的窗口（`old_lines` / `new_lines` 不数全文）。
    ReplacementPreview,
}

/// 一行内存文本（不含行尾）。替换预览用它把命中窗口切成行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// 正文（不含行尾）。
    pub text: Vec<u8>,
    /// 这一行在文件末尾且没有行尾。
    pub no_newline: bool,
}

/// 把字节切成行（与文件版同一口径：末尾行尾不产生额外空行）。
pub fn split_lines(bytes: &[u8]) -> Vec<Line> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\n' || bytes[i] == b'\r' {
            let eol = if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                2
            } else {
                1
            };
            out.push(Line {
                text: bytes[start..i].to_vec(),
                no_newline: false,
            });
            i += eol;
            start = i;
        } else {
            i += 1;
        }
    }
    if start < bytes.len() {
        out.push(Line {
            text: bytes[start..].to_vec(),
            no_newline: true,
        });
    }
    out
}

/// 两组内存行的行级差异（替换预览用；与文件版共享 [`Hunk`] / [`DiffLine`]）。
///
/// 返回的 hunk 行号是**相对输入切片**的 1 基行号；调用方加上窗口首行的行号即可。
/// 小输入走 Myers、大输入走前瞻贪心，与 [`diff_files`] 同一套算法。
pub fn diff_lines(old: &[Line], new: &[Line], context: usize) -> (Vec<Hunk>, u64, u64) {
    let a: Vec<u64> = old
        .iter()
        .map(|l| hash_line(&l.text, l.no_newline))
        .collect();
    let b: Vec<u64> = new
        .iter()
        .map(|l| hash_line(&l.text, l.no_newline))
        .collect();
    let edits = if a.len() + b.len() <= MYERS_MAX_LINES {
        myers_edits(&a, &b).unwrap_or_else(|| greedy_edits(&a, &b, DEFAULT_LOOKAHEAD))
    } else {
        greedy_edits(&a, &b, DEFAULT_LOOKAHEAD)
    };
    let removed: u64 = edits.iter().map(|e| e.del as u64).sum();
    let added: u64 = edits.iter().map(|e| e.ins as u64).sum();
    let mut hunks = Vec::new();
    let mut current: Option<HunkBuild> = None;
    let (mut a_pos, mut b_pos) = (0usize, 0usize);
    for edit in &edits {
        let gap = edit.a.saturating_sub(a_pos);
        if let Some(cur) = current.as_mut() {
            if gap <= context * 2 {
                if gap > 0 {
                    cur.ops.push(Op::Context(gap));
                }
                cur.ops.push(Op::Edit {
                    del: edit.del,
                    ins: edit.ins,
                });
                a_pos = edit.a + edit.del;
                b_pos = edit.b + edit.ins;
                continue;
            }
            if let Some(cur) = current.take() {
                close_memory_hunk(cur, old, new, context, a_pos, b_pos, &mut hunks);
            }
        }
        let lead = gap.min(context);
        let mut cur = HunkBuild {
            a_start: edit.a - lead,
            b_start: edit.b - lead,
            ops: Vec::new(),
        };
        if lead > 0 {
            cur.ops.push(Op::Context(lead));
        }
        cur.ops.push(Op::Edit {
            del: edit.del,
            ins: edit.ins,
        });
        a_pos = edit.a + edit.del;
        b_pos = edit.b + edit.ins;
        current = Some(cur);
    }
    if let Some(cur) = current.take() {
        close_memory_hunk(cur, old, new, context, a_pos, b_pos, &mut hunks);
    }
    (hunks, added, removed)
}

fn close_memory_hunk(
    mut cur: HunkBuild,
    old: &[Line],
    new: &[Line],
    context: usize,
    a_pos: usize,
    b_pos: usize,
    hunks: &mut Vec<Hunk>,
) {
    let trail = context
        .min(old.len().saturating_sub(a_pos))
        .min(new.len().saturating_sub(b_pos));
    if trail > 0 {
        cur.ops.push(Op::Context(trail));
    }
    if let Some(h) = build_memory_hunk(cur, old, new) {
        hunks.push(h);
    }
}

fn build_memory_hunk(build: HunkBuild, old: &[Line], new: &[Line]) -> Option<Hunk> {
    let a_count: usize = build
        .ops
        .iter()
        .map(|op| match op {
            Op::Context(n) => *n,
            Op::Edit { del, .. } => *del,
        })
        .sum();
    let b_count: usize = build
        .ops
        .iter()
        .map(|op| match op {
            Op::Context(n) => *n,
            Op::Edit { ins, .. } => *ins,
        })
        .sum();
    if build.a_start + a_count > old.len() || build.b_start + b_count > new.len() {
        return None;
    }
    let mut lines = Vec::with_capacity(a_count + b_count);
    let (mut ai, mut bi) = (build.a_start, build.b_start);
    for op in &build.ops {
        match *op {
            Op::Context(n) => {
                for _ in 0..n {
                    let line = &old[ai];
                    lines.push(DiffLine {
                        kind: LineKind::Context,
                        text: line.text.clone(),
                        no_newline: line.no_newline,
                    });
                    ai += 1;
                    bi += 1;
                }
            }
            Op::Edit { del, ins } => {
                for _ in 0..del {
                    let line = &old[ai];
                    lines.push(DiffLine {
                        kind: LineKind::Delete,
                        text: line.text.clone(),
                        no_newline: line.no_newline,
                    });
                    ai += 1;
                }
                for _ in 0..ins {
                    let line = &new[bi];
                    lines.push(DiffLine {
                        kind: LineKind::Insert,
                        text: line.text.clone(),
                        no_newline: line.no_newline,
                    });
                    bi += 1;
                }
            }
        }
    }
    let old_len = a_count as u64;
    let new_len = b_count as u64;
    let old_start = if old_len == 0 {
        build.a_start as u64
    } else {
        build.a_start as u64 + 1
    };
    let new_start = if new_len == 0 {
        build.b_start as u64
    } else {
        build.b_start as u64 + 1
    };
    Some(Hunk {
        old_start,
        old_len,
        new_start,
        new_len,
        lines,
    })
}

fn hash_line(text: &[u8], no_newline: bool) -> u64 {
    let h = fnv_update(FNV_OFFSET, text);
    if no_newline {
        h ^ NO_NEWLINE_MIX
    } else {
        h
    }
}

/// 比较两个文件。
///
/// 打开失败 / 读失败返回 [`CoreError::Io`]（带路径）。
pub fn diff_files(
    old: impl AsRef<Path>,
    new: impl AsRef<Path>,
    options: DiffOptions,
) -> Result<FileDiff, CoreError> {
    let old = old.as_ref();
    let new = new.as_ref();
    let mut old_file = open(old)?;
    let mut new_file = open(new)?;
    let old_len = old_file.metadata().map_err(|e| io_err(old, e))?.len();
    let new_len = new_file.metadata().map_err(|e| io_err(new, e))?.len();

    // ── ① 字节级比较 + 行数统计（一遍读完两个文件）────────────────────────
    let scan = compare_streams(
        &mut old_file,
        &mut new_file,
        old_len,
        new_len,
    )?;
    let mut bytes_read = scan.bytes_read;

    if scan.identical {
        return Ok(FileDiff {
            old_lines: scan.old_lines,
            new_lines: scan.new_lines,
            identical: true,
            bytes_read,
            ..FileDiff::default()
        });
    }

    // ── ② 公共后缀（从尾部对比）────────────────────────────────────────────
    let prefix = scan.prefix;
    let (suffix, suffix_read) = common_suffix(
        &mut old_file,
        &mut new_file,
        old_len,
        new_len,
        prefix,
    )?;
    bytes_read += suffix_read;

    // ── ③ 把中间段对齐到整行，并向外带 `context` 行上下文 ─────────────────
    // `prefix` 落在第一条不同的行内部：它所在的那一行属于「中间段」，
    // 所以整行中间段从该行的行首开始。
    let mid0 = align_line_start(&mut old_file, prefix)?;
    // 上下文只需要 `context` **行**，不是 64 KiB。按字节扩会把改动埋进几百行
    // 重复行里，让 Myers 在「插入一行 + 很远之后删一行」与「原地替换」之间
    // 任意选一个（实测 `s1g.bin` 会选中前者，产出两个相隔 547 行的 hunk）。
    let (mid_start, context_before) =
        extend_start_lines(&mut old_file, mid0, options.context)?;

    let suffix_start_a = len_after_suffix(old_len, suffix);
    let suffix_start_b = len_after_suffix(new_len, suffix);
    // 公共后缀从一条行的中间开始时，下一条完整行才是「完全相同的后缀」。
    let suffix_a = align_line_end(&mut old_file, suffix_start_a, old_len)?;
    let suffix_b = align_line_end(&mut new_file, suffix_start_b, new_len)?;
    // 再向后带 `context` 行上下文。
    let mid_end_a = extend_end_lines(&mut old_file, suffix_a, old_len, options.context)?;
    let mid_end_b = extend_end_lines(&mut new_file, suffix_b, new_len, options.context)?;

    let start_line = scan.prefix_lines.saturating_sub(context_before);

    // ── ④ 中间段行表 ───────────────────────────────────────────────────────
    let table_a = build_table(
        old,
        mid_start,
        mid_end_a,
        start_line,
        old_len,
        options.max_table_lines,
    )?;
    let table_b = build_table(
        new,
        mid_start,
        mid_end_b,
        start_line,
        new_len,
        options.max_table_lines,
    )?;
    bytes_read += table_a.bytes_read + table_b.bytes_read;
    let table_bytes = table_a.bytes() + table_b.bytes();

    let mut result = FileDiff {
        old_lines: scan.old_lines,
        new_lines: scan.new_lines,
        bytes_read,
        table_bytes,
        ..FileDiff::default()
    };

    if table_a.too_many || table_b.too_many {
        result.degraded = true;
        result.removed = table_a.line_count;
        result.added = table_b.line_count;
        result.identical = false;
        return Ok(result);
    }

    // ── ⑤ 对齐 ─────────────────────────────────────────────────────────────
    // 小中间段用 Myers（重复行里也能给出最小编辑）；大中间段用前瞻贪心
    // （`O(W)` 额外空间）。两者都产出按顺序应用即可重建 B 的编辑序列。
    let edits = if table_a.hashes.len() + table_b.hashes.len() <= MYERS_MAX_LINES {
        myers_edits(&table_a.hashes, &table_b.hashes)
            .unwrap_or_else(|| greedy_edits(&table_a.hashes, &table_b.hashes, options.lookahead))
    } else {
        greedy_edits(&table_a.hashes, &table_b.hashes, options.lookahead)
    };
    result.removed = edits.iter().map(|e| e.del as u64).sum();
    result.added = edits.iter().map(|e| e.ins as u64).sum();
    if edits.is_empty() {
        // 字节不同、行内容相同：只有行尾风格差异。
        result.identical = true;
        result.eol_only = true;
        return Ok(result);
    }

    // ── ⑥ 组装 hunk（带上下文、输出上界）──────────────────────────────────
    let mut builder = HunkBuilder::new(
        &table_a,
        &table_b,
        options.context,
        options.max_output_lines,
        options.max_output_bytes,
    );
    builder.run(&edits)?;
    result.hunks = builder.hunks;
    result.truncated = builder.truncated;
    result.omitted_hunks = builder.omitted_hunks;
    Ok(result)
}

fn open(path: &Path) -> Result<File, CoreError> {
    File::open(path).map_err(|e| io_err(path, e))
}

fn io_err(path: &Path, e: io::Error) -> CoreError {
    CoreError::io_with_path(path.display().to_string(), e)
}

// ── 字节级比较 ─────────────────────────────────────────────────────────────

struct StreamScan {
    /// 第一个不同的字节偏移（完全相同或一方是另一方的前缀时是较短长度）。
    prefix: u64,
    /// 两个文件是否逐字节相同。
    identical: bool,
    /// 公共前缀里有多少条完整行。
    prefix_lines: u64,
    old_lines: u64,
    new_lines: u64,
    bytes_read: u64,
}

/// 行尾计数器（CRLF 跨块时只数 1 次）。
#[derive(Debug, Clone, Copy, Default)]
struct EolCounter {
    eols: u64,
    pending_cr: bool,
}

impl EolCounter {
    fn push(&mut self, mut bytes: &[u8]) {
        if self.pending_cr {
            if bytes.first() == Some(&b'\n') {
                self.eols += 1;
                bytes = &bytes[1..];
            } else {
                // 上一块末尾的裸 CR。
                self.eols += 1;
            }
            self.pending_cr = false;
        }
        let mut i = 0;
        while i < bytes.len() {
            let Some(p) = memchr::memchr2(b'\r', b'\n', &bytes[i..]) else {
                break;
            };
            let at = i + p;
            if bytes[at] == b'\r' {
                if at + 1 < bytes.len() {
                    if bytes[at + 1] == b'\n' {
                        self.eols += 1;
                        i = at + 2;
                    } else {
                        self.eols += 1;
                        i = at + 1;
                    }
                } else {
                    self.pending_cr = true;
                    i = at + 1;
                }
            } else {
                self.eols += 1;
                i = at + 1;
            }
        }
    }

    fn finish(&mut self) {
        if self.pending_cr {
            self.eols += 1;
            self.pending_cr = false;
        }
    }
}

/// 每个文件的行数 = 行尾数 +（末尾不是行尾时 1）；空文件 0。
fn total_lines(eols: u64, len: u64, last_byte: Option<u8>) -> u64 {
    if len == 0 {
        return 0;
    }
    match last_byte {
        Some(b'\r' | b'\n') => eols,
        Some(_) => eols + 1,
        None => 0,
    }
}

fn compare_streams(
    old: &mut File,
    new: &mut File,
    old_len: u64,
    new_len: u64,
) -> Result<StreamScan, CoreError> {
    let mut buf_old = vec![0u8; IO_CHUNK];
    let mut buf_new = vec![0u8; IO_CHUNK];
    let mut eol_old = EolCounter::default();
    let mut eol_new = EolCounter::default();
    let mut eol_prefix = EolCounter::default();
    let mut prefix: Option<u64> = None;
    let mut offset = 0u64;
    let mut last_old = None;
    let mut last_new = None;
    let mut bytes_read = 0u64;

    loop {
        let n_old = read_chunk(old, &mut buf_old)?;
        let n_new = read_chunk(new, &mut buf_new)?;
        if n_old == 0 && n_new == 0 {
            break;
        }
        bytes_read += n_old as u64 + n_new as u64;
        if n_old > 0 {
            last_old = Some(buf_old[n_old - 1]);
            eol_old.push(&buf_old[..n_old]);
        }
        if n_new > 0 {
            last_new = Some(buf_new[n_new - 1]);
            eol_new.push(&buf_new[..n_new]);
        }
        if prefix.is_none() {
            let common = n_old.min(n_new);
            let diff = (0..common).find(|&i| buf_old[i] != buf_new[i]);
            match diff {
                Some(i) => {
                    prefix = Some(offset + i as u64);
                    eol_prefix.push(&buf_old[..i]);
                    eol_prefix.finish();
                }
                None => {
                    eol_prefix.push(&buf_old[..common]);
                    if n_old != n_new {
                        // 一边在这一块结束：较短的长度就是公共前缀。
                        prefix = Some(offset + common as u64);
                        eol_prefix.finish();
                    }
                }
            }
        }
        offset += n_old as u64;
    }
    eol_old.finish();
    eol_new.finish();
    eol_prefix.finish();

    let prefix = prefix.unwrap_or(old_len.min(new_len));
    let identical = old_len == new_len && prefix == old_len;
    Ok(StreamScan {
        prefix,
        identical,
        prefix_lines: eol_prefix.eols,
        old_lines: total_lines(eol_old.eols, old_len, last_old),
        new_lines: total_lines(eol_new.eols, new_len, last_new),
        bytes_read,
    })
}

fn read_chunk(file: &mut File, buf: &mut [u8]) -> Result<usize, CoreError> {
    let mut done = 0;
    while done < buf.len() {
        match file.read(&mut buf[done..]) {
            Ok(0) => break,
            Ok(n) => done += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(CoreError::Io { path: None, source: e }),
        }
    }
    Ok(done)
}

fn read_exact_at(file: &mut File, offset: u64, buf: &mut [u8]) -> Result<(), CoreError> {
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| CoreError::Io { path: None, source: e })?;
    file.read_exact(buf)
        .map_err(|e| CoreError::Io { path: None, source: e })
}

// ── 后缀与行边界 ───────────────────────────────────────────────────────────

fn common_suffix(
    old: &mut File,
    new: &mut File,
    old_len: u64,
    new_len: u64,
    prefix: u64,
) -> Result<(u64, u64), CoreError> {
    let max = (old_len - prefix).min(new_len - prefix);
    let mut matched = 0u64;
    let mut bytes_read = 0u64;
    let mut buf_old = vec![0u8; IO_CHUNK];
    let mut buf_new = vec![0u8; IO_CHUNK];
    while matched < max {
        let want = (max - matched).min(IO_CHUNK as u64) as usize;
        let off_old = old_len - matched - want as u64;
        let off_new = new_len - matched - want as u64;
        read_exact_at(old, off_old, &mut buf_old[..want])?;
        read_exact_at(new, off_new, &mut buf_new[..want])?;
        bytes_read += (want as u64) * 2;
        let mut i = want;
        while i > 0 {
            if buf_old[i - 1] != buf_new[i - 1] {
                return Ok((matched + (want - i) as u64, bytes_read));
            }
            i -= 1;
        }
        matched += want as u64;
    }
    Ok((matched, bytes_read))
}

fn len_after_suffix(len: u64, suffix: u64) -> u64 {
    len.saturating_sub(suffix)
}

/// 找出 `offset` 所在行的**行首**（`offset == 0` 或找不到更早的行边界时返回 0）。
fn align_line_start(file: &mut File, offset: u64) -> Result<u64, CoreError> {
    if offset == 0 {
        return Ok(0);
    }
    let want = ALIGN_WINDOW.min(offset);
    let mut buf = vec![0u8; want as usize];
    read_exact_at(file, offset - want, &mut buf)?;
    let mut i = buf.len();
    while i > 0 {
        i -= 1;
        if buf[i] == b'\n' || buf[i] == b'\r' {
            let mut start = offset - want + i as u64 + 1;
            // 窗口最后一个字节是 CR、而它的 LF 在窗口外：行首是 LF 之后。
            if buf[i] == b'\r' && i + 1 == buf.len() {
                let mut one = [0u8; 1];
                if read_exact_at(file, offset, &mut one).is_ok() && one[0] == b'\n' {
                    start = offset + 1;
                }
            }
            return Ok(start);
        }
    }
    Ok(0)
}

/// 找出 `offset` 所在行的**行尾之后**（含 CRLF；找不到行尾时返回 `len`）。
fn align_line_end(file: &mut File, offset: u64, len: u64) -> Result<u64, CoreError> {
    if offset >= len {
        return Ok(len);
    }
    let want = ALIGN_WINDOW.min(len - offset);
    let mut buf = vec![0u8; want as usize];
    read_exact_at(file, offset, &mut buf)?;
    let mut i = 0usize;
    while i < buf.len() {
        match buf[i] {
            b'\n' => return Ok(offset + i as u64 + 1),
            b'\r' => {
                if i + 1 < buf.len() {
                    if buf[i + 1] == b'\n' {
                        return Ok(offset + i as u64 + 2);
                    }
                    return Ok(offset + i as u64 + 1);
                }
                // CR 在窗口最后一个字节：再看一个字节。
                let mut one = [0u8; 1];
                let extra = read_exact_at(file, offset + i as u64 + 1, &mut one);
                if extra.is_ok() && one[0] == b'\n' {
                    return Ok(offset + i as u64 + 2);
                }
                return Ok(offset + i as u64 + 1);
            }
            _ => i += 1,
        }
    }
    Ok(len)
}

/// 从行边界 `offset` 向前扩展 `lines` 行，返回 `(新起点, 跨过的行数)`。
///
/// 每次只前移**一行**（[`previous_line_start`]），窗口里凑不够就带上已经找到的
/// 那几行。这样「文件开头只有 1 行上下文」与「中间有 3 行」都是正确的部分结果，
/// 而不是一刀切地返回原位置。
fn extend_start_lines(file: &mut File, offset: u64, lines: usize) -> Result<(u64, u64), CoreError> {
    let mut start = offset;
    let mut count = 0u64;
    while count < lines as u64 {
        match previous_line_start(file, start)? {
            Some(prev) => {
                start = prev;
                count += 1;
            }
            None => break,
        }
    }
    Ok((start, count))
}

/// `offset` 前面那一条行的行首（找不到时 `None`）。
///
/// 行边界 `offset` 前面的那条 EOL 属于**当前行**，所以要找的是它前面的那条 EOL；
/// 找到之后，行首是那条 EOL 之后。窗口里没有更早的 EOL 且已到文件开头时，行首是 0。
fn previous_line_start(file: &mut File, offset: u64) -> Result<Option<u64>, CoreError> {
    if offset == 0 {
        return Ok(None);
    }
    let want = CONTEXT_BYTES.min(offset);
    let mut buf = vec![0u8; want as usize];
    read_exact_at(file, offset - want, &mut buf)?;
    let mut seen = 0usize;
    let mut i = buf.len();
    while i > 0 {
        i -= 1;
        if buf[i] == b'\n' || buf[i] == b'\r' {
            // CRLF：反向扫描时 LF 后面的 CR 是同一条行尾，跳过 CR。
            if buf[i] == b'\n' && i > 0 && buf[i - 1] == b'\r' {
                i -= 1;
            }
            seen += 1;
            if seen == 2 {
                return Ok(Some(offset - want + i as u64 + 1));
            }
        }
    }
    if offset - want == 0 {
        Ok(Some(0))
    } else {
        Ok(None)
    }
}

/// 从行边界 `offset` 向后扩展 `lines` 行，返回新终点（仍是行边界）。
fn extend_end_lines(
    file: &mut File,
    offset: u64,
    len: u64,
    lines: usize,
) -> Result<u64, CoreError> {
    if lines == 0 || offset >= len {
        return Ok(offset);
    }
    let want = CONTEXT_BYTES.min(len - offset);
    let mut buf = vec![0u8; want as usize];
    read_exact_at(file, offset, &mut buf)?;
    let mut count = 0u64;
    let mut i = 0usize;
    while i < buf.len() {
        match buf[i] {
            b'\n' => {
                count += 1;
                i += 1;
            }
            b'\r' => {
                if i + 1 < buf.len() && buf[i + 1] == b'\n' {
                    i += 2;
                } else {
                    i += 1;
                }
                count += 1;
            }
            _ => i += 1,
        }
        if count >= lines as u64 {
            return Ok(offset + i as u64);
        }
    }
    // 窗口读到了文件尾：把剩下的行都带上；否则不冒险停在非行边界。
    if want == len - offset {
        Ok(len)
    } else {
        Ok(offset)
    }
}

// ── 行表 ───────────────────────────────────────────────────────────────────

struct Table {
    /// 这个表属于哪个文件（读 hunk 正文时用）。
    path: PathBuf,
    /// 第一行的行号（0 基）。
    start_line: u64,
    /// 每行的行首绝对偏移。
    offsets: Vec<u64>,
    /// 每行的内容哈希（行尾风格不参与）。
    hashes: Vec<u64>,
    /// 表覆盖的字节区间 `[start, end)`；`end` 是行边界。
    end: u64,
    /// 最后一行是否没有行尾（只有 `end == 文件长度` 时才可能）。
    last_no_newline: bool,
    /// `[start, end)` 里一共有多少行（即使超过上界也如实数）。
    line_count: u64,
    /// 行数是否超过 `max_lines`（超过时不存表）。
    too_many: bool,
    bytes_read: u64,
}

impl Table {
    fn bytes(&self) -> usize {
        (self.hashes.len() + self.offsets.len()) * std::mem::size_of::<u64>()
    }
}

fn build_table(
    path: &Path,
    start: u64,
    end: u64,
    start_line: u64,
    file_len: u64,
    max_lines: u64,
) -> Result<Table, CoreError> {
    let mut file = open(path)?;
    file.seek(SeekFrom::Start(start))
        .map_err(|e| io_err(path, e))?;
    let mut table = Table {
        path: path.to_path_buf(),
        start_line,
        offsets: Vec::new(),
        hashes: Vec::new(),
        end,
        last_no_newline: false,
        line_count: 0,
        too_many: false,
        bytes_read: 0,
    };
    if start >= end {
        return Ok(table);
    }

    let mut buf = vec![0u8; IO_CHUNK];
    let mut remaining = end - start;
    let mut chunk_start = start;
    let mut line_start = start;
    let mut hash = FNV_OFFSET;
    let mut pending_cr = false;

    while remaining > 0 {
        let want = (remaining.min(IO_CHUNK as u64)) as usize;
        file.read_exact(&mut buf[..want]).map_err(|e| io_err(path, e))?;
        table.bytes_read += want as u64;
        let mut i = 0usize;

        if pending_cr {
            if buf[0] == b'\n' {
                finalize_line(&mut table, line_start, hash, false, max_lines);
                line_start = chunk_start + 1;
                hash = FNV_OFFSET;
                i = 1;
            } else {
                finalize_line(&mut table, line_start, hash, false, max_lines);
                line_start = chunk_start;
                hash = FNV_OFFSET;
            }
            pending_cr = false;
        }

        while i < want {
            let Some(p) = memchr::memchr2(b'\r', b'\n', &buf[i..want]) else {
                break;
            };
            let at = i + p;
            hash = fnv_update(hash, &buf[i..at]);
            if buf[at] == b'\n' {
                finalize_line(&mut table, line_start, hash, false, max_lines);
                line_start = chunk_start + at as u64 + 1;
                hash = FNV_OFFSET;
                i = at + 1;
            } else if at + 1 < want {
                if buf[at + 1] == b'\n' {
                    finalize_line(&mut table, line_start, hash, false, max_lines);
                    line_start = chunk_start + at as u64 + 2;
                    hash = FNV_OFFSET;
                    i = at + 2;
                } else {
                    finalize_line(&mut table, line_start, hash, false, max_lines);
                    line_start = chunk_start + at as u64 + 1;
                    hash = FNV_OFFSET;
                    i = at + 1;
                }
            } else {
                // CR 在本块最后：等下一块判断它是不是 CRLF。
                pending_cr = true;
                i = want;
            }
        }
        if i < want {
            hash = fnv_update(hash, &buf[i..want]);
        }
        chunk_start += want as u64;
        remaining -= want as u64;
    }

    if pending_cr {
        finalize_line(&mut table, line_start, hash, false, max_lines);
    } else if line_start < end {
        // 只有文件末尾才会留下「没有行尾的最后一行」。
        let no_newline = end == file_len && line_start < end;
        finalize_line(&mut table, line_start, hash, no_newline, max_lines);
        if no_newline {
            table.last_no_newline = true;
        }
    }
    Ok(table)
}

fn fnv_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

fn finalize_line(table: &mut Table, start: u64, hash: u64, no_newline: bool, max_lines: u64) {
    table.line_count += 1;
    if table.line_count > max_lines {
        table.too_many = true;
        return;
    }
    let mixed = if no_newline {
        hash ^ NO_NEWLINE_MIX
    } else {
        hash
    };
    table.hashes.push(mixed);
    table.offsets.push(start);
}

// ── 前瞻贪心对齐 ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Edit {
    /// 旧文件里的起始行下标（0 基，相对表）。
    a: usize,
    /// 删掉多少行。
    del: usize,
    /// 新文件里的起始行下标。
    b: usize,
    /// 插入多少行。
    ins: usize,
}

/// Myers `O(ND)` 差分（带 `O(D²)` 回溯表）：只用于小中间段。
///
/// # 为什么需要它（一个实测过的形状）
///
/// `s1g.bin` 的每一行都长得差不多。只改中间一字节时，前瞻贪心会在
/// `find_b` 里命中 547 行之后的一个同文行（代价 1），于是把一处替换拆成
/// 「插入 1 行 + 547 行后删除 1 行」两个 hunk。Myers 在同样的输入上给出
/// 1 行替换 —— 因为它在**编辑距离**上最小，而不是「谁先跳得少」。
///
/// # 上界
///
/// `n + m ≤` [`MYERS_MAX_LINES`] 且 `D ≤` [`MYERS_MAX_D`]；任一超出返回 `None`，
/// 由调用方回退到 [`greedy_edits`]。回溯表是 `D² / 2` 个 `isize`（D=1024 时 8 MB）。
fn myers_edits(a: &[u64], b: &[u64]) -> Option<Vec<Edit>> {
    let n = a.len() as isize;
    let m = b.len() as isize;
    let max = n + m;
    if max == 0 {
        return Some(Vec::new());
    }
    let offset = max + 1;
    let mut v = vec![0isize; (2 * max + 3) as usize];
    let mut trace: Vec<Vec<isize>> = Vec::new();
    let d_max = (MYERS_MAX_D as isize).min(max);
    for d in 0..=d_max {
        // 先快照「处理 d 之前」的 V（回溯要用它）。
        trace.push(v[(offset - d) as usize..=(offset + d) as usize].to_vec());
        let mut k = -d;
        while k <= d {
            let x = if k == -d || (k != d && v[(offset + k - 1) as usize] < v[(offset + k + 1) as usize]) {
                v[(offset + k + 1) as usize]
            } else {
                v[(offset + k - 1) as usize] + 1
            };
            let mut x = x;
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[(offset + k) as usize] = x;
            if x >= n && y >= m {
                return Some(backtrack_myers(&trace, d as usize, n, m));
            }
            k += 2;
        }
    }
    None
}

/// 从终点 `(n, m)` 沿 `trace` 反推编辑序列。
///
/// `trace[d]` 是**处理第 d 步之前**的 V 快照（主循环在 `for d` 的顶部推入）。
fn backtrack_myers(trace: &[Vec<isize>], final_d: usize, n: isize, m: isize) -> Vec<Edit> {
    let mut x = n;
    let mut y = m;
    let mut rev = Vec::new();
    for d in (1..=final_d).rev() {
        let band = &trace[d];
        let di = d as isize;
        let get = |k: isize| band[(k + di) as usize];
        let k = x - y;
        let prev_k = if k == -di || (k != di && get(k - 1) < get(k + 1)) {
            k + 1
        } else {
            k - 1
        };
        let prev_x = get(prev_k);
        let prev_y = prev_x - prev_k;
        // 先吃掉这一步末尾的蛇（相同的行，不产生编辑）。
        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
        }
        if x == prev_x {
            // 插入：新文件的第 y-1 行。
            rev.push(Edit {
                a: x as usize,
                del: 0,
                b: (y - 1) as usize,
                ins: 1,
            });
            y -= 1;
        } else {
            // 删除：旧文件的第 x-1 行。
            rev.push(Edit {
                a: (x - 1) as usize,
                del: 1,
                b: y as usize,
                ins: 0,
            });
            x -= 1;
        }
    }
    rev.reverse();
    let mut out = Vec::new();
    for e in rev {
        push_edit(&mut out, e);
    }
    out
}

/// 前瞻贪心（大中间段）：`O(W)` 额外空间，按「跳过量」选编辑。
fn greedy_edits(a: &[u64], b: &[u64], lookahead: usize) -> Vec<Edit> {
    let w = lookahead.max(1);
    let mut out = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < a.len() && j < b.len() {
        if a[i] == b[j] {
            i += 1;
            j += 1;
            continue;
        }
        // 在四种候选里挑**代价最小**的那一个：
        //
        // | 候选 | 代价 | 形状 |
        // |---|---|---|
        // | 对角（a[i+d] == b[j+d]）| 2d | 等长替换 |
        // | 删除（a[i+da] == b[j]）| da | 旧文件多几行 |
        // | 插入（b[j+db] == a[i]）| db | 新文件多几行 |
        // | 最近匹配对 | da+db | 不等长替换 |
        //
        // 只按「哪个方向先找到」选是不够的：`s1g.bin` 这种**大量重复行**的
        // 文件里，改动一行的下一行就能对齐（代价 2），而 `find_b` 会命中 547 行
        // 之后一个同文行（代价 547）—— 实测会产出「插入 1 行 + 547 行后删除 1 行」
        // 两个 hunk。代价比较把这一格钉死。
        let mut best: Option<(usize, usize, usize)> = None; // (score, da, db)
        let consider = |score: usize, da: usize, db: usize, best: &mut Option<(usize, usize, usize)>| {
            if best.is_none_or(|(s, _, _)| score < s) {
                *best = Some((score, da, db));
            }
        };
        // ① 对角：等长替换。找到第一条对齐的行就够（更远的 d 代价一定更大）。
        for d in 1..w {
            if i + d < a.len() && j + d < b.len() && a[i + d] == b[j + d] {
                consider(2 * d, d, d, &mut best);
                break;
            }
        }
        // ② 删除：B 的当前行在 A 的后面出现。
        if let Some(k) = (i + 1..(i + w).min(a.len())).find(|&k| a[k] == b[j]) {
            consider(k - i, k - i, 0, &mut best);
        }
        // ③ 插入：A 的当前行在 B 的后面出现。
        if let Some(k) = (j + 1..(j + w).min(b.len())).find(|&k| b[k] == a[i]) {
            consider(k - j, 0, k - j, &mut best);
        }
        // ④ 不等长替换：窗口里最近的一对匹配行（只在窗口半径内找，避免 W² 失控）。
        if best.is_none() {
            if let Some((da, db)) = nearest_pair(a, b, i, j, w) {
                consider(da + db, da, db, &mut best);
            }
        }
        if let Some((_, da, db)) = best {
            push_edit(
                &mut out,
                Edit {
                    a: i,
                    del: da,
                    b: j,
                    ins: db,
                },
            );
            i += da;
            j += db;
            continue;
        }
        // 窗口里一对匹配都没有：整窗替换（这是有意的降级，不是漏判）。
        let del = w.min(a.len() - i);
        let ins = w.min(b.len() - j);
        push_edit(&mut out, Edit { a: i, del, b: j, ins });
        i += del;
        j += ins;
    }
    if i < a.len() || j < b.len() {
        push_edit(
            &mut out,
            Edit {
                a: i,
                del: a.len() - i,
                b: j,
                ins: b.len() - j,
            },
        );
    }
    out
}

fn push_edit(out: &mut Vec<Edit>, edit: Edit) {
    if edit.del == 0 && edit.ins == 0 {
        return;
    }
    if let Some(last) = out.last_mut() {
        // 相邻的删除 / 插入合并成一个替换：否则 hunk 会碎成一堆 `-` + `+` 小块。
        if last.a + last.del == edit.a && last.b + last.ins == edit.b {
            last.del += edit.del;
            last.ins += edit.ins;
            return;
        }
    }
    out.push(edit);
}

/// 在 `(i..i+w) × (j..j+w)` 里找一对最近的相同行，返回 `(da, db)`。
///
/// 打分是 `da + db`（总跳过量），平手时取先遇到的（外层 `da` 从小到大）。
/// 只在两个方向搜索都失败时调用，所以最坏 `W²` 不在热路径上。
fn nearest_pair(a: &[u64], b: &[u64], i: usize, j: usize, w: usize) -> Option<(usize, usize)> {
    let a_end = (i + w).min(a.len());
    let b_end = (j + w).min(b.len());
    let mut best: Option<(usize, usize, usize)> = None;
    for da in 0..a_end - i {
        for db in 0..b_end - j {
            if a[i + da] != b[j + db] {
                continue;
            }
            let score = da + db;
            if best.is_none_or(|(s, _, _)| score < s) {
                best = Some((score, da, db));
                if score == 1 {
                    return Some((da, db));
                }
            }
        }
    }
    best.map(|(_, da, db)| (da, db))
}

// ── hunk 组装 ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Context(usize),
    Edit { del: usize, ins: usize },
}

struct HunkBuild {
    a_start: usize,
    b_start: usize,
    ops: Vec<Op>,
}

struct HunkBuilder<'a> {
    a: &'a Table,
    b: &'a Table,
    context: usize,
    max_lines: usize,
    max_bytes: usize,
    hunks: Vec<Hunk>,
    used_lines: usize,
    used_bytes: usize,
    truncated: bool,
    omitted_hunks: u64,
}

impl<'a> HunkBuilder<'a> {
    fn new(
        a: &'a Table,
        b: &'a Table,
        context: usize,
        max_lines: usize,
        max_bytes: usize,
    ) -> Self {
        Self {
            a,
            b,
            context,
            max_lines,
            max_bytes,
            hunks: Vec::new(),
            used_lines: 0,
            used_bytes: 0,
            truncated: false,
            omitted_hunks: 0,
        }
    }

    fn run(&mut self, edits: &[Edit]) -> Result<(), CoreError> {
        let mut current: Option<HunkBuild> = None;
        let (mut a_pos, mut b_pos) = (0usize, 0usize);
        for edit in edits {
            let gap = edit.a.saturating_sub(a_pos);
            if let Some(cur) = current.as_mut() {
                if gap <= self.context * 2 {
                    if gap > 0 {
                        cur.ops.push(Op::Context(gap));
                    }
                    cur.ops.push(Op::Edit {
                        del: edit.del,
                        ins: edit.ins,
                    });
                    a_pos = edit.a + edit.del;
                    b_pos = edit.b + edit.ins;
                    continue;
                }
                // 离得够远：关掉当前 hunk（带尾部上下文），另起一个。
                let trail = self
                    .context
                    .min(self.a.offsets.len().saturating_sub(a_pos))
                    .min(self.b.offsets.len().saturating_sub(b_pos));
                if trail > 0 {
                    cur.ops.push(Op::Context(trail));
                }
                if let Some(cur) = current.take() {
                    self.finish(cur)?;
                }
            }
            let lead = gap.min(self.context);
            let mut cur = HunkBuild {
                a_start: edit.a - lead,
                b_start: edit.b - lead,
                ops: Vec::new(),
            };
            if lead > 0 {
                cur.ops.push(Op::Context(lead));
            }
            cur.ops.push(Op::Edit {
                del: edit.del,
                ins: edit.ins,
            });
            a_pos = edit.a + edit.del;
            b_pos = edit.b + edit.ins;
            current = Some(cur);
        }
        if let Some(mut cur) = current.take() {
            let trail = self
                .context
                .min(self.a.offsets.len().saturating_sub(a_pos))
                .min(self.b.offsets.len().saturating_sub(b_pos));
            if trail > 0 {
                cur.ops.push(Op::Context(trail));
            }
            self.finish(cur)?;
        }
        Ok(())
    }

    fn finish(&mut self, build: HunkBuild) -> Result<(), CoreError> {
        let a_count: usize = build
            .ops
            .iter()
            .map(|op| match op {
                Op::Context(n) => *n,
                Op::Edit { del, .. } => *del,
            })
            .sum();
        let b_count: usize = build
            .ops
            .iter()
            .map(|op| match op {
                Op::Context(n) => *n,
                Op::Edit { ins, .. } => *ins,
            })
            .sum();
        if a_count == 0 && b_count == 0 {
            return Ok(());
        }
        let a_end = build.a_start + a_count;
        let b_end = build.b_start + b_count;
        if a_end > self.a.offsets.len() || b_end > self.b.offsets.len() {
            // 编辑序列与行表对不上是**内部错误**，不是「这一帧没有内容」。
            // 静默跳过会让调用方拿到一份少了一个 hunk 的 diff（而它看起来一样）。
            return Err(CoreError::unsupported(
                "diff：编辑序列与行表不一致（内部错误）",
            ));
        }
        let text_bytes = self.a.byte_len(build.a_start, a_count) + self.b.byte_len(build.b_start, b_count);
        let context_count: usize = build
            .ops
            .iter()
            .map(|op| match op {
                Op::Context(n) => *n,
                Op::Edit { .. } => 0,
            })
            .sum();
        let output_lines = a_count + b_count - context_count;
        if self.used_lines + output_lines > self.max_lines
            || self.used_bytes + text_bytes > self.max_bytes
        {
            self.truncated = true;
            self.omitted_hunks += 1;
            return Ok(());
        }
        let a_lines = self.a.read_lines(build.a_start, a_count)?;
        let b_lines = self.b.read_lines(build.b_start, b_count)?;
        let mut lines = Vec::with_capacity(a_count + b_count);
        let (mut ai, mut bi) = (0usize, 0usize);
        for op in &build.ops {
            match *op {
                Op::Context(n) => {
                    for k in 0..n {
                        let line = &a_lines[ai + k];
                        lines.push(DiffLine {
                            kind: LineKind::Context,
                            text: line.text.clone(),
                            no_newline: line.no_newline,
                        });
                    }
                    ai += n;
                    bi += n;
                }
                Op::Edit { del, ins } => {
                    for k in 0..del {
                        let line = &a_lines[ai + k];
                        lines.push(DiffLine {
                            kind: LineKind::Delete,
                            text: line.text.clone(),
                            no_newline: line.no_newline,
                        });
                    }
                    ai += del;
                    for k in 0..ins {
                        let line = &b_lines[bi + k];
                        lines.push(DiffLine {
                            kind: LineKind::Insert,
                            text: line.text.clone(),
                            no_newline: line.no_newline,
                        });
                    }
                    bi += ins;
                }
            }
        }
        let old_len = a_count as u64;
        let new_len = b_count as u64;
        let old_start = if old_len == 0 {
            self.a.start_line + build.a_start as u64
        } else {
            self.a.start_line + build.a_start as u64 + 1
        };
        let new_start = if new_len == 0 {
            self.b.start_line + build.b_start as u64
        } else {
            self.b.start_line + build.b_start as u64 + 1
        };
        self.used_lines += output_lines;
        self.used_bytes += text_bytes + output_lines * 2;
        self.hunks.push(Hunk {
            old_start,
            old_len,
            new_start,
            new_len,
            lines,
        });
        Ok(())
    }
}

struct LineSlice {
    text: Vec<u8>,
    no_newline: bool,
}

/// 去掉行尾（LF / CRLF / CR），返回 `(正文, 是否有行尾)`。
fn strip_eol(raw: &[u8]) -> (&[u8], bool) {
    if let Some(rest) = raw.strip_suffix(b"\r\n") {
        (rest, true)
    } else if let Some(rest) = raw.strip_suffix(b"\n") {
        (rest, true)
    } else if let Some(rest) = raw.strip_suffix(b"\r") {
        (rest, true)
    } else {
        (raw, false)
    }
}

impl Table {
    fn line_end(&self, idx: usize) -> u64 {
        if idx + 1 < self.offsets.len() {
            self.offsets[idx + 1]
        } else {
            self.end
        }
    }

    fn byte_len(&self, from: usize, count: usize) -> usize {
        if count == 0 {
            return 0;
        }
        let start = self.offsets[from];
        let end = self.line_end(from + count - 1);
        end.saturating_sub(start) as usize
    }

    fn read_lines(&self, from: usize, count: usize) -> Result<Vec<LineSlice>, CoreError> {
        if count == 0 {
            return Ok(Vec::new());
        }
        let byte_start = self.offsets[from];
        let byte_end = self.line_end(from + count - 1);
        let mut buf = vec![0u8; byte_end.saturating_sub(byte_start) as usize];
        if !buf.is_empty() {
            let mut file = File::open(&self.path)?;
            read_exact_at(&mut file, byte_start, &mut buf)?;
        }
        let mut out = Vec::with_capacity(count);
        for idx in from..from + count {
            let s = (self.offsets[idx] - byte_start) as usize;
            let e = (self.line_end(idx) - byte_start) as usize;
            let raw = &buf[s..e.min(buf.len())];
            let (text, has_eol) = strip_eol(raw);
            out.push(LineSlice {
                text: text.to_vec(),
                no_newline: !has_eol && self.last_no_newline && idx + 1 == self.offsets.len(),
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests;
