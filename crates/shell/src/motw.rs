//! **阶段六批次 1c（问题 1 的后半）**：去掉「来自 Internet」标记，双击不再问「发布者：未知」。
//!
//! # 那个弹窗是什么
//!
//! 用户双击 `editor.exe` 时看到的对话框标题是**「打开文件 - 安全警告」**，
//! 里面写着「发布者：未知发布者」，还有一个「打开此文件前总是询问」的勾选框。
//! 它不是我们的 UI，也不是 UAC，而是 Windows 的**附件管理器**（Attachment Manager）
//! 在 `ShellExecute` 之前弹的 —— 触发条件是文件带 **`Zone.Identifier` 数据流**
//! （Mark of the Web）：凡是从浏览器 / IM / 邮件保存下来的文件都有那一行。
//!
//! ```text
//! > Get-Item .\editor.exe -Stream *
//! Stream            Length
//! :$DATA            972800
//! Zone.Identifier       24     ← 就是它
//! ```
//!
//! # 为什么清单 / 图标 / DPI 声明都治不了它
//!
//! 那几样（见 `crates/shell/editor.manifest`）影响的是**程序自己**的行为。
//! 这个弹窗发生在**程序被创建之前**：shell 先看文件的数据流，再决定要不要问。
//! 所以唯一的解法是**那个流不在**。
//!
//! # 两种解法，一个都不能少
//!
//! | 手段 | 管什么 | 落点 |
//! |---|---|---|
//! | 打包时 `Unblock-File` | 本机产出的发行包**从不带**这个流 | `release.ps1`、`RELEASE.txt` |
//! | 启动时删掉自己的流 | 从别处拷来的 exe：**第一次之后**不再问 | 本模块 |
//!
//! 第一条管「发出去的包」，第二条管「用户手里那份」。第二条改不了**第一次**
//! （那时我们还没被启动）—— 这一点必须如实写进文档，不能假装「一次都不弹」。
//! 彻底消除「未知发布者」只有一条路：代码签名证书（需要付费证书，见 `RELEASE.txt`）。
//!
//! # 为什么它能改自己
//!
//! 实测（本机）：以只读方式被加载的 exe，它的**数据流**仍然可删 ——
//! `DeleteFileW("<exe>:Zone.Identifier")` 返回成功，而 `:$DATA` 不受影响。
//! 那条实验的证据在模块单测之外，写成一张表放这里：
//!
//! ```text
//! ads exists before = true
//! remove -> ok
//! ads exists after  = false
//! ```
//!
//! # 为什么它不在启动路径上
//!
//! 一次文件系统写、几微秒，但 T1 预算只有 60 ms，而且这条与「画第一帧」毫无
//! 关系。所以调用点在 `app::run_window` 的**首帧提交之后**（`finalize_t1`
//! 那个位置），不在 `main` 开头。

use std::path::Path;

/// `Zone.Identifier` 之后要拼的那一段。
///
/// `NTFS` 的备用数据流语法是 `<文件>:<流名>`，这就是全部魔法。
const ZONE_STREAM: &str = ":Zone.Identifier";

/// 这一步的结果（诊断 / 测试用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// 这个流本来就有，删掉了 —— **下次**双击不再弹「未知发布者」。
    Removed,
    /// 本来就没有（本机构建的产物、或已经删过一次）。
    Absent,
    /// 删不掉（只读介质、路径不是 NTFS、权限不足……）。静默忽略：
    /// 它只影响「下次还会不会问」，不该让任何一次启动失败。
    Failed,
}

/// 给定 exe 的路径，算它的 `Zone.Identifier` 流路径。
///
/// # 为什么返回 `Option`
///
/// 如果传进来的路径**本身已经带流**（最后一个路径分量里有 `:`），再拼一次会
/// 得到 `a.exe:Zone.Identifier:Zone.Identifier` —— 一个永远不存在的名字。
/// 那种输入直接返回 `None`，让调用方什么都不做，而不是拼出一个假路径。
///
/// 注意不能只看「有没有 `:`」：`C:\a\b.exe` 里有盘符冒号。判据是**最后一个
/// 分量**（文件名那一截）里有没有 `:` —— 盘符那一段不在最后一个分量里。
pub fn ads_path(exe: &Path) -> Option<String> {
    let name = exe.file_name()?.to_str()?;
    if name.contains(':') {
        return None;
    }
    Some(format!("{}{ZONE_STREAM}", exe.display()))
}

/// 删掉**本进程 exe** 的 `Zone.Identifier` 流。失败不报错（见 [`Outcome::Failed`]）。
pub fn strip_self() -> Outcome {
    let Ok(exe) = std::env::current_exe() else {
        return Outcome::Failed;
    };
    strip(&exe)
}

/// [`strip_self`] 的可测版本：对给定路径做同一件事。
pub fn strip(exe: &Path) -> Outcome {
    let Some(ads) = ads_path(exe) else {
        return Outcome::Failed;
    };
    let debug = std::env::var("PDC_DEBUG_MOTW").is_ok();
    // 先看一眼在不在：`remove_file` 对「不存在」也返回错误，而这两种情形
    // （本来就没有 / 删失败）在诊断上必须分开。
    let existed = Path::new(&ads).exists();
    if !existed {
        if debug {
            eprintln!("debug_motw: absent  {ads}");
        }
        return Outcome::Absent;
    }
    match std::fs::remove_file(&ads) {
        Ok(()) => {
            if debug {
                eprintln!("debug_motw: removed {ads}");
            }
            Outcome::Removed
        }
        Err(e) => {
            if debug {
                eprintln!("debug_motw: failed  {ads}: {e}");
            }
            Outcome::Failed
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stream_path_is_the_file_plus_the_stream_name() {
        let p = ads_path(Path::new(r"C:\srcs\dist\editor.exe")).unwrap();
        assert_eq!(p, r"C:\srcs\dist\editor.exe:Zone.Identifier");
        // 大小写不敏感的文件名、Unicode 目录都要照原样拼。
        assert_eq!(
            ads_path(Path::new(r"D:\项目\发布\Editor.EXE")).unwrap(),
            r"D:\项目\发布\Editor.EXE:Zone.Identifier"
        );
    }

    #[test]
    fn a_path_that_already_names_a_stream_is_rejected() {
        // 拼第二次会得到一个永远不存在的名字 —— 宁可什么都不做。
        assert_eq!(
            ads_path(Path::new(r"C:\a\b.exe:Zone.Identifier")),
            None,
            "已经带流的路径不许再拼一次"
        );
        // 没有文件名（`C:\` 这种）也不算。
        assert_eq!(ads_path(Path::new(r"C:\")), None);
    }

    /// 真删一次：在仓库内的临时目录里造一个带流的文件。
    ///
    /// 用 `.pdc-tmp/` 而不是系统临时目录 —— 与 `projectdocs_testutil` 同一条纪律
    /// （本机的 `%TEMP%` 写入会被拒，见 `.gitignore` 里那段说明）。
    #[test]
    fn stripping_removes_a_real_stream_and_is_idempotent() {
        let dir = projectdocs_testutil::process_dir("motw");
        let file = dir.join(format!("marked-{}.exe", std::process::id()));
        std::fs::write(&file, b"not a real exe").unwrap();
        write_stream(&file, "Zone.Identifier", "[ZoneTransfer]\r\nZoneId=3\r\n");
        assert_eq!(strip(&file), Outcome::Removed, "第一次应当真的删掉");
        assert_eq!(strip(&file), Outcome::Absent, "第二次应当是「本来就没有」");
        // 文件本体必须完好 —— 删的是流，不是文件。
        assert_eq!(std::fs::read(&file).unwrap(), b"not a real exe");
        let _ = std::fs::remove_file(&file);
    }

    /// 造一个 NTFS 备用数据流（`std::fs` 没有这个 API，走 `cmd` 的 `echo` 也行，
    /// 但那样依赖 shell；这里直接用 PowerShell 的 `Set-Content -Stream`）。
    fn write_stream(path: &Path, stream: &str, content: &str) {
        let script = format!(
            "Set-Content -LiteralPath '{p}' -Stream {s} -Value '{c}' -NoNewline",
            p = path.display(),
            s = stream,
            c = content.replace('\r', "`r").replace('\n', "`n")
        );
        let status = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .status()
            .expect("跑 powershell 失败");
        assert!(status.success(), "造数据流失败：{script}");
    }
}
