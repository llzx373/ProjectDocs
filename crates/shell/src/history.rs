//! **切片 A4（ROADMAP §4.1）**：查找 / 替换的输入历史 —— 纯逻辑 + 一个有界文件。
//!
//! # 两条独立的历史
//!
//! 「查找」与「替换为」各存一条列表（[`Kind::Find`] / [`Kind::Replace`]）。不合并
//! 成一条的理由：替换文本常常是空串（删掉命中）或一大段模板，把它塞进查找历史会
//! 让「上次找的是什么」被替换内容顶掉。两个列表各自 [`MAX_ENTRIES`] 条。
//!
//! # 存放位置与格式
//!
//! `%LOCALAPPDATA%\ProjectDocs\search-history.txt`，纯文本、带版本行：
//!
//! ```text
//! version 1
//! find ProjectDocs
//! replace ProjectDocs 2
//! ```
//!
//! 每条一行，转义规则见 [`escape`] / [`unescape`]（只处理 `\` 与换行/制表符，
//! 其它字符原样保留）。这样**旧文件**（没有这个文件）读出来是空历史；**新文件**
//! 被旧版本忽略也不影响它读设置/会话。
//!
//! # 坏文件与超限（明确策略，不静默）
//!
//! | 情形 | 策略 |
//! |---|---|
//! | 文件不存在 / 取不到 `LOCALAPPDATA` | 空历史（与「第一次用」同一个状态） |
//! | 超过 [`MAX_BYTES`] | 空历史（不为一个手滑写坏的文件拖慢启动） |
//! | 版本行不认识 | 空历史（宁可丢历史，不猜格式） |
//! | 某一行缺前缀 / 转义非法 / 是空串 | **跳过这一行**，其余行照收 |
//! | 超过 [`MAX_ENTRIES`] | 只保留前 [`MAX_ENTRIES`] 条（文件本来就是最近优先） |
//!
//! 写回是「同目录临时文件 + 原子替换」（复用 `settings::save_to` 的那条
//! `replace_file` 路径），失败时旧文件原样保留。
//!
//! # 为什么记录发生在「用户按 Enter 接受这次搜索」时
//!
//! 与 VS Code 的直觉一致：敲到一半的串（`Proj`、`Proje`、`Projec`）不该占满历史。
//! 记录一步在 `app::search_action` 的 `Next` 分支里调 [`History::record`]；写盘
//! 放在同一个函数里（几十字节，一次原子写），于是「关掉应用后仍保留」不依赖
//! 退出路径是否走到了保存。

use std::path::{Path, PathBuf};

/// 每类历史最多保留多少条。
pub const MAX_ENTRIES: usize = 20;
/// 单条历史的最大字节数（与搜索框的 `search_panel::MAX_PATTERN_BYTES` 同口径）。
pub const MAX_ENTRY_BYTES: usize = 1024;
/// 历史文件的大小上限。
pub const MAX_BYTES: u64 = 64 * 1024;

/// 哪一条历史。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// 「查找」框。
    Find,
    /// 「替换为」框。
    Replace,
}

/// 查找 / 替换两份历史（每份**最新在前**）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct History {
    find: Vec<String>,
    replace: Vec<String>,
}

impl History {
    /// 空历史。
    pub fn new() -> Self {
        Self::default()
    }

    /// 某一类的条目（最新在前）。
    pub fn entries(&self, kind: Kind) -> &[String] {
        match kind {
            Kind::Find => &self.find,
            Kind::Replace => &self.replace,
        }
    }

    /// 记一条：去重后插到最前，超出 [`MAX_ENTRIES`] 的旧条目丢掉。
    ///
    /// 空串与超过 [`MAX_ENTRY_BYTES`] 的条目**不收**（返回 `false`）—— 与搜索框
    /// 拒收超长模式同一条纪律：不静默截断一个用户看不见的长度。
    pub fn record(&mut self, kind: Kind, text: &str) -> bool {
        if text.is_empty() || text.len() > MAX_ENTRY_BYTES {
            return false;
        }
        let list = match kind {
            Kind::Find => &mut self.find,
            Kind::Replace => &mut self.replace,
        };
        if let Some(i) = list.iter().position(|entry| entry == text) {
            list.remove(i);
        }
        list.insert(0, text.to_string());
        list.truncate(MAX_ENTRIES);
        true
    }

    /// 清空一类（`Ctrl+Backspace` 之类的「忘掉历史」入口用；当前供测试与将来用）。
    #[allow(dead_code)]
    pub fn clear(&mut self, kind: Kind) -> bool {
        let list = match kind {
            Kind::Find => &mut self.find,
            Kind::Replace => &mut self.replace,
        };
        if list.is_empty() {
            return false;
        }
        list.clear();
        true
    }

    /// 序列化成文件内容。
    pub fn text(&self) -> String {
        let mut out = String::from("version 1\n");
        for entry in &self.find {
            out.push_str("find ");
            out.push_str(&escape(entry));
            out.push('\n');
        }
        for entry in &self.replace {
            out.push_str("replace ");
            out.push_str(&escape(entry));
            out.push('\n');
        }
        out
    }

    /// 从文件内容解析。坏行跳过（见模块文档的表格）。
    pub fn parse(text: &str) -> Self {
        let mut history = Self::new();
        let mut lines = text.lines();
        if lines.next().map(str::trim) != Some("version 1") {
            return history;
        }
        for raw in lines {
            let line = raw.strip_suffix('\r').unwrap_or(raw);
            if line.is_empty() {
                continue;
            }
            let (kind, value) = if let Some(value) = line.strip_prefix("find ") {
                (Kind::Find, value)
            } else if let Some(value) = line.strip_prefix("replace ") {
                (Kind::Replace, value)
            } else {
                continue;
            };
            let Some(entry) = unescape(value) else {
                continue;
            };
            let list = match kind {
                Kind::Find => &mut history.find,
                Kind::Replace => &mut history.replace,
            };
            if list.len() >= MAX_ENTRIES || entry.is_empty() || entry.len() > MAX_ENTRY_BYTES {
                continue;
            }
            if !list.iter().any(|existing| existing == &entry) {
                list.push(entry);
            }
        }
        history
    }

    /// 历史文件路径（与 `settings::path` 同一个目录）。
    pub fn path() -> Option<PathBuf> {
        std::env::var_os("LOCALAPPDATA").map(|base| {
            PathBuf::from(base)
                .join("ProjectDocs")
                .join("search-history.txt")
        })
    }

    /// 读默认路径；不存在 / 太大 / 读不了 → 空历史。
    pub fn load() -> Self {
        Self::path().map(|path| Self::load_at(&path)).unwrap_or_default()
    }

    /// 读指定路径（测试不碰真实 `%LOCALAPPDATA%`）。
    pub fn load_at(path: &Path) -> Self {
        let Ok(meta) = std::fs::metadata(path) else {
            return Self::default();
        };
        if meta.len() > MAX_BYTES {
            return Self::default();
        }
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        Self::parse(&text)
    }

    /// 写默认路径（失败静默 —— 历史不是保存文档，不能因此打断用户）。
    pub fn save(&self) {
        if let Some(path) = Self::path() {
            let _ = self.save_at(&path);
        }
    }

    /// 写指定路径：临时文件 + 原子替换。
    pub fn save_at(&self, path: &Path) -> Result<(), String> {
        use std::io::Write;
        let parent = path
            .parent()
            .ok_or_else(|| "历史文件路径没有父目录".to_string())?;
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let mut name = path
            .file_name()
            .map(std::ffi::OsString::from)
            .unwrap_or_else(|| std::ffi::OsString::from("search-history.txt"));
        name.push(format!(".pdcsearch.{}", std::process::id()));
        let temp = path.with_file_name(name);
        let written = (|| -> std::io::Result<()> {
            let mut file = std::fs::File::create(&temp)?;
            file.write_all(self.text().as_bytes())?;
            file.sync_all()
        })();
        if let Err(error) = written {
            let _ = std::fs::remove_file(&temp);
            return Err(error.to_string());
        }
        match projectdocs_core::save::sys::replace_file(path, &temp) {
            Ok(_) => Ok(()),
            Err(error) => {
                let _ = std::fs::remove_file(&temp);
                Err(error.to_string())
            }
        }
    }
}

/// 把一条历史转义成单行：`\` → `\\`、换行 → `\n`、回车 → `\r`、制表 → `\t`。
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out
}

/// [`escape`] 的逆；遇到未知转义返回 `None`（整行跳过，不猜）。
fn unescape(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next()? {
            '\\' => out.push('\\'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            _ => return None,
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_moves_an_existing_entry_to_the_front() {
        let mut history = History::new();
        for text in ["a", "b", "a", "c"] {
            assert!(history.record(Kind::Find, text));
        }
        assert_eq!(history.entries(Kind::Find), &["c", "a", "b"]);
        assert!(history.entries(Kind::Replace).is_empty());
    }

    #[test]
    fn the_two_kinds_do_not_mix() {
        let mut history = History::new();
        history.record(Kind::Find, "needle");
        history.record(Kind::Replace, "hay");
        assert_eq!(history.entries(Kind::Find), &["needle"]);
        assert_eq!(history.entries(Kind::Replace), &["hay"]);
    }

    #[test]
    fn the_history_is_bounded() {
        let mut history = History::new();
        for i in 0..(MAX_ENTRIES + 5) {
            history.record(Kind::Find, &format!("q{i}"));
        }
        assert_eq!(history.entries(Kind::Find).len(), MAX_ENTRIES);
        assert_eq!(history.entries(Kind::Find)[0], format!("q{}", MAX_ENTRIES + 4));
        assert!(!history
            .entries(Kind::Find)
            .contains(&"q0".to_string()));
    }

    #[test]
    fn empty_and_overlong_entries_are_rejected() {
        let mut history = History::new();
        assert!(!history.record(Kind::Find, ""));
        let long = "x".repeat(MAX_ENTRY_BYTES + 1);
        assert!(!history.record(Kind::Find, &long));
        assert!(history.entries(Kind::Find).is_empty());
    }

    #[test]
    fn text_round_trips_through_parse() {
        let mut history = History::new();
        history.record(Kind::Find, "a\\b");
        history.record(Kind::Find, "two words");
        history.record(Kind::Replace, "");
        history.record(Kind::Replace, "tab\there");
        let parsed = History::parse(&history.text());
        assert_eq!(parsed, history);
    }

    #[test]
    fn corrupt_lines_are_skipped_and_the_rest_still_loads() {
        let text = "version 1\nfind ok\nbogus line\nfind bad\\q\nfind \nreplace also ok\n";
        let history = History::parse(text);
        assert_eq!(history.entries(Kind::Find), &["ok"]);
        assert_eq!(history.entries(Kind::Replace), &["also ok"]);
    }

    #[test]
    fn a_missing_or_unknown_version_yields_an_empty_history() {
        assert_eq!(History::parse("find x\n"), History::new());
        assert_eq!(History::parse("version 2\nfind x\n"), History::new());
    }

    #[test]
    fn load_and_save_are_bounded_and_atomic() {
        let dir = projectdocs_testutil::TempDir::new("history", "save");
        let path = dir.path().join("search-history.txt");
        let mut history = History::new();
        history.record(Kind::Find, "alpha");
        history.record(Kind::Replace, "beta");
        history.save_at(&path).unwrap();
        assert_eq!(History::load_at(&path), history);
        // 超大文件按空历史处理。
        std::fs::write(&path, vec![b'x'; MAX_BYTES as usize + 1]).unwrap();
        assert_eq!(History::load_at(&path), History::new());
        // 缺失文件同理。
        assert_eq!(
            History::load_at(&dir.path().join("missing.txt")),
            History::new()
        );
    }
}
