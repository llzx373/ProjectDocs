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
    /// 文件在映射之后被外部改动（大小或修改时间变化）。
    ///
    /// 这条错误存在的全部意义是 **NFR-2.3**：映射前校验元信息，变化就拒绝换窗口。
    /// 没有它，一个被截断的文件会让进程访问已不存在的页 —— 那是访问违例（崩溃），
    /// 不是可恢复错误。所以这里宁可返回错误，也绝不让映射越界。
    FileChanged {
        /// 出错的路径（若知道）。
        path: Option<String>,
        /// 建立映射时记录的大小。
        mapped_len: ByteOffset,
        /// 现在看到的大小。
        current_len: ByteOffset,
        /// 建立映射时记录的修改时间（纳秒，自 UNIX epoch；`None` 表示文件系统不提供）。
        mapped_mtime: Option<i128>,
        /// 现在看到的修改时间。
        current_mtime: Option<i128>,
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
            Self::FileChanged {
                path,
                mapped_len,
                current_len,
                mapped_mtime,
                current_mtime,
            } => {
                match path {
                    Some(p) => write!(f, "文件在打开后被修改 {p}：")?,
                    None => write!(f, "文件在打开后被修改：")?,
                }
                if mapped_len != current_len {
                    write!(f, "大小 {mapped_len} → {current_len} 字节；")?;
                }
                if mapped_mtime != current_mtime {
                    write!(f, "修改时间已变化；")?;
                }
                write!(f, "已停止读取，请重新打开")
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

    #[test]
    fn file_changed_says_what_changed() {
        let e = CoreError::FileChanged {
            path: Some("big.bin".into()),
            mapped_len: 1024,
            current_len: 512,
            mapped_mtime: Some(1),
            current_mtime: Some(1),
        };
        let s = e.to_string();
        assert!(s.contains("big.bin"), "{s}");
        assert!(s.contains("1024 → 512"), "{s}");
    }
}
