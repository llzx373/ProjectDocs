//! `文件[:行[:列]]` 目标解析。
//!
//! R0 **不打开文件**，但有两件事必须现在就做对，且都只需一次扫描、零堆分配：
//!
//! 1. 认出「这是目标还是别的参数」，供 R1 直接接手（SPEC §9.2 的 CLI 契约）；
//! 2. 顺带确认行/列走 `u64`（SPEC §5.3），而不是 `usize`。
//!
//! # Windows 路径的陷阱
//!
//! `C:\tmp\a.txt` 里有冒号。判定办法不是「有没有冒号」，而是「冒号右边是不是纯数字」：
//! 盘符后面紧跟 `\`，`rsplit_once(':')` 得到 `\tmp\a.txt`，不是数字 → 整体视为路径。
//! 这比「检测盘符前缀」简单，也顺带正确处理了 `weird:name` 这种文件名。

use projectdocs_core::LineNo;

/// 解析成功的定位目标。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target<'a> {
    /// 文件路径（原样切片，未做规范化）。
    pub path: &'a str,
    /// 起始行（0 基？—— 此处保持用户输入的 1 基语义，R1 打开时再减 1）。
    pub line: Option<LineNo>,
    /// 起始列。
    pub col: Option<LineNo>,
}

/// 解析 `文件[:行[:列]]`。
///
/// 解析不出数字尾巴时整体当作路径，**不报错** —— 文件名里合法地可以含冒号。
pub fn split(arg: &str) -> Target<'_> {
    let plain = Target {
        path: arg,
        line: None,
        col: None,
    };

    let Some((head, last)) = arg.rsplit_once(':') else {
        return plain;
    };
    let Some(last_no) = parse_no(last) else {
        return plain;
    };

    // 有 `:数字` 了，再往前看是否还有 `:数字`。
    let Some((path, mid)) = head.rsplit_once(':') else {
        // `名字:数字` —— 这是「文件 + 行」，不是「文件 + 列」。
        return Target {
            path: head,
            line: Some(last_no),
            col: None,
        };
    };
    match parse_no(mid) {
        Some(line) => Target {
            path,
            line: Some(line),
            col: Some(last_no),
        },
        None => plain,
    }
}

/// 把一个 `:` 后面的片段解析成行/列号。空串或含非数字即失败。
#[inline]
fn parse_no(s: &str) -> Option<LineNo> {
    if s.is_empty() {
        return None;
    }
    s.parse::<LineNo>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t<'a>(path: &'a str, line: Option<LineNo>, col: Option<LineNo>) -> Target<'a> {
        Target { path, line, col }
    }

    #[test]
    fn plain_path_has_no_position() {
        assert_eq!(split("a.txt"), t("a.txt", None, None));
        assert_eq!(split(r"C:\tmp\a.txt"), t(r"C:\tmp\a.txt", None, None));
    }

    #[test]
    fn path_with_line_and_column() {
        assert_eq!(split("a.txt:12"), t("a.txt", Some(12), None));
        assert_eq!(split("a.txt:12:3"), t("a.txt", Some(12), Some(3)));
        assert_eq!(
            split(r"C:\tmp\a.txt:12:3"),
            t(r"C:\tmp\a.txt", Some(12), Some(3))
        );
    }

    #[test]
    fn non_numeric_tail_stays_in_the_path() {
        assert_eq!(split("weird:name"), t("weird:name", None, None));
        assert_eq!(split("a.txt:"), t("a.txt:", None, None));
        assert_eq!(split("a.txt:12:x"), t("a.txt:12:x", None, None));
    }

    #[test]
    fn huge_line_numbers_survive_as_u64() {
        assert_eq!(split("f:1099511627777").line, Some(1_099_511_627_777u64));
    }
}
