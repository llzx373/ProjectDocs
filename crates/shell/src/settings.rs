//! **设置页面 P1 基础**：`settings.txt` 的读写模型。
//!
//! 当前只做「键=值」文本，保留注释与未知键（向前兼容）。设置页 UI 尚未实现；
//! 本模块先给 P1 的 schema 与测试，避免以后把解析逻辑写进窗口过程。

// P1 只落模型，UI 接线前没有生产读点。
#![allow(dead_code)]

use std::collections::BTreeMap;

/// 一份设置文件：已知键按类型读取，未知键原样保留。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    values: BTreeMap<String, String>,
    /// 原始行（含注释与空行）中不属于已知键的部分，写回时保留。
    unknown_lines: Vec<String>,
}

impl Settings {
    /// 解析 `key=value`；`#` 开头为注释。重复键后者覆盖前者。
    pub fn parse(text: &str) -> Self {
        let mut values = BTreeMap::new();
        let mut unknown_lines = Vec::new();
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                unknown_lines.push(raw.to_string());
                continue;
            }
            match line.split_once('=') {
                Some((k, v)) if !k.trim().is_empty() => {
                    values.insert(k.trim().to_string(), v.trim().to_string());
                }
                _ => unknown_lines.push(raw.to_string()),
            }
        }
        Self {
            values,
            unknown_lines,
        }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    pub fn get_u64(&self, key: &str) -> Option<u64> {
        self.get(key)?.parse().ok().filter(|v| *v > 0)
    }

    pub fn set(&mut self, key: &str, value: impl Into<String>) {
        self.values.insert(key.to_string(), value.into());
    }

    /// 写回：已知键排序输出，保留原注释/未知行。
    pub fn render(&self) -> String {
        let mut out = String::new();
        for line in &self.unknown_lines {
            out.push_str(line);
            out.push('\n');
        }
        for (k, v) in &self.values {
            out.push_str(k);
            out.push('=');
            out.push_str(v);
            out.push('\n');
        }
        out
    }
}

/// 一个设置值及其来源（设置页面 P1 要显示“谁生效”）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resolved<T> {
    pub value: T,
    pub source: &'static str,
}

/// 解析转换上限：环境变量 > 设置文件 > 默认 1024。
pub fn resolve_convert_limit(env: Option<&str>, file: Option<&str>) -> Resolved<u64> {
    if let Some(v) = env.and_then(|v| v.parse().ok()).filter(|v| *v > 0) {
        return Resolved { value: v, source: "环境变量" };
    }
    if let Some(v) = file
        .map(Settings::parse)
        .and_then(|s| s.get_u64("convert_limit_mb"))
    {
        return Resolved { value: v, source: "设置文件" };
    }
    Resolved { value: 1024, source: "默认值" }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limit_precedence_is_env_then_file_then_default() {
        assert_eq!(resolve_convert_limit(Some("64"), Some("convert_limit_mb=8")).value, 64);
        assert_eq!(resolve_convert_limit(None, Some("convert_limit_mb=8")).value, 8);
        assert_eq!(resolve_convert_limit(None, None).value, 1024);
        assert_eq!(resolve_convert_limit(None, None).source, "默认值");
    }

    #[test]
    fn parse_render_keeps_comments_and_values() {
        let s = Settings::parse("# 注释\nconvert_limit_mb=2048\n\nfoo = bar\n");
        assert_eq!(s.get_u64("convert_limit_mb"), Some(2048));
        assert_eq!(s.get("foo"), Some("bar"));
        let text = s.render();
        assert!(text.contains("# 注释"));
        assert!(text.contains("convert_limit_mb=2048"));
        assert!(text.contains("foo=bar"));
    }

    #[test]
    fn invalid_values_fall_back_to_none() {
        let s = Settings::parse("convert_limit_mb=0\nx=abc\n");
        assert_eq!(s.get_u64("convert_limit_mb"), None);
        assert_eq!(s.get_u64("x"), None);
    }
}
