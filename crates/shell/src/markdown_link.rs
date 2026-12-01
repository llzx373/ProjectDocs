use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Destination {
    Current { anchor: String },
    File { path: PathBuf, anchor: Option<String> },
}

pub fn resolve(current: &Path, raw: &str) -> Result<Destination, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("链接目标为空".into());
    }
    if raw.chars().any(char::is_control) {
        return Err("链接目标含有控制字符".into());
    }
    if raw.starts_with("//") || has_external_scheme(raw) {
        return Err(format!("外部协议不会打开：{raw}"));
    }
    let (path, anchor) = raw.split_once('#').unwrap_or((raw, ""));
    let path = link_path(path)?;
    if path.chars().any(char::is_control) {
        return Err("链接目标含有控制字符".into());
    }
    let anchor = if anchor.is_empty() {
        None
    } else {
        let anchor = percent_decode(anchor)?;
        if anchor.chars().any(char::is_control) {
            return Err("链接锚点含有控制字符".into());
        }
        Some(anchor)
    };
    if path.is_empty() {
        return anchor
            .map(|anchor| Destination::Current { anchor })
            .ok_or_else(|| "链接目标为空".into());
    }
    let path = PathBuf::from(path);
    let path = if path.is_absolute() {
        path
    } else if let Some(prefix) = path.to_str().filter(|p| {
        p.len() >= 2 && p.as_bytes()[0].is_ascii_alphabetic() && p.as_bytes()[1] == b':'
    }) {
        return Err(format!("磁盘相对路径无效：{prefix}"));
    } else {
        current
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(path)
    };
    Ok(Destination::File {
        path: normalize(&path),
        anchor,
    })
}

fn has_external_scheme(raw: &str) -> bool {
    let Some(colon) = raw.find(':') else {
        return false;
    };
    let scheme = &raw[..colon];
    if scheme.len() == 1 && scheme.as_bytes()[0].is_ascii_alphabetic() {
        return false;
    }
    !scheme.is_empty()
        && scheme.as_bytes()[0].is_ascii_alphabetic()
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

fn link_path(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let inner = if let Some(rest) = trimmed.strip_prefix('<') {
        let Some(end) = rest.find('>') else {
            return Err("链接的 `<...>` 路径没有闭合".into());
        };
        if !rest[end + 1..].trim().is_empty() {
            return Err("链接路径后有多余内容".into());
        }
        &rest[..end]
    } else if let Some(title) = trimmed.find(char::is_whitespace) {
        let tail = trimmed[title..].trim_start();
        if tail.starts_with('\"') || tail.starts_with('\'') {
            &trimmed[..title]
        } else {
            trimmed
        }
    } else {
        trimmed
    };
    percent_decode(inner)
}

fn percent_decode(text: &str) -> Result<String, String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'%' {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        if i + 2 >= bytes.len() {
            return Err(format!("链接的百分号转义不完整：{text}"));
        }
        let hex = |b: u8| -> Option<u8> {
            match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' => Some(b - b'a' + 10),
                b'A'..=b'F' => Some(b - b'A' + 10),
                _ => None,
            }
        };
        let Some(high) = hex(bytes[i + 1]) else {
            return Err(format!("链接的百分号转义无效：{text}"));
        };
        let Some(low) = hex(bytes[i + 2]) else {
            return Err(format!("链接的百分号转义无效：{text}"));
        };
        out.push(high * 16 + low);
        i += 3;
    }
    String::from_utf8(out).map_err(|_| format!("链接路径不是有效 UTF-8：{text}"))
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(Path::new("\\")),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

pub fn slug(text: &str) -> String {
    let mut out = String::new();
    for ch in text.trim().chars().flat_map(char::to_lowercase) {
        if ch.is_whitespace() {
            out.push('-');
        } else if ch.is_alphanumeric() || matches!(ch, '-' | '_') {
            out.push(ch);
        }
    }
    out
}

pub fn anchor_line(bytes: &[u8], anchor: &str) -> Option<u64> {
    let (nodes, _) = crate::outline::parse(bytes);
    let wanted = slug(anchor);
    let mut occurrences = std::collections::HashMap::<String, usize>::new();
    for node in nodes {
        let base = slug(&node.text);
        let n = occurrences.entry(base.clone()).or_insert(0);
        let candidate = if *n == 0 {
            base.clone()
        } else {
            format!("{base}-{n}")
        };
        *n += 1;
        if candidate == wanted {
            return Some(node.line);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_relative_absolute_chinese_and_space_paths() {
        let current = Path::new(r"F:\work\docs\guide.md");
        let Destination::File { path, anchor } =
            resolve(current, "<../参考 文档.md>#第二节").unwrap()
        else {
            panic!("必须是文件")
        };
        assert_eq!(path, Path::new(r"F:\work\参考 文档.md"));
        assert_eq!(anchor.as_deref(), Some("第二节"));

        let Destination::File { path, .. } = resolve(current, r"F:\tmp\a b.md").unwrap()
        else {
            panic!("必须是绝对文件")
        };
        assert_eq!(path, Path::new(r"F:\tmp\a b.md"));

        let Destination::File { path, .. } = resolve(current, "%E4%B8%AD%E6%96%87.md").unwrap()
        else {
            panic!("必须是解码后的文件")
        };
        assert_eq!(path, Path::new(r"F:\work\docs\中文.md"));
    }

    #[test]
    fn current_document_anchors_and_duplicate_headings_work() {
        let current = Path::new(r"F:\work\guide.md");
        assert_eq!(
            resolve(current, "#安装 指南"),
            Ok(Destination::Current {
                anchor: "安装 指南".into()
            })
        );
        let bytes = "# 安装 指南\n# 其它\n# 安装 指南\n".as_bytes();
        assert_eq!(anchor_line(bytes, "安装-指南"), Some(1));
        assert_eq!(anchor_line(bytes, "安装-指南-1"), Some(3));
        assert_eq!(anchor_line(bytes, "不存在"), None);
    }

    #[test]
    fn rejects_protocols_controls_bad_escapes_and_drive_relative_paths() {
        let current = Path::new(r"F:\work\guide.md");
        for raw in ["https://example.com", "http://x", "mailto:a@b", "//host/share"] {
            assert!(resolve(current, raw).is_err(), "{raw}");
        }
        assert!(resolve(current, "bad%2.md").is_err());
        assert!(resolve(current, "bad\0.md").is_err());
        assert!(resolve(current, "bad%00.md").is_err());
        assert!(resolve(current, "C:relative.md").is_err());
        assert!(resolve(current, "<missing.md").is_err());
    }
}
