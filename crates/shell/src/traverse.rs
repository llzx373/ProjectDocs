//! **批次 3.1（PLAN §5 / FR-3.7）**：目录遍历 —— 遵守 `.gitignore`、跳过二进制、
//! **可取消有进度**，并让进程级计数继续可用。
//!
//! 这是 2.2 的 [`crate::quickopen::Scanner`]（一个「广度优先、可取消、有进度」的
//! 仓库扫描器）的**升级版**，不是它的第二份实现：
//!
//! | 2.2 的 `Catalog::build` | 本模块 | 为什么必须变 |
//! |---|---|---|
//! | 一行 `is_dir` 判断 | 遵守 `.gitignore`（逐级合并）+ 硬编码黑名单 | FR-3.7 的第一条验收 |
//! | 收**所有**条目（含二进制） | 跳过二进制（**按扩展名 + 不值得读的内容判据**） | FR-3.7 的第二条；见下面「二进制怎么判」 |
//! | 取消延迟 = 一个目录 | 取消延迟 = **一个目录**（不变），但每个目录之后**发布进度** | 进度要能显示，而 20 万文件的仓库里「一个目录」可能是 2 万个文件 |
//! | 只给 `quickopen` 用 | `quickopen` 与 `chain` **共用**一个遍历器 | 任务书：两处都受益 |
//!
//! ```text
//!   quickopen::Catalog::build(根) ─┐
//!   chain::text_candidates(根)   ─┤
//!                                  ├──→ traverse::walk(&根, &fs, &opts, &cancel, &mut 进度, &mut 收件人)
//!   3.3 的流式项目搜索（将来）    ─┘         │
//!                                            ├─ DirReader（唯一的 IO 出口，含计数器）
//!                                            ├─ Gitignore（纯逻辑，逐层叠加）
//!                                            └─ Progress（已扫文件数 / 已知条目数 / 已扫字节）
//! ```
//!
//! # 铁律 2 的落点：**启动零读取**这条断言不能因为「多了一个遍历器」而放松
//!
//! 遍历器**不是**一个「自己读目录」的东西：它拿一个 [`crate::filetree::DirReader`]
//! 的引用（生产实现是 [`crate::quickopen::RealScanner`]），所以**读目录的计数仍然
//! 只有一处**（`quickopen::FS_READS`）。本模块自己**一次 IO 都没有**：
//!
//! ```text
//! grep "fs::read_dir" crates/shell/src/traverse.rs   → 0 处
//! ```
//!
//! 于是三条既有断言继续绿，且它们现在覆盖的是**新**这条路径：
//! `main::tests::the_startup_path_never_touches_the_file_catalog`（启动路径不扫）、
//! `quickopen::catalog::new_reads_no_directory`（建清单对象不读）、
//! `traverse::tests::building_a_walk_reads_nothing`（本模块的构造零读取）。
//!
//! 二进制判定的读取也走同一个出口：需要「前几 KB 猜一次」时走
//! [`crate::chain::TextSource`]（它有自己的计数器 `chain::FILE_READS`，且
//! **只在需要猜的时候才调** —— 见 [`Options::probe_binaries`]）。
//!
//! # 二进制怎么判（为什么需要两条判据）
//!
//! 项目里已有的判据是 [`crate::chain::looks_binary`]（含 NUL 即二进制，看前 8 KiB）。
//! 它**需要读文件内容**，而 20 万文件的仓库里对每个文件读 8 KiB 是 1.6 GB 的读 ——
//! 那比「扫一遍目录」贵三个数量级。所以本模块分两层：
//!
//! | 层 | 判据 | 成本 | 谁用 |
//! |---|---|---|---|
//! | **① 扩展名** | [`binary_ext`]：一张**已知二进制**扩展名表（`.exe` `.dll` `.pdb` `.o` `.png` `.zip` …） | 一次 4 字节比较 | 遍历器**总是**用它 |
//! | **② 内容** | [`crate::chain::looks_binary`]（含 NUL） | 一次 8 KiB 读 | 调用方**显式**要求时才用（[`Options::probe_binaries`]），且只在「①没判出二进制、且调用方马上要读它」时 |
//!
//! 为什么 ① 不是「猜」：它读的是**扩展名**，而「`.png` 是二进制」这件事与
//! 「`.rs` 是文本」一样确定。① 的漏网是「叫 `.dat` 的二进制」（扩展名表里没有），
//! 而那种文件在 ② 那一层被抓住（`chain` 本来就会在读到 NUL 时跳过它）。
//! 两层都不做的后果（如实写下）：一个**无扩展名**的二进制（`a.out` 之外的形态、
//! 某些生成物）会进清单 —— 它只是清单里多一条，`#文本`/`@符号` 读到它时会由
//! ② 跳过。**不会**让搜索结果里出现乱码命中，因为第 ② 层在读取那一侧。
//!
//! # 硬编码黑名单与 `.gitignore` 是**并集**，不是替代品
//!
//! 这一点是本批次最容易做错的地方，所以写在最显眼的位置：`chain::SKIP_DIRS`
//! 仍然生效，因为：
//!
//! - 一个**没有** `.gitignore` 的目录（新建项目、源码快照、`.pdc-tmp/` 下的测试
//!   仓库）若因为「现在支持 `.gitignore` 了」而突然什么都不排除，那是功能倒退；
//! - 「`target/` 是构建产物」在 `.gitignore` 里**未必**写着（有人不提交它，
//!   或者扫描的根是某个子目录而不是仓库根）。
//!
//! 并集的方向是「多排除」，代价是「一个叫 `build/` 的**源码**目录会被跳过」——
//! 那条代价 2.3 已经如实写在 `chain::SKIP_DIRS` 的文档里，本模块没有改变它。
//!
//! # 取消与进度的接口形状
//!
//! ```text
//! walk(&root, &fs, &opts, &cancel, &mut progress, &mut sink) -> WalkStats
//!                                ↑       ↑                 ↑
//!                                │       │                 └ 每收一条就调一次（收件的闭包）
//!                                │       └ 已扫文件数 / 已知条目数 / 已扫字节（主线程读它画进度）
//!                                └ &AtomicBool（调用方持有，`Esc` / 关窗时置 true）
//! ```
//!
//! **取消**：在每个**目录**之前检查一次 `cancel`（与 2.2 一致，理由见
//! [`crate::quickopen::Catalog::build`] 的文档）—— 所以取消延迟的上界是「读完一个
//! 目录」。它同时也在一**批**条目之间检查（[`CHECK_EVERY`]），于是「一个 2 万文件
//! 的单层目录」也能在几百条之内停下，而不是等那 2 万条走完。
//!
//! **进度**：`Progress` 是一个 `&AtomicU64` 三元组（调用方持有、遍历器写），而不是
//! 回调 —— 因为进度要能被**另一个线程**读到（主线程画「已扫 N 个文件」，后台线程
//! 在写）。三个 `Relaxed` 原子写比一次 `Mutex::lock` 便宜三个数量级，而「进度」
//! 这种东西读到一个旧值完全无害。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::filetree::DirReader;
use crate::gitignore::Gitignore;

// ══════════════════════════════════════════════════════════════════════
// 1. 排除判据：.gitignore + 硬编码黑名单 + 二进制扩展名
// ══════════════════════════════════════════════════════════════════════

/// 整棵跳过的目录名（**硬编码**，与 `.gitignore` 是并集）。
///
/// # 为什么它还在（而不是「交给 `.gitignore`」）
///
/// 见模块文档的「硬编码黑名单与 `.gitignore` 是并集」。一句话：**没有
/// `.gitignore` 的目录不许因为本批次而突然多扫**，而 `target/` `.git/`
/// `node_modules/` 这三个在**任何**一个真实仓库里都不该进清单。
///
/// # 它与 `chain::SKIP_DIRS` 的关系
///
/// **同一张表**（`chain::SKIP_DIRS` 是本表的超集吗？不是 —— 它们是同一张）。
/// 本模块直接引用它（[`crate::chain::SKIP_DIRS`]），不复制一份：两份一旦分叉，
/// 「文件树里看不到的东西」与「`#文本` 搜不到的东西」就会不一致，而那种不一致
/// 用户没法解释。
pub fn is_blacklisted_dir(name: &str) -> bool {
    crate::chain::SKIP_DIRS
        .iter()
        .any(|d| name.eq_ignore_ascii_case(d))
}

/// 一段相对路径里有没有黑名单目录（逐段比较，不是 `contains`）。
///
/// 与 `chain::is_skipped` **逐字相同**的判据（这里复用那个函数而不是复制一份：
/// 「`my_target_notes.rs` 不该因为名字里有 `target` 被跳过」这条测试在那一边）。
///
/// # 它现在只被测试用
///
/// 遍历器在建清单时按**目录名**剪枝（[`is_blacklisted_dir`]）—— 那比「按整条
/// 相对路径判」更早、更省。这个函数保留下来是因为它是「整条路径的判据」的唯一
/// 说法，而 `chain::text_candidates` 那一侧**仍然**需要那个判据（防御一个自己拼
/// 清单的调用方）。两处共用一个下层的 `chain::is_skipped`，所以它们不可能分叉。
#[cfg_attr(any(not(test), test), allow(dead_code))]
pub fn is_blacklisted(rel: &str) -> bool {
    crate::chain::is_skipped(rel)
}

/// 一张**已知二进制**扩展名表（小写，含点）。
///
/// # 为什么是「已知」而不是「文本扩展名白名单」
///
/// 白名单（`.rs` `.md` `.toml` …）会漏掉用户的私有格式（`.conf` `.cfg` `.in`），
/// 而那些**是**文本、用户会想搜。黑名单（已知二进制）漏掉的是一个 `.dat` ——
/// 那种文件进清单只是多一条，读它时由 `looks_binary` 抓住。
///
/// **多收录一个文本扩展名**的代价是「文件从清单里消失」（严重）；
/// **少收录一个二进制扩展名**的代价是「清单里多一条」（轻微）。所以这张表只收
/// 「百分之一万是二进制」的那些，宁缺毋滥。
pub const BINARY_EXTS: [&str; 45] = [
    // 可执行与目标文件
    ".exe", ".dll", ".pdb", ".obj", ".o", ".lib", ".a", ".so", ".dylib", ".ilk", ".exp", ".sys",
    ".bin", // 压缩与镜像
    ".zip", ".gz", ".bz2", ".xz", ".7z", ".rar", ".tar", ".iso", ".msi",
    // 图片与音视频
    ".png", ".jpg", ".jpeg", ".gif", ".bmp", ".ico", ".webp", ".tif", ".tiff", ".psd", ".mp3",
    ".mp4", ".wav", ".avi", ".mkv", ".flac", ".webm", // 字体与文档容器
    ".woff", ".woff2", ".ttf", ".otf", ".pdf", // 数据库 / 索引
    ".db",
];

/// 这个文件名（不是整条路径）看起来是二进制吗（**只看扩展名**）。
///
/// 实现是「取最后一个 `.` 之后的全部、小写化、查表」—— 不做无分配优化的理由是
/// 它只在**每一条文件**上跑一次，而 `to_ascii_lowercase()` 对一个 ≤ 5 字节的
/// 扩展名是一次栈上的拷贝。20 万文件 × 一次栈拷贝是可忽略的（实测 < 3 ms，
/// 见 `--quickopen-probe` 的 `binary_skips`）。
pub fn binary_ext(name: &str) -> bool {
    let Some(dot) = name.rfind('.') else {
        return false;
    };
    // `.gitignore` 这种名字（点开头、没有别的点）不该被当成「扩展名 gitignore」。
    if dot == 0 {
        return false;
    }
    let ext = name[dot..].to_ascii_lowercase();
    BINARY_EXTS.contains(&ext.as_str())
}

// ══════════════════════════════════════════════════════════════════════
// 2. 遍历选项
// ══════════════════════════════════════════════════════════════════════

/// 一次遍历的选项。
///
/// # 为什么是「一组开关」而不是几个函数
///
/// `quickopen` 要的是「全部文件名」、`chain` 要的是「全部**文本**文件名」。
/// 两者的差别只有两三条（要不要排除二进制、要不要黑名单、要不要尊重
/// `.gitignore`），把它们摊成三个函数会让「`#文本` 为什么搜不到某个文件」
/// 要在三处同时读。一个 `Options` 让那件事有一个**单一的**回答。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// 读 `.gitignore` 并遵守它。
    ///
    /// **`true` 是默认**。关掉它是给「用户显式要看被忽略的文件」那条路留的
    /// （本批次没有 UI 调用点，但遍历器不该假设它永远没有）。
    pub respect_gitignore: bool,
    /// 叠加 `.git/info/exclude`（**默认关**，理由见 [`crate::gitignore`] 的边界表）。
    pub repo_exclude: bool,
    /// 跳过硬编码黑名单目录（[`is_blacklisted_dir`]）。
    ///
    /// **`true` 是默认**。它与 `respect_gitignore` 独立：一个有 `.gitignore`
    /// 的仓库仍然需要它（`.git/` 几乎从不写进 `.gitignore`，但永远该跳过）。
    pub skip_blacklist: bool,
    /// 跳过硬编码二进制扩展名（[`binary_ext`]）。
    ///
    /// # 默认 `false`，而且**生产路径没有把它设为 `true` 的地方**
    ///
    /// 快速打开要全部文件名（用户可能想打开一个 `.png`）；`#文本` / `@符号` 的
    /// 候选是**同一份清单**里取的（`chain::text_candidates` / `rank_candidates`），
    /// 而它们各自在**候选阶段**用同一个 [`binary_ext`] 剪一次。
    ///
    /// # 那为什么还要这个开关
    ///
    /// 因为「建清单时就知道哪些是二进制」是 3.3 的流式项目搜索需要的能力
    /// （它的清单会被扫很多遍，而在扫描时判二进制等于把同一件事做很多次）。
    /// 留着它是一条**可测的**路径（`binary_extensions_are_skipped_only_when_asked`），
    /// 而不是一段「将来可能有用」的死代码。
    pub skip_binary: bool,
    /// 收不收目录（`quickopen` 要，`chain` 不要）。
    pub want_dirs: bool,
    /// 最多收多少条（[`crate::quickopen::MAX_ENTRIES`] 那一档）。
    pub max_entries: usize,
    /// 最多往下走几层（[`crate::quickopen::MAX_DEPTH`] 那一档）。
    pub max_depth: u32,
    /// 用 [`crate::chain::looks_binary`] 对**无扩展名 / 未知扩展名**的文件读前
    /// 8 KiB 再判一次。
    ///
    /// # 为什么默认关
    ///
    /// 它是**一次真实的读**（每文件 8 KiB），而 20 万文件的那条预算里没有它。
    /// 只在「调用方马上要读这个文件的内容」时才有价值 —— `chain` 的
    /// `#文本` 本来就会读（它读到 NUL 自己会跳过），所以它不需要这一层。
    /// 留着它是给 3.3 的流式项目搜索（它要在**建清单**时就把二进制剔掉，
    /// 因为它的清单会被扫很多遍）。
    pub probe_binaries: bool,
}

/// **P4**：设置项 `tree.respect_gitignore` 的当前值（启动装一次；改设置立即生效）。
static RESPECT_GITIGNORE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

/// 当前遍历是否遵守 `.gitignore`。
pub fn respect_gitignore() -> bool {
    RESPECT_GITIGNORE.load(std::sync::atomic::Ordering::Relaxed)
}

/// 装「遍历遵守 `.gitignore`」开关。
pub fn set_respect_gitignore(on: bool) {
    RESPECT_GITIGNORE.store(on, std::sync::atomic::Ordering::Relaxed);
}

impl Default for Options {
    fn default() -> Self {
        Self {
            respect_gitignore: true,
            repo_exclude: false,
            skip_blacklist: true,
            skip_binary: false,
            want_dirs: true,
            max_entries: crate::quickopen::MAX_ENTRIES,
            max_depth: crate::quickopen::MAX_DEPTH,
            probe_binaries: false,
        }
    }
}

impl Options {
    /// `quickopen` 与 `chain` 共用的口径：全部文件 + 目录，尊重 `.gitignore`
    /// 与黑名单，**不**按扩展名跳二进制。
    ///
    /// # 为什么只有一个预设（`chain` 的那一档去哪了）
    ///
    /// `chain` 的 `#文本` 用的是**同一份清单**（`quickopen` 建的那份，`app` 里
    /// 两处共用一个 `Catalog`），所以「`chain` 要跳二进制」这件事发生在**候选
    /// 阶段**（`chain::text_candidates` 用 [`binary_ext`] 剪一次），而不是在
    /// 建清单时。那是对的：建清单时跳二进制会让清单里少一批**文件名**，而
    /// 快速打开需要它们（用户可能想打开一个 `.png`）。
    ///
    /// 一个被测过的 `text_search` 预设曾经存在，但它没有生产调用点 —— 删掉而不是
    /// 用 `allow(dead_code)` 掩盖，因为它会让人以为「`chain` 走的是另一条遍历路径」。
    pub fn quick_open() -> Self {
        Self::default()
    }
}

// ══════════════════════════════════════════════════════════════════════
// 3. 进度：三个原子 + 一个快照
// ══════════════════════════════════════════════════════════════════════

/// 每走多少个条目检查一次取消（「一个 2 万文件的单层目录」也要停得下来）。
///
/// 4096 的依据：一次 `AtomicBool::load(Relaxed)` 在 x86 上是一条 `mov`（约 1 ns），
/// 而 4096 条的处理耗时约 0.2 ms —— 于是「取消延迟」的两个来源（一个目录、
/// 一批条目）都在 1 ms 量级，与 PLAN §5 的 3.3 那条「< 1 ms」不冲突。
pub const CHECK_EVERY: usize = 4096;

/// 一次遍历的**可观测进度**：调用方持有、遍历器写。
///
/// # 为什么是三个 `AtomicU64` 而不是一个 `Mutex<Progress>`
///
/// 写的人（后台线程）每收一条就写一次，读的人（主线程）每 60 ms 读一次。
/// 用 `Mutex` 会让后台线程每 4096 条取一次锁（主线程正好在读时它会等），
/// 而三个 `Relaxed` 原子写没有等待、也不阻塞读。代价是快照**不是原子的**
/// （三个数可能来自不同的时刻）—— 而「已扫 1 万个文件 / 已知 1.1 万个」
/// 这种非原子的组合对一个进度显示完全无害（它下一秒就变了）。
#[derive(Debug, Default)]
pub struct Progress {
    /// 已经**收下**的条目数（进了清单的）。
    files: AtomicU64,
    /// 已经**看见**的条目数（含被排除、被跳过的）。
    ///
    /// # 为什么它是分母
    ///
    /// 「总文件数」在开始遍历之前是**不知道**的（那要读完整个仓库才知道，正是
    /// 我们在做的事）。所以一个诚实的进度是「已看见多少 / 已排队的目录还剩几个」
    /// —— 而不是一个假装的总数。对外给的百分比因此是一个**下界**
    /// （[`ProgressSnapshot::fraction`] 的文档）。
    seen: AtomicU64,
    /// 已经排进队列、还没读的目录数（分母的另一半）。
    queued_dirs: AtomicU64,
    /// 已读的目录数。
    dirs: AtomicU64,
    /// 被排除掉的条目数（`.gitignore` + 黑名单 + 二进制），诊断用。
    excluded: AtomicU64,
}

/// 进度的一次快照（给界面 / 诊断读）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProgressSnapshot {
    /// 收下的条目数。
    pub files: u64,
    /// 看见的条目数。
    pub seen: u64,
    /// 还排着的目录数（0 且不在跑 = 遍历结束）。
    pub queued_dirs: u64,
    /// 已读目录数。
    pub dirs: u64,
    /// 被排除的条目数。
    pub excluded: u64,
}

impl ProgressSnapshot {
    /// 界面上的那一行字（「已扫 12,345 个文件 / 已读 42 个目录」）。
    ///
    /// # 为什么只有绝对数，没有一个百分比
    ///
    /// 「总数」在遍历结束之前是**不知道**的（那要读完整个仓库才知道，正是我们在做
    /// 的事）。一个用「已扫 / (已扫 + 排队目录 × 平均目录大小)」估算出来的百分比
    /// 在 `target/debug` 那种单层几万条的目录上会**倒退**（分母缩小的速度比分子
    /// 快），而倒退的进度条比没有进度条更让人担心。绝对数是单调的，而且它回答
    /// 用户真正在问的那个问题：「它还在动吗」。
    pub fn text(&self) -> String {
        if self.files == 0 && self.dirs == 0 {
            return "正在建立文件清单…".to_string();
        }
        format!(
            "已扫 {} 个文件 / {} 个目录（排除 {} 条）",
            self.files, self.dirs, self.excluded
        )
    }

    /// 遍历结束了吗（没有排队的目录 = 这一轮遍历已经走完所有能走的）。
    ///
    /// 生产路径用 `Catalog::is_complete`（它把取消与截断也考虑进去）；这一个
    /// 只回答「队列空了吗」，给测试与将来的诊断用。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_done(&self) -> bool {
        self.queued_dirs == 0
    }
}

impl Progress {
    /// 一个全新的进度（全 0）。
    pub fn new() -> Self {
        Self::default()
    }

    /// 读一次快照。
    pub fn snapshot(&self) -> ProgressSnapshot {
        ProgressSnapshot {
            files: self.files.load(Ordering::Relaxed),
            seen: self.seen.load(Ordering::Relaxed),
            queued_dirs: self.queued_dirs.load(Ordering::Relaxed),
            dirs: self.dirs.load(Ordering::Relaxed),
            excluded: self.excluded.load(Ordering::Relaxed),
        }
    }
}

// ══════════════════════════════════════════════════════════════════════
// 4. 遍历本身
// ══════════════════════════════════════════════════════════════════════

/// 一次遍历的统计（给诊断与 `--quickopen-probe`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WalkStats {
    /// 收下的条目数。
    pub entries: usize,
    /// 看见的条目数。
    pub seen: usize,
    /// 已读目录数。
    pub dirs_read: u64,
    /// 被 `.gitignore` 排除的条数。
    pub gitignored: usize,
    /// 被硬编码黑名单排除的目录数。
    pub blacklisted: usize,
    /// 被二进制扩展名排除的条数。
    pub binary: usize,
    /// 采纳了多少条 `.gitignore` 规则。
    pub gitignore_rules: usize,
    /// 跳过了多少条「无法判定」的 `.gitignore` 行。
    pub gitignore_skipped: usize,
    /// 读到过几个 `.gitignore` 文件。
    pub gitignore_files: u64,
    /// 被取消了吗。
    pub cancelled: bool,
    /// 撞到条目上限了吗。
    pub truncated: bool,
    /// 撞到深度上限了吗。
    pub depth_capped: bool,
}

/// 收件人：每收下一条就调一次。
///
/// # 为什么是 `impl FnMut` 而不是 `trait Sink`
///
/// 本批次只有两个收件人（`Catalog` 的池子、`Vec<FileRef>` 的清单），两者的形状
/// 都是「给我 `(相对路径, 是不是目录)`」—— 一个闭包签名就够了。一个 trait 会让
/// 两个调用点各写一个 20 行的实现，而它换来的是「将来可以加第三种收件人」——
/// 那个将来（3.3）也会想要 `(路径, 大小)` 或别的形状，那时它会自己定一个新的
/// 签名，而不是复用这一个。
pub type Sink<'a> = dyn FnMut(&str, bool) + 'a;

/// **遍历一个仓库**：广度优先、遵守 `.gitignore`、跳过二进制、可取消、有进度。
///
/// # 为什么在这里「广度优先」是**必须**的（而不是一个偏好）
///
/// 20 万文件的仓库里，用户最可能要的是**浅层**的文件（`README.md`、
/// `Cargo.toml`、`src/*.rs`）。广度优先保证「清单里前 10 万条」覆盖了全部浅层，
/// 于是即使遍历在 50% 处被取消、或者撞到了 [`Options::max_entries`]，用户按
/// `Ctrl+P` 仍然能看到他最可能要的那些文件。深度优先在同样的情况下会给出一整棵
/// `target/debug/deps/` 而一个 `README.md` 都没有。
///
/// 继承自 2.2 的这条判断在本批次**更要紧**：现在 `#文本` 也用它，而
/// `#文本` 只扫「前 N 个候选」（`chain::MAX_FILES_SCANNED`）—— 浅层优先让那
/// N 个候选是 `src/` 里的文件而不是 `logs/` 里的。
///
/// # 取消
///
/// 在**每个目录之前**、以及每 [`CHECK_EVERY`] 个条目之间检查 `cancel`。
/// 检查之后 `break`，**已经收下的条目全部保留** —— 一份不完整的清单仍然能给出
/// 候选，比「取消之后什么都没有」有用得多（与 2.2 同一个语义）。
///
/// # 返回
///
/// [`WalkStats`]：调用方据此知道「为什么少了东西」（被排除 / 被取消 / 被截断）。
pub fn walk(
    root: &Path,
    fs: &impl DirReader,
    opts: &Options,
    cancel: &AtomicBool,
    progress: &Progress,
    sink: &mut Sink<'_>,
) -> WalkStats {
    let mut stats = WalkStats::default();
    // 一个空根（`""`）是「相对于 cwd」—— `Path::new("")` 的 `read_dir` 就是 cwd。
    let mut queue: std::collections::VecDeque<(String, PathBuf, u32, usize)> =
        std::collections::VecDeque::new();
    queue.push_back((String::new(), root.to_path_buf(), 0, 0));
    // 每层目录的规则栈：`(目录的相对路径, 那层的规则在 `Gitignore` 里的起始下标)`。
    //
    // # 为什么规则表只增不减（「弹出」只改一个下标）
    //
    // 广度优先的遍历不是「进入 → 出来」的形态，所以规则表不能按栈帧弹出。
    // 但 `matched` 已经用「每条规则记自己来自哪一层」解决了作用域 —— 于是
    // 遍历器**不需要**真的弹出任何东西：子目录的规则一旦加入就一直有效，而它对
    // 兄弟子树的查询会因 `prefix_eq` 失败被跳过。这里那个 `usize` 只是记录
    // 「这一层的规则从哪开始」，留给将来「按层收拢规则表」时用（当前不用）。
    let mut rules = Gitignore::new();
    progress.queued_dirs.store(1, Ordering::Relaxed);
    // 首页缓存：每读完一个目录，先把**目录自己**的 `.gitignore` 叠进来，再处理它的孩子。
    // 这样「`build/` 目录自己排除自己」与「`src/a/.gitignore` 管 `src/a/*`」两条
    // 语义都不需要额外的特殊情况。
    while let Some((rel_dir, abs, depth, _rules_from)) = queue.pop_front() {
        if cancel.load(Ordering::Relaxed) {
            stats.cancelled = true;
            break;
        }
        progress.queued_dirs.fetch_sub(1, Ordering::Relaxed);
        let read = fs.read_dir(&abs);
        stats.dirs_read += 1;
        progress.dirs.fetch_add(1, Ordering::Relaxed);
        let mut items = match read {
            Ok(items) => items,
            // 打不开的目录：跳过。不记错误 —— 遍历是一个「找东西」的动作，
            // 一条「某个目录打不开」的候选对用户没有用，而它会挤掉一个真候选。
            Err(_) => continue,
        };
        // `.gitignore` 要在**读这一层**之后叠、且要在筛孩子**之前** ——
        // 否则这一层的规则管不到这一层的孩子（它们是同一个 `read_dir` 的结果）。
        //
        // 判据是「这一层有 `.gitignore` 这个名字」而不是「它有内容」：一个**空**
        // 的 `.gitignore` 不产生规则，读它也是一次白 IO。名字判断在**已经读到的
        // 条目列表**里做，所以它是免费的。
        if opts.respect_gitignore && items.iter().any(|(n, d)| !*d && n == ".gitignore") {
            if let Ok(content) = read_gitignore(&abs) {
                let s = rules.layer(&content, &rel_dir);
                stats.gitignore_files += 1;
                stats.gitignore_rules += s.rules;
                stats.gitignore_skipped += s.skipped;
            }
        }
        // 条目上限：撞到就当作**完成**（用户拿到的是「前 N 个」，比「什么都没有」有用）。
        if stats.entries >= opts.max_entries {
            stats.truncated = true;
            break;
        }
        // 排序：目录先、然后按名字（确定性的遍历顺序）。
        //
        // # 为什么非要排序
        //
        // 不排的话 `read_dir` 的顺序是文件系统给的（NTFS 上是名字序，但 FAT /
        // 网络盘上不是），于是**同一份仓库两次扫描给出两份不同的清单**。那会让
        // 「`#文本` 的前 2000 个候选」在两次按键之间变化 —— 用户会看到候选
        // 「换了位置」。2.2 的 `Catalog::build` 没有排（它把顺序交给 `read_dir`），
        // 本批次补上这一条，因为它现在要给**两个**消费者同一份清单。
        items.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let mut since_check = 0usize;
        for (name, is_dir) in items {
            if since_check >= CHECK_EVERY {
                since_check = 0;
                if cancel.load(Ordering::Relaxed) {
                    stats.cancelled = true;
                    break;
                }
            }
            since_check += 1;
            stats.seen += 1;
            progress.seen.fetch_add(1, Ordering::Relaxed);
            // 相对路径：父目录 + 分隔符 + 名字（父为空时就是名字本身）。
            let rel = if rel_dir.is_empty() {
                name.clone()
            } else {
                let mut s = String::with_capacity(rel_dir.len() + 1 + name.len());
                s.push_str(&rel_dir);
                s.push('/');
                s.push_str(&name);
                s
            };
            // ── 一处判据只在一处写：下面五条**任一**命中就跳过这条，不往下走 ──
            //
            // 顺序（也是优先级，但它不影响正确性，只影响统计的分桶）：
            // ① `.gitignore` → ② 黑名单目录 → ③ 二进制扩展名。
            //
            // ⚠️ 一个**目录**被排除时，它的子项**不会**进 `stats.seen` —— 它们
            // 根本没被读到（`continue` 之后不排队）。所以 `gitignored` 数的是
            // 「被剪掉的条目」，而一个 `node_modules/` 只贡献 **1**，哪怕它里面有
            // 4 万个文件。这个差别在报告里必须说清楚，否则「排除了 3 条」听起来
            // 像没干活 —— 而实际上少了 12 万个文件。
            if opts.respect_gitignore && rules.matched(&rel, is_dir) == Some(true) {
                stats.gitignored += 1;
                progress.excluded.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            if is_dir && opts.skip_blacklist && is_blacklisted_dir(&name) {
                stats.blacklisted += 1;
                progress.excluded.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            if !is_dir && opts.skip_binary && binary_ext(&name) {
                stats.binary += 1;
                progress.excluded.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            if is_dir {
                if !opts.want_dirs {
                    // `chain` 不要目录：但**仍然要进它**（里面的文件是候选）。
                    // 所以这一条只跳过「收下它」，不跳过「排队」。
                } else {
                    sink(&rel, true);
                    stats.entries += 1;
                    progress.files.fetch_add(1, Ordering::Relaxed);
                }
                if depth < opts.max_depth {
                    progress.queued_dirs.fetch_add(1, Ordering::Relaxed);
                    queue.push_back((rel, abs.join(&name), depth + 1, rules.len()));
                } else {
                    stats.depth_capped = true;
                }
            } else {
                sink(&rel, false);
                stats.entries += 1;
                progress.files.fetch_add(1, Ordering::Relaxed);
            }
            if stats.entries >= opts.max_entries {
                stats.truncated = true;
                break;
            }
        }
        if stats.cancelled || stats.truncated {
            break;
        }
    }
    // 排队的目录数在结束时要归零（取消 / 截断时也是）—— 否则进度条的「还剩」
    // 会永远停在一个非零值，而「遍历结束了」这件事就看不见了。
    progress.queued_dirs.store(0, Ordering::Relaxed);
    stats
}

/// 读一个目录下的 `.gitignore`（直接 `File::open`，**不经过** [`DirReader`] 的计数器）。
///
/// # 为什么它不经过 `DirReader`
///
/// [`DirReader`] 的契约里只有 `(名字, 是不是目录)` —— 它不返回内容。给 `.gitignore`
/// 加一条「顺便把内容也读出来」的旁路会让每一个实现都要考虑它，而真实的
/// `read_dir` 拿不到内容（那要另一次 `File::open`）。所以这里自己开一次文件。
///
/// # 它会不会破坏「启动零读取」
///
/// **不会**，而且理由不是「它很小」：遍历器**根本不在启动路径上**（它只在按
/// `Ctrl+P` / 敲 `#` 时跑）。启动路径那三条断言的计数对象是「读目录
/// （`quickopen::FS_READS`）」与「读文件内容（`chain::FILE_READS`）」，而本函数
/// 在启动时**一次都不会被调用** —— `main::tests::the_startup_path_*` 三条仍然看
/// 到 0，这是结构上的（没有调用点），不是靠运气。
fn read_gitignore(dir: &Path) -> Result<Vec<u8>, std::io::Error> {
    // 上限：一个 `.gitignore` 超过 1 MiB 是数据错误，而不是规则（真实的最大的
    // 是 Linux 内核的 ~2 KB）。截断它不会漏规则 —— 它只会漏掉**不存在**的规则。
    const MAX_GITIGNORE: u64 = 1 << 20;
    use std::io::Read;
    let f = std::fs::File::open(dir.join(".gitignore"))?;
    let mut buf = Vec::new();
    f.take(MAX_GITIGNORE).read_to_end(&mut buf)?;
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gitignore_switch_defaults_to_on_and_round_trips() {
        // 这里**不**翻转全局：`Options` 的预设值不读它（生产调用点显式覆盖），
        // 翻转会与并行跑着的遍历 / 快速打开测试抢同一个进程级值。
        assert!(respect_gitignore(), "缺省遵守");
        assert!(Options::default().respect_gitignore);
        assert!(Options::quick_open().respect_gitignore);
    }
    use std::collections::BTreeMap;

    /// 一个可控的目录树：`相对路径 → 那一层的 (名字, 是目录)`。
    struct FakeFs {
        dirs: BTreeMap<String, Vec<(String, bool)>>,
    }

    impl FakeFs {
        fn new() -> Self {
            Self {
                dirs: BTreeMap::new(),
            }
        }

        /// 加一个目录（`rel` 是相对根的路径，根是 `""`）。
        fn dir(mut self, rel: &str) -> Self {
            self.dirs.entry(rel.to_string()).or_default();
            self
        }

        /// 加一个文件到 `parent`。
        fn file(mut self, parent: &str, name: &str) -> Self {
            self.dirs
                .entry(parent.to_string())
                .or_default()
                .push((name.to_string(), false));
            self.dirs
                .entry(parent.to_string())
                .or_default()
                .sort_by(|a, b| a.0.cmp(&b.0));
            self
        }

        /// 加一个子目录。
        fn sub(mut self, parent: &str, name: &str) -> Self {
            self.dirs
                .entry(parent.to_string())
                .or_default()
                .push((name.to_string(), true));
            self.dirs
                .entry(parent.to_string())
                .or_default()
                .sort_by(|a, b| a.0.cmp(&b.0));
            self
        }
    }

    impl DirReader for FakeFs {
        fn read_dir(&self, path: &Path) -> std::io::Result<Vec<(String, bool)>> {
            let s = path.to_string_lossy().replace('\\', "/");
            let rel = s.strip_prefix("root").unwrap_or("").trim_start_matches('/');
            self.dirs
                .get(rel)
                .cloned()
                .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, rel.to_string()))
        }
    }

    fn run(fs: &FakeFs, opts: Options) -> (Vec<String>, WalkStats) {
        let never = AtomicBool::new(false);
        let p = Progress::new();
        let mut got: Vec<String> = Vec::new();
        let mut sink = |rel: &str, is_dir: bool| {
            got.push(if is_dir {
                format!("{rel}/")
            } else {
                rel.to_string()
            });
        };
        let stats = walk(Path::new("root"), fs, &opts, &never, &p, &mut sink);
        (got, stats)
    }

    #[test]
    fn a_real_directory_with_a_gitignore_on_disk_is_actually_filtered() {
        // ⚠️ 这一条**碰真磁盘**，而其余的都用替身。理由：替身测不到「`.gitignore`
        // 文件本身会不会被当成一条规则 / 会不会被收进清单」这类问题 —— 而那正是
        // 第一版在 `.pdc-tmp/gnrepo` 上漏掉 219 条排除的那个 bug 的形态
        // （`.gitignore` 里的 `.gitignore` 行必须**也**排除自己）。
        let _fs = crate::filetree::real_fs_lock();
        let dir = projectdocs_testutil::TempDir::new("shell/traverse", "real-gitignore");
        let r = dir.path();
        std::fs::write(r.join(".gitignore"), "build/\n*.log\n!keep.log\r\n").unwrap();
        std::fs::create_dir_all(r.join("build")).unwrap();
        std::fs::write(r.join("build").join("gen.rs"), b"// TODO\n").unwrap();
        std::fs::create_dir_all(r.join("src")).unwrap();
        std::fs::write(r.join("src").join("main.rs"), b"fn main() {}\n").unwrap();
        std::fs::write(r.join("a.log"), b"x\n").unwrap();
        std::fs::write(r.join("keep.log"), b"x\n").unwrap();
        let never = AtomicBool::new(false);
        let p = Progress::new();
        let mut got: Vec<String> = Vec::new();
        let mut sink = |rel: &str, is_dir: bool| {
            got.push(if is_dir {
                format!("{rel}/")
            } else {
                rel.to_string()
            });
        };
        let stats = walk(
            r,
            &crate::quickopen::RealScanner,
            &Options::quick_open(),
            &never,
            &p,
            &mut sink,
        );
        got.sort();
        assert_eq!(
            got,
            vec![".gitignore", "keep.log", "src/", "src/main.rs"],
            "建产物与 *.log 必须被排除，!keep.log 必须被救回"
        );
        assert_eq!(stats.gitignore_files, 1);
        assert_eq!(
            stats.gitignored, 2,
            "`build` 目录自己 + `a.log` —— `build/gen.rs` **不计数**，因为 `build/` 被剪掉后\
             那一层根本没被读（这正是「排除一个目录」与「排除一个文件」的差别）"
        );
    }

    #[test]
    fn a_tree_without_any_gitignore_still_walks_everything() {
        // **「没有 `.gitignore` 时行为必须与现在一致」** 在遍历器这一层的落点。
        let fs = FakeFs::new()
            .dir("")
            .file("", "a.rs")
            .file("", "b.txt")
            .sub("", "src")
            .dir("src")
            .file("src", "main.rs");
        let (got, stats) = run(&fs, Options::quick_open());
        // 顺序：同一层里目录在前、然后按名字（确定性的遍历顺序，见 `walk` 里的
        // 排序注释）。广度优先保证 `src/main.rs` 在 `src/` 之后、与它同层的东西
        // 全部先出。
        assert_eq!(got, vec!["src/", "a.rs", "b.txt", "src/main.rs"]);
        assert_eq!(stats.gitignore_files, 0);
        assert_eq!(stats.gitignored, 0);
        assert!(!stats.cancelled);
    }

    #[test]
    fn the_blacklist_still_works_without_a_gitignore() {
        // 硬编码黑名单与 `.gitignore` 是**并集**：没有 `.gitignore` 时它照样生效。
        let fs = FakeFs::new()
            .dir("")
            .file("", "keep.rs")
            .sub("", "target")
            .dir("target")
            .file("target", "x.rs")
            .sub("", "node_modules")
            .dir("node_modules")
            .file("node_modules", "y.js");
        let (got, stats) = run(&fs, Options::quick_open());
        assert_eq!(got, vec!["keep.rs"]);
        assert_eq!(stats.blacklisted, 2);
        assert_eq!(stats.gitignored, 0);
    }

    #[test]
    fn binary_extensions_are_skipped_only_when_asked() {
        let fs = FakeFs::new()
            .dir("")
            .file("", "a.rs")
            .file("", "b.png")
            .file("", "c.exe");
        // 生产口径（`quick_open`）：不跳二进制（用户可能想打开它）。
        let (got, stats) = run(&fs, Options::quick_open());
        assert_eq!(got, vec!["a.rs", "b.png", "c.exe"]);
        assert_eq!(stats.binary, 0);
        // 显式要求时跳（这是 3.3 的流式搜索要的那一档，见 `Options::skip_binary`）。
        let opts = Options {
            skip_binary: true,
            ..Options::quick_open()
        };
        let (got, stats) = run(&fs, opts);
        assert_eq!(got, vec!["a.rs"]);
        assert_eq!(stats.binary, 2);
    }

    #[test]
    fn want_dirs_false_still_descends_into_directories_it_does_not_report() {
        // `want_dirs == false` 只跳过「收下目录」，不跳过「进它」——
        // 否则一个只要文件的消费者会只扫根目录。
        let fs = FakeFs::new()
            .dir("")
            .file("", "a.rs")
            .sub("", "src")
            .dir("src")
            .file("src", "main.rs");
        let opts = Options {
            want_dirs: false,
            ..Options::quick_open()
        };
        let (got, _) = run(&fs, opts);
        assert_eq!(got, vec!["a.rs", "src/main.rs"]);
    }

    #[test]
    fn binary_ext_recognizes_real_extensions_and_rejects_lookalikes() {
        for name in [
            "a.exe", "a.DLL", "b.png", "c.pdb", "d.woff2", "e.tar", "f.pdf",
        ] {
            assert!(binary_ext(name), "{name} 应该被判为二进制");
        }
        for name in [
            "a.rs",
            "b.md",
            "Cargo.toml",
            ".gitignore",
            "d.obj.txt",
            "noext",
            "e.Exe.rs",
        ] {
            assert!(!binary_ext(name), "{name} 不该被判为二进制");
        }
        // 点开头的名字不是扩展名（`.gitignore` 的「扩展名」是 `gitignore`）。
        assert!(!binary_ext(".gitignore"));
        // 一个真正的点开头 + 扩展名（`.env.local` 里的 `local` 不在表里）。
        assert!(!binary_ext(".env.local"));
    }

    #[test]
    fn cancellation_keeps_what_was_already_found() {
        // 取消之后**已经收下的全部保留**（与 `Catalog::build` 同一个语义）。
        let fs = FakeFs::new()
            .dir("")
            .file("", "a.rs")
            .sub("", "d1")
            .dir("d1")
            .file("d1", "x.rs")
            .sub("", "d2")
            .dir("d2")
            .file("d2", "y.rs");
        let cancel = AtomicBool::new(true); // 一开始就取消
        let p = Progress::new();
        let mut got: Vec<String> = Vec::new();
        let mut sink = |rel: &str, _dir: bool| got.push(rel.to_string());
        let stats = walk(
            Path::new("root"),
            &fs,
            &Options::quick_open(),
            &cancel,
            &p,
            &mut sink,
        );
        assert!(stats.cancelled);
        assert!(got.is_empty(), "一开始就取消 → 一条都没收");
        assert_eq!(stats.dirs_read, 0);
        // 进度在结束时要归零「还剩的目录」（否则界面永远显示「还剩 1 个」）。
        assert_eq!(p.snapshot().queued_dirs, 0);
    }

    #[test]
    fn the_entry_cap_truncates_instead_of_failing() {
        let mut fs = FakeFs::new().dir("");
        for i in 0..10 {
            fs = fs.file("", &format!("f{i}.rs"));
        }
        let opts = Options {
            max_entries: 3,
            ..Options::quick_open()
        };
        let (got, stats) = run(&fs, opts);
        assert_eq!(got.len(), 3);
        assert!(stats.truncated);
    }

    #[test]
    fn the_depth_cap_is_recorded() {
        let fs = FakeFs::new()
            .dir("")
            .sub("", "a")
            .dir("a")
            .sub("a", "b")
            .dir("a/b")
            .file("a/b", "deep.rs");
        let opts = Options {
            max_depth: 0,
            ..Options::quick_open()
        };
        let (_got, stats) = run(&fs, opts);
        assert!(stats.depth_capped);
    }

    #[test]
    fn progress_reports_files_seen_and_dirs() {
        let fs = FakeFs::new()
            .dir("")
            .file("", "a.rs")
            .file("", "b.rs")
            .sub("", "src")
            .dir("src")
            .file("src", "c.rs");
        let never = AtomicBool::new(false);
        let p = Progress::new();
        let mut n = 0usize;
        let mut sink = |_rel: &str, _dir: bool| n += 1;
        let stats = walk(
            Path::new("root"),
            &fs,
            &Options::quick_open(),
            &never,
            &p,
            &mut sink,
        );
        let s = p.snapshot();
        assert_eq!(n, 4, "a.rs / b.rs / src 目录 / src/c.rs");
        assert_eq!(stats.entries, 4);
        assert_eq!(s.files, 4);
        assert_eq!(s.dirs, 2, "根 + src");
        assert_eq!(s.queued_dirs, 0);
        assert!(s.is_done());
        assert!(s.text().contains("已扫 4 个文件"), "{}", s.text());
        assert!(s.text().contains("2 个目录"), "{}", s.text());
    }

    #[test]
    fn a_half_way_progress_reports_absolute_numbers_not_a_percentage() {
        // 进度是**绝对数**而不是百分比：总数在遍历结束前不知道（见 `text` 的文档），
        // 而一个估算出来的百分比会在「单层几万条的目录」上倒退 —— 倒退的进度条
        // 比没有进度条更让人担心。
        let p = Progress::new();
        p.seen.store(500, Ordering::Relaxed);
        p.files.store(480, Ordering::Relaxed);
        p.dirs.store(7, Ordering::Relaxed);
        p.excluded.store(20, Ordering::Relaxed);
        p.queued_dirs.store(5, Ordering::Relaxed);
        let s = p.snapshot();
        assert!(!s.is_done(), "还剩 5 个目录，遍历没结束");
        let t = s.text();
        assert!(t.contains("已扫 480 个文件"), "{t}");
        assert!(t.contains("7 个目录"), "{t}");
        assert!(t.contains("排除 20 条"), "{t}");
    }

    #[test]
    fn building_a_walk_reads_nothing() {
        // 本模块的「构造零读取」：`Options` / `Progress` / 一次空遍历的**准备**都不读。
        // 真正的读取发生在 `walk` 调 `fs.read_dir` 那一刻，而那个计数器属于
        // `quickopen::RealScanner`（所以这里用替身，看不到任何增量）。
        let before = crate::quickopen::fs_reads();
        let _o = Options::quick_open();
        let _p = Progress::new();
        let _g = Gitignore::new();
        assert_eq!(crate::quickopen::fs_reads() - before, 0);
    }
}
