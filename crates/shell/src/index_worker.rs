//! 后台行索引：**不阻塞首帧**地把行数算出来（NFR-2.4 / SPEC §6.1 步骤 7–8）。
//!
//! # 为什么是 `std::thread` 而不是 async 运行时
//!
//! 这里只有一个后台任务、只跑一次、没有第二个任务与它竞争。一个 `async` 运行时要
//! 引依赖、要在启动路径上初始化 executor，换来的能力（并发多任务）本模块一点都用不上。
//! `std::thread::spawn` + rayon 的线程池已经是「一个后台线程 + 核数减一」的最优形状。
//!
//! # 打开路径的时序（这就是 NFR-2.4 的可执行形式）
//!
//! ```text
//! 主线程                                        后台线程
//! ───────────────────────────────────────────────────────────────
//! Document::open                                    （不读全文）
//! 读侧车（≤ 56 B + 锚点，+ 首 1 MiB 哈希）───┐
//!   ├─ 命中 → 立刻有行数，不启线程             │
//!   └─ 未命中 → spawn ─────────────────────────▶ IndexBuild::build_from_reader
//! 首屏布局 + 首帧绘制 + DwmFlush                │  （rayon 并行）
//! 消息循环 ◀─────────────────────────────────┘
//!        └── 索引完成 → SetWindowText + 只失效状态栏矩形
//! ```
//!
//! **打开路径上没有任何一次等待索引的地方**：`init` 返回时索引要么已经就绪
//! （侧车命中），要么正在别的线程上跑。这条纪律由
//! [`TRACE_INDEX_SIDECAR_HIT`] / [`TRACE_INDEX_BACKGROUND_START`] /
//! [`TRACE_INDEX_BACKGROUND_DONE`] 三个标记守护 —— 后两者都晚于
//! `first_frame_committed`。
//!
//! # 与 `Document` 的所有权关系
//!
//! 后台线程**不持有** `Document`（它是 UI 线程的、`&mut` 独占）。它拿的是
//! [`Document::map_share`] 出来的独立映射器 —— 共享文件句柄与文件代际、各自滑动窗口。
//! 因此后台扫描与 UI 线程换窗口互不干扰，也不会出现「同一份文档的两个版本」。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use projectdocs_core::indexfile;
use projectdocs_core::{Document, IndexBuild, LineIndex, LineNo, StartupTrace};

/// 启动追踪标记：侧车命中（索引在打开路径上就绪）。
pub const TRACE_INDEX_SIDECAR_HIT: &str = "index_sidecar_hit";
/// 启动追踪标记：侧车未命中，已把索引交给后台线程（**立即返回**）。
pub const TRACE_INDEX_BACKGROUND_START: &str = "index_background_start";
/// 启动追踪标记：后台索引完成（这个时间必然晚于 `first_frame_committed`）。
pub const TRACE_INDEX_BACKGROUND_DONE: &str = "index_background_done";

/// 索引在打开路径上的初始状态。
pub enum InitialIndex {
    /// 侧车命中：行数已知。
    Ready(LineIndex),
    /// 未命中（或侧车不可信）：后台正在建。
    Background(BackgroundIndex),
    /// `--no-index`：不建索引。
    Disabled,
}

/// 一个后台索引任务：既是进度来源，也是取消入口。
pub struct BackgroundIndex {
    build: Arc<IndexBuild>,
    done: Arc<AtomicBool>,
    slot: Arc<Mutex<Option<Result<LineIndex, String>>>>,
    elapsed_us: Arc<AtomicU64>,
    handle: Option<JoinHandle<()>>,
}

impl BackgroundIndex {
    /// 在**新线程**上建索引，立即返回。
    ///
    /// `reader` 来自 [`Document::map_share`]：后台独占一个映射器，与 UI 线程互不干扰。
    pub fn spawn(doc: &Document) -> Self {
        let build_inner = IndexBuild::new();
        build_inner.set_total(doc.len());
        let build = Arc::new(build_inner);
        let done = Arc::new(AtomicBool::new(false));
        let slot: Arc<Mutex<Option<Result<LineIndex, String>>>> = Arc::new(Mutex::new(None));
        let elapsed_us = Arc::new(AtomicU64::new(0));

        let mut reader = doc.map_share();
        let b = Arc::clone(&build);
        let d = Arc::clone(&done);
        let s = Arc::clone(&slot);
        let e = Arc::clone(&elapsed_us);

        let started = std::time::Instant::now();
        let handle = std::thread::Builder::new()
            .name("pdc-index".into())
            .spawn(move || {
                // 后台线程没有 `Document`，所以走 `build_from_reader` ——
                // 与 `IndexBuild::build` 是同一段扫描实现（共用 scan_all / finish）。
                // `IndexBuild::build_from_reader` 只收 `&self`（进度/取消都是原子的），
                // 所以这里可以直接用 `Arc` 里的那个实例。
                // `IndexBuild::build_from_reader` 只收 `&self`。为了让 `&self`
                // 与「随后的 `&mut reader`」同时成立，先把 `Arc` 解引用成 `&`。
                let build_ref: &IndexBuild = &b;
                let result = build_ref
                    .build_from_reader(&mut reader, None)
                    .map_err(|err| err.to_string());
                e.store(started.elapsed().as_micros() as u64, Ordering::Relaxed);
                *s.lock().unwrap_or_else(|p| p.into_inner()) = Some(result);
                d.store(true, Ordering::Release);
            })
            .unwrap_or_else(|_| {
                // 起线程失败（极罕见：资源耗尽）：立刻标记完成并给出错误，
                // 让 UI 退回「未知行数」而不是永远转圈。
                *slot.lock().unwrap_or_else(|p| p.into_inner()) =
                    Some(Err("无法创建后台索引线程".into()));
                done.store(true, Ordering::Release);
                std::thread::spawn(|| {})
            });

        Self {
            build,
            done,
            slot,
            elapsed_us,
            handle: Some(handle),
        }
    }

    /// 是否已完成（成功、失败或取消）。
    pub fn is_done(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }

    /// 进度百分比（0–100）。状态栏用它画 `≈ 行数计算中 32%`。
    pub fn percent(&self) -> u32 {
        self.build.percent()
    }

    /// 已完成的耗时（µs）；未完成时为 0。
    pub fn elapsed_us(&self) -> u64 {
        self.elapsed_us.load(Ordering::Relaxed)
    }

    /// 取走结果。只应在 [`is_done`](Self::is_done) 为真时调用一次。
    pub fn take(&mut self) -> Option<Result<LineIndex, String>> {
        self.slot.lock().unwrap_or_else(|p| p.into_inner()).take()
    }
}

impl Drop for BackgroundIndex {
    fn drop(&mut self) {
        // 退出时先取消再 join：让 4 MiB 步立刻停手，不等整份文件扫完。
        self.build.cancel();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl std::fmt::Debug for BackgroundIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BackgroundIndex")
            .field("done", &self.is_done())
            .field("percent", &self.percent())
            .finish()
    }
}

/// 编辑器启动时初始化行索引（打开路径上调用，**必须立即返回**）。
///
/// 顺序按 SPEC §6.1 步骤 2：
///
/// 1. 读侧车（`.pdindex`），三项信任条件（len + mtime + 首 1 MiB 哈希）；
/// 2. 命中 → 直接用，**不启后台线程**；
/// 3. 未命中（含侧车不存在/损坏/不可信）→ 后台建索引。
///
/// `enabled == false`（`--no-index`）时两步都不做。
pub fn init(doc: &mut Document, enabled: bool, trace: &mut StartupTrace) -> InitialIndex {
    if !enabled {
        return InitialIndex::Disabled;
    }
    // ── 步骤 2：读侧车 ────────────────────────────────────────────────
    // 它最多读「56 字节头 + 锚点数组 + 首 1 MiB」—— 打开路径的读取上限没变。
    // 先取路径（`&Path` 借用 `doc`），再取映射器（可变借用）—— 两者不能同时活着。
    let path = doc.path().to_path_buf();
    let hit = indexfile::load(&path, doc.map_mut())
        .ok()
        .filter(|l| l.trust.is_trusted())
        .and_then(|l| l.index);
    match hit {
        Some(idx) => {
            trace.mark(TRACE_INDEX_SIDECAR_HIT);
            InitialIndex::Ready(idx)
        }
        None => {
            // 侧车不存在 / 损坏 / 某一项不匹配 —— **静默重建**，不打扰用户。
            trace.mark(TRACE_INDEX_BACKGROUND_START);
            InitialIndex::Background(BackgroundIndex::spawn(doc))
        }
    }
}

/// 把索引写回侧车（首帧之后才调用；写失败不影响编辑，NFR-2.5）。
///
/// 返回 `true` 表示真的写出了文件。
pub fn persist(doc: &mut Document, idx: &LineIndex) -> bool {
    let Some(hash) = indexfile::first_mib_hash(doc.map_mut()).ok() else {
        return false;
    };
    // `IndexBuild::build` 会把 `mtime` 记进索引；后台路径没有 `Document`，
    // 所以这里用 `Document` 的 mtime 补一次（侧车信任条件之一必须准确）。
    let idx = LineIndex::from_anchors(
        idx.anchors().to_vec(),
        idx.is_complete(),
        idx.file_len(),
        doc.map().mtime_nanos(),
    );
    indexfile::save(doc.path(), &idx, hash).unwrap_or(false)
}

/// 行号显示：精确 `n`，估算 `≈ n`（SPEC §5.2），未知 `?`。
pub fn format_lines(total: Option<LineNo>, approx: Option<LineNo>) -> String {
    match (total, approx) {
        (Some(n), _) => grouped(n),
        (None, Some(a)) => format!("≈ {}", grouped(a)),
        (None, None) => "?".to_string(),
    }
}

/// **R5**：行号的十进制分组（`8,947,849`）。
///
/// 与字节数用**同一套**分组规则：状态栏里同时出现「1,073,741,824 字节」与
/// 「8,947,849 行」时，两串数字的可读性必须一致 —— 否则读者会以为行数是另一个量纲。
/// 仍然手写而不用 `{:,}`：后者依赖 locale，而状态栏必须是确定格式（截图比对靠它）。
pub fn grouped(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    let n = digits.len();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (n - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}
/// 状态栏里「索引进行中」那一段。
pub fn progress_text(percent: u32) -> String {
    format!("≈ 行数计算中 {percent}%")
}

/// 微秒 → 人读的毫秒（`0.3 ms` / `12 ms` / `1.24 s`）。
///
/// 保存的**等长档**常在几十微秒量级（写几个字节），用「0 ms」报会让人以为没做事；
/// 而**全量档**在 1 GiB 上是秒级。一个函数覆盖三个量级，比每种情形各写一套格式化稳。
pub fn human_ms(us: u64) -> String {
    if us >= 1_000_000 {
        format!("{:.2} s", us as f64 / 1_000_000.0)
    } else if us >= 10_000 {
        format!("{} ms", us / 1000)
    } else {
        format!("{:.1} ms", us as f64 / 1000.0)
    }
}
