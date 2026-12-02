//! **阶段四 2.2**：替换预览的**只读标签页** —— 把「全部替换会变成什么样」写成
//! 一份统一 diff 文件，再用现有的标签栏打开它。
//!
//! # 为什么用标签页而不是再写一个自绘面板
//!
//! 标签栏已经具备：滚动、行号槽、搜索（`Ctrl+F`）、`Diff` 语法高亮（`DEF_DIFF`）、
//! 只读标记、关闭与切换。一个「预览差异」需要的正好是这些。自绘一个 diff 面板
//! 会把同一批东西再实现一遍，而且它不会是用户已经会用的那套操作。
//!
//! 代价是**预览是一份快照文件**：它不随后续编辑自动更新。这符合「预览」的语义
//! （按下 `Alt+P` 那一刻的样子），但用户需要知道——所以标签是只读的、文件名带
//! `replace-preview`，并且下次按 `Alt+P` 会生成新的一份。
//!
//! # 文件放哪、什么时候清理
//!
//! `%LOCALAPPDATA%\ProjectDocs\preview\`（回退 `%APPDATA%` / `%TEMP%` / 仓库
//! `.pdc-tmp/preview/`）。这些文件**不是用户数据**：每次写新预览时删掉 1 天前的
//! 旧文件，并且最多保留 8 份。删除失败（例如文件还被编辑器映射着）就跳过——
//! 下次再删。
//!
//! 本模块**不碰 Win32**：它只负责「把 hunk 渲染成文件」。打开标签页在 `app.rs`。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use projectdocs_core::FileDiff;

/// 预览文件的扩展名（`.diff` → 语言识别为 `Diff`，`DEF_DIFF` 会着色 `+`/`-`/`@@`）。
pub const PREVIEW_EXT: &str = "diff";

/// 预览文件名里的标记（清理时只认自己写的文件）。
const PREVIEW_TAG: &str = "replace-preview";

/// 旧预览保留多久（秒）。预览是可再生的，不需要长期保存。
const PREVIEW_KEEP_SECONDS: u64 = 24 * 60 * 60;

/// 最多保留几份预览（按修改时间保留最新的）。
const PREVIEW_KEEP_FILES: usize = 8;

static SEQ: AtomicU64 = AtomicU64::new(0);

/// 预览目录：`%LOCALAPPDATA%\ProjectDocs\preview\`（逐级回退）。
///
/// # `PDC_PREVIEW_DIR`
///
/// 设置这个环境变量时优先用它。它存在的理由是**测试隔离**：app 级测试要走
/// 「生成预览 → 打开只读标签」的完整路径，不能把快照写进用户的预览目录。
/// 生产路径不设它，行为与之前逐字节相同。
pub fn preview_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("PDC_PREVIEW_DIR") {
        if !dir.is_empty() {
            let p = Path::new(&dir).to_path_buf();
            if std::fs::create_dir_all(&p).is_ok() {
                return p;
            }
        }
    }
    for key in ["LOCALAPPDATA", "APPDATA", "TEMP"] {
        if let Ok(base) = std::env::var(key) {
            if !base.is_empty() {
                let p = Path::new(&base).join("ProjectDocs").join("preview");
                if std::fs::create_dir_all(&p).is_ok() {
                    return p;
                }
            }
        }
    }
    let p = projectdocs_testutil::workspace_root()
        .join(".pdc-tmp")
        .join("preview");
    let _ = std::fs::create_dir_all(&p);
    p
}

/// 把原文件名压成一个安全的预览文件名前缀。
///
/// 保留 Unicode 字母/数字（中文名不该被抹掉）、`-`、`_`、`.`；其余替换成 `_`；
/// 最多 40 个字符。
pub fn safe_stem(active: &Path) -> String {
    let raw = active
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("untitled");
    let mut out = String::new();
    for c in raw.chars() {
        if c.is_alphanumeric() || c == '-' || c == '_' || c == '.' {
            out.push(c);
        } else {
            out.push('_');
        }
        if out.chars().count() >= 40 {
            break;
        }
    }
    if out.is_empty() {
        "untitled".into()
    } else {
        out
    }
}

/// 预览文件名：`<stem>-replace-preview-<pid>-<seq>.diff`。
pub fn preview_file_name(active: &Path, pid: u32, seq: u64) -> String {
    format!(
        "{}-{}-{}-{}.{}",
        safe_stem(active),
        PREVIEW_TAG,
        pid,
        seq,
        PREVIEW_EXT
    )
}

/// 统一 diff 的两个标签：原文件路径 / 原文件路径 + `（替换后）`。
pub fn labels(active: &Path) -> (String, String) {
    let old = active.display().to_string();
    let new = format!("{}（替换后）", old);
    (old, new)
}

/// 把预览写到默认目录，返回文件路径。
pub fn write_preview(
    diff: &FileDiff,
    old_label: &str,
    new_label: &str,
    active: &Path,
) -> Result<PathBuf, String> {
    write_preview_in(&preview_dir(), diff, old_label, new_label, active)
}

/// **ROADMAP 切片 B**：把一段**已经渲染好的**预览 / 报告正文写到默认目录。
///
/// # 为什么跨文件替换走这个入口
///
/// 切片 B 的预览是「清单 + 多个文件的 hunk」，不是单个 `FileDiff` 能表达的；
/// 而「写成只读标签页」这件事与内容来源无关。所以这里只接管**文件名与清理**
/// （与 `Alt+P` 同一套：同目录、`replace-preview` 标记、每天最多留 8 份），
/// 字节由调用方给（`ws_replace::preview_bytes` / `report_bytes` 是纯函数）。
///
/// # 它写的是**预览目录**，不是工作区
///
/// 这条边界是切片 B 验收「预览阶段写盘字节为 0」的落点：`scan` / `preview_bytes`
/// 一次都不碰工作区；这里写的是 `%LOCALAPPDATA%\ProjectDocs\preview\` 下的快照
/// （与既有 `Alt+P` 同一条语义：只读标签页需要一份文件才能复用标签栏）。
pub fn write_bytes_preview(bytes: &[u8], stem: &str, ext: &str) -> Result<PathBuf, String> {
    write_bytes_preview_in(&preview_dir(), bytes, stem, ext)
}

fn write_bytes_preview_in(
    dir: &Path,
    bytes: &[u8],
    stem: &str,
    ext: &str,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("建不出预览目录 {}：{e}", dir.display()))?;
    cleanup(dir);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let name = format!(
        "{}-{}-{}-{}.{}",
        safe_stem(Path::new(stem)),
        PREVIEW_TAG,
        std::process::id(),
        seq,
        ext
    );
    let path = dir.join(name);
    std::fs::write(&path, bytes).map_err(|e| format!("写不出预览 {}：{e}", path.display()))?;
    Ok(path)
}

/// 把预览写到指定目录（测试用；生产走 [`write_preview`]）。
fn write_preview_in(
    dir: &Path,
    diff: &FileDiff,
    old_label: &str,
    new_label: &str,
    active: &Path,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("建不出预览目录 {}：{e}", dir.display()))?;
    cleanup(dir);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(preview_file_name(active, std::process::id(), seq));
    let bytes = diff.unified_bytes(old_label, new_label);
    std::fs::write(&path, bytes).map_err(|e| format!("写不出预览 {}：{e}", path.display()))?;
    Ok(path)
}

/// 删掉 1 天前的预览；再按修改时间只留最新 [`PREVIEW_KEEP_FILES`] 份。
///
/// 这个路径是不是本模块写出的预览 / 报告（文件名含 `replace-preview`）。
///
/// 会话恢复与「上次打开了哪些文件」都不该带上这些**一次性的只读快照**：
/// 它们住在 `%LOCALAPPDATA%` 下，下次启动时可能已经被清理掉。
pub(crate) fn is_preview_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.contains(PREVIEW_TAG))
}

/// 删除失败一律忽略：预览是可再生的，**绝不能**因为清不掉旧文件而挡住新预览。
///
/// 按**文件名里的标记**认自己写的文件，不按扩展名：切片 B 的替换报告是 `.txt`，
/// 它同样要参与清理（否则预览目录会攒一堆报告）。
fn cleanup(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    let mut files: Vec<(SystemTime, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !name.contains(PREVIEW_TAG) {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let age = now.duration_since(modified).unwrap_or(Duration::ZERO);
        if age.as_secs() > PREVIEW_KEEP_SECONDS {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        files.push((modified, path));
    }
    if files.len() > PREVIEW_KEEP_FILES {
        files.sort_by_key(|(t, _)| *t);
        let excess = files.len() - PREVIEW_KEEP_FILES;
        for (_, path) in files.into_iter().take(excess) {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use projectdocs_core::diff::{diff_lines, split_lines, DiffScope};
    use projectdocs_testutil::TempDir;

    fn sample_diff() -> FileDiff {
        let old = split_lines(b"alpha\nbeta\ngamma\n");
        let new = split_lines(b"alpha\nBETA\ngamma\n");
        let (hunks, added, removed) = diff_lines(&old, &new, 1);
        FileDiff {
            scope: DiffScope::ReplacementPreview,
            hunks,
            added,
            removed,
            ..FileDiff::default()
        }
    }

    #[test]
    fn safe_stem_keeps_names_readable_and_bounded() {
        assert_eq!(safe_stem(Path::new(r"C:\a b\report.txt")), "report");
        assert_eq!(safe_stem(Path::new("中文 名.rs")), "中文_名");
        assert_eq!(safe_stem(Path::new(".hidden")), ".hidden");
        let long = "x".repeat(100);
        assert_eq!(
            safe_stem(Path::new(&format!("{long}.txt"))).chars().count(),
            40
        );
    }

    #[test]
    fn preview_file_name_has_the_diff_extension() {
        let name = preview_file_name(Path::new(r"C:\a b\report.txt"), 42, 7);
        assert_eq!(name, "report-replace-preview-42-7.diff");
        assert!(name.ends_with(".diff"));
    }

    #[test]
    fn write_preview_writes_a_unified_diff() {
        let dir = TempDir::new("shell", "preview-write");
        let active = Path::new(r"C:\docs\report.txt");
        let (old_label, new_label) = labels(active);
        let path = write_preview_in(
            dir.path(),
            &sample_diff(),
            &old_label,
            &new_label,
            active,
        )
        .expect("写预览");
        assert_eq!(path.extension().and_then(|s| s.to_str()), Some(PREVIEW_EXT));
        let text = std::fs::read_to_string(&path).expect("读预览");
        assert!(text.contains("--- "), "{text}");
        assert!(text.contains("+++ "), "{text}");
        assert!(text.contains("@@ -1,3 +1,3 @@"), "{text}");
        assert!(text.contains("-beta\n"), "{text}");
        assert!(text.contains("+BETA\n"), "{text}");
    }

    #[test]
    fn write_bytes_preview_keeps_the_read_only_tab_contract() {
        let dir = TempDir::new("shell", "preview-bytes");
        let path = write_bytes_preview_in(dir.path(), b"# list\n--- a/x\n", "workspace", "diff")
            .expect("写预览");
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(name.contains("replace-preview"), "{name}");
        assert!(name.ends_with(".diff"), "{name}");
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"# list\n--- a/x\n",
            "字节必须原样"
        );
        let report = write_bytes_preview_in(dir.path(), b"# report\n", "workspace-report", "txt")
            .expect("写报告");
        assert!(report.extension().and_then(|s| s.to_str()) == Some("txt"));
        assert!(
            std::fs::read(&report).unwrap() == b"# report\n",
            "报告内容必须原样"
        );
    }

    #[test]
    fn cleanup_also_removes_old_reports_and_ignores_foreign_files() {
        let dir = TempDir::new("shell", "preview-cleanup-report");
        let old = dir.write(
            "workspace-report-replace-preview-1-1.txt",
            b"old report\n",
        );
        let foreign = dir.write("notes.txt", b"not ours\n");
        let f = std::fs::OpenOptions::new()
            .write(true)
            .open(&old)
            .expect("打开旧报告");
        let when = SystemTime::now() - Duration::from_secs(PREVIEW_KEEP_SECONDS + 60);
        f.set_times(std::fs::FileTimes::new().set_modified(when))
            .expect("设修改时间");
        cleanup(dir.path());
        assert!(!old.exists(), "过期的替换报告也要清掉");
        assert!(foreign.exists(), "没有标记的文件不是我们写的，不能删");
    }

    #[test]
    fn cleanup_removes_old_previews_but_keeps_fresh_ones() {
        let dir = TempDir::new("shell", "preview-cleanup");
        let fresh = dir.write(
            "fresh-replace-preview-1-1.diff",
            b"--- a\n+++ b\n@@ -1 +1 @@\n-a\n+b\n",
        );
        let old = dir.write(
            "old-replace-preview-1-0.diff",
            b"--- a\n+++ b\n@@ -1 +1 @@\n-a\n+b\n",
        );
        // 把 old 的修改时间设到 2 天前。
        let f = std::fs::OpenOptions::new()
            .write(true)
            .open(&old)
            .expect("打开旧预览");
        let when = SystemTime::now() - Duration::from_secs(PREVIEW_KEEP_SECONDS + 60);
        f.set_times(std::fs::FileTimes::new().set_modified(when))
            .expect("设修改时间");
        cleanup(dir.path());
        assert!(fresh.exists(), "新预览必须留下");
        assert!(!old.exists(), "超过保留期的预览必须删掉");
    }

    #[test]
    fn cleanup_keeps_at_most_the_newest_files() {
        let dir = TempDir::new("shell", "preview-keep");
        for i in 0..(PREVIEW_KEEP_FILES + 3) {
            dir.write(
                &format!("f{i}-replace-preview-1-{i}.diff"),
                b"--- a\n+++ b\n",
            );
        }
        cleanup(dir.path());
        let count = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| {
                e.path()
                    .extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s == PREVIEW_EXT)
            })
            .count();
        assert_eq!(count, PREVIEW_KEEP_FILES, "只该留最新的 8 份");
    }
}
