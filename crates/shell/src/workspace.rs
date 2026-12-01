use std::path::{Path, PathBuf};

/// 一个窗口唯一的阅读根。显示与文件访问都使用同一个规范化后的绝对路径。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    root: PathBuf,
}

impl Workspace {
    pub fn new(root: &Path) -> Self {
        let absolute = if root.is_absolute() {
            root.to_path_buf()
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(root)
        };
        let normalized = std::fs::canonicalize(&absolute).unwrap_or(absolute);
        Self {
            root: normalize_windows_prefix(normalized),
        }
    }

    pub fn from_file(path: &Path, cwd: &Path) -> Self {
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
        Self::new(parent.unwrap_or(cwd))
    }

    pub fn from_target(path: &Path, cwd: &Path) -> Self {
        if path.is_dir() {
            Self::new(path)
        } else {
            Self::from_file(path, cwd)
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

#[cfg(windows)]
fn normalize_windows_prefix(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

#[cfg(not(windows))]
fn normalize_windows_prefix(path: PathBuf) -> PathBuf {
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relative_root_becomes_absolute_without_requiring_it_to_exist() {
        let root = Workspace::new(Path::new("this-directory-need-not-exist"));
        assert!(root.root().is_absolute());
        assert!(root.root().ends_with("this-directory-need-not-exist"));
    }

    #[cfg(windows)]
    #[test]
    fn extended_windows_paths_remain_user_readable() {
        assert_eq!(
            normalize_windows_prefix(PathBuf::from(r"\\?\F:\work")),
            PathBuf::from(r"F:\work")
        );
        assert_eq!(
            normalize_windows_prefix(PathBuf::from(r"\\?\UNC\server\share")),
            PathBuf::from(r"\\server\share")
        );
    }

    #[test]
    fn the_first_file_parent_is_the_initial_workspace() {
        let cwd = std::env::current_dir().unwrap();
        let file = cwd.join("src").join("main.rs");
        let workspace = Workspace::from_file(&file, &cwd);
        assert_eq!(workspace.root(), cwd.join("src"));
    }

    #[test]
    fn a_directory_target_uses_itself_not_its_parent() {
        let dir = projectdocs_testutil::TempDir::new("shell/workspace", "directory-target");
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(Workspace::from_target(dir.path(), &cwd).root(), dir.path());
    }
}
