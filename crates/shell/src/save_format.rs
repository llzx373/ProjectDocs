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

// ── P3：自动保存（`auto_save` / `auto_save_ms`）──

/// 自动保存的三种模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AutoSave {
    /// 关（默认）。
    #[default]
    Off,
    /// 停止输入 `auto_save_ms` 之后保存。
    AfterDelay,
    /// 窗口失焦时保存。
    OnFocusLost,
}

/// `auto_save` 的可选值（设置值名；顺序 = 设置页 `←→` 的顺序）。
pub const AUTOSAVE_MODES: &[&str] = &["off", "after_delay", "on_focus_lost"];

/// 设置值名 → 模式（未知 → `Off`）。
pub fn autosave_from_name(name: &str) -> AutoSave {
    match name {
        "after_delay" => AutoSave::AfterDelay,
        "on_focus_lost" => AutoSave::OnFocusLost,
        _ => AutoSave::Off,
    }
}

/// 设置值名（测试与页面显示用；生产路径用 `enum_or` 读回来）。
#[cfg(test)]
pub fn autosave_name(mode: AutoSave) -> &'static str {
    match mode {
        AutoSave::Off => "off",
        AutoSave::AfterDelay => "after_delay",
        AutoSave::OnFocusLost => "on_focus_lost",
    }
}

/// 这一次「自动保存该不该真的写盘」的纯判据。
///
/// 三个条件缺一不可：**有改动**、**有真实路径**（无标题标签没有目标）、**没有正在
/// 跑的保存任务**（排队会与用户 Ctrl+S 抢同一个文件）。
pub fn autosave_should_run(
    mode: AutoSave,
    dirty: bool,
    untitled: bool,
    save_in_flight: bool,
) -> bool {
    mode != AutoSave::Off && dirty && !untitled && !save_in_flight
}

// ── P3：保存前整理（`trim_trailing_whitespace_on_save` / `ensure_final_newline`）──

/// 保存前整理的两项开关。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Cleanup {
    /// 去掉每一行末尾的空格 / 制表符。
    pub trim_trailing_ws: bool,
    /// 文件末尾补一个换行（用文件自己的行尾风格）。
    pub final_newline: bool,
}

impl Cleanup {
    /// 两项都关 = 不动文档（保存路径上零读零写）。
    pub fn any(self) -> bool {
        self.trim_trailing_ws || self.final_newline
    }
}

/// 整理只对**不超过 32 MiB** 的文档做。
///
/// 整理要把全文读出来、必要时整篇替换：对 1 GiB 文档那是秒级操作，而 Ctrl+S 的
/// 承诺是「快」。超过上限就按「未启用」处理，并在设置页的说明里如实写着。
pub const CLEANUP_MAX_BYTES: u64 = 32 * 1024 * 1024;

/// 进程内的整理开关（启动装一次；改设置立即生效）。
static CLEANUP: std::sync::Mutex<Cleanup> = std::sync::Mutex::new(Cleanup {
    trim_trailing_ws: false,
    final_newline: false,
});

/// 装当前整理开关。
pub fn set_cleanup(cleanup: Cleanup) {
    *CLEANUP.lock().unwrap_or_else(|e| e.into_inner()) = cleanup;
}

/// 当前整理开关。
pub fn cleanup() -> Cleanup {
    *CLEANUP.lock().unwrap_or_else(|e| e.into_inner())
}

/// 从设置底稿算出整理开关（纯函数）。
pub fn cleanup_from_settings(settings: &crate::settings::Settings) -> Cleanup {
    Cleanup {
        trim_trailing_ws: crate::settings_schema::bool_or(
            settings,
            "trim_trailing_whitespace_on_save",
            false,
        ),
        final_newline: crate::settings_schema::bool_or(settings, "ensure_final_newline", false),
    }
}

/// 按开关整理一份文本（纯函数；返回 `Vec<u8>`，没变化时与输入等长同内容）。
///
/// - `trim_trailing_ws`：删掉每个行尾 `\n` / `\r\n` / `\r` 之前的空格与制表符，
///   以及文件最后一行末尾的同类空白；
/// - `final_newline`：若最后一行非空且末尾不是换行，补上**文件自己的**行尾风格
///   （出现 `\r\n` 就用 `\r\n`，否则 `\n`；只有 `\r` 的文件补 `\r`）。
pub fn clean_for_save(bytes: &[u8], cleanup: Cleanup) -> Vec<u8> {
    if !cleanup.any() {
        return bytes.to_vec();
    }
    let mut out = Vec::with_capacity(bytes.len() + 2);
    let mut i = 0;
    // 逐行复制：翻到行尾符时先退掉本行末尾的空白（只退本行复制进来的部分）。
    let mut line_start = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' | b'\r' => {
                let mut end = i;
                if cleanup.trim_trailing_ws {
                    while end > line_start && matches!(bytes[end - 1], b' ' | b'\t') {
                        end -= 1;
                    }
                }
                out.extend_from_slice(&bytes[line_start..end]);
                // 行尾符原样保留（`\r\n` 两个字节）。
                if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
                    out.extend_from_slice(b"\r\n");
                    i += 2;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
                line_start = i;
            }
            _ => i += 1,
        }
    }
    // 最后一行（文件末尾没有换行）。
    let mut end = bytes.len();
    if cleanup.trim_trailing_ws {
        while end > line_start && matches!(bytes[end - 1], b' ' | b'\t') {
            end -= 1;
        }
    }
    out.extend_from_slice(&bytes[line_start..end]);

    if cleanup.final_newline && !out.is_empty() && !matches!(out.last(), Some(b'\n' | b'\r')) {
        if out.windows(2).any(|w| w == b"\r\n") {
            out.extend_from_slice(b"\r\n");
        } else if out.contains(&b'\r') {
            out.push(b'\r');
        } else {
            out.push(b'\n');
        }
    }
    out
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

    fn trim_only() -> Cleanup {
        Cleanup {
            trim_trailing_ws: true,
            final_newline: false,
        }
    }

    fn newline_only() -> Cleanup {
        Cleanup {
            trim_trailing_ws: false,
            final_newline: true,
        }
    }

    #[test]
    fn trailing_whitespace_is_trimmed_before_every_line_break() {
        let c = trim_only();
        assert_eq!(clean_for_save(b"a  \nb\t\nc  ", c), b"a\nb\nc");
        assert_eq!(clean_for_save(b"a  \r\nb\t\r\n", c), b"a\r\nb\r\n");
        assert_eq!(clean_for_save(b"a  \rb\t\r", c), b"a\rb\r");
        // 行首 / 行内空白不动。
        assert_eq!(clean_for_save(b"  a b  \n", c), b"  a b\n");
        // 两项都关 = 逐字节原样。
        let off = Cleanup::default();
        assert_eq!(clean_for_save(b"a  \nb", off), b"a  \nb");
    }

    #[test]
    fn the_final_newline_uses_the_files_own_eol_style() {
        let c = newline_only();
        assert_eq!(clean_for_save(b"a", c), b"a\n");
        assert_eq!(clean_for_save(b"a\r\nb", c), b"a\r\nb\r\n");
        assert_eq!(clean_for_save(b"a\rb", c), b"a\rb\r");
        // 已经有换行 / 空文件不动。
        assert_eq!(clean_for_save(b"a\n", c), b"a\n");
        assert_eq!(clean_for_save(b"a\r\n", c), b"a\r\n");
        assert_eq!(clean_for_save(b"", c), b"");
        // 先 trim 再补换行：`"a  "` → `"a\n"`。
        let both = Cleanup {
            trim_trailing_ws: true,
            final_newline: true,
        };
        assert_eq!(clean_for_save(b"a  ", both), b"a\n");
    }

    #[test]
    fn cleanup_settings_are_off_by_default_and_readable() {
        assert!(!cleanup_from_settings(&crate::settings::Settings::default()).any());
        let s = crate::settings::Settings::parse(
            "trim_trailing_whitespace_on_save=true\nensure_final_newline=on\n",
        );
        let c = cleanup_from_settings(&s);
        assert!(c.trim_trailing_ws);
        assert!(c.final_newline);
    }

    #[test]
    fn autosave_only_runs_when_enabled_dirty_saved_and_idle() {
        use AutoSave::*;
        for mode in [AfterDelay, OnFocusLost] {
            for (dirty, untitled, in_flight) in [
                (true, false, false),
                (false, false, false),
                (true, true, false),
                (true, false, true),
            ] {
                let want = dirty && !untitled && !in_flight;
                assert_eq!(
                    autosave_should_run(mode, dirty, untitled, in_flight),
                    want,
                    "mode={mode:?} dirty={dirty} untitled={untitled} in_flight={in_flight}"
                );
            }
        }
        assert!(!autosave_should_run(Off, true, false, false), "关着就不写盘");
        // 名字往返（设置页显示 / 文件读回）。
        for mode in [Off, AfterDelay, OnFocusLost] {
            assert_eq!(autosave_from_name(autosave_name(mode)), mode);
        }
        assert_eq!(autosave_from_name("nope"), Off);
        assert_eq!(AUTOSAVE_MODES, &["off", "after_delay", "on_focus_lost"]);
    }
}
