//! 核心错误类型。
//!
//! 手写 `Display` + `Error`，**不引 `thiserror`**：本 crate 位于启动关键路径上，
//! 派生宏的产物（连同 syn/quote/proc-macro2 的编译期成本）换不来这十几个实现。
//!
//! 错误变体刻意保持「少而具体」：能说出发生了什么、在哪个阶段，而不是 `Other(String)`。

use std::fmt;
use std::io;

use crate::ids::ByteOffset;

/// 核心层错误。
#[derive(Debug)]
pub enum CoreError {
    /// 平台能力不可用（非 Windows 构建、或系统 API 缺失）。
    Unsupported {
        /// 具体是哪项能力。
        what: &'static str,
    },
    /// I/O 失败，附带出错的路径（如果知道）。
    Io {
        /// 出错的路径；`None` 表示与具体文件无关。
        path: Option<String>,
        /// 底层错误。
        source: io::Error,
    },
    /// 偏移越界。所有偏移都是 `u64`，这条错误是「越界」而非「溢出」的单一出口。
    OffsetOutOfRange {
        /// 请求的偏移。
        offset: ByteOffset,
        /// 可用长度。
        len: ByteOffset,
    },
}

impl CoreError {
    /// 构造「平台/能力不支持」错误。
    pub fn unsupported(what: &'static str) -> Self {
        Self::Unsupported { what }
    }

    /// 构造 I/O 错误，附带路径上下文。
    pub fn io_with_path(path: impl Into<String>, source: io::Error) -> Self {
        Self::Io {
            path: Some(path.into()),
            source,
        }
    }
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported { what } => write!(f, "平台暂不支持：{what}"),
            Self::Io {
                path: Some(p),
                source,
            } => write!(f, "I/O 失败 {p}: {source}"),
            Self::Io { path: None, source } => write!(f, "I/O 失败: {source}"),
            Self::OffsetOutOfRange { offset, len } => {
                write!(f, "偏移越界：offset={offset} len={len}")
            }
        }
    }
}

impl std::error::Error for CoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

impl From<io::Error> for CoreError {
    fn from(source: io::Error) -> Self {
        Self::Io { path: None, source }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_mentions_the_reason() {
        let e = CoreError::unsupported("窗口创建");
        assert!(e.to_string().contains("窗口创建"));

        let e = CoreError::OffsetOutOfRange { offset: 10, len: 4 };
        let s = e.to_string();
        assert!(s.contains("offset=10") && s.contains("len=4"));
    }

    #[test]
    fn io_error_keeps_source() {
        use std::error::Error as _;
        let e = CoreError::io_with_path("a.txt", io::Error::other("boom"));
        assert!(e.to_string().contains("a.txt"));
        assert!(e.source().is_some());
    }
}
