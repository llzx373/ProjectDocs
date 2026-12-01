//! **批次 1.2（FR-1.8）**：编辑器外部的文件改动检测 + 一键重载。
//!
//! # 一句话
//!
//! 编辑器打开一个文件之后，**别人**（AI、Git、另一个编辑器、构建脚本）可能改写它。
//! 本模块负责回答「它变了吗」，以及「变了之后怎么办」的**判据**。真正的文件系统
//! 监听与界面接线在 `app`，本模块**零 Win32、零文件监听** —— 它只看两个指纹。
//!
//! # 为什么用**指纹比对**而不是 `ReadDirectoryChangesW`
//!
//! PLAN §4 写的是 `ReadDirectoryChangesW`，但那条路有一个本项目**不能承受**的代价：
//!
//! > 它要求一个**常驻的目录句柄 + 一个阻塞在 `ReadDirectoryChangesW` 上的线程**。
//!
//! 而本项目的核心主张是「启动极快、后台工作一律可打断」。为一个「偶尔才发生」的事件
//! 常驻一条线程与一个目录句柄，与「启动路径不得新增任何 IO」「空闲不烧 CPU」两条
//! 纪律都冲突。阶段一的 DESIGN（`crates/core/src/map.rs` 的模块文档）其实早就写了答案：
//!
//! > 打开时记录 `(len, mtime)`；每次换窗口之前重新 `metadata()` 比对，不一致就返回
//! > `FileChanged`。**文件被等长覆写不造成越界，只造成显示过时，由 R2 的 watcher 处理。**
//!
//! 所以本模块就是那个「watcher」，只是它**不常驻**：它挂在**消息间隙**上
//! （与 `poll_index` / `poll_save` 同一个钩子），每 `CHECK_INTERVAL` 才真正
//! `metadata()` 一次。空闲的一帧里那次成本是**一次 `stat`**（微秒级），比一条
//! 常驻线程便宜几个数量级，且**没有后台线程要 join**。
//!
//! # 指纹是四样东西，缺一不可
//!
//! | 字段 | 抓什么改动 | 为什么不能省 |
//! |---|---|---|
//! | `len` | 追加 / 截断 | 最便宜、最可靠 |
//! | `mtime`（纳秒）| 等长覆写 | **等长覆写不改 `len`** —— 这是本模块存在的核心理由 |
//! | `identity` | 原子替换 | 同长度、同时间戳的新文件仍是另一个代际 |
//! | `exists` | 被删除 / 被重命名 | 文件没了与文件变了是两种提示 |
//!
//! 为什么**不比对内容哈希**：那要读全文（1 GiB = 几百毫秒），而本模块的检查点
//! 在消息间隙里。指纹只回答「有没有可能变了」；**真的重载**时才读全文，而且那
//! 是用户按了键才发生的一次有进度、可取消的动作。
//!
//! # 判据只有四种状态（这是本模块可以完整单测的原因）
//!
//! ```text
//! Open(基线) ──check──▶ Unchanged | Modified | Gone
//!                              │
//!                              └─reload──▶ Open(新基线)
//! ```
//!
//! 没有第五种，也没有「也许」。`Modified` 之后是**提示**还是**自动重载**由调用方
//! 决定（见 [`Decision`]），本模块只给事实。
//!
//! # 与「保存」的关系（一条必须写死的规则）
//!
//! **自己保存**也会改 `len` / `mtime`。若不处理，每次 `Ctrl+S` 之后的下一次检查
//! 都会报 `Modified` —— 用户会看到一个「你刚保存的文件被外部改动了」的假警报。
//! 所以保存成功之后**必须**用新指纹 [`Watch::rebless`]（把基线换成当前文件的事实）。
//! 这条由 `save_success_reblesses_the_watch` 钉住。

use std::path::Path;
use std::time::Duration;

/// 两次 `metadata()` 检查之间至少隔多久。
///
/// # 为什么是 1 秒而不是「每帧」
///
/// `stat` 是微秒级，但它**每次都要过一遍文件系统过滤驱动**（杀软、云同步盘）。
/// 每帧一次（60 Hz）在那种环境下会变成可观测的 CPU —— 而「外部改动」这件事的
/// 时间尺度是**人**：AI 写文件、Git 切分支，用户不会在毫秒里期待刷新。
/// 1 秒既让「AI 写完、人看到提示」在感知上是即时的，又让空闲成本降到可忽略。
pub const CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// 一个文件在某一刻的**指纹**（见模块文档的「三样东西」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fingerprint {
    /// 文件字节数。
    pub len: u64,
    /// 修改时间（自 Unix 纪元起的纳秒；取不到时 `None`）。
    ///
    /// 用纳秒而不是秒：等长覆写若发生在同一秒内，秒级精度会漏掉它 ——
    /// 而这正是本模块唯一要抓的那类改动。
    pub mtime_nanos: Option<i128>,
    /// 卷与文件索引；原子替换即使保留长度和时间戳，也会改变这个身份。
    pub identity: Option<(u64, u64)>,
    /// 文件此刻存在吗。
    pub exists: bool,
}

impl Fingerprint {
    /// 读一个路径的指纹。**不存在 / 读不到元信息**都记成 `exists: false`
    /// （读不到与不存在对「要不要提示」是同一件事：文件不在了）。
    pub fn of(path: &Path) -> Self {
        let identity = std::fs::File::open(path)
            .ok()
            .and_then(|file| projectdocs_core::map::file_identity(&file));
        match std::fs::metadata(path) {
            Ok(meta) => Self {
                len: meta.len(),
                mtime_nanos: mtime_nanos(&meta),
                identity,
                exists: true,
            },
            Err(_) => Self {
                len: 0,
                mtime_nanos: None,
                identity: None,
                exists: false,
            },
        }
    }
}

/// `SystemTime` → 纳秒（自 Unix 纪元）。与 `crates/core/src/map.rs` 的口径一致。
fn mtime_nanos(meta: &std::fs::Metadata) -> Option<i128> {
    let t = meta.modified().ok()?;
    let d = t.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(d.as_nanos() as i128)
}

/// 一次检查的结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// 没变（指纹相同）。
    Unchanged,
    /// 变了（长度或 mtime 不同）。
    Modified,
    /// 文件不见了（被删 / 被改名 / 盘断开）。
    Gone,
}

impl Change {
    /// 要不要打扰用户（`Unchanged` 之外都要）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn needs_attention(self) -> bool {
        !matches!(self, Self::Unchanged)
    }
}

/// 发现改动之后**怎么办**的判据。
///
/// # 为什么要区分「有没有未保存改动」
///
/// 这是本批次唯一真正的产品判断：
///
/// | 文档状态 | 外部改动 | 正确行为 |
/// |---|---|---|
/// | 干净 | 变了 | **自动重载**：用户没有要丢的东西，静默跟上最新内容 |
/// | **脏**（有未保存改动）| 变了 | **提示**，让用户决定（重载会丢掉他的编辑）|
///
/// 自动重载干净文档是「AI 写完、人看」这个工作流的关键：用户不需要按任何键就看到
/// 最新内容。而对脏文档自动重载 = 静默丢掉用户刚敲的字，那是不可接受的。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// 什么都不做。
    Ignore,
    /// 静默重载（文档是干净的，没有可丢的东西）。
    AutoReload,
    /// 提示用户，等一个显式动作（文档是脏的，重载会丢编辑）。
    Prompt,
    /// 提示文件已消失。
    PromptGone,
}

/// 按「文档脏不脏」与「文件怎么变的」给出决策。
///
/// 这是本模块**唯一的**判据函数，`app` 只按它的返回值办事。
pub fn decide(change: Change, dirty: bool) -> Decision {
    match change {
        Change::Unchanged => Decision::Ignore,
        Change::Gone => Decision::PromptGone,
        // 脏文档：绝不自动重载（会丢用户的编辑）。
        Change::Modified if dirty => Decision::Prompt,
        Change::Modified => Decision::AutoReload,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExternalState {
    #[default]
    Clean,
    Reloaded,
    Modified,
    Gone,
}

/// 一个缓冲对「外部改动」的记忆：基线指纹 + 上次检查的时刻。
///
/// # 为什么它跟着缓冲走（而不是一个进程级表）
///
/// 每个标签打开的可能是**不同**的文件，基线当然不同；而且切换标签之后，两个文件
/// 的基线必须各自保留（切回去不该「忘了自己上次是什么样」）。所以它是 `Buffer`
/// 的字段，与 `Viewport` / `Engine` 同寿。
#[derive(Debug, Clone)]
pub struct Watch {
    /// 打开（或上次重载 / 上次自己保存）时的指纹。
    baseline: Fingerprint,
    /// 上次真正 `metadata()` 是哪一刻（用来做 [`CHECK_INTERVAL`] 的节流）。
    last_check: std::time::Instant,
}

impl Watch {
    /// 建立监听，基线是**此刻**的文件事实。
    pub fn new(path: &Path) -> Self {
        Self {
            baseline: Fingerprint::of(path),
            last_check: std::time::Instant::now(),
        }
    }

    /// 显式给定基线（测试用）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn with_baseline(baseline: Fingerprint) -> Self {
        Self {
            baseline,
            last_check: std::time::Instant::now(),
        }
    }

    /// 当前基线（测试读）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn baseline(&self) -> Fingerprint {
        self.baseline
    }

    /// **检查点**：距上次真正查过至少 [`CHECK_INTERVAL`] 时才 `metadata()` 一次。
    ///
    /// 返回 `None` = 这次被节流掉了（还不到时候），调用方什么都不用做。
    /// 这个形状让「每帧调一次」是安全的 —— 节流判据在本模块里，不在调用方。
    pub fn poll(&mut self, path: &Path) -> Option<Change> {
        if self.last_check.elapsed() < CHECK_INTERVAL {
            return None;
        }
        self.last_check = std::time::Instant::now();
        Some(self.compare(&Fingerprint::of(path)))
    }

    #[cfg(test)]
    pub(crate) fn force_poll(&mut self) {
        self.last_check = std::time::Instant::now() - CHECK_INTERVAL - Duration::from_millis(1);
    }

    /// 不节流地比一次（测试与「显式查一下」用）。
    pub fn compare(&self, now: &Fingerprint) -> Change {
        if !now.exists {
            // 基线本来就不存在（打开失败）时，仍然不存在 = 没变化。
            return if self.baseline.exists {
                Change::Gone
            } else {
                Change::Unchanged
            };
        }
        if !self.baseline.exists {
            // 基线不存在、现在存在了（文件是刚被创建出来的）—— 那是变化。
            return Change::Modified;
        }
        if now.len != self.baseline.len
            || now.mtime_nanos != self.baseline.mtime_nanos
            || now.identity != self.baseline.identity
        {
            Change::Modified
        } else {
            Change::Unchanged
        }
    }

    /// 重载 / 自己保存成功之后，把基线换成**新文件**的事实。
    ///
    /// # 它为什么必须存在（一条真会踩的坑）
    ///
    /// `Ctrl+S` 改的是 `len`/`mtime`。不 rebless 的话，下一次检查必然报
    /// `Modified` —— 用户会看到「你刚保存的文件被外部改动了」。见模块文档。
    pub fn rebless(&mut self, path: &Path) {
        self.baseline = Fingerprint::of(path);
        self.last_check = std::time::Instant::now();
    }
}

#[cfg(test)]
mod tests;
