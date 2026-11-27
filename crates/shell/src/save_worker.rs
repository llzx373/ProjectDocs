//! 后台保存：**不阻塞消息循环**地把文档写回磁盘（P5 / FR-2.7 / NFR-2.4）。
//!
//! # 为什么必须是后台线程（这个取舍要写清楚）
//!
//! 全量重写 1 GiB 文档要 0.5–2 秒（实测见 `benches/save`）。在消息循环里同步做它，
//! 窗口会连续几百毫秒不处理 `WM_PAINT` —— 用户看到的是「窗口无响应」（标题栏变白、
//! 鼠标转圈），Windows 甚至可能弹「此程序未响应」。
//!
//! 三个候选方案与取舍：
//!
//! | 方案 | 代价 | 结论 |
//! |---|---|---|
//! | 主线程同步保存 | 窗口卡死 0.5–2 s，且期间**无法取消**（主线程没在跑消息循环） | ❌ 直接违反 NFR-2.4 |
//! | 分块保存 + 在消息间隙推进一步 | 每次推进 ≤ 4 MiB（约 1 ms），窗口不平；但**取消与进度都在主线程的时序里**，而 `Document` 的 `&mut` 被「推进」占着 —— 用户按 Esc 只能在下一次间隙被看到；更麻烦的是 `read_range` 要 `&mut Document`，主线程必须暂停一切编辑，等价于「编辑也不能做」 | ❌ 复杂度高、收益不明确 |
//! | **后台线程 + `Arc<Mutex<..>>` 状态**（本模块） | 要一个 `Arc<Mutex<SaveReport>>` + 一个 `AtomicBool`；文档的字节要在别的线程上读 | ✅ |
//!
//! # 后台线程怎么读文档（这条是 P5 的核心设计）
//!
//! `Document` 是主线程独占的（`&mut`），**不能**跨线程共享 —— 也不该共享：
//! 后台保存期间用户还能继续编辑（P5 不做「保存时锁定编辑」，见下）。
//!
//! 所以保存线程拿的不是 `Document`，而是[`SaveSnapshot`]：一次 `plan()` 算出来的
//! **片段序列快照** + 两条**独立的只读读取通道**：
//!
//! | 来源 | 通道 | 为什么能独立 |
//! |---|---|---|
//! | `Original` | `SegmentReader`（`SegmentedMap::share`） | 共享文件句柄与代际、各自滑动窗口（R4 的并行索引就是这么干的） |
//! | `Add` | `Arc<Vec<u8>>`（修改缓冲的快照） | 保存期间用户继续输入只会**追加**到 `AddBuffer`；已追加的内容永不变（`AddBuffer` 的契约），所以拷一份就是不可变快照 |
//!
//! 快照的代价是「拷一份修改缓冲」，而它的大小 = 自上次保存以来输入的字节数
//! （不是文件大小）。等长档（改几个字）时它是几个字节。
//!
//! # 保存期间用户继续编辑会怎样（明确的语义）
//!
//! 保存写的是**快照那一刻的内容**。保存成功后主线程调 `Document::adopt_saved_file`，
//! 它会把文档重置成「单片段指向新文件」—— **于是保存期间输入的那些字会消失**。
//!
//! 所以本模块在开始保存时**记下撤销栈位置**（`saved_cursor` 的口径），保存成功后
//! 由 [`SaveJob::take_finished`] 交给上层判断：
//!
//! - 期间**没有**编辑 → 正常收口（`adopt_saved_file`）；
//! - 期间**有**编辑 → **不收口**，只把「文件已经写成快照内容」这件事报上去，
//!   文档保持 dirty，用户看到的仍然是「有未保存改动」（他保存之后的那些字）。
//!
//! 这比「锁住编辑」友好（用户不必等），也比「静默丢字」正确。代价是：那种情形下
//! 磁盘上的内容比屏幕上的旧 —— 而那正是「脏标记」的语义。
//!
//! # 取消
//!
//! [`SaveJob::cancel`] 只置一个 `AtomicBool`。保存线程在**每一段之前**检查它
//! （4 MiB 一段），命中就删临时文件、报 `Cancelled`。目标文件一个字节都没动过
//! （全量档）或只改了已写的那几段（等长档，见 `core::save` 的模块文档）。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use projectdocs_core::save::{self, SaveError, SaveOptions, SaveReport, SaveStrategy};
use projectdocs_core::{Document, SaveOutcome, SegmentReader};

use crate::index_worker;

/// 保存线程的最终产物。
pub type SaveResult = Result<SaveOutcome, SaveError>;

/// 后台保存任务。**既是进度来源，也是取消入口**（与 `BackgroundIndex` 同一个形状）。
pub struct SaveJob {
    /// 取消标志（`core::save` 每一段检查一次）。
    cancel: Arc<AtomicBool>,
    /// 进度（保存线程写、主线程读）。
    progress: Arc<Mutex<SaveReport>>,
    /// 保存开始时文档的撤销栈位置 —— 用来判断「保存期间用户有没有继续编辑」。
    start_cursor: usize,
    /// 起点时刻（算耗时的兜底：`SaveOutcome` 里已经有 `elapsed_us`，这里只在失败时报）。
    started: std::time::Instant,
    /// 完成标志 + 结果槽。
    done: Arc<AtomicBool>,
    slot: Arc<Mutex<Option<SaveResult>>>,
    /// 已完成的耗时（µs）。
    elapsed_us: Arc<AtomicU64>,
    /// 策略（开工前就知道，进度显示要用它区分「等长档没有进度」）。
    strategy: SaveStrategy,
    /// **P6**：另存为的目标路径（`None` = 保存回文档自己的路径）。
    target: Option<std::path::PathBuf>,    /// 线程句柄（`Drop` 时 join）。
    handle: Option<JoinHandle<()>>,
}

impl SaveJob {
    /// 起一个后台线程保存 `doc` 的**严格路径**（`Ctrl+S` 走这条）。
    ///
    /// 返回 `Err` 表示「连快照都做不了」（只读文档 / 目标打不开）。真正写盘的失败
    /// 在 [`take_finished`](Self::take_finished) 里报 —— 那时用户已经看到进度跳过了。
    pub fn spawn(doc: &mut Document, options: SaveOptions) -> Result<Self, SaveError> {
        Self::spawn_with_target(doc, None, options)
    }

    /// **P6**：另存为 —— 起一个后台线程把文档写到 `target`。
    ///
    /// # 为什么要另一条入口（以及为什么它与 `spawn` 共用下面那一段）
    ///
    /// 后台保存的**难点**是「怎么在没有 `Document` 的情况下读字节」（见模块文档）：
    /// 计划 + `SegmentReader` + `AddBuffer` 快照。这三样与「写去哪」毫无关系 ——
    /// 所以另存为只是把**目标路径**换掉，快照那一段一模一样。
    ///
    /// # 与 `Ctrl+S` 的两处语义差别
    ///
    /// | # | `Ctrl+S` | 另存为 |
    /// |---|---|---|
    /// | 档位判据 | `plan(doc, 目标文件长度)`，目标就是自己 | 同样算，但**会**被 `cross_volume_strategy` 升级（等长档对别的文件不成立） |
    /// | 收口 | `adopt_saved_file(None)` | `adopt_saved_file_with(Some(p), false)`（清撤销栈） |
    ///
    /// 前者在这里做（它是任务的事实），后者由 `app::poll_save` 做（那里有 `&mut
    /// Document`）。
    pub fn spawn_to(
        doc: &mut Document,
        target: std::path::PathBuf,
        options: SaveOptions,
    ) -> Result<Self, SaveError> {
        Self::spawn_with_target(doc, Some(target), options)
    }

    /// 两个公开入口的共用实现。
    fn spawn_with_target(
        doc: &mut Document,
        target: Option<std::path::PathBuf>,
        options: SaveOptions,
    ) -> Result<Self, SaveError> {
        // 只读文档在**开工之前**就拒绝：让用户立刻看到「只读不能保存」，
        // 而不是先看到一个进度条再看到同一句话。
        if doc.is_read_only() {
            let path = target.as_deref().unwrap_or_else(|| doc.path());
            return Err(SaveError::ReadOnly {
                path: path.display().to_string(),
            });
        }
        // 有未提交事务先提交：快照要含用户刚敲的字（`plan` 走 `committed_len`）。
        doc.end_edit();

        // `Ctrl+S` 的目标就是文档自己的路径；另存为的是调用方给的那个。
        let dest = target.clone().unwrap_or_else(|| doc.path().to_path_buf());
        let file_len = std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
        let plan = save::plan(doc, file_len);
        // **P6**：另存到别的文件时等长档不成立（原位写会覆盖目标里无关的字节），
        // 另存到别的卷时打上跨卷档。判据本身在 `core::save` 里，这里只应用它。
        let strategy = save::cross_volume_strategy(plan.strategy, doc.path(), &dest);
        let total = plan.bytes_to_write();

        // ── 快照：读取通道 + 修改缓冲的一份拷贝 ──────────────────────────
        //
        // 等长档的段与判档时算出来的一模一样（只写 `Add` 覆盖的区间）；
        // 全量档要**重新切一遍**并带上来源分段 —— 因为后台线程没有 `Document`
        // 可以问「这个文档偏移落在哪一片」（见 `rewrite_plan_with_spans`）。
        let chunks: Arc<Vec<save::WritePiece>> = Arc::new(match strategy {
            save::SaveStrategy::InPlace => plan.chunks,
            _ => save::rewrite_plan_with_spans(doc),
        });
        let reader: SegmentReader = doc.map_share();
        let add_snapshot: Arc<Vec<u8>> = Arc::new(doc.add_buffer_snapshot());
        let doc_len = plan.doc_len;
        let thread_target = dest.clone();
        let start_cursor = doc.undo_cursor();

        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new(SaveReport {
            total,
            done: 0,
            chunks_done: 0,
            chunks_total: chunks.len(),
        }));
        let done = Arc::new(AtomicBool::new(false));
        let slot: Arc<Mutex<Option<SaveResult>>> = Arc::new(Mutex::new(None));
        let elapsed_us = Arc::new(AtomicU64::new(0));

        let c = Arc::clone(&cancel);
        let p = Arc::clone(&progress);
        let d = Arc::clone(&done);
        let s = Arc::clone(&slot);
        let e = Arc::clone(&elapsed_us);
        let started = std::time::Instant::now();

        let handle = std::thread::Builder::new()
            .name("pdc-save".into())
            .spawn(move || {
                let mut cb = |r: &SaveReport| {
                    *p.lock().unwrap_or_else(|x| x.into_inner()) = *r;
                };
                let result = save::save_snapshot(
                    &thread_target,
                    &chunks,
                    doc_len,
                    file_len,
                    &reader,
                    &add_snapshot,
                    strategy,
                    options,
                    &c,
                    &mut cb,
                );
                e.store(started.elapsed().as_micros() as u64, Ordering::Relaxed);
                *s.lock().unwrap_or_else(|x| x.into_inner()) = Some(result);
                d.store(true, Ordering::Release);
            })
            .map_err(|err| SaveError::Io {
                step: "启动保存线程",
                path: dest.display().to_string(),
                source: std::io::Error::other(err.to_string()),
            })?;

        Ok(Self {
            cancel,
            progress,
            start_cursor,
            started,
            done,
            slot,
            elapsed_us,
            strategy,
            target,
            handle: Some(handle),
        })
    }

    /// 是否已完成。
    pub fn is_done(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }

    /// 当前进度快照（主线程每帧读它画状态栏）。
    pub fn report(&self) -> SaveReport {
        *self.progress.lock().unwrap_or_else(|x| x.into_inner())
    }

    /// 进度百分比。
    pub fn percent(&self) -> u32 {
        self.report().percent()
    }

    /// 采用哪一档（状态栏文案用它）。
    pub fn strategy(&self) -> SaveStrategy {
        self.strategy
    }

    /// 这次保存写到了哪个路径。
    ///
    /// `None` = 「保存回文档自己的路径」（`Ctrl+S`）；`Some(p)` = 另存为（P6）。
    /// `app::poll_save` 用它决定收口方式 —— 从**任务**读，而不是从界面读回来：
    /// 界面状态可能已经被后来的动作改过，而「这一次保存写到哪」是任务的事实。
    pub fn target(&self) -> Option<&std::path::Path> {
        self.target.as_deref()
    }

    /// 请求取消（幂等）。
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// 取消了吗。
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// 已完成耗时（µs）。
    pub fn elapsed_us(&self) -> u64 {
        self.elapsed_us
            .load(Ordering::Relaxed)
            .max(self.started.elapsed().as_micros() as u64)
    }

    /// 取走结果。只应在 [`is_done`](Self::is_done) 为真时调用一次。
    ///
    /// 返回值里带上「保存期间用户有没有继续编辑」（[`FinishedSave::edited_during`]）——
    /// 上层据此决定要不要收口文档状态。理由见模块文档。
    pub fn take_finished(self) -> Option<FinishedSave> {
        if !self.is_done() {
            return None;
        }
        let result = self
            .slot
            .lock()
            .unwrap_or_else(|x| x.into_inner())
            .take()?;
        Some(FinishedSave {
            result,
            start_cursor: self.start_cursor,
            elapsed_us: self.elapsed_us(),
        })
    }
}

impl Drop for SaveJob {
    fn drop(&mut self) {
        // 退出时先取消再 join：让保存线程在下一段之前停手，而不是等整份文件写完。
        // join 是必要的 —— 线程还可能持有 `Arc<Vec<u8>>` 与文件句柄，
        // 而 `Drop` 之后调用方可能立刻删掉目标文件（测试里就发生了）。
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl std::fmt::Debug for SaveJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SaveJob")
            .field("done", &self.is_done())
            .field("percent", &self.percent())
            .field("strategy", &self.strategy.name())
            .field("cancelled", &self.is_cancelled())
            .finish()
    }
}

/// 一次已完成的保存（结果 + 上层判断所需的上下文）。
pub struct FinishedSave {
    /// 保存结果。
    pub result: SaveResult,
    /// 保存开始时文档的撤销栈位置。
    start_cursor: usize,
    /// 耗时（µs）。
    pub elapsed_us: u64,
}

impl FinishedSave {
    /// 保存期间用户有没有继续编辑（用撤销栈位置判断，与 `is_dirty` 同一口径）。
    ///
    /// 为什么用位置而不是内容：内容比要读全文。撤销栈位置是 O(1) 的，
    /// 而 `Document::saved_cursor` 本来就建立在它之上（见那个模块的注释）。
    pub fn edited_during(&self, doc: &Document) -> bool {
        doc.undo_cursor() != self.start_cursor
    }
}

/// 状态栏文案：保存中（`保存中 42%`）。
///
/// # 为什么等长档不显示百分比
///
/// 等长档只写几段（通常一段、几个字节），耗时是微秒级 —— 用户根本看不到进度条动。
/// 显示 `保存中 0%` 再立刻变成 `已保存` 只是闪一下。所以等长档显示
/// `保存中（只写改动）`：既说明在做事，也说明「为什么这么快」。
pub fn progress_text(percent: u32, strategy: SaveStrategy) -> String {
    if !strategy.is_full_rewrite() {
        return "保存中（只写改动）".to_string();
    }
    format!("保存中 {percent}%")
}

/// 状态栏文案：保存成功（`已保存`，附档位说明与用时）。
///
/// 需求要求「明确报出用了哪一档、为什么」——档位与理由进状态栏，
/// 字节数与耗时进诊断输出（状态栏放不下，而且它们属于开发期口径）。
pub fn saved_text(out: &SaveOutcome) -> String {
    format!(
        "已保存（{}：{}）",
        out.strategy.reason(),
        index_worker::human_ms(out.elapsed_us)
    )
}

/// 状态栏文案：保存失败（**绝不静默**）。
pub fn failed_text(err: &SaveError) -> String {
    format!("保存失败：{}", err.short())
}

/// 状态栏文案：保存被取消。
pub fn cancelled_text() -> String {
    // **E07**：等长档是原位写 —— 取消时已经写下去的字节收不回来，所以不能说
    // 「文件未改动」。全量档有临时文件兜底，但同一句「可能只写到一半」也成立
    // （用户看到的是「去重新保存一次」，两种档位都安全）。
    "保存已取消（已开始的写入可能只写了一部分，请重新保存）".to_string()
}

#[cfg(test)]
mod tests;
