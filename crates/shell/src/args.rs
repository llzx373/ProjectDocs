//! 命令行解析。
//!
//! # 设计约束
//!
//! - **手写，不引 clap**：见 `main.rs` 的启动路径纪律。
//! - **只做一次线性扫描**：参数总量是个位数，任何「先收集再二遍」的写法都没有意义。
//! - **未知参数是错误（退出码 2）**。
//!
//! # R8：SPEC §9.2 的五种形式全部有了明确处置
//!
//! | 形式 | 本阶段做到哪 | 退出码 |
//! |---|---|---|
//! | `editor <文件>[:行[:列]]` | **完整**：跳转到该行（`Ctrl+G` 的同一条路径） | 0 / 1 |
//! | `editor --diff <a> <b>` | **完整**：行级统一 diff 到 stdout，不开窗口 | 0 / 1 / 2 |
//! | `editor --preview-replace …` | **完整**：全部替换会产生的统一 diff，不写文件 | 0 / 1 / 2 |
//! | `editor --lines a:b` / `--replace a:b` | **完整**：行区间读 / 写（定位读 ≤ 128 KiB） | 0 / 1 / 2 |
//! | `editor --select a:b` / `--pipe …` | **完整**：选区输出 / 命令管道（`--in-place` 才写回） | 0 / 1 / 2 |
//! | `editor --wait <文件>` | **完整**：阻塞到窗口关闭才退出 | 0 / 1 |
//! | `editor --json` | **完整**：诊断输出改成一行 JSON 到 stdout | 0 / 1 / 2 |
//! | `editor --startuptime` | **完整**（JSON 形式见 [`crate::report`]） | 0 / 1 |
//!
//! 表格里没有「未实现」的项。`--diff` 在 R8 曾是一条明确的 `Unsupported` 分支
//! （退出码 3），阶段四 2.1 起它是真的：成功即 0，差异由输出表达。
//!
//! # 为什么 `startuptime` 是独立字段而不是 `Action` 的变体
//!
//! `--startuptime` 是**修饰符**：它可以和 `--version` 同时出现
//! （`editor --startuptime --version` 就是验收命令之一），也可以和文件路径同时出现。
//! 放进 `Action` 会让「版本」和「跑一遍启动报告」变成互斥的二选一。

use std::ffi::OsString;

use projectdocs_core::CoreError;

use crate::target;

/// 解析后的动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// `--help` / `-h` / `help`
    Help,
    /// `--version` / `-V` / `version`
    Version,
    /// **阶段四 2.1**：`--diff <a> <b>` —— 行级统一 diff（不开窗口）。
    Diff { a: String, b: String },
    /// 打开（并可选地定位）。
    Open {
        /// `文件[:行[:列]]` 里解析出的路径（与用户输入**逐字节相同**，是文件真的名字）。
        path: String,
        /// 起始行（1 基；`None` = 从文件开头看）。
        line: Option<u64>,
        /// 起始列（1 基）。
        ///
        /// C05 起由 `locate_active` 按显示列定位真实光标，并报告实际落点。
        col: Option<u64>,
    },
    /// 没有任何文件参数：交互式启动时打开空白文档，脚本式调用只报用法。
    NoFile,
}

/// 完整解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedArgs {
    /// 要执行的动作。
    pub action: Action,
    /// 首个目标之后的有序位置参数；不包含任何选项或选项值。
    pub additional_paths: Vec<String>,
    /// `--startuptime`：输出各阶段耗时。
    pub startuptime: bool,
    /// `--readonly`：强制以只读方式打开。
    pub readonly: bool,
    /// `--edit`：显式允许正文编辑；覆盖默认安全阅读模式。
    pub edit: bool,
    /// `--no-index`：不建行索引（给基准与「只想看文字」的场景）。
    pub no_index: bool,
    /// `--quit-after-first-frame`（隐藏）：首帧提交后立即退出，供基准重复测 T1。
    pub quit_after_first_frame: bool,
    /// **0.6**：`--quit-after-first-message`（隐藏）—— 走到「四条判据全成立、即将进
    /// 消息循环」就退出，供基准重复测 **T3**（冷启动 → 可输入）。
    ///
    /// # 为什么不能复用 `--quit-after-first-frame`
    ///
    /// 那条开关在**首帧提交之后立刻**退，走不到「`editing` 已建、循环将启」那一刻 ——
    /// 用它测 T3 只会得到 `T3 ≈ T1` 这个假结论。T3 的定义见
    /// `main::TRACE_INPUT_READY`。
    ///
    /// # 名字里的「message」指什么
    ///
    /// 指**即将**开始接收消息（`MessageLoop::run_with_pump` 之前那一行），
    /// 而不是「收到并派发完第一条消息」。后者会把系统通知消息（本机实测是
    /// `WM_DWMCOMPOSITIONCHANGED`，派发约 1 s）的处理成本算进 T3，
    /// 让它从 ~40 ms 虚高到 ~1000 ms。理由写在 `main` 的打点注释里。
    ///
    /// # 与 `--quit-after-first-frame` 同时给出时
    ///
    /// **前者赢**（先在首帧退出）：那是更早的退出点，而「两个都要求退」时
    /// 按更早的那个执行是唯一讲得通的选择。
    pub quit_after_first_message: bool,
    /// **批次 2.1**：`--tree-probe`（隐藏）—— 只测「展开一个目录」，不开窗口。
    ///
    /// # 为什么它是一条独立的命令行开关
    ///
    /// 验收要求「展开一个目录 < 50 ms」，而这件事要在一个**真实的 20 万文件仓库**
    /// 上量（单测里造 1000 项只是回归护栏）。可测的最小形态是：
    ///
    /// ```text
    /// editor --tree-probe <目录> --json
    ///   → {"probe":"tree","dir":"…","entries":N,"expand_us_min":..,"expand_us_max":..,
    ///      "t1_untouched":true}
    /// ```
    ///
    /// 它**不建窗口**（`run_window` 一次都不调），所以它测不到 T1 —— 而 T1 由
    /// `startup` 基准单独守着（那一条才是「多了一棵树、但冷启动没变慢」的证据）。
    ///
    /// `t1_untouched` 字段是本进程读目录**之前**的 `filetree::fs_reads()`
    /// 快照：它恒为 0（在 `--tree-probe` 里没有任何东西会先读目录），
    /// 它的存在是为了让「这条探测本身没有污染计数」自证。
    pub tree_probe: bool,
    /// **批次 2.2**：`--quickopen-probe`（隐藏）—— 只测「建清单 + 查询 → 候选」。
    ///
    /// # 它与 `--tree-probe` 的分工
    ///
    /// `--tree-probe` 量的是「展开一层目录」（2.1 的验收：< 50 ms）；这个量的是
    /// 「20 万文件里 3 字符出候选」（2.2 的验收：< 100 ms）。两者都**不建窗口**，
    /// 因为无屏幕环境下「敲三个字符」不可测，而验收要求量的必须是生产那条路。
    ///
    /// 它输出两个独立的数：`scan_us`（首开时建清单的一次性成本）与
    /// `rank_us_*`（每次按键的稳态延迟）。验收线 100 ms 管的是后者。
    ///
    /// `fs_reads_before` 是任何读目录**之前**的 `quickopen::fs_reads()`：它恒为 0，
    /// 与 2.1 的 `t1_untouched` 同一个用途（自证这条探测没有污染计数）。
    pub quickopen_probe: bool,
    /// **批次 1.2（FR-1.8）**：`--reload-probe <文件>`（隐藏）—— 外部改动检测的实测。
    ///
    /// # 它回答什么
    ///
    /// 「文件被外部改（含等长覆写）时，编辑器能不能看出来」。无屏幕环境里没法
    /// 「用另一个程序改文件再看窗口」，所以本入口把三件事串成一条命令：
    /// ① 记下指纹；② **自己**改一次文件（等长覆写 / 追加 / 删除三种模式）；
    /// ③ 用 `reload::Watch::compare` 判「变了没有」，并打印判定。
    ///
    /// 它测的是**生产用的那个判据函数**（`reload::decide` / `Watch::compare`），
    /// 只是把「谁来触发」换成了探针自己。`--mutate <none|equal|append|delete>` 选改动方式。
    pub reload_probe: bool,
    /// **批次 1.2**：`--mutate <方式>` —— `--reload-probe` 要制造的改动。
    pub mutate: Option<String>,
    /// **阶段四 1.1**：`--wrap-probe <文件>`（隐藏）—— 软换行的无屏幕实测。
    ///
    /// 量「这个文件在给定列宽下一屏几行、折了几次、每行最多几列」，不上屏。
    pub wrap_probe: bool,
    /// **阶段四 1.1d**：`--wrap` —— 打开时启用软换行（列宽 = 窗口正文列数）。
    ///
    /// 运行时也可以 `Alt+Z` 开关；`--wrap-columns N` 会覆盖列宽并**隐含**
    /// `--wrap`（探针路径也用它）。
    pub wrap: bool,
    /// **阶段四 1.1**：`--wrap-probe` / `--wrap` 的列宽（缺省 80 / 窗口宽度）。
    pub wrap_columns: Option<u32>,
    /// **批次 3.2**：`--search-probe <目录>`（隐藏）—— 项目搜索的**首结果**实测。
    ///
    /// # 它回答的正是批次 3.2 的验收问题
    ///
    /// 「20 万文件仓库搜一个词，**首结果** < 1 s」。所以它量的是
    /// `results::List::first_hit()` —— 那个数由 `List::publish` 在**第一处命中
    /// 到达时**写下（不是扫完之后），而计时起点是 `run` 开始那一刻。
    ///
    /// # 为什么它必须是一个独立入口（而不是「开个窗口按 `Ctrl+Shift+F`」）
    ///
    /// 由两条：
    /// 1. 无屏幕环境里「选中一段文字再按快捷键」不可测 —— 而验收要求量的必须是
    ///    生产那条路（`results::run` + `traverse::walk` + `chain::RealTextSource`）。
    ///    本入口调的就是同一条，只是把计时放在外面。
    /// 2. 它要能跑**多次**（min/p50/p90），而一个 GUI 会话只能按一次。
    ///
    /// # 它同时守「首次命中不是零」
    ///
    /// 与 `--quickopen-probe` 的 `matched == 0` 判据同一条纪律（`search --expect-hit`
    /// 的教训）：一个 0 命中的查询跑得再快也没有意义。仓库里没有任何可搜索文本时
    /// 它**如实报错**，而不是报一个漂亮的 0.3 ms。
    ///
    /// 输出见 [`crate::main::results_probe`] 的文档。
    pub search_probe: bool,
    /// **批次 3.2**：`--needle <词>`（隐藏）—— `--search-probe` 要搜的那个词。
    ///
    /// 默认 `fn`（详见 `main::results_probe` 的文档）。
    pub needle: Option<String>,
    /// **批次 3.2**：`--runs <N>`（隐藏）—— `--search-probe` 跑几轮（默认 5）。
    ///
    /// 为什么要多轮：一次的数字回答不了「它稳不稳」—— 而 min / p50 / p90 三个数一起才能。
    pub runs: Option<usize>,
    /// **批次 3.3**：`--cancel-after-ms <N>`（隐藏）—— `--search-probe` 在扫描跑起来
    /// N 毫秒后置位取消标志，报**取消延迟**。
    ///
    /// # 为什么这个开关是 PLAN §5 那条硬指标的**唯一**执行形式
    ///
    /// 「取消延迟 < 1 ms」必须有一个可复跑的命令去量它，否则它只是一句承诺。
    /// 口径与 `search --cancel-after-ms` 一致（那边是**当前文档**的全文搜索，
    /// 这边是**整个仓库**），但这里的终点不同：那边等 `SearchJob::is_done`，
    /// 这边等 `results::run` 返回 —— 两者都是「引擎放手」的那一刻，中间不含
    /// 调用方的调度（置位之后**没有人**再做什么，循环自己看见它）。
    ///
    /// 不给它时探针不量取消（`cancel_us` 报 `null`，不报 0 —— 见
    /// `main::results_probe` 的注释）。
    pub cancel_after_ms: Option<u64>,
    /// **批次 2.1**：`--open-sidebar`（隐藏）—— 首帧之后立刻打开文件树侧边栏。
    ///
    /// # 它存在的唯一理由：无屏幕环境下的视觉验收
    ///
    /// 本会话看不到屏幕。侧边栏的正确性有一半是像素（它在哪、多宽、缩进对不对），
    /// 而 `PDC_DEBUG_TREE=1` 打印的是**绘制层收到的数据**。要把两者连起来，
    /// 需要一条「启动、然后打开侧边栏、然后打印」的可复跑命令 —— 这个开关就是它。
    ///
    /// 它走的是与 `Ctrl+B` **同一条**路径（`app::open_sidebar_after_first_frame`
    /// → `toggle_sidebar`），所以它证明的是真实交互那条代码。
    ///
    /// **它不影响 T1**：动作发生在首帧提交之后（与 `--goto-line` 同一处），
    /// 而 T1 量的是提交那一刻。
    pub open_sidebar: bool,
    /// **批次 4.1**：`--outline-probe <文件>`（隐藏）—— 只测「读 + 解析 + 建行」，
    /// 不开窗口。
    ///
    /// # 它回答的是 PLAN §6 给 4.1 的那条上界问题
    ///
    /// 「解析大文件（1 MiB 的 Markdown）要多久？必须有上界」。无屏幕环境下没法
    /// 「按 `Ctrl+Shift+O` 再掐表」，所以走一个不建窗口的入口，量的是**生产那条路**：
    /// `outline::read_file` → `Tree::from_bytes` → `Tree::rows(0, 40)`。
    ///
    /// 输出见 [`crate::main::outline_probe`] 的文档。`reads_before` 是任何读之前的
    /// `outline::reads()`（与 `--tree-probe` 的 `fs_reads_before` 同一个用途：
    /// 自证这条探测没有污染计数）。
    pub outline_probe: bool,
    /// **批次 4.3**：--preview-probe <文件>（隐藏）—— 量「滚一屏预览读了几个字节」，
    /// 不开窗口。
    ///
    /// # 它回答的是 PLAN §6 给 4.3 的第二条验收
    ///
    /// 「大文档滚动不吃全文」。无屏幕环境下没法「按 `Ctrl+Shift+V` 再滚滚轮」，所以
    /// 走一个不建窗口的入口，量的是**生产那条路**：
    /// `preview::window_from`（回看 + 一屏的块）→ `preview::blocks` → `preview::flow`。
    ///
    /// 输出见 [`crate::main::preview_probe`] 的文档。`reads_before` 是任何读之前的
    /// `preview::reads()`（自证这条探测没有污染计数 —— 与 `--outline-probe` 同一个用途）。
    pub preview_probe: bool,
    /// `--goto-line <N>`（隐藏）：打开后直接跳到第 N 行（1 基）。
    ///
    /// 它走的**就是 `Ctrl+G` 那条路径**（`ScrollRequest::ToLine`），所以截图验收与
    /// 手动操作演示的是同一段代码。
    pub goto_line: Option<u64>,
    /// `--goto-end`（隐藏）：打开后直接跳到文件末尾（= 按 `Ctrl+End`）。
    pub goto_end: bool,
    /// `--tier <full|viewport|structural|plain>` —— 用户手动指定降级档位。
    ///
    /// SPEC §8.2：「用户可手动切换，状态栏显示当前档位」。这是**唯一**允许把档位
    /// 定到自动判定之外的途径。
    pub tier: Option<projectdocs_text::Tier>,
    /// **阶段六批次 1（FR-8.10）**：`--chrome=modern|classic` —— 窗口 chrome 的形态。
    ///
    /// # 三条来源的优先级
    ///
    /// ```text
    /// --chrome=<值>   ← 本字段（命令行，最高）
    /// PDC_CHROME=<值> ← 环境变量
    /// ChromeMode::DEFAULT
    /// ```
    ///
    /// `None` = 命令行没给，让调用方回落到环境变量/缺省。
    /// 未知值在解析期就报错（`ArgError::BadValue`），**不静默回退** ——
    /// 「拼错 `--chrome=modren` 却什么都能用」是最难查的一类配置问题。
    pub chrome: Option<crate::chrome_mode::ChromeMode>,
    /// **阶段六批次 1（FR-8.10）**：`--chrome-probe`（隐藏）—— 无屏幕输出 chrome 几何。
    ///
    /// # 它回答三个不需要屏幕的问题
    ///
    /// 1. 三条带各多高、正文能放几行（NFR-8.8 的 `body_rows ≥ 8`）；
    /// 2. 活动标签是否在可见窗口内（FR-8.3.10）；
    /// 3. 溢出钮 / 窗口控件 / 标签槽位是否互不重叠（`chrome::layout` 的公式）。
    ///
    /// 与 `--wrap-probe` / `--reload-probe` 同一个形状：不开窗口、打一行 JSON、
    /// 判据不符就退出非零。`--client WxH` 指定要算的客户区（缺省 1024×640）。
    pub chrome_probe: bool,
    /// **阶段六批次 1**：`--chrome-probe` 的客户区尺寸（`WxH`，缺省 `1024x640`）。
    pub client: Option<(i32, i32)>,
    /// **阶段六批次 1**：`--chrome-probe` 的标签数（用来验溢出与滚动，缺省 3）。
    pub tabs_probe: Option<usize>,
    /// **阶段六批次 1**：`--chrome-probe` 的 DPI 缩放，存成**百分数整数**
    /// （`200` = 2.0）。
    ///
    /// # 为什么不是 `f32`
    ///
    /// `ParsedArgs` 整个结构派生了 `Eq`（测试里会整体比对两份解析结果），
    /// 而 `f32` 没有 `Eq`。存百分数整数既保住 `Eq`，又把精度定在 1%
    /// —— 探针需要的是「200% / 150% / 100%」这种档位，不是任意小数。
    pub probe_scale: Option<u16>,
    /// **R8**：`--json` —— 所有诊断输出改成一行 JSON 到 stdout。
    ///
    /// # 它换掉的是「哪几行」，不是「输出到哪个流」
    ///
    /// 打开报告与 `--startuptime` 报告本来都写 stderr（那是诊断流）。`--json` 时
    /// **两者合成一行 JSON 写到 stdout**，stderr 只留真正的错误。这样脚本可以
    /// `editor --json ... | ConvertFrom-Json` 直接用，不必去拆 stderr。
    pub json: bool,
    /// **R8**：`--wait` —— 进程阻塞到窗口关闭才退出（供外部工具调用）。
    ///
    /// 语义与 `gvim --servername` / `code --wait` 一致：调用方拿到的退出时刻
    /// 等于「用户看完了」。它**只是等**：不跟踪修改、不返回选中文本
    /// （那是阶段二的 AI 接口）。
    pub wait: bool,
    /// **E24**：`--save-as <目标>` —— **导出**到该路径，**不开窗口**、不接管文档。
    ///
    /// 2026-11-27 决定：这个参数只有一种语义。以前「带 `--encoding` 才导出、不带就
    /// 开窗口另存为」是同一个参数因为多带一个开关就换了意思 —— 脚本很容易踩到。
    ///
    /// 要在窗口里另存为，用 `Ctrl+Shift+S`（路径由用户选，走接管语义）。
    pub save_as: Option<String>,
    /// **P6**：`--quit-without-save` —— 关窗时不问「要保存吗」，直接退出。
    ///
    /// # 风险（`--help` 里必须写明）
    ///
    /// 它会**丢掉**尚未保存的改动。本仓库仍然会写一份崩溃备份（NFR-2.1），
    /// 所以严格说来不是「丢数据」，而是「需要下次打开同名文件时才看得到恢复提示」。
    /// 给脚本与基准用 —— 它们不能卡在一个对话框上。
    pub quit_without_save: bool,
    /// **阶段四 1.4（FR-2.8 后半段）**：`--save-as` 时要用的编码 / 换行。
    ///
    /// 只在同时给了 `--save-as` 时有意义。为什么**不**在 `Ctrl+Shift+S` 的对话框里
    /// 加下拉框：那要给自绘 UI 加两个组合框（几天的活），而这条能力的第一需求来自
    /// 「脚本 / AI 要换编码导出」，命令行是它唯一的形式。交互式另存为仍然只换路径。
    ///
    /// 两者都 `None` = 不转换（与 1.4 之前逐字节相同）。
    pub convert: ConvertRequest,
    /// **阶段四 2.2**：`--preview-replace` 的请求（全量替换预览）。
    pub preview: PreviewRequest,
    /// **阶段四 2.3**：行区间读写（`--lines` / `--replace` / `--with-file`）。
    pub lines: LineRequest,
    /// **阶段四 2.4**：`--select` / `--pipe`（选区管道）。
    pub pipe: PipeRequest,
}

/// **阶段四 2.4（FR-7.2 / FR-7.3）**：选区管道。
///
/// # 它回答什么
///
/// 「AI / 脚本要能对文件里的一段跑一个外部命令，再用输出替换那一段」。
/// SPEC §9.1 把「外部命令管道」列为主扩展方式（零启动成本），这是它在 CLI 上的
/// 可执行形式：没有插件系统、没有常驻进程，一条命令换一次。
///
/// # 安全
///
/// 命令**由用户给出**（`--pipe "cmd args"` 或 `--pipe-cmd` + 多个参数），本进程
/// 只负责 `std::process::Command` 调它、把选区喂进 stdin、读 stdout。
/// 不做 shell 展开（走 `Command::new(程序).args(...)`），所以 `--pipe` 的字符串
/// **按空白切分**；要传含空格的参数就用 `--pipe-cmd <程序> <参数…>`（多次给）。
///
/// 写回文件默认**不做**（只打印结果）；`--in-place` 才写回（等长/变长都走 2.3 的
/// 那条保存路径）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PipeRequest {
    /// `--select a:b`：只输出选区（不跑命令）。
    pub select: Option<(u64, u64)>,
    /// **选区**：`--select` 自己给，或 `--pipe` 配 `--pipe-range a:b` 给。
    ///
    /// 为什么要单独一个 `--pipe-range`：`--replace a:b` 会触发「改写」那条校验
    /// （它要求 `--with-file` / `--with-text`），而 `--pipe --in-place` 的语义是
    /// 「用命令输出替换」—— 不需要那两个之一。两个开关比「让 `--replace` 在
    /// 有 `--pipe` 时跳过校验」清楚得多：后者会让「`--replace` 少了 `--with-*`
    /// 到底是错还是对」取决于另一个不相关的开关。
    pub range: Option<(u64, u64)>,
    /// `--pipe <命令>`：一行命令（按空白切分）。
    pub command: Option<String>,
    /// `--pipe-cmd <程序> [参数…]`：可重复，参数原样传递（含空格）。
    pub command_argv: Vec<String>,
    /// `--in-place`：把命令输出写回选区（不给时只打印）。
    pub in_place: bool,
}

impl PipeRequest {
    /// 什么都没要求。
    pub fn is_none(&self) -> bool {
        self.select.is_none()
            && self.range.is_none()
            && self.command.is_none()
            && self.command_argv.is_empty()
    }

    /// 选区（1 基闭区间）：`--select` 优先，其次 `--pipe-range`。
    pub fn span(&self) -> Option<(u64, u64)> {
        self.select.or(self.range)
    }

    /// 实际要跑的命令（`--pipe` 切分或 `--pipe-cmd` 原样）。
    pub fn argv(&self) -> Option<Vec<String>> {
        if !self.command_argv.is_empty() {
            return Some(self.command_argv.clone());
        }
        self.command.as_deref().map(|s| {
            s.split_whitespace().map(str::to_string).collect::<Vec<_>>()
        })
    }
}

/// **阶段四 2.3**：行区间读写。
///
/// # 为什么是「行」而不是「字节」
///
/// 产品定位是「AI 要能在一个大文件里精确改一行」（SPEC §1.1）。字节区间对 AI
/// 不友好（它没有行号 → 字节的映射），行号是它唯一的自然坐标。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LineRequest {
    /// `--lines a:b`（1 基、闭区间）。
    pub read: Option<(u64, u64)>,
    /// `--replace a:b`（1 基、闭区间）。
    pub replace: Option<(u64, u64)>,
    /// `--with-file <路径>`：替换成哪个文件的内容（`--replace` 必需）。
    pub with_file: Option<String>,
    /// `--with-text <文本>`：替换成一段字面文本（与 `--with-file` 二选一）。
    pub with_text: Option<String>,
}

impl LineRequest {
    /// 什么都没要求。
    pub fn is_none(&self) -> bool {
        self.read.is_none() && self.replace.is_none()
    }
}

/// 解析 `a:b`（1 基闭区间）。写错返回 `None` 由调用方报错。
fn parse_span(s: &str) -> Option<(u64, u64)> {
    let (a, b) = s.split_once(':')?;
    let a: u64 = a.trim().parse().ok()?;
    let b: u64 = b.trim().parse().ok()?;
    if a == 0 || b < a {
        return None;
    }
    Some((a, b))
}

/// **阶段四 2.2**：`--preview-replace --find … --replace-with …`。
///
/// # 为什么打包成一个结构
///
/// 与 [`ConvertRequest`] 同一条理由：`ParsedArgs` 有 4 个构造点，五个散字段 =
/// 20 个赋值点；一个结构 = 4 个。4.1 那次「漏了一个构造点导致探针开了窗口」
/// 就是这么来的。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreviewRequest {
    /// 是否启用 `--preview-replace`。
    pub enabled: bool,
    /// 要查找的模式（`--find`）。
    pub find: Option<String>,
    /// 替换成什么（`--replace-with`；空串是合法的「删除」）。
    pub replace_with: Option<String>,
    /// `--case-sensitive`（默认大小写不敏感，与搜索条一致）。
    pub case_sensitive: bool,
    /// `--whole-word`（默认不全词）。
    pub whole_word: bool,
    /// **FR-3.3**：`--regex` —— 把 `--find` 当正则（默认是普通文本）。
    pub regex: bool,
}

/// **阶段四 1.4**：`--save-as` 的目标编码 / 换行。
///
/// # 为什么打包成一个结构
///
/// `ParsedArgs` 有 **4 个构造点**（`no_file` / `--help|--version` / `--diff` /
/// 正常打开），每个都要逐字段赋值。两个散字段 = 8 个赋值点，一个结构 = 4 个 ——
/// 而 4.1 那次「漏了一个构造点导致探针开了窗口」的教训正是「字段越多、漏的概率越高」。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConvertRequest {
    /// 目标编码（`None` = 保持原编码）。
    pub encoding: Option<projectdocs_text::Encoding>,
    /// 目标换行（`None` = 保持原换行）。
    pub eol: Option<projectdocs_text::eol::Basic>,
}

impl ConvertRequest {
    /// 什么都没要求（不转换）。
    pub fn is_none(&self) -> bool {
        self.encoding.is_none() && self.eol.is_none()
    }
}

impl ParsedArgs {
    /// 没有任何文件参数时的解析结果。
    fn no_file() -> Self {
        Self {
            action: Action::NoFile,
            additional_paths: Vec::new(),
            startuptime: false,
            readonly: false,
            edit: false,
            no_index: false,
            quit_after_first_frame: false,
            quit_after_first_message: false,
            tree_probe: false,
            quickopen_probe: false,
            reload_probe: false,
            mutate: None,
            wrap_probe: false,
            wrap: false,
            wrap_columns: None,
            search_probe: false,
            needle: None,
            runs: None,
            cancel_after_ms: None,
            open_sidebar: false,
            outline_probe: false,
            preview_probe: false,
            goto_line: None,
            goto_end: false,
            tier: None,
            chrome: None,
            chrome_probe: false,
            client: None,
            tabs_probe: None,
            probe_scale: None,
            json: false,
            wait: false,
            save_as: None,
            quit_without_save: false,
            convert: ConvertRequest::default(),
            preview: PreviewRequest::default(),
            lines: LineRequest::default(),
            pipe: PipeRequest::default(),
        }
    }
}

/// 参数错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgError {
    /// 未知选项。
    Unknown(String),
    /// 已知选项缺少取值。
    MissingValue(&'static str),
    /// 已知选项的取值不合法（例如 `--tier struct`、`--diff` 只有一个文件）。
    BadValue(String),
}

impl core::fmt::Display for ArgError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Unknown(a) => write!(f, "未知参数：{a}"),
            Self::MissingValue(opt) => write!(f, "参数 {opt} 缺少取值"),
            Self::BadValue(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for ArgError {}

impl From<ArgError> for CoreError {
    fn from(e: ArgError) -> Self {
        CoreError::unsupported(match e {
            ArgError::Unknown(_) => "未知命令行参数",
            ArgError::MissingValue(_) => "命令行参数缺少取值",
            ArgError::BadValue(_) => "命令行参数取值不合法",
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
    let mut edit = false;
    let mut no_index = false;
    let mut quit_after_first_frame = false;
    let mut quit_after_first_message = false;
    let mut tree_probe = false;
    let mut quickopen_probe = false;
    let mut reload_probe = false;
    let mut mutate: Option<String> = None;
    let mut wrap_probe = false;
    let mut wrap = false;
    let mut wrap_columns: Option<u32> = None;
    let mut search_probe = false;
    let mut needle: Option<String> = None;
    let mut runs: Option<usize> = None;
    let mut cancel_after_ms: Option<u64> = None;
    let mut open_sidebar = false;
    let mut outline_probe = false;
    let mut preview_probe = false;
    let mut goto_line = None;
    let mut goto_end = false;
    let mut tier = None;
    // **阶段六批次 1**：`--chrome` 的取值（`None` = 命令行没给）。
    let mut chrome = None;
    let mut chrome_probe = false;
    let mut client: Option<(i32, i32)> = None;
    let mut tabs_probe: Option<usize> = None;
    let mut probe_scale: Option<u16> = None;
    let mut want_help = false;
    let mut want_version = false;
    let mut json = false;
    let mut wait = false;
    let mut diff = false;
    let mut save_as: Option<String> = None;
    let mut quit_without_save = false;
    let mut convert = ConvertRequest::default();
    let mut preview = PreviewRequest::default();
    let mut lines = LineRequest::default();
    let mut pipe = PipeRequest::default();
    let mut positionals: Vec<String> = Vec::new();

    let mut iter = args.into_iter();
    while let Some(raw) = iter.next() {
        // 非 UTF-8 参数（Windows 上很常见的怪异路径）按「路径」处理而不是报错：
        // 它们以 `String` 保存（lossy），真正的打开路径由 `Path::new` 重建 ——
        // 与 R1 起的行为一致。
        let arg = raw.to_string_lossy().into_owned();

        if arg == "--" {
            // `--` 之后一律是位置参数（路径）。
            for rest in iter.by_ref() {
                positionals.push(rest.to_string_lossy().into_owned());
            }
            break;
        }

        match arg.as_str() {
            "-h" | "--help" | "help" => want_help = true,
            "-V" | "--version" | "version" => want_version = true,
            "--startuptime" => startuptime = true,
            "--readonly" => readonly = true,
            "--edit" => edit = true,
            // R4：不建行索引。打开路径因此不做侧车读取、不起后台线程。
            "--no-index" => no_index = true,
            // 隐藏选项（刻意不进 --help，见 main.rs 的说明）：给基准重复测 T1 用。
            "--quit-after-first-frame" => quit_after_first_frame = true,
            // **0.6**：T3 基准用。与上面那条是**两个不同的退出点**，不可互相替代 ——
            // 首帧之后消息循环还没进，用它测 T3 只会得到 T3 == T1（见字段文档）。
            "--quit-after-first-message" => quit_after_first_message = true,
            // **批次 2.1**：展开一个目录的实测（见 `ParsedArgs::tree_probe` 的文档）。
            "--tree-probe" => tree_probe = true,
            // **批次 2.2**：建清单 + 查询的实测（见 `ParsedArgs::quickopen_probe`）。
            "--quickopen-probe" => quickopen_probe = true,
            // **批次 1.2（FR-1.8）**：外部改动检测的实测（见 `ParsedArgs::reload_probe`）。
            "--reload-probe" => reload_probe = true,
            "--mutate" => {
                let v = take_value(&mut iter, "--mutate")?;
                match v.as_str() {
                    "none" | "equal" | "append" | "delete" => mutate = Some(v),
                    _ => {
                        return Err(ArgError::BadValue(
                            "--mutate 只认 none / equal / append / delete".into(),
                        ))
                    }
                }
            }
            "--wrap" => wrap = true,
            "--wrap-probe" => wrap_probe = true,
            "--wrap-columns" => {
                wrap_columns = Some(
                    take_value(&mut iter, "--wrap-columns")?
                        .parse()
                        .map_err(|_| ArgError::BadValue("--wrap-columns 需要正整数".into()))?,
                );
            }
            // **批次 3.2**：项目搜索的首结果实测（见 `ParsedArgs::search_probe`）。
            "--search-probe" => search_probe = true,
            // **批次 3.2**：探针的查询词与轮数。
            "--needle" => {
                needle = Some(take_value(&mut iter, "--needle")?);
            }
            "--runs" => {
                runs = Some(take_value(&mut iter, "--runs")?.parse().map_err(|_| {
                    ArgError::BadValue("--runs 需要一个正整数".to_string())
                })?);
            }
            // **批次 3.3**：取消延迟（PLAN §5 的 3.3）。只对 `--search-probe` 有意义。
            "--cancel-after-ms" => {
                cancel_after_ms = Some(take_value(&mut iter, "--cancel-after-ms")?.parse().map_err(|_| {
                    ArgError::BadValue("--cancel-after-ms 需要非负整数".to_string())
                })?);
            }
            // **批次 2.1**：首帧之后打开侧边栏（见 `ParsedArgs::open_sidebar`）。
            "--open-sidebar" => open_sidebar = true,
            // **批次 4.1**：读 + 解析 + 建行的实测（见 `ParsedArgs::outline_probe`）。
            "--outline-probe" => outline_probe = true,
            // **批次 4.3**：滚一屏预览的读量实测（见 ParsedArgs::preview_probe）。
            "--preview-probe" => preview_probe = true,
            // R5 的截图验收用：等价于打开后按 Ctrl+G 输入 N 再回车。
            "--goto-end" => goto_end = true,
            // R8：机器可读输出（SPEC §9.2 / FR-7.4）。
            "--json" => json = true,
            // R8：阻塞到窗口关闭（SPEC §9.2 / FR-7.1 的 AI 接口基础）。
            "--wait" => wait = true,
            // **阶段四 2.1**：差异对比。这里只记下意图，由 main 真正执行。
            "--diff" => diff = true,
            // R7：用户手动指定档位（SPEC §8.2 唯一允许的切换方式）。
            "--tier" => {
                let v = take_value(&mut iter, "--tier")?;
                // 只认四个 ASCII 名：写错就报错，而不是**静默退回自动判定** ——
                // 后者会让用户以为自己切换成功了。
                tier = Some(
                    projectdocs_text::Tier::parse(&v)
                        .ok_or_else(|| ArgError::Unknown(format!("--tier {v}")))?,
                );
            }
            // **阶段六批次 1（FR-8.10）**：`--chrome modern` 与 `--chrome=modern` 两种写法。
            //
            // 与 `--tier` 同一个形状：写错就报错，**不静默退回缺省**。
            //
            // # 为什么这里特别要支持等号形式
            //
            // 本项目的其余长选项都是空格式（`--tier plain`），而这一条在需求文档
            // （PLAN §1.5 / `--chrome=modern|classic`）里从头到尾写成等号形式 ——
            // 用户按文档敲就会敲等号。两条都支持，语义完全相同。
            s if s == "--chrome" || s.starts_with("--chrome=") => {
                let v = if let Some(rest) = s.strip_prefix("--chrome=") {
                    rest.to_string()
                } else {
                    take_value(&mut iter, "--chrome")?
                };
                chrome = Some(
                    crate::chrome_mode::ChromeMode::parse(&v)
                        .ok_or_else(|| ArgError::Unknown(format!("--chrome {v}")))?,
                );
            }
            // **阶段六批次 1**：chrome 几何的无屏幕探针与它的三个输入。
            "--chrome-probe" => chrome_probe = true,
            "--client" => {
                let v = take_value(&mut iter, "--client")?;
                let (w, h) = v
                    .split_once(['x', 'X', ','])
                    .ok_or_else(|| ArgError::BadValue("--client 需要 WxH（如 1024x640）".into()))?;
                let w = w
                    .trim()
                    .parse::<i32>()
                    .map_err(|_| ArgError::BadValue("--client 的宽不是整数".into()))?;
                let h = h
                    .trim()
                    .parse::<i32>()
                    .map_err(|_| ArgError::BadValue("--client 的高不是整数".into()))?;
                if w <= 0 || h <= 0 {
                    return Err(ArgError::BadValue("--client 的宽高必须为正".into()));
                }
                client = Some((w, h));
            }
            "--tabs" => {
                let v = take_value(&mut iter, "--tabs")?;
                tabs_probe = Some(
                    v.parse::<usize>()
                        .map_err(|_| ArgError::BadValue("--tabs 需要正整数".into()))?,
                );
            }
            "--scale" => {
                let v = take_value(&mut iter, "--scale")?;
                let s = v
                    .parse::<f32>()
                    .map_err(|_| ArgError::BadValue("--scale 需要小数（如 2.0）".into()))?;
                if !(0.5..=8.0).contains(&s) {
                    return Err(ArgError::BadValue("--scale 必须在 0.5–8.0 之间".into()));
                }
                probe_scale = Some((s * 100.0).round() as u16);
            }
            "--goto-line" => {
                let v = take_value(&mut iter, "--goto-line")?;
                let n = v
                    .parse::<u64>()
                    .map_err(|_| ArgError::Unknown(format!("--goto-line {v}")))?;
                goto_line = Some(n.max(1));
            }
            // **P6**（隐藏）：另存到指定路径，不弹对话框。见 `savedialog` 的模块文档。
            "--save-as" => {
                let v = take_value(&mut iter, "--save-as")?;
                if v.is_empty() {
                    return Err(ArgError::BadValue("--save-as 需要一个目标路径".into()));
                }
                save_as = Some(v);
            }
            // **阶段四 1.4**：`--save-as` 的目标编码。
            //
            // 只认我们真的能**写出来**的那几个名字（`can_encode`），写错就报错并列出
            // 可选值 —— 而不是静默退回「不转换」（那会让用户以为自己换成功了）。
            "--encoding" => {
                let v = take_value(&mut iter, "--encoding")?;
                let enc = parse_encoding(&v)
                    .ok_or_else(|| ArgError::BadValue(format!("--encoding {v}：{}", ENCODING_CHOICES)))?;
                if !projectdocs_text::can_encode(enc) {
                    return Err(ArgError::BadValue(format!(
                        "--encoding {v}：{}",
                        "这个编码不能作为保存目标"
                    )));
                }
                convert.encoding = Some(enc);
            }
            // **阶段四 1.4**：`--save-as` 的目标换行。
            "--eol" => {
                let v = take_value(&mut iter, "--eol")?;
                convert.eol = Some(parse_eol(&v).ok_or_else(|| {
                    ArgError::BadValue(format!("--eol {v}：只认 lf / crlf / cr"))
                })?);
            }
            // **P6**：关窗时不问「要保存吗」。它会丢掉未保存改动，所以 `--help` 里
            // 必须在「其他」一节写明风险（见 `cli::print_help`）。
            "--quit-without-save" => quit_without_save = true,
            // **阶段四 2.2**：全量替换预览（无窗口）。
            "--preview-replace" => preview.enabled = true,
            "--find" => {
                preview.find = Some(take_value(&mut iter, "--find")?);
            }
            "--replace-with" => {
                preview.replace_with = Some(take_value(&mut iter, "--replace-with")?);
            }
            // 与搜索条的 `Alt+C` / `Alt+W` / `Alt+E` 同一语义。
            "--case-sensitive" => preview.case_sensitive = true,
            "--whole-word" => preview.whole_word = true,
            "--regex" => preview.regex = true,
            // **阶段四 2.3**：行区间读写。
            "--lines" => {
                let v = take_value(&mut iter, "--lines")?;
                lines.read = Some(parse_span(&v).ok_or_else(|| {
                    ArgError::BadValue(format!(
                        "--lines {v}：只认 a:b（1 基、闭区间，且 a ≤ b）"
                    ))
                })?);
            }
            "--replace" => {
                let v = take_value(&mut iter, "--replace")?;
                lines.replace = Some(parse_span(&v).ok_or_else(|| {
                    ArgError::BadValue(format!(
                        "--replace {v}：只认 a:b（1 基、闭区间，且 a ≤ b）"
                    ))
                })?);
            }
            "--with-file" => {
                let v = take_value(&mut iter, "--with-file")?;
                if v.is_empty() {
                    return Err(ArgError::BadValue("--with-file 需要一个路径".into()));
                }
                lines.with_file = Some(v);
            }
            "--with-text" => {
                lines.with_text = Some(take_value(&mut iter, "--with-text")?);
            }
            // **阶段四 2.4**：选区管道。
            "--select" => {
                let v = take_value(&mut iter, "--select")?;
                pipe.select = Some(parse_span(&v).ok_or_else(|| {
                    ArgError::BadValue(format!(
                        "--select {v}：只认 a:b（1 基、闭区间，且 a ≤ b）"
                    ))
                })?);
            }
            "--pipe" => {
                let v = take_value(&mut iter, "--pipe")?;
                if v.trim().is_empty() {
                    return Err(ArgError::BadValue("--pipe 需要一条命令".into()));
                }
                pipe.command = Some(v);
            }
            "--pipe-cmd" => {
                pipe.command_argv.push(take_value(&mut iter, "--pipe-cmd")?);
            }
            "--pipe-range" => {
                let v = take_value(&mut iter, "--pipe-range")?;
                pipe.range = Some(parse_span(&v).ok_or_else(|| {
                    ArgError::BadValue(format!(
                        "--pipe-range {v}：只认 a:b（1 基、闭区间，且 a ≤ b）"
                    ))
                })?);
            }
            "--in-place" => pipe.in_place = true,
            _ if arg.starts_with("--startuptime=") => {
                // 与 `--startuptime` 等价。`=` 后面预留为将来可能的分级名，本阶段静默接受 ——
                // 现在报错只会挡住将来加功能。
                startuptime = true;
            }
            _ if arg == "--json=true" || arg == "--json=1" => json = true,
            _ if arg == "--json=false" || arg == "--json=0" => json = false,
            _ => {
                if arg.starts_with('-') && arg.len() > 1 {
                    return Err(ArgError::Unknown(arg));
                }
                positionals.push(arg);
            }
        }
    }

    // `--help` 优先于 `--version`：想先看用法的人不该只拿到一行版本号。
    // 两者又都优先于「参数本身的错误」—— 但**返回值型错误**（缺取值、取值不合）
    // 在循环里已经返回了，这里只处理「有位置参数/有 --diff」这些不需要报错的局面。
    if want_help || want_version {
        let mut parsed = ParsedArgs::no_file();
        parsed.action = if want_help {
            Action::Help
        } else {
            Action::Version
        };
        // 修饰符照样记录：`--startuptime --version` 要能打出 trace。
        parsed.startuptime = startuptime;
        parsed.json = json;
        parsed.readonly = readonly;
        parsed.edit = edit;
        parsed.no_index = no_index;
        parsed.quit_after_first_frame = quit_after_first_frame;
        parsed.quit_after_first_message = quit_after_first_message;
        parsed.tree_probe = tree_probe;
        parsed.quickopen_probe = quickopen_probe;
        parsed.reload_probe = reload_probe;
        parsed.wrap_probe = wrap_probe;
        parsed.wrap = wrap;
        parsed.wrap_columns = wrap_columns;
        parsed.mutate = mutate.clone();
        parsed.search_probe = search_probe;
        parsed.needle = needle.clone();
        parsed.runs = runs;
        parsed.cancel_after_ms = cancel_after_ms;
        parsed.open_sidebar = open_sidebar;
        parsed.outline_probe = outline_probe;
        parsed.preview_probe = preview_probe;
        parsed.goto_line = goto_line;
        parsed.goto_end = goto_end;
        parsed.tier = tier;
        parsed.wait = wait;
        parsed.save_as = save_as.clone();
        parsed.quit_without_save = quit_without_save;
        parsed.convert = convert;
        parsed.preview = preview.clone();
        parsed.lines = lines.clone();
        parsed.pipe = pipe.clone();
        return Ok(parsed);
    }

    // **阶段四 2.2**：`--preview-replace` 是「一个文件 + 一个模式 + 一个替换串」。
    // 三个缺一不可，且不能与 `--diff` 同时用（两个都是「不开窗口直接输出」的动作）。
    if preview.enabled && diff {
        return Err(ArgError::BadValue(
            "--preview-replace 不能与 --diff 同时使用".into(),
        ));
    }
    if !preview.enabled && (preview.find.is_some() || preview.replace_with.is_some()) {
        return Err(ArgError::BadValue(
            "--find / --replace-with 只在 --preview-replace 下有意义".into(),
        ));
    }
    if preview.enabled {
        if positionals.len() != 1 {
            return Err(ArgError::BadValue(format!(
                "--preview-replace 需要恰好一个文件参数，得到 {} 个",
                positionals.len()
            )));
        }
        if preview.find.is_none() {
            return Err(ArgError::BadValue(
                "--preview-replace 需要 --find <模式>".into(),
            ));
        }
        if preview.replace_with.is_none() {
            return Err(ArgError::BadValue(
                "--preview-replace 需要 --replace-with <文本>（可以是空串）".into(),
            ));
        }
    }

    // **阶段四 2.3**：行区间读写。三种组合各自明确，不猜用户想要哪一个。
    if !lines.read.is_none() {
        if preview.enabled || diff {
            return Err(ArgError::BadValue(
                "--lines 不能与 --preview-replace / --diff 同时使用".into(),
            ));
        }
        if positionals.len() != 1 {
            return Err(ArgError::BadValue(format!(
                "--lines 需要恰好一个文件参数，得到 {} 个",
                positionals.len()
            )));
        }
        if lines.replace.is_some() {
            return Err(ArgError::BadValue(
                "--lines 与 --replace 是两个动作，不能同时给".into(),
            ));
        }
    }
    if !lines.replace.is_none() {
        if preview.enabled || diff {
            return Err(ArgError::BadValue(
                "--replace 不能与 --preview-replace / --diff 同时使用".into(),
            ));
        }
        if positionals.len() != 1 {
            return Err(ArgError::BadValue(format!(
                "--replace 需要恰好一个文件参数，得到 {} 个",
                positionals.len()
            )));
        }
        match (&lines.with_file, &lines.with_text) {
            (Some(_), Some(_)) => {
                return Err(ArgError::BadValue(
                    "--with-file 与 --with-text 只能给一个".into(),
                ))
            }
            (None, None) => {
                return Err(ArgError::BadValue(
                    "--replace 需要 --with-file <路径> 或 --with-text <文本>".into(),
                ))
            }
            _ => {}
        }
    }
    if lines.replace.is_none() && (lines.with_file.is_some() || lines.with_text.is_some()) {
        return Err(ArgError::BadValue(
            "--with-file / --with-text 只在 --replace 下有意义".into(),
        ));
    }

    // **阶段四 2.4**：选区管道。三种形态各自明确：
    // `--select a:b`（只输出）/ `--pipe …`（跑命令）/ `--pipe … --in-place`（写回）。
    if !pipe.is_none() {
        if preview.enabled || diff || !lines.is_none() {
            return Err(ArgError::BadValue(
                "--select / --pipe 不能与 --diff / --preview-replace / --lines / --replace 同时使用"
                    .into(),
            ));
        }
        if positionals.len() != 1 {
            return Err(ArgError::BadValue(format!(
                "--select / --pipe 需要恰好一个文件参数，得到 {} 个",
                positionals.len()
            )));
        }
        if pipe.select.is_some() && (pipe.command.is_some() || !pipe.command_argv.is_empty()) {
            return Err(ArgError::BadValue(
                "--select 与 --pipe 是两个动作，不能同时给".into(),
            ));
        }
        if pipe.command.is_some() && !pipe.command_argv.is_empty() {
            return Err(ArgError::BadValue(
                "--pipe 与 --pipe-cmd 只能给一个".into(),
            ));
        }
        if pipe.in_place && pipe.command.is_none() && pipe.command_argv.is_empty() {
            return Err(ArgError::BadValue(
                "--in-place 只在 --pipe 下有意义".into(),
            ));
        }
        // 选区从哪来：`--select` 自己给，或 `--pipe-range` 给。
        if pipe.span().is_none() {
            return Err(ArgError::BadValue(
                "缺少选区：用 --select a:b / --pipe-range a:b".into(),
            ));
        }
    } else if pipe.in_place {
        return Err(ArgError::BadValue("--in-place 只在 --pipe 下有意义".into()));
    }

    if diff {
        // `--diff <a> <b>` 要**恰好两个**位置参数。只有一个时是参数错误（2）——
        // 它不会退化成「打开 a」。
        if positionals.len() != 2 {
            return Err(ArgError::BadValue(format!(
                "--diff 需要恰好两个文件参数，得到 {} 个",
                positionals.len()
            )));
        }
        let mut it = positionals.into_iter();
        let a = it.next().unwrap_or_default();
        let b = it.next().unwrap_or_default();
        return Ok(ParsedArgs {
            action: Action::Diff { a, b },
            additional_paths: Vec::new(),
            startuptime,
            readonly,
            edit,
            no_index,
            quit_after_first_frame,
            quit_after_first_message,
            tree_probe,
            quickopen_probe,
            reload_probe,
            wrap_probe,
            wrap,
            wrap_columns,
            mutate,
            search_probe,
            needle,
            runs,
            open_sidebar,
            outline_probe,
            preview_probe,
            cancel_after_ms,
            goto_line,
            goto_end,
            tier,
            chrome,
            chrome_probe,
            client,
            tabs_probe,
            probe_scale,
            json,
            wait,
            save_as: save_as.clone(),
            quit_without_save,
            convert,
            preview: preview.clone(),
            lines: lines.clone(),
            pipe: pipe.clone(),
        });
    }

    let Some(first) = positionals.first() else {
        let mut parsed = ParsedArgs::no_file();
        parsed.startuptime = startuptime;
        parsed.json = json;
        parsed.readonly = readonly;
        parsed.edit = edit;
        parsed.no_index = no_index;
        parsed.quit_after_first_frame = quit_after_first_frame;
        parsed.quit_after_first_message = quit_after_first_message;
        parsed.tree_probe = tree_probe;
        parsed.quickopen_probe = quickopen_probe;
        parsed.reload_probe = reload_probe;
        parsed.wrap_probe = wrap_probe;
        parsed.wrap = wrap;
        parsed.wrap_columns = wrap_columns;
        parsed.mutate = mutate.clone();
        parsed.search_probe = search_probe;
        parsed.needle = needle.clone();
        parsed.runs = runs;
        parsed.cancel_after_ms = cancel_after_ms;
        parsed.open_sidebar = open_sidebar;
        parsed.outline_probe = outline_probe;
        parsed.preview_probe = preview_probe;
        parsed.goto_line = goto_line;
        parsed.goto_end = goto_end;
        parsed.tier = tier;
        // **阶段六批次 1**：`--chrome` 与 `--chrome-probe` 在「没有文件」这条路径上
        // 也必须赋值 —— 与 `--outline-probe` 那条注释里记的同一个坑：
        // `no_file()` 是另一条构造路径，漏一个字段就让那个开关恒为 `false`。
        parsed.chrome = chrome;
        parsed.chrome_probe = chrome_probe;
        parsed.client = client;
        parsed.tabs_probe = tabs_probe;
        parsed.probe_scale = probe_scale;
        parsed.wait = wait;
        parsed.save_as = save_as.clone();
        parsed.quit_without_save = quit_without_save;
        parsed.convert = convert;
        parsed.preview = preview.clone();
        parsed.lines = lines.clone();
        parsed.pipe = pipe.clone();
        return Ok(parsed);
    };

    // `文件:行:列` —— 解析结果在 `mates` 之上叠加。特别地：**路径取自参数的末尾**，
    // 因为 `target::split` 只返回 `&str`，而 Windows 上 `PathBuf::from` 要能原样保留
    // 非 UTF-8 字节（这里用 lossy 字符串，与 R1 起一致）。
    let t = target::split(first);
    let extras: Vec<String> = positionals
        .iter()
        .skip(1)
        .filter(|v| v.as_str() != t.path)
        .cloned()
        .collect();
    if !extras.is_empty() {
        // 多文件/分屏属于后续阶段。**不静默吞掉**：`--help` 里写明了只接受一个文件，
        // 但把它当参数错误会破坏「`editor a b` 至少能打开 a」这种宽松调用。
        // 折中：接受并记在 `ParsedArgs` 之外（main 会用 stderr 报一句）。
    }

    let mut parsed = ParsedArgs::no_file();
    parsed.action = Action::Open {
        path: t.path.to_string(),
        line: t.line,
        col: t.col,
    };
    parsed.additional_paths = positionals.iter().skip(1).cloned().collect();
    parsed.startuptime = startuptime;
    parsed.readonly = readonly;
    parsed.edit = edit;
    parsed.no_index = no_index;
    parsed.quit_after_first_frame = quit_after_first_frame;
    parsed.quit_after_first_message = quit_after_first_message;
    parsed.tree_probe = tree_probe;
    parsed.quickopen_probe = quickopen_probe;
    parsed.reload_probe = reload_probe;
    parsed.wrap_probe = wrap_probe;
    parsed.wrap = wrap;
    parsed.wrap_columns = wrap_columns;
    parsed.mutate = mutate.clone();
    parsed.search_probe = search_probe;
    parsed.needle = needle.clone();
    parsed.runs = runs;
        parsed.cancel_after_ms = cancel_after_ms;
    parsed.open_sidebar = open_sidebar;
    // **批次 4.1**：`--outline-probe` 也必须在这里赋值。
    //
    // # 这一行是「探针开了窗口」那个真 bug 的修复
    //
    // `Action::Open` 的有效路径复用 `ParsedArgs::no_file()` 再逐字段覆盖（与上面
    // 那条 `no_file` 早返回同一条形状）。我只在 `no_file()` 里加过 `outline_probe:
    // false` 与 `Diff` 那个字面量里加过字段，**漏了这一段** —— 于是
    // `editor --outline-probe x.md` 解析出的 `outline_probe` 恒为 `false`，
    // `main` 的守卫落空，`run()` 老老实实开了个窗口。
    //
    // 教训与 `filetree` / `chain` 那些计数器同一条：**一个字段有 N 个赋值点**，
    // 而漏掉任何一个的症状都不是「报错」，是「行为悄悄退回默认值」。
    parsed.outline_probe = outline_probe;
    parsed.preview_probe = preview_probe;
    parsed.goto_line = goto_line;
    parsed.goto_end = goto_end;
    parsed.tier = tier;
    // **阶段六批次 1**：同一类事故的第二次 —— 上面那段 `--outline-probe` 的注释
    // 记的正是这个坑，而我第一次加 `--chrome` 时**又漏了这里**。
    //
    // 症状完全一样：`--chrome=modern` 解析成功（`parse` 里那次 `eprintln` 打出
    // `Some(Modern)`），但 `parsed.chrome` 是 `None` → `main` 回落到缺省
    // `Classic` → 窗口样式与绘制全走旧路径，而**没有任何一步报错**。
    // 诊断方式是给每一跳加一行 `PDC_DEBUG_CHROME` 打印，那三行立刻指出断点。
    parsed.chrome = chrome;
    parsed.chrome_probe = chrome_probe;
    parsed.client = client;
    parsed.tabs_probe = tabs_probe;
    parsed.probe_scale = probe_scale;
    parsed.json = json;
    parsed.wait = wait;
    parsed.save_as = save_as.clone();
    parsed.quit_without_save = quit_without_save;
    parsed.convert = convert;
    parsed.preview = preview;
    parsed.lines = lines;
    parsed.pipe = pipe;
    Ok(parsed)
}

/// 取一个选项的取值。
fn take_value<I>(iter: &mut I, opt: &'static str) -> Result<String, ArgError>
where
    I: Iterator<Item = OsString>,
{
    let raw = iter.next().ok_or(ArgError::MissingValue(opt))?;
    Ok(raw.to_string_lossy().into_owned())
}

/// `--encoding` 的可选值（错误消息里列出来，免得用户猜）。
///
/// # 为什么只列这六个
///
/// 它们正好是 `can_encode` 为真的那几个 —— 与 [`parse_encoding`] 同一张表，
/// 所以「错误消息里列的」与「真的能用的」不会分叉。
pub const ENCODING_CHOICES: &str =
    "只认 utf8 / utf8bom / utf16le / utf16be / gb18030 / latin1";

/// 把 `--encoding` 的字符串映射成 [`Encoding`]（认不出返回 `None`）。
///
/// # 为什么名字是 ASCII 小写
///
/// 命令行参数要在所有代码页下都能敲出来，而编码名本身（`UTF-8`）里带连字符与
/// 大写 —— 这里刻意收一条更严格的写入口径，错误消息里把可选项列全。
fn parse_encoding(s: &str) -> Option<projectdocs_text::Encoding> {
    use projectdocs_text::Encoding;
    match s.trim().to_ascii_lowercase().replace(['-', '_'], "").as_str() {
        "utf8" => Some(Encoding::Utf8),
        "utf8bom" => Some(Encoding::Utf8Bom),
        "utf16" | "utf16le" => Some(Encoding::Utf16Le),
        "utf16be" => Some(Encoding::Utf16Be),
        "gb18030" | "gbk" | "gb2312" => Some(Encoding::Gb18030),
        "latin1" | "iso88591" => Some(Encoding::Latin1),
        _ => None,
    }
}

/// 把 `--eol` 的字符串映射成 [`Basic`](projectdocs_text::eol::Basic)。
fn parse_eol(s: &str) -> Option<projectdocs_text::eol::Basic> {
    use projectdocs_text::eol::Basic;
    match s.trim().to_ascii_lowercase().as_str() {
        "lf" | "unix" => Some(Basic::Lf),
        "crlf" | "dos" | "windows" => Some(Basic::Crlf),
        "cr" | "mac" => Some(Basic::Cr),
        _ => None,
    }
}

/// 把 `--goto-line` / `文件:行` 统一成 `ScrollRequest::ToLine` 的 1 基行号。
///
/// `goto_line`（隐藏选项）优先于位置参数里的行号：显式开关应当赢过路径尾巴。
pub fn start_line(p: &ParsedArgs) -> Option<u64> {
    if let Some(n) = p.goto_line {
        return Some(n.max(1));
    }
    match &p.action {
        Action::Open { line, .. } => *line,
        _ => None,
    }
}

pub fn start_column(p: &ParsedArgs) -> Option<u64> {
    if p.goto_line.is_some() {
        return None;
    }
    match &p.action {
        Action::Open { col, .. } => *col,
        _ => None,
    }
}

/// 打开路径的诊断输出目的地。
///
/// R8：`--json` 打开时报告改走 stdout（一行 JSON），否则仍走 stderr（人读）。
/// 单独一个枚举而不是布尔：调用点写 `if p.json` 读起来像「是不是 JSON」，
/// 而真正要决定的是「往哪个流写什么版式」—— 名字就是这件事。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportStream {
    /// 人读的多行报告 → stderr。
    Stderr,
    /// 一行 JSON → stdout。
    StdoutJson,
}

impl ParsedArgs {
    /// 诊断输出该往哪走。
    ///
    /// `main` 用它（`--json` 时一条 `println!`，否则 `eprint!`）。单测直接断言它 ——
    /// 比去抓 stderr 更能说明「`--json` 真的换了目的地」。
    pub fn report_stream(&self) -> ReportStream {
        if self.json {
            ReportStream::StdoutJson
        } else {
            ReportStream::Stderr
        }
    }
}

/// `editor a b c` 的第 2..N 个目标，直接来自解析器保存的位置参数。
/// 不再扫描原始 argv，因此带值选项的值不会变成伪文件。
pub fn extra_files(p: &ParsedArgs) -> Vec<String> {
    if matches!(p.action, Action::Open { .. }) {
        p.additional_paths.clone()
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<ParsedArgs, ArgError> {
        parse(args.iter().map(OsString::from))
    }

    fn open_of(args: &[&str]) -> (String, Option<u64>, Option<u64>) {
        match p(args).unwrap().action {
            Action::Open { path, line, col } => (path, line, col),
            other => panic!("期望 Open，得到 {other:?}"),
        }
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
    fn no_positional_means_no_file() {
        assert_eq!(p(&[]).unwrap().action, Action::NoFile);
        // 只有修饰符、没有路径时也走 NoFile（但修饰符要留住）。
        let got = p(&["--readonly"]).unwrap();
        assert_eq!(got.action, Action::NoFile);
        assert!(got.readonly);
    }

    #[test]
    fn file_with_line_and_column_is_parsed() {
        // R8 的核心：`文件:行:列` 必须真的把行/列解析出来（不是塞进路径）。
        assert_eq!(
            open_of(&["a.txt:12:3"]),
            ("a.txt".into(), Some(12), Some(3))
        );
        assert_eq!(open_of(&["a.txt:12"]), ("a.txt".into(), Some(12), None));
        assert_eq!(open_of(&["a.txt"]), ("a.txt".into(), None, None));
    }

    #[test]
    fn windows_drive_letter_with_line_and_column() {
        // `C:\a.txt:12:3` —— 盘符后面紧跟 `\`，所以只有尾部两个数字是行/列，
        // 路径里的那个冒号必须留在路径里（target::split 的判定依据）。
        assert_eq!(
            open_of(&[r"C:\a.txt:12:3"]),
            (r"C:\a.txt".into(), Some(12), Some(3))
        );
        // 只有路径、没有定位
        assert_eq!(
            open_of(&[r"C:\tmp\a.txt"]),
            (r"C:\tmp\a.txt".into(), None, None)
        );
        // 带空格的中文路径 + 定位
        assert_eq!(
            open_of(&[r"C:\我的 目录\a.txt:7:2"]),
            (r"C:\我的 目录\a.txt".into(), Some(7), Some(2))
        );
    }

    #[test]
    fn non_numeric_tail_stays_in_the_path() {
        // 文件名里合法地可以含冒号：右边不是纯数字就整体当路径。
        assert_eq!(open_of(&["weird:name"]), ("weird:name".into(), None, None));
        assert_eq!(open_of(&["a.txt:12:x"]), ("a.txt:12:x".into(), None, None));
    }

    #[test]
    fn huge_line_number_survives_as_u64() {
        // SPEC §5.3：行号 u64。1 TB 文件有 89 亿行，u32 在这里会截断。
        assert_eq!(open_of(&["f:1099511627777"]).1, Some(1_099_511_627_777u64));
    }

    #[test]
    fn spec_options_are_recognized() {
        // R6/R7 的修饰符仍然都在。
        let got = p(&["--readonly", "--no-index", "a.txt"]).unwrap();
        assert!(got.readonly && got.no_index && !got.edit);
        let got = p(&["--edit", "a.txt"]).unwrap();
        assert!(got.edit && !got.readonly);
        let got = p(&["--tier", "plain", "a.txt"]).unwrap();
        assert_eq!(got.tier, Some(projectdocs_text::Tier::Plain));
    }

    #[test]
    fn reading_mode_and_wrap_honour_saved_preferences_and_explicit_overrides() {
        let settings = crate::settings::Settings::parse(
            "reader.default_read_only=true\nwrap=true\n",
        );
        let open = p(&["a.txt"]).unwrap();
        assert!(crate::readonly_from_settings(&open, &settings));
        assert_eq!(crate::wrap_from_sources(&open, None, &settings), crate::app::WrapPref::Auto);
        assert_eq!(crate::wrap_from_sources(&open, Some("false"), &settings), crate::app::WrapPref::Off);

        let edit = p(&["--edit", "a.txt"]).unwrap();
        assert!(!crate::readonly_from_settings(&edit, &settings));
        let forced = p(&["--edit", "--readonly", "a.txt"]).unwrap();
        assert!(crate::readonly_from_settings(&forced, &settings));

        let no_wrap = p(&["--wrap", "a.txt"]).unwrap();
        let no_wrap_settings = crate::settings::Settings::default();
        assert_eq!(crate::wrap_from_sources(&no_wrap, Some("false"), &no_wrap_settings), crate::app::WrapPref::Auto);
        assert_eq!(crate::wrap_from_sources(&no_wrap, None, &no_wrap_settings), crate::app::WrapPref::Auto);
    }

    /// **阶段六批次 1（FR-8.10）**：`--chrome` 的两种写法都必须被接受，且
    /// **有文件**与**无文件**两条构造路径都要把它带出来。
    ///
    /// # 为什么这条测试必须同时覆盖两条路径
    ///
    /// `parse` 里 `ParsedArgs` 有**两处**赋值点（`no_file()` 早返回 与
    /// 有位置参数那条）。我第一次加 `--chrome` 时只补了前者 ——
    /// 于是 `editor --chrome=modern a.txt` 解析成功但 `parsed.chrome` 是 `None`，
    /// 行为**静默退回 `classic`**，没有任何一步报错。这与 `--outline-probe`
    /// 当年那个「探针开了窗口」的 bug 是同一类事故（见那里的注释）。
    #[test]
    fn chrome_is_parsed_in_both_forms_and_on_both_construction_paths() {
        use crate::chrome_mode::ChromeMode;
        // ① 空格式。
        assert_eq!(
            p(&["--chrome", "modern", "a.txt"]).unwrap().chrome,
            Some(ChromeMode::Modern),
            "有文件那条路径必须带上 chrome"
        );
        // ② 等号形式（需求文档从头到尾这么写）。
        assert_eq!(
            p(&["--chrome=modern", "a.txt"]).unwrap().chrome,
            Some(ChromeMode::Modern)
        );
        assert_eq!(
            p(&["--chrome=classic", "a.txt"]).unwrap().chrome,
            Some(ChromeMode::Classic)
        );
        // ③ 没有文件时（`--chrome-probe` 走这条，而探针本身要读它）。
        assert_eq!(
            p(&["--chrome=modern", "--chrome-probe"])
                .unwrap()
                .chrome,
            Some(ChromeMode::Modern),
            "无文件那条路径也必须带上 chrome"
        );
        // ④ 没给 → `None`（由调用方回落到环境变量/缺省）。
        assert_eq!(p(&["a.txt"]).unwrap().chrome, None);
        // ⑤ 写错 → 报错，**不静默回退**。
        assert_eq!(
            p(&["--chrome=modren", "a.txt"]).unwrap_err(),
            ArgError::Unknown("--chrome modren".into())
        );
        assert_eq!(
            p(&["--chrome"]).unwrap_err(),
            ArgError::MissingValue("--chrome")
        );
    }

    /// `--chrome-probe` 的三个输入：缺省、显式、以及越界报错。
    #[test]
    fn chrome_probe_inputs_parse_and_reject_bad_values() {
        let got = p(&["--chrome-probe"]).unwrap();
        assert!(got.chrome_probe);
        assert_eq!(got.client, None, "客户区缺省由探针自己给");
        assert_eq!(got.tabs_probe, None);
        assert_eq!(got.probe_scale, None);

        let got = p(&["--chrome-probe", "--client", "800x600", "--tabs", "20", "--scale", "1.5"])
            .unwrap();
        assert_eq!(got.client, Some((800, 600)));
        assert_eq!(got.tabs_probe, Some(20));
        // 存百分数整数：1.5 → 150（`ParsedArgs` 派生 `Eq`，`f32` 不满足）。
        assert_eq!(got.probe_scale, Some(150));

        // `WxH` 的三种分隔符都认，空格不认（那会变成两个参数）。
        for s in ["800x600", "800X600", "800,600"] {
            assert_eq!(
                p(&["--chrome-probe", "--client", s]).unwrap().client,
                Some((800, 600)),
                "{s}"
            );
        }
        assert!(p(&["--chrome-probe", "--client", "800"]).is_err());
        assert!(p(&["--chrome-probe", "--client", "0x600"]).is_err());
        assert!(p(&["--chrome-probe", "--scale", "99"]).is_err());
    }

    #[test]
    fn wait_is_a_modifier() {
        // R8：`--wait` 不改变动作，只改变「什么时候退出」。
        let got = p(&["--wait", "a.txt"]).unwrap();
        assert!(got.wait);
        assert!(!p(&["a.txt"]).unwrap().wait, "默认不等待");
        assert_eq!(
            got.action,
            Action::Open {
                path: "a.txt".into(),
                line: None,
                col: None
            }
        );
        // 与定位组合也要成立
        let got = p(&["--wait", "a.txt:9:1"]).unwrap();
        assert!(got.wait);
        assert_eq!(start_line(&got), Some(9));
    }

    #[test]
    fn json_is_a_modifier_and_selects_stdout() {
        // R8：`--json` 改变的是「诊断写到哪、什么格式」，不是动作。
        let got = p(&["--json", "a.txt"]).unwrap();
        assert!(got.json);
        assert_eq!(got.report_stream(), ReportStream::StdoutJson);
        assert_eq!(p(&["a.txt"]).unwrap().report_stream(), ReportStream::Stderr);
        // 与 `--startuptime` 可共存：JSON 时两份报告合成一行 JSON 到 stdout。
        let got = p(&["--json", "--startuptime", "a.txt"]).unwrap();
        assert!(got.json && got.startuptime);
        // 显式取值形式
        assert!(p(&["--json=true", "a"]).unwrap().json);
        assert!(!p(&["--json=false", "a"]).unwrap().json);
        // 短路径（--version）也接受 --json
        let got = p(&["--json", "--version"]).unwrap();
        assert!(got.json);
        assert_eq!(got.action, Action::Version);
    }

    #[test]
    fn diff_needs_exactly_two_files() {
        let got = p(&["--diff", "a.txt", "b.txt"]).unwrap();
        assert_eq!(
            got.action,
            Action::Diff {
                a: "a.txt".into(),
                b: "b.txt".into()
            }
        );
        // 只有一个或三个：参数错误（2），不是「未实现」（3）。
        assert_eq!(
            p(&["--diff", "a.txt"]).unwrap_err(),
            ArgError::BadValue("--diff 需要恰好两个文件参数，得到 1 个".into())
        );
        assert!(matches!(
            p(&["--diff", "a", "b", "c"]).unwrap_err(),
            ArgError::BadValue(_)
        ));
        assert!(matches!(p(&["--diff"]).unwrap_err(), ArgError::BadValue(_)));
    }

    #[test]
    fn diff_wins_over_the_positional_path() {
        // `--diff a b` 里 a/b 都是 `--diff` 的操作数，不能被当成「打开 a」。
        let got = p(&["--diff", "a", "b"]).unwrap();
        assert!(matches!(got.action, Action::Diff { .. }));
    }

    #[test]
    fn select_and_pipe_flags_parse_and_validate() {
        // 只输出选区。
        let got = p(&["--select", "2:3", "a.txt"]).unwrap();
        assert_eq!(got.pipe.select, Some((2, 3)));
        assert!(got.pipe.command.is_none());

        // 跑命令，不写回。
        let got = p(&["--pipe-range", "2:3", "--pipe", "cmd /c sort", "a.txt"]).unwrap();
        assert_eq!(got.pipe.span(), Some((2, 3)));
        assert_eq!(got.pipe.command.as_deref(), Some("cmd /c sort"));
        assert!(!got.pipe.in_place);
        assert_eq!(
            got.pipe.argv(),
            Some(vec!["cmd".to_string(), "/c".to_string(), "sort".to_string()])
        );

        // `--pipe-cmd` 参数原样传递（含空格），且优先于 `--pipe` 的切分。
        let got = p(&["--pipe-range", "1:1", "--pipe-cmd", "cmd", "--pipe-cmd", "/c", "a"]).unwrap();
        assert_eq!(
            got.pipe.argv(),
            Some(vec!["cmd".to_string(), "/c".to_string()])
        );

        // 写回。
        let got = p(&["--pipe-range", "1:1", "--pipe", "x", "--in-place", "a"]).unwrap();
        assert!(got.pipe.in_place);

        // 缺选区、两种动作混用、两个命令源同时给、`--in-place` 单独给 —— 都是参数错误。
        for args in [
            vec!["--pipe", "x", "a"],
            vec!["--select", "1:2", "--pipe", "x", "a"],
            vec!["--pipe-range", "1:2", "--pipe", "x", "--pipe-cmd", "y", "a"],
            vec!["--in-place", "a"],
            vec!["--select", "1:2", "--lines", "1:2", "a"],
            vec!["--pipe-range", "1:2", "--pipe", "x", "--diff", "a", "b"],
        ] {
            assert!(
                matches!(p(&args).unwrap_err(), ArgError::BadValue(_)),
                "{args:?} 应当报参数错误"
            );
        }
    }

    #[test]
    fn line_span_flags_parse_and_validate() {
        let got = p(&["--lines", "12:34", "a.txt"]).unwrap();
        assert_eq!(got.lines.read, Some((12, 34)));
        assert!(matches!(got.action, Action::Open { .. }));

        let got = p(&["--replace", "5:7", "--with-text", "x", "a.txt"]).unwrap();
        assert_eq!(got.lines.replace, Some((5, 7)));
        assert_eq!(got.lines.with_text.as_deref(), Some("x"));

        let got = p(&["--replace", "5:5", "--with-file", "new.txt", "a.txt"]).unwrap();
        assert_eq!(got.lines.with_file.as_deref(), Some("new.txt"));

        // 单行是合法区间（a == b）。
        assert_eq!(p(&["--lines", "9:9", "a"]).unwrap().lines.read, Some((9, 9)));

        for bad in ["0:5", "5:4", "a:b", "5", "5:"] {
            assert!(
                matches!(
                    p(&["--lines", bad, "a.txt"]).unwrap_err(),
                    ArgError::BadValue(_)
                ),
                "--lines {bad} 应当报参数错误"
            );
        }
        // 两种动作不能混，缺一半也不行。
        assert!(matches!(
            p(&["--lines", "1:2", "--replace", "1:2", "--with-text", "x", "a"]).unwrap_err(),
            ArgError::BadValue(_)
        ));
        assert!(matches!(
            p(&["--replace", "1:2", "a.txt"]).unwrap_err(),
            ArgError::BadValue(_)
        ));
        assert!(matches!(
            p(&["--replace", "1:2", "--with-text", "x", "--with-file", "f", "a"]).unwrap_err(),
            ArgError::BadValue(_)
        ));
        assert!(matches!(
            p(&["--with-text", "x", "a"]).unwrap_err(),
            ArgError::BadValue(_)
        ));
        assert!(matches!(
            p(&["--lines", "1:2", "--diff", "a", "b"]).unwrap_err(),
            ArgError::BadValue(_)
        ));
    }

    #[test]
    fn preview_replace_flags_parse_and_validate() {
        let got = p(&[
            "--preview-replace",
            "--find",
            "foo",
            "--replace-with",
            "bar",
            "--case-sensitive",
            "--whole-word",
            "--regex",
            "a.txt",
        ])
        .unwrap();
        assert!(got.preview.enabled);
        assert_eq!(got.preview.find.as_deref(), Some("foo"));
        assert_eq!(got.preview.replace_with.as_deref(), Some("bar"));
        assert!(got.preview.case_sensitive && got.preview.whole_word);
        assert!(got.preview.regex, "FR-3.3：--regex 必须落进 PreviewRequest");
        assert!(matches!(got.action, Action::Open { .. }));

        // 空串是合法的替换（= 删除）。
        let got = p(&[
            "--preview-replace",
            "--find",
            "x",
            "--replace-with",
            "",
            "a.txt",
        ])
        .unwrap();
        assert_eq!(got.preview.replace_with.as_deref(), Some(""));

        // 缺文件 / 缺模式 / 缺替换串都是参数错误，不静默地开窗口。
        assert!(matches!(
            p(&["--preview-replace", "--find", "x", "--replace-with", "y"]).unwrap_err(),
            ArgError::BadValue(_)
        ));
        assert!(matches!(
            p(&["--preview-replace", "--replace-with", "y", "a.txt"]).unwrap_err(),
            ArgError::BadValue(_)
        ));
        assert!(matches!(
            p(&["--preview-replace", "--find", "x", "a.txt"]).unwrap_err(),
            ArgError::BadValue(_)
        ));
        // `--find` 不能单独使用；`--preview-replace` 不能与 `--diff` 同时用。
        assert!(matches!(
            p(&["--find", "x", "a.txt"]).unwrap_err(),
            ArgError::BadValue(_)
        ));
        assert!(matches!(
            p(&["--preview-replace", "--diff", "--find", "x", "--replace-with", "y", "a", "b"])
                .unwrap_err(),
            ArgError::BadValue(_)
        ));
    }

    #[test]
    fn double_dash_passes_everything_through() {
        // `-- --version` 里的 `--version` 是文件名，不是选项。
        assert_eq!(
            open_of(&["--", "--version"]),
            ("--version".into(), None, None)
        );
        // 定位仍然生效（`--` 之后的第一个位置参数照样按 文件:行:列 解析）
        assert_eq!(
            open_of(&["--", "a.txt:3:1"]),
            ("a.txt".into(), Some(3), Some(1))
        );
    }

    #[test]
    fn unknown_option_is_an_error() {
        assert_eq!(
            p(&["--nope"]).unwrap_err(),
            ArgError::Unknown("--nope".into())
        );
        assert_eq!(p(&["-x"]).unwrap_err(), ArgError::Unknown("-x".into()));
        // 单独一个 `-` 是位置参数（传统上表示 stdin），不算未知选项。
        assert_eq!(open_of(&["-"]), ("-".into(), None, None));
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
    fn goto_line_overrides_the_path_tail() {
        // 显式开关赢过路径尾巴（`--goto-line` 是截图验收用的强指定）。
        let got = p(&["--goto-line", "500", "a.txt:12:3"]).unwrap();
        assert_eq!(start_line(&got), Some(500));
        assert_eq!(start_column(&got), None, "显式 --goto-line 不沿用路径列");
        let got = p(&["a.txt:12:3"]).unwrap();
        assert_eq!(start_line(&got), Some(12));
        assert_eq!(start_column(&got), Some(3));
        let plain = p(&["a.txt"]).unwrap();
        assert_eq!(start_line(&plain), None);
        assert_eq!(start_column(&plain), None);
    }

    #[test]
    fn encoding_and_eol_flags_parse_and_default_to_nothing() {
        // 1.4：不给就是「不转换」。
        let got = p(&["a.txt"]).unwrap();
        assert!(got.convert.is_none());
        // 只给编码。
        let got = p(&["--save-as", "out.txt", "--encoding", "utf16le", "a.txt"]).unwrap();
        assert_eq!(
            got.convert.encoding,
            Some(projectdocs_text::Encoding::Utf16Le)
        );
        assert_eq!(got.convert.eol, None);
        // 只给换行。
        let got = p(&["--save-as", "out.txt", "--eol", "crlf", "a.txt"]).unwrap();
        assert_eq!(got.convert.encoding, None);
        assert_eq!(got.convert.eol, Some(projectdocs_text::eol::Basic::Crlf));
        // 大小写 / 连字符 / 别名都认。
        for (text, want) in [
            ("UTF-8", projectdocs_text::Encoding::Utf8),
            ("utf8bom", projectdocs_text::Encoding::Utf8Bom),
            ("GBK", projectdocs_text::Encoding::Gb18030),
            ("latin1", projectdocs_text::Encoding::Latin1),
            ("utf-16-le", projectdocs_text::Encoding::Utf16Le),
        ] {
            let got = p(&["--save-as", "o", "--encoding", text, "a"]).unwrap();
            assert_eq!(got.convert.encoding, Some(want), "--encoding {text}");
        }
        // **写错必须报错** —— 静默退回「不转换」会让用户以为换成功了。
        assert!(matches!(
            p(&["--save-as", "o", "--encoding", "utf7", "a"]).unwrap_err(),
            ArgError::BadValue(_)
        ));
        assert!(matches!(
            p(&["--save-as", "o", "--eol", "cr+lf", "a"]).unwrap_err(),
            ArgError::BadValue(_)
        ));
        assert_eq!(
            p(&["--save-as", "o", "--encoding"]).unwrap_err(),
            ArgError::MissingValue("--encoding")
        );
    }

    #[test]
    fn wrap_flags_parse() {
        // 1.1：只有探针（实时编辑器暂不启用换行，见 `wrap_probe` 的字段文档）。
        let got = p(&["a.txt"]).unwrap();
        assert!(!got.wrap_probe);
        assert_eq!(got.wrap_columns, None);
        let got = p(&["--wrap-probe", "--wrap-columns", "100", "a.txt"]).unwrap();
        assert!(got.wrap_probe);
        assert!(!got.wrap, "探针本身不打开编辑器换行");
        assert_eq!(got.wrap_columns, Some(100));
        // **1.1d**：`--wrap` 打开编辑器换行；`--wrap-columns` 隐含启用。
        let got = p(&["--wrap", "a.txt"]).unwrap();
        assert!(got.wrap);
        assert_eq!(got.wrap_columns, None, "缺省列宽 = 窗口正文列数");
        let got = p(&["--wrap-columns", "60", "a.txt"]).unwrap();
        assert!(!got.wrap);
        assert_eq!(got.wrap_columns, Some(60));
        // 非数字列宽是参数错误。
        assert!(matches!(
            p(&["--wrap-probe", "--wrap-columns", "wide", "a"]).unwrap_err(),
            ArgError::BadValue(_)
        ));
    }

    #[test]
    fn extra_files_are_reported_not_silently_dropped() {
        let got = p(&["a.txt", "b.txt"]).unwrap();
        assert_eq!(extra_files(&got), vec!["b.txt".to_string()]);
    }

    #[test]
    fn option_values_never_become_extra_files() {
        for (args, want) in [
            (&["--tier", "full", "a.txt", "b.txt"][..], &["b.txt"][..]),
            (&["a.txt", "--tier", "full", "b.txt"][..], &["b.txt"][..]),
            (&["--chrome", "modern", "a.txt"][..], &[][..]),
            (&["--wrap-columns", "80", "a.txt", "b.txt"][..], &["b.txt"][..]),
            (&["--goto-line", "12", "a.txt", "b.txt"][..], &["b.txt"][..]),
            (&["--save-as", "out.txt", "a.txt", "b.txt"][..], &["b.txt"][..]),
            (&["a.txt", "--", "--literal", "b.txt"][..], &["--literal", "b.txt"][..]),
            (&["--", "-dash"][..], &[][..]),
        ] {
            let parsed = p(args).unwrap();
            assert_eq!(extra_files(&parsed), want, "args={args:?}");
        }
    }

    // ── P6：另存为与关窗 ──────────────────────────────────────────────────

    #[test]
    fn save_as_takes_a_path_and_defaults_to_none() {
        // `--save-as <路径>`：隐藏开关，走与 `Ctrl+Shift+S` 同一条保存路径。
        assert_eq!(p(&["a.txt"]).unwrap().save_as, None, "默认不另存");
        let got = p(&["--save-as", r"F:\out\b.txt", "a.txt"]).unwrap();
        assert_eq!(got.save_as.as_deref(), Some(r"F:\out\b.txt"));
        // 与打开路径共存：`a.txt` 仍然是位置参数。
        assert!(matches!(got.action, Action::Open { .. }));
        // 缺取值是参数错误（2），不是「静默不另存」。
        assert_eq!(
            p(&["--save-as"]).unwrap_err(),
            ArgError::MissingValue("--save-as")
        );
        // 空路径也是参数错误：那会让 `save_as` 写到「当前目录」这个怪东西上。
        assert!(matches!(
            p(&["--save-as", "", "a.txt"]).unwrap_err(),
            ArgError::BadValue(_)
        ));
    }

    #[test]
    fn quit_without_save_is_recognized() {
        // P6：给脚本与基准用的「跳过确认」开关。它**不改变动作**，只在关窗时生效。
        assert!(!p(&["a.txt"]).unwrap().quit_without_save, "默认要问");
        let got = p(&["--quit-without-save", "a.txt"]).unwrap();
        assert!(got.quit_without_save);
        assert!(matches!(got.action, Action::Open { .. }), "它只是修饰符");
        // `--help` / `--version` 与它共存时不报错（修饰符照样被记住）。
        let got = p(&["--quit-without-save", "--help"]).unwrap();
        assert!(got.quit_without_save);
        assert_eq!(got.action, Action::Help);
    }

    #[test]
    fn quit_after_first_message_is_a_separate_switch() {
        // 0.6：T3 基准要「进消息循环再退」，与 `--quit-after-first-frame`（首帧后退）
        // 是**两个不同的退出点**。混成一个会让 T3 悄悄退化成 T1。
        let got = p(&["--quit-after-first-message", "a.txt"]).unwrap();
        assert!(got.quit_after_first_message);
        assert!(
            !got.quit_after_first_frame,
            "只要求进循环后退，不要求首帧后退"
        );

        let got = p(&["--quit-after-first-frame", "a.txt"]).unwrap();
        assert!(got.quit_after_first_frame);
        assert!(
            !got.quit_after_first_message,
            "T1 基准不该意外进消息循环"
        );

        // 两个都给时不报错（main 按「更早的那个退出点」执行）。
        let got = p(&["--quit-after-first-frame", "--quit-after-first-message", "a"]).unwrap();
        assert!(got.quit_after_first_frame && got.quit_after_first_message);

        // 它只是修饰符：不改动作、不进 `--help`（隐藏开关）。
        assert!(matches!(got.action, Action::Open { .. }));
        assert!(!p(&["a.txt"]).unwrap().quit_after_first_message, "默认不早退");
    }

    #[test]
    fn open_sidebar_flag_parses() {
        let got = p(&["--open-sidebar", "a.txt"]).unwrap();
        assert!(got.open_sidebar, "got={got:?}");
    }

    #[test]
    fn p6_options_do_not_disturb_the_existing_ones() {
        // 回归护栏：P6 加的两个开关不能改掉 R8/R7 已经钉住的行为。
        let got = p(&[
            "--json",
            "--wait",
            "--no-index",
            "--readonly",
            "--quit-without-save",
            "a.txt:3:2",
        ])
        .unwrap();
        assert!(got.json && got.wait && got.no_index && got.readonly && got.quit_without_save);
        assert_eq!(start_line(&got), Some(3));
        assert_eq!(got.save_as, None);
    }
}
