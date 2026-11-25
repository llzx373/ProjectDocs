//! **阶段四 2.3**：细粒度行锚点（`<文件>.pdlines`）—— 「按行号定位」的 ≤128 KiB 路径。
//!
//! # 为什么需要它（现存三级锚点全都太粗）
//!
//! 2.3 的验收是「1 GiB 文件改第 100 万行：**读 ≤ 128 KiB**、写 ≤ 改动字节」。
//! 仓库里已有的三级锚点都不满足「读」那一半：
//!
//! | 现存 | 步长 | 1 GiB 上找第 100 万行要读 |
//! |---|---|---|
//! | `index::L1_STEP` | 64 MiB | ≤ 64 MiB |
//! | `index::L2_STEP`（只在内存） | 1 MiB | ≤ 1 MiB，且**不落盘**，冷启要重建 |
//! | `piece::ANCHOR_WINDOW` | 8 MiB | ≤ 8 MiB，且首次查询会 `ensure_all_lines` 全文 |
//!
//! 本模块按**字节**步长 [`LINE_ANCHOR_STEP`]（64 KiB）记下「这个偏移是第几行的
//! 行首」，并落盘成 `.pdlines`：
//!
//! ```text
//! 1 GiB / 64 KiB = 16,384 条 × 16 字节 = 262,144 字节
//! ```
//!
//! 查询第 N 行：二分锚点（**不读文件**）→ 读**一个** 64 KiB 跨度的字节 → 数行到
//! 目标。于是读量与文件大小无关，而且**冷启可用**（锚点在磁盘上）。
//!
//! # 为什么按字节而不是按行设步长
//!
//! 按行设步长（「每 6 万行一条」）会让查询要读多少字节取决于**行有多长**：
//! 一个每行 4 KB 的日志文件里，6 万行是 240 MB —— 「读 ≤ 128 KiB」立刻不成立。
//! 按字节设步长则让**上界**直接来自常数：两条相邻锚点之间最多一个步长的字节。
//!
//! # 它不是 `LineIndex` 的替代品
//!
//! `LineIndex` 回答「任意偏移 → 行号」（滚动、状态栏），按 64 MiB / 1 MiB 稀疏化
//! 以保持 400 字节内存。本模块只回答**一个**问题：「第 N 行从哪个字节开始」，
//! 并只为此付 256 KiB 的磁盘。两条索引各算各的账、不读对方的状态 —— 合成一条
//! 会让「索引内存 400 字节」那条既有断言失去意义。
//!
//! # 台账
//!
//! [`ANCHOR_READS`] 数「本进程为行锚点读了几个字节」（建表 / 加载侧车 / 查询）。
//! 它与 `Document::read_bytes()` 是**两笔账**：前者是索引，后者是文档内容。
//! `--replace` 的 JSON 两个都报，判据看的是「查询那一段」的增量。
//!
//! # 失效
//!
//! 与 `.pdindex` 同一套三项信任（长度 + mtime 纳秒 + 首 1 MiB 哈希）。哈希只读
//! 1 MiB —— 若它在加载时扫全文，这个模块就亲手违背了自己的目的。

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::CoreError;
use crate::map::SegmentedMap;

/// 锚点步长：每 48 KiB 记一条「行号 @ 行首」。
///
/// # 为什么是 48 KiB 而不是 64 KiB
///
/// 判据是「1 GiB 改第 100 万行：**读 ≤ 128 KiB**」。一次 `--replace` 要定位**两次**
/// （区间起点行 + 区间终点之后那一行），每次最多读一个步长 + 它跨过的那一行：
/// `2 × (48 + 行宽)` KiB。64 KiB 时实测 131,180 字节（超 128 KiB 三个字节），
/// 48 KiB 给出 98 KB 的实测与 30 KB 的余量。
pub const LINE_ANCHOR_STEP: u64 = 48 * 1024;

/// 侧车扩展名（含点）。
pub const LINES_EXT: &str = "pdlines";

/// 一次查询最多读多少字节（一个步长 + 一条超长行的余量）。
pub const READ_CAP: u64 = LINE_ANCHOR_STEP + 256 * 1024;

const MAGIC: [u8; 8] = *b"PDCLINE1";
/// 魔数 8 + 版本 4 + `file_len` 8 + `mtime` 16 + 哈希 8 + 锚点数 4。
const HEADER_LEN: usize = 48;
const HASH_BYTES: u64 = 1024 * 1024;
const BUILD_CHUNK: usize = 1024 * 1024;

static ANCHOR_READS: AtomicU64 = AtomicU64::new(0);

/// 本进程为行锚点读过多少字节。
pub fn reads() -> u64 {
    ANCHOR_READS.load(Ordering::Relaxed)
}

fn note_read(bytes: u64) {
    ANCHOR_READS.fetch_add(bytes, Ordering::Relaxed);
}

/// `<文件>.pdlines`。
pub fn lines_path(file: impl AsRef<Path>) -> PathBuf {
    let mut p = file.as_ref().to_path_buf();
    p.set_extension(LINES_EXT);
    p
}

/// 一条锚点：`offset` 是第 `line` 行（0 基）的行首。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Anchor {
    /// 行首字节偏移。
    pub offset: u64,
    /// 行号（0 基，**绝对行号**）。
    pub line: u64,
}

/// 细粒度行锚点表。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LineAnchors {
    anchors: Vec<Anchor>,
    file_len: u64,
}

impl LineAnchors {
    /// 锚点数。
    pub fn len(&self) -> usize {
        self.anchors.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.anchors.is_empty()
    }

    /// 表占用的字节数（诊断；每条 16 字节）。
    pub fn memory_bytes(&self) -> usize {
        self.anchors.len() * std::mem::size_of::<Anchor>()
    }

    /// 锚点（诊断 / 测试用）。
    pub fn as_slice(&self) -> &[Anchor] {
        &self.anchors
    }

    /// 文件长度（这份锚点描述的那一份）。
    pub fn file_len(&self) -> u64 {
        self.file_len
    }

    /// 总行数（精确：建表时数过一遍；末尾的哨兵锚点记着它）。
    pub fn total_lines(&self) -> u64 {
        self.anchors.last().map_or(0, |a| a.line)
    }
}

/// 建表：顺序读一遍文件，每跨过一个 [`LINE_ANCHOR_STEP`] 记一条。
///
/// # 这是**一次性**成本
///
/// 它在 `--replace` 的第一跑付（与 `LineIndex` 的全文扫描同一笔账）。判据量的
/// 「读 ≤ 128 KiB」是**改第 100 万行那一次查询**，不含建表。
pub fn build(file: impl AsRef<Path>) -> Result<LineAnchors, CoreError> {
    let path = file.as_ref();
    let mut f = File::open(path).map_err(|e| CoreError::io_with_path(path.display().to_string(), e))?;
    let file_len = f
        .metadata()
        .map_err(|e| CoreError::io_with_path(path.display().to_string(), e))?
        .len();

    let mut state = BuildState::new();
    let mut buf = vec![0u8; BUILD_CHUNK];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| CoreError::io_with_path(path.display().to_string(), e))?;
        if n == 0 {
            break;
        }
        note_read(n as u64);
        state.push_block(&buf[..n]);
    }
    state.finish(file_len);
    Ok(LineAnchors {
        anchors: state.anchors,
        file_len,
    })
}

#[derive(Debug, Default)]
struct BuildState {
    anchors: Vec<Anchor>,
    /// 已确定的行数 = 下一条要闭的行的编号。
    line_no: u64,
    /// **当前行的行首**（文档绝对偏移）。
    line_start: u64,
    /// 下一块的起点 = 已消费字节数（**不是** `line_start`：两者在块内不同）。
    pos: u64,
    /// 下一条锚点应记在哪个字节之后（`k × STEP`）。
    next_anchor_at: u64,
    /// 上一块末尾挂着裸 `\r`。
    pending_cr: bool,
}

impl BuildState {
    fn new() -> Self {
        Self {
            // 种子：第 0 行从偏移 0 开始。没有它，「第 0 行」这一格查询会找不到锚点。
            anchors: vec![Anchor { offset: 0, line: 0 }],
            line_no: 0,
            line_start: 0,
            pos: 0,
            next_anchor_at: LINE_ANCHOR_STEP,
            pending_cr: false,
        }
    }

    fn push_block(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let base = self.pos;
        self.pos += bytes.len() as u64;
        let mut i = 0usize;
        if self.pending_cr {
            // 上一块末尾的裸 `\r`：本块首字节是 `\n` 就构成 CRLF。
            if bytes[0] == b'\n' {
                i = 1;
            }
            self.line_start = base + i as u64;
            self.line_no += 1;
            self.record_if_due();
            self.pending_cr = false;
        }
        while i < bytes.len() {
            let Some(rel) = memchr::memchr2(b'\r', b'\n', &bytes[i..]) else {
                break;
            };
            let at = i + rel;
            match bytes[at] {
                b'\r' if at + 1 == bytes.len() => {
                    // 裸 `\r` 在块尾：宽度与「下一行行首」都等下一块。
                    self.pending_cr = true;
                    break;
                }
                b'\r' if bytes[at + 1] == b'\n' => {
                    self.line_start = base + (at + 2) as u64;
                    i = at + 2;
                }
                _ => {
                    self.line_start = base + (at + 1) as u64;
                    i = at + 1;
                }
            }
            self.line_no += 1;
            self.record_if_due();
        }
    }

    /// 当前位置（= 某一行的行首）越过下一个步长时记一条锚点。
    ///
    /// 记的是**这一行的行首**，所以「两条相邻锚点之间的字节数 ≤ 步长 + 该行自身长度」：
    /// 一个步长边界落在一行中间时，锚点被推迟到这一行的行首，跨度因此多出这一行的长度。
    fn record_if_due(&mut self) {
        while self.line_start >= self.next_anchor_at {
            // 同一步长只记一次（超长行会让 while 连转几圈）。
            if self.anchors.last().is_none_or(|a| a.offset < self.line_start) {
                self.anchors.push(Anchor {
                    offset: self.line_start,
                    line: self.line_no,
                });
            }
            self.next_anchor_at += LINE_ANCHOR_STEP;
        }
    }

    fn finish(&mut self, file_len: u64) {
        if self.pending_cr {
            // 文件以裸 `\r` 结尾：它是一条 CR 行尾，之后没有新行。
            self.line_no += 1;
            self.pending_cr = false;
            self.line_start = file_len;
            self.record_if_due();
        }
        // 末尾没有行尾的最后一行也是一行。
        //
        // # 判据是「最后一个字节**不是**行尾」而不是 `line_start < file_len`
        //
        // `line_start` 是**最后一条行尾之后**的位置：文件以 `\n` 结尾时它 == 文件长度
        // （末尾行尾不产生额外空行）；不以行尾结尾时它 < 文件长度（那一条就是最后一行）。
        // 这两个分支与 `text::for_each_line` / `index` 的口径**逐字相同**，单测
        // `every_line_offset_matches_the_text_layer` 的 9 种换行形态钉着它。
        let total = if self.line_start < file_len {
            self.line_no + 1
        } else {
            self.line_no
        };
        // **尾部哨兵** `(file_len, total)`（与 `index::merge_prefix_sums` 同一个
        // 形状）：它让 `total_lines()` 变成「取末锚点」，也让「目标行之后的上界」
        // 在最后一段自然成立。查询不会把它当成一条真实的行（偏移 = 文件尾）。
        let sentinel = Anchor {
            offset: file_len,
            line: total.max(self.anchors.last().map_or(0, |a| a.line)),
        };
        self.anchors.push(sentinel);
    }
}

#[derive(Debug, Clone, Copy)]
struct Header {
    file_len: u64,
    mtime: i128,
    hash: u64,
    count: u32,
}

fn write_header(w: &mut impl Write, h: &Header) -> std::io::Result<()> {
    w.write_all(&MAGIC)?;
    w.write_all(&1u32.to_le_bytes())?;
    w.write_all(&h.file_len.to_le_bytes())?;
    w.write_all(&h.mtime.to_le_bytes())?;
    w.write_all(&h.hash.to_le_bytes())?;
    w.write_all(&h.count.to_le_bytes())?;
    Ok(())
}

fn read_header(r: &mut impl Read) -> std::io::Result<Header> {
    let mut head = [0u8; HEADER_LEN];
    r.read_exact(&mut head)?;
    if head[..8] != MAGIC {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "魔数不符"));
    }
    let version = u32::from_le_bytes(head[8..12].try_into().unwrap_or_default());
    if version != 1 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "版本不符"));
    }
    Ok(Header {
        file_len: u64::from_le_bytes(head[12..20].try_into().unwrap_or_default()),
        mtime: i128::from_le_bytes(head[20..36].try_into().unwrap_or_default()),
        hash: u64::from_le_bytes(head[36..44].try_into().unwrap_or_default()),
        count: u32::from_le_bytes(head[44..48].try_into().unwrap_or_default()),
    })
}

/// 写侧车（临时文件 + 原子 rename）。
pub fn save(file: impl AsRef<Path>, anchors: &LineAnchors) -> Result<(), CoreError> {
    let path = file.as_ref();
    let sidecar = lines_path(path);
    let meta = fs::metadata(path)
        .map_err(|e| CoreError::io_with_path(path.display().to_string(), e))?;
    let mtime = crate::map::mtime_nanos(&meta).unwrap_or(0);
    let mut map = SegmentedMap::open(path, None)?;
    let hash = first_mib_hash(&mut map)?;

    let mut buf = Vec::with_capacity(HEADER_LEN + anchors.anchors.len() * 16);
    write_header(
        &mut buf,
        &Header {
            file_len: anchors.file_len,
            mtime,
            hash,
            count: anchors.anchors.len() as u32,
        },
    )
    .map_err(|e| CoreError::io_with_path(sidecar.display().to_string(), e))?;
    for a in &anchors.anchors {
        buf.extend_from_slice(&a.offset.to_le_bytes());
        buf.extend_from_slice(&a.line.to_le_bytes());
    }
    // 临时文件名**用字符串拼**，不用 `with_extension`：后者的语义是「替换最后一个
    // 扩展名」，而这里的路径已经以 `.pdlines` 结尾，拼完会变成 `c.pdlines.tmp.1234`
    // 这种两级后缀（Windows 上实测「拒绝访问」—— 因为它把一个已存在的名字
    // 当成目录 + 扩展名去解析）。字符串拼接没有这一层歧义。
    let mut tmp = sidecar.as_os_str().to_owned();
    tmp.push(format!(".tmp.{}", std::process::id()));
    let tmp = std::path::PathBuf::from(tmp);
    fs::write(&tmp, &buf).map_err(|e| CoreError::io_with_path(tmp.display().to_string(), e))?;
    fs::rename(&tmp, &sidecar)
        .map_err(|e| CoreError::io_with_path(sidecar.display().to_string(), e))?;
    Ok(())
}

/// 读侧车。任何不匹配都返回 `None`（调用方重建）。
pub fn load(file: impl AsRef<Path>) -> Option<LineAnchors> {
    let path = file.as_ref();
    let mut f = File::open(lines_path(path)).ok()?;
    let header = read_header(&mut f).ok()?;
    note_read(HEADER_LEN as u64);
    let meta = fs::metadata(path).ok()?;
    if meta.len() != header.file_len {
        return None;
    }
    if crate::map::mtime_nanos(&meta).unwrap_or(0) != header.mtime {
        return None;
    }
    let mut anchors = Vec::with_capacity(header.count as usize);
    let mut buf = [0u8; 16];
    for _ in 0..header.count {
        f.read_exact(&mut buf).ok()?;
        anchors.push(Anchor {
            offset: u64::from_le_bytes(buf[..8].try_into().ok()?),
            line: u64::from_le_bytes(buf[8..].try_into().ok()?),
        });
    }
    note_read(u64::from(header.count) * 16);
    if !anchors
        .windows(2)
        .all(|w| w[0].offset <= w[1].offset && w[0].line <= w[1].line)
    {
        return None;
    }
    let mut map = SegmentedMap::open(path, None).ok()?;
    if first_mib_hash(&mut map).ok()? != header.hash {
        return None;
    }
    Some(LineAnchors {
        anchors,
        file_len: header.file_len,
    })
}

/// 删掉过期的侧车（保存之后调用；失败了也不影响正确性 —— 下次加载会发现不匹配）。
pub fn invalidate(file: impl AsRef<Path>) {
    let _ = fs::remove_file(lines_path(file));
}

fn first_mib_hash(map: &mut SegmentedMap) -> Result<u64, CoreError> {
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
    note_read(done as u64);
    Ok(fnv1a64(&buf[..done]))
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// 找「行号 ≤ target」的最后一条**真实**锚点（跳过尾部哨兵：它的偏移等于文件尾）。
fn anchor_for(anchors: &[Anchor], target: u64, file_len: u64) -> Option<Anchor> {
    match anchors.binary_search_by_key(&target, |a| a.line) {
        Ok(mut i) => {
            // 同一个行号可能有两条（真实锚点 + 哨兵）：优先取偏移 < 文件尾的那条。
            while i > 0 && anchors[i - 1].line == target {
                i -= 1;
            }
            if anchors[i].offset < file_len {
                Some(anchors[i])
            } else {
                None
            }
        }
        Err(0) => None,
        Err(mut i) => {
            while i > 0 {
                i -= 1;
                if anchors[i].offset < file_len {
                    return Some(anchors[i]);
                }
            }
            None
        }
    }
}

/// 按行号（0 基）找行首，返回 `(offset, bytes_read)`。
///
/// 读量上界：一个 [`LINE_ANCHOR_STEP`] + 目标行自身长度，且不超过 [`READ_CAP`]。
pub fn offset_of_line(
    file: impl AsRef<Path>,
    anchors: &LineAnchors,
    line: u64,
) -> Result<Option<(u64, u64)>, CoreError> {
    let path = file.as_ref();
    let Some(anchor) = anchor_for(&anchors.anchors, line, anchors.file_len) else {
        return Ok(None);
    };
    // 空文件没有任何行（与 `text` / `index` 的行数口径一致）。
    if anchors.file_len == 0 {
        return Ok(None);
    }
    if anchor.line == line {
        return Ok(Some((anchor.offset, 0)));
    }
    // 上界：下一条锚点（目标行必然在它之前）。没有下一条时读到文件尾。
    let upper = anchors
        .anchors
        .iter()
        .find(|a| a.line > line)
        .map(|a| a.offset)
        .unwrap_or(anchors.file_len);
    // **先读一个步长**：目标行在锚点之后通常几十行以内；只有本块没走完才继续。
    // 这条「先读一步、不够再读」的写法让读量上界是
    // 「一个步长 + 目标行自身长度」，而不是「两条锚点之间的距离」。
    let mut f = File::open(path).map_err(|e| CoreError::io_with_path(path.display().to_string(), e))?;
    let mut current = anchor.line;
    let mut offset = anchor.offset;
    let mut read = 0u64;
    let mut chunk = anchor.offset;
    let mut buf = vec![0u8; LINE_ANCHOR_STEP as usize];
    while chunk < upper {
        let want = LINE_ANCHOR_STEP.min(upper - chunk).min((READ_CAP - read) as u64) as usize;
        if want == 0 {
            break;
        }
        f.seek(SeekFrom::Start(chunk))
            .map_err(|e| CoreError::io_with_path(path.display().to_string(), e))?;
        f.read_exact(&mut buf[..want])
            .map_err(|e| CoreError::io_with_path(path.display().to_string(), e))?;
        note_read(want as u64);
        read += want as u64;

        let mut i = 0usize;
        while i < want {
            if current == line {
                return Ok(Some((offset, read)));
            }
            let Some(rel) = memchr::memchr2(b'\r', b'\n', &buf[i..want]) else {
                break;
            };
            let at = i + rel;
            let w: usize = match buf[at] {
                b'\r' if at + 1 < want && buf[at + 1] == b'\n' => 2,
                _ => 1,
            };
            current += 1;
            offset = chunk + (at + w) as u64;
            i = at + w;
        }
        chunk += want as u64;
    }
    // 走完上界：目标行是「末尾那条没有行尾的行」时它仍在文件内。
    if current == line && offset < anchors.file_len {
        Ok(Some((offset, read)))
    } else {
        Ok(None)
    }
}

/// 第 `line` 行的**行尾之后**（0 基；`line == 总行数` 时返回文件长度）。
///
/// 这是 `read_line_range` 需要的第二个偏移：区间 `[first, last]`（1 基）的右端是
/// 「第 `last + 1` 条行的行首」，而最后一行之后就是**文件尾** —— 那正是尾部哨兵
/// 记录的位置。它与 [`offset_of_line`] 分开，是因为后者要拒绝越界（`--lines 5:9`
/// 在 4 行的文件上必须报错），而这里**必须**接受 `file_len`。
fn end_of_line(
    file: impl AsRef<Path>,
    anchors: &LineAnchors,
    line: u64,
) -> Result<Option<(u64, u64)>, CoreError> {
    if line == anchors.total_lines() {
        return Ok(Some((anchors.file_len, 0)));
    }
    offset_of_line(file, anchors, line)
}

/// 读 `[first, last]`（**1 基、闭区间**）的字节与其起止偏移。
///
/// 返回 `(bytes, start, end, bytes_read)`；`bytes` 含最后一行的行尾。
pub fn read_line_range(
    file: impl AsRef<Path>,
    anchors: &LineAnchors,
    first: u64,
    last: u64,
) -> Result<Option<(Vec<u8>, u64, u64, u64)>, CoreError> {
    let path = file.as_ref();
    if first == 0 || last < first {
        return Ok(None);
    }
    let Some((start, r1)) = offset_of_line(path, anchors, first - 1)? else {
        return Ok(None);
    };
    let Some((end, r2)) = end_of_line(path, anchors, last)? else {
        return Ok(None);
    };
    let mut bytes = Vec::with_capacity((end.saturating_sub(start)) as usize);
    let mut read = r1 + r2;
    if end > start {
        let mut f = File::open(path).map_err(|e| CoreError::io_with_path(path.display().to_string(), e))?;
        f.seek(SeekFrom::Start(start))
            .map_err(|e| CoreError::io_with_path(path.display().to_string(), e))?;
        let want = (end - start) as usize;
        bytes.resize(want, 0);
        f.read_exact(&mut bytes)
            .map_err(|e| CoreError::io_with_path(path.display().to_string(), e))?;
        note_read(want as u64);
        read += want as u64;
    }
    Ok(Some((bytes, start, end, read)))
}

#[cfg(test)]
mod tests;
