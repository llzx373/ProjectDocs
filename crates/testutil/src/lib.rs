//! 开发期测试辅助：**临时目录固定在仓库内**。
//!
//! # 为什么不用 `std::env::temp_dir()`
//!
//! R9 开头做的一次基线核对里，`cargo test --workspace` **141 个测试报红**，
//! 全部是同一条错误：
//!
//! ```text
//! called `Result::unwrap()` on an `Err` value: Os { code: 5, kind: PermissionDenied,
//! message: "拒绝访问。" }
//! ```
//!
//! 本机实测（2026-11-24）：
//!
//! | 目标 | `std::fs::write` | `[System.IO.File]::WriteAllBytes` |
//! |---|---|---|
//! | `%TEMP%` | ✅ | ✅ |
//! | `%USERPROFILE%` | ✅ | ✅ |
//! | 仓库目录（`F:\srcs\ProjectDocs\…`） | **❌ 拒绝访问 (5)** | ✅ |
//! | 仓库目录 **lib-test 二进制**（`target\debug\deps\projectdocs_core-*.exe`） | **❌ 拒绝访问 (5)** | — |
//!
//! 也就是说：**编译自本仓库的测试二进制**写仓库外的用户目录会被拒，而写仓库内正常；
//! 另一个进程（PowerShell / .NET）在同一时刻写同一个目录是成功的。这是进程级的写入
//! 管控（不是 ACL、不是路径错、也不是测试并发 —— 单线程跑同一个测试照样报红）。
//!
//! # 这个模块的职责
//!
//! 把「测试要写文件」的那一步**收敛到一个地方**，并且落在仓库内：
//! `.pdc-tmp/<crate>/<process>-<seq>-<name>`（`.pdc-tmp/` 已进 `.gitignore`）。
//!
//! 三条纪律：
//!
//! 1. **每个文件的文件名唯一**：测试是并行跑的，同名文件会互相踩（原来各 crate 各自
//!    写了一遍 `AtomicU32` 序列号，本模块把它们统一成一处）。
//! 2. **进程退出时清空本进程的文件**：用 `Drop`，panic 也会走到。只清自己的，
//!    不清别人 / 不清整个目录 —— 并行跑的多个测试二进制各清各的。
//! 3. **建目录失败直接 panic**：这是测试，装不出目录就没有继续的意义，报错要指名路径。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// 仓库根目录下的测试临时根。与 `.gitignore` 里的 `.pdc-tmp/` 对应。
pub const DIR_NAME: &str = ".pdc-tmp";

static SEQ: AtomicU32 = AtomicU32::new(0);

/// 仓库根：`CARGO_MANIFEST_DIR` 往上找带 `[workspace]` 的 `Cargo.toml`。
///
/// 不用 `current_dir()`：测试的当前目录是**各 crate 的根**（cargo 的约定），
/// 而我们要的是 workspace 根。也不用「往上三级」这种硬编码 —— 它会在将来加一层
/// 嵌套 crate 时静默指到错的地方。
pub fn workspace_root() -> PathBuf {
    let start = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut dir: &Path = &start;
    loop {
        let cargo = dir.join("Cargo.toml");
        if let Ok(text) = std::fs::read_to_string(&cargo) {
            if text.contains("[workspace]") {
                return dir.to_path_buf();
            }
        }
        match dir.parent() {
            Some(p) => dir = p,
            None => {
                // 找不到 workspace 根就退回本 crate 目录：测试仍然能跑，
                // 只是临时文件落在 crate 内（同样在仓库里，能被写）。
                return start;
            }
        }
    }
}

/// 测试临时根（`.pdc-tmp/`），首次调用时创建。
pub fn test_root() -> PathBuf {
    let dir = workspace_root().join(DIR_NAME);
    std::fs::create_dir_all(&dir)
        .unwrap_or_else(|e| panic!("建不出测试临时目录 {}: {e}", dir.display()));
    dir
}

/// 一个属于**当前进程**的子目录（`<root>/<sub>`），首次调用时创建。
///
/// 并行跑的多个测试二进制各有各的进程，因此也各有各的文件；同一进程内的并行测试
/// 靠文件名里的序列号区分（见 [`TempPath::with_name`]）。
pub fn process_dir(sub: &str) -> PathBuf {
    let dir = test_root().join(sub);
    std::fs::create_dir_all(&dir)
        .unwrap_or_else(|e| panic!("建不出测试临时目录 {}: {e}", dir.display()));
    dir
}

/// 一个测试用临时路径：**建文件**（可选）并在 `Drop` 时删掉。
///
/// 只删自己建的那个文件；父目录留着（并行测试共用）。
pub struct TempPath {
    path: PathBuf,
}

impl TempPath {
    /// 在 `<root>/<sub>/` 下拿一个**唯一**路径并写入 `bytes`。
    ///
    /// 唯一性来自 `(进程 id, 进程内序列号, 名字)`：序列号是原子的，所以同一进程里
    /// 并行跑的两个测试不会撞名；进程 id 让并行跑的多个测试二进制互不干扰。
    pub fn with_name(sub: &str, name: &str, bytes: &[u8]) -> Self {
        let path = Self::path_in(sub, name, ".bin");
        std::fs::write(&path, bytes)
            .unwrap_or_else(|e| panic!("写不出测试文件 {}: {e}", path.display()));
        Self { path }
    }

    /// 与 [`with_name`](Self::with_name) 相同，但扩展名由调用方给（`.txt` / `.bin` / …）。
    ///
    /// 扩展名不是无关紧要的：语言识别（FR-1.4）看的就是它，测试里
    /// 「一个 `.md` 与一个 `.png`」必须走不同的判定分支。
    pub fn with_ext(sub: &str, name: &str, ext: &str, bytes: &[u8]) -> Self {
        let path = Self::path_in(sub, name, ext);
        std::fs::write(&path, bytes)
            .unwrap_or_else(|e| panic!("写不出测试文件 {}: {e}", path.display()));
        Self { path }
    }

    /// 只拿唯一路径，**不建文件**（给「应当打开失败」这类测试用）。
    pub fn unused(sub: &str, name: &str) -> Self {
        Self {
            path: Self::path_in(sub, name, ".bin"),
        }
    }

    /// 只拿一个唯一路径，不建文件（与 [`unused`](Self::unused) 等价，语义更直白）。
    pub fn missing(sub: &str, name: &str) -> Self {
        Self::unused(sub, name)
    }

    fn path_in(sub: &str, name: &str, ext: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        process_dir(sub).join(format!("{name}-{}-{n}{ext}", std::process::id()))
    }

    /// 路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 路径的 `&str` 形式（Windows 上测试路径都是 UTF-8 的临时名，可以安全 lossy）。
    pub fn str(&self) -> &str {
        self.path
            .to_str()
            .unwrap_or_else(|| panic!("测试路径不是 UTF-8：{}", self.path.display()))
    }

    /// 换成别的扩展名的同名路径（例如 `.bin` → `.pdindex`）。
    pub fn with_suffix(&self, ext: &str) -> PathBuf {
        self.path.with_extension(ext)
    }

    /// 主动删除（`Drop` 也会删；重复删无害）。
    pub fn remove(&self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Drop for TempPath {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl std::fmt::Debug for TempPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("TempPath").field(&self.path).finish()
    }
}

/// 一个测试用的临时**目录**：创建时建好，`Drop` 时**递归**删掉。
///
/// # 为什么现在才需要它
///
/// 批次 2.1（文件树）第一次有测试要「一个目录里有什么」，而 [`TempPath`] 只建
/// 单个文件。用 `TempPath` 拼出来的路径（`…-42.bin`）当目录名也能工作，但它的
/// `Drop` 只 `remove_file` —— 目录会留下来，而且 `.pdc-tmp/` 会一次次积累空目录。
///
/// # 为什么名字以 `.dir` 结尾
///
/// 与 [`TempPath::with_name`] 的 `.bin` 同一个作用：让「这是一个目录」在
/// `ls .pdc-tmp/<crate>/` 的输出里就能看出来。它同时保证不会与同名的文件撞。
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    /// 在 `<root>/<sub>/` 下建一个**唯一**的空目录。
    pub fn new(sub: &str, name: &str) -> Self {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = process_dir(sub).join(format!("{name}-{}-{n}.dir", std::process::id()));
        std::fs::create_dir_all(&path)
            .unwrap_or_else(|e| panic!("建不出测试目录 {}: {e}", path.display()));
        Self { path }
    }

    /// 目录路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 在这个目录里建一个子目录并返回它的路径（`create_dir_all`，允许多层）。
    pub fn subdir(&self, rel: &str) -> PathBuf {
        let p = self.path.join(rel);
        std::fs::create_dir_all(&p)
            .unwrap_or_else(|e| panic!("建不出子目录 {}: {e}", p.display()));
        p
    }

    /// 在这个目录里写一个文件（内容可以是空的）。
    pub fn write(&self, rel: &str, bytes: &[u8]) -> PathBuf {
        let p = self.path.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)
                .unwrap_or_else(|e| panic!("建不出父目录 {}: {e}", parent.display()));
        }
        std::fs::write(&p, bytes).unwrap_or_else(|e| panic!("写不出测试文件 {}: {e}", p.display()));
        p
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // `remove_dir_all` 对已不存在的路径返回 Err，忽略即可（测试可能自己删过）。
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

impl std::fmt::Debug for TempDir {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("TempDir").field(&self.path).finish()
    }
}

/// 可复现的小 PRNG（xorshift64*）。种子固定，失败可原样复跑。
///
/// 不引 `rand`：单测要的是「同种子同序列」，而不是密码学随机；多一个依赖会让
/// `Cargo.lock` 与启动路径的审计面都变大（NFR-4.1 的精神）。
pub struct Rng(u64);

impl Rng {
    /// 固定种子。
    pub fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    /// 下一个 `u64`。
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// `[0, n)` 内的值；`n == 0` 返回 0。
    pub fn below(&mut self, n: u64) -> u64 {
        if n == 0 {
            0
        } else {
            // 「被除数 × 除数 / 2^64」比取模更均匀，且不引入 `u128 %` 的除法。
            ((u128::from(self.next_u64()) * u128::from(n)) >> 64) as u64
        }
    }

    /// `true` 的概率为 `num/den`（`den == 0` 视为 false）。
    pub fn chance(&mut self, num: u64, den: u64) -> bool {
        den != 0 && self.below(den) < num
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_root_contains_the_workspace_manifest() {
        let root = workspace_root();
        let text = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
        assert!(text.contains("[workspace]"), "root={}", root.display());
        assert!(root.join("crates").is_dir(), "root={}", root.display());
    }

    #[test]
    fn temp_files_are_unique_and_inside_the_repo() {
        let root = workspace_root();
        let a = TempPath::with_name("testutil", "unique", b"a");
        let b = TempPath::with_name("testutil", "unique", b"b");
        assert_ne!(a.path(), b.path(), "并行测试不得撞名");
        assert!(a.path().starts_with(&root), "临时文件必须落在仓库内");
        assert_eq!(std::fs::read(a.path()).unwrap(), b"a");
        assert_eq!(std::fs::read(b.path()).unwrap(), b"b");
    }

    #[test]
    fn drop_removes_the_file() {
        // 唯一名字由序列号保证，所以「拿路径 → 让 owner 离开作用域 → 路径不存在」
        // 这件事是确定的，不需要额外断言。
        let q = {
            let t = TempPath::with_name("testutil", "dropped", b"x");
            let p = t.path().to_path_buf();
            assert!(p.exists(), "写入后文件应当存在");
            p
        };
        assert!(!q.exists(), "Drop 应当删掉测试文件：{}", q.display());
    }

    #[test]
    fn missing_paths_do_not_create_files() {
        let t = TempPath::missing("testutil", "absent");
        assert!(!t.path().exists());
    }

    #[test]
    fn rng_is_reproducible_and_bounded() {
        let mut a = Rng::new(42);
        let mut b = Rng::new(42);
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64(), "同种子必须同序列");
        }
        assert!(a.below(7) < 7);
        assert_eq!(a.below(0), 0, "below(0) 不得除零");
    }
}
