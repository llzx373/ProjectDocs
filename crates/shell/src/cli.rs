//! 子命令的输出版式与自检。
//!
//! 拆开的原因是「输出」与「解析」的失败模式完全不同：解析面对任意用户输入，
//! 输出必须遵守「启动路径上不多做一次分配」的约束。

/// 版本号来自编译期环境变量，与 `[workspace.package] version` 同源。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// 打印 `--help`。
pub fn print_help() {
    print!(
        "\
ProjectDocs editor {VERSION} — 启动极快、打开时间与文件大小无关的文本编辑器

用法：
  editor [选项] [文件[:行[:列]]]

选项：
  -h, --help             显示本帮助并退出
  -V, --version          显示版本号并退出
      --startuptime      输出启动各阶段耗时（写到 stderr，不污染 stdout）
      --readonly         以只读方式打开（R6 实现；当前仅记录）

已接受但本阶段未实现（出现时不报错，仅提示已忽略）：
  --diff <a> <b>         并排对比两个文件
      --wait <文件>      阻塞直到该文件被关闭（供外部工具调用）
      --json             机器可读输出

退出码：
  0    正常
  1    打开失败
  2    参数错误

当前阶段：R1（分段映射 + 片段树）。已能打开文件并报出耗时；窗口与渲染在 R2 起。
"
    );
}

/// 打印 `--version`。
///
/// 同时打印平台名：这是「同一份源码在不同目标上行为不同」唯一能被用户直接看到的地方。
pub fn print_version() {
    println!("ProjectDocs editor {VERSION}");
    println!("platform: {}", projectdocs_platform::platform_name());
}

/// 报告「参数被接受但本阶段忽略」。
///
/// 写 stderr：这是诊断说明而非程序输出，脚本可以放心把 stdout 当机器可读流。
pub fn report_ignored(values: &[String]) {
    if values.is_empty() {
        return;
    }
    eprintln!(
        "editor {VERSION}（R1）：以下参数已接受但本阶段未实现，已忽略：{}",
        values.join(" ")
    );
}

/// 没有给文件参数时的提示（双击运行的用户看到的第一句话）。
pub fn report_no_file() {
    eprintln!("editor {VERSION}（R1）：没有指定文件。");
    eprintln!("用法：editor [选项] <文件[:行[:列]]>");
    eprintln!("用 `editor --help` 查看全部选项。");
    eprintln!("（窗口与渲染将在 R2 实现；本阶段只打开并报告耗时。）");
}

/// 把 [`Action`] 转成一句稳定的说明（测试用，避免测试去抓 stderr）。
#[cfg(test)]
pub fn describe(action: &crate::args::Action) -> String {
    use crate::args::Action;
    match action {
        Action::Help => "help".to_string(),
        Action::Version => "version".to_string(),
        Action::Ignored(v) => format!("ignored({v:?})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args::Action;

    #[test]
    fn version_comes_from_cargo() {
        assert_eq!(VERSION, env!("CARGO_PKG_VERSION"));
        assert!(!VERSION.is_empty());
    }

    #[test]
    fn describe_is_stable() {
        assert_eq!(describe(&Action::Help), "help");
        assert_eq!(describe(&Action::Version), "version");
        assert_eq!(describe(&Action::Ignored(vec![])), "ignored([])");
    }
}
