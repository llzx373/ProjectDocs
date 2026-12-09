//! 只读原文件的**有界位置读取**（逻辑滑动窗口）。
//!
//! 窗口表仍记录 1 GiB 对齐区间，保留查询、游标与并行索引的既有接口；但文件字节
//! 不再通过 `mmap` 访问。每次读取只写进调用方提供的缓冲区，首屏借用则只缓存请求的
//! 那一小段。打开仍然只做元信息检查与逻辑窗口登记，不读文件内容。
//!
//! # C15：为什么不能继续用内存映射
//!
//! `(len, mtime)` 预检与实际内存访问之间无法消除竞态：外部程序可以在预检后截断文件，
//! 随后对旧映射页的访问在 Windows 上是访问违例，而不是可恢复的 I/O 错误。现在改为
//! 文件句柄上的位置读取，操作系统把截断表达为短读或错误；读取后再次核对文件身份、
//! 长度与 mtime，任何代际变化都返回 [`CoreError::FileChanged`]，不交付这次缓冲区。
//!
//! 位置读取不依赖文件路径，因此原子替换期间，旧任务仍只能看到旧文件对象；重载会在
//! 打开新代际之前取消并等待旧索引。性能影响由 C20–C24 测量，不用降低安全标准换指标。

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use crate::error::CoreError;
use crate::ids::ByteOffset;
use crate::trace::StartupTrace;

/// 启动追踪标记：逻辑读取窗口已建立（名称保留给既有报告解析器）。
pub const TRACE_MAP_OPEN: &str = "map_open";

/// 默认窗口大小：1 GiB（理由见模块文档，SPEC §5.4）。
pub const WINDOW_SIZE: u64 = 1 << 30;

/// 窗口起点对齐粒度：64 KiB（SPEC §5.4，系统分配粒度）。
pub const ALIGN: u64 = 64 * 1024;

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

/// 一个已登记的逻辑读取窗口。
#[derive(Debug)]
struct Window {
    /// 窗口在文件中的起始偏移（总是 [`ALIGN`] 对齐）。
    start: u64,
    /// 窗口长度；等于 `min(window_size, file_len - start)`。
    len: u64,
    /// 窗口是否一直通到文件末尾。
    ///
    /// 这一位解决一个问题：文件恰好是窗口大小整数倍时，最后一个窗口已经完整表示了
    /// 文件尾，再登记一个空窗口没有意义。
    at_end: bool,
    /// 仅给 `slice` 的借用返回值使用；普通读取直接写调用方缓冲区，不留全文副本。
    bytes: Vec<u8>,
}

impl Window {
    /// 窗口是否覆盖 `[offset, end)`。
    #[inline]
    fn covers(&self, offset: u64, end: u64) -> bool {
        offset >= self.start && end <= self.start + self.len
    }

    /// 从 `offset` 起本窗口能连续给出多少字节。
    ///
    /// 通到文件尾的窗口不限长：调用方不必为末端 1 字节再切换一次逻辑窗口。
    #[inline]
    fn room(&self, offset: u64) -> u64 {
        if self.at_end {
            u64::MAX
        } else {
            (self.start + self.len).saturating_sub(offset)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileIdentity(Option<(u64, u64)>);

pub fn file_identity(file: &File) -> Option<(u64, u64)> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        let ok = unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) };
        return ok.is_ok().then(|| {
            (
                u64::from(info.dwVolumeSerialNumber),
                (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
            )
        });
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        return file.metadata().ok().map(|meta| (meta.dev(), meta.ino()));
    }
    #[cfg(not(any(windows, unix)))]
    None
}

/// 只读原文件的位置读取器。
///
/// 逻辑窗口至多保留活动与预取两项；它们只描述偏移，不持有可因截断而失效的内存页。
pub struct SegmentedMap {
    /// 同一文件对象由并行读取器共享，保证它们不会跨路径替换混入新代际。
    file: Arc<File>,
    path: PathBuf,
    len: u64,
    mtime: Option<i128>,
    identity: FileIdentity,
    /// 窗口大小。生产值恒为 [`WINDOW_SIZE`]；单测用小窗口覆盖区间切换。
    window_size: u64,
    active: Option<Window>,
    prefetch: Option<Window>,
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
    /// 打开文件并登记第一个逻辑窗口。**不读取文件内容**。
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
        // 1. 打开一次，并从同一个句柄取大小、修改时间与身份。O(1)，与文件大小无关。
        // 不再先按路径 stat 一次：那既重复 IO，也留下 stat 与 open 之间替换文件的窗口。
        let file = match File::open(path) {
            Ok(file) => file,
            Err(_) if path.is_dir() => {
                return Err(CoreError::io_with_path(
                    path.display().to_string(),
                    io::Error::other("目标是目录，不是文件"),
                ));
            }
            Err(error) => return Err(io_err(path, error)),
        };
        let meta = file.metadata().map_err(|e| io_err(path, e))?;
        if meta.is_dir() {
            return Err(CoreError::io_with_path(
                path.display().to_string(),
                io::Error::other("目标是目录，不是文件"),
            ));
        }
        let len = meta.len();
        let mtime = mtime_nanos(&meta);
        let identity = FileIdentity(file_identity(&file));

        let mut map = Self {
            file: Arc::new(file),
            path: path.to_path_buf(),
            len,
            mtime,
            identity,
            window_size: window_size.max(ALIGN),
            active: None,
            prefetch: None,
        };
        // 2. 登记窗口 0。它不读内容，所以窗口大小不影响打开耗时。
        if len > 0 {
            map.active = Some(map.make_window(0)?);
        }
        if let Some(t) = trace {
            t.mark(TRACE_MAP_OPEN);
        }
        Ok(map)
    }

    /// 文件大小（打开文件句柄时的值）。
    #[inline]
    pub fn len(&self) -> u64 {
        self.len
    }

    /// 文件是否为空。
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// 文件路径（打开时的原样）。
    #[inline]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 活动窗口的 `(起点, 长度)`，诊断与测试用。
    pub fn active_window(&self) -> Option<(u64, u64)> {
        self.active.as_ref().map(|w| (w.start, w.len))
    }

    /// 这个读取器背后的文件句柄还有几个持有者（`Arc::strong_count`）。
    ///
    /// 索引扫描期间它包含 UI、后台基准 reader 与 rayon 工作线程；扫描结束必须回落。
    /// 「关闭标签之后仍持有文件句柄」因此是一条可执行断言，而不是靠 RSS 猜测。
    ///
    /// 调用方是 `Document::file_ref_count`，再往上是 shell 的关闭/隔离测试。
    #[inline]
    pub fn file_ref_count(&self) -> usize {
        Arc::strong_count(&self.file)
    }

    /// 打开文件句柄时记录的修改时间（纳秒，自 UNIX epoch）。
    ///
    /// 与长度、文件身份共同标记代际；侧车仍按 `(大小, 修改时间, 首 1 MiB 哈希)` 校验。
    #[inline]
    pub fn mtime_nanos(&self) -> Option<i128> {
        self.mtime
    }

    /// 建一个**与 `self` 共享同一个文件句柄与文件代际**的只读位置读取器。
    ///
    /// # 为什么并行索引需要它
    ///
    /// 一个 `SegmentedMap` 是「一个活动窗口 + 一个预取窗口 + 内部可变状态」，
    /// 天生不是给多线程同时读的。但索引扫描的并行单位是「一个 64 MiB 的 L1 区间」——
    /// 每个线程会从**完全不同的偏移**开始读，如果共用同一个读取器，
    /// 换窗口的 `&mut` 会互相把对方的窗口换掉（既错又慢）。
    ///
    /// 所以每个线程拿一个**自己的**读取器，但：
    ///
    /// - 共享同一个 `File`（`Arc`）：Windows 上重复 `CreateFile` 会拿到不同的文件对象，
    ///   文件在两次打开之间被替换时会出现「同一份文档的两个版本」；共享句柄杜绝这一点。
    /// - 共享 `len` / `mtime`：即共享**文件代际**。任一线程察觉到变化，
    ///   返回的都是同一个 [`CoreError::FileChanged`]，不会有一半区块读到新内容。
    ///
    /// 返回的读取器**还没有登记窗口**（`active == None`），第一次
    /// [`SegmentReader::read_at`] 才登记 —— 因此这个调用本身的成本是几次 `Arc::clone`。
    pub fn share(&self) -> SegmentReader {
        SegmentReader {
            map: Self {
                file: Arc::clone(&self.file),
                path: self.path.clone(),
                len: self.len,
                mtime: self.mtime,
                identity: self.identity,
                window_size: self.window_size,
                active: None,
                prefetch: None,
            },
        }
    }

    /// 预取窗口的 `(起点, 长度)`，诊断与测试用。
    pub fn prefetch_window(&self) -> Option<(u64, u64)> {
        self.prefetch.as_ref().map(|w| (w.start, w.len))
    }

    /// 把 `[offset, offset + dst.len())` 读进 `dst`，返回实际读到的字节数。
    ///
    /// 返回 0 表示 `offset` 已在文件尾之后；正常读取返回 `min(dst.len(), len-offset)`。
    /// 若外部截断造成短读，或读取后的身份/长度/mtime 已变，返回错误而不是交付半份数据。
    pub fn read_at(&mut self, offset: ByteOffset, dst: &mut [u8]) -> Result<usize, CoreError> {
        let mut done = 0usize;
        while done < dst.len() {
            let pos = offset + done as u64;
            let take = self.ensure(pos, dst.len() - done)?;
            if take == 0 {
                break;
            }
            let take = take as usize;
            let target = &mut dst[done..done + take];
            let read =
                positional_read(&self.file, pos, target).map_err(|e| io_err(&self.path, e))?;
            self.verify_unchanged()?;
            if read != take {
                return Err(io_err(
                    &self.path,
                    io::Error::new(io::ErrorKind::UnexpectedEof, "文件在读取期间变短"),
                ));
            }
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

    /// 把 `[offset, offset + len)` 有界读入当前窗口的小缓存，再借给调用方。
    ///
    /// 返回值 [`WindowSlice`] 持有本读取器的借用，因此只要它还活着就没有人能换出窗口 ——
    /// 「借用期间窗口不被换出」由借用检查器保证，而不是写在文档里的一句嘱咐。
    ///
    /// 请求跨出**当前**窗口时返回 [`CoreError::unsupported`]：跨窗口要么复制，
    /// 要么等于重做一遍分段——两者都不属于借用语义。跨窗口请用 [`SegmentedMap::read_at`]，
    /// 各窗口的每一段分别 `slice` 也行（`Read::read` 的 `Hint` 就是这么用的）。
    pub fn slice(&mut self, offset: ByteOffset, len: u32) -> Result<WindowSlice<'_>, CoreError> {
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
        if !self
            .active
            .as_ref()
            .is_some_and(|window| window.covers(offset, end))
        {
            return Err(CoreError::unsupported(
                "slice 跨出当前读取窗口；请改用 SegmentedMap::read_at",
            ));
        }
        self.verify_unchanged()?;
        let window = self.active.as_mut().expect("上面已经检查活动窗口");
        window.bytes.resize(len as usize, 0);
        let read = positional_read(&self.file, offset, &mut window.bytes)
            .map_err(|e| io_err(&self.path, e))?;
        self.verify_unchanged()?;
        if read != len as usize {
            return Err(io_err(
                &self.path,
                io::Error::new(io::ErrorKind::UnexpectedEof, "文件在读取期间变短"),
            ));
        }
        let window = self.active.as_ref().expect("活动窗口仍在");
        Ok(WindowSlice {
            bytes: &window.bytes,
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

    /// 读取落在活动窗口最后 1/8 时，提前登记相邻逻辑窗口；不预读内容。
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
        // 这里只核对代际；失败留给下一次实际读取报告，不提前交付错误。
        if let Ok(next) = self.make_window(next_start) {
            self.prefetch = Some(next);
        }
    }

    /// 每次实际 I/O 前后都直接问文件句柄，不缓存一个可能跨过截断时刻的旧结论。
    pub(crate) fn verify_unchanged(&self) -> Result<(), CoreError> {
        let meta = self.file.metadata().map_err(|e| io_err(&self.path, e))?;
        let len = meta.len();
        let mtime = mtime_nanos(&meta);
        if len == self.len
            && mtime == self.mtime
            && FileIdentity(file_identity(&self.file)) == self.identity
        {
            return Ok(());
        }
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
        self.verify_unchanged()?;
        Ok(Window {
            start,
            len,
            at_end,
            bytes: Vec::new(),
        })
    }
}

/// 一个**独立**的只读读取器，与创建它的 [`SegmentedMap`] 共享文件句柄与文件代际。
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
    /// 文件大小（与父读取器一致）。
    #[inline]
    pub fn len(&self) -> u64 {
        self.map.len()
    }

    /// 文件是否为空。
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub(crate) fn mtime_nanos(&self) -> Option<i128> {
        self.map.mtime_nanos()
    }

    /// 把 `[offset, offset + dst.len())` 读进 `dst`，返回实际读到的字节数。
    ///
    /// 语义与 [`SegmentedMap::read_at`] 完全一致（按文件尾裁剪、读不满不报错），
    /// 因为内部就是同一个实现 —— 这里只是换了个能在别的线程上持有的门面。
    #[inline]
    pub fn read_at(&mut self, offset: ByteOffset, dst: &mut [u8]) -> Result<usize, CoreError> {
        self.map.read_at(offset, dst)
    }

    pub(crate) fn verify_unchanged(&self) -> Result<(), CoreError> {
        self.map.verify_unchanged()
    }

    /// 再建一个独立的读取器（与 `self` 共享文件句柄与文件代际）。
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

fn positional_read(file: &File, offset: u64, dst: &mut [u8]) -> io::Result<usize> {
    let mut done = 0usize;
    while done < dst.len() {
        let at = offset + done as u64;
        #[cfg(windows)]
        let result = std::os::windows::fs::FileExt::seek_read(file, &mut dst[done..], at);
        #[cfg(unix)]
        let result = std::os::unix::fs::FileExt::read_at(file, &mut dst[done..], at);
        #[cfg(not(any(windows, unix)))]
        let result = {
            use std::io::{Read, Seek, SeekFrom};
            file.try_clone()
                .and_then(|mut cloned| cloned.seek(SeekFrom::Start(at)).map(|_| cloned))
                .and_then(|mut cloned| cloned.read(&mut dst[done..]))
        };
        let read = result?;
        if read == 0 {
            break;
        }
        done += read;
    }
    Ok(done)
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

    /// 临时文件。测试刻意不引 `tempfile`，沿用仓库内的测试目录。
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
        let mut map = open_small(&f);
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
        // NFR-2.3：位置读取不持有失效页；改名替换仍绑定旧文件对象，原地改短则返回错误。
        // 句柄元信息、文件身份与读取后复核共同阻止把不同代际当成一份完整内容。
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
            let n = map.read_at(TEST_WINDOW, &mut buf).unwrap();
            assert_eq!(n, 32);
            assert!(buf.iter().all(|&b| b == b'x'), "不该读到新文件的字节");
            let _ = std::fs::remove_file(&shadow);
            let _ = std::fs::remove_file(f.path());
        } else {
            let _ = std::fs::remove_file(&replacement);
        }

        // 场景 B：没有 mmap 后，Windows 也允许外部截断；读取必须给出代际错误。
        let f2 = TempFile::new("shrunk", &vec![b'z'; TEST_WINDOW as usize * 2]);
        let mut map2 = open_small(&f2);
        std::fs::OpenOptions::new()
            .write(true)
            .open(f2.path())
            .unwrap()
            .set_len(64)
            .unwrap();
        let mut buf = [0u8; 32];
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
    }

    #[test]
    fn concurrent_truncate_and_rewrite_never_exposes_an_invalid_read() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Barrier};

        let original = vec![b'a'; TEST_WINDOW as usize * 2];
        let file = TempFile::new("concurrent-rewrite", &original);
        let mut map = open_small(&file);
        let path = file.path().to_path_buf();
        let start = Arc::new(Barrier::new(2));
        let stop = Arc::new(AtomicBool::new(false));
        let writer = {
            let start = Arc::clone(&start);
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                let mut output = std::fs::OpenOptions::new().write(true).open(path).unwrap();
                start.wait();
                while !stop.load(Ordering::Acquire) {
                    output.set_len(0).unwrap();
                    output.seek(SeekFrom::Start(0)).unwrap();
                    output.write_all(&vec![b'b'; TEST_WINDOW as usize]).unwrap();
                    output.flush().unwrap();
                    std::thread::yield_now();
                }
            })
        };
        let mut buffer = vec![0u8; 8192];
        let mut changed = 0usize;
        let mut unexpected = None;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        start.wait();
        for round in 0.. {
            let offset = (round * 7919) % original.len() as u64;
            match map.read_at(offset, &mut buffer) {
                Ok(n) => assert!(n <= buffer.len()),
                Err(CoreError::FileChanged { .. }) => changed += 1,
                Err(error) => {
                    unexpected = Some(error);
                    break;
                }
            }
            if changed > 0 || std::time::Instant::now() >= deadline {
                break;
            }
            std::thread::yield_now();
        }
        stop.store(true, Ordering::Release);
        writer.join().unwrap();
        if let Some(error) = unexpected {
            panic!("并发截断只能给代际错误，实得 {error:?}");
        }
        assert!(changed > 0, "故障注入必须实际碰到至少一次代际变化");
    }

    #[test]
    fn repeated_replace_delete_and_recreate_keep_the_old_reader_bounded() {
        let file = TempFile::new("replace-delete-recreate", &vec![b'a'; TEST_WINDOW as usize]);
        let mut map = open_small(&file);
        let replacement = file.path().with_extension("replacement");
        let old = file.path().with_extension("old");
        let mut byte = [0u8; 1];
        for round in 0..50u8 {
            std::fs::write(&replacement, vec![round; 512]).unwrap();
            std::fs::rename(file.path(), &old).unwrap();
            std::fs::rename(&replacement, file.path()).unwrap();
            assert_eq!(map.read_at(100, &mut byte).unwrap(), 1);
            assert_eq!(byte[0], b'a', "路径替换不能把新字节混入旧任务");
            std::fs::remove_file(file.path()).unwrap();
            assert_eq!(map.read_at(100, &mut byte).unwrap(), 1);
            std::fs::write(file.path(), vec![round; 512]).unwrap();
            std::fs::remove_file(&old).unwrap();
        }
    }

    #[test]
    fn a_changed_file_cannot_produce_a_complete_index() {
        let file = TempFile::new("index-generation", b"a\nb\nc\nd\n");
        let mut map = open_small(&file);
        let mut reader = map.share();
        std::fs::OpenOptions::new()
            .write(true)
            .open(file.path())
            .unwrap()
            .set_len(2)
            .unwrap();
        let error = crate::index::IndexBuild::new()
            .build_from_reader(&mut reader, None)
            .unwrap_err();
        assert!(matches!(error, CoreError::FileChanged { .. }), "{error:?}");
        let mut one = [0u8; 1];
        assert!(matches!(
            map.read_at(0, &mut one),
            Err(CoreError::FileChanged { .. })
        ));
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
        // 真实 `set_len` 截断，不使用模拟元信息；Windows 与 Unix 都必须检出。
        let f = TempFile::new("setlen", &vec![b'x'; TEST_WINDOW as usize * 2]);
        let mut map = open_small(&f);
        std::fs::OpenOptions::new()
            .write(true)
            .open(f.path())
            .unwrap()
            .set_len(64)
            .unwrap();
        let mut buf = [0u8; 32];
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
