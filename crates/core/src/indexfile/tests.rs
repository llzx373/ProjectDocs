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

// ── 批次 1.3：两个文件的侧车不能互相踩 ────────────────────────────────
//
// 这一节回答 PLAN §3 第 3 项里那句「侧车正确性」，以及「同一文件被两个标签
// 打开时语义是什么」。判据全部是**文件系统上真有两个不同的侧车文件**。

/// 两个不同文件（同一目录、同一种内容）各自写出**自己的**侧车，互不覆盖。
///
/// # 它怎么才会红
///
/// | 造红方式 | 哪一条断言先红 |
/// |---|---|
/// | `sidecar_path` 改成「固定名字」（比如目录下唯一的 `.pdindex`） | `a_sidecar != b_sidecar` 红 |
/// | `save` 里把目标写成「当前文档的侧车」而不是传入路径的侧车 | 两次保存落到同一个文件 → 第一个的侧车内容被第二个覆盖 → 第一条「两份内容不同」红 |
/// | 侧车不再记录 `file_len` / `hash` | 交叉**校验**那一节红（装载 B 的侧车去校验 A 的文件必须不可信） |
///
/// # 为什么两个文件的内容**故意不同**
///
/// 内容相同的话「互相覆盖」在**长度与哈希都相同**时不可见（两份侧车会逐字节
/// 相同，覆盖了也看不出来）。一份 20k 行、一份 3 行 → 锚点数不同、`file_len`
/// 不同，覆盖与被覆盖一眼就分得清。
#[test]
fn two_files_in_one_directory_get_two_sidecars() {
    // ── 文件 A：20k 行（2 个 L1 锚点：一段 + 哨兵）────────────────────
    let mut big = Vec::new();
    for i in 0..20_000 {
        big.extend_from_slice(format!("alpha {i}\n").as_bytes());
    }
    let (a, idx_a, hash_a) = indexed("side-by-side-a", &big);
    assert!(save(a.path(), &idx_a, hash_a).unwrap());
    let bytes_a = a.read_sidecar();

    // ── 文件 B：3 行（同样 2 个锚点，但 `file_len` / 哈希完全不同）─────
    let (b, idx_b, hash_b) = indexed("side-by-side-b", b"one\ntwo\nthree\n");
    assert!(save(b.path(), &idx_b, hash_b).unwrap());
    let bytes_b = b.read_sidecar();

    // ① 两个**不同**的侧车文件（路径是文件路径的函数，不是进程的单例）。
    assert_ne!(
        a.sidecar(),
        b.sidecar(),
        "两个不同文件的侧车路径必须不同：{:?} vs {:?}",
        a.sidecar(),
        b.sidecar()
    );
    // ② 两个文件都真的存在（第二次保存没有把第一个删掉/改名）。
    assert!(a.sidecar().exists(), "A 的侧车必须还在：{:?}", a.sidecar());
    assert!(b.sidecar().exists(), "B 的侧车必须还在：{:?}", b.sidecar());
    // ③ 内容不同（`file_len` 不同 → 头部就不同）。若被互相覆盖，这两份会相等。
    assert_ne!(bytes_a, bytes_b, "两份侧车必须记录各自的文件，不能是同一份");
    // ④ 各自装回去仍然是**可信**的、且锚点数与自己的文件对得上。
    for (f, want_anchors) in [(&a, idx_a.anchor_count()), (&b, idx_b.anchor_count())] {
        let mut map = crate::SegmentedMap::open(f.path(), None).unwrap();
        let loaded = load(f.path(), &mut map).unwrap();
        assert_eq!(loaded.trust, IndexTrust::Trusted, "{}", f.path().display());
        let got = loaded.index.expect("可信时必须有索引");
        assert_eq!(got.anchor_count(), want_anchors);
        assert_eq!(got.file_len(), map.len(), "侧车里记的必须是自己的 file_len");
    }

    // ⑤ 交叉校验：拿 B 的侧车去校验 A 的文件，必须**不可信**（大小不同 → 立刻拒）。
    //
    // 这一条是「侧车不会把行号张冠李戴」的最终判据：即使有人把侧车文件挪错了
    // 位置，三项信任条件里的第一项（`file_len`）就会挡住它。
    std::fs::copy(b.sidecar(), a.sidecar()).unwrap();
    let mut map_a = crate::SegmentedMap::open(a.path(), None).unwrap();
    let crossed = load(a.path(), &mut map_a).unwrap();
    assert!(
        !crossed.trust.is_trusted(),
        "B 的侧车套在 A 的文件上必须不可信，实际 {:?}",
        crossed.trust
    );
    assert!(
        matches!(crossed.trust, IndexTrust::LenMismatch { .. }),
        "长度不同应当先被长度条件挡住，实际 {:?}",
        crossed.trust
    );
}

/// **同一文件被两个标签打开**时：两个缓冲各自建索引、各自写侧车，
/// 写出来的字节**必然相同**（同一个文件、同一份 mtime、同样的锚点）。
///
/// # 这条测试定的是一个语义，不是一条实现
///
/// `Documents::push` 不按路径去重（1.1 的刻意决定）；生产路径由
/// `open_into_window` 的 `position_of` 在调用方挡住双开。但只要容器允许，
/// 就必须回答「两个缓冲都去写那个文件的侧车会发生什么」：
///
/// > **谁最后写都一样** —— 两份内容逐字节相同。
///
/// 所以并发写同一个侧车不是数据竞争级别的问题，而是「幂等写」。这依赖三件事：
/// ① 侧车内容只由「那个文件的字节 + mtime」决定（`persist` 从各自的 `Document`
/// 取 mtime，而两者指向同一个文件）；② `write_atomic` 是临时文件 + 原子 rename；
/// ③ 临时名带 pid（同进程内两个缓冲写同一目标的 tmp 路径相同 —— 但那是**串行**
/// 写，而且真撞上时最坏情形是「一方 rename 失败」，见 `write_atomic` 的错误分支：
/// 它会删掉 tmp 并返回错误，侧车保持上一份完整内容）。
///
/// # 它怎么才会红
///
/// 若 `persist` 用了「进程级的当前文档 mtime」而不是传入文档的 mtime，
/// 而两个标签各自看到不同的 mtime（文件在两个打开之间被 touch 过），
/// 两份侧车就会不同 —— 那正是这条断言要挡的。
#[test]
fn two_buffers_on_one_file_write_identical_sidecars() {
    let mut data = Vec::new();
    for i in 0..5_000 {
        data.extend_from_slice(format!("shared {i}\n").as_bytes());
    }
    let f = TempFile::new("same-file-twice", &data);
    // 侧车目录里不能有上一轮留下的东西（否则第一次 `load` 就命中，测不出写入）。
    let _ = std::fs::remove_file(f.sidecar());

    // 两个**独立的** Document 打开同一个文件 —— 与两个标签各持一份完全同形。
    let mut first = crate::Document::open(f.path()).unwrap();
    let mut second = crate::Document::open(f.path()).unwrap();

    let idx_first = IndexBuild::new().build(&mut first, None).unwrap();
    let idx_second = IndexBuild::new().build(&mut second, None).unwrap();
    assert_eq!(
        idx_first.anchors(),
        idx_second.anchors(),
        "同一个文件的两次扫描必须得到同一组锚点"
    );

    // 各自写一次（模拟两个后台索引各自完成时都去 `persist`）。
    let h1 = first_mib_hash(first.map_mut()).unwrap();
    assert!(save(f.path(), &idx_first, h1).unwrap());
    let after_first = std::fs::read(f.sidecar()).unwrap();

    let h2 = first_mib_hash(second.map_mut()).unwrap();
    assert_eq!(h1, h2, "同一个文件的同一个首 1 MiB 只能有一个哈希");
    assert!(save(f.path(), &idx_second, h2).unwrap());
    let after_second = std::fs::read(f.sidecar()).unwrap();

    assert_eq!(
        after_first, after_second,
        "两个缓冲写出的侧车必须逐字节相同（谁最后写都一样）"
    );

    // 装回去仍然可信，且行数正确。
    let mut map = crate::SegmentedMap::open(f.path(), None).unwrap();
    let loaded = load(f.path(), &mut map).unwrap();
    assert_eq!(loaded.trust, IndexTrust::Trusted);
    assert_eq!(loaded.index.unwrap().total_lines(), Some(5_000));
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
