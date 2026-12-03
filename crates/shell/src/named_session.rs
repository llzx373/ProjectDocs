//! **ROADMAP 切片 E2（§4.5）**：命名会话 —— 纯逻辑、零 Win32、零窗口状态。
//!
//! # 这一层是什么
//!
//! 「把当前标签集合存成一个有名字的会话、从列表里再加载回来、导出成一份用户指定
//! 路径的文本、再把它导入」这四件事都只面对**一个 [`session::Session`] 与磁盘**，
//! 不认识 `WindowRun`、不读 `LOCALAPPDATA` 以外的环境、不碰任何 Win32 调用。
//! `app.rs` 只负责收集当前窗口的会话（[`session_of`]）、把加载结果应用到窗口
//! （`apply_session_to_window`）和画列表 / 输入条。
//!
//! ```text
//!   app.rs（收集 / 应用）                本模块（存储与校验）             磁盘
//!   ───────────────────                ───────────────────             ────
//!   session_of(run) ───────────────→  save(name, session, overwrite) → sessions\named\<名字>.txt
//!   apply_session_to_window(..) ←───  load(name)                     ← sessions\named\<名字>.txt
//!   session_of(run) ───────────────→  write_export(path, session)    → 用户指定路径
//!   （不碰窗口）        ←────────────  import(path, name, overwrite) ← 用户指定的副本
//! ```
//!
//! # 格式：沿用 v2 文本，不另造一种
//!
//! 命名会话文件就是 `session::text` 的输出（`version 2` + `workspace` + `tab` /
//! `position` / `folds` / `bookmarks` 可选行），**不是 JSON**。导出写的就是
//! `session::text`；导入则**逐字搬运**副本的字节。
//!
//! | 动作 | 写什么 | 读什么 |
//! |---|---|---|
//! | 保存 | `session::text(session)` | — |
//! | 加载 | — | `session::parse(text)` |
//! | 导出（当前窗口） | `session::text(session)`（[`write_export`]） | — |
//! | 导入（副本） | 源文件的**原始字节**（解析 + 根校验之后） | — |
//!
//! 「复制一份会话文件再去导入」之所以必须成功，是因为导入写回的是逐字相同的
//! 字节；测试 `export_is_byte_identical_and_imports_back` 用 `std::fs::copy` 复制
//! 一个带 CRLF 的命名会话文件、再 `import` 回来，逐字节比对。
//!
//! # 名字怎么才算安全
//!
//! 名字是**用户可见的标签**，同时决定文件名（`<名字>.txt`）。下表每一条都有一
//! 条单测（`unsafe_names_are_rejected_with_visible_reasons`）：
//!
//! | 输入 | 结果 | 为什么 |
//! |---|---|---|
//! | 空 / 全空白 | [`Error::EmptyName`] | 空名字在列表里无法辨认 |
//! | 多于 [`MAX_NAME_CHARS`] 个字符 | [`Error::NameTooLong`] | 文件系统与列表都要有上界 |
//! | `< > : " / \ | ? *` 或控制字符 | [`Error::IllegalNameChar`] | Windows 文件名限制；顺带挡住 `..\x` 这类穿越 |
//! | `.` / `..` | [`Error::NameRelative`] | 任何路径穿越的根形态 |
//! | 以 `.` 结尾 | [`Error::NameTrailingDot`] | Windows 会静默去掉尾点，两个名字撞成一个文件 |
//! | `CON` / `PRN` / `AUX` / `NUL` / `COM1`–`COM9` / `LPT1`–`LPT9` | [`Error::ReservedName`] | 系统保留设备名 |
//!
//! 首尾空白先被 `trim` 掉（用户输入里最常见的手滑）；名字内部的点与空格允许
//! （`v1.2` 是合法名字）。
//!
//! # 重名：**拒绝**，除非调用方显式要求覆盖
//!
//! 纯逻辑层 [`save`] 在目标已存在且 `overwrite == false` 时返回 [`Error::Exists`]。
//! UI 第一次 `Enter` 传 `false`；输入条把原因显示出来，**再按一次 `Enter`** 才以
//! `overwrite = true` 重试。于是「覆盖」是一次明确的二次确认，而不是默认行为。
//!
//! # 上界（撞界必须可见）
//!
//! | 上界 | 值 | 撞界时 |
//! |---|---|---|
//! | 命名会话数量 | [`MAX_SESSIONS`] = 50 | 新建第 51 个 → [`Error::TooMany`]，消息里带「已有 N 个」 |
//! | 名字长度 | [`MAX_NAME_CHARS`] = 64 字符 | [`Error::NameTooLong`] |
//! | 单个会话文件字节 | `session::MAX_BYTES` = 1 MiB | 保存 / 导出 / 读取 → [`Error::TooLarge`] |
//! | 标签数 | `session::MAX_TABS` = 20 | 保存 / 导出 / 读取 / 导入 → [`Error::TooManyTabs`] |
//!
//! 「标签数」在窗口侧本来就会被 `session_of` 截到 20；这里再拒绝一次是给**导入**
//! 与直接构造 `Session` 的调用方用的：超限文本不得悄悄丢标签。
//!
//! # 目录与自动会话的隔离
//!
//! 命名会话全部在 `%LOCALAPPDATA%\ProjectDocs\sessions\named\` 下（[`session::named_directory`]）；
//! 自动会话是同一层 `sessions\` 里的 `<工作区哈希>.txt` 与 `last.txt`。
//! 两边**互不读写**：测试 `a_corrupt_import_never_touches_an_existing_session_or_the_workspace_store`
//! 与 `saving_never_touches_the_automatic_workspace_session` 守着这条。
//!
//! # 加载失败的五种可见原因
//!
//! | 情形 | 变体 | 消息里一定有 |
//! |---|---|---|
//! | 文件不存在 | [`Error::Missing`] | 「不存在」+ 完整路径 |
//! | 文本损坏 / 不是 v2 | [`Error::Corrupt`] | 「格式损坏」+ 路径 |
//! | 根目录已被删除 | [`Error::RootMissing`] | 「工作区根不存在」+ 根路径 |
//! | 旧格式没有根 | [`Error::NoRoot`] | 「没有记录工作区根」 |
//! | 超过 1 MiB | [`Error::TooLarge`] | 「超过」+ 两个数字 |
//!
//! [`Error::message`] 是这些原因唯一的出口：输入条、状态栏、面板都读它。
//!
//! # 红法（每条测试怎么失败 —— 测试名与 `named_session/tests.rs` 逐字对应）
//!
//! | 测试 | 红法 |
//! |---|---|
//! | `save_then_list_then_load_round_trips_the_whole_session` | `save` 写 JSON / 丢掉 `folds` / `list` 不读 `named` 目录 |
//! | `unsafe_names_are_rejected_with_visible_reasons` | 去掉 `/` `\` 或 `..` 的检查（路径穿越成立） |
//! | `duplicate_names_need_an_explicit_overwrite` | 忽略 `overwrite`（第一次保存就覆盖） |
//! | `missing_corrupt_oversized_and_rootless_sessions_have_distinct_reasons` | 把任一失败折成 `None` / 空消息 |
//! | `the_file_count_and_tab_count_caps_are_visible` | 去掉 [`MAX_SESSIONS`] 或 `MAX_TABS` 判断 |
//! | `export_is_byte_identical_and_imports_back` | 导入时重新 `session::text`（CRLF 副本被抹成 LF）/ 导入只校验扩展名 |
//! | `a_corrupt_import_never_touches_an_existing_session_or_the_workspace_store` | 导入先写再校验（半截文件落盘） |
//! | `saving_never_touches_the_automatic_workspace_session` | 把命名会话也写进 `sessions\last.txt` |
//!
//! 应用层的「列表出现 → 加载回来顺序 / 活动项 / 光标 / 滚动 / 折叠一致」由
//! `app.rs` 的 `named_sessions_save_then_load_restore_order_positions_folds_and_flags`
//! 守着（它需要真 `WindowRun`）。

use std::path::{Path, PathBuf};

use crate::session::{self, Session};

/// 命名会话数量上界。
///
/// # 为什么是 50
///
/// 列表浮层一次显示 12 行、可滚动；50 已经超过「一屏能翻完且记得住」的量级。
/// 上界存在的意义不是省钱，而是让「列表 / 目录」有一个可断言的终点：撞界时
/// 新建被**拒绝并说明已有几个**，而不是让第 51 个悄悄看不见。
pub const MAX_SESSIONS: usize = 50;

/// 名字长度上界（按 `char` 计，不是字节）。
pub const MAX_NAME_CHARS: usize = 64;

/// 命名会话文件的扩展名。
pub const EXTENSION: &str = "txt";

/// 一次命名会话操作失败的原因。**每个变体都必须给得出用户能读的中文原因。**
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// 名字为空 / 只有空白。
    EmptyName,
    /// 名字超过 [`MAX_NAME_CHARS`]。
    NameTooLong { limit: usize, found: usize },
    /// 名字里有文件名非法字符（也覆盖路径分隔符）。
    IllegalNameChar(char),
    /// 名字是 `.` 或 `..`（路径穿越的根形态）。
    NameRelative,
    /// 名字以点结尾（Windows 会静默去掉）。
    NameTrailingDot,
    /// 系统保留设备名。
    ReservedName(String),
    /// 取不到命名会话目录（没有 `%LOCALAPPDATA%`）。
    NoDirectory,
    /// 要保存的会话里一个文件标签都没有。
    EmptySession,
    /// 标签数超过 `session::MAX_TABS`。
    TooManyTabs { limit: usize, found: usize },
    /// 会话文本超过 `session::MAX_BYTES`。
    TooLarge { limit: u64, found: u64 },
    /// 同名会话已存在，且调用方没有要求覆盖。
    Exists(String),
    /// 命名会话数量已达 [`MAX_SESSIONS`]。
    TooMany { limit: usize, found: usize },
    /// 文件不存在。
    Missing(PathBuf),
    /// 文件存在但读不成 v2 会话。
    Corrupt(PathBuf),
    /// 会话里的工作区根不存在。
    RootMissing(PathBuf),
    /// 会话里没有记录工作区根（旧格式）。
    NoRoot,
    /// 其它 IO 错误（读目录 / 写盘 / 权限）。
    Io(String),
}

impl Error {
    /// 唯一的原因出口：输入条、状态栏、面板都读这一句。
    pub fn message(&self) -> String {
        match self {
            Error::EmptyName => "命名会话的名字不能为空".to_string(),
            Error::NameTooLong { limit, found } => {
                format!("命名会话的名字最多 {limit} 个字符（当前 {found} 个）")
            }
            Error::IllegalNameChar(ch) => format!(
                "名字里不能有字符 `{ch}`（Windows 文件名限制；路径分隔符也不能用）"
            ),
            Error::NameRelative => "名字不能是 `.` 或 `..`（会被当成路径而不是会话名）".to_string(),
            Error::NameTrailingDot => {
                "名字不能以点结尾（Windows 会静默去掉它，导致两个名字撞成一个文件）"
                    .to_string()
            }
            Error::ReservedName(name) => {
                format!("「{name}」是 Windows 保留设备名，不能用作会话名")
            }
            Error::NoDirectory => {
                "取不到 %LOCALAPPDATA%，命名会话不可用（自动会话也受同一条限制）".to_string()
            }
            Error::EmptySession => {
                "当前窗口没有可保存的文件标签（无标题标签不进会话）".to_string()
            }
            Error::TooManyTabs { limit, found } => format!(
                "会话里有 {found} 个标签，超过上限 {limit}；拒绝保存 / 导出 / 读取 / 导入，避免静默丢标签"
            ),
            Error::TooLarge { limit, found } => {
                format!("会话文件 {found} 字节，超过上限 {limit} 字节（1 MiB），拒绝读写")
            }
            Error::Exists(name) => format!(
                "同名命名会话已存在：「{name}」（保存时再按一次 Enter 覆盖；导入请改文件名后重试）"
            ),
            Error::TooMany { limit, found } => format!(
                "命名会话最多 {limit} 个（已有 {found} 个）；先覆盖或删除旧的再保存"
            ),
            Error::Missing(path) => format!("命名会话文件不存在：{}", path.display()),
            Error::Corrupt(path) => format!(
                "会话文件格式损坏：{}（当前窗口与已有会话都没有被改动）",
                path.display()
            ),
            Error::RootMissing(path) => format!(
                "会话里的工作区根不存在：{}（目录可能被删除或改名）",
                path.display()
            ),
            Error::NoRoot => {
                "会话没有记录工作区根（旧格式），不能确定标签属于哪个工作区".to_string()
            }
            Error::Io(message) => format!("命名会话读写失败：{message}"),
        }
    }
}

/// 命名会话目录：`%LOCALAPPDATA%\ProjectDocs\sessions\named\`。
///
/// 目录约定只写在 [`session::named_directory`] 一处；测试用 `test_support` 的
/// `named_session` 键注入临时目录，于是命名会话测试从不碰真实 `%LOCALAPPDATA%`。
pub fn directory() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(directory) = crate::test_support::directory("named_session") {
        return Some(directory);
    }
    session::named_directory()
}

/// 列表结果。`names` 已按不区分大小写排序并截到 [`MAX_SESSIONS`]；`total` 是
/// 目录里**合法**命名会话文件的真实数量（撞界时 `total > names.len()`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    pub names: Vec<String>,
    pub total: usize,
}

/// 校验并规范化一个名字。首尾空白会被去掉。
pub fn validate_name(raw: &str) -> Result<String, Error> {
    let name = raw.trim();
    if name.is_empty() {
        return Err(Error::EmptyName);
    }
    let found = name.chars().count();
    if found > MAX_NAME_CHARS {
        return Err(Error::NameTooLong {
            limit: MAX_NAME_CHARS,
            found,
        });
    }
    if name == "." || name == ".." {
        return Err(Error::NameRelative);
    }
    for ch in name.chars() {
        if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            return Err(Error::IllegalNameChar(ch));
        }
    }
    if name.ends_with('.') {
        return Err(Error::NameTrailingDot);
    }
    // 设备名比较用第一个点之前的部分（`CON.txt` 也是保留名）。
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit()
            && stem.as_bytes()[3] != b'0');
    if reserved {
        return Err(Error::ReservedName(stem));
    }
    Ok(name.to_string())
}

/// 名字 → 文件路径（名字先校验）。
pub fn file_for(name: &str) -> Result<PathBuf, Error> {
    let name = validate_name(name)?;
    let directory = directory().ok_or(Error::NoDirectory)?;
    Ok(directory.join(format!("{name}.{EXTENSION}")))
}

/// 列出命名会话。目录不存在 = 空列表（不是错误）。
pub fn list() -> Result<Listing, Error> {
    let Some(directory) = directory() else {
        return Err(Error::NoDirectory);
    };
    let entries = match std::fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Listing::default())
        }
        Err(error) => return Err(Error::Io(error.to_string())),
    };
    let mut all = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        // 只认普通文件与 `.txt`：原子写入留下的临时文件（`<名字>.txt.pdcsession.<pid>`）
        // 扩展名不是 `txt`，不会被列出来。
        if !path.is_file()
            || path.extension().and_then(|ext| ext.to_str()) != Some(EXTENSION)
        {
            continue;
        }
        let Some(name) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        // 手工塞进目录的怪名字（非法字符 / 超长）不列出：它们同样不能被导入。
        if validate_name(name).is_err() {
            continue;
        }
        all.push(name.to_string());
    }
    all.sort_by_key(|name| name.to_lowercase());
    all.dedup();
    let total = all.len();
    all.truncate(MAX_SESSIONS);
    Ok(Listing { names: all, total })
}

/// 把一个会话保存成命名会话。
///
/// `overwrite == false` 且同名文件已存在 → [`Error::Exists`]（不做任何写入）。
pub fn save(name: &str, session: &Session, overwrite: bool) -> Result<PathBuf, Error> {
    let name = validate_name(name)?;
    if session.paths.is_empty() {
        return Err(Error::EmptySession);
    }
    let text = session::text(session);
    let path = file_for(&name)?;
    let bytes = serialize_checked(session, &text)?;
    if path.exists() && !overwrite {
        return Err(Error::Exists(name));
    }
    if !path.exists() {
        ensure_capacity()?;
    }
    session::write_atomic(&path, bytes).map_err(Error::Io)?;
    Ok(path)
}

/// 读取一个命名会话。
pub fn load(name: &str) -> Result<Session, Error> {
    let name = validate_name(name)?;
    let path = file_for(&name)?;
    let bytes = read_bounded(&path)?;
    let session = parse_bounded(&bytes, &path)?;
    ensure_root(&session)?;
    Ok(session)
}

/// 把**当前窗口**的会话写到用户指定路径（导出当前标签集合，不经过命名会话文件）。
///
/// 命名会话文件本身不需要单独的「导出」函数：它在
/// `sessions\named\<名字>.txt`，用资源管理器复制 / 另存为即可；复制出来的字节与
/// 内部文件逐字相同，[`import`] 直接吃（测试里用 `std::fs::copy` 演示这条路）。
pub fn write_export(target: &Path, session: &Session) -> Result<(), Error> {
    if session.paths.is_empty() {
        return Err(Error::EmptySession);
    }
    let text = session::text(session);
    let bytes = serialize_checked(session, &text)?;
    session::write_atomic(target, bytes).map_err(Error::Io)
}

/// 把用户指定路径的会话文本导入成命名会话。
///
/// 校验顺序是**先全部校验、最后才写**：损坏 / 根不存在 / 重名都在落盘之前失败，
/// 所以一次失败的导入不会留下半截文件，也不会动到同名旧会话。
pub fn import(source: &Path, name: &str, overwrite: bool) -> Result<PathBuf, Error> {
    let name = validate_name(name)?;
    let bytes = read_bounded(source)?;
    let session = parse_bounded(&bytes, source)?;
    ensure_root(&session)?;
    let target = file_for(&name)?;
    if target.exists() && !overwrite {
        return Err(Error::Exists(name));
    }
    if !target.exists() {
        ensure_capacity()?;
    }
    session::write_atomic(&target, &bytes).map_err(Error::Io)?;
    Ok(target)
}

/// 会话文本的公共上界检查（保存 / 导出共用）。
fn serialize_checked<'a>(session: &Session, text: &'a str) -> Result<&'a [u8], Error> {
    if session.paths.len() > session::MAX_TABS {
        return Err(Error::TooManyTabs {
            limit: session::MAX_TABS,
            found: session.paths.len(),
        });
    }
    let bytes = text.as_bytes();
    if bytes.len() as u64 > session::MAX_BYTES {
        return Err(Error::TooLarge {
            limit: session::MAX_BYTES,
            found: bytes.len() as u64,
        });
    }
    Ok(bytes)
}

/// 新建文件之前的数量检查。已有文件覆盖时**不占新名额**。
fn ensure_capacity() -> Result<(), Error> {
    let listing = list()?;
    if listing.total >= MAX_SESSIONS {
        return Err(Error::TooMany {
            limit: MAX_SESSIONS,
            found: listing.total,
        });
    }
    Ok(())
}

/// 读一个文件，先看大小（不为超限文件分配整块内存）。
fn read_bounded(path: &Path) -> Result<Vec<u8>, Error> {
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::Missing(path.to_path_buf()))
        }
        Err(error) => return Err(Error::Io(error.to_string())),
    };
    if metadata.len() > session::MAX_BYTES {
        return Err(Error::TooLarge {
            limit: session::MAX_BYTES,
            found: metadata.len(),
        });
    }
    std::fs::read(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            Error::Missing(path.to_path_buf())
        } else {
            Error::Io(error.to_string())
        }
    })
}

/// 文本必须是 UTF-8、标签数不超上限、且能按 v2 会话解析。
///
/// 标签数在这里**单独数一遍**：`session::parse` 对超限标签是「读前 20 个」的
/// 自动会话语义，而命名会话 / 导入要求「超限就明确拒绝」—— 否则一份 21 个标签的
/// 会话会被静默丢掉一个。
fn parse_bounded(bytes: &[u8], path: &Path) -> Result<Session, Error> {
    let text = std::str::from_utf8(bytes).map_err(|_| Error::Corrupt(path.to_path_buf()))?;
    let tabs = text.lines().filter(|line| line.starts_with("tab ")).count();
    if tabs > session::MAX_TABS {
        return Err(Error::TooManyTabs {
            limit: session::MAX_TABS,
            found: tabs,
        });
    }
    session::parse(text).ok_or_else(|| Error::Corrupt(path.to_path_buf()))
}

/// 会话必须记录一个**当前存在**的工作区根。
fn ensure_root(session: &Session) -> Result<(), Error> {
    if session.workspace.as_os_str().is_empty() {
        return Err(Error::NoRoot);
    }
    if !session.workspace.is_dir() {
        return Err(Error::RootMissing(session.workspace.clone()));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
