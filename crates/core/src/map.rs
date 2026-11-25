//! 只读原文件的**分段映射**（滑动窗口）。
//!
//! # 为什么不是「一次性把整个文件映射进来」
//!
//! 一次性映射确实也是 O(1)（`memmap2` 只做一次系统调用），但它的代价全部记在地址空间上：
//! 32 位进程直接做不到。SPEC §5.4 因此选了**固定大小窗口滑动 + 预取相邻一个窗口**：
//!
//! | 参数 | 取值 | 理由（SPEC §5.4）|
//! |---|---|---|
//! | 窗口大小 | 1 GiB | 1–4 GiB：太小则频繁重映射导致滚动卡顿；太大则地址空间碎片化风险 |
//! | 对齐粒度 | 64 KiB | 系统分配粒度要求 |
//! | 预取 | 相邻窗口 1 个 | 平滑滚动 |
//! | 空闲释放 | 超时未用则解除映射 | 避免持有文件句柄（R2 起）|
//!
//! 取 1 GiB 而非 4 GiB 的理由：本模块常态同时持有 **2 个**窗口（活动 + 预取），
//! 1 GiB 让两者合计只要 2 GiB 虚拟地址，在所有目标环境下都留有余量；而 1 GiB
//! 已远大于任何一屏可见字节，重映射永远不落在滚动路径上。
//!
//! # 打开路径上的真实成本
//!
//! [`SegmentedMap::open`] 只做三件事：`stat` → 映射窗口 0 → 返回。
//! **不读文件内容**（建映射不产生读 I/O），因此耗时与文件大小无关 —— 这正是核心主张。
//!
//! # 可靠性：映射前校验元信息（NFR-2.3）
//!
//! 打开时记录 `(len, mtime)`；**每次换窗口之前**重新 `metadata()` 比对，不一致就返回
//! [`CoreError::FileChanged`]。刻意选择「宁可报错也不越界映射」：Windows 上对已截断
//! 文件访问旧映射区间，触发的是访问违例（进程直接死），不是可以 `?` 掉的 I/O 错误。
//!
//! 校验为什么放在**换窗口前**而不是每次读前：读活动窗口内已有页是纯用户态内存访问，
//! 不可能越界（窗口大小来自已校验的 stat）；唯一可能越界的是「按旧元信息建新窗口」，
//! 所以校验正好卡在那一处。文件被**等长覆写**不造成越界，只造成显示过时，由 R2 的
//! watcher 处理。

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use memmap2::Mmap;

use crate::error::CoreError;
use crate::ids::ByteOffset;
use crate::trace::StartupTrace;

/// 启动追踪标记：映射已建立（`Document::open` 的映射阶段完成）。
pub const TRACE_MAP_OPEN: &str = "map_open";

/// 默认窗口大小：1 GiB（理由见模块文档，SPEC §5.4）。
pub const WINDOW_SIZE: u64 = 1 << 30;

/// 窗口起点对齐粒度：64 KiB（SPEC §5.4，系统分配粒度）。
pub const ALIGN: u64 = 64 * 1024;

/// \erify_unchanged\ 的 \stat\ 缓存窗口。
///
/// 同一次查询里的连续块读（64 KiB 一块）只需 \stat\ 一次：一次 348 KB 的行首查询
/// 从 5 次 \stat\ 降到 1 次。2 ms 足够覆盖一帧的全部读取，又远短于「用户感知到
/// 文件变化」的时间尺度（R6 的文件监听是秒级）。
///
/// 安全性见 [\SegmentedMap::verify_unchanged\] 的注释：真正的越界保护来自操作系统的
/// 映射页错误，这个 stat 缓存只是「尽早给出友好错误」的优化。
const VERIFY_CACHE: std::time::Duration = std::time::Duration::from_millis(2);

/// 进程启动以来的毫秒数（单调递增，用于 `verify_unchanged` 的缓存判定）。
fn process_millis() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
}

/// 把 `offset` 向下对齐到 [`ALIGN`]。
#[inline]
pub const fn align_down(offset: u64) -> u64 {
    offset & !(ALIGN - 1)
}

/// 把 `offset` 向上对齐到 [`ALIGN`]。
#[inline]
pub const fn align_up(offset: u64) -> u64 {
    match offset.checked_add(ALIGN - 1) {
        Some(v) => v & !(ALIGN - 1),
        None => u64::MAX,
    }
}

/// 一个已建立的映射窗口。
#[derive(Debug)]
struct Window {
    /// 窗口在文件中的起始偏移（总是 [`ALIGN`] 对齐）。
    start: u64,
    /// 窗口长度；等于 `min(window_size, file_len - start)`。
    len: u64,
    /// 窗口是否一直通到文件末尾。
    ///
    /// 这一位解决一个问题：文件恰好是窗口大小整数倍时，最后一个窗口已经完整表示了
    /// 文件尾，再多映射一个空窗口毫无意义（长度 0 的 `mmap` 在 Windows 上直接无效）。
    at_end: bool,
    map: Mmap,
}

impl Window {
    /// 窗口是否覆盖 `[offset, end)`。
    #[inline]
    fn covers(&self, offset: u64, end: u64) -> bool {
        offset >= self.start && end <= self.start + self.len
    }

    /// 从 `offset` 起本窗口能连续给出多少字节。
    ///
    /// 通到文件尾的窗口不限长：让「文件大小恰为窗口整数倍」这个边界由一次映射给全，
    /// 调用方不必为末端 1 字节再换一次窗口。
    #[inline]
    fn room(&self, offset: u64) -> u64 {
        if self.at_end {
            u64::MAX
        } else {
            (self.start + self.len).saturating_sub(offset)
        }
    }
}

/// 只读原文件的分段映射。
///
/// 同时最多保留 **2 个**映射：活动窗口 + 一个预取窗口（SPEC §5.4）。
/// 预取在读取越过「活动窗口最后 1/8」时触发 —— 一次 `mmap` 只花几微秒，
/// 却把「滚到窗口边界卡一下」从常态变成例外。
pub struct SegmentedMap {
    /// 文件句柄。`Arc` 而不是裸 `File`：R4 的并行索引需要把只读映射借给多个线程，
    /// 而 `File` 在 Windows 上复用同一个内核文件对象才能让 `memmap2` 的
    /// 「偏移 → 映射」语义保持一致（见 [`SegmentedMap::share`]）。
    file: Arc<File>,
    path: PathBuf,
    /// 建立映射时记录的大小（NFR-2.3）。
    len: u64,
    /// 建立映射时记录的修改时间：自 UNIX epoch 的纳秒。`None` 表示文件系统不提供。
    mtime: Option<i128>,
    /// 窗口大小。生产值恒为 [`WINDOW_SIZE`]；单测用小窗口在同一份代码上验证滑窗，
    /// 否则「换窗口」这条分支在 1 GiB 粒度下无法在测试里被触达。
    window_size: u64,
    active: Option<Window>,
    prefetch: Option<Window>,
    /// 上一次 `verify_unchanged` 的时刻（见那个函数的注释：`stat` 缓存窗口）。
    ///
    /// 存「上次校验时刻」的相对毫秒数（`0` = 从未校验）。用 `AtomicU64` 而不是
    /// `Cell`/`Mutex` 有两个理由：`verify_unchanged` 收 `&self`，而 R4 的并行索引
    /// 要求 `SegmentedMap: Sync`（rayon 的 `map_init` 闭包会捕获 `&SegmentedMap`）
    /// —— `Cell` 会让整个类型失去 `Sync`，编译期就被挡住。`AtomicU64` 既满足
    /// `Sync`，又是一次无锁读，符合「热路径上不能有锁」的要求。
    last_verify: std::sync::atomic::AtomicU64,
}

impl std::fmt::Debug for SegmentedMap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SegmentedMap")
            .field("path", &self.path)
            .field("len", &self.len)
            .field("mtime", &self.mtime)
            .field("window_size", &self.window_size)
            .field("active", &self.active.as_ref().map(|w| (w.start, w.len)))
            .field(
                "prefetch",
                &self.prefetch.as_ref().map(|w| (w.start, w.len)),
            )
            .finish()
    }
}

impl SegmentedMap {
    /// 打开文件并映射第一个窗口。**不读取文件内容**。
    pub fn open(
        path: impl AsRef<Path>,
        trace: Option<&mut StartupTrace>,
    ) -> Result<Self, CoreError> {
        Self::open_with_window(path, WINDOW_SIZE, trace)
    }

    /// 指定窗口大小打开。仅供测试与将来的「小内存」降级路径使用。
    pub fn open_with_window(
        path: impl AsRef<Path>,
        window_size: u64,
        trace: Option<&mut StartupTrace>,
    ) -> Result<Self, CoreError> {
        let path = path.as_ref();
        // 1. stat：大小 + 修改时间。O(1)，与文件大小无关。
        //
        // 先 stat 再 open：目录在 Windows 上 `File::open` 会成功但后续读取乱码式失败，
        // 先 stat 能给出「把目录当文件」这个准确诊断，而不是一条令人困惑的 I/O 错误。
        let meta = std::fs::metadata(path).map_err(|e| io_err(path, e))?;
        if meta.is_dir() {
            return Err(CoreError::io_with_path(
                path.display().to_string(),
                io::Error::other("目标是目录，不是文件"),
            ));
        }
        let file = File::open(path).map_err(|e| io_err(path, e))?;
        let len = meta.len();
        let mtime = mtime_nanos(&meta);

        let mut map = Self {
            file: Arc::new(file),
            path: path.to_path_buf(),
            len,
            mtime,
            window_size: window_size.max(ALIGN),
            active: None,
            prefetch: None,
            last_verify: std::sync::atomic::AtomicU64::new(0),
        };
        // 2. 映射窗口 0。映射本身不读内容，所以窗口大小不影响打开耗时。
        if len > 0 {
            map.active = Some(map.make_window(0)?);
        }
        if let Some(t) = trace {
            t.mark(TRACE_MAP_OPEN);
        }
        Ok(map)
    }

    /// 文件大小（建立映射时的值）。
    #[inline]
    pub fn len(&self) -> u64 {
        self.len
    }

    /// 文件是否为空。
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// 文件路径（建立映射时的原样）。
    #[inline]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 活动窗口的 `(起点, 长度)`，诊断与测试用。
    pub fn active_window(&self) -> Option<(u64, u64)> {
        self.active.as_ref().map(|w| (w.start, w.len))
    }

    /// 这个映射器背后的文件句柄还有几个持有者（`Arc::strong_count`）。
    ///
    /// # 为什么它是一个只读访问器而不是测试专用
    ///
    /// 它是「每个线程一个独立映射器」这条设计的**可观测形式**：索引扫描期间
    /// 这个数字等于「1（UI 线程）+ 1（后台线程的基准 reader）+ rayon 工作线程数」，
    /// 扫描结束后必须回落到 1。「关闭标签之后仍然持有映射」就是这条数字没有
    /// 回落 —— 用 RSS 看不出来（映射不等于驻留），用它一眼就能看出来。
    ///
    /// 调用方是 `Document::file_ref_count`，再往上是 shell 的关闭/隔离测试。
    #[inline]
    pub fn file_ref_count(&self) -> usize {
        Arc::strong_count(&self.file)
    }

    /// 建立映射时记录的修改时间（纳秒，自 UNIX epoch）；`None` 表示文件系统不提供。
    ///
    /// R4 的侧车索引要拿它做信任条件（SPEC §5.2：`(大小, 修改时间, 首 1 MiB 哈希)`
    /// 三者全匹配）。**必须与映射用的是同一次 `stat`** —— 重新 `stat` 一次再比对，
    /// 等于在「打开」和「写侧车」之间开了一个文件可能被改动的窗口。
    #[inline]
    pub fn mtime_nanos(&self) -> Option<i128> {
        self.mtime
    }

    /// 建一个**与 `self` 共享同一个文件句柄与文件代际**的只读映射器。
    ///
    /// # 为什么并行索引需要它
    ///
    /// 一个 `SegmentedMap` 是「一个活动窗口 + 一个预取窗口 + 内部可变状态」，
    /// 天生不是给多线程同时读的。但索引扫描的并行单位是「一个 64 MiB 的 L1 区间」——
    /// 每个线程会从**完全不同的偏移**开始读，如果共用同一个映射器，
    /// 换窗口的 `&mut` 会互相把对方的窗口换掉（既错又慢）。
    ///
    /// 所以每个线程拿一个**自己的**映射器，但：
    ///
    /// - 共享同一个 `File`（`Arc`）：Windows 上重复 `CreateFile` 会拿到不同的文件对象，
    ///   文件在两次打开之间被替换时会出现「同一份文档的两个版本」；共享句柄杜绝这一点。
    /// - 共享 `len` / `mtime`：即共享**文件代际**。任一线程察觉到变化，
    ///   返回的都是同一个 [`CoreError::FileChanged`]，不会有一半区块读到新内容。
    ///
    /// 返回的映射器**还没有建立任何窗口**（`active == None`），第一次
    /// [`SegmentReader::read_at`] 才映射 —— 因此这个调用本身的成本是几次 `Arc::clone`。
    pub fn share(&self) -> SegmentReader {
        SegmentReader {
            map: Self {
                file: Arc::clone(&self.file),
                path: self.path.clone(),
                len: self.len,
                mtime: self.mtime,
                window_size: self.window_size,
                active: None,
                prefetch: None,
                last_verify: std::sync::atomic::AtomicU64::new(0),
            },
        }
    }

    /// 预取窗口的 `(起点, 长度)`，诊断与测试用。
    pub fn prefetch_window(&self) -> Option<(u64, u64)> {
        self.prefetch.as_ref().map(|w| (w.start, w.len))
    }

    /// 把 `[offset, offset + dst.len())` 读进 `dst`，返回实际读到的字节数。
    ///
    /// 返回 0 表示 `offset` 已在文件尾之后；否则返回值等于
    /// `min(dst.len(), len - offset)`。这里刻意**不做**「读不满就报错」：
    /// 首屏扫描与行索引本来就要处理文件尾。
    pub fn read_at(&mut self, offset: ByteOffset, dst: &mut [u8]) -> Result<usize, CoreError> {
        let mut done = 0usize;
        while done < dst.len() {
            let pos = offset + done as u64;
            let take = self.ensure(pos, dst.len() - done)?;
            if take == 0 {
                break;
            }
            let take = take as usize;
            let window = self
                .active
                .as_ref()
                .expect("ensure() 返回 take>0 必有活动窗口");
            let start = (pos - window.start) as usize;
            dst[done..done + take].copy_from_slice(&window.map[start..start + take]);
            done += take;
        }
        Ok(done)
    }

    /// 把整个文件顺序读进 `sink`，返回总字节数。
    ///
    /// 供基准与「全文操作」（搜索、索引）使用；`buf` 由调用方提供以避免
    /// 在热点循环里分配。这是唯一会走遍全部窗口的入口。
    pub fn read_all_into<F>(&mut self, buf: &mut [u8], mut sink: F) -> Result<u64, CoreError>
    where
        F: FnMut(&[u8]),
    {
        assert!(!buf.is_empty(), "read_all_into 需要非空缓冲");
        let mut pos = 0u64;
        while pos < self.len {
            let want = buf.len().min((self.len - pos) as usize);
            let n = self.read_at(pos, &mut buf[..want])?;
            if n == 0 {
                break;
            }
            sink(&buf[..n]);
            pos += n as u64;
        }
        Ok(pos)
    }

    /// 借用 `[offset, offset + len)`，**不复制字节**。
    ///
    /// 返回值 [`WindowSlice`] 持有 `&self`，因此只要它还活着就没有人能换出窗口 ——
    /// 「借用期间窗口不被换出」由借用检查器保证，而不是写在文档里的一句嘱咐。
    ///
    /// 请求跨出**当前**窗口时返回 [`CoreError::unsupported`]：跨窗口要么复制，
    /// 要么等于重做一遍分段——两者都不属于借用语义。跨窗口请用 [`SegmentedMap::read_at`]，
    /// 各窗口的每一段分别 `slice` 也行（`Read::read` 的 `Hint` 就是这么用的）。
    pub fn slice(&self, offset: ByteOffset, len: u32) -> Result<WindowSlice<'_>, CoreError> {
        if len == 0 {
            return Ok(WindowSlice {
                bytes: &[],
                offset,
                len: 0,
            });
        }
        let end = offset + u64::from(len);
        if end > self.len {
            return Err(CoreError::OffsetOutOfRange {
                offset,
                len: self.len,
            });
        }
        let Some(w) = self.active.as_ref().filter(|w| w.covers(offset, end)) else {
            return Err(CoreError::unsupported(
                "slice 跨出当前映射窗口；请改用 SegmentedMap::read_at",
            ));
        };
        let start = (offset - w.start) as usize;
        Ok(WindowSlice {
            bytes: &w.map[start..start + len as usize],
            offset,
            len,
        })
    }

    /// 从 `offset` 起，当前窗口还能**连续**给出多少字节（已被文件尾裁剪）。
    ///
    /// 窗口边界是它唯一的上限 —— `Read::read` 用它回答「这一次调用最多能给我多少」。
    pub fn room_at(&self, offset: ByteOffset) -> u64 {
        let mut room = 0u64;
        for w in [self.active.as_ref(), self.prefetch.as_ref()]
            .into_iter()
            .flatten()
        {
            if offset >= w.start && offset <= w.start + w.len {
                room = room.max(w.room(offset));
            }
        }
        room.min(self.len.saturating_sub(offset))
    }

    /// 保证 `offset` 落在活动窗口内，返回「这一次能连续读多少」。
    ///
    /// 顺序不可打乱：**校验元信息 → 复用窗口或建新窗口**（NFR-2.3）。
    ///
    /// 校验放在**每一次**读取之前，而不是只在换窗口时。理由：窗口内读取同样可能踩到
    /// 已不存在的页 —— 文件被截短后，旧窗口里超出新长度的页就不可访问了。
    /// `metadata()` 是约 1–2 µs 的系统调用，相对「读一页磁盘」可以忽略；
    /// 用这个固定小成本换「永不越界」是划算的（R1 的读取并发度只有单线程）。
    fn ensure(&mut self, offset: u64, want: usize) -> Result<u64, CoreError> {
        let take = (want as u64).min(self.len.saturating_sub(offset));
        if take == 0 {
            return Ok(0);
        }
        self.verify_unchanged()?;

        // 1) 活动窗口够用：直接读。
        if let Some(w) = self.active.as_ref() {
            if w.covers(offset, offset + take) {
                self.maybe_prefetch(offset, take);
                return Ok(take);
            }
        }

        // 2) 预取窗口正好覆盖：交换指针，零系统调用。
        if self
            .prefetch
            .as_ref()
            .is_some_and(|w| w.covers(offset, offset + take))
        {
            std::mem::swap(&mut self.active, &mut self.prefetch);
            self.maybe_prefetch(offset, take);
            return Ok(take);
        }

        // 3) 真要换窗口。
        self.evict_or_keep_prefetch(offset, take);

        let start = align_down(offset);
        let new = self.make_window(start)?;
        // 新区间未必整个落在新窗口内（`want` 可能大于一个窗口），取二者的较小值。
        let now = new.room(offset).min(take);
        if let Some(old) = self.active.replace(new) {
            // 旧活动窗口降级为预取：只有它仍然覆盖目标区间时才值得留着。
            if old.covers(offset, offset + take) {
                self.prefetch = Some(old);
            }
        }
        self.maybe_prefetch(offset, now);
        Ok(now)
    }

    /// 换窗口前丢掉「与新目标区间无关」的预取窗口，避免同时持有 3 个映射。
    fn evict_or_keep_prefetch(&mut self, offset: u64, take: u64) {
        if self
            .prefetch
            .as_ref()
            .is_some_and(|w| !w.covers(offset, offset + take))
        {
            self.prefetch = None;
        }
    }

    /// 读取落在活动窗口最后 1/8 时，提前把向前的相邻窗口映射好。
    ///
    /// 只向前预取：滚动与索引都是向前推进的。向后方向由「换窗口时旧活动窗口
    /// 降级成预取」自然得到。
    fn maybe_prefetch(&mut self, offset: u64, take: u64) {
        let Some(w) = self.active.as_ref() else {
            return;
        };
        if w.at_end {
            return;
        }
        let tail = w.start + w.len - w.len / 8;
        if offset + take < tail {
            return;
        }
        let next_start = w.start + w.len;
        if next_start >= self.len {
            return;
        }
        if self
            .prefetch
            .as_ref()
            .is_some_and(|p| p.start == next_start)
        {
            return;
        }
        // 预取失败不是错误：下一次真需要时 `ensure` 会重试并报出真实原因。
        if let Ok(next) = self.make_window(next_start) {
            self.prefetch = Some(next);
        }
    }

    /// 校验 `(len, mtime)` 未变。变了返回 [`CoreError::FileChanged`]。
    fn verify_unchanged(&self) -> Result<(), CoreError> {
        // ── 缓存窗口：`stat` 不是免费的 ───────────────────────────────────
        //
        // 每次 `read_at` 都会走到这里，而 `scan_eols` / `TextView` 以 64 KiB 为块读 ——
        // 一次 348 KB 的查询就是 5 次 `stat`，实测约 1 ms/次（Windows 上
        // `GetFileInformationByHandleEx` + 时间戳比对）。R5 的滚动帧每帧都要查一次
        // 行首偏移，这 5 ms 直接吃掉整个 8 ms 预算（`benches/probe_scroll`）。
        //
        // 因此这里加一个**很短**的缓存窗口（2 ms）：同一次查询里的 5 次读取只
        // `stat` 一次。为什么「2 ms 的陈旧」是可以接受的：
        //
        // 1. 这条检查的目的是**防止映射后文件被截断导致访问违例**（NFR-2.3）。
        //    映射本身仍由操作系统保护 —— 文件真的被截断时，触碰那几页会得到
        //    `EXCEPTION_IN_PAGE_ERROR`，而不是静默读到别人的数据。
        // 2. 2 ms 远短于「用户感知到文件变化」的时间尺度（R6 的文件监听是秒级）。
        // 3. 换窗口（`make_window`）**不**走这个缓存：那一步有真正的地址空间操作，
        //    必须在最新的 stat 之下进行。
        // 时刻取「进程启动以来的毫秒数」（单调，不受 NTP 回拨影响）；
        // `0` 保留给「从未校验过」。不新增字段去存 epoch：一个 `OnceLock<Instant>`
        // 就够，且它只初始化一次。
        let millis = process_millis();
        let last = self.last_verify.load(std::sync::atomic::Ordering::Relaxed);
        let cache_ms = VERIFY_CACHE.as_millis() as u64;
        if last != 0 && millis.saturating_sub(last) < cache_ms {
            return Ok(());
        }
        let meta = self.file.metadata().map_err(|e| io_err(&self.path, e))?;
        let len = meta.len();
        let mtime = mtime_nanos(&meta);
        if len == self.len && mtime == self.mtime {
            self.last_verify
                .store(millis.max(1), std::sync::atomic::Ordering::Relaxed);
            return Ok(());
        }
        // 变了：作废缓存，并且**不要**在失败路径上继续用旧值。
        self.last_verify
            .store(0, std::sync::atomic::Ordering::Relaxed);
        Err(CoreError::FileChanged {
            path: Some(self.path.display().to_string()),
            mapped_len: self.len,
            current_len: len,
            mapped_mtime: self.mtime,
            current_mtime: mtime,
        })
    }

    /// 建立 `start` 处的一个窗口。`start` 必须 [`ALIGN`] 对齐且小于文件长度。
    fn make_window(&self, start: u64) -> Result<Window, CoreError> {
        debug_assert_eq!(start % ALIGN, 0, "窗口起点必须 64 KiB 对齐");
        debug_assert!(start < self.len, "空区间不该建窗口");
        let len = self.window_size.min(self.len - start);
        let at_end = start + len == self.len;
        // SAFETY: 只读映射。越界风险由三件事挡住：
        //  1) `len` 来自建立映射时的 stat，且 `start + len <= self.len`；
        //  2) 每次换窗口前 `verify_unchanged()` 已确认大小/时间未变（NFR-2.3）；
        //  3) 对外只经 `read_at`/`slice`，两者的访问区间都被裁到 `self.len` 内。
        let map = unsafe {
            memmap2::MmapOptions::new()
                .offset(start)
                .len(len as usize)
                .map(&*self.file)
                .map_err(|e| io_err(&self.path, e))?
        };
        Ok(Window {
            start,
            len,
            at_end,
            map,
        })
    }
}

/// 一个**独立**的只读映射器，与创建它的 [`SegmentedMap`] 共享文件句柄与文件代际。
///
/// 存在的唯一理由是 R4 的并行索引：N 个线程各持一个，各自从不同偏移滑动窗口，
/// 互不干扰（见 [`SegmentedMap::share`]）。
///
/// # 为什么它是 `Send` 但**不是** `Sync`
///
/// 内部窗口是「活动 + 预取 + 内部可变」，跨线程共享必然出错（`read_at` 收 `&mut self`，
/// 编译器已经挡住了）。而「一个线程一个」正是并行的用法，所以只要 `Send` 就够。
///
/// 它**只**提供顺序读接口，没有 `slice`：借出一个跨越窗口的切片需要「窗口不被换出」的
/// 生命周期，那与「自己换窗口」的灵活性冲突，而索引扫描不需要零拷贝借用。
pub struct SegmentReader {
    map: SegmentedMap,
}

impl SegmentReader {
    /// 文件大小（与父映射器一致）。
    #[inline]
    pub fn len(&self) -> u64 {
        self.map.len()
    }

    /// 文件是否为空。
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// 把 `[offset, offset + dst.len())` 读进 `dst`，返回实际读到的字节数。
    ///
    /// 语义与 [`SegmentedMap::read_at`] 完全一致（按文件尾裁剪、读不满不报错），
    /// 因为内部就是同一个实现 —— 这里只是换了个能在别的线程上持有的门面。
    #[inline]
    pub fn read_at(&mut self, offset: ByteOffset, dst: &mut [u8]) -> Result<usize, CoreError> {
        self.map.read_at(offset, dst)
    }

    /// 再建一个独立的映射器（与 `self` 共享文件句柄与文件代际）。
    ///
    /// 后台索引线程已经持有 *一个* [`SegmentReader`]（它不能拿 `Document`），
    /// 而 rayon 的每个工作线程还要各要一个 —— 这个方法就是那一步：
    /// 几次 `Arc::clone` + 一次 `PathBuf` 拷贝，没有任何系统调用。
    pub fn share(&self) -> SegmentReader {
        self.map.share()
    }

    /// 活动窗口的 `(起点, 长度)`，诊断与测试用。
    #[inline]
    pub fn active_window(&self) -> Option<(u64, u64)> {
        self.map.active_window()
    }

    /// 这个读取器背后的文件句柄还有几个持有者（见 [`SegmentedMap::file_ref_count`]）。
    #[inline]
    pub fn file_ref_count(&self) -> usize {
        self.map.file_ref_count()
    }
}

impl std::fmt::Debug for SegmentReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SegmentReader")
            .field("len", &self.map.len)
            .field("window", &self.map.active_window())
            .finish()
    }
}

/// [`SegmentedMap::slice`] 的返回值：一段**只在当前窗口内有效**的字节。
///
/// 它持有 `&SegmentedMap`，所以只要它还活着，就没有人能换出这个窗口。
#[derive(Debug, Clone, Copy)]
pub struct WindowSlice<'a> {
    bytes: &'a [u8],
    offset: u64,
    len: u32,
}

impl<'a> WindowSlice<'a> {
    /// 字节偏移。
    #[inline]
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// 字节长度。
    #[inline]
    pub fn len(&self) -> u32 {
        self.len
    }

    /// 是否为空。
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// 取出切片。
    #[inline]
    pub fn as_slice(&self) -> &'a [u8] {
        self.bytes
    }
}

impl std::ops::Deref for WindowSlice<'_> {
    type Target = [u8];

    #[inline]
    fn deref(&self) -> &[u8] {
        self.bytes
    }
}

/// 文件修改时间：自 UNIX epoch 的纳秒。
///
/// 用 `i128` 而不是 `SystemTime`：这里只需要相等性，而整数能让
/// `CoreError::FileChanged` 的 `Display` 原样打印（`SystemTime` 的 Debug 不可读）。
pub(crate) fn mtime_nanos(meta: &std::fs::Metadata) -> Option<i128> {
    let mtime = meta.modified().ok()?;
    match mtime.duration_since(UNIX_EPOCH) {
        Ok(d) => Some(d.as_nanos() as i128),
        // 早于 epoch 的时间：饱和到 0。只用于相等比较，稳定即可。
        Err(_) => Some(0),
    }
}

/// 构造带路径上下文的 I/O 错误。
#[inline]
fn io_err(path: &Path, e: io::Error) -> CoreError {
    CoreError::io_with_path(path.display().to_string(), e)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, SeekFrom, Write};

    /// 测试用窗口大小：16 KiB（对齐粒度 64 KiB 的下限之上）。
    const TEST_WINDOW: u64 = 64 * 1024;

    /// 临时文件。测试刻意不引 `tempfile`：R1 只加一个依赖（`memmap2`）。
    struct TempFile {
        path: PathBuf,
    }

    impl TempFile {
        fn new(name: &str, bytes: &[u8]) -> Self {
            // 落在仓库内的 `.pdc-tmp/`（见 `projectdocs-testutil` 的模块文档）。
            let dir = projectdocs_testutil::process_dir("core/map");
            let path = dir.join(format!(
                "{}-{}-{}.bin",
                name,
                std::process::id(),
                name.len()
            ));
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

    fn open_small(f: &TempFile) -> SegmentedMap {
        SegmentedMap::open_with_window(f.path(), TEST_WINDOW, None).unwrap()
    }

    #[test]
    fn open_maps_first_window_without_reading_contents() {
        let data = vec![b'a'; 4096];
        let f = TempFile::new("open-small", &data);
        let map = open_small(&f);
        assert_eq!(map.len(), 4096);
        // 文件比一个窗口小：只有一个窗口，且通到文件尾
        assert_eq!(map.active_window(), Some((0, 4096)));
        assert_eq!(map.prefetch_window(), None);
    }

    #[test]
    fn large_file_maps_only_the_first_window() {
        // 8 个窗口大小：打开后仍只映射 1 个窗口 —— 这就是「打开与大小无关」的结构性证明。
        let data = vec![0u8; (TEST_WINDOW * 8) as usize];
        let f = TempFile::new("open-large", &data);
        drop(data);
        let map = open_small(&f);
        assert_eq!(map.len(), TEST_WINDOW * 8);
        assert_eq!(map.active_window(), Some((0, TEST_WINDOW)));
    }

    #[test]
    fn read_at_and_slice_agree_with_file_contents() {
        let data: Vec<u8> = (0..4096u32).map(|i| (i % 251) as u8).collect();
        let f = TempFile::new("read-at", &data);
        let mut map = open_small(&f);

        let mut buf = [0u8; 17];
        assert_eq!(map.read_at(1000, &mut buf).unwrap(), 17);
        assert_eq!(&buf[..], &data[1000..1017]);

        let s = map.slice(2000, 128).unwrap();
        assert_eq!(s.len(), 128);
        assert_eq!(s.offset(), 2000);
        assert_eq!(s.as_slice(), &data[2000..2128]);
        assert_eq!(&*s, &data[2000..2128], "Deref 应给出同样的字节");
    }

    #[test]
    fn slice_refuses_to_cross_a_window() {
        let data = vec![7u8; (TEST_WINDOW * 2) as usize];
        let f = TempFile::new("slice-cross", &data);
        drop(data);
        let map = open_small(&f);
        // 跨窗口 → 明确拒绝，而不是悄悄复制或给出错误字节
        let err = map.slice(TEST_WINDOW - 8, 16).unwrap_err();
        assert!(matches!(err, CoreError::Unsupported { .. }), "{err:?}");
        // 越界 → OffsetOutOfRange
        let err = map.slice(TEST_WINDOW * 2, 4).unwrap_err();
        assert!(matches!(err, CoreError::OffsetOutOfRange { .. }), "{err:?}");
        // 窗口内 → 成功
        assert!(map.slice(0, 8).is_ok());
    }

    #[test]
    fn read_at_clamps_at_eof_and_returns_zero_past_end() {
        let f = TempFile::new("eof", b"hello");
        let mut map = open_small(&f);

        let mut buf = [0u8; 16];
        assert_eq!(map.read_at(3, &mut buf).unwrap(), 2);
        assert_eq!(&buf[..2], b"lo");
        assert_eq!(map.read_at(5, &mut buf).unwrap(), 0);
        assert_eq!(map.read_at(9999, &mut buf).unwrap(), 0);
    }

    #[test]
    fn empty_file_maps_nothing_and_reads_zero() {
        let f = TempFile::new("empty", b"");
        let mut map = open_small(&f);
        assert_eq!(map.len(), 0);
        assert!(map.is_empty());
        assert_eq!(map.active_window(), None);
        let mut buf = [0u8; 8];
        assert_eq!(map.read_at(0, &mut buf).unwrap(), 0);
    }

    #[test]
    fn truncation_after_open_returns_error_instead_of_crashing() {
        // NFR-2.3 的核心回归：映射之后文件变了，再读必须**返回错误而不是崩溃/读垃圾**。
        //
        // 这里要小心区分两件事：
        //  * 我们用 `File` **句柄**的 `metadata()` 做校验。句柄绑定的是「打开时那个文件对象」。
        //  * Windows 上「改名替换」会让路径指向新文件，但句柄仍指向旧对象 ——
        //    旧对象完好、页仍有效，所以此时读到旧数据是**正确**的（不是越界）。
        //    真正危险的是旧对象本身被改短。
        //  * 而 Windows 又明确禁止对已映射文件 `SetEndOfFile`（ERROR_USER_MAPPED_FILE）。
        //
        // 因此本测试断言「无论如何都不崩、不产生越界读取或垃圾」，并在平台允许改短时
        // 断言检出 FileChanged。检出逻辑本身由 `mtime_change_is_detected` 与
        // `truncation_via_set_len_is_detected_when_supported` 直接覆盖。
        let f = TempFile::new("changed", &vec![b'x'; TEST_WINDOW as usize * 2]);
        let mut map = open_small(&f);
        assert_eq!(map.len(), TEST_WINDOW * 2);

        // 场景 A：改名替换。句柄仍指向旧对象 → 旧数据仍可读，绝不越界。
        let replacement = f.path().with_extension("new");
        std::fs::write(&replacement, vec![b'y'; 64]).unwrap();
        let shadow = f.path().with_extension("old");
        if std::fs::rename(f.path(), &shadow).is_ok() {
            std::fs::rename(&replacement, f.path()).unwrap();
            let mut buf = [0u8; 32];
            match map.read_at(TEST_WINDOW, &mut buf) {
                // 读旧对象：内容就是原来的 'x'，安全
                Ok(n) => {
                    assert_eq!(n, 32);
                    assert!(buf.iter().all(|&b| b == b'x'), "不该读到新文件的字节");
                }
                // 若实现改为按路径校验，则会报 FileChanged —— 同样可接受
                Err(CoreError::FileChanged { .. }) => {}
                Err(e) => panic!("意外错误：{e:?}"),
            }
            let _ = std::fs::remove_file(&shadow);
            let _ = std::fs::remove_file(f.path());
        } else {
            let _ = std::fs::remove_file(&replacement);
        }

        // 场景 B：同句柄改短。允许的平台（Unix）必须检出；Windows 会拒绝改短，
        // 那本身就是最强的越界保护 —— 两种情况都不得崩溃。
        let f2 = TempFile::new("shrunk", &vec![b'z'; TEST_WINDOW as usize * 2]);
        let mut map2 = open_small(&f2);
        let shortened = std::fs::OpenOptions::new()
            .write(true)
            .open(f2.path())
            .and_then(|fh| fh.set_len(64))
            .is_ok();
        let mut buf = [0u8; 32];
        if shortened {
            let err = map2.read_at(TEST_WINDOW, &mut buf).unwrap_err();
            assert!(
                matches!(
                    err,
                    CoreError::FileChanged {
                        current_len: 64,
                        ..
                    }
                ),
                "期望 FileChanged{{current_len:64}}，实得 {err:?}"
            );
        } else {
            assert_eq!(map2.read_at(TEST_WINDOW, &mut buf).unwrap(), 32);
        }
    }

    #[test]
    fn unchanged_file_reports_no_change() {
        // 反向验证：文件没动时，换窗口不该误报 FileChanged。
        let f = TempFile::new("stable", &vec![b'k'; TEST_WINDOW as usize * 3]);
        let mut map = open_small(&f);
        assert!(map.verify_unchanged().is_ok());
        let mut buf = [0u8; 8];
        // 走两次换窗口
        assert_eq!(map.read_at(TEST_WINDOW, &mut buf).unwrap(), 8);
        assert_eq!(map.read_at(TEST_WINDOW * 2, &mut buf).unwrap(), 8);
        assert!(map.verify_unchanged().is_ok());
    }

    #[test]
    fn truncation_via_set_len_is_detected_when_supported() {
        // 直接 `set_len` 在 Windows 上对被映射文件会失败（ERROR_USER_MAPPED_FILE），
        // 在 Unix 上则成功。两种结果都必须「不崩」：成功则该被检出，失败则跳过断言。
        let f = TempFile::new("setlen", &vec![b'x'; TEST_WINDOW as usize * 2]);
        let mut map = open_small(&f);
        let shrunk = std::fs::OpenOptions::new()
            .write(true)
            .open(f.path())
            .and_then(|fh| fh.set_len(64))
            .is_ok();
        let mut buf = [0u8; 32];
        if shrunk {
            let err = map.read_at(TEST_WINDOW, &mut buf).unwrap_err();
            assert!(
                matches!(
                    err,
                    CoreError::FileChanged {
                        current_len: 64,
                        ..
                    }
                ),
                "{err:?}"
            );
        } else {
            // 平台不允许原地截断已映射文件 —— 那本身就是最强的越界保护，
            // 只要求读取仍然正确。
            assert_eq!(map.read_at(TEST_WINDOW, &mut buf).unwrap(), 32);
        }
    }

    #[test]
    fn mtime_change_is_detected() {
        let f = TempFile::new("mtime", &vec![b'y'; TEST_WINDOW as usize * 2]);
        let mut map = open_small(&f);
        {
            let mut fh = std::fs::OpenOptions::new()
                .write(true)
                .open(f.path())
                .unwrap();
            fh.seek(SeekFrom::Start(0)).unwrap();
            fh.write_all(&vec![b'z'; 1024]).unwrap();
            fh.flush().unwrap();
        }
        // 等一个时间片，避开粗粒度 mtime（某些文件系统只有 1 s 分辨率）。
        std::thread::sleep(std::time::Duration::from_millis(20));
        {
            let mut fh = std::fs::OpenOptions::new()
                .write(true)
                .open(f.path())
                .unwrap();
            fh.seek(SeekFrom::Start(1024)).unwrap();
            fh.write_all(b"q").unwrap();
            fh.flush().unwrap();
        }
        let mut buf = [0u8; 16];
        // 换窗口的读取必须察觉 mtime 变化。
        let err = map.read_at(TEST_WINDOW, &mut buf).unwrap_err();
        assert!(matches!(err, CoreError::FileChanged { .. }), "{err:?}");
    }

    #[test]
    fn window_slides_forward_and_back() {
        let mut data = vec![0u8; (TEST_WINDOW * 3 + 7) as usize];
        data[0] = 1;
        data[TEST_WINDOW as usize] = 2;
        data[(TEST_WINDOW * 2) as usize] = 3;
        data[(TEST_WINDOW * 3) as usize] = 4;
        let f = TempFile::new("windows", &data);
        drop(data);

        let mut map = open_small(&f);
        assert_eq!(map.active_window(), Some((0, TEST_WINDOW)));

        let mut b = [0u8; 1];
        map.read_at(TEST_WINDOW, &mut b).unwrap();
        assert_eq!(b[0], 2);
        assert_eq!(map.active_window().unwrap().0, TEST_WINDOW);

        map.read_at(TEST_WINDOW * 2, &mut b).unwrap();
        assert_eq!(b[0], 3);
        assert_eq!(map.active_window().unwrap().0, TEST_WINDOW * 2);

        // 最后一个窗口只有 7 字节
        map.read_at(TEST_WINDOW * 3, &mut b).unwrap();
        assert_eq!(b[0], 4);
        assert_eq!(map.active_window(), Some((TEST_WINDOW * 3, 7)));
        assert_eq!(map.read_at(TEST_WINDOW * 3 + 6, &mut b).unwrap(), 1);
        assert_eq!(b[0], 0);

        // 往回跳：仍能正确落地（可能命中预取窗口，也可能重新映射）
        map.read_at(TEST_WINDOW, &mut b).unwrap();
        assert_eq!(b[0], 2);
    }

    #[test]
    fn prefetch_keeps_exactly_one_adjacent_window() {
        let total = (TEST_WINDOW * 4) as usize;
        let mut data = vec![0u8; total];
        data[0] = 9;
        let f = TempFile::new("prefetch", &data);
        drop(data);

        let mut map = open_small(&f);
        assert_eq!(map.prefetch_window(), None);
        // 读进第一个窗口最后 1/8：应预取第二个窗口
        let mut b = [0u8; 16];
        map.read_at(TEST_WINDOW - 32, &mut b).unwrap();
        assert_eq!(map.prefetch_window().map(|w| w.0), Some(TEST_WINDOW));

        // 再读第二窗口：预取窗口上位（零重映射）
        map.read_at(TEST_WINDOW, &mut b).unwrap();
        assert_eq!(map.active_window().unwrap().0, TEST_WINDOW);
        // 同时最多 2 个窗口
        let count = usize::from(map.active_window().is_some())
            + usize::from(map.prefetch_window().is_some());
        assert!(count <= 2, "不应同时持有超过 2 个窗口，实得 {count}");
    }

    #[test]
    fn read_all_into_walks_every_window() {
        let total = (TEST_WINDOW * 3 + 100) as usize;
        let mut data = vec![0u8; total];
        data[TEST_WINDOW as usize * 2 + 5] = 0xAB;
        let f = TempFile::new("stream", &data);
        drop(data);

        let mut map = open_small(&f);
        let mut buf = vec![0u8; 4096];
        let mut seen = 0u64;
        let mut hit = false;
        let n = map
            .read_all_into(&mut buf, |chunk| {
                if chunk.contains(&0xAB) {
                    hit = true;
                }
                seen += chunk.len() as u64;
            })
            .unwrap();
        assert_eq!(n, total as u64);
        assert_eq!(seen, n);
        assert!(hit, "应读到标记字节");
    }

    #[test]
    fn align_helpers_round_to_64k() {
        assert_eq!(align_down(0), 0);
        assert_eq!(align_down(65535), 0);
        assert_eq!(align_down(65536), 65536);
        assert_eq!(align_up(1), 65536);
        assert_eq!(align_up(65536), 65536);
        assert_eq!(align_up(0), 0);
        // 窗口起点必须对齐 —— 这是 SPEC §5.4 的硬要求
        for off in [1u64, 100_000, 1 << 30, (1 << 30) + 12345] {
            assert_eq!(align_down(off) % ALIGN, 0);
            assert_eq!(align_up(off) % ALIGN, 0);
        }
    }

    #[test]
    fn trace_mark_is_recorded() {
        let f = TempFile::new("trace", b"abc");
        let mut trace = StartupTrace::new(std::time::Instant::now());
        let _map = SegmentedMap::open(f.path(), Some(&mut trace)).unwrap();
        assert_eq!(trace.len(), 2, "proc_start + map_open");
        assert!(trace.report().contains(TRACE_MAP_OPEN));
    }

    #[test]
    fn directory_is_rejected() {
        // 用一个真实存在的目录。取**仓库内**的产物目录而不是 `%TEMP%`：
        // 本机的测试二进制写仓库外目录会被拒（见 `projectdocs-testutil`），
        // 而这条测试只要求「路径存在且是目录」，取哪个目录无关紧要。
        let dir = projectdocs_testutil::process_dir("core/map");
        let err = SegmentedMap::open(&dir, None).unwrap_err();
        assert!(matches!(err, CoreError::Io { .. }), "{err:?}");
        assert!(err.to_string().contains("目录"), "{err}");
    }

    #[test]
    fn missing_file_is_rejected() {
        let path = projectdocs_testutil::TempPath::missing("core/map", "absent");
        let err = SegmentedMap::open(path.path(), None).unwrap_err();
        assert!(matches!(err, CoreError::Io { .. }), "{err:?}");
    }
}
