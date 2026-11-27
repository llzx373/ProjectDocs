//! **P4**：上次会话的标签列表（`restore_session`）。
//!
//! # 存什么、不存什么
//!
//! 只存**文件路径 + 活动标签下标**：这两样决定了「下次启动看到哪些标签、停在哪一个」。
//! 光标位置暂不恢复（它要按字节偏移存、还要在文件被外部改短时夹回来）—— 页面与
//! README 都如实这么写。
//!
//! # 格式
//!
//! ```text
//! active 1
//! C:\a\main.rs
//! C:\b\lib.rs
//! ```
//!
//! 第一行说活动标签，其余一行一个路径。路径里不会有 `\n`（Windows 文件名非法），
//! 所以「一行一个」不是猜想。解析失败的整份会话按「没有会话」处理 —— 启动时宁可
//! 少恢复几个标签，也不要因为一行坏数据把它后面的都不恢复。

use std::path::{Path, PathBuf};

/// 一次会话最多记多少个标签（防止手扩的会话文件把启动拖成 N 次 IO）。
pub const MAX_TABS: usize = 20;

/// 一次会话。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Session {
    /// 打开过的文件（按标签顺序）。
    pub paths: Vec<PathBuf>,
    /// 活动标签下标（越界时解析阶段夹回来）。
    pub active: usize,
}

/// 会话文件路径：`%LOCALAPPDATA%\ProjectDocs\session.txt`。
pub fn file() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(
        PathBuf::from(base)
            .join("ProjectDocs")
            .join("session.txt"),
    )
}

/// 会话 → 文件文本。
pub fn text(session: &Session) -> String {
    let mut out = format!("active {}\n", session.active);
    for p in session.paths.iter().take(MAX_TABS) {
        out.push_str(&p.to_string_lossy());
        out.push('\n');
    }
    out
}

/// 文件文本 → 会话；不合法（没有路径 / 第一行不是 `active N`）→ `None`。
pub fn parse(text: &str) -> Option<Session> {
    let mut lines = text.lines();
    let head = lines.next()?.trim();
    let active = head.strip_prefix("active ")?.trim().parse::<usize>().ok()?;
    let mut paths: Vec<PathBuf> = lines
        .map(str::trim_end)
        .filter(|l| !l.is_empty())
        .map(PathBuf::from)
        .take(MAX_TABS)
        .collect();
    if paths.is_empty() {
        return None;
    }
    paths.truncate(MAX_TABS);
    Some(Session {
        active: active.min(paths.len() - 1),
        paths,
    })
}

/// 写会话（先写临时文件再改名，失败保持旧文件）。
pub fn save(session: &Session) -> bool {
    match file() {
        Some(path) => save_at(&path, session).is_ok(),
        None => false,
    }
}

/// 从默认位置读会话。
pub fn load() -> Option<Session> {
    let path = file()?;
    load_at(&path)
}

/// [`save`] 的可注入版本（测试用临时目录）。
pub fn save_at(path: &Path, session: &Session) -> Result<(), String> {
    if session.paths.is_empty() {
        return Err("空会话不写盘".into());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text(session)).map_err(|e| e.to_string())?;
    // 同一目录内的改名在 Windows 上也是原子的（`MoveFileEx` 语义），
    // 且不会出现「读到一半的文件」。
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// [`load`] 的可注入版本。
pub fn load_at(path: &Path) -> Option<Session> {
    let text = std::fs::read_to_string(path).ok()?;
    parse(&text)
}

#[cfg(test)]
mod tests;
