//! **ROADMAP 切片 E1（§4.5）**：窗口级工作区 —— 从「唯一根」扩展成**多个顶层根**。
//!
//! 本模块仍是**纯逻辑**：不认识 `HWND` / `HDC` / `Document`，也不读目录。
//! 它只回答四个问题：
//!
//! | 问题 | 在这里被谁回答 |
//! |---|---|
//! | 这个窗口挂在哪几个根上 | [`Workspace::roots`] |
//! | 一条路径属于哪个根（工作区边界判据） | [`Workspace::root_for`] / [`Workspace::contains`] |
//! | 新加一个根会不会和已有根重复 / 互相嵌套 | [`Workspace::add_root`] |
//! | 一个根的**稳定身份**是什么（会话与索引归属用） | [`Root::id`] |
//!
//! # 为什么是「多个顶层根」而不是「虚拟 Project 容器」
//!
//! ROADMAP §4.5 的边界写得很清楚：先做「多个顶层根」，不做虚拟 Project。
//! 于是本类型只有 `Vec<Root>`，没有「根分组 / 根继承 / 根别名」这些会立刻长出
//! 第二套路径模型的概念。**第一个根（`roots[0]`）就是旧版的那个根**：
//!
//! - [`Workspace::root`] 仍然返回它，全部旧调用点（最近文件键、会话文件名、
//!   命令行的目录入口、命名会话的根比较）行为不变；
//! - 单根时 `roots.len() == 1`，[`Root::name`] 就是**整条路径**（与旧版文件树
//!   根行的显示逐字节相同）；
//! - 多根时显示名退化为目录名（重名时退回整条路径），因为树根行需要短名字。
//!
//! # 「稳定 id」是什么、为什么不是下标
//!
//! 下标会随「再加一个根」漂移。快速打开的根归属、项目搜索的分组标注、会话
//! 文件的兼容性都需要一个**跨进程不变**的答案，所以 [`Root::id`] 是
//! 规范化路径的 FNV-1a 64 位哈希（Windows 上先小写、统一 `\` 分隔符 ——
//! 与 `session::workspace_key` 同一套口径，只是那里输出十六进制文件名）。
//!
//! # 根之间不允许嵌套
//!
//! `F:\a` 与 `F:\a\b` 同时作为根时，同一个文件会从两条路径被索引两次：
//! 快速打开要去重、项目搜索要把同一处命中报两遍、监听会收到两倍事件。
//! 这些都能做，但它们是**额外的复杂性**，而用户几乎不会需要「一个根套在另一个根
//! 里」。所以 [`Workspace::add_root`] 直接拒绝嵌套，并给出可显示的原因
//! （`ok` 之外的每一条都不是静默失败）。同一目录重复添加也拒绝。
//!
//! # 只读边界不因多根放宽
//!
//! 「路径是否在工作区内」的唯一判据是 [`Workspace::contains`]（任一根的前缀）。
//! 它**不**变成「任一祖先目录」：多根只是把「一个前缀」变成「几个前缀」，越界
//! 路径仍然返回 `false`。Markdown 外链、`pdc://` 与替代文本路径穿越的拒绝逻辑
//! 继续走这一条，因此多根不会把只读/工作区边界放大。

use std::path::{Path, PathBuf};

/// 一个窗口最多挂多少个顶层根。
///
/// 16 的依据：侧边栏一屏（30 行）要能同时看见全部根；每个根的监听线程要各占
/// 一个 `ReadDirectoryChangesW` 句柄；会话文件的根列表也要有可读的上界。
/// 超限是**可显示的错误**（[`Workspace::add_root`] 返回 `Err`），不是静默忽略。
pub const MAX_ROOTS: usize = 16;

/// 工作区里的一个顶层根。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    /// 稳定身份（规范化路径的 FNV-1a 64；跨进程不变）。
    id: u64,
    /// 规范化后的绝对路径。文件访问与显示都使用它。
    path: PathBuf,
    /// 侧边栏根行 / 状态栏显示用。
    ///
    /// 单根时是整条路径（与旧版文件树根行逐字节相同）；多根时是目录名
    /// （重名时退回整条路径）。
    name: String,
}

impl Root {
    /// 稳定身份。
    pub fn id(&self) -> u64 {
        self.id
    }

    /// 规范化后的绝对路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 显示名（见 [`Root::name`]）。
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// 一个窗口的工作区：**至少一个**顶层根。
///
/// # 不变量
///
/// 1. `roots` 永不为空（构造器保证）；
/// 2. 任意两个根互不相等、互不嵌套（[`Workspace::add_root`] 保证）；
/// 3. `roots[0]` 是**主根** —— 最近文件键、会话文件名、命令行目录入口都只认它，
///    所以单根时本类型与旧版逐字节等价。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    roots: Vec<Root>,
}

impl Workspace {
    /// 单根工作区（旧版行为）。
    pub fn new(root: &Path) -> Self {
        let path = normalize_windows_prefix(absolute_path(root));
        let mut roots = vec![Root {
            id: stable_id(&path),
            name: path.display().to_string(),
            path,
        }];
        relabel(&mut roots);
        Self { roots }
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

    /// 从**已保存的**根列表恢复一个工作区（会话恢复用）。
    ///
    /// # 为什么它不 `canonicalize`
    ///
    /// 会话里的路径本来就是上次规范化过的绝对值；恢复发生在启动路径上，而
    /// `canonicalize` 是一次磁盘访问。这里只做「补绝对路径 + 去 `\\?\` 前缀」，
    /// 于是恢复多根会话**不新增任何目录读取**，也不新增 stat（存在性由调用方
    /// 用 `is_dir` 按需检查 —— 那是「会话里的根被删了」必须看见的事）。
    ///
    /// 重复路径与互相嵌套的根会被**丢掉**（返回 `None` 表示一个有效根都没有）；
    /// 每丢掉一个都是一次兼容性修复，而不是正常路径（`add_root` 已经在源头拒绝）。
    pub fn from_saved_roots(paths: &[PathBuf]) -> Option<Self> {
        let mut roots: Vec<Root> = Vec::new();
        for path in paths.iter().take(MAX_ROOTS) {
            let path = normalize_windows_prefix(absolute_path(path));
            if roots
                .iter()
                .any(|root| same_path(&root.path, &path) || nested(&root.path, &path))
            {
                continue;
            }
            roots.push(Root {
                id: stable_id(&path),
                name: path.display().to_string(),
                path,
            });
        }
        if roots.is_empty() {
            return None;
        }
        relabel(&mut roots);
        Some(Self { roots })
    }

    /// 主根（旧版的「那个根」）。
    pub fn root(&self) -> &Path {
        &self.roots[0].path
    }

    /// 全部顶层根（`roots[0]` 是主根）。
    pub fn roots(&self) -> &[Root] {
        &self.roots
    }

    /// 根的个数（≥ 1）。
    pub fn len(&self) -> usize {
        self.roots.len()
    }

    /// 是否多根（单根时全部显示与搜索路径必须与旧版逐字节相同）。
    pub fn is_multi(&self) -> bool {
        self.roots.len() > 1
    }

    /// 加一个顶层根。
    ///
    /// 返回新根的稳定 id。错误都是**可显示**的（调用方原样写进状态栏）：
    ///
    /// - 目录不存在或不是目录（调用方先用 `is_dir` 检查；这里再兜一次）；
    /// - 与已有根相同；
    /// - 与已有根互相嵌套（见模块文档）；
    /// - 已到 [`MAX_ROOTS`]。
    ///
    /// # 它不读目录
    ///
    /// 只做规范化与比较。真正的 `read_dir` 发生在文件树 `open` / 清单扫描
    /// —— 那是用户请求的时刻，不是「改工作区」这一刻。
    pub fn add_root(&mut self, path: &Path) -> Result<u64, String> {
        if !path.is_dir() {
            return Err(format!("工作区根不存在或不是目录：{}", path.display()));
        }
        if self.roots.len() >= MAX_ROOTS {
            return Err(format!(
                "一个窗口最多挂 {MAX_ROOTS} 个工作区根（当前 {} 个）",
                self.roots.len()
            ));
        }
        let path = normalize_windows_prefix(absolute_path(path));
        for root in &self.roots {
            if same_path(&root.path, &path) {
                return Err(format!("这个目录已经是工作区根：{}", path.display()));
            }
            if nested(&root.path, &path) {
                return Err(format!(
                    "新根不能与已有根互相嵌套：{}\n已有根：{}",
                    path.display(),
                    root.path.display()
                ));
            }
        }
        let id = stable_id(&path);
        self.roots.push(Root {
            id,
            name: path.display().to_string(),
            path,
        });
        relabel(&mut self.roots);
        Ok(id)
    }

    /// 这条路径是否落在**任意**一个根之内（工作区边界判据）。
    ///
    /// 与旧版 `path.starts_with(workspace.root())` 同一口径：按路径分量比较，
    /// 不是字符串前缀（`F:\ab` 不算在 `F:\a` 之内）。
    ///
    /// # `..` 一律不算界内
    ///
    /// 一条**未规范化**的路径（`F:\a\..\outside.txt`）在词法上以 `F:\a` 开头，
    /// 但它解析之后在工作区外。边界判据宁可保守：只要路径里有 `ParentDir`
    /// 分量就返回 `false`（调用方要么先 `canonicalize`，要么按「界外 ⇒ 只读」
    /// 处理）。多根不能成为「多一个绕过 `..` 的前缀」的理由。
    pub fn contains(&self, path: &Path) -> bool {
        if has_parent_dir(path) {
            return false;
        }
        self.roots.iter().any(|root| path.starts_with(&root.path))
    }

    /// 这条路径属于哪个根（`None` = 工作区外）。
    ///
    /// 生产路径目前只用于「活动文件属于哪个根」这类诊断与测试 —— 边界判据本身
    /// 是 [`Workspace::contains`]（它不需要返回是哪一个根）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn root_for(&self, path: &Path) -> Option<&Root> {
        if has_parent_dir(path) {
            return None;
        }
        self.roots.iter().find(|root| path.starts_with(&root.path))
    }

    /// 根列表是否与会话里保存的列表相同（顺序与大小写口径一致）。
    ///
    /// 命名会话加载用它判断「要不要显式切换工作区」：根集合不同就切，
    /// 集合相同就原地应用标签 —— 「显式改根不混入旧工作区」的判据也在这里。
    pub fn same_roots(&self, paths: &[PathBuf]) -> bool {
        // 用稳定 id 比较而不是逐字节路径：Windows 上大小写不敏感，而 id 的
        // 规范化口径（小写、统一分隔符）正是「两条路径是不是同一个根」的判据。
        paths.len() == self.roots.len()
            && paths
                .iter()
                .zip(self.roots.iter())
                .all(|(path, root)| {
                    let normalized = normalize_windows_prefix(absolute_path(path));
                    stable_id(&normalized) == root.id
                })
    }
}

/// 补绝对路径（不要求存在；**不做** `canonicalize`）。
fn absolute_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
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

/// 稳定 id：规范化路径的小写形式上的 FNV-1a 64。
///
/// 与 `session::workspace_key` 同一套文字规范化（`/` → `\`、Windows 小写），
/// 只是那里把结果格式化成了 `sessions\<hash>.txt` 的文件名。
fn stable_id(path: &Path) -> u64 {
    let text = path.to_string_lossy().replace('/', "\\");
    #[cfg(windows)]
    let text = text.to_lowercase();
    let mut hash = 0xcbf29ce484222325u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// 这条路径里有没有 `..` 分量（未规范化的路径不能当作「在界内」）。
fn has_parent_dir(path: &Path) -> bool {
    path.components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
}

/// 两条**已规范化**的路径是否指向同一个目录（Windows 上大小写不敏感）。
fn same_path(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

/// 两条**已规范化**的路径是否互相嵌套（`a` 在 `b` 内或反过来）。
fn nested(a: &Path, b: &Path) -> bool {
    let a_in_b = a != b && a.starts_with(b);
    let b_in_a = b != a && b.starts_with(a);
    #[cfg(windows)]
    {
        // Windows 上 `starts_with` 按分量且**区分大小写**；同一目录的两种大小写
        // 写法会漏判。这里用同一套小写文字兜一次 —— 判错的方向是「多拒绝一个
        // 奇葩大小写的嵌套根」，比「放过一个嵌套根」安全。
        let lower = |p: &Path| p.to_string_lossy().to_lowercase();
        let (la, lb) = (lower(a), lower(b));
        let a_in_b = a_in_b || (la != lb && la.starts_with(&format!("{lb}\\")));
        let b_in_a = b_in_a || (la != lb && lb.starts_with(&format!("{la}\\")));
        a_in_b || b_in_a
    }
    #[cfg(not(windows))]
    {
        a_in_b || b_in_a
    }
}

/// 按「根的数量」重算显示名。
///
/// - 单根：整条路径（旧版文件树根行的显示）；
/// - 多根：目录名；两个根目录名相同（大小写不敏感）时，**都**退回整条路径 ——
///   显示名必须能区分两个根，否则用户看到两行一模一样的 `src`。
fn relabel(roots: &mut [Root]) {
    if roots.len() <= 1 {
        for root in roots.iter_mut() {
            root.name = root.path.display().to_string();
        }
        return;
    }
    let names: Vec<String> = roots
        .iter()
        .map(|root| {
            root.path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| root.path.display().to_string())
        })
        .collect();
    let duplicated = |index: usize| {
        names.iter().enumerate().any(|(other, name)| {
            other != index && name.eq_ignore_ascii_case(&names[index])
        })
    };
    for (index, root) in roots.iter_mut().enumerate() {
        root.name = if duplicated(index) {
            root.path.display().to_string()
        } else {
            names[index].clone()
        };
    }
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

    // ══════════════════════════════════════════════════════════════════
    // 单根：与旧版逐字节等价的那些事实
    // ══════════════════════════════════════════════════════════════════

    #[test]
    fn a_single_root_keeps_the_full_path_as_its_display_name() {
        // 旧版文件树根行写的是整条路径（`Node::label` 的文档）；单根时多根模型
        // 不能把它换成目录名，否则「单根逐字节等价」当场破。
        let dir = projectdocs_testutil::TempDir::new("shell/workspace", "single-name");
        let workspace = Workspace::new(dir.path());
        assert_eq!(workspace.len(), 1);
        assert!(!workspace.is_multi());
        assert_eq!(workspace.roots()[0].name(), dir.path().display().to_string());
        assert_eq!(workspace.root(), dir.path());
    }

    // ══════════════════════════════════════════════════════════════════
    // 多根：身份、显示名、边界
    // ══════════════════════════════════════════════════════════════════

    #[test]
    fn adding_a_root_keeps_a_stable_id_that_survives_a_rebuild() {
        // 红法：把 `Root::id` 改成「当前根的下标」—— 重新构造一份同样的工作区
        // 之后 id 会跟着添加顺序不变（这一条仍绿），但在「先加 A 再加 B」与
        // 「先加 B 再加 A」之间会互换；下面用两次不同顺序的构造钉住这一点。
        let a = projectdocs_testutil::TempDir::new("shell/workspace", "id-a");
        let b = projectdocs_testutil::TempDir::new("shell/workspace", "id-b");

        let mut first = Workspace::new(a.path());
        let a_id = first.roots()[0].id();
        let b_id = first.add_root(b.path()).expect("加第二个根");
        assert_eq!(first.len(), 2);
        assert_ne!(a_id, b_id, "两个根的稳定 id 必须不同");

        let mut second = Workspace::new(b.path());
        assert_eq!(second.roots()[0].id(), b_id, "同一个目录的 id 不随添加顺序变");
        let a_again = second.add_root(a.path()).unwrap();
        assert_eq!(a_again, a_id, "重新构造的工作区里同一个目录仍是同一个 id");
        assert_eq!(second.roots()[1].id(), a_id);
    }

    #[test]
    fn multiple_roots_use_short_names_and_fall_back_on_duplicates() {
        let base = projectdocs_testutil::TempDir::new("shell/workspace", "names");
        let docs = base.subdir("docs");
        let src = base.subdir("src");
        let mut workspace = Workspace::new(&docs);
        workspace.add_root(&src).unwrap();
        assert_eq!(workspace.roots()[0].name(), "docs");
        assert_eq!(workspace.roots()[1].name(), "src");

        // 两个不同父目录下的同名目录：显示名必须能区分，于是退回整条路径。
        let same_name = base.subdir("other/docs");
        let mut ambiguous = Workspace::new(&docs);
        ambiguous.add_root(&same_name).unwrap();
        assert_eq!(ambiguous.roots()[0].name(), docs.display().to_string());
        assert_eq!(
            ambiguous.roots()[1].name(),
            same_name.display().to_string(),
            "重名时显示名不能是同一个短名"
        );
    }

    #[test]
    fn the_primary_root_stays_first_and_keeps_the_session_key() {
        // 最近文件键 / 会话文件名只认 `root()`；加根不改它。
        let a = projectdocs_testutil::TempDir::new("shell/workspace", "primary-a");
        let b = projectdocs_testutil::TempDir::new("shell/workspace", "primary-b");
        let mut workspace = Workspace::new(a.path());
        workspace.add_root(b.path()).unwrap();
        assert_eq!(workspace.root(), a.path());
        assert_eq!(workspace.roots()[1].path(), b.path());
    }

    #[test]
    fn duplicate_and_nested_roots_are_rejected_with_a_reason() {
        let base = projectdocs_testutil::TempDir::new("shell/workspace", "reject");
        let outer = base.subdir("outer");
        let inner = base.subdir("outer/inner");
        let unwrap = |result: Result<u64, String>, label: &str| {
            let error = result.expect_err(label);
            assert!(!error.is_empty(), "{label} 必须给一句可显示的原因");
            error
        };
        let mut workspace = Workspace::new(&outer);
        let duplicate = unwrap(workspace.add_root(&outer), "重复添加同一个根");
        assert!(duplicate.contains("已经是"), "{duplicate}");
        let nested_inner = unwrap(workspace.add_root(&inner), "新根在已有根之内");
        assert!(nested_inner.contains("嵌套"), "{nested_inner}");
        let outer_again = unwrap(
            Workspace::new(&inner).add_root(&outer),
            "新根包含已有根",
        );
        assert!(outer_again.contains("嵌套"), "{outer_again}");
        assert_eq!(workspace.len(), 1, "被拒绝的根不能留在列表里");
    }

    #[test]
    fn a_missing_directory_is_rejected_by_add_root() {
        let dir = projectdocs_testutil::TempDir::new("shell/workspace", "missing-add");
        let mut workspace = Workspace::new(dir.path());
        let error = workspace
            .add_root(&dir.path().join("does-not-exist"))
            .expect_err("不存在的目录不能成为根");
        assert!(error.contains("不存在"), "{error}");
    }

    #[test]
    fn the_boundary_is_any_root_prefix_not_any_ancestor() {
        // 红法：把 `contains` 改成「任意祖先目录」或者「字符串前缀」。
        let a = projectdocs_testutil::TempDir::new("shell/workspace", "bound-a");
        let b = projectdocs_testutil::TempDir::new("shell/workspace", "bound-b");
        let mut workspace = Workspace::new(a.path());
        workspace.add_root(b.path()).unwrap();
        assert!(workspace.contains(&a.path().join("x.txt")));
        assert!(workspace.contains(&b.path().join("deep/y.txt")));
        assert!(workspace.contains(a.path()), "根本身也在边界内");
        assert!(!workspace.contains(&a.path().join("..").join("outside.txt")));
        assert!(!workspace.contains(Path::new(r"Z:\definitely-not-here\a.txt")));
        // 字符串前缀不算：`bound-a2` 不在 `bound-a` 里。
        let sibling = a.path().with_file_name(format!(
            "{}-sibling",
            a.path().file_name().unwrap().to_string_lossy()
        ));
        assert!(!workspace.contains(&sibling), "字符串前缀不能当路径边界");
        assert_eq!(
            workspace.root_for(&b.path().join("y.txt")).map(Root::path),
            Some(b.path())
        );
        assert!(workspace.root_for(Path::new(r"Z:\nope")).is_none());
    }

    #[test]
    fn saved_roots_round_trip_without_touching_the_disk() {
        let base = projectdocs_testutil::TempDir::new("shell/workspace", "saved");
        let a = base.subdir("a");
        let b = base.subdir("b");
        let paths = vec![a.clone(), b.clone()];
        let workspace = Workspace::from_saved_roots(&paths).expect("两个已保存的根");
        assert_eq!(workspace.roots().len(), 2);
        assert_eq!(workspace.root(), a);
        assert!(workspace.same_roots(&paths));
        assert!(!workspace.same_roots(&paths[..1]), "少一个根不算相同");
        assert!(!workspace.same_roots(&[b.clone(), a.clone()]), "顺序也算身份");
        assert!(Workspace::from_saved_roots(&[]).is_none());
    }

    #[test]
    fn from_saved_roots_drops_duplicates_and_nested_entries() {
        // 会话文件是可以被手改的：重复与嵌套不能让同一个根出现两次。
        let base = projectdocs_testutil::TempDir::new("shell/workspace", "saved-dedupe");
        let outer = base.subdir("outer");
        let inner = base.subdir("outer/inner");
        let workspace =
            Workspace::from_saved_roots(&[outer.clone(), outer.clone(), inner.clone()])
                .expect("至少外层根有效");
        assert_eq!(workspace.len(), 1);
        assert_eq!(workspace.root(), outer);
    }

    #[test]
    fn the_root_list_has_a_hard_cap() {
        // 上界检查（16）；第 17 个根返回可显示的错误。
        let base = projectdocs_testutil::TempDir::new("shell/workspace", "cap");
        let first = base.subdir("r0");
        let mut workspace = Workspace::new(&first);
        for index in 1..MAX_ROOTS {
            workspace
                .add_root(&base.subdir(&format!("r{index}")))
                .unwrap_or_else(|error| panic!("第 {index} 个根：{error}"));
        }
        assert_eq!(workspace.len(), MAX_ROOTS);
        let error = workspace
            .add_root(&base.subdir(&format!("r{MAX_ROOTS}")))
            .expect_err("第 17 个根必须被拒绝");
        assert!(error.contains(&MAX_ROOTS.to_string()), "{error}");
    }
}
