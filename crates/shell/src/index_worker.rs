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
use std::sync::mpsc;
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
///
/// # 它是**每文档一个**，不是一个全局队列（批次 1.3 核实过的事实）
///
/// `init` 每遇到「侧车未命中」就 [`BackgroundIndex::spawn`] 一个**新线程**，
/// 序列号就是那次打开。所以「切标签时在跑的索引会怎样」这个问题的答案是：
/// **它照跑，且只属于它自己那个文件** —— 别的标签的 `poll_index` 看不见它，
/// 它的结果也只写回自己那个 `Buffer` 的 `opened.index`。
///
/// 代价是 N 个标签同时在建索引就是 N 个线程（每个线程内部再用 rayon 并行）。
/// 这在 1.3 是**可接受**的：打开路径的纪律是「一次开一个文件、开完立刻让出」，
/// 而用户不会在一秒里开十个 1 GiB 文件。真要收成队列，那是「打开策略」的改动，
/// 属于文件树/项目搜索那一批，不属于隔离性。
pub struct BackgroundIndex {
    build: Arc<IndexBuild>,
    done: Arc<AtomicBool>,
    slot: Arc<Mutex<Option<Result<LineIndex, String>>>>,
    elapsed_us: Arc<AtomicU64>,
    handle: Option<JoinHandle<()>>,
    /// **批次 1.3**：`release()` 真的走完了（cancel 之后 join 返回）。
    ///
    /// # 为什么需要一个独立标志，而不是「看 `handle` 还在不在」
    ///
    /// 因为 `handle` 在两条路径上都会消失：
    ///
    /// | 路径 | `handle` | 这个标志 |
    /// |---|---|---|
    /// | 没人调 `release`，`Buffer` 直接 drop | 被 `Drop` 取走 | **保持 `false`** |
    /// | `Documents::close` → `Buffer::release` → `release()` | 被取走 | **`true`** |
    ///
    /// 于是它是「关闭标签**主动**释放了它」唯一的可观测证据 —— 而这正是验收标准
    /// 「关闭标签释放索引」与「结构体被 drop 了」之间的区别。测试通过
    /// `app::release_probe` 读它。
    released: Arc<AtomicBool>,
    /// 首个启动目标的扫描闸门；`input_ready` 之后发送一次即释放。
    start: Option<mpsc::Sender<()>>,
}

impl BackgroundIndex {
    /// 在**新线程**上建索引，立即返回。
    ///
    /// `reader` 来自 [`Document::map_share`]：后台独占一个映射器，与 UI 线程互不干扰。
    pub fn spawn(doc: &Document) -> Self {
        Self::spawn_inner(doc, false)
    }

    /// 首个启动目标使用：保留任务与进度，但把扫描留到 `input_ready` 之后。
    pub fn spawn_paused(doc: &Document) -> Self {
        Self::spawn_inner(doc, true)
    }

    fn spawn_inner(doc: &Document, paused: bool) -> Self {
        let build_inner = IndexBuild::new();
        build_inner.set_total(doc.len());
        let build = Arc::new(build_inner);
        let done = Arc::new(AtomicBool::new(false));
        let slot: Arc<Mutex<Option<Result<LineIndex, String>>>> = Arc::new(Mutex::new(None));
        let elapsed_us = Arc::new(AtomicU64::new(0));
        let released = Arc::new(AtomicBool::new(false));
        let (start, start_rx) = if paused {
            let (tx, rx) = mpsc::channel();
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };

        let mut reader = doc.map_share();
        let b = Arc::clone(&build);
        let d = Arc::clone(&done);
        let s = Arc::clone(&slot);
        let e = Arc::clone(&elapsed_us);

        let started = std::time::Instant::now();
        let handle = std::thread::Builder::new()
            .name("pdc-index".into())
            .spawn(move || {
                // 只有启动目标会等待；释放端关闭通道也能让线程退出等待。
                if let Some(start) = start_rx {
                    let _ = start.recv();
                }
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
            released,
            start,
        }
    }

    /// 放行等待中的首次扫描；重复调用无副作用。
    pub fn resume(&mut self) {
        if let Some(start) = self.start.take() {
            let _ = start.send(());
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

    /// 取消标志是否已被置位（诊断/测试用）。
    ///
    /// 它回答的是「有人要求它停」而不是「它停了」—— 后者只有 `join` 返回能证明。
    /// 1.3 的关闭测试两者都要看：`is_attached() == false` 是「join 过了」，
    /// `is_cancelled() == true` 是「不是因为自然结束而放手」。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_cancelled(&self) -> bool {
        self.build.is_cancelled()
    }

    /// 取走结果。只应在 [`is_done`](Self::is_done) 为真时调用一次。
    pub fn take(&mut self) -> Option<Result<LineIndex, String>> {
        self.slot.lock().unwrap_or_else(|p| p.into_inner()).take()
    }

    /// **批次 1.3**：提前、**同步地**结束这个后台任务（取消 + `join`）。
    ///
    /// # 为什么这不能只靠 `Drop`
    ///
    /// `Drop` 里做的事完全一样 —— 但 `Drop` 的时机是「持有者被 drop 的那一刻」，
    /// 而关闭一个标签时我们希望「`close` 返回时线程就已经不在了」。两者之间的
    /// 差别是一个真实的用户场景：
    ///
    /// > 打开 1 GiB（后台要扫 300 ms）→ 200 ms 内觉得开错了 → `Ctrl+W`。
    ///
    /// 取消是**请求**（见 [`IndexBuild::cancel`] 的文档：正在跑的 4 MiB 步会走完），
    /// 所以 `join` 可能要等一个 4 MiB 步（毫秒级），而不是 300 ms —— 这正是
    /// 「先 cancel 再 join」的顺序不能反的原因。
    ///
    /// # 为什么是幂等的
    ///
    /// `handle.take()` 把句柄取走，`Drop` 里那次 `take` 就得到 `None`。于是
    /// 「`close` 里先 release、之后 `Buffer` drop 时再走一次 `Drop`」这条正常
    /// 路径不会 join 两次（第二次 join 会立刻返回，但让 `Drop` 依赖这一点是
    /// 刻意不做的：那种依赖在将来把 `handle` 换成别的类型时会静默失效）。
    pub fn release(&mut self) {
        // 先置取消标志，再 join：反过来的话线程会在 join 期间继续扫完当前区间。
        self.build.cancel();
        self.resume();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        // 走到这里 = 「主动释放」这条路真的走完了。**注意 `Drop` 走的是
        // [`Self::release_on_drop`]**，不会置这个标志 —— 那个差别正是本条测试的
        // 全部意义（见字段文档与 `documents` 的关闭测试）。
        self.released.store(true, Ordering::Release);
    }

    /// `Drop` 里那一次：与 [`release`](Self::release) 同一套动作，但**不置**
    /// `released`。
    ///
    /// 为什么要把两者分开：若 `Drop` 也置标志，「关闭标签主动释放」与
    /// 「结构体被 drop 了」就不可区分了 —— 而 PLAN §3 第 3 项的验收标准恰好是
    /// 前者的可观测形式。造红实验里这一点被实测过：让 `Drop` 也置标志时，
    /// 删掉 `Documents::close` 的 `release()` 那一行，测试**照样绿**。
    fn release_on_drop(&mut self) {
        self.build.cancel();
        self.resume();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }

    /// [`release`](Self::release) 是否已经走完（`cancel` + `join` 都做了）。
    ///
    /// 1.3 的关闭测试用它区分「主动释放」与「线程自然跑完」—— 见字段文档。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_released(&self) -> bool {
        self.released.load(Ordering::Acquire)
    }

    /// 同一个「已主动释放」标志的共享句柄（见 [`BackgroundIndex::is_released`]）。
    ///
    /// 存在的理由只有测试：关闭标签会 drop 掉持有者，能跨越那一刻观察状态的
    /// 只有 `Arc<AtomicBool>` 本身。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn release_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.released)
    }

    /// 后台线程是否还挂在这里（诊断/测试用）。
    ///
    /// 「还挂着」= `handle` 还没被取走。它**不**表示线程还在跑：线程可能已经
    /// 自然结束而句柄还没被 join。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_attached(&self) -> bool {
        self.handle.is_some()
    }
}

impl Drop for BackgroundIndex {
    fn drop(&mut self) {
        // 退出时先取消再 join：让 4 MiB 步立刻停手，不等整份文件扫完。
        //
        // 与 [`BackgroundIndex::release`] 是**同一套动作、不同的记账**：这条是
        // 「没人要了」的兜底，不置 `released`（理由见 `release_on_drop`）。
        // 正常路径（`Documents::close`）已经先调过 `release`，到这里 `handle`
        // 是 `None` —— 这次只是一次空操作。
        self.release_on_drop();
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
pub fn init(
    doc: &mut Document,
    enabled: bool,
    defer_to_input_ready: bool,
    trace: &mut StartupTrace,
) -> InitialIndex {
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
            InitialIndex::Background(if defer_to_input_ready {
                BackgroundIndex::spawn_paused(doc)
            } else {
                BackgroundIndex::spawn(doc)
            })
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

#[cfg(test)]
mod tests {
    use super::*;

    fn paused_document() -> (projectdocs_testutil::TempPath, Document) {
        let file = projectdocs_testutil::TempPath::with_name(
            "shell/index-worker",
            "paused-index",
            b"a\nb\nc\n",
        );
        let doc = Document::open(file.path()).unwrap();
        (file, doc)
    }

    #[test]
    fn a_paused_startup_index_only_scans_after_resume() {
        let (_file, doc) = paused_document();
        let mut background = BackgroundIndex::spawn_paused(&doc);
        assert!(!background.is_done());
        background.resume();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !background.is_done() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(background.is_done(), "放行之后索引必须完成");
        assert!(background.take().unwrap().is_ok());
    }

    #[test]
    fn releasing_a_paused_index_cancels_and_unblocks_the_thread() {
        let (_file, doc) = paused_document();
        let mut background = BackgroundIndex::spawn_paused(&doc);
        background.release();
        assert!(background.is_cancelled());
        assert!(background.is_released());
        assert!(background.is_done());
    }
}
