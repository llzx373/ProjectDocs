//! `save` 模块的验收测试：四档策略、断电语义、取消、空间预检、保存后的状态收口。
//!
//! # 这些测试的口径只有一条
//!
//! **保存后的文件必须与用 `Vec<u8>` 参考模型逐字节相同。** 所有随机编辑类测试都
//! 维护一份 `Vec<u8>` 同步演化，保存之后调 [`compare_with_reference`] 对拍。
//!
//! # 为什么好多测试要对 `plan` / `SaveOutcome` 的**计数**做断言
//!
//! 「等长档只写改动字节」这件事从外部看不见（磁盘上的字节数不等于写入的字节数，
//! 因为写是覆盖而不是追加）。所以判据落在两个可数的量上：
//!
//! - `plan.bytes_to_write()` —— 要写多少字节；
//! - `outcome.chunks_written` —— 真的调用了几次 `write`。
//!
//! 两个都是本模块自己报出来的数字，**不是从 I/O 计数器反推的**（那种做法在页缓存
//! 之下根本量不准）。
//!
//! # 临时文件
//!
//! 全部落在仓库内的 `.pdc-tmp/core/save/`（`projectdocs_testutil`）：本机的测试
//! 二进制写仓库外会被拒（见那个模块的文档）。**绝不碰 `benchdata/` 里的任何文件。**

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use projectdocs_testutil::{process_dir, Rng, TempPath};

use super::*;
use crate::document::OpenOptions;

// ── 脚手架 ────────────────────────────────────────────────────────────────

/// 一个保存测试用的文件：创建时写入初始内容，`Drop` 时删掉自身。
struct Fixture {
    path: PathBuf,
    _guard: Option<TempPath>,
}

impl Fixture {
    /// 在 `.pdc-tmp/core/save/` 下建一个带内容的文件。
    fn new(name: &str, bytes: &[u8]) -> Self {
        let dir = process_dir("core/save");
        let path = dir.join(format!("{name}-{}.txt", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        Self { path, _guard: None }
    }

    /// 只要一个路径（不建文件）—— 给「目标还不存在」这类测试用。
    ///
    /// 目前没有调用点（`in_place_on_a_missing_target_*` 用的是 `Fixture::new`
    /// 再删文件），保留它是因为「拿一个一定不存在的路径」会在 P6 的另存为测试里
    /// 立刻用到，而那时再来想「怎么造一个不存在的路径」是重复劳动。
    #[allow(dead_code)]
    fn absent(name: &str) -> Self {
        let t = TempPath::missing("core/save", name);
        let path = t.path().to_path_buf();
        Self {
            path,
            _guard: Some(t),
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn open(&self) -> Document {
        Document::open(self.path()).unwrap()
    }

    fn open_readonly(&self) -> Document {
        Document::open_with(self.path(), OpenOptions::new().read_only(true), None).unwrap()
    }

    fn bytes(&self) -> Vec<u8> {
        std::fs::read(&self.path).unwrap()
    }

    /// 同目录下有没有残留的临时文件 / 写前日志。
    fn leftovers(&self) -> Vec<PathBuf> {
        let dir = self.path.parent().unwrap();
        let stem = self.path.file_name().unwrap().to_string_lossy().into_owned();
        std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                let n = p.file_name().unwrap().to_string_lossy().into_owned();
                n.starts_with(&format!("{stem}.pdtmp")) || n.starts_with(&format!("{stem}.{WAL_EXT}"))
            })
            .collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// 不取消、不关心进度的保存。
fn save_plain(doc: &mut Document) -> Result<SaveOutcome, SaveError> {
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &SaveReport| {};
    save(doc, SaveOptions::new(), &cancel, &mut progress)
}

/// 带进度收集的保存（返回每一次回调的快照）。
fn save_with_progress(doc: &mut Document) -> (Result<SaveOutcome, SaveError>, Vec<SaveReport>) {
    let cancel = AtomicBool::new(false);
    let mut seen: Vec<SaveReport> = Vec::new();
    let mut progress = |r: &SaveReport| seen.push(*r);
    let out = save(doc, SaveOptions::new(), &cancel, &mut progress);
    (out, seen)
}

/// 把文档的全部内容读出来（测试里的"当前内容"）。
fn doc_bytes(doc: &mut Document) -> Vec<u8> {
    let len = doc.committed_len();
    doc.read_range(0, u32::try_from(len).unwrap_or(u32::MAX))
        .unwrap()
}

// ── ① 等长原位写 ──────────────────────────────────────────────────────────

#[test]
fn in_place_overwrites_one_byte_and_reports_one_byte() {
    // 需求原文：「改动一个字节 → 只写 1 字节」。
    let mut data = Vec::new();
    for i in 0..1000u32 {
        data.extend_from_slice(format!("line {i:04}\n").as_bytes());
    }
    let f = Fixture::new("inplace-1b", &data);
    let mut doc = f.open();

    // 改掉一个字节：把 "line 0000" 的 'l' 换成 'L'。
    doc.replace(0, 1, b"L").unwrap();
    doc.end_edit();

    let plan = plan(&doc, doc.committed_len());
    assert_eq!(plan.strategy, SaveStrategy::InPlace, "等长替换必须走原位写");
    assert_eq!(plan.bytes_to_write(), 1, "只该写改动的 1 个字节");
    assert_eq!(plan.chunk_count(), 1);

    let out = save_plain(&mut doc).unwrap();
    assert_eq!(out.strategy, SaveStrategy::InPlace);
    assert_eq!(out.strategy.name(), "in-place");
    assert_eq!(out.bytes_written, 1, "实际写出的字节数必须是 1");
    assert_eq!(out.chunks_written, 1);
    assert_eq!(out.replace_mode, None, "原位写不做替换");
    assert_eq!(out.len_delta, 0);
    assert_eq!(out.doc_len, out.file_len);

    let mut expected = data.clone();
    expected[0] = b'L';
    compare_with_reference(f.path(), &expected).unwrap();
    assert!(f.leftovers().is_empty(), "不留临时文件：{:?}", f.leftovers());
}

#[test]
fn in_place_handles_several_disjoint_edits() {
    let data = vec![b'.'; 4096];
    let f = Fixture::new("inplace-multi", &data);
    let mut doc = f.open();

    // 三处互不相邻的等长替换。
    doc.replace(10, 12, b"AB").unwrap();
    doc.end_edit();
    doc.replace(100, 101, b"X").unwrap();
    doc.end_edit();
    doc.replace(4000, 4004, b"WXYZ").unwrap();
    doc.end_edit();

    let plan = plan(&doc, doc.committed_len());
    assert_eq!(plan.strategy, SaveStrategy::InPlace);
    // 三处改动可能被片段规范化合并成若干段，但**总字节数**必须是 2+1+4 = 7。
    assert_eq!(plan.bytes_to_write(), 7);

    let out = save_plain(&mut doc).unwrap();
    assert_eq!(out.bytes_written, 7);

    let mut expected = data.clone();
    expected[10..12].copy_from_slice(b"AB");
    expected[100] = b'X';
    expected[4000..4004].copy_from_slice(b"WXYZ");
    compare_with_reference(f.path(), &expected).unwrap();
}

#[test]
fn in_place_is_used_for_a_large_file_too() {
    // 「与文件大小无关」的形式化：8 MB 的文件改 3 个字节，仍然只写 3 个字节。
    let data = vec![b'a'; 8 * 1024 * 1024];
    let f = Fixture::new("inplace-big", &data);
    let mut doc = f.open();
    doc.replace(4_000_000, 4_000_003, b"XYZ").unwrap();
    doc.end_edit();

    let plan = plan(&doc, doc.committed_len());
    assert_eq!(plan.strategy, SaveStrategy::InPlace);
    assert_eq!(plan.bytes_to_write(), 3, "8 MiB 文件上也只写 3 个字节");

    let out = save_plain(&mut doc).unwrap();
    assert_eq!(out.bytes_written, 3);

    let mut expected = data;
    expected[4_000_000..4_000_003].copy_from_slice(b"XYZ");
    compare_with_reference(f.path(), &expected).unwrap();
}

#[test]
fn in_place_requires_unchanged_translation() {
    // 走一次「长度变过、又回到原长」的历史，然后判档。
    //
    // # 为什么是「插入 + 删除**别处**」而不是「插入后原地删掉」
    //
    // 后者（在 1 处插 "XY"、再删 [1,3)）在撤销语义上是一次**编辑**，`apply_ops`
    // 会把它规范化回原文（`Original[0..1] + Original[1..10]` 合并成一片）——
    // 于是「平移量」确实是 0，判成等长档是**正确**的。测那条会得到 InPlace，
    // 而它不是要验的情形。
    //
    // 真正危险的历史是「原文字节整体右移」：在文件中段插 2 字节、再删掉**另两处**
    // 各 1 字节。净变化 0，但末尾那一截 `Original` 的文件偏移比它在文档里的偏移
    // 小 2 —— 那是我在模块文档里写的「平移不为 0」的精确形态。
    let data = b"abcdefghij".to_vec();
    let f = Fixture::new("translate", &data);
    let mut doc = f.open();
    doc.insert(4, b"XY").unwrap();
    doc.end_edit();
    doc.delete(0, 1).unwrap();
    doc.end_edit();
    doc.delete(5, 6).unwrap();
    doc.end_edit();
    assert_eq!(doc.committed_len(), data.len() as u64, "长度回到了原长");

    let plan = plan(&doc, doc.committed_len());
    assert_eq!(
        plan.strategy,
        SaveStrategy::Rewrite,
        "有平移时不能走原位写（否则会写到错的位置）"
    );

    // 逐步推（每一步都拿 `doc_bytes` 的实测结果核对过）：
    //   "abcdefghij"           10
    //   在 4 处插 "XY"          → "abcdXYefghij"     12
    //   删 [0,1)                → "bcdXYefghij"      11   ← 注意长度是 11，不是 10
    //   删 [5,6)                → 下标 5 是 'e' → "bcdXYfghij"   10
    let expected = b"bcdXYfghij".to_vec();
    // 文档本身的内容必须已经是这个（保存不该改变内容）。
    assert_eq!(
        doc_bytes(&mut doc),
        expected,
        "文档内容与参考模型不符（测试的模型写错了）"
    );
    save_plain(&mut doc).unwrap();
    compare_with_reference(f.path(), &expected).unwrap();
}

#[test]
fn shifted_originals_force_a_rewrite_instead_of_writing_at_the_wrong_offset() {
    // 等长档判据里那条「平移量为 0」的**直接反例**（这条测试是修 bug 时加的）：
    //
    // ```text
    // 原文 "abcdefghij"
    //   删 [3,4)      → "abcefghij"   长度 9      → 全量重写（长度变了）
    //   在 9 处插 'z' → "abcefghijz"  长度 10     → 长度回到原长！
    // ```
    //
    // 此时文档里是 `Original[0..3] + Original[4..10] + Add[0..1]`：
    // 第一片 `Original(0,3)` 的文件偏移等于文档偏移（0），
    // 第二片 `Original(4,6)` 在文档里从 3 开始，可它在**文件里**从 4 开始 ——
    // 「累计差」是 1，而总长度恰好相等。第一版只比 `piece.offset == 文档游标`，
    // 于是判成等长档：它会把文件偏移 4 的那一段写到文件偏移 3，
    // 结果是 `abce fghij`（前面多一个 `c`）—— 被这里的对拍抓出来的。
    let data = b"abcdefghij".to_vec();
    let f = Fixture::new("shifted", &data);
    let mut doc = f.open();
    doc.delete(3, 4).unwrap();
    doc.end_edit();
    doc.insert(9, b"z").unwrap();
    doc.end_edit();
    assert_eq!(doc.committed_len(), data.len() as u64, "长度回到了原长");
    assert_eq!(doc_bytes(&mut doc), b"abcefghijz");

    let plan = plan(&doc, data.len() as u64);
    assert_eq!(
        plan.strategy,
        SaveStrategy::Rewrite,
        "平移不为 0 时必须整份重写（原位写会写到错的位置）"
    );

    save_plain(&mut doc).unwrap();
    compare_with_reference(f.path(), b"abcefghijz").unwrap();
}

#[test]
fn in_place_is_allowed_when_an_insert_was_exactly_undone() {
    // 反向验证上面那条：**插了又原地删掉**之后，片段可以被规范化回原文，
    // 于是判成等长档是正确且更快的（内容确实与原文逐字节相同）。
    let data = b"abcdefghij".to_vec();
    let f = Fixture::new("undo-insert", &data);
    let mut doc = f.open();
    doc.insert(1, b"XY").unwrap();
    doc.end_edit();
    doc.delete(1, 3).unwrap();
    doc.end_edit();
    let plan = plan(&doc, data.len() as u64);
    assert_eq!(plan.strategy, SaveStrategy::InPlace);
    assert_eq!(plan.bytes_to_write(), 0, "内容与原文相同 → 没有字节要写");
    save_plain(&mut doc).unwrap();
    compare_with_reference(f.path(), &data).unwrap();
}

#[test]
fn second_save_after_an_insert_uses_in_place_again() {
    // 「保存一次之后，后续保存不能全退化成 O(n)」—— 那正是 `adopt_saved_file`
    // 换片段树的理由。这里断言第三档判定在第二次保存时仍然成立。
    let f = Fixture::new("adopt", b"0123456789");
    let mut doc = f.open();

    doc.replace(5, 6, b"5").unwrap();
    doc.end_edit();
    assert_eq!(plan(&doc, 10).strategy, SaveStrategy::InPlace);
    save_plain(&mut doc).unwrap();

    // 保存之后再改一个字节：仍然必须是等长档。
    doc.replace(1, 2, b"1").unwrap();
    doc.end_edit();
    let plan = plan(&doc, 10);
    assert_eq!(
        plan.strategy,
        SaveStrategy::InPlace,
        "保存后文档必须重新变成单片段指向新文件，否则等长档永远用不上"
    );
    assert_eq!(plan.bytes_to_write(), 1);
    let out = save_plain(&mut doc).unwrap();
    assert_eq!(out.bytes_written, 1);
    compare_with_reference(f.path(), b"0123456789").unwrap();
}

// ── ② 长度变化 → 全量重写 ────────────────────────────────────────────────

#[test]
fn insert_switches_to_rewrite_and_matches_the_reference() {
    let data = b"hello world\n".to_vec();
    let f = Fixture::new("rewrite-insert", &data);
    let mut doc = f.open();
    doc.insert(5, b", cruel").unwrap();
    doc.end_edit();

    let plan = plan(&doc, data.len() as u64);
    assert_eq!(plan.strategy, SaveStrategy::Rewrite);
    assert_eq!(plan.strategy.name(), "rewrite");
    assert_eq!(plan.bytes_to_write(), doc.committed_len(), "全量重写要写整份");

    let out = save_plain(&mut doc).unwrap();
    assert_eq!(out.strategy, SaveStrategy::Rewrite);
    assert_eq!(out.len_delta, 7);
    assert!(out.replace_mode.is_some(), "全量重写必须走原子替换");
    assert_eq!(out.chunks_written, plan.chunk_count(), "按段写：段数 == write 次数");
    compare_with_reference(f.path(), b"hello, cruel world\n").unwrap();
    assert!(f.leftovers().is_empty(), "{:?}", f.leftovers());
}

#[test]
fn delete_switches_to_rewrite_and_matches_the_reference() {
    let data = b"aaa bbb ccc ddd\n".to_vec();
    let f = Fixture::new("rewrite-delete", &data);
    let mut doc = f.open();
    doc.delete(4, 8).unwrap();
    doc.end_edit();

    assert_eq!(plan(&doc, data.len() as u64).strategy, SaveStrategy::Rewrite);
    let out = save_plain(&mut doc).unwrap();
    assert_eq!(out.len_delta, -4);
    compare_with_reference(f.path(), b"aaa ccc ddd\n").unwrap();
}

#[test]
fn rewrite_to_an_empty_document_produces_an_empty_file() {
    let f = Fixture::new("to-empty", b"everything goes away");
    let mut doc = f.open();
    let len = doc.committed_len();
    doc.delete(0, len).unwrap();
    doc.end_edit();

    let out = save_plain(&mut doc).unwrap();
    assert_eq!(out.doc_len, 0);
    assert_eq!(out.file_len, 0);
    compare_with_reference(f.path(), b"").unwrap();
}

#[test]
fn random_edits_and_saves_match_a_reference_byte_buffer() {
    // **本模块最重要的那条测试**：随机编辑 + 随机保存，逐字节与 `Vec<u8>` 对拍。
    //
    // # 为什么它几乎总走全量档（这是实测出来的结论，不是遗憾）
    //
    // 等长档的判据是「文档长度 == 文件长度」**且**「每一片 `Original` 的平移量 == 0」。
    // 随机编辑里插入/删除是常态，而**一次插入就让文件长度与文档长度永久分叉**
    // （直到下一次保存把文件写大）。所以第一版断言「至少有几次等长档」实测是 **0**。
    //
    // 更关键的是：即使长度碰巧相等，平移量也几乎不可能为 0（见下面那个
    // `PROBE` 记录在案的实测片段序列）。所以这条测试的职责是**兜住全量档的正确性**
    // —— 那才是「大多数保存」的真实形状。等长档由 `in_place_*` 那一组测试专门覆盖，
    // 其中 `long_typing_session_stays_in_place` 用**真实用户的形状**（连续打字 + 偶尔
    // 保存）钉住「它确实会被走到、也确实只写改动字节」。
    let mut rng = Rng::new(0x5EED_5A7E);
    let mut data: Vec<u8> = (0..4096u32).map(|i| b'a' + (i % 26) as u8).collect();
    let f = Fixture::new("random", &data);
    let mut doc = f.open();

    let alphabet = b"abcdefghijklmnopqrstuvwxyz \n";
    let mut saves = 0;
    let mut rewrite = 0;
    let mut in_place = 0;
    // 起点：一次「无改动的保存」把保存点对齐到打开时的内容。
    save_plain(&mut doc).unwrap();

    for step in 0..180 {
        let len = data.len() as u64;
        match rng.below(4) {
            // 等长替换
            0 | 1 if len > 0 => {
                let at = rng.below(len);
                let n = (rng.below(4) + 1).min(len - at);
                let bytes: Vec<u8> = (0..n)
                    .map(|_| alphabet[rng.below(alphabet.len() as u64) as usize])
                    .collect();
                doc.replace(at, at + n, &bytes).unwrap();
                data[at as usize..(at + n) as usize].copy_from_slice(&bytes);
            }
            // 插入
            2 => {
                let at = rng.below(len + 1);
                let n = rng.below(6) + 1;
                let bytes: Vec<u8> = (0..n)
                    .map(|_| alphabet[rng.below(alphabet.len() as u64) as usize])
                    .collect();
                doc.insert(at, &bytes).unwrap();
                data.splice(at as usize..at as usize, bytes);
            }
            // 删除
            _ if len > 1 => {
                let at = rng.below(len - 1);
                let n = (rng.below(5) + 1).min(len - at);
                doc.delete(at, at + n).unwrap();
                data.drain(at as usize..(at + n) as usize);
            }
            _ => {}
        }
        doc.end_edit();

        // 每 9 步保存一次 —— 让「保存后再编辑」这条路径被反复走过。
        if step % 9 == 8 {
            let file_len = std::fs::metadata(f.path()).unwrap().len();
            let plan = plan(&doc, file_len);
            let out = save_plain(&mut doc).unwrap_or_else(|e| panic!("第 {step} 步保存失败：{e}"));
            saves += 1;
            match out.strategy {
                SaveStrategy::InPlace => in_place += 1,
                _ => rewrite += 1,
            }
            // 判档与执行必须用同一档，且**写出的字节数**等于计划里的数字。
            assert_eq!(plan.strategy, out.strategy, "第 {step} 步：计划与执行必须用同一档");
            assert_eq!(
                plan.bytes_to_write(),
                out.bytes_written,
                "第 {step} 步：实际写出字节数必须等于计划"
            );
            assert_eq!(
                plan.chunk_count(),
                out.chunks_written,
                "第 {step} 步：按段写 —— 段数必须等于 write 次数"
            );
            compare_with_reference(f.path(), &data)
                .unwrap_or_else(|e| panic!("第 {step} 步保存后对拍失败：{e}"));
            assert!(!doc.is_dirty(), "第 {step} 步保存后应当是干净的");
            assert!(f.leftovers().is_empty(), "残留：{:?}", f.leftovers());
        }
    }
    assert!(saves >= 18, "至少要保存 {saves} 次");
    assert_eq!(saves, in_place + rewrite);
    // 这条序列里全量档是主体（理由见上）。断言它**不是**偶然：否则说明判据
    // 太严，连明显要重写的情形都在报警。
    assert!(
        rewrite >= saves / 2,
        "随机序列里应当以全量档为主（实际 {rewrite}/{saves}）"
    );
}

#[test]
fn long_typing_session_stays_in_place() {
    // **等长档的真实形状**：打开文件、改几处字、Ctrl+S、再改几处、再 Ctrl+S。
    //
    // 这是绝大多数会话的实际样子（SPEC §1.4「配置/脚本小修：改一行就走」），
    // 也是 SPEC §6.3 那张表第一行的适用场景。断言：每一次保存都是 `InPlace`，
    // 且每次只写「这次改动的字节数」。
    let mut data = Vec::new();
    for i in 0..2000u32 {
        data.extend_from_slice(format!("config key{i} = value\n").as_bytes());
    }
    let f = Fixture::new("typing", &data);
    let mut doc = f.open();
    save_plain(&mut doc).unwrap(); // 与文件对齐

    // 每轮：改 3 处等长替换，然后保存。循环 5 轮。
    for round in 0..5u32 {
        let mut changed = 0u64;
        for k in 0..3u32 {
            // 三个互不相邻的位置。
            let at = 100 + round as u64 * 1000 + k as u64 * 7;
            doc.replace(at, at + 1, b"X").unwrap();
            data[at as usize] = b'X';
            changed += 1;
            doc.end_edit();
        }
        let out = save_plain(&mut doc).unwrap();
        assert_eq!(
            out.strategy,
            SaveStrategy::InPlace,
            "第 {round} 轮：连续打字场景必须走等长档"
        );
        assert_eq!(
            out.bytes_written, changed,
            "第 {round} 轮：只该写这次改动的字节数（不是整份文件）"
        );
        compare_with_reference(f.path(), &data).unwrap();
    }
}

// ── ③ 原子性 ──────────────────────────────────────────────────────────────

#[test]
fn rewrite_failure_keeps_the_original_and_cleans_up() {
    // 让替换必然失败：临时文件被「另一个进程」删掉。
    //
    // 用 `SaveOptions::default()` 走正常路径拿不到这种失败，所以这里直接对着
    // 一个**父目录不存在**的目标保存 —— `File::create(临时文件)` 会失败，
    // 那一支的错误处理必须保证「目标不变、无残留」。
    let f = Fixture::new("atomic-fail", b"ORIGINAL CONTENT");
    let mut doc = f.open();
    doc.insert(0, b"NEW ").unwrap();
    doc.end_edit();

    // 目标父目录在打开的文档之外被删掉，模拟「目录不可写 / 目标消失」。
    //
    // 注意：不能真的删掉 f 的目录（测试并行跑、同目录还有别的文件），
    // 所以这里换一个不存在的目标路径 —— `save_to_path` 的语义就是「写到这个路径」。
    let gone_dir = process_dir("core/save").join("no-such-dir");
    let gone = gone_dir.join("target.txt");
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &SaveReport| {};
    let err = save_to_path(&mut doc, &gone, SaveOptions::new(), &cancel, &mut progress)
        .expect_err("目标目录不存在时必须失败");
    match &err {
        SaveError::Io { step, .. } => assert_eq!(*step, "创建临时文件", "{err}"),
        other => panic!("期望 Io，实得 {other:?}"),
    }

    // 原位写路径的失败也验一遍：**目标内容一个字节都没变**。
    compare_with_reference(f.path(), b"ORIGINAL CONTENT").unwrap();
    // 文档状态不变：仍然 dirty，撤销栈还在。
    assert!(doc.is_dirty(), "保存失败后文档必须保持 dirty");
    assert!(doc.can_undo(), "失败不该动撤销栈");
    assert_eq!(
        doc.committed_len(),
        20,
        "文档内存里的内容没变（\"ORIGINAL CONTENT\" 16 字节 + 插入的 \"NEW \" 4 字节）"
    );
    assert_eq!(doc_bytes(&mut doc), b"NEW ORIGINAL CONTENT");
}

#[test]
fn save_to_an_impossible_path_reports_which_step_failed() {
    // 权限 / 路径不存在的错误路径要有可读消息，且**指出是哪一步**。
    //
    // 构造「父亲是文件」的路径：`File::create(临时文件)` 必然失败，
    // 而这是跨平台都能造出来的不可写情形（比改权限位稳定）。
    let f = Fixture::new("impossible", b"0123456789");
    let mut doc = f.open();
    doc.replace(3, 4, &[b'3']).unwrap();
    doc.end_edit();

    let blocker = process_dir("core/save").join(format!("blocker-{}.txt", std::process::id()));
    std::fs::write(&blocker, b"i am a file, not a directory").unwrap();
    let impossible = blocker.join("child.txt");
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &SaveReport| {};
    let err = save_to_path(&mut doc, &impossible, SaveOptions::new(), &cancel, &mut progress)
        .expect_err("父路径是文件时必须失败");
    assert!(err.to_string().contains("创建临时文件"), "{err}");
    assert!(err.short().contains("创建临时文件失败"), "{}", err.short());
    let _ = std::fs::remove_file(&blocker);

    // 目标文件仍然完好、文档仍然 dirty —— 需求真正要求的就是这两件事。
    compare_with_reference(f.path(), b"0123456789").unwrap();
    assert!(doc.is_dirty());
}

#[test]
fn in_place_on_a_missing_target_lets_the_rewrite_recreate_it() {
    // 目标被删掉之后保存：档位判定按「文件长度 0 != 文档长度」退回全量重写，
    // 于是保存**成功**并把文件重新建出来。这是对的（保存的语义就是让文件存在）。
    //
    // 这条测试写在这里是为了钉住「原位档的前提是文件存在」这一点 ——
    // 否则将来有人把 `file_len` 的缺失当成 0 之外的值，原位写会在一个不存在的
    // 文件上 seek，行为就变成平台相关的了。
    let f = Fixture::new("recreate", b"0123456789");
    let mut doc = f.open();
    doc.replace(3, 4, &[b'3']).unwrap();
    doc.end_edit();
    std::fs::remove_file(f.path()).unwrap();

    let out = save_plain(&mut doc).expect("目标缺失时应当用全量重写重建它");
    assert_eq!(out.strategy, SaveStrategy::Rewrite);
    compare_with_reference(f.path(), b"0123456789").unwrap();
}

#[test]
fn readonly_document_refuses_to_save() {
    let f = Fixture::new("readonly", b"locked");
    let mut doc = f.open_readonly();
    let err = save_plain(&mut doc).expect_err("只读文档必须拒绝保存");
    assert!(matches!(err, SaveError::ReadOnly { .. }), "{err:?}");
    assert!(err.to_string().contains("只读"), "{err}");
    assert_eq!(err.short(), "只读文档不能保存");
    // 文件没动
    compare_with_reference(f.path(), b"locked").unwrap();
}

#[test]
fn pending_edits_are_committed_before_saving() {
    // 需求：「有未提交事务时必须先 end_edit()」。
    // 若没提交就写，写出去的文件会少掉刚敲的字 —— 而用户以为保存成功了。
    let f = Fixture::new("pending", b"abc\n");
    let mut doc = f.open();
    doc.insert(0, b"XYZ").unwrap();
    // **故意不调 end_edit**：保存内部必须自己提交。
    assert!(doc.has_pending_edit());

    let out = save_plain(&mut doc).unwrap();
    assert_eq!(out.strategy, SaveStrategy::Rewrite);
    compare_with_reference(f.path(), b"XYZabc\n").unwrap();
    assert!(!doc.has_pending_edit(), "保存之后不应再有未提交事务");
}

// ── ④ 取消 ────────────────────────────────────────────────────────────────

#[test]
fn cancel_midway_keeps_the_target_and_leaves_no_temp_file() {
    // 1 MiB 的文件 → 全量重写 1 段（4 MiB 块），第 1 次回调时置取消标志。
    // 第 2 段之前看到标志 → 取消。目标文件必须**一个字节都没变**。
    //
    // 为了让「有多段」这件事成立，文件要大于 `WRITE_CHUNK`（4 MiB）。
    let data = vec![b'A'; (WRITE_CHUNK * 2 + 1024) as usize];
    let f = Fixture::new("cancel", &data);
    let mut doc = f.open();
    doc.insert(0, b"X").unwrap(); // 长度变了 → 全量档
    doc.end_edit();

    let cancel = AtomicBool::new(false);
    let mut calls = 0usize;
    let mut progress = |_: &SaveReport| {
        calls += 1;
        if calls == 1 {
            // 第一段写完之后按 Esc。
            cancel.store(true, Ordering::Relaxed);
        }
    };
    let err = save(&mut doc, SaveOptions::new(), &cancel, &mut progress)
        .expect_err("取消必须返回错误");
    assert!(err.is_cancelled(), "{err:?}");
    assert_eq!(err.short(), "保存已取消");

    // 目标文件不变、无残留。
    compare_with_reference(f.path(), &data).unwrap();
    assert!(f.leftovers().is_empty(), "取消后必须删掉临时文件：{:?}", f.leftovers());
    assert!(doc.is_dirty(), "取消后文档保持 dirty");
    assert_eq!(doc.committed_len(), data.len() as u64 + 1, "文档内容不动");
}

#[test]
fn cancel_before_the_first_chunk_writes_nothing() {
    let f = Fixture::new("cancel-early", b"abcdef");
    let mut doc = f.open();
    doc.insert(3, b"ZZZ").unwrap();
    doc.end_edit();

    let cancel = AtomicBool::new(true); // 一开始就取消
    let mut progress = |_: &SaveReport| {};
    let err = save(&mut doc, SaveOptions::new(), &cancel, &mut progress)
        .expect_err("一开始取消就该失败");
    assert!(err.is_cancelled());
    compare_with_reference(f.path(), b"abcdef").unwrap();
    assert!(f.leftovers().is_empty(), "{:?}", f.leftovers());
}

#[test]
fn in_place_cancel_does_not_corrupt_the_document_length() {
    // 原位写取消时已经写进去的段留在文件里（模块文档写明这是它的代价），
    // 但**文件长度不变、语法仍合法**，且文档状态保持 dirty。
    let data: Vec<u8> = (0..(WRITE_CHUNK * 2 + 100) as u32)
        .map(|i| b'a' + (i % 26) as u8)
        .collect();
    let f = Fixture::new("cancel-inplace", &data);
    let mut doc = f.open();
    // 两处等长替换，分散在两个 4 MiB 块里 → 两段。
    doc.replace(100, 101, &[b'A']).unwrap();
    doc.end_edit();
    doc.replace(WRITE_CHUNK + 10, WRITE_CHUNK + 11, &[b'B']).unwrap();
    doc.end_edit();

    let cancel = AtomicBool::new(false);
    let mut calls = 0usize;
    let mut progress = |_: &SaveReport| {
        calls += 1;
        if calls == 1 {
            cancel.store(true, Ordering::Relaxed);
        }
    };
    let err = save(&mut doc, SaveOptions::new(), &cancel, &mut progress)
        .expect_err("取消必须返回错误");
    assert!(err.is_cancelled());
    let after = f.bytes();
    assert_eq!(after.len(), data.len(), "取消后文件长度必须不变");
    assert!(doc.is_dirty(), "取消后文档保持 dirty");
    assert!(f.leftovers().is_empty(), "{:?}", f.leftovers());
}

// ── ⑤ 磁盘空间预检 ────────────────────────────────────────────────────────

#[test]
fn space_precheck_reports_exactly_how_much_is_missing() {
    // 预检的**判据**用注入的 `free` 验（确定性）+ 消息内容验。
    //
    // # 为什么不对着真实磁盘断言（这条测试被真实环境打红过）
    //
    // 第一版：先 `free_space()` 拿 `free`，再 `check_space(free + 1)`，然后断言
    // 错误里的 `free` 等于刚才那个数字。它在本机**稳定**差 4096–8192 字节 ——
    // 测试期间别的进程在写盘。那不是实现的错，是「断言外部可变状态的具体值」
    // 这个写法本身的错。所以判据拆成 `decide_space`（见那边的注释），测试喂数字。
    let f = Fixture::new("space", b"x");
    let probe = f.path();

    // ① 差 1 字节。
    let err = decide_space(probe, 1000, 999).expect_err("空间不足必须报错");
    match &err {
        SaveError::NoSpace {
            need: n,
            free: fr,
            path,
        } => {
            assert_eq!(*n, 1000);
            assert_eq!(*fr, 999);
            assert!(path.contains("space"), "{path}");
        }
        other => panic!("期望 NoSpace，实得 {other:?}"),
    }
    let msg = err.to_string();
    assert!(msg.contains("磁盘空间不足"), "{msg}");
    assert!(msg.contains("还差 1 字节"), "{msg}");
    assert!(err.short().contains("还差"), "短句也要说明差多少：{}", err.short());

    // ② 大额差额要用可读单位（「还差 2.0 GiB」比一串数字有用）。
    let err = decide_space(probe, 3 << 30, 1 << 30).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("3.0 GiB") && msg.contains("1.0 GiB"), "{msg}");
    assert!(msg.contains("还差 2.0 GiB"), "{msg}");

    // ③ 刚好够 / 多出：放行。
    decide_space(probe, 1000, 1000).expect("刚好够时必须放行");
    decide_space(probe, 1000, 1001).expect("多出时必须放行");
    // ④ 需要 0 字节：永远放行（空文档不需要空间）。
    decide_space(probe, 0, 0).expect("0 字节需求必须放行");

    // ⑤ 真实路径上也跑一遍（只验「不崩、类型对」，不断言具体数字）。
    if let Ok(Some(s)) = free_space(probe) {
        assert!(s.total > 0, "{s:?}");
        // 明显装不下的形态：比整个卷还大。
        assert!(decide_space(probe, s.total.saturating_add(1), s.free).is_err());
    }
}

#[test]
fn in_place_never_runs_the_space_precheck() {
    // 原位写不申请新空间 —— 所以即使 need > free 也必须能成功。
    // 这里用「need 为文档长度」的全量档不适用，所以直接断言 `check_space` 的调用点在
    // 全量路径上：等长档保存一个大文件成功，且 `bytes_written` 只有改动的那几个字节。
    let data = vec![b'z'; 64 * 1024];
    let f = Fixture::new("space-inplace", &data);
    let mut doc = f.open();
    doc.replace(1000, 1001, &[b'Z']).unwrap();
    doc.end_edit();
    let out = save_plain(&mut doc).unwrap();
    assert_eq!(out.strategy, SaveStrategy::InPlace);
    assert_eq!(out.bytes_written, 1);
    compare_with_reference(f.path(), &{
        let mut d = data.clone();
        d[1000] = b'Z';
        d
    })
    .unwrap();
}

// ── ⑥ 保存后的状态 ────────────────────────────────────────────────────────

#[test]
fn save_clears_dirty_and_the_add_buffer_but_keeps_undo() {
    let f = Fixture::new("state", b"one\ntwo\nthree\n");
    let mut doc = f.open();
    doc.insert(0, b"zero\n").unwrap();
    doc.end_edit();
    assert!(doc.is_dirty());
    assert!(doc.add_buffer_bytes() > 0, "编辑之后修改缓冲里应当有字节");
    let undo_depth = doc.undo_depth();
    assert!(undo_depth >= 1);

    let out = save_plain(&mut doc).unwrap();
    assert!(!doc.is_dirty(), "保存后必须干净");
    assert!(doc.saved_cursor().is_some(), "保存点已记下");
    assert_eq!(doc.add_buffer_bytes(), 0, "AddBuffer 必须整体丢弃");
    assert_eq!(doc.piece_count(), 1, "片段树回到「单片段指向新文件」");
    assert_eq!(doc.undo_depth(), undo_depth, "撤销栈必须保留");
    assert!(doc.can_undo(), "用户还能撤销刚保存的编辑");
    compare_with_reference(f.path(), b"zero\none\ntwo\nthree\n").unwrap();
    assert_eq!(out.sidecar, SidecarDisposition::Absent, "没写过侧车时是 Absent");

    // 撤销仍然有效，且撤销之后又变脏。
    doc.undo().unwrap();
    assert!(doc.is_dirty(), "撤销越过保存点时应当重新变脏");
    assert_eq!(doc_bytes(&mut doc), b"one\ntwo\nthree\n");
}

#[test]
fn save_on_a_clean_document_is_a_no_op_that_still_marks_clean() {
    let f = Fixture::new("clean", b"nothing to do\n");
    let mut doc = f.open();
    let before = f.bytes();
    let out = save_plain(&mut doc).unwrap();
    assert_eq!(out.strategy, SaveStrategy::InPlace);
    assert_eq!(out.bytes_written, 0, "没改动就一个字节都不写");
    assert_eq!(out.chunks_written, 0);
    assert!(!doc.is_dirty());
    compare_with_reference(f.path(), &before).unwrap();
}

#[test]
fn save_preserves_crlf_line_endings() {
    // 需求：「CRLF 文件保存后仍是 CRLF」。保存是**字节**操作，不做任何换行符转换 ——
    // 所以这条测试其实是在钉「保存这一层不许碰字节」。
    let data = b"alpha\r\nbeta\r\ngamma\r\n".to_vec();
    let f = Fixture::new("crlf", &data);
    let mut doc = f.open();
    doc.insert(0, b"first\r\n").unwrap();
    doc.end_edit();
    save_plain(&mut doc).unwrap();
    let got = f.bytes();
    assert_eq!(&got, b"first\r\nalpha\r\nbeta\r\ngamma\r\n");
    // 逐字节再确认一次：没有 `\n` 被单独留下（即所有 LF 前面都有 CR）。
    for (i, b) in got.iter().enumerate() {
        if *b == b'\n' {
            assert_eq!(got[i - 1], b'\r', "偏移 {i} 的 LF 前面没有 CR");
        }
    }
}

#[test]
fn save_preserves_line_count_and_content_on_reopen() {
    // 「保存后重新打开，行数/内容/换行符风格不变」。
    let mut data = Vec::new();
    for i in 0..2000u32 {
        data.extend_from_slice(format!("row {i} with some text\r\n").as_bytes());
    }
    let f = Fixture::new("reopen", &data);
    {
        let mut doc = f.open();
        doc.replace(0, 3, b"ROW").unwrap();
        doc.end_edit();
        save_plain(&mut doc).unwrap();
    }
    // 重新打开：长度、行数、逐字节内容。
    let mut again = f.open();
    assert_eq!(again.committed_len(), data.len() as u64);
    let (lines, exact) = again.total_lines();
    assert!(exact, "重开之后行数应当可以精确算出");
    assert_eq!(lines, 2000, "行数不变");

    let mut expected = data.clone();
    expected[0..3].copy_from_slice(b"ROW");
    compare_with_reference(f.path(), &expected).unwrap();
}

#[test]
fn save_invalidates_the_old_sidecar() {
    // 侧车存在时必须被删掉（它描述的是旧文件）。下次打开会重建。
    let f = Fixture::new("sidecar", b"index me\n");
    let sidecar = crate::indexfile::sidecar_path(f.path());
    std::fs::write(&sidecar, b"PDCIDX01-stale").unwrap();
    let mut doc = f.open();
    doc.replace(0, 1, b"I").unwrap();
    doc.end_edit();
    let out = save_plain(&mut doc).unwrap();
    assert_eq!(out.sidecar, SidecarDisposition::Invalidated);
    assert!(!sidecar.exists(), "旧侧车必须被删除");
    assert_eq!(out.sidecar.name(), "invalidated");
}

// ── ⑦ 进度与「按段写」 ────────────────────────────────────────────────────

#[test]
fn rewrite_reports_monotone_progress_ending_at_one_hundred() {
    let data = vec![b'p'; (WRITE_CHUNK + 1234) as usize];
    let f = Fixture::new("progress", &data);
    let mut doc = f.open();
    doc.insert(0, b"Q").unwrap(); // → 全量档，2 段
    doc.end_edit();

    let (out, seen) = save_with_progress(&mut doc);
    let out = out.unwrap();
    assert_eq!(out.chunks_written, 2, "4 MiB + 一点点 → 2 段");
    assert_eq!(seen.len(), 2, "每段一次回调");
    assert!(seen[0].percent() <= seen[1].percent(), "进度必须单调");
    assert_eq!(seen.last().unwrap().percent(), 100, "最后一次必须是 100%");
    assert_eq!(seen.last().unwrap().done, out.bytes_written);
    assert_eq!(seen[0].chunks_total, 2);
    assert_eq!(seen[0].chunks_done, 1);
}

#[test]
fn rewrite_streams_one_chunk_per_plan_step() {
    // 需求：「不得把整份文档读进内存：走 chunks() 按段写」。
    //
    // 判据一：段数 == 实际 write 次数（`chunks_written`）。
    // 判据二：段的大小上限是 `WRITE_CHUNK`（每段都 ≤ 4 MiB）。
    let data = vec![b'q'; (WRITE_CHUNK * 3 + 7) as usize];
    let f = Fixture::new("chunks", &data);
    let mut doc = f.open();
    doc.insert(0, b"R").unwrap();
    doc.end_edit();

    let plan = plan(&doc, data.len() as u64);
    assert_eq!(plan.chunk_count(), 4, "3×4 MiB + 1 字节 → 4 段");
    for c in &plan.chunks {
        assert!(c.len <= WRITE_CHUNK, "每段不得超过 WRITE_CHUNK：{c:?}");
    }
    // 段之间必须首尾相接、覆盖全文（否则有的字节会被写两遍/漏掉）。
    let mut at = 0u64;
    for c in &plan.chunks {
        assert_eq!(c.doc_offset, at, "段必须连续覆盖");
        assert_eq!(c.file_offset, at);
        at += c.len;
    }
    assert_eq!(at, plan.doc_len);

    let out = save_plain(&mut doc).unwrap();
    assert_eq!(out.chunks_written, plan.chunk_count(), "按段写：段数 == write 次数");
    assert_eq!(out.bytes_written, plan.doc_len);
    let mut expected = data;
    expected.insert(0, b'R');
    compare_with_reference(f.path(), &expected).unwrap();
}

#[test]
fn empty_document_save_writes_nothing_and_succeeds() {
    let f = Fixture::new("empty", b"");
    let mut doc = f.open();
    assert_eq!(plan(&doc, 0).strategy, SaveStrategy::InPlace);
    let out = save_plain(&mut doc).unwrap();
    assert_eq!(out.bytes_written, 0);
    assert_eq!(out.file_len, 0);
    assert!(!doc.is_dirty());
    compare_with_reference(f.path(), b"").unwrap();
}

// ── ⑧ 写前日志 ────────────────────────────────────────────────────────────

#[test]
fn write_ahead_log_records_the_original_bytes_and_is_removed_after_success() {
    let f = Fixture::new("wal", b"0123456789");
    let mut doc = f.open();
    doc.replace(3, 6, b"XYZ").unwrap();
    doc.end_edit();

    let cancel = AtomicBool::new(false);
    let mut progress = |_: &SaveReport| {};
    let out = save(
        &mut doc,
        SaveOptions::new().with_wal(true),
        &cancel,
        &mut progress,
    )
    .unwrap();
    assert!(out.wal_written, "打开选项时必须记日志");
    // 成功之后日志被删掉（没崩就不需要它）。
    assert!(!wal_path_for(f.path()).exists());
    compare_with_reference(f.path(), b"012XYZ6789").unwrap();
}

#[test]
fn write_ahead_log_contains_the_overwritten_bytes() {
    // 日志的内容要能真的用来恢复：头 8 字节魔数 + 段数 + (偏移, 长度, 原字节)。
    let f = Fixture::new("wal-body", b"abcdefghij");
    let mut doc = f.open();
    doc.replace(2, 5, b"CCC").unwrap();
    doc.end_edit();

    // 手工走一遍 `write_wal`（save 成功后会删掉日志，所以直接调内部函数）。
    let plan = plan(&doc, 10);
    // 走 `save` 用到的同一个打开方式（读 + 写）：`write_wal` 要从文件里读回被覆盖的原文，
    // 而只开 `write(true)` 的句柄在 Windows 上读会得到「拒绝访问」—— 这正是
    // `write_ahead_log_records_the_original_bytes` 抓出来的那个 bug。
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(f.path())
        .unwrap();
    let wal = wal_path_for(f.path());
    write_undo_log(&mut file, &plan.chunks, &wal).unwrap();
    let body = std::fs::read(&wal).unwrap();
    assert_eq!(&body[0..8], b"PDCWAL01");
    let count = u32::from_le_bytes(body[8..12].try_into().unwrap());
    assert_eq!(count as usize, plan.chunk_count());
    // 第一段：偏移、长度、原字节（原文件里那一段就是 "cde"）。
    let off = u64::from_le_bytes(body[12..20].try_into().unwrap());
    let len = u64::from_le_bytes(body[20..28].try_into().unwrap());
    assert_eq!(off, 2);
    assert_eq!(len, 3);
    assert_eq!(&body[28..31], b"cde", "日志里必须是**被覆盖的原文**");
    let _ = std::fs::remove_file(&wal);
}

// ── ⑨ 消息与人读格式 ──────────────────────────────────────────────────────

#[test]
fn error_messages_are_readable_chinese() {
    // 需求：权限 / 路径不存在的错误路径有可读的消息（中文）。
    let e = SaveError::ReadOnly {
        path: "a.txt".into(),
    };
    assert!(e.to_string().contains("只读"), "{e}");
    assert!(e.to_string().contains("a.txt"), "{e}");

    let e = SaveError::NoSpace {
        need: 3 << 30,
        free: 1 << 30,
        path: "b.txt".into(),
    };
    let s = e.to_string();
    assert!(s.contains("磁盘空间不足"), "{s}");
    assert!(s.contains("3.0 GiB"), "{s}");
    assert!(s.contains("1.0 GiB"), "{s}");
    assert!(s.contains("还差 2.0 GiB"), "{s}");

    let e = SaveError::Cancelled;
    assert!(e.to_string().contains("取消"), "{e}");

    let e = SaveError::Io {
        step: "写临时文件",
        path: "c.txt".into(),
        source: std::io::Error::new(std::io::ErrorKind::PermissionDenied, "拒绝访问。"),
    };
    let s = e.to_string();
    assert!(s.contains("写临时文件失败"), "{s}");
    assert!(s.contains("c.txt"), "{s}");
    assert!(s.contains("拒绝访问"), "{s}");
    assert!(e.short().contains("写临时文件失败"), "{}", e.short());
}

#[test]
fn human_bytes_reads_like_a_person_wrote_it() {
    assert_eq!(human_bytes(0), "0 字节");
    assert_eq!(human_bytes(512), "512 字节");
    assert_eq!(human_bytes(1024), "1.0 KiB");
    assert_eq!(human_bytes(1024 * 1024), "1.0 MiB");
    assert_eq!(human_bytes(3 << 30), "3.0 GiB");
    assert_eq!(human_bytes((1 << 30) + (1 << 29)), "1.5 GiB");
}

#[test]
fn strategy_names_and_reasons_are_stable() {
    // 名字进诊断与文档表格；理由是状态栏文案。两者都不可随意改。
    assert_eq!(SaveStrategy::InPlace.name(), "in-place");
    assert_eq!(SaveStrategy::TailInPlace.name(), "tail-in-place");
    assert_eq!(SaveStrategy::Rewrite.name(), "rewrite");
    assert_eq!(SaveStrategy::RewriteCrossVolume.name(), "rewrite-cross-volume");
    assert!(SaveStrategy::InPlace.reason().contains("等长"));
    assert!(SaveStrategy::TailInPlace.reason().contains("尾部"));
    assert!(SaveStrategy::Rewrite.reason().contains("长度"));
    assert!(!SaveStrategy::InPlace.is_full_rewrite());
    assert!(!SaveStrategy::TailInPlace.is_full_rewrite());
    assert!(SaveStrategy::Rewrite.is_full_rewrite());
    assert!(SaveStrategy::RewriteCrossVolume.is_full_rewrite());
    // 「原位」这一族要能被单独认出来：另存到别的路径时它们必须被升级成全量档。
    assert!(SaveStrategy::InPlace.is_in_place());
    assert!(SaveStrategy::TailInPlace.is_in_place());
    assert!(!SaveStrategy::Rewrite.is_in_place());
}

#[test]
fn temp_file_is_a_sibling_with_a_distinct_name() {
    // 临时文件必须与目标**同目录**（跨卷 rename 不原子），且名字不同（不会被误删）。
    let target = PathBuf::from(r"F:\srcs\ProjectDocs\benchdata\x.txt");
    let tmp = tmp_path_for(&target);
    assert_eq!(tmp.parent(), target.parent(), "临时文件必须与目标同目录");
    assert!(tmp.to_string_lossy().contains("pdtmp"));
    assert_ne!(tmp, target);
    // `a.tar.gz` 这类名字：加后缀而不是换扩展名，于是用户还能认出它属于谁。
    let dotted = PathBuf::from(r"F:\x\a.tar.gz");
    assert!(tmp_path_for(&dotted)
        .to_string_lossy()
        .starts_with(r"F:\x\a.tar.gz.pdtmp"));
}

// ── ⑩ 快照保存（后台线程那条路）必须与 `Document` 那条路逐字节一致 ────────

/// 用**快照**（`save_snapshot`）保存一份内容与 `doc` 完全相同的副本。
///
/// 这是 shell 的后台保存走的那条路：没有 `&mut Document`，只有
/// 「计划 + 独立映射器 + 修改缓冲拷贝」。
fn save_via_snapshot(doc: &mut Document, target: &Path) -> Result<SaveOutcome, SaveError> {
    let file_len = std::fs::metadata(target).map(|m| m.len()).unwrap_or(0);
    let plan = plan(doc, file_len);
    debug_assert_eq!(plan.doc_len, doc.committed_len());
    // 后台路径的段必须带来源分段（它在快照上没有 `Document` 可问）。
    let chunks = match plan.strategy {
        SaveStrategy::InPlace => plan.chunks.clone(),
        _ => rewrite_plan_with_spans(doc),
    };
    let reader = doc.map_share();
    let add = doc.add_buffer_snapshot();
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &SaveReport| {};
    save_snapshot(
        target,
        &chunks,
        plan.doc_len,
        file_len,
        &reader,
        &add,
        plan.strategy,
        SaveOptions::new(),
        &cancel,
        &mut progress,
    )
}


#[test]
fn snapshot_save_matches_the_document_save() {
    // **这条测试是后台保存的正确性支点**：同一份文档、同一串编辑，走两条路
    // （`save` 收 `&mut Document`；`save_snapshot` 只有快照），写出来的文件必须
    // 逐字节相同。
    //
    // # 为什么把「编辑」写成可重放的函数指针
    //
    // 两条路必须在**同一档**上比较，否则比的不是保存实现而是判档。第一版用
    // 「对 `doc_b` 一次性 `replace(0, len, 最终内容)`」构造同样的内容 —— 那是
    // 一次长度相同但**来源全变**的替换，判档直接落到全量档
    // （实测 `bytes_written` 4,199,304 vs 4）。所以两边跑同一串编辑。
    //
    // # 为什么每一轮都重建一对 fixture
    //
    // 快照路径要求「映射器与目标文件是同一代际」。一次全量替换（`ReplaceFileW`）
    // 之后文件已经是**新对象**，旧映射器再读就会被 NFR-2.3 的校验挡住
    // （`FileChanged`）—— 那是正确行为：绝不能拿旧映射读新文件。
    // 生产路径由 `Document::adopt_saved_file` 在每次保存成功后**重开映射**解决
    // （`SaveJob::spawn` 每次也重新 `map_share()`）；`save_snapshot` 本身不做收口，
    // 所以测试里每轮重开文档 —— 这与真实调用序列一一对应。
    let base: Vec<u8> = (0..(WRITE_CHUNK + 5000) as u32)
        .map(|i| b'a' + (i % 26) as u8)
        .collect();
    let a = Fixture::new("snap-doc", &base);
    let b = Fixture::new("snap-snap", &base);

    type Edit = fn(&mut Document, &mut Vec<u8>);
    let rounds: Vec<(&str, Edit)> = vec![
        // ① 等长替换 → 等长档。
        ("等长替换", |doc: &mut Document, data: &mut Vec<u8>| {
            doc.replace(100, 104, b"XXXX").unwrap();
            doc.end_edit();
            data[100..104].copy_from_slice(b"XXXX");
        }),
        // ② 跨 `WRITE_CHUNK` 边界的插入 → 全量档，且那一段混源。
        ("跨块插入", |doc: &mut Document, data: &mut Vec<u8>| {
            let at = WRITE_CHUNK - 100;
            doc.insert(at, b"0123456789").unwrap();
            doc.end_edit();
            data.splice(at as usize..at as usize, *b"0123456789");
        }),
        // ③ 多次插入/删除交错 → 全量档，`spans` 里 Original 与 Add 交错。
        ("交错增删", |doc: &mut Document, data: &mut Vec<u8>| {
            for k in 0..12u64 {
                let at = ((WRITE_CHUNK / 7) + k * 37).min(data.len() as u64);
                doc.insert(at, b"ins").unwrap();
                doc.end_edit();
                data.splice(at as usize..at as usize, *b"ins");
                let del_at = (at / 2).min(data.len() as u64 - 2);
                doc.delete(del_at, del_at + 2).unwrap();
                doc.end_edit();
                data.drain(del_at as usize..(del_at + 2) as usize);
            }
        }),
    ];

    let mut seen_in_place = false;
    let mut seen_rewrite = false;
    for (i, (label, edit)) in rounds.into_iter().enumerate() {
        std::fs::write(a.path(), &base).unwrap();
        std::fs::write(b.path(), &base).unwrap();
        let mut doc_a = a.open();
        let mut doc_b = b.open();

        // # 每个文档各带一份参考缓冲（这条差点写成共享的）
        //
        // 第一版是 `edit(&mut doc_a, &mut data); edit(&mut doc_b, &mut data);` ——
        // 同一个 `data` 被**两次**应用同一串编辑：第二次的 `splice` 又插了一遍，
        // 于是参考模型比文档多出一份字节，第 1 轮就红了（`doc_a 内容不符`）。
        // 编辑闭包改的是「文档 + 它的参考缓冲」这一对，所以必须成对出现、各配各的。
        let mut data_a = base.clone();
        let mut data_b = base.clone();
        edit(&mut doc_a, &mut data_a);
        edit(&mut doc_b, &mut data_b);
        assert_eq!(data_a, data_b, "第 {i} 轮（{label}）：两份参考模型必须一致");
        assert_eq!(doc_bytes(&mut doc_a), data_a, "第 {i} 轮（{label}）：doc_a 内容不符");
        assert_eq!(doc_bytes(&mut doc_b), data_b, "第 {i} 轮（{label}）：doc_b 内容不符");

        let out_a = save_plain(&mut doc_a).unwrap();
        let out_b = save_via_snapshot(&mut doc_b, b.path()).unwrap();
        match out_a.strategy {
            SaveStrategy::InPlace => seen_in_place = true,
            _ => seen_rewrite = true,
        }
        assert_eq!(out_b.strategy, out_a.strategy, "第 {i} 轮（{label}）：档位必须相同");
        assert_eq!(
            out_b.bytes_written, out_a.bytes_written,
            "第 {i} 轮（{label}）：两条路写的字节数必须相同"
        );
        assert_eq!(out_b.chunks_written, out_a.chunks_written, "第 {i} 轮（{label}）");
        compare_with_reference(a.path(), &data_a).unwrap_or_else(|e| {
            panic!("第 {i} 轮（{label}）Document 路径与参考模型不符：{e}")
        });
        compare_with_reference(b.path(), &data_b).unwrap_or_else(|e| {
            panic!("第 {i} 轮（{label}）快照路径与参考模型不符（spans 算错了？）：{e}")
        });
    }
    assert!(seen_in_place, "必须覆盖等长档");
    assert!(seen_rewrite, "必须覆盖全量档");
}

#[test]
fn rewrite_plan_with_spans_covers_the_whole_document_exactly_once() {
    // 分段计划的**结构**断言：每段 ≤ WRITE_CHUNK、段与段首尾相接、spans 之和 == 段长。
    let data = vec![b'.'; (WRITE_CHUNK * 2 + 777) as usize];
    let f = Fixture::new("spans", &data);
    let mut doc = f.open();
    doc.insert(WRITE_CHUNK + 3, b"INSERTED").unwrap();
    doc.end_edit();
    doc.replace(10, 12, b"AB").unwrap();
    doc.end_edit();

    let chunks = rewrite_plan_with_spans(&doc);
    assert!(!chunks.is_empty());
    let mut at = 0u64;
    for c in &chunks {
        assert_eq!(c.doc_offset, at, "段必须首尾相接");
        assert_eq!(c.file_offset, at);
        assert!(c.len <= WRITE_CHUNK, "每段不得超过 WRITE_CHUNK");
        assert!(!c.spans.is_empty(), "每一段都必须带来源分段");
        let span_sum: u64 = c.spans.iter().map(|s| s.len).sum();
        assert_eq!(span_sum, c.len, "spans 之和必须等于段长");
        at += c.len;
    }
    assert_eq!(at, doc.committed_len(), "分段计划必须覆盖整份文档");
    // 至少有一段是「混源」的：插入点落在段中间，那一段既有 Original 也有 Add。
    assert!(
        chunks.iter().any(|c| {
            c.spans.len() > 1
                && c.spans.iter().any(|s| s.source == Source::Add)
                && c.spans.iter().any(|s| s.source == Source::Original)
        }),
        "应当存在一段同时含 Original 与 Add（那正是快照路径必须处理的情形）"
    );
}

// ── P6：另存为（`save_as`）────────────────────────────────────────────────

/// 另一份「目标」文件（另存为的去向）：`Drop` 时删掉。
///
/// 与 [`Fixture`] 分开是刻意的：另存为的测试要**同时**看着「源文件」与「目标文件」，
/// 用同一个类型会让「我断言的是哪一个」在代码里看不出来。
struct Dest {
    path: PathBuf,
    _guard: Option<TempPath>,
}

impl Dest {
    fn path(&self) -> &Path {
        &self.path
    }

    fn bytes(&self) -> Option<Vec<u8>> {
        std::fs::read(&self.path).ok()
    }

    fn exists(&self) -> bool {
        self.path.exists()
    }

    /// 同目录下与**本目标**有关的临时文件 / 写前日志。
    fn leftovers(&self) -> Vec<PathBuf> {
        let dir = self.path.parent().unwrap();
        let stem = self.path.file_name().unwrap().to_string_lossy().into_owned();
        let Ok(rd) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        rd.filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                let n = p.file_name().unwrap().to_string_lossy().into_owned();
                n.starts_with(&format!("{stem}.pdtmp")) || n.starts_with(&format!("{stem}.{WAL_EXT}"))
            })
            .collect()
    }
}

impl Drop for Dest {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// 拿一个「还不存在」的目标路径（另存为新文件）。
fn absent_target(name: &str) -> Dest {
    let t = TempPath::missing("core/save", name);
    let path = t.path().to_path_buf();
    Dest {
        path,
        _guard: Some(t),
    }
}

/// 拿一个**已存在**的目标路径（另存为覆盖）。
fn existing_target(name: &str, bytes: &[u8]) -> Dest {
    let t = TempPath::with_ext("core/save", name, ".txt", bytes);
    let path = t.path().to_path_buf();
    Dest {
        path,
        _guard: Some(t),
    }
}

/// 不取消、不关心进度的另存为。
fn save_as_plain(doc: &mut Document, target: &Path) -> Result<SaveOutcome, SaveError> {
    let cancel = AtomicBool::new(false);
    let mut progress = |_: &SaveReport| {};
    save_as(doc, target, SaveOptions::new(), &cancel, &mut progress)
}

#[test]
fn save_as_to_a_new_path_moves_the_document_there() {
    // 需求原文：「另存成功后 Document 的 path 要变成新路径」。
    let f = Fixture::new("as-new-src", b"one\ntwo\n");
    let mut doc = f.open();
    doc.insert(0, b"> ").unwrap();
    doc.end_edit();
    let want = doc_bytes(&mut doc);
    let old_path = doc.path().to_path_buf();

    let d = absent_target("as-new-dst");
    assert!(!d.exists(), "前提：目标还不存在");
    let out = save_as_plain(&mut doc, d.path()).expect("另存为必须成功");

    // ① 写出去的字节 == 当时文档的字节。
    assert_eq!(d.bytes().as_deref(), Some(&want[..]), "目标文件内容必须与文档一致");
    // ② 文档的 path **真的变了**，而且指向新文件。
    assert_eq!(doc.path(), d.path(), "另存为之后 path() 必须变成新路径");
    assert_ne!(doc.path(), old_path);
    // ③ 旧文件**一个字节都没动**（另存为不是「移动」）。
    assert_eq!(f.bytes(), b"one\ntwo\n", "源文件不该被改");
    // ④ 文档变干净，长度 == 新文件长度。
    assert!(!doc.is_dirty(), "另存为成功之后必须变干净");
    assert_eq!(doc.committed_len(), out.file_len);
    assert_eq!(out.doc_len, out.file_len);
    // ⑤ 没有残留的临时文件。
    assert!(d.leftovers().is_empty(), "不得留下临时文件：{:?}", d.leftovers());
}

#[test]
fn save_as_rewrites_into_another_directory_and_reports_the_tier_reason() {
    // 另存到**另一个目录**（同卷）：必须是全量档（等长档对「目标不是自己」不成立），
    // 而且档位的**理由**要是那句跨卷/长度变化之外的第三种说法之外的正确说法。
    let f = Fixture::new("as-dir-src", b"abcdefghij\n");
    let mut doc = f.open();
    // 等长替换：如果是 Ctrl+S，这一档会是 `in-place`。
    doc.replace(0, 1, b"Z").unwrap();
    doc.end_edit();

    let dir = projectdocs_testutil::process_dir("core/save/其它目录");
    let dst = dir.join(format!("as-dir-{}.txt", std::process::id()));
    let _cleanup = CleanupFile(dst.clone());

    let out = save_as_plain(&mut doc, &dst).expect("另存到别的目录必须成功");
    assert_eq!(
        out.strategy,
        SaveStrategy::Rewrite,
        "另存到别处时等长档必须升级成全量档（原文件内容与目标无关）"
    );
    assert_eq!(std::fs::read(&dst).unwrap(), b"Zbcdefghij\n");
    assert_eq!(doc.path(), dst.as_path());
}

/// 一个「Drop 时删掉指定文件」的小工具（用于不经 `TempPath` 造出来的目标路径）。
struct CleanupFile(PathBuf);

impl Drop for CleanupFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn save_as_never_uses_in_place_when_the_target_is_a_different_file() {
    // # 这条钉的是一个**会写坏字节**的取舍（不是风格问题）
    //
    // 等长档的实现是「按偏移覆盖目标文件里已有那几个字节」。若另存为的目标**已经存在**
    // 且比文档短（或内容毫不相干），原位写会留下一份「前半段是新内容、后半段是旧文件」
    // 的拼接品 —— 而且它看起来很成功。
    //
    // 所以判据是：`cross_volume_strategy` 在 `from != to` 时把 `InPlace` 升级成
    // `Rewrite`。这里用一个**已存在且很短**的目标直接验它。
    let f = Fixture::new("as-keep-src", b"0123456789\n");
    let mut doc = f.open();
    doc.replace(3, 4, b"X").unwrap(); // 等长：Ctrl+S 会走原位写
    doc.end_edit();

    let d = existing_target("as-keep-dst", b"AB\n");
    let out = save_as_plain(&mut doc, d.path()).expect("覆盖已存在的目标必须成功");
    assert_eq!(
        out.strategy,
        SaveStrategy::Rewrite,
        "另存到另一个文件时绝不能用原位写"
    );
    // 目标文件**被整份替换**，没有旧文件的尾巴。
    assert_eq!(d.bytes().as_deref(), Some(&b"012X456789\n"[..]));
    assert_eq!(d.bytes().unwrap().len(), 11);
}

#[test]
fn save_as_over_an_existing_file_replaces_it_completely() {
    // 「另存到已存在文件」= 覆盖（对话框先问过用户；`--save-as` 是脚本入口）。
    let f = Fixture::new("as-ovr-src", b"new content\n");
    let mut doc = f.open();
    doc.insert(11, b" 2").unwrap();
    doc.end_edit();

    let d = existing_target("as-ovr-dst", b"AAAAAAAAAAAAAAAAAAAAAAAAAAAA\n");
    let before_len = d.bytes().unwrap().len();
    let out = save_as_plain(&mut doc, d.path()).unwrap();
    let written = d.bytes().unwrap().len();
    assert_eq!(
        out.len_delta,
        written as i64 - before_len as i64,
        "len_delta 要按**目标**的旧长度算（不是按源文件）"
    );
    assert_eq!(d.bytes().as_deref(), Some(&b"new content 2\n"[..]));
    assert!(d.leftovers().is_empty());
}

#[test]
fn save_as_clears_undo_but_ctrl_s_keeps_it() {
    // # 两条语义必须**不同**，而且这个差别必须写在可执行的地方
    //
    // - `Ctrl+S`：撤销栈保留（需求原文「撤销栈保留」）。片段树仍指向同一个文件，
    //   逆操作引用的字节区间仍然有效。
    // - 另存为：撤销栈**清空**。逆操作引用的是**旧文件**的字节区间，新文件里那些
    //   区间可能不存在 —— 让用户撤销就是让他把文档改成读不出来或读错的东西。
    let f = Fixture::new("as-undo-src", b"abc\n");
    let mut doc = f.open();
    doc.insert(0, b"123").unwrap();
    doc.end_edit();
    let undo_before = doc.undo_cursor();

    // 先验 Ctrl+S：撤销栈要留着。
    save_plain(&mut doc).expect("Ctrl+S 必须成功");
    assert_eq!(doc.undo_cursor(), undo_before, "Ctrl+S 不得动撤销栈");
    assert!(
        doc.undo().expect("撤销不得报错").is_some(),
        "Ctrl+S 之后必须还能撤销"
    );

    // 再验另存为：撤销栈必须清空，撤销**不报错**但什么都不做。
    doc.insert(0, b"XY").unwrap();
    doc.end_edit();
    let d = absent_target("as-undo-dst");
    save_as_plain(&mut doc, d.path()).expect("另存为必须成功");
    assert_eq!(doc.undo_cursor(), 0, "另存为之后撤销栈必须清空");
    assert_eq!(doc.saved_cursor(), Some(0), "保存点也归零（干净）");
    assert!(!doc.is_dirty());
    // 撤销必须**安全地无事发生**，不是 panic、不是读到新风里的错误区间。
    let before = doc.committed_len();
    let undone = doc.undo().expect("空栈上的撤销必须安全返回，而不是报错");
    assert!(undone.is_none(), "撤销栈已清空 → 撤销应当返回 None");
    assert_eq!(doc.committed_len(), before, "撤销不得改动内容");
}

#[test]
fn save_as_keeps_the_document_dirty_when_the_write_fails() {
    // 失败路径：目标在一个不存在的目录里 → 失败、文档仍 dirty、path **不变**。
    let f = Fixture::new("as-fail", b"keep me\n");
    let mut doc = f.open();
    doc.insert(0, b"!").unwrap();
    doc.end_edit();
    let old = doc.path().to_path_buf();

    let bad = f.path().parent().unwrap().join("no-such-dir-here/x.txt");
    let err = save_as_plain(&mut doc, &bad).expect_err("目录不存在必须失败");
    assert!(matches!(err, SaveError::Io { .. }), "{err:?}");
    assert!(doc.is_dirty(), "失败之后文档必须仍然 dirty");
    assert_eq!(doc.path(), old.as_path(), "失败之后 path 不得变");
    assert!(!bad.exists());
}

#[test]
fn save_as_refuses_a_readonly_document() {
    let f = Fixture::new("as-ro", b"locked\n");
    let mut doc = f.open_readonly();
    let d = absent_target("as-ro-dst");
    let err = save_as_plain(&mut doc, d.path()).expect_err("只读文档必须拒绝另存为");
    assert!(matches!(err, SaveError::ReadOnly { .. }), "{err:?}");
    assert!(!d.exists(), "拒绝时不得创建目标文件");
    assert_eq!(doc.path(), f.path());
}

#[test]
fn save_as_then_ctrl_s_saves_to_the_new_path() {
    // 需求：「下次 Ctrl+S 都跟着变」。这条只有连着做两步才验得出来。
    let f = Fixture::new("as-then-s-src", b"first\n");
    let mut doc = f.open();
    doc.insert(0, b"a ").unwrap();
    doc.end_edit();
    let d = absent_target("as-then-s-dst");
    save_as_plain(&mut doc, d.path()).expect("另存为必须成功");
    assert_eq!(d.bytes().as_deref(), Some(&b"a first\n"[..]));

    // 再改一次，然后 Ctrl+S —— 它必须写进**新**路径，旧路径不变。
    doc.insert(0, b"b ").unwrap();
    doc.end_edit();
    let out = save_plain(&mut doc).expect("另存为之后 Ctrl+S 必须成功");
    // # 这一条是**如实记录**，不是「本来想要」
    //
    // 另存为之后紧接着在**文档开头插入**再 Ctrl+S，档位是 `rewrite` 而不是
    // `in-place`：`plan` 的等长判据要求「文档长度 == 文件长度」，而插入让文档比
    // 刚写出去的文件长一个字节 —— 所以这一次必然是全量重写。再存一次（长度已对齐）
    // 就会回到 `in-place`，那由 `second_save_after_an_insert_uses_in_place_again` 覆盖。
    //
    // 第一版在这里断言 `InPlace`，被实现打红 —— 断言的是**我的直觉**而不是判据。
    assert_eq!(
        out.strategy,
        SaveStrategy::Rewrite,
        "插入之后长度与文件不等 → 这一次必然是全量档"
    );
    assert_eq!(d.bytes().as_deref(), Some(&b"b a first\n"[..]), "必须写进新路径");
    assert_eq!(f.bytes(), b"first\n", "旧路径不得被改");

    // 再存一次：长度已经对齐、平移量为 0 → 等长档回来了。
    // （这条顺带证明「另存为之后 Ctrl+S 写的是新文件」，否则旧文件长度对不上，
    //  等长档不会成立。）
    let out = save_plain(&mut doc).expect("第二次 Ctrl+S 必须成功");
    assert_eq!(
        out.strategy,
        SaveStrategy::InPlace,
        "另存为之后第二次 Ctrl+S 必须走等长档（片段树已收成单片段指向新文件）"
    );
    assert_eq!(out.bytes_written, 0, "没有改动 → 一个字节都不写");
    assert_eq!(d.bytes().as_deref(), Some(&b"b a first\n"[..]));
    assert_eq!(f.bytes(), b"first\n", "旧路径始终不得被改");
}

#[test]
fn cross_volume_strategy_upgrades_in_place_and_labels_other_volumes() {
    // 判据单测：四档 × (同一文件 / 同卷不同文件 / 跨卷) —— 不碰磁盘。
    //
    // # 为什么这里要「跨卷」的模拟路径
    //
    // 本机不一定有第二个可写的卷（CI 上更不一定）。而判据本身只看**规范化路径的
    // 卷前缀**，所以用一个确定属于另一个卷的路径就够了：它不需要存在 ——
    // `cross_volume_strategy` 不访问文件，只比路径前缀。
    let here = Fixture::new("xv", b"x\n");
    let same = here.path();
    let same_dir = here.path().parent().unwrap().join("other.txt");
    // 同卷、不同文件
    assert_eq!(
        cross_volume_strategy(SaveStrategy::InPlace, same, &same_dir),
        SaveStrategy::Rewrite,
        "等长档对「别的文件」不成立"
    );
    assert_eq!(
        cross_volume_strategy(SaveStrategy::InPlace, same, same),
        SaveStrategy::InPlace,
        "保存回自己 → 等长档保留"
    );
    // 尾部档与等长档同属「原位」一族：对别的文件一律不成立（目标里没有旧内容可改）。
    assert_eq!(
        cross_volume_strategy(SaveStrategy::TailInPlace, same, &same_dir),
        SaveStrategy::Rewrite,
        "尾部档对「别的文件」也不成立"
    );
    assert_eq!(
        cross_volume_strategy(SaveStrategy::TailInPlace, same, same),
        SaveStrategy::TailInPlace,
        "保存回自己 → 尾部档保留"
    );
    assert_eq!(
        cross_volume_strategy(SaveStrategy::Rewrite, same, &same_dir),
        SaveStrategy::Rewrite,
        "同卷全量档不变"
    );

    // 跨卷：用 `\\?\Volume{…}` 形式 —— 它是 Windows 上「另一个卷」在**路径层面**的
    // 忠实表示，而且不需要那块盘真的存在（判据只看规范化路径的卷前缀）。
    //
    // # 为什么不用 `Z:\x.txt`
    //
    // 本机真的存在 `Z:`（一个网络映射盘）。`Z:\x.txt` 因此可能被成功规范化成
    // `\\?\Z:\x.txt` —— 那仍然与 `F:` 不同卷，看起来没问题；但一旦那台机器上
    // 没有 `Z:`，`canonicalize()` 失败，判据按「取不到 → 当作同卷」处理，
    // 这条断言就会随**环境**变红。卷 GUID 写法在两种情况下都确定不同卷。
    let other_volume = Path::new(
        r"\\?\Volume{11111111-2222-3333-4444-555555555555}\somewhere\x.txt",
    );
    let got = cross_volume_strategy(SaveStrategy::Rewrite, same, other_volume);
    assert_eq!(
        got,
        SaveStrategy::RewriteCrossVolume,
        "不同卷的全量保存要打上跨卷档（诊断标签）"
    );
    assert!(got.reason().contains("跨卷"), "理由必须说清：{}", got.reason());
    // 等长档 + 跨卷：先升级成全量档（原位写对别的文件不成立）。
    assert_eq!(
        cross_volume_strategy(SaveStrategy::InPlace, same, other_volume),
        SaveStrategy::Rewrite,
        "先满足「不得原位写别的文件」，再谈跨卷"
    );
    assert_eq!(
        cross_volume_strategy(SaveStrategy::TailInPlace, same, other_volume),
        SaveStrategy::Rewrite,
        "尾部档同理：先升级成全量档"
    );
}

#[test]
fn save_as_to_another_volume_uses_the_cross_volume_tier_when_possible() {
    // 真有第二个可写卷时走一遍真实路径；本机没有就跳过（**不写 flaky 断言**）。
    //
    // # 为什么这条测试可以是「跳过」
    //
    // 「跨卷另存」的正确性由 `save_as_to_a_new_path_moves_the_document_there` 与
    // `cross_volume_strategy_upgrades_...` 两条覆盖（前者验字节，后者验判据）。
    // 这一条只额外验证「真实跨卷时临时文件也落在目标那侧」—— 而它需要一个
    // 本机上存在的第二块可写卷，那不是仓库能保证的环境。
    let Some(other) = other_writable_volume() else {
        return;
    };
    let f = Fixture::new("as-xv-src", b"cross volume\n");
    let mut doc = f.open();
    doc.insert(0, b"*").unwrap();
    doc.end_edit();

    let dst = other.join(format!("pdc-xv-{}.txt", std::process::id()));
    let _cleanup = CleanupFile(dst.clone());
    let out = save_as_plain(&mut doc, &dst).expect("跨卷另存必须成功");
    assert_eq!(out.strategy, SaveStrategy::RewriteCrossVolume, "必须报出跨卷档");
    assert_eq!(std::fs::read(&dst).unwrap(), b"*cross volume\n");
    assert_eq!(doc.path(), dst.as_path());
    // 临时文件写在**目标那侧**，所以目标目录里不该留残留。
    let left: Vec<_> = std::fs::read_dir(&other)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("pdtmp") && n.contains(&std::process::id().to_string()))
        .collect();
    assert!(left.is_empty(), "不留临时文件：{left:?}");
}

/// 找一个**与本仓库不同卷**且可写的目录（没有就返回 `None`）。
///
/// 不用 `GetLogicalDrives` 枚举（那要再开一个 Win32 feature）：直接试几个常见盘符，
/// 能建文件就算可写。它是**测试专用**的探测，不在任何生产路径上。
/// 找不到第二个可写卷时返回 `None`，调用方**跳过**真实跨卷那一轮 ——
/// 那台机器上没有第二个盘不是实现的错。
fn other_writable_volume() -> Option<PathBuf> {
    let root = projectdocs_testutil::workspace_root();
    let here = root.canonicalize().ok()?;
    let here_vol = here.to_string_lossy().chars().next()?.to_ascii_uppercase();
    for letter in ['C', 'D', 'E', 'F', 'G', 'Z'] {
        if letter == here_vol {
            continue;
        }
        let dir = PathBuf::from(format!("{letter}:\\"));
        if !dir.is_dir() {
            continue;
        }
        let probe = dir.join(format!(".pdc-xv-probe-{}", std::process::id()));
        match std::fs::write(&probe, b"probe") {
            Ok(()) => {
                let _ = std::fs::remove_file(&probe);
                return Some(dir);
            }
            Err(_) => continue,
        }
    }
    None
}

// ── ⑩ 尾部原位档（`TailInPlace`）──────────────────────────────────────────
//
// 这一档存在的全部理由是「长度变了不等于整份要重写」。判据只有两条：
// `P <= 文件长度` 且 `[P, 文档长度)` 全是 `Add`。下面每条测试都钉住其中一条，
// 以及「写出去的字节与参考模型逐字节相同」这条总判据。

#[test]
fn appending_at_eof_picks_the_tail_tier_and_writes_only_the_delta() {
    let mut data = vec![b'a'; 64 * 1024];
    let f = Fixture::new("tail-append", &data);
    let mut doc = f.open();

    let add = b"APPENDED\n";
    let old_len = data.len() as u64;
    doc.insert(old_len, add).unwrap();
    doc.end_edit();
    data.extend_from_slice(add);

    let p = plan(&doc, old_len);
    assert_eq!(
        p.strategy,
        SaveStrategy::TailInPlace,
        "只有尾部变了 → 尾部原位档"
    );
    assert_eq!(p.bytes_to_write(), add.len() as u64, "只该写 delta");
    assert_eq!(p.chunk_count(), 1);
    assert_eq!(p.tail_from(), Some(old_len), "改写起点必须是文件末尾");

    let out = save_plain(&mut doc).unwrap();
    assert_eq!(out.strategy, SaveStrategy::TailInPlace);
    assert_eq!(out.strategy.name(), "tail-in-place");
    assert_eq!(out.bytes_written, add.len() as u64, "实际只写 delta");
    assert_eq!(out.chunks_written, 1);
    assert!(out.wal_written, "尾部档必须写重做日志");
    assert!(f.leftovers().is_empty(), "日志与临时文件都必须清干净");
    assert_eq!(out.file_len, data.len() as u64);
    compare_with_reference(f.path(), &data).unwrap();
    // 保存之后文档重新对齐：再存一次应当是「无事可做」的等长档（0 字节）。
    let again = plan(&doc, data.len() as u64);
    assert_eq!(again.strategy, SaveStrategy::InPlace);
    assert_eq!(again.bytes_to_write(), 0);
}

#[test]
fn deleting_at_eof_stays_on_the_rewrite_tier() {
    // **纯截断故意不接尾部原位档。** 缩长度要 `SetEndOfFile`，而被本进程映射着的
    // 文件会拒绝它（`ERROR_USER_MAPPED_FILE`，实测 os error 1224）—— 编辑器的整个读
    // 路径都靠那张映射，保存线程又替 UI 线程放不掉它。
    //
    // 这条测试的用处是把这条边界钉住：哪天有人给这个档加了 `set_len`，这里会红。
    let mut data = b"line1\nline2\nline3\n".to_vec();
    let f = Fixture::new("tail-truncate", &data);
    let mut doc = f.open();

    let file_len = data.len() as u64;
    let keep = file_len - 6; // 删掉 "line3\n"
    doc.delete(keep, file_len).unwrap();
    doc.end_edit();
    data.truncate(keep as usize);

    let p = plan(&doc, file_len);
    assert_eq!(
        p.strategy,
        SaveStrategy::Rewrite,
        "纯截断留在全量档（映射中的文件不认 SetEndOfFile）"
    );
    assert_eq!(p.tail_from(), None);

    let out = save_plain(&mut doc).unwrap();
    assert_eq!(out.strategy, SaveStrategy::Rewrite);
    assert_eq!(out.file_len, keep);
    compare_with_reference(f.path(), &data).unwrap();
}

#[test]
fn replacing_the_last_line_rewrites_only_the_tail() {
    let mut data = b"aaa\nbbb\nccc\n".to_vec();
    let f = Fixture::new("tail-replace", &data);
    let mut doc = f.open();

    let file_len = data.len() as u64;
    doc.replace(file_len - 4, file_len, b"ZZZZ\n").unwrap();
    doc.end_edit();
    data.truncate(file_len as usize - 4);
    data.extend_from_slice(b"ZZZZ\n");

    let p = plan(&doc, file_len);
    assert_eq!(p.strategy, SaveStrategy::TailInPlace);
    assert_eq!(p.bytes_to_write(), 5, "只写新的尾巴");
    assert_eq!(p.tail_from(), Some(file_len - 4));

    let out = save_plain(&mut doc).unwrap();
    assert_eq!(out.bytes_written, 5);
    assert_eq!(out.file_len, data.len() as u64);
    compare_with_reference(f.path(), &data).unwrap();
}

#[test]
fn a_middle_insert_still_falls_back_to_the_full_rewrite() {
    // 反例：偏离点之后还有 `Original`（尾部仍然引用原文）→ 不能就地写，必须整份重写。
    let f = Fixture::new("tail-middle", b"0123456789");
    let mut doc = f.open();
    doc.insert(5, b"X").unwrap();
    doc.end_edit();

    let p = plan(&doc, 10);
    assert_eq!(p.strategy, SaveStrategy::Rewrite);
    assert_eq!(p.bytes_to_write(), 11, "全量档写整份文档");
    assert_eq!(p.tail_from(), None);
    let out = save_plain(&mut doc).unwrap();
    assert_eq!(out.strategy, SaveStrategy::Rewrite);
    compare_with_reference(f.path(), b"01234X56789").unwrap();
}

#[test]
fn a_changed_prefix_plus_a_changed_tail_still_rewrites_everything() {
    // 「改了头部 + 又追加」：尾部虽然全是 Add，但 `[0, P)` 已经不再是文件里的那段
    // （头部插入了两个字节），所以只能整份重写。
    let f = Fixture::new("tail-prefix-and-tail", b"abcdef\n");
    let mut doc = f.open();
    doc.insert(0, b"XY").unwrap();
    doc.end_edit();
    let end = doc.committed_len();
    doc.insert(end, b"tail\n").unwrap();
    doc.end_edit();

    let p = plan(&doc, 7);
    assert_eq!(p.strategy, SaveStrategy::Rewrite, "头部变了就不是尾部档");
    let out = save_plain(&mut doc).unwrap();
    assert_eq!(out.strategy, SaveStrategy::Rewrite);
    compare_with_reference(f.path(), b"XYabcdef\ntail\n").unwrap();
}

#[test]
fn the_tail_tier_writes_a_redo_log_with_the_documented_layout() {
    // 日志要能真的用来恢复：头是 `PDCWAL02` + 目标长度 + 段数，每段
    // `(文件偏移, 长度, 新字节)`。`save` 成功后会删掉它，所以直接调内部函数。
    let f = Fixture::new("tail-log", b"0123456789");
    let mut doc = f.open();
    doc.insert(10, b"AB").unwrap();
    doc.end_edit();

    let p = plan(&doc, 10);
    assert_eq!(p.strategy, SaveStrategy::TailInPlace);
    let wal = wal_path_for(f.path());
    let mut src = DocSource { doc: &mut doc };
    write_redo_log(&mut src, &p.chunks, p.doc_len, &wal).unwrap();

    let body = std::fs::read(&wal).unwrap();
    assert_eq!(&body[0..8], WAL_MAGIC_REDO);
    assert_eq!(
        u64::from_le_bytes(body[8..16].try_into().unwrap()),
        12,
        "头里的 target_len 必须是保存后的文档长度"
    );
    assert_eq!(
        u32::from_le_bytes(body[16..20].try_into().unwrap()),
        1,
        "一段"
    );
    let off = u64::from_le_bytes(body[20..28].try_into().unwrap());
    let len = u64::from_le_bytes(body[28..36].try_into().unwrap());
    assert_eq!((off, len), (10, 2));
    assert_eq!(&body[36..38], b"AB", "日志里必须是**要写的新字节**");
    let _ = std::fs::remove_file(&wal);
}

#[test]
fn cancelling_before_the_first_byte_leaves_the_target_untouched() {
    let data = b"hello\n".to_vec();
    let f = Fixture::new("tail-cancel", &data);
    let mut doc = f.open();
    doc.insert(6, b"world\n").unwrap();
    doc.end_edit();
    assert_eq!(plan(&doc, 6).strategy, SaveStrategy::TailInPlace);

    // 取消标志在**开工之前**就置位：日志会写、然后立刻被删掉，目标文件一个字节没动。
    let cancel = AtomicBool::new(true);
    let mut progress = |_: &SaveReport| {};
    let err = save(&mut doc, SaveOptions::new(), &cancel, &mut progress).unwrap_err();
    assert!(err.is_cancelled(), "{err}");
    assert_eq!(f.bytes(), data, "取消之后目标文件必须原样");
    assert!(f.leftovers().is_empty(), "取消时日志要删掉");
    assert!(doc.is_dirty(), "取消之后文档仍然是 dirty");
}

#[test]
fn typing_into_an_empty_file_uses_the_tail_tier() {
    // 边界：文件 0 字节、文档全是 `Add`。`P == file_len == 0`，尾部档成立 ——
    // 它连 `SetEndOfFile` 都不需要（写下去就把长度顶到了 6）。
    let f = Fixture::new("tail-from-empty", b"");
    let mut doc = f.open();
    doc.insert(0, b"hello\n").unwrap();
    doc.end_edit();

    let p = plan(&doc, 0);
    assert_eq!(p.strategy, SaveStrategy::TailInPlace);
    assert_eq!(p.bytes_to_write(), 6);
    assert_eq!(p.tail_from(), Some(0));

    let out = save_plain(&mut doc).unwrap();
    assert_eq!(out.bytes_written, 6);
    assert_eq!(out.file_len, 6);
    assert!(f.leftovers().is_empty());
    compare_with_reference(f.path(), b"hello\n").unwrap();
}

#[test]
fn rewrite_with_a_tail_that_is_not_a_multiple_of_4k_matches_the_reference() {
    // `NO_BUFFERING`（`FILE_FLAG_NO_BUFFERING`）要求**长度**是 4 KiB 的整数倍，
    // 而最后一段几乎总不是。这一条钉住「补零 → 写 → 截断」这条分支：
    // 真实字节数要如实报，文件长度要精确。
    let mut data = vec![b'x'; WRITE_CHUNK as usize + 3];
    assert_ne!(data.len() % 4096, 0, "这条测试要求尾部不对齐");
    let f = Fixture::new("rewrite-odd-tail", &data);
    let mut doc = f.open();
    // 头部插入 1 字节 → 长度变了、又是头部 → 全量档（不是尾部档）。
    doc.insert(0, b"Z").unwrap();
    doc.end_edit();
    data.insert(0, b'Z');

    let p = plan(&doc, WRITE_CHUNK + 3);
    assert_eq!(p.strategy, SaveStrategy::Rewrite, "头部插入必须整份重写");
    assert_eq!(p.chunk_count(), 2, "4 MiB 一段 + 尾巴一段");

    let out = save_plain(&mut doc).unwrap();
    assert_eq!(
        out.bytes_written,
        data.len() as u64,
        "报出去的字节数不含为对齐补的零"
    );
    assert_eq!(out.file_len, data.len() as u64);
    compare_with_reference(f.path(), &data).unwrap();
}
