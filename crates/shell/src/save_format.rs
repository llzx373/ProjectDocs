//! **E16**：保存时转换的目标格式状态。
//!
//! 只存「用户显式选择了什么」；`None` 表示沿用源文件的编码 / EOL。
//! 目标编码只允许 Unicode 超集（UTF-8 / UTF-8 BOM / UTF-16 LE / UTF-16 BE），
//! 不做降级到 GB18030 / Latin-1（会丢字）。
//!
//! 转换上限默认 1024 MB，可用 `PDC_CONVERT_LIMIT_MB` 调整（设置入口）。

use projectdocs_text::eol::Basic;
use projectdocs_text::transcode::Target;
use projectdocs_text::Encoding;

/// 一个缓冲的保存格式选择。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SaveFormat {
    /// 目标编码；`None` = 保持源编码。
    pub encoding: Option<Encoding>,
    /// 目标 EOL；`None` = 保持源 EOL（混合也原样写回）。
    pub eol: Option<Basic>,
}

impl SaveFormat {
    /// 有没有任何转换（`false` = 普通保存）。
    pub fn is_plain(self) -> bool {
        self.encoding.is_none() && self.eol.is_none()
    }

    /// 拼出 `text::transcode::Target`；目标编码不在 Unicode 超集里时返回 `None`。
    pub fn target(self, source: Encoding) -> Option<Target> {
        // **只限制「显式选的编码」**：没选编码时沿用源编码（可能 GB18030），
        // 只改 EOL 不会把字符集变小。显式选 Encoding 时必须是 Unicode 超集。
        if let Some(chosen) = self.encoding {
            if !matches!(
                chosen,
                Encoding::Utf8 | Encoding::Utf8Bom | Encoding::Utf16Le | Encoding::Utf16Be
            ) {
                return None;
            }
        }
        let encoding = self.encoding.unwrap_or(source);
        Some(Target {
            encoding,
            eol: self.eol,
        })
    }

    /// 状态栏 / 提示文案。
    pub fn label(self, source: Encoding) -> String {
        let enc = self.encoding.unwrap_or(source).name();
        match self.eol {
            Some(e) => format!("{enc} · {}", e.name()),
            None => enc.to_string(),
        }
    }
}

/// 转换上限（MB）。优先级：`PDC_CONVERT_LIMIT_MB` > 设置文件 > 1024。
///
/// 设置文件：`%LOCALAPPDATA%\ProjectDocs\settings.txt`，一行
/// `convert_limit_mb=1024`（`#` 开头为注释）。
pub fn limit_mb() -> u64 {
    if let Some(v) = std::env::var("PDC_CONVERT_LIMIT_MB")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v| *v > 0)
    {
        return v;
    }
    settings_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| parse_limit(&t))
        .unwrap_or(1024)
}

/// 设置文件路径；取不到 `%LOCALAPPDATA%` 时返回 `None`（静默用默认值）。
pub fn settings_path() -> Option<std::path::PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|base| {
        std::path::PathBuf::from(base)
            .join("ProjectDocs")
            .join("settings.txt")
    })
}

/// 从设置文本里取 `convert_limit_mb`（纯函数，测试用）。
pub fn parse_limit(text: &str) -> Option<u64> {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line.split_once('=')?;
        if key.trim() == "convert_limit_mb" {
            return value.trim().parse().ok().filter(|v| *v > 0);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_file_parses_limit() {
        assert_eq!(parse_limit("# x\nconvert_limit_mb=2048\n"), Some(2048));
        assert_eq!(parse_limit("  convert_limit_mb = 64 \n"), Some(64));
        assert_eq!(parse_limit("convert_limit_mb=0"), None);
        assert_eq!(parse_limit("other=1"), None);
        assert_eq!(parse_limit("garbage"), None);
    }

    #[test]
    fn only_unicode_targets_are_allowed() {
        let mut f = SaveFormat::default();
        assert!(f.is_plain());
        assert_eq!(f.target(Encoding::Gb18030).unwrap().encoding, Encoding::Gb18030);
        f.encoding = Some(Encoding::Latin1);
        assert!(f.target(Encoding::Utf8).is_none(), "降级目标必须拒绝");
        f.encoding = Some(Encoding::Utf16Be);
        f.eol = Some(Basic::Crlf);
        let t = f.target(Encoding::Utf8).unwrap();
        assert_eq!(t.encoding, Encoding::Utf16Be);
        assert_eq!(t.eol, Some(Basic::Crlf));
    }
}
