//! 按工作区保存的阅读会话：标签、活动项、光标、滚动、侧栏与折叠。
//!
//! 版本 2 使用带标签的 UTF-8 文本；旧的 `active N + 每行路径` 仍可读取。
//! 每个工作区有独立文件，最近工作区另有原子写入的指针。输入文件、标签数和折叠数
//! 都有硬上限；损坏输入按没有会话处理，不用半截状态启动。
//!
//! # **切片 E1**：多根会话
//!
//! 会话在 `workspace` 行之后可以带若干 `root <路径>` 行（**只有多根时才写**）：
//!
//! ```text
//! version 2
//! workspace F:\srcs\main            ← 主根（最近文件键 / 会话文件名只认它）
//! root F:\srcs\main                 ← E1：完整根列表，第一行 = workspace
//! root F:\srcs\shared
//! active 0
//! …
//! ```
//!
//! ## 兼容策略（与 `bookmarks` / `minimap` 同一条）
//!
//! - **单根会话与旧版本逐字节相同**（不写 `root` 行）；
//! - 旧版本读到多根会话时会在 `active` 之前撞到未知行 → **整份拒绝** → 按无会话
//!   处理（回默认）。这是本项目既有的兼容纪律：宁可整份不用，也不拿半截状态启动；
//! - 新版本读旧单根会话：没有 `root` 行 → `roots` 为空 → 主根就是 `workspace`。
//!
//! ## 上界
//!
//! 根列表最多 [`MAX_ROOTS`] 条（与 `workspace::MAX_ROOTS` 同值）：超过就**整份拒绝**
//! （一个 10 万行的会话文件不该被解析进去）。解析时还要求第一行 `root` 与
//! `workspace` 相同 —— 两者不一致说明文件被改坏或来自不兼容的版本。

use std::path::{Path, PathBuf};

pub const VERSION: u64 = 2;
pub const MAX_TABS: usize = 20;
pub const MAX_FOLDS_PER_TAB: usize = 512;
pub const MAX_FOLDS_TOTAL: usize = 4096;
/// **切片 A3**：每个标签最多恢复多少条书签（与 `bookmark::MAX_BOOKMARKS` 同值）。
pub const MAX_BOOKMARKS_PER_TAB: usize = 512;
/// **切片 E1**：会话里最多恢复多少个顶层根（与 `workspace::MAX_ROOTS` 同值）。
pub const MAX_ROOTS: usize = 16;
pub const MAX_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Position {
    pub anchor: u64,
    pub head: u64,
    pub top_line: u64,
    pub top_segment: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Session {
    pub workspace: PathBuf,
    /// **切片 E1**：完整根列表（`roots[0]` = `workspace`）。空 = 旧单根会话。
    ///
    /// 空与非空在语义上是同一件事的两种写法（单根时省掉，逐字节兼容旧版本）；
    /// 读取方统一用 [`Session::root_list`]。
    pub roots: Vec<PathBuf>,
    pub paths: Vec<PathBuf>,
    pub active: usize,
    pub positions: Vec<Position>,
    /// 每个标签里折叠标题的 0 基行号；比节点下标更能承受外部内容变化。
    pub folds: Vec<Vec<u64>>,
    /// **切片 A3**：每个标签里书签的 0 基行号（可选行，旧会话读成空）。
    ///
    /// # 为什么存行号而不是字节偏移
    ///
    /// 跨进程的字节偏移只在「文件一个字节都没变」时才有意义；行号更能承受
    /// 外部改动。读回时夹到实际行数，越界的丢掉（`bookmark::Set::from_lines`）。
    pub bookmarks: Vec<Vec<u64>>,
    pub tree_open: bool,
    pub outline_open: bool,
    pub preview_open: bool,
    /// **切片 F1（ROADMAP §4.6）**：每个标签是否置顶（与 `paths` 同序）。
    ///
    /// # 为什么缺省是「空」（而不是 `vec![false; n]`）
    ///
    /// 空 = 旧会话 / 没有置顶标签，两者语义相同（都按未置顶处理）。序列化时
    /// **只写置顶的**（`pin 1`），于是「没有置顶标签的会话」与旧版本**逐字节
    /// 相同**，旧版本读到带 `pin` 行的新会话会按既有策略整份拒绝（回默认）——
    /// 与 `bookmarks` / `minimap` 同一条兼容纪律。
    ///
    /// 读取方统一用 [`Session::is_pinned`]（越界 = 未置顶）。
    pub pins: Vec<bool>,
    /// **切片 H3**：minimap 开关。
    ///
    /// # 为什么缺省是 `true`（而 `Default` 派生的是 `false`）
    ///
    /// 设置项 `minimap` 缺省为开。旧会话没有这一行时按**开**处理（与设置缺省一致）；
    /// 只有用户真的关过，才写一行 `minimap 0`。于是：
    /// - 默认会话与旧版本**逐字节相同**（不会因为多一行让旧版本拒绝整份会话）；
    /// - 关过 minimap 的会话被旧版本读到 `minimap` 行会整份拒绝（回默认），
    ///   与 `bookmarks` 的兼容策略同一条。
    pub minimap_open: bool,
}

impl Session {
    pub fn position(&self, index: usize) -> Position {
        self.positions.get(index).copied().unwrap_or_default()
    }

    pub fn folded_lines(&self, index: usize) -> &[u64] {
        self.folds.get(index).map(Vec::as_slice).unwrap_or(&[])
    }

    /// **切片 F1**：第 `index` 个标签是否置顶（越界 / 旧会话 = 未置顶）。
    pub fn is_pinned(&self, index: usize) -> bool {
        self.pins.get(index).copied().unwrap_or(false)
    }

    /// **切片 E1**：这次会话要恢复的根列表（单根会话 = `[workspace]`）。
    ///
    /// 返回借用而不是克隆：调用方大多只需要比较或逐个读。
    pub fn root_list(&self) -> Vec<&Path> {
        if self.roots.is_empty() {
            if self.workspace.as_os_str().is_empty() {
                Vec::new()
            } else {
                vec![self.workspace.as_path()]
            }
        } else {
            self.roots.iter().map(PathBuf::as_path).collect()
        }
    }
}

/// 旧版默认文件；只用于兼容没有工作区键的历史会话。
pub fn file() -> Option<PathBuf> {
    Some(base()?.join("session.txt"))
}

fn base() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(directory) = crate::test_support::directory("session") {
        return Some(directory);
    }
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("ProjectDocs"))
}

pub(crate) fn directory() -> Option<PathBuf> {
    Some(base()?.join("sessions"))
}

/// **ROADMAP 切片 E2**：命名会话的目录（`sessions\named\`）。
///
/// 命名会话与按工作区自动保存的会话**物理隔离**：自动会话是
/// `sessions\<工作区哈希>.txt` 与 `sessions\last.txt`，命名会话全部在
/// `sessions\named\` 下。这样「命名会话数量上限 / 列表」永远不会把自动会话文件
/// 算进去，命名会话也不会覆盖某个工作区的自动快照。
pub fn named_directory() -> Option<PathBuf> {
    Some(directory()?.join("named"))
}

fn last_file() -> Option<PathBuf> {
    Some(directory()?.join("last.txt"))
}

fn workspace_key(root: &Path) -> String {
    let text = root.to_string_lossy().replace('/', "\\");
    #[cfg(windows)]
    let text = text.to_lowercase();
    let mut hash = 0xcbf29ce484222325u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}.txt")
}

pub fn file_for(root: &Path) -> Option<PathBuf> {
    Some(directory()?.join(workspace_key(root)))
}

pub fn text(session: &Session) -> String {
    let mut out = format!(
        "version {VERSION}\nworkspace {}\n",
        session.workspace.to_string_lossy(),
    );
    // **切片 E1**：多根时才写根列表（单根与旧版本逐字节相同）。
    // 第一行 root 必须等于 workspace（解析器会核对）。
    if session.roots.len() > 1 {
        for root in session.roots.iter().take(MAX_ROOTS) {
            out.push_str("root ");
            out.push_str(&root.to_string_lossy());
            out.push('\n');
        }
    }
    out.push_str(&format!(
        "active {}\ntree {}\noutline {}\npreview {}\n",
        session.active,
        u8::from(session.tree_open),
        u8::from(session.outline_open),
        u8::from(session.preview_open),
    ));
    // **切片 H3**：minimap 关着时才写（缺省开 —— 不写 = 开，旧版本也能读）。
    if !session.minimap_open {
        out.push_str("minimap 0\n");
    }
    let mut fold_budget = MAX_FOLDS_TOTAL;
    for (index, path) in session.paths.iter().take(MAX_TABS).enumerate() {
        out.push_str("tab ");
        out.push_str(&path.to_string_lossy());
        out.push('\n');
        let position = session.position(index);
        out.push_str(&format!(
            "position {} {} {} {}\n",
            position.anchor, position.head, position.top_line, position.top_segment
        ));
        out.push_str("folds ");
        let mut written = 0usize;
        for line in session
            .folded_lines(index)
            .iter()
            .take(MAX_FOLDS_PER_TAB.min(fold_budget))
        {
            if written > 0 {
                out.push(',');
            }
            out.push_str(&line.to_string());
            written += 1;
        }
        fold_budget -= written;
        out.push('\n');
        // **切片 A3**：书签（可选行）。**空表不写**，这样没有书签的会话与旧版本
        // 逐字节相同；只有真的用了书签，旧版本才会因未知行拒绝整份会话。
        let lines: Vec<u64> = session
            .bookmarks
            .get(index)
            .map(|lines| {
                lines
                    .iter()
                    .take(MAX_BOOKMARKS_PER_TAB)
                    .copied()
                    .collect()
            })
            .unwrap_or_default();
        if !lines.is_empty() {
            out.push_str("bookmarks ");
            for (written, line) in lines.iter().enumerate() {
                if written > 0 {
                    out.push(',');
                }
                out.push_str(&line.to_string());
            }
            out.push('\n');
        }
        // **切片 F1**：置顶（可选行）。**只写置顶的**，于是没有置顶标签的会话
        // 与旧版本逐字节相同（旧版本读到 `pin` 行会整份拒绝 —— 既有策略）。
        if session.is_pinned(index) {
            out.push_str("pin 1\n");
        }
    }
    out
}

pub fn parse(text: &str) -> Option<Session> {
    if text.starts_with("active ") {
        return parse_legacy(text);
    }
    let mut lines = text
        .lines()
        .map(|line| line.strip_suffix('\r').unwrap_or(line));
    if lines.next()?.trim() != format!("version {VERSION}") {
        return None;
    }
    let workspace = lines.next()?.strip_prefix("workspace ")?.trim_end();
    // **切片 E1**：`workspace` 之后、`active` 之前是零到多条 `root <路径>`。
    // 旧单根会话没有这些行；未知行（不是 root / active）仍整份拒绝。
    let mut roots: Vec<PathBuf> = Vec::new();
    let active = loop {
        let line = lines.next()?;
        if let Some(path) = line.strip_prefix("root ") {
            if roots.len() >= MAX_ROOTS {
                return None;
            }
            let path = path.trim_end();
            if path.is_empty() {
                return None;
            }
            roots.push(PathBuf::from(path));
            continue;
        }
        break line.strip_prefix("active ")?.trim().parse::<usize>().ok()?;
    };
    let workspace = PathBuf::from(workspace);
    if !roots.is_empty() {
        // 第一行 root 必须与 workspace 是同一个根；不一致说明会话被改坏，
        // 按「损坏输入整份拒绝」处理（与其它未知行同一条纪律）。
        if roots.first() != Some(&workspace) {
            return None;
        }
    }
    let mut session = Session {
        workspace,
        roots,
        active,
        // **切片 H3**：旧会话没有 `minimap` 行 → 缺省开（与设置项缺省一致）。
        minimap_open: true,
        ..Session::default()
    };
    let mut current: Option<usize> = None;
    let mut total_folds = 0usize;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some(value) = line.strip_prefix("tree ") {
            session.tree_open = parse_flag(value)?;
            continue;
        }
        if let Some(value) = line.strip_prefix("outline ") {
            session.outline_open = parse_flag(value)?;
            continue;
        }
        if let Some(value) = line.strip_prefix("preview ") {
            session.preview_open = parse_flag(value)?;
            continue;
        }
        // **切片 H3**：minimap 开关（可选行；缺省开）。
        if let Some(value) = line.strip_prefix("minimap ") {
            session.minimap_open = parse_flag(value)?;
            continue;
        }
        if let Some(path) = line.strip_prefix("tab ") {
            if !path.is_empty() && session.paths.len() < MAX_TABS {
                session.paths.push(PathBuf::from(path));
                session.positions.push(Position::default());
                session.folds.push(Vec::new());
                session.bookmarks.push(Vec::new());
                current = Some(session.paths.len() - 1);
            } else {
                current = None;
            }
            continue;
        }
        if let Some(value) = line.strip_prefix("position ") {
            let Some(index) = current else { continue };
            let fields: Vec<&str> = value.split_whitespace().collect();
            if fields.len() != 4 {
                return None;
            }
            session.positions[index] = Position {
                anchor: fields[0].parse().ok()?,
                head: fields[1].parse().ok()?,
                top_line: fields[2].parse().ok()?,
                top_segment: fields[3].parse().ok()?,
            };
            continue;
        }
        if let Some(value) = line.strip_prefix("folds ") {
            let Some(index) = current else { continue };
            let folds = &mut session.folds[index];
            for field in value.split(',').filter(|field| !field.is_empty()) {
                let line = field.parse::<u64>().ok()?;
                if folds.len() < MAX_FOLDS_PER_TAB && total_folds < MAX_FOLDS_TOTAL {
                    folds.push(line);
                    total_folds += 1;
                }
            }
            folds.sort_unstable();
            folds.dedup();
            continue;
        }
        if let Some(value) = line.strip_prefix("bookmarks ") {
            let Some(index) = current else { continue };
            let marks = &mut session.bookmarks[index];
            for field in value.split(',').filter(|field| !field.is_empty()) {
                let line = field.parse::<u64>().ok()?;
                if marks.len() < MAX_BOOKMARKS_PER_TAB {
                    marks.push(line);
                }
            }
            marks.sort_unstable();
            marks.dedup();
            continue;
        }
        // **切片 F1**：置顶（可选行，只对当前这个标签生效）。
        if let Some(value) = line.strip_prefix("pin ") {
            let Some(index) = current else { continue };
            if index >= session.pins.len() {
                session.pins.resize(session.paths.len(), false);
            }
            session.pins[index] = parse_flag(value)?;
            continue;
        }
        return None;
    }
    if session.paths.is_empty() {
        return None;
    }
    // 旧会话没有 `bookmarks` 行：补空表，长度与 `paths` 对齐（读取方不再判长度）。
    session.bookmarks.resize(session.paths.len(), Vec::new());
    // **切片 F1**：没有 `pin` 行的会话（旧版本 / 没有置顶标签）补成「全未置顶」。
    session.pins.resize(session.paths.len(), false);
    session.active = session.active.min(session.paths.len() - 1);
    Some(session)
}

fn parse_flag(value: &str) -> Option<bool> {
    match value.trim() {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

fn parse_legacy(text: &str) -> Option<Session> {
    let mut lines = text.lines();
    let active = lines
        .next()?
        .trim()
        .strip_prefix("active ")?
        .trim()
        .parse::<usize>()
        .ok()?;
    let paths: Vec<PathBuf> = lines
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .take(MAX_TABS)
        .collect();
    if paths.is_empty() {
        return None;
    }
    let active = active.min(paths.len() - 1);
    Some(Session {
        paths,
        active,
        // 旧格式没有 minimap 行：按缺省开。
        minimap_open: true,
        ..Session::default()
    })
}

pub fn save(session: &Session) -> bool {
    let target = if session.workspace.as_os_str().is_empty() {
        file()
    } else {
        file_for(&session.workspace)
    };
    let Some(target) = target else {
        return false;
    };
    if save_at(&target, session).is_err() {
        return false;
    }
    if session.workspace.as_os_str().is_empty() {
        return true;
    }
    last_file().is_some_and(|path| {
        write_atomic(&path, session.workspace.to_string_lossy().as_bytes()).is_ok()
    })
}

pub fn load() -> Option<Session> {
    if let Some(root) = last_file()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .map(|text| PathBuf::from(text.trim_end()))
    {
        if let Some(session) = load_for(&root) {
            return Some(session);
        }
    }
    load_legacy()
}

pub fn load_for(root: &Path) -> Option<Session> {
    load_at(&file_for(root)?)
}

pub fn load_legacy() -> Option<Session> {
    load_at(&file()?)
}

pub fn save_at(path: &Path, session: &Session) -> Result<(), String> {
    if session.paths.is_empty() {
        return Err("空会话不写盘".into());
    }
    write_atomic(path, text(session).as_bytes())
}

/// **ROADMAP 切片 E2**：把一段会话文本原子写到任意路径（命名会话的导入 / 导出
/// 与自动会话共用同一条临时文件 + 原子替换路径）。
///
/// 与 [`save_at`] 的区别只有「写什么」：这里不重新序列化，用来保证导入 / 导出的
/// 文本与内部格式**逐字相同**（复制一份会话文件再去导入，字节不变）。
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let parent = path
        .parent()
        .ok_or_else(|| "会话路径没有父目录".to_string())?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let mut name = path
        .file_name()
        .map(std::ffi::OsString::from)
        .unwrap_or_else(|| "session.txt".into());
    name.push(format!(".pdcsession.{}", std::process::id()));
    let temp = path.with_file_name(name);
    let written = (|| -> std::io::Result<()> {
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()
    })();
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temp);
        return Err(error.to_string());
    }
    projectdocs_core::save::sys::replace_file(path, &temp)
        .map(|_| ())
        .map_err(|error| error.to_string())
        .map_err(|error| {
            let _ = std::fs::remove_file(&temp);
            error
        })
}

pub fn load_at(path: &Path) -> Option<Session> {
    if std::fs::metadata(path).ok()?.len() > MAX_BYTES {
        return None;
    }
    parse(&std::fs::read_to_string(path).ok()?)
}

#[cfg(test)]
mod tests;
