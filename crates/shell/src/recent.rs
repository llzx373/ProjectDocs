//! **批次 2.4（PLAN §4 / FR-6.3）**：最近文件 —— 按**工作区**隔离、零配置可用。
//!
//! 本模块与 [`crate::quickopen`] / [`crate::chain`] 同一个形状：**纯逻辑**，零 Win32
//! 类型、零 `HWND`、零 `Document`。它只做四件事：
//!
//! | 本模块提供 | 谁用 |
//! |---|---|
//! | [`workspace_of`]：一个文件属于哪个「工作区」 | `app::record_recent_file` |
//! | [`List`]：一个有上限、按时间排序、带容错读取的内存列表 | `app::open_quick_open` |
//! | [`text`] / [`match_rows`]：接进快速打开的「无输入时的默认列表」 | `app::refresh_quick` |
//! | [`save`] / [`write`]：持久化（**自写**格式、`tmp` + `rename`） | `app` 的两条写入时机 |
//!
//! ```text
//!   Ctrl+P（空查询）                 Enter
//!        │                              │
//!        ▼                              ▼
//!   List::rank("") ──→ Vec<usize> ──→ app 打开 工作区 + 条目
//!        ▲                                       （**不进 `Catalog`**，见下）
//!        │
//!   open_quick_open 时读一次盘（首帧之后才会发生）
//! ```
//!
//! # 最重要的一条：**零配置**（NFR-3.1）压过「隔离的完整性」
//!
//! > NFR-3.1 零配置可用：不写配置文件也能正常工作。
//!
//! 本模块**没有任何配置面**：没有设置项、没有环境变量开关、没有「请先打开一个
//! 文件夹」。三条边界各自的行为都是确定的（`tests` 里各有一条断言钉住）：
//!
//! | 边界 | 本模块的行为 |
//! |---|---|
//! | **第一次运行**（`%LOCALAPPDATA%\ProjectDocs\recent\` 根本不存在） | [`List::empty`] + 一次失败得**很安静**的读（`None`），列表为空，快速打开照常工作 |
//! | **无配置**（没有配置文件、没有任何环境变量） | 不需要任何东西：目录路径由 [`recent_dir`] 按与 `recovery` 相同的回退链算出来 |
//! | **只有一个文件**（`editor a.txt`，用户没按过 `Ctrl+B`） | 工作区 = `a.txt` 的父目录（[`workspace_of`] 的第一条规则），条目只有一条，或一条都没有 |
//!
//! 也就是说：**最近文件永远只是「锦上添花」的一层**。它读不出来就是空列表，
//! 写不进去就当没写 —— 任何一条路径都不会让「打开一个文件」失败。
//!
//! # 「工作区」的定义：选方案 (a)，且**不需要用户做任何事**
//!
//! 候选（见任务书）：
//!
//! | 方案 | 问题 |
//! |---|---|
//! | (a) 文件树根优先，否则文件所在目录 | **无**（本模块选的） |
//! | (b) 一律文件所在目录 | 用户按了 `Ctrl+B` 看到的是仓库根，而最近文件却按 `src/`、`crates/` 各自分家 —— 界面上两个「同一个项目」的证据互相矛盾 |
//! | (c) 向上找 `.git` | 没有 git 的目录（本机真实存在：`F:\tmp`、`D:\扫描件`）必须降级，而降级规则又要定义一遍；而且**它要多读目录**（不碰启动路径的前提下只能惰性读），换来的是「`.git` 卷积里有个 `.git`」这类边界 |
//!
//! 所以：
//!
//! ```text
//! 工作区 = 有文件树时：树根（用户按 Ctrl+B 时**已经**读过那一层，不新增任何 IO）
//!          没有树时：  当前文档的父目录（与 workspace_root_for_tree 逐字同一条规则）
//! ```
//!
//! 关键点是**两者相等**：`workspace_root_for_tree` 本来就是「当前文档的父目录」，
//! 而 `toggle_sidebar` 用它当树根。于是 (a) 与 (b) 在「用户按过 `Ctrl+B`」这个
//! 唯一会分叉的情形下也**给出同一个值** —— 而「树根」这一条读的是运行期事实
//! （将来加了「打开文件夹」才真的会不同）。
//!
//! 缺省文档（双击启动、没有路径）时，工作区退到 `current_dir()` —— 与
//! `workspace_root_for_tree` 的最后一条回退相同。**这一步不读盘**。
//!
//! # 存储位置：复用 `recovery` 的那一套约定，**不另造目录**
//!
//! ```text
//! %LOCALAPPDATA%\ProjectDocs\
//!     ├── backup\                          ← recovery（2.1 之前就有）
//!     │     report.txt.a1b2c3d4.20261124-153012.1234.pdcbak
//!     └── recent\                          ← 本模块
//!           w-7f3a1c20.txt                 ← 一个工作区一个文件
//! ```
//!
//! 理由与 `recovery` 逐条相同（每用户的、不需要管理员、不会被磁盘清理扫掉、
//! **不在用户的工程目录里**所以不污染 Git）。**不另造**顶层目录的额外理由：
//! 用户想清掉本程序留下的东西时，只需要删 `ProjectDocs\` 一个目录。
//!
//! ## 与崩溃备份 / 侧车的关系
//!
//! | 邻居 | 在哪 | 会不会互相干扰 |
//! |---|---|---|
//! | 崩溃备份 `.pdcbak` | `%LOCALAPPDATA%\ProjectDocs\backup\`（**子目录**） | 不会：不同目录。`recovery::discard_in` 只删 `backup_dir()` 里 `parse_backup_name` 认得的名字 |
//! | 侧车 `.pdindex` | **目标文件旁边**（用户的工程目录里） | 不会：位置完全不同，双方的代码路径没有任何交集 |
//! | 测试临时文件 | `.pdc-tmp/` | 不会：测试**一律**通过 [`write`] / [`load`] 的 `dir` 参数重定向，从不碰真实的 `%LOCALAPPDATA%` |
//!
//! 文件名是 `w-<8 位十六进制>.txt`：`w-` 前缀让它在目录里一眼可辨（与 `.pdcbak`
//! 承担同一个职责），8 位是**工作区路径**的 FNV-1a（**直接复用**
//! [`crate::recovery::path_hash`]，不复制实现 —— 换工具链也不会变）。
//!
//! # 格式：纯文本，一行一条 —— 以及为什么不做 JSON
//!
//! ```text
//! F:\srcs\ProjectDocs\src\main.rs
//! F:\srcs\ProjectDocs\Cargo.toml
//! ```
//!
//! - **第一行 = 最近的一个**。这样「读」不需要解析任何结构：按行切、取前
//!   [`MAX_ENTRIES`] 条。
//! - 一条路径里不会有 `\n`（Windows 文件名里非法），所以「一行一条」不是猜想。
//!   反方向的风险（损坏的字节被误当成额外两条）由格式自己的**拒绝规则**处理。
//! - **不用 JSON**：零依赖意味着要自己写一个 JSON 读取器，而它要处理的边界
//!   （转义、深度、数字）一件都不比这个格式少 —— 收益是「别人也能读」，而这个
//!   文件没有第二个读者。纯文本还有一个实际好处：用户能 `type` 它、能一眼看出
//!   自己打开过什么。
//!
//! # 损坏容错（文件被截断 / 写到一半断电 / 用户手改坏了）
//!
//! 三条规则，**一条都不会 panic、一步都不会阻塞打开**：
//!
//! 1. **写用 `tmp` + 改名**。写到 `w-xxx.txt.tmp` 再 `rename` 过去 ——
//!    `rename` 在同一卷上是原子的，于是「读者看到的要么是旧全文、要么是新全文」，
//!    不存在「半个文件」。[`recovery`] 刻意**不做**这一步（理由见那个模块：
//!    备份的读者是下次启动的我们、最坏情形只是丢一份备份），而这里的读者是
//!    **每一次按 `Ctrl+P`**，且写坏之后下一个文件就再也记不进去（列表被当成空的）
//!    —— 代价不对等，所以这里做。
//! 2. **读只认能认的行**。空行、含控制字符的行、不是绝对路径的行、超过
//!    [`MAX_LINE_CHARS`] 的行 —— 一律**丢掉**，剩下的照用。于是「文件末尾被截断
//!    到半个路径」只会少一条，不会少全部。
//! 3. **读失败就是空列表**（`None`），不是错误。文件不存在、目录不存在、权限被拒、
//!    内容是乱码 —— 四种情形在调用方看起来完全一样：**没有最近文件**。
//!    这与 `recovery::find_for` 的「`Option` 而不是 `Result`」同一条判断：
//!    一个「顺带」的功能不该有一条能显示给用户的错误路径。
//!
//! # 上限与淘汰
//!
//! [`MAX_ENTRIES`] = **30**。依据：快速打开一屏 12 行，30 条正好是「翻两屏半」；
//! 而最近文件的价值在**前 5 条**，30 条之后的命中率极低。超过上限时，
//! [`List::touch`] 与 [`parse`] 都**保留最新的 30 条**（第一行最新）。
//!
//! 淘汰规则只有一条：**最久没碰过的先出**（本模块不按路径分优先级 —— 那需要
//! 一套「常用文件」启发式，而那是另一个功能）。
//!
//! # 两份列表合并（`app::record_recent_in` 每次「换工作区」时）
//!
//! 读盘得到的是「上次写盘时的顺序」，而内存里可能有**还没写盘**的条目（一次失败
//! 的 `write`），或另一个窗口刚写进去的条目。所以读盘之后是**合并**
//! （[`List::merged`]）而不是替换：磁盘顺序在前，内存独有的接在后面，
//! 再 `touch` 当前这个文件。直接替换的实际后果是「打开过的文件不在最近列表里」，
//! 而且完全没有报错 —— 那是最难查的一类缺陷，所以这条规则必须显式写在代码里。
//!
//! # 已不存在的文件：静默跳过，但**只在读的那一刻**判
//!
//! 需求问的是「显示为灰色还是静默跳过」。本模块选**静默跳过**，三条理由：
//!
//! 1. 判断一个条目还在不在要 `metadata()`，而**每按一次 `Ctrl+P` 就查 30 次**是
//!    可以接受的（30 次 stat < 1 ms），但**每帧**查就不行 —— 所以它只在
//!    [`List::load`] 里做一次，不在 [`List::rank`] 里做。
//! 2. 「灰色」需要一个「它其实还在、只是打不开」的语义，而删除、改名、断开的
//!    网络驱动器、没插的 U 盘在用户眼里是同一件事。显示一条点不开的灰行，
//!    会让「最近文件」这个列表的可信度整体下降。
//! 3. **跳过不等于遗忘**：条目仍然留在文件里（只是这一次不显示）。用户在别的
//!    机器/别的盘上临时看不到某个条目，不**应该**把记录删掉 —— 那是一次
//!    无可挽回的信息丢失（下一次 [`List::touch`] 之前它就没了）。
//!
//! 所以：**读时跳过（不显示），写时保留（不抹除）**。两者都是可测的。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use crate::recovery::path_hash;

/// 一个工作区最多记几条。
///
/// 依据见模块文档的「上限与淘汰」：快速打开一屏 12 行，30 条 = 两屏半；
/// 30 之后命中率极低，而列表越长读盘与 `stat` 的代价越大（每次 `Ctrl+P` 一次）。
/// 最近文件条数的缺省值（设置项 `recent.max` 的范围是 1–50）。
pub const MAX_ENTRIES: usize = 30;

/// 设置项 `recent.max` 的当前值（启动装一次；改设置立即生效）。
///
/// # 为什么是进程级
///
/// [`parse`] / [`List::touch`] 在**打开文件 / 写最近列表**时调用，它们拿不到
/// `WindowRun`；每开一个文件读一遍 `settings.txt` 会把「打开」变成 IO ×2。
static MAX_ENTRIES_SETTING: AtomicUsize = AtomicUsize::new(MAX_ENTRIES);

/// 当前最近文件条数（夹在 1–50）。
pub fn max_entries() -> usize {
    clamp_max(MAX_ENTRIES_SETTING.load(Ordering::Relaxed))
}

/// 把条数夹进 1–50（纯函数；`max_entries` 与 `set_max_entries` 共用）。
pub fn clamp_max(n: usize) -> usize {
    n.clamp(1, 50)
}

/// 装当前最近文件条数。
pub fn set_max_entries(n: usize) {
    MAX_ENTRIES_SETTING.store(clamp_max(n), Ordering::Relaxed);
}

/// 一行最多记多少个字符。
///
/// Windows 的经典路径上限是 260，`\\?\` 长路径上限是 32767。取 4096 是为了让
/// 「一条被写坏的超长垃圾行」不会把整个文件变成一条巨型字符串 —— 更长的行
/// 直接丢掉（一条 32767 字符的真路径因此不被支持，那是刻意接受的边界：
/// 本项目的其它地方（侧车、备份文件名）也都在这个量级）。
pub const MAX_LINE_CHARS: usize = 4096;

/// 本模块至今读了几次**最近文件**（进程级计数，`--startup-probe` 也会印它）。
///
/// # 为什么另起一个计数器，而不是并进 `filetree` / `quickopen` / `chain` 的
/// 前三者数的是「目录项」与「文件内容」，本模块数的是**一个自己写的文件**。
/// 合成一个会让「启动一个目录项都没读」这条既有断言在有人加了最近文件读之后
/// 变成一句假话（它的增量会变成 1，而原因与那三条断言要防的东西无关）。
/// 分开之后，四条断言各管各的，互不牵连。
pub(crate) static RECENT_READS: AtomicU64 = AtomicU64::new(0);

/// 本模块至今读了几次最近文件。
pub(crate) fn reads() -> u64 {
    RECENT_READS.load(Ordering::Relaxed)
}

/// 让**所有**碰 [`RECENT_READS`] 的测试串行 —— 它是进程级计数器。
///
/// # 为什么需要它（与 `filetree::real_fs_lock` / `outline::outline_reads_lock` 同一个坑）
///
/// 断言的是差**恰好等于**某个数（`main::tests` 那条启动断言要求是 0）。`cargo test`
/// 默认多线程，同一时刻另一个测试读一次最近列表，它就会变成「多 1」。
///
/// 本模块自己的测试大多走 `load(dir, ws)` / `write(dir, ws, list)` 这类**显式带目录**
/// 的函数（见 `recent/tests.rs` 的模块文档），它们不碰 `recent_dir()`、也**不经过**
/// 那个会自增的出口 —— 所以这里唯一的打扰方是 `app` / `main` 里走真实路径的那几条。
/// 规则仍然写在这里一处：**谁碰这个计数器，谁拿这把锁**。
#[cfg(test)]
pub(crate) fn reads_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

// ══════════════════════════════════════════════════════════════════════
// 1. 工作区
// ══════════════════════════════════════════════════════════════════════

/// **一个文件属于哪个工作区** —— 本模块对 FR-6.3「按工作区隔离」的全部定义。
///
/// # 参数为什么是这三样
///
/// - `file`：被打开/保存的那个文件的**完整路径**。取它的父目录 —— 这是
///   「用户刚刚指过这里」最可靠的信号（`workspace_root_for_tree` 的文档里有
///   同一段论证：进程的工作目录不可信，资源管理器双击时它可能是 `System32`）。
/// - `tree_root`：文件树的根（`Ctrl+B` 打开过才有）。**优先用它** —— 用户
///   显式说过「这个项目在这里」，那比从一个文件名倒推更权威。
/// - `cwd`：前两条都算不出来时的兜底（缺省文档）。由调用方传，**不在本函数里
///   读 `current_dir()`** —— 那是一次系统调用，而本函数要被测试大量调用。
///
/// # 为什么缺省文档时**不**返回 `None`
///
/// 「双击启动、没有文件」时返回 `cwd` 看似武断，但它比「没有工作区」好：
/// 后者会让「最近文件」在用户保存一个新文件之前完全不可用（一个**看起来**
/// 坏掉的功能）。而 `cwd` 在那种情形下正是用户下次会打开的地方。
#[cfg(test)]
pub fn workspace_of(file: Option<&Path>, tree_root: Option<&Path>, cwd: &Path) -> PathBuf {
    if let Some(root) = tree_root.filter(|p| !p.as_os_str().is_empty()) {
        return root.to_path_buf();
    }
    if let Some(dir) = file
        .and_then(|f| f.parent())
        .filter(|p| !p.as_os_str().is_empty())
    {
        return dir.to_path_buf();
    }
    cwd.to_path_buf()
}

/// 工作区的**键**：8 位十六进制（[`path_hash`] 的同一实现）。
///
/// 大小写不敏感由 `path_hash` 保证（Windows 上 `F:\A` 与 `f:\a` 是同一个目录）。
pub fn workspace_key(workspace: &Path) -> String {
    path_hash(workspace)
}

/// 一个工作区的存储文件名：`w-<key>.txt`。
///
/// `w-` 前缀让它在 `%LOCALAPPDATA%\ProjectDocs\recent\` 里一眼可辨（与
/// `.pdcbak` / `.pdcindex` 承担同一个职责：用户想手动清理时认得出这是谁的）。
pub fn file_name(workspace: &Path) -> String {
    format!("w-{}.txt", workspace_key(workspace))
}

// ══════════════════════════════════════════════════════════════════════
// 2. 目录与读写（纯存储测试传目录；app 级测试用线程局部目录覆盖）
// ══════════════════════════════════════════════════════════════════════

/// 最近文件目录：`%LOCALAPPDATA%\ProjectDocs\recent\`（取不到时逐级回退）。
///
/// 回退链与 [`crate::recovery::backup_dir`] **逐条相同** —— 同一个程序的两份
/// 每用户数据不该住在两种位置。「取不到」的三种情形（环境变量没有 / 是空的 /
/// 目录建不出来）在这里都退到下一级，最后退到仓库内 `.pdc-tmp/recent/`
/// （测试环境、以及三处都不可写时）。
///
/// # 它**不在启动路径上**
///
/// 唯一的调用点是 `app::open_quick_open`（用户按 `Ctrl+P` 那一刻）。`main` 里的
/// `the_startup_path_never_touches_the_recent_list` 断言启动路径上 [`reads`] 的
/// 增量是 **0** —— 也就是说这个函数在启动时一次都没被调过。
pub fn recent_dir() -> PathBuf {
    #[cfg(test)]
    if let Some(dir) = crate::test_support::directory("recent.store") {
        return dir;
    }
    for key in ["LOCALAPPDATA", "APPDATA", "TEMP"] {
        if let Ok(base) = std::env::var(key) {
            if !base.is_empty() {
                let p = Path::new(&base).join("ProjectDocs").join("recent");
                if std::fs::create_dir_all(&p).is_ok() {
                    return p;
                }
            }
        }
    }
    let p = projectdocs_testutil::workspace_root()
        .join(".pdc-tmp")
        .join("recent");
    let _ = std::fs::create_dir_all(&p);
    p
}

/// 读一个工作区的最近文件列表。**任何失败都是 `None`**（= 没有最近文件）。
///
/// 损坏容错的落点：见模块文档三条规则的第 2、3 条。这里同时做两件事 ——
/// 解析（[`parse`]，纯函数）与「文件还在不在」（`metadata`，只在这一次做）。
pub fn load(dir: &Path, workspace: &Path) -> Option<List> {
    RECENT_READS.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(file_name(workspace));
    let bytes = std::fs::read(&path).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    Some(parse(&text).prune_missing())
}

/// 把一个工作区的列表写盘（`tmp` + `rename`）。失败返回错误文案。
///
/// # 为什么先写 `tmp`
///
/// 见模块文档「损坏容错」第 1 条：读者是**每一次** `Ctrl+P`，而一个被写坏的文件
/// 会让后续每一次读取都当成空列表 —— 代价不对等，所以这里值得多一次 `rename`。
///
/// `tmp` 的名字带 **pid**：两个窗口同时写同一个工作区（同一用户开了两个实例）
/// 时不会互相踩到一个 `tmp` 上 —— 最后一个 `rename` 赢，而两份内容都是合法的。
pub fn write(dir: &Path, workspace: &Path, list: &List) -> Result<usize, String> {
    if std::fs::create_dir_all(dir).is_err() {
        return Err(format!("建不出最近文件目录 {}", dir.display()));
    }
    let path = dir.join(file_name(workspace));
    let tmp = path.with_extension(format!("txt.{}.tmp", std::process::id()));
    let text = list.to_text();
    if let Err(e) = std::fs::write(&tmp, text.as_bytes()) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("写最近文件失败 {}：{e}", tmp.display()));
    }
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("替换最近文件失败 {}：{e}", path.display()));
    }
    Ok(text.len())
}

/// 删掉一个工作区的最近文件（**目前没有生产调用点**）。
///
/// # 为什么留着它
///
/// 它是「一个工作区的全部记录」的**删除**那一半 —— 与 `List` / `write` 一起构成
/// 这套存储的完整接口。没有它，将来「清除最近文件」这个命令要在别处自己拼文件名
/// （`w-<hash>.txt`），而那正是本项目反复避免的「同一条规则两处实现」。
/// 与 `quickopen::Catalog::invalidate` 同一个待遇：留在生产分支里（不计入
/// 死代码），但本批次没有 UI 调用点。
///
/// 与 `recovery::discard_in` 一样：删不掉不算错（留下一个文件不影响正确性）。
#[cfg_attr(not(test), allow(dead_code))]
#[cfg_attr(test, allow(unused))]
pub fn discard(dir: &Path, workspace: &Path) -> bool {
    std::fs::remove_file(dir.join(file_name(workspace))).is_ok()
}

/// 一行文本能不能被当成一条记录。
///
/// # 为什么判得这么严
///
/// 这是一个**由我们自己写、但可能被截断/手改坏**的文件。判据的每一半都在挡一种
/// 具体的坏法：
///
/// - 空行 / 全是空白：截断恰好落在换行上。
/// - 含控制字符：二进制垃圾（`\r` 单独出现也算 —— 我们写的是 `\n`，一行里
///   出现 `\r` 说明它被别的程序改过）。
/// - 不是绝对路径：半个路径（`F:\srcs\Proj` 被截断成 `roj\a.rs`）不可能是
///   一个真文件，而它会占掉 30 条里的一条，且 `prune_missing` 要它一次 `stat`。
/// - 过长：见 [`MAX_LINE_CHARS`]。
fn valid_line(line: &str) -> Option<&str> {
    if line.is_empty() || line.len() > MAX_LINE_CHARS {
        return None;
    }
    if line.chars().any(|c| c.is_control()) {
        return None;
    }
    let p = Path::new(line);
    if !p.is_absolute() {
        return None;
    }
    Some(line)
}

/// 解析一份最近文件文本（**纯函数**：不碰磁盘，所以容错规则可以逐条测）。
///
/// 顺序 = 文件里的顺序（第一行最新）；超过 [`MAX_ENTRIES`] 的**只留前**
/// [`MAX_ENTRIES`] 条。重复的路径只留**最靠前**的那一次（文件坏掉之后出现两条
/// 同路径的，不该在列表里占两个位置）。
pub fn parse(text: &str) -> List {
    let mut entries: Vec<PathBuf> = Vec::new();
    let mut seen: HashMap<String, ()> = HashMap::new();
    for raw in text.lines() {
        let line = raw.trim();
        let Some(ok) = valid_line(line) else {
            continue;
        };
        let key = ok.to_ascii_lowercase();
        if seen.insert(key, ()).is_some() {
            continue;
        }
        entries.push(PathBuf::from(ok));
        if entries.len() >= max_entries() {
            break;
        }
    }
    List { entries }
}

// ══════════════════════════════════════════════════════════════════════
// 3. 列表：触碰、裁剪、接进快速打开
// ══════════════════════════════════════════════════════════════════════

/// 一个工作区的最近文件（**第一条第最新**）。
///
/// # 为什么它不知道自己在哪个工作区
///
/// 因为它不需要：工作区只是「这份列表存在哪个文件里」，而本类型的全部操作
/// （触碰 / 裁剪 / 匹配 / 转文本）都与那个键无关。把这层知识留在调用方，
/// 本类型就能被单独构造与断言（测试里 30 条、0 条、损坏的列表都是它）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct List {
    /// 条目（绝对路径，第一条第最新）。
    entries: Vec<PathBuf>,
}

impl List {
    /// 空列表（第一次运行、以及任何读失败）。
    pub fn empty() -> Self {
        Self::default()
    }

    /// 条目数。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 空吗。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 第 `i` 条（下标越界给 `None`）。
    pub fn get(&self, i: usize) -> Option<&Path> {
        self.entries.get(i).map(|p| p.as_path())
    }

    /// 全部条目（顺序 = 第一条第最新）。
    ///
    /// 生产路径逐条读（[`List::get`] + 画出来的那几行），这个访问器给诊断与测试 ——
    /// 「列表里到底是什么、什么顺序」不该只能靠 `to_text()` 反推。
    /// 与 `filetree::Tree::root` 同一个待遇（`cfg_attr` 标注而不是删掉）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn entries(&self) -> &[PathBuf] {
        &self.entries
    }

    /// **记一次触碰**：把这个路径移到第一位（已经在了就只挪位置，不新增）。
    ///
    /// 返回 `true` 表示列表变了（调用方据此判断「要不要写盘」—— 一次没变的
    /// 触碰不必写一次盘，而写盘是这条路径上唯一的 IO）。
    ///
    /// # 比较用大小写折叠
    ///
    /// Windows 上 `F:\a.rs` 与 `f:\a.rs` 是同一个文件。用逐字比较会产生两条
    /// 记录（同一个文件在列表里出现两次，还会各占一个上限名额）。
    pub fn touch(&mut self, path: &Path) -> bool {
        if !path.is_absolute() {
            // 相对路径不记：它在下一次启动时可能指向另一个文件（进程的工作目录
            // 变了），而那正是「最近文件」最不该给出的一种结果。
            return false;
        }
        let key = path.to_string_lossy().to_ascii_lowercase();
        if let Some(i) = self.position(&key) {
            if i == 0 {
                return false;
            }
            let p = self.entries.remove(i);
            self.entries.insert(0, p);
            return true;
        }
        self.entries.insert(0, path.to_path_buf());
        // 超上限时裁掉**尾部**（最久没碰的）。`touch` 在尾部被裁掉之后
        // `to_text` 的字节数也跟着回落 —— 于是文件不会无限增长。
        self.entries.truncate(max_entries());
        true
    }

    /// 这个键（已小写）在第几位。
    fn position(&self, key: &str) -> Option<usize> {
        self.entries
            .iter()
            .position(|p| p.to_string_lossy().to_ascii_lowercase() == key)
    }

    /// **去掉已经不存在的条目**（`load` 时调一次 —— 不是每帧）。
    ///
    /// 见模块文档「已不存在的文件」：跳过、但不遗忘。所以这个方法只动**内存里
    /// 的这一份**，调用方**不**因此写盘。
    ///
    /// # 为什么用 `symlink_metadata` 而不是 `exists()`
    ///
    /// `Path::exists()` 对**坏掉的符号链接**返回 `false`（它跟的是目标）。
    /// 而一个指向不存在目标的链接仍然是一个用户可能想打开的东西（打开时报错
    /// 是可见的降级，与「它不在列表里」不同）。`symlink_metadata` 判的是「这个
    /// 名字本身在不在」—— 那才是「这条记录还有没有意义」的正确判据。
    fn prune_missing(mut self) -> Self {
        self.entries
            .retain(|p| std::fs::symlink_metadata(p).is_ok());
        self
    }

    /// 合并两份列表：`disk` 的顺序优先（它是**上次落盘**的事实），`memory` 里
    /// 有而 `disk` 里没有的条目接在后面（不能丢 —— 它们可能是**还没写盘**的，
    /// 比如一次失败的 `write`）。
    ///
    /// # 为什么这个动作必须存在
    ///
    /// `record_recent_file` 在「手上的列表属于另一个工作区」时会读一次盘。若直接
    /// **替换**内存里的列表，那么「两个窗口交替打开同一个工作区的文件」会让后
    /// 一个窗口把前一个窗口刚记下的条目覆盖掉 —— 表现是「打开过的文件不在最近
    /// 列表里」，而且完全没有报错。所以读盘 → **合并** → 再 `touch` 当前那个。
    ///
    /// 顺序：`disk` 的条目（它反映「上次写盘时的最近顺序」）全部在前，
    /// `memory` 独有的接在后面，整体截到 [`MAX_ENTRIES`]。
    pub fn merged(disk: &List, memory: &List) -> List {
        let mut out = disk.clone();
        for p in &memory.entries {
            if out.position(&p.to_string_lossy().to_ascii_lowercase()).is_none() {
                out.entries.push(p.clone());
            }
        }
        out.entries.truncate(max_entries());
        out
    }

    /// 文本形式（一行一条，`\n` 结尾；第一行最新）。
    ///
    /// 每行以 `\n` 结尾（而不是只在中间）：最后一个路径后面也有换行，于是
    /// 「文件末尾被截断」不会把最后一条变成一个没有换行的残行 —— 两种情形
    /// `parse` 都认，但一致的形式让 `/Fi` 这类工具的输出更好读。
    pub fn to_text(&self) -> String {
        let mut s = String::with_capacity(self.entries.len() * 64);
        for p in &self.entries {
            s.push_str(&p.to_string_lossy());
            s.push('\n');
        }
        s
    }

    /// **快速打开的空查询候选**：用一个模糊查询串过滤这份列表。
    ///
    /// # 打分只复用 `quickopen::score`
    ///
    /// 不新写一套匹配：本列表里的一条就是「一条绝对路径」，而 `quickopen::score`
    /// 的输入正是「路径 + 已编译的查询」。于是「快速打开里敲 `mrs` 能匹配到
    /// `main.rs`」这条体验在最近文件上也逐字成立（含大小写折叠、段首加权、
    /// 空查询时按长度排 —— 后者对最近文件不重要，因为查询为空时调用方**不**
    /// 走本函数，见 [`List::rank`]）。
    ///
    /// 返回的 `Vec` 由调用方持有并复用（与 `quickopen::rank` 同一条纪律：
    /// 每次按键分配一个几十项的 `Vec` 是热路径上的浪费）。
    ///
    /// # 它在生产路径上**没有调用点**（如实写下）
    ///
    /// 本批次把「最近文件」接成了**空查询时的默认列表**：一旦用户敲了字符，
    /// 候选就回到文件清单（那是「找这个仓库里的文件」，与「我刚才在弄哪个」是
    /// 两个问题）。所以 `refresh_quick_recent` 只用 [`List::rank`]。
    /// 这个方法留着是因为它是「过滤这份列表」的唯一实现，而测试与将来的
    /// 「非空查询也过滤最近文件」（VS Code 的行为）都会用它 ——
    /// 与 `quickopen::Catalog::invalidate` 同一个待遇。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn filter(&self, query: &str, out: &mut Vec<usize>) {
        out.clear();
        if query.trim().is_empty() {
            out.extend(0..self.entries.len());
            return;
        }
        let q = crate::quickopen::compile(query);
        let mut scored: Vec<(usize, i32)> = Vec::with_capacity(self.entries.len());
        for (i, p) in self.entries.iter().enumerate() {
            let s = p.to_string_lossy();
            if let Some(score) = crate::quickopen::score(&s, &q) {
                scored.push((i, score));
            }
        }
        // 分数降序；同分数按条目顺序（= 最近优先）。**必须有这个次级键**：
        // 否则同分数的两条在两次按键之间会互换位置（`sort_unstable_by` 对相等
        // 元素不作承诺），而用户看到的是「候选自己换了位置」。
        scored.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        out.extend(scored.into_iter().map(|(i, _)| i));
    }

    /// 空查询时的候选（= 全部条目，最近优先），上限 [`MAX_ENTRIES`]。
    ///
    /// 与 [`List::filter`] 分开是因为它们的语义不同：空查询时**没有**任何一条
    /// 该被排除（用户还没说要什么），而 `filter` 的语义是「命中才算候选」。
    /// 合起来写会让「空查询返回什么」变成一个要读 `compile` 才能回答的问题。
    #[cfg_attr(not(test), allow(unused))]
    pub fn rank(&self, out: &mut Vec<usize>) {
        out.clear();
        out.extend(0..self.entries.len());
    }
}

// ══════════════════════════════════════════════════════════════════════
// 4. 提示文案
// ══════════════════════════════════════════════════════════════════════

/// 空查询时输入条上的那一行字：`快速打开（最近文件：N 条，输入文件名片段…）`。
///
/// # 为什么把「最近文件」写进输入条
///
/// 用户按下 `Ctrl+P` 时列表里**已经有东西**。若不说明它是「最近文件」，用户会
/// 以为这是「这个仓库的全部文件」—— 于是他会奇怪为什么只有 30 条。
/// 与 [`crate::quickopen::Overlay::title`] 的分工：那一行管「有查询时」，
/// 这一行只管「查询为空且最近文件非空」那一种情形。
pub fn title(count: usize) -> String {
    format!(
        "{}最近文件 · {} 条（输入片段过滤，↑↓ 选择，Enter 打开，Esc 取消）",
        crate::quickopen::Overlay::HINT,
        count
    )
}

/// 一条候选在浮层里显示的文字：`文件名  —  完整路径`。
///
/// # 为什么两个都要
///
/// 「最近文件」的命中集常常是**不同目录的同名文件**（`a/main.rs` 与
/// `b/main.rs`）。只显示文件名时用户无法区分；只显示完整路径时一屏 12 行里
/// 文件名会被截在右边（浮层宽度不够）。于是文件名在前、路径在后 ——
/// 用户扫一眼文件名，需要区分时往右看。
///
/// 与 `quickopen::Catalog::display` 的取舍不同（那里只给绝对路径）：清单里的
/// 候选都是**同一个根**下的相对路径，绝对路径的公共前缀是冗余信息；而最近文件
/// 的条目来自任意目录，前缀本身就是唯一有用的区分信息。
pub fn row_text(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    format!("{name}  —  {}", path.display())
}

#[cfg(test)]
mod tests;
