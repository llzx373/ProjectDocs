//! 文档：分段映射 + 片段序列的组合，是「打开时间与文件大小无关」的落地处。
//!
//! # 打开路径的每一步都必须是结构性的（SPEC §6.1）
//!
//! ```text
//! 1. 取文件元信息          → stat（O(1)）
//! 3. 映射前 1 MiB          → 建窗口 0（O(1)，不读内容）
//! 4. 构造片段序列（1 片段） → PieceTree::open_whole（O(1)）
//! 5. 扫描首屏 64 KiB       → 只在这一步真正读字节，且上限 64 KiB
//! ```
//!
//! 硬约束（SPEC §6.1）：
//!
//! - **任何步骤都不得读取完整文件**；
//! - **不建行索引、不统计行数** —— 行数由 R4 的后台 IndexWorker 填；
//! - 步骤 1–4 的分配 ≤ 1 MB。
//!
//! 前三条在代码里看得见：本文件的 `open_impl` 里只有 `stat`、`make_window`、
//! `PieceTree::open_whole` 三次调用，没有任何遍历整份文档的循环。
//! 第 4 条由 `open_allocations_stay_under_one_megabyte` 单测守着（用一个记账型
//! 全局分配器量出 `open` 期间的净分配字节数）。
//!
//! # 为什么 `OpenOptions` 现在就要有
//!
//! `--readonly` 是 R6 的能力，但**打开路径的形状**现在就得定下来：把「是否只读」
//! 塞进 `Document::open` 的签名，R6 就不用改调用点。本阶段它只被记录，不改变行为。

use std::ops::Range;
use std::path::{Path, PathBuf};

use crate::error::CoreError;
use crate::ids::ByteOffset;
use crate::map::{SegmentedMap, WindowSlice, WINDOW_SIZE};
use crate::piece::{PieceRef, PieceTree, Source};
use crate::trace::StartupTrace;

/// 启动追踪标记：文档结构就绪（stat + 映射 + 片段序列都完成）。
pub const TRACE_DOC_READY: &str = "doc_ready";

/// 启动追踪标记：首屏扫描完成（SPEC §6.1 步骤 5）。
pub const TRACE_FIRST_SCREEN_SCAN: &str = "first_screen_scan";

/// 首屏默认扫描上限：64 KiB（SPEC §6.1 步骤 5 的取值）。
pub const FIRST_SCREEN_BYTES: u32 = 64 * 1024;

/// 打开选项。
///
/// 本阶段所有字段都不改变行为，只为把 R6 的调用点形状提前定下来。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OpenOptions {
    /// 以只读方式打开（`--readonly`，R6 实现）。
    pub read_only: bool,
}

impl OpenOptions {
    /// 新建默认选项。
    pub const fn new() -> Self {
        Self { read_only: false }
    }

    /// 设置只读。
    pub const fn read_only(mut self, yes: bool) -> Self {
        self.read_only = yes;
        self
    }
}

/// 一个已打开的文档。
///
/// 打开后**只持有结构**：一个映射窗口、一个片段。字节要多少读多少。
#[derive(Debug)]
pub struct Document {
    map: SegmentedMap,
    pieces: PieceTree,
    path: PathBuf,
    options: OpenOptions,
}

impl Document {
    /// 打开文件。**打开动作只做 stat → 映射首窗口 → 建单片段序列。**
    pub fn open(path: impl AsRef<Path>) -> Result<Self, CoreError> {
        Self::open_with(path, OpenOptions::new(), None)
    }

    /// 带选项打开。
    pub fn open_with(
        path: impl AsRef<Path>,
        options: OpenOptions,
        trace: Option<&mut StartupTrace>,
    ) -> Result<Self, CoreError> {
        Self::open_impl(path.as_ref(), options, WINDOW_SIZE, trace)
    }

    /// `open` 的实际实现。窗口大小可注入，使单测能在小文件上验证滑窗。
    pub(crate) fn open_impl(
        path: &Path,
        options: OpenOptions,
        window_size: u64,
        mut trace: Option<&mut StartupTrace>,
    ) -> Result<Self, CoreError> {
        // ① stat + 映射窗口 0（trace 里打 map_open）。
        let map = SegmentedMap::open_with_window(path, window_size, trace.as_deref_mut())?;
        // ② 建单片段序列：O(1)。
        let pieces = PieceTree::open_whole(map.len());

        if let Some(t) = trace {
            t.mark(TRACE_DOC_READY);
        }
        Ok(Self {
            map,
            pieces,
            path: path.to_path_buf(),
            options,
        })
    }

    /// 文档字节数（= 文件大小）。
    #[inline]
    pub fn len(&self) -> u64 {
        self.pieces.total_bytes()
    }

    /// 是否为空文档。
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.pieces.total_bytes() == 0
    }

    /// 路径。
    #[inline]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 打开选项（`--readonly` 在此可查；本阶段不影响行为）。
    #[inline]
    pub fn options(&self) -> OpenOptions {
        self.options
    }

    /// 片段数。只读文档恒为 1（> 4 GiB 的文档会因单片上限而多于 1）。
    #[inline]
    pub fn piece_count(&self) -> usize {
        self.pieces.piece_count()
    }

    /// 活动映射窗口的 `(起点, 长度)`，诊断用。
    pub fn active_window(&self) -> Option<(u64, u64)> {
        self.map.active_window()
    }

    /// **真正读字节**：返回 `[offset, offset + len)` 的副本。
    ///
    /// 供 R3 渲染与 R4 索引用。会跨越片段和窗口；返回长度按文件尾裁剪。
    ///
    /// 取 `&mut self` 而不是 `&self` 是有意的：跨窗口读取必然换映射，
    /// 「读会改变映射状态」应当写进签名，而不是靠 `unsafe` 掩盖。
    pub fn read_range(&mut self, offset: ByteOffset, len: u32) -> Result<Vec<u8>, CoreError> {
        let end = offset.saturating_add(u64::from(len)).min(self.len());
        let mut out = Vec::new();
        self.read_range_into(offset, end, &mut out)?;
        Ok(out)
    }

    /// 把 `[start, end)` 追加进 `out`（跨片段、跨窗口）。
    pub fn read_range_into(
        &mut self,
        start: ByteOffset,
        end: ByteOffset,
        out: &mut Vec<u8>,
    ) -> Result<(), CoreError> {
        for chunk in self.pieces.chunks(start, end) {
            debug_assert_eq!(
                chunk.source,
                Source::Original,
                "R1 只有原文件来源（Add 缓冲属于 R2）"
            );
            read_chunk(&mut self.map, chunk, out)?;
        }
        Ok(())
    }

    /// 只读前 `max_bytes` 字节，用于首屏（SPEC §6.1 步骤 5）。
    ///
    /// 返回借用自映射窗口的切片：**不复制**，也不越过 `max_bytes`。
    /// `max_bytes` 超过一个窗口时被裁到窗口能给出的长度（首屏永远远小于一个窗口）。
    pub fn first_line_window(&mut self, max_bytes: u32) -> Result<&[u8], CoreError> {
        let want = max_bytes.min(min_u32(self.map.room_at(0)));
        Ok(self.map.slice(0, want)?.as_slice())
    }

    /// 首屏窗口 + 打 trace 标记。shell 用这个版本，因为标记必须发生在取到窗口之后。
    ///
    /// # 这里为什么几乎不花时间（`first_screen_scan ≈ 0 µs`）
    ///
    /// R1 的「首屏扫描」只做一件事：**把首 64 KiB 借出来**。不复制字节、也不数行 ——
    /// 数行、断行、排版是 R3 渲染与 R4 行索引的事。因此这一步的成本只是
    /// 「确认窗口覆盖 + 返回一个 `&[u8]`」，实测 0–5 µs。
    ///
    /// 这与 SPEC §6.1 步骤 5 的「扫描首屏 64 KiB」并不矛盾：
    /// **扫描的产物是行布局，而不是「读过这些字节」**。R1 只交付「字节已经可以零拷贝借用」
    /// 这个前提；R3 接上后，这一步才会变成「对这 64 KiB 跑一遍分行」。
    /// 现在就在 trace 里为它留一个位置，是为了让 R3 的增量从第一天起就能被量化。
    ///
    /// 返回 [`WindowSlice`] 而不是 `&[u8]`：它持有 `&mut self` 的借用，
    /// 因此「借用期间窗口不被换出」是编译器保证的。
    pub fn first_line_window_traced(
        &mut self,
        max_bytes: u32,
        trace: &mut StartupTrace,
    ) -> Result<WindowSlice<'_>, CoreError> {
        let want = max_bytes.min(min_u32(self.map.room_at(0)));
        let slice = self.map.slice(0, want)?;
        trace.mark(TRACE_FIRST_SCREEN_SCAN);
        Ok(slice)
    }
}

/// `u64` → `u32` 的饱和转换（窗口内可用长度可能超过 4 GiB）。
#[inline]
fn min_u32(v: u64) -> u32 {
    if v > u64::from(u32::MAX) {
        u32::MAX
    } else {
        v as u32
    }
}

/// 读一个片段（`Source::Original`）的全部字节。
fn read_chunk(map: &mut SegmentedMap, chunk: PieceRef, out: &mut Vec<u8>) -> Result<(), CoreError> {
    let mut pos = chunk.offset;
    let mut remaining = u64::from(chunk.len);
    out.reserve(remaining as usize);
    while remaining > 0 {
        // 每次最多借一个足够大的临时窗口；用固定块避免「跨窗口就分配」
        let want = remaining.min(1 << 20) as usize;
        let at = out.len();
        out.resize(at + want, 0);
        let n = map.read_at(pos, &mut out[at..])?;
        out.truncate(at + n);
        if n == 0 {
            break;
        }
        pos += n as u64;
        remaining -= n as u64;
    }
    Ok(())
}

impl Document {
    /// 把整个文档顺序读出去（供基准与 R4 的全文扫描使用）。
    ///
    /// **注意**：这违反「打开不读全文」的精神，因此它不在 `open` 路径上，
    /// 只作为显式的全文操作入口存在（例如测吞吐）。
    pub fn read_all<F>(&mut self, buf: &mut [u8], sink: F) -> Result<u64, CoreError>
    where
        F: FnMut(&[u8]),
    {
        self.map.read_all_into(buf, sink)
    }

    /// 文档范围（`0..len`），方便 `chunks` 的调用方。
    pub fn full_range(&self) -> Range<ByteOffset> {
        0..self.len()
    }

    /// 片段视图，供渲染/索引决定「要读哪几段」。
    pub fn chunks(
        &self,
        start: ByteOffset,
        end: ByteOffset,
    ) -> impl Iterator<Item = PieceRef> + '_ {
        self.pieces.chunks(start, end)
    }

    /// 映射器（R4 的行索引要 `share()` 出 N 个独立读取器）。
    #[inline]
    pub fn map(&self) -> &SegmentedMap {
        &self.map
    }

    /// 可变的映射器：侧车哈希要顺序读首 1 MiB（`read_at` 会换窗口，因此要 `&mut`）。
    #[inline]
    pub fn map_mut(&mut self) -> &mut SegmentedMap {
        &mut self.map
    }

    /// 读一段**来源坐标**的字节（不跨片段拼装）。
    ///
    /// 与 [`read_range`](Self::read_range) 的区别：那个收的是**文档偏移**并且会把跨片段
    /// 的字节拼进一个 `Vec`；本函数收的是**来源偏移**，只读 `[src, src+len)` 这一段，
    /// 交给调用方自己决定怎么拼。
    ///
    /// # 为什么行索引需要它
    ///
    /// 索引按 [`original_runs`](Self::original_runs) 给出的连续区间流式扫描：一个
    /// 64 MiB 的 L1 区间可能要分成好几段，每段几 MiB 地读。如果每段都走
    /// `read_range`（内部 `reserve` + `resize` + `copy`），一次 1 GiB 的索引扫描
    /// 就要多拷 1 GiB 的字节。
    ///
    /// 它**只读原文件来源**（`Source::Original`）：R4 的索引建立于打开之后、
    /// 编辑生效之前，因此索引只对原文件负责（见 `index` 模块文档）。
    pub fn source_read_at(&mut self, src: ByteOffset, dst: &mut [u8]) -> Result<usize, CoreError> {
        let mut pos = src;
        let mut done = 0usize;
        while done < dst.len() {
            let end = self.pieces.total_bytes();
            if pos >= end {
                break;
            }
            let want = (dst.len() - done).min(min_u32(end - pos) as usize);
            let n = self.map.read_at(pos, &mut dst[done..done + want])?;
            if n == 0 {
                break;
            }
            done += n;
            pos += n as u64;
        }
        Ok(done)
    }

    /// 建一个与本文档共享文件句柄与文件代际的独立映射器（并行索引用）。
    ///
    /// 见 [`SegmentedMap::share`]：每个线程一个，各自滑动窗口，互不干扰。
    pub fn map_share(&self) -> crate::map::SegmentReader {
        self.map.share()
    }

    /// 把 `[start, end)` 切成若干**按片段边界对齐**的连续字节区间：`(来源偏移, 长度)`。
    ///
    /// # 为什么索引需要它（而不是直接 `read_range`）
    ///
    /// [`Document::read_range`] 会把跨片段/跨窗口的字节**复制**进一个 `Vec`。
    /// 对 64 MiB 的一个 L1 区间来说，那是一次 64 MiB 的分配 + 拷贝 —— 而索引只需要
    /// 「顺序看到这段字节」，不需要它们在内存里连续。
    ///
    /// 本函数给出的是「原文件里的连续区间」，调用方可以对**每一段**各自流式读取
    /// （配合 [`Document::source_read_at`]，每段几 MiB），分配量恒定。
    ///
    /// 片段表目前恒为 1 片（只读文档，见 [`PieceTree::open_whole`]），所以本函数
    /// 现在总是返回 1 个区间；写成循环是为了 R2 的编辑生效后不必改索引。
    pub fn original_runs(&self, start: ByteOffset, end: ByteOffset) -> Vec<(ByteOffset, u64)> {
        let mut out = Vec::new();
        for chunk in self.pieces.chunks(start, end) {
            debug_assert_eq!(chunk.source, Source::Original, "索引只扫原文件片段");
            if chunk.len == 0 {
                continue;
            }
            out.push((chunk.offset, u64::from(chunk.len)));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use projectdocs_testutil::{process_dir, TempPath};
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};

    /// 记账型分配器：只统计「净分配的字节数」，用来证明打开路径的分配上限（SPEC §6.1）。
    struct Counting;

    static LIVE: AtomicIsize = AtomicIsize::new(0);
    static PEAK: AtomicIsize = AtomicIsize::new(0);

    // ── 按线程精确计数（给「分配 ≤ 1 MB」那条断言用）────────────────────
    //
    // # 为什么需要这套东西（R8 收尾时修的一个真 flake）
    //
    // 原来的断言读的是**进程级** `LIVE`。`cargo test --workspace` 会同时跑
    // 五个测试二进制、每个二进制内又多线程并发，于是 `before..after` 之间
    // 混进了别的线程的分配 —— 实测稳定报出 4,199,365 / 4,210,930 字节的超标，
    // 而单独跑这一个测试永远通过（8,855,332 那次是 crate 内并发）。
    //
    // 试过用 `Mutex` 串行化，没用：锁只能拦住**也去抢这把锁**的测试，
    // 拦不住同 crate 里其余几十个照常分配内存的测试。
    //
    // 正确做法是**只数当前线程的分配**：`TRACK_TID` 记下要观测的线程 id，
    // 分配器只在 `current_thread_id() == TRACK_TID` 时才累加。
    static TRACK_TID: AtomicUsize = AtomicUsize::new(0);
    static THREAD_NET: AtomicIsize = AtomicIsize::new(0);

    /// 把本线程设为被测线程，并把线程净值清零。
    fn track_start() {
        THREAD_NET.store(0, Ordering::Relaxed);
        TRACK_TID.store(thread_id(), Ordering::Relaxed);
    }

    /// 结束跟踪并返回本线程期间的净分配字节数。
    fn track_stop() -> u64 {
        TRACK_TID.store(0, Ordering::Relaxed);
        THREAD_NET.load(Ordering::Relaxed).max(0) as u64
    }

    /// 当前线程的稳定标识。`ThreadId::as_u64` 还是 nightly，
    /// 所以用 `thread_local!` 里的一块地址当 id —— 同一个线程永远相同。
    fn thread_id() -> usize {
        thread_local! {
            static KEY: u8 = const { 0 };
        }
        KEY.with(|k| k as *const u8 as usize)
    }

    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let p = unsafe { System.alloc(layout) };
            if !p.is_null() {
                let now = LIVE.fetch_add(layout.size() as isize, Ordering::Relaxed)
                    + layout.size() as isize;
                PEAK.fetch_max(now, Ordering::Relaxed);
                if TRACK_TID.load(Ordering::Relaxed) == thread_id() {
                    THREAD_NET.fetch_add(layout.size() as isize, Ordering::Relaxed);
                }
            }
            p
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            LIVE.fetch_sub(layout.size() as isize, Ordering::Relaxed);
            if TRACK_TID.load(Ordering::Relaxed) == thread_id() {
                THREAD_NET.fetch_sub(layout.size() as isize, Ordering::Relaxed);
            }
            unsafe { System.dealloc(ptr, layout) }
        }
    }

    #[global_allocator]
    static GLOBAL: Counting = Counting;

    struct TempFile {
        path: PathBuf,
    }

    impl TempFile {
        fn new(name: &str, bytes: &[u8]) -> Self {
            // 落在仓库内的 `.pdc-tmp/`（见 `projectdocs-testutil` 的模块文档：
            // 本机的测试二进制写 `%TEMP%` 会被拒，写仓库内正常）。
            let dir = process_dir("core/document");
            let path = dir.join(format!("doc-{}-{}.bin", name, std::process::id()));
            std::fs::write(&path, bytes).unwrap();
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    /// 「一定不存在」的路径：同样落在仓库内，但从不创建。
    fn missing_path(name: &str) -> String {
        TempPath::missing("core/document", name)
            .path()
            .display()
            .to_string()
    }

    const TEST_WINDOW: u64 = 64 * 1024;

    #[test]
    fn open_is_structural_and_reads_nothing() {
        // 4 个窗口的内容：打开后只映射窗口 0、只有 1 个片段。
        let data = vec![b'a'; (TEST_WINDOW * 4) as usize];
        let f = TempFile::new("open", &data);
        drop(data);

        let doc = Document::open_impl(f.path(), OpenOptions::new(), TEST_WINDOW, None).unwrap();
        assert_eq!(doc.len(), TEST_WINDOW * 4);
        assert_eq!(doc.piece_count(), 1);
        assert_eq!(doc.active_window(), Some((0, TEST_WINDOW)));
    }

    #[test]
    fn open_allocations_stay_under_one_megabyte() {
        // SPEC §6.1 硬约束：步骤 1–4 累计分配 ≤ 1 MB。
        //
        // 用**按线程**计数（见 `TRACK_TID` 那段注释）：进程级 `LIVE` 在
        // `cargo test --workspace` 下会被别的测试线程污染，稳定误报 4 MB 级超标。
        let data = vec![b'x'; (TEST_WINDOW * 16) as usize];
        let f = TempFile::new("alloc", &data);
        drop(data);

        // 预热：让路径/清单一类的一次性分配发生在测量窗口之外。
        let _ = Document::open_impl(f.path(), OpenOptions::new(), TEST_WINDOW, None).unwrap();

        track_start();
        let _doc = Document::open_impl(f.path(), OpenOptions::new(), TEST_WINDOW, None).unwrap();
        let used = track_stop();
        assert!(
            used <= 1024 * 1024,
            "open 期间净分配 {used} 字节，超过 1 MB 上限"
        );
    }

    #[test]
    fn read_range_reads_across_windows_and_pieces() {
        let mut data: Vec<u8> = (0..(TEST_WINDOW * 3) as u32)
            .map(|i| (i % 251) as u8)
            .collect();
        data[TEST_WINDOW as usize * 2 + 10] = 0xEE;
        let f = TempFile::new("read", &data);

        let mut doc = Document::open_impl(f.path(), OpenOptions::new(), TEST_WINDOW, None).unwrap();
        // 跨两个窗口读
        let got = doc.read_range(TEST_WINDOW - 8, 32).unwrap();
        assert_eq!(got.len(), 32);
        assert_eq!(
            got,
            &data[(TEST_WINDOW - 8) as usize..(TEST_WINDOW + 24) as usize]
        );
        // 跨到第三窗口的那一个标记字节
        let got = doc.read_range(TEST_WINDOW * 2 + 5, 16).unwrap();
        assert_eq!(got[5], 0xEE);
        // 文件尾裁剪
        let got = doc.read_range(doc.len() - 4, 100).unwrap();
        assert_eq!(got.len(), 4);
        // 完全越界
        assert!(doc.read_range(doc.len() + 10, 4).unwrap().is_empty());
    }

    #[test]
    fn first_line_window_respects_max_bytes() {
        let data: Vec<u8> = (0..(TEST_WINDOW * 2) as u32)
            .map(|i| (i % 97) as u8)
            .collect();
        let f = TempFile::new("first", &data);
        let mut doc = Document::open_impl(f.path(), OpenOptions::new(), TEST_WINDOW, None).unwrap();

        let s = doc.first_line_window(4096).unwrap();
        assert_eq!(s.len(), 4096);
        assert_eq!(s, &data[..4096]);
        // 请求超过窗口时被裁到窗口长度，而不是报错
        let s = doc.first_line_window(u32::MAX).unwrap();
        assert_eq!(s.len(), TEST_WINDOW as usize);
    }

    #[test]
    fn first_line_window_marks_the_trace() {
        let data = vec![b'z'; 8192];
        let f = TempFile::new("trace", &data);
        let mut trace = StartupTrace::new(std::time::Instant::now());
        {
            let mut doc =
                Document::open_impl(f.path(), OpenOptions::new(), TEST_WINDOW, Some(&mut trace))
                    .unwrap();
            let _ = doc
                .first_line_window_traced(FIRST_SCREEN_BYTES, &mut trace)
                .unwrap();
        }
        let report = trace.report();
        let names: Vec<&str> = report
            .lines()
            .map(|l| l.split_whitespace().next().unwrap())
            .collect();
        assert_eq!(
            names,
            ["proc_start", "map_open", "doc_ready", "first_screen_scan"]
        );
    }

    #[test]
    fn empty_file_opens_without_reading() {
        let f = TempFile::new("empty", b"");
        let mut doc = Document::open_impl(f.path(), OpenOptions::new(), TEST_WINDOW, None).unwrap();
        assert_eq!(doc.len(), 0);
        assert!(doc.is_empty());
        assert_eq!(doc.piece_count(), 0);
        assert_eq!(doc.active_window(), None);
        assert_eq!(doc.first_line_window(FIRST_SCREEN_BYTES).unwrap(), b"");
        assert!(doc.read_range(0, 16).unwrap().is_empty());
    }

    #[test]
    fn readonly_option_is_accepted_and_recorded() {
        let f = TempFile::new("ro", b"abc");
        let doc = Document::open_impl(
            f.path(),
            OpenOptions::new().read_only(true),
            TEST_WINDOW,
            None,
        )
        .unwrap();
        assert!(doc.options().read_only);
        assert_eq!(doc.len(), 3);
    }

    #[test]
    fn open_with_and_open_agree_on_length() {
        let f = TempFile::new("agree", b"hello world");
        let a = Document::open(f.path()).unwrap();
        let b = Document::open_with(f.path(), OpenOptions::new(), None).unwrap();
        assert_eq!(a.len(), b.len());
        assert_eq!(a.path(), b.path());
        assert_eq!(a.len(), 11);
    }

    #[test]
    fn missing_file_reports_io_error() {
        let err = Document::open(missing_path("absent")).unwrap_err();
        assert!(matches!(err, CoreError::Io { .. }), "{err:?}");
    }

    #[test]
    fn chunks_covers_full_range_in_one_piece_for_small_files() {
        let f = TempFile::new("chunks", &vec![b'q'; 1000]);
        let doc = Document::open_impl(f.path(), OpenOptions::new(), TEST_WINDOW, None).unwrap();
        let got: Vec<PieceRef> = doc.chunks(0, doc.len()).collect();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].source, Source::Original);
        assert_eq!(got[0].offset, 0);
        assert_eq!(got[0].len, 1000);
        assert_eq!(doc.full_range(), 0..1000);
    }

    #[test]
    fn read_all_walks_the_whole_document() {
        let mut data = vec![0u8; (TEST_WINDOW * 2 + 17) as usize];
        data[(TEST_WINDOW * 2) as usize + 3] = 0x5A;
        let f = TempFile::new("all", &data);
        let mut doc = Document::open_impl(f.path(), OpenOptions::new(), TEST_WINDOW, None).unwrap();

        let mut buf = vec![0u8; 8192];
        let mut seen = 0u64;
        let mut hit = false;
        let total = doc
            .read_all(&mut buf, |c| {
                if c.contains(&0x5A) {
                    hit = true;
                }
                seen += c.len() as u64;
            })
            .unwrap();
        assert_eq!(total, data.len() as u64);
        assert_eq!(seen, total);
        assert!(hit);
    }
}
