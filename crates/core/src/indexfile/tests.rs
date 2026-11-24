//! 侧车持久化的单测。
//!
//! 本需求点名要三组「坏侧车 → 静默重建」：截断 / 魔数错 / 版本错 / 长度不符
//! （最后一组顺带覆盖了哈希与 mtime）。

use super::*;
use crate::index::IndexBuild;
use projectdocs_testutil::process_dir;
use std::sync::atomic::{AtomicU32, Ordering};

static SEQ: AtomicU32 = AtomicU32::new(0);

/// 临时目录里一个干净的 `.bin`。每个测试一个独立名字（测试并行跑）。
///
/// 目录落在**仓库内**（`.pdc-tmp/`）：本机的测试二进制写 `%TEMP%` 会被拒。
struct TempFile {
    path: PathBuf,
}

impl TempFile {
    fn new(name: &str, bytes: &[u8]) -> Self {
        let dir = process_dir("core/indexfile");
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("{name}-{}-{n}.bin", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    /// 侧车路径。
    fn sidecar(&self) -> PathBuf {
        sidecar_path(&self.path)
    }

    /// 覆盖侧车内容。
    fn write_sidecar(&self, bytes: &[u8]) {
        std::fs::write(self.sidecar(), bytes).unwrap();
    }

    /// 读出侧车内容（改坏它用）。
    fn read_sidecar(&self) -> Vec<u8> {
        std::fs::read(self.sidecar()).unwrap()
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_file(self.sidecar());
        let _ = std::fs::remove_file(tmp_path(&self.sidecar()));
    }
}

/// 造一个有内容的文件并建好索引，返回 `(临时文件, 索引, 哈希)`。
fn indexed(name: &str, data: &[u8]) -> (TempFile, LineIndex, u64) {
    let f = TempFile::new(name, data);
    let mut doc = crate::Document::open(f.path()).unwrap();
    let idx = IndexBuild::new().build(&mut doc, None).unwrap();
    assert!(idx.is_complete());
    let hash = first_mib_hash(doc.map_mut()).unwrap();
    (f, idx, hash)
}

// ── 路径与哈希 ────────────────────────────────────────────────────────

#[test]
fn sidecar_path_appends_pdindex() {
    assert_eq!(sidecar_path("a.txt"), PathBuf::from("a.pdindex"));
    assert_eq!(sidecar_path(r"big.log"), PathBuf::from(r"big.pdindex"));
    // 多级扩展名跟着最后一个走（`a.tar.gz` → `a.tar.pdindex`）
    assert_eq!(sidecar_path("a.tar.gz"), PathBuf::from("a.tar.pdindex"));
    // 没有扩展名
    assert_eq!(sidecar_path("README"), PathBuf::from("README.pdindex"));
    // 扩展名必须是 `.pdindex`（不是 SPEC 原文的 `.dshindex`）
    assert_eq!(SIDECAR_EXT, "pdindex");
}

#[test]
fn fnv1a64_matches_known_vectors() {
    // FNV-1a 64 的标准测试向量（公开、可复算）。
    assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
    assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
    assert_eq!(fnv1a64(b"foobar"), 0x8594_4171_f739_67e8);
    // 雪崩：改 1 个字节，哈希必须完全不同
    assert_ne!(fnv1a64(b"abcdef"), fnv1a64(b"abcdeg"));
}

#[test]
fn first_mib_hash_reads_at_most_one_mib() {
    // 8 MiB 文件：哈希只覆盖前 1 MiB。改动 1 MiB **之后**的字节，哈希必须不变。
    //
    // 注意：Windows 禁止改写**已映射**的文件（ERROR_USER_MAPPED_FILE），所以每次
    // 都需要先 `drop` 映射再写 —— 这也是生产路径的形状（哈希算完，映射才交给索引）。
    let mut data = vec![b'a'; 8 * 1024 * 1024];
    let f = TempFile::new("hash-range", &data);
    let h1 = {
        let mut map = crate::SegmentedMap::open(f.path(), None).unwrap();
        first_mib_hash(&mut map).unwrap()
    };

    data[2 * 1024 * 1024] = b'Z';
    std::fs::write(f.path(), &data).unwrap();
    let h2 = {
        let mut map = crate::SegmentedMap::open(f.path(), None).unwrap();
        first_mib_hash(&mut map).unwrap()
    };
    assert_eq!(h1, h2, "1 MiB 之后的改动不该影响哈希");

    // 改动第 1 MiB 之内的字节：哈希必须变。
    data[1024] = b'Q';
    std::fs::write(f.path(), &data).unwrap();
    let h3 = {
        let mut map = crate::SegmentedMap::open(f.path(), None).unwrap();
        first_mib_hash(&mut map).unwrap()
    };
    assert_ne!(h3, h1);
}

// ── 往返 ─────────────────────────────────────────────────────────────

#[test]
fn save_then_load_is_trusted_and_identical() {
    let mut data = Vec::new();
    for i in 0..50_000 {
        data.extend_from_slice(format!("line {i}\n").as_bytes());
    }
    let (f, idx, hash) = indexed("roundtrip", &data);
    assert!(save(f.path(), &idx, hash).unwrap());

    let mut map = crate::SegmentedMap::open(f.path(), None).unwrap();
    let loaded = load(f.path(), &mut map).unwrap();
    assert_eq!(loaded.trust, IndexTrust::Trusted);
    let got = loaded.index.expect("可信时必须有索引");
    assert!(got.is_complete());
    assert_eq!(got.anchors(), idx.anchors());
    assert_eq!(got.total_lines(), idx.total_lines());
    assert_eq!(got.total_lines(), Some(50_000));
}

#[test]
fn sidecar_is_small_and_fixed_layout() {
    let mut data = Vec::new();
    for i in 0..20_000 {
        data.extend_from_slice(format!("x{i}\n").as_bytes());
    }
    let (f, idx, hash) = indexed("small", &data);
    save(f.path(), &idx, hash).unwrap();
    let len = std::fs::metadata(f.sidecar()).unwrap().len();
    // 200 KB 文件只有 1 个 L1 锚点 + 哨兵 = 2 个 → 56 + 32 = 88 字节。
    let expect = (HEADER_LEN + idx.anchor_count() * 16) as u64;
    assert_eq!(len, expect, "侧车长度必须精确等于 头部 + 锚点数组");
}

#[test]
fn incomplete_index_is_not_written() {
    let f = TempFile::new("incomplete", b"a\nb\nc\n");
    let mut doc = crate::Document::open(f.path()).unwrap();
    let b = IndexBuild::new();
    b.cancel();
    let idx = b.build(&mut doc, None).unwrap();
    assert!(!idx.is_complete());
    let hash = first_mib_hash(doc.map_mut()).unwrap();
    assert!(!save(f.path(), &idx, hash).unwrap(), "未完成索引不得写侧车");
    assert!(!f.sidecar().exists(), "不该留下任何文件");
}

#[test]
fn save_overwrites_atomically_and_leaves_no_tmp() {
    let (f, idx, hash) = indexed("overwrite", b"one\ntwo\nthree\n");
    save(f.path(), &idx, hash).unwrap();
    // 再写一次（模拟「重建后又写回」）。
    save(f.path(), &idx, hash).unwrap();
    assert!(!tmp_path(&f.sidecar()).exists(), "临时文件必须被 rename 掉");
    let mut map = crate::SegmentedMap::open(f.path(), None).unwrap();
    assert!(load(f.path(), &mut map).unwrap().trust.is_trusted());
}

// ── 坏侧车：静默重建（本需求点名三组）────────────────────────────────

#[test]
fn absent_sidecar_is_reported_not_errored() {
    let f = TempFile::new("absent", b"hello\n");
    let mut map = crate::SegmentedMap::open(f.path(), None).unwrap();
    let got = load(f.path(), &mut map).unwrap();
    assert_eq!(got.trust, IndexTrust::Absent);
    assert!(got.index.is_none());
    assert!(!got.trust.is_trusted());
}

#[test]
fn truncated_sidecar_is_corrupt_not_an_error() {
    let (f, idx, hash) = indexed("truncated", b"aaa\nbbb\nccc\n");
    save(f.path(), &idx, hash).unwrap();
    let full = f.read_sidecar();
    // 砍掉一半（头部完整、锚点数组只剩一部分）。
    f.write_sidecar(&full[..full.len() / 2]);
    let mut map = crate::SegmentedMap::open(f.path(), None).unwrap();
    let got = load(f.path(), &mut map).unwrap();
    assert!(
        matches!(got.trust, IndexTrust::Corrupt { .. }),
        "{:?}",
        got.trust
    );
    assert!(got.index.is_none());

    // 连 56 字节的头都不够
    f.write_sidecar(&full[..10]);
    let mut map = crate::SegmentedMap::open(f.path(), None).unwrap();
    let got = load(f.path(), &mut map).unwrap();
    assert!(matches!(got.trust, IndexTrust::Corrupt { .. }));
}

#[test]
fn bad_magic_is_corrupt() {
    let (f, idx, hash) = indexed("magic", b"aaa\nbbb\n");
    save(f.path(), &idx, hash).unwrap();
    let mut bytes = f.read_sidecar();
    bytes[0] = b'X'; // 魔数第一位改掉
    f.write_sidecar(&bytes);
    let mut map = crate::SegmentedMap::open(f.path(), None).unwrap();
    let got = load(f.path(), &mut map).unwrap();
    assert!(
        matches!(got.trust, IndexTrust::Corrupt { reason } if reason.contains("魔数")),
        "{:?}",
        got.trust
    );
}

#[test]
fn bad_version_is_corrupt() {
    let (f, idx, hash) = indexed("version", b"aaa\nbbb\n");
    save(f.path(), &idx, hash).unwrap();
    let mut bytes = f.read_sidecar();
    bytes[8..12].copy_from_slice(&999u32.to_le_bytes());
    f.write_sidecar(&bytes);
    let mut map = crate::SegmentedMap::open(f.path(), None).unwrap();
    let got = load(f.path(), &mut map).unwrap();
    assert!(
        matches!(got.trust, IndexTrust::Corrupt { reason } if reason.contains("版本")),
        "{:?}",
        got.trust
    );
}

#[test]
fn len_mismatch_rejects_without_hashing() {
    let (f, idx, hash) = indexed("lenmiss", b"aaa\nbbb\n");
    save(f.path(), &idx, hash).unwrap();
    // 追加字节：大小变了。
    let mut more = std::fs::read(f.path()).unwrap();
    more.extend_from_slice(b"ccc\n");
    std::fs::write(f.path(), &more).unwrap();
    let mut map = crate::SegmentedMap::open(f.path(), None).unwrap();
    let got = load(f.path(), &mut map).unwrap();
    match got.trust {
        IndexTrust::LenMismatch {
            sidecar_len,
            actual_len,
        } => {
            assert_eq!(sidecar_len, 8);
            assert_eq!(actual_len, 12);
        }
        other => panic!("期望 LenMismatch，实得 {other:?}"),
    }
    assert!(got.index.is_none());
}

#[test]
fn mtime_mismatch_rejects() {
    let (f, idx, hash) = indexed("mtimemiss", b"aaa\nbbb\n");
    save(f.path(), &idx, hash).unwrap();
    // 伪造一个不同的 mtime：直接改侧车头部（比等文件系统 mtime 可靠）。
    let mut bytes = f.read_sidecar();
    let mt = i128::from_le_bytes(bytes[20..36].try_into().unwrap()) + 1;
    bytes[20..36].copy_from_slice(&mt.to_le_bytes());
    f.write_sidecar(&bytes);
    let mut map = crate::SegmentedMap::open(f.path(), None).unwrap();
    let got = load(f.path(), &mut map).unwrap();
    assert_eq!(got.trust, IndexTrust::MtimeMismatch);
    assert!(got.index.is_none());
}

#[test]
fn hash_mismatch_rejects_even_when_len_and_mtime_match() {
    // 本模块的核心：大小与 mtime 都可能骗人（等长覆写、mtime 精度不足），
    // 所以第三项（首 1 MiB 哈希）必须独立生效。
    let (f, idx, hash) = indexed("hashmiss", b"aaa\nbbb\nccc\n");
    save(f.path(), &idx, hash).unwrap();
    let mut bytes = f.read_sidecar();
    let bad = u64::from_le_bytes(bytes[36..44].try_into().unwrap()) ^ 0xFFFF;
    bytes[36..44].copy_from_slice(&bad.to_le_bytes());
    f.write_sidecar(&bytes);
    let mut map = crate::SegmentedMap::open(f.path(), None).unwrap();
    let got = load(f.path(), &mut map).unwrap();
    assert!(
        matches!(got.trust, IndexTrust::HashMismatch { .. }),
        "{:?}",
        got.trust
    );
}

#[test]
fn absurd_anchor_count_is_rejected_before_allocating() {
    // 头部被改坏成 40 亿个锚点 → 不检查会试图分配 64 GiB。
    let (f, idx, hash) = indexed("hugecount", b"aaa\nbbb\n");
    save(f.path(), &idx, hash).unwrap();
    let mut bytes = f.read_sidecar();
    bytes[52..56].copy_from_slice(&u32::MAX.to_le_bytes());
    f.write_sidecar(&bytes);
    let mut map = crate::SegmentedMap::open(f.path(), None).unwrap();
    let got = load(f.path(), &mut map).unwrap();
    assert!(
        matches!(got.trust, IndexTrust::Corrupt { reason } if reason.contains("锚点数")),
        "{:?}",
        got.trust
    );
}

#[test]
fn unsorted_anchors_are_rejected() {
    let (f, idx, hash) = indexed("unsorted", b"aaa\nbbb\n");
    save(f.path(), &idx, hash).unwrap();
    let mut bytes = f.read_sidecar();
    // 把哨兵的 byte_offset 改成一个不是文件尾的值（破坏「末项是哨兵」）。
    let last = HEADER_LEN + (idx.anchor_count() - 1) * 16;
    bytes[last..last + 8].copy_from_slice(&7u64.to_le_bytes());
    f.write_sidecar(&bytes);
    let mut map = crate::SegmentedMap::open(f.path(), None).unwrap();
    let got = load(f.path(), &mut map).unwrap();
    assert!(
        matches!(got.trust, IndexTrust::Corrupt { reason } if reason.contains("自洽")),
        "{:?}",
        got.trust
    );
}

#[test]
fn trust_names_are_stable_contract() {
    // 这些名字会进 JSON 诊断（`index_trust`），不可随意改名。
    assert_eq!(IndexTrust::Trusted.name(), "trusted");
    assert_eq!(IndexTrust::Absent.name(), "absent");
    assert_eq!(IndexTrust::MtimeMismatch.name(), "mtime_mismatch");
    assert_eq!(IndexTrust::Corrupt { reason: "x" }.name(), "corrupt");
    assert!(IndexTrust::Trusted.is_trusted());
    assert!(!IndexTrust::Absent.is_trusted());
}

#[test]
fn save_quiet_swallows_errors() {
    // 写到一个不存在的目录：`save_quiet` 必须返回 false 而不是 panic。
    let idx = LineIndex::from_anchors(
        vec![Anchor {
            byte_offset: 0,
            line_no: 0,
        }],
        true,
        0,
        Some(0),
    );
    let ok = save_quiet("此目录不存在-r4/x.bin", &idx, 0);
    assert!(!ok, "写不进去时应返回 false");
}
