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
    /// **F5**：删除被取消（系统策略强制确认，或用户在那一次删除里点了取消）。
    Cancelled,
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
            Self::Cancelled => "删除被取消（没有改动任何文件）".to_string(),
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

/// **F5-1**：删除能力（回收站 / 永久）。
///
/// # 为什么它是**另一个** trait 而不是 [`FileOps`] 的一对方法
///
/// 测试替身的需求完全不同：`FileOps` 的替身要能"假装写成功"，而删除的替身
/// **绝不能**真的碰文件系统 —— 跑一次测试就往用户的回收站里扔东西是不可接受的。
/// 分开之后，删除的所有单测都走 [`CountingDelete`]，真实调用只在应用路径上。
pub trait DeleteOps {
    /// 删除一个文件或目录。`permanent == false` 时进回收站（可还原）。
    fn delete(&self, path: &Path, permanent: bool) -> Result<(), OpError>;
}

/// 真实的删除（**Windows**：`SHFileOperationW` + `FOF_ALLOWUNDO`）。
///
/// # 为什么用 `SHFileOperationW` 而不是 `IFileOperation`
///
/// 计划里写的是 `IFileOperation`。选老 API 的理由：它**一个结构体、一次调用**，
/// 不需要 `CoInitialize`、不需要实现 `IFileOperationProgressSink`，也不会在错误路径
/// 上留下一个未释放的 COM 对象。而本项要的全部能力是"删一个路径、能进回收站" ——
/// `IFileOperation` 多出来的能力（批量、进度、自定义确认）这里一个都不用。
/// 代价是它被标记为 deprecated（不推荐新代码使用），这一点写在 `Cargo.toml` 的
/// `Win32_UI_Shell` 注释与本条里，而不是隐瞒。
#[derive(Debug, Clone, Copy, Default)]
pub struct RealDelete;

impl DeleteOps for RealDelete {
    fn delete(&self, path: &Path, permanent: bool) -> Result<(), OpError> {
        sh_delete(path, permanent)
    }
}

#[cfg(windows)]
fn sh_delete(path: &Path, permanent: bool) -> Result<(), OpError> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::{
        SHFileOperationW, SHFILEOPSTRUCTW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI,
        FOF_SILENT, FO_DELETE,
    };
    // `pFrom` 要求**双 NUL 结尾**的宽字符串列表。
    let mut from: Vec<u16> = path.as_os_str().encode_wide().collect();
    from.push(0);
    from.push(0);
    let mut flags = FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI;
    if !permanent {
        flags |= FOF_ALLOWUNDO;
    }
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE as u32,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: flags.0 as u16,
        ..Default::default()
    };
    // SAFETY: `op` 与 `from` 都在本函数栈上活着，调用期间有效。
    let rc = unsafe { SHFileOperationW(&mut op) };
    if op.fAnyOperationsAborted.as_bool() {
        // 用户在一次本该无确认的删除里取消了（策略强制 / 文件属性）——
        // 这不是"成功"，也不是系统错误，单独说一句。
        return Err(OpError::Cancelled);
    }
    if rc != 0 {
        return Err(OpError::from_io(&std::io::Error::from_raw_os_error(rc as i32)));
    }
    Ok(())
}

#[cfg(not(windows))]
fn sh_delete(_path: &Path, _permanent: bool) -> Result<(), OpError> {
    // 非 Windows 构建里窗口路径本来就是存根；删除也一样。
    Err(OpError::Other(0))
}

/// **F5-1**：删除一个路径（按 `permanent` 决定进不进回收站）。
pub fn delete_path(path: &Path, permanent: bool, ops: &impl DeleteOps) -> Result<(), OpError> {
    ops.delete(path, permanent)
}

/// **F5-4**：一次删除的**结果清单**（成功哪些、失败哪些、每条为什么）。
///
/// # 为什么它不是 `Result<(), OpError>`
///
/// 批量删除（F6 的多选）会**部分成功**：5 个里删掉 4 个、1 个被占用。此时回一个
/// `Err` 等于对用户说"什么都没成"，回 `Ok` 又等于说"全成了"。结果清单是唯一诚实的
/// 形状，而且它让"成功 N / 失败 M + 每条原因"这句话有地方可算。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeleteReport {
    /// 真的删掉了的。
    pub done: Vec<PathBuf>,
    /// 失败的（路径 + 原因）。
    pub failed: Vec<(PathBuf, OpError)>,
}

impl DeleteReport {
    /// 一条都没失败吗。
    pub fn all_ok(&self) -> bool {
        self.failed.is_empty()
    }

    /// 状态栏那一句话（成功 N / 失败 M + 前几条原因）。
    ///
    /// 原因只列**前三条**：状态栏是一行，列满十项会让"删了几个"这件事本身被挤掉；
    /// 剩下的用「等 M 项」收尾 —— 用户能从树里看到哪些还在。
    pub fn summary(&self, permanent: bool) -> String {
        let done = self.done.len();
        let failed = self.failed.len();
        if failed == 0 {
            return if permanent {
                format!("已永久删除 {done} 项（不可从回收站还原）")
            } else {
                format!("已删除 {done} 项（可从回收站还原）")
            };
        }
        let mut text = if done == 0 {
            format!("删除失败：{failed} 项")
        } else {
            format!("删除完成：成功 {done} 项，失败 {failed} 项")
        };
        text.push_str("；原因：");
        for (index, (path, error)) in self.failed.iter().take(3).enumerate() {
            if index > 0 {
                text.push('、');
            }
            text.push_str(&format!("{}（{}）", display_name(path), error.message()));
        }
        if failed > 3 {
            text.push_str(&format!(" 等 {failed} 项"));
        }
        text
    }
}

/// **F5-4**：删一组路径，逐条记账（某个失败不会中断其余的）。
pub fn delete_many(
    paths: &[PathBuf],
    permanent: bool,
    ops: &impl DeleteOps,
) -> DeleteReport {
    let mut report = DeleteReport::default();
    for path in paths {
        match delete_path(path, permanent, ops) {
            Ok(()) => report.done.push(path.clone()),
            Err(error) => report.failed.push((path.clone(), error)),
        }
    }
    report
}

/// 路径最后一段（状态栏里只写名字，整条路径会把"成功 N 失败 M"挤掉）。
pub fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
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
    ///
    /// 只有测试用它：生产路径不需要"预先知道要写几次"，而把它留在生产代码里
    /// 会让编译器报死代码。`cfg(test)` 而不是 `allow(dead_code)` —— 后者会把
    /// "它其实没人用"这件事藏起来。
    #[cfg(test)]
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
        fn create_dir(&self, _path: &Path) -> Result<(), OpError> {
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

    /// **F5-4**：删除清单 —— 部分成功要说清"成功几个、失败几个、为什么"。
    #[test]
    fn delete_many_reports_success_and_failure_per_path() {
        use std::cell::RefCell;
        #[derive(Default)]
        struct Recording {
            calls: RefCell<Vec<PathBuf>>,
            fail_for: Vec<&'static str>,
        }
        impl DeleteOps for Recording {
            fn delete(&self, path: &Path, _permanent: bool) -> Result<(), OpError> {
                self.calls.borrow_mut().push(path.to_path_buf());
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if self.fail_for.contains(&name) {
                    Err(OpError::InUse)
                } else {
                    Ok(())
                }
            }
        }

        let paths = vec![
            PathBuf::from("C:\\p\\ok1.txt"),
            PathBuf::from("C:\\p\\busy.txt"),
            PathBuf::from("C:\\p\\ok2.txt"),
        ];
        let ops = Recording {
            fail_for: vec!["busy.txt"],
            ..Default::default()
        };
        let report = delete_many(&paths, false, &ops);
        assert_eq!(ops.calls.borrow().len(), 3, "失败的也要继续删后面的");
        assert_eq!(report.done.len(), 2);
        assert_eq!(report.failed.len(), 1);
        assert!(!report.all_ok());

        let text = report.summary(false);
        assert!(text.contains("成功 2 项"), "{text}");
        assert!(text.contains("失败 1 项"), "{text}");
        assert!(text.contains("busy.txt"), "要写出是哪一项：{text}");
        assert!(text.contains("被别的程序占用"), "要写出原因：{text}");

        // 全成功：一句话说清并给"可还原"的提示。
        let ok = delete_many(&paths[..1], false, &Recording::default());
        assert!(ok.all_ok());
        assert_eq!(ok.summary(false), "已删除 1 项（可从回收站还原）");
        assert_eq!(ok.summary(true), "已永久删除 1 项（不可从回收站还原）");

        // 全失败。
        let all_failed = delete_many(
            &[PathBuf::from("C:\\p\\a.txt")],
            false,
            &Recording {
                fail_for: vec!["a.txt"],
                ..Default::default()
            },
        );
        assert_eq!(all_failed.done.len(), 0);
        assert!(all_failed.summary(false).starts_with("删除失败：1 项"), "{}", all_failed.summary(false));

        // 超过三条原因时收尾成「等 N 项」—— 状态栏只有一行。
        let many: Vec<PathBuf> = (0..5).map(|i| PathBuf::from(format!("C:\\p\\f{i}.txt"))).collect();
        let names: Vec<&'static str> = vec!["f0.txt", "f1.txt", "f2.txt", "f3.txt", "f4.txt"];
        let report = delete_many(
            &many,
            false,
            &Recording {
                fail_for: names,
                ..Default::default()
            },
        );
        let text = report.summary(false);
        assert!(text.contains("等 5 项"), "超过三条要收尾：{text}");
    }
    /// **F5-1**：删除走 `DeleteOps` —— 替身记下"删了什么、进不进回收站"。
    #[test]
    fn delete_path_asks_the_ops_layer_with_the_right_mode() {
        use std::cell::RefCell;
        #[derive(Default)]
        struct Counting {
            calls: RefCell<Vec<(PathBuf, bool)>>,
            fail_with: Option<OpError>,
        }
        impl DeleteOps for Counting {
            fn delete(&self, path: &Path, permanent: bool) -> Result<(), OpError> {
                self.calls.borrow_mut().push((path.to_path_buf(), permanent));
                match self.fail_with {
                    Some(error) => Err(error),
                    None => Ok(()),
                }
            }
        }

        let ops = Counting::default();
        let path = PathBuf::from("C:\\p\\a.txt");
        assert_eq!(delete_path(&path, false, &ops), Ok(()));
        assert_eq!(delete_path(&path, true, &ops), Ok(()));
        assert_eq!(
            *ops.calls.borrow(),
            vec![(path.clone(), false), (path.clone(), true)],
            "两次调用分别对应「回收站」与「永久删除」"
        );

        let failing = Counting {
            fail_with: Some(OpError::Denied),
            ..Default::default()
        };
        assert_eq!(delete_path(&path, false, &failing), Err(OpError::Denied));
        assert_eq!(
            OpError::Cancelled.message(),
            "删除被取消（没有改动任何文件）",
            "取消不是错误码，也要有自己的一句话"
        );
    }

    /// **F5-1**：真实的**永久**删除（`SHFileOperationW`）在临时文件上验证。
    ///
    /// # 为什么不测「进回收站」那条
    ///
    /// 跑一次测试就往用户的回收站里扔一个文件是不可接受的副作用 —— 而且它需要
    /// 用户事后手动清空。回收站模式与永久模式共用**同一次**系统调用，只差一个
    /// `FOF_ALLOWUNDO` 标志（`delete_path` 的替身断言已经钉住"模式传对了"），
    /// 所以这里只验证"调用本身能真的删掉一个文件"。
    #[cfg(windows)]
    #[test]
    fn a_real_permanent_delete_removes_the_file() {
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/tree_ops",
            "delete-permanently",
            ".txt",
            b"bye\n",
        );
        assert!(file.path().exists(), "前提：文件先存在");
        assert_eq!(
            delete_path(&file.path().to_path_buf(), true, &RealDelete),
            Ok(())
        );
        assert!(!file.path().exists(), "永久删除之后文件必须没了");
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
