use std::path::Path;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathFilters {
    include: Vec<String>,
    exclude: Vec<String>,
}

impl PathFilters {
    pub fn parse(include: &str, exclude: &str) -> Result<Self, String> {
        Ok(Self {
            include: parse_list(include)?,
            exclude: parse_list(exclude)?,
        })
    }

    pub fn allows(&self, path: &Path) -> bool {
        if self.include.is_empty() && self.exclude.is_empty() {
            return true;
        }
        let path = path.to_string_lossy().replace('\\', "/");
        let basename = path.rsplit('/').next().unwrap_or(&path);
        let included = self.include.is_empty()
            || self
                .include
                .iter()
                .any(|pattern| matches_pattern(pattern, &path, basename));
        included
            && !self
                .exclude
                .iter()
                .any(|pattern| matches_pattern(pattern, &path, basename))
    }

    /// 预览 / 报告里显示的包含模式（空 = `（无）`）。
    pub fn include_text(&self) -> String {
        if self.include.is_empty() {
            "（无）".into()
        } else {
            self.include.join("; ")
        }
    }

    /// 预览 / 报告里显示的排除模式（空 = `（无）`）。
    pub fn exclude_text(&self) -> String {
        if self.exclude.is_empty() {
            "（无）".into()
        } else {
            self.exclude.join("; ")
        }
    }
}

fn parse_list(text: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for raw in text.split(';') {
        let pattern = raw.trim();
        if pattern.is_empty() {
            continue;
        }
        if pattern.chars().count() > 256 {
            return Err("路径过滤模式最长 256 个字符".into());
        }
        if pattern.chars().any(char::is_control) {
            return Err("路径过滤模式不能包含控制字符".into());
        }
        out.push(pattern.replace('\\', "/"));
        if out.len() > 64 {
            return Err("每组路径过滤最多 64 项".into());
        }
    }
    Ok(out)
}

fn matches_pattern(pattern: &str, path: &str, basename: &str) -> bool {
    let pattern_chars: Vec<char> = pattern.chars().collect();
    let target = if pattern.contains('/') {
        path
    } else {
        basename
    };
    let target_chars: Vec<char> = target.chars().collect();
    let mut memo = vec![vec![None; target_chars.len() + 1]; pattern_chars.len() + 1];
    glob_match(&pattern_chars, &target_chars, 0, 0, &mut memo)
}

fn glob_match(
    pattern: &[char],
    text: &[char],
    p: usize,
    t: usize,
    memo: &mut [Vec<Option<bool>>],
) -> bool {
    if let Some(answer) = memo[p][t] {
        return answer;
    }
    let answer = if p == pattern.len() {
        t == text.len()
    } else if pattern[p] == '*' {
        let double = pattern.get(p + 1) == Some(&'*');
        let next = if double { p + 2 } else { p + 1 };
        glob_match(pattern, text, next, t, memo)
            || (t < text.len()
                && (double || text[t] != '/')
                && glob_match(pattern, text, p, t + 1, memo))
    } else if t < text.len() && pattern[p] == '?' && text[t] != '/' {
        glob_match(pattern, text, p + 1, t + 1, memo)
    } else if t < text.len() && pattern[p].eq_ignore_ascii_case(&text[t]) {
        glob_match(pattern, text, p + 1, t + 1, memo)
    } else {
        false
    };
    memo[p][t] = Some(answer);
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_filters_accept_without_path_conversion() {
        assert!(PathFilters::default().allows(Path::new("any/file.rs")));
    }

    #[test]
    fn include_and_exclude_use_relative_globs() {
        let filters = PathFilters::parse("*.rs; *.md", "*.min.rs; generated/**").unwrap();
        assert!(filters.allows(Path::new("src/main.rs")));
        assert!(filters.allows(Path::new("README.md")));
        assert!(!filters.allows(Path::new("src/main.min.rs")));
        assert!(!filters.allows(Path::new("src/main.js")));
        assert!(!filters.allows(Path::new("generated/main.rs")));
        assert!(PathFilters::parse("", "target/**")
            .unwrap()
            .allows(Path::new("src/main.rs")));
        assert!(PathFilters::parse("src/**", "")
            .unwrap()
            .allows(Path::new("src\\main.rs")));
        assert!(PathFilters::parse("**/test_?.rs", "")
            .unwrap()
            .allows(Path::new("tests/test_a.rs")));
    }

    #[test]
    fn invalid_filters_are_visible_errors() {
        assert!(PathFilters::parse("bad\npattern", "").is_err());
        assert!(PathFilters::parse(&"x".repeat(257), "").is_err());
        let too_many = (0..65).map(|_| "x").collect::<Vec<_>>().join(";");
        assert!(PathFilters::parse(&too_many, "").is_err());
    }
}
