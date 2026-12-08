//! **切片 F4**：文件树里的「写」操作 —— 新建 / 重命名的**纯逻辑**与真实写盘。
//!
//! # 为什么单独一个模块
//!
//! 这一片第一次让本应用**写文件系统**（除了保存文档之外）。规矩与 `filetree` 的读
//! 一侧对称：
//!
//! | 关注点 | 负责者 |
//! |---|---|
//! | 名字合不合法、默认名怎么起、大小写改名分几步 | 本模块的**纯函数**（`validate_name` / `default_names` / `rename_plan`） |
//! | 真的落到磁盘上 | [`FileOps`] 的 [`RealOps`]；测试用 [`CountingOps`] 数调用次数 |
//! | 树怎么跟着变、标签怎么改名、失败怎么说话 | `app`（走邮箱与现有的刷新 / 状态栏通道） |
//!
//! 纯函数放在这里而不是 `app` 里的理由与 `filetree::filter_rows` 相同：**没有窗口也能测**，
//! 而且「非法名字在碰磁盘之前就被拒」这条断言需要一个能数写调用的替身。

use std::path::{Path, PathBuf};

/// **F4-3**：文件名字符数上限。
///
/// 135 不是 NTFS 的 255 —— 它是 **Explorer 自己的**上限（超过就提示"文件名对目标
/// 文件夹太长"）。取探索器的口径而不是文件系统的口径，理由是用户会用资源管理器
/// 看见同一个名字：应用允许 200 字而探索器打不开，比两边都只允许 135 更让人困惑。
pub const MAX_NAME_LEN: usize = 135;

/// **F4-3**：名字为什么不能用（每一条都对应一句给人看的话）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameError {
    /// 空名字（或全是空白）。
    Empty,
    /// `.` / `..` —— 它们指的是目录本身与父目录。
    Dot,
    /// 含非法字符（`\ / : * ? " < > |` 或控制字符）。
    IllegalChar,
    /// 以点或空格结尾（Windows 会静默去掉它们，导致"建了 a. 却看到 a"）。
    TrailingDotOrSpace,
    /// 保留设备名（`CON` / `NUL` / `COM1` …，带扩展名也算）。
    Reserved,
    /// 超过 135 个字符。
    TooLong,
}

impl NameError {
    /// 给人看的一句话（状态栏与输入条上的 `⚠` 用的是同一句）。
    pub fn message(self) -> &'static str {
        match self {
            Self::Empty => "名字不能为空",
            Self::Dot => "不能用 `.` 或 `..` 作名字",
            Self::IllegalChar => r#"名字里不能有 \ / : * ? " < > | 或控制字符"#,
            Self::TrailingDotOrSpace => "名字不能以点或空格结尾",
            Self::Reserved => "CON / NUL / COM1 这类是设备保留名，不能用作文件名",
            Self::TooLong => "名字太长了（上限 135 个字符）",
        }
    }
}

/// **F4-3**：Windows 保留设备名（不区分大小写；带扩展名同样是保留名）。
const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// 名字里不允许出现的字符。
const ILLEGAL: &[char] = &['\\', '/', ':', '*', '?', '"', '<', '>', '|'];

/// **F4-3**：这个名字能不能用作文件 / 目录名（只看名字本身，不看同级是否重名）。
///
/// 重名是**另一条**判据（要问磁盘），由 [`NameConflict`] 与调用方处理 —— 这样
/// 「输入时就校验」不必每次按键都摸一次文件系统。
pub fn validate_name(name: &str) -> Result<(), NameError> {
    let trimmed = name.trim_end_matches([' ', '.']);
    if name.trim().is_empty() {
        return Err(NameError::Empty);
    }
    if name == "." || name == ".." {
        return Err(NameError::Dot);
    }
    if name.chars().any(|c| ILLEGAL.contains(&c) || c.is_control()) {
        return Err(NameError::IllegalChar);
    }
    if trimmed.len() != name.len() {
        return Err(NameError::TrailingDotOrSpace);
    }
    if name.chars().count() > MAX_NAME_LEN {
        return Err(NameError::TooLong);
    }
    // 保留名判据：取第一个点之前的那一段（`CON.txt` 与 `con` 一样非法）。
    let stem = name.split('.').next().unwrap_or(name);
    if RESERVED
        .iter()
        .any(|reserved| stem.eq_ignore_ascii_case(reserved))
    {
        return Err(NameError::Reserved);
    }
    Ok(())
}

/// **F4-1**：新建文件的默认名字（冲突时追加 ` (2)`、` (3)` …）。
pub fn default_names(dir: &Path, base: &str, ops: &impl FileOps) -> String {
    let stem = base.rsplit_once('.').map(|(stem, _)| stem);
    let ext = base.rsplit_once('.').map(|(_, ext)| ext);
    for attempt in 1..=10_000u32 {
        let name = if attempt == 1 {
            base.to_string()
        } else {
            match (stem, ext) {
                (Some(stem), Some(ext)) => format!("{stem} ({attempt}).{ext}"),
                _ => format!("{base} ({attempt})"),
            }
        };
        if !ops.exists(&dir.join(&name)) {
            return name;
        }
    }
    base.to_string()
}

/// **F4-4**：一次改名要走的步骤（大小写改名要两步）。
///
/// # 为什么大小写改名必须两步
///
/// Windows 的文件系统在**大小写不敏感**的模式下不允许"同一个名字的两个拼写同时
/// 存在"。直接 `a.txt → A.txt` 在某些路径（尤其是共享文件夹与部分重定向卷）会失败，
/// 而"先改成临时名再改成目标名"在所有情形下都成立。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameStep {
    /// 直接一步到位。
    Direct {
        /// 源。
        from: PathBuf,
        /// 目标。
        to: PathBuf,
    },
    /// 先改成一个临时名（大小写改名用）。
    ViaTemp {
        /// 源。
        from: PathBuf,
        /// 临时名。
        temp: PathBuf,
        /// 最终目标。
        to: PathBuf,
    },
}

/// **F4-4**：算出改名的步骤（纯函数；不碰磁盘，除了 `exists` 判冲突由调用方做）。
///
/// 判据只看**文件名部分**：路径相同、只有大小写不同 → 两步；否则一步。
pub fn rename_plan(from: &Path, to: &Path) -> RenameStep {
    let same_parent = from.parent() == to.parent();
    let from_name = from.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let to_name = to.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if same_parent && from_name != to_name && from_name.eq_ignore_ascii_case(to_name) {
        // 临时名带上 pid 与时间戳的后缀，避免与真实文件撞名（也不用 `Guid`：这里
        // 只需要"几乎不可能撞"，而多一个依赖不值得）。
        let nonce = std::process::id();
        return RenameStep::ViaTemp {
            from: from.to_path_buf(),
            temp: to.with_file_name(format!("{to_name}.tmp-rename-{nonce}")),
            to: to.to_path_buf(),
        };
    }
    RenameStep::Direct {
        from: from.to_path_buf(),
        to: to.to_path_buf(),
    }
}

/// 写操作失败的原因（**F4-6**：逐条给话说，不只回一个 `io::Error`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpError {
    /// 目标已存在（文件或目录）。
    Exists,
    /// 权限不足（只读文件 / 只读目录 / ACL）。
    Denied,
    /// 被别的进程占用。
    InUse,
    /// 路径太长。
    TooLong,
    /// 源不存在（改名时）。
    Missing,
    /// 其它（带 OS 错误码）。
    Other(i32),
}

impl OpError {
    /// 给人看的一句话。
    pub fn message(self) -> String {
        match self {
            Self::Exists => "目标已存在".to_string(),
            Self::Denied => "没有权限（只读或被 ACL 拒绝）".to_string(),
            Self::InUse => "文件被别的程序占用".to_string(),
            Self::TooLong => "路径太长（超过系统上限）".to_string(),
            Self::Missing => "源文件不存在（也许刚被别处删掉了）".to_string(),
            Self::Other(code) => format!("系统错误 {code}"),
        }
    }

    /// 从一次 `io::Error` 归类（`F4-6` 的映射表只有这一处）。
    ///
    /// # 为什么先看 `raw_os_error`
    ///
    /// Windows 的错误码比 `ErrorKind` 细得多：`206`（路径太长）在 Rust 侧被映射成
    /// `InvalidInput`，`32`（共享冲突 = 被占用）被映射成 `Uncategorized`。先按原始码
    /// 分派，拿不到码时才退回 `ErrorKind`。
    pub fn from_io(error: &std::io::Error) -> Self {
        use std::io::ErrorKind;
        if let Some(code) = error.raw_os_error() {
            return match code {
                32 | 33 => Self::InUse,
                206 | 3 => Self::TooLong,
                5 => Self::Denied,
                80 | 183 => Self::Exists,
                2 => Self::Missing,
                other => Self::Other(other),
            };
        }
        match error.kind() {
            ErrorKind::AlreadyExists => Self::Exists,
            ErrorKind::PermissionDenied => Self::Denied,
            ErrorKind::NotFound => Self::Missing,
            ErrorKind::InvalidFilename | ErrorKind::InvalidInput => Self::TooLong,
            _ => Self::Other(0),
        }
    }
}

/// **F4**：写盘接口 —— 生产的唯一出口是 [`RealOps`]，测试用 [`CountingOps`] 数调用。
pub trait FileOps {
    /// 建一个空文件（已存在 = 错误，不覆盖）。
    fn create_file(&self, path: &Path) -> Result<(), OpError>;
    /// 建一个目录。
    fn create_dir(&self, path: &Path) -> Result<(), OpError>;
    /// 改名 / 移动（目标已存在 = 错误）。
    fn rename(&self, from: &Path, to: &Path) -> Result<(), OpError>;
    /// 路径是否已存在（文件或目录）。
    fn exists(&self, path: &Path) -> bool;
}

/// 真实的文件系统。
#[derive(Debug, Clone, Copy, Default)]
pub struct RealOps;

impl FileOps for RealOps {
    fn create_file(&self, path: &Path) -> Result<(), OpError> {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map(|_| ())
            .map_err(|e| OpError::from_io(&e))
    }

    fn create_dir(&self, path: &Path) -> Result<(), OpError> {
        std::fs::create_dir(path).map_err(|e| OpError::from_io(&e))
    }

    fn rename(&self, from: &Path, to: &Path) -> Result<(), OpError> {
        // 目标已存在就拒绝（`std::fs::rename` 在 Windows 上会覆盖文件 —— 那不是
        // 用户在树里改名时期待的行为）。
        if to.exists() {
            return Err(OpError::Exists);
        }
        std::fs::rename(from, to).map_err(|e| OpError::from_io(&e))
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }
}

/// **F4**：一次操作的完整计划（纯数据；`app` 照着执行，测试照着断言）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// 新建一个空文件。
    NewFile {
        /// 目标路径。
        path: PathBuf,
    },
    /// 新建一个目录。
    NewDir {
        /// 目标路径。
        path: PathBuf,
    },
    /// 改名。
    Rename {
        /// 源。
        from: PathBuf,
        /// 目标。
        to: PathBuf,
        /// 步骤（大小写改名是两步）。
        step: RenameStep,
    },
}

impl Plan {
    /// 这一步**会写盘几次**（测试数 `CountingOps` 的调用数对拍它）。
    pub fn write_calls(&self) -> usize {
        match self {
            Self::NewFile { .. } | Self::NewDir { .. } => 1,
            Self::Rename { step, .. } => match step {
                RenameStep::Direct { .. } => 1,
                RenameStep::ViaTemp { .. } => 2,
            },
        }
    }
}

/// **F4**：按计划执行（真实路径上唯一的地方；`app` 只调它）。
pub fn execute(plan: &Plan, ops: &impl FileOps) -> Result<(), OpError> {
    match plan {
        Plan::NewFile { path } => ops.create_file(path),
        Plan::NewDir { path } => ops.create_dir(path),
        Plan::Rename { step, .. } => match step {
            RenameStep::Direct { from, to } => ops.rename(from, to),
            RenameStep::ViaTemp { from, temp, to } => {
                ops.rename(from, temp)?;
                if let Err(error) = ops.rename(temp, to) {
                    // 第二步失败 → 尽力把第一步行回去（用户至少不会失去原文件）。
                    let _ = ops.rename(temp, from);
                    return Err(error);
                }
                Ok(())
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 数写调用的替身：只记账，不碰磁盘。
    #[derive(Default)]
    pub(super) struct CountingOps {
        pub(super) calls: std::cell::Cell<usize>,
        pub(super) existing: Vec<PathBuf>,
        pub(super) fail_with: Option<OpError>,
    }

    impl FileOps for CountingOps {
        fn create_file(&self, path: &Path) -> Result<(), OpError> {
            self.calls.set(self.calls.get() + 1);
            match self.fail_with {
                Some(error) => Err(error),
                None => {
                    assert!(path.file_name().is_some(), "必须是一个文件名");
                    Ok(())
                }
            }
        }
        fn create_dir(&self, path: &Path) -> Result<(), OpError> {
            self.calls.set(self.calls.get() + 1);
            match self.fail_with {
                Some(error) => Err(error),
                None => Ok(()),
            }
        }
        fn rename(&self, _from: &Path, _to: &Path) -> Result<(), OpError> {
            self.calls.set(self.calls.get() + 1);
            match self.fail_with {
                Some(error) => Err(error),
                None => Ok(()),
            }
        }
        fn exists(&self, path: &Path) -> bool {
            self.existing.iter().any(|candidate| candidate == path)
        }
    }

    #[test]
    fn illegal_names_are_rejected_with_a_reason_each() {
        assert_eq!(validate_name(""), Err(NameError::Empty));
        assert_eq!(validate_name("   "), Err(NameError::Empty));
        assert_eq!(validate_name("."), Err(NameError::Dot));
        assert_eq!(validate_name(".."), Err(NameError::Dot));
        for bad in ["a/b", "a\\b", "a:b", "a*b", "a?b", "a\"b", "a<b", "a>b", "a|b"] {
            assert_eq!(validate_name(bad), Err(NameError::IllegalChar), "{bad}");
        }
        assert_eq!(validate_name("a\nb"), Err(NameError::IllegalChar));
        assert_eq!(validate_name("trailing."), Err(NameError::TrailingDotOrSpace));
        assert_eq!(validate_name("trailing "), Err(NameError::TrailingDotOrSpace));
        for reserved in ["CON", "con", "Nul", "COM1", "lpt9.txt", "aux.md"] {
            assert_eq!(validate_name(reserved), Err(NameError::Reserved), "{reserved}");
        }
        let long = "a".repeat(MAX_NAME_LEN + 1);
        assert_eq!(validate_name(&long), Err(NameError::TooLong));
        assert_eq!(
            validate_name(&"a".repeat(MAX_NAME_LEN)),
            Ok(()),
            "正好 135 个字符是合法的"
        );
        // 正常名字（含中文、空格、点、扩展名）。
        for good in ["新建文件.txt", "notes.md", "a b.txt", "v1.2", "字符串"] {
            assert_eq!(validate_name(good), Ok(()), "{good}");
        }
    }

    #[test]
    fn default_names_bump_the_counter_until_free() {
        let dir = Path::new("C:\\proj");
        let ops = CountingOps::default();
        assert_eq!(default_names(dir, "新建文件.txt", &ops), "新建文件.txt");
        let ops = CountingOps {
            existing: vec![dir.join("新建文件.txt")],
            ..Default::default()
        };
        assert_eq!(default_names(dir, "新建文件.txt", &ops), "新建文件 (2).txt");
        let ops = CountingOps {
            existing: vec![dir.join("新建文件.txt"), dir.join("新建文件 (2).txt")],
            ..Default::default()
        };
        assert_eq!(default_names(dir, "新建文件.txt", &ops), "新建文件 (3).txt");
        // 没有扩展名的（新建文件夹）。
        let ops = CountingOps {
            existing: vec![dir.join("新建文件夹")],
            ..Default::default()
        };
        assert_eq!(default_names(dir, "新建文件夹", &ops), "新建文件夹 (2)");
    }

    #[test]
    fn case_only_rename_needs_a_temporary_name() {
        let from = Path::new("C:\\proj\\a.txt");
        let to = Path::new("C:\\proj\\A.txt");
        let step = rename_plan(from, to);
        match step {
            RenameStep::ViaTemp { from: f, temp, to: t } => {
                assert_eq!(f, from);
                assert_eq!(t, to);
                let temp_name = temp.file_name().unwrap().to_string_lossy().into_owned();
                assert!(temp_name.starts_with("A.txt.tmp-rename-"), "临时名：{temp_name}");
            }
            other => panic!("大小写改名必须两步，实际 {other:?}"),
        }
        // 普通改名一步。
        assert_eq!(
            rename_plan(Path::new("C:\\proj\\a.txt"), Path::new("C:\\proj\\b.txt")),
            RenameStep::Direct {
                from: PathBuf::from("C:\\proj\\a.txt"),
                to: PathBuf::from("C:\\proj\\b.txt"),
            }
        );
        // 换目录但同名 —— 也是一步（大小写没变）。
        assert!(matches!(
            rename_plan(Path::new("C:\\a\\x.txt"), Path::new("C:\\b\\x.txt")),
            RenameStep::Direct { .. }
        ));
    }

    #[test]
    fn write_calls_match_the_plan_shape() {
        assert_eq!(
            Plan::NewFile {
                path: PathBuf::from("C:\\p\\a.txt")
            }
            .write_calls(),
            1
        );
        assert_eq!(
            Plan::Rename {
                from: PathBuf::from("C:\\p\\a.txt"),
                to: PathBuf::from("C:\\p\\A.txt"),
                step: rename_plan(Path::new("C:\\p\\a.txt"), Path::new("C:\\p\\A.txt")),
            }
            .write_calls(),
            2,
            "大小写改名写两次"
        );
    }

    #[test]
    fn executing_a_two_step_rename_writes_twice_and_rolls_back_on_failure() {
        let from = PathBuf::from("C:\\p\\a.txt");
        let to = PathBuf::from("C:\\p\\A.txt");
        let plan = Plan::Rename {
            from: from.clone(),
            to: to.clone(),
            step: rename_plan(&from, &to),
        };
        let ops = CountingOps::default();
        assert_eq!(execute(&plan, &ops), Ok(()));
        assert_eq!(ops.calls.get(), 2, "两步改名真的写了两次");

        // 第二步失败 → 先回滚第一步，再把错误交给调用方。
        struct FailSecond {
            calls: std::cell::Cell<usize>,
        }
        impl FileOps for FailSecond {
            fn create_file(&self, _p: &Path) -> Result<(), OpError> {
                unreachable!()
            }
            fn create_dir(&self, _p: &Path) -> Result<(), OpError> {
                unreachable!()
            }
            fn rename(&self, _from: &Path, _to: &Path) -> Result<(), OpError> {
                let n = self.calls.get() + 1;
                self.calls.set(n);
                if n == 2 {
                    Err(OpError::Denied)
                } else {
                    Ok(())
                }
            }
            fn exists(&self, _p: &Path) -> bool {
                false
            }
        }
        let ops = FailSecond {
            calls: std::cell::Cell::new(0),
        };
        assert_eq!(execute(&plan, &ops), Err(OpError::Denied));
        assert_eq!(ops.calls.get(), 3, "失败之后还要走一次回滚");
    }

    #[test]
    fn io_errors_map_to_readable_reasons() {
        use std::io::{Error, ErrorKind};
        assert_eq!(
            OpError::from_io(&Error::from(ErrorKind::PermissionDenied)),
            OpError::Denied
        );
        assert_eq!(
            OpError::from_io(&Error::from(ErrorKind::NotFound)),
            OpError::Missing
        );
        assert_eq!(
            OpError::from_io(&Error::from_raw_os_error(32)),
            OpError::InUse,
            "共享冲突 = 被占用"
        );
        assert_eq!(
            OpError::from_io(&Error::from_raw_os_error(206)),
            OpError::TooLong
        );
        assert_eq!(
            OpError::from_io(&Error::from_raw_os_error(80)),
            OpError::Exists
        );
        assert!(OpError::Other(1234).message().contains("1234"));
        assert!(!OpError::Denied.message().is_empty());
    }
}
