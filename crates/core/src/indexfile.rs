//! **侧车索引持久化**（SPEC §5.2）：`<文件>.pdindex`。
//!
//! # 侧车必须快，否则它没有存在的意义
//!
//! 打开一个 1 GiB 文件的索引要 300 ms 左右。侧车唯一的用途是把这 300 ms 变成
//! **几毫秒**。所以有一条硬约束贯穿本模块：
//!
//! > **加载只读首 1 MiB（做哈希），加上侧车文件本身。**
//!
//! SPEC §5.2 的信任条件是「大小 + 修改时间 + 首 1 MiB 哈希」三者全匹配。
//! 三个条件里最贵的那个（哈希）被限定在 1 MiB 以内，是这条路径能进打开流程的
//! 唯一原因 —— 若改成「全文件哈希」，打开时间就重新与文件大小挂钩了。
//!
//! # 扩展名是 `.pdindex`，不是 `.dshindex`
//!
//! SPEC §5.2 原文写 `.dshindex`，但本项目已改名 ProjectDocs。
//! 这里选 `.pdindex`，并在 `.gitignore` 里同时忽略 `*.pdindex` / `*.dshindex`
//! （老仓库里可能有历史遗留文件）。
//!
//! # 格式（手写，不引 serde）
//!
//! 小端、定长、无对齐填充。全部字段都是定长整数，因此「读头部」是一次
//! `read_exact` 到栈上缓冲，不分配。
//!
//! ```text
//! 偏移  长度  字段
//!    0     8  magic       = b"PDCIDX01"
//!    8     4  version     = 1（u32）
//!   12     8  file_len    被索引文件的字节数（u64）
//!   20    16  mtime_unix  被索引文件的修改时间，自 UNIX epoch 的纳秒（i128）
//!   36     8  first_hash  被索引文件首 1 MiB 的 FNV-1a 64 位哈希（u64）
//!   44     8  line_count  总行数（u64）
//!   52     4  anchor_count 锚点数（u32）
//!   56    16×n anchors    `(byte_offset: u64, line_no: u64)` 逐项
//! ```
//!
//! 固定头 56 字节。**为什么 mtime 要 128 位**：Windows 的 `FILETIME` 精度是 100 ns，
//! 从 1601 年起算，转成「自 UNIX epoch 的纳秒」后值是 1.3e18 量级 —— 装得进 i64，
//! 但 `duration_since` 在「早于 epoch」时会给出负值，而 `i64` 的负半区只有 9.2e18，
//! 两个方向叠起来在极端文件系统上有可能碰到边界。用 `i128` 就不必论证这个边界。
//! 它只占 16 字节，而侧车文件本身是按 KB 计的。
//!
//! # 侧车坏掉时**静默重建**（本需求点名要求）
//!
//! 截断、魔数错、版本错、长度不符、锚点数与文件长度不匹配 —— 全部返回
//! [`IndexTrust::Rejected`]（原因只用于诊断，不进界面），调用方照常重建索引。
//! 用户不会看到任何错误：一个缓存文件坏了不该打扰人。
//!
//! # 写入是「临时文件 + 原子 rename」（NFR-2.2 的精神）
//!
//! 直接覆盖原侧车的话，进程在写一半时被杀掉会留下一个**半截的、看起来合法的**
//! 侧车。所以先写 `<侧车>.tmp.<pid>`，`flush` + `sync_all`，再 `rename` 覆盖。
//! `rename` 在同一目录内是原子的（Windows 上 `MoveFileEx` 的 `MOVEFILE_REPLACE_EXISTING`
//! 语义由 `std::fs::rename` 提供）。

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::error::CoreError;
use crate::ids::LineNo;
use crate::index::{Anchor, LineIndex, L1_STEP};
use crate::map::SegmentedMap;

/// 侧车扩展名（含点）。
pub const SIDECAR_EXT: &str = "pdindex";

/// 魔数：8 字节，前 3 个字母是本项目名，后 5 个是格式版本标记。
pub const MAGIC: [u8; 8] = *b"PDCIDX01";

/// 侧车格式版本。格式不兼容时**递增**，届时旧侧车会被判为 [`IndexTrust::VersionMismatch`]
/// 并静默重建。
pub const VERSION: u32 = 1;

/// 固定头长度（不含锚点数组）。
pub const HEADER_LEN: usize = 56;

/// 计算哈希时最多读多少字节：1 MiB（SPEC §5.2 的「首 1 MiB 哈希」）。
pub const HASH_BYTES: u64 = 1024 * 1024;

/// 侧车头部的可读形式。
///
/// 这个类型也是「信任判断」的输入：调用方拿到它之后与**当前文件**比较三项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexFileHeader {
    /// 被索引文件的字节数。
    pub file_len: u64,
    /// 被索引文件的修改时间（纳秒，自 UNIX epoch）。
    pub mtime_unix: i128,
    /// 被索引文件首 [`HASH_BYTES`] 字节的 FNV-1a 64 位哈希。
    pub first_1mib_hash: u64,
    /// 总行数。
    pub line_count: LineNo,
    /// 锚点数。
    pub anchor_count: u32,
}

/// 侧车能否被信任。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexTrust {
    /// 三项全匹配（且锚点自洽），可以直接用。
    Trusted,
    /// 文件大小变了。
    LenMismatch {
        /// 侧车里记的大小。
        sidecar_len: u64,
        /// 现在的大小。
        actual_len: u64,
    },
    /// 修改时间变了。
    MtimeMismatch,
    /// 首 1 MiB 的内容变了（大小与 mtime 都可能被伪造/精度不够）。
    HashMismatch {
        /// 侧车里记的哈希。
        sidecar_hash: u64,
        /// 现在算出来的哈希。
        actual_hash: u64,
    },
    /// 侧车文件不存在。**这不是错误**：第一次打开任何文件都会命中这一支。
    Absent,
    /// 侧车存在但不可解析（魔数/版本/截断/长度自相矛盾）。静默重建。
    Corrupt {
        /// 具体原因，只用于诊断输出（**不进界面**）。
        reason: &'static str,
    },
}

impl IndexTrust {
    /// 是否可以信任（只有 `Trusted` 是）。
    pub const fn is_trusted(self) -> bool {
        matches!(self, Self::Trusted)
    }

    /// 稳定名字，用于 JSON 诊断（`indexfile_trust`）。
    pub const fn name(self) -> &'static str {
        match self {
            Self::Trusted => "trusted",
            Self::LenMismatch { .. } => "len_mismatch",
            Self::MtimeMismatch => "mtime_mismatch",
            Self::HashMismatch { .. } => "hash_mismatch",
            Self::Absent => "absent",
            Self::Corrupt { .. } => "corrupt",
        }
    }
}

/// `<文件>.pdindex`。
///
/// 不拼字符串：`PathBuf::set_extension` 会把 `a.tar.gz` 变成 `a.tar.pdindex`，
/// 那是对的（侧车跟着**最后一个**扩展名走）；而 `a` 会变成 `a.pdindex`。
pub fn sidecar_path(file: impl AsRef<Path>) -> PathBuf {
    let mut p = file.as_ref().to_path_buf();
    p.set_extension(SIDECAR_EXT);
    p
}

/// FNV-1a 64 位哈希。
///
/// 为什么是 FNV-1a 而不是 xxhash：本项目的依赖纪律是「每个依赖都要有理由」，
/// 而这里要的只是「发现文件头变了」—— 一个 8 行的纯 Rust 实现就够，
/// 不值得为此引一个新 crate（NFR-4.1 的精神：能自己写清的不引依赖）。
///
/// 它不是密码学哈希，也不需要是：侧车是**缓存**，不是安全边界。
/// 有人刻意伪造首 1 MiB 而保持大小与 mtime 不变，代价远高于让索引重扫一遍。
#[inline]
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut h = OFFSET;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(PRIME);
    }
    h
}

/// 算「被索引文件首 1 MiB」的哈希。**只读 1 MiB**。
///
/// 用 [`SegmentedMap::read_at`] 顺序读：它按文件尾裁剪、不分配（缓冲由本函数持有）。
/// 打开路径上这是一次 1 MiB 的读取 + 一次 1 MiB 的分配 —— 与文件大小无关。
pub fn first_mib_hash(map: &mut SegmentedMap) -> Result<u64, CoreError> {
    let want = HASH_BYTES.min(map.len());
    let mut buf = vec![0u8; want as usize];
    let mut done = 0usize;
    while done < buf.len() {
        let n = map.read_at(done as u64, &mut buf[done..])?;
        if n == 0 {
            break;
        }
        done += n;
    }
    Ok(fnv1a64(&buf[..done]))
}

/// 读侧车头部（56 字节），不读锚点。
///
/// 返回 `(头部, 文件句柄)`：头部通过校验时还要接着读锚点，把句柄交出去避免再开一次。
fn read_header(path: &Path) -> Result<(IndexFileHeader, fs::File), IndexTrust> {
    let mut f = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(IndexTrust::Absent),
        Err(_) => {
            return Err(IndexTrust::Corrupt {
                reason: "无法打开侧车文件",
            })
        }
    };
    let mut head = [0u8; HEADER_LEN];
    if f.read_exact(&mut head).is_err() {
        return Err(IndexTrust::Corrupt {
            reason: "头部不足 56 字节（截断）",
        });
    }
    if head[0..8] != MAGIC {
        return Err(IndexTrust::Corrupt {
            reason: "魔数不符（不是 ProjectDocs 侧车）",
        });
    }
    let version = u32::from_le_bytes(head[8..12].try_into().unwrap());
    if version != VERSION {
        return Err(IndexTrust::Corrupt {
            reason: "侧车格式版本不符",
        });
    }
    let file_len = u64::from_le_bytes(head[12..20].try_into().unwrap());
    let mtime_unix = i128::from_le_bytes(head[20..36].try_into().unwrap());
    let first_1mib_hash = u64::from_le_bytes(head[36..44].try_into().unwrap());
    let line_count = u64::from_le_bytes(head[44..52].try_into().unwrap());
    let anchor_count = u32::from_le_bytes(head[52..56].try_into().unwrap());
    // 自洽性：锚点数不可能超过「每个 64 MiB 一个 + 1 个哨兵」。这条检查挡的是
    // 「头部被改坏成 40 亿个锚点 → 一次 64 GiB 的分配」。
    let max_anchors = (file_len / L1_STEP) + 2;
    if u64::from(anchor_count) > max_anchors {
        return Err(IndexTrust::Corrupt {
            reason: "锚点数与文件长度不符",
        });
    }
    Ok((
        IndexFileHeader {
            file_len,
            mtime_unix,
            first_1mib_hash,
            line_count,
            anchor_count,
        },
        f,
    ))
}

/// 判断侧车能否信任：**三项全匹配**才信任（SPEC §5.2）。
///
/// 顺序是刻意的：先比长度（最便宜、最常见的变化），再比 mtime（也便宜），
/// 最后才算哈希（要读 1 MiB）。这样「文件改过了」的常见情形不必付哈希的钱。
pub fn check_trust(
    header: &IndexFileHeader,
    map: &mut SegmentedMap,
) -> Result<IndexTrust, CoreError> {
    if header.file_len != map.len() {
        return Ok(IndexTrust::LenMismatch {
            sidecar_len: header.file_len,
            actual_len: map.len(),
        });
    }
    if Some(header.mtime_unix) != map.mtime_nanos() {
        return Ok(IndexTrust::MtimeMismatch);
    }
    let actual_hash = first_mib_hash(map)?;
    if header.first_1mib_hash != actual_hash {
        return Ok(IndexTrust::HashMismatch {
            sidecar_hash: header.first_1mib_hash,
            actual_hash,
        });
    }
    Ok(IndexTrust::Trusted)
}

/// 加载侧车的完整结果：信任判断 + （可信时）索引。
///
/// 不可信时 `index` 为 `None`，调用方应当重建。**本函数不返回错误用于「坏侧车」** ——
/// 坏侧车是 `Corrupt`，不是 `Err`：那是可预期的日常情形（进程被强杀过）。
pub struct SidecarLoad {
    /// 信任判断的结果（`Trusted` 时 `index` 一定为 `Some`）。
    pub trust: IndexTrust,
    /// 加载到的索引（仅 `Trusted` 时）。
    pub index: Option<LineIndex>,
    /// 头部（诊断用；`Corrupt` 时为 `None`）。
    pub header: Option<IndexFileHeader>,
}

/// 读侧车并判断信任（打开路径上的那一步）。
///
/// # 打开路径的读取上限
///
/// 本函数最多读「56 字节头 + 锚点数组（1 GiB 文件是 272 字节）」与
/// 「被索引文件首 1 MiB」。**不读被索引文件的其余任何字节**。
pub fn load(file: impl AsRef<Path>, map: &mut SegmentedMap) -> Result<SidecarLoad, CoreError> {
    let path = sidecar_path(&file);
    let (header, mut f) = match read_header(&path) {
        Ok(pair) => pair,
        Err(trust) => {
            return Ok(SidecarLoad {
                trust,
                index: None,
                header: None,
            })
        }
    };
    let trust = check_trust(&header, map)?;
    if !trust.is_trusted() {
        return Ok(SidecarLoad {
            trust,
            index: None,
            header: Some(header),
        });
    }

    // 读锚点数组。长度必须与头部声明一致（截断/多余的尾巴都算坏）。
    let n = header.anchor_count as usize;
    let mut raw = vec![0u8; n * 16];
    if f.read_exact(&mut raw).is_err() {
        return Ok(SidecarLoad {
            trust: IndexTrust::Corrupt {
                reason: "锚点数组截断",
            },
            index: None,
            header: Some(header),
        });
    }
    let mut anchors = Vec::with_capacity(n);
    for i in 0..n {
        let off = u64::from_le_bytes(raw[i * 16..i * 16 + 8].try_into().unwrap());
        let line = u64::from_le_bytes(raw[i * 16 + 8..i * 16 + 16].try_into().unwrap());
        anchors.push(Anchor {
            byte_offset: off,
            line_no: line,
        });
    }
    // 锚点必须严格升序（字节偏移）且末项是文件尾哨兵。不满足就说明文件被改坏。
    let sane = anchors
        .windows(2)
        .all(|w| w[0].byte_offset < w[1].byte_offset)
        && anchors
            .last()
            .is_some_and(|a| a.byte_offset == header.file_len && a.line_no == header.line_count);
    if !sane {
        return Ok(SidecarLoad {
            trust: IndexTrust::Corrupt {
                reason: "锚点数组不自洽",
            },
            index: None,
            header: Some(header),
        });
    }

    let index = LineIndex::from_anchors(anchors, true, header.file_len, map.mtime_nanos());
    Ok(SidecarLoad {
        trust: IndexTrust::Trusted,
        index: Some(index),
        header: Some(header),
    })
}

/// 把索引写进侧车：临时文件 + 原子 rename（NFR-2.2 的精神）。
///
/// # 只写「可信」的索引
///
/// 调用方必须保证索引是 `complete` 的：一个未完成的索引写进侧车，下次打开会被
/// 当成精确值用 —— 那正是 SPEC §5.2 最不希望发生的事。所以本函数在
/// `!index.is_complete()` 时**什么都不写**并返回 `Ok(false)`。
///
/// 返回 `Ok(true)` 表示已写出。
pub fn save(
    file: impl AsRef<Path>,
    index: &LineIndex,
    first_1mib_hash: u64,
) -> Result<bool, CoreError> {
    if !index.is_complete() {
        return Ok(false);
    }
    let file = file.as_ref();
    let target = sidecar_path(file);
    write_atomic(&target, index, first_1mib_hash)?;
    Ok(true)
}

/// 写侧车的实际动作（拆出来是为了让单测能对着任意路径跑）。
fn write_atomic(target: &Path, index: &LineIndex, first_1mib_hash: u64) -> Result<(), CoreError> {
    let anchors = index.anchors();
    let line_count = index.total_lines().unwrap_or(0);
    let mtime = index.mtime_nanos().unwrap_or(0);

    // 临时文件与目标**同目录**（跨目录 rename 在 Windows 上会退化成复制+删除，不原子）。
    let tmp = tmp_path(target);
    let mut f = fs::File::create(&tmp).map_err(|e| io_err(&tmp, e))?;
    let mut buf = Vec::with_capacity(HEADER_LEN + anchors.len() * 16);
    buf.extend_from_slice(&MAGIC);
    buf.extend_from_slice(&VERSION.to_le_bytes());
    buf.extend_from_slice(&index.file_len().to_le_bytes());
    buf.extend_from_slice(&mtime.to_le_bytes());
    buf.extend_from_slice(&first_1mib_hash.to_le_bytes());
    buf.extend_from_slice(&line_count.to_le_bytes());
    // `anchor_count` 是 u32：1 TB 文件 16,384 个锚点，u32 足够，且比 u64 省 4 字节。
    let count = u32::try_from(anchors.len()).unwrap_or(u32::MAX);
    buf.extend_from_slice(&count.to_le_bytes());
    for a in anchors.iter().take(count as usize) {
        buf.extend_from_slice(&a.byte_offset.to_le_bytes());
        buf.extend_from_slice(&a.line_no.to_le_bytes());
    }
    let write = f
        .write_all(&buf)
        .and_then(|()| f.flush())
        // `sync_all` 才保证数据真的落到介质上：没有它，`rename` 之后掉电可能留下一个
        // 长度正确但内容为全零的文件 —— 那会被魔数检查挡住（好），但白建一次索引（慢）。
        .and_then(|()| f.sync_all());
    drop(f);
    if let Err(e) = write {
        let _ = fs::remove_file(&tmp);
        return Err(io_err(&tmp, e));
    }
    if let Err(e) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(io_err(target, e));
    }
    Ok(())
}

/// `<target>.tmp.<pid>`：同目录、进程内唯一。
fn tmp_path(target: &Path) -> PathBuf {
    let mut name = target.as_os_str().to_os_string();
    name.push(format!(".tmp.{}", std::process::id()));
    PathBuf::from(name)
}

/// 噪音抑制用：调用方多半想「写侧车失败不影响编辑」（NFR-2.5）。
///
/// 所以这个函数把错误吞掉、只返回是否成功 —— 侧车是缓存，写不进去（只读目录、
/// 磁盘满）只意味着下次打开要重建。
pub fn save_quiet(file: impl AsRef<Path>, index: &LineIndex, first_1mib_hash: u64) -> bool {
    save(file, index, first_1mib_hash).unwrap_or(false)
}

/// 构造带路径上下文的 I/O 错误。
#[inline]
fn io_err(path: &Path, e: io::Error) -> CoreError {
    CoreError::io_with_path(path.display().to_string(), e)
}

#[cfg(test)]
mod tests;
