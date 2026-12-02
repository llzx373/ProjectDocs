//! **ROADMAP 切片 B：跨文件替换**（B1 清单 / B2 diff 预览 / B3 逐文件应用 / B4 失败清单）。
//!
//! # 一句话
//!
//! 把「把某个名字从 A 改成 B」变成**可预览、可取消、可解释**的批量操作：先扫出一份
//! 「将修改 N 个文件 / M 处」的清单，再生成每个文件的真 hunk（与 `--diff` 共用
//! [`Hunk`](projectdocs_core::Hunk) / [`DiffLine`](projectdocs_core::DiffLine)），
//! 用户确认之后才**逐个文件**原子替换，最后给出成功 / 失败 / 未尝试三张清单。
//!
//! 本模块**零 Win32、零 `HWND`、零 `Document`**：它只认一条字节流 + 一个文件系统
//! trait。于是「预览不写工作区」「取消后已写文件完整」「外部改动不覆盖」「编码/EOL
//! 保持」这四条验收都能在 `cargo test` 里钉住，而不必开窗口去点。
//!
//! # 它为什么不是「项目搜索 + `replace_hits`」直接拼起来
//!
//! | 差一点 | 项目搜索 | 跨文件替换 |
//! |---|---|---|
//! | 匹配跑在哪 | **原始文件字节** | **解码后的 UTF-8 文本**（否则 GB18030/UTF-16 文件里的中文「能搜到、替换不到」） |
//! | 单文件上界 | 1 MiB，读满就算截断（后面还有内容不看） | **必须整份读完**才能改写；超限就**跳过并说明**，绝不拿半份内容去重写 |
//! | 写盘 | 从不写 | 逐文件「临时文件 + `FlushFileBuffers` + `ReplaceFileW`」 |
//! | 结果 | 命中列表 | 每个文件一份 diff + 一份逐文件结果 |
//!
//! 所以扫描循环必须自己写（而不是复用 [`projectdocs_core::scan_files`]），但
//! **遍历、`.gitignore`、包含/排除、`Pattern` 的匹配判据、替换展开**全部复用既有实现：
//!
//! ```text
//! traverse::walk（.gitignore + 黑名单 + 浅层优先）
//!         │  rel 清单
//!         ▼
//! 逐个文件：ReplaceFs::read（有界）→ 编码识别/解码 → 往返校验
//!         → core::search::find_hits_in_bytes   ← 与编辑器同一条匹配判据
//!         → core::search::replace_in_bytes     ← 与预览/执行同一条展开规则
//!         → core::diff::diff_lines             ← 与 --diff 同一套 Hunk/DiffLine
//!         ▼
//!   Plan { 清单 + 每个文件的指纹 / 编码 / EOL / hunk / 输出哈希 }
//!         │
//!         ├─ preview_bytes(plan)  ← 纯函数：只把清单与 hunk 拼成 bytes（不写工作区）
//!         └─ apply(plan, …)       ← 逐文件：重核对指纹 → 重算 → 原子替换
//! ```
//!
//! # 三条写死的语义（产品文案必须与它们一致）
//!
//! 1. **没有跨文件事务**。每个文件是一次独立的全量重写 + 原子替换。取消发生在第
//!    k 个文件之后时，前 k 个文件已经是**完整的新内容**，第 k+1 个起**一个字节
//!    都没动**。没有「全部成功或全部回滚」这回事，界面与报告里也不写。
//! 2. **预览之后文件变了就不写**。每个文件在扫描时记下 [`Fingerprint`]（长度 +
//!    mtime 纳秒 + 文件身份）与输出哈希；应用前重新 `metadata` + 重新读，任何一项
//!    对不上就跳过并说明原因 —— 宁可少改一个文件，也不盖掉别人刚写进去的内容。
//! 3. **编码与 EOL 按文件各自保持**。解码（原编码 → UTF-8）之后替换，再编码回
//!    **同一种编码**；EOL 连碰都不碰（替换串里没有换行时，原文的 CRLF 原样保留）。
//!    写之前还会做一次「原样往返」校验：`encode(decode(raw)) == raw`，不成立就
//!    跳过该文件（说明「编码往返不一致」），而不是悄悄把它「统一」成 UTF-8。
//!
//! # 上界（撞界必须如实说，不能假装完整）
//!
//! | 上界 | 默认 | 撞到之后 |
//! |---|---|---|
//! | 单文件字节 | 4 MiB | 跳过这个文件，记「超过单文件替换上限」 |
//! | 扫描文件数 / 字节数 | 2000 个 / 64 MiB | 停止扫描，`truncated` 说明原因，清单标「已截断」 |
//! | 清单文件数 / 命中数 | 100 个 / 10000 处 | 停止扫描，同上 |
//! | 清单输入字节 | 16 MiB | 停止扫描，同上（hunk / 哈希的内存上界） |
//! | 跳过清单条数 | 50 条 | 只列前 50 条，余下写「…还有 N 个」 |
//!
//! # 红法（每条验收都能造红）
//!
//! | 验收 | 测试 | 把哪一行改坏会让它红 |
//! |---|---|---|
//! | 预览阶段不写工作区 | [`tests::plan_counts_files_and_hits_and_writes_nothing`] + [`tests::encoding_and_eol_are_preserved_per_file`] | 在 `scan` / `preview_bytes` 里调一次 `fs.write_atomic` |
//! | 取消后已写完整、未写原样 | [`tests::cancel_mid_apply_leaves_written_files_complete`] | 让 `apply` 在取消后继续写下一个文件 |
//! | 外部改动不覆盖 | [`tests::apply_skips_a_file_changed_after_the_preview`] | 删掉 `apply` 里的 `fingerprint != plan.fingerprint` 或输出哈希比对 |
//! | 编码 / EOL 各自保持 | [`tests::encoding_and_eol_are_preserved_per_file`] | 把编码/解码改成「一律 UTF-8」 |
//! | N 文件 / M 处与清单一致 | [`tests::plan_numbers_match_the_preview_list_and_the_apply_report`] | 在 `preview_bytes` 里少写/多写一条清单 |
//! | 失败不写一半 | [`tests::a_write_failure_leaves_the_target_byte_identical_and_never_claims_halfway`] | 用 `std::fs::write` 直接覆盖目标 |

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use projectdocs_core::diff::{diff_lines, split_lines, DiffScope, FileDiff};
use projectdocs_core::search::{find_hits_in_bytes, replace_in_bytes, Pattern, SearchOptions};
use projectdocs_text::encoding::{self, Encoding, LineDecoder};
use projectdocs_text::transcode::{Target, Converter};
use projectdocs_text::Eol;

use crate::path_filters::PathFilters;
use crate::reload::Fingerprint;

/// 单个文件参与替换的字节上界（整份内容必须在内存里才能重写）。
///
/// 4 MiB 的取法：本项目自己的 `app.rs` 约 425 KB、一个典型的中型源文件 50–200 KB；
/// 4 MiB 覆盖到「仓库里几乎所有的源码 / 文档」。更大的文件不是不能改，而是**不该
/// 用一个把整份内容读进内存的批量工具**去改 —— 它会跳过并说明原因，用户仍可以在
/// 编辑器里单文件替换。
pub const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;

/// 一次扫描最多读多少个文件 / 多少字节（总预算）。
pub const MAX_SCAN_FILES: u64 = 2000;
/// 见 [`MAX_SCAN_FILES`]。
pub const MAX_SCAN_BYTES: u64 = 64 * 1024 * 1024;

/// 一份清单最多包含多少个文件 / 多少处命中。
pub const MAX_PLAN_FILES: usize = 100;
/// 见 [`MAX_PLAN_FILES`]。
pub const MAX_PLAN_HITS: u64 = 10_000;

/// 一份清单最多覆盖多少**输入字节**（hunk 与哈希的内存上界）。
///
/// diff 的内存与「旧文本 + 新文本」同一量级，所以只限文件数不够：100 个 4 MiB 的
/// 文件可以让清单持有几百 MiB 的 hunk。16 MiB 的输入 ≈ 最多几十 MiB 的 diff/哈希，
/// 与「一次批量替换」的合理内存相符；撞界时只保留前面的文件并标「已截断」。
pub const MAX_PLAN_BYTES: usize = 16 * 1024 * 1024;

/// 跳过清单最多逐条列出多少项（其余只报数量）。
pub const MAX_SKIP_LIST: usize = 50;

/// diff 的上下文行数（与 `--diff` 的默认一致）。
pub const CONTEXT_LINES: usize = 3;

/// 预览正文最多多少字节（超出就只列清单 + 前几个 diff，并如实标截断）。
pub const MAX_PREVIEW_BYTES: usize = 4 * 1024 * 1024;

/// 所有上界都在这里，生产用 [`Limits::default`]，测试可以调小。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// 单文件字节上界。
    pub max_file_bytes: usize,
    /// 扫描文件数上界。
    pub max_scan_files: u64,
    /// 扫描字节数上界。
    pub max_scan_bytes: u64,
    /// 清单文件数上界。
    pub max_plan_files: usize,
    /// 清单命中数上界。
    pub max_plan_hits: u64,
    /// 清单覆盖的输入字节上界。
    pub max_plan_bytes: usize,
    /// 跳过清单逐条列出的上界。
    pub max_skip_list: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_file_bytes: MAX_FILE_BYTES,
            max_scan_files: MAX_SCAN_FILES,
            max_scan_bytes: MAX_SCAN_BYTES,
            max_plan_files: MAX_PLAN_FILES,
            max_plan_hits: MAX_PLAN_HITS,
            max_plan_bytes: MAX_PLAN_BYTES,
            max_skip_list: MAX_SKIP_LIST,
        }
    }
}

/// 一次替换请求（由项目搜索条提供：查询 / 替换串 / 选项 / 包含排除）。
#[derive(Debug, Clone)]
pub struct Request {
    /// 工作区根（遍历、相对路径、写回都以它为准）。
    pub root: PathBuf,
    /// 查找串（UTF-8；正则模式下是模式原文）。
    pub query: String,
    /// 替换串（UTF-8；支持 `$1` / `\u \l \U \L`，与编辑器同一条展开规则）。
    pub replacement: String,
    /// 大小写 / 全词 / 正则。
    pub options: SearchOptions,
    /// 项目搜索的包含 / 排除（相对路径 glob）。
    pub filters: crate::path_filters::PathFilters,
}

/// 一个文件为什么不参与替换（**每一种都要能出现在界面上**）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    /// 单文件超过 [`Limits::max_file_bytes`]。
    TooLarge {
        /// 上界（字节）。
        limit: u64,
        /// 文件大小（字节）。
        size: u64,
    },
    /// 含 NUL（项目搜索同样不扫它）。
    Binary,
    /// 编码无法安全处理（Unknown / 往返不一致 / 替换文本表示不了）。
    Encoding(String),
    /// 读不了（权限 / 刚被删 / 路径错）。
    Read(String),
    /// 文件系统上的只读属性。
    ReadOnly,
    /// 在编辑器里打开且**有未保存改动**（写盘会与用户手里的版本打架）。
    OpenDirty,
    /// 读之前 / 读之后的指纹不同（文件正在被写）。
    ChangedWhileReading,
    /// 预览之后文件的指纹变了（别人改过）。
    ChangedSincePreview,
    /// 应用时重新算出来的内容与预览不一致（防御性退出，不写）。
    ContentMismatch,
    /// 重算期间用户取消了：这个文件与后面的文件都算「没轮到写入」。
    Cancelled,
    /// 替换后没有可见的行级差异。
    NoVisibleDiff,
    /// 替换后与原文件逐字节相同（无需写入）。
    SameBytes,
    /// 写盘失败（目标保持原样，见 [`Failed::halfway`]）。
    Write(String),
}

impl SkipReason {
    /// 给人看的一句话（状态栏 / 预览 / 报告共用）。
    pub fn text(&self) -> String {
        match self {
            Self::TooLarge { limit, size } => format!(
                "超过单文件替换上限（{limit} 字节，文件 {size} 字节）"
            ),
            Self::Binary => "二进制（含 NUL）".into(),
            Self::Encoding(why) => format!("编码不支持：{why}"),
            Self::Read(why) => format!("读不了：{why}"),
            Self::ReadOnly => "只读文件".into(),
            Self::OpenDirty => "在编辑器里有未保存改动".into(),
            Self::ChangedWhileReading => "读取期间文件被改动".into(),
            Self::ChangedSincePreview => "外部已修改（预览之后文件变了）".into(),
            Self::ContentMismatch => "内容与预览时不一致（不写）".into(),
            Self::Cancelled => "已取消（没轮到写入）".into(),
            Self::NoVisibleDiff => "替换后没有可见的行级差异".into(),
            Self::SameBytes => "替换后内容逐字节相同（无需写入）".into(),
            Self::Write(why) => format!("写入失败：{why}"),
        }
    }
}

/// 一条跳过记录（有名字、有原因）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    /// 工作区相对路径（`/` 分隔）。
    pub rel: String,
    /// 为什么跳过。
    pub reason: SkipReason,
}

/// 一个文件的替换计划（**预览与应用共用**）。
#[derive(Debug, Clone)]
pub struct FilePlan {
    /// 相对路径（`/` 分隔，界面上显示这个）。
    pub rel: String,
    /// 绝对路径（写回用；由根 + 相对路径拼出来）。
    pub abs: PathBuf,
    /// 扫描时的指纹（长度 + mtime 纳秒 + 文件身份），应用前要重新核对。
    pub fingerprint: Fingerprint,
    /// 这个文件的编码（写回时用**同一种**）。
    pub encoding: Encoding,
    /// 这个文件的 EOL（只用于显示；替换不改它）。
    pub eol: Eol,
    /// 命中处数。
    pub hits: u64,
    /// 替换后的字节数。
    pub output_len: u64,
    /// 替换后字节的校验和（FNV-1a 64；应用前重算，防止预览/执行不一致）。
    pub output_hash: u64,
    /// 真 hunk（与 `--diff` 共用 [`Hunk`](projectdocs_core::Hunk) / `DiffLine`）。
    pub diff: FileDiff,
}

/// 一次扫描的产物 = B1 的清单 + B2 的 diff 素材。**它只是内存里的一份值**。
#[derive(Debug, Clone)]
pub struct Plan {
    /// 这次计划属于哪个根 / 哪个查询（应用前要能核对「还是不是同一件事」）。
    pub root: PathBuf,
    /// 查询串（原样）。
    pub query: String,
    /// 替换串（原样）。
    pub replacement: String,
    /// 搜索选项。
    pub options: SearchOptions,
    /// 路径过滤（包含 / 排除）。应用前要核对「还是不是同一件事」。
    pub filters: PathFilters,
    /// 将被修改的文件（按发现顺序，浅层优先）。
    pub files: Vec<FilePlan>,
    /// 有名有姓的跳过（最多 [`Limits::max_skip_list`] 条）。
    pub skipped: Vec<Skipped>,
    /// 跳过清单里没逐条列出的数量。
    pub skipped_overflow: u64,
    /// 命中总处数（= `files` 里 `hits` 之和）。
    pub hits: u64,
    /// 实际参与扫描的文件数。
    pub scanned_files: u64,
    /// 实际读到的字节数。
    pub scanned_bytes: u64,
    /// 结果不完整时说明原因（`None` = 完整）。
    pub truncated: Option<String>,
    /// 被用户取消（此时**没有任何工作区文件被写过**：扫描阶段从不写工作区）。
    pub cancelled: bool,
}

impl Plan {
    /// 将被修改的文件数。
    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// 跳过总数（有名 + 聚合 + 溢出）。
    pub fn skipped_total(&self) -> u64 {
        self.skipped.len() as u64 + self.skipped_overflow
    }

    /// B1 那一行数字：`将修改 N 个文件 / M 处`。
    ///
    /// # 截断怎么说
    ///
    /// 撞上界时**不能**只报一个看起来完整的数字。这里把「已截断」与原因直接拼在
    /// 同一行里，于是「N 个文件 / M 处」永远与**这份清单**一致，而不是与一个
    /// 没扫完的仓库一致。
    pub fn headline(&self) -> String {
        let mut s = format!(
            "将修改 {} 个文件 / {} 处",
            self.file_count(),
            self.hits
        );
        if self.cancelled {
            s.push_str("（已取消，清单不完整）");
        } else if let Some(why) = &self.truncated {
            s.push_str(&format!("（已截断：{why}）"));
        }
        let skipped = self.skipped_total();
        if skipped > 0 {
            s.push_str(&format!("；跳过 {skipped} 个文件"));
        }
        s
    }

    /// 查询 / 替换 / 选项的一行摘要（预览与报告的文件头）。
    pub fn option_text(&self) -> String {
        let mut flags = Vec::new();
        flags.push(if self.options.case_sensitive {
            "区分大小写"
        } else {
            "不区分大小写"
        });
        if self.options.whole_word {
            flags.push("全词");
        }
        if self.options.regex {
            flags.push("正则");
        }
        format!(
            "{} → {}（{}）",
            escape_one_line(&self.query),
            if self.replacement.is_empty() {
                "（空串 = 删除）".to_string()
            } else {
                escape_one_line(&self.replacement)
            },
            flags.join(" · ")
        )
    }
}

/// 扫描阶段的可观测进度（后台线程写、主线程读；只用于状态栏那行字）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScanProgress {
    /// 遍历到（收下）的文件数。
    pub walked: u64,
    /// 真正读进来尝试过的文件数。
    pub scanned: u64,
    /// 已确认要修改的文件数。
    pub planned_files: u64,
    /// 已确认的命中处数。
    pub planned_hits: u64,
}

/// 应用阶段的可观测进度。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ApplyProgress {
    /// 已处理（成功或跳过）的文件数。
    pub done: usize,
    /// 计划里的文件总数。
    pub total: usize,
    /// 已写出的字节数。
    pub written: u64,
}

/// 一个成功写出的文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    /// 相对路径。
    pub rel: String,
    /// 替换了多少处。
    pub hits: u64,
    /// 写出的字节数。
    pub bytes: u64,
}

/// 一个失败（或应用时被跳过）的文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed {
    /// 相对路径。
    pub rel: String,
    /// 原因。
    pub reason: SkipReason,
    /// **是不是「保存到一半」**。
    ///
    /// 本实现恒为 `false`：每个文件走「临时文件 + 落盘 + 原子替换」，失败路径上
    /// 目标文件一个字节都没变。字段存在是为了让报告与测试**能读它**，而不是靠
    /// 注释承诺（与 `ReplaceReport::undo_units` 同一条纪律）。
    pub halfway: bool,
}

/// 一次应用的结果（B4 的三张清单）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApplyReport {
    /// 成功的文件。
    pub applied: Vec<Applied>,
    /// 失败 / 跳过。
    pub failed: Vec<Failed>,
    /// 因为取消而没轮到（**一个字节都没动**）的文件。
    pub not_attempted: Vec<String>,
    /// 被取消了吗。
    pub cancelled: bool,
    /// 写出的总字节数。
    pub bytes_written: u64,
    /// 耗时（µs）。
    pub elapsed_us: u64,
}

impl ApplyReport {
    /// 成功的命中处数（与 plan 的数字对账用）。
    pub fn applied_hits(&self) -> u64 {
        self.applied.iter().map(|a| a.hits).sum()
    }

    /// 三张清单的总条数（必须等于计划里的文件数）。
    pub fn accounted_files(&self) -> usize {
        self.applied.len() + self.failed.len() + self.not_attempted.len()
    }

    /// 状态栏那一句话。
    pub fn headline(&self) -> String {
        let mut s = format!(
            "已改 {} 个文件 / {} 处（逐文件原子替换；跨文件不可整体撤销）",
            self.applied.len(),
            self.applied_hits()
        );
        if !self.failed.is_empty() {
            s.push_str(&format!("；失败 {} 个", self.failed.len()));
        }
        if !self.not_attempted.is_empty() {
            s.push_str(&format!("；取消后未尝试 {} 个", self.not_attempted.len()));
        }
        s
    }
}

// ── 文件系统边界（唯一 IO 出口；测试替身在这里）──────────────────────────

/// 跨文件替换的**唯一 IO 出口**。
///
/// # 为什么它比 `TextSource` / `DirReader` 多三个方法
///
/// 读（[`ReplaceFs::read`]）与列目录（[`ReplaceFs::read_dir`]，经 `DirReader`）都
/// 已有生产实现，本模块**委托**给它们（`chain::RealTextSource` / `filetree::RealFs`），
/// 所以「读文件 / 读目录」仍然只有一处计数。多出来的是替换独有的三件事：
/// `metadata`（指纹）、`write_atomic`（原子写回）、`is_read_only`（只读属性）。
pub trait ReplaceFs: crate::filetree::DirReader {
    /// 读一个路径的指纹（不存在 = `exists: false`）。
    fn fingerprint(&self, path: &Path) -> Fingerprint;
    /// 读**前 `max` 字节**（与 `TextSource` 同一条口径；调用方自己判「读满 = 太大」）。
    fn read(&self, path: &Path, max: usize) -> std::io::Result<Vec<u8>>;
    /// 整份字节原子写回（临时文件 + 落盘 + 原子替换）。
    fn write_atomic(&self, path: &Path, bytes: &[u8], cancel: &AtomicBool) -> Result<(), String>;
    /// 文件系统上的只读属性。
    fn is_read_only(&self, path: &Path) -> bool;
}

/// 生产实现：真的磁盘 + 分层保存的底层原语。
#[derive(Debug, Clone, Copy, Default)]
pub struct RealReplaceFs;

impl crate::filetree::DirReader for RealReplaceFs {
    fn read_dir(&self, path: &Path) -> std::io::Result<Vec<(String, bool)>> {
        crate::filetree::DirReader::read_dir(&crate::filetree::RealFs, path)
    }
}

impl ReplaceFs for RealReplaceFs {
    fn fingerprint(&self, path: &Path) -> Fingerprint {
        Fingerprint::of(path)
    }

    fn read(&self, path: &Path, max: usize) -> std::io::Result<Vec<u8>> {
        crate::chain::TextSource::read(&crate::chain::RealTextSource, path, max)
    }

    fn write_atomic(&self, path: &Path, bytes: &[u8], cancel: &AtomicBool) -> Result<(), String> {
        crate::save_convert::write_bytes_atomic(path, bytes, cancel)
            .map(|_| ())
            .map_err(|e| e.short())
    }

    fn is_read_only(&self, path: &Path) -> bool {
        std::fs::metadata(path)
            .map(|m| m.permissions().readonly())
            .unwrap_or(false)
    }
}

// ── B1：扫描与清单 ────────────────────────────────────────────────────────

/// 扫描工作区，产出一份 [`Plan`]（**只读**：一次写盘都没有）。
///
/// # 参数
///
/// - `blocked`：在编辑器里有未保存改动的路径（调用方给的判据；本模块不知道
///   编辑器有几个标签）。返回 `true` 的文件**不进入清单**，并在 `skipped` 里
///   写明原因 —— 写盘会与用户手里的版本打架。
/// - `cancel`：每个文件之前检查一次；扫描阶段取消时 `plan.cancelled = true`，
///   清单是**取消前已经确认的那部分**，界面据此说「已取消，没有写任何工作区文件」。
///
/// # 为什么错误只返回「模式非法」一种
///
/// 单个文件读不了 / 编码不支持 / 太大**不是**整次扫描的失败：它们是跳过原因，
/// 要出现在清单里。只有「查询本身不成立」（空模式 / 正则语法错）才让整件事
/// 停下来 —— 与项目搜索的同一条判据。
pub fn scan(
    request: &Request,
    fs: &impl ReplaceFs,
    blocked: &dyn Fn(&Path) -> bool,
    cancel: &AtomicBool,
    limits: &Limits,
    progress: &mut dyn FnMut(ScanProgress),
) -> Result<Plan, String> {
    let pattern = Pattern::new(request.query.as_bytes(), request.options)
        .map_err(|e| e.message())?;
    let mut plan = Plan {
        root: request.root.clone(),
        query: request.query.clone(),
        replacement: request.replacement.clone(),
        options: request.options,
        filters: request.filters.clone(),
        files: Vec::new(),
        skipped: Vec::new(),
        skipped_overflow: 0,
        hits: 0,
        scanned_files: 0,
        scanned_bytes: 0,
        truncated: None,
        cancelled: false,
    };
    // ① 遍历：与项目搜索**同一份** `.gitignore` / 黑名单 / 浅层优先口径。
    let mut rels: Vec<String> = Vec::new();
    let walk_opts = crate::traverse::Options {
        want_dirs: false,
        respect_gitignore: crate::traverse::respect_gitignore(),
        ..crate::traverse::Options::quick_open()
    };
    let walk_progress = crate::traverse::Progress::new();
    let walk_stats = crate::traverse::walk(
        &request.root,
        fs,
        &walk_opts,
        cancel,
        &walk_progress,
        &mut |rel, is_dir| {
            if !is_dir {
                rels.push(rel.to_string());
            }
        },
    );
    // ② 包含 / 排除：在**读内容之前**生效（与项目搜索同一条纪律：过滤错了
    //    不该先付一次读文件的代价）。
    rels.retain(|rel| request.filters.allows(Path::new(rel)));
    if walk_stats.cancelled {
        plan.cancelled = true;
    }
    if walk_stats.truncated {
        plan.truncated = Some("遍历撞到了文件清单上界".into());
    }
    let walked = rels.len() as u64;
    let mut progress_state = ScanProgress {
        walked,
        ..Default::default()
    };
    progress(progress_state);

    // ③ 逐个文件：读一份有界快照 → 解码 → 匹配 → 试算替换 → 生成 hunk。
    let mut planned_bytes = 0usize;
    for rel in &rels {
        if cancel.load(Ordering::Relaxed) {
            plan.cancelled = true;
            break;
        }
        if plan.scanned_files >= limits.max_scan_files {
            plan.truncated = Some(format!(
                "已扫 {} 个文件（扫描上界），结果可能不全",
                plan.scanned_files
            ));
            break;
        }
        if plan.scanned_bytes >= limits.max_scan_bytes {
            plan.truncated = Some(format!(
                "已读 {} MiB（扫描字节上界），结果可能不全",
                plan.scanned_bytes / (1024 * 1024)
            ));
            break;
        }
        if plan.files.len() >= limits.max_plan_files {
            plan.truncated = Some(format!(
                "清单已满（{} 个文件），结果可能不全",
                limits.max_plan_files
            ));
            break;
        }
        let abs = projectdocs_core::search::join_rel(&request.root, rel);
        if blocked(&abs) {
            push_skip(&mut plan, rel, SkipReason::OpenDirty, limits);
            continue;
        }
        let before = fs.fingerprint(&abs);
        if !before.exists {
            push_skip(&mut plan, rel, SkipReason::Read("文件不存在".into()), limits);
            continue;
        }
        if before.len > limits.max_file_bytes as u64 {
            push_skip(
                &mut plan,
                rel,
                SkipReason::TooLarge {
                    limit: limits.max_file_bytes as u64,
                    size: before.len,
                },
                limits,
            );
            continue;
        }
        if fs.is_read_only(&abs) {
            push_skip(&mut plan, rel, SkipReason::ReadOnly, limits);
            continue;
        }
        let bytes = match fs.read(&abs, limits.max_file_bytes) {
            Ok(b) => b,
            Err(e) => {
                // 读不了的文件也值得一条「有名字」的记录，但只在前 N 条里；
                // 剩下的进 overflow（见 `push_skip`）。
                push_skip(&mut plan, rel, SkipReason::Read(e.to_string()), limits);
                continue;
            }
        };
        plan.scanned_files += 1;
        plan.scanned_bytes += bytes.len() as u64;
        let after = fs.fingerprint(&abs);
        if before != after || after.len != bytes.len() as u64 {
            push_skip(&mut plan, rel, SkipReason::ChangedWhileReading, limits);
            continue;
        }
        // 二进制：含 NUL。UTF-16 文本天然一半是 NUL，所以**不能**对原始字节
        // 无条件用 `looks_binary` —— 那会把所有 UTF-16 文件判成二进制（与
        // `text::encoding` 模块文档记的同一个坑）。判据在 `decode_file` 里：
        // 先按编码识别，只有非 UTF-16 才看 NUL。
        let decoded = match decode_file(&bytes) {
            Ok(d) => d,
            Err(reason) => {
                push_skip(&mut plan, rel, reason, limits);
                continue;
            }
        };
        let remaining = limits.max_plan_hits.saturating_sub(plan.hits);
        let found = find_hits_in_bytes(
            &pattern,
            &decoded.text,
            cancel,
            remaining as usize,
        );
        if found.cancelled {
            plan.cancelled = true;
            break;
        }
        if found.truncated {
            // **不能**把「只找到一部分命中」的文件放进清单：那会让应用只替换
            // 这个文件的一部分，而用户看到的清单却写着「N 处」。整份文件放弃，
            // 并如实说清单不完整。
            plan.truncated = Some(format!(
                "命中达到上界（{} 处），结果可能不全",
                limits.max_plan_hits
            ));
            break;
        }
        if found.hits.is_empty() {
            progress_state.scanned = plan.scanned_files;
            progress(progress_state);
            continue;
        }
        // **hunk / 哈希的内存上界**：先判预算，再算 diff。
        if planned_bytes.saturating_add(bytes.len()) > limits.max_plan_bytes {
            plan.truncated = Some(format!(
                "清单达到字节上界（{} MiB），结果可能不全",
                limits.max_plan_bytes / (1024 * 1024)
            ));
            break;
        }
        planned_bytes += bytes.len();
        let (new_text, replaced) =
            replace_in_bytes(&pattern, &decoded.text, &found.hits, request.replacement.as_bytes());
        if replaced != found.hits.len() as u64 {
            push_skip(&mut plan, rel, SkipReason::ContentMismatch, limits);
            continue;
        }
        let encoded = match encode_file(decoded.encoding, &new_text, decoded.bom_len > 0) {
            Ok(e) => e,
            Err(reason) => {
                push_skip(&mut plan, rel, reason, limits);
                continue;
            }
        };
        if encoded.bytes == bytes {
            push_skip(&mut plan, rel, SkipReason::SameBytes, limits);
            continue;
        }
        let (hunks, added, removed) =
            diff_lines(&split_lines(&decoded.text), &split_lines(&new_text), CONTEXT_LINES);
        if hunks.is_empty() {
            push_skip(&mut plan, rel, SkipReason::NoVisibleDiff, limits);
            continue;
        }
        let diff = FileDiff {
            scope: DiffScope::WholeFile,
            hunks,
            old_lines: count_lines(&decoded.text),
            new_lines: count_lines(&new_text),
            added,
            removed,
            identical: false,
            eol_only: false,
            degraded: false,
            truncated: false,
            omitted_hunks: 0,
            bytes_read: bytes.len() as u64,
            table_bytes: 0,
        };
        plan.hits += found.hits.len() as u64;
        plan.files.push(FilePlan {
            rel: rel.clone(),
            abs,
            fingerprint: after,
            encoding: decoded.encoding,
            eol: decoded.eol,
            hits: found.hits.len() as u64,
            output_len: encoded.bytes.len() as u64,
            output_hash: hash64(&encoded.bytes),
            diff,
        });
        progress_state = ScanProgress {
            walked,
            scanned: plan.scanned_files,
            planned_files: plan.files.len() as u64,
            planned_hits: plan.hits,
        };
        progress(progress_state);
        if plan.hits >= limits.max_plan_hits {
            plan.truncated = Some(format!(
                "命中达到上界（{} 处），结果可能不全",
                limits.max_plan_hits
            ));
            break;
        }
    }
    // 收尾那一次进度：`walked` 与 `scanned` 的最终值。
    progress_state.walked = walked;
    progress_state.scanned = plan.scanned_files;
    progress_state.planned_files = plan.files.len() as u64;
    progress_state.planned_hits = plan.hits;
    progress(progress_state);
    Ok(plan)
}

/// 记一条跳过（超过逐条上界就只记数量）。
fn push_skip(plan: &mut Plan, rel: &str, reason: SkipReason, limits: &Limits) {
    if plan.skipped.len() < limits.max_skip_list {
        plan.skipped.push(Skipped {
            rel: rel.to_string(),
            reason,
        });
    } else {
        plan.skipped_overflow += 1;
    }
}

/// 字节数 → 行数（`split_lines` 同一口径：末尾换行不产生额外空行）。
fn count_lines(bytes: &[u8]) -> u64 {
    split_lines(bytes).len() as u64
}

/// 编码 / 解码的一对（**写回时必须用同一种编码**）。
#[derive(Debug)]
struct DecodedFile {
    encoding: Encoding,
    /// BOM 长度（0 / 2 / 3）。解码时先切掉它，写回时由 `Converter` 重新写出。
    bom_len: u32,
    /// 解码后的 UTF-8 文本（EOL 字节原样保留）。
    text: Vec<u8>,
    /// 只用于显示。
    eol: Eol,
}

/// 编码 / 解码之后的一对字节。
#[derive(Debug)]
struct EncodedFile {
    bytes: Vec<u8>,
}

/// 把一份原始文件字节解成 UTF-8 文本，并做**原样往返**校验。
///
/// # 为什么一定要往返校验
///
/// 「按各自格式保存」不能靠「相信转换器」：一个文件里可能有非法字节、半个字符、
/// 或编码库会规范化的序列。若 `encode(decode(raw)) != raw`，那么改写它就等于
/// **顺手把整份文件重新编码一遍** —— 那正是验收里「不被统一改写」要挡的事。
/// 这时唯一的诚实做法是跳过并说明。
fn decode_file(raw: &[u8]) -> Result<DecodedFile, SkipReason> {
    let detected = encoding::detect(raw);
    if detected.is_binary() {
        return Err(SkipReason::Binary);
    }
    let encoding = detected.encoding;
    if encoding == Encoding::Unknown {
        return Err(SkipReason::Encoding("未知编码".into()));
    }
    // 识别只看前 8 KiB；整份替换不接受「后面才出现 NUL」。UTF-16 例外
    // （它的 ASCII 文本每一对字节里都有一个 NUL）。
    if !encoding.is_utf16() && projectdocs_core::looks_binary(raw) {
        return Err(SkipReason::Binary);
    }
    let bom_len = detected.bom_len as usize;
    if bom_len > raw.len() {
        return Err(SkipReason::Encoding("BOM 比文件还长".into()));
    }
    let body = &raw[bom_len..];
    let mut text = Vec::with_capacity(body.len() + body.len() / 4 + 16);
    let mut decoder = LineDecoder::new(encoding);
    decoder.decode_chunk(body, &mut text, true);
    // 原样往返：只在这一份字节上成立才允许后续改写。
    let round = encode_body(encoding, &text, bom_len > 0)
        .map_err(|why| SkipReason::Encoding(why))?;
    if round.bytes != raw {
        return Err(SkipReason::Encoding(
            "原样往返不一致（不重编码无法保证其它字节不变）".into(),
        ));
    }
    let eol = projectdocs_text::detect_eol(&text).eol;
    Ok(DecodedFile {
        encoding,
        bom_len: bom_len as u32,
        text,
        eol,
    })
}

/// 把替换后的 UTF-8 文本编码回**原编码**。
///
/// 返回的错误是 [`SkipReason::Encoding`]：目标编码表示不了替换文本（Latin-1 的
/// `?`）时**不写**，而不是写一份有损文件。
fn encode_file(
    encoding: Encoding,
    text: &[u8],
    with_bom: bool,
) -> Result<EncodedFile, SkipReason> {
    let encoded = encode_body(encoding, text, with_bom)
        .map_err(|why| SkipReason::Encoding(why))?;
    if encoded.replaced > 0 {
        return Err(SkipReason::Encoding(format!(
            "替换文本有 {} 个字符无法用 {} 表示",
            encoded.replaced,
            encoding.name()
        )));
    }
    // 再解一次，确认写出去的字节**读回来就是替换后的文本**（防止转换器把
    // 某个字符换掉却不计入 `replaced`）。
    let mut check = Vec::with_capacity(text.len() + 16);
    let mut decoder = LineDecoder::new(encoding);
    let body = if with_bom && encoded.bytes.len() >= encoding.bom_len() as usize {
        &encoded.bytes[encoding.bom_len() as usize..]
    } else {
        &encoded.bytes[..]
    };
    decoder.decode_chunk(body, &mut check, true);
    if check != text {
        return Err(SkipReason::Encoding(
            "编码后再解码与替换结果不一致".into(),
        ));
    }
    Ok(EncodedFile {
        bytes: encoded.bytes,
    })
}

/// 编码本体：输入是**UTF-8 文本**，输出是目标编码的字节。
///
/// # `Converter` 的 `from` 为什么是 `Utf8`
///
/// `Converter` 的契约是「解码 `from` → （可选换行归一化）→ 编码 `target`」。这里
/// 手上已经是 UTF-8，所以 `from` 必须写 [`Encoding::Utf8`]（它在这一步是逐字节
/// 直通）。写成目标编码会**把 UTF-8 文本当成目标编码的字节再解一次** —— Latin-1
/// 下每个 UTF-8 字节都会变成一个字符，UTF-16 下整段变成乱码。这个坑由
/// [`tests::encoding_helpers_roundtrip_and_refuse_lossy_conversions`] 钉住。
fn encode_body(
    encoding: Encoding,
    text: &[u8],
    with_bom: bool,
) -> Result<EncodedBody, String> {
    let mut converter = Converter::new(Encoding::Utf8, Target::encoding(encoding))
        .map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(text.len() * 2 + 8);
    converter.push(text, &mut out);
    converter.finish(&mut out);
    let replaced = converter.replaced();
    if !with_bom && encoding.is_utf16() {
        let need = encoding.bom_len() as usize;
        if out.len() >= need {
            out.drain(..need);
        }
    }
    Ok(EncodedBody {
        bytes: out,
        replaced,
    })
}

struct EncodedBody {
    bytes: Vec<u8>,
    replaced: u64,
}

/// FNV-1a 64：只用来做「预览与执行是否算出同一份输出」的防御性核对。
///
/// 不是密码学哈希（不需要；这里防的是逻辑漂移，不是攻击）。不用 `DefaultHasher`
/// 是因为它**不保证跨进程 / 跨版本稳定**，而报告与断言要的是稳定值。
fn hash64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x1000_0000_01b3);
    }
    h
}

/// 把查询/替换串压成一行（预览/报告里不能出现真换行，否则会把文件头拆散）。
///
/// 空串显示成 `（空）`（替换串为空 = 删除；查询为空本来就会被 `Pattern` 拒绝）。
/// 超过 80 个字符截断并标 `…`（只影响显示，不影响实际模式）。
pub fn display_one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(c),
        }
    }
    if out.is_empty() {
        out.push_str("（空）");
    }
    if out.chars().count() > 80 {
        out = out.chars().take(80).collect::<String>() + "…";
    }
    out
}

/// 内部别名（保持预览/报告的写法不变）。
fn escape_one_line(text: &str) -> String {
    display_one_line(text)
}

// ── B2：预览（纯函数，不写工作区）─────────────────────────────────────────────

/// 生成预览正文：**清单 + 每个文件的统一 diff**。纯函数，不碰文件系统。
///
/// # 结构
///
/// ```text
/// # ProjectDocs 跨文件替换预览（只读；没有写任何工作区文件）
/// # 查询：foo → bar（不区分大小写）
/// # 将修改 2 个文件 / 3 处
/// # 清单：
/// #   1. src/a.rs · UTF-8 · LF · 2 处
/// #   2. docs/b.md · UTF-8 · CRLF · 1 处
/// # 跳过：
/// #   big.txt  超过单文件替换上限（…）
///
/// --- a/src/a.rs
/// +++ b/src/a.rs（替换后）
/// @@ -1,3 +1,3 @@
/// ...
/// ```
///
/// 超过 [`MAX_PREVIEW_BYTES`] 时只保留前面若干段，并在末尾写「预览已截断」——
/// **清单本身（B1 的数字）永远完整**，被截断的只是 diff 正文。
pub fn preview_bytes(plan: &Plan) -> Vec<u8> {
    let mut out = Vec::new();
    let mut line = |s: &str| {
        out.extend_from_slice(s.as_bytes());
        out.push(b'\n');
    };
    line("# ProjectDocs 跨文件替换预览（只读；没有写任何工作区文件）");
    line(&format!("# 工作区：{}", plan.root.display()));
    line(&format!("# 查询：{}", plan.option_text()));
    line(&format!(
        "# 包含：{}   排除：{}",
        plan.filters.include_text(),
        plan.filters.exclude_text()
    ));
    if let Some(why) = &plan.truncated {
        line(&format!("# 注意：清单不完整（{why}）"));
    }
    line(&format!("# {}", plan.headline()));
    line("# 清单：");
    for (i, file) in plan.files.iter().enumerate() {
        line(&format!(
            "#   {}. {} · {} · {} · {} 处",
            i + 1,
            file.rel,
            file.encoding.name(),
            file.eol.name(),
            file.hits
        ));
    }
    if !plan.skipped.is_empty() || plan.skipped_overflow > 0 {
        line("# 跳过：");
        for skip in &plan.skipped {
            line(&format!("#   {}  {}", skip.rel, skip.reason.text()));
        }
        if plan.skipped_overflow > 0 {
            line(&format!(
                "#   …还有 {} 个跳过项未逐条列出",
                plan.skipped_overflow
            ));
        }
    }
    out.push(b'\n');
    let mut omitted = 0usize;
    for (i, file) in plan.files.iter().enumerate() {
        if out.len() >= MAX_PREVIEW_BYTES {
            omitted = plan.files.len() - i;
            break;
        }
        let (old, new) = labels(&file.rel);
        let rendered = file.diff.unified_bytes(&old, &new);
        if out.len() + rendered.len() > MAX_PREVIEW_BYTES {
            // 只放进能放下的前缀，并保证切在 UTF-8 边界上（diff 正文是 UTF-8）。
            let mut take = MAX_PREVIEW_BYTES - out.len();
            while take > 0 && !is_utf8_boundary(&rendered, take) {
                take -= 1;
            }
            out.extend_from_slice(&rendered[..take]);
            omitted = plan.files.len() - i;
            break;
        }
        out.extend_from_slice(&rendered);
        out.push(b'\n');
    }
    if omitted > 0 {
        out.extend_from_slice(
            format!("# 预览已截断：还有 {omitted} 个文件的 diff 未完整显示（清单是完整的）\n")
                .as_bytes(),
        );
    }
    out
}

/// `at` 是不是 `bytes` 的一个字符边界（`at == len` 也算）。
fn is_utf8_boundary(bytes: &[u8], at: usize) -> bool {
    at >= bytes.len() || (bytes[at] & 0xC0) != 0x80
}

/// 统一 diff 的两个标签：`a/<rel>` / `b/<rel>（替换后）`。
fn labels(rel: &str) -> (String, String) {
    (format!("a/{rel}"), format!("b/{rel}（替换后）"))
}

// ── B3：应用（逐文件、可取消、写前重核对）────────────────────────────────

/// 应用一份计划：**逐个文件**重核对 → 重算 → 原子替换。
///
/// # 顺序（每一步都不能省）
///
/// ```text
/// for 每个计划里的文件：
///   ① 取消？            → 剩下的进 not_attempted，停（**它们一个字节都没动**）
///   ② 编辑器里有脏缓冲？ → failed(OpenDirty)，不写
///   ③ 指纹与扫描时不同？ → failed(ChangedSincePreview)，不写
///   ④ 只读？            → failed(ReadOnly)，不写
///   ⑤ 重新读 + 重新算：命中数 / 输出长度 / 输出哈希 任一不符 → failed(ContentMismatch)；
///      重算期间看到取消 → cancelled（当前与后面的文件都进 not_attempted）
///   ⑥ write_atomic       → 成功进 applied；失败进 failed(Write)，目标保持原样
/// ```
///
/// # 为什么第 ⑤ 步要重算
///
/// 指纹（长度 + mtime + 身份）足够抓住绝大多数外部改动，但它**不是内容哈希**：
/// 一个「等长、且 mtime 被刻意保留」的改写会骗过它（`reload` 模块的已知边界）。
/// 重新读一遍、用同一条规则重算一遍并比对输出哈希，是**同一次 IO 里**最便宜的
/// 兜底；它让「预览说的是 A、执行写的是 B」在结构上不可能发生。
pub fn apply(
    plan: &Plan,
    fs: &impl ReplaceFs,
    blocked: &dyn Fn(&Path) -> bool,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(ApplyProgress),
) -> ApplyReport {
    let started = Instant::now();
    let pattern = match Pattern::new(plan.query.as_bytes(), plan.options) {
        Ok(p) => p,
        // 计划都建出来了，模式必然合法；真不合法就一份都不写（不 panic）。
        Err(_) => {
            return ApplyReport {
                failed: plan
                    .files
                    .iter()
                    .map(|f| Failed {
                        rel: f.rel.clone(),
                        reason: SkipReason::ContentMismatch,
                        halfway: false,
                    })
                    .collect(),
                ..Default::default()
            }
        }
    };
    let mut report = ApplyReport::default();
    let total = plan.files.len();
    for (i, file) in plan.files.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            report
                .not_attempted
                .extend(plan.files[i..].iter().map(|f| f.rel.clone()));
            break;
        }
        if blocked(&file.abs) {
            report.failed.push(Failed {
                rel: file.rel.clone(),
                reason: SkipReason::OpenDirty,
                halfway: false,
            });
            progress(ApplyProgress {
                done: i + 1,
                total,
                written: report.bytes_written,
            });
            continue;
        }
        if fs.fingerprint(&file.abs) != file.fingerprint {
            report.failed.push(Failed {
                rel: file.rel.clone(),
                reason: SkipReason::ChangedSincePreview,
                halfway: false,
            });
            progress(ApplyProgress {
                done: i + 1,
                total,
                written: report.bytes_written,
            });
            continue;
        }
        if fs.is_read_only(&file.abs) {
            report.failed.push(Failed {
                rel: file.rel.clone(),
                reason: SkipReason::ReadOnly,
                halfway: false,
            });
            progress(ApplyProgress {
                done: i + 1,
                total,
                written: report.bytes_written,
            });
            continue;
        }
        let bytes = match fs.read(&file.abs, MAX_FILE_BYTES) {
            Ok(b) => b,
            Err(e) => {
                report.failed.push(Failed {
                    rel: file.rel.clone(),
                    reason: SkipReason::Read(e.to_string()),
                    halfway: false,
                });
                progress(ApplyProgress {
                    done: i + 1,
                    total,
                    written: report.bytes_written,
                });
                continue;
            }
        };
        let recomputed = (|| -> Result<Vec<u8>, SkipReason> {
            let decoded = decode_file(&bytes)?;
            let found = find_hits_in_bytes(
                &pattern,
                &decoded.text,
                cancel,
                file.hits as usize + 1,
            );
            if found.cancelled {
                return Err(SkipReason::Cancelled);
            }
            if found.hits.len() as u64 != file.hits {
                return Err(SkipReason::ContentMismatch);
            }
            let (new_text, replaced) = replace_in_bytes(
                &pattern,
                &decoded.text,
                &found.hits,
                plan.replacement.as_bytes(),
            );
            if replaced != file.hits {
                return Err(SkipReason::ContentMismatch);
            }
            let encoded = encode_file(decoded.encoding, &new_text, decoded.bom_len > 0)?;
            if encoded.bytes.len() as u64 != file.output_len
                || hash64(&encoded.bytes) != file.output_hash
            {
                return Err(SkipReason::ContentMismatch);
            }
            Ok(encoded.bytes)
        })();
        let new_bytes = match recomputed {
            Ok(b) => b,
            Err(SkipReason::Cancelled) => {
                // 取消发生在重算期间（`find_hits_in_bytes` 看到标志）：与「写盘时取消」
                // 同一个结果 —— 当前文件与后面都没轮到，不报 ContentMismatch。
                report.cancelled = true;
                report.not_attempted.push(file.rel.clone());
                report
                    .not_attempted
                    .extend(plan.files[i + 1..].iter().map(|f| f.rel.clone()));
                progress(ApplyProgress {
                    done: i + 1,
                    total,
                    written: report.bytes_written,
                });
                break;
            }
            Err(reason) => {
                report.failed.push(Failed {
                    rel: file.rel.clone(),
                    reason,
                    halfway: false,
                });
                progress(ApplyProgress {
                    done: i + 1,
                    total,
                    written: report.bytes_written,
                });
                continue;
            }
        };
        match fs.write_atomic(&file.abs, &new_bytes, cancel) {
            Ok(()) => {
                let bytes_written = new_bytes.len() as u64;
                report.bytes_written += bytes_written;
                report.applied.push(Applied {
                    rel: file.rel.clone(),
                    hits: file.hits,
                    bytes: bytes_written,
                });
            }
            Err(why) => {
                // 取消与写入失败要分开：取消是「还没轮到」，失败是「试过了」。
                if cancel.load(Ordering::Relaxed) {
                    report.cancelled = true;
                    report.not_attempted.push(file.rel.clone());
                    report
                        .not_attempted
                        .extend(plan.files[i + 1..].iter().map(|f| f.rel.clone()));
                    break;
                }
                report.failed.push(Failed {
                    rel: file.rel.clone(),
                    reason: SkipReason::Write(why),
                    halfway: false,
                });
            }
        }
        progress(ApplyProgress {
            done: i + 1,
            total,
            written: report.bytes_written,
        });
    }
    report.elapsed_us = started.elapsed().as_micros() as u64;
    report
}

// ── B4：失败清单 ─────────────────────────────────────────────────────────

/// 生成结果报告（成功 / 失败 / 未尝试三张清单 + **不是跨文件事务**的说明）。
pub fn report_bytes(plan: &Plan, report: &ApplyReport) -> Vec<u8> {
    let mut out = Vec::new();
    let mut line = |s: &str| {
        out.extend_from_slice(s.as_bytes());
        out.push(b'\n');
    };
    line("# ProjectDocs 跨文件替换结果");
    line("# 逐文件「临时文件 + 落盘 + 原子替换」；**不是一个跨文件事务**。");
    line(&format!("# 工作区：{}", plan.root.display()));
    line(&format!("# 计划：{}", plan.headline()));
    line(&format!(
        "# 查询：{}",
        plan.option_text()
    ));
    line(&format!(
        "# 包含：{}   排除：{}",
        plan.filters.include_text(),
        plan.filters.exclude_text()
    ));
    line(&format!(
        "# 结果：{}",
        report.headline()
    ));
    line(&format!(
        "# 覆盖：{} / {} 个文件（成功 {} / 失败 {} / 未尝试 {}）",
        report.accounted_files(),
        plan.file_count(),
        report.applied.len(),
        report.failed.len(),
        report.not_attempted.len()
    ));
    if report.cancelled {
        line("# 已取消：下面的「未尝试」清单里的文件一个字节都没有动。");
    }
    line("#");
    line("# 成功：");
    if report.applied.is_empty() {
        line("#   （无）");
    }
    for a in &report.applied {
        line(&format!("#   {}  {} 处  {} 字节", a.rel, a.hits, a.bytes));
    }
    line("# 失败 / 跳过：");
    if report.failed.is_empty() {
        line("#   （无）");
    }
    for f in &report.failed {
        line(&format!(
            "#   {}  {}{}",
            f.rel,
            f.reason.text(),
            if f.halfway {
                "（保存到一半！）"
            } else {
                "（目标保持原样：不存在写了一半的文件）"
            }
        ));
    }
    if !report.not_attempted.is_empty() {
        line("# 未尝试（取消后没轮到）：");
        for rel in &report.not_attempted {
            line(&format!("#   {rel}"));
        }
    }
    if !plan.skipped.is_empty() || plan.skipped_overflow > 0 {
        line("# 计划阶段跳过（从未尝试写入）：");
        for skip in &plan.skipped {
            line(&format!("#   {}  {}", skip.rel, skip.reason.text()));
        }
        if plan.skipped_overflow > 0 {
            line(&format!("#   …还有 {} 个跳过项未逐条列出", plan.skipped_overflow));
        }
    }
    line("# 说明：每个文件各自可撤销的说法不成立 —— 跨文件不可整体撤销；");
    line("#       要恢复请用版本控制，或对单个文件重新做一次替换。");
    out
}

// ── 测试 ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests;
