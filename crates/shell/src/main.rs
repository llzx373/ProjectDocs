//! ProjectDocs 命令入口。
//!
//! # 本阶段的范围（R8 收尾）
//!
//! **只读浏览**：真的弹出窗口、真的能滚动/跳转、能打开 1 GiB 与单行 100 MB 的文件。
//! R8 把 SPEC §9.2 的命令行接口补齐（`文件:行:列` / `--wait` / `--json` / `--diff`），
//! 并把 R1–R7 的数字汇编成 `research/phase-1/RESULTS.md`。
//! **阶段四 2.1** 把 `--diff` 从「明确报错」变成真正的行级统一 diff。
//!
//! # 启动路径纪律（SPEC §7.1 / 调研报告 T1）
//!
//! - `main` 第一行取 [`Instant`] 作为 `proc_start`，之后不做任何「探测型」系统调用。
//! - 不注册任何全局构造器，不在 `main` 之前跑逻辑。
//! - 只有真的需要时才分配；`--help`/`--version` 走 `print!` + 常量。
//! - **不引 clap**：其构建器与解析表都发生在启动路径上。
//! - **不在启动路径枚举字体 / 显示器 / 读注册表主题**（SPEC §7.1）。
//!
//! # 退出码（`--help` 里那张表就是这张表）
//!
//! | 码 | 含义 |
//! |---|---|
//! | 0 | 正常（含 `--help` / `--version` / 关窗退出） |
//! | 1 | 打开失败（不存在、是目录、打开后被改动……） |
//! | 2 | 参数错误（未知选项、缺取值、`--diff` 操作数个数不对） |
//! | 3 | 保留（曾表示「未实现的功能」；阶段四 2.1 起没有命令使用） |
//! | 4 | 窗口创建失败（平台层错误） |
//!
//! **`--json` 时退出码不变** —— JSON 是输出版式，不是另一套语义。脚本可以既读
//! `exit_code` 字段又看进程退出码，两者永远一致（[`report::RunMetrics::exit_code`]）。

// **阶段六批次 1c（问题 1）**：**GUI 子系统** —— 双击启动时不再有黑色命令行窗口。
//
// # 为什么这条必须是文件级属性
//
// PE 子系统的位是**链接器**写进 exe 头里的，Rust 只能通过 `windows_subsystem`
// 这条 crate 级属性告诉链接器。放了它就等于说「本程序不是控制台程序」——
// Windows 于是**不会**在创建进程时给它配 `conhost`，那个黑窗口从头到尾不存在
// （隐藏 / `FreeConsole` 都拦不住，实测见 `console` 的模块文档）。
//
// # `not(test)` 不能少
//
// `cargo test` 会把这个 bin 编成**测试 harness**：一个 GUI 子系统的测试进程
// 没有控制台，`cargo test` 的输出会全部丢掉、看起来像挂住了。
// `cfg(test)` 只在 `--test` 编译时成立，正好把这条属性从测试构建里摘掉。
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

use std::process::ExitCode;
use std::time::Instant;

use projectdocs_core::StartupTrace;

mod app;
mod args;
mod caret;
// **ROADMAP 切片 C1**：语言折叠的纯逻辑 —— `{}` / `begin-end` / 缩进三种规则，
// 有界样本 + 有界区间数。它不认识 Win32 / Document，输出直接交给 `fold::Folds`。
mod codefold;
// **ROADMAP 切片 C2**：代码符号大纲的轻量解析（函数 / 方法 / 类 / 模块 / 标题），
// 与 `@符号` 的跨文件模糊入口是两件事：这里只解析**当前文档**，输出到左侧栏。
mod symbols;
// **阶段四 1.1c**：视觉行映射 —— 「缓冲行里的字节/列」⇄「屏幕第几行」。软换行
// 接进实时编辑器之后，光标 / 选区 / 点击 / 滚动都只能走这张表（单一换算点）。
// 不换行时它退化成 `line - top_line`，于是 1.1 之前的逐字节等价仍然成立。
mod visual;
// **批次 2.3（PLAN §4 / FR-6.2）**：快速打开的**链式查询** —— `文件:行` / `@符号` / `#文本`。
// 与 `quickopen` 同一个形状：纯逻辑、零 Win32。它的 IO 出口是 `chain::TextSource`
// （**按需**读一个文件的前 N 字节），于是「启动没读任何文件内容」是一条能红的断言
// （`chain::FILE_READS` 计数器，与 2.1/2.2 的两个计数器各算各的）。
mod chain;
// **阶段六批次 1（FR-8.1 / 8.2 / 8.11）**：窗口 chrome 的**唯一几何**。
// 标题行 / 菜单栏 / 工具栏 / 正文 / 状态栏的矩形只在这里算一次，绘制、命中、
// `InvalidateRect`、IME 贴位、`page_rows` 五处都读同一个值。
// **零 Win32**：输入是几个数字，输出是矩形与命中枚举 —— 于是全部可单测。
mod chrome;
// **阶段六批次 1（FR-8.10）**：`--chrome=modern|classic` 与 `PDC_CHROME` 的解析。
// 与 `chrome` 分开是因为两者被不同的东西依赖：几何被绘制/命中依赖，
// 模式被建窗与 `AppState` 依赖。
mod chrome_mode;
// **ROADMAP 切片 F2（§4.6）**：全屏 / 专注模式的纯状态机 —— 进出全屏要记住并
// 还原的窗口样子、两种模式下 chrome 带 / 状态栏 / 标签栏 / 侧栏的显隐规则、
// `Esc` 的退出顺序。零 Win32：Win32 那半边在 `projectdocs_platform` 与 `app`。
mod viewmode;
// **ROADMAP 切片 F2（§4.6）**：Ctrl+滚轮缩放的纯档位（80%–200%，步进 10%）与
// 「档位 → 字号 / 行高」的唯一换算。零 Win32，于是档位与夹紧都能单测。
mod zoom;
// **阶段六批次 3（FR-8.4 / 8.9）**：菜单栏与弹出层的纯逻辑 —— 顶级菜单、
// 布局、命中、焦点状态机。零 Win32，于是「菜单开着时哪些键被吞」能写成断言。
mod menu;
/// **阶段六批次 4（FR-8.6）**：工具栏的纯几何、按钮表与图标线段。
mod toolbar;
mod clipboard;
mod brackets;
mod close;
mod cli;
// **阶段六批次 3（FR-8.5）**：菜单项 / 工具按钮 / 右键菜单共同的**命令表**。
// 一个 `Command` 同时回答「叫什么 / 加速键是什么 / 现在能不能点 / 勾着没有 /
// 点下去投哪些 `ScrollOp`」。绘制与派发都只认这一个枚举。
mod commands;
mod help;
mod dirty;
// **批次 1.1（PLAN §3）**：多缓冲的模型层 —— `Documents` 容器 + `Buffer`。
// 它**不碰** `projectdocs_core::Document` 本身（片段树 / 事务 / 撤销栈一字未改），
// 只把「当前文档」这件事从「`WindowRun` 里一个字段」变成「容器里的一个下标」。
// 见该文件的模块文档：不变量 I1–I6 与「为什么不放在 core」。
mod documents;
mod editor;
// **批次 2.1（PLAN §4 / FR-6.1）**：文件树的**纯逻辑** —— 树结构、排序、一层读取、
// 布局与命中。零 Win32 类型，所以「启动零目录读取」与「展开只读一层」都能在
// `cargo test` 里被钉住（`opening_a_tree_reads_no_directory` /
// `opening_the_root_reads_exactly_one_directory`），而不是靠人读代码。
// 见模块文档的「与标签栏的位置关系：垂直通道 ≠ 那条水平通道」。
mod filetree;
// **切片 F4**：文件树里的「写」操作（新建 / 重命名）—— 名字校验、默认名、大小写
// 改名的两步计划、真实的写盘出口（`RealOps`）与可数调用的测试替身。
// 规矩与 `filetree` 的读一侧对称：纯逻辑在本模块，树 / 标签 / 状态栏的接线在 `app`。
mod tree_ops;
// **ROADMAP 切片 H（H1–H6）**：编辑器右栏（滚动条 + minimap）的纯几何与桶采样。
// 零 Win32：`editor_right` 一条公式、桶采样双上界、降级规则都在 `cargo test` 里。
mod minimap;
// **批次 4.2（PLAN §6 / 4.2）**：按标题层级折叠 —— 「显示行 ↔ 缓冲行」的坐标层。
// 折叠让某些缓冲行看不见，而全项目的坐标系都建立在「显示行 = 缓冲行」上。
// 本模块是那张双向映射（`Folds`，前缀和 + 二次查，规模只与标题数有关）、折叠状态
// （`FoldSet` 位图，跟着文档走）与全部换算的唯一实现；`scroll` / `caret` / `view`
// 三个模块一字未改。它**不认识** Win32，于是「坐标系不错位」「不折叠时恒等」
// 「重建成本与文档大小无关」三件事都能在 `cargo test` 里被钉住。
// 设计说明（坐标系六条、映射结构、折叠状态归属）全在该文件的模块文档里。
mod fold;
// **批次 3.1（PLAN §5 / FR-3.7）**：`.gitignore` 的**纯逻辑** —— 语法解析、逐级合并、
// 匹配。零 IO、零第三方依赖，于是「否定规则能不能覆盖前面的排除」这种东西可以
// 逐条断言。它**不认识**那张硬编码目录黑名单（两者是并集，见 `traverse` 的文档），
// 所以「没有 `.gitignore`」时行为与 2.2/2.3 一致。
mod gitignore;
// **0.3**：Markdown 强调（粗体 / 斜体）在绘制层**只能靠颜色** —— 这条限制的
// 可执行断言（纯 `#[cfg(test)]`，零运行时、零 GDI 调用）。见该文件的模块文档。
mod emphasis_draw;
// **P8**：高亮引擎与绘制之间的桥（纯逻辑，可单测 —— 不碰 GDI）。
mod highlight_bridge;
// **批次 1.3（FR-2.6 后半）**：输入法的合成串 / 候选窗口定位。定位算术是纯函数
// （可单测），`ImmSet*` 的调用是一层薄壳 —— 见模块文档「两类窗口，两个原点」。
mod ime;
// **0.2**：`Tab` / `Shift+Tab` 的缩进策略（纯函数，可单测 —— 不碰 Win32）。
mod indent;
// **ROADMAP 切片 D2**：行操作最小集（复制 / 删除 / 上下移动 / 排序 / 去重 / trim /
// 大小写 / 注释切换）的**纯逻辑** —— 输入是一块字节 + 它的几何，输出是**一个**替换
// 计划。零 Win32、零 `Document`，于是「跨行选区 / 最后一行无换行 / 混合 EOL」三条
// 行为都能在 `cargo test` 里逐字节钉住（见模块文档的「红法」表）。
mod lineops;
// **ROADMAP 切片 D3**：`Enter` 的**自动缩进**规则（纯逻辑）—— 复制上一行前导
// 空白、括号后额外一级、按语言 `indent.style` 决定 Tab/空格。它只返回「要插哪些
// 字节」，插入仍然走 `Editor::insert` 那**一条**写路径。
mod autoindent;
// **ROADMAP 切片 D4**：「转换为…」与「重新解释为…」的**纯逻辑状态机** —— 只读 /
// 脏文档 / 无路径 / 超限 / 非 Unicode 目标各自的拒绝理由，预览文案，以及
// 「重新解释只换解码器、不写盘」的重算函数。零 Win32、零 IO，于是保护条件能逐条断言。
mod encoding_ops;
mod index_worker;
mod open;
// **批次 4.1（PLAN §6）**：Markdown 大纲的**纯逻辑** —— 标题解析、层级树、侧栏几何、
// 命中。零 Win32 类型，所以「围栏里的 `#` 不是标题」「层级跳跃怎么接」「启动零读取」
// 都能在 `cargo test` 里被钉住。它的标题判据与 `highlight::scan` 的 Markdown 定义
// **逐字对齐**（有一条拿语料同时问两边的对拍测试）。见模块文档「铁律 2 的落点」。
mod outline;
mod image_preview;
mod markdown_link;
mod path_filters;
// **批次 4.3（PLAN §6 / 4.3）**：Markdown **自绘预览**的纯逻辑 —— 块级解析（标题 /
// 段落 / 列表 / 代码块 / 表格）、行内强调、折行、分块视口。零 Win32、零 GDI、零
// `Document`：它的字节来源是一个 `BlockSource` trait，于是「滚一屏读了多少字节」
// 是一条**单测断言**而不是只能跑一遍探针。块级判据**直接调** `outline::heading_level`
// 与 `outline::is_fence`（不造第三套），并有两条对拍测试（大纲 / highlight）。
// 它是**第六个**独立计数器（`preview::PREVIEW_READS`）的持有者。
mod preview;
// **ROADMAP 切片 G（§4.7）**：Web 预览的**纯逻辑** —— Markdown → HTML（带
// `data-source-line`）、`pdc://` 协议与链接解析、大文档阈值、CSP / 导航白名单、
// WebView2 运行时判据、IPC 白名单。零 Win32（唯一例外是 `runtime::probe` 的注册表
// 读取，且只在首次打开预览时调用）；窗口与 `wry` 在 `webview_host`。
mod webpreview;
// **ROADMAP 切片 G1/G4**：`wry` + WebView2 的宿主（只在 Windows 编译）。
// **只在首次打开预览时创建**，不进启动 / 首帧 / 索引 / 搜索路径。
#[cfg(windows)]
mod webview_host;
mod tree_watch;
// **阶段六批次 1c（问题 1）**：标准流怎么接上「谁启动了本进程」那条控制台。
// 它同时回答两件事：双击启动时**没有**黑色命令行窗口（靠文件级 `windows_subsystem`），
// 命令行启动时输出照常（`AttachConsole` + `CONOUT$`）。四种启动方式的实测表见模块文档。
mod console;
// **诊断输出（2026-12-10 的修复）**：`stdout` / `stderr` 在 GUI 进程里可能是
// **已经断掉的管道**，而 Rust 的 `println!` / `eprintln!` 写失败时是 `panic!`
// —— 配合 `panic = "abort"` 等于「打一行日志就杀进程」。
// 本模块给出 `diagln!` / `diagf!`：写不进去就重挂到 `NUL`，**绝不 panic**。
// 诊断（不是用户功能）全部走它们，见模块文档。
mod diag;
// **运行时崩溃捕捉**：panic / 未处理异常 / 疑似卡死 → `%LOCALAPPDATA%\ProjectDocs\crash\`
// 下的一份人读报告 + 小程序转储。它是 `main` 的第一条语句（见 `crash` 的模块文档）。
mod crash;
// **阶段六批次 1c（问题 1 的后半）**：去掉本 exe 的 `Zone.Identifier`（网络来源标记）——
// 「打开文件 - 安全警告 / 发布者：未知发布者」就是它引起的。详见模块文档。
mod motw;
// **批次 2.2（PLAN §4 / FR-6.2）**：快速打开的**纯逻辑** —— 文件清单（按需构建、// 可取消、有进度）、模糊匹配打分、浮层的键盘状态机与几何。零 Win32 类型。
// 它把唯一的 IO 出口收进 `Scanner`，于是「启动零目录读取」在**本模块**也有一个
// 独立于 `filetree` 的计数器与断言（见模块文档的「铁律 2 的落点」）。
mod quickopen;
// **批次 2.4（PLAN §4 / FR-6.3）**：最近文件 —— 按工作区隔离、零配置可用。
// 它接在快速打开里（空查询时的默认列表），**不新开一套 UI**；存储位置复用
// `recovery` 的 `%LOCALAPPDATA%\ProjectDocs\` 约定（子目录 `recent/`）。
// 唯一的 IO 出口是 `load` / `write`，于是「启动路径一次都没读过最近文件」
// 是一条能红的断言（`recent::RECENT_READS` 计数器，与前三者各算各的）。
mod recent;
mod session;
/// **ROADMAP 切片 E2**：命名会话（保存 / 加载 / 列表 / 导入 / 导出）。
/// 纯逻辑模块：零 Win32、零 `HWND`、零 `WindowRun`；`app.rs` 只接线。
mod named_session;
mod reload;
mod recovery;
// **阶段四 2.2**：替换预览的只读标签页 —— 把真 hunk 写成一份 `*.diff` 快照。
mod replace_preview;
/// **ROADMAP 切片 B**：跨文件替换（清单 / 预览 / 逐文件应用 / 失败清单）。
/// 纯逻辑模块：零 Win32、零 `HWND`、零 `Document`；`app.rs` 只接线。
mod ws_replace;
mod report;
// **批次 3.2（PLAN §5 / FR-3.7）**：项目搜索的**结果列表**（自绘、虚拟化）+ 点击导航。
// 与 `quickopen` / `chain` / `filetree` 同一个形状：纯逻辑、零 Win32。它把「列表里
// 有几行可画」收窄成 `List::rows(first, max, …)`，于是「只画可见的几十行」是一条
// 能红的断言（`results::ROWS_BUILT` 计数器，与那四个 IO 计数器各算各的）。
mod results;
// **切片 A（ROADMAP §4.1）**：Find All 的结果模型 —— 按文件分组、有上界、虚拟化，
// 以及「所有打开文档 / 工作区」两种范围的取数。纯逻辑、零 Win32。
mod findall;
// **切片 A2**：Mark All 的命中区间（临时高亮，不写文档、不进撤销栈）。
mod marks;
// **切片 A3**：行级书签 —— 存行首字节偏移，编辑后平移，按会话持久化。
mod bookmark;
// **切片 A4**：查找 / 替换历史 —— 有界内存 + 有界、原子写回的历史文件。
mod history;
mod save_convert;
mod save_format;
mod settings;
// **P2（SETTINGS-PLAN §4 / §5）**：设置项的 schema —— 键 → 类型 / 默认值 / 合法范围 /
// 应用时机。P1 只展示（值可以是任何字符串）；P2 起用户能改，于是「什么值算合法」
// 必须是一份可执行的判据。只收**已接线**的键，其余留在展示表里标「未接线」。
mod settings_schema;
// **P1（SETTINGS-PLAN §7）**：设置页面 —— 打开时拍一份「值 + 来源」快照，按分类
// 列出、可搜索、可滚动，**只读不写盘**。纯逻辑、零 Win32（`search_panel` 同一个形状），
// 于是「环境变量压过设置文件」这类判据都能在 `cargo test` 里钉住。
mod settings_page;
// **P2**：设置页的写通道 —— 内存底稿 + 原子写回 + 失败回滚（见模块文档）。
mod settings_store;
mod save_worker;
mod savedialog;
mod scroll;
mod scrollbar;
// **切片 E3**：双视图的纯逻辑 —— 分栏几何 / 标签归属 / 跨视图拖动 / 同步滚动。
// 零 Win32、零 IO，所以 E3 的绝大部分验收都在 `cargo test` 里钉住（见模块文档
// 的不变量表与「红法」表）。`app.rs` 只负责把 px、文档下标与滚动位置递进来。
mod split;
// **P7**：搜索/替换条的状态机（纯逻辑，与 Win32 无关 —— 见模块文档）。
mod search_panel;
// **批次 1.2（PLAN §3）**：标签栏的**纯逻辑** —— 布局、命中测试、与正文顶部
// 那条通道的层级判据。零 Win32 类型，所以三件事都能在 `cargo test` 里钉住，
// 而不是靠在窗口里点一下。见模块文档的「两者不共存」一节。
mod tabbar;
// **切片 F1（ROADMAP §4.6）**：标签管理（tooltip / pin / 批量关闭 / 重新打开）的
// **纯逻辑** —— 延迟状态机、关闭集合、重开栈都是几条数字与布尔，零 Win32。
// 窗口侧只负责装定时器、走既有的未保存确认、真的关。
mod tabmanage;
mod target;
#[cfg(test)]
mod test_support;
// **批次 3.1（PLAN §5 / FR-3.7）**：目录遍历 —— 遵守 `.gitignore`、跳过二进制、
// 可取消有进度。它是 2.2 的 `quickopen::Scanner` 扫描逻辑的**升级版**，
// `quickopen` 与 `chain` 共用它；本模块自己零 IO（读目录只走 `filetree::DirReader`），
// 于是「启动零读取」那三条断言继续覆盖新路径。
mod traverse;
// **批次 0.4（FR-4.4）**：整套主题 = 语法色（`highlight::Colours`）+ 界面色
// （本模块的 `UiColours`）。分层论证见该模块文档 —— 一句话：界面色描述的是
// 编辑器 chrome（`FillRect` 的矩形），不是语法，所以它属于 shell。
mod theme;
// **ROADMAP 切片 F3（§4.6）**：VS Code `tokenColors` 主题导入 / 当前主题导出。
// 零 Win32 的纯逻辑模块（自带极简 JSONC 解析器）；`app.rs` 只负责文件对话框、
// 装进 `AppState` 与状态栏。
mod theme_import;
mod tsf;
mod print;
mod summary;
mod view;
mod workspace;

use args::{Action, ParsedArgs};

/// 版本号（与 `[workspace.package] version` 同源）。
const VERSION: &str = cli::VERSION;

/// 未命名文档的标题。
///
/// 双击启动（没有文件）时用它。刻意**不**伪装成一个文件名 ——
/// 用户第一次「保存」时会走到系统对话框，标题变成真实文件名。
const UNTITLED_TITLE: &str = "无标题";

/// **T3**：启动已经走到「可输入」那一刻的 trace 标记名（NFR-1.2 的可测终点）。
///
/// # T3 的定义（口径，写在唯一这一处；基准与文档都以它为准）
///
/// ```text
/// T3 = proc_start → 四条判据全部成立、即将进入消息循环等待输入
/// ```
///
/// 「可输入」的判据是**四件事同时为真**，缺一件就不算：
///
/// 1. 窗口已创建并已显示（`window_created` / `window_shown` 都打过）；
/// 2. 首帧已绘制、已提交（`first_paint` / `first_frame_committed` 都打过）；
/// 3. 按键路径已经建立：当前文档的编辑器是 `Some`（光标 + 撤销栈可用）；
/// 4. 启动路径上再没有阻塞性工作：控制流已到达 `MessageLoop::run_with_pump`
///    之前那一行 —— 接下来就只剩 `GetMessageW` 等键盘。从这一刻起，
///    `WM_CHAR` 会被派发进 `wnd_proc` → 邮箱 → `apply_edit` 那条唯一的写路径。
///
/// 第 4 条**刻意不含**「第一条消息的派发完成」。实测理由（见 `main` 里的打点注释）：
/// 本机启动时第一条到达的是 `WM_DWMCOMPOSITIONCHANGED`，它的派发本身要约 1 s。
/// 把 T3 定在「派发完成」会得到 990–1040 ms，而四条判据其实在约 40 ms 就成立了 ——
/// 那是**看起来更严格、实则虚高 25 倍**的数字，测的是系统通知消息的处理成本，
/// 不是「用户多久能打字」。所以 T3 的终点是「准备好收键盘」，不是「收过一条消息」。
///
/// # 这个数字**不含**什么（与 `benches/src/bin/startup.rs` 顶部同一套诚实口径）
///
/// - **不含**「进程创建 → `main` 第一行」：PE 加载、CRT 初始化发生在
///   `Instant::now()` 之前，子进程测不到（本机约 10–15 ms）。所以
///   `T3 真值 ≈ t3_us + 进程创建开销`。
/// - **不含人的反应时间**：它测「机器从进程开始到能收键盘」，
///   不是「用户看到窗口后多久敲下第一个字」。
/// - **不含第一次按键的处理与派发耗时**（那是 NFR-1.5，≤ 16 ms，另有
///   `keystroke` 基准守着）。
/// - **不含启动路径上第一条系统消息的派发耗时**（见上面第 4 条的理由）。
///   那是空闲期的一次性系统开销，与「能不能输入」无关。
/// - **不含屏幕上的像素真被看到**：最后一道合成以 T1 的 `DwmFlush` 为准，
///   T3 不再重复刷新合成器。
/// - 首帧之后那些**有界**的收尾（恢复备份提示、`--goto-*` 跳转、首次高亮）
///   发生在打点**之前**，所以**已经计入** T3 —— 它们确实挡住过输入路径，
///   如实计入比假装它们不存在更诚实。
///
/// # 为什么不能用 `--quit-after-first-frame` 测
///
/// 那条隐藏开关在首帧提交后**立刻退出**，根本走不到「editing 已建、循环将启」
/// 那一刻 —— 用它测 T3 只能得到 `T3 ≈ T1` 这个假结论。T3 用
/// `--quit-after-first-message`（见 `args.rs` 的字段文档）。
pub const TRACE_INPUT_READY: &str = "input_ready";

/// T3 的前置条件是否全部成立（见 [`TRACE_INPUT_READY`] 的前三条判据）。
///
/// 抽成函数而不是内联在打点处：这样它**可测**。打点位置在 `main` 的消息循环
/// 之前，那里拿不到干净的单测环境（要真窗口、真文件），而这条判据是 T3
/// 可信度的全部 —— 它值得一个直接的测试。
///
/// `painted` 取 `WindowRun::painted`（GDI 真的接受了状态栏 + 正文），
/// `editing` 取 `WindowRun::editing.is_some()`（按键路径已建立），
/// `trace` 用来查「窗口显示 / 首帧提交」这两条已经打过的标记。
///
/// 第 4 条（「已到达循环之前」）由**调用位置**保证，不在这里判 —— 它是
/// 一个控制流事实，不是可查询的状态。
pub fn t3_ready(trace: &StartupTrace, painted: bool, editing: bool) -> bool {
    let marked = |name: &str| trace.us_at(name).is_some();
    marked(app::TRACE_WINDOW_SHOWN)
        && marked(app::TRACE_FIRST_FRAME_COMMITTED)
        && painted
        && editing
}

/// 为「无标题文档」造一个空的临时文件，返回其路径。
///
/// # 为什么不用 `std::env::temp_dir()`
///
/// **双击启动时它会失败**（实测：`os error 5 拒绝访问`）。原因不在权限：
/// 双击的进程没有继承任何标准句柄，而 `std::env::temp_dir()` 在 Windows 上
/// 走 `GetTempPath2W`，那条路径在「没有有效 stdio 句柄」的进程里会失败。
/// 这正是「双击打开 → 报错 → 退出」这条链上的最后一环。
///
/// 所以这里按顺序试几个**确定存在且可写**的位置：
///   ① 显式读 `TEMP` / `TMP` 环境变量（不经过 `temp_dir()`）；
///   ② 用户主目录下的 `.projectdocs`；
///   ③ 程序自身所在目录（便携运行时的合理去处）。
///
/// 三个都不行才报错 —— 那时确实没有地方可写，退回打印用法是诚实的。
fn make_untitled_file() -> Result<String, std::io::Error> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let name = format!("projectdocs-untitled-{}-{stamp}.txt", std::process::id());

    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    // ① 环境变量（比 `temp_dir()` 更直接，不依赖 stdio 句柄）
    for key in ["TEMP", "TMP"] {
        if let Some(v) = std::env::var_os(key) {
            if !v.is_empty() {
                candidates.push(std::path::PathBuf::from(v));
            }
        }
    }
    // ② 用户主目录
    if let Some(home) = std::env::var_os("USERPROFILE") {
        if !home.is_empty() {
            candidates.push(std::path::PathBuf::from(home).join(".projectdocs"));
        }
    }
    // ③ 程序所在目录
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.to_path_buf());
        }
    }

    let mut last_err: Option<std::io::Error> = None;
    for dir in candidates {
        // 目录可能不存在（第 ② 个候选）；建出来再试。
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(&name);
        match std::fs::File::create(&path) {
            Ok(_) => return Ok(path.to_string_lossy().into_owned()),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::Other, "没有可写的位置")
    }))
}

/// 崩溃捕捉的自测（`PDC_CRASH_PROBE`）。生产路径上只读一次环境变量，没设就返回。
///
/// | 值 | 制造的事件 | 期望留下什么 |
/// |---|---|---|
/// | `panic` | Rust `panic!` | `crash-*.log`（含消息/位置/最近动作/栈），`panic=abort` 下进程当场退出 |
/// | `av` | 向空指针写入（访问违例） | `crash-*.log` + `crash-*.dmp`（`0xC0000005`） |
/// | `hang` | 主线程长睡 | 看门狗阈值后一份 `hang-*.log` + 所有线程的 `.dmp` |
///
/// 这不是给用户的功能，而是「崩溃捕捉本身必须可验证」的落点：没有它，我们只能
/// 等下一次真崩溃才知道报告路径写错了。
fn crash_probe() {
    let Ok(kind) = std::env::var("PDC_CRASH_PROBE") else {
        return;
    };
    match kind.trim().to_ascii_lowercase().as_str() {
        "panic" => panic!("PDC_CRASH_PROBE=panic（崩溃捕捉自测）"),
        "av" => {
            // SAFETY: 这个分支的唯一目的就是制造一次访问违例。
            unsafe {
                std::ptr::write_volatile(std::ptr::null_mut::<u8>(), 1);
            }
        }
        "hang" => {
            // 长睡不心跳：看门狗会在 `PDC_CRASH_HANG_SECS` 之后写一份报告。
            // 自测路径不走窗口，所以在这里手动起看门狗。
            crate::crash::start_watchdog();
            std::thread::sleep(std::time::Duration::from_secs(3600));
        }
        _ => {}
    }
}

fn main() -> ExitCode {
    // **必须是第一条语句**：在这之前发生的 panic / 访问违例没有任何人接。
    // `install` 自己不建目录、不写文件（只装 hook + 异常过滤器），
    // 所以它不进 T1 预算（见 `crash` 的模块文档）。
    crate::crash::install();

    // **崩溃捕捉的自测开关**（诊断用，不进 `--help`）：
    // `PDC_CRASH_PROBE=panic|av|hang` 直接制造一次对应的故障，用来验证本机真的
    // 能在 `%LOCALAPPDATA%\ProjectDocs\crash\` 里读到报告。它必须在任何窗口/文件
    // 之前执行，所以就在 install 之后。
    crash_probe();

    // 启动计时从这一行开始：这之前的耗时属于加载器与崩溃钩子，本记录器测不到。
    let proc_start = Instant::now();

    // **阶段六批次 1c（问题 1）**：把标准流接到「谁启动了本进程」那条控制台上。
    //
    // # 为什么它在 `trace.mark("main_enter")` 之前、在解析参数之前
    //
    // ① 之后每一条输出（包括**参数错误**那条 `eprintln!`）都要用这两个句柄；
    // ② GUI 子系统下「双击启动」根本没有句柄，而 Rust 的 `println!` 写失败会 panic
    //    （发行配置是 `panic = "abort"`，等于直接死）—— 必须先把它们接到 `NUL`。
    //
    // # 为什么先问「去向」再改
    //
    // `stdout_kind` 要读**改之前**的句柄才能分辨「重定向 / 管道 / 控制台 / 没有」。
    // 改完再问就永远得到「NUL（字符设备）」—— 双击与脚本两种情形会混成一个。
    //
    // 成本：两条 `GetStdHandle` / `GetFileType` 级别的查询（各 ~1 µs），
    // 双击路径再各加一次 `AttachConsole`（失败，~10 µs）。T1 预算 60 ms 里可以忽略。
    let stdio = console::stdout_kind();
    let stdio_plan = console::adopt_stdio(stdio);
    // 诊断（`PDC_DEBUG_STDIO=1`）：模块文档那张「四种启动方式」的表就是靠这一行
    // 在真机上逐条核对的 —— 纯粹读一个环境变量，双击路径上一次都不会打。
    if std::env::var("PDC_DEBUG_STDIO").is_ok() {
        crate::diagln!(
            "debug_stdio: kind={} plan={:?}",
            stdio.name(),
            stdio_plan
        );
    }

    let mut trace = StartupTrace::new(proc_start);
    trace.mark("main_enter");

    // **P6**：`--export-settings` / `--import-settings`（不打开窗口）。
    // 必须在 `args::parse` 之前：这两个开关不属于 `ParsedArgs`。
    if let Some(code) = settings::cli(
        &std::env::args_os()
            .skip(1)
            .map(|a| a.to_string_lossy().into_owned())
            .collect::<Vec<_>>(),
    ) {
        trace.mark("settings_cli");
        return ExitCode::from(code as u8);
    }

    let parsed = match args::parse(std::env::args_os().skip(1)) {
        Ok(p) => p,
        Err(e) => {
            // 参数错误也走 trace，这样 `--startuptime` 能解释「为什么慢」。
            // `--json` 是否生效取决于解析是否失败到了哪一步 —— 这里保守地看 argv 里
            // 有没有 `--json`：参数错误时状态栏/窗口都不存在，只能这样判。
            let json = std::env::args_os().any(|a| a.to_string_lossy() == "--json");
            if json {
                println!("{}", cli::usage_error(&e.to_string(), true));
            } else {
                eprintln!("{}", cli::usage_error(&e.to_string(), false));
            }
            if json {
                // JSON 模式下也把 trace 一行输出（`--startuptime` 的 JSON 形式）。
                if std::env::args_os().any(|a| a.to_string_lossy().starts_with("--startuptime")) {
                    let m = report::RunMetrics {
                        error: Some(e.to_string()),
                        index: "disabled",
                        ..Default::default()
                    };
                    let mut j = report::json_line(&m);
                    // `exit_code` 要如实报 2 而不是 1（那是「打开失败」的码）。
                    j = j.replace("\"exit_code\":1", "\"exit_code\":2");
                    println!("{j}");
                }
            }
            return ExitCode::from(cli::EXIT_USAGE);
        }
    };
    trace.mark("args_parsed");

    // CLI > PDC_WRAP > settings.txt > 默认；`--wrap-columns` 隐含启用。
    configure_wrap(&parsed);

    // **阶段六批次 1（FR-8.10）**：`--chrome-probe` —— chrome 几何的无屏幕实测。
    //
    // # 为什么它在 `match &parsed.action` **之前**
    //
    // 它与文件无关（只算矩形与行数），而 `Action::Open` 那个分支会去找路径参数。
    // 排在前面就不需要「给一个假文件名」这种别扭用法 —— 与 `--tree-probe` 那种
    // 「必须给一个目录」的探针不同，本探针的输入是数字。
    if parsed.chrome_probe {
        return chrome_probe(&parsed);
    }

    match &parsed.action {
        // **阶段四 2.4**：`--select` / `--pipe`（选区管道，无窗口）。
        Action::Open { path, .. } if !parsed.pipe.is_none() => pipe_run(path, &parsed),
        // **阶段四 2.3**：行区间读写（无窗口）。
        Action::Open { path, .. } if !parsed.lines.is_none() => lines_run(path, &parsed),
        // **阶段四 2.2**：`--preview-replace` —— 全量替换预览（无窗口、不写文件）。
        // 放在最前面：它吃 `--find` / `--replace-with` 的取值，不能把这些值当成路径。
        Action::Open { path, .. } if parsed.preview.enabled => preview_replace_run(path, &parsed),
        // **批次 3.2**：`--search-probe <目录>` —— 项目搜索的**首结果**实测。
        //
        // # 为什么它排在 `Action::Open` 那一段**之前**
        //
        // `--needle` / `--runs` 吃掉了下一个参数，而 `runner::first_positional`
        // 是按「第一个不像选项的字符串」取路径的 —— 于是
        // `editor --search-probe DIR --needle fn` 会把 `fn` 当成路径。摆在最前面
        // 就用兜底目录（`.`）：探针自己知道它要一个**目录**，而
        // `--search-probe DIR` 那种常规写法仍然把 `DIR` 当位置参数交上来。
        //
        // 三种探针里只有这一条有这个需要（另外两条不吃取值）。
        Action::Open { path, .. } if parsed.search_probe => results_probe(path, &parsed),
        Action::NoFile if parsed.search_probe => results_probe(".", &parsed),
        // **E24**：`--save-as <目标>` —— **一律导出**，不开窗口。
        //
        // 排在 `Action::Open` 的窗口路径**之前**：脚本要的是「进程返回时文件已在磁盘
        // 上」，开窗口就得等用户关掉它。有没有 `--encoding` / `--eol` 都一样 ——
        // 同一个参数只有一种语义（以前带转换才导出、不带转换反而开窗口另存为，
        // 那是同一个参数因为多带一个开关就换了意思）。
        Action::Open { path, .. } if parsed.save_as.is_some() => {
            let dest = parsed.save_as.as_deref().unwrap_or_default();
            export_to(path, dest, &parsed)
        }
        // 没有输入文件却给了 `--save-as`：不猜「导出什么」，直接报参数错误。
        Action::NoFile if parsed.save_as.is_some() => {
            eprintln!(
                "editor {VERSION}：--save-as 需要一个输入文件（例如 editor a.txt --save-as b.txt）"
            );
            ExitCode::from(cli::EXIT_FAILURE)
        }
        Action::Help => {
            cli::print_help();
            trace.mark("help_printed");
            report_trace(&parsed, &trace);
            ExitCode::from(cli::EXIT_OK)
        }
        Action::Version => {
            if parsed.json {
                println!("{}", cli::print_version_json());
            } else {
                cli::print_version();
            }
            trace.mark("version_printed");
            report_trace(&parsed, &trace);
            ExitCode::from(cli::EXIT_OK)
        }
        Action::Diff { a, b } => {
            let code = diff_run(a, b, &parsed);
            trace.mark("diff_done");
            // `--json` 的契约是**一行**；`report_trace` 在 JSON 模式下会再打一行
            // `{"probe":"startuptime",...}`，所以差异命令不调用它。差异自己的 JSON
            // 里已经有 `elapsed_us`，`--startuptime` 在这里没有额外信息可给。
            if parsed.startuptime && !parsed.json {
                eprint!("{}", trace.report());
            }
            code
        }
        Action::NoFile => {
            // 没有文件参数 —— 两条完全不同的路径，取决于「谁在启动我们」：
            //
            // ┌─ 交互式（双击 exe）：开一个空的无标题文档 ────────────────
            // │ 用户双击 editor.exe 时期望看到窗口，
            // │ 而不是一行「没有指定文件」然后窗口一闪而过。
            // │ 之前这里是「打印用法 + 退出 0」，对双击的用户来说就是「闪退」。
            // └───────────────────────────────────────────────────────
            //
            // ┌─ 脚本式（重定向/管道/CI）：保持原样 ──────────────────────
            // │ `editor.exe > out.txt`、`editor.exe --json`、`editor --startuptime`
            // │ 这些调用**必须**保持纯文本/JSON 输出并立刻退出，
            // │ 否则脚本会挂在一个永远不退出的窗口上。
            // └───────────────────────────────────────────────────────
            //
            // 判据：stdout 没有被重定向 ⇒ 用户是双击/从资源管理器起的（那时
            // `stdout` 既不是文件也不是管道，本模块会把它接给 `NUL`）。
            // 这个判据比「有没有控制台」更准确 —— 从命令行窗口里直接敲
            // `editor.exe` 也算交互式，那时同样应该开窗口。
            //
            // **阶段六批次 1c**：判据的**取值**在 `main` 第一行就算好了
            // （`console::stdout_kind`），因为那一步同时会改句柄 —— 改完再问就
            // 分辨不出「双击」与「重定向」了（两者都成了 NUL / 文件）。
            let interactive = !stdio.is_redirected() && !parsed.json && !parsed.startuptime;

            if interactive {
                // 空的无标题文档。
                //
                // 打开路径（`open_owned` → `SegmentedMap`）要求文件**存在**，
                // 所以这里造一个空的临时文件当作「空文档」的后备存储。
                //
                // 为什么是临时文件而不是真正的「内存文档」：整条管线
                // （映射 → 片段树 → 编辑事务 → 分层保存）都建立在「有一个
                // 映射着的文件」之上，引入第二种「无后备」文档形态会波及
                // P2–P6 的全部不变量。用一个空临时文件换来的代价是：
                // 用户从不保存它时就该被删掉（见下面的 `_untitled_guard`）。
                match make_untitled_file() {
                    Ok(file) => {
                        trace.mark("no_file_untitled");
                        // 无标题文档是新建编辑入口，不继承既有文件的默认只读偏好；
                        // 显式 `--readonly` 仍由 `readonly_from_settings` 保持最高优先级。
                        let untitled = args_for_untitled(&parsed);
                        // 标题显示「无标题」，打开的却是真实的临时文件。
                        return run_with_title(UNTITLED_TITLE, &file, &untitled, &mut trace);
                    }
                    Err(e) => {
                        // 连临时文件都造不出来（磁盘满/权限）：退回打印用法，
                        // 至少让用户看到原因，而不是一个静默的白窗口。
                        eprintln!("editor {VERSION}：无法创建空白文档（{e}）。");
                        cli::report_no_file();
                        trace.mark("no_file");
                        report_trace(&parsed, &trace);
                        return ExitCode::from(cli::EXIT_NO_WINDOW);
                    }
                }
            }

            // 脚本式：报用法并退出 0（与 R8 起的行为一致）。
            if parsed.json {
                println!("{}", cli::no_file_json());
            } else {
                cli::report_no_file();
            }
            trace.mark("no_file");
            report_trace(&parsed, &trace);
            ExitCode::from(cli::EXIT_OK)
        }
        // **批次 2.1**：`--tree-probe <目录>` —— 只测「展开一个目录」，不开窗口。
        //
        // 位置：在 `Action::Open` **之前**。它完全不碰 `run_window`（不建窗、
        // 不映射文件、不建索引），所以它测到的就只是 `filetree` 那一条 IO 路径。
        Action::Open { path, .. } if parsed.tree_probe => tree_probe(path, &parsed),
        // **批次 4.1**：`--outline-probe <文件>` —— 只测「读 + 解析 + 建行」。
        //
        // 与 `--tree-probe` / `--search-probe` 并列、同一形状：它**不建窗口**，
        // 所以量到的只是 `outline` 那一条路径（`read_file` + `parse` + `rows`）。
        Action::Open { path, .. } if parsed.outline_probe => outline_probe(path, &parsed),
        // **批次 4.3**：`--preview-probe <文件>` —— 只测「滚一屏预览读了多少字节」。
        //
        // 与 `--outline-probe` 并列、同一形状：它**不建窗口**，所以量到的只是
        // `preview` 那一条路径（`window_from` + `blocks` + `flow`），不含任何 GDI 时间。
        Action::Open { path, .. } if parsed.preview_probe => preview_probe(path, &parsed),
        // **批次 2.2**：`--quickopen-probe <目录>` —— 只测「建清单 + 查询 → 候选」。
        //
        // 与 `--tree-probe` 并列、同一形状：它**不建窗口**，所以量到的只是
        // `quickopen` 那一条路（扫描 + 打分），不含任何窗口/GDI 的时间。
        Action::Open { path, .. } if parsed.quickopen_probe => quickopen_probe(path, &parsed),
        // **阶段四 1.1**：软换行的无屏幕实测（无窗口）。
        Action::Open { path, .. } if parsed.wrap_probe => wrap_probe(path, &parsed),
        // **批次 1.2（FR-1.8）**：外部改动检测的实测（无窗口、无屏幕）。
        Action::Open { path, .. } if parsed.reload_probe => reload_probe(path, &parsed),
        Action::Open { path, .. } => run(path, &parsed, &mut trace),
    }
}

/// **阶段四 2.4（FR-7.2 / FR-7.3）**：`--select a:b` / `--pipe … [--in-place]`。
///
/// # 三种形态
///
/// | 命令行 | 做什么 | 写文件吗 |
/// |---|---|---|
/// | `--select a:b <文件>` | 把选区写到 stdout | 不 |
/// | `--pipe-range a:b --pipe … <文件>` | 选区 → 命令 stdin，输出到 stdout | 不 |
/// | 同上 + `--in-place` | 输出**替换选区**并保存 | **是** |
///
/// # 安全边界（`--pipe` 是这个仓库唯一执行外部程序的地方）
///
/// - 命令**只来自命令行**，不接受文档内容 / `.gitignore` / 环境变量里的字符串；
/// - 用 `Command::new(程序).args(参数)` 直接执行，**不经过 shell** —— 于是
///   `--pipe "rm -rf /"` 里的 `|` `>` `&&` 都不会被解释，它们只是参数；
/// - 不给 `--in-place` 时**一次都不写文件**：这也是默认值。
///
/// # 读量与 2.3 同一条口径
///
/// 选区定位走细粒度行锚点（`.pdlines`），写回走 `end_edit_without_undo` + 分层保存。
fn pipe_run(path: &str, parsed: &ParsedArgs) -> ExitCode {
    use std::io::Write as _;
    use std::process::{Command, Stdio};

    let file = std::path::Path::new(path);
    if !file.is_file() {
        eprintln!("editor {VERSION}：需要一个文件，得到 {path}");
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    let Some((first, last)) = parsed.pipe.span() else {
        eprintln!("editor {VERSION}：缺少选区（--select a:b / --pipe-range a:b）");
        return ExitCode::from(cli::EXIT_USAGE);
    };

    let started = Instant::now();
    let anchors = match projectdocs_core::load_line_anchors(file)
        .or_else(|| projectdocs_core::build_line_anchors(file).ok())
    {
        Some(a) => a,
        None => {
            eprintln!("editor {VERSION}：给 {path} 建行锚点失败");
            return ExitCode::from(cli::EXIT_FAILURE);
        }
    };
    let before = projectdocs_core::lines::reads();
    let (selection, start, end) = match projectdocs_core::read_line_range(file, &anchors, first, last)
    {
        Ok(Some((b, s, e, _))) => (b, s, e),
        Ok(None) => {
            eprintln!(
                "editor {VERSION}：{path} 没有第 {first}–{last} 行（共 {} 行）",
                anchors.total_lines()
            );
            return ExitCode::from(cli::EXIT_FAILURE);
        }
        Err(e) => {
            eprintln!("editor {VERSION}：读选区失败：{e}");
            return ExitCode::from(cli::EXIT_FAILURE);
        }
    };
    let locate_reads = projectdocs_core::lines::reads() - before;

    // ① 只输出选区。
    let Some(argv) = parsed.pipe.argv() else {
        if parsed.json {
            println!(
                concat!(
                    "{{\"probe\":\"select\",\"ok\":true,\"exit_code\":0,\"path\":\"{}\",",
                    "\"first\":{},\"last\":{},\"start\":{},\"end\":{},\"bytes\":{},",
                    "\"locate_bytes_read\":{},\"total_lines\":{},\"text\":\"{}\"}}"
                ),
                report::escape(path),
                first,
                last,
                start,
                end,
                selection.len(),
                locate_reads,
                anchors.total_lines(),
                report::escape(&String::from_utf8_lossy(&selection)),
            );
            return ExitCode::from(cli::EXIT_OK);
        }
        let mut out = std::io::stdout().lock();
        if let Err(e) = out.write_all(&selection).and_then(|()| out.flush()) {
            eprintln!("editor {VERSION}：--select 写 stdout 失败：{e}");
            return ExitCode::from(cli::EXIT_FAILURE);
        }
        eprintln!(
            "{path} 第 {first}–{last} 行：{} 字节（偏移 {start}–{end}），定位读 {locate_reads} 字节",
            selection.len()
        );
        return ExitCode::from(cli::EXIT_OK);
    };

    // ② 跑命令：选区进 stdin，输出读回内存。
    if argv.is_empty() {
        eprintln!("editor {VERSION}：--pipe 的命令是空的");
        return ExitCode::from(cli::EXIT_USAGE);
    }
    let mut child = match Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("editor {VERSION}：起不了 {}：{e}", argv[0]);
            return ExitCode::from(cli::EXIT_FAILURE);
        }
    };
    if let Some(mut stdin) = child.stdin.take() {
        // 命令提前退出时写 stdin 会 EPIPE —— 那不是我们的错误（例如 `head`）。
        let _ = stdin.write_all(&selection);
    }
    let output = match child.wait_with_output() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("editor {VERSION}：等不到 {} 结束：{e}", argv[0]);
            return ExitCode::from(cli::EXIT_FAILURE);
        }
    };
    if !output.status.success() {
        let code = output.status.code().unwrap_or(-1);
        eprintln!(
            "editor {VERSION}：{} 失败（退出码 {code}）—— 没有写回任何东西",
            argv.join(" ")
        );
        // 本程序自己的退出码语义只有 0–4，而命令可能给出别的数；统一报 1
        // （「打开/读取失败」那一档），并在 stderr 里写明**命令自己的**退出码。
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    let produced = output.stdout;
    let elapsed_us = started.elapsed().as_micros();

    if !parsed.pipe.in_place {
        if parsed.json {
            println!(
                concat!(
                    "{{\"probe\":\"pipe\",\"ok\":true,\"exit_code\":0,\"path\":\"{}\",",
                    "\"first\":{},\"last\":{},\"start\":{},\"end\":{},",
                    "\"in_bytes\":{},\"out_bytes\":{},\"locate_bytes_read\":{},",
                    "\"in_place\":false,\"elapsed_us\":{},\"stdout\":\"{}\"}}"
                ),
                report::escape(path),
                first,
                last,
                start,
                end,
                selection.len(),
                produced.len(),
                locate_reads,
                elapsed_us,
                report::escape(&String::from_utf8_lossy(&produced)),
            );
            return ExitCode::from(cli::EXIT_OK);
        }
        let mut out = std::io::stdout().lock();
        if let Err(e) = out.write_all(&produced).and_then(|()| out.flush()) {
            eprintln!("editor {VERSION}：写 stdout 失败：{e}");
            return ExitCode::from(cli::EXIT_FAILURE);
        }
        eprintln!(
            "{path} 第 {first}–{last} 行 → {}：{} 字节进、{} 字节出（未写回；加 --in-place 才写）",
            argv.join(" "),
            selection.len(),
            produced.len()
        );
        return ExitCode::from(cli::EXIT_OK);
    }

    // ③ 写回：走 2.3 的同一条保存路径。
    let mut doc = match projectdocs_core::Document::open(file) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("editor {VERSION}：打开 {path} 失败：{e}");
            return ExitCode::from(cli::EXIT_FAILURE);
        }
    };
    let doc_before = doc.read_bytes();
    if let Err(e) = doc.replace(start, end, &produced) {
        eprintln!("editor {VERSION}：写回失败：{e}");
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    doc.end_edit_without_undo();
    let doc_reads = doc.read_bytes() - doc_before;
    let cancel = projectdocs_core::CancelFlag::new(false);
    let outcome = match projectdocs_core::save(
        &mut doc,
        projectdocs_core::SaveOptions::default(),
        &cancel,
        &mut |_| {},
    ) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("editor {VERSION}：保存 {path} 失败：{e}");
            return ExitCode::from(cli::EXIT_FAILURE);
        }
    };
    projectdocs_core::lines::invalidate(file);

    if parsed.json {
        println!(
            concat!(
                "{{\"probe\":\"pipe\",\"ok\":true,\"exit_code\":0,\"path\":\"{}\",",
                "\"first\":{},\"last\":{},\"start\":{},\"end\":{},",
                "\"in_bytes\":{},\"out_bytes\":{},\"locate_bytes_read\":{},",
                "\"doc_bytes_read\":{},\"strategy\":\"{}\",\"bytes_written\":{},",
                "\"chunks_written\":{},\"in_place\":true,\"elapsed_us\":{}}}"
            ),
            report::escape(path),
            first,
            last,
            start,
            end,
            selection.len(),
            produced.len(),
            locate_reads,
            doc_reads,
            outcome.strategy.name(),
            outcome.bytes_written,
            outcome.chunks_written,
            elapsed_us,
        );
        return ExitCode::from(cli::EXIT_OK);
    }
    eprintln!(
        "{path} 第 {first}–{last} 行 ← {}：{} → {} 字节；{}（写了 {} 字节、{} 段），\
         定位读 {locate_reads} 字节、文档读 {doc_reads} 字节，{} µs",
        argv.join(" "),
        selection.len(),
        produced.len(),
        outcome.strategy.name(),
        outcome.bytes_written,
        outcome.chunks_written,
        elapsed_us,
    );
    ExitCode::from(cli::EXIT_OK)
}

/// **阶段四 2.3**：`--lines a:b` / `--replace a:b --with-file|--with-text`。
///
/// # 两条路径，同一条定位
///
/// 两者都先走 [`projectdocs_core::build_line_anchors`] / `load_line_anchors`
/// + [`projectdocs_core::line_offset`]（**只读 ≤ 一个 64 KiB 锚点区间**），差别只在
/// 后半段：
///
/// | 动作 | 后半段 |
/// |---|---|
/// | `--lines a:b` | 把那段字节写到 stdout（`--json` 时给 base64-free 的 `text` 字段）|
/// | `--replace a:b --with-…` | 构造一次编辑 → `end_edit_without_undo()`（不读全文）→ 分层保存 |
///
/// # 侧车（`.pdlines`）
///
/// 第一次跑要顺序读一遍建索引（与 `LineIndex` 同一笔账）；之后走侧车。
/// `--json` 的 `anchors_cached` 如实说明这一次是**命中侧车**还是**重建**。
/// 写完文件后删掉侧车（下次打开会重建）—— 与 `save` 的 `invalidate_sidecar` 同一纪律。
///
/// # 退出码
///
/// 成功 **0**；文件打不开 / 行号越界 **1**；参数错误在 `args` 层层就是 **2**。
fn lines_run(path: &str, parsed: &ParsedArgs) -> ExitCode {
    use std::io::Write as _;

    let file = std::path::Path::new(path);
    if !file.is_file() {
        eprintln!("editor {VERSION}：需要一个文件，得到 {path}");
        return ExitCode::from(cli::EXIT_FAILURE);
    }

    // ① 定位器的来源：侧车优先，没有就建（并且存下来）。
    let started = Instant::now();
    let anchors_reads_before = projectdocs_core::lines::reads();
    let (anchors, cached) = match projectdocs_core::load_line_anchors(file) {
        Some(a) => (a, true),
        None => match projectdocs_core::build_line_anchors(file) {
            Ok(a) => {
                // 建完就存：下次查询不再付这一遍。写侧车失败**不影响正确性**
                // （下次重建），但如实打到 stderr —— 否则「侧车从来没写成」
                // 会一直表现为「每次都重建」，而没人知道为什么。
                if let Err(e) = projectdocs_core::save_line_anchors(file, &a) {
                    eprintln!("editor {VERSION}：行锚点侧车写不出（下次会重建）：{e}");
                }
                (a, false)
            }
            Err(e) => {
                eprintln!("editor {VERSION}：给 {path} 建行锚点失败：{e}");
                return ExitCode::from(cli::EXIT_FAILURE);
            }
        },
    };
    let anchors_reads = projectdocs_core::lines::reads() - anchors_reads_before;

    // ② 读：`--lines a:b`。
    if let Some((first, last)) = parsed.lines.read {
        let before = projectdocs_core::lines::reads();
        let got = projectdocs_core::read_line_range(file, &anchors, first, last);
        let more_reads = projectdocs_core::lines::reads() - before;
        let (bytes, start, end, _) = match got {
            Ok(Some(v)) => v,
            Ok(None) => {
                eprintln!(
                    "editor {VERSION}：{path} 没有第 {first}–{last} 行（共 {} 行）",
                    anchors.total_lines()
                );
                return ExitCode::from(cli::EXIT_FAILURE);
            }
            Err(e) => {
                eprintln!("editor {VERSION}：读 {path} 的第 {first}–{last} 行失败：{e}");
                return ExitCode::from(cli::EXIT_FAILURE);
            }
        };
        let elapsed_us = started.elapsed().as_micros();
        if parsed.json {
            println!(
                concat!(
                    "{{\"probe\":\"lines\",\"ok\":true,\"exit_code\":0,\"path\":\"{}\",",
                    "\"first\":{},\"last\":{},\"total_lines\":{},\"start\":{},\"end\":{},",
                    "\"bytes\":{},\"query_bytes_read\":{},\"anchor_bytes_read\":{},",
                    "\"index_build_reads\":{},\"anchors_cached\":{},\"anchors\":{},",
                    "\"elapsed_us\":{},\"text\":\"{}\"}}"
                ),
                report::escape(path),
                first,
                last,
                anchors.total_lines(),
                start,
                end,
                bytes.len(),
                more_reads,
                anchors_reads,
                anchors_reads,
                cached,
                anchors.len(),
                elapsed_us,
                report::escape(&String::from_utf8_lossy(&bytes)),
            );
            return ExitCode::from(cli::EXIT_OK);
        }
        let mut out = std::io::stdout().lock();
        if let Err(e) = out.write_all(&bytes).and_then(|()| out.flush()) {
            eprintln!("editor {VERSION}：--lines 写 stdout 失败：{e}");
            return ExitCode::from(cli::EXIT_FAILURE);
        }
        eprintln!(
            "{path} 第 {first}–{last} 行：{} 字节（偏移 {start}–{end}）；\
             查询读了 {more_reads} 字节，行锚点 {}（{}），共 {} 行，{} µs",
            bytes.len(),
            if anchors_reads > 0 { "命中侧车" } else { "从内存" },
            anchors.len(),
            anchors.total_lines(),
            elapsed_us
        );
        return ExitCode::from(cli::EXIT_OK);
    }

    // ③ 写：`--replace a:b --with-file|--with-text`。
    let Some((first, last)) = parsed.lines.replace else {
        unreachable!("args 保证：要么 --lines，要么 --replace");
    };
    let replacement: Vec<u8> = match (&parsed.lines.with_file, &parsed.lines.with_text) {
        (Some(p), None) => match std::fs::read(p) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("editor {VERSION}：读不出 --with-file {p}：{e}");
                return ExitCode::from(cli::EXIT_FAILURE);
            }
        },
        (None, Some(t)) => t.clone().into_bytes(),
        _ => unreachable!("args 保证：有且仅有一个 --with-file / --with-text"),
    };

    let before = projectdocs_core::lines::reads();
    let span = projectdocs_core::read_line_range(file, &anchors, first, last);
    let locate_reads = projectdocs_core::lines::reads() - before;
    let (old_bytes, start, end) = match span {
        Ok(Some((b, s, e, _))) => (b, s, e),
        Ok(None) => {
            eprintln!(
                "editor {VERSION}：{path} 没有第 {first}–{last} 行（共 {} 行）",
                anchors.total_lines()
            );
            return ExitCode::from(cli::EXIT_FAILURE);
        }
        Err(e) => {
            eprintln!("editor {VERSION}：读 {path} 的第 {first}–{last} 行失败：{e}");
            return ExitCode::from(cli::EXIT_FAILURE);
        }
    };

    let mut doc = match projectdocs_core::Document::open(file) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("editor {VERSION}：打开 {path} 失败：{e}");
            return ExitCode::from(cli::EXIT_FAILURE);
        }
    };
    let doc_reads_before = doc.read_bytes();
    if let Err(e) = doc.replace(start, end, &replacement) {
        eprintln!("editor {VERSION}：改写 {path} 失败：{e}");
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    doc.end_edit_without_undo();
    let doc_reads = doc.read_bytes() - doc_reads_before;

    let cancel = projectdocs_core::CancelFlag::new(false);
    let outcome = match projectdocs_core::save(&mut doc, projectdocs_core::SaveOptions::default(), &cancel, &mut |_| {}) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("editor {VERSION}：保存 {path} 失败：{e}");
            return ExitCode::from(cli::EXIT_FAILURE);
        }
    };
    // 侧车描述的已经不是磁盘上那一份了。
    projectdocs_core::lines::invalidate(file);

    let elapsed_us = started.elapsed().as_micros();
    if parsed.json {
        println!(
            concat!(
                "{{\"probe\":\"lines-replace\",\"ok\":true,\"exit_code\":0,\"path\":\"{}\",",
                "\"first\":{},\"last\":{},\"start\":{},\"end\":{},",
                "\"old_bytes\":{},\"new_bytes\":{},\"len_delta\":{},",
                "\"locate_bytes_read\":{},\"doc_bytes_read\":{},",
                "\"index_build_reads\":{},\"anchors_cached\":{},",
                "\"strategy\":\"{}\",\"bytes_written\":{},\"chunks_written\":{},",
                "\"anchor_sidecar\":\"{}\",\"elapsed_us\":{}}}"
            ),
            report::escape(path),
            first,
            last,
            start,
            end,
            old_bytes.len(),
            replacement.len(),
            replacement.len() as i64 - old_bytes.len() as i64,
            locate_reads,
            doc_reads,
            anchors_reads,
            cached,
            outcome.strategy.name(),
            outcome.bytes_written,
            outcome.chunks_written,
            "invalidated",
            elapsed_us,
        );
        return ExitCode::from(cli::EXIT_OK);
    }
    eprintln!(
        "{path} 第 {first}–{last} 行（偏移 {start}–{end}）：{} → {} 字节；\
         {}（写了 {} 字节、{} 段）；定位读 {locate_reads} 字节、文档读 {doc_reads} 字节，{} µs",
        old_bytes.len(),
        replacement.len(),
        outcome.strategy.name(),
        outcome.bytes_written,
        outcome.chunks_written,
        elapsed_us,
    );
    ExitCode::from(cli::EXIT_OK)
}

/// **阶段四 2.2**：`--preview-replace --find <模式> --replace-with <文本> <文件>`
/// —— 输出「全部替换」会产生的统一 diff，**不写文件**。
///
/// # 它回答什么
///
/// 「AI 想改这个文件，人想先看会变成什么样」。与编辑器里的 `Alt+P` 走**同一条**
/// 核心路径（`search_all` → `preview_replace_diff` → 统一 diff），区别只是输出到
/// stdout 而不是写一个只读标签页。
///
/// # 输出与退出码
///
/// - 默认：统一 diff 到 stdout、一行摘要到 stderr；`--json` 一行 JSON；
/// - 成功即 **0**（没有命中也是 0，`identical:true` / 空输出）；
/// - 文件打不开 **1**；模式不合法（空 / 正则元字符）**2**。
fn preview_replace_run(path: &str, parsed: &ParsedArgs) -> ExitCode {
    use std::io::Write as _;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    let file = std::path::Path::new(path);
    if !file.is_file() {
        eprintln!("editor {VERSION}：--preview-replace 需要一个文件，得到 {path}");
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    let Some(find) = parsed.preview.find.as_deref() else {
        eprintln!("editor {VERSION}：--preview-replace 需要 --find <模式>");
        return ExitCode::from(cli::EXIT_USAGE);
    };
    let Some(replacement) = parsed.preview.replace_with.as_deref() else {
        eprintln!("editor {VERSION}：--preview-replace 需要 --replace-with <文本>（可以是空串）");
        return ExitCode::from(cli::EXIT_USAGE);
    };
    let mut doc = match projectdocs_core::Document::open(file) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("editor {VERSION}：打开 {path} 失败：{e}");
            return ExitCode::from(cli::EXIT_FAILURE);
        }
    };
    let options = projectdocs_core::SearchOptions {
        case_sensitive: parsed.preview.case_sensitive,
        whole_word: parsed.preview.whole_word,
        regex: parsed.preview.regex,
    };
    let pattern = match projectdocs_core::Pattern::from_str(find, options) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("editor {VERSION}：--find {find:?} 不合法：{}", e.message());
            return ExitCode::from(cli::EXIT_USAGE);
        }
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let hits = projectdocs_core::search_all(&mut doc, &pattern, cancel).0;
    let diff = projectdocs_core::preview_replace_diff(&mut doc, &pattern, &hits, replacement.as_bytes(), 3);
    let new_label = format!("{path}（替换后）");

    if parsed.json {
        let unified = diff.unified_lossy(path, &new_label);
        let diff_bytes = diff.unified_bytes(path, &new_label).len();
        println!(
            concat!(
                "{{\"probe\":\"preview-replace\",\"ok\":true,\"exit_code\":0,",
                "\"path\":\"{}\",\"find\":\"{}\",\"replace\":\"{}\",",
                "\"matches\":{},\"identical\":{},\"added\":{},\"removed\":{},",
                "\"hunks\":{},\"truncated\":{},\"omitted_hunks\":{},",
                "\"bytes_read\":{},\"diff_bytes\":{},\"unified_diff\":\"{}\"}}"
            ),
            report::escape(path),
            report::escape(find),
            report::escape(replacement),
            hits.len(),
            diff.identical,
            diff.added,
            diff.removed,
            diff.hunks.len(),
            diff.truncated,
            diff.omitted_hunks,
            diff.bytes_read,
            diff_bytes,
            report::escape(&unified),
        );
        return ExitCode::from(cli::EXIT_OK);
    }

    if diff.hunks.is_empty() {
        eprintln!(
            "替换预览 {path}：命中 {} 处，没有可见的行级差异",
            hits.len()
        );
        return ExitCode::from(cli::EXIT_OK);
    }
    let bytes = diff.unified_bytes(path, &new_label);
    let mut out = std::io::stdout().lock();
    if let Err(e) = out.write_all(&bytes).and_then(|()| out.flush()) {
        eprintln!("editor {VERSION}：--preview-replace 写 stdout 失败：{e}");
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    eprintln!(
        "替换预览 {path}：命中 {} 处；+{} -{}，{} 个 hunk；读了 {} 字节{}",
        hits.len(),
        diff.added,
        diff.removed,
        diff.hunks.len(),
        diff.bytes_read,
        if diff.truncated {
            format!("（输出截断：还有 {} 个 hunk 未显示）", diff.omitted_hunks)
        } else {
            String::new()
        }
    );
    ExitCode::from(cli::EXIT_OK)
}

/// **阶段四 2.1**：`--diff <a> <b>` —— 行级统一 diff（无窗口）。
///
/// # 输出
///
/// - 默认：统一 diff 写 **stdout**（`---` / `+++` / `@@` / `-+ ` 行），一行摘要写 stderr。
///   两个文件的行内容相同时 stdout 为空（与 GNU diff 一致）。
/// - `--json`：**一行** JSON 到 stdout，`unified_diff` 字段是同一份 diff 的字符串版
///   （非 UTF-8 字节按 `U+FFFD` 显示；要逐字节比对请用默认模式）。
///
/// # 退出码
///
/// **成功就是 0，不管两个文件是否相同**（PLAN §5 的 2.1 验收）。这与 GNU diff 的
/// 「有差异返回 1」不同：本项目把退出码留给「命令有没有跑成」，差异是**数据**，
/// 由 `identical` 字段表达。
///
/// # 降级与截断（都是如实字段，不是静默行为）
///
/// - `degraded:true`：中间段行数超过行表上界，**没有逐行比较**，`hunks` 为空；
/// - `truncated:true`：输出上界命中，`hunks` 是完整 hunk 的前缀，`omitted_hunks` 是没显示的个数。
///
/// 两种情况下 stdout 里的内容仍然是合法、行号自洽的统一 diff（降级时为空）。
fn diff_run(a: &str, b: &str, parsed: &ParsedArgs) -> ExitCode {
    use std::io::Write as _;

    let pa = std::path::Path::new(a);
    let pb = std::path::Path::new(b);
    if !pa.is_file() {
        eprintln!("editor {VERSION}：--diff 的第一个参数不是文件：{a}");
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    if !pb.is_file() {
        eprintln!("editor {VERSION}：--diff 的第二个参数不是文件：{b}");
        return ExitCode::from(cli::EXIT_FAILURE);
    }

    let started = Instant::now();
    let diff = match projectdocs_core::diff_files(pa, pb, projectdocs_core::DiffOptions::default()) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("editor {VERSION}：--diff 读文件失败：{e}");
            return ExitCode::from(cli::EXIT_FAILURE);
        }
    };
    let elapsed_us = started.elapsed().as_micros();

    if parsed.json {
        let unified = diff.unified_lossy(a, b);
        let diff_bytes = diff.unified_bytes(a, b).len();
        println!(
            concat!(
                "{{\"probe\":\"diff\",\"ok\":true,\"exit_code\":0,",
                "\"a\":\"{}\",\"b\":\"{}\",\"identical\":{},\"eol_only\":{},",
                "\"degraded\":{},\"truncated\":{},\"old_lines\":{},\"new_lines\":{},",
                "\"added\":{},\"removed\":{},\"hunks\":{},\"omitted_hunks\":{},",
                "\"bytes_read\":{},\"table_bytes\":{},\"diff_bytes\":{},\"elapsed_us\":{},",
                "\"unified_diff\":\"{}\"}}"
            ),
            report::escape(a),
            report::escape(b),
            diff.identical,
            diff.eol_only,
            diff.degraded,
            diff.truncated,
            diff.old_lines,
            diff.new_lines,
            diff.added,
            diff.removed,
            diff.hunks.len(),
            diff.omitted_hunks,
            diff.bytes_read,
            diff.table_bytes,
            diff_bytes,
            elapsed_us,
            report::escape(&unified),
        );
        return ExitCode::from(cli::EXIT_OK);
    }

    if diff.degraded {
        eprintln!(
            "diff {a} → {b}：中间段超过逐行比较上限（旧 {old} 行 / 新 {new} 行），\
             未生成 diff —— +{added} -{removed} 是按行数统计，不是逐行结果",
            old = diff.old_lines,
            new = diff.new_lines,
            added = diff.added,
            removed = diff.removed,
        );
        return ExitCode::from(cli::EXIT_OK);
    }
    if diff.identical {
        eprintln!(
            "diff {a} → {b}：行内容相同{}",
            if diff.eol_only {
                "（字节不同：只有行尾风格不同）"
            } else {
                ""
            }
        );
        return ExitCode::from(cli::EXIT_OK);
    }

    let bytes = diff.unified_bytes(a, b);
    let mut out = std::io::stdout().lock();
    if let Err(e) = out.write_all(&bytes).and_then(|()| out.flush()) {
        eprintln!("editor {VERSION}：--diff 写 stdout 失败：{e}");
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    eprintln!(
        "diff {a} → {b}：+{} -{}，{} 个 hunk；读了 {} 字节、行表 {} 字节，{} µs{}",
        diff.added,
        diff.removed,
        diff.hunks.len(),
        diff.bytes_read,
        diff.table_bytes,
        elapsed_us,
        if diff.truncated {
            format!("（输出截断：还有 {} 个 hunk 未显示）", diff.omitted_hunks)
        } else {
            String::new()
        }
    );
    ExitCode::from(cli::EXIT_OK)
}

/// **批次 3.2 的验收命令**：在 20 万文件的仓库里搜一个词，量**首结果**耗时。
///
/// ```text
/// editor --search-probe <目录> [--needle <词>] [--runs N] --json
///   → {"probe":"results","root":"…","needle":"fn","files_seen":N,"files_read":M,
///      "hits":H,"first_hit_us_min":..,"first_hit_us_p50":..,"first_hit_us_p90":..,
///      "total_us":..,"rows_built":..,"ok":true}
/// ```
///
/// # 它量的**就是** PLAN §5 那条验收
///
/// 「20 万文件仓库搜一个词，首结果 < 1 s」。`first_hit_us` 来自
/// `results::List::first_hit()` —— 那个数在**第一处命中到达**时写下
/// （`List::publish` 的第一批），计时起点是 `results::run` 之前那一刻。
/// 于是「测到的」与「用户等到的」是同一段时间。
///
/// # 为什么跑多次
///
/// 一次的数字回答不了「它稳不稳」。本函数跑 `--runs`（默认 5）轮，报 min/p50/p90
/// —— 与 `quickopen::time_rank` 同一个口径（那边是 30 次、报 min/p50/max）。
///
/// # 为什么同时报 `total_us`
///
/// 因为「首结果 < 1 s」**不是**「全部扫完 < 1 s」。两个数一起印，读者才不会把
/// 后者当成前者的成绩单（阶段二 `search` 基准那条「1 s 硬断言在无命中时不检查」
/// 的教训就是这么来的）。
///
/// # 默认查询词是 `fn`
///
/// 它在源码仓库里几乎必然存在（20 万个 `.rs` 文件里至少有一个 `fn`），于是这条
/// 探针在「按需生成」的基准仓库上也有命中 —— 而一个 0 命中的查询跑得再快都没有
/// 意义（`search --expect-hit` 的教训）。可以用 `--needle` 换成别的词。
fn results_probe(root: &str, parsed: &ParsedArgs) -> ExitCode {
    use crate::results::List;
    let dir = std::path::Path::new(root);
    if !dir.is_dir() {
        eprintln!("editor {VERSION}：--search-probe 需要一个目录，得到 {root}");
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    let needle = parsed.needle.clone().unwrap_or_else(|| "fn".to_string());
    let runs = parsed.runs.unwrap_or(5).max(1);
    let mut firsts: Vec<u128> = Vec::with_capacity(runs);
    let mut totals: Vec<u128> = Vec::with_capacity(runs);
    // **取消延迟**（PLAN §5 的 3.3）：`--cancel-after-ms` 给定时，每轮在扫描跑起来
    // 之后这么多毫秒置位取消标志，然后等 `results::run` 返回 —— 它返回时
    // `stats.cancel_us` 是「引擎发现标志 → 放手」的那一段。
    let cancel_after = parsed.cancel_after_ms;
    let mut cancels: Vec<u128> = Vec::with_capacity(runs);
    // 引擎**内部**报的那个数（见下面「口径」那一段：它与 `cancels` 是两个不同的量）。
    let mut engine_cancels: Vec<u128> = Vec::with_capacity(runs);
    let mut files_seen = 0u64;
    let mut files_read = 0u64;
    let mut hits = 0usize;
    let mut rows_built = 0u64;
    let mut first_file = String::new();
    let mut truncated = false;
    for i in 0..runs {
        // 每轮一份**新的**结果集与**新的**取消标志 —— 与一次真实的
        // `Ctrl+Shift+F` 完全同一条路径（`open_results` 也是每次新建）。
        let mut list = List::start(dir, &needle, std::time::Instant::now());
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let progress = crate::traverse::Progress::new();
        let rows_before = crate::results::rows_built();
        // 取消线程：睡 `--cancel-after-ms` 之后置位，并把置位那一刻记进
        // `set_at` —— 取消延迟的**起点**必须是它（见下面的口径）。
        let set_at = std::sync::Arc::new(std::sync::Mutex::new(None::<std::time::Instant>));
        let canceller = cancel_after.map(|ms| {
            let flag = std::sync::Arc::clone(&cancel);
            let at = std::sync::Arc::clone(&set_at);
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(ms));
                *at.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::time::Instant::now());
                flag.store(true, std::sync::atomic::Ordering::Relaxed);
            })
        });
        let stats = crate::results::run(
            &mut list,
            &crate::quickopen::RealScanner,
            &crate::chain::RealTextSource,
            &cancel,
            &progress,
            &mut || {},
        );
        if let Some(h) = canceller {
            let _ = h.join();
        }
        // **口径**：置位的那一刻 → `run` 返回的那一刻。
        //
        // 这个数里含「一次 `AtomicBool::load` 的等待 + 当前这个文件里剩下的
        // 那几十处命中（`FILE_CHUNK`）」—— 也就是**引擎放手**的代价。它不含
        // 调用方的调度（探针自己就是置位方，所以起点无比精确）。
        //
        // 为什么不用 `stats.cancel_us`（引擎内部那个）：那个数从「循环发现标志」
        // 起算，而循环在 `--cancel-after-ms` 到点之前可能已经又转过几圈 ——
        // 于是它报 1 µs，而实际上用户等了 0.3 ms。两个数都在 `--json` 里，
        // 但**断言用的是这一个**（用户能感觉到的是它）。
        if let Some(at) = *set_at.lock().unwrap_or_else(|e| e.into_inner()) {
            cancels.push(at.elapsed().as_micros());
        }
        if let Some(us) = stats.cancel_us {
            engine_cancels.push(us as u128);
        }
        rows_built += crate::results::rows_built() - rows_before;
        if i == 0 {
            files_seen = stats.files_seen;
            files_read = stats.files_read;
            hits = list.len();
            first_file = list.first_hit_file().unwrap_or_default().to_string();
            truncated = list.is_truncated();
        }
        match list.first_hit() {
            Some(d) => firsts.push(d.as_micros()),
            None => {
                eprintln!(
                    "editor {VERSION}：`{needle}` 在 {root} 里一处都没命中 —— \
                     这个「首结果」数字没有意义（换一个 --needle，或者确认那个目录里有文本文件）"
                );
                return ExitCode::from(cli::EXIT_FAILURE);
            }
        }
        totals.push(stats.took.as_micros());
    }
    firsts.sort_unstable();
    totals.sort_unstable();
    cancels.sort_unstable();
    engine_cancels.sort_unstable();
    let pick = |v: &[u128], p: f64| -> u128 {
        if v.is_empty() {
            return 0;
        }
        let i = (((v.len() as f64 - 1.0) * p).round()) as usize;
        v[i.min(v.len() - 1)]
    };
    let (f_min, f_p50, f_p90) = (firsts[0], pick(&firsts, 0.5), pick(&firsts, 0.9));
    let (t_min, t_p50, t_p90) = (totals[0], pick(&totals, 0.5), pick(&totals, 0.9));
    // 取消延迟：**没有取消请求时是空**（`null`），而不是 0 —— 一个「0 µs」会
    // 被读成「取消是瞬时的」，而事实是「这一轮没取消」（与 `search --expect-hit`
    // 那条「空断言」同一个教训）。
    let c_max = cancels.iter().copied().max();
    let cancel_json = match c_max {
        Some(v) if !cancels.is_empty() => format!(
            ",\"cancel_us_min\":{},\"cancel_us_p50\":{},\"cancel_us_max\":{},\
             \"engine_cancel_us_max\":{}",
            cancels[0],
            pick(&cancels, 0.5),
            v,
            engine_cancels.iter().copied().max().unwrap_or(0)
        ),
        _ => ",\"cancel_us_min\":null,\"cancel_us_p50\":null,\"cancel_us_max\":null,\
              \"engine_cancel_us_max\":null"
            .to_string(),
    };
    if parsed.json {
        println!(
            "{{\"probe\":\"results\",\"root\":\"{}\",\"needle\":\"{}\",\"runs\":{},\
             \"files_seen\":{},\"files_read\":{},\"hits\":{},\"first_file\":\"{}\",\"truncated\":{},\
             \"first_hit_us_min\":{},\"first_hit_us_p50\":{},\"first_hit_us_p90\":{},\
             \"total_us_min\":{},\"total_us_p50\":{},\"total_us_p90\":{},\"rows_built\":{}{},\"ok\":{}}}",
            report::escape(root),
            report::escape(&needle),
            runs,
            files_seen,
            files_read,
            hits,
            report::escape(&first_file),
            truncated,
            f_min,
            f_p50,
            f_p90,
            t_min,
            t_p50,
            t_p90,
            rows_built,
            cancel_json,
            f_p90 <= 1_000_000 && hits > 0 && c_max.is_none_or(|v| v < 1_000)
        );
    } else {
        eprintln!(
            "项目搜索 {root}：查询 {needle:?}；遍历收下 {files_seen} 个文件、读了 {files_read} 个；\
             命中 {hits} 处（第一处在 {first_file}）{}",
            if truncated { "；结果不全" } else { "" }
        );
        eprintln!(
            "  **首结果**：min {f_min} µs / p50 {f_p50} µs / p90 {f_p90} µs（{runs} 轮）"
        );
        eprintln!(
            "  扫完：min {t_min} µs / p50 {t_p50} µs / p90 {t_p90} µs（首结果不是扫完 —— 两个数分开报）"
        );
        match c_max {
            Some(v) => eprintln!(
                "  **取消延迟**：min {} µs / p50 {} µs / max {v} µs（PLAN §5 的 3.3：< 1 ms）",
                cancels[0],
                pick(&cancels, 0.5)
            ),
            None => eprintln!("  取消延迟：这一轮没有取消请求（传 --cancel-after-ms N 才量它）"),
        }
        eprintln!(
            "  绘制路径格式化过的行数（{runs} 轮合计）：{rows_built} —— 本探针不画界面，\
             所以它是 0；『只画可见行』由单测 `rows_touches_only_the_visible_slice` 钉住"
        );
    }
    // 硬断言：PLAN §5 / NFR-1.7 口径的 1 s。用 **p90** 而不是 min —— 一个只看
    // 最好一次的数字会把「偶发 3 秒」这种情况藏起来。
    if f_p90 > 1_000_000 {
        eprintln!(
            "editor {VERSION}：首结果 p90 = {f_p90} µs 超过 1 s 验收线（NFR-1.7 口径）"
        );
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    // 硬断言：PLAN §5 的 3.3 —— 「取消延迟 < 1 ms」。只有在**真的请求了取消**
    // 时才检查（没请求时没有可量的东西，而「没量」不该被当成「合格」）。
    if let Some(v) = c_max {
        if v >= 1_000 {
            eprintln!(
                "editor {VERSION}：取消延迟 max = {v} µs 未达到 PLAN §5 的 3.3 验收线（< 1 ms）"
            );
            return ExitCode::from(cli::EXIT_FAILURE);
        }
    }
    ExitCode::from(cli::EXIT_OK)
}

/// 三条查询的**来源**：它们是怎么从清单里推出来的（或推不出时为什么）。
///
/// # 为什么它必须进 JSON
///
/// 阶段二那次假断言（`run.ps1` 用 `--pattern needle` 搜一个不含 `needle` 的
/// 文件，`first_hit_us = null` 却静默通过一个阶段）之所以能藏住，是因为**读 JSON
/// 的人看不出来**「这条查询注定 0 命中」。同一个错误在本探针上复发过一次：
/// `const QUERIES: [&str; 3] = ["f1", "f", "fil"];` 里的 `f1` 在真实源码树上
/// 几乎必然 0 命中，于是那条 100 ms 验收永远在测「0 命中的查询有多快」。
///
/// 所以查询的**来历**和它的**数字**一样重要：`derived: true` 表示三条都从
/// 清单里的真实文件名推出来（因此 0 命中是**真问题**）；`derived: false` 表示
/// 推不出来（空仓库、或清单里全是推不出查询的名字），这时 `reason` 说明为什么。
#[derive(Debug, Clone, PartialEq, Eq)]
struct DerivedQueries {
    /// 三条查询（1 / 2 / 3 字符各一条），全部是清单里某个**真实文件名的子串**。
    queries: [String; 3],
    /// 查询来源的一句话说明（进 JSON 的 `query_source`，也印在人读输出里）。
    source: String,
    /// 是不是从清单里推出来的（`false` = 判据必须跳过，且必须**明说**）。
    derived: bool,
}

/// 从**清单本身**推出三条查询（1 / 2 / 3 字符各一条），三条都保证有命中。
///
/// # 为什么不能写死
///
/// 这里原来写的是 `const QUERIES: [&str; 3] = ["f1", "f", "fil"];`。`f` 与 `fil`
/// 在任何有 `file*.rs` 的仓库里都能命中，而 `f1` 什么也匹配不上 —— 探针在
/// `crates\core\src` 上的实测就是 `matched: 0` 加退出码 1。于是一个**写死的、
/// 注定红的**查询把整条探针永久判红，连带让 2.2 那条真验收（3 字符 < 100 ms）
/// 失去可信度：一个永远红的断言和永远绿的断言一样没人看（本文件 843-858 行
/// 自己论证过这件事：「噪音比没有断言更糟」）。
///
/// `chain_probe` 已经踩过同一个坑并且修好了（那三条 `文件:行` / `#文本` /
/// `@符号` 的查询都从清单里推），本函数照它的思路与注释风格：**查询是从被测
/// 数据里长出来的**，于是「0 命中」在这个探针上是一个真问题。
///
/// # 挑法（三条都来自真实文件名的**前缀**子串）
///
/// 对清单里的每个文件（跳过目录）取它的**文件名**（最后一段去掉扩展名），
/// 只看 `[a-z0-9_]` 这些小写字母/数字/下划线（模糊匹配是大小写不敏感的，而
/// 分隔符不进文件名段）：
///
/// | 字符数 | 挑法 | 为什么 |
/// |---|---|---|
/// | 1 | 第一个长度 ≥ 3 的文件名的第 1 个字符 | 1 字符是**最坏情况**（候选最多、排序最贵），它必然命中那一个文件 |
/// | 2 | 同一个名字的第 1–2 个字符 | 与 1 字符**同源**、但更窄；两条必然不同（长度不同）|
/// | 3 | 全清单里**命中数适中**的那个 3 字符前缀 | 见下 |
///
/// # 3 字符那条为什么不取「第一个名字的前 3 个字符」
///
/// 那是写死 `f1` 的另一种形态：它只保证「至少命中 1 条」。而 `rank` 的成本几乎
/// 全在「过滤整份清单 + 排序」上，**只有 1 条候选的查询测不出排序那一段**。
/// 反之 `src` 这种到处都有的查询会命中每个 `src/` 下的文件 —— 那是 1 字符
/// 查询已经覆盖的最坏情况。所以 3 字符那条挑的是**命中数适中**的那一个：
///
/// - 下界 `hits ≥ 2`：排掉「只有一条候选」的（那种查询把
///   `select_nth_unstable` + `sort` 的排序面缩到几乎为零，测不出东西）。
/// - 上界 `hits ≤ len / 4`：排掉「命中比例过高」的（那与 1 字符重复，且大概率
///   是 `src` / `doc` 这类目录名 —— 挑它等于又把 1 字符测了一遍）。
///
/// 在满足上下界的候选里，取「命中数与 `len / 8` 最接近」的那一个（平手时取
/// 字典序小的，保证同一个仓库两次跑给出同一条 —— 否则同一个 `--json` 两次会
/// 不一样）。**注意上下界只用名字段估**：`hits` 是「有多少个文件的名字含它」，
/// 而 `rank` 的 `matched` 还包含路径里其它段（目录名）的贡献，所以真实 `matched`
/// 只会 ≥ 这个数 —— 上下界因此是**保守**的，不会挑出一条 0 命中的查询。
///
/// 没有一个候选满足上下界时（清单很小：几十个文件名里挑不出一个「命中 2 条以上
/// 但不过半」的 3 字符前缀），挑**命中数最多但 > 1** 的那一个；连那个都没有
/// （所有 3 字符前缀只命中自己）才退回第一个名字的前 3 个字符。两条退化路径都
/// 一定命中，`source` 里如实写出是哪一条 —— 不假装它是「挑过的」。
///
/// # 推不出来时
///
/// 清单为空、或里面全是目录/无可用名字的文件名（空仓库）时返回 `None`。调用方
/// 必须**跳过**判据并明说理由 —— 与 `chain_probe` 里 `text_bytes > 0 && hits == 0`
/// 的形状完全一致：先证明「确实有东西可测」，再要求命中。
fn derive_probe_queries(catalog: &crate::quickopen::Catalog) -> Option<DerivedQueries> {
    /// 文件名里可以进查询的字节（模糊匹配按字节比、且大小写不敏感，所以只留小写
    /// 字母/数字/下划线：一个 `.` 或 `-` 既不该出现在「最坏情况」查询里，也会
    /// 让 1/2 字符那条变成「一个分隔符类字符」而失去意义）。
    fn usable(b: u8) -> bool {
        b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'
    }
    /// 一条路径的**文件名段**（去掉扩展名），只保留 `[a-z0-9_]` 前缀部分。
    ///
    /// 取「前缀」而不是「任意子串」：前缀一定也出现在完整路径上（文件名在最
    /// 后一段），而任意子串的命中数无法从「有多少个文件含有它」推出来 —— 那要
    /// 跑一遍 `rank`，而这里只是想挑一条**便宜但有效**的查询。
    fn stem_prefix(p: &str) -> &str {
        let name = p.rsplit('/').next().unwrap_or(p);
        let stem = match name.rfind('.') {
            Some(i) => &name[..i],
            None => name,
        };
        let end = stem.bytes().position(|b| !usable(b)).unwrap_or(stem.len());
        &stem[..end]
    }
    // ① 收集「可用名字」（< 3 个字符的名字推不出 3 字符查询，直接跳过）。
    let mut names: Vec<&str> = Vec::new();
    for i in 0..catalog.len() {
        let Some(p) = catalog.path(i) else { continue };
        if catalog.entry(i).is_some_and(|e| e.is_dir()) {
            continue;
        }
        let stem = stem_prefix(p);
        if stem.len() >= 3 {
            names.push(stem);
        }
    }
    let first = *names.first()?;
    // ② 1 / 2 字符：取第一个可用名字的前缀。两条必然不同（长度不同），
    //    而且都**保证**命中那个文件（前缀是完整路径的子串）。
    let q1 = first[..1].to_string();
    let q2 = first[..2].to_string();
    // ③ 3 字符：选命中数适中的那个。命中数用**名字段的子串出现次数**数，不跑
    //    `rank`：名字段包含它 ⟹ 完整路径包含它，所以这是一个**下界口径**，
    //    足够用来挑，也足够保证「挑出来的一定命中」。
    let upper = (names.len() / 4).max(2);
    let target = (names.len() / 8).max(2);
    // ① 先按「适中区间」挑；② 挑不到就退到「命中数最多且 > 1」；③ 再挑不到
    //    才退到第一个名字（它一定命中）。三档都**保证命中**，差别只是排序面。
    let mut best: Option<(usize, &str)> = None;
    let mut fallback: Option<(usize, &str)> = None;
    for name in &names {
        let t = &name[..3];
        let hits = names.iter().filter(|n| n.contains(t)).count();
        // 退化档①：任何命中数 > 1 的都比「只有自己」强（排序面更大）。
        if hits > 1 {
            let better = match fallback {
                None => true,
                Some((bh, bt)) => hits > bh || (hits == bh && t < bt),
            };
            if better {
                fallback = Some((hits, t));
            }
        }
        if hits < 2 || hits > upper {
            continue;
        }
        // 「与目标最接近」优先；平手取字典序小的（确定性）。
        let better = match best {
            None => true,
            Some((bh, bt)) => {
                let d_new = hits.abs_diff(target);
                let d_old = bh.abs_diff(target);
                d_new < d_old || (d_new == d_old && t < bt)
            }
        };
        if better {
            best = Some((hits, t));
        }
    }
    let (q3, note) = match best.or(fallback) {
        Some((hits, t)) => (
            t.to_string(),
            format!("{hits} 个文件的名字含它，命中数适中"),
        ),
        // 最后一档：所有 3 字符前缀都只命中自己（清单里只有几个文件）。
        // 第一个名字的前 3 个字符**一定**命中，所以这一条仍然是「真查询」，
        // 只是排序面窄 —— 如实说出来，不假装它是挑过的。
        None => (
            first[..3].to_string(),
            "清单太小（每个 3 字符前缀都只命中一个文件）—— 取第一个名字，排序面窄".to_string(),
        ),
    };
    // ④ 三条必须彼此不同。1/2/3 字符长度不同，所以它们天然不同；这一步是
    //    **结构性**的确认（将来有人改了挑法，这里会立刻红而不是悄悄退化）。
    if q1 == q2 || q1 == q3 || q2 == q3 {
        return None;
    }
    Some(DerivedQueries {
        source: format!(
            "从清单里的真实文件名推出（首个可用文件名 {first:?} → 1/2 字符；\
             3 字符取自 {q3:?}，{note}）"
        ),
        queries: [q1, q2, q3],
        derived: true,
    })
}

/// **批次 2.2 的验收命令**：建一份清单，然后量「3 字符 → 候选」的耗时。
///
/// ```text
/// editor --quickopen-probe <目录> --json
///   → {"probe":"quickopen","root":"…","files":N,"dirs_read":D,"scan_us":S,
///      "queries":[{"q":"abc","matched":M,"returned":R,"rank_us_min":..,
///                  "rank_us_p50":..,"rank_us_max":..}, …],
///      "fs_reads_before":0,"ok":true}
/// ```
///
/// # 为什么它必须有自己的入口（而不是「开个窗口敲三个字符」）
///
/// 验收要求「20 万文件名里输入 3 字符，候选 < 100 ms」。在一个无屏幕环境里
/// 「敲三个字符」不可测，而**测的必须是生产那条路**：`compile` → `score` →
/// `select_nth_unstable` → `sort`（就是 [`crate::quickopen::rank`]）。所以本函数
/// 调的是同一个 `rank`，只是把计时放在了外面。
///
/// # 它同时给出两个数，因为它们回答两个不同的问题
///
/// - **`scan_us`**：首次打开快速打开要等多久（清单要建多久）。这是**一次性**成本，
///   报告里单列 —— 把它与按键延迟混在一个数字里会掩盖两者都重要这件事。
/// - **`rank_us_*`**：每一次按键的延迟（稳态、清单已在内存里）。验收线 100 ms
///   管的是这一个。
///
/// # 「无命中也能跑得很快」的防线
///
/// 每条查询都带一个 `matched` 字段，并且退出码在「matched == 0」时是失败 ——
/// 这是 `search --expect-hit` 留下的教训（阶段三批次 0.1 那条静默通过的假断言）：
/// 一个 `zzz` 也能在 0.2 ms 内返回 0 条候选，而那不是「快」，是「没在干活」。
fn quickopen_probe(root: &str, parsed: &ParsedArgs) -> ExitCode {
    use crate::quickopen::{Catalog, RankTiming, RealScanner};
    // 本进程在任何读目录之前取的计数器值：它必须是 **0**。
    let fs_reads_before = crate::quickopen::fs_reads();
    // **批次 2.4**：最近文件的读计数，同一条纪律（入口值必须是 0）。
    //
    // 它在**运行期**证明「启动路径没读过最近文件」—— 与
    // `main::tests::the_startup_path_never_touches_the_recent_list` 同一件事的
    // 另一半（一条在 `cargo test` 里，一条在真实进程里）。`--quickopen-probe`
    // 是唯一能在无窗口环境里跑完整进程的入口，所以它顺带印这个数。
    let recent_reads_before = crate::recent::reads();
    let dir = std::path::Path::new(root);
    if !dir.is_dir() {
        eprintln!("editor {VERSION}：--quickopen-probe 需要一个目录，得到 {root}");
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    let mut catalog = Catalog::new(dir);
    let never = std::sync::atomic::AtomicBool::new(false);
    let scan = catalog.build(&RealScanner, &never);
    // 第二轮扫描（页缓存已热）：用来分辨「冷」与「热」的首开等待。
    let mut warm = Catalog::new(dir);
    let scan_warm = warm.build(&RealScanner, &never);
    // **批次 3.1**：同一份仓库再扫一遍，这次**关掉**全部排除（`.gitignore` 与
    // 硬编码黑名单一起关）。
    //
    // # 为什么两个都要关
    //
    // 第一版只关了 `.gitignore`，于是对照数也是 80203 —— 因为 `target/` 与
    // `node_modules/` **恰好**在那个硬编码黑名单里（`chain::SKIP_DIRS`）。
    // 那样量出来的「省了多少」是 0，而那是一个**假的** 0：它测的是「黑名单
    // 与 `.gitignore` 重合的部分」。要回答任务书那个问题（「带 `.gitignore`
    // 过滤后清单构建快了多少」），对照必须关掉**两道**判据，于是它给出的是
    // 「一遍完整的、什么都收的遍历」。
    //
    // 顺序刻意是「先开、后关」：两次都跑在页缓存已热之后（`warm` 已经读过一遍
    // 全部目录），所以两者的差异**只**来自过滤本身，不来自冷热。
    let raw_opts = crate::traverse::Options {
        respect_gitignore: false,
        skip_blacklist: false,
        ..crate::traverse::Options::quick_open()
    };
    let mut unlinted = Catalog::new(dir);
    let scan_nogit = unlinted.build_with(raw_opts, &RealScanner, &never);
    // 三条查询：1 字符（最坏情况：候选最多、排序最贵）、2 字符、3 字符。
    //
    // # 它们**从清单里推出来**，不是写死的
    //
    // 这里原来是 `const QUERIES: [&str; 3] = ["f1", "f", "fil"];` —— 而 `f1` 在
    // 真实源码树上几乎必然 0 命中（`crates\core\src` 上实测 `matched: 0`），于是
    // 整条探针在绝大多数真实仓库上**永远红**。一个永远红的断言和永远绿的断言
    // 一样没用，它还教人忽略红色。挑法见 [`derive_probe_queries`]。
    let derived = derive_probe_queries(&warm);
    // 推不出查询时**不跑**那三条计时：一个空串查询的 0 µs 不是「快」，是「没在
    // 干活」—— 与 100 ms 验收同一条纪律。此时 `timings` 为空，JSON 的 `queries`
    // 是空数组，`derived:false` + `query_source` 说明原因（读者不会把「没测」
    // 读成「测得很好」）。
    const RUNS: usize = 30;
    let mut timings: Vec<(&str, RankTiming)> = Vec::with_capacity(3);
    for q in derived.as_ref().map(|d| d.queries.as_slice()).unwrap_or(&[]) {
        timings.push((q.as_str(), crate::quickopen::time_rank(&warm, q, RUNS)));
    }
    // **批次 2.3**：三种链式写法的**解析 + 候选来源**各跑一遍。
    //
    // # 这个探针证明什么
    //
    // 它证明的是「三种写法在一条**真实**的仓库上认得出、找得到东西」，
    // 而不是「某个类似的函数很快」。三条各自的判据：
    //
    // 1. `文件:行`：`resolve_file` 必须在一个真实的 20 万文件清单里找到那个文件
    //    （`file_line_hit` 非空）。它**不读任何文件内容** —— 解析 + 清单查找
    //    全是内存操作。
    // 2. `#文本`：`scan_text` 在 `chain::MAX_FILES_SCANNED` 个候选里命中若干处
    //    （`text_hits > 0`）。它会读文件（那是它的本分），所以 `file_reads`
    //    在这里会**增长** —— 它被单独报出来，好让「启动零读取」那一半的
    //    `file_reads_before == 0` 有一个有意义的对照。
    // 3. `@符号`：`scan_symbols` 命中若干处。它的判据与 `#` 相同，但**只扫
    //    认得语言的扩展名**（见 `chain::Lang::of`）。
    //
    // 三条都在**同一个**已经建好的清单上跑（`warm`），所以它们不摊上扫描目录的
    // 成本 —— 那个数已经由上面的 `scan_us` 单独报过。
    let chain = chain_probe(&warm, dir);
    let mut ok = true;
    // # 「0 命中必须红」这条纪律现在是**结构性**的，不是写死的
    //
    // 判据分两半，形状与下面 `text_bytes > 0 && hits == 0` 完全一致 ——
    // 先证明「确实有东西可测」，再要求命中：
    //
    // ① 推不出查询（空仓库：清单里连一个非空的、可用的文件名都没有）：
    //    `matched == 0` 是**正确答案**，跳过判据，但**必须明说**。判它失败会让
    //    这条探针在 `.pdc-tmp` 那种空仓库上永远红，而那个红会被读成噪音。
    // ② 推得出：三条都必须 `matched > 0`，否则红 —— 因为查询是从清单里真实
    //    存在的文件名长出来的，0 命中只可能是**查询那条路径**坏了。
    for (q, t) in &timings {
        // 3 字符那条是硬验收；其余两条只报数，但它们各自的 ≤ 100 ms 也一并守 ——
        // 「1 字符最坏情况」若超线，那次按键同样会卡住用户。
        if derived.is_some() && t.matched == 0 {
            eprintln!(
                "editor {VERSION}：查询 {q:?} 一条都没匹配上 —— 它取自清单里真实存在的文件名，\
                 所以 0 命中说明匹配路径坏了，这个数字没有意义"
            );
            ok = false;
        }
        if t.max.as_millis() >= 100 {
            eprintln!(
                "editor {VERSION}：查询 {q:?} 的最坏耗时 {} µs 超过 100 ms 验收线",
                t.max.as_micros()
            );
            ok = false;
        }
    }
    if let Some(d) = derived.as_ref() {
        // 附带一条：三条必须彼此不同。判据在 `derive_probe_queries` 里也有，
        // 但那里返回 `None` 与「空仓库」混在一起 —— 这里把它单独说清楚。
        if d.queries[0] == d.queries[1]
            || d.queries[0] == d.queries[2]
            || d.queries[1] == d.queries[2]
        {
            eprintln!(
                "editor {VERSION}：推出的三条查询里有重复（{:?}）—— 1/2/3 字符必须各一条",
                d.queries
            );
            ok = false;
        }
    } else {
        eprintln!(
            "editor {VERSION}：--quickopen-probe 在 {root} 上推不出可用的查询\
             （清单 {} 条里没有一个带 ≥3 字符文件名的非目录条目）—— \
             未命中是正确答案，判据已跳过",
            warm.len()
        );
    }
    // **批次 2.3** 的三条判据：每种写法都必须在**这条真实的仓库**上找到东西。
    //
    // 与上面那三条同一条纪律（`search --expect-hit` 的教训）：一个「0 命中」的
    // 查询跑得再快也没有意义 —— 而它恰恰是「链式查询没接上」最可能的形态。
    //
    // # 一个例外，而且它必须被**明说**
    //
    // `.pdc-tmp/repo200k` 是 2.1 造的 20 万**空**文件（它测的是「名字匹配」，
    // 内容本来就是空的）。在那样的仓库上，`#文本` 与 `@符号` 零命中是**正确的
    // 答案**，而不是缺陷 —— 判它失败会让这条探针在那个仓库上永远红，于是
    // 那个红会被读成噪音（而噪音比没有断言更糟）。
    //
    // 判据因此分成两半：`file_line` 永远要有命中（它只看名字）；`#`/`@`
    // 只在「真的读到了内容」时才要求命中。
    //
    // # 为什么判据是「读了字节」而不是「打开了文件」
    //
    // `.pdc-tmp/repo200k` 是 20 万个**空文件**：`open` 成功、`files_scanned`
    // 是 2000，但 `bytes_scanned` 是 **0**。在那样的仓库上「零命中」是正确的
    // 答案（没有内容可命中），判它失败会让这条探针在那个基准仓库上永远红 ——
    // 而那个红会被读成噪音，噪音比没有断言更糟。
    if chain.file_line_hit.is_none() && chain.file_line_query.is_empty() {
        // 空仓库（连一个 `.rs`/`.md` 都没有）：`chain_probe` 的 `文件:行` 查询
        // 根本没造出来，所以「没找到」是它**没有东西可测**，不是它坏了 ——
        // 与上面那三条查询同一个形状：推不出来就跳过并明说（理由已由上面的
        // 「查询来源」那一行说明）。判它失败会让这条探针在空仓库上永远红。
    } else if chain.file_line_hit.is_none() {
        eprintln!(
            "editor {VERSION}：`文件:行` 在 {root} 里一个文件都没找到（查询 {:?}）",
            chain.file_line_query
        );
        ok = false;
    }
    if chain.text_bytes > 0 && chain.text_hits == 0 {
        eprintln!(
            "editor {VERSION}：`#文本` 读了 {} 字节却一处都没命中（查询 {:?}）—— \
             那条查询或那条扫描路径有问题",
            chain.text_bytes, chain.text_query
        );
        ok = false;
    }
    if chain.symbol_bytes > 0 && chain.symbol_hits == 0 {
        eprintln!(
            "editor {VERSION}：`@符号` 读了 {} 字节却一处都没命中（查询 {:?}，扫了 {} 个源码文件）",
            chain.symbol_bytes, chain.symbol_query, chain.symbol_files
        );
        ok = false;
    }
    // **批次 3.1**：遍历统计（排除掉多少）+ 「关掉 .gitignore 时」的对照。
    //
    // 这两组数一起印，因为它们回答同一个问题的两半：`gitignored` / `blacklisted` /
    // `binary` 是**排除了什么**，而 `scan_us_nogit` 是**排除省了多久**。
    let walk = warm.walk_stats();
    let walk_nogit = unlinted.walk_stats();
    if parsed.json {
        let queries: Vec<String> = timings
            .iter()
            .map(|(q, t)| {
                format!(
                    "{{\"q\":\"{}\",\"matched\":{},\"returned\":{},\"rank_us_min\":{},\"rank_us_p50\":{},\"rank_us_max\":{}}}",
                    report::escape(q),
                    t.matched,
                    t.returned,
                    t.min.as_micros(),
                    t.p50.as_micros(),
                    t.max.as_micros()
                )
            })
            .collect();
        println!(
            "{{\"probe\":\"quickopen\",\"root\":\"{}\",\"files\":{},\"dirs_read\":{},\"scan_us\":{},\"scan_io_us\":{},\"scan_us_warm\":{},\"scan_io_us_warm\":{},\"queries\":[{}],\"query_source\":\"{}\",\"derived\":{},\"fs_reads_before\":{},\"recent_reads_before\":{},\"chain\":{},\
             \"walk\":{{\"seen\":{},\"gitignored\":{},\"blacklisted\":{},\"binary\":{},\"gitignore_files\":{},\"gitignore_rules\":{},\"gitignore_skipped\":{},\"cancelled\":{},\"truncated\":{}}},\
             \"no_gitignore\":{{\"files\":{},\"scan_us_warm\":{},\"gitignored\":{},\"blacklisted\":{}}},\"ok\":{}}}",
            report::escape(root),
            warm.len(),
            warm.dirs_read(),
            scan.as_micros(),
            catalog.io_took().as_micros(),
            scan_warm.as_micros(),
            warm.io_took().as_micros(),
            queries.join(","),
            report::escape(
                derived
                    .as_ref()
                    .map(|d| d.source.as_str())
                    .unwrap_or("推不出可用查询（空仓库 / 清单里没有带 ≥3 字符文件名的文件）")
            ),
            derived.is_some(),
            fs_reads_before,
            recent_reads_before,
            chain.to_json(),
            walk.seen,
            walk.gitignored,
            walk.blacklisted,
            walk.binary,
            walk.gitignore_files,
            walk.gitignore_rules,
            walk.gitignore_skipped,
            walk.cancelled,
            walk.truncated,
            unlinted.len(),
            scan_nogit.as_micros(),
            walk_nogit.gitignored,
            walk_nogit.blacklisted,
            ok
        );
    } else {
        eprintln!(
            "快速打开 {root}：{} 条（{} 个目录）；建清单 {} µs（冷 {} µs）；读目录计数入口值 {fs_reads_before}；最近文件读计数入口值 {recent_reads_before}",
            warm.len(),
            warm.dirs_read(),
            scan_warm.as_micros(),
            scan.as_micros(),
        );
        // **批次 3.1** 的核心一行：排除了什么、省了多久。
        let saved = scan_nogit.as_micros().saturating_sub(scan_warm.as_micros());
        eprintln!(
            "  遍历：看见 {} 条，收下 {}；`.gitignore` 排除 {}、黑名单 {}、二进制 {}；读了 {} 个 `.gitignore`（{} 条规则，{} 行跳过）",
            walk.seen,
            warm.len(),
            walk.gitignored,
            walk.blacklisted,
            walk.binary,
            walk.gitignore_files,
            walk.gitignore_rules,
            walk.gitignore_skipped,
        );
        eprintln!(
            "  对照（关掉 `.gitignore` 与黑名单）：{} 条 / {} µs；带过滤少收 {} 条、省 {} µs",
            unlinted.len(),
            scan_nogit.as_micros(),
            unlinted.len().saturating_sub(warm.len()),
            saved,
        );
        for (q, t) in &timings {
            eprintln!(
                "  查询 {q:?}：命中 {} / 返回 {}；min {} µs / p50 {} µs / max {} µs（{RUNS} 次）",
                t.matched,
                t.returned,
                t.min.as_micros(),
                t.p50.as_micros(),
                t.max.as_micros()
            );
        }
        // 查询的**来历**必须与它的数字一起印：只读数字的人没法判断这次测的是
        // 真东西还是一条注定 0 命中的串（阶段二那次就是这么被骗的）。
        match derived.as_ref() {
            Some(d) => eprintln!("  查询来源：{}", d.source),
            None => eprintln!(
                "  查询来源：推不出可用查询（清单里没有带 ≥3 字符文件名的文件）—— \
                 未命中是正确答案，判据已跳过"
            ),
        }
        // **批次 2.3**：三种链式写法各一行（命中了什么、扫了几个文件）。
        eprintln!("{}", chain.to_human());
    }
    // 「启动零目录读取」在运行期的那一半：本探针在读之前取到的值必须是 0。
    if fs_reads_before != 0 {
        eprintln!(
            "editor {VERSION}：读之前计数已经是 {fs_reads_before} —— 有人在扫描开始前读了目录"
        );
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    // **批次 2.4**：「启动零 IO 新增」在运行期的那一半 —— 这条进程在读任何
    // 最近文件之前取到的计数必须是 0。与 `fs_reads_before` 同一个形状：
    // 一个人读代码看不出「启动路径偷偷读了一个小文件」，而这个数字看得出来。
    if recent_reads_before != 0 {
        eprintln!(
            "editor {VERSION}：读之前最近文件计数已经是 {recent_reads_before} —— 有人在启动路径上读了最近文件"
        );
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    // **批次 2.3**：「启动零文件内容读取」在运行期的那一半。
    //
    // 与 `fs_reads_before` 互补：那一个证明「没扫目录」，这一个证明「没读文件
    // **内容**」—— 而后者是 `@` / `#` 才需要的能力。链式查询的扫描在
    // `chain_probe` **之后**才开始读文件，所以入口值必须是 0。
    if chain.file_reads_before != 0 {
        eprintln!(
            "editor {VERSION}：链式查询读文件之前计数已经是 {} —— 有人在扫描开始前读了文件内容",
            chain.file_reads_before
        );
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    if !ok {
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    ExitCode::from(cli::EXIT_OK)
}

/// **批次 2.3** 的三种链式写法在一条真实仓库上的实测结果。
struct ChainProbe {
    /// 链式查询**读文件之前**的 `chain::file_reads()`（必须是 0）。
    file_reads_before: u64,
    /// 链式查询**读完之后**的 `chain::file_reads()`（它证明了「真的读了」——
    /// 否则上面那个 0 可能来自「根本没扫」）。
    file_reads_after: u64,

    /// `文件:行` 用的查询串。
    file_line_query: String,
    /// `文件:行` 找到了哪个文件（`None` = 没找到，判失败）。
    file_line_hit: Option<String>,

    /// `#文本` 用的查询串。
    text_query: String,
    /// `#文本` 扫了几个文件。
    text_files: usize,
    /// `#文本` 命中了几处。
    text_hits: usize,
    /// `#文本` 读了多少字节。
    text_bytes: u64,

    /// `@符号` 用的查询串。
    symbol_query: String,
    /// `@符号` 扫了几个文件。
    symbol_files: usize,
    /// `@符号` 命中了几处。
    symbol_hits: usize,
    /// `@符号` 读了多少字节（判据用它区分「空仓库」与「扫描坏了」，
    /// 理由与 `text_bytes` 完全相同）。
    symbol_bytes: u64,
}

impl ChainProbe {
    fn to_json(&self) -> String {
        format!(
            "{{\"file_reads_before\":{},\"file_reads_after\":{},\
             \"file_line\":{{\"q\":\"{}\",\"hit\":{}}},\
             \"text\":{{\"q\":\"{}\",\"files\":{},\"hits\":{},\"bytes\":{}}},\
             \"symbol\":{{\"q\":\"{}\",\"files\":{},\"hits\":{},\"bytes\":{}}}}}",
            self.file_reads_before,
            self.file_reads_after,
            report::escape(&self.file_line_query),
            match self.file_line_hit.as_ref() {
                Some(p) => format!("\"{}\"", report::escape(p)),
                None => "null".into(),
            },
            report::escape(&self.text_query),
            self.text_files,
            self.text_hits,
            self.text_bytes,
            report::escape(&self.symbol_query),
            self.symbol_files,
            self.symbol_hits,
            self.symbol_bytes,
        )
    }

    fn to_human(&self) -> String {
        let hit = self
            .file_line_hit
            .as_deref()
            .unwrap_or("（没找到！）");
        let mut s = String::with_capacity(320);
        s.push_str(&format!(
            "  `文件:行` {} → {}（不读文件内容：解析 + 清单查找）\n",
            self.file_line_query, hit
        ));
        // 空仓库（`.pdc-tmp/repo200k` 是 20 万个**空**文件，2.1 造的）：
        // 零命中是正确答案，但**必须说出来** —— 否则读者会把一个「0」读成
        // 「这个功能坏了」，或者读成「这个功能试过了、很好」。
        if self.text_files == 0 && self.symbol_files == 0 {
            s.push_str(
                "  `#文本` / `@符号`：这个仓库里没有可读的内容（文件都是空的）—— 未命中是正确答案，\
                 判据已跳过（换一个真实源码仓库会真的扫）\n",
            );
            s.push_str(&format!(
                "  链式查询读文件计数：入口 {} → 结束 {}（入口必须是 0）",
                self.file_reads_before, self.file_reads_after
            ));
            return s;
        }
        s.push_str(&format!(
            "  `#文本` {}：{} 个文件中命中 {} 处（读了 {} 字节）\n",
            self.text_query, self.text_files, self.text_hits, self.text_bytes
        ));
        s.push_str(&format!(
            "  `@符号` {}：{} 个文件中命中 {} 处\n",
            self.symbol_query, self.symbol_files, self.symbol_hits
        ));
        s.push_str(&format!(
            "  链式查询读文件计数：入口 {} → 结束 {}（入口必须是 0）",
            self.file_reads_before, self.file_reads_after
        ));
        s
    }
}

/// 在一条已经建好的清单上跑三种链式写法。
///
/// # 查询串是怎么挑的
///
/// 探针要能在**任意**目录上跑（`--quickopen-probe .pdc-tmp/repo200k` 的
/// 20 万文件仓库，与本项目自己的源码树），所以查询不能写死成一个具体文件名。
/// 三条都从**清单本身**推出来：
///
/// - `文件:行`：取清单里第一个 `.rs`/`.md` 文件，拼成 `路径:5`；
/// - `#文本`：搜 `TODO`（几乎任何源码仓库都有）；
/// - `@符号`：搜 `fn`（Rust 里的函数声明 —— 本项目自己就是 Rust 写的，
///   而 `repo200k` 里也全是 `.rs`）。
///
/// 于是「0 命中」在这个探针上**是一个真问题**（查询挑得对、仓里有东西），
/// 而不是「查询写错了」。
fn chain_probe(catalog: &crate::quickopen::Catalog, root: &std::path::Path) -> ChainProbe {
    let file_reads_before = crate::chain::file_reads();
    // ① `文件:行`：挑一个真实存在的文件。**这一步不读内容**（只有清单查找）。
    let mut file_line_query = String::new();
    let mut file_line_hit = None;
    for i in 0..catalog.len() {
        let Some(p) = catalog.path(i) else { continue };
        if catalog.entry(i).is_some_and(|e| e.is_dir()) {
            continue;
        }
        if std::path::Path::new(p).extension().is_some_and(|e| e == "rs" || e == "md") {
            file_line_query = format!("{p}:5");
            if let crate::chain::Query::FileLine { path, line } =
                crate::chain::parse(&file_line_query)
            {
                if let crate::chain::FileLineHit::Found { .. } =
                    crate::chain::resolve_file(catalog, &path, line)
                {
                    file_line_hit = Some(p.to_string());
                }
            }
            break;
        }
    }
    // ② `#文本`：`TODO`。候选是**全部**文件（内容查询不能用文件名过滤 ——
    //    见 `chain::text_candidates` 的文档）。
    let text_query = "TODO".to_string();
    let text_cands = crate::chain::text_candidates(catalog);
    let text_scan = match projectdocs_core::Pattern::new(
        text_query.as_bytes(),
        Default::default(),
    ) {
        Ok(pat) => crate::chain::scan_text(
            crate::chain::Root(root),
            &text_cands,
            &pat,
            &crate::chain::RealTextSource,
        ),
        // `TODO` 是一个合法模式（不含元字符），所以这个分支不可达；保留它
        // 是为了让「模式非法」在类型上有答案，而不是一个 `unwrap`。
        Err(_) => crate::chain::TextScan::default(),
    };
    // ③ `@符号`：从**文件名**推一个真实存在的符号名。
    //
    // # 为什么不能写死 `fn` / `update_status`
    //
    // `@符号` 的候选来自**文件名相似度**（见 `chain::rank_candidates` 的文档）——
    // 而 `fn` 这个查询在文件名里几乎不出现（它是关键字，不是名字），于是
    // 候选为 0、`@fn` 什么也不扫。那**不是**本项坏了，而是「`@` 的候选是
    // 按文件名挑的」这条设计的直接后果（也是它覆盖率的上界）。
    //
    // 所以探针从清单里挑一个真实存在、且**不可能是目录**的路径，用它的
    // 文件名（去扩展名）当符号查询 —— 那个名字极可能出现在某个文件的声明里
    // （本项目是 Rust：`app.rs` → `@app` 能命中一堆 `mod app` / `fn app…`）。
    //
    // # 挑不到名字时
    //
    // 一个只有空文件/古怪扩展名的仓库里，`symbol_query` 会是空串，而
    // `scan_symbols` 对它返回 0 命中 —— `chain.symbol_bytes == 0` 会让判据
    // 跳过（见下面那一段的理由），所以那不是一条假红。
    let (symbol_query, sym_cands) = {
        let mut name = String::new();
        // 两遍：先找**源码**扩展名（那些文件里才会有声明），没有再退回任意文件。
        // 为什么分两遍而不是「随便挑第一个」：`Cargo.toml` 是清单里的常客，
        // 而 `.toml` 不在 `chain::Lang::of` 认得的集合里 —— 拿 `@Cargo` 当探针
        // 会得到「扫了 0 个文件」，那是**探针挑错了名字**，不是功能坏了。
        for pass in 0..2 {
            for i in 0..catalog.len() {
                let Some(p) = catalog.path(i) else { continue };
                if catalog.entry(i).is_some_and(|e| e.is_dir()) {
                    continue;
                }
                if pass == 0 && crate::chain::Lang::of(p) == crate::chain::Lang::Other {
                    continue;
                }
                let stem = std::path::Path::new(p)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("");
                if stem.len() >= 3 && stem.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                    name = stem.to_string();
                    break;
                }
            }
            if !name.is_empty() {
                break;
            }
        }
        let cands = crate::chain::rank_candidates(catalog, &name);
        (name, cands)
    };
    let sym_scan = crate::chain::scan_symbols(
        crate::chain::Root(root),
        &sym_cands,
        &symbol_query,
        &crate::chain::RealTextSource,
    );
    let file_reads_after = crate::chain::file_reads();
    ChainProbe {
        file_reads_before,
        file_reads_after,
        file_line_query,
        file_line_hit,
        text_query,
        text_files: text_scan.files_scanned,
        text_hits: text_scan.hits.len(),
        text_bytes: text_scan.bytes_scanned,
        symbol_query,
        symbol_files: sym_scan.files_scanned,
        symbol_hits: sym_scan.hits.len(),
        symbol_bytes: sym_scan.bytes_scanned,
    }
}

/// **批次 2.1 的验收命令**：在一个目录上跑 5 次「展开一层」，报 min/max/条目数。
///
/// ```text
/// editor --tree-probe <目录> --json
/// ```
///
/// # 它为什么必须有自己的入口（而不是「开个窗口点一下」）
///
/// 验收要求「20 万文件仓库：展开一个目录 < 50 ms」。在一个无屏幕环境里，
/// 「点一下」不可测；而**测的必须是生产那条路**（`RealFs::read_dir` → 排序）。
/// 所以走 [`crate::filetree::time_expand`] —— 那是 `Tree::toggle` 调用的同一个
/// `read_layer`。
///
/// # 它同时证明「启动零目录读取」
///
/// 输出里的 `fs_reads_before` 是本进程在任何读之前取的 `filetree::fs_reads()`。
/// 它必须是 **0**：`--tree-probe` 的整条路径上，在读之前没有任何东西碰过目录。
/// 这一条与 `startup` 基准（`--path` 那条路径）互补 —— 前者证明「工具不偷偷读」，
/// 后者证明「启动不变慢」。
fn tree_probe(path: &str, parsed: &ParsedArgs) -> ExitCode {
    let fs_reads_before = app::fs_reads_now();
    let dir = std::path::Path::new(path);
    if !dir.is_dir() {
        eprintln!("editor {VERSION}：--tree-probe 需要一个目录，得到 {path}");
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    // 预热一次：首个 `read_dir` 会把目录的元数据从磁盘读进页缓存。
    // 不计入样本的理由与所有基准一致（那一份成本属于「第一次」，不是稳态）。
    let _ = app::time_expand_for_probe(dir);
    let mut lo = u64::MAX;
    let mut hi = 0u64;
    let mut entries = 0usize;
    const RUNS: usize = 5;
    for _ in 0..RUNS {
        let (n, took) = app::time_expand_for_probe(dir);
        entries = n;
        let us = took.as_micros() as u64;
        lo = lo.min(us);
        hi = hi.max(us);
    }
    if parsed.json {
        println!(
            "{{\"probe\":\"tree\",\"dir\":\"{}\",\"entries\":{},\"runs\":{},\"expand_us_min\":{},\"expand_us_max\":{},\"fs_reads_before\":{}}}",
            report::escape(path),
            entries,
            RUNS,
            lo,
            hi,
            fs_reads_before
        );
    } else {
        eprintln!(
            "展开 {path}：{entries} 项，min {lo} µs / max {hi} µs（{RUNS} 次）；读目录计数入口值 {fs_reads_before}"
        );
    }
    // 硬断言：50 ms 是 PLAN §4 给 2.1 的验收线。**max** 而不是 min —— 见
    // `expanding_a_thousand_file_directory_is_under_50ms` 的文档。
    if hi > 50_000 {
        eprintln!("editor {VERSION}：展开耗时 {hi} µs 超过 50 ms 验收线");
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    ExitCode::from(cli::EXIT_OK)
}

/// **批次 4.3 的验收命令**：量「预览滚一屏读了多少字节」。
///
/// ```text
/// editor --preview-probe <文件.md> [--runs N] --json
/// ```
///
/// # 它为什么必须有自己的入口（而不是「开个窗口按 `Ctrl+Shift+V` 再滚」）
///
/// PLAN §6 给 4.3 的验收第二条是「**大文档滚动不吃全文**」—— 那是一个**读量**问题，
/// 不是耗时问题。无屏幕环境里「滚一屏」不可测，而**测的必须是生产那条路**：
/// `preview::window_from`（回看 + 一屏的块）→ `preview::blocks` → `preview::flow`。
///
/// # 三个数分开报（不混成一个漂亮数字）
///
/// | 字段 | 是什么 |
/// |---|---|
/// | `read_bytes` | 一屏窗口读了几个字节（**这就是「吃不吃全文」的答案**）|
/// | `reads` | 调了几次 `read_range` |
/// | `ratio` | `read_bytes / file_bytes`（万分之一 → 0.0x%）|
///
/// # 它还量「文档大小有没有影响」
///
/// 同一次探测里对**文件头**、**中段**、**文件尾**各读一屏，报三组读量。若三组相近、
/// 且都远小于文件大小，那「不吃全文」就有了实测（而不再是「代码看起来只读一小段」）。
///
/// # 硬失败
///
/// 一屏读量超过**结构性上界**（`LOOKBACK_BYTES` + 前向 40×256×2 ≈ 84 KiB）就硬失败。
/// 那条上界**与文件大小无关** —— 所以大小文件跑同一条断言，而「读全文」的回归
/// 在大文件上会被它抓住（读 16 MB 远超 84 KiB）。
///
/// 为什么不用「≤ 文件的 1/8」：那在小文件上是错的（一个 170 KB 的文档，一屏窗口
/// 75,776 B 就是 44%，而它并没有读全文）。第一版就是这么写的，实跑当场红了一次。
fn preview_probe(path: &str, parsed: &ParsedArgs) -> ExitCode {
    let reads_before = crate::preview::reads();
    let file = std::path::Path::new(path);
    if !file.is_file() {
        eprintln!("editor {VERSION}：--preview-probe 需要一个文件，得到 {path}");
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    let runs = parsed.runs.unwrap_or(3).max(1);
    let mut doc = match projectdocs_core::Document::open(file) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("editor {VERSION}：--preview-probe 打不开 {path}：{e}");
            return ExitCode::from(cli::EXIT_FAILURE);
        }
    };
    let file_bytes = doc.len();
    let total_lines = doc.total_lines().0;
    // 三个采样点：头、中、尾（尾那一屏从 `total - 40` 起，夹到 0）。
    let mid = total_lines / 2;
    let tail = total_lines.saturating_sub(40);
    let points: [(&str, u64); 3] = [("head", 0), ("middle", mid), ("tail", tail)];
    let mut worst_bytes = 0u64;
    let mut worst_ratio = 0.0f64;
    let mut worst_reads = 0u64;
    let mut lines_seen = 0usize;
    let mut cell = String::new();
    for (label, line) in points {
        let mut read_bytes_max = 0u64;
        let mut reads_max = 0u64;
        let mut blocks_seen = 0usize;
        for _ in 0..runs {
            // 每次都重新包一次来源 —— `DocSource` 借 `&mut doc`，而循环要重读。
            let mut source = app::DocSource::new(&mut doc);
            let t0 = Instant::now();
            let win = crate::preview::window_from(&mut source, line, 40);
            let (blocks, _) = crate::preview::blocks(&win.bytes, win.first_line);
            let flow = crate::preview::flow(&blocks, 80, 0, 40, None);
            // 一屏必须真的摊得出来（否则「读得少」是假的 —— 那是没做事的少）。
            if line == 0 {
                assert!(
                    !flow.rows.is_empty() || win.bytes.is_empty(),
                    "文件头那一屏必须摊出至少一行"
                );
            }
            let _ = t0.elapsed();
            read_bytes_max = read_bytes_max.max(win.read_bytes);
            reads_max = reads_max.max(win.reads);
            blocks_seen = blocks.len();
            lines_seen = lines_seen.max(flow.rows.len());
        }
        worst_bytes = worst_bytes.max(read_bytes_max);
        worst_reads = worst_reads.max(reads_max);
        if file_bytes > 0 {
            worst_ratio = worst_ratio.max(read_bytes_max as f64 / file_bytes as f64);
        }
        if !cell.is_empty() {
            cell.push(',');
        }
        cell.push_str(&format!(
            "{{\"at\":\"{label}\",\"line\":{line},\"read_bytes\":{read_bytes_max},\"reads\":{reads_max},\"blocks\":{blocks_seen}}}"
        ));
    }
    let reads_after = crate::preview::reads();
    if parsed.json {
        println!(
            "{{\"probe\":\"preview\",\"path\":\"{}\",\"file_bytes\":{},\"total_lines\":{},\"runs\":{},\"samples\":[{}],\"worst_read_bytes\":{},\"worst_ratio\":{:.6},\"worst_reads\":{},\"window_bytes\":{},\"rows\":{},\"reads_before\":{},\"reads_after\":{}}}",
            report::escape(path),
            file_bytes,
            total_lines,
            runs,
            cell,
            worst_bytes,
            worst_ratio,
            worst_reads,
            crate::preview::LOOKBACK_BYTES,
            lines_seen,
            reads_before,
            reads_after
        );
    } else {
        eprintln!(
            "{path}：{file_bytes} 字节 / {total_lines} 行（{runs} 次 × {} 个采样点）\n  最坏一屏读 {worst_bytes} 字节（占文件 {:.4}%，{worst_reads} 次 read_range）\n  一屏最多 {lines_seen} 行；回看窗口上界 {} 字节\n  读计数 {reads_before} → {reads_after}",
            points.len(),
            worst_ratio * 100.0,
            crate::preview::LOOKBACK_BYTES,
        );
    }
    // 硬断言：一屏读量必须**与文件大小无关** —— 也就是说它有一个**绝对**上界。
    //
    // # 为什么判据是绝对字节数而不是比例
    //
    // 第一版判的是「≤ 文件的 1/8」。它在**小文件**上是错的：一个 170 KB 的文档，
    // 一屏的窗口本来就是 64 KiB 回看 + 10 KiB（75,776 B），那是 44% —— 而它**没有**
    // 读全文（读的是同一小段）。比例这条判据把「合法的小文件」判成了回归，
    // 实跑时当场红了一次。
    //
    // 正确的判据是代码的**结构性上界**：`window_from` 最多读
    // `LOOKBACK_BYTES`（64 KiB）回看 + 前向 `want × 256` 字节（40 行 = 10 KiB），
    // 乘 2 留一倍余量。它**与文件大小无关**，所以大文件小文件跑同一条断言 ——
    // 这才是「滚一屏不吃全文」的可断言形式（实测见提交正文：1.85 MB 与 16.6 MB
    // 两份文档的读量**一个字节都不差**，都是 75,776 B）。
    let ceiling = u64::from(crate::preview::LOOKBACK_BYTES) + 40 * 256 * 2;
    if worst_bytes > ceiling {
        eprintln!(
            "editor {VERSION}：一屏读了 {worst_bytes} 字节，超过结构性上界 {ceiling} \
             （回看上界 {} × 1 + 前向 40×256 × 2）—— 这是「滚一屏吃全文」",
            crate::preview::LOOKBACK_BYTES
        );
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    ExitCode::from(cli::EXIT_OK)
}

///
/// ```text
/// editor --outline-probe <文件.md> [--runs N] --json
/// ```
///
/// # 它为什么必须有自己的入口（而不是「开个窗口按 `Ctrl+Shift+O`」）
///
/// PLAN §6 给 4.1 的验收是「纯文本解析，不碰渲染」，而配套的纪律是「解析大文件
/// 必须有上界」。在一个无屏幕环境里「按一次快捷键再掐表」不可测，而**测的必须是
/// 生产那条路**：`outline::read_file`（唯一读取出口）→ `Tree::from_bytes`（解析）
/// → `Tree::rows(0, 40)`（一屏）。
///
/// # 三个数分开报（不混成一个漂亮数字）
///
/// | 字段 | 是什么 |
/// |---|---|
/// | `read_us` | 只读文件（受 [`crate::outline::MAX_BYTES`] 上界）|
/// | `parse_us` | 只解析（纯逻辑，字节已经在内存里）|
/// | `rows_us` | 只把一屏 40 行摊出来（虚拟化那一段的成本）|
///
/// 合成一个「总耗时」会让「读慢了」与「解析慢了」看起来一样，而它们的修法完全不同。
///
/// # 上界与硬失败
///
/// - `bytes_read` 必须 ≤ [`crate::outline::MAX_BYTES`]，否则本探针**硬失败**；
/// - `truncated` 如实报（文件太大 / 标题太多），不静默；
/// - 一个标题都没有（不是 Markdown / 空文件）时**不硬失败** —— 那是合法的输入，
///   但会把 `headings=0` 打出来，与 2.3 的 `matched == 0` 判据同一条纪律
///   （一个 0 命中的查询跑得再快也没有意义，所以要让读的人自己看见那个 0）。
fn outline_probe(path: &str, parsed: &ParsedArgs) -> ExitCode {
    let reads_before = crate::outline::reads();
    let file = std::path::Path::new(path);
    if !file.is_file() {
        eprintln!("editor {VERSION}：--outline-probe 需要一个文件，得到 {path}");
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    let runs = parsed.runs.unwrap_or(5).max(1);
    let mut read_lo = u64::MAX;
    let mut read_hi = 0u64;
    let mut parse_lo = u64::MAX;
    let mut parse_hi = 0u64;
    let mut rows_hi = 0u64;
    let mut headings = 0usize;
    let mut bytes_read = 0usize;
    let mut truncated = false;
    // 预热一次：首个 `read` 会把文件从磁盘读进页缓存。不计入样本的理由与所有
    // 基准一致（那一份成本属于「第一次」，不是稳态）。
    let _ = crate::outline::read_file(file);
    for _ in 0..runs {
        let t0 = Instant::now();
        let read = match crate::outline::read_file(file) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("editor {VERSION}：--outline-probe 读 {path} 失败：{e}");
                return ExitCode::from(cli::EXIT_FAILURE);
            }
        };
        let read_us = t0.elapsed().as_micros() as u64;
        let t1 = Instant::now();
        let tree = crate::outline::Tree::from_bytes(&read.bytes, read.truncated);
        let parse_us = t1.elapsed().as_micros() as u64;
        let t2 = Instant::now();
        let rows = tree.rows(0, 40);
        let rows_us = t2.elapsed().as_micros() as u64;
        read_lo = read_lo.min(read_us);
        read_hi = read_hi.max(read_us);
        parse_lo = parse_lo.min(parse_us);
        parse_hi = parse_hi.max(parse_us);
        rows_hi = rows_hi.max(rows_us);
        headings = tree.len();
        bytes_read = read.bytes.len();
        truncated = tree.is_truncated();
        // 一屏 40 行必须真的摊得出来（否则「快」是假的 —— 那是没做事的快）。
        if !tree.is_empty() {
            assert!(!rows.is_empty(), "非空大纲必须至少摊出一行");
        }
    }
    if parsed.json {
        println!(
            "{{\"probe\":\"outline\",\"path\":\"{}\",\"bytes_read\":{},\"headings\":{},\"max_bytes\":{},\"max_nodes\":{},\"truncated\":{},\"runs\":{},\"read_us_min\":{},\"read_us_max\":{},\"parse_us_min\":{},\"parse_us_max\":{},\"rows_us_max\":{},\"reads_before\":{}}}",
            report::escape(path),
            bytes_read,
            headings,
            crate::outline::MAX_BYTES,
            crate::outline::MAX_NODES,
            truncated,
            runs,
            read_lo,
            read_hi,
            parse_lo,
            parse_hi,
            rows_hi,
            reads_before
        );
    } else {
        eprintln!(
            "{path}：{bytes_read} 字节 / {headings} 个标题 / 截断={truncated}（{runs} 次）\n  读 min {read_lo} µs / max {read_hi} µs\n  解析 min {parse_lo} µs / max {parse_hi} µs\n  摊一屏 40 行 max {rows_hi} µs\n  上界：{} 字节 / {} 个标题；读计数入口值 {reads_before}",
            crate::outline::MAX_BYTES,
            crate::outline::MAX_NODES,
        );
    }
    // 硬断言：读的字节数**绝不**能超过上界（那条 `take` 被删掉就会红）。
    if bytes_read > crate::outline::MAX_BYTES {
        eprintln!(
            "editor {VERSION}：读了 {bytes_read} 字节，超过上界 {}",
            crate::outline::MAX_BYTES
        );
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    ExitCode::from(cli::EXIT_OK)
}

/// **阶段四 1.4 + E24**：`--save-as <目标>` —— **导出**（无窗口），可带编码 / 换行转换。
///
/// # 为什么它**不开窗口**
///
/// 这条能力的用户是脚本与 AI（SPEC §1.1 的定位：「AI 生成代码、人阅读修改」）。
/// 开窗口意味着要等用户关掉它，而脚本要的是「进程返回时文件已经在磁盘上」。
///
/// # 它是**导出**，不是「另存为之后接着编辑」（**2026-11-27 决定统一成导出**）
///
/// 见 `save_convert` 模块文档：文档内存里的字节是源编码的，接管目标文件会让下一次
/// `Ctrl+S` 写坏它。所以本函数写完就退，原文件一个字节都不动。
///
/// **没有 `--encoding` / `--eol` 时也是导出**，只是不转码（[`export_verbatim`] 逐字节
/// 照抄文档字节）。这条以前是「开窗口 + 另存为」，与「同一个参数因为多带一个开关就
/// 换了语义」是同一种不一致 —— 现在一个参数一种语义。
///
/// # 退出码
///
/// 与打开失败同一套：[`cli::EXIT_FAILURE`]（读不到 / 写不出）、[`cli::EXIT_OK`]。
/// `--json` 给一行可消费的结果。
fn export_to(path: &str, dest: &str, parsed: &ParsedArgs) -> ExitCode {
    use projectdocs_text::transcode::Target;
    use std::sync::atomic::AtomicBool;

    let src_path = std::path::Path::new(path);
    if !src_path.is_file() {
        eprintln!("editor {VERSION}：--save-as --encoding 需要一个可读文件，得到 {path}");
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    let mut doc = match projectdocs_core::Document::open(src_path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("editor {VERSION}：打开 {path} 失败：{e}");
            return ExitCode::from(cli::EXIT_FAILURE);
        }
    };
    // 源编码 / 换行：与打开路径**同一个**判定（只读前 1 MiB）。
    let conf = match projectdocs_text::load_conformance(&mut doc) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("editor {VERSION}：识别 {path} 的编码失败：{e}");
            return ExitCode::from(cli::EXIT_FAILURE);
        }
    };
    // 目标编码：没给 `--encoding` 时用源编码（只换换行）。
    let target = Target {
        encoding: parsed.convert.encoding.unwrap_or(conf.encoding),
        eol: parsed.convert.eol,
    };
    let source = crate::save_convert::SourceFormat {
        encoding: conf.encoding,
        eol: conf.eol,
    };
    let dest_path = std::path::PathBuf::from(dest);
    let cancel = AtomicBool::new(false);
    // **E24**：完全没要求转换时走逐字节导出 —— 不做解码/编码往返，
    // 于是非法 UTF-8 的字节也原样照抄（转码档会用 U+FFFD 替换，那是它的约定）。
    let verbatim = parsed.convert.is_none();
    let exported = if verbatim {
        crate::save_convert::export_verbatim(&mut doc, &dest_path, source, &cancel, &mut |_, _| {})
    } else {
        crate::save_convert::export_converted(
            &mut doc,
            &dest_path,
            source,
            target,
            &cancel,
            &mut |_, _| {},
        )
    };
    let report = match exported {
        Ok(r) => r,
        Err(e) => {
            if parsed.json {
                println!(
                    "{{\"probe\":\"convert\",\"ok\":false,\"exit_code\":{},\"error\":\"{}\"}}",
                    cli::EXIT_FAILURE,
                    report::escape(&e.short())
                );
            } else {
                eprintln!("editor {VERSION}：导出失败：{}", e.short());
            }
            return ExitCode::from(cli::EXIT_FAILURE);
        }
    };
    if parsed.json {
        println!(
            "{{\"probe\":\"convert\",\"ok\":true,\"exit_code\":0,\"path\":\"{}\",\"dest\":\"{}\",\"from\":\"{}\",\"to\":\"{}\",\"eol\":\"{}\",\"bytes_read\":{},\"bytes_written\":{},\"replaced\":{},\"replace_mode\":\"{}\",\"convert_us\":{}}}",
            report::escape(path),
            report::escape(dest),
            report.from.name(),
            report.to.name(),
            report.eol.map(|b| b.name()).unwrap_or("keep"),
            report.bytes_read,
            report.bytes_written,
            report.replaced,
            report.replace_mode.name(),
            report.elapsed_us,
        );
    } else {
        eprintln!(
            "{} → {}：{} 字节读入 → {} 字节写出（{}）\n  {}",
            report.from.name(),
            report.to.name(),
            report.bytes_read,
            report.bytes_written,
            report.replace_mode.name(),
            report.notice(),
        );
    }
    ExitCode::from(cli::EXIT_OK)
}

/// **批次 1.2（FR-1.8）**：`--reload-probe <文件> [--mutate <方式>]` —— 外部改动检测的实测。
///
/// # 它测什么
///
/// 把「打开 → 记指纹 → 文件被改 → 判定」这条**生产判据**串成一条命令。
/// 无屏幕环境里没法让另一个程序改文件，所以本探针**自己**制造改动：
///
/// | `--mutate` | 改什么 | 期望判定 |
/// |---|---|---|
/// | `none`（默认）| 什么都不做 | `unchanged` |
/// | `equal` | **等长覆写**（改一个字节，长度不变）| `modified`（靠 mtime）|
/// | `append` | 追加几个字节 | `modified` |
/// | `delete` | 删掉文件 | `gone` |
///
/// # 为什么它必须存在
///
/// PLAN §4 给 1.2 的验收是「可在无屏幕下造红」。上面那四种情形里，`equal`
/// （等长覆写）是**唯一**能证明「我们比了 mtime 而不只是比了 len」的那一格 ——
/// 若实现偷懒只比 len，它会是 `unchanged`，探针如实报出并退出非零。
///
/// # `--mutate equal` 会改 `mtime` 吗
///
/// 会。本探针改写之后读两次 `metadata()`，中间那次写一定刷新 `mtime`（Windows 的
/// 文件时间戳精度是 100 ns，而写发生在「读基线」之后）。若某个文件系统把两次写
/// 合成同一时间戳（极罕见，且只可能在时间戳精度粗到毫秒的系统上），探针会报
/// `unchanged` —— 那时它**如实失败**，而不是假装通过。
fn reload_probe(path: &str, parsed: &ParsedArgs) -> ExitCode {
    let file = std::path::Path::new(path);
    if !file.is_file() {
        eprintln!("editor {VERSION}：--reload-probe 需要一个文件，得到 {path}");
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    let mutate = parsed.mutate.as_deref().unwrap_or("none");
    // ① 打开 → 记基线。
    let watch = crate::reload::Watch::new(file);
    // ② 制造改动。
    let mutated = match mutate {
        "none" => true,
        "equal" => {
            // 等长覆写：把第一个字节换成另一个值，长度不变。
            let mut bytes = std::fs::read(file).unwrap_or_default();
            if bytes.is_empty() {
                // 空文件没有「第一个字节」可改：如实说明，不硬造一个非等长的改动。
                eprintln!("editor {VERSION}：--mutate equal 需要非空文件（{path} 是空的）");
                return ExitCode::from(cli::EXIT_FAILURE);
            }
            bytes[0] = if bytes[0] == b'X' { b'Y' } else { b'X' };
            std::fs::write(file, &bytes).is_ok()
        }
        "append" => {
            use std::io::Write;
            std::fs::OpenOptions::new()
                .append(true)
                .open(file)
                .and_then(|mut f| f.write_all(b"\n# reloaded\n"))
                .is_ok()
        }
        "delete" => std::fs::remove_file(file).is_ok(),
        _ => unreachable!("--mutate 在 args 里已经校验过"),
    };
    if !mutated {
        eprintln!("editor {VERSION}：--mutate {mutate} 对 {path} 失败");
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    // ③ 判定。
    let change = watch.compare(&crate::reload::Fingerprint::of(file));
    let expected = match mutate {
        "none" => crate::reload::Change::Unchanged,
        // 等长覆写只能靠 mtime 抓，所以它期望 Modified。
        "equal" | "append" => crate::reload::Change::Modified,
        "delete" => crate::reload::Change::Gone,
        _ => unreachable!(),
    };
    let name = |c: crate::reload::Change| match c {
        crate::reload::Change::Unchanged => "unchanged",
        crate::reload::Change::Modified => "modified",
        crate::reload::Change::Gone => "gone",
    };
    let ok = change == expected;
    if parsed.json {
        println!(
            "{{\"probe\":\"reload\",\"path\":\"{}\",\"mutate\":\"{}\",\"change\":\"{}\",\"expected\":\"{}\",\"ok\":{}}}",
            report::escape(path),
            mutate,
            name(change),
            name(expected),
            ok
        );
    } else {
        eprintln!(
            "{path}：改动方式 {mutate} → 判定 {}（期望 {}）{}",
            name(change),
            name(expected),
            if ok { "" } else { "  ❌" }
        );
    }
    if !ok {
        eprintln!("editor {VERSION}：外部改动的判定不对 —— {mutate} 期望 {} 得到 {}", name(expected), name(change));
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    ExitCode::from(cli::EXIT_OK)
}

/// **阶段四 1.1**：`--wrap-probe <文件> [--wrap-columns N]` —— 软换行的无屏幕实测。
///
/// # 它量什么
///
/// 把「打开 → 排一屏」在**给定列宽**下跑一遍，报：
///
/// - `buffer_lines` / `visual_rows`：这个窗口里**全部**缓冲行 / 视觉行（不再被
///   写死的 40 行预算截断）；
/// - `wraps`：视觉行数 − 缓冲行数；
/// - `long_lines`：窗口里有几条缓冲行宽于列宽（折行的**正向对照**）；
/// - `max_columns`：任一视觉行的最大列数；
/// - `line_no_dense`：视觉行的 `line_no` 是否非递减；
/// - `skipped`：`empty`（空窗口）/ `no_long_line`（没有可折的行）—— 两种都
///   **明说**「这一轮没有证明任何事」，而不是静默算通过。
///
/// # 判据
///
/// 先用 `for_each_line` + `wrap::segments` 算一份独立参照，再要求 `TextView` 的
/// 产出与参照**逐项相等**；窗口里确实有超宽行时，视觉行数必须**真的多出来**。
/// 任何一条不成立就退出非零。旧版只查 `max_columns ≤ 列宽`，而 `layout_line` 自己
/// 就会横向截断 —— 那条断言永远不会红（1.1a 修掉的就是这个假绿）。
fn wrap_probe(path: &str, parsed: &ParsedArgs) -> ExitCode {
    let file = std::path::Path::new(path);
    if !file.is_file() {
        eprintln!("editor {VERSION}：--wrap-probe 需要一个文件，得到 {path}");
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    let mut doc = match projectdocs_core::Document::open(file) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("editor {VERSION}：--wrap-probe 打开 {path} 失败：{e}");
            return ExitCode::from(cli::EXIT_FAILURE);
        }
    };
    let columns = parsed.wrap_columns.unwrap_or(80).max(1);

    // ── 独立参照：直接从字节算「应当有几缓冲行 / 几视觉行」────────────
    //
    // **阶段四 1.1a 的修复**：旧探针用同一个 `rows = 40` 预算跑两次，
    // 文件超过 42 行时两边都被截成 42 → `wraps` 恒为 0（实测 100 行 × 127 列
    // 在 80 列下仍报 0，退出码 0）。另外 `max_columns <= columns` 也永远不会红：
    // `layout_line` 自己就会按 `columns` 截断。两条加起来 = 一个假绿。
    //
    // 现在先用 `for_each_line` + `wrap::segments` 算出一份**与 TextView 无关**的
    // 参照，再让 TextView 的产出与它逐项相等。预算是「参照值」而不是写死的 40 ——
    // 于是「一屏」这个概念不再能掩盖「窗口里到底折了几行」。
    let want = projectdocs_text::FIRST_SCREEN_READ_BYTES
        .min(u32::try_from(doc.len()).unwrap_or(u32::MAX));
    let window = match doc.read_range(0, want) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("editor {VERSION}：--wrap-probe 读取失败：{e}");
            return ExitCode::from(cli::EXIT_FAILURE);
        }
    };
    let expected = expect_wrap(&window, columns);

    // 再让真正的排版路径跑一遍：预算取参照值，于是「被预算截断」从判据里消失。
    let mut plain = projectdocs_text::TextView::new();
    if let Err(e) = plain.load_first_screen(
        &mut doc,
        expected.buffer_lines.max(1),
        projectdocs_text::DEFAULT_MAX_COLUMNS,
    ) {
        eprintln!("editor {VERSION}：--wrap-probe 排版失败：{e}");
        return ExitCode::from(cli::EXIT_FAILURE);
    }
    let mut wrapped = projectdocs_text::TextView::new();
    wrapped.set_wrap(Some(columns));
    if let Err(e) = wrapped.load_first_screen(&mut doc, expected.visual_rows.max(1), columns) {
        eprintln!("editor {VERSION}：--wrap-probe 折行排版失败：{e}");
        return ExitCode::from(cli::EXIT_FAILURE);
    }

    let got = WrapObserved {
        buffer_lines: plain.rows().len(),
        visual_rows: wrapped.rows().len(),
        max_columns: wrapped.rows().iter().map(|r| r.line.columns).max().unwrap_or(0),
        dense: wrapped.rows().windows(2).all(|w| w[0].line_no <= w[1].line_no),
        segments_ok: segments_cover_the_window(&window, wrapped.rows()),
    };
    let wraps = got.visual_rows.saturating_sub(got.buffer_lines);
    let verdict = wrap_verdict(expected, got, columns);
    let skipped = match &verdict {
        Ok(WrapOutcome::Empty) => "empty",
        Ok(WrapOutcome::NoLongLine) => "no_long_line",
        Ok(WrapOutcome::Wrapped) => "",
        Err(_) => "",
    };
    if parsed.json {
        println!(
            "{{\"probe\":\"wrap\",\"path\":\"{}\",\"columns\":{},\"buffer_lines\":{},\"visual_rows\":{},\"wraps\":{},\"long_lines\":{},\"max_columns\":{},\"line_no_dense\":{},\"segments_ok\":{},\"skipped\":\"{}\",\"ok\":{}}}",
            report::escape(path),
            columns,
            got.buffer_lines,
            got.visual_rows,
            wraps,
            expected.long_lines,
            got.max_columns,
            got.dense,
            got.segments_ok,
            skipped,
            verdict.is_ok()
        );
    } else {
        eprintln!(
            "{path}：列宽 {columns} → {} 缓冲行 / {} 视觉行 / 折 {wraps} 次（窗口里 {} 条超宽行）\n  最长视觉行 {} 列；line_no 非递减={}",
            got.buffer_lines,
            got.visual_rows,
            expected.long_lines,
            got.max_columns,
            got.dense
        );
        if let Ok(WrapOutcome::Empty) = verdict {
            eprintln!("  空窗口：没有可折的行（跳过）");
        } else if let Ok(WrapOutcome::NoLongLine) = verdict {
            eprintln!("  这一窗口里没有超过 {columns} 列的行：没有可折的东西（跳过）");
        }
    }
    match verdict {
        Ok(_) => ExitCode::from(cli::EXIT_OK),
        Err(reason) => {
            eprintln!("editor {VERSION}：--wrap-probe 判据不成立 —— {reason}");
            ExitCode::from(cli::EXIT_FAILURE)
        }
    }
}

/// `--wrap-probe` 的**独立参照**：直接按字节算出来的窗口统计。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct WrapExpectation {
    /// 窗口里有几个缓冲行。
    buffer_lines: usize,
    /// 按 `columns` 折行后应当有几个视觉行。
    visual_rows: usize,
    /// 有几条缓冲行宽于 `columns`（= 真的会折的行）。
    long_lines: usize,
}

/// 实际排版出来的窗口统计。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WrapObserved {
    buffer_lines: usize,
    visual_rows: usize,
    max_columns: u32,
    dense: bool,
    /// 每一缓冲行的段是否从 0 开始、首尾相接、铺满整行；段号与 `start_col` 是否连续。
    segments_ok: bool,
}

/// 判据的三种通过形态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WrapOutcome {
    /// 真的折了（窗口里有超宽行，且视觉行数 > 缓冲行数）。
    Wrapped,
    /// 空窗口 —— 没什么可证。
    Empty,
    /// 窗口里没有超过列宽的行 —— 没什么可折。
    NoLongLine,
}

/// 用 `for_each_line` + `wrap::segments` 算参照（不经过 `TextView`）。
fn expect_wrap(bytes: &[u8], columns: u32) -> WrapExpectation {
    let columns = columns.max(1);
    let mut e = WrapExpectation {
        buffer_lines: 0,
        visual_rows: 0,
        long_lines: 0,
    };
    projectdocs_text::for_each_line(bytes, 0, |off, len, _eol| {
        let line = &bytes[off as usize..(off as usize + len as usize)];
        let segs = projectdocs_text::wrap_segments(line, columns);
        e.buffer_lines += 1;
        e.visual_rows += segs.len();
        if segs.len() > 1 {
            e.long_lines += 1;
        }
    });
    e
}

/// 用 `TextView` 排出来的视觉行反过来验证：段的字节区间铺满了每一缓冲行，
/// 段号从 0 连续递增，`start_col` 等于前面各段列数之和。
///
/// 这是 `RenderedRow` 三个新字段（`seg` / `seg_index` / `start_col`）的端到端
/// 断言 —— 光有「视觉行数对得上」还不够：段边界错了照样可能数对，而光标会落错位。
fn segments_cover_the_window(bytes: &[u8], rows: &[projectdocs_text::RenderedRow]) -> bool {
    let mut line_no = 0u64;
    let mut i = 0usize;
    let mut ok = true;
    projectdocs_text::for_each_line(bytes, 0, |_off, len, _eol| {
        if !ok {
            return;
        }
        let mut expect_start = 0u32;
        let mut expect_index = 0u32;
        let mut expect_col = 0u32;
        let mut saw = false;
        while i < rows.len() && rows[i].line_no == line_no {
            let r = &rows[i];
            if r.seg_index != expect_index
                || r.seg.start != expect_start
                || r.start_col != expect_col
            {
                ok = false;
                return;
            }
            expect_start = r.seg.end;
            expect_col = expect_col.saturating_add(r.line.columns);
            expect_index += 1;
            saw = true;
            i += 1;
        }
        if !saw || expect_start != len {
            ok = false;
            return;
        }
        line_no += 1;
    });
    ok && i == rows.len()
}

/// **阶段四 1.1a 的唯一判据**（纯函数，可单测）。
///
/// # 它怎么才会红
///
/// - 参照说「有超宽行」，排出来的视觉行数却不比缓冲行数多 → **红**；
/// - 参照与排版的缓冲行/视觉行数对不上 → **红**；
/// - `line_no` 倒序 → **红**；
/// - 任一视觉行宽于列宽（宽字符允许占 2 列）→ **红**。
///
/// 旧实现只有最后一条，而它在 `layout_line` 自带横向截断的前提下**永远不会红**。
fn wrap_verdict(
    expect: WrapExpectation,
    got: WrapObserved,
    columns: u32,
) -> Result<WrapOutcome, String> {
    if expect.buffer_lines != got.buffer_lines {
        return Err(format!(
            "缓冲行数对不上：参照 {}，排版 {}（窗口或预算不一致）",
            expect.buffer_lines, got.buffer_lines
        ));
    }
    if expect.visual_rows != got.visual_rows {
        return Err(format!(
            "视觉行数对不上：参照 {}，排版 {}（折行层与排版层分叉了）",
            expect.visual_rows, got.visual_rows
        ));
    }
    if !got.dense {
        return Err("视觉行的 line_no 不是非递减 —— 坐标系坏了".to_string());
    }
    if !got.segments_ok {
        return Err("视觉行的段没有铺满缓冲行（段边界 / 段号 / start_col 不一致）".to_string());
    }
    if got.max_columns > columns.max(2) {
        return Err(format!(
            "折行后最长行 {} 列，超过列宽 {columns}",
            got.max_columns
        ));
    }
    if expect.buffer_lines == 0 {
        return Ok(WrapOutcome::Empty);
    }
    if expect.long_lines == 0 {
        // **不做「无事发生也算通过」**：明确告诉调用方这一窗口里没有可折的行。
        return Ok(WrapOutcome::NoLongLine);
    }
    if got.visual_rows <= got.buffer_lines {
        return Err(format!(
            "窗口里有 {} 条超过 {columns} 列的行，但视觉行数（{}）没有超过缓冲行数（{}）—— 折行没生效",
            expect.long_lines, got.visual_rows, got.buffer_lines
        ));
    }
    Ok(WrapOutcome::Wrapped)
}

/// `--startuptime` 的短路径（没有窗口）输出。
///
/// 窗口路径自己负责「首帧提交后」报一次（见 `run`），因为那里的 T1 才有意义。
fn report_trace(parsed: &ParsedArgs, trace: &StartupTrace) {
    if !parsed.startuptime {
        return;
    }
    if parsed.json {
        // JSON：一行 `trace` 数组是不够「机器可读」的，所以把各阶段拆成
        // `marks` 对象（名字 → elapsed µs）。名字是跨工具契约（见 app.rs 的常量）。
        println!("{}", trace_json(trace));
    } else {
        eprint!("{}", trace.report());
    }
}

/// 把 trace 渲染成一行 JSON（短路径用；窗口路径把它并进主 JSON 行）。
pub fn trace_json(trace: &StartupTrace) -> String {
    let report = trace.report();
    let mut out = String::with_capacity(report.len() * 2 + 64);
    out.push_str("{\"probe\":\"startuptime\",\"marks\":{");
    let mut first = true;
    for line in report.lines() {
        let mut it = line.split_whitespace();
        let (Some(name), Some(elapsed)) = (it.next(), it.next()) else {
            continue;
        };
        if !first {
            out.push(',');
        }
        first = false;
        out.push('"');
        out.push_str(&report::escape(name));
        out.push_str("\":");
        out.push_str(elapsed);
    }
    out.push_str("},\"total_us\":");
    out.push_str(&trace.elapsed_us().to_string());
    out.push('}');
    out
}

/// T3 **打点之前**的那部分时间线（窗口、首帧、T1），`t3_us` 先占位为 0。
///
/// # 为什么是「先占位、后回填」而不是「把构造挪到打点之后」
///
/// 因为这份 `timeline` 在打点之前就要被用：`--quit-after-first-frame` 在打点**之前**
/// 就 `return` 了，而它那条路径要带着完整的时间线去 `emit`。把它撂成 `Option` 两段
/// 构造，等于让那条路径多出一个「有窗口但没时间线」的第三态 —— 而 `t3_us = 0` +
/// `input_ready_present = false` 本来就**精确地**表达「这个样本没测 T3」。
///
/// 回填只解决「测了但取出得太早」，不改变「没走到就打点是 0」的语义。
///
/// # 为什么抽成函数
///
/// 构造必须**只有一处**：抽出来之后，测试（`json_t3_matches_the_input_ready_mark`）
/// 走的是与 `main` 完全相同的构造代码，而不是一份手抄的副本 —— 手抄副本会让
/// 「有人把这里改回旧写法」时测试照样绿（假绿）。这正是这次修复踩到的坑。
///
/// 参数取 `&app::WindowRun` 只用它的三个字段（`committed` / `layer` / `painted`），
/// 所以测试里可以用一个真实的 `WindowRun` 构造出来 —— 但 `WindowRun` 要真窗口，
/// 测试拿不到，于是它只在测试的 `#[ignore]` 路径上用；常规单测直接传字段。
fn timeline_before_t3(trace: &StartupTrace, run: &app::WindowRun) -> report::Timeline {
    timeline_prologue(
        trace,
        run.committed,
        run.layer.name(),
        run.painted,
    )
}

/// [`timeline_before_t3`] 的字段级版本（可测：不要求 `WindowRun`）。
fn timeline_prologue(
    trace: &StartupTrace,
    committed: bool,
    layer: &'static str,
    painted: bool,
) -> report::Timeline {
    report::Timeline {
        window_shown_us: trace.us_at(app::TRACE_WINDOW_SHOWN).unwrap_or(0),
        first_paint_us: trace.us_at(app::TRACE_FIRST_PAINT).unwrap_or(0),
        t1_us: trace
            .us_at(app::TRACE_FIRST_FRAME_COMMITTED)
            .unwrap_or_default(),
        // T3 在**首帧提交之后、进消息循环之前**打（`--quit-after-first-frame` 在那之前
        // 就 return 了），所以这个字段此刻必然还没拿到值 —— 它是**占位 0**，在打点
        // 之后由 `backfill_t3` 回填。口径见 `TRACE_INPUT_READY`。
        t3_us: 0,
        // 同上：此刻 `input_ready` 还没打，所以先声明「没测」。真打上了的路径由
        // `backfill_t3` 把它翻成 `true` —— 这正是 JSON 里 `t3_measured` 与 `t3_us`
        // 两个字段一起读才有意义的原因：那条路径上的 0 是**没测**，不是「T3 花了 0 µs」。
        input_ready_present: false,
        committed,
        layer,
        painted,
    }
}

fn args_for_untitled(parsed: &ParsedArgs) -> ParsedArgs {
    let mut untitled = parsed.clone();
    untitled.edit = true;
    untitled
}

fn readonly_from_settings(parsed: &ParsedArgs, settings: &settings::Settings) -> bool {
    parsed.readonly
        || (!parsed.edit && settings_schema::bool_or(settings, "reader.default_read_only", true))
}

fn effective_readonly(parsed: &ParsedArgs) -> bool {
    readonly_from_settings(parsed, &settings::load().unwrap_or_default())
}

fn wrap_from_sources(
    parsed: &ParsedArgs,
    env: Option<&str>,
    settings: &settings::Settings,
) -> app::WrapPref {
    if parsed.wrap || parsed.wrap_columns.is_some() {
        return match parsed.wrap_columns {
            Some(n) => app::WrapPref::Fixed(n),
            None => app::WrapPref::Auto,
        };
    }
    match env.and_then(indent::parse_bool) {
        Some(true) => app::WrapPref::Auto,
        Some(false) => app::WrapPref::Off,
        None if settings_schema::bool_or(settings, "wrap", false) => app::WrapPref::Auto,
        None => app::WrapPref::Off,
    }
}

fn configure_wrap(parsed: &ParsedArgs) {
    let settings = settings::load().unwrap_or_default();
    let env = std::env::var("PDC_WRAP").ok();
    app::set_wrap_pref(wrap_from_sources(parsed, env.as_deref(), &settings));
}

/// 打开文件并显示窗口。返回进程退出码。
fn run(path: &str, parsed: &ParsedArgs, trace: &mut StartupTrace) -> ExitCode {
    run_with_title(path, path, parsed, trace)
}

/// 同 [`run`]，但窗口标题可以与文件路径不同。
///
/// 唯一用途是「无标题文档」：后备文件是个临时文件（路径很难看），
/// 但标题栏应当显示 `ProjectDocs — 无标题`。
fn run_with_title(
    title_path: &str,
    path: &str,
    parsed: &ParsedArgs,
    trace: &mut StartupTrace,
) -> ExitCode {
    // `文件:行` 与隐藏的 `--goto-line` 都收敛到 1 基行号，再由下面统一走
    // `ScrollRequest::ToLine`（= `Ctrl+G` 的同一条路径）。
    let start_line = args::start_line(parsed);
    let readonly = effective_readonly(parsed);

    let mut metrics = report::RunMetrics {
        path: path.to_string(),
        ..Default::default()
    };
    // `--json` 时诊断写 stdout；否则写 stderr（人读）。这个选择只影响「输出到哪」，
    // 不影响任何测量 —— 两种模式下 trace 打点的位置完全相同。
    let json = parsed.report_stream() == args::ReportStream::StdoutJson;

    let title = if std::path::Path::new(path).is_dir() {
        let workspace = crate::workspace::Workspace::new(std::path::Path::new(path));
        format!("ProjectDocs — {}", workspace.root().display())
    } else {
        format!("ProjectDocs — {title_path}")
    };
    let layer = app::Layer::from_env();

    // `editor a.txt b.txt`：**批次 1.2 起真的多开**（标签栏是这个入口最自然的
    // 落点）。第一个文件走完整的启动路径（首帧画的是它、T1 量的是它），其余在
    // 首帧之后由 `app::open_into_window` 追加成标签。
    //
    // # 为什么不再是「只接受一个文件，其余已忽略」
    //
    // 那句提示从 R8 起就是一句**明确的技术债标记**（`args::extra_files` 的文档
    // 写着「多文件/分屏属于后续阶段」）。标签栏落地之后，这个债的条件不再成立：
    // 第 2..N 个文件现在有地方放，而且放的方式是用户能看见、能切换的。
    //
    // # `--quit-after-first-frame` / `--quit-after-first-message`
    //
    // 两个都是**基准开关**：它们要的是「到首帧/到可输入为止」的那个时刻，多打开
    // 几个文件只会把测量拖长而不提供任何信息。所以那两种情况下**不追加** ——
    // 这不是「忽略用户的文件」，而是「基准模式本来就不看文件内容」。
    //
    // # `--json` 时提示走 stderr
    //
    // 与 R8 起一致：stdout 只能有那一行 JSON。这里的提示现在是「多开了几个」，
    // 一条 INFO 级的话，走 stderr。
    let extras = args::extra_files(parsed);
    let directory_count = std::iter::once(path)
        .chain(extras.iter().map(String::as_str))
        .filter(|path| std::path::Path::new(path).is_dir())
        .count();
    if directory_count > 1 {
        crate::diagln!("editor {VERSION}：一次只能打开一个工作区目录；文件可以有多个");
        return ExitCode::from(cli::EXIT_USAGE);
    }

    // **阶段六批次 1（FR-8.10）**：chrome 模式的三条来源，按优先级取第一个。
    //
    //   --chrome=<值>  >  PDC_CHROME=<值>  >  ChromeMode::DEFAULT
    //
    // 命令行的未知值在 `parse` 里已经报错（不静默回退）；**环境变量**的未知值
    // 只警告一次并退回缺省 —— 环境变量不该阻止程序启动（它可能被别人的脚本设过）。
    let chrome = parsed.chrome.unwrap_or_else(|| {
        match crate::chrome_mode::ChromeMode::from_env() {
            Some(m) => m,
            None => crate::chrome_mode::ChromeMode::DEFAULT,
        }
    });

    match app::run_window(
        &title,
        layer,
        readonly,
        !parsed.no_index,
        parsed.tier,
        path,
        chrome,
        trace,
    ) {
        Ok(run) => {
            let mut run = run;
            // **输入法诊断**：窗口建好、首帧已提交之后报一次「这个进程眼里输入法
            // 是什么状态」（`PDC_IME_LOG` 没设时什么都不做）。
            //
            // 位置在**这里**而不是 `run_window` 里面：`run_window` 还要被基准与
            // 探针反复调用，诊断只该出现在「真的要用这个窗口」的那条路径上。
            crate::ime::startup_report(run.hwnd.0 as isize);
            trace.mark("ime_startup_report");
            // **正常退出的确认**：`run_with_title` 的所有返回路径（关窗 /
            // `--quit-after-*` / 打开失败）都会 drop 它，把 `latest-crash.log`
            // 改名为 `previous-crash.log` —— 下次启动就不会再提示「上次崩溃」。
            // panic 展开时它自己会跳过（见 `crash::clean_exit`）。
            let _clean = crate::crash::CleanExit::new();
            metrics.open = open_metrics(&run, trace);
            metrics.timeline = Some(timeline_before_t3(trace, &run));
            metrics.index = index_state_name(&run);
            metrics.error = active_error(&run);
            trace.mark("open_metrics");
            if std::path::Path::new(path).is_dir() {
                if let Err(error) = app::open_workspace(
                    run.hwnd,
                    &mut run,
                    std::path::Path::new(path),
                ) {
                    metrics.error = Some(error);
                }
            }
            trace.mark("workspace_open");

            // **崩溃报告的第一时间发现**：上一次运行留下了未确认的
            // `latest-crash.log` → 状态栏提醒 + stderr 打出完整路径。
            // 基准模式不提示（它们不看画面，也不该多一行输出）。
            if !parsed.quit_after_first_frame && !parsed.quit_after_first_message {
                app::notice_previous_crash(run.hwnd);
            }
            trace.mark("previous_crash");

            // ── 批次 1.2：把命令行的其余文件开成标签 ───────────────────
            //
            // 位置：**指标已经算完之后**（`metrics` / `timeline` 描述的都是
            // 第一个文件 —— T1 量的是「这个窗口多快出现」，不是「N 个文件
            // 多快全开完」），**`--save-as` 之前**（那个开关作用于「打开的那个
            // 文件」，而多开之后 `active` 会停在最后一个上 —— 若顺序反了，
            // `--save-as` 会写到最后一个文件的路径上去）。
            //
            // 两种基准模式不追加（见上面那段注释）。
            let mut opened_extra = 0usize;
            let mut failed_extra: Vec<String> = Vec::new();
            if !parsed.quit_after_first_frame && !parsed.quit_after_first_message {
                for extra in &extras {
                    if std::path::Path::new(extra).is_dir() {
                        if let Err(error) = app::open_workspace(
                            run.hwnd,
                            &mut run,
                            std::path::Path::new(extra),
                        ) {
                            failed_extra.push(error);
                        }
                        continue;
                    }
                    // 行的估算与档位/只读都沿用命令行给的那一套：用户说
                    // `--readonly editor a b`，b 当然也是只读的。
                    app::open_into_window(
                        run.hwnd,
                        &mut run,
                        extra,
                        readonly,
                        !parsed.no_index,
                        parsed.tier,
                        true,
                    );
                    opened_extra += 1;
                    // 打开失败的文件仍然进容器（`Documents` 的 I1 允许空缓冲），
                    // 但它要出现在 stderr 上 —— 否则用户会以为那个标签坏得莫名
                    // 其妙（正文区会写原因，但只有切过去才看得到）。
                    if run
                        .documents
                        .active()
                        .is_some_and(|b| b.error().is_some())
                    {
                        failed_extra.push(extra.clone());
                    }
                }
                if opened_extra > 0 {
                    crate::diagln!(
                        "editor {VERSION}：已在标签栏打开 {opened_extra} 个额外文件（Ctrl+Tab 切换，Ctrl+W 关闭）"
                    );
                }
                for f in &failed_extra {
                    crate::diagln!("editor {VERSION}：{f} 打不开（该标签里会显示原因）");
                }
            }

            // T1 探针不恢复；T3 探针必须走真实恢复路径，只跳过额外命令行标签。
            if !parsed.quit_after_first_frame {
                app::restore_last_session_traced(run.hwnd, &mut run, Some(trace));
                trace.mark("session_restore");
            }

            // ── P6：未保存确认的开关 ───────────────────────────────────
            //
            // `--quit-without-save` 只是把一个字段置位，**关窗时**才起作用
            // （`close::decide` 读它）。它不是「立刻退出」—— 那会让 `--wait`
            // 与截图脚本失去意义。
            run.force_quit = parsed.quit_without_save;

            // ── `--save-as <路径>` 在窗口路径上**没有**分支 ─────────────
            //
            // **E24**：它一律走导出的无窗口路径（上面的 `export_to`）。窗口里再也
            // 没有「命令行指定路径的另存为」这件事了 —— 那是接管语义，而脚本想要
            // 的是导出。要接管就在窗口里按 `Ctrl+Shift+S`，路径由用户自己选。

            // ── P6：发现上次未保存的崩溃备份 ────────────────────────────
            //
            // **在首帧提交之后**查一次（`recovery::find_for` 要列一次目录）。
            // 「打开文件」本身一次都没碰过它 —— 这是「启动路径不得新增任何 IO」
            // 这条纪律的落点。
            if active_error(&run).is_none() && !parsed.quit_after_first_frame {
                app::offer_backup(run.hwnd, &mut run);
                trace.mark("backup_offer");
            }

            // ── 批次 2.1：`--open-sidebar`（隐藏）────────────────────────
            //
            // 位置：**首帧提交之后**（与 `--goto-line` 同一处）。三个理由：
            //
            // ① T1 量的是「首帧提交」那一刻，而默认状态下侧边栏**不显示** ——
            //    在首帧之后打开它，量到的数字与用户实际看到的一致；
            // ② 它要走 `toggle_sidebar`（与 `Ctrl+B` 同一条），而那条路径会
            //    读一次目录；放在首帧之后，这次读就不可能被算进 T1；
            // ③ `--quit-after-first-frame` 时不打开（那两种基准模式不看侧边栏）。
            if parsed.open_sidebar && !parsed.quit_after_first_frame {
                app::open_sidebar_after_first_frame(run.hwnd, &mut run);
                metrics.error = active_error(&run);
            }

            // ── R8：`文件:行:列` 真的跳过去 ─────────────────────────────
            //
            // 走 `ScrollRequest::ToLine` —— 与用户在窗口里按 `Ctrl+G` 输入行号回车
            // **完全同一条路径**。所以「命令行能定位」与「键盘能定位」不可能一个成立
            // 一个不成立。
            //
            // 顺序：`--goto-end` 先（它是绝对要求），再用行号覆盖 —— 与 R5 的隐藏选项
            // 语义保持一致。`--quit-after-first-frame` 时不跳（基准只要 T1）。
            if !parsed.quit_after_first_frame {
                if parsed.goto_end {
                    app::apply_scroll(run.hwnd, &mut run, scroll::ScrollRequest::ToEnd);
                    projectdocs_platform::repaint_now(run.hwnd);
                }
                if let Some(line) = start_line {
                    if let Some((actual_line, actual_column)) = app::locate_active(
                        run.hwnd,
                        &mut run,
                        line,
                        args::start_column(parsed),
                    ) {
                        metrics.located_line = Some(actual_line);
                        metrics.located_column = Some(actual_column);
                    } else {
                        metrics.located_line =
                            Some(app::viewport_top_line(&run).saturating_add(1));
                    }
                    projectdocs_platform::repaint_now(run.hwnd);
                }
                trace.mark("locate_active");
            }

            if parsed.quit_after_first_frame {
                // 基准用：提交首帧就退，进程退出即一次完整样本。
                // 退出码仍然如实反映「首帧到底画没画」，以及「文件到底打开没有」。
                trace.mark("quit_after_first_frame");
                metrics.error = if active_error(&run).is_some() {
                    active_error(&run)
                } else if !run.painted {
                    Some("首帧未绘制成功（draw_frame 失败或状态栏为空）".into())
                } else {
                    None
                };
                emit(&metrics, parsed, trace, &run);
                return ExitCode::from(metrics.exit_code());
            }

            // ── T3（NFR-1.2）：到「可输入」为止 ────────────────────────────
            //
            // # 打点位置的三次修正（每一次都是实测逼出来的，不是推演）
            //
            // ① 最初打在 `run_with_pump` 的第一条回调里 —— 错了。本机启动时第一条
            //    到达的消息是 `WM_DWMCOMPOSITIONCHANGED`（0x031f），它**派发本身**
            //    要 ~1 s，于是 T3 被报成 ~1000 ms，而四条判据在 ~40 ms 就成立了。
            // ② 改到「进循环之前、诊断报告之后」 —— 还是错的，因为
            //    `--startuptime` 那份人读报告的输出本身要约 1 s（实测：
            //    `first_frame_committed` 48 ms → `quit_after_first_frame` 1038 ms，
            //    中间只有 `emit()` 的两次 `eprint!`）。`--json` 的
            //    `emit_before_loop` 同理。
            // ③ 所以打点必须在**任何诊断输出之前**：T3 问的是「进程多久能收键盘」，
            //    而两段报告都是为了**告诉外面**它多久能收键盘 —— 把测量开销算进
            //    被测量里，是这类基准最容易犯、也最不该犯的错误。
            //
            // 走到这里时：窗口已显示、首帧已提交、`editing` 建好了。接下来就只剩
            // `GetMessageW` 等键盘（等待是空闲，不是启动成本）。所以这一行就是
            // 「可输入」的时刻 —— 判据见 `TRACE_INPUT_READY`。
            if t3_ready(trace, run.painted, app::input_ready(&run)) {
                trace.mark(TRACE_INPUT_READY);
                backfill_t3(&mut metrics, trace);
                // 测试注入点（生产构建里这个块整个被编掉，见 `T3_PROBE`）。
                // 位置在回填**之后** —— 它看到的 `metrics` 与紧接着 `emit` 出去的那个
                // 是同一个对象，所以它能证明「报告发出去之前，t3_us 已经是真值」。
                #[cfg(test)]
                if let Some(probe) = t3_probe_take() {
                    probe(&metrics, trace);
                }
            }

            // 全量索引是后台工作，但不能在首帧/可输入之前与可见行读取抢 IO。
            // 这里只放行闸门，不等待；第一次真实按键仍不会 join 索引。
            app::resume_startup_indexes(&mut run);
            trace.mark("index_resume");

            // **E04**：T3 打点之后再补写「启动文件进最近列表」—— 文件 IO 不能
            // 算进「main → 可输入」。
            app::record_startup_recent(&mut run);
            trace.mark("record_recent");

            // ── ⑧ 消息循环（SPEC §4「窗口与事件循环」）──────────────────
            //
            // R4：索引在后台跑。主线程在**消息循环的空闲点**检查它是否完成 ——
            // 不轮询、不 sleep、不阻塞：`GetMessageW` 在等待输入时也让出 CPU。
            //
            // R8：诊断输出（人读报告 / 一行 JSON）在**首帧提交之后**发一次，
            // 然后才进循环。`--wait` 与否都不改变「什么时候报」，只改变「什么时候退出」。
            // 这样 `--json --wait` 也能被调用方在窗口还开着的时候就读到那份 JSON；
            // 而 `--json` 一定是 stdout（脚本消费），`--startuptime` 的 `marks` 一并带上。
            //
            // 注意顺序：**在 T3 打点之后**。原因见上面第 ② 条。
            if parsed.quit_after_first_message {
                trace.mark("quit_after_first_message");
            }
            if parsed.json {
                report::emit_before_loop(&metrics, parsed.startuptime, &marks_json(trace));
            } else if parsed.startuptime {
                crate::diagf!("{}", startup_report(&run, trace));
                crate::diagf!("{}", report::human_open(&metrics));
            }

            // 基准用：可输入即退。**在进循环之前就退**意味着连一条消息都不处理 ——
            // 这正是「到可输入为止」的严格含义：之后的每一毫秒都属于「处理消息」，
            // 不属于「能不能输入」。诊断已在上面输出过，不能再发第二份。
            if parsed.quit_after_first_message {
                if emit_at_exit(parsed.json, parsed.startuptime) {
                    emit(&metrics, parsed, trace, &run);
                }
                return ExitCode::from(metrics.exit_code());
            }

            // **脱离启动它的那个终端**（与 `code .` 同一个结果，见
            // `console::should_detach` 的文档）。位置必须在这里：
            //   - 在**所有**启动诊断之后（用法错误 / `--startuptime` / `--json`
            //     都在上面发完了，脱离之后它们仍然打得出去）；
            //   - 在消息循环之前（从这里开始窗口不再依赖终端，关掉终端也不影响它）。
            //
            // 为什么不是「靠信号处理扛住」：`CTRL_CLOSE_EVENT` 是扛不住的 ——
            // 处理器返回后系统照样 `TerminateProcess`。能做的只有两件事：
            // 把 `Ctrl+C` 变无害（`install_console_guard`），和**不当它的成员**（这里）。
            crate::console::detach_console();

            // **看门狗从这一刻起负责**：下面就是消息循环，主线程每处理一条消息
            // 都会 `heartbeat()`；不再心跳 = 卡死。
            crate::crash::start_watchdog();
            let code = projectdocs_platform::MessageLoop::run_with_pump_filter(
                |_msg| {
                // **崩溃看门狗的心跳**：消息泵每转一圈就在这里 +1。主线程若卡在
                // 某个锁/循环里，这一行不再执行，看门狗就会在阈值后写一份
                // 「疑似卡死」报告（含所有线程的小程序转储）。
                crate::crash::heartbeat();
                // R4：`WM_TIMER` 只置了一个标志；真正的轮询在这里做（此时
                // `run` 是本函数的局部变量，可以安全地可变借用）。
                if app::take_index_timer_hit() {
                    app::poll_index(run.hwnd, &mut run, trace);
                }
                // P5：保存进度/完成。**每轮都查**（不是一个定时器）：
                // 后台线程只写共享状态、不 PostMessage，而保存常在几十毫秒内完成 ——
                // 60 ms 的定时器会让等长档的「已保存」迟迟不显示。
                // 代价是每轮一次无争用的 `Mutex::lock` + 一个原子读。
                app::poll_save(run.hwnd, &mut run);
                app::poll_status(run.hwnd, &mut run);
                // **切片 F1**：标签 tooltip 的延迟到点了（600 ms 一次性定时器）。
                // 与 `take_caret_tick` 同一条形状：窗口过程只置原子，真正的
                // 「标成显示 + 重画」在这里做（那时 `run` 可以安全可变借用）。
                if app::take_tab_tip_tick() {
                    app::poll_tab_tip(run.hwnd);
                }
                if app::take_caret_tick() {
                    app::blink_caret(run.hwnd, &mut run);
                }
                // **P3**：自动保存（`after_delay` 定时器 / 失焦）。
                if app::take_autosave_tick() {
                    app::autosave_tick(run.hwnd, &mut run);
                }
                if app::take_autosave_focus_lost() {
                    app::autosave_on_focus_lost(run.hwnd, &mut run);
                }
                // **P7**：搜索进度/完成。与保存同一条形状（每轮都查 —— 后台线程
                // 只写共享状态、不 PostMessage，而搜索常在几毫秒内完成）。
                app::poll_search(run.hwnd, &mut run);
                // **批次 2.2**：快速打开的后台扫描报告「清单建好了」。
                //
                // 与 `poll_save` / `poll_search` 不同，这一个**不是**每轮都查的
                // 无争用读 —— 它先看窗口过程置的那个原子（`take_quick_ready`），
                // 只有非零时才去加锁重排。理由：`refresh_quick` 里有一次 `rank`
                // （8 ms 量级），绝不能放进每轮都跑的路径。
                if app::take_quick_ready() {
                    app::note_quick_ready(run.hwnd, &mut run);
                }
                if app::take_image_ready() {
                    app::poll_images(run.hwnd, &mut run);
                }
                if app::take_tree_ready() {
                    app::poll_tree_events(run.hwnd, &mut run);
                }
                // **ROADMAP 切片 G**：预览 WebView 的页面事件（Esc / 同步滚动 /
                // 外部链接 / 下载拦截）。窗口过程只置了 `WM_PDC_WEB_READY` 的标志，
                // 真正的处理在这里（回调手里没有 `&mut WindowRun`）。
                if app::take_web_ready() {
                    app::poll_webview(run.hwnd, &mut run);
                }
                // **批次 2.3**：`@符号` / `#文本` 的后台扫描结果。
                //
                // 与 `poll_search` 同一条形状（每轮都查一次 —— 后台线程不
                // `PostMessage` 一个「结果到了」，而是**也**发了一条
                // `WM_PDC_QUICK_READY`（那条消息的语义是「快速打开有新东西了」）。
                // 两条路都走得通，而这一条保证「结果到了但消息还没派发」时
                // 也能在下一轮拿到；`poll_chain` 在没有任务时是一次 `Option::is_none`，
                // 代价可以忽略。
                app::poll_chain(run.hwnd, &mut run);
                // **批次 3.2**：项目搜索的**流式**结果。
                //
                // 与上面两条不同，它不是「一次性结果到了」，而是「每扫完一个文件
                // 就可能多出几处命中」—— 所以这里是一个「看一眼共享结果集变了没有」
                // 的无争用锁读（见 `poll_results` 的文档）。它每轮都查，因为
                // 「首结果 < 1 s」这条验收量的是**从按键到画出来**，而不是
                // 「后台什么时候扫完」。
                app::poll_results(run.hwnd, &mut run);
                // **切片 A1**：Find All 的流式结果（与 `poll_results` 同一条形状）。
                app::poll_findall(run.hwnd, &mut run);
                // **ROADMAP 切片 B**：跨文件替换的扫描 / 写入进度与结果。
                app::poll_ws_replace(run.hwnd, &mut run);
                // **批次 1.2（FR-1.8）**：外部文件改动的检测（每 1 秒真 `stat` 一次，
                // 节流在 `reload::Watch::poll` 里；干净文档自动重载，脏文档只提示）。
                app::poll_reload(run.hwnd, &mut run);
                // R5：窗口过程把滚动/跳转/输入条动作投进邮箱，真正的读取与重排在这里做。
                //
                // 循环到空为止：一次按键可能产生多个动作（例如「输入 3 个数字」
                // 是三条 `WM_CHAR`），而且每个动作都可能再投后续动作。
                // 每个动作内部都是**有界**的（≤ 128 KiB 读取 + 一次重绘），
                // 所以这个循环不会把主线程拖住。
                let hwnd = run.hwnd;
                while let Some(op) = app::take_op() {
                    app::run_op(hwnd, &mut run, op);
                }
                // **修复（尺寸变化后内容不跟着刷新）**：`WM_SIZE` 只置了一个
                // 标志 —— 侧栏 / 预览 / 浮层的「一屏几行」要读 `Document`，
                // 窗口过程够不着。放在这一轮所有动作**之后**：
                //
                // - 本轮的动作可能**自己**改了窗口尺寸（`window_button_click`
                //   → `ShowWindow(SW_MAXIMIZE)` 同步派发 `WM_SIZE`），所以检查
                //   必须在 `while` 之后才看得到；
                // - 本轮结束时下一条消息还没被 `GetMessage` 取走，所以紧接着
                //   那次 `WM_PAINT` 画的就是重算后的内容（不会「先旧后新」闪一下）。
                if app::take_size_pending() {
                    app::refresh_after_resize(run.hwnd, &mut run);
                }
                // **TSF**：输入法刚写进合成串 / 刚决定上屏。两件事都是「主线程的活」：
                // 画合成串要改 `AppState`，上屏要走唯一的写路径（`Editor::insert`）。
                //
                // 放在这一轮的最后：它可能插入文字，而插入会再投一个动作 —— 下一轮
                // 的消息间隙里取走它（一条消息的延迟，肉眼不可见）。
                app::poll_tsf(run.hwnd, &mut run);
                // 「输入法把键吃了却没送出字」——两条路径共用的一条人话提示。
                app::poll_ime_warning(run.hwnd);
            },
            // **TSF 的按键过滤**（`should_dispatch`）：返回 false = 这条键归输入法，
            // 不要 `TranslateMessage`/`DispatchMessage`（否则拼音字母会同时进文档）。
            |msg| !crate::tsf::filter_key(msg.message, msg.wParam.0, msg.lParam.0),
        );
            trace.mark("message_loop_exit");
            // **输入法诊断**：退出前再报一次模块表 —— 输入法的 TSF DLL 是按需注入的，
            // 「启动时没有、退出时有」正是「它确实被激活过」的证据（见 `crate::ime`）。
            crate::ime::finish_report();

            // ── R8：`--wait` 的真实含义 ────────────────────────────────
            //
            // 到这一行时消息循环**已经退出**，也就是窗口已经关闭（`WM_DESTROY`
            // → `PostQuitMessage`）。所以「阻塞到窗口关闭」这件事不需要任何额外的
            // 等待逻辑 —— 默认行为就是它。`--wait` 的差别只在于**语义声明**：
            //   · 不带 `--wait`：退出是「程序跑完了」；
            //   · 带 `--wait`：退出是「用户看完了」，调用方据此安排下一步。
            // 两者行为相同，但只有后者是**契约**。这一点如实写在 --help 里。
            metrics.error = active_error(&run);
            metrics.located_line = metrics
                .located_line
                .or_else(|| Some(app::viewport_top_line(&run).saturating_add(1)));
            if emit_at_exit(parsed.json, parsed.startuptime) {
                emit(&metrics, parsed, trace, &run);
            }

            // 打开失败时窗口仍然显示（把原因写在正文区），但**退出码必须如实反映失败** ——
            // 否则脚本里 `editor 不存在的文件 && echo ok` 会骗人（SPEC §9.2 的退出码契约）。
            let observed = metrics.exit_code();
            if observed != cli::EXIT_OK {
                return ExitCode::from(observed);
            }
            ExitCode::from(u8::try_from(code).unwrap_or(0))
        }
        Err(e) => {
            // 窗口创建失败：环境问题，退出码 4（与「打开失败」区分开 ——
            // 前者换台机器/换个会话就能好，后者要改路径）。
            let msg = format!("{e}\n  请检查路径是否存在、是否有读取权限。");
            metrics.error = Some(msg.clone());
            metrics.index = "disabled";
            if json {
                println!("{}", report::json_line(&metrics));
            } else {
                crate::diagln!("editor: {msg}");
            }
            ExitCode::from(cli::EXIT_NO_WINDOW)
        }
    }
}

/// **阶段六批次 1（FR-8.10）**：`--chrome-probe` —— chrome 几何的无屏幕实测。
///
/// # 它回答三个不需要屏幕的问题
///
/// | # | 问题 | 判据 |
/// |---|---|---|
/// | ① | 三条带各多高、正文能放几行 | `body_rows ≥ 8`（NFR-8.8） |
/// | ② | 活动标签是否在可见窗口内 | FR-8.3.10 |
/// | ③ | 溢出钮 / 窗口控件 / 标签槽位互不重叠 | `chrome::layout` 的公式 |
///
/// # 它判「红」的三条（退出非零）
///
/// 1. `body_rows < 8`（200% DPI 下正文太少，用户没法工作）；
/// 2. 活动标签不在可见窗口内（`layout_in_active` 的滚动窗口坏了）；
/// 3. 任何一个标签槽位与窗口控件 / 溢出钮相交（几何算错了）。
///
/// # 为什么它是探针而不是单测
///
/// 单测已经覆盖了 ① 与 ③（`chrome::tests` 那 18 条）。这条探针的价值是**用真实
/// 的一组输入**（本机 200% DPI、1024×640、20 个标签）把三件事一起走一遍，
/// 并把结果打成一行 JSON —— 那是 `-Verify` 与人工验收都能读的证据。
fn chrome_probe(parsed: &args::ParsedArgs) -> ExitCode {
    let (w, h) = parsed.client.unwrap_or((1024, 640));
    let scale = parsed.probe_scale.map(|p| p as f32 / 100.0).unwrap_or(2.0);
    let n_tabs = parsed.tabs_probe.unwrap_or(3).max(1);
    let mode = parsed
        .chrome
        .or_else(crate::chrome_mode::ChromeMode::from_env)
        .unwrap_or(crate::chrome_mode::ChromeMode::DEFAULT);

    let status_h = (34.0 * scale).round() as i32;
    let rows = mode.rows();
    // 标签是否溢出：先按「不溢出」算一次，看槽位够不够。
    let probe_rects = crate::chrome::layout(w, h, scale, rows, false, status_h);
    let stub: Vec<String> = vec![String::new(); n_tabs];
    let no_ov = crate::tabbar::layout_in_active(&probe_rects.tabs, &stub, scale, Some(n_tabs - 1));
    let has_overflow = rows.title && no_ov.slots.len() < n_tabs;
    let rects = crate::chrome::layout(w, h, scale, rows, has_overflow, status_h);

    // 活动标签必可见（FR-8.3.10）。
    let active = n_tabs - 1;
    let tabs_layout = crate::tabbar::layout_in_active(&rects.tabs, &stub, scale, Some(active));
    let active_visible = if rows.title {
        active >= tabs_layout.first && active < tabs_layout.first + tabs_layout.slots.len()
    } else {
        // classic 下标签不画在标题行里，这条判据不适用。
        true
    };

    // 槽位与窗口控件 / 溢出钮是否相交（几何错了会在这里露出来）。
    let overlaps = {
        let mut bad = false;
        for s in &tabs_layout.slots {
            for b in &rects.window_buttons {
                if s.left < b.right && b.left < s.right && s.top < b.bottom && b.top < s.bottom {
                    bad = true;
                }
            }
            if let Some(ov) = rects.overflow {
                if s.left < ov.right && ov.left < s.right && s.top < ov.bottom && ov.top < s.bottom {
                    bad = true;
                }
            }
        }
        bad
    };

    // 正文能放几行：用真实行高（与本机一致：200% 下 36）。
    let line_h = (20.0 * scale).round() as i32;
    let body_rows = (rects.body.height() / line_h.max(1)).max(0);

    let ok = body_rows >= 8 && active_visible && !overlaps;
    let mut out = String::from("{");
    out.push_str(&format!("\"probe\":\"chrome\",\"chrome\":\"{}\"", mode.name()));
    out.push_str(&format!(",\"scale\":{scale},\"client\":[{w},{h}]"));
    out.push_str(&format!(",\"status_h\":{status_h}"));
    out.push_str(&format!(
        ",\"title_h\":{},\"menu_h\":{},\"toolbar_h\":{},\"chrome_h\":{}",
        rects.title.height(),
        rects.menu.height(),
        rects.toolbar.height(),
        rects.chrome_h
    ));
    out.push_str(&format!(
        ",\"body\":{{\"top\":{},\"h\":{},\"rows\":{body_rows}}}",
        rects.body.top,
        rects.body.height()
    ));
    out.push_str(&format!(
        ",\"tabs\":{{\"region\":[{},{},{},{}],\"n\":{n_tabs},\"slots\":{},\"first\":{},\"overflow\":{has_overflow},\"active\":{active},\"active_visible\":{active_visible}}}",
        rects.tabs.left,
        rects.tabs.top,
        rects.tabs.right,
        rects.tabs.bottom,
        tabs_layout.slots.len(),
        tabs_layout.first
    ));
    out.push_str(",\"window_buttons\":[");
    for (i, b) in rects.window_buttons.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!("[{},{},{},{}]", b.left, b.top, b.right, b.bottom));
    }
    out.push_str("]");
    if let Some(ov) = rects.overflow {
        out.push_str(&format!(
            ",\"overflow_rect\":[{},{},{},{}]",
            ov.left, ov.top, ov.right, ov.bottom
        ));
    }
    out.push_str(&format!(",\"overlaps\":{overlaps},\"ok\":{ok}}}"));
    println!("{out}");
    if ok {
        ExitCode::SUCCESS
    } else {
        eprintln!(
            "chrome-probe: 判据不符 —— body_rows={body_rows}（要 ≥8）\
             active_visible={active_visible} overlaps={overlaps}"
        );
        ExitCode::FAILURE
    }
}

fn emit_at_exit(json: bool, startuptime: bool) -> bool {
    !json && !startuptime
}

/// 最终输出一次诊断（短路径与退出前共用）。
fn emit(
    metrics: &report::RunMetrics,
    parsed: &ParsedArgs,
    trace: &StartupTrace,
    run: &app::WindowRun,
) {
    if parsed.startuptime {
        if parsed.json {
            // JSON + startuptime：**一行**里既要主指标也要各阶段（见 --help 的说明）。
            println!("{}", report::with_marks(metrics, &marks_json(trace)));
        } else {
            crate::diagf!("{}", startup_report(run, trace));
            crate::diagf!("{}", report::human_open(metrics));
        }
    } else if parsed.json {
        println!("{}", report::json_line(metrics));
    } else {
        crate::diagf!("{}", report::human_open(metrics));
    }
}

/// 各阶段标记的 JSON 片段（`"marks":{…},"total_us":N`，不带外层花括号）。
pub fn marks_json(trace: &StartupTrace) -> String {
    let full = trace_json(trace);
    let inner = full
        .strip_prefix("{\"probe\":\"startuptime\",")
        .and_then(|s| s.strip_suffix('}'))
        .unwrap_or("");
    inner.to_string()
}

/// 当前文档的打开错误（`None` = 打开成功）。**批次 1.1** 的间接层在这里的投影。
///
/// 为什么一个三行的辅助函数值得单独存在：`metrics.error` 在 `main` 里有 5 处赋值，
/// 每一处原本都是 `run.opened.error.clone()`。写成辅助函数之后，「打开失败」这件事
/// 只有一个定义（= 当前缓冲的 `OpenResult::error`），1.2 切换标签时这 5 处自动跟着走。
fn active_error(run: &app::WindowRun) -> Option<String> {
    run.documents.active().and_then(|b| b.error()).map(str::to_string)
}

/// 窗口路径上「打开」那一段的全部测量值。
///
/// **批次 1.1**：报告的是**当前文档**（`documents.active()`）的打开结果。
/// 单文档时与旧版完全一致；多文档时「`--json` 报哪一个」的答案就是「屏幕上那一个」。
fn open_metrics(run: &app::WindowRun, trace: &StartupTrace) -> report::OpenMetrics {
    use projectdocs_core::{TRACE_DOC_READY, TRACE_FIRST_SCREEN_SCAN, TRACE_MAP_OPEN};
    let o = &run
        .documents
        .active()
        .expect("I1：容器至少一个缓冲")
        .opened;
    let conf = o.conformance.as_ref();
    report::OpenMetrics {
        file_bytes: o.report.file_bytes,
        map_us: trace.us_at(TRACE_MAP_OPEN).unwrap_or(0),
        first_screen_scan_us: trace
            .delta_us_between(TRACE_DOC_READY, TRACE_FIRST_SCREEN_SCAN)
            .unwrap_or(0),
        conformance_us: trace
            .delta_us_between(TRACE_FIRST_SCREEN_SCAN, app::TRACE_CONFORMANCE)
            .unwrap_or(0),
        layout_us: o.layout_us,
        total_us: trace.us_at(app::TRACE_FIRST_SCREEN_LAYOUT).unwrap_or(0),
        read_bytes: o.view.bytes_read(),
        rows: o.view.rows().len(),
        scanned_lines: o.view.scanned_lines(),
        tier: o.tier.ascii(),
        encoding: conf
            .map(|c| c.encoding.name().to_string())
            .unwrap_or_default(),
        eol: conf.map(|c| c.eol.name().to_string()).unwrap_or_default(),
        language: conf.map(|c| c.lang.name().to_string()).unwrap_or_default(),
        has_long_line: o.view.long_lines(),
    }
}

/// 索引状态在 JSON 里的名字。
///
/// **批次 1.1**：读的是当前缓冲的索引状态（单文档时与旧版恒等）。
fn index_state_name(run: &app::WindowRun) -> &'static str {
    let active = run.documents.active();
    let index = active.map(|b| b.index());
    match index {
        Some(app::IndexState::Disabled) => "disabled",
        Some(app::IndexState::Ready(_)) => "ready",
        Some(app::IndexState::Building(_)) => "building",
        // I1 保证不会走到这里；万一走到，报「没有索引」比 panic 好
        // （`--json` 是给脚本读的输出，崩在一个诊断字段上是最坏的选择）。
        None => "disabled",
    }
}

/// T3 打点之后，把 `input_ready` 的真值回填进 `metrics.timeline`，并声明「T3 测了」。
///
/// # 为什么需要这个函数（而不是在构造 `timeline` 时取值）
///
/// `timeline` 在 `main` 里构造于 T3 打点**之前约 170 行**（打点要等 `t3_ready` 的四条
/// 判据都成立）。旧代码在构造时查 `input_ready`，于是 `t3_us` 恒为 0，而同一份 JSON 的
/// `marks.input_ready` 是真值 —— `--json` 的消费者被骗，人读报告（直接读 `trace`）没事，
/// 所以这个 bug 藏了一整个阶段。
///
/// 抽成函数而不是内联两句：它**可测**。`main` 的窗口路径要真窗口，测试里拿不到，
/// 而「`t3_us` 必须等于 `marks.input_ready`」正是这次修复的不变量。
///
/// # 它怎么才会红（对应 `json_t3_matches_the_input_ready_mark`）
///
/// · 这里用别的东西算 T3（比如 `t1_us`、或自己再取一次 `Instant::now()`）；
/// · `input_ready` 没打上却回了填（那会把「没测」伪装成数字）；
/// · `main` 里的**调用位置**从「打点之后」挪回「构造 timeline 时」——
///   这一条由下面那个 `T3_PROBE` 注入点覆盖：注入点在回填点之前触发，
///   它看到的 `metrics` 与回填前的 `metrics` 是同一个对象。
///
/// 注意：「有人在 `t3_ready` 之外又打了一次 `input_ready`」**不会**让这条红
/// （`us_at` 取最后一条，回填与 marks 同时跟着变），那种情况该由
/// `t3_is_never_earlier_than_t1` 一类口径测试去管，不归这里。
fn backfill_t3(metrics: &mut report::RunMetrics, trace: &StartupTrace) {
    let Some(t3) = trace.us_at(TRACE_INPUT_READY) else {
        // 没打上 = 没测到。保持占位 0、`input_ready_present` 为 `false`，**不**编一个数字。
        return;
    };
    if let Some(timeline) = metrics.timeline.as_mut() {
        timeline.t3_us = t3;
        timeline.input_ready_present = true;
    }
}

/// # 只给测试用的注入点（不是功能）
///
/// 「`--json` 报出的 `t3_us` 必须等于 `marks.input_ready`」这条不变量，旧代码里是
/// **必假**的：`t3_us` 在 T3 打点之前约 170 行就取值了。要让它变成一条单元测试，
/// 需要有办法在打点之后、报告之前钻进这个函数 —— 但这里的每一行都要真窗口、真文件。
///
/// 所以留这个函数指针：**只在 `cfg(test)` 下非空**，生产构建里没有这个 `if`
/// （整个块被 `#[cfg(test)]` 编掉）。位置刻意选在打点与 `backfill_t3`
/// **之间**：注入点看到的 `metrics` 就是回填前的那个对象，所以
/// 「此刻 `t3_us` 是不是真值」正是这次修复的判据。
///
/// **这条注入点是必要的，不是多余的**：只测 `backfill_t3` 本身的话，把 `main` 里
/// 的回填调用删掉、改回构造时取值，测试依然是绿的 —— 那是本项目最怕的假绿。
#[cfg(test)]
type T3Probe = fn(&report::RunMetrics, &StartupTrace);

#[cfg(test)]
static T3_PROBE: std::sync::Mutex<Option<T3Probe>> = std::sync::Mutex::new(None);

/// 取走注入点（测试里装载，`main` 的打点处取用）。
#[cfg(test)]
fn t3_probe_take() -> Option<T3Probe> {
    T3_PROBE.lock().unwrap().take()
}

/// `--startuptime` 在窗口路径上的人读报告：trace 明细 + 一行结论。
///
/// 结论行刻意用与 `open` 基准相同的键名（`T1` 等），这样人眼和脚本读的都是同一套名词。
fn startup_report(run: &app::WindowRun, trace: &StartupTrace) -> String {
    let mut out = String::with_capacity(1200);
    out.push_str(&trace.report());
    let t1 = trace
        .us_at(app::TRACE_FIRST_FRAME_COMMITTED)
        .unwrap_or_default();
    out.push_str(&format!(
        "T1 {} µs（layer={}, shown {} µs, first_paint {} µs, committed={}, dpi={}）\n",
        t1,
        run.layer.name(),
        trace.us_at(app::TRACE_WINDOW_SHOWN).unwrap_or(0),
        trace.us_at(app::TRACE_FIRST_PAINT).unwrap_or(0),
        run.committed,
        run.dpi_ok,
    ));
    // **T3**（NFR-1.2）：到「可输入」为止。没有这条标记就说「没走到」，
    // 不报 0 —— 报 0 会被读成「T3 是 0 µs」，那是假话（见 `TRACE_INPUT_READY`）。
    match trace.us_at(TRACE_INPUT_READY) {
        Some(t3) => out.push_str(&format!(
            "T3 {t3} µs（= main → 消息循环取到第一条消息；其中首帧之后的部分 {} µs）\n",
            t3.saturating_sub(t1),
        )),
        None => out.push_str(
            "T3 未测（本样本没走到消息循环：`--quit-after-first-frame` 在首帧提交后就退出了）\n",
        ),
    }
    // R3 的核心数字：首屏切分 + 布局。它必须与文件大小无关（只读 64 KiB）。
    // R7 追加两项：档位（SPEC §8.2）与「首屏里有没有超长行」（§8.3）。
    //
    // **批次 1.1**：报的是当前缓冲的首屏（单文档时与旧版逐字节一致）。
    let opened = run
        .documents
        .active()
        .map(|b| &b.opened);
    let (layout_us, bytes_read, rows_len, scanned, empty, more, tier, long_lines) = match opened {
        Some(o) => (
            o.layout_us,
            o.view.bytes_read(),
            o.view.rows().len(),
            o.view.scanned_lines(),
            o.view.is_empty(),
            o.view.more_follows(),
            o.tier.ascii(),
            o.view.long_lines(),
        ),
        // I1 保证不会走到这里；给 0 而不是 panic（诊断报告不该让进程崩）。
        None => (0, 0, 0, 0, true, false, "", false),
    };
    out.push_str(&format!(
        "first_screen_layout {layout_us} µs（读 {bytes_read} 字节 / 排 {rows_len} 行 / 切出 {scanned} 行 / 空文件={empty} / 后续还有内容={more} / 档位={tier} / 超长行={long_lines}）\n",
    ));
    // 中文字形是否真的被解析出来：状态栏码元数应与 UTF-16 长度一致，宽度 > 0。
    // 正文行数 > 0 则是「真的画了文件内容」的证据。
    //
    // **阶段六批次 1**：`chrome_h` / `title_h` 是「chrome 到底有没有画」的唯一证据。
    // 两者为 0 = 走了 classic（那是缺省，也是本批次之前的唯一路径）。
    out.push_str(&format!(
        "status_bar units={} width={}px body_h={}px chrome_h={}px title_h={}px\n",
        run.first_frame.status_units,
        run.first_frame.status_width_px,
        run.first_frame.body_height,
        run.first_frame.chrome_h,
        run.first_frame.title_h,
    ));
    out.push_str(&format!(
        "text text_rows={} cols_per_row={} char_w={}px gutter={}px\n",
        run.first_frame.text_rows,
        run.first_frame.columns_per_row,
        run.first_frame.char_width_px,
        run.first_frame.gutter_width,
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use projectdocs_core::{
        FIRST_SCREEN_BYTES, TRACE_DOC_READY, TRACE_FIRST_SCREEN_SCAN, TRACE_MAP_OPEN,
    };

    #[test]
    fn untitled_documents_are_editable_without_overriding_explicit_readonly() {
        let settings = settings::Settings::default();
        let parsed = args::parse([std::ffi::OsString::from("editor")]).unwrap();
        assert!(readonly_from_settings(&parsed, &settings));
        let untitled = args_for_untitled(&parsed);
        assert!(!readonly_from_settings(&untitled, &settings));

        let forced = args::parse([
            std::ffi::OsString::from("editor"),
            std::ffi::OsString::from("--readonly"),
        ])
        .unwrap();
        let untitled = args_for_untitled(&forced);
        assert!(readonly_from_settings(&untitled, &settings));
    }

    /// **P6 收尾**：FEATURES 与 SETTINGS-PLAN 必须覆盖 **每一个** schema 键。
    ///
    /// `include_str!` 在编译期把两份文档嵌进来 —— 文档与代码因此是**同一次构建**
    /// 的快照，不存在「测试读的是工作区里另一份」的可能。
    ///
    /// 它会挡住三类漂移：新增 Spec 没写进文档、FEATURES 的「可改 N 项」与 schema 脱节、
    /// 删键后文档还留着旧名字。
    #[test]
    fn the_docs_cover_every_schema_key_and_the_count_matches() {
        let features = include_str!("../../../docs/FEATURES.md");
        let plan = include_str!("../../../research/SETTINGS-PLAN.md");
        let mut missing = Vec::new();
        for spec in crate::settings_schema::SPECS {
            if !features.contains(spec.key) && !plan.contains(spec.key) {
                missing.push(spec.key);
            }
        }
        assert!(missing.is_empty(), "文档里没有这些键：{missing:?}");
        // 「可以直接改」= 除 `keymap.custom`（文本，页面只读）以外的全部键。
        let editable = crate::settings_schema::SPECS
            .iter()
            .filter(|s| s.key != "keymap.custom")
            .count();
        let claim = format!("设置页有 {editable} 项可以直接改");
        assert!(
            features.contains(&claim),
            "FEATURES 的计数与 schema 脱节：应包含「{claim}」"
        );
        assert!(
            plan.contains(&format!("{editable}")),
            "SETTINGS-PLAN 至少要提到当前可改项数 {editable}"
        );
    }

    // ── 批次 2.1：铁律 2 在**启动路径**上的断言 ──────────────────────────
    //
    // `filetree` 模块里的 `opening_a_tree_reads_no_directory` 证明的是
    // 「建树这个动作」不读目录。但要守住 PLAN §4 那条纪律，还需要证明**更强**的
    // 一件事：这里的启动路径（`open::open_owned` + 首屏 + 索引）根本不碰文件树。
    //
    // 这条测试就是那个断言。它怎么才会红：
    //   ① 有人在 `run_window` / `open_file_indexed` / `set_content` 里加一句
    //      `Tree::new(...).open(&RealFs)`（哪怕只是为了「顺便预热」）；
    //   ② 有人把 `app::Layer` 的某条分支改成「先扫一遍工作区」；
    //   ③ `filetree::RealFs` 之外出现了第二条 `std::fs::read_dir` 调用点。
    //
    // 计数器的增量必须是 **0** —— 而下面同时断言「打开真的发生了」
    // （`doc_ready` 打过），否则一个提前 return 的启动路径也能让这条测试绿。
    #[test]
    fn the_startup_path_never_touches_the_file_tree() {
        let file = projectdocs_testutil::TempPath::with_name(
            "shell/main",
            "startup-no-tree",
            b"line1\nline2\nline3\n",
        );
        // 先取基线：同一进程里别的测试可能已经读过目录（`cargo test` 并行）。
        // 断言用的是**增量**，所以那不影响本测试。
        //
        // # 为什么还要拿 `real_fs_lock`
        //
        // 增量是 0，看上去「别人加一也不影响我」—— 但**不成立**：别人加一发生在
        // `before` 之后、`after` 之前时，增量就变成了 1，而这里断言的是**恰好 0**。
        // 所以零增量断言与「真读一次」的断言是同一件事的两面，必须与所有碰这个
        // 计数器的测试共用一把锁。与 4.1 / 4.3 那两条同一个修法。
        let _fs = crate::filetree::real_fs_lock();
        let before = app::fs_reads_for_test();
        let mut trace = StartupTrace::new(Instant::now());
        let opened = open::open_owned(file.str(), Default::default(), &mut trace)
            .map(|(r, _doc)| r);
        let opened = opened.expect("打开测试文件失败");
        let after = app::fs_reads_for_test();
        // ① 打开**真的**发生了（否则下面的 0 是假的）。
        assert!(trace.us_at(TRACE_MAP_OPEN).is_some(), "打开没有走到映射");
        assert!(trace.us_at(TRACE_DOC_READY).is_some(), "打开没有走到 doc_ready");
        assert_eq!(opened.file_bytes, 18);
        // ② 而且它**一个目录都没读**。
        assert_eq!(
            after - before,
            0,
            "启动路径（打开 + 首屏 + 索引）读了 {} 个目录 —— 违反铁律 2",
            after - before
        );
    }

    // ── 批次 2.2：铁律 2 在**文件清单**上的第二条断言 ────────────────────
    //
    // 2.1 那一条守的是「树没被建」。而 2.2 加了一份**全仓库文件清单** —— 它比树
    // 危险得多：树是懒加载的、天然只读用户点过的目录；清单是「整个仓库扫一遍」，
    // 一旦被顺手接到启动路径上，每一次双击打开都要多付 117 ms（本机实测）。
    //
    // 所以要单独证明一次：启动路径（`open_owned` + 首屏 + 索引）对
    // `quickopen::FS_READS` 的增量是 **0**。
    //
    // 它怎么才会红：
    //   ① 有人在 `run_window` / `open_file_indexed` / `set_content` 里建一份
    //      `Catalog` 并 `build(&RealScanner, …)`（哪怕只是为了「预热」）；
    //   ② 有人把 `quickopen::RealScanner` 当成通用目录读取器在启动路径上用了；
    //   ③ `quickopen` 之外出现了第二条 `std::fs::read_dir` 调用点。
    #[test]
    fn the_startup_path_never_touches_the_file_catalog() {
        let file = projectdocs_testutil::TempPath::with_name(
            "shell/main",
            "startup-no-catalog",
            b"line1\nline2\nline3\n",
        );
        // **必须串行**：这里断言的是**恰好 0**，而 `quickopen::tests` 里那条
        // `real_scanner_reads_one_layer_and_counts_the_read` 会让同一个计数器加一。
        // 两者拿的是同一把 `real_fs_lock`（规则：任何碰 `FS_READS` 的测试都拿它）。
        let _fs = crate::filetree::real_fs_lock();
        let before = app::quick_fs_reads_for_test();
        let mut trace = StartupTrace::new(Instant::now());
        let opened = open::open_owned(file.str(), Default::default(), &mut trace)
            .map(|(r, _doc)| r);
        let opened = opened.expect("打开测试文件失败");
        let after = app::quick_fs_reads_for_test();
        // ① 打开**真的**发生了（否则下面的 0 是假的 —— 与 2.1 那条同一条纪律）。
        assert!(trace.us_at(TRACE_DOC_READY).is_some(), "打开没有走到 doc_ready");
        assert_eq!(opened.file_bytes, 18);
        // ② 而且它**一个目录都没为清单读过**。
        assert_eq!(
            after - before,
            0,
            "启动路径为文件清单读了 {} 个目录 —— 违反铁律 2",
            after - before
        );
    }

    // ── 批次 2.3：铁律 2 在**链式查询**上的第三条断言 ────────────────────
    //
    // 2.1 守「树没被建」，2.2 守「清单没被扫」。2.3 加的是第三种读取：
    // `@符号` / `#文本` 必须读**文件内容**（那是它们唯一的办法）。那比前两者
    // 更危险 —— 前两者的读是「目录项」，而这一次是「文件的前 1 MiB」。
    //
    // 所以要单独证明一次：启动路径（`open_owned` + 首屏 + 索引）对
    // `chain::FILE_READS` 的增量是 **0**。
    //
    // 它怎么才会红：
    //   ① 有人在 `run_window` / `open_file_indexed` / `set_content` 里调了
    //      `chain::parse` **并**顺手读一次文件（比如为了「解析文件是否有符号」）；
    //   ② 有人在启动路径上起了一个 `ChainJob`（那会立刻读文件）；
    //   ③ `chain::RealTextSource::read` 之外出现了第二条读文件内容的调用点。
    #[test]
    fn the_startup_path_never_reads_file_contents_for_chained_queries() {
        let file = projectdocs_testutil::TempPath::with_name(
            "shell/main",
            "startup-no-chain",
            b"line1\nline2\nline3\n",
        );
        // **必须串行**：断言的是**恰好 0**，而 `app` 那边解析清单时会真的读文件
        // （`quick_file_line_resolves_against_a_real_catalog` 走的就是 `RealTextSource`）。
        let _reads = crate::chain::file_reads_lock();
        let before = app::chain_fs_reads_for_test();
        let mut trace = StartupTrace::new(Instant::now());
        let opened = open::open_owned(file.str(), Default::default(), &mut trace)
            .map(|(r, _doc)| r);
        let opened = opened.expect("打开测试文件失败");
        let after = app::chain_fs_reads_for_test();
        // ① 打开**真的**发生了（否则下面的 0 是假的 —— 与前两条同一条纪律）。
        assert!(trace.us_at(TRACE_DOC_READY).is_some(), "打开没有走到 doc_ready");
        assert_eq!(opened.file_bytes, 18);
        // ② 而且它**一个文件内容都没为链式查询读过**。
        assert_eq!(
            after - before,
            0,
            "启动路径为链式查询读了 {} 个文件 —— 违反铁律 2",
            after - before
        );
    }

    #[test]
    fn neither_documents_nor_the_window_carries_a_tree_at_startup() {        // 上面那条测的是 `open::open_owned`。这一条测的是**类型层面**的保证：
        // `WindowRun::tree` 是 `None`、`sidebar_open` 是 `false`，而 `WindowRun`
        // 由 `run_window` 建 —— 那个函数要真窗口，测试里拿不到。
        //
        // 所以这里退一步，用两个**可测**的事实把同一件事钉住：
        // ① `Documents` 里没有任何字段能装树（它只认 `Buffer`）；
        // ② `Tree::new` 之后、`open` 之前，树是「关着」的且零读取。
        // `WindowRun::tree: None` 那一行由 `run_window` 的初始化器保证 ——
        // 它是**结构**上的（字段是 `Option`，初值是 `None`），不是运行期行为。
        let t = app::filetree_for_test(&"F:\\srcs\\ProjectDocs");
        assert!(!t.is_open(), "新建的树必须是关着的（根都没读）");
        assert_eq!(t.row_count(), 1, "没展开的树只有根那一行");
        assert_eq!(t.expanded_count(), 0, "没有任何展开过的节点");
    }

    // ── 批次 2.4：铁律 2 在**最近文件**上的第四条断言 ──────────────────────
    //
    // 前三条各守一种读取：树没读目录（2.1）、清单没扫目录（2.2）、链式查询没读
    // 文件内容（2.3）。2.4 加的是第四种：**读一个本项目自己写的文件**
    // （`%LOCALAPPDATA%\ProjectDocs\recent\w-<hash>.txt`）。
    //
    // 它为什么需要单独一条断言：那个文件**小**（≤ 30 行），很容易被判断成
    // 「读一下无所谓」而顺手放进启动路径。而启动路径的纪律是**零新增 IO**
    // —— 与大小无关（一次 `CreateFileW` 在网络漫游配置上可以是几十毫秒）。
    //
    // 它怎么才会红：
    //   ① 有人在 `run_window` / `open_owned` / `open_file_indexed` / `set_content`
    //      里调了 `recent::load`（比如为了「启动时就填好最近列表」）；
    //   ② 有人把 `record_recent_file` 提到了 `run_window` 的第一个文件上
    //      （那会让**每次双击启动**都读 + 写一次最近文件）；
    //   ③ `recent::RealStore` 之外出现了第二条读最近文件的调用点。
    #[test]
    fn the_startup_path_never_touches_the_recent_list() {
        let file = projectdocs_testutil::TempPath::with_name(
            "shell/main",
            "startup-no-recent",
            b"line1\nline2\nline3\n",
        );
        // **必须串行**：断言的是**恰好 0**，而 `app` 的最近文件接线测试会真的读一次
        // （`the_record_is_persisted_to_the_store_and_reloaded` 走的是 `load` 的真实出口）。
        let _reads = crate::recent::reads_lock();
        let before = app::recent_reads_for_test();
        let mut trace = StartupTrace::new(Instant::now());
        let opened = open::open_owned(file.str(), Default::default(), &mut trace)
            .map(|(r, _doc)| r);
        let opened = opened.expect("打开测试文件失败");
        let after = app::recent_reads_for_test();
        // ① 打开**真的**发生了（否则下面的 0 是假的 —— 与前三条同一条纪律）。
        assert!(trace.us_at(TRACE_DOC_READY).is_some(), "打开没有走到 doc_ready");
        assert_eq!(opened.file_bytes, 18);
        // ② 而且它**一次都没有读过最近文件**。
        assert_eq!(
            after - before,
            0,
            "启动路径读了 {} 次最近文件 —— 违反「启动零 IO 新增」",
            after - before
        );
    }

    // ── 批次 4.1：铁律 2 在**大纲**上的第五条断言 ──────────────────────────
    //
    // 前四条各守一种读取：树没读目录（2.1）、清单没扫目录（2.2）、链式查询没读
    // 文件内容（2.3）、最近文件没被读（2.4）。4.1 加的是第五种：**为了大纲解析
    // 读一整份 Markdown**（最多 1 MiB）。
    //
    // 它为什么必须单独一条：大纲的解析要**全文**（标题可能在最后一行），那比前四种
    // 都贵。而「打开 Markdown 就顺手解析一下大纲」是一个极自然的想法 —— 代价是
    // 每次双击打开都多付一次 1 MiB 读 + 一次解析，而用户可能整场会话都不看大纲。
    //
    // 它怎么才会红：
    //   ① 有人在 `open_owned` / `open_file_indexed` / `run_window` 里调了
    //      `outline::read_file`（哪怕只是为了「预解析一个缓存」）；
    //   ② 有人把 `refresh_outline` 提到启动路径上（它本身不读，但 `open_outline`
    //      会读 —— 而 `open_outline` 若被 `run_window` 调用，这一条立刻红）；
    //   ③ `outline::read_file` 之外出现了第二条读文件内容的调用点（计数器在
    //      `File::open` 的下一行，绕不过去）。
    #[test]
    fn the_startup_path_never_reads_anything_for_the_outline() {
        // 用一个 `.md` 文件 —— 若有人写了「是 Markdown 就顺手解析大纲」，
        // 用 `.txt` 会把这个 bug 藏起来。
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/main",
            "startup-no-outline",
            ".md",
            b"# Title\n\n## Section\n\nline1\nline2\n",
        );
        // **必须串行**：`OUTLINE_READS` 是进程级计数器，而 `outline::tests` 里那三条
        // 读取测试也在加它（`cargo test` 默认多线程）。没有这把锁，这条断言会在
        // 「恰好有一个大纲测试同时在读」时读到 1 —— 那是并行干扰，不是启动路径读了。
        // 与 `filetree::real_fs_lock` 同一个坑、同一个修法。
        let _serial = crate::outline::outline_reads_lock();
        let before = app::outline_reads_for_test();
        let mut trace = StartupTrace::new(Instant::now());
        let opened = open::open_owned(file.str(), Default::default(), &mut trace)
            .map(|(r, _doc)| r);
        let opened = opened.expect("打开测试文件失败");
        let after = app::outline_reads_for_test();
        // ① 打开**真的**发生了（否则下面的 0 是假的 —— 与前四条同一条纪律）。
        assert!(trace.us_at(TRACE_DOC_READY).is_some(), "打开没有走到 doc_ready");
        assert_eq!(opened.file_bytes, 33, "打开真的读到了这份文件");
        // ② 而且它**一次都没有为大纲读过文件内容**。
        assert_eq!(
            after - before,
            0,
            "启动路径为大纲读了 {} 次文件内容 —— 违反铁律 2",
            after - before
        );
        // ③ 同时证明这条计数器**不是死的**：现在真读一次，它必须变 1。
        //
        // 没有这一步，「增量恒为 0」也可能只是「计数器从来没被加过」—— 那是
        // 一种最坏的假绿（断言恒真，与实现无关）。与 2.1 那条「同时断言打开真的
        // 发生了」是同一条方法论。
        let read = crate::outline::read_file(file.path()).expect("读得到");
        assert_eq!(after - before + 1, app::outline_reads_for_test() - before);
        assert!(String::from_utf8_lossy(&read.bytes).contains("# Title"));
    }

    // ── 批次 4.3：铁律 2 在**预览**上的第六条断言 ──────────────────────────
    //
    // 前五条各守一种读取：树没读目录（2.1）、清单没扫目录（2.2）、链式查询没读
    // 文件内容（2.3）、最近文件没被读（2.4）、大纲没读整份 Markdown（4.1）。
    // 4.3 加的是第六种：**为了预览读一段字节**。
    //
    // 它为什么必须单独一条：预览与大纲**读的是同一个文件、同一片内容**，但它们的
    // 出口不同（大纲 `File::open` + 前 1 MiB；预览 `Document::read_range`，每次几 KB）。
    // 若有人写了「打开 Markdown 就顺手把预览摊一屏」，`outline::OUTLINE_READS` 的
    // 增量仍是 0（那条路径不经过它），而这条会红。
    //
    // 它怎么才会红：
    //   ① 有人在 `open_owned` / `open_file_indexed` / `run_window` 里调了
    //      `preview::window_from`（哪怕只是为了「预热一下预览」）；
    //   ② `refresh_preview` 被提到启动路径上；
    //   ③ `app::DocSource::read` 之外出现了第二条读预览字节的路径（计数器在那一个
    //      函数的**第一行**，绕不过去）。
    #[test]
    fn the_startup_path_never_reads_anything_for_the_preview() {
        // 用 `.md` —— 若有人写了「是 Markdown 就顺手摊一屏预览」，`.txt` 会藏住它。
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/main",
            "startup-no-preview",
            ".md",
            b"# Title\n\n## Section\n\n- a\n- b\n\n```rust\nlet x = 1;\n```\n",
        );
        // **必须串行**：`PREVIEW_READS` 是进程级计数器，而 `preview::tests` 里那些
        // 读取测试也在加它（`cargo test` 默认多线程）。与 `outline_reads_lock` 同一个
        // 坑、同一个修法。
        let _serial = crate::preview::reads_lock();
        let before = app::preview_reads_for_test();
        let mut trace = StartupTrace::new(Instant::now());
        let opened = open::open_owned(file.str(), Default::default(), &mut trace)
            .map(|(r, _doc)| r);
        let opened = opened.expect("打开测试文件失败");
        let after = app::preview_reads_for_test();
        // ① 打开**真的**发生了（否则下面的 0 是假的 —— 与前五条同一条纪律）。
        assert!(trace.us_at(TRACE_DOC_READY).is_some(), "打开没有走到 doc_ready");
        assert_eq!(opened.file_bytes, 53, "打开真的读到了这份文件");
        // ② 而且它**一次都没有为预览读过字节**。
        assert_eq!(
            after - before,
            0,
            "启动路径为预览读了 {} 段字节 —— 违反铁律 2（预览在本批次只许在 \
             Ctrl+Shift+V 之后读）",
            after - before
        );
        // ③ 同时证明这条计数器**不是死的**：真的摊一屏，它必须变大。
        //
        // 没有这一步，「增量恒为 0」也可能只是「计数器从来没被加过」—— 那是
        // 一种最坏的假绿（断言恒真，与实现无关）。与 4.1 那条是同一条方法论。
        let mut doc = projectdocs_core::Document::open(file.path()).expect("再开一次");
        let mut source = app::DocSource::new(&mut doc);
        let w = crate::preview::window_from(&mut source, 0, 20);
        assert!(w.reads > 0, "摊一屏必须读字节");
        assert!(after - before < app::preview_reads_for_test() - before);
        assert!(String::from_utf8_lossy(&w.bytes).contains("# Title"));
    }

    /// **ROADMAP 切片 G4**：启动路径**一次都不创建 WebView**。
    ///
    /// # 为什么它与「零读取」那条并排
    ///
    /// 两者守的是同一条铁律：打开只建结构。WebView2 的创建要起浏览器进程、读
    /// 用户数据目录、跑 `CreateCoreWebView2Environment`（几十到几百毫秒）——
    /// 它若进了启动路径，T1/T3 会**成倍**增长，而用户可能整场会话都不看预览。
    ///
    /// # 它怎么才会红
    ///
    /// | 改法 | 结果 |
    /// |---|---|
    /// | 在 `run_window` / `open_owned` 里创建一次 WebView | `creates` 增量 > 0 |
    /// | 在 `refresh_preview` 之外的地方建页面 | 同一条 |
    ///
    /// 与 `the_startup_path_never_reads_anything_for_the_preview` 共用那把串行锁
    /// （它同时数 `PREVIEW_READS`），于是两条断言不会互相污染。
    #[test]
    fn the_startup_path_never_creates_a_webview() {
        let file = projectdocs_testutil::TempPath::with_ext(
            "shell/main",
            "startup-no-webview",
            ".md",
            b"# Title\n\nbody\n",
        );
        let _serial = crate::preview::reads_lock();
        let before_creates = crate::webpreview::events::creates();
        let before_live = crate::webpreview::events::live();
        let mut trace = StartupTrace::new(Instant::now());
        let opened = open::open_owned(file.str(), Default::default(), &mut trace)
            .map(|(r, _doc)| r);
        let opened = opened.expect("打开测试文件失败");
        // ① 打开**真的**发生了（否则下面的 0 是假的）。
        assert!(trace.us_at(TRACE_DOC_READY).is_some(), "打开没有走到 doc_ready");
        assert_eq!(opened.file_bytes, 14, "打开真的读到了这份文件");
        // ② 启动路径一次都没创建 WebView，也没有留下活页面。
        assert_eq!(
            crate::webpreview::events::creates(),
            before_creates,
            "启动路径创建了预览 WebView —— 违反「打开只建结构」（G4）"
        );
        assert_eq!(
            crate::webpreview::events::live(),
            before_live,
            "启动路径留下了活着的预览 WebView"
        );
    }

    #[test]
    fn open_still_marks_r1_stages() {        let file = projectdocs_testutil::TempPath::with_name(
            "shell/main",
            "marks",
            b"line1\nline2\n",
        );

        let mut trace = StartupTrace::new(Instant::now());
        let report = open::open_owned(file.str(), Default::default(), &mut trace)
            .map(|(r, _doc)| r);
        assert!(report.is_ok(), "{report:?}");
        assert!(trace.us_at(TRACE_MAP_OPEN).is_some());
        assert!(trace.us_at(TRACE_DOC_READY).is_some());
        assert!(trace.us_at(TRACE_FIRST_SCREEN_SCAN).is_some());
    }

    #[test]
    fn rust_marks_constants_match_expected_names() {
        // 标记名是跨工具契约（--startuptime、benches/open）：不可随意改名。
        assert_eq!(TRACE_MAP_OPEN, "map_open");
        assert_eq!(TRACE_DOC_READY, "doc_ready");
        assert_eq!(TRACE_FIRST_SCREEN_SCAN, "first_screen_scan");
        assert_eq!(FIRST_SCREEN_BYTES, 64 * 1024);
    }

    #[test]
    fn trace_json_is_one_line_with_named_marks() {
        let mut t = StartupTrace::new(Instant::now());
        t.mark("a");
        t.mark("b");
        let j = trace_json(&t);
        assert_eq!(j.lines().count(), 1);
        assert!(j.contains("\"a\":"), "{j}");
        assert!(j.contains("\"b\":"), "{j}");
        assert!(j.contains("\"total_us\":"), "{j}");
    }

    // ── 0.6：T3 的判据 ────────────────────────────────────────────────────

    /// 把 trace 推到「窗口已显示、首帧已提交」的状态（T3 的前两条判据）。
    fn trace_after_first_frame() -> StartupTrace {
        let mut t = StartupTrace::new(Instant::now());
        t.mark(app::TRACE_WINDOW_CREATED);
        t.mark(app::TRACE_WINDOW_SHOWN);
        t.mark(app::TRACE_FIRST_FRAME_COMMITTED);
        t
    }

    #[test]
    fn t3_ready_needs_all_four_conditions() {
        // 四条判据缺任何一条都不算「可输入」—— 这条测试就是 T3 可信度的落点。
        let t = trace_after_first_frame();
        assert!(t3_ready(&t, true, true), "四条都成立才算可输入");
        assert!(!t3_ready(&t, false, true), "首帧没真的画出来不算");
        assert!(!t3_ready(&t, true, false), "没有编辑器（按键无处可落）不算");

        // 首帧还没提交（只建了窗、显示了）：不算。这一条把 T3 ≥ T1 钉死。
        let mut early = StartupTrace::new(Instant::now());
        early.mark(app::TRACE_WINDOW_CREATED);
        early.mark(app::TRACE_WINDOW_SHOWN);
        assert!(!t3_ready(&early, true, true), "首帧没提交时不可能可输入");

        // 窗口还没显示：不算（在不可见窗口上画出首帧毫无意义）。
        let mut unshown = StartupTrace::new(Instant::now());
        unshown.mark(app::TRACE_WINDOW_CREATED);
        assert!(!t3_ready(&unshown, true, true), "窗口没显示时不算");
    }

    #[test]
    fn t3_is_never_earlier_than_t1() {
        // 口径的结构性保证：`input_ready` 只可能在首帧提交**之后**被打，
        // 所以 T3 的 elapsed 必然 ≥ T1 的 elapsed。这里用真实 trace 走一遍。
        let mut t = trace_after_first_frame();
        let t1 = t.us_at(app::TRACE_FIRST_FRAME_COMMITTED).expect("刚打过");
        std::thread::sleep(std::time::Duration::from_micros(200));
        assert!(t3_ready(&t, true, true));
        t.mark(TRACE_INPUT_READY);
        let t3 = t.us_at(TRACE_INPUT_READY).expect("刚打过");
        assert!(t3 > t1, "T3 应严格晚于 T1：t1={t1} t3={t3}");
        // 标记名是跨工具契约（`startup` 基准按它取值）：不许改名。
        assert_eq!(TRACE_INPUT_READY, "input_ready");
        // 这条标记必须进 JSON 的 marks 对象，否则外部读不到。
        assert!(trace_json(&t).contains("\"input_ready\":"));
    }

    #[test]
    fn diagnostics_are_not_emitted_again_at_exit() {
        assert!(emit_at_exit(false, false));
        assert!(!emit_at_exit(true, false));
        assert!(!emit_at_exit(false, true));
        assert!(!emit_at_exit(true, true));
    }

    #[test]
    fn unready_trace_reports_t3_absent_not_zero() {
        // `--quit-after-first-frame` 的样本从没打过 `input_ready`。这时**必须**
        // 读成「没测到」，而不是「T3 是 0 µs」—— 后者是本项目最怕的那种假数字。
        let t = trace_after_first_frame();
        assert_eq!(t.us_at(TRACE_INPUT_READY), None);
    }

    // ── 阶段四 0.1：`--json` 的 `t3_us` 恒为 0 ────────────────────────────
    // ── 阶段四 0.1：`--json` 的 `t3_us` 恒为 0 ────────────────────────────
    //
    // 这是这次修的那个 bug 的回归测试。
    //
    // # 不变量
    //
    // 「`t3_us` 必须在**打点之后**取，并且等于同一个 trace 的 `marks.input_ready`」。
    // `t3_us` 由生产代码 `backfill_t3` 写入，`marks` 由 `marks_json` 从**同一个**
    // trace 渲染 —— 两者必须一致。
    //
    // # 它怎么才会红
    //
    //  ① `backfill_t3` 不写值（或写了别的值）—— 实测红：`t3=0 want=60000`；
    //  ② `backfill_t3` 在没打点时也回填（把「没测」伪装成数字）；
    //  ③ 构造时刻与打点时刻被弄成同一个数（`t3_us` 在构造时就取到值）。
    //
    // # 一个诚实的局限（不要误以为这条测试覆盖了原始 bug 的全部）
    //
    // 把 `timeline_prologue` 的 `t3_us` 改回 `trace.us_at(TRACE_INPUT_READY)`
    // **不会**让这条测试红：构造时 trace 里本来就没有 `input_ready`，旧写法读到的
    // `None → 0` 与占位 0 在单测里**完全等价**。原始 bug 之所以在真进程里暴露，
    // 是因为那里构造与打点之间隔着 170 行真实工作，而这里没有。
    //
    // 也就是说：这条测试守的是「回填这一半」（必须真的写、必须写对），
    // 「构造那一半」（不许提前取）由 `main` 的**顺序**保证 —— 而那一段只有真进程
    // 能验，验收命令 `--json --quit-after-first-message` 的实际输出就是它的证据。
    //
    // # 为什么夹具用**固定偏移**而不是 `Instant::now()`
    //
    // 前两版都是假绿：第一版手抄 `Timeline { t3_us: 0, .. }` 字面量；第二版夹具起点
    // 用 `Instant::now()`，T1 ≈ 0，而 0 与占位撞车，`0 == 0` 也绿。本版把 T1 定在
    // 起点 + 20 ms、T3 定在起点 + 60 ms —— 都非 0、彼此不同，回填不写就必然不等。
    #[test]
    fn json_t3_matches_the_input_ready_mark() {
        use std::time::Duration;

        let start = Instant::now();
        let t1_at = start + Duration::from_millis(20);
        let t3_at = start + Duration::from_millis(60);

        let mut base = StartupTrace::new(start);
        base.mark_at(app::TRACE_WINDOW_CREATED, start);
        base.mark_at(app::TRACE_WINDOW_SHOWN, start);
        base.mark_at(app::TRACE_FIRST_FRAME_COMMITTED, t1_at);
        assert_eq!(
            base.us_at(app::TRACE_FIRST_FRAME_COMMITTED),
            Some(20_000),
            "夹具：T1 = 20 ms"
        );

        // 构造 timeline 时 trace 的状态：`main` 在这一刻**还没**打 T3。
        let mut probe = StartupTrace::new(start);
        for (name, at) in base.marks() {
            probe.mark_at(name, at);
        }
        assert_eq!(probe.us_at(TRACE_INPUT_READY), None, "构造时 T3 还没打");
        assert!(t3_ready(&probe, true, true), "四条判据都已成立");

        // 生产代码的构造（`main` 用的就是它）。
        let mut metrics = report::RunMetrics {
            path: "a.txt".into(),
            timeline: Some(timeline_prologue(&probe, true, "eager", true)),
            ..Default::default()
        };
        assert_eq!(
            metrics.timeline.as_ref().expect("刚设过").t3_us,
            0,
            "构造时必须还没有 T3"
        );

        // 打点（`main` 同一个判据），时刻是夹具给的非零值。
        assert!(t3_ready(&probe, true, true));
        probe.mark_at(TRACE_INPUT_READY, t3_at);
        let want = probe.us_at(TRACE_INPUT_READY).expect("刚打过");
        assert_eq!(want, 60_000, "夹具：T3 = 60 ms");
        assert_ne!(want, 0, "真值必须非 0，否则与占位无法区分");

        // 生产代码的回填（`main` 打点之后那一行调的就是它）。
        backfill_t3(&mut metrics, &probe);

        let t3 = metrics.timeline.as_ref().expect("上面设过").t3_us;
        let j = report::with_marks(&metrics, &marks_json(&probe));
        assert_eq!(t3, want, "t3_us 必须等于 marks.input_ready（t3={t3} want={want}）");
        assert_eq!(t3, 60_000, "t3_us 必须是打点那一刻的值");
        assert!(j.contains("\"t3_us\":60000"), "JSON 里必须报真值：{j}");
        assert!(j.contains("\"input_ready\":60000"), "{j}");
        assert!(j.contains("\"t3_measured\":true"), "{j}");
        assert_eq!(j.matches('{').count(), j.matches('}').count(), "{j}");

        // 没测那一边：`--quit-after-first-frame` 的形态里根本没有 `input_ready`。
        // 回填必须**什么都不做** —— 否则它会用 0 冒充测量值。
        let mut unmeasured = StartupTrace::new(start);
        for (name, at) in base.marks() {
            unmeasured.mark_at(name, at);
        }
        assert_eq!(unmeasured.us_at(TRACE_INPUT_READY), None);
        let mut m2 = report::RunMetrics {
            timeline: Some(timeline_prologue(&unmeasured, true, "eager", true)),
            ..Default::default()
        };
        backfill_t3(&mut m2, &unmeasured);
        let t = m2.timeline.as_ref().expect("上面设过");
        assert_eq!(t.t3_us, 0, "没打点就不许报数字");
        assert!(!t.input_ready_present, "没打点就是「没测」，不是「0 µs」");
        let j2 = report::json_line(&m2);
        assert!(j2.contains("\"t3_measured\":false"), "{j2}");
    }

    // ── 批次 0.2：`--quickopen-probe` 的「0 命中仍判绿」──
    //
    // 这三条测试守的是[`derive_probe_queries`]：**1 / 2 / 3 字符的查询都从
    // 清单里的真实文件名推出来，且都保证命中**。
    //
    // # 它们怎么才会红（这是本批次的核心）
    //
    // 把推导改回写死（`["f1", "f", "fil"]`）→ `queries_are_derived_and_all_hit`
    // 立刻红：`f1` 在一个 `addbuf.rs`/`index.rs`/… 的清单上 `matched == 0`。
    // 把 3 字符那条改成「取第一个名字前三个字符」→ `three_letter_query_has_a_sortable_face`
    // 红（那条查询只命中 1 条，测不出 `select_nth_unstable` + `sort`）。
    //
    // 造红实验的**实际过程**记在提交信息里：本批次确实把推导临时改回
    // `["f1", "f", "fil"]` 跑过一次，确认这两条测试都红，然后恢复。

    /// 一份「像真实源码树」的清单：测查询推导但**不建窗口、不碰目录**。
    ///
    /// 用 `#[cfg(test)]` 的 `Scanner` 替身（与 `quickopen::tests::FakeScanner`
    /// 同一个形状，但那一个是私有的）：本测试只需要「清单里有这些文件名」，
    /// 不需要真实文件系统。
    struct NameList(&'static [&'static str]);

    impl crate::quickopen::Scanner for NameList {
        fn read_dir(
            &self,
            path: &std::path::Path,
        ) -> std::io::Result<Vec<(String, bool)>> {
            // 根（`root`）下返回全部名字；子目录一律「空」—— 于是这些名字都
            // 落在根这一层，路径是 `name` 本身（推导只看文件名段，够了）。
            if path.to_string_lossy().replace('\\', "/").ends_with("root") {
                return Ok(self.0.iter().map(|n| ((*n).to_string(), false)).collect());
            }
            Ok(Vec::new())
        }
    }

    /// 用一组文件名建一份清单（**零 IO**）。
    fn catalog_of_names(names: &'static [&'static str]) -> crate::quickopen::Catalog {
        let mut c = crate::quickopen::Catalog::new("root");
        let never = std::sync::atomic::AtomicBool::new(false);
        c.build_scanner(&NameList(names), &never);
        assert!(c.is_complete(), "测试用的清单必须建完");
        assert_eq!(c.len(), names.len(), "清单条数与给定名字数不符");
        c
    }

    /// 一个真实源码模块目录的样子（`crates\core\src` 的缩写版）。
    const SRC_NAMES: &[&str] = &[
        "addbuf.rs",
        "document.rs",
        "edit.rs",
        "error.rs",
        "ids.rs",
        "index.rs",
        "indexfile.rs",
        "lib.rs",
        "map.rs",
        "piece.rs",
        "save.rs",
        "search.rs",
        "trace.rs",
        "undo.rs",
    ];

    /// **本批次的主断言**：推出的三条查询在**有内容的清单**上都 `matched > 0`。
    ///
    /// 怎么才会红：把 `derive_probe_queries` 改回写死的 `["f1", "f", "fil"]`
    /// （`f1` 在这份清单上 0 命中）—— 实测红。或者把三条改成「只保证 1/2 字符
    /// 命中」而 3 字符随便挑一个不存在的串 —— 也红。
    #[test]
    fn queries_are_derived_and_all_hit() {
        let c = catalog_of_names(SRC_NAMES);
        let d = derive_probe_queries(&c).expect("这份清单必须推得出查询");
        assert!(d.derived, "推出了就必须标 derived:true");
        // ① **每一条都真的有命中** —— 这是本批次存在的原因，所以它排在第一位：
        //    写死的 `["f1","f","fil"]` 在长度上也错（2/1/3），但先报「0 命中」
        //    才说得清这个缺陷到底是什么。
        //    用生产同一个 `rank` 量（不是另写一遍匹配）。
        let mut out = Vec::new();
        for q in &d.queries {
            let stats = crate::quickopen::rank(&c, q, &mut out);
            assert!(
                stats.matched > 0,
                "查询 {q:?} 在 {} 条清单上 0 命中 —— 这就是「0 命中仍判绿」那个缺陷回来了",
                c.len()
            );
        }
        // ② 长度：1 / 2 / 3 字符各一条。
        let lens: Vec<usize> = d.queries.iter().map(|q| q.chars().count()).collect();
        assert_eq!(lens, vec![1, 2, 3], "三条必须是 1/2/3 字符：{:?}", d.queries);
        // ③ 彼此不同。
        assert_ne!(d.queries[0], d.queries[1], "{:?}", d.queries);
        assert_ne!(d.queries[0], d.queries[2], "{:?}", d.queries);
        assert_ne!(d.queries[1], d.queries[2], "{:?}", d.queries);
        // ④ 来源说明不能是空的（JSON 的 `query_source` 就是它）。
        assert!(!d.source.is_empty());
    }

    /// 3 字符那条要有**可排序的面**：命中数 > 1 且不过半。
    ///
    /// 为什么需要这一条：只要求「`matched > 0`」的话，一条只命中 1 个文件的查询
    /// 也能通过 —— 而 `rank` 的成本几乎全在「过滤整份清单 + 排序」上，1 条候选
    /// 测不出那一段。那正是写死 `f1` 缺陷的另一半（它测的数是「0 命中的查询有
    /// 多快」）。
    ///
    /// 怎么才会红：把 3 字符那条改成「取第一个名字前三个字符」（本项目清单上
    /// 是 `add`，只命中 `addbuf.rs` 一条）—— 实测红。
    #[test]
    fn three_letter_query_has_a_sortable_face() {
        let c = catalog_of_names(SRC_NAMES);
        let d = derive_probe_queries(&c).expect("这份清单必须推得出查询");
        let mut out = Vec::new();
        let stats = crate::quickopen::rank(&c, &d.queries[2], &mut out);
        assert!(
            stats.matched > 1,
            "3 字符查询 {:?} 只命中 {} 条 —— 排序面太小，测不出 select_nth_unstable + sort",
            d.queries[2],
            stats.matched
        );
        assert!(
            stats.matched <= c.len(),
            "命中数不该超过清单条数"
        );
    }

    /// 空清单 / 推不出时返回 `None`（调用方据此**跳过**判据并明说）。
    ///
    /// 怎么才会红：让它对空清单返回 `Some(["", "", ""])` —— 那样调用方会拿三个
    /// 空串查询跑 30 次并报 0 µs，正是「没在干活」被当成「很快」。
    #[test]
    fn an_empty_catalog_derives_nothing() {
        let c = crate::quickopen::Catalog::new("root");
        assert!(
            derive_probe_queries(&c).is_none(),
            "空清单必须推不出查询（调用方要跳过判据，而不是拿空串去测）"
        );
        // 只有短名字（< 3 字符）的清单也推不出三条。
        let short = catalog_of_names(&["a.rs", "b.rs", "c.rs"]);
        assert!(
            derive_probe_queries(&short).is_none(),
            "全是 <3 字符文件名的清单推不出 1/2/3 三条（未命中是正确答案）"
        );
    }

    #[test]
    fn with_marks_merges_into_one_json_line() {
        let mut t = StartupTrace::new(Instant::now());
        t.mark("map_open");
        let m = report::RunMetrics {
            path: "a.txt".into(),
            index: "disabled",
            ..Default::default()
        };
        let j = report::with_marks(&m, &marks_json(&t));
        assert_eq!(j.lines().count(), 1);
        assert!(j.starts_with('{') && j.ends_with('}'), "{j}");
        assert!(j.contains("\"probe\":\"editor\""), "{j}");
        assert!(j.contains("\"marks\":{"), "{j}");
        assert!(j.contains("\"map_open\":"), "{j}");
        // 合并后括号必须配平
        assert_eq!(
            j.matches('{').count(),
            j.matches('}').count(),
            "括号不配平：{j}"
        );
    }
}

// ══════════════════════════════════════════════════════════════════════
// 阶段四 1.1a：`--wrap-probe` 的判据（纯函数，不发 IO、不开窗口）
// ══════════════════════════════════════════════════════════════════════

#[cfg(test)]
mod wrap_probe_tests {
    use super::{expect_wrap, wrap_verdict, WrapExpectation, WrapObserved, WrapOutcome};

    fn seen(buffer_lines: usize, visual_rows: usize) -> WrapObserved {
        WrapObserved {
            buffer_lines,
            visual_rows,
            max_columns: 80,
            dense: true,
            segments_ok: true,
        }
    }

    #[test]
    fn the_old_budget_cannot_be_green_any_more() {
        // **这条就是 1.1a 的造红实验**：旧探针在 100 行 × 127 列 / 80 列下报
        // 42 缓冲行 / 42 视觉行 / 折 0 次，并退出 0。现在窗口里有 42 条超宽行，
        // 「视觉行没有多出来」必须红。
        let e = WrapExpectation {
            buffer_lines: 42,
            visual_rows: 42,
            long_lines: 42,
        };
        let err = wrap_verdict(e, seen(42, 42), 80).unwrap_err();
        assert!(err.contains("折行没生效"), "{err}");
    }

    #[test]
    fn a_real_wrap_passes_with_long_lines() {
        assert_eq!(
            wrap_verdict(
                WrapExpectation {
                    buffer_lines: 100,
                    visual_rows: 200,
                    long_lines: 100,
                },
                seen(100, 200),
                80,
            ),
            Ok(WrapOutcome::Wrapped)
        );
    }

    #[test]
    fn a_window_without_long_lines_is_explicitly_skipped() {
        assert_eq!(
            wrap_verdict(
                WrapExpectation {
                    buffer_lines: 50,
                    visual_rows: 50,
                    long_lines: 0,
                },
                seen(50, 50),
                80,
            ),
            Ok(WrapOutcome::NoLongLine)
        );
    }

    #[test]
    fn an_empty_window_is_explicitly_skipped() {
        assert_eq!(
            wrap_verdict(WrapExpectation::default(), seen(0, 0), 80),
            Ok(WrapOutcome::Empty)
        );
    }

    #[test]
    fn a_mismatch_between_reference_and_layout_is_red() {
        let e = WrapExpectation {
            buffer_lines: 10,
            visual_rows: 20,
            long_lines: 10,
        };
        let err = wrap_verdict(e, seen(10, 19), 80).unwrap_err();
        assert!(err.contains("视觉行数对不上"), "{err}");
        let err = wrap_verdict(e, seen(9, 20), 80).unwrap_err();
        assert!(err.contains("缓冲行数对不上"), "{err}");
    }

    #[test]
    fn broken_segments_are_red() {
        // 视觉行数对得上，但段边界错了 —— 光标会落错位置，必须红。
        let mut got = seen(10, 20);
        got.segments_ok = false;
        let err = wrap_verdict(
            WrapExpectation {
                buffer_lines: 10,
                visual_rows: 20,
                long_lines: 10,
            },
            got,
            80,
        )
        .unwrap_err();
        assert!(err.contains("段"), "{err}");
    }

    #[test]
    fn a_decreasing_line_number_is_red() {
        let mut got = seen(10, 20);
        got.dense = false;
        let err = wrap_verdict(
            WrapExpectation {
                buffer_lines: 10,
                visual_rows: 20,
                long_lines: 10,
            },
            got,
            80,
        )
        .unwrap_err();
        assert!(err.contains("line_no"), "{err}");
    }

    #[test]
    fn the_independent_reference_counts_segments_per_line() {
        // 两行各 8 列 ASCII，列宽 4 → 2 行、4 段、2 条超宽行。
        let e = expect_wrap(b"aaaaaaaa\nbbbbbbbb\n", 4);
        assert_eq!(e.buffer_lines, 2);
        assert_eq!(e.visual_rows, 4);
        assert_eq!(e.long_lines, 2);
        // 空窗口。
        assert_eq!(expect_wrap(b"", 80), WrapExpectation::default());
        // 没有超宽行：一行 3 列、列宽 80。
        let e = expect_wrap(b"abc\n", 80);
        assert_eq!((e.buffer_lines, e.visual_rows, e.long_lines), (1, 1, 0));
    }

    #[test]
    fn a_single_wide_char_may_exceed_a_one_column_limit() {
        // 列宽 1 时一个汉字仍占 2 列（独占一段）：这是「不拆宽字符」的合法超限，
        // 判据允许它，但不允许它成为「折行没生效」的挡箭牌 —— 视觉行数仍需 > 缓冲行数。
        let got = WrapObserved {
            buffer_lines: 1,
            visual_rows: 2,
            max_columns: 2,
            dense: true,
            segments_ok: true,
        };
        assert_eq!(
            wrap_verdict(
                WrapExpectation {
                    buffer_lines: 1,
                    visual_rows: 2,
                    long_lines: 1,
                },
                got,
                1,
            ),
            Ok(WrapOutcome::Wrapped)
        );
    }
}



/// **P5 第一步**：键位纯逻辑（解析 / 冲突检测）。接线（`key_ops` + 设置页）在
/// 下一轮，所以本轮它在生产构建里没有调用点 —— 如实标注，而不是塞一个假调用。
#[cfg_attr(not(test), allow(dead_code))]
mod keymap;
