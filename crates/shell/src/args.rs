//! 命令行解析。
//!
//! # 设计约束
//!
//! - **手写，不引 clap**：见 `main.rs` 的启动路径纪律。
//! - **只做一次线性扫描**：参数总量是个位数，任何「先收集再二遍」的写法都没有意义。
//! - **未知参数是错误（退出码 2）**，但 SPEC §9.2 里已经定下来的那些
//!   （文件路径、`--diff`、`--wait`、`--json`）属于「已认可、本阶段未实现」，
//!   所以它们**被接受并忽略**，而不是报错。区分这两类的唯一依据是：SPEC 里有没有。
//!
//! # 为什么 `startuptime` 是独立字段而不是 `Action` 的变体
//!
//! `--startuptime` 是**修饰符**：它可以和 `--version` 同时出现
//! （`editor --startuptime --version` 就是验收命令之一），也可以和文件路径同时出现。
//! 放进 `Action` 会让「版本」和「跑一遍启动报告」变成互斥的二选一。

use std::ffi::OsString;

use projectdocs_core::CoreError;

/// 解析后的动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// `--help` / `-h` / `help`
    Help,
    /// `--version` / `-V` / `version`
    Version,
    /// 本阶段接受但忽略的参数（文件路径、`--diff` 等）。
    Ignored(Vec<String>),
}

/// 完整解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedArgs {
    /// 要执行的动作。
    pub action: Action,
    /// 是否输出启动耗时报告。
    pub startuptime: bool,
    /// `--readonly`：以只读方式打开（R6 才真正生效，本阶段仅记录并传给 core）。
    pub readonly: bool,
    /// `--no-index`：不建行索引（给基准与「只想看文字」的场景）。
    ///
    /// 打开路径上少了「读侧车」与「起后台线程」两件事，因此状态栏永远不显示行数。
    pub no_index: bool,
    /// `--quit-after-first-frame`（隐藏）：首帧提交后立即退出，供基准重复测 T1。
    pub quit_after_first_frame: bool,
    /// `--goto-line <N>`（隐藏）：打开后直接跳到第 N 行（1 基）。
    ///
    /// 它走的**就是 `Ctrl+G` 那条路径**（`ScrollRequest::ToLine`），所以截图验收与
    /// 手动操作演示的是同一段代码。早期版本做成「启动时把 `top_line` 设成 N」，
    /// 那是另一条路径 —— 用它截出来的图不能证明 `Ctrl+G` 能用。
    pub goto_line: Option<u64>,
    /// `--goto-end`（隐藏）：打开后直接跳到文件末尾（= 按 `Ctrl+End`）。
    ///
    /// 同样走真实路径（`ScrollRequest::ToEnd` → `core::last_lines`）。
    pub goto_end: bool,
    /// **R7**：`--tier <full|viewport|structural|plain>` —— 用户手动指定降级档位。
    ///
    /// SPEC §8.2：「用户可手动切换，状态栏显示当前档位」。这是**唯一**允许把档位
    /// 定到自动判定之外的途径，也是 R7 唯一会覆盖 `Tier::decide` 的东西。
    ///
    /// 手动值在打开时一次性生效，之后同样**永不改变** —— 手动切换不是「临时覆盖」，
    /// 它就是这一次打开的档位。
    pub tier: Option<projectdocs_text::Tier>,
}

/// 参数错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgError {
    /// 未知选项。
    Unknown(String),
    /// 已知选项缺少取值。
    MissingValue(&'static str),
}

impl core::fmt::Display for ArgError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Unknown(a) => write!(f, "未知参数：{a}"),
            Self::MissingValue(opt) => write!(f, "参数 {opt} 缺少取值"),
        }
    }
}

impl std::error::Error for ArgError {}

impl From<ArgError> for CoreError {
    fn from(e: ArgError) -> Self {
        CoreError::unsupported(match e {
            ArgError::Unknown(_) => "未知命令行参数",
            ArgError::MissingValue(_) => "命令行参数缺少取值",
        })
    }
}

/// 解析命令行。
///
/// `args` 不含 argv[0]。
pub fn parse<I>(args: I) -> Result<ParsedArgs, ArgError>
where
    I: IntoIterator<Item = OsString>,
{
    let mut startuptime = false;
    let mut readonly = false;
    let mut no_index = false;
    let mut quit_after_first_frame = false;
    let mut goto_line = None;
    let mut goto_end = false;
    let mut tier = None;
    let mut want_help = false;
    let mut want_version = false;
    let mut ignored: Vec<String> = Vec::new();

    let mut iter = args.into_iter();
    while let Some(raw) = iter.next() {
        // 非 UTF-8 参数（Windows 上很常见的怪异路径）按「路径」处理而不是报错：
        // 本阶段不打开文件，所以只需保留其存在性。
        let arg = raw.to_string_lossy().into_owned();

        if arg == "--" {
            // `--` 之后一律是位置参数（路径）。
            for rest in iter.by_ref() {
                ignored.push(rest.to_string_lossy().into_owned());
            }
            break;
        }

        match arg.as_str() {
            "-h" | "--help" | "help" => want_help = true,
            "-V" | "--version" | "version" => want_version = true,
            "--startuptime" => startuptime = true,
            "--readonly" => readonly = true,
            // R4：不建行索引。打开路径因此不做侧车读取、不起后台线程。
            "--no-index" => no_index = true,
            // 隐藏选项（刻意不进 --help，见 main.rs 的说明）：给基准重复测 T1 用。
            "--quit-after-first-frame" => quit_after_first_frame = true,
            // R5 的截图验收用：等价于打开后按 Ctrl+G 输入 N 再回车。
            "--goto-end" => goto_end = true,
            // R7：用户手动指定档位（SPEC §8.2 唯一允许的切换方式）。
            "--tier" => {
                let v = iter.next().ok_or(ArgError::MissingValue("--tier"))?;
                let v = v.to_string_lossy().into_owned();
                // 只认四个 ASCII 名：写错就报错，而不是**静默退回自动判定** ——
                // 后者会让用户以为自己切换成功了。
                tier = Some(
                    projectdocs_text::Tier::parse(&v)
                        .ok_or_else(|| ArgError::Unknown(format!("--tier {v}")))?,
                );
            }
            "--goto-line" => {
                let v = iter.next().ok_or(ArgError::MissingValue("--goto-line"))?;
                let v = v.to_string_lossy().into_owned();
                let n = v
                    .parse::<u64>()
                    .map_err(|_| ArgError::Unknown(format!("--goto-line {v}")))?;
                goto_line = Some(n.max(1));
            }
            // SPEC §9.2 已认可、本阶段未实现：接受并忽略。
            "--diff" | "--wait" | "--json" => {
                // `--wait <文件>` 的取值在下一次迭代会作为位置参数被收进 ignored，无需特殊处理。
                ignored.push(arg);
            }
            _ if arg.starts_with("--startuptime=") => {
                // 与 `--startuptime` 等价。`=` 后面预留为将来可能的分级名，本阶段静默接受 ——
                // 现在报错只会挡住将来加功能。
                startuptime = true;
            }
            _ if arg.starts_with("--json=") => {
                ignored.push(arg);
            }
            _ if is_known_with_value(&arg) => {
                // `--diff=`/`--wait=` 形式
                ignored.push(arg);
            }
            _ if arg.starts_with('-') && arg.len() > 1 => {
                return Err(ArgError::Unknown(arg));
            }
            _ => ignored.push(arg),
        }
    }

    // `--help` 优先于 `--version`：想先看用法的人不该只拿到一行版本号。
    let action = if want_help {
        Action::Help
    } else if want_version {
        Action::Version
    } else {
        Action::Ignored(ignored)
    };

    Ok(ParsedArgs {
        action,
        startuptime,
        readonly,
        no_index,
        quit_after_first_frame,
        goto_line,
        goto_end,
        tier,
    })
}

/// `--xxx=yyy` 形式的已知选项。
fn is_known_with_value(arg: &str) -> bool {
    matches!(
        arg.split_once('=').map(|(k, _)| k),
        Some("--diff") | Some("--wait") | Some("--json")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<ParsedArgs, ArgError> {
        parse(args.iter().map(OsString::from))
    }

    #[test]
    fn long_and_short_version() {
        for a in ["--version", "-V", "version"] {
            let got = p(&[a]).unwrap();
            assert_eq!(got.action, Action::Version, "arg={a}");
            assert!(!got.startuptime);
        }
    }

    #[test]
    fn long_and_short_help() {
        for a in ["--help", "-h", "help"] {
            assert_eq!(p(&[a]).unwrap().action, Action::Help, "arg={a}");
        }
    }

    #[test]
    fn startuptime_is_a_modifier_not_an_action() {
        let got = p(&["--startuptime", "--version"]).unwrap();
        assert!(got.startuptime);
        assert_eq!(got.action, Action::Version);

        let got = p(&["--startuptime=deep", "-V"]).unwrap();
        assert!(got.startuptime, "--startuptime=deep 也应开启报告");
        assert_eq!(got.action, Action::Version);
    }

    #[test]
    fn help_wins_over_version() {
        assert_eq!(p(&["--version", "--help"]).unwrap().action, Action::Help);
        assert_eq!(p(&["--help", "--version"]).unwrap().action, Action::Help);
    }

    #[test]
    fn paths_are_accepted_and_ignored() {
        let got = p(&["a.txt"]).unwrap();
        assert_eq!(got.action, Action::Ignored(vec!["a.txt".into()]));
    }

    #[test]
    fn spec_options_are_accepted_and_ignored() {
        let got = p(&["--diff", "a.txt", "b.txt"]).unwrap();
        assert_eq!(
            got.action,
            Action::Ignored(vec!["--diff".into(), "a.txt".into(), "b.txt".into()])
        );
        assert!(!got.startuptime);
    }

    #[test]
    fn double_dash_passes_everything_through() {
        let got = p(&["--", "--version"]).unwrap();
        assert_eq!(got.action, Action::Ignored(vec!["--version".into()]));
    }

    #[test]
    fn unknown_option_is_an_error() {
        assert_eq!(
            p(&["--nope"]).unwrap_err(),
            ArgError::Unknown("--nope".into())
        );
        assert_eq!(p(&["-x"]).unwrap_err(), ArgError::Unknown("-x".into()));
        // 单独一个 `-` 是位置参数（传统上表示 stdin），不算未知选项。
        assert_eq!(p(&["-"]).unwrap().action, Action::Ignored(vec!["-".into()]));
    }

    #[test]
    fn empty_args_is_ignored_with_nothing() {
        assert_eq!(p(&[]).unwrap().action, Action::Ignored(vec![]));
    }

    #[test]
    fn readonly_is_a_modifier() {
        let got = p(&["--readonly", "a.txt"]).unwrap();
        assert!(got.readonly);
        assert_eq!(got.action, Action::Ignored(vec!["a.txt".into()]));
        assert!(!p(&["a.txt"]).unwrap().readonly, "默认不是只读");
        // 与 --startuptime 可共存
        let got = p(&["--startuptime", "--readonly", "a.txt"]).unwrap();
        assert!(got.startuptime && got.readonly);
    }

    #[test]
    fn no_index_is_a_modifier() {
        // `--no-index` 是 R4 的「不建索引」开关（给基准与只想看文字的场景）。
        assert!(!p(&["a.txt"]).unwrap().no_index, "默认建索引");
        let got = p(&["--no-index", "a.txt"]).unwrap();
        assert!(got.no_index);
        assert_eq!(got.action, Action::Ignored(vec!["a.txt".into()]));
        // 与其它修饰符可共存
        let got = p(&["--no-index", "--readonly", "--startuptime", "a.txt"]).unwrap();
        assert!(got.no_index && got.readonly && got.startuptime);
    }

    // ── R7：`--tier`（SPEC §8.2 的手动切换）──────────────────────────────

    #[test]
    fn tier_defaults_to_automatic() {
        // 不给 `--tier` 时是 `None` —— 档位交给 `Tier::decide` 在打开时判。
        assert_eq!(p(&["a.txt"]).unwrap().tier, None);
    }

    #[test]
    fn tier_accepts_the_four_spec_names() {
        use projectdocs_text::Tier;
        for (arg, want) in [
            ("full", Tier::Full),
            ("viewport", Tier::Viewport),
            ("structural", Tier::Structural),
            ("plain", Tier::Plain),
        ] {
            let got = p(&["--tier", arg, "a.txt"]).unwrap();
            assert_eq!(got.tier, Some(want), "arg={arg}");
            // 文件路径仍然是位置参数，没有被 `--tier` 的取值吃掉。
            assert_eq!(got.action, Action::Ignored(vec!["a.txt".into()]));
        }
    }

    #[test]
    fn tier_is_case_insensitive() {
        use projectdocs_text::Tier;
        assert_eq!(
            p(&["--tier", "STRUCTURAL", "a"]).unwrap().tier,
            Some(Tier::Structural)
        );
    }

    #[test]
    fn bad_tier_value_is_an_error_not_a_silent_fallback() {
        // 写错必须报错：静默退回自动判定会让用户以为切换成功了。
        assert_eq!(
            p(&["--tier", "struct", "a"]).unwrap_err(),
            ArgError::Unknown("--tier struct".into())
        );
        assert_eq!(
            p(&["--tier"]).unwrap_err(),
            ArgError::MissingValue("--tier")
        );
    }

    #[test]
    fn tier_can_be_combined_with_other_modifiers() {
        use projectdocs_text::Tier;
        let got = p(&["--tier", "plain", "--no-index", "--startuptime", "a"]).unwrap();
        assert_eq!(got.tier, Some(Tier::Plain));
        assert!(got.no_index && got.startuptime);
    }
}
