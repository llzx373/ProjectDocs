//! **分层保存**（SPEC §6.3 / FR-2.7 / NFR-2.2）—— 「改动能进内存」到「能写回文件」的最后一步。
//!
//! # 四档策略，以及各自的判据
//!
//! SPEC §6.3 按**改动规模**分层。本模块把它们落成四条可判定、可断言、**可报出**的路径
//! （[`SaveStrategy`]）：
//!
//! | 档 | 判据 | 做法 | 与文件大小的关系 |
//! |---|---|---|---|
//! | [`SaveStrategy::InPlace`] | 全部 `Add` 片段的长度 == 被替换掉的 `Original` 区间长度（等长替换），且这些区间在编辑期间**没有被右移过** | 原位写：`seek`+`write` 只写改动的那几段字节 | **无关**（只写改动字节） |
//! | [`SaveStrategy::TailInPlace`] | 只有**尾部**变了：设 `P` 为文档与文件第一个不再逐字节对应的偏移，则 `P <= 文件长度` 且 `[P, 文档长度)` **全由 `Add` 组成**（尾部不再引用原文） | 就地改写 `[P, 文档长度)` → `SetEndOfFile` | **无关**（只写 delta） |
//! | [`SaveStrategy::Rewrite`] | 别的所有情况（中间插入/删除、尾部还引用原文……） | 逐段写临时文件 → 落盘 → 原子替换 | O(n)，有进度、可取消 |
//! | [`SaveStrategy::RewriteCrossVolume`] | 目标文件所在卷与我们要写的临时文件**不在同一卷**（仅有「另存到别的盘」时才会发生；P5 的主路径不产生它） | 同上，但临时文件写在**目标那一边** | O(n) |
//!
//! 「为什么是这四档」以及每一档的**理由与代价**写在对应的分节里。四档的共同前提只有一条：
//!
//! > **文档内容必须与用 `Vec<u8>` 参考模型逐字节相同。**
//!
//! 本模块的所有正确性断言最终都归结到这一条（`save_matches_a_reference_byte_buffer`
//! 在随机编辑上对拍）。
//!
//! # 为什么要有「尾部原位」这一档（以及它和文件系统无关）
//!
//! 在它之前，"长度变了"一律等于"整份重写"：**在 1 GiB 文件末尾敲一个字要 1.6 秒**，
//! 而那一秒多里 99.99% 的字节和磁盘上的完全一样。
//!
//! 有人会想到 `FSCTL_INSERT_FILE_REGION` / 块克隆一类的"现代文件系统特性"。实测结论
//! （`research/NTFS-SAVE-FEATURES.md`）：
//!
//! - 那个 FSCTL **在 Windows 公开 API 里不存在**（SDK 全树无此宏、协议文档无此 op）；
//! - 块克隆 `FSCTL_DUPLICATE_EXTENTS_TO_FILE` **NTFS 没实现**（卷标志
//!   `BLOCK_REFCOUNTING=False`，ioctl 返回 `ERROR_INVALID_FUNCTION`），只有 ReFS 有；
//! - 而且克隆保留字节偏移，一次 1 字节的改动就把整条尾巴的落点打歪，克隆不了。
//!
//! 所以这一档**一分钱文件系统特性都不用**：判据只看片段序列的偏移与长度（不读字节），
//! 写的就是内存里那几个 `Add` 字节。1 GiB 文件追加 1 个字节实测 **0.7 ms**（同一台机器、
//! 同一个卷）。它覆盖的日常操作是"改在文件尾部"这一大类：追加一行、改最后几行、
//! 删掉尾部若干行、`--pipe --in-place` 追加、AI 往生成物尾部写。
//!
//! # 尾部原位档为什么不原子，以及用它换来的东西
//!
//! 前两档的原子性来自"目标文件一个字节都不动"；`Rewrite` 的原子性来自"只动临时文件 +
//! `ReplaceFileW`"。尾部原位**直接改目标文件**，所以它必须用另一种方式兑现 NFR-2.2：
//!
//! > **动目标文件之前**先把"这次要写的新字节 + 目标长度"落盘（重做日志
//! > [`WAL_MAGIC_REDO`]），崩了就把日志重放一遍。
//!
//! 为什么是**重做**而不是回滚：回滚要把**被丢掉的那段尾巴**存一遍（截断 1 GiB 文件的
//! 尾巴就要存 1 GiB），而重做只存 delta；何况崩溃之后用户要的是"我刚保存的内容"。
//! 日志写不出来（目录不可写等）时保存**直接失败** —— 这与今天走 `Rewrite` 时的要求一样
//! （那条路也要在同一个目录里建临时文件），不是新加的约束。
//!
//! 代价要说清楚：这一档**没有中途取消点**（写起来之后不再理会 `Esc`）。半途停下只会把
//! "要么旧、要么新"变成"一半一半"，比多等几毫秒糟得多；而它要写的东西按定义只是 delta。
//!
//! # 为什么等长档要判两件事，而不是只判长度
//!
//! 只看「`Add` 片段长度 == 它替换掉的 `Original` 长度」是不够的。反例（真踩过，
//! 见 `in_place_write_only_touches_changed_bytes` 的兄弟测试
//! `in_place_requires_unchanged_translation`）：
//!
//! ```text
//! 原文 "abcdef"，在偏移 1 处插入 "XY"    → 文档 "aXYbcdef"（+2）
//! 再在偏移 3 处删掉 "XY"                → 文档 "abcdef"（净变化 0，长度与原文相同！）
//! ```
//!
//! 长度回去了，但「文档偏移 → 文件偏移」的对应曾经被打破过：如果**两次编辑之间**做过
//! 保存，第二次保存时那些 `Original` 片段在文件里的位置已经不再是它们在文档里的位置。
//! 更常见的版本是「先插入、再保存、再删除」—— 那时 `AddBuffer` 已清空，剩下的是
//! 一串被平移过的 `Original` 片段，长度总和恰好等于文件长度，可它们的**位置**全错了。
//!
//! 所以判据不是「长度相等」，而是**逐片验证平移量恒为 0**：
//!
//! ```text
//! 遍历 chunks(0, len):
//!   Original(o, l):  o == cursor        （文件偏移必须等于它此刻的文档偏移）
//!   Add(a, l):       等长档要求它正好盖住一个同长的 Original 区间 ——
//!                    由下面的「覆盖计数」统计出来；它自己写进文件的 [cursor, cursor+l)
//!   cursor += l
//! ```
//!
//! `Add` 片段在文档里占着某个位置，而文件里同一位置是它**替换掉的那段原文**。
//! 于是「等长替换」精确地等于：所有 `Add` 片段的长度之和 == 文件里被它们覆盖的总长度，
//! 且没有任何一个 `Original` 片段被平移（上面的 `o == cursor`）。
//!
//! 推导：设 `Add` 片段总长 `A`，文档长度 `L = L_orig_remaining + A`。若 `L == 文件长度`，
//! 则被覆盖掉的原文长度 `R = L_orig_total - L_orig_remaining = L_orig_total - (L - A)
//! = A + (L_orig_total - L) = A`。也就是说**「`L == 文件长度` 且无平移」已经蕴含
//! 「覆盖长度 == `A`」**。于是等长档的判据可以压成两条，而且第二条（无平移）恰好
//! 也是原位写**正确性**的前提：
//!
//! ```text
//! ① 文档长度 == 文件长度
//! ② 每一个 Original 片段的文件偏移 == 它在文档里的偏移
//! ```
//!
//! 这两条都由 [`plan`] 一次遍历算出来 —— **不读字节**（片段序列自带偏移与长度），
//! 所以判断档位本身是 O(片段数)，与文件大小无关。
//!
//! # 两种日志：回滚（等长档，可选）与重做（尾部档，必须）
//!
//! SPEC §6.3 对等长档的要求是「写前日志 + 原位写」。日志的意义是：写到一半崩溃时，
//! 能把**被覆盖掉的原始字节**放回去。本模块的日志是**惰性**的：
//!
//! - 只有 `InPlace` 档且 `--in-place-wal` 打开时才写（默认关，见下）；
//! - 日志文件与目标同目录，名为 `<文件>.pdwal.<pid>`，内容是「被覆盖区间的原始字节」；
//! - 全部写完之后才删掉它 —— 半途崩溃时用户手上还有一份能手工恢复的副本。
//!
//! 为什么**默认关**：写日志的代价是「再写一遍改动字节 + 一次落盘」，而它救的是
//! 「原位写到一半断电」这个很窄的窗口（几毫秒）。而 NFR-2.2 说的是「不留半成品」——
//! 半成品在这里指「文件长度/内容与新文档不符且无法察觉」。原位写不改变文件长度，
//! 崩溃后文件仍然是**一个完整的、语法上合法的**文件，只是少了一两处改动；用户重开
//! 一次就能看出 `is_dirty` 的内容没了。默认关是权衡后的选择，而不是省事 ——
//! 打开它只是 `SaveOptions::write_ahead_log = true` 一个字段。
//!
//! **尾部原位档的日志是另一种东西，而且必须写**（见上文「为什么不原子」）：
//!
//! | | 等长档（`PDCWAL01`，可选） | 尾部档（`PDCWAL02`，必须） |
//! |---|---|---|
//! | 记什么 | 被覆盖的**原文** | 要写的**新字节** + 目标长度 |
//! | 恢复动作 | 把原文放回去（回滚） | 把新字节重放一遍（重做） |
//! | 体量 | 改动字节数 | **delta**（追加 1 字节 = 8+8+4+8+8+1 字节） |
//! | 为什么 | 崩了文件仍然合法，日志只是"能找回来" | 崩了文件**不合法**（半截尾巴/长度不对） |
//!
//! 两种日志都只做"留下可恢复的痕迹"，**不做自动恢复**：格式在
//! `research/NTFS-SAVE-FEATURES.md` §4.1 与本节里写死，恢复是「按格式读一遍再写一遍」。
//!
//! # 全量重写：为什么必须逐段写、为什么必须有进度与取消
//!
//! 1 GiB 的文档若 `read_range(0, len)` 一次性读出来，峰值内存就是 1 GiB ——
//! 这与 SPEC §1.3 的「1 GB 文件内存占用 < 50 MB」直接冲突。所以走
//! [`Document::chunks`] 的 `(来源, 偏移, 长度)` 序列，**一段一段**取字节、
//! 一段一段写出去：每次最多一个 [`WRITE_CHUNK`]（4 MiB）的缓冲。
//!
//! 每写一段：
//!
//! - 用 `done += n` 记已写字节，进度 = `done / total`；
//! - 检查一次取消标志（`AtomicBool`），命中就**删掉临时文件**并返回
//!   [`SaveError::Cancelled`]。目标文件一个字节都没动过 —— 因为全量重写只动临时文件。
//!
//! 这条「按段写」不是实现细节，是可断言的：`rewrite_streams_one_chunk_per_plan_step`
//! 数 `SaveStats::chunks_written` 与 `plan.chunks.len()` 相等，而
//! `rewrite_peak_extra_memory_is_bounded` 用记账分配器量出 1 GiB 文档的峰值额外分配
//! 远小于文件大小。
//!
//! # 磁盘空间预检：为什么必须**在**写之前
//!
//! 需求原文：「全量重写前检查可用空间 ≥ 文件大小；不足时报错并说明差多少」。
//! 写到一半才发现的话，用户已经等了 3 秒，磁盘上还躺着一个 800 MB 的临时文件
//! （我们会删掉它，但那 3 秒白等了）。所以 [`check_space`] 在打开临时文件**之前**跑，
//! 错误消息里带「还差多少字节」。
//!
//! 原位写**不**做空间预检：它只覆盖已有字节，不申请新空间。
//!
//! # 保存之后：文档与文件必须重新对齐
//!
//! 保存成功的定义不是「字节写出去了」，而是**文档状态回到干净**：
//!
//! | 动作 | 为什么必须做 |
//! |---|---|
//! | `AddBuffer::clear_after_save` | 文档内容 == 新文件内容，所有 `Add` 片段都可以重新指向 `Original`，缓冲里再没有活引用（NFR-1.8） |
//! | 片段树换成「单片段指向新文件」 | 若不换，下一次保存的档位判定会看到一堆平移过的片段（见上文），等长档再也用不上 —— 即「保存一次之后，所有后续保存都退化成 O(n)」 |
//! | `Document::mark_saved` | 记下撤销栈位置，`is_dirty()` 变 `false`；**撤销栈保留**（用户还能撤销刚保存的编辑） |
//! | 侧车索引 | 旧侧车的三项信任条件（大小/mtime/首 1 MiB 哈希）几乎必然失配 → 下次打开会静默重建。**代价 O(n)**，但它是**下次打开**付，不是保存路径上付。P5 明确选择「标记失效 + 下次重建」而不是「保存后重建」—— 后者会让保存多出一遍全文扫描（见 [`SaveOutcome::sidecar`]） |
//!
//! # 保存前的状态约束
//!
//! - **有未提交事务** → 先 `end_edit()`。理由：事务里的字节还没进片段树，`chunks()`
//!   看不到它们，直接写会写出一份「少了几处改动」的文件，而用户以为保存成功了。
//! - **只读文档**（`--readonly` / 卷只读 / 文件只读属性）→ 拒绝并说明原因。静默失败
//!   是需求明确禁止的行为。
//!
//! # 一个明确的非目标
//!
//! **另存为（Save As）留给 P6**。本模块的 [`save`] 只写回文档自己的路径；
//! [`save_to_path`] 是给 P6 预留的形状（cross-volume 那一档就是为它准备的），
//! 但 P6 还需要「换编码 / 换行符」那一层转换，不属于 P5。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::document::Document;
use crate::error::CoreError;
use crate::map::SegmentReader;
use crate::piece::Source;
use crate::save::sys::{flush_to_disk, free_space, replace_file, ReplaceMode, Space};
/// 保存路径的系统动作（可用空间 / 落盘 / 原子替换）。
///
/// **单独一个子模块**而不是直接写在 `save.rs` 里：那三个动作是唯一带 `unsafe` 的
/// 地方，收在一处才审得动；而且它们与「四档策略」的正确性无关，只是执行手段。
pub mod sys;

/// 全量重写时每一次 `write` 的上限：4 MiB。
///
/// 三个约束一起定了这个数：
///
/// - **内存**：峰值额外分配 ≈ 一块缓冲。4 MiB 对 1 GiB 文件是 0.4%，与 SPEC §1.3
///   的 50 MB 预算相比可以忽略；
/// - **取消延迟**：每块之间检查一次标志，4 MiB 的顺序写在固态盘上约 1 ms，
///   于是「按 Esc 之后多久真的停」是毫秒级；
/// - **系统调用次数**：1 GiB / 4 MiB = 256 次 `write`，相对于每块的实际 I/O 时间可忽略。
///
/// 取 4 MiB 而不是「一个 mmap 窗口」（1 GiB）：窗口大小是**映射**的口径，
/// 拿来当**写**的块大小等于把 1 GiB 的地址空间使用与内存峰值重新绑回文件大小。
pub const WRITE_CHUNK: u64 = 4 * 1024 * 1024;

/// 等长原位写的写前日志扩展名（见模块文档「写前日志」一节）。
pub const WAL_EXT: &str = "pdwal";

/// 回滚日志的 magic（`PDCWAL01`）：内容是「被覆盖的**原文**」，恢复 = 放回去。
pub const WAL_MAGIC_UNDO: &[u8; 8] = b"PDCWAL01";

/// 重做日志的 magic（`PDCWAL02`）：内容是「要写的**新字节** + 目标长度」，
/// 恢复 = 重放一遍。尾部原位档用这一种（理由见 [`write_redo_log`]）。
pub const WAL_MAGIC_REDO: &[u8; 8] = b"PDCWAL02";

// ── 策略 ──────────────────────────────────────────────────────────────────

/// 本次保存采用的策略（**必须报出来**：需求要求「明确报出用了哪一档、为什么」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveStrategy {
    /// 纯替换（等长）：写前日志 + 原位写，只写改动的字节。
    InPlace,
    /// **只有尾部变了**：文件里 `[P, 文件长度)` 整段可以被丢弃、`[P, 文档长度)` 全由
    /// `Add` 决定 —— 于是就地改写尾部并 `SetEndOfFile`。见模块文档与 [`plan`]。
    TailInPlace,
    /// 全量写临时文件 + 原子替换（长度变化，或无法证明等长）。
    Rewrite,
    /// 兜底/跨卷：与 [`Rewrite`](Self::Rewrite) 同一条路径，但临时文件写在目标那一侧。
    RewriteCrossVolume,
}

impl SaveStrategy {
    /// 稳定名字（诊断、`--json` 与文档表格用它，不可随意改）。
    pub const fn name(self) -> &'static str {
        match self {
            Self::InPlace => "in-place",
            Self::TailInPlace => "tail-in-place",
            Self::Rewrite => "rewrite",
            Self::RewriteCrossVolume => "rewrite-cross-volume",
        }
    }

    /// 是完整从句，可直接进状态栏（「为什么用了这一档」）。
    pub const fn reason(self) -> &'static str {
        match self {
            Self::InPlace => "所有改动等长，只写改动字节",
            Self::TailInPlace => "只有尾部有变化，就地改写尾部",
            Self::Rewrite => "长度有变化，需整份重写",
            Self::RewriteCrossVolume => "临时文件与目标不在同一卷，走跨卷兜底",
        }
    }

    /// 是否要写完整份文档（决定要不要进度、预检、逐段写）。
    pub const fn is_full_rewrite(self) -> bool {
        !self.is_in_place()
    }

    /// 是否**直接改目标文件本身**（`InPlace` / `TailInPlace`）。
    ///
    /// 这条判据只有一个用途，但它很硬：原位档成立的前提是「文件里已经有旧内容」。
    /// 另存到**别的路径**时那个前提不成立（目标可能是空文件、也可能是别的文档），
    /// 按偏移就地写会把无关的字节混进新文件 —— 所以 [`cross_volume_strategy`] 见到
    /// 原位档而路径不同时，会把它升级成 [`SaveStrategy::Rewrite`]。
    pub const fn is_in_place(self) -> bool {
        matches!(self, Self::InPlace | Self::TailInPlace)
    }
}

// ── 计划 ──────────────────────────────────────────────────────────────────

/// 一段要写出去的字节里的一个**来源区间**（`(来源, 来源偏移, 长度)`）。
///
/// 只有**快照保存**（后台线程）需要它：那时没有 `Document` 可以问「文档偏移 X 落在
/// 哪一片」。主线程路径的 `spans` 是空的（`read_range_into` 自己会分派）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriteSpan {
    /// 来源。
    pub source: Source,
    /// 来源内的起始偏移。
    pub offset: u64,
    /// 长度。
    pub len: u64,
}

/// 一段**要写出去**的字节：从文档里 `[doc_offset, doc_offset + len)` 取。
///
/// 「取」的通道由 [`spans`](Self::spans) 或调用方的 `Document` 决定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WritePiece {
    /// 在**文档**里的起始偏移（决定从哪取字节）。
    pub doc_offset: u64,
    /// 在**文件**里的起始偏移（决定写到哪）。
    pub file_offset: u64,
    /// 字节数。
    pub len: u64,
    /// 这一段的来源（等长档：整段同源；全量档：见 `spans`）。
    pub source: Source,
    /// 这一段在来源侧的分段（空 = 由 `Document` 自己分派）。
    ///
    /// 全量重写时按 4 MiB 切，一段里可能既有 `Original` 也有 `Add`；后台线程没有
    /// `Document` 可问，所以必须在计划里就把分段带上。主线程路径留空 —— 让
    /// `Document::read_range_into` 走它自己那条（已经被 P1–P4 测透的）分派。
    pub spans: Vec<WriteSpan>,
}

impl WritePiece {
    /// 一段只有单一来源的写法（等长档与测试用）。
    fn single(doc_offset: u64, file_offset: u64, len: u64, source: Source) -> Self {
        Self {
            doc_offset,
            file_offset,
            len,
            source,
            spans: Vec::new(),
        }
    }
}

/// 一次保存的完整计划：策略 + 要写哪些段。
///
/// # 它是**可断言的中间量**
///
/// 「等长原位写是不是真的只写了改动字节」这个问题，有一个不需要看 I/O 计数的证据：
/// `plan.bytes_to_write()`。单测直接断言它等于改动字节数（`in_place_plan_only_covers_changes`），
/// 基准把同一根数字报出来（`benches/save`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavePlan {
    /// 采用哪一档，以及**为什么**（判据的结果）。
    pub strategy: SaveStrategy,
    /// 要写的段（按文档偏移升序）。`InPlace` / `TailInPlace` 时只含 `Add` 片段覆盖的区间；
    /// 全量重写时是整份文档按 [`WRITE_CHUNK`] 切开后的每一段。
    pub chunks: Vec<WritePiece>,
    /// 文档当前长度。
    pub doc_len: u64,
    /// 保存前文件长度（新文件时为 0）。
    pub file_len: u64,
}

impl SavePlan {
    /// 这次实际要写多少字节。
    pub fn bytes_to_write(&self) -> u64 {
        self.chunks.iter().map(|c| c.len).sum()
    }

    /// 段数（「按段写」的断言用它：段数必须等于实际 `write` 次数）。
    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    /// 一段都没有（空文档的等长档，或文档本来就没变）。
    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    /// 尾部原位档的**改写起点** `P`（文件里从这一字节开始的东西都可以丢）。
    ///
    /// - `Some(P)`：`[P, doc_len)` 要写、`[doc_len, file_len)` 要截掉；
    /// - `None`：不是尾部原位档（诊断与测试用；分档本身只看 [`Self::strategy`]）。
    ///
    /// 纯截断时 `chunks` 是空的，`P` 就是 `doc_len` —— 所以不能用
    /// `chunks.first()` 反推，这里显式处理。
    pub fn tail_from(&self) -> Option<u64> {
        if !matches!(self.strategy, SaveStrategy::TailInPlace) {
            return None;
        }
        Some(
            self.chunks
                .first()
                .map_or(self.doc_len, |c| c.doc_offset),
        )
    }
}

/// 规划一次保存。**不读任何字节**（只看片段序列的偏移与长度），也不碰文件系统。
///
/// 判据见模块文档「为什么等长档要判两件事」。
pub fn plan(doc: &Document, file_len: u64) -> SavePlan {
    let doc_len = doc.committed_len();
    let mut chunks: Vec<WritePiece> = Vec::new();
    let mut cursor = 0u64;
    // 文件侧的游标。与 `cursor` 一起前进，但它是「这一片在原文件里应当落在哪」。
    //
    // `Add` 片段让文档比文件长，`Delete` 让文档比文件短 —— 于是两个游标会偏离。
    // **偏离量为 0** 才允许原位写（见下面 `Original` 分支的注释）。
    //
    // 注意：本函数**只在 `doc_len == file_len` 时才相信游标相等的判据**。
    // 长度不等时一概全量重写，那时 `file_cursor` 只是随着同一步长前进（值不重要）。
    let mut file_cursor = 0u64;
    let mut in_place_ok = doc_len == file_len;
    // ④ 档（[`SaveStrategy::TailInPlace`]）的两条判据，与上面那两条**同时**算出来：
    //
    // - `deviated_at`：文档与文件**第一个**不再逐字节对应的偏移 `P`；
    // - `tail_all_add`：`[P, doc_len)` 里的片段是否**全是 `Add`**（文档尾部不再引用原文）。
    //
    // 两条都成 + `P <= file_len`，就说明「文件里 `[P, file_len)` 这一整段可以随便丢，
    // 文档尾部要的字节全在内存里」—— 于是可以就地改写尾部，不必整份重写。
    // 这就是 1 GiB 文件末尾追加一个字节从 1.6 s 变成 0.7 ms 的全部秘密：
    // **不需要任何文件系统特性**，只需要把"长度变了"这件事再分一次类。
    let mut deviated_at: Option<u64> = None;
    let mut tail_all_add = true;

    for piece in doc.chunks(0, doc_len) {
        let len = u64::from(piece.len);
        match piece.source {
            Source::Original => {
                // 文件偏移必须等于**文件游标**（平移量为 0）。
                //
                // # 这一段判断为什么这么保守（被测试抓出来过一次）
                //
                // 第一版写的是 `piece.offset == cursor`，看起来对 —— `cursor` 正是这一片
                // 在文档里的起点。但**文档偏移不等于文件偏移**：`Original` 片段引用的是
                // 原文件里的一段，它的 `piece.offset` 是**来源偏移**，只有「文件被切成
                // 若干片、中间没有插入/删除过」时它才恰好等于文档偏移。
                //
                // 反例（`in_place_requires_unchanged_translation`）：
                // 删掉文本中间一段之后，后面的 `Original` 片段在文档里左移了，
                // 可它在**文件里**的位置没变 —— 于是 `piece.offset > file_cursor`，
                // 原位写会把它写到文件里更靠后的位置，中间那几个字节就留在文件里了。
                // 实测症状：保存结果里偏移 4 处多出一个 `Y`（那是被挤出来的旧字节）。
                //
                // 正确的判据是「文件偏移与文档偏移的**累计差**恒为 0」：这一片的
                // 文件起点（`piece.offset`）必须等于累计到这一片为止的**文件游标**。
                // 两者在纯等长替换时总是相等；一旦被插入/删除打散过，就不等了。
                if piece.offset != file_cursor {
                    in_place_ok = false;
                    if deviated_at.is_none() {
                        // 偏离点自身就是一片 `Original`：尾部当然不是「纯 Add」。
                        deviated_at = Some(cursor);
                        tail_all_add = false;
                    } else {
                        tail_all_add = false;
                    }
                } else if deviated_at.is_some() {
                    // 平移量对，但它出现在偏离点之后 —— 尾部仍引用着原文（要搬，不是写）。
                    tail_all_add = false;
                }
            }
            Source::Add => {
                // 等长档的写目标：文档的 [cursor, cursor+len) —— 那里原本是它替换掉的原文。
                // 文件游标同步前进（`Add` 在文件里占的也是这么长，等长档的前提）。
                //
                // `spans` 也要填：后台线程的 `save_snapshot` 走同一份计划，而它在快照上
                // 无法自己查「这个文档偏移落在哪一片」。等长档的 `Add` 段整段同源，
                // 所以这里只有一项 —— 而 `Original` 段不写文件，不需要 spans。
                if deviated_at.is_none() {
                    deviated_at = Some(cursor);
                }
                chunks.push(WritePiece {
                    doc_offset: cursor,
                    file_offset: cursor,
                    len,
                    source: Source::Add,
                    spans: vec![WriteSpan {
                        source: Source::Add,
                        offset: piece.offset,
                        len,
                    }],
                });
            }
        }
        cursor += len;
        file_cursor += len;
    }
    // `cursor` 一定等于 `doc_len`（`chunks` 覆盖全文）；这一句是给读代码的人一个证据。
    debug_assert_eq!(cursor, doc_len, "chunks 必须覆盖整份文档");

    if in_place_ok {
        return SavePlan {
            strategy: SaveStrategy::InPlace,
            chunks,
            doc_len,
            file_len,
        };
    }
    // ④ 尾部原位。
    //
    // `deviated_at == None` 表示「全文都还逐字节对应原文件」—— 那时 `doc_len < file_len`
    // 就是纯截断，这种情形**故意不接**，理由见下面 `doc_len >= file_len` 那一行。
    let deviated = deviated_at.unwrap_or(doc_len);
    //
    // # 为什么要求 `doc_len >= file_len`（只增不减）
    //
    // 缩长度要 `SetEndOfFile`，而**被映射的文件拒绝这一步**：本进程的 `SegmentedMap`
    // 正开着这个文件（编辑器的整个读取路径都靠它），NTFS 直接返回
    // `ERROR_USER_MAPPED_FILE`（实测 os error **1224**，
    // `deleting_at_eof_stays_on_the_rewrite_tier` 钉着这条）。
    //
    // 想接它就得让 UI 线程与保存线程做一次"交出映射"的握手，而保存线程**无法**替 UI
    // 线程放掉映射（那是 `&mut Document` 才有的能力）—— 用户只要在保存期间滚动一下，
    // 握手就白做。所以纯截断先留在全量档：它 O(n)，但正确、可取消、永不与读路径打架。
    // （实测截断本身只要 0.0007 s，见 `research/NTFS-SAVE-FEATURES.md` §4 —— 这笔账
    // 记在"将来做映射握手"那一栏，不是忘了。）
    if tail_all_add && deviated <= file_len && doc_len >= file_len {
        debug_assert!(
            chunks.iter().all(|c| c.doc_offset >= deviated),
            "尾部原位档的段必须全部落在偏离点之后"
        );
        return SavePlan {
            strategy: SaveStrategy::TailInPlace,
            chunks,
            doc_len,
            file_len,
        };
    }
    SavePlan {
        strategy: SaveStrategy::Rewrite,
        chunks: rewrite_plan(doc_len),
        doc_len,
        file_len,
    }
}

/// 全量重写的段序列：把 `[0, doc_len)` 按 [`WRITE_CHUNK`] 切开。
///
/// 切的粒度**只与字节位置有关**，与片段边界无关 —— 因为每一段都要走一次
/// 「按文档偏移取一段」（`read_range_into` 内部本来就会处理跨片段），
/// 而按片段边界切会让「1 个片段 + 1 处插入」产生 3 段、每段大小随编辑位置乱跳，
/// 进度条会跳。按固定大小切则进度是均匀的。
///
/// `spans` 留空：主线程路径让 `Document` 自己分派。后台线程要的那一版见
/// [`rewrite_plan_with_spans`]。
fn rewrite_plan(doc_len: u64) -> Vec<WritePiece> {
    let mut out = Vec::with_capacity((doc_len / WRITE_CHUNK) as usize + 1);
    let mut at = 0u64;
    while at < doc_len {
        let len = (doc_len - at).min(WRITE_CHUNK);
        // 全量重写时这一段的**来源**不重要（两种来源都可能在同一段里），
        // 取字节走的是 `Document::read_range_into`，它自己按片段分派。
        // 字段仍然填一个确定值，让 `WritePiece` 的相等比较可复现。
        out.push(WritePiece::single(at, at, len, Source::Original));
        at += len;
    }
    out
}

/// 全量重写的段序列 + **来源分段**（后台线程的 `save_snapshot` 用它）。
///
/// 与 [`rewrite_plan`] 切法完全相同（按 [`WRITE_CHUNK`]），区别只有一项：
/// 每一段都带上「哪些字节来自 `Original`、哪些来自 `Add`」。后台线程没有 `Document`，
/// 拿不到这份映射，所以必须在计划阶段算好。
///
/// 复杂度 `O(片段数 + 段数)`：片段序列走一遍，边切边记。
pub fn rewrite_plan_with_spans(doc: &Document) -> Vec<WritePiece> {
    let doc_len = doc.committed_len();
    let mut out: Vec<WritePiece> = Vec::new();
    let mut chunk_at = 0u64;
    let mut cur = WritePiece::single(0, 0, 0, Source::Original);
    let mut doc_at = 0u64;
    for piece in doc.chunks(0, doc_len) {
        let mut offset = piece.offset;
        let mut remaining = u64::from(piece.len);
        while remaining > 0 {
            if cur.len == WRITE_CHUNK {
                out.push(std::mem::replace(
                    &mut cur,
                    WritePiece::single(chunk_at, chunk_at, 0, Source::Original),
                ));
            }
            let take = remaining.min(WRITE_CHUNK - cur.len);
            cur.spans.push(WriteSpan {
                source: piece.source,
                offset,
                len: take,
            });
            cur.len += take;
            chunk_at += take;
            doc_at += take;
            offset += take;
            remaining -= take;
        }
    }
    if cur.len > 0 {
        out.push(cur);
    }
    debug_assert_eq!(doc_at, doc_len, "分段计划必须覆盖整份文档");
    out
}

// ── 进度与统计 ────────────────────────────────────────────────────────────

/// 保存进度回调。返回后保存继续；想取消就置 [`CancelFlag`]。
///
/// 为什么是「回调」而不是「返回一个迭代器让调用方推进」：保存是**后台线程**里跑的
/// （见 shell 的 `save_worker`），主线程只轮询共享状态。回调让后台线程保持
/// 「一条直线」，进度在回调里写进 `Arc<Mutex<..>>`，主线程读它画状态栏。
pub type SaveProgress<'a> = dyn FnMut(&SaveReport) + Send + 'a;

/// 取消标志（`Arc` 共享给别的线程，一处置位、保存线程在下一块之前看到）。
///
/// 用 `AtomicBool` 而不是 channel：置位是**幂等**的，也不需要「等对方收下」。
/// 取消之后保存线程必须自己清理临时文件 —— 那是保存线程的职责，因为只有它知道
/// 临时文件叫什么。
pub type CancelFlag = AtomicBool;

/// 一次保存的实测数字（进度回调与返回值共用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SaveReport {
    /// 总字节数（`plan.bytes_to_write()`）。
    pub total: u64,
    /// 已写字节数。
    pub done: u64,
    /// 已写段数。
    pub chunks_done: usize,
    /// 总段数。
    pub chunks_total: usize,
}

impl SaveReport {
    /// 进度百分比（0–100）。`total == 0` 时按 100 算（空文档的保存是瞬间完成的）。
    pub fn percent(&self) -> u32 {
        if self.total == 0 {
            return 100;
        }
        // 用 u128 避免 `done * 100` 在超大文件上溢出（16 EB × 100 才溢出 u64，
        // 但这个乘法在热路径上，不值得赌）。
        ((u128::from(self.done) * 100 / u128::from(self.total)) as u32).min(100)
    }
}

/// 侧车索引在保存后的处置方式（见模块文档「保存之后」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidecarDisposition {
    /// 旧侧车已删除：下次打开会重建。**当前会话里已建好的索引仍然可用**
    /// （它描述的正是被写出去的那份内容）。
    ///
    /// 为什么不再当场重建：重建要扫全文（1 GiB ≈ 150–250 ms），而保存本身可能
    /// 只有几微秒（等长档）。把它塞进保存路径会让「改一个字节按 Ctrl+S」变成
    /// 一次全文扫描 —— 那是 P4a 刚消灭掉的那类成本。
    Invalidated,
    /// 侧车本来就不存在（或删不掉）—— 与 `Invalidated` 同一后果，但如实区分。
    Absent,
}

impl SidecarDisposition {
    /// 稳定名字（诊断用）。
    pub const fn name(self) -> &'static str {
        match self {
            Self::Invalidated => "invalidated",
            Self::Absent => "absent",
        }
    }
}

/// 一次成功保存的结果。
#[derive(Debug, Clone)]
pub struct SaveOutcome {
    /// 采用哪一档。
    pub strategy: SaveStrategy,
    /// 原子替换用了哪条 API（等长档为 `None`：它不替换）。
    pub replace_mode: Option<ReplaceMode>,
    /// 文件长度变化（`新 - 旧`）。
    pub len_delta: i64,
    /// 实际写出去了多少字节。
    pub bytes_written: u64,
    /// 写了多少段（== 实际 `write` 次数，`rewrite_streams_one_chunk_per_plan_step` 断言它）。
    pub chunks_written: usize,
    /// 写前日志是否真的写了（等长档且选项打开时才为 `true`）。
    pub wal_written: bool,
    /// 侧车怎么处置的。
    pub sidecar: SidecarDisposition,
    /// 耗时（µs，含落盘与原子替换）。
    pub elapsed_us: u64,
    /// 保存之后的文档长度。
    pub doc_len: u64,
    /// 保存之后的文件长度（应当等于 `doc_len`）。
    pub file_len: u64,
}

/// 保存选项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SaveOptions {
    /// 等长原位写时是否写写前日志（`<文件>.pdwal`）。默认关，理由见模块文档。
    pub write_ahead_log: bool,
    /// 是否在保存后删除旧侧车（默认 `true`：旧侧车描述的是旧文件）。
    ///
    /// 关掉它只对「我确定内容没变」的调用方有意义（例如一次失败的保存重试）。
    pub invalidate_sidecar: bool,
}

impl SaveOptions {
    /// 默认选项：不写日志、失效侧车。
    pub const fn new() -> Self {
        Self {
            write_ahead_log: false,
            invalidate_sidecar: true,
        }
    }

    /// 打开写前日志。
    pub const fn with_wal(mut self, yes: bool) -> Self {
        self.write_ahead_log = yes;
        self
    }
}

impl Default for SaveOptions {
    fn default() -> Self {
        Self::new()
    }
}

// ── 错误 ──────────────────────────────────────────────────────────────────

/// 保存失败的原因。**每一种都要给出可读的中文消息**（需求：不静默失败）。
#[derive(Debug)]
pub enum SaveError {
    /// 文档以只读方式打开，拒绝保存。
    ReadOnly {
        /// 路径（给消息用）。
        path: String,
    },
    /// 磁盘空间不足（全量重写前的预检）。
    ///
    /// 带 `need` / `free` 两个真实数字：需求要求「说明差多少」。
    NoSpace {
        /// 需要多少字节（= 文档长度）。
        need: u64,
        /// 还剩多少字节。
        free: u64,
        /// 目标路径。
        path: String,
    },
    /// 被取消（用户按了 Esc）。目标文件**一个字节都没动过**，临时文件已删。
    Cancelled,
    /// 底层 I/O 失败（权限、只读属性、路径不存在……）。消息里说清是哪一步。
    Io {
        /// 失败的步骤（「写临时文件」「落盘」「原子替换」「写回原位」……）。
        step: &'static str,
        /// 目标路径。
        path: String,
        /// 底层错误。
        source: std::io::Error,
    },
    /// 核心层拒绝（`Document` 的状态不允许保存）。
    Core(CoreError),
}

impl SaveError {
    /// 是不是「用户主动取消」。
    pub const fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled)
    }

    /// 给状态栏用的一句话（简体中文）。
    ///
    /// 状态栏很窄（本机 200% 缩放下约 71 个码元），所以这里刻意短：
    /// 先说**结论**，再说原因。完整版本在 `Display` 里。
    pub fn short(&self) -> String {
        match self {
            Self::ReadOnly { .. } => "只读文档不能保存".into(),
            Self::NoSpace { need, free, .. } => {
                format!("磁盘空间不足：还差 {}", human_bytes(need.saturating_sub(*free)))
            }
            Self::Cancelled => "保存已取消".into(),
            Self::Io { step, source, .. } => format!("{step}失败：{source}"),
            Self::Core(e) => format!("保存被拒绝：{e}"),
        }
    }
}

impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ReadOnly { path } => write!(
                f,
                "{path} 是只读文档（--readonly），不能保存；请去掉 --readonly 重新打开"
            ),
            Self::NoSpace { need, free, path } => write!(
                f,
                "磁盘空间不足：保存 {path} 需要 {}，目标卷只剩 {}（还差 {}）",
                human_bytes(*need),
                human_bytes(*free),
                human_bytes(need.saturating_sub(*free))
            ),
            Self::Cancelled => write!(f, "保存已取消：目标文件未改动，临时文件已清理"),
            Self::Io { step, path, source } => {
                write!(f, "{step}失败 {path}：{source}")
            }
            Self::Core(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for SaveError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Core(e) => Some(e),
            _ => None,
        }
    }
}

impl From<CoreError> for SaveError {
    fn from(e: CoreError) -> Self {
        Self::Core(e)
    }
}

/// 字节数的人读形式（`1.0 GiB` / `250.3 MiB` / `12 字节`）。
///
/// 为什么不用 `{:.1} MiB` 直接格式化：需求要求错误消息里「说明差多少」，
/// 而 `1048576` 这种数字在错误里没人愿意心算。传完整的 `Display` 版本给日志，
/// 再把短句给状态栏。
pub fn human_bytes(n: u64) -> String {
    const UNITS: [(&str, u64); 3] = [
        ("GiB", 1 << 30),
        ("MiB", 1 << 20),
        ("KiB", 1 << 10),
    ];
    for (name, size) in UNITS {
        if n >= size {
            // 一位小数足够：用户要知道的是「还差 800 MB」还是「还差 80 MB」。
            return format!("{:.1} {name}", n as f64 / size as f64);
        }
    }
    format!("{n} 字节")
}

// ── 保存 ──────────────────────────────────────────────────────────────────

/// 保存文档到**它自己的路径**（`Ctrl+S` 走这条）。
///
/// 步骤（顺序不可换，每一步的理由见模块文档）：
///
/// ```text
/// ① 只读检查
/// ② end_edit()：先提交未提交事务（否则写出去的少了几处改动）
/// ③ plan()：判档 + 算要写哪些段（不读字节）
/// ④ InPlace  → 写前日志（可选）→ 原位写 → 逐段进度
///    Rewrite → 空间预检 → 临时文件 → 逐段写 → 落盘 → 原子替换
/// ⑤ 成功才回写文档状态：清缓冲、片段树指向新文件、mark_saved、失效侧车
/// ```
///
/// `progress` 在每一段写完之后被调用一次（空文档不调用）。
pub fn save(
    doc: &mut Document,
    options: SaveOptions,
    cancel: &CancelFlag,
    progress: &mut SaveProgress<'_>,
) -> Result<SaveOutcome, SaveError> {
    let path = doc.path().to_path_buf();
    save_to_path(doc, &path, options, cancel, progress)
}

/// 保存到 `target`。
///
/// P5 的 `Ctrl+S` 传的就是 `doc.path()`（与 [`save`] 等价）。这个入口留给 P6 的
/// **另存为**：它需要「写到一个新路径、成功后把文档移到那里」的语义 ——
/// 而那正是本函数的形状。P6 还欠一层「换编码 / 换行符」，所以本阶段**不接 UI**。
pub fn save_to_path(
    doc: &mut Document,
    target: &Path,
    options: SaveOptions,
    cancel: &CancelFlag,
    progress: &mut SaveProgress<'_>,
) -> Result<SaveOutcome, SaveError> {
    let started = std::time::Instant::now();
    // ① 只读文档拒绝保存。**在 `end_edit` 之前**判：只读文档本来就不该有待提交事务，
    //    但顺序写对能让「拒绝」这件事不产生任何副作用（一个字节的状态都没改）。
    if doc.options().read_only {
        return Err(SaveError::ReadOnly {
            path: target.display().to_string(),
        });
    }
    // ② 先提交。`end_edit` 的返回值不用：这里是「把手上的东西落完」，不是「报告一次编辑」。
    doc.end_edit();

    let file_len = file_len_of(target);
    // ③ 规划（不读字节）。
    let plan = plan(doc, file_len);
    let total = plan.bytes_to_write();
    let report = SaveReport {
        total,
        done: 0,
        chunks_done: 0,
        chunks_total: plan.chunk_count(),
    };

    // ④ 两条互斥的执行路径。返回值统一成五元组，让 ⑤ 只有一份代码。
    //
    // 策略在这里**可能被改写一档**：另存到别的卷时临时文件与目标不同卷，
    // `ReplaceFileW` 做不到原子替换 —— 那是 `RewriteCrossVolume` 存在的全部理由
    // （见 [`cross_volume_strategy`]）。
    let strategy = cross_volume_strategy(plan.strategy, doc.path(), target);
    let written: Written = match strategy {
        SaveStrategy::InPlace => {
            write_in_place(doc, target, &plan, options, cancel, progress, report)?
        }
        SaveStrategy::TailInPlace => {
            write_tail_in_place(doc, target, &plan, options, cancel, progress, report)?
        }
        _ => write_rewrite(doc, target, &plan, cancel, progress, report)?,
    };

    // ⑤ 只有走到这里才动文档状态。**失败路径上文档仍然 dirty**（需求：失败不静默、
    //    文档保持 dirty），目标文件也没变。
    let old_len = file_len;
    doc.adopt_saved_file(exact_path(target, &doc.path()));

    let new_len = file_len_of(target);
    let sidecar = if options.invalidate_sidecar {
        invalidate_sidecar(target)
    } else {
        SidecarDisposition::Absent
    };

    Ok(SaveOutcome {
        strategy,
        replace_mode: written.replace_mode,
        len_delta: new_len as i64 - old_len as i64,
        bytes_written: written.bytes,
        chunks_written: written.chunks,
        wal_written: written.wal,
        sidecar,
        elapsed_us: started.elapsed().as_micros() as u64,
        doc_len: doc.committed_len(),
        file_len: new_len,
    })
}

/// 另存为（P6）：写到 `target`，成功后文档的 `path()` **变成** `target`。
///
/// 与 [`save_to_path`] 的区别只有三处，每一处都是「另存为」这个语义要求的：
///
/// | # | 差异 | 为什么 |
/// |---|---|---|
/// | ① | `path()` 变成 `target` | 状态栏文件名、标题栏、下一次 `Ctrl+S` 都要跟着变（需求原文） |
/// | ② | **清空撤销栈** | 撤销栈的逆操作引用旧文件的字节区间，换文件后它们无效（见 [`Document::adopt_saved_file_with`]） |
/// | ③ | 目标已存在 → 直接覆盖 | 「目标存在」由**系统对话框**先问过用户（`OFN_OVERWRITEPROMPT`）；`--save-as` 是脚本入口，脚本要的就是覆盖 |
///
/// # 为什么是独立的一份收口，而不是「`save_to_path` 之后改路径」
///
/// 那样 `path()` 会在「文档已按旧路径收口」之后再被改一次，而收口顺序
/// （缓冲 → 映射 → 片段树 → 保存点）在两次之间会短暂地彼此不一致。另存为只需要
/// 一次收口。代价是二十来行与 `save_to_path` 平行的尾段 —— 比一个隐式状态机好审。
///
/// 写字节的部分**完全复用**（[`write_rewrite`] / [`write_in_place`]），所以「另存为
/// 写出去的字节对不对」与「保存写出去的字节对不对」是同一份代码、同一批测试。
pub fn save_as(
    doc: &mut Document,
    target: &Path,
    options: SaveOptions,
    cancel: &CancelFlag,
    progress: &mut SaveProgress<'_>,
) -> Result<SaveOutcome, SaveError> {
    let started = std::time::Instant::now();
    // ① 只读拒绝（理由与 `save_to_path` 相同：拒绝不产生任何副作用）。
    if doc.options().read_only {
        return Err(SaveError::ReadOnly {
            path: target.display().to_string(),
        });
    }
    doc.end_edit();

    let file_len = file_len_of(target);
    let plan = plan(doc, file_len);
    let report = SaveReport {
        total: plan.bytes_to_write(),
        done: 0,
        chunks_done: 0,
        chunks_total: plan.chunk_count(),
    };
    let strategy = cross_volume_strategy(plan.strategy, doc.path(), target);
    let written = match strategy {
        SaveStrategy::InPlace => {
            write_in_place(doc, target, &plan, options, cancel, progress, report)?
        }
        SaveStrategy::TailInPlace => {
            write_tail_in_place(doc, target, &plan, options, cancel, progress, report)?
        }
        _ => write_rewrite(doc, target, &plan, cancel, progress, report)?,
    };

    // ② 收口：路径换成新路径，撤销栈丢掉（理由见函数文档 ②）。
    doc.adopt_saved_file_with(Some(target.to_path_buf()), false);

    let new_len = file_len_of(target);
    let sidecar = if options.invalidate_sidecar {
        invalidate_sidecar(target)
    } else {
        SidecarDisposition::Absent
    };
    Ok(SaveOutcome {
        strategy,
        replace_mode: written.replace_mode,
        len_delta: new_len as i64 - file_len as i64,
        bytes_written: written.bytes,
        chunks_written: written.chunks,
        wal_written: written.wal,
        sidecar,
        elapsed_us: started.elapsed().as_micros() as u64,
        doc_len: doc.committed_len(),
        file_len: new_len,
    })
}

/// 判据：本次保存要不要走**跨卷兜底档**。
///
/// # 为什么必须判、而且必须在这里判
///
/// 原子替换（`ReplaceFileW` / `MoveFileExW`）的原子性来自「只改目录项」。临时文件
/// 与目标**不在同一个卷**时内核做不到这一点 —— 所以 [`tmp_path_for`] 永远把临时文件
/// 写在目标同目录，那样本来就不会跨卷。
///
/// 那这一档存在的意义是什么？**如实说：它是「另存到别的盘」时的诊断标签，
/// 不是一条不同的执行路径。** 规则是：这次保存的**字节来源**（`from`，文档原来的
/// 路径）与**去向**（`to`）不同卷时打上 `RewriteCrossVolume` —— 因为这次保存确实
/// 跨了卷（读旧卷的字节、写新卷的临时文件），进度与耗时的口径与同卷全量重写不同。
///
/// 判错这一档不会写坏任何字节（两档共用 [`write_rewrite`]），只是状态栏的理由
/// 会说得不准。所以这里宁可保守：路径规范化取不到卷时**当作同卷**（少报跨卷），
/// 而不是把一个本机正常的保存说成跨卷。
///
/// 等长档（`InPlace`）在「目标不是自己」时**一律升级成全量档**：原位写要求目标文件
/// 里已经有「旧内容」，而另存为的目标可能根本不存在或装着别的内容 ——
/// 按偏移覆盖会把旧文件的字节混进新文件里（测试 `save_as_never_uses_in_place` 钉它）。
pub fn cross_volume_strategy(planned: SaveStrategy, from: &Path, to: &Path) -> SaveStrategy {
    if planned.is_in_place() {
        return if same_path(from, to) {
            planned
        } else {
            SaveStrategy::Rewrite
        };
    }
    if same_volume(from, to) {
        planned
    } else {
        SaveStrategy::RewriteCrossVolume
    }
}

/// 两个路径是不是同一个文件（先按字面、再按规范化形式比，大小写不敏感）。
fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    let norm = |p: &Path| {
        p.canonicalize()
            .unwrap_or_else(|_| p.to_path_buf())
            .to_string_lossy()
            // Windows 路径大小写不敏感（`C:\A.TXT` 与 `c:\a.txt` 是同一个文件）。
            .to_lowercase()
    };
    norm(a) == norm(b)
}

/// 两个路径是否在同一个卷上。
///
/// 用规范化路径的**前缀**判卷：Windows 上卷标识就是 `C:` / `\\server\share` /
/// `\\?\Volume{…}` 这一段。
fn same_volume(a: &Path, b: &Path) -> bool {
    fn volume_of(p: &Path) -> Option<String> {
        let s = normalized_str(p);
        // 扩展路径前缀：`\\?\C:\x` / `\\?\UNC\server\share\x` / `\\?\Volume{guid}\x`
        let rest = s.strip_prefix(r"\\?\").unwrap_or(&s);
        if let Some(unc) = rest.strip_prefix("UNC\\") {
            let mut it = unc.splitn(3, '\\');
            let server = it.next()?;
            let share = it.next()?;
            return Some(format!("unc:{server}\\{share}").to_lowercase());
        }
        if let Some(volume) = rest.strip_prefix("Volume{") {
            // 卷 GUID 形式（挂载点 / 无盘符的卷）：`{guid}` 整段就是卷标识 ——
            // 它**必须**保留，否则所有卷 GUID 路径都会被算成同一个卷（而它们当然不是）。
            let end = volume.find('}')?;
            return Some(format!("vol:{}", &volume[..end]).to_lowercase());
        }
        if let Some(i) = rest.find('\\') {
            return Some(rest[..i].to_lowercase());
        }
        Some(rest.to_lowercase())
    }
    match (volume_of(a), volume_of(b)) {
        (Some(x), Some(y)) => x == y,
        _ => true,
    }
}

/// 路径的「可比较的字符串形式」：先 `canonicalize`，取不到就用 `绝对化` 的兜底。
///
/// # 为什么要有兜底
///
/// `canonicalize` 对**不存在的路径**在 Windows 上会失败，而另存为的典型情形正是
/// 「目标还不存在」。若在那种情形下退回原样的相对路径，`F:\a\x.txt` 与 `a\x.txt`
/// 会被判成不同卷 —— 每一次第一次另存为都会显示「跨卷兜底」，那是在骗用户。
///
/// 兜底两步：① 已经是绝对路径就用它；② 否则拼上当前目录。都不做 I/O 之外的事。
fn normalized_str(p: &Path) -> String {
    if let Ok(c) = p.canonicalize() {
        return c.to_string_lossy().into_owned();
    }
    if p.is_absolute() {
        return p.to_string_lossy().into_owned();
    }
    match std::env::current_dir() {
        Ok(cwd) => cwd.join(p).to_string_lossy().into_owned(),
        Err(_) => p.to_string_lossy().into_owned(),
    }
}

/// 执行路径的返回：写了多少、几段、用了哪条替换 API、有没有写日志。
struct Written {
    bytes: u64,
    chunks: usize,
    wal: bool,
    replace_mode: Option<ReplaceMode>,
}

/// 目标路径规范化：`save` 走 `doc.path()` 时不要多一次分配与比较。
///
/// 为什么不直接 `target.to_path_buf()`：`adopt_saved_file` 只在**同一路径**时才换
/// 映射与片段树；`另存为`（P6）走的是另一个分支。这里保持一个显式的判断点，
/// 免得将来 P6 接上时忘了「文档现在属于哪个文件」这件事。
fn exact_path(target: &Path, current: &Path) -> Option<PathBuf> {
    (target == current).then(|| target.to_path_buf())
}

/// 全量重写：临时文件 → 逐段写 → 落盘 → 原子替换。
fn write_rewrite(
    doc: &mut Document,
    target: &Path,
    plan: &SavePlan,
    cancel: &CancelFlag,
    progress: &mut SaveProgress<'_>,
    report: SaveReport,
) -> Result<Written, SaveError> {
    let mut src = DocSource { doc };
    write_segments_rewrite(target, &plan.chunks, plan.doc_len, &mut src, cancel, progress, report)
}

/// 等长原位写（`Document` 路径）。
fn write_in_place(
    doc: &mut Document,
    target: &Path,
    plan: &SavePlan,
    options: SaveOptions,
    cancel: &CancelFlag,
    progress: &mut SaveProgress<'_>,
    report: SaveReport,
) -> Result<Written, SaveError> {
    let mut src = DocSource { doc };
    write_segments_in_place(
        target,
        &plan.chunks,
        &mut src,
        options,
        InPlaceKind::Equal,
        plan.doc_len,
        cancel,
        progress,
        report,
    )
}

/// 尾部原位写（`Document` 路径）：只改写尾部 + 设长度，日志是重做日志。
fn write_tail_in_place(
    doc: &mut Document,
    target: &Path,
    plan: &SavePlan,
    options: SaveOptions,
    cancel: &CancelFlag,
    progress: &mut SaveProgress<'_>,
    report: SaveReport,
) -> Result<Written, SaveError> {
    let mut src = DocSource { doc };
    write_segments_in_place(
        target,
        &plan.chunks,
        &mut src,
        options,
        InPlaceKind::Tail,
        plan.doc_len,
        cancel,
        progress,
        report,
    )
}

/// 全量重写的**段级**实现：两条路径（`Document` / 快照）共用。
///
/// # 写侧用 `NO_BUFFERING`（实测 1 GiB 1.224 s → 0.679 s）
///
/// 见 [`sys::create_sequential_write`]。这里的全部额外工作是**对齐**：
///
/// - 每一段的**文件偏移**必须是 [`WRITE_ALIGN`] 的整数倍 —— 由 [`rewrite_plan`]
///   按 `WRITE_CHUNK`（4 MiB）切段保证；
/// - 每一段的**长度**也必须是整数倍，只有最后一段可能不是。它的处理是
///   「把缓冲补零到整数倍 → 写 → `SetEndOfFile(doc_len)` 把补的那几个字节截掉」。
///   报出去的 `bytes_written` 仍然是**真实字节数**，不含补零。
///
/// 少数过滤器/重定向器会直接把 `NO_BUFFERING` 的对齐要求当成参数错误，
/// 那时退回缓冲写并从 0 重写（`SaveError` 里不会出现这件事 —— 它是内部的降级）。
fn write_segments_rewrite(
    target: &Path,
    chunks: &[WritePiece],
    doc_len: u64,
    src: &mut dyn ByteSource,
    cancel: &CancelFlag,
    progress: &mut SaveProgress<'_>,
    mut report: SaveReport,
) -> Result<Written, SaveError> {
    // ── 空间预检（需求原文：写之前检查、不足时报错并说明差多少）────────────
    check_space(target, doc_len)?;

    let tmp = tmp_path_for(target);
    // 上一轮崩溃留下的同名临时文件：先删。删不掉不算错误（下面会覆盖它）。
    let _ = std::fs::remove_file(&tmp);

    let (mut file, mut unbuffered) =
        sys::create_sequential_write(&tmp).map_err(|e| SaveError::Io {
            step: "创建临时文件",
            path: tmp.display().to_string(),
            source: preserve(e, &tmp),
        })?;

    // ── 逐段写 ─────────────────────────────────────────────────────────
    //
    // # 为什么要在这里检查取消
    //
    // 每块 4 MiB（`WRITE_CHUNK`），取消响应延迟就是「一块的顺序写」。若改成
    // 「每行检查一次」，一次 1 GiB 的保存要多几百万次原子读（那比写本身还贵）；
    // 若只在开始检查一次，用户按 Esc 之后要等整份文件写完才停。
    //
    // # 为什么是 `loop`（最多转两圈）
    //
    // 第一圈 `NO_BUFFERING`。只有「对齐被拒」这一种错误值得退回重来：
    // 那时文件里可能已经写进去一截，所以重来要**从 0 开始**（句柄重新
    // `create` 会截断），并把这轮读过的字节再读一遍 —— 罕见路径，正确性优先。
    let mut buf: Vec<u8> = Vec::with_capacity(WRITE_CHUNK as usize);
    let (written, chunks_done) = 'attempt: loop {
        let mut written = 0u64;
        let mut chunks_done = 0usize;
        // 补零只可能发生在最后一段；记下来，写完要截掉。
        let mut padded = false;

        for piece in chunks {
            if cancel.load(Ordering::Relaxed) {
                drop(file);
                let _ = std::fs::remove_file(&tmp);
                return Err(SaveError::Cancelled);
            }
            buf.clear();
            let n = src.fill(piece, &mut buf).map_err(|e| {
                // 读不出来也是失败：临时文件必须删掉（否则下次「创建临时文件」会撞上一个
                // 半截的文件，而重新创建会截断它 —— 那就是静默的错内容）。
                let _ = std::fs::remove_file(&tmp);
                SaveError::Io {
                    step: "读取文档字节",
                    path: target.display().to_string(),
                    source: std::io::Error::other(e.to_string()),
                }
            })?;
            let mut len = n;
            if unbuffered && (len as u64) % sys::WRITE_ALIGN != 0 {
                // 只有最后一段会走到这里（前面每段都是 WRITE_CHUNK 的整数倍）。
                let padded_len = (((len as u64) / sys::WRITE_ALIGN + 1) * sys::WRITE_ALIGN) as usize;
                debug_assert!(padded_len <= WRITE_CHUNK as usize, "补零不得超过块大小");
                buf.resize(padded_len, 0);
                len = padded_len;
                padded = true;
            }
            if let Err(e) = file.write_all(&buf[..len]) {
                if unbuffered && sys::is_alignment_error(&e) {
                    // 这次保存的这台机器不吃 `NO_BUFFERING`：退回缓冲，从 0 重来。
                    drop(file);
                    file = std::fs::File::create(&tmp).map_err(|e| SaveError::Io {
                        step: "创建临时文件",
                        path: tmp.display().to_string(),
                        source: preserve(e, &tmp),
                    })?;
                    unbuffered = false;
                    report.done = 0;
                    report.chunks_done = 0;
                    progress(&report);
                    continue 'attempt;
                }
                let _ = std::fs::remove_file(&tmp);
                return Err(SaveError::Io {
                    step: "写临时文件",
                    path: tmp.display().to_string(),
                    source: preserve(e, &tmp),
                });
            }
            written += n as u64;
            chunks_done += 1;
            report.done = written;
            report.chunks_done = chunks_done;
            progress(&report);
        }

        // 把补到 4 KiB 的那几个零字节截掉（长度必须精确等于 doc_len）。
        if padded {
            file.set_len(doc_len).map_err(|e| {
                let _ = std::fs::remove_file(&tmp);
                SaveError::Io {
                    step: "截掉补齐的尾部",
                    path: tmp.display().to_string(),
                    source: preserve(e, &tmp),
                }
            })?;
        }
        break (written, chunks_done);
    };

    // ── 落盘：没有这一步，`ReplaceFileW` 之后掉电会留下「长度正确、内容为零」────
    flush_to_disk(&file, &tmp).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        SaveError::Io {
            step: "落盘（FlushFileBuffers）",
            path: tmp.display().to_string(),
            source: std::io::Error::other(e.to_string()),
        }
    })?;
    // 句柄必须在替换之前关掉：Windows 上删/改名一个仍被打开的文件会失败。
    drop(file);

    // 取消窗口：写完（含落盘）之后、替换之前按 Esc —— 仍算取消，且目标文件没动。
    if cancel.load(Ordering::Relaxed) {
        let _ = std::fs::remove_file(&tmp);
        return Err(SaveError::Cancelled);
    }

    // ── 原子替换（NFR-2.2）─────────────────────────────────────────────
    let mode = replace_file(target, &tmp).map_err(|e| {
        // 替换失败：目标文件**没变**（两个 API 都是全成或全不成），临时文件要清理。
        let _ = std::fs::remove_file(&tmp);
        SaveError::Io {
            step: "原子替换",
            path: target.display().to_string(),
            source: std::io::Error::other(e.to_string()),
        }
    })?;
    Ok(Written {
        bytes: written,
        chunks: chunks_done,
        wal: false,
        replace_mode: Some(mode),
    })
}

/// 原位写的两种收尾方式（决定要不要动文件长度、日志记哪一侧）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InPlaceKind {
    /// 等长替换：长度不变。日志（可选）记「被覆盖的**原文**」。
    Equal,
    /// 尾部原位：写完把长度设成 `doc_len`（会长也会短）。日志（**必须**）记
    /// 「要写的**新**字节 + 目标长度」—— 恢复时把它重放一遍就得到保存后的内容。
    Tail,
}

/// 原位写的**段级**实现（两条路径共用）。
///
/// `kind` 决定两件事：收尾要不要 `SetEndOfFile`、日志是「原文」还是「新字节」。
/// 段怎么写（`seek` + `write`）两条完全一样 —— 所以它们共用一个循环。
fn write_segments_in_place(
    target: &Path,
    chunks: &[WritePiece],
    src: &mut dyn ByteSource,
    options: SaveOptions,
    kind: InPlaceKind,
    doc_len: u64,
    cancel: &CancelFlag,
    progress: &mut SaveProgress<'_>,
    mut report: SaveReport,
) -> Result<Written, SaveError> {
    // 没有改动（空文档或纯 `Original`）：一次性 O(1) 的成功，不碰文件内容。
    //
    // 为什么仍然要「写」一次：不写的话 `is_dirty` 永远不会变干净（用户按 Ctrl+S
    // 之后标题栏还是 `*`）。所以这里只改文档状态，一个字节都不写 —— 这正是等长档
    // 「与文件大小无关」的极端形式。
    //
    // 尾部原位档没有「无事可做」的形态：它的判据要求 `doc_len >= file_len` 且尾部
    // 至少有一处变化，所以 `chunks` 一定非空（纯截断已按 `plan` 的判据排除）。
    if chunks.is_empty() && kind == InPlaceKind::Equal {
        return Ok(Written {
            bytes: 0,
            chunks: 0,
            wal: false,
            replace_mode: None,
        });
    }

    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(target)
        .map_err(|e| SaveError::Io {
            step: "打开目标文件（原位写）",
            path: target.display().to_string(),
            source: preserve(e, target),
        })?;

    // ── 日志：两种语义，方向相反（见 [`InPlaceKind`]）───────────────────
    //
    // 等长档：日志记「当前文件里那几个区间的原始字节」—— 半途崩了要放回去的是它。
    //         默认关（窗口只有几毫秒，且崩了文件仍然语法合法，理由见模块文档）。
    // 尾部档：日志记「这次要写进去的新字节 + 目标长度」—— 半途崩了要**重放**的是它。
    //         **默认必写**：尾部写坏与等长写坏不是一回事（前者会留下半截的尾巴、
    //         甚至长度都对不上），没有日志就真的只剩半个文件了。
    let mut wal_written = false;
    match kind {
        InPlaceKind::Equal if options.write_ahead_log => {
            let wal = wal_path_for(target);
            write_undo_log(&mut file, chunks, &wal)?;
            wal_written = true;
        }
        InPlaceKind::Tail => {
            let wal = wal_path_for(target);
            write_redo_log(src, chunks, doc_len, &wal)?;
            wal_written = true;
            // 取消窗口：日志已经落盘、目标文件**一个字节都还没动**。
            if cancel.load(Ordering::Relaxed) {
                let _ = std::fs::remove_file(&wal);
                return Err(SaveError::Cancelled);
            }
        }
        InPlaceKind::Equal => {}
    }

    let mut written = 0u64;
    let mut chunks_done = 0usize;
    let mut buf: Vec<u8> = Vec::with_capacity(WRITE_CHUNK as usize);
    for piece in chunks {
        // 取消只对等长档有意义。尾部档一旦开始改目标文件就不再理会取消：
        // 半途停下只会把「要么旧、要么新」变成「一半一半」，比多等几毫秒糟得多。
        if kind == InPlaceKind::Equal && cancel.load(Ordering::Relaxed) {
            // 原位写是**逐段覆盖**的：取消时已经写进去的段留在文件里（目标文件长度
            // 与语法都仍然合法）。这是原位写无法避免的代价 —— 也正是写前日志存在的
            // 理由（打开 `write_ahead_log` 就能把被覆盖的原文找回来）。
            return Err(SaveError::Cancelled);
        }
        buf.clear();
        let n = src.fill(piece, &mut buf).map_err(|e| SaveError::Io {
            step: "读取文档字节",
            path: target.display().to_string(),
            source: std::io::Error::other(e.to_string()),
        })?;
        write_at(&mut file, piece.file_offset, &buf[..n]).map_err(|e| SaveError::Io {
            step: "写回原位",
            path: target.display().to_string(),
            source: preserve(e, target),
        })?;
        written += n as u64;
        chunks_done += 1;
        report.done = written;
        report.chunks_done = chunks_done;
        progress(&report);
    }

    // ── 收尾 ───────────────────────────────────────────────────────────
    //
    // 尾部档**不**调 `SetEndOfFile`：它只接「长度不减」的编辑（`plan` 的判据保证），
    // 而把 `[P, doc_len)` 连续写下去本身就把长度顶到了 `doc_len`。
    // 缩长度需要 `SetEndOfFile`，而被本进程映射着的文件会拒绝它（`ERROR_USER_MAPPED_FILE`）
    // —— 理由与实测见 `plan` 里「为什么要求 doc_len >= file_len」那一段。
    // 日志里仍然记了目标长度，恢复时按它写一遍就得到同样的结果。

    // 落盘：与原位写同理 —— 不 flush 的话「保存成功」只是一句话，页缓存掉了就没了。
    flush_to_disk(&file, target).map_err(|e| SaveError::Io {
        step: "落盘（FlushFileBuffers）",
        path: target.display().to_string(),
        source: std::io::Error::other(e.to_string()),
    })?;
    drop(file);

    // 全部写成功之后才删日志：半途崩溃时它还在，用户能按它的格式恢复。
    if wal_written {
        let _ = std::fs::remove_file(wal_path_for(target));
    }
    Ok(Written {
        bytes: written,
        chunks: chunks_done,
        wal: wal_written,
        replace_mode: None,
    })
}

/// 写**回滚**日志（`PDCWAL01`）：内容是「被覆盖区间的**原始**字节」。
///
/// 格式是一个极小的头 + 每段 `(文件偏移: u64, 长度: u64, 原字节)` —— 让手工恢复
/// 不必猜结构：
///
/// ```text
/// magic  "PDCWAL01"   8 字节
/// count  u32          段数
/// 每段：  offset u64 | len u64 | 原字节 len
/// ```
fn write_undo_log(
    file: &mut std::fs::File,
    chunks: &[WritePiece],
    wal: &Path,
) -> Result<(), SaveError> {
    let mut out = std::fs::File::create(wal).map_err(|e| SaveError::Io {
        step: "创建写前日志",
        path: wal.display().to_string(),
        source: preserve(e, wal),
    })?;
    let mut body: Vec<u8> = Vec::new();
    body.extend_from_slice(WAL_MAGIC_UNDO);
    body.extend_from_slice(&(chunks.len() as u32).to_le_bytes());
    let mut original = vec![0u8; WRITE_CHUNK as usize];
    for piece in chunks {
        // 从**文件**里读当前内容（= 被替换掉的原文）。这块区间在文件里的位置就是
        // `piece.file_offset`（等长档保证平移量为 0）。
        let want = piece.len.min(WRITE_CHUNK) as usize;
        let n = read_file_at(file, piece.file_offset, &mut original[..want]).map_err(|e| {
            let _ = std::fs::remove_file(wal);
            SaveError::Io {
                step: "读取将被覆盖的原文",
                path: wal.display().to_string(),
                source: e,
            }
        })?;
        body.extend_from_slice(&piece.file_offset.to_le_bytes());
        body.extend_from_slice(&(n as u64).to_le_bytes());
        body.extend_from_slice(&original[..n]);
    }
    out.write_all(&body).map_err(|e| SaveError::Io {
        step: "写前日志写入",
        path: wal.display().to_string(),
        source: preserve(e, wal),
    })?;
    flush_to_disk(&out, wal).map_err(|e| SaveError::Io {
        step: "写前日志落盘",
        path: wal.display().to_string(),
        source: std::io::Error::other(e.to_string()),
    })?;
    Ok(())
}

/// 写**重做**日志（`PDCWAL02`）：内容是「这次要写进去的**新**字节 + 目标长度」。
///
/// 恢复动作（手工或将来接自动恢复）就是**把它重放一遍** —— 这比"存原文再回滚"便宜：
/// 回滚要存**被删掉的那段尾巴**（截断一个 1 GiB 文件的尾巴就要存 1 GiB），
/// 重做只存**新写进去的 delta**（追加 1 个字节就是 1 个字节）。
/// 而且崩溃之后用户要的是「我刚保存的内容」，不是「保存前的样子」。
///
/// ```text
/// magic      "PDCWAL02"   8 字节
/// target_len u64          写完之后文件应有的长度（= 文档长度）
/// count      u32          段数
/// 每段：      offset u64 | len u64 | 新字节 len      ← offset 是**文件**里的偏移
/// ```
///
/// 体量是**流式**的（一段一块缓冲），不把整份 delta 攒在内存里。
fn write_redo_log(
    src: &mut dyn ByteSource,
    chunks: &[WritePiece],
    target_len: u64,
    wal: &Path,
) -> Result<(), SaveError> {
    let mut out = std::fs::File::create(wal).map_err(|e| SaveError::Io {
        step: "创建崩溃保护日志",
        path: wal.display().to_string(),
        source: preserve(e, wal),
    })?;
    let mut head: Vec<u8> = Vec::with_capacity(20);
    head.extend_from_slice(WAL_MAGIC_REDO);
    head.extend_from_slice(&target_len.to_le_bytes());
    head.extend_from_slice(&(chunks.len() as u32).to_le_bytes());
    out.write_all(&head).map_err(|e| SaveError::Io {
        step: "创建崩溃保护日志",
        path: wal.display().to_string(),
        source: preserve(e, wal),
    })?;
    let mut buf: Vec<u8> = Vec::with_capacity(WRITE_CHUNK as usize);
    for piece in chunks {
        buf.clear();
        let n = src.fill(piece, &mut buf).map_err(|e| {
            let _ = std::fs::remove_file(wal);
            SaveError::Io {
                step: "读取文档字节（写崩溃保护日志）",
                path: wal.display().to_string(),
                source: std::io::Error::other(e.to_string()),
            }
        })?;
        let mut rec: Vec<u8> = Vec::with_capacity(16 + n);
        rec.extend_from_slice(&piece.file_offset.to_le_bytes());
        rec.extend_from_slice(&(n as u64).to_le_bytes());
        rec.extend_from_slice(&buf[..n]);
        if let Err(e) = out.write_all(&rec) {
            let _ = std::fs::remove_file(wal);
            return Err(SaveError::Io {
                step: "写崩溃保护日志",
                path: wal.display().to_string(),
                source: preserve(e, wal),
            });
        }
    }
    // 日志必须在碰目标文件**之前**落盘 —— 否则它救不了任何东西。
    flush_to_disk(&out, wal).map_err(|e| SaveError::Io {
        step: "崩溃保护日志落盘",
        path: wal.display().to_string(),
        source: std::io::Error::other(e.to_string()),
    })?;
    Ok(())
}

/// 在文件里 `offset` 处写 `bytes`（`seek` + `write_all`）。
///
/// 单独一个函数而不是内联：这是**唯一**能改目标文件内容的地方，审查时一眼可见。
fn write_at(file: &mut std::fs::File, offset: u64, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::{Seek, SeekFrom};
    file.seek(SeekFrom::Start(offset))?;
    file.write_all(bytes)
}

/// 从文件里 `offset` 处读 `dst.len()` 个字节。
fn read_file_at(
    file: &mut std::fs::File,
    offset: u64,
    dst: &mut [u8],
) -> std::io::Result<usize> {
    use std::io::{Read, Seek, SeekFrom};
    file.seek(SeekFrom::Start(offset))?;
    let mut done = 0usize;
    while done < dst.len() {
        let n = file.read(&mut dst[done..])?;
        if n == 0 {
            break;
        }
        done += n;
    }
    Ok(done)
}

/// 空间预检：全量重写需要 `need` 字节可用空间。
///
/// 取不到可用空间时**不拦**（见 [`sys::free_space`] 的文档）：宁可让保存自己失败，
/// 也不要在能查出来之前就把一次合法保存挡回去。
fn check_space(target: &Path, need: u64) -> Result<(), SaveError> {
    let Ok(Some(Space { free, .. })) = free_space(target) else {
        return Ok(());
    };
    decide_space(target, need, free)
}

/// 预检的**判据**（与「怎么查」分开，于是它可以被确定性地单测）。
///
/// # 为什么要拆出来（一条已被真实环境打红的断言）
///
/// 第一版直接在测试里 `free_space()` 两次（测一次、断言一次），然后比较两个数字。
/// 它在本机**稳定**差 4096–8192 字节 —— 因为两次查询之间别的进程正在写盘。
/// 那说明「断言某个外部可变状态的具体值」本身就是错的写法，而不是实现有问题。
///
/// 拆出来之后：查空间的次数由生产代码决定（一次），判据可以喂任意 `free` 进来验，
/// 测试不再依赖磁盘的瞬间状态。
fn decide_space(target: &Path, need: u64, free: u64) -> Result<(), SaveError> {
    if need == 0 {
        return Ok(());
    }
    if free < need {
        return Err(SaveError::NoSpace {
            need,
            free,
            path: target.display().to_string(),
        });
    }
    Ok(())
}

/// 旧文件长度；不存在时 0（第一次保存 / 另存为的新文件）。
fn file_len_of(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

/// 临时文件：与目标**同目录**、文件名里带 pid 与目标名（跨卷 rename 不原子，见模块文档）。
fn tmp_path_for(target: &Path) -> PathBuf {
    sibling(target, "pdtmp")
}

/// 写前日志：与目标同目录。
fn wal_path_for(target: &Path) -> PathBuf {
    sibling(target, WAL_EXT)
}

/// `<目录>/<文件名>.pdtmp.<pid>`：同目录、进程内唯一。
///
/// # 为什么必须是「加后缀」而不是「换扩展名」
///
/// `Path::with_extension` 会把 `a.tar.gz` 变成 `a.tar.pdtmp` —— 那样临时文件与目标的
/// 主名不同，一旦进程崩溃留下残留，用户根本认不出它属于哪个文件。加后缀则一眼可辨，
/// 而且删掉目标时不会误删（目标名与临时名不同）。
fn sibling(target: &Path, ext: &str) -> PathBuf {
    let mut name = target.file_name().map(|s| s.to_os_string()).unwrap_or_default();
    name.push(format!(".{ext}.{}", std::process::id()));
    match target.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.join(name),
        _ => PathBuf::from(name),
    }
}

/// 把 I/O 错误补上「哪条路径」的上下文（`std::io::Error` 自己不记路径）。
fn preserve(e: std::io::Error, path: &Path) -> std::io::Error {
    // 已经是自定义消息的错误（来自 platform 层）原样转交，避免套两层。
    if e.to_string().contains(&path.display().to_string()) {
        return e;
    }
    std::io::Error::new(e.kind(), format!("{}（{e}）", path.display()))
}

/// 让旧侧车失效：删掉它。
///
/// # 为什么不在这里重建（代价说明）
///
/// 重建要扫全文（1 GiB ≈ 150–250 ms）。而等长档的保存可能只有几微秒 —— 把一次
/// 全文扫描塞进去，等于把「改一个字符按 Ctrl+S」变成一次索引重建（P4a 刚消灭掉
/// 的那类成本）。删除之后：
///
/// - **当前会话不受影响**：`LineIndex` 留在内存里，它描述的正是刚写出去那份内容；
/// - **下次打开付一次重建**（150–250 ms，之后又命中侧车）。这笔账落在「下次打开」，
///   而打开路径本身仍然与文件大小无关（侧车不存在只是退化成后台建索引）。
fn invalidate_sidecar(target: &Path) -> SidecarDisposition {
    let sidecar = crate::indexfile::sidecar_path(target);
    match std::fs::remove_file(&sidecar) {
        Ok(()) => SidecarDisposition::Invalidated,
        // 不存在 = 本来就没有可信的侧车，与「失效」同一后果（如实区分名字）。
        Err(_) => SidecarDisposition::Absent,
    }
}

/// 保存**只需要**这个：写出去的内容与 `Vec<u8>` 参考模型逐字节相同。
///
/// 它被单测与基准共用，放在这里而不是测试里，是为了让「判据只有一条」这件事
/// 在代码里也成立：所有保存相关测试最终都调它。
pub fn compare_with_reference(target: &Path, expected: &[u8]) -> Result<u64, String> {
    let got = std::fs::read(target).map_err(|e| format!("读不回 {}：{e}", target.display()))?;
    if got.len() != expected.len() {
        return Err(format!(
            "长度不符：文件 {} 字节，参考模型 {} 字节",
            got.len(),
            expected.len()
        ));
    }
    if let Some(i) = got.iter().zip(expected.iter()).position(|(a, b)| a != b) {
        return Err(format!(
            "偏移 {i} 处字节不符：文件 {:#04x}，参考模型 {:#04x}",
            got[i], expected[i]
        ));
    }
    Ok(got.len() as u64)
}

// ── 无 `Document` 的保存（后台线程走这条） ────────────────────────────────

/// 用一个**快照**保存：不需要 `&mut Document`，所以可以在别的线程上跑。
///
/// # 为什么需要另一条入口（这是 shell 的后台保存要的东西）
///
/// [`save`] 收 `&mut Document`，而 `Document` 是 UI 线程独占的。让保存线程持有它
/// 意味着保存期间用户**不能编辑**（借用检查器会挡住，或者要加锁把窗口拖住）——
/// 那正是模块文档里说的「不能阻塞消息循环」要避免的事。
///
/// 所以本函数收的是一份**已算好的计划**加两条**独立的只读读取通道**：
///
/// | 参数 | 来源 | 为什么能独立于 `Document` |
/// |---|---|---|
/// | `chunks` | `plan(doc, file_len).chunks` | 只是一串 `(文档偏移, 文件偏移, 长度)` |
/// | `reader` | `Document::map_share()` | 共享文件句柄与代际、各自滑动窗口（R4 已这么用） |
/// | `add` | `Document::add_buffer_snapshot()` | `AddBuffer` 只追加，已追加的字节永不改变 |
///
/// **它不做任何文档状态收口**：`AddBuffer` 的丢弃、片段树的重置、`mark_saved` 都必须
/// 在 UI 线程做（那里才有 `&mut Document`，也才知道「保存期间用户是否继续编辑」）。
/// 调用方在成功后调 [`Document::adopt_saved_file`]。
///
/// # 正确性
///
/// 与 [`save`] 共用同一份执行代码（[`write_rewrite`] / [`write_in_place`] 的段级实现），
/// 区别只在「字节从哪来」：这里从 `reader` + `add` 取，那里从 `Document` 取。
/// 单测 `snapshot_save_matches_the_document_save` 对同一份文档跑两条路并对拍。
#[allow(clippy::too_many_arguments)]
pub fn save_snapshot(
    target: &Path,
    chunks: &[WritePiece],
    doc_len: u64,
    file_len: u64,
    reader: &SegmentReader,
    add: &[u8],
    strategy: SaveStrategy,
    options: SaveOptions,
    cancel: &CancelFlag,
    progress: &mut SaveProgress<'_>,
) -> Result<SaveOutcome, SaveError> {
    let started = std::time::Instant::now();
    let mut source = SnapshotSource {
        reader: reader.share(),
        add,
    };
    let total: u64 = chunks.iter().map(|c| c.len).sum();
    let report = SaveReport {
        total,
        done: 0,
        chunks_done: 0,
        chunks_total: chunks.len(),
    };

    let written = match strategy {
        SaveStrategy::InPlace => write_segments_in_place(
            target,
            chunks,
            &mut source,
            options,
            InPlaceKind::Equal,
            doc_len,
            cancel,
            progress,
            report,
        )?,
        SaveStrategy::TailInPlace => write_segments_in_place(
            target,
            chunks,
            &mut source,
            options,
            InPlaceKind::Tail,
            doc_len,
            cancel,
            progress,
            report,
        )?,
        _ => write_segments_rewrite(target, chunks, doc_len, &mut source, cancel, progress, report)?,
    };

    let new_len = file_len_of(target);
    let sidecar = if options.invalidate_sidecar {
        invalidate_sidecar(target)
    } else {
        SidecarDisposition::Absent
    };
    Ok(SaveOutcome {
        strategy,
        replace_mode: written.replace_mode,
        len_delta: new_len as i64 - file_len as i64,
        bytes_written: written.bytes,
        chunks_written: written.chunks,
        wal_written: written.wal,
        sidecar,
        elapsed_us: started.elapsed().as_micros() as u64,
        doc_len,
        file_len: new_len,
    })
}

/// 「按段取字节」的通道。两条实现：从 `Document` 取、从快照取。
///
/// 抽成 trait 而不是两份几乎相同的写循环：写循环里有 6 个地方要小心
/// （取消检查、临时文件清理、进度更新、落盘、替换、日志），复制一份迟早分叉。
trait ByteSource {
    /// 把一段内容追加进 `buf`，返回字节数。
    fn fill(&mut self, piece: &WritePiece, buf: &mut Vec<u8>) -> Result<usize, CoreError>;
}

/// 从 `Document` 取（主线程路径）。
struct DocSource<'a> {
    doc: &'a mut Document,
}

impl ByteSource for DocSource<'_> {
    fn fill(&mut self, piece: &WritePiece, buf: &mut Vec<u8>) -> Result<usize, CoreError> {
        self.doc
            .read_range_into(piece.doc_offset, piece.doc_offset + piece.len, buf)?;
        Ok(buf.len())
    }
}

/// 从快照取（后台线程路径）：`Original` 走独立映射器，`Add` 走拷贝出来的缓冲。
///
/// # 为什么它需要「这一段里哪些字节来自哪」
///
/// 全量重写的段是按 4 MiB 切的（[`rewrite_plan`]），一段里可能既有 `Original` 也有
/// `Add` 的来源。快照没有 `Document`，无法自己查询「文档偏移 X 落在哪一片」——
/// 所以**段必须带来源分段**（[`WritePiece::spans`]）。主线程路径不需要它（`Document`
/// 的 `read_range_into` 自己会分派），所以那里 `spans` 是空的。
struct SnapshotSource<'a> {
    reader: SegmentReader,
    add: &'a [u8],
}

impl ByteSource for SnapshotSource<'_> {
    fn fill(&mut self, piece: &WritePiece, buf: &mut Vec<u8>) -> Result<usize, CoreError> {
        // `spans` 为空说明调用方没按快照的约定准备计划（主线程路径才会那样）。
        // 这是调用方的错误，不是数据错误：明确 panic 好过静默写出错内容。
        debug_assert!(
            !piece.spans.is_empty() || piece.len == 0,
            "快照保存的每一段都必须带来源分段（见 `rewrite_plan_with_spans`）"
        );
        for span in &piece.spans {
            match span.source {
                Source::Add => {
                    let s = (span.offset as usize).min(self.add.len());
                    let e = (s + span.len as usize).min(self.add.len());
                    buf.extend_from_slice(&self.add[s..e]);
                }
                Source::Original => {
                    // 从文件里读：`SegmentReader` 自己处理跨窗口与文件尾。
                    //
                    // 分块读、块大小 `WRITE_CHUNK`：一次 `read_at` 会跨窗口，
                    // 而 `SegmentReader` 内部已经按窗口切好了 —— 这里给一块
                    // 足够大的缓冲只是为了减少调用次数，峰值内存仍是一块。
                    let mut tmp = vec![0u8; (WRITE_CHUNK as usize).min(span.len as usize)];
                    let mut at = span.offset;
                    let mut remaining = span.len;
                    while remaining > 0 {
                        let want = (remaining as usize).min(tmp.len());
                        let n = self.reader.read_at(at, &mut tmp[..want])?;
                        if n == 0 {
                            return Err(CoreError::OffsetOutOfRange {
                                offset: at,
                                len: self.reader.len(),
                            });
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        at += n as u64;
                        remaining -= n as u64;
                    }
                }
            }
        }
        Ok(buf.len())
    }
}

#[cfg(test)]
mod tests;
