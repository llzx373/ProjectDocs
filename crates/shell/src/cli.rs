//! 子命令的输出版式。
//!
//! 拆开的原因是「输出」与「解析」的失败模式完全不同：解析面对任意用户输入，
//! 输出必须遵守「启动路径上不多做一次分配」的约束。
//!
//! **R8 的两处变化**：
//!
//! 1. `--help` 从「R1 的一句话」变成完整、准确的用法说明 —— 包括退出码表与
//!    **明确标注哪些还没实现**（`--diff`）。旧版把 `--wait` / `--json` 写在
//!    「已接受但本阶段未实现」下面，而它们现在**是实现了的**；反过来 `--diff`
//!    当时被写成 5 行模板，现在缩成一行并标「未实现」。
//! 2. 新增 [`EXIT_*`] 常量与 [`usage_error`] / [`unsupported`]：错误信息的措辞
//!    与退出码在同一个文件里，读者不必跨三个文件拼出「这句话对应几号退出码」。
//!
//! # 阶段四 0.4：`--help` 与 docs/FEATURES.md 对账
//!
//! 阶段三交付后，这一份帮助里「还没有的功能」一节仍在列**语法高亮、全文搜索与替换、
//! Markdown 预览、文件树** 四项 —— 它们在阶段二 P7/P8 与阶段三批次 4.3 / 2.1
//! **都已经做完了**。那是「改了摘要、忘了正文」的同一个病，而这里是用户**唯一**
//! 会读到的那份清单。
//!
//! 所以现在有两道东西守着它：
//!
//! | 守它的东西 | 它防的是 |
//! |---|---|
//! | [`UNIMPLEMENTED_FEATURES`]（本文件，一个 `const` 数组） | 帮助文本与判据**各自手写**会分叉 —— 现在两边读同一份 |
//! | `crates/conformance/tests/alignment.rs` 的 `every_help_missing_feature_is_documented_in_features` | 这份列表与 docs/FEATURES.md 的「不能干什么」清单不一致 |
//! | 同文件的 `help_never_lists_a_delivered_feature_as_missing` | 列表里混进了**已经做完**的能力（这正是阶段四修掉的那个缺陷） |

/// `--help` 里「还没有的功能」那一节的项目清单（**唯一**事实来源）。
///
/// 帮助文本的措辞由它渲染，`crates/conformance` 拿它与 docs/FEATURES.md 对拍。
/// 往这里加一条之前先问：docs/FEATURES.md 的能力表里它是不是也标着 ❌ / ⚠️？
/// 两边必须同时改 —— 这正是阶段四 0.4 要修的缺陷的形状。
pub const UNIMPLEMENTED_FEATURES: &[&str] = &[
    "落盘模式",
    "`tmTheme`（plist）主题导入",
    "预览 ↔ 正文双向同步",
    "HTML / XML 标签名着色",
    "2 个变体回落纯文本",
];

/// 版本号来自编译期环境变量，与 `[workspace.package] version` 同源。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// 正常退出。
pub const EXIT_OK: u8 = 0;
/// 打开失败（不存在 / 是目录 / 打开后被改动 …）。
///
/// `main` 里实际用的是 [`crate::report::RunMetrics::exit_code`]（它按 `error` 判定），
/// 这个常量是那张表的**声明**：单测与 `--help` 的措辞都以它为准。
#[allow(dead_code)]
pub const EXIT_FAILURE: u8 = 1;
/// 参数错误（未知选项、缺取值、`--diff` 只给了一个文件 …）。
pub const EXIT_USAGE: u8 = 2;
/// 未实现的功能。
///
/// **阶段四 2.1 起没有任何命令用它**：`--diff` 已实现并按「成功 = 0」返回。
/// 常量保留是为了退出码表的编号不再漂移（3 从未给过别的含义），也是 conformance
/// 与 `--help` 的共同锚点。
#[allow(dead_code)]
pub const EXIT_UNSUPPORTED: u8 = 3;
/// 窗口创建失败（平台层错误）。
pub const EXIT_NO_WINDOW: u8 = 4;

/// 打印 `--help`。
///
/// **纪律**：这里写的每一条都必须是现在**真的能做**的。未实现的功能单列一节，
/// 并写明它返回什么退出码 —— 一份「写着支持、跑起来是 3」的帮助比没有帮助更坏。
pub fn print_help() {
    // 「还没有的功能」那一节**从常量渲染**，而不是手写第二份。
    //
    // # 为什么值得为一行格式串写这么多代码
    //
    // 因为手工维护两份清单已经失败过一次：阶段三交付后，帮助里仍列着语法高亮、
    // 全文搜索、Markdown 预览、文件树四项（都做完了）。一行一个，排版跟着常量走
    // —— 加一条只改一处，conformance 测试才可能把它钉住。
    let unimplemented = UNIMPLEMENTED_FEATURES
        .iter()
        .map(|f| format!("  · {f}\n"))
        .collect::<String>();
    print!(
        "\
ProjectDocs editor {VERSION} — 启动极快、打开时间与文件大小无关的文本编辑器

用法：
  editor [选项] <文件>[:行[:列]] [更多文件…]
  editor [选项] <目录>             打开工作区并显示文件树
  editor [选项] <目录> <文件…>     打开工作区，再把文件开成标签
  editor [选项] -- <路径…>         `--` 后一律按路径处理（允许以 `-` 开头）

工作区入口（C04 / RD-01）：
  editor .                打开当前目录；一次只能指定一个目录
  pdc .                   安装版提供的等价短命令（类似 VS Code 的 code .）
  文件 > 打开工作区…      使用系统目录选择器；目录也可以拖进窗口

文件定位（SPEC §9.2 / FR-7.1）：
  editor a.txt            打开 a.txt，从第 1 行开始看
  editor a.txt:12         打开并跳到第 12 行
  editor a.txt:12:3       打开并把真实光标定位到第 12 行、第 3 个显示列
  editor C:\\tmp\\a.txt:12   Windows 盘符里的冒号不会被误当成行号分隔符
  （1 基行号。无索引时行号是估算值，状态栏会显示 ≈。）

多文件（批次 1.2 起）：
  editor a.txt b.txt      两个文件各占一个标签，活动的是 b.txt
                          （最后打开的那个）。Ctrl+Tab 切换、Ctrl+W 关闭。
  第一个文件走完整的启动路径（首帧画的是它、T1 量的是它），其余在首帧之后
  追加 —— 所以多开不拖慢启动。打不开的文件**也会**有一个标签，里面写着原因。

选项：
  -h, --help             显示本帮助并退出                       [退出 0]
  -V, --version          显示版本号与平台名并退出               [退出 0]
      --startuptime      输出启动各阶段耗时（见下方「输出」）    [退出 0]
      --json             所有诊断输出改成一行 JSON 写到 stdout  [退出 0/1]
      --wait             阻塞到窗口关闭才退出（供外部工具调用）  [退出 0/1]
      --readonly         强制以只读方式打开（优先级高于 --edit）
      --edit             显式允许正文编辑；默认工作区为安全只读模式
                         也可在「文件 > 允许编辑」中解锁；reader.default_read_only 可保存偏好
      --no-index         不建行索引（状态栏不显示行数；给「只想看文字」用）
      --tier <档位>      手动指定降级档位：full | viewport | structural | plain
                         （SPEC §8.2：用户可手动切换，状态栏显示当前档位）
      --chrome <模式>    窗口 chrome：modern（缺省）| classic
                         modern = 自绘标题栏 / 标题行里的标签 / 菜单栏 / 工具栏；
                         classic = 系统标题栏 + 正文区顶部的标签栏（旧外观）。
                         也可用 PDC_CHROME 环境变量给同一个值。
      --wrap             启用自动换行（列宽 = 窗口正文列数；Alt+Z 运行时开关）
                         优先级：CLI > PDC_WRAP > settings.txt 的 wrap > 默认关闭
      --wrap-columns <N> 指定换行列宽（隐含 --wrap；与 --wrap-probe 共用）
      --diff <a> <b>     输出 a → b 的行级统一 diff，不开窗口
                         成功即退出 0（文件相同也是 0；差异由输出表达）。
                         --json 时一行 JSON，`unified_diff` 是同一份 diff。
      --export-settings <路径>
                         把当前设置（含 version）写到指定文件后退出
      --import-settings <路径>
                         把指定文件合并进默认设置并写回（导入的键覆盖同名键）

其他：
      --quit-without-save
                         关窗时不问「要保存吗」，直接退出。
                         风险：尚未保存的改动不会写回文件。放下一份崩溃备份
                         （%LOCALAPPDATA%\\ProjectDocs\\backup\\），下次打开同名文件
                         时会提示恢复。给脚本与基准用（它们不能卡在对话框上）。

 导出（阶段四 1.4 + E24）：
  --save-as <目标> [--encoding <名>] [--eol <名>]
                         把文件**导出**到目标路径，**不开窗口**、不接管文档。
                         不给 --encoding / --eol 时就是逐字节复制。
                         编码：utf8 / utf8bom / utf16le / utf16be / gb18030 / latin1
                         换行：lf / crlf / cr
                         这是**导出**：原文件不动、编辑器不接管目标（内存里的字节仍是
                         源编码）。要接着编辑导出结果，重新打开它即可。
                         要在窗口里「另存为」，用 Ctrl+Shift+S（路径由你选）。

替换预览（阶段四 2.2）：
  --preview-replace --find <模式> --replace-with <文本> <文件>
                         输出「全部替换」会产生的统一 diff 到 stdout，**不写文件**。
                         --case-sensitive / --whole-word / --regex 可选；空替换串 = 删除。
                         正则模式支持捕获组 $1 / ${{1}} 与 \\u \\l \\U \\L 大小写修饰符。
                         --json 时一行 JSON（含 unified_diff / 命中数 / 读量）。

行区间读写（阶段四 2.3）：
  --lines a:b <文件>     把第 a–b 行（1 基、闭区间）写到 stdout
                         --json 时一行 JSON（text / bytes / 读量 / 锚点来源）
  --replace a:b <文件> --with-file <路径> | --with-text <文本>
                         把第 a–b 行换成那段内容并保存。
                         定位只读 ≤128 KiB（细粒度行锚点 .pdlines）；
                         等长改写只写改动字节，变长改写走全量重写。
                         --json 时一行 JSON（strategy / bytes_written / 读量）

选区管道（阶段四 2.4，FR-7.2 / FR-7.3）：
  --select a:b <文件>    只把选区写到 stdout
  --pipe-range a:b --pipe <命令> <文件>
                         把选区喂给命令的 stdin，输出到 stdout（**不写文件**）
      --pipe-cmd <程序> --pipe-cmd <参数> …
                         同上，但参数**原样**传递（含空格）；可重复
      --in-place         把命令输出**替换选区**并保存
  命令由 `Command::new(程序).args(参数)` 直接执行，**不经过 shell**。

未实现（刻意做成一节，避免误以为能用）：
  当前没有未实现的命令行选项。`--diff` 自阶段四 2.1 起已实现。
  （非命令行的能力清单见下面「还没有的功能」。）

还没有的功能（不是命令行选项；清单来自 `UNIMPLEMENTED_FEATURES`，
由 conformance 测试与 docs/FEATURES.md 对拍）：
{unimplemented}
  （逐行的「已实现 vs 未实现」见 docs/FEATURES.md 的那张表。）

输出：
  人读模式（默认）—— 打开报告与 --startuptime 都写 stderr，stdout 保持干净，
                     因此 `editor --version | ...` 可以直接被脚本解析。
  --json 模式     —— 上面两份报告合成一行 JSON 写到 stdout：
    {{\"probe\":\"editor\",\"ok\":true,\"exit_code\":0,\"path\":\"…\",
     \"file_bytes\":N,\"map_us\":N,\"first_screen_scan_us\":N,\"conformance_us\":N,
     \"first_screen_layout_us\":N,\"total_us\":N,\"read_bytes\":N,\"rows\":N,
     \"scanned_lines\":N,\"tier\":\"structural\",\"encoding\":\"UTF-8\",\"eol\":\"LF\",
     \"language\":\"纯文本\",\"has_long_line\":false,\"window\":true,\"layer\":\"eager\",
     \"window_shown_us\":N,\"first_paint_us\":N,\"t1_us\":N,\"committed\":true,
     \"painted\":true,\"index\":\"ready\",\"index_us\":N,\"located_line\":N,
     \"located_column\":N}}
    （不带窗口的短路径没有 window/t1_us 等字段，而有 \"window\":false。）

退出码：
  0    正常（含 --help / --version / 关窗退出 / --diff 跑完）
  1    打开/读取失败（不存在、是目录、无读取权限、打开后被改动……）
  2    参数错误（未知选项、缺少取值、--diff 的操作数个数不对）
  3    保留（曾表示「未实现的功能」；阶段四 2.1 起没有命令使用）
  4    窗口创建失败（平台层错误；环境问题而非用法问题）

键位（编辑）：
  ↑ ↓ PageUp PageDown Home End      移动光标（带 Shift 扩选）
  Ctrl+Home / Ctrl+End              跳到文件开头 / 末尾
  Ctrl+↑ / Ctrl+↓                   视口上翻 / 下翻一屏
  Tab / Shift+Tab                   插入缩进 / 反缩进（按语言用 Tab 还是空格）
  Ctrl+G                            跳转到行（输入行号后回车；Esc 取消）
  Ctrl+S                            保存
  Ctrl+Shift+S                      另存为（弹系统对话框）
  Ctrl+N                            新建临时无标题文档
  Ctrl+O                            打开文件（系统对话框）
  Ctrl+Shift+P                      命令面板（搜索命令并回车执行）
  Ctrl+R                            从磁盘重新载入（外部改动后；脏文档按两次确认）
  Ctrl+Z / Ctrl+Y                   撤销 / 重做
  Alt+Z                             自动换行开 / 关（列宽 = 当前窗口正文列数）
  Ctrl+A / Ctrl+C / Ctrl+X / Ctrl+V 全选 / 复制 / 剪切 / 粘贴
  Ctrl+Alt+↑ / Ctrl+Alt+↓           在主光标上 / 下方加一个同列光标
  Ctrl+D / Ctrl+Shift+D             加下一处匹配 / 跳过一个匹配
  Ctrl+Shift+L                      选中当前选区（或光标下的词）的所有出现
  Ctrl+单击                         加一个光标（不清掉已有的）
  Alt+拖动                          列选择（每行一个光标）
  Esc                               先收起多光标；没有多光标时取消保存
  鼠标单击 / 双击 / 三击 / 拖动      定位 / 选词 / 选行 / 扩选
  鼠标滚轮                           每格 3 行（Shift+滚轮 = 水平滚动）
  从资源管理器拖入文件               按 Ctrl+O 打开同样的路径（可多个）

键位（搜索条，Ctrl+F / Ctrl+H）：
  Enter / F3                        下一处（Shift 加上则上一处）
  Alt+C / Alt+W / Alt+E             大小写敏感 / 全词 / 正则
  Alt+R                             仅在选区里搜（选区失效时降级成全文档并说明）
  Tab                               （替换条）在「查找」/「替换为」之间切换
  Ctrl+Enter / Alt+Enter            替换当前 / 全部替换
  Alt+P                             全量替换预览（只读 diff 标签页，阶段四 2.2）
  Esc                               搜索还在跑时先取消，再按一次才关闭

键位（标签，批次 1.2）：
  单击标签                          切到那个标签
  Ctrl+Tab / Ctrl+Shift+Tab         循环到下一个 / 上一个标签
  Ctrl+W                            关闭当前标签（有未保存改动时先问）
                                    最后一个标签关不掉 —— 关窗口用 Alt+F4 / ×
  标签上的 ●                        这个文件有未保存的改动

键位（项目与 Markdown，批次 1.2 – 4.4）：
  Ctrl+B                            文件树侧栏开 / 关（懒加载，启动不读目录）
  Ctrl+P                            快速打开：模糊匹配 + 文件:行 / @符号 / #文本
  Ctrl+Shift+F                      项目搜索：直接输入，Enter 启动；再按一次聚焦查询
                                    （遵守 .gitignore；与树、大纲三选一）
                                    Alt+C/W/E = 大小写/全词/正则；Tab = 查询/包含/排除
  Ctrl+Shift+O                      Markdown 大纲侧栏
  Ctrl+Shift+V                      Markdown 自绘预览开 / 关（跟随正文滚动，单向）
                                    链接：Tab/Shift+Tab 选择，Enter 打开；外部协议不联网
  F6                                侧栏焦点；无侧栏时循环主题（dark / light /
                                    solarized-dark / high-contrast / monokai）

关窗：
  有未保存改动时会弹出确认面板（正文区顶部）：
    S 保存并退出     N 不保存退出     Esc 取消
  选「不保存退出」时仍然会写一份崩溃备份（NFR-2.1）。
  保存失败时不会退出 —— 面板会重新出现，状态栏给出原因。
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

/// `--json --version` 的单行版本（脚本消费用）。
pub fn print_version_json() -> String {
    format!(
        "{{\"probe\":\"editor\",\"ok\":true,\"exit_code\":{},\"version\":\"{}\",\"platform\":\"{}\"}}",
        EXIT_OK,
        crate::report::escape(VERSION),
        crate::report::escape(projectdocs_platform::platform_name()),
    )
}

/// 没有给文件参数时的提示（双击运行的用户看到的第一句话）。
pub fn report_no_file() {
    eprintln!("editor {VERSION}：没有指定文件。");
    eprintln!("用法：editor [选项] <文件>[:行[:列]]");
    eprintln!("用 `editor --help` 查看全部选项。");
}

/// 没有给文件参数时的提示（`--json` 版）。
pub fn no_file_json() -> String {
    format!(
        "{{\"probe\":\"editor\",\"ok\":false,\"exit_code\":{},\"error\":\"没有指定文件\"}}",
        EXIT_USAGE
    )
}

/// 参数错误的统一措辞（退出码 2）。
///
/// 两份文字（人读 / JSON）在同一个函数里，是为了让「同一种失败在两种模式下
/// 报同一句话」不需要靠自觉维护。
pub fn usage_error(msg: &str, json: bool) -> String {
    if json {
        format!(
            "{{\"probe\":\"editor\",\"ok\":false,\"exit_code\":{},\"error\":\"{}\"}}",
            EXIT_USAGE,
            crate::report::escape(msg),
        )
    } else {
        format!("editor: {msg}\n用 `editor --help` 查看用法。")
    }
}

/// 把 [`crate::args::Action`] 转成一句稳定的说明（测试用，避免测试去抓 stderr）。
#[cfg(test)]
pub fn describe(action: &crate::args::Action) -> String {
    use crate::args::Action;
    match action {
        Action::Help => "help".to_string(),
        Action::Version => "version".to_string(),
        Action::Diff { a, b } => format!("diff({a},{b})"),
        Action::Open { path, line, col } => format!("open({path},{line:?},{col:?})"),
        Action::NoFile => "no_file".to_string(),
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
        assert_eq!(describe(&Action::NoFile), "no_file");
        assert_eq!(
            describe(&Action::Open {
                path: "a".into(),
                line: Some(1),
                col: None
            }),
            "open(a,Some(1),None)"
        );
    }

    #[test]
    fn exit_codes_are_the_documented_ones() {
        // 这张表就是 --help 里那张：改这里必须同时改帮助文本与 docs/FEATURES.md。
        assert_eq!(
            (
                EXIT_OK,
                EXIT_FAILURE,
                EXIT_USAGE,
                EXIT_UNSUPPORTED,
                EXIT_NO_WINDOW
            ),
            (0, 1, 2, 3, 4)
        );
    }

    #[test]
    fn json_messages_are_single_line_and_parseable() {
        for s in [
            print_version_json(),
            no_file_json(),
            usage_error("未知参数：--nope", true),
        ] {
            assert_eq!(s.lines().count(), 1, "{s}");
            assert!(s.starts_with('{') && s.ends_with('}'), "{s}");
        }
        assert!(usage_error("x", true).contains("\"exit_code\":2"));
    }

    #[test]
    fn help_lists_diff_as_implemented_and_keeps_exit_code_three_reserved() {
        // 2.1 之后帮助里不能再把 `--diff` 写在「未实现」下 —— 那正是旧版最容易
        // 误导人的一行（用户唯一会读到的清单）。
        assert!(UNIMPLEMENTED_FEATURES.iter().all(|f| !f.contains("--diff")));
        assert_eq!(EXIT_UNSUPPORTED, 3, "编号保留，不换含义");
    }
}
