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
    let env = std::env::var("PDC_CONVERT_LIMIT_MB").ok();
    let file = settings_path().and_then(|p| std::fs::read_to_string(p).ok());
    crate::settings::resolve_convert_limit(env.as_deref(), file.as_deref()).value
}

/// 设置文件路径；取不到 `%LOCALAPPDATA%` 时返回 `None`（静默用默认值）。
///
/// **唯一**的路径定义在 [`crate::settings::path`]：这里只是转手，避免两处各拼一次
/// （否则「保存写 A、读取读 B」不会有任何测试发现）。
pub fn settings_path() -> Option<std::path::PathBuf> {
    crate::settings::path()
}

// ── P3：新缓冲的默认保存格式（`save_encoding_target` / `save_eol_target`）──
//
// # 语义
//
// 这两项是**新开 / 新建缓冲的初始 `SaveFormat`**：`auto` = 保持源格式（今天的行为），
// 其余值 = 该缓冲第一次保存就按它转码（仍受 `convert_limit_mb` 上限约束）。
// 命令菜单里显式选的格式仍然逐缓冲覆盖它 —— 全局默认不该改写用户刚刚做过的选择。

/// `save_encoding_target` 的可选值（设置值名；`auto` = 保持源编码）。
pub const ENCODING_TARGETS: &[&str] = &["auto", "utf8", "utf8-bom", "utf16le", "utf16be"];

/// `save_eol_target` 的可选值（设置值名；`auto` = 保持源行尾）。
pub const EOL_TARGETS: &[&str] = &["auto", "lf", "crlf", "cr"];

/// 设置值名 → 目标编码（`auto` / 未知 → `None`）。
pub fn encoding_target(name: &str) -> Option<Encoding> {
    match name {
        "utf8" => Some(Encoding::Utf8),
        "utf8-bom" => Some(Encoding::Utf8Bom),
        "utf16le" => Some(Encoding::Utf16Le),
        "utf16be" => Some(Encoding::Utf16Be),
        _ => None,
    }
}

/// 设置值名 → 目标行尾（`auto` / 未知 → `None`）。
pub fn eol_target(name: &str) -> Option<Basic> {
    match name {
        "lf" => Some(Basic::Lf),
        "crlf" => Some(Basic::Crlf),
        "cr" => Some(Basic::Cr),
        _ => None,
    }
}

/// 从设置底稿算出新缓冲的默认 `SaveFormat`（纯函数）。
pub fn defaults_from_settings(settings: &crate::settings::Settings) -> SaveFormat {
    SaveFormat {
        encoding: encoding_target(crate::settings_schema::enum_or(
            settings,
            "save_encoding_target",
            "auto",
        )),
        eol: eol_target(crate::settings_schema::enum_or(
            settings,
            "save_eol_target",
            "auto",
        )),
    }
}

/// 进程内的默认保存格式（启动时从设置装一次；改设置后由 `settings_commit` 刷新）。
///
/// 为什么是进程级：`Buffer::new` 在打开文件 / 新建标签时调用，它拿不到
/// `WindowRun`；而每开一个文件读一次 `settings.txt` 会把「打开文件」变成 IO ×2。
/// 装一次之后运行期只读，单测因此可以并行。
static DEFAULTS: std::sync::Mutex<SaveFormat> =
    std::sync::Mutex::new(SaveFormat { encoding: None, eol: None });

/// 装当前默认保存格式。
pub fn set_defaults(fmt: SaveFormat) {
    *DEFAULTS.lock().unwrap_or_else(|e| e.into_inner()) = fmt;
}

/// 当前默认保存格式（`auto` 时两个字段都是 `None`）。
pub fn defaults() -> SaveFormat {
    *DEFAULTS.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_file_parses_limit() {
        assert_eq!(
            crate::settings::Settings::parse("# x\nconvert_limit_mb=2048\n")
                .get_u64("convert_limit_mb"),
            Some(2048)
        );
        assert_eq!(crate::settings::Settings::parse("  convert_limit_mb = 64 \n").get_u64("convert_limit_mb"), Some(64));
        assert_eq!(crate::settings::Settings::parse("convert_limit_mb=0").get_u64("convert_limit_mb"), None);
        assert_eq!(crate::settings::Settings::parse("other=1").get_u64("convert_limit_mb"), None);
        assert_eq!(crate::settings::Settings::parse("garbage").get_u64("convert_limit_mb"), None);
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

    /// **P3**：设置名 → 默认保存格式；`auto` / 未知都是「保持源格式」。
    #[test]
    fn defaults_follow_the_save_target_settings() {
        let s = crate::settings::Settings::parse(
            "save_encoding_target=utf8-bom\nsave_eol_target=crlf\n",
        );
        let f = defaults_from_settings(&s);
        assert_eq!(f.encoding, Some(Encoding::Utf8Bom));
        assert_eq!(f.eol, Some(Basic::Crlf));

        let f = defaults_from_settings(&crate::settings::Settings::default());
        assert!(f.is_plain(), "没设置 = 保持源格式");
        let s = crate::settings::Settings::parse(
            "save_encoding_target=auto\nsave_eol_target=auto\n",
        );
        assert!(defaults_from_settings(&s).is_plain());
        // 非法值按 auto 处理（启动读取不因为一行手改坏的值就改文件格式）。
        let s = crate::settings::Settings::parse(
            "save_encoding_target=latin1\nsave_eol_target=cr\n",
        );
        let f = defaults_from_settings(&s);
        assert_eq!(f.encoding, None);
        assert_eq!(f.eol, Some(Basic::Cr));
    }

    #[test]
    fn the_whitelists_cover_the_documented_names() {
        assert_eq!(ENCODING_TARGETS, &["auto", "utf8", "utf8-bom", "utf16le", "utf16be"]);
        assert_eq!(EOL_TARGETS, &["auto", "lf", "crlf", "cr"]);
        assert_eq!(encoding_target("auto"), None);
        assert_eq!(encoding_target("utf16be"), Some(Encoding::Utf16Be));
        assert_eq!(eol_target("cr"), Some(Basic::Cr));
        assert_eq!(eol_target("nope"), None);
    }
}
